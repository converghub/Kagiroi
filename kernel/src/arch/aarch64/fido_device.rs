//! The device claim and its exact hotplug generation are held by its descriptor.
use crate::arch::aarch64::fido_console as provider;
use crate::memory::io_copy;
use crate::proc::resident_descriptors::{FdEntry, FdKind, FdTable};
use crate::proc::resident_task::{ResidentFiles, ResidentTask, TASKS, with_fds};
use abi::fido_hid::FidoDeviceInfo;
use abi::linux_fido_sysfs::{self as presentation, Held, HidrawPath};
use alloc::sync::Arc;
use core::sync::atomic::{AtomicBool, Ordering};

pub(crate) use provider::{device as device_info, present};
static HAS_OPEN: AtomicBool = AtomicBool::new(false);

pub(crate) fn opened() -> bool {
    HAS_OPEN.load(Ordering::Acquire)
}

#[derive(Debug)]
pub(crate) struct Handle {
    id: u64,
    generation: u64,
    owner: u32,
}
impl Drop for Handle {
    fn drop(&mut self) {
        provider::release(self.id);
    }
}

/// The grant names a group, not a file descriptor. A field read must
/// additionally find a descriptor for that group and the attached generation.
pub(crate) trait Subjects: crate::proc::descriptor_io::Tables {
    fn holder(pid: u32) -> Option<u32>;
    fn endpoint(pid: u32, claim: Option<u32>) -> Result<isize, isize>;
    fn admit_field(pid: u32, fd: u64, field: u64) -> Result<(), isize>;
}

pub(crate) fn held(table: &FdTable, fd: i32) -> Option<(Arc<Handle>, u32)> {
    let entry = table.get(fd)?;
    match &entry.kind {
        FdKind::FidoRaw { handle } => Some((handle.clone(), entry.flags)),
        _ => None,
    }
}

/// The caller holds the subject registry through allocation. A probe
/// never claims the device. The provider checks the observed generation
/// again while assigning its unique handle.
fn endpoint(
    state: &ResidentTask,
    leader: u32,
    claim: Option<u32>,
    denied: isize,
) -> Result<isize, isize> {
    let owner = granted(state, leader).ok_or(-denied)?;
    let device = device_info().ok_or(-abi::errno::ENOENT)?;
    let Some(flags) = claim else { return Ok(0) };
    if !abi::fido_device::admissible_word(flags) {
        return Err(-abi::errno::EINVAL);
    }
    let entry = Handle::claim_entry(device.generation, owner, flags)?;
    Ok(state.fds.lock().alloc(entry) as isize)
}

impl Handle {
    fn claim_entry(generation: u64, owner: u32, flags: u32) -> Result<FdEntry, isize> {
        let id = provider::claim(generation, owner)?;
        HAS_OPEN.store(true, Ordering::Release);
        let handle = Arc::new(Self {
            id,
            generation,
            owner,
        });
        Ok(FdEntry {
            kind: FdKind::FidoRaw { handle },
            flags,
            offset: 0,
            resource_id: 0,
        })
    }

    pub(crate) fn owned_by(&self, owner: u32) -> bool {
        self.owner == owner
    }

    pub(crate) fn checked<S: Subjects>(&self, pid: u32) -> Result<FidoDeviceInfo, isize> {
        if S::holder(pid) != Some(self.owner) {
            return Err(-abi::errno::EACCES);
        }
        device_info()
            .filter(|device| device.generation == self.generation)
            .ok_or(-abi::errno::ENODEV)
    }

    pub(crate) fn ready(&self, pid: u32) -> Result<bool, isize> {
        provider::ready(self.id, pid)
    }

    pub(crate) fn read_into(&self, address: u64, len: usize) -> Result<isize, isize> {
        let len = len.min(64);
        if len == 0 {
            return Ok(0);
        }
        let dst = crate::arch::aarch64::usermode::copy::prepare_unlocked_user_write(address, len)
            .map_err(|_| -abi::errno::EFAULT)?;
        provider::read(self.id, |bytes| {
            dst.copy_exact(&bytes[..len])
                .map(|()| len)
                .map_err(|_| -abi::errno::EFAULT)
        })
        .map(|n| n as isize)
    }

    pub(crate) fn write(&self, report: &[u8; 64]) -> Result<(), isize> {
        provider::write(self.id, report)
    }
}

pub(crate) fn held_field<S: Subjects>(pid: u32, a: [u64; 6]) -> Result<isize, isize> {
    let fd = i32::try_from(a[1]).map_err(|_| -abi::errno::EBADF)?;
    let (handle, _) = S::with_fds(pid, |fds| held(fds, fd)).ok_or(-abi::errno::EBADF)?;
    let device = handle.checked::<S>(pid)?;
    S::admit_field(pid, a[1], a[2])?;
    field(&device, a[2], a[3], a[4])
}

/// Only a bounded report descriptor needs a user copy. The other fields
/// are scalar device facts, independent of the application's data layout.
fn field(device: &FidoDeviceInfo, field: u64, out: u64, count: u64) -> Result<isize, isize> {
    use abi::fido_device as wire;
    if field == wire::FIELD_DESCRIPTOR {
        let length = usize::from(device.descriptor_len).min(count as usize);
        let bytes = device.descriptor.get(..length).ok_or(-abi::errno::EINVAL)?;
        crate::memory::io_copy::write_current(abi::syscall::SYS_EXO_FIDO_DEVICE_V1, out, bytes)?;
        return Ok(0);
    }
    if out | count != 0 {
        return Err(-abi::errno::EINVAL);
    }
    match field {
        wire::FIELD_PRESENT => Ok(0),
        wire::FIELD_DESCRIPTOR_LENGTH => Ok(device.descriptor_len as isize),
        wire::FIELD_PRODUCT => {
            Ok((u32::from(device.product) << 16 | u32::from(device.vendor)) as isize)
        }
        wire::FIELD_PORT => Ok(isize::from(device.interface) << 8 | isize::from(device.port)),
        _ => Err(-abi::errno::EINVAL),
    }
}

fn granted(state: &ResidentTask, leader: u32) -> Option<u32> {
    let grant = state.grants.fido_grant.as_ref()?;
    state.authorized(leader, grant).then_some(leader)
}

impl Subjects for ResidentFiles {
    fn holder(pid: u32) -> Option<u32> {
        let leader = crate::proc::thread_membership::leader(pid);
        granted(TASKS.lock().get(&pid)?, leader)
    }

    fn endpoint(pid: u32, claim: Option<u32>) -> Result<isize, isize> {
        if crate::sched::execution_clone_origin::vfork_parent_of_v1(pid).is_some()
            || crate::storage::workspace_runtime::scope_is_stale(pid)
        {
            return Err(-abi::errno::EOPNOTSUPP);
        }
        let leader = crate::proc::thread_membership::leader(pid);
        TASKS.with_self_effect(pid, None, |state| {
            if state.fs.lock().cross_group {
                return Err(-abi::errno::EOPNOTSUPP);
            }
            endpoint(state, leader, claim, abi::errno::EOPNOTSUPP)
        })
    }

    fn admit_field(pid: u32, fd: u64, field: u64) -> Result<(), isize> {
        if let Some(call) = crate::proc::call_filter_active::admit_call(pid, &[29], Some(fd))?
            && presentation::handle_field(call.args[1]) != Some(field)
        {
            return Err(-abi::errno::EPERM);
        }
        Ok(())
    }
}

pub(crate) fn fido_hid_granted(pid: u32) -> bool {
    ResidentFiles::holder(pid).is_some()
}

pub(crate) fn subject_facts(
    subject: u32,
) -> Result<[u8; presentation::SUBJECT_FACTS_BYTES], isize> {
    if !fido_hid_granted(subject) {
        return Err(-abi::errno::EACCES);
    }
    Ok(presentation::SubjectFacts::from_device(device_info().as_ref()).encode())
}

pub(crate) fn owned(pid: u32, handle: &Handle) -> bool {
    ResidentFiles::holder(pid).is_some_and(|owner| handle.owned_by(owner))
}

fn write_stat(pid: u32, nr: usize, dst: u64) -> Result<isize, isize> {
    let ids = crate::cap::credential_custody::visible_ids(pid);
    let bytes = presentation::hidraw_stat(ids.uid.effective, ids.gid.effective);
    io_copy::write_current(nr, dst, &bytes).map(|()| 0)
}

/// An admitted raw or vfork request names the current task's own table.
/// A failed probe hides the endpoint. Never publish metadata under a lock.
fn access_path(pid: u32, nr: usize, request: HidrawPath, out: u64) -> Result<isize, isize> {
    let leader = crate::proc::thread_membership::leader(pid);
    let result = {
        let states = TASKS.lock();
        let state = states.get(&pid).ok_or(-abi::errno::ENOENT)?;
        endpoint(state, leader, request.claim(), abi::errno::ENOENT)?
    };
    match request {
        HidrawPath::Claim(_) => Ok(result),
        HidrawPath::Metadata => write_stat(pid, nr, out),
        HidrawPath::Reply(answer) if answer < 0 => Err(answer as isize),
        HidrawPath::Reply(answer) => Ok(answer as isize),
    }
}

fn handle_op(pid: u32, nr: usize, operation: Held, h: &Handle, flags: u32) -> Result<isize, isize> {
    if !operation.valid() {
        return Err(-abi::errno::EINVAL);
    }
    h.checked::<ResidentFiles>(pid)?;
    match operation {
        Held::Read { destination, count } if abi::linux_descriptor::readable(flags) => {
            h.read_into(destination, count)
        }
        Held::Write { source, count } if abi::linux_descriptor::writable(flags) => {
            if count != 65 {
                return Err(-abi::errno::EINVAL);
            }
            let mut bytes = [0u8; 65];
            io_copy::read_current(nr, source, &mut bytes)?;
            if bytes[0] != 0 {
                return Err(-abi::errno::EINVAL);
            }
            h.write(bytes[1..].try_into().unwrap()).map(|()| 65)
        }
        Held::Read { .. } | Held::Write { .. } => Err(-abi::errno::EBADF),
        Held::Metadata { out, .. } => write_stat(pid, nr, out),
    }
}

fn raw_operation(
    pid: u32,
    nr: usize,
    tf: &crate::arch::aarch64::usermode::TrapFrame,
) -> Option<Result<isize, isize>> {
    let operation = if let Some(request) = presentation::endpoint_name(nr as u64, tf.x(2), tf.x(3))
    {
        if !present() && !opened() {
            return None;
        }
        let name = crate::memory::bounded_user_text::read_user_cstr(
            tf.x(1),
            presentation::HIDRAW_NODE.len() + 1,
        );
        if let Some(op) = Held::empty_name(request, tf.x(1) == 0 || name.as_deref() == Ok("")) {
            op
        } else {
            let path = HidrawPath::for_name(request, name.ok()?.as_bytes())?;
            return Some(access_path(pid, nr, path, tf.x(2)));
        }
    } else {
        Held::direct(nr, tf.x(1), tf.x(2))?
    };
    if !opened() {
        return None;
    }
    let (handle, flags) = with_fds(pid, |fds| held(fds, tf.x(0) as i32))?;
    Some(handle_op(pid, nr, operation, &handle, flags))
}

pub(crate) fn route(
    pid: u32,
    nr: usize,
    tf: &mut crate::arch::aarch64::usermode::TrapFrame,
) -> bool {
    let Some(result) = raw_operation(pid, nr, tf) else {
        return false;
    };
    tf.set_x(0, result.unwrap_or_else(|e| e) as u64);
    true
}
