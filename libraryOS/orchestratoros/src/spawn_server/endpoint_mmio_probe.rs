//! One-shot exact-build receiver grant. Device selection and cleanup policy
//! live here; the Kernel supplies range/PTE protection and exact terminal.
#![allow(unsafe_code)]
use abi::{capability::CapToken, endpoint_mmio as mmio, iommu_control as wire};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Fresh,
    Preparing,
    Projected,
    Unprojected,
    EndpointRetired,
    Retired,
    Quarantined,
}

struct Owner {
    phase: Phase,
    pid: u32,
    root: wire::Reply,
    endpoint: wire::Reply,
    target_root: CapToken,
    origin: Origin,
    error: isize,
}
#[derive(Clone, Copy, Default)]
struct Origin {
    trace: u64,
    seq: u64,
    image: abi::proof::Digest256,
}
impl Origin {
    fn canonical(&self) -> bool {
        abi::spawn::spawn_trace_requires_stdout_sink_binding(self.trace)
            && self.seq != 0
            && !self.image.is_zero()
    }
}
impl Owner {
    fn new() -> Self {
        Self {
            phase: Phase::Fresh,
            pid: 0,
            root: wire::Reply::empty(),
            endpoint: wire::Reply::empty(),
            target_root: CapToken::default(),
            origin: Origin::default(),
            error: 0,
        }
    }
    fn fail(&mut self, error: isize) -> Result<(), isize> {
        self.error = error;
        self.phase = Phase::Quarantined;
        Err(error)
    }
    fn prepare(
        &mut self,
        pid: u32,
        target_root: CapToken,
        origin: Origin,
        mut control: impl FnMut(&wire::Request) -> (isize, wire::Reply),
        mut project: impl FnMut(&mmio::ProjectRequest) -> isize,
    ) -> Result<(), isize> {
        if self.phase != Phase::Fresh {
            return Err(-abi::errno::EBUSY);
        }
        if !origin.canonical()
            || !abi::proc::is_dynamic_pid_v1(pid)
            || target_root.res_id
                != abi::capability::ResId::make(abi::proc::ENV_ROOT_RESOURCE_TYPE, pid).0
            || target_root.rights != abi::proc::ENV_ROOT_CAPABILITY_RIGHTS_V1
            || target_root.mac == 0
        {
            return Err(-abi::errno::EPERM);
        }
        self.phase = Phase::Preparing;
        self.pid = pid;
        self.target_root = target_root; // borrowed from the still-owned actual ProcCap
        self.origin = origin;
        let (status, reply) = control(&wire::Request::new(wire::ACQUIRE_ROOT));
        self.root = reply; // retain even malformed/unknown output; never retry.
        if status != 0 || !valid_cap(self.root, wire::KIND_ROOT) || self.root.endpoint_count > 128 {
            return self.fail(if status < 0 { status } else { -abi::errno::EIO });
        }
        let mut selected = None;
        for index in 0..self.root.endpoint_count {
            let mut request = wire::Request::new(wire::QUERY_ENDPOINT);
            request.root = self.root.capability;
            request.index = index;
            let (status, info) = control(&request);
            if status != 0 || !info.canonical() || info.kind != wire::KIND_ENDPOINT {
                return self.fail(if status < 0 { status } else { -abi::errno::EIO });
            }
            if info.vendor_id == 0x1af4 && info.device_id == 0x1052 {
                selected = Some(index);
                break;
            }
        }
        let Some(index) = selected else {
            return self.fail(-abi::errno::ENOENT);
        };
        let mut request = wire::Request::new(wire::OPEN_ENDPOINT);
        request.root = self.root.capability;
        request.index = index;
        let (status, reply) = control(&request);
        self.endpoint = reply;
        if status != 0 || !valid_cap(self.endpoint, wire::KIND_ENDPOINT) {
            return self.fail(if status < 0 { status } else { -abi::errno::EIO });
        }
        // First BAR page only. The Kernel validates the actual current range;
        // this CPU read does not claim common-config/feature/status semantics.
        let request = mmio::ProjectRequest {
            version: mmio::VERSION,
            size: 88,
            flags: 0,
            iommu_root: self.root.capability,
            endpoint: self.endpoint.capability,
            target_root,
            bar_index: 4,
            permissions: 1,
            bar_offset: 0,
            byte_len: 4096,
            target_va: 0x0000_0003_3400_0000,
        };
        let status = project(&request);
        if status != 0 {
            return self.fail(if status < 0 { status } else { -abi::errno::EIO });
        }
        self.phase = Phase::Projected;
        Ok(())
    }
    fn unproject_report(
        &mut self,
        report: &mmio::UnprojectReportV1,
        mut unproject: impl FnMut(&mmio::UnprojectRequest) -> isize,
    ) -> Result<(), isize> {
        if self.phase != Phase::Projected
            || !report.canonical()
            || report.read.pid != self.pid
            || report.spawn_trace_id != self.origin.trace
            || report.spawn_req_seq != self.origin.seq
            || report.image_digest != self.origin.image
            || report.read.descriptor.endpoint_resource != self.endpoint.capability.res_id
            || report.read.descriptor.virtual_start != 0x0000_0003_3400_0000
            || report.read.descriptor.byte_len != 4096
        {
            return Err(-abi::errno::EPERM);
        }
        let request = mmio::UnprojectRequest {
            version: mmio::VERSION,
            size: 64,
            flags: 0,
            iommu_root: self.root.capability,
            endpoint: self.endpoint.capability,
            target_root: self.target_root,
            generation: report.read.descriptor.generation,
        };
        let status = unproject(&request);
        if mmio::unproject_outcome(status) == mmio::UnprojectOutcome::DeferredReadersActive {
            return Err(status);
        }
        if status != 0 {
            return self.fail(if status < 0 { status } else { -abi::errno::EIO });
        }
        self.phase = Phase::Unprojected;
        Ok(())
    }
    fn after_terminal(
        &mut self,
        pid: u32,
        control: impl FnMut(&wire::Request) -> (isize, wire::Reply),
    ) -> Result<(), isize> {
        if self.pid != pid || self.phase == Phase::Fresh || self.phase == Phase::Retired {
            return Ok(());
        }
        self.retire_parent(control)
    }
    fn after_known_unproject(
        &mut self,
        control: impl FnMut(&wire::Request) -> (isize, wire::Reply),
    ) -> Result<(), isize> {
        if self.phase != Phase::Unprojected {
            return Err(-abi::errno::EBUSY);
        }
        // The exact syscall already removed every leaf under writer/TLBI
        // custody. Receiver exit is unnecessary for releasing this borrower.
        // RELEASE still checks the private known-terminal/parent RES pin.
        self.retire_parent(control)
    }
    fn retire_parent(
        &mut self,
        mut control: impl FnMut(&wire::Request) -> (isize, wire::Reply),
    ) -> Result<(), isize> {
        // Ambiguous setup/teardown is retained; a later PID disappearance or
        // cleanup retry never reconstructs authority or reissues the effect.
        if !matches!(
            self.phase,
            Phase::Projected | Phase::Unprojected | Phase::EndpointRetired
        ) {
            return Err(self.error);
        }
        for (capability, kind) in [
            (self.endpoint.capability, wire::KIND_ENDPOINT),
            (self.root.capability, wire::KIND_ROOT),
        ] {
            if kind == wire::KIND_ENDPOINT && self.phase == Phase::EndpointRetired {
                continue;
            }
            let mut request = wire::Request::new(wire::RELEASE);
            request.root = self.root.capability;
            request.first = capability;
            let (status, reply) = control(&request);
            if status == -abi::errno::EBUSY {
                // The exact Kernel RELEASE guard retains its known frontier.
                // No unknown effect is replayed; the existing cleanup ledger
                // may revisit this still-owned readiness after its backoff.
                return Err(status);
            }
            if status != 0 || !reply.canonical() || reply.kind != kind {
                return self.fail(if status < 0 { status } else { -abi::errno::EIO });
            }
            if kind == wire::KIND_ENDPOINT {
                // Remember the known successful effect before requesting root
                // release. A Busy root never replays the retired endpoint.
                self.phase = Phase::EndpointRetired;
            }
        }
        self.phase = Phase::Retired;
        Ok(())
    }
}
fn valid_cap(reply: wire::Reply, kind: u32) -> bool {
    reply.canonical()
        && reply.kind == kind
        && reply.capability.res_id >> 28 == u32::from(abi::capability::IOMMU_RESOURCE_TYPE_V2)
        && reply.capability.res_id & 0x0fff_ffff != 0
        && reply.capability.rights == wire::RIGHTS
        && reply.capability.mac != 0
}

static OWNER: spin::Mutex<Option<Owner>> = spin::Mutex::new(None);

fn control(request: &wire::Request) -> (isize, wire::Reply) {
    let mut reply = wire::Reply::empty();
    #[cfg(all(target_arch = "aarch64", target_os = "none"))]
    let status = unsafe {
        kagiroi_rt::sys::raw_syscall3(
            abi::syscall::SYS_EXO_IOMMU_CONTROL_V2,
            request as *const wire::Request as usize,
            &mut reply as *mut wire::Reply as usize,
            0,
        )
    };
    #[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
    let status = {
        let _ = (request, &mut reply);
        -abi::errno::ENOSYS
    };
    (status, reply)
}
pub(super) struct Admission {
    origin: Origin,
}
impl Admission {
    pub(super) fn from_exact_request(
        request: &abi::spawn::SpawnRequestRefV2<'_>,
        seq: u64,
        binding: super::SpawnStdoutSinkBinding,
    ) -> Option<Self> {
        if !super::hello_sink_admission::allows_endpoint_mmio_probe(
            request,
            super::linked_boot_kex(&super::ENDPOINT_MMIO_PROBE_KEX),
        ) || seq == 0
        {
            return None;
        }
        let origin = Origin {
            seq,
            trace: binding.trace_id,
            image: abi::proof::Digest256::from_bytes(
                request.integrity_hash_bytes().try_into().ok()?,
            ),
        };
        if !origin.canonical()
            || !binding.capability.is_structurally_valid_strict()
            || binding.capability.owner_pid != super::spawn_policy::DISPLAYOS_PID
        {
            return None;
        }
        Some(Self { origin })
    }
    pub(super) fn project_before_publish(
        self,
        seq: u64,
        proc: &ioos::proc::ProcCap,
    ) -> Result<(), isize> {
        if self.origin.seq != seq {
            return Err(-abi::errno::EPERM);
        }
        let target = proc
            .bind_exact_mapping_target(proc.pid())
            .map_err(|_| -abi::errno::EPERM)?;
        target.revalidate_exact().map_err(|_| -abi::errno::EPERM)?;
        OWNER.lock().get_or_insert_with(Owner::new).prepare(
            target.pid(),
            *target.root_authority(),
            self.origin,
            control,
            |request| {
                #[cfg(all(target_arch = "aarch64", target_os = "none"))]
                {
                    kagiroi_rt::ask_again::while_closed(|| unsafe {
                        kagiroi_rt::sys::raw_syscall3(
                            abi::syscall::SYS_EXO_ENDPOINT_MMIO_V1,
                            mmio::PROJECT,
                            request as *const mmio::ProjectRequest as usize,
                            0,
                        )
                    })
                }
                #[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
                {
                    let _ = request;
                    -abi::errno::ENOSYS
                }
            },
        )
    }
}
/// The only caller consumes private consumer-endpoint context in the existing
/// control dispatcher. Raw ring labels and the report are never capabilities.
pub(super) fn unproject_from_bound_control(report: &mmio::UnprojectReportV1) -> Result<(), u32> {
    let mut slot = OWNER.lock();
    let owner = slot.as_mut().ok_or(0x4d00_0001u32)?;
    let mut kernel_called = false;
    let result = owner.unproject_report(report, |request| {
        kernel_called = true;
        #[cfg(all(target_arch = "aarch64", target_os = "none"))]
        {
            kagiroi_rt::ask_again::while_closed(|| unsafe {
                kagiroi_rt::sys::raw_syscall3(
                    abi::syscall::SYS_EXO_ENDPOINT_MMIO_V1,
                    mmio::UNPROJECT,
                    request as *const mmio::UnprojectRequest as usize,
                    0,
                )
            })
        }
        #[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
        {
            let _ = request;
            -abi::errno::ENOSYS
        }
    });
    result.map_err(|error| {
        if error == mmio::UNPROJECT_DEFERRED_READERS_ACTIVE {
            0x4d02_0001
        } else if kernel_called {
            0x4d01_0000 | ((-error).min(0xffff) as u32)
        } else {
            0x4d00_0001
        }
    })?;
    // Successful CTL1 response includes the exact parent's known release.
    // The Kernel restores and reads back the original PCI BAR/command state;
    // no later wait/PID disappearance is promoted to that terminal.
    owner
        .after_known_unproject(control)
        .map_err(|error| 0x4d02_0000 | ((-error).min(0xffff) as u32))
}
/// The caller's completion read is readiness, never PTE/TLBI authority.
/// RELEASE itself consumes the Kernel's exact private known-terminal guard.
pub(super) fn try_release_after_completion_candidate(pid: u32) -> Result<(), isize> {
    let mut slot = OWNER.lock();
    match slot.as_mut() {
        Some(owner) => owner.after_terminal(pid, control),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec::Vec;
    const PID: u32 = (1 << abi::proc::PID_INDEX_BITS_V1) | 7;
    fn origin() -> Origin {
        Origin {
            trace: abi::spawn::SPAWN_TRACE_STDOUT_SINK_BINDING_REQUIRED | 9,
            seq: 8,
            image: abi::proof::Digest256::from_bytes([7; 32]),
        }
    }
    fn target() -> CapToken {
        CapToken {
            res_id: abi::capability::ResId::make(abi::proc::ENV_ROOT_RESOURCE_TYPE, PID).0,
            rights: abi::proc::ENV_ROOT_CAPABILITY_RIGHTS_V1,
            mac: 1,
        }
    }
    fn reply(request: &wire::Request) -> wire::Reply {
        let mut result = wire::Reply::empty();
        result.kind = match request.operation {
            wire::ACQUIRE_ROOT => wire::KIND_ROOT,
            wire::RELEASE if request.first.res_id == 0xf0000001 => wire::KIND_ROOT,
            _ => wire::KIND_ENDPOINT,
        };
        result.capability = CapToken {
            res_id: if result.kind == wire::KIND_ROOT {
                0xf0000001
            } else {
                0xf0000002
            },
            rights: wire::RIGHTS,
            mac: 1,
        };
        result.endpoint_count = 1;
        result.vendor_id = 0x1af4;
        result.device_id = 0x1052;
        result
    }
    #[test]
    fn grant_is_status_only_and_parent_release_follows_target_terminal_once() {
        let mut owner = Owner::new();
        let mut calls = Vec::new();
        owner
            .prepare(
                PID,
                target(),
                origin(),
                |request| {
                    calls.push(request.operation);
                    (0, reply(request))
                },
                |request| {
                    assert!(request.canonical());
                    assert_eq!(request.target_root, target());
                    assert_eq!(request.permissions, 1);
                    assert_eq!(request.byte_len, 4096);
                    0
                },
            )
            .unwrap();
        assert_eq!(
            calls,
            [
                wire::ACQUIRE_ROOT,
                wire::QUERY_ENDPOINT,
                wire::OPEN_ENDPOINT
            ]
        );
        owner
            .after_terminal(PID + 1, |_| panic!("wrong target"))
            .unwrap();
        owner
            .after_terminal(PID, |request| {
                calls.push(request.operation);
                (0, reply(request))
            })
            .unwrap();
        assert_eq!(&calls[3..], [wire::RELEASE, wire::RELEASE]);
        owner
            .after_terminal(PID, |_| panic!("terminal replay"))
            .unwrap();
        assert_eq!(
            owner.prepare(PID, target(), origin(), |_| panic!("second probe"), |_| 0),
            Err(-abi::errno::EBUSY)
        );
    }
    #[test]
    fn unknown_project_or_release_is_retained_without_effect_retry() {
        for fail_project in [true, false] {
            let mut owner = Owner::new();
            let result = owner.prepare(
                PID,
                target(),
                origin(),
                |r| (0, reply(r)),
                |_| if fail_project { -5 } else { 0 },
            );
            if fail_project {
                assert_eq!(result, Err(-5));
            } else {
                owner
                    .after_terminal(PID, |_| (-5, wire::Reply::empty()))
                    .unwrap_err();
            }
            assert_eq!(owner.phase, Phase::Quarantined);
            assert_eq!(
                owner.after_terminal(PID, |_| panic!("unknown replay")),
                Err(-5)
            );
            assert_eq!({ owner.root.capability.res_id }, 0xf0000001);
            assert_eq!({ owner.endpoint.capability.res_id }, 0xf0000002);
        }
    }
    #[test]
    fn kernel_busy_retains_exact_parent_until_known_terminal_release() {
        let mut owner = Owner::new();
        owner
            .prepare(PID, target(), origin(), |r| (0, reply(r)), |_| 0)
            .unwrap();
        let mut calls = 0;
        assert_eq!(
            owner.after_terminal(PID, |_| {
                calls += 1;
                (-abi::errno::EBUSY, wire::Reply::empty())
            }),
            Err(-abi::errno::EBUSY)
        );
        assert_eq!(calls, 1);
        assert_eq!(owner.phase, Phase::Projected);
        assert_eq!({ owner.endpoint.capability.res_id }, 0xf0000002);
        owner
            .after_terminal(PID, |r| {
                calls += 1;
                (0, reply(r))
            })
            .unwrap();
        assert_eq!(calls, 3);
        assert_eq!(owner.phase, Phase::Retired);
        owner
            .after_terminal(PID, |_| panic!("terminal release replay"))
            .unwrap();
    }
    #[test]
    fn root_busy_and_unknown_never_replay_a_known_endpoint_release() {
        for root_result in [-abi::errno::EBUSY, -abi::errno::EIO] {
            let mut owner = Owner::new();
            owner
                .prepare(PID, target(), origin(), |r| (0, reply(r)), |_| 0)
                .unwrap();
            let mut released = Vec::new();
            assert_eq!(
                owner.after_terminal(PID, |r| {
                    released.push(r.first.res_id);
                    if r.first.res_id == 0xf0000001 {
                        (root_result, wire::Reply::empty())
                    } else {
                        (0, reply(r))
                    }
                }),
                Err(root_result)
            );
            assert_eq!(released, [0xf0000002, 0xf0000001]);
            if root_result == -abi::errno::EBUSY {
                assert_eq!(owner.phase, Phase::EndpointRetired);
                owner
                    .after_terminal(PID, |r| {
                        assert_eq!({ r.first.res_id }, 0xf0000001);
                        released.push(r.first.res_id);
                        (0, reply(r))
                    })
                    .unwrap();
                assert_eq!(released, [0xf0000002, 0xf0000001, 0xf0000001]);
                assert_eq!(owner.phase, Phase::Retired);
            } else {
                assert_eq!(owner.phase, Phase::Quarantined);
                assert_eq!(
                    owner.after_terminal(PID, |_| panic!("unknown root replay")),
                    Err(root_result)
                );
            }
        }
    }
    #[test]
    fn stale_target_and_malformed_root_stop_before_projection() {
        let mut owner = Owner::new();
        let mut wrong = target();
        wrong.res_id += 1;
        assert!(
            owner
                .prepare(PID, wrong, origin(), |_| panic!("forged target"), |_| 0)
                .is_err()
        );
        assert_eq!(owner.phase, Phase::Fresh);
        let mut calls = 0;
        assert!(
            owner
                .prepare(
                    PID,
                    target(),
                    origin(),
                    |_| {
                        calls += 1;
                        (0, wire::Reply::empty())
                    },
                    |_| panic!("bad root")
                )
                .is_err()
        );
        assert_eq!(calls, 1);
        assert_eq!(owner.phase, Phase::Quarantined);
    }
    fn report() -> mmio::UnprojectReportV1 {
        mmio::UnprojectReportV1 {
            abi_version: abi::spawn::SPAWN_CONTROL_REQUEST_ABI_V1,
            operation: abi::spawn::SPAWN_CTRL_OP_ENDPOINT_MMIO_UNPROJECT,
            spawn_trace_id: origin().trace,
            spawn_req_seq: origin().seq,
            image_digest: origin().image,
            read: mmio::CpuReadObservationV1 {
                magic: mmio::CpuReadObservationV1::MAGIC,
                version: 1,
                size: 88,
                pid: PID,
                descriptor: mmio::Descriptor {
                    version: 1,
                    size: 64,
                    flags: 3,
                    generation: 2,
                    endpoint_resource: 0xf0000002,
                    endpoint: 24,
                    virtual_start: 0x0000_0003_3400_0000,
                    byte_len: 4096,
                    permissions: 1,
                    page_count: 1,
                    endpoint_incarnation: 3,
                    address_space_incarnation: 4,
                },
                ..Default::default()
            },
        }
    }
    #[test]
    fn report_selectors_require_the_held_exact_origin_before_effect() {
        for case in 0..6 {
            let mut owner = Owner::new();
            owner
                .prepare(PID, target(), origin(), |r| (0, reply(r)), |_| 0)
                .unwrap();
            let mut bad = report();
            match case {
                0 => bad.read.pid += 1,
                1 => bad.spawn_req_seq += 1,
                2 => bad.spawn_trace_id += 1,
                3 => bad.image_digest = abi::proof::Digest256::from_bytes([8; 32]),
                4 => bad.read.descriptor.endpoint_resource += 1,
                _ => bad.read.descriptor.virtual_start += 4096,
            }
            assert_eq!(
                owner.unproject_report(&bad, |_| panic!("wrong origin effect")),
                Err(-abi::errno::EPERM)
            );
            assert_eq!(owner.phase, Phase::Projected);
        }
    }
    #[test]
    fn exact_unproject_is_status_only_once_and_unknown_is_not_replayed() {
        for status in [
            0,
            mmio::UNPROJECT_DEFERRED_READERS_ACTIVE,
            -abi::errno::EIO,
            -abi::errno::EBUSY,
            1,
        ] {
            let mut owner = Owner::new();
            owner
                .prepare(PID, target(), origin(), |r| (0, reply(r)), |_| 0)
                .unwrap();
            let result = owner.unproject_report(&report(), |r| {
                assert!(r.canonical());
                assert_eq!(r.target_root, target());
                assert_eq!(r.generation, 2);
                status
            });
            if status == 0 {
                assert_eq!(result, Ok(()));
                assert_eq!(owner.phase, Phase::Unprojected);
                assert!(
                    owner
                        .unproject_report(&report(), |_| panic!("unproject replay"))
                        .is_err()
                );
            } else if status == mmio::UNPROJECT_DEFERRED_READERS_ACTIVE {
                assert_eq!(result, Err(status));
                assert_eq!(owner.phase, Phase::Projected);
            } else {
                assert_eq!(owner.phase, Phase::Quarantined);
                assert!(
                    owner
                        .unproject_report(&report(), |_| panic!("unknown replay"))
                        .is_err()
                );
            }
        }
    }

    #[test]
    fn unproject_success_retires_parent_before_reply_without_receiver_exit() {
        for status in [0, -abi::errno::EBUSY, -abi::errno::EIO] {
            let mut owner = Owner::new();
            owner
                .prepare(PID, target(), origin(), |r| (0, reply(r)), |_| 0)
                .unwrap();
            assert_eq!(
                owner.after_known_unproject(|_| panic!("live projection release")),
                Err(-abi::errno::EBUSY)
            );
            owner.unproject_report(&report(), |_| 0).unwrap();
            let mut kinds = Vec::new();
            let result = owner.after_known_unproject(|r| {
                assert_eq!(r.operation, wire::RELEASE);
                kinds.push(reply(r).kind);
                (status, reply(r))
            });
            match status {
                0 => {
                    assert_eq!(result, Ok(()));
                    assert_eq!(kinds, [wire::KIND_ENDPOINT, wire::KIND_ROOT]);
                    assert_eq!(owner.phase, Phase::Retired);
                    assert_eq!(
                        owner.after_terminal(PID, |_| panic!("retired effect replay")),
                        Ok(())
                    );
                }
                s if s == -abi::errno::EBUSY => {
                    assert_eq!(result, Err(status));
                    assert_eq!(kinds, [wire::KIND_ENDPOINT]);
                    assert_eq!(owner.phase, Phase::Unprojected);
                }
                _ => {
                    assert_eq!(result, Err(status));
                    assert_eq!(owner.phase, Phase::Quarantined);
                    assert_eq!(
                        owner.after_terminal(PID, |_| panic!("unknown effect replay")),
                        Err(status)
                    );
                }
            }
        }
    }
}
