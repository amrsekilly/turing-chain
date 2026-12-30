//! `turing-gateway` — Durable OpenAI-compatible Verifiable AI Gateway binary.

use clap::Parser;
use std::env;
use std::net::SocketAddr;
use std::path::PathBuf;
use turing_gateway::{build_router, GatewayConfig, GATEWAY_VERSION};

#[derive(Parser, Debug)]
#[command(
    name = "turing-gateway",
    about = "Turing Chain (TRNG) v0.5 durable OpenAI-compatible Verifiable AI Gateway & Dashboard"
)]
struct Args {
    /// Listen address for the HTTP OpenAI-compatible gateway API & `/dashboard` UI.
    #[arg(long, default_value = "127.0.0.1:8787")]
    listen: String,
    /// Upstream `turingd` HTTP base URL (env: `TURING_NODE_URL`).
    #[arg(long)]
    node_url: Option<String>,
    /// Directory containing durable `gateway.redb` database (env: `TURING_GATEWAY_DATA_DIR`).
    #[arg(long)]
    data_dir: Option<PathBuf>,
    /// Opt-in operator routing fee in basis points (e.g. 500 = 5.00%; 0 = free; env: `TURING_OPERATOR_FEE_BPS`).
    #[arg(long)]
    operator_fee_bps: Option<u16>,
    /// Operator payout address disclosed in response headers and billing summary (env: `TURING_OPERATOR_ADDRESS`).
    #[arg(long)]
    operator_address: Option<String>,
    /// Admin token protecting `/v1/admin/*` and `/v1/billing/summary` (env: `TURING_GATEWAY_ADMIN_TOKEN`).
    #[arg(long)]
    admin_token: Option<String>,
    /// Default dev API key seeded with $10.00 starter credits; pass empty string to disable (env: `TURING_DEFAULT_API_KEY`).
    #[arg(long)]
    default_api_key: Option<String>,
    /// Reference USD value per TRNG burned or deposited for metered billing (env: `TURING_USD_PER_TRNG`).
    #[arg(long)]
    usd_per_trng: Option<f64>,
    /// Optional webhook URL notified when an Agent Account guardrail blocks or freezes (env: `TURING_ALERT_WEBHOOK_URL`).
    #[arg(long)]
    alert_webhook_url: Option<String>,
}

fn env_string(key: &str) -> Option<String> {
    env::var(key).ok().filter(|s| !s.trim().is_empty())
}

#[tokio::main]
async fn main() {
    let args = Args::parse();
    let node_url = args
        .node_url
        .or_else(|| env_string("TURING_NODE_URL"))
        .unwrap_or_else(|| "http://127.0.0.1:8545".to_string());
    let data_dir = args
        .data_dir
        .or_else(|| env_string("TURING_GATEWAY_DATA_DIR").map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from(".turing-gateway-data"));
    let operator_fee_bps = args
        .operator_fee_bps
        .or_else(|| env::var("TURING_OPERATOR_FEE_BPS").ok()?.parse().ok())
        .unwrap_or(500);
    let operator_address = args
        .operator_address
        .or_else(|| env_string("TURING_OPERATOR_ADDRESS"))
        .unwrap_or_else(|| "trng1operator000000000000000000000000000000".to_string());
    let admin_token = args
        .admin_token
        .or_else(|| env_string("TURING_GATEWAY_ADMIN_TOKEN"))
        .unwrap_or_else(|| "dev-admin-change-me".to_string());
    let default_api_key_raw = args
        .default_api_key
        .or_else(|| env::var("TURING_DEFAULT_API_KEY").ok())
        .unwrap_or_else(|| "tg_dev_demo_key".to_string());
    let default_api_key = if default_api_key_raw.trim().is_empty() {
        None
    } else {
        Some(default_api_key_raw)
    };
    let usd_per_trng = args
        .usd_per_trng
        .or_else(|| env::var("TURING_USD_PER_TRNG").ok()?.parse().ok())
        .unwrap_or(1.0);
    let alert_webhook_url = args
        .alert_webhook_url
        .or_else(|| env_string("TURING_ALERT_WEBHOOK_URL"));

    let db_display = data_dir.join("gateway.redb").display().to_string();
    let config = GatewayConfig {
        node_url,
        operator_fee_bps,
        operator_address,
        admin_token,
        default_api_key,
        usd_per_trng,
        alert_webhook_url,
        data_dir: Some(data_dir),
    }
    .validated();

    let fee_bps = config.operator_fee_bps;
    let node = config.node_url.clone();
    let app = build_router(config);
    let addr: SocketAddr = args.listen.parse().expect("valid listen address");
    println!(
        "turing-gateway v{GATEWAY_VERSION} | dashboard=http://{addr}/dashboard | api=http://{addr}/v1 | node={node} | db={db_display} | operator_fee={fee_bps}bps | l1_protocol_tax=0bps"
    );
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .expect("bind gateway TCP listener");
    axum::serve(listener, app)
        .await
        .expect("serve gateway HTTP API");
}
