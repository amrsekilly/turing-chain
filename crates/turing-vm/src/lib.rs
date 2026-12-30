//! Sandboxed, fuel-metered WebAssembly VM for Turing Chain.
//!
//! Exposes the `turing_effects` host import ABI designed to map cleanly onto
//! Blood's explicit effect system (`needs { Ledger, AgentGuard }`), while
//! blocking all filesystem, network, clock, and nondeterministic host access.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use thiserror::Error;
use wasmtime::{Caller, Config, Engine, Linker, Module, Store, StoreLimits, StoreLimitsBuilder};

/// Maximum linear memory a single contract invocation may grow to (16 MiB).
pub const MAX_CONTRACT_MEMORY_BYTES: usize = 16 * 1024 * 1024;
/// Maximum size in bytes of a single storage key or value.
pub const MAX_STORAGE_ITEM_BYTES: usize = 64 * 1024;

#[derive(Debug, Error)]
pub enum VmError {
    #[error("failed to initialize WASM engine: {0}")]
    EngineInit(String),
    #[error("invalid or unsupported WASM module: {0}")]
    InvalidModule(String),
    #[error("entry function `{0}` not found or wrong signature (expected () -> i32)")]
    EntryNotFound(String),
    #[error("contract execution trapped (possibly out of fuel): {0}")]
    Trap(String),
}

/// Deterministic host environment injected into each WASM contract invocation.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct HostState {
    pub block_height: u64,
    pub agent_remaining_budget: u64,
    pub storage: BTreeMap<Vec<u8>, Vec<u8>>,
    pub events: Vec<String>,
}

struct StoreData {
    host: HostState,
    limits: StoreLimits,
}

/// Result returned from a successful metered WASM call.
#[derive(Clone, Debug)]
pub struct VmExecResult {
    pub return_code: i32,
    pub fuel_consumed: u64,
    pub updated_state: HostState,
}

/// Reusable deterministic WASM execution engine backed by Wasmtime.
pub struct WasmVm {
    engine: Engine,
}

impl WasmVm {
    pub fn new() -> Result<Self, VmError> {
        let mut config = Config::new();
        config.consume_fuel(true);
        config.wasm_threads(false);
        config.wasm_simd(false);
        config.wasm_relaxed_simd(false);
        let engine = Engine::new(&config).map_err(|e| VmError::EngineInit(e.to_string()))?;
        Ok(Self { engine })
    }

    /// Executes `entry_fn() -> i32` inside a deterministic fuel-metered sandbox.
    pub fn execute_wasm(
        &self,
        wasm_bytes: &[u8],
        entry_fn: &str,
        fuel_limit: u64,
        host_state: HostState,
    ) -> Result<VmExecResult, VmError> {
        let module = Module::new(&self.engine, wasm_bytes)
            .map_err(|e| VmError::InvalidModule(e.to_string()))?;

        let limits = StoreLimitsBuilder::new()
            .memory_size(MAX_CONTRACT_MEMORY_BYTES)
            .tables(2)
            .instances(1)
            .build();

        let mut store = Store::new(
            &self.engine,
            StoreData {
                host: host_state,
                limits,
            },
        );
        store.limiter(|d| &mut d.limits);
        store
            .set_fuel(fuel_limit)
            .map_err(|e| VmError::EngineInit(e.to_string()))?;

        let mut linker = Linker::<StoreData>::new(&self.engine);

        linker
            .func_wrap(
                "turing_effects",
                "block_height",
                |caller: Caller<'_, StoreData>| -> u64 { caller.data().host.block_height },
            )
            .map_err(|e| VmError::EngineInit(e.to_string()))?;

        linker
            .func_wrap(
                "turing_effects",
                "agent_remaining_budget",
                |caller: Caller<'_, StoreData>| -> u64 {
                    caller.data().host.agent_remaining_budget
                },
            )
            .map_err(|e| VmError::EngineInit(e.to_string()))?;

        linker
            .func_wrap(
                "turing_effects",
                "storage_write",
                |mut caller: Caller<'_, StoreData>,
                 key_ptr: u32,
                 key_len: u32,
                 val_ptr: u32,
                 val_len: u32|
                 -> i32 {
                    if (key_len as usize) > MAX_STORAGE_ITEM_BYTES
                        || (val_len as usize) > MAX_STORAGE_ITEM_BYTES
                    {
                        return -1;
                    }
                    let Some(mem) = caller.get_export("memory").and_then(|e| e.into_memory())
                    else {
                        return -2;
                    };
                    let data = mem.data(&caller);
                    let Some(key) = slice_mem(data, key_ptr, key_len) else {
                        return -3;
                    };
                    let Some(val) = slice_mem(data, val_ptr, val_len) else {
                        return -3;
                    };
                    let key_vec = key.to_vec();
                    let val_vec = val.to_vec();
                    caller.data_mut().host.storage.insert(key_vec, val_vec);
                    0
                },
            )
            .map_err(|e| VmError::EngineInit(e.to_string()))?;

        linker
            .func_wrap(
                "turing_effects",
                "storage_read",
                |mut caller: Caller<'_, StoreData>,
                 key_ptr: u32,
                 key_len: u32,
                 out_ptr: u32,
                 out_max: u32|
                 -> i32 {
                    let Some(mem) = caller.get_export("memory").and_then(|e| e.into_memory())
                    else {
                        return -2;
                    };
                    let key_vec = {
                        let data = mem.data(&caller);
                        let Some(key) = slice_mem(data, key_ptr, key_len) else {
                            return -3;
                        };
                        key.to_vec()
                    };
                    let Some(val) = caller.data().host.storage.get(&key_vec).cloned() else {
                        return -4; // not found
                    };
                    let to_copy = val.len().min(out_max as usize);
                    let start = out_ptr as usize;
                    let end = start.saturating_add(to_copy);
                    let data_mut = mem.data_mut(&mut caller);
                    if end > data_mut.len() {
                        return -5;
                    }
                    data_mut[start..end].copy_from_slice(&val[..to_copy]);
                    to_copy as i32
                },
            )
            .map_err(|e| VmError::EngineInit(e.to_string()))?;

        linker
            .func_wrap(
                "turing_effects",
                "emit_event",
                |mut caller: Caller<'_, StoreData>, ptr: u32, len: u32| -> i32 {
                    if (len as usize) > MAX_STORAGE_ITEM_BYTES {
                        return -1;
                    }
                    let Some(mem) = caller.get_export("memory").and_then(|e| e.into_memory())
                    else {
                        return -2;
                    };
                    let event_str = {
                        let data = mem.data(&caller);
                        let Some(bytes) = slice_mem(data, ptr, len) else {
                            return -3;
                        };
                        String::from_utf8_lossy(bytes).into_owned()
                    };
                    caller.data_mut().host.events.push(event_str);
                    0
                },
            )
            .map_err(|e| VmError::EngineInit(e.to_string()))?;

        let instance = linker
            .instantiate(&mut store, &module)
            .map_err(|e| VmError::InvalidModule(e.to_string()))?;

        let func = instance
            .get_typed_func::<(), i32>(&mut store, entry_fn)
            .map_err(|_| VmError::EntryNotFound(entry_fn.to_string()))?;

        let return_code = func
            .call(&mut store, ())
            .map_err(|e| VmError::Trap(e.to_string()))?;

        let remaining_fuel = store.get_fuel().unwrap_or(0);
        let fuel_consumed = fuel_limit.saturating_sub(remaining_fuel);
        let updated_state = store.into_data().host;

        Ok(VmExecResult {
            return_code,
            fuel_consumed,
            updated_state,
        })
    }
}

fn slice_mem(data: &[u8], ptr: u32, len: u32) -> Option<&[u8]> {
    let start = ptr as usize;
    let end = start.checked_add(len as usize)?;
    data.get(start..end)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wasm_contract_writes_storage_and_emits_event() {
        let wat = r#"
        (module
          (import "turing_effects" "block_height" (func $height (result i64)))
          (import "turing_effects" "storage_write" (func $write (param i32 i32 i32 i32) (result i32)))
          (import "turing_effects" "emit_event" (func $emit (param i32 i32) (result i32)))
          (memory (export "memory") 1)
          (data (i32.const 0) "escrow_ok")
          (data (i32.const 16) "locked")
          (data (i32.const 32) "agent:escrow:active")
          (func (export "run") (result i32)
            (drop (call $write (i32.const 0) (i32.const 9) (i32.const 16) (i32.const 6)))
            (drop (call $emit (i32.const 32) (i32.const 19)))
            (i32.wrap_i64 (call $height))
          )
        )
        "#;
        let wasm = wat::parse_str(wat).unwrap();
        let vm = WasmVm::new().unwrap();
        let host = HostState {
            block_height: 42,
            agent_remaining_budget: 1_000,
            ..Default::default()
        };
        let res = vm.execute_wasm(&wasm, "run", 100_000, host).unwrap();
        assert_eq!(res.return_code, 42);
        assert!(res.fuel_consumed > 0);
        assert_eq!(
            res.updated_state.storage.get(b"escrow_ok".as_slice()),
            Some(&b"locked".to_vec())
        );
        assert_eq!(res.updated_state.events, vec!["agent:escrow:active"]);
    }

    #[test]
    fn infinite_loop_contract_runs_out_of_fuel() {
        let wat = r#"
        (module
          (func (export "spin") (result i32)
            (loop $l
              (br $l)
            )
            (i32.const 0)
          )
        )
        "#;
        let wasm = wat::parse_str(wat).unwrap();
        let vm = WasmVm::new().unwrap();
        let err = vm
            .execute_wasm(&wasm, "spin", 10_000, HostState::default())
            .unwrap_err();
        assert!(matches!(err, VmError::Trap(_)));
    }
}
