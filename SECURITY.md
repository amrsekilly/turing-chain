# Security Policy

## Scope & Status

Turing Chain `v0.1.0` is an experimental, open-source reference implementation under active development. **Do not secure real-world value on devnet binaries.**

## Reporting Vulnerabilities

If you discover a consensus flaw, cryptographic issue, economics exploit (e.g., profitable wash-compute or slashing bypass), or sandbox escape in `turing-vm`:

1. Please **do not** open a public issue with exploit details before triage.
2. Open a private GitHub Security Advisory on `amrsekilly/turing-chain` (or reach out via `security@turingchain.org` once configured).
3. Include a minimal reproducing test case (ideally a `cargo test` snippet or `sim/turing_econ_sim.py` scenario).

## Known v0.1 Upgrade Items Before Mainnet

- Upgrade deterministic Ed25519 VRF wrapper to RFC 9381 `ECVRF-EDWARDS25519-SHA512-ELL2`.
- Add hardware vendor attestation certificate-chain validation for `TeeQuote`.
- Add libp2p transport authentication, rate limiting, and persistent authenticated state storage.
- Independent third-party audit of all Rust crates prior to Genesis Mainnet.
