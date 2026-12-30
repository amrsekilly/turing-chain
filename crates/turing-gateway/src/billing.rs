//! Integer micro-dollar billing ledger, API key management, Stripe-compatible
//! idempotent top-ups, and Native Agent Account guardrail alert storage.

use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet, VecDeque};
use std::time::{SystemTime, UNIX_EPOCH};
use thiserror::Error;
use turing_crypto::Hash;

/// Micro-USD precision (`1 USD = 1_000_000 micro-USD`) prevents float drift.
pub const MICROS_PER_USD: u128 = 1_000_000;
/// Minimum compute charge per inference call (`$0.01`).
pub const MIN_REQUEST_BASE_MICROS: u128 = 10_000;
/// Maximum allowed opt-in operator routing fee (`25.00%`).
pub const MAX_OPERATOR_FEE_BPS: u16 = 2_500;
/// Maximum retained guardrail alerts in memory.
const MAX_ALERTS: usize = 200;

#[derive(Debug, Error)]
pub enum BillingError {
    #[error("API key not found")]
    KeyNotFound,
    #[error("API key is revoked")]
    KeyRevoked,
    #[error("insufficient credits: required {required_micros} micro-USD, available {available_micros} micro-USD")]
    InsufficientCredits {
        required_micros: u128,
        available_micros: u128,
    },
    #[error("invalid top-up amount")]
    InvalidAmount,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FeeQuote {
    pub base_cost_micros: u128,
    pub operator_fee_micros: u128,
    pub total_cost_micros: u128,
    pub operator_fee_bps: u16,
}

/// Pure integer fee calculation for transparent opt-in gateway routing margin.
pub fn compute_fee_quote(base_cost_micros: u128, operator_fee_bps: u16) -> FeeQuote {
    let clamped_bps = operator_fee_bps.min(MAX_OPERATOR_FEE_BPS);
    let operator_fee_micros = base_cost_micros.saturating_mul(u128::from(clamped_bps)) / 10_000u128;
    let total_cost_micros = base_cost_micros.saturating_add(operator_fee_micros);
    FeeQuote {
        base_cost_micros,
        operator_fee_micros,
        total_cost_micros,
        operator_fee_bps: clamped_bps,
    }
}

pub fn micros_to_usd(micros: u128) -> f64 {
    (micros as f64) / (MICROS_PER_USD as f64)
}

pub fn usd_to_micros(usd: f64) -> u128 {
    if !usd.is_finite() || usd <= 0.0 {
        return 0;
    }
    (usd * (MICROS_PER_USD as f64)).round() as u128
}

pub fn now_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ApiKeyRecord {
    pub key_id: String,
    #[serde(skip_serializing)]
    pub secret_key: String,
    pub label: String,
    pub owner: String,
    pub tier: String,
    pub credit_balance_usd_micros: u128,
    pub total_spent_usd_micros: u128,
    pub operator_fee_paid_usd_micros: u128,
    pub requests_count: u64,
    pub active: bool,
    pub bound_agent_address: Option<String>,
    pub created_at_ms: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GuardrailAlert {
    pub alert_id: String,
    pub timestamp_ms: u64,
    pub key_id: String,
    pub agent_address: String,
    pub action: String,
    pub reason: String,
    pub tx_id: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BillingSummary {
    pub operator_address: String,
    pub operator_fee_bps: u16,
    pub l1_protocol_tax_bps: u16,
    pub total_requests: u64,
    pub total_gross_usd: f64,
    pub total_base_compute_usd: f64,
    pub total_operator_revenue_usd: f64,
    pub active_keys: usize,
    pub total_keys: usize,
    pub total_alerts: usize,
}

#[derive(Default)]
pub struct BillingLedger {
    keys_by_id: HashMap<String, ApiKeyRecord>,
    secret_to_id: HashMap<String, String>,
    processed_stripe_events: HashSet<String>,
    alerts: VecDeque<GuardrailAlert>,
    nonce: u64,
    total_requests: u64,
    total_gross_usd_micros: u128,
    total_base_compute_usd_micros: u128,
    total_operator_revenue_usd_micros: u128,
}

impl BillingLedger {
    pub fn new() -> Self {
        Self::default()
    }

    fn next_hex(&mut self, domain: &[u8]) -> String {
        self.nonce = self.nonce.wrapping_add(1);
        let ts = now_millis();
        Hash::digest_domain(domain, &[&self.nonce.to_le_bytes(), &ts.to_le_bytes()]).to_hex()
    }

    /// Seeds a deterministic API key (used for local devnet / Docker quickstart).
    pub fn seed_key(
        &mut self,
        secret_key: String,
        label: String,
        owner: String,
        tier: String,
        initial_credits_micros: u128,
    ) -> ApiKeyRecord {
        if let Some(existing_id) = self.secret_to_id.get(&secret_key) {
            return self.keys_by_id[existing_id].clone();
        }
        let hash_hex =
            Hash::digest_domain(b"turing-gw-seed-key", &[secret_key.as_bytes()]).to_hex();
        let key_id = format!("key_{}", &hash_hex[..16]);
        let record = ApiKeyRecord {
            key_id: key_id.clone(),
            secret_key: secret_key.clone(),
            label,
            owner,
            tier,
            credit_balance_usd_micros: initial_credits_micros,
            total_spent_usd_micros: 0,
            operator_fee_paid_usd_micros: 0,
            requests_count: 0,
            active: true,
            bound_agent_address: None,
            created_at_ms: now_millis(),
        };
        self.secret_to_id.insert(secret_key, key_id.clone());
        self.keys_by_id.insert(key_id, record.clone());
        record
    }

    pub fn create_key(
        &mut self,
        label: String,
        owner: String,
        tier: String,
        initial_credits_micros: u128,
    ) -> ApiKeyRecord {
        let id_hex = self.next_hex(b"turing-gw-key-id");
        let sec_hex = self.next_hex(b"turing-gw-key-secret");
        let key_id = format!("key_{}", &id_hex[..16]);
        let secret_key = format!("tg_live_{}", &sec_hex[..32]);
        let record = ApiKeyRecord {
            key_id: key_id.clone(),
            secret_key: secret_key.clone(),
            label,
            owner,
            tier,
            credit_balance_usd_micros: initial_credits_micros,
            total_spent_usd_micros: 0,
            operator_fee_paid_usd_micros: 0,
            requests_count: 0,
            active: true,
            bound_agent_address: None,
            created_at_ms: now_millis(),
        };
        self.secret_to_id.insert(secret_key, key_id.clone());
        self.keys_by_id.insert(key_id, record.clone());
        record
    }

    pub fn lookup_active_by_secret(&self, secret: &str) -> Result<ApiKeyRecord, BillingError> {
        let key_id = self
            .secret_to_id
            .get(secret)
            .ok_or(BillingError::KeyNotFound)?;
        let record = self
            .keys_by_id
            .get(key_id)
            .ok_or(BillingError::KeyNotFound)?;
        if !record.active {
            return Err(BillingError::KeyRevoked);
        }
        Ok(record.clone())
    }

    pub fn revoke_key(&mut self, key_id: &str) -> Result<ApiKeyRecord, BillingError> {
        let record = self
            .keys_by_id
            .get_mut(key_id)
            .ok_or(BillingError::KeyNotFound)?;
        record.active = false;
        Ok(record.clone())
    }

    pub fn bind_agent(&mut self, key_id: &str, agent_address: String) {
        if let Some(record) = self.keys_by_id.get_mut(key_id) {
            record.bound_agent_address = Some(agent_address);
        }
    }

    pub fn ensure_min_balance(
        &self,
        key_id: &str,
        min_required_micros: u128,
    ) -> Result<(), BillingError> {
        let record = self
            .keys_by_id
            .get(key_id)
            .ok_or(BillingError::KeyNotFound)?;
        if !record.active {
            return Err(BillingError::KeyRevoked);
        }
        if record.credit_balance_usd_micros < min_required_micros {
            return Err(BillingError::InsufficientCredits {
                required_micros: min_required_micros,
                available_micros: record.credit_balance_usd_micros,
            });
        }
        Ok(())
    }

    /// Atomically debits an API key and accrues transparent operator revenue.
    pub fn charge_request(
        &mut self,
        key_id: &str,
        quote: &FeeQuote,
    ) -> Result<ApiKeyRecord, BillingError> {
        let record = self
            .keys_by_id
            .get_mut(key_id)
            .ok_or(BillingError::KeyNotFound)?;
        if !record.active {
            return Err(BillingError::KeyRevoked);
        }
        if record.credit_balance_usd_micros < quote.total_cost_micros {
            return Err(BillingError::InsufficientCredits {
                required_micros: quote.total_cost_micros,
                available_micros: record.credit_balance_usd_micros,
            });
        }
        record.credit_balance_usd_micros -= quote.total_cost_micros;
        record.total_spent_usd_micros = record
            .total_spent_usd_micros
            .saturating_add(quote.total_cost_micros);
        record.operator_fee_paid_usd_micros = record
            .operator_fee_paid_usd_micros
            .saturating_add(quote.operator_fee_micros);
        record.requests_count = record.requests_count.saturating_add(1);

        self.total_requests = self.total_requests.saturating_add(1);
        self.total_base_compute_usd_micros = self
            .total_base_compute_usd_micros
            .saturating_add(quote.base_cost_micros);
        self.total_operator_revenue_usd_micros = self
            .total_operator_revenue_usd_micros
            .saturating_add(quote.operator_fee_micros);
        self.total_gross_usd_micros = self
            .total_gross_usd_micros
            .saturating_add(quote.total_cost_micros);

        Ok(record.clone())
    }

    /// Credits an API key idempotently from a Stripe webhook event (`amount_cents`).
    /// Returns `(credited: bool, updated_record)`.
    pub fn apply_stripe_topup(
        &mut self,
        event_id: &str,
        key_id: &str,
        amount_cents: u64,
    ) -> Result<(bool, ApiKeyRecord), BillingError> {
        if amount_cents == 0 {
            return Err(BillingError::InvalidAmount);
        }
        if self.processed_stripe_events.contains(event_id) {
            let record = self
                .keys_by_id
                .get(key_id)
                .cloned()
                .ok_or(BillingError::KeyNotFound)?;
            return Ok((false, record));
        }
        let record = self
            .keys_by_id
            .get_mut(key_id)
            .ok_or(BillingError::KeyNotFound)?;
        let micros = u128::from(amount_cents).saturating_mul(10_000);
        record.credit_balance_usd_micros = record.credit_balance_usd_micros.saturating_add(micros);
        self.processed_stripe_events.insert(event_id.to_string());
        Ok((true, record.clone()))
    }

    pub fn record_alert(
        &mut self,
        key_id: String,
        agent_address: String,
        action: String,
        reason: String,
        tx_id: Option<String>,
    ) -> GuardrailAlert {
        let hex = self.next_hex(b"turing-gw-alert");
        let alert = GuardrailAlert {
            alert_id: format!("alt_{}", &hex[..16]),
            timestamp_ms: now_millis(),
            key_id,
            agent_address,
            action,
            reason,
            tx_id,
        };
        if self.alerts.len() >= MAX_ALERTS {
            self.alerts.pop_back();
        }
        self.alerts.push_front(alert.clone());
        alert
    }

    pub fn list_alerts(&self, filter_key_id: Option<&str>) -> Vec<GuardrailAlert> {
        self.alerts
            .iter()
            .filter(|a| match filter_key_id {
                Some(k) => a.key_id == k,
                None => true,
            })
            .cloned()
            .collect()
    }

    pub fn summary(&self, operator_address: &str, operator_fee_bps: u16) -> BillingSummary {
        let active_keys = self.keys_by_id.values().filter(|k| k.active).count();
        BillingSummary {
            operator_address: operator_address.to_string(),
            operator_fee_bps,
            l1_protocol_tax_bps: 0,
            total_requests: self.total_requests,
            total_gross_usd: micros_to_usd(self.total_gross_usd_micros),
            total_base_compute_usd: micros_to_usd(self.total_base_compute_usd_micros),
            total_operator_revenue_usd: micros_to_usd(self.total_operator_revenue_usd_micros),
            active_keys,
            total_keys: self.keys_by_id.len(),
            total_alerts: self.alerts.len(),
        }
    }
}
