//! Resume only known no-effect Busy frontiers; unknown effects stay retained.
use super::*;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct State {
    cursor: u8,
    in_flight: bool,
    last_status: Option<isize>,
    guard: Option<CapToken>,
}
trait Backend {
    fn retired(&mut self, data: libos_common::virtio::gpu_probe::ExecutionDataV3);
    fn release_mapping(&mut self, job: &RetirementJob) -> Result<(), isize>;
    fn stage(&mut self, job: &RetirementJob) -> Result<(), isize>;
    fn config(&mut self, job: &RetirementJob) -> Result<(), isize>;
    fn ram(&mut self, job: &RetirementJob) -> Result<(), isize>;
    fn revoke_guard(&mut self, cap: CapToken) -> isize;
    fn control(&mut self, request: &wire::Request) -> (isize, wire::Reply);
}
fn run_with(cell: &Cell, pid: u32, io: &mut impl Backend) -> Result<(), isize> {
    let Some(owner) = cell.lock().as_ref().cloned() else {
        return Ok(());
    };
    let job = {
        let mut held = owner.lock();
        if held.pid != pid || held.phase == Phase::Retired {
            return Ok(());
        }
        if !matches!(held.phase, Phase::Configured | Phase::Retiring) {
            return Err(-abi::errno::EBUSY);
        }
        // No probe attempt and an actual known CLOSED are distinct frontiers.
        // A present-but-incomplete reservation is never inferred closed.
        let guard = match held.probe.as_ref() {
            None => None,
            Some(probe) => Some(probe::closed_guard(probe).ok_or(-abi::errno::EBUSY)?),
        };
        let data = held.data.ok_or(-abi::errno::EPERM)?;
        if held
            .retirement
            .as_ref()
            .is_some_and(|state| state.in_flight)
        {
            return Err(-abi::errno::EBUSY);
        }
        if held.retirement.is_none() {
            held.retirement = Some(State {
                cursor: 0,
                in_flight: false,
                last_status: None,
                guard,
            });
        }
        held.phase = Phase::Retiring;
        RetirementJob {
            data,
            root: held.root,
            binding: held.binding,
            probe_closed: guard.is_some(),
        }
    };
    loop {
        let (cursor, guard, endpoint, domain, binding, root) = {
            let mut held = owner.lock();
            let (cursor, guard) = {
                let state = held.retirement.as_mut().unwrap();
                if state.in_flight {
                    return Err(-abi::errno::EBUSY);
                }
                state.in_flight = true;
                (state.cursor, state.guard)
            };
            (
                cursor,
                guard,
                held.endpoint,
                held.domain,
                held.binding,
                held.root,
            )
        };
        let result = match cursor {
            0 => io.release_mapping(&job),
            1 => io.stage(&job),
            2 => io.config(&job),
            3 => io.ram(&job),
            4 => match guard {
                Some(guard) => {
                    let status = io.revoke_guard(guard);
                    if status == 0 { Ok(()) } else { Err(status) }
                }
                None => Ok(()),
            },
            5..=9 => {
                let (operation, capability, kind) = match cursor {
                    5 => (wire::DETACH, binding.capability, wire::KIND_BINDING),
                    6 => (wire::RELEASE, binding.capability, wire::KIND_BINDING),
                    7 => (wire::RELEASE, domain.capability, wire::KIND_DOMAIN),
                    8 => (wire::RELEASE, endpoint.capability, wire::KIND_ENDPOINT),
                    _ => (wire::RELEASE, root.capability, wire::KIND_ROOT),
                };
                let mut request = wire::Request::new(operation);
                request.root = root.capability;
                request.first = capability;
                let (status, reply) = io.control(&request);
                if status != 0 {
                    Err(status)
                } else if !reply.canonical()
                    || reply.kind != kind
                    || cursor == 5
                        && (reply.endpoint != binding.endpoint
                            || reply.hardware_domain != binding.hardware_domain
                            || reply.binding_generation != binding.binding_generation)
                {
                    Err(-abi::errno::EIO)
                } else {
                    Ok(())
                }
            }
            _ => {
                return Err(retain(&owner, -abi::errno::EIO));
            }
        };
        let mut held = owner.lock();
        let state = held.retirement.as_mut().unwrap();
        state.last_status = Some(result.as_ref().err().copied().unwrap_or(0));
        match result {
            Ok(()) => {
                state.cursor += 1;
                state.in_flight = false;
                if state.cursor == 10 {
                    held.phase = Phase::Retired;
                    drop(held);
                    io.retired(job.data);
                    return Ok(());
                }
            }
            Err(status) => {
                // DETACH may have reached hardware; never replay it on a scalar Busy.
                if status == -abi::errno::EBUSY && cursor != 5 {
                    state.in_flight = false;
                    return Err(status);
                }
                held.phase = Phase::Retained;
                held.error = if status < 0 { status } else { -abi::errno::EIO };
                return Err(held.error);
            }
        }
    }
}
struct Native;
impl Backend for Native {
    fn retired(&mut self, data: libos_common::virtio::gpu_probe::ExecutionDataV3) {
        super::super::gpu_progress::queue_parent_retired(data);
    }
    fn release_mapping(&mut self, job: &RetirementJob) -> Result<(), isize> {
        super::super::gpu_ram::retire_mapping(job)
    }
    fn stage(&mut self, job: &RetirementJob) -> Result<(), isize> {
        super::super::gpu_stage::retire(job)
    }
    fn config(&mut self, job: &RetirementJob) -> Result<(), isize> {
        super::super::gpu_config::retire(job)
    }
    fn ram(&mut self, job: &RetirementJob) -> Result<(), isize> {
        super::super::gpu_ram::retire_pages(job)
    }
    fn revoke_guard(&mut self, cap: CapToken) -> isize {
        if let Err(error) = super::super::gpu_guard::remove_if_present(cap) {
            return error;
        }
        native3(
            abi::syscall::SYS_EXO_REVOKE,
            &cap as *const _ as usize,
            0,
            0,
        )
    }
    fn control(&mut self, request: &wire::Request) -> (isize, wire::Reply) {
        super::control(request)
    }
}
pub(super) fn after_completion_candidate(pid: u32) -> Result<(), isize> {
    run_with(&OWNER, pid, &mut Native)
}

#[cfg(test)]
mod tests {
    use super::*;
    use libos_common::virtio::gpu_probe::{ExecutionDataV3, control::ReadyV1};
    const PID: u32 = 0x1701;
    fn fixture(probe_state: u8) -> Cell {
        let cap = |id: u32| CapToken {
            res_id: 0xf0000000 | id,
            rights: wire::RIGHTS,
            mac: id as u64 + 1,
        };
        let reply = |kind: u32, id: u32| {
            let mut r = wire::Reply::empty();
            r.kind = kind;
            r.capability = cap(id);
            r.endpoint = 24;
            r.hardware_domain = 3;
            r.binding_generation = 4;
            r
        };
        let data = ExecutionDataV3 {
            mode: abi::gpu_arm::Mode::CpuClose,
            pid: PID,
            endpoint: 24,
            endpoint_resource: cap(2).res_id,
            endpoint_incarnation: 2,
            mmio_len: 16384,
            ram_iova: 0x40000000,
            ram_pages: 1024,
            common: 0,
            notify: 4096,
            notify_len: 4096,
            notify_multiplier: 4,
            isr: 8192,
            device: 12288,
            device_len: 16,
            spawn_trace: abi::spawn::SPAWN_TRACE_STDOUT_SINK_BINDING_REQUIRED | 1,
            spawn_seq: 2,
            image_digest: [3; 32],
            ram_mapping_generation: 9,
        };
        let ready = ReadyV1 {
            pid: PID,
            endpoint: 24,
            endpoint_resource: data.endpoint_resource,
            projection_generation: 7,
            endpoint_incarnation: 2,
            address_space_incarnation: 3,
            offered: 3 << 32,
            config_generation: 0,
            ram_mapping_generation: 9,
            notify_offsets: [0, 4],
            queue_iovas: [data.ram_iova, data.ram_iova + 8192],
        };
        let probe = if probe_state == 0 {
            None
        } else {
            Some(probe::state_for_retirement_test(
                ready,
                CapToken {
                    res_id: 0x20000,
                    rights: abi::syscall::UnmappedRamModeV1::Shared.rights(),
                    mac: 1,
                },
                probe_state == 1,
            ))
        };
        Cell::new(Some(Arc::new(Mutex::new(Owner {
            phase: Phase::Configured,
            mode: abi::gpu_arm::Mode::CpuClose,
            pid: PID,
            target: CapToken::default(),
            root: reply(wire::KIND_ROOT, 1),
            endpoint: reply(wire::KIND_ENDPOINT, 2),
            domain: reply(wire::KIND_DOMAIN, 3),
            binding: reply(wire::KIND_BINDING, 4),
            windows: None,
            ram: None,
            error: 0,
            data: Some(data),
            probe,
            retirement: None,
        }))))
    }
    struct Model<'a> {
        cell: &'a Cell,
        calls: alloc::vec::Vec<u8>,
        fail: Option<(u8, isize)>,
        closed: bool,
    }
    impl Model<'_> {
        fn step(&mut self, step: u8) -> Result<(), isize> {
            let held = self.cell.try_lock().unwrap();
            assert!(held.as_ref().unwrap().try_lock().is_some());
            drop(held);
            self.calls.push(step);
            if let Some((at, status)) = self.fail {
                if at == step {
                    self.fail = None;
                    return Err(status);
                }
            }
            Ok(())
        }
    }
    impl Backend for Model<'_> {
        fn retired(&mut self, data: libos_common::virtio::gpu_probe::ExecutionDataV3) {
            assert_eq!(data.pid, PID);
            let held = self.cell.try_lock().unwrap();
            let owner = held.as_ref().unwrap().try_lock().unwrap();
            assert_eq!(owner.phase, Phase::Retired);
            assert_eq!(owner.retirement.as_ref().unwrap().cursor, 10);
            assert_eq!(owner.retirement.as_ref().unwrap().last_status, Some(0));
            self.calls.push(10);
        }
        fn release_mapping(&mut self, job: &RetirementJob) -> Result<(), isize> {
            assert_eq!(job.probe_closed(), self.closed);
            self.step(0)
        }
        fn stage(&mut self, _: &RetirementJob) -> Result<(), isize> {
            self.step(1)
        }
        fn config(&mut self, _: &RetirementJob) -> Result<(), isize> {
            self.step(2)
        }
        fn ram(&mut self, _: &RetirementJob) -> Result<(), isize> {
            self.step(3)
        }
        fn revoke_guard(&mut self, cap: CapToken) -> isize {
            let id = cap.res_id;
            assert_eq!(id, 0x20000);
            self.step(4).err().unwrap_or(0)
        }
        fn control(&mut self, r: &wire::Request) -> (isize, wire::Reply) {
            assert!(r.canonical());
            let id = r.first.res_id & 0x0fff_ffff;
            let (step, kind) = match (r.operation, id) {
                (wire::DETACH, 4) => (5, wire::KIND_BINDING),
                (wire::RELEASE, 4) => (6, wire::KIND_BINDING),
                (wire::RELEASE, 3) => (7, wire::KIND_DOMAIN),
                (wire::RELEASE, 2) => (8, wire::KIND_ENDPOINT),
                (wire::RELEASE, 1) => (9, wire::KIND_ROOT),
                _ => panic!("wrong release order"),
            };
            let mut reply = wire::Reply::empty();
            reply.kind = kind;
            reply.endpoint = 24;
            reply.hardware_domain = 3;
            reply.binding_generation = 4;
            (self.step(step).err().unwrap_or(0), reply)
        }
    }
    #[test]
    fn all_parent_resources_retire_once_in_order_after_known_close_or_never_started_probe() {
        for closed in [false, true] {
            let cell = fixture(u8::from(closed));
            let mut io = Model {
                cell: &cell,
                calls: alloc::vec::Vec::new(),
                fail: None,
                closed,
            };
            run_with(&cell, PID, &mut io).unwrap();
            let expected: alloc::vec::Vec<u8> =
                (0..=10).filter(|step| closed || *step != 4).collect();
            assert_eq!(io.calls, expected);
            let before = io.calls.len();
            run_with(&cell, PID, &mut io).unwrap();
            assert_eq!(io.calls.len(), before);
            assert_eq!(cell.lock().as_ref().unwrap().lock().phase, Phase::Retired);
        }
    }
    #[test]
    fn busy_only_revisits_its_frontier_unknown_and_detach_busy_never_replay() {
        for step in 0..10 {
            let cell = fixture(1);
            let mut io = Model {
                cell: &cell,
                calls: alloc::vec::Vec::new(),
                fail: Some((step, -abi::errno::EBUSY)),
                closed: true,
            };
            assert!(run_with(&cell, PID, &mut io).is_err());
            let first = io.calls.clone();
            if step == 5 {
                assert!(run_with(&cell, PID, &mut io).is_err());
                assert_eq!(io.calls, first);
            } else {
                run_with(&cell, PID, &mut io).unwrap();
                assert_eq!(io.calls.iter().filter(|v| **v == step).count(), 2);
                for earlier in 0..step {
                    assert_eq!(io.calls.iter().filter(|v| **v == earlier).count(), 1);
                }
            }
            let cell = fixture(1);
            let mut io = Model {
                cell: &cell,
                calls: alloc::vec::Vec::new(),
                fail: Some((step, -abi::errno::EIO)),
                closed: true,
            };
            assert!(run_with(&cell, PID, &mut io).is_err());
            let before = io.calls.len();
            assert!(run_with(&cell, PID, &mut io).is_err());
            assert_eq!(before, io.calls.len());
        }
    }
    #[test]
    fn wrong_pid_and_incomplete_probe_do_not_start_retirement() {
        for state in [0, 1, 2] {
            let cell = fixture(state);
            let mut io = Model {
                cell: &cell,
                calls: alloc::vec::Vec::new(),
                fail: None,
                closed: state == 1,
            };
            assert!(run_with(&cell, PID + 1, &mut io).is_ok());
            assert!(io.calls.is_empty());
            if state == 2 {
                assert!(run_with(&cell, PID, &mut io).is_err());
                assert!(io.calls.is_empty());
            }
        }
    }
}
