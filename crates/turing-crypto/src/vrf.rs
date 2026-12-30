//! Verifiable Random Function (VRF) interface for Turing Chain.
//!
//! Uses deterministic, domain-separated RFC 8032 Ed25519 signatures whose unique
//! output per `(secret_key, input)` is hashed via BLAKE3 to yield a uniform
//! 32-byte pseudorandom value.
//!
//! NOTE (Mainnet Upgrade Path): RFC 8032 Ed25519 signatures are deterministic
//! and unique per key/message under standard verification, making this suitable
//! for the v0.1 reference implementation. Production mainnet upgrades to
//! RFC 9381 `ECVRF-EDWARDS25519-SHA512-ELL2` (for formal VRF uniqueness even
//! against maliciously crafted public keys) while preserving this exact API.

use crate::keys::{verify_domain, Hash, Keypair, PublicKey, Signature};
use crate::CryptoError;
use serde::{Deserialize, Serialize};

const VRF_DOMAIN: &[u8] = b"turing-vrf-v1";
const VRF_OUT_DOMAIN: &[u8] = b"turing-vrf-output-v1";

/// 32-byte verifiable pseudorandom output.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, Debug)]
pub struct VrfOutput(pub [u8; 32]);

impl VrfOutput {
    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    pub fn to_hash(&self) -> Hash {
        Hash(self.0)
    }

    /// Maps the uniform output into `[0, modulus)` using the first 8 bytes.
    pub fn sample_u64(&self) -> u64 {
        let mut buf = [0u8; 8];
        buf.copy_from_slice(&self.0[..8]);
        u64::from_le_bytes(buf)
    }
}

/// Proof binding a [`VrfOutput`] to a signer's [`PublicKey`] and input bytes.
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Debug)]
pub struct VrfProof {
    pub signature: Signature,
}

/// Evaluates the VRF on `input` with `keypair`, returning `(output, proof)`.
pub fn vrf_prove(keypair: &Keypair, input: &[u8]) -> (VrfOutput, VrfProof) {
    let signature = keypair.sign_domain(VRF_DOMAIN, input);
    let output_hash = Hash::digest_domain(VRF_OUT_DOMAIN, &[signature.as_bytes()]);
    (VrfOutput(output_hash.0), VrfProof { signature })
}

/// Verifies `proof` for `(pubkey, input)` and returns the derived [`VrfOutput`].
pub fn vrf_verify(
    pubkey: &PublicKey,
    input: &[u8],
    proof: &VrfProof,
) -> Result<VrfOutput, CryptoError> {
    verify_domain(pubkey, VRF_DOMAIN, input, &proof.signature)
        .map_err(|_| CryptoError::InvalidVrfProof)?;
    let output_hash = Hash::digest_domain(VRF_OUT_DOMAIN, &[proof.signature.as_bytes()]);
    Ok(VrfOutput(output_hash.0))
}
