//! Closed interaction12 diagnostic data. This is a separate wire from the
//! baseline9/three-frame window; it grants no input, IRQ, renderer or authority.
use abi::{pci_irq as irq, proof::Digest256};
use sha2::{Digest, Sha256};

use crate::{
    input_target_window::{self as target, Input, InputEvent, Ready},
    mac_graphics_gtk_surface::GtkSurfaceV1,
    mac_graphics_keymap::{OutcomeV1, RequestV1},
};

pub const MODE: u32 = 2;
pub const CYCLES: u32 = 11;
pub const FRAMES: u32 = 12;
const EVENTS_PER_CYCLE: u32 = 6;
pub const TOTAL_EVENTS: u32 = CYCLES * EVENTS_PER_CYCLE;

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActionV1 {
    KeyA = 1,
    Backspace = 2,
}
impl ActionV1 {
    pub fn for_cycle(cycle: u32) -> Option<Self> {
        (1..=CYCLES).contains(&cycle).then_some(if cycle % 2 == 1 {
            Self::KeyA
        } else {
            Self::Backspace
        })
    }
    pub fn decode(raw: u32) -> Option<Self> {
        match raw {
            1 => Some(Self::KeyA),
            2 => Some(Self::Backspace),
            _ => None,
        }
    }
    pub const fn evdev(self) -> u16 {
        match self {
            Self::KeyA => 30,
            Self::Backspace => 14,
        }
    }
}

pub fn digest(domain: &[u8], bytes: &[u8]) -> Digest256 {
    let mut hash = Sha256::new();
    hash.update(domain);
    hash.update(bytes);
    Digest256(hash.finalize().into())
}
pub fn plan_digest() -> Digest256 {
    digest(
        b"Kagiroi.MacGraphics.Interaction12.Plan.V1\0",
        b"12frames;11cycles;a,backspace,a,backspace,a,backspace,a,backspace,a,backspace,a;key-down,key-up,SYN;ABS-X8192,ABS-Y16384,SYN;focus-once;US-keymap-once",
    )
}
pub fn surface_digest(surface: &GtkSurfaceV1) -> Digest256 {
    digest(
        b"Kagiroi.MacGraphics.Interaction12.Surface.V1\0",
        &surface.encode(),
    )
}

/// Exact native packet sizes from the existing seat codec: two 24-byte keys
/// and, only for the inside route, a 20-byte motion with optional 8-byte frame.
pub fn native_ranges_valid(
    route: u32,
    start: u64,
    key_end: u64,
    release_end: u64,
    motion_end: Option<u64>,
) -> bool {
    start.checked_add(24) == Some(key_end)
        && key_end.checked_add(24) == Some(release_end)
        && match (route, motion_end) {
            (1, None) => true,
            (2, Some(end)) => {
                release_end.checked_add(20) == Some(end) || release_end.checked_add(28) == Some(end)
            }
            _ => false,
        }
}

/// Canonical publications are strictly ordered by both counters. Equality is
/// an already-observed event, including one first seen before key delivery.
pub fn publication_advance(previous: &GtkSurfaceV1, next: &GtkSurfaceV1) -> Option<bool> {
    if !previous.valid() || !next.valid() || !next.same_source(previous) {
        return None;
    }
    if next == previous {
        return Some(false);
    }
    (next.commit_sequence > previous.commit_sequence
        && next.owned_revision > previous.owned_revision)
        .then_some(true)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InputCycleV1 {
    pub cycle: u32,
    pub action: ActionV1,
    pub prior_frame_digest: Digest256,
    pub prior_input_prefix: Digest256,
    pub input: Input,
}
impl InputCycleV1 {
    pub const BYTES: usize = 1056;
    pub fn valid_shape(&self) -> bool {
        ActionV1::for_cycle(self.cycle) == Some(self.action)
            && !self.prior_frame_digest.is_zero()
            && (self.prior_input_prefix.is_zero() == (self.cycle == 1))
            && self.input.count == EVENTS_PER_CYCLE
            && self.input.events[EVENTS_PER_CYCLE as usize..]
                .iter()
                .all(|event| *event == InputEvent::default())
    }
    pub fn matches(
        &self,
        ready: &Ready,
        expected_cycle: u32,
        prior_frame: Digest256,
        prior_input: Digest256,
    ) -> bool {
        if !self.valid_shape()
            || !ready.valid()
            || ready.devices[0].role != 1
            || ready.devices[1].role != 2
            || self.cycle != expected_cycle
            || self.prior_frame_digest != prior_frame
            || self.prior_input_prefix != prior_input
            || self.input.scope != ready.scope
            || self.input.ready_digest != target::record_digest(1, target::READY, &ready.encode())
        {
            return false;
        }
        let code = self.action.evdev();
        let expected = [
            (0, 1, code, 1),
            (0, 1, code, 0),
            (0, 0, 0, 0),
            (1, 3, 0, 8192),
            (1, 3, 1, 16384),
            (1, 0, 0, 0),
        ];
        let mut used = [0u16; 2];
        let mut deliveries = [0u64; 2];
        let cycle_used = ((self.cycle - 1) * 3) as u16;
        for (index, event) in self.input.events[..6].iter().enumerate() {
            if (event.slot, event.kind, event.code, event.value) != expected[index]
                || event.sequence != index as u32 + 1
            {
                return false;
            }
            let slot = event.slot as usize;
            let device = ready.devices[slot];
            if event.endpoint != device.dma.endpoint
                || event.used_index
                    != device
                        .used_baseline
                        .wrapping_add(cycle_used)
                        .wrapping_add(used[slot])
                || event.descriptor >= device.queue_size
                || event.irq_delivery == 0
                || event.irq_delivery < deliveries[slot]
            {
                return false;
            }
            used[slot] += 1;
            deliveries[slot] = event.irq_delivery;
        }
        (0..2).all(|slot| {
            let observed = self.input.irqs[slot];
            let baseline = ready.devices[slot].irq;
            observed.valid()
                && matches!(observed.operation, irq::OBSERVE_LINE | irq::REARM)
                && matches!(observed.phase, irq::BOUND | irq::MASKED)
                && observed.owner_pid == baseline.owner_pid
                && observed.intid == baseline.intid
                && observed.trigger == baseline.trigger
                && observed.resource_incarnation == baseline.resource_incarnation
                && observed.address_root == baseline.address_root
                && observed.ring_generation == baseline.ring_generation
                && observed.lost == 0
                && observed.delivered >= deliveries[slot]
                && used[slot] == 3
        })
    }
    pub fn input_digest(&self) -> Digest256 {
        digest(
            b"Kagiroi.MacGraphics.Interaction12.Input.V1\0",
            &self.input.encode(),
        )
    }
    pub fn prefix_digest(&self) -> Digest256 {
        let mut hash = Sha256::new();
        hash.update(b"Kagiroi.MacGraphics.Interaction12.Prefix.V1\0");
        hash.update(plan_digest().0);
        hash.update(self.cycle.to_le_bytes());
        hash.update((self.action as u32).to_le_bytes());
        hash.update(self.prior_frame_digest.0);
        hash.update(self.prior_input_prefix.0);
        hash.update(self.input.encode());
        Digest256(hash.finalize().into())
    }
    pub fn encode(self) -> [u8; Self::BYTES] {
        let mut bytes = header::<{ Self::BYTES }>(b"KIC1");
        put32(&mut bytes, 12, self.cycle);
        put32(&mut bytes, 16, self.action as u32);
        put32(&mut bytes, 20, EVENTS_PER_CYCLE);
        put32(&mut bytes, 24, self.cycle.saturating_mul(EVENTS_PER_CYCLE));
        bytes[32..64].copy_from_slice(&self.prior_frame_digest.0);
        bytes[64..96].copy_from_slice(&self.prior_input_prefix.0);
        bytes[96..128].copy_from_slice(&self.input_digest().0);
        bytes[128..160].copy_from_slice(&self.prefix_digest().0);
        bytes[160..].copy_from_slice(&self.input.encode());
        bytes
    }
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if !has_header(bytes, b"KIC1", Self::BYTES)
            || word32(bytes, 20) != EVENTS_PER_CYCLE
            || bytes[28..32] != [0; 4]
        {
            return None;
        }
        let value = Self {
            cycle: word32(bytes, 12),
            action: ActionV1::decode(word32(bytes, 16))?,
            prior_frame_digest: get_digest(bytes, 32),
            prior_input_prefix: get_digest(bytes, 64),
            input: Input::decode(&bytes[160..])?,
        };
        (value.valid_shape()
            && word32(bytes, 24) == value.cycle * EVENTS_PER_CYCLE
            && get_digest(bytes, 96) == value.input_digest()
            && get_digest(bytes, 128) == value.prefix_digest())
        .then_some(value)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FocusV1 {
    pub gtk_pid: u32,
    pub client_tag: u32,
    pub window_id: u32,
    pub surface_id: u32,
    pub epoch: u64,
    pub keyboard_object: u32,
    pub pointer_object: u32,
}
impl FocusV1 {
    pub fn valid(&self) -> bool {
        abi::proc::is_dynamic_pid_v1(self.gtk_pid)
            && self.client_tag != 0
            && (1..=u16::MAX as u32).contains(&self.window_id)
            && self.surface_id > 1
            && self.epoch != 0
            && self.keyboard_object > 1
            && self.pointer_object > 1
            && self.keyboard_object != self.pointer_object
    }
    pub fn matches_surface(&self, surface: &GtkSurfaceV1) -> bool {
        self.valid()
            && surface.valid()
            && self.gtk_pid == surface.pid
            && self.client_tag == surface.client_tag
            && self.window_id == surface.window_id
            && self.surface_id == surface.surface_id
    }
    fn encode(self) -> [u8; 32] {
        let mut bytes = [0; 32];
        for (offset, word) in [
            (0, self.gtk_pid),
            (4, self.client_tag),
            (8, self.window_id),
            (12, self.surface_id),
            (24, self.keyboard_object),
            (28, self.pointer_object),
        ] {
            put32(&mut bytes, offset, word);
        }
        put64(&mut bytes, 16, self.epoch);
        bytes
    }
    fn decode(bytes: &[u8]) -> Self {
        Self {
            gtk_pid: word32(bytes, 0),
            client_tag: word32(bytes, 4),
            window_id: word32(bytes, 8),
            surface_id: word32(bytes, 12),
            epoch: word64(bytes, 16),
            keyboard_object: word32(bytes, 24),
            pointer_object: word32(bytes, 28),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SeatBindingV1 {
    pub focus: FocusV1,
    pub request_seq: u64,
    pub request_trace: u64,
    pub helper_pid: u32,
    pub helper_exit_status: i32,
    pub keymap_written_end: u64,
    pub focus_written_end: u64,
    pub sender_closed: bool,
    /// Existing route: 1=global pointer outside GTK, 2=GTK MotionFrame write.
    pub pointer_route: u32,
    pub request: RequestV1,
    pub outcome: OutcomeV1,
}
impl SeatBindingV1 {
    pub const BYTES: usize = 384;
    pub fn valid(&self) -> bool {
        self.focus.valid()
            && self.request_seq != 0
            && self.request_trace != 0
            && self.request_trace & !abi::spawn::SPAWN_TRACE_ID_VALUE_MASK == 0
            && self.sender_closed
            && self.helper_exit_status == 0
            && self.request.gtk_pid == self.focus.gtk_pid
            && self.request.client_tag == self.focus.client_tag
            && self.request.keyboard_object == self.focus.keyboard_object
            && self.outcome.success(&self.request, self.helper_pid)
            && self.keymap_written_end >= self.request.end
            && self.focus_written_end > self.keymap_written_end
            && matches!(self.pointer_route, 1 | 2)
    }
    pub fn encode(self) -> [u8; Self::BYTES] {
        let mut bytes = header::<{ Self::BYTES }>(b"KISB");
        put32(&mut bytes, 12, self.pointer_route);
        bytes[16..48].copy_from_slice(&self.focus.encode());
        put64(&mut bytes, 48, self.request_seq);
        put64(&mut bytes, 56, self.request_trace);
        put32(&mut bytes, 64, self.helper_pid);
        put32(&mut bytes, 68, u32::from(self.sender_closed));
        put64(&mut bytes, 72, self.keymap_written_end);
        put64(&mut bytes, 80, self.focus_written_end);
        put32(&mut bytes, 88, self.helper_exit_status as u32);
        bytes[96..224].copy_from_slice(&self.request.encode());
        bytes[224..].copy_from_slice(&self.outcome.encode());
        bytes
    }
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if !has_header(bytes, b"KISB", Self::BYTES)
            || word32(bytes, 68) != 1
            || bytes[92..96] != [0; 4]
        {
            return None;
        }
        let value = Self {
            focus: FocusV1::decode(&bytes[16..48]),
            request_seq: word64(bytes, 48),
            request_trace: word64(bytes, 56),
            helper_pid: word32(bytes, 64),
            sender_closed: true,
            keymap_written_end: word64(bytes, 72),
            focus_written_end: word64(bytes, 80),
            helper_exit_status: word32(bytes, 88) as i32,
            pointer_route: word32(bytes, 12),
            request: RequestV1::decode(&bytes[96..224])?,
            outcome: OutcomeV1::decode(&bytes[224..])?,
        };
        value.valid().then_some(value)
    }
    pub fn digest(&self) -> Digest256 {
        digest(
            b"Kagiroi.MacGraphics.Interaction12.SeatBinding.V1\0",
            &self.encode(),
        )
    }
}

/// Immutable receipt for one completed action, not an old GtkSeatV1 record.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SeatCycleV1 {
    pub cycle: u32,
    pub action: ActionV1,
    pub binding_digest: Digest256,
    pub input_prefix_digest: Digest256,
    pub before_owned: GtkSurfaceV1,
    pub after_surface_digest: Digest256,
    pub after_pixels_digest: Digest256,
    pub native_wire_digest: Digest256,
    pub after_commit: u64,
    pub after_revision: u64,
    pub first_key_start: u64,
    pub first_key_end: u64,
    pub first_key_written_end: u64,
    pub final_written_end: u64,
    pub pointer_route: u32,
}
impl SeatCycleV1 {
    // Full before-owned receipt replaces 80 duplicated bytes. No payload-cap
    // increase or old-320-byte fallback is needed (baseline seat is 512 bytes).
    pub const BYTES: usize = 496;
    pub fn valid(&self) -> bool {
        ActionV1::for_cycle(self.cycle) == Some(self.action)
            && self.before_owned.valid()
            && [
                self.binding_digest,
                self.input_prefix_digest,
                self.after_surface_digest,
                self.after_pixels_digest,
                self.native_wire_digest,
            ]
            .iter()
            .all(|value| !value.is_zero())
            && self.after_pixels_digest.0 != self.before_owned.pixels_bgra_digest
            && self.after_commit > self.before_owned.commit_sequence
            && self.after_revision > self.before_owned.owned_revision
            && self.first_key_written_end == self.first_key_end
            && self
                .first_key_end
                .checked_add(24)
                .is_some_and(|release_end| {
                    native_ranges_valid(
                        self.pointer_route,
                        self.first_key_start,
                        self.first_key_end,
                        release_end,
                        (self.pointer_route == 2).then_some(self.final_written_end),
                    ) && (self.pointer_route == 2 || self.final_written_end == release_end)
                })
    }
    /// Independent host join: the acknowledged prior frame and frozen latest
    /// before-owned receipt are distinct, both bound to the same GTK source.
    pub fn matches(
        &self,
        binding: &SeatBindingV1,
        prior_frame: &GtkSurfaceV1,
        after: &GtkSurfaceV1,
    ) -> bool {
        self.valid()
            && binding.valid()
            && self.binding_digest == binding.digest()
            && binding.focus.matches_surface(&self.before_owned)
            && binding.focus.matches_surface(after)
            && self.pointer_route == binding.pointer_route
            && publication_advance(prior_frame, &self.before_owned).is_some()
            && after.valid()
            && after.same_source(&self.before_owned)
            && self.after_surface_digest == surface_digest(after)
            && self.after_pixels_digest.0 == after.pixels_bgra_digest
            && self.after_commit == after.commit_sequence
            && self.after_revision == after.owned_revision
            && self.after_pixels_digest.0 != prior_frame.pixels_bgra_digest
    }
    pub fn encode(self) -> [u8; Self::BYTES] {
        let mut bytes = header::<{ Self::BYTES }>(b"KISC");
        put32(&mut bytes, 12, self.cycle);
        for (index, value) in [
            self.binding_digest,
            self.input_prefix_digest,
            self.after_surface_digest,
            self.after_pixels_digest,
            self.native_wire_digest,
        ]
        .into_iter()
        .enumerate()
        {
            bytes[16 + index * 32..48 + index * 32].copy_from_slice(&value.0);
        }
        for (index, value) in [
            self.after_commit,
            self.after_revision,
            self.first_key_start,
            self.first_key_end,
            self.first_key_written_end,
            self.final_written_end,
        ]
        .into_iter()
        .enumerate()
        {
            put64(&mut bytes, 176 + index * 8, value);
        }
        put32(&mut bytes, 224, self.action as u32);
        put32(&mut bytes, 228, self.pointer_route);
        put32(&mut bytes, 232, self.cycle.saturating_mul(EVENTS_PER_CYCLE));
        bytes[240..496].copy_from_slice(&self.before_owned.encode());
        bytes
    }
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if !has_header(bytes, b"KISC", Self::BYTES) || bytes[236..240] != [0; 4] {
            return None;
        }
        let value = Self {
            cycle: word32(bytes, 12),
            action: ActionV1::decode(word32(bytes, 224))?,
            binding_digest: get_digest(bytes, 16),
            input_prefix_digest: get_digest(bytes, 48),
            after_surface_digest: get_digest(bytes, 80),
            after_pixels_digest: get_digest(bytes, 112),
            native_wire_digest: get_digest(bytes, 144),
            after_commit: word64(bytes, 176),
            after_revision: word64(bytes, 184),
            first_key_start: word64(bytes, 192),
            first_key_end: word64(bytes, 200),
            first_key_written_end: word64(bytes, 208),
            final_written_end: word64(bytes, 216),
            pointer_route: word32(bytes, 228),
            before_owned: GtkSurfaceV1::decode(&bytes[240..496])?,
        };
        (value.valid() && word32(bytes, 232) == value.cycle * EVENTS_PER_CYCLE).then_some(value)
    }
}

/// A post-key fresh publication candidate is diagnostic: caret/transition
/// updates are possible. Its full receipt digest includes non-exported IDs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FirstOwnedCandidateV1 {
    pub surface_digest: Digest256,
    pub commit: u64,
    pub revision: u64,
    pub clock_ms: Option<u64>,
    pub pid: u32,
    pub peer_pid: u32,
    pub client_tag: u32,
    pub window_id: u32,
    pub surface_id: u32,
}
impl FirstOwnedCandidateV1 {
    pub fn from_surface(surface: &GtkSurfaceV1, clock_ms: Option<u64>) -> Self {
        Self {
            surface_digest: surface_digest(surface),
            commit: surface.commit_sequence,
            revision: surface.owned_revision,
            clock_ms,
            pid: surface.pid,
            peer_pid: surface.peer_pid,
            client_tag: surface.client_tag,
            window_id: surface.window_id,
            surface_id: surface.surface_id,
        }
    }
    pub fn valid(&self) -> bool {
        !self.surface_digest.is_zero()
            && abi::proc::is_dynamic_pid_v1(self.pid)
            && self.peer_pid != 0
            && self.client_tag != 0
            && self.window_id != 0
            && self.surface_id != 0
            && self.commit != 0
            && self.revision != 0
    }
    pub fn matches(&self, before: &GtkSurfaceV1, after: &GtkSurfaceV1) -> bool {
        self.valid()
            && before.same_source(after)
            && self.pid == after.pid
            && self.peer_pid == after.peer_pid
            && self.client_tag == after.client_tag
            && self.window_id == after.window_id
            && self.surface_id == after.surface_id
            && self.commit > before.commit_sequence
            && self.commit <= after.commit_sequence
            && self.revision > before.owned_revision
            && self.revision <= after.owned_revision
            && ((self.commit == after.commit_sequence) == (self.revision == after.owned_revision))
            && (self.commit != after.commit_sequence
                || self.surface_digest == surface_digest(after))
    }
}

/// Frozen passive-clock milestones: Hello queued, xdg surface accepted,
/// parent-observed keymap delivery receipt, configure written. AUTH identity
/// binds Hello without a clock; the other stages bind one Wayland client.
/// The keymap receipt includes relay validation and helper termination.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StartupMilestonesV2 {
    pub connection_id: u32,
    pub wayland_client_tag: u32,
    pub attempted_mask: u32,
    pub samples_ms: [Option<u64>; 4],
    pub loss: bool,
}
impl StartupMilestonesV2 {
    pub fn query_count(&self) -> u32 {
        self.attempted_mask.count_ones()
    }
    pub fn observed_mask(&self) -> u32 {
        self.samples_ms
            .iter()
            .enumerate()
            .fold(0, |m, (i, v)| m | (u32::from(v.is_some()) << i))
    }
    pub fn backward(&self) -> bool {
        let mut prior = None;
        for value in self.samples_ms.into_iter().flatten() {
            if prior.is_some_and(|p| p > value) {
                return true;
            }
            prior = Some(value);
        }
        false
    }
    pub fn valid(&self) -> bool {
        self.attempted_mask & !15 == 0
            && self.observed_mask() & !self.attempted_mask == 0
            && (self.attempted_mask == 0 || self.connection_id != 0)
            && matches!(self.attempted_mask, 0 | 1 | 3 | 7 | 15)
            && ((self.attempted_mask & 2 != 0) == (self.wayland_client_tag != 0))
    }
    pub fn complete(&self) -> bool {
        self.valid()
            && self.attempted_mask == 15
            && self.observed_mask() == 15
            && !self.loss
            && !self.backward()
    }
}

/// Four original semantic boundaries plus bounded diagnostic candidate and
/// startup samples, all kind2. Diagnostic missing never changes response/ACK.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TimingV3 {
    pub cycle: u32,
    pub scope_digest: Digest256,
    pub input_prefix_digest: Digest256,
    pub seat_digest: Digest256,
    pub frame_digest: Digest256,
    pub flush_digest: Digest256,
    pub samples_ms: [Option<u64>; 4],
    pub loss: u32,
    pub backward_mask: u32,
    pub first_owned_candidate: Option<FirstOwnedCandidateV1>,
    pub startup: Option<StartupMilestonesV2>,
}
impl TimingV3 {
    pub const BYTES: usize = 384;
    const CLOCK_PHYSICAL_COUNTER_MS: u32 = 2;
    pub fn observed_mask(&self) -> u32 {
        self.samples_ms
            .iter()
            .enumerate()
            .fold(0, |mask, (index, value)| {
                mask | (u32::from(value.is_some()) << index)
            })
    }
    pub fn expected_backward_mask(&self) -> u32 {
        let mut previous = None;
        let mut mask = 0;
        for (index, current) in self.samples_ms.iter().enumerate() {
            if let Some(current) = current {
                if previous.is_some_and(|previous| previous > *current) {
                    mask |= 1 << index;
                }
                previous = Some(*current);
            }
        }
        mask
    }
    pub fn valid(&self) -> bool {
        ActionV1::for_cycle(self.cycle).is_some()
            && [
                self.scope_digest,
                self.input_prefix_digest,
                self.seat_digest,
                self.frame_digest,
                self.flush_digest,
            ]
            .iter()
            .all(|value| !value.is_zero())
            && self.backward_mask == self.expected_backward_mask()
            && self.first_owned_candidate.is_none_or(|v| v.valid())
            && self.startup.is_none_or(|v| v.valid())
    }
    pub fn complete(&self) -> bool {
        self.valid() && self.observed_mask() == 15 && self.loss == 0 && self.backward_mask == 0
    }
    /// 1=complete, 2=missing clock, 3=backwards, 4=explicit observation loss.
    pub fn status(&self) -> u32 {
        if self.loss != 0 {
            4
        } else if self.backward_mask != 0 {
            3
        } else if self.observed_mask() != 15 {
            2
        } else {
            1
        }
    }
    pub fn response_ms(&self) -> Option<u64> {
        self.complete()
            .then(|| self.samples_ms[2]?.checked_sub(self.samples_ms[1]?))
            .flatten()
    }
    pub fn candidate_backward(&self) -> bool {
        self.first_owned_candidate
            .and_then(|v| v.clock_ms)
            .is_some_and(|clock| {
                self.samples_ms[1].is_some_and(|key| clock < key)
                    || self.samples_ms[2].is_some_and(|owned| clock > owned)
            })
    }
    pub fn candidate_complete(&self) -> bool {
        self.first_owned_candidate
            .is_some_and(|v| v.clock_ms.is_some())
            && self.samples_ms[1].is_some()
            && self.samples_ms[2].is_some()
            && self.loss == 0
            && !self.candidate_backward()
    }
    pub fn key_to_candidate_ms(&self) -> Option<u64> {
        self.candidate_complete()
            .then(|| {
                self.first_owned_candidate?
                    .clock_ms?
                    .checked_sub(self.samples_ms[1]?)
            })
            .flatten()
    }
    pub fn candidate_to_semantic_ms(&self) -> Option<u64> {
        self.candidate_complete()
            .then(|| self.samples_ms[2]?.checked_sub(self.first_owned_candidate?.clock_ms?))
            .flatten()
    }
    fn diagnostic_flags(&self) -> u32 {
        let mut flags = 0;
        if let Some(candidate) = self.first_owned_candidate {
            flags |= 1;
            flags |= u32::from(candidate.clock_ms.is_some()) << 1;
        }
        flags |= u32::from(self.candidate_backward()) << 2;
        flags |= u32::from(self.loss != 0) << 3;
        if let Some(s) = self.startup {
            flags |= (1 << 8) | (1 << 9); // present, frozen
            flags |= u32::from(s.loss) << 10;
            flags |= u32::from(s.backward()) << 11;
            flags |= s.attempted_mask << 16;
            flags |= s.observed_mask() << 20;
        }
        flags
    }
    pub fn encode(self) -> [u8; Self::BYTES] {
        let mut bytes = header::<{ Self::BYTES }>(b"KITM");
        put16(&mut bytes, 4, 3); // Timing-only version; other headers remain V1.
        put32(&mut bytes, 12, self.cycle);
        for (index, value) in [
            self.scope_digest,
            self.input_prefix_digest,
            self.seat_digest,
            self.frame_digest,
            self.flush_digest,
            plan_digest(),
        ]
        .into_iter()
        .enumerate()
        {
            bytes[16 + index * 32..48 + index * 32].copy_from_slice(&value.0);
        }
        put32(&mut bytes, 208, Self::CLOCK_PHYSICAL_COUNTER_MS);
        put32(&mut bytes, 212, 1); // physical counter converted to integer milliseconds
        put32(&mut bytes, 216, self.observed_mask());
        put32(&mut bytes, 220, self.loss);
        for (index, sample) in self.samples_ms.into_iter().enumerate() {
            put64(&mut bytes, 224 + index * 8, sample.unwrap_or(0));
        }
        put32(&mut bytes, 256, self.status());
        put32(&mut bytes, 260, self.backward_mask);
        if let Some(c) = self.first_owned_candidate {
            bytes[264..296].copy_from_slice(&c.surface_digest.0);
            put64(&mut bytes, 296, c.commit);
            put64(&mut bytes, 304, c.revision);
            put64(&mut bytes, 312, c.clock_ms.unwrap_or(0));
            for (offset, value) in [
                (320, c.pid),
                (324, c.peer_pid),
                (328, c.client_tag),
                (332, c.window_id),
                (336, c.surface_id),
            ] {
                put32(&mut bytes, offset, value);
            }
        }
        put32(&mut bytes, 340, self.diagnostic_flags());
        if let Some(s) = self.startup {
            put32(&mut bytes, 344, s.wayland_client_tag);
            put32(&mut bytes, 348, s.connection_id);
            for (i, value) in s.samples_ms.into_iter().enumerate() {
                put64(&mut bytes, 352 + i * 8, value.unwrap_or(0));
            }
        }
        bytes
    }
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() != Self::BYTES
            || &bytes[..4] != b"KITM"
            || word16(bytes, 4) != 3
            || word16(bytes, 6) as usize != Self::BYTES
            || word32(bytes, 8) != MODE
            || get_digest(bytes, 176) != plan_digest()
            || word32(bytes, 208) != Self::CLOCK_PHYSICAL_COUNTER_MS
            || word32(bytes, 212) != 1
            || word32(bytes, 216) & !15 != 0
        {
            return None;
        }
        let flags = word32(bytes, 340);
        let first_owned_candidate = if flags & 1 != 0 {
            let raw = word64(bytes, 312);
            if flags & 2 == 0 && raw != 0 {
                return None;
            }
            Some(FirstOwnedCandidateV1 {
                surface_digest: get_digest(bytes, 264),
                commit: word64(bytes, 296),
                revision: word64(bytes, 304),
                clock_ms: (flags & 2 != 0).then_some(raw),
                pid: word32(bytes, 320),
                peer_pid: word32(bytes, 324),
                client_tag: word32(bytes, 328),
                window_id: word32(bytes, 332),
                surface_id: word32(bytes, 336),
            })
        } else {
            if bytes[264..340].iter().any(|v| *v != 0) {
                return None;
            }
            None
        };
        let startup = if flags & (1 << 8) != 0 {
            let mask = (flags >> 20) & 15;
            let mut values = [None; 4];
            for (i, slot) in values.iter_mut().enumerate() {
                let raw = word64(bytes, 352 + i * 8);
                if mask & (1 << i) != 0 {
                    *slot = Some(raw);
                } else if raw != 0 {
                    return None;
                }
            }
            Some(StartupMilestonesV2 {
                connection_id: word32(bytes, 348),
                wayland_client_tag: word32(bytes, 344),
                attempted_mask: (flags >> 16) & 15,
                samples_ms: values,
                loss: flags & (1 << 10) != 0,
            })
        } else {
            if bytes[344..384].iter().any(|v| *v != 0) {
                return None;
            }
            None
        };
        let mask = word32(bytes, 216);
        let mut samples_ms = [None; 4];
        for (index, slot) in samples_ms.iter_mut().enumerate() {
            let raw = word64(bytes, 224 + index * 8);
            if mask & (1 << index) != 0 {
                *slot = Some(raw);
            } else if raw != 0 {
                return None;
            }
        }
        let mut value = Self {
            cycle: word32(bytes, 12),
            scope_digest: get_digest(bytes, 16),
            input_prefix_digest: get_digest(bytes, 48),
            seat_digest: get_digest(bytes, 80),
            frame_digest: get_digest(bytes, 112),
            flush_digest: get_digest(bytes, 144),
            samples_ms,
            loss: word32(bytes, 220),
            backward_mask: 0,
            first_owned_candidate,
            startup,
        };
        value.backward_mask = value.expected_backward_mask();
        (value.valid()
            && word32(bytes, 256) == value.status()
            && word32(bytes, 260) == value.backward_mask
            && flags == value.diagnostic_flags())
        .then_some(value)
    }
}

fn header<const N: usize>(magic: &[u8; 4]) -> [u8; N] {
    let mut bytes = [0; N];
    bytes[..4].copy_from_slice(magic);
    bytes[4..6].copy_from_slice(&1u16.to_le_bytes());
    bytes[6..8].copy_from_slice(&(N as u16).to_le_bytes());
    put32(&mut bytes, 8, MODE);
    bytes
}
fn has_header(bytes: &[u8], magic: &[u8; 4], size: usize) -> bool {
    bytes.len() == size
        && bytes[..4] == *magic
        && bytes[4..6] == 1u16.to_le_bytes()
        && bytes[6..8] == (size as u16).to_le_bytes()
        && word32(bytes, 8) == MODE
}
fn put32(bytes: &mut [u8], offset: usize, value: u32) {
    bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}
fn put16(bytes: &mut [u8], offset: usize, value: u16) {
    bytes[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
}
fn word16(bytes: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes(bytes[offset..offset + 2].try_into().unwrap())
}
fn put64(bytes: &mut [u8], offset: usize, value: u64) {
    bytes[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
}
fn word32(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
}
fn word64(bytes: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes(bytes[offset..offset + 8].try_into().unwrap())
}
fn get_digest(bytes: &[u8], offset: usize) -> Digest256 {
    Digest256(bytes[offset..offset + 32].try_into().unwrap())
}
