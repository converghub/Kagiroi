#![cfg_attr(target_arch = "wasm32", no_std)]
#![allow(static_mut_refs)]

use core::mem::{MaybeUninit, size_of};
use core::sync::atomic::{AtomicU32, Ordering};

use abi::sched::{
    AFFINITY_VERSION_V1, CONFIG_VERSION_V1, ProcSchedAffinityV1, ProcSchedConfigV1,
    ProcSchedPolicyV1,
};
use abi::wasm_policy::{
    GlobalMemPolicy, MAX_BANDS, MAX_MEM_POOLS, MAX_PLAN_ENTRIES, MemPolicyV1, MemPoolId,
    MemPoolPolicy, PolicyVersion, Ratio32, SchedPlanEntryV1, SchedPlanV1, SchedPolicyBandV1,
    SchedPolicyV1,
};

const FB_W: usize = 320;
const FB_H: usize = 180;
const FB_STRIDE: usize = FB_W * 4;
const FRAME_LEN: usize = FB_W * FB_H * 4;

static PLAN_READY: AtomicU32 = AtomicU32::new(0);
static mut PLAN: MaybeUninit<SchedPlanV1> = MaybeUninit::uninit();

static MEM_POLICY_READY: AtomicU32 = AtomicU32::new(0);
static mut MEM_POLICY: MaybeUninit<MemPolicyV1> = MaybeUninit::uninit();

struct InputState {
    count: AtomicU32,
    last_kind: AtomicU32,
    last_code: AtomicU32,
}

static INPUT_STATE: InputState = InputState {
    count: AtomicU32::new(0),
    last_kind: AtomicU32::new(0),
    last_code: AtomicU32::new(0),
};

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct InputSnapshot {
    pub count: u32,
    pub last_kind: u32,
    pub last_code: u32,
}

static mut INPUT_SNAPSHOT: InputSnapshot = InputSnapshot {
    count: 0,
    last_kind: 0,
    last_code: 0,
};

static mut FRAMEBUFFER: [u8; FRAME_LEN] = [0; FRAME_LEN];

#[inline(always)]
fn ensure_plan(pid: u32) -> &'static SchedPlanV1 {
    if PLAN_READY.load(Ordering::Relaxed) == 0 {
        let plan = build_weighted_plan(pid);
        unsafe {
            PLAN = MaybeUninit::new(plan);
        }
        PLAN_READY.store(1, Ordering::Relaxed);
    }
    unsafe { PLAN.assume_init_ref() }
}

#[inline(always)]
fn ensure_mem_policy() -> &'static MemPolicyV1 {
    if MEM_POLICY_READY.load(Ordering::Relaxed) == 0 {
        let policy = build_mem_policy();
        unsafe {
            MEM_POLICY = MaybeUninit::new(policy);
        }
        MEM_POLICY_READY.store(1, Ordering::Relaxed);
    }
    unsafe { MEM_POLICY.assume_init_ref() }
}

/// 最小のスケジューラポリシー例。現状はデフォルトポリシーをそのまま返す。
#[unsafe(no_mangle)]
pub extern "C" fn propose_sched_policy_v1(
    _metrics_ptr: *const u8,
    metrics_len: i32,
    _out_ptr: *mut u8,
    out_cap: i32,
) -> i32 {
    if metrics_len < 0 || out_cap <= 0 {
        return -1; // 入力/出力長エラー
    }
    0
}

#[unsafe(no_mangle)]
pub extern "C" fn wasm_policy_version() -> u32 {
    1
}

#[unsafe(no_mangle)]
pub extern "C" fn get_sched_plan_ptr(pid: u32) -> i32 {
    let plan = ensure_plan(pid);
    plan as *const SchedPlanV1 as i32
}

/// A cooperative host can apply the same validated plan without interpreting
/// the guest's struct layout. Each domain instantiates its own policy module.
#[unsafe(no_mangle)]
pub extern "C" fn process_timeslice_ms(pid: u32) -> u32 {
    if pid == 0 {
        return 0;
    }
    let plan = ensure_plan(pid);
    if abi::wasm_policy::validate_sched_plan(plan).is_err() {
        return 0;
    }
    if plan.entries[..usize::from(plan.entry_count)]
        .iter()
        .any(|entry| entry.pid == pid)
    {
        plan.policy.base_timeslice_ms
    } else {
        0
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn get_sched_plan_len() -> i32 {
    size_of::<SchedPlanV1>() as i32
}

#[unsafe(no_mangle)]
pub extern "C" fn get_mem_policy_ptr() -> i32 {
    let policy = ensure_mem_policy();
    policy as *const MemPolicyV1 as i32
}

#[unsafe(no_mangle)]
pub extern "C" fn get_mem_policy_len() -> i32 {
    size_of::<MemPolicyV1>() as i32
}

/// キャンバス描画用のバッファを wasm 側で更新する。
#[unsafe(no_mangle)]
pub extern "C" fn render_frame(ticks: u32) -> i32 {
    let seed = ticks.wrapping_mul(31) as usize;
    let plan = ensure_plan(0);
    let weight = plan.policy.bands[0].weight_ppm;
    let top_color = (weight % 255) as u8;
    let base_ts = plan.policy.base_timeslice_ms.max(1) as usize;

    for y in 0..FB_H {
        for x in 0..FB_W {
            let idx = (y * FB_STRIDE) + x * 4;
            let fade = ((x + seed) ^ (y + base_ts)) as u8;
            let g = fade.wrapping_add(top_color);
            let b = ((seed + y * 3) % 255) as u8;
            unsafe {
                FRAMEBUFFER[idx] = fade; // R
                FRAMEBUFFER[idx + 1] = g; // G
                FRAMEBUFFER[idx + 2] = b; // B
                FRAMEBUFFER[idx + 3] = 0xFF;
            }
        }
    }
    0
}

#[unsafe(no_mangle)]
pub extern "C" fn framebuffer_ptr() -> i32 {
    unsafe { FRAMEBUFFER.as_ptr() as i32 }
}

#[unsafe(no_mangle)]
pub extern "C" fn framebuffer_len() -> i32 {
    FRAME_LEN as i32
}

#[unsafe(no_mangle)]
/// # Safety
///
/// `out_w` and `out_h`, when non-null, must be valid writable pointers to
/// `u32` storage owned by the caller for the duration of this call.
pub unsafe extern "C" fn framebuffer_dims(out_w: *mut u32, out_h: *mut u32) -> i32 {
    unsafe {
        if !out_w.is_null() {
            *out_w = FB_W as u32;
        }
        if !out_h.is_null() {
            *out_h = FB_H as u32;
        }
    }
    0
}

#[unsafe(no_mangle)]
pub extern "C" fn push_input_event(kind: u32, code: u32) -> u32 {
    INPUT_STATE.count.fetch_add(1, Ordering::Relaxed);
    INPUT_STATE.last_kind.store(kind, Ordering::Relaxed);
    INPUT_STATE.last_code.store(code, Ordering::Relaxed);
    INPUT_STATE.count.load(Ordering::Relaxed)
}

fn snapshot_input() -> &'static InputSnapshot {
    let snap = InputSnapshot {
        count: INPUT_STATE.count.load(Ordering::Relaxed),
        last_kind: INPUT_STATE.last_kind.load(Ordering::Relaxed),
        last_code: INPUT_STATE.last_code.load(Ordering::Relaxed),
    };
    unsafe {
        INPUT_SNAPSHOT = snap;
        &INPUT_SNAPSHOT
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn input_stats_ptr() -> i32 {
    let snap = snapshot_input();
    snap as *const InputSnapshot as i32
}

/// デバッグや dry-run 用のヘルパー: 固定ポリシーを構築する。
pub fn build_weighted_plan(pid: u32) -> SchedPlanV1 {
    // NOTE: 実コア数が不明な環境で !0 を投げると InvalidArgument になり得るため、
    // まずは「現状維持 (skip)」として 0 を使う。
    let mut bands = [SchedPolicyBandV1::default(); MAX_BANDS];
    bands[0].weight_ppm = 1_000_000;

    let policy = SchedPolicyV1 {
        version: 1,
        policy: ProcSchedPolicyV1::Weighted as u16,
        base_timeslice_ms: 5,
        max_timeslice_ms: 10,
        band_count: 1,
        bands,
        ..SchedPolicyV1::default()
    };

    let mut entries = [SchedPlanEntryV1::default(); MAX_PLAN_ENTRIES];
    entries[0] = SchedPlanEntryV1 {
        pid,
        config: ProcSchedConfigV1 {
            version: CONFIG_VERSION_V1,
            policy: policy.policy,
            base_timeslice_ticks: 5,
            ..ProcSchedConfigV1::default()
        },
        affinity: ProcSchedAffinityV1 {
            version: AFFINITY_VERSION_V1,
            mask: 0,
            ..ProcSchedAffinityV1::default()
        },
    };

    SchedPlanV1 {
        version: 1,
        policy,
        entry_count: 1,
        entries,
        ..SchedPlanV1::default()
    }
}

/// デバッグや dry-run 用のヘルパー: 固定メモリポリシーを構築する。
pub fn build_mem_policy() -> MemPolicyV1 {
    // NOTE: validate_mem_policy(total_mem) はホスト側が total_mem を与えて行う。
    // ここでは「ほぼどんな総メモリでも通る」保守的な水位・最小値にしておく。
    let mut pools = [MemPoolPolicy::default(); MAX_MEM_POOLS];
    pools[0] = MemPoolPolicy {
        pool_id: MemPoolId(1),
        max_bytes: 0,        // unlimited
        soft_limit_bytes: 0, // unspecified
        reclaim_priority: 128,
        overcommit_ratio: Ratio32::ONE,
        ..MemPoolPolicy::default()
    };

    MemPolicyV1 {
        version: PolicyVersion(1),
        pool_count: 1,
        pools,
        global: GlobalMemPolicy {
            watermark_low_bytes: 1024 * 1024,
            watermark_high_bytes: 2 * 1024 * 1024,
            emergency_reclaim_ratio: Ratio32::ZERO,
            ..GlobalMemPolicy::default()
        },
        ..MemPolicyV1::default()
    }
}

#[cfg(all(not(test), target_arch = "wasm32"))]
#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    loop {}
}
