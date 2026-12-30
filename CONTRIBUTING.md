# Contributing to Turing Chain

Thank you for helping build credibly neutral, verifiable AI-native money.

## Local Checks (Required for PRs)

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo run --bin turing-cli -- demo-e2e
python3 sim/turing_econ_sim.py --verify
```

## Protocol Invariants

Never open a PR that:
- Breaks the immutable `21,000,000 TRNG` hard cap.
- Adds insider pre-mines, founder taxes, or governance variants able to mint coins.
- Introduces nondeterminism (wall-clock, OS RNG, floating-point drift) into `turing-state` or `turing-vm`.
- Commits private keys, `.env` files, or credentials.
