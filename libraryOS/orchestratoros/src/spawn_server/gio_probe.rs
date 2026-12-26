//! Diagnostic data for the one fixed GIO ELF, retained through the ordinary
//! EndpointBound transaction. This adds no spawn or address-space authority.
use super::{InitialImageEndpointRequestContextV1, SpawnStdoutSinkBinding};
use abi::spawn::SpawnRequestRefV3;
use libos_common::gio_probe::{self as wire, SpawnIdentityV1};

pub(super) fn candidate(req: &SpawnRequestRefV3<'_>) -> bool {
    req.argv()
        .next()
        .is_some_and(|a| req.str_slice(a) == wire::ENTRY_PATH)
}

/// Non-Copy, Orchestrator-private admission. Only the trusted captured ingress
/// and a Kernel-rootfs canonical recipe construct it; metadata/argv never do.
pub(super) struct Admission {
    v2_payload_digest: [u8; 32],
}
impl Admission {
    pub(super) fn consume(self, req: &abi::spawn::SpawnRequestRefV2<'_>) -> Result<(), ()> {
        (wire::digest(req.validated_payload()) == self.v2_payload_digest)
            .then_some(())
            .ok_or(())
    }
}
pub(super) fn admit(
    context: &InitialImageEndpointRequestContextV1<'_>,
    transport_owner: u32,
    sink: Option<SpawnStdoutSinkBinding>,
    mut read: impl FnMut(&str) -> Option<alloc::vec::Vec<u8>>,
) -> Result<Admission, ()> {
    let sink = sink.ok_or(())?;
    let lease = &context.endpoint.endpoint_lease;
    if context.original_spawn_abi_version != abi::spawn::SPAWN_REQUEST_ABI_V3 as u16
        || context.endpoint.request_sequence == 0
        || abi::proc::validate_spawn_endpoint_lease_v1(
            lease,
            libos_common::spawn_policy::ORCHESTRATOROS_PID,
        )
        .is_err()
        || transport_owner != abi::spawn::SPAWN_RING_OWNER_DISPLAYOS
        || !abi::spawn::spawn_trace_requires_stdout_sink_binding(context.trace_id)
        || sink.trace_id != context.trace_id
        || sink.control_seq == 0
        || !sink.capability.is_structurally_valid_strict()
        || sink.capability.owner_pid != libos_common::spawn_policy::DISPLAYOS_PID
    {
        return Err(());
    }
    let image = read(wire::ENTRY_PATH).ok_or(())?;
    let expected = wire::spawn_request(&image).ok_or(())?;
    // Full bytes comparison also rejects unreferenced padding, trailing bytes,
    // extra knobs/mounts/caps and alternate env/argv/budget encodings.
    if context.original_validated_payload != expected {
        return Err(());
    }
    let req = abi::spawn::validate_spawn_request_v3(&expected).map_err(|_| ())?;
    let v2 = super::build_spawn_request_v2_from_v3(&req).map_err(|_| ())?;
    Ok(Admission {
        v2_payload_digest: wire::digest(&v2),
    })
}

#[derive(Clone, Copy)]
pub(super) struct Loaded {
    load: ioos::elf::LinuxElfLoadReceiptV1,
    image_digest: [u8; 32],
    snapshot_digest: [u8; 32],
}
impl Loaded {
    pub(super) fn retain(
        snapshot: &ioos::elf::ResolvedLinuxElfSnapshot,
        load: ioos::elf::LinuxElfLoadReceiptV1,
    ) -> Self {
        Self {
            load,
            image_digest: wire::digest(snapshot.main_bytes()),
            snapshot_digest: snapshot.digest().0,
        }
    }
    /// Called only after the validated admitted ACK, actual initial activation
    /// and active cleanup-ledger publication. The ring binds its real trace.
    pub(super) fn draft(
        self,
        seq: u64,
        pid: u32,
        transaction_generation: u64,
        admitted: &abi::execution_lifecycle::ExecutionLifecycleAdmittedReceiptV1,
    ) -> Option<SpawnIdentityV1> {
        if admitted.permit.target_pid != pid {
            return None;
        }
        let v = SpawnIdentityV1 {
            request_seq: seq,
            request_trace: 0,
            pid,
            pid_generation: abi::proc::pid_generation_v1(pid),
            transaction_generation,
            mirror_generation: admitted.admitted_mirror_generation,
            address_root: admitted.target_root,
            address_space_incarnation: admitted.target_address_space_incarnation,
            address_revision: admitted.target_address_revision,
            main_load_bias: self.load.main_load_bias,
            main_entry: self.load.main_entry,
            interpreter_load_bias: self.load.interpreter_load_bias,
            dispatch_entry: self.load.dispatch_entry,
            image_digest: self.image_digest,
            load_snapshot_digest: self.snapshot_digest,
            admitted_receipt_digest: admitted.receipt_digest.0,
        };
        v.valid_draft().then_some(v)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use abi::{capability::CapToken, spawn::SpawnRequestV3};
    fn context(bytes: &[u8]) -> InitialImageEndpointRequestContextV1<'_> {
        let pid = libos_common::spawn_policy::ORCHESTRATOROS_PID;
        InitialImageEndpointRequestContextV1 {
            endpoint: super::super::ConsumerEndpointRequestContext {
                endpoint_lease: abi::proc::SpawnEndpointLeaseV1 {
                    version: abi::proc::SPAWN_ENDPOINT_LEASE_VERSION_V1,
                    size: abi::proc::SPAWN_ENDPOINT_LEASE_SIZE_V1,
                    endpoint_pid: pid,
                    generation: 1,
                    token: CapToken {
                        res_id: abi::capability::ResId::make(
                            abi::proc::SPAWN_ENDPOINT_RESOURCE_TYPE,
                            pid,
                        )
                        .0,
                        rights: abi::capability::Rights::S.bits(),
                        mac: 1,
                    },
                },
                request_sequence: 5,
            },
            trace_id: abi::spawn::SPAWN_TRACE_STDOUT_SINK_BINDING_REQUIRED | 9,
            original_spawn_abi_version: 3,
            original_validated_payload: bytes,
        }
    }
    fn sink() -> SpawnStdoutSinkBinding {
        SpawnStdoutSinkBinding {
            trace_id: abi::spawn::SPAWN_TRACE_STDOUT_SINK_BINDING_REQUIRED | 9,
            control_seq: 4,
            capability: abi::log::LogSinkCapabilityV1 {
                version: abi::log::LOG_SINK_CAPABILITY_VERSION_V1,
                flags: abi::log::LOG_SINK_CAPABILITY_FLAG_STRICT,
                sink_id: 1,
                owner_pid: 2,
                generation: 1,
                token: CapToken {
                    res_id: abi::log::log_sink_resource_id(1, 1),
                    rights: abi::log::LOG_SINK_CAPABILITY_REQUIRED_RIGHTS,
                    mac: 1,
                },
            },
        }
    }
    const IMAGE: &[u8] = b"\x7fELF fixed probe snapshot";
    fn read(path: &str) -> Option<alloc::vec::Vec<u8>> {
        assert_eq!(path, wire::ENTRY_PATH);
        Some(IMAGE.to_vec())
    }
    #[test]
    fn fixed_factory_mints_only_private_exact_v2_admission() {
        let bytes = wire::spawn_request(IMAGE).unwrap();
        let c = context(&bytes);
        let admission = admit(
            &c,
            abi::spawn::SPAWN_RING_OWNER_DISPLAYOS,
            Some(sink()),
            read,
        )
        .unwrap();
        let req = abi::spawn::validate_spawn_request_v3(&bytes).unwrap();
        assert!(candidate(&req));
        assert!(super::super::enforce_spawn_request_v3_policy(1, &req).is_err()); // General NONE stays refused.
        let v2 = super::super::build_spawn_request_v2_from_v3(&req).unwrap();
        let r = abi::spawn::validate_spawn_request_v2(&v2).unwrap();
        assert!(!super::super::stdout_sink_binding_posture_allowed(&r)); // Merely GIO-looking argv grants nothing.
        assert!(admission.consume(&r).is_ok());
        let admission = admit(
            &c,
            abi::spawn::SPAWN_RING_OWNER_DISPLAYOS,
            Some(sink()),
            read,
        )
        .unwrap();
        let mut drift = v2.clone();
        drift[r.env().next().unwrap().off as usize] ^= 1;
        assert!(
            admission
                .consume(&abi::spawn::validate_spawn_request_v2(&drift).unwrap())
                .is_err()
        );
    }
    #[test]
    fn fixed_recipe_preserves_the_actual_user_namespace_lease() {
        use super::super::{
            EffectiveBudget, FreshClaimOwnerInventoryV1, SpawnFlavor, SpawnPlan,
            apply_namespace_hint_policy_to_spawn_plan, build_namespace_plan,
        };
        use abi::namespace::NamespaceId;
        let bytes = wire::spawn_request(IMAGE).unwrap();
        let admission = admit(
            &context(&bytes),
            abi::spawn::SPAWN_RING_OWNER_DISPLAYOS,
            Some(sink()),
            read,
        )
        .unwrap();
        let req = abi::spawn::validate_spawn_request_v3(&bytes).unwrap();
        let v2 = super::super::build_spawn_request_v2_from_v3(&req).unwrap();
        let req = abi::spawn::validate_spawn_request_v2(&v2).unwrap();
        admission.consume(&req).unwrap();
        assert!(req.header.namespace_hint.is_unbound());
        let (namespace_plan, lease) = build_namespace_plan(SpawnFlavor::UserPosix).unwrap();
        let lease = lease.unwrap();
        let identity = lease.identity();
        let mut plan = SpawnPlan {
            plan: namespace_plan,
            cap_count: 0,
            budget: EffectiveBudget {
                cpu_weight: 0,
                mem_bytes: 0,
                io_bytes_per_sec: 0,
            },
            dynamic_namespace_lease: Some(lease),
            fresh_claim_owners: Some(FreshClaimOwnerInventoryV1::new()),
        };
        let config = plan.plan.namespace_config();
        apply_namespace_hint_policy_to_spawn_plan(
            9,
            abi::spawn::SandboxServiceKind::USER,
            req.header.namespace_hint,
            &mut plan,
        )
        .unwrap();
        assert_eq!(plan.dynamic_namespace_identity(), Some(identity));
        assert_eq!(plan.plan.namespace_config(), config);
        for hint in [
            NamespaceId::new(libos_common::spawn_policy::USER_NAMESPACE_OCI_STAGING_ID),
            NamespaceId::root(),
            NamespaceId::new(identity.namespace_id + 1),
        ] {
            assert!(
                apply_namespace_hint_policy_to_spawn_plan(
                    9,
                    abi::spawn::SandboxServiceKind::USER,
                    hint,
                    &mut plan,
                )
                .is_err()
            );
            assert_eq!(plan.dynamic_namespace_identity(), Some(identity));
            assert_eq!(plan.plan.namespace_config(), config);
        }
        // Drop retains the product's exact precommit lease abort ownership.
        drop(plan);
    }
    #[test]
    fn factory_rejects_wrong_owner_trace_sink_missing_rootfs_and_payload_drift() {
        let bytes = wire::spawn_request(IMAGE).unwrap();
        let c = context(&bytes);
        let owner = abi::spawn::SPAWN_RING_OWNER_DISPLAYOS;
        assert!(admit(&c, abi::spawn::SPAWN_RING_OWNER_IOOS, Some(sink()), read).is_err());
        assert!(admit(&c, owner, None, read).is_err());
        let mut s = sink();
        s.trace_id ^= 1;
        assert!(admit(&c, owner, Some(s), read).is_err());
        let mut s = sink();
        s.capability.owner_pid = 3;
        assert!(admit(&c, owner, Some(s), read).is_err());
        assert!(admit(&c, owner, Some(sink()), |_| None).is_err());
        assert!(
            admit(&c, owner, Some(sink()), |_| Some(
                b"\x7fELF another image".to_vec()
            ))
            .is_err()
        );
        for change in 0..10 {
            let mut bad = bytes.clone();
            let mut h = unsafe { core::ptr::read_unaligned(bad.as_ptr().cast::<SpawnRequestV3>()) };
            match change {
                0 => h.wayland.flags = 1,
                1 => h.portal.flags = 1,
                2 => h.ime.flags = 1,
                3 => h.caps.required.len = 1,
                4 => h.mounts.len = 1,
                5 => h.argv.len += 1,
                6 => h.env.len = 0,
                7 => h.namespace_hint = abi::namespace::NamespaceId::root(),
                8 => {
                    h.namespace_hint = abi::namespace::NamespaceId::new(
                        libos_common::spawn_policy::USER_NAMESPACE_OCI_STAGING_ID,
                    )
                }
                _ => h.integrity.policy = abi::spawn::IntegrityPolicy::ALLOW_UNSIGNED,
            };
            unsafe {
                core::ptr::write_unaligned(bad.as_mut_ptr().cast::<SpawnRequestV3>(), h);
            }
            assert!(
                admit(&context(&bad), owner, Some(sink()), read).is_err(),
                "defect {change}"
            );
        }
    }
}
