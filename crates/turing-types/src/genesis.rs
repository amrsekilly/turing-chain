use crate::compute::ModelSpec;
use crate::{CHAIN_ID, MAX_SUPPLY_OPS};
use serde::{Deserialize, Serialize};
use turing_crypto::Hash;

/// Verifiable public timestamp headline embedded inside Block 0 (Bitcoin homage).
pub const GENESIS_HEADLINE: &str =
    "Turing Chain Genesis — 2026-12-30 — Verifiable Useful Compute & Autonomous Agent Money (turingchain.org)";

/// Canonical zero-premine genesis configuration for Turing Chain.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GenesisConfig {
    pub chain_id: String,
    /// Public timestamp headline (mirroring Bitcoin's Chancellor headline).
    pub timestamp_headline: String,
    /// Genesis UTC timestamp (2026-12-30T00:00:00Z).
    pub genesis_timestamp_ms: u64,
    /// Hard-coded zero pre-mine guarantee.
    pub initial_circulating_supply: u128,
    /// Immutable maximum coin supply ceiling (`21,000,000 TRNG`).
    pub max_supply_ops: u128,
    /// Initial deterministic VRF seed derived strictly from `timestamp_headline`.
    pub initial_vrf_seed: Hash,
    /// Number of verified Phase 0 bootstrap proofs required to activate Phase 1 BFT.
    pub bootstrap_min_proofs: u64,
    /// Minimum number of unique bootstrap participants required for Phase 1.
    pub bootstrap_min_validators: usize,
    /// Standardized open-weight deterministic model catalog available at launch.
    pub initial_models: Vec<ModelSpec>,
}

impl GenesisConfig {
    /// Returns the canonical fair-launch Turing Chain genesis block config.
    ///
    /// - 0% insider/VC pre-mine
    /// - 0% founder/team treasury
    /// - 0 circulating TRNG at Block 0
    pub fn canonical() -> Self {
        let initial_vrf_seed = Hash::digest_domain(
            b"turing-genesis-vrf-seed-v1",
            &[CHAIN_ID.as_bytes(), GENESIS_HEADLINE.as_bytes()],
        );
        Self {
            chain_id: CHAIN_ID.to_string(),
            timestamp_headline: GENESIS_HEADLINE.to_string(),
            genesis_timestamp_ms: 1_798_588_800_000, // 2026-12-30T00:00:00Z
            initial_circulating_supply: 0,
            max_supply_ops: MAX_SUPPLY_OPS,
            initial_vrf_seed,
            bootstrap_min_proofs: 4,
            bootstrap_min_validators: 4,
            initial_models: default_open_weight_models(),
        }
    }

    /// Computes the deterministic Genesis Block 0 hash.
    pub fn genesis_hash(&self) -> Hash {
        let bytes = serde_json::to_vec(self).expect("GenesisConfig serializes cleanly");
        Hash::digest_domain(b"turing-genesis-block-0", &[&bytes])
    }
}

/// Pinned open-weight deterministic model specs included at genesis.
pub fn default_open_weight_models() -> Vec<ModelSpec> {
    vec![
        ModelSpec {
            model_id: "llama-3.3-70b-q4".to_string(),
            weights_digest: Hash::digest(b"turing-model-weights:llama-3.3-70b-q4-v1"),
            runtime_container_digest: Hash::digest(b"turing-runtime:det-llama-cpp-v1.0.0"),
            base_compute_units: 40,
            deterministic_seed: 20261230,
            deprecated: false,
        },
        ModelSpec {
            model_id: "qwen-2.5-32b-q4".to_string(),
            weights_digest: Hash::digest(b"turing-model-weights:qwen-2.5-32b-q4-v1"),
            runtime_container_digest: Hash::digest(b"turing-runtime:det-llama-cpp-v1.0.0"),
            base_compute_units: 20,
            deterministic_seed: 20261230,
            deprecated: false,
        },
        ModelSpec {
            model_id: "deepseek-r1-32b-q4".to_string(),
            weights_digest: Hash::digest(b"turing-model-weights:deepseek-r1-32b-q4-v1"),
            runtime_container_digest: Hash::digest(b"turing-runtime:det-llama-cpp-v1.0.0"),
            base_compute_units: 25,
            deterministic_seed: 20261230,
            deprecated: false,
        },
        ModelSpec {
            model_id: "bge-large-en-v1.5".to_string(),
            weights_digest: Hash::digest(b"turing-model-weights:bge-large-en-v1.5-v1"),
            runtime_container_digest: Hash::digest(b"turing-runtime:det-embed-v1.0.0"),
            base_compute_units: 5,
            deterministic_seed: 20261230,
            deprecated: false,
        },
    ]
}
