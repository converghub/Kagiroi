//! Protected sharing and permanent narrowing of an execution's directory context.
extern crate alloc;

use crate::sync::Mutex;
use alloc::{string::String, sync::Arc};

/// A task's filesystem context.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FsContext {
    pub(crate) cwd: String,
    /// The root was changed (`chroot`, stage 5c-2r): every task naming this
    /// context is jailed for good.
    pub(crate) rooted: bool,
    /// The Kernel admitted this context as one of its own: shared across
    /// thread groups (vfork with CLONE_FS) or about to be rooted. The jail's
    /// rules read this mark; it is set only where it is admitted and goes
    /// with the context when it is shared or copied.
    pub(crate) cross_group: bool,
}

pub(crate) type SharedFsContext = Arc<Mutex<FsContext>>;

impl FsContext {
    pub(crate) fn new(cwd: String) -> Self {
        Self {
            cwd,
            rooted: false,
            cross_group: false,
        }
    }
}

pub(crate) fn child_context(
    parent: &SharedFsContext,
    share: bool,
    same_group: bool,
    shared_vm: bool,
    admit: impl FnOnce() -> Result<(), isize>,
) -> Result<SharedFsContext, isize> {
    let cross_group = parent.lock().cross_group;
    match fs_for_child(cross_group, share, same_group, shared_vm) {
        FsForChild::Share => Ok(parent.clone()),
        FsForChild::Admit => {
            admit()?;
            parent.lock().cross_group = true;
            Ok(parent.clone())
        }
        FsForChild::Copy => {
            let snapshot = parent.lock().clone();
            private_copy(snapshot)
        }
    }
}

fn private_copy(snapshot: FsContext) -> Result<SharedFsContext, isize> {
    Arc::try_new(Mutex::new(snapshot)).map_err(|_| -abi::errno::ENOMEM)
}

/// Detach a context shared across groups before committing a new identity
/// domain. Capture the sharing mark and contents under the same guard.
pub(crate) fn detach_for_domain(scope: &mut SharedFsContext) -> Result<(), isize> {
    let snapshot = {
        let held = scope.lock();
        if !held.cross_group {
            return Ok(());
        }
        held.clone()
    };
    *scope = private_copy(snapshot)?;
    Ok(())
}

/// What a clone's child names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FsForChild {
    /// The parent's own context.
    Share,
    /// A copy of it (its directory, root and mark).
    Copy,
    /// The parent's own context once admitted across thread groups
    /// (`admit_cross_group`), which marks it.
    Admit,
}

/// The context of a clone's child with CLONE_FS (`share`) from a context
/// that is (`cross_group`) or is not admitted across thread groups: a
/// thread of the same group (`same_group`) shares it, a child in a new
/// group sharing the address space (vfork, `shared_vm`) is admitted to, and
/// any other with CLONE_FS keeps a copy unless the context is admitted.
fn fs_for_child(cross_group: bool, share: bool, same_group: bool, shared_vm: bool) -> FsForChild {
    if !share {
        FsForChild::Copy
    } else if cross_group || same_group {
        FsForChild::Share
    } else if shared_vm {
        FsForChild::Admit
    } else {
        FsForChild::Copy
    }
}

/// Whether a context not admitted yet may be shared with a new thread
/// group: its owner holds no root id and its group is one thread (another
/// thread of the group names the same context and would share it unasked).
pub(crate) fn admit_cross_group(root_ids: bool, group_threads: usize) -> Result<(), isize> {
    if root_ids {
        return Err(-abi::errno::EPERM);
    }
    if group_threads != 1 {
        return Err(-abi::errno::EBUSY);
    }
    Ok(())
}

impl FsContext {
    /// A changed root is permanent. A context shared only inside a group
    /// can first be narrowed by a lone thread.
    pub(crate) fn narrow_root(&mut self, group_threads: usize) -> Result<(), isize> {
        if !self.cross_group && group_threads != 1 {
            return Err(-abi::errno::EBUSY);
        }
        if self.rooted {
            return Err(-abi::errno::ENOENT);
        }
        self.cross_group = true;
        self.rooted = true;
        Ok(())
    }
}

#[cfg(kagiroi_linux_personality_active)]
pub(crate) fn copy_path(
    nr: usize,
    address: u64,
    capacity: usize,
    path: alloc::string::String,
) -> Result<isize, isize> {
    let mut bytes = path.into_bytes();
    if capacity <= bytes.len() {
        return Err(-abi::errno::ERANGE);
    }
    bytes.push(0);
    crate::memory::io_copy::write_current(nr, address, &bytes)?;
    Ok(bytes.len() as isize)
}

#[cfg(all(target_arch = "aarch64", kagiroi_linux_personality_active))]
pub(crate) use resident::{confined, jailed};

#[cfg(all(target_arch = "aarch64", kagiroi_linux_personality_active))]
mod resident {
    use super::{admit_cross_group, child_context};
    use crate::proc::task_resources::{Registry, Task};
    use crate::proc::thread_membership;
    use alloc::{sync::Arc, vec::Vec};
    use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

    static HAS_CONFINED: AtomicBool = AtomicBool::new(false);
    static JAILED: [AtomicU32; abi::proc::PID_SLOT_COUNT_V1] =
        [const { AtomicU32::new(0) }; abi::proc::PID_SLOT_COUNT_V1];

    fn tag_jailed(pid: u32) {
        JAILED[abi::proc::pid_slot_v1(pid)].store(pid, Ordering::Release);
    }

    /// Cache the full PID, never just the slot, for ingress without the registry.
    pub(crate) fn jailed(pid: u32) -> bool {
        pid != 0 && JAILED[abi::proc::pid_slot_v1(pid)].load(Ordering::Acquire) == pid
    }

    pub(crate) fn confined<R, G>(task: &Task<R, G>) -> bool {
        task.fs.lock().rooted
    }

    impl<R, G> Registry<R, G> {
        pub(crate) fn rooted_directory(&self, pid: u32) -> bool {
            HAS_CONFINED.load(Ordering::Acquire) && self.lock().get(&pid).is_some_and(confined)
        }

        /// The child is still closed. Its initial file mask and context point
        /// to the parent's objects until the admitted clone plan takes effect.
        pub(crate) fn inherit_directory_context(
            &self,
            parent: u32,
            child: u32,
            share: bool,
            same_group: bool,
            shared_vm: bool,
        ) -> Result<(), isize> {
            let mut states = self.lock();
            if !share {
                let row = states.get_mut(&child).ok_or(-abi::errno::ESRCH)?;
                let mask = row.creation_mask.load(Ordering::Relaxed);
                row.creation_mask =
                    Arc::try_new(AtomicU32::new(mask)).map_err(|_| -abi::errno::ENOMEM)?;
            }
            let Some(owner) = states.get(&parent) else {
                return if shared_vm && share {
                    Err(-abi::errno::ESRCH)
                } else {
                    Ok(())
                };
            };
            let next = child_context(&owner.fs, share, same_group, shared_vm, || {
                let group = thread_membership::leader_or_enroll(parent);
                admit_cross_group(
                    owner.creds.holds_root_id(),
                    thread_membership::count_group(group),
                )
            })?;
            let row = states.get_mut(&child).ok_or(-abi::errno::ESRCH)?;
            row.fs = next;
            if confined(row) {
                tag_jailed(child);
            }
            Ok(())
        }

        /// The same registry guard binds authorization, the exact shared
        /// context and its holders. Reserve their IDs before changing the root.
        /// Revoking mapped views can enter this registry and runs after unlock.
        pub(crate) fn narrow_directory(&self, pid: u32, revoke: impl Fn(u32)) -> Result<(), isize> {
            let group = thread_membership::leader_or_enroll(pid);
            let states = self.lock();
            let state = states.get(&pid).ok_or(-abi::errno::ESRCH)?;
            if !state.user_ns.can_chroot() || state.creds.holds_root_id() {
                return Err(-abi::errno::EPERM);
            }
            let mut holders = Vec::new();
            for (&tid, task) in states.iter() {
                if Arc::ptr_eq(&task.fs, &state.fs) {
                    holders.try_reserve(1).map_err(|_| -abi::errno::ENOMEM)?;
                    holders.push(tid);
                }
            }
            let group_threads = thread_membership::count_group(group);
            state.fs.lock().narrow_root(group_threads)?;
            for &tid in &holders {
                tag_jailed(tid);
            }
            HAS_CONFINED.store(true, Ordering::Release);
            drop(states);
            for tid in holders {
                revoke(tid);
            }
            Ok(())
        }
    }
}
