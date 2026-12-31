//! Shared-root V2. One ticket per suspended parent thread, stored in
//! the child's generation-tagged group from Installing until exec/exit.
//! Sharing an address space never suffices to admit another group.
use super::*;

pub(super) const MAX_SIBLINGS: usize = 4;

impl LinuxForkChildRegistrationPolicyV1 {
    pub(super) fn sibling_issuer(self) -> Option<LinuxThreadLiveIdentityV1> {
        (self.address_space == LinuxForkChildAddressSpaceV1::SharedRootSiblingsV2)
            .then_some(self.parent)
    }
}

impl LinuxProcessGroupRecordV1 {
    fn issued_by(self, parent: LinuxProcessGroupRecordV1) -> bool {
        self.sibling_issuer.is_some_and(|issuer| {
            issuer.tgid == parent.leader_pid
                && issuer.group_authority_generation == parent.authority_generation
                && issuer.fence_epoch == parent.fence_epoch
                && self.execution_domain == parent.execution_domain
        })
    }

    pub(super) fn is_suspended_caller(self, thread: LinuxThreadRecordV1) -> bool {
        self.sibling_issuer == Some(LinuxProcessLifecycleRegistryV1::thread_identity(thread))
    }

    pub(super) fn sharing(self, inner: &LinuxProcessLifecycleRegistryInnerV1) -> bool {
        self.sibling_issuer.is_some() || inner.groups.iter().any(|g| g.issued_by(self))
    }
}

impl LinuxProcessLifecycleRegistryV1 {
    /// Validate the whole set at reservation, publication, ACK, admission,
    /// swap and retirement. A reservation requires a vacant ticket.
    pub(super) fn vfork_siblings_valid(
        &self,
        inner: &LinuxProcessLifecycleRegistryInnerV1,
        domain: LinuxExecutionDomainIdentityV1,
        caller: LinuxThreadLiveIdentityV1,
        child: Option<u32>,
    ) -> bool {
        use LinuxProcessLifecycleStateV1::*;
        let parent = inner.groups[pid_slot_v1(caller.tgid)];
        if !domain.is_valid()
            || parent.state != LiveOwned
            || parent.leader_pid != caller.tgid
            || parent.authority_generation != caller.group_authority_generation
            || parent.fence_epoch == 0
            || parent.fence_epoch != caller.fence_epoch
            || parent.execution_domain != domain
            || parent.sibling_issuer.is_some()
            || !self
                .validate_thread_locked(inner, caller)
                .is_ok_and(|t| t.execution_domain == domain)
        {
            return false;
        }
        let mut children = [0u32; MAX_SIBLINGS];
        let mut callers = [0u32; MAX_SIBLINGS];
        let mut count = 0;
        let mut issued_child = None;
        for (slot, group) in inner.groups.iter().enumerate() {
            if group.state == Vacant || slot == pid_slot_v1(caller.tgid) {
                continue;
            }
            if group.execution_domain != domain {
                if group.sibling_issuer.is_some_and(|t| t.tgid == caller.tgid) {
                    return false;
                }
                continue;
            }
            let Some(issuer) = group.sibling_issuer else {
                return false;
            };
            let leader = inner.threads[slot];
            if count == MAX_SIBLINGS
                || !group.issued_by(parent)
                || !is_dynamic_pid_v1(group.leader_pid)
                || pid_slot_v1(group.leader_pid) != slot
                || group.parent_pid != caller.tgid
                || group.authority_generation == 0
                || !matches!(group.state, Installing | LiveOwnedPendingAck | LiveOwned)
                || (group.state != LiveOwned && group.fence_epoch != 0)
                || callers[..count].contains(&issuer.pid)
                || !self
                    .validate_thread_locked(inner, issuer)
                    .is_ok_and(|t| t.execution_domain == domain)
                || group.state != leader.state
                || leader.tgid != group.leader_pid
                || leader.pid != group.leader_pid
                || leader.execution_domain != domain
                || leader.fence_epoch != group.fence_epoch
                || leader.registration_generation != group.authority_generation
                || leader.group_authority_generation != group.authority_generation
                || leader.installation_topology_sequence != group.installation_topology_sequence
                || leader.mechanism_generation != group.mechanism_generation
                || leader.mechanism_plan_digest != group.mechanism_plan_digest
            {
                return false;
            }
            if issuer == caller {
                issued_child = Some(group.leader_pid);
            }
            children[count] = group.leader_pid;
            callers[count] = issuer.pid;
            count += 1;
        }
        if issued_child != child || (child.is_none() && count == MAX_SIBLINGS) {
            return false;
        }
        for (slot, thread) in inner.threads.iter().enumerate() {
            if thread.state == Vacant {
                continue;
            }
            let in_parent = thread.tgid == parent.leader_pid;
            let in_children = children[..count].contains(&thread.tgid);
            if (thread.execution_domain == domain) != (in_parent || in_children) {
                return false;
            }
            if thread.execution_domain != domain {
                continue;
            }
            if thread.state == Quarantined
                || !is_dynamic_pid_v1(thread.pid)
                || pid_slot_v1(thread.pid) != slot
                || (in_children && thread.pid != thread.tgid)
                || (in_parent
                    && (thread.fence_epoch != parent.fence_epoch
                        || thread.group_authority_generation != parent.authority_generation))
            {
                return false;
            }
        }
        true
    }

    /// Include only the matching group generation and children which have
    /// not detached on exec. A recycled PID slot cannot transfer ownership.
    pub(super) fn quarantine_sharing_family(
        &self,
        inner: &mut LinuxProcessLifecycleRegistryInnerV1,
        tgid: u32,
    ) {
        let group = inner.groups[pid_slot_v1(tgid)];
        if group.leader_pid != tgid || group.state == LinuxProcessLifecycleStateV1::Vacant {
            return;
        }
        let parent = match group.sibling_issuer {
            Some(issuer) => {
                let issuer_group = inner.groups[pid_slot_v1(issuer.tgid)];
                if !group.issued_by(issuer_group) {
                    return;
                }
                issuer_group
            }
            None => group,
        };
        let mut shared = false;
        for slot in 0..inner.groups.len() {
            let candidate = inner.groups[slot];
            if candidate.issued_by(parent) {
                shared = true;
                self.quarantine_single_group_locked(inner, candidate.leader_pid);
            }
        }
        if shared {
            self.quarantine_single_group_locked(inner, parent.leader_pid);
        }
    }
}
