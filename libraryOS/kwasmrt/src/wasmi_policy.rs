#![cfg(feature = "wasmi-runtime")]

extern crate alloc;

use abi::wasm_policy::{MemPolicyV1, SchedPlanV1};
use core::mem::size_of;
use wasmi::{Engine, Linker, Module, Store, TypedFunc};

#[derive(Debug)]
pub enum WasmPolicyError {
    Wasmi(wasmi::Error),
    MissingExport(&'static str),
    SliceOutOfBounds,
    InvalidStructSize { expected: usize, got: usize },
}

impl From<wasmi::Error> for WasmPolicyError {
    fn from(value: wasmi::Error) -> Self {
        WasmPolicyError::Wasmi(value)
    }
}

fn instantiate(wasm: &[u8]) -> Result<(Store<()>, wasmi::Instance), WasmPolicyError> {
    let engine = Engine::default();
    let module = Module::new(&engine, wasm)?;
    let linker = Linker::new(&engine);
    let mut store = Store::new(&engine, ());
    let instance = linker.instantiate(&mut store, &module)?.start(&mut store)?;
    Ok((store, instance))
}

pub fn policy_version(wasm: &[u8]) -> Result<u32, WasmPolicyError> {
    let (mut store, instance) = instantiate(wasm)?;
    let func: TypedFunc<(), u32> = instance
        .get_typed_func(&mut store, "wasm_policy_version")
        .map_err(WasmPolicyError::Wasmi)?;
    Ok(func.call(&mut store, ()).map_err(WasmPolicyError::Wasmi)?)
}

pub fn extract_sched_plan(wasm: &[u8], pid: u32) -> Result<SchedPlanV1, WasmPolicyError> {
    let (mut store, instance) = instantiate(wasm)?;
    let memory = instance
        .get_memory(&mut store, "memory")
        .ok_or(WasmPolicyError::MissingExport("memory"))?;

    let ptr_func: TypedFunc<u32, i32> = instance
        .get_typed_func(&mut store, "get_sched_plan_ptr")
        .map_err(WasmPolicyError::Wasmi)?;
    let len_func: TypedFunc<(), i32> = instance
        .get_typed_func(&mut store, "get_sched_plan_len")
        .map_err(WasmPolicyError::Wasmi)?;

    let len = len_func
        .call(&mut store, ())
        .map_err(WasmPolicyError::Wasmi)? as usize;
    let ptr = ptr_func
        .call(&mut store, pid)
        .map_err(WasmPolicyError::Wasmi)? as u32 as usize;

    let data = memory
        .data(&store)
        .get(ptr..ptr.saturating_add(len))
        .ok_or(WasmPolicyError::SliceOutOfBounds)?;

    let expected = size_of::<SchedPlanV1>();
    if data.len() < expected {
        return Err(WasmPolicyError::InvalidStructSize {
            expected,
            got: data.len(),
        });
    }
    let mut plan = SchedPlanV1::default();
    let plan_bytes: &mut [u8] = unsafe {
        core::slice::from_raw_parts_mut(&mut plan as *mut SchedPlanV1 as *mut u8, expected)
    };
    plan_bytes.copy_from_slice(&data[..expected]);
    Ok(plan)
}

pub fn extract_mem_policy(wasm: &[u8]) -> Result<MemPolicyV1, WasmPolicyError> {
    let (mut store, instance) = instantiate(wasm)?;
    let memory = instance
        .get_memory(&mut store, "memory")
        .ok_or(WasmPolicyError::MissingExport("memory"))?;

    let ptr_func: TypedFunc<(), i32> = instance
        .get_typed_func(&mut store, "get_mem_policy_ptr")
        .map_err(WasmPolicyError::Wasmi)?;
    let len_func: TypedFunc<(), i32> = instance
        .get_typed_func(&mut store, "get_mem_policy_len")
        .map_err(WasmPolicyError::Wasmi)?;

    let len = len_func
        .call(&mut store, ())
        .map_err(WasmPolicyError::Wasmi)? as usize;
    let ptr = ptr_func
        .call(&mut store, ())
        .map_err(WasmPolicyError::Wasmi)? as u32 as usize;

    let data = memory
        .data(&store)
        .get(ptr..ptr.saturating_add(len))
        .ok_or(WasmPolicyError::SliceOutOfBounds)?;

    let expected = size_of::<MemPolicyV1>();
    if data.len() < expected {
        return Err(WasmPolicyError::InvalidStructSize {
            expected,
            got: data.len(),
        });
    }
    let mut policy = MemPolicyV1::default();
    let policy_bytes: &mut [u8] = unsafe {
        core::slice::from_raw_parts_mut(&mut policy as *mut MemPolicyV1 as *mut u8, expected)
    };
    policy_bytes.copy_from_slice(&data[..expected]);
    Ok(policy)
}
