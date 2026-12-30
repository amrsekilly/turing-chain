use thiserror::Error;

/// Deterministic state-transition errors returned by `turing-state`.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum StateError {
    #[error("wrong chain id: expected {expected}, got {got}")]
    WrongChainId { expected: String, got: String },
    #[error("invalid transaction signature")]
    InvalidSignature,
    #[error("invalid nonce: expected {expected}, got {got}")]
    InvalidNonce { expected: u64, got: u64 },
    #[error("insufficient balance: need {need}, have {have}")]
    InsufficientBalance { need: u128, have: u128 },
    #[error("amount must be greater than zero")]
    ZeroAmount,
    #[error("agent account already exists")]
    AgentAlreadyExists,
    #[error("agent account not found")]
    AgentNotFound,
    #[error("unauthorized: only agent owner may perform this action")]
    UnauthorizedOwner,
    #[error("unauthorized: signer is not the delegated agent key")]
    UnauthorizedAgent,
    #[error("agent account is frozen by owner kill-switch")]
    AgentFrozen,
    #[error("agent policy expired at height {expired_at} (current {current})")]
    AgentExpired { expired_at: u64, current: u64 },
    #[error("agent per-tx spending cap exceeded: limit {limit}, requested {requested}")]
    AgentPerTxLimitExceeded { limit: u128, requested: u128 },
    #[error("agent window spending cap exceeded: remaining {remaining}, requested {requested}")]
    AgentWindowLimitExceeded { remaining: u128, requested: u128 },
    #[error("recipient is not in agent policy allowlist")]
    RecipientNotAllowed,
    #[error("model `{0}` is not in agent policy allowlist")]
    ModelNotAllowed(String),
    #[error("stake below minimum required ({min})")]
    StakeBelowMinimum { min: u128 },
    #[error("model `{0}` not found or deprecated")]
    ModelUnavailable(String),
    #[error("no eligible compute worker available")]
    NoEligibleWorker,
    #[error("job budget below mandatory fee-burn floor ({min_burn})")]
    BudgetBelowBurnFloor { min_burn: u128 },
    #[error("compute job not found")]
    JobNotFound,
    #[error("invalid compute job state")]
    InvalidJobState,
    #[error("unauthorized worker or auditor")]
    UnauthorizedComputeActor,
    #[error("challenge window has not expired yet (deadline {deadline}, current {current})")]
    ChallengeWindowActive { deadline: u64, current: u64 },
    #[error("genesis bootstrap already completed")]
    BootstrapComplete,
    #[error("invalid genesis bootstrap proof")]
    InvalidBootstrapProof,
    #[error("invalid governance parameter bounds: {0}")]
    InvalidGovParameter(String),
    #[error("governance proposal not found")]
    ProposalNotFound,
    #[error("governance proposal is not active")]
    ProposalNotActive,
    #[error("governance voting period ended")]
    VotingEnded,
    #[error("governance timelock still active (execute after {execute_after}, current {current})")]
    TimelockActive { execute_after: u64, current: u64 },
    #[error("governance proposal did not pass bicameral dual-chamber approval")]
    BicameralQuorumNotMet,
    #[error("insufficient voting weight in chamber")]
    InsufficientVotingWeight,
    #[error("contract not found")]
    ContractNotFound,
    #[error("WASM execution failed: {0}")]
    VmFailure(String),
}
