//! One mode-selected semantic collector shared by Diagnostics and the host.
//! These records prove neither page custody nor input/retirement authority.
use crate::{
    input_target_window as w, mac_graphics_interaction as i,
    mac_graphics_interaction_gpu::InteractionGpuFrameV1 as Frame,
    mac_graphics_interaction_stopped::InteractionGpuStoppedV1 as Stopped,
    mac_graphics_interaction_transport as t,
};
use abi::proof::Digest256;
use sha2::{Digest, Sha256};

pub fn flush_digest(frame: &Frame) -> Digest256 {
    let (bytes, length) = frame.expected_request(12);
    Digest256(Sha256::digest(&bytes[..length]).into())
}
pub fn parent_matches(parent: &w::ParentClosed, stopped: &Stopped, digest: Digest256) -> bool {
    let base = &stopped.physical;
    let request = abi::eventtx::EventTxObserveRequestV1::new(parent.grant.completion_read);
    stopped.valid()
        && parent.scope == base.scope
        && parent.stopped_digest == digest
        && !digest.is_zero()
        && parent.grant.matches_target(
            parent.scope.target_pid,
            parent.scope.namespace,
            base.binding_digest,
        )
        && parent.grant.grantor_pid == crate::spawn_policy::ORCHESTRATOROS_PID
        && parent.baseline.canonical_for(&request)
        && parent.completion.canonical_for(&request)
        && parent.baseline.stats.owner_pid == parent.grant.grantor_pid
        && parent.completion.stats.owner_pid == parent.grant.grantor_pid
        && parent.baseline.stats.signals_total == 0
        && parent.completion.stats.signals_total == 1
        && parent.baseline.resource_incarnation == parent.completion.resource_incarnation
        && parent.baseline.publication_epoch == parent.completion.publication_epoch
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Sequence,
    Digest,
    Kind,
    Shape,
    Scope,
    Chain,
    Failed,
}
pub struct WindowV1 {
    pub challenge: w::Scope,
    pub next: u64,
    pub ready: Option<(w::Ready, Digest256)>,
    pub binding: Option<i::SeatBindingV1>,
    pub input: Option<(i::InputCycleV1, Digest256)>,
    pub previous_input: Option<(i::InputCycleV1, Digest256)>,
    pub frame: Option<(Frame, Digest256)>,
    pub timing: Option<i::TimingV3>,
    pub stopped: Option<(Stopped, Digest256)>,
    pub parent: Option<(w::ParentClosed, Digest256)>,
    failed: bool,
}
impl WindowV1 {
    pub fn new(challenge: w::Scope) -> Option<Self> {
        challenge.valid_challenge().then_some(Self {
            challenge,
            next: 1,
            ready: None,
            binding: None,
            input: None,
            previous_input: None,
            frame: None,
            timing: None,
            stopped: None,
            parent: None,
            failed: false,
        })
    }
    pub fn complete(&self) -> bool {
        !self.failed && self.next == t::FINAL_SEQUENCE + 1 && self.parent.is_some()
    }
    pub fn failed(&self) -> bool {
        self.failed
    }
    /// Advance once after validating the full original record. The transport
    /// owner separately retains that record until its actual ACK is consumed.
    pub fn observe(&mut self, record: &t::RecordV1) -> Result<(), Error> {
        if self.failed {
            return Err(Error::Failed);
        }
        let result = self.observe_inner(record);
        if result.is_err() {
            self.failed = true;
        }
        result
    }
    fn observe_inner(&mut self, record: &t::RecordV1) -> Result<(), Error> {
        if record.sequence != self.next {
            return Err(Error::Sequence);
        }
        if record.length > t::MAX_PAYLOAD {
            return Err(Error::Shape);
        }
        let bytes = &record.payload[..record.length];
        if record.digest != t::record_digest(record.sequence, record.kind, bytes) {
            return Err(Error::Digest);
        }
        // Failure has a distinct mode-selected decoder. It cannot complete the
        // functional collector, and no subsequent record repairs it.
        if record.kind == t::FAILED {
            self.failed = true;
            return Err(Error::Failed);
        }
        if t::kind_at(record.sequence) != Some(record.kind) {
            return Err(Error::Kind);
        }
        match record.kind {
            t::READY => {
                let ready = w::Ready::decode(bytes)
                    .filter(w::Ready::valid)
                    .ok_or(Error::Shape)?;
                if !ready.scope.same_challenge(&self.challenge) {
                    return Err(Error::Scope);
                }
                self.ready = Some((ready, record.digest));
            }
            t::OPEN => {
                if w::Scope::decode(bytes) != self.ready.map(|r| r.0.scope) {
                    return Err(Error::Scope);
                }
            }
            t::ARMED => {
                let binding = i::SeatBindingV1::decode(bytes).ok_or(Error::Shape)?;
                let (frame, _) = self.frame.ok_or(Error::Chain)?;
                if !binding.focus.matches_surface(&frame.evidence.gtk)
                    || binding.request.run_scope_digest
                        != <[u8; 32]>::from(Sha256::digest(frame.evidence.scope.encode()))
                {
                    return Err(Error::Scope);
                }
                self.binding = Some(binding);
            }
            t::INPUT => {
                let input = i::InputCycleV1::decode(bytes).ok_or(Error::Shape)?;
                let (ready, _) = self.ready.ok_or(Error::Chain)?;
                let (prior, prior_digest) = self.frame.ok_or(Error::Chain)?;
                let prefix = self
                    .input
                    .map_or(Digest256::zero(), |v| v.0.prefix_digest());
                if !input.matches(&ready, prior.evidence.ordinal, prior_digest, prefix) {
                    return Err(Error::Chain);
                }
                self.previous_input = self.input;
                self.input = Some((input, record.digest));
            }
            t::FRAME => {
                let frame = Frame::decode(bytes).ok_or(Error::Shape)?;
                let (ready, ready_digest) = self.ready.ok_or(Error::Chain)?;
                if !frame.matches(
                    &ready,
                    ready_digest,
                    self.binding.as_ref(),
                    self.input.as_ref().map(|v| (&v.0, v.1)),
                    self.previous_input.as_ref().map(|v| (&v.0, v.1)),
                    self.frame.as_ref().map(|v| (&v.0, v.1)),
                ) {
                    return Err(Error::Chain);
                }
                if self.frame.is_some_and(|(prior, _)| {
                    prior.evidence.startup != frame.evidence.startup
                        || prior.evidence.configuration.is_some_and(|p| {
                            frame.evidence.configuration.is_none_or(|c| {
                                c != p
                                    && !(c.event_count > p.event_count
                                        && c.irq_delivery > p.irq_delivery)
                            })
                        })
                }) {
                    return Err(Error::Chain);
                }
                self.frame = Some((frame, record.digest));
            }
            t::TIMING => {
                let timing = i::TimingV3::decode(bytes).ok_or(Error::Shape)?;
                let (input, _) = self.input.ok_or(Error::Chain)?;
                let (frame, digest) = self.frame.ok_or(Error::Chain)?;
                let seat = frame.seat.ok_or(Error::Chain)?;
                if timing.cycle != input.cycle
                    || frame.evidence.ordinal != timing.cycle + 1
                    || timing.scope_digest
                        != Digest256(Sha256::digest(frame.evidence.scope.encode()).into())
                    || timing.input_prefix_digest != input.prefix_digest()
                    || timing.seat_digest
                        != i::digest(
                            b"Kagiroi.MacGraphics.Interaction12.SeatCycle.V1\0",
                            &seat.encode(),
                        )
                    || timing.frame_digest != digest
                    || timing.flush_digest != flush_digest(&frame)
                    || timing
                        .first_owned_candidate
                        .is_some_and(|v| !v.matches(&seat.before_owned, &frame.evidence.gtk))
                    || timing.startup.is_some_and(|s| {
                        s.wayland_client_tag != 0
                            && s.wayland_client_tag != frame.evidence.gtk.client_tag
                    })
                    || self
                        .timing
                        .is_some_and(|prior| prior.startup != timing.startup)
                {
                    return Err(Error::Chain);
                }
                self.timing = Some(timing);
            }
            t::STOPPED => {
                let stopped = Stopped::decode(bytes).ok_or(Error::Shape)?;
                let (ready, ready_digest) = self.ready.ok_or(Error::Chain)?;
                let (frame, digest) = self.frame.ok_or(Error::Chain)?;
                if !stopped.matches(
                    &ready,
                    ready_digest,
                    self.input
                        .as_ref()
                        .map(|v| (&v.0, v.1))
                        .ok_or(Error::Chain)?,
                    &frame,
                    digest,
                ) || self.timing.is_none_or(|v| v.cycle != i::CYCLES)
                {
                    return Err(Error::Chain);
                }
                self.stopped = Some((stopped, record.digest));
            }
            t::PARENT_CLOSED => {
                let parent = w::ParentClosed::decode(bytes).ok_or(Error::Shape)?;
                let (stopped, digest) = self.stopped.ok_or(Error::Chain)?;
                if !parent_matches(&parent, &stopped, digest) {
                    return Err(Error::Chain);
                }
                self.parent = Some((parent, record.digest));
            }
            _ => return Err(Error::Kind),
        }
        self.next += 1;
        Ok(())
    }
}
