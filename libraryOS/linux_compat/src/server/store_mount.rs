//! `/opt/kagiroi/pkg` (mount 3): the package store image's prefix packages,
//! read only, through a `BackendMount` like `/home` (mount 1). The backend is
//! not LinuxCompat's: the composing binary installs it
//! (`workspace_client::install_store_mount`; IOOS reads the store image
//! through the window of `store_window`). The route is registered once the
//! window is served, marked read only (`ROUTE_READ_ONLY`); every change
//! through it is refused (`ReadOnly`, EROFS). Mount 2 is the FIDO `/sys`
//! view. A request's mount is `persistent_home::selected_mount`'s.
//!
//! That route is a private workspace's. The groups without one have a mount
//! of their own on the same store (`for_files`, held by `files::Files`): one
//! mount's descriptions are of one workspace generation.
use super::vfs_mount::BackendMount;

pub(crate) const MOUNT: u16 = 3;
// The route and the mount itself exist only in the guest build.
#[cfg_attr(
    not(all(target_arch = "aarch64", target_os = "none")),
    allow(dead_code)
)]
pub(super) const PREFIX: &str = "/opt/kagiroi/pkg";
/// Open files of the store, for all groups without a workspace together.
#[cfg(all(target_arch = "aarch64", target_os = "none"))]
const FILES_OPEN: usize = 1024;

use crate::workspace_client::StoreMountFactory;

#[cfg_attr(
    not(all(target_arch = "aarch64", target_os = "none")),
    allow(dead_code)
)]
struct State {
    factory: Option<StoreMountFactory>,
    registered: bool,
    /// Registered for a store that is there (not: there is none).
    served: bool,
    mount: Option<BackendMount>,
}

static STATE: spin::Mutex<State> = spin::Mutex::new(State {
    factory: None,
    registered: false,
    served: false,
    mount: None,
});

pub(crate) fn install(factory: StoreMountFactory) {
    STATE.lock().factory = Some(factory);
}

#[cfg(all(target_arch = "aarch64", target_os = "none"))]
mod native {
    use super::*;
    use abi::linux_workspace::WorkspaceRequest;
    use core::sync::atomic::Ordering::Acquire;
    use kagiroi_vfs::Timestamp;

    // Nothing is written through this mount; its times are the store's (none).
    fn clock() -> Timestamp {
        Timestamp(0)
    }

    pub(crate) fn register_if_ready() {
        let mut state = STATE.lock();
        if state.registered || state.factory.is_none() {
            return;
        }
        let Some((control, _)) = super::super::store_window::pages() else {
            return;
        };
        if control.state.load(Acquire) == abi::storage::store_pages::CLOSED {
            state.registered = true;
            return;
        }
        if control.magic.load(Acquire) == abi::storage::store_pages::MAGIC
            && control.state.load(Acquire) != abi::storage::store_pages::OFFERED
            && crate::workspace_client::register_mount_route_with_flags(
                MOUNT,
                PREFIX.as_bytes(),
                abi::vfs_mount::ROUTE_READ_ONLY,
            ) == 0
        {
            state.registered = true;
            state.served = true;
        }
    }

    /// A mount of the store for the groups without a workspace, once it is
    /// served.
    pub(crate) fn for_files(
        identity: abi::linux_workspace::WorkspaceIdentity,
    ) -> Option<BackendMount> {
        let mut state = STATE.lock();
        if !state.served {
            return None;
        }
        let factory = state.factory?;
        let made = factory().and_then(|backend| {
            BackendMount::new(identity, MOUNT, PREFIX, backend, clock, FILES_OPEN).ok()
        });
        // One that cannot be made is not tried at every request again.
        state.served = made.is_some();
        made
    }

    pub(crate) fn dispatch(
        request: WorkspaceRequest<'_>,
        out: &mut [u8],
        progress: bool,
    ) -> Result<i64, isize> {
        let mut state = STATE.lock();
        let scope = request.header.workspace;
        if state.mount.is_none() {
            let backend = state
                .factory
                .and_then(|factory| factory())
                .ok_or(-abi::errno::ENODEV)?;
            state.mount = Some(BackendMount::new(
                scope, MOUNT, PREFIX, backend, clock, 256,
            )?);
        }
        let mount = state.mount.as_mut().ok_or(-abi::errno::EIO)?;
        mount.change_workspace(scope)?;
        mount.dispatch_name(request, out, progress)
    }

    /// A direct request on a bound store description (stage 5b-5): the same
    /// mount operation as its projection, served only for the store's current
    /// workspace generation, which it never changes (only an open through the
    /// Kernel's projection does).
    pub(crate) fn dispatch_bound(
        request: WorkspaceRequest<'_>,
        out: &mut [u8],
    ) -> Result<i64, isize> {
        let mut state = STATE.lock();
        let mount = state.mount.as_mut().ok_or(-abi::errno::ESTALE)?;
        if mount.identity() != request.header.workspace {
            return Err(-abi::errno::ESTALE);
        }
        mount.dispatch(request, out)
    }

    /// The store description `token` as the store holds it (stage 5b-5): its
    /// workspace generation and access mode.
    pub(crate) fn held(
        token: u64,
    ) -> Result<(abi::linux_workspace::WorkspaceIdentity, u32), isize> {
        let state = STATE.lock();
        let mount = state.mount.as_ref().ok_or(-abi::errno::ENODEV)?;
        Ok((mount.identity(), mount.access_mode(token)?))
    }

    pub(super) fn release(token: u64) -> Result<(), isize> {
        STATE
            .lock()
            .mount
            .as_mut()
            .ok_or(-abi::errno::ENODEV)?
            .release(token)
    }
}

#[cfg(all(target_arch = "aarch64", target_os = "none"))]
pub(crate) use native::{dispatch, dispatch_bound, for_files, held, register_if_ready};

/// Close a description of this mount whose last Kernel descriptor was closed.
pub(crate) fn release(token: u64) -> Result<(), isize> {
    #[cfg(all(target_arch = "aarch64", target_os = "none"))]
    {
        native::release(token)
    }
    #[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
    {
        let _ = token;
        Err(-abi::errno::ENODEV)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use abi::linux_workspace::{WorkspaceOperation, WorkspaceRequestHeader};

    fn header(handle: u64, directory: u64, other_directory: u64) -> WorkspaceRequestHeader {
        WorkspaceRequestHeader {
            version: 0,
            operation: 0,
            subject_pid: 0,
            workspace: abi::linux_workspace::WorkspaceIdentity {
                root_pid: 0,
                generation: 0,
                fs_namespace: 0,
            },
            request_id: 0,
            handle,
            offset: 0,
            flags: 0,
            first_len: 0,
            second_len: 0,
            input_len: 0,
            output_limit: 0,
            directory,
            other_directory,
        }
    }

    #[test]
    fn requests_name_the_store_mount_by_their_tokens_and_never_span_mounts() {
        use super::super::persistent_home::selected_mount;
        use abi::vfs_mount::mount_root_token;
        let store = mount_root_token(MOUNT);
        let home = mount_root_token(1);
        assert_eq!(
            selected_mount(WorkspaceOperation::Open, &header(0, store, 0)),
            Ok(MOUNT)
        );
        assert_eq!(
            selected_mount(WorkspaceOperation::Rename, &header(0, store, home)),
            Err(-super::super::vfs_mount::EXDEV)
        );
        assert_eq!(
            selected_mount(WorkspaceOperation::Rename, &header(0, store, store)),
            Ok(MOUNT)
        );
        // Mount 2 is the FIDO `/sys` view; the store does not take its number.
        assert_ne!(MOUNT, super::super::fido_sysfs::MOUNT);
    }
}
