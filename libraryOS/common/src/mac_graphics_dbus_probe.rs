//! Bounded server-side DBus diagnostics. Framed bytes and successful writes
//! are observations; this does not prove a GTK task/private-context wake.
const RECORDS: usize = 8;
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Event {
    pub sequence: u64,
    /// 1=parsed call, 2=queued method return, 3=queued error, 4=actual write.
    pub kind: u32,
    pub client_id: u32,
    pub peer_pid: u32,
    pub serial: u32,
    pub reply_serial: u32,
    pub method: u32,
    pub signature: u32,
    pub body_bytes: u32,
    pub queued_before: u64,
    pub pending_after: u64,
    pub written: u64,
    pub body_digest: [u8; 32],
    pub route_digest: [u8; 32],
    pub wire_digest: [u8; 32],
    pub header_flags: Option<u8>,
}
impl Event {
    pub const BYTES: usize = 168;
    pub fn valid(&self) -> bool {
        self.sequence != 0
            && self.client_id != 0
            && abi::proc::is_dynamic_pid_v1(self.peer_pid)
            && self.wire_digest != [0; 32]
            && method_label(self.method).is_some()
            && signature_label(self.signature).is_some()
            && match self.kind {
                1 => {
                    self.serial != 0
                        && self.reply_serial == 0
                        && self.written == 0
                        && self.header_flags.is_some()
                }
                2 | 3 => {
                    self.serial != 0
                        && self.reply_serial != 0
                        && self.written == 0
                        && self.pending_after > self.queued_before
                        && self.header_flags.is_some()
                }
                4 => {
                    self.serial == 0
                        && self.reply_serial == 0
                        && self.method == 0
                        && self.header_flags.is_none()
                        && self.written > 0
                        && self.queued_before.checked_sub(self.written) == Some(self.pending_after)
                }
                _ => false,
            }
    }
    fn encode(self) -> [u8; Self::BYTES] {
        let mut b = [0; Self::BYTES];
        b[..8].copy_from_slice(&self.sequence.to_le_bytes());
        for (i, v) in [
            self.kind,
            self.client_id,
            self.peer_pid,
            self.serial,
            self.reply_serial,
            self.method,
            self.signature,
            self.body_bytes,
        ]
        .into_iter()
        .enumerate()
        {
            b[8 + i * 4..12 + i * 4].copy_from_slice(&v.to_le_bytes());
        }
        for (i, v) in [self.queued_before, self.pending_after, self.written]
            .into_iter()
            .enumerate()
        {
            b[40 + i * 8..48 + i * 8].copy_from_slice(&v.to_le_bytes());
        }
        for (i, v) in [self.body_digest, self.route_digest, self.wire_digest]
            .into_iter()
            .enumerate()
        {
            b[64 + i * 32..96 + i * 32].copy_from_slice(&v);
        }
        if let Some(flags) = self.header_flags {
            b[160..162].copy_from_slice(&(0x100u16 | u16::from(flags)).to_le_bytes());
        }
        b
    }
    fn decode(b: &[u8]) -> Option<Self> {
        if b.len() != Self::BYTES || b[162..168] != [0; 6] {
            return None;
        }
        let w = |i: usize| u32::from_le_bytes(b[8 + i * 4..12 + i * 4].try_into().unwrap());
        let q = |i: usize| u64::from_le_bytes(b[40 + i * 8..48 + i * 8].try_into().unwrap());
        let d = |i: usize| <[u8; 32]>::try_from(&b[64 + i * 32..96 + i * 32]).unwrap();
        let v = Self {
            sequence: u64::from_le_bytes(b[..8].try_into().ok()?),
            kind: w(0),
            client_id: w(1),
            peer_pid: w(2),
            serial: w(3),
            reply_serial: w(4),
            method: w(5),
            signature: w(6),
            body_bytes: w(7),
            queued_before: q(0),
            pending_after: q(1),
            written: q(2),
            body_digest: d(0),
            route_digest: d(1),
            wire_digest: d(2),
            header_flags: match u16::from_le_bytes(b[160..162].try_into().ok()?) {
                0 => None,
                value if value & 0xff00 == 0x100 => Some(value as u8),
                _ => return None,
            },
        };
        v.valid().then_some(v)
    }
}
pub fn method_code(interface: &str, member: &str) -> u32 {
    match (interface, member) {
        ("org.freedesktop.DBus", "Hello") => 1,
        ("org.freedesktop.DBus", "GetId") => 2,
        ("org.freedesktop.DBus", "ListNames") => 3,
        ("org.freedesktop.DBus", "NameHasOwner") => 4,
        ("org.freedesktop.DBus", "GetNameOwner") => 5,
        ("org.freedesktop.DBus", "RequestName") => 6,
        ("org.freedesktop.DBus", "ReleaseName") => 7,
        ("org.freedesktop.DBus", "AddMatch") => 8,
        ("org.freedesktop.DBus", "RemoveMatch") => 9,
        ("org.freedesktop.DBus", "StartServiceByName") => 10,
        ("org.freedesktop.DBus.Properties", "GetAll") => 20,
        ("org.freedesktop.DBus.Properties", "Get") => 21,
        ("org.freedesktop.DBus.Properties", "Set") => 22,
        ("org.freedesktop.DBus.Introspectable", "Introspect") => 30,
        ("org.freedesktop.DBus.Peer", "Ping") => 31,
        ("org.freedesktop.DBus.Peer", "GetMachineId") => 32,
        _ => 255,
    }
}
pub fn method_label(code: u32) -> Option<&'static str> {
    Some(match code {
        0 => "not_call",
        1 => "Hello",
        2 => "GetId",
        3 => "ListNames",
        4 => "NameHasOwner",
        5 => "GetNameOwner",
        6 => "RequestName",
        7 => "ReleaseName",
        8 => "AddMatch",
        9 => "RemoveMatch",
        10 => "StartServiceByName",
        20 => "Properties.GetAll",
        21 => "Properties.Get",
        22 => "Properties.Set",
        30 => "Introspect",
        31 => "Ping",
        32 => "GetMachineId",
        255 => "other_exact_route_digest",
        _ => return None,
    })
}
pub fn signature_code(signature: &str) -> u32 {
    match signature {
        "" => 0,
        "s" => 1,
        "u" => 2,
        "b" => 3,
        "a{sv}" => 4,
        "as" => 5,
        "su" => 6,
        _ => 255,
    }
}
pub fn signature_label(code: u32) -> Option<&'static str> {
    Some(match code {
        0 => "",
        1 => "s",
        2 => "u",
        3 => "b",
        4 => "a{sv}",
        5 => "as",
        6 => "su",
        255 => "other_digest_bound",
        _ => return None,
    })
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub pid: u32,
    pub count: u32,
    pub request_seq: u64,
    pub request_trace: u64,
    pub total: u64,
    pub dropped: u64,
    pub first: u64,
    pub last: u64,
    pub events: [Event; RECORDS],
}
impl Snapshot {
    pub const BYTES: usize = 64 + RECORDS * Event::BYTES;
    pub fn valid(&self) -> bool {
        abi::proc::is_dynamic_pid_v1(self.pid)
            && self.request_seq != 0
            && self.request_trace != 0
            && self.request_trace & !abi::spawn::SPAWN_TRACE_ID_VALUE_MASK == 0
            && self.count > 0
            && self.count as usize <= RECORDS
            && self.total == self.last
            && self.dropped.checked_add(u64::from(self.count)) == Some(self.total)
            && self.first == self.dropped + 1
            && self.events[..self.count as usize]
                .iter()
                .enumerate()
                .all(|(i, v)| {
                    v.valid() && v.peer_pid == self.pid && v.sequence == self.first + i as u64
                })
            && self.events[self.count as usize..]
                .iter()
                .all(|v| *v == Event::default())
    }
    pub fn encode(self) -> [u8; Self::BYTES] {
        let mut b = [0; Self::BYTES];
        b[..2].copy_from_slice(&1u16.to_le_bytes());
        b[2..4].copy_from_slice(&(Self::BYTES as u16).to_le_bytes());
        b[8..12].copy_from_slice(&self.pid.to_le_bytes());
        b[12..16].copy_from_slice(&self.count.to_le_bytes());
        for (i, v) in [
            self.request_seq,
            self.request_trace,
            self.total,
            self.dropped,
            self.first,
            self.last,
        ]
        .into_iter()
        .enumerate()
        {
            b[16 + i * 8..24 + i * 8].copy_from_slice(&v.to_le_bytes());
        }
        for (i, v) in self.events.into_iter().enumerate() {
            b[64 + i * Event::BYTES..64 + (i + 1) * Event::BYTES].copy_from_slice(&v.encode());
        }
        b
    }
    pub fn decode(b: &[u8]) -> Option<Self> {
        if b.len() != Self::BYTES
            || b[..2] != 1u16.to_le_bytes()
            || b[2..4] != (Self::BYTES as u16).to_le_bytes()
            || b[4..8] != [0; 4]
        {
            return None;
        }
        let count = u32::from_le_bytes(b[12..16].try_into().ok()?);
        if count as usize > RECORDS {
            return None;
        }
        let q = |i: usize| u64::from_le_bytes(b[16 + i * 8..24 + i * 8].try_into().unwrap());
        let mut events = [Event::default(); RECORDS];
        for (i, event) in events.iter_mut().enumerate() {
            let bytes = &b[64 + i * Event::BYTES..64 + (i + 1) * Event::BYTES];
            if i < count as usize {
                *event = Event::decode(bytes)?;
            } else if bytes != [0; Event::BYTES] {
                return None;
            }
        }
        let v = Self {
            pid: u32::from_le_bytes(b[8..12].try_into().ok()?),
            count,
            request_seq: q(0),
            request_trace: q(1),
            total: q(2),
            dropped: q(3),
            first: q(4),
            last: q(5),
            events,
        };
        v.valid().then_some(v)
    }
}
pub struct Recorder {
    state: Option<Snapshot>,
    invalid: bool,
}
impl Recorder {
    pub const fn new() -> Self {
        Self {
            state: None,
            invalid: false,
        }
    }
    pub fn begin(&mut self, pid: u32, request_seq: u64, request_trace: u64) {
        if self.state.is_some()
            || !abi::proc::is_dynamic_pid_v1(pid)
            || request_seq == 0
            || request_trace == 0
            || request_trace & !abi::spawn::SPAWN_TRACE_ID_VALUE_MASK != 0
        {
            self.invalid = true;
            return;
        }
        self.state = Some(Snapshot {
            pid,
            count: 0,
            request_seq,
            request_trace,
            total: 0,
            dropped: 0,
            first: 0,
            last: 0,
            events: [Event::default(); RECORDS],
        });
    }
    pub fn record(&mut self, mut event: Event) {
        if self.invalid {
            return;
        }
        let Some(state) = &mut self.state else {
            return;
        };
        if event.peer_pid != state.pid {
            return;
        }
        let Some(sequence) = state.total.checked_add(1) else {
            self.invalid = true;
            return;
        };
        event.sequence = sequence;
        if !event.valid() {
            self.invalid = true;
            return;
        }
        if state.count as usize == RECORDS {
            state.events.copy_within(1..RECORDS, 0);
            state.dropped += 1;
        } else {
            state.count += 1;
        }
        state.events[state.count as usize - 1] = event;
        state.total = sequence;
        state.last = sequence;
        state.first = state.dropped + 1;
    }
    pub fn snapshot(&self) -> Option<Snapshot> {
        if self.invalid {
            None
        } else {
            self.state.filter(Snapshot::valid)
        }
    }
}
