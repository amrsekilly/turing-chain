//! Core protocol types for Turing Chain (`TRNG` — `turingchain.org`).

pub mod account;
pub mod block;
pub mod compute;
pub mod genesis;
pub mod governance;
pub mod tx;

pub use account::{Account, AgentAccount, AgentPolicy, AgentSpendWindow};
pub use block::{Block, BlockHeader, EquivocationEvidence, NetworkPhase, QuorumCert, Vote};
pub use compute::{
    AuditVerdict, ComputeJob, ComputeWorker, ExecutionCommitment, JobStatus, ModelSpec,
    PrivacyTier, TeeQuote, VerificationTier,
};
pub use genesis::{GenesisConfig, GENESIS_HEADLINE};
pub use governance::{GovAction, GovChamber, GovernanceProposal, ProposalStatus};
pub use tx::{Transaction, TxPayload};

/// Base unit precision: `1 TRNG = 1,000,000,000 ops` (9 decimals).
pub const OPS_PER_TRNG: u128 = 1_000_000_000;

/// Immutable hard supply cap: `21,000,000 TRNG` (Bitcoin-aligned ceiling).
pub const MAX_SUPPLY_TRNG: u128 = 21_000_000;

/// Immutable hard supply cap in base units (`ops`).
pub const MAX_SUPPLY_OPS: u128 = MAX_SUPPLY_TRNG * OPS_PER_TRNG;

/// Canonical chain identifier.
pub const CHAIN_ID: &str = "turing-mainnet-1";

/// Protocol human-readable domain.
pub const PROTOCOL_DOMAIN: &str = "turingchain.org";
