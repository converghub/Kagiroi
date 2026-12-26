use super::TelemetryV1;
use super::sched::{
    AFFINITY_VERSION_V1, ProcSchedAffinityV1, ProcSchedConfigV1, ProcSchedPolicyV1,
};

// 共通型
#[repr(transparent)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Hash)]
pub struct PolicyVersion(pub u64);

#[repr(transparent)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Hash)]
pub struct BandId(pub u16);

#[repr(transparent)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Hash)]
pub struct MemPoolId(pub u16);

/// 固定小数点 (num / 2^32) で 0.0〜1.0 を表す
#[repr(transparent)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub struct Ratio32 {
    pub num: u32,
}

impl Ratio32 {
    pub const ZERO: Self = Self { num: 0 };
    pub const ONE: Self = Self { num: u32::MAX };

    pub fn from_f32_clamped(v: f32) -> Self {
        let v = if v.is_nan() { 0.0 } else { v };
        let v = v.clamp(0.0, 1.0);
        Self {
            num: (v * (u32::MAX as f32)) as u32,
        }
    }

    pub fn to_f32(self) -> f32 {
        (self.num as f32) / (u32::MAX as f32)
    }
}

// --- Scheduler ---
pub const SCHED_STATS_VERSION_V1: u32 = 1;
pub const MAX_CORES: usize = 8;
pub const MAX_RUNQ_SAMPLE: usize = 16;
pub const MAX_BANDS: usize = 8;
pub const MAX_PLAN_ENTRIES: usize = 32;

#[repr(transparent)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Hash)]
pub struct PolicyToken(pub u128);

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct SchedStatsSnapshotV1 {
    pub version: u32,           // =1
    pub telemetry: TelemetryV1, // scheduler_ticks 等
    pub active_cores: u16,      // online core 数
    pub runnable_procs: u16,
    pub max_core_id: u16,
    pub reserved0: u16,
    pub runqueue_depth: [u16; MAX_CORES],
    pub last_proc_stats_hash: u64, // ProcStatsSnapshotV1 のハッシュ
    pub sample_pids: [u32; MAX_RUNQ_SAMPLE],
    pub reserved1: [u32; 3],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct SchedPolicyBandV1 {
    pub weight_ppm: u32,    // 0..=1_000_000
    pub min_share_ppm: u32, // <= weight_ppm
    pub max_latency_ms: u32,
    pub reserved: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct SchedPolicyV1 {
    pub version: u32, // =1
    pub policy: u16,  // ProcSchedPolicyV1 as u16
    pub flags: u16,
    pub base_timeslice_ms: u32, // [1, 1000]
    pub max_timeslice_ms: u32,  // [1, 1000] base<=max
    pub fairness_window_ms: u32,
    pub preempt_margin_us: u32,
    pub band_count: u16, // <= MAX_BANDS
    pub reserved0: u16,
    pub bands: [SchedPolicyBandV1; MAX_BANDS],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct SchedPlanEntryV1 {
    pub pid: u32, // 0 ならデフォルト適用
    pub config: ProcSchedConfigV1,
    pub affinity: ProcSchedAffinityV1,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct SchedPlanV1 {
    pub version: u32, // =1
    pub token: PolicyToken,
    pub policy: SchedPolicyV1,
    pub entry_count: u16, // <= MAX_PLAN_ENTRIES
    pub reserved0: u16,
    pub entries: [SchedPlanEntryV1; MAX_PLAN_ENTRIES],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SchedPolicyValidationError {
    InvalidVersion,
    BandCountOverflow { count: u16 },
    WeightOverflow { total_ppm: u64 },
    InvalidBandShare { index: usize },
    InvalidTimeslice,
    InvalidPlanEntries { count: u16 },
    InvalidConfigVersion,
    InvalidAffinityVersion,
    InvalidPolicy,
}

pub fn validate_sched_policy(policy: &SchedPolicyV1) -> Result<(), SchedPolicyValidationError> {
    if policy.version != 1 {
        return Err(SchedPolicyValidationError::InvalidVersion);
    }
    if policy.band_count as usize > MAX_BANDS {
        return Err(SchedPolicyValidationError::BandCountOverflow {
            count: policy.band_count,
        });
    }
    if !(1 <= policy.base_timeslice_ms
        && policy.base_timeslice_ms <= policy.max_timeslice_ms
        && policy.max_timeslice_ms <= 1000)
    {
        return Err(SchedPolicyValidationError::InvalidTimeslice);
    }
    if policy.policy == 0 {
        return Err(SchedPolicyValidationError::InvalidPolicy);
    }

    let mut total = 0u64;
    for (i, band) in policy
        .bands
        .iter()
        .take(policy.band_count as usize)
        .enumerate()
    {
        if band.min_share_ppm > band.weight_ppm {
            return Err(SchedPolicyValidationError::InvalidBandShare { index: i });
        }
        total = total.saturating_add(band.weight_ppm as u64);
    }
    if total > 1_000_000 {
        return Err(SchedPolicyValidationError::WeightOverflow { total_ppm: total });
    }
    Ok(())
}

pub fn validate_sched_plan(plan: &SchedPlanV1) -> Result<(), SchedPolicyValidationError> {
    if plan.version != 1 {
        return Err(SchedPolicyValidationError::InvalidVersion);
    }
    validate_sched_policy(&plan.policy)?;
    if plan.entry_count as usize > MAX_PLAN_ENTRIES {
        return Err(SchedPolicyValidationError::InvalidPlanEntries {
            count: plan.entry_count,
        });
    }
    for entry in plan.entries.iter().take(plan.entry_count as usize) {
        if entry.config.version != super::sched::CONFIG_VERSION_V1 {
            return Err(SchedPolicyValidationError::InvalidConfigVersion);
        }
        if entry.affinity.version != AFFINITY_VERSION_V1 {
            return Err(SchedPolicyValidationError::InvalidAffinityVersion);
        }
        if ProcSchedPolicyV1::from_raw(entry.config.policy).is_none() {
            return Err(SchedPolicyValidationError::InvalidPolicy);
        }
    }
    Ok(())
}

// --- Memory ---
pub const MAX_MEM_POOLS: usize = 32;
pub const MEM_POLICY_VERSION_V1: u32 = 1;

#[repr(u16)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MemPressureLevel {
    #[default]
    Low = 0,
    Medium = 1,
    High = 2,
    Critical = 3,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct MemPoolPolicy {
    pub pool_id: MemPoolId,
    pub min_bytes: u64,
    pub max_bytes: u64,        // 0 = 無制限
    pub soft_limit_bytes: u64, // 0 = 未指定
    pub reclaim_priority: u8,  // 0=残す, 255=最も捨てやすい
    pub overcommit_ratio: Ratio32,
    pub reserved: [u8; 7],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct GlobalMemPolicy {
    pub watermark_low_bytes: u64,
    pub watermark_high_bytes: u64,
    pub emergency_reclaim_ratio: Ratio32,
    pub reserved: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct MemPolicyV1 {
    pub version: PolicyVersion,
    pub pool_count: u16,
    pub reserved0: u16,
    pub pools: [MemPoolPolicy; MAX_MEM_POOLS],
    pub global: GlobalMemPolicy,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct MemPoolStats {
    pub pool_id: MemPoolId,
    pub used_bytes: u64,
    pub active_bytes: u64,
    pub inactive_bytes: u64,
    pub fault_rate_per_sec: u32,
    pub reclaim_rate_per_sec: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct MemMetricsSnapshot {
    pub time_ms: u64,
    pub total_bytes: u64,
    pub free_bytes: u64,
    pub pressure_level: MemPressureLevel,
    pub pool_count: u16,
    pub reserved0: u16,
    pub pools: [MemPoolStats; MAX_MEM_POOLS],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemPolicyValidationError {
    EmptyPools,
    TooManyPools { count: u16 },
    InvalidWatermark,
    MinBytesTooLarge { sum: u64, total: u64 },
    InvalidPool { pool_id: MemPoolId },
    InvalidOvercommit { pool_id: MemPoolId },
}

pub fn validate_mem_policy(
    policy: &MemPolicyV1,
    total_memory_bytes: u64,
) -> Result<(), MemPolicyValidationError> {
    if policy.pool_count == 0 {
        return Err(MemPolicyValidationError::EmptyPools);
    }
    if policy.pool_count as usize > MAX_MEM_POOLS {
        return Err(MemPolicyValidationError::TooManyPools {
            count: policy.pool_count,
        });
    }
    let mut sum_min = 0u64;
    for pool in policy.pools.iter().take(policy.pool_count as usize) {
        if pool.max_bytes != 0 {
            if pool.min_bytes > pool.max_bytes {
                return Err(MemPolicyValidationError::InvalidPool {
                    pool_id: pool.pool_id,
                });
            }
            if pool.soft_limit_bytes != 0 && pool.soft_limit_bytes > pool.max_bytes {
                return Err(MemPolicyValidationError::InvalidPool {
                    pool_id: pool.pool_id,
                });
            }
        }
        if pool.overcommit_ratio.to_f32() > 2.0 {
            return Err(MemPolicyValidationError::InvalidOvercommit {
                pool_id: pool.pool_id,
            });
        }
        sum_min = sum_min.saturating_add(pool.min_bytes);
    }

    let g = &policy.global;
    if !(0 < g.watermark_low_bytes
        && g.watermark_low_bytes < g.watermark_high_bytes
        && g.watermark_high_bytes < total_memory_bytes)
    {
        return Err(MemPolicyValidationError::InvalidWatermark);
    }

    if sum_min > total_memory_bytes {
        return Err(MemPolicyValidationError::MinBytesTooLarge {
            sum: sum_min,
            total: total_memory_bytes,
        });
    }

    Ok(())
}

// --- Capability kind reservations (non-breaking) ---
pub const CAP_KIND_SCHED_POLICY: u16 = 0x8001;
pub const CAP_KIND_WASM_INSTANCE: u16 = 0x8002;
