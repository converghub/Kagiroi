//! Retained caller operands for the Kernel's single-region bus-master gate.
use abi::{capability::CapToken, endpoint_dma as a};
use spin::Mutex;

/// Descriptive endpoint identity, independent of a device's transport layout.
/// Shape validation issues no Binding, DMA, IRQ or bus-master authority.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EndpointDmaIdentityV1 {
    binding: CapToken,
    endpoint: u32,
    endpoint_resource: u32,
    endpoint_incarnation: u64,
}
impl EndpointDmaIdentityV1 {
    pub fn new(
        binding: CapToken,
        endpoint: u32,
        endpoint_resource: u32,
        endpoint_incarnation: u64,
    ) -> Option<Self> {
        let value = Self {
            binding,
            endpoint,
            endpoint_resource,
            endpoint_incarnation,
        };
        value.canonical().then_some(value)
    }
    fn canonical(&self) -> bool {
        abi::iommu_control::dma_binding_selector_v2_canonical(self.binding)
            && self.endpoint_resource >> 28 == u32::from(abi::capability::IOMMU_RESOURCE_TYPE_V2)
            && self.endpoint_resource != self.binding.res_id
            && self.endpoint_incarnation != 0
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DmaDeviceGatePhase {
    Fresh,
    Prepared,
    Enabling,
    Enabled,
    EnableUnknown,
    Disabling,
    ObservingOff,
    Disabled,
    DisableUnknown,
}
#[derive(Clone, Copy)]
struct Expected {
    dma: CapToken,
    pid: u32,
    namespace: u32,
    entry: EndpointDmaIdentityV1,
    address_incarnation: u64,
    irq: abi::pci_irq::Entry,
    irq_observation: abi::pci_irq::LineObservation,
}
impl Expected {
    fn matches(&self, v: &a::Observation, allow_unenabled_off: bool) -> bool {
        v.valid()
            && v.address_incarnation == self.address_incarnation
            && v.dma_resource == self.dma.res_id
            && v.owner_pid == self.pid
            && v.namespace == self.namespace
            && v.binding_resource == self.entry.binding.res_id
            && v.endpoint == self.entry.endpoint
            && v.endpoint_resource == self.entry.endpoint_resource
            && v.endpoint_incarnation == self.entry.endpoint_incarnation
            && v.address_root == self.irq_observation.address_root
            && if allow_unenabled_off && v.irq_resource == 0 {
                v.phase == a::DISABLED
            } else {
                v.irq_resource == self.irq.capability.res_id
                    && v.irq_incarnation == self.irq_observation.resource_incarnation
                    && v.irq_ring_generation == self.irq_observation.ring_generation
            }
    }
}
struct State {
    phase: DmaDeviceGatePhase,
    expected: Option<Expected>,
    requests: [Option<a::Request>; 3],
    statuses: [Option<isize>; 3],
    observation: Option<a::Observation>,
}
pub struct EndpointDmaDeviceGate {
    state: Mutex<State>,
    outputs: [Mutex<[u8; a::Observation::WIRE_BYTES]>; 3],
}
impl EndpointDmaDeviceGate {
    pub const fn new() -> Self {
        Self {
            state: Mutex::new(State {
                phase: DmaDeviceGatePhase::Fresh,
                expected: None,
                requests: [None; 3],
                statuses: [None; 3],
                observation: None,
            }),
            outputs: [const { Mutex::new([0; a::Observation::WIRE_BYTES]) }; 3],
        }
    }
    pub fn phase(&self) -> DmaDeviceGatePhase {
        self.state.lock().phase
    }
    pub fn observation(&self) -> Option<a::Observation> {
        self.state.lock().observation
    }
    pub fn prepare(
        &self,
        dma: CapToken,
        pid: u32,
        namespace: u32,
        entry: EndpointDmaIdentityV1,
        address_incarnation: u64,
        irq: abi::pci_irq::Entry,
        irq_observation: abi::pci_irq::LineObservation,
    ) -> Result<(), isize> {
        let mut s = self.state.lock();
        if s.phase != DmaDeviceGatePhase::Fresh
            || !a::Request::enable(dma, irq.capability).canonical()
            || !abi::proc::exact_pid_identity_is_valid_v1(pid)
            || !entry.canonical()
            || address_incarnation == 0
            || !irq.canonical()
            || irq.endpoint != entry.endpoint
            || irq.trigger != 4
            || !irq_observation.valid()
            || irq_observation.operation != abi::pci_irq::OBSERVE_LINE
            || irq_observation.owner_pid != pid
            || irq_observation.intid != irq.intid
            || irq_observation.trigger != 4
            || !matches!(
                irq_observation.phase,
                abi::pci_irq::BOUND | abi::pci_irq::MASKED
            )
            || irq_observation.lost != 0
        {
            return Err(-abi::errno::EINVAL);
        }
        s.expected = Some(Expected {
            dma,
            pid,
            namespace,
            entry,
            address_incarnation,
            irq,
            irq_observation,
        });
        s.phase = DmaDeviceGatePhase::Prepared;
        Ok(())
    }
    pub fn enable_with(
        &self,
        invoke: impl FnOnce(&a::Request, &mut [u8; a::Observation::WIRE_BYTES]) -> isize,
    ) -> Result<a::Observation, isize> {
        let request = {
            let mut s = self.state.lock();
            if s.phase != DmaDeviceGatePhase::Prepared {
                return Err(-abi::errno::EBUSY);
            }
            let expected = s.expected.ok_or(-abi::errno::EINVAL)?;
            let r = a::Request::enable(expected.dma, expected.irq.capability);
            s.requests[0] = Some(r);
            s.phase = DmaDeviceGatePhase::Enabling;
            r
        };
        let mut output = self.outputs[0].lock();
        let status = invoke(&request, &mut output);
        let decoded = a::Observation::decode(&output[..]);
        let mut s = self.state.lock();
        s.statuses[0] = Some(status);
        let valid = decoded
            .filter(|v| s.expected.is_some_and(|e| e.matches(v, false)) && v.phase == a::ENABLED);
        if status != 0 || valid.is_none() {
            s.phase = DmaDeviceGatePhase::EnableUnknown;
            return Err(if status == 0 {
                -abi::errno::EIO
            } else {
                status
            });
        }
        let v = valid.unwrap();
        s.observation = Some(v);
        s.phase = DmaDeviceGatePhase::Enabled;
        Ok(v)
    }
    /// Known disabled receipts are reused without another effect. A prepared
    /// but never-enabled sibling must obtain actual Kernel BME-off readback.
    pub fn stop_after_reset_with(
        &self,
        reset_observed: bool,
        invoke: impl FnOnce(&a::Request, &mut [u8; a::Observation::WIRE_BYTES]) -> isize,
    ) -> Result<a::Observation, isize> {
        let (request, slot) = {
            let mut s = self.state.lock();
            if !reset_observed {
                return Err(-abi::errno::EBUSY);
            }
            if s.phase == DmaDeviceGatePhase::Disabled {
                return s.observation.ok_or(-abi::errno::EIO);
            }
            let (operation, slot, phase) = match s.phase {
                DmaDeviceGatePhase::Prepared => (a::OBSERVE, 2, DmaDeviceGatePhase::ObservingOff),
                DmaDeviceGatePhase::Enabled | DmaDeviceGatePhase::EnableUnknown => {
                    (a::DISABLE, 1, DmaDeviceGatePhase::Disabling)
                }
                _ => return Err(-abi::errno::EBUSY),
            };
            let expected = s.expected.ok_or(-abi::errno::EINVAL)?;
            let r = a::Request::terminal(operation, expected.dma);
            s.requests[slot] = Some(r);
            s.phase = phase;
            (r, slot)
        };
        let mut output = self.outputs[slot].lock();
        let status = invoke(&request, &mut output);
        let decoded = a::Observation::decode(&output[..]);
        let mut s = self.state.lock();
        s.statuses[slot] = Some(status);
        let valid = decoded.filter(|v| {
            v.phase == a::DISABLED
                && s.expected
                    .is_some_and(|e| e.matches(v, request.operation == a::OBSERVE))
                && s.observation.is_none_or(|old| old.same_scope(v))
        });
        if status != 0 || valid.is_none() {
            s.phase = DmaDeviceGatePhase::DisableUnknown;
            return Err(if status == 0 {
                -abi::errno::EIO
            } else {
                status
            });
        }
        let v = valid.unwrap();
        s.observation = Some(v);
        s.phase = DmaDeviceGatePhase::Disabled;
        Ok(v)
    }
    pub fn enable(&self) -> Result<a::Observation, isize> {
        self.enable_with(native)
    }
    pub fn stop_after_reset(&self, reset_observed: bool) -> Result<a::Observation, isize> {
        self.stop_after_reset_with(reset_observed, native)
    }
}
fn native(request: &a::Request, output: &mut [u8; a::Observation::WIRE_BYTES]) -> isize {
    #[cfg(all(target_arch = "aarch64", target_os = "none"))]
    {
        unsafe {
            kagiroi_rt::sys::raw_syscall3(
                abi::syscall::SYS_EXO_ENDPOINT_DMA_V1,
                request as *const _ as usize,
                output.as_mut_ptr() as usize,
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
mod tests {
    use super::*;
    use abi::iommu_bootinfo::InputTransportEntryV2;
    fn entry() -> InputTransportEntryV2 {
        InputTransportEntryV2 {
            binding: CapToken {
                res_id: 0xf0000002,
                rights: abi::iommu_control::RIGHTS,
                mac: 4,
            },
            endpoint: 24,
            endpoint_resource: 0xf0000003,
            endpoint_incarnation: 9,
            virtual_start: 0x334000000,
            byte_len: 4096,
            common_offset: 0,
            common_len: 56,
            notify_offset: 256,
            notify_len: 128,
            notify_multiplier: 4,
            isr_offset: 512,
            isr_len: 1,
            device_offset: 768,
            device_len: 136,
        }
    }
    fn cap() -> CapToken {
        CapToken {
            res_id: 0x40000001,
            rights: (abi::capability::Rights::R
                | abi::capability::Rights::W
                | abi::capability::Rights::M
                | abi::capability::Rights::D
                | abi::capability::Rights::S)
                .bits(),
            mac: 7,
        }
    }
    fn irq() -> abi::pci_irq::Entry {
        abi::pci_irq::Entry {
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
                mac: 12,
            },
        }
    }
    fn irq_observation() -> abi::pci_irq::LineObservation {
        abi::pci_irq::LineObservation {
            version: 1,
            size: 64,
            operation: abi::pci_irq::OBSERVE_LINE,
            phase: abi::pci_irq::BOUND,
            owner_pid: 3,
            intid: 35,
            trigger: 4,
            resource_incarnation: 11,
            address_root: 0x1000,
            ring_generation: 2,
            delivered: 0,
            lost: 0,
        }
    }
    fn observation(phase: u32) -> a::Observation {
        a::Observation {
            phase,
            owner_pid: 3,
            dma_resource: cap().res_id,
            mapping_generation: 7,
            binding_resource: entry().binding.res_id,
            endpoint_resource: entry().endpoint_resource,
            binding_incarnation: 8,
            endpoint_incarnation: 9,
            domain_epoch: 1,
            backend: 1,
            address_root: 0x1000,
            address_incarnation: 2,
            endpoint: 24,
            namespace: 0,
            irq_resource: irq().capability.res_id,
            irq_incarnation: 11,
            irq_ring_generation: 2,
        }
    }
    fn identity() -> EndpointDmaIdentityV1 {
        let e = entry();
        EndpointDmaIdentityV1::new(
            e.binding,
            e.endpoint,
            e.endpoint_resource,
            e.endpoint_incarnation,
        )
        .unwrap()
    }
    fn prepared() -> EndpointDmaDeviceGate {
        let g = EndpointDmaDeviceGate::new();
        g.prepare(cap(), 3, 0, identity(), 2, irq(), irq_observation())
            .unwrap();
        g
    }
    #[test]
    fn generic_endpoint_identity_is_independent_of_input_transport_minimum() {
        let mut short = entry();
        short.device_len = 16;
        assert!(!short.canonical()); // The INPUT wire still requires 136 bytes.
        let gpu_identity = EndpointDmaIdentityV1::new(
            short.binding,
            40,
            short.endpoint_resource,
            short.endpoint_incarnation,
        )
        .unwrap();
        let mut gpu_irq = irq();
        gpu_irq.endpoint = 40;
        gpu_irq.device = 5;
        gpu_irq.device_id = 0x1050;
        let g = EndpointDmaDeviceGate::new();
        g.prepare(cap(), 3, 0, gpu_identity, 2, gpu_irq, irq_observation())
            .unwrap();
        // Host reply model only. No Kernel/GPU authority is constructed here.
        g.enable_with(|request, output| {
            assert!(request.canonical());
            let mut value = observation(a::ENABLED);
            value.endpoint = 40;
            *output = value.encode();
            0
        })
        .unwrap();
        assert_eq!(g.phase(), DmaDeviceGatePhase::Enabled);
        assert!(
            g.stop_after_reset_with(false, |_, _| panic!("reset required"))
                .is_err()
        );
        g.stop_after_reset_with(true, |_, output| {
            let mut value = observation(a::DISABLED);
            value.endpoint = 40;
            *output = value.encode();
            0
        })
        .unwrap();
        assert_eq!(g.phase(), DmaDeviceGatePhase::Disabled);
    }
    #[test]
    fn malformed_endpoint_identity_or_wrong_irq_rejects_before_request() {
        for fault in 0..5 {
            let mut identity = identity();
            match fault {
                0 => identity.binding.mac = 0,
                1 => identity.binding.rights = 0,
                2 => identity.endpoint_resource = identity.binding.res_id,
                3 => identity.endpoint_resource = 0x100,
                _ => identity.endpoint_incarnation = 0,
            }
            assert!(
                EndpointDmaIdentityV1::new(
                    identity.binding,
                    identity.endpoint,
                    identity.endpoint_resource,
                    identity.endpoint_incarnation
                )
                .is_none()
            );
            let g = EndpointDmaDeviceGate::new();
            assert_eq!(
                g.prepare(cap(), 3, 0, identity, 2, irq(), irq_observation()),
                Err(-abi::errno::EINVAL)
            );
            assert_eq!(g.phase(), DmaDeviceGatePhase::Fresh);
            assert!(g.state.lock().requests.iter().all(Option::is_none));
            assert!(
                g.enable_with(|_, _| panic!("malformed identity effect"))
                    .is_err()
            );
        }
        let mut foreign = identity();
        foreign.endpoint = 40;
        let g = EndpointDmaDeviceGate::new();
        assert_eq!(
            g.prepare(cap(), 3, 0, foreign, 2, irq(), irq_observation()),
            Err(-abi::errno::EINVAL)
        );
        assert_eq!(g.phase(), DmaDeviceGatePhase::Fresh);
        assert!(g.state.lock().requests.iter().all(Option::is_none));
    }
    #[test]
    fn reset_known_disable_and_matching_scope_are_required_for_retirement() {
        let g = prepared();
        g.enable_with(|r, o| {
            assert!(r.canonical());
            *o = observation(a::ENABLED).encode();
            0
        })
        .unwrap();
        assert!(
            g.stop_after_reset_with(false, |_, _| panic!("no reset"))
                .is_err()
        );
        assert!(g.enable_with(|_, _| panic!("rearm")).is_err());
        g.stop_after_reset_with(true, |r, o| {
            assert_eq!(r.operation, a::DISABLE);
            *o = observation(a::DISABLED).encode();
            0
        })
        .unwrap();
        assert_eq!(g.phase(), DmaDeviceGatePhase::Disabled);
        assert!(
            g.stop_after_reset_with(true, |_, _| panic!("no reissue"))
                .is_ok()
        );
    }
    #[test]
    fn unknown_enable_can_only_stop_once_and_wrong_epoch_or_space_is_retained() {
        for mode in 0..9 {
            let g = prepared();
            let result = g.enable_with(|_, o| {
                *o = observation(a::ENABLED).encode();
                if mode == 0 { -abi::errno::EIO } else { 0 }
            });
            assert_eq!(result.is_ok(), mode != 0);
            let result = g.stop_after_reset_with(true, |_, o| {
                let mut v = observation(a::DISABLED);
                match mode {
                    1 => v.domain_epoch += 1,
                    2 => v.address_incarnation += 1,
                    3 => v.owner_pid += 1,
                    5 => v.binding_resource += 1,
                    6 => v.endpoint_resource += 1,
                    7 => v.endpoint_incarnation += 1,
                    8 => v.endpoint += 8,
                    _ => {}
                }
                *o = v.encode();
                if mode == 4 { -abi::errno::EIO } else { 0 }
            });
            assert_eq!(result.is_ok(), mode == 0);
            assert_eq!(g.phase() == DmaDeviceGatePhase::Disabled, mode == 0);
            if mode != 0 {
                assert!(
                    g.stop_after_reset_with(true, |_, _| panic!("retry"))
                        .is_err()
                );
            }
        }
    }
    #[test]
    fn never_enabled_sibling_requires_actual_off_observation() {
        let fresh = EndpointDmaDeviceGate::new();
        assert!(
            fresh
                .stop_after_reset_with(true, |_, _| panic!("no operands"))
                .is_err()
        );
        for succeeds in [false, true] {
            let g = prepared();
            assert_eq!(
                g.stop_after_reset_with(true, |r, o| {
                    assert_eq!(r.operation, a::OBSERVE);
                    if succeeds {
                        *o = observation(a::DISABLED).encode();
                    }
                    0
                })
                .is_ok(),
                succeeds
            );
            assert_eq!(g.phase() == DmaDeviceGatePhase::Disabled, succeeds);
            assert!(g.enable_with(|_, _| panic!("no rearm")).is_err());
        }
    }
    #[test]
    fn unwind_preserves_stable_output_and_prevents_reissue() {
        let g = prepared();
        let ptr = core::cell::Cell::new(0);
        assert!(
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| g.enable_with(|_, o| {
                ptr.set(o.as_ptr() as usize);
                *o = observation(a::ENABLED).encode();
                panic!("interrupted")
            })))
            .is_err()
        );
        assert_eq!(g.phase(), DmaDeviceGatePhase::Enabling);
        assert_eq!(g.outputs[0].lock().as_ptr() as usize, ptr.get());
        assert_eq!(g.outputs[0].lock()[4], a::ENABLED as u8);
        assert!(g.enable_with(|_, _| panic!("replay")).is_err());
        assert!(
            g.stop_after_reset_with(true, |_, _| panic!("unresolved callback"))
                .is_err()
        );
    }
}
