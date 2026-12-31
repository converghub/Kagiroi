//! Per-execution native resources. Only the caller owns a Registry. The
//! installed restrictions and image attachments are opaque to the resource
//! and identity mechanisms, including on replacement and child admission.
use super::{
    child_completion,
    descriptor_retirement::{self, RetainedFdOwnerV1},
    descriptor_table::table_for_child,
    directory_context::{FsContext, SharedFsContext},
    exit_completion_value::{ExitPayload, ExitReason},
    pid_domain::{Membership, Recipient},
    pid_domain_active::{self as domain, committed, committed_numbers, has_domain},
    resident_descriptors::{
        CloseMarked, FdEntry, FdKind, FdTable, SharedFdTable, ShmObject,
        image_replacement_finish_descriptor_closes, shared_fd_table,
    },
    thread_membership,
    view_output::{Image, TaskView},
};
use crate::cap::image_grant::{ImageGrant, ImagePrepareError, image_prepare_guard};
use crate::cap::{credential_custody, credentials::Credentials, user_domain};
use crate::memory::shared_mapping_fork::PreparedForkSharedMemory;
use crate::memory::shared_mapping_owner::{self, SharedMappingOwnerV1};
use crate::sync::{Mutex, MutexGuard};
use abi::execution_lifecycle_clone::ExecutionCloneAddressSpaceModeV1 as AddressMode;
use alloc::{collections::BTreeMap, string::String, sync::Arc, vec::Vec};
use core::{marker::PhantomData, mem::ManuallyDrop, sync::atomic::AtomicU32};

pub(crate) type Mapping = SharedMappingOwnerV1<ShmObject>;

#[derive(Clone)]
pub(crate) struct Task<R, G> {
    pub(crate) grants: G,
    pub(crate) restriction: R,
    pub(crate) creds: Credentials,
    pub(crate) user_ns: user_domain::Membership,
    pub(crate) fs: SharedFsContext,
    pub(crate) pid_ns: Membership,
    pub(crate) pid_exit: Option<Arc<super::ClonePeerRetirementV1>>,
    pub(crate) workspace_creds: Credentials,
    pub(crate) workspace_scope: Option<abi::linux_workspace::WorkspaceIdentity>,
    pub(crate) creation_mask: Arc<AtomicU32>,
    pub(crate) data_limits: crate::memory::data_ceiling::Handle,
    pub(crate) proc_image: Image,
    pub(crate) leader_wait: Option<crate::sched::waitset::WaitsetDispatchRegistrationV1>,
    pub(crate) fds: SharedFdTable,
    pub(crate) shm_maps: Arc<Mutex<Vec<Mapping>>>,
    pub(crate) signals: super::task_signals::TaskSignals<
        super::execution_address_identity::ProcExecutionAddressIdentityV1,
    >,
    pub(crate) pgrp: u32,
    pub(crate) sid: u32,
    /// Of a group's leader: orphans below it become its children
    /// (`abi::proc_self::OP_ADOPTION_V1`). An image replacement keeps it.
    pub(crate) adopts: bool,
}

impl<R, G> Task<R, G> {
    pub(crate) fn initial(pid: u32, restriction: R, grants: G, creation_mask: u32) -> Self {
        Self {
            grants,
            restriction,
            creds: Credentials::default(),
            user_ns: user_domain::Membership::default(),
            fs: Arc::new(Mutex::new(FsContext::new(String::from("/")))),
            pid_ns: Membership::Initial,
            pid_exit: None,
            workspace_creds: Credentials::default(),
            creation_mask: Arc::new(AtomicU32::new(creation_mask)),
            data_limits: crate::memory::data_ceiling::unbounded(),
            proc_image: Image::new(pid),
            leader_wait: None,
            workspace_scope: None,
            fds: shared_fd_table(FdTable::new()),
            shm_maps: Arc::new(Mutex::new(Vec::new())),
            signals: super::task_signals::TaskSignals::new(),
            pgrp: pid,
            sid: pid,
            adopts: false,
        }
    }

    /// Grants are checked against the live subject, never just a saved UID.
    pub(crate) fn permits<T>(&self, grant: &ImageGrant<Credentials, T>) -> bool {
        grant.active(self.creds, self.user_ns.is_initial(), self.fs.lock().rooted)
    }

    pub(crate) fn authorized<T>(&self, leader: u32, grant: &ImageGrant<Credentials, T>) -> bool {
        grant.leader == leader && self.permits(grant)
    }

    pub(crate) fn replace_proc_image(&mut self, image: Image) -> Image {
        self.user_ns.after_exec();
        core::mem::replace(&mut self.proc_image, image)
    }

    pub(crate) fn cwd(&self) -> String {
        self.fs.lock().cwd.clone()
    }
    pub(crate) fn set_cwd(&self, cwd: String) {
        self.fs.lock().cwd = cwd;
    }

    pub(crate) fn leader(&self, pid: u32) -> u32 {
        if self.proc_image.tgid == 0 {
            pid
        } else {
            self.proc_image.tgid
        }
    }

    pub(crate) fn scope(&self) -> Option<abi::linux_workspace::WorkspaceIdentity> {
        self.workspace_scope
            .filter(|_| self.workspace_creds == self.creds)
    }
}

impl<R, G> TaskView for Task<R, G> {
    fn view_image(&self) -> &Image {
        &self.proc_image
    }
    fn view_group(&self) -> u32 {
        self.pgrp
    }
    fn view_domain(&self) -> &Membership {
        &self.pid_ns
    }
    fn view_credentials(&self) -> Credentials {
        self.creds
    }
}

/// Hold rows before membership, directory contexts, descriptor tables or
/// endpoints. Take no user-memory fault or wait while holding this lock.
pub(crate) struct Registry<R, G> {
    pub(crate) rows: Mutex<BTreeMap<u32, Task<R, G>>>,
}

impl<R, G> Registry<R, G> {
    pub(crate) const fn new() -> Self {
        Self {
            rows: Mutex::new(BTreeMap::new()),
        }
    }
    pub(crate) fn lock(&self) -> MutexGuard<'_, BTreeMap<u32, Task<R, G>>> {
        self.rows.lock()
    }

    /// Capture credentials and sender coordinates from a single retained row.
    /// The caller selects the real or effective pair for the record.
    pub(crate) fn channel_stamp(
        &self,
        pid: u32,
        select: impl FnOnce(Credentials) -> (u32, u32),
    ) -> Option<super::resident_descriptors::Stamp> {
        use super::resident_descriptors::{ScmSender, Stamp};
        if pid == 0 {
            return None;
        }
        let binding = crate::namespace::binding(pid)?;
        let states = self.lock();
        let sender = states.get(&pid)?;
        let tgid = thread_membership::leader_or_enroll(pid);
        let (uid, gid) = select(sender.creds);
        Some(Stamp {
            tgid,
            sender: ScmSender {
                pids: sender.pid_ns.group_numbers(tgid),
                pid_namespace: binding.pid.raw(),
                uid,
                gid,
            },
        })
    }

    /// A reader that lost its row sees no sender identity. Never look up
    /// the original sender again: its slot may already have been reused.
    pub(crate) fn reader_ids(
        &self,
        pid: u32,
        sender: &super::resident_descriptors::ScmSender,
    ) -> [u32; 3] {
        use crate::cap::user_id_map::OVERFLOW_ID;
        let namespace = crate::namespace::binding(pid).map(|ns| ns.pid.raw());
        let states = self.lock();
        let Some(reader) = states.get(&pid) else {
            return [0, OVERFLOW_ID, OVERFLOW_ID];
        };
        let visible = if namespace == Some(sender.pid_namespace) {
            sender.pids.visible(reader.pid_ns.domain_id())
        } else {
            0
        };
        let ids = reader
            .user_ns
            .ids(Credentials::user(sender.uid, sender.gid));
        [visible, ids.uid.real, ids.gid.real]
    }

    pub(crate) fn own_tasks(&self, caller: u32) -> Option<(u32, Vec<u32>)> {
        let states = self.lock();
        let s = states.get(&caller)?;
        let leader = s.proc_image.tgid;
        let domain = s.pid_ns.domain_id();
        let group = s.pid_ns.group_numbers(leader).visible(domain);
        let members: Vec<_> = states
            .iter()
            .filter(|(_, st)| st.proc_image.tgid == leader)
            .map(|(&pid, st)| (pid, st.pid_ns.task_numbers(pid).visible(domain)))
            .collect();
        drop(states);
        Some((group, committed_numbers(members)))
    }

    pub(crate) fn member(&self, pid: u32) -> Option<Membership> {
        self.lock().get(&pid).map(|state| state.pid_ns.clone())
    }

    pub(crate) fn private(&self, pid: u32) -> bool {
        has_domain() && self.member(pid).is_some_and(|m| m.domain_id() != 0)
    }

    pub(crate) fn resolve_visible(
        &self,
        observer: u32,
        number: u32,
        parent: Option<u32>,
    ) -> Option<u32> {
        self.resolve_member(observer, Recipient::Group(number), parent)
    }

    /// Resolve namespace and group under one guard, then require a committed
    /// generation and fresh credentials before either probing or delivery.
    pub(crate) fn signal_recipient(
        &self,
        caller: u32,
        target: Recipient,
    ) -> Result<super::event_upcall::Destination, isize> {
        let tid = self
            .resolve_member(caller, target, None)
            .ok_or(-abi::errno::ESRCH)?;
        self.admit_signal(caller, tid)?;
        Ok(super::event_upcall::Destination {
            tid,
            group_offer: matches!(target, Recipient::Group(_)),
        })
    }

    fn resolve_member(&self, observer: u32, target: Recipient, parent: Option<u32>) -> Option<u32> {
        let states = self.lock();
        let scope = states.get(&observer)?.pid_ns.domain_id();
        let tid = states.iter().find_map(|(&pid, state)| {
            (parent.is_none_or(|owner| state.proc_image.ppid == owner)
                && state
                    .pid_ns
                    .selected(scope, pid, state.proc_image.tgid, target))
            .then_some(pid)
        })?;
        drop(states);
        committed(tid).then_some(tid)
    }

    /// The generation has been released. Reparent and detach the exact
    /// subject before waking any observer. The table and the group's locks
    /// must survive until membership has actually been withdrawn.
    pub(crate) fn detach_released(
        &self,
        pid: u32,
        revoke: impl FnOnce(u32, &Task<R, G>),
        notify: impl FnOnce(u32),
        unregister: impl FnOnce(u32) -> (u32, usize),
    ) -> usize {
        let (removed, wake_init) = {
            let mut states = self.lock();
            let init = adopt_after_exit(&mut states, pid);
            if let Some(state) = states.get(&pid) {
                revoke(pid, state);
            }
            (states.remove(&pid), init)
        };
        if let Some(init) = wake_init {
            notify(init);
        }
        let retired_state = RetainedFdOwnerV1::new(removed);
        let (tgid, remain) = unregister(pid);
        if remain == 0 {
            crate::storage::byte_range_lock::FILE_LOCKS
                .lock()
                .exit(tgid);
        }
        retired_state.finish_with(drop);
        remain
    }

    pub(crate) fn peer_retirement(
        &self,
        pid: u32,
    ) -> Option<Arc<crate::proc::ClonePeerRetirementV1>> {
        if !has_domain() {
            return None;
        }
        self.lock()
            .get(&pid)?
            .pid_exit
            .clone()
            .filter(|handle| handle.pid() == pid)
    }
}

/// The personality initializes the opaque attachments and binds them to an
/// execution. Registry owns the publication order for both birth paths.
pub(crate) trait TaskAdmission: Clone {
    fn new(pid: u32) -> Self;
    fn bind_initial(&self, pid: u32) -> Result<(), isize>;
    fn bind_child(&mut self, pid: u32, group: u32);
}

impl<R, G> Registry<R, G>
where
    Task<R, G>: TaskAdmission,
{
    /// The slot must stay vacant through attachment validation. An existing
    /// execution may never acquire initial credentials or initial grants.
    pub(crate) fn register_initial(
        &self,
        pid: u32,
        creds: Credentials,
        cwd: Option<String>,
        grants: impl FnOnce() -> Result<G, isize>,
    ) -> Result<(), isize> {
        let image = initial_image(pid);
        let mut states = self.lock();
        let alloc::collections::btree_map::Entry::Vacant(slot) = states.entry(pid) else {
            return Err(-abi::errno::EEXIST);
        };
        let mut state = Task::<R, G>::new(pid);
        state.creds = creds;
        state.replace_proc_image(image);
        if let Some(cwd) = cwd {
            state.set_cwd(cwd);
        }
        state.grants = grants()?;
        state.bind_initial(pid)?;
        thread_membership::birth(pid, pid);
        let state = slot.insert(state);
        credential_custody::publish(pid, state.creds);
        Ok(())
    }

    /// Updating an existing row preserves its group, retirement word and
    /// authority. Directory validation may fail after the image is installed.
    pub(crate) fn install_image(
        &self,
        pid: u32,
        directory: impl FnOnce() -> Result<Option<String>, isize>,
    ) -> Result<(), isize> {
        let image = initial_image(pid);
        {
            let mut states = self.lock();
            let entry = states.entry(pid).or_insert_with(|| Task::<R, G>::new(pid));
            entry.bind_initial(pid)?;
            if !thread_membership::enrolled(pid) {
                thread_membership::birth(pid, pid);
            }
            entry.replace_proc_image(image);
        }
        if let Some(cwd) = directory()? {
            self.lock()
                .entry(pid)
                .or_insert_with(|| Task::<R, G>::new(pid))
                .set_cwd(cwd);
        }
        Ok(())
    }

    /// Share limits within a thread group. A separate group starts with the
    /// same limits, but later changes must not reach the original group.
    pub(crate) fn clone_child(
        &self,
        plan: &abi::execution_lifecycle_clone::ExecutionCloneMechanismPlanPayloadV1,
        mode: AddressMode,
        domains: Option<PreparedChild>,
        fork_shm_maps: Option<Arc<Mutex<Vec<Mapping>>>>,
    ) -> Result<(), isize> {
        use abi::execution_lifecycle_clone::{
            EXECUTION_CLONE_RESOURCE_LINUX_SHARE_FILES_V1 as SHARE_FILES,
            EXECUTION_CLONE_RESOURCE_LINUX_SHARE_FS_V1 as SHARE_FS,
        };
        let parent_pid = plan.parent_pid;
        let child_pid = plan.child_pid;
        let child_group = plan.linux_group_id;
        let share_files = plan.resource_operation_mask & SHARE_FILES != 0;
        let mut proc_state = self.lock();
        let mut child = proc_state
            .get(&parent_pid)
            .cloned()
            .unwrap_or_else(|| Task::<R, G>::new(parent_pid));
        if child_group == child_pid {
            child
                .signals
                .fork_group(super::task_signals::Counters::prepare()?);
            let inherited = *child.data_limits.lock();
            child.data_limits = Arc::new(Mutex::new(inherited));
        }
        let capture = child.signals.captures_origins();
        let multiple = child.signals.origin_mask();
        child.signals.after_clone();
        if capture {
            child.signals.capture_origins(multiple)?;
        }
        if let Some(domains) = domains {
            child.user_ns = domains.user;
            child.pid_ns = domains.member;
            child.pid_exit = domains.peer;
        }
        child.leader_wait = None;
        child.adopts = false;
        child.bind_child(child_pid, child_group);
        if let Some(maps) = fork_shm_maps {
            // The prepared source owner survives the late state clone.
            child.shm_maps = maps;
        }
        // Publish the child's actual coordinates once. Even a reader that
        // sees this closed row during directory admission gets the right group.
        // A proposed successor is specific to one execution. It never
        // belongs to a new child, including one sharing the file table.
        child.proc_image.outgoing = None;
        child.proc_image.arrived = None;
        child.proc_image.tgid = child_group;
        child.proc_image.ppid = if mode.creates_group() {
            plan.linux_parent_group_id
        } else {
            child.proc_image.ppid.max(1)
        };
        child.fds = table_for_child(&child.fds, share_files);
        credential_custody::publish(child_pid, child.creds);
        #[cfg(all(target_arch = "aarch64", target_os = "none"))]
        super::publish_public_task_tag(child_pid, child.local_group(child_group));
        crate::memory::proc_mem::set_private_data_ceiling(child_pid, child.data_limits.lock().soft);
        thread_membership::birth(child_pid, child_group);
        let retired_state = RetainedFdOwnerV1::new(proc_state.insert(child_pid, child));
        descriptor_retirement::finish_after_unlock(proc_state, retired_state, drop);
        self.inherit_directory_context(
            parent_pid,
            child_pid,
            plan.resource_operation_mask & SHARE_FS != 0,
            !mode.creates_group(),
            mode == AddressMode::ShareRootNewGroup,
        )
    }
}

impl<R, G> Task<R, G> {
    fn local_group(&self, group: u32) -> u32 {
        self.pid_ns
            .group_numbers(group)
            .visible(self.pid_ns.domain_id())
    }
}

pub(crate) struct PreparedChild {
    pub(crate) peer: Option<Arc<super::ClonePeerRetirementV1>>,
    pub(crate) user: user_domain::Membership,
    pub(crate) member: Membership,
    pub(crate) parent_sees: u32,
    pub(crate) child_sees: u32,
}

impl<R, G> Registry<R, G> {
    /// Bind a hidden child to its reaper before address publication. A new
    /// domain requires an independent address space and non-root outer IDs.
    pub(crate) fn prepare_domains(
        &self,
        parent: u32,
        child: &super::ProcCloneChildPidReservationV1<'_>,
        create_user: bool,
        create_pid: bool,
        mode: AddressMode,
    ) -> Result<Option<PreparedChild>, isize> {
        if !create_user && !create_pid && !self.private(parent) {
            return Ok(None);
        }
        let (base, user, creds) = {
            let states = self.lock();
            let state = states.get(&parent).ok_or(-abi::errno::ESRCH)?;
            let user = if create_user {
                state.prepare_user_domain()?
            } else {
                state.user_ns.clone()
            };
            (state.pid_ns.clone(), user, state.creds)
        };
        if mode != AddressMode::CopyOnWriteNewGroup && (create_pid || create_user) {
            return Err(-abi::errno::EINVAL);
        }
        let domain = if create_pid {
            if !user.can_create_pid_namespace()
                || creds.uid.effective == 0
                || creds.gid.effective == 0
            {
                return Err(-abi::errno::EPERM);
            }
            Some(domain::reserve_domain()?)
        } else {
            None
        };
        let group =
            (mode == AddressMode::ShareRootSameGroup).then(|| thread_membership::leader(parent));
        let (member, peer) = domain::prepare_child(&base, child, group, domain)?;
        Ok(Some(PreparedChild {
            parent_sees: member.task_numbers(child.pid()).visible(base.domain_id()),
            child_sees: member.local_tid(child.pid()),
            peer,
            user,
            member,
        }))
    }

    pub(crate) fn register_thread(&self, parent: u32, child: u32, retirement_word: u64) -> u32 {
        thread_membership::register_clone(parent, child, retirement_word, |group| {
            let tag = self
                .lock()
                .get(&child)
                .map_or(group, |s| s.local_group(group));
            super::publish_public_task_tag(child, tag);
        })
    }

    pub(crate) fn prepare_fork_memory(
        &self,
        pid: u32,
    ) -> Result<PreparedForkSharedMemory<ShmObject>, isize> {
        let maps = {
            let states = self.lock();
            let source = states.get(&pid).ok_or(-abi::errno::EPERM)?;
            Arc::clone(&source.shm_maps)
        };
        PreparedForkSharedMemory::prepare(&maps)
    }

    /// No service query can enroll a new task or inspect another table.
    fn inspect_service<T>(&self, pid: u32, read: impl FnOnce(&Task<R, G>) -> T) -> Option<T> {
        if pid == 0 || !super::is_reserved_pid(pid) {
            return None;
        }
        self.lock().get(&pid).map(read)
    }

    /// Consume only an object already held by the display receiver. Detach
    /// under the table lock, then notify after both guards are gone.
    pub(crate) fn received(&self, pid: u32, args: [u64; 6]) -> Result<isize, isize> {
        use abi::channel as wire;
        use abi::errno::{EBADF, EINVAL, EOPNOTSUPP};
        if pid != crate::storage::DISPLAYOS_PID {
            return Err(-EOPNOTSUPP);
        }
        let [op, a, b, c, _, _] = args;
        match op {
            wire::OP_RELEASE_RECEIVED_V1 => {
                let fd = i32::try_from(a).map_err(|_| -EBADF)?;
                let detached = self
                    .inspect_service(pid, |state| {
                        super::resident_descriptors::close_if(
                            &state.fds,
                            state.leader(pid),
                            fd,
                            |kind| {
                                matches!(
                                    kind,
                                    FdKind::PublicFile { .. }
                                        | FdKind::Shm { .. }
                                        | FdKind::Channel { .. }
                                )
                            },
                        )
                    })
                    .flatten()
                    .ok_or(-EBADF)?;
                detached.finish();
                Ok(0)
            }
            wire::OP_MAP_RECEIVED_V1 => {
                let fd = i32::try_from(a).map_err(|_| -EBADF)?;
                crate::memory::descriptor_mapping::map_received(pid, b, c, || {
                    self.inspect_service(pid, |state| {
                        let entry = state.fds.lock().get(fd).cloned()?;
                        Some((Arc::clone(&state.shm_maps), entry))
                    })
                    .flatten()
                })
            }
            wire::OP_UNMAP_RECEIVED_V1 => {
                crate::memory::descriptor_mapping::unmap_received(pid, a, b, || {
                    self.inspect_service(pid, |state| Arc::clone(&state.shm_maps))
                })
            }
            _ => Err(-EINVAL),
        }
    }

    pub(crate) fn retained_service_read(
        &self,
        pid: u32,
        addr: u64,
        bytes: u64,
    ) -> Option<crate::iommu::dma::SharedReadRun> {
        // Release the registry before retaining pages. DMA still requires
        // its own read permission and a single covering mapping.
        let maps = self.inspect_service(pid, |state| Arc::clone(&state.shm_maps))?;
        let maps = maps.lock();
        shared_mapping_owner::retain_read_run(&maps, addr, bytes)
    }

    pub(crate) fn parent_of(&self, pid: u32) -> u32 {
        let group = thread_membership::leader(pid);
        let states = self.lock();
        states
            .get(&pid)
            .or_else(|| states.get(&group))
            .map_or(1, |state| state.proc_image.ppid.max(1))
    }

    /// Capture identity and reserve the terminal record under one row
    /// guard, in the same registry-before-ledger order as adoption. Only
    /// executions without a task row use the initial observer coordinates.
    pub(crate) fn stage_exit(
        &self,
        pid: u32,
        group: u32,
        reason: ExitReason,
        record: super::exit_completion::ExitRecordSlot<'_>,
    ) -> Option<Credentials> {
        let states = self.lock();
        let exact = states.get(&pid);
        let payload = ExitPayload {
            status: reason.native(),
            signal: match reason {
                ExitReason::Signal(signal) => Some(signal),
                ExitReason::Exited(_) => None,
            },
            parent: if group == pid {
                Image::new(pid).ppid
            } else {
                0
            },
            reported_pid: pid,
            group: exact.map_or(pid, |task| task.pgrp),
        };
        record.stage(child_completion::refresh_parent(&states, pid, payload));
        exact.map(|task| task.creds)
    }

    /// Read or store the mark of the caller's own group.
    pub(crate) fn adoption(&self, pid: u32, request: Option<bool>) -> Result<bool, isize> {
        let mut states = self.lock();
        let leader = states.get(&pid).ok_or(-abi::errno::ESRCH)?.leader(pid);
        let group = states.get_mut(&leader).ok_or(-abi::errno::ESRCH)?;
        if let Some(adopts) = request {
            group.adopts = adopts;
        }
        Ok(group.adopts)
    }

    pub(crate) fn child_exists(&self, parent: u32, child: u32) -> bool {
        child_completion::exists_exact(parent, child, || {
            self.lock().get(&child).is_some_and(|state| {
                state.proc_image.tgid == child && state.proc_image.ppid == parent
            })
        })
    }
}

/// Observe membership only. The commit path publishes a new member after
/// admission succeeds. A rejected preparation cannot leave a phantom thread.
fn initial_image(pid: u32) -> Image {
    let mut image = Image::new(pid);
    image.tgid = thread_membership::leader(pid);
    image.ppid = super::current_pid()
        .map(thread_membership::leader)
        .filter(|&parent| parent != 0 && parent != pid && !super::is_reserved_pid(parent))
        .unwrap_or(1);
    image
}

pub(crate) fn wait_owner_pid(pid: u32) -> u32 {
    let group = thread_membership::leader_or_enroll(pid);
    if group == 0 || super::is_reserved_pid(group) {
        pid
    } else {
        group
    }
}

/// Called after successful generation release, before the exit is published.
pub(crate) fn adopt_after_exit<R, G>(
    states: &mut BTreeMap<u32, Task<R, G>>,
    pid: u32,
) -> Option<u32> {
    let state = states.get(&pid)?;
    let init = state.pid_ns.init();
    if init == Some(pid) {
        return None;
    }
    let domain = state.pid_ns.domain_id();
    let parent = state.proc_image.ppid;
    let adopter = child_completion::adopter(pid, parent, init, states.len(), |at| {
        let group = states.get(&at)?;
        let same = group.pid_ns.domain_id() == domain;
        Some((group.proc_image.ppid, same, group.adopts))
    })?;
    for child in states.values_mut().filter(|s| s.proc_image.ppid == pid) {
        child.proc_image.ppid = adopter;
    }
    child_completion::adopt_children(pid, adopter).then_some(adopter)
}

pub(crate) fn notify_parent(child: u32, parent: u32, mut enqueue: impl FnMut(u32)) {
    fn live(pid: u32) -> bool {
        pid != 0 && (super::is_reserved_pid(pid) || super::PROC_TABLE.lock().get_opt(pid).is_some())
    }
    if parent == child || !live(parent) {
        return;
    }
    let mut targets = thread_membership::roster(parent);
    if !targets.contains(&parent) {
        targets.push(parent);
    }
    targets.retain(|&pid| live(pid));
    targets.sort_unstable();
    targets.dedup();
    for &target in &targets {
        enqueue(target);
    }
    if !targets.is_empty() {
        let _ = crate::sched::waitset::publish_targets(targets, abi::waitset::WAITSET_IPC_STOR);
    }
}

/// An image exchange owns both locks through the architecture selector.
/// Only the committed path may detach resources. Rollback drops preparations.
pub(crate) struct ImageExchange<R: 'static, G: 'static, A> {
    states: MutexGuard<'static, BTreeMap<u32, Task<R, G>>>,
    thread_metadata: thread_membership::RestartGuard,
    pid: u32,
    root: u64,
    root_generation: u64,
    files: CloseMarked,
    counter_slots: super::task_signals::Counters,
    next: Option<(Image, Arc<Mutex<Vec<Mapping>>>, A)>,
    materialized: bool,
    _owner_local: PhantomData<*mut ()>,
}

struct RetiredResources {
    counter_slots: super::task_signals::Counters,
    image: Image,
    shm_maps: Arc<Mutex<Vec<Mapping>>>,
    descriptors: Vec<FdEntry>,
}

/// Dropping a notification early must never release the old backing while
/// another guard or the predecessor address space may still hold it.
#[must_use = "finish only after guard release and predecessor memory retirement"]
pub(crate) struct RetiredImage(ManuallyDrop<RetiredResources>, PhantomData<*mut ()>);

impl RetiredImage {
    pub(crate) fn finish(self) {
        let retired = ManuallyDrop::into_inner(self.0);
        image_replacement_finish_descriptor_closes(retired.descriptors);
        drop(retired.image);
        drop(retired.shm_maps);
        drop(retired.counter_slots);
    }
}

impl<R, G> Registry<R, G> {
    pub(crate) fn prepare_exchange<A>(
        &'static self,
        pid: u32,
        source: super::OwnSwapSourceV1,
        admit: impl FnOnce(&Task<R, G>) -> Result<(), isize>,
        attach: impl FnOnce(&Task<R, G>) -> Result<A, isize>,
    ) -> Result<ImageExchange<R, G, A>, ImagePrepareError> {
        let maps = Arc::try_new(Mutex::new(Vec::new())).map_err(|_| -abi::errno::ENOMEM)?;
        let counter_slots = super::task_signals::Counters::prepare()?;
        let states = image_prepare_guard(&self.rows)?;
        let thread_metadata =
            thread_membership::try_restart().ok_or(ImagePrepareError::LockContended)?;
        let state = states.get(&pid).ok_or(-abi::errno::EBUSY)?;
        admit(state)?;
        let tgid = thread_metadata.group(pid).ok_or(-abi::errno::EBUSY)?;
        let attachment = attach(state)?;
        let files = CloseMarked::prepare(&state.fds)?;
        let image = Image {
            tgid,
            ppid: state.proc_image.ppid,
            declaration: None,
            outgoing: None,
            // Keep the old image intact until the selector commits.
            arrived: state.proc_image.outgoing.clone(),
        };
        Ok(ImageExchange {
            states,
            thread_metadata,
            pid,
            root: source.old_root,
            root_generation: source.old_root_generation,
            files,
            counter_slots,
            next: Some((image, maps, attachment)),
            materialized: false,
            _owner_local: PhantomData,
        })
    }
}

impl<R, G, A> super::arch::ImageReplacementPayloadV1 for ImageExchange<R, G, A> {
    fn preflight_before_selector(
        &self,
        config: &crate::sched::config::PreparedConfigImageReplacementV1,
    ) -> Result<(), super::ProcError> {
        let old = config
            .frozen_predecessor_identity_exact()
            .ok_or(super::ProcError::Busy)?;
        if self.next.is_none()
            || old.full_pid() != self.pid
            || old.root() != self.root
            || old.root_generation() != self.root_generation
        {
            return Err(super::ProcError::Busy);
        }
        Ok(())
    }

    fn materialize_hidden_infallible(&mut self) {
        assert!(!self.materialized && self.next.is_some());
        self.materialized = true;
    }
}

impl<R, G, A> ImageExchange<R, G, A> {
    pub(crate) fn rollback_before_selector(self) {
        assert!(self.next.is_some());
    }

    /// Consume the selected exchange. No caller can publish the same
    /// successor twice or attach state without the original guards.
    pub(crate) fn commit_after_selector<T>(
        mut self,
        apply: impl FnOnce(&mut Task<R, G>, A) -> T,
    ) -> (RetiredImage, T) {
        assert!(self.materialized);
        let (next_image, maps, attachment) = self.next.take().expect("prepared image resources");
        let state = self.states.get_mut(&self.pid).expect("prepared task");
        let leader = state.leader(self.pid);
        let descriptors = self.files.commit(&state.fds, leader);
        let notification = apply(state, attachment);
        state.creds.after_exec();
        // The old address space owns the redirect and its connection windows.
        super::svc_redirect::SVC_REDIRECTS.clear(self.pid);
        super::resident_connections::note_exec(self.pid);
        if leader != self.pid {
            super::resident_connections::note_exec(leader);
        }
        credential_custody::publish(self.pid, state.creds);
        let image = state.replace_proc_image(next_image);
        let shm_maps = core::mem::replace(&mut state.shm_maps, maps);
        // Handler addresses and the retirement word belong to the old image.
        let counter_slots = state.signals.separate_group(self.counter_slots);
        state.signals.reset_caught();
        self.thread_metadata.clear_retirement_word(self.pid);
        let retired = RetiredResources {
            counter_slots,
            image,
            shm_maps,
            descriptors,
        };
        (
            RetiredImage(ManuallyDrop::new(retired), PhantomData),
            notification,
        )
    }
}
