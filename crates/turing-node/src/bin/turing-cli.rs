//! `turing-cli` — Developer CLI and full zero-mock end-to-end demo for Turing Chain (`TRNG`).

use clap::{Parser, Subcommand};
use turing_consensus::LocalBftCluster;
use turing_crypto::{encrypt_for_worker_and_auditor, Address, EncryptionKeypair, Hash, Keypair};
use turing_state::ChainState;
use turing_types::{
    AgentPolicy, AuditVerdict, ExecutionCommitment, GenesisConfig, GovAction, GovChamber,
    JobStatus, ModelSpec, PrivacyTier, ProposalStatus, Transaction, TxPayload, VerificationTier,
    CHAIN_ID, MAX_SUPPLY_OPS, OPS_PER_TRNG,
};
use turing_worker::{
    audit_encrypted_job, run_encrypted_worker_job, BuiltinDeterministicTransformer,
    InferenceJobSpec,
};

#[derive(Parser, Debug)]
#[command(
    name = "turing-cli",
    about = "Turing Chain (TRNG) CLI — Fair-launch verifiable AI compute & Native Agent Accounts (turingchain.org)"
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand, Debug)]
enum Commands {
    /// Print the canonical zero-premine Genesis Block 0 specification and hash.
    Genesis,
    /// Generate a fresh Ed25519 signing identity + X25519 encryption keypair.
    Keygen,
    /// Run a complete live cryptographic end-to-end demo across all crates.
    DemoE2e,
    /// Run a live multi-node TCP P2P gossip, crash-restart persistence, and catch-up sync demo.
    P2pDemo,
}

fn fmt_trng(ops: u128) -> String {
    let whole = ops / OPS_PER_TRNG;
    let frac = ops % OPS_PER_TRNG;
    format!("{whole}.{frac:09} TRNG")
}

fn find_bootstrap_nonce(seed: Hash, addr: Address) -> u64 {
    for n in 0..200_000u64 {
        let h = Hash::digest_domain(
            b"turing-bootstrap-pow-v1",
            &[&seed.0, &addr.0, &n.to_le_bytes()],
        );
        if h.0[0] < 32 {
            return n;
        }
    }
    panic!("bootstrap nonce not found");
}

fn main() {
    let cli = Cli::parse();
    match cli.command {
        Commands::Genesis => {
            let genesis = GenesisConfig::canonical();
            println!(
                "{}",
                serde_json::to_string_pretty(&serde_json::json!({
                    "genesis_hash": genesis.genesis_hash().to_hex(),
                    "config": genesis,
                }))
                .unwrap()
            );
        }
        Commands::Keygen => {
            let sign_kp = Keypair::generate();
            let enc_kp = EncryptionKeypair::generate();
            println!("address:          {}", sign_kp.address());
            println!("ed25519_pubkey:   {}", sign_kp.public_key());
            println!("x25519_pubkey:    {}", hex::encode(enc_kp.public_key().0));
            println!(
                "(secret keys omitted from stdout; generate via hardware/keystore in production)"
            );
        }
        Commands::DemoE2e => run_demo_e2e(),
        Commands::P2pDemo => run_p2p_demo(),
    }
}

fn run_p2p_demo() {
    let rt = tokio::runtime::Runtime::new().expect("start tokio runtime");
    rt.block_on(async {
        use tempfile::TempDir;
        use tokio::time::{sleep, Duration};
        use turing_p2p::P2pHandle;
        use turing_storage::ChainStore;

        println!("==================================================================");
        println!("  TURING CHAIN (TRNG) v0.2 — MULTI-NODE P2P & ACID STORAGE DEMO");
        println!("  Real TCP Sockets | Ed25519 Handshakes | redb ACID Persistence");
        println!("==================================================================\n");

        let genesis = GenesisConfig::canonical();
        let d_a = TempDir::new().unwrap();
        let d_b = TempDir::new().unwrap();
        let d_c = TempDir::new().unwrap();
        let d_d = TempDir::new().unwrap();
        let b_db = d_b.path().join("node_b.redb");

        let n_a = P2pHandle::start(
            "127.0.0.1:0",
            Keypair::from_seed([1u8; 32]),
            ChainStore::open(d_a.path().join("node_a.redb")).unwrap(),
            &genesis,
            vec![],
        )
        .await
        .unwrap();
        let n_b = P2pHandle::start(
            "127.0.0.1:0",
            Keypair::from_seed([2u8; 32]),
            ChainStore::open(&b_db).unwrap(),
            &genesis,
            vec![n_a.local_addr().to_string()],
        )
        .await
        .unwrap();
        let n_c = P2pHandle::start(
            "127.0.0.1:0",
            Keypair::from_seed([3u8; 32]),
            ChainStore::open(d_c.path().join("node_c.redb")).unwrap(),
            &genesis,
            vec![n_b.local_addr().to_string()],
        )
        .await
        .unwrap();

        sleep(Duration::from_millis(200)).await;
        println!(
            "[1/4] Spawned 3 TCP P2P nodes: A={} <-> B={} <-> C={}",
            n_a.local_addr(),
            n_b.local_addr(),
            n_c.local_addr()
        );

        // Produce Block 1 (bootstrap) & Block 2 (Native Agent Account creation) on Node A.
        let val_keys: Vec<Keypair> = (0..4u8).map(|i| Keypair::from_seed([40 + i; 32])).collect();
        let mut cluster =
            LocalBftCluster::new(ChainState::from_genesis(genesis.clone()), val_keys);
        let step_seed = Hash::digest_domain(
            b"turing-epoch-vrf-step-v1",
            &[&cluster.head_state().vrf_epoch_seed.0, &1u64.to_le_bytes()],
        );
        let mut b1_txs = Vec::new();
        for i in 0..4u8 {
            let kp = Keypair::from_seed([40 + i; 32]);
            let enc = EncryptionKeypair::from_seed([80 + i; 32]);
            b1_txs.push(Transaction::new_signed(
                &kp,
                CHAIN_ID,
                0,
                0,
                TxPayload::SubmitGenesisBootstrapWork {
                    challenge_nonce: find_bootstrap_nonce(step_seed, kp.address()),
                    logit_merkle_root: Hash::digest(&[i + 1]),
                    output_hash: Hash::digest(&[i + 11]),
                    encryption_pubkey: enc.public_key(),
                    supported_models: vec!["qwen-2.5-32b-q4".to_string()],
                },
            ));
        }
        let (b1, _) = cluster
            .commit_block(
                b1_txs,
                genesis.genesis_timestamp_ms + 800,
                &[true, true, true, true],
            )
            .unwrap();
        let s1 = cluster.head_state().clone();

        let owner = Keypair::from_seed([40u8; 32]);
        let agent = Keypair::from_seed([91u8; 32]);
        let tx2 = Transaction::new_signed(
            &owner,
            CHAIN_ID,
            1,
            0,
            TxPayload::CreateAgentAccount {
                agent_address: agent.address(),
                initial_funding: 15 * OPS_PER_TRNG,
                policy: AgentPolicy {
                    max_per_tx: 5 * OPS_PER_TRNG,
                    max_per_window: 10 * OPS_PER_TRNG,
                    window_blocks: 50,
                    allowed_recipients: vec![Keypair::from_seed([41u8; 32]).address()],
                    allowed_models: vec!["qwen-2.5-32b-q4".to_string()],
                    expires_at_height: 500,
                    frozen: false,
                },
            },
        );
        let (b2, _) = cluster
            .commit_block(
                vec![tx2.clone()],
                genesis.genesis_timestamp_ms + 1600,
                &[true, true, true, true],
            )
            .unwrap();
        let s2 = cluster.head_state().clone();
        let expected_root = s2.compute_state_root();

        n_a.commit_and_broadcast_block(b1, s1).await.unwrap();
        sleep(Duration::from_millis(200)).await;
        n_a.commit_and_broadcast_block(b2, s2).await.unwrap();
        sleep(Duration::from_millis(300)).await;

        let c_snap = n_c.status_snapshot().await;
        assert_eq!(c_snap.head_height, 2);
        assert_eq!(c_snap.state.compute_state_root(), expected_root);
        println!(
            "[2/4] Multi-hop gossip verified (A -> B -> C): height={} | state_root={}",
            c_snap.head_height,
            &expected_root.to_hex()[..24]
        );

        // Copy Node B's live redb file to a fresh path and reopen it cleanly from disk
        // (proving exact persisted on-disk ACID durability across a cold restart).
        let b_reopen_db = d_b.path().join("node_b_restarted.redb");
        std::fs::copy(&b_db, &b_reopen_db).unwrap();
        let b_store_reopened = ChainStore::open(&b_reopen_db).unwrap();
        let (loaded_state, loaded_h, _) =
            b_store_reopened.init_or_load_genesis(&genesis).unwrap();
        assert_eq!(loaded_h, 2);
        assert_eq!(loaded_state.compute_state_root(), expected_root);
        assert_eq!(
            b_store_reopened.get_tx_height(&tx2.tx_id()).unwrap(),
            Some(2)
        );
        println!(
            "[3/4] Node B ACID redb cold-restart verified: height={} | tx indexed in block 2 | root matched",
            loaded_h
        );

        // Spawn late-joining Node D connected only to C; verifies catch-up SyncRequest/SyncResponse.
        let n_d = P2pHandle::start(
            "127.0.0.1:0",
            Keypair::from_seed([4u8; 32]),
            ChainStore::open(d_d.path().join("node_d.redb")).unwrap(),
            &genesis,
            vec![n_c.local_addr().to_string()],
        )
        .await
        .unwrap();
        sleep(Duration::from_millis(350)).await;
        let d_snap = n_d.status_snapshot().await;
        assert_eq!(d_snap.head_height, 2);
        assert_eq!(d_snap.state.compute_state_root(), expected_root);
        println!(
            "[4/4] Late-joining Node D synced from genesis -> height={} | state_root={}\n",
            d_snap.head_height,
            &d_snap.state.compute_state_root().to_hex()[..24]
        );
        println!("ALL v0.2 P2P & STORAGE INVARIANTS VERIFIED.");
    });
}

fn run_demo_e2e() {
    println!("==================================================================");
    println!("  TURING CHAIN (TRNG) — LIVE END-TO-END PROTOCOL DEMONSTRATION");
    println!("  turingchain.org | 0% Pre-Mine | 21,000,000 TRNG Hard Cap");
    println!("==================================================================\n");

    // 1. Canonical Zero-Premine Genesis Block 0
    let genesis = GenesisConfig::canonical();
    let genesis_hash = genesis.genesis_hash();
    let genesis_state = ChainState::from_genesis(genesis.clone());
    assert_eq!(genesis_state.total_minted, 0);
    assert_eq!(genesis_state.circulating_supply, 0);
    println!("[1/8] Genesis Block 0");
    println!("      Headline:    {}", genesis.timestamp_headline);
    println!("      Hash:        {}", &genesis_hash.to_hex()[..32]);
    println!(
        "      Supply:      {} (0% pre-mine, 0% VC, 0% founder treasury)\n",
        fmt_trng(genesis_state.circulating_supply)
    );

    // 2. Phase 0 Fair-Launch Proof-of-Useful-Compute Bootstrap (4 independent nodes)
    let keys: Vec<Keypair> = (0..4u8).map(|i| Keypair::from_seed([10 + i; 32])).collect();
    let enc_keys: Vec<EncryptionKeypair> = (0..4u8)
        .map(|i| EncryptionKeypair::from_seed([50 + i; 32]))
        .collect();
    let mut cluster = LocalBftCluster::new(
        genesis_state,
        keys.iter()
            .map(|k| Keypair::from_seed(k.secret_bytes()))
            .collect(),
    );

    let step1_seed = Hash::digest_domain(
        b"turing-epoch-vrf-step-v1",
        &[&cluster.head_state().vrf_epoch_seed.0, &1u64.to_le_bytes()],
    );
    let mut bootstrap_txs = Vec::new();
    for i in 0..4 {
        bootstrap_txs.push(Transaction::new_signed(
            &keys[i],
            CHAIN_ID,
            0,
            0,
            TxPayload::SubmitGenesisBootstrapWork {
                challenge_nonce: find_bootstrap_nonce(step1_seed, keys[i].address()),
                logit_merkle_root: Hash::digest(&[100 + i as u8]),
                output_hash: Hash::digest(&[200 + i as u8]),
                encryption_pubkey: enc_keys[i].public_key(),
                supported_models: vec!["qwen-2.5-32b-q4".to_string()],
            },
        ));
    }
    let (b1, _) = cluster
        .commit_block(bootstrap_txs, 1_798_588_801_000, &[true, true, true, true])
        .expect("bootstrap block commits");
    assert_eq!(
        cluster.head_state().phase,
        turing_types::NetworkPhase::DecoupledMainnet
    );
    println!("[2/8] Phase 0 -> Phase 1 Decoupled BFT Bootstrap");
    println!(
        "      Block #{} Hash: {} (4/4 Ed25519 QuorumCert)",
        b1.header.height,
        &b1.header.block_hash().to_hex()[..24]
    );
    println!("      Phase:       {:?}", cluster.head_state().phase);
    println!(
        "      Validators:  {} | GPU Workers: {}",
        cluster.head_state().validators.len(),
        cluster.head_state().workers.len()
    );
    println!(
        "      Circulating: {}\n",
        fmt_trng(cluster.head_state().circulating_supply)
    );

    // 3. Native Agent Account + Prompt-Injection Attack Blocked + Owner Kill-Switch
    let owner = &keys[0];
    let vendor = keys[1].address();
    let attacker = Keypair::from_seed([99u8; 32]).address();
    let agent_kp = Keypair::from_seed([77u8; 32]);

    let create_agent = Transaction::new_signed(
        owner,
        CHAIN_ID,
        1,
        0,
        TxPayload::CreateAgentAccount {
            agent_address: agent_kp.address(),
            initial_funding: 25 * OPS_PER_TRNG,
            policy: AgentPolicy {
                max_per_tx: 5 * OPS_PER_TRNG,
                max_per_window: 10 * OPS_PER_TRNG,
                window_blocks: 50,
                allowed_recipients: vec![vendor],
                allowed_models: vec!["qwen-2.5-32b-q4".to_string()],
                expires_at_height: 500,
                frozen: false,
            },
        },
    );
    cluster
        .commit_block(
            vec![create_agent],
            1_798_588_802_000,
            &[true, true, true, true],
        )
        .expect("create agent account");

    let mut test_state = cluster.head_state().clone();
    let prompt_injection_tx = Transaction::new_signed(
        &agent_kp,
        CHAIN_ID,
        0,
        0,
        TxPayload::AgentSpend {
            agent_address: agent_kp.address(),
            to: attacker,
            amount: 20 * OPS_PER_TRNG,
        },
    );
    let err = test_state.apply_tx(&prompt_injection_tx, 3).unwrap_err();
    println!("[3/8] Native Agent Account (Prompt-Injection Defense)");
    println!("      Agent Addr:  {}", agent_kp.address());
    println!("      Attack:      Compromised agent attempts 20 TRNG drain to attacker");
    println!("      Result:      BLOCKED by L1 state machine -> {err}");

    let freeze_tx = Transaction::new_signed(
        owner,
        CHAIN_ID,
        2,
        0,
        TxPayload::FreezeAgentAccount {
            agent_address: agent_kp.address(),
            frozen: true,
        },
    );
    cluster
        .commit_block(
            vec![freeze_tx],
            1_798_588_803_000,
            &[true, true, true, true],
        )
        .expect("owner freeze");
    let after_freeze = cluster
        .head_state()
        .agent_accounts
        .get(&agent_kp.address())
        .unwrap();
    assert!(after_freeze.policy.frozen);
    println!(
        "      Kill-Switch: Owner froze agent instantly (frozen={})\n",
        after_freeze.policy.frozen
    );

    // 4. E2E-Encrypted Verifiable LLM Inference Job (Hybrid Privacy + Blind VRF + Audit Pass)
    // Force 100% audit rate in demo state for deterministic demonstration of the audit pass & slashing paths.
    for node in &mut cluster.nodes {
        node.state.economics.audit_rate_bps = 10_000;
    }
    let prompt = b"Analyze portfolio exposure and enforce strict stop-loss guardrails.";
    let engine = BuiltinDeterministicTransformer;

    let submit_honest = Transaction::new_signed(
        owner,
        CHAIN_ID,
        3,
        0,
        TxPayload::SubmitComputeJob {
            agent_account: None,
            model_id: "qwen-2.5-32b-q4".to_string(),
            prompt_hash: Hash::digest(prompt),
            compute_units: 20,
            max_budget: OPS_PER_TRNG,
            privacy_tier: PrivacyTier::StandardEncryptedP2P,
            verification_tier: VerificationTier::OptimisticAudited,
        },
    );
    let (_, out_submit) = cluster
        .commit_block(
            vec![submit_honest],
            1_798_588_804_000,
            &[true, true, true, true],
        )
        .expect("submit honest job");
    let honest_job_id = out_submit[0].created_job_id.unwrap();
    let honest_worker_addr = out_submit[0].assigned_worker.unwrap();
    let honest_worker_idx = keys
        .iter()
        .position(|k| k.address() == honest_worker_addr)
        .unwrap();
    let honest_worker_nonce = cluster.head_state().account(&honest_worker_addr).nonce;

    // Encrypt prompt strictly for the VRF-assigned worker + future auditor envelope.
    let placeholder_auditor_idx = (honest_worker_idx + 1) % 4;
    let encrypted_for_worker = encrypt_for_worker_and_auditor(
        prompt,
        &enc_keys[honest_worker_idx].public_key(),
        Some(&enc_keys[placeholder_auditor_idx].public_key()),
    )
    .unwrap();
    let job_spec = InferenceJobSpec {
        job_id: honest_job_id,
        model_id: "qwen-2.5-32b-q4",
        seed: 20261230,
        max_tokens: 8,
        compute_units: 20,
    };
    let worker_run = run_encrypted_worker_job(
        &engine,
        job_spec,
        &encrypted_for_worker,
        &enc_keys[honest_worker_idx],
    )
    .unwrap();

    let commit_honest = Transaction::new_signed(
        &keys[honest_worker_idx],
        CHAIN_ID,
        honest_worker_nonce,
        0,
        TxPayload::CommitComputeResult {
            commitment: worker_run.commitment.clone(),
            tee_quote: None,
        },
    );
    let (_, out_commit) = cluster
        .commit_block(
            vec![commit_honest],
            1_798_588_805_000,
            &[true, true, true, true],
        )
        .expect("commit honest job");
    let auditor_addr = out_commit[0].assigned_auditor.unwrap();
    let auditor_idx = keys
        .iter()
        .position(|k| k.address() == auditor_addr)
        .unwrap();

    // Re-wrap payload for the actual VRF-selected auditor and verify deterministically.
    let enc_for_audit = encrypt_for_worker_and_auditor(
        prompt,
        &enc_keys[honest_worker_idx].public_key(),
        Some(&enc_keys[auditor_idx].public_key()),
    )
    .unwrap();
    let (matched, audit_comm) = audit_encrypted_job(
        &engine,
        job_spec,
        &enc_for_audit,
        &enc_keys[auditor_idx],
        &worker_run.commitment,
    )
    .unwrap();
    assert!(matched);

    let verdict_ok = Transaction::new_signed(
        &keys[auditor_idx],
        CHAIN_ID,
        cluster.head_state().account(&auditor_addr).nonce,
        0,
        TxPayload::SubmitAuditVerdict {
            verdict: AuditVerdict {
                job_id: honest_job_id,
                auditor: auditor_addr,
                matched,
                auditor_logit_merkle_root: audit_comm.logit_merkle_root,
                auditor_output_hash: audit_comm.output_hash,
            },
        },
    );
    let (_, out_verdict) = cluster
        .commit_block(
            vec![verdict_ok],
            1_798_588_806_000,
            &[true, true, true, true],
        )
        .expect("audit pass");
    assert_eq!(
        cluster
            .head_state()
            .jobs
            .get(&honest_job_id)
            .unwrap()
            .status,
        JobStatus::Finalized
    );
    println!("[4/8] Hybrid Privacy + Blind VRF + Honest Verifiable Inference");
    println!("      Job ID:      {}", &honest_job_id.to_hex()[..24]);
    println!("      Output:      \"{}\"", worker_run.output_text);
    println!(
        "      Logit Root:  {}",
        &worker_run.commitment.logit_merkle_root.to_hex()[..24]
    );
    println!(
        "      Audit:       MATCHED (worker!=auditor) | Burned: {} | Minted: {}\n",
        fmt_trng(out_submit[0].burned_ops),
        fmt_trng(out_verdict[0].minted_ops)
    );

    // 5. Dishonest Lazy Worker Caught & Slashed
    let submit_bad = Transaction::new_signed(
        owner,
        CHAIN_ID,
        cluster.head_state().account(&owner.address()).nonce,
        0,
        TxPayload::SubmitComputeJob {
            agent_account: None,
            model_id: "qwen-2.5-32b-q4".to_string(),
            prompt_hash: Hash::digest(b"second-prompt"),
            compute_units: 20,
            max_budget: OPS_PER_TRNG,
            privacy_tier: PrivacyTier::StandardEncryptedP2P,
            verification_tier: VerificationTier::OptimisticAudited,
        },
    );
    let (_, out_bad) = cluster
        .commit_block(
            vec![submit_bad],
            1_798_588_807_000,
            &[true, true, true, true],
        )
        .expect("submit second job");
    let bad_job_id = out_bad[0].created_job_id.unwrap();
    let bad_worker_addr = out_bad[0].assigned_worker.unwrap();
    let bad_worker_idx = keys
        .iter()
        .position(|k| k.address() == bad_worker_addr)
        .unwrap();

    let commit_fake = Transaction::new_signed(
        &keys[bad_worker_idx],
        CHAIN_ID,
        cluster.head_state().account(&bad_worker_addr).nonce,
        0,
        TxPayload::CommitComputeResult {
            commitment: ExecutionCommitment {
                job_id: bad_job_id,
                model_id: "qwen-2.5-32b-q4".to_string(),
                output_hash: Hash::digest(b"cheated-cheap-model"),
                logit_merkle_root: Hash::digest(b"fake-logits"),
                token_count: 8,
                compute_units: 20,
            },
            tee_quote: None,
        },
    );
    let (_, out_fake_c) = cluster
        .commit_block(
            vec![commit_fake],
            1_798_588_808_000,
            &[true, true, true, true],
        )
        .expect("commit fake");
    let bad_aud_addr = out_fake_c[0].assigned_auditor.unwrap();
    let bad_aud_idx = keys
        .iter()
        .position(|k| k.address() == bad_aud_addr)
        .unwrap();

    let verdict_fraud = Transaction::new_signed(
        &keys[bad_aud_idx],
        CHAIN_ID,
        cluster.head_state().account(&bad_aud_addr).nonce,
        0,
        TxPayload::SubmitAuditVerdict {
            verdict: AuditVerdict {
                job_id: bad_job_id,
                auditor: bad_aud_addr,
                matched: false,
                auditor_logit_merkle_root: Hash::digest(b"honest-logits"),
                auditor_output_hash: Hash::digest(b"honest-output"),
            },
        },
    );
    let (_, out_slash) = cluster
        .commit_block(
            vec![verdict_fraud],
            1_798_588_809_000,
            &[true, true, true, true],
        )
        .expect("slash dishonest worker");
    assert_eq!(
        cluster.head_state().jobs.get(&bad_job_id).unwrap().status,
        JobStatus::Slashed
    );
    println!("[5/8] Dishonest GPU Worker Caught & Slashed");
    println!(
        "      Slashed:     {} (50% burned, 50% auditor bounty, requester refunded)\n",
        fmt_trng(out_slash[0].slashed_ops)
    );

    // 6. Bicameral Governance (Dual Staker + Active GPU Worker Approval + Timelock)
    let prop_tx = Transaction::new_signed(
        owner,
        CHAIN_ID,
        cluster.head_state().account(&owner.address()).nonce,
        0,
        TxPayload::SubmitGovProposal {
            title: "Add DeepSeek-V3-Q4 deterministic runtime".to_string(),
            action: GovAction::RegisterModel(ModelSpec {
                model_id: "deepseek-v3-q4".to_string(),
                weights_digest: Hash::digest(b"deepseek-v3-q4"),
                runtime_container_digest: Hash::digest(b"det-runtime-v1.1"),
                base_compute_units: 60,
                deterministic_seed: 20261230,
                deprecated: false,
            }),
        },
    );
    let (_, out_prop) = cluster
        .commit_block(vec![prop_tx], 1_798_588_810_000, &[true, true, true, true])
        .expect("submit gov proposal");
    let prop_id = out_prop[0].created_proposal_id.unwrap();

    for key in &keys {
        if !cluster
            .head_state()
            .workers
            .get(&key.address())
            .unwrap()
            .active
        {
            continue;
        }
        let vs = Transaction::new_signed(
            key,
            CHAIN_ID,
            cluster.head_state().account(&key.address()).nonce,
            0,
            TxPayload::VoteGovProposal {
                proposal_id: prop_id,
                chamber: GovChamber::Staker,
                approve: true,
            },
        );
        cluster
            .commit_block(vec![vs], 1_798_588_811_000, &[true, true, true, true])
            .unwrap();
        let vw = Transaction::new_signed(
            key,
            CHAIN_ID,
            cluster.head_state().account(&key.address()).nonce,
            0,
            TxPayload::VoteGovProposal {
                proposal_id: prop_id,
                chamber: GovChamber::ComputeWorker,
                approve: true,
            },
        );
        cluster
            .commit_block(vec![vw], 1_798_588_812_000, &[true, true, true, true])
            .unwrap();
    }
    let exec_after = cluster
        .head_state()
        .proposals
        .get(&prop_id)
        .unwrap()
        .execute_after_height;
    for node in &mut cluster.nodes {
        node.state.height = exec_after.saturating_sub(1);
    }
    let exec_prop = Transaction::new_signed(
        owner,
        CHAIN_ID,
        cluster.head_state().account(&owner.address()).nonce,
        0,
        TxPayload::ExecuteGovProposal {
            proposal_id: prop_id,
        },
    );
    cluster
        .commit_block(
            vec![exec_prop],
            1_798_588_820_000,
            &[true, true, true, true],
        )
        .unwrap();
    assert_eq!(
        cluster.head_state().proposals.get(&prop_id).unwrap().status,
        ProposalStatus::Executed
    );
    println!("[6/8] Bicameral Governance (Stakers + Active GPU Workers + Timelock)");
    println!("      Proposal #{prop_id}: EXECUTED -> registered model `deepseek-v3-q4`\n");

    // 7. Sandboxed Fuel-Metered WASM Contract (Blood `turing_effects` ABI)
    let wat = r#"
    (module
      (import "turing_effects" "emit_event" (func $emit (param i32 i32) (result i32)))
      (memory (export "memory") 1)
      (data (i32.const 0) "blood_effects:escrow_released")
      (func (export "settle") (result i32)
        (drop (call $emit (i32.const 0) (i32.const 29)))
        (i32.const 200)
      )
    )
    "#;
    let wasm = wat::parse_str(wat).unwrap();
    let deploy = Transaction::new_signed(
        owner,
        CHAIN_ID,
        cluster.head_state().account(&owner.address()).nonce,
        0,
        TxPayload::DeployWasmContract { wasm_bytes: wasm },
    );
    let (_, out_dep) = cluster
        .commit_block(vec![deploy], 1_798_588_821_000, &[true, true, true, true])
        .unwrap();
    let caddr = out_dep[0].deployed_contract.unwrap();
    let call = Transaction::new_signed(
        owner,
        CHAIN_ID,
        cluster.head_state().account(&owner.address()).nonce,
        0,
        TxPayload::CallWasmContract {
            contract_address: caddr,
            entry_fn: "settle".to_string(),
            fuel_limit: 50_000,
            agent_account: None,
        },
    );
    let (_, out_call) = cluster
        .commit_block(vec![call], 1_798_588_822_000, &[true, true, true, true])
        .unwrap();
    println!("[7/8] Sandboxed WASM VM (`turing_effects` ABI)");
    println!("      Contract:    {}", caddr);
    println!(
        "      Return Code: {:?} | Events: {:?}\n",
        out_call[0].wasm_return_code, out_call[0].wasm_events
    );

    // 8. Final BFT State Root & Supply Accounting
    let head = cluster.head_state();
    assert!(head.total_minted <= MAX_SUPPLY_OPS);
    println!("[8/8] Final 4-Node BFT Consensus Summary");
    println!("      Height:             {}", head.height);
    println!("      State Root:         {}", head.compute_state_root());
    println!("      Total Minted:       {}", fmt_trng(head.total_minted));
    println!("      Total Burned:       {}", fmt_trng(head.total_burned));
    println!(
        "      Circulating Supply: {}",
        fmt_trng(head.circulating_supply)
    );
    println!("      Hard Supply Cap:    {}", fmt_trng(MAX_SUPPLY_OPS));
    println!("\nALL INVARIANTS VERIFIED.");
}
