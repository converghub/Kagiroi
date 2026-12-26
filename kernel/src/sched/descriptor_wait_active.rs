//! Registration owned by the scheduler and native wait targets.
use crate::{
    ipc::{bell, channel},
    sched::target_wait,
    sync::Mutex,
};
use alloc::{sync::Arc, vec::Vec};

struct QueueInterest {
    queue: channel::WaitQueue,
    read: bool,
    write: bool,
}

struct BellInterest {
    bell: Arc<Mutex<bell::Bell>>,
    end: bell::End,
}

impl BellInterest {
    fn same(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.bell, &other.bell) && self.end == other.end
    }
}

#[derive(Default)]
pub(crate) struct Interests {
    queues: Vec<QueueInterest>,
    bells: Vec<BellInterest>,
    targets: Vec<u32>,
}

pub(crate) struct Enrollment {
    queues: Vec<QueueInterest>,
    bells: Vec<BellInterest>,
    targets_registered: bool,
}

impl Interests {
    pub(crate) fn add_channel<O: Clone, S: Clone>(
        &mut self,
        channel: &channel::Channel<O, S>,
        end: bell::End,
        read: bool,
        write: bool,
    ) {
        if read {
            self.add_queue(channel.wait_queue(end), true, false);
        }
        if write {
            self.add_queue(channel.wait_queue(end.peer()), false, true);
        }
    }

    fn add_queue(&mut self, queue: channel::WaitQueue, read: bool, write: bool) {
        if let Some(interest) = self
            .queues
            .iter_mut()
            .find(|held| held.queue.same_queue(&queue))
        {
            interest.read |= read;
            interest.write |= write;
        } else {
            self.queues.push(QueueInterest { queue, read, write });
        }
    }

    pub(crate) fn add_bell(&mut self, bell: Arc<Mutex<bell::Bell>>, end: bell::End) {
        let target = BellInterest { bell, end };
        if !self.bells.iter().any(|held| held.same(&target)) {
            self.bells.push(target);
        }
    }

    pub(crate) fn add_target(&mut self, target: u32) {
        self.targets.push(target);
    }

    /// Withdraw only obsolete interests and register every current interest.
    /// A native wait of the same thread may have removed its earlier entry.
    pub(crate) fn replace(self, pid: u32, previous: Option<Enrollment>) -> Enrollment {
        let (old_queues, old_bells, old_targets) = match previous {
            Some(old) => (old.queues, old.bells, old.targets_registered),
            None => (Vec::new(), Vec::new(), false),
        };
        for old in old_queues {
            let kept = self
                .queues
                .iter()
                .find(|new| new.queue.same_queue(&old.queue));
            old.queue.disarm(
                pid,
                old.read && !kept.is_some_and(|new| new.read),
                old.write && !kept.is_some_and(|new| new.write),
            );
        }
        for interest in &self.queues {
            interest.queue.arm(pid, interest.read, interest.write);
        }
        for old in old_bells {
            if !self.bells.iter().any(|new| new.same(&old)) {
                old.bell.lock().unregister(old.end, pid);
            }
        }
        for interest in &self.bells {
            interest.bell.lock().register(interest.end, pid);
        }
        let targets_registered = !self.targets.is_empty();
        if targets_registered {
            target_wait::register_wait_pids(pid, &self.targets);
        } else if old_targets {
            target_wait::clear_wait_pid(pid);
        }
        Enrollment {
            queues: self.queues,
            bells: self.bells,
            targets_registered,
        }
    }
}

impl Enrollment {
    pub(crate) fn for_targets(pid: u32, targets: &[u32]) -> Self {
        target_wait::register_wait_pids(pid, targets);
        Self {
            queues: Vec::new(),
            bells: Vec::new(),
            targets_registered: !targets.is_empty(),
        }
    }

    pub(crate) fn withdraw(self, pid: u32) {
        for interest in self.queues {
            interest.queue.disarm(pid, interest.read, interest.write);
        }
        for interest in self.bells {
            interest.bell.lock().unregister(interest.end, pid);
        }
        if self.targets_registered {
            target_wait::clear_wait_pid(pid);
        }
    }
}

/// A retained enrollment and the caller's mask before it was armed.
pub(crate) struct Pending {
    pub(crate) waits: Enrollment,
    pub(crate) sigmask_restore: Option<u64>,
}

static ENROLLED: Mutex<super::Enrolled<Pending>> = Mutex::new(super::Enrolled::new());

pub(crate) fn disarm(pid: u32, restore: impl FnOnce(u32, Option<u64>)) {
    let old = ENROLLED.lock().take(pid);
    if let Some(old) = old {
        old.waits.withdraw(pid);
        restore(pid, old.sigmask_restore);
    }
}

/// A terminated execution does not return to restore its former mask.
pub(crate) fn retire(pid: u32) {
    let old = ENROLLED.lock().take(pid);
    discard(pid, old);
}

/// Start updating an enrollment. Shared interests stay armed until their
/// replacement is known.
pub(crate) fn take(pid: u32, restore: impl FnOnce(u32, Option<u64>)) -> Option<Pending> {
    let mut old = ENROLLED.lock().take(pid)?;
    restore(pid, old.sigmask_restore.take());
    Some(old)
}

pub(crate) fn discard(pid: u32, old: Option<Pending>) {
    if let Some(old) = old {
        old.waits.withdraw(pid);
    }
}

pub(crate) fn keep(pid: u32, enrollment: Option<Pending>) {
    if let Some(enrollment) = enrollment {
        let raced = ENROLLED.lock().put(pid, enrollment);
        discard(pid, raced);
    }
}

/// The caller's own copies of an arming (stage 4b-2: none on a waiter's behalf).
pub(crate) fn copy_input(addr: u64, bytes: &mut [u8]) -> Result<(), ()> {
    #[cfg(target_arch = "aarch64")]
    {
        crate::arch::aarch64::usermode::copy::copy_bytes_from_user_quiescent_diagnostic(addr, bytes)
            .map_err(|failure| {
                failure.record_external_efault(abi::execution_rejection::Site::PollInitialRead);
            })
    }
}

fn copy_output(addr: u64, bytes: &[u8]) -> Result<(), ()> {
    #[cfg(target_arch = "aarch64")]
    {
        crate::arch::aarch64::usermode::copy::copy_bytes_to_user_quiescent_diagnostic(addr, bytes)
            .map_err(|failure| {
                failure.record_external_efault(abi::execution_rejection::Site::PollInitialWrite);
            })
    }
}

pub(crate) fn copy_request(op: u64, ptr: u64, len: u64) -> Result<abi::poll_arm::RequestV1, isize> {
    if len != abi::poll_arm::REQUEST_BYTES_V1 as u64 {
        return Err(-abi::errno::EINVAL);
    }
    let mut raw = [0u8; abi::poll_arm::REQUEST_BYTES_V1];
    copy_input(ptr, &mut raw).map_err(|_| -abi::errno::EFAULT)?;
    // SAFETY: a plain repr(C) struct of integers, any bytes are a value.
    let req = unsafe { (raw.as_ptr() as *const abi::poll_arm::RequestV1).read_unaligned() };
    abi::poll_arm::check_v1(op, &req).map_err(|errno| -errno)?;
    Ok(req)
}

/// The caller's objects of the request, as given (`MAX_OBJECTS_V1` at most).
pub(crate) fn copy_objects(
    req: &abi::poll_arm::RequestV1,
) -> Result<Vec<abi::poll_arm::ObjectV1>, isize> {
    use abi::poll_arm::{OBJECT_BYTES_V1, ObjectV1};
    let n = req.count as usize;
    if n == 0 {
        return Ok(Vec::new());
    }
    let mut raw = alloc::vec![0u8; n * OBJECT_BYTES_V1];
    copy_input(req.objects, &mut raw).map_err(|_| -abi::errno::EFAULT)?;
    Ok(raw
        .chunks_exact(OBJECT_BYTES_V1)
        .map(|b| ObjectV1 {
            fd: i32::from_le_bytes([b[0], b[1], b[2], b[3]]),
            want: u16::from_le_bytes([b[4], b[5]]),
            ready: 0,
        })
        .collect())
}

pub(crate) fn copy_ready(
    destination: u64,
    objects: &[abi::poll_arm::ObjectV1],
) -> Result<(), isize> {
    if !objects.is_empty() {
        let mut raw = Vec::with_capacity(objects.len() * abi::poll_arm::OBJECT_BYTES_V1);
        for object in objects {
            raw.extend_from_slice(&object.fd.to_le_bytes());
            raw.extend_from_slice(&object.want.to_le_bytes());
            raw.extend_from_slice(&object.ready.to_le_bytes());
        }
        copy_output(destination, &raw).map_err(|_| -abi::errno::EFAULT)?;
    }
    Ok(())
}
