# Turing Chain Blood WASM SDK (`sdk/blood`)

Turing Chain pairs a **memory-safe, audited Rust L1 core** (`turing-crypto`, `turing-state`, `turing-consensus`, `turing-vm`) with **Blood** as its flagship effect-typed smart-contract and agent-policy language.

## Why Blood on Turing Chain?

Blockchain contracts must remain **100% deterministic**: never reading wall-clock time, OS randomness, or local filesystems. Blood's explicit `needs { ... }` and `fails { ... }` effect system makes side-effect boundaries visible at the type signature level, mapping directly onto `turing-vm`'s WASM host import namespace `"turing_effects"`:

| Blood Effect Operation | `turing-vm` Host Import |
| :--- | :--- |
| `Ledger::block_height()` | `turing_effects.block_height() -> u64` |
| `AgentGuard::agent_remaining_budget()` | `turing_effects.agent_remaining_budget() -> u64` |
| `Ledger::storage_write(k, v)` | `turing_effects.storage_write(k_ptr, k_len, v_ptr, v_len) -> i32` |
| `Ledger::storage_read(k, max)` | `turing_effects.storage_read(k_ptr, k_len, out_ptr, out_max) -> i32` |
| `Ledger::emit_event(msg)` | `turing_effects.emit_event(ptr, len) -> i32` |

## Honest Compiler Status Note

Blood is currently an **early pre-alpha** systems language without a 1.0 stability guarantee or formal compiler audit. For that reason:
- **All consensus, cryptography, balances, and Native Agent Account enforcement run strictly in audited Rust.**
- Blood contracts execute strictly inside `turing-vm`'s fuel-metered `wasmtime` sandbox with a 16 MiB memory cap and zero OS access.
- Until the upstream Blood compiler reaches 1.0, the reference `.blood` files serve as the target ABI specification alongside runnable WAT/WASM modules tested in `turing-vm` and `turing-state`.
