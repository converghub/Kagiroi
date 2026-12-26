//! Architecture-neutral PID slot generation rules.
//!
//! PID generation is encoded in a fixed 16-bit ABI field. Reusing a wrapped
//! generation would let a stale PID become authoritative for a new process, so
//! exhaustion permanently retires that slot instead of wrapping.

pub const fn next_pid_generation(current: u16) -> Option<u16> {
    current.checked_add(1)
}

pub const fn direct_registration_generation_allowed(
    current_slot_generation: u16,
    requested_generation: u16,
) -> bool {
    matches!(
        next_pid_generation(current_slot_generation),
        Some(next) if next == requested_generation
    )
}

/// A diagnostic-free projection for userspace, keyed by the complete PID so
/// that reused slots never inherit a predecessor's tag. A task defaults to
/// its own PID until its personality publishes another public value.
#[cfg(any(target_arch = "aarch64", test))]
pub(crate) struct PublicTaskTag(core::sync::atomic::AtomicU64);

#[cfg(any(target_arch = "aarch64", test))]
impl PublicTaskTag {
    pub(crate) const fn new() -> Self {
        Self(core::sync::atomic::AtomicU64::new(0))
    }

    #[cfg(any(test, kagiroi_linux_personality_active))]
    pub(crate) fn publish(&self, pid: u32, tag: u32) {
        use core::sync::atomic::Ordering;
        let word = (u64::from(tag) << 32) | u64::from(pid);
        // Slot generations only increase. A late clear for an older PID must
        // not erase a newer task's publication, including one on another CPU.
        let _ = self
            .0
            .fetch_update(Ordering::Release, Ordering::Relaxed, |old| {
                ((old as u32) <= pid).then_some(word)
            });
    }

    pub(crate) fn word_for(&self, pid: u32) -> u64 {
        let word = self.0.load(core::sync::atomic::Ordering::Acquire);
        if word as u32 == pid {
            word
        } else {
            (u64::from(pid) << 32) | u64::from(pid)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pid_generation_starts_at_one_and_never_wraps() {
        assert_eq!(next_pid_generation(0), Some(1));
        assert_eq!(next_pid_generation(1), Some(2));
        assert_eq!(next_pid_generation(u16::MAX - 1), Some(u16::MAX));
        assert_eq!(next_pid_generation(u16::MAX), None);
    }

    #[test]
    fn public_task_tag_never_crosses_a_slot_generation() {
        let slot = PublicTaskTag::new();
        let first = (1 << 12) | 9;
        let next = (2 << 12) | 9;
        let joined = (1 << 12) | 7;
        assert_eq!(slot.word_for(first) >> 32, u64::from(first));
        slot.publish(first, joined);
        assert_eq!(slot.word_for(first) as u32, first);
        assert_eq!(slot.word_for(first) >> 32, u64::from(joined));
        assert_eq!(slot.word_for(next) >> 32, u64::from(next));
        slot.publish(next, joined);
        slot.publish(first, first);
        assert_eq!(slot.word_for(next) >> 32, u64::from(joined));
        slot.publish(next, next);
        assert_eq!(slot.word_for(next) >> 32, u64::from(next));
    }
}
