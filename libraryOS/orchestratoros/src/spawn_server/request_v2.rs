fn handle_spawn_request_v2(
    request: &mut ConsumerBoundSpawnRequest,
    boot_info_ptr: *const BootInfo,
    diag_state: &mut DiagGrantState,
    req_doorbell: Option<Capability>,
    stdout_sink_binding: Option<SpawnStdoutSinkBinding>,
    progress: &mut gpu_progress::Observer<'_>,
) -> SpawnResponsePacket {
    let seq = request.transport.transport_seq;
    progress(gpu_progress::Point::enter(abi::gpu_progress::HANDLER, 1));
    let endpoint_snapshot = match capture_initial_image_endpoint_request_v2_owned(request) {
        Ok(snapshot) => snapshot,
        Err(failure) => {
            return build_response_packet(seq, failure.status, failure.reason, 0, 0);
        }
    };
    progress(gpu_progress::Point::returned(
        abi::gpu_progress::HANDLER,
        1,
        0,
    ));
    progress(gpu_progress::Point::enter(abi::gpu_progress::HANDLER, 2));
    let (req, registration_context) = match endpoint_snapshot.into_validated_request() {
        Ok(validated) => validated,
        Err(err) => {
            serial_println!(
                "[ORCH][SPAWN] reject seq={} reason=invalid_v2 err={:?}",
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
    progress(gpu_progress::Point::returned(
        abi::gpu_progress::HANDLER,
        2,
        0,
    ));
    let flavor = spawn_flavor_for_request(req.header.sandbox.service_kind, req.header.runtime);

    if req.header.image.kind == ImageKind::OCI {
        let mut imported = match build_oci_import_request(seq, &req) {
            Ok(payload) => payload,
            Err(failure) => {
                return build_response_packet(seq, failure.status, failure.reason, 0, 0);
            }
        };
        let imported_req =
            match abi::spawn::validate_spawn_request_v2_owned(imported.as_mut_slice()) {
                Ok(req) => req,
                Err(err) => {
                    serial_println!(
                        "[ORCH][SPAWN] reject seq={} reason=import_invalid err={:?}",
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
            None,
            stdout_sink_binding,
            None, // Only the private fixed GIO V3 factory can mint admission.
            progress,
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
        &req,
        registration_context,
        boot_info_ptr,
        diag_state,
        req_doorbell,
        None,
        stdout_sink_binding,
        None, // Only the private fixed GIO V3 factory can mint admission.
        progress,
    );
    warmup_spawn_response(flavor, &packet);
    packet
}

struct ZeroizingSpawnPayloadV2(Vec<u8>);

impl ZeroizingSpawnPayloadV2 {
    fn as_slice(&self) -> &[u8] {
        self.0.as_slice()
    }

    fn as_mut_slice(&mut self) -> &mut [u8] {
        self.0.as_mut_slice()
    }
}

impl core::fmt::Debug for ZeroizingSpawnPayloadV2 {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("ZeroizingSpawnPayloadV2(<redacted>)")
    }
}

impl Drop for ZeroizingSpawnPayloadV2 {
    fn drop(&mut self) {
        for byte in self.0.iter_mut() {
            unsafe { core::ptr::write_volatile(byte, 0) };
        }
        core::sync::atomic::compiler_fence(core::sync::atomic::Ordering::SeqCst);
        self.0.clear();
    }
}

fn build_oci_import_request(
    seq: u64,
    req: &abi::spawn::SpawnRequestRefV2<'_>,
) -> Result<ZeroizingSpawnPayloadV2, SpawnFailure> {
    validate_oci_import_posture(seq, req)?;
    let bundle_path = core::str::from_utf8(req.image_bytes())
        .map_err(|_| SpawnFailure::denied(SPAWN_REASON_BAD_IMAGE))?;
    if req.header.runtime != RuntimeId::LINUX {
        serial_println!(
            "[ORCH][SPAWN] reject seq={} reason=oci_runtime runtime=0x{:x}",
            seq,
            req.header.runtime.0
        );
        return Err(SpawnFailure::denied(SPAWN_REASON_BAD_REQUEST));
    }
    let imported =
        importer::import_oci_bundle(req.header.namespace_hint, bundle_path).map_err(|err| {
            match err {
                importer::ImportError::MissingConfig => {
                    serial_println!(
                        "[ORCH][SPAWN] oci import missing config seq={} path={}",
                        seq,
                        bundle_path
                    );
                }
                importer::ImportError::Io(io_err) => {
                    serial_println!(
                        "[ORCH][SPAWN] oci import io err seq={} err={:?}",
                        seq,
                        io_err
                    );
                }
                other => {
                    serial_println!("[ORCH][SPAWN] oci import err seq={} err={:?}", seq, other);
                }
            }
            SpawnFailure::denied(SPAWN_REASON_BAD_IMAGE)
        })?;
    let mut builder = SpawnRequestBuilderV2::new();
    builder
        .set_runtime(RuntimeId::LINUX)
        .set_entry_kind(req.header.domain.entry.kind)
        .set_sandbox_service(req.header.sandbox.service_kind)
        .set_integrity_policy(req.header.integrity.policy)
        .set_namespace_hint(req.header.namespace_hint)
        .set_budget(req.header.budget);
    if imported.rootfs_uses_kernel_fallback {
        serial_println!(
            "[ORCH][SPAWN] oci import rootfs_fallback seq={} path={} entry={}",
            seq,
            bundle_path,
            imported.argv.first().map(|arg| arg.as_str()).unwrap_or("")
        );
    }
    // Preserve the imported rootfs view for interpreter and mount resolution even
    // when the main executable bytes came from the kernel-side compat fallback.
    let rootfs_options = if imported.rootfs_uses_kernel_fallback {
        rootfs_options_append_kernel_fallback(imported.rootfs_options.as_str())
    } else {
        imported.rootfs_options.clone()
    };
    builder.set_rootfs_path_with_flags(
        imported.rootfs_path.as_str(),
        if rootfs_options.is_empty() {
            None
        } else {
            Some(rootfs_options.as_str())
        },
        imported.rootfs_flags,
    );
    builder.set_image(imported.image_kind, imported.image_bytes.as_slice());
    if !imported.cwd.is_empty() {
        builder.set_cwd(imported.cwd.as_str());
    }

    for arg in imported.argv.iter() {
        builder.add_arg(arg.as_str());
    }
    let req_env: Vec<String> = req
        .env()
        .map(|entry| String::from(req.str_slice(entry)))
        .collect();
    let merged_env =
        ioos::oci::finalize_launch_env(imported.env.as_slice(), req_env.as_slice(), None);
    for env in merged_env.iter() {
        builder.add_env(env.as_str());
    }
    for mount in imported.mounts.iter() {
        builder.add_mount(
            mount.kind,
            mount.flags,
            mount.source.as_str(),
            mount.target.as_str(),
            mount.fstype.as_str(),
            if mount.options.is_empty() {
                None
            } else {
                Some(mount.options.as_str())
            },
        );
    }
    for spec in req.caps_required() {
        builder.add_required_cap(spec.res_id, spec.rights, spec.domain);
    }
    for spec in req.caps_optional() {
        builder.add_optional_cap(spec.res_id, spec.rights, spec.domain);
    }

    let mut hash_buf = [0u8; 32];
    if req.header.integrity.policy == IntegrityPolicy::REQUIRE_HASH {
        let expected = req.integrity_hash_bytes();
        let imported_digest_view = ioos::oci::OciResolvedBundle {
            bundle_ref: String::from(bundle_path),
            image_kind: imported.image_kind,
            image_bytes: imported.image_bytes.clone(),
            argv: imported.argv.clone(),
            env: imported.env.clone(),
            cwd: imported.cwd.clone(),
            rootfs_path: imported.rootfs_path.clone(),
            rootfs_tree_digest: imported.rootfs_tree_digest,
            rootfs_uses_kernel_fallback: imported.rootfs_uses_kernel_fallback,
            rootfs_flags: imported.rootfs_flags,
            rootfs_options: imported.rootfs_options.clone(),
            mounts: imported
                .mounts
                .iter()
                .map(|mount| ioos::oci::OciImportMount {
                    kind: mount.kind,
                    flags: mount.flags,
                    source: mount.source.clone(),
                    source_tree_digest: mount.source_tree_digest,
                    target: mount.target.clone(),
                    fstype: mount.fstype.clone(),
                    options: mount.options.clone(),
                })
                .collect(),
            import_digest: imported.import_digest,
        };
        let expected_import_digest =
            ioos::oci::compute_import_digest(&imported_digest_view, merged_env.as_slice());
        if expected.len() != 32 || expected != expected_import_digest.as_slice() {
            serial_println!(
                "[ORCH][SPAWN] reject seq={} reason=oci_import_digest_mismatch path={}",
                seq,
                bundle_path
            );
            return Err(SpawnFailure::denied(SPAWN_REASON_BAD_INTEGRITY));
        }
        let calc = Sha256::digest(imported.image_bytes.as_slice());
        hash_buf.copy_from_slice(calc.as_slice());
        builder.set_integrity_hash(&hash_buf);
    } else if req.header.integrity.policy == IntegrityPolicy::REQUIRE_HASH_AND_SIG {
        return Err(SpawnFailure::denied(SPAWN_REASON_BAD_INTEGRITY));
    }

    move_oci_ephemeral_private_file_consumer_v1(req, &mut builder);
    builder
        .build()
        .map(ZeroizingSpawnPayloadV2)
        .map_err(|_| SpawnFailure::denied(SPAWN_REASON_BAD_REQUEST))
}

/// Moves the parser-owned bearer into the rebuilt request exactly once.  The
/// source parser returns `None` after this call; the builder owns and zeroizes
/// the intermediate semantic authority on every error path.
fn move_oci_ephemeral_private_file_consumer_v1(
    req: &abi::spawn::SpawnRequestRefV2<'_>,
    builder: &mut SpawnRequestBuilderV2<'_>,
) {
    if let Some(capability) = req.take_owned_ephemeral_private_file_consumer() {
        builder.set_owned_ephemeral_private_file_consumer(capability);
    }
}

fn validate_oci_import_posture(
    seq: u64,
    req: &abi::spawn::SpawnRequestRefV2<'_>,
) -> Result<(), SpawnFailure> {
    if req.header.integrity.policy == IntegrityPolicy::ALLOW_UNSIGNED {
        serial_println!(
            "[ORCH][SPAWN] reject seq={} reason=oci_import_unsigned",
            seq
        );
        return Err(SpawnFailure::denied(SPAWN_REASON_BAD_INTEGRITY));
    }
    let namespace_hint = req.header.namespace_hint;
    if namespace_hint.is_unbound()
        || namespace_hint.raw() == abi::namespace::NamespaceId::root().raw()
    {
        serial_println!(
            "[ORCH][SPAWN] reject seq={} reason=oci_import_namespace hint={}",
            seq,
            namespace_hint.raw()
        );
        return Err(SpawnFailure::denied(SPAWN_REASON_POLICY_DENY));
    }
    Ok(())
}

#[cfg(test)]
mod request_v2_tests {
    use super::{
        ZeroizingSpawnPayloadV2, build_oci_import_request,
        move_oci_ephemeral_private_file_consumer_v1, validate_oci_import_posture,
    };
    use abi::linux_compat_ephemeral::LinuxCompatEphemeralPrivateFileOwnedConsumerPermitV1;
    use abi::namespace::NamespaceId;
    use abi::spawn::{
        EntryKind, ImageKind, IntegrityPolicy, RuntimeId, SPAWN_REASON_BAD_INTEGRITY,
        SPAWN_REASON_POLICY_DENY, SandboxServiceKind, validate_spawn_request_v2,
    };
    use alloc::vec::Vec;
    use libos_common::spawn_request::SpawnRequestBuilderV2;

    fn build_oci_request(policy: IntegrityPolicy, namespace_hint: NamespaceId) -> Vec<u8> {
        let mut builder = SpawnRequestBuilderV2::new();
        builder
            .set_runtime(RuntimeId::LINUX)
            .set_entry_kind(EntryKind::NATIVE)
            .set_sandbox_service(SandboxServiceKind::USER)
            .set_integrity_policy(policy)
            .set_namespace_hint(namespace_hint)
            .set_image(ImageKind::OCI, b"/tmp/fake-bundle");
        if policy == IntegrityPolicy::REQUIRE_HASH {
            builder.set_integrity_hash(&[0u8; 32]);
        }
        builder.build().expect("spawn payload")
    }

    #[test]
    fn oci_import_rejects_allow_unsigned_posture() {
        let payload = build_oci_request(IntegrityPolicy::ALLOW_UNSIGNED, NamespaceId::new(7));
        let req = validate_spawn_request_v2(&payload).expect("valid request");
        let err = validate_oci_import_posture(1, &req).expect_err("must reject");
        assert_eq!(err.reason, SPAWN_REASON_BAD_INTEGRITY);
    }

    #[test]
    fn oci_import_rejects_root_namespace_posture() {
        let payload = build_oci_request(IntegrityPolicy::REQUIRE_HASH, NamespaceId::root());
        let req = validate_spawn_request_v2(&payload).expect("valid request");
        let err = validate_oci_import_posture(2, &req).expect_err("must reject");
        assert_eq!(err.reason, SPAWN_REASON_POLICY_DENY);
    }

    #[test]
    fn oci_import_rejects_unbound_namespace_before_import() {
        let payload = build_oci_request(IntegrityPolicy::REQUIRE_HASH, NamespaceId::unbound());
        let req = validate_spawn_request_v2(&payload).expect("valid request");
        let err = build_oci_import_request(3, &req).expect_err("must reject");
        assert_eq!(err.reason, SPAWN_REASON_POLICY_DENY);
    }

    #[test]
    fn oci_rebuild_moves_consumer_authority_once_and_zeroizes_payload_on_drop() {
        assert!(core::mem::needs_drop::<ZeroizingSpawnPayloadV2>());
        let capability = LinuxCompatEphemeralPrivateFileOwnedConsumerPermitV1::new(
            23, 1, [0x4b; 32], [0x7c; 32],
        )
        .expect("owned permit");
        let expected = LinuxCompatEphemeralPrivateFileOwnedConsumerPermitV1::new(
            23, 1, [0x4b; 32], [0x7c; 32],
        )
        .expect("expected permit");
        let mut source_builder = SpawnRequestBuilderV2::new();
        source_builder
            .set_sandbox_service(SandboxServiceKind::NETWORK)
            .set_owned_ephemeral_private_file_consumer(capability);
        let mut source = ZeroizingSpawnPayloadV2(source_builder.build().expect("source payload"));
        let source_req = abi::spawn::validate_spawn_request_v2_owned(source.as_mut_slice())
            .expect("source request");

        let mut imported_builder = SpawnRequestBuilderV2::new();
        imported_builder.set_sandbox_service(SandboxServiceKind::NETWORK);
        move_oci_ephemeral_private_file_consumer_v1(&source_req, &mut imported_builder);
        assert!(
            source_req
                .take_owned_ephemeral_private_file_consumer()
                .is_none()
        );

        let mut imported =
            ZeroizingSpawnPayloadV2(imported_builder.build().expect("imported payload"));
        let imported_req = abi::spawn::validate_spawn_request_v2_owned(imported.as_mut_slice())
            .expect("imported request");
        let imported_authority = imported_req
            .take_owned_ephemeral_private_file_consumer()
            .expect("imported owned authority");
        assert!(imported_authority.same_permit(&expected));
        assert!(
            imported_req
                .take_owned_ephemeral_private_file_consumer()
                .is_none()
        );
    }
}
