//! Durable embedded ACID storage (`redb`) for `turing-gateway` billing state,
//! API keys, top-up idempotency records, revenue totals, and guardrail alerts.

use crate::billing::BillingLedgerSnapshot;
use redb::{Database, TableDefinition};
use std::path::Path;
use thiserror::Error;

const GATEWAY_STATE: TableDefinition<&str, &[u8]> = TableDefinition::new("gateway_state");
const SNAPSHOT_KEY: &str = "billing_ledger_v1";

#[derive(Debug, Error)]
pub enum StoreError {
    #[error("redb error: {0}")]
    Redb(String),
    #[error("serialization error: {0}")]
    Codec(String),
    #[error("filesystem error: {0}")]
    Io(#[from] std::io::Error),
}

pub struct GatewayStore {
    db: Database,
}

impl GatewayStore {
    pub fn open(path: impl AsRef<Path>) -> Result<Self, StoreError> {
        let p = path.as_ref();
        if let Some(parent) = p.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        let db = Database::create(p).map_err(|e| StoreError::Redb(e.to_string()))?;
        let txn = db
            .begin_write()
            .map_err(|e| StoreError::Redb(e.to_string()))?;
        {
            let _ = txn
                .open_table(GATEWAY_STATE)
                .map_err(|e| StoreError::Redb(e.to_string()))?;
        }
        txn.commit().map_err(|e| StoreError::Redb(e.to_string()))?;
        Ok(Self { db })
    }

    pub fn load_snapshot(&self) -> Result<Option<BillingLedgerSnapshot>, StoreError> {
        let txn = self
            .db
            .begin_read()
            .map_err(|e| StoreError::Redb(e.to_string()))?;
        let table = txn
            .open_table(GATEWAY_STATE)
            .map_err(|e| StoreError::Redb(e.to_string()))?;
        let Some(guard) = table
            .get(SNAPSHOT_KEY)
            .map_err(|e| StoreError::Redb(e.to_string()))?
        else {
            return Ok(None);
        };
        let snap: BillingLedgerSnapshot =
            serde_json::from_slice(guard.value()).map_err(|e| StoreError::Codec(e.to_string()))?;
        Ok(Some(snap))
    }

    pub fn save_snapshot(&self, snap: &BillingLedgerSnapshot) -> Result<(), StoreError> {
        let bytes = serde_json::to_vec(snap).map_err(|e| StoreError::Codec(e.to_string()))?;
        let txn = self
            .db
            .begin_write()
            .map_err(|e| StoreError::Redb(e.to_string()))?;
        {
            let mut table = txn
                .open_table(GATEWAY_STATE)
                .map_err(|e| StoreError::Redb(e.to_string()))?;
            table
                .insert(SNAPSHOT_KEY, bytes.as_slice())
                .map_err(|e| StoreError::Redb(e.to_string()))?;
        }
        txn.commit().map_err(|e| StoreError::Redb(e.to_string()))?;
        Ok(())
    }
}
