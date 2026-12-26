struct ReservedBootstrapSpawnRequest<'a> {
    transport: SpawnRingEntryView<'a>,
    admission: abi::proc::BootstrapInitialImageAdmissionV1,
}

impl<'a> ReservedBootstrapSpawnRequest<'a> {
    fn new(
        kind: u32,
        flags: u32,
        seq: u64,
        trace_id: u64,
        payload: &'a [u8],
        admission: abi::proc::BootstrapInitialImageAdmissionV1,
    ) -> Self {
        Self {
            transport: SpawnRingEntryView {
                kind,
                flags,
                seq,
                trace_id,
                transport_endpoint_generation: None,
                payload,
            },
            admission,
        }
    }

    fn transport_view(&self) -> SpawnRingEntryView<'a> {
        self.transport
    }
}

enum InitialImageRequestV1<'a> {
    DynamicEndpoint(SpawnRingEntryView<'a>),
    ReservedBootstrap(ReservedBootstrapSpawnRequest<'a>),
}

enum InitialImageCreateRequestV1<'a> {
    DynamicEndpoint(
        uproc::InitialImageRegistrationInputV1<'a>,
        InitialImageCreateIntentV1,
    ),
    ReservedBootstrap(
        abi::proc::BootstrapInitialImageAdmissionV1,
        InitialImageCreateIntentV1,
    ),
}

impl InitialImageRequestV1<'_> {
    fn payload(&self) -> &[u8] {
        match self {
            Self::DynamicEndpoint(entry) => entry.payload,
            Self::ReservedBootstrap(request) => request.transport.payload,
        }
    }

    const fn class(&self) -> InitialImageRequestClassV1 {
        match self {
            Self::DynamicEndpoint(_) => InitialImageRequestClassV1::DynamicEndpoint,
            Self::ReservedBootstrap(_) => InitialImageRequestClassV1::ReservedBootstrap,
        }
    }

    const fn bootstrap_admission(&self) -> Option<abi::proc::BootstrapInitialImageAdmissionV1> {
        match self {
            Self::ReservedBootstrap(request) => Some(request.admission),
            Self::DynamicEndpoint(_) => None,
        }
    }
}

fn handle_spawn_request_v1(
    request: &mut ConsumerBoundSpawnRequest,
    boot_info_ptr: *const BootInfo,
    diag_state: &mut DiagGrantState,
    req_doorbell: Option<Capability>,
) -> SpawnResponsePacket {
    let seq = request.transport.transport_seq;
    let endpoint =
        match capture_initial_image_endpoint_request_v1(request, SPAWN_REQUEST_ABI_V1 as u16) {
            Ok(snapshot) => snapshot,
            Err(failure) => {
                return build_response_packet(seq, failure.status, failure.reason, 0, 0);
            }
        };
    let (entry, registration_context) = endpoint.into_request_parts();
    handle_spawn_request_v1_typed(
        InitialImageRequestV1::DynamicEndpoint(entry),
        entry,
        Some(registration_context),
        boot_info_ptr,
        diag_state,
        req_doorbell,
    )
}

fn handle_reserved_bootstrap_request_v1(
    request: ReservedBootstrapSpawnRequest<'_>,
    boot_info_ptr: *const BootInfo,
    diag_state: &mut DiagGrantState,
    req_doorbell: Option<Capability>,
) -> SpawnResponsePacket {
    let entry = request.transport_view();
    handle_spawn_request_v1_typed(
        InitialImageRequestV1::ReservedBootstrap(request),
        entry,
        None,
        boot_info_ptr,
        diag_state,
        req_doorbell,
    )
}

fn handle_spawn_request_v1_typed(
    request: InitialImageRequestV1<'_>,
    entry: SpawnRingEntryView<'_>,
    registration_context: Option<InitialImageEndpointRequestContextV1<'_>>,
    boot_info_ptr: *const BootInfo,
    diag_state: &mut DiagGrantState,
    req_doorbell: Option<Capability>,
) -> SpawnResponsePacket {
    let seq = entry.seq;
    create_diagnostic::mark(
        seq,
        libos_common::input_create_diagnostic::Frontier::RequestEntered,
    );
    let req = match validate_spawn_request_v1(request.payload()) {
        Ok(req) => req,
        Err(err) => {
            serial_println!(
                "[ORCH][SPAWN] reject seq={} reason=invalid err={:?}",
                seq,
                err
            );
            return build_response_packet(
                seq,
                SPAWN_RESP_STATUS_INVALID,
                SPAWN_REASON_BAD_REQUEST,
                0,
                0,
            );
        }
    };
    // V1 has no exact-image strict-sink GPU Admission. Deny this image before
    // creating a target rather than publishing a config-less GPU child.
    if hello_sink_admission::gpu_image_requires_v2(
        req.image_bytes(),
        linked_boot_kex(&VIRTIO_GPU_PROBE_KEX),
    ) {
        return build_response_packet(
            seq,
            SPAWN_RESP_STATUS_DENIED,
            SPAWN_REASON_POLICY_DENY,
            0,
            0,
        );
    }
    let runtime = req.header.runtime;
    let service_kind = req.header.sandbox.service_kind;
    if service_kind == SandboxServiceKind::AGENTWORKSPACEOS_BROKER {
        return build_response_packet(
            seq,
            SPAWN_RESP_STATUS_DENIED,
            SPAWN_REASON_POLICY_DENY,
            0,
            0,
        );
    }
    let flavor = spawn_flavor_for_request(service_kind, runtime);
    if request.class() == InitialImageRequestClassV1::ReservedBootstrap
        && reserved_pid_for_flavor(flavor).is_none()
    {
        serial_println!(
            "[ORCH][BOOT] reject seq={} reason=trusted_bootstrap_non_reserved action=fail_closed role=bootstrap_initial_image acceptance_eligible=0 direct_merge=0 release_proof=0",
            seq
        );
        return build_response_packet(
            seq,
            SPAWN_RESP_STATUS_DENIED,
            SPAWN_REASON_POLICY_DENY,
            0,
            0,
        );
    }
    let mut image_kind = req.header.image.kind;
    let mut image_bytes = req.image_bytes();
    let mut kex_from_user_elf = false;
    let mut embedded_kex_label: Option<&'static str> = None;
    let integrity_hash = if req.integrity_hash_bytes().is_empty() {
        None
    } else {
        Some(req.integrity_hash_bytes())
    };
    if image_kind == ImageKind::KEX && image_bytes.is_empty() {
        image_bytes = match service_kind {
            SandboxServiceKind::STORAGE => linked_boot_kex(&STORAGEOS_KEX),
            SandboxServiceKind::NETWORK => linked_boot_kex(&NETWORKOS_KEX),
            SandboxServiceKind::DIAGNOSTICS => linked_boot_kex(&DIAGNOSTICSOS_KEX),
            SandboxServiceKind::DISPLAY => display_image(),
            _ => &[],
        };
        embedded_kex_label = match service_kind {
            SandboxServiceKind::STORAGE => Some("storageos"),
            SandboxServiceKind::NETWORK => Some("networkos"),
            SandboxServiceKind::DIAGNOSTICS => Some("diagnosticsos"),
            SandboxServiceKind::DISPLAY => Some("displayos"),
            _ => None,
        };
        if image_bytes.is_empty() {
            serial_println!(
                "[ORCH][SPAWN] reject seq={} reason=missing_embedded_kex service={:?}",
                seq,
                service_kind
            );
            return build_response_packet(
                seq,
                SPAWN_RESP_STATUS_INVALID,
                SPAWN_REASON_BAD_IMAGE,
                0,
                0,
            );
        }
    }

    if image_kind != ImageKind::KEX && image_kind != ImageKind::ELF && image_kind != ImageKind::PE {
        serial_println!(
            "[ORCH][SPAWN] reject seq={} reason=bad_image kind={:?}",
            seq,
            image_kind
        );
        return build_response_packet(seq, SPAWN_RESP_STATUS_INVALID, SPAWN_REASON_BAD_IMAGE, 0, 0);
    }

    if let Err(failure) =
        enforce_direct_image_integrity_posture(flavor, image_kind, req.header.integrity.policy)
    {
        serial_println!(
            "[ORCH][SPAWN] reject seq={} reason=unsigned_user_image kind={:?}",
            seq,
            image_kind
        );
        return build_response_packet(seq, failure.status, failure.reason, 0, 0);
    }

    if is_user_flavor(flavor) && image_kind == ImageKind::PE {
        serial_println!(
            "[ORCH][KEXIMP] seq={} reject reason=user_pe_unsupported",
            seq
        );
        return build_response_packet(seq, SPAWN_RESP_STATUS_INVALID, SPAWN_REASON_BAD_IMAGE, 0, 0);
    }

    if image_kind == ImageKind::KEX {
        if req.header.domain.entry.kind != EntryKind::LIBOS {
            serial_println!(
                "[ORCH][SPAWN] reject seq={} reason=bad_entry kind={:?}",
                seq,
                req.header.domain.entry.kind
            );
            return build_response_packet(
                seq,
                SPAWN_RESP_STATUS_INVALID,
                SPAWN_REASON_BAD_REQUEST,
                0,
                0,
            );
        }
    } else if req.header.domain.entry.kind != EntryKind::NATIVE
        && req.header.domain.entry.kind != EntryKind::LIBOS
    {
        serial_println!(
            "[ORCH][SPAWN] reject seq={} reason=bad_entry kind={:?}",
            seq,
            req.header.domain.entry.kind
        );
        return build_response_packet(
            seq,
            SPAWN_RESP_STATUS_INVALID,
            SPAWN_REASON_BAD_REQUEST,
            0,
            0,
        );
    }

    if req.header.rootfs.kind != RootFsKind::NONE || req.header.rootfs.flags != 0 {
        serial_println!(
            "[ORCH][SPAWN] reject seq={} reason=bad_rootfs kind={:?}",
            seq,
            req.header.rootfs.kind
        );
        return build_response_packet(
            seq,
            SPAWN_RESP_STATUS_INVALID,
            SPAWN_REASON_BAD_REQUEST,
            0,
            0,
        );
    }

    if req.header.caps.flags != 0
        || req.header.sandbox.flags != 0
        || req.header.sandbox.reserved != 0
        || req.header.domain.flags != 0
    {
        serial_println!("[ORCH][SPAWN] reject seq={} reason=bad_flags", seq);
        return build_response_packet(
            seq,
            SPAWN_RESP_STATUS_INVALID,
            SPAWN_REASON_BAD_REQUEST,
            0,
            0,
        );
    }

    if req.mounts().next().is_some() {
        serial_println!("[ORCH][SPAWN] reject seq={} reason=unsupported", seq);
        return build_response_packet(
            seq,
            SPAWN_RESP_STATUS_INVALID,
            SPAWN_REASON_BAD_REQUEST,
            0,
            0,
        );
    }
    if req.event_rings().next().is_some() {
        serial_println!(
            "[ORCH][SPAWN] deny seq={} reason=event_ring_influence_unverified",
            seq
        );
        return build_response_packet(
            seq,
            SPAWN_RESP_STATUS_DENIED,
            SPAWN_REASON_POLICY_DENY,
            0,
            0,
        );
    }

    if !spawn_policy::runtime_allowed_for_service(service_kind, runtime) {
        serial_println!(
            "[ORCH][SPAWN] reject seq={} reason=bad_runtime runtime=0x{:x}",
            seq,
            runtime.0
        );
        return build_response_packet(
            seq,
            SPAWN_RESP_STATUS_DENIED,
            SPAWN_REASON_POLICY_DENY,
            0,
            0,
        );
    }

    if let Some(reserved_pid) = reserved_pid_for_flavor(flavor) {
        if reserved_cleanup_poisoned(flavor) {
            serial_println!(
                "[ORCH][SPAWN] reject seq={} flavor={} reason=cleanup_poisoned action=fail_closed role=spawn_abort_receipt acceptance_eligible=0 direct_merge=0 release_proof=0",
                seq,
                flavor.label()
            );
            return build_response_packet(
                seq,
                SPAWN_RESP_STATUS_ERROR,
                SPAWN_REASON_INTERNAL,
                0,
                0,
            );
        }
        match reserved_spawn_occupancy(flavor, reserved_pid) {
            Ok(ReservedSpawnOccupancy::Vacant) => {}
            Ok(ReservedSpawnOccupancy::Committed) => {
                serial_println!(
                    "[ORCH][SPAWN] skip committed flavor={} pid={}",
                    flavor.label(),
                    reserved_pid
                );
                log_spawn_audit(SpawnAuditInput {
                    seq,
                    runtime,
                    resp_status: SPAWN_RESP_STATUS_OK,
                    resp_reason: SPAWN_REASON_NONE,
                    resp_caps: reserved_pid,
                    budget_mem: req.header.budget.mem_bytes,
                    budget_cpu_weight: req.header.budget.cpu_weight,
                    flavor,
                    v3_meta: None,
                });
                return build_response_packet(
                    seq,
                    SPAWN_RESP_STATUS_OK,
                    SPAWN_REASON_NONE,
                    reserved_pid,
                    0,
                );
            }
            Ok(state) => {
                serial_println!(
                    "[ORCH][SPAWN] reject seq={} flavor={} pid={} reason=reserved_occupancy_{:?} action=fail_closed role=spawn_lifecycle acceptance_eligible=0 direct_merge=0 release_proof=0",
                    seq,
                    flavor.label(),
                    reserved_pid,
                    state
                );
                return build_response_packet(
                    seq,
                    SPAWN_RESP_STATUS_ERROR,
                    SPAWN_REASON_INTERNAL,
                    0,
                    0,
                );
            }
            Err(reason) => {
                serial_println!(
                    "[ORCH][SPAWN] reject seq={} flavor={} reason=authority_unavailable detail={} action=fail_closed role=spawn_lifecycle acceptance_eligible=0 direct_merge=0 release_proof=0",
                    seq,
                    flavor.label(),
                    reason
                );
                return build_response_packet(
                    seq,
                    SPAWN_RESP_STATUS_ERROR,
                    SPAWN_REASON_INTERNAL,
                    0,
                    0,
                );
            }
        }
    }

    // Temporarily prefer direct ELF load for user apps.
    // User ELF->KEX import path is kept for future optimization but can hit
    // platform-specific load restrictions under GTK4 workloads.
    let enable_user_elf_kex_import = false;
    let imported_user_elf_kex =
        if enable_user_elf_kex_import && is_user_flavor(flavor) && image_kind == ImageKind::ELF {
            let converted = match import_user_elf_to_kex_with_cas(
                seq,
                image_bytes,
                req.header.integrity.policy,
                integrity_hash,
            ) {
                Ok(bytes) => bytes,
                Err(err) => {
                    serial_println!("[ORCH][KEXIMP] seq={} reject err={:?}", seq, err);
                    return kex_import_failure_to_response(seq, err);
                }
            };
            Some(converted)
        } else {
            None
        };
    if let Some(buf) = imported_user_elf_kex.as_ref() {
        image_kind = ImageKind::KEX;
        image_bytes = buf.as_slice();
        kex_from_user_elf = true;
    }

    let mut plan = match if image_kind == ImageKind::KEX {
        build_spawn_plan_base(req.header.budget, service_kind, flavor)
    } else {
        build_spawn_plan(
            &req,
            service_kind,
            flavor,
            CapabilityPlanMode::RequestDriven,
        )
    } {
        Ok(plan) => plan,
        Err(failure) => {
            serial_println!(
                "[ORCH][SPAWN] plan build fail seq={} status={} reason={} kind=0x{:x} flavor={} image_kind={} budget_flags=0x{:x} cpu_max_usec={} caps_required={} caps_optional={} role=orchestrator_spawn_plan_builder acceptance_eligible=0 direct_merge=0 release_proof=0",
                seq,
                failure.status,
                failure.reason,
                service_kind.0,
                flavor.label(),
                image_kind.0,
                req.header.budget.flags,
                req.header.budget.cpu_max_usec,
                req.caps_required().count(),
                req.caps_optional().count()
            );
            log_spawn_audit(SpawnAuditInput {
                seq,
                runtime,
                resp_status: failure.status,
                resp_reason: failure.reason,
                resp_caps: 0,
                budget_mem: 0,
                budget_cpu_weight: 0,
                flavor,
                v3_meta: None,
            });
            return build_response_packet(seq, failure.status, failure.reason, 0, 0);
        }
    };

    if let Err(failure) = apply_namespace_hint_to_spawn_plan(seq, service_kind, &req, &mut plan) {
        log_spawn_audit(SpawnAuditInput {
            seq,
            runtime,
            resp_status: failure.status,
            resp_reason: failure.reason,
            resp_caps: 0,
            budget_mem: 0,
            budget_cpu_weight: 0,
            flavor,
            v3_meta: None,
        });
        rollback_plan_claims(seq, "namespace_hint", &mut plan);
        return build_response_packet(seq, failure.status, failure.reason, 0, 0);
    }

    let kex_view = if image_kind == ImageKind::KEX {
        if let Some(label) = embedded_kex_label {
            serial_println!(
                "[ORCH][SPAWN] seq={} using embedded kex service={} bytes={}",
                seq,
                label,
                image_bytes.len()
            );
        }
        let view = match ukex::parse_kex(image_bytes) {
            Ok(view) => view,
            Err(err) => {
                if matches!(err, ukex::KexError::BadSegment) {
                    if let Some(diag) = ukex::diagnose_bad_segment(image_bytes) {
                        serial_println!(
                            "[ORCH][SPAWN] seq={} kex bad-segment idx={} detail={} vaddr=0x{:x} memsz=0x{:x} filesz=0x{:x} fileoff=0x{:x} perm=0x{:x} kind={} align_log2={} flags=0x{:x} reserved=0x{:x}",
                            seq,
                            diag.index,
                            diag.detail,
                            diag.segment.vaddr,
                            diag.segment.memsz,
                            diag.segment.filesz,
                            diag.segment.fileoff,
                            diag.segment.perm,
                            diag.segment.kind,
                            diag.segment.align_log2,
                            diag.segment.flags,
                            diag.segment.reserved
                        );
                    }
                }
                serial_println!("[ORCH][SPAWN] seq={} kex parse err={:?}", seq, err);
                log_spawn_audit(SpawnAuditInput {
                    seq,
                    runtime,
                    resp_status: SPAWN_RESP_STATUS_INVALID,
                    resp_reason: SPAWN_REASON_BAD_IMAGE,
                    resp_caps: 0,
                    budget_mem: 0,
                    budget_cpu_weight: 0,
                    flavor,
                    v3_meta: None,
                });
                rollback_plan_claims(seq, "kex_parse", &mut plan);
                return build_response_packet(
                    seq,
                    SPAWN_RESP_STATUS_INVALID,
                    SPAWN_REASON_BAD_IMAGE,
                    0,
                    0,
                );
            }
        };
        let caps_required: alloc::vec::Vec<abi::spawn::CapSpecV1> = req.caps_required().collect();
        let caps_optional: alloc::vec::Vec<abi::spawn::CapSpecV1> = req.caps_optional().collect();
        let (kex_integrity_policy, kex_integrity_hash) = if kex_from_user_elf {
            (IntegrityPolicy::REQUIRE_HASH, None)
        } else {
            (req.header.integrity.policy, integrity_hash)
        };
        if let Err(failure) =
            apply_verified_kex_manifest_policy_caps(VerifiedKexManifestPolicyCapsInput {
                seq,
                kind: service_kind,
                caps_required: &caps_required,
                caps_optional: &caps_optional,
                kex: &view,
                integrity_policy: kex_integrity_policy,
                expected_hash: kex_integrity_hash,
                plan: &mut plan,
            })
        {
            log_spawn_audit(SpawnAuditInput {
                seq,
                runtime,
                resp_status: failure.status,
                resp_reason: failure.reason,
                resp_caps: 0,
                budget_mem: 0,
                budget_cpu_weight: 0,
                flavor,
                v3_meta: None,
            });
            rollback_plan_claims(seq, "kex_manifest", &mut plan);
            return build_response_packet(seq, failure.status, failure.reason, 0, 0);
        }
        plan.cap_count = (plan.plan.len() + plan.plan.optional_len()) as u32;
        Some(view)
    } else {
        None
    };

    if let Err(failure) =
        prepare_service_capability_plan_with(seq, service_kind, &mut plan, |plan| {
            resolve_service_grants_into_plan(
                diag_state,
                boot_info_ptr,
                flavor,
                req_doorbell,
                None,
                plan,
            )
            .map_err(|err| {
                serial_println!(
                    "[ORCH][SPAWN] seq={} service capability resolution failed flavor={} err={:?}",
                    seq,
                    flavor.label(),
                    err
                );
                if matches!(err, libos_common::Error::PermissionDenied) {
                    SpawnFailure::denied(SPAWN_REASON_POLICY_DENY)
                } else {
                    SpawnFailure::internal(SPAWN_REASON_INTERNAL)
                }
            })
        })
    {
        log_spawn_audit(SpawnAuditInput {
            seq,
            runtime,
            resp_status: failure.status,
            resp_reason: failure.reason,
            resp_caps: 0,
            budget_mem: 0,
            budget_cpu_weight: 0,
            flavor,
            v3_meta: None,
        });
        rollback_plan_claims(seq, "capability_plan", &mut plan);
        return build_response_packet(seq, failure.status, failure.reason, 0, 0);
    }

    if matches!(image_kind, ImageKind::ELF | ImageKind::PE) {
        if let Err(failure) =
            verify_raw_image_integrity(req.header.integrity.policy, image_bytes, integrity_hash)
        {
            rollback_plan_claims(seq, "resolved_image_integrity", &mut plan);
            return build_response_packet(seq, failure.status, failure.reason, 0, 0);
        }
    }
    let resolved_elf_snapshot = if image_kind == ImageKind::ELF {
        match uelf::resolve_linux_elf_snapshot(image_bytes, None) {
            Ok(snapshot) => Some(snapshot),
            Err(err) => {
                serial_println!(
                    "[ORCH][SPAWN] seq={} exact ELF snapshot resolution failed err={:?}",
                    seq,
                    err
                );
                rollback_plan_claims(seq, "elf_snapshot_resolve_v1", &mut plan);
                return build_response_packet(
                    seq,
                    SPAWN_RESP_STATUS_INVALID,
                    SPAWN_REASON_BAD_IMAGE,
                    0,
                    0,
                );
            }
        }
    } else {
        None
    };
    create_diagnostic::mark(
        seq,
        libos_common::input_create_diagnostic::Frontier::CreationPath,
    );
    let creation_path = match select_initial_image_creation_path_v1(&plan.plan, request.class()) {
        Ok(path) => path,
        Err(failure) => {
            rollback_plan_claims(seq, "initial_image_creation_path", &mut plan);
            return build_response_packet(seq, failure.status, failure.reason, 0, 0);
        }
    };
    let create_request = match (creation_path, request.class(), registration_context) {
        (
            InitialImageCreationPathV1::BootstrapReserved,
            InitialImageRequestClassV1::ReservedBootstrap,
            None,
        ) => match request.bootstrap_admission() {
            Some(admission) => match InitialImageCreateIntentV1::for_bootstrap(admission) {
                Ok(intent) => InitialImageCreateRequestV1::ReservedBootstrap(admission, intent),
                Err(_) => {
                    rollback_plan_claims(seq, "bootstrap_admission_invalid", &mut plan);
                    return build_response_packet(
                        seq,
                        SPAWN_RESP_STATUS_DENIED,
                        SPAWN_REASON_POLICY_DENY,
                        0,
                        0,
                    );
                }
            },
            None => {
                rollback_plan_claims(seq, "bootstrap_admission_missing", &mut plan);
                return build_response_packet(
                    seq,
                    SPAWN_RESP_STATUS_DENIED,
                    SPAWN_REASON_POLICY_DENY,
                    0,
                    0,
                );
            }
        },
        (
            InitialImageCreationPathV1::DynamicEndpoint,
            InitialImageRequestClassV1::DynamicEndpoint,
            Some(registration_context),
        ) => {
            let intent = InitialImageCreateIntentV1::for_dynamic_runtime(runtime);
            let admission_class = intent
                .dynamic_admission_class()
                .expect("dynamic runtime must select one exact admission class");
            match prepare_initial_image_registration_input_v1(
                registration_context,
                admission_class,
                image_kind,
                resolved_elf_snapshot.as_ref().map_or_else(
                    || {
                        libos_common::initial_image_registration::initial_image_resolved_bytes_digest_v1(
                            image_bytes,
                        )
                    },
                    uelf::ResolvedLinuxElfSnapshot::digest,
                ),
            ) {
                Ok(request) => InitialImageCreateRequestV1::DynamicEndpoint(request, intent),
                Err(failure) => {
                    rollback_plan_claims(seq, "initial_image_registration", &mut plan);
                    return build_response_packet(seq, failure.status, failure.reason, 0, 0);
                }
            }
        }
        _ => {
            rollback_plan_claims(seq, "initial_image_request_class_drift", &mut plan);
            return build_response_packet(
                seq,
                SPAWN_RESP_STATUS_DENIED,
                SPAWN_REASON_POLICY_DENY,
                0,
                0,
            );
        }
    };

    let bootinfo =
        match prepare_bootinfo_for_spawn(&mut plan.plan, flavor, req_doorbell, None, None, &[]) {
            Ok(bootinfo) => bootinfo,
            Err(_) => {
                rollback_plan_claims(seq, "bootinfo_prepare", &mut plan);
                return build_response_packet(
                    seq,
                    SPAWN_RESP_STATUS_ERROR,
                    SPAWN_REASON_INTERNAL,
                    0,
                    0,
                );
            }
        };

    plan.cap_count = (plan.plan.len() + plan.plan.optional_len()) as u32;

    create_diagnostic::mark(
        seq,
        libos_common::input_create_diagnostic::Frontier::CleanupCapacity,
    );
    let cleanup_capacity = match reserve_initial_image_cleanup_capacity_v1() {
        Ok(capacity) => capacity,
        Err(error) => {
            serial_println!(
                "[ORCH][SPAWN] seq={} cleanup capacity unavailable err={:?} action=reject_before_create role=cleanup_ledger acceptance_eligible=0 release_proof=0",
                seq,
                error
            );
            rollback_plan_claims(seq, "cleanup_capacity", &mut plan);
            return build_response_packet(
                seq,
                SPAWN_RESP_STATUS_ERROR,
                SPAWN_REASON_INTERNAL,
                0,
                0,
            );
        }
    };
    let task_slot = match reserve_spawn_task_slot_v1(seq) {
        Ok(slot) => slot,
        Err((status, reason)) => {
            rollback_plan_claims(seq, "sched_task_slot", &mut plan);
            log_spawn_audit(SpawnAuditInput {
                seq,
                runtime,
                resp_status: status,
                resp_reason: reason,
                resp_caps: 0,
                budget_mem: 0,
                budget_cpu_weight: 0,
                flavor,
                v3_meta: None,
            });
            return build_response_packet(seq, status, reason, 0, 0);
        }
    };
    let creating_owner = match create_with_spawn_stdout_sink(
        None,
        &SPAWN_STDOUT_SINK_ROUTE_POISONED,
        lc::sys_log_bind_strict,
        lc::sys_log_bind_serial,
        || {
            bootinfo.create_with(&plan.plan, |bootinfo| match create_request {
                InitialImageCreateRequestV1::DynamicEndpoint(request, intent) => {
                    create_diagnostic::mark(
                        seq,
                        libos_common::input_create_diagnostic::Frontier::IoosEntered,
                    );
                    uproc::create_initial_image_with_plan_tracked(
                        request,
                        &plan.plan,
                        bootinfo,
                        initial_image_cleanup_factory_v1(cleanup_capacity, intent),
                    )
                    .map_err(retire_initial_image_plan_create_error_v1)
                }
                InitialImageCreateRequestV1::ReservedBootstrap(admission, intent) => {
                    create_diagnostic::mark(
                        seq,
                        libos_common::input_create_diagnostic::Frontier::IoosEntered,
                    );
                    uproc::create_bootstrap_initial_image_with_plan_tracked(
                        admission,
                        &plan.plan,
                        bootinfo,
                        initial_image_cleanup_factory_v1(cleanup_capacity, intent),
                    )
                }
            })
        },
        |owner| {
            abort_creating_initial_image_fail_closed(seq, owner, "stdout_sink_restore_v1", flavor)
        },
    ) {
        Ok(owner) => owner,
        Err(err) => {
            if let SpawnCreateWithStdoutSinkError::Create { source, .. } = &err {
                create_diagnostic::failed(seq, *source);
            }
            serial_println!("[ORCH][SPAWN] seq={} create_env err={:?}", seq, err);
            log_spawn_audit(SpawnAuditInput {
                seq,
                runtime,
                resp_status: SPAWN_RESP_STATUS_ERROR,
                resp_reason: SPAWN_REASON_INTERNAL,
                resp_caps: 0,
                budget_mem: 0,
                budget_cpu_weight: 0,
                flavor,
                v3_meta: None,
            });
            rollback_plan_claims(seq, "create_env", &mut plan);
            return build_response_packet(
                seq,
                SPAWN_RESP_STATUS_ERROR,
                SPAWN_REASON_INTERNAL,
                0,
                0,
            );
        }
    };
    create_diagnostic::mark(
        seq,
        libos_common::input_create_diagnostic::Frontier::IoosReturned,
    );
    let creating_owner = match bind_initial_image_cleanup_custody_v1(
        seq,
        flavor,
        creating_owner,
        &mut plan,
    ) {
        Ok(owner) => owner,
        Err(error) => {
            serial_println!(
                "[ORCH][SPAWN] seq={} cleanup custody setup failed err={:?} action=abort_fail_closed role=cleanup_ledger acceptance_eligible=0 release_proof=0",
                seq,
                error
            );
            rollback_plan_claims(seq, "cleanup_custody_setup", &mut plan);
            return build_response_packet(
                seq,
                SPAWN_RESP_STATUS_ERROR,
                SPAWN_REASON_INTERNAL,
                0,
                0,
            );
        }
    };

    create_diagnostic::mark(
        seq,
        libos_common::input_create_diagnostic::Frontier::CleanupBound,
    );
    if let Some(view) = &kex_view {
        if let Err(err) = map_stack_for_spawn(creating_owner.proc(), view, flavor) {
            serial_println!("[ORCH][SPAWN] seq={} stack map err={:?}", seq, err);
            abort_creating_initial_image_fail_closed(seq, creating_owner, "stack_map", flavor);
            rollback_plan_claims(seq, "stack_map", &mut plan);
            log_spawn_audit(SpawnAuditInput {
                seq,
                runtime,
                resp_status: SPAWN_RESP_STATUS_ERROR,
                resp_reason: SPAWN_REASON_INTERNAL,
                resp_caps: 0,
                budget_mem: 0,
                budget_cpu_weight: 0,
                flavor,
                v3_meta: None,
            });
            return build_response_packet(
                seq,
                SPAWN_RESP_STATUS_ERROR,
                SPAWN_REASON_INTERNAL,
                0,
                0,
            );
        }
    }

    let stack_top = stack_top_for_spawn(flavor);
    create_diagnostic::mark(
        seq,
        libos_common::input_create_diagnostic::Frontier::ImageLoad,
    );
    let load_res = match image_kind {
        ImageKind::KEX => {
            let Some(view) = &kex_view else {
                abort_creating_initial_image_fail_closed(
                    seq,
                    creating_owner,
                    "kex_view_missing",
                    flavor,
                );
                rollback_plan_claims(seq, "kex_view_missing", &mut plan);
                return build_response_packet(
                    seq,
                    SPAWN_RESP_STATUS_INVALID,
                    SPAWN_REASON_BAD_IMAGE,
                    0,
                    0,
                );
            };
            let (kex_integrity_policy, kex_integrity_hash) = if kex_from_user_elf {
                (IntegrityPolicy::REQUIRE_HASH, None)
            } else {
                (req.header.integrity.policy, integrity_hash)
            };
            if runtime == RuntimeId::LINUX {
                let argv: alloc::vec::Vec<_> = req.argv().map(|arg| req.str_slice(arg)).collect();
                ukex::load_linux_kex_with_argv(
                    creating_owner.proc(),
                    view,
                    stack_top,
                    kex_integrity_policy,
                    kex_integrity_hash,
                    &argv,
                )
            } else {
                ukex::load_kex(
                    creating_owner.proc(),
                    view,
                    stack_top,
                    kex_integrity_policy,
                    kex_integrity_hash,
                )
            }
            .and_then(|()| {
                if flavor == SpawnFlavor::Display && runtime != RuntimeId::LINUX {
                    ukex::load_receipt::publish_loaded_rx(creating_owner.proc(), view, seq)?;
                }
                Ok(())
            })
        }
        ImageKind::ELF => {
            if let Err(failure) =
                verify_raw_image_integrity(req.header.integrity.policy, image_bytes, integrity_hash)
            {
                abort_creating_initial_image_fail_closed(
                    seq,
                    creating_owner,
                    "elf_integrity",
                    flavor,
                );
                rollback_plan_claims(seq, "elf_integrity", &mut plan);
                log_spawn_audit(SpawnAuditInput {
                    seq,
                    runtime,
                    resp_status: failure.status,
                    resp_reason: failure.reason,
                    resp_caps: 0,
                    budget_mem: plan.budget.mem_bytes,
                    budget_cpu_weight: plan.budget.cpu_weight,
                    flavor,
                    v3_meta: None,
                });
                return build_response_packet(seq, failure.status, failure.reason, 0, 0);
            }
            {
                let mut argv: alloc::vec::Vec<&str> = alloc::vec::Vec::new();
                for s in req.argv() {
                    let v = req.str_slice(s);
                    if !v.is_empty() {
                        argv.push(v);
                    }
                }
                if argv.is_empty() {
                    argv.push("posix");
                }
                let mut env: alloc::vec::Vec<&str> = alloc::vec::Vec::new();
                for s in req.env() {
                    let v = req.str_slice(s);
                    if !v.is_empty() {
                        env.push(v);
                    }
                }
                match resolved_elf_snapshot.as_ref() {
                    Some(snapshot) => uelf::LinuxStackLayout::for_target(
                        stack_top,
                        default_stack_pages_for_flavor(flavor),
                    )
                    .ok_or(libos_common::Error::InvalidArgument)
                    .and_then(|stack| {
                        uelf::load_linux_elf_snapshot_with_cwd(
                            creating_owner.proc(),
                            snapshot,
                            stack,
                            &argv,
                            &env,
                            None,
                        )
                    }),
                    None => Err(libos_common::Error::InvalidArgument),
                }
            }
        }
        ImageKind::PE => {
            if let Err(failure) =
                verify_raw_image_integrity(req.header.integrity.policy, image_bytes, integrity_hash)
            {
                abort_creating_initial_image_fail_closed(
                    seq,
                    creating_owner,
                    "pe_integrity",
                    flavor,
                );
                rollback_plan_claims(seq, "pe_integrity", &mut plan);
                log_spawn_audit(SpawnAuditInput {
                    seq,
                    runtime,
                    resp_status: failure.status,
                    resp_reason: failure.reason,
                    resp_caps: 0,
                    budget_mem: plan.budget.mem_bytes,
                    budget_cpu_weight: plan.budget.cpu_weight,
                    flavor,
                    v3_meta: None,
                });
                return build_response_packet(seq, failure.status, failure.reason, 0, 0);
            }
            upe::load_pe(creating_owner.proc(), image_bytes, stack_top)
        }
        _ => Err(libos_common::Error::InvalidArgument),
    };
    if let Err(err) = load_res {
        create_diagnostic::failed(seq, err);
        serial_println!("[ORCH][SPAWN] seq={} load_kex err={:?}", seq, err);
        abort_creating_initial_image_fail_closed(seq, creating_owner, "image_load", flavor);
        rollback_plan_claims(seq, "image_load", &mut plan);
        let reason = match err {
            libos_common::Error::PermissionDenied => SPAWN_REASON_BAD_INTEGRITY,
            _ => SPAWN_REASON_BAD_IMAGE,
        };
        let status = if reason == SPAWN_REASON_BAD_INTEGRITY {
            SPAWN_RESP_STATUS_DENIED
        } else {
            SPAWN_RESP_STATUS_INVALID
        };
        log_spawn_audit(SpawnAuditInput {
            seq,
            runtime,
            resp_status: status,
            resp_reason: reason,
            resp_caps: 0,
            budget_mem: plan.budget.mem_bytes,
            budget_cpu_weight: plan.budget.cpu_weight,
            flavor,
            v3_meta: None,
        });
        return build_response_packet(seq, status, reason, 0, 0);
    }

    let creating_pid = creating_owner.proc().pid();
    let prepared_owner = match create_diagnostic::step(
        Some(creating_pid),
        libos_common::input_create_diagnostic::Frontier::MarkPrepared,
        || creating_owner.mark_prepared(authority_now_ms()),
    ) {
        Ok(owner) => owner,
        Err(err) => {
            record_initial_image_unknown_outcome(seq, creating_pid, "mark_prepared", flavor);
            serial_println!(
                "[ORCH][SPAWN] seq={} initial image prepare failed pid={} err={:?} action=cleanup_ledger_retry role=initial_image_lifecycle acceptance_eligible=0 direct_merge=0 release_proof=0",
                seq,
                creating_pid,
                err
            );
            return build_response_packet(
                seq,
                SPAWN_RESP_STATUS_ERROR,
                SPAWN_REASON_INTERNAL,
                0,
                0,
            );
        }
    };
    create_diagnostic::mark(
        seq,
        libos_common::input_create_diagnostic::Frontier::SchedulerStage,
    );
    let staged_task = match task_slot.stage_exact(prepared_owner.proc().pid(), 3) {
        Ok(staged) => staged,
        Err(err) => {
            serial_println!(
                "[ORCH][SPAWN] seq={} reserved task slot stage failed pid={} err={} action=abort_fail_closed role=scheduler_admission acceptance_eligible=0 direct_merge=0 release_proof=0",
                seq,
                prepared_owner.proc().pid(),
                err.label()
            );
            abort_prepared_initial_image_fail_closed(
                seq,
                prepared_owner,
                "sched_stage_task",
                flavor,
            );
            rollback_plan_claims(seq, "sched_stage_task", &mut plan);
            log_spawn_audit(SpawnAuditInput {
                seq,
                runtime,
                resp_status: SPAWN_RESP_STATUS_ERROR,
                resp_reason: SPAWN_REASON_INTERNAL,
                resp_caps: 0,
                budget_mem: plan.budget.mem_bytes,
                budget_cpu_weight: plan.budget.cpu_weight,
                flavor,
                v3_meta: None,
            });
            return build_response_packet(
                seq,
                SPAWN_RESP_STATUS_ERROR,
                SPAWN_REASON_INTERNAL,
                0,
                0,
            );
        }
    };

    if let Some(binding) = prepared_owner.endpoint_bound_binding() {
        return match execution_lifecycle_production::begin_deferred_endpoint_bound_packet_v1(
            seq,
            runtime,
            flavor,
            None,
            prepared_owner,
            staged_task,
            plan,
            binding,
            None,
            None, // V1 has no exact-build stdout-sink probe admission.
            None, // Process IPC is admitted by the V2 exact-image request only.
            None, // GPU admission requires V2 exact-image/strict-sink custody.
            None, // GIO requires the V3 fixed ELF/argv and strict stdout owner.
            false,
        ) {
            Ok(packet) => packet,
            Err(mut rejected) => {
                let prepared_pid = rejected.prepared.proc().pid();
                serial_println!(
                    "[ORCH][SPAWN] seq={} lifecycle offer rejected pid={} error={:?} action=abort_fail_closed role=execution_lifecycle_v1 acceptance_eligible=0 release_proof=0",
                    seq,
                    prepared_pid,
                    rejected.error
                );
                abort_prepared_initial_image_fail_closed(
                    seq,
                    rejected.prepared,
                    "lifecycle_offer_submit",
                    flavor,
                );
                drop(rejected.staged_task);
                rollback_plan_claims(seq, "lifecycle_offer_submit", &mut rejected.plan);
                log_spawn_audit(SpawnAuditInput {
                    seq,
                    runtime,
                    resp_status: SPAWN_RESP_STATUS_ERROR,
                    resp_reason: SPAWN_REASON_INTERNAL,
                    resp_caps: 0,
                    budget_mem: rejected.plan.budget.mem_bytes,
                    budget_cpu_weight: rejected.plan.budget.cpu_weight,
                    flavor,
                    v3_meta: None,
                });
                build_response_packet(seq, SPAWN_RESP_STATUS_ERROR, SPAWN_REASON_INTERNAL, 0, 0)
            }
        };
    }

    create_diagnostic::mark(
        seq,
        libos_common::input_create_diagnostic::Frontier::AuthorityCommit,
    );
    if let Err(reason) = record_spawn_success_authority(
        flavor,
        prepared_owner.proc().pid(),
        plan.plan.namespace_config(),
    ) {
        let prepared_pid = prepared_owner.proc().pid();
        let registry_rollback = rollback_spawn_success_authority(flavor, prepared_pid);
        serial_println!(
            "[ORCH][SPAWN] seq={} authority commit failed pid={} flavor={} reason={} registry_rollback={} action=abort_fail_closed role=spawn_lifecycle acceptance_eligible=0 direct_merge=0 release_proof=0",
            seq,
            prepared_pid,
            flavor.label(),
            reason,
            u8::from(registry_rollback)
        );
        abort_prepared_initial_image_fail_closed(seq, prepared_owner, "authority_commit", flavor);
        rollback_plan_claims(seq, "authority_commit", &mut plan);
        log_spawn_audit(SpawnAuditInput {
            seq,
            runtime,
            resp_status: SPAWN_RESP_STATUS_ERROR,
            resp_reason: SPAWN_REASON_INTERNAL,
            resp_caps: 0,
            budget_mem: plan.budget.mem_bytes,
            budget_cpu_weight: plan.budget.cpu_weight,
            flavor,
            v3_meta: None,
        });
        return build_response_packet(seq, SPAWN_RESP_STATUS_ERROR, SPAWN_REASON_INTERNAL, 0, 0);
    }
    let bootstrap_publication = prepared_owner.bootstrap_delivery_epoch().is_some();
    create_diagnostic::mark(
        seq,
        libos_common::input_create_diagnostic::Frontier::BootstrapPublication,
    );
    let (proc_cap, mut plan) = if bootstrap_publication {
        let prepared_pid = prepared_owner.proc().pid();
        match commit_and_publish_bootstrap_spawn_exact_v1(
            prepared_owner,
            staged_task,
            plan,
            flavor,
            None,
        ) {
            Ok(published) => published,
            Err(error) => {
                let registry_rollback =
                    rollback_bootstrap_precommit_registry_with_v1(error, || {
                        rollback_spawn_success_authority(flavor, prepared_pid)
                    });
                serial_println!(
                    "[ORCH][SPAWN] seq={} Bootstrap publication stopped pid={} outcome={:?} registry_rollback={} acceptance_eligible=0 release_proof=0",
                    seq,
                    prepared_pid,
                    error,
                    u8::from(registry_rollback)
                );
                return build_response_packet(
                    seq,
                    SPAWN_RESP_STATUS_ERROR,
                    SPAWN_REASON_INTERNAL,
                    0,
                    0,
                );
            }
        }
    } else {
        let prepared_pid = prepared_owner.proc().pid();
        let committed_owner = match prepared_owner.commit_exact(
            &plan.plan,
            staged_task.identity(),
            None,
        ) {
            Ok(owner) => owner,
            Err(err) => {
                let registry_rollback = rollback_spawn_success_authority(flavor, prepared_pid);
                record_initial_image_unknown_outcome(
                    seq,
                    prepared_pid,
                    "kernel_creation_commit_and_policy_publish",
                    flavor,
                );
                serial_println!(
                    "[ORCH][SPAWN] seq={} kernel creation commit/policy publish failed pid={} err={:?} registry_rollback={} action=cleanup_ledger_retry role=spawn_lifecycle acceptance_eligible=0 direct_merge=0 release_proof=0",
                    seq,
                    prepared_pid,
                    err,
                    u8::from(registry_rollback)
                );
                return build_response_packet(
                    seq,
                    SPAWN_RESP_STATUS_ERROR,
                    SPAWN_REASON_INTERNAL,
                    0,
                    0,
                );
            }
        };
        // Reservation/affinity attachment targets only a committed process. The
        // staged task is still non-runnable here, so QoS becomes visible before
        // the first dispatch without mutating a CREATING/PREPARED transaction.
        let qos_receipt = match maybe_apply_qos_for_pid(flavor, committed_owner.proc().pid()) {
            Ok(receipt) => receipt,
            Err(err) => {
                let registry_rollback = rollback_spawn_success_authority(flavor, prepared_pid);
                serial_println!(
                    "[ORCH][SPAWN] seq={} exact QoS publication failed pid={} err={:?} registry_rollback={} action=cleanup_ledger_retry role=spawn_lifecycle acceptance_eligible=0 direct_merge=0 release_proof=0",
                    seq,
                    prepared_pid,
                    err,
                    u8::from(registry_rollback)
                );
                return build_response_packet(
                    seq,
                    SPAWN_RESP_STATUS_ERROR,
                    SPAWN_REASON_INTERNAL,
                    0,
                    0,
                );
            }
        };
        // Publish the child to the kernel scheduler only after both the
        // Orchestrator authority registry and the kernel creation transaction are
        // committed. Before this point every failure remains abortable.
        let scheduler_receipt = match staged_task.publish_exact() {
            Ok(receipt) => receipt,
            Err(err) => {
                let registry_rollback = rollback_spawn_success_authority(flavor, prepared_pid);
                serial_println!(
                    "[ORCH][SPAWN] seq={} exact scheduler publish failed pid={} err={:?} registry_rollback={} action=cleanup_ledger_retry role=spawn_lifecycle acceptance_eligible=0 direct_merge=0 release_proof=0",
                    seq,
                    prepared_pid,
                    err,
                    u8::from(registry_rollback)
                );
                return build_response_packet(
                    seq,
                    SPAWN_RESP_STATUS_ERROR,
                    SPAWN_REASON_INTERNAL,
                    0,
                    0,
                );
            }
        };
        create_diagnostic::mark(
            seq,
            libos_common::input_create_diagnostic::Frontier::SchedulerPublication,
        );
        let proc_cap = match committed_owner
            .publish_scheduler_active(scheduler_receipt, qos_receipt)
        {
            Ok(proc_cap) => proc_cap,
            Err(err) => {
                let registry_rollback = rollback_spawn_success_authority(flavor, prepared_pid);
                serial_println!(
                    "[ORCH][SPAWN] seq={} scheduler publication cleanup activation failed pid={} err={:?} registry_rollback={} action=cleanup_ledger_retry role=spawn_lifecycle acceptance_eligible=0 direct_merge=0 release_proof=0",
                    seq,
                    prepared_pid,
                    err,
                    u8::from(registry_rollback)
                );
                return build_response_packet(
                    seq,
                    SPAWN_RESP_STATUS_ERROR,
                    SPAWN_REASON_INTERNAL,
                    0,
                    0,
                );
            }
        };
        (proc_cap, plan)
    };
    record_user_namespaces(flavor, &plan.plan);
    let expected_claim_transition = if bootstrap_publication {
        FreshClaimCustodyTransitionV1::AlreadyTerminal
    } else {
        FreshClaimCustodyTransitionV1::Consumed
    };
    if plan.terminalize_fresh_claim_owners_on_success() != expected_claim_transition {
        claim_rollback_custody_state_fail_stop();
    }

    log_spawn_audit(SpawnAuditInput {
        seq,
        runtime,
        resp_status: SPAWN_RESP_STATUS_OK,
        resp_reason: SPAWN_REASON_NONE,
        resp_caps: plan.cap_count,
        budget_mem: plan.budget.mem_bytes,
        budget_cpu_weight: plan.budget.cpu_weight,
        flavor,
        v3_meta: None,
    });
    let packet = build_response_packet(
        seq,
        SPAWN_RESP_STATUS_OK,
        SPAWN_REASON_NONE,
        proc_cap.pid(),
        plan.cap_count,
    );
    if request.class() == InitialImageRequestClassV1::DynamicEndpoint {
        warmup_spawn_response(flavor, &packet);
    }
    packet
}
