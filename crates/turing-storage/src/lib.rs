//! Durable ACID storage engine for Turing Chain (`TRNG`), backed by `redb`.
//!
//! Persists blocks, block-hash indexes, transaction-height indexes, genesis
//! metadata, and the latest [`ChainState`] snapshot inside atomic write
//! transactions so nodes survive abrupt restarts without state corruption.

use redb::{Database, TableDefinition};
use std::path::Path;
use std::sync::Arc;
use thiserror::Error;
use turing_crypto::Hash;
use turing_state::ChainState;
use turing_types::{Block, GenesisConfig};

const META: TableDefinition<&str, &[u8]> = TableDefinition::new("meta");
const BLOCKS: TableDefinition<u64, &[u8]> = TableDefinition::new("blocks");
const BLOCK_HASH_INDEX: TableDefinition<&[u8], u64> = TableDefinition::new("block_hash_index");
const STATE_SNAPSHOT: TableDefinition<&str, &[u8]> = TableDefinition::new("state_snapshot");
const TX_INDEX: TableDefinition<&[u8], u64> = TableDefinition::new("tx_index");

const KEY_CHAIN_ID: &str = "chain_id";
const KEY_GENESIS_HASH: &str = "genesis_hash";
const KEY_HEAD_HEIGHT: &str = "head_height";
const KEY_HEAD_HASH: &str = "head_hash";
const KEY_LATEST_STATE: &str = "latest";

#[derive(Debug, Error)]
pub enum StorageError {
    #[error("database error: {0}")]
    Db(String),
    #[error("serialization error: {0}")]
    Codec(String),
    #[error("genesis hash mismatch: database has {db_hash}, config has {expected_hash}")]
    GenesisMismatch {
        db_hash: String,
        expected_hash: String,
    },
    #[error("missing state snapshot in initialized database")]
    MissingStateSnapshot,
}

impl From<redb::DatabaseError> for StorageError {
    fn from(e: redb::DatabaseError) -> Self {
        Self::Db(e.to_string())
    }
}
impl From<redb::TransactionError> for StorageError {
    fn from(e: redb::TransactionError) -> Self {
        Self::Db(e.to_string())
    }
}
impl From<redb::TableError> for StorageError {
    fn from(e: redb::TableError) -> Self {
        Self::Db(e.to_string())
    }
}
impl From<redb::StorageError> for StorageError {
    fn from(e: redb::StorageError) -> Self {
        Self::Db(e.to_string())
    }
}
impl From<redb::CommitError> for StorageError {
    fn from(e: redb::CommitError) -> Self {
        Self::Db(e.to_string())
    }
}

/// Thread-safe handle to the embedded ACID `redb` chain database.
#[derive(Clone)]
pub struct ChainStore {
    db: Arc<Database>,
}

impl ChainStore {
    /// Opens or creates the `redb` database file at `path`.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, StorageError> {
        let p = path.as_ref();
        if let Some(parent) = p.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).map_err(|e| StorageError::Db(e.to_string()))?;
            }
        }
        let db = Database::create(p)?;
        // Ensure all tables exist eagerly so read transactions never hit missing-table errors.
        let write_txn = db.begin_write()?;
        {
            let _ = write_txn.open_table(META)?;
            let _ = write_txn.open_table(BLOCKS)?;
            let _ = write_txn.open_table(BLOCK_HASH_INDEX)?;
            let _ = write_txn.open_table(STATE_SNAPSHOT)?;
            let _ = write_txn.open_table(TX_INDEX)?;
        }
        write_txn.commit()?;
        Ok(Self { db: Arc::new(db) })
    }

    /// Initializes genesis state on a fresh DB, or loads and verifies the persisted
    /// `(ChainState, head_height, head_hash)` from an existing DB.
    pub fn init_or_load_genesis(
        &self,
        genesis: &GenesisConfig,
    ) -> Result<(ChainState, u64, Hash), StorageError> {
        let expected_hash = genesis.genesis_hash();
        let read_txn = self.db.begin_read()?;
        let meta = read_txn.open_table(META)?;
        if let Some(existing_hash_bytes) = meta.get(KEY_GENESIS_HASH)? {
            let db_hash = bytes_to_hash(existing_hash_bytes.value())?;
            if db_hash != expected_hash {
                return Err(StorageError::GenesisMismatch {
                    db_hash: db_hash.to_hex(),
                    expected_hash: expected_hash.to_hex(),
                });
            }
            let head_height = meta
                .get(KEY_HEAD_HEIGHT)?
                .map(|v| bytes_to_u64(v.value()))
                .transpose()?
                .unwrap_or(0);
            let head_hash = meta
                .get(KEY_HEAD_HASH)?
                .map(|v| bytes_to_hash(v.value()))
                .transpose()?
                .unwrap_or(expected_hash);
            let snap_table = read_txn.open_table(STATE_SNAPSHOT)?;
            let state_bytes = snap_table
                .get(KEY_LATEST_STATE)?
                .ok_or(StorageError::MissingStateSnapshot)?;
            let state: ChainState = bincode::deserialize(state_bytes.value())
                .map_err(|e| StorageError::Codec(e.to_string()))?;
            return Ok((state, head_height, head_hash));
        }
        drop(meta);
        drop(read_txn);

        let genesis_state = ChainState::from_genesis(genesis.clone());
        let state_bytes =
            bincode::serialize(&genesis_state).map_err(|e| StorageError::Codec(e.to_string()))?;

        let write_txn = self.db.begin_write()?;
        {
            let mut meta = write_txn.open_table(META)?;
            meta.insert(KEY_CHAIN_ID, genesis.chain_id.as_bytes())?;
            meta.insert(KEY_GENESIS_HASH, expected_hash.0.as_slice())?;
            meta.insert(KEY_HEAD_HEIGHT, 0u64.to_le_bytes().as_slice())?;
            meta.insert(KEY_HEAD_HASH, expected_hash.0.as_slice())?;
            let mut snap = write_txn.open_table(STATE_SNAPSHOT)?;
            snap.insert(KEY_LATEST_STATE, state_bytes.as_slice())?;
        }
        write_txn.commit()?;

        Ok((genesis_state, 0, expected_hash))
    }

    /// Atomically commits a finalized block, its hash index, all tx indexes,
    /// the updated [`ChainState`] snapshot, and the new head pointer in ONE ACID txn.
    pub fn commit_block_atomic(
        &self,
        block: &Block,
        next_state: &ChainState,
    ) -> Result<(), StorageError> {
        let height = block.header.height;
        let block_hash = block.header.block_hash();
        let block_bytes =
            bincode::serialize(block).map_err(|e| StorageError::Codec(e.to_string()))?;
        let state_bytes =
            bincode::serialize(next_state).map_err(|e| StorageError::Codec(e.to_string()))?;

        let write_txn = self.db.begin_write()?;
        {
            let mut blocks = write_txn.open_table(BLOCKS)?;
            blocks.insert(height, block_bytes.as_slice())?;

            let mut hash_idx = write_txn.open_table(BLOCK_HASH_INDEX)?;
            hash_idx.insert(block_hash.0.as_slice(), height)?;

            let mut tx_idx = write_txn.open_table(TX_INDEX)?;
            for tx in &block.transactions {
                let tx_id = tx.tx_id();
                tx_idx.insert(tx_id.0.as_slice(), height)?;
            }

            let mut snap = write_txn.open_table(STATE_SNAPSHOT)?;
            snap.insert(KEY_LATEST_STATE, state_bytes.as_slice())?;

            let mut meta = write_txn.open_table(META)?;
            meta.insert(KEY_HEAD_HEIGHT, height.to_le_bytes().as_slice())?;
            meta.insert(KEY_HEAD_HASH, block_hash.0.as_slice())?;
        }
        write_txn.commit()?;
        Ok(())
    }

    /// Returns the persisted `(head_height, head_hash)`.
    pub fn head(&self) -> Result<(u64, Hash), StorageError> {
        let read_txn = self.db.begin_read()?;
        let meta = read_txn.open_table(META)?;
        let height = meta
            .get(KEY_HEAD_HEIGHT)?
            .map(|v| bytes_to_u64(v.value()))
            .transpose()?
            .unwrap_or(0);
        let hash = meta
            .get(KEY_HEAD_HASH)?
            .map(|v| bytes_to_hash(v.value()))
            .transpose()?
            .unwrap_or(Hash::ZERO);
        Ok((height, hash))
    }

    /// Fetches a committed block by height.
    pub fn get_block(&self, height: u64) -> Result<Option<Block>, StorageError> {
        let read_txn = self.db.begin_read()?;
        let blocks = read_txn.open_table(BLOCKS)?;
        let Some(val) = blocks.get(height)? else {
            return Ok(None);
        };
        let block: Block =
            bincode::deserialize(val.value()).map_err(|e| StorageError::Codec(e.to_string()))?;
        Ok(Some(block))
    }

    /// Fetches a committed block by its header hash.
    pub fn get_block_by_hash(&self, hash: &Hash) -> Result<Option<Block>, StorageError> {
        let read_txn = self.db.begin_read()?;
        let hash_idx = read_txn.open_table(BLOCK_HASH_INDEX)?;
        let Some(h) = hash_idx.get(hash.0.as_slice())? else {
            return Ok(None);
        };
        let height = h.value();
        drop(hash_idx);
        let blocks = read_txn.open_table(BLOCKS)?;
        let Some(val) = blocks.get(height)? else {
            return Ok(None);
        };
        let block: Block =
            bincode::deserialize(val.value()).map_err(|e| StorageError::Codec(e.to_string()))?;
        Ok(Some(block))
    }

    /// Returns up to `limit` contiguous blocks starting at `from_height`.
    pub fn get_blocks_range(
        &self,
        from_height: u64,
        limit: usize,
    ) -> Result<Vec<Block>, StorageError> {
        let read_txn = self.db.begin_read()?;
        let blocks = read_txn.open_table(BLOCKS)?;
        let mut out = Vec::with_capacity(limit.min(64));
        for offset in 0..limit {
            let h = from_height.saturating_add(offset as u64);
            let Some(val) = blocks.get(h)? else {
                break;
            };
            let block: Block = bincode::deserialize(val.value())
                .map_err(|e| StorageError::Codec(e.to_string()))?;
            out.push(block);
        }
        Ok(out)
    }

    /// Returns the block height containing `tx_id`, if indexed.
    pub fn get_tx_height(&self, tx_id: &Hash) -> Result<Option<u64>, StorageError> {
        let read_txn = self.db.begin_read()?;
        let tx_idx = read_txn.open_table(TX_INDEX)?;
        Ok(tx_idx.get(tx_id.0.as_slice())?.map(|v| v.value()))
    }
}

fn bytes_to_hash(bytes: &[u8]) -> Result<Hash, StorageError> {
    let arr: [u8; 32] = bytes
        .try_into()
        .map_err(|_| StorageError::Codec("expected 32-byte hash".to_string()))?;
    Ok(Hash(arr))
}

fn bytes_to_u64(bytes: &[u8]) -> Result<u64, StorageError> {
    let arr: [u8; 8] = bytes
        .try_into()
        .map_err(|_| StorageError::Codec("expected 8-byte u64".to_string()))?;
    Ok(u64::from_le_bytes(arr))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;
    use turing_consensus::LocalBftCluster;
    use turing_crypto::{Address, EncryptionKeypair, Keypair};
    use turing_types::{Transaction, TxPayload, CHAIN_ID};

    fn find_nonce(seed: Hash, addr: Address) -> u64 {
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

    #[test]
    fn persists_blocks_state_and_tx_index_across_restart() {
        let dir = TempDir::new().unwrap();
        let db_path = dir.path().join("chain.redb");
        let genesis = GenesisConfig::canonical();

        let (b1, b1_hash, tx_id, state_root) = {
            let store = ChainStore::open(&db_path).unwrap();
            let (state0, h0, _) = store.init_or_load_genesis(&genesis).unwrap();
            assert_eq!(h0, 0);

            let keys: Vec<Keypair> = (0..4u8).map(|i| Keypair::from_seed([10 + i; 32])).collect();
            let mut cluster = LocalBftCluster::new(state0, keys);
            let step_seed = Hash::digest_domain(
                b"turing-epoch-vrf-step-v1",
                &[&cluster.head_state().vrf_epoch_seed.0, &1u64.to_le_bytes()],
            );
            let mut txs = Vec::new();
            for i in 0..4u8 {
                let kp = Keypair::from_seed([10 + i; 32]);
                let enc = EncryptionKeypair::from_seed([50 + i; 32]);
                txs.push(Transaction::new_signed(
                    &kp,
                    CHAIN_ID,
                    0,
                    0,
                    TxPayload::SubmitGenesisBootstrapWork {
                        challenge_nonce: find_nonce(step_seed, kp.address()),
                        logit_merkle_root: Hash::digest(&[i + 1]),
                        output_hash: Hash::digest(&[i + 9]),
                        encryption_pubkey: enc.public_key(),
                        supported_models: vec!["qwen-2.5-32b-q4".to_string()],
                    },
                ));
            }
            let first_tx_id = txs[0].tx_id();
            let (block1, _) = cluster
                .commit_block(
                    txs,
                    genesis.genesis_timestamp_ms + 800,
                    &[true, true, true, true],
                )
                .unwrap();
            let next_state = cluster.head_state().clone();
            let hash = block1.header.block_hash();
            let root = next_state.compute_state_root();
            store.commit_block_atomic(&block1, &next_state).unwrap();
            (block1, hash, first_tx_id, root)
        };

        // Reopen database fresh to verify ACID persistence across restart.
        let reopened = ChainStore::open(&db_path).unwrap();
        let (loaded_state, head_h, head_hash) = reopened.init_or_load_genesis(&genesis).unwrap();
        assert_eq!(head_h, 1);
        assert_eq!(head_hash, b1_hash);
        assert_eq!(loaded_state.compute_state_root(), state_root);
        assert_eq!(reopened.head().unwrap(), (1, b1_hash));
        assert_eq!(reopened.get_block(1).unwrap().unwrap(), b1);
        assert_eq!(reopened.get_block_by_hash(&b1_hash).unwrap().unwrap(), b1);
        assert_eq!(reopened.get_blocks_range(1, 10).unwrap().len(), 1);
        assert_eq!(reopened.get_tx_height(&tx_id).unwrap(), Some(1));
    }

    #[test]
    fn rejects_mismatched_genesis_hash() {
        let dir = TempDir::new().unwrap();
        let db_path = dir.path().join("chain.redb");
        let genesis = GenesisConfig::canonical();

        let store = ChainStore::open(&db_path).unwrap();
        store.init_or_load_genesis(&genesis).unwrap();
        drop(store);

        let mut wrong = genesis.clone();
        wrong.timestamp_headline = "Different Genesis Headline".to_string();
        let reopened = ChainStore::open(&db_path).unwrap();
        let err = reopened.init_or_load_genesis(&wrong).unwrap_err();
        assert!(matches!(err, StorageError::GenesisMismatch { .. }));
    }
}
