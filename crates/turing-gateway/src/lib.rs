//! `turing-gateway` — Opt-in OpenAI-compatible Verifiable AI Gateway & Billing Layer
//! for Turing Chain (`TRNG`).
//!
//! Keeps the underlying Layer-1 protocol 100% credibly neutral (0% pre-mine, 0%
//! hardcoded founder tax) while giving operators a transparent commercial routing
//! margin, API key management, Stripe-ready credit top-ups, and real-time Native
//! Agent Account guardrail alerts.

pub mod billing;
pub mod http_client;

use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{header, HeaderMap, HeaderName, HeaderValue, Method, Request, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use billing::{
    compute_fee_quote, micros_to_usd, now_millis, usd_to_micros, ApiKeyRecord, BillingError,
    BillingLedger, MAX_OPERATOR_FEE_BPS, MICROS_PER_USD, MIN_REQUEST_BASE_MICROS,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::sync::Arc;
use tokio::sync::RwLock;

pub const GATEWAY_VERSION: &str = "0.4.0";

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
    /// Reference USD value per TRNG burned on-chain for gateway USD metering.
    pub usd_per_trng: f64,
    /// Optional webhook URL fired asynchronously on guardrail blocks or freezes.
    pub alert_webhook_url: Option<String>,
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
struct StripeWebhookReq {
    event_id: String,
    event_type: String,
    key_id: String,
    amount_cents: u64,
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
    let mut ledger = BillingLedger::new();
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

    let state = AppState {
        config: Arc::new(config),
        ledger: Arc::new(RwLock::new(ledger)),
    };

    Router::new()
        .route("/health", get(health))
        .route("/v1/models", get(list_models))
        .route("/v1/chat/completions", post(chat_completions))
        .route("/v1/agents", post(create_agent))
        .route("/v1/agents/:addr/action", post(agent_action))
        .route("/v1/alerts", get(list_alerts))
        .route("/v1/billing/usage", get(billing_usage))
        .route("/v1/billing/summary", get(billing_summary))
        .route("/v1/billing/webhook/stripe", post(stripe_webhook))
        .route("/v1/admin/keys", post(admin_create_key))
        .route("/v1/admin/keys/:key_id/revoke", post(admin_revoke_key))
        .layer(middleware::from_fn(cors_layer))
        .with_state(state)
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

    let payload = json!({
        "id": format!("chatcmpl-trng-{short_id}"),
        "object": "chat.completion",
        "created": now_millis() / 1000,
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
        "turing_verification": {
            "job_id": job_id,
            "block_height": upstream.body.get("block_height").cloned().unwrap_or(Value::Null),
            "status": upstream.body.get("status").cloned().unwrap_or(Value::Null),
            "audit_status": upstream.body.get("audit_status").cloned().unwrap_or(Value::Null),
            "assigned_worker": upstream.body.get("assigned_worker").cloned().unwrap_or(Value::Null),
            "assigned_auditor": upstream.body.get("assigned_auditor").cloned().unwrap_or(Value::Null),
            "logit_merkle_root": upstream.body.get("logit_merkle_root").cloned().unwrap_or(Value::Null),
            "burned_trng": burned_trng,
            "minted_trng": upstream.body.get("minted_trng").and_then(Value::as_f64).unwrap_or(0.0),
        },
        "turing_billing": {
            "base_cost_usd": micros_to_usd(quote.base_cost_micros),
            "operator_fee_bps": quote.operator_fee_bps,
            "operator_fee_usd": micros_to_usd(quote.operator_fee_micros),
            "total_cost_usd": micros_to_usd(quote.total_cost_micros),
            "remaining_credits_usd": micros_to_usd(updated_key.credit_balance_usd_micros),
            "operator_address": app.config.operator_address,
            "l1_protocol_tax_bps": 0,
        },
    });

    let mut resp = (StatusCode::OK, Json(payload)).into_response();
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
        Ok(record) => (
            StatusCode::OK,
            Json(json!({
                "key_id": record.key_id,
                "active": record.active,
            })),
        )
            .into_response(),
        Err(err) => billing_error_response(err),
    }
}

async fn stripe_webhook(
    State(app): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<StripeWebhookReq>,
) -> Response {
    if let Err(resp) = require_admin(&headers, &app.config.admin_token) {
        return resp;
    }
    if req.event_type != "checkout.session.completed" && req.event_type != "invoice.paid" {
        return (
            StatusCode::OK,
            Json(json!({
                "ignored": true,
                "event_id": req.event_id,
                "event_type": req.event_type,
            })),
        )
            .into_response();
    }
    match app
        .ledger
        .write()
        .await
        .apply_stripe_topup(&req.event_id, &req.key_id, req.amount_cents)
    {
        Ok((credited, record)) => (
            StatusCode::OK,
            Json(json!({
                "event_id": req.event_id,
                "credited": credited,
                "duplicate": !credited,
                "key_id": record.key_id,
                "credit_balance_usd": micros_to_usd(record.credit_balance_usd_micros),
            })),
        )
            .into_response(),
        Err(err) => billing_error_response(err),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;

    #[test]
    fn fee_quote_supports_free_and_commercial_margins() {
        let free = compute_fee_quote(100_000, 0);
        assert_eq!(free.operator_fee_micros, 0);
        assert_eq!(free.total_cost_micros, 100_000);

        let pro = compute_fee_quote(100_000, 500);
        assert_eq!(pro.operator_fee_micros, 5_000);
        assert_eq!(pro.total_cost_micros, 105_000);

        // Sanity cap clamps above 25% (2500 bps)
        let capped = compute_fee_quote(100_000, 9_999);
        assert_eq!(capped.operator_fee_bps, MAX_OPERATOR_FEE_BPS);
        assert_eq!(capped.operator_fee_micros, 25_000);
    }

    #[test]
    fn stripe_topup_is_idempotent() {
        let mut ledger = BillingLedger::new();
        let key = ledger.create_key("acme".into(), "alice".into(), "pro".into(), 0);
        let (first, rec1) = ledger
            .apply_stripe_topup("evt_123", &key.key_id, 500)
            .unwrap();
        assert!(first);
        assert_eq!(rec1.credit_balance_usd_micros, 5 * MICROS_PER_USD);

        let (second, rec2) = ledger
            .apply_stripe_topup("evt_123", &key.key_id, 500)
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
                "/devnet/run-compute",
                post(|Json(body): Json<Value>| async move {
                    let _ = body;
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
                        "funding_trng": 25.0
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

    #[tokio::test]
    async fn gateway_end_to_end_billing_guardrails_and_openai_schema() {
        let mock_node = spawn_mock_turingd().await;
        let gw_router = build_router(GatewayConfig {
            node_url: mock_node,
            operator_fee_bps: 500,
            operator_address: "trng1operator".to_string(),
            admin_token: "test-admin".to_string(),
            default_api_key: None,
            usd_per_trng: 1.0,
            alert_webhook_url: None,
        });
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let gw_addr = listener.local_addr().unwrap();
        let gw_url = format!("http://{gw_addr}");
        tokio::spawn(async move {
            let _ = axum::serve(listener, gw_router).await;
        });

        // 1. /health reports 0 bps L1 protocol tax and 500 bps opt-in operator fee.
        let health = http_client::get_json(&gw_url, "/health").await.unwrap();
        assert_eq!(health.status, 200);
        assert_eq!(health.body["l1_protocol_tax_bps"], 0);
        assert_eq!(health.body["operator_fee_bps"], 500);

        // 2. /v1/models returns OpenAI list format from upstream node.
        let models = http_client::get_json(&gw_url, "/v1/models").await.unwrap();
        assert_eq!(models.status, 200);
        assert_eq!(models.body["object"], "list");
        assert_eq!(models.body["data"][0]["id"], "llama-3.3-70b-q4");

        // 3. Unauthorized chat completion fails with 401.
        let unauth = http_client::post_json(
            &gw_url,
            "/v1/chat/completions",
            &json!({"model": "qwen-2.5-32b-q4", "messages": [{"role": "user", "content": "hi"}]}),
        )
        .await
        .unwrap();
        assert_eq!(unauth.status, 401);

        // 4. Create a $0.00 customer key via admin endpoint, confirm 402 before top-up.
        let create_key_resp = raw_request(
            &gw_url,
            "POST",
            "/v1/admin/keys",
            &[("X-Admin-Token", "test-admin")],
            Some(&json!({"label": "team-a", "initial_credits_usd": 0.0})),
        )
        .await;
        assert_eq!(create_key_resp.0, 201);
        let key_id = create_key_resp.2["key_id"].as_str().unwrap().to_string();
        let api_key = create_key_resp.2["api_key"].as_str().unwrap().to_string();
        let auth_header = format!("Bearer {api_key}");

        let no_credits = raw_request(
            &gw_url,
            "POST",
            "/v1/chat/completions",
            &[("Authorization", auth_header.as_str())],
            Some(&json!({"model": "qwen-2.5-32b-q4", "messages": [{"role": "user", "content": "hello"}]})),
        )
        .await;
        assert_eq!(no_credits.0, 402);

        // 5. Stripe top-up credits $1.00; duplicate replay is a no-op.
        let topup = raw_request(
            &gw_url,
            "POST",
            "/v1/billing/webhook/stripe",
            &[("X-Admin-Token", "test-admin")],
            Some(&json!({
                "event_id": "evt_smoke_1",
                "event_type": "checkout.session.completed",
                "key_id": key_id,
                "amount_cents": 100
            })),
        )
        .await;
        assert_eq!(topup.0, 200);
        assert_eq!(topup.2["credited"], true);

        let replay = raw_request(
            &gw_url,
            "POST",
            "/v1/billing/webhook/stripe",
            &[("X-Admin-Token", "test-admin")],
            Some(&json!({
                "event_id": "evt_smoke_1",
                "event_type": "checkout.session.completed",
                "key_id": key_id,
                "amount_cents": 100
            })),
        )
        .await;
        assert_eq!(replay.0, 200);
        assert_eq!(replay.2["duplicate"], true);
        assert_eq!(replay.2["credit_balance_usd"], 1.0);

        // 6. Verifiable chat completion returns OpenAI JSON + verification + fee headers.
        let chat = raw_request(
            &gw_url,
            "POST",
            "/v1/chat/completions",
            &[("Authorization", auth_header.as_str())],
            Some(&json!({"model": "qwen-2.5-32b-q4", "messages": [{"role": "user", "content": "prove it"}]})),
        )
        .await;
        assert_eq!(chat.0, 200);
        assert!(chat.1.contains("x-turing-operator-fee-bps: 500"));
        assert!(chat.1.contains("x-turing-l1-protocol-tax-bps: 0"));
        assert_eq!(chat.2["object"], "chat.completion");
        assert_eq!(
            chat.2["choices"][0]["message"]["content"],
            "verified agent compute proof"
        );
        assert_eq!(
            chat.2["turing_verification"]["audit_status"],
            "AuditedMatch"
        );
        assert_eq!(chat.2["turing_billing"]["base_cost_usd"], 0.2);
        assert_eq!(chat.2["turing_billing"]["operator_fee_usd"], 0.01);
        assert_eq!(chat.2["turing_billing"]["total_cost_usd"], 0.21);

        // 7. Create agent & trigger blocked prompt-injection -> creates GuardrailAlert.
        let agent = raw_request(
            &gw_url,
            "POST",
            "/v1/agents",
            &[("Authorization", auth_header.as_str())],
            Some(&json!({"max_per_tx_trng": 5.0})),
        )
        .await;
        assert_eq!(agent.0, 200);
        let agent_addr = agent.2["agent_address"].as_str().unwrap();

        let blocked = raw_request(
            &gw_url,
            "POST",
            &format!("/v1/agents/{agent_addr}/action"),
            &[("Authorization", auth_header.as_str())],
            Some(&json!({"action": "prompt_injection_amount"})),
        )
        .await;
        assert_eq!(blocked.0, 200);
        assert_eq!(blocked.2["accepted"], false);
        assert_eq!(blocked.2["alert_triggered"], true);

        let alerts = raw_request(
            &gw_url,
            "GET",
            "/v1/alerts",
            &[("Authorization", auth_header.as_str())],
            None,
        )
        .await;
        assert_eq!(alerts.0, 200);
        assert_eq!(alerts.2["alerts"].as_array().unwrap().len(), 1);

        // 8. Admin revenue summary accurately tracks 5% operator margin and 0% L1 tax.
        let summary = raw_request(
            &gw_url,
            "GET",
            "/v1/billing/summary",
            &[("X-Admin-Token", "test-admin")],
            None,
        )
        .await;
        assert_eq!(summary.0, 200);
        assert_eq!(summary.2["l1_protocol_tax_bps"], 0);
        assert_eq!(summary.2["total_requests"], 1);
        assert_eq!(summary.2["total_base_compute_usd"], 0.2);
        assert_eq!(summary.2["total_operator_revenue_usd"], 0.01);
        assert_eq!(summary.2["total_gross_usd"], 0.21);
        assert_eq!(summary.2["total_alerts"], 1);
    }

    async fn raw_request(
        base_url: &str,
        method: &str,
        path: &str,
        headers: &[(&str, &str)],
        body: Option<&Value>,
    ) -> (u16, String, Value) {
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
        let parsed: Value = serde_json::from_slice(&raw[split + 4..]).unwrap_or(Value::Null);
        (status, header_str, parsed)
    }
}
