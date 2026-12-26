//! Domain descriptors use the exact caller and the descriptor's original
//! domain. A subject's authority is checked under its row lock, before any
//! update. No descriptor table guard is held over faultable user access.
use super::credential_custody;
use super::credentials::Credentials;
use super::user_domain::{
    MapDescription, Membership, NamespaceDescription as Description, NamespaceNode as Node,
    map_object,
};
use super::user_id_map::{Caps, File};
use crate::memory::io_copy::{read_current, write_current};
use crate::proc::call_filter_active::{State, admit_self_effect, judged_root};
use crate::proc::call_judgment::Use;
use crate::proc::resident_descriptors::{FdEntry, FdKind};
use crate::proc::task_resources::{Registry, Task};
use crate::proc::{directory_context, pid_domain_active, thread_membership};
use abi::linux_credentials::{IdUpdate, MAP_READ_MAX_BYTES, MAP_WRITE_MAX_BYTES, MapWrite};
use abi::proc_self::{
    self as wire, NamespaceFactsV1, NamespaceMapRecordV1, NamespaceObjectV1 as Object,
};
use alloc::sync::Arc;

impl<R, G> Task<R, G> {
    /// Both a hidden child and a current task derive membership from the
    /// exact credential row that owns the directory context.
    pub(crate) fn prepare_user_domain(&self) -> Result<Membership, isize> {
        if directory_context::confined(self) {
            return Err(-abi::errno::EPERM);
        }
        self.user_ns.create_child(self.creds)
    }

    fn install_domain_object(&self, object: Object, flags: u32) -> Result<isize, isize> {
        let node = match object {
            Object::User => Node::Namespace(self.user_ns.domain().cloned()),
            Object::Pid => Node::PidNamespace(pid_domain_active::inode(&self.pid_ns)),
            Object::UidMap => Node::Map(MapDescription::new(&self.user_ns, File::Uid)),
            Object::GidMap => Node::Map(MapDescription::new(&self.user_ns, File::Gid)),
            Object::Setgroups => Node::Map(MapDescription::new(&self.user_ns, File::Setgroups)),
        };
        if !matches!(node, Node::Map(_)) {
            if flags & wire::O_NOFOLLOW != 0 {
                return Err(-abi::errno::ELOOP);
            }
            if flags & abi::linux_descriptor::ACCESS != 0 {
                return Err(-abi::errno::EACCES);
            }
        }
        let kind = FdKind::UserMapping {
            description: Arc::new(Description { node }),
        };
        let fd = self.fds.lock().alloc(FdEntry {
            kind,
            flags,
            offset: 0,
            resource_id: 0,
        });
        if fd < 0 {
            Err(fd as isize)
        } else {
            Ok(fd as isize)
        }
    }

    pub(crate) fn domain_facts(&self, kind: u64, fd: u64) -> Result<NamespaceFactsV1, isize> {
        if kind == 0 {
            let fds = self.fds.lock();
            let entry = fds.get(fd as i32).ok_or(-abi::errno::ENOENT)?;
            return match &entry.kind {
                FdKind::UserMapping { description } => Ok(description.node.facts()),
                _ => Err(-abi::errno::ENOENT),
            };
        }
        if fd != 0 {
            return Err(-abi::errno::EINVAL);
        }
        if self.fs.lock().rooted {
            return Err(-abi::errno::ENOENT);
        }
        let object = Object::from_word(kind).ok_or(-abi::errno::EINVAL)?;
        let identity = match object {
            Object::Pid => pid_domain_active::inode(&self.pid_ns),
            _ => self.user_ns.identity(),
        };
        Ok(NamespaceFactsV1 { object, identity })
    }
}

const SELF_NR: usize = abi::syscall::SYS_EXO_PROC_SELF_V1;

impl<C, G, const WORDS: usize> Registry<State<C, WORDS>, G> {
    /// A changed directory root cannot acquire a new namespace object.
    /// Check the same row whose descriptor table receives the object.
    pub(crate) fn open_domain_object(
        &self,
        pid: u32,
        object: u64,
        flags: u64,
        directory: u64,
        name: u64,
    ) -> Result<isize, isize> {
        use abi::linux_descriptor::ACCESS;
        let flags = u32::try_from(flags).map_err(|_| -abi::errno::EINVAL)?;
        if flags & !(wire::O_CLOEXEC | wire::O_LARGEFILE | wire::O_NOFOLLOW | ACCESS) != 0
            || flags & ACCESS == ACCESS
        {
            return Err(-abi::errno::EINVAL);
        }
        let object = Object::from_word(object).ok_or(-abi::errno::EINVAL)?;
        let root = judged_root(pid);
        let states = self.lock();
        let state = states.get(&pid).ok_or(-abi::errno::ESRCH)?;
        if directory_context::confined(state) {
            return Err(-abi::errno::EACCES);
        }
        let effect = Use::OpenNamespace {
            directory,
            name,
            flags,
        };
        admit_self_effect(pid, state, root, effect)?;
        state.install_domain_object(object, flags)
    }

    fn with_map(
        &self,
        pid: u32,
        root: u64,
        range: [u64; 3],
        writing: bool,
        operation: impl FnOnce(&MapDescription, u64) -> Result<isize, isize>,
    ) -> Result<isize, isize> {
        let states = self.lock();
        let state = states.get(&pid).ok_or(-abi::errno::EOPNOTSUPP)?;
        let fds = state.fds.lock();
        let entry = fds.get(range[0] as i32).ok_or(-abi::errno::EOPNOTSUPP)?;
        let FdKind::UserMapping { description } = &entry.kind else {
            return Err(-abi::errno::EOPNOTSUPP);
        };
        admit_self_effect(pid, state, root, Use::namespace_transfer(writing, range))?;
        let Node::Map(map) = &description.node else {
            return Err(-abi::errno::EINVAL);
        };
        if !map.owned_by(&state.user_ns) {
            return Err(-abi::errno::EPERM);
        }
        let access = entry.flags & abi::linux_descriptor::ACCESS;
        if (writing && access == 0) || (!writing && access == 1) {
            return Err(-abi::errno::EBADF);
        }
        operation(map, entry.resource_id)
    }

    /// Keep the table lock through the cursor update. The input range,
    /// prepared output and subject admission all refer to the same task.
    pub(crate) fn domain_map(&self, pid: u32, args: [u64; 6]) -> Result<isize, isize> {
        if !credential_custody::changed(pid) {
            return Err(-abi::errno::EOPNOTSUPP);
        }
        let [_, fd, address, count, action, record] = args;
        let range = [fd, address, count];
        let root = judged_root(pid);
        let check_count = || {
            (1..=MAP_WRITE_MAX_BYTES as u64)
                .contains(&count)
                .then_some(())
                .ok_or(-abi::errno::EINVAL)
        };
        match action {
            wire::MAP_READ_FACTS_V1 | wire::MAP_WRITE_FACTS_V1 => {
                let writing = action == wire::MAP_WRITE_FACTS_V1;
                let mut reply = [0u8; wire::NAMESPACE_MAP_RECORD_BYTES_V1];
                self.with_map(pid, root, range, writing, |map, descriptor| {
                    let (position, form, value) = if writing {
                        check_count()?;
                        (map.position(), map_object(map.file()) as u64, 0)
                    } else {
                        let (position, snapshot) = map.read_facts();
                        let (form, value) = snapshot.words();
                        (position, form, value)
                    };
                    reply = NamespaceMapRecordV1 {
                        descriptor,
                        position,
                        form,
                        value,
                    }
                    .to_bytes();
                    Ok(0)
                })?;
                write_current(SELF_NR, record, &reply)?;
                Ok(0)
            }
            wire::MAP_READ_COMMIT_V1 | wire::MAP_WRITE_COMMIT_V1 => {
                let writing = action == wire::MAP_WRITE_COMMIT_V1;
                if writing {
                    check_count()?;
                }
                let mut raw = [0; wire::NAMESPACE_MAP_RECORD_BYTES_V1];
                read_current(SELF_NR, record, &mut raw)?;
                let request = NamespaceMapRecordV1::from_bytes(&raw);
                if writing {
                    return self.with_map(pid, root, range, true, |map, id| {
                        if request.descriptor != id {
                            return Err(-abi::errno::EAGAIN);
                        }
                        let update = MapWrite::from_words(request.form, request.value);
                        map.finish_write(request.position, count as usize, update)?;
                        Ok(count as isize)
                    });
                }
                let len = usize::try_from(request.form).map_err(|_| -abi::errno::EINVAL)?;
                if len == 0 || len > MAP_READ_MAX_BYTES || request.form > count {
                    return Err(-abi::errno::EINVAL);
                }
                let mut data = [0; MAP_READ_MAX_BYTES];
                read_current(SELF_NR, request.value, &mut data[..len])?;
                let output =
                    crate::arch::aarch64::usermode::copy::prepare_unlocked_user_write(address, len)
                        .map_err(|_| -abi::errno::EFAULT)?;
                self.with_map(pid, root, range, false, |map, id| {
                    if request.descriptor != id {
                        return Err(-abi::errno::EAGAIN);
                    }
                    map.finish_read(request.position, count as usize, len, || {
                        output
                            .copy_exact(&data[..len])
                            .map_err(|_| -abi::errno::EFAULT)
                    })?;
                    Ok(len as isize)
                })
            }
            _ => Err(-abi::errno::EINVAL),
        }
    }

    pub(crate) fn domain_authority(&self, pid: u32, args: [u64; 6]) -> Result<isize, isize> {
        use abi::proc_self::{
            CAPABILITIES_ATTENUATE_V1, CAPABILITIES_READ_V1, CAPABILITIES_RECORD_BYTES_V1,
            capability_masks_from_v1, capability_masks_to_v1,
        };
        if !credential_custody::changed(pid) {
            return Err(-abi::errno::ENOSYS);
        }
        let [_, op, header, data, target, record] = args;
        let effect = Use::capability_access(op, header, data, record).ok_or(-abi::errno::EINVAL)?;
        let root = judged_root(pid);
        let target = u32::try_from(target).map_err(|_| -abi::errno::EINVAL)?;
        let mut raw = [0; CAPABILITIES_RECORD_BYTES_V1];
        if op == CAPABILITIES_ATTENUATE_V1 {
            read_current(SELF_NR, record, &mut raw)?;
        }
        self.update_subject(pid, root, effect, |state| {
            if target != 0 && target != state.pid_ns.local_tid(pid) {
                return Err(-abi::errno::EPERM);
            }
            if op == CAPABILITIES_READ_V1 {
                let held = state.user_ns.capabilities();
                raw = capability_masks_to_v1([held.effective, held.permitted, held.inheritable]);
            } else if op == CAPABILITIES_ATTENUATE_V1 {
                let [effective, permitted, inheritable] = capability_masks_from_v1(&raw);
                if !state.user_ns.attenuate(Caps {
                    effective,
                    permitted,
                    inheritable,
                }) {
                    return Err(-abi::errno::EPERM);
                }
            }
            Ok(())
        })?;
        if op == CAPABILITIES_READ_V1 {
            write_current(SELF_NR, record, &raw)?;
        }
        Ok(0)
    }
}

impl<R, G> Registry<R, G> {
    /// Read both outer credentials under one registry lock. A retired
    /// target cannot be replaced by an implicit initial subject.
    pub(crate) fn admit_signal(&self, caller: u32, target: u32) -> Result<(), isize> {
        let states = self.lock();
        let subject = |pid| match states.get(&pid) {
            Some(state) => Ok(state.creds),
            None if credential_custody::changed(pid) => {
                crate::proc::proc_group_exit_preclaimed_fail_stop()
            }
            None => Err(-abi::errno::ESRCH),
        };
        subject(caller)?
            .may_signal(subject(target)?)
            .then_some(())
            .ok_or(-abi::errno::EPERM)
    }

    /// Project only on request. A marked task must never regain the
    /// initial credentials because its registry row was missing.
    pub(crate) fn subject_credentials(&self, pid: u32, visible: bool) -> Credentials {
        if !credential_custody::changed(pid) {
            return Credentials::default();
        }
        let states = self.lock();
        let state = states
            .get(&pid)
            .unwrap_or_else(|| crate::proc::proc_group_exit_preclaimed_fail_stop());
        if visible {
            state.user_ns.ids(state.creds)
        } else {
            state.creds
        }
    }
}

impl<C, G, const WORDS: usize> Registry<State<C, WORDS>, G> {
    /// Admission and its effect always name the same row. In particular
    /// no credential or domain exchange can intervene between them.
    fn update_subject(
        &self,
        pid: u32,
        root: u64,
        effect: Use,
        update: impl FnOnce(&mut Task<State<C, WORDS>, G>) -> Result<(), isize>,
    ) -> Result<isize, isize> {
        let mut states = self.lock();
        let state = states.get_mut(&pid).ok_or(-abi::errno::ESRCH)?;
        admit_self_effect(pid, state, root, effect)?;
        update(state)?;
        Ok(0)
    }

    pub(crate) fn update_credentials(
        &self,
        pid: u32,
        user: bool,
        requested: IdUpdate,
    ) -> Result<isize, isize> {
        let effect = Use::IdentityUpdate {
            user,
            ids: requested,
        };
        self.update_subject(pid, judged_root(pid), effect, |state| {
            let requested = state.user_ns.outer_request(user, requested)?;
            let prior_scope = state.scope();
            if !state.creds.apply_update(user, requested) {
                return Err(-abi::errno::EPERM);
            }
            if state.scope() != prior_scope {
                crate::storage::boot_namespace::attachment_changed();
            }
            credential_custody::publish(pid, state.creds);
            Ok(())
        })
    }

    pub(crate) fn create_user_domain(&self, pid: u32) -> Result<isize, isize> {
        if !credential_custody::changed(pid) {
            return Err(-abi::errno::EPERM);
        }
        let root = judged_root(pid);
        // Every live task has a membership row from birth. Absence cannot
        // establish that no other thread is in the caller's group.
        let Some(single_thread) = thread_membership::is_single(pid) else {
            crate::proc::proc_group_exit_preclaimed_fail_stop();
        };
        if !single_thread {
            return Err(-abi::errno::EINVAL);
        }
        self.update_subject(pid, root, Use::CreateUserDomain, |state| {
            let user = state.prepare_user_domain()?;
            directory_context::detach_for_domain(&mut state.fs)?;
            state.user_ns = user;
            Ok(())
        })
    }
}
