// Exact old-image paging retirement. PID/RES terminal state is deliberately
// absent: all capabilities and the successor root remain live under one PID.

#[must_use = "retain old return tokens and execution exclusion through selector exchange"]
pub(crate) struct PreparedImagePagingRetirementV1 {
    state: Option<UserPageTableReclaimArmedStateV1>,
    returns: Option<UserAllocatorReturnBatchV1>,
    identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    incarnation: u64,
}

#[must_use = "detached old-image allocations must be returned exactly once"]
pub(crate) struct DetachedImagePagingRetirementV1 {
    state: Option<UserPageTableReclaimDetachedStateV1>,
    identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    incarnation: u64,
}

/// The only constructor follows completed descriptor/TLBI and exact typed
/// allocator returns. This value conveys no PID or successor-root authority.
pub(crate) struct ImagePagingRetirementCompletedV1 {
    identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    incarnation: u64,
    shootdown_sequence: u64,
}

impl ImagePagingRetirementCompletedV1 {
    pub(crate) fn matches_exact(
        &self,
        identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
        incarnation: u64,
    ) -> bool {
        self.identity == identity
            && self.incarnation == incarnation
            && incarnation != 0
            && self.shootdown_sequence != 0
    }
}

pub(crate) unsafe fn prepare_image_paging_retirement_exact(
    binding: UserPageTableAllocatorPreparedBindingV1,
    predecessor: &crate::proc::unpublished_generation::ImageReplacementPredecessorBindingV1<'_>,
    mutation: &dyn MappingMutationAuthority,
) -> Result<
    PreparedImagePagingRetirementV1,
    (
        MappingLeaseKernelError,
        UserPageTableAllocatorPreparedBindingV1,
    ),
> {
    let Some((old, _successor)) = predecessor.identities_exact() else {
        return Err((MappingLeaseKernelError::Busy, binding));
    };
    let Some((root, incarnation)) = binding.required_returns.exact_address_space_identity() else {
        return Err((MappingLeaseKernelError::Busy, binding));
    };
    if root != old.root() || binding.paging.plan.root_allocation_generation != old.root_generation()
    {
        return Err((MappingLeaseKernelError::Busy, binding));
    }
    let UserPageTableAllocatorPreparedBindingV1 {
        paging,
        required_returns,
    } = binding;
    let mut state = match unsafe {
        arm_reclaim_user_tables_and_bootinfo_state(
            paging,
            mutation,
            UserPageTableLeafValidationV1::InventoriedExact,
        )
    } {
        Ok(state) => state,
        Err((error, paging)) => {
            return Err((
                error,
                UserPageTableAllocatorPreparedBindingV1 {
                    paging,
                    required_returns,
                },
            ));
        }
    };
    // Ledger return reservations and physical root retirement remain owned.
    // Global pools must not remain locked while the common selector validates
    // the successor's live BootInfo/table allocations. Reacquisition below is
    // only access to these retained tokens, never new retirement admission.
    drop(state.page_pool.take());
    drop(state.block_pool.take());
    drop(state.l3_state.take());
    Ok(PreparedImagePagingRetirementV1 {
        state: Some(state),
        returns: Some(required_returns),
        identity: old,
        incarnation,
    })
}

impl PreparedImagePagingRetirementV1 {
    fn restore_pool_guards_infallible(&mut self) {
        let state = self
            .state
            .as_mut()
            .unwrap_or_else(|| paging_post_effect_ack_fail_stop());
        if state.l3_state.is_some()
            || state.block_pool.is_some()
            || state.page_pool.is_some()
            || state.physical_exec_retirement.is_none()
            || state.page_return_tokens.is_none()
        {
            paging_post_effect_ack_fail_stop();
        }
        let l3 = USERHI12_L3_STATE.lock();
        let plan = state
            .plan
            .as_ref()
            .unwrap_or_else(|| paging_post_effect_ack_fail_stop());
        if validate_userhi_l3_return_seal(
            &l3,
            &plan.userhi_l3_tables,
            self.identity.root(),
            self.identity.root_generation(),
        )
        .is_err()
        {
            core::mem::forget(l3);
            paging_post_effect_ack_fail_stop();
        }
        state.l3_state = Some(l3);
        state.block_pool = Some(USER_BLOCK_POOL.lock());
        state.page_pool = Some(USER_PAGE_POOL.lock());
    }

    pub(crate) fn detach_after_selector_infallible(
        mut self,
        retired: &crate::proc::unpublished_generation::RetiredExecutionImageV1,
        mutation: &dyn MappingMutationAuthority,
    ) -> DetachedImagePagingRetirementV1 {
        if !retired.validates_old_tuple(self.identity)
            || !mutation.permits_virtual_mutation(self.identity.root(), BOOTINFO_UVA, 4096)
            || self.returns.as_ref().is_none_or(|returns| {
                !returns.matches_address_space(self.identity.root(), self.incarnation)
            })
        {
            core::mem::forget(self);
            paging_post_effect_ack_fail_stop();
        }
        self.restore_pool_guards_infallible();
        let state = self
            .state
            .take()
            .unwrap_or_else(|| paging_post_effect_ack_fail_stop())
            .detach_descriptors_infallible(self.returns.take());
        DetachedImagePagingRetirementV1 {
            state: Some(state),
            identity: self.identity,
            incarnation: self.incarnation,
        }
    }
}

impl Drop for PreparedImagePagingRetirementV1 {
    fn drop(&mut self) {
        if self.state.is_some() {
            self.restore_pool_guards_infallible();
            self.state
                .take()
                .unwrap_or_else(|| paging_post_effect_ack_fail_stop())
                .abort();
        }
        drop(self.returns.take());
    }
}

impl DetachedImagePagingRetirementV1 {
    pub(crate) fn reclaim_infallible(mut self) -> ImagePagingRetirementCompletedV1 {
        let state = self
            .state
            .take()
            .unwrap_or_else(|| paging_post_effect_ack_fail_stop());
        let shootdown_sequence = state.final_shootdown_sequence;
        if shootdown_sequence == 0
            || state.plan.as_ref().is_none_or(|plan| {
                plan.context.root_phys() != self.identity.root()
                    || plan.root_allocation_generation != self.identity.root_generation()
            })
        {
            core::mem::forget(state);
            paging_post_effect_ack_fail_stop();
        }
        state.reclaim_physical_infallible();
        ImagePagingRetirementCompletedV1 {
            identity: self.identity,
            incarnation: self.incarnation,
            shootdown_sequence,
        }
    }
}

impl Drop for DetachedImagePagingRetirementV1 {
    fn drop(&mut self) {
        if self.state.is_some() {
            core::mem::forget(self.state.take());
            paging_post_effect_ack_fail_stop();
        }
    }
}
