//! One Root-owned virtio-blk GET_ID through the exact DiagnosticsOS MMIO lease:
//! the STORAGE row's positive window. Queue bytes are prepared before CPU write
//! exclusion; after the actual ARM only the device writes RAM. Observations and
//! these data fields confer no authority, and a completed window alone does not
//! make the block device activatable (`EndpointController::storage_block`).
pub(super) use super::graphics_probe::{Operation, Width};
use super::{
    endpoint_class::{NETWORK, STORAGE},
    endpoint_mmio_view, endpoint_ram,
};
use abi::{capability::CapToken, iommu_activation as a, iommu_control as c};
use alloc::{boxed::Box, sync::Arc, vec::Vec};
use libos_common::virtio::gpu_probe::GpuQueueMemoryLayoutV1 as Layout;
use spin::Mutex;

const PAGES: usize = 4;
const BYTES: usize = PAGES * 4096;
const MAX_CALLS: usize = 512;
const QUEUE_SIZE: u16 = 8;
// The STORAGE row: requestq, and the driver features as the two words the
// common configuration selects.
const FEATURES_HIGH: u32 = (STORAGE.features >> 32) as u32;
/// virtio-blk request header: type, reserved, sector.
#[cfg(all(target_arch = "aarch64", target_os = "none"))]
const HEADER_BYTES: u32 = 16;
#[cfg(all(target_arch = "aarch64", target_os = "none"))]
const VIRTIO_BLK_T_GET_ID: u32 = 8;
/// The device writes at most this many identification bytes.
const ID_BYTES: usize = 20;
/// The status byte sits after the identification buffer.
#[cfg(all(target_arch = "aarch64", target_os = "none"))]
const STATUS_OFFSET: u64 = 32;
/// Written before ARM; only a device write can replace it.
const STATUS_UNWRITTEN: u8 = 0xff;
const VIRTIO_BLK_S_OK: u8 = 0;
// used ring head (flags, idx, id, len) | id bytes | status | avail idx | used idx
const RAW_BYTES: usize = 12 + ID_BYTES + 1 + 2 + 2;
#[derive(Clone, Copy)]
pub(super) struct Scope {
    pub nonce: u64,
    pub incarnation: u64,
    pub endpoint: c::Reply,
    pub ram: endpoint_ram::View,
    pub caps: [CapToken; PAGES],
    pub mmio: endpoint_mmio_view::View,
}
impl Scope {
    fn network(&self) -> bool {
        NETWORK.matches(self.endpoint.vendor_id, self.endpoint.device_id)
    }
    pub(super) fn queue(&self) -> u32 {
        if self.network() {
            NETWORK.qualification_queue.into()
        } else {
            STORAGE.qualification_queue.into()
        }
    }
    fn features_low(&self) -> u32 {
        if self.network() {
            NETWORK.features as u32
        } else {
            STORAGE.features as u32
        }
    }
    fn valid(&self) -> bool {
        let descriptor = self.mmio.descriptor;
        let inside = |start: u64, len: u64| {
            start >= descriptor.virtual_start
                && start
                    .checked_add(len)
                    .zip(descriptor.virtual_start.checked_add(descriptor.byte_len))
                    .is_some_and(|(end, limit)| end <= limit)
        };
        self.nonce != 0
            && self.incarnation != 0
            && self.endpoint.canonical()
            && self.endpoint.kind == c::KIND_ENDPOINT
            && (STORAGE.matches(self.endpoint.vendor_id, self.endpoint.device_id) || self.network())
            && self.endpoint.backend_incarnation == self.incarnation
            && c::dma_binding_selector_v2_canonical(self.endpoint.capability)
            && descriptor.canonical()
            && descriptor.permissions == 3
            && descriptor.endpoint_resource == self.endpoint.capability.res_id
            && descriptor.endpoint == self.endpoint.endpoint
            && descriptor.endpoint_incarnation == self.endpoint.endpoint_generation
            && self.mmio.common % 8 == 0
            && inside(self.mmio.common, 56)
            && self.mmio.notify % 2 == 0
            && self.mmio.notify_len >= 2
            && inside(self.mmio.notify, u64::from(self.mmio.notify_len))
            && inside(self.mmio.isr, 1)
            && inside(self.mmio.device, 8)
            && self.ram.pages == PAGES as u32
            && self.ram.mapping_generation != 0
            && self.ram.iova != 0
            && self.ram.iova % 4096 == 0
            && self.ram.iova.checked_add(BYTES as u64).is_some()
            && self.ram.cpu_base % 4096 == 0
            && abi::endpoint_mmio::canonical_virtual_range(self.ram.cpu_base, BYTES as u64)
            && self.caps.iter().enumerate().all(|(i, cap)| {
                cap.res_id != 0
                    && cap.res_id >> 28 == 0
                    && cap.mac != 0
                    && cap.rights == abi::syscall::UnmappedRamModeV1::Shared.rights()
                    && self.caps[..i].iter().all(|old| old.res_id != cap.res_id)
            })
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Phase {
    Preparing,
    Ready,
    Notifying,
    Observing,
    Complete,
    Stopping,
    Stopped,
    Unknown,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Error {
    InvalidScope,
    Replay,
    Pending,
    Unknown,
}
#[derive(Clone, Copy)]
pub(super) struct Output {
    pub value: u64,
    pub raw: [u8; RAW_BYTES],
}
impl Default for Output {
    fn default() -> Self {
        Self {
            value: 0,
            raw: [0; RAW_BYTES],
        }
    }
}
pub(super) trait Io {
    fn poll(
        &mut self,
        scope: &Scope,
        operation: Operation,
        output: &mut Output,
    ) -> core::task::Poll<isize>;
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Completion {
    pub nonce: u64,
    pub backend_incarnation: u64,
    pub endpoint: u32,
    pub endpoint_resource: u32,
    pub endpoint_generation: u64,
    pub mapping_generation: u64,
    pub address_incarnation: u64,
    pub used_length: u32,
    pub raw_digest: abi::proof::Digest256,
}
struct Attempt {
    operation: Operation,
    status: Option<isize>,
    suspended: bool,
}
struct State {
    phase: Phase,
    step: usize,
    generation: Option<u8>,
    notify: Option<u64>,
    calls: Vec<Attempt>,
    pending: Option<usize>,
    armed: Option<a::DeviceObservation>,
    completion: Option<Completion>,
}
struct Owner {
    scope: Scope,
    state: Mutex<State>,
    outputs: Box<[Mutex<Output>]>,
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
    pub(super) fn can_retire(&self) -> bool {
        self.owner
            .lock()
            .as_ref()
            .is_none_or(|owner| owner.state.lock().phase == Phase::Stopped)
    }
    pub(super) fn phase(&self) -> Option<Phase> {
        self.owner
            .lock()
            .as_ref()
            .map(|owner| owner.state.lock().phase)
    }
    pub(super) fn completion(&self) -> Option<Completion> {
        self.owner
            .lock()
            .as_ref()
            .and_then(|owner| owner.state.lock().completion)
    }
    pub(super) fn prepare_with(&self, scope: Scope, io: &mut impl Io) -> Result<(), Error> {
        if !scope.valid() || layout().is_none() {
            return Err(Error::InvalidScope);
        }
        let owner = {
            let mut held = self.owner.lock();
            if held.is_some() {
                return Err(Error::Replay);
            }
            let mut calls = Vec::new();
            calls
                .try_reserve_exact(MAX_CALLS)
                .map_err(|_| Error::InvalidScope)?;
            let mut outputs = Vec::new();
            outputs
                .try_reserve_exact(MAX_CALLS)
                .map_err(|_| Error::InvalidScope)?;
            for _ in 0..MAX_CALLS {
                outputs.push(Mutex::new(Output::default()));
            }
            let owner = Arc::new(Owner {
                scope,
                outputs: outputs.into_boxed_slice(),
                state: Mutex::new(State {
                    phase: Phase::Preparing,
                    step: 0,
                    generation: None,
                    notify: None,
                    calls,
                    pending: None,
                    armed: None,
                    completion: None,
                }),
            });
            *held = Some(owner.clone());
            owner
        };
        owner.prepare(io)
    }
    pub(super) fn continue_prepare_with(&self, io: &mut impl Io) -> Result<(), Error> {
        let owner = {
            self.owner
                .lock()
                .as_ref()
                .cloned()
                .ok_or(Error::InvalidScope)?
        };
        owner.prepare(io)
    }
    pub(super) fn poll_with(
        &self,
        armed: a::DeviceObservation,
        io: &mut impl Io,
    ) -> Result<Option<Completion>, Error> {
        let owner = {
            self.owner
                .lock()
                .as_ref()
                .cloned()
                .ok_or(Error::InvalidScope)?
        };
        owner.observe(armed, io)
    }
    pub(super) fn stop_with(&self, io: &mut impl Io) -> Result<(), Error> {
        let owner = self.owner.lock().as_ref().cloned();
        match owner {
            None => Ok(()),
            Some(owner) => owner.stop(io),
        }
    }
}
fn layout() -> Option<Layout> {
    Layout::for_split(QUEUE_SIZE, 4096, 1024, BYTES as u64)
}
impl Owner {
    fn fail(&self) -> Error {
        self.state.lock().phase = Phase::Unknown;
        Error::Unknown
    }
    /// One effect, journaled before it is issued. A suspended lease call (a
    /// receiver refusal before any effect) resumes as the same attempt; the
    /// lease owner's budget, not this probe, decides when a refusal ends.
    fn call(&self, operation: Operation, io: &mut impl Io) -> Result<Output, Error> {
        let index = {
            let mut state = self.state.lock();
            if state.phase == Phase::Unknown {
                return Err(Error::Unknown);
            }
            if let Some(index) = state.pending {
                if state.calls[index].operation != operation || !state.calls[index].suspended {
                    drop(state);
                    return Err(self.fail());
                }
                state.calls[index].suspended = false;
                index
            } else {
                if state.calls.len() == MAX_CALLS {
                    drop(state);
                    return Err(self.fail());
                }
                let index = state.calls.len();
                state.calls.push(Attempt {
                    operation,
                    status: None,
                    suspended: false,
                });
                state.pending = Some(index);
                index
            }
        };
        let mut output = self.outputs[index].lock();
        let status = match io.poll(&self.scope, operation, &mut output) {
            core::task::Poll::Pending => {
                self.state.lock().calls[index].suspended = true;
                return Err(Error::Pending);
            }
            core::task::Poll::Ready(status) => status,
        };
        let mut state = self.state.lock();
        state.calls[index].status = Some(status);
        if status != 0 {
            state.phase = Phase::Unknown;
            return Err(Error::Unknown);
        }
        state.pending = None;
        Ok(*output)
    }
    fn require(&self, value: u64, expected: u64) -> Result<(), Error> {
        if value == expected {
            Ok(())
        } else {
            Err(self.fail())
        }
    }
    fn addresses(&self) -> [u64; 3] {
        let layout = layout().unwrap();
        [
            self.scope.ram.iova,
            self.scope.ram.iova + layout.avail,
            self.scope.ram.iova + layout.used,
        ]
    }
    fn prepare(&self, io: &mut impl Io) -> Result<(), Error> {
        loop {
            let step = {
                let state = self.state.lock();
                if state.phase != Phase::Preparing {
                    return Err(Error::Replay);
                }
                state.step
            };
            use Operation::*;
            use Width::*;
            let operation = match step {
                0 => Write(Byte, 20, 0),
                1 => Read(Byte, 20),
                2 => Read(Byte, 21),
                3 => Write(Byte, 20, 1),
                4 => Read(Byte, 20),
                5 => Write(Byte, 20, 3),
                6 => Read(Byte, 20),
                7 => Write(Dword, 0, 1),
                8 => Read(Dword, 4),
                9 => Write(Dword, 8, 0),
                10 => Write(Dword, 12, self.scope.features_low()),
                11 => Read(Dword, 12),
                12 => Write(Dword, 8, 1),
                13 => Write(Dword, 12, FEATURES_HIGH),
                14 => Read(Dword, 12),
                15 => Write(Byte, 20, 11),
                16 => Read(Byte, 20),
                17 => Read(Word, 18),
                18 => Write(Word, 22, self.scope.queue()),
                19 => Read(Word, 22),
                20 => Read(Word, 28),
                21 => Read(Word, 24),
                22 => Write(Word, 24, u32::from(QUEUE_SIZE)),
                23 => Read(Word, 24),
                24 => Write(Word, 26, 0xffff),
                25 => Read(Word, 26),
                26 => Read(Word, 30),
                27 => Initialize,
                28..=31 => Cache((step - 28) as u8, false),
                32..=37 => {
                    let n = step - 32;
                    let address = self.addresses()[n / 2];
                    Write(Dword, 32 + n as u16 * 4, (address >> (32 * (n % 2))) as u32)
                }
                38..=43 => Read(Dword, 32 + (step - 38) as u16 * 4),
                44 => Write(Word, 28, 1),
                45 => Read(Word, 28),
                46 => Read(Byte, 21),
                47 => Write(Byte, 20, 15),
                48 => Read(Byte, 20),
                49 => Read(Byte, 21),
                50 => Barrier,
                51 => {
                    self.state.lock().phase = Phase::Ready;
                    return Ok(());
                }
                _ => return Err(self.fail()),
            };
            let output = self.call(operation, io)?;
            match step {
                1 | 20 => self.require(output.value, 0)?,
                11 => self.require(output.value, u64::from(self.scope.features_low()))?,
                19 => self.require(output.value, u64::from(self.scope.queue()))?,
                2 => {
                    let generation = u8::try_from(output.value).map_err(|_| self.fail())?;
                    self.state.lock().generation = Some(generation);
                }
                4 => self.require(output.value, 1)?,
                6 => self.require(output.value, 3)?,
                14 => self.require(output.value, u64::from(FEATURES_HIGH))?,
                8 if output.value & u64::from(FEATURES_HIGH) != u64::from(FEATURES_HIGH)
                    || output.value > u64::from(u32::MAX) =>
                {
                    return Err(self.fail());
                }
                16 => self.require(output.value, 11)?,
                // virtio-blk has at least requestq.
                17 if output.value <= u64::from(self.scope.queue())
                    || output.value > u64::from(u16::MAX) =>
                {
                    return Err(self.fail());
                }
                21 if output.value < u64::from(QUEUE_SIZE)
                    || output.value > u64::from(u16::MAX) =>
                {
                    return Err(self.fail());
                }
                23 => self.require(output.value, u64::from(QUEUE_SIZE))?,
                25 => self.require(output.value, 0xffff)?,
                26 => {
                    let offset = output
                        .value
                        .checked_mul(u64::from(self.scope.mmio.notify_multiplier))
                        .filter(|offset| {
                            offset % 2 == 0
                                && offset
                                    .checked_add(2)
                                    .is_some_and(|end| end <= u64::from(self.scope.mmio.notify_len))
                        })
                        .ok_or_else(|| self.fail())?;
                    self.state.lock().notify = Some(offset);
                }
                38..=43 => {
                    let n = step - 38;
                    self.require(
                        output.value,
                        u64::from((self.addresses()[n / 2] >> (32 * (n % 2))) as u32),
                    )?;
                }
                45 => self.require(output.value, 1)?,
                46 | 49 => {
                    let generation = self.state.lock().generation.ok_or(Error::Unknown)?;
                    self.require(output.value, u64::from(generation))?;
                }
                48 => self.require(output.value, 15)?,
                _ => {}
            }
            self.state.lock().step += 1;
        }
    }
    fn matches_armed(&self, armed: a::DeviceObservation) -> bool {
        a::DeviceObservation::decode(&armed.encode()) == Some(armed)
            && armed.phase == a::DEVICE_ARMED
            && armed.nonce == self.scope.nonce
            && armed.backend_incarnation == self.scope.incarnation
            && armed.endpoint == self.scope.endpoint.endpoint
            && armed.endpoint_resource == self.scope.endpoint.capability.res_id
            && armed.endpoint_generation == self.scope.endpoint.endpoint_generation
            && armed.mapping_generation == self.scope.ram.mapping_generation
            && armed.target_pid == libos_common::spawn_policy::DIAGNOSTICSOS_PID
            && armed.target_address_incarnation
                == self.scope.mmio.descriptor.address_space_incarnation
            && armed.frame_count == PAGES as u32 + 1
            && armed.guard_resource != 0
    }
    fn observe(
        &self,
        armed: a::DeviceObservation,
        io: &mut impl Io,
    ) -> Result<Option<Completion>, Error> {
        if !self.matches_armed(armed) {
            return Err(self.fail());
        }
        {
            let mut state = self.state.lock();
            if state.phase == Phase::Ready {
                state.armed = Some(armed);
                state.phase = Phase::Notifying;
                state.step = 0;
            }
            if state.armed != Some(armed)
                || !matches!(state.phase, Phase::Notifying | Phase::Observing)
            {
                return Err(Error::Replay);
            }
        }
        if self.state.lock().phase == Phase::Notifying {
            let notify = self.state.lock().notify.ok_or(Error::Unknown)?;
            self.call(Operation::Notify(notify), io)?;
            let mut state = self.state.lock();
            state.phase = Phase::Observing;
            state.step = 0;
        }
        loop {
            let step = self.state.lock().step;
            if step < PAGES {
                self.call(Operation::Cache(step as u8, true), io)?;
                self.state.lock().step += 1;
            } else {
                break;
            }
        }
        let output = self.call(Operation::Observe, io)?;
        self.state.lock().step = 0;
        let raw = output.raw;
        let used = u16::from_le_bytes(raw[2..4].try_into().unwrap());
        let avail = u16::from_le_bytes(raw[33..35].try_into().unwrap());
        let used_after = u16::from_le_bytes(raw[35..37].try_into().unwrap());
        if avail != 1 || used > 1 || used_after > 1 || used_after < used {
            return Err(self.fail());
        }
        if used_after != used || used == 0 {
            return Ok(None);
        }
        let id = u32::from_le_bytes(raw[4..8].try_into().unwrap());
        let length = u32::from_le_bytes(raw[8..12].try_into().unwrap());
        let status = raw[12 + ID_BYTES];
        // The device wrote the status byte, and at most the identification
        // buffer plus that byte.
        let valid_length = if self.scope.network() {
            length == 1
        } else {
            (1..=ID_BYTES as u32 + 1).contains(&length)
        };
        if id != 0 || !valid_length || status != VIRTIO_BLK_S_OK {
            return Err(self.fail());
        }
        use sha2::{Digest, Sha256};
        let mut digest = Sha256::new();
        if self.scope.network() {
            digest.update(b"kagiroi.network.activation.rx-filter.v1\0");
        } else {
            digest.update(b"kagiroi.storage.activation.get-id.v1\0");
        }
        digest.update(armed.encode());
        digest.update(self.scope.ram.iova.to_le_bytes());
        digest.update(raw);
        let completion = Completion {
            nonce: armed.nonce,
            backend_incarnation: armed.backend_incarnation,
            endpoint: armed.endpoint,
            endpoint_resource: armed.endpoint_resource,
            endpoint_generation: armed.endpoint_generation,
            mapping_generation: armed.mapping_generation,
            address_incarnation: armed.target_address_incarnation,
            used_length: length,
            raw_digest: abi::proof::Digest256::from_bytes(digest.finalize().into()),
        };
        let mut state = self.state.lock();
        state.completion = Some(completion);
        state.phase = Phase::Complete;
        Ok(Some(completion))
    }
    fn stop(&self, io: &mut impl Io) -> Result<(), Error> {
        {
            let mut state = self.state.lock();
            if state.phase == Phase::Stopped {
                return Ok(());
            }
            if matches!(state.phase, Phase::Ready | Phase::Complete) {
                state.phase = Phase::Stopping;
                state.step = 0;
            }
            if state.phase != Phase::Stopping {
                return Err(Error::Unknown);
            }
        }
        loop {
            use Operation::*;
            use Width::*;
            let step = self.state.lock().step;
            let operation = match step {
                0 => Write(Byte, 20, 0),
                1 => Read(Byte, 20),
                2 => Write(Word, 22, self.scope.queue()),
                3 => Read(Word, 28),
                4 => {
                    self.state.lock().phase = Phase::Stopped;
                    return Ok(());
                }
                _ => return Err(self.fail()),
            };
            let output = self.call(operation, io)?;
            if matches!(step, 1 | 3) {
                self.require(output.value, 0)?;
            }
            self.state.lock().step += 1;
        }
    }
}

#[cfg(all(target_arch = "aarch64", target_os = "none"))]
pub(super) fn native_memory(scope: &Scope, operation: Operation, output: &mut Output) -> isize {
    if !scope.valid() {
        return -abi::errno::EINVAL;
    }
    unsafe {
        let base = scope.ram.cpu_base as *mut u8;
        let layout = layout().unwrap();
        match operation {
            Operation::Initialize => {
                for n in 0..BYTES {
                    core::ptr::write_volatile(base.add(n), 0);
                }
                let write = |offset: u64, bytes: &[u8]| {
                    for (n, byte) in bytes.iter().enumerate() {
                        core::ptr::write_volatile(base.add(offset as usize + n), *byte);
                    }
                };
                // Three descriptors: header (device-readable), identification
                // buffer and status byte (device-writable).
                let status = layout.response + STATUS_OFFSET;
                write(0, &(scope.ram.iova + layout.request).to_le_bytes());
                if scope.network() {
                    // VIRTIO_NET_CTRL_RX_PROMISC, off: two readable header
                    // bytes and one parameter, followed by the one-byte ACK.
                    write(8, &3u32.to_le_bytes());
                    write(12, &1u16.to_le_bytes());
                    write(14, &1u16.to_le_bytes());
                    write(16, &(scope.ram.iova + status).to_le_bytes());
                    write(24, &1u32.to_le_bytes());
                    write(28, &2u16.to_le_bytes());
                    write(layout.request, &[0, 0, 0]);
                } else {
                    write(8, &HEADER_BYTES.to_le_bytes());
                    write(12, &1u16.to_le_bytes());
                    write(14, &1u16.to_le_bytes());
                    write(16, &(scope.ram.iova + layout.response).to_le_bytes());
                    write(24, &(ID_BYTES as u32).to_le_bytes());
                    write(28, &3u16.to_le_bytes());
                    write(30, &2u16.to_le_bytes());
                    write(32, &(scope.ram.iova + status).to_le_bytes());
                    write(40, &1u32.to_le_bytes());
                    write(44, &2u16.to_le_bytes());
                    write(layout.request, &VIRTIO_BLK_T_GET_ID.to_le_bytes());
                }
                write(status, &[STATUS_UNWRITTEN]);
                write(layout.avail + 4, &0u16.to_le_bytes());
                core::arch::asm!("dsb osh", options(nostack));
                write(layout.avail + 2, &1u16.to_le_bytes());
                core::arch::asm!("dsb osh", options(nostack));
            }
            Operation::Cache(page, invalidate) => {
                if usize::from(page) >= PAGES {
                    return -abi::errno::EINVAL;
                }
                let cap = &scope.caps[usize::from(page)];
                return kagiroi_rt::sys::raw_syscall6(kagiroi_rt::sys::Syscall6Args::new(
                    abi::syscall::SYS_EXO_CACHE_MAINT,
                    cap as *const _ as usize,
                    scope.ram.cpu_base as usize + usize::from(page) * 4096,
                    4096,
                    if invalidate {
                        abi::cache::CACHE_MAINT_INVALIDATE as usize
                    } else {
                        abi::cache::CACHE_MAINT_FLUSH_INVALIDATE as usize
                    },
                    0,
                    0,
                ));
            }
            Operation::Observe => {
                core::arch::asm!("dsb osh", options(nostack));
                for n in 0..12 {
                    output.raw[n] = core::ptr::read_volatile(base.add(layout.used as usize + n));
                }
                for n in 0..ID_BYTES {
                    output.raw[12 + n] =
                        core::ptr::read_volatile(base.add(layout.response as usize + n));
                }
                output.raw[12 + ID_BYTES] =
                    core::ptr::read_volatile(base.add((layout.response + STATUS_OFFSET) as usize));
                for n in 0..2 {
                    output.raw[33 + n] =
                        core::ptr::read_volatile(base.add(layout.avail as usize + 2 + n));
                }
                for n in 0..2 {
                    output.raw[35 + n] =
                        core::ptr::read_volatile(base.add(layout.used as usize + 2 + n));
                }
                core::arch::asm!("dsb osh", options(nostack));
            }
            Operation::Barrier => core::arch::asm!("dsb osh", options(nostack)),
            _ => return -abi::errno::EPERM,
        }
    }
    0
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use core::task::Poll;
    pub(crate) fn scope() -> Scope {
        let cap = |resource| CapToken {
            res_id: resource,
            rights: c::RIGHTS,
            mac: 19,
        };
        let base = 0x0000000335030000;
        Scope {
            nonce: 17,
            incarnation: 7,
            endpoint: c::Reply {
                kind: c::KIND_ENDPOINT,
                capability: cap(0xf0000103),
                endpoint: 48,
                endpoint_generation: 13,
                endpoint_count: 4,
                backend_incarnation: 7,
                vendor_id: 0x1af4,
                device_id: 0x1042,
                device: 6,
                ..c::Reply::empty()
            },
            ram: endpoint_ram::View {
                cpu_base: 0x0000000360030000,
                iova: 0x130000,
                pages: 4,
                mapping_generation: 33,
            },
            caps: core::array::from_fn(|i| CapToken {
                res_id: 200 + i as u32,
                rights: abi::syscall::UnmappedRamModeV1::Shared.rights(),
                mac: 41,
            }),
            mmio: endpoint_mmio_view::View {
                descriptor: abi::endpoint_mmio::Descriptor {
                    version: abi::endpoint_mmio::VERSION,
                    size: 64,
                    flags: abi::endpoint_mmio::DEVICE_NX_FLAGS,
                    generation: 8,
                    endpoint_resource: 0xf0000103,
                    endpoint: 48,
                    virtual_start: base,
                    byte_len: 16384,
                    permissions: 3,
                    page_count: 4,
                    endpoint_incarnation: 13,
                    address_space_incarnation: 9,
                },
                common: base,
                notify: base + 4096,
                notify_len: 4096,
                notify_multiplier: 4,
                isr: base + 8192,
                device: base + 12288,
            },
        }
    }
    pub(crate) fn armed() -> a::DeviceObservation {
        a::DeviceObservation {
            phase: a::DEVICE_ARMED,
            nonce: 17,
            endpoint: 48,
            endpoint_resource: 0xf0000103,
            endpoint_generation: 13,
            mapping_generation: 33,
            guard_resource: 1000,
            target_pid: 5,
            target_address_incarnation: 9,
            frame_count: 5,
            backend_incarnation: 7,
        }
    }
    /// Host model of the device behind the receiver lease. It authenticates
    /// no Kernel cap, PCI device, DMA or activation.
    pub(crate) struct Model {
        pub(crate) log: Vec<Operation>,
        status: u32,
        generation: u32,
        driver_selector: usize,
        driver: [u32; 2],
        size: u32,
        vector: u32,
        enable: u32,
        addresses: [u32; 6],
        pub(crate) notified: usize,
        armed: bool,
        cpu_fenced: bool,
        /// 1 wrong used id, 2 status IOERR, 3 status unwritten, 4 used length 0,
        /// 5 used length past the buffers, 6 no used entry yet, 7 one queue.
        pub(crate) fault: u8,
        pub(crate) fail: Option<usize>,
        /// A lease refusal before any effect, `refusals` times at `refuse_at`.
        pub(crate) refuse_at: Option<usize>,
        pub(crate) refusals: usize,
        /// The lease owner's budget ended: the refusal became this status.
        pub(crate) expire_with: Option<isize>,
    }
    impl Model {
        pub(crate) fn new() -> Self {
            Self {
                log: Vec::new(),
                status: 0,
                generation: 7,
                driver_selector: 0,
                driver: [0; 2],
                size: 256,
                vector: 0,
                enable: 0,
                addresses: [0; 6],
                notified: 0,
                armed: false,
                cpu_fenced: false,
                fault: 0,
                fail: None,
                refuse_at: None,
                refusals: 0,
                expire_with: None,
            }
        }
        pub(crate) fn mark_armed_and_cpu_fenced(&mut self) {
            self.armed = true;
            self.cpu_fenced = true;
        }
    }
    impl Io for Model {
        fn poll(&mut self, _: &Scope, operation: Operation, output: &mut Output) -> Poll<isize> {
            if self.refuse_at == Some(self.log.len()) {
                if self.refusals > 0 {
                    self.refusals -= 1;
                    return Poll::Pending;
                }
                if let Some(status) = self.expire_with.take() {
                    self.log.push(operation);
                    return Poll::Ready(status);
                }
            }
            let index = self.log.len();
            self.log.push(operation);
            if self.fail == Some(index) {
                return Poll::Ready(-abi::errno::EIO);
            }
            use Operation::*;
            use Width::*;
            match operation {
                Read(Byte, 20) => output.value = u64::from(self.status),
                Read(Byte, 21) => output.value = u64::from(self.generation),
                Read(Dword, 4) => output.value = 3,
                Read(Dword, 12) => output.value = u64::from(self.driver[self.driver_selector]),
                Read(Word, 18) => output.value = if self.fault == 7 { 0 } else { 1 },
                Read(Word, 22) => output.value = 0,
                Read(Word, 24) => output.value = u64::from(self.size),
                Read(Word, 26) => output.value = u64::from(self.vector),
                Read(Word, 28) => output.value = u64::from(self.enable),
                Read(Word, 30) => output.value = 0,
                Read(Dword, off @ 32..=52) => {
                    output.value = u64::from(self.addresses[usize::from(off - 32) / 4])
                }
                Write(Byte, 20, status) => {
                    self.status = status;
                    if status == 0 {
                        self.enable = 0;
                    }
                }
                Write(Dword, 0, 1) => {}
                Write(Dword, 8, selector) => self.driver_selector = selector as usize,
                Write(Dword, 12, value) => self.driver[self.driver_selector] = value,
                Write(Word, 22, 0) => {}
                Write(Word, 24, size) => self.size = size,
                Write(Word, 26, vector) => self.vector = vector,
                Write(Word, 28, enable) => self.enable = enable,
                Write(Dword, off @ 32..=52, value) => {
                    self.addresses[usize::from(off - 32) / 4] = value
                }
                Initialize => assert!(!self.cpu_fenced),
                Cache(_, _) | Barrier => {}
                Notify(offset) => {
                    assert!(self.armed && self.cpu_fenced);
                    assert_eq!(offset, 0);
                    self.notified += 1;
                }
                Observe => {
                    assert!(self.armed && self.cpu_fenced);
                    output.raw = [0; RAW_BYTES];
                    output.raw[33..35].copy_from_slice(&1u16.to_le_bytes());
                    output.raw[12 + ID_BYTES] = STATUS_UNWRITTEN;
                    if self.fault == 6 {
                        return Poll::Ready(0);
                    }
                    output.raw[2..4].copy_from_slice(&1u16.to_le_bytes());
                    output.raw[35..37].copy_from_slice(&1u16.to_le_bytes());
                    output.raw[4..8].copy_from_slice(&u32::from(self.fault == 1).to_le_bytes());
                    let length: u32 = match self.fault {
                        4 => 0,
                        5 => ID_BYTES as u32 + 2,
                        _ => ID_BYTES as u32 + 1,
                    };
                    output.raw[8..12].copy_from_slice(&length.to_le_bytes());
                    output.raw[12..20].copy_from_slice(b"kagiroi\0");
                    output.raw[12 + ID_BYTES] = match self.fault {
                        2 => 1,
                        3 => STATUS_UNWRITTEN,
                        _ => VIRTIO_BLK_S_OK,
                    };
                }
                _ => panic!("unexpected storage operation {operation:?}"),
            }
            Poll::Ready(0)
        }
    }
    #[test]
    fn get_id_queue_precedes_fence_then_one_notify_exact_used_status_and_known_reset() {
        let manager = Manager::new();
        let mut io = Model::new();
        manager.prepare_with(scope(), &mut io).unwrap();
        assert_eq!(manager.phase(), Some(Phase::Ready));
        assert!(io.log.contains(&Operation::Write(Width::Word, 22, 0)));
        assert_eq!(io.notified, 0);
        assert!(!manager.can_retire());
        io.mark_armed_and_cpu_fenced();
        let completed = manager.poll_with(armed(), &mut io).unwrap().unwrap();
        assert_eq!(completed.used_length, ID_BYTES as u32 + 1);
        assert_eq!(completed.endpoint, 48);
        assert!(!completed.raw_digest.is_zero());
        assert_eq!(manager.completion(), Some(completed));
        assert_eq!(io.notified, 1);
        assert!(manager.poll_with(armed(), &mut io).is_err());
        assert_eq!(io.notified, 1);
        manager.stop_with(&mut io).unwrap();
        assert!(manager.can_retire());
        let count = io.log.len();
        manager.stop_with(&mut io).unwrap();
        assert_eq!(io.log.len(), count);
    }
    #[test]
    fn wrong_used_entry_status_or_length_never_publishes_a_completion() {
        for fault in 1..=5 {
            let manager = Manager::new();
            let mut io = Model::new();
            manager.prepare_with(scope(), &mut io).unwrap();
            io.mark_armed_and_cpu_fenced();
            io.fault = fault;
            assert_eq!(manager.poll_with(armed(), &mut io), Err(Error::Unknown));
            assert!(manager.completion().is_none());
            assert!(manager.stop_with(&mut io).is_err());
            assert!(!manager.can_retire());
            assert_eq!(io.notified, 1);
        }
        // No used entry yet is not a completion and not a failure.
        let manager = Manager::new();
        let mut io = Model::new();
        manager.prepare_with(scope(), &mut io).unwrap();
        io.mark_armed_and_cpu_fenced();
        io.fault = 6;
        assert_eq!(manager.poll_with(armed(), &mut io), Ok(None));
        assert!(manager.completion().is_none());
        assert_eq!(manager.phase(), Some(Phase::Observing));
    }
    #[test]
    fn a_device_without_requestq_or_a_foreign_scope_starts_no_queue() {
        let manager = Manager::new();
        let mut io = Model::new();
        io.fault = 7;
        assert_eq!(manager.prepare_with(scope(), &mut io), Err(Error::Unknown));
        assert_eq!(manager.phase(), Some(Phase::Unknown));
        assert!(
            !io.log
                .iter()
                .any(|op| matches!(op, Operation::Write(Width::Word, 22, _)))
        );
        for fault in 0..4 {
            let manager = Manager::new();
            let mut io = Model::new();
            let mut scope = scope();
            match fault {
                // Transitional virtio-blk and the GPU are not this class.
                0 => scope.endpoint.device_id = 0x1001,
                1 => scope.endpoint.device_id = 0x1050,
                2 => scope.mmio.device = scope.mmio.descriptor.virtual_start + 16380,
                _ => scope.caps[1] = scope.caps[0],
            }
            assert_eq!(
                manager.prepare_with(scope, &mut io),
                Err(Error::InvalidScope)
            );
            assert!(io.log.is_empty());
        }
    }
    #[test]
    fn foreign_armed_identity_cannot_notify_or_complete() {
        for fault in 0..4 {
            let manager = Manager::new();
            let mut io = Model::new();
            manager.prepare_with(scope(), &mut io).unwrap();
            let mut armed = armed();
            match fault {
                0 => armed.mapping_generation += 1,
                1 => armed.target_address_incarnation += 1,
                2 => armed.endpoint = 40,
                _ => armed.phase = a::DEVICE_FENCED,
            }
            let before = io.log.len();
            assert!(manager.poll_with(armed, &mut io).is_err());
            assert_eq!(io.log.len(), before);
            assert_eq!(io.notified, 0);
            assert!(manager.completion().is_none());
        }
    }
    /// A receiver refusal before any effect stays the same attempt: no retry
    /// count of the probe's own ends it. When the lease owner's budget ends,
    /// the refusal arrives as a status and becomes this step's failure.
    #[test]
    fn refusals_resume_one_attempt_until_the_lease_budget_turns_them_into_failure() {
        let reference = Manager::new();
        let mut good = Model::new();
        reference.prepare_with(scope(), &mut good).unwrap();
        let effects = good.log.len();
        let manager = Manager::new();
        let mut io = Model::new();
        io.refuse_at = Some(5);
        io.refusals = 1000;
        for _ in 0..1000 {
            let result = if manager.phase().is_none() {
                manager.prepare_with(scope(), &mut io)
            } else {
                manager.continue_prepare_with(&mut io)
            };
            assert_eq!(result, Err(Error::Pending));
            assert_eq!(io.log.len(), 5);
            assert_eq!(manager.phase(), Some(Phase::Preparing));
        }
        manager.continue_prepare_with(&mut io).unwrap();
        assert_eq!(io.log.len(), effects);
        let manager = Manager::new();
        let mut io = Model::new();
        io.refuse_at = Some(5);
        io.refusals = 3;
        io.expire_with = Some(-abi::errno::EBUSY);
        assert_eq!(manager.prepare_with(scope(), &mut io), Err(Error::Pending));
        for _ in 0..2 {
            assert_eq!(manager.continue_prepare_with(&mut io), Err(Error::Pending));
        }
        assert_eq!(manager.continue_prepare_with(&mut io), Err(Error::Unknown));
        assert_eq!(manager.phase(), Some(Phase::Unknown));
        let count = io.log.len();
        assert_eq!(manager.continue_prepare_with(&mut io), Err(Error::Replay));
        assert!(manager.stop_with(&mut io).is_err());
        assert_eq!(io.log.len(), count);
    }
}
