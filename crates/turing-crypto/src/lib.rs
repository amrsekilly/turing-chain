//! Cryptographic primitives for Turing Chain (`TRNG`).
//!
//! Backed strictly by audited crates (`ed25519-dalek`, `blake3`, `x25519-dalek`,
//! `chacha20poly1305`). Zero homegrown cipher or curve arithmetic.

pub mod keys;
pub mod merkle;
pub mod privacy;
pub mod vrf;

pub use keys::{verify_domain, Address, Hash, Keypair, PublicKey, Signature};
pub use merkle::{merkle_root, verify_merkle_proof, MerkleProof};
pub use privacy::{
    decrypt_as_auditor, decrypt_as_worker, encrypt_for_worker_and_auditor, AuditorEnvelope,
    EncryptedPayload, EncryptionKeypair, EncryptionPublicKey,
};
pub use vrf::{vrf_prove, vrf_verify, VrfOutput, VrfProof};

use thiserror::Error;

/// Errors returned by `turing-crypto` operations.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum CryptoError {
    #[error("invalid signature")]
    InvalidSignature,
    #[error("invalid public key bytes")]
    InvalidPublicKey,
    #[error("invalid VRF proof")]
    InvalidVrfProof,
    #[error("invalid Merkle proof")]
    InvalidMerkleProof,
    #[error("encryption failed")]
    EncryptionFailed,
    #[error("decryption failed (wrong key or tampered ciphertext)")]
    DecryptionFailed,
    #[error("invalid address format")]
    InvalidAddress,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ed25519_domain_signature_and_tamper_rejection() {
        let kp = Keypair::from_seed([7u8; 32]);
        let sig = kp.sign_domain(b"tx-v1", b"transfer 10 TRNG");
        assert!(kp
            .public_key()
            .verify_domain(b"tx-v1", b"transfer 10 TRNG", &sig)
            .is_ok());
        assert!(kp
            .public_key()
            .verify_domain(b"tx-v2", b"transfer 10 TRNG", &sig)
            .is_err());
        assert!(kp
            .public_key()
            .verify_domain(b"tx-v1", b"transfer 99 TRNG", &sig)
            .is_err());
    }

    #[test]
    fn address_roundtrip() {
        let kp = Keypair::from_seed([42u8; 32]);
        let addr = kp.address();
        let encoded = addr.to_trng_string();
        assert!(encoded.starts_with("trng1"));
        assert_eq!(Address::from_trng_string(&encoded).unwrap(), addr);
        assert!(Address::from_trng_string("btc1deadbeef").is_err());
    }

    #[test]
    fn vrf_determinism_and_verification() {
        let kp = Keypair::from_seed([11u8; 32]);
        let other = Keypair::from_seed([12u8; 32]);
        let (out1, proof1) = vrf_prove(&kp, b"epoch-1-job-99");
        let (out2, proof2) = vrf_prove(&kp, b"epoch-1-job-99");
        assert_eq!(out1, out2);
        assert_eq!(proof1, proof2);
        assert_eq!(
            vrf_verify(&kp.public_key(), b"epoch-1-job-99", &proof1).unwrap(),
            out1
        );
        assert!(vrf_verify(&other.public_key(), b"epoch-1-job-99", &proof1).is_err());
        assert!(vrf_verify(&kp.public_key(), b"epoch-1-job-100", &proof1).is_err());
    }

    #[test]
    fn merkle_proof_roundtrip_and_tamper_check() {
        let leaves: Vec<Hash> = (0..5u8).map(|i| Hash::digest(&[i])).collect();
        let root = merkle_root(&leaves);
        for i in 0..leaves.len() {
            let proof = MerkleProof::generate(&leaves, i).unwrap();
            assert!(verify_merkle_proof(&proof, &root).is_ok());
        }
        let mut bad = MerkleProof::generate(&leaves, 2).unwrap();
        bad.leaf = Hash::digest(&[99]);
        assert!(verify_merkle_proof(&bad, &root).is_err());
    }

    #[test]
    fn hybrid_privacy_worker_and_auditor_decrypt() {
        let worker_kp = EncryptionKeypair::from_seed([1u8; 32]);
        let auditor_kp = EncryptionKeypair::from_seed([2u8; 32]);
        let outsider_kp = EncryptionKeypair::from_seed([3u8; 32]);

        let prompt = b"Summarize quarterly agent treasury limits privately.";
        let enc = encrypt_for_worker_and_auditor(
            prompt,
            &worker_kp.public_key(),
            Some(&auditor_kp.public_key()),
        )
        .unwrap();

        assert_ne!(enc.ciphertext, prompt);
        assert_eq!(decrypt_as_worker(&enc, &worker_kp).unwrap(), prompt);
        assert_eq!(decrypt_as_auditor(&enc, &auditor_kp).unwrap(), prompt);
        assert!(decrypt_as_worker(&enc, &outsider_kp).is_err());
        assert!(decrypt_as_auditor(&enc, &outsider_kp).is_err());
    }
}
