//! Facts of the calling execution's own resources (stage C1b,
//! `SYS_EXO_SELF_RESOURCE_FACTS_V1`).
//!
//! The Kernel's scheduler, frame allocator and timer hold these: the CPUs the
//! scheduler may run the calling thread on, the pages of memory the
//! allocator can still give a user fault, the boot's wall-clock base, which
//! counter its monotonic clock reads and the CPU time the scheduler charged
//! to the calling thread and to its thread group. The call only reads them; it takes no target and changes nothing.
//! A personality formats them for its ABI in its own libOS (the Linux libOS
//! answers sched_getaffinity, sysinfo, its clocks and getrusage). Stage M
//! adds the calling thread's signal mask, which the Kernel delivers by (the
//! libOS answers rt_sigprocmask and sets it with `abi::signal_upcall::
//! OP_MASK_V1`), and its thread group's data ceiling, which the Kernel
//! enforces on private memory (the libOS answers the Linux limit calls and
//! sets it with `abi::proc_self::OP_DATA_LIMIT_V1`). The exec stage
//! (DESIGN-EXEC-1210) adds flags of the caller itself: whether it is a
//! candidate for the network Delegate, so that its libOS can ask the bound
//! LinuxCompat server to build its next image. Nothing is admitted on this
//! bit: the swap judges the Delegate's conditions itself.

/// Bytes of one `SelfResourceFactsV1` on the wire.
pub const SELF_RESOURCE_FACTS_BYTES_V1: usize = 88;
/// A data ceiling that limits nothing (Linux's `RLIM_INFINITY`).
pub const DATA_UNLIMITED_V1: u64 = u64::MAX;
/// Little-endian words of one `SelfResourceFactsV1`.
const WORDS: usize = SELF_RESOURCE_FACTS_BYTES_V1 / 8;
/// `flags` bit 0: the caller holds the network Delegate's candidacy (the
/// leader's direct child of a browser grant). The other bits are zero.
pub const SELF_FACT_NETWORK_CANDIDATE_V1: u64 = 1 << 0;
/// Bytes of one page the counts are in.
pub const SELF_RESOURCE_PAGE_BYTES_V1: u64 = 4096;

/// Little-endian words, in this order.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SelfResourceFactsV1 {
    /// Bit n: the scheduler may run the calling thread on CPU n (online CPUs only).
    pub cpu_mask: u64,
    /// Pages the frame allocator holds for user faults.
    pub user_pages_total: u64,
    /// Of those, the pages not in use (never more than the total).
    pub user_pages_free: u64,
    /// Whole seconds from physical counter zero to the boot's wall clock
    /// (the value of `SYS_EXO_BOOT_WALLCLOCK_BASE_V1`); 0 when the boot has
    /// none.
    pub boot_wallclock_seconds: u64,
    /// Nanoseconds the scheduler charged to the calling thread, up to now.
    pub thread_cpu_ns: u64,
    /// Nanoseconds charged to the live threads sharing the caller's address
    /// space (its thread group; the caller included).
    pub group_cpu_ns: u64,
    /// 1 when the monotonic clock counts the virtual counter (CNTVCT_EL0),
    /// 0 when it counts the physical one (CNTPCT_EL0). Both are EL0-readable.
    pub monotonic_virtual: u64,
    /// The calling thread's signal mask (bit `n - 1` for signal `n`); never
    /// SIGKILL or SIGSTOP. 0 for an execution without signals.
    pub signal_mask: u64,
    /// The soft data ceiling of the caller's thread group in bytes
    /// (`DATA_UNLIMITED_V1`: none): private memory beyond it is refused.
    pub data_soft: u64,
    /// The hard data ceiling: a soft one is never above it, and only a
    /// lower one may replace it.
    pub data_hard: u64,
    /// `SELF_FACT_*` bits of the caller.
    pub flags: u64,
}

impl SelfResourceFactsV1 {
    pub const fn to_bytes(self) -> [u8; SELF_RESOURCE_FACTS_BYTES_V1] {
        let mut out = [0u8; SELF_RESOURCE_FACTS_BYTES_V1];
        let words = [
            self.cpu_mask,
            self.user_pages_total,
            self.user_pages_free,
            self.boot_wallclock_seconds,
            self.thread_cpu_ns,
            self.group_cpu_ns,
            self.monotonic_virtual,
            self.signal_mask,
            self.data_soft,
            self.data_hard,
            self.flags,
        ];
        let mut w = 0;
        while w < WORDS {
            let bytes = words[w].to_le_bytes();
            let mut i = 0;
            while i < 8 {
                out[w * 8 + i] = bytes[i];
                i += 1;
            }
            w += 1;
        }
        out
    }

    pub fn from_bytes(bytes: &[u8; SELF_RESOURCE_FACTS_BYTES_V1]) -> Self {
        let word = |w: usize| u64::from_le_bytes(bytes[w * 8..w * 8 + 8].try_into().unwrap());
        Self {
            cpu_mask: word(0),
            user_pages_total: word(1),
            user_pages_free: word(2),
            boot_wallclock_seconds: word(3),
            thread_cpu_ns: word(4),
            group_cpu_ns: word(5),
            monotonic_virtual: word(6),
            signal_mask: word(7),
            data_soft: word(8),
            data_hard: word(9),
            flags: word(10),
        }
    }
}

/// Whether a call's length and reserved registers (x2..x5) are well formed.
pub const fn request_ok(len: u64, reserved: [u64; 4]) -> bool {
    len == SELF_RESOURCE_FACTS_BYTES_V1 as u64
        && reserved[0] == 0
        && reserved[1] == 0
        && reserved[2] == 0
        && reserved[3] == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_exact_length_and_zero_reserved_registers_are_well_formed() {
        assert!(request_ok(88, [0; 4]));
        // The stage C1b length (three words), the clock stage's (seven) and
        // stage M's (ten) are no longer requests.
        for len in [0, 8, 24, 48, 56, 80, 87, 89, 4096, u64::MAX] {
            assert!(!request_ok(len, [0; 4]), "{len}");
        }
        for i in 0..4 {
            let mut reserved = [0; 4];
            reserved[i] = 1;
            assert!(!request_ok(88, reserved), "{i}");
        }
    }
}
