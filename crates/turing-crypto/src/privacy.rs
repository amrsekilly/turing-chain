//! Hybrid Privacy E2E encryption for off-chain compute payloads.
//!
//! Uses `x25519-dalek` ECDH key agreement + BLAKE3 KDF + `chacha20poly1305` AEAD.
//! The prompt payload is encrypted once under a fresh random symmetric data key (DEK),
//! and the DEK is wrapped separately for:
//! 1. The VRF-assigned GPU worker (`worker_envelope`), and
//! 2. An optional randomly selected spot-check auditor (`auditor_envelope`).
//!
//! Only hashes/commitments touch the L1 ledger — raw prompts stay private off-chain.

use crate::keys::Hash;
use crate::CryptoError;
use chacha20poly1305::aead::{Aead, KeyInit};
use chacha20poly1305::{ChaCha20Poly1305, Nonce};
use rand::rngs::OsRng;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use x25519_dalek::{PublicKey as X25519Public, StaticSecret};

const KDF_DOMAIN: &[u8] = b"turing-hybrid-ecdh-kdf-v1";

/// 32-byte X25519 public encryption key.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, Debug)]
pub struct EncryptionPublicKey(pub [u8; 32]);

/// X25519 static keypair for worker/auditor payload decryption.
pub struct EncryptionKeypair {
    secret: StaticSecret,
}

impl EncryptionKeypair {
    pub fn generate() -> Self {
        Self {
            secret: StaticSecret::random_from_rng(OsRng),
        }
    }

    pub fn from_seed(seed: [u8; 32]) -> Self {
        Self {
            secret: StaticSecret::from(seed),
        }
    }

    pub fn public_key(&self) -> EncryptionPublicKey {
        EncryptionPublicKey(X25519Public::from(&self.secret).to_bytes())
    }

    fn derive_wrap_key(&self, ephemeral_pub: &EncryptionPublicKey) -> [u8; 32] {
        let their_pub = X25519Public::from(ephemeral_pub.0);
        let shared = self.secret.diffie_hellman(&their_pub);
        Hash::digest_domain(KDF_DOMAIN, &[shared.as_bytes()]).0
    }
}

/// Encrypted symmetric DEK wrapped for a specific X25519 recipient.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, Debug)]
pub struct AuditorEnvelope {
    pub ephemeral_pub: EncryptionPublicKey,
    pub wrap_nonce: [u8; 12],
    pub wrapped_dek: Vec<u8>,
}

/// E2E encrypted prompt payload paired with recipient key-envelopes.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, Debug)]
pub struct EncryptedPayload {
    pub payload_hash: Hash,
    pub nonce: [u8; 12],
    pub ciphertext: Vec<u8>,
    pub worker_envelope: AuditorEnvelope,
    pub auditor_envelope: Option<AuditorEnvelope>,
}

fn wrap_dek(
    recipient_pub: &EncryptionPublicKey,
    dek: &[u8; 32],
) -> Result<AuditorEnvelope, CryptoError> {
    let eph_secret = StaticSecret::random_from_rng(OsRng);
    let eph_pub = EncryptionPublicKey(X25519Public::from(&eph_secret).to_bytes());
    let shared = eph_secret.diffie_hellman(&X25519Public::from(recipient_pub.0));
    let wrap_key = Hash::digest_domain(KDF_DOMAIN, &[shared.as_bytes()]).0;

    let cipher = ChaCha20Poly1305::new((&wrap_key).into());
    let mut wrap_nonce = [0u8; 12];
    OsRng.fill_bytes(&mut wrap_nonce);
    let wrapped_dek = cipher
        .encrypt(Nonce::from_slice(&wrap_nonce), dek.as_slice())
        .map_err(|_| CryptoError::EncryptionFailed)?;

    Ok(AuditorEnvelope {
        ephemeral_pub: eph_pub,
        wrap_nonce,
        wrapped_dek,
    })
}

fn unwrap_dek(
    recipient_kp: &EncryptionKeypair,
    envelope: &AuditorEnvelope,
) -> Result<[u8; 32], CryptoError> {
    let wrap_key = recipient_kp.derive_wrap_key(&envelope.ephemeral_pub);
    let cipher = ChaCha20Poly1305::new((&wrap_key).into());
    let raw = cipher
        .decrypt(
            Nonce::from_slice(&envelope.wrap_nonce),
            envelope.wrapped_dek.as_slice(),
        )
        .map_err(|_| CryptoError::DecryptionFailed)?;
    let dek: [u8; 32] = raw.try_into().map_err(|_| CryptoError::DecryptionFailed)?;
    Ok(dek)
}

/// Encrypts `plaintext` for the VRF-assigned worker and optionally seals a copy
/// of the DEK for a randomly selected spot-check auditor.
pub fn encrypt_for_worker_and_auditor(
    plaintext: &[u8],
    worker_pub: &EncryptionPublicKey,
    auditor_pub: Option<&EncryptionPublicKey>,
) -> Result<EncryptedPayload, CryptoError> {
    let mut dek = [0u8; 32];
    let mut nonce = [0u8; 12];
    OsRng.fill_bytes(&mut dek);
    OsRng.fill_bytes(&mut nonce);

    let cipher = ChaCha20Poly1305::new((&dek).into());
    let ciphertext = cipher
        .encrypt(Nonce::from_slice(&nonce), plaintext)
        .map_err(|_| CryptoError::EncryptionFailed)?;

    let worker_envelope = wrap_dek(worker_pub, &dek)?;
    let auditor_envelope = match auditor_pub {
        Some(pk) => Some(wrap_dek(pk, &dek)?),
        None => None,
    };

    Ok(EncryptedPayload {
        payload_hash: Hash::digest(plaintext),
        nonce,
        ciphertext,
        worker_envelope,
        auditor_envelope,
    })
}

fn decrypt_with_envelope(
    payload: &EncryptedPayload,
    recipient_kp: &EncryptionKeypair,
    envelope: &AuditorEnvelope,
) -> Result<Vec<u8>, CryptoError> {
    let dek = unwrap_dek(recipient_kp, envelope)?;
    let cipher = ChaCha20Poly1305::new((&dek).into());
    let plaintext = cipher
        .decrypt(
            Nonce::from_slice(&payload.nonce),
            payload.ciphertext.as_slice(),
        )
        .map_err(|_| CryptoError::DecryptionFailed)?;
    if Hash::digest(&plaintext) != payload.payload_hash {
        return Err(CryptoError::DecryptionFailed);
    }
    Ok(plaintext)
}

/// Decrypts an [`EncryptedPayload`] as the assigned GPU worker.
pub fn decrypt_as_worker(
    payload: &EncryptedPayload,
    worker_kp: &EncryptionKeypair,
) -> Result<Vec<u8>, CryptoError> {
    decrypt_with_envelope(payload, worker_kp, &payload.worker_envelope)
}

/// Decrypts an [`EncryptedPayload`] as the designated spot-check auditor.
pub fn decrypt_as_auditor(
    payload: &EncryptedPayload,
    auditor_kp: &EncryptionKeypair,
) -> Result<Vec<u8>, CryptoError> {
    let env = payload
        .auditor_envelope
        .as_ref()
        .ok_or(CryptoError::DecryptionFailed)?;
    decrypt_with_envelope(payload, auditor_kp, env)
}
