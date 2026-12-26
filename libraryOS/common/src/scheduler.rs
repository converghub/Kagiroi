use crate::{Result, errno_translate};
use abi::sched::{
    AFFINITY_VERSION_V1, CONFIG_VERSION_V1, SCHED_FLAG_ALLOW_PREEMPT_HINT,
    SCHED_FLAG_ENFORCE_AFFINITY,
};

#[cfg(test)]
use std::cell::Cell;
#[cfg(test)]
use std::sync::Mutex;

#[cfg(test)]
type MockSyscall3Fn = fn(usize, usize, usize, usize) -> isize;

#[cfg(test)]
thread_local! {
    static MOCK_SYSCALL3: Cell<Option<MockSyscall3Fn>> = Cell::new(None);
}

fn sched_syscall3(nr: usize, a1: usize, a2: usize, a3: usize) -> isize {
    #[cfg(test)]
    {
        if let Some(mock) = MOCK_SYSCALL3.with(|cell| cell.get()) {
            return mock(nr, a1, a2, a3);
        }
    }
    unsafe { super::raw_syscall3(nr, a1, a2, a3) }
}

#[cfg(test)]
pub fn set_mock_syscall3(mock: Option<MockSyscall3Fn>) {
    MOCK_SYSCALL3.with(|cell| cell.set(mock));
}

#[cfg(test)]
pub struct MockSyscall3Guard {
    prev: Option<MockSyscall3Fn>,
}

#[cfg(test)]
impl MockSyscall3Guard {
    pub fn install(mock: MockSyscall3Fn) -> Self {
        let prev = MOCK_SYSCALL3.with(|cell| {
            let prev = cell.get();
            cell.set(Some(mock));
            prev
        });
        Self { prev }
    }
}

#[cfg(test)]
impl Drop for MockSyscall3Guard {
    fn drop(&mut self) {
        let prev = self.prev;
        MOCK_SYSCALL3.with(|cell| cell.set(prev));
    }
}

pub use abi::sched::{ProcSchedAffinityV1, ProcSchedConfigV1, ProcSchedPolicyV1};

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum QosClassV1 {
    LatencyCritical = 1,
    #[default]
    Interactive = 2,
    Throughput = 3,
    Background = 4,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct QosReservationHintV1 {
    pub period_ns: u64,
    pub budget_ns: u64,
    pub flags: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QosProfileV1 {
    pub class: QosClassV1,
    pub latency_budget_ms: u16,
    pub affinity_mask: u64,
    pub reservation_hint: Option<QosReservationHintV1>,
    pub reclaim_protect: bool,
}

impl Default for QosProfileV1 {
    fn default() -> Self {
        Self {
            class: QosClassV1::Interactive,
            latency_budget_ms: 20,
            affinity_mask: 0,
            reservation_hint: None,
            reclaim_protect: false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QosApplyReportV1 {
    pub class: QosClassV1,
    pub applied_affinity_mask: u64,
    pub policy: ProcSchedPolicyV1,
    pub base_timeslice_ticks: u32,
    pub nice: i16,
    pub priority: i16,
    pub reservation_hint: Option<QosReservationHintV1>,
    pub reclaim_protect: bool,
}

fn pid_arg(pid: Option<u32>) -> usize {
    pid.map(|p| p as usize).unwrap_or(0)
}

fn apply_default_config_fields(cfg: &mut ProcSchedConfigV1) {
    if cfg.version == 0 {
        cfg.version = CONFIG_VERSION_V1;
    }
    if cfg.flags == 0 {
        cfg.flags = SCHED_FLAG_ENFORCE_AFFINITY;
    }
}

fn apply_default_affinity_fields(cfg: &mut ProcSchedAffinityV1) {
    if cfg.version == 0 {
        cfg.version = AFFINITY_VERSION_V1;
    }
    if cfg.mask == 0 {
        cfg.mask = 1;
    }
}

fn qos_sched_shape(
    class: QosClassV1,
    latency_budget_ms: u16,
) -> (ProcSchedPolicyV1, u32, i16, i16) {
    match class {
        QosClassV1::LatencyCritical => (ProcSchedPolicyV1::Weighted, 1, -12, 32),
        QosClassV1::Interactive => (
            ProcSchedPolicyV1::Weighted,
            if latency_budget_ms <= 20 { 2 } else { 3 },
            -4,
            20,
        ),
        QosClassV1::Throughput => (
            ProcSchedPolicyV1::Weighted,
            if latency_budget_ms <= 40 { 4 } else { 5 },
            2,
            10,
        ),
        QosClassV1::Background => (ProcSchedPolicyV1::RoundRobin, 8, 10, 0),
    }
}

pub fn set_config(pid: Option<u32>, cfg: &ProcSchedConfigV1) -> Result<()> {
    let mut req = *cfg;
    apply_default_config_fields(&mut req);
    let ret = sched_syscall3(
        super::SYS_EXO_SCHED_CONFIG_SET,
        pid_arg(pid),
        &req as *const ProcSchedConfigV1 as usize,
        core::mem::size_of::<ProcSchedConfigV1>(),
    );
    let _ = errno_translate(ret)?;
    Ok(())
}

pub fn get_config(pid: Option<u32>) -> Result<ProcSchedConfigV1> {
    let mut out = ProcSchedConfigV1 {
        version: CONFIG_VERSION_V1,
        ..ProcSchedConfigV1::default()
    };
    let ret = sched_syscall3(
        super::SYS_EXO_SCHED_CONFIG_GET,
        pid_arg(pid),
        &mut out as *mut ProcSchedConfigV1 as usize,
        core::mem::size_of::<ProcSchedConfigV1>(),
    );
    let _ = errno_translate(ret)?;
    Ok(out)
}

pub fn set_affinity(pid: Option<u32>, cfg: &ProcSchedAffinityV1) -> Result<()> {
    let mut req = *cfg;
    apply_default_affinity_fields(&mut req);
    let ret = sched_syscall3(
        super::SYS_EXO_SCHED_AFFINITY_SET,
        pid_arg(pid),
        &req as *const ProcSchedAffinityV1 as usize,
        core::mem::size_of::<ProcSchedAffinityV1>(),
    );
    let _ = errno_translate(ret)?;
    Ok(())
}

pub fn get_affinity(pid: Option<u32>) -> Result<ProcSchedAffinityV1> {
    let mut out = ProcSchedAffinityV1 {
        version: AFFINITY_VERSION_V1,
        ..ProcSchedAffinityV1::default()
    };
    let ret = sched_syscall3(
        super::SYS_EXO_SCHED_AFFINITY_GET,
        pid_arg(pid),
        &mut out as *mut ProcSchedAffinityV1 as usize,
        core::mem::size_of::<ProcSchedAffinityV1>(),
    );
    let _ = errno_translate(ret)?;
    Ok(out)
}

pub fn ensure_affinity_mask(pid: Option<u32>, mask: u64) -> Result<()> {
    let req = ProcSchedAffinityV1 {
        version: AFFINITY_VERSION_V1,
        mask,
        reserved: 0,
    };
    set_affinity(pid, &req)
}

pub fn default_affinity_mask() -> u64 {
    get_affinity(None).map(|aff| aff.mask).unwrap_or(1)
}

pub fn ensure_config_policy(
    pid: Option<u32>,
    policy: ProcSchedPolicyV1,
    base_timeslice_ticks: u32,
    nice: i16,
) -> Result<()> {
    let cfg = ProcSchedConfigV1 {
        version: CONFIG_VERSION_V1,
        policy: policy as u16,
        flags: SCHED_FLAG_ENFORCE_AFFINITY,
        base_timeslice_ticks,
        nice,
        priority: 0,
        reserved0: 0,
        reserved1: 0,
    };
    set_config(pid, &cfg)
}

pub fn apply_qos_profile(pid: Option<u32>, profile: &QosProfileV1) -> Result<QosApplyReportV1> {
    let affinity = if profile.affinity_mask != 0 {
        profile.affinity_mask
    } else {
        default_affinity_mask().max(1)
    };
    ensure_affinity_mask(pid, affinity)?;

    let (policy, base_timeslice_ticks, nice, priority) =
        qos_sched_shape(profile.class, profile.latency_budget_ms);
    let mut flags = SCHED_FLAG_ENFORCE_AFFINITY;
    if matches!(
        profile.class,
        QosClassV1::LatencyCritical | QosClassV1::Interactive
    ) {
        flags |= SCHED_FLAG_ALLOW_PREEMPT_HINT;
    }
    let cfg = ProcSchedConfigV1 {
        version: CONFIG_VERSION_V1,
        policy: policy as u16,
        flags,
        base_timeslice_ticks,
        nice,
        priority,
        reserved0: 0,
        reserved1: 0,
    };
    set_config(pid, &cfg)?;

    Ok(QosApplyReportV1 {
        class: profile.class,
        applied_affinity_mask: affinity,
        policy,
        base_timeslice_ticks,
        nice,
        priority,
        reservation_hint: profile.reservation_hint,
        reclaim_protect: profile.reclaim_protect,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, Clone)]
    #[allow(dead_code)]
    enum RecordedCall {
        SetConfig(ProcSchedConfigV1, usize),
        GetConfig(usize, usize),
        SetAffinity(ProcSchedAffinityV1, usize),
        GetAffinity(usize, usize),
    }

    static TEST_LOCK: Mutex<()> = Mutex::new(());
    static CALLS: Mutex<Vec<RecordedCall>> = Mutex::new(Vec::new());

    fn lock_tests() -> std::sync::MutexGuard<'static, ()> {
        TEST_LOCK.lock().unwrap_or_else(|err| err.into_inner())
    }

    fn reset_calls() {
        CALLS.lock().unwrap().clear();
    }

    fn mock_syscall(nr: usize, a1: usize, a2: usize, a3: usize) -> isize {
        match nr {
            super::super::SYS_EXO_SCHED_CONFIG_SET => {
                let cfg = unsafe { *(a2 as *const ProcSchedConfigV1) };
                CALLS.lock().unwrap().push(RecordedCall::SetConfig(cfg, a1));
                0
            }
            super::super::SYS_EXO_SCHED_CONFIG_GET => {
                unsafe {
                    let out = a2 as *mut ProcSchedConfigV1;
                    (*out).policy = ProcSchedPolicyV1::Weighted as u16;
                    (*out).base_timeslice_ticks = 123;
                    (*out).nice = 5;
                }
                CALLS.lock().unwrap().push(RecordedCall::GetConfig(a1, a3));
                0
            }
            super::super::SYS_EXO_SCHED_AFFINITY_SET => {
                let aff = unsafe { *(a2 as *const ProcSchedAffinityV1) };
                CALLS
                    .lock()
                    .unwrap()
                    .push(RecordedCall::SetAffinity(aff, a1));
                0
            }
            super::super::SYS_EXO_SCHED_AFFINITY_GET => {
                unsafe {
                    let out = a2 as *mut ProcSchedAffinityV1;
                    (*out).mask = 0xA5A5;
                }
                CALLS
                    .lock()
                    .unwrap()
                    .push(RecordedCall::GetAffinity(a1, a3));
                0
            }
            _ => 0,
        }
    }

    #[test]
    fn set_config_applies_defaults() {
        let _lock = lock_tests();
        reset_calls();
        let _mock = MockSyscall3Guard::install(mock_syscall);
        let cfg = ProcSchedConfigV1::default();
        set_config(Some(42), &cfg).expect("set_config should succeed");

        let calls = CALLS.lock().unwrap();
        match calls.as_slice() {
            [RecordedCall::SetConfig(recorded, pid)] => {
                assert_eq!(*pid, 42);
                assert_eq!(recorded.version, CONFIG_VERSION_V1);
                assert_eq!(recorded.flags, SCHED_FLAG_ENFORCE_AFFINITY);
                assert_eq!(recorded.base_timeslice_ticks, 0);
            }
            other => panic!("unexpected calls: {other:?}"),
        }
    }

    #[test]
    fn get_config_writes_back_result() {
        let _lock = lock_tests();
        reset_calls();
        let _mock = MockSyscall3Guard::install(mock_syscall);
        let cfg = get_config(None).expect("get_config should succeed");
        assert_eq!(cfg.policy, ProcSchedPolicyV1::Weighted as u16);
        assert_eq!(cfg.base_timeslice_ticks, 123);
        assert_eq!(cfg.nice, 5);
    }

    #[test]
    fn set_affinity_applies_defaults() {
        let _lock = lock_tests();
        reset_calls();
        let _mock = MockSyscall3Guard::install(mock_syscall);
        let affinity = ProcSchedAffinityV1::default();
        set_affinity(Some(7), &affinity).expect("set_affinity should succeed");

        let calls = CALLS.lock().unwrap();
        match calls.as_slice() {
            [RecordedCall::SetAffinity(recorded, pid)] => {
                assert_eq!(*pid, 7);
                assert_eq!(recorded.version, AFFINITY_VERSION_V1);
                assert_ne!(recorded.mask, 0);
            }
            other => panic!("unexpected calls: {other:?}"),
        }
    }

    #[test]
    fn get_affinity_returns_mask() {
        let _lock = lock_tests();
        reset_calls();
        let _mock = MockSyscall3Guard::install(mock_syscall);
        let aff = get_affinity(None).expect("get_affinity should succeed");
        assert_eq!(aff.mask, 0xA5A5);
    }

    #[test]
    fn apply_qos_profile_latency_critical_sets_expected_shape() {
        let _lock = lock_tests();
        reset_calls();
        let _mock = MockSyscall3Guard::install(mock_syscall);

        let profile = QosProfileV1 {
            class: QosClassV1::LatencyCritical,
            latency_budget_ms: 12,
            affinity_mask: 0x3,
            reservation_hint: Some(QosReservationHintV1 {
                period_ns: 16_666_666,
                budget_ns: 8_000_000,
                flags: 0,
            }),
            reclaim_protect: true,
        };
        let applied = apply_qos_profile(Some(7), &profile).expect("qos apply should succeed");
        assert_eq!(applied.policy, ProcSchedPolicyV1::Weighted);
        assert_eq!(applied.base_timeslice_ticks, 1);
        assert_eq!(applied.applied_affinity_mask, 0x3);
        assert_eq!(applied.nice, -12);
        assert_eq!(applied.priority, 32);
        assert!(applied.reclaim_protect);

        let calls = CALLS.lock().unwrap();
        match calls.as_slice() {
            [
                RecordedCall::SetAffinity(aff, pid),
                RecordedCall::SetConfig(cfg, pid_cfg),
            ] => {
                assert_eq!(*pid, 7);
                assert_eq!(*pid_cfg, 7);
                assert_eq!(aff.mask, 0x3);
                assert_eq!(cfg.policy, ProcSchedPolicyV1::Weighted as u16);
                assert!(cfg.flags & SCHED_FLAG_ALLOW_PREEMPT_HINT != 0);
                assert_eq!(cfg.base_timeslice_ticks, 1);
                assert_eq!(cfg.nice, -12);
                assert_eq!(cfg.priority, 32);
            }
            other => panic!("unexpected calls: {other:?}"),
        }
    }

    #[test]
    fn apply_qos_profile_uses_default_affinity_when_mask_is_zero() {
        let _lock = lock_tests();
        reset_calls();
        let _mock = MockSyscall3Guard::install(mock_syscall);

        let profile = QosProfileV1 {
            class: QosClassV1::Background,
            latency_budget_ms: 90,
            affinity_mask: 0,
            reservation_hint: None,
            reclaim_protect: false,
        };
        let applied = apply_qos_profile(Some(11), &profile).expect("qos apply should succeed");
        assert_eq!(applied.applied_affinity_mask, 0xA5A5);
        assert_eq!(applied.policy, ProcSchedPolicyV1::RoundRobin);
        assert_eq!(applied.base_timeslice_ticks, 8);

        let calls = CALLS.lock().unwrap();
        match calls.as_slice() {
            [
                RecordedCall::GetAffinity(pid_aff, _),
                RecordedCall::SetAffinity(aff, pid),
                RecordedCall::SetConfig(cfg, pid_cfg),
            ] => {
                assert_eq!(*pid_aff, 0);
                assert_eq!(*pid, 11);
                assert_eq!(*pid_cfg, 11);
                assert_eq!(aff.mask, 0xA5A5);
                assert_eq!(cfg.policy, ProcSchedPolicyV1::RoundRobin as u16);
                assert_eq!(cfg.base_timeslice_ticks, 8);
            }
            other => panic!("unexpected calls: {other:?}"),
        }
    }
}
