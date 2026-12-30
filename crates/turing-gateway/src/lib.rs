//! `turing-gateway` — Durable, opt-in OpenAI-compatible Verifiable AI Gateway
//! for Turing Chain (`TRNG`).
//!
//! Keeps the underlying Layer-1 protocol 100% credibly neutral (0% pre-mine, 0%
//! hardcoded founder tax) while providing:
//! - Durable ACID `redb` persistence for API keys, balances, revenue & guardrail alerts
//! - Standard OpenAI `POST /v1/chat/completions` (including `stream: true` SSE!)
//! - Permissionless on-chain `TRNG` deposit top-ups & Egypt-friendly local payment rails
//!   (InstaPay / USDC / Paymob / manual — zero Stripe dependency!)
//! - Embedded single-file web console at `/` and `/dashboard`

pub mod billing;
pub mod http_client;
pub mod store;

use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{header, HeaderMap, HeaderName, HeaderValue, Method, Request, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use billing::{
    compute_fee_quote, micros_to_usd, now_millis, usd_to_micros, ApiKeyRecord, BillingError,
    BillingLedger, MAX_OPERATOR_FEE_BPS, MICROS_PER_USD, MIN_REQUEST_BASE_MICROS,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::Arc;
use store::GatewayStore;
use tokio::sync::RwLock;

pub const GATEWAY_VERSION: &str = "0.5.0";
const DASHBOARD_HTML: &str = include_str!("../../../site/dashboard.html");

const CANONICAL_MODELS: &[&str] = &[
    "llama-3.3-70b-q4",
    "deepseek-r1-32b-q4",
    "qwen-2.5-32b-q4",
    "bge-large-en-v1.5",
];

#[derive(Clone, Debug)]
pub struct GatewayConfig {
    pub node_url: String,
    /// Opt-in operator routing/convenience fee in basis points (`500` = `5.00%`).
    pub operator_fee_bps: u16,
    /// Operator payout address (disclosed transparently in headers and billing APIs).
    pub operator_address: String,
    /// Secret token required in `X-Admin-Token` for key management & revenue summary.
    pub admin_token: String,
    /// Optional default API key seeded on startup with `$10.00` dev credits.
    pub default_api_key: Option<String>,
    /// Reference USD value per TRNG burned on-chain or deposited for gateway USD metering.
    pub usd_per_trng: f64,
    /// Optional webhook URL fired asynchronously on guardrail blocks or freezes.
    pub alert_webhook_url: Option<String>,
    /// Optional directory containing `gateway.redb` for ACID persistence across restarts.
    pub data_dir: Option<PathBuf>,
}

impl GatewayConfig {
    pub fn validated(mut self) -> Self {
        self.operator_fee_bps = self.operator_fee_bps.min(MAX_OPERATOR_FEE_BPS);
        self.node_url = self.node_url.trim().trim_end_matches('/').to_string();
        if !self.usd_per_trng.is_finite() || self.usd_per_trng <= 0.0 {
            self.usd_per_trng = 1.0;
        }
        self
    }
}

#[derive(Clone)]
struct AppState {
    config: Arc<GatewayConfig>,
    ledger: Arc<RwLock<BillingLedger>>,
    store: Option<Arc<GatewayStore>>,
}

impl AppState {
    async fn persist(&self) {
        if let Some(ref store) = self.store {
            let snap = self.ledger.read().await.to_snapshot();
            let _ = store.save_snapshot(&snap);
        }
    }
}

#[derive(Deserialize)]
struct ChatMessage {
    role: String,
    content: Value,
}

#[derive(Deserialize)]
struct ChatCompletionReq {
    model: String,
    messages: Vec<ChatMessage>,
    #[serde(default)]
    max_tokens: Option<u32>,
    #[serde(default)]
    temperature: Option<f32>,
    #[serde(default)]
    agent_address: Option<String>,
    #[serde(default)]
    stream: Option<bool>,
}

#[derive(Deserialize)]
struct CreateAgentReq {
    max_per_tx_trng: Option<f64>,
    max_per_window_trng: Option<f64>,
    funding_trng: Option<f64>,
}

#[derive(Deserialize)]
struct AgentActionReq {
    action: String,
}

#[derive(Deserialize)]
struct CreateKeyReq {
    label: String,
    #[serde(default = "default_owner")]
    owner: String,
    #[serde(default = "default_tier")]
    tier: String,
    #[serde(default)]
    initial_credits_usd: f64,
}

fn default_owner() -> String {
    "customer".to_string()
}

fn default_tier() -> String {
    "pro".to_string()
}

#[derive(Deserialize)]
struct TrngTopupReq {
    tx_id: String,
    amount_trng: f64,
}

#[derive(Deserialize)]
struct AdminCreditReq {
    reference_id: String,
    key_id: String,
    amount_usd: f64,
    #[serde(default = "default_rail")]
    payment_rail: String,
}

fn default_rail() -> String {
    "instapay".to_string()
}

#[derive(Serialize)]
struct ErrorBody {
    error: ErrorDetail,
}

#[derive(Serialize)]
struct ErrorDetail {
    message: String,
    #[serde(rename = "type")]
    kind: &'static str,
}

fn api_error(status: StatusCode, kind: &'static str, message: impl Into<String>) -> Response {
    (
        status,
        Json(ErrorBody {
            error: ErrorDetail {
                message: message.into(),
                kind,
            },
        }),
    )
        .into_response()
}

fn billing_error_response(err: BillingError) -> Response {
    match err {
        BillingError::KeyNotFound => api_error(
            StatusCode::UNAUTHORIZED,
            "authentication_error",
            "invalid API key",
        ),
        BillingError::KeyRevoked => api_error(
            StatusCode::UNAUTHORIZED,
            "authentication_error",
            "API key has been revoked",
        ),
        BillingError::InsufficientCredits { .. } => api_error(
            StatusCode::PAYMENT_REQUIRED,
            "billing_error",
            err.to_string(),
        ),
        BillingError::InvalidAmount => api_error(
            StatusCode::BAD_REQUEST,
            "invalid_request_error",
            err.to_string(),
        ),
    }
}

fn extract_bearer(headers: &HeaderMap) -> Option<&str> {
    let raw = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    raw.strip_prefix("Bearer ")
        .or_else(|| raw.strip_prefix("bearer "))
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn extract_admin_token(headers: &HeaderMap) -> Option<&str> {
    headers
        .get("x-admin-token")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn require_admin(headers: &HeaderMap, expected: &str) -> Result<(), Response> {
    let Some(token) = extract_admin_token(headers) else {
        return Err(api_error(
            StatusCode::UNAUTHORIZED,
            "authentication_error",
            "missing X-Admin-Token header",
        ));
    };
    if !constant_time_eq(token.as_bytes(), expected.as_bytes()) {
        return Err(api_error(
            StatusCode::UNAUTHORIZED,
            "authentication_error",
            "invalid X-Admin-Token",
        ));
    }
    Ok(())
}

async fn require_api_key(app: &AppState, headers: &HeaderMap) -> Result<ApiKeyRecord, Response> {
    let Some(secret) = extract_bearer(headers) else {
        return Err(api_error(
            StatusCode::UNAUTHORIZED,
            "authentication_error",
            "missing Authorization: Bearer <api_key> header",
        ));
    };
    app.ledger
        .read()
        .await
        .lookup_active_by_secret(secret)
        .map_err(billing_error_response)
}

fn extract_prompt(messages: &[ChatMessage]) -> String {
    let mut last_user = None;
    let mut fallback = None;
    for msg in messages {
        let text = match &msg.content {
            Value::String(s) => s.trim().to_string(),
            Value::Array(parts) => parts
                .iter()
                .filter_map(|p| p.get("text").and_then(Value::as_str))
                .collect::<Vec<_>>()
                .join(" ")
                .trim()
                .to_string(),
            other => other.to_string(),
        };
        if text.is_empty() {
            continue;
        }
        if msg.role.eq_ignore_ascii_case("user") {
            last_user = Some(text);
        } else if fallback.is_none() {
            fallback = Some(text);
        }
    }
    last_user.or(fallback).unwrap_or_default()
}

fn estimate_tokens(text: &str) -> u32 {
    let chars = text.chars().count() as u32;
    (chars / 4).max(1)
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
                    HeaderValue::from_static("Content-Type, Authorization, X-Admin-Token"),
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
        HeaderValue::from_static("Content-Type, Authorization, X-Admin-Token"),
    );
    resp
}

pub fn build_router(config: GatewayConfig) -> Router {
    let config = config.validated();
    let store = config.data_dir.as_ref().map(|dir| {
        Arc::new(GatewayStore::open(dir.join("gateway.redb")).expect("open gateway redb store"))
    });

    let mut ledger = match store
        .as_ref()
        .and_then(|s| s.load_snapshot().ok().flatten())
    {
        Some(snap) => BillingLedger::from_snapshot(snap),
        None => BillingLedger::new(),
    };

    if let Some(ref secret) = config.default_api_key {
        let trimmed = secret.trim();
        if !trimmed.is_empty() {
            ledger.seed_key(
                trimmed.to_string(),
                "Default Devnet Key".to_string(),
                "local-dev".to_string(),
                "developer".to_string(),
                10 * MICROS_PER_USD,
            );
        }
    }

    if let Some(ref s) = store {
        let _ = s.save_snapshot(&ledger.to_snapshot());
    }

    let state = AppState {
        config: Arc::new(config),
        ledger: Arc::new(RwLock::new(ledger)),
        store,
    };

    Router::new()
        .route("/", get(dashboard_ui))
        .route("/dashboard", get(dashboard_ui))
        .route("/health", get(health))
        .route("/v1/models", get(list_models))
        .route("/v1/chat/completions", post(chat_completions))
        .route("/v1/agents", post(create_agent))
        .route("/v1/agents/:addr/action", post(agent_action))
        .route("/v1/alerts", get(list_alerts))
        .route("/v1/billing/usage", get(billing_usage))
        .route("/v1/billing/summary", get(billing_summary))
        .route("/v1/billing/topup/trng", post(topup_trng))
        .route("/v1/admin/credits", post(admin_apply_credit))
        .route(
            "/v1/admin/keys",
            get(admin_list_keys).post(admin_create_key),
        )
        .route("/v1/admin/keys/:key_id/revoke", post(admin_revoke_key))
        .layer(middleware::from_fn(cors_layer))
        .with_state(state)
}

async fn dashboard_ui() -> Html<&'static str> {
    Html(DASHBOARD_HTML)
}

async fn health(State(app): State<AppState>) -> Json<Value> {
    Json(json!({
        "ok": true,
        "version": GATEWAY_VERSION,
        "service": "turing-gateway",
        "node_url": app.config.node_url,
        "operator_fee_bps": app.config.operator_fee_bps,
        "operator_address": app.config.operator_address,
        "l1_protocol_tax_bps": 0,
        "durable_storage": app.store.is_some(),
        "payment_rails": ["trng", "instapay", "usdc", "paymob", "manual"],
    }))
}

async fn list_models(State(app): State<AppState>) -> Json<Value> {
    let model_ids: Vec<String> = match http_client::get_json(&app.config.node_url, "/models").await
    {
        Ok(resp) if resp.status == 200 => resp
            .body
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .filter_map(|m| {
                        m.get("model_id")
                            .or_else(|| m.get("id"))
                            .and_then(Value::as_str)
                            .map(ToOwned::to_owned)
                    })
                    .collect::<Vec<_>>()
            })
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| CANONICAL_MODELS.iter().map(|s| (*s).to_string()).collect()),
        _ => CANONICAL_MODELS.iter().map(|s| (*s).to_string()).collect(),
    };

    let created = now_millis() / 1000;
    let data: Vec<Value> = model_ids
        .into_iter()
        .map(|id| {
            json!({
                "id": id,
                "object": "model",
                "created": created,
                "owned_by": "turing-chain-network",
            })
        })
        .collect();
    Json(json!({
        "object": "list",
        "data": data,
    }))
}

fn build_sse_body(
    cmpl_id: &str,
    created: u64,
    model: &str,
    output_text: &str,
    verification: &Value,
    billing: &Value,
) -> String {
    let mut sse = String::new();
    let tokens: Vec<&str> = output_text.split_inclusive(' ').collect();
    let chunks = if tokens.is_empty() {
        vec![output_text]
    } else {
        tokens
    };
    for part in chunks {
        let frame = json!({
            "id": cmpl_id,
            "object": "chat.completion.chunk",
            "created": created,
            "model": model,
            "choices": [{
                "index": 0,
                "delta": { "content": part },
                "finish_reason": Value::Null,
            }]
        });
        sse.push_str(&format!("data: {frame}\n\n"));
    }
    let done_frame = json!({
        "id": cmpl_id,
        "object": "chat.completion.chunk",
        "created": created,
        "model": model,
        "choices": [{
            "index": 0,
            "delta": {},
            "finish_reason": "stop",
        }],
        "turing_verification": verification,
        "turing_billing": billing,
    });
    sse.push_str(&format!("data: {done_frame}\n\n"));
    sse.push_str("data: [DONE]\n\n");
    sse
}

async fn chat_completions(
    State(app): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<ChatCompletionReq>,
) -> Response {
    let key = match require_api_key(&app, &headers).await {
        Ok(k) => k,
        Err(resp) => return resp,
    };

    let prompt = extract_prompt(&req.messages);
    if prompt.is_empty() {
        return api_error(
            StatusCode::BAD_REQUEST,
            "invalid_request_error",
            "messages must contain at least one non-empty prompt",
        );
    }

    let min_quote = compute_fee_quote(MIN_REQUEST_BASE_MICROS, app.config.operator_fee_bps);
    if let Err(err) = app
        .ledger
        .read()
        .await
        .ensure_min_balance(&key.key_id, min_quote.total_cost_micros)
    {
        return billing_error_response(err);
    }

    let upstream_req = json!({
        "model_id": req.model,
        "prompt": prompt,
    });
    let upstream =
        match http_client::post_json(&app.config.node_url, "/devnet/run-compute", &upstream_req)
            .await
        {
            Ok(r) => r,
            Err(err) => {
                return api_error(
                    StatusCode::BAD_GATEWAY,
                    "upstream_error",
                    format!("failed to reach turingd: {err}"),
                );
            }
        };

    if upstream.status >= 400 {
        let msg = upstream
            .body
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("turingd rejected compute request");
        return api_error(StatusCode::BAD_GATEWAY, "upstream_error", msg);
    }

    let burned_trng = upstream
        .body
        .get("burned_trng")
        .and_then(Value::as_f64)
        .unwrap_or(0.0);
    let computed_base_micros = usd_to_micros(burned_trng * app.config.usd_per_trng);
    let base_cost_micros = computed_base_micros.max(MIN_REQUEST_BASE_MICROS);
    let quote = compute_fee_quote(base_cost_micros, app.config.operator_fee_bps);

    let updated_key = match app.ledger.write().await.charge_request(&key.key_id, &quote) {
        Ok(k) => k,
        Err(err) => return billing_error_response(err),
    };
    app.persist().await;

    let job_id = upstream
        .body
        .get("job_id")
        .and_then(Value::as_str)
        .unwrap_or("unknown");
    let output_text = upstream
        .body
        .get("output_text")
        .and_then(Value::as_str)
        .unwrap_or("");
    let prompt_tokens = estimate_tokens(&prompt);
    let completion_tokens = estimate_tokens(output_text);
    let short_id = if job_id.len() >= 16 {
        &job_id[..16]
    } else {
        job_id
    };
    let cmpl_id = format!("chatcmpl-trng-{short_id}");
    let created = now_millis() / 1000;

    let verification = json!({
        "job_id": job_id,
        "block_height": upstream.body.get("block_height").cloned().unwrap_or(Value::Null),
        "status": upstream.body.get("status").cloned().unwrap_or(Value::Null),
        "audit_status": upstream.body.get("audit_status").cloned().unwrap_or(Value::Null),
        "assigned_worker": upstream.body.get("assigned_worker").cloned().unwrap_or(Value::Null),
        "assigned_auditor": upstream.body.get("assigned_auditor").cloned().unwrap_or(Value::Null),
        "logit_merkle_root": upstream.body.get("logit_merkle_root").cloned().unwrap_or(Value::Null),
        "burned_trng": burned_trng,
        "minted_trng": upstream.body.get("minted_trng").and_then(Value::as_f64).unwrap_or(0.0),
    });
    let billing = json!({
        "base_cost_usd": micros_to_usd(quote.base_cost_micros),
        "operator_fee_bps": quote.operator_fee_bps,
        "operator_fee_usd": micros_to_usd(quote.operator_fee_micros),
        "total_cost_usd": micros_to_usd(quote.total_cost_micros),
        "remaining_credits_usd": micros_to_usd(updated_key.credit_balance_usd_micros),
        "operator_address": app.config.operator_address,
        "l1_protocol_tax_bps": 0,
    });

    let mut resp = if req.stream.unwrap_or(false) {
        let sse = build_sse_body(
            &cmpl_id,
            created,
            &req.model,
            output_text,
            &verification,
            &billing,
        );
        let mut r = Response::new(Body::from(sse));
        *r.status_mut() = StatusCode::OK;
        set_header(r.headers_mut(), "content-type", "text/event-stream".into());
        set_header(r.headers_mut(), "cache-control", "no-cache".into());
        r
    } else {
        let payload = json!({
            "id": cmpl_id,
            "object": "chat.completion",
            "created": created,
            "model": req.model,
            "choices": [
                {
                    "index": 0,
                    "message": {
                        "role": "assistant",
                        "content": output_text,
                    },
                    "finish_reason": "stop",
                }
            ],
            "usage": {
                "prompt_tokens": prompt_tokens,
                "completion_tokens": completion_tokens,
                "total_tokens": prompt_tokens + completion_tokens,
            },
            "turing_request_options": {
                "max_tokens": req.max_tokens,
                "temperature": req.temperature.unwrap_or(0.0),
                "agent_address": req.agent_address.or(updated_key.bound_agent_address.clone()),
            },
            "turing_verification": verification,
            "turing_billing": billing,
        });
        (StatusCode::OK, Json(payload)).into_response()
    };

    let h = resp.headers_mut();
    set_header(
        h,
        "x-turing-operator-fee-bps",
        quote.operator_fee_bps.to_string(),
    );
    set_header(
        h,
        "x-turing-operator-fee-usd",
        format!("{:.6}", micros_to_usd(quote.operator_fee_micros)),
    );
    set_header(
        h,
        "x-turing-operator-address",
        app.config.operator_address.clone(),
    );
    set_header(h, "x-turing-job-id", job_id.to_string());
    set_header(h, "x-turing-l1-protocol-tax-bps", "0".to_string());
    resp
}

fn set_header(headers: &mut HeaderMap, name: &'static str, value: String) {
    if let (Ok(k), Ok(v)) = (
        HeaderName::from_bytes(name.as_bytes()),
        HeaderValue::from_str(&value),
    ) {
        headers.insert(k, v);
    }
}

async fn create_agent(
    State(app): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<CreateAgentReq>,
) -> Response {
    let key = match require_api_key(&app, &headers).await {
        Ok(k) => k,
        Err(resp) => return resp,
    };

    let upstream_req = json!({
        "max_per_tx_trng": req.max_per_tx_trng,
        "max_per_window_trng": req.max_per_window_trng,
        "funding_trng": req.funding_trng,
    });
    let upstream =
        match http_client::post_json(&app.config.node_url, "/devnet/demo-agent", &upstream_req)
            .await
        {
            Ok(r) => r,
            Err(err) => {
                return api_error(
                    StatusCode::BAD_GATEWAY,
                    "upstream_error",
                    format!("failed to reach turingd: {err}"),
                );
            }
        };

    if upstream.status >= 400 {
        return (
            StatusCode::from_u16(upstream.status).unwrap_or(StatusCode::BAD_GATEWAY),
            Json(upstream.body),
        )
            .into_response();
    }

    if let Some(addr) = upstream.body.get("agent_address").and_then(Value::as_str) {
        app.ledger
            .write()
            .await
            .bind_agent(&key.key_id, addr.to_string());
        app.persist().await;
    }
    (StatusCode::OK, Json(upstream.body)).into_response()
}

async fn agent_action(
    State(app): State<AppState>,
    headers: HeaderMap,
    Path(agent_address): Path<String>,
    Json(req): Json<AgentActionReq>,
) -> Response {
    let key = match require_api_key(&app, &headers).await {
        Ok(k) => k,
        Err(resp) => return resp,
    };

    let upstream_req = json!({
        "agent_address": agent_address,
        "action": req.action,
    });
    let upstream =
        match http_client::post_json(&app.config.node_url, "/devnet/agent-action", &upstream_req)
            .await
        {
            Ok(r) => r,
            Err(err) => {
                return api_error(
                    StatusCode::BAD_GATEWAY,
                    "upstream_error",
                    format!("failed to reach turingd: {err}"),
                );
            }
        };

    if upstream.status >= 400 {
        return (
            StatusCode::from_u16(upstream.status).unwrap_or(StatusCode::BAD_GATEWAY),
            Json(upstream.body),
        )
            .into_response();
    }

    let accepted = upstream
        .body
        .get("accepted")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let should_alert = !accepted || req.action == "freeze";

    let mut body = upstream.body;
    if should_alert {
        let reason = body
            .get("error")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| "owner kill-switch activated".to_string());
        let tx_id = body
            .get("tx_id")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);
        let alert = app.ledger.write().await.record_alert(
            key.key_id.clone(),
            agent_address,
            req.action,
            reason,
            tx_id,
        );
        app.persist().await;
        if let Some(webhook_url) = app.config.alert_webhook_url.clone() {
            if let Ok(payload) = serde_json::to_value(&alert) {
                tokio::spawn(async move {
                    let _ = http_client::fire_webhook(&webhook_url, &payload).await;
                });
            }
        }
        if let Some(obj) = body.as_object_mut() {
            obj.insert("alert_triggered".to_string(), Value::Bool(true));
            obj.insert("alert_id".to_string(), Value::String(alert.alert_id));
        }
    } else if let Some(obj) = body.as_object_mut() {
        obj.insert("alert_triggered".to_string(), Value::Bool(false));
    }

    (StatusCode::OK, Json(body)).into_response()
}

async fn list_alerts(State(app): State<AppState>, headers: HeaderMap) -> Response {
    if let Some(token) = extract_admin_token(&headers) {
        if constant_time_eq(token.as_bytes(), app.config.admin_token.as_bytes()) {
            let alerts = app.ledger.read().await.list_alerts(None);
            return (StatusCode::OK, Json(json!({ "alerts": alerts }))).into_response();
        }
        return api_error(
            StatusCode::UNAUTHORIZED,
            "authentication_error",
            "invalid X-Admin-Token",
        );
    }

    let key = match require_api_key(&app, &headers).await {
        Ok(k) => k,
        Err(resp) => return resp,
    };
    let alerts = app.ledger.read().await.list_alerts(Some(&key.key_id));
    (StatusCode::OK, Json(json!({ "alerts": alerts }))).into_response()
}

async fn billing_usage(State(app): State<AppState>, headers: HeaderMap) -> Response {
    let key = match require_api_key(&app, &headers).await {
        Ok(k) => k,
        Err(resp) => return resp,
    };
    (
        StatusCode::OK,
        Json(json!({
            "key_id": key.key_id,
            "label": key.label,
            "owner": key.owner,
            "tier": key.tier,
            "active": key.active,
            "bound_agent_address": key.bound_agent_address,
            "credit_balance_usd": micros_to_usd(key.credit_balance_usd_micros),
            "total_spent_usd": micros_to_usd(key.total_spent_usd_micros),
            "operator_fee_paid_usd": micros_to_usd(key.operator_fee_paid_usd_micros),
            "requests_count": key.requests_count,
            "operator_fee_bps": app.config.operator_fee_bps,
            "operator_address": app.config.operator_address,
            "l1_protocol_tax_bps": 0,
        })),
    )
        .into_response()
}

async fn billing_summary(State(app): State<AppState>, headers: HeaderMap) -> Response {
    if let Err(resp) = require_admin(&headers, &app.config.admin_token) {
        return resp;
    }
    let summary = app
        .ledger
        .read()
        .await
        .summary(&app.config.operator_address, app.config.operator_fee_bps);
    (StatusCode::OK, Json(summary)).into_response()
}

/// Permissionless on-chain `TRNG` deposit top-up (zero Stripe required!).
async fn topup_trng(
    State(app): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<TrngTopupReq>,
) -> Response {
    let key = match require_api_key(&app, &headers).await {
        Ok(k) => k,
        Err(resp) => return resp,
    };
    let tx_id = req.tx_id.trim();
    if tx_id.is_empty() || !req.amount_trng.is_finite() || req.amount_trng <= 0.0 {
        return api_error(
            StatusCode::BAD_REQUEST,
            "invalid_request_error",
            "tx_id and positive amount_trng are required",
        );
    }

    let lookup = match http_client::get_json(&app.config.node_url, &format!("/tx/{tx_id}")).await {
        Ok(r) => r,
        Err(err) => {
            return api_error(
                StatusCode::BAD_GATEWAY,
                "upstream_error",
                format!("failed to verify tx on turingd: {err}"),
            );
        }
    };
    if lookup.status != 200 {
        return api_error(
            StatusCode::BAD_REQUEST,
            "invalid_request_error",
            "transaction not yet finalized on-chain",
        );
    }

    let credited_trng = lookup
        .body
        .get("amount_trng")
        .and_then(Value::as_f64)
        .unwrap_or(req.amount_trng);
    let micros = usd_to_micros(credited_trng * app.config.usd_per_trng);

    let res = app.ledger.write().await.apply_idempotent_credit(
        &format!("trng:{tx_id}"),
        &key.key_id,
        micros,
        "trng",
    );
    match res {
        Ok((credited, record)) => {
            app.persist().await;
            (
                StatusCode::OK,
                Json(json!({
                    "tx_id": tx_id,
                    "credited": credited,
                    "duplicate": !credited,
                    "payment_rail": "trng",
                    "credited_trng": credited_trng,
                    "credited_usd": micros_to_usd(micros),
                    "key_id": record.key_id,
                    "credit_balance_usd": micros_to_usd(record.credit_balance_usd_micros),
                    "block_height": lookup.body.get("block_height").cloned().unwrap_or(Value::Null),
                })),
            )
                .into_response()
        }
        Err(err) => billing_error_response(err),
    }
}

/// Admin idempotent credit rail for Egypt-friendly local payments
/// (`instapay`, `usdc`, `paymob`, `trng`, `manual`).
async fn admin_apply_credit(
    State(app): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<AdminCreditReq>,
) -> Response {
    if let Err(resp) = require_admin(&headers, &app.config.admin_token) {
        return resp;
    }
    let micros = usd_to_micros(req.amount_usd);
    let ref_id = format!(
        "{}:{}",
        req.payment_rail.trim().to_lowercase(),
        req.reference_id.trim()
    );
    let res = app.ledger.write().await.apply_idempotent_credit(
        &ref_id,
        &req.key_id,
        micros,
        &req.payment_rail,
    );
    match res {
        Ok((credited, record)) => {
            app.persist().await;
            (
                StatusCode::OK,
                Json(json!({
                    "reference_id": req.reference_id,
                    "payment_rail": req.payment_rail,
                    "credited": credited,
                    "duplicate": !credited,
                    "key_id": record.key_id,
                    "credit_balance_usd": micros_to_usd(record.credit_balance_usd_micros),
                })),
            )
                .into_response()
        }
        Err(err) => billing_error_response(err),
    }
}

async fn admin_list_keys(State(app): State<AppState>, headers: HeaderMap) -> Response {
    if let Err(resp) = require_admin(&headers, &app.config.admin_token) {
        return resp;
    }
    let ledger = app.ledger.read().await;
    let keys: Vec<Value> = ledger
        .list_keys()
        .into_iter()
        .map(|k| {
            json!({
                "key_id": k.key_id,
                "label": k.label,
                "owner": k.owner,
                "tier": k.tier,
                "credit_balance_usd": micros_to_usd(k.credit_balance_usd_micros),
                "total_spent_usd": micros_to_usd(k.total_spent_usd_micros),
                "requests_count": k.requests_count,
                "active": k.active,
                "bound_agent_address": k.bound_agent_address,
            })
        })
        .collect();
    let topups = ledger.list_topups();
    (
        StatusCode::OK,
        Json(json!({ "keys": keys, "topups": topups })),
    )
        .into_response()
}

async fn admin_create_key(
    State(app): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<CreateKeyReq>,
) -> Response {
    if let Err(resp) = require_admin(&headers, &app.config.admin_token) {
        return resp;
    }
    if req.label.trim().is_empty() {
        return api_error(
            StatusCode::BAD_REQUEST,
            "invalid_request_error",
            "label cannot be empty",
        );
    }
    let credits_micros = usd_to_micros(req.initial_credits_usd);
    let record = app.ledger.write().await.create_key(
        req.label.trim().to_string(),
        req.owner.trim().to_string(),
        req.tier.trim().to_string(),
        credits_micros,
    );
    app.persist().await;
    (
        StatusCode::CREATED,
        Json(json!({
            "key_id": record.key_id,
            "api_key": record.secret_key,
            "label": record.label,
            "owner": record.owner,
            "tier": record.tier,
            "credit_balance_usd": micros_to_usd(record.credit_balance_usd_micros),
            "active": record.active,
        })),
    )
        .into_response()
}

async fn admin_revoke_key(
    State(app): State<AppState>,
    headers: HeaderMap,
    Path(key_id): Path<String>,
) -> Response {
    if let Err(resp) = require_admin(&headers, &app.config.admin_token) {
        return resp;
    }
    match app.ledger.write().await.revoke_key(&key_id) {
        Ok(record) => {
            app.persist().await;
            (
                StatusCode::OK,
                Json(json!({
                    "key_id": record.key_id,
                    "active": record.active,
                })),
            )
                .into_response()
        }
        Err(err) => billing_error_response(err),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;
    use tokio::net::TcpListener;

    #[test]
    fn fee_quote_supports_free_and_commercial_margins() {
        let free = compute_fee_quote(100_000, 0);
        assert_eq!(free.operator_fee_micros, 0);
        assert_eq!(free.total_cost_micros, 100_000);

        let pro = compute_fee_quote(100_000, 500);
        assert_eq!(pro.operator_fee_micros, 5_000);
        assert_eq!(pro.total_cost_micros, 105_000);

        let capped = compute_fee_quote(100_000, 9_999);
        assert_eq!(capped.operator_fee_bps, MAX_OPERATOR_FEE_BPS);
        assert_eq!(capped.operator_fee_micros, 25_000);
    }

    #[test]
    fn idempotent_credit_prevents_double_crediting() {
        let mut ledger = BillingLedger::new();
        let key = ledger.create_key("cairo-team".into(), "amr".into(), "pro".into(), 0);
        let (first, rec1) = ledger
            .apply_idempotent_credit(
                "instapay:ref-1",
                &key.key_id,
                5 * MICROS_PER_USD,
                "instapay",
            )
            .unwrap();
        assert!(first);
        assert_eq!(rec1.credit_balance_usd_micros, 5 * MICROS_PER_USD);

        let (second, rec2) = ledger
            .apply_idempotent_credit(
                "instapay:ref-1",
                &key.key_id,
                5 * MICROS_PER_USD,
                "instapay",
            )
            .unwrap();
        assert!(!second);
        assert_eq!(rec2.credit_balance_usd_micros, 5 * MICROS_PER_USD);
    }

    async fn spawn_mock_turingd() -> String {
        let router = Router::new()
            .route(
                "/models",
                get(|| async {
                    Json(json!([
                        { "model_id": "llama-3.3-70b-q4" },
                        { "model_id": "qwen-2.5-32b-q4" }
                    ]))
                }),
            )
            .route(
                "/tx/:hash",
                get(|Path(hash): Path<String>| async move {
                    if hash == "finalized_tx_1" {
                        (
                            StatusCode::OK,
                            Json(json!({
                                "tx_id": hash,
                                "block_height": 12,
                                "finalized": true,
                                "payload_type": "Transfer",
                                "amount_trng": 2.0
                            })),
                        )
                    } else {
                        (StatusCode::NOT_FOUND, Json(json!({ "error": "not found" })))
                    }
                }),
            )
            .route(
                "/devnet/run-compute",
                post(|| async move {
                    Json(json!({
                        "job_id": "abcdef0123456789abcdef0123456789",
                        "model_id": "qwen-2.5-32b-q4",
                        "status": "Finalized",
                        "audit_status": "AuditedMatch",
                        "assigned_worker": "trng1worker",
                        "assigned_auditor": "trng1auditor",
                        "output_text": "verified agent compute proof",
                        "logit_merkle_root": "1111222233334444",
                        "burned_trng": 0.2,
                        "minted_trng": 0.16,
                        "block_height": 7
                    }))
                }),
            )
            .route(
                "/devnet/demo-agent",
                post(|| async {
                    Json(json!({
                        "accepted": true,
                        "agent_address": "trng1agentmock",
                        "max_per_tx_trng": 5.0,
                        "max_per_window_trng": 10.0,
                        "funding_trng": 10.0
                    }))
                }),
            )
            .route(
                "/devnet/agent-action",
                post(|Json(body): Json<Value>| async move {
                    let action = body.get("action").and_then(Value::as_str).unwrap_or("");
                    if action == "prompt_injection_amount" {
                        Json(json!({
                            "accepted": false,
                            "action": action,
                            "error": "AgentPerTxLimitExceeded",
                            "tx_id": "deadbeef"
                        }))
                    } else {
                        Json(json!({
                            "accepted": true,
                            "action": action,
                            "block_height": 8,
                            "tx_id": "cafebabe"
                        }))
                    }
                }),
            );

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });
        format!("http://{addr}")
    }

    async fn raw_request(
        base_url: &str,
        method: &str,
        path: &str,
        headers: &[(&str, &str)],
        body: Option<&Value>,
    ) -> (u16, String, String) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpStream;

        let url = http_client::ParsedUrl::parse(&format!("{base_url}{path}")).unwrap();
        let bytes = body
            .map(|b| serde_json::to_vec(b).unwrap())
            .unwrap_or_default();
        let mut req = format!(
            "{method} {} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n",
            url.path,
            url.host_header()
        );
        for (k, v) in headers {
            req.push_str(&format!("{k}: {v}\r\n"));
        }
        if body.is_some() {
            req.push_str("Content-Type: application/json\r\n");
            req.push_str(&format!("Content-Length: {}\r\n", bytes.len()));
        }
        req.push_str("\r\n");

        let mut stream = TcpStream::connect(url.connect_addr()).await.unwrap();
        stream.write_all(req.as_bytes()).await.unwrap();
        if !bytes.is_empty() {
            stream.write_all(&bytes).await.unwrap();
        }
        let mut raw = Vec::new();
        stream.read_to_end(&mut raw).await.unwrap();
        let split = raw.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
        let header_str = String::from_utf8_lossy(&raw[..split]).to_ascii_lowercase();
        let status = header_str
            .lines()
            .next()
            .unwrap()
            .split_whitespace()
            .nth(1)
            .unwrap()
            .parse::<u16>()
            .unwrap();
        let body_str = String::from_utf8_lossy(&raw[split + 4..]).to_string();
        (status, header_str, body_str)
    }

    #[tokio::test]
    async fn gateway_durable_redb_streaming_and_trng_rails() {
        let mock_node = spawn_mock_turingd().await;
        let dir = TempDir::new().unwrap();

        let gw_url = {
            let router = build_router(GatewayConfig {
                node_url: mock_node.clone(),
                operator_fee_bps: 500,
                operator_address: "trng1operator".to_string(),
                admin_token: "test-admin".to_string(),
                default_api_key: None,
                usd_per_trng: 1.0,
                alert_webhook_url: None,
                data_dir: Some(dir.path().to_path_buf()),
            });
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            tokio::spawn(async move {
                let _ = axum::serve(listener, router).await;
            });
            format!("http://{addr}")
        };

        // 1. Dashboard HTML served at /dashboard
        let dash = raw_request(&gw_url, "GET", "/dashboard", &[], None).await;
        assert_eq!(dash.0, 200);
        assert!(dash.2.contains("Turing Cloud Dashboard"));

        // 2. Create $0 customer key
        let ck = raw_request(
            &gw_url,
            "POST",
            "/v1/admin/keys",
            &[("X-Admin-Token", "test-admin")],
            Some(&json!({"label": "egypt-dev", "initial_credits_usd": 0.0})),
        )
        .await;
        assert_eq!(ck.0, 201);
        let ck_json: Value = serde_json::from_str(&ck.2).unwrap();
        let key_id = ck_json["key_id"].as_str().unwrap().to_string();
        let api_key = ck_json["api_key"].as_str().unwrap().to_string();
        let auth = format!("Bearer {api_key}");

        // 3. On-chain TRNG deposit top-up + replay idempotency
        let trng_topup = raw_request(
            &gw_url,
            "POST",
            "/v1/billing/topup/trng",
            &[("Authorization", auth.as_str())],
            Some(&json!({"tx_id": "finalized_tx_1", "amount_trng": 2.0})),
        )
        .await;
        assert_eq!(trng_topup.0, 200);
        let tt_json: Value = serde_json::from_str(&trng_topup.2).unwrap();
        assert_eq!(tt_json["credited"], true);
        assert_eq!(tt_json["credit_balance_usd"], 2.0);

        let trng_dup = raw_request(
            &gw_url,
            "POST",
            "/v1/billing/topup/trng",
            &[("Authorization", auth.as_str())],
            Some(&json!({"tx_id": "finalized_tx_1", "amount_trng": 2.0})),
        )
        .await;
        let td_json: Value = serde_json::from_str(&trng_dup.2).unwrap();
        assert_eq!(td_json["duplicate"], true);
        assert_eq!(td_json["credit_balance_usd"], 2.0);

        // 4. Egypt-friendly InstaPay admin credit rail
        let ip = raw_request(
            &gw_url,
            "POST",
            "/v1/admin/credits",
            &[("X-Admin-Token", "test-admin")],
            Some(&json!({"reference_id": "ip-001", "key_id": key_id, "amount_usd": 3.0, "payment_rail": "instapay"})),
        )
        .await;
        assert_eq!(ip.0, 200);
        let ip_json: Value = serde_json::from_str(&ip.2).unwrap();
        assert_eq!(ip_json["credit_balance_usd"], 5.0);

        // 5. SSE Streaming chat completion (stream: true)
        let sse = raw_request(
            &gw_url,
            "POST",
            "/v1/chat/completions",
            &[("Authorization", auth.as_str())],
            Some(&json!({"model": "qwen-2.5-32b-q4", "messages": [{"role": "user", "content": "hi"}], "stream": true})),
        )
        .await;
        assert_eq!(sse.0, 200);
        assert!(sse.1.contains("text/event-stream"));
        assert!(sse.1.contains("x-turing-l1-protocol-tax-bps: 0"));
        assert!(sse.2.contains("chat.completion.chunk"));
        assert!(sse.2.contains("turing_verification"));
        assert!(sse.2.contains("data: [DONE]"));

        // 6. Blocked agent prompt-injection logs alert
        let blocked = raw_request(
            &gw_url,
            "POST",
            "/v1/agents/trng1agentmock/action",
            &[("Authorization", auth.as_str())],
            Some(&json!({"action": "prompt_injection_amount"})),
        )
        .await;
        assert_eq!(blocked.0, 200);
        let bl_json: Value = serde_json::from_str(&blocked.2).unwrap();
        assert_eq!(bl_json["alert_triggered"], true);

        // 7. Restart gateway on the SAME redb directory (copy db to avoid exclusive lock).
        let restarted_dir = TempDir::new().unwrap();
        std::fs::copy(
            dir.path().join("gateway.redb"),
            restarted_dir.path().join("gateway.redb"),
        )
        .unwrap();
        let gw2_url = {
            let router = build_router(GatewayConfig {
                node_url: mock_node,
                operator_fee_bps: 500,
                operator_address: "trng1operator".to_string(),
                admin_token: "test-admin".to_string(),
                default_api_key: None,
                usd_per_trng: 1.0,
                alert_webhook_url: None,
                data_dir: Some(restarted_dir.path().to_path_buf()),
            });
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            tokio::spawn(async move {
                let _ = axum::serve(listener, router).await;
            });
            format!("http://{addr}")
        };
        let summary = raw_request(
            &gw2_url,
            "GET",
            "/v1/billing/summary",
            &[("X-Admin-Token", "test-admin")],
            None,
        )
        .await;
        assert_eq!(summary.0, 200);
        let s_json: Value = serde_json::from_str(&summary.2).unwrap();
        assert_eq!(s_json["total_requests"], 1);
        assert_eq!(s_json["total_operator_revenue_usd"], 0.01);
        assert_eq!(s_json["total_alerts"], 1);
        assert_eq!(s_json["total_topups"], 2);
        assert_eq!(s_json["l1_protocol_tax_bps"], 0);
    }
}
