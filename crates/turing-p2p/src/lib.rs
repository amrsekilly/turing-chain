//! Authenticated TCP P2P gossip and block-sync networking for Turing Chain (`TRNG`).
//!
//! Features:
//! - Length-prefixed binary framing (`u32` LE + `bincode`) with hard `8 MiB` frame cap.
//! - Ed25519-signed mutual [`PeerHandshake`] verifying `chain_id` and `genesis_hash`.
//! - Multi-hop deduplicated transaction and finalized block gossip.
//! - Strict block verification on receipt (`height`, `prev_hash`, `QuorumCert`, full STF
//!   replay, and `state_root` match) before atomic `redb` commit via [`ChainStore`].
//! - Automatic catch-up block sync (`SyncRequest` / `SyncResponse`) for late-joining nodes.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::net::SocketAddr;
use std::sync::Arc;
use thiserror::Error;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, RwLock};
use turing_consensus::{detect_equivocation, sign_vote, verify_quorum_cert, vote_signing_bytes};
use turing_crypto::{merkle_root, verify_domain, Address, Hash, Keypair, PublicKey, Signature};
use turing_state::ChainState;
use turing_storage::{ChainStore, StorageError};
use turing_types::{
    Block, BlockHeader, EquivocationEvidence, GenesisConfig, QuorumCert, Transaction, Vote,
};

const HELLO_DOMAIN: &[u8] = b"turing-p2p-hello-v1";
const VOTE_DOMAIN: &[u8] = b"turing-bft-precommit-v1";
const PROPOSE_DOMAIN: &[u8] = b"turing-bft-propose-v1";
/// Maximum allowed wire frame size (8 MiB) to bound memory usage against hostile peers.
pub const MAX_FRAME_BYTES: usize = 8 * 1024 * 1024;
/// Maximum blocks returned per `SyncResponse`.
pub const MAX_SYNC_BATCH: u32 = 64;

#[derive(Debug, Error)]
pub enum P2pError {
    #[error("network io error: {0}")]
    Io(String),
    #[error("frame too large: {0} bytes (max {MAX_FRAME_BYTES})")]
    FrameTooLarge(usize),
    #[error("codec error: {0}")]
    Codec(String),
    #[error("handshake rejected: {0}")]
    HandshakeRejected(String),
    #[error("storage error: {0}")]
    Storage(#[from] StorageError),
    #[error("invalid block received: {0}")]
    InvalidBlock(String),
}

/// Ed25519-authenticated peer introduction message.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeerHandshake {
    pub chain_id: String,
    pub genesis_hash: Hash,
    pub peer_pubkey: PublicKey,
    pub listen_addr: String,
    pub head_height: u64,
    pub head_hash: Hash,
    pub signature: Signature,
}

impl PeerHandshake {
    fn signing_bytes(
        chain_id: &str,
        genesis_hash: &Hash,
        peer_pubkey: &PublicKey,
        listen_addr: &str,
        head_height: u64,
        head_hash: &Hash,
    ) -> Vec<u8> {
        let mut buf = Vec::new();
        buf.extend_from_slice(chain_id.as_bytes());
        buf.extend_from_slice(&genesis_hash.0);
        buf.extend_from_slice(&peer_pubkey.0);
        buf.extend_from_slice(listen_addr.as_bytes());
        buf.extend_from_slice(&head_height.to_le_bytes());
        buf.extend_from_slice(&head_hash.0);
        buf
    }

    pub fn signed(
        keypair: &Keypair,
        chain_id: &str,
        genesis_hash: Hash,
        listen_addr: String,
        head_height: u64,
        head_hash: Hash,
    ) -> Self {
        let peer_pubkey = keypair.public_key();
        let msg = Self::signing_bytes(
            chain_id,
            &genesis_hash,
            &peer_pubkey,
            &listen_addr,
            head_height,
            &head_hash,
        );
        let signature = keypair.sign_domain(HELLO_DOMAIN, &msg);
        Self {
            chain_id: chain_id.to_string(),
            genesis_hash,
            peer_pubkey,
            listen_addr,
            head_height,
            head_hash,
            signature,
        }
    }

    pub fn verify(&self, expected_chain_id: &str, expected_genesis: &Hash) -> Result<(), P2pError> {
        if self.chain_id != expected_chain_id {
            return Err(P2pError::HandshakeRejected(format!(
                "wrong chain_id `{}`",
                self.chain_id
            )));
        }
        if self.genesis_hash != *expected_genesis {
            return Err(P2pError::HandshakeRejected(
                "genesis_hash mismatch".to_string(),
            ));
        }
        let msg = Self::signing_bytes(
            &self.chain_id,
            &self.genesis_hash,
            &self.peer_pubkey,
            &self.listen_addr,
            self.head_height,
            &self.head_hash,
        );
        verify_domain(&self.peer_pubkey, HELLO_DOMAIN, &msg, &self.signature)
            .map_err(|_| P2pError::HandshakeRejected("invalid Ed25519 signature".to_string()))
    }
}

/// Wire protocol messages exchanged between Turing Chain nodes.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum P2pMessage {
    Hello(PeerHandshake),
    GossipTx(Transaction),
    GossipBlock(Block),
    /// Decentralized BFT proposal broadcast by the active round-robin validator.
    ProposeBlock {
        header: BlockHeader,
        transactions: Vec<Transaction>,
        proposer_pubkey: PublicKey,
        proposer_sig: Signature,
    },
    /// Decentralized BFT precommit vote exchanged between independent validator processes.
    PrecommitVote(Vote),
    SyncRequest {
        from_height: u64,
        max_blocks: u32,
    },
    SyncResponse {
        blocks: Vec<Block>,
    },
}

fn propose_signing_bytes(header: &BlockHeader) -> Vec<u8> {
    header.block_hash().0.to_vec()
}

/// Public snapshot of a connected peer (exposed via `GET /peers`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeerInfo {
    pub peer_address: String,
    pub listen_addr: String,
    pub head_height: u64,
    pub head_hash: String,
}

/// Point-in-time node status snapshot.
#[derive(Clone, Debug)]
pub struct NodeStatusSnapshot {
    pub state: ChainState,
    pub head_height: u64,
    pub head_hash: Hash,
    pub mempool_len: usize,
    pub peer_count: usize,
}

struct PeerConn {
    info: PeerInfo,
    tx: mpsc::UnboundedSender<P2pMessage>,
}

/// Shared runtime state owned by a P2P node.
pub struct NodeRuntime {
    pub chain_id: String,
    pub genesis_hash: Hash,
    pub listen_addr: String,
    pub keypair: Keypair,
    /// Optional validator signing key enabling active BFT proposing & voting over TCP.
    validator_key: Option<Keypair>,
    pub store: ChainStore,
    pub state: ChainState,
    pub head_height: u64,
    pub head_hash: Hash,
    pub mempool: Vec<Transaction>,
    seen_txs: HashSet<Hash>,
    seen_blocks: HashSet<Hash>,
    seen_proposals: HashSet<Hash>,
    pending_proposals: HashMap<Hash, (BlockHeader, Vec<Transaction>, ChainState)>,
    collected_votes: HashMap<(u64, u64, Hash), HashMap<Address, Vote>>,
    votes_by_voter: HashMap<(u64, u64, Address), Vote>,
    equivocations: Vec<EquivocationEvidence>,
    peers: HashMap<Address, PeerConn>,
}

impl NodeRuntime {
    fn build_hello(&self) -> PeerHandshake {
        PeerHandshake::signed(
            &self.keypair,
            &self.chain_id,
            self.genesis_hash,
            self.listen_addr.clone(),
            self.head_height,
            self.head_hash,
        )
    }

    fn broadcast_except(&self, exclude: Option<Address>, msg: P2pMessage) {
        for (addr, conn) in &self.peers {
            if Some(*addr) == exclude {
                continue;
            }
            let _ = conn.tx.send(msg.clone());
        }
    }

    fn verify_and_apply_block(&mut self, block: &Block) -> Result<bool, P2pError> {
        let block_hash = block.header.block_hash();
        if self.seen_blocks.contains(&block_hash) {
            return Ok(false);
        }
        if block.header.chain_id != self.chain_id {
            return Err(P2pError::InvalidBlock("wrong chain_id".to_string()));
        }
        if block.header.height != self.head_height + 1 {
            return Err(P2pError::InvalidBlock(format!(
                "expected height {}, got {}",
                self.head_height + 1,
                block.header.height
            )));
        }
        if block.header.prev_hash != self.head_hash {
            return Err(P2pError::InvalidBlock("prev_hash mismatch".to_string()));
        }

        // Verify QuorumCert: staked weights after genesis bootstrap; equal distinct Ed25519
        // signatures (>= 3) for the Phase 0 -> Phase 1 bootstrap block.
        if self.state.validators.is_empty() {
            verify_bootstrap_qc(block)?;
        } else {
            verify_quorum_cert(&block.qc, &self.state.validators)
                .map_err(|e| P2pError::InvalidBlock(e.to_string()))?;
        }

        // Replay transactions deterministically and verify exact state_root match.
        let mut next_state = self.state.clone();
        next_state.advance_to_height(block.header.height);
        for tx in &block.transactions {
            next_state
                .apply_tx(tx, block.header.height)
                .map_err(|e| P2pError::InvalidBlock(e.to_string()))?;
        }
        let computed_root = next_state.compute_state_root();
        if computed_root != block.header.state_root {
            return Err(P2pError::InvalidBlock(format!(
                "state_root mismatch: computed {computed_root}, header {}",
                block.header.state_root
            )));
        }

        self.store.commit_block_atomic(block, &next_state)?;
        let included: HashSet<Hash> = block.transactions.iter().map(|t| t.tx_id()).collect();
        self.mempool.retain(|t| !included.contains(&t.tx_id()));
        self.state = next_state;
        self.head_height = block.header.height;
        self.head_hash = block_hash;
        self.seen_blocks.insert(block_hash);
        self.prune_bft_below(self.head_height + 1);
        Ok(true)
    }

    fn prune_bft_below(&mut self, min_height: u64) {
        self.pending_proposals
            .retain(|_, (h, _, _)| h.height >= min_height);
        self.collected_votes.retain(|(h, _, _), _| *h >= min_height);
        self.votes_by_voter.retain(|(h, _, _), _| *h >= min_height);
    }

    fn can_vote_as_validator(&self, vkey: &Keypair) -> bool {
        if self.state.validators.is_empty() {
            // Phase 0 -> 1 bootstrap permits active bootstrap validators to sign.
            true
        } else {
            self.state.validators.contains_key(&vkey.address())
        }
    }

    fn record_vote(&mut self, vote: Vote) -> Result<bool, P2pError> {
        let msg = vote_signing_bytes(vote.height, vote.round, &vote.block_hash);
        verify_domain(&vote.voter_pubkey, VOTE_DOMAIN, &msg, &vote.signature)
            .map_err(|_| P2pError::InvalidBlock("invalid BFT precommit vote signature".into()))?;
        let voter_addr = vote.voter_pubkey.to_address();
        if !self.state.validators.is_empty() && !self.state.validators.contains_key(&voter_addr) {
            return Ok(false);
        }

        // Equivocation detection: flag double-signing at same (height, round).
        let eq_key = (vote.height, vote.round, voter_addr);
        if let Some(prev) = self.votes_by_voter.get(&eq_key) {
            if prev.block_hash != vote.block_hash {
                if let Some(evidence) = detect_equivocation(prev, &vote) {
                    self.equivocations.push(evidence);
                }
                return Ok(false);
            }
            return Ok(false);
        }
        self.votes_by_voter.insert(eq_key, vote.clone());

        let bucket = self
            .collected_votes
            .entry((vote.height, vote.round, vote.block_hash))
            .or_default();
        bucket.insert(voter_addr, vote);
        Ok(true)
    }

    fn try_finalize_bft_block(
        &mut self,
        height: u64,
        round: u64,
        block_hash: Hash,
    ) -> Result<Option<Block>, P2pError> {
        if height != self.head_height + 1 || self.seen_blocks.contains(&block_hash) {
            return Ok(None);
        }
        let Some((header, transactions, _)) = self.pending_proposals.get(&block_hash).cloned()
        else {
            return Ok(None);
        };
        let Some(vote_map) = self.collected_votes.get(&(height, round, block_hash)) else {
            return Ok(None);
        };
        let precommits: Vec<Vote> = vote_map.values().cloned().collect();
        let total_voting_power = if self.state.validators.is_empty() {
            precommits.len() as u128
        } else {
            precommits
                .iter()
                .filter_map(|v| {
                    self.state
                        .validators
                        .get(&v.voter_pubkey.to_address())
                        .copied()
                })
                .sum()
        };
        let qc = QuorumCert {
            height,
            round,
            block_hash,
            precommits,
            total_voting_power,
        };
        let block = Block {
            header,
            transactions,
            qc,
        };
        if self.state.validators.is_empty() {
            if verify_bootstrap_qc(&block).is_err() {
                return Ok(None);
            }
        } else if verify_quorum_cert(&block.qc, &self.state.validators).is_err() {
            return Ok(None);
        }

        let applied = self.verify_and_apply_block(&block)?;
        if applied {
            self.broadcast_except(None, P2pMessage::GossipBlock(block.clone()));
            Ok(Some(block))
        } else {
            Ok(None)
        }
    }
}

fn verify_bootstrap_qc(block: &Block) -> Result<(), P2pError> {
    let block_hash = block.header.block_hash();
    let mut seen = BTreeSet::new();
    for vote in &block.qc.precommits {
        if vote.height != block.header.height
            || vote.round != block.header.round
            || vote.block_hash != block_hash
        {
            return Err(P2pError::InvalidBlock("bootstrap QC mismatch".to_string()));
        }
        let addr = vote.voter_pubkey.to_address();
        if !seen.insert(addr) {
            return Err(P2pError::InvalidBlock(
                "duplicate bootstrap vote".to_string(),
            ));
        }
        let msg = vote_signing_bytes(vote.height, vote.round, &vote.block_hash);
        verify_domain(&vote.voter_pubkey, VOTE_DOMAIN, &msg, &vote.signature)
            .map_err(|_| P2pError::InvalidBlock("invalid bootstrap vote signature".to_string()))?;
    }
    if seen.len() < 3 {
        return Err(P2pError::InvalidBlock(format!(
            "bootstrap QC requires >= 3 distinct signatures, got {}",
            seen.len()
        )));
    }
    Ok(())
}

/// Cloneable handle to a running Turing Chain P2P node.
#[derive(Clone)]
pub struct P2pHandle {
    runtime: Arc<RwLock<NodeRuntime>>,
    local_addr: SocketAddr,
    store: ChainStore,
}

impl P2pHandle {
    /// Starts a TCP P2P listener, initializes/loads durable state from `store`,
    /// and connects to all `bootstrap_peers`.
    pub async fn start(
        bind_addr: &str,
        keypair: Keypair,
        store: ChainStore,
        genesis: &GenesisConfig,
        bootstrap_peers: Vec<String>,
    ) -> Result<Self, P2pError> {
        let (state, head_height, head_hash) = store.init_or_load_genesis(genesis)?;
        let listener = TcpListener::bind(bind_addr)
            .await
            .map_err(|e| P2pError::Io(e.to_string()))?;
        let local_addr = listener
            .local_addr()
            .map_err(|e| P2pError::Io(e.to_string()))?;

        let mut seen_blocks = HashSet::new();
        if head_height > 0 {
            seen_blocks.insert(head_hash);
        }

        let runtime = Arc::new(RwLock::new(NodeRuntime {
            chain_id: genesis.chain_id.clone(),
            genesis_hash: genesis.genesis_hash(),
            listen_addr: local_addr.to_string(),
            keypair,
            validator_key: None,
            store: store.clone(),
            state,
            head_height,
            head_hash,
            mempool: Vec::new(),
            seen_txs: HashSet::new(),
            seen_blocks,
            seen_proposals: HashSet::new(),
            pending_proposals: HashMap::new(),
            collected_votes: HashMap::new(),
            votes_by_voter: HashMap::new(),
            equivocations: Vec::new(),
            peers: HashMap::new(),
        }));

        // Accept inbound peer connections.
        let accept_rt = runtime.clone();
        tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                let rt = accept_rt.clone();
                tokio::spawn(async move {
                    let _ = handle_connection(rt, stream, false).await;
                });
            }
        });

        // Dial configured bootstrap peers.
        for peer_addr in bootstrap_peers {
            let trimmed = peer_addr.trim().to_string();
            if trimmed.is_empty() {
                continue;
            }
            let rt = runtime.clone();
            tokio::spawn(async move {
                if let Ok(stream) = TcpStream::connect(&trimmed).await {
                    let _ = handle_connection(rt, stream, true).await;
                }
            });
        }

        Ok(Self {
            runtime,
            local_addr,
            store,
        })
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    pub fn store(&self) -> &ChainStore {
        &self.store
    }

    pub fn runtime(&self) -> &Arc<RwLock<NodeRuntime>> {
        &self.runtime
    }

    /// Validates, adds to local mempool, and gossips a transaction to all peers.
    pub async fn broadcast_tx(&self, tx: Transaction) -> Result<Hash, P2pError> {
        if !tx.verify_signature() {
            return Err(P2pError::InvalidBlock(
                "invalid transaction signature".to_string(),
            ));
        }
        let tx_id = tx.tx_id();
        let mut rt = self.runtime.write().await;
        if rt.seen_txs.insert(tx_id) {
            rt.mempool.push(tx.clone());
            rt.broadcast_except(None, P2pMessage::GossipTx(tx));
        }
        Ok(tx_id)
    }

    /// Persists a locally finalized block atomically to `redb` and gossips it to all peers.
    pub async fn commit_and_broadcast_block(
        &self,
        block: Block,
        next_state: ChainState,
    ) -> Result<(), P2pError> {
        let block_hash = block.header.block_hash();
        let mut rt = self.runtime.write().await;
        rt.store.commit_block_atomic(&block, &next_state)?;
        let included: HashSet<Hash> = block.transactions.iter().map(|t| t.tx_id()).collect();
        rt.mempool.retain(|t| !included.contains(&t.tx_id()));
        rt.state = next_state;
        rt.head_height = block.header.height;
        rt.head_hash = block_hash;
        rt.seen_blocks.insert(block_hash);
        rt.broadcast_except(None, P2pMessage::GossipBlock(block));
        Ok(())
    }

    /// Returns currently connected authenticated peers.
    pub async fn peers(&self) -> Vec<PeerInfo> {
        let rt = self.runtime.read().await;
        rt.peers.values().map(|c| c.info.clone()).collect()
    }

    /// Returns a point-in-time status snapshot.
    pub async fn status_snapshot(&self) -> NodeStatusSnapshot {
        let rt = self.runtime.read().await;
        NodeStatusSnapshot {
            state: rt.state.clone(),
            head_height: rt.head_height,
            head_hash: rt.head_hash,
            mempool_len: rt.mempool.len(),
            peer_count: rt.peers.len(),
        }
    }

    /// Drains pending mempool transactions for block production.
    pub async fn drain_mempool(&self) -> Vec<Transaction> {
        let mut rt = self.runtime.write().await;
        std::mem::take(&mut rt.mempool)
    }

    /// Enables active decentralized BFT proposing and precommit voting with `keypair`.
    pub async fn enable_validator(&self, keypair: Keypair) {
        let mut rt = self.runtime.write().await;
        rt.validator_key = Some(keypair);
    }

    /// Disables active validator voting/proposing (simulates offline validator or demotes to replica).
    pub async fn disable_validator(&self) {
        let mut rt = self.runtime.write().await;
        rt.validator_key = None;
    }

    /// Returns any cryptographic double-sign equivocation evidence detected by this node.
    pub async fn equivocations(&self) -> Vec<EquivocationEvidence> {
        self.runtime.read().await.equivocations.clone()
    }

    /// Proposes a block over TCP P2P, collects remote Ed25519 `PrecommitVote`s, and finalizes
    /// once `> 2/3` quorum is reached. Individually invalid txs are filtered safely.
    pub async fn propose_block(
        &self,
        candidate_txs: Vec<Transaction>,
        timestamp_ms: u64,
    ) -> Result<Hash, P2pError> {
        let mut rt = self.runtime.write().await;
        let vkey = rt
            .validator_key
            .clone()
            .ok_or_else(|| P2pError::InvalidBlock("validator mode not enabled".to_string()))?;
        let height = rt.head_height + 1;
        let round = 0u64;
        let mut next_state = rt.state.clone();
        next_state.advance_to_height(height);
        let mut accepted_txs = Vec::with_capacity(candidate_txs.len());
        for tx in candidate_txs {
            let mut trial = next_state.clone();
            if trial.apply_tx(&tx, height).is_ok() {
                next_state = trial;
                accepted_txs.push(tx);
            }
        }
        let tx_hashes: Vec<Hash> = accepted_txs.iter().map(|t| t.tx_id()).collect();
        let header = BlockHeader {
            chain_id: rt.chain_id.clone(),
            height,
            round,
            timestamp_ms,
            prev_hash: rt.head_hash,
            tx_root: merkle_root(&tx_hashes),
            state_root: next_state.compute_state_root(),
            vrf_epoch_seed: next_state.vrf_epoch_seed,
            proposer: vkey.address(),
            phase: next_state.phase,
        };
        let block_hash = header.block_hash();
        let proposer_sig = vkey.sign_domain(PROPOSE_DOMAIN, &propose_signing_bytes(&header));
        let propose_msg = P2pMessage::ProposeBlock {
            header: header.clone(),
            transactions: accepted_txs.clone(),
            proposer_pubkey: vkey.public_key(),
            proposer_sig,
        };
        rt.seen_proposals.insert(block_hash);
        rt.pending_proposals
            .insert(block_hash, (header, accepted_txs, next_state));
        rt.broadcast_except(None, propose_msg);

        if rt.can_vote_as_validator(&vkey) {
            let vote = sign_vote(&vkey, height, round, block_hash);
            if rt.record_vote(vote.clone()).unwrap_or(false) {
                rt.broadcast_except(None, P2pMessage::PrecommitVote(vote));
            }
        }
        let _ = rt.try_finalize_bft_block(height, round, block_hash)?;
        Ok(block_hash)
    }
}

async fn write_frame<W: AsyncWriteExt + Unpin>(
    writer: &mut W,
    msg: &P2pMessage,
) -> Result<(), P2pError> {
    let bytes = bincode::serialize(msg).map_err(|e| P2pError::Codec(e.to_string()))?;
    if bytes.len() > MAX_FRAME_BYTES {
        return Err(P2pError::FrameTooLarge(bytes.len()));
    }
    writer
        .write_all(&(bytes.len() as u32).to_le_bytes())
        .await
        .map_err(|e| P2pError::Io(e.to_string()))?;
    writer
        .write_all(&bytes)
        .await
        .map_err(|e| P2pError::Io(e.to_string()))?;
    writer
        .flush()
        .await
        .map_err(|e| P2pError::Io(e.to_string()))?;
    Ok(())
}

async fn read_frame<R: AsyncReadExt + Unpin>(reader: &mut R) -> Result<P2pMessage, P2pError> {
    let mut len_buf = [0u8; 4];
    reader
        .read_exact(&mut len_buf)
        .await
        .map_err(|e| P2pError::Io(e.to_string()))?;
    let len = u32::from_le_bytes(len_buf) as usize;
    if len > MAX_FRAME_BYTES {
        return Err(P2pError::FrameTooLarge(len));
    }
    let mut buf = vec![0u8; len];
    reader
        .read_exact(&mut buf)
        .await
        .map_err(|e| P2pError::Io(e.to_string()))?;
    bincode::deserialize(&buf).map_err(|e| P2pError::Codec(e.to_string()))
}

async fn handle_connection(
    runtime: Arc<RwLock<NodeRuntime>>,
    stream: TcpStream,
    is_outbound: bool,
) -> Result<(), P2pError> {
    let (mut reader, mut writer) = stream.into_split();

    let (our_hello, chain_id, genesis_hash) = {
        let rt = runtime.read().await;
        (rt.build_hello(), rt.chain_id.clone(), rt.genesis_hash)
    };

    if is_outbound {
        write_frame(&mut writer, &P2pMessage::Hello(our_hello.clone())).await?;
    }

    let peer_hello = match read_frame(&mut reader).await? {
        P2pMessage::Hello(h) => h,
        _ => {
            return Err(P2pError::HandshakeRejected(
                "expected Hello as first frame".to_string(),
            ));
        }
    };
    peer_hello.verify(&chain_id, &genesis_hash)?;

    if !is_outbound {
        write_frame(&mut writer, &P2pMessage::Hello(our_hello)).await?;
    }

    let peer_addr = peer_hello.peer_pubkey.to_address();
    let (out_tx, mut out_rx) = mpsc::unbounded_channel::<P2pMessage>();

    let need_sync_from = {
        let mut rt = runtime.write().await;
        if peer_addr == rt.keypair.address() {
            return Ok(());
        }
        rt.peers.insert(
            peer_addr,
            PeerConn {
                info: PeerInfo {
                    peer_address: peer_addr.to_trng_string(),
                    listen_addr: peer_hello.listen_addr.clone(),
                    head_height: peer_hello.head_height,
                    head_hash: peer_hello.head_hash.to_hex(),
                },
                tx: out_tx.clone(),
            },
        );
        if peer_hello.head_height > rt.head_height {
            Some(rt.head_height + 1)
        } else {
            None
        }
    };

    if let Some(from_height) = need_sync_from {
        let _ = out_tx.send(P2pMessage::SyncRequest {
            from_height,
            max_blocks: MAX_SYNC_BATCH,
        });
    }

    let writer_task = tokio::spawn(async move {
        while let Some(msg) = out_rx.recv().await {
            if write_frame(&mut writer, &msg).await.is_err() {
                break;
            }
        }
    });

    while let Ok(msg) = read_frame(&mut reader).await {
        match msg {
            P2pMessage::Hello(_) => {}
            P2pMessage::GossipTx(tx) => {
                if !tx.verify_signature() {
                    continue;
                }
                let tx_id = tx.tx_id();
                let mut rt = runtime.write().await;
                if rt.seen_txs.insert(tx_id) {
                    rt.mempool.push(tx.clone());
                    rt.broadcast_except(Some(peer_addr), P2pMessage::GossipTx(tx));
                }
            }
            P2pMessage::GossipBlock(block) => {
                let mut rt = runtime.write().await;
                let height = block.header.height;
                if height > rt.head_height + 1 {
                    let from_h = rt.head_height + 1;
                    let _ = out_tx.send(P2pMessage::SyncRequest {
                        from_height: from_h,
                        max_blocks: MAX_SYNC_BATCH,
                    });
                    continue;
                }
                if let Ok(true) = rt.verify_and_apply_block(&block) {
                    let new_height = rt.head_height;
                    let new_hash = rt.head_hash.to_hex();
                    if let Some(conn) = rt.peers.get_mut(&peer_addr) {
                        conn.info.head_height = new_height;
                        conn.info.head_hash = new_hash;
                    }
                    rt.broadcast_except(Some(peer_addr), P2pMessage::GossipBlock(block));
                }
            }
            P2pMessage::ProposeBlock {
                header,
                transactions,
                proposer_pubkey,
                proposer_sig,
            } => {
                let block_hash = header.block_hash();
                if verify_domain(
                    &proposer_pubkey,
                    PROPOSE_DOMAIN,
                    &propose_signing_bytes(&header),
                    &proposer_sig,
                )
                .is_err()
                {
                    continue;
                }
                if proposer_pubkey.to_address() != header.proposer {
                    continue;
                }
                let mut rt = runtime.write().await;
                if header.chain_id != rt.chain_id {
                    continue;
                }
                if header.height > rt.head_height + 1 {
                    let from_h = rt.head_height + 1;
                    let _ = out_tx.send(P2pMessage::SyncRequest {
                        from_height: from_h,
                        max_blocks: MAX_SYNC_BATCH,
                    });
                    continue;
                }
                if header.height != rt.head_height + 1 || header.prev_hash != rt.head_hash {
                    continue;
                }
                if !rt.seen_proposals.insert(block_hash) {
                    continue;
                }
                // Replay transactions deterministically before voting!
                let mut next_state = rt.state.clone();
                next_state.advance_to_height(header.height);
                let mut valid = true;
                for tx in &transactions {
                    if next_state.apply_tx(tx, header.height).is_err() {
                        valid = false;
                        break;
                    }
                }
                if !valid || next_state.compute_state_root() != header.state_root {
                    continue;
                }
                let height = header.height;
                let round = header.round;
                rt.pending_proposals.insert(
                    block_hash,
                    (header.clone(), transactions.clone(), next_state),
                );
                rt.broadcast_except(
                    Some(peer_addr),
                    P2pMessage::ProposeBlock {
                        header,
                        transactions,
                        proposer_pubkey,
                        proposer_sig,
                    },
                );
                if let Some(vkey) = rt.validator_key.clone() {
                    if rt.can_vote_as_validator(&vkey) {
                        let vote = sign_vote(&vkey, height, round, block_hash);
                        if rt.record_vote(vote.clone()).unwrap_or(false) {
                            rt.broadcast_except(None, P2pMessage::PrecommitVote(vote));
                        }
                    }
                }
                let _ = rt.try_finalize_bft_block(height, round, block_hash);
            }
            P2pMessage::PrecommitVote(vote) => {
                let mut rt = runtime.write().await;
                let height = vote.height;
                let round = vote.round;
                let block_hash = vote.block_hash;
                if let Ok(true) = rt.record_vote(vote.clone()) {
                    rt.broadcast_except(Some(peer_addr), P2pMessage::PrecommitVote(vote));
                    let _ = rt.try_finalize_bft_block(height, round, block_hash);
                }
            }
            P2pMessage::SyncRequest {
                from_height,
                max_blocks,
            } => {
                let limit = (max_blocks.min(MAX_SYNC_BATCH)) as usize;
                let store = { runtime.read().await.store.clone() };
                if let Ok(blocks) = store.get_blocks_range(from_height, limit) {
                    let _ = out_tx.send(P2pMessage::SyncResponse { blocks });
                }
            }
            P2pMessage::SyncResponse { blocks } => {
                let mut rt = runtime.write().await;
                for block in blocks {
                    let _ = rt.verify_and_apply_block(&block);
                }
                let new_height = rt.head_height;
                let new_hash = rt.head_hash.to_hex();
                if let Some(conn) = rt.peers.get_mut(&peer_addr) {
                    if new_height >= conn.info.head_height {
                        conn.info.head_height = new_height;
                        conn.info.head_hash = new_hash;
                    }
                }
            }
        }
    }

    writer_task.abort();
    runtime.write().await.peers.remove(&peer_addr);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;
    use tokio::time::{sleep, Duration};
    use turing_consensus::LocalBftCluster;
    use turing_crypto::EncryptionKeypair;
    use turing_types::{Transaction, TxPayload, CHAIN_ID, OPS_PER_TRNG};

    fn find_nonce(seed: Hash, addr: Address) -> u64 {
        for n in 0..200_000u64 {
            let h = Hash::digest_domain(
                b"turing-bootstrap-pow-v1",
                &[&seed.0, &addr.0, &n.to_le_bytes()],
            );
            if h.0[0] < 32 {
                return n;
            }
        }
        panic!("bootstrap nonce not found");
    }

    #[tokio::test]
    async fn multi_hop_gossip_and_late_join_sync() {
        let genesis = GenesisConfig::canonical();
        let d_a = TempDir::new().unwrap();
        let d_b = TempDir::new().unwrap();
        let d_c = TempDir::new().unwrap();
        let d_d = TempDir::new().unwrap();

        let n_a = P2pHandle::start(
            "127.0.0.1:0",
            Keypair::from_seed([1u8; 32]),
            ChainStore::open(d_a.path().join("a.redb")).unwrap(),
            &genesis,
            vec![],
        )
        .await
        .unwrap();
        let n_b = P2pHandle::start(
            "127.0.0.1:0",
            Keypair::from_seed([2u8; 32]),
            ChainStore::open(d_b.path().join("b.redb")).unwrap(),
            &genesis,
            vec![n_a.local_addr().to_string()],
        )
        .await
        .unwrap();
        let n_c = P2pHandle::start(
            "127.0.0.1:0",
            Keypair::from_seed([3u8; 32]),
            ChainStore::open(d_c.path().join("c.redb")).unwrap(),
            &genesis,
            vec![n_b.local_addr().to_string()],
        )
        .await
        .unwrap();

        sleep(Duration::from_millis(200)).await;

        // Build Block 1 (bootstrap) and Block 2 (transfer) using LocalBftCluster.
        let val_keys: Vec<Keypair> = (0..4u8).map(|i| Keypair::from_seed([40 + i; 32])).collect();
        let mut cluster = LocalBftCluster::new(ChainState::from_genesis(genesis.clone()), val_keys);
        let step_seed = Hash::digest_domain(
            b"turing-epoch-vrf-step-v1",
            &[&cluster.head_state().vrf_epoch_seed.0, &1u64.to_le_bytes()],
        );
        let mut b1_txs = Vec::new();
        for i in 0..4u8 {
            let kp = Keypair::from_seed([40 + i; 32]);
            let enc = EncryptionKeypair::from_seed([80 + i; 32]);
            b1_txs.push(Transaction::new_signed(
                &kp,
                CHAIN_ID,
                0,
                0,
                TxPayload::SubmitGenesisBootstrapWork {
                    challenge_nonce: find_nonce(step_seed, kp.address()),
                    logit_merkle_root: Hash::digest(&[i + 1]),
                    output_hash: Hash::digest(&[i + 11]),
                    encryption_pubkey: enc.public_key(),
                    supported_models: vec!["qwen-2.5-32b-q4".to_string()],
                },
            ));
        }
        let (b1, _) = cluster
            .commit_block(
                b1_txs,
                genesis.genesis_timestamp_ms + 800,
                &[true, true, true, true],
            )
            .unwrap();
        let s1 = cluster.head_state().clone();

        let tx2 = Transaction::new_signed(
            &Keypair::from_seed([40u8; 32]),
            CHAIN_ID,
            1,
            0,
            TxPayload::Transfer {
                to: Keypair::from_seed([41u8; 32]).address(),
                amount: 5 * OPS_PER_TRNG,
            },
        );
        let (b2, _) = cluster
            .commit_block(
                vec![tx2.clone()],
                genesis.genesis_timestamp_ms + 1600,
                &[true, true, true, true],
            )
            .unwrap();
        let s2 = cluster.head_state().clone();
        let expected_root = s2.compute_state_root();

        n_a.commit_and_broadcast_block(b1, s1).await.unwrap();
        sleep(Duration::from_millis(200)).await;
        n_a.commit_and_broadcast_block(b2, s2).await.unwrap();
        sleep(Duration::from_millis(300)).await;

        // Multi-hop verification: A -> B -> C all converged on height 2 & identical state_root!
        assert_eq!(n_b.status_snapshot().await.head_height, 2);
        assert_eq!(n_c.status_snapshot().await.head_height, 2);
        assert_eq!(
            n_c.status_snapshot().await.state.compute_state_root(),
            expected_root
        );

        // Late-joining Node D connects only to C and catches up from genesis automatically.
        let n_d = P2pHandle::start(
            "127.0.0.1:0",
            Keypair::from_seed([4u8; 32]),
            ChainStore::open(d_d.path().join("d.redb")).unwrap(),
            &genesis,
            vec![n_c.local_addr().to_string()],
        )
        .await
        .unwrap();

        sleep(Duration::from_millis(350)).await;
        let snap_d = n_d.status_snapshot().await;
        assert_eq!(snap_d.head_height, 2);
        assert_eq!(snap_d.state.compute_state_root(), expected_root);
        assert_eq!(n_d.store().get_tx_height(&tx2.tx_id()).unwrap(), Some(2));
    }

    #[tokio::test]
    async fn rejects_wrong_genesis_peer() {
        let g1 = GenesisConfig::canonical();
        let mut g2 = g1.clone();
        g2.timestamp_headline = "Forked Wrong Genesis".to_string();

        let d1 = TempDir::new().unwrap();
        let d2 = TempDir::new().unwrap();
        let n1 = P2pHandle::start(
            "127.0.0.1:0",
            Keypair::from_seed([7u8; 32]),
            ChainStore::open(d1.path().join("n1.redb")).unwrap(),
            &g1,
            vec![],
        )
        .await
        .unwrap();
        let n2 = P2pHandle::start(
            "127.0.0.1:0",
            Keypair::from_seed([8u8; 32]),
            ChainStore::open(d2.path().join("n2.redb")).unwrap(),
            &g2,
            vec![n1.local_addr().to_string()],
        )
        .await
        .unwrap();

        sleep(Duration::from_millis(200)).await;
        assert!(n1.peers().await.is_empty());
        assert!(n2.peers().await.is_empty());
    }

    #[tokio::test]
    async fn four_independent_p2p_validators_finalize_via_tcp_votes_with_one_offline() {
        let genesis = GenesisConfig::canonical();
        let dirs: Vec<TempDir> = (0..4).map(|_| TempDir::new().unwrap()).collect();
        let keys: Vec<Keypair> = (0..4u8)
            .map(|i| Keypair::from_seed([100 + i; 32]))
            .collect();

        // Spawn 4 independent validator processes over real TCP sockets (full mesh).
        let v0 = P2pHandle::start(
            "127.0.0.1:0",
            keys[0].clone(),
            ChainStore::open(dirs[0].path().join("v0.redb")).unwrap(),
            &genesis,
            vec![],
        )
        .await
        .unwrap();
        v0.enable_validator(keys[0].clone()).await;

        let v1 = P2pHandle::start(
            "127.0.0.1:0",
            keys[1].clone(),
            ChainStore::open(dirs[1].path().join("v1.redb")).unwrap(),
            &genesis,
            vec![v0.local_addr().to_string()],
        )
        .await
        .unwrap();
        v1.enable_validator(keys[1].clone()).await;

        let v2 = P2pHandle::start(
            "127.0.0.1:0",
            keys[2].clone(),
            ChainStore::open(dirs[2].path().join("v2.redb")).unwrap(),
            &genesis,
            vec![v0.local_addr().to_string(), v1.local_addr().to_string()],
        )
        .await
        .unwrap();
        v2.enable_validator(keys[2].clone()).await;

        let v3 = P2pHandle::start(
            "127.0.0.1:0",
            keys[3].clone(),
            ChainStore::open(dirs[3].path().join("v3.redb")).unwrap(),
            &genesis,
            vec![
                v0.local_addr().to_string(),
                v1.local_addr().to_string(),
                v2.local_addr().to_string(),
            ],
        )
        .await
        .unwrap();
        v3.enable_validator(keys[3].clone()).await;

        sleep(Duration::from_millis(250)).await;

        // Bootstrap Block 1 via decentralized TCP ProposeBlock + PrecommitVotes.
        let step_seed = Hash::digest_domain(
            b"turing-epoch-vrf-step-v1",
            &[
                &v0.status_snapshot().await.state.vrf_epoch_seed.0,
                &1u64.to_le_bytes(),
            ],
        );
        let mut b1_txs = Vec::new();
        for i in 0..4u8 {
            let kp = Keypair::from_seed([100 + i; 32]);
            let enc = EncryptionKeypair::from_seed([150 + i; 32]);
            b1_txs.push(Transaction::new_signed(
                &kp,
                CHAIN_ID,
                0,
                0,
                TxPayload::SubmitGenesisBootstrapWork {
                    challenge_nonce: find_nonce(step_seed, kp.address()),
                    logit_merkle_root: Hash::digest(&[i + 1]),
                    output_hash: Hash::digest(&[i + 11]),
                    encryption_pubkey: enc.public_key(),
                    supported_models: vec!["qwen-2.5-32b-q4".to_string()],
                },
            ));
        }
        v0.propose_block(b1_txs, genesis.genesis_timestamp_ms + 800)
            .await
            .unwrap();
        sleep(Duration::from_millis(350)).await;
        assert_eq!(v0.status_snapshot().await.head_height, 1);
        assert_eq!(v1.status_snapshot().await.head_height, 1);
        assert_eq!(v2.status_snapshot().await.head_height, 1);

        // Simulate validator 3 offline (f = 1 Byzantine/fault tolerance).
        v3.runtime().write().await.validator_key = None;

        // Validator 1 proposes Block 2 (round-robin rotation).
        let tx2 = Transaction::new_signed(
            &keys[0],
            CHAIN_ID,
            1,
            0,
            TxPayload::Transfer {
                to: keys[1].address(),
                amount: 3 * OPS_PER_TRNG,
            },
        );
        v1.propose_block(vec![tx2.clone()], genesis.genesis_timestamp_ms + 1600)
            .await
            .unwrap();
        sleep(Duration::from_millis(350)).await;

        let r0 = v0.status_snapshot().await;
        let r1 = v1.status_snapshot().await;
        let r2 = v2.status_snapshot().await;
        assert_eq!(r0.head_height, 2);
        assert_eq!(r1.head_height, 2);
        assert_eq!(r2.head_height, 2);
        assert_eq!(r0.state.compute_state_root(), r1.state.compute_state_root());
        assert_eq!(r1.state.compute_state_root(), r2.state.compute_state_root());
        assert_eq!(v0.store().get_tx_height(&tx2.tx_id()).unwrap(), Some(2));

        // Validator 2 proposes Block 3 (continued round-robin rotation).
        let tx3 = Transaction::new_signed(
            &keys[1],
            CHAIN_ID,
            1,
            0,
            TxPayload::Transfer {
                to: keys[2].address(),
                amount: 2 * OPS_PER_TRNG,
            },
        );
        v2.propose_block(vec![tx3.clone()], genesis.genesis_timestamp_ms + 2400)
            .await
            .unwrap();
        sleep(Duration::from_millis(350)).await;

        assert_eq!(v0.status_snapshot().await.head_height, 3);
        assert_eq!(v1.status_snapshot().await.head_height, 3);
        assert_eq!(v2.status_snapshot().await.head_height, 3);
        assert!(v0.equivocations().await.is_empty());
    }
}
