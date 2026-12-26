// Same-fullPID image replacement. This file shares the actual context mutex,
// revision ledger and move-only cohort owner with the ordinary context paths.
use super::context_snapshot_core::ContextImagePrepareError;

#[must_use = "retain the actual context writer through new resident install"]
pub(crate) struct PreparedAarchImageContextReplacementV1 {
    old: Option<AarchContextGenerationCohortCustodyV1>,
    successor: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    contexts: MutexGuard<'static, [UserContext; crate::proc::MAX_ENVS]>,
    writer: Option<ContextTerminalRevisionWriterV1>,
    previous: UserContext,
    next: UserContext,
    materialized: bool,
    committed: bool,
}

impl PreparedAarchImageContextReplacementV1 {
    pub(crate) const fn new_identity_exact(
        &self,
    ) -> crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1 {
        self.successor
    }


    pub(crate) fn materialize_hidden_infallible(&mut self) {
        let pid = self.successor.full_pid();
        let context = &mut self.contexts[crate::proc::pid_index(pid)];
        if self.committed
            || self.materialized
            || self.writer.is_none()
            || !context.is_valid_for(pid)
        {
            context_terminal_fail_stop();
        }
        *context = self.next;
        self.materialized = true;
    }

    /// The saved payload and revision writer stay private until after the
    /// common selector and new resident ownership have both been installed.
    pub(crate) fn commit_owner_after_selector_infallible(
        &mut self,
    ) -> AarchContextGenerationCohortCustodyV1 {
        if self.committed || !self.materialized {
            context_terminal_fail_stop();
        }
        let mut owner = self
            .old
            .take()
            .unwrap_or_else(|| context_terminal_fail_stop());
        owner.identity = self.successor;
        owner.phase = AarchContextGenerationCohortPhaseV1::VisibleRetained;
        self.committed = true;
        owner
    }

    pub(crate) fn rollback_before_selector(mut self) -> AarchContextGenerationCohortCustodyV1 {
        self.rollback_owner_before_selector()
    }

    pub(crate) fn rollback_owner_before_selector(
        &mut self,
    ) -> AarchContextGenerationCohortCustodyV1 {
        if self.committed {
            context_terminal_fail_stop();
        }
        let pid = self.successor.full_pid();
        if self.writer.is_none() || self.contexts[crate::proc::pid_index(pid)].owner_pid != pid {
            context_terminal_fail_stop();
        }
        if self.materialized {
            self.contexts[crate::proc::pid_index(pid)] = self.previous;
        }
        let owner = self
            .old
            .take()
            .unwrap_or_else(|| context_terminal_fail_stop());
        self.committed = true;
        // An aborted writer preserves the old revision and is released while
        // the mutex still protects the restored payload.
        self.successor = owner.identity;
        self.materialized = false;
        owner
    }
}

impl Drop for PreparedAarchImageContextReplacementV1 {
    fn drop(&mut self) {
        if !self.committed {
            core::mem::forget(self.old.take());
            core::mem::forget(self.writer.take());
            context_terminal_fail_stop();
        }
        if let Some(writer) = self.writer.take() {
            let pid = self.successor.full_pid();
            if !self.contexts[crate::proc::pid_index(pid)].is_valid_for(pid) {
                core::mem::forget(writer);
                context_terminal_fail_stop();
            }
            if self.materialized {
                writer.commit();
            } else {
                drop(writer);
            }
        }
    }
}

impl AarchContextGenerationCohortCustodyV1 {
    pub(crate) fn prepare_image_replacement(
        self,
        binding: &crate::proc::unpublished_generation::ImageRuntimeBindingV1<'_>,
        entry: u64,
        stack: u64,
    ) -> Result<PreparedAarchImageContextReplacementV1, (Self, ContextImagePrepareError)> {
        let Some((old, successor)) = binding.identities_exact() else {
            return Err((self, ContextImagePrepareError::Rejected));
        };
        if !self.armed
            || binding.is_shared() != (self.phase == AarchContextGenerationCohortPhaseV1::SharedMember)
            || !matches!(self.phase,AarchContextGenerationCohortPhaseV1::VisibleRetained|AarchContextGenerationCohortPhaseV1::SharedMember)
            || self.identity != old
            || entry == 0
            || entry & 3 != 0
            || stack == 0
            || stack & 15 != 0
        {
            return Err((self, ContextImagePrepareError::Rejected));
        }
        let pid = old.full_pid();
        let (contexts, writer) = match USER_CONTEXT_REVISIONS.prepare_image_write(
            &USER_CONTEXTS,
            crate::proc::pid_index(pid),
            pid,
            |context| context.is_valid_for(pid),
        ) {
            Ok(held) => held,
            Err(reason) => return Err((self, reason)),
        };
        let previous = contexts[crate::proc::pid_index(old.full_pid())];
        let mut next = UserContext::empty();
        next.owner_pid = old.full_pid();
        next.generation_phase = CONTEXT_GENERATION_ACTIVE;
        next.valid = true;
        next.elr_el1 = entry;
        next.sp_el0 = stack;
        next.spsr_el1 = user_spsr_default();
        // TLS, all integer and FP registers, FPCR/FPSR start at their defined
        // fresh-image values. In particular x0 is not an exec return value.
        let prepared = PreparedAarchImageContextReplacementV1 {
            old: Some(self),
            successor,
            contexts,
            writer: Some(writer),
            previous,
            next,
            materialized: false,
            committed: false,
        };
        if binding.identities_exact() != Some((old, successor)) {
            return Err((prepared.rollback_before_selector(), ContextImagePrepareError::Rejected));
        }
        Ok(prepared)
    }
}
