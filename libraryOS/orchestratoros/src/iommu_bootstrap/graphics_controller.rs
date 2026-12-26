//! One-use Root-side preparation of one optional single-member class (the
//! GPU, then the block device), before activation freezes the complete
//! cohort. Metadata never substitutes for Kernel authentication.
use abi::{capability::CapToken, iommu_control as wire};
#[cfg(test)]
use libos_common::namespace_plan::IommuBindingGrantV2;
use spin::Mutex;

use super::endpoint_class::{EndpointClass, GRAPHICS, INPUT, NETWORK, STORAGE};

const MAX_ENDPOINTS: u32 = 128;
/// Members prepared before an optional member: the inputs and the GPU.
const MAX_PRIOR: usize = INPUT.count + GRAPHICS.count + STORAGE.count;
const MAX_CONTROL: u32 = MAX_ENDPOINTS + 3;
const MAX_CONFIG_READS: u32 = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Phase {
    Unstarted,
    Discovering,
    Absent,
    Opening,
    CreatingDomain,
    Attaching,
    ReadingTransport,
    Prepared,
    HandedOff,
    Quarantined,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Error {
    InvalidScope,
    Replay,
    InvalidReply,
    UnsupportedTopology,
    KernelStatus(isize),
    Transport(crate::virtio_pci_transport::Error),
}

#[derive(Clone, Copy)]
struct ScopeData {
    root: wire::Reply,
    /// Bindings of the members prepared earlier, in cohort order.
    members: [wire::Reply; MAX_PRIOR],
    member_count: usize,
    reserved: [u32; 1 + 3 * MAX_PRIOR],
}
/// Borrowed descriptive operands. The EndpointController reservation and actual
/// Kernel Root retain authority; copying these bytes grants nothing.
pub(super) struct RootScope {
    data: ScopeData,
}
impl RootScope {
    /// `resources` holds each earlier member's Endpoint, Domain and Binding
    /// replies in cohort order: both inputs, then the GPU when it was found.
    pub(super) fn new(root: wire::Reply, resources: &[wire::Reply]) -> Option<Self> {
        if !root.canonical()
            || root.kind != wire::KIND_ROOT
            || !wire::dma_binding_selector_v2_canonical(root.capability)
            || !(1..=MAX_ENDPOINTS).contains(&root.endpoint_count)
            || root.backend_incarnation == 0
            || resources.len() % 3 != 0
            || !(INPUT.count..=MAX_PRIOR).contains(&(resources.len() / 3))
        {
            return None;
        }
        let mut reserved = [0; 1 + 3 * MAX_PRIOR];
        reserved[0] = root.capability.res_id;
        for (index, item) in resources.iter().enumerate() {
            let kind = [wire::KIND_ENDPOINT, wire::KIND_DOMAIN, wire::KIND_BINDING][index % 3];
            let resource = item.capability.res_id;
            if !item.canonical()
                || item.kind != kind
                || !wire::dma_binding_selector_v2_canonical(item.capability)
                || item.backend_incarnation != root.backend_incarnation
                || item.endpoint_count != root.endpoint_count
                || reserved[..=index].contains(&resource)
            {
                return None;
            }
            reserved[index + 1] = item.capability.res_id;
        }
        let member_count = resources.len() / 3;
        let mut members = [wire::Reply::default(); MAX_PRIOR];
        for (slot, member) in members[..member_count].iter_mut().enumerate() {
            *member = resources[slot * 3 + 2];
        }
        let prior = &members[..member_count];
        if prior.iter().enumerate().any(|(i, b)| {
            b.binding_generation == 0
                || b.hardware_domain == 0
                || prior[..i].iter().any(|old| {
                    old.endpoint == b.endpoint || old.hardware_domain == b.hardware_domain
                })
        }) {
            return None;
        }
        Some(Self {
            data: ScopeData {
                root,
                members,
                member_count,
                reserved,
            },
        })
    }
}
impl ScopeData {
    fn same_inventory(&self, reply: &wire::Reply) -> bool {
        reply.canonical()
            && reply.backend_incarnation == self.root.backend_incarnation
            && reply.endpoint_count == self.root.endpoint_count
    }
    fn prior(&self) -> &[wire::Reply] {
        &self.members[..self.member_count]
    }
    fn matches(&self, root: &wire::Reply, members: &[wire::Reply]) -> bool {
        self.root.capability == root.capability
            && self.root.backend_incarnation == root.backend_incarnation
            && self.root.endpoint_count == root.endpoint_count
            && self.member_count == members.len()
            && self.prior().iter().zip(members).all(|(before, now)| {
                before.capability == now.capability
                    && before.endpoint == now.endpoint
                    && before.binding_generation == now.binding_generation
                    && before.hardware_domain == now.hardware_domain
                    && before.domain_generation == now.domain_generation
                    && before.endpoint_generation == now.endpoint_generation
            })
    }
}
#[derive(Clone, Copy)]
pub(super) struct Member {
    pub endpoint: wire::Reply,
    pub domain: wire::Reply,
    pub binding: wire::Reply,
    pub windows: crate::virtio_pci_transport::ModernWindows,
}
/// Produced once after every observation. No public constructor or Drop effect.
pub(super) struct Prepared {
    scope: ScopeData,
    member: Option<Member>,
}
impl Prepared {
    pub(super) fn matches(&self, root: &wire::Reply, members: &[wire::Reply]) -> bool {
        self.scope.matches(root, members)
    }
    pub(super) fn member(&self) -> Option<Member> {
        self.member
    }
}
pub(super) trait Port {
    fn control(&mut self, request: &wire::Request, output: &mut wire::Reply) -> isize;
    fn config(&mut self, request: &wire::Request, output: &mut wire::PciConfigReadV2) -> isize;
}
struct Owned {
    phase: Phase,
    scope: Option<ScopeData>,
    endpoint: Option<wire::Reply>,
    domain: Option<wire::Reply>,
    binding: Option<wire::Reply>,
    windows: Option<crate::virtio_pci_transport::ModernWindows>,
    commands: u32,
    config_reads: u32,
    pending: Option<wire::Request>,
    status: Option<isize>,
    observed: Option<wire::Reply>,
    config_observed: Option<wire::PciConfigReadV2>,
}
impl Owned {
    fn fresh_cap(&self, cap: CapToken) -> bool {
        let resource = cap.res_id;
        wire::dma_binding_selector_v2_canonical(cap)
            && self
                .scope
                .is_some_and(|scope| !scope.reserved.contains(&resource))
            && [self.endpoint, self.domain, self.binding]
                .into_iter()
                .flatten()
                .all(|item| item.capability.res_id != cap.res_id)
    }
}
pub(super) struct Controller {
    class: EndpointClass,
    profile: crate::virtio_pci_transport::Profile,
    owned: Mutex<Owned>,
    query_output: Mutex<wire::Reply>,
    effect_outputs: [Mutex<wire::Reply>; 3],
    config_output: Mutex<wire::PciConfigReadV2>,
}
const EMPTY_CONFIG: wire::PciConfigReadV2 = wire::PciConfigReadV2 {
    version: 0,
    size: 0,
    flags: 0,
    endpoint: 0,
    endpoint_resource: 0,
    endpoint_generation: 0,
    offset: 0,
    value: 0,
};
const EMPTY_REPLY: wire::Reply = wire::Reply {
    version: wire::VERSION,
    size: core::mem::size_of::<wire::Reply>() as u16,
    kind: 0,
    endpoint: 0,
    hardware_domain: 0,
    capability: CapToken {
        res_id: 0,
        rights: 0,
        mac: 0,
    },
    endpoint_generation: 0,
    domain_generation: 0,
    binding_generation: 0,
    vendor_id: 0,
    device_id: 0,
    bus: 0,
    device: 0,
    function: 0,
    reserved0: 0,
    flags: 0,
    endpoint_count: 0,
    backend_incarnation: 0,
};
impl Controller {
    /// The GPU row's preparation.
    pub(super) const fn graphics() -> Self {
        Self::new(GRAPHICS, crate::virtio_pci_transport::GPU)
    }
    /// The block-device row's preparation, after the GPU's.
    pub(super) const fn storage() -> Self {
        Self::new(STORAGE, crate::virtio_pci_transport::BLOCK)
    }
    pub(super) const fn network() -> Self {
        Self::new(NETWORK, crate::virtio_pci_transport::NET)
    }
    const fn new(class: EndpointClass, profile: crate::virtio_pci_transport::Profile) -> Self {
        Self {
            class,
            profile,
            owned: Mutex::new(Owned {
                phase: Phase::Unstarted,
                scope: None,
                endpoint: None,
                domain: None,
                binding: None,
                windows: None,
                commands: 0,
                config_reads: 0,
                pending: None,
                status: None,
                observed: None,
                config_observed: None,
            }),
            query_output: Mutex::new(EMPTY_REPLY),
            effect_outputs: [const { Mutex::new(EMPTY_REPLY) }; 3],
            config_output: Mutex::new(EMPTY_CONFIG),
        }
    }
    fn quarantine(&self, error: Error) -> Error {
        self.owned.lock().phase = Phase::Quarantined;
        error
    }
    fn control(
        &self,
        request: wire::Request,
        output: &Mutex<wire::Reply>,
        port: &mut impl Port,
        valid: impl FnOnce(&wire::Reply, &Owned) -> bool,
    ) -> Result<wire::Reply, Error> {
        {
            let mut owned = self.owned.lock();
            if !matches!(
                owned.phase,
                Phase::Discovering | Phase::Opening | Phase::CreatingDomain | Phase::Attaching
            ) || owned.pending.is_some()
                || owned.commands >= MAX_CONTROL
                || !request.canonical()
            {
                return Err(Error::Replay);
            }
            owned.commands += 1;
            owned.pending = Some(request);
            owned.status = None;
        }
        // The stable output remains owned even when the port unwinds. No owner
        // state lock crosses a syscall; attempted/pending precedes the effect.
        let mut output = output.lock();
        *output = wire::Reply::empty();
        let status = port.control(&request, &mut output);
        let reply = *output;
        drop(output);
        let mut owned = self.owned.lock();
        owned.status = Some(status);
        owned.observed = Some(reply);
        if status != 0
            || !owned
                .scope
                .is_some_and(|scope| scope.same_inventory(&reply))
            || !valid(&reply, &owned)
        {
            owned.phase = Phase::Quarantined;
            return Err(if status != 0 {
                Error::KernelStatus(status)
            } else {
                Error::InvalidReply
            });
        }
        owned.pending = None;
        Ok(reply)
    }
    pub(super) fn prepare_with(&self, scope: RootScope, port: &mut impl Port) -> Result<(), Error> {
        {
            let mut owned = self.owned.lock();
            if owned.phase != Phase::Unstarted {
                return Err(Error::Replay);
            }
            owned.scope = Some(scope.data);
            owned.phase = Phase::Discovering;
        }
        let root = scope.data.root;
        let mut found: Option<(u32, wire::Reply)> = None;
        for index in 0..root.endpoint_count {
            let mut request = wire::Request::new(wire::QUERY_ENDPOINT);
            request.root = root.capability;
            request.index = index;
            let reply = self.control(request, &self.query_output, port, |reply, _| {
                reply.kind == wire::KIND_ENDPOINT && reply.capability == CapToken::default()
            })?;
            if !self.class.matches(reply.vendor_id, reply.device_id) {
                continue;
            }
            if reply.device >= 32
                || reply.function >= 8
                || reply.endpoint
                    != (u32::from(reply.bus) << 8
                        | u32::from(reply.device) << 3
                        | u32::from(reply.function))
            {
                return Err(self.quarantine(Error::InvalidReply));
            }
            if found.replace((index, reply)).is_some() {
                return Err(self.quarantine(Error::UnsupportedTopology));
            }
        }
        let Some((index, description)) = found else {
            self.owned.lock().phase = Phase::Absent;
            return Ok(());
        };
        self.owned.lock().phase = Phase::Opening;
        let mut request = wire::Request::new(wire::OPEN_ENDPOINT);
        request.root = root.capability;
        request.index = index;
        let endpoint = self.control(request, &self.effect_outputs[0], port, |reply, owned| {
            reply.kind == wire::KIND_ENDPOINT
                && owned.fresh_cap(reply.capability)
                && reply.endpoint_generation != 0
                && reply.endpoint == description.endpoint
                && (reply.bus, reply.device, reply.function)
                    == (description.bus, description.device, description.function)
                && (reply.vendor_id, reply.device_id)
                    == (description.vendor_id, description.device_id)
        })?;
        {
            let mut owned = self.owned.lock();
            owned.endpoint = Some(endpoint);
            owned.phase = Phase::CreatingDomain;
        }
        let mut request = wire::Request::new(wire::CREATE_DOMAIN);
        request.root = root.capability;
        let domain = self.control(request, &self.effect_outputs[1], port, |reply, owned| {
            reply.kind == wire::KIND_DOMAIN
                && owned.fresh_cap(reply.capability)
                && reply.domain_generation != 0
                && reply.hardware_domain != 0
                && scope
                    .data
                    .prior()
                    .iter()
                    .all(|member| member.hardware_domain != reply.hardware_domain)
        })?;
        {
            let mut owned = self.owned.lock();
            owned.domain = Some(domain);
            owned.phase = Phase::Attaching;
        }
        let mut request = wire::Request::new(wire::ATTACH);
        request.root = root.capability;
        request.first = endpoint.capability;
        request.second = domain.capability;
        let binding = self.control(request, &self.effect_outputs[2], port, |reply, owned| {
            reply.kind == wire::KIND_BINDING
                && owned.fresh_cap(reply.capability)
                && reply.binding_generation != 0
                && reply.endpoint == endpoint.endpoint
                && reply.endpoint_generation == endpoint.endpoint_generation
                && reply.hardware_domain == domain.hardware_domain
                && reply.domain_generation == domain.domain_generation
        })?;
        {
            let mut owned = self.owned.lock();
            owned.binding = Some(binding);
            owned.phase = Phase::ReadingTransport;
        }
        let windows = crate::virtio_pci_transport::discover(self.profile, |offset| {
            self.read_config(root.capability, endpoint, offset, port)
        })
        .and_then(|windows| {
            windows.projection_plan()?;
            Ok(windows)
        })
        .map_err(|error| self.quarantine(Error::Transport(error)))?;
        let mut owned = self.owned.lock();
        owned.windows = Some(windows);
        owned.phase = Phase::Prepared;
        Ok(())
    }
    fn read_config(
        &self,
        root: CapToken,
        endpoint: wire::Reply,
        offset: u16,
        port: &mut impl Port,
    ) -> Result<u32, crate::virtio_pci_transport::Error> {
        use crate::virtio_pci_transport::Error as E;
        let mut request = wire::Request::new(wire::READ_PCI_CONFIG);
        request.root = root;
        request.first = endpoint.capability;
        request.index = u32::from(offset);
        {
            let mut owned = self.owned.lock();
            if owned.phase != Phase::ReadingTransport
                || owned.pending.is_some()
                || owned.config_reads >= MAX_CONFIG_READS
                || offset > 252
                || offset % 4 != 0
            {
                return Err(E::ReadUnknown);
            }
            owned.config_reads += 1;
            owned.pending = Some(request);
            owned.status = None;
        }
        let mut output = self.config_output.lock();
        *output = EMPTY_CONFIG;
        let status = port.config(&request, &mut output);
        let reply = *output;
        drop(output);
        let mut owned = self.owned.lock();
        owned.status = Some(status);
        owned.config_observed = Some(reply);
        if status != 0
            || !reply.canonical()
            || reply.endpoint != endpoint.endpoint
            || reply.endpoint_resource != endpoint.capability.res_id
            || reply.endpoint_generation != endpoint.endpoint_generation
            || reply.offset != request.index
        {
            owned.phase = Phase::Quarantined;
            return Err(E::ReadUnknown);
        }
        owned.pending = None;
        Ok(reply.value)
    }
    pub(super) fn take_prepared(&self) -> Result<Prepared, Error> {
        let mut owned = self.owned.lock();
        if owned.pending.is_some() || !matches!(owned.phase, Phase::Prepared | Phase::Absent) {
            return Err(Error::Replay);
        }
        let scope = owned.scope.ok_or(Error::InvalidScope)?;
        let member = if owned.phase == Phase::Absent {
            None
        } else {
            Some(Member {
                endpoint: owned.endpoint.ok_or(Error::InvalidScope)?,
                domain: owned.domain.ok_or(Error::InvalidScope)?,
                binding: owned.binding.ok_or(Error::InvalidScope)?,
                windows: owned.windows.ok_or(Error::InvalidScope)?,
            })
        };
        owned.phase = Phase::HandedOff;
        Ok(Prepared { scope, member })
    }
    #[cfg(test)]
    pub(super) fn binding_proposal(&self) -> Result<Option<IommuBindingGrantV2>, Error> {
        let owned = self.owned.lock();
        if owned.phase == Phase::Absent {
            return Ok(None);
        }
        if !matches!(owned.phase, Phase::Prepared | Phase::HandedOff) || owned.pending.is_some() {
            return Err(Error::Replay);
        }
        owned
            .binding
            .map(|reply| {
                IommuBindingGrantV2::from_binding_reply(
                    owned.scope.unwrap().root.capability,
                    &reply,
                    self.class.purpose,
                )
                .ok_or(Error::InvalidReply)
            })
            .transpose()
    }
}

pub(super) struct Native;
impl Port for Native {
    fn control(&mut self, request: &wire::Request, output: &mut wire::Reply) -> isize {
        native_control(request, output as *mut _ as usize)
    }
    fn config(&mut self, request: &wire::Request, output: &mut wire::PciConfigReadV2) -> isize {
        native_control(request, output as *mut _ as usize)
    }
}
fn native_control(request: &wire::Request, output: usize) -> isize {
    #[cfg(all(target_arch = "aarch64", target_os = "none"))]
    {
        unsafe {
            kagiroi_rt::sys::raw_syscall3(
                abi::syscall::SYS_EXO_IOMMU_CONTROL_V2,
                request as *const _ as usize,
                output,
                0,
            )
        }
    }
    #[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
    {
        let _ = (request, output);
        -abi::errno::ENOSYS
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::super::endpoint_controller::tests::ModelKernel;
    use super::super::endpoint_controller::{EndpointController, State};
    use super::*;
    use alloc::vec::Vec;
    use std::panic::{AssertUnwindSafe, catch_unwind};

    // Host-only ports exercise production custody. These replies authenticate
    // no Kernel cap, physical GPU, activation or DMA.
    pub(crate) struct Model {
        pub(crate) kernel: ModelKernel,
        controls: Vec<u32>,
        fault: Option<u32>,
        unwind: bool,
        device_len: u32,
        query_cap: bool,
    }
    pub(crate) fn fixture(devices: &[bool]) -> (EndpointController, Model) {
        let ids: Vec<u16> = devices
            .iter()
            .map(|input| if *input { 0x1052 } else { 0x1050 })
            .collect();
        fixture_ids(&ids)
    }
    /// Inventory by device id: 0x1052 input, 0x1050 GPU, 0x1042 block.
    pub(crate) fn fixture_ids(devices: &[u16]) -> (EndpointController, Model) {
        let input = EndpointController::new();
        let mut kernel = ModelKernel::with_device_ids(devices);
        input.prepare(|r| kernel.invoke(r)).unwrap();
        input.prepare_transport(|r| kernel.read_config(r)).unwrap();
        (
            input,
            Model {
                kernel,
                controls: Vec::new(),
                fault: None,
                unwind: false,
                device_len: 16,
                query_cap: false,
            },
        )
    }
    fn config_value(offset: u32, device_len: u32, device_id: u16) -> u32 {
        match offset {
            0 => u32::from(device_id) << 16 | 0x1af4,
            4 => 0x0010_0000,
            0x34 => 0x40,
            0x40 => 1 << 24 | 16 << 16 | 0x50 << 8 | 9,
            0x44 => 4,
            0x48 => 0,
            0x4c => 56,
            0x50 => 2 << 24 | 20 << 16 | 0x64 << 8 | 9,
            0x54 => 4,
            0x58 => 0x1000,
            0x5c => 128,
            0x60 => 4,
            0x64 => 3 << 24 | 16 << 16 | 0x74 << 8 | 9,
            0x68 => 4,
            0x6c => 0x2000,
            0x70 => 1,
            0x74 => 4 << 24 | 16 << 16 | 9,
            0x78 => 4,
            0x7c => 0x3000,
            0x80 => device_len,
            _ => panic!("unplanned metadata read"),
        }
    }
    impl Port for Model {
        fn control(&mut self, request: &wire::Request, output: &mut wire::Reply) -> isize {
            self.controls.push(request.operation);
            let result = self.kernel.invoke(request);
            *output = result.reply;
            if self.query_cap && request.operation == wire::QUERY_ENDPOINT {
                output.capability = CapToken {
                    res_id: 0xf000_0399,
                    rights: wire::RIGHTS,
                    mac: 19,
                };
            }
            if self.fault == Some(request.operation) {
                if self.unwind {
                    panic!("effect output retained across unwind");
                }
                return -abi::errno::EIO;
            }
            result.status
        }
        fn config(&mut self, request: &wire::Request, output: &mut wire::PciConfigReadV2) -> isize {
            assert_eq!(request.operation, wire::READ_PCI_CONFIG);
            let index = request.first.res_id - 0xf000_0100;
            let device_id = self.kernel.device_id(index as usize);
            *output = wire::PciConfigReadV2 {
                version: wire::VERSION,
                size: core::mem::size_of::<wire::PciConfigReadV2>() as u16,
                flags: 0,
                endpoint: (3 + index) * 8,
                endpoint_resource: request.first.res_id,
                endpoint_generation: 10 + u64::from(index),
                offset: request.index,
                value: config_value(request.index, self.device_len, device_id),
            };
            0
        }
    }
    #[test]
    fn gpu_member_preparation_reserves_input_and_supplies_all_three_activation_bindings() {
        let (input, mut port) = fixture(&[true, true, false]);
        let scope = input.begin_graphics_preparation().unwrap();
        assert_eq!(input.snapshot().state, State::Preparing);
        assert!(
            input
                .prepare_activation_with(|_, _| panic!("GPU pending"))
                .is_err()
        );
        let graphics = Controller::graphics();
        graphics.prepare_with(scope, &mut port).unwrap();
        let proposal = graphics.binding_proposal().unwrap().unwrap();
        assert_eq!(proposal.purpose, abi::iommu_bootinfo::PURPOSE_DISPLAY);
        assert_eq!(proposal.endpoint, 40);
        assert_eq!(proposal.hardware_domain, 102);
        assert_eq!(
            port.controls,
            [
                wire::QUERY_ENDPOINT,
                wire::QUERY_ENDPOINT,
                wire::QUERY_ENDPOINT,
                wire::OPEN_ENDPOINT,
                wire::CREATE_DOMAIN,
                wire::ATTACH
            ]
        );
        input
            .finish_graphics_preparation(graphics.take_prepared().unwrap())
            .unwrap();
        assert!(graphics.take_prepared().is_err());
        assert!(input.begin_graphics_preparation().is_err());
        assert_eq!(input.snapshot().bindings_retained, 3);
        let mut plan = libos_common::namespace_plan::NamespaceProvisioningPlan::root();
        plan.select_bootstrap_reserved_target(libos_common::spawn_policy::DISPLAYOS_PID)
            .unwrap();
        input.append_display_plan(&mut plan).unwrap();
        assert_eq!(plan.iommu_bindings().len(), 3);
        assert_eq!(
            super::super::display_input_bindings(&plan).unwrap().len(),
            2
        );
        assert!(
            input
                .prepare_activation_with(|request, _| {
                    assert!(request.canonical());
                    assert_eq!(request.binding_count, 3);
                    let gpu = request.bindings[2];
                    assert_eq!(gpu, proposal.binding);
                    -abi::errno::EIO // No modeled activation success/authority is claimed.
                })
                .is_err()
        );
        assert!(
            input
                .retire_with(|_| panic!("unknown activation retains all3"))
                .is_err()
        );
    }
    #[test]
    fn complete_three_member_retirement_has_thirteen_exact_effects_and_each_unknown_keeps_prefix() {
        for failure in 0..=13 {
            let (input, mut port) = fixture(&[true, true, false]);
            input
                .prepare_graphics_with(&Controller::graphics(), &mut port)
                .unwrap();
            let mut calls = Vec::new();
            let result = input.retire_with(|request| {
                calls.push(*request);
                let mut output = port.kernel.invoke(request);
                if calls.len() == failure + 1 {
                    output.status = -abi::errno::EIO;
                }
                output
            });
            if failure == 13 {
                result.unwrap();
                assert_eq!(calls.len(), 13);
                assert_eq!(input.snapshot().state, State::Retired);
                assert_eq!(input.snapshot().bindings_retained, 0);
                assert_eq!({ calls[0].first.res_id }, 0xf0000302);
                assert_eq!({ calls[4].first.res_id }, 0xf0000301);
                assert_eq!({ calls[8].first.res_id }, 0xf0000300);
                assert_eq!({ calls[12].first.res_id }, 0xf0000001);
            } else {
                assert!(result.is_err());
                assert_eq!(calls.len(), failure + 1);
                assert_eq!(input.snapshot().state, State::Quarantined);
                assert!(input.snapshot().pending_operation.is_some());
                assert!(
                    input
                        .retire_with(|_| panic!("unknown retirement replay"))
                        .is_err()
                );
                assert_eq!(calls.len(), failure + 1);
            }
        }
    }
    #[test]
    fn each_gpu_effect_error_or_unwind_retains_raw_output_prefix_and_denies_replay() {
        for (slot, operation) in [wire::OPEN_ENDPOINT, wire::CREATE_DOMAIN, wire::ATTACH]
            .into_iter()
            .enumerate()
        {
            for unwind in [false, true] {
                let (input, mut port) = fixture(&[true, true, false]);
                let scope = input.begin_graphics_preparation().unwrap();
                let graphics = Controller::graphics();
                port.fault = Some(operation);
                port.unwind = unwind;
                let result =
                    catch_unwind(AssertUnwindSafe(|| graphics.prepare_with(scope, &mut port)));
                if unwind {
                    assert!(result.is_err());
                } else {
                    assert!(matches!(result, Ok(Err(Error::KernelStatus(_)))));
                }
                let raw = *graphics.effect_outputs[slot].lock();
                let resource = raw.capability.res_id;
                assert_ne!(resource, 0);
                let owned = graphics.owned.lock();
                assert_eq!(owned.pending.map(|r| r.operation), Some(operation));
                assert_eq!(owned.endpoint.is_some(), slot > 0);
                assert_eq!(owned.domain.is_some(), slot > 1);
                if !unwind {
                    assert_eq!(owned.phase, Phase::Quarantined);
                    assert_eq!(owned.status, Some(-abi::errno::EIO));
                }
                drop(owned);
                assert!(graphics.take_prepared().is_err());
                assert!(graphics.binding_proposal().is_err());
                assert!(
                    input
                        .prepare_activation_with(|_, _| panic!("unresolved GPU"))
                        .is_err()
                );
                assert!(input.begin_graphics_preparation().is_err());
                assert!(
                    port.controls
                        .iter()
                        .all(|op| !matches!(*op, wire::DETACH | wire::RELEASE))
                );
            }
        }
    }
    #[test]
    fn multiple_gpu_endpoints_or_short_gpu_config_never_publish_prepared_member() {
        let (input, mut port) = fixture(&[true, true, false, false]);
        let graphics = Controller::graphics();
        assert_eq!(
            graphics.prepare_with(input.begin_graphics_preparation().unwrap(), &mut port),
            Err(Error::UnsupportedTopology)
        );
        assert!(port.controls.iter().all(|op| *op == wire::QUERY_ENDPOINT));
        assert!(graphics.take_prepared().is_err());
        for length in [0, 1, 15] {
            let (input, mut port) = fixture(&[true, true, false]);
            port.device_len = length;
            let graphics = Controller::graphics();
            assert!(matches!(
                graphics.prepare_with(input.begin_graphics_preparation().unwrap(), &mut port),
                Err(Error::Transport(_))
            ));
            let owned = graphics.owned.lock();
            assert!(owned.binding.is_some());
            assert!(owned.windows.is_none());
            assert_eq!(owned.phase, Phase::Quarantined);
            drop(owned);
            assert!(graphics.take_prepared().is_err());
            assert!(
                input
                    .prepare_activation_with(|_, _| panic!("unvalidated transport"))
                    .is_err()
            );
        }
    }
    #[test]
    fn changed_root_or_input_generation_rejects_gpu_handoff_before_activation() {
        for change_root in [false, true] {
            let (input, mut port) = fixture(&[true, true, false]);
            let graphics = Controller::graphics();
            graphics
                .prepare_with(input.begin_graphics_preparation().unwrap(), &mut port)
                .unwrap();
            let mut prepared = graphics.take_prepared().unwrap();
            if change_root {
                prepared.scope.root.capability.mac += 1;
            } else {
                prepared.scope.members[0].binding_generation += 1;
            }
            assert_eq!(
                input.finish_graphics_preparation(prepared),
                Err(super::super::endpoint_controller::Error::InvalidPlan)
            );
            assert_eq!(input.snapshot().state, State::Quarantined);
            assert!(
                input
                    .prepare_activation_with(|_, _| panic!("changed scope"))
                    .is_err()
            );
        }
    }
    #[test]
    fn nonzero_query_cap_is_retained_without_open_or_following_query() {
        let (input, mut port) = fixture(&[true, true, false]);
        port.query_cap = true;
        let graphics = Controller::graphics();
        assert_eq!(
            graphics.prepare_with(input.begin_graphics_preparation().unwrap(), &mut port),
            Err(Error::InvalidReply)
        );
        assert_eq!(port.controls, [wire::QUERY_ENDPOINT]);
        let resource = graphics.query_output.lock().capability.res_id;
        assert_eq!(resource, 0xf000_0399);
        let owned = graphics.owned.lock();
        assert_eq!(owned.phase, Phase::Quarantined);
        assert_eq!(
            owned.pending.map(|r| r.operation),
            Some(wire::QUERY_ENDPOINT)
        );
        assert!(owned.endpoint.is_none() && owned.domain.is_none() && owned.binding.is_none());
        drop(owned);
        assert!(graphics.take_prepared().is_err());
        assert!(
            input
                .prepare_activation_with(|_, _| panic!("untrusted query cap"))
                .is_err()
        );
    }
    #[test]
    fn host_native_port_rejects_before_mutating_any_output() {
        #[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
        {
            let (input, _) = fixture(&[true, true, false]);
            let scope = input.begin_graphics_preparation().unwrap();
            let mut request = wire::Request::new(wire::QUERY_ENDPOINT);
            request.root = scope.data.root.capability;
            let mut native = Native;
            let mut reply = wire::Reply::empty();
            let before = reply;
            assert_eq!(native.control(&request, &mut reply), -abi::errno::ENOSYS);
            assert!(reply == before);
            request.operation = wire::READ_PCI_CONFIG;
            let mut output = EMPTY_CONFIG;
            assert_eq!(native.config(&request, &mut output), -abi::errno::ENOSYS);
            assert_eq!(output.version, 0);
            assert_eq!(output.value, 0);
        }
    }
}
