use core::sync::atomic::{AtomicUsize, Ordering};

#[derive(Clone, Copy, Debug, Default)]
pub struct WaitGuardStatsSnapshot {
    pub activate: usize,
    pub skip: usize,
    pub drop_count: usize,
    pub wait_seq: u64,
    pub wait_active: bool,
    pub wait_rsp: usize,
    pub wait_rip: usize,
    pub active_debug_id: u64,
    pub conflict_count: u64,
    pub recovery_count: u64,
    pub drain_total: u64,
    pub force_pop_rearm: u64,
    pub cache_len: usize,
}

#[derive(Clone, Copy)]
pub struct StorageHooks {
    pub is_global_logfs_mounted: fn() -> bool,
    pub storage_pid_cached: fn() -> u32,
    pub storage_pid_live: fn() -> u32,
    pub clear_storage_pid_cache: fn(),
    pub completion_cache_clear: fn(&'static str) -> usize,
    pub completion_cache_peek_seq: fn() -> Option<u64>,
    pub wait_guard_stats_snapshot: fn() -> WaitGuardStatsSnapshot,
}

static IS_GLOBAL_LOGFS_MOUNTED_HOOK: AtomicUsize = AtomicUsize::new(0);
static STORAGE_PID_CACHED_HOOK: AtomicUsize = AtomicUsize::new(0);
static STORAGE_PID_LIVE_HOOK: AtomicUsize = AtomicUsize::new(0);
static CLEAR_STORAGE_PID_CACHE_HOOK: AtomicUsize = AtomicUsize::new(0);
static COMPLETION_CACHE_CLEAR_HOOK: AtomicUsize = AtomicUsize::new(0);
static COMPLETION_CACHE_PEEK_SEQ_HOOK: AtomicUsize = AtomicUsize::new(0);
static WAIT_GUARD_STATS_SNAPSHOT_HOOK: AtomicUsize = AtomicUsize::new(0);

pub fn install_hooks(hooks: StorageHooks) {
    IS_GLOBAL_LOGFS_MOUNTED_HOOK.store(hooks.is_global_logfs_mounted as usize, Ordering::Release);
    STORAGE_PID_CACHED_HOOK.store(hooks.storage_pid_cached as usize, Ordering::Release);
    STORAGE_PID_LIVE_HOOK.store(hooks.storage_pid_live as usize, Ordering::Release);
    CLEAR_STORAGE_PID_CACHE_HOOK.store(hooks.clear_storage_pid_cache as usize, Ordering::Release);
    COMPLETION_CACHE_CLEAR_HOOK.store(hooks.completion_cache_clear as usize, Ordering::Release);
    COMPLETION_CACHE_PEEK_SEQ_HOOK
        .store(hooks.completion_cache_peek_seq as usize, Ordering::Release);
    WAIT_GUARD_STATS_SNAPSHOT_HOOK
        .store(hooks.wait_guard_stats_snapshot as usize, Ordering::Release);
}

#[inline(always)]
pub fn is_global_logfs_mounted() -> bool {
    let raw = IS_GLOBAL_LOGFS_MOUNTED_HOOK.load(Ordering::Acquire);
    if raw == 0 {
        return false;
    }
    let hook = unsafe { core::mem::transmute::<usize, fn() -> bool>(raw) };
    hook()
}

#[inline(always)]
pub fn storage_pid_cached() -> u32 {
    let raw = STORAGE_PID_CACHED_HOOK.load(Ordering::Acquire);
    if raw == 0 {
        return 0;
    }
    let hook = unsafe { core::mem::transmute::<usize, fn() -> u32>(raw) };
    hook()
}

#[inline(always)]
pub fn storage_pid_live() -> u32 {
    let raw = STORAGE_PID_LIVE_HOOK.load(Ordering::Acquire);
    if raw == 0 {
        return 0;
    }
    let hook = unsafe { core::mem::transmute::<usize, fn() -> u32>(raw) };
    hook()
}

#[inline(always)]
pub fn clear_storage_pid_cache() {
    let raw = CLEAR_STORAGE_PID_CACHE_HOOK.load(Ordering::Acquire);
    if raw == 0 {
        return;
    }
    let hook = unsafe { core::mem::transmute::<usize, fn()>(raw) };
    hook();
}

#[inline(always)]
pub fn completion_cache_clear(label: &'static str) -> usize {
    let raw = COMPLETION_CACHE_CLEAR_HOOK.load(Ordering::Acquire);
    if raw == 0 {
        return 0;
    }
    let hook = unsafe { core::mem::transmute::<usize, fn(&'static str) -> usize>(raw) };
    hook(label)
}

#[inline(always)]
pub fn completion_cache_peek_seq() -> Option<u64> {
    let raw = COMPLETION_CACHE_PEEK_SEQ_HOOK.load(Ordering::Acquire);
    if raw == 0 {
        return None;
    }
    let hook = unsafe { core::mem::transmute::<usize, fn() -> Option<u64>>(raw) };
    hook()
}

#[inline(always)]
pub fn wait_guard_stats_snapshot() -> WaitGuardStatsSnapshot {
    let raw = WAIT_GUARD_STATS_SNAPSHOT_HOOK.load(Ordering::Acquire);
    if raw == 0 {
        return WaitGuardStatsSnapshot::default();
    }
    let hook = unsafe { core::mem::transmute::<usize, fn() -> WaitGuardStatsSnapshot>(raw) };
    hook()
}
