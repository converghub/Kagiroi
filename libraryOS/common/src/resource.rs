extern crate alloc;
use alloc::vec::Vec;

use crate::{Result, errno_translate, scheduler};
use abi::TelemetryV1;
use abi::capability::CapabilityInfoV1;
use abi::namespace::NamespaceConfig;

pub struct ProcessResourceSnapshot {
    pub target_pid: Option<u32>,
    pub namespace: Option<NamespaceConfig>,
    pub capabilities: Vec<CapabilityInfoV1>,
    pub scheduler_config: Option<scheduler::ProcSchedConfigV1>,
    pub scheduler_affinity: Option<scheduler::ProcSchedAffinityV1>,
    pub telemetry: Option<TelemetryV1>,
}

fn pid_arg(pid: Option<u32>) -> usize {
    pid.map(|p| p as usize).unwrap_or(0)
}

fn fetch_namespace(pid: Option<u32>) -> Result<NamespaceConfig> {
    let mut info = NamespaceConfig::root();
    let ret = unsafe {
        super::raw_syscall3(
            super::SYS_EXO_NAMESPACE_QUERY,
            pid_arg(pid),
            &mut info as *mut NamespaceConfig as usize,
            core::mem::size_of::<NamespaceConfig>(),
        )
    };
    let _ = errno_translate(ret)?;
    Ok(info)
}

fn fetch_capabilities(pid: Option<u32>) -> Result<Vec<CapabilityInfoV1>> {
    let mut capacity = 32usize;
    loop {
        let mut buf = Vec::with_capacity(capacity);
        buf.resize(capacity, CapabilityInfoV1::default());
        let ret = unsafe {
            super::raw_syscall3(
                super::SYS_CAP_QUERY,
                pid_arg(pid),
                buf.as_mut_ptr() as usize,
                buf.len(),
            )
        };
        let total = errno_translate(ret)?;
        if total <= buf.len() {
            buf.truncate(total);
            return Ok(buf);
        }
        capacity = total;
    }
}

pub fn collect(pid: Option<u32>) -> ProcessResourceSnapshot {
    let namespace = fetch_namespace(pid).ok();
    let capabilities = fetch_capabilities(pid).unwrap_or_default();
    let scheduler_config = scheduler::get_config(pid).ok();
    let scheduler_affinity = scheduler::get_affinity(pid).ok();
    let telemetry = crate::query_telemetry().ok();
    ProcessResourceSnapshot {
        target_pid: pid,
        namespace,
        capabilities,
        scheduler_config,
        scheduler_affinity,
        telemetry,
    }
}
