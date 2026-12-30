# Turing Chain (`TRNG`): Fair-Launch Verifiable Compute & Native Agent Money

**Domain:** https://turingchain.org  
**Repository:** https://github.com/amrsekilly/turing-chain  
**Version:** 0.1.0 (Genesis Reference Specification)  
**Ticker:** `TRNG` (`1 TRNG = 1,000,000,000 ops`)  
**Hard Supply Cap:** `21,000,000 TRNG` (immutable in protocol code)  
**Genesis Pre-Mine:** `0%` (0% VC, 0% founder/team treasury, 0 circulating at Block 0)

---

## Abstract

Bitcoin proved that permissionless, credibly neutral digital money could exist without central intermediaries. Yet Bitcoin's Proof-of-Work converts electricity solely into discarded hashes, and existing blockchains lack protocol-level safeguards for autonomous AI agents interacting with money.

**Turing Chain (`TRNG`)** is a sovereign Layer-1 cryptocurrency engineered for the AI and machine economy. It preserves Bitcoin's iconic **zero-premine fair launch** and **21,000,000 hard supply cap**, while introducing four interlocking breakthroughs:

1. **Decoupled BFT Consensus + Proof-of-Useful-Compute Issuance:** Fast BFT/PoS validators finalize blocks in sub-second finality for transaction fees, while **100% of newly minted `TRNG`** is earned exclusively by GPU/compute workers proving deterministic open-weight AI inference.
2. **Anti-Wash-Compute Burn-and-Mint Equilibrium (BME):** Blind VRF worker routing plus a mandatory fee-burn floor ensures self-submitted fake AI jobs are mathematically negative expected value — even for an adversary controlling 100% of active GPU stake.
3. **Native Agent Accounts:** Protocol-enforced spending caps, resetting time-window limits, recipient allowlists, model allowlists, expiry heights, and instant owner kill-switches neutralize prompt-injection wallet drains directly inside the L1 state machine.
4. **Hybrid Privacy + Fuel-Metered WASM (`turing_effects` ABI):** Prompts stay off-chain E2E encrypted (`X25519` + `ChaCha20-Poly1305`) with sealed auditor key-envelopes for random VRF spot-checks, while developers write deterministic contracts using **Blood**'s explicit effect system inside a sandboxed `wasmtime` VM.

---

## 1. Architecture Overview

```mermaid
flowchart LR
    A[Autonomous AI Agent / User] -->|Signed Tx + Policy Check| B[Decoupled BFT Validators]
    B -->|Sub-second QuorumCert| C[Deterministic State Machine]
    C -->|Blind VRF Assignment| D[Staked GPU Worker Pool]
    A -.->|E2E Encrypted Prompt Off-Chain| D
    D -->|Output Hash + Logit Merkle Root| C
    C -->|Random VRF Spot-Check| E[Independent Auditor Node]
    E -->|Match: Mint BME + Pay| C
    E -->|Mismatch: Slash 50% Burn / 50% Bounty| C
    C -->|turing_effects ABI| F[Sandboxed WASM VM / Blood]
```

## 2. Genesis & Bitcoin-Inspired Fair Launch

Block 0 embeds a verifiable public timestamp headline (mirroring Bitcoin's 2009 Genesis Block):

> `"Turing Chain Genesis — 2026-12-30 — Verifiable Useful Compute & Autonomous Agent Money (turingchain.org)"`

- **Initial Supply:** `0.000000000 TRNG`
- **Insider / VC / Founder Allocation:** `0%`
- **Phase 0 (Genesis Bootstrap):** Permissionless Proof-of-Useful-Compute challenges let any participant with a CPU/GPU earn initial `TRNG` (`250 TRNG` per verified proof) and auto-enroll into the initial validator quorum and GPU pool.
- **Phase 1+ (Decoupled Mainnet):** Once minimum bootstrap quorum is met, BFT finality takes over block ordering permanently while all future coin issuance flows solely through verified AI compute jobs.

## 3. Verifiable Useful Compute (v1)

Arbitrary GPU floating-point kernels exhibit nondeterminism across hardware. v1 therefore standardizes **deterministic open-weight LLM inference and embeddings** (e.g., `llama-3.3-70b-q4`, `qwen-2.5-32b-q4`, `deepseek-r1-32b-q4`, `bge-large-en-v1.5`) with:
- Pinned model weight digests and deterministic container runtime hashes.
- Fixed deterministic seed and greedy decoding (`temperature = 0.0`).
- Per-step quantized **logit Merkle roots** (`BLAKE3`) committed on-chain so lazy model substitution fails audit on the very first divergent token.

The reference crate `turing-worker` provides both a **bit-exact fixed-point `i64` transformer** (zero floating-point drift across `arm64`/`x86_64`) and an `OpenAiCompatibleBackend` adapter for local Ollama / vLLM / llama.cpp nodes.

### Tiered Verification
- **`OptimisticAudited` (Default):** Fast acceptance backed by random VRF spot-checks (`p_audit >= 5%`, default `10%`) and heavy collateral slashing (`S >= 25x`, default `50x` job budget).
- **`TeeAttested` (Opt-in):** Hardware enclave attestation quotes (NVIDIA H100/B200 CC, Intel TDX) for confidential high-stakes workloads.
- **`ZkVerified` (Opt-in):** Zero-knowledge ML proofs for supported compact/quantized models.

## 4. Monetary Policy & Anti-Wash-Compute Proofs

Let $B$ be the mandatory burned fee floor for a job, $s \le 0.80$ be `max_subsidy_to_burn_bps / 10_000`, and $R_e$ be the remaining geometric epoch emission cap:

$$E_e = \frac{21{,}000{,}000}{2^{e+1}}$$

$$M = \min\!\left(s \cdot B,\; R_e,\; C_{\max} - M_{\text{total}}\right)$$

$$\Delta S = M - B \le (s - 1) B < 0$$

### Theorem 1 — Unprofitability of Wash-Compute Farming
Even if an attacker controls fraction $\alpha \in [0, 1]$ of all staked GPU capacity (and even at $\alpha = 1$), self-submitting fake jobs yields:

$$\mathbb{E}[\text{profit}] = \alpha M - B \le (0.80\alpha - 1) B < 0$$

### Theorem 2 — Unprofitability of Lazy/Dishonest Execution
Under default audit rate $p = 0.10$ and slash multiplier $k = 50$ on a job of budget $J$:

$$\mathbb{E}[\text{cheat}] \le J - p \cdot k \cdot J = J(1 - 5.0) = -4J < 0$$

Slashed collateral is split **50% burned** (permanently tightening supply) and **50% paid as bounty** to the honest VRF auditor, while the requester's unburned escrow is refunded.

### Hard Supply & Healthy Float Guarantee
Because $\sum_{e=0}^{\infty} E_e = 21{,}000{,}000\text{ TRNG}$ and every mint checks `MAX_SUPPLY_OPS - total_minted`, the protocol can **never** exceed 21,000,000 TRNG.

To prevent extreme long-term AI demand from burning circulating money supply down to zero, v0.2 pairs a **2,100,000 TRNG fair-launch Phase 0 float** (10% of the 21M cap, 0% pre-mine) with a **cubic scarcity-scaled burn floor**:

$$B_{\text{eff}}(S) = \max\!\left(1\text{ op},\; B_0 \cdot \left(\frac{\min(S,\, S_{\text{target}})}{S_{\text{target}}}\right)^3\right)$$

Because the subsidy cap $M \le 0.80 \cdot B_{\text{eff}}(S)$ scales alongside it, wash-compute EV remains strictly negative at **every** scarcity level while keeping circulating supply smoothly liquid across Low, Medium, and High 10-year adoption scenarios.

## 5. Native Agent Accounts

Smart-contract wallets introduce extra attack surface and gas overhead. Turing Chain makes **Agent Accounts** first-class state objects with protocol-enforced guardrails:
- `max_per_tx`: single-transaction spend cap.
- `max_per_window` + `window_blocks`: resetting cumulative rate limit.
- `allowed_recipients` & `allowed_models`: strict capability allowlists.
- `expires_at_height`: automatic key expiry.
- `frozen`: single-transaction instant owner kill-switch.

If an autonomous AI agent is prompt-injected into sending funds to an attacker or exceeding its budget, the **L1 state machine rejects the transaction before state changes**.

## 6. Hybrid Privacy Tiers

Raw prompts never touch the blockchain. Under `StandardEncryptedP2P`:
1. Requester generates a fresh 256-bit symmetric Data Encryption Key (`DEK`).
2. Prompt is encrypted via `ChaCha20-Poly1305`.
3. `DEK` is wrapped separately via `X25519` ECDH + BLAKE3 KDF for the **VRF-assigned worker** and (when audited) the **VRF-selected auditor**.
4. Only `payload_hash` and execution commitments are recorded on-chain.

Under `ConfidentialTee`, execution runs inside hardware confidential computing enclaves so not even the GPU host can inspect the prompt.

## 7. Bicameral Operational Governance

Core monetary rules (`MAX_SUPPLY_OPS`, burn formula, hard anti-wash ceilings) are **immutable** — the Rust `GovAction` enum contains no variant capable of altering them.

Operational upgrades (`RegisterModel`, `DeprecateModel`, `UpdateAuditRateBps`, `UpdateFeeBurnFloor`) require:
- **Chamber 1 (Token Stakers):** $\ge 50\%$ quorum and $> 50\%$ YES by staked validator weight.
- **Chamber 2 (Active GPU Workers):** $\ge 50\%$ quorum and $> 50\%$ YES by staked active worker weight.
- **Mandatory Timelock:** Delay blocks before execution.

## 8. Execution & Blood WASM SDK

The core node is written in memory-safe **Rust** using audited cryptography (`ed25519-dalek`, `blake3`, `x25519-dalek`, `chacha20poly1305`). Optional smart contracts run inside `wasmtime` with deterministic fuel metering, disabled threads/SIMD, and a 16 MiB memory cap.

**Blood** serves as the flagship effect-typed contract language via the `turing_effects` host import namespace (`needs { Ledger, AgentGuard, ComputeOracle }`), making nondeterministic side effects impossible to hide in contract signatures.

## 9. Honest v0.2 Security Disclosures & Mainnet Roadmap

**Shipped in v0.2.0:**
- Durable ACID `redb` block, state-snapshot, and hash/tx index storage (`turing-storage`).
- Ed25519-authenticated TCP P2P gossip, `QuorumCert` verification on receipt, and automatic catch-up block sync (`turing-p2p`).
- Scarcity-scaled burn floor and verified 10-year healthy circulating float (`turing-economics` + `sim/turing_econ_sim.py`).

**Remaining before Mainnet Launch:**
1. Upgrade deterministic Ed25519 VRF wrapper to **RFC 9381 `ECVRF-EDWARDS25519-SHA512-ELL2`**.
2. Upgrade custom TCP framing to encrypted Noise/libp2p transport with peer reputation and rate limiting.
3. Integrate vendor certificate-chain verification for NVIDIA H100/B200 CC and Intel TDX attestation quotes (`TeeQuote`).
4. Complete third-party cryptographic and consensus security audits plus a 60-day open Incentivized Compute Testnet.

## 10. License

Dual-licensed under **MIT** and **Apache-2.0**.
