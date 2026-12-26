//! Exact-line hardware effect custody. Device ISR/queue interpretation is libOS.
use abi::pci_irq as a;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
pub(crate) struct Line {
    phase: AtomicU32,
    incarnation: AtomicU64,
    masked: AtomicBool,
    retirement_attempted: AtomicBool,
    delivered: AtomicU64,
    lost: AtomicU64,
    owner: AtomicU32,
    root: AtomicU64,
}
impl Line {
    pub(crate) const fn new() -> Self {
        Self {
            phase: AtomicU32::new(0),
            incarnation: AtomicU64::new(0),
            masked: AtomicBool::new(false),
            retirement_attempted: AtomicBool::new(false),
            delivered: AtomicU64::new(0),
            lost: AtomicU64::new(0),
            owner: AtomicU32::new(0),
            root: AtomicU64::new(0),
        }
    }
    pub(crate) fn phase(&self) -> u32 {
        self.phase.load(Ordering::Acquire)
    }
    pub(crate) fn incarnation(&self) -> u64 {
        self.incarnation.load(Ordering::Acquire)
    }
    pub(crate) fn owner(&self) -> u32 {
        self.owner.load(Ordering::Acquire)
    }
    pub(crate) fn root(&self) -> u64 {
        self.root.load(Ordering::Acquire)
    }
    pub(crate) fn counters(&self) -> (u64, u64) {
        (
            self.delivered.load(Ordering::Acquire),
            self.lost.load(Ordering::Acquire),
        )
    }
    /// Caller holds the exact IRQ binding update seal; no delivery can enter.
    pub(crate) fn bind(&self, incarnation: u64, pid: u32, root: u64) -> bool {
        if incarnation == 0
            || !abi::proc::exact_pid_identity_is_valid_v1(pid)
            || root == 0
            || root % 4096 != 0
            || self
                .phase
                .compare_exchange(0, a::REARM_PENDING, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
        {
            return false;
        }
        self.incarnation.store(incarnation, Ordering::Release);
        self.root.store(root, Ordering::Release);
        self.owner.store(pid, Ordering::Release);
        true
    }
    pub(crate) fn initialized(&self, known: bool) {
        self.masked.store(false, Ordering::Release);
        self.phase
            .store(if known { a::BOUND } else { a::UNKNOWN }, Ordering::Release);
    }
    pub(crate) fn delivery_masked(&self, known: bool) -> bool {
        if self.phase() != a::BOUND {
            self.phase.store(a::UNKNOWN, Ordering::Release);
            return false;
        }
        self.masked.store(known, Ordering::Release);
        self.phase.store(
            if known { a::MASKED } else { a::UNKNOWN },
            Ordering::Release,
        );
        known
    }
    pub(crate) fn delivered(&self, success: bool) {
        if success {
            if self
                .delivered
                .fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| n.checked_add(1))
                .is_err()
            {
                self.phase.store(a::UNKNOWN, Ordering::Release);
            }
        } else {
            let _ = self
                .lost
                .fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| n.checked_add(1));
            self.phase.store(a::UNKNOWN, Ordering::Release);
        }
    }
    pub(crate) fn begin(&self, operation: u32, edge: bool) -> bool {
        let phase = self.phase();
        match operation {
            a::REARM
                if !self.retirement_attempted.load(Ordering::Acquire)
                    && (phase == a::MASKED || (edge && phase == a::BOUND)) =>
            {
                let begun = self
                    .phase
                    .compare_exchange(phase, a::REARM_PENDING, Ordering::AcqRel, Ordering::Acquire)
                    .is_ok();
                if begun {
                    self.masked.store(false, Ordering::Release);
                }
                begun
            }
            a::RETIRE_LINE
                if matches!(phase, a::BOUND | a::MASKED | a::UNKNOWN)
                    && !self.retirement_attempted.swap(true, Ordering::AcqRel) =>
            {
                self.masked.store(false, Ordering::Release);
                self.phase.store(a::RETIRE_PENDING, Ordering::Release);
                true
            }
            _ => false,
        }
    }
    pub(crate) fn hardware(&self, operation: u32, known: bool) {
        if known {
            self.masked
                .store(operation == a::RETIRE_LINE, Ordering::Release);
        }
    }
    pub(crate) fn complete(&self, operation: u32, known: bool, published: bool) {
        let expected = if operation == a::RETIRE_LINE {
            a::RETIRE_PENDING
        } else {
            a::REARM_PENDING
        };
        let target = if known && published && self.phase() == expected {
            if operation == a::RETIRE_LINE {
                a::RETIRED
            } else {
                a::BOUND
            }
        } else {
            a::UNKNOWN
        };
        self.phase.store(target, Ordering::Release);
    }
    /// Kernel lifecycle can consume a retained known-off hardware receipt even
    /// when user output failed. This does not publish or replay that output.
    pub(crate) fn teardown_ready(&self) -> bool {
        self.phase() == 0
            || (self.retirement_attempted.load(Ordering::Acquire)
                && self.masked.load(Ordering::Acquire))
    }
    pub(crate) fn release_known_off<T>(&self, pin: &mut Option<T>) -> bool {
        if !self.teardown_ready() || (self.phase() == 0 && pin.is_some()) {
            return false;
        }
        drop(pin.take());
        true
    }
    pub(crate) fn clear(&self) {
        self.phase.store(0, Ordering::Release);
        self.incarnation.store(0, Ordering::Release);
        self.masked.store(false, Ordering::Release);
        self.retirement_attempted.store(false, Ordering::Release);
        self.delivered.store(0, Ordering::Release);
        self.lost.store(0, Ordering::Release);
        self.owner.store(0, Ordering::Release);
        self.root.store(0, Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unpublished_effect_prefix_retains_exact_owner_root_and_real_resource_pin() {
        use crate::cap::{res_table::ResTable, resid::ResId};
        let table = ResTable::<8>::new();
        let resource = ResId::make(1, 35);
        let owner = 0xA451;
        table.claim(resource, owner).unwrap();
        let authority = table.authority_snapshot_of(resource).unwrap();
        let mut pin = Some(table.pin_dependency_authority(resource, authority).unwrap());
        let line = Line::new();
        assert!(line.bind(authority.incarnation, owner, 0x1000));
        line.initialized(false);
        assert_eq!((line.owner(), line.root()), (owner, 0x1000));
        assert!(!line.teardown_ready());
        assert!(!line.release_known_off(&mut pin));
        assert!(pin.is_some());
        assert!(
            table
                .reserve_authority_transfer(resource, authority, owner + 1)
                .is_err()
        );
        assert!(table.release(resource, owner).is_err());
        assert!(line.begin(a::RETIRE_LINE, false));
        line.hardware(a::RETIRE_LINE, true);
        line.complete(a::RETIRE_LINE, true, false);
        // No published ring or output is inferred. Kernel single-owner prepare
        // can still find the pending scope and consume its known-off prefix.
        assert_eq!((line.owner(), line.root()), (owner, 0x1000));
        assert!(line.teardown_ready());
        assert!(
            table
                .reserve_authority_transfer(resource, authority, owner + 1)
                .is_err()
        );
        assert!(line.release_known_off(&mut pin));
        assert!(
            table
                .reserve_authority_transfer(resource, authority, owner + 1)
                .is_ok()
        );
        line.clear();
        assert_eq!((line.owner(), line.root()), (0, 0));
    }
    #[test]
    fn level_delivery_requires_exact_rearm_and_retirement_is_one_way() {
        let line = Line::new();
        assert!(line.bind(7, 3, 0x1000));
        line.initialized(true);
        assert!(!line.bind(7, 3, 0x1000));
        assert!(!line.begin(a::REARM, false));
        assert!(line.delivery_masked(true));
        line.delivered(true);
        assert_eq!(line.counters(), (1, 0));
        assert!(line.begin(a::REARM, false));
        assert!(!line.begin(a::REARM, false));
        line.hardware(a::REARM, true);
        line.complete(a::REARM, true, true);
        assert_eq!(line.phase(), a::BOUND);
        assert!(line.begin(a::RETIRE_LINE, false));
        line.hardware(a::RETIRE_LINE, true);
        line.complete(a::RETIRE_LINE, true, true);
        assert!(line.teardown_ready());
        assert!(!line.begin(a::REARM, false));
        assert!(!line.begin(a::RETIRE_LINE, false));
        line.clear();
        assert_eq!(line.phase(), 0);
        assert_eq!(line.incarnation(), 0);
    }
    #[test]
    fn failed_or_interrupted_effect_never_resumes_but_known_off_is_retained() {
        for known in [false, true] {
            let line = Line::new();
            assert!(line.bind(3, 3, 0x1000));
            line.initialized(true);
            assert!(line.begin(a::RETIRE_LINE, false));
            assert!(!line.begin(a::REARM, false));
            assert!(!line.begin(a::RETIRE_LINE, false));
            line.hardware(a::RETIRE_LINE, known);
            line.complete(a::RETIRE_LINE, known, false);
            assert_eq!(line.phase(), a::UNKNOWN);
            assert_eq!(line.teardown_ready(), known);
            assert!(!line.begin(a::RETIRE_LINE, false));
            assert!(!line.begin(a::REARM, false));
        }
        let line = Line::new();
        assert!(line.bind(3, 3, 0x1000));
        line.initialized(true);
        assert!(line.delivery_masked(true));
        line.delivered(false);
        assert_eq!(line.counters(), (0, 1));
        assert!(!line.begin(a::REARM, false));
        assert!(line.begin(a::RETIRE_LINE, false));
    }
}
