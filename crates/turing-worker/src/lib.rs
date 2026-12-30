//! Deterministic verifiable AI inference worker for Turing Chain (`TRNG`).
//!
//! Provides two execution backends behind [`DeterministicInferenceEngine`]:
//! 1. [`BuiltinDeterministicTransformer`] — pure-Rust fixed-point `i64` arithmetic
//!    reference engine producing 100% bit-for-bit identical tokens and logit Merkle
//!    roots across macOS arm64, x86_64, and Linux (zero floating-point drift!).
//! 2. [`OpenAiCompatibleBackend`] — connects to a local Ollama / vLLM / llama.cpp
//!    OpenAI-compatible HTTP endpoint with pinned `seed` and `temperature: 0.0`.

use serde::{Deserialize, Serialize};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::Duration;
use thiserror::Error;
use turing_crypto::{
    decrypt_as_auditor, decrypt_as_worker, merkle_root, EncryptedPayload, EncryptionKeypair, Hash,
};
use turing_types::ExecutionCommitment;

#[derive(Debug, Error)]
pub enum WorkerError {
    #[error("crypto error: {0}")]
    Crypto(String),
    #[error("backend io error: {0}")]
    Io(String),
    #[error("backend returned invalid response: {0}")]
    InvalidResponse(String),
}

/// Output produced by running a deterministic open-weight model invocation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InferenceResult {
    pub output_text: String,
    pub output_tokens: Vec<u32>,
    /// Per-step quantized top-k logit digests committed into a BLAKE3 Merkle tree.
    pub step_logit_hashes: Vec<Hash>,
    pub commitment: ExecutionCommitment,
}

/// Common trait for verifiable deterministic AI inference engines.
pub trait DeterministicInferenceEngine {
    fn infer(
        &self,
        job_id: Hash,
        model_id: &str,
        prompt: &str,
        seed: u64,
        max_tokens: u32,
        compute_units: u64,
    ) -> Result<InferenceResult, WorkerError>;
}

/// Fixed-point (`i64`) bit-exact reference transformer-style inference engine.
///
/// Guarantees identical output tokens and logit Merkle roots on every CPU
/// architecture so independent VRF auditors catch single-bit tampering.
pub struct BuiltinDeterministicTransformer;

impl BuiltinDeterministicTransformer {
    const VOCAB: &'static [&'static str] = &[
        "verified", "agent", "compute", "proof", "quorum", "ledger", "logit", "settled", "neural",
        "matrix", "token", "bounded", "policy", "hash", "epoch", "turing",
    ];
}

impl DeterministicInferenceEngine for BuiltinDeterministicTransformer {
    fn infer(
        &self,
        job_id: Hash,
        model_id: &str,
        prompt: &str,
        seed: u64,
        max_tokens: u32,
        compute_units: u64,
    ) -> Result<InferenceResult, WorkerError> {
        let steps = max_tokens.clamp(4, 64);
        let init_hash = Hash::digest_domain(
            b"turing-det-infer-init-v1",
            &[model_id.as_bytes(), prompt.as_bytes(), &seed.to_le_bytes()],
        );

        // Fixed-point hidden state vector (8 lanes, Q16 integer arithmetic).
        let mut hidden = [0i64; 8];
        for (i, lane) in hidden.iter_mut().enumerate() {
            let mut b = [0u8; 4];
            b.copy_from_slice(&init_hash.0[i * 4..(i + 1) * 4]);
            *lane = i32::from_le_bytes(b) as i64;
        }

        let mut output_tokens = Vec::with_capacity(steps as usize);
        let mut step_logit_hashes = Vec::with_capacity(steps as usize);
        let mut words = Vec::with_capacity(steps as usize);

        for step in 0..steps {
            // Deterministic fixed-point attention/projection mixing (no f32/f64!).
            let mut logits = [0i64; 16];
            for (tok, logit) in logits.iter_mut().enumerate() {
                let mut acc = (step as i64).wrapping_mul(31_337);
                for (lane_idx, &h) in hidden.iter().enumerate() {
                    let w =
                        ((tok as i64 + 1) * (lane_idx as i64 + 3) + 17) ^ ((seed as i64) & 0xff);
                    acc = acc.wrapping_add(h.wrapping_mul(w) >> 8);
                }
                *logit = acc;
            }

            // Argmax greedy decoding (temperature = 0.0).
            let (best_tok, _) = logits
                .iter()
                .enumerate()
                .max_by_key(|(idx, &val)| (val, *idx))
                .unwrap();
            output_tokens.push(best_tok as u32);
            words.push(Self::VOCAB[best_tok]);

            // Commit quantized logit vector at this step into Merkle leaf.
            let mut leaf_bytes = Vec::with_capacity(8 + 16 * 8);
            leaf_bytes.extend_from_slice(&step.to_le_bytes());
            for l in logits {
                leaf_bytes.extend_from_slice(&l.to_le_bytes());
            }
            step_logit_hashes.push(Hash::digest_domain(b"turing-logit-step-v1", &[&leaf_bytes]));

            // Advance hidden state deterministically.
            let prev = hidden;
            for i in 0..8 {
                hidden[i] = prev[(i + 1) % 8]
                    .wrapping_mul(3)
                    .wrapping_add(logits[i] >> 4)
                    .wrapping_add(best_tok as i64);
            }
        }

        let output_text = words.join(" ");
        let output_hash = Hash::digest(output_text.as_bytes());
        let logit_merkle_root = merkle_root(&step_logit_hashes);

        Ok(InferenceResult {
            output_text,
            output_tokens,
            step_logit_hashes,
            commitment: ExecutionCommitment {
                job_id,
                model_id: model_id.to_string(),
                output_hash,
                logit_merkle_root,
                token_count: steps,
                compute_units,
            },
        })
    }
}

/// Adapter for real local OpenAI-compatible open-weight inference servers
/// (Ollama, vLLM, llama.cpp server) running pinned deterministic model digests.
pub struct OpenAiCompatibleBackend {
    pub host_port: String,
    pub path: String,
}

impl OpenAiCompatibleBackend {
    pub fn new(host_port: impl Into<String>) -> Self {
        Self {
            host_port: host_port.into(),
            path: "/v1/chat/completions".to_string(),
        }
    }
}

impl DeterministicInferenceEngine for OpenAiCompatibleBackend {
    fn infer(
        &self,
        job_id: Hash,
        model_id: &str,
        prompt: &str,
        seed: u64,
        max_tokens: u32,
        compute_units: u64,
    ) -> Result<InferenceResult, WorkerError> {
        let body = serde_json::json!({
            "model": model_id,
            "messages": [{"role": "user", "content": prompt}],
            "temperature": 0.0,
            "seed": seed,
            "max_tokens": max_tokens,
            "logprobs": true
        })
        .to_string();

        let request = format!(
            "POST {} HTTP/1.1\r\nHost: {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            self.path,
            self.host_port,
            body.len(),
            body
        );

        let mut stream =
            TcpStream::connect(&self.host_port).map_err(|e| WorkerError::Io(e.to_string()))?;
        stream
            .set_read_timeout(Some(Duration::from_secs(30)))
            .map_err(|e| WorkerError::Io(e.to_string()))?;
        stream
            .write_all(request.as_bytes())
            .map_err(|e| WorkerError::Io(e.to_string()))?;

        let mut response = String::new();
        stream
            .read_to_string(&mut response)
            .map_err(|e| WorkerError::Io(e.to_string()))?;

        let json_body = response
            .split("\r\n\r\n")
            .nth(1)
            .ok_or_else(|| WorkerError::InvalidResponse("missing HTTP body".to_string()))?;
        let parsed: serde_json::Value = serde_json::from_str(json_body)
            .map_err(|e| WorkerError::InvalidResponse(e.to_string()))?;

        let output_text = parsed["choices"][0]["message"]["content"]
            .as_str()
            .unwrap_or("")
            .to_string();
        let output_hash = Hash::digest(output_text.as_bytes());
        let logit_blob = serde_json::to_vec(&parsed["choices"][0]["logprobs"])
            .unwrap_or_else(|_| output_text.as_bytes().to_vec());
        let step_hash = Hash::digest_domain(b"turing-openai-logprobs-v1", &[&logit_blob]);
        let logit_merkle_root = merkle_root(&[step_hash]);

        Ok(InferenceResult {
            output_text,
            output_tokens: vec![],
            step_logit_hashes: vec![step_hash],
            commitment: ExecutionCommitment {
                job_id,
                model_id: model_id.to_string(),
                output_hash,
                logit_merkle_root,
                token_count: max_tokens,
                compute_units,
            },
        })
    }
}

/// Specification identifying a deterministic inference task.
#[derive(Clone, Copy, Debug)]
pub struct InferenceJobSpec<'a> {
    pub job_id: Hash,
    pub model_id: &'a str,
    pub seed: u64,
    pub max_tokens: u32,
    pub compute_units: u64,
}

/// Decrypts a Hybrid Privacy payload as the VRF-assigned worker and executes deterministic inference.
pub fn run_encrypted_worker_job<E: DeterministicInferenceEngine>(
    engine: &E,
    spec: InferenceJobSpec<'_>,
    encrypted: &EncryptedPayload,
    worker_kp: &EncryptionKeypair,
) -> Result<InferenceResult, WorkerError> {
    let prompt_bytes =
        decrypt_as_worker(encrypted, worker_kp).map_err(|e| WorkerError::Crypto(e.to_string()))?;
    let prompt = String::from_utf8_lossy(&prompt_bytes);
    engine.infer(
        spec.job_id,
        spec.model_id,
        &prompt,
        spec.seed,
        spec.max_tokens,
        spec.compute_units,
    )
}

/// Decrypts a Hybrid Privacy payload as the randomly selected auditor and verifies `claimed`.
pub fn audit_encrypted_job<E: DeterministicInferenceEngine>(
    engine: &E,
    spec: InferenceJobSpec<'_>,
    encrypted: &EncryptedPayload,
    auditor_kp: &EncryptionKeypair,
    claimed: &ExecutionCommitment,
) -> Result<(bool, ExecutionCommitment), WorkerError> {
    let prompt_bytes = decrypt_as_auditor(encrypted, auditor_kp)
        .map_err(|e| WorkerError::Crypto(e.to_string()))?;
    let prompt = String::from_utf8_lossy(&prompt_bytes);
    let re_run = engine.infer(
        spec.job_id,
        spec.model_id,
        &prompt,
        spec.seed,
        spec.max_tokens,
        spec.compute_units,
    )?;
    let matched = re_run.commitment.logit_merkle_root == claimed.logit_merkle_root
        && re_run.commitment.output_hash == claimed.output_hash;
    Ok((matched, re_run.commitment))
}

#[cfg(test)]
mod tests {
    use super::*;
    use turing_crypto::encrypt_for_worker_and_auditor;

    #[test]
    fn builtin_transformer_is_bit_exact_and_catches_tampering() {
        let engine = BuiltinDeterministicTransformer;
        let worker_kp = EncryptionKeypair::from_seed([1u8; 32]);
        let auditor_kp = EncryptionKeypair::from_seed([2u8; 32]);
        let job_id = Hash::digest(b"job-42");
        let prompt = b"Evaluate risk policy for autonomous agent spending.";
        let spec = InferenceJobSpec {
            job_id,
            model_id: "qwen-2.5-32b-q4",
            seed: 20261230,
            max_tokens: 12,
            compute_units: 20,
        };

        let enc = encrypt_for_worker_and_auditor(
            prompt,
            &worker_kp.public_key(),
            Some(&auditor_kp.public_key()),
        )
        .unwrap();

        let worker_res = run_encrypted_worker_job(&engine, spec, &enc, &worker_kp).unwrap();

        let (matched, _) =
            audit_encrypted_job(&engine, spec, &enc, &auditor_kp, &worker_res.commitment).unwrap();
        assert!(matched);

        // Tampered logit root must be rejected immediately.
        let mut fake = worker_res.commitment.clone();
        fake.logit_merkle_root = Hash::digest(b"lazy-fake-model");
        let (matched_fake, _) =
            audit_encrypted_job(&engine, spec, &enc, &auditor_kp, &fake).unwrap();
        assert!(!matched_fake);
    }
}
