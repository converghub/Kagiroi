//! Exact receiver MMIO leases and one-outstanding command port. Queue RAM stays
//! in its original owner and the parent takes no direct device access. No
//! effect is replayed: only a Kernel call refused before any effect is asked
//! again (`endpoint_receiver_refusal`).
use super::{
    ENDPOINT_CONTROLLER, endpoint_controller::PENDING, endpoint_mmio_view::View,
    endpoint_queue as q,
};
use abi::endpoint_mmio as m;
use alloc::{sync::Arc, vec::Vec};
use libos_common::input_bootstrap_export as w;
use spin::Mutex;
#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Idle,
    Opening,
    Active,
    Closing,
    Failed,
}
#[derive(Clone, Copy)]
struct Lease {
    slot: usize,
    project: m::ProjectRequest,
    request: w::ReceiverReadRequest,
    view: View,
    unprojected: bool,
}
struct Rpc {
    seq: u64,
    payload: [u8; w::RECEIVER_IO_BYTES],
    reply: Option<[u8; w::RECEIVER_IO_BYTES]>,
}
enum KernelRequest {
    Project(m::ProjectRequest),
    Unproject(m::UnprojectRequest),
}
struct KernelCall {
    request: KernelRequest,
    status: Option<isize>,
}
struct State {
    phase: Phase,
    opening: Option<(usize, m::ProjectRequest, w::ReceiverReadRequest)>,
    discovery: usize,
    active: Option<Lease>,
    /// Inputs 0 and 1, the GPU at 2 and the block device at 3.
    views: [Option<View>; super::endpoint_class::FULL_COHORT],
    rpc: Vec<Rpc>,
    pending: Option<usize>,
    kernel: Vec<KernelCall>,
    lease_count: u32,
    terminal_count: u32,
    last_value: u32,
    last_removed_status: Option<i64>,
    last_descriptor: Option<m::Descriptor>,
    last_status: Option<isize>,
    step: u32,
}
pub(super) struct Owner {
    proc: Arc<ioos::proc::ProcCap>,
    generation: u64,
    identity: abi::proof::Digest256,
    started: u64,
    budget: u64,
    state: Mutex<State>,
}
#[derive(Clone, Copy)]
pub(super) struct Snapshot {
    pub commands: u32,
    pub replies: u32,
    pub leases: u32,
    pub terminals: u32,
    pub value: u32,
    pub removed_status: Option<i64>,
    pub descriptor: Option<m::Descriptor>,
    pub status: Option<isize>,
    pub step: u32,
    pub resolved: bool,
}
fn counter() -> u64 {
    let n: u64;
    unsafe {
        core::arch::asm!("mrs {n}, cntvct_el0",n=out(reg)n,options(nomem,nostack,preserves_flags));
    }
    n
}
impl Owner {
    pub(super) fn check_deadline(&self) -> Result<(), isize> {
        if counter().wrapping_sub(self.started) >= self.budget {
            Err(self.fail(3, Some(-abi::errno::ETIMEDOUT)))
        } else {
            Ok(())
        }
    }
    pub(super) fn receiver(&self) -> Result<super::endpoint_device::Receiver, isize> {
        super::endpoint_device::Receiver::from_proc(self.proc.clone())
            .map_err(|_| -abi::errno::EPERM)
    }
    pub(super) fn new(
        proc: Arc<ioos::proc::ProcCap>,
        generation: u64,
        identity: abi::proof::Digest256,
    ) -> Result<Self, isize> {
        if proc.pid() != w::TARGET_PID || generation == 0 || identity.is_zero() {
            return Err(-abi::errno::EINVAL);
        }
        let hz: u64;
        unsafe {
            core::arch::asm!("mrs {hz}, cntfrq_el0",hz=out(reg)hz,options(nomem,nostack,preserves_flags));
        }
        if hz == 0 {
            return Err(-abi::errno::EIO);
        }
        let mut rpc = Vec::new();
        rpc.try_reserve_exact(w::RECEIVER_MAX_COMMANDS as usize)
            .map_err(|_| -abi::errno::ENOMEM)?;
        let mut kernel = Vec::new();
        kernel
            .try_reserve_exact(32)
            .map_err(|_| -abi::errno::ENOMEM)?;
        Ok(Self {
            proc,
            generation,
            identity,
            started: counter(),
            budget: hz.checked_mul(90).ok_or(-abi::errno::EINVAL)?,
            state: Mutex::new(State {
                phase: Phase::Idle,
                opening: None,
                discovery: 0,
                active: None,
                views: [None; super::endpoint_class::FULL_COHORT],
                rpc,
                pending: None,
                kernel,
                lease_count: 0,
                terminal_count: 0,
                last_value: 0,
                last_removed_status: None,
                last_descriptor: None,
                last_status: None,
                step: 0,
            }),
        })
    }
    /// A Kernel call that was refused before any effect: its journal entry
    /// (the last one) is withdrawn and the caller's step stays pending. Past
    /// the owner's budget the refusal becomes this step's failure.
    fn refused_before_effect(&self, call: usize, resume: Phase, step: u32, status: isize) -> isize {
        if super::endpoint_receiver_refusal::refusal_expired(
            counter().wrapping_sub(self.started),
            self.budget,
        ) {
            self.state.lock().kernel[call].status = Some(status);
            return self.fail(step, Some(status));
        }
        let mut s = self.state.lock();
        if s.kernel.len() != call + 1 || s.phase == Phase::Failed {
            drop(s);
            return self.fail(step, None);
        }
        s.kernel.pop();
        s.phase = resume;
        PENDING
    }
    fn fail(&self, step: u32, status: Option<isize>) -> isize {
        let mut s = self.state.lock();
        s.phase = Phase::Failed;
        s.step = step;
        s.last_status = status;
        status.filter(|v| *v < 0).unwrap_or(-abi::errno::EIO)
    }
    pub(super) fn snapshot(&self) -> Snapshot {
        let s = self.state.lock();
        let descriptor = s.last_descriptor;
        let retained = s.kernel.iter().all(|k| {
            k.status.is_some()
                && match k.request {
                    KernelRequest::Project(p) => p.canonical(),
                    KernelRequest::Unproject(p) => p.canonical(),
                }
        });
        let resolved = retained
            && s.phase == Phase::Idle
            && s.pending.is_none()
            && s.active.is_none()
            && s.lease_count == s.terminal_count;
        Snapshot {
            commands: s.rpc.len() as u32,
            replies: s.rpc.iter().filter(|r| r.reply.is_some()).count() as u32,
            leases: s.lease_count,
            terminals: s.terminal_count,
            value: s.last_value,
            // Earlier terminal leases remain in their journals/counts. Their
            // EPERM cannot describe a still-live or unknown current lease.
            removed_status: s.last_removed_status.filter(|_| resolved),
            descriptor,
            status: s.last_status,
            step: s.step,
            resolved,
        }
    }
    fn valid_receiver(&self) -> bool {
        self.proc
            .bind_exact_mapping_target(self.proc.pid())
            .is_ok_and(|p| p.revalidate_exact().is_ok())
    }
    fn rpc(&self, payload: [u8; w::RECEIVER_IO_BYTES]) -> Result<w::ReceiverReadReply, isize> {
        let (index, seq, post) = {
            let mut s = self.state.lock();
            if s.phase == Phase::Failed {
                return Err(-abi::errno::EIO);
            }
            if let Some(i) = s.pending {
                if s.rpc[i].payload != payload {
                    drop(s);
                    return Err(self.fail(8, None));
                }
                (i, s.rpc[i].seq, false)
            } else {
                if s.rpc.len() as u64 >= w::RECEIVER_MAX_COMMANDS {
                    return Err(-abi::errno::EBUSY);
                }
                let i = s.rpc.len();
                let seq = i as u64 + 1;
                s.rpc.push(Rpc {
                    seq,
                    payload,
                    reply: None,
                });
                s.pending = Some(i);
                (i, seq, true)
            }
        };
        if post
            && !unsafe {
                w::publish_receiver_sequence(
                    w::RECEIVER_IO_BASE,
                    w::RECEIVER_IO_BASE + 4096,
                    seq,
                    &payload,
                    false,
                )
            }
        {
            return Err(self.fail(2, None));
        }
        if counter().wrapping_sub(self.started) >= self.budget {
            return Err(self.fail(3, Some(-abi::errno::ETIMEDOUT)));
        }
        let raw = match unsafe { w::read_receiver_sequence(w::RECEIVER_IO_BASE + 4096, seq) } {
            Ok(Some(raw)) => raw,
            Ok(None) => return Err(PENDING),
            Err(()) => return Err(self.fail(4, None)),
        };
        {
            let mut s = self.state.lock();
            s.rpc[index].reply = Some(raw);
        }
        let reply = w::ReceiverReadReply::decode(&raw).ok_or_else(|| self.fail(6, None))?;
        if reply.request_digest != w::receiver_command_digest(seq, &payload) {
            return Err(self.fail(7, None));
        }
        let mut s = self.state.lock();
        if s.pending != Some(index) || s.rpc[index].seq != seq || s.rpc[index].payload != payload {
            drop(s);
            return Err(self.fail(8, None));
        }
        s.pending = None;
        s.last_status = Some(reply.status as isize);
        Ok(reply)
    }
    pub(super) fn ensure(&self, slot: usize) -> Result<View, isize> {
        if slot >= super::endpoint_class::FULL_COHORT {
            return Err(self.fail(10, None));
        }
        {
            let s = self.state.lock();
            if s.phase == Phase::Failed {
                return Err(-abi::errno::EIO);
            }
            if let Some(l) = s.active {
                if l.slot == slot && s.phase == Phase::Active && !l.unprojected {
                    return Ok(l.view);
                }
            }
        }
        if self.state.lock().phase != Phase::Opening {
            self.close()?;
            {
                let mut s = self.state.lock();
                if s.phase != Phase::Idle {
                    return Err(-abi::errno::EBUSY);
                }
                s.phase = Phase::Opening;
                s.step = 11;
            }
            let target = self
                .proc
                .bind_exact_mapping_target(self.proc.pid())
                .map_err(|_| self.fail(11, None))?;
            target.revalidate_exact().map_err(|_| self.fail(11, None))?;
            let (project, descriptor, offset) = ENDPOINT_CONTROLLER
                .receiver_projection_operands(slot, target.pid(), *target.root_authority())
                .map_err(|_| self.fail(12, None))?;
            let k = {
                let mut s = self.state.lock();
                let i = s.kernel.len();
                if i == 32 {
                    drop(s);
                    return Err(self.fail(13, None));
                }
                s.kernel.push(KernelCall {
                    request: KernelRequest::Project(project),
                    status: None,
                });
                i
            };
            if !self.valid_receiver() {
                return Err(self.fail(14, None));
            }
            let status = unsafe {
                kagiroi_rt::sys::raw_syscall3(
                    abi::syscall::SYS_EXO_ENDPOINT_MMIO_V1,
                    m::PROJECT,
                    &project as *const _ as usize,
                    0,
                )
            };
            if super::endpoint_receiver_refusal::project_refused_before_effect(status) {
                // The Kernel's writer admission is nonwaiting and met the
                // running receiver's own access: it refused before any effect.
                // Nothing was projected, so the call leaves the journal and the
                // same projection is asked again on a later service turn,
                // within this owner's budget.
                return Err(self.refused_before_effect(k, Phase::Idle, 15, status));
            }
            self.state.lock().kernel[k].status = Some(status);
            if status != 0 {
                return Err(self.fail(15, Some(status)));
            }
            let request = w::ReceiverReadRequest {
                export_generation: self.generation,
                export_identity: self.identity,
                pid: self.proc.pid(),
                offset,
                descriptor,
            };
            self.state.lock().opening = Some((slot, project, request));
        }
        let (opening_slot, project, request) = self.state.lock().opening.ok_or(-abi::errno::EIO)?;
        if opening_slot != slot {
            return Err(self.fail(18, None));
        }
        let reply = self.rpc(request.encode())?;
        if reply.status != 0 || !reply.performed || !request.matches_observed(reply.descriptor) {
            return Err(self.fail(16, Some(reply.status as isize)));
        }
        let view = ENDPOINT_CONTROLLER
            .receiver_view(slot, reply.descriptor)
            .map_err(|_| self.fail(17, None))?;
        let mut s = self.state.lock();
        if s.views.iter().flatten().any(|v| {
            v.descriptor.address_space_incarnation != view.descriptor.address_space_incarnation
        }) {
            drop(s);
            return Err(self.fail(18, None));
        }
        s.active = Some(Lease {
            slot,
            project,
            request,
            view,
            unprojected: false,
        });
        s.phase = Phase::Active;
        s.opening = None;
        s.lease_count += 1;
        s.last_value = reply.value;
        s.last_descriptor = Some(view.descriptor);
        if s.views[slot].is_none() {
            s.views[slot] = Some(view);
        }
        Ok(view)
    }
    pub(super) fn close(&self) -> Result<(), isize> {
        let lease = {
            let mut s = self.state.lock();
            if s.phase == Phase::Idle && s.active.is_none() {
                return Ok(());
            }
            if !matches!(s.phase, Phase::Active | Phase::Closing) {
                return Err(-abi::errno::EIO);
            }
            s.phase = Phase::Closing;
            s.active.ok_or(-abi::errno::EIO)?
        };
        if !lease.unprojected {
            if !self.valid_receiver() {
                return Err(self.fail(20, None));
            }
            let request = m::UnprojectRequest {
                version: m::VERSION,
                size: 64,
                flags: 0,
                iommu_root: lease.project.iommu_root,
                endpoint: lease.project.endpoint,
                target_root: lease.project.target_root,
                generation: lease.view.descriptor.generation,
            };
            let k = {
                let mut s = self.state.lock();
                let i = s.kernel.len();
                if i == 32 {
                    drop(s);
                    return Err(self.fail(21, None));
                }
                s.kernel.push(KernelCall {
                    request: KernelRequest::Unproject(request),
                    status: None,
                });
                i
            };
            let status = unsafe {
                kagiroi_rt::sys::raw_syscall3(
                    abi::syscall::SYS_EXO_ENDPOINT_MMIO_V1,
                    m::UNPROJECT,
                    &request as *const _ as usize,
                    0,
                )
            };
            if super::endpoint_receiver_refusal::unproject_refused_before_effect(status) {
                // Rolled back before the mapping mutation while the receiver
                // was reading: the lease is still projected and is retired on
                // a later service turn.
                return Err(self.refused_before_effect(k, Phase::Closing, 22, status));
            }
            self.state.lock().kernel[k].status = Some(status);
            if status != 0 {
                return Err(self.fail(22, Some(status)));
            }
            if let Some(l) = self.state.lock().active.as_mut() {
                l.unprojected = true;
            }
        }
        let reply = self.rpc(w::receiver_removal_payload(
            lease
                .request
                .session_digest(lease.view.descriptor)
                .ok_or_else(|| self.fail(23, None))?,
            0,
        ))?;
        if reply.status != -abi::errno::EPERM as i64 || reply.performed {
            return Err(self.fail(23, Some(reply.status as isize)));
        }
        let mut s = self.state.lock();
        s.last_removed_status = Some(reply.status);
        s.active = None;
        s.phase = Phase::Idle;
        s.terminal_count += 1;
        s.last_status = Some(0);
        Ok(())
    }
    pub(super) fn discover(&self) -> Result<[View; 2], isize> {
        loop {
            let step = self.state.lock().discovery;
            match step {
                0 | 2 => {
                    self.ensure(step / 2)?;
                }
                1 | 3 => {
                    self.close()?;
                }
                4 => {
                    let s = self.state.lock();
                    return Ok([
                        s.views[0].ok_or(-abi::errno::EIO)?,
                        s.views[1].ok_or(-abi::errno::EIO)?,
                    ]);
                }
                _ => return Err(self.fail(19, None)),
            }
            self.state.lock().discovery += 1;
        }
    }
    fn mmio(&self, device: &q::Device, op: q::Operation, output: &mut u64) -> isize {
        let width = |w| match w {
            q::Width::Byte => 1,
            q::Width::Word => 2,
            q::Width::Dword => 4,
        };
        let (address, n, write, value) = match op {
            q::Operation::Read(w, off) => (device.mmio.common + u64::from(off), width(w), false, 0),
            q::Operation::Write(w, off, value) => {
                (device.mmio.common + u64::from(off), width(w), true, value)
            }
            q::Operation::Notify(off) => (device.mmio.notify + off, 2, true, 0),
            q::Operation::NotifyStatus(off) => (device.mmio.notify + off, 2, true, 1),
            _ => return -abi::errno::EINVAL,
        };
        self.register(device.mmio, address, n, write, value, output)
    }
    fn register(
        &self,
        expected: View,
        address: u64,
        n: u32,
        write: bool,
        value: u32,
        output: &mut u64,
    ) -> isize {
        let slot = {
            let s = self.state.lock();
            match s.views.iter().position(|v| {
                v.is_some_and(|v| {
                    v.descriptor.endpoint_resource == expected.descriptor.endpoint_resource
                })
            }) {
                Some(i) => i,
                None => return -abi::errno::EPERM,
            }
        };
        let view = match self.ensure(slot) {
            Ok(v) => v,
            Err(e) => return e,
        };
        let old = expected.descriptor;
        let actual = view.descriptor;
        if old.endpoint_resource != actual.endpoint_resource
            || old.endpoint != actual.endpoint
            || old.endpoint_incarnation != actual.endpoint_incarnation
            || old.virtual_start != actual.virtual_start
            || old.byte_len != actual.byte_len
            || old.address_space_incarnation != actual.address_space_incarnation
        {
            return self.fail(30, None);
        }
        let offset = match address
            .checked_sub(view.descriptor.virtual_start)
            .and_then(|n| u32::try_from(n).ok())
        {
            Some(n) => n,
            None => return self.fail(31, None),
        };
        let scope = {
            let s = self.state.lock();
            s.active
                .and_then(|l| l.request.session_digest(l.view.descriptor))
                .unwrap_or(abi::proof::Digest256::zero())
        };
        let command = w::ReceiverOperation {
            scope,
            offset,
            width: n,
            write,
            value,
        };
        if !command.canonical() || u64::from(offset) + u64::from(n) > view.descriptor.byte_len {
            return self.fail(32, None);
        }
        let reply = match self.rpc(command.encode()) {
            Ok(r) => r,
            Err(e) => return e,
        };
        if reply.status != 0
            || !reply.performed
            || reply.descriptor != view.descriptor
            || (!write && n < 4 && reply.value >= 1u32 << (n * 8))
        {
            return self.fail(33, Some(reply.status as isize));
        }
        self.state.lock().last_value = reply.value;
        *output = u64::from(reply.value);
        0
    }
}
pub(super) struct GraphicsProxy<'a>(pub &'a Owner);
impl super::graphics_probe::Io for GraphicsProxy<'_> {
    fn poll(
        &mut self,
        scope: &super::graphics_probe::Scope,
        operation: super::graphics_probe::Operation,
        output: &mut super::graphics_probe::Output,
    ) -> core::task::Poll<isize> {
        use super::graphics_probe::{Operation, Width};
        let width = |width| match width {
            Width::Byte => 1,
            Width::Word => 2,
            Width::Dword => 4,
        };
        let status = match operation {
            Operation::Read(w, offset) => self.0.register(
                scope.mmio,
                scope.mmio.common + u64::from(offset),
                width(w),
                false,
                0,
                &mut output.value,
            ),
            Operation::Write(w, offset, value) => self.0.register(
                scope.mmio,
                scope.mmio.common + u64::from(offset),
                width(w),
                true,
                value,
                &mut output.value,
            ),
            Operation::Notify(offset) => self.0.register(
                scope.mmio,
                scope.mmio.notify + offset,
                2,
                true,
                0,
                &mut output.value,
            ),
            other => super::graphics_probe::native_memory(scope, other, output),
        };
        if status == PENDING {
            core::task::Poll::Pending
        } else {
            core::task::Poll::Ready(status)
        }
    }
}
pub(super) struct StorageProxy<'a>(pub &'a Owner);
impl super::storage_probe::Io for StorageProxy<'_> {
    fn poll(
        &mut self,
        scope: &super::storage_probe::Scope,
        operation: super::storage_probe::Operation,
        output: &mut super::storage_probe::Output,
    ) -> core::task::Poll<isize> {
        use super::storage_probe::{Operation, Width};
        let width = |width| match width {
            Width::Byte => 1,
            Width::Word => 2,
            Width::Dword => 4,
        };
        let status = match operation {
            Operation::Read(w, offset) => self.0.register(
                scope.mmio,
                scope.mmio.common + u64::from(offset),
                width(w),
                false,
                0,
                &mut output.value,
            ),
            Operation::Write(w, offset, value) => self.0.register(
                scope.mmio,
                scope.mmio.common + u64::from(offset),
                width(w),
                true,
                value,
                &mut output.value,
            ),
            Operation::Notify(offset) => self.0.register(
                scope.mmio,
                scope.mmio.notify + offset,
                2,
                true,
                scope.queue(),
                &mut output.value,
            ),
            other => super::storage_probe::native_memory(scope, other, output),
        };
        if status == PENDING {
            core::task::Poll::Pending
        } else {
            core::task::Poll::Ready(status)
        }
    }
}
pub(super) struct Proxy<'a>(pub &'a Owner);
impl q::Io for Proxy<'_> {
    fn invoke(&mut self, _: &q::Device, _: q::Operation, _: &mut u64) -> isize {
        -abi::errno::EPERM
    }
    fn poll(
        &mut self,
        device: &q::Device,
        operation: q::Operation,
        output: &mut u64,
    ) -> core::task::Poll<isize> {
        let status = match operation {
            q::Operation::Read(..)
            | q::Operation::Write(..)
            | q::Operation::Notify(..)
            | q::Operation::NotifyStatus(..) => self.0.mmio(device, operation, output),
            q::Operation::Initialize(_)
            | q::Operation::CachePage(_)
            | q::Operation::InvalidatePage(_)
            | q::Operation::ReadRam(..)
            | q::Operation::Barrier => q::Io::invoke(&mut q::Native, device, operation, output),
        };
        if status == PENDING {
            core::task::Poll::Pending
        } else {
            core::task::Poll::Ready(status)
        }
    }
}
