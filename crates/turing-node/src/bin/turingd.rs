//! `turingd` — Turing Chain (`TRNG`) v0.2 durable, multi-node TCP P2P reference node.
//!
//! Supports two roles:
//! - `--role leader`: bootstraps devnet Block 1 if the local `redb` database is at
//!   height 0, produces BFT-finalized blocks from mempool transactions, commits
//!   atomically to `chain.redb`, and broadcasts finalized blocks over TCP P2P.
//! - `--role replica`: connects to `--peers`, syncs historical blocks from genesis,
//!   verifies every `QuorumCert` + state root locally, and persists atomically to disk.

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use clap::{Parser, ValueEnum};
use serde::Serialize;
use serde_json::{json, Value};
use std::net::SocketAddr;
use std::path::PathBuf;
use tokio::time::{interval, Duration};
use turing_consensus::LocalBftCluster;
use turing_crypto::{Address, EncryptionKeypair, Hash, Keypair};
use turing_p2p::P2pHandle;
use turing_storage::ChainStore;
use turing_types::{GenesisConfig, Transaction, TxPayload, CHAIN_ID, MAX_SUPPLY_OPS, OPS_PER_TRNG};

#[derive(Copy, Clone, Debug, PartialEq, Eq, ValueEnum)]
enum NodeRole {
    Leader,
    Replica,
}

#[derive(Parser, Debug)]
#[command(
    name = "turingd",
    about = "Turing Chain (TRNG) v0.2 durable multi-node P2P validator & RPC node"
)]
struct Args {
    /// Listen address for the HTTP JSON-RPC / REST API.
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
    /// Node role: `leader` produces devnet blocks; `replica` syncs and validates via P2P.
    #[arg(long, value_enum, default_value_t = NodeRole::Leader)]
    role: NodeRole,
    /// Block interval in milliseconds (decoupled BFT sub-second finality).
    #[arg(long, default_value_t = 800)]
    block_time_ms: u64,
}

#[derive(Clone)]
struct AppState {
    p2p: P2pHandle,
    genesis: GenesisConfig,
    role: NodeRole,
    data_dir: String,
}

#[derive(Serialize)]
struct StatusResponse {
    version: &'static str,
    chain_id: String,
    domain: &'static str,
    role: String,
    phase: String,
    height: u64,
    latest_block_hash: String,
    state_root: String,
    validators: usize,
    compute_workers: usize,
    models: usize,
    peers_connected: usize,
    p2p_listen: String,
    data_dir: String,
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

fn make_devnet_validator_keys() -> Vec<Keypair> {
    (0..4u8)
        .map(|i| Keypair::from_seed([100 + i; 32]))
        .collect()
}

fn derive_node_identity(p2p_listen: &str, role: NodeRole) -> Keypair {
    let role_tag = match role {
        NodeRole::Leader => b"leader".as_slice(),
        NodeRole::Replica => b"replica".as_slice(),
    };
    let seed = Hash::digest_domain(b"turing-node-id-v1", &[role_tag, p2p_listen.as_bytes()]);
    Keypair::from_seed(seed.0)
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

    let node_key = derive_node_identity(&args.p2p_listen, args.role);
    let p2p = P2pHandle::start(&args.p2p_listen, node_key, store, &genesis, bootstrap_peers)
        .await
        .expect("start authenticated TCP P2P layer");

    let snap = p2p.status_snapshot().await;
    if args.role == NodeRole::Leader && snap.head_height == 0 {
        // Bootstrap Phase 0 -> Phase 1 Decoupled BFT devnet into durable storage.
        let mut cluster = LocalBftCluster::new(snap.state, make_devnet_validator_keys());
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

    // Leader background decoupled BFT block producer + P2P broadcaster.
    if args.role == NodeRole::Leader {
        let p2p_prod = p2p.clone();
        let genesis_ts = genesis.genesis_timestamp_ms;
        let block_ms = args.block_time_ms.max(200);
        tokio::spawn(async move {
            let mut ticker = interval(Duration::from_millis(block_ms));
            loop {
                ticker.tick().await;
                let pending = p2p_prod.drain_mempool().await;
                if pending.is_empty() {
                    continue;
                }
                let snap = p2p_prod.status_snapshot().await;
                let mut cluster = LocalBftCluster::new(snap.state, make_devnet_validator_keys());
                cluster.last_block_hash = snap.head_hash;
                let ts = genesis_ts + (snap.head_height + 1) * block_ms;
                if let Ok((block, _)) = cluster.commit_block(pending, ts, &[true, true, true, true])
                {
                    let _ = p2p_prod
                        .commit_and_broadcast_block(block, cluster.head_state().clone())
                        .await;
                }
            }
        });
    }

    let app_state = AppState {
        p2p: p2p.clone(),
        genesis,
        role: args.role,
        data_dir: args.data_dir.display().to_string(),
    };

    let app = Router::new()
        .route("/health", get(health))
        .route("/status", get(status))
        .route("/genesis", get(get_genesis))
        .route("/peers", get(list_peers))
        .route("/blocks/latest", get(latest_block))
        .route("/blocks/:height", get(get_block_by_height))
        .route("/tx/:hash", get(get_tx_height))
        .route("/accounts/:addr", get(get_account))
        .route("/agents/:addr", get(get_agent))
        .route("/jobs", get(list_jobs))
        .route("/models", get(list_models))
        .route("/governance", get(list_proposals))
        .route("/tx", post(submit_tx))
        .with_state(app_state);

    let addr: SocketAddr = args.listen.parse().expect("valid listen address");
    let loaded = p2p.status_snapshot().await;
    println!(
        "turingd v0.2.0 ({:?}) | rpc=http://{addr} | p2p={} | height={} | db={}",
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

async fn health() -> Json<Value> {
    Json(json!({
        "ok": true,
        "version": "0.2.0",
        "network": "turingchain.org",
        "ticker": "TRNG"
    }))
}

async fn status(State(app): State<AppState>) -> Json<StatusResponse> {
    let snap = app.p2p.status_snapshot().await;
    let head = snap.state;
    Json(StatusResponse {
        version: "0.2.0",
        chain_id: head.chain_id.clone(),
        domain: "turingchain.org",
        role: format!("{:?}", app.role).to_lowercase(),
        phase: format!("{:?}", head.phase),
        height: snap.head_height,
        latest_block_hash: snap.head_hash.to_hex(),
        state_root: head.compute_state_root().to_hex(),
        validators: head.validators.len(),
        compute_workers: head.workers.len(),
        models: head.models.len(),
        peers_connected: snap.peer_count,
        p2p_listen: app.p2p.local_addr().to_string(),
        data_dir: app.data_dir,
        total_minted_trng: (head.total_minted as f64) / (OPS_PER_TRNG as f64),
        total_burned_trng: (head.total_burned as f64) / (OPS_PER_TRNG as f64),
        circulating_supply_trng: (head.circulating_supply as f64) / (OPS_PER_TRNG as f64),
        max_supply_trng: (MAX_SUPPLY_OPS as f64) / (OPS_PER_TRNG as f64),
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
    match app.p2p.store().get_tx_height(&hash).ok().flatten() {
        Some(height) => Ok(Json(json!({ "tx_id": hash_hex, "block_height": height }))),
        None => Err(StatusCode::NOT_FOUND),
    }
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
    let jobs: Vec<_> = snap.state.jobs.values().cloned().collect();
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
