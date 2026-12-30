//! Decoupled two-phase BFT consensus engine for Turing Chain (`TRNG`).
//!
//! Block ordering and sub-second finality are secured exclusively by staked BFT
//! validators via Ed25519-signed [`QuorumCert`]s (`> 2/3` voting power), while
//! 100% of newly minted TRNG issuance is earned by verified AI compute workers.

use std::collections::{BTreeMap, BTreeSet};
use thiserror::Error;
use turing_crypto::{merkle_root, verify_domain, Address, Hash, Keypair, PublicKey};
use turing_state::{ChainState, StateError, TxOutcome};
use turing_types::{Block, BlockHeader, EquivocationEvidence, QuorumCert, Transaction, Vote};

const VOTE_DOMAIN: &[u8] = b"turing-bft-precommit-v1";

#[derive(Debug, Error)]
pub enum ConsensusError {
    #[error("invalid quorum certificate: insufficient voting power ({got} / {total})")]
    InsufficientQuorum { got: u128, total: u128 },
    #[error("invalid signature on vote")]
    InvalidVoteSignature,
    #[error("vote does not match block hash or height/round")]
    VoteMismatch,
    #[error("duplicate vote from validator")]
    DuplicateVote,
    #[error("unknown validator")]
    UnknownValidator,
    #[error("state transition error: {0}")]
    State(#[from] StateError),
}

/// Canonical signing message for a BFT precommit vote.
pub fn vote_signing_bytes(height: u64, round: u64, block_hash: &Hash) -> Vec<u8> {
    let mut buf = Vec::with_capacity(48);
    buf.extend_from_slice(&height.to_le_bytes());
    buf.extend_from_slice(&round.to_le_bytes());
    buf.extend_from_slice(&block_hash.0);
    buf
}

/// Signs a BFT precommit vote with a validator's Ed25519 keypair.
pub fn sign_vote(keypair: &Keypair, height: u64, round: u64, block_hash: Hash) -> Vote {
    let msg = vote_signing_bytes(height, round, &block_hash);
    let signature = keypair.sign_domain(VOTE_DOMAIN, &msg);
    Vote {
        height,
        round,
        block_hash,
        voter_pubkey: keypair.public_key(),
        signature,
    }
}

/// Verifies a [`QuorumCert`] enforces `> 2/3` of total validator stake.
pub fn verify_quorum_cert(
    qc: &QuorumCert,
    validators: &BTreeMap<Address, u128>,
) -> Result<(), ConsensusError> {
    let total_stake: u128 = validators.values().sum();
    if total_stake == 0 {
        return Err(ConsensusError::InsufficientQuorum { got: 0, total: 0 });
    }
    let mut seen = BTreeSet::new();
    let mut power = 0u128;

    for vote in &qc.precommits {
        if vote.height != qc.height || vote.round != qc.round || vote.block_hash != qc.block_hash {
            return Err(ConsensusError::VoteMismatch);
        }
        let voter_addr = vote.voter_pubkey.to_address();
        if !seen.insert(voter_addr) {
            return Err(ConsensusError::DuplicateVote);
        }
        let stake = validators
            .get(&voter_addr)
            .copied()
            .ok_or(ConsensusError::UnknownValidator)?;
        let msg = vote_signing_bytes(vote.height, vote.round, &vote.block_hash);
        verify_domain(&vote.voter_pubkey, VOTE_DOMAIN, &msg, &vote.signature)
            .map_err(|_| ConsensusError::InvalidVoteSignature)?;
        power += stake;
    }

    // Strict BFT supermajority: power * 3 > total_stake * 2
    if power * 3 <= total_stake * 2 {
        return Err(ConsensusError::InsufficientQuorum {
            got: power,
            total: total_stake,
        });
    }
    Ok(())
}

/// Detects double-signing equivocation by comparing two votes at the same `(height, round)`.
pub fn detect_equivocation(vote_a: &Vote, vote_b: &Vote) -> Option<EquivocationEvidence> {
    if vote_a.voter_pubkey != vote_b.voter_pubkey
        || vote_a.height != vote_b.height
        || vote_a.round != vote_b.round
        || vote_a.block_hash == vote_b.block_hash
    {
        return None;
    }
    let msg_a = vote_signing_bytes(vote_a.height, vote_a.round, &vote_a.block_hash);
    let msg_b = vote_signing_bytes(vote_b.height, vote_b.round, &vote_b.block_hash);
    if verify_domain(&vote_a.voter_pubkey, VOTE_DOMAIN, &msg_a, &vote_a.signature).is_err()
        || verify_domain(&vote_b.voter_pubkey, VOTE_DOMAIN, &msg_b, &vote_b.signature).is_err()
    {
        return None;
    }
    Some(EquivocationEvidence {
        validator: vote_a.voter_pubkey.to_address(),
        height: vote_a.height,
        round: vote_a.round,
        vote_a: vote_a.clone(),
        vote_b: vote_b.clone(),
    })
}

/// Single validator node view holding its signing key and replicated state.
pub struct ValidatorNode {
    pub keypair: Keypair,
    pub state: ChainState,
}

impl ValidatorNode {
    pub fn address(&self) -> Address {
        self.keypair.address()
    }

    pub fn pubkey(&self) -> PublicKey {
        self.keypair.public_key()
    }
}

/// In-process multi-validator BFT cluster used for devnet (`turingd`), CLI demos,
/// and deterministic safety/liveness testing.
pub struct LocalBftCluster {
    pub nodes: Vec<ValidatorNode>,
    pub chain: Vec<Block>,
    pub last_block_hash: Hash,
}

impl LocalBftCluster {
    /// Boots a cluster from identical genesis state across `validator_keys`.
    pub fn new(genesis_state: ChainState, validator_keys: Vec<Keypair>) -> Self {
        let last_block_hash = genesis_state.genesis_hash;
        let nodes = validator_keys
            .into_iter()
            .map(|kp| ValidatorNode {
                keypair: kp,
                state: genesis_state.clone(),
            })
            .collect();
        Self {
            nodes,
            chain: Vec::new(),
            last_block_hash,
        }
    }

    /// Proposes, votes (`> 2/3` Ed25519 QuorumCert), and commits a finalized block
    /// across all online nodes. `online_mask` lets tests simulate offline/Byzantine validators.
    pub fn commit_block(
        &mut self,
        txs: Vec<Transaction>,
        timestamp_ms: u64,
        online_mask: &[bool],
    ) -> Result<(Block, Vec<TxOutcome>), ConsensusError> {
        let height = self.nodes[0].state.height + 1;
        let round = 0u64;
        let proposer_idx = (height as usize) % self.nodes.len();
        let proposer = self.nodes[proposer_idx].address();

        // Execute txs on a staging copy of leader state to compute exact state root.
        let mut leader_next = self.nodes[0].state.clone();
        leader_next.advance_to_height(height);
        let mut outcomes = Vec::with_capacity(txs.len());
        for tx in &txs {
            outcomes.push(leader_next.apply_tx(tx, height)?);
        }

        let tx_hashes: Vec<Hash> = txs.iter().map(|t| t.tx_id()).collect();
        let header = BlockHeader {
            chain_id: leader_next.chain_id.clone(),
            height,
            round,
            timestamp_ms,
            prev_hash: self.last_block_hash,
            tx_root: merkle_root(&tx_hashes),
            state_root: leader_next.compute_state_root(),
            vrf_epoch_seed: leader_next.vrf_epoch_seed,
            proposer,
            phase: leader_next.phase,
        };
        let block_hash = header.block_hash();

        // Gather Ed25519 precommit votes from online validators (phase 1+ uses stake weights;
        // phase 0 genesis bootstrap uses equal 1-vote-per-node authority for bootstrap).
        let use_equal_bootstrap_weights = self.nodes[0].state.validators.is_empty();
        let weight_map: BTreeMap<Address, u128> = if use_equal_bootstrap_weights {
            self.nodes.iter().map(|n| (n.address(), 1)).collect()
        } else {
            self.nodes[0].state.validators.clone()
        };

        let mut precommits = Vec::new();
        let mut total_voting_power = 0u128;
        for (idx, node) in self.nodes.iter().enumerate() {
            let is_online = online_mask.get(idx).copied().unwrap_or(true);
            if !is_online {
                continue;
            }
            if let Some(&w) = weight_map.get(&node.address()) {
                precommits.push(sign_vote(&node.keypair, height, round, block_hash));
                total_voting_power += w;
            }
        }

        let qc = QuorumCert {
            height,
            round,
            block_hash,
            precommits,
            total_voting_power,
        };
        verify_quorum_cert(&qc, &weight_map)?;

        let block = Block {
            header,
            transactions: txs,
            qc,
        };

        // Commit identically to all online replicas.
        for (idx, node) in self.nodes.iter_mut().enumerate() {
            if online_mask.get(idx).copied().unwrap_or(true) {
                node.state = leader_next.clone();
            }
        }
        self.last_block_hash = block_hash;
        self.chain.push(block.clone());
        Ok((block, outcomes))
    }

    pub fn head_state(&self) -> &ChainState {
        &self.nodes[0].state
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use turing_crypto::EncryptionKeypair;
    use turing_types::{GenesisConfig, TxPayload, CHAIN_ID};

    fn make_keys() -> Vec<Keypair> {
        (0..4u8).map(|i| Keypair::from_seed([20 + i; 32])).collect()
    }

    fn find_nonce(seed: Hash, addr: Address) -> u64 {
        for n in 0..100_000u64 {
            let h = Hash::digest_domain(
                b"turing-bootstrap-pow-v1",
                &[&seed.0, &addr.0, &n.to_le_bytes()],
            );
            if h.0[0] < 32 {
                return n;
            }
        }
        panic!("nonce not found");
    }

    #[test]
    fn four_node_bft_finalizes_with_one_offline_and_blocks_minority() {
        let genesis = ChainState::from_genesis(GenesisConfig::canonical());
        let mut cluster = LocalBftCluster::new(genesis, make_keys());

        // Bootstrap all 4 nodes in block 1 (3 of 4 online = 75% > 66.7% -> commits!).
        let next_seed = Hash::digest_domain(
            b"turing-epoch-vrf-step-v1",
            &[&cluster.head_state().vrf_epoch_seed.0, &1u64.to_le_bytes()],
        );
        let mut txs = Vec::new();
        for i in 0..4u8 {
            let kp = Keypair::from_seed([20 + i; 32]);
            let enc = EncryptionKeypair::from_seed([60 + i; 32]);
            txs.push(Transaction::new_signed(
                &kp,
                CHAIN_ID,
                0,
                0,
                TxPayload::SubmitGenesisBootstrapWork {
                    challenge_nonce: find_nonce(next_seed, kp.address()),
                    logit_merkle_root: Hash::digest(&[i + 1]),
                    output_hash: Hash::digest(&[i + 10]),
                    encryption_pubkey: enc.public_key(),
                    supported_models: vec!["qwen-2.5-32b-q4".to_string()],
                },
            ));
        }

        // 3 of 4 online (f=1 tolerated!) succeeds.
        let (block, _) = cluster
            .commit_block(txs, 1_798_588_801_000, &[true, true, true, false])
            .unwrap();
        assert_eq!(block.header.height, 1);
        assert_eq!(
            cluster.nodes[0].state.compute_state_root(),
            cluster.nodes[2].state.compute_state_root()
        );

        // Only 2 of 4 online (50% <= 66.7%) MUST fail safety check!
        let err = cluster
            .commit_block(vec![], 1_798_588_802_000, &[true, true, false, false])
            .unwrap_err();
        assert!(matches!(err, ConsensusError::InsufficientQuorum { .. }));
    }

    #[test]
    fn equivocation_double_sign_is_detected() {
        let kp = Keypair::from_seed([99u8; 32]);
        let v1 = sign_vote(&kp, 5, 0, Hash::digest(b"block-A"));
        let v2 = sign_vote(&kp, 5, 0, Hash::digest(b"block-B"));
        let evidence = detect_equivocation(&v1, &v2).expect("must catch double sign");
        assert_eq!(evidence.validator, kp.address());
        assert_eq!(evidence.height, 5);
        assert!(detect_equivocation(&v1, &v1).is_none());
    }
}
