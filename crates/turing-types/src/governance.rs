use crate::compute::ModelSpec;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use turing_crypto::Address;

/// Bicameral governance chambers.
/// Neither token whales alone nor GPU cartels alone can push operational changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum GovChamber {
    Staker,
    ComputeWorker,
}

/// Strictly operational governance actions.
///
/// NOTE: By construction of this Rust enum, governance CANNOT alter `MAX_SUPPLY_OPS`,
/// disable the burn-and-mint cap, or print unbacked coins.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum GovAction {
    RegisterModel(ModelSpec),
    DeprecateModel(String),
    UpdateAuditRateBps(u16),
    UpdateFeeBurnFloor(u128),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProposalStatus {
    Active,
    Executed,
    Rejected,
}

/// Dual-chamber operational governance proposal with mandatory timelock.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GovernanceProposal {
    pub id: u64,
    pub proposer: Address,
    pub title: String,
    pub action: GovAction,
    pub created_height: u64,
    pub voting_ends_height: u64,
    pub execute_after_height: u64,
    pub staker_yes_weight: u128,
    pub staker_no_weight: u128,
    pub worker_yes_weight: u128,
    pub worker_no_weight: u128,
    pub staker_votes: BTreeMap<Address, bool>,
    pub worker_votes: BTreeMap<Address, bool>,
    pub status: ProposalStatus,
}
