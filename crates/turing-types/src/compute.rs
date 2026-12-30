use serde::{Deserialize, Serialize};
use turing_crypto::{Address, EncryptionPublicKey, Hash, Signature};

/// Privacy mode for verifiable AI compute jobs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum PrivacyTier {
    /// Default low-cost tier: prompts stay off-chain E2E encrypted to the
    /// VRF-assigned worker, with an ephemeral auditor envelope for spot-checks.
    StandardEncryptedP2P,
    /// High-privacy tier: executed inside Confidential Computing GPU enclaves
    /// (NVIDIA H100/B200 CC, Intel TDX) so even the host operator cannot read prompts.
    ConfidentialTee,
}

/// Verification assurance tier for a compute job.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum VerificationTier {
    /// Default fast tier: optimistic acceptance + random VRF spot-check audits
    /// backed by heavy collateral slashing.
    OptimisticAudited,
    /// Hardware TEE attestation quote verified against pinned enclave measurements.
    TeeAttested,
    /// Opt-in Zero-Knowledge ML proof (STARK/SNARK) for supported compact models.
    ZkVerified,
}

/// Standardized deterministic open-weight model entry approved on-chain.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelSpec {
    pub model_id: String,
    pub weights_digest: Hash,
    pub runtime_container_digest: Hash,
    /// Minimum compute units billed per inference call for fee-burn floor calculation.
    pub base_compute_units: u64,
    pub deterministic_seed: u64,
    pub deprecated: bool,
}

/// Registered GPU/CPU compute provider staked to prevent dishonest execution.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComputeWorker {
    pub address: Address,
    pub encryption_pubkey: EncryptionPublicKey,
    pub stake: u128,
    pub supported_models: Vec<String>,
    pub tee_capable: bool,
    pub jobs_completed: u64,
    pub frauds_committed: u64,
    pub audits_performed: u64,
    pub active: bool,
}

/// Cryptographic commitment produced by a worker after executing a deterministic job.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecutionCommitment {
    pub job_id: Hash,
    pub model_id: String,
    pub output_hash: Hash,
    /// Merkle root over quantized step-by-step logit vectors (catches model substitution).
    pub logit_merkle_root: Hash,
    pub token_count: u32,
    pub compute_units: u64,
}

/// Placeholder envelope for a signed hardware TEE quote (H100 CC / TDX / SEV-SNP).
/// Mainnet verifies vendor root certificate chains in `turing-state`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TeeQuote {
    pub enclave_measurement: Hash,
    pub report_data_hash: Hash,
    pub signature: Signature,
}

/// Audit verdict submitted by a VRF-selected independent auditor.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditVerdict {
    pub job_id: Hash,
    pub auditor: Address,
    pub matched: bool,
    pub auditor_logit_merkle_root: Hash,
    pub auditor_output_hash: Hash,
}

/// Lifecycle state of an on-chain compute job.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum JobStatus {
    /// Escrowed and blindly assigned to a VRF-selected worker.
    Assigned,
    /// Commitment submitted; awaiting optimistic challenge window expiry.
    Submitted,
    /// Randomly selected for secret/blind VRF spot-check audit.
    Auditing,
    /// Verified honest; worker paid + BME subsidy minted.
    Finalized,
    /// Fraud proved by auditor; worker slashed (50% burn / 50% bounty), requester refunded.
    Slashed,
}

/// On-chain record of a verifiable AI compute job (prompts remain off-chain!).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComputeJob {
    pub job_id: Hash,
    pub requester: Address,
    pub model_id: String,
    pub prompt_hash: Hash,
    pub compute_units: u64,
    pub budget_escrow: u128,
    pub burned_fee: u128,
    pub privacy_tier: PrivacyTier,
    pub verification_tier: VerificationTier,
    pub assigned_worker: Address,
    pub assigned_auditor: Option<Address>,
    pub commitment: Option<ExecutionCommitment>,
    pub submitted_at_height: Option<u64>,
    pub challenge_deadline_height: Option<u64>,
    pub status: JobStatus,
}
