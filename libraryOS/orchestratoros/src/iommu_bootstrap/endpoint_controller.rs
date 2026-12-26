//! Orchestrator policy and retained operands; Kernel alone authenticates them.
use abi::capability::CapToken;
use abi::iommu_control as wire;
use libos_common::namespace_plan::{IommuBindingGrantV2, NamespaceProvisioningPlan};
use spin::Mutex;

use super::endpoint_class::{EndpointClass, GRAPHICS, INPUT, NETWORK, STORAGE};

fn singleton_transport_entry<const PURPOSE: u32>(
    endpoint: wire::Reply,
    binding: IommuBindingGrantV2,
    projection: crate::virtio_pci_transport::ProjectionPlan,
    windows: crate::virtio_pci_transport::ModernWindows,
    slot: usize,
) -> Result<abi::virtio_pci_bootinfo::PciTransportEntryV1<PURPOSE>, Error> {
    let offset = |value| u32::try_from(value).map_err(|_| Error::InvalidPlan);
    let entry = abi::virtio_pci_bootinfo::PciTransportEntryV1 {
        binding: binding.binding,
        endpoint: endpoint.endpoint,
        endpoint_resource: endpoint.capability.res_id,
        endpoint_incarnation: endpoint.endpoint_generation,
        virtual_start: super::input_projection::virtual_start_for_slot(slot)
            .ok_or(Error::InvalidPlan)?,
        byte_len: offset(projection.byte_len)?,
        common_offset: offset(projection.common)?,
        common_len: windows.common.len,
        notify_offset: offset(projection.notify)?,
        notify_len: windows.notify.len,
        notify_multiplier: windows.notify.notify_multiplier,
        isr_offset: offset(projection.isr)?,
        isr_len: windows.isr.len,
        device_offset: offset(projection.device)?,
        device_len: windows.device.len,
    };
    entry.canonical().then_some(entry).ok_or(Error::InvalidPlan)
}

const MAX_ENDPOINTS: u32 = 128;
const MAX_COMMANDS: u32 = MAX_ENDPOINTS + 8;
const MAX_CONFIG_READS: u32 = 2 * 64;
// Private reactor suspension token, never a Kernel status or published verdict.
pub(super) const PENDING: isize = isize::MIN;
/// Semantic step IDs stay stable. A denied probe permanently appends to the
/// shared fault ledger, so every no-fault positive window must precede it.
/// The block device's steps (24..=28) were added after the others: its queue
/// and device follow the GPU's, its positive window follows the GPU's and
/// precedes the denied window, and its RAM retires after the GPU's.
pub(super) fn next_receiver_preflight_step(step: u8) -> Option<u8> {
    match step {
        5 => Some(STORAGE_QUEUE_STEP),
        STORAGE_QUEUE_STEP => Some(STORAGE_DEVICE_STEP),
        STORAGE_DEVICE_STEP => Some(NETWORK_QUEUE_STEP),
        NETWORK_QUEUE_STEP => Some(NETWORK_DEVICE_STEP),
        NETWORK_DEVICE_STEP => Some(6),
        10 => Some(15),
        16 => Some(STORAGE_LEASE_STEP),
        STORAGE_LEASE_STEP => Some(STORAGE_POSITIVE_STEP),
        STORAGE_POSITIVE_STEP => Some(NETWORK_LEASE_STEP),
        NETWORK_LEASE_STEP => Some(NETWORK_POSITIVE_STEP),
        NETWORK_POSITIVE_STEP => Some(11),
        14 => Some(17),
        19 => Some(STORAGE_RAM_STEP),
        STORAGE_RAM_STEP => Some(NETWORK_RAM_STEP),
        NETWORK_RAM_STEP => Some(20),
        23 => Some(RECEIVER_STEPS_END),
        0..=22 => Some(step + 1),
        _ => None,
    }
}
pub(super) const STORAGE_QUEUE_STEP: u8 = 24;
pub(super) const STORAGE_DEVICE_STEP: u8 = 25;
pub(super) const STORAGE_LEASE_STEP: u8 = 26;
pub(super) const STORAGE_POSITIVE_STEP: u8 = 27;
pub(super) const STORAGE_RAM_STEP: u8 = 28;
/// No step: the activation steps ended.
pub(super) const NETWORK_QUEUE_STEP: u8 = 29;
pub(super) const NETWORK_DEVICE_STEP: u8 = 30;
pub(super) const NETWORK_LEASE_STEP: u8 = 31;
pub(super) const NETWORK_POSITIVE_STEP: u8 = 32;
pub(super) const NETWORK_RAM_STEP: u8 = 33;
pub(super) const RECEIVER_STEPS_END: u8 = 34;
/// The receiver lease slot of the block device's MMIO window: after both
/// inputs and the GPU, whether or not a GPU was found.
pub(super) const STORAGE_RECEIVER_SLOT: usize = INPUT.count + GRAPHICS.count;
pub(super) const NETWORK_RECEIVER_SLOT: usize = STORAGE_RECEIVER_SLOT + STORAGE.count;

/// Why a found block device is not activatable. It is never treated as
/// proven while one of these holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StorageBlock {
    /// The device has one window, a positive one. The same Root cohort must
    /// also carry a denied window the Kernel accepted for another member.
    NoCohortDeniedWindow,
    /// Its GET_ID window has not completed and retired.
    PositiveIncomplete,
    /// The Kernel holds no commit of the activation.
    NotCommitted,
    /// The activation steps have not reported ready (ordinary DMA included).
    ActivationNotReady,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum State {
    Unstarted,
    AbiUnavailable,
    /// The advertised control ABI has no retained Kernel IOMMU runtime. Only
    /// an effect-free first ACQUIRE_ROOT ENOSYS reaches this state; it holds
    /// no capability, discovered no endpoint and makes no absence claim.
    IommuRuntimeUnavailable,
    Preparing,
    NoPciInput,
    UnsupportedTopology(u32),
    BindingsPrepared,
    Configuring,
    TransportPrepared,
    ActivationPreparing,
    RamPreparing,
    RamRetiring,
    ActivationCancelling,
    QueuePreparing,
    QueueStopping,
    QueueObserving,
    DevicePreparing,
    DeviceWindowPreparing,
    PositiveRunning,
    GraphicsQueuePreparing,
    GraphicsRunning,
    SingleQueuePreparing(Peripheral),
    SingleRunning(Peripheral),
    DeviceCancelling,
    Retiring,
    Retired,
    Quarantined,
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use alloc::vec::Vec;

    /// The views the receiver's descriptors yield: the same production path
    /// the receiver queue owner uses for every lease.
    fn receiver_views(
        controller: &EndpointController,
    ) -> [super::super::endpoint_mmio_view::View; 2] {
        core::array::from_fn(|slot| {
            let (endpoint, byte_len) = {
                let owned = controller.owned.lock();
                let input = owned.inputs[slot].unwrap();
                (
                    input.endpoint.unwrap(),
                    input.windows.unwrap().projection_plan().unwrap().byte_len,
                )
            };
            let descriptor = abi::endpoint_mmio::Descriptor {
                version: abi::endpoint_mmio::VERSION,
                size: 64,
                flags: abi::endpoint_mmio::DEVICE_NX_FLAGS,
                generation: 50 + slot as u64,
                endpoint_resource: endpoint.capability.res_id,
                endpoint: endpoint.endpoint,
                virtual_start: 0x0000_0003_3500_0000 + slot as u64 * 0x10000,
                byte_len,
                permissions: 3,
                page_count: (byte_len / 4096) as u32,
                endpoint_incarnation: endpoint.endpoint_generation,
                address_space_incarnation: 8,
            };
            controller.receiver_view(slot, descriptor).unwrap()
        })
    }

    #[test]
    fn actual_receiver_successors_finish_all_positives_before_the_persistent_denied_ledger() {
        let end = usize::from(RECEIVER_STEPS_END);
        let mut visited = [false; RECEIVER_STEPS_END as usize];
        let mut step = 0;
        let mut positives = 0;
        let mut ledger_used = 0;
        let mut input_cancelled = false;
        let mut closed = false;
        let mut retired = 0;
        let mut queues = 0;
        for _ in 0..end {
            assert!(step < RECEIVER_STEPS_END);
            assert!(!visited[usize::from(step)], "effect replay at {step}");
            visited[usize::from(step)] = true;
            match step {
                // Every class's queue and device precede the input fences.
                3 => queues |= 1,
                4 | 5 => queues |= 2,
                STORAGE_QUEUE_STEP | STORAGE_DEVICE_STEP => {
                    assert_eq!(queues & 3, 3);
                    queues |= 4;
                }
                6 => assert_eq!(queues, 7),
                10 => {
                    assert_eq!(ledger_used, 0);
                    positives |= 1;
                }
                16 => {
                    assert_eq!(
                        ledger_used, 0,
                        "GPU NoFault window cannot follow denied faults"
                    );
                    positives |= 2;
                }
                STORAGE_POSITIVE_STEP => {
                    assert_eq!(
                        ledger_used, 0,
                        "block NoFault window cannot follow denied faults"
                    );
                    assert_eq!(positives, 3);
                    positives |= 4;
                }
                11 => assert_eq!(
                    positives, 7,
                    "every positive terminal precedes denied preparation"
                ),
                13 => {
                    assert_eq!(positives, 7);
                    ledger_used = 3;
                }
                14 => {
                    assert_eq!(ledger_used, 3);
                    input_cancelled = true;
                }
                17 => {
                    assert!(input_cancelled);
                    assert_eq!(positives, 7);
                    closed = true;
                }
                18 => {
                    assert!(closed);
                    retired |= 1;
                }
                19 => {
                    assert!(closed);
                    retired |= 2;
                }
                STORAGE_RAM_STEP => {
                    assert!(closed);
                    retired |= 4;
                }
                20..=23 => {
                    assert_eq!(retired, 7);
                    assert_eq!(ledger_used, 3);
                }
                _ => {}
            }
            step = next_receiver_preflight_step(step).unwrap();
        }
        assert_eq!(step, RECEIVER_STEPS_END);
        assert!(visited.into_iter().all(|value| value));
        assert_eq!(next_receiver_preflight_step(RECEIVER_STEPS_END), None);
        assert_eq!(next_receiver_preflight_step(u8::MAX), None);
    }

    #[test]
    fn committed_retirement_requires_live_controller_terminals_before_invocation() {
        let controller = EndpointController::new();
        assert!(!controller.committed_activation());
        assert_eq!(
            controller.retire_committed_activation_with(|_, _| panic!("no committed target")),
            Err(Error::NotReady)
        );
        assert_eq!(controller.snapshot().state, State::Unstarted);
    }

    /// A modeled Kernel port only; no fixture reply authenticates host/guest caps.
    pub(crate) struct ModelKernel {
        /// Device id at each inventory index.
        devices: Vec<u16>,
        pub calls: Vec<wire::Request>,
        domains: u32,
        runtime_unavailable: bool,
    }

    impl ModelKernel {
        /// `true` is a virtio-input, `false` a virtio-gpu.
        pub fn new(inputs: &[bool]) -> Self {
            let ids: Vec<u16> = inputs
                .iter()
                .map(|input| if *input { 0x1052 } else { 0x1050 })
                .collect();
            Self::with_device_ids(&ids)
        }
        pub fn with_device_ids(devices: &[u16]) -> Self {
            Self {
                devices: devices.to_vec(),
                calls: Vec::new(),
                domains: 0,
                runtime_unavailable: false,
            }
        }
        /// Models `authority::control()` with no retained Runtime: every
        /// operation is ENOSYS and the syscall's zero-filled reply is unwritten.
        pub fn without_runtime() -> Self {
            Self {
                runtime_unavailable: true,
                ..Self::new(&[])
            }
        }
        pub fn device_id(&self, index: usize) -> u16 {
            self.devices[index]
        }
        pub fn invoke(&mut self, request: &wire::Request) -> ControlOutcome {
            assert!(request.canonical());
            self.calls.push(*request);
            if self.runtime_unavailable {
                return ControlOutcome {
                    status: -abi::errno::ENOSYS,
                    reply: wire::Reply::default(),
                };
            }
            let mut reply = wire::Reply::empty();
            reply.endpoint_count = self.devices.len() as u32;
            reply.backend_incarnation = 7;
            let cap = |res_id| CapToken {
                res_id,
                rights: wire::RIGHTS,
                mac: 19,
            };
            match request.operation {
                wire::ACQUIRE_ROOT => {
                    reply.kind = wire::KIND_ROOT;
                    reply.capability = cap(0xf000_0001);
                }
                wire::QUERY_ENDPOINT | wire::OPEN_ENDPOINT => {
                    let index = request.index;
                    reply.kind = wire::KIND_ENDPOINT;
                    reply.endpoint = (3 + index) * 8;
                    reply.vendor_id = 0x1af4;
                    reply.device_id = self.devices[index as usize];
                    reply.device = (3 + index) as u8;
                    if request.operation == wire::OPEN_ENDPOINT {
                        reply.capability = cap(0xf000_0100 + index);
                        reply.endpoint_generation = 10 + u64::from(index);
                    }
                }
                wire::CREATE_DOMAIN => {
                    let index = self.domains;
                    self.domains += 1;
                    reply.kind = wire::KIND_DOMAIN;
                    reply.capability = cap(0xf000_0200 + index);
                    reply.hardware_domain = 100 + index;
                    reply.domain_generation = 20 + u64::from(index);
                }
                wire::ATTACH => {
                    let index = request.first.res_id - 0xf000_0100;
                    let domain = request.second.res_id - 0xf000_0200;
                    reply.kind = wire::KIND_BINDING;
                    reply.capability = cap(0xf000_0300 + index);
                    reply.endpoint = (3 + index) * 8;
                    reply.endpoint_generation = 10 + u64::from(index);
                    reply.hardware_domain = 100 + domain;
                    reply.domain_generation = 20 + u64::from(domain);
                    reply.binding_generation = 30 + u64::from(index);
                }
                wire::DETACH => {
                    let index = request.first.res_id - 0xf000_0300;
                    reply.kind = wire::KIND_BINDING;
                    reply.endpoint = (3 + index) * 8;
                    // Domains follow preparation order: the inputs, then the
                    // GPU, then the block device.
                    let count = |slice: &[u16], id| slice.iter().filter(|d| **d == id).count();
                    let slot = index as usize;
                    reply.hardware_domain = 100
                        + match self.devices[slot] {
                            0x1052 => count(&self.devices[..slot], 0x1052),
                            0x1050 => count(&self.devices, 0x1052),
                            _ => count(&self.devices, 0x1052) + count(&self.devices, 0x1050),
                        } as u32;
                    reply.binding_generation = 30 + u64::from(index);
                }
                wire::RELEASE => {
                    reply.kind = match { request.first.res_id } {
                        0xf000_0001 => wire::KIND_ROOT,
                        value if (0xf000_0100..0xf000_0200).contains(&value) => wire::KIND_ENDPOINT,
                        value if (0xf000_0200..0xf000_0300).contains(&value) => wire::KIND_DOMAIN,
                        _ => wire::KIND_BINDING,
                    }
                }
                _ => panic!("controller used an unplanned control operation"),
            }
            ControlOutcome { status: 0, reply }
        }

        pub fn read_config(&mut self, request: &wire::Request) -> ConfigOutcome {
            assert!(request.canonical());
            assert_eq!(request.operation, wire::READ_PCI_CONFIG);
            self.calls.push(*request);
            let index = request.first.res_id - 0xf000_0100;
            let words = input_config_words();
            ConfigOutcome {
                status: 0,
                reply: wire::PciConfigReadV2 {
                    version: wire::VERSION,
                    size: core::mem::size_of::<wire::PciConfigReadV2>() as u16,
                    flags: 0,
                    endpoint: (3 + index) * 8,
                    endpoint_resource: request.first.res_id,
                    endpoint_generation: 10 + u64::from(index),
                    offset: request.index,
                    value: words[request.index as usize / 4],
                },
            }
        }
    }

    fn input_config_words() -> [u32; 64] {
        let mut words = [0; 64];
        words[0] = 0x1052_1af4;
        words[1] = 0x10_0000;
        words[0x34 / 4] = 0x40;
        words[0x40 / 4] = 5 << 24 | 20 << 16 | 0x58 << 8 | 9;
        for (pointer, next, kind, offset, len) in [
            (0x58, 0x70, 1, 0, 56),
            (0x70, 0x88, 2, 0x3000, 0x1000),
            (0x88, 0xa0, 3, 0x1000, 1),
            (0xa0, 0, 4, 0x2000, 136),
        ] {
            words[pointer / 4] =
                kind << 24 | (if kind == 2 { 20 } else { 16 }) << 16 | next << 8 | 9;
            words[(pointer + 4) / 4] = 4;
            words[(pointer + 8) / 4] = offset;
            words[(pointer + 12) / 4] = len;
        }
        words[(0x70 + 16) / 4] = 4;
        words
    }

    fn display_plan() -> NamespaceProvisioningPlan {
        let mut plan = NamespaceProvisioningPlan::root();
        plan.select_bootstrap_reserved_target(libos_common::spawn_policy::DISPLAYOS_PID)
            .unwrap();
        plan
    }

    fn bound_controller() -> (EndpointController, ModelKernel) {
        let controller = EndpointController::new();
        let mut kernel = ModelKernel::new(&[true, true]);
        controller.prepare(|r| kernel.invoke(r)).unwrap();
        (controller, kernel)
    }
    #[test]
    fn holds_reports_each_class_from_its_own_bound_members() {
        let fresh = EndpointController::new();
        assert!(!fresh.holds(&INPUT) && !fresh.holds(&GRAPHICS));
        let (controller, _) = bound_controller();
        assert!(controller.holds(&INPUT));
        assert!(!controller.holds(&GRAPHICS));
    }
    #[test]
    fn gpu_irq_readiness_requires_its_actual_third_route_and_original_source_target() {
        let (controller, mut port) =
            super::super::graphics_controller::tests::fixture(&[true, true, false]);
        controller
            .prepare_graphics_with(
                &super::super::graphics_controller::Controller::graphics(),
                &mut port,
            )
            .unwrap();
        let input = abi::pci_irq::Entry {
            endpoint: 24,
            intid: 35,
            trigger: 4,
            controller: 9,
            bus: 0,
            device: 3,
            function: 0,
            pin: 1,
            vendor_id: 0x1af4,
            device_id: 0x1052,
            capability: CapToken {
                res_id: 0x10000023,
                rights: abi::pci_irq::RIGHTS,
                mac: 19,
            },
        };
        for mutation in 0..5 {
            let mut entries = alloc::vec![
                input,
                abi::pci_irq::Entry {
                    endpoint: 32,
                    device: 4,
                    ..input
                },
                abi::pci_irq::Entry {
                    endpoint: 40,
                    device: 5,
                    device_id: 0x1050,
                    intid: 36,
                    capability: CapToken {
                        res_id: 0x10000024,
                        mac: 20,
                        ..input.capability
                    },
                    ..input
                }
            ];
            let mut source = 1;
            let mut target = 1;
            match mutation {
                1 => {
                    entries.pop();
                }
                2 => entries[2].device_id = 0x1052,
                3 => source = 2,
                4 => target = 2,
                _ => {}
            }
            let header = abi::pci_irq::Header::new(
                source,
                target,
                1,
                abi::proof::Digest256::from_bytes([7; 32]),
                &entries,
            )
            .unwrap();
            let mut bytes = unsafe {
                core::slice::from_raw_parts(
                    (&header as *const abi::pci_irq::Header).cast::<u8>(),
                    88,
                )
            }
            .to_vec();
            bytes.extend_from_slice(unsafe {
                core::slice::from_raw_parts(entries.as_ptr().cast::<u8>(), entries.len() * 40)
            });
            let view = abi::pci_irq::View::parse(&bytes).unwrap();
            assert_eq!(controller.irq_routes_match(&view), mutation == 0);
        }
    }
    #[test]
    fn input_only_controller_cannot_export_a_gpu3_roster_or_fallback_to_two_members() {
        let (controller, mut kernel) = bound_controller();
        controller
            .prepare_transport(|request| kernel.read_config(request))
            .unwrap();
        assert!(controller.graphics_probe_complete());
        assert!(controller.completed_graphics_probe().is_none());
        assert!(controller.export_cohort_members().is_err());
        controller
            .prepare_activation_with(|request, output| {
                assert_eq!(request.binding_count, 2);
                *output = abi::iommu_activation::Reply {
                    phase: abi::iommu_activation::PREPARED,
                    nonce: 17,
                    backend_incarnation: 7,
                    endpoint_count: 2,
                    binding_count: 2,
                    inventory_digest: [1; 32],
                    expected_binding_digest: [2; 32],
                }
                .encode();
                0
            })
            .unwrap();
        assert!(controller.export_cohort_members().is_err());
    }

    #[test]
    fn receiver_view_pending_and_negative_status_cannot_start_graphics_effects() {
        struct NoEffect;
        impl super::super::graphics_probe::Io for NoEffect {
            fn poll(
                &mut self,
                _: &super::super::graphics_probe::Scope,
                _: super::super::graphics_probe::Operation,
                _: &mut super::super::graphics_probe::Output,
            ) -> core::task::Poll<isize> {
                panic!("no receiver view permits no graphics operation")
            }
        }
        let controller = EndpointController::new();
        for status in [PENDING, -abi::errno::EPERM, -abi::errno::ETIMEDOUT] {
            assert_eq!(
                controller.prepare_graphics_receiver_queue_with(Err(status), &mut NoEffect),
                Err(status)
            );
            assert_eq!(controller.snapshot().state, State::Unstarted);
            assert_eq!(controller.snapshot().graphics_queue, None);
        }
    }

    #[test]
    fn three_member_controller_keeps_gpu_ram_guard_queue_and_retirement_in_one_exact_scope() {
        use abi::iommu_activation as a;
        let (controller, mut port) =
            super::super::graphics_controller::tests::fixture(&[true, true, false]);
        controller
            .prepare_graphics_with(
                &super::super::graphics_controller::Controller::graphics(),
                &mut port,
            )
            .unwrap();
        assert!(controller.holds(&GRAPHICS) && controller.holds(&INPUT));
        let prepared = a::Reply {
            phase: a::PREPARED,
            nonce: 17,
            backend_incarnation: 7,
            endpoint_count: 3,
            binding_count: 3,
            inventory_digest: [1; 32],
            expected_binding_digest: [2; 32],
        };
        controller
            .prepare_activation_with(|request, output| {
                assert_eq!(request.binding_count, 3);
                *output = prepared.encode();
                0
            })
            .unwrap();
        let roster = controller.export_cohort_members().unwrap();
        let owned = controller.owned.lock();
        let expected = [
            owned.inputs[0].unwrap().binding.unwrap(),
            owned.inputs[1].unwrap().binding.unwrap(),
            owned.graphics.unwrap().binding,
        ];
        for i in 0..3 {
            assert_eq!(roster[i].binding_resource, {
                expected[i].capability.res_id
            });
            assert_eq!(roster[i].binding_generation, expected[i].binding_generation);
            assert_eq!(roster[i].hardware_domain, expected[i].hardware_domain);
            assert_eq!(roster[i].domain_generation, expected[i].domain_generation);
            assert_eq!(roster[i].endpoint, expected[i].endpoint);
            assert_eq!(
                roster[i].purpose,
                if i < 2 {
                    abi::iommu_bootinfo::PURPOSE_INPUT
                } else {
                    abi::iommu_bootinfo::PURPOSE_DISPLAY
                }
            );
        }
        drop(owned);
        let mut gpu_ram = super::super::endpoint_ram::tests::Model::single_gpu();
        let mut endpoint_ram = super::super::endpoint_ram::tests::Model::default();
        controller.prepare_graphics_ram_with(&mut gpu_ram).unwrap();
        controller.prepare_ram_with(&mut endpoint_ram).unwrap();
        let target_root = CapToken {
            res_id: abi::capability::ResId::make(abi::proc::ENV_ROOT_RESOURCE_TYPE, 5).0,
            rights: abi::proc::ENV_ROOT_CAPABILITY_RIGHTS_V1,
            mac: 91,
        };
        let (_, mut descriptor, _) = controller
            .receiver_projection_operands(2, 5, target_root)
            .unwrap();
        descriptor.generation = 9;
        descriptor.address_space_incarnation = 8;
        let view = controller.receiver_view(2, descriptor).unwrap();
        assert_eq!(view.descriptor.endpoint, 40);
        struct ReceiverQueue {
            model: super::super::graphics_probe::tests::Model,
            calls: usize,
            effects: usize,
            suspended: Option<super::super::graphics_probe::Operation>,
        }
        impl super::super::graphics_probe::Io for ReceiverQueue {
            fn poll(
                &mut self,
                scope: &super::super::graphics_probe::Scope,
                operation: super::super::graphics_probe::Operation,
                output: &mut super::super::graphics_probe::Output,
            ) -> core::task::Poll<isize> {
                self.calls += 1;
                if self.calls == 1 {
                    self.suspended = Some(operation);
                    return core::task::Poll::Pending;
                }
                if let Some(pending) = self.suspended.take() {
                    assert_eq!(operation, pending, "resume the retained operation exactly");
                }
                self.effects += 1;
                super::super::graphics_probe::Io::poll(&mut self.model, scope, operation, output)
            }
        }
        let mut queue = ReceiverQueue {
            model: super::super::graphics_probe::tests::Model::new(),
            calls: 0,
            effects: 0,
            suspended: None,
        };
        for status in [PENDING, PENDING, -abi::errno::EPERM, -abi::errno::ETIMEDOUT] {
            assert_eq!(
                controller.prepare_graphics_receiver_queue_with(Err(status), &mut queue),
                Err(status)
            );
            assert_eq!(controller.snapshot().state, State::TransportPrepared);
            assert_eq!(controller.snapshot().graphics_queue, None);
            assert_eq!((queue.calls, queue.effects), (0, 0));
        }
        assert_eq!(
            controller.prepare_graphics_receiver_queue_with(Ok(view), &mut queue),
            Err(PENDING)
        );
        assert_eq!(controller.snapshot().state, State::GraphicsQueuePreparing);
        assert_eq!((queue.calls, queue.effects), (1, 0));
        for _ in 0..2 {
            assert_eq!(
                controller.prepare_graphics_receiver_queue_with(Err(PENDING), &mut queue),
                Err(PENDING)
            );
            assert_eq!(controller.snapshot().state, State::GraphicsQueuePreparing);
            assert_eq!((queue.calls, queue.effects), (1, 0));
        }
        controller
            .prepare_graphics_receiver_queue_with(Ok(view), &mut queue)
            .unwrap();
        assert_eq!(controller.snapshot().state, State::TransportPrepared);
        assert_eq!(queue.calls, queue.effects + 1);
        assert!(queue.suspended.is_none());
        let [mapping] = controller.graphics_ram.selected_mappings::<1>().unwrap();
        let endpoint = controller.owned.lock().graphics.unwrap().endpoint;
        let mut device = super::super::endpoint_device::tests::Model::single_gpu(mapping, endpoint);
        controller
            .prepare_graphics_device_with(
                1,
                super::super::endpoint_device::tests::receiver(),
                &mut device,
            )
            .unwrap();
        assert!(!controller.graphics_probe_complete());
        assert!(!controller.receiver_retirement_resolved(5));
        assert!(
            controller
                .observe_activation_evidence_with(1, |_, _| panic!("GPU candidate incomplete"))
                .is_err()
        );
        assert!(controller.retire_graphics_ram_with(&mut gpu_ram).is_err());
        queue.model.mark_armed_and_cpu_fenced();
        let completion = controller
            .poll_graphics_positive_with(&mut device, &mut queue)
            .unwrap()
            .unwrap();
        assert_eq!(
            (
                completion.endpoint,
                completion.mapping_generation,
                completion.address_incarnation
            ),
            (40, mapping.mapping_generation, 8)
        );
        assert_eq!(
            controller.snapshot().graphics_queue,
            Some(super::super::graphics_probe::Phase::Stopped)
        );
        assert!(controller.receiver_retirement_resolved(5));
        assert!(!controller.graphics_probe_complete());
        assert!(controller.completed_graphics_probe().is_none());
        controller.retire_graphics_ram_with(&mut gpu_ram).unwrap();
        assert!(controller.graphics_probe_complete());
        assert_eq!(controller.completed_graphics_probe(), Some(completion));
        assert!(controller.graphics_positive_failure().is_none());
        controller.retire_ram_with(&mut endpoint_ram).unwrap();
        assert!(
            controller
                .poll_graphics_positive_with(&mut device, &mut queue)
                .is_err()
        );
        let first = controller.graphics_positive_failure().unwrap();
        assert_eq!(
            (first.stage, first.origin, first.operation, first.status),
            (0, 3, 0, None)
        );
        let effects = (device.log.len(), queue.calls);
        assert!(
            controller
                .poll_graphics_positive_with(&mut device, &mut queue)
                .is_err()
        );
        assert_eq!(controller.graphics_positive_failure(), Some(first));
        assert_eq!((device.log.len(), queue.calls), effects);
        controller
            .abort_activation_with(|_, output| {
                *output = a::Reply {
                    phase: a::ABORTED,
                    ..prepared
                }
                .encode();
                0
            })
            .unwrap();
        controller
            .retire_with(|request| port.kernel.invoke(request))
            .unwrap();
        assert_eq!(controller.snapshot().state, State::Retired);
        assert_eq!(controller.snapshot().bindings_retained, 0);
        assert_eq!(controller.graphics_positive_failure(), Some(first));
        // All ports above are host models of production helpers, not actual
        // Kernel authority, PCI DMA, receiver execution or live activation.
    }
    #[test]
    fn irq_route_readiness_matches_both_actual_endpoint_descriptions_and_exact_target() {
        let (controller, _) = bound_controller();
        let e = abi::pci_irq::Entry {
            endpoint: 24,
            intid: 35,
            trigger: 4,
            controller: 9,
            bus: 0,
            device: 3,
            function: 0,
            pin: 1,
            vendor_id: 0x1af4,
            device_id: 0x1052,
            capability: CapToken {
                res_id: 0x10000023,
                rights: abi::pci_irq::RIGHTS,
                mac: 9,
            },
        };
        for mode in 0..7 {
            let mut entries = [
                e,
                abi::pci_irq::Entry {
                    endpoint: 32,
                    device: 4,
                    ..e
                },
            ];
            let mut target = 1;
            match mode {
                1 => entries[1].endpoint = 40,
                2 => entries[1].device = 5,
                3 => entries[1].function = 1,
                4 => entries[1].device_id = 0x1050,
                5 => target = 2,
                6 => entries[1].bus = 1,
                _ => {}
            }
            let h = abi::pci_irq::Header::new(
                1,
                target,
                1,
                abi::proof::Digest256::from_bytes([1; 32]),
                &entries,
            )
            .unwrap();
            let mut bytes = Vec::new();
            bytes.extend_from_slice(unsafe {
                core::slice::from_raw_parts((&h as *const abi::pci_irq::Header).cast::<u8>(), 88)
            });
            bytes.extend_from_slice(unsafe {
                core::slice::from_raw_parts(entries.as_ptr().cast::<u8>(), 80)
            });
            let view = abi::pci_irq::View::parse(&bytes).unwrap();
            assert_eq!(controller.irq_routes_match(&view), mode == 0, "mode {mode}");
            assert!(!EndpointController::new().irq_routes_match(&view));
        }
    }
    fn transaction_controller(
        denied: bool,
    ) -> (
        EndpointController,
        super::super::endpoint_queue::tests::Model<'static>,
        super::super::endpoint_device::tests::Model,
    ) {
        use abi::iommu_activation as a;
        let (controller, mut kernel) = bound_controller();
        controller
            .prepare_transport(|r| kernel.read_config(r))
            .unwrap();
        controller
            .prepare_activation_with(|_, out| {
                *out = a::Reply {
                    phase: a::PREPARED,
                    nonce: 17,
                    backend_incarnation: 7,
                    endpoint_count: 2,
                    binding_count: 2,
                    inventory_digest: [1; 32],
                    expected_binding_digest: [2; 32],
                }
                .encode();
                0
            })
            .unwrap();
        controller
            .prepare_ram_with(&mut super::super::endpoint_ram::tests::Model::default())
            .unwrap();
        let mut queues = super::super::endpoint_queue::tests::Model::default();
        let mut devices = super::super::endpoint_device::tests::Model::new(
            controller.ram.device_mappings().unwrap(),
        );
        controller
            .reserve_device_guards_with(
                1,
                super::super::endpoint_device::tests::receiver(),
                &mut devices,
            )
            .unwrap();
        let second = if denied {
            super::super::endpoint_queue::StatusTarget::Guard(
                controller.denied_guard_iova(1).unwrap(),
            )
        } else {
            super::super::endpoint_queue::StatusTarget::Own
        };
        controller
            .prepare_receiver_queues_with(
                receiver_views(&controller),
                [super::super::endpoint_queue::StatusTarget::Own, second],
                &mut queues,
            )
            .unwrap();
        controller.fence_devices_with(&mut devices).unwrap();
        controller
            .capture_status_baselines_with(&mut queues)
            .unwrap();
        controller
            .prepare_positive_window_with(0, &mut devices)
            .unwrap();
        (controller, queues, devices)
    }
    fn positive_controller() -> (
        EndpointController,
        super::super::endpoint_queue::tests::Model<'static>,
        super::super::endpoint_device::tests::Model,
    ) {
        transaction_controller(false)
    }
    #[test]
    fn activation_evidence_requires_ram_and_device_retirement_before_any_query() {
        let controller = EndpointController::new();
        assert!(controller.activation_evidence().is_none());
        assert!(controller.activation_commit_receipt().is_none());
        assert!(controller.ordinary_dma_scope().is_err());
        assert_eq!(
            controller.commit_activation_with(|_, _| panic!("early commit")),
            Err(Error::NotReady)
        );
        assert!(controller.rejection_material(false).is_err());
        assert!(controller.rejection_material(true).is_err());
        assert_eq!(
            controller.observe_activation_evidence_with(1, |_, _| panic!("early evidence effect")),
            Err(Error::NotReady)
        );
        let (controller, _, _) = transaction_controller(true);
        assert_eq!(
            controller
                .observe_activation_evidence_with(1, |_, _| panic!("unretired evidence effect")),
            Err(Error::NotReady)
        );
    }
    #[test]
    fn independent_denied_transaction_retains_positive_scope_and_stops_each_endpoint_once() {
        let (controller, mut queues, mut devices) = transaction_controller(true);
        assert!(
            controller
                .poll_positive_with(&mut devices, &mut queues)
                .unwrap()
                .is_some()
        );
        assert_eq!(controller.snapshot().queues.stopped_devices, 1);
        controller
            .prepare_denied_window_with(1, &mut devices)
            .unwrap();
        assert!(
            controller
                .poll_denied_with(&mut devices, &mut queues)
                .unwrap()
        );
        assert_eq!(controller.snapshot().queues.stopped_devices, 2);
        let audit = controller.denied_audit().unwrap();
        assert_eq!(audit.phase, 4);
        assert_eq!(audit.count, 2);
        assert_eq!(audit.endpoint, 32);
        assert_eq!(audit.guard_after, Some(audit.guard_before));
        let witness = controller.device_witness(7, abi::proof::Digest256::from_bytes([1; 32]));
        assert_eq!(witness.endpoint, 24);
        assert_eq!(witness.stage, 5);
        assert!(!witness.queue_digest.is_zero());
        let count = (devices.log.len(), queues.log.len());
        assert!(
            controller
                .poll_denied_with(&mut devices, &mut queues)
                .is_err()
        );
        assert_eq!((devices.log.len(), queues.log.len()), count);
        controller.cancel_devices_with(&mut devices).unwrap();
        assert!(controller.devices.can_retire());
    }
    #[test]
    fn denied_window_or_audit_failure_holds_original_owners_without_replay() {
        for failure in 24..32 {
            let (controller, mut queues, mut devices) = transaction_controller(true);
            controller
                .poll_positive_with(&mut devices, &mut queues)
                .unwrap();
            devices.fail = Some(failure);
            let prepared = controller.prepare_denied_window_with(1, &mut devices);
            if prepared.is_ok() {
                assert!(
                    controller
                        .poll_denied_with(&mut devices, &mut queues)
                        .is_err()
                );
            } else {
                assert!(failure < 26);
            }
            assert_eq!(controller.snapshot().state, State::Quarantined);
            let count = (devices.log.len(), queues.log.len());
            assert!(
                controller
                    .poll_denied_with(&mut devices, &mut queues)
                    .is_err()
            );
            assert!(controller.cancel_devices_with(&mut devices).is_err());
            assert_eq!((devices.log.len(), queues.log.len()), count);
            assert!(!controller.devices.can_retire());
        }
    }
    #[test]
    fn foreign_receiver_operands_require_prepared_ram_exact_root_and_no_self_owner() {
        use abi::iommu_activation as a;
        let (controller, mut kernel) = bound_controller();
        controller
            .prepare_transport(|r| kernel.read_config(r))
            .unwrap();
        let root = CapToken {
            res_id: abi::capability::ResId::make(abi::proc::ENV_ROOT_RESOURCE_TYPE, 5).0,
            rights: abi::proc::ENV_ROOT_CAPABILITY_RIGHTS_V1,
            mac: 91,
        };
        assert!(controller.receiver_projection_operands(0, 5, root).is_err());
        controller
            .prepare_activation_with(|_, out| {
                *out = a::Reply {
                    phase: a::PREPARED,
                    nonce: 17,
                    backend_incarnation: 7,
                    endpoint_count: 2,
                    binding_count: 2,
                    inventory_digest: [1; 32],
                    expected_binding_digest: [2; 32],
                }
                .encode();
                0
            })
            .unwrap();
        controller
            .prepare_ram_with(&mut super::super::endpoint_ram::tests::Model::default())
            .unwrap();
        let (project, expected, offset) =
            controller.receiver_projection_operands(0, 5, root).unwrap();
        assert!(project.canonical());
        assert_eq!(expected.generation, 0);
        assert_eq!(expected.address_space_incarnation, 0);
        assert_eq!(project.target_root, root);
        assert_eq!({ project.endpoint.res_id }, 0xf0000100);
        assert_eq!(offset, 4);
        assert_eq!(project.target_va, expected.virtual_start);
        assert_eq!(project.permissions, 3);
        let mut observed = expected;
        observed.generation = 11;
        observed.address_space_incarnation = 4;
        assert!(controller.receiver_view(0, observed).is_ok());
        let (second, _, _) = controller.receiver_projection_operands(1, 5, root).unwrap();
        assert_ne!(second.target_va, project.target_va);
        let before = controller.snapshot();
        let mut wrong = root;
        wrong.res_id -= 1;
        assert!(
            controller
                .receiver_projection_operands(0, 5, wrong)
                .is_err()
        );
        wrong = root;
        wrong.rights ^= 1;
        assert!(
            controller
                .receiver_projection_operands(0, 5, wrong)
                .is_err()
        );
        assert!(controller.receiver_projection_operands(0, 1, root).is_err());
        assert_eq!(controller.snapshot(), before);
    }
    #[test]
    fn positive_transaction_orders_arm_observation_one_notify_reset_and_known_stop() {
        let (controller, mut queues, mut devices) = positive_controller();
        let before = devices.log.len();
        let witness_before = controller.snapshot();
        let observed = controller.device_witness(9, abi::proof::Digest256::from_bytes([8; 32]));
        assert_eq!(observed.device_phase, 4); // WindowReady is observed, never armed.
        assert_eq!(controller.snapshot(), witness_before);
        assert!(
            controller
                .poll_positive_with(&mut devices, &mut queues)
                .unwrap()
                .is_some()
        );
        let result = controller.device_witness(7, abi::proof::Digest256::from_bytes([1; 32]));
        assert_eq!(result.stage, 4);
        assert_eq!(result.status, 0);
        assert!(!result.queue_digest.is_zero());
        use super::super::endpoint_device::Step;
        assert_eq!(
            &devices.log[before..],
            &[
                Step::Arm(0),
                Step::ObserveArmed(0),
                Step::Stop(0),
                Step::ObserveStopped(0)
            ]
        );
        assert_eq!(
            controller.snapshot().queues.phase,
            Some(super::super::endpoint_queue::Phase::Ready)
        );
        assert_eq!(controller.snapshot().queues.stopped_devices, 1);
        assert!(!controller.queues.can_retire());
        assert_eq!(
            controller.snapshot().devices.phase,
            Some(super::super::endpoint_device::Phase::Stopped)
        );
        assert_eq!(
            queues
                .log
                .iter()
                .filter(|a| matches!(
                    a.operation,
                    super::super::endpoint_queue::Operation::NotifyStatus(_)
                ))
                .count(),
            1
        );
        let n = (devices.log.len(), queues.log.len());
        assert!(
            controller
                .poll_positive_with(&mut devices, &mut queues)
                .is_err()
        );
        assert_eq!(n, (devices.log.len(), queues.log.len()));
    }
    #[test]
    fn arm_or_stop_unknown_keeps_original_owner_and_emits_only_incomplete_data() {
        for fail in 20..24 {
            let (controller, mut queues, mut devices) = positive_controller();
            devices.fail = Some(fail);
            assert!(
                controller
                    .poll_positive_with(&mut devices, &mut queues)
                    .is_err()
            );
            let result = controller.device_witness(7, abi::proof::Digest256::from_bytes([1; 32]));
            assert!(result.stage == 2 || result.stage == 3);
            assert!(controller.devices.blocks_receiver(5));
            assert_eq!(controller.snapshot().state, State::Quarantined);
            let n = (devices.log.len(), queues.log.len());
            assert!(
                controller
                    .poll_positive_with(&mut devices, &mut queues)
                    .is_err()
            );
            assert_eq!(n, (devices.log.len(), queues.log.len()));
        }
    }
    #[test]
    fn retirement_uses_nine_exact_effects_after_holder_and_mmio_closure() {
        let (controller, mut kernel) = bound_controller();
        controller
            .prepare_transport(|r| kernel.read_config(r))
            .unwrap();
        let before = kernel.calls.len();
        controller
            .retire_with(|r| {
                assert_eq!(controller.snapshot().pending_operation, Some(r.operation));
                assert!(
                    controller
                        .retire_with(|_| panic!("concurrent retirement"))
                        .is_err()
                );
                kernel.invoke(r)
            })
            .unwrap();
        assert_eq!(
            kernel.calls[before..]
                .iter()
                .map(|r| r.operation)
                .collect::<Vec<_>>(),
            [
                wire::DETACH,
                wire::RELEASE,
                wire::RELEASE,
                wire::RELEASE,
                wire::DETACH,
                wire::RELEASE,
                wire::RELEASE,
                wire::RELEASE,
                wire::RELEASE
            ]
        );
        let state = controller.snapshot();
        assert_eq!(state.state, State::Retired);
        assert!(!state.root_retained);
        assert_eq!(
            (
                state.bindings_retained,
                state.domains_retained,
                state.endpoints_retained
            ),
            (0, 0, 0)
        );
        controller
            .retire_with(|_| panic!("retirement replay"))
            .unwrap();
    }
    #[test]
    fn activation_abort_precedes_all_nine_retirement_effects() {
        use abi::iommu_activation as activation;
        let (controller, mut kernel) = bound_controller();
        controller
            .prepare_transport(|r| kernel.read_config(r))
            .unwrap();
        let prepared = activation::Reply {
            phase: activation::PREPARED,
            nonce: 17,
            backend_incarnation: 7,
            endpoint_count: 2,
            binding_count: 2,
            inventory_digest: [1; 32],
            expected_binding_digest: [2; 32],
        };
        let before = kernel.calls.len();
        controller
            .prepare_activation_with(|request, out| {
                assert_eq!(request.binding_count, 2);
                assert_eq!(request.operation, activation::PREPARE);
                let snapshot = controller.snapshot();
                assert_eq!(snapshot.state, State::ActivationPreparing);
                assert_eq!(
                    snapshot.activation.pending_operation,
                    Some(activation::PREPARE)
                );
                assert!(
                    controller
                        .retire_with(|_| panic!("retirement during prepare"))
                        .is_err()
                );
                *out = prepared.encode();
                0
            })
            .unwrap();
        assert!(
            controller
                .retire_with(|_| panic!("candidate not cancelled"))
                .is_err()
        );
        assert_eq!(kernel.calls.len(), before);
        controller
            .abort_activation_with(|request, out| {
                assert_eq!(request.nonce, prepared.nonce);
                assert_eq!(request.operation, activation::ABORT);
                assert_eq!(
                    controller.snapshot().activation.pending_operation,
                    Some(activation::ABORT)
                );
                assert!(
                    controller
                        .retire_with(|_| panic!("abort still pending"))
                        .is_err()
                );
                *out = activation::Reply {
                    phase: activation::ABORTED,
                    ..prepared
                }
                .encode();
                0
            })
            .unwrap();
        controller.retire_with(|r| kernel.invoke(r)).unwrap();
        assert_eq!(kernel.calls.len() - before, 9);
        assert_eq!(controller.snapshot().state, State::Retired);
        assert_eq!(
            controller.snapshot().activation.phase,
            super::super::endpoint_activation::Phase::Cancelled
        );
    }

    #[test]
    fn uncertain_activation_never_allows_plan_or_controller_retirement() {
        use abi::iommu_activation as activation;
        for abort in [false, true] {
            let (controller, mut kernel) = bound_controller();
            controller
                .prepare_transport(|r| kernel.read_config(r))
                .unwrap();
            let prepared = activation::Reply {
                phase: activation::PREPARED,
                nonce: 17,
                backend_incarnation: 7,
                endpoint_count: 2,
                binding_count: 2,
                inventory_digest: [1; 32],
                expected_binding_digest: [2; 32],
            };
            let before = kernel.calls.len();
            let result = controller.prepare_activation_with(|_, out| {
                *out = prepared.encode();
                if abort { 0 } else { -abi::errno::EIO }
            });
            if abort {
                result.unwrap();
                assert!(
                    controller
                        .abort_activation_with(|_, out| {
                            *out = activation::Reply {
                                phase: activation::ABORTED,
                                nonce: 18,
                                ..prepared
                            }
                            .encode();
                            0
                        })
                        .is_err()
                );
            } else {
                assert!(result.is_err());
            }
            assert_eq!(controller.snapshot().state, State::Quarantined);
            assert!(
                controller
                    .retire_with(|_| panic!("unknown activation retirement"))
                    .is_err()
            );
            assert!(controller.append_display_plan(&mut display_plan()).is_err());
            assert_eq!(kernel.calls.len(), before);
            assert_eq!(controller.snapshot().bindings_retained, 2);
        }
    }

    #[test]
    fn queues_and_devices_retire_before_ram_candidate_and_controller_effects() {
        use abi::iommu_activation as activation;
        let (controller, mut kernel) = bound_controller();
        controller
            .prepare_transport(|r| kernel.read_config(r))
            .unwrap();
        let prepared = activation::Reply {
            phase: activation::PREPARED,
            nonce: 17,
            backend_incarnation: 7,
            endpoint_count: 2,
            binding_count: 2,
            inventory_digest: [1; 32],
            expected_binding_digest: [2; 32],
        };
        controller
            .prepare_activation_with(|_, out| {
                *out = prepared.encode();
                0
            })
            .unwrap();
        let mut io = super::super::endpoint_ram::tests::Model::default();
        let views = controller.prepare_ram_with(&mut io).unwrap();
        assert_eq!(views[0].pages, 4);
        assert_ne!(views[0].cpu_base, views[1].cpu_base);
        assert_eq!(
            controller.snapshot().ram.phase,
            Some(super::super::endpoint_ram::Phase::Ready)
        );
        let registers = receiver_views(&controller);
        assert_ne!(registers[0].common, registers[1].common);
        let mut queues = super::super::endpoint_queue::tests::Model::default();
        controller
            .prepare_receiver_queues_with(
                registers,
                [super::super::endpoint_queue::StatusTarget::Own; 2],
                &mut queues,
            )
            .unwrap();
        // Ready queues hold their RAM and keep Display from being planned.
        let ram_effects = io.log.len();
        assert_eq!(controller.retire_ram_with(&mut io), Err(Error::NotReady));
        assert_eq!(io.log.len(), ram_effects);
        assert!(controller.append_display_plan(&mut display_plan()).is_err());
        let mut devices = super::super::endpoint_device::tests::Model::new(
            controller.ram.device_mappings().unwrap(),
        );
        controller
            .reserve_device_guards_with(
                1,
                super::super::endpoint_device::tests::receiver(),
                &mut devices,
            )
            .unwrap();
        controller.fence_devices_with(&mut devices).unwrap();
        assert_eq!(
            controller.snapshot().devices.phase,
            Some(super::super::endpoint_device::Phase::Fenced)
        );
        controller
            .capture_status_baselines_with(&mut queues)
            .unwrap();
        assert_eq!(controller.snapshot().queues.status_baselines, 2);
        controller
            .prepare_positive_window_with(0, &mut devices)
            .unwrap();
        assert_eq!(
            controller.snapshot().devices.phase,
            Some(super::super::endpoint_device::Phase::WindowReady)
        );
        assert!(!controller.receiver_retirement_resolved(5));
        assert!(controller.receiver_retirement_resolved(6));
        assert_eq!(
            controller.snapshot().queues.phase,
            Some(super::super::endpoint_queue::Phase::Ready)
        );
        assert!(
            controller
                .abort_activation_with(|_, _| panic!("RAM still mapped"))
                .is_err()
        );
        assert!(
            controller
                .retire_with(|_| panic!("RAM still owned"))
                .is_err()
        );
        controller.stop_queues_with(&mut queues).unwrap();
        // Stopped queues alone do not release the RAM: the devices still hold it.
        assert_eq!(controller.retire_ram_with(&mut io), Err(Error::NotReady));
        controller.cancel_devices_with(&mut devices).unwrap();
        assert!(controller.receiver_retirement_resolved(5));
        controller.retire_ram_with(&mut io).unwrap();
        assert_eq!(
            controller.snapshot().ram.phase,
            Some(super::super::endpoint_ram::Phase::Retired)
        );
        controller
            .abort_activation_with(|_, out| {
                *out = activation::Reply {
                    phase: activation::ABORTED,
                    ..prepared
                }
                .encode();
                0
            })
            .unwrap();
        let before = kernel.calls.len();
        controller.retire_with(|r| kernel.invoke(r)).unwrap();
        assert_eq!(kernel.calls.len() - before, 9);
        assert_eq!(io.log.len(), 34);
    }

    #[test]
    fn every_queue_failure_holds_ram_candidate_and_controller_without_later_effects() {
        use abi::iommu_activation as activation;
        let (prepare_count, total_count) =
            super::super::endpoint_queue::tests::Model::effect_counts();
        for failed in 0..total_count {
            let (controller, mut kernel) = bound_controller();
            controller
                .prepare_transport(|r| kernel.read_config(r))
                .unwrap();
            let prepared = activation::Reply {
                phase: activation::PREPARED,
                nonce: 17,
                backend_incarnation: 7,
                endpoint_count: 2,
                binding_count: 2,
                inventory_digest: [1; 32],
                expected_binding_digest: [2; 32],
            };
            controller
                .prepare_activation_with(|_, out| {
                    *out = prepared.encode();
                    0
                })
                .unwrap();
            let mut ram = super::super::endpoint_ram::tests::Model::default();
            controller.prepare_ram_with(&mut ram).unwrap();
            let mut queues = super::super::endpoint_queue::tests::Model::fail_at(failed);
            let result = controller.prepare_receiver_queues_with(
                receiver_views(&controller),
                [super::super::endpoint_queue::StatusTarget::Own; 2],
                &mut queues,
            );
            if failed < prepare_count {
                assert!(result.is_err());
            } else {
                result.unwrap();
                assert!(controller.stop_queues_with(&mut queues).is_err());
            }
            assert_eq!(controller.snapshot().state, State::Quarantined);
            assert_eq!(
                controller.snapshot().ram.phase,
                Some(super::super::endpoint_ram::Phase::Ready)
            );
            assert_eq!(controller.snapshot().bindings_retained, 2);
            let counts = (queues.log.len(), ram.log.len(), kernel.calls.len());
            assert!(controller.stop_queues_with(&mut queues).is_err());
            assert!(controller.retire_ram_with(&mut ram).is_err());
            assert!(
                controller
                    .abort_activation_with(|_, _| panic!("unknown queue must retain candidate"))
                    .is_err()
            );
            assert!(
                controller
                    .retire_with(|_| panic!("unknown queue must retain Root"))
                    .is_err()
            );
            assert!(controller.append_display_plan(&mut display_plan()).is_err());
            assert_eq!(
                (queues.log.len(), ram.log.len(), kernel.calls.len()),
                counts
            );
        }
    }

    #[test]
    fn every_retirement_failure_retains_pending_and_forbids_following_effects() {
        for failed in 0..9 {
            let (controller, mut kernel) = bound_controller();
            controller
                .prepare_transport(|r| kernel.read_config(r))
                .unwrap();
            let mut count = 0;
            assert!(
                controller
                    .retire_with(|r| {
                        let mut result = kernel.invoke(r);
                        if count == failed {
                            result.status = -abi::errno::EIO;
                        }
                        count += 1;
                        result
                    })
                    .is_err()
            );
            assert_eq!(count, failed + 1);
            let state = controller.snapshot();
            assert_eq!(state.state, State::Quarantined);
            assert!(state.pending_operation.is_some());
            assert!(state.root_retained);
            assert!(
                controller
                    .retire_with(|_| panic!("unknown effect replay"))
                    .is_err()
            );
            assert!(controller.append_display_plan(&mut display_plan()).is_err());
        }
    }

    #[test]
    fn config_is_required_before_plan_and_each_selected_dword_is_read_once() {
        let (controller, mut kernel) = bound_controller();
        assert_eq!(
            controller.append_display_plan(&mut display_plan()),
            Err(Error::NotReady)
        );
        assert_eq!(
            controller.prepare_transport(|r| {
                assert_eq!(
                    controller.snapshot().pending_operation,
                    Some(wire::READ_PCI_CONFIG)
                );
                assert!(!(0x44..0x54).contains(&r.index), "indirect PCI_CFG payload");
                kernel.read_config(r)
            }),
            Ok(State::TransportPrepared)
        );
        let snapshot = controller.snapshot();
        assert_eq!(snapshot.bindings_retained, 2);
        assert_eq!(snapshot.transport_plans_retained, 2);
        assert!(snapshot.config_reads <= 2 * 21);
        let mut reads = alloc::collections::BTreeSet::new();
        for r in kernel
            .calls
            .iter()
            .filter(|r| r.operation == wire::READ_PCI_CONFIG)
        {
            assert!(
                reads.insert((r.first.res_id, r.index)),
                "duplicate hardware read"
            );
        }
        let before = kernel.calls.len();
        assert_eq!(
            controller.prepare_transport(|r| kernel.read_config(r)),
            Err(Error::Replay)
        );
        assert_eq!(kernel.calls.len(), before);
        controller.append_display_plan(&mut display_plan()).unwrap();
    }

    #[test]
    fn second_config_unknown_retains_first_windows_all_bindings_and_raw_error() {
        let (controller, mut kernel) = bound_controller();
        let result = controller.prepare_transport(|r| {
            let mut outcome = kernel.read_config(r);
            if r.first.res_id == 0xf000_0101 && r.index == 0 {
                outcome.status = -abi::errno::EIO;
            }
            outcome
        });
        assert_eq!(
            result,
            Err(Error::TransportMetadata(
                crate::virtio_pci_transport::Error::ReadUnknown
            ))
        );
        let snapshot = controller.snapshot();
        assert_eq!(snapshot.state, State::Quarantined);
        assert_eq!(snapshot.bindings_retained, 2);
        assert_eq!(snapshot.transport_plans_retained, 1);
        assert_eq!(snapshot.pending_operation, Some(wire::READ_PCI_CONFIG));
        assert_eq!(snapshot.observed_status, Some(-abi::errno::EIO));
        assert_eq!(
            controller.owned.lock().config_observed.unwrap().value,
            0x1052_1af4
        );
        assert_eq!(
            controller.append_display_plan(&mut display_plan()),
            Err(Error::NotReady)
        );
        let before = kernel.calls.len();
        assert_eq!(
            controller.prepare_transport(|r| kernel.read_config(r)),
            Err(Error::Replay)
        );
        assert_eq!(kernel.calls.len(), before);
    }

    #[test]
    fn config_wrong_endpoint_resource_generation_offset_or_shape_is_never_cached_as_valid() {
        for mutation in 0..5 {
            let (controller, mut kernel) = bound_controller();
            let result = controller.prepare_transport(|r| {
                let mut outcome = kernel.read_config(r);
                match mutation {
                    0 => outcome.reply.endpoint ^= 1,
                    1 => outcome.reply.endpoint_resource += 1,
                    2 => outcome.reply.endpoint_generation += 1,
                    3 => outcome.reply.offset += 4,
                    _ => outcome.reply.flags = 1,
                }
                outcome
            });
            assert_eq!(
                result,
                Err(Error::TransportMetadata(
                    crate::virtio_pci_transport::Error::ReadUnknown
                ))
            );
            assert_eq!(controller.snapshot().bindings_retained, 2);
            assert_eq!(controller.snapshot().transport_plans_retained, 0);
            assert_eq!(controller.snapshot().config_reads, 1);
            assert_eq!(
                controller.append_display_plan(&mut display_plan()),
                Err(Error::NotReady)
            );
        }
    }

    #[test]
    fn config_unwind_leaves_attempt_pending_and_blocks_further_effects() {
        extern crate std;
        let (controller, mut kernel) = bound_controller();
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            controller.prepare_transport(|r| {
                assert_eq!(
                    controller.snapshot().pending_operation,
                    Some(wire::READ_PCI_CONFIG)
                );
                if r.first.res_id == 0xf000_0101 && r.index == 0 {
                    panic!("modeled config read unwind");
                }
                kernel.read_config(r)
            })
        }));
        assert!(result.is_err());
        let snapshot = controller.snapshot();
        assert_eq!(snapshot.state, State::Configuring);
        assert_eq!(snapshot.transport_plans_retained, 1);
        assert_eq!(snapshot.bindings_retained, 2);
        assert_eq!(snapshot.observed_status, None);
        assert_eq!(snapshot.pending_operation, Some(wire::READ_PCI_CONFIG));
        let before = kernel.calls.len();
        assert_eq!(
            controller.prepare_transport(|r| kernel.read_config(r)),
            Err(Error::Replay)
        );
        assert_eq!(kernel.calls.len(), before);
    }

    #[test]
    fn input_short_config_overlap_unbounded_window_and_wrong_identity_keep_bindings_but_no_plan() {
        for mutation in 0..4 {
            let (controller, mut kernel) = bound_controller();
            let result = controller.prepare_transport(|r| {
                assert!(!(0x44..0x54).contains(&r.index));
                let mut outcome = kernel.read_config(r);
                match (mutation, r.index) {
                    (0, 0xac) => outcome.reply.value = 135,
                    (1, 0xa8) => outcome.reply.value = 0,
                    (2, 0x7c) => outcome.reply.value = 17 * 4096,
                    (3, 0) => outcome.reply.value = 0x1050_1af4,
                    _ => {}
                }
                outcome
            });
            assert!(result.is_err());
            assert_eq!(controller.snapshot().state, State::Quarantined);
            assert_eq!(controller.snapshot().bindings_retained, 2);
            assert_eq!(controller.snapshot().transport_plans_retained, 0);
            assert_eq!(
                controller.append_display_plan(&mut display_plan()),
                Err(Error::NotReady)
            );
        }
    }

    #[test]
    fn two_actual_inventory_indices_get_distinct_retained_endpoint_domain_binding_operands() {
        let controller = EndpointController::new();
        let mut kernel = ModelKernel::new(&[false, true, false, true]);
        assert_eq!(
            controller.prepare(|r| {
                assert_eq!(controller.snapshot().pending_operation, Some(r.operation));
                kernel.invoke(r)
            }),
            Ok(State::BindingsPrepared)
        );
        let state = controller.snapshot();
        assert!(state.root_retained);
        assert_eq!(
            (
                state.endpoints_retained,
                state.domains_retained,
                state.bindings_retained
            ),
            (2, 2, 2)
        );
        assert_eq!(state.pending_operation, None);
        assert_eq!(
            kernel
                .calls
                .iter()
                .filter(|r| r.operation == wire::OPEN_ENDPOINT)
                .map(|r| r.index)
                .collect::<Vec<_>>(),
            [1, 3]
        );
        assert!(kernel.calls.iter().all(|r| !matches!(
            r.operation,
            wire::MAP_PAGE | wire::UNMAP_PAGE | wire::DETACH | wire::RELEASE
        )));
        let before = kernel.calls.len();
        assert_eq!(controller.prepare(|r| kernel.invoke(r)), Err(Error::Replay));
        assert_eq!(kernel.calls.len(), before);
    }

    #[test]
    fn missing_or_ambiguous_input_inventory_never_opens_or_attaches_a_prefix() {
        for inputs in [&[][..], &[true][..], &[true, true, true][..]] {
            let controller = EndpointController::new();
            let mut kernel = ModelKernel::new(inputs);
            let result = controller.prepare(|r| kernel.invoke(r));
            if inputs.is_empty() {
                assert_eq!(result, Ok(State::NoPciInput));
            } else {
                assert_eq!(result, Err(Error::UnsupportedTopology(inputs.len() as u32)));
            }
            assert!(!controller.snapshot().root_retained);
            assert!(kernel.calls.iter().all(|r| !matches!(
                r.operation,
                wire::OPEN_ENDPOINT | wire::CREATE_DOMAIN | wire::ATTACH
            )));
            assert_eq!(kernel.calls.last().unwrap().operation, wire::RELEASE);
            let mut plan = display_plan();
            assert_eq!(
                controller.append_display_plan(&mut plan).is_ok(),
                inputs.is_empty()
            );
            assert!(plan.iommu_bindings().is_empty());
        }
    }

    #[test]
    fn effect_free_root_enosys_is_a_typed_unavailable_runtime_not_quarantine() {
        let controller = EndpointController::new();
        let mut kernel = ModelKernel::without_runtime();
        assert_eq!(
            controller.prepare(|r| kernel.invoke(r)),
            Ok(State::IommuRuntimeUnavailable)
        );
        let snapshot = controller.snapshot();
        assert_eq!(snapshot.state, State::IommuRuntimeUnavailable);
        assert_eq!(snapshot.attempted_commands, 1);
        assert_eq!(snapshot.pending_operation, None);
        assert_eq!(snapshot.observed_status, Some(-abi::errno::ENOSYS));
        assert!(!snapshot.root_retained);
        assert_eq!(
            (
                snapshot.endpoints_retained,
                snapshot.domains_retained,
                snapshot.bindings_retained,
                snapshot.discovered_inputs,
                snapshot.config_reads,
            ),
            (0, 0, 0, 0, 0)
        );
        assert_eq!(
            kernel.calls.iter().map(|r| r.operation).collect::<Vec<_>>(),
            [wire::ACQUIRE_ROOT]
        );
        assert_eq!(controller.prepare(|r| kernel.invoke(r)), Err(Error::Replay));
        assert_eq!(controller.mark_abi_unavailable(), Err(Error::Replay));
        assert_eq!(
            controller.prepare_transport(|r| kernel.read_config(r)),
            Err(Error::Replay)
        );
        let mut plan = display_plan();
        assert_eq!(controller.append_display_plan(&mut plan), Ok(()));
        assert!(plan.iommu_bindings().is_empty());
        assert_eq!(kernel.calls.len(), 1);
        assert_eq!(controller.snapshot(), snapshot);
    }

    #[test]
    fn root_failure_other_than_zero_reply_enosys_stays_quarantined() {
        let mut written = wire::Reply::default();
        written.endpoint_count = 1;
        for (status, reply) in [
            (-abi::errno::EIO, wire::Reply::default()),
            (-abi::errno::EPERM, wire::Reply::default()),
            (-abi::errno::EBUSY, wire::Reply::default()),
            (-abi::errno::EINVAL, wire::Reply::default()),
            (1, wire::Reply::default()),
            (-abi::errno::ENOSYS, written),
            (-abi::errno::ENOSYS, wire::Reply::empty()),
        ] {
            let controller = EndpointController::new();
            let mut calls = Vec::new();
            assert_eq!(
                controller.prepare(|r| {
                    calls.push(r.operation);
                    ControlOutcome { status, reply }
                }),
                Err(Error::UncertainCommand {
                    operation: wire::ACQUIRE_ROOT,
                    status
                })
            );
            let snapshot = controller.snapshot();
            assert_eq!(snapshot.state, State::Quarantined);
            assert_eq!(snapshot.pending_operation, Some(wire::ACQUIRE_ROOT));
            assert_eq!(snapshot.observed_status, Some(status));
            assert_eq!(calls, [wire::ACQUIRE_ROOT]);
        }
    }

    #[test]
    fn enosys_after_a_successful_root_effect_stays_quarantined() {
        for operation in [
            wire::QUERY_ENDPOINT,
            wire::OPEN_ENDPOINT,
            wire::CREATE_DOMAIN,
            wire::ATTACH,
            wire::RELEASE,
        ] {
            let controller = EndpointController::new();
            let inputs = if operation == wire::RELEASE {
                &[][..]
            } else {
                &[true, true][..]
            };
            let mut kernel = ModelKernel::new(inputs);
            let result = controller.prepare(|r| {
                let outcome = kernel.invoke(r);
                if r.operation == operation {
                    return ControlOutcome {
                        status: -abi::errno::ENOSYS,
                        reply: wire::Reply::default(),
                    };
                }
                outcome
            });
            assert_eq!(
                result,
                Err(Error::UncertainCommand {
                    operation,
                    status: -abi::errno::ENOSYS
                })
            );
            let snapshot = controller.snapshot();
            assert_eq!(snapshot.state, State::Quarantined);
            assert!(snapshot.root_retained);
            assert!(snapshot.attempted_commands > 1);
            assert_eq!(snapshot.pending_operation, Some(operation));
        }
    }

    #[test]
    fn root_enosys_classification_requires_a_fresh_effect_free_prefix() {
        let request = wire::Request::new(wire::ACQUIRE_ROOT);
        let unavailable = ControlOutcome {
            status: -abi::errno::ENOSYS,
            reply: wire::Reply::default(),
        };
        let fresh = || {
            let mut owned = Owned::new();
            owned.state = State::Preparing;
            owned.sequence = 1;
            owned.pending = Some(request);
            owned
        };
        assert!(fresh().root_runtime_unavailable_before_effect(&request, &unavailable));
        let prior_effects: [fn(&mut Owned); 9] = [
            |o| o.sequence = 2,
            |o| o.pending = None,
            |o| o.state = State::Unstarted,
            |o| o.root = Some(wire::Reply::empty()),
            |o| o.input_count = 1,
            |o| o.graphics_attempted = true,
            |o| o.config_reads = 1,
            |o| o.pending = Some(wire::Request::new(wire::RELEASE)),
            |o| o.state = State::Quarantined,
        ];
        for mutate in prior_effects {
            let mut owned = fresh();
            mutate(&mut owned);
            assert!(!owned.root_runtime_unavailable_before_effect(&request, &unavailable));
        }
        let release = wire::Request::new(wire::RELEASE);
        let mut owned = fresh();
        owned.pending = Some(release);
        assert!(!owned.root_runtime_unavailable_before_effect(&release, &unavailable));
    }

    #[test]
    fn second_attach_unknown_keeps_first_binding_and_raw_output_without_cleanup_or_replay() {
        for status in [-abi::errno::EIO, -abi::errno::EPERM, -abi::errno::EBUSY, 1] {
            let controller = EndpointController::new();
            let mut kernel = ModelKernel::new(&[true, true]);
            let mut attaches = 0;
            let result = controller.prepare(|r| {
                let mut result = kernel.invoke(r);
                if r.operation == wire::ATTACH {
                    attaches += 1;
                    if attaches == 2 {
                        result.status = status;
                    }
                }
                result
            });
            assert_eq!(
                result,
                Err(Error::UncertainCommand {
                    operation: wire::ATTACH,
                    status
                })
            );
            let state = controller.snapshot();
            assert_eq!(state.state, State::Quarantined);
            assert_eq!(
                (
                    state.endpoints_retained,
                    state.domains_retained,
                    state.bindings_retained
                ),
                (2, 2, 1)
            );
            assert_eq!(state.observed_status, Some(status));
            let observed_resource = controller.owned.lock().observed.unwrap().capability.res_id;
            assert_eq!(observed_resource, 0xf000_0301);
            assert!(
                kernel
                    .calls
                    .iter()
                    .all(|r| !matches!(r.operation, wire::RELEASE | wire::DETACH))
            );
            let before = kernel.calls.len();
            assert_eq!(controller.prepare(|r| kernel.invoke(r)), Err(Error::Replay));
            assert_eq!(kernel.calls.len(), before);
            assert_eq!(
                controller.append_display_plan(&mut display_plan()),
                Err(Error::NotReady)
            );
        }
    }

    #[test]
    fn unwind_retains_attempt_before_invocation_and_blocks_all_following_effects() {
        extern crate std;
        let controller = EndpointController::new();
        let mut kernel = ModelKernel::new(&[true, true]);
        let mut attaches = 0;
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            controller.prepare(|r| {
                assert_eq!(controller.snapshot().pending_operation, Some(r.operation));
                if r.operation == wire::ATTACH {
                    attaches += 1;
                    if attaches == 2 {
                        panic!("modeled syscall unwind");
                    }
                }
                kernel.invoke(r)
            })
        }));
        assert!(result.is_err());
        let state = controller.snapshot();
        assert_eq!(state.state, State::Preparing);
        assert_eq!(state.pending_operation, Some(wire::ATTACH));
        assert_eq!(state.bindings_retained, 1);
        assert_eq!(state.observed_status, None);
        let before = kernel.calls.len();
        assert_eq!(controller.prepare(|r| kernel.invoke(r)), Err(Error::Replay));
        assert_eq!(kernel.calls.len(), before);
        assert_eq!(
            controller.append_display_plan(&mut display_plan()),
            Err(Error::NotReady)
        );
    }

    #[test]
    fn wrong_returned_identity_generation_or_alias_never_becomes_a_plan() {
        for mutation in 0..7 {
            let controller = EndpointController::new();
            let mut kernel = ModelKernel::new(&[true, true]);
            let result = controller.prepare(|r| {
                let mut result = kernel.invoke(r);
                if r.operation == wire::ATTACH {
                    match mutation {
                        0 => result.reply.endpoint ^= 1,
                        1 => result.reply.endpoint_generation += 1,
                        2 => result.reply.hardware_domain += 1,
                        3 => result.reply.domain_generation += 1,
                        4 => result.reply.backend_incarnation += 1,
                        5 => result.reply.capability = r.root,
                        _ => result.reply.binding_generation = 0,
                    }
                }
                result
            });
            assert_eq!(
                result,
                Err(Error::InvalidReply {
                    operation: wire::ATTACH
                })
            );
            assert_eq!(controller.snapshot().state, State::Quarantined);
            assert_eq!(controller.snapshot().bindings_retained, 0);
            assert_eq!(
                controller.append_display_plan(&mut display_plan()),
                Err(Error::NotReady)
            );
            assert!(
                kernel
                    .calls
                    .iter()
                    .all(|r| !matches!(r.operation, wire::RELEASE | wire::DETACH))
            );
        }
    }

    #[test]
    fn duplicate_inventory_and_changed_open_descriptor_stop_before_binding() {
        for duplicate in [true, false] {
            let controller = EndpointController::new();
            let mut kernel = ModelKernel::new(&[true, true]);
            let result = controller.prepare(|r| {
                let mut result = kernel.invoke(r);
                if duplicate && r.operation == wire::QUERY_ENDPOINT && r.index == 1 {
                    result.reply.endpoint = 24;
                } else if !duplicate && r.operation == wire::OPEN_ENDPOINT {
                    result.reply.device += 1;
                }
                result
            });
            assert_eq!(
                result,
                Err(Error::InvalidReply {
                    operation: if duplicate {
                        wire::QUERY_ENDPOINT
                    } else {
                        wire::OPEN_ENDPOINT
                    }
                })
            );
            assert_eq!(controller.snapshot().bindings_retained, 0);
            assert!(kernel.calls.iter().all(|r| r.operation != wire::ATTACH));
        }
    }

    #[test]
    fn empty_inventory_release_error_retains_root_and_does_not_retry() {
        let controller = EndpointController::new();
        let mut kernel = ModelKernel::new(&[]);
        assert_eq!(
            controller.prepare(|r| {
                let mut result = kernel.invoke(r);
                if r.operation == wire::RELEASE {
                    result.status = -abi::errno::EIO;
                }
                result
            }),
            Err(Error::UncertainCommand {
                operation: wire::RELEASE,
                status: -abi::errno::EIO
            })
        );
        assert!(controller.snapshot().root_retained);
        assert_eq!(controller.snapshot().pending_operation, Some(wire::RELEASE));
        assert_eq!(controller.prepare(|r| kernel.invoke(r)), Err(Error::Replay));
    }

    #[test]
    fn plan_wrong_target_and_replay_do_not_mutate_custody_or_existing_capability_suffix() {
        let controller = EndpointController::new();
        let mut kernel = ModelKernel::new(&[true, true]);
        controller.prepare(|r| kernel.invoke(r)).unwrap();
        controller
            .prepare_transport(|r| kernel.read_config(r))
            .unwrap();
        let mut wrong = NamespaceProvisioningPlan::root();
        wrong
            .select_bootstrap_reserved_target(libos_common::spawn_policy::STORAGEOS_PID)
            .unwrap();
        assert_eq!(
            controller.append_display_plan(&mut wrong),
            Err(Error::InvalidPlan)
        );
        assert!(wrong.iommu_bindings().is_empty());
        let mut exact = display_plan();
        controller.append_display_plan(&mut exact).unwrap();
        let digest = libos_common::initial_image_registration::initial_image_plan_digest_v1(&exact);
        assert_eq!(
            controller.append_display_plan(&mut exact),
            Err(Error::InvalidPlan)
        );
        assert_eq!(
            libos_common::initial_image_registration::initial_image_plan_digest_v1(&exact),
            digest
        );
        assert_eq!(controller.snapshot().bindings_retained, 2);
    }

    // ---- The block-device class (#190 dev-2). Host models of production
    // helpers only: no fixture reply authenticates a Kernel cap, PCI device,
    // DMA, receiver execution or live activation.

    const BLOCK: u16 = 0x1042;
    fn storage_plan() -> NamespaceProvisioningPlan {
        let mut plan = NamespaceProvisioningPlan::root();
        plan.select_bootstrap_reserved_target(libos_common::spawn_policy::STORAGEOS_PID)
            .unwrap();
        plan
    }
    fn prepared_reply(count: u32) -> abi::iommu_activation::Reply {
        abi::iommu_activation::Reply {
            phase: abi::iommu_activation::PREPARED,
            nonce: 17,
            backend_incarnation: 7,
            endpoint_count: count,
            binding_count: count,
            inventory_digest: [1; 32],
            expected_binding_digest: [2; 32],
        }
    }
    /// Root preparation of `devices`: the inputs, the GPU row, then the
    /// block-device row, as the native bootstrap orders them.
    fn optional_members(
        devices: &[u16],
    ) -> (
        EndpointController,
        super::super::graphics_controller::tests::Model,
        Result<(), Error>,
    ) {
        let (controller, mut port) = super::super::graphics_controller::tests::fixture_ids(devices);
        controller
            .prepare_graphics_with(
                &super::super::graphics_controller::Controller::graphics(),
                &mut port,
            )
            .unwrap();
        let storage = controller.prepare_storage_with(
            &super::super::graphics_controller::Controller::storage(),
            &mut port,
        );
        (controller, port, storage)
    }

    #[test]
    fn modern_network_joins_after_the_discovered_members_and_requires_a_unique_nic() {
        for (devices, count) in [
            (&[0x1052, 0x1052][..], 2),
            (&[0x1052, 0x1052, 0x1041], 3),
            (&[0x1052, 0x1052, 0x1050, 0x1042, 0x1041], 5),
        ] {
            let (controller, mut port, storage) = optional_members(devices);
            storage.unwrap();
            let network = super::super::graphics_controller::Controller::network();
            controller
                .prepare_network_with(&network, &mut port)
                .unwrap();
            assert_eq!(controller.holds(&NETWORK), devices.contains(&0x1041));
            assert_eq!(controller.snapshot().bindings_retained, count);
            assert_eq!(
                controller.prepare_network_with(&network, &mut port),
                Err(Error::Replay)
            );
        }
        let (controller, mut port, storage) = optional_members(&[0x1052, 0x1052, 0x1041, 0x1041]);
        storage.unwrap();
        assert!(
            controller
                .prepare_network_with(
                    &super::super::graphics_controller::Controller::network(),
                    &mut port
                )
                .is_err()
        );
        assert!(!controller.holds(&NETWORK));
    }

    #[test]
    fn absent_block_device_leaves_the_input_cohort_and_proposes_nothing_to_storageos() {
        for (devices, members) in [
            (&[0x1052, 0x1052][..], 2u32),
            (&[0x1052, 0x1052, 0x1050][..], 3),
        ] {
            let (controller, _, storage) = optional_members(devices);
            storage.unwrap();
            assert!(controller.holds(&INPUT));
            assert!(!controller.holds(&STORAGE));
            assert_eq!(controller.peripheral_block(Peripheral::Block), None);
            assert_eq!(controller.snapshot().bindings_retained, members as usize);
            controller
                .prepare_activation_with(|request, output| {
                    assert_eq!(request.binding_count, members);
                    *output = prepared_reply(members).encode();
                    0
                })
                .unwrap();
            let mut plan = storage_plan();
            for readiness in [
                super::super::EndpointActivationReadiness::Ready,
                super::super::EndpointActivationReadiness::Pending,
            ] {
                controller
                    .append_peripheral_plan(Peripheral::Block, &mut plan, readiness)
                    .unwrap();
                assert!(plan.iommu_bindings().is_empty());
            }
            // The Display plan keeps exactly the input and GPU bindings.
            let mut display = display_plan();
            controller.append_display_plan(&mut display).unwrap();
            assert_eq!(display.iommu_bindings().len(), members as usize);
            assert!(
                display
                    .iommu_bindings()
                    .iter()
                    .all(|g| g.purpose != abi::iommu_bootinfo::PURPOSE_STORAGE)
            );
        }
    }

    #[test]
    fn other_device_ids_never_bind_and_two_block_devices_are_unsupported_topology() {
        // Transitional (legacy) virtio-blk and modern ids of other classes
        // are not the STORAGE row.
        for other in [0x1001, 0x1041, 0x1043] {
            let (controller, port, storage) = optional_members(&[0x1052, 0x1052, other]);
            storage.unwrap();
            assert!(!controller.holds(&STORAGE));
            assert!(
                port.kernel
                    .calls
                    .iter()
                    .filter(|r| r.operation == wire::OPEN_ENDPOINT)
                    .count()
                    == INPUT.count
            );
        }
        let (controller, port, storage) = optional_members(&[0x1052, 0x1052, BLOCK, BLOCK]);
        assert_eq!(
            storage,
            Err(Error::StorageControl(
                super::super::graphics_controller::Error::UnsupportedTopology
            ))
        );
        assert_eq!(controller.snapshot().state, State::Quarantined);
        assert!(!controller.holds(&STORAGE));
        // Only the inputs were opened; no block endpoint, domain or binding.
        assert_eq!(
            port.kernel
                .calls
                .iter()
                .filter(|r| r.operation == wire::OPEN_ENDPOINT)
                .count(),
            INPUT.count
        );
        assert!(
            controller
                .prepare_activation_with(|_, _| panic!("unsupported block topology"))
                .is_err()
        );
        let mut plan = storage_plan();
        assert!(
            controller
                .append_peripheral_plan(
                    Peripheral::Block,
                    &mut plan,
                    super::super::EndpointActivationReadiness::Ready
                )
                .is_err()
        );
        assert!(plan.iommu_bindings().is_empty());
    }

    #[test]
    fn block_device_preparation_follows_the_gpu_and_joins_one_cohort_after_it() {
        for (devices, index) in [
            (&[0x1052, 0x1052, BLOCK][..], 2usize),
            (&[0x1052, BLOCK, 0x1050, 0x1052][..], 3),
        ] {
            let (controller, _, storage) = optional_members(devices);
            storage.unwrap();
            assert!(controller.holds(&STORAGE));
            assert_eq!(controller.owned.lock().storage_cohort_index(), index);
            let block = controller.owned.lock().storage.unwrap();
            let count = index as u32 + 1;
            controller
                .prepare_activation_with(|request, output| {
                    assert_eq!(request.binding_count, count);
                    assert_eq!(request.bindings[index], block.binding.capability);
                    *output = prepared_reply(count).encode();
                    0
                })
                .unwrap();
            // The Display plan never carries the block binding.
            let mut display = display_plan();
            controller.append_display_plan(&mut display).unwrap();
            assert_eq!(display.iommu_bindings().len(), index);
        }
        // The block row is prepared only after the GPU row, once.
        let (controller, mut port) =
            super::super::graphics_controller::tests::fixture_ids(&[0x1052, 0x1052, BLOCK]);
        assert_eq!(
            controller.prepare_storage_with(
                &super::super::graphics_controller::Controller::storage(),
                &mut port
            ),
            Err(Error::Replay)
        );
        let (controller, mut port, storage) = optional_members(&[0x1052, 0x1052, BLOCK]);
        storage.unwrap();
        assert_eq!(
            controller.prepare_storage_with(
                &super::super::graphics_controller::Controller::storage(),
                &mut port
            ),
            Err(Error::Replay)
        );
    }

    #[test]
    fn complete_four_member_retirement_has_seventeen_exact_effects_last_member_first() {
        let (controller, mut port, storage) = optional_members(&[0x1052, 0x1052, 0x1050, BLOCK]);
        storage.unwrap();
        let mut calls = Vec::new();
        controller
            .retire_with(|request| {
                calls.push(*request);
                port.kernel.invoke(request)
            })
            .unwrap();
        assert_eq!(calls.len(), 17);
        assert_eq!(controller.snapshot().state, State::Retired);
        assert_eq!(controller.snapshot().bindings_retained, 0);
        assert_eq!({ calls[0].first.res_id }, 0xf000_0303);
        assert_eq!({ calls[4].first.res_id }, 0xf000_0302);
        assert_eq!({ calls[16].first.res_id }, 0xf000_0001);
    }

    /// The inputs' transaction with the block device's positive window in
    /// the place the activation steps give it: its queue and device before
    /// the input fences, its window after the input positive window and
    /// before the denied one.
    struct StorageCohort {
        controller: EndpointController,
        queues: super::super::endpoint_queue::tests::Model<'static>,
        devices: super::super::endpoint_device::tests::Model,
        block_queue: super::super::storage_probe::tests::Model,
        block_device: super::super::endpoint_device::tests::Model<1>,
        block_ram: super::super::endpoint_ram::tests::Model,
        input_ram: super::super::endpoint_ram::tests::Model,
    }
    fn storage_cohort() -> StorageCohort {
        let (controller, _, storage) = optional_members(&[0x1052, 0x1052, BLOCK]);
        storage.unwrap();
        controller
            .prepare_activation_with(|_, output| {
                *output = prepared_reply(3).encode();
                0
            })
            .unwrap();
        let mut block_ram = super::super::endpoint_ram::tests::Model::selected(2);
        controller
            .prepare_peripheral_ram_with(Peripheral::Block, &mut block_ram)
            .unwrap();
        let mut input_ram = super::super::endpoint_ram::tests::Model::default();
        controller.prepare_ram_with(&mut input_ram).unwrap();
        let mut queues = super::super::endpoint_queue::tests::Model::default();
        let mut devices = super::super::endpoint_device::tests::Model::new(
            controller.ram.device_mappings().unwrap(),
        );
        controller
            .reserve_device_guards_with(
                1,
                super::super::endpoint_device::tests::receiver(),
                &mut devices,
            )
            .unwrap();
        controller
            .prepare_receiver_queues_with(
                receiver_views(&controller),
                [
                    super::super::endpoint_queue::StatusTarget::Own,
                    super::super::endpoint_queue::StatusTarget::Guard(
                        controller.denied_guard_iova(1).unwrap(),
                    ),
                ],
                &mut queues,
            )
            .unwrap();
        let target_root = CapToken {
            res_id: abi::capability::ResId::make(abi::proc::ENV_ROOT_RESOURCE_TYPE, 5).0,
            rights: abi::proc::ENV_ROOT_CAPABILITY_RIGHTS_V1,
            mac: 91,
        };
        let (_, mut descriptor, _) = controller
            .receiver_projection_operands(STORAGE_RECEIVER_SLOT, 5, target_root)
            .unwrap();
        descriptor.generation = 9;
        descriptor.address_space_incarnation = 8;
        let view = controller
            .receiver_view(STORAGE_RECEIVER_SLOT, descriptor)
            .unwrap();
        let mut block_queue = super::super::storage_probe::tests::Model::new();
        controller
            .prepare_peripheral_receiver_queue_with(Peripheral::Block, Ok(view), &mut block_queue)
            .unwrap();
        let [mapping] = controller.peripheral[Peripheral::Block as usize]
            .ram
            .selected_mappings::<1>()
            .unwrap();
        let endpoint = controller.owned.lock().storage.unwrap().endpoint;
        let mut block_device =
            super::super::endpoint_device::tests::Model::single_member(mapping, endpoint, 2);
        controller
            .prepare_peripheral_device_with(
                Peripheral::Block,
                1,
                super::super::endpoint_device::tests::receiver(),
                &mut block_device,
            )
            .unwrap();
        controller.fence_devices_with(&mut devices).unwrap();
        controller
            .capture_status_baselines_with(&mut queues)
            .unwrap();
        controller
            .prepare_positive_window_with(0, &mut devices)
            .unwrap();
        assert!(
            controller
                .poll_positive_with(&mut devices, &mut queues)
                .unwrap()
                .is_some()
        );
        block_queue.mark_armed_and_cpu_fenced();
        let completion = controller
            .poll_peripheral_positive_with(Peripheral::Block, &mut block_device, &mut block_queue)
            .unwrap()
            .unwrap();
        assert_eq!(completion.endpoint, endpoint.endpoint);
        assert_eq!(completion.mapping_generation, mapping.mapping_generation);
        assert_eq!(block_queue.notified, 1);
        controller
            .retire_peripheral_ram_with(Peripheral::Block, &mut block_ram)
            .unwrap();
        assert!(controller.peripheral_probe_complete(Peripheral::Block));
        StorageCohort {
            controller,
            queues,
            devices,
            block_queue,
            block_device,
            block_ram,
            input_ram,
        }
    }
    fn evidence(count: u32) -> abi::iommu_activation::Evidence {
        abi::iommu_activation::Evidence {
            rejection_count: 6,
            rejection_mask: abi::iommu_activation::REJECTION_KINDS,
            rejection_audit_digest: [3; 32],
            nonce: 17,
            backend: 7,
            owner_pid: 1,
            root_resource: 0xf000_0001,
            root_incarnation: 7,
            binding_count: count,
            endpoint_count: count,
            mapping_count: count,
            retired_mappings: count,
            device_count: count,
            retired_devices: count,
            inventory_digest: [1; 32],
            expected_binding_digest: [2; 32],
            command_acknowledged_route_model_digest: [4; 32],
            map_terminal_digest: [5; 32],
            device_terminal_digest: [6; 32],
            positive_ram_before_digest: [7; 32],
            positive_ram_after_digest: [8; 32],
            denied_audits_digest: [9; 32],
            positive_count: count - 1,
            denied_count: 1,
            first_command: 1,
            last_command: 2,
            next_command: 3,
        }
    }

    #[test]
    fn block_device_positive_window_and_cohort_denied_window_build_the_storageos_proposal() {
        use sha2::{Digest, Sha256};
        let mut cohort = storage_cohort();
        let c = &cohort.controller;
        // A completed GET_ID alone does not make the block device activatable.
        assert_eq!(
            c.peripheral_block(Peripheral::Block),
            Some(StorageBlock::NoCohortDeniedWindow)
        );
        c.prepare_denied_window_with(1, &mut cohort.devices)
            .unwrap();
        assert!(
            c.poll_denied_with(&mut cohort.devices, &mut cohort.queues)
                .unwrap()
        );
        c.cancel_devices_with(&mut cohort.devices).unwrap();
        c.retire_ram_with(&mut cohort.input_ram).unwrap();
        assert_eq!(
            c.peripheral_block(Peripheral::Block),
            Some(StorageBlock::NotCommitted)
        );
        c.observe_activation_evidence_with(1, |_, output| {
            *output = evidence(3).encode();
            0
        })
        .unwrap();
        c.commit_activation_with(|_, output| {
            *output = abi::iommu_activation::CommitReceipt {
                nonce: 17,
                backend: 7,
                domain_epoch: 17,
                evidence_digest: Sha256::digest(evidence(3).encode()).into(),
                final_journal_digest: [10; 32],
            }
            .encode();
            0
        })
        .unwrap();
        assert_eq!(c.peripheral_block(Peripheral::Block), None);
        // The activation steps (ordinary DMA included) must also be ready.
        let mut plan = storage_plan();
        for readiness in [
            super::super::EndpointActivationReadiness::Pending,
            super::super::EndpointActivationReadiness::Failed,
        ] {
            assert_eq!(
                c.append_peripheral_plan(Peripheral::Block, &mut plan, readiness),
                Err(Error::StorageNotActivatable(
                    StorageBlock::ActivationNotReady
                ))
            );
            assert!(plan.iommu_bindings().is_empty());
        }
        c.append_peripheral_plan(
            Peripheral::Block,
            &mut plan,
            super::super::EndpointActivationReadiness::Ready,
        )
        .unwrap();
        let block = c.owned.lock().storage.unwrap();
        assert_eq!(plan.iommu_bindings().len(), 1);
        let grant = plan.iommu_bindings()[0];
        assert_eq!(grant.purpose, abi::iommu_bootinfo::PURPOSE_STORAGE);
        assert_eq!(grant.binding, block.binding.capability);
        assert_eq!(grant.endpoint, block.binding.endpoint);
        assert_eq!({ grant.controller_root.res_id }, 0xf000_0001);
        use super::super::input_projection::{EndpointProjectionOwner, Operation, Outcome};
        let (operand, _) = c
            .peripheral_projection_operands(Peripheral::Block, &plan)
            .unwrap();
        let entry = c.storage_transport_entry(&plan).unwrap();
        assert_eq!(entry.binding, grant.binding);
        assert_eq!(entry.endpoint, grant.endpoint);
        let root = |pid| CapToken {
            res_id: abi::capability::ResId::make(abi::proc::ENV_ROOT_RESOURCE_TYPE, pid).0,
            rights: abi::proc::ENV_ROOT_CAPABILITY_RIGHTS_V1,
            mac: 23,
        };
        let storage_root = root(STORAGE.binding_receiver_pid);
        let owner = EndpointProjectionOwner::prepare_storage(operand, &plan).unwrap();
        assert!(
            owner
                .bind_created_root(root(INPUT.binding_receiver_pid), &plan)
                .is_err()
        );
        assert!(
            owner
                .bind_created_root(storage_root, &display_plan())
                .is_err()
        );
        owner.bind_created_root(storage_root, &plan).unwrap();
        let descriptor = abi::endpoint_mmio::Descriptor {
            version: abi::endpoint_mmio::VERSION,
            size: 64,
            flags: abi::endpoint_mmio::DEVICE_NX_FLAGS,
            generation: 11,
            endpoint_resource: entry.endpoint_resource,
            endpoint: entry.endpoint,
            endpoint_incarnation: entry.endpoint_incarnation,
            address_space_incarnation: 12,
            virtual_start: entry.virtual_start,
            byte_len: u64::from(entry.byte_len),
            permissions: 3,
            page_count: entry.byte_len / 4096,
        };
        owner
            .project_all_with(|operation| {
                let copy = match operation {
                    Operation::Project(request) => {
                        assert_eq!(request.target_root, storage_root);
                        assert_eq!(request.endpoint, operand.endpoint.capability);
                        assert_eq!(request.target_va, entry.virtual_start);
                        assert_eq!(request.bar_offset, operand.window.bar_offset);
                        abi::endpoint_mmio::Descriptor::default()
                    }
                    Operation::Query(request) => {
                        assert_eq!(request.target_root, storage_root);
                        assert_eq!(request.endpoint, operand.endpoint.capability);
                        descriptor
                    }
                    Operation::Unproject(_) => panic!("publication must not unproject"),
                };
                Outcome {
                    status: 0,
                    descriptor: copy,
                }
            })
            .unwrap();
        assert_eq!(owner.projected_incarnation(storage_root), Ok(12));
        assert!(
            owner
                .projected_incarnation(root(INPUT.binding_receiver_pid))
                .is_err()
        );
        owner
            .retire_exact_with(|operation| {
                let Operation::Unproject(request) = operation else {
                    panic!("retirement uses only retained unproject operands");
                };
                assert_eq!(request.target_root, storage_root);
                assert_eq!(request.endpoint, operand.endpoint.capability);
                assert_eq!(request.generation, descriptor.generation);
                Outcome {
                    status: 0,
                    descriptor: abi::endpoint_mmio::Descriptor::default(),
                }
            })
            .unwrap();
        assert!(owner.is_retired());
        // Never for the Display plan, and a plan is proposed once.
        assert_eq!(
            c.append_peripheral_plan(
                Peripheral::Block,
                &mut display_plan(),
                super::super::EndpointActivationReadiness::Ready
            ),
            Err(Error::InvalidPlan)
        );
        assert_eq!(
            c.append_peripheral_plan(
                Peripheral::Block,
                &mut plan,
                super::super::EndpointActivationReadiness::Ready
            ),
            Err(Error::InvalidPlan)
        );
        let mut display = display_plan();
        c.append_display_plan(&mut display).unwrap();
        assert_eq!(display.iommu_bindings().len(), 2);
        // No effect was replayed on the block device after its window.
        let effects = (cohort.block_device.log.len(), cohort.block_queue.log.len());
        assert!(
            c.poll_peripheral_positive_with(
                Peripheral::Block,
                &mut cohort.block_device,
                &mut cohort.block_queue
            )
            .is_err()
        );
        assert!(
            c.retire_peripheral_ram_with(Peripheral::Block, &mut cohort.block_ram)
                .is_ok()
        );
        assert_eq!(
            (cohort.block_device.log.len(), cohort.block_queue.log.len()),
            effects
        );
    }

    /// Option A's rule: the block device has only a positive window, so it is
    /// activatable only with another member's denied window the Kernel
    /// accepted. Missing (not run yet) or failed, there is no proposal and no
    /// commit.
    #[test]
    fn missing_or_failed_cohort_denied_window_leaves_the_block_device_unactivatable() {
        let cohort = storage_cohort();
        let mut plan = storage_plan();
        assert_eq!(
            cohort.controller.append_peripheral_plan(
                Peripheral::Block,
                &mut plan,
                super::super::EndpointActivationReadiness::Ready
            ),
            Err(Error::StorageNotActivatable(
                StorageBlock::NoCohortDeniedWindow
            ))
        );
        assert!(plan.iommu_bindings().is_empty());
        for failure in 24..32 {
            let mut cohort = storage_cohort();
            let c = &cohort.controller;
            cohort.devices.fail = Some(failure);
            if c.prepare_denied_window_with(1, &mut cohort.devices).is_ok() {
                assert!(
                    c.poll_denied_with(&mut cohort.devices, &mut cohort.queues)
                        .is_err()
                );
            }
            assert_eq!(c.snapshot().state, State::Quarantined);
            assert_eq!(
                c.peripheral_block(Peripheral::Block),
                Some(StorageBlock::NoCohortDeniedWindow)
            );
            let mut plan = storage_plan();
            assert!(
                c.append_peripheral_plan(
                    Peripheral::Block,
                    &mut plan,
                    super::super::EndpointActivationReadiness::Ready
                )
                .is_err()
            );
            assert!(plan.iommu_bindings().is_empty());
        }
    }

    /// The cohort's existing denied-window failure still fails the whole
    /// activation when a block device is in it: no evidence, commit, ordinary
    /// DMA or controller retirement follows.
    #[test]
    fn cohort_denied_window_failure_still_fails_the_whole_activation_with_a_block_device() {
        for failure in 24..32 {
            let mut cohort = storage_cohort();
            let c = &cohort.controller;
            cohort.devices.fail = Some(failure);
            if c.prepare_denied_window_with(1, &mut cohort.devices).is_ok() {
                assert!(
                    c.poll_denied_with(&mut cohort.devices, &mut cohort.queues)
                        .is_err()
                );
            }
            assert_eq!(c.snapshot().state, State::Quarantined);
            let count = (cohort.devices.log.len(), cohort.queues.log.len());
            assert!(c.cancel_devices_with(&mut cohort.devices).is_err());
            assert!(
                c.observe_activation_evidence_with(1, |_, _| panic!("failed denied window"))
                    .is_err()
            );
            assert!(
                c.commit_activation_with(|_, _| panic!("failed denied window"))
                    .is_err()
            );
            assert!(c.ordinary_dma_scope().is_err());
            assert!(c.activation_commit_receipt().is_none());
            assert!(c.retire_with(|_| panic!("failed denied window")).is_err());
            assert_eq!((cohort.devices.log.len(), cohort.queues.log.len()), count);
        }
    }

    /// A lease refusal or an expired lease budget before the block queue has
    /// a view starts no queue effect; the step fails with the lease's status
    /// and no retry count is added on top of the owner's budget.
    #[test]
    fn block_queue_step_without_a_view_or_past_the_lease_budget_has_no_effect() {
        struct NoEffect;
        impl super::super::storage_probe::Io for NoEffect {
            fn poll(
                &mut self,
                _: &super::super::storage_probe::Scope,
                _: super::super::storage_probe::Operation,
                _: &mut super::super::storage_probe::Output,
            ) -> core::task::Poll<isize> {
                panic!("no receiver view permits no block operation")
            }
        }
        let (controller, _, storage) = optional_members(&[0x1052, 0x1052, BLOCK]);
        storage.unwrap();
        for status in [PENDING, PENDING, -abi::errno::EBUSY, -abi::errno::ETIMEDOUT] {
            assert_eq!(
                controller.prepare_peripheral_receiver_queue_with(
                    Peripheral::Block,
                    Err(status),
                    &mut NoEffect
                ),
                Err(status)
            );
            assert_eq!(controller.snapshot().state, State::TransportPrepared);
            assert_eq!(controller.snapshot().storage_queue, None);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Error {
    Replay,
    NotReady,
    InvalidPlan,
    PlanCapacity,
    UnsupportedTopology(u32),
    UncertainCommand { operation: u32, status: isize },
    IommuRuntimeUnavailable,
    InvalidReply { operation: u32 },
    TransportMetadata(crate::virtio_pci_transport::Error),
    Activation(super::endpoint_activation::Error),
    Ram(super::endpoint_ram::Error),
    Queue(super::endpoint_queue::Error),
    Device(super::endpoint_device::Error),
    Graphics(super::graphics_probe::Error),
    GraphicsControl(super::graphics_controller::Error),
    Storage(super::storage_probe::Error),
    StorageControl(super::graphics_controller::Error),
    NetworkControl(super::graphics_controller::Error),
    StorageNotActivatable(StorageBlock),
}

/// Local diagnostic state, not an activation or delegated-holder receipt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Snapshot {
    pub state: State,
    pub attempted_commands: u32,
    pub pending_operation: Option<u32>,
    pub observed_status: Option<isize>,
    pub root_retained: bool,
    pub endpoints_retained: usize,
    pub domains_retained: usize,
    pub bindings_retained: usize,
    pub discovered_inputs: u32,
    pub config_reads: u32,
    pub transport_plans_retained: usize,
    pub activation: super::endpoint_activation::Snapshot,
    pub ram: super::endpoint_ram::Snapshot,
    pub queues: super::endpoint_queue::Snapshot,
    pub devices: super::endpoint_device::Snapshot,
    pub graphics_ram: super::endpoint_ram::Snapshot,
    pub graphics_devices: super::endpoint_device::Snapshot,
    pub graphics_queue: Option<super::graphics_probe::Phase>,
    pub storage_ram: super::endpoint_ram::Snapshot,
    pub storage_devices: super::endpoint_device::Snapshot,
    pub storage_queue: Option<super::storage_probe::Phase>,
}

fn denied_audit_matches(audit: &abi::iommu_activation::DeniedAudit, sealed: bool) -> bool {
    if !audit.valid()
        || audit.queue_invalidated
        || audit.rejected_used.is_some()
        || audit.phase != if sealed { 4 } else { 2 }
        || (sealed && audit.count == 0)
    {
        return false;
    }
    use sha2::{Digest, Sha256};
    audit.records[..usize::from(audit.count)]
        .iter()
        .all(|record| {
            let raw = record.raw;
            let flags = u32::from_le_bytes(raw[4..8].try_into().unwrap());
            let endpoint = u32::from_le_bytes(raw[8..12].try_into().unwrap());
            let address = u64::from_le_bytes(raw[16..24].try_into().unwrap());
            raw[0] == 2
                && flags & (1 << 8) != 0
                && endpoint == audit.endpoint
                && address >= audit.guard_iova
                && address < audit.guard_iova.saturating_add(4096)
                && record.digest == <[u8; 32]>::from(Sha256::digest(raw))
        })
}

#[derive(Clone, Copy)]
struct Input {
    index: u32,
    description: wire::Reply,
    endpoint: Option<wire::Reply>,
    domain: Option<wire::Reply>,
    binding: Option<wire::Reply>,
    windows: Option<crate::virtio_pci_transport::ModernWindows>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PositivePhase {
    Arm,
    Dma,
    Queues,
    Stop,
    Complete,
}
#[derive(Clone, Copy)]
struct Negative {
    phase: PositivePhase,
    audit: Option<abi::iommu_activation::DeniedAudit>,
}
#[derive(Clone, Copy)]
struct Positive {
    phase: PositivePhase,
    dma: Option<super::endpoint_queue::StatusDmaObservation>,
}
struct Owned {
    state: State,
    root: Option<wire::Reply>,
    inputs: [Option<Input>; INPUT.count],
    graphics_attempted: bool,
    graphics: Option<super::graphics_controller::Member>,
    graphics_positive: Option<PositivePhase>,
    graphics_stage: u8,
    graphics_failure: Option<libos_common::input_bootstrap_export::GraphicsPositiveFailureV1>,
    network_attempted: bool,
    network: Option<super::graphics_controller::Member>,
    storage_attempted: bool,
    storage: Option<super::graphics_controller::Member>,
    peripheral_positive: [Option<PositivePhase>; 2],
    input_count: u32,
    sequence: u32,
    // Attempted is installed before the syscall; ambiguous output is retained
    // even when it cannot become a trusted Root/Endpoint/Domain/Binding operand.
    pending: Option<wire::Request>,
    observed: Option<wire::Reply>,
    observed_status: Option<isize>,
    config_reads: u32,
    config_observed: Option<wire::PciConfigReadV2>,
    retirement_cursor: u8,
    device_receiver_pid: Option<u32>,
    positive: Option<Positive>,
    negative: Option<Negative>,
}

impl Owned {
    const fn new() -> Self {
        Self {
            state: State::Unstarted,
            root: None,
            inputs: [None; INPUT.count],
            graphics_attempted: false,
            graphics: None,
            graphics_positive: None,
            graphics_stage: 0,
            graphics_failure: None,
            network_attempted: false,
            network: None,
            storage_attempted: false,
            storage: None,
            peripheral_positive: [None; 2],
            input_count: 0,
            sequence: 0,
            pending: None,
            observed: None,
            observed_status: None,
            config_reads: 0,
            config_observed: None,
            retirement_cursor: 0,
            device_receiver_pid: None,
            positive: None,
            negative: None,
        }
    }

    fn fresh_cap(&self, cap: CapToken) -> bool {
        wire::dma_binding_selector_v2_canonical(cap)
            && self.root.is_none_or(|r| r.capability.res_id != cap.res_id)
            && self.inputs.iter().flatten().all(|input| {
                [input.endpoint, input.domain, input.binding]
                    .into_iter()
                    .flatten()
                    .all(|r| r.capability.res_id != cap.res_id)
            })
            && [self.graphics, self.storage, self.network]
                .iter()
                .flatten()
                .all(|member| {
                    [member.endpoint, member.domain, member.binding]
                        .iter()
                        .all(|item| item.capability.res_id != cap.res_id)
                })
    }
    /// Cohort order of the optional members: the GPU, then the block device.
    fn optional_members(&self) -> impl Iterator<Item = super::graphics_controller::Member> {
        [self.graphics, self.storage, self.network]
            .into_iter()
            .flatten()
    }
    /// The block device's cohort slot (its activation binding index).
    fn storage_cohort_index(&self) -> usize {
        INPUT.count + usize::from(self.graphics.is_some())
    }
    fn member_count(&self) -> usize {
        INPUT.count + self.optional_members().count()
    }

    fn same_inventory(&self, reply: &wire::Reply) -> bool {
        self.root.is_some_and(|root| {
            reply.endpoint_count == root.endpoint_count
                && reply.backend_incarnation == root.backend_incarnation
        })
    }

    /// Classifies only the first ACQUIRE_ROOT of a fresh preparation. The
    /// aarch64 syscall zero-fills the reply before dispatch and maps
    /// `authority::Error::Unavailable` to ENOSYS without writing it. For
    /// ACQUIRE_ROOT, `control()` returns that error with no retained Runtime
    /// (its CAP guard captures no input and is dropped) and `execute()` only for
    /// an invalidated Runtime before `create_owner` claims a RES. No CAP/RES
    /// was published, so the outcome is known and effect-free. Any other
    /// status, any reply byte, or any earlier command keeps it uncertain.
    fn root_runtime_unavailable_before_effect(
        &self,
        request: &wire::Request,
        outcome: &ControlOutcome,
    ) -> bool {
        request.operation == wire::ACQUIRE_ROOT
            && outcome.status == -abi::errno::ENOSYS
            && outcome.reply == wire::Reply::default()
            && self.state == State::Preparing
            && self.sequence == 1
            && self.pending == Some(*request)
            && self.root.is_none()
            && self.input_count == 0
            && self.inputs.iter().all(Option::is_none)
            && !self.graphics_attempted
            && self.graphics.is_none()
            && !self.network_attempted
            && self.network.is_none()
            && !self.storage_attempted
            && self.storage.is_none()
            && self.config_reads == 0
            && self.positive.is_none()
            && self.negative.is_none()
    }
}

/// The production instance is static and owns the complete committed prefix.
/// It has no Drop-driven cleanup, detach port, preparation retry or reset port.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Peripheral {
    Block,
    Network,
}
impl Peripheral {
    fn class(self) -> EndpointClass {
        match self {
            Self::Block => STORAGE,
            Self::Network => NETWORK,
        }
    }
    fn member(self, owned: &Owned) -> Option<super::graphics_controller::Member> {
        match self {
            Self::Block => owned.storage,
            Self::Network => owned.network,
        }
    }
    fn index(self, owned: &Owned) -> usize {
        owned.storage_cohort_index() + usize::from(self == Self::Network && owned.storage.is_some())
    }
}
struct PeripheralProbe {
    ram: super::endpoint_ram::Manager,
    devices: super::endpoint_device::Manager<1>,
    queue: super::storage_probe::Manager,
}
impl PeripheralProbe {
    const fn new() -> Self {
        Self {
            ram: super::endpoint_ram::Manager::new(),
            devices: super::endpoint_device::Manager::new(),
            queue: super::storage_probe::Manager::new(),
        }
    }
}

pub(super) struct EndpointController {
    owned: Mutex<Owned>,
    activation: super::endpoint_activation::Owner,
    ram: super::endpoint_ram::Manager,
    queues: super::endpoint_queue::Manager,
    devices: super::endpoint_device::Manager,
    graphics_ram: super::endpoint_ram::Manager,
    graphics_devices: super::endpoint_device::Manager<{ GRAPHICS.count }>,
    graphics_queue: super::graphics_probe::Manager,
    peripheral: [PeripheralProbe; 2],
}

/// Keep the output bytes even on a syscall error. They remain untrusted.
pub(super) struct ControlOutcome {
    pub status: isize,
    pub reply: wire::Reply,
}

pub(super) struct ConfigOutcome {
    pub status: isize,
    pub reply: wire::PciConfigReadV2,
}

impl EndpointController {
    pub(super) fn prepare_graphics_with(
        &self,
        controller: &super::graphics_controller::Controller,
        port: &mut impl super::graphics_controller::Port,
    ) -> Result<(), Error> {
        let scope = self.begin_graphics_preparation()?;
        match controller
            .prepare_with(scope, port)
            .and_then(|()| controller.take_prepared())
        {
            Ok(prepared) => self.finish_graphics_preparation(prepared),
            Err(error) => {
                self.owned.lock().state = State::Quarantined;
                Err(Error::GraphicsControl(error))
            }
        }
    }
    /// Reserve the preparation state before a third endpoint is opened. No
    /// activation may begin until the one-use Graphics result is reconciled.
    pub(super) fn begin_graphics_preparation(
        &self,
    ) -> Result<super::graphics_controller::RootScope, Error> {
        let mut owned = self.owned.lock();
        if owned.state != State::TransportPrepared
            || owned.pending.is_some()
            || owned.graphics_attempted
            || self.activation.snapshot().phase != super::endpoint_activation::Phase::Empty
        {
            return Err(Error::Replay);
        }
        let root = owned.root.ok_or(Error::NotReady)?;
        let mut resources = [wire::Reply::default(); 6];
        for slot in 0..INPUT.count {
            let input = owned.inputs[slot].ok_or(Error::NotReady)?;
            if input.windows.is_none() {
                return Err(Error::NotReady);
            }
            resources[slot * 3] = input.endpoint.ok_or(Error::NotReady)?;
            resources[slot * 3 + 1] = input.domain.ok_or(Error::NotReady)?;
            resources[slot * 3 + 2] = input.binding.ok_or(Error::NotReady)?;
        }
        let scope = super::graphics_controller::RootScope::new(root, &resources)
            .ok_or(Error::InvalidPlan)?;
        owned.graphics_attempted = true;
        owned.state = State::Preparing;
        Ok(scope)
    }
    pub(super) fn finish_graphics_preparation(
        &self,
        prepared: super::graphics_controller::Prepared,
    ) -> Result<(), Error> {
        let mut owned = self.owned.lock();
        if owned.state != State::Preparing
            || !owned.graphics_attempted
            || owned.pending.is_some()
            || owned.graphics.is_some()
        {
            return Err(Error::Replay);
        }
        let root = owned.root.ok_or(Error::NotReady)?;
        let mut bindings = [wire::Reply::default(); INPUT.count];
        for slot in 0..INPUT.count {
            bindings[slot] = owned.inputs[slot]
                .and_then(|i| i.binding)
                .ok_or(Error::NotReady)?;
        }
        if !prepared.matches(&root, &bindings) {
            owned.state = State::Quarantined;
            return Err(Error::InvalidPlan);
        }
        owned.graphics = prepared.member();
        owned.state = State::TransportPrepared;
        Ok(())
    }
    pub(super) fn prepare_storage_with(
        &self,
        controller: &super::graphics_controller::Controller,
        port: &mut impl super::graphics_controller::Port,
    ) -> Result<(), Error> {
        let scope = self.begin_storage_preparation()?;
        match controller
            .prepare_with(scope, port)
            .and_then(|()| controller.take_prepared())
        {
            Ok(prepared) => self.finish_storage_preparation(prepared),
            Err(error) => {
                self.owned.lock().state = State::Quarantined;
                Err(Error::StorageControl(error))
            }
        }
    }
    /// The bindings prepared before the block device, in cohort order.
    fn prior_storage_members(owned: &Owned) -> Result<([wire::Reply; 9], usize), Error> {
        let mut resources = [wire::Reply::default(); 9];
        for slot in 0..INPUT.count {
            let input = owned.inputs[slot].ok_or(Error::NotReady)?;
            if input.windows.is_none() {
                return Err(Error::NotReady);
            }
            resources[slot * 3] = input.endpoint.ok_or(Error::NotReady)?;
            resources[slot * 3 + 1] = input.domain.ok_or(Error::NotReady)?;
            resources[slot * 3 + 2] = input.binding.ok_or(Error::NotReady)?;
        }
        let mut count = INPUT.count * 3;
        if let Some(graphics) = owned.graphics {
            resources[count] = graphics.endpoint;
            resources[count + 1] = graphics.domain;
            resources[count + 2] = graphics.binding;
            count += 3;
        }
        Ok((resources, count))
    }
    /// Reserve the preparation state before the block device's endpoint is
    /// opened. It follows the GPU's one-use preparation, and no activation
    /// may begin until its own one-use result is reconciled.
    pub(super) fn begin_storage_preparation(
        &self,
    ) -> Result<super::graphics_controller::RootScope, Error> {
        let mut owned = self.owned.lock();
        if owned.state != State::TransportPrepared
            || owned.pending.is_some()
            || !owned.graphics_attempted
            || owned.storage_attempted
            || self.activation.snapshot().phase != super::endpoint_activation::Phase::Empty
        {
            return Err(Error::Replay);
        }
        let root = owned.root.ok_or(Error::NotReady)?;
        let (resources, count) = Self::prior_storage_members(&owned)?;
        let scope = super::graphics_controller::RootScope::new(root, &resources[..count])
            .ok_or(Error::InvalidPlan)?;
        owned.storage_attempted = true;
        owned.state = State::Preparing;
        Ok(scope)
    }
    pub(super) fn finish_storage_preparation(
        &self,
        prepared: super::graphics_controller::Prepared,
    ) -> Result<(), Error> {
        let mut owned = self.owned.lock();
        if owned.state != State::Preparing
            || !owned.storage_attempted
            || owned.pending.is_some()
            || owned.storage.is_some()
        {
            return Err(Error::Replay);
        }
        let root = owned.root.ok_or(Error::NotReady)?;
        let (resources, count) = Self::prior_storage_members(&owned)?;
        let bindings: [wire::Reply; 3] = core::array::from_fn(|slot| resources[slot * 3 + 2]);
        if !prepared.matches(&root, &bindings[..count / 3]) {
            owned.state = State::Quarantined;
            return Err(Error::InvalidPlan);
        }
        owned.storage = prepared.member();
        owned.state = State::TransportPrepared;
        Ok(())
    }
    pub(super) fn prepare_network_with(
        &self,
        controller: &super::graphics_controller::Controller,
        port: &mut impl super::graphics_controller::Port,
    ) -> Result<(), Error> {
        let (root, resources, count) = {
            let mut owned = self.owned.lock();
            if owned.state != State::TransportPrepared
                || owned.pending.is_some()
                || !owned.storage_attempted
                || owned.network_attempted
                || self.activation.snapshot().phase != super::endpoint_activation::Phase::Empty
            {
                return Err(Error::Replay);
            }
            let root = owned.root.ok_or(Error::NotReady)?;
            let (prior, mut count) = Self::prior_storage_members(&owned)?;
            let mut resources = [wire::Reply::default(); 12];
            resources[..count].copy_from_slice(&prior[..count]);
            if let Some(member) = owned.storage {
                resources[count..count + 3].copy_from_slice(&[
                    member.endpoint,
                    member.domain,
                    member.binding,
                ]);
                count += 3;
            }
            owned.network_attempted = true;
            owned.state = State::Preparing;
            (root, resources, count)
        };
        let result = (|| {
            let scope = super::graphics_controller::RootScope::new(root, &resources[..count])
                .ok_or(Error::InvalidPlan)?;
            controller
                .prepare_with(scope, port)
                .map_err(Error::NetworkControl)?;
            let prepared = controller.take_prepared().map_err(Error::NetworkControl)?;
            let bindings: [wire::Reply; 4] = core::array::from_fn(|i| resources[i * 3 + 2]);
            if !prepared.matches(&root, &bindings[..count / 3]) {
                return Err(Error::InvalidReply {
                    operation: wire::ATTACH,
                });
            }
            Ok(prepared.member())
        })();
        let mut owned = self.owned.lock();
        match result {
            Ok(member) if owned.state == State::Preparing && owned.pending.is_none() => {
                owned.network = member;
                owned.state = State::TransportPrepared;
                Ok(())
            }
            other => {
                owned.state = State::Quarantined;
                Err(other.err().unwrap_or(Error::Replay))
            }
        }
    }
    pub(super) fn irq_routes_match(&self, view: &abi::pci_irq::View<'_>) -> bool {
        let owned = self.owned.lock();
        // One level-triggered route at the member's own requester id and
        // address, sealed for the exact device ids.
        let routed = |d: &wire::Reply, ids: (u16, u16)| {
            view.iter().any(|e| {
                e.endpoint == d.endpoint
                    && e.trigger == 4
                    && (e.bus, e.device, e.function) == (d.bus, d.device, d.function)
                    && (e.vendor_id, e.device_id) == ids
            })
        };
        view.header.source_owner == libos_common::spawn_policy::ORCHESTRATOROS_PID
            && view.header.target_pid == libos_common::spawn_policy::ORCHESTRATOROS_PID
            && owned.input_count == INPUT.count as u32
            && owned.inputs.iter().all(|input| {
                input.is_some_and(|i| {
                    let d = i.description;
                    !INPUT.irq_required || routed(&d, (d.vendor_id, d.device_id))
                })
            })
            && owned.graphics.is_none_or(|graphics| {
                !GRAPHICS.irq_required
                    || routed(&graphics.endpoint, (GRAPHICS.vendor_id, GRAPHICS.device_id))
            })
            && owned.storage.is_none_or(|storage| {
                !STORAGE.irq_required
                    || routed(&storage.endpoint, (STORAGE.vendor_id, STORAGE.device_id))
            })
    }
    /// Actual controller retirement after child DMA holders/MMIO are closed.
    /// Bounded `4 * members + 1` effects (9/13/17 for the actual 2/3/4-member
    /// cohort), durable pending and no retries/Drop-driven cleanup.
    pub(super) fn retire_with(
        &self,
        mut invoke: impl FnMut(&wire::Request) -> ControlOutcome,
    ) -> Result<(), Error> {
        {
            let mut owned = self.owned.lock();
            if owned.state == State::Retired {
                return Ok(());
            }
            if owned.state != State::TransportPrepared
                || !self.activation.can_retire()
                || !self.graphics_local_retired()
                || !self.peripheral_local_retired(Peripheral::Block)
                || !self.peripheral_local_retired(Peripheral::Network)
                || !self.ram.can_retire()
                || !self.queues.can_retire()
                || !self.devices.can_retire()
                || owned.pending.is_some()
                || owned.inputs.iter().any(|input| {
                    input.is_none_or(|i| {
                        i.binding.is_none() || i.domain.is_none() || i.endpoint.is_none()
                    })
                })
            {
                return Err(Error::NotReady);
            }
            owned.state = State::Retiring;
        }
        let member_count = self.owned.lock().member_count();
        let root_cursor = (member_count * 4) as u8;
        for cursor in 0..=root_cursor {
            let (request, kind, binding) = {
                let mut owned = self.owned.lock();
                if owned.state != State::Retiring
                    || owned.pending.is_some()
                    || owned.retirement_cursor != cursor
                {
                    return Err(Error::Replay);
                }
                let root = owned.root.ok_or(Error::NotReady)?;
                let (operation, cap, kind, binding) = if cursor == root_cursor {
                    (wire::RELEASE, root.capability, wire::KIND_ROOT, None)
                } else {
                    let slot = member_count - 1 - usize::from(cursor / 4);
                    let (endpoint, domain, binding) = if slot >= INPUT.count {
                        let member = owned
                            .optional_members()
                            .nth(slot - INPUT.count)
                            .ok_or(Error::NotReady)?;
                        (
                            Some(member.endpoint),
                            Some(member.domain),
                            Some(member.binding),
                        )
                    } else {
                        let input = owned.inputs[slot].ok_or(Error::NotReady)?;
                        (input.endpoint, input.domain, input.binding)
                    };
                    match cursor % 4 {
                        0 => {
                            let binding = binding.ok_or(Error::NotReady)?;
                            (
                                wire::DETACH,
                                binding.capability,
                                wire::KIND_BINDING,
                                Some(binding),
                            )
                        }
                        1 => (
                            wire::RELEASE,
                            binding.ok_or(Error::NotReady)?.capability,
                            wire::KIND_BINDING,
                            None,
                        ),
                        2 => (
                            wire::RELEASE,
                            domain.ok_or(Error::NotReady)?.capability,
                            wire::KIND_DOMAIN,
                            None,
                        ),
                        _ => (
                            wire::RELEASE,
                            endpoint.ok_or(Error::NotReady)?.capability,
                            wire::KIND_ENDPOINT,
                            None,
                        ),
                    }
                };
                let mut request = wire::Request::new(operation);
                request.root = root.capability;
                request.first = cap;
                if !request.canonical() {
                    owned.state = State::Quarantined;
                    return Err(Error::InvalidReply { operation });
                }
                owned.pending = Some(request);
                owned.observed = None;
                owned.observed_status = None;
                (request, kind, binding)
            };
            let outcome = invoke(&request);
            let mut owned = self.owned.lock();
            owned.observed = Some(outcome.reply);
            owned.observed_status = Some(outcome.status);
            if outcome.status != 0 {
                owned.state = State::Quarantined;
                return Err(Error::UncertainCommand {
                    operation: request.operation,
                    status: outcome.status,
                });
            }
            if !outcome.reply.canonical()
                || outcome.reply.kind != kind
                || !owned.same_inventory(&outcome.reply)
                || binding.is_some_and(|binding| {
                    outcome.reply.endpoint != binding.endpoint
                        || outcome.reply.hardware_domain != binding.hardware_domain
                        || outcome.reply.binding_generation != binding.binding_generation
                })
            {
                owned.state = State::Quarantined;
                return Err(Error::InvalidReply {
                    operation: request.operation,
                });
            }
            if cursor == root_cursor {
                owned.root = None;
            } else {
                let slot = member_count - 1 - usize::from(cursor / 4);
                if slot >= INPUT.count {
                    if cursor % 4 == 3 {
                        // The last optional member retires first.
                        if owned.network.is_some() {
                            owned.network = None;
                        } else if owned.storage.is_some() {
                            owned.storage = None;
                        } else {
                            owned.graphics = None;
                        }
                    }
                } else {
                    let input = owned.inputs[slot].as_mut().ok_or(Error::NotReady)?;
                    match cursor % 4 {
                        1 => input.binding = None,
                        2 => input.domain = None,
                        3 => input.endpoint = None,
                        _ => {}
                    }
                }
            }
            owned.retirement_cursor += 1;
            owned.pending = None;
        }
        self.owned.lock().state = State::Retired;
        Ok(())
    }
    pub const fn new() -> Self {
        Self {
            owned: Mutex::new(Owned::new()),
            activation: super::endpoint_activation::Owner::new(),
            ram: super::endpoint_ram::Manager::new(),
            queues: super::endpoint_queue::Manager::new(),
            devices: super::endpoint_device::Manager::new(),
            graphics_ram: super::endpoint_ram::Manager::new(),
            graphics_devices: super::endpoint_device::Manager::new(),
            graphics_queue: super::graphics_probe::Manager::new(),
            peripheral: [const { PeripheralProbe::new() }; 2],
        }
    }

    pub(super) fn prepare_activation_with(
        &self,
        invoke: impl FnMut(
            &abi::iommu_activation::Request,
            &mut [u8; abi::iommu_activation::Reply::WIRE_BYTES],
        ) -> isize,
    ) -> Result<(), Error> {
        let scope = {
            let mut owned = self.owned.lock();
            if owned.state != State::TransportPrepared || owned.pending.is_some() {
                return Err(Error::Replay);
            }
            let root = owned.root.ok_or(Error::NotReady)?;
            let mut bindings = [wire::Reply::default(); super::endpoint_class::FULL_COHORT];
            for (i, input) in owned.inputs.iter().enumerate() {
                let input = input.ok_or(Error::NotReady)?;
                if input.windows.is_none() {
                    return Err(Error::NotReady);
                }
                bindings[i] = input.binding.ok_or(Error::NotReady)?;
            }
            let mut count = INPUT.count;
            for member in owned.optional_members() {
                bindings[count] = member.binding;
                count += 1;
            }
            let scope = match super::endpoint_activation::Scope::new(root, &bindings[..count]) {
                Ok(scope) => scope,
                Err(error) => {
                    owned.state = State::Quarantined;
                    return Err(Error::Activation(error));
                }
            };
            owned.state = State::ActivationPreparing;
            scope
        };
        let result = self.activation.prepare_with(scope, invoke);
        let mut owned = self.owned.lock();
        if owned.state != State::ActivationPreparing {
            owned.state = State::Quarantined;
            return Err(Error::NotReady);
        }
        owned.state = if result.is_ok() {
            State::TransportPrepared
        } else {
            State::Quarantined
        };
        result.map_err(Error::Activation)
    }

    pub(super) fn abort_activation_with(
        &self,
        invoke: impl FnMut(
            &abi::iommu_activation::Request,
            &mut [u8; abi::iommu_activation::Reply::WIRE_BYTES],
        ) -> isize,
    ) -> Result<(), Error> {
        {
            let mut owned = self.owned.lock();
            if owned.state != State::TransportPrepared
                || !self.ram.can_retire()
                || !self.queues.can_retire()
                || !self.devices.can_retire()
                || !self.graphics_local_retired()
                || !self.peripheral_local_retired(Peripheral::Block)
                || !self.peripheral_local_retired(Peripheral::Network)
            {
                return Err(Error::NotReady);
            }
            owned.state = State::ActivationCancelling;
        }
        let result = self.activation.abort_with(invoke);
        self.owned.lock().state = if result.is_ok() {
            State::TransportPrepared
        } else {
            State::Quarantined
        };
        result.map_err(Error::Activation)
    }
    pub(super) fn committed_activation(&self) -> bool {
        self.activation.snapshot().phase == super::endpoint_activation::Phase::Committed
    }
    pub(super) fn retire_committed_activation_with(
        &self,
        invoke: impl FnMut(
            &abi::iommu_activation::Request,
            &mut [u8; abi::iommu_activation::RetirementReceipt::WIRE_BYTES],
        ) -> isize,
    ) -> Result<(), Error> {
        {
            let mut owned = self.owned.lock();
            if owned.state != State::TransportPrepared
                || owned.pending.is_some()
                || !self.ram.can_retire()
                || !self.queues.can_retire()
                || !self.devices.can_retire()
                || !self.graphics_local_retired()
                || !self.peripheral_local_retired(Peripheral::Block)
                || !self.peripheral_local_retired(Peripheral::Network)
            {
                return Err(Error::NotReady);
            }
            owned.state = State::ActivationCancelling;
        }
        let result = self.activation.retire_committed_with(invoke);
        self.owned.lock().state = if result.is_ok() {
            State::TransportPrepared
        } else {
            State::Quarantined
        };
        result.map_err(Error::Activation)
    }
    pub(super) fn prepare_ram_with(
        &self,
        io: &mut impl super::endpoint_ram::Io,
    ) -> Result<[super::endpoint_ram::View; 2], Error> {
        let scope = {
            let mut owned = self.owned.lock();
            if owned.state != State::TransportPrepared || owned.pending.is_some() {
                return Err(Error::Replay);
            }
            let scope = self
                .activation
                .prepared_scope()
                .map_err(Error::Activation)?;
            owned.state = State::RamPreparing;
            scope
        };
        let result = self.ram.prepare_with(scope, io);
        let mut owned = self.owned.lock();
        if owned.state != State::RamPreparing {
            owned.state = State::Quarantined;
            return Err(Error::NotReady);
        }
        owned.state = if result.is_ok() {
            State::TransportPrepared
        } else {
            State::Quarantined
        };
        result.map_err(Error::Ram)
    }
    /// Whether the cohort holds bound members of `class`: both inputs, or
    /// the optional GPU or block device that was found and prepared.
    pub(super) fn holds(&self, class: &EndpointClass) -> bool {
        let owned = self.owned.lock();
        if *class == GRAPHICS {
            owned.graphics.is_some()
        } else if *class == NETWORK {
            owned.network.is_some()
        } else if *class == STORAGE {
            owned.storage.is_some()
        } else {
            *class == INPUT
                && owned
                    .inputs
                    .iter()
                    .all(|input| input.is_some_and(|i| i.binding.is_some()))
        }
    }
    pub(super) fn prepare_graphics_ram_with(
        &self,
        io: &mut impl super::endpoint_ram::Io,
    ) -> Result<(), Error> {
        let scope = {
            let mut owned = self.owned.lock();
            if owned.state != State::TransportPrepared || owned.pending.is_some() {
                return Err(Error::NotReady);
            }
            let Some(graphics) = owned.graphics else {
                return Ok(());
            };
            let scope = self
                .activation
                .prepared_scope()
                .map_err(Error::Activation)?;
            if scope.binding_count != owned.member_count()
                || scope.bindings[INPUT.count] != graphics.binding.capability
            {
                return Err(Error::NotReady);
            }
            owned.state = State::RamPreparing;
            scope
        };
        let result = self
            .graphics_ram
            .prepare_selected_with(scope, [INPUT.count], io);
        self.owned.lock().state = if result.is_ok() {
            State::TransportPrepared
        } else {
            State::Quarantined
        };
        result.map(|_| ()).map_err(Error::Ram)
    }
    pub(super) fn prepare_graphics_receiver_queue_with(
        &self,
        view: Result<super::endpoint_mmio_view::View, isize>,
        io: &mut impl super::graphics_probe::Io,
    ) -> Result<(), isize> {
        // The caller must return this result to its generic reactor suspension
        // handler. Pending view acquisition cannot initialize or reset a queue.
        let view = view?;
        self.prepare_graphics_queue_with(view, io)
            .map_err(|error| match error {
                Error::Graphics(super::graphics_probe::Error::Pending) => PENDING,
                _ => -abi::errno::EIO,
            })
    }
    fn prepare_graphics_queue_with(
        &self,
        view: super::endpoint_mmio_view::View,
        io: &mut impl super::graphics_probe::Io,
    ) -> Result<(), Error> {
        if self.owned.lock().state == State::GraphicsQueuePreparing {
            let result = self.graphics_queue.continue_prepare_with(io);
            self.owned.lock().state = match result {
                Ok(()) => State::TransportPrepared,
                Err(super::graphics_probe::Error::Pending) => State::GraphicsQueuePreparing,
                Err(_) => State::Quarantined,
            };
            return result.map_err(Error::Graphics);
        }
        let scope = {
            let mut owned = self.owned.lock();
            if owned.state != State::TransportPrepared || owned.pending.is_some() {
                return Err(Error::NotReady);
            }
            let graphics = owned.graphics.ok_or(Error::NotReady)?;
            let activation = self
                .activation
                .prepared_scope()
                .map_err(Error::Activation)?;
            let ([ram], [caps]) = self
                .graphics_ram
                .selected_material::<1>()
                .map_err(Error::Ram)?;
            owned.state = State::GraphicsQueuePreparing;
            super::graphics_probe::Scope {
                nonce: activation.nonce,
                incarnation: activation.incarnation,
                endpoint: graphics.endpoint,
                ram,
                caps,
                mmio: view,
            }
        };
        let result = self.graphics_queue.prepare_with(scope, io);
        self.owned.lock().state = match result {
            Ok(()) => State::TransportPrepared,
            Err(super::graphics_probe::Error::Pending) => State::GraphicsQueuePreparing,
            Err(_) => State::Quarantined,
        };
        result.map_err(Error::Graphics)
    }
    pub(super) fn prepare_graphics_device_with(
        &self,
        pid: u32,
        receiver: super::endpoint_device::Receiver,
        io: &mut impl super::endpoint_device::Io,
    ) -> Result<(), Error> {
        let scope = {
            let mut owned = self.owned.lock();
            if owned.state != State::TransportPrepared
                || owned.pending.is_some()
                || self.graphics_queue.phase() != Some(super::graphics_probe::Phase::Ready)
                || self.graphics_devices.snapshot().phase.is_some()
            {
                return Err(Error::NotReady);
            }
            let graphics = owned.graphics.ok_or(Error::NotReady)?;
            let activation = self
                .activation
                .prepared_scope()
                .map_err(Error::Activation)?;
            let ([view], [caps]) = self
                .graphics_ram
                .selected_material::<1>()
                .map_err(Error::Ram)?;
            let [mapping] = self
                .graphics_ram
                .selected_mappings::<1>()
                .map_err(Error::Ram)?;
            owned.state = State::DevicePreparing;
            super::endpoint_device::Scope {
                pid,
                root: activation.root,
                nonce: activation.nonce,
                incarnation: activation.incarnation,
                bindings: [graphics.binding.capability],
                endpoints: [graphics.endpoint],
                mappings: [mapping],
                queue_caps: [caps],
                queue_cpu_bases: [view.cpu_base],
                cohort_indices: [INPUT.count],
            }
        };
        let result = self
            .graphics_devices
            .reserve_with(scope, receiver, io)
            .and_then(|()| self.graphics_devices.fence_with(io));
        self.owned.lock().state = if result.is_ok() {
            State::TransportPrepared
        } else {
            State::Quarantined
        };
        result.map_err(Error::Device)
    }
    pub(super) fn poll_graphics_positive_with(
        &self,
        device_io: &mut impl super::endpoint_device::Io,
        queue_io: &mut impl super::graphics_probe::Io,
    ) -> Result<Option<super::graphics_probe::Completion>, Error> {
        self.owned.lock().graphics_stage = 0;
        let result = self.poll_graphics_positive_inner(device_io, queue_io);
        if let Err(error) = result {
            let stage = self.owned.lock().graphics_stage;
            let failure = match error {
                Error::Device(_) => self.graphics_devices.graphics_failure(stage),
                Error::Graphics(_) => self.graphics_queue.graphics_failure(stage),
                _ => libos_common::input_bootstrap_export::GraphicsPositiveFailureV1 {
                    stage,
                    origin: 3,
                    result_kind: 3,
                    operation: 0,
                    attempt: 0,
                    status: None,
                    calls: 0,
                },
            };
            let mut owned = self.owned.lock();
            if owned.graphics_failure.is_none() && failure.canonical() {
                owned.graphics_failure = Some(failure);
            }
        }
        result
    }
    pub(super) fn graphics_positive_failure(
        &self,
    ) -> Option<libos_common::input_bootstrap_export::GraphicsPositiveFailureV1> {
        self.owned.lock().graphics_failure
    }
    fn poll_graphics_positive_inner(
        &self,
        device_io: &mut impl super::endpoint_device::Io,
        queue_io: &mut impl super::graphics_probe::Io,
    ) -> Result<Option<super::graphics_probe::Completion>, Error> {
        {
            let mut owned = self.owned.lock();
            if owned.state == State::TransportPrepared && owned.graphics_positive.is_none() {
                if owned.graphics.is_none()
                    || owned.pending.is_some()
                    || self.graphics_devices.snapshot().phase
                        != Some(super::endpoint_device::Phase::Fenced)
                    || self.graphics_queue.phase() != Some(super::graphics_probe::Phase::Ready)
                {
                    return Err(Error::NotReady);
                }
                owned.state = State::GraphicsRunning;
                owned.graphics_positive = Some(PositivePhase::Arm);
                owned.graphics_stage = 1;
                drop(owned);
                if let Err(error) = self
                    .graphics_devices
                    .prepare_positive_window_with(0, device_io)
                {
                    self.owned.lock().state = State::Quarantined;
                    return Err(Error::Device(error));
                }
            } else if owned.state != State::GraphicsRunning {
                return Err(Error::NotReady);
            }
        }
        let result = (|| loop {
            let phase = { self.owned.lock().graphics_positive.ok_or(Error::NotReady)? };
            match phase {
                PositivePhase::Arm => {
                    self.owned.lock().graphics_stage = 2;
                    self.graphics_devices
                        .arm_with(device_io)
                        .map_err(Error::Device)?;
                    self.owned.lock().graphics_positive = Some(PositivePhase::Dma);
                }
                PositivePhase::Dma => {
                    self.owned.lock().graphics_stage = 3;
                    let armed = self
                        .graphics_devices
                        .armed_observation()
                        .ok_or(Error::NotReady)?;
                    match self.graphics_queue.poll_with(armed, queue_io) {
                        Err(super::graphics_probe::Error::Pending) | Ok(None) => return Ok(None),
                        Err(error) => return Err(Error::Graphics(error)),
                        Ok(Some(_)) => {
                            self.owned.lock().graphics_positive = Some(PositivePhase::Queues)
                        }
                    }
                }
                PositivePhase::Queues => {
                    self.owned.lock().graphics_stage = 4;
                    match self.graphics_queue.stop_with(queue_io) {
                        Err(super::graphics_probe::Error::Pending) => return Ok(None),
                        Err(error) => return Err(Error::Graphics(error)),
                        Ok(()) => self.owned.lock().graphics_positive = Some(PositivePhase::Stop),
                    }
                }
                PositivePhase::Stop => {
                    self.owned.lock().graphics_stage = 5;
                    self.graphics_devices
                        .stop_with(device_io)
                        .map_err(Error::Device)?;
                    self.owned.lock().graphics_stage = 6;
                    self.graphics_devices
                        .cancel_with(device_io)
                        .map_err(Error::Device)?;
                    let mut owned = self.owned.lock();
                    owned.graphics_positive = Some(PositivePhase::Complete);
                    owned.state = State::TransportPrepared;
                    return Ok(Some(
                        self.graphics_queue.completion().ok_or(Error::NotReady)?,
                    ));
                }
                PositivePhase::Complete => return Err(Error::Replay),
            }
        })();
        if result.is_err() {
            self.owned.lock().state = State::Quarantined;
        }
        result
    }
    pub(super) fn retire_graphics_ram_with(
        &self,
        io: &mut impl super::endpoint_ram::Io,
    ) -> Result<(), Error> {
        {
            let mut owned = self.owned.lock();
            if owned.state != State::TransportPrepared
                || !self.graphics_queue.can_retire()
                || !self.graphics_devices.can_retire()
            {
                return Err(Error::NotReady);
            }
            if owned.graphics.is_none() {
                return Ok(());
            }
            owned.state = State::RamRetiring;
        }
        let result = self.graphics_ram.retire_with(io);
        self.owned.lock().state = if result.is_ok() {
            State::TransportPrepared
        } else {
            State::Quarantined
        };
        result.map_err(Error::Ram)
    }
    pub(super) fn graphics_probe_complete(&self) -> bool {
        let owned = self.owned.lock();
        owned.graphics.is_none() || self.present_graphics_completion(&owned).is_some()
    }
    fn present_graphics_completion(
        &self,
        owned: &Owned,
    ) -> Option<super::graphics_probe::Completion> {
        owned.graphics.as_ref()?;
        if owned.graphics_positive != Some(PositivePhase::Complete)
            || !self.graphics_local_retired()
        {
            return None;
        }
        self.graphics_queue.completion()
    }
    #[cfg(any(
        test,
        all(
            target_arch = "aarch64",
            target_os = "none",
            not(feature = "input-bootstrap-export")
        )
    ))]
    pub(super) fn completed_graphics_probe(&self) -> Option<super::graphics_probe::Completion> {
        self.present_graphics_completion(&self.owned.lock())
    }
    fn graphics_local_retired(&self) -> bool {
        self.graphics_queue.can_retire()
            && self.graphics_devices.can_retire()
            && self.graphics_ram.can_retire()
    }
    pub(super) fn prepare_peripheral_ram_with(
        &self,
        kind: Peripheral,
        io: &mut impl super::endpoint_ram::Io,
    ) -> Result<(), Error> {
        let (scope, index) = {
            let mut owned = self.owned.lock();
            if owned.state != State::TransportPrepared || owned.pending.is_some() {
                return Err(Error::NotReady);
            }
            let Some(storage) = kind.member(&owned) else {
                return Ok(());
            };
            let scope = self
                .activation
                .prepared_scope()
                .map_err(Error::Activation)?;
            let index = kind.index(&owned);
            if scope.binding_count != owned.member_count()
                || scope.bindings[index] != storage.binding.capability
            {
                return Err(Error::NotReady);
            }
            owned.state = State::RamPreparing;
            (scope, index)
        };
        let result = self.peripheral[kind as usize]
            .ram
            .prepare_selected_with(scope, [index], io);
        self.owned.lock().state = if result.is_ok() {
            State::TransportPrepared
        } else {
            State::Quarantined
        };
        result.map(|_| ()).map_err(Error::Ram)
    }
    pub(super) fn prepare_peripheral_receiver_queue_with(
        &self,
        kind: Peripheral,
        view: Result<super::endpoint_mmio_view::View, isize>,
        io: &mut impl super::storage_probe::Io,
    ) -> Result<(), isize> {
        // As for the GPU: a pending view acquisition cannot initialize or
        // reset a queue, and the caller's reactor handles the suspension.
        let view = view?;
        self.prepare_peripheral_queue_with(kind, view, io)
            .map_err(|error| match error {
                Error::Storage(super::storage_probe::Error::Pending) => PENDING,
                _ => -abi::errno::EIO,
            })
    }
    fn prepare_peripheral_queue_with(
        &self,
        kind: Peripheral,
        view: super::endpoint_mmio_view::View,
        io: &mut impl super::storage_probe::Io,
    ) -> Result<(), Error> {
        if self.owned.lock().state == State::SingleQueuePreparing(kind) {
            let result = self.peripheral[kind as usize]
                .queue
                .continue_prepare_with(io);
            self.owned.lock().state = match result {
                Ok(()) => State::TransportPrepared,
                Err(super::storage_probe::Error::Pending) => State::SingleQueuePreparing(kind),
                Err(_) => State::Quarantined,
            };
            return result.map_err(Error::Storage);
        }
        let scope = {
            let mut owned = self.owned.lock();
            if owned.state != State::TransportPrepared || owned.pending.is_some() {
                return Err(Error::NotReady);
            }
            let storage = kind.member(&owned).ok_or(Error::NotReady)?;
            let activation = self
                .activation
                .prepared_scope()
                .map_err(Error::Activation)?;
            let ([ram], [caps]) = self.peripheral[kind as usize]
                .ram
                .selected_material::<1>()
                .map_err(Error::Ram)?;
            owned.state = State::SingleQueuePreparing(kind);
            super::storage_probe::Scope {
                nonce: activation.nonce,
                incarnation: activation.incarnation,
                endpoint: storage.endpoint,
                ram,
                caps,
                mmio: view,
            }
        };
        let result = self.peripheral[kind as usize].queue.prepare_with(scope, io);
        self.owned.lock().state = match result {
            Ok(()) => State::TransportPrepared,
            Err(super::storage_probe::Error::Pending) => State::SingleQueuePreparing(kind),
            Err(_) => State::Quarantined,
        };
        result.map_err(Error::Storage)
    }
    pub(super) fn prepare_peripheral_device_with(
        &self,
        kind: Peripheral,
        pid: u32,
        receiver: super::endpoint_device::Receiver,
        io: &mut impl super::endpoint_device::Io,
    ) -> Result<(), Error> {
        let scope = {
            let mut owned = self.owned.lock();
            if owned.state != State::TransportPrepared
                || owned.pending.is_some()
                || self.peripheral[kind as usize].queue.phase()
                    != Some(super::storage_probe::Phase::Ready)
                || self.peripheral[kind as usize]
                    .devices
                    .snapshot()
                    .phase
                    .is_some()
            {
                return Err(Error::NotReady);
            }
            let storage = kind.member(&owned).ok_or(Error::NotReady)?;
            let activation = self
                .activation
                .prepared_scope()
                .map_err(Error::Activation)?;
            let ([view], [caps]) = self.peripheral[kind as usize]
                .ram
                .selected_material::<1>()
                .map_err(Error::Ram)?;
            let [mapping] = self.peripheral[kind as usize]
                .ram
                .selected_mappings::<1>()
                .map_err(Error::Ram)?;
            let index = kind.index(&owned);
            owned.state = State::DevicePreparing;
            super::endpoint_device::Scope {
                pid,
                root: activation.root,
                nonce: activation.nonce,
                incarnation: activation.incarnation,
                bindings: [storage.binding.capability],
                endpoints: [storage.endpoint],
                mappings: [mapping],
                queue_caps: [caps],
                queue_cpu_bases: [view.cpu_base],
                cohort_indices: [index],
            }
        };
        let result = self.peripheral[kind as usize]
            .devices
            .reserve_with(scope, receiver, io)
            .and_then(|()| self.peripheral[kind as usize].devices.fence_with(io));
        self.owned.lock().state = if result.is_ok() {
            State::TransportPrepared
        } else {
            State::Quarantined
        };
        result.map_err(Error::Device)
    }
    /// The block device's positive window: one GET_ID, then the known queue
    /// reset and device stop and cancel. It must run before the denied window
    /// (the Kernel's persistent fault ledger).
    pub(super) fn poll_peripheral_positive_with(
        &self,
        kind: Peripheral,
        device_io: &mut impl super::endpoint_device::Io,
        queue_io: &mut impl super::storage_probe::Io,
    ) -> Result<Option<super::storage_probe::Completion>, Error> {
        {
            let mut owned = self.owned.lock();
            if owned.state == State::TransportPrepared
                && owned.peripheral_positive[kind as usize].is_none()
            {
                if kind.member(&owned).is_none()
                    || owned.pending.is_some()
                    || owned.negative.is_some()
                    || self.peripheral[kind as usize].devices.snapshot().phase
                        != Some(super::endpoint_device::Phase::Fenced)
                    || self.peripheral[kind as usize].queue.phase()
                        != Some(super::storage_probe::Phase::Ready)
                {
                    return Err(Error::NotReady);
                }
                owned.state = State::SingleRunning(kind);
                owned.peripheral_positive[kind as usize] = Some(PositivePhase::Arm);
                drop(owned);
                if let Err(error) = self.peripheral[kind as usize]
                    .devices
                    .prepare_positive_window_with(0, device_io)
                {
                    self.owned.lock().state = State::Quarantined;
                    return Err(Error::Device(error));
                }
            } else if owned.state != State::SingleRunning(kind) {
                return Err(Error::NotReady);
            }
        }
        let result = (|| loop {
            let phase =
                { self.owned.lock().peripheral_positive[kind as usize].ok_or(Error::NotReady)? };
            match phase {
                PositivePhase::Arm => {
                    self.peripheral[kind as usize]
                        .devices
                        .arm_with(device_io)
                        .map_err(Error::Device)?;
                    self.owned.lock().peripheral_positive[kind as usize] = Some(PositivePhase::Dma);
                }
                PositivePhase::Dma => {
                    let armed = self.peripheral[kind as usize]
                        .devices
                        .armed_observation()
                        .ok_or(Error::NotReady)?;
                    match self.peripheral[kind as usize]
                        .queue
                        .poll_with(armed, queue_io)
                    {
                        Err(super::storage_probe::Error::Pending) | Ok(None) => return Ok(None),
                        Err(error) => return Err(Error::Storage(error)),
                        Ok(Some(_)) => {
                            self.owned.lock().peripheral_positive[kind as usize] =
                                Some(PositivePhase::Queues)
                        }
                    }
                }
                PositivePhase::Queues => {
                    match self.peripheral[kind as usize].queue.stop_with(queue_io) {
                        Err(super::storage_probe::Error::Pending) => return Ok(None),
                        Err(error) => return Err(Error::Storage(error)),
                        Ok(()) => {
                            self.owned.lock().peripheral_positive[kind as usize] =
                                Some(PositivePhase::Stop)
                        }
                    }
                }
                PositivePhase::Stop => {
                    self.peripheral[kind as usize]
                        .devices
                        .stop_with(device_io)
                        .map_err(Error::Device)?;
                    self.peripheral[kind as usize]
                        .devices
                        .cancel_with(device_io)
                        .map_err(Error::Device)?;
                    let mut owned = self.owned.lock();
                    owned.peripheral_positive[kind as usize] = Some(PositivePhase::Complete);
                    owned.state = State::TransportPrepared;
                    return Ok(Some(
                        self.peripheral[kind as usize]
                            .queue
                            .completion()
                            .ok_or(Error::NotReady)?,
                    ));
                }
                PositivePhase::Complete => return Err(Error::Replay),
            }
        })();
        if result.is_err() {
            self.owned.lock().state = State::Quarantined;
        }
        result
    }
    pub(super) fn retire_peripheral_ram_with(
        &self,
        kind: Peripheral,
        io: &mut impl super::endpoint_ram::Io,
    ) -> Result<(), Error> {
        {
            let mut owned = self.owned.lock();
            if owned.state != State::TransportPrepared
                || !self.peripheral[kind as usize].queue.can_retire()
                || !self.peripheral[kind as usize].devices.can_retire()
            {
                return Err(Error::NotReady);
            }
            if kind.member(&owned).is_none() {
                return Ok(());
            }
            owned.state = State::RamRetiring;
        }
        let result = self.peripheral[kind as usize].ram.retire_with(io);
        self.owned.lock().state = if result.is_ok() {
            State::TransportPrepared
        } else {
            State::Quarantined
        };
        result.map_err(Error::Ram)
    }
    pub(super) fn peripheral_probe_complete(&self, kind: Peripheral) -> bool {
        let owned = self.owned.lock();
        kind.member(&owned).is_none()
            || (owned.peripheral_positive[kind as usize] == Some(PositivePhase::Complete)
                && self.peripheral[kind as usize].queue.completion().is_some()
                && self.peripheral[kind as usize].queue.can_retire()
                && self.peripheral[kind as usize].devices.can_retire()
                && self.peripheral[kind as usize].ram.can_retire())
    }
    fn peripheral_local_retired(&self, kind: Peripheral) -> bool {
        self.peripheral[kind as usize].queue.can_retire()
            && self.peripheral[kind as usize].devices.can_retire()
            && self.peripheral[kind as usize].ram.can_retire()
    }
    /// Whether the cohort carries a denied window the Kernel accepted: the
    /// independent negative transaction completed with a sealed audit that
    /// records the device's write at its guard IOVA.
    fn cohort_denied_window_accepted(&self, owned: &Owned) -> bool {
        owned.negative.is_some_and(|negative| {
            negative.phase == PositivePhase::Complete
                && negative
                    .audit
                    .is_some_and(|audit| denied_audit_matches(&audit, true))
        })
    }
    /// Why the block device is not activatable yet, or `None` when it is (or
    /// no block device was found). A positive window alone never suffices.
    pub(super) fn peripheral_block(&self, kind: Peripheral) -> Option<StorageBlock> {
        let owned = self.owned.lock();
        kind.member(&owned)?;
        if !self.cohort_denied_window_accepted(&owned) {
            return Some(StorageBlock::NoCohortDeniedWindow);
        }
        drop(owned);
        if !self.peripheral_probe_complete(kind) {
            return Some(StorageBlock::PositiveIncomplete);
        }
        if self.activation.committed().is_none() {
            return Some(StorageBlock::NotCommitted);
        }
        None
    }
    pub(super) fn retire_ram_with(
        &self,
        io: &mut impl super::endpoint_ram::Io,
    ) -> Result<(), Error> {
        {
            let mut owned = self.owned.lock();
            if owned.state != State::TransportPrepared
                || !self.queues.can_retire()
                || !self.devices.can_retire()
            {
                return Err(Error::NotReady);
            }
            owned.state = State::RamRetiring;
        }
        let result = self.ram.retire_with(io);
        self.owned.lock().state = if result.is_ok() {
            State::TransportPrepared
        } else {
            State::Quarantined
        };
        result.map_err(Error::Ram)
    }
    pub(super) fn rejection_material(
        &self,
        retired: bool,
    ) -> Result<
        (
            super::endpoint_activation::PreparedScope,
            abi::iommu_activation::MappingReply,
            [abi::capability::CapToken; 2],
        ),
        Error,
    > {
        if self.owned.lock().state != State::TransportPrepared {
            return Err(Error::NotReady);
        }
        self.ram.rejection_material(retired).map_err(Error::Ram)
    }
    pub(super) fn ordinary_dma_scope(
        &self,
    ) -> Result<
        (
            super::endpoint_activation::PreparedScope,
            abi::iommu_activation::CommitReceipt,
        ),
        Error,
    > {
        let receipt = self.activation.committed().ok_or(Error::NotReady)?;
        let scope = self
            .activation
            .prepared_scope()
            .map_err(Error::Activation)?;
        let state = { self.owned.lock().state };
        if state != State::TransportPrepared
            || !self.queues.can_retire()
            || !self.devices.can_retire()
            || !self.graphics_probe_complete()
            || !self.peripheral_probe_complete(Peripheral::Block)
            || !self.peripheral_probe_complete(Peripheral::Network)
        {
            return Err(Error::NotReady);
        }
        Ok((scope, receipt))
    }
    pub(super) fn activation_commit_receipt(&self) -> Option<abi::iommu_activation::CommitReceipt> {
        self.activation.committed()
    }
    pub(super) fn commit_activation_with(
        &self,
        invoke: impl FnMut(
            &abi::iommu_activation::Request,
            &mut [u8; abi::iommu_activation::CommitReceipt::WIRE_BYTES],
        ) -> isize,
    ) -> Result<(), Error> {
        let state = { self.owned.lock().state };
        if state != State::TransportPrepared
            || !self.queues.can_retire()
            || !self.devices.can_retire()
            || !self.graphics_probe_complete()
            || !self.peripheral_probe_complete(Peripheral::Block)
            || !self.peripheral_probe_complete(Peripheral::Network)
            || self.ram.snapshot().phase != Some(super::endpoint_ram::Phase::Retired)
        {
            return Err(Error::NotReady);
        }
        {
            // A block device carries no denied window of its own: the cohort
            // commits only with another member's accepted denied window.
            let owned = self.owned.lock();
            if owned.storage.is_some() && !self.cohort_denied_window_accepted(&owned) {
                return Err(Error::StorageNotActivatable(
                    StorageBlock::NoCohortDeniedWindow,
                ));
            }
        }
        let result = self.activation.commit_with(invoke);
        if result.is_err() {
            self.owned.lock().state = State::Quarantined;
        }
        result.map_err(Error::Activation)
    }
    pub(super) fn activation_evidence(&self) -> Option<abi::iommu_activation::Evidence> {
        self.activation.evidence()
    }
    pub(super) fn observe_activation_evidence_with(
        &self,
        pid: u32,
        invoke: impl FnMut(
            &abi::iommu_activation::Request,
            &mut [u8; abi::iommu_activation::Evidence::WIRE_BYTES],
        ) -> isize,
    ) -> Result<(), Error> {
        let state = { self.owned.lock().state };
        if state != State::TransportPrepared
            || !self.queues.can_retire()
            || !self.devices.can_retire()
            || !self.graphics_probe_complete()
            || !self.peripheral_probe_complete(Peripheral::Block)
            || !self.peripheral_probe_complete(Peripheral::Network)
            || self.ram.snapshot().phase != Some(super::endpoint_ram::Phase::Retired)
        {
            return Err(Error::NotReady);
        }
        let result = self.activation.observe_evidence_with(pid, invoke);
        if result.is_err() {
            self.owned.lock().state = State::Quarantined;
        }
        result.map_err(Error::Activation)
    }

    /// Views describe the receiver's already observed geometry; the IO port
    /// must retain/validate its current exact lease for every MMIO operation.
    pub(super) fn prepare_receiver_queues_with(
        &self,
        views: [super::endpoint_mmio_view::View; 2],
        programs: [super::endpoint_queue::StatusTarget; 2],
        io: &mut impl super::endpoint_queue::Io,
    ) -> Result<[super::endpoint_queue::Ready; INPUT.count], Error> {
        if self.owned.lock().state == State::QueuePreparing {
            let result = self.queues.continue_prepare_with(io);
            self.owned.lock().state = match &result {
                Ok(_) => State::TransportPrepared,
                Err(super::endpoint_queue::Error::Pending) => State::QueuePreparing,
                Err(_) => State::Quarantined,
            };
            return result.map_err(Error::Queue);
        }
        let operands = {
            let mut owned = self.owned.lock();
            if owned.state != State::TransportPrepared || owned.pending.is_some() {
                return Err(Error::NotReady);
            }
            let scope = self
                .activation
                .prepared_scope()
                .map_err(Error::Activation)?;
            let (ram, caps) = self.ram.queue_material().map_err(Error::Ram)?;
            let mmio = views;
            let operands = super::endpoint_queue::Operands {
                devices: core::array::from_fn(|i| super::endpoint_queue::Device {
                    ram: ram[i],
                    caps: caps[i],
                    mmio: mmio[i],
                    status_target: programs[i],
                }),
                nonce: scope.nonce,
                backend_incarnation: scope.incarnation,
            };
            owned.state = State::QueuePreparing;
            operands
        };
        let result = self.queues.prepare_with(operands, io);
        self.owned.lock().state = match &result {
            Ok(_) => State::TransportPrepared,
            Err(super::endpoint_queue::Error::Pending) => State::QueuePreparing,
            Err(_) => State::Quarantined,
        };
        result.map_err(Error::Queue)
    }

    pub(super) fn stop_queues_with(
        &self,
        io: &mut impl super::endpoint_queue::Io,
    ) -> Result<(), Error> {
        {
            let mut owned = self.owned.lock();
            if !matches!(owned.state, State::TransportPrepared | State::QueueStopping) {
                return Err(Error::NotReady);
            }
            owned.state = State::QueueStopping;
        }
        let result = self.queues.stop_with(io);
        self.owned.lock().state = match &result {
            Ok(_) => State::TransportPrepared,
            Err(super::endpoint_queue::Error::Pending) => State::QueueStopping,
            Err(_) => State::Quarantined,
        };
        result.map_err(Error::Queue)
    }

    pub(super) fn reserve_device_guards_with(
        &self,
        pid: u32,
        receiver: super::endpoint_device::Receiver,
        io: &mut impl super::endpoint_device::Io,
    ) -> Result<(), Error> {
        let scope = {
            let mut owned = self.owned.lock();
            if owned.state != State::TransportPrepared
                || owned.pending.is_some()
                || self.devices.snapshot().phase.is_some()
            {
                return Err(Error::NotReady);
            }
            let activation = self
                .activation
                .prepared_scope()
                .map_err(Error::Activation)?;
            let mappings = self.ram.device_mappings().map_err(Error::Ram)?;
            let (queue_views, queue_caps) = self.ram.queue_material().map_err(Error::Ram)?;
            let a = owned.inputs[0].ok_or(Error::NotReady)?;
            let b = owned.inputs[1].ok_or(Error::NotReady)?;
            let scope = super::endpoint_device::Scope {
                pid,
                root: activation.root,
                nonce: activation.nonce,
                incarnation: activation.incarnation,
                bindings: [activation.bindings[0], activation.bindings[1]],
                endpoints: [
                    a.endpoint.ok_or(Error::NotReady)?,
                    b.endpoint.ok_or(Error::NotReady)?,
                ],
                mappings,
                queue_caps,
                queue_cpu_bases: queue_views.map(|view| view.cpu_base),
                cohort_indices: [0, 1],
            };
            owned.device_receiver_pid = Some(receiver.pid());
            owned.state = State::DevicePreparing;
            scope
        };
        let result = self.devices.reserve_with(scope, receiver, io);
        self.owned.lock().state = if result.is_ok() {
            State::TransportPrepared
        } else {
            State::Quarantined
        };
        result.map_err(Error::Device)
    }
    pub(super) fn fence_devices_with(
        &self,
        io: &mut impl super::endpoint_device::Io,
    ) -> Result<(), Error> {
        {
            let mut owned = self.owned.lock();
            if owned.state != State::TransportPrepared
                || owned.pending.is_some()
                || self.queues.snapshot().phase != Some(super::endpoint_queue::Phase::Ready)
                || self.devices.snapshot().phase != Some(super::endpoint_device::Phase::GuardsReady)
            {
                return Err(Error::NotReady);
            }
            owned.state = State::DevicePreparing;
        }
        let result = self.devices.fence_with(io);
        self.owned.lock().state = if result.is_ok() {
            State::TransportPrepared
        } else {
            State::Quarantined
        };
        result.map_err(Error::Device)
    }
    pub(super) fn denied_guard_iova(&self, slot: usize) -> Result<u64, Error> {
        self.devices.guard_iova(slot).map_err(Error::Device)
    }
    pub(super) fn capture_status_baselines_with(
        &self,
        io: &mut impl super::endpoint_queue::Io,
    ) -> Result<(), Error> {
        {
            let mut owned = self.owned.lock();
            if owned.state != State::TransportPrepared
                || owned.pending.is_some()
                || self.devices.snapshot().phase != Some(super::endpoint_device::Phase::Fenced)
            {
                return Err(Error::NotReady);
            }
            owned.state = State::QueueObserving;
        }
        let result = self.queues.capture_status_baselines_with(io);
        self.owned.lock().state = if result.is_ok() {
            State::TransportPrepared
        } else {
            State::Quarantined
        };
        result.map_err(Error::Queue)
    }
    pub(super) fn prepare_positive_window_with(
        &self,
        slot: usize,
        io: &mut impl super::endpoint_device::Io,
    ) -> Result<(), Error> {
        {
            let mut owned = self.owned.lock();
            if owned.state != State::TransportPrepared
                || owned.pending.is_some()
                || self.queues.snapshot().status_baselines != 2
                || self.devices.snapshot().phase != Some(super::endpoint_device::Phase::Fenced)
            {
                return Err(Error::NotReady);
            }
            owned.state = State::DeviceWindowPreparing;
        }
        let result = self.devices.prepare_positive_window_with(slot, io);
        self.owned.lock().state = if result.is_ok() {
            State::TransportPrepared
        } else {
            State::Quarantined
        };
        result.map_err(Error::Device)
    }
    pub(super) fn prepare_denied_window_with(
        &self,
        slot: usize,
        io: &mut impl super::endpoint_device::Io,
    ) -> Result<(), Error> {
        {
            let mut owned = self.owned.lock();
            if slot != 1
                || owned.state != State::TransportPrepared
                || owned.pending.is_some()
                || owned
                    .positive
                    .is_none_or(|positive| positive.phase != PositivePhase::Complete)
                || self.queues.snapshot().phase != Some(super::endpoint_queue::Phase::Ready)
                || self.queues.snapshot().stopped_devices != 1
                || self.devices.snapshot().phase != Some(super::endpoint_device::Phase::Stopped)
                || self.queues.status_target(slot)
                    != Some(super::endpoint_queue::StatusTarget::Guard(
                        self.devices.guard_iova(slot).map_err(Error::Device)?,
                    ))
            {
                return Err(Error::NotReady);
            }
            owned.state = State::DeviceWindowPreparing;
        }
        let result = self.devices.prepare_denied_window_with(slot, io);
        self.owned.lock().state = if result.is_ok() {
            State::TransportPrepared
        } else {
            State::Quarantined
        };
        result.map_err(Error::Device)
    }
    pub(super) fn denied_audit(&self) -> Option<abi::iommu_activation::DeniedAudit> {
        let audit = self
            .owned
            .lock()
            .negative
            .and_then(|negative| negative.audit);
        audit.or_else(|| self.devices.last_audit())
    }
    pub(super) fn poll_denied_with(
        &self,
        device_io: &mut impl super::endpoint_device::Io,
        queue_io: &mut impl super::endpoint_queue::Io,
    ) -> Result<bool, Error> {
        {
            let mut owned = self.owned.lock();
            if owned.negative.is_none() {
                if owned.state != State::TransportPrepared
                    || owned
                        .positive
                        .is_none_or(|positive| positive.phase != PositivePhase::Complete)
                    || self.devices.snapshot().phase
                        != Some(super::endpoint_device::Phase::WindowReady)
                {
                    return Err(Error::NotReady);
                }
                owned.negative = Some(Negative {
                    phase: PositivePhase::Arm,
                    audit: None,
                });
                owned.state = State::PositiveRunning;
            } else if owned.state != State::PositiveRunning {
                return Err(Error::NotReady);
            }
        }
        let result = (|| loop {
            let phase = self.owned.lock().negative.ok_or(Error::NotReady)?.phase;
            match phase {
                PositivePhase::Arm => {
                    self.devices.arm_with(device_io).map_err(Error::Device)?;
                    self.owned.lock().negative.as_mut().unwrap().phase = PositivePhase::Dma;
                }
                PositivePhase::Dma => {
                    match self.queues.notify_status_with(1, queue_io) {
                        Err(super::endpoint_queue::Error::Pending) => return Ok(false),
                        Err(error) => return Err(Error::Queue(error)),
                        Ok(()) => (),
                    }
                    let audit = self.devices.audit_with(device_io).map_err(Error::Device)?;
                    self.owned.lock().negative.as_mut().unwrap().audit = Some(audit);
                    if !denied_audit_matches(&audit, false) {
                        return Err(Error::NotReady);
                    }
                    if audit.count == 0 {
                        return Ok(false);
                    }
                    self.owned.lock().negative.as_mut().unwrap().phase = PositivePhase::Queues;
                }
                PositivePhase::Queues => {
                    match self.queues.stop_device_with(1, queue_io) {
                        Err(super::endpoint_queue::Error::Pending) => return Ok(false),
                        Err(error) => return Err(Error::Queue(error)),
                        Ok(()) => (),
                    }
                    self.owned.lock().negative.as_mut().unwrap().phase = PositivePhase::Stop;
                }
                PositivePhase::Stop => {
                    self.devices.stop_with(device_io).map_err(Error::Device)?;
                    let audit = self.devices.audit_with(device_io).map_err(Error::Device)?;
                    self.owned.lock().negative.as_mut().unwrap().audit = Some(audit);
                    if !denied_audit_matches(&audit, true) {
                        return Err(Error::NotReady);
                    }
                    let mut owned = self.owned.lock();
                    owned.negative.as_mut().unwrap().phase = PositivePhase::Complete;
                    owned.state = State::TransportPrepared;
                    return Ok(true);
                }
                PositivePhase::Complete => return Err(Error::NotReady),
            }
        })();
        if result.is_err() {
            self.owned.lock().state = State::Quarantined;
        }
        result
    }
    pub(super) fn cancel_devices_with(
        &self,
        io: &mut impl super::endpoint_device::Io,
    ) -> Result<(), Error> {
        {
            let mut owned = self.owned.lock();
            if owned.state != State::TransportPrepared || !self.queues.can_retire() {
                return Err(Error::NotReady);
            }
            owned.state = State::DeviceCancelling;
        }
        let result = self.devices.cancel_with(io);
        let mut owned = self.owned.lock();
        owned.state = if result.is_ok() {
            State::TransportPrepared
        } else {
            State::Quarantined
        };
        if result.is_ok() {
            owned.device_receiver_pid = None;
        }
        result.map_err(Error::Device)
    }
    pub(super) fn receiver_retirement_resolved(&self, pid: u32) -> bool {
        let owned = self.owned.lock();
        if owned.device_receiver_pid != Some(pid)
            && !self.graphics_devices.blocks_receiver(pid)
            && self
                .peripheral
                .iter()
                .all(|p| !p.devices.blocks_receiver(pid))
        {
            return true;
        }
        !matches!(
            owned.state,
            State::DevicePreparing | State::DeviceCancelling | State::Quarantined
        ) && !self.devices.blocks_receiver(pid)
            && !self.graphics_devices.blocks_receiver(pid)
            && self
                .peripheral
                .iter()
                .all(|p| !p.devices.blocks_receiver(pid))
    }

    pub fn snapshot(&self) -> Snapshot {
        let owned = self.owned.lock();
        Snapshot {
            state: owned.state,
            attempted_commands: owned.sequence,
            pending_operation: owned.pending.map(|r| r.operation),
            observed_status: owned.observed_status,
            root_retained: owned.root.is_some(),
            endpoints_retained: owned
                .inputs
                .iter()
                .flatten()
                .filter(|i| i.endpoint.is_some())
                .count()
                + owned.optional_members().count(),
            domains_retained: owned
                .inputs
                .iter()
                .flatten()
                .filter(|i| i.domain.is_some())
                .count()
                + owned.optional_members().count(),
            bindings_retained: owned
                .inputs
                .iter()
                .flatten()
                .filter(|i| i.binding.is_some())
                .count()
                + owned.optional_members().count(),
            discovered_inputs: owned.input_count,
            config_reads: owned.config_reads,
            transport_plans_retained: owned
                .inputs
                .iter()
                .flatten()
                .filter(|input| input.windows.is_some())
                .count()
                + owned.optional_members().count(),
            activation: self.activation.snapshot(),
            ram: self.ram.snapshot(),
            queues: self.queues.snapshot(),
            devices: self.devices.snapshot(),
            graphics_ram: self.graphics_ram.snapshot(),
            graphics_devices: self.graphics_devices.snapshot(),
            graphics_queue: self.graphics_queue.phase(),
            storage_ram: self.peripheral[Peripheral::Block as usize].ram.snapshot(),
            storage_devices: self.peripheral[Peripheral::Block as usize]
                .devices
                .snapshot(),
            storage_queue: self.peripheral[Peripheral::Block as usize].queue.phase(),
        }
    }
    /// Token-free observation; no ARM, notification or stop effects. The
    /// exported roster names exactly the two inputs and the GPU; a cohort of
    /// another shape (no GPU, or a block device too) has no roster record,
    /// and its activation result stands without one.
    pub(super) fn export_cohort_members(
        &self,
    ) -> Result<[libos_common::input_bootstrap_export::CohortBindingV1; 3], Error> {
        use libos_common::input_bootstrap_export::CohortBindingV1;
        let owned = self.owned.lock();
        if owned.pending.is_some()
            || owned.input_count != INPUT.count as u32
            || owned.network.is_some()
            || owned.storage.is_some()
        {
            return Err(Error::NotReady);
        }
        let replies = [
            owned.inputs[0]
                .and_then(|input| input.binding)
                .ok_or(Error::NotReady)?,
            owned.inputs[1]
                .and_then(|input| input.binding)
                .ok_or(Error::NotReady)?,
            owned.graphics.ok_or(Error::NotReady)?.binding,
        ];
        let scope = self
            .activation
            .prepared_scope()
            .map_err(Error::Activation)?;
        if scope.binding_count != 3
            || !replies.iter().enumerate().all(|(i, reply)| {
                reply.canonical()
                    && reply.kind == wire::KIND_BINDING
                    && scope.bindings[i] == reply.capability
                    && reply.backend_incarnation == scope.incarnation
            })
        {
            return Err(Error::NotReady);
        }
        Ok(core::array::from_fn(|i| {
            let binding = replies[i];
            CohortBindingV1 {
                binding_resource: binding.capability.res_id,
                endpoint: binding.endpoint,
                binding_generation: binding.binding_generation,
                hardware_domain: binding.hardware_domain,
                domain_generation: binding.domain_generation,
                purpose: super::endpoint_class::class_at(i).map_or(0, |class| class.purpose),
            }
        }))
    }

    /// Token-free observation; no ARM, notification or stop effects.
    pub(super) fn device_witness(
        &self,
        generation: u64,
        identity: abi::proof::Digest256,
    ) -> libos_common::input_bootstrap_export::Witness {
        let mut witness = self.devices.witness(generation, identity);
        let (state, positive) = {
            let owned = self.owned.lock();
            (owned.state, owned.positive)
        };
        witness.controller = state_code(state);
        if witness.status == 0 {
            witness.status = self
                .queues
                .failure_status()
                .or_else(|| self.ram.failure_status())
                .unwrap_or(0) as i64;
        }
        if let Some(positive) = positive {
            witness.stage = if positive.phase == PositivePhase::Complete {
                4
            } else if positive.dma.is_some() {
                3
            } else {
                2
            };
            if let Some(data) = positive.dma {
                witness.nonce = data.nonce;
                witness.backend = data.backend_incarnation;
                witness.endpoint = data.endpoint;
                witness.endpoint_resource = data.endpoint_resource;
                witness.endpoint_generation = data.endpoint_generation;
                witness.mapping_generation = data.mapping_generation;
                witness.target_address_incarnation = data.address_incarnation;
                witness.queue_digest = data.raw_digest;
                witness.used_before = data.used_before;
                witness.used_after = data.used_after;
                witness.used_id = data.used_id;
                witness.used_length = data.used_length;
            }
        } else {
            let snapshot = self.snapshot();
            witness.preparation_owner = 1;
            witness.preparation_step = snapshot.pending_operation.unwrap_or(0);
            witness.preparation_status = snapshot.observed_status.map(|v| v as i64);
            witness.preparation_calls = snapshot.attempted_commands;
            if snapshot.activation.pending_operation.is_some() {
                witness.preparation_owner = 2;
                witness.preparation_step = snapshot.activation.pending_operation.unwrap_or(0);
                witness.preparation_status = snapshot.activation.observed_status.map(|v| v as i64);
                witness.preparation_calls = u32::from(snapshot.activation.attempts);
            }
        }
        if self
            .owned
            .lock()
            .negative
            .is_some_and(|negative| negative.phase == PositivePhase::Complete)
        {
            witness.stage = 5;
        }
        witness
    }
    pub(super) fn poll_positive_with(
        &self,
        device_io: &mut impl super::endpoint_device::Io,
        queue_io: &mut impl super::endpoint_queue::Io,
    ) -> Result<Option<super::endpoint_queue::StatusDmaObservation>, Error> {
        {
            let mut owned = self.owned.lock();
            if owned.positive.is_none() {
                if owned.state != State::TransportPrepared
                    || owned.pending.is_some()
                    || self.devices.snapshot().phase
                        != Some(super::endpoint_device::Phase::WindowReady)
                    || self.queues.snapshot().phase != Some(super::endpoint_queue::Phase::Ready)
                    || self.queues.snapshot().status_baselines != 2
                {
                    return Err(Error::NotReady);
                }
                owned.state = State::PositiveRunning;
                owned.positive = Some(Positive {
                    phase: PositivePhase::Arm,
                    dma: None,
                });
            } else if owned.state != State::PositiveRunning {
                return Err(Error::NotReady);
            }
        }
        let outcome = (|| loop {
            let phase = self.owned.lock().positive.ok_or(Error::NotReady)?.phase;
            match phase {
                PositivePhase::Arm => {
                    self.devices.arm_with(device_io).map_err(Error::Device)?;
                    self.owned.lock().positive.as_mut().unwrap().phase = PositivePhase::Dma;
                }
                PositivePhase::Dma => match self.queues.poll_positive_status_with(0, queue_io) {
                    Err(super::endpoint_queue::Error::Pending) => return Ok(None),
                    Err(error) => return Err(Error::Queue(error)),
                    Ok(super::endpoint_queue::StatusProgress::Pending(_)) => return Ok(None),
                    Ok(super::endpoint_queue::StatusProgress::Complete(data)) => {
                        if !self.devices.matches_dma(&data) {
                            return Err(Error::NotReady);
                        }
                        let mut owned = self.owned.lock();
                        let positive = owned.positive.as_mut().unwrap();
                        positive.dma = Some(data);
                        positive.phase = PositivePhase::Queues;
                    }
                },
                PositivePhase::Queues => match self.queues.stop_device_with(0, queue_io) {
                    Err(super::endpoint_queue::Error::Pending) => return Ok(None),
                    Err(error) => return Err(Error::Queue(error)),
                    Ok(()) => {
                        self.owned.lock().positive.as_mut().unwrap().phase = PositivePhase::Stop
                    }
                },
                PositivePhase::Stop => {
                    self.devices.stop_with(device_io).map_err(Error::Device)?;
                    let mut owned = self.owned.lock();
                    let positive = owned.positive.as_mut().unwrap();
                    positive.phase = PositivePhase::Complete;
                    let data = positive.dma.ok_or(Error::NotReady)?;
                    owned.state = State::TransportPrepared;
                    return Ok(Some(data));
                }
                PositivePhase::Complete => return Err(Error::NotReady),
            }
        })();
        if outcome.is_err() {
            self.owned.lock().state = State::Quarantined;
        }
        outcome
    }

    /// Descriptive operands only. The Native caller retains/revalidates the
    /// actual receiver ProcCap around each effect; this cannot grant authority.
    pub(super) fn receiver_projection_operands(
        &self,
        slot: usize,
        target_pid: u32,
        target_root: CapToken,
    ) -> Result<
        (
            abi::endpoint_mmio::ProjectRequest,
            abi::endpoint_mmio::Descriptor,
            u32,
        ),
        Error,
    > {
        use abi::endpoint_mmio as m;
        if slot > NETWORK_RECEIVER_SLOT
            || target_pid != libos_common::spawn_policy::DIAGNOSTICSOS_PID
            || target_root.res_id
                != abi::capability::ResId::make(abi::proc::ENV_ROOT_RESOURCE_TYPE, target_pid).0
            || target_root.rights != abi::proc::ENV_ROOT_CAPABILITY_RIGHTS_V1
            || target_root.mac == 0
        {
            return Err(Error::InvalidPlan);
        }
        let owned = self.owned.lock();
        if !matches!(
            owned.state,
            State::TransportPrepared
                | State::QueuePreparing
                | State::QueueStopping
                | State::QueueObserving
                | State::PositiveRunning
                | State::DevicePreparing
                | State::DeviceWindowPreparing
                | State::GraphicsQueuePreparing
                | State::GraphicsRunning
                | State::SingleQueuePreparing(_)
                | State::SingleRunning(_)
        ) || owned.pending.is_some()
            || self.ram.snapshot().phase != Some(super::endpoint_ram::Phase::Ready)
        {
            return Err(Error::NotReady);
        }
        let scope = self
            .activation
            .prepared_scope()
            .map_err(Error::Activation)?;
        let (endpoint, windows) = if slot == NETWORK_RECEIVER_SLOT {
            if self.peripheral[Peripheral::Network as usize]
                .ram
                .snapshot()
                .phase
                != Some(super::endpoint_ram::Phase::Ready)
            {
                return Err(Error::NotReady);
            }
            let network = owned.network.ok_or(Error::NotReady)?;
            (network.endpoint, network.windows)
        } else if slot == STORAGE_RECEIVER_SLOT {
            if self.peripheral[Peripheral::Block as usize]
                .ram
                .snapshot()
                .phase
                != Some(super::endpoint_ram::Phase::Ready)
            {
                return Err(Error::NotReady);
            }
            let storage = owned.storage.ok_or(Error::NotReady)?;
            (storage.endpoint, storage.windows)
        } else if slot == INPUT.count {
            if self.graphics_ram.snapshot().phase != Some(super::endpoint_ram::Phase::Ready) {
                return Err(Error::NotReady);
            }
            let graphics = owned.graphics.ok_or(Error::NotReady)?;
            (graphics.endpoint, graphics.windows)
        } else {
            let input = owned.inputs[slot].ok_or(Error::NotReady)?;
            (
                input.endpoint.ok_or(Error::NotReady)?,
                input.windows.ok_or(Error::NotReady)?,
            )
        };
        let window = windows
            .projection_plan()
            .map_err(Error::TransportMetadata)?;
        let p = m::ProjectRequest {
            version: m::VERSION,
            size: core::mem::size_of::<m::ProjectRequest>() as u16,
            flags: 0,
            iommu_root: scope.root,
            endpoint: endpoint.capability,
            target_root,
            bar_index: window.bar,
            permissions: 3,
            bar_offset: window.bar_offset,
            byte_len: window.byte_len,
            target_va: 0x0000_0003_3500_0000 + slot as u64 * 0x10000,
        };
        let expected = m::Descriptor {
            version: m::VERSION,
            size: 64,
            flags: m::DEVICE_NX_FLAGS,
            generation: 0,
            endpoint_resource: endpoint.capability.res_id,
            endpoint: endpoint.endpoint,
            virtual_start: p.target_va,
            byte_len: p.byte_len,
            permissions: p.permissions,
            page_count: (p.byte_len / 4096) as u32,
            endpoint_incarnation: endpoint.endpoint_generation,
            address_space_incarnation: 0,
        };
        let offset = u32::try_from(window.common.checked_add(4).ok_or(Error::InvalidPlan)?)
            .map_err(|_| Error::InvalidPlan)?;
        if !p.canonical() || u64::from(offset) + 4 > p.byte_len {
            return Err(Error::InvalidPlan);
        }
        Ok((p, expected, offset))
    }
    pub(super) fn receiver_view(
        &self,
        slot: usize,
        d: abi::endpoint_mmio::Descriptor,
    ) -> Result<super::endpoint_mmio_view::View, Error> {
        if slot > NETWORK_RECEIVER_SLOT || !d.canonical() {
            return Err(Error::InvalidPlan);
        }
        let o = self.owned.lock();
        let (ep, w) = if slot == NETWORK_RECEIVER_SLOT {
            let network = o.network.ok_or(Error::NotReady)?;
            (network.endpoint, network.windows)
        } else if slot == STORAGE_RECEIVER_SLOT {
            let storage = o.storage.ok_or(Error::NotReady)?;
            (storage.endpoint, storage.windows)
        } else if slot == INPUT.count {
            let graphics = o.graphics.ok_or(Error::NotReady)?;
            (graphics.endpoint, graphics.windows)
        } else {
            let i = o.inputs[slot].ok_or(Error::NotReady)?;
            (
                i.endpoint.ok_or(Error::NotReady)?,
                i.windows.ok_or(Error::NotReady)?,
            )
        };
        let p = w.projection_plan().map_err(Error::TransportMetadata)?;
        if d.endpoint_resource != ep.capability.res_id
            || d.endpoint != ep.endpoint
            || d.endpoint_incarnation != ep.endpoint_generation
            || d.virtual_start != 0x335000000 + slot as u64 * 0x10000
            || d.byte_len != p.byte_len
            || d.permissions != 3
        {
            return Err(Error::InvalidPlan);
        }
        Ok(super::endpoint_mmio_view::View {
            descriptor: d,
            common: d.virtual_start + p.common,
            notify: d.virtual_start + p.notify,
            notify_len: w.notify.len,
            notify_multiplier: w.notify.notify_multiplier,
            isr: d.virtual_start + p.isr,
            device: d.virtual_start + p.device,
        })
    }

    pub fn mark_abi_unavailable(&self) -> Result<(), Error> {
        let mut owned = self.owned.lock();
        if owned.state != State::Unstarted {
            return Err(Error::Replay);
        }
        owned.state = State::AbiUnavailable;
        Ok(())
    }

    fn command(
        &self,
        request: wire::Request,
        invoke: &mut impl FnMut(&wire::Request) -> ControlOutcome,
        commit: impl FnOnce(&mut Owned, &wire::Reply) -> bool,
    ) -> Result<wire::Reply, Error> {
        {
            let mut owned = self.owned.lock();
            if owned.state != State::Preparing || owned.pending.is_some() {
                return Err(Error::NotReady);
            }
            if !request.canonical()
                || owned.sequence >= MAX_COMMANDS
                || !matches!(
                    request.operation,
                    wire::ACQUIRE_ROOT
                        | wire::QUERY_ENDPOINT
                        | wire::OPEN_ENDPOINT
                        | wire::CREATE_DOMAIN
                        | wire::ATTACH
                        | wire::RELEASE
                )
            {
                owned.state = State::Quarantined;
                return Err(Error::InvalidReply {
                    operation: request.operation,
                });
            }
            owned.sequence += 1;
            owned.pending = Some(request);
            owned.observed = None;
            owned.observed_status = None;
        }
        // No controller mutex is held while the Kernel or host fixture runs.
        // Unwind leaves Preparing+pending, so every subsequent prepare/plan is denied.
        let result = invoke(&request);
        let mut owned = self.owned.lock();
        let reply = result.reply;
        owned.observed = Some(reply);
        owned.observed_status = Some(result.status);
        if result.status != 0 && owned.root_runtime_unavailable_before_effect(&request, &result) {
            owned.pending = None;
            owned.state = State::IommuRuntimeUnavailable;
            return Err(Error::IommuRuntimeUnavailable);
        }
        if result.status != 0 {
            owned.state = State::Quarantined;
            return Err(Error::UncertainCommand {
                operation: request.operation,
                status: result.status,
            });
        }
        if !reply.canonical() || !commit(&mut owned, &reply) {
            owned.state = State::Quarantined;
            return Err(Error::InvalidReply {
                operation: request.operation,
            });
        }
        owned.pending = None;
        Ok(reply)
    }

    pub fn prepare(
        &self,
        mut invoke: impl FnMut(&wire::Request) -> ControlOutcome,
    ) -> Result<State, Error> {
        {
            let mut owned = self.owned.lock();
            if owned.state != State::Unstarted {
                return Err(Error::Replay);
            }
            owned.state = State::Preparing;
        }
        // Endpoint discovery needs the Root, so an unavailable Runtime is
        // observed before any PCI input can be discovered or retained.
        let root = match self.command(
            wire::Request::new(wire::ACQUIRE_ROOT),
            &mut invoke,
            |owned, r| {
                if r.kind != wire::KIND_ROOT
                    || !owned.fresh_cap(r.capability)
                    || r.backend_incarnation == 0
                    || r.endpoint_count > MAX_ENDPOINTS
                {
                    return false;
                }
                owned.root = Some(*r);
                true
            },
        ) {
            Ok(root) => root,
            Err(Error::IommuRuntimeUnavailable) => return Ok(State::IommuRuntimeUnavailable),
            Err(error) => return Err(error),
        };
        for index in 0..root.endpoint_count {
            let mut request = wire::Request::new(wire::QUERY_ENDPOINT);
            request.root = root.capability;
            request.index = index;
            self.command(request, &mut invoke, |owned, r| {
                if r.kind != wire::KIND_ENDPOINT
                    || !owned.same_inventory(r)
                    || r.capability != CapToken::default()
                    || r.device > 31
                    || r.function > 7
                {
                    return false;
                }
                if INPUT.matches(r.vendor_id, r.device_id) {
                    if owned.inputs.iter().flatten().any(|i| {
                        i.description.endpoint == r.endpoint
                            || (
                                i.description.bus,
                                i.description.device,
                                i.description.function,
                            ) == (r.bus, r.device, r.function)
                    }) {
                        return false;
                    }
                    let slot = owned.input_count as usize;
                    owned.input_count += 1;
                    if slot < INPUT.count {
                        owned.inputs[slot] = Some(Input {
                            index,
                            description: *r,
                            endpoint: None,
                            domain: None,
                            binding: None,
                            windows: None,
                        });
                    }
                }
                true
            })?;
            if self.owned.lock().input_count > INPUT.count as u32 {
                break;
            }
        }
        let count = self.owned.lock().input_count;
        if count != INPUT.count as u32 {
            // No Endpoint was opened. Release only the actual returned Root,
            // and clear it only after exact known success; any error remains sticky.
            let mut request = wire::Request::new(wire::RELEASE);
            request.root = root.capability;
            request.first = root.capability;
            self.command(request, &mut invoke, |owned, r| {
                if r.kind != wire::KIND_ROOT
                    || r.capability != CapToken::default()
                    || !owned.same_inventory(r)
                {
                    return false;
                }
                owned.root = None;
                true
            })?;
            let state = if count == 0 {
                State::NoPciInput
            } else {
                State::UnsupportedTopology(count)
            };
            self.owned.lock().state = state;
            return if count == 0 {
                Ok(state)
            } else {
                Err(Error::UnsupportedTopology(count))
            };
        }
        for slot in 0..INPUT.count {
            let input = self.owned.lock().inputs[slot].ok_or(Error::NotReady)?;
            let mut request = wire::Request::new(wire::OPEN_ENDPOINT);
            request.root = root.capability;
            request.index = input.index;
            let endpoint = self.command(request, &mut invoke, |owned, r| {
                let expected = input.description;
                if r.kind != wire::KIND_ENDPOINT
                    || !owned.same_inventory(r)
                    || !owned.fresh_cap(r.capability)
                    || r.endpoint_generation == 0
                    || (
                        r.endpoint,
                        r.vendor_id,
                        r.device_id,
                        r.bus,
                        r.device,
                        r.function,
                    ) != (
                        expected.endpoint,
                        expected.vendor_id,
                        expected.device_id,
                        expected.bus,
                        expected.device,
                        expected.function,
                    )
                {
                    return false;
                }
                owned.inputs[slot].as_mut().unwrap().endpoint = Some(*r);
                true
            })?;
            let mut request = wire::Request::new(wire::CREATE_DOMAIN);
            request.root = root.capability;
            let domain = self.command(request, &mut invoke, |owned, r| {
                if r.kind != wire::KIND_DOMAIN
                    || !owned.same_inventory(r)
                    || !owned.fresh_cap(r.capability)
                    || r.hardware_domain == 0
                    || r.domain_generation == 0
                    || owned
                        .inputs
                        .iter()
                        .flatten()
                        .filter_map(|i| i.domain)
                        .any(|d| d.hardware_domain == r.hardware_domain)
                {
                    return false;
                }
                owned.inputs[slot].as_mut().unwrap().domain = Some(*r);
                true
            })?;
            let mut request = wire::Request::new(wire::ATTACH);
            request.root = root.capability;
            request.first = endpoint.capability;
            request.second = domain.capability;
            self.command(request, &mut invoke, |owned, r| {
                if r.kind != wire::KIND_BINDING
                    || !owned.same_inventory(r)
                    || !owned.fresh_cap(r.capability)
                    || r.binding_generation == 0
                    || (
                        r.endpoint,
                        r.endpoint_generation,
                        r.hardware_domain,
                        r.domain_generation,
                    ) != (
                        endpoint.endpoint,
                        endpoint.endpoint_generation,
                        domain.hardware_domain,
                        domain.domain_generation,
                    )
                {
                    return false;
                }
                owned.inputs[slot].as_mut().unwrap().binding = Some(*r);
                true
            })?;
        }
        self.owned.lock().state = State::BindingsPrepared;
        Ok(State::BindingsPrepared)
    }

    fn read_config_dword(
        &self,
        slot: usize,
        offset: u16,
        invoke: &mut impl FnMut(&wire::Request) -> ConfigOutcome,
    ) -> Result<u32, crate::virtio_pci_transport::Error> {
        use crate::virtio_pci_transport::Error as TransportError;
        let (request, endpoint) = {
            let mut owned = self.owned.lock();
            if owned.state != State::Configuring
                || owned.pending.is_some()
                || owned.config_reads >= MAX_CONFIG_READS
                || offset > 252
                || offset % 4 != 0
            {
                owned.state = State::Quarantined;
                return Err(TransportError::ReadUnknown);
            }
            let root = owned.root.ok_or(TransportError::ReadUnknown)?;
            let endpoint = owned
                .inputs
                .get(slot)
                .copied()
                .flatten()
                .and_then(|input| input.endpoint)
                .ok_or(TransportError::ReadUnknown)?;
            let mut request = wire::Request::new(wire::READ_PCI_CONFIG);
            request.root = root.capability;
            request.first = endpoint.capability;
            request.index = u32::from(offset);
            owned.config_reads += 1;
            owned.pending = Some(request);
            owned.config_observed = None;
            owned.observed_status = None;
            (request, endpoint)
        };
        let result = invoke(&request);
        let mut owned = self.owned.lock();
        owned.config_observed = Some(result.reply);
        owned.observed_status = Some(result.status);
        if result.status != 0
            || !result.reply.canonical()
            || result.reply.offset != request.index
            || result.reply.endpoint != endpoint.endpoint
            || result.reply.endpoint_resource != endpoint.capability.res_id
            || result.reply.endpoint_generation != endpoint.endpoint_generation
        {
            owned.state = State::Quarantined;
            return Err(TransportError::ReadUnknown);
        }
        owned.pending = None;
        Ok(result.reply.value)
    }

    pub fn prepare_transport(
        &self,
        mut invoke: impl FnMut(&wire::Request) -> ConfigOutcome,
    ) -> Result<State, Error> {
        {
            let mut owned = self.owned.lock();
            if owned.state != State::BindingsPrepared || owned.pending.is_some() {
                return Err(Error::Replay);
            }
            owned.state = State::Configuring;
        }
        for slot in 0..INPUT.count {
            let result = crate::virtio_pci_transport::discover(
                crate::virtio_pci_transport::INPUT,
                |offset| self.read_config_dword(slot, offset, &mut invoke),
            )
            .and_then(|windows| {
                windows.projection_plan()?;
                Ok(windows)
            });
            let mut owned = self.owned.lock();
            match result {
                Ok(windows) => {
                    owned.inputs[slot].as_mut().ok_or(Error::NotReady)?.windows = Some(windows)
                }
                Err(error) => {
                    owned.state = State::Quarantined;
                    return Err(Error::TransportMetadata(error));
                }
            }
        }
        self.owned.lock().state = State::TransportPrepared;
        Ok(State::TransportPrepared)
    }

    pub fn append_display_plan(&self, plan: &mut NamespaceProvisioningPlan) -> Result<(), Error> {
        if plan.bootstrap_reserved_target_pid() != Some(INPUT.binding_receiver_pid)
            || !plan.iommu_bindings().is_empty()
            || plan.namespace_config().pid.raw() == abi::namespace::NAMESPACE_UNBOUND
        {
            return Err(Error::InvalidPlan);
        }
        let grants = {
            let owned = self.owned.lock();
            if !self.activation.proposal_allowed()
                || !(if self.activation.committed().is_some() {
                    self.ram.can_retire()
                } else {
                    self.ram.proposal_allowed()
                })
                || !self.queues.can_retire()
                || !self.devices.can_retire()
                || !self.graphics_devices.can_retire()
                || !self.graphics_queue.can_retire()
                || !(if self.activation.committed().is_some() {
                    self.graphics_ram.can_retire()
                } else {
                    self.graphics_ram.proposal_allowed()
                })
                || !self.peripheral.iter().all(|probe| {
                    probe.devices.can_retire()
                        && probe.queue.can_retire()
                        && if self.activation.committed().is_some() {
                            probe.ram.can_retire()
                        } else {
                            probe.ram.proposal_allowed()
                        }
                })
            {
                return Err(Error::NotReady);
            }
            match owned.state {
                State::AbiUnavailable | State::IommuRuntimeUnavailable | State::NoPciInput => {
                    return Ok(());
                }
                State::UnsupportedTopology(count) => return Err(Error::UnsupportedTopology(count)),
                State::TransportPrepared => {}
                _ => return Err(Error::NotReady),
            }
            let root = owned.root.ok_or(Error::NotReady)?;
            let mut grants = [None; INPUT.count + 1];
            for (slot, input) in owned.inputs.iter().enumerate() {
                input
                    .and_then(|input| input.windows)
                    .ok_or(Error::NotReady)?
                    .projection_plan()
                    .map_err(Error::TransportMetadata)?;
                let reply = input.and_then(|i| i.binding).ok_or(Error::NotReady)?;
                grants[slot] =
                    IommuBindingGrantV2::from_binding_reply(root.capability, &reply, INPUT.purpose);
                if grants[slot].is_none() {
                    return Err(Error::NotReady);
                }
            }
            if let Some(graphics) = owned.graphics {
                graphics
                    .windows
                    .projection_plan()
                    .map_err(Error::TransportMetadata)?;
                grants[INPUT.count] = IommuBindingGrantV2::from_binding_reply(
                    root.capability,
                    &graphics.binding,
                    GRAPHICS.purpose,
                );
                if grants[INPUT.count].is_none() {
                    return Err(Error::NotReady);
                }
            }
            grants
        };
        let checkpoint = plan.capability_checkpoint();
        for grant in grants.into_iter().flatten() {
            if plan.add_iommu_binding(grant).is_err() {
                plan.restore_capability_checkpoint(checkpoint)
                    .expect("controller must restore only its own uncommitted plan suffix");
                return Err(Error::PlanCapacity);
            }
        }
        Ok(())
    }

    /// The block device's binding proposal for the StorageOS plan, never
    /// for the Display plan. A plan whose controller found no block device
    /// stays unchanged. A found device is proposed only when the activation
    /// steps report `Ready` (commit and ordinary DMA included) and
    /// [`Self::storage_block`] has no reason left; otherwise the typed reason
    /// is returned and the plan is unchanged.
    pub(super) fn append_peripheral_plan(
        &self,
        kind: Peripheral,
        plan: &mut NamespaceProvisioningPlan,
        readiness: super::EndpointActivationReadiness,
    ) -> Result<(), Error> {
        if plan.bootstrap_reserved_target_pid() != Some(kind.class().binding_receiver_pid)
            || !plan.iommu_bindings().is_empty()
            || plan.namespace_config().pid.raw() == abi::namespace::NAMESPACE_UNBOUND
        {
            return Err(Error::InvalidPlan);
        }
        let (root, storage) = {
            let owned = self.owned.lock();
            let Some(storage) = kind.member(&owned) else {
                // A quarantined preparation (for example two block devices)
                // proves no absence: it fails closed.
                return if owned.state == State::Quarantined {
                    Err(Error::NotReady)
                } else {
                    Ok(())
                };
            };
            if owned.state != State::TransportPrepared || owned.pending.is_some() {
                return Err(Error::NotReady);
            }
            (owned.root.ok_or(Error::NotReady)?, storage)
        };
        if let Some(block) = self.peripheral_block(kind) {
            return Err(Error::StorageNotActivatable(block));
        }
        if readiness != super::EndpointActivationReadiness::Ready {
            return Err(Error::StorageNotActivatable(
                StorageBlock::ActivationNotReady,
            ));
        }
        storage
            .windows
            .projection_plan()
            .map_err(Error::TransportMetadata)?;
        let grant = IommuBindingGrantV2::from_binding_reply(
            root.capability,
            &storage.binding,
            kind.class().purpose,
        )
        .ok_or(Error::NotReady)?;
        let checkpoint = plan.capability_checkpoint();
        if plan.add_iommu_binding(grant).is_err() {
            plan.restore_capability_checkpoint(checkpoint)
                .expect("controller must restore only its own uncommitted plan suffix");
            return Err(Error::PlanCapacity);
        }
        Ok(())
    }

    pub(super) fn peripheral_endpoint(&self, kind: Peripheral) -> Option<u32> {
        let owned = self.owned.lock();
        (owned.state == State::TransportPrepared && owned.pending.is_none())
            .then(|| kind.member(&owned).map(|storage| storage.endpoint.endpoint))
            .flatten()
    }

    pub(super) fn peripheral_projection_operands(
        &self,
        kind: Peripheral,
        plan: &NamespaceProvisioningPlan,
    ) -> Result<
        (
            super::input_projection::StorageOperand,
            crate::virtio_pci_transport::ModernWindows,
        ),
        Error,
    > {
        let selected = super::input_projection::peripheral_binding(plan, kind.class())
            .map_err(|_| Error::InvalidPlan)?;
        if let Some(block) = self.peripheral_block(kind) {
            return Err(Error::StorageNotActivatable(block));
        }
        let owned = self.owned.lock();
        if owned.state != State::TransportPrepared || owned.pending.is_some() {
            return Err(Error::NotReady);
        }
        let root = owned.root.ok_or(Error::NotReady)?.capability;
        let storage = kind.member(&owned).ok_or(Error::NotReady)?;
        let binding =
            IommuBindingGrantV2::from_binding_reply(root, &storage.binding, kind.class().purpose)
                .ok_or(Error::NotReady)?;
        if selected != binding {
            return Err(Error::InvalidPlan);
        }
        let window = storage
            .windows
            .projection_plan()
            .map_err(Error::TransportMetadata)?;
        Ok((
            super::input_projection::StorageOperand {
                endpoint: storage.endpoint,
                window,
                binding,
            },
            storage.windows,
        ))
    }

    pub(super) fn storage_transport_entry(
        &self,
        plan: &NamespaceProvisioningPlan,
    ) -> Result<abi::virtio_pci_bootinfo::StorageTransportEntryV1, Error> {
        let (storage, windows) = self.peripheral_projection_operands(Peripheral::Block, plan)?;
        singleton_transport_entry(
            storage.endpoint,
            storage.binding,
            storage.window,
            windows,
            0,
        )
    }

    pub(super) fn network_transport_entry(
        &self,
        plan: &NamespaceProvisioningPlan,
    ) -> Result<abi::virtio_pci_bootinfo::NetworkTransportEntryV1, Error> {
        let (operand, windows) = self.peripheral_projection_operands(Peripheral::Network, plan)?;
        singleton_transport_entry(
            operand.endpoint,
            operand.binding,
            operand.window,
            windows,
            0,
        )
    }
    pub(super) fn projection_operands(
        &self,
        plan: &NamespaceProvisioningPlan,
    ) -> Result<super::input_projection::Operands, Error> {
        let selected = super::input_projection::display_input_bindings(plan)
            .map_err(|_| Error::InvalidPlan)?;
        let owned = self.owned.lock();
        if owned.state != State::TransportPrepared || owned.pending.is_some() {
            return Err(Error::NotReady);
        }
        let root = owned.root.ok_or(Error::NotReady)?.capability;
        let mut endpoints = [wire::Reply::default(); INPUT.count];
        let mut windows = [None; INPUT.count];
        let mut bindings = [None; INPUT.count];
        for slot in 0..INPUT.count {
            let input = owned.inputs[slot].ok_or(Error::NotReady)?;
            endpoints[slot] = input.endpoint.ok_or(Error::NotReady)?;
            windows[slot] = Some(
                input
                    .windows
                    .ok_or(Error::NotReady)?
                    .projection_plan()
                    .map_err(Error::TransportMetadata)?,
            );
            bindings[slot] = IommuBindingGrantV2::from_binding_reply(
                root,
                &input.binding.ok_or(Error::NotReady)?,
                INPUT.purpose,
            );
            if bindings[slot] != Some(selected[slot]) {
                return Err(Error::InvalidPlan);
            }
        }
        let [Some(first_window), Some(second_window)] = windows else {
            return Err(Error::NotReady);
        };
        let [Some(first_binding), Some(second_binding)] = bindings else {
            return Err(Error::NotReady);
        };
        let expected_graphics = super::input_projection::display_graphics_binding(plan)
            .map_err(|_| Error::InvalidPlan)?;
        let graphics = match (owned.graphics, expected_graphics) {
            (None, None) => None,
            (Some(member), Some(binding))
                if IommuBindingGrantV2::from_binding_reply(
                    root,
                    &member.binding,
                    GRAPHICS.purpose,
                ) == Some(binding) =>
            {
                Some(super::input_projection::GraphicsOperand {
                    endpoint: member.endpoint,
                    window: member
                        .windows
                        .projection_plan()
                        .map_err(Error::TransportMetadata)?,
                    binding,
                })
            }
            _ => return Err(Error::InvalidPlan),
        };
        Ok(super::input_projection::Operands {
            root,
            endpoints,
            windows: [first_window, second_window],
            bindings: [first_binding, second_binding],
            graphics,
        })
    }

    pub(super) fn graphics_transport_entry(
        &self,
        plan: &NamespaceProvisioningPlan,
    ) -> Result<Option<abi::graphics_bootinfo::GraphicsTransportEntryV1>, Error> {
        let operands = self.projection_operands(plan)?;
        let Some(graphics) = operands.graphics else {
            return Ok(None);
        };
        let owned = self.owned.lock();
        if owned.state != State::TransportPrepared || owned.pending.is_some() {
            return Err(Error::NotReady);
        }
        let windows = owned.graphics.ok_or(Error::NotReady)?.windows;
        singleton_transport_entry(
            graphics.endpoint,
            graphics.binding,
            graphics.window,
            windows,
            INPUT.count,
        )
        .map(Some)
    }

    pub(super) fn transport_entries(
        &self,
        plan: &NamespaceProvisioningPlan,
    ) -> Result<[abi::iommu_bootinfo::InputTransportEntryV2; INPUT.count], Error> {
        let operands = self.projection_operands(plan)?;
        let owned = self.owned.lock();
        let mut entries = [abi::iommu_bootinfo::InputTransportEntryV2::default(); INPUT.count];
        for slot in 0..INPUT.count {
            let windows = owned.inputs[slot]
                .and_then(|i| i.windows)
                .ok_or(Error::NotReady)?;
            let projection = operands.windows[slot];
            let relative = |offset: u32| -> Result<u32, Error> {
                u64::from(offset)
                    .checked_sub(projection.bar_offset)
                    .and_then(|o| u32::try_from(o).ok())
                    .ok_or(Error::InvalidPlan)
            };
            entries[slot] = abi::iommu_bootinfo::InputTransportEntryV2 {
                binding: operands.bindings[slot].binding,
                endpoint: operands.endpoints[slot].endpoint,
                endpoint_resource: operands.endpoints[slot].capability.res_id,
                endpoint_incarnation: operands.endpoints[slot].endpoint_generation,
                virtual_start: super::input_projection::virtual_start_for_slot(slot)
                    .ok_or(Error::InvalidPlan)?,
                byte_len: u32::try_from(projection.byte_len).map_err(|_| Error::InvalidPlan)?,
                common_offset: relative(windows.common.offset)?,
                common_len: windows.common.len,
                notify_offset: relative(windows.notify.offset)?,
                notify_len: windows.notify.len,
                notify_multiplier: windows.notify.notify_multiplier,
                isr_offset: relative(windows.isr.offset)?,
                isr_len: windows.isr.len,
                device_offset: relative(windows.device.offset)?,
                device_len: windows.device.len,
            };
            if !entries[slot].canonical() {
                return Err(Error::InvalidPlan);
            }
        }
        Ok(entries)
    }
}
fn state_code(state: State) -> u32 {
    match state {
        State::Unstarted => 1,
        State::AbiUnavailable => 2,
        State::Preparing => 3,
        State::NoPciInput => 4,
        State::UnsupportedTopology(_) => 5,
        State::BindingsPrepared => 6,
        State::Configuring => 7,
        State::TransportPrepared => 8,
        State::ActivationPreparing => 9,
        State::RamPreparing => 10,
        State::RamRetiring => 11,
        State::ActivationCancelling => 12,
        State::QueuePreparing => 15,
        State::QueueStopping => 16,
        State::QueueObserving => 17,
        State::DevicePreparing => 18,
        State::DeviceWindowPreparing => 19,
        State::PositiveRunning => 20,
        State::DeviceCancelling => 21,
        State::Retiring => 22,
        State::Retired => 23,
        State::Quarantined => 24,
        State::GraphicsQueuePreparing => 25,
        State::GraphicsRunning => 26,
        State::IommuRuntimeUnavailable => 27,
        State::SingleQueuePreparing(Peripheral::Block) => 28,
        State::SingleQueuePreparing(Peripheral::Network) => 30,
        State::SingleRunning(Peripheral::Block) => 29,
        State::SingleRunning(Peripheral::Network) => 31,
    }
}
