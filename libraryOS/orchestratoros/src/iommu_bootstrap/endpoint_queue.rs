//! The INPUT class's modern queue program in libOS: eventq carries input and
//! statusq qualifies DMA. Queue readiness never enables PCI BME.
use super::{endpoint_class::INPUT, endpoint_mmio_view, endpoint_ram};
use abi::capability::CapToken;
use alloc::{boxed::Box, sync::Arc, vec::Vec};
use spin::Mutex;

const BYTES: usize = 4 * 4096;
const MAX_EFFECTS: usize = 512;
const STATUS: u16 = 20;
const SELECT: u16 = 22;
const ENABLE: u16 = 28;
const EVENT_QUEUE: u16 = INPUT.data_queue;
const STATUS_QUEUE: u16 = INPUT.qualification_queue;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum StatusTarget {
    Own,
    Guard(u64),
}
impl StatusTarget {
    fn address(self, own: u64) -> u64 {
        match self {
            Self::Own => own,
            Self::Guard(address) => address,
        }
    }
    fn valid(self) -> bool {
        match self {
            Self::Own => true,
            Self::Guard(address) => {
                address != 0 && address % 4096 == 0 && address.checked_add(8).is_some()
            }
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Device {
    pub ram: endpoint_ram::View,
    pub caps: [CapToken; 4],
    pub mmio: endpoint_mmio_view::View,
    pub status_target: StatusTarget,
}
impl Device {
    fn valid(self) -> bool {
        let d = self.mmio.descriptor;
        let inside = |start: u64, len: u64| {
            start >= d.virtual_start
                && start
                    .checked_add(len)
                    .zip(d.virtual_start.checked_add(d.byte_len))
                    .is_some_and(|(end, limit)| end <= limit)
        };
        self.status_target.valid()
            && self.ram.pages == 4
            && self.ram.mapping_generation != 0
            && self.ram.cpu_base % 4096 == 0
            && self.ram.iova != 0
            && self.ram.iova % 4096 == 0
            && abi::endpoint_mmio::canonical_virtual_range(self.ram.cpu_base, BYTES as u64)
            && self.ram.iova.checked_add(BYTES as u64).is_some()
            && d.canonical()
            && d.permissions == 3
            && self.mmio.common % 8 == 0
            && self.mmio.notify % 2 == 0
            && self.mmio.notify_len >= 2
            && inside(self.mmio.common, 56)
            && inside(self.mmio.notify, u64::from(self.mmio.notify_len))
            && inside(self.mmio.device, 136)
            && inside(self.mmio.isr, 1)
            && self.caps.iter().enumerate().all(|(i, c)| {
                c.res_id != 0
                    && c.res_id >> 28 == 0
                    && c.mac != 0
                    && c.rights == abi::syscall::UnmappedRamModeV1::Shared.rights()
                    && self.caps[..i].iter().all(|old| old.res_id != c.res_id)
            })
    }
}
#[derive(Clone, Copy)]
pub(super) struct Operands {
    pub devices: [Device; 2],
    pub nonce: u64,
    pub backend_incarnation: u64,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Error {
    InvalidScope,
    Replay,
    Unknown,
    Pending,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Phase {
    Preparing,
    Ready,
    Observing,
    Notifying,
    Stopping,
    Stopped,
    Unknown,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Width {
    Byte,
    Word,
    Dword,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Layout {
    pub size: u16,
    pub avail: usize,
    pub used: usize,
    pub events: usize,
    pub end: usize,
}
impl Layout {
    fn new(size: u16) -> Option<Self> {
        if size == 0 || size > 256 || !size.is_power_of_two() {
            return None;
        }
        let n = usize::from(size);
        let avail = 16 * n;
        let used = (avail + 6 + 2 * n + 4095) & !4095;
        let events = (used + 6 + 8 * n + 7) & !7;
        let end = events + 8 * n;
        (end <= BYTES).then_some(Self {
            size,
            avail,
            used,
            events,
            end,
        })
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct StatusLayout {
    pub desc: usize,
    pub avail: usize,
    pub used: usize,
    pub event: usize,
    pub end: usize,
}
impl StatusLayout {
    fn after(event: Layout) -> Option<Self> {
        if Layout::new(event.size) != Some(event) {
            return None;
        }
        let desc = event.end.checked_add(15)? & !15;
        let avail = desc.checked_add(16)?;
        let used = avail.checked_add(8)?.checked_add(3)? & !3;
        let payload = used.checked_add(14)?.checked_add(7)? & !7;
        let end = payload.checked_add(8)?;
        (end <= BYTES).then_some(Self {
            desc,
            avail,
            used,
            event: payload,
            end,
        })
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct StatusReady {
    pub layout: StatusLayout,
    pub notify_offset: u64,
}
/// Actual queue bytes are data. This cannot authorize BME or construct an
/// activation receipt; CPU-write exclusion/device/transport proof is separate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct StatusDmaObservation {
    pub nonce: u64,
    pub backend_incarnation: u64,
    pub endpoint: u32,
    pub endpoint_resource: u32,
    pub endpoint_generation: u64,
    pub mapping_generation: u64,
    pub address_incarnation: u64,
    pub used_before: u16,
    pub used_after: u16,
    pub used_id: u32,
    pub used_length: u32,
    pub raw_digest: abi::proof::Digest256,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum StatusProgress {
    Pending(StatusDmaObservation),
    Complete(StatusDmaObservation),
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Operation {
    Read(Width, u16),
    Write(Width, u16, u32),
    Initialize(Layout),
    CachePage(u8),
    InvalidatePage(u8),
    ReadRam(Width, u16),
    Barrier,
    Notify(u64),
    NotifyStatus(u64),
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Attempt {
    pub device: usize,
    pub operation: Operation,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Snapshot {
    pub phase: Option<Phase>,
    pub pending: Option<Attempt>,
    pub calls: usize,
    pub ready_devices: u8,
    pub stopped_devices: u8,
    pub status_baselines: u8,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Ready {
    pub size: u16,
    pub offered: u64,
    pub driver: u64,
    pub notify_offset: u64,
    pub status: StatusReady,
}
pub(super) trait Io {
    fn invoke(&mut self, device: &Device, operation: Operation, output: &mut u64) -> isize;
    /// Pending retains this exact operation/output; a later poll must resume it
    /// without publishing another effect. Synchronous ports complete at once.
    fn poll(
        &mut self,
        device: &Device,
        operation: Operation,
        output: &mut u64,
    ) -> core::task::Poll<isize> {
        core::task::Poll::Ready(self.invoke(device, operation, output))
    }
}
struct JournalEntry {
    attempt: Attempt,
    status: Option<isize>,
}
struct State {
    phase: Phase,
    pending: Option<usize>,
    journal: Vec<JournalEntry>,
    ready: [Option<Ready>; 2],
    stopped: [bool; 2],
    baseline_reserved: bool,
    baselines: [Option<StatusDmaObservation>; 2],
    status_attempted: [bool; 2],
    status_complete: [bool; 2],
    positive: [Option<(usize, bool)>; 2],
    cursor: usize,
    stop_start: [Option<usize>; 2],
    stopping: Option<usize>,
    driving: bool,
    resumable: bool,
}
struct Owner {
    operands: Operands,
    state: Mutex<State>,
    outputs: Box<[Mutex<u64>]>,
}
pub(super) struct Manager {
    owner: Mutex<Option<Arc<Owner>>>,
}
impl Manager {
    pub(super) const fn new() -> Self {
        Self {
            owner: Mutex::new(None),
        }
    }
    pub(super) fn snapshot(&self) -> Snapshot {
        let held = self.owner.lock();
        let Some(o) = held.as_ref() else {
            return Snapshot {
                phase: None,
                pending: None,
                calls: 0,
                ready_devices: 0,
                stopped_devices: 0,
                status_baselines: 0,
            };
        };
        let s = o.state.lock();
        Snapshot {
            phase: Some(s.phase),
            pending: s.pending.map(|i| s.journal[i].attempt),
            calls: s.journal.len(),
            ready_devices: s.ready.iter().flatten().count() as u8,
            stopped_devices: s.stopped.iter().filter(|b| **b).count() as u8,
            status_baselines: s.baselines.iter().flatten().count() as u8,
        }
    }
    pub(super) fn can_retire(&self) -> bool {
        self.owner
            .lock()
            .as_ref()
            .is_none_or(|o| o.state.lock().phase == Phase::Stopped)
    }
    pub(super) fn prepare_with(
        &self,
        operands: Operands,
        io: &mut impl Io,
    ) -> Result<[Ready; 2], Error> {
        let [a, b] = operands.devices;
        let overlap = |start: u64, len: u64, other: u64, other_len: u64| {
            start < other + other_len && other < start + len
        };
        if operands.nonce == 0
            || operands.backend_incarnation == 0
            || !a.valid()
            || !b.valid()
            || a.mmio.descriptor.endpoint_resource == b.mmio.descriptor.endpoint_resource
            || a.mmio.descriptor.endpoint == b.mmio.descriptor.endpoint
            || a.mmio.descriptor.address_space_incarnation
                != b.mmio.descriptor.address_space_incarnation
            || overlap(a.ram.cpu_base, BYTES as u64, b.ram.cpu_base, BYTES as u64)
            || overlap(
                a.mmio.descriptor.virtual_start,
                a.mmio.descriptor.byte_len,
                b.mmio.descriptor.virtual_start,
                b.mmio.descriptor.byte_len,
            )
            || operands.devices.iter().any(|x| {
                operands.devices.iter().any(|y| {
                    overlap(
                        x.ram.cpu_base,
                        BYTES as u64,
                        y.mmio.descriptor.virtual_start,
                        y.mmio.descriptor.byte_len,
                    )
                })
            })
            || a.caps
                .iter()
                .any(|x| b.caps.iter().any(|y| x.res_id == y.res_id))
        {
            return Err(Error::InvalidScope);
        }
        let owner = {
            let mut held = self.owner.lock();
            if held.is_some() {
                return Err(Error::Replay);
            }
            let mut journal = Vec::new();
            journal
                .try_reserve_exact(MAX_EFFECTS)
                .map_err(|_| Error::InvalidScope)?;
            let mut outputs = Vec::new();
            outputs
                .try_reserve_exact(MAX_EFFECTS)
                .map_err(|_| Error::InvalidScope)?;
            for _ in 0..MAX_EFFECTS {
                outputs.push(Mutex::new(0));
            }
            let o = Arc::new(Owner {
                operands,
                state: Mutex::new(State {
                    phase: Phase::Preparing,
                    pending: None,
                    journal,
                    ready: [None; 2],
                    stopped: [false; 2],
                    baseline_reserved: false,
                    baselines: [None; 2],
                    status_attempted: [false; 2],
                    status_complete: [false; 2],
                    positive: [None; 2],
                    cursor: 0,
                    stop_start: [None; 2],
                    stopping: None,
                    driving: false,
                    resumable: false,
                }),
                outputs: outputs.into_boxed_slice(),
            });
            *held = Some(o.clone());
            o
        };
        owner.prepare(io)
    }
    pub(super) fn continue_prepare_with(&self, io: &mut impl Io) -> Result<[Ready; 2], Error> {
        let owner = self
            .owner
            .lock()
            .as_ref()
            .cloned()
            .ok_or(Error::InvalidScope)?;
        owner.prepare(io)
    }
    pub(super) fn stop_with(&self, io: &mut impl Io) -> Result<(), Error> {
        let owner = self.owner.lock().as_ref().cloned();
        match owner {
            Some(o) => o.stop_all(io),
            None => Ok(()),
        }
    }
    pub(super) fn stop_device_with(&self, device: usize, io: &mut impl Io) -> Result<(), Error> {
        let owner = self
            .owner
            .lock()
            .as_ref()
            .cloned()
            .ok_or(Error::InvalidScope)?;
        owner.stop(device, io)
    }
    pub(super) fn status_target(&self, device: usize) -> Option<StatusTarget> {
        self.owner.lock().as_ref().and_then(|owner| {
            owner
                .operands
                .devices
                .get(device)
                .map(|device| device.status_target)
        })
    }
    pub(super) fn failure_status(&self) -> Option<isize> {
        let owner = self.owner.lock();
        let owner = owner.as_ref()?;
        owner
            .state
            .lock()
            .journal
            .iter()
            .filter_map(|entry| entry.status)
            .find(|status| *status != 0)
    }
    pub(super) fn observe_status_with(
        &self,
        device: usize,
        io: &mut impl Io,
    ) -> Result<StatusProgress, Error> {
        let owner = self
            .owner
            .lock()
            .as_ref()
            .cloned()
            .ok_or(Error::InvalidScope)?;
        owner.observe_status(device, io)
    }
    pub(super) fn capture_status_baselines_with(&self, io: &mut impl Io) -> Result<(), Error> {
        let owner = self
            .owner
            .lock()
            .as_ref()
            .cloned()
            .ok_or(Error::InvalidScope)?;
        {
            let mut s = owner.state.lock();
            if s.phase != Phase::Ready || s.pending.is_some() || s.baseline_reserved {
                return Err(Error::Replay);
            }
            s.baseline_reserved = true;
        }
        for d in 0..2 {
            let StatusProgress::Pending(observed) = self.observe_status_with(d, io)? else {
                return Err(owner.fail());
            };
            let device = owner.operands.devices[d];
            let scope = device.mmio.descriptor;
            if observed.used_before != 0
                || observed.used_after != 0
                || observed.used_id != u32::MAX
                || observed.used_length != u32::MAX
                || observed.nonce != owner.operands.nonce
                || observed.backend_incarnation != owner.operands.backend_incarnation
                || observed.endpoint != scope.endpoint
                || observed.endpoint_resource != scope.endpoint_resource
                || observed.endpoint_generation != scope.endpoint_incarnation
                || observed.mapping_generation != device.ram.mapping_generation
                || observed.address_incarnation != scope.address_space_incarnation
            {
                return Err(owner.fail());
            }
            owner.state.lock().baselines[d] = Some(observed);
        }
        Ok(())
    }
}
impl Manager {
    pub(super) fn notify_status_with(&self, d: usize, io: &mut impl Io) -> Result<(), Error> {
        let owner = self
            .owner
            .lock()
            .as_ref()
            .cloned()
            .ok_or(Error::InvalidScope)?;
        let (off, start) = {
            let mut state = owner.state.lock();
            if d >= 2 || state.stopped[d] || state.baselines.iter().flatten().count() != 2 {
                return Err(Error::Replay);
            }
            if let Some((start, complete)) = state.positive[d] {
                if complete {
                    return Ok(());
                }
                if state.phase != Phase::Notifying {
                    return Err(Error::Replay);
                }
                (
                    state.ready[d].ok_or(Error::Unknown)?.status.notify_offset,
                    start,
                )
            } else {
                if state.phase != Phase::Ready
                    || state.pending.is_some()
                    || state.status_attempted[d]
                {
                    return Err(Error::Replay);
                }
                let start = state.journal.len();
                let off = state.ready[d].ok_or(Error::Unknown)?.status.notify_offset;
                state.status_attempted[d] = true;
                state.positive[d] = Some((start, false));
                state.phase = Phase::Notifying;
                (off, start)
            }
        };
        let _drive = owner.begin_drive(Phase::Notifying, start)?;
        owner.invoke(d, Operation::NotifyStatus(off), io)?;
        let mut state = owner.state.lock();
        state.phase = Phase::Ready;
        state.positive[d] = Some((start, true));
        Ok(())
    }
    pub(super) fn poll_positive_status_with(
        &self,
        d: usize,
        io: &mut impl Io,
    ) -> Result<StatusProgress, Error> {
        if d >= 2 {
            return Err(Error::InvalidScope);
        }
        let owner = self
            .owner
            .lock()
            .as_ref()
            .cloned()
            .ok_or(Error::InvalidScope)?;
        if owner.state.lock().status_complete[d] {
            return Err(Error::Replay);
        }
        self.notify_status_with(d, io)?;
        let data = owner.observe_status(d, io)?;
        if matches!(data, StatusProgress::Complete(_)) {
            owner.state.lock().status_complete[d] = true;
        }
        Ok(data)
    }
}
struct Drive<'a>(&'a Owner);
impl Drop for Drive<'_> {
    fn drop(&mut self) {
        self.0.state.lock().driving = false;
    }
}
impl Owner {
    fn begin_drive(&self, phase: Phase, start: usize) -> Result<Drive<'_>, Error> {
        let mut s = self.state.lock();
        if s.phase != phase || s.driving {
            return Err(Error::Replay);
        }
        s.driving = true;
        s.cursor = start;
        Ok(Drive(self))
    }
    fn fail(&self) -> Error {
        self.state.lock().phase = Phase::Unknown;
        Error::Unknown
    }
    fn invoke(&self, device: usize, operation: Operation, io: &mut impl Io) -> Result<u64, Error> {
        let attempt = Attempt { device, operation };
        let index = {
            let mut s = self.state.lock();
            if !matches!(
                s.phase,
                Phase::Preparing | Phase::Stopping | Phase::Observing | Phase::Notifying
            ) {
                return Err(Error::Replay);
            }
            let index = s.cursor;
            if index < s.journal.len() {
                if s.journal[index].attempt != attempt {
                    s.phase = Phase::Unknown;
                    return Err(Error::Replay);
                }
                if let Some(status) = s.journal[index].status {
                    if status != 0 {
                        return Err(Error::Unknown);
                    }
                    s.cursor += 1;
                    drop(s);
                    return Ok(*self.outputs[index].lock());
                }
                if s.pending != Some(index) || !s.resumable {
                    s.phase = Phase::Unknown;
                    return Err(Error::Replay);
                }
            } else {
                if s.pending.is_some() || index != s.journal.len() || index == MAX_EFFECTS {
                    return Err(Error::Replay);
                }
                s.journal.push(JournalEntry {
                    attempt,
                    status: None,
                });
                s.pending = Some(index);
            }
            s.resumable = false; // reserve before IO, including interruption
            index
        };
        let mut output = self.outputs[index].lock();
        let status = match io.poll(&self.operands.devices[device], operation, &mut output) {
            core::task::Poll::Pending => {
                self.state.lock().resumable = true;
                return Err(Error::Pending);
            }
            core::task::Poll::Ready(status) => status,
        };
        let mut s = self.state.lock();
        s.journal[index].status = Some(status);
        if status != 0 {
            s.phase = Phase::Unknown;
            return Err(Error::Unknown);
        }
        s.pending = None;
        s.cursor += 1;
        Ok(*output)
    }
    fn read(&self, d: usize, w: Width, offset: u16, io: &mut impl Io) -> Result<u64, Error> {
        self.invoke(d, Operation::Read(w, offset), io)
    }
    fn write(
        &self,
        d: usize,
        w: Width,
        offset: u16,
        value: u32,
        io: &mut impl Io,
    ) -> Result<(), Error> {
        self.invoke(d, Operation::Write(w, offset, value), io)
            .map(|_| ())
    }
    fn exact(
        &self,
        d: usize,
        w: Width,
        offset: u16,
        value: u64,
        io: &mut impl Io,
    ) -> Result<(), Error> {
        if self.read(d, w, offset, io)? != value {
            return Err(self.fail());
        }
        Ok(())
    }
    fn reset(&self, d: usize, io: &mut impl Io) -> Result<(), Error> {
        self.write(d, Width::Byte, STATUS, 0, io)?;
        let mut stopped = false;
        for _ in 0..64 {
            if self.read(d, Width::Byte, STATUS, io)? == 0 {
                stopped = true;
                break;
            }
        }
        if !stopped {
            return Err(self.fail());
        }
        self.write(d, Width::Word, SELECT, EVENT_QUEUE.into(), io)?;
        self.exact(d, Width::Word, SELECT, EVENT_QUEUE.into(), io)?;
        self.exact(d, Width::Word, ENABLE, 0, io)?;
        if self.state.lock().phase == Phase::Stopping {
            self.write(d, Width::Word, SELECT, STATUS_QUEUE.into(), io)?;
            self.exact(d, Width::Word, SELECT, STATUS_QUEUE.into(), io)?;
            self.exact(d, Width::Word, ENABLE, 0, io)?;
            self.write(d, Width::Word, SELECT, EVENT_QUEUE.into(), io)?;
            self.exact(d, Width::Word, SELECT, EVENT_QUEUE.into(), io)?;
        }
        Ok(())
    }
    fn address(&self, d: usize, offset: u16, value: u64, io: &mut impl Io) -> Result<(), Error> {
        self.write(d, Width::Dword, offset, value as u32, io)?;
        self.write(d, Width::Dword, offset + 4, (value >> 32) as u32, io)?;
        self.exact(d, Width::Dword, offset, u64::from(value as u32), io)?;
        self.exact(d, Width::Dword, offset + 4, value >> 32, io)
    }
    fn prepare(&self, io: &mut impl Io) -> Result<[Ready; 2], Error> {
        let _drive = self.begin_drive(Phase::Preparing, 0)?;
        for d in 0..2 {
            self.reset(d, io)?;
            for status in [1, 3] {
                self.write(d, Width::Byte, STATUS, status, io)?;
                self.exact(d, Width::Byte, STATUS, u64::from(status), io)?;
            }
            self.write(d, Width::Dword, 0, 0, io)?;
            let low = self.read(d, Width::Dword, 4, io)?;
            self.write(d, Width::Dword, 0, 1, io)?;
            let high = self.read(d, Width::Dword, 4, io)?;
            let offered = low | high << 32;
            if offered & INPUT.features != INPUT.features {
                return Err(self.fail());
            }
            for (selector, value) in [
                (0, INPUT.features as u32),
                (1, (INPUT.features >> 32) as u32),
            ] {
                self.write(d, Width::Dword, 8, selector, io)?;
                self.write(d, Width::Dword, 12, value, io)?;
                self.exact(d, Width::Dword, 12, u64::from(value), io)?;
            }
            self.write(d, Width::Byte, STATUS, 11, io)?;
            self.exact(d, Width::Byte, STATUS, 11, io)?;
            if self.read(d, Width::Word, 18, io)? < 2 {
                return Err(self.fail());
            }
            self.write(d, Width::Word, SELECT, EVENT_QUEUE.into(), io)?;
            self.exact(d, Width::Word, SELECT, EVENT_QUEUE.into(), io)?;
            let max = self.read(d, Width::Word, 24, io)?;
            if max == 0 || max > 32768 || !max.is_power_of_two() {
                return Err(self.fail());
            }
            let layout = Layout::new(max.min(256) as u16).ok_or_else(|| self.fail())?;
            let device = self.operands.devices[d];
            let notify_offset = self
                .read(d, Width::Word, 30, io)?
                .checked_mul(u64::from(device.mmio.notify_multiplier))
                .ok_or_else(|| self.fail())?;
            if notify_offset % 2 != 0
                || notify_offset
                    .checked_add(2)
                    .is_none_or(|end| end > u64::from(device.mmio.notify_len))
            {
                return Err(self.fail());
            }
            self.write(d, Width::Word, 24, u32::from(layout.size), io)?;
            self.exact(d, Width::Word, 24, u64::from(layout.size), io)?;
            self.write(d, Width::Word, 26, 0xffff, io)?;
            self.exact(d, Width::Word, 26, 0xffff, io)?;
            self.invoke(d, Operation::Initialize(layout), io)?;
            for page in 0..4 {
                self.invoke(d, Operation::CachePage(page), io)?;
            }
            self.invoke(d, Operation::Barrier, io)?;
            self.address(d, 32, device.ram.iova, io)?;
            self.address(d, 40, device.ram.iova + layout.avail as u64, io)?;
            self.address(d, 48, device.ram.iova + layout.used as u64, io)?;
            self.invoke(d, Operation::Barrier, io)?;
            self.write(d, Width::Word, ENABLE, 1, io)?;
            self.exact(d, Width::Word, ENABLE, 1, io)?;
            let status_layout = StatusLayout::after(layout).ok_or_else(|| self.fail())?;
            self.write(d, Width::Word, SELECT, STATUS_QUEUE.into(), io)?;
            self.exact(d, Width::Word, SELECT, STATUS_QUEUE.into(), io)?;
            self.exact(d, Width::Word, ENABLE, 0, io)?;
            let status_max = self.read(d, Width::Word, 24, io)?;
            if status_max == 0 || status_max > 32768 || !status_max.is_power_of_two() {
                return Err(self.fail());
            }
            let status_notify = self
                .read(d, Width::Word, 30, io)?
                .checked_mul(u64::from(device.mmio.notify_multiplier))
                .ok_or_else(|| self.fail())?;
            if status_notify % 2 != 0
                || status_notify
                    .checked_add(2)
                    .is_none_or(|n| n > u64::from(device.mmio.notify_len))
            {
                return Err(self.fail());
            }
            self.write(d, Width::Word, 24, 1, io)?;
            self.exact(d, Width::Word, 24, 1, io)?;
            self.write(d, Width::Word, 26, 0xffff, io)?;
            self.exact(d, Width::Word, 26, 0xffff, io)?;
            self.address(d, 32, device.ram.iova + status_layout.desc as u64, io)?;
            self.address(d, 40, device.ram.iova + status_layout.avail as u64, io)?;
            self.address(d, 48, device.ram.iova + status_layout.used as u64, io)?;
            self.invoke(d, Operation::Barrier, io)?;
            self.write(d, Width::Word, ENABLE, 1, io)?;
            self.exact(d, Width::Word, ENABLE, 1, io)?;
            self.write(d, Width::Word, SELECT, EVENT_QUEUE.into(), io)?;
            self.exact(d, Width::Word, SELECT, EVENT_QUEUE.into(), io)?;
            self.exact(d, Width::Word, ENABLE, 1, io)?;
            self.write(d, Width::Byte, STATUS, 15, io)?;
            self.exact(d, Width::Byte, STATUS, 15, io)?;
            self.invoke(d, Operation::Barrier, io)?;
            self.invoke(d, Operation::Notify(notify_offset), io)?;
            self.state.lock().ready[d] = Some(Ready {
                size: layout.size,
                offered,
                driver: INPUT.features,
                notify_offset,
                status: StatusReady {
                    layout: status_layout,
                    notify_offset: status_notify,
                },
            });
        }
        let mut s = self.state.lock();
        s.phase = Phase::Ready;
        Ok([s.ready[0].unwrap(), s.ready[1].unwrap()])
    }
    fn observe_status(&self, d: usize, io: &mut impl Io) -> Result<StatusProgress, Error> {
        let ready = {
            let mut state = self.state.lock();
            if d >= 2 || state.phase != Phase::Ready || state.pending.is_some() {
                return Err(Error::Replay);
            }
            let ready = state.ready[d].ok_or(Error::InvalidScope)?;
            state.phase = Phase::Observing; // before the first cache/read; interrupted cells stay owned
            ready
        };
        let layout = ready.status.layout;
        let read =
            |w, off: usize, io: &mut _| self.invoke(d, Operation::ReadRam(w, off as u16), io);
        self.invoke(d, Operation::InvalidatePage((layout.desc / 4096) as u8), io)?;
        self.invoke(d, Operation::Barrier, io)?;
        let first = read(Width::Word, layout.used + 2, io)?;
        let mut raw = [0u64; 13];
        for (i, (width, off)) in [
            (Width::Dword, layout.desc),
            (Width::Dword, layout.desc + 4),
            (Width::Dword, layout.desc + 8),
            (Width::Word, layout.desc + 12),
            (Width::Word, layout.desc + 14),
            (Width::Word, layout.avail),
            (Width::Word, layout.avail + 2),
            (Width::Word, layout.avail + 4),
            (Width::Word, layout.event),
            (Width::Word, layout.event + 2),
            (Width::Dword, layout.event + 4),
            (Width::Dword, layout.used + 4),
            (Width::Dword, layout.used + 8),
        ]
        .into_iter()
        .enumerate()
        {
            raw[i] = read(width, off, io)?;
        }
        self.invoke(d, Operation::Barrier, io)?;
        let last = read(Width::Word, layout.used + 2, io)?;
        let device = self.operands.devices[d];
        if first > 1
            || last > 1
            || raw[0] | raw[1] << 32
                != device
                    .status_target
                    .address(device.ram.iova + layout.event as u64)
            || raw[2..11] != [8, 0, 0, 1, 1, 0, 0x11, 1, 0]
        {
            return Err(self.fail());
        }
        // Pinned QEMU9.1.2 reports consumed OUT payload length8, not an
        // assumed zero. Do not broaden this to other backend semantics.
        if first == 1 && last == 1 && (raw[11] != 0 || raw[12] != 8) {
            return Err(self.fail());
        }
        use sha2::{Digest, Sha256};
        let mut hash = Sha256::new();
        hash.update(b"kagiroi.input.status-dma.observation.v2\0");
        let descriptor = device.mmio.descriptor;
        for n in [
            self.operands.nonce,
            self.operands.backend_incarnation,
            u64::from(descriptor.endpoint),
            u64::from(descriptor.endpoint_resource),
            descriptor.endpoint_incarnation,
            device.ram.mapping_generation,
            descriptor.address_space_incarnation,
            first,
            last,
        ] {
            hash.update(n.to_le_bytes());
        }
        for n in raw {
            hash.update(n.to_le_bytes());
        }
        let observation = StatusDmaObservation {
            nonce: self.operands.nonce,
            backend_incarnation: self.operands.backend_incarnation,
            endpoint: descriptor.endpoint,
            endpoint_resource: descriptor.endpoint_resource,
            endpoint_generation: descriptor.endpoint_incarnation,
            mapping_generation: device.ram.mapping_generation,
            address_incarnation: descriptor.address_space_incarnation,
            used_before: first as u16,
            used_after: last as u16,
            used_id: raw[11] as u32,
            used_length: raw[12] as u32,
            raw_digest: abi::proof::Digest256::from_bytes(hash.finalize().into()),
        };
        self.state.lock().phase = Phase::Ready;
        if first == 0 || last == 0 || first != last {
            Ok(StatusProgress::Pending(observation))
        } else {
            Ok(StatusProgress::Complete(observation))
        }
    }
    fn stop_all(&self, io: &mut impl Io) -> Result<(), Error> {
        for device in (0..2).rev() {
            self.stop(device, io)?;
        }
        Ok(())
    }
    fn stop(&self, d: usize, io: &mut impl Io) -> Result<(), Error> {
        if d >= 2 {
            return Err(Error::InvalidScope);
        }
        let start = {
            let mut state = self.state.lock();
            if state.stopped[d] {
                return Ok(());
            }
            if state.phase == Phase::Ready && state.pending.is_none() {
                state.stop_start[d] = Some(state.journal.len());
                state.stopping = Some(d);
                state.phase = Phase::Stopping;
            } else if state.phase != Phase::Stopping || state.stopping != Some(d) {
                return Err(Error::Unknown);
            }
            state.stop_start[d].ok_or(Error::Unknown)?
        };
        let _drive = self.begin_drive(Phase::Stopping, start)?;
        self.reset(d, io)?;
        let mut state = self.state.lock();
        state.stopped[d] = true;
        state.stopping = None;
        state.phase = if state.stopped.iter().all(|v| *v) {
            Phase::Stopped
        } else {
            Phase::Ready
        };
        Ok(())
    }
}

fn initialize_ring(
    bytes: &mut [u8],
    iova: u64,
    layout: Layout,
    target: StatusTarget,
) -> Result<(), Error> {
    if bytes.len() != BYTES
        || Layout::new(layout.size) != Some(layout)
        || iova == 0
        || iova % 4096 != 0
        || iova.checked_add(BYTES as u64).is_none()
    {
        return Err(Error::InvalidScope);
    }
    bytes.fill(0);
    for i in 0..usize::from(layout.size) {
        let desc = i * 16;
        bytes[desc..desc + 8]
            .copy_from_slice(&(iova + (layout.events + i * 8) as u64).to_le_bytes());
        bytes[desc + 8..desc + 12].copy_from_slice(&8u32.to_le_bytes());
        bytes[desc + 12..desc + 14].copy_from_slice(&2u16.to_le_bytes());
        let avail = layout.avail + 4 + i * 2;
        bytes[avail..avail + 2].copy_from_slice(&(i as u16).to_le_bytes());
    }
    bytes[layout.avail..layout.avail + 2].copy_from_slice(&1u16.to_le_bytes()); // polling: no interrupt
    bytes[layout.avail + 2..layout.avail + 4].copy_from_slice(&layout.size.to_le_bytes());
    let status = StatusLayout::after(layout).ok_or(Error::InvalidScope)?;
    bytes[status.desc..status.desc + 8]
        .copy_from_slice(&target.address(iova + status.event as u64).to_le_bytes());
    bytes[status.desc + 8..status.desc + 12].copy_from_slice(&8u32.to_le_bytes());
    bytes[status.avail..status.avail + 2].copy_from_slice(&1u16.to_le_bytes());
    bytes[status.avail + 2..status.avail + 4].copy_from_slice(&1u16.to_le_bytes());
    bytes[status.used + 4..status.used + 12].fill(0xff); // unchanged memory cannot resemble a completion
    bytes[status.event..status.event + 2].copy_from_slice(&0x11u16.to_le_bytes());
    bytes[status.event + 2..status.event + 4].copy_from_slice(&1u16.to_le_bytes());
    Ok(())
}

#[cfg(all(target_arch = "aarch64", target_os = "none"))]
pub(super) struct Native;
#[cfg(all(target_arch = "aarch64", target_os = "none"))]
impl Io for Native {
    fn invoke(&mut self, d: &Device, operation: Operation, output: &mut u64) -> isize {
        use core::ptr::{read_volatile, write_volatile};
        unsafe {
            match operation {
                Operation::Read(w, off) => {
                    let p = (d.mmio.common + u64::from(off)) as *const u8;
                    *output = match w {
                        Width::Byte => u64::from(read_volatile(p)),
                        Width::Word => u64::from(read_volatile(p.cast::<u16>())),
                        Width::Dword => u64::from(read_volatile(p.cast::<u32>())),
                    };
                }
                Operation::Write(w, off, value) => {
                    let p = (d.mmio.common + u64::from(off)) as *mut u8;
                    match w {
                        Width::Byte => write_volatile(p, value as u8),
                        Width::Word => write_volatile(p.cast::<u16>(), value as u16),
                        Width::Dword => write_volatile(p.cast::<u32>(), value),
                    };
                }
                Operation::Initialize(layout) => {
                    let bytes = core::slice::from_raw_parts_mut(d.ram.cpu_base as *mut u8, BYTES);
                    if initialize_ring(bytes, d.ram.iova, layout, d.status_target).is_err() {
                        return -abi::errno::EINVAL;
                    }
                }
                Operation::CachePage(page) | Operation::InvalidatePage(page) => {
                    if page >= 4 {
                        return -abi::errno::EINVAL;
                    }
                    let cap = &d.caps[usize::from(page)];
                    return kagiroi_rt::sys::raw_syscall6(kagiroi_rt::sys::Syscall6Args::new(
                        abi::syscall::SYS_EXO_CACHE_MAINT,
                        cap as *const _ as usize,
                        (d.ram.cpu_base + u64::from(page) * 4096) as usize,
                        4096,
                        if matches!(operation, Operation::InvalidatePage(_)) {
                            abi::cache::CACHE_MAINT_INVALIDATE as usize
                        } else {
                            abi::cache::CACHE_MAINT_FLUSH_INVALIDATE as usize
                        },
                        0,
                        0,
                    ));
                }
                Operation::ReadRam(w, off) => {
                    let len = match w {
                        Width::Byte => 1,
                        Width::Word => 2,
                        Width::Dword => 4,
                    };
                    if usize::from(off) + len > BYTES || usize::from(off) % len != 0 {
                        return -abi::errno::EINVAL;
                    }
                    let p = (d.ram.cpu_base + u64::from(off)) as *const u8;
                    *output = match w {
                        Width::Byte => u64::from(read_volatile(p)),
                        Width::Word => u64::from(read_volatile(p.cast::<u16>())),
                        Width::Dword => u64::from(read_volatile(p.cast::<u32>())),
                    };
                }
                Operation::Barrier => core::arch::asm!("dsb osh", options(nostack)),
                Operation::Notify(off) => write_volatile((d.mmio.notify + off) as *mut u16, 0),
                Operation::NotifyStatus(off) => {
                    write_volatile((d.mmio.notify + off) as *mut u16, 1)
                }
            }
        }
        0
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use abi::endpoint_mmio as mmio;
    use alloc::vec;

    fn operands() -> Operands {
        Operands {
            nonce: 17,
            backend_incarnation: 7,
            devices: core::array::from_fn(|i| {
                let cpu = 0x0000_0003_6000_0000 + i as u64 * 0x10000;
                let base = 0x0000_0003_3700_0000 + i as u64 * 0x10000;
                Device {
                    ram: endpoint_ram::View {
                        cpu_base: cpu,
                        iova: 0x100000 + i as u64 * 0x10000,
                        pages: 4,
                        mapping_generation: 30 + i as u64,
                    },
                    caps: core::array::from_fn(|page| CapToken {
                        res_id: 100 + (i * 4 + page) as u32,
                        rights: abi::syscall::UnmappedRamModeV1::Shared.rights(),
                        mac: 91,
                    }),
                    status_target: StatusTarget::Own,
                    mmio: endpoint_mmio_view::View {
                        descriptor: mmio::Descriptor {
                            version: mmio::VERSION,
                            size: 64,
                            flags: mmio::DEVICE_NX_FLAGS,
                            generation: 50 + i as u64,
                            endpoint_resource: 0xf000_0100 + i as u32,
                            endpoint: 24 + i as u32 * 8,
                            virtual_start: base,
                            byte_len: 16384,
                            permissions: 3,
                            page_count: 4,
                            endpoint_incarnation: 10 + i as u64,
                            address_space_incarnation: 8,
                        },
                        common: base,
                        notify: base + 4096,
                        notify_len: 4096,
                        notify_multiplier: 4,
                        isr: base + 8192,
                        device: base + 12288,
                    },
                }
            }),
        }
    }
    #[derive(Clone, Copy)]
    enum Mutation {
        Features(u64),
        Queue(u16),
        Notify(u16),
        RejectFeatures,
        WrongAddress,
        StuckStop,
        EnabledAfterStop,
        RejectDriverOk,
        WrongDriverFeatures,
        Msix,
        NoStatusQueue,
        BadStatusSize,
        BadStatusNotify,
        BadStatusAddress,
        StatusEnabledAfterStop,
    }
    pub(crate) struct Model<'a> {
        pub log: Vec<Attempt>,
        registers: [[u8; 56]; 2],
        queue_registers: [[[u8; 32]; 2]; 2],
        started: [bool; 2],
        buffers: [Vec<u8>; 2],
        fail: Option<usize>,
        panic: Option<usize>,
        mutation: Option<Mutation>,
        observer: Option<&'a Manager>,
    }
    impl Default for Model<'_> {
        fn default() -> Self {
            Self {
                log: Vec::new(),
                registers: [[0; 56]; 2],
                queue_registers: [[[0; 32]; 2]; 2],
                started: [false; 2],
                buffers: [vec![0xab; BYTES], vec![0xab; BYTES]],
                fail: None,
                panic: None,
                mutation: None,
                observer: None,
            }
        }
    }
    impl Model<'_> {
        pub(crate) fn fail_at(index: usize) -> Self {
            Self {
                fail: Some(index),
                ..Self::default()
            }
        }
        pub(crate) fn effect_counts() -> (usize, usize) {
            let manager = Manager::new();
            let mut io = Self::default();
            manager.prepare_with(operands(), &mut io).unwrap();
            let prepared = io.log.len();
            manager.stop_with(&mut io).unwrap();
            (prepared, io.log.len())
        }
        fn write(&mut self, d: usize, w: Width, off: u16, value: u32) {
            let p = usize::from(off);
            let bytes = value.to_le_bytes();
            let n = match w {
                Width::Byte => 1,
                Width::Word => 2,
                Width::Dword => 4,
            };
            if p >= 24 {
                let q = u16::from_le_bytes(self.registers[d][22..24].try_into().unwrap()) as usize;
                self.queue_registers[d][q][p - 24..p - 24 + n].copy_from_slice(&bytes[..n]);
            } else {
                self.registers[d][p..p + n].copy_from_slice(&bytes[..n]);
            }
        }
        fn read(&self, d: usize, w: Width, off: u16) -> u64 {
            let p = usize::from(off);
            let registers = if p >= 24 {
                let q = u16::from_le_bytes(self.registers[d][22..24].try_into().unwrap()) as usize;
                &self.queue_registers[d][q][..]
            } else {
                &self.registers[d][..]
            };
            let p = if p >= 24 { p - 24 } else { p };
            match w {
                Width::Byte => u64::from(registers[p]),
                Width::Word => {
                    u64::from(u16::from_le_bytes(registers[p..p + 2].try_into().unwrap()))
                }
                Width::Dword => {
                    u64::from(u32::from_le_bytes(registers[p..p + 4].try_into().unwrap()))
                }
            }
        }
    }
    impl Io for Model<'_> {
        fn invoke(&mut self, device: &Device, operation: Operation, output: &mut u64) -> isize {
            let d = ((device.mmio.descriptor.endpoint - 24) / 8) as usize;
            if let Some(manager) = self.observer {
                assert_eq!(
                    manager.snapshot().pending,
                    Some(Attempt {
                        device: d,
                        operation
                    })
                );
            }
            self.log.push(Attempt {
                device: d,
                operation,
            });
            *output = 0xfeed;
            match operation {
                Operation::Write(w, off, value) => {
                    if off == STATUS && value == 0 {
                        if self.started[d] && matches!(self.mutation, Some(Mutation::StuckStop)) {
                            self.write(d, Width::Byte, STATUS, 15);
                        } else {
                            self.registers[d] = [0; 56];
                            self.queue_registers[d] = [[0; 32]; 2];
                            self.write(
                                d,
                                Width::Word,
                                18,
                                if matches!(self.mutation, Some(Mutation::NoStatusQueue)) {
                                    1
                                } else {
                                    2
                                },
                            );
                            let q = if let Some(Mutation::Queue(q)) = self.mutation {
                                q
                            } else {
                                256
                            };
                            self.write(d, Width::Word, 24, u32::from(q));
                            let off = if let Some(Mutation::Notify(off)) = self.mutation {
                                off
                            } else {
                                2
                            };
                            self.write(d, Width::Word, 30, u32::from(off));
                            if self.started[d]
                                && matches!(self.mutation, Some(Mutation::EnabledAfterStop))
                            {
                                self.write(d, Width::Word, ENABLE, 1);
                            }
                            self.write(d, Width::Word, SELECT, 1);
                            self.write(
                                d,
                                Width::Word,
                                24,
                                if matches!(self.mutation, Some(Mutation::BadStatusSize)) {
                                    0
                                } else {
                                    64
                                },
                            );
                            self.write(
                                d,
                                Width::Word,
                                30,
                                if matches!(self.mutation, Some(Mutation::BadStatusNotify)) {
                                    2000
                                } else {
                                    3
                                },
                            );
                            if self.started[d]
                                && matches!(self.mutation, Some(Mutation::StatusEnabledAfterStop))
                            {
                                self.write(d, Width::Word, ENABLE, 1);
                            }
                            self.write(d, Width::Word, SELECT, 0);
                        }
                    } else {
                        self.write(d, w, off, value);
                        if off == STATUS
                            && value == 11
                            && matches!(self.mutation, Some(Mutation::RejectFeatures))
                        {
                            self.write(d, Width::Byte, STATUS, 3);
                        }
                        if off == STATUS && value == 15 {
                            self.started[d] = true;
                            if matches!(self.mutation, Some(Mutation::RejectDriverOk)) {
                                self.write(d, Width::Byte, STATUS, 11);
                            }
                        }
                    }
                }
                Operation::Read(w, off) => {
                    *output = if off == 4 {
                        let features = if let Some(Mutation::Features(f)) = self.mutation {
                            f
                        } else {
                            INPUT.features
                        };
                        if self.read(d, Width::Dword, 0) == 0 {
                            features & 0xffff_ffff
                        } else {
                            features >> 32
                        }
                    } else {
                        self.read(d, w, off)
                    };
                    if off == 32 && matches!(self.mutation, Some(Mutation::WrongAddress)) {
                        *output ^= 4096;
                    }
                    if off == 32
                        && self.read(d, Width::Word, SELECT) == 1
                        && matches!(self.mutation, Some(Mutation::BadStatusAddress))
                    {
                        *output ^= 4096;
                    }
                    if off == 12 && matches!(self.mutation, Some(Mutation::WrongDriverFeatures)) {
                        *output ^= 1;
                    }
                    if off == 26 && matches!(self.mutation, Some(Mutation::Msix)) {
                        *output = 0;
                    }
                }
                Operation::Initialize(layout) => {
                    initialize_ring(
                        &mut self.buffers[d],
                        device.ram.iova,
                        layout,
                        device.status_target,
                    )
                    .unwrap();
                }
                Operation::CachePage(page) | Operation::InvalidatePage(page) => {
                    assert!(page < 4);
                }
                Operation::ReadRam(w, off) => {
                    let p = usize::from(off);
                    *output = match w {
                        Width::Byte => u64::from(self.buffers[d][p]),
                        Width::Word => u64::from(u16::from_le_bytes(
                            self.buffers[d][p..p + 2].try_into().unwrap(),
                        )),
                        Width::Dword => u64::from(u32::from_le_bytes(
                            self.buffers[d][p..p + 4].try_into().unwrap(),
                        )),
                    };
                }
                Operation::Barrier => {}
                Operation::Notify(off) => {
                    assert_eq!(self.read(d, Width::Byte, STATUS), 15);
                    assert_eq!(self.read(d, Width::Word, ENABLE), 1);
                    assert!(off + 2 <= u64::from(device.mmio.notify_len));
                }
                Operation::NotifyStatus(off) => {
                    assert_eq!(self.read(d, Width::Byte, STATUS), 15);
                    assert!(off + 2 <= u64::from(device.mmio.notify_len));
                    let event = Layout::new(256).unwrap();
                    let status = StatusLayout::after(event).unwrap();
                    self.buffers[d][status.used + 4..status.used + 8]
                        .copy_from_slice(&0u32.to_le_bytes());
                    self.buffers[d][status.used + 8..status.used + 12]
                        .copy_from_slice(&8u32.to_le_bytes());
                    self.buffers[d][status.used + 2..status.used + 4]
                        .copy_from_slice(&1u16.to_le_bytes());
                }
            }
            let index = self.log.len() - 1;
            if self.panic == Some(index) {
                panic!("interrupted queue effect");
            }
            if self.fail == Some(index) {
                -abi::errno::EIO
            } else {
                0
            }
        }
    }
    #[test]
    fn ring_bytes_cover_only_owned_event_iovas_and_fit_all_supported_sizes() {
        for shift in 0..=8 {
            let size = 1u16 << shift;
            let layout = Layout::new(size).unwrap();
            let iova = 0x1234_5678_0000;
            let mut bytes = vec![0xab; BYTES];
            initialize_ring(&mut bytes, iova, layout, StatusTarget::Own).unwrap();
            assert_eq!(layout.avail, 16 * usize::from(size));
            assert_eq!(layout.used % 4096, 0);
            for i in 0..usize::from(size) {
                let desc = i * 16;
                let address = u64::from_le_bytes(bytes[desc..desc + 8].try_into().unwrap());
                assert_eq!(address, iova + (layout.events + i * 8) as u64);
                assert!(address + 8 <= iova + BYTES as u64);
                assert_eq!(&bytes[desc + 8..desc + 12], &8u32.to_le_bytes());
                assert_eq!(&bytes[desc + 12..desc + 14], &2u16.to_le_bytes());
                assert_eq!(&bytes[desc + 14..desc + 16], &[0, 0]);
                let off = layout.avail + 4 + i * 2;
                assert_eq!(&bytes[off..off + 2], &(i as u16).to_le_bytes());
            }
            assert_eq!(
                &bytes[layout.avail + 2..layout.avail + 4],
                &size.to_le_bytes()
            );
            let status = StatusLayout::after(layout).unwrap();
            assert!(status.desc >= layout.end && status.end <= BYTES);
            assert_eq!(status.desc % 16, 0);
            assert_eq!(status.avail % 2, 0);
            assert_eq!(status.used % 4, 0);
            assert_eq!(status.event % 8, 0);
            assert_eq!(status.desc / 4096, (status.end - 1) / 4096);
            assert!(bytes[layout.used..status.desc].iter().all(|b| *b == 0));
            assert_eq!(
                &bytes[status.desc..status.desc + 8],
                &(iova + status.event as u64).to_le_bytes()
            );
            assert_eq!(
                &bytes[status.desc + 8..status.desc + 16],
                &[8, 0, 0, 0, 0, 0, 0, 0]
            );
            assert_eq!(&bytes[status.used + 4..status.used + 12], &[255; 8]);
            assert_eq!(
                &bytes[status.event..status.event + 8],
                &[17, 0, 1, 0, 0, 0, 0, 0]
            );
        }
        for q in [0, 3, 257, 512] {
            assert!(Layout::new(q).is_none());
        }
        let mut bytes = vec![0xab; BYTES];
        let mut layout = Layout::new(256).unwrap();
        layout.events += 8;
        assert_eq!(
            initialize_ring(&mut bytes, 0x100000, layout, StatusTarget::Own),
            Err(Error::InvalidScope)
        );
        assert!(bytes.iter().all(|b| *b == 0xab));
    }
    struct Delayed<'a> {
        model: Model<'a>,
        pending: Option<Attempt>,
    }
    impl Io for Delayed<'_> {
        fn invoke(&mut self, _: &Device, _: Operation, _: &mut u64) -> isize {
            panic!("pollable port must not invoke the synchronous entry")
        }
        fn poll(
            &mut self,
            device: &Device,
            operation: Operation,
            output: &mut u64,
        ) -> core::task::Poll<isize> {
            let index = usize::from(device.mmio.descriptor.endpoint != 24);
            let attempt = Attempt {
                device: index,
                operation,
            };
            if let Some(old) = self.pending.take() {
                assert_eq!(old, attempt);
                core::task::Poll::Ready(self.model.invoke(device, operation, output))
            } else {
                self.pending = Some(attempt);
                core::task::Poll::Pending
            }
        }
    }
    #[test]
    fn delayed_peer_resumes_exact_recipe_without_repeating_completed_effects() {
        let baseline = Manager::new();
        let mut synchronous = Model::default();
        let expected = baseline.prepare_with(operands(), &mut synchronous).unwrap();
        baseline.stop_with(&mut synchronous).unwrap();
        let manager = Manager::new();
        let mut delayed = Delayed {
            model: Model::default(),
            pending: None,
        };
        assert_eq!(
            manager.prepare_with(operands(), &mut delayed),
            Err(Error::Pending)
        );
        let mut completed = false;
        for _ in 0..MAX_EFFECTS {
            match manager.continue_prepare_with(&mut delayed) {
                Ok(actual) => {
                    assert_eq!(actual, expected);
                    completed = true;
                    break;
                }
                Err(Error::Pending) => {
                    assert!(!manager.can_retire());
                }
                other => panic!("unexpected prepare outcome: {other:?}"),
            }
        }
        assert!(completed);
        assert_eq!(
            manager.continue_prepare_with(&mut delayed),
            Err(Error::Replay)
        );
        completed = false;
        for _ in 0..MAX_EFFECTS {
            match manager.stop_with(&mut delayed) {
                Ok(()) => {
                    completed = true;
                    break;
                }
                Err(Error::Pending) => {
                    assert!(!manager.can_retire());
                }
                other => panic!("unexpected stop outcome: {other:?}"),
            }
        }
        assert!(completed && manager.can_retire());
        assert_eq!(delayed.model.log, synchronous.log);
        assert_eq!(manager.snapshot().calls, synchronous.log.len());
    }
    #[test]
    fn pending_recipe_rejects_changed_step_and_interruption_without_another_effect() {
        let manager = Manager::new();
        let mut delayed = Delayed {
            model: Model::default(),
            pending: None,
        };
        assert_eq!(
            manager.prepare_with(operands(), &mut delayed),
            Err(Error::Pending)
        );
        let owner = manager.owner.lock().as_ref().unwrap().clone();
        owner.state.lock().journal[0].attempt.device = 1;
        assert_eq!(
            manager.continue_prepare_with(&mut delayed),
            Err(Error::Replay)
        );
        assert!(delayed.model.log.is_empty());
        let manager = Manager::new();
        let mut interrupted = Model {
            panic: Some(0),
            ..Model::default()
        };
        let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            manager.prepare_with(operands(), &mut interrupted)
        }));
        assert!(caught.is_err());
        assert_eq!(
            manager.continue_prepare_with(&mut interrupted),
            Err(Error::Replay)
        );
        assert_eq!(interrupted.log.len(), 1);
    }
    #[test]
    fn actual_protocol_orders_ram_cache_addresses_enable_driver_ok_and_notification() {
        let manager = Manager::new();
        let mut io = Model {
            observer: Some(&manager),
            ..Model::default()
        };
        assert!(manager.can_retire());
        let ready = manager.prepare_with(operands(), &mut io).unwrap();
        for d in 0..2 {
            assert_eq!(ready[d].status.notify_offset, 12);
            assert_eq!(io.queue_registers[d][1][0..2], 1u16.to_le_bytes());
            assert_eq!(io.queue_registers[d][1][4..6], 1u16.to_le_bytes());
            assert_eq!(io.read(d, Width::Word, SELECT), 0);
            assert!(
                io.log
                    .iter()
                    .filter(|x| x.device == d)
                    .filter_map(|x| if let Operation::Notify(off) = x.operation {
                        Some(off)
                    } else {
                        None
                    })
                    .all(|off| off == ready[d].notify_offset)
            );
        }
        assert_eq!(manager.snapshot().phase, Some(Phase::Ready));
        assert!(!manager.can_retire());
        for (d, r) in ready.iter().enumerate() {
            assert_eq!(r.size, 256);
            assert_eq!(r.offered & INPUT.features, INPUT.features);
            assert_eq!(r.driver, INPUT.features);
            let ops: Vec<_> = io
                .log
                .iter()
                .filter(|x| x.device == d)
                .map(|x| x.operation)
                .collect();
            let init = ops
                .iter()
                .position(|x| matches!(x, Operation::Initialize(_)))
                .unwrap();
            let first_address = ops
                .iter()
                .position(|x| matches!(x, Operation::Write(_, 32, _)))
                .unwrap();
            let enable = ops
                .iter()
                .position(|x| *x == Operation::Write(Width::Word, ENABLE, 1))
                .unwrap();
            let driver_ok = ops
                .iter()
                .position(|x| *x == Operation::Write(Width::Byte, STATUS, 15))
                .unwrap();
            let notify = ops
                .iter()
                .position(|x| matches!(x, Operation::Notify(_)))
                .unwrap();
            assert!(
                init < first_address
                    && first_address < enable
                    && enable < driver_ok
                    && driver_ok < notify
            );
            assert_eq!(
                &ops[init + 1..init + 5],
                &[
                    Operation::CachePage(0),
                    Operation::CachePage(1),
                    Operation::CachePage(2),
                    Operation::CachePage(3)
                ]
            );
        }
        let before = io.log.len();
        manager.stop_with(&mut io).unwrap();
        assert_eq!(
            io.log[before],
            Attempt {
                device: 1,
                operation: Operation::Write(Width::Byte, STATUS, 0)
            }
        );
        assert_eq!(manager.snapshot().stopped_devices, 2);
        assert!(manager.can_retire());
        let after = io.log.len();
        manager.stop_with(&mut io).unwrap();
        assert_eq!(io.log.len(), after);
        assert_eq!(
            manager.prepare_with(operands(), &mut io),
            Err(Error::Replay)
        );
    }
    fn model_completion(io: &mut Model<'_>, d: usize, layout: StatusLayout) {
        io.buffers[d][layout.used + 4..layout.used + 8].copy_from_slice(&0u32.to_le_bytes());
        io.buffers[d][layout.used + 8..layout.used + 12].copy_from_slice(&8u32.to_le_bytes());
        io.buffers[d][layout.used + 2..layout.used + 4].copy_from_slice(&1u16.to_le_bytes());
    }
    #[test]
    fn data_observer_requires_changed_stable_used_bytes_and_binds_actual_queue_scope() {
        let manager = Manager::new();
        let mut io = Model::default();
        assert!(manager.observe_status_with(0, &mut io).is_err());
        assert!(io.log.is_empty());
        let ready = manager.prepare_with(operands(), &mut io).unwrap();
        let before = io.log.len();
        assert!(matches!(
            manager.observe_status_with(0, &mut io),
            Ok(StatusProgress::Pending(_))
        ));
        assert_eq!(
            io.log[before].operation,
            Operation::InvalidatePage((ready[0].status.layout.desc / 4096) as u8)
        );
        assert!(!io.log[before..].iter().any(|x| matches!(
            x.operation,
            Operation::Write(..)
                | Operation::Notify(_)
                | Operation::Initialize(_)
                | Operation::CachePage(_)
        )));
        model_completion(&mut io, 0, ready[0].status.layout);
        let StatusProgress::Complete(observed) = manager.observe_status_with(0, &mut io).unwrap()
        else {
            panic!("model completion missing")
        };
        assert_eq!(observed.nonce, 17);
        assert_eq!(observed.backend_incarnation, 7);
        assert_eq!(observed.endpoint, 24);
        assert_eq!(observed.endpoint_resource, 0xf0000100);
        assert_eq!(observed.endpoint_generation, 10);
        assert_eq!(observed.mapping_generation, 30);
        assert_eq!(observed.address_incarnation, 8);
        model_completion(&mut io, 1, ready[1].status.layout);
        let StatusProgress::Complete(other) = manager.observe_status_with(1, &mut io).unwrap()
        else {
            panic!("model completion missing")
        };
        assert_ne!(observed.raw_digest, other.raw_digest);
        assert_eq!(other.endpoint, 32);
        manager.stop_with(&mut io).unwrap();
        assert!(manager.observe_status_with(0, &mut io).is_err());
    }
    #[test]
    fn a_publication_race_is_incomplete_and_never_accepts_mixed_used_bytes() {
        struct Race<'a> {
            io: Model<'a>,
            layout: StatusLayout,
            first: bool,
        }
        impl Io for Race<'_> {
            fn invoke(&mut self, d: &Device, op: Operation, out: &mut u64) -> isize {
                let status = self.io.invoke(d, op, out);
                if self.first
                    && op == Operation::ReadRam(Width::Word, (self.layout.used + 2) as u16)
                {
                    self.first = false;
                    model_completion(&mut self.io, 0, self.layout);
                }
                status
            }
        }
        let manager = Manager::new();
        let mut io = Model::default();
        let ready = manager.prepare_with(operands(), &mut io).unwrap();
        let mut race = Race {
            io,
            layout: ready[0].status.layout,
            first: true,
        };
        assert!(matches!(
            manager.observe_status_with(0, &mut race),
            Ok(StatusProgress::Pending(_))
        ));
        assert!(matches!(
            manager.observe_status_with(0, &mut race),
            Ok(StatusProgress::Complete(_))
        ));
    }
    #[test]
    fn corrupt_status_cursor_identity_length_and_request_bytes_hold_every_owner() {
        for case in 0..8 {
            let manager = Manager::new();
            let mut io = Model::default();
            let ready = manager.prepare_with(operands(), &mut io).unwrap();
            let l = ready[0].status.layout;
            model_completion(&mut io, 0, l);
            let at = match case {
                0 => l.used + 2,
                1 => l.used + 4,
                2 => l.used + 8,
                3 => l.desc,
                4 => l.desc + 12,
                5 => l.avail + 2,
                6 => l.event + 2,
                _ => l.event + 4,
            };
            io.buffers[0][at] ^= 2;
            assert_eq!(manager.observe_status_with(0, &mut io), Err(Error::Unknown));
            assert_eq!(manager.snapshot().phase, Some(Phase::Unknown));
            let n = io.log.len();
            assert!(manager.observe_status_with(0, &mut io).is_err());
            assert!(manager.stop_with(&mut io).is_err());
            assert!(!manager.can_retire());
            assert_eq!(io.log.len(), n);
        }
    }
    #[test]
    fn positive_notification_waits_for_peer_without_double_issue_or_completion_replay() {
        struct Peer {
            model: Model<'static>,
            waiting: bool,
        }
        impl Io for Peer {
            fn invoke(&mut self, d: &Device, op: Operation, out: &mut u64) -> isize {
                self.model.invoke(d, op, out)
            }
            fn poll(
                &mut self,
                d: &Device,
                op: Operation,
                out: &mut u64,
            ) -> core::task::Poll<isize> {
                if matches!(op, Operation::NotifyStatus(_)) && !self.waiting {
                    self.waiting = true;
                    return core::task::Poll::Pending;
                }
                core::task::Poll::Ready(self.invoke(d, op, out))
            }
        }
        let manager = Manager::new();
        let mut peer = Peer {
            model: Model::default(),
            waiting: false,
        };
        manager.prepare_with(operands(), &mut peer).unwrap();
        manager.capture_status_baselines_with(&mut peer).unwrap();
        assert_eq!(
            manager.poll_positive_status_with(0, &mut peer),
            Err(Error::Pending)
        );
        assert_eq!(
            peer.model
                .log
                .iter()
                .filter(|item| matches!(item.operation, Operation::NotifyStatus(_)))
                .count(),
            0
        );
        assert!(matches!(
            manager.poll_positive_status_with(0, &mut peer),
            Ok(StatusProgress::Complete(_))
        ));
        let count = peer.model.log.len();
        assert!(manager.poll_positive_status_with(0, &mut peer).is_err());
        assert_eq!(peer.model.log.len(), count);
        assert_eq!(
            peer.model
                .log
                .iter()
                .filter(|item| matches!(item.operation, Operation::NotifyStatus(_)))
                .count(),
            1
        );
    }
    #[test]
    fn uncompleted_device_data_is_polled_without_renotifying_the_queue() {
        struct Deferred(Model<'static>);
        impl Io for Deferred {
            fn invoke(&mut self, d: &Device, op: Operation, out: &mut u64) -> isize {
                let status = self.0.invoke(d, op, out);
                if matches!(op, Operation::NotifyStatus(_)) {
                    let layout = StatusLayout::after(Layout::new(256).unwrap()).unwrap();
                    self.0.buffers[0][layout.used + 2..layout.used + 4]
                        .copy_from_slice(&0u16.to_le_bytes());
                    self.0.buffers[0][layout.used + 4..layout.used + 12].fill(0xff);
                }
                status
            }
        }
        let manager = Manager::new();
        let mut io = Deferred(Model::default());
        let ready = manager.prepare_with(operands(), &mut io).unwrap();
        manager.capture_status_baselines_with(&mut io).unwrap();
        assert!(matches!(
            manager.poll_positive_status_with(0, &mut io),
            Ok(StatusProgress::Pending(_))
        ));
        model_completion(&mut io.0, 0, ready[0].status.layout);
        assert!(matches!(
            manager.poll_positive_status_with(0, &mut io),
            Ok(StatusProgress::Complete(_))
        ));
        assert_eq!(
            io.0.log
                .iter()
                .filter(|item| matches!(item.operation, Operation::NotifyStatus(_)))
                .count(),
            1
        );
    }
    #[test]
    fn positive_notification_and_every_read_failure_hold_pending_without_replay() {
        use std::panic::{AssertUnwindSafe, catch_unwind};
        let baseline = Manager::new();
        let mut port = Model::default();
        baseline.prepare_with(operands(), &mut port).unwrap();
        baseline.capture_status_baselines_with(&mut port).unwrap();
        let before = port.log.len();
        baseline.poll_positive_status_with(0, &mut port).unwrap();
        let end = port.log.len();
        assert!(matches!(
            port.log[before].operation,
            Operation::NotifyStatus(_)
        ));
        for interrupted in [false, true] {
            for at in before..end {
                let manager = Manager::new();
                let mut io = Model::default();
                manager.prepare_with(operands(), &mut io).unwrap();
                manager.capture_status_baselines_with(&mut io).unwrap();
                if interrupted {
                    io.panic = Some(at);
                } else {
                    io.fail = Some(at);
                }
                let result = catch_unwind(AssertUnwindSafe(|| {
                    manager.poll_positive_status_with(0, &mut io)
                }));
                if interrupted {
                    assert!(result.is_err());
                } else {
                    assert_eq!(result.unwrap(), Err(Error::Unknown));
                }
                assert_eq!(manager.snapshot().pending, Some(port.log[at]));
                let calls = io.log.len();
                assert!(manager.poll_positive_status_with(0, &mut io).is_err());
                assert!(manager.stop_with(&mut io).is_err());
                assert_eq!(io.log.len(), calls);
                assert!(!manager.can_retire());
            }
        }
    }
    #[test]
    fn every_observer_error_or_unwind_retains_the_pending_read_and_exact_output_cell() {
        use std::panic::{AssertUnwindSafe, catch_unwind};
        let baseline = Manager::new();
        let mut port = Model::default();
        baseline.prepare_with(operands(), &mut port).unwrap();
        let before = port.log.len();
        baseline.observe_status_with(0, &mut port).unwrap();
        let end = port.log.len();
        for interrupted in [false, true] {
            for at in before..end {
                let manager = Manager::new();
                let mut io = Model::default();
                manager.prepare_with(operands(), &mut io).unwrap();
                if interrupted {
                    io.panic = Some(at);
                } else {
                    io.fail = Some(at);
                }
                let result =
                    catch_unwind(AssertUnwindSafe(|| manager.observe_status_with(0, &mut io)));
                if interrupted {
                    assert!(result.is_err());
                } else {
                    assert_eq!(result.unwrap(), Err(Error::Unknown));
                }
                assert_eq!(manager.snapshot().pending, Some(port.log[at]));
                let owner = manager.owner.lock().as_ref().unwrap().clone();
                if !interrupted {
                    assert_eq!(
                        owner.state.lock().journal[at].status,
                        Some(-abi::errno::EIO)
                    );
                }
                assert!(!manager.can_retire());
                assert!(manager.observe_status_with(0, &mut io).is_err());
                assert!(manager.stop_with(&mut io).is_err());
                assert_eq!(io.log.len(), at + 1);
            }
        }
    }
    #[test]
    fn reset_requires_status_queue_disabled_as_well_as_event_queue() {
        let manager = Manager::new();
        let mut io = Model::default();
        manager.prepare_with(operands(), &mut io).unwrap();
        io.mutation = Some(Mutation::StatusEnabledAfterStop);
        assert_eq!(manager.stop_with(&mut io), Err(Error::Unknown));
        assert!(!manager.can_retire());
        assert!(
            io.log
                .iter()
                .any(|x| x.operation == Operation::Read(Width::Word, ENABLE))
        );
    }
    #[test]
    fn real_baseline_caller_is_one_use_and_rejects_preexisting_or_partial_completion() {
        let manager = Manager::new();
        let mut io = Model::default();
        manager.prepare_with(operands(), &mut io).unwrap();
        manager.capture_status_baselines_with(&mut io).unwrap();
        assert_eq!(manager.snapshot().status_baselines, 2);
        let owner = manager.owner.lock().as_ref().unwrap().clone();
        let s = owner.state.lock();
        assert_ne!(
            s.baselines[0].unwrap().raw_digest,
            s.baselines[1].unwrap().raw_digest
        );
        drop(s);
        let before = io.log.len();
        assert_eq!(
            manager.capture_status_baselines_with(&mut io),
            Err(Error::Replay)
        );
        assert_eq!(io.log.len(), before);
        manager.stop_with(&mut io).unwrap();
        for completed in [true, false] {
            let manager = Manager::new();
            let mut io = Model::default();
            let ready = manager.prepare_with(operands(), &mut io).unwrap();
            let l = ready[0].status.layout;
            if completed {
                model_completion(&mut io, 0, l);
            } else {
                io.buffers[0][l.used + 4..l.used + 12].fill(0);
            }
            assert_eq!(
                manager.capture_status_baselines_with(&mut io),
                Err(Error::Unknown)
            );
            assert_eq!(manager.snapshot().status_baselines, 0);
            assert!(!manager.can_retire());
            let n = io.log.len();
            assert!(manager.capture_status_baselines_with(&mut io).is_err());
            assert!(manager.stop_with(&mut io).is_err());
            assert_eq!(io.log.len(), n);
        }
    }
    #[test]
    fn every_effect_error_retains_output_and_forbids_replay_and_following_cleanup() {
        let manager = Manager::new();
        let mut baseline = Model::default();
        manager.prepare_with(operands(), &mut baseline).unwrap();
        let prepared_calls = baseline.log.len();
        manager.stop_with(&mut baseline).unwrap();
        for failed in 0..baseline.log.len() {
            let manager = Manager::new();
            let mut io = Model::fail_at(failed);
            let result = manager.prepare_with(operands(), &mut io);
            if failed < prepared_calls {
                assert_eq!(result, Err(Error::Unknown));
            } else {
                result.unwrap();
                assert_eq!(manager.stop_with(&mut io), Err(Error::Unknown));
            }
            let snapshot = manager.snapshot();
            assert_eq!(snapshot.phase, Some(Phase::Unknown));
            assert_eq!(snapshot.pending, Some(baseline.log[failed]));
            assert_eq!(snapshot.calls, failed + 1);
            let o = manager.owner.lock().as_ref().unwrap().clone();
            assert_eq!(
                o.state.lock().journal[failed].status,
                Some(-abi::errno::EIO)
            );
            assert!(
                *o.outputs[failed].lock() != 0
                    || matches!(baseline.log[failed].operation, Operation::Read(_, _))
            );
            assert!(!manager.can_retire());
            assert!(manager.stop_with(&mut io).is_err());
            assert!(manager.prepare_with(operands(), &mut io).is_err());
            assert_eq!(io.log.len(), failed + 1);
        }
    }
    #[test]
    fn every_interrupted_effect_keeps_original_cell_and_cannot_be_reissued() {
        use std::panic::{AssertUnwindSafe, catch_unwind};
        let manager = Manager::new();
        let mut baseline = Model::default();
        manager.prepare_with(operands(), &mut baseline).unwrap();
        manager.stop_with(&mut baseline).unwrap();
        for failed in 0..baseline.log.len() {
            let manager = Manager::new();
            let mut io = Model {
                panic: Some(failed),
                ..Model::default()
            };
            assert!(
                catch_unwind(AssertUnwindSafe(|| {
                    manager.prepare_with(operands(), &mut io).unwrap();
                    manager.stop_with(&mut io).unwrap();
                }))
                .is_err()
            );
            assert_eq!(manager.snapshot().pending, Some(baseline.log[failed]));
            assert!(!manager.can_retire());
            assert!(manager.prepare_with(operands(), &mut io).is_err());
            assert!(manager.stop_with(&mut io).is_err());
            assert_eq!(io.log.len(), failed + 1);
        }
    }
    #[test]
    fn missing_features_bad_queues_offsets_and_readbacks_stop_initialization() {
        for mutation in [
            Mutation::Features(1 << 32),
            Mutation::Features(1 << 33),
            Mutation::Queue(0),
            Mutation::Queue(3),
            Mutation::Notify(2000),
            Mutation::RejectFeatures,
            Mutation::WrongAddress,
            Mutation::RejectDriverOk,
            Mutation::WrongDriverFeatures,
            Mutation::Msix,
            Mutation::NoStatusQueue,
            Mutation::BadStatusSize,
            Mutation::BadStatusNotify,
            Mutation::BadStatusAddress,
        ] {
            let manager = Manager::new();
            let mut io = Model {
                mutation: Some(mutation),
                ..Model::default()
            };
            assert_eq!(
                manager.prepare_with(operands(), &mut io),
                Err(Error::Unknown)
            );
            assert_eq!(manager.snapshot().phase, Some(Phase::Unknown));
            assert!(
                !io.log
                    .iter()
                    .any(|x| matches!(x.operation, Operation::Notify(_)))
            );
            let before = io.log.len();
            assert!(manager.stop_with(&mut io).is_err());
            assert_eq!(io.log.len(), before);
        }
    }
    #[test]
    fn incomplete_device_stop_never_allows_retirement_or_restart() {
        for mutation in [Mutation::StuckStop, Mutation::EnabledAfterStop] {
            let manager = Manager::new();
            let mut io = Model {
                mutation: Some(mutation),
                ..Model::default()
            };
            manager.prepare_with(operands(), &mut io).unwrap();
            let before = io.log.len();
            assert_eq!(manager.stop_with(&mut io), Err(Error::Unknown));
            assert!(!manager.can_retire());
            assert_eq!(manager.snapshot().stopped_devices, 0);
            let after = io.log.len();
            assert!(after - before <= 68);
            assert!(manager.stop_with(&mut io).is_err());
            assert_eq!(io.log.len(), after);
        }
    }
    #[test]
    fn invalid_or_aliased_operands_are_effect_free_and_no_attempt_needs_no_stop() {
        for case in 0..9 {
            let mut o = operands();
            match case {
                0 => o.nonce = 0,
                1 => o.devices[1].ram.cpu_base = o.devices[0].ram.cpu_base,
                2 => o.devices[1].caps[0] = o.devices[0].caps[0],
                3 => o.devices[0].ram.iova = u64::MAX - 4095,
                4 => o.devices[0].mmio.descriptor.permissions = 1,
                5 => o.devices[0].mmio.common = o.devices[0].mmio.descriptor.virtual_start + 16384,
                6 => o.devices[0].caps[0].mac = 0,
                7 => o.devices[1].mmio.descriptor.address_space_incarnation += 1,
                _ => o.devices[0].ram.mapping_generation = 0,
            }
            let manager = Manager::new();
            let mut io = Model::default();
            assert_eq!(manager.prepare_with(o, &mut io), Err(Error::InvalidScope));
            manager.stop_with(&mut io).unwrap();
            assert!(io.log.is_empty());
            assert!(manager.can_retire());
        }
    }
}
