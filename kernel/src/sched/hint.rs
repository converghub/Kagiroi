//! Architecture adapter for the versioned scheduler hint mailbox.
//!
//! The state machine lives in `hint_core`; this module only binds it to the
//! architecture core count and the execution-introduction admission fence.

use core::sync::atomic::{AtomicU32, Ordering};

pub(crate) use super::hint_core::{HintIdentityV1, HintMailboxErrorV1};
use super::hint_core::{HintMailboxV1, HintRetirementSealV1, HintTakeV1};

const MAX_CORES: usize = crate::sched::arch::MAX_CORE;
type ProductionHintMailboxV1 = HintMailboxV1<MAX_CORES>;
type CoreHintTakeV1 = HintTakeV1<'static, MAX_CORES>;
pub(crate) type ProductionHintRetirementSealV1 = HintRetirementSealV1<'static, MAX_CORES>;

static NEXT_HINT: ProductionHintMailboxV1 = ProductionHintMailboxV1::new();
static HINT_TAKE_PID_OWNER: [AtomicU32; crate::proc::MAX_ENVS] =
    [const { AtomicU32::new(0) }; crate::proc::MAX_ENVS];
#[cfg(target_arch = "x86_64")]
static SCHEDHINT_LOG_COUNT: AtomicU32 = AtomicU32::new(0);
#[cfg(target_arch = "x86_64")]
const SCHEDHINT_LOG_INTERVAL: u32 = 256;

#[cfg(target_arch = "x86_64")]
#[inline]
fn log_mailbox_event(label: &str, core_id: usize, pid: u32) {
    if !schedhint_debug_enabled() || pid == 0 {
        return;
    }
    let storage_pid = crate::storage::storage_pid();
    let display_pid = crate::storage::display_pid();
    if storage_pid == Some(pid) || display_pid == Some(pid) {
        let count = SCHEDHINT_LOG_COUNT.fetch_add(1, Ordering::Relaxed);
        if !count.is_multiple_of(SCHEDHINT_LOG_INTERVAL) {
            return;
        }
        crate::serial_println!(
            "[SCHEDHINT][DBG] {} core={} pid={} storage_pid={:?} display_pid={:?}",
            label,
            core_id,
            pid,
            storage_pid,
            display_pid
        );
    }
}

#[cfg(target_arch = "x86_64")]
#[inline(always)]
fn schedhint_debug_enabled() -> bool {
    option_env!("KAGIROI_SCHEDHINT_DEBUG")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true") || v.eq_ignore_ascii_case("on"))
        .unwrap_or(false)
}

/// Publish a hint while holding the target generation's introduction guard.
///
/// The legacy numeric return shape is retained until syscall callers migrate
/// to typed outcomes.  Unlike the old mailbox it never aliases an invalid core
/// to the last slot and never overwrites an owned publication.
#[cfg(target_arch = "x86_64")]
pub fn set_next(core_id: usize, pid: u32) -> usize {
    if pid == 0 {
        return match NEXT_HINT.clear_core(core_id) {
            Ok(()) => 0,
            Err(error) => hint_error_to_errno(error),
        };
    }
    let _execution_introduction = match crate::sched::execution_retirement::begin_introduction(pid)
    {
        Ok(guard) => guard,
        Err(_) => return (-abi::errno::EBUSY) as usize,
    };
    let _generation_operation = match crate::sched::config::begin_runtime_generation_operation(pid)
    {
        Some(guard) => guard,
        None => return (-abi::errno::EBUSY) as usize,
    };
    match NEXT_HINT.publish(core_id, pid) {
        Ok(identity) => {
            log_mailbox_event("set_next", core_id, identity.pid());
            0
        }
        Err(error) => hint_error_to_errno(error),
    }
}

/// Diagnostic/policy observation only.  Selection must use the exact identity
/// and take APIs below.
#[cfg(target_arch = "x86_64")]
pub fn peek_next(core_id: usize) -> u32 {
    match NEXT_HINT.peek(core_id) {
        Ok(Some(identity)) => identity.pid(),
        Ok(None) | Err(_) => 0,
    }
}

#[allow(
    dead_code,
    reason = "typed selected-dispatch hint integration is the next migration slice"
)]
pub(crate) fn peek_next_identity(
    core_id: usize,
) -> Result<Option<HintIdentityV1>, HintMailboxErrorV1> {
    NEXT_HINT.peek(core_id)
}

/// Read-only source observation for initial publication under its real
/// configuration freeze/admission fence. This does not take a hint or prove
/// quiescence without those retained owners; selection still uses peek/take.
#[cfg(target_arch = "aarch64")]
pub(crate) fn has_source_matching(
    core_id: usize,
    matches_target: impl FnOnce(u32) -> bool,
) -> Result<bool, HintMailboxErrorV1> {
    NEXT_HINT.has_source_matching(core_id, matches_target)
}

#[allow(
    dead_code,
    reason = "typed selected-dispatch hint integration is the next migration slice"
)]
pub(crate) fn take_next_exact(
    identity: HintIdentityV1,
) -> Result<ProductionHintTakeV1, HintMailboxErrorV1> {
    // This PID-wide slot prevents two exact mailbox takes from overlapping.
    // It is not a dispatch-quiescence receipt: legacy scalar callers release
    // it on consume before architecture current-PID publication.
    let pid = identity.pid();
    let pid_index = crate::proc::pid_index(pid);
    if pid == 0 || pid_index >= HINT_TAKE_PID_OWNER.len() {
        return Err(HintMailboxErrorV1::InvalidPid);
    }
    HINT_TAKE_PID_OWNER[pid_index]
        .compare_exchange(0, pid, Ordering::AcqRel, Ordering::Acquire)
        .map_err(|_| HintMailboxErrorV1::Busy {
            core_id: identity.core_id(),
            phase: super::hint_core::HintPhaseV1::Taken,
        })?;
    let inner = match NEXT_HINT.take_exact(identity) {
        Ok(inner) => inner,
        Err(error) => {
            if HINT_TAKE_PID_OWNER[pid_index]
                .compare_exchange(pid, 0, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
            {
                hint_adapter_fail_stop();
            }
            return Err(error);
        }
    };
    Ok(ProductionHintTakeV1 {
        inner: Some(inner),
        pid,
        pid_index,
    })
}

/// Reversible all-core hint source seal for a canonical retiring PID set.
/// Execution-introduction fencing remains owned by the composed retirement
/// contract; this adapter does not infer quiescence from the mailbox scan.
#[allow(
    dead_code,
    reason = "TerminalCommitArmed composes this source seal in a later slice"
)]
pub(crate) fn seal_retiring_members(
    members: &[u32],
) -> Result<ProductionHintRetirementSealV1, HintMailboxErrorV1> {
    NEXT_HINT.seal_retiring_members(members)
}

/// Compatibility cleanup.  A busy exact owner is reported as an errno-shaped
/// value instead of being silently overwritten.  Terminal cleanup must use
/// `seal_retiring_members` and retain its owner through the frontier.
#[cfg(target_arch = "x86_64")]
pub fn clear_pid(pid: u32) -> usize {
    if pid == 0 {
        return (-abi::errno::EINVAL) as usize;
    }
    match NEXT_HINT.seal_retiring_members(&[pid]) {
        Ok(seal) => {
            seal.commit_infallible();
            0
        }
        Err(error) => hint_error_to_errno(error),
    }
}

#[cfg(target_arch = "x86_64")]
fn hint_error_to_errno(error: HintMailboxErrorV1) -> usize {
    match error {
        HintMailboxErrorV1::CoreOutOfRange { .. }
        | HintMailboxErrorV1::InvalidPid
        | HintMailboxErrorV1::EmptyMemberSet
        | HintMailboxErrorV1::UnsortedOrDuplicateMember
        | HintMailboxErrorV1::InvalidControl => (-abi::errno::EINVAL) as usize,
        HintMailboxErrorV1::NonceExhausted { .. }
        | HintMailboxErrorV1::Busy { .. }
        | HintMailboxErrorV1::StaleIdentity => (-abi::errno::EBUSY) as usize,
    }
}

#[must_use = "selected hint custody must be consumed or exactly restored"]
pub(crate) struct ProductionHintTakeV1 {
    inner: Option<CoreHintTakeV1>,
    pid: u32,
    pid_index: usize,
}

impl ProductionHintTakeV1 {
    #[cfg(target_arch = "aarch64")]
    pub(crate) fn identity(&self) -> HintIdentityV1 {
        self.inner
            .as_ref()
            .unwrap_or_else(|| hint_adapter_fail_stop())
            .identity()
    }

    pub(crate) fn revalidate(&self) -> bool {
        self.inner.as_ref().is_some_and(HintTakeV1::revalidate)
            && HINT_TAKE_PID_OWNER[self.pid_index].load(Ordering::Acquire) == self.pid
    }

    pub(crate) fn consume(mut self) {
        let inner = self
            .inner
            .take()
            .unwrap_or_else(|| hint_adapter_fail_stop());
        let _receipt = inner.consume();
        self.release_pid_owner();
    }

    fn release_pid_owner(&mut self) {
        if self.pid == 0 {
            return;
        }
        if HINT_TAKE_PID_OWNER[self.pid_index]
            .compare_exchange(self.pid, 0, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            hint_adapter_fail_stop();
        }
        self.pid = 0;
    }
}

impl Drop for ProductionHintTakeV1 {
    fn drop(&mut self) {
        if let Some(inner) = self.inner.take() {
            drop(inner);
        }
        self.release_pid_owner();
    }
}

#[cold]
#[inline(never)]
#[track_caller]
fn hint_adapter_fail_stop() -> ! {
    crate::stop::kernel_stop(
        abi::stop_record::StopClass::Invariant,
        crate::stop::SchedStopReason::HintAdapter,
        &[],
    );
}
