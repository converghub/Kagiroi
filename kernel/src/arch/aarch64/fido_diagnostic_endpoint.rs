//! The diagnostic boot selects one fixed native service. CTAP messages and
//! evaluation remain in that service; this endpoint only transfers HID reports.
use super::*;
use crate::arch::aarch64::usermode::copy;
struct Subject {
    root: u64,
    incarnation: u64,
    handle: u64,
}
static SUBJECT: Mutex<Option<Subject>> = Mutex::new(None);

pub(crate) fn transfer(pid: Option<u32>, args: [u64; 6]) -> isize {
    run(pid, args).unwrap_or_else(|err| err)
}
fn run(
    pid: Option<u32>,
    [op, handle, address, length, reserved, extra]: [u64; 6],
) -> Result<isize, isize> {
    if !DIAGNOSTIC.load(Ordering::Acquire) || pid != Some(crate::storage::DISPLAYOS_PID) {
        return Err(-abi::errno::EPERM);
    }
    if reserved != 0 || extra != 0 {
        return Err(-abi::errno::EINVAL);
    }
    let pid = crate::storage::DISPLAYOS_PID;
    let (root, incarnation) = crate::memory::mapping_lease::execution_address_identity_for_pid(pid)
        .ok_or(-abi::errno::EPERM)?;
    if op == 1 {
        if handle != 0 || length != 8 {
            return Err(-abi::errno::EINVAL);
        }
        let info = device().ok_or(-abi::errno::EAGAIN)?;
        let dest =
            copy::prepare_unlocked_user_write(address, 8).map_err(|_| -abi::errno::EFAULT)?;
        let mut owner = SUBJECT.lock();
        if owner.is_some() {
            return Err(-abi::errno::EBUSY);
        }
        let h = claim(info.generation, pid)?;
        if dest.copy_exact(&info.generation.to_le_bytes()).is_err() {
            release(h);
            return Err(-abi::errno::EFAULT);
        }
        *owner = Some(Subject {
            root,
            incarnation,
            handle: h,
        });
        return Ok(h as isize);
    }
    {
        let owner = SUBJECT.lock();
        if !owner.as_ref().is_some_and(|s| {
            s.root == root && s.incarnation == incarnation && s.handle != 0 && s.handle == handle
        }) {
            return Err(-abi::errno::EPERM);
        }
    }
    match op {
        2 if length == 64 => {
            let dest =
                copy::prepare_unlocked_user_write(address, 64).map_err(|_| -abi::errno::EFAULT)?;
            read(handle, |b| {
                dest.copy_exact(b)
                    .map(|()| 64)
                    .map_err(|_| -abi::errno::EFAULT)
            })
            .map(|n| n as isize)
        }
        3 if length == 64 => {
            let mut b = [0; 64];
            copy::copy_bytes_from_user_quiescent_diagnostic(address, &mut b)
                .map_err(|_| -abi::errno::EFAULT)?;
            write(handle, &b).map(|()| 64)
        }
        4 if address == 0 && length == 0 => {
            let mut owner = SUBJECT.lock();
            if let Some(s) = owner.as_mut() {
                s.handle = 0;
            }
            release(handle);
            Ok(0)
        }
        _ => Err(-abi::errno::EINVAL),
    }
}
