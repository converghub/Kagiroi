//! Experimental native call scope of each execution (`abi::native_scope`).
//!
//! The Kernel keeps one fact per PID: the set of native-call classes that
//! execution may still enter. It never widens. A clone child starts with its
//! parent's set. An execution without a set keeps the rules it had before.
//! The record is keyed by the full PID value, so a reused slot of another
//! generation never sees an earlier execution's set.
use abi::native_scope::{NATIVE_SCOPE_SET_V1, native_scope_admits_call_v1, native_scope_narrow_v1};
use core::sync::atomic::{AtomicU64, Ordering};

const PRESENT: u64 = 1 << 16;
const CLASS_MASK: u64 = 0xff;

pub struct NativeScopeTableV1<const N: usize> {
    slots: [AtomicU64; N],
}

impl<const N: usize> NativeScopeTableV1<N> {
    pub const fn new() -> Self {
        Self {
            slots: [const { AtomicU64::new(0) }; N],
        }
    }

    fn slot(&self, pid: u32) -> &AtomicU64 {
        &self.slots[pid as usize % N]
    }

    fn decode(pid: u32, word: u64) -> Option<u8> {
        ((word >> 32) as u32 == pid && pid != 0 && word & PRESENT != 0)
            .then_some((word & CLASS_MASK) as u8)
    }

    const fn encode(pid: u32, scope: u8) -> u64 {
        ((pid as u64) << 32) | PRESENT | scope as u64
    }

    /// The scope of `pid`, if one was set for this exact PID value.
    pub fn get(&self, pid: u32) -> Option<u8> {
        Self::decode(pid, self.slot(pid).load(Ordering::Acquire))
    }

    /// Whether native number `nr` may enter its handler for `pid`.
    /// Without a scope the caller's previous rules decide (`true` here).
    #[cfg(test)]
    pub fn admits(&self, pid: u32, nr: usize) -> bool {
        self.get(pid)
            .is_none_or(|scope| abi::native_scope::native_scope_admits_v1(scope, nr))
    }

    /// `admits` for one call with its registers: 652's own form is an
    /// own-process call (`abi::native_scope::native_class_of_call_v1`).
    pub fn admits_call(&self, pid: u32, nr: usize, args: &[u64; 6]) -> bool {
        self.get(pid)
            .is_none_or(|scope| native_scope_admits_call_v1(scope, nr, args))
    }

    /// A confined operation requires an explicit scope on the same full
    /// PID. Do not capture argument registers when no grant is present.
    #[cfg(any(test, kagiroi_linux_personality_active))]
    pub(crate) fn admits_confined(
        &self,
        pid: Option<u32>,
        nr: usize,
        registers: impl FnOnce() -> [u64; 6],
    ) -> bool {
        pid.and_then(|id| self.get(id)).is_some_and(|scope| {
            abi::native_scope::native_scope_admits_confined_call_v1(scope, nr, &registers())
        })
    }

    /// Narrow the scope of `pid`; returns the resulting set.
    pub fn narrow(&self, pid: u32, requested: u64) -> Result<u8, isize> {
        if pid == 0 {
            return Err(-abi::errno::EPERM);
        }
        let slot = self.slot(pid);
        let mut word = slot.load(Ordering::Acquire);
        loop {
            let next = native_scope_narrow_v1(Self::decode(pid, word), requested)
                .map_err(|errno| -errno)?;
            match slot.compare_exchange(
                word,
                Self::encode(pid, next),
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => return Ok(next),
                Err(actual) => word = actual,
            }
        }
    }

    /// `NATIVE_SCOPE_SET_V1 | scope`, or zero without a scope.
    pub fn query(&self, pid: u32) -> u64 {
        self.get(pid)
            .map_or(0, |scope| u64::from(NATIVE_SCOPE_SET_V1) | u64::from(scope))
    }

    #[cfg(any(test, kagiroi_linux_personality_active))]
    /// A child publishes the parent's set (or none) before it can run.
    /// The child's slot of an earlier generation is overwritten either way.
    pub fn inherit(&self, parent: u32, child: u32) {
        if child == 0 {
            return;
        }
        let word = self
            .get(parent)
            .map_or(0, |scope| Self::encode(child, scope));
        self.slot(child).store(word, Ordering::Release);
    }
}

#[cfg(not(test))]
pub(crate) static NATIVE_SCOPES: NativeScopeTableV1<{ abi::proc::PID_SLOT_COUNT_V1 }> =
    NativeScopeTableV1::new();

/// One diagnostic line per refused native number per boot.
#[cfg(not(test))]
pub(crate) fn note_denial(pid: u32, nr: usize) {
    static SEEN: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];
    let index = nr
        .saturating_sub(abi::native_scope::NATIVE_SCOPE_FIRST_NATIVE_V1)
        .min(255);
    let bit = 1u64 << (index % 64);
    if SEEN[index / 64].fetch_or(bit, Ordering::Relaxed) & bit == 0 {
        crate::serial_println!(
            "[NATIVE_SCOPE][DENIAL] pid={} nr={} class={} role=diagnostic_fallback acceptance_eligible=0 release_proof=0",
            pid,
            nr,
            abi::native_scope::native_class_v1(nr)
        );
    }
}
