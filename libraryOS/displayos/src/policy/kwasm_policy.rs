#![cfg(feature = "kwasm-policy")]

use abi::proc::ProcStatsSnapshotV1;
use abi::wasm_policy::SchedStatsSnapshotV1;

// Build-time embed: xtask が `out/wasm/policy/policy_demo.wasm` を生成し、
// DisplayOS ビルド時に `KAGIROI_WASM_POLICY_PATH` を設定する。
static POLICY_WASM: &[u8] = include_bytes!(env!("KAGIROI_WASM_POLICY_PATH"));

fn boot_total_mem_bytes() -> u64 {
    unsafe {
        if crate::BOOT_INFO_G.is_null() {
            0
        } else {
            (*crate::BOOT_INFO_G).mem_bytes_total()
        }
    }
}

pub(crate) fn apply_sched_wasm(pid: u32) {
    crate::serial_println!(
        "[SCHED][WASMRT] start pid={} wasm_bytes={}",
        pid,
        POLICY_WASM.len()
    );
    crate::serial_println!(
        "[SCHED][WASM] start pid={} wasm_bytes={}",
        pid,
        POLICY_WASM.len()
    );

    match kwasmrt::wasmi_policy::policy_version(POLICY_WASM) {
        Ok(ver) => {
            crate::serial_println!("[SCHED][WASMRT] policy_version={}", ver);
            crate::serial_println!("[SCHED][WASM] policy_version={}", ver);
        }
        Err(err) => {
            crate::serial_println!("[SCHED][WASMRT] policy_version err={:?}", err);
            crate::serial_println!("[SCHED][WASM] policy_version err={:?}", err);
        }
    }

    let mut sched_stats = SchedStatsSnapshotV1::default();
    let mut proc_stats = ProcStatsSnapshotV1::default();
    match kwasmrt::Host::snapshot(&mut sched_stats, &mut proc_stats) {
        Ok(()) => {
            crate::serial_println!(
                "[SCHED][WASMRT] snapshot ok ticks={} active_procs={} hash=0x{:016x}",
                sched_stats.telemetry.scheduler_ticks,
                proc_stats.active_count,
                sched_stats.last_proc_stats_hash
            );
            crate::serial_println!(
                "[SCHED][WASM] snapshot ok ticks={} active_procs={} hash=0x{:016x}",
                sched_stats.telemetry.scheduler_ticks,
                proc_stats.active_count,
                sched_stats.last_proc_stats_hash
            );
        }
        Err(err) => {
            crate::serial_println!("[SCHED][WASMRT] snapshot err={:?}", err);
            crate::serial_println!("[SCHED][WASM] snapshot err={:?}", err);
        }
    }

    let plan = match kwasmrt::wasmi_policy::extract_sched_plan(POLICY_WASM, pid) {
        Ok(plan) => plan,
        Err(err) => {
            crate::serial_println!("[SCHED][WASMRT] extract plan err={:?}", err);
            crate::serial_println!("[SCHED][WASM] extract plan err={:?}", err);
            return;
        }
    };
    crate::serial_println!(
        "[SCHED][WASMRT] plan v={} policy={} base_ms={} max_ms={} entries={}",
        plan.version,
        plan.policy.policy,
        plan.policy.base_timeslice_ms,
        plan.policy.max_timeslice_ms,
        plan.entry_count
    );
    crate::serial_println!(
        "[SCHED][WASM] plan v={} policy={} base_ms={} max_ms={} entries={}",
        plan.version,
        plan.policy.policy,
        plan.policy.base_timeslice_ms,
        plan.policy.max_timeslice_ms,
        plan.entry_count
    );

    if let Err(err) = kwasmrt::Host::propose_sched_plan(&plan) {
        crate::serial_println!("[SCHED][WASMRT] propose err={:?}", err);
        crate::serial_println!("[SCHED][WASM] propose err={:?}", err);
        return;
    }
    crate::serial_println!("[SCHED][WASMRT] propose ok");
    crate::serial_println!("[SCHED][WASM] propose ok");

    if let Err(err) = kwasmrt::Host::commit_sched_plan(&plan) {
        crate::serial_println!("[SCHED][WASMRT] commit err={:?}", err);
        crate::serial_println!("[SCHED][WASM] commit err={:?}", err);
        return;
    }
    crate::serial_println!("[SCHED][WASMRT] commit ok");

    // MemPolicy は “保存＋可視化” を先に成立させる。
    let total_mem = boot_total_mem_bytes();
    match kwasmrt::wasmi_policy::extract_mem_policy(POLICY_WASM) {
        Ok(mem_policy) => {
            if total_mem == 0 {
                crate::serial_println!("[SCHED][WASMRT] mem total=0; skip apply_mem_policy");
                crate::serial_println!("[SCHED][WASM] mem total=0; skip apply_mem_policy");
            } else {
                match kwasmrt::Host::apply_mem_policy(&mem_policy, total_mem) {
                    Ok(()) => {
                        crate::serial_println!(
                            "[SCHED][WASMRT] mem_policy ok pools={} total_mem={}B",
                            mem_policy.pool_count,
                            total_mem
                        );
                        crate::serial_println!(
                            "[SCHED][WASM] mem_policy ok pools={} total_mem={}B",
                            mem_policy.pool_count,
                            total_mem
                        );
                    }
                    Err(err) => {
                        crate::serial_println!("[SCHED][WASMRT] mem_policy err={:?}", err);
                        crate::serial_println!("[SCHED][WASM] mem_policy err={:?}", err);
                    }
                }
            }
        }
        Err(err) => {
            crate::serial_println!("[SCHED][WASMRT] extract mem_policy err={:?}", err);
            crate::serial_println!("[SCHED][WASM] extract mem_policy err={:?}", err);
        }
    }

    crate::serial_println!("[SCHED][WASMRT] apply ok pid={}", pid);
    crate::serial_println!("[SCHED][WASM] apply ok pid={}", pid);
}
