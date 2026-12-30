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
├── turing-economics  # Immutable 21M cap, BME, scarcity-scaled burn floor, Blind VRF & slashing math
├── turing-vm         # Fuel-metered sandboxed WASM VM & Blood `turing_effects` host ABI
├── turing-state      # Deterministic STF enforcing policies, audits, slashing, governance & WASM
├── turing-consensus  # Decoupled 2-phase BFT, QuorumCert verification, equivocation, 4-node cluster
├── turing-storage    # Durable ACID `redb` block, hash/tx index & state snapshot persistence
├── turing-p2p        # Authenticated TCP P2P gossip, QuorumCert replay & catch-up block sync
├── turing-worker     # Fixed-point bit-exact reference transformer + Ollama/vLLM OpenAI adapter
└── turing-node       # `turingd` (multi-node durable P2P node + REST API) & `turing-cli`
sdk/blood/            # Flagship effect-typed Blood WASM smart contract interfaces & examples
sim/                  # Pure Python 3 cryptoeconomic verifier & 10-year supply float simulator
site/                 # Interactive landing page for turingchain.org
```

## Quickstart

### Option A: One-Command 3-Node Docker Testnet (+ Live Explorer)

```bash
docker compose up --build
# Open the Live Block Explorer & Native Agent Wallet at:
# http://127.0.0.1:8545/
```

### Option B: Prebuilt Release Binaries

Download `turingd` + `turing-cli` archives with `SHA256SUMS.txt` from [GitHub Releases](https://github.com/amrsekilly/turing-chain/releases) (`linux-x86_64` and `macos-arm64`).

### Option C: Build From Source

```bash
# Run all unit & integration tests across all 10 Rust crates
cargo test --workspace

# Run the live zero-mock end-to-end protocol demo
cargo run --bin turing-cli -- demo-e2e

# Run the multi-node TCP P2P gossip, ACID restart & catch-up sync demo
cargo run --bin turing-cli -- p2p-demo

# Start a durable leader node & open http://127.0.0.1:8545/ for the Live Explorer
cargo run --bin turingd -- --role leader --data-dir .turing-n1 --listen 127.0.0.1:8545 --p2p-listen 127.0.0.1:9001

# Start a syncing replica node on a second process
cargo run --bin turingd -- --role replica --data-dir .turing-n2 --listen 127.0.0.1:8546 --p2p-listen 127.0.0.1:9002 --peers 127.0.0.1:9001

# Verify cryptoeconomic invariants & 10-year supply float trajectories
python3 sim/turing_econ_sim.py --verify
```

## Status

`v0.3.0` adds the built-in **Live Web Block Explorer & On-Chain Native Agent Wallet UI** (`http://127.0.0.1:8545/` and `https://turingchain.org/explorer.html`), a 1-command **3-node Docker Compose testnet**, and automated **GitHub Releases** for Linux & macOS — on top of durable ACID `redb` storage, Ed25519-authenticated TCP P2P networking, and the scarcity-scaled supply float curve. It has **not** undergone third-party mainnet security audits yet — see [SECURITY.md](./SECURITY.md) and Section 9 of [WHITEPAPER.md](./WHITEPAPER.md).
