//! Which core a wake publication reaches.
//!
//! A core that found neither its own completion nor dispatchable work waits
//! on its own sequence. A publication for a PID that some core holds advances
//! that core's sequence. A publication for a PID that no core holds needs one
//! core to repeat its selection, not every core: it claims one waiting core,
//! and advances every sequence only when no core is waiting.
//!
//! The claimed core owes one selection. It settles the debt by selecting any
//! row, or by finding none and waiting again. If it instead resumes its own
//! thread without selecting, it hands the claim on at its return to EL0, so a
//! row is not left to the next tick while another core waits.
//!
//! Nothing here grants execution: a woken core repeats its exact probe and
//! selection, and every core still rescans after its own tick.
use core::num::NonZeroU32;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

// A claimed waiter records the exact PID (1..=u32::MAX).
const IDLE: u64 = 0;
const WAITING: u64 = 1 << 32;

pub(super) struct WaitWakeCoresV1<const CORES: usize> {
    sequence: [AtomicU64; CORES],
    // Publish the PID and claim its waiter in one atomic transition. A core
    // may leave WFI on an independent interrupt between any two stores.
    waiter: [AtomicU64; CORES],
    // About to execute WFI or in it: a publication must send the interrupt.
    sleeping: [AtomicBool; CORES],
}

/// What one publication did. `kick` is the set of cores that were asleep and
/// need the interrupt; the caller raises it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct WaitWakePublicationV1 {
    pub(super) kick: u64,
    pub(super) reached: WaitWakeReachV1,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum WaitWakeReachV1 {
    /// The cores whose current PID is the published one.
    Holders,
    /// One waiting core, claimed for one selection.
    OneWaiter(usize),
    /// No core was waiting: every online core rechecks before it next waits.
    EveryCore,
}

impl<const CORES: usize> WaitWakeCoresV1<CORES> {
    pub(super) const fn new() -> Self {
        Self {
            sequence: [const { AtomicU64::new(0) }; CORES],
            waiter: [const { AtomicU64::new(IDLE) }; CORES],
            sleeping: [const { AtomicBool::new(false) }; CORES],
        }
    }

    /// Sample before the probe and the scan whose negative result precedes a wait.
    #[inline]
    pub(super) fn sequence(&self, core: usize) -> u64 {
        self.sequence[core].load(Ordering::SeqCst)
    }

    /// The core's probe and selection found nothing. An earlier claim is
    /// settled by that empty selection. The caller compares the sequence only
    /// after this store, so a publisher either claims this core or has
    /// already advanced the sequence the caller is about to read.
    #[inline]
    pub(super) fn begin_wait(&self, core: usize) {
        self.waiter[core].store(WAITING, Ordering::SeqCst);
    }

    #[inline]
    pub(super) fn end_wait(&self, core: usize) {
        let _ =
            self.waiter[core].compare_exchange(WAITING, IDLE, Ordering::SeqCst, Ordering::SeqCst);
    }

    /// The caller holds interrupts masked. True when no publication followed
    /// `observed`, so the caller may execute WFI; a later publisher sees the flag.
    #[inline]
    pub(super) fn begin_sleep(&self, core: usize, observed: u64) -> bool {
        self.sleeping[core].store(true, Ordering::SeqCst);
        self.sequence[core].load(Ordering::SeqCst) == observed
    }

    #[inline]
    pub(super) fn end_sleep(&self, core: usize) {
        self.sleeping[core].store(false, Ordering::SeqCst);
    }

    /// This core selected a row: the claim it may carry is settled.
    #[inline]
    pub(super) fn settle_by_selection(&self, core: usize) {
        let _ = self.take_unsettled_claim(core);
    }

    /// The PID whose selection this core still owes. Hand-off must use
    /// that PID's current affinity and holder, just like the original wake.
    #[inline]
    pub(super) fn take_unsettled_claim(&self, core: usize) -> Option<NonZeroU32> {
        let word = self.waiter[core].load(Ordering::Acquire);
        let pid = NonZeroU32::new(u32::try_from(word).ok()?)?;
        self.waiter[core]
            .compare_exchange(word, IDLE, Ordering::SeqCst, Ordering::SeqCst)
            .ok()
            .map(|_| pid)
    }

    fn advance(&self, core: usize, current: usize, kick: &mut u64) {
        self.sequence[core].fetch_add(1, Ordering::SeqCst);
        if core != current && self.sleeping[core].load(Ordering::SeqCst) {
            *kick |= 1u64 << core;
        }
    }

    fn claim(&self, core: usize, pid: NonZeroU32) -> bool {
        self.waiter[core]
            .compare_exchange(
                WAITING,
                u64::from(pid.get()),
                Ordering::SeqCst,
                Ordering::SeqCst,
            )
            .is_ok()
    }

    /// `holders`: online cores whose current PID is the published one.
    /// `allowed`: whether the published PID may run on a core.
    pub(super) fn publish(
        &self,
        pid: NonZeroU32,
        online: u64,
        holders: u64,
        current: usize,
        mut allowed: impl FnMut(usize) -> bool,
    ) -> WaitWakePublicationV1 {
        let online = if CORES < 64 {
            online & ((1u64 << CORES) - 1)
        } else {
            online
        };
        let mut kick = 0u64;
        let holders = holders & online;
        if holders != 0 {
            let mut targets = holders;
            while targets != 0 {
                let core = targets.trailing_zeros() as usize;
                targets &= targets - 1;
                self.advance(core, current, &mut kick);
            }
            return WaitWakePublicationV1 {
                kick,
                reached: WaitWakeReachV1::Holders,
            };
        }
        // The publishing core itself may be inside its wait (an interrupt
        // handler publishes): it repeats its selection anyway, and the claim
        // makes it hand the row on if it resumes its own thread instead.
        // Otherwise prefer a core that still polls over one that needs the
        // interrupt.
        let mut try_waiter = |core: usize| {
            self.waiter[core].load(Ordering::Acquire) == WAITING
                && allowed(core)
                && self.claim(core, pid)
        };
        if current < CORES.min(64) && online & (1u64 << current) != 0 && try_waiter(current) {
            self.advance(current, current, &mut kick);
            return WaitWakePublicationV1 {
                kick,
                reached: WaitWakeReachV1::OneWaiter(current),
            };
        }
        for asleep in [false, true] {
            let mut candidates = online;
            while candidates != 0 {
                let core = candidates.trailing_zeros() as usize;
                candidates &= candidates - 1;
                if core != current
                    && self.sleeping[core].load(Ordering::Acquire) == asleep
                    && try_waiter(core)
                {
                    self.advance(core, current, &mut kick);
                    return WaitWakePublicationV1 {
                        kick,
                        reached: WaitWakeReachV1::OneWaiter(core),
                    };
                }
            }
        }
        let mut targets = online;
        while targets != 0 {
            let core = targets.trailing_zeros() as usize;
            targets &= targets - 1;
            self.advance(core, current, &mut kick);
        }
        WaitWakePublicationV1 {
            kick,
            reached: WaitWakeReachV1::EveryCore,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{WaitWakeCoresV1, WaitWakeReachV1 as Reach};
    use core::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

    const PID: core::num::NonZeroU32 = core::num::NonZeroU32::new(4135).unwrap();
    type Cores = WaitWakeCoresV1<4>;
    const ALL: u64 = 0b1111;

    #[test]
    fn a_held_pid_reaches_only_its_holder() {
        let cores = Cores::new();
        cores.begin_wait(2);
        cores.begin_wait(3);
        assert!(cores.begin_sleep(3, 0));
        let published = cores.publish(PID, ALL, 0b1000, 0, |_| true);
        assert_eq!(published.reached, Reach::Holders);
        assert_eq!(published.kick, 0b1000);
        assert_eq!([0, 1, 2, 3].map(|core| cores.sequence(core)), [0, 0, 0, 1]);
        assert_eq!(cores.take_unsettled_claim(3), None);
    }

    #[test]
    fn a_local_publisher_and_an_interrupted_claim_use_the_exact_pid_affinity() {
        let cores = Cores::new();
        cores.begin_wait(0);
        cores.begin_wait(1);
        cores.begin_wait(2);
        let published = cores.publish(PID, ALL, 0, 0, |core| core > 0);
        assert_eq!(published.reached, Reach::OneWaiter(1));
        assert_eq!(cores.take_unsettled_claim(0), None);
        // An unrelated interrupt ended the wait. PID identity and debt
        // survive end_wait and are removed together by its returning core.
        cores.end_wait(1);
        let deferred = cores.take_unsettled_claim(1).unwrap();
        assert_eq!(deferred, PID);
        assert_eq!(
            cores.publish(deferred, ALL, 0, 1, |core| core == 2).reached,
            Reach::OneWaiter(2)
        );
        assert_eq!(cores.take_unsettled_claim(2), Some(PID));
        assert_eq!(cores.take_unsettled_claim(2), None);
    }

    #[test]
    fn a_publisher_inside_its_own_wait_claims_itself() {
        let cores = Cores::new();
        cores.begin_wait(0);
        cores.begin_wait(1);
        let published = cores.publish(PID, ALL, 0, 0, |_| true);
        assert_eq!(published.reached, Reach::OneWaiter(0));
        assert_eq!(published.kick, 0);
        assert_eq!(cores.take_unsettled_claim(0), Some(PID));
        assert_eq!(cores.take_unsettled_claim(0), None);
    }

    /// Every published row is taken although each publication reaches one
    /// core: waiters run the kernel's loop (sample, select, wait) against
    /// publishers on other threads, with no tick to rescue a lost wake.
    #[test]
    fn concurrent_publications_never_strand_a_row_while_a_core_waits() {
        const WAITERS: usize = 3;
        const ROWS: u64 = 20_000;
        let cores = std::sync::Arc::new(Cores::new());
        let queued = std::sync::Arc::new(AtomicU64::new(0));
        let taken = std::sync::Arc::new(AtomicU64::new(0));
        let done = std::sync::Arc::new(AtomicBool::new(false));
        let sleeps = std::sync::Arc::new(AtomicUsize::new(0));
        let mut threads = std::vec::Vec::new();
        for core in 1..=WAITERS {
            let (cores, queued, taken, done, sleeps) = (
                cores.clone(),
                queued.clone(),
                taken.clone(),
                done.clone(),
                sleeps.clone(),
            );
            threads.push(std::thread::spawn(move || {
                let mut own_turn = 0u32;
                while !done.load(Ordering::SeqCst) {
                    let observed = cores.sequence(core);
                    // Every seventh pass the core resumes its own thread
                    // without selecting, as after its own completion.
                    own_turn += 1;
                    if own_turn % 7 == 0 {
                        if let Some(pid) = cores.take_unsettled_claim(core) {
                            let _ = cores.publish(pid, ALL, 0, core, |_| true);
                        }
                        continue;
                    }
                    let selected = queued
                        .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |rows| {
                            rows.checked_sub(1)
                        })
                        .is_ok();
                    if selected {
                        cores.settle_by_selection(core);
                        taken.fetch_add(1, Ordering::SeqCst);
                        continue;
                    }
                    cores.begin_wait(core);
                    let mut polls = 0u32;
                    loop {
                        if cores.sequence(core) != observed || done.load(Ordering::SeqCst) {
                            break;
                        }
                        polls += 1;
                        if polls > 64 {
                            if cores.begin_sleep(core, observed) {
                                sleeps.fetch_add(1, Ordering::Relaxed);
                                // WFI: only a publication (its kick) ends it.
                                while cores.sequence(core) == observed
                                    && !done.load(Ordering::SeqCst)
                                {
                                    std::thread::yield_now();
                                }
                            }
                            cores.end_sleep(core);
                            break;
                        }
                        core::hint::spin_loop();
                    }
                    cores.end_wait(core);
                }
            }));
        }
        for row in 0..ROWS {
            queued.fetch_add(1, Ordering::SeqCst);
            let _ = cores.publish(PID, ALL, 0, 0, |_| true);
            if row % 64 == 0 {
                std::thread::yield_now();
            }
        }
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while taken.load(Ordering::SeqCst) != ROWS {
            assert!(
                std::time::Instant::now() < deadline,
                "rows stranded: taken {} of {ROWS}, queued {}",
                taken.load(Ordering::SeqCst),
                queued.load(Ordering::SeqCst)
            );
            std::thread::yield_now();
        }
        done.store(true, Ordering::SeqCst);
        for thread in threads {
            thread.join().unwrap();
        }
        assert_eq!(queued.load(Ordering::SeqCst), 0);
    }
}
