//! Active task registry, grant inheritance and initial image enrollment.
//! Admission binds the exact protected stack and service nomination.
use super::filter_program_install::Restriction;
use super::resident_connections::{NetworkGrant, NetworkSource};
use super::resident_descriptors::FdTable;
use super::task_resources::{Registry, Task, TaskAdmission};
use crate::cap::credentials;
use crate::memory::bounded_user_text;
use crate::storage::boot_namespace::normalize_initial_cwd;
use alloc::{string::String, sync::Arc, vec::Vec};

pub(crate) struct ResidentFiles;

pub(crate) type ResidentTask = Task<Restriction, Grants>;
pub(crate) static TASKS: Registry<Restriction, Grants> = Registry::new();

pub(crate) type NetworkAuthority =
    crate::cap::image_grant::ImageAuthority<credentials::Credentials, NetworkSource>;

pub(crate) type LocalGrant<T> = crate::cap::image_grant::ImageSlot<credentials::Credentials, T>;

#[derive(Clone, Default)]
pub(crate) struct Grants {
    pub(crate) fido_grant: LocalGrant<()>,
    pub(crate) browser_net: NetworkAuthority,
    pub(crate) initial_unix_service: LocalGrant<(u32, String)>,
}

impl TaskAdmission for ResidentTask {
    fn new(pid: u32) -> Self {
        Self::initial(pid, Restriction::new(pid), Grants::default(), 0o022)
    }

    fn bind_initial(&self, pid: u32) -> Result<(), isize> {
        super::call_filter_active::bind_initial(pid, self.restriction.filters.installed())
    }

    fn bind_child(&mut self, pid: u32, group: u32) {
        self.grants.browser_net = self.grants.browser_net.inherit(group, |g| self.permits(g));
        self.grants.initial_unix_service.inherit(group);
        self.grants.fido_grant.inherit(group);
        self.restriction.bind_child(pid, group);
    }
}

/// The caller's state under TASKS. Its descriptor table and its
/// filesystem context are the objects its CLONE_FILES and CLONE_FS sets
/// share (`SharedFdTable`, `SharedFsContext`): nothing is copied in or
/// published back here. Only task admission and clone establish thread membership.
pub(crate) fn with_state_mut<F, R>(pid: u32, f: F) -> R
where
    F: FnOnce(&mut ResidentTask) -> R,
{
    let mut map = TASKS.lock();
    f(map.entry(pid).or_insert_with(|| ResidentTask::new(pid)))
}

/// The caller's descriptor table, under TASKS and the table's lock.
pub(crate) fn with_fds<R>(pid: u32, f: impl FnOnce(&mut FdTable) -> R) -> R {
    with_state_mut(pid, |st| f(&mut st.fds.lock()))
}

pub(crate) fn linux_has_proc_state(pid: u32) -> bool {
    TASKS.lock().contains_key(&pid)
}

/// Keep the exact subject checked against the borrowed stack until commit.
/// No registry or thread entry is created while the caller's authority is
/// still being revalidated. The executable name is transient grant input.
#[must_use]
pub(crate) struct PreparedLinuxProcImageV1 {
    pid: u32,
    initial_cwd: Option<String>,
    user: Option<abi::linux_forward::InitialUserV1>,
    service: Option<(u32, String)>,
    grant_path: Option<String>,
}

pub(crate) fn linux_prepare_proc_image_with(
    pid: u32,
    stack: u64,
    initial_cwd: Option<String>,
    user: Option<abi::linux_forward::InitialUserV1>,
    service: Option<(u32, String)>,
    read: &mut impl FnMut(u64, &mut [u8]) -> Result<(), ()>,
) -> Result<PreparedLinuxProcImageV1, isize> {
    if pid == 0 || crate::proc::is_reserved_pid(pid) || (user.is_none() && service.is_some()) {
        return Err(-abi::errno::EINVAL);
    }
    if let Some(user) = user
        && !abi::linux_initial_stack::initial_user_stack_matches(
            stack,
            user.uid(),
            user.gid(),
            read,
        )
    {
        return Err(-abi::errno::EINVAL);
    }
    // Normal processes name themselves in the libOS. Only a requested
    // delegate needs the protected boot member named by the initial stack.
    let grant_path = user
        .filter(|u| u.browser_network_requested())
        .and_then(|_| abi::linux_initial_stack::execfn(stack, read))
        .and_then(|address| {
            bounded_user_text::read_cstr_prefix_with(
                address,
                abi::linux_initial_stack::EXECFN_MAX,
                |at, out, _| read(at, out),
            )
        })
        .filter(|(bytes, terminated)| *terminated && bytes.first() == Some(&b'/'))
        .and_then(|(bytes, _)| String::from_utf8(bytes).ok());
    Ok(PreparedLinuxProcImageV1 {
        pid,
        initial_cwd,
        user,
        service,
        grant_path,
    })
}

impl PreparedLinuxProcImageV1 {
    /// InitialUserV1's private representation can only be constructed with
    /// valid non-root IDs. A commit takes no substitute identity or service.
    pub(crate) fn commit(self) -> Result<(), isize> {
        let Some(user) = self.user else {
            return TASKS.install_image(self.pid, || {
                self.initial_cwd
                    .as_deref()
                    .map(normalize_initial_cwd)
                    .transpose()
            });
        };
        let creds = credentials::Credentials::user(user.uid(), user.gid());
        let cwd = self
            .initial_cwd
            .as_deref()
            .map(normalize_initial_cwd)
            .transpose()?;
        if let Some((server, path)) = &self.service {
            crate::ipc::resident_channel::published_by(*server, path)?;
        }
        let initial_unix_service = LocalGrant::issue(self.pid, creds, self.service)?;
        let network = if user.browser_network_requested() {
            let executable = self.grant_path.as_deref().ok_or(-abi::errno::EINVAL)?;
            let (_, bytes, digest, resolved, boot_member) =
                crate::storage::boot_open::pinned_executable(executable)?;
            let boot_entry = crate::storage::boot_namespace::pinned_entry(&resolved, bytes)
                .ok_or(-abi::errno::ESTALE)?;
            let source = NetworkSource {
                main_digest: abi::proof::Digest256::from_bytes(digest),
                source: crate::proc::own_image_custody::BootBuildSourceV1 {
                    main_bytes: crate::proc::image_staging::PinnedBootBytesV1(bytes),
                    boot_entry,
                    boot_member,
                },
            };
            Some(
                Arc::try_new(NetworkGrant::new(self.pid, creds, source))
                    .map_err(|_| -abi::errno::ENOMEM)?,
            )
        } else {
            None
        };
        TASKS.register_initial(self.pid, creds, cwd, || {
            Ok(Grants {
                initial_unix_service,
                browser_net: NetworkAuthority::issued(network),
                fido_grant: LocalGrant::issue(
                    self.pid,
                    creds,
                    user.fido_hid_requested().then_some(()),
                )?,
            })
        })
    }
}

pub(crate) fn attach_initial_user_workspace(
    pid: u32,
    byte_limit: u64,
    ids: abi::linux_forward::InitialUserV1,
) -> Result<(), isize> {
    if ids.fido_hid_requested() && !crate::arch::aarch64::fido_device::fido_hid_granted(pid) {
        return Err(-abi::errno::ESTALE);
    }
    crate::storage::workspace_runtime::attach_initial_user(pid, byte_limit)
}

pub(crate) fn linux_registered_parent_pid(pid: u32) -> u32 {
    TASKS.parent_of(pid)
}

pub(crate) fn linux_proc_image_enrolled(pid: u32) -> bool {
    pid != 0 && !crate::proc::is_reserved_pid(pid) && linux_has_proc_state(pid)
}

pub(crate) fn linux_waitable_child_live_pids(parent_pid: u32, pgrp: Option<u32>) -> Vec<u32> {
    let candidates = crate::proc::child_completion::live_children(&TASKS.lock(), parent_pid, pgrp);
    crate::proc::child_completion::with_retiring_children(parent_pid, pgrp, candidates)
}
