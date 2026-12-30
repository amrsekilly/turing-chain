//! Domain-separated binary BLAKE3 Merkle tree used for transactions,
//! state roots, and inference token/logit commitments.

use crate::keys::Hash;
use crate::CryptoError;
use serde::{Deserialize, Serialize};

const LEAF_DOMAIN: &[u8] = b"turing-merkle-leaf-v1";
const NODE_DOMAIN: &[u8] = b"turing-merkle-node-v1";

fn hash_leaf(leaf: &Hash) -> Hash {
    Hash::digest_domain(LEAF_DOMAIN, &[&leaf.0])
}

fn hash_pair(left: &Hash, right: &Hash) -> Hash {
    Hash::digest_domain(NODE_DOMAIN, &[&left.0, &right.0])
}

/// Computes the deterministic Merkle root of `leaves`.
/// An empty slice maps to `Hash::ZERO`.
pub fn merkle_root(leaves: &[Hash]) -> Hash {
    if leaves.is_empty() {
        return Hash::ZERO;
    }
    let mut level: Vec<Hash> = leaves.iter().map(hash_leaf).collect();
    while level.len() > 1 {
        let mut next = Vec::with_capacity(level.len().div_ceil(2));
        let mut i = 0;
        while i < level.len() {
            let left = level[i];
            let right = if i + 1 < level.len() {
                level[i + 1]
            } else {
                left
            };
            next.push(hash_pair(&left, &right));
            i += 2;
        }
        level = next;
    }
    level[0]
}

/// A single sibling step in a [`MerkleProof`].
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Debug)]
pub struct MerkleStep {
    pub sibling: Hash,
    pub sibling_is_left: bool,
}

/// Inclusion proof for a single leaf within a binary Merkle tree.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, Debug)]
pub struct MerkleProof {
    pub leaf: Hash,
    pub steps: Vec<MerkleStep>,
}

impl MerkleProof {
    /// Generates an inclusion proof for `leaves[index]`.
    pub fn generate(leaves: &[Hash], index: usize) -> Option<Self> {
        if index >= leaves.len() {
            return None;
        }
        let leaf = leaves[index];
        let mut level: Vec<Hash> = leaves.iter().map(hash_leaf).collect();
        let mut idx = index;
        let mut steps = Vec::new();
        while level.len() > 1 {
            let sibling_idx = if idx.is_multiple_of(2) {
                if idx + 1 < level.len() {
                    idx + 1
                } else {
                    idx
                }
            } else {
                idx - 1
            };
            steps.push(MerkleStep {
                sibling: level[sibling_idx],
                sibling_is_left: !idx.is_multiple_of(2),
            });
            let mut next = Vec::with_capacity(level.len().div_ceil(2));
            let mut i = 0;
            while i < level.len() {
                let left = level[i];
                let right = if i + 1 < level.len() {
                    level[i + 1]
                } else {
                    left
                };
                next.push(hash_pair(&left, &right));
                i += 2;
            }
            level = next;
            idx /= 2;
        }
        Some(Self { leaf, steps })
    }
}

/// Verifies a [`MerkleProof`] against `expected_root`.
pub fn verify_merkle_proof(proof: &MerkleProof, expected_root: &Hash) -> Result<(), CryptoError> {
    let mut current = hash_leaf(&proof.leaf);
    for step in &proof.steps {
        current = if step.sibling_is_left {
            hash_pair(&step.sibling, &current)
        } else {
            hash_pair(&current, &step.sibling)
        };
    }
    if current == *expected_root {
        Ok(())
    } else {
        Err(CryptoError::InvalidMerkleProof)
    }
}
