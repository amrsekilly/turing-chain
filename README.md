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
| **L1 Protocol Tax** | **`0%`** — monetization lives strictly in opt-in gateway/SaaS layer |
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
├── turing-node       # `turingd` (multi-node durable P2P node + REST API) & `turing-cli`
└── turing-gateway    # Durable `redb` OpenAI-compatible gateway, SSE streaming & `/dashboard`
sdk/
├── typescript/       # Zero-dependency `@turingchain/agent-sdk` (ESM + .d.ts + SSE)
├── python/           # Zero-dependency `turing-agent-sdk` (Python 3.9+ + SSE)
├── mcp/              # Zero-dependency `@turingchain/mcp-server` (Claude/Cursor/Antigravity)
└── blood/            # Flagship effect-typed Blood WASM smart contract interfaces & examples
deploy/               # Turnkey 3-validator public testnet Docker Compose + Caddy HTTPS + Fly.io
sim/                  # Pure Python 3 cryptoeconomic verifier & 10-year supply float simulator
site/                 # Interactive landing page, Explorer UI & Cloud Dashboard for turingchain.org
```

## Credibly-Neutral Monetization Model (No Stripe Required)

The base `TRNG` Layer-1 **never** enforces a founder tax, pre-mine, or hidden protocol diversion (`l1_protocol_tax_bps: 0`). Anyone can self-host `turingd` and `turing-gateway --operator-fee-bps 0` completely free.

Operators who run a hosted **Turing Cloud (`turing-gateway`)** monetize transparently on top with **zero Stripe requirement**:
- Drop-in OpenAI-compatible endpoints (`POST /v1/chat/completions` including **`stream: true` SSE**, `GET /v1/models`) returning verifiable `turing_verification` proofs and real **Ollama / vLLM** answers (`--inference-backend openai`).
- **Durable `redb` ACID storage** for API keys, micro-USD balances, revenue totals, idempotent top-ups, and guardrail alerts — plus a built-in web UI at **`/dashboard`**.
- **Permissionless on-chain `TRNG` deposits** (`POST /v1/billing/topup/trng`) verified directly against `turingd`, plus Egypt-friendly local credit rails (`POST /v1/admin/credits` supporting `instapay`, `usdc`, `paymob`, `trng`, and `manual`).
- Configurable opt-in routing margin (`--operator-fee-bps 500` = `5%`, capped at `25%`) disclosed on every response via `turing_billing` and `X-Turing-Operator-Fee-*` headers.

## 5-Line Agent Guardrails SDKs

**TypeScript / ESM (`sdk/typescript/`):**

```js
import { TuringAgentClient } from "@turingchain/agent-sdk";

const turing = new TuringAgentClient({ baseUrl: "http://127.0.0.1:8787", apiKey: "tg_dev_demo_key" });
const agent = await turing.createAgent({ maxPerTxTrng: 5, maxPerWindowTrng: 10 });
const reply = await turing.chatCompletion({ model: "qwen-2.5-32b-q4", prompt: "Summarize this contract", agentAddress: agent.agent_address });
console.log(reply.choices[0].message.content, reply.turing_verification.logit_merkle_root);
```

**Python 3.9+ (`sdk/python/`):**

```python
from turing_agent import TuringAgentClient

turing = TuringAgentClient(base_url="http://127.0.0.1:8787", api_key="tg_dev_demo_key")
agent = turing.create_agent(max_per_tx_trng=5.0, max_per_window_trng=10.0)
reply = turing.chat_completion(model="qwen-2.5-32b-q4", prompt="Summarize this contract", agent_address=agent["agent_address"])
print(reply["choices"][0]["message"]["content"], reply["turing_verification"]["logit_merkle_root"])
```

## Quickstart

### Option A: One-Command 3-Node Docker Testnet (+ Explorer & AI Gateway)

```bash
docker compose up --build
# Live Block Explorer & Native Agent Wallet: http://127.0.0.1:8545/
# OpenAI-Compatible Verifiable AI Gateway:  http://127.0.0.1:8787/v1
```

### Option B: Prebuilt Release Binaries

Download `turingd` + `turing-cli` + `turing-gateway` archives with `SHA256SUMS.txt` from [GitHub Releases](https://github.com/amrsekilly/turing-chain/releases) (`linux-x86_64` and `macos-arm64`).

### Option C: Build From Source

```bash
# Run all unit & integration tests across all 11 Rust crates
cargo test --workspace

# Run the live zero-mock end-to-end protocol demo & decentralized 4-validator BFT demo
cargo run --bin turing-cli -- demo-e2e
cargo run --bin turing-cli -- bft-demo

# Client-side Ed25519 wallet (keys stay strictly local)
cargo run --bin turing-cli -- wallet keygen --out my.wallet.json
cargo run --bin turing-cli -- wallet balance --address trng1...

# Start a durable leader node & open http://127.0.0.1:8545/ for the Live Explorer
cargo run --bin turingd -- --role leader --data-dir .turing-n1 --listen 127.0.0.1:8545 --p2p-listen 127.0.0.1:9001

# Optional: wire real local Ollama / vLLM inference!
cargo run --bin turingd -- --role leader --inference-backend openai --inference-host 127.0.0.1:11434 --inference-model qwen2.5:7b

# In a second terminal, start the durable gateway & open http://127.0.0.1:8787/dashboard
cargo run --bin turing-gateway -- --listen 127.0.0.1:8787 --node-url http://127.0.0.1:8545 --data-dir .turing-gw --operator-fee-bps 500

# Verify TS SDK (incl. SSE streaming), Python SDK (incl. SSE streaming), and MCP Server
node sdk/typescript/test_sdk.mjs
python3 sdk/python/test_sdk.py
node sdk/mcp/test_mcp.mjs

# Verify cryptoeconomic invariants & 10-year supply float trajectories
python3 sim/turing_econ_sim.py --verify
```

## Status

`v0.5.0` ships durable `redb` gateway storage, a built-in Developer & Operator `/dashboard`, OpenAI SSE streaming (`stream: true`), live Ollama/vLLM backend support, permissionless `TRNG` & Egypt-friendly local payment rails (**no Stripe required**), decentralized multi-validator TCP P2P BFT consensus, a client-side Ed25519 CLI wallet, a turnkey public testnet deployment stack (`deploy/`), and a zero-dependency MCP server (`sdk/mcp/`) — while keeping the base `TRNG` Layer-1 100% pure (`0%` pre-mine, `0%` founder tax). It has **not** undergone third-party mainnet security audits yet — see [SECURITY.md](./SECURITY.md) and Section 9 of [WHITEPAPER.md](./WHITEPAPER.md).
