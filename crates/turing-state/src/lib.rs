//! Deterministic state transition engine for Turing Chain (`TRNG`).

pub mod error;
pub mod executor;

pub use error::StateError;
pub use executor::{ChainState, TxOutcome};

#[cfg(test)]
mod tests {
    use super::*;
    use turing_crypto::{EncryptionKeypair, Hash, Keypair};
    use turing_economics::{EconomicsParams, BOOTSTRAP_REWARD_OPS};
    use turing_types::{
        AgentPolicy, AuditVerdict, ExecutionCommitment, GenesisConfig, GovAction, GovChamber,
        JobStatus, ModelSpec, NetworkPhase, PrivacyTier, ProposalStatus, Transaction, TxPayload,
        VerificationTier, CHAIN_ID, MAX_SUPPLY_OPS, OPS_PER_TRNG,
    };

    fn bootstrap_four_nodes(state: &mut ChainState) -> Vec<(Keypair, EncryptionKeypair)> {
        let mut nodes = Vec::new();
        for i in 0..4u8 {
            let kp = Keypair::from_seed([10 + i; 32]);
            let enc = EncryptionKeypair::from_seed([50 + i; 32]);
            let nonce = find_valid_bootstrap_nonce(state.vrf_epoch_seed, kp.address());
            let logit = Hash::digest(&[100 + i]);
            let out = Hash::digest(&[200 + i]);
            let tx = Transaction::new_signed(
                &kp,
                CHAIN_ID,
                0,
                0,
                TxPayload::SubmitGenesisBootstrapWork {
                    challenge_nonce: nonce,
                    logit_merkle_root: logit,
                    output_hash: out,
                    encryption_pubkey: enc.public_key(),
                    supported_models: vec!["qwen-2.5-32b-q4".to_string()],
                },
            );
            state.apply_tx(&tx, (i as u64) + 1).unwrap();
            nodes.push((kp, enc));
        }
        nodes
    }

    fn find_valid_bootstrap_nonce(seed: Hash, addr: turing_crypto::Address) -> u64 {
        for n in 0..100_000u64 {
            let h = Hash::digest_domain(
                b"turing-bootstrap-pow-v1",
                &[&seed.0, &addr.0, &n.to_le_bytes()],
            );
            if h.0[0] < 32 {
                return n;
            }
        }
        panic!("expected bootstrap nonce within 100k tries");
    }

    #[test]
    fn genesis_has_zero_premine_and_bootstraps_fairly_to_phase_1() {
        let mut state = ChainState::from_genesis(GenesisConfig::canonical());
        assert_eq!(state.total_minted, 0);
        assert_eq!(state.circulating_supply, 0);
        assert_eq!(state.phase, NetworkPhase::GenesisBootstrap);

        let nodes = bootstrap_four_nodes(&mut state);
        assert_eq!(state.phase, NetworkPhase::DecoupledMainnet);
        assert_eq!(state.total_minted, 4 * BOOTSTRAP_REWARD_OPS);
        assert_eq!(state.circulating_supply, 4 * BOOTSTRAP_REWARD_OPS);
        assert_eq!(state.validators.len(), 4);
        assert_eq!(state.workers.len(), 4);
        assert!(state.total_minted < MAX_SUPPLY_OPS);
        assert_eq!(nodes.len(), 4);
    }

    #[test]
    fn native_agent_account_blocks_prompt_injection_and_owner_freezes() {
        let mut state = ChainState::from_genesis(GenesisConfig::canonical());
        let nodes = bootstrap_four_nodes(&mut state);
        let owner = &nodes[0].0;
        let vendor = nodes[1].0.address();
        let attacker = Keypair::from_seed([99u8; 32]).address();
        let agent_kp = Keypair::from_seed([77u8; 32]);

        let create = Transaction::new_signed(
            owner,
            CHAIN_ID,
            1,
            0,
            TxPayload::CreateAgentAccount {
                agent_address: agent_kp.address(),
                initial_funding: 50 * OPS_PER_TRNG,
                policy: AgentPolicy {
                    max_per_tx: 5 * OPS_PER_TRNG,
                    max_per_window: 8 * OPS_PER_TRNG,
                    window_blocks: 100,
                    allowed_recipients: vec![vendor],
                    allowed_models: vec!["qwen-2.5-32b-q4".to_string()],
                    expires_at_height: 500,
                    frozen: false,
                },
            },
        );
        state.apply_tx(&create, 10).unwrap();

        // Legitimate spend within policy succeeds.
        let ok_spend = Transaction::new_signed(
            &agent_kp,
            CHAIN_ID,
            0,
            0,
            TxPayload::AgentSpend {
                agent_address: agent_kp.address(),
                to: vendor,
                amount: 4 * OPS_PER_TRNG,
            },
        );
        state.apply_tx(&ok_spend, 11).unwrap();

        // Prompt-injected drain to attacker address is blocked.
        let bad_recipient = Transaction::new_signed(
            &agent_kp,
            CHAIN_ID,
            1,
            0,
            TxPayload::AgentSpend {
                agent_address: agent_kp.address(),
                to: attacker,
                amount: OPS_PER_TRNG,
            },
        );
        assert_eq!(
            state.apply_tx(&bad_recipient, 12).unwrap_err(),
            StateError::RecipientNotAllowed
        );

        // Prompt-injected oversized spend to allowlisted vendor is blocked.
        let bad_amount = Transaction::new_signed(
            &agent_kp,
            CHAIN_ID,
            1,
            0,
            TxPayload::AgentSpend {
                agent_address: agent_kp.address(),
                to: vendor,
                amount: 6 * OPS_PER_TRNG,
            },
        );
        assert_eq!(
            state.apply_tx(&bad_amount, 12).unwrap_err(),
            StateError::AgentPerTxLimitExceeded {
                limit: 5 * OPS_PER_TRNG,
                requested: 6 * OPS_PER_TRNG,
            }
        );

        // Window cap exceeded (4 spent + 5 = 9 > 8) is blocked.
        let bad_window = Transaction::new_signed(
            &agent_kp,
            CHAIN_ID,
            1,
            0,
            TxPayload::AgentSpend {
                agent_address: agent_kp.address(),
                to: vendor,
                amount: 5 * OPS_PER_TRNG,
            },
        );
        assert_eq!(
            state.apply_tx(&bad_window, 13).unwrap_err(),
            StateError::AgentWindowLimitExceeded {
                remaining: 4 * OPS_PER_TRNG,
                requested: 5 * OPS_PER_TRNG,
            }
        );

        // Owner pulls emergency kill-switch -> instant freeze!
        let freeze = Transaction::new_signed(
            owner,
            CHAIN_ID,
            2,
            0,
            TxPayload::FreezeAgentAccount {
                agent_address: agent_kp.address(),
                frozen: true,
            },
        );
        state.apply_tx(&freeze, 14).unwrap();

        let frozen_spend = Transaction::new_signed(
            &agent_kp,
            CHAIN_ID,
            1,
            0,
            TxPayload::AgentSpend {
                agent_address: agent_kp.address(),
                to: vendor,
                amount: OPS_PER_TRNG,
            },
        );
        assert_eq!(
            state.apply_tx(&frozen_spend, 15).unwrap_err(),
            StateError::AgentFrozen
        );
    }

    #[test]
    fn compute_job_fraud_is_slashed_burned_and_refunded() {
        let mut state = ChainState::from_genesis(GenesisConfig::canonical());
        state.economics.audit_rate_bps = 10_000; // force 100% audit to test slashing path deterministically
        let nodes = bootstrap_four_nodes(&mut state);
        let requester = &nodes[0].0;

        let submit = Transaction::new_signed(
            requester,
            CHAIN_ID,
            1,
            0,
            TxPayload::SubmitComputeJob {
                agent_account: None,
                model_id: "qwen-2.5-32b-q4".to_string(),
                prompt_hash: Hash::digest(b"secret-prompt"),
                compute_units: 20,
                max_budget: OPS_PER_TRNG,
                privacy_tier: PrivacyTier::StandardEncryptedP2P,
                verification_tier: VerificationTier::OptimisticAudited,
            },
        );
        let outcome = state.apply_tx(&submit, 10).unwrap();
        let job_id = outcome.created_job_id.unwrap();
        let job = state.jobs.get(&job_id).unwrap().clone();
        let worker_kp = &nodes
            .iter()
            .find(|(kp, _)| kp.address() == job.assigned_worker)
            .unwrap()
            .0;

        let req_nonce = state.account(&requester.address()).nonce;
        let _ = req_nonce;
        let worker_nonce = state.account(&worker_kp.address()).nonce;
        let commit = Transaction::new_signed(
            worker_kp,
            CHAIN_ID,
            worker_nonce,
            0,
            TxPayload::CommitComputeResult {
                commitment: ExecutionCommitment {
                    job_id,
                    model_id: "qwen-2.5-32b-q4".to_string(),
                    output_hash: Hash::digest(b"fake-output"),
                    logit_merkle_root: Hash::digest(b"fake-logits"),
                    token_count: 16,
                    compute_units: 20,
                },
                tee_quote: None,
            },
        );
        state.apply_tx(&commit, 11).unwrap();
        let job_after_commit = state.jobs.get(&job_id).unwrap().clone();
        assert_eq!(job_after_commit.status, JobStatus::Auditing);
        let auditor_addr = job_after_commit.assigned_auditor.unwrap();
        assert_ne!(auditor_addr, worker_kp.address());

        let auditor_kp = &nodes
            .iter()
            .find(|(kp, _)| kp.address() == auditor_addr)
            .unwrap()
            .0;
        let auditor_bal_before = state.account(&auditor_addr).balance;
        let burned_before = state.total_burned;
        let worker_stake_before = state.workers.get(&worker_kp.address()).unwrap().stake;

        let verdict = Transaction::new_signed(
            auditor_kp,
            CHAIN_ID,
            state.account(&auditor_addr).nonce,
            0,
            TxPayload::SubmitAuditVerdict {
                verdict: AuditVerdict {
                    job_id,
                    auditor: auditor_addr,
                    matched: false,
                    auditor_logit_merkle_root: Hash::digest(b"real-logits"),
                    auditor_output_hash: Hash::digest(b"real-output"),
                },
            },
        );
        state.apply_tx(&verdict, 12).unwrap();

        let final_job = state.jobs.get(&job_id).unwrap();
        assert_eq!(final_job.status, JobStatus::Slashed);
        let worker_after = state.workers.get(&worker_kp.address()).unwrap();
        assert!(worker_after.stake < worker_stake_before);
        assert_eq!(worker_after.frauds_committed, 1);
        assert!(state.account(&auditor_addr).balance > auditor_bal_before);
        assert!(state.total_burned > burned_before);
    }

    #[test]
    fn bicameral_governance_requires_both_chambers() {
        let mut state = ChainState::from_genesis(GenesisConfig::canonical());
        state.economics = EconomicsParams::default();
        let nodes = bootstrap_four_nodes(&mut state);
        let proposer = &nodes[0].0;

        let new_model = ModelSpec {
            model_id: "llama-4-scout-q4".to_string(),
            weights_digest: Hash::digest(b"llama-4-scout-q4"),
            runtime_container_digest: Hash::digest(b"runtime-v2"),
            base_compute_units: 30,
            deterministic_seed: 20261230,
            deprecated: false,
        };
        let prop_tx = Transaction::new_signed(
            proposer,
            CHAIN_ID,
            1,
            0,
            TxPayload::SubmitGovProposal {
                title: "Register Llama 4 Scout Q4".to_string(),
                action: GovAction::RegisterModel(new_model),
            },
        );
        let prop_id = state
            .apply_tx(&prop_tx, 10)
            .unwrap()
            .created_proposal_id
            .unwrap();

        // All stakers vote YES, but GPU workers vote NO -> must NOT pass!
        for (kp, _) in &nodes {
            let v_staker = Transaction::new_signed(
                kp,
                CHAIN_ID,
                state.account(&kp.address()).nonce,
                0,
                TxPayload::VoteGovProposal {
                    proposal_id: prop_id,
                    chamber: GovChamber::Staker,
                    approve: true,
                },
            );
            state.apply_tx(&v_staker, 11).unwrap();

            let v_worker = Transaction::new_signed(
                kp,
                CHAIN_ID,
                state.account(&kp.address()).nonce,
                0,
                TxPayload::VoteGovProposal {
                    proposal_id: prop_id,
                    chamber: GovChamber::ComputeWorker,
                    approve: false,
                },
            );
            state.apply_tx(&v_worker, 11).unwrap();
        }

        let exec_height = state.proposals.get(&prop_id).unwrap().execute_after_height;
        let exec_tx = Transaction::new_signed(
            proposer,
            CHAIN_ID,
            state.account(&proposer.address()).nonce,
            0,
            TxPayload::ExecuteGovProposal {
                proposal_id: prop_id,
            },
        );
        assert_eq!(
            state.apply_tx(&exec_tx, exec_height).unwrap_err(),
            StateError::BicameralQuorumNotMet
        );
        assert_eq!(
            state.proposals.get(&prop_id).unwrap().status,
            ProposalStatus::Active
        );
    }

    #[test]
    fn wasm_deploy_and_call_executes_deterministically() {
        let mut state = ChainState::from_genesis(GenesisConfig::canonical());
        let nodes = bootstrap_four_nodes(&mut state);
        let dev = &nodes[0].0;
        let wat = r#"
        (module
          (import "turing_effects" "storage_write" (func $write (param i32 i32 i32 i32) (result i32)))
          (memory (export "memory") 1)
          (data (i32.const 0) "k")
          (data (i32.const 8) "ok")
          (func (export "init") (result i32)
            (drop (call $write (i32.const 0) (i32.const 1) (i32.const 8) (i32.const 2)))
            (i32.const 7)
          )
        )
        "#;
        let wasm = wat::parse_str(wat).unwrap();
        let deploy = Transaction::new_signed(
            dev,
            CHAIN_ID,
            1,
            0,
            TxPayload::DeployWasmContract { wasm_bytes: wasm },
        );
        let caddr = state
            .apply_tx(&deploy, 10)
            .unwrap()
            .deployed_contract
            .unwrap();
        let call = Transaction::new_signed(
            dev,
            CHAIN_ID,
            2,
            0,
            TxPayload::CallWasmContract {
                contract_address: caddr,
                entry_fn: "init".to_string(),
                fuel_limit: 100_000,
                agent_account: None,
            },
        );
        let out = state.apply_tx(&call, 11).unwrap();
        assert_eq!(out.wasm_return_code, Some(7));
        assert_eq!(
            state
                .contract_storage
                .get(&caddr)
                .unwrap()
                .get(b"k".as_slice()),
            Some(&b"ok".to_vec())
        );
    }
}
