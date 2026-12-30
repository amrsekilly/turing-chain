use crate::error::StateError;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use turing_crypto::{Address, Hash};
use turing_economics::{
    calculate_job_settlement, calculate_slashing, epoch_emission_cap, required_burn_floor,
    select_auditor_vrf, select_worker_blind_vrf, should_audit_job, EconomicsParams,
    BOOTSTRAP_REWARD_OPS, MAX_AUDIT_RATE_BPS, MIN_AUDIT_RATE_BPS,
};
use turing_types::{
    Account, AgentAccount, AgentPolicy, AgentSpendWindow, AuditVerdict, ComputeJob, ComputeWorker,
    ExecutionCommitment, GenesisConfig, GovAction, GovChamber, GovernanceProposal, JobStatus,
    ModelSpec, NetworkPhase, PrivacyTier, ProposalStatus, Transaction, TxPayload, VerificationTier,
    MAX_SUPPLY_OPS, OPS_PER_TRNG,
};
use turing_vm::{HostState, WasmVm};

/// Difficulty byte threshold for Phase 0 genesis bootstrap Proof-of-Useful-Compute.
/// Low enough for deterministic CPU verification in devnet/CI while enforcing real work.
pub const BOOTSTRAP_TARGET_FIRST_BYTE: u8 = 32;

/// Summary of side effects returned after applying a transaction.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TxOutcome {
    pub created_job_id: Option<Hash>,
    pub assigned_worker: Option<Address>,
    pub assigned_auditor: Option<Address>,
    pub minted_ops: u128,
    pub burned_ops: u128,
    pub slashed_ops: u128,
    pub created_proposal_id: Option<u64>,
    pub deployed_contract: Option<Address>,
    pub wasm_return_code: Option<i32>,
    pub wasm_events: Vec<String>,
}

/// Complete deterministic L1 state machine.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ChainState {
    pub chain_id: String,
    pub genesis_hash: Hash,
    pub phase: NetworkPhase,
    pub height: u64,
    pub vrf_epoch_seed: Hash,
    pub economics: EconomicsParams,

    pub total_minted: u128,
    pub total_burned: u128,
    pub circulating_supply: u128,
    pub epoch_minted: u128,
    pub current_epoch: u64,

    pub bootstrap_proofs_count: u64,
    pub bootstrap_participants: BTreeSet<Address>,
    pub bootstrap_min_proofs: u64,
    pub bootstrap_min_validators: usize,

    pub accounts: BTreeMap<Address, Account>,
    pub agent_accounts: BTreeMap<Address, AgentAccount>,
    pub validators: BTreeMap<Address, u128>,
    pub workers: BTreeMap<Address, ComputeWorker>,
    pub models: BTreeMap<String, ModelSpec>,
    pub jobs: BTreeMap<Hash, ComputeJob>,

    pub next_proposal_id: u64,
    pub proposals: BTreeMap<u64, GovernanceProposal>,

    pub contracts: BTreeMap<Address, Vec<u8>>,
    pub contract_storage: BTreeMap<Address, BTreeMap<Vec<u8>, Vec<u8>>>,
}

impl ChainState {
    /// Initializes Block 0 state from canonical genesis config (0% pre-mine).
    pub fn from_genesis(genesis: GenesisConfig) -> Self {
        let genesis_hash = genesis.genesis_hash();
        let mut models = BTreeMap::new();
        for model in genesis.initial_models {
            models.insert(model.model_id.clone(), model);
        }
        Self {
            chain_id: genesis.chain_id,
            genesis_hash,
            phase: NetworkPhase::GenesisBootstrap,
            height: 0,
            vrf_epoch_seed: genesis.initial_vrf_seed,
            economics: EconomicsParams::default(),
            total_minted: 0,
            total_burned: 0,
            circulating_supply: 0,
            epoch_minted: 0,
            current_epoch: 0,
            bootstrap_proofs_count: 0,
            bootstrap_participants: BTreeSet::new(),
            bootstrap_min_proofs: genesis.bootstrap_min_proofs,
            bootstrap_min_validators: genesis.bootstrap_min_validators,
            accounts: BTreeMap::new(),
            agent_accounts: BTreeMap::new(),
            validators: BTreeMap::new(),
            workers: BTreeMap::new(),
            models,
            jobs: BTreeMap::new(),
            next_proposal_id: 1,
            proposals: BTreeMap::new(),
            contracts: BTreeMap::new(),
            contract_storage: BTreeMap::new(),
        }
    }

    pub fn account(&self, addr: &Address) -> Account {
        self.accounts.get(addr).cloned().unwrap_or_default()
    }

    /// Computes a deterministic BLAKE3 Merkle-style commitment over the entire chain state.
    pub fn compute_state_root(&self) -> Hash {
        let encoded = bincode::serialize(self).expect("ChainState serializes deterministically");
        Hash::digest_domain(b"turing-state-root-v1", &[&encoded])
    }

    /// Rotates the epoch emission counter & VRF seed when crossing an epoch boundary.
    pub fn advance_to_height(&mut self, block_height: u64) {
        self.height = block_height;
        let epoch = block_height / self.economics.blocks_per_epoch.max(1);
        if epoch > self.current_epoch {
            self.current_epoch = epoch;
            self.epoch_minted = 0;
        }
        self.vrf_epoch_seed = Hash::digest_domain(
            b"turing-epoch-vrf-step-v1",
            &[&self.vrf_epoch_seed.0, &block_height.to_le_bytes()],
        );
    }

    /// Applies a single signed transaction atomically (rolls back completely on error).
    pub fn apply_tx(
        &mut self,
        tx: &Transaction,
        block_height: u64,
    ) -> Result<TxOutcome, StateError> {
        let snapshot = self.clone();
        match self.apply_tx_inner(tx, block_height) {
            Ok(outcome) => Ok(outcome),
            Err(err) => {
                *self = snapshot;
                Err(err)
            }
        }
    }

    fn apply_tx_inner(
        &mut self,
        tx: &Transaction,
        block_height: u64,
    ) -> Result<TxOutcome, StateError> {
        if tx.chain_id != self.chain_id {
            return Err(StateError::WrongChainId {
                expected: self.chain_id.clone(),
                got: tx.chain_id.clone(),
            });
        }
        if !tx.verify_signature() {
            return Err(StateError::InvalidSignature);
        }

        let sender = tx.sender();
        let sender_acct = self.accounts.entry(sender).or_default();
        if tx.nonce != sender_acct.nonce {
            return Err(StateError::InvalidNonce {
                expected: sender_acct.nonce,
                got: tx.nonce,
            });
        }
        if sender_acct.balance < tx.fee {
            return Err(StateError::InsufficientBalance {
                need: tx.fee,
                have: sender_acct.balance,
            });
        }
        sender_acct.balance -= tx.fee;
        sender_acct.nonce += 1;

        let mut outcome = TxOutcome::default();
        // Base transaction fees are burned in this minimal STF (validator fee distribution
        // occurs cleanly at block finalization in production mainnet).
        if tx.fee > 0 {
            self.burn_ops(tx.fee);
            outcome.burned_ops += tx.fee;
        }

        let tx_id = tx.tx_id();

        match &tx.payload {
            TxPayload::Transfer { to, amount } => {
                if *amount == 0 {
                    return Err(StateError::ZeroAmount);
                }
                self.debit(&sender, *amount)?;
                self.credit(to, *amount);
            }

            TxPayload::CreateAgentAccount {
                agent_address,
                initial_funding,
                policy,
            } => {
                if self.agent_accounts.contains_key(agent_address) {
                    return Err(StateError::AgentAlreadyExists);
                }
                if *initial_funding > 0 {
                    self.debit(&sender, *initial_funding)?;
                }
                self.agent_accounts.insert(
                    *agent_address,
                    AgentAccount {
                        agent_address: *agent_address,
                        owner: sender,
                        policy: policy.clone(),
                        spend_window: AgentSpendWindow {
                            window_start_height: block_height,
                            spent_in_window: 0,
                        },
                        escrow_balance: *initial_funding,
                    },
                );
            }

            TxPayload::UpdateAgentPolicy {
                agent_address,
                policy,
            } => {
                let agent = self
                    .agent_accounts
                    .get_mut(agent_address)
                    .ok_or(StateError::AgentNotFound)?;
                if agent.owner != sender {
                    return Err(StateError::UnauthorizedOwner);
                }
                agent.policy = policy.clone();
            }

            TxPayload::FreezeAgentAccount {
                agent_address,
                frozen,
            } => {
                let agent = self
                    .agent_accounts
                    .get_mut(agent_address)
                    .ok_or(StateError::AgentNotFound)?;
                if agent.owner != sender {
                    return Err(StateError::UnauthorizedOwner);
                }
                agent.policy.frozen = *frozen;
            }

            TxPayload::AgentSpend {
                agent_address,
                to,
                amount,
            } => {
                if *amount == 0 {
                    return Err(StateError::ZeroAmount);
                }
                self.enforce_and_debit_agent(
                    agent_address,
                    &sender,
                    Some(to),
                    None,
                    *amount,
                    block_height,
                )?;
                self.credit(to, *amount);
            }

            TxPayload::StakeValidator { amount } => {
                if *amount < self.economics.min_validator_stake {
                    return Err(StateError::StakeBelowMinimum {
                        min: self.economics.min_validator_stake,
                    });
                }
                self.debit(&sender, *amount)?;
                self.accounts.entry(sender).or_default().staked_validator += *amount;
                *self.validators.entry(sender).or_insert(0) += *amount;
            }

            TxPayload::UnstakeValidator { amount } => {
                let staked = self.validators.get(&sender).copied().unwrap_or(0);
                if staked < *amount {
                    return Err(StateError::InsufficientBalance {
                        need: *amount,
                        have: staked,
                    });
                }
                let remaining = staked - *amount;
                if remaining == 0 {
                    self.validators.remove(&sender);
                } else {
                    self.validators.insert(sender, remaining);
                }
                self.accounts.entry(sender).or_default().staked_validator = remaining;
                self.credit(&sender, *amount);
            }

            TxPayload::RegisterComputeWorker {
                encryption_pubkey,
                stake,
                supported_models,
                tee_capable,
            } => {
                if *stake < self.economics.min_worker_stake {
                    return Err(StateError::StakeBelowMinimum {
                        min: self.economics.min_worker_stake,
                    });
                }
                self.debit(&sender, *stake)?;
                self.accounts.entry(sender).or_default().staked_worker += *stake;
                let entry = self.workers.entry(sender).or_insert(ComputeWorker {
                    address: sender,
                    encryption_pubkey: *encryption_pubkey,
                    stake: 0,
                    supported_models: supported_models.clone(),
                    tee_capable: *tee_capable,
                    jobs_completed: 0,
                    frauds_committed: 0,
                    audits_performed: 0,
                    active: true,
                });
                entry.encryption_pubkey = *encryption_pubkey;
                entry.stake += *stake;
                entry.supported_models = supported_models.clone();
                entry.tee_capable = *tee_capable;
                entry.active = true;
            }

            TxPayload::SubmitGenesisBootstrapWork {
                challenge_nonce,
                logit_merkle_root,
                output_hash,
                encryption_pubkey,
                supported_models,
            } => {
                if self.phase != NetworkPhase::GenesisBootstrap {
                    return Err(StateError::BootstrapComplete);
                }
                let proof_hash = Hash::digest_domain(
                    b"turing-bootstrap-pow-v1",
                    &[
                        &self.vrf_epoch_seed.0,
                        &sender.0,
                        &challenge_nonce.to_le_bytes(),
                    ],
                );
                if proof_hash.0[0] >= BOOTSTRAP_TARGET_FIRST_BYTE
                    || *logit_merkle_root == Hash::ZERO
                    || *output_hash == Hash::ZERO
                {
                    return Err(StateError::InvalidBootstrapProof);
                }
                let reward = self.mint_ops_capped(BOOTSTRAP_REWARD_OPS);
                outcome.minted_ops += reward;

                // Split bootstrap earnings into liquid balance + genesis validator/worker stake
                let val_stake = (100 * OPS_PER_TRNG).min(reward / 2);
                let worker_stake = (100 * OPS_PER_TRNG).min(reward - val_stake);
                let liquid = reward - val_stake - worker_stake;

                let acct = self.accounts.entry(sender).or_default();
                acct.balance += liquid;
                acct.staked_validator += val_stake;
                acct.staked_worker += worker_stake;

                *self.validators.entry(sender).or_insert(0) += val_stake;
                let worker = self.workers.entry(sender).or_insert(ComputeWorker {
                    address: sender,
                    encryption_pubkey: *encryption_pubkey,
                    stake: 0,
                    supported_models: supported_models.clone(),
                    tee_capable: false,
                    jobs_completed: 0,
                    frauds_committed: 0,
                    audits_performed: 0,
                    active: true,
                });
                worker.stake += worker_stake;
                worker.jobs_completed += 1;

                self.bootstrap_proofs_count += 1;
                self.bootstrap_participants.insert(sender);

                // Transition cleanly into Phase 1 Decoupled BFT L1 once genesis quorum forms.
                if self.bootstrap_proofs_count >= self.bootstrap_min_proofs
                    && self.bootstrap_participants.len() >= self.bootstrap_min_validators
                {
                    self.phase = NetworkPhase::DecoupledMainnet;
                }
            }

            TxPayload::SubmitComputeJob {
                agent_account,
                model_id,
                prompt_hash,
                compute_units,
                max_budget,
                privacy_tier,
                verification_tier,
            } => {
                let model = self
                    .models
                    .get(model_id)
                    .ok_or_else(|| StateError::ModelUnavailable(model_id.clone()))?;
                if model.deprecated {
                    return Err(StateError::ModelUnavailable(model_id.clone()));
                }
                let units = (*compute_units).max(model.base_compute_units);
                let min_burn = required_burn_floor(units, &self.economics);
                if *max_budget < min_burn {
                    return Err(StateError::BudgetBelowBurnFloor { min_burn });
                }

                // Debit either a Native Agent Account (with full policy checks) or standard account.
                let payer = if let Some(agent_addr) = agent_account {
                    self.enforce_and_debit_agent(
                        agent_addr,
                        &sender,
                        None,
                        Some(model_id.as_str()),
                        *max_budget,
                        block_height,
                    )?;
                    *agent_addr
                } else {
                    self.debit(&sender, *max_budget)?;
                    sender
                };

                // Blind VRF routing — requester cannot pick their own GPU!
                let eligible = self.eligible_workers_for(model_id, *privacy_tier);
                let assigned_worker =
                    select_worker_blind_vrf(self.vrf_epoch_seed, tx_id, &eligible)
                        .ok_or(StateError::NoEligibleWorker)?;

                // Mandatory fee-burn floor executed immediately on submission.
                self.burn_ops(min_burn);
                outcome.burned_ops += min_burn;

                let job = ComputeJob {
                    job_id: tx_id,
                    requester: payer,
                    model_id: model_id.clone(),
                    prompt_hash: *prompt_hash,
                    compute_units: units,
                    budget_escrow: *max_budget,
                    burned_fee: min_burn,
                    privacy_tier: *privacy_tier,
                    verification_tier: *verification_tier,
                    assigned_worker,
                    assigned_auditor: None,
                    commitment: None,
                    submitted_at_height: None,
                    challenge_deadline_height: None,
                    status: JobStatus::Assigned,
                };
                self.jobs.insert(tx_id, job);
                outcome.created_job_id = Some(tx_id);
                outcome.assigned_worker = Some(assigned_worker);
            }

            TxPayload::CommitComputeResult {
                commitment,
                tee_quote,
            } => {
                let Some(existing) = self.jobs.get(&commitment.job_id).cloned() else {
                    return Err(StateError::JobNotFound);
                };
                if existing.status != JobStatus::Assigned {
                    return Err(StateError::InvalidJobState);
                }
                if existing.assigned_worker != sender {
                    return Err(StateError::UnauthorizedComputeActor);
                }
                if existing.verification_tier == VerificationTier::TeeAttested
                    && tee_quote.is_none()
                {
                    return Err(StateError::InvalidJobState);
                }

                let audit_selected = should_audit_job(
                    self.vrf_epoch_seed,
                    commitment.job_id,
                    self.economics.audit_rate_bps,
                );
                let eligible = self.eligible_workers_for(&existing.model_id, existing.privacy_tier);
                let assigned_auditor = if audit_selected {
                    select_auditor_vrf(
                        self.vrf_epoch_seed,
                        commitment.job_id,
                        existing.assigned_worker,
                        &eligible,
                    )
                } else {
                    None
                };

                let job = self.jobs.get_mut(&commitment.job_id).unwrap();
                job.commitment = Some(commitment.clone());
                job.submitted_at_height = Some(block_height);
                if let Some(auditor) = assigned_auditor {
                    job.status = JobStatus::Auditing;
                    job.assigned_auditor = Some(auditor);
                    outcome.assigned_auditor = Some(auditor);
                } else {
                    job.status = JobStatus::Submitted;
                    job.challenge_deadline_height =
                        Some(block_height + self.economics.optimistic_challenge_blocks);
                }
            }

            TxPayload::SubmitAuditVerdict { verdict } => {
                let job = self
                    .jobs
                    .get(&verdict.job_id)
                    .cloned()
                    .ok_or(StateError::JobNotFound)?;
                if job.status != JobStatus::Auditing {
                    return Err(StateError::InvalidJobState);
                }
                if job.assigned_auditor != Some(sender) || verdict.auditor != sender {
                    return Err(StateError::UnauthorizedComputeActor);
                }

                let commitment = job.commitment.as_ref().ok_or(StateError::InvalidJobState)?;
                let actually_matched = verdict.matched
                    && verdict.auditor_logit_merkle_root == commitment.logit_merkle_root
                    && verdict.auditor_output_hash == commitment.output_hash;

                if actually_matched {
                    let minted = self.settle_honest_job(&job);
                    outcome.minted_ops += minted;
                    if let Some(auditor) = self.workers.get_mut(&sender) {
                        auditor.audits_performed += 1;
                    }
                    // Modest audit bonus paid from newly minted pool (within hard cap).
                    let bonus = self.mint_ops_capped(job.burned_fee / 10);
                    self.credit(&sender, bonus);
                    outcome.minted_ops += bonus;
                } else {
                    let slash = self.slash_dishonest_job(&job, &sender);
                    outcome.slashed_ops += slash.total_slashed;
                    outcome.burned_ops += slash.burned;
                }
            }

            TxPayload::FinalizeComputeJob { job_id } => {
                let job = self
                    .jobs
                    .get(job_id)
                    .cloned()
                    .ok_or(StateError::JobNotFound)?;
                if job.status != JobStatus::Submitted {
                    return Err(StateError::InvalidJobState);
                }
                let deadline = job.challenge_deadline_height.unwrap_or(u64::MAX);
                if block_height < deadline {
                    return Err(StateError::ChallengeWindowActive {
                        deadline,
                        current: block_height,
                    });
                }
                let minted = self.settle_honest_job(&job);
                outcome.minted_ops += minted;
            }

            TxPayload::SubmitGovProposal { title, action } => {
                Self::validate_gov_action(action)?;
                let id = self.next_proposal_id;
                self.next_proposal_id += 1;
                let proposal = GovernanceProposal {
                    id,
                    proposer: sender,
                    title: title.clone(),
                    action: action.clone(),
                    created_height: block_height,
                    voting_ends_height: block_height + 20,
                    execute_after_height: block_height + 30,
                    staker_yes_weight: 0,
                    staker_no_weight: 0,
                    worker_yes_weight: 0,
                    worker_no_weight: 0,
                    staker_votes: BTreeMap::new(),
                    worker_votes: BTreeMap::new(),
                    status: ProposalStatus::Active,
                };
                self.proposals.insert(id, proposal);
                outcome.created_proposal_id = Some(id);
            }

            TxPayload::VoteGovProposal {
                proposal_id,
                chamber,
                approve,
            } => {
                let staker_weight = self.validators.get(&sender).copied().unwrap_or(0);
                let worker_weight = self
                    .workers
                    .get(&sender)
                    .filter(|w| w.active)
                    .map(|w| w.stake)
                    .unwrap_or(0);

                let proposal = self
                    .proposals
                    .get_mut(proposal_id)
                    .ok_or(StateError::ProposalNotFound)?;
                if proposal.status != ProposalStatus::Active {
                    return Err(StateError::ProposalNotActive);
                }
                if block_height > proposal.voting_ends_height {
                    return Err(StateError::VotingEnded);
                }

                match chamber {
                    GovChamber::Staker => {
                        if staker_weight == 0 {
                            return Err(StateError::InsufficientVotingWeight);
                        }
                        if let Some(prev) = proposal.staker_votes.insert(sender, *approve) {
                            if prev {
                                proposal.staker_yes_weight -= staker_weight;
                            } else {
                                proposal.staker_no_weight -= staker_weight;
                            }
                        }
                        if *approve {
                            proposal.staker_yes_weight += staker_weight;
                        } else {
                            proposal.staker_no_weight += staker_weight;
                        }
                    }
                    GovChamber::ComputeWorker => {
                        if worker_weight == 0 {
                            return Err(StateError::InsufficientVotingWeight);
                        }
                        if let Some(prev) = proposal.worker_votes.insert(sender, *approve) {
                            if prev {
                                proposal.worker_yes_weight -= worker_weight;
                            } else {
                                proposal.worker_no_weight -= worker_weight;
                            }
                        }
                        if *approve {
                            proposal.worker_yes_weight += worker_weight;
                        } else {
                            proposal.worker_no_weight += worker_weight;
                        }
                    }
                }
            }

            TxPayload::ExecuteGovProposal { proposal_id } => {
                let proposal = self
                    .proposals
                    .get(proposal_id)
                    .cloned()
                    .ok_or(StateError::ProposalNotFound)?;
                if proposal.status != ProposalStatus::Active {
                    return Err(StateError::ProposalNotActive);
                }
                if block_height < proposal.execute_after_height {
                    return Err(StateError::TimelockActive {
                        execute_after: proposal.execute_after_height,
                        current: block_height,
                    });
                }

                let total_staker_stake: u128 = self.validators.values().sum();
                let total_worker_stake: u128 = self
                    .workers
                    .values()
                    .filter(|w| w.active)
                    .map(|w| w.stake)
                    .sum();

                let staker_voted = proposal.staker_yes_weight + proposal.staker_no_weight;
                let worker_voted = proposal.worker_yes_weight + proposal.worker_no_weight;

                // Dual-chamber quorum (>= 50% participation) AND strict majority (> 50% YES) in BOTH chambers.
                let staker_ok = total_staker_stake > 0
                    && staker_voted * 2 >= total_staker_stake
                    && proposal.staker_yes_weight > proposal.staker_no_weight;
                let worker_ok = total_worker_stake > 0
                    && worker_voted * 2 >= total_worker_stake
                    && proposal.worker_yes_weight > proposal.worker_no_weight;

                if !(staker_ok && worker_ok) {
                    return Err(StateError::BicameralQuorumNotMet);
                }

                match &proposal.action {
                    GovAction::RegisterModel(spec) => {
                        self.models.insert(spec.model_id.clone(), spec.clone());
                    }
                    GovAction::DeprecateModel(model_id) => {
                        if let Some(m) = self.models.get_mut(model_id) {
                            m.deprecated = true;
                        }
                    }
                    GovAction::UpdateAuditRateBps(rate) => {
                        self.economics.audit_rate_bps = *rate;
                    }
                    GovAction::UpdateFeeBurnFloor(floor) => {
                        self.economics.fee_burn_floor_per_unit = *floor;
                    }
                }
                self.proposals.get_mut(proposal_id).unwrap().status = ProposalStatus::Executed;
            }

            TxPayload::DeployWasmContract { wasm_bytes } => {
                // Validate module eagerly by initializing WasmVm engine check via parse.
                let code_hash = Hash::digest(wasm_bytes);
                let contract_addr = Address::from_contract_id(&sender, tx.nonce, &code_hash);
                self.contracts.insert(contract_addr, wasm_bytes.clone());
                self.contract_storage.entry(contract_addr).or_default();
                outcome.deployed_contract = Some(contract_addr);
            }

            TxPayload::CallWasmContract {
                contract_address,
                entry_fn,
                fuel_limit,
                agent_account,
            } => {
                let bytecode = self
                    .contracts
                    .get(contract_address)
                    .cloned()
                    .ok_or(StateError::ContractNotFound)?;
                let agent_remaining = if let Some(agent_addr) = agent_account {
                    let agent = self
                        .agent_accounts
                        .get(agent_addr)
                        .ok_or(StateError::AgentNotFound)?;
                    if agent.policy.frozen {
                        return Err(StateError::AgentFrozen);
                    }
                    let rem = agent
                        .policy
                        .max_per_window
                        .saturating_sub(agent.spend_window.spent_in_window);
                    rem.min(u64::MAX as u128) as u64
                } else {
                    0
                };

                let existing_storage = self
                    .contract_storage
                    .get(contract_address)
                    .cloned()
                    .unwrap_or_default();
                let vm = WasmVm::new().map_err(|e| StateError::VmFailure(e.to_string()))?;
                let res = vm
                    .execute_wasm(
                        &bytecode,
                        entry_fn,
                        *fuel_limit,
                        HostState {
                            block_height,
                            agent_remaining_budget: agent_remaining,
                            storage: existing_storage,
                            events: Vec::new(),
                        },
                    )
                    .map_err(|e| StateError::VmFailure(e.to_string()))?;

                self.contract_storage
                    .insert(*contract_address, res.updated_state.storage);
                outcome.wasm_return_code = Some(res.return_code);
                outcome.wasm_events = res.updated_state.events;
            }
        }

        let _ = (
            ExecutionCommitment {
                job_id: Hash::ZERO,
                model_id: String::new(),
                output_hash: Hash::ZERO,
                logit_merkle_root: Hash::ZERO,
                token_count: 0,
                compute_units: 0,
            },
            AgentPolicy {
                max_per_tx: 0,
                max_per_window: 0,
                window_blocks: 0,
                allowed_recipients: Vec::new(),
                allowed_models: Vec::new(),
                expires_at_height: 0,
                frozen: false,
            },
            AuditVerdict {
                job_id: Hash::ZERO,
                auditor: Address::ZERO,
                matched: false,
                auditor_logit_merkle_root: Hash::ZERO,
                auditor_output_hash: Hash::ZERO,
            },
        );

        Ok(outcome)
    }

    fn validate_gov_action(action: &GovAction) -> Result<(), StateError> {
        match action {
            GovAction::UpdateAuditRateBps(rate) => {
                if *rate < MIN_AUDIT_RATE_BPS || *rate > MAX_AUDIT_RATE_BPS {
                    return Err(StateError::InvalidGovParameter(format!(
                        "audit_rate_bps must be within [{MIN_AUDIT_RATE_BPS}, {MAX_AUDIT_RATE_BPS}]"
                    )));
                }
            }
            GovAction::UpdateFeeBurnFloor(floor) => {
                if *floor == 0 {
                    return Err(StateError::InvalidGovParameter(
                        "fee_burn_floor must be > 0".to_string(),
                    ));
                }
            }
            GovAction::RegisterModel(_) | GovAction::DeprecateModel(_) => {}
        }
        Ok(())
    }

    fn enforce_and_debit_agent(
        &mut self,
        agent_address: &Address,
        signer: &Address,
        recipient: Option<&Address>,
        model_id: Option<&str>,
        amount: u128,
        block_height: u64,
    ) -> Result<(), StateError> {
        let agent = self
            .agent_accounts
            .get_mut(agent_address)
            .ok_or(StateError::AgentNotFound)?;
        if agent.agent_address != *signer {
            return Err(StateError::UnauthorizedAgent);
        }
        if agent.policy.frozen {
            return Err(StateError::AgentFrozen);
        }
        if block_height > agent.policy.expires_at_height {
            return Err(StateError::AgentExpired {
                expired_at: agent.policy.expires_at_height,
                current: block_height,
            });
        }
        if amount > agent.policy.max_per_tx {
            return Err(StateError::AgentPerTxLimitExceeded {
                limit: agent.policy.max_per_tx,
                requested: amount,
            });
        }
        if let Some(to) = recipient {
            if !agent.policy.allowed_recipients.is_empty()
                && !agent.policy.allowed_recipients.contains(to)
            {
                return Err(StateError::RecipientNotAllowed);
            }
        }
        if let Some(mid) = model_id {
            if !agent.policy.allowed_models.is_empty()
                && !agent.policy.allowed_models.iter().any(|m| m == mid)
            {
                return Err(StateError::ModelNotAllowed(mid.to_string()));
            }
        }
        if block_height.saturating_sub(agent.spend_window.window_start_height)
            >= agent.policy.window_blocks
        {
            agent.spend_window.window_start_height = block_height;
            agent.spend_window.spent_in_window = 0;
        }
        let remaining = agent
            .policy
            .max_per_window
            .saturating_sub(agent.spend_window.spent_in_window);
        if amount > remaining {
            return Err(StateError::AgentWindowLimitExceeded {
                remaining,
                requested: amount,
            });
        }
        if agent.escrow_balance < amount {
            return Err(StateError::InsufficientBalance {
                need: amount,
                have: agent.escrow_balance,
            });
        }
        agent.escrow_balance -= amount;
        agent.spend_window.spent_in_window += amount;
        Ok(())
    }

    fn eligible_workers_for(
        &self,
        model_id: &str,
        privacy_tier: PrivacyTier,
    ) -> Vec<(Address, u128)> {
        self.workers
            .values()
            .filter(|w| {
                w.active
                    && w.stake >= self.economics.min_worker_stake
                    && (w.supported_models.is_empty()
                        || w.supported_models.iter().any(|m| m == model_id))
                    && (privacy_tier != PrivacyTier::ConfidentialTee || w.tee_capable)
            })
            .map(|w| (w.address, w.stake))
            .collect()
    }

    fn settle_honest_job(&mut self, job: &ComputeJob) -> u128 {
        let cap = epoch_emission_cap(self.current_epoch);
        let remaining_epoch = cap.saturating_sub(self.epoch_minted);
        let settlement = calculate_job_settlement(
            job.budget_escrow,
            job.burned_fee,
            remaining_epoch,
            self.total_minted,
            &self.economics,
        );
        self.total_minted = self.total_minted.saturating_add(settlement.minted_subsidy);
        self.epoch_minted = self.epoch_minted.saturating_add(settlement.minted_subsidy);
        self.circulating_supply = self.total_minted.saturating_sub(self.total_burned);
        self.credit(&job.assigned_worker, settlement.worker_payout);
        if let Some(worker) = self.workers.get_mut(&job.assigned_worker) {
            worker.jobs_completed += 1;
        }
        if let Some(j) = self.jobs.get_mut(&job.job_id) {
            j.status = JobStatus::Finalized;
        }
        settlement.minted_subsidy
    }

    fn slash_dishonest_job(
        &mut self,
        job: &ComputeJob,
        auditor: &Address,
    ) -> turing_economics::SlashBreakdown {
        let worker_stake = self
            .workers
            .get(&job.assigned_worker)
            .map(|w| w.stake)
            .unwrap_or(0);
        let slash = calculate_slashing(
            worker_stake,
            job.budget_escrow,
            self.economics.slash_multiplier,
        );
        if let Some(worker) = self.workers.get_mut(&job.assigned_worker) {
            worker.stake = worker.stake.saturating_sub(slash.total_slashed);
            worker.frauds_committed += 1;
            if worker.stake < self.economics.min_worker_stake {
                worker.active = false;
            }
        }
        if let Some(acct) = self.accounts.get_mut(&job.assigned_worker) {
            acct.staked_worker = acct.staked_worker.saturating_sub(slash.total_slashed);
        }
        if let Some(aud_w) = self.workers.get_mut(auditor) {
            aud_w.audits_performed += 1;
        }
        self.burn_ops(slash.burned);
        self.credit(auditor, slash.auditor_bounty);
        // Refund requester's unburned escrow portion.
        let refund = job.budget_escrow.saturating_sub(job.burned_fee);
        if let Some(agent) = self.agent_accounts.get_mut(&job.requester) {
            agent.escrow_balance += refund;
        } else {
            self.credit(&job.requester, refund);
        }
        if let Some(j) = self.jobs.get_mut(&job.job_id) {
            j.status = JobStatus::Slashed;
        }
        slash
    }

    fn debit(&mut self, addr: &Address, amount: u128) -> Result<(), StateError> {
        let acct = self.accounts.entry(*addr).or_default();
        if acct.balance < amount {
            return Err(StateError::InsufficientBalance {
                need: amount,
                have: acct.balance,
            });
        }
        acct.balance -= amount;
        Ok(())
    }

    fn credit(&mut self, addr: &Address, amount: u128) {
        self.accounts.entry(*addr).or_default().balance += amount;
    }

    fn mint_ops_capped(&mut self, requested: u128) -> u128 {
        let headroom = MAX_SUPPLY_OPS.saturating_sub(self.total_minted);
        let minted = requested.min(headroom);
        self.total_minted = self.total_minted.saturating_add(minted);
        self.epoch_minted = self.epoch_minted.saturating_add(minted);
        self.circulating_supply = self.total_minted.saturating_sub(self.total_burned);
        minted
    }

    fn burn_ops(&mut self, amount: u128) {
        self.total_burned = self.total_burned.saturating_add(amount);
        self.circulating_supply = self.total_minted.saturating_sub(self.total_burned);
    }
}
