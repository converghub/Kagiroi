//! One thread goes on alone, as the leader of its group
//! (`abi::image_replacement::SUCCESSION_FORM_V1`).
//!
//! An image replaces a whole address space, and its process keeps the number
//! of the group's leader. A thread that finished an image while others run
//! asks for both here. It never becomes the leader itself: the leader, at its
//! own next return to EL0, takes the asking thread's frame and finished image
//! and goes on in its place, while every other thread, the asking one too,
//! ends itself at its own next return. No thread is stopped from outside, so
//! nothing it was doing in the Kernel is cut short. The leader returns to EL0
//! only when no other execution is left in the address space.
//!
//! Until the leader takes the frame nothing has changed, and a leader that
//! ends or no longer qualifies gives the asking thread its EBUSY back.

#[cfg(any(all(target_arch = "aarch64", kagiroi_linux_personality_active), test))]
mod claims {
    use alloc::collections::BTreeMap;

    enum Phase<F> {
        /// The heir waits for the leader, which has not answered.
        Asked(F),
        /// The leader refused or ended: the heir returns with its EBUSY.
        Refused,
        /// The leader goes on with the heir's frame once it is alone.
        Taken,
    }

    struct Claim<F> {
        heir: u32,
        phase: Phase<F>,
    }

    /// What a thread of a group with a claim does before it returns to EL0.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(crate) enum Part {
        /// The heir: wait for the leader's answer.
        Await,
        /// The heir: the claim is over, return.
        Collect,
        /// The leader: answer this heir (itself, when the leader asked).
        Answer(u32),
        /// The leader: wait until it is the only one left.
        Outlast,
    }

    /// Claims by group leader, one at a time for a group.
    pub(crate) struct Claims<F>(BTreeMap<u32, Claim<F>>);

    impl<F> Claims<F> {
        pub(crate) const fn new() -> Self {
            Self(BTreeMap::new())
        }

        pub(crate) fn ask(&mut self, leader: u32, heir: u32, frame: F) -> bool {
            if self.0.contains_key(&leader) {
                return false;
            }
            let phase = Phase::Asked(frame);
            self.0.insert(leader, Claim { heir, phase });
            true
        }

        pub(crate) fn part(&self, leader: u32, pid: u32) -> Option<Part> {
            let claim = self.0.get(&leader)?;
            match claim.phase {
                Phase::Asked(_) if pid == leader => Some(Part::Answer(claim.heir)),
                Phase::Asked(_) if pid == claim.heir => Some(Part::Await),
                Phase::Refused if pid == claim.heir => Some(Part::Collect),
                Phase::Taken if pid == leader => Some(Part::Outlast),
                _ => None,
            }
        }

        /// The leader takes the frame, once. `None`: the heir withdrew.
        pub(crate) fn take(&mut self, leader: u32) -> Option<F> {
            let claim = self.0.get_mut(&leader)?;
            match core::mem::replace(&mut claim.phase, Phase::Taken) {
                Phase::Asked(frame) => Some(frame),
                other => {
                    claim.phase = other;
                    None
                }
            }
        }

        /// The leader does not answer: the heir to wake, if any waits.
        pub(crate) fn refuse(&mut self, leader: u32) -> Option<u32> {
            let claim = self.0.get_mut(&leader)?;
            if !matches!(claim.phase, Phase::Asked(_)) {
                return None;
            }
            claim.phase = Phase::Refused;
            Some(claim.heir)
        }

        /// The claim ends: collected by its heir, or outlasted by its leader.
        pub(crate) fn finish(&mut self, leader: u32) -> bool {
            self.0.remove(&leader).is_some()
        }

        /// `pid` ends. A leader's claim that was not taken is refused (its
        /// heir is returned to wake); one it did take ends with it, and so
        /// does one whose heir ends first.
        pub(crate) fn abandon(&mut self, leader: u32, pid: u32) -> (Option<u32>, bool) {
            let Some(claim) = self.0.get(&leader) else {
                return (None, false);
            };
            let taken = matches!(claim.phase, Phase::Taken);
            if claim.heir == pid && !taken || leader == pid && taken {
                return (None, self.finish(leader));
            }
            (
                (leader == pid).then(|| self.refuse(leader)).flatten(),
                false,
            )
        }
    }

    #[cfg(test)]
    mod tests {
        use super::{Claims, Part};
        const LEADER: u32 = 0x1041;
        const HEIR: u32 = 0x1042;
        const OTHER: u32 = 0x1043;

        #[test]
        fn a_claim_is_answered_once_and_only_by_its_leader() {
            let mut claims = Claims::new();
            assert!(claims.ask(LEADER, HEIR, 7));
            assert!(!claims.ask(LEADER, OTHER, 8));
            assert_eq!(claims.part(LEADER, HEIR), Some(Part::Await));
            assert_eq!(claims.part(LEADER, LEADER), Some(Part::Answer(HEIR)));
            assert_eq!(claims.part(LEADER, OTHER), None);
            assert_eq!(claims.part(HEIR, HEIR), None);
            assert_eq!(claims.take(LEADER), Some(7));
            assert_eq!(claims.take(LEADER), None);
            // Past this point nobody is told that nothing happened.
            assert_eq!(claims.refuse(LEADER), None);
            assert_eq!(claims.part(LEADER, HEIR), None);
            assert_eq!(claims.part(LEADER, LEADER), Some(Part::Outlast));
            // The heir ends as every other thread does; the claim stays.
            assert_eq!(claims.abandon(LEADER, HEIR), (None, false));
            assert_eq!(claims.part(LEADER, LEADER), Some(Part::Outlast));
            assert!(claims.finish(LEADER));
            assert!(!claims.finish(LEADER));
        }

        #[test]
        fn a_refused_heir_collects_its_answer_even_from_a_leader_that_ended() {
            let mut claims = Claims::new();
            for ended in [false, true] {
                assert!(claims.ask(LEADER, HEIR, 7));
                if ended {
                    assert_eq!(claims.abandon(LEADER, LEADER), (Some(HEIR), false));
                } else {
                    assert_eq!(claims.refuse(LEADER), Some(HEIR));
                }
                assert_eq!(claims.take(LEADER), None);
                assert_eq!(claims.part(LEADER, LEADER), None);
                assert_eq!(claims.part(LEADER, HEIR), Some(Part::Collect));
                assert!(claims.finish(LEADER));
            }
        }

        #[test]
        fn a_claim_does_not_outlive_the_thread_that_would_finish_it() {
            let mut claims = Claims::new();
            assert!(claims.ask(LEADER, HEIR, 7));
            assert_eq!(claims.abandon(LEADER, OTHER), (None, false));
            assert_eq!(claims.abandon(LEADER, HEIR), (None, true));
            assert_eq!(claims.take(LEADER), None);
            assert!(claims.ask(LEADER, HEIR, 8));
            assert_eq!(claims.take(LEADER), Some(8));
            assert_eq!(claims.abandon(LEADER, LEADER), (None, true));
            // The leader itself may ask: it answers its own claim.
            assert!(claims.ask(LEADER, LEADER, 9));
            assert_eq!(claims.part(LEADER, LEADER), Some(Part::Answer(LEADER)));
            assert_eq!(claims.take(LEADER), Some(9));
        }
    }
}

#[cfg(all(target_arch = "aarch64", kagiroi_linux_personality_active))]
pub(crate) use active::{abandon, before_return, outlasts, request, subject};

#[cfg(all(target_arch = "aarch64", kagiroi_linux_personality_active))]
mod active {
    use super::claims::{Claims, Part};
    use crate::arch::aarch64::usermode::{TrapFrame, context};
    use crate::proc::resident_task::{ResidentTask, TASKS};
    use crate::proc::{
        call_filter_active, event_upcall, own_image_custody, resident_connections, retained_exit,
        thread_membership as membership,
    };
    use crate::sched::waitset;
    use abi::errno::{EBUSY, ENOMEM};
    use alloc::{boxed::Box, sync::Arc};
    use core::sync::atomic::{AtomicUsize, Ordering};

    static CLAIMS: crate::sync::Mutex<Claims<Box<context::CarriedFrame>>> =
        crate::sync::Mutex::new(Claims::new());
    /// Claims there are: every return to EL0 looks here first.
    static OPEN: AtomicUsize = AtomicUsize::new(0);

    /// The process an image `caller` begins is for: its group's leader,
    /// whose place the caller can take, unless that one is gone or ending.
    pub(crate) fn subject(caller: u32) -> u32 {
        let leader = membership::leader(caller);
        if leader == caller || lives(leader, &membership::roster(caller)) {
            leader
        } else {
            caller
        }
    }

    fn lives(leader: u32, members: &[u32]) -> bool {
        members.contains(&leader)
            && retained_exit::pending(leader).is_none()
            && call_filter_active::pending(leader).is_none()
    }

    /// Threads of one program share these. One that changed any of its own
    /// cannot be continued by another without gaining or losing something.
    fn alike(a: &ResidentTask, b: &ResidentTask) -> bool {
        let (ours, theirs) = (&a.restriction, &b.restriction);
        !ours.filters.installed()
            && !theirs.filters.installed()
            && ours.no_new_privileges == theirs.no_new_privileges
            && ours.withheld == theirs.withheld
            && a.creds == b.creds
            && a.user_ns.same(&b.user_ns)
            && a.workspace_creds == b.workspace_creds
            && a.workspace_scope == b.workspace_scope
            && a.pid_ns.domain_id() == b.pid_ns.domain_id()
            && Arc::ptr_eq(&a.fs, &b.fs)
            && Arc::ptr_eq(&a.fds, &b.fds)
            && Arc::ptr_eq(&a.creation_mask, &b.creation_mask)
    }

    /// Whether `leader` can go on as `heir`. Nothing is changed.
    fn judge(heir: u32, leader: u32) -> Result<(), isize> {
        own_image_custody::inheritable(heir, leader)?;
        let members = membership::roster(heir);
        if !lives(leader, &members) || !only_these_run(heir, &members) {
            return Err(-EBUSY);
        }
        let states = TASKS.lock();
        match (states.get(&heir), states.get(&leader)) {
            (Some(ours), Some(theirs)) if alike(ours, theirs) => Ok(()),
            _ => Err(-EBUSY),
        }
    }

    /// No execution but `members` uses `pid`'s address space (a child that
    /// borrows it has not left yet).
    fn only_these_run(pid: u32, members: &[u32]) -> bool {
        use crate::memory::mapping_lease as lease;
        lease::execution_address_identity_for_pid(pid)
            .is_some_and(|(root, _)| lease::root_held_only_by(root, members))
    }

    /// The trapped 221 in its succession form. The answer is EBUSY unless
    /// the leader goes on with this frame, whose answer is zero. A wait's end
    /// writes its own result over x0, so whoever parked here is given its
    /// answer last, on its way out.
    pub(crate) fn request(caller: u32, tf: &mut TrapFrame) {
        let leader = membership::leader(caller);
        let asked = judge(caller, leader).and_then(|()| {
            let frame = Box::try_new(context::CarriedFrame::of(tf)).map_err(|_| -ENOMEM)?;
            let mut claims = CLAIMS.lock();
            if !claims.ask(leader, caller, frame) {
                return Err(-EBUSY);
            }
            OPEN.fetch_add(1, Ordering::AcqRel);
            Ok(())
        });
        tf.set_x(0, asked.err().unwrap_or(-EBUSY) as u64);
        if asked.is_ok() && leader != caller {
            // Asleep, it acts on the claim when its wait ends.
            event_upcall::wake_waiter(leader);
        }
    }

    fn part_of(pid: u32) -> Option<Part> {
        if OPEN.load(Ordering::Acquire) == 0 {
            return None;
        }
        CLAIMS.lock().part(membership::leader(pid), pid)
    }

    fn finish(leader: u32) {
        if CLAIMS.lock().finish(leader) {
            OPEN.fetch_sub(1, Ordering::AcqRel);
        }
    }

    /// Whether `leader` waits for the last other thread of its group.
    pub(crate) fn outlasts(leader: u32) -> bool {
        part_of(leader) == Some(Part::Outlast)
    }

    /// `pid` ends, or will not return to EL0 again.
    pub(crate) fn abandon(pid: u32) {
        if OPEN.load(Ordering::Acquire) == 0 {
            return;
        }
        let (heir, over) = CLAIMS.lock().abandon(membership::leader(pid), pid);
        if over {
            OPEN.fetch_sub(1, Ordering::AcqRel);
        }
        if let Some(heir) = heir {
            wake_parked(heir);
        }
    }

    fn wake_parked(pid: u32) {
        waitset::signal(pid, abi::waitset::WAITSET_EXECUTION_LIFECYCLE);
        crate::sched::wake_pid(pid);
    }

    /// A thread that parked here returns to EL0 with no wait of its own.
    fn end_wait(pid: u32) {
        use waitset::{WaitsetAccessErrorV1 as Error, WaitsetAccessOutcomeV1 as Outcome};
        while let Outcome::Rejected(Error::ConfigWriterBusy { .. }) = waitset::clear_wait_exact(pid)
        {
            core::hint::spin_loop();
        }
    }

    fn park(pid: u32, tf: &mut TrapFrame, waits: impl FnOnce() -> bool) {
        crate::sched::exit_fence::park_waiting_for_peer(
            pid,
            tf,
            waitset::BLOCK_REASON_LINUX_LAST_THREAD,
            |_| {},
            || !waits(),
        );
    }

    /// At the frontier of a return to EL0, with no terminal intent of `pid`.
    /// `true`: look again, the frame may be another's now.
    pub(crate) fn before_return(
        pid: u32,
        tf: &mut TrapFrame,
        withdraw: impl FnOnce() -> bool,
    ) -> bool {
        let Some(part) = part_of(pid) else {
            return false;
        };
        if !withdraw() {
            context::wait_for_interrupt_preserving_exception_return();
            return true;
        }
        end_wait(pid);
        match part {
            Part::Await => park(pid, tf, || part_of(pid) == Some(Part::Await)),
            Part::Collect => {
                finish(membership::leader(pid));
                tf.set_x(0, -EBUSY as u64);
            }
            Part::Answer(heir) => answer(pid, heir, tf),
            Part::Outlast => outlast(pid, tf),
        }
        true
    }

    /// The leader takes the heir's frame, image, CPU selection and signals, or
    /// refuses. The image is the leader's before the heir can end.
    fn answer(leader: u32, heir: u32, tf: &mut TrapFrame) {
        // The group may have changed since the heir was judged.
        let placement = judge(heir, leader)
            .ok()
            .and_then(|()| crate::sched::config::prepare_affinity_transfer(heir, leader));
        let Some(placement) = placement.filter(|_| own_image_custody::succeed(heir, leader)) else {
            let refused = CLAIMS.lock().refuse(leader);
            if let Some(heir) = refused {
                wake_parked(heir);
            }
            return;
        };
        let Some(frame) = CLAIMS.lock().take(leader) else {
            // The heir ended meanwhile: nobody goes on with its image.
            drop(placement);
            own_image_custody::discard_owner(leader);
            return;
        };
        placement.commit();
        if heir != leader {
            // What the leader itself was waiting for is nobody's now.
            resident_connections::withdraw_ring(leader);
            crate::sched::descriptor_wait::active::retire(leader);
            crate::sched::futex_queue::futex_disarm(leader);
            event_upcall::retire(leader);
            let mut states = TASKS.lock();
            let mut signals = states.get(&heir).map(|state| state.signals.clone());
            if let (Some(signals), Some(state)) = (&mut signals, states.get_mut(&leader)) {
                state.signals.succeed(signals);
            }
            drop(states);
            event_upcall::arm(leader);
        }
        frame.enter(tf);
    }

    /// Every other thread ends itself at its next return. The leader waits
    /// for the last of them, and for a child still in its address space.
    fn outlast(leader: u32, tf: &mut TrapFrame) {
        use retained_exit::RetainedExit;
        let members = membership::roster(leader);
        for &member in members.iter().filter(|&&member| member != leader) {
            if retained_exit::pending(member).is_none()
                && retained_exit::try_retain(member, RetainedExit::Thread, 0)
            {
                event_upcall::wake_waiter(member);
                wake_parked(member);
            }
        }
        if members.iter().any(|&member| member != leader) {
            park(leader, tf, || membership::roster_len(leader) > 1);
        } else if only_these_run(leader, &[leader]) {
            finish(leader);
            tf.set_x(0, 0);
        } else {
            context::wait_for_interrupt_preserving_exception_return();
        }
    }
}
