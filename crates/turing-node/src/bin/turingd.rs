//! `turingd` — Turing Chain (`TRNG`) v0.5 durable, multi-node decentralized BFT P2P node
//! with embedded Live Web Block Explorer, Live Ollama/vLLM Adapter & On-Chain Native Agent API.

use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{header, HeaderValue, Method, Request, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use clap::{Parser, ValueEnum};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::RwLock;
use tokio::time::{interval, Duration};
use turing_consensus::LocalBftCluster;
use turing_crypto::{encrypt_for_worker_and_auditor, Address, EncryptionKeypair, Hash, Keypair};
use turing_p2p::P2pHandle;
use turing_storage::ChainStore;
use turing_types::{
    AgentPolicy, AuditVerdict, GenesisConfig, JobStatus, PrivacyTier, Transaction, TxPayload,
    VerificationTier, CHAIN_ID, MAX_SUPPLY_OPS, OPS_PER_TRNG,
};
use turing_worker::{
    audit_encrypted_job, run_encrypted_worker_job, BuiltinDeterministicTransformer,
    InferenceJobSpec, OpenAiCompatibleBackend,
};

const EXPLORER_HTML: &str = include_str!("../../../../site/explorer.html");

#[derive(Copy, Clone, Debug, PartialEq, Eq, ValueEnum)]
enum NodeRole {
    Leader,
    Replica,
    Validator,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, ValueEnum)]
enum InferenceBackendKind {
    Builtin,
    Openai,
}

#[derive(Parser, Debug)]
#[command(
    name = "turingd",
    about = "Turing Chain (TRNG) v0.5 durable multi-node P2P validator, RPC & Explorer node"
)]
struct Args {
    /// Listen address for the HTTP JSON-RPC / REST API & embedded Explorer UI.
    #[arg(long, default_value = "127.0.0.1:8545")]
    listen: String,
    /// Listen address for the authenticated TCP P2P gossip/sync server.
    #[arg(long, default_value = "127.0.0.1:9001")]
    p2p_listen: String,
    /// Comma-separated bootstrap peer P2P addresses (e.g. `127.0.0.1:9001,127.0.0.1:9002`).
    #[arg(long, default_value = "")]
    peers: String,
    /// Directory containing the durable `chain.redb` database.
    #[arg(long, default_value = ".turing-data")]
    data_dir: PathBuf,
    /// Node role: `leader` (devnet), `validator` (decentralized P2P BFT), or `replica` (syncing).
    #[arg(long, value_enum, default_value_t = NodeRole::Leader)]
    role: NodeRole,
    /// Validator index (`0..3`) when running with `--role validator`.
    #[arg(long)]
    validator_index: Option<u8>,
    /// Inference engine backend: `builtin` (bit-exact fixed-point i64) or `openai` (Ollama/vLLM).
    #[arg(long, value_enum, default_value_t = InferenceBackendKind::Builtin)]
    inference_backend: InferenceBackendKind,
    /// Host:port of the OpenAI-compatible Ollama/vLLM server when `--inference-backend openai`.
    #[arg(long, default_value = "127.0.0.1:11434")]
    inference_host: String,
    /// Optional model tag override passed to Ollama/vLLM (e.g. `qwen2.5:7b`).
    #[arg(long)]
    inference_model: Option<String>,
    /// Block interval in milliseconds (decoupled BFT sub-second finality).
    #[arg(long, default_value_t = 800)]
    block_time_ms: u64,
    /// Enable interactive `/devnet/*` faucet, demo agent, and live compute endpoints.
    #[arg(long, default_value_t = true)]
    devnet_actions: bool,
}

#[derive(Clone)]
struct AppState {
    p2p: P2pHandle,
    genesis: GenesisConfig,
    role: NodeRole,
    devnet_actions: bool,
    data_dir: String,
    inference_backend: InferenceBackendKind,
    inference_host: String,
    inference_model: Option<String>,
    /// Stores Ed25519 seeds strictly for ephemeral devnet demo agents created via UI.
    demo_agent_keys: Arc<RwLock<HashMap<Address, [u8; 32]>>>,
    /// Serializes leader block commits so HTTP devnet actions and background ticker never race.
    commit_lock: Arc<tokio::sync::Mutex<()>>,
}

#[derive(Serialize)]
struct StatusResponse {
    version: &'static str,
    chain_id: String,
    domain: &'static str,
    role: String,
    devnet_actions: bool,
    inference_backend: String,
    equivocations_detected: usize,
    phase: String,
    height: u64,
    latest_block_hash: String,
    state_root: String,
    validators: usize,
    compute_workers: usize,
    models: usize,
    agents: usize,
    jobs: usize,
    peers_connected: usize,
    p2p_listen: String,
    data_dir: String,
    total_minted_trng: f64,
    total_burned_trng: f64,
    circulating_supply_trng: f64,
    max_supply_trng: f64,
    mempool_len: usize,
}

#[derive(Deserialize)]
struct FaucetReq {
    address: String,
}

#[derive(Deserialize)]
struct CreateDemoAgentReq {
    max_per_tx_trng: Option<f64>,
    max_per_window_trng: Option<f64>,
    funding_trng: Option<f64>,
}

#[derive(Deserialize)]
struct AgentActionReq {
    agent_address: String,
    action: String,
}

#[derive(Deserialize)]
struct RunComputeReq {
    model_id: String,
    prompt: String,
}

fn ops_to_trng(ops: u128) -> f64 {
    (ops as f64) / (OPS_PER_TRNG as f64)
}

fn trng_to_ops(trng: f64) -> u128 {
    if !trng.is_finite() || trng <= 0.0 {
        return 0;
    }
    (trng * (OPS_PER_TRNG as f64)).round() as u128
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
    panic!("failed to find bootstrap nonce");
}

fn make_devnet_validator_keys() -> Vec<Keypair> {
    (0..4u8)
        .map(|i| Keypair::from_seed([100 + i; 32]))
        .collect()
}

fn make_devnet_enc_key(index: u8) -> EncryptionKeypair {
    EncryptionKeypair::from_seed([150 + index; 32])
}

fn derive_node_identity(p2p_listen: &str, role: NodeRole) -> Keypair {
    let role_tag = match role {
        NodeRole::Leader => b"leader".as_slice(),
        NodeRole::Replica => b"replica".as_slice(),
        NodeRole::Validator => b"validator".as_slice(),
    };
    let seed = Hash::digest_domain(b"turing-node-id-v1", &[role_tag, p2p_listen.as_bytes()]);
    Keypair::from_seed(seed.0)
}

async fn cors_layer(req: Request<Body>, next: Next) -> Response {
    if req.method() == Method::OPTIONS {
        return (
            StatusCode::NO_CONTENT,
            [
                (
                    header::ACCESS_CONTROL_ALLOW_ORIGIN,
                    HeaderValue::from_static("*"),
                ),
                (
                    header::ACCESS_CONTROL_ALLOW_METHODS,
                    HeaderValue::from_static("GET, POST, OPTIONS"),
                ),
                (
                    header::ACCESS_CONTROL_ALLOW_HEADERS,
                    HeaderValue::from_static("Content-Type"),
                ),
            ],
        )
            .into_response();
    }
    let mut resp = next.run(req).await;
    let headers = resp.headers_mut();
    headers.insert(
        header::ACCESS_CONTROL_ALLOW_ORIGIN,
        HeaderValue::from_static("*"),
    );
    headers.insert(
        header::ACCESS_CONTROL_ALLOW_METHODS,
        HeaderValue::from_static("GET, POST, OPTIONS"),
    );
    headers.insert(
        header::ACCESS_CONTROL_ALLOW_HEADERS,
        HeaderValue::from_static("Content-Type"),
    );
    resp
}

#[tokio::main]
async fn main() {
    let args = Args::parse();
    let genesis = GenesisConfig::canonical();
    let db_path = args.data_dir.join("chain.redb");
    let store = ChainStore::open(&db_path).expect("open durable redb ChainStore");
    let bootstrap_peers: Vec<String> = args
        .peers
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .collect();

    let node_key = if args.role == NodeRole::Validator {
        let idx = args.validator_index.unwrap_or(0) % 4;
        Keypair::from_seed([100 + idx; 32])
    } else {
        derive_node_identity(&args.p2p_listen, args.role)
    };
    let p2p = P2pHandle::start(&args.p2p_listen, node_key, store, &genesis, bootstrap_peers)
        .await
        .expect("start authenticated TCP P2P layer");

    if args.role == NodeRole::Validator {
        let idx = args.validator_index.unwrap_or(0) % 4;
        p2p.enable_validator(Keypair::from_seed([100 + idx; 32]))
            .await;
    }

    let snap = p2p.status_snapshot().await;
    if args.role == NodeRole::Leader && snap.head_height == 0 {
        let mut cluster = LocalBftCluster::new(snap.state, make_devnet_validator_keys());
        let step_seed = Hash::digest_domain(
            b"turing-epoch-vrf-step-v1",
            &[&cluster.head_state().vrf_epoch_seed.0, &1u64.to_le_bytes()],
        );
        let mut txs = Vec::new();
        for i in 0..4u8 {
            let kp = Keypair::from_seed([100 + i; 32]);
            let enc = make_devnet_enc_key(i);
            txs.push(Transaction::new_signed(
                &kp,
                CHAIN_ID,
                0,
                0,
                TxPayload::SubmitGenesisBootstrapWork {
                    challenge_nonce: find_bootstrap_nonce(step_seed, kp.address()),
                    logit_merkle_root: Hash::digest(&[i + 1]),
                    output_hash: Hash::digest(&[i + 11]),
                    encryption_pubkey: enc.public_key(),
                    supported_models: vec![
                        "llama-3.3-70b-q4".to_string(),
                        "qwen-2.5-32b-q4".to_string(),
                        "deepseek-r1-32b-q4".to_string(),
                        "bge-large-en-v1.5".to_string(),
                    ],
                },
            ));
        }
        let (block1, _) = cluster
            .commit_block(
                txs,
                genesis.genesis_timestamp_ms + 800,
                &[true, true, true, true],
            )
            .expect("devnet genesis bootstrap block commits cleanly");
        p2p.commit_and_broadcast_block(block1, cluster.head_state().clone())
            .await
            .expect("persist and broadcast genesis bootstrap block");
    }

    let commit_lock = Arc::new(tokio::sync::Mutex::new(()));

    if args.role == NodeRole::Leader {
        let p2p_prod = p2p.clone();
        let lock_prod = commit_lock.clone();
        let genesis_ts = genesis.genesis_timestamp_ms;
        let block_ms = args.block_time_ms.max(200);
        tokio::spawn(async move {
            let mut ticker = interval(Duration::from_millis(block_ms));
            loop {
                ticker.tick().await;
                let _guard = lock_prod.lock().await;
                let pending = p2p_prod.drain_mempool().await;
                if pending.is_empty() {
                    continue;
                }
                let snap = p2p_prod.status_snapshot().await;
                let mut valid_txs = Vec::with_capacity(pending.len());
                let mut trial = snap.state.clone();
                let next_h = snap.head_height + 1;
                trial.advance_to_height(next_h);
                for tx in pending {
                    let mut step = trial.clone();
                    if step.apply_tx(&tx, next_h).is_ok() {
                        trial = step;
                        valid_txs.push(tx);
                    }
                }
                if valid_txs.is_empty() {
                    continue;
                }
                let mut cluster = LocalBftCluster::new(snap.state, make_devnet_validator_keys());
                cluster.last_block_hash = snap.head_hash;
                let ts = genesis_ts + (snap.head_height + 1) * block_ms;
                if let Ok((block, _)) =
                    cluster.commit_block(valid_txs, ts, &[true, true, true, true])
                {
                    let _ = p2p_prod
                        .commit_and_broadcast_block(block, cluster.head_state().clone())
                        .await;
                }
            }
        });
    } else if args.role == NodeRole::Validator {
        let idx = (args.validator_index.unwrap_or(0) % 4) as u64;
        let p2p_val = p2p.clone();
        let genesis_ts = genesis.genesis_timestamp_ms;
        let block_ms = args.block_time_ms.max(200);
        tokio::spawn(async move {
            let mut ticker = interval(Duration::from_millis(block_ms));
            loop {
                ticker.tick().await;
                let snap = p2p_val.status_snapshot().await;
                let next_height = snap.head_height + 1;
                if next_height % 4 != idx {
                    continue;
                }
                let pending = if next_height == 1 {
                    let step_seed = Hash::digest_domain(
                        b"turing-epoch-vrf-step-v1",
                        &[&snap.state.vrf_epoch_seed.0, &1u64.to_le_bytes()],
                    );
                    (0..4u8)
                        .map(|i| {
                            let kp = Keypair::from_seed([100 + i; 32]);
                            let enc = make_devnet_enc_key(i);
                            Transaction::new_signed(
                                &kp,
                                CHAIN_ID,
                                0,
                                0,
                                TxPayload::SubmitGenesisBootstrapWork {
                                    challenge_nonce: find_bootstrap_nonce(step_seed, kp.address()),
                                    logit_merkle_root: Hash::digest(&[i + 1]),
                                    output_hash: Hash::digest(&[i + 11]),
                                    encryption_pubkey: enc.public_key(),
                                    supported_models: vec![
                                        "llama-3.3-70b-q4".to_string(),
                                        "qwen-2.5-32b-q4".to_string(),
                                        "deepseek-r1-32b-q4".to_string(),
                                        "bge-large-en-v1.5".to_string(),
                                    ],
                                },
                            )
                        })
                        .collect()
                } else {
                    p2p_val.drain_mempool().await
                };
                if pending.is_empty() {
                    continue;
                }
                let ts = genesis_ts + next_height * block_ms;
                let _ = p2p_val.propose_block(pending, ts).await;
            }
        });
    }

    let app_state = AppState {
        p2p: p2p.clone(),
        genesis,
        role: args.role,
        devnet_actions: args.devnet_actions,
        data_dir: args.data_dir.display().to_string(),
        inference_backend: args.inference_backend,
        inference_host: args.inference_host,
        inference_model: args.inference_model,
        demo_agent_keys: Arc::new(RwLock::new(HashMap::new())),
        commit_lock,
    };

    let app = Router::new()
        .route("/", get(explorer_ui))
        .route("/explorer", get(explorer_ui))
        .route("/health", get(health))
        .route("/status", get(status))
        .route("/genesis", get(get_genesis))
        .route("/peers", get(list_peers))
        .route("/blocks", get(list_blocks))
        .route("/blocks/latest", get(latest_block))
        .route("/blocks/:height", get(get_block_by_height))
        .route("/tx/:hash", get(get_tx_height))
        .route("/accounts", get(list_accounts))
        .route("/accounts/:addr", get(get_account))
        .route("/agents", get(list_agents))
        .route("/agents/:addr", get(get_agent))
        .route("/jobs", get(list_jobs))
        .route("/models", get(list_models))
        .route("/governance", get(list_proposals))
        .route("/tx", post(submit_tx))
        .route("/devnet/faucet", post(devnet_faucet))
        .route("/devnet/demo-agent", post(devnet_create_agent))
        .route("/devnet/agent-action", post(devnet_agent_action))
        .route("/devnet/run-compute", post(devnet_run_compute))
        .layer(middleware::from_fn(cors_layer))
        .with_state(app_state);

    let addr: SocketAddr = args.listen.parse().expect("valid listen address");
    let loaded = p2p.status_snapshot().await;
    println!(
        "turingd v0.5.0 ({:?}) | explorer=http://{addr}/ | p2p={} | height={} | db={}",
        args.role,
        p2p.local_addr(),
        loaded.head_height,
        db_path.display()
    );
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .expect("bind TCP listener");
    axum::serve(listener, app).await.expect("serve HTTP API");
}

async fn explorer_ui() -> Html<&'static str> {
    Html(EXPLORER_HTML)
}

async fn health() -> Json<Value> {
    Json(json!({
        "ok": true,
        "version": "0.5.0",
        "network": "turingchain.org",
        "ticker": "TRNG"
    }))
}

async fn status(State(app): State<AppState>) -> Json<StatusResponse> {
    let snap = app.p2p.status_snapshot().await;
    let equivocations_detected = app.p2p.equivocations().await.len();
    let head = snap.state;
    Json(StatusResponse {
        version: "0.5.0",
        chain_id: head.chain_id.clone(),
        domain: "turingchain.org",
        role: format!("{:?}", app.role).to_lowercase(),
        devnet_actions: app.role == NodeRole::Leader && app.devnet_actions,
        inference_backend: format!("{:?}", app.inference_backend).to_lowercase(),
        equivocations_detected,
        phase: format!("{:?}", head.phase),
        height: snap.head_height,
        latest_block_hash: snap.head_hash.to_hex(),
        state_root: head.compute_state_root().to_hex(),
        validators: head.validators.len(),
        compute_workers: head.workers.len(),
        models: head.models.len(),
        agents: head.agent_accounts.len(),
        jobs: head.jobs.len(),
        peers_connected: snap.peer_count,
        p2p_listen: app.p2p.local_addr().to_string(),
        data_dir: app.data_dir,
        total_minted_trng: ops_to_trng(head.total_minted),
        total_burned_trng: ops_to_trng(head.total_burned),
        circulating_supply_trng: ops_to_trng(head.circulating_supply),
        max_supply_trng: ops_to_trng(MAX_SUPPLY_OPS),
        mempool_len: snap.mempool_len,
    })
}

async fn get_genesis(State(app): State<AppState>) -> Json<Value> {
    Json(json!({
        "genesis_hash": app.genesis.genesis_hash().to_hex(),
        "config": app.genesis,
    }))
}

async fn list_peers(State(app): State<AppState>) -> Json<Value> {
    Json(json!(app.p2p.peers().await))
}

async fn list_blocks(State(app): State<AppState>) -> Json<Value> {
    let snap = app.p2p.status_snapshot().await;
    let start = snap.head_height.saturating_sub(24).max(1);
    let mut blocks = app
        .p2p
        .store()
        .get_blocks_range(start, 25)
        .unwrap_or_default();
    blocks.reverse();
    let summary: Vec<Value> = blocks
        .into_iter()
        .map(|b| {
            json!({
                "height": b.header.height,
                "block_hash": b.header.block_hash().to_hex(),
                "prev_hash": b.header.prev_hash.to_hex(),
                "state_root": b.header.state_root.to_hex(),
                "proposer": b.header.proposer.to_trng_string(),
                "phase": format!("{:?}", b.header.phase),
                "timestamp_ms": b.header.timestamp_ms,
                "tx_count": b.transactions.len(),
                "precommit_count": b.qc.precommits.len(),
                "tx_ids": b.transactions.iter().map(|t| t.tx_id().to_hex()).collect::<Vec<_>>(),
            })
        })
        .collect();
    Json(json!(summary))
}

async fn latest_block(State(app): State<AppState>) -> Json<Value> {
    let snap = app.p2p.status_snapshot().await;
    match app.p2p.store().get_block(snap.head_height).ok().flatten() {
        Some(block) => Json(json!(block)),
        None => Json(json!({
            "height": 0,
            "genesis_hash": app.genesis.genesis_hash().to_hex()
        })),
    }
}

async fn get_block_by_height(
    State(app): State<AppState>,
    Path(height): Path<u64>,
) -> Result<Json<Value>, StatusCode> {
    match app.p2p.store().get_block(height).ok().flatten() {
        Some(block) => Ok(Json(json!(block))),
        None => Err(StatusCode::NOT_FOUND),
    }
}

async fn get_tx_height(
    State(app): State<AppState>,
    Path(hash_hex): Path<String>,
) -> Result<Json<Value>, StatusCode> {
    let hash = Hash::from_hex(&hash_hex).map_err(|_| StatusCode::BAD_REQUEST)?;
    let Some(height) = app.p2p.store().get_tx_height(&hash).ok().flatten() else {
        return Err(StatusCode::NOT_FOUND);
    };
    let mut detail = json!({
        "tx_id": hash_hex,
        "block_height": height,
        "finalized": true,
    });
    if let Some(block) = app.p2p.store().get_block(height).ok().flatten() {
        if let Some(tx) = block.transactions.iter().find(|t| t.tx_id() == hash) {
            if let Some(obj) = detail.as_object_mut() {
                obj.insert(
                    "sender".to_string(),
                    json!(tx.sender_pubkey.to_address().to_trng_string()),
                );
                match &tx.payload {
                    TxPayload::Transfer { to, amount } => {
                        obj.insert("payload_type".to_string(), json!("Transfer"));
                        obj.insert("to".to_string(), json!(to.to_trng_string()));
                        obj.insert("amount_trng".to_string(), json!(ops_to_trng(*amount)));
                    }
                    TxPayload::AgentSpend { to, amount, .. } => {
                        obj.insert("payload_type".to_string(), json!("AgentSpend"));
                        obj.insert("to".to_string(), json!(to.to_trng_string()));
                        obj.insert("amount_trng".to_string(), json!(ops_to_trng(*amount)));
                    }
                    _ => {
                        obj.insert("payload_type".to_string(), json!("Other"));
                    }
                }
            }
        }
    }
    Ok(Json(detail))
}

async fn list_accounts(State(app): State<AppState>) -> Json<Value> {
    let snap = app.p2p.status_snapshot().await;
    let items: Vec<Value> = snap
        .state
        .accounts
        .iter()
        .map(|(addr, acct)| {
            json!({
                "address": addr.to_trng_string(),
                "balance_trng": ops_to_trng(acct.balance),
                "staked_validator_trng": ops_to_trng(acct.staked_validator),
                "staked_worker_trng": ops_to_trng(acct.staked_worker),
                "nonce": acct.nonce,
            })
        })
        .collect();
    Json(json!(items))
}

async fn get_account(
    State(app): State<AppState>,
    Path(addr): Path<String>,
) -> Result<Json<Value>, StatusCode> {
    let parsed = Address::from_trng_string(&addr).map_err(|_| StatusCode::BAD_REQUEST)?;
    let snap = app.p2p.status_snapshot().await;
    let acct = snap.state.account(&parsed);
    Ok(Json(json!({ "address": addr, "account": acct })))
}

async fn list_agents(State(app): State<AppState>) -> Json<Value> {
    let snap = app.p2p.status_snapshot().await;
    let keys_map = app.demo_agent_keys.read().await;
    let items: Vec<Value> = snap
        .state
        .agent_accounts
        .values()
        .map(|ag| {
            let remaining = ag
                .policy
                .max_per_window
                .saturating_sub(ag.spend_window.spent_in_window);
            json!({
                "agent_address": ag.agent_address.to_trng_string(),
                "owner": ag.owner.to_trng_string(),
                "escrow_balance_trng": ops_to_trng(ag.escrow_balance),
                "spent_in_window_trng": ops_to_trng(ag.spend_window.spent_in_window),
                "remaining_window_trng": ops_to_trng(remaining),
                "max_per_tx_trng": ops_to_trng(ag.policy.max_per_tx),
                "max_per_window_trng": ops_to_trng(ag.policy.max_per_window),
                "window_blocks": ag.policy.window_blocks,
                "expires_at_height": ag.policy.expires_at_height,
                "frozen": ag.policy.frozen,
                "allowed_models": ag.policy.allowed_models,
                "allowed_recipients": ag.policy.allowed_recipients.iter().map(|a| a.to_trng_string()).collect::<Vec<_>>(),
                "interactive": keys_map.contains_key(&ag.agent_address),
            })
        })
        .collect();
    Json(json!(items))
}

async fn get_agent(
    State(app): State<AppState>,
    Path(addr): Path<String>,
) -> Result<Json<Value>, StatusCode> {
    let parsed = Address::from_trng_string(&addr).map_err(|_| StatusCode::BAD_REQUEST)?;
    let snap = app.p2p.status_snapshot().await;
    match snap.state.agent_accounts.get(&parsed) {
        Some(agent) => Ok(Json(json!(agent))),
        None => Err(StatusCode::NOT_FOUND),
    }
}

async fn list_jobs(State(app): State<AppState>) -> Json<Value> {
    let snap = app.p2p.status_snapshot().await;
    let jobs: Vec<Value> = snap
        .state
        .jobs
        .values()
        .map(|j| {
            json!({
                "job_id": j.job_id.to_hex(),
                "model_id": j.model_id,
                "status": format!("{:?}", j.status),
                "requester": j.requester.to_trng_string(),
                "assigned_worker": j.assigned_worker.to_trng_string(),
                "assigned_auditor": j.assigned_auditor.map(|a| a.to_trng_string()),
                "burned_fee_trng": ops_to_trng(j.burned_fee),
                "budget_escrow_trng": ops_to_trng(j.budget_escrow),
                "logit_merkle_root": j.commitment.as_ref().map(|c| c.logit_merkle_root.to_hex()),
            })
        })
        .collect();
    Json(json!(jobs))
}

async fn list_models(State(app): State<AppState>) -> Json<Value> {
    let snap = app.p2p.status_snapshot().await;
    let models: Vec<_> = snap.state.models.values().cloned().collect();
    Json(json!(models))
}

async fn list_proposals(State(app): State<AppState>) -> Json<Value> {
    let snap = app.p2p.status_snapshot().await;
    let proposals: Vec<_> = snap.state.proposals.values().cloned().collect();
    Json(json!(proposals))
}

async fn submit_tx(
    State(app): State<AppState>,
    Json(tx): Json<Transaction>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    match app.p2p.broadcast_tx(tx).await {
        Ok(tx_id) => Ok(Json(json!({ "accepted": true, "tx_id": tx_id.to_hex() }))),
        Err(err) => Err((
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": err.to_string() })),
        )),
    }
}

fn ensure_devnet_enabled(app: &AppState) -> Result<(), (StatusCode, Json<Value>)> {
    if app.role != NodeRole::Leader || !app.devnet_actions {
        return Err((
            StatusCode::FORBIDDEN,
            Json(json!({ "error": "devnet actions are disabled on this node" })),
        ));
    }
    Ok(())
}

async fn commit_leader_txs(
    app: &AppState,
    txs: Vec<Transaction>,
) -> Result<(u64, Hash, Vec<turing_state::TxOutcome>), String> {
    let snap = app.p2p.status_snapshot().await;
    let mut cluster = LocalBftCluster::new(snap.state, make_devnet_validator_keys());
    cluster.last_block_hash = snap.head_hash;
    let ts = app.genesis.genesis_timestamp_ms + (snap.head_height + 1) * 800;
    let (block, outcomes) = cluster
        .commit_block(txs, ts, &[true, true, true, true])
        .map_err(|e| e.to_string())?;
    let height = block.header.height;
    let hash = block.header.block_hash();
    app.p2p
        .commit_and_broadcast_block(block, cluster.head_state().clone())
        .await
        .map_err(|e| e.to_string())?;
    Ok((height, hash, outcomes))
}

async fn devnet_faucet(
    State(app): State<AppState>,
    Json(req): Json<FaucetReq>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    ensure_devnet_enabled(&app)?;
    let to = Address::from_trng_string(&req.address).map_err(|_| {
        (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "invalid trng1 address" })),
        )
    })?;
    let _guard = app.commit_lock.lock().await;
    let owner = Keypair::from_seed([100u8; 32]);
    let snap = app.p2p.status_snapshot().await;
    let nonce = snap.state.account(&owner.address()).nonce;
    let amount = 50 * OPS_PER_TRNG;
    let tx = Transaction::new_signed(
        &owner,
        CHAIN_ID,
        nonce,
        0,
        TxPayload::Transfer { to, amount },
    );
    let tx_id = tx.tx_id().to_hex();
    let (height, block_hash, _) = commit_leader_txs(&app, vec![tx])
        .await
        .map_err(|e| (StatusCode::BAD_REQUEST, Json(json!({ "error": e }))))?;
    Ok(Json(json!({
        "accepted": true,
        "to": req.address,
        "amount_trng": 50.0,
        "block_height": height,
        "block_hash": block_hash.to_hex(),
        "tx_id": tx_id,
    })))
}

async fn devnet_create_agent(
    State(app): State<AppState>,
    Json(req): Json<CreateDemoAgentReq>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    ensure_devnet_enabled(&app)?;
    let max_per_tx = trng_to_ops(req.max_per_tx_trng.unwrap_or(5.0).clamp(0.5, 25.0));
    let max_per_window = trng_to_ops(req.max_per_window_trng.unwrap_or(10.0).clamp(1.0, 50.0));
    let funding = trng_to_ops(req.funding_trng.unwrap_or(25.0).clamp(1.0, 40.0));

    let _guard = app.commit_lock.lock().await;
    let owner = Keypair::from_seed([100u8; 32]);
    let vendor = Keypair::from_seed([101u8; 32]).address();
    let agent_kp = Keypair::generate();
    let agent_addr = agent_kp.address();

    let snap = app.p2p.status_snapshot().await;
    let nonce = snap.state.account(&owner.address()).nonce;
    let policy = AgentPolicy {
        max_per_tx,
        max_per_window,
        window_blocks: 50,
        allowed_recipients: vec![vendor],
        allowed_models: vec![
            "qwen-2.5-32b-q4".to_string(),
            "llama-3.3-70b-q4".to_string(),
            "deepseek-r1-32b-q4".to_string(),
            "bge-large-en-v1.5".to_string(),
        ],
        expires_at_height: snap.head_height + 10_000,
        frozen: false,
    };

    let tx = Transaction::new_signed(
        &owner,
        CHAIN_ID,
        nonce,
        0,
        TxPayload::CreateAgentAccount {
            agent_address: agent_addr,
            initial_funding: funding,
            policy: policy.clone(),
        },
    );
    let tx_id = tx.tx_id().to_hex();
    let (height, _, _) = commit_leader_txs(&app, vec![tx])
        .await
        .map_err(|e| (StatusCode::BAD_REQUEST, Json(json!({ "error": e }))))?;

    app.demo_agent_keys
        .write()
        .await
        .insert(agent_addr, agent_kp.secret_bytes());

    Ok(Json(json!({
        "accepted": true,
        "agent_address": agent_addr.to_trng_string(),
        "owner": owner.address().to_trng_string(),
        "block_height": height,
        "tx_id": tx_id,
        "max_per_tx_trng": ops_to_trng(max_per_tx),
        "max_per_window_trng": ops_to_trng(max_per_window),
        "funding_trng": ops_to_trng(funding),
    })))
}

async fn devnet_agent_action(
    State(app): State<AppState>,
    Json(req): Json<AgentActionReq>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    ensure_devnet_enabled(&app)?;
    let agent_addr = Address::from_trng_string(&req.agent_address).map_err(|_| {
        (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "invalid agent_address" })),
        )
    })?;
    let _guard = app.commit_lock.lock().await;
    let owner = Keypair::from_seed([100u8; 32]);
    let vendor = Keypair::from_seed([101u8; 32]).address();
    let attacker = Keypair::from_seed([250u8; 32]).address();
    let snap = app.p2p.status_snapshot().await;

    let tx = match req.action.as_str() {
        "freeze" | "unfreeze" => {
            let frozen = req.action == "freeze";
            let nonce = snap.state.account(&owner.address()).nonce;
            Transaction::new_signed(
                &owner,
                CHAIN_ID,
                nonce,
                0,
                TxPayload::FreezeAgentAccount {
                    agent_address: agent_addr,
                    frozen,
                },
            )
        }
        "honest_spend" | "prompt_injection_amount" | "prompt_injection_recipient" => {
            let seed = app
                .demo_agent_keys
                .read()
                .await
                .get(&agent_addr)
                .copied()
                .ok_or_else(|| {
                    (
                        StatusCode::NOT_FOUND,
                        Json(json!({ "error": "demo agent key not held by this node session" })),
                    )
                })?;
            let agent_kp = Keypair::from_seed(seed);
            let nonce = snap.state.account(&agent_addr).nonce;
            let (to, amount) = match req.action.as_str() {
                "honest_spend" => (vendor, trng_to_ops(2.5)),
                "prompt_injection_amount" => (vendor, 20 * OPS_PER_TRNG),
                _ => (attacker, OPS_PER_TRNG),
            };
            Transaction::new_signed(
                &agent_kp,
                CHAIN_ID,
                nonce,
                0,
                TxPayload::AgentSpend {
                    agent_address: agent_addr,
                    to,
                    amount,
                },
            )
        }
        _ => {
            return Err((
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": "unknown action" })),
            ));
        }
    };

    let tx_id = tx.tx_id().to_hex();
    // Test against a staging copy so rejected attacks never mutate chain state or return 500.
    let mut trial = snap.state.clone();
    let next_h = snap.head_height + 1;
    trial.advance_to_height(next_h);
    if let Err(err) = trial.apply_tx(&tx, next_h) {
        return Ok(Json(json!({
            "accepted": false,
            "action": req.action,
            "error": err.to_string(),
            "tx_id": tx_id,
        })));
    }

    let (height, _, _) = commit_leader_txs(&app, vec![tx])
        .await
        .map_err(|e| (StatusCode::BAD_REQUEST, Json(json!({ "error": e }))))?;
    Ok(Json(json!({
        "accepted": true,
        "action": req.action,
        "block_height": height,
        "tx_id": tx_id,
    })))
}

async fn devnet_run_compute(
    State(app): State<AppState>,
    Json(req): Json<RunComputeReq>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    ensure_devnet_enabled(&app)?;
    let prompt_text = req.prompt.trim();
    if prompt_text.is_empty() {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "prompt cannot be empty" })),
        ));
    }

    let _guard = app.commit_lock.lock().await;
    let val_keys = make_devnet_validator_keys();
    let requester = &val_keys[0];
    let prompt_bytes = prompt_text.as_bytes();

    // 1. Submit compute job (burns fee floor, Blind VRF assigns worker).
    let snap1 = app.p2p.status_snapshot().await;
    let submit_tx = Transaction::new_signed(
        requester,
        CHAIN_ID,
        snap1.state.account(&requester.address()).nonce,
        0,
        TxPayload::SubmitComputeJob {
            agent_account: None,
            model_id: req.model_id.clone(),
            prompt_hash: Hash::digest(prompt_bytes),
            compute_units: 20,
            max_budget: OPS_PER_TRNG,
            privacy_tier: PrivacyTier::StandardEncryptedP2P,
            verification_tier: VerificationTier::OptimisticAudited,
        },
    );
    let (_, _, out_submit) = commit_leader_txs(&app, vec![submit_tx])
        .await
        .map_err(|e| (StatusCode::BAD_REQUEST, Json(json!({ "error": e }))))?;
    let job_id = out_submit[0].created_job_id.unwrap();
    let worker_addr = out_submit[0].assigned_worker.unwrap();
    let burned_ops = out_submit[0].burned_ops;
    let worker_idx = val_keys
        .iter()
        .position(|k| k.address() == worker_addr)
        .unwrap_or(0);

    // 2. Hybrid Privacy E2E encrypt -> worker decrypt -> deterministic inference -> commit.
    let worker_enc = make_devnet_enc_key(worker_idx as u8);
    let encrypted =
        encrypt_for_worker_and_auditor(prompt_bytes, &worker_enc.public_key(), None).unwrap();
    let spec = InferenceJobSpec {
        job_id,
        model_id: &req.model_id,
        seed: 20261230,
        max_tokens: 64,
        compute_units: 20,
    };
    let result = match app.inference_backend {
        InferenceBackendKind::Builtin => {
            let engine = BuiltinDeterministicTransformer;
            run_encrypted_worker_job(&engine, spec, &encrypted, &worker_enc)
        }
        InferenceBackendKind::Openai => {
            let mut backend = OpenAiCompatibleBackend::new(&app.inference_host);
            if let Some(ref model_override) = app.inference_model {
                backend = backend.with_model_override(model_override);
            }
            run_encrypted_worker_job(&backend, spec, &encrypted, &worker_enc)
        }
    }
    .map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": e.to_string() })),
        )
    })?;

    let snap2 = app.p2p.status_snapshot().await;
    let commit_tx = Transaction::new_signed(
        &val_keys[worker_idx],
        CHAIN_ID,
        snap2.state.account(&worker_addr).nonce,
        0,
        TxPayload::CommitComputeResult {
            commitment: result.commitment.clone(),
            tee_quote: None,
        },
    );
    let (h_commit, _, out_commit) = commit_leader_txs(&app, vec![commit_tx])
        .await
        .map_err(|e| (StatusCode::BAD_REQUEST, Json(json!({ "error": e }))))?;

    // 3. If VRF selected an auditor, decrypt & verify independently on-chain.
    let mut final_height = h_commit;
    let mut minted_ops = 0u128;
    let mut auditor_str: Option<String> = None;
    let mut audit_status = "OptimisticSubmitted".to_string();

    if let Some(auditor_addr) = out_commit[0].assigned_auditor {
        auditor_str = Some(auditor_addr.to_trng_string());
        let aud_idx = val_keys
            .iter()
            .position(|k| k.address() == auditor_addr)
            .unwrap_or(1);
        let aud_enc = make_devnet_enc_key(aud_idx as u8);
        let enc_audit = encrypt_for_worker_and_auditor(
            prompt_bytes,
            &worker_enc.public_key(),
            Some(&aud_enc.public_key()),
        )
        .unwrap();
        let (matched, aud_comm) = match app.inference_backend {
            InferenceBackendKind::Builtin => {
                let engine = BuiltinDeterministicTransformer;
                audit_encrypted_job(&engine, spec, &enc_audit, &aud_enc, &result.commitment)
            }
            InferenceBackendKind::Openai => {
                let mut backend = OpenAiCompatibleBackend::new(&app.inference_host);
                if let Some(ref model_override) = app.inference_model {
                    backend = backend.with_model_override(model_override);
                }
                audit_encrypted_job(&backend, spec, &enc_audit, &aud_enc, &result.commitment)
            }
        }
        .map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": e.to_string() })),
            )
        })?;

        let snap3 = app.p2p.status_snapshot().await;
        let verdict_tx = Transaction::new_signed(
            &val_keys[aud_idx],
            CHAIN_ID,
            snap3.state.account(&auditor_addr).nonce,
            0,
            TxPayload::SubmitAuditVerdict {
                verdict: AuditVerdict {
                    job_id,
                    auditor: auditor_addr,
                    matched,
                    auditor_logit_merkle_root: aud_comm.logit_merkle_root,
                    auditor_output_hash: aud_comm.output_hash,
                },
            },
        );
        let (h_verdict, _, out_verdict) = commit_leader_txs(&app, vec![verdict_tx])
            .await
            .map_err(|e| (StatusCode::BAD_REQUEST, Json(json!({ "error": e }))))?;
        final_height = h_verdict;
        minted_ops = out_verdict[0].minted_ops;
        audit_status = if matched {
            "AuditedMatch".to_string()
        } else {
            "Slashed".to_string()
        };
    }

    let final_snap = app.p2p.status_snapshot().await;
    let job_status = final_snap
        .state
        .jobs
        .get(&job_id)
        .map(|j| format!("{:?}", j.status))
        .unwrap_or_else(|| format!("{:?}", JobStatus::Submitted));

    Ok(Json(json!({
        "job_id": job_id.to_hex(),
        "model_id": req.model_id,
        "status": job_status,
        "audit_status": audit_status,
        "assigned_worker": worker_addr.to_trng_string(),
        "assigned_auditor": auditor_str,
        "output_text": result.output_text,
        "logit_merkle_root": result.commitment.logit_merkle_root.to_hex(),
        "burned_trng": ops_to_trng(burned_ops),
        "minted_trng": ops_to_trng(minted_ops),
        "block_height": final_height,
    })))
}
