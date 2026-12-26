//! Bounded Wayland seat wire and actual-write accounting. The owning runtime
//! supplies the authenticated peer/focus, validated native InputEvent, queue
//! counters and actual syscall result. The relay/Outbox owns keymap FD delivery;
//! these focus/native DTOs grant no authority.
//! Contract: Wayland1.23 wl_keyboard/pointer v1..9, little-endian guest wire.
//! Queue insertion is not delivery; only positive writes covering the exact
//! byte interval can return a MacDelivered record. Unknown cannot be replayed.
use libos_common::input_target_window::InputEvent;

pub(crate) const MAX_WIRE: usize = 128;
pub(crate) const MAX_PRESSED: usize = 16;
pub(crate) const MAX_KEYMAP: usize = 65536;
pub(crate) const MAX_WRITE: usize = 65536;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Error {
    Object,
    Version,
    Serial,
    Key,
    Array,
    Fixed,
    Keymap,
    Binding,
    Cause,
    Frontier,
    Fd,
    Order,
    Loss,
    Retired,
    WriteUnknown,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Device {
    Keyboard,
    Pointer,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Resource {
    pub object: u32,
    pub version: u32,
    pub device: Device,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Fixed(i32);
impl Fixed {
    pub fn raw(value: i32) -> Self {
        Self(value)
    }
    pub fn integer(value: i32) -> Result<Self, Error> {
        value.checked_mul(256).map(Self).ok_or(Error::Fixed)
    }
    /// Truncates toward zero, never saturates or wraps a 24.8 coordinate.
    pub fn ratio(numerator: i64, denominator: i64) -> Result<Self, Error> {
        if denominator <= 0 {
            return Err(Error::Fixed);
        }
        let value = numerator.checked_mul(256).ok_or(Error::Fixed)? / denominator;
        i32::try_from(value).map(Self).map_err(|_| Error::Fixed)
    }
    pub fn bits(self) -> i32 {
        self.0
    }
}
#[derive(Clone, Copy, Debug)]
pub(crate) enum Event<'a> {
    Keymap {
        source: &'a [u8],
    },
    KeyboardEnter {
        serial: u32,
        surface: u32,
        pressed: &'a [u32],
    },
    KeyboardLeave {
        serial: u32,
        surface: u32,
    },
    Key {
        serial: u32,
        time_ms: u32,
        evdev: u32,
        pressed: bool,
    },
    Modifiers {
        serial: u32,
        depressed: u32,
        latched: u32,
        locked: u32,
        group: u32,
    },
    Repeat {
        rate: i32,
        delay: i32,
    },
    PointerEnter {
        serial: u32,
        surface: u32,
        x: Fixed,
        y: Fixed,
    },
    PointerLeave {
        serial: u32,
        surface: u32,
    },
    Motion {
        time_ms: u32,
        x: Fixed,
        y: Fixed,
    },
    Button {
        serial: u32,
        time_ms: u32,
        evdev: u32,
        pressed: bool,
    },
    Frame,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Semantic {
    Baseline,
    Key(u16, i32),
    Button(u16, i32),
    Motion,
    MotionFrame,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Packet {
    bytes: [u8; MAX_WIRE],
    len: usize,
    semantic: Semantic,
    surface: Option<u32>,
    keymap_size: Option<u32>,
}
impl Packet {
    pub fn bytes(&self) -> &[u8] {
        &self.bytes[..self.len]
    }
    pub fn keymap_size(&self) -> Option<u32> {
        self.keymap_size
    }
}
pub(crate) fn encode(resource: Resource, event: Event<'_>) -> Result<Packet, Error> {
    if resource.object == 0 {
        return Err(Error::Object);
    }
    if !(1..=9).contains(&resource.version) {
        return Err(Error::Version);
    }
    let mut values = [0u32; 24];
    let mut len = 0usize;
    let mut semantic = Semantic::Baseline;
    let mut surface = None;
    let mut keymap_size = None;
    let (device, opcode, serial) = match event {
        Event::Keymap { source } => {
            if source.len() < 2
                || source.len() > MAX_KEYMAP
                || source.last() != Some(&0)
                || source[..source.len() - 1].contains(&0)
                || core::str::from_utf8(&source[..source.len() - 1]).is_err()
            {
                return Err(Error::Keymap);
            }
            values[..2].copy_from_slice(&[1, source.len() as u32]);
            len = 2;
            keymap_size = Some(source.len() as u32);
            (Device::Keyboard, 0, None)
        }
        Event::KeyboardEnter {
            serial,
            surface: target,
            pressed,
        } => {
            if pressed.len() > MAX_PRESSED
                || pressed.iter().any(|key| *key > 767)
                || pressed
                    .iter()
                    .enumerate()
                    .any(|(i, key)| pressed[..i].contains(key))
            {
                return Err(Error::Array);
            }
            values[..3].copy_from_slice(&[serial, target, pressed.len() as u32 * 4]);
            values[3..3 + pressed.len()].copy_from_slice(pressed);
            len = 3 + pressed.len();
            surface = Some(target);
            (Device::Keyboard, 1, Some(serial))
        }
        Event::KeyboardLeave {
            serial,
            surface: target,
        } => {
            values[..2].copy_from_slice(&[serial, target]);
            len = 2;
            surface = Some(target);
            (Device::Keyboard, 2, Some(serial))
        }
        Event::Key {
            serial,
            time_ms,
            evdev,
            pressed,
        } => {
            if evdev > 767 {
                return Err(Error::Key);
            }
            values[..4].copy_from_slice(&[serial, time_ms, evdev, u32::from(pressed)]);
            len = 4;
            semantic = Semantic::Key(evdev as u16, i32::from(pressed));
            (Device::Keyboard, 3, Some(serial))
        }
        Event::Modifiers {
            serial,
            depressed,
            latched,
            locked,
            group,
        } => {
            values[..5].copy_from_slice(&[serial, depressed, latched, locked, group]);
            len = 5;
            (Device::Keyboard, 4, Some(serial))
        }
        Event::Repeat { rate, delay } => {
            if resource.version < 4 {
                return Err(Error::Version);
            }
            if rate < 0 || delay < 0 {
                return Err(Error::Key);
            }
            values[..2].copy_from_slice(&[rate as u32, delay as u32]);
            len = 2;
            (Device::Keyboard, 5, None)
        }
        Event::PointerEnter {
            serial,
            surface: target,
            x,
            y,
        } => {
            values[..4].copy_from_slice(&[serial, target, x.bits() as u32, y.bits() as u32]);
            len = 4;
            surface = Some(target);
            (Device::Pointer, 0, Some(serial))
        }
        Event::PointerLeave {
            serial,
            surface: target,
        } => {
            values[..2].copy_from_slice(&[serial, target]);
            len = 2;
            surface = Some(target);
            (Device::Pointer, 1, Some(serial))
        }
        Event::Motion { time_ms, x, y } => {
            values[..3].copy_from_slice(&[time_ms, x.bits() as u32, y.bits() as u32]);
            len = 3;
            semantic = Semantic::Motion;
            (Device::Pointer, 2, None)
        }
        Event::Button {
            serial,
            time_ms,
            evdev,
            pressed,
        } => {
            if !(0x110..=0x117).contains(&evdev) {
                return Err(Error::Key);
            }
            values[..4].copy_from_slice(&[serial, time_ms, evdev, u32::from(pressed)]);
            len = 4;
            semantic = Semantic::Button(evdev as u16, i32::from(pressed));
            (Device::Pointer, 3, Some(serial))
        }
        Event::Frame => {
            if resource.version < 5 {
                return Err(Error::Version);
            }
            (Device::Pointer, 5, None)
        }
    };
    if device != resource.device {
        return Err(Error::Object);
    }
    if serial == Some(0) {
        return Err(Error::Serial);
    }
    if surface == Some(0) {
        return Err(Error::Object);
    }
    let len = 8 + len * 4;
    let mut bytes = [0; MAX_WIRE];
    bytes[..4].copy_from_slice(&resource.object.to_le_bytes());
    bytes[4..8].copy_from_slice(&((len as u32) << 16 | opcode).to_le_bytes());
    for (i, word) in values[..(len - 8) / 4].iter().enumerate() {
        bytes[8 + i * 4..12 + i * 4].copy_from_slice(&word.to_le_bytes());
    }
    Ok(Packet {
        bytes,
        len,
        semantic,
        surface,
        keymap_size,
    })
}
/// One SYN_REPORT-derived motion and its frame share one immutable native cause.
pub(crate) fn motion_frame(
    resource: Resource,
    time_ms: u32,
    x: Fixed,
    y: Fixed,
) -> Result<Packet, Error> {
    let mut motion = encode(resource, Event::Motion { time_ms, x, y })?;
    let frame = encode(resource, Event::Frame)?;
    motion.bytes[motion.len..motion.len + frame.len].copy_from_slice(frame.bytes());
    motion.len += frame.len;
    motion.semantic = Semantic::MotionFrame;
    Ok(motion)
}

/// A native SYN_REPORT is the cause even on v1..4, where wl_pointer.frame
/// does not exist. Older versions receive only the motion wire message.
pub(crate) fn motion_report(
    resource: Resource,
    time_ms: u32,
    x: Fixed,
    y: Fixed,
) -> Result<Packet, Error> {
    if resource.version >= 5 {
        return motion_frame(resource, time_ms, x, y);
    }
    let mut packet = encode(resource, Event::Motion { time_ms, x, y })?;
    packet.semantic = Semantic::MotionFrame;
    Ok(packet)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Focus {
    pub peer_pid: u32,
    pub client_id: u64,
    pub window_id: u32,
    pub surface_id: u32,
    pub epoch: u64,
}
impl Focus {
    fn valid(self) -> bool {
        self.peer_pid != 0
            && self.client_id != 0
            && self.window_id != 0
            && self.surface_id != 0
            && self.epoch != 0
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MacCause {
    Baseline,
    Native(InputEvent),
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DeliveryState {
    Queued,
    Partial,
    Delivered,
    Unknown,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct WritePlan {
    pub attempt: u64,
    pub before: u64,
    pub max_bytes: usize,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WriteOutcome {
    Written { bytes: usize, fd_sent: bool },
    WouldBlock,
    Unknown,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct MacDelivered {
    pub focus: Focus,
    pub cause: MacCause,
    pub queue_start: u64,
    pub queue_end: u64,
    pub actual_write_end: u64,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct WriteObserved {
    pub delivered: Option<MacDelivered>,
}
// This validation is ONLY the existing Mac graphics diagnostic9 profile.
// The adapter must first validate Input::matches/actual IRQ and used witnesses.
const MAC_PROGRAM_EVENTS: u32 = 9;
fn validate_mac_cause(cause: MacCause, packet: Packet, sequence_floor: u32) -> Result<(), Error> {
    match cause {
        MacCause::Baseline if packet.semantic == Semantic::Baseline => {}
        MacCause::Native(event) => {
            if event.sequence == 0
                || event.sequence <= sequence_floor
                || event.sequence > MAC_PROGRAM_EVENTS
                || event.slot >= 2
                || event.irq_delivery == 0
                || event.endpoint == 0
            {
                return Err(Error::Cause);
            }
            let valid = match packet.semantic {
                Semantic::Key(code, value) => {
                    event.kind == 1 && event.code == code && event.value == value && event.slot == 0
                }
                Semantic::Button(code, value) => {
                    event.kind == 1 && event.code == code && event.value == value && event.slot == 1
                }
                Semantic::Motion => {
                    event.slot == 1 && event.kind == 3 && matches!(event.code, 0 | 1)
                }
                Semantic::MotionFrame => {
                    event.slot == 1 && event.kind == 0 && event.code == 0 && event.value == 0
                }
                _ => false,
            };
            if !valid {
                return Err(Error::Cause);
            }
        }
        _ => return Err(Error::Cause),
    }
    Ok(())
}

pub(crate) struct MacDelivery {
    focus: Focus,
    cause: MacCause,
    packet: Packet,
    start: u64,
    end: u64,
    frontier: u64,
    pending: Option<WritePlan>,
    attempt: u64,
    state: DeliveryState,
    first_error: Option<Error>,
}
impl MacDelivery {
    /// This tracker is Mac-profile9 only, never the normal runtime input path.
    /// `sequence_floor` and absolute counters are the actual owner's counters,
    /// not a counter authority created here. Baseline has no native-input claim.
    pub fn queued(
        focus: Focus,
        cause: MacCause,
        sequence_floor: u32,
        packet: Packet,
        queue_start: u64,
        actual_frontier: u64,
    ) -> Result<Self, Error> {
        if !focus.valid() || packet.surface.is_some_and(|id| id != focus.surface_id) {
            return Err(Error::Binding);
        }
        let end = queue_start
            .checked_add(packet.len as u64)
            .ok_or(Error::Frontier)?;
        if actual_frontier > queue_start || queue_start - actual_frontier > MAX_WRITE as u64 {
            return Err(Error::Frontier);
        }
        validate_mac_cause(cause, packet, sequence_floor)?;
        if packet.keymap_size.is_some() {
            return Err(Error::Fd);
        }
        Ok(Self {
            focus,
            cause,
            packet,
            start: queue_start,
            end,
            frontier: actual_frontier,
            pending: None,
            attempt: 0,
            state: DeliveryState::Queued,
            first_error: None,
        })
    }
    pub fn state(&self) -> DeliveryState {
        self.state
    }
    pub fn frontier(&self) -> u64 {
        self.frontier
    }
    pub fn packet(&self) -> Packet {
        self.packet
    }
    pub fn queue_range(&self) -> (u64, u64) {
        (self.start, self.end)
    }
    pub fn first_error(&self) -> Option<Error> {
        self.first_error
    }
    fn fail<T>(&mut self, error: Error) -> Result<T, Error> {
        self.first_error.get_or_insert(error);
        self.state = DeliveryState::Unknown;
        Err(error)
    }
    pub fn invalidate(&mut self, error: Error) {
        let _: Result<(), Error> = self.fail(error);
    }
    /// Focus/native packets have no FD. The Outbox caps this physical send
    /// before any following delegated keymap interval.
    pub fn prepare_write(
        &mut self,
        focus: Focus,
        actual_frontier: u64,
        queue_front: &[u8],
    ) -> Result<WritePlan, Error> {
        if matches!(
            self.state,
            DeliveryState::Unknown | DeliveryState::Delivered
        ) || self.pending.is_some()
        {
            return self.fail(Error::Order);
        }
        if focus != self.focus {
            return self.fail(Error::Binding);
        }
        if actual_frontier != self.frontier
            || queue_front.is_empty()
            || queue_front.len() > MAX_WRITE
        {
            return self.fail(Error::Frontier);
        }
        let count = queue_front.len();
        let write_end = match self.frontier.checked_add(count as u64) {
            Some(end) => end,
            None => return self.fail(Error::Frontier),
        };
        let overlap_start = self.start.max(self.frontier);
        let overlap_end = self.end.min(write_end);
        if overlap_start < overlap_end {
            let wire_start = (overlap_start - self.start) as usize;
            let queue_start = (overlap_start - self.frontier) as usize;
            let bytes = (overlap_end - overlap_start) as usize;
            if queue_front[queue_start..queue_start + bytes]
                != self.packet.bytes()[wire_start..wire_start + bytes]
            {
                return self.fail(Error::Frontier);
            }
        }
        self.attempt = match self.attempt.checked_add(1) {
            Some(attempt) => attempt,
            None => return self.fail(Error::Order),
        };
        let plan = WritePlan {
            attempt: self.attempt,
            before: self.frontier,
            max_bytes: count,
        };
        self.pending = Some(plan);
        Ok(plan)
    }
    /// Only the exact positive byte write covering this immutable packet may
    /// be observed. Ancillary FD transfer belongs exclusively to the relay.
    pub fn observe_write(
        &mut self,
        focus: Focus,
        plan: WritePlan,
        outcome: WriteOutcome,
    ) -> Result<WriteObserved, Error> {
        if self.state == DeliveryState::Unknown || self.pending != Some(plan) {
            return self.fail(Error::Order);
        }
        if focus != self.focus {
            return self.fail(Error::Binding);
        }
        match outcome {
            WriteOutcome::WouldBlock => {
                self.pending = None;
                Ok(WriteObserved { delivered: None })
            }
            WriteOutcome::Unknown => self.fail(Error::WriteUnknown),
            WriteOutcome::Written { bytes, fd_sent } => {
                if bytes == 0 || bytes > plan.max_bytes || fd_sent {
                    return self.fail(Error::Fd);
                }
                let after = match plan.before.checked_add(bytes as u64) {
                    Some(after) => after,
                    None => return self.fail(Error::Frontier),
                };
                self.frontier = after;
                self.pending = None;
                if after >= self.end {
                    self.state = DeliveryState::Delivered;
                    Ok(WriteObserved {
                        delivered: Some(MacDelivered {
                            focus: self.focus,
                            cause: self.cause,
                            queue_start: self.start,
                            queue_end: self.end,
                            actual_write_end: after,
                        }),
                    })
                } else {
                    self.state = DeliveryState::Partial;
                    Ok(WriteObserved { delivered: None })
                }
            }
        }
    }
}

/// Self-contained US alphabet/digits/punctuation/modifiers/navigation, using
/// evdev+8 XKB keycodes. GTK receives the evdev wire code unchanged. This source
/// needs real xkbcommon parsing by the adapter/client; it is not a parse verdict.
pub(crate) use libos_common::mac_graphics_keymap::US_KEYMAP;
