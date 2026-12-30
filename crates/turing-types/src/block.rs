use crate::tx::Transaction;
use serde::{Deserialize, Serialize};
use turing_crypto::{Address, Hash, PublicKey, Signature};

/// Network lifecycle phase.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum NetworkPhase {
    /// Fair-launch Bitcoin-style bootstrap: 0% pre-mine, anyone earns genesis TRNG
    /// by solving deterministic Proof-of-Useful-Compute challenges.
    GenesisBootstrap,
    /// Decoupled sovereign L1: BFT/PoS finalizes blocks (<1s) for tx fees while
    /// 100% of new coin issuance is earned exclusively via verified AI compute.
    DecoupledMainnet,
}

/// Deterministic block header.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlockHeader {
    pub chain_id: String,
    pub height: u64,
    pub round: u64,
    pub timestamp_ms: u64,
    pub prev_hash: Hash,
    pub tx_root: Hash,
    pub state_root: Hash,
    pub vrf_epoch_seed: Hash,
    pub proposer: Address,
    pub phase: NetworkPhase,
}

impl BlockHeader {
    pub fn block_hash(&self) -> Hash {
        let bytes = bincode::serialize(self).expect("BlockHeader serializes cleanly");
        Hash::digest_domain(b"turing-block-hash-v1", &[&bytes])
    }
}

/// Signed BFT consensus vote (Prevote / Precommit).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Vote {
    pub height: u64,
    pub round: u64,
    pub block_hash: Hash,
    pub voter_pubkey: PublicKey,
    pub signature: Signature,
}

/// Quorum certificate proving `> 2/3` of validator stake committed a block.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuorumCert {
    pub height: u64,
    pub round: u64,
    pub block_hash: Hash,
    pub precommits: Vec<Vote>,
    pub total_voting_power: u128,
}

/// Complete finalized block.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Block {
    pub header: BlockHeader,
    pub transactions: Vec<Transaction>,
    pub qc: QuorumCert,
}

/// Verifiable proof that a validator signed two conflicting blocks at the same `(height, round)`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EquivocationEvidence {
    pub validator: Address,
    pub height: u64,
    pub round: u64,
    pub vote_a: Vote,
    pub vote_b: Vote,
}
