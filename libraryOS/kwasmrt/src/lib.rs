#![no_std]

extern crate alloc;

use abi::proc::ProcStatsSnapshotV1;
#[cfg(target_arch = "x86_64")]
use abi::proc::{ProcStatEntryV1, SNAPSHOT_VERSION_V1};
#[cfg(target_arch = "x86_64")]
use abi::sched::ProcSchedConfigV1;
#[cfg(test)]
use abi::wasm_policy::{MAX_BANDS, SchedPolicyBandV1, SchedPolicyV1};
#[cfg(target_arch = "x86_64")]
use abi::wasm_policy::{MAX_PLAN_ENTRIES, MAX_RUNQ_SAMPLE, SCHED_STATS_VERSION_V1};
use abi::wasm_policy::{
    MemPolicyV1, MemPolicyValidationError, SchedPlanEntryV1, SchedPlanV1,
    SchedPolicyValidationError, SchedStatsSnapshotV1, validate_mem_policy, validate_sched_plan,
};
use spin::Mutex;

#[cfg(target_arch = "x86_64")]
use libos_common::scheduler;

/// K-Wasm Runtime の最小スタブ。
/// 現時点ではホスト関数群を型安全にラップし、未実装を `Error::NotImplemented` で返す。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    NotImplemented,
    InvalidSchedPolicy(SchedPolicyValidationError),
    InvalidMemPolicy(MemPolicyValidationError),
    #[cfg(target_arch = "x86_64")]
    Syscall(libos_common::Error),
}

pub struct Host;

static LAST_PROPOSED_SCHED_PLAN: Mutex<Option<SchedPlanV1>> = Mutex::new(None);
static LAST_MEM_POLICY: Mutex<Option<MemPolicyV1>> = Mutex::new(None);

#[cfg(feature = "wasmi-runtime")]
pub mod note_panel;
#[cfg(feature = "wasmi-runtime")]
pub mod wasmi_panel;
#[cfg(feature = "wasmi-runtime")]
pub mod wasmi_policy;

impl Host {
    pub fn snapshot(
        stats: &mut SchedStatsSnapshotV1,
        proc: &mut ProcStatsSnapshotV1,
    ) -> Result<(), Error> {
        #[cfg(not(target_arch = "x86_64"))]
        {
            let _ = stats;
            let _ = proc;
            Err(Error::NotImplemented)
        }

        #[cfg(target_arch = "x86_64")]
        {
            fn fnv1a64(seed: u64, bytes: &[u8]) -> u64 {
                let mut h = seed;
                for &b in bytes {
                    h ^= b as u64;
                    h = h.wrapping_mul(0x100000001b3);
                }
                h
            }

            let telemetry = libos_common::query_telemetry().map_err(Error::Syscall)?;

            let mut proc_header = ProcStatsSnapshotV1 {
                version: SNAPSHOT_VERSION_V1,
                ..ProcStatsSnapshotV1::default()
            };
            let mut entries: [ProcStatEntryV1; 64] = [ProcStatEntryV1::default(); 64];
            let count = libos_common::query_proc_stats(&mut proc_header, &mut entries)
                .map_err(Error::Syscall)?;

            *proc = proc_header;

            *stats = SchedStatsSnapshotV1::default();
            stats.version = SCHED_STATS_VERSION_V1;
            stats.telemetry = telemetry;

            // カーネル側の詳細 runqueue 深さは未提供のため、まずは 0 埋め。
            // 代わりに proc_stats の active_count を runnable の近似として置く。
            stats.runnable_procs = (proc_header.active_count.min(u16::MAX as u32)) as u16;
            stats.active_cores = 1;
            stats.max_core_id = 0;

            let mut hash = 0xcbf29ce484222325u64;
            let header_bytes: &[u8] = unsafe {
                core::slice::from_raw_parts(
                    proc as *const ProcStatsSnapshotV1 as *const u8,
                    core::mem::size_of::<ProcStatsSnapshotV1>(),
                )
            };
            hash = fnv1a64(hash, header_bytes);

            let sample_count = core::cmp::min(count, MAX_RUNQ_SAMPLE);
            for (i, entry) in entries.iter().take(sample_count).enumerate() {
                stats.sample_pids[i] = entry.pid;
                hash = fnv1a64(hash, &entry.pid.to_le_bytes());
            }
            stats.last_proc_stats_hash = hash;
            Ok(())
        }
    }

    pub fn propose_sched_plan(plan: &SchedPlanV1) -> Result<(), Error> {
        validate_sched_plan(plan).map_err(Error::InvalidSchedPolicy)?;
        *LAST_PROPOSED_SCHED_PLAN.lock() = Some(*plan);
        Ok(())
    }

    pub fn commit_sched_plan(plan: &SchedPlanV1) -> Result<(), Error> {
        validate_sched_plan(plan).map_err(Error::InvalidSchedPolicy)?;
        apply_plan_entries(plan.entries.as_slice(), plan.entry_count as usize, plan)
    }

    pub fn apply_mem_policy(policy: &MemPolicyV1, total_mem: u64) -> Result<(), Error> {
        validate_mem_policy(policy, total_mem).map_err(Error::InvalidMemPolicy)?;
        *LAST_MEM_POLICY.lock() = Some(*policy);
        Ok(())
    }

    pub fn log(_level: u32, _msg: &[u8]) -> Result<(), Error> {
        // Runtime substrate への逆流依存を避けるため、最小 stub では no-op に留める。
        Ok(())
    }
}

fn apply_plan_entries(
    entries: &[SchedPlanEntryV1],
    count: usize,
    plan: &SchedPlanV1,
) -> Result<(), Error> {
    #[cfg(not(target_arch = "x86_64"))]
    {
        let _ = entries;
        let _ = count;
        let _ = plan;
        Err(Error::NotImplemented)
    }

    #[cfg(target_arch = "x86_64")]
    {
        let count = count.min(MAX_PLAN_ENTRIES).min(entries.len());
        for entry in entries.iter().take(count) {
            let pid_opt = if entry.pid == 0 {
                None
            } else {
                Some(entry.pid)
            };
            let mut cfg: ProcSchedConfigV1 = entry.config;
            if cfg.policy == 0 {
                cfg.policy = plan.policy.policy;
            }
            if cfg.base_timeslice_ticks == 0 {
                // タイマー tick 長が不明な環境でも 1tick 以上を保証
                cfg.base_timeslice_ticks = plan.policy.base_timeslice_ms.max(1);
            }
            scheduler::set_config(pid_opt, &cfg).map_err(Error::Syscall)?;

            // affinity.mask==0 は現状維持としてスキップ
            if entry.affinity.mask != 0 {
                scheduler::set_affinity(pid_opt, &entry.affinity).map_err(Error::Syscall)?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
extern crate std;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn propose_stores_valid_plan() {
        let mut bands = [SchedPolicyBandV1::default(); MAX_BANDS];
        bands[0].weight_ppm = 1_000_000;
        let plan = SchedPlanV1 {
            version: 1,
            policy: SchedPolicyV1 {
                version: 1,
                policy: abi::sched::ProcSchedPolicyV1::Weighted as u16,
                base_timeslice_ms: 5,
                max_timeslice_ms: 10,
                band_count: 1,
                bands,
                ..SchedPolicyV1::default()
            },
            entry_count: 0,
            ..SchedPlanV1::default()
        };
        Host::propose_sched_plan(&plan).expect("propose should succeed");
        let stored = *LAST_PROPOSED_SCHED_PLAN.lock();
        assert!(stored.is_some());
    }
}
