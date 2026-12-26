//! Retained, selected cohort queue RAM, before any device queue is enabled.
use super::{
    endpoint_activation::PreparedScope, endpoint_class::INPUT,
    endpoint_cpu_mapping::Request as CpuMappingRequest,
};
use abi::{
    capability::{CapToken, ClaimDispositionV1, ClaimReceiptV1},
    iommu_activation as wire,
};
use alloc::{sync::Arc, vec::Vec};
use spin::Mutex;

const DEVICES: usize = INPUT.count;
/// The largest cohort: two inputs, a GPU and a block device.
const MAX_REGIONS: usize = super::endpoint_class::FULL_COHORT;
const PAGES: usize = 4;
const BASE: u64 = 0x0000_0003_6000_0000;
const STRIDE: u64 = 0x10000;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Error {
    InvalidScope,
    Replay,
    Unknown,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Phase {
    Reserved,
    Preparing,
    Ready,
    Retiring,
    Retired,
    Unknown,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Step {
    Allocate(usize),
    Claim(usize),
    Project(usize),
    Map(usize),
    Unmap(usize),
    Retire(usize),
    CpuUnmap(usize),
    Revoke(usize),
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Snapshot {
    pub present: bool,
    pub phase: Option<Phase>,
    pub pending: Option<Step>,
    pub attempts: u8,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct View {
    pub cpu_base: u64,
    pub iova: u64,
    pub pages: u32,
    pub mapping_generation: u64,
}
pub(super) trait Io {
    fn allocate(&mut self, count: usize) -> isize;
    fn claim(&mut self, resource: u32, rights: u32, output: &mut ClaimReceiptV1) -> isize;
    fn project(&mut self, cap: &CapToken, address: u64) -> isize;
    fn mapping(
        &mut self,
        request: &wire::MappingRequest,
        output: &mut [u8; wire::MappingReply::WIRE_BYTES],
    ) -> isize;
    fn cpu_mapping(
        &mut self,
        request: &CpuMappingRequest,
        output: &mut abi::maptx::MapTxResultV1,
    ) -> isize;
    fn revoke(&mut self, cap: &CapToken) -> isize;
}
struct State {
    phase: Phase,
    pending: Option<Step>,
    attempts: u8,
    allocation: [Option<isize>; MAX_REGIONS],
    status: [Option<isize>; 17 * MAX_REGIONS],
    caps: [Vec<CapToken>; MAX_REGIONS],
    mapped: [Option<wire::MappingReply>; MAX_REGIONS],
    unmapped: [Option<wire::MappingReply>; MAX_REGIONS],
    requests: [Option<wire::MappingRequest>; 3 * MAX_REGIONS],
    cpu_unmaps: [Option<CpuMappingRequest>; MAX_REGIONS],
}
struct Owner {
    // Keep the complete activation identity. A selected region never rewrites
    // binding_count or renumbers an operand in the full cohort.
    scope: PreparedScope,
    selection: [usize; MAX_REGIONS],
    region_count: usize,
    state: Mutex<State>,
    claims: [Mutex<ClaimReceiptV1>; MAX_REGIONS * PAGES],
    outputs: [Mutex<[u8; wire::MappingReply::WIRE_BYTES]>; 3 * MAX_REGIONS],
    cpu_outputs: [Mutex<abi::maptx::MapTxResultV1>; MAX_REGIONS],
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
        let Some(owner) = held.as_ref() else {
            return Snapshot {
                present: false,
                phase: None,
                pending: None,
                attempts: 0,
            };
        };
        let state = owner.state.lock();
        Snapshot {
            present: true,
            phase: Some(state.phase),
            pending: state.pending,
            attempts: state.attempts,
        }
    }
    pub(super) fn failure_status(&self) -> Option<isize> {
        let owner = self.owner.lock();
        let owner = owner.as_ref()?;
        owner
            .state
            .lock()
            .status
            .iter()
            .flatten()
            .copied()
            .find(|status| *status != 0)
    }
    pub(super) fn can_retire(&self) -> bool {
        let owner = self.owner.lock();
        owner
            .as_ref()
            .is_none_or(|o| o.state.lock().phase == Phase::Retired)
    }
    pub(super) fn proposal_allowed(&self) -> bool {
        let owner = self.owner.lock();
        owner
            .as_ref()
            .is_none_or(|o| o.state.lock().phase == Phase::Ready)
    }
    pub(super) fn queue_material(
        &self,
    ) -> Result<([View; DEVICES], [[CapToken; PAGES]; DEVICES]), Error> {
        self.selected_material::<DEVICES>()
    }
    pub(super) fn selected_material<const N: usize>(
        &self,
    ) -> Result<([View; N], [[CapToken; PAGES]; N]), Error> {
        let held = self.owner.lock();
        let owner = held.as_ref().ok_or(Error::Unknown)?;
        let state = owner.state.lock();
        if owner.region_count != N
            || state.phase != Phase::Ready
            || state.pending.is_some()
            || state.caps[..N].iter().any(|c| c.len() != PAGES)
            || state.mapped[..N].iter().any(Option::is_none)
        {
            return Err(Error::Unknown);
        }
        let views = core::array::from_fn(|device| {
            let mapped = state.mapped[device].unwrap();
            View {
                cpu_base: owner.cpu_base(device),
                iova: mapped.iova,
                pages: mapped.page_count,
                mapping_generation: mapped.mapping_generation,
            }
        });
        let caps =
            core::array::from_fn(|device| core::array::from_fn(|page| state.caps[device][page]));
        Ok((views, caps))
    }
    pub(super) fn device_mappings(&self) -> Result<[wire::MappingReply; DEVICES], Error> {
        self.selected_mappings::<DEVICES>()
    }
    pub(super) fn selected_mappings<const N: usize>(
        &self,
    ) -> Result<[wire::MappingReply; N], Error> {
        let held = self.owner.lock();
        let owner = held.as_ref().ok_or(Error::Unknown)?;
        let state = owner.state.lock();
        if owner.region_count != N
            || state.phase != Phase::Ready
            || state.pending.is_some()
            || state.mapped[..N].iter().any(Option::is_none)
        {
            return Err(Error::Unknown);
        }
        Ok(core::array::from_fn(|device| state.mapped[device].unwrap()))
    }
    pub(super) fn rejection_material(
        &self,
        retired: bool,
    ) -> Result<(PreparedScope, wire::MappingReply, [CapToken; 2]), Error> {
        let held = self.owner.lock();
        let owner = held.as_ref().ok_or(Error::Unknown)?;
        let state = owner.state.lock();
        if state.pending.is_some()
            || state.phase
                != if retired {
                    Phase::Retired
                } else {
                    Phase::Ready
                }
        {
            return Err(Error::Unknown);
        }
        Ok((
            owner.scope,
            state.mapped[0].ok_or(Error::Unknown)?,
            [state.caps[0][0], state.caps[0][2]],
        ))
    }
    pub(super) fn prepare_with(
        &self,
        scope: PreparedScope,
        io: &mut impl Io,
    ) -> Result<[View; DEVICES], Error> {
        self.prepare_selected_with(scope, [0, 1], io)
    }
    pub(super) fn prepare_selected_with<const N: usize>(
        &self,
        scope: PreparedScope,
        selected: [usize; N],
        io: &mut impl Io,
    ) -> Result<[View; N], Error> {
        if N == 0
            || N > MAX_REGIONS
            || !(N..=MAX_REGIONS).contains(&scope.binding_count)
            || scope.nonce == 0
            || scope.incarnation == 0
            || !abi::iommu_control::dma_binding_selector_v2_canonical(scope.root)
            || scope.bindings[..scope.binding_count]
                .iter()
                .enumerate()
                .any(|(i, cap)| {
                    !abi::iommu_control::dma_binding_selector_v2_canonical(*cap)
                        || cap.res_id == scope.root.res_id
                        || scope.bindings[..i]
                            .iter()
                            .any(|old| old.res_id == cap.res_id)
                })
            || selected
                .iter()
                .enumerate()
                .any(|(i, slot)| *slot >= scope.binding_count || selected[..i].contains(slot))
        {
            return Err(Error::InvalidScope);
        }
        let owner = {
            let mut held = self.owner.lock();
            if held.is_some() {
                return Err(Error::Replay);
            }
            let mut caps = core::array::from_fn(|_| Vec::new());
            for c in &mut caps[..N] {
                c.try_reserve_exact(PAGES)
                    .map_err(|_| Error::InvalidScope)?;
            }
            let owner = Arc::new(Owner {
                scope,
                selection: core::array::from_fn(|i| selected.get(i).copied().unwrap_or(0)),
                region_count: N,
                state: Mutex::new(State {
                    phase: Phase::Reserved,
                    pending: None,
                    attempts: 0,
                    allocation: [None; MAX_REGIONS],
                    status: [None; 17 * MAX_REGIONS],
                    caps,
                    mapped: [None; MAX_REGIONS],
                    unmapped: [None; MAX_REGIONS],
                    requests: [None; 3 * MAX_REGIONS],
                    cpu_unmaps: [None; MAX_REGIONS],
                }),
                claims: core::array::from_fn(|_| Mutex::new(ClaimReceiptV1::default())),
                outputs: core::array::from_fn(|_| Mutex::new([0; wire::MappingReply::WIRE_BYTES])),
                cpu_outputs: core::array::from_fn(|_| {
                    Mutex::new(abi::maptx::MapTxResultV1::default())
                }),
            });
            *held = Some(owner.clone());
            owner
        };
        owner.prepare(io)?;
        Ok(self.selected_material::<N>()?.0)
    }
    pub(super) fn retire_with(&self, io: &mut impl Io) -> Result<(), Error> {
        let owner = self.owner.lock().as_ref().cloned();
        match owner {
            Some(owner) => owner.retire(io),
            None => Ok(()),
        }
    }
}
impl Owner {
    fn cpu_base(&self, device: usize) -> u64 {
        BASE + self.selection[device] as u64 * STRIDE
    }
    fn begin(&self, phase: Phase, step: Step) -> Result<(), Error> {
        let mut state = self.state.lock();
        if state.phase != phase || state.pending.is_some() {
            return Err(Error::Replay);
        }
        state.pending = Some(step);
        state.attempts = state.attempts.checked_add(1).ok_or(Error::Unknown)?;
        Ok(())
    }
    fn finish(&self, index: usize, status: isize) -> Result<(), Error> {
        let mut state = self.state.lock();
        state.status[index] = Some(status);
        if status != 0 {
            state.phase = Phase::Unknown;
            return Err(Error::Unknown);
        }
        state.pending = None;
        Ok(())
    }
    fn fail(&self) -> Error {
        self.state.lock().phase = Phase::Unknown;
        Error::Unknown
    }
    fn map_call(
        &self,
        device: usize,
        operation: u32,
        io: &mut impl Io,
    ) -> Result<wire::MappingReply, Error> {
        let (request, cell, index) = {
            let mut state = self.state.lock();
            let (step, cell, index) = match operation {
                wire::MAP => (Step::Map(device), device, 9 * self.region_count + device),
                wire::UNMAP => (
                    Step::Unmap(device),
                    self.region_count + device,
                    10 * self.region_count + device,
                ),
                wire::RETIRE => (
                    Step::Retire(device),
                    2 * self.region_count + device,
                    11 * self.region_count + device,
                ),
                _ => return Err(Error::InvalidScope),
            };
            if state.pending.is_some() {
                return Err(Error::Replay);
            }
            let expected_phase = if operation == wire::MAP {
                Phase::Preparing
            } else {
                Phase::Retiring
            };
            if state.phase != expected_phase {
                return Err(Error::Replay);
            }
            let request = if operation == wire::MAP {
                if state.caps[device].len() != PAGES {
                    return Err(Error::Unknown);
                }
                wire::MappingRequest::map(
                    self.scope.root,
                    self.scope.nonce,
                    self.scope.bindings[self.selection[device]],
                    state.caps[device].as_ptr() as u64,
                    PAGES as u32,
                )
            } else {
                let mapped = state.mapped[device].ok_or(Error::Unknown)?;
                wire::MappingRequest::terminal(
                    operation,
                    self.scope.root,
                    self.scope.nonce,
                    self.scope.bindings[self.selection[device]],
                    mapped.mapping,
                )
            };
            state.requests[cell] = Some(request);
            state.pending = Some(step);
            state.attempts += 1;
            (request, cell, index)
        };
        let mut output = self.outputs[cell].lock();
        let status = io.mapping(&request, &mut output);
        let reply = wire::MappingReply::decode(&output);
        {
            let mut state = self.state.lock();
            state.status[index] = Some(status);
        }
        if status != 0 {
            return Err(self.fail());
        }
        let reply = reply.ok_or_else(|| self.fail())?;
        let mut state = self.state.lock();
        let valid = reply.operation == operation
            && reply.nonce == self.scope.nonce
            && reply.backend_incarnation == self.scope.incarnation
            && reply.page_count == PAGES as u32;
        let valid = valid
            && if operation == wire::MAP {
                state.allocation[device].is_some_and(|first| reply.iova == first as u64 * 4096)
            } else {
                let mapped = state.mapped[device].ok_or(Error::Unknown)?;
                let same = reply.mapping == mapped.mapping
                    && reply.iova == mapped.iova
                    && reply.mapping_generation == mapped.mapping_generation;
                same && if operation == wire::UNMAP {
                    reply.command_sequence > mapped.command_sequence
                } else {
                    state.unmapped[device].is_some_and(|unmap| {
                        reply.command_sequence == unmap.command_sequence
                            && reply.command_digest == unmap.command_digest
                    })
                }
            };
        if !valid {
            state.phase = Phase::Unknown;
            return Err(Error::Unknown);
        }
        state.pending = None;
        if operation == wire::MAP {
            state.mapped[device] = Some(reply);
        }
        if operation == wire::UNMAP {
            state.unmapped[device] = Some(reply);
        }
        Ok(reply)
    }
    fn prepare(&self, io: &mut impl Io) -> Result<(), Error> {
        {
            let mut state = self.state.lock();
            if state.phase != Phase::Reserved {
                return Err(Error::Replay);
            }
            state.phase = Phase::Preparing;
        }
        let rights = abi::syscall::UnmappedRamModeV1::Shared.rights();
        for device in 0..self.region_count {
            self.begin(Phase::Preparing, Step::Allocate(device))?;
            let allocated = io.allocate(PAGES);
            self.state.lock().allocation[device] = Some(allocated);
            let first = u32::try_from(allocated).ok().filter(|first| {
                *first != 0
                    && *first >> 28 == 0
                    && first
                        .checked_add(PAGES as u32 - 1)
                        .is_some_and(|last| last >> 28 == 0)
            });
            let Some(first) = first else {
                return Err(self.fail());
            };
            let overlaps = {
                let state = self.state.lock();
                state.allocation[..device].iter().flatten().any(|old| {
                    u64::from(first) < *old as u64 + PAGES as u64
                        && (*old as u64) < u64::from(first) + PAGES as u64
                })
            };
            if overlaps {
                return Err(self.fail());
            }
            self.finish(device, 0)?;
            for page in 0..PAGES {
                let ordinal = device * PAGES + page;
                self.begin(Phase::Preparing, Step::Claim(ordinal))?;
                let mut output = self.claims[ordinal].lock();
                let resource = first + page as u32;
                let status = io.claim(resource, rights, &mut output);
                self.state.lock().status[self.region_count + ordinal] = Some(status);
                if status != 0
                    || output.validate() != Ok(ClaimDispositionV1::AlreadyOwnedByCaller)
                    || output.capability.res_id != resource
                    || output.capability.rights != rights
                {
                    return Err(self.fail());
                }
                let cap = output.capability;
                drop(output);
                {
                    let mut state = self.state.lock();
                    state.caps[device].push(cap);
                    state.pending = None;
                }
                self.begin(Phase::Preparing, Step::Project(ordinal))?;
                let status = io.project(&cap, self.cpu_base(device) + page as u64 * 4096);
                self.finish(5 * self.region_count + ordinal, status)?;
            }
            self.map_call(device, wire::MAP, io)?;
        }
        let mut state = self.state.lock();
        state.phase = Phase::Ready;
        Ok(())
    }
    fn retire(&self, io: &mut impl Io) -> Result<(), Error> {
        {
            let mut state = self.state.lock();
            if state.phase == Phase::Retired {
                return Ok(());
            }
            if state.phase != Phase::Ready || state.pending.is_some() {
                return Err(Error::Unknown);
            }
            state.phase = Phase::Retiring;
        }
        for device in 0..self.region_count {
            self.map_call(device, wire::UNMAP, io)?;
            self.map_call(device, wire::RETIRE, io)?;
            let request = CpuMappingRequest::unmap(self.cpu_base(device), PAGES)
                .ok_or_else(|| self.fail())?;
            {
                let mut state = self.state.lock();
                if state.cpu_unmaps[device].is_some() {
                    return Err(Error::Replay);
                }
                state.cpu_unmaps[device] = Some(request);
            }
            self.begin(Phase::Retiring, Step::CpuUnmap(device))?;
            let mut output = self.cpu_outputs[device].lock();
            let status = io.cpu_mapping(&request, &mut output);
            self.state.lock().status[16 * self.region_count + device] = Some(status);
            if status != 0 || !super::endpoint_cpu_mapping::result_ok(&output) {
                return Err(self.fail());
            }
            self.state.lock().pending = None;
            drop(output);
            for page in 0..PAGES {
                let ordinal = device * PAGES + page;
                self.begin(Phase::Retiring, Step::Revoke(ordinal))?;
                let cap = self.state.lock().caps[device][page];
                let status = io.revoke(&cap);
                self.finish(12 * self.region_count + ordinal, status)?;
            }
        }
        self.state.lock().phase = Phase::Retired;
        Ok(())
    }
}

#[cfg(all(target_arch = "aarch64", target_os = "none"))]
pub(super) struct Native;
#[cfg(all(target_arch = "aarch64", target_os = "none"))]
impl Io for Native {
    fn allocate(&mut self, count: usize) -> isize {
        unsafe {
            kagiroi_rt::sys::raw_syscall3(
                abi::syscall::SYS_EXO_ALLOC_UNMAPPED_RAM_V1,
                count,
                abi::syscall::UnmappedRamModeV1::Shared as usize,
                0,
            )
        }
    }
    fn claim(&mut self, resource: u32, rights: u32, output: &mut ClaimReceiptV1) -> isize {
        unsafe {
            kagiroi_rt::sys::raw_syscall3(
                abi::syscall::SYS_EXO_CLAIM,
                resource as usize,
                rights as usize,
                output as *mut _ as usize,
            )
        }
    }
    fn project(&mut self, cap: &CapToken, address: u64) -> isize {
        unsafe {
            kagiroi_rt::sys::raw_syscall6(kagiroi_rt::sys::Syscall6Args::new(
                abi::syscall::SYS_EXO_PAGE_MAP,
                0,
                cap as *const _ as usize,
                address as usize,
                3,
                0,
                0,
            ))
        }
    }
    fn mapping(
        &mut self,
        request: &wire::MappingRequest,
        output: &mut [u8; wire::MappingReply::WIRE_BYTES],
    ) -> isize {
        unsafe {
            kagiroi_rt::sys::raw_syscall3(
                abi::syscall::SYS_EXO_IOMMU_ACTIVATION_MAPPING_V2,
                request as *const _ as usize,
                output.as_mut_ptr() as usize,
                0,
            )
        }
    }
    fn cpu_mapping(
        &mut self,
        request: &CpuMappingRequest,
        output: &mut abi::maptx::MapTxResultV1,
    ) -> isize {
        super::endpoint_cpu_mapping::invoke(request, output)
    }
    fn revoke(&mut self, cap: &CapToken) -> isize {
        unsafe {
            kagiroi_rt::sys::raw_syscall6(kagiroi_rt::sys::Syscall6Args::new(
                abi::syscall::SYS_EXO_REVOKE,
                cap as *const _ as usize,
                0,
                0,
                0,
                0,
                0,
            ))
        }
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    fn cap(n: u32) -> CapToken {
        CapToken {
            res_id: 0xf0000000 | n,
            rights: 3,
            mac: u64::from(n),
        }
    }
    fn scope() -> PreparedScope {
        let mut bindings = [CapToken::default(); wire::MAX_BINDINGS];
        bindings[0] = cap(100);
        bindings[1] = cap(101);
        PreparedScope {
            root: cap(1),
            nonce: 17,
            incarnation: 7,
            bindings,
            binding_count: 2,
        }
    }
    #[derive(Default)]
    pub(crate) struct Model {
        pub(crate) log: alloc::vec::Vec<Step>,
        fail: Option<Step>,
        panic: Option<Step>,
        allocated: usize,
        claimed: usize,
        projected: usize,
        revoked: usize,
        cpu_unmapped: [bool; MAX_REGIONS],
        bad_cpu_output: bool,
        bindings: [Option<CapToken>; MAX_REGIONS],
        cohort_indices: Option<[usize; MAX_REGIONS]>,
        alias: bool,
        bad_claim: bool,
        bad_reply: bool,
    }
    impl Model {
        pub(crate) fn single_gpu() -> Self {
            Self {
                cohort_indices: Some(core::array::from_fn(|slot| if slot == 0 { 2 } else { 0 })),
                ..Self::default()
            }
        }
        /// One region for the member at cohort `index`.
        pub(crate) fn selected(index: usize) -> Self {
            Self {
                cohort_indices: Some(core::array::from_fn(
                    |slot| if slot == 0 { index } else { 0 },
                )),
                ..Self::default()
            }
        }
        fn record(&mut self, step: Step) -> bool {
            self.log.push(step);
            self.fail == Some(step)
        }
        fn cohort_index(&self, local: usize) -> usize {
            self.cohort_indices.map_or(local, |indices| indices[local])
        }
    }
    impl Io for Model {
        fn allocate(&mut self, count: usize) -> isize {
            assert_eq!(count, PAGES);
            let device = self.allocated;
            self.allocated += 1;
            if self.record(Step::Allocate(device)) {
                return -abi::errno::EIO;
            }
            if self.alias {
                0x1000
            } else {
                0x1000 + device as isize * 0x1000
            }
        }
        fn claim(&mut self, resource: u32, rights: u32, output: &mut ClaimReceiptV1) -> isize {
            let page = self.claimed;
            self.claimed += 1;
            let step = Step::Claim(page);
            let status = if self.record(step) {
                -abi::errno::EIO
            } else {
                0
            };
            *output = ClaimReceiptV1::new(
                CapToken {
                    res_id: resource,
                    rights,
                    mac: u64::from(resource) + 7,
                },
                if self.bad_claim {
                    ClaimDispositionV1::NewlyAcquired
                } else {
                    ClaimDispositionV1::AlreadyOwnedByCaller
                },
            );
            if self.panic == Some(step) {
                panic!("modeled claim interruption");
            }
            status
        }
        fn project(&mut self, _: &CapToken, address: u64) -> isize {
            let page = self.projected;
            self.projected += 1;
            assert_eq!(
                address,
                BASE + self.cohort_index(page / PAGES) as u64 * STRIDE
                    + (page % PAGES) as u64 * 4096
            );
            if self.record(Step::Project(page)) {
                -abi::errno::EIO
            } else {
                0
            }
        }
        fn mapping(
            &mut self,
            request: &wire::MappingRequest,
            output: &mut [u8; wire::MappingReply::WIRE_BYTES],
        ) -> isize {
            assert!(request.canonical());
            let device = if let Some(index) = self
                .bindings
                .iter()
                .position(|b| *b == Some(request.binding))
            {
                index
            } else {
                assert_eq!(request.operation, wire::MAP);
                let index = self.bindings.iter().position(Option::is_none).unwrap();
                self.bindings[index] = Some(request.binding);
                index
            };
            assert!(device < MAX_REGIONS);
            let step = match request.operation {
                wire::MAP => Step::Map(device),
                wire::UNMAP => Step::Unmap(device),
                wire::RETIRE => Step::Retire(device),
                _ => panic!("fixed operation"),
            };
            let status = if self.record(step) {
                -abi::errno::EIO
            } else {
                0
            };
            let sequence = if request.operation == wire::MAP {
                1 + device as u64
            } else {
                5 + device as u64
            };
            let data = wire::MappingReply {
                operation: request.operation,
                nonce: if self.bad_reply { 18 } else { 17 },
                mapping: cap(200 + device as u32),
                iova: (0x1000 + device as u64 * 0x1000) * 4096,
                mapping_generation: 20 + device as u64,
                page_count: PAGES as u32,
                state: request.operation,
                backend_incarnation: 7,
                command_sequence: sequence,
                command_digest: [if request.operation == wire::MAP {
                    0x11
                } else {
                    0x22
                }; 32],
            };
            *output = data.encode();
            if self.panic == Some(step) {
                panic!("modeled mapping interruption");
            }
            status
        }
        fn cpu_mapping(
            &mut self,
            request: &CpuMappingRequest,
            output: &mut abi::maptx::MapTxResultV1,
        ) -> isize {
            assert_eq!(request.header.op_count, PAGES as u32);
            let address = request.ops[0].vaddr;
            let slot = ((address - BASE) / STRIDE) as usize;
            let device = (0..self.allocated)
                .find(|device| self.cohort_index(*device) == slot)
                .unwrap();
            for (page, op) in request.ops.iter().enumerate() {
                assert_eq!(
                    (
                        op.kind,
                        op.flags,
                        op.perm,
                        op.cap_res_id,
                        op.cap_rights,
                        op.cap_mac
                    ),
                    (abi::maptx::MAPTX_OP_UNMAP, 0, 0, 0, 0, 0)
                );
                assert_eq!(op.vaddr, BASE + slot as u64 * STRIDE + page as u64 * 4096);
            }
            *output = abi::maptx::MapTxResultV1 {
                version: 1,
                flags: 0,
                failed_index: abi::maptx::MAPTX_FAILED_INDEX_NONE,
                reason: 0,
            };
            if self.bad_cpu_output {
                output.failed_index = 0;
            }
            let step = Step::CpuUnmap(device);
            let failed = self.record(step);
            if self.panic == Some(step) {
                panic!("interrupted CPU unmap");
            }
            if failed {
                -abi::errno::EIO
            } else {
                self.cpu_unmapped[device] = true;
                0
            }
        }
        fn revoke(&mut self, _: &CapToken) -> isize {
            let page = self.revoked;
            assert!(self.cpu_unmapped[page / PAGES]);
            self.revoked += 1;
            if self.record(Step::Revoke(page)) {
                -abi::errno::EIO
            } else {
                0
            }
        }
    }
    fn full_scope() -> PreparedScope {
        let mut scope = scope();
        scope.bindings[2] = cap(102);
        scope.binding_count = 3;
        scope
    }
    #[test]
    fn gpu_region_selects_third_binding_without_truncating_full_cohort_or_aliasing_input_va() {
        let input = Manager::new();
        let mut input_io = Model::default();
        let input_views = input.prepare_with(full_scope(), &mut input_io).unwrap();
        assert_eq!(input_views.map(|view| view.cpu_base), [BASE, BASE + STRIDE]);
        assert_eq!(input.queue_material().unwrap().0, input_views);
        let gpu = Manager::new();
        let mut io = Model {
            cohort_indices: Some(core::array::from_fn(|slot| if slot == 0 { 2 } else { 0 })),
            ..Model::default()
        };
        let [view] = gpu
            .prepare_selected_with(full_scope(), [2], &mut io)
            .unwrap();
        assert_eq!(view.cpu_base, BASE + 2 * STRIDE);
        assert_eq!(io.log.len(), 10);
        assert_eq!(gpu.selected_material::<1>().unwrap().0, [view]);
        assert_eq!(gpu.selected_mappings::<1>().unwrap()[0].iova, view.iova);
        assert!(gpu.queue_material().is_err());
        let owner = gpu.owner.lock().as_ref().unwrap().clone();
        assert_eq!(owner.scope.binding_count, 3);
        assert_eq!(owner.scope.bindings[..3], full_scope().bindings[..3]);
        assert_eq!(owner.state.lock().requests[0].unwrap().binding, cap(102));
        gpu.retire_with(&mut io).unwrap();
        assert_eq!(io.log.len(), 17);
        assert!(gpu.can_retire());
        assert_eq!(
            owner.state.lock().cpu_unmaps[0].unwrap().ops[0].vaddr,
            view.cpu_base
        );
        assert_eq!(owner.state.lock().status[16], Some(0));
    }
    #[test]
    fn invalid_selected_indices_and_invalid_unselected_identity_have_no_owner_or_effect() {
        for selected in [[0, 0], [0, 3], [3, 1]] {
            let manager = Manager::new();
            let mut io = Model::default();
            assert_eq!(
                manager.prepare_selected_with(full_scope(), selected, &mut io),
                Err(Error::InvalidScope)
            );
            assert!(!manager.snapshot().present);
            assert!(io.log.is_empty());
        }
        for mutation in 0..5 {
            let manager = Manager::new();
            let mut io = Model::default();
            let mut scope = full_scope();
            match mutation {
                0 => scope.bindings[1] = CapToken::default(),
                1 => scope.bindings[1] = scope.bindings[2],
                2 => scope.bindings[1] = scope.root,
                3 => scope.binding_count = 4,
                4 => scope.root.mac = 0,
                _ => unreachable!(),
            }
            assert_eq!(
                manager.prepare_selected_with(scope, [2], &mut io),
                Err(Error::InvalidScope)
            );
            assert!(!manager.snapshot().present);
            assert!(io.log.is_empty());
        }
    }
    #[test]
    fn selected_gpu_failure_keeps_full_scope_and_pending_without_cleanup_or_replay() {
        let good = Manager::new();
        let mut model = Model {
            cohort_indices: Some(core::array::from_fn(|slot| if slot == 0 { 2 } else { 0 })),
            ..Model::default()
        };
        good.prepare_selected_with(full_scope(), [2], &mut model)
            .unwrap();
        good.retire_with(&mut model).unwrap();
        for (index, failed) in model.log.into_iter().enumerate() {
            let manager = Manager::new();
            let mut io = Model {
                cohort_indices: Some(core::array::from_fn(|slot| if slot == 0 { 2 } else { 0 })),
                ..Model::default()
            };
            if index < 10 {
                io.fail = Some(failed);
                assert!(
                    manager
                        .prepare_selected_with(full_scope(), [2], &mut io)
                        .is_err()
                );
            } else {
                manager
                    .prepare_selected_with(full_scope(), [2], &mut io)
                    .unwrap();
                io.fail = Some(failed);
                assert!(manager.retire_with(&mut io).is_err());
            }
            assert_eq!(io.log.len(), index + 1);
            let owner = manager.owner.lock().as_ref().unwrap().clone();
            assert_eq!(owner.scope.binding_count, 3);
            assert_eq!(owner.selection[0], 2);
            assert_eq!(manager.snapshot().pending, Some(failed));
            assert_eq!(manager.snapshot().phase, Some(Phase::Unknown));
            assert!(
                manager
                    .prepare_selected_with(full_scope(), [2], &mut io)
                    .is_err()
            );
            assert!(manager.retire_with(&mut io).is_err());
            assert_eq!(io.log.len(), index + 1);
        }
    }
    #[test]
    fn two_frozen_regions_prepare_once_and_retire_in_exact_order() {
        let manager = Manager::new();
        let mut io = Model::default();
        let view = manager.prepare_with(scope(), &mut io).unwrap();
        assert_eq!(view[0].cpu_base, BASE);
        assert_eq!(view[1].cpu_base, BASE + STRIDE);
        assert_ne!(view[0].iova, view[1].iova);
        assert_eq!(io.log.len(), 20);
        assert!(!manager.can_retire());
        let before = io.log.len();
        assert_eq!(manager.prepare_with(scope(), &mut io), Err(Error::Replay));
        assert_eq!(io.log.len(), before);
        manager.retire_with(&mut io).unwrap();
        assert_eq!(io.log.len(), 34);
        assert!(manager.can_retire());
        assert_eq!(
            &io.log[20..27],
            &[
                Step::Unmap(0),
                Step::Retire(0),
                Step::CpuUnmap(0),
                Step::Revoke(0),
                Step::Revoke(1),
                Step::Revoke(2),
                Step::Revoke(3)
            ]
        );
        manager.retire_with(&mut io).unwrap();
        assert_eq!(io.log.len(), 34);
    }
    #[test]
    fn every_preparation_failure_keeps_owner_and_stops_without_cleanup_or_replay() {
        let good = Manager::new();
        let mut model = Model::default();
        good.prepare_with(scope(), &mut model).unwrap();
        for (index, step) in model.log.into_iter().enumerate() {
            let manager = Manager::new();
            let mut io = Model {
                fail: Some(step),
                ..Model::default()
            };
            assert!(manager.prepare_with(scope(), &mut io).is_err());
            assert_eq!(io.log.len(), index + 1);
            assert_eq!(manager.snapshot().phase, Some(Phase::Unknown));
            assert_eq!(manager.snapshot().pending, Some(step));
            assert!(!manager.can_retire());
            let before = io.log.len();
            assert!(manager.prepare_with(scope(), &mut io).is_err());
            assert!(manager.retire_with(&mut io).is_err());
            assert_eq!(io.log.len(), before);
        }
    }
    #[test]
    fn partial_cpu_unmap_result_cannot_revoke_or_retry_the_original_frames() {
        let manager = Manager::new();
        let mut io = Model::default();
        manager.prepare_with(scope(), &mut io).unwrap();
        io.bad_cpu_output = true;
        assert_eq!(manager.retire_with(&mut io), Err(Error::Unknown));
        assert_eq!(manager.snapshot().pending, Some(Step::CpuUnmap(0)));
        assert_eq!(io.revoked, 0);
        let before = io.log.len();
        assert!(manager.retire_with(&mut io).is_err());
        assert_eq!(io.log.len(), before);
        let owner = manager.owner.lock().as_ref().unwrap().clone();
        assert!(owner.state.lock().cpu_unmaps[0].is_some());
        assert_eq!(owner.state.lock().status[32], Some(0));
    }
    #[test]
    fn every_retirement_failure_retains_pending_and_permits_no_later_effect() {
        let good = Manager::new();
        let mut model = Model::default();
        good.prepare_with(scope(), &mut model).unwrap();
        good.retire_with(&mut model).unwrap();
        for (index, step) in model.log[20..].iter().copied().enumerate() {
            let manager = Manager::new();
            let mut io = Model::default();
            manager.prepare_with(scope(), &mut io).unwrap();
            io.fail = Some(step);
            assert!(manager.retire_with(&mut io).is_err());
            assert_eq!(io.log.len(), 21 + index);
            assert_eq!(manager.snapshot().pending, Some(step));
            assert!(!manager.can_retire());
            let before = io.log.len();
            assert!(manager.retire_with(&mut io).is_err());
            assert_eq!(io.log.len(), before);
        }
    }
    #[test]
    fn invalid_claim_alias_and_wrong_mapping_data_never_publish_ready_view() {
        for mut io in [
            Model {
                bad_claim: true,
                ..Model::default()
            },
            Model {
                alias: true,
                ..Model::default()
            },
            Model {
                bad_reply: true,
                ..Model::default()
            },
        ] {
            let manager = Manager::new();
            assert!(manager.prepare_with(scope(), &mut io).is_err());
            assert_eq!(manager.snapshot().phase, Some(Phase::Unknown));
            assert!(!manager.proposal_allowed());
            assert!(manager.retire_with(&mut io).is_err());
        }
    }
    #[test]
    fn interruption_preserves_claim_and_mapping_cells_without_a_second_attempt() {
        use std::panic::{AssertUnwindSafe, catch_unwind};
        for step in [Step::Claim(0), Step::Map(0)] {
            let manager = Manager::new();
            let mut io = Model {
                panic: Some(step),
                ..Model::default()
            };
            assert!(
                catch_unwind(AssertUnwindSafe(|| manager.prepare_with(scope(), &mut io))).is_err()
            );
            assert_eq!(manager.snapshot().pending, Some(step));
            assert_eq!(manager.snapshot().phase, Some(Phase::Preparing));
            let owner = manager.owner.lock().as_ref().unwrap().clone();
            if step == Step::Claim(0) {
                assert!(owner.claims[0].lock().capability.mac != 0);
            } else {
                assert!(wire::MappingReply::decode(&owner.outputs[0].lock()).is_some());
            }
            let before = io.log.len();
            assert!(manager.prepare_with(scope(), &mut io).is_err());
            assert!(manager.retire_with(&mut io).is_err());
            assert_eq!(io.log.len(), before);
        }
    }
    #[test]
    fn no_attempt_has_no_cleanup_and_foreign_pair_count_is_rejected_before_effect() {
        let manager = Manager::new();
        let mut io = Model::default();
        manager.retire_with(&mut io).unwrap();
        assert!(io.log.is_empty());
        let mut wrong = scope();
        wrong.binding_count = 1;
        assert_eq!(
            manager.prepare_with(wrong, &mut io),
            Err(Error::InvalidScope)
        );
        assert!(io.log.is_empty());
    }
}
