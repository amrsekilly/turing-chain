//! `turingd` — Turing Chain (`TRNG`) reference 4-validator BFT devnet node + JSON/REST API.

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use clap::Parser;
use serde::Serialize;
use serde_json::{json, Value};
use std::net::SocketAddr;
use std::sync::Arc;
use tokio::sync::RwLock;
use tokio::time::{interval, Duration};
use turing_consensus::LocalBftCluster;
use turing_crypto::{Address, EncryptionKeypair, Hash, Keypair};
use turing_state::ChainState;
use turing_types::{GenesisConfig, Transaction, TxPayload, CHAIN_ID, MAX_SUPPLY_OPS, OPS_PER_TRNG};

#[derive(Parser, Debug)]
#[command(
    name = "turingd",
    about = "Turing Chain (TRNG) reference validator & RPC node"
)]
struct Args {
    /// Listen address for the HTTP JSON-RPC / REST API.
    #[arg(long, default_value = "127.0.0.1:8545")]
    listen: String,
    /// Block interval in milliseconds (decoupled BFT sub-second finality).
    #[arg(long, default_value_t = 800)]
    block_time_ms: u64,
    /// Automatically run the fair-launch Phase 0 bootstrap across 4 local devnet nodes.
    #[arg(long, default_value_t = true)]
    bootstrap_devnet: bool,
}

struct NodeShared {
    cluster: LocalBftCluster,
    genesis: GenesisConfig,
    mempool: Vec<Transaction>,
}

type AppState = Arc<RwLock<NodeShared>>;

#[derive(Serialize)]
struct StatusResponse {
    chain_id: String,
    domain: &'static str,
    phase: String,
    height: u64,
    latest_block_hash: String,
    state_root: String,
    validators: usize,
    compute_workers: usize,
    models: usize,
    total_minted_trng: f64,
    total_burned_trng: f64,
    circulating_supply_trng: f64,
    max_supply_trng: f64,
    mempool_len: usize,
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

#[tokio::main]
async fn main() {
    let args = Args::parse();
    let genesis = GenesisConfig::canonical();
    let genesis_state = ChainState::from_genesis(genesis.clone());

    let val_keys: Vec<Keypair> = (0..4u8)
        .map(|i| Keypair::from_seed([100 + i; 32]))
        .collect();
    let mut cluster = LocalBftCluster::new(genesis_state, val_keys);

    if args.bootstrap_devnet {
        let step_seed = Hash::digest_domain(
            b"turing-epoch-vrf-step-v1",
            &[&cluster.head_state().vrf_epoch_seed.0, &1u64.to_le_bytes()],
        );
        let mut txs = Vec::new();
        for i in 0..4u8 {
            let kp = Keypair::from_seed([100 + i; 32]);
            let enc = EncryptionKeypair::from_seed([150 + i; 32]);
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
        cluster
            .commit_block(
                txs,
                genesis.genesis_timestamp_ms + 800,
                &[true, true, true, true],
            )
            .expect("devnet genesis bootstrap block commits cleanly");
    }

    let shared: AppState = Arc::new(RwLock::new(NodeShared {
        cluster,
        genesis,
        mempool: Vec::new(),
    }));

    // Background decoupled BFT block producer.
    let producer_state = shared.clone();
    let block_ms = args.block_time_ms.max(200);
    tokio::spawn(async move {
        let mut ticker = interval(Duration::from_millis(block_ms));
        loop {
            ticker.tick().await;
            let mut guard = producer_state.write().await;
            if guard.mempool.is_empty() {
                continue;
            }
            let pending = std::mem::take(&mut guard.mempool);
            let ts = guard.genesis.genesis_timestamp_ms
                + (guard.cluster.head_state().height + 1) * block_ms;
            let _ = guard
                .cluster
                .commit_block(pending, ts, &[true, true, true, true]);
        }
    });

    let app = Router::new()
        .route("/health", get(health))
        .route("/status", get(status))
        .route("/genesis", get(get_genesis))
        .route("/blocks/latest", get(latest_block))
        .route("/accounts/:addr", get(get_account))
        .route("/agents/:addr", get(get_agent))
        .route("/jobs", get(list_jobs))
        .route("/models", get(list_models))
        .route("/governance", get(list_proposals))
        .route("/tx", post(submit_tx))
        .with_state(shared);

    let addr: SocketAddr = args.listen.parse().expect("valid listen address");
    println!(
        "turingd (Turing Chain TRNG) listening on http://{addr} | block_time={block_ms}ms | turingchain.org"
    );
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .expect("bind TCP listener");
    axum::serve(listener, app).await.expect("serve HTTP API");
}

async fn health() -> Json<Value> {
    Json(json!({ "ok": true, "network": "turingchain.org", "ticker": "TRNG" }))
}

async fn status(State(state): State<AppState>) -> Json<StatusResponse> {
    let guard = state.read().await;
    let head = guard.cluster.head_state();
    Json(StatusResponse {
        chain_id: head.chain_id.clone(),
        domain: "turingchain.org",
        phase: format!("{:?}", head.phase),
        height: head.height,
        latest_block_hash: guard.cluster.last_block_hash.to_hex(),
        state_root: head.compute_state_root().to_hex(),
        validators: head.validators.len(),
        compute_workers: head.workers.len(),
        models: head.models.len(),
        total_minted_trng: (head.total_minted as f64) / (OPS_PER_TRNG as f64),
        total_burned_trng: (head.total_burned as f64) / (OPS_PER_TRNG as f64),
        circulating_supply_trng: (head.circulating_supply as f64) / (OPS_PER_TRNG as f64),
        max_supply_trng: (MAX_SUPPLY_OPS as f64) / (OPS_PER_TRNG as f64),
        mempool_len: guard.mempool.len(),
    })
}

async fn get_genesis(State(state): State<AppState>) -> Json<Value> {
    let guard = state.read().await;
    Json(json!({
        "genesis_hash": guard.genesis.genesis_hash().to_hex(),
        "config": guard.genesis,
    }))
}

async fn latest_block(State(state): State<AppState>) -> Json<Value> {
    let guard = state.read().await;
    match guard.cluster.chain.last() {
        Some(block) => Json(json!(block)),
        None => Json(json!({ "height": 0, "genesis_hash": guard.genesis.genesis_hash().to_hex() })),
    }
}

async fn get_account(
    State(state): State<AppState>,
    Path(addr): Path<String>,
) -> Result<Json<Value>, StatusCode> {
    let parsed = Address::from_trng_string(&addr).map_err(|_| StatusCode::BAD_REQUEST)?;
    let guard = state.read().await;
    let acct = guard.cluster.head_state().account(&parsed);
    Ok(Json(json!({ "address": addr, "account": acct })))
}

async fn get_agent(
    State(state): State<AppState>,
    Path(addr): Path<String>,
) -> Result<Json<Value>, StatusCode> {
    let parsed = Address::from_trng_string(&addr).map_err(|_| StatusCode::BAD_REQUEST)?;
    let guard = state.read().await;
    match guard.cluster.head_state().agent_accounts.get(&parsed) {
        Some(agent) => Ok(Json(json!(agent))),
        None => Err(StatusCode::NOT_FOUND),
    }
}

async fn list_jobs(State(state): State<AppState>) -> Json<Value> {
    let guard = state.read().await;
    let jobs: Vec<_> = guard.cluster.head_state().jobs.values().cloned().collect();
    Json(json!(jobs))
}

async fn list_models(State(state): State<AppState>) -> Json<Value> {
    let guard = state.read().await;
    let models: Vec<_> = guard
        .cluster
        .head_state()
        .models
        .values()
        .cloned()
        .collect();
    Json(json!(models))
}

async fn list_proposals(State(state): State<AppState>) -> Json<Value> {
    let guard = state.read().await;
    let proposals: Vec<_> = guard
        .cluster
        .head_state()
        .proposals
        .values()
        .cloned()
        .collect();
    Json(json!(proposals))
}

async fn submit_tx(
    State(state): State<AppState>,
    Json(tx): Json<Transaction>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    if !tx.verify_signature() {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "invalid transaction signature" })),
        ));
    }
    let tx_id = tx.tx_id().to_hex();
    let mut guard = state.write().await;
    guard.mempool.push(tx);
    Ok(Json(json!({ "accepted": true, "tx_id": tx_id })))
}
