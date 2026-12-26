//! Creator-owned GPU resources. Partial setup retains every returned authority;
//! this prefix never submits ARM or grants ordinary DMA activation.
use abi::{capability::CapToken, endpoint_mmio as mmio, iommu_control as wire};
use alloc::sync::Arc;
use spin::Mutex;
mod preparation;
mod probe;
pub(super) use preparation::Preparation;
#[cfg(test)]
use preparation::prepare_with;
mod retirement;

pub(super) const MMIO_BASE: u64 = 0x0000_0003_3400_0000;
pub(super) const RAM_BASE: u64 = 0x0000_0003_5000_0000;
pub(super) const RAM_PAGES: usize = 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Preparing,
    Projected,
    Mapped,
    Configured,
    Retiring,
    Retired,
    Retained,
}
#[allow(
    dead_code,
    reason = "retained actual target/resource custody survives partial setup"
)]
struct Owner {
    phase: Phase,
    mode: abi::gpu_arm::Mode,
    pid: u32,
    target: CapToken,
    root: wire::Reply,
    endpoint: wire::Reply,
    domain: wire::Reply,
    binding: wire::Reply,
    windows: Option<super::gpu_transport::ModernWindows>,
    ram: Option<super::gpu_ram::View>,
    error: isize,
    data: Option<libos_common::virtio::gpu_probe::ExecutionDataV3>,
    probe: Option<probe::State>,
    retirement: Option<retirement::State>,
}
type Cell = Mutex<Option<Arc<Mutex<Owner>>>>;
static OWNER: Cell = Mutex::new(None);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct View {
    pub(super) pid: u32,
    pub(super) endpoint: u32,
    pub(super) endpoint_resource: u32,
    pub(super) endpoint_generation: u64,
    pub(super) windows: super::gpu_transport::ModernWindows,
    pub(super) ram: super::gpu_ram::View,
}
fn cap_shape(reply: &wire::Reply, kind: u32) -> bool {
    reply.canonical()
        && reply.kind == kind
        && reply.capability.res_id >> 28 == u32::from(abi::capability::IOMMU_RESOURCE_TYPE_V2)
        && reply.capability.res_id & 0x0fff_ffff != 0
        && reply.capability.rights == wire::RIGHTS
        && reply.capability.mac != 0
}
fn retain(owner: &Arc<Mutex<Owner>>, status: isize) -> isize {
    let mut held = owner.lock();
    if held.phase == Phase::Retained && held.error < 0 {
        return held.error;
    }
    held.phase = Phase::Retained;
    held.error = if status < 0 { status } else { -abi::errno::EIO };
    held.error
}
fn control(request: &wire::Request) -> (isize, wire::Reply) {
    let mut reply = wire::Reply::empty();
    let status = native3(
        abi::syscall::SYS_EXO_IOMMU_CONTROL_V2,
        request as *const wire::Request as usize,
        &mut reply as *mut wire::Reply as usize,
        0,
    );
    (status, reply)
}
fn native3(number: usize, a: usize, b: usize, c: usize) -> isize {
    #[cfg(all(target_arch = "aarch64", target_os = "none"))]
    {
        unsafe { kagiroi_rt::sys::raw_syscall3(number, a, b, c) }
    }
    #[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
    {
        let _ = (number, a, b, c);
        -abi::errno::ENOSYS
    }
}

pub(super) struct Admission {
    mode: abi::gpu_arm::Mode,
    seq: u64,
    trace: u64,
    image: [u8; 32],
    permit_observed: bool,
}
impl Admission {
    pub(super) fn from_exact_request(
        request: &abi::spawn::SpawnRequestRefV2<'_>,
        seq: u64,
        binding: super::SpawnStdoutSinkBinding,
    ) -> Option<Self> {
        if seq == 0
            || !super::hello_sink_admission::allows_virtio_gpu_probe(
                request,
                super::linked_boot_kex(&super::VIRTIO_GPU_PROBE_KEX),
            )
            || !abi::spawn::spawn_trace_requires_stdout_sink_binding(binding.trace_id)
            || !binding.capability.is_structurally_valid_strict()
            || binding.capability.owner_pid != super::spawn_policy::DISPLAYOS_PID
        {
            return None;
        }
        let image: [u8; 32] = request.integrity_hash_bytes().try_into().ok()?;
        if image == [0; 32] {
            return None;
        }
        Some(Self {
            mode: super::hello_sink_admission::gpu_mode(request)?,
            seq,
            trace: binding.trace_id,
            image,
            permit_observed: false,
        })
    }
    pub(super) fn progress_identity(&self, pid: u32) -> super::gpu_progress::Identity {
        super::gpu_progress::Identity {
            pid,
            trace: self.trace,
            seq: self.seq,
            image: self.image,
        }
    }
    pub(super) fn observe_permit_wait(
        &mut self,
        pid: u32,
        progress: &mut super::gpu_progress::Publisher<'_>,
    ) {
        if !self.permit_observed {
            self.permit_observed = true;
            super::gpu_progress::emit(
                self.progress_identity(pid),
                super::gpu_progress::Point::enter(abi::gpu_progress::PERMIT, 0),
                progress,
            );
        }
    }
}

pub(super) fn control_from_bound_ingress(ingress: super::GpuControlIngress) -> Result<u32, isize> {
    probe::from_bound_ingress(ingress)
}

/// Ordering/correlation guard from the actual retained creator job. It is not
/// Kernel authority; each revoke/RELEASE still authenticates its real CAP.
pub(super) struct RetirementJob {
    data: libos_common::virtio::gpu_probe::ExecutionDataV3,
    root: wire::Reply,
    binding: wire::Reply,
    probe_closed: bool,
}
impl RetirementJob {
    pub(super) fn data(&self) -> &libos_common::virtio::gpu_probe::ExecutionDataV3 {
        &self.data
    }
    pub(super) fn matches_control(&self, root: &wire::Reply, binding: &wire::Reply) -> bool {
        *root == self.root && *binding == self.binding
    }
    pub(super) fn probe_closed(&self) -> bool {
        self.probe_closed
    }
    #[cfg(test)]
    pub(super) fn for_test(
        data: libos_common::virtio::gpu_probe::ExecutionDataV3,
        root: wire::Reply,
        binding: wire::Reply,
        probe_closed: bool,
    ) -> Self {
        Self {
            data,
            root,
            binding,
            probe_closed,
        }
    }
}
pub(super) fn try_retire_after_completion_candidate(pid: u32) -> Result<(), isize> {
    retirement::after_completion_candidate(pid)
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::cell::RefCell;
    const PID: u32 = (1 << abi::proc::PID_INDEX_BITS_V1) | 41;
    fn target() -> CapToken {
        CapToken {
            res_id: abi::capability::ResId::make(abi::proc::ENV_ROOT_RESOURCE_TYPE, PID).0,
            rights: abi::proc::ENV_ROOT_CAPABILITY_RIGHTS_V1,
            mac: 17,
        }
    }
    fn reply(kind: u32) -> wire::Reply {
        let mut r = wire::Reply::empty();
        r.kind = kind;
        r.capability = CapToken {
            res_id: 0xf0000000 | kind,
            rights: wire::RIGHTS,
            mac: kind as u64 + 1,
        };
        r.endpoint_count = 1;
        r.backend_incarnation = 8;
        r.endpoint = 24;
        r.vendor_id = 0x1af4;
        r.device_id = 0x1050;
        r.endpoint_generation = 2;
        r.hardware_domain = 3;
        r.domain_generation = 4;
        r.binding_generation = 5;
        r
    }
    fn windows() -> super::super::gpu_transport::ModernWindows {
        use super::super::gpu_transport::{ModernWindows, Window};
        let w = |offset, len| Window {
            bar: 4,
            offset,
            len,
            notify_multiplier: 0,
        };
        ModernWindows {
            common: w(0, 56),
            notify: Window {
                notify_multiplier: 4,
                ..w(4096, 4096)
            },
            isr: w(8192, 1),
            device: w(12288, 16),
        }
    }
    fn ram() -> super::super::gpu_ram::View {
        super::super::gpu_ram::View {
            target_pid: PID,
            cpu_base: RAM_BASE,
            iova: 0x1000_0000,
            page_count: RAM_PAGES as u32,
            mapping_generation: 9,
        }
    }
    fn control_reply(request: &wire::Request) -> wire::Reply {
        reply(match request.operation {
            wire::ACQUIRE_ROOT => wire::KIND_ROOT,
            wire::QUERY_ENDPOINT | wire::OPEN_ENDPOINT => wire::KIND_ENDPOINT,
            wire::CREATE_DOMAIN => wire::KIND_DOMAIN,
            wire::ATTACH => wire::KIND_BINDING,
            other => panic!("unexpected effect {other}"),
        })
    }
    fn unlocked(cell: &Cell) {
        let held = cell.try_lock().expect("global owner lock crosses callback");
        assert!(
            held.as_ref()
                .expect("owner before effect")
                .try_lock()
                .is_some()
        );
    }
    #[test]
    fn actual_adapter_prefix_orders_binding_projection_then_one_ram_run_without_arm() {
        let cell = Cell::new(None);
        let calls = RefCell::new(alloc::vec::Vec::new());
        let view = prepare_with(
            &cell,
            PID,
            target(),
            |request| {
                unlocked(&cell);
                assert!(request.canonical());
                calls.borrow_mut().push(request.operation);
                (0, control_reply(request))
            },
            |root, endpoint| {
                unlocked(&cell);
                assert_eq!(root.capability, reply(wire::KIND_ROOT).capability);
                assert_eq!(endpoint.capability, reply(wire::KIND_ENDPOINT).capability);
                Ok(windows())
            },
            |request| {
                unlocked(&cell);
                assert!(request.canonical());
                assert_eq!(request.target_root, target());
                assert_eq!(request.permissions, 3);
                assert_eq!(request.target_va, MMIO_BASE);
                assert_eq!(request.byte_len, 16384);
                calls.borrow_mut().push(638);
                0
            },
            |root, binding| {
                unlocked(&cell);
                assert_eq!(root.capability, reply(wire::KIND_ROOT).capability);
                assert_eq!(binding.capability, reply(wire::KIND_BINDING).capability);
                assert_eq!(cell.lock().as_ref().unwrap().lock().phase, Phase::Projected);
                calls.borrow_mut().push(639);
                Ok(ram())
            },
        )
        .unwrap();
        assert_eq!(*calls.borrow(), [1, 2, 3, 4, 5, 638, 639]);
        assert_eq!(view.pid, PID);
        let slot = cell.lock();
        let held = slot.as_ref().unwrap().lock();
        assert_eq!(held.phase, Phase::Mapped);
        assert_eq!(held.target, target());
        assert_eq!(held.domain.capability, reply(wire::KIND_DOMAIN).capability);
    }
    #[test]
    fn every_unknown_control_output_is_retained_and_reentry_has_no_effect() {
        for failed in [1, 2, 3, 4, 5] {
            let cell = Cell::new(None);
            assert_eq!(
                prepare_with(
                    &cell,
                    PID,
                    target(),
                    |request| {
                        unlocked(&cell);
                        let r = control_reply(request);
                        (
                            if request.operation == failed {
                                -abi::errno::EIO
                            } else {
                                0
                            },
                            r,
                        )
                    },
                    |_, _| Ok(windows()),
                    |_| 0,
                    |_, _| Ok(ram())
                ),
                Err(-abi::errno::EIO)
            );
            {
                let slot = cell.lock();
                let held = slot.as_ref().unwrap().lock();
                assert_eq!(held.phase, Phase::Retained);
                if failed == wire::ATTACH {
                    assert_eq!(held.binding.capability, reply(4).capability);
                }
                if failed == wire::CREATE_DOMAIN {
                    assert_eq!(held.domain.capability, reply(3).capability);
                }
            }
            assert_eq!(
                prepare_with(
                    &cell,
                    PID,
                    target(),
                    |_| panic!("replayed control"),
                    |_, _| panic!("replayed config"),
                    |_| panic!("replayed projection"),
                    |_, _| panic!("replayed RAM")
                ),
                Err(-abi::errno::EBUSY)
            );
        }
    }
    #[test]
    fn mismatched_binding_and_project_or_ram_failure_never_publish_a_view() {
        for failure in 0..4 {
            let cell = Cell::new(None);
            let result = prepare_with(
                &cell,
                PID,
                target(),
                |request| {
                    let mut r = control_reply(request);
                    if failure == 0 && request.operation == wire::ATTACH {
                        r.endpoint_generation += 1;
                    }
                    (0, r)
                },
                |_, _| Ok(windows()),
                |_| {
                    assert_ne!(failure, 0, "projection followed wrong binding");
                    if failure == 1 { -abi::errno::EIO } else { 0 }
                },
                |_, _| {
                    assert!(failure >= 2, "RAM followed projection failure");
                    if failure == 2 {
                        Err(super::super::gpu_ram::Error::Mapping)
                    } else {
                        Ok(super::super::gpu_ram::View {
                            target_pid: PID + 1,
                            ..ram()
                        })
                    }
                },
            );
            assert!(result.is_err());
            assert_eq!(cell.lock().as_ref().unwrap().lock().phase, Phase::Retained);
        }
    }
}

pub(super) fn drive_registered_fault() -> Result<(), isize> {
    probe::drive_registered_fault()
}
