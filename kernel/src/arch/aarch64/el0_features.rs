use abi::version::{
    EXO_ABI_FEATURE_AARCH64_EL0_CRC32, EXO_ABI_FEATURE_AARCH64_EL0_LSE,
    EXO_ABI_FEATURE_AARCH64_EL0_SHA1, EXO_ABI_FEATURE_AARCH64_EL0_SHA256,
};
use core::sync::atomic::{AtomicU8, AtomicU64, Ordering};

// Written locally on each secondary before READY. Admission and sealing use
// the topology writer and reader respectively, so no core can cross the seal
// using an earlier, less restrictive admission decision.
pub(super) struct BootCpuFeature {
    pending: AtomicU64,
    admitted: AtomicU64,
    sealed: AtomicU8,
}

impl BootCpuFeature {
    pub(super) const fn new() -> Self {
        Self {
            pending: AtomicU64::new(0),
            admitted: AtomicU64::new(0),
            sealed: AtomicU8::new(0),
        }
    }

    pub(super) fn sample(&self, bit: u64, supported: bool) {
        if supported {
            self.pending.fetch_or(bit, Ordering::Release);
        } else {
            self.pending.fetch_and(!bit, Ordering::Release);
        }
    }

    pub(super) fn admit(&self, bit: u64) -> bool {
        let supported = self.pending.fetch_and(!bit, Ordering::AcqRel) & bit != 0;
        if supported {
            self.admitted.fetch_or(bit, Ordering::Release);
        } else if self.available() {
            return false;
        } else {
            self.admitted.fetch_and(!bit, Ordering::Release);
        }
        true
    }

    pub(super) fn seal(&self, online: u64, bsp_supported: bool) {
        let secondaries = online & !1;
        let supported = online & 1 != 0
            && bsp_supported
            && self.admitted.load(Ordering::Acquire) & secondaries == secondaries;
        // A later topology change must never revoke or enlarge the published contract.
        let _ = self.sealed.compare_exchange(
            0,
            if supported { 2 } else { 1 },
            Ordering::AcqRel,
            Ordering::Acquire,
        );
    }

    pub(super) fn available(&self) -> bool {
        self.sealed.load(Ordering::Acquire) == 2
    }
}

fn el0_simd_enabled(pfr0: u64, cpacr: u64) -> bool {
    matches!((pfr0 >> 16) & 15, 0 | 1) && matches!((pfr0 >> 20) & 15, 0 | 1) && cpacr >> 20 & 3 == 3
}

pub(super) fn supports_sha256(isar0: u64, pfr0: u64, cpacr: u64) -> bool {
    matches!((isar0 >> 12) & 15, 1 | 2) && el0_simd_enabled(pfr0, cpacr)
}

pub(super) fn feature_word(isar0: u64, pfr0: u64, cpacr: u64) -> u64 {
    let sha1 = ((isar0 >> 8) & 15) == 1 && el0_simd_enabled(pfr0, cpacr);
    let lse = matches!((isar0 >> 20) & 15, 2 | 3);
    let mut bits = 0;
    if sha1 {
        bits |= EXO_ABI_FEATURE_AARCH64_EL0_SHA1;
    }
    if supports_sha256(isar0, pfr0, cpacr) {
        bits |= EXO_ABI_FEATURE_AARCH64_EL0_SHA256;
    }
    if supports_crc32(isar0) {
        bits |= EXO_ABI_FEATURE_AARCH64_EL0_CRC32;
    }
    if lse {
        bits |= EXO_ABI_FEATURE_AARCH64_EL0_LSE;
    }
    bits
}

pub(super) fn physical_counter_feature(control: u64, frequency: u64) -> u64 {
    if control & 1 != 0 && (1..=u32::MAX as u64).contains(&frequency) {
        abi::version::EXO_ABI_FEATURE_AARCH64_EL0_PHYSICAL_COUNTER
    } else {
        0
    }
}

pub(super) fn clock_features(control: u64, frequency: u64) -> u64 {
    use abi::version::EXO_ABI_FEATURE_AARCH64_EL0_VIRTUAL_CLOCK;
    let physical = physical_counter_feature(control, frequency);
    if physical != 0 && control & 2 != 0 {
        physical | EXO_ABI_FEATURE_AARCH64_EL0_VIRTUAL_CLOCK
    } else {
        physical
    }
}

/// Legacy loaders use the physical capability as their Linux monotonic clock
/// contract. They must use the syscall on a boot with a virtual monotonic epoch.
pub(super) fn published_clock_features(bits: u64) -> u64 {
    use abi::version::{
        EXO_ABI_FEATURE_AARCH64_EL0_PHYSICAL_COUNTER, EXO_ABI_FEATURE_AARCH64_EL0_VIRTUAL_CLOCK,
    };
    if bits & EXO_ABI_FEATURE_AARCH64_EL0_VIRTUAL_CLOCK != 0 {
        bits & !EXO_ABI_FEATURE_AARCH64_EL0_PHYSICAL_COUNTER
    } else {
        bits
    }
}

/// ID_AA64ISAR0_EL1.CRC32 records the integer CRC instructions available at EL0.
pub(super) fn supports_crc32(isar0: u64) -> bool {
    ((isar0 >> 16) & 15) == 1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_loaders_receive_the_physical_clock_only_on_a_physical_monotonic_boot() {
        use abi::version::{
            EXO_ABI_FEATURE_AARCH64_EL0_PHYSICAL_COUNTER as P,
            EXO_ABI_FEATURE_AARCH64_EL0_VIRTUAL_CLOCK as V,
        };
        for (control, expected) in [(0, 0), (1, P), (2, 0), (3, V)] {
            assert_eq!(
                published_clock_features(clock_features(control, 24_000_000)),
                expected
            );
            assert_eq!(clock_features(control, 0), 0);
        }
        assert_eq!(published_clock_features(P | V | 7), V | 7);
    }
    #[test]
    fn sha1_needs_enabled_simd_and_lse_accepts_only_defined_levels() {
        for field in 0..16 {
            let word = feature_word((field << 20) | (field << 8), 0, 3 << 20);
            assert_eq!(
                word & EXO_ABI_FEATURE_AARCH64_EL0_LSE != 0,
                matches!(field, 2 | 3)
            );
            assert_eq!(word & EXO_ABI_FEATURE_AARCH64_EL0_SHA1 != 0, field == 1);
        }
        assert_eq!(
            feature_word((2 << 20) | (1 << 8), 0, 0),
            EXO_ABI_FEATURE_AARCH64_EL0_LSE
        );
        assert_eq!(
            feature_word(1 << 12, 0, 3 << 20),
            EXO_ABI_FEATURE_AARCH64_EL0_SHA256
        );
    }
    #[test]
    fn only_documented_sha256_and_enabled_el0_simd_qualify() {
        for sha in 0..16 {
            assert_eq!(supports_sha256(sha << 12, 0, 3 << 20), matches!(sha, 1 | 2));
        }
        for denied in [0, 1, 2] {
            assert!(!supports_sha256(1 << 12, 0, denied << 20));
        }
        assert!(!supports_sha256(1 << 12, 15 << 16, 3 << 20));
        assert!(!supports_sha256(1 << 12, 15 << 20, 3 << 20));
        assert!(supports_sha256(2 << 12, 0x11 << 16, 3 << 20));
    }

    #[test]
    fn seal_excludes_unready_cores_and_guards_every_subsequent_incarnation() {
        let facts = BootCpuFeature::new();
        facts.sample(2, true);
        assert!(facts.admit(2));
        facts.sample(4, false); // Timed out, never admitted.
        assert!(!facts.available());
        facts.seal(3, true);
        assert!(facts.available());
        assert!(!facts.admit(2)); // Last admission consumed this core's observation.
        assert!(!facts.admit(4));
        facts.sample(4, true);
        assert!(facts.admit(4));
        facts.sample(4, false);
        assert!(!facts.admit(4));
        facts.seal(7, false);
        assert!(facts.available());
    }

    #[test]
    fn missing_or_mixed_reports_fail_closed_without_blocking_mixed_systems() {
        for (online, bsp, secondary, expected) in [
            (0, true, true, false),
            (1, true, false, true),
            (1, false, true, false),
            (3, true, false, false),
            (3, true, true, true),
            (7, true, true, false),
        ] {
            let facts = BootCpuFeature::new();
            facts.sample(2, secondary);
            assert!(facts.admit(2));
            facts.seal(online, bsp);
            assert_eq!(facts.available(), expected);
            if !expected {
                facts.sample(4, false);
                assert!(facts.admit(4));
                facts.seal(1, true);
                assert!(!facts.available());
            }
        }
    }
}
