// Input copy and a point-in-time writable output probe precede IRQ/RES/CapTable
// custody. The probe does not pin the user mapping through publication.
struct InitialSchedulingAuthorityV1 {
    capability: Capability,
    resource: crate::cap::res_table::ResAuthoritySnapshotV1,
    namespace: abi::namespace::NamespaceId,
    pin: crate::proc::execution_address_identity::ProcExecutionAddressIdentityPinV1,
    authority: crate::cap::table::ExactCapabilityMutationAuthorityV1,
}
impl InitialSchedulingAuthorityV1 {
    fn capture(r: &abi::initial_image_activation::RequestV1) -> Result<Self, isize> {
        use abi::errno::EPERM;
        if !r.valid() {
            return Err(-EPERM);
        }
        let capability = r.root;
        let namespace = crate::namespace::binding_or_unbound(r.target_pid).pid;
        let requests = [crate::cap::table::ExactCapabilityMutationRequestV1::scoped(
            r.target_pid,
            capability,
            crate::cap::Rights::S.bits(),
            namespace,
            abi::capability::CapabilityDomain::PID,
        )];
        let authority = crate::cap::table::ExactCapabilityMutationAuthorityV1::capture(&requests)
            .ok_or(-EPERM)?;
        let resource = authority.authority_for(capability).ok_or(-EPERM)?;
        let identity =
            crate::proc::execution_address_identity::proc_execution_address_identity_for_pid(
                r.target_pid,
            )
            .ok_or(-EPERM)?;
        let pin =
            crate::proc::execution_address_identity::pin_proc_execution_address_identity_exact(
                identity,
            )
            .ok_or(-EPERM)?;
        let captured = Self {
            capability,
            resource,
            namespace,
            pin,
            authority,
        };
        if !captured.revalidate(r) {
            return Err(-EPERM);
        }
        Ok(captured)
    }
    fn revalidate(&self, r: &abi::initial_image_activation::RequestV1) -> bool {
        self.resource.meta.owner == r.target_pid
            && self.resource.meta.generation != 0
            && self.resource.incarnation != 0
            && self.pin.pid() == r.target_pid
            && self.pin.root() == r.target_root
            && self.pin.address_revision() == r.address_revision
            && crate::namespace::binding_or_unbound(r.target_pid).pid == self.namespace
            && self.pin.revalidate()
            && self.authority.revalidate_all()
            && crate::cap::verify_with_authority(&self.capability, self.resource)
    }
}

/// `None`: the request was refused only for a moment, before any claim; the
/// same svc runs again (`LifecycleAnswerV1`, 12-10). The receipt of an actual
/// publication is copied with interrupts masked under the activation's guard
/// and can neither wait nor repeat: it stays EFAULT.
fn sys_exo_initial_image_activate_v1(
    input: u64,
    input_len: u64,
    output: u64,
    output_len: u64,
    reserved4: u64,
    reserved5: u64,
) -> LifecycleAnswerV1 {
    use abi::initial_image_activation as a;
    if !lifecycle_exact_output_args_v1(
        output,
        output_len,
        a::RECEIPT_BYTES,
        &[reserved4, reserved5],
    ) || !lifecycle_ranges_disjoint_v1(input, a::REQUEST_BYTES, output, a::RECEIPT_BYTES)
    {
        return Some(-abi::errno::EINVAL);
    }
    let request = match copy_lifecycle_record_from_user_v1::<a::RequestV1>(
        input,
        input_len,
        a::REQUEST_BYTES,
        &[reserved4, reserved5],
    ) {
        Ok(r) if r.valid() => r,
        Ok(_) => return Some(-abi::errno::EINVAL),
        Err(answer) => return answer,
    };
    // Before any claim or queue effect, and before interrupts are masked: wait
    // for a writer of the caller's address space (`copy_unlocked_to_user`).
    if copy_unlocked_to_user(output, &[0; a::RECEIPT_BYTES]).is_err() {
        return Some(-abi::errno::EFAULT);
    }
    let Some(current) = crate::proc::current_pid() else {
        return Some(-abi::errno::EPERM);
    };
    // All result fields are explicitly unavailable until actual publication.
    let mut receipt = a::ReceiptV1 {
        version: a::VERSION,
        bytes: a::RECEIPT_BYTES as u16,
        status: 2,
        target_pid: request.target_pid,
        error: -abi::errno::EPERM as i32,
        transaction_generation: request.transaction_generation,
        mirror_generation: request.mirror_generation,
        core: 0,
        queue_depth: 0,
        target_root: 0,
        address_space_incarnation: 0,
        address_revision: 0,
        resource_incarnation: 0,
        reserved0: 0,
    };
    // Restored last on every return. No adapter is allowed to own this guard.
    let _irq = match crate::arch::aarch64::cpu::reversible_daif_mask() {
        Ok(v) => v,
        Err(_) => return Some(-abi::errno::EBUSY),
    };
    let captured = InitialSchedulingAuthorityV1::capture(&request);
    if let Ok(authority) = captured {
        let mut queue_prepare_error = None;
        let result = crate::sched::execution_lifecycle_syscall::publish_initial_activation_with(
            current,
            &request,
            |borrowed| {
                let guard = crate::sched::publish_dynamic_initial_queue_exact(
                    borrowed,
                    &_irq,
                    || authority.revalidate(&request),
                )
                .map_err(|error| {
                    queue_prepare_error = Some(error);
                    crate::sched::execution_lifecycle::ExecutionLifecycleCoreErrorV1::StateMismatch
                })?;
                Ok(guard)
            },
            |guard, completed| {
                let observation = guard.observation();
                guard.open_execution_infallible(completed);
                drop(guard); // queue -> selection -> PID, before Core/WIRE.
                observation
            },
        );
        match result {
            Ok((pid, depth)) => {
                receipt.status = 1;
                receipt.error = 0;
                receipt.target_pid = pid;
                receipt.core = crate::sched::current_core_id() as u32;
                receipt.queue_depth = u32::try_from(depth)
                    .unwrap_or_else(|_| crate::proc::proc_group_exit_preclaimed_fail_stop());
                receipt.target_root = authority.pin.root();
                receipt.address_revision = authority.pin.address_revision();
                receipt.address_space_incarnation = request.address_space_incarnation;
                receipt.resource_incarnation = authority.resource.incarnation;
            }
            Err((claimed, error)) => {
                receipt.status = if claimed { 3 } else { 2 };
                // Preserve the actual adapter branch without changing the
                // once claim, guards or retained Unknown failure posture.
                receipt.error = -queue_prepare_error
                    .map_or_else(|| error.errno(), |error| error.diagnostic_errno())
                    as i32;
            }
        }
    }
    if !receipt.valid() {
        return Some(-abi::errno::EIO);
    }
    if copy_bytes_to_user(output, lifecycle_record_bytes_v1(&receipt)).is_err() {
        return Some(-abi::errno::EFAULT); // actual publication is never replayable
    }
    Some(a::RECEIPT_BYTES as isize)
}
