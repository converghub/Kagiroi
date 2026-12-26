// Shared production creator body. The including module binds `kernel` to the
// production crate; the host harness substitutes only platform leaves.

fn sys_exo_create_bootstrap_initial_image(
    result_ptr: u64,
    result_len: u64,
    expected_reserved_pid_raw: u64,
    inputs_ptr: u64,
    inputs_len: u64,
    admission_ptr: u64,
) -> isize {
    use abi::errno::{EBUSY, EFAULT, EINVAL, EPERM};
    use abi::proc::BootstrapInitialImageAdmissionV1;

    let result_size = core::mem::size_of::<abi::proc::BootstrapInitialImageDeliveryV1>();
    let admission_size = core::mem::size_of::<BootstrapInitialImageAdmissionV1>();
    if expected_reserved_pid_raw > u64::from(u32::MAX)
        || result_ptr == 0
        || admission_ptr == 0
        || result_len != result_size as u64
        || !validate_user_range(result_ptr, result_size)
        || !validate_user_range(admission_ptr, admission_size)
    {
        return -EINVAL;
    }
    let mut raw = [0u8; core::mem::size_of::<BootstrapInitialImageAdmissionV1>()];
    // Before any pin or effect (`copy_unlocked_from_user`).
    if copy_unlocked_from_user(admission_ptr, &mut raw).is_err() {
        return -EFAULT;
    }
    let admission = unsafe {
        core::ptr::read_unaligned(raw.as_ptr().cast::<BootstrapInitialImageAdmissionV1>())
    };
    if abi::proc::validate_bootstrap_initial_image_admission_v1(&admission).is_err()
        || admission.expected_reserved_pid != expected_reserved_pid_raw as u32
    {
        return -EINVAL;
    }
    let Some(caller_pid) = kernel::proc::current_pid() else {
        return -EPERM;
    };
    if !bootstrap_initial_image_holder_is_exact(
        admission.holder_pid,
        admission.endpoint_lease.endpoint_pid,
        caller_pid,
    ) {
        return -EPERM;
    }

    // Hold the exact Kernel-minted endpoint authority generation across the
    // complete creation transaction. The target PID remains opaque libOS
    // policy; the Kernel checks only reserved-inventory shape and protection.
    let endpoint_res = kernel::cap::resid::ResId::new(admission.endpoint_lease.token.res_id);
    let endpoint_cap = admission.endpoint_lease.token;
    let Some(endpoint_authority) = kernel::RES_TABLE
        .authority_snapshot_of(endpoint_res)
        .filter(|authority| {
            authority.meta.owner == caller_pid
                && u64::from(authority.meta.generation) == admission.endpoint_lease.generation
                && kernel::cap::verify_with_authority(&endpoint_cap, *authority)
        })
    else {
        return -EPERM;
    };
    // Nothing is created yet: an exit elsewhere only means "ask again".
    let endpoint_pin =
        match kernel::RES_TABLE.pin_authority_unless_closed(endpoint_res, endpoint_authority) {
            Ok(pin) if pin.matches_authority_exact(endpoint_res, endpoint_authority) => pin,
            Err(true) => return -abi::errno::EAGAIN,
            Ok(_) | Err(false) => return -EBUSY,
        };

    let inputs = match read_initial_image_creation_inputs(inputs_ptr, inputs_len) {
        Ok(cfg) => cfg,
        Err(error) => return error,
    };
    let result_output = match kernel::arch::aarch64::usermode::copy::prepare_initial_image_output(
        result_ptr,
        result_size,
    ) {
        Ok(output) => output,
        Err(()) => return -abi::errno::EFAULT,
    };

    let result = sys_exo_create_initial_image(
        InitialImageCreateModeV1::BootstrapReserved {
            expected_reserved_pid: admission.expected_reserved_pid,
        },
        result_output,
        inputs,
    );
    drop(endpoint_pin);
    result
}

const fn bootstrap_initial_image_holder_is_exact(
    holder_pid: u32,
    endpoint_pid: u32,
    caller_pid: u32,
) -> bool {
    holder_pid == caller_pid && endpoint_pid == caller_pid
}

#[derive(Clone, Copy)]
enum InitialImageCreateModeV1 {
    BootstrapReserved { expected_reserved_pid: u32 },
    Dynamic(abi::proc::EnvCreateRequestV3),
}

const fn initial_image_v3_caller_endpoint_is_exact(
    initiator_pid: u32,
    endpoint_pid: u32,
    caller_pid: u32,
) -> bool {
    initiator_pid == caller_pid && endpoint_pid == caller_pid
}

fn sys_exo_create_env_v3(
    result_ptr: u64,
    result_len: u64,
    request_ptr: u64,
    request_len: u64,
    inputs_ptr: u64,
    inputs_len: u64,
) -> isize {
    use abi::proc::{EnvCreateRequestV3, EnvCreateResultV3};

    let result_size = core::mem::size_of::<EnvCreateResultV3>();
    let request_size = core::mem::size_of::<EnvCreateRequestV3>();
    if result_ptr == 0
        || request_ptr == 0
        || result_len != result_size as u64
        || request_len != request_size as u64
        || !validate_user_range(result_ptr, result_size)
        || !validate_user_range(request_ptr, request_size)
    {
        return -abi::errno::EINVAL;
    }

    // Copy the complete request exactly once before any Kernel mutation. The
    // retained production transaction, not this copyable descriptor, owns all
    // later transitions.
    let mut raw = [0u8; core::mem::size_of::<EnvCreateRequestV3>()];
    if copy_unlocked_from_user(request_ptr, &mut raw).is_err() {
        return -abi::errno::EINVAL;
    }
    let request = unsafe { core::ptr::read_unaligned(raw.as_ptr().cast::<EnvCreateRequestV3>()) };
    if abi::proc::validate_env_create_request_v3(&request).is_err() {
        return -abi::errno::EINVAL;
    }
    let Some(caller_pid) = kernel::proc::current_pid() else {
        return -abi::errno::EPERM;
    };
    // V3 endpoint identity is a protection boundary, not libOS policy: the
    // syscall caller may commit only its own retained registration endpoint.
    // A different PID cannot be named through a copyable request descriptor.
    if !initial_image_v3_caller_endpoint_is_exact(
        request.initiator_pid,
        request.endpoint_lease.endpoint_pid,
        caller_pid,
    ) {
        return -abi::errno::EPERM;
    }

    // Authenticate and pin the exact endpoint RES generation for the entire
    // Kernel creation transaction. Rebind/rotation cannot race between token
    // validation and publication of the retained creation binding.
    let endpoint_res = kernel::cap::resid::ResId::new(request.endpoint_lease.token.res_id);
    let endpoint_cap = request.endpoint_lease.token;
    let Some(endpoint_authority) = kernel::RES_TABLE
        .authority_snapshot_of(endpoint_res)
        .filter(|authority| {
            authority.meta.owner == caller_pid
                && u64::from(authority.meta.generation) == request.endpoint_lease.generation
                && kernel::cap::verify_with_authority(&endpoint_cap, *authority)
        })
    else {
        return -abi::errno::EPERM;
    };
    // Nothing is created yet: an exit elsewhere only means "ask again".
    let endpoint_pin =
        match kernel::RES_TABLE.pin_authority_unless_closed(endpoint_res, endpoint_authority) {
            Ok(pin) if pin.matches_authority_exact(endpoint_res, endpoint_authority) => pin,
            Err(true) => return -abi::errno::EAGAIN,
            Ok(_) | Err(false) => return -abi::errno::EBUSY,
        };

    let inputs = match read_initial_image_creation_inputs(inputs_ptr, inputs_len) {
        Ok(cfg) => cfg,
        Err(error) => return error,
    };
    if inputs.initial_export.is_some() {
        return -abi::errno::EOPNOTSUPP;
    }
    let result_output = match kernel::arch::aarch64::usermode::copy::prepare_initial_image_output(
        result_ptr,
        result_size,
    ) {
        Ok(output) => output,
        Err(()) => return -abi::errno::EFAULT,
    };

    let result = sys_exo_create_initial_image(
        InitialImageCreateModeV1::Dynamic(request),
        result_output,
        inputs,
    );
    drop(endpoint_pin);
    result
}

struct InitialImageCreationSnapshotV1 {
    namespace: abi::namespace::NamespaceConfig,
    bootinfo: alloc::vec::Vec<u8>,
    digest: abi::proof::Digest256,
    creation_input_digest: abi::proof::Digest256,
    initial_export: Option<abi::initial_image_export::InitialImageExportRequestV1>,
}

fn read_initial_image_creation_inputs(
    inputs_ptr: u64,
    inputs_len: u64,
) -> Result<InitialImageCreationSnapshotV1, isize> {
    use abi::proc::InitialImageCreationInputsV2;
    let required = core::mem::size_of::<InitialImageCreationInputsV2>();
    if inputs_ptr == 0
        || inputs_len != required as u64
        || !validate_user_range(inputs_ptr, required)
    {
        return Err(-abi::errno::EINVAL);
    }
    let mut raw = [0u8; core::mem::size_of::<InitialImageCreationInputsV2>()];
    copy_bytes_from_user(inputs_ptr, &mut raw).map_err(|_| -abi::errno::EINVAL)?;
    let inputs =
        unsafe { core::ptr::read_unaligned(raw.as_ptr().cast::<InitialImageCreationInputsV2>()) };
    if !inputs.is_structurally_valid() {
        return Err(-abi::errno::EINVAL);
    }
    let len = usize::try_from(inputs.bootinfo_len).map_err(|_| -abi::errno::EINVAL)?;
    if !validate_user_range(inputs.bootinfo_ptr, len) {
        return Err(-abi::errno::EINVAL);
    }
    let mut bootinfo = alloc::vec::Vec::new();
    bootinfo
        .try_reserve_exact(len)
        .map_err(|_| -abi::errno::ENOMEM)?;
    bootinfo.resize(len, 0);
    // Complete all caller reads before acquiring the detached output owner.
    // Output aliases and later caller mutations cannot change this snapshot.
    copy_bytes_from_user(inputs.bootinfo_ptr, &mut bootinfo).map_err(|_| -abi::errno::EFAULT)?;
    if !abi::proc::validate_initial_image_base_bootinfo_v2(
        &bootinfo,
        inputs.export_kind == abi::initial_image_export::INITIAL_IMAGE_EXPORT_BUNDLE_V1,
    ) {
        return Err(-abi::errno::EINVAL);
    }
    let header = unsafe {
        core::ptr::read_unaligned(bootinfo.as_ptr().cast::<abi::bootinfo::ExoAbiHeaderV1>())
    };
    if header.arch_id != abi::version::EXO_ABI_ARCH_AARCH64
        || abi::bootinfo::bootinfo_content_digest_v1(&bootinfo) != inputs.bootinfo_digest
    {
        return Err(-abi::errno::EINVAL);
    }
    Ok(InitialImageCreationSnapshotV1 {
        namespace: inputs.namespace,
        bootinfo,
        digest: inputs.bootinfo_digest,
        creation_input_digest: inputs.creation_input_digest().ok_or(-abi::errno::EINVAL)?,
        initial_export: (inputs.export_kind
            == abi::initial_image_export::INITIAL_IMAGE_EXPORT_BUNDLE_V1)
            .then_some(inputs.initial_export),
    })
}

type InitialImageResClaimCustodyV1 = kernel::cap::res_table::ResClaimPublicationCustodyV1<
    'static,
    { kernel::cap::res_table::RES_TABLE_SIZE },
>;

/// Close a creation that already published retained Proc/initial-image state,
/// but has not yet published its hidden root CapSlot or RES claims.
///
/// Dropping the guard-held hidden reservation first leaves CapTable state
/// byte-for-byte unchanged. The fresh root claim is then rolled back, while
/// the abort claim is published so the normal authenticated failure
/// transaction can consume it. Neither an idempotent old claim nor a stale
/// CapSlot can be deleted here.
fn close_failed_initial_image_publication(
    root_reservation: Option<kernel::cap::table::CapTableHiddenPublicationReservationV1>,
    result_output: kernel::memory::mapping_lease::InitialImageOutputMappingOwnerV1,
    root_claim: InitialImageResClaimCustodyV1,
    abort_claim: InitialImageResClaimCustodyV1,
    target_pid: u32,
    creator_pid: u32,
    abort_cap: kernel::cap::Capability,
    root: u64,
) {
    drop(root_reservation);
    drop(result_output);
    root_claim.rollback_capability_publication();
    abort_claim.complete_capability_publication();
    abort_or_quarantine_create_failure(target_pid, creator_pid, abort_cap, root);
}

fn initial_image_abort_authority(
    creator_pid: u32,
    pid: u32,
    root: u64,
    abort_cap: kernel::cap::Capability,
) -> abi::proc::EnvAbortCapabilityV1 {
    abi::proc::EnvAbortCapabilityV1 {
        version: abi::proc::ENV_ABORT_CAPABILITY_VERSION_V1,
        creator_pid,
        target_pid: pid,
        reserved0: 0,
        root,
        token: abort_cap,
    }
}

fn sys_exo_create_initial_image(
    mode: InitialImageCreateModeV1,
    mut result_output: kernel::memory::mapping_lease::InitialImageOutputMappingOwnerV1,
    inputs: InitialImageCreationSnapshotV1,
) -> isize {
    use abi::capability::CapabilityDomain;
    use abi::errno::{EBUSY, EINVAL, EPERM};
    use kernel::cap::Rights;
    use kernel::cap::resid::ResId;

    let Some(creator_pid) = kernel::proc::current_pid() else {
        return -EPERM;
    };
    let desired_reserved = match mode {
        InitialImageCreateModeV1::BootstrapReserved {
            expected_reserved_pid,
        } => Some(expected_reserved_pid),
        InitialImageCreateModeV1::Dynamic(_) => None,
    };
    let Some(unpublished_tables) = (unsafe { alloc_user_pagetables() }) else {
        return -EBUSY;
    };
    let tables = unpublished_tables.tables();
    let ns_cfg = inputs.namespace;
    let entry = kernel::proc::ProcEntry {
        cr3_phys: tables.l0_phys,
        entry: 0,
        stack: 0,
        l2_low_phys: tables.l2_low_phys,
        l2_userhi_phys: tables.l2_userhi_phys,
        l2_userhi13_phys: tables.l2_userhi13_phys,
        l2_private_phys: tables.l2_private_phys,
        creation_phase: abi::proc::ENV_CREATION_PHASE_CREATING,
        ..kernel::proc::ProcEntry::new()
    };
    let registration = match desired_reserved {
        Some(pid) => {
            kernel::proc::reserve_exact_initial_image_registration(pid, entry, unpublished_tables)
        }
        None => kernel::proc::reserve_dynamic_initial_image_registration(entry, unpublished_tables),
    };
    let mut registration = match registration {
        Ok(registration) => registration,
        Err(_) => {
            drop(result_output);
            return -EBUSY;
        }
    };
    let pid = registration.pid();
    let root_res = ResId::make(abi::proc::ENV_ROOT_RESOURCE_TYPE, pid);
    let root_rights = abi::proc::ENV_ROOT_CAPABILITY_RIGHTS_V1;
    let root_claim = match kernel::RES_TABLE.claim_with_publication_custody(root_res, pid) {
        Ok(claim) => claim,
        Err(_) => {
            drop(result_output);
            drop(registration);
            return -EBUSY;
        }
    };
    let Some(root_authority) = root_claim.newly_acquired_authority_exact(root_res, pid) else {
        // A fresh environment may never inherit an older same-owner RES
        // incarnation. Drop restores that pre-existing owner unchanged.
        drop(result_output);
        drop(root_claim);
        drop(registration);
        return -EBUSY;
    };
    let root_cap = kernel::cap::Capability {
        res_id: root_res.0,
        rights: root_rights,
        mac: kernel::cap::make_mac(root_res.0, root_rights),
    };
    if !kernel::cap::verify_with_authority(&root_cap, root_authority) {
        kernel::proc::proc_group_exit_preclaimed_fail_stop();
    }
    let abort_res = ResId::make(abi::proc::ENV_ABORT_RESOURCE_TYPE, pid);
    let abort_rights = Rights::A.bits();
    let abort_claim = if creator_pid == pid {
        None
    } else {
        kernel::RES_TABLE
            .claim_with_publication_custody(abort_res, creator_pid)
            .ok()
    };
    let Some(abort_claim) = abort_claim else {
        drop(result_output);
        drop(root_claim);
        drop(registration);
        return -EBUSY;
    };
    let Some(abort_authority) = abort_claim.newly_acquired_authority_exact(abort_res, creator_pid)
    else {
        // Same-owner idempotence is valid for an ordinary claim, but not for a
        // fresh initial-image transaction. Both custodians restore exactly.
        drop(result_output);
        drop(abort_claim);
        drop(root_claim);
        drop(registration);
        return -EBUSY;
    };
    let abort_cap = kernel::cap::Capability {
        res_id: abort_res.0,
        rights: abort_rights,
        mac: kernel::cap::make_mac(abort_res.0, abort_rights),
    };
    if !kernel::cap::verify_with_authority(&abort_cap, abort_authority) {
        kernel::proc::proc_group_exit_preclaimed_fail_stop();
    }
    let abort_generation = abort_authority.meta.generation;
    if registration
        .bind_creation_authority(creator_pid, abort_res.0, abort_generation)
        .is_err()
    {
        drop(result_output);
        drop(abort_claim);
        drop(root_claim);
        drop(registration);
        return -EBUSY;
    }
    let final_bytes = if let Some(request) = inputs.initial_export.as_ref() {
        if desired_reserved.is_none() {
            return -abi::errno::EOPNOTSUPP;
        }
        match registration.prepare_initial_export(
            creator_pid,
            &abort_claim,
            request,
            ns_cfg.pid,
            inputs.creation_input_digest,
            &inputs.bootinfo,
        ) {
            Ok(bytes) => bytes,
            Err(_) => return -EBUSY,
        }
    } else {
        inputs.bootinfo
    };
    let expected_content_digest = if inputs.initial_export.is_some() {
        abi::bootinfo::bootinfo_content_digest_v1(&final_bytes)
    } else {
        inputs.digest
    };
    const BOOTINFO_BLOCK_BYTES: usize = 0x20_0000;
    let Some(bootinfo_storage) =
        kernel::arch::aarch64::paging::alloc_user_bootinfo_block_2m_typed()
    else {
        return -EBUSY;
    };
    let bootinfo_content_len = final_bytes.len();
    let dst = kernel::arch::aarch64::phys_to_virt(bootinfo_storage.physical_start());
    unsafe {
        core::ptr::write_bytes(dst, 0, BOOTINFO_BLOCK_BYTES);
        core::ptr::copy_nonoverlapping(final_bytes.as_ptr(), dst, bootinfo_content_len);
    }
    let content_digest = match kernel::arch::aarch64::paging::unpublished_bootinfo_content_digest_v1(
        &bootinfo_storage,
        bootinfo_content_len,
    ) {
        Ok(digest) if digest == expected_content_digest => digest,
        Ok(_) => {
            bootinfo_storage.reclaim_exact();
            return -EINVAL;
        }
        Err(_) => {
            bootinfo_storage.reclaim_exact();
            return -EBUSY;
        }
    };
    let seal_result = match registration.unpublished_user_tables_mut() {
        Ok(owner) => {
            owner.seal_bootinfo_exact(pid, bootinfo_storage, bootinfo_content_len, content_digest)
        }
        Err(_) => Err((
            kernel::proc::bootinfo_seal::BootInfoSealRejectV1::InvalidIdentity,
            bootinfo_storage,
        )),
    };
    if let Err((_error, bootinfo_storage)) = seal_result {
        bootinfo_storage.reclaim_exact();
        return -EBUSY;
    }
    if registration
        .capture_readonly_cap_commitment(inputs.digest)
        .is_err()
    {
        return -EBUSY;
    }
    let (bootstrap_binding, dynamic_binding, dynamic_address_space_incarnation) = match mode {
        InitialImageCreateModeV1::BootstrapReserved { .. } => {
            let binding =
                match kernel::proc::initial_image::install_delivered_bootstrap_initial_image(
                    registration,
                    creator_pid,
                    abort_authority,
                    &abort_claim,
                ) {
                    Ok(binding) => binding,
                    Err(_) => {
                        drop(abort_claim);
                        drop(root_claim);
                        return -EBUSY;
                    }
                };
            if binding.seal_generation == 0
                || binding.seal_generation
                    > abi::proc::BOOTSTRAP_INITIAL_IMAGE_DELIVERY_EPOCH_MAX_V1
            {
                kernel::proc::proc_group_exit_preclaimed_fail_stop();
            }
            (Some(binding), None, None)
        }
        InitialImageCreateModeV1::Dynamic(request) => {
            let intent = kernel::proc::initial_image::DynamicInitialImageIntentV1 {
                admission_class: request.flags,
                initiator_pid: request.initiator_pid,
                endpoint_pid: request.endpoint_lease.endpoint_pid,
                endpoint_binding_generation: request.endpoint_lease.generation,
                registration_nonce: request.registration_nonce,
                registration_digest: request.registration_digest,
            };
            match kernel::proc::initial_image::install_dynamic_initial_image(registration, intent) {
                Ok(binding) => {
                    let Some((observed_root, incarnation)) =
                        kernel::memory::mapping_lease::execution_address_identity_for_pid(pid)
                    else {
                        close_failed_initial_image_publication(
                            None,
                            result_output,
                            root_claim,
                            abort_claim,
                            pid,
                            creator_pid,
                            abort_cap,
                            entry.cr3_phys,
                        );
                        return -EBUSY;
                    };
                    if observed_root != entry.cr3_phys || incarnation == 0 {
                        close_failed_initial_image_publication(
                            None,
                            result_output,
                            root_claim,
                            abort_claim,
                            pid,
                            creator_pid,
                            abort_cap,
                            entry.cr3_phys,
                        );
                        return -EBUSY;
                    }
                    (None, Some(binding), Some(incarnation))
                }
                Err(_) => {
                    drop(abort_claim);
                    drop(root_claim);
                    return -EBUSY;
                }
            }
        }
    };

    // Proc becomes visible for the first time only in the install above,
    // already CREATING with its exact address pin and non-Copy custody.
    if kernel::namespace::assign(pid, ns_cfg).is_err() {
        close_failed_initial_image_publication(
            None,
            result_output,
            root_claim,
            abort_claim,
            pid,
            creator_pid,
            abort_cap,
            entry.cr3_phys,
        );
        return -EBUSY;
    }
    if !kernel::proc::is_reserved_pid(pid) && creator_pid != pid {
        kernel::log::inherit_route(creator_pid, pid);
    }
    kernel::sched::config::init_pid(pid);
    let binding = kernel::namespace::binding_or_unbound(pid);
    // Reacquire and validate the exact output owner before CAP_TABLES. No
    // global mapping mutex was retained across input copy or child creation.
    if result_output.arm_commit().is_err() {
        close_failed_initial_image_publication(
            None,
            result_output,
            root_claim,
            abort_claim,
            pid,
            creator_pid,
            abort_cap,
            entry.cr3_phys,
        );
        return -EINVAL;
    }
    let root_reservation = match kernel::cap::table::reserve_hidden_publication(
        pid,
        root_cap,
        binding.pid,
        CapabilityDomain::PID,
        true,
    ) {
        Ok(reservation) => reservation,
        Err(_) => {
            close_failed_initial_image_publication(
                None,
                result_output,
                root_claim,
                abort_claim,
                pid,
                creator_pid,
                abort_cap,
                entry.cr3_phys,
            );
            return -EBUSY;
        }
    };
    let authority = initial_image_abort_authority(creator_pid, pid, entry.cr3_phys, abort_cap);
    let (delivery, raw_return) = match mode {
        InitialImageCreateModeV1::BootstrapReserved { .. } => {
            let Some(binding) = bootstrap_binding else {
                kernel::proc::proc_group_exit_preclaimed_fail_stop();
            };
            let result = abi::proc::BootstrapInitialImageResultV1 {
                version: abi::proc::BOOTSTRAP_INITIAL_IMAGE_RESULT_VERSION_V1,
                pid,
                root: root_cap,
                abort: authority,
            };
            let delivered = abi::proc::BootstrapInitialImageDeliveryV1 {
                version: abi::proc::BOOTSTRAP_INITIAL_IMAGE_DELIVERY_VERSION_V1,
                size: abi::proc::BOOTSTRAP_INITIAL_IMAGE_DELIVERY_SIZE_V1,
                reserved0: 0,
                delivery_epoch: binding.seal_generation,
                result,
            };
            if abi::proc::validate_bootstrap_initial_image_delivery_v1(
                &delivered,
                binding.seal_generation,
                creator_pid,
                pid,
            )
            .is_err()
            {
                kernel::proc::proc_group_exit_preclaimed_fail_stop();
            }
            let raw_return = match isize::try_from(binding.seal_generation) {
                Ok(epoch) if epoch > 0 => epoch,
                _ => kernel::proc::proc_group_exit_preclaimed_fail_stop(),
            };
            let bytes = unsafe {
                core::slice::from_raw_parts(
                    (&delivered as *const abi::proc::BootstrapInitialImageDeliveryV1).cast::<u8>(),
                    core::mem::size_of::<abi::proc::BootstrapInitialImageDeliveryV1>(),
                )
            };
            (result_output.copy_exact(bytes), raw_return)
        }
        InitialImageCreateModeV1::Dynamic(request) => {
            let Some(binding) = dynamic_binding else {
                kernel::proc::proc_group_exit_preclaimed_fail_stop();
            };
            let result = abi::proc::EnvCreateResultV3 {
                version: abi::proc::ENV_CREATE_RESULT_VERSION_V3,
                size: abi::proc::ENV_CREATE_RESULT_SIZE_V3,
                flags: request.flags,
                pid,
                reserved0: 0,
                root: root_cap,
                abort: authority,
                binding,
                address_space_incarnation: dynamic_address_space_incarnation
                    .unwrap_or_else(|| kernel::proc::proc_group_exit_preclaimed_fail_stop()),
            };
            if abi::proc::validate_env_create_result_v3(&request, &result).is_err() {
                close_failed_initial_image_publication(
                    Some(root_reservation),
                    result_output,
                    root_claim,
                    abort_claim,
                    pid,
                    creator_pid,
                    abort_cap,
                    entry.cr3_phys,
                );
                return -EBUSY;
            }
            let bytes = unsafe {
                core::slice::from_raw_parts(
                    (&result as *const abi::proc::EnvCreateResultV3).cast::<u8>(),
                    core::mem::size_of::<abi::proc::EnvCreateResultV3>(),
                )
            };
            (result_output.copy_exact(bytes), pid as isize)
        }
    };
    if delivery.is_err() {
        close_failed_initial_image_publication(
            Some(root_reservation),
            result_output,
            root_claim,
            abort_claim,
            pid,
            creator_pid,
            abort_cap,
            entry.cr3_phys,
        );
        return -EINVAL;
    }
    // The fixed-size output was prefaulted by the public entrypoint and copied
    // without fault while the root slot remained hidden. Publish that slot and
    // complete the target-owned root RES under the same CAP_TABLES guard, then
    // release the creator-owned abort fence. No recoverable commit-conflict
    // suffix exists: invariant loss in this infallible frontier is fail-stop.
    root_reservation.commit_infallible_with_resource_claim(root_claim);
    abort_claim.complete_capability_publication();
    raw_return
}
