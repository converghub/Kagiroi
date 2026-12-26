//! One Root-owned GET_DISPLAY_INFO through the exact DiagnosticsOS MMIO lease.
//! Queue bytes are prepared before CPU write exclusion. After actual ARM only
//! the device writes RAM; observations and these data fields confer no authority.
use super::{endpoint_class::GRAPHICS, endpoint_mmio_view, endpoint_ram};
use abi::{capability::CapToken, iommu_activation as a, iommu_control as c};
use alloc::{boxed::Box, sync::Arc, vec::Vec};
use libos_common::virtio::gpu_probe::GpuQueueMemoryLayoutV1 as Layout;
use spin::Mutex;

const PAGES: usize = 4;
const BYTES: usize = PAGES * 4096;
const MAX_CALLS: usize = 512;
const QUEUE_SIZE: u16 = 8;
const RAW_BYTES: usize = 424;
// The GRAPHICS row: controlq, and the driver features as the two words the
// common configuration selects.
const CONTROL_QUEUE: u32 = GRAPHICS.data_queue as u32;
const FEATURES_LOW: u32 = GRAPHICS.features as u32;
const FEATURES_HIGH: u32 = (GRAPHICS.features >> 32) as u32;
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
            && GRAPHICS.matches(self.endpoint.vendor_id, self.endpoint.device_id)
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
            && inside(self.mmio.device, 16)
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
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Width {
    Byte,
    Word,
    Dword,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Operation {
    Read(Width, u16),
    Write(Width, u16, u32),
    Initialize,
    Cache(u8, bool),
    Barrier,
    Notify(u64),
    Observe,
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
    pub enabled_scanouts: u32,
    pub raw_digest: abi::proof::Digest256,
}
struct Attempt {
    operation: Operation,
    status: Option<isize>,
    suspended: bool,
}
#[derive(Clone, Copy)]
struct Failure {
    operation: Option<Operation>,
    attempt: usize,
    status: Option<isize>,
    calls: usize,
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
    failure: Option<Failure>,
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
    pub(super) fn graphics_failure(
        &self,
        stage: u8,
    ) -> libos_common::input_bootstrap_export::GraphicsPositiveFailureV1 {
        use libos_common::input_bootstrap_export::GraphicsPositiveFailureV1 as View;
        let held = self.owner.lock();
        let owner = held.as_ref();
        let state = owner.map(|owner| owner.state.lock());
        let failure = state.as_ref().and_then(|state| state.failure);
        let calls = failure.map_or_else(
            || state.as_ref().map_or(0, |state| state.calls.len()),
            |failure| failure.calls,
        );
        let operation = failure
            .and_then(|failure| failure.operation)
            .and_then(|operation| {
                use Operation::*;
                let width = |width| match width {
                    Width::Byte => 0,
                    Width::Word => 1,
                    Width::Dword => 2,
                };
                Some(match operation {
                    Read(w, offset) if offset < 4096 => (0x1000 + width(w) * 0x1000) | offset,
                    Write(w, offset, _) if offset < 4096 => (0x4000 + width(w) * 0x1000) | offset,
                    Initialize => 0x7000,
                    Cache(page, false) => 0x7100 | u16::from(page),
                    Cache(page, true) => 0x7200 | u16::from(page),
                    Barrier => 0x7300,
                    Notify(offset) if offset < 4096 => 0x8000 | offset as u16,
                    Observe => 0x9000,
                    _ => return None,
                })
            });
        let status = operation
            .and_then(|_| failure.and_then(|failure| failure.status))
            .map(|status| status as i64);
        View {
            stage,
            origin: 2,
            result_kind: match status {
                None => 3,
                Some(0) => 2,
                Some(_) => 1,
            },
            operation: operation.unwrap_or(0),
            attempt: operation.map_or(0, |_| failure.unwrap().attempt as u16),
            status,
            calls: calls as u32,
        }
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
                    failure: None,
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
        let pending = self.state.lock().pending;
        self.fail_with_attempt(pending)
    }
    fn fail_observed(&self) -> Error {
        let attempt = self.state.lock().calls.len().checked_sub(1);
        self.fail_with_attempt(attempt)
    }
    fn fail_with_attempt(&self, attempt: Option<usize>) -> Error {
        let mut state = self.state.lock();
        if state.failure.is_none() {
            let call = attempt.and_then(|index| state.calls.get(index));
            state.failure = Some(Failure {
                operation: call.map(|call| call.operation),
                attempt: attempt.map_or(0, |index| index + 1),
                status: call.and_then(|call| call.status),
                calls: state.calls.len(),
            });
        }
        state.phase = Phase::Unknown;
        Error::Unknown
    }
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
            if state.failure.is_none() {
                state.failure = Some(Failure {
                    operation: Some(operation),
                    attempt: index + 1,
                    status: Some(status),
                    calls: state.calls.len(),
                });
            }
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
            Err(self.fail_observed())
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
                10 => Write(Dword, 12, FEATURES_LOW),
                11 => Read(Dword, 12),
                12 => Write(Dword, 8, 1),
                13 => Write(Dword, 12, FEATURES_HIGH),
                14 => Read(Dword, 12),
                15 => Write(Byte, 20, 11),
                16 => Read(Byte, 20),
                17 => Read(Word, 18),
                18 => Write(Word, 22, CONTROL_QUEUE),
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
                11 => self.require(output.value, u64::from(FEATURES_LOW))?,
                19 => self.require(output.value, u64::from(CONTROL_QUEUE))?,
                2 => {
                    let generation =
                        u8::try_from(output.value).map_err(|_| self.fail_observed())?;
                    self.state.lock().generation = Some(generation);
                }
                4 => self.require(output.value, 1)?,
                6 => self.require(output.value, 3)?,
                14 => self.require(output.value, u64::from(FEATURES_HIGH))?,
                8 if output.value & u64::from(FEATURES_HIGH) != u64::from(FEATURES_HIGH)
                    || output.value > u64::from(u32::MAX) =>
                {
                    return Err(self.fail_observed());
                }
                16 => self.require(output.value, 11)?,
                17 if output.value < 2 || output.value > u64::from(u16::MAX) => {
                    return Err(self.fail_observed());
                }
                21 if output.value < u64::from(QUEUE_SIZE)
                    || output.value > u64::from(u16::MAX) =>
                {
                    return Err(self.fail_observed());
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
                        .ok_or_else(|| self.fail_observed())?;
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
        let used = u16::from_le_bytes(output.raw[2..4].try_into().unwrap());
        let used_after = u16::from_le_bytes(output.raw[422..424].try_into().unwrap());
        let avail = u16::from_le_bytes(output.raw[420..422].try_into().unwrap());
        if avail != 1 || used > 1 || used_after > 1 || used_after < used {
            return Err(self.fail_observed());
        }
        if used_after != used {
            return Ok(None);
        }
        if used == 0 {
            return Ok(None);
        }
        let id = u32::from_le_bytes(output.raw[4..8].try_into().unwrap());
        let length = u32::from_le_bytes(output.raw[8..12].try_into().unwrap());
        let response = &output.raw[12..420];
        if id != 0
            || length != 408
            || response[..4] != 0x1101u32.to_le_bytes()
            || response[4..8] != 1u32.to_le_bytes()
            || response[8..16] != self.scope.nonce.to_le_bytes()
            || response[16..24].iter().any(|byte| *byte != 0)
        {
            return Err(self.fail_observed());
        }
        let mut enabled = 0;
        for n in 0..16 {
            let start = 24 + n * 24;
            let value = u32::from_le_bytes(response[start + 16..start + 20].try_into().unwrap());
            if value > 1 {
                return Err(self.fail_observed());
            }
            if value == 1 {
                let width = u32::from_le_bytes(response[start + 8..start + 12].try_into().unwrap());
                let height =
                    u32::from_le_bytes(response[start + 12..start + 16].try_into().unwrap());
                if width == 0 || height == 0 {
                    return Err(self.fail_observed());
                }
                enabled |= 1 << n;
            }
        }
        if enabled == 0 {
            return Err(self.fail_observed());
        }
        use sha2::{Digest, Sha256};
        let mut digest = Sha256::new();
        digest.update(b"kagiroi.graphics.activation.get-display-info.v1\0");
        digest.update(armed.encode());
        digest.update(self.scope.ram.iova.to_le_bytes());
        digest.update(output.raw);
        let completion = Completion {
            nonce: armed.nonce,
            backend_incarnation: armed.backend_incarnation,
            endpoint: armed.endpoint,
            endpoint_resource: armed.endpoint_resource,
            endpoint_generation: armed.endpoint_generation,
            mapping_generation: armed.mapping_generation,
            address_incarnation: armed.target_address_incarnation,
            enabled_scanouts: enabled,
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
                2 => Write(Word, 22, CONTROL_QUEUE),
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
                write(0, &(scope.ram.iova + layout.request).to_le_bytes());
                write(8, &24u32.to_le_bytes());
                write(12, &1u16.to_le_bytes());
                write(14, &1u16.to_le_bytes());
                write(16, &(scope.ram.iova + layout.response).to_le_bytes());
                write(24, &408u32.to_le_bytes());
                write(28, &2u16.to_le_bytes());
                write(layout.request, &0x0100u32.to_le_bytes());
                write(layout.request + 4, &1u32.to_le_bytes());
                write(layout.request + 8, &scope.nonce.to_le_bytes());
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
                for n in 0..408 {
                    output.raw[12 + n] =
                        core::ptr::read_volatile(base.add(layout.response as usize + n));
                }
                for n in 0..2 {
                    output.raw[420 + n] =
                        core::ptr::read_volatile(base.add(layout.avail as usize + 2 + n));
                }
                for n in 0..2 {
                    output.raw[422 + n] =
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
    fn scope() -> Scope {
        let cap = |resource| CapToken {
            res_id: resource,
            rights: c::RIGHTS,
            mac: 19,
        };
        let base = 0x0000000335020000;
        Scope {
            nonce: 17,
            incarnation: 7,
            endpoint: c::Reply {
                kind: c::KIND_ENDPOINT,
                capability: cap(0xf0000102),
                endpoint: 40,
                endpoint_generation: 12,
                endpoint_count: 3,
                backend_incarnation: 7,
                vendor_id: 0x1af4,
                device_id: 0x1050,
                device: 5,
                ..c::Reply::empty()
            },
            ram: endpoint_ram::View {
                cpu_base: 0x0000000360020000,
                iova: 0x120000,
                pages: 4,
                mapping_generation: 32,
            },
            caps: core::array::from_fn(|i| CapToken {
                res_id: 100 + i as u32,
                rights: abi::syscall::UnmappedRamModeV1::Shared.rights(),
                mac: 41,
            }),
            mmio: endpoint_mmio_view::View {
                descriptor: abi::endpoint_mmio::Descriptor {
                    version: abi::endpoint_mmio::VERSION,
                    size: 64,
                    flags: abi::endpoint_mmio::DEVICE_NX_FLAGS,
                    generation: 8,
                    endpoint_resource: 0xf0000102,
                    endpoint: 40,
                    virtual_start: base,
                    byte_len: 16384,
                    permissions: 3,
                    page_count: 4,
                    endpoint_incarnation: 12,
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
    fn armed() -> a::DeviceObservation {
        a::DeviceObservation {
            phase: a::DEVICE_ARMED,
            nonce: 17,
            endpoint: 40,
            endpoint_resource: 0xf0000102,
            endpoint_generation: 12,
            mapping_generation: 32,
            guard_resource: 1000,
            target_pid: 5,
            target_address_incarnation: 9,
            frame_count: 5,
            backend_incarnation: 7,
        }
    }
    pub(crate) struct Model {
        log: Vec<Operation>,
        status: u32,
        generation: u32,
        driver_selector: usize,
        driver: [u32; 2],
        size: u32,
        vector: u32,
        enable: u32,
        addresses: [u32; 6],
        notified: usize,
        armed: bool,
        cpu_fenced: bool,
        fault: u8,
        fail: Option<usize>,
        panic: Option<usize>,
        pause_notify: bool,
        suspended: Option<Operation>,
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
                panic: None,
                pause_notify: false,
                suspended: None,
            }
        }
        pub(crate) fn mark_armed_and_cpu_fenced(&mut self) {
            self.armed = true;
            self.cpu_fenced = true;
        }
    }
    impl Io for Model {
        fn poll(
            &mut self,
            scope: &Scope,
            operation: Operation,
            output: &mut Output,
        ) -> Poll<isize> {
            if let Some(pending) = self.suspended.take() {
                assert_eq!(pending, operation);
                return Poll::Ready(0);
            }
            let index = self.log.len();
            self.log.push(operation);
            output.raw[0] = 0xa5;
            if self.panic == Some(index) {
                panic!("interrupted graphics effect");
            }
            if self.fail == Some(index) {
                return Poll::Ready(-abi::errno::EIO);
            }
            use Operation::*;
            use Width::*;
            match operation {
                Read(Byte, 20) => {
                    output.value = if self.fault == 8 && self.cpu_fenced && self.status == 0 {
                        1
                    } else {
                        u64::from(self.status)
                    }
                }
                Read(Byte, 21) => output.value = u64::from(self.generation),
                Read(Dword, 4) => output.value = if self.fault == 1 { 1 } else { 3 },
                Read(Dword, 12) => output.value = u64::from(self.driver[self.driver_selector]),
                Read(Word, 18) => output.value = 2,
                Read(Word, 22) => output.value = 0,
                Read(Word, 24) => {
                    output.value = if self.fault == 2 {
                        7
                    } else {
                        u64::from(self.size)
                    }
                }
                Read(Word, 26) => output.value = u64::from(self.vector),
                Read(Word, 28) => output.value = u64::from(self.enable),
                Read(Word, 30) => output.value = if self.fault == 3 { 2048 } else { 0 },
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
                Initialize => {
                    assert!(!self.cpu_fenced);
                    assert_eq!(scope.ram.cpu_base, 0x360020000);
                }
                Cache(_, _) | Barrier => {}
                Notify(offset) => {
                    assert!(self.armed && self.cpu_fenced);
                    assert_eq!(offset, 0);
                    self.notified += 1;
                    if self.pause_notify {
                        self.pause_notify = false;
                        self.suspended = Some(operation);
                        return Poll::Pending;
                    }
                }
                Observe => {
                    assert!(self.armed && self.cpu_fenced);
                    output.raw = [0; RAW_BYTES];
                    output.raw[420..422].copy_from_slice(&1u16.to_le_bytes());
                    if self.fault == 4 {
                        return Poll::Ready(0);
                    }
                    output.raw[2..4].copy_from_slice(&1u16.to_le_bytes());
                    output.raw[422..424].copy_from_slice(&1u16.to_le_bytes());
                    output.raw[4..8].copy_from_slice(&u32::from(self.fault == 5).to_le_bytes());
                    output.raw[8..12].copy_from_slice(
                        &(if self.fault == 6 { 407u32 } else { 408 }).to_le_bytes(),
                    );
                    output.raw[12..16].copy_from_slice(&0x1101u32.to_le_bytes());
                    output.raw[16..20].copy_from_slice(&1u32.to_le_bytes());
                    output.raw[20..28].copy_from_slice(
                        &(if self.fault == 7 { 18u64 } else { scope.nonce }).to_le_bytes(),
                    );
                    output.raw[44..48].copy_from_slice(&1280u32.to_le_bytes());
                    output.raw[48..52].copy_from_slice(&720u32.to_le_bytes());
                    output.raw[52..56].copy_from_slice(&1u32.to_le_bytes());
                }
                _ => panic!("unexpected graphics operation {operation:?}"),
            }
            Poll::Ready(0)
        }
    }
    #[test]
    fn exact_queue_precedes_fence_then_one_notify_exact_used_response_fence_and_known_reset() {
        let manager = Manager::new();
        let mut io = Model::new();
        manager.prepare_with(scope(), &mut io).unwrap();
        assert_eq!(manager.phase(), Some(Phase::Ready));
        assert_eq!(io.notified, 0);
        assert!(!manager.can_retire());
        io.armed = true;
        io.cpu_fenced = true;
        let completed = manager.poll_with(armed(), &mut io).unwrap().unwrap();
        assert_eq!(completed.enabled_scanouts, 1);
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
    fn asynchronous_notify_reply_resumes_same_attempt_without_second_effect() {
        let manager = Manager::new();
        let mut io = Model::new();
        manager.prepare_with(scope(), &mut io).unwrap();
        io.armed = true;
        io.cpu_fenced = true;
        io.pause_notify = true;
        assert_eq!(manager.poll_with(armed(), &mut io), Err(Error::Pending));
        assert_eq!(io.notified, 1);
        assert!(manager.poll_with(armed(), &mut io).unwrap().is_some());
        assert_eq!(io.notified, 1);
        assert!(
            manager
                .owner
                .lock()
                .as_ref()
                .unwrap()
                .state
                .lock()
                .calls
                .iter()
                .all(|call| call.status == Some(0))
        );
    }
    #[test]
    fn first_probe_frontier_distinguishes_unobserved_observed_zero_and_nonzero_without_replay() {
        for mode in 0..3 {
            let manager = Manager::new();
            let mut io = Model::new();
            manager.prepare_with(scope(), &mut io).unwrap();
            io.mark_armed_and_cpu_fenced();
            let mut observation = armed();
            if mode == 0 {
                observation.endpoint += 1;
            }
            if mode == 1 {
                io.fail = Some(io.log.len());
            }
            if mode == 2 {
                io.fault = 5;
            }
            assert!(manager.poll_with(observation, &mut io).is_err());
            let first = manager.graphics_failure(3);
            assert!(first.canonical());
            assert_eq!(first.origin, 2);
            match mode {
                0 => {
                    assert_eq!(
                        (
                            first.operation,
                            first.attempt,
                            first.status,
                            first.result_kind
                        ),
                        (0, 0, None, 3)
                    );
                }
                1 => {
                    assert_eq!(
                        (first.operation, first.status, first.result_kind),
                        (0x8000, Some(-abi::errno::EIO as i64), 1)
                    );
                    assert_eq!(usize::from(first.attempt), io.log.len());
                }
                _ => {
                    assert_eq!(
                        (first.operation, first.status, first.result_kind),
                        (0x9000, Some(0), 2)
                    );
                    assert_eq!(usize::from(first.attempt), io.log.len());
                }
            }
            let calls = io.log.len();
            assert!(manager.stop_with(&mut io).is_err());
            assert!(manager.poll_with(observation, &mut io).is_err());
            assert_eq!(manager.graphics_failure(3), first);
            assert_eq!(io.log.len(), calls);
        }
    }
    #[test]
    fn malformed_features_queue_notify_reply_and_unknown_stop_do_not_admit_completion_or_replay() {
        for fault in 1..=3 {
            let manager = Manager::new();
            let mut io = Model::new();
            io.fault = fault;
            assert!(manager.prepare_with(scope(), &mut io).is_err());
            assert_eq!(manager.phase(), Some(Phase::Unknown));
            assert_eq!(io.notified, 0);
            let count = io.log.len();
            assert!(manager.continue_prepare_with(&mut io).is_err());
            assert_eq!(io.log.len(), count);
        }
        for fault in 4..=8 {
            let manager = Manager::new();
            let mut io = Model::new();
            manager.prepare_with(scope(), &mut io).unwrap();
            io.armed = true;
            io.cpu_fenced = true;
            io.fault = fault;
            if fault == 4 {
                assert_eq!(manager.poll_with(armed(), &mut io), Ok(None));
                assert!(manager.completion().is_none());
                assert!(manager.stop_with(&mut io).is_err());
            } else if fault == 8 {
                manager.poll_with(armed(), &mut io).unwrap();
                assert!(manager.stop_with(&mut io).is_err());
            } else {
                assert!(manager.poll_with(armed(), &mut io).is_err());
                assert!(manager.completion().is_none());
            }
            assert_eq!(io.notified, 1);
            assert!(!manager.can_retire());
        }
    }
    #[test]
    fn every_preparation_failure_or_unwind_retains_raw_cell_without_effect_replay() {
        let reference = Manager::new();
        let mut good = Model::new();
        reference.prepare_with(scope(), &mut good).unwrap();
        for index in 0..good.log.len() {
            for interrupted in [false, true] {
                let manager = Manager::new();
                let mut io = Model::new();
                if interrupted {
                    io.panic = Some(index);
                } else {
                    io.fail = Some(index);
                }
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    manager.prepare_with(scope(), &mut io)
                }));
                assert!(if interrupted {
                    result.is_err()
                } else {
                    result.unwrap().is_err()
                });
                assert_eq!(io.log.len(), index + 1);
                let owner = manager.owner.lock().as_ref().unwrap().clone();
                assert_eq!(owner.outputs[index].lock().raw[0], 0xa5);
                assert_eq!(owner.state.lock().pending, Some(index));
                assert!(manager.continue_prepare_with(&mut io).is_err());
                assert!(manager.stop_with(&mut io).is_err());
                assert_eq!(io.log.len(), index + 1);
            }
        }
    }
    #[test]
    fn foreign_scope_or_armed_identity_cannot_notify_or_publish_gpu_completion() {
        for fault in 0..5 {
            let manager = Manager::new();
            let mut io = Model::new();
            let mut scope = scope();
            match fault {
                0 => scope.endpoint.device_id = 0x1052,
                1 => scope.mmio.descriptor.endpoint_incarnation += 1,
                2 => scope.mmio.device = scope.mmio.descriptor.virtual_start + 16380,
                3 => scope.caps[1] = scope.caps[0],
                4 => scope.ram.pages = 3,
                _ => unreachable!(),
            }
            assert_eq!(
                manager.prepare_with(scope, &mut io),
                Err(Error::InvalidScope)
            );
            assert!(io.log.is_empty());
        }
        for fault in 0..5 {
            let manager = Manager::new();
            let mut io = Model::new();
            manager.prepare_with(scope(), &mut io).unwrap();
            let mut armed = armed();
            match fault {
                0 => armed.mapping_generation += 1,
                1 => armed.target_address_incarnation += 1,
                2 => armed.endpoint = 24,
                3 => armed.phase = a::DEVICE_FENCED,
                4 => armed.guard_resource = 0x40000001,
                _ => unreachable!(),
            }
            let before = io.log.len();
            assert!(manager.poll_with(armed, &mut io).is_err());
            assert_eq!(io.log.len(), before);
            assert_eq!(io.notified, 0);
            assert!(manager.completion().is_none());
        }
    }
}
