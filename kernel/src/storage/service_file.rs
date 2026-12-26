//! A service-issued file description retained by descriptors and mappings.
//! The file bytes and cursor belong to its service.
use abi::linux_workspace::WorkspaceIdentity;
use core::sync::atomic::{AtomicBool, Ordering};

pub(crate) static FILES_DROPPED: AtomicBool = AtomicBool::new(false);
pub(crate) static WORKSPACE_DROPPED: AtomicBool = AtomicBool::new(false);

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct ServiceFile {
    pub(crate) scope: WorkspaceIdentity,
    pub(crate) token: u64,
    pub(crate) regular_inode: Option<u64>,
}

impl Drop for ServiceFile {
    fn drop(&mut self) {
        let dropped = if self.scope.fs_namespace == abi::namespace::NAMESPACE_ROOT {
            &FILES_DROPPED
        } else {
            &WORKSPACE_DROPPED
        };
        dropped.store(true, Ordering::Release);
    }
}

#[cfg(not(test))]
pub(crate) type MappedDescription = crate::memory::file_window::Loan<ServiceFile>;

impl ServiceFile {
    pub(crate) fn may_transfer(
        &self,
        receiver: Option<WorkspaceIdentity>,
        namespace: u32,
        view: u64,
    ) -> bool {
        self.regular_inode.is_some_and(|id| id != 0)
            && self.scope.live_for(receiver, namespace, view)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workspace_rights_require_a_regular_file_and_the_same_live_mount() {
        let mount = WorkspaceIdentity {
            root_pid: 4099,
            fs_namespace: 3,
            generation: 17,
        };
        let live = abi::linux_workspace::VIEW_TAG | mount.generation;
        let eligible = |inode, recipient, ns, view| {
            ServiceFile {
                scope: mount,
                token: 1,
                regular_inode: inode,
            }
            .may_transfer(recipient, ns, view)
        };
        assert!(eligible(Some(9), Some(mount), 3, live));
        for other in [
            None,
            Some(WorkspaceIdentity {
                root_pid: 8195,
                ..mount
            }),
            Some(WorkspaceIdentity {
                fs_namespace: 4,
                ..mount
            }),
            Some(WorkspaceIdentity {
                generation: 18,
                ..mount
            }),
        ] {
            assert!(!eligible(Some(9), other, 3, live));
        }
        assert!(!eligible(Some(9), Some(mount), 4, live));
        assert!(!eligible(Some(9), Some(mount), 3, 0));
        assert!(!eligible(Some(9), Some(mount), 3, live + 1));
        assert!(!eligible(None, Some(mount), 3, live));
        assert!(!eligible(Some(0), Some(mount), 3, live));
    }
}
