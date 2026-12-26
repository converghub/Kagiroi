//! Finite parent observation sequence on the existing response lane.
//! Known-unpublished data retries; unknown publication and device effects never do.
use super::gpu_progress::Publication;
use abi::gpu_arm::{Mode, Observation};
use libos_common::virtio::gpu_probe::observation::GpuObservationV3;
use spin::Mutex;
struct State {
    values: [Option<GpuObservationV3>; 3],
    admitted: u16,
    published: u16,
    required: u16,
    original: Option<Observation>,
    publishing: bool,
    unknown: bool,
    failure: Option<GpuObservationV3>,
    failure_sent: bool,
}
impl State {
    const fn new() -> Self {
        Self {
            values: [None; 3],
            admitted: 0,
            published: 0,
            required: 0,
            original: None,
            publishing: false,
            unknown: false,
            failure: None,
            failure_sent: false,
        }
    }
    fn terminal_ready(&self) -> bool {
        !self.publishing
            && !self.unknown
            && self.failure.is_none()
            && self.published == self.required
    }
}
static PENDING: Mutex<State> = Mutex::new(State::new());
fn queue_with(cell: &Mutex<State>, value: GpuObservationV3, mode: Mode) -> Result<(), isize> {
    let mut held = cell.lock();
    let ordinal = value.ordinal();
    if matches!(value, GpuObservationV3::Failure(_)) {
        if !value.canonical()
            || held.unknown
            || held.publishing
            || held.failure.is_some()
            || held.original != Some(value.armed())
        {
            return Err(-abi::errno::EPERM);
        }
        held.failure = Some(value);
        return Ok(());
    }

    if !value.canonical()
        || !mode.has_arm()
        || ordinal != held.admitted
        || ordinal >= 3
        || held.unknown
        || (ordinal > 0 && mode != Mode::NegativeFaultClose)
    {
        return Err(-abi::errno::EBUSY);
    }
    let original = value.armed();
    if ordinal == 0 {
        if held.original.is_some() {
            return Err(-abi::errno::EBUSY);
        }
        held.original = Some(original);
        held.required = if mode == Mode::NegativeFaultClose {
            3
        } else {
            1
        };
    } else if held.original != Some(original) {
        return Err(-abi::errno::EPERM);
    }
    if let GpuObservationV3::IsolationClosed(v) = value {
        let Some(GpuObservationV3::FaultObserved(f)) = held.values[1] else {
            return Err(-abi::errno::EPERM);
        };
        if !v.matches_fault(&f) {
            return Err(-abi::errno::EPERM);
        }
    }
    if let GpuObservationV3::FaultObserved(v) = value {
        if v.actual.expected_count != 2 {
            return Err(-abi::errno::EPERM);
        }
    }
    held.values[ordinal as usize] = Some(value);
    held.admitted += 1;
    Ok(())
}
pub(super) fn queue(value: Observation, mode: Mode) -> Result<(), isize> {
    queue_with(&PENDING, GpuObservationV3::Armed(value), mode)
}
#[allow(
    dead_code,
    reason = "actual fault/isolation owner callback connection is pending; no fabricated producer"
)]
pub(super) fn queue_observation(value: GpuObservationV3, mode: Mode) -> Result<(), isize> {
    queue_with(&PENDING, value, mode)
}
pub(super) fn parent_terminal_ready(value: &abi::gpu_progress::ProgressV1) -> bool {
    if value.stage != abi::gpu_progress::PARENT_RETIRED {
        return true;
    }
    let held = PENDING.lock();
    if let Some(original) = held.original {
        if (value.pid, value.trace, value.request_seq)
            != (original.pid, original.spawn_trace, original.spawn_seq)
        {
            return false;
        }
    }
    held.terminal_ready()
}
struct Attempt<'a> {
    cell: &'a Mutex<State>,
    value: GpuObservationV3,
    ordinal: u16,
    complete: bool,
}
impl<'a> Attempt<'a> {
    fn claim(cell: &'a Mutex<State>) -> Option<Self> {
        let mut held = cell.lock();
        if held.publishing
            || held.unknown
            || held.published >= held.admitted && (held.failure.is_none() || held.failure_sent)
        {
            return None;
        }
        let ordinal = if held.failure.is_some() && !held.failure_sent {
            3
        } else {
            held.published
        };
        let value = if ordinal == 3 {
            held.failure?
        } else {
            held.values[ordinal as usize]?
        };
        held.publishing = true;
        Some(Self {
            cell,
            value,
            ordinal,
            complete: false,
        })
    }
    fn finish(mut self, outcome: Publication) {
        let mut held = self.cell.lock();
        assert!(held.publishing && (self.ordinal == 3 || held.published == self.ordinal));
        match outcome {
            Publication::KnownUnpublished(_) => {}
            Publication::Published(_) => {
                if self.ordinal == 3 {
                    held.failure_sent = true;
                } else {
                    held.published += 1;
                }
            }
            Publication::PublicationUnknown => held.unknown = true,
        }
        held.publishing = false;
        self.complete = true;
    }
}
impl Drop for Attempt<'_> {
    fn drop(&mut self) {
        if !self.complete {
            let mut held = self.cell.lock();
            held.publishing = false;
            held.unknown = true;
        }
    }
}
/// Read-only form of `Attempt::claim`'s admission: the next `flush` would
/// publish. Each pass publishes at most one, so the loop re-runs while this holds.
pub(super) fn publication_pending() -> bool {
    let held = PENDING.lock();
    !(held.publishing
        || held.unknown
        || held.published >= held.admitted && (held.failure.is_none() || held.failure_sent))
}
pub(super) fn flush(publish: &mut impl FnMut(&GpuObservationV3) -> Publication) {
    if let Some(attempt) = Attempt::claim(&PENDING) {
        let result = publish(&attempt.value);
        attempt.finish(result);
    }
}
#[cfg(test)]
mod tests {
    use super::super::gpu_progress::{Notification, Unpublished};
    use super::*;
    fn arm() -> Observation {
        Observation {
            pid: 0x1007,
            spawn_trace: (1 << 63) | 7,
            spawn_seq: 8,
            image: [3; 32],
            arm_trace: (1 << 63) | 9,
            arm_seq: 11,
            nonce: 1,
            backend_incarnation: 2,
            projection_generation: 3,
            guard_iova: 0x1000,
            endpoint: 24,
        }
    }
    #[test]
    fn actual_arm_publication_retries_only_known_unpublished_and_retains_unknown() {
        for unknown in [false, true] {
            let cell = Mutex::new(State::new());
            queue_with(&cell, GpuObservationV3::Armed(arm()), Mode::ArmClose).unwrap();
            assert!(queue_with(&cell, GpuObservationV3::Armed(arm()), Mode::ArmClose).is_err());
            let attempt = Attempt::claim(&cell).unwrap();
            assert!(cell.try_lock().is_some());
            assert!(Attempt::claim(&cell).is_none());
            assert!(!cell.lock().terminal_ready());
            attempt.finish(Publication::KnownUnpublished(Unpublished::Capacity));
            assert!(!cell.lock().terminal_ready());
            let attempt = Attempt::claim(&cell).unwrap();
            if unknown {
                drop(attempt);
            } else {
                attempt.finish(Publication::Published(Notification::Sent));
            }
            assert!(Attempt::claim(&cell).is_none());
            assert_eq!(cell.lock().terminal_ready(), !unknown);
        }
        let cell = Mutex::new(State::new());
        queue_with(
            &cell,
            GpuObservationV3::Armed(arm()),
            Mode::NegativeFaultClose,
        )
        .unwrap();
        Attempt::claim(&cell)
            .unwrap()
            .finish(Publication::Published(Notification::Sent));
        assert!(
            !cell.lock().terminal_ready(),
            "negative terminal waits actual fault and isolation publication"
        );
    }
    #[test]
    fn failure_is_a_terminal_not_positive_fourth_stage_and_unknown_never_replays() {
        use libos_common::virtio::gpu_probe::observation::FaultFailure;
        for unknown in [false, true] {
            let cell = Mutex::new(State::new());
            let armed = arm();
            queue_with(
                &cell,
                GpuObservationV3::Armed(armed),
                Mode::NegativeFaultClose,
            )
            .unwrap();
            Attempt::claim(&cell)
                .unwrap()
                .finish(Publication::Published(Notification::Sent));
            let failure = FaultFailure {
                armed,
                control_trace: armed.arm_trace + 1,
                control_seq: armed.arm_seq + 1,
                point: 3,
                status: -5,
                polls: 1,
                observe_called: true,
                observe_status: -5,
                actual: abi::iommu_probe::Observation::default(),
                deadline: 2000,
                before_clock: 1000,
                after_clock: None,
                audit_called: false,
                audit_status: 0,
                audit: None,
            };
            queue_with(
                &cell,
                GpuObservationV3::Failure(failure),
                Mode::NegativeFaultClose,
            )
            .unwrap();
            let attempt = Attempt::claim(&cell).unwrap();
            assert_eq!(attempt.ordinal, 3);
            attempt.finish(Publication::KnownUnpublished(Unpublished::Capacity));
            assert!(!cell.lock().terminal_ready());
            let attempt = Attempt::claim(&cell).unwrap();
            if unknown {
                drop(attempt);
            } else {
                attempt.finish(Publication::Published(Notification::Sent));
            }
            assert!(Attempt::claim(&cell).is_none());
            assert!(!cell.lock().terminal_ready());
            assert!(
                queue_with(
                    &cell,
                    GpuObservationV3::Failure(failure),
                    Mode::NegativeFaultClose
                )
                .is_err()
            );
        }
    }
}
