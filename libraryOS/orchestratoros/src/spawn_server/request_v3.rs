fn handle_spawn_request_v3(
    request: &mut ConsumerBoundSpawnRequest,
    boot_info_ptr: *const BootInfo,
    diag_state: &mut DiagGrantState,
    req_doorbell: Option<Capability>,
    stdout_sink_binding: Option<SpawnStdoutSinkBinding>,
) -> SpawnResponsePacket {
    let seq = request.transport.transport_seq;
    let trace_id = request.transport.trace_id;
    let transport_owner = abi::spawn::spawn_ring_entry_owner(request.transport.flags);
    let endpoint_snapshot =
        match capture_initial_image_endpoint_request_v1(request, SPAWN_REQUEST_ABI_V3 as u16) {
            Ok(snapshot) => snapshot,
            Err(failure) => {
                return build_response_packet(seq, failure.status, failure.reason, 0, 0);
            }
        };
    let req = match validate_spawn_request_v3(endpoint_snapshot.payload()) {
        Ok(req) => req,
        Err(err) => {
            serial_println!(
                "[ORCH][SPAWN] reject seq={} reason=invalid_v3 err={:?}",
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
    let registration_context = endpoint_snapshot.into_registration_context();
    let cold = match tracked_sink_admission::cold(
        &registration_context,
        transport_owner,
        stdout_sink_binding,
    ) {
        Ok(v) => v,
        Err(()) => {
            return build_response_packet(
                seq,
                SPAWN_RESP_STATUS_DENIED,
                SPAWN_REASON_POLICY_DENY,
                0,
                0,
            );
        }
    };
    #[cfg(feature = "gtk-cold-search119")]
    let cold_trace = cold
        .as_ref()
        .and_then(|(admission, _)| admission.cold_pair());
    #[cfg(feature = "gtk-cold-search119")]
    if cold_trace.is_some() {
        retirement_observation::configure_candidate(seq);
    }
    let gio_admission = if gio_probe::candidate(&req) {
        match gio_probe::admit(
            &registration_context,
            transport_owner,
            stdout_sink_binding,
            ioos::elf::read_kernel_rootfs_only_file,
        ) {
            Ok(admission) => Some(tracked_sink_admission::Admission::Gio(admission)),
            Err(_) => {
                return build_response_packet(
                    seq,
                    SPAWN_RESP_STATUS_DENIED,
                    SPAWN_REASON_POLICY_DENY,
                    0,
                    0,
                );
            }
        }
    } else {
        None
    };
    let audit_meta = match if cold.is_some() {
        // All original V3 bytes were matched to the sole strict GTK recipe.
        Ok(SpawnAuditV3Meta {
            runtime_profile: req.header.runtime_profile.0,
            wayland_flags: req.header.wayland.flags,
            dbus_flags: req.header.dbus.flags,
            portal_flags: req.header.portal.flags,
            ime_flags: req.header.ime.flags,
            wayland_app_id_len: req.str_slice(req.header.wayland.app_id).len() as u32,
            ime_method_len: req.str_slice(req.header.ime.method).len() as u32,
            package_store: req.header.package_ref.store_kind,
            package_app_id_len: req.str_slice(req.header.package_ref.app_id).len() as u32,
            package_ref_len: req.str_slice(req.header.package_ref.ref_name).len() as u32,
            dbus_allow_count: 1,
            portal_iface_count: 1,
            ..SpawnAuditV3Meta::default()
        })
    } else if gio_admission.is_some() {
        Ok(SpawnAuditV3Meta {
            dbus_flags: abi::spawn::DBUS_POLICY_FLAG_INTERNAL_BUS,
            ..SpawnAuditV3Meta::default()
        })
    } else {
        enforce_spawn_request_v3_policy(seq, &req)
    } {
        Ok(meta) => meta,
        Err(failure) => {
            return build_response_packet(seq, failure.status, failure.reason, 0, 0);
        }
    };
    let mut audit_meta = audit_meta;
    // The channel's tokens come only from the typed binding for this trace id
    // (`SPAWN_CTRL_OP_BIND_WAYLAND_CHANNEL_V1`); without one the child is not
    // started.
    audit_meta.wayland_channel = match wayland_channel::channel_specs_from_request(
        req.header.wayland.flags,
        req.caps_required(),
        req.caps_optional(),
    )
    .and_then(|specs| {
        specs
            .map(|specs| {
                wayland_channel::bind_channel_pages(
                    &specs,
                    wayland_channel::take_binding(trace_id),
                )
            })
            .transpose()
    }) {
        Ok(pages) => pages,
        Err(error) => {
            serial_println!(
                "[ORCH][SPAWN][WAYLAND_CHANNEL] deny seq={} reason={:?} role=diagnostic_fallback acceptance_eligible=0 direct_merge=0 release_proof=0",
                seq,
                error
            );
            return build_response_packet(
                seq,
                SPAWN_RESP_STATUS_DENIED,
                SPAWN_REASON_POLICY_DENY,
                0,
                0,
            );
        }
    };

    serial_println!(
        "[ORCH][SPAWN] v3 seq={} profile=0x{:x} wayland=0x{:x} dbus=0x{:x} portal=0x{:x} ime=0x{:x} pkg_store={} dbus_allow={} dbus_deny={} portal_ifaces={}",
        seq,
        req.header.runtime_profile.0,
        req.header.wayland.flags,
        req.header.dbus.flags,
        req.header.portal.flags,
        req.header.ime.flags,
        req.header.package_ref.store_kind,
        audit_meta.dbus_allow_count,
        audit_meta.dbus_deny_count,
        audit_meta.portal_iface_count
    );

    let (sink_admission, cold_v2) = match cold {
        Some((a, v)) => (Some(a), Some(v)),
        None => (gio_admission, None),
    };
    let downgraded = match if let Some(v2) = cold_v2 {
        Ok(v2)
    } else if sealed_oci_source::selected(&req) {
        sealed_oci_source::build_internal_v2(&req, ioos::elf::read_kernel_rootfs_only_file)
            .map_err(|error| SpawnFailure::denied(error.reason()))
    } else {
        build_spawn_request_v2_from_v3(&req)
    } {
        Ok(payload) => payload,
        Err(failure) => {
            return build_response_packet(seq, failure.status, failure.reason, 0, 0);
        }
    };
    let downgraded_req = match validate_spawn_request_v2(&downgraded) {
        Ok(req) => req,
        Err(err) => {
            serial_println!(
                "[ORCH][SPAWN] reject seq={} reason=v3_downgrade_invalid err={:?}",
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

    if downgraded_req.header.image.kind == ImageKind::OCI {
        let imported = match build_oci_import_request(seq, &downgraded_req) {
            Ok(payload) => payload,
            Err(failure) => {
                return build_response_packet(seq, failure.status, failure.reason, 0, 0);
            }
        };
        let imported_req = match validate_spawn_request_v2(imported.as_slice()) {
            Ok(req) => req,
            Err(err) => {
                serial_println!(
                    "[ORCH][SPAWN] reject seq={} reason=import_invalid_v3 err={:?}",
                    seq,
                    err
                );
                return build_response_packet(
                    seq,
                    SPAWN_RESP_STATUS_INVALID,
                    SPAWN_REASON_BAD_IMAGE,
                    0,
                    0,
                );
            }
        };
        let packet = handle_spawn_request_v2_inner(
            seq,
            &imported_req,
            registration_context,
            boot_info_ptr,
            diag_state,
            req_doorbell,
            Some(audit_meta),
            stdout_sink_binding,
            None,
            &mut |_| {},
        );
        let flavor = spawn_flavor_for_request(
            imported_req.header.sandbox.service_kind,
            imported_req.header.runtime,
        );
        warmup_spawn_response(flavor, &packet);
        return packet;
    }

    let packet = handle_spawn_request_v2_inner(
        seq,
        &downgraded_req,
        registration_context,
        boot_info_ptr,
        diag_state,
        req_doorbell,
        Some(audit_meta),
        stdout_sink_binding,
        sink_admission,
        &mut |_| {},
    );
    #[cfg(feature = "gtk-cold-search119")]
    {
        request.cold_trace = cold_trace;
    }
    let flavor = spawn_flavor_for_request(
        downgraded_req.header.sandbox.service_kind,
        downgraded_req.header.runtime,
    );
    warmup_spawn_response(flavor, &packet);
    packet
}

fn enforce_spawn_request_v3_policy(
    seq: u64,
    req: &abi::spawn::SpawnRequestRefV3<'_>,
) -> Result<SpawnAuditV3Meta, SpawnFailure> {
    let wayland_socket = req.str_slice(req.header.wayland.socket_name);
    let wayland_app_id = req.str_slice(req.header.wayland.app_id);
    let ime_method = req.str_slice(req.header.ime.method);
    let package_app_id = req.str_slice(req.header.package_ref.app_id);
    let package_ref = req.str_slice(req.header.package_ref.ref_name);
    let dbus_allow_count = req.dbus_allow_services().count() as u32;
    let dbus_deny_count = req.dbus_deny_services().count() as u32;
    let portal_iface_count = req.portal_allowed_interfaces().count() as u32;

    let meta = SpawnAuditV3Meta {
        runtime_profile: req.header.runtime_profile.0,
        wayland_flags: req.header.wayland.flags,
        dbus_flags: req.header.dbus.flags,
        portal_flags: req.header.portal.flags,
        ime_flags: req.header.ime.flags,
        wayland_socket_len: wayland_socket.len() as u32,
        wayland_app_id_len: wayland_app_id.len() as u32,
        ime_method_len: ime_method.len() as u32,
        package_store: req.header.package_ref.store_kind,
        package_app_id_len: package_app_id.len() as u32,
        package_ref_len: package_ref.len() as u32,
        dbus_allow_count,
        dbus_deny_count,
        portal_iface_count,
        wayland_channel: None,
    };

    let has_app_runtime_knobs = meta.runtime_profile != abi::spawn::AppRuntimeProfile::NONE.0
        || meta.wayland_flags != 0
        || meta.dbus_flags != 0
        || meta.portal_flags != 0
        || meta.ime_flags != 0
        || meta.wayland_socket_len != 0
        || meta.wayland_app_id_len != 0
        || meta.ime_method_len != 0
        || meta.package_store != abi::spawn::APP_PACKAGE_STORE_NONE
        || meta.package_app_id_len != 0
        || meta.package_ref_len != 0
        || meta.dbus_allow_count != 0
        || meta.dbus_deny_count != 0
        || meta.portal_iface_count != 0;
    let has_profile_none_runtime_knobs = meta.wayland_flags != 0
        || meta.dbus_flags != 0
        || meta.portal_flags != 0
        || meta.ime_flags != 0
        || meta.wayland_socket_len != 0
        || meta.wayland_app_id_len != 0
        || meta.ime_method_len != 0
        || meta.dbus_allow_count != 0
        || meta.dbus_deny_count != 0
        || meta.portal_iface_count != 0;

    if req.header.sandbox.service_kind == SandboxServiceKind::AGENTWORKSPACEOS_BROKER {
        return Err(SpawnFailure::denied(SPAWN_REASON_POLICY_DENY));
    }

    if wayland_channel::exact_channel_posture(req) {
        serial_println!(
            "[ORCH][SPAWN][WAYLAND_CHANNEL] admit seq={} role=diagnostic_fallback acceptance_eligible=0 direct_merge=0 release_proof=0",
            seq
        );
        return Ok(meta);
    }

    if req.header.sandbox.service_kind != SandboxServiceKind::USER {
        if has_app_runtime_knobs {
            serial_println!(
                "[ORCH][SPAWN] deny seq={} reason=v3_policy_non_user_app_runtime service=0x{:x} profile=0x{:x}",
                seq,
                req.header.sandbox.service_kind.0,
                req.header.runtime_profile.0
            );
            return Err(SpawnFailure::denied(SPAWN_REASON_POLICY_DENY));
        }
        return Ok(meta);
    }

    if req.header.runtime_profile == abi::spawn::AppRuntimeProfile::NONE
        && has_profile_none_runtime_knobs
    {
        serial_println!(
            "[ORCH][SPAWN] deny seq={} reason=v3_policy_profile_none_knobs",
            seq
        );
        return Err(SpawnFailure::denied(SPAWN_REASON_POLICY_DENY));
    }

    if req.header.runtime != RuntimeId::LINUX {
        serial_println!(
            "[ORCH][SPAWN] deny seq={} reason=v3_policy_runtime runtime=0x{:x}",
            seq,
            req.header.runtime.0
        );
        return Err(SpawnFailure::denied(SPAWN_REASON_POLICY_DENY));
    }
    if req.header.image.kind != ImageKind::OCI {
        serial_println!(
            "[ORCH][SPAWN] deny seq={} reason=v3_policy_image kind=0x{:x}",
            seq,
            req.header.image.kind.0
        );
        return Err(SpawnFailure::denied(SPAWN_REASON_POLICY_DENY));
    }
    if meta.package_store != abi::spawn::APP_PACKAGE_STORE_NIX
        || meta.package_app_id_len == 0
        || meta.package_ref_len == 0
    {
        serial_println!(
            "[ORCH][SPAWN] deny seq={} reason=v3_policy_package store={} app_id_len={} ref_len={}",
            seq,
            meta.package_store,
            meta.package_app_id_len,
            meta.package_ref_len
        );
        return Err(SpawnFailure::denied(SPAWN_REASON_POLICY_DENY));
    }
    let expected_bundle_ref = expected_oci_bundle_ref_from_v3(req);
    let image_bytes = req.image_bytes();
    if sealed_oci_source::selected(req) {
        sealed_oci_source::validate(req)
            .map_err(|_| SpawnFailure::denied(SPAWN_REASON_POLICY_DENY))?;
    } else if image_bytes != expected_bundle_ref.as_bytes() {
        serial_println!(
            "[ORCH][SPAWN] deny seq={} reason=v3_policy_oci_ref expected={} actual_len={}",
            seq,
            expected_bundle_ref.as_str(),
            image_bytes.len()
        );
        return Err(SpawnFailure::denied(SPAWN_REASON_POLICY_DENY));
    }
    let namespace_hint = req.header.namespace_hint;
    if namespace_hint.is_unbound() || namespace_hint.raw() == abi::namespace::NAMESPACE_ROOT {
        serial_println!(
            "[ORCH][SPAWN] deny seq={} reason=v3_policy_namespace hint={}",
            seq,
            namespace_hint.raw()
        );
        return Err(SpawnFailure::denied(SPAWN_REASON_POLICY_DENY));
    }
    if (meta.wayland_socket_len != 0 || meta.wayland_app_id_len != 0)
        && (meta.wayland_flags & abi::spawn::WAYLAND_SESSION_FLAG_REQUIRED) == 0
    {
        serial_println!(
            "[ORCH][SPAWN] deny seq={} reason=v3_policy_wayland_flags flags=0x{:x}",
            seq,
            meta.wayland_flags
        );
        return Err(SpawnFailure::denied(SPAWN_REASON_POLICY_DENY));
    }
    if (meta.dbus_allow_count != 0 || meta.dbus_deny_count != 0)
        && (meta.dbus_flags & abi::spawn::DBUS_POLICY_FLAG_INTERNAL_BUS) == 0
    {
        serial_println!(
            "[ORCH][SPAWN] deny seq={} reason=v3_policy_dbus_flags flags=0x{:x}",
            seq,
            meta.dbus_flags
        );
        return Err(SpawnFailure::denied(SPAWN_REASON_POLICY_DENY));
    }
    if meta.portal_iface_count != 0
        && (meta.portal_flags & abi::spawn::PORTAL_POLICY_FLAG_BRIDGE) == 0
    {
        serial_println!(
            "[ORCH][SPAWN] deny seq={} reason=v3_policy_portal_flags flags=0x{:x}",
            seq,
            meta.portal_flags
        );
        return Err(SpawnFailure::denied(SPAWN_REASON_POLICY_DENY));
    }
    if meta.ime_method_len != 0 && (meta.ime_flags & abi::spawn::IME_POLICY_FLAG_ENABLED) == 0 {
        serial_println!(
            "[ORCH][SPAWN] deny seq={} reason=v3_policy_ime_flags flags=0x{:x}",
            seq,
            meta.ime_flags
        );
        return Err(SpawnFailure::denied(SPAWN_REASON_POLICY_DENY));
    }

    match req.header.runtime_profile {
        abi::spawn::AppRuntimeProfile::NONE => {}
        abi::spawn::AppRuntimeProfile::GTK4_STRICT => {
            if (meta.wayland_flags & abi::spawn::WAYLAND_SESSION_FLAG_REQUIRED) == 0
                || (meta.dbus_flags & abi::spawn::DBUS_POLICY_FLAG_INTERNAL_BUS) == 0
                || (meta.portal_flags & abi::spawn::PORTAL_POLICY_FLAG_BRIDGE) == 0
                || (meta.ime_flags & abi::spawn::IME_POLICY_FLAG_ENABLED) == 0
                || meta.wayland_app_id_len == 0
                || meta.dbus_allow_count == 0
                || meta.portal_iface_count == 0
                || meta.ime_method_len == 0
            {
                serial_println!(
                    "[ORCH][SPAWN] deny seq={} reason=v3_policy_strict profile=0x{:x}",
                    seq,
                    req.header.runtime_profile.0
                );
                return Err(SpawnFailure::denied(SPAWN_REASON_POLICY_DENY));
            }
        }
        abi::spawn::AppRuntimeProfile::GTK4_RELAXED => {
            if (meta.wayland_flags & abi::spawn::WAYLAND_SESSION_FLAG_REQUIRED) == 0
                || meta.wayland_app_id_len == 0
                || (meta.ime_flags & abi::spawn::IME_POLICY_FLAG_ENABLED) != 0
                    && meta.ime_method_len == 0
            {
                serial_println!(
                    "[ORCH][SPAWN] deny seq={} reason=v3_policy_relaxed profile=0x{:x}",
                    seq,
                    req.header.runtime_profile.0
                );
                return Err(SpawnFailure::denied(SPAWN_REASON_POLICY_DENY));
            }
        }
        _ => {
            serial_println!(
                "[ORCH][SPAWN] deny seq={} reason=v3_policy_profile profile=0x{:x}",
                seq,
                req.header.runtime_profile.0
            );
            return Err(SpawnFailure::denied(SPAWN_REASON_POLICY_DENY));
        }
    }

    Ok(meta)
}

fn build_spawn_request_v2_from_v3(
    req: &abi::spawn::SpawnRequestRefV3<'_>,
) -> Result<Vec<u8>, SpawnFailure> {
    // A tagged source must be verified/resolved in V3. Never discard its
    // namespace/config/entry binding by rebuilding a plain OCI path.
    if sealed_oci_source::selected(req) {
        return Err(SpawnFailure::denied(SPAWN_REASON_BAD_REQUEST));
    }
    let mut builder = SpawnRequestBuilderV2::new();
    let canonical_image_bytes = if req.header.image.kind == ImageKind::OCI
        && req.header.package_ref.store_kind == abi::spawn::APP_PACKAGE_STORE_NIX
    {
        Some(expected_oci_bundle_ref_from_v3(req).into_bytes())
    } else {
        None
    };
    builder
        .set_runtime(req.header.runtime)
        .set_entry_kind(req.header.domain.entry.kind)
        .set_sandbox_service(req.header.sandbox.service_kind)
        .set_integrity_policy(req.header.integrity.policy)
        .set_namespace_hint(req.header.namespace_hint)
        .set_budget(req.header.budget);

    match req.header.rootfs.kind {
        RootFsKind::NONE => {
            builder.set_rootfs_none();
        }
        RootFsKind::PATH => {
            let source = req.str_slice(req.header.rootfs.source);
            if source.is_empty() {
                return Err(SpawnFailure::denied(SPAWN_REASON_BAD_REQUEST));
            }
            let options = req.str_slice(req.header.rootfs.options);
            builder.set_rootfs_path_with_flags(
                source,
                if options.is_empty() {
                    None
                } else {
                    Some(options)
                },
                req.header.rootfs.flags,
            );
        }
        _ => {
            return Err(SpawnFailure::denied(SPAWN_REASON_BAD_REQUEST));
        }
    }

    if let Some(bytes) = canonical_image_bytes.as_ref() {
        builder.set_image(req.header.image.kind, bytes.as_slice());
    } else if !req.image_bytes().is_empty() || req.header.image.kind == ImageKind::KEX {
        builder.set_image(req.header.image.kind, req.image_bytes());
    }
    let cwd = req.str_slice(req.header.cwd);
    if !cwd.is_empty() {
        builder.set_cwd(cwd);
    }

    for arg in req.argv() {
        builder.add_arg(req.str_slice(arg));
    }
    let req_env: Vec<String> = req
        .env()
        .map(|env| String::from(req.str_slice(env)))
        .collect();
    let envs = if req.header.sandbox.service_kind == SandboxServiceKind::AGENTWORKSPACEOS_BROKER {
        req_env
    } else {
        let runtime_hints = runtime_env_hints_from_v3(req);
        ioos::oci::finalize_launch_env(&[], req_env.as_slice(), Some(&runtime_hints))
    };
    for env in envs.iter() {
        builder.add_env(env.as_str());
    }
    for mount in req.mounts() {
        builder.add_mount(
            mount.kind,
            mount.flags,
            req.str_slice(mount.source),
            req.str_slice(mount.target),
            req.str_slice(mount.fstype),
            {
                let options = req.str_slice(mount.options);
                if options.is_empty() {
                    None
                } else {
                    Some(options)
                }
            },
        );
    }
    for spec in req.caps_required() {
        builder.add_required_cap(spec.res_id, spec.rights, spec.domain);
    }
    for spec in req.caps_optional() {
        // Channel pages travel beside the request (`SpawnAuditV3Meta`), never
        // as manifest capabilities of the image.
        if spec.flags & abi::spawn::CAP_SPEC_FLAG_WAYLAND_CHANNEL_PAGE_V1 != 0 {
            continue;
        }
        builder.add_optional_cap(spec.res_id, spec.rights, spec.domain);
    }
    if !req.integrity_hash_bytes().is_empty() {
        builder.set_integrity_hash(req.integrity_hash_bytes());
    }

    builder
        .build()
        .map_err(|_| SpawnFailure::denied(SPAWN_REASON_BAD_REQUEST))
}

fn expected_oci_bundle_ref_from_v3(req: &abi::spawn::SpawnRequestRefV3<'_>) -> String {
    let package_ref = req.str_slice(req.header.package_ref.ref_name).trim();
    if !package_ref.is_empty() {
        return String::from(package_ref);
    }
    let app_id = req.str_slice(req.header.package_ref.app_id).trim();
    default_nix_oci_bundle_ref(app_id)
}

fn default_nix_oci_bundle_ref(app_id: &str) -> String {
    let digest = sha2::Sha256::digest(app_id.as_bytes());
    let mut out = String::from("apps/b/");
    for &byte in &digest[..8] {
        out.push(hex_nibble((byte >> 4) & 0x0f));
        out.push(hex_nibble(byte & 0x0f));
    }
    out.push_str(".fpk");
    out
}

fn hex_nibble(value: u8) -> char {
    match value {
        0..=9 => (b'0' + value) as char,
        10..=15 => (b'a' + (value - 10)) as char,
        _ => unreachable!("hex nibble"),
    }
}

fn runtime_env_hints_from_v3<'a>(
    req: &'a abi::spawn::SpawnRequestRefV3<'a>,
) -> ioos::oci::OciRuntimeEnvHints<'a> {
    ioos::oci::OciRuntimeEnvHints {
        profile: req.header.runtime_profile,
        wayland_required: (req.header.wayland.flags & abi::spawn::WAYLAND_SESSION_FLAG_REQUIRED)
            != 0,
        wayland_socket_name: Some(req.str_slice(req.header.wayland.socket_name)),
        wayland_app_id: Some(req.str_slice(req.header.wayland.app_id)),
        package_app_id: Some(req.str_slice(req.header.package_ref.app_id)),
        dbus_internal_bus: (req.header.dbus.flags & abi::spawn::DBUS_POLICY_FLAG_INTERNAL_BUS) != 0,
        ime_enabled: (req.header.ime.flags & abi::spawn::IME_POLICY_FLAG_ENABLED) != 0,
        ime_method: Some(req.str_slice(req.header.ime.method)),
    }
}

#[cfg(test)]
mod request_v3_tests {
    use super::*;
    use abi::namespace::NamespaceId;
    use abi::spawn::{
        AppRuntimeProfile, DBUS_POLICY_FLAG_INTERNAL_BUS, EntryKind, IME_POLICY_FLAG_ENABLED,
        ImageKind, PORTAL_POLICY_FLAG_BRIDGE, RuntimeId, WAYLAND_SESSION_FLAG_REQUIRED,
        validate_spawn_request_v2, validate_spawn_request_v3,
    };
    use alloc::format;
    use libos_common::spawn_request::SpawnRequestBuilderV3;

    fn nix_image(app_id: &str) -> String {
        format!("/packages/{}.oci", app_id)
    }

    #[test]
    fn sealed_source_cannot_use_generic_v3_to_v2_path_conversion() {
        let mut builder = SpawnRequestBuilderV3::new();
        builder
            .set_image_with_flags(
                ImageKind::OCI,
                b"tagged-source",
                abi::spawn::IMAGE_REF_FLAG_SEALED_KERNEL_OCI_V1,
            )
            .set_integrity_hash(&[0x42; 32]);
        let bytes = builder.build().unwrap();
        let req = validate_spawn_request_v3(&bytes).unwrap();
        let error = build_spawn_request_v2_from_v3(&req).err().unwrap();
        assert_eq!(error.reason, SPAWN_REASON_BAD_REQUEST);
    }

    fn broker_request(
        runtime: RuntimeId,
        image: &[u8],
        hash: &[u8],
    ) -> abi::spawn::SpawnRequestRefV3<'static> {
        let mut builder = SpawnRequestBuilderV3::new();
        builder
            .set_runtime(runtime)
            .set_entry_kind(EntryKind::LIBOS)
            .set_sandbox_service(SandboxServiceKind::AGENTWORKSPACEOS_BROKER)
            .set_image(ImageKind::KEX, image)
            .set_integrity_policy(IntegrityPolicy::REQUIRE_HASH)
            .set_integrity_hash(hash);
        let payload = builder.build().expect("broker v3 request");
        let leaked = alloc::boxed::Box::leak(payload.into_boxed_slice());
        validate_spawn_request_v3(leaked).expect("broker v3 validate")
    }

    #[test]
    fn v3_policy_rejects_the_retired_process_image_consumer() {
        let expected_hash = [0x42; 32];
        let old_shape = broker_request(RuntimeId::NATIVE, &[], expected_hash.as_slice());
        assert!(enforce_spawn_request_v3_policy(30, &old_shape).is_err());

        let wrong_runtime = broker_request(RuntimeId::LINUX, &[], expected_hash.as_slice());
        assert!(enforce_spawn_request_v3_policy(31, &wrong_runtime).is_err());

        let supplied_image = [0xAA, 0xBB];
        let supplied_hash = Sha256::digest(supplied_image);
        let wrong_image = broker_request(
            RuntimeId::NATIVE,
            supplied_image.as_slice(),
            supplied_hash.as_slice(),
        );
        assert!(enforce_spawn_request_v3_policy(32, &wrong_image).is_err());

        let wrong_hash = [0x55; 32];
        let digest_mismatch = broker_request(RuntimeId::NATIVE, &[], &wrong_hash);
        assert!(enforce_spawn_request_v3_policy(33, &digest_mismatch).is_err());
    }

    #[test]
    fn v3_policy_rejects_user_native_kex() {
        let image = [0xAA, 0xBB];
        let hash = Sha256::digest(image);
        let mut builder = SpawnRequestBuilderV3::new();
        builder
            .set_runtime(RuntimeId::NATIVE)
            .set_entry_kind(EntryKind::LIBOS)
            .set_sandbox_service(SandboxServiceKind::USER)
            .set_image(ImageKind::KEX, image.as_slice())
            .set_integrity_hash(hash.as_slice());
        let payload = builder.build().expect("user native kex request");
        let req = validate_spawn_request_v3(payload.as_slice()).expect("valid ABI payload");
        assert!(enforce_spawn_request_v3_policy(34, &req).is_err());
    }

    #[test]
    fn v3_policy_accepts_user_gtk4_strict() {
        let image = nix_image("org.example.App");
        let hash = Sha256::digest(image.as_bytes());
        let mut builder = SpawnRequestBuilderV3::new();
        builder
            .set_runtime(RuntimeId::LINUX)
            .set_entry_kind(EntryKind::NATIVE)
            .set_sandbox_service(SandboxServiceKind::USER)
            .set_image(ImageKind::OCI, image.as_bytes())
            .set_integrity_hash(hash.as_slice())
            .set_runtime_profile(AppRuntimeProfile::GTK4_STRICT)
            .set_wayland_session(None, Some("org.example.App"), WAYLAND_SESSION_FLAG_REQUIRED)
            .set_dbus_flags(DBUS_POLICY_FLAG_INTERNAL_BUS)
            .add_dbus_allow_service("org.freedesktop.portal.Desktop")
            .set_portal_flags(PORTAL_POLICY_FLAG_BRIDGE)
            .add_portal_allowed_interface("org.freedesktop.portal.OpenURI")
            .set_ime_method(Some("fcitx5"), IME_POLICY_FLAG_ENABLED)
            .set_namespace_hint(NamespaceId::new(7))
            .set_package_nix("org.example.App", Some(image.as_str()));
        let payload = builder.build().expect("spawn request v3 build");
        let req = validate_spawn_request_v3(payload.as_slice()).expect("spawn request v3 validate");
        assert!(enforce_spawn_request_v3_policy(1, &req).is_ok());
    }

    #[test]
    fn v3_policy_rejects_non_user_runtime_knobs() {
        let mut builder = SpawnRequestBuilderV3::new();
        builder
            .set_runtime(RuntimeId::NATIVE)
            .set_entry_kind(EntryKind::LIBOS)
            .set_sandbox_service(SandboxServiceKind::DISPLAY)
            .set_image(ImageKind::KEX, &[0xAA, 0xBB, 0xCC, 0xDD])
            .set_runtime_profile(AppRuntimeProfile::GTK4_STRICT)
            .set_wayland_session(
                None,
                Some("org.example.Display"),
                WAYLAND_SESSION_FLAG_REQUIRED,
            )
            .set_dbus_flags(DBUS_POLICY_FLAG_INTERNAL_BUS)
            .add_dbus_allow_service("org.freedesktop.portal.Desktop")
            .set_portal_flags(PORTAL_POLICY_FLAG_BRIDGE)
            .add_portal_allowed_interface("org.freedesktop.portal.OpenURI")
            .set_ime_method(Some("fcitx5"), IME_POLICY_FLAG_ENABLED)
            .set_package_nix(
                "org.example.Display",
                Some("/packages/org.example.Display.oci"),
            );
        let payload = builder.build().expect("spawn request v3 build");
        let req = validate_spawn_request_v3(payload.as_slice()).expect("spawn request v3 validate");
        let err = enforce_spawn_request_v3_policy(2, &req).expect_err("must deny");
        assert_eq!(err.status, SPAWN_RESP_STATUS_DENIED);
        assert_eq!(err.reason, SPAWN_REASON_POLICY_DENY);
    }

    #[test]
    fn v3_downgrade_injects_wayland_runtime_env() {
        let image = nix_image("org.example.App");
        let hash = Sha256::digest(image.as_bytes());
        let mut builder = SpawnRequestBuilderV3::new();
        builder
            .set_runtime(RuntimeId::LINUX)
            .set_entry_kind(EntryKind::NATIVE)
            .set_sandbox_service(SandboxServiceKind::USER)
            .set_image(ImageKind::OCI, image.as_bytes())
            .set_integrity_hash(hash.as_slice())
            .set_runtime_profile(AppRuntimeProfile::GTK4_STRICT)
            .set_wayland_session(None, Some("org.example.App"), WAYLAND_SESSION_FLAG_REQUIRED)
            .set_dbus_flags(DBUS_POLICY_FLAG_INTERNAL_BUS)
            .set_portal_flags(PORTAL_POLICY_FLAG_BRIDGE)
            .set_ime_method(Some("fcitx5"), IME_POLICY_FLAG_ENABLED)
            .add_env("WAYLAND_DISPLAY=custom-wayland")
            .add_env("XDG_RUNTIME_DIR=/tmp/runtime-custom")
            .set_namespace_hint(NamespaceId::new(7))
            .set_package_nix("org.example.App", Some(image.as_str()));
        let payload = builder.build().expect("spawn request v3 build");
        let req = validate_spawn_request_v3(payload.as_slice()).expect("spawn request v3 validate");
        let downgraded = build_spawn_request_v2_from_v3(&req).expect("v3->v2");
        let req_v2 = validate_spawn_request_v2(downgraded.as_slice()).expect("spawn request v2");
        assert_eq!(req_v2.image_bytes(), image.as_bytes());
        let envs: Vec<String> = req_v2
            .env()
            .map(|env| String::from(req_v2.str_slice(env)))
            .collect();
        assert!(
            envs.iter()
                .any(|item| item == "XDG_RUNTIME_DIR=/tmp/runtime-custom")
        );
        assert!(envs.iter().any(|item| item == "HOME=/root"));
        assert!(envs.iter().any(|item| item == "USER=root"));
        assert!(envs.iter().any(|item| item == "LOGNAME=root"));
        assert!(envs.iter().any(|item| item == "SHELL=/bin/bash"));
        assert!(envs.iter().any(
            |item| item == "PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin"
        ));
        assert!(
            envs.iter()
                .any(|item| item == "WAYLAND_DISPLAY=custom-wayland")
        );
        assert!(envs.iter().any(|item| item == "XDG_SESSION_TYPE=wayland"));
        assert!(envs.iter().any(|item| item == "GDK_BACKEND=wayland"));
        assert!(
            envs.iter()
                .any(|item| item == "DBUS_SESSION_BUS_ADDRESS=unix:path=/run/user/0/bus")
        );
        assert!(envs.iter().any(|item| item == "GTK_IM_MODULE=fcitx5"));
        assert!(
            envs.iter()
                .any(|item| item == "KAGIROI_APP_ID=org.example.App")
        );
    }

    #[test]
    fn v3_policy_profile_none_still_checks_package_constraints() {
        let image = nix_image("org.example.App");
        let hash = Sha256::digest(image.as_bytes());
        let mut builder = SpawnRequestBuilderV3::new();
        builder
            .set_runtime(RuntimeId::LINUX)
            .set_entry_kind(EntryKind::NATIVE)
            .set_sandbox_service(SandboxServiceKind::USER)
            .set_image(ImageKind::OCI, image.as_bytes())
            .set_integrity_hash(hash.as_slice())
            .set_runtime_profile(AppRuntimeProfile::NONE)
            .set_namespace_hint(NamespaceId::new(7));
        let payload = builder.build().expect("spawn request v3 build");
        let req = validate_spawn_request_v3(payload.as_slice()).expect("spawn request v3 validate");
        let err = enforce_spawn_request_v3_policy(3, &req).expect_err("must deny");
        assert_eq!(err.status, SPAWN_RESP_STATUS_DENIED);
        assert_eq!(err.reason, SPAWN_REASON_POLICY_DENY);
    }

    #[test]
    fn v3_policy_profile_none_accepts_minimum_oci_package() {
        let image = nix_image("org.example.App");
        let hash = Sha256::digest(image.as_bytes());
        let mut builder = SpawnRequestBuilderV3::new();
        builder
            .set_runtime(RuntimeId::LINUX)
            .set_entry_kind(EntryKind::NATIVE)
            .set_sandbox_service(SandboxServiceKind::USER)
            .set_image(ImageKind::OCI, image.as_bytes())
            .set_integrity_hash(hash.as_slice())
            .set_runtime_profile(AppRuntimeProfile::NONE)
            .set_namespace_hint(NamespaceId::new(7))
            .set_package_nix("org.example.App", Some(image.as_str()));
        let payload = builder.build().expect("spawn request v3 build");
        let req = validate_spawn_request_v3(payload.as_slice()).expect("spawn request v3 validate");
        assert!(enforce_spawn_request_v3_policy(4, &req).is_ok());
    }

    #[test]
    fn v3_downgrade_profile_none_keeps_package_identity_out_of_wayland_env() {
        let image = nix_image("org.example.Fallback");
        let hash = Sha256::digest(image.as_bytes());
        let mut builder = SpawnRequestBuilderV3::new();
        builder
            .set_runtime(RuntimeId::LINUX)
            .set_entry_kind(EntryKind::NATIVE)
            .set_sandbox_service(SandboxServiceKind::USER)
            .set_image(ImageKind::OCI, image.as_bytes())
            .set_integrity_hash(hash.as_slice())
            .set_runtime_profile(AppRuntimeProfile::NONE)
            .set_namespace_hint(NamespaceId::new(7))
            .set_package_nix("org.example.Fallback", Some(image.as_str()));
        let payload = builder.build().expect("spawn request v3 build");
        let req = validate_spawn_request_v3(payload.as_slice()).expect("spawn request v3 validate");
        let downgraded = build_spawn_request_v2_from_v3(&req).expect("v3->v2");
        let req_v2 = validate_spawn_request_v2(downgraded.as_slice()).expect("spawn request v2");
        let envs: Vec<String> = req_v2
            .env()
            .map(|env| String::from(req_v2.str_slice(env)))
            .collect();
        assert!(!envs.iter().any(|item| item.starts_with("KAGIROI_APP_ID=")));
        assert!(
            !envs
                .iter()
                .any(|item| item.starts_with("G_APPLICATION_ID="))
        );
        assert!(
            !envs
                .iter()
                .any(|item| item.starts_with("GTK_APPLICATION_ID="))
        );
    }

    #[test]
    fn v3_downgrade_preserves_explicit_home_env() {
        let image = nix_image("org.example.Home");
        let hash = Sha256::digest(image.as_bytes());
        let mut builder = SpawnRequestBuilderV3::new();
        builder
            .set_runtime(RuntimeId::LINUX)
            .set_entry_kind(EntryKind::NATIVE)
            .set_sandbox_service(SandboxServiceKind::USER)
            .set_image(ImageKind::OCI, image.as_bytes())
            .set_integrity_hash(hash.as_slice())
            .set_runtime_profile(AppRuntimeProfile::GTK4_STRICT)
            .set_wayland_session(
                None,
                Some("org.example.Home"),
                WAYLAND_SESSION_FLAG_REQUIRED,
            )
            .add_env("HOME=/tmp/custom-home")
            .add_env("USER=guest")
            .add_env("LOGNAME=guest-login")
            .add_env("SHELL=/bin/sh")
            .add_env("PATH=/tmp/custom-bin")
            .set_namespace_hint(NamespaceId::new(7))
            .set_package_nix("org.example.Home", Some(image.as_str()));
        let payload = builder.build().expect("spawn request v3 build");
        let req = validate_spawn_request_v3(payload.as_slice()).expect("spawn request v3 validate");
        let downgraded = build_spawn_request_v2_from_v3(&req).expect("v3->v2");
        let req_v2 = validate_spawn_request_v2(downgraded.as_slice()).expect("spawn request v2");
        let envs: Vec<String> = req_v2
            .env()
            .map(|env| String::from(req_v2.str_slice(env)))
            .collect();
        assert!(envs.iter().any(|item| item == "HOME=/tmp/custom-home"));
        assert!(!envs.iter().any(|item| item == "HOME=/root"));
        assert!(envs.iter().any(|item| item == "USER=guest"));
        assert!(!envs.iter().any(|item| item == "USER=root"));
        assert!(envs.iter().any(|item| item == "LOGNAME=guest-login"));
        assert!(!envs.iter().any(|item| item == "LOGNAME=root"));
        assert!(envs.iter().any(|item| item == "SHELL=/bin/sh"));
        assert!(!envs.iter().any(|item| item == "SHELL=/bin/bash"));
        assert!(envs.iter().any(|item| item == "PATH=/tmp/custom-bin"));
        assert!(!envs.iter().any(
            |item| item == "PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin"
        ));
    }

    #[test]
    fn v3_policy_rejects_unbound_namespace_for_user_oci() {
        let image = nix_image("org.example.Unbound");
        let hash = Sha256::digest(image.as_bytes());
        let mut builder = SpawnRequestBuilderV3::new();
        builder
            .set_runtime(RuntimeId::LINUX)
            .set_entry_kind(EntryKind::NATIVE)
            .set_sandbox_service(SandboxServiceKind::USER)
            .set_image(ImageKind::OCI, image.as_bytes())
            .set_integrity_hash(hash.as_slice())
            .set_runtime_profile(AppRuntimeProfile::NONE)
            .set_package_nix("org.example.Unbound", Some(image.as_str()));
        let payload = builder.build().expect("spawn request v3 build");
        let req = validate_spawn_request_v3(payload.as_slice()).expect("spawn request v3 validate");
        let err = enforce_spawn_request_v3_policy(5, &req).expect_err("must deny");
        assert_eq!(err.status, SPAWN_RESP_STATUS_DENIED);
        assert_eq!(err.reason, SPAWN_REASON_POLICY_DENY);
    }

    #[test]
    fn v3_policy_rejects_root_namespace_for_user_oci() {
        let image = nix_image("org.example.Root");
        let hash = Sha256::digest(image.as_bytes());
        let mut builder = SpawnRequestBuilderV3::new();
        builder
            .set_runtime(RuntimeId::LINUX)
            .set_entry_kind(EntryKind::NATIVE)
            .set_sandbox_service(SandboxServiceKind::USER)
            .set_image(ImageKind::OCI, image.as_bytes())
            .set_integrity_hash(hash.as_slice())
            .set_runtime_profile(AppRuntimeProfile::NONE)
            .set_namespace_hint(NamespaceId::new(abi::namespace::NAMESPACE_ROOT))
            .set_package_nix("org.example.Root", Some(image.as_str()));
        let payload = builder.build().expect("spawn request v3 build");
        let req = validate_spawn_request_v3(payload.as_slice()).expect("spawn request v3 validate");
        let err = enforce_spawn_request_v3_policy(6, &req).expect_err("must deny");
        assert_eq!(err.status, SPAWN_RESP_STATUS_DENIED);
        assert_eq!(err.reason, SPAWN_REASON_POLICY_DENY);
    }

    #[test]
    fn v3_policy_accepts_explicit_ref_path_for_nix_package() {
        let image = "/tmp/org.example.App.bundle";
        let hash = Sha256::digest(image.as_bytes());
        let mut builder = SpawnRequestBuilderV3::new();
        builder
            .set_runtime(RuntimeId::LINUX)
            .set_entry_kind(EntryKind::NATIVE)
            .set_sandbox_service(SandboxServiceKind::USER)
            .set_image(ImageKind::OCI, image.as_bytes())
            .set_integrity_hash(hash.as_slice())
            .set_runtime_profile(AppRuntimeProfile::NONE)
            .set_namespace_hint(NamespaceId::new(7))
            .set_package_nix("org.example.App", Some(image));
        let payload = builder.build().expect("spawn request v3 build");
        let req = validate_spawn_request_v3(payload.as_slice()).expect("spawn request v3 validate");
        assert!(enforce_spawn_request_v3_policy(7, &req).is_ok());
    }
}
