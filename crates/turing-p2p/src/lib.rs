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
use turing_consensus::{verify_quorum_cert, vote_signing_bytes};
use turing_crypto::{verify_domain, Address, Hash, Keypair, PublicKey, Signature};
use turing_state::ChainState;
use turing_storage::{ChainStore, StorageError};
use turing_types::{Block, GenesisConfig, Transaction};

const HELLO_DOMAIN: &[u8] = b"turing-p2p-hello-v1";
const VOTE_DOMAIN: &[u8] = b"turing-bft-precommit-v1";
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
    SyncRequest { from_height: u64, max_blocks: u32 },
    SyncResponse { blocks: Vec<Block> },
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
    pub store: ChainStore,
    pub state: ChainState,
    pub head_height: u64,
    pub head_hash: Hash,
    pub mempool: Vec<Transaction>,
    seen_txs: HashSet<Hash>,
    seen_blocks: HashSet<Hash>,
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
        Ok(true)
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
            store: store.clone(),
            state,
            head_height,
            head_hash,
            mempool: Vec::new(),
            seen_txs: HashSet::new(),
            seen_blocks,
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
}
