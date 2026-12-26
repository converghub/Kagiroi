//! Retained parent-owned guard alias. No DMA activation is inferred here.
use abi::capability::CapToken;
use spin::Mutex;
const PARENT_VA: usize = 0x0000_0003_3f00_4000;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Mapping,
    Initializing,
    Ready,
    Comparing,
    Checked,
    Unmapping,
    AliasRemoved,
    Retained,
}
struct Owner {
    cap: CapToken,
    phase: Phase,
    before: [u8; 32],
    after: Option<[u8; 32]>,
    map_status: Option<isize>,
    unmap_status: Option<isize>,
}
type Cell = Mutex<Option<Owner>>;
static OWNER: Cell = Mutex::new(None);
fn prepare_with(
    cell: &Cell,
    cap: CapToken,
    map: impl FnOnce() -> isize,
    initialize: impl FnOnce() -> Option<[u8; 32]>,
) -> Result<(), isize> {
    if cap.res_id == 0
        || cap.res_id >> 28 != 0
        || cap.mac == 0
        || cap.rights != abi::syscall::UnmappedRamModeV1::Shared.rights()
    {
        return Err(-abi::errno::EINVAL);
    }
    {
        let mut slot = cell.lock();
        if slot.is_some() {
            return Err(-abi::errno::EBUSY);
        }
        *slot = Some(Owner {
            cap,
            phase: Phase::Mapping,
            before: [0; 32],
            after: None,
            map_status: None,
            unmap_status: None,
        });
    }
    let status = map();
    {
        let mut slot = cell.lock();
        let held = slot.as_mut().unwrap();
        held.map_status = Some(status);
        held.phase = if status == 0 {
            Phase::Initializing
        } else {
            Phase::Retained
        };
    }
    if status != 0 {
        return Err(if status < 0 { status } else { -abi::errno::EIO });
    }
    let digest = initialize();
    let mut slot = cell.lock();
    let held = slot.as_mut().unwrap();
    let Some(digest) = digest.filter(|d| *d != [0; 32]) else {
        held.phase = Phase::Retained;
        return Err(-abi::errno::EIO);
    };
    held.before = digest;
    held.phase = Phase::Ready;
    Ok(())
}
fn compare_with(
    cell: &Cell,
    cap: CapToken,
    read: impl FnOnce() -> [u8; 32],
) -> Result<([u8; 32], [u8; 32]), isize> {
    {
        let mut slot = cell.lock();
        let held = slot.as_mut().ok_or(-abi::errno::EPERM)?;
        if held.cap != cap || held.phase != Phase::Ready {
            return Err(-abi::errno::EPERM);
        }
        held.phase = Phase::Comparing;
    }
    let after = read();
    let mut slot = cell.lock();
    let held = slot.as_mut().unwrap();
    held.after = Some(after);
    if after != held.before {
        held.phase = Phase::Retained;
        return Err(-abi::errno::EIO);
    }
    held.phase = Phase::Checked;
    Ok((held.before, after))
}
fn remove_with(cell: &Cell, cap: CapToken, unmap: impl FnOnce() -> isize) -> Result<(), isize> {
    {
        let mut slot = cell.lock();
        let held = slot.as_mut().ok_or(-abi::errno::EPERM)?;
        if held.cap != cap {
            return Err(-abi::errno::EPERM);
        }
        if held.phase == Phase::AliasRemoved {
            return Ok(());
        }
        if held.phase != Phase::Checked {
            return Err(-abi::errno::EPERM);
        }
        held.phase = Phase::Unmapping;
    }
    let status = unmap();
    let mut slot = cell.lock();
    let held = slot.as_mut().unwrap();
    held.unmap_status = Some(status);
    if status != 0 {
        held.phase = Phase::Retained;
        return Err(if status < 0 { status } else { -abi::errno::EIO });
    }
    held.phase = Phase::AliasRemoved;
    Ok(())
}
#[cfg(all(target_arch = "aarch64", target_os = "none"))]
fn digest_page(initialize: bool) -> Option<[u8; 32]> {
    use sha2::{Digest, Sha256};
    let mut hash = Sha256::new();
    for n in 0..4096usize {
        let p = (PARENT_VA + n) as *mut u8;
        if initialize {
            unsafe { core::ptr::write_volatile(p, (n as u8).wrapping_mul(17) ^ 0xa5) };
        }
        let actual = unsafe { core::ptr::read_volatile(p) };
        if initialize && actual != ((n as u8).wrapping_mul(17) ^ 0xa5) {
            return None;
        }
        hash.update([actual]);
    }
    core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
    Some(hash.finalize().into())
}
pub(super) fn prepare(cap: CapToken) -> Result<(), isize> {
    prepare_with(
        &OWNER,
        cap,
        || {
            #[cfg(all(target_arch = "aarch64", target_os = "none"))]
            {
                kagiroi_compat_rt::map_caps_slice(
                    &[cap],
                    PARENT_VA,
                    libos_common::cap::Perm::R | libos_common::cap::Perm::W,
                )
                .map(|()| 0)
                .unwrap_or(-abi::errno::EIO)
            }
            #[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
            {
                -abi::errno::ENOSYS
            }
        },
        || {
            #[cfg(all(target_arch = "aarch64", target_os = "none"))]
            {
                digest_page(true)
            }
            #[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
            {
                None
            }
        },
    )
}
/// Caller must have completed the same actual guard's known Kernel CLOSE.
pub(super) fn compare_after_known_close(cap: CapToken) -> Result<([u8; 32], [u8; 32]), isize> {
    compare_with(&OWNER, cap, || {
        #[cfg(all(target_arch = "aarch64", target_os = "none"))]
        {
            digest_page(false).unwrap_or([0; 32])
        }
        #[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
        {
            [0; 32]
        }
    })
}
pub(super) fn remove_checked_alias(cap: CapToken) -> Result<(), isize> {
    remove_with(&OWNER, cap, || {
        #[cfg(all(target_arch = "aarch64", target_os = "none"))]
        {
            kagiroi_compat_rt::sys_munmap(PARENT_VA, 4096)
                .map(|()| 0)
                .unwrap_or(-abi::errno::EIO)
        }
        #[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
        {
            -abi::errno::ENOSYS
        }
    })
}
pub(super) fn remove_if_present(cap: CapToken) -> Result<(), isize> {
    if OWNER.lock().is_none() {
        return Ok(());
    }
    remove_checked_alias(cap)
}
#[cfg(test)]
mod tests {
    use super::*;
    fn cap() -> CapToken {
        CapToken {
            res_id: 17,
            rights: abi::syscall::UnmappedRamModeV1::Shared.rights(),
            mac: 3,
        }
    }
    #[test]
    fn guard_actual_owner_consumes_mapping_compare_and_unmap_before_effect_without_replay() {
        for failure in 0..=3 {
            let cell = Cell::new(None);
            let c = cap();
            let ready = prepare_with(
                &cell,
                c,
                || {
                    assert!(cell.try_lock().is_some());
                    if failure == 1 { -abi::errno::EIO } else { 0 }
                },
                || Some([1; 32]),
            );
            if failure == 1 {
                assert!(ready.is_err());
                assert!(prepare_with(&cell, c, || panic!("mapreplay"), || None).is_err());
                continue;
            }
            ready.unwrap();
            assert!(remove_with(&cell, c, || panic!("unmapbeforecompare")).is_err());
            let checked = compare_with(&cell, c, || {
                assert!(cell.try_lock().is_some());
                if failure == 2 { [2; 32] } else { [1; 32] }
            });
            if failure == 2 {
                assert!(checked.is_err());
                assert!(compare_with(&cell, c, || panic!("comparereplay")).is_err());
                continue;
            }
            assert_eq!(checked.unwrap(), ([1; 32], [1; 32]));
            let result = remove_with(&cell, c, || {
                assert!(cell.try_lock().is_some());
                if failure == 3 { -abi::errno::EIO } else { 0 }
            });
            if failure == 3 {
                assert!(result.is_err());
                assert!(remove_with(&cell, c, || panic!("unknownunmapreplay")).is_err());
            } else {
                result.unwrap();
                remove_with(&cell, c, || panic!("knownunmapreplay")).unwrap();
            }
        }
    }
}
