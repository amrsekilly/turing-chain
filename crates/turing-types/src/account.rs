use serde::{Deserialize, Serialize};
use turing_crypto::Address;

/// Standard user, validator, or worker account.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Account {
    pub balance: u128,
    pub nonce: u64,
    pub staked_validator: u128,
    pub staked_worker: u128,
}

/// Protocol-enforced spending and capability policy for a Native Agent Account.
///
/// Designed to neutralize prompt-injection wallet drains: even if an autonomous
/// AI agent's signing key is completely compromised, the L1 state machine rejects
/// any transaction violating these limits and allows instant owner freeze.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentPolicy {
    /// Maximum ops spendable in a single transaction.
    pub max_per_tx: u128,
    /// Maximum cumulative ops spendable within `window_blocks`.
    pub max_per_window: u128,
    /// Sliding/resetting window size in blocks.
    pub window_blocks: u64,
    /// If non-empty, agent transfers/jobs may only target these addresses.
    pub allowed_recipients: Vec<Address>,
    /// If non-empty, agent compute jobs may only invoke these model IDs.
    pub allowed_models: Vec<String>,
    /// Block height after which the agent key automatically expires.
    pub expires_at_height: u64,
    /// Emergency owner kill-switch. When true, all agent actions fail immediately.
    pub frozen: bool,
}

/// Tracks cumulative spending inside the current policy window.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentSpendWindow {
    pub window_start_height: u64,
    pub spent_in_window: u128,
}

/// First-class Native Agent Account controlled by an `owner` with a bounded
/// delegated `agent_key`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentAccount {
    pub agent_address: Address,
    pub owner: Address,
    pub policy: AgentPolicy,
    pub spend_window: AgentSpendWindow,
    pub escrow_balance: u128,
}
