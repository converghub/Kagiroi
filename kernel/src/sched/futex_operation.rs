#![cfg(kagiroi_linux_personality_active)]

//! Wait operations over resident words and generation-owned queue entries.
use super::futex_queue::{futex_disarm, futex_resume_waiters, register};
use abi::linux_futex::Mechanism;

/// Keep the address, full subject and admitted scope together through
/// retries. The group is resolved only when touching the queue.
struct Word {
    pid: u32,
    uaddr: u64,
    group_only: bool,
}

impl Word {
    fn scope(&self) -> u32 {
        if self.group_only {
            crate::proc::thread_membership::leader_or_enroll(self.pid)
        } else {
            0
        }
    }
}

/// All queue effects pass through this admission. A restricted subject's
/// unflagged join must name private memory and stays in its group.
pub(crate) fn operate(
    pid: u32,
    form: (Mechanism, bool),
    uaddr: u64,
    value: u32,
    auxiliary: u64,
    second: u64,
    mask_or_expected: u32,
) -> Result<isize, isize> {
    let (kind, private) = form;
    let confined = !private && crate::cap::credential_custody::changed(pid);
    if confined
        && (!abi::linux_futex::join_form(form, mask_or_expected)
            || !crate::memory::proc_mem::current_private_futex_word(uaddr))
    {
        return Err(-abi::errno::EPERM);
    }
    let word = Word {
        pid,
        uaddr,
        group_only: private || confined,
    };
    match kind {
        Mechanism::Wait | Mechanism::Wake if mask_or_expected == 0 => Err(-abi::errno::EINVAL),
        Mechanism::Wait => {
            let deadline = futex_wait_deadline(auxiliary)?;
            futex_arm(word, value, mask_or_expected)?;
            Ok(deadline)
        }
        Mechanism::Wake if uaddr == 0 || value == 0 => Ok(0),
        Mechanism::Wake => {
            Ok(
                super::futex_queue::wake(word.uaddr, word.scope(), value, mask_or_expected)
                    as isize,
            )
        }
        Mechanism::CmpRequeue => {
            futex_cmp_requeue(word, value, auxiliary, second, mask_or_expected)
        }
    }
}

// Functional futex callers hold no waitset/FUTEX_WAITERS/resource writer here.
// The nonwaiting helper above remains only for diagnostic value observations.
fn futex_copyin_unlocked(ptr: u64, raw: &mut [u8]) -> Result<(), isize> {
    crate::arch::aarch64::usermode::copy::copy_bytes_from_user_quiescent_diagnostic(ptr, raw)
        .map_err(|failure| {
            failure.record_external_efault(abi::execution_rejection::Site::FutexInitialRead);
            -abi::errno::EFAULT
        })
}

fn futex_read_user_u32_unlocked(ptr: u64) -> Result<u32, isize> {
    let mut raw = [0; 4];
    futex_copyin_unlocked(ptr, &mut raw)?;
    Ok(u32::from_le_bytes(raw))
}

fn futex_read_timespec_ns_unlocked(ptr: u64) -> Result<Option<u64>, isize> {
    if ptr == 0 {
        return Ok(None);
    }
    let mut raw = [0u8; 16];
    futex_copyin_unlocked(ptr, &mut raw)?;
    let sec = i64::from_le_bytes(raw[0..8].try_into().unwrap());
    let nsec = i64::from_le_bytes(raw[8..16].try_into().unwrap());
    if sec < 0 || !(0..1_000_000_000).contains(&nsec) {
        return Err(-abi::errno::EINVAL);
    }
    let total_ns = (sec as u64)
        .saturating_mul(1_000_000_000u64)
        .saturating_add(nsec as u64);
    Ok(Some(total_ns))
}

/// Snapshot the supplied deadline once. The libOS handles the wait itself.
fn futex_wait_deadline(ptr: u64) -> Result<isize, isize> {
    let Some(deadline) = futex_read_timespec_ns_unlocked(ptr)? else {
        return Ok(0);
    };
    let frequency = u128::from(crate::arch::aarch64::timer::read_cntfrq().max(1));
    let now = u128::from(crate::arch::aarch64::timer::linux_monotonic_counter()) * 1_000_000_000
        / frequency;
    if u128::from(deadline) <= now {
        return Err(-abi::errno::ETIMEDOUT);
    }
    Ok(abi::linux_futex::encode_wait_deadline_ns(deadline) as isize)
}

/// Compare and requeue as one step: the word is read under the futex lock
/// from the caller's own address space, where no fault may be taken. A word
/// that is not resident there is faulted in outside the lock (EFAULT for one
/// the caller cannot read) and the step runs again.
fn futex_cmp_requeue(
    word: Word,
    wake_n: u32,
    requeue_n: u64,
    uaddr2: u64,
    expected: u32,
) -> Result<isize, isize> {
    let Word { pid, uaddr, .. } = word;
    use crate::arch::aarch64::usermode::copy::PreparedUserReadAddressSpaceV1;
    const NOT_RESIDENT: isize = isize::MIN;
    let requeue_n = u32::try_from(requeue_n).map_err(|_| -abi::errno::EINVAL)?;
    for _ in 0..16 {
        futex_read_user_u32_unlocked(uaddr)?;
        let Ok(space) = PreparedUserReadAddressSpaceV1::capture(pid) else {
            continue;
        };
        let scope = word.scope();
        let taken = crate::sched::futex_queue::futex_take_for_requeue(
            scope,
            uaddr,
            wake_n,
            uaddr2,
            requeue_n,
            || {
                let mut raw = [0u8; 4];
                space
                    .copy_existing(uaddr, &mut raw)
                    .map_err(|()| NOT_RESIDENT)?;
                if u32::from_le_bytes(raw) == expected {
                    Ok(())
                } else {
                    Err(-abi::errno::EAGAIN)
                }
            },
        );
        drop(space);
        match taken {
            Ok((wake, moved)) => {
                return Ok(futex_resume_waiters(wake).saturating_add(moved) as isize);
            }
            Err(NOT_RESIDENT) => continue,
            Err(errno) => return Err(errno),
        }
    }
    Err(-abi::errno::EAGAIN)
}

/// Subscribe the current thread before checking the word again. A concurrent
/// wake leaves its event in the WaitSet even if the libOS has yet to wait.
fn futex_arm(word: Word, expected: u32, mask: u32) -> Result<(), isize> {
    let Word { pid, uaddr, .. } = word;
    if futex_read_user_u32_unlocked(uaddr)? != expected {
        return Err(-abi::errno::EAGAIN);
    }
    register(pid, word.scope(), uaddr, mask);
    match futex_read_user_u32_unlocked(uaddr) {
        Ok(value) if value == expected => Ok(()),
        result => {
            futex_disarm(pid);
            Err(result.err().unwrap_or(-abi::errno::EAGAIN))
        }
    }
}
