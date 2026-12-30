# Turing Chain (`TRNG`)

> **Fair-launch sovereign Layer-1 cryptocurrency for verifiable AI compute and autonomous AI agent money.**  
> **Website:** [turingchain.org](https://turingchain.org) · **Whitepaper:** [WHITEPAPER.md](./WHITEPAPER.md) · **License:** MIT OR Apache-2.0

[![CI](https://github.com/amrsekilly/turing-chain/actions/workflows/ci.yml/badge.svg)](https://github.com/amrsekilly/turing-chain/actions/workflows/ci.yml)

---

## Core Design

| Property | Specification |
| :--- | :--- |
| **Hard Supply Cap** | `21,000,000 TRNG` (`1 TRNG = 10⁹ ops`, immutable) |
| **Genesis Pre-Mine** | **`0%`** — 0% VC, 0% founder treasury, 0 circulating at Block 0 |
| **Launch Mechanism** | Phase 0 permissionless Proof-of-Useful-Compute bootstrap → Phase 1 Decoupled BFT |
| **Consensus** | Fast two-phase BFT with Ed25519 `QuorumCert`s (`> 2/3` stake) & equivocation proofs |
| **Coin Issuance** | 100% earned via verified open-weight AI inference (BME + Blind VRF + Fee-Burn Floor) |
| **Anti-Cheat** | Random VRF spot-check audits + 50× collateral slashing (50% burned, 50% auditor bounty) |
| **Flagship Primitive** | **Native Agent Accounts** (spending caps, windows, allowlists, expiry, instant kill-switch) |
| **Privacy** | Off-chain E2E encrypted prompts (`X25519` + `ChaCha20-Poly1305`) + opt-in TEE tier |
| **Governance** | Bicameral operational updates (Stakers **AND** Active GPU Workers + timelock) |
| **Smart Contracts** | Fuel-metered WASM VM (`wasmtime`) + **Blood** `turing_effects` SDK |

---

## Workspace Architecture

```
crates/
├── turing-crypto     # Ed25519, BLAKE3, deterministic VRF, Merkle trees, X25519+ChaCha20-Poly1305
├── turing-types      # Agent Accounts, Compute Jobs, GovAction, Blocks, Canonical Genesis (0% pre-mine)
├── turing-economics  # Immutable 21M cap, BME, Blind VRF routing, fee-burn floor, slashing math
├── turing-vm         # Fuel-metered sandboxed WASM VM & Blood `turing_effects` host ABI
├── turing-state      # Deterministic STF enforcing policies, audits, slashing, governance & WASM
├── turing-consensus  # Decoupled 2-phase BFT, QuorumCert verification, equivocation, 4-node cluster
├── turing-worker     # Fixed-point bit-exact reference transformer + Ollama/vLLM OpenAI adapter
└── turing-node       # `turingd` (local 4-node devnet + HTTP API) & `turing-cli`
sdk/blood/            # Flagship effect-typed Blood WASM smart contract interfaces & examples
sim/                  # Pure Python 3 cryptoeconomic verifier & 10-year supply simulator
site/                 # Minimalist static landing page for turingchain.org
```

## Quickstart

```bash
# Run all unit & integration tests across all 8 Rust crates
cargo test --workspace

# Run the live zero-mock end-to-end protocol demo
cargo run --bin turing-cli -- demo-e2e

# Inspect canonical zero-premine Genesis Block 0
cargo run --bin turing-cli -- genesis

# Start the local 4-validator BFT devnet + JSON REST API on http://127.0.0.1:8545
cargo run --bin turingd

# Verify cryptoeconomic invariants & 10-year supply trajectories
python3 sim/turing_econ_sim.py --verify
```

## Status

`v0.1.0` is a tested, open-source reference implementation released under MIT/Apache-2.0 for public peer review and testnet evolution. It has **not** undergone third-party mainnet security audits yet — see [SECURITY.md](./SECURITY.md) and Section 9 of [WHITEPAPER.md](./WHITEPAPER.md) before running in production.
