use crate::account::AgentPolicy;
use crate::compute::{AuditVerdict, ExecutionCommitment, PrivacyTier, TeeQuote, VerificationTier};
use crate::governance::{GovAction, GovChamber};
use serde::{Deserialize, Serialize};
use turing_crypto::{
    verify_domain, Address, EncryptionPublicKey, Hash, Keypair, PublicKey, Signature,
};

const TX_SIGN_DOMAIN: &[u8] = b"turing-tx-v1";

/// Native Turing Chain transaction payloads.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum TxPayload {
    Transfer {
        to: Address,
        amount: u128,
    },
    /// Creates a protocol-enforced Native Agent Account funded from owner.
    CreateAgentAccount {
        agent_address: Address,
        initial_funding: u128,
        policy: AgentPolicy,
    },
    UpdateAgentPolicy {
        agent_address: Address,
        policy: AgentPolicy,
    },
    /// Instant emergency owner kill-switch.
    FreezeAgentAccount {
        agent_address: Address,
        frozen: bool,
    },
    /// Autonomous agent spends from its bounded Native Agent Account.
    AgentSpend {
        agent_address: Address,
        to: Address,
        amount: u128,
    },
    StakeValidator {
        amount: u128,
    },
    UnstakeValidator {
        amount: u128,
    },
    RegisterComputeWorker {
        encryption_pubkey: EncryptionPublicKey,
        stake: u128,
        supported_models: Vec<String>,
        tee_capable: bool,
    },
    /// Phase 0 permissionless fair-launch Proof-of-Useful-Compute bootstrap.
    SubmitGenesisBootstrapWork {
        challenge_nonce: u64,
        logit_merkle_root: Hash,
        output_hash: Hash,
        encryption_pubkey: EncryptionPublicKey,
        supported_models: Vec<String>,
    },
    /// Submits a verifiable AI compute job (prompt stays off-chain; only hash committed).
    SubmitComputeJob {
        /// Optional Native Agent Account paying for this job.
        agent_account: Option<Address>,
        model_id: String,
        prompt_hash: Hash,
        compute_units: u64,
        max_budget: u128,
        privacy_tier: PrivacyTier,
        verification_tier: VerificationTier,
    },
    CommitComputeResult {
        commitment: ExecutionCommitment,
        tee_quote: Option<TeeQuote>,
    },
    SubmitAuditVerdict {
        verdict: AuditVerdict,
    },
    FinalizeComputeJob {
        job_id: Hash,
    },
    SubmitGovProposal {
        title: String,
        action: GovAction,
    },
    VoteGovProposal {
        proposal_id: u64,
        chamber: GovChamber,
        approve: bool,
    },
    ExecuteGovProposal {
        proposal_id: u64,
    },
    DeployWasmContract {
        wasm_bytes: Vec<u8>,
    },
    CallWasmContract {
        contract_address: Address,
        entry_fn: String,
        fuel_limit: u64,
        agent_account: Option<Address>,
    },
}

/// Signed transaction envelope.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Transaction {
    pub chain_id: String,
    pub sender_pubkey: PublicKey,
    pub nonce: u64,
    pub fee: u128,
    pub payload: TxPayload,
    pub signature: Signature,
}

impl Transaction {
    /// Canonical signing bytes (excludes `signature`).
    pub fn signing_bytes(
        chain_id: &str,
        sender_pubkey: &PublicKey,
        nonce: u64,
        fee: u128,
        payload: &TxPayload,
    ) -> Vec<u8> {
        let mut buf = Vec::new();
        buf.extend_from_slice(chain_id.as_bytes());
        buf.extend_from_slice(&sender_pubkey.0);
        buf.extend_from_slice(&nonce.to_le_bytes());
        buf.extend_from_slice(&fee.to_le_bytes());
        let encoded_payload = bincode::serialize(payload).expect("TxPayload serializes cleanly");
        buf.extend_from_slice(&encoded_payload);
        buf
    }

    /// Creates and signs a new transaction.
    pub fn new_signed(
        keypair: &Keypair,
        chain_id: &str,
        nonce: u64,
        fee: u128,
        payload: TxPayload,
    ) -> Self {
        let sender_pubkey = keypair.public_key();
        let msg = Self::signing_bytes(chain_id, &sender_pubkey, nonce, fee, &payload);
        let signature = keypair.sign_domain(TX_SIGN_DOMAIN, &msg);
        Self {
            chain_id: chain_id.to_string(),
            sender_pubkey,
            nonce,
            fee,
            payload,
            signature,
        }
    }

    /// Verifies the Ed25519 signature over the transaction payload.
    pub fn verify_signature(&self) -> bool {
        let msg = Self::signing_bytes(
            &self.chain_id,
            &self.sender_pubkey,
            self.nonce,
            self.fee,
            &self.payload,
        );
        verify_domain(&self.sender_pubkey, TX_SIGN_DOMAIN, &msg, &self.signature).is_ok()
    }

    pub fn sender(&self) -> Address {
        self.sender_pubkey.to_address()
    }

    pub fn tx_id(&self) -> Hash {
        let bytes = bincode::serialize(self).expect("Transaction serializes cleanly");
        Hash::digest_domain(b"turing-tx-id-v1", &[&bytes])
    }
}
