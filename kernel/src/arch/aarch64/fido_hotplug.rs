//! Snapshot ring of physical attach/remove transitions. Contains no report bytes.
use abi::fido_hid::FidoDeviceInfo;

#[derive(Clone, Copy, Debug)]
pub(crate) struct Event {
    pub seq: u64,
    pub added: bool,
    pub generation: u64,
    pub port: u8,
    pub interface: u8,
    pub vendor: u16,
    pub product: u16,
}
const CAP: usize = 16;
pub(super) struct History {
    seq: u64,
    events: [Option<Event>; CAP],
}
impl History {
    pub(super) const fn new() -> Self {
        Self {
            seq: 0,
            events: [None; CAP],
        }
    }
    pub(super) fn update(&mut self, added: bool, d: FidoDeviceInfo) {
        let Some(seq) = self.seq.checked_add(1) else {
            return;
        };
        self.seq = seq;
        self.events[seq as usize % CAP] = Some(Event {
            seq,
            added,
            generation: d.generation,
            port: d.port,
            interface: d.interface,
            vendor: d.vendor,
            product: d.product,
        });
    }
    pub(super) fn cursor(&self) -> u64 {
        self.seq
    }
    pub(super) fn next(&self, after: u64) -> Result<Option<Event>, u64> {
        if after >= self.seq {
            return Ok(None);
        }
        let earliest = self.seq.saturating_sub(CAP as u64);
        if after < earliest {
            return Err(earliest);
        }
        Ok(self.events[(after + 1) as usize % CAP])
    }
}
