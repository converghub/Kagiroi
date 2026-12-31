use kagiroi_compat_rt::{exo_alloc_and_map, exo_claim_with_disposition, exo_page_map_rootless};

#[cfg(test)]
fn apply_kex_manifest_policy_caps(
    seq: u64,
    kind: SandboxServiceKind,
    caps_required: &[abi::spawn::CapSpecV1],
    caps_optional: &[abi::spawn::CapSpecV1],
    kex: &ukex::KexView<'_>,
    plan: &mut NamespaceProvisioningPlan,
    fresh_claim_owners: &mut FreshClaimOwnerInventoryV1,
) -> Result<(), SpawnFailure> {
    apply_kex_manifest_policy_caps_with(KexManifestPolicyCapsWithInput {
        seq,
        kind,
        caps_required,
        caps_optional,
        kex,
        plan,
        fresh_claim_owners,
        claim: exo_claim_with_disposition,
        revoke: cap::revoke,
    })
}

struct VerifiedKexManifestPolicyCapsInput<'a> {
    seq: u64,
    kind: SandboxServiceKind,
    caps_required: &'a [abi::spawn::CapSpecV1],
    caps_optional: &'a [abi::spawn::CapSpecV1],
    kex: &'a ukex::KexView<'a>,
    integrity_policy: IntegrityPolicy,
    expected_hash: Option<&'a [u8]>,
    plan: &'a mut SpawnPlan,
}

fn apply_verified_kex_manifest_policy_caps(
    input: VerifiedKexManifestPolicyCapsInput<'_>,
) -> Result<(), SpawnFailure> {
    let VerifiedKexManifestPolicyCapsInput {
        seq,
        kind,
        caps_required,
        caps_optional,
        kex,
        integrity_policy,
        expected_hash,
        plan,
    } = input;
    let Some((namespace_plan, fresh_claim_owners)) = plan.active_claim_parts_mut() else {
        return Err(SpawnFailure::internal(SPAWN_REASON_INTERNAL));
    };
    apply_verified_kex_manifest_policy_caps_with(VerifiedKexManifestPolicyCapsWithInput {
        seq,
        kind,
        caps_required,
        caps_optional,
        kex,
        integrity_policy,
        expected_hash,
        plan: namespace_plan,
        fresh_claim_owners,
        claim: exo_claim_with_disposition,
        revoke: cap::revoke,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct RequestedCapBinding {
    rights: u32,
    required: bool,
}

struct KexManifestPolicyCapsWithInput<'a, FClaim, FRevoke> {
    seq: u64,
    kind: SandboxServiceKind,
    caps_required: &'a [abi::spawn::CapSpecV1],
    caps_optional: &'a [abi::spawn::CapSpecV1],
    kex: &'a ukex::KexView<'a>,
    plan: &'a mut NamespaceProvisioningPlan,
    fresh_claim_owners: &'a mut FreshClaimOwnerInventoryV1,
    claim: FClaim,
    revoke: FRevoke,
}

fn apply_kex_manifest_policy_caps_with<FClaim, FRevoke>(
    input: KexManifestPolicyCapsWithInput<'_, FClaim, FRevoke>,
) -> Result<(), SpawnFailure>
where
    FClaim: FnMut(
        ResId,
        Rights,
    ) -> libos_common::Result<(Capability, abi::capability::ClaimDispositionV1)>,
    FRevoke: FnMut(&Capability) -> libos_common::Result<()>,
{
    let KexManifestPolicyCapsWithInput {
        seq,
        kind,
        caps_required,
        caps_optional,
        kex,
        plan,
        fresh_claim_owners,
        claim,
        revoke,
    } = input;
    let mut claim = claim;
    let mut revoke = revoke;
    if kex.header().cap_count == 0 {
        if !caps_required.is_empty() || !caps_optional.is_empty() {
            serial_println!(
                "[ORCH][SPAWN] manifest deny seq={} reason=req_caps_no_manifest",
                seq
            );
            return Err(SpawnFailure::denied(SPAWN_REASON_POLICY_DENY));
        }
        return Ok(());
    }

    let mut audit = ManifestAudit::default();
    let mut resolved: alloc::vec::Vec<ResolvedManifestCap> = alloc::vec::Vec::new();

    for entry in kex.cap_manifest_entries() {
        audit.requested = audit.requested.saturating_add(1);
        let name = match kex.cap_name(&entry) {
            Ok(name) => name,
            Err(_) => {
                serial_println!("[ORCH][SPAWN] manifest deny seq={} reason=bad_name", seq);
                return Err(SpawnFailure::denied(SPAWN_REASON_POLICY_DENY));
            }
        };
        let required = match entry.bind {
            KEX_CAP_BIND_REQUIRED => true,
            KEX_CAP_BIND_OPTIONAL => false,
            _ => {
                serial_println!(
                    "[ORCH][SPAWN] manifest deny seq={} name={} reason=bind",
                    seq,
                    name
                );
                return Err(SpawnFailure::denied(SPAWN_REASON_POLICY_DENY));
            }
        };
        if entry.policy != KEX_CAP_POLICY_STRICT || entry.flags != 0 || entry.reserved != 0 {
            serial_println!(
                "[ORCH][SPAWN] manifest deny seq={} name={} reason=policy",
                seq,
                name
            );
            if required {
                return Err(SpawnFailure::denied(SPAWN_REASON_POLICY_DENY));
            }
            audit.denied_optional = audit.denied_optional.saturating_add(1);
            continue;
        }
        let Some(rule) = spawn_policy::cap_manifest_rule(kind, name) else {
            serial_println!(
                "[ORCH][SPAWN] manifest deny seq={} name={} reason=unknown",
                seq,
                name
            );
            if required {
                return Err(SpawnFailure::denied(SPAWN_REASON_POLICY_DENY));
            }
            audit.denied_optional = audit.denied_optional.saturating_add(1);
            continue;
        };
        if entry.rights == 0 || entry.rights > u32::MAX as u64 {
            serial_println!(
                "[ORCH][SPAWN] manifest deny seq={} name={} reason=rights",
                seq,
                name
            );
            if required {
                return Err(SpawnFailure::denied(SPAWN_REASON_POLICY_DENY));
            }
            audit.denied_optional = audit.denied_optional.saturating_add(1);
            continue;
        }
        let rights = entry.rights as u32;
        if (rights & !rule.rights) != 0 {
            serial_println!(
                "[ORCH][SPAWN] manifest deny seq={} name={} reason=rights_mask req=0x{:x} allow=0x{:x}",
                seq,
                name,
                rights,
                rule.rights
            );
            if required {
                return Err(SpawnFailure::denied(SPAWN_REASON_POLICY_DENY));
            }
            audit.denied_optional = audit.denied_optional.saturating_add(1);
            continue;
        }
        if entry.type_tag != 0 && entry.type_tag != (rule.res_id >> 28) {
            serial_println!(
                "[ORCH][SPAWN] manifest deny seq={} name={} reason=type tag=0x{:x}",
                seq,
                name,
                entry.type_tag
            );
            if required {
                return Err(SpawnFailure::denied(SPAWN_REASON_POLICY_DENY));
            }
            audit.denied_optional = audit.denied_optional.saturating_add(1);
            continue;
        }

        let requested = requested_cap_binding(
            caps_required,
            caps_optional,
            rule.res_id,
            rule.domain,
            rights,
        )?;
        let Some((rights, attach_required)) = manifest_grant_binding(rights, required, requested)
        else {
            continue;
        };
        resolved.push(ResolvedManifestCap {
            res_id: rule.res_id,
            rights,
            domain: rule.domain,
            required: attach_required,
        });
    }

    validate_requested_caps_against_resolved(seq, caps_required, &resolved, true, &mut audit)?;
    validate_requested_caps_against_resolved(seq, caps_optional, &resolved, false, &mut audit)?;

    let mut ledger = FreshClaimLedgerV1::new(plan, &mut revoke)?;
    for entry in &resolved {
        let res = ResId::new(entry.res_id);
        let rights = Rights::from_bits_truncate(entry.rights);
        if !rights.contains(Rights::S) {
            if entry.required {
                return Err(SpawnFailure::denied(SPAWN_REASON_POLICY_DENY));
            }
            audit.denied_optional = audit.denied_optional.saturating_add(1);
            continue;
        }
        match ledger.claim_and_attach(entry.domain, res, rights, !entry.required, &mut claim) {
            ClaimAttachResult::Added => {
                audit.granted = audit.granted.saturating_add(1);
            }
            ClaimAttachResult::AlreadyPresent => {}
            ClaimAttachResult::ClaimFailed => {
                if entry.required {
                    return Err(SpawnFailure::denied(SPAWN_REASON_POLICY_DENY));
                }
                audit.denied_optional = audit.denied_optional.saturating_add(1);
            }
            ClaimAttachResult::AddFailed => {
                return Err(SpawnFailure::denied(SPAWN_REASON_POLICY_DENY));
            }
        }
    }

    serial_println!(
        "[ORCH][SPAWN] manifest seq={} req={} grant={} deny_req={} deny_opt={}",
        seq,
        audit.requested,
        audit.granted,
        audit.denied_required,
        audit.denied_optional
    );
    ledger.commit_into(fresh_claim_owners);
    Ok(())
}

struct VerifiedKexManifestPolicyCapsWithInput<'a, FClaim, FRevoke> {
    seq: u64,
    kind: SandboxServiceKind,
    caps_required: &'a [abi::spawn::CapSpecV1],
    caps_optional: &'a [abi::spawn::CapSpecV1],
    kex: &'a ukex::KexView<'a>,
    integrity_policy: IntegrityPolicy,
    expected_hash: Option<&'a [u8]>,
    plan: &'a mut NamespaceProvisioningPlan,
    fresh_claim_owners: &'a mut FreshClaimOwnerInventoryV1,
    claim: FClaim,
    revoke: FRevoke,
}

fn apply_verified_kex_manifest_policy_caps_with<FClaim, FRevoke>(
    input: VerifiedKexManifestPolicyCapsWithInput<'_, FClaim, FRevoke>,
) -> Result<(), SpawnFailure>
where
    FClaim: FnMut(
        ResId,
        Rights,
    ) -> libos_common::Result<(Capability, abi::capability::ClaimDispositionV1)>,
    FRevoke: FnMut(&Capability) -> libos_common::Result<()>,
{
    let VerifiedKexManifestPolicyCapsWithInput {
        seq,
        kind,
        caps_required,
        caps_optional,
        kex,
        integrity_policy,
        expected_hash,
        plan,
        fresh_claim_owners,
        claim,
        revoke,
    } = input;
    verify_kex_integrity_for_spawn(kex, integrity_policy, expected_hash)?;
    apply_kex_manifest_policy_caps_with(KexManifestPolicyCapsWithInput {
        seq,
        kind,
        caps_required,
        caps_optional,
        kex,
        plan,
        fresh_claim_owners,
        claim,
        revoke,
    })
}

fn requested_cap_binding(
    caps_required: &[abi::spawn::CapSpecV1],
    caps_optional: &[abi::spawn::CapSpecV1],
    res_id: u32,
    domain: CapabilityDomain,
    allowed_rights: u32,
) -> Result<Option<RequestedCapBinding>, SpawnFailure> {
    let required =
        requested_cap_binding_in_specs(caps_required, res_id, domain, allowed_rights, true)?;
    let optional =
        requested_cap_binding_in_specs(caps_optional, res_id, domain, allowed_rights, false)?;
    Ok(required.or(optional))
}

fn requested_cap_binding_in_specs(
    specs: &[abi::spawn::CapSpecV1],
    res_id: u32,
    domain: CapabilityDomain,
    allowed_rights: u32,
    required: bool,
) -> Result<Option<RequestedCapBinding>, SpawnFailure> {
    for spec in specs {
        if spec.res_id != res_id || spec.domain != domain {
            continue;
        }
        if spec.flags != 0 || spec.reserved != 0 || spec.rights == 0 {
            return Err(SpawnFailure::denied(SPAWN_REASON_POLICY_DENY));
        }
        if (spec.rights & !allowed_rights) != 0 {
            return Err(SpawnFailure::denied(SPAWN_REASON_POLICY_DENY));
        }
        return Ok(Some(RequestedCapBinding {
            rights: spec.rights,
            required,
        }));
    }
    Ok(None)
}

fn validate_requested_caps_against_resolved(
    seq: u64,
    specs: &[abi::spawn::CapSpecV1],
    resolved: &[ResolvedManifestCap],
    required: bool,
    audit: &mut ManifestAudit,
) -> Result<(), SpawnFailure> {
    for spec in specs {
        if spec.flags != 0
            || spec.reserved != 0
            || spec.rights == 0
            || !resolved_allows_cap(resolved, spec)
        {
            serial_println!(
                "[ORCH][SPAWN] manifest deny seq={} reason=req_caps res=0x{:08x}",
                seq,
                spec.res_id
            );
            if required {
                audit.denied_required = audit.denied_required.saturating_add(1);
            } else {
                audit.denied_optional = audit.denied_optional.saturating_add(1);
            }
            return Err(SpawnFailure::denied(SPAWN_REASON_POLICY_DENY));
        }
    }
    Ok(())
}

fn resolved_allows_cap(resolved: &[ResolvedManifestCap], spec: &abi::spawn::CapSpecV1) -> bool {
    resolved.iter().any(|entry| {
        entry.res_id == spec.res_id
            && entry.domain == spec.domain
            && (spec.rights & !entry.rights) == 0
    })
}

fn manifest_grant_binding(
    manifest_rights: u32,
    manifest_required: bool,
    requested: Option<RequestedCapBinding>,
) -> Option<(u32, bool)> {
    match requested {
        Some(binding) => Some((binding.rights, manifest_required || binding.required)),
        None if manifest_required => Some((manifest_rights, true)),
        None => None,
    }
}

fn record_user_namespaces(flavor: SpawnFlavor, plan: &NamespaceProvisioningPlan) {
    if !matches!(flavor, SpawnFlavor::UserPosix | SpawnFlavor::UserWindows) {
        return;
    }
    let cfg = plan.namespace_config();
    if cfg.fs.raw() == cfg.pid.raw() {
        record_user_namespace(cfg.fs);
        return;
    }
    record_user_namespace(cfg.fs);
    record_user_namespace(cfg.pid);
}

fn whitelist_entry(
    entries: &[CapWhitelistEntry],
    res_id: u32,
    domain: CapabilityDomain,
) -> Option<&CapWhitelistEntry> {
    entries
        .iter()
        .find(|entry| entry.res_id == res_id && entry.domain == domain)
}

fn map_stack_for_spawn(
    proc_cap: &uproc::ProcCap,
    kex_view: &ukex::KexView<'_>,
    flavor: SpawnFlavor,
) -> libos_common::Result<()> {
    let stack_top = stack_top_for_spawn(flavor);
    let default_pages = default_stack_pages_for_flavor(flavor);
    let stack_pages = kex_stack_pages(kex_view, default_pages);
    let top_page_base = (stack_top - 8usize) & !0xFFFusize;
    for i in 0..stack_pages {
        let vaddr = top_page_base - (i * 4096usize);
        let perm = libos_common::cap::Perm::R | libos_common::cap::Perm::W;
        exo_alloc_and_map(proc_cap.root_authority(), vaddr, perm)?;
    }
    Ok(())
}

fn native_display_bootinfo_target(
    pid: u32,
    gio: bool,
    hardware_display: bool,
) -> Result<BootInfoLiteKind, SpawnRingError> {
    if pid != spawn_policy::DISPLAYOS_PID || (gio && hardware_display) {
        return Err(SpawnRingError::BadLayout);
    }
    Ok(if gio {
        BootInfoLiteKind::cpu_display(pid)
    } else {
        BootInfoLiteKind::display(pid)
    })
}

fn reserved_bootinfo_target_for_flavor(
    flavor: SpawnFlavor,
    pid: u32,
) -> Result<BootInfoLiteKind, SpawnRingError> {
    match flavor {
        SpawnFlavor::Storage => Ok(BootInfoLiteKind::storage(pid)),
        SpawnFlavor::Network => Ok(BootInfoLiteKind::network(pid)),
        SpawnFlavor::Diagnostics => Ok(BootInfoLiteKind::diagnostics(pid)),
        SpawnFlavor::Display => native_display_bootinfo_target(
            pid,
            cfg!(feature = "gio-proxy-diagnostic"),
            cfg!(any(
                feature = "mac-graphics-workload",
                feature = "mac-graphics-interaction12",
                feature = "hello-hotload"
            )),
        ),
        _ => Err(SpawnRingError::BadLayout),
    }
}

fn prepare_bootinfo_for_spawn(
    plan: &mut NamespaceProvisioningPlan,
    flavor: SpawnFlavor,
    request_doorbell: Option<Capability>,
    user_app_net_slot: Option<usize>,
    rootfs: Option<BootInfoRootFs<'_>>,
    mounts: &[BootInfoMount<'_>],
) -> Result<bootinfo_lite::BootInfoGrantPlanV1, SpawnRingError> {
    let target = match flavor {
        SpawnFlavor::Storage
        | SpawnFlavor::Network
        | SpawnFlavor::Diagnostics
        | SpawnFlavor::Display => {
            let pid = plan
                .bootstrap_reserved_target_pid()
                .ok_or(SpawnRingError::BadLayout)?;
            let exact = reserved_bootinfo_target_for_flavor(flavor, pid)?;
            BootInfoCreationTargetV1::ExactReserved(exact)
        }
        SpawnFlavor::AgentWorkspaceBroker | SpawnFlavor::UserPosix | SpawnFlavor::UserWindows => {
            if plan.bootstrap_reserved_target_pid().is_some() {
                return Err(SpawnRingError::BadLayout);
            }
            BootInfoCreationTargetV1::DynamicMinimal
        }
    };
    if let BootInfoCreationTargetV1::ExactReserved(exact) = target {
        if bootinfo_lite::preflight_diagnostics_bootstrap(exact)
            .map_err(|_| SpawnRingError::BadLayout)?
            .is_some()
        {
            return Err(SpawnRingError::BadLayout);
        }
    }
    if matches!(target, BootInfoCreationTargetV1::ExactReserved(exact) if exact.requires_input_activation())
    {
        // The controller retains all Root/Endpoint/Domain/Binding operands.
        // Unavailable-before-discovery grants no input authority; a discovered
        // but incomplete PCI lane blocks the proposal. Creation stays gated.
        create_diagnostic::step(
            plan.bootstrap_reserved_target_pid(),
            libos_common::input_create_diagnostic::Frontier::InputProposal,
            || {
                crate::iommu_bootstrap::append_display_binding_proposal(plan)
                    .map_err(|_| libos_common::Error::PermissionDenied)
            },
        )
        .map_err(|_| SpawnRingError::BadLayout)?;
    }
    if matches!(target, BootInfoCreationTargetV1::ExactReserved(exact) if exact.requires_storage_activation())
    {
        create_diagnostic::step(
            plan.bootstrap_reserved_target_pid(),
            libos_common::input_create_diagnostic::Frontier::InputProposal,
            || {
                crate::iommu_bootstrap::append_storage_binding_proposal(plan)
                    .map_err(|_| libos_common::Error::PermissionDenied)
            },
        )
        .map_err(|_| SpawnRingError::BadLayout)?;
    }
    if matches!(target, BootInfoCreationTargetV1::ExactReserved(exact) if exact.is_network_role()) {
        create_diagnostic::step(
            plan.bootstrap_reserved_target_pid(),
            libos_common::input_create_diagnostic::Frontier::InputProposal,
            || {
                crate::iommu_bootstrap::append_network_binding_proposal(plan)
                    .map_err(|_| libos_common::Error::PermissionDenied)
            },
        )
        .map_err(|_| SpawnRingError::BadLayout)?;
    }
    create_diagnostic::step(
        plan.bootstrap_reserved_target_pid(),
        libos_common::input_create_diagnostic::Frontier::BootInfoPrepare,
        || bootinfo_lite::prepare_for_creation(target, rootfs, mounts),
    )
    .and_then(|bootinfo| {
        let bootinfo = if let Some(slot) = user_app_net_slot {
            if !matches!(target, BootInfoCreationTargetV1::DynamicMinimal)
                || flavor != SpawnFlavor::UserPosix
                || !abi::net::is_user_network_slot(slot)
            {
                return Err(libos_common::Error::PermissionDenied);
            }
            bootinfo.with_user_net_socket_slot(slot)?
        } else {
            bootinfo
        };
        // NetworkOS wakes the Root after publishing its admission doorbell.
        let bootinfo = if matches!(target,
            BootInfoCreationTargetV1::ExactReserved(exact) if exact.is_network_role())
        {
            bootinfo.with_network_admission_notify(bootinfo_lite::network_admission::notify()?)?
        } else {
            bootinfo
        };
        let bootinfo = if matches!(target,
            BootInfoCreationTargetV1::ExactReserved(exact) if exact.cpu_only())
        {
            bootinfo.with_cpu_request_doorbell(
                request_doorbell.ok_or(libos_common::Error::PermissionDenied)?,
            )?
        } else {
            bootinfo
        };
        // A native socket client gets the NetworkOS admission doorbell with
        // its pages. Unpublished: bind_plan refuses a dynamic client, and a
        // reserved service is delegated by the Root loop after NetworkOS ran.
        let mut deferred_admission = None;
        let bootinfo = if bootinfo.native_socket_client()? {
            match bootinfo_lite::network_admission::current() {
                Some(doorbell) => bootinfo.with_network_admission(doorbell)?,
                None => {
                    deferred_admission = plan.bootstrap_reserved_target_pid();
                    bootinfo
                }
            }
        } else {
            bootinfo
        };
        let bound = create_diagnostic::step(
            plan.bootstrap_reserved_target_pid(),
            libos_common::input_create_diagnostic::Frontier::BootInfoBind,
            || bootinfo.bind_plan(plan),
        )?;
        if let Some(pid) = deferred_admission {
            bootinfo_lite::network_admission::defer(pid);
        }
        Ok(bound)
    })
    .map_err(|_| SpawnRingError::BadLayout)
}

fn default_stack_pages_for_flavor(flavor: SpawnFlavor) -> usize {
    match flavor {
        SpawnFlavor::Network => DEFAULT_STACK_PAGES_NETWORK_SERVICE,
        SpawnFlavor::Storage
        | SpawnFlavor::Diagnostics
        | SpawnFlavor::Display
        | SpawnFlavor::AgentWorkspaceBroker => DEFAULT_STACK_PAGES_SERVICE,
        // exec carries the initial vDSO only at the same address. Its page
        // sits below the stack guard and contains the signal restorer.
        SpawnFlavor::UserPosix => abi::image_replacement::INITIAL_STACK_PAGES_V1,
        SpawnFlavor::UserWindows => DEFAULT_STACK_PAGES_USER,
    }
}

fn stack_top_for_spawn(_flavor: SpawnFlavor) -> usize {
    let mut stack_top: usize = if cfg!(target_arch = "aarch64") {
        0x0000_0000_3FFF_FFF8usize
    } else {
        0x0000_0000_7FFF_FFF8usize
    };
    stack_top = stack_top.saturating_sub(0x10000);
    stack_top & !0xFusize
}

fn kex_stack_pages(view: &ukex::KexView<'_>, default_pages: usize) -> usize {
    let bytes = view.header().initial_stack_size as usize;
    if bytes == 0 {
        return default_pages;
    }
    bytes.div_ceil(4096).max(default_pages)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ServiceCapabilityCustody {
    SharedCache,
    Claim(abi::capability::ClaimDispositionV1),
}

fn attach_service_capability_to_plan(
    plan: &mut NamespaceProvisioningPlan,
    fresh_claim_owners: &mut FreshClaimOwnerInventoryV1,
    cap: Capability,
    custody: ServiceCapabilityCustody,
) -> libos_common::Result<()> {
    attach_service_capability_to_plan_with(plan, fresh_claim_owners, cap, custody, cap::revoke)
}

fn attach_service_capability_to_plan_with<FRevoke>(
    plan: &mut NamespaceProvisioningPlan,
    fresh_claim_owners: &mut FreshClaimOwnerInventoryV1,
    cap: Capability,
    custody: ServiceCapabilityCustody,
    mut revoke: FRevoke,
) -> libos_common::Result<()>
where
    FRevoke: FnMut(&Capability) -> libos_common::Result<()>,
{
    let domain = CapabilityDomain::GENERIC;
    let (posture, owner) = match custody {
        ServiceCapabilityCustody::SharedCache
        | ServiceCapabilityCustody::Claim(
            abi::capability::ClaimDispositionV1::AlreadyOwnedByCaller,
        ) => (CapabilityRollbackPosture::RetainShared, None),
        ServiceCapabilityCustody::Claim(abi::capability::ClaimDispositionV1::NewlyAcquired) => (
            CapabilityRollbackPosture::RevokeOnRollback,
            Some(FreshClaimRollbackOwnerV1::new(cap)),
        ),
    };
    match plan.add_capability_for_domain_with_rollback_posture(domain, cap, posture) {
        Ok(()) => {
            if let Some(owner) = owner {
                if let Err(owner) = fresh_claim_owners.try_retain(owner) {
                    claim_rollback_custody_overflow_fail_stop(owner);
                }
            }
            Ok(())
        }
        Err(libos_common::namespace_plan::AddCapabilityError::DuplicateExact)
            if posture == CapabilityRollbackPosture::RetainShared =>
        {
            Ok(())
        }
        Err(_) if posture == CapabilityRollbackPosture::RevokeOnRollback => {
            let Some(owner) = owner else {
                return Err(libos_common::Error::IOError);
            };
            revoke_or_retain_fresh_claim_v1(owner, &mut revoke);
            Err(libos_common::Error::IOError)
        }
        Err(libos_common::namespace_plan::AddCapabilityError::DuplicateMismatch) => {
            Err(libos_common::Error::PermissionDenied)
        }
        Err(_) => Err(libos_common::Error::IOError),
    }
}

fn attach_network_capabilities_to_plan(
    plan: &mut NamespaceProvisioningPlan,
    _fresh_claim_owners: &mut FreshClaimOwnerInventoryV1,
    caps: &[Capability],
    custody: ServiceCapabilityCustody,
) -> libos_common::Result<()> {
    if custody != ServiceCapabilityCustody::SharedCache {
        return Err(libos_common::Error::PermissionDenied);
    }
    if plan
        .capabilities()
        .iter()
        .chain(plan.optional_capabilities())
        .any(|grant| {
            caps.iter().any(|cap| cap.res_id == grant.capability.res_id)
                && (grant.domain != CapabilityDomain::NET
                    || grant.rollback_posture != CapabilityRollbackPosture::RetainShared)
        })
    {
        return Err(libos_common::Error::PermissionDenied);
    }
    for cap in caps {
        match plan.add_capability_for_domain_with_rollback_posture(
            CapabilityDomain::NET,
            *cap,
            CapabilityRollbackPosture::RetainShared,
        ) {
            Ok(()) | Err(libos_common::namespace_plan::AddCapabilityError::DuplicateExact) => {}
            Err(_) => return Err(libos_common::Error::PermissionDenied),
        }
    }
    Ok(())
}

fn prepare_service_capability_plan_with<FResolve>(
    seq: u64,
    kind: SandboxServiceKind,
    plan: &mut SpawnPlan,
    resolve_service: FResolve,
) -> Result<(), SpawnFailure>
where
    FResolve: FnOnce(&mut SpawnPlan) -> Result<(), SpawnFailure>,
{
    // The static whitelist bounds request/manifest claims. Check it before
    // the service resolver can act, then append its existing authenticated
    // service grants. Those grants are not caller-supplied generic claims.
    enforce_spawn_plan_whitelist(seq, kind, &plan.plan)?;
    resolve_service(plan)?;
    plan.cap_count = (plan.plan.len() + plan.plan.optional_len()) as u32;
    Ok(())
}

fn resolve_service_grants_into_plan(
    diag_state: &mut DiagGrantState,
    boot_info_ptr: *const BootInfo,
    flavor: SpawnFlavor,
    req_doorbell: Option<Capability>,
    user_app_net_slot: Option<usize>,
    plan: &mut SpawnPlan,
) -> libos_common::Result<()> {
    let Some((namespace_plan, fresh_claim_owners)) = plan.active_claim_parts_mut() else {
        return Err(libos_common::Error::IOError);
    };
    if let Some(slot) = user_app_net_slot {
        if !matches!(flavor, SpawnFlavor::UserPosix) || !abi::net::is_user_network_slot(slot) {
            return Err(libos_common::Error::PermissionDenied);
        }
        let caps = bootinfo_lite::native_net_socket_slot_caps(slot)?;
        attach_network_capabilities_to_plan(
            namespace_plan,
            fresh_claim_owners,
            &caps,
            ServiceCapabilityCustody::SharedCache,
        )?;
        serial_println!(
            "[ORCH][SPAWN] user app net v1 slot planned slot={} contract=official_codex_cli",
            slot
        );
    }
    match flavor {
        SpawnFlavor::Network => {
            let slot = spawn_policy::NET_SLOT_NETWORK;
            match bootinfo_lite::native_net_socket_slot_caps(slot) {
                Ok(caps) => attach_network_capabilities_to_plan(
                    namespace_plan,
                    fresh_claim_owners,
                    &caps,
                    ServiceCapabilityCustody::SharedCache,
                )?,
                Err(libos_common::Error::NotFound) => {
                    serial_println!("[ORCH][SPAWN] net v1 slot missing slot={}", slot);
                }
                Err(err) => return Err(err),
            }
        }
        SpawnFlavor::Diagnostics => {
            let slot = spawn_policy::NET_SLOT_DIAGNOSTICS;
            match bootinfo_lite::native_net_socket_slot_caps(slot) {
                Ok(caps) => attach_network_capabilities_to_plan(
                    namespace_plan,
                    fresh_claim_owners,
                    &caps,
                    ServiceCapabilityCustody::SharedCache,
                )?,
                Err(libos_common::Error::NotFound) => {
                    serial_println!("[ORCH][SPAWN] diag net slot missing slot={}", slot);
                }
                Err(err) => return Err(err),
            }
            match resolve_diagnostics_caps_into_plan(
                diag_state,
                boot_info_ptr,
                namespace_plan,
                fresh_claim_owners,
            ) {
                Ok(()) => {}
                Err(libos_common::Error::NotFound) => {
                    serial_println!("[ORCH][SPAWN] diag rings missing");
                }
                Err(err) => return Err(err),
            }
        }
        SpawnFlavor::Display | SpawnFlavor::AgentWorkspaceBroker => {
            let cap = req_doorbell.ok_or(libos_common::Error::NotFound)?;
            let (claimed, disposition) = claim_boot_cap(&cap)?;
            attach_service_capability_to_plan(
                namespace_plan,
                fresh_claim_owners,
                claimed,
                ServiceCapabilityCustody::Claim(disposition),
            )?;
        }
        _ => {}
    }
    Ok(())
}

fn resolve_diagnostics_caps_into_plan(
    state: &mut DiagGrantState,
    boot_info_ptr: *const BootInfo,
    plan: &mut NamespaceProvisioningPlan,
    fresh_claim_owners: &mut FreshClaimOwnerInventoryV1,
) -> libos_common::Result<()> {
    ensure_telemetry_ring(state, boot_info_ptr)?;
    if let Some(caps) = state.telemetry_caps.as_ref() {
        for cap in caps.iter() {
            let (claimed, disposition) = claim_boot_cap(cap)?;
            attach_service_capability_to_plan(
                plan,
                fresh_claim_owners,
                claimed,
                ServiceCapabilityCustody::Claim(disposition),
            )?;
        }
    }
    if let Some(cap) = state.telemetry_doorbell {
        let (claimed, disposition) = claim_boot_cap(&cap)?;
        attach_service_capability_to_plan(
            plan,
            fresh_claim_owners,
            claimed,
            ServiceCapabilityCustody::Claim(disposition),
        )?;
    }

    if state.log_caps.is_none() {
        let caps = unsafe { log_ring::select_ring_caps_from_bootinfo(boot_info_ptr) }?;
        state.log_caps = Some(caps);
    }
    if let Some(caps) = state.log_caps.as_ref() {
        for cap in caps.iter() {
            let (claimed, disposition) = claim_boot_cap(cap)?;
            attach_service_capability_to_plan(
                plan,
                fresh_claim_owners,
                claimed,
                ServiceCapabilityCustody::Claim(disposition),
            )?;
        }
    }
    Ok(())
}

fn claim_boot_cap(
    cap: &Capability,
) -> libos_common::Result<(Capability, abi::capability::ClaimDispositionV1)> {
    claim_boot_cap_with(cap, exo_claim_with_disposition)
}

fn claim_boot_cap_with<FClaim>(
    cap: &Capability,
    mut claim: FClaim,
) -> libos_common::Result<(Capability, abi::capability::ClaimDispositionV1)>
where
    FClaim: FnMut(
        ResId,
        Rights,
    ) -> libos_common::Result<(Capability, abi::capability::ClaimDispositionV1)>,
{
    let res = ResId::new(cap.res_id);
    let rights = Rights::from_bits_truncate(cap.rights);
    let (observed, disposition) = claim(res, rights)?;
    if observed != *cap || disposition != abi::capability::ClaimDispositionV1::AlreadyOwnedByCaller
    {
        // BootInfo is only an expected identity. Trust begins after the Kernel
        // has pinned and returned the exact resident CapSlot; never replace the
        // trusted cache with a same-resource token reconstructed by claim or
        // with Fresh authority that lacks pre-existing service-plan custody.
        return Err(libos_common::Error::PermissionDenied);
    }
    Ok((observed, disposition))
}

fn ensure_telemetry_ring(
    state: &mut DiagGrantState,
    boot_info_ptr: *const BootInfo,
) -> libos_common::Result<()> {
    if !state.telemetry_mapped {
        let caps = unsafe { telemetry_ring::select_ring_caps_from_bootinfo(boot_info_ptr) }?;
        for (idx, cap) in caps.iter().enumerate() {
            let vaddr = telemetry_ring::TELEMETRY_RING_BASE_UVA
                + idx * telemetry_ring::TELEMETRY_RING_PAGE_SIZE;
            exo_page_map_rootless(cap, vaddr, Perm::R | Perm::W)?;
        }
        state.telemetry_caps = Some(caps);
        state.telemetry_mapped = true;
    }

    if state.telemetry_doorbell.is_none() {
        if let Some(cap) =
            telemetry_ring::try_load_doorbell_cap(telemetry_ring::TELEMETRY_RING_BASE_UVA)
        {
            state.telemetry_doorbell = Some(cap);
        }
    }

    Ok(())
}

fn cap_eq(a: Option<&Capability>, b: Option<&Capability>) -> bool {
    match (a, b) {
        (Some(lhs), Some(rhs)) => {
            lhs.res_id == rhs.res_id && lhs.rights == rhs.rights && lhs.mac == rhs.mac
        }
        (None, None) => true,
        _ => false,
    }
}

fn build_response_packet(
    seq: u64,
    status: u32,
    reason: u32,
    pid: u32,
    cap_count: u32,
) -> SpawnResponsePacket {
    let resp = SpawnResponseV2 {
        status,
        reason,
        pid,
        cap_count,
        req_seq: seq,
    };
    let mut payload = [0u8; size_of::<SpawnResponseV2>()];
    unsafe {
        let ptr = payload.as_mut_ptr() as *mut SpawnResponseV2;
        core::ptr::write_unaligned(ptr, resp);
    }
    SpawnResponsePacket {
        payload,
        owner_flags: abi::spawn::SPAWN_RING_OWNER_UNKNOWN,
        deferred_endpoint_bound: None,
        diagnostic: None,
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct SpawnAuditV3Meta {
    runtime_profile: u32,
    wayland_flags: u32,
    dbus_flags: u32,
    portal_flags: u32,
    ime_flags: u32,
    wayland_socket_len: u32,
    wayland_app_id_len: u32,
    ime_method_len: u32,
    package_store: u32,
    package_app_id_len: u32,
    package_ref_len: u32,
    dbus_allow_count: u32,
    dbus_deny_count: u32,
    portal_iface_count: u32,
    /// Experimental: the Wayland channel pages the requester handed over,
    /// taken out of the capability specs (`wayland_channel`).
    wayland_channel: Option<wayland_channel::ChannelPagesV1>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SpawnAuditInput {
    seq: u64,
    runtime: RuntimeId,
    resp_status: u32,
    resp_reason: u32,
    resp_caps: u32,
    budget_mem: u64,
    budget_cpu_weight: u32,
    flavor: SpawnFlavor,
    v3_meta: Option<SpawnAuditV3Meta>,
}

fn log_spawn_audit(input: SpawnAuditInput) {
    let SpawnAuditInput {
        seq,
        runtime,
        resp_status,
        resp_reason,
        resp_caps,
        budget_mem,
        budget_cpu_weight,
        flavor,
        v3_meta,
    } = input;
    let result_label = if resp_status == SPAWN_RESP_STATUS_OK {
        "ok"
    } else {
        "fail"
    };
    if let Some(meta) = v3_meta {
        serial_println!(
            "[ORCH][SPAWN] seq={} runtime=0x{:x} flavor={} result={} reason={} caps={} budget_mem={} budget_cpu_weight={} app_profile=0x{:x} wayland=0x{:x} dbus=0x{:x} portal=0x{:x} ime=0x{:x} wayland_socket_len={} wayland_app_id_len={} ime_method_len={} pkg_store={} pkg_app_id_len={} pkg_ref_len={} dbus_allow={} dbus_deny={} portal_ifaces={}",
            seq,
            runtime.0,
            flavor.label(),
            result_label,
            resp_reason,
            resp_caps,
            budget_mem,
            budget_cpu_weight,
            meta.runtime_profile,
            meta.wayland_flags,
            meta.dbus_flags,
            meta.portal_flags,
            meta.ime_flags,
            meta.wayland_socket_len,
            meta.wayland_app_id_len,
            meta.ime_method_len,
            meta.package_store,
            meta.package_app_id_len,
            meta.package_ref_len,
            meta.dbus_allow_count,
            meta.dbus_deny_count,
            meta.portal_iface_count
        );
    } else {
        serial_println!(
            "[ORCH][SPAWN] seq={} runtime=0x{:x} flavor={} result={} reason={} caps={} budget_mem={} budget_cpu_weight={}",
            seq,
            runtime.0,
            flavor.label(),
            result_label,
            resp_reason,
            resp_caps,
            budget_mem,
            budget_cpu_weight
        );
    }
}

#[cfg(test)]
mod manifest_policy_grants_tests {
    use super::*;
    use abi::capability::CapabilityDomain;
    use abi::namespace::NamespaceId;
    use abi::spawn::{
        CapSpecV1, ImageKind, IntegrityPolicy, KEX_CAP_BIND_OPTIONAL, KEX_CAP_BIND_REQUIRED,
        KEX_CAP_POLICY_STRICT, KEX_MAGIC, KEX_SEG_KIND_CODE, KEX_SEG_PERM_R, KEX_SEG_PERM_X,
        KEX_VERSION_V1, KexArch, KexCapManifestEntry, KexHashDescV1, KexHeaderV1, KexSegmentDesc,
    };
    use libos_common::spawn_request::SpawnRequestBuilder;
    use sha2::Digest;
    use std::cell::Cell;

    #[cfg(target_arch = "aarch64")]
    const TEST_ARCH: KexArch = KexArch::AARCH64;
    #[cfg(target_arch = "x86_64")]
    const TEST_ARCH: KexArch = KexArch::X86_64;

    const SERIAL_RIGHTS: u64 = (1 << 2) | (1 << 5) | (1 << 6);

    #[test]
    fn gio_cpu_target_is_private_fixed_and_disjoint_from_hardware_display() {
        let normal = native_display_bootinfo_target(2, false, true).unwrap();
        assert!(normal.requires_input_activation());
        assert!(!normal.cpu_only());
        let cpu = native_display_bootinfo_target(2, true, false).unwrap();
        assert!(cpu.cpu_only());
        assert!(!cpu.requires_input_activation());
        assert!(native_display_bootinfo_target(2, true, true).is_err());
        for pid in [0, 1, 3, 18, 4103] {
            assert!(native_display_bootinfo_target(pid, true, false).is_err());
        }
    }

    fn test_spawn_plan_with_fresh_claim_owners(
        plan: NamespaceProvisioningPlan,
        fresh_claim_owners: FreshClaimOwnerInventoryV1,
    ) -> SpawnPlan {
        SpawnPlan {
            plan,
            cap_count: 0,
            budget: EffectiveBudget {
                cpu_weight: 0,
                mem_bytes: 0,
                io_bytes_per_sec: 0,
            },
            dynamic_namespace_lease: None,
            fresh_claim_owners: Some(fresh_claim_owners),
        }
    }

    fn test_spawn_plan_without_fresh_claim_owners(plan: NamespaceProvisioningPlan) -> SpawnPlan {
        SpawnPlan {
            plan,
            cap_count: 0,
            budget: EffectiveBudget {
                cpu_weight: 0,
                mem_bytes: 0,
                io_bytes_per_sec: 0,
            },
            dynamic_namespace_lease: None,
            fresh_claim_owners: None,
        }
    }

    #[test]
    fn missing_fresh_claim_inventory_blocks_cap_and_service_claims_before_mutation() {
        let requested = [CapSpecV1 {
            res_id: ResId::make(0x2, 0x3f8).0,
            rights: SERIAL_RIGHTS as u32,
            domain: CapabilityDomain::GENERIC,
            flags: 0,
            reserved: 0,
        }];
        let mut cap_plan =
            test_spawn_plan_without_fresh_claim_owners(NamespaceProvisioningPlan::root());
        let cap_error =
            apply_cap_policy_caps(&requested, &[], SandboxServiceKind::USER, &mut cap_plan)
                .expect_err("terminal owner inventory must block capability claims");
        assert_eq!(cap_error.status, SPAWN_RESP_STATUS_ERROR);
        assert_eq!(cap_error.reason, SPAWN_REASON_INTERNAL);
        assert_eq!(cap_plan.plan.len(), 0);

        let mut service_plan =
            test_spawn_plan_without_fresh_claim_owners(NamespaceProvisioningPlan::root());
        let mut diag_state = DiagGrantState::new();
        let service_error = resolve_service_grants_into_plan(
            &mut diag_state,
            core::ptr::null(),
            SpawnFlavor::Display,
            Some(Capability {
                res_id: 0xD00B,
                rights: (Rights::R | Rights::W | Rights::S).bits(),
                mac: 0xCAFE,
            }),
            None,
            &mut service_plan,
        )
        .expect_err("terminal owner inventory must block service claims");
        assert_eq!(service_error, libos_common::Error::IOError);
        assert_eq!(service_plan.plan.len(), 0);
    }

    #[test]
    fn display_and_agentworkspaceos_broker_plans_require_the_retained_request_doorbell() {
        for flavor in [SpawnFlavor::Display, SpawnFlavor::AgentWorkspaceBroker] {
            let mut diag_state = DiagGrantState::new();
            let mut plan = test_spawn_plan_with_fresh_claim_owners(
                NamespaceProvisioningPlan::root(),
                FreshClaimOwnerInventoryV1::new(),
            );
            let err = resolve_service_grants_into_plan(
                &mut diag_state,
                core::ptr::null(),
                flavor,
                None,
                None,
                &mut plan,
            )
            .expect_err("initial image requires the request doorbell at creation");
            assert_eq!(err, libos_common::Error::NotFound);
            assert_eq!(plan.plan.len(), 0);
            assert_eq!(plan.fresh_claim_owners.as_ref().unwrap().len(), 0);
        }
    }

    #[test]
    fn shared_service_doorbell_is_never_revoked_by_spawn_rollback() {
        for _flavor in [SpawnFlavor::Display, SpawnFlavor::AgentWorkspaceBroker] {
            let mut plan = NamespaceProvisioningPlan::root();
            let mut fresh_claim_owners = FreshClaimOwnerInventoryV1::new();
            attach_service_capability_to_plan(
                &mut plan,
                &mut fresh_claim_owners,
                Capability {
                    res_id: 0xD00B,
                    rights: 0x1,
                    mac: 0xCAFE,
                },
                ServiceCapabilityCustody::SharedCache,
            )
            .expect("shared req doorbell plan");
            let mut spawn_plan = test_spawn_plan_with_fresh_claim_owners(plan, fresh_claim_owners);
            let revoked = Cell::new(0usize);
            rollback_plan_claims_with(&mut spawn_plan, |_| {
                revoked.set(revoked.get() + 1);
                Ok(())
            })
            .expect("shared rollback is mutation-free");
            assert_eq!(
                revoked.get(),
                0,
                "shared req doorbell must survive rollback"
            );
            assert_eq!(
                spawn_plan.plan.capabilities()[0].rollback_posture,
                CapabilityRollbackPosture::RetainShared
            );
        }
    }

    #[test]
    fn boot_eventtx_enters_trusted_plan_only_after_exact_resident_observation() {
        let expected = Capability {
            res_id: ResId::make(abi::capability::EVENT_TX_RESOURCE_TYPE_V1, 0x441).0,
            rights: (Rights::R | Rights::W | Rights::D | Rights::S).bits(),
            mac: 0x4410,
        };
        let exact = claim_boot_cap_with(&expected, |_res, _rights| {
            Ok((
                expected,
                abi::capability::ClaimDispositionV1::AlreadyOwnedByCaller,
            ))
        })
        .expect("exact resident EventTx observation");
        assert_eq!(exact.0, expected);
        assert_eq!(
            exact.1,
            abi::capability::ClaimDispositionV1::AlreadyOwnedByCaller
        );

        let mut wrong = expected;
        wrong.mac ^= 1;
        assert_eq!(
            claim_boot_cap_with(&expected, |_res, _rights| {
                Ok((
                    wrong,
                    abi::capability::ClaimDispositionV1::AlreadyOwnedByCaller,
                ))
            }),
            Err(libos_common::Error::PermissionDenied)
        );
        assert_eq!(
            claim_boot_cap_with(&expected, |_res, _rights| {
                Ok((expected, abi::capability::ClaimDispositionV1::NewlyAcquired))
            }),
            Err(libos_common::Error::PermissionDenied)
        );
        assert_eq!(
            claim_boot_cap_with(&expected, |_res, _rights| {
                Err(libos_common::Error::NotFound)
            }),
            Err(libos_common::Error::NotFound)
        );
    }

    fn align_up(value: usize, align: usize) -> usize {
        if align == 0 {
            return value;
        }
        (value + align - 1) & !(align - 1)
    }

    fn write_unaligned<T: Copy>(buf: &mut [u8], off: usize, value: T) {
        let len = core::mem::size_of::<T>();
        let bytes = unsafe { core::slice::from_raw_parts(&value as *const T as *const u8, len) };
        buf[off..off + len].copy_from_slice(bytes);
    }

    fn build_kex_with_manifest(
        name: &str,
        rights: u64,
        bind: u16,
        policy: u16,
    ) -> alloc::vec::Vec<u8> {
        let header_len = core::mem::size_of::<KexHeaderV1>();
        let seg_table_off = align_up(header_len, 8);
        let payload_off = 0x1000usize;
        let payload_len = 16usize;
        let cap_manifest_off = align_up(payload_off + payload_len, 8);
        let cap_manifest_len = core::mem::size_of::<KexCapManifestEntry>();
        let mut str_table = alloc::vec::Vec::new();
        str_table.extend_from_slice(name.as_bytes());
        str_table.push(0);
        let str_table_len = str_table.len();
        let str_table_off = align_up(cap_manifest_off + cap_manifest_len, 8);
        let total_len = str_table_off + str_table_len;
        let mut buf = alloc::vec![0u8; total_len];
        buf[payload_off..payload_off + payload_len].fill(0xAA);

        let seg = KexSegmentDesc {
            vaddr: 0x1000,
            memsz: 0x1000,
            filesz: payload_len as u64,
            fileoff: payload_off as u64,
            perm: KEX_SEG_PERM_R | KEX_SEG_PERM_X,
            kind: KEX_SEG_KIND_CODE,
            align_log2: 12,
            flags: 0,
            reserved: 0,
        };
        write_unaligned(&mut buf, seg_table_off, seg);

        let entry = KexCapManifestEntry {
            name_off: 0,
            type_tag: 0,
            rights,
            bind,
            policy,
            flags: 0,
            reserved: 0,
        };
        write_unaligned(&mut buf, cap_manifest_off, entry);
        buf[str_table_off..str_table_off + str_table_len].copy_from_slice(&str_table);

        let header = KexHeaderV1 {
            magic: KEX_MAGIC,
            version: KEX_VERSION_V1,
            arch: TEST_ARCH,
            flags: 0,
            header_len: header_len as u32,
            entry_vaddr: 0x1000,
            initial_stack_size: 0,
            reserved0: 0,
            tls_desc: Default::default(),
            seg_table_off: seg_table_off as u32,
            seg_count: 1,
            reserved1: 0,
            import_table_off: 0,
            import_count: 0,
            reserved2: 0,
            cap_manifest_off: cap_manifest_off as u32,
            cap_count: 1,
            reserved3: 0,
            str_table_off: str_table_off as u32,
            str_table_len: str_table_len as u32,
            hash_desc_off: 0,
            sig_off: 0,
            sig_len: 0,
        };
        write_unaligned(&mut buf, 0, header);

        ukex::parse_kex(&buf).expect("manifest kex parse");
        buf
    }

    #[test]
    fn network_service_uses_larger_stack_floor() {
        assert_eq!(
            default_stack_pages_for_flavor(SpawnFlavor::Network),
            DEFAULT_STACK_PAGES_NETWORK_SERVICE
        );
        let network_pages = default_stack_pages_for_flavor(SpawnFlavor::Network);
        assert!(network_pages > DEFAULT_STACK_PAGES_SERVICE);
        assert_eq!(
            default_stack_pages_for_flavor(SpawnFlavor::Diagnostics),
            DEFAULT_STACK_PAGES_SERVICE
        );
        assert_eq!(
            default_stack_pages_for_flavor(SpawnFlavor::UserWindows),
            DEFAULT_STACK_PAGES_USER
        );
    }

    #[test]
    fn linux_spawn_and_exec_preserve_the_signal_restorer_page() {
        let pages = default_stack_pages_for_flavor(SpawnFlavor::UserPosix);
        assert_eq!(pages, abi::image_replacement::INITIAL_STACK_PAGES_V1);
        let spawn = uelf::LinuxStackLayout::for_target(0x7fff_eff0, pages).unwrap();
        let exec = uelf::LinuxStackLayout::for_target(
            0x7fff_eff0,
            abi::image_replacement::INITIAL_STACK_PAGES_V1,
        )
        .unwrap();
        assert_eq!(spawn.start() - 2 * 4096, exec.start() - 2 * 4096);
    }

    fn write_u16_le(buf: &mut [u8], off: usize, value: u16) {
        buf[off..off + 2].copy_from_slice(&value.to_le_bytes());
    }

    fn write_u32_le(buf: &mut [u8], off: usize, value: u32) {
        buf[off..off + 4].copy_from_slice(&value.to_le_bytes());
    }

    fn write_u64_le(buf: &mut [u8], off: usize, value: u64) {
        buf[off..off + 8].copy_from_slice(&value.to_le_bytes());
    }

    fn build_test_elf_image() -> alloc::vec::Vec<u8> {
        let ehdr_len = 64usize;
        let phoff = ehdr_len;
        let phentsize = 56usize;
        let phnum = 2usize;
        let text_off = 0x100usize;
        let data_off = 0x200usize;
        let total_len = 0x300usize;
        let mut elf = alloc::vec![0u8; total_len];

        elf[0..4].copy_from_slice(b"\x7fELF");
        elf[EI_CLASS] = ELFCLASS64;
        elf[EI_DATA] = ELFDATA2LSB;
        elf[6] = 1; // EI_VERSION

        write_u16_le(&mut elf, 16, ET_EXEC);
        write_u16_le(&mut elf, 18, TARGET_ELF_MACHINE);
        write_u32_le(&mut elf, 20, 1); // e_version
        write_u64_le(&mut elf, 24, 0x400000);
        write_u64_le(&mut elf, 32, phoff as u64);
        write_u16_le(&mut elf, 52, ehdr_len as u16);
        write_u16_le(&mut elf, 54, phentsize as u16);
        write_u16_le(&mut elf, 56, phnum as u16);

        let ph0 = phoff;
        write_u32_le(&mut elf, ph0, PT_LOAD);
        write_u32_le(&mut elf, ph0 + 4, PF_R | PF_X);
        write_u64_le(&mut elf, ph0 + 8, text_off as u64);
        write_u64_le(&mut elf, ph0 + 16, 0x400000);
        write_u64_le(&mut elf, ph0 + 24, 0x400000);
        write_u64_le(&mut elf, ph0 + 32, 16);
        write_u64_le(&mut elf, ph0 + 40, 16);
        write_u64_le(&mut elf, ph0 + 48, 0x1000);

        let ph1 = phoff + phentsize;
        write_u32_le(&mut elf, ph1, PT_LOAD);
        write_u32_le(&mut elf, ph1 + 4, PF_R | PF_W);
        write_u64_le(&mut elf, ph1 + 8, data_off as u64);
        write_u64_le(&mut elf, ph1 + 16, 0x401000);
        write_u64_le(&mut elf, ph1 + 24, 0x401000);
        write_u64_le(&mut elf, ph1 + 32, 16);
        write_u64_le(&mut elf, ph1 + 40, 32);
        write_u64_le(&mut elf, ph1 + 48, 0x1000);

        for i in 0..16usize {
            elf[text_off + i] = 0x90u8;
            elf[data_off + i] = i as u8;
        }
        elf
    }

    const REQUIRED_CAPACITY_FIXTURE_RES_BASE: u32 = 0x8000;

    fn fill_required_plan_to_capacity(plan: &mut NamespaceProvisioningPlan) {
        for idx in 0..NamespaceProvisioningPlan::MAX_GRANTS {
            let cap = Capability {
                res_id: REQUIRED_CAPACITY_FIXTURE_RES_BASE + idx as u32,
                rights: 0x1,
                mac: 0,
            };
            plan.add_capability_for_domain(CapabilityDomain::GENERIC, cap)
                .expect("fill required capacity");
        }
    }

    fn fill_optional_plan_to_capacity(plan: &mut NamespaceProvisioningPlan) {
        for idx in 0..NamespaceProvisioningPlan::MAX_GRANTS {
            let cap = Capability {
                res_id: 0x9000 + idx as u32,
                rights: 0x1,
                mac: 0,
            };
            plan.add_capability_optional_for_domain(CapabilityDomain::GENERIC, cap)
                .expect("fill optional capacity");
        }
    }

    #[test]
    fn namespace_hint_reserved_low_id_is_denied() {
        let hint = NamespaceId::new(7);
        let mut builder = SpawnRequestBuilder::new();
        let image = [0u8; 4];
        builder.set_image(ImageKind::KEX, &image);
        builder.set_namespace_hint(hint);
        let buf = builder.build().expect("spawn request build");
        let req = validate_spawn_request_v1(&buf).expect("spawn request validate");
        let mut plan = NamespaceProvisioningPlan::root();
        let err = apply_namespace_hint(1, SandboxServiceKind::USER, &req, &mut plan)
            .expect_err("namespace hint should be denied");
        assert_eq!(err.status, SPAWN_RESP_STATUS_DENIED);
        assert_eq!(err.reason, SPAWN_REASON_POLICY_DENY);
    }

    #[test]
    fn namespace_hints_a_user_may_name_are_applied() {
        // The seeded OCI staging id, a fresh dynamic id and a recorded one.
        record_user_namespace(NamespaceId::new(0x2345));
        for raw in [3, 0x1234, 0x2345] {
            let hint = NamespaceId::new(raw);
            let mut builder = SpawnRequestBuilder::new();
            let image = [0u8; 4];
            builder.set_image(ImageKind::KEX, &image);
            builder.set_namespace_hint(hint);
            let buf = builder.build().expect("spawn request build");
            let req = validate_spawn_request_v1(&buf).expect("spawn request validate");
            let mut plan = NamespaceProvisioningPlan::root();
            apply_namespace_hint(2, SandboxServiceKind::USER, &req, &mut plan)
                .expect("namespace hint should apply");
            let cfg = plan.namespace_config();
            assert_eq!(cfg.fs, hint);
            assert_eq!(cfg.pid, hint);
            assert_eq!(cfg.net, NamespaceId::root());
            assert_eq!(plan.libos_domain(), Some(hint.raw() as u16));
        }
    }


    #[test]
    fn whitelist_enforcement_rejects_unknown_cap() {
        let mut plan = NamespaceProvisioningPlan::root();
        let cap = Capability {
            res_id: 0xDEAD_BEEF,
            rights: SERIAL_RIGHTS as u32,
            mac: 0,
        };
        plan.add_capability_for_domain(CapabilityDomain::GENERIC, cap)
            .expect("add cap");
        let err = enforce_spawn_plan_whitelist(10, SandboxServiceKind::USER, &plan)
            .expect_err("unknown cap must be denied");
        assert_eq!(err.status, SPAWN_RESP_STATUS_DENIED);
        assert_eq!(err.reason, SPAWN_REASON_POLICY_DENY);
    }

    #[test]
    fn whitelist_enforcement_allows_serial_cap() {
        let mut plan = NamespaceProvisioningPlan::root();
        let cap = Capability {
            res_id: ResId::make(0x2, 0x3f8).0,
            rights: SERIAL_RIGHTS as u32,
            mac: 0,
        };
        plan.add_capability_for_domain(CapabilityDomain::GENERIC, cap)
            .expect("add cap");
        enforce_spawn_plan_whitelist(11, SandboxServiceKind::USER, &plan)
            .expect("serial cap should pass");
    }

    #[test]
    fn service_capability_plan_accepts_exact_resident_display_doorbell() {
        for kind in [
            SandboxServiceKind::DISPLAY,
            SandboxServiceKind::AGENTWORKSPACEOS_BROKER,
        ] {
            let mut plan = test_spawn_plan_with_fresh_claim_owners(
                NamespaceProvisioningPlan::root(),
                FreshClaimOwnerInventoryV1::new(),
            );
            plan.plan
                .add_capability_for_domain(
                    CapabilityDomain::GENERIC,
                    Capability {
                        res_id: ResId::make(0x2, 0x3f8).0,
                        rights: SERIAL_RIGHTS as u32,
                        mac: 0x11,
                    },
                )
                .expect("whitelisted request capability");
            let doorbell = Capability {
                res_id: ResId::make(abi::capability::EVENT_TX_RESOURCE_TYPE_V1, 0x441).0,
                rights: (Rights::R | Rights::W | Rights::D | Rights::S).bits(),
                mac: 0x4410,
            };
            prepare_service_capability_plan_with(12, kind, &mut plan, |plan| {
                let (observed, disposition) = claim_boot_cap_with(&doorbell, |_, _| {
                    Ok((
                        doorbell,
                        abi::capability::ClaimDispositionV1::AlreadyOwnedByCaller,
                    ))
                })
                .expect("same production exact-resident check");
                let (namespace, owners) = plan.active_claim_parts_mut().expect("claim custody");
                attach_service_capability_to_plan_with(
                    namespace,
                    owners,
                    observed,
                    ServiceCapabilityCustody::Claim(disposition),
                    |_| panic!("resident service capability must not be revoked"),
                )
                .map_err(|_| SpawnFailure::internal(SPAWN_REASON_INTERNAL))
            })
            .expect("internal service grant follows request whitelist admission");
            assert_eq!(plan.cap_count, 2);
            assert_eq!(plan.plan.capabilities()[1].capability, doorbell);
            assert_eq!(
                plan.plan.capabilities()[1].rollback_posture,
                CapabilityRollbackPosture::RetainShared
            );
            rollback_plan_claims_with(&mut plan, |_| panic!("shared authority survives rollback"))
                .expect("no fresh authority to revoke");
        }
    }

    #[test]
    fn service_capability_plan_rejects_request_before_service_resolution() {
        let serial = ResId::make(0x2, 0x3f8).0;
        let event = ResId::make(abi::capability::EVENT_TX_RESOURCE_TYPE_V1, 0x441).0;
        let generic = CapabilityDomain::GENERIC;
        for kind in [
            SandboxServiceKind::USER,
            SandboxServiceKind::DISPLAY,
            SandboxServiceKind::AGENTWORKSPACEOS_BROKER,
        ] {
            for (res_id, rights, domain, optional) in [
                (event, SERIAL_RIGHTS as u32, generic, false),
                (event, SERIAL_RIGHTS as u32, generic, true),
                (serial, 0, generic, false),
                (
                    serial,
                    SERIAL_RIGHTS as u32 | Rights::R.bits(),
                    generic,
                    false,
                ),
                (
                    serial,
                    SERIAL_RIGHTS as u32,
                    CapabilityDomain::libos(7),
                    false,
                ),
            ] {
                let mut plan = test_spawn_plan_with_fresh_claim_owners(
                    NamespaceProvisioningPlan::root(),
                    FreshClaimOwnerInventoryV1::new(),
                );
                let cap = Capability {
                    res_id,
                    rights,
                    mac: 0x4410,
                };
                if optional {
                    plan.plan
                        .add_capability_optional_for_domain(domain, cap)
                        .expect("optional input");
                } else {
                    plan.plan
                        .add_capability_for_domain(domain, cap)
                        .expect("required input");
                }
                let calls = Cell::new(0);
                let error = prepare_service_capability_plan_with(13, kind, &mut plan, |_| {
                    calls.set(calls.get() + 1);
                    Ok(())
                })
                .expect_err("caller-supplied capability must remain denied");
                assert_eq!(error, SpawnFailure::denied(SPAWN_REASON_POLICY_DENY));
                assert_eq!(calls.get(), 0, "deny before any service resolver effect");
                assert_eq!(plan.cap_count, 0);
            }
        }
    }

    #[test]
    fn service_capability_plan_failure_preserves_fresh_claim_rollback() {
        for failure in [
            SpawnFailure::denied(SPAWN_REASON_POLICY_DENY),
            SpawnFailure::internal(SPAWN_REASON_INTERNAL),
        ] {
            let mut plan = test_spawn_plan_with_fresh_claim_owners(
                NamespaceProvisioningPlan::root(),
                FreshClaimOwnerInventoryV1::new(),
            );
            let cap = Capability {
                res_id: ResId::make(0x2, 0x3f8).0,
                rights: SERIAL_RIGHTS as u32,
                mac: 0x12,
            };
            let error = prepare_service_capability_plan_with(
                14,
                SandboxServiceKind::DISPLAY,
                &mut plan,
                |plan| {
                    let (namespace, owners) = plan.active_claim_parts_mut().expect("claim custody");
                    attach_service_capability_to_plan_with(
                        namespace,
                        owners,
                        cap,
                        ServiceCapabilityCustody::Claim(
                            abi::capability::ClaimDispositionV1::NewlyAcquired,
                        ),
                        |_| panic!("successful attachment retains rollback ownership"),
                    )
                    .expect("retain fresh authority before later resolution failure");
                    Err(failure)
                },
            )
            .expect_err("service resolver rejection is preserved");
            assert_eq!(error, failure);
            assert_eq!(plan.cap_count, 0);
            let revoked = Cell::new(0);
            rollback_plan_claims_with(&mut plan, |observed| {
                assert_eq!(*observed, cap);
                revoked.set(revoked.get() + 1);
                Ok(())
            })
            .expect("original caller rollback remains available");
            assert_eq!(revoked.get(), 1);
        }
    }

    #[test]
    fn service_capability_plan_user_does_not_receive_display_doorbell() {
        let mut plan = test_spawn_plan_with_fresh_claim_owners(
            NamespaceProvisioningPlan::root(),
            FreshClaimOwnerInventoryV1::new(),
        );
        let mut diag = DiagGrantState::new();
        let doorbell = Capability {
            res_id: ResId::make(abi::capability::EVENT_TX_RESOURCE_TYPE_V1, 0x441).0,
            rights: (Rights::R | Rights::W | Rights::D | Rights::S).bits(),
            mac: 0x4410,
        };
        prepare_service_capability_plan_with(15, SandboxServiceKind::USER, &mut plan, |plan| {
            resolve_service_grants_into_plan(
                &mut diag,
                core::ptr::null(),
                SpawnFlavor::UserPosix,
                Some(doorbell),
                None,
                plan,
            )
            .map_err(|_| SpawnFailure::internal(SPAWN_REASON_INTERNAL))
        })
        .expect("actual user resolver has no Display grant");
        assert_eq!(plan.cap_count, 0);
        assert_eq!(plan.plan.len(), 0);
    }

    #[test]
    fn manifest_rejects_request_cap_not_in_manifest() {
        let kex_buf = build_kex_with_manifest(
            "serial",
            SERIAL_RIGHTS,
            KEX_CAP_BIND_REQUIRED,
            KEX_CAP_POLICY_STRICT,
        );
        let kex = ukex::parse_kex(&kex_buf).expect("kex parse");
        let mut builder = SpawnRequestBuilder::new();
        let image = [0u8; 4];
        builder.set_image(ImageKind::KEX, &image);
        builder.add_required_cap(0xDEAD_BEEF, SERIAL_RIGHTS as u32, CapabilityDomain::GENERIC);
        let buf = builder.build().expect("spawn request build");
        let req = validate_spawn_request_v1(&buf).expect("spawn request validate");
        let mut plan = NamespaceProvisioningPlan::root();
        let caps_required: alloc::vec::Vec<abi::spawn::CapSpecV1> = req.caps_required().collect();
        let caps_optional: alloc::vec::Vec<abi::spawn::CapSpecV1> = req.caps_optional().collect();
        let mut fresh_claim_owners = FreshClaimOwnerInventoryV1::new();
        let err = apply_kex_manifest_policy_caps(
            3,
            SandboxServiceKind::USER,
            &caps_required,
            &caps_optional,
            &kex,
            &mut plan,
            &mut fresh_claim_owners,
        )
        .expect_err("manifest should deny mismatched cap");
        assert_eq!(err.status, SPAWN_RESP_STATUS_DENIED);
        assert_eq!(err.reason, SPAWN_REASON_POLICY_DENY);
    }

    #[test]
    fn manifest_required_fresh_claim_is_revoked_when_plan_add_fails() {
        let kex_buf = build_kex_with_manifest(
            "serial",
            SERIAL_RIGHTS,
            KEX_CAP_BIND_REQUIRED,
            KEX_CAP_POLICY_STRICT,
        );
        let kex = ukex::parse_kex(&kex_buf).expect("kex parse");
        let mut plan = NamespaceProvisioningPlan::root();
        fill_required_plan_to_capacity(&mut plan);
        let mut fresh_claim_owners = FreshClaimOwnerInventoryV1::new();
        let revoked = Cell::new(0usize);
        let err = apply_kex_manifest_policy_caps_with(KexManifestPolicyCapsWithInput {
            seq: 4,
            kind: SandboxServiceKind::USER,
            caps_required: &[],
            caps_optional: &[],
            kex: &kex,
            plan: &mut plan,
            fresh_claim_owners: &mut fresh_claim_owners,
            claim: |res: ResId, rights: Rights| {
                Ok((
                    Capability {
                        res_id: res.0,
                        rights: rights.bits(),
                        mac: 0,
                    },
                    abi::capability::ClaimDispositionV1::NewlyAcquired,
                ))
            },
            revoke: |cap: &Capability| {
                let res_id = unsafe { core::ptr::read_unaligned(core::ptr::addr_of!(cap.res_id)) };
                assert_eq!(res_id, ResId::make(0x2, 0x3f8).0);
                revoked.set(revoked.get() + 1);
                Ok(())
            },
        })
        .expect_err("required add failure should deny");
        assert_eq!(err.status, SPAWN_RESP_STATUS_DENIED);
        assert_eq!(err.reason, SPAWN_REASON_POLICY_DENY);
        assert_eq!(revoked.get(), 1);
    }

    #[test]
    fn manifest_optional_fresh_claim_is_revoked_when_plan_add_fails() {
        let kex_buf = build_kex_with_manifest(
            "serial",
            SERIAL_RIGHTS,
            KEX_CAP_BIND_OPTIONAL,
            KEX_CAP_POLICY_STRICT,
        );
        let kex = ukex::parse_kex(&kex_buf).expect("kex parse");
        let mut plan = NamespaceProvisioningPlan::root();
        fill_optional_plan_to_capacity(&mut plan);
        let mut fresh_claim_owners = FreshClaimOwnerInventoryV1::new();
        let revoked = Cell::new(0usize);
        let err = apply_kex_manifest_policy_caps_with(KexManifestPolicyCapsWithInput {
            seq: 5,
            kind: SandboxServiceKind::USER,
            caps_required: &[],
            caps_optional: &[CapSpecV1 {
                res_id: ResId::make(0x2, 0x3f8).0,
                rights: SERIAL_RIGHTS as u32,
                domain: CapabilityDomain::GENERIC,
                flags: 0,
                reserved: 0,
            }],
            kex: &kex,
            plan: &mut plan,
            fresh_claim_owners: &mut fresh_claim_owners,
            claim: |res: ResId, rights: Rights| {
                Ok((
                    Capability {
                        res_id: res.0,
                        rights: rights.bits(),
                        mac: 0,
                    },
                    abi::capability::ClaimDispositionV1::NewlyAcquired,
                ))
            },
            revoke: |_: &Capability| {
                revoked.set(revoked.get() + 1);
                Ok(())
            },
        })
        .expect_err("optional fresh add failure must fail closed");
        assert_eq!(err.status, SPAWN_RESP_STATUS_DENIED);
        assert_eq!(revoked.get(), 1);
        assert_eq!(plan.optional_len(), NamespaceProvisioningPlan::MAX_GRANTS);
    }

    #[test]
    fn request_caps_without_manifest_are_denied() {
        let kex_buf = build_hashed_kex_without_manifest();
        let kex = ukex::parse_kex(&kex_buf).expect("kex parse");
        let mut plan = NamespaceProvisioningPlan::root();
        let mut fresh_claim_owners = FreshClaimOwnerInventoryV1::new();
        let err = apply_kex_manifest_policy_caps(
            6,
            SandboxServiceKind::USER,
            &[CapSpecV1 {
                res_id: ResId::make(0x2, 0x3f8).0,
                rights: SERIAL_RIGHTS as u32,
                domain: CapabilityDomain::GENERIC,
                flags: 0,
                reserved: 0,
            }],
            &[],
            &kex,
            &mut plan,
            &mut fresh_claim_owners,
        )
        .expect_err("request caps without manifest must deny");
        assert_eq!(err.status, SPAWN_RESP_STATUS_DENIED);
        assert_eq!(err.reason, SPAWN_REASON_POLICY_DENY);
        assert_eq!(plan.len(), 0);
        assert_eq!(plan.optional_len(), 0);
    }

    #[test]
    fn manifest_optional_cap_is_not_granted_when_not_requested() {
        let kex_buf = build_kex_with_manifest(
            "serial",
            SERIAL_RIGHTS,
            KEX_CAP_BIND_OPTIONAL,
            KEX_CAP_POLICY_STRICT,
        );
        let kex = ukex::parse_kex(&kex_buf).expect("kex parse");
        let mut plan = NamespaceProvisioningPlan::root();
        let mut fresh_claim_owners = FreshClaimOwnerInventoryV1::new();
        apply_kex_manifest_policy_caps(
            7,
            SandboxServiceKind::USER,
            &[],
            &[],
            &kex,
            &mut plan,
            &mut fresh_claim_owners,
        )
        .expect("optional manifest cap may be omitted");
        assert_eq!(plan.len(), 0);
        assert_eq!(plan.optional_len(), 0);
    }

    #[test]
    fn manifest_requested_cap_is_granted_with_requested_rights() {
        let kex_buf = build_kex_with_manifest(
            "serial",
            SERIAL_RIGHTS,
            KEX_CAP_BIND_OPTIONAL,
            KEX_CAP_POLICY_STRICT,
        );
        let kex = ukex::parse_kex(&kex_buf).expect("kex parse");
        let mut plan = NamespaceProvisioningPlan::root();
        let mut fresh_claim_owners = FreshClaimOwnerInventoryV1::new();
        let revoked = Cell::new(0usize);
        apply_kex_manifest_policy_caps_with(KexManifestPolicyCapsWithInput {
            seq: 8,
            kind: SandboxServiceKind::USER,
            caps_required: &[CapSpecV1 {
                res_id: ResId::make(0x2, 0x3f8).0,
                rights: ((1 << 2) | (1 << 5)) as u32,
                domain: CapabilityDomain::GENERIC,
                flags: 0,
                reserved: 0,
            }],
            caps_optional: &[],
            kex: &kex,
            plan: &mut plan,
            fresh_claim_owners: &mut fresh_claim_owners,
            claim: |res: ResId, rights: Rights| {
                Ok((
                    Capability {
                        res_id: res.0,
                        rights: rights.bits(),
                        mac: 0,
                    },
                    abi::capability::ClaimDispositionV1::NewlyAcquired,
                ))
            },
            revoke: |_cap: &Capability| {
                revoked.set(revoked.get() + 1);
                Ok(())
            },
        })
        .expect("requested subset should be granted");
        let grant = plan.capabilities().first().expect("required grant");
        let res_id =
            unsafe { core::ptr::read_unaligned(core::ptr::addr_of!(grant.capability.res_id)) };
        let rights =
            unsafe { core::ptr::read_unaligned(core::ptr::addr_of!(grant.capability.rights)) };
        assert_eq!(res_id, ResId::make(0x2, 0x3f8).0);
        assert_eq!(rights, ((1 << 2) | (1 << 5)) as u32);
        assert_eq!(
            grant.rollback_posture,
            CapabilityRollbackPosture::RevokeOnRollback
        );
        let mut spawn_plan = test_spawn_plan_with_fresh_claim_owners(plan, fresh_claim_owners);
        rollback_plan_claims_with(&mut spawn_plan, |_| {
            revoked.set(revoked.get() + 1);
            Ok(())
        })
        .expect("fresh manifest rollback revoke");
        assert_eq!(revoked.get(), 1);
        assert_eq!(spawn_plan.plan.optional_len(), 0);
    }

    fn build_hashed_manifest_kex(name: &str) -> alloc::vec::Vec<u8> {
        let header_len = core::mem::size_of::<KexHeaderV1>();
        let seg_table_off = align_up(header_len, 8);
        let payload_off = align_up(seg_table_off + core::mem::size_of::<KexSegmentDesc>(), 8);
        let payload_len = 16usize;
        let cap_manifest_off = align_up(payload_off + payload_len, 8);
        let cap_manifest_len = core::mem::size_of::<KexCapManifestEntry>();
        let mut str_table = alloc::vec::Vec::new();
        str_table.extend_from_slice(name.as_bytes());
        str_table.push(0);
        let str_table_off = align_up(cap_manifest_off + cap_manifest_len, 8);
        let hash_desc_off = align_up(str_table_off + str_table.len(), 8);
        let str_table_padded_len = hash_desc_off - str_table_off;
        let digest_off = hash_desc_off + core::mem::size_of::<KexHashDescV1>();
        let total_len = digest_off + 32;
        let mut buf = alloc::vec![0u8; total_len];
        buf[payload_off..payload_off + payload_len].fill(0xAA);

        let seg = KexSegmentDesc {
            vaddr: 0x1000,
            memsz: 0x1000,
            filesz: payload_len as u64,
            fileoff: payload_off as u64,
            perm: KEX_SEG_PERM_R | KEX_SEG_PERM_X,
            kind: KEX_SEG_KIND_CODE,
            align_log2: 12,
            flags: 0,
            reserved: 0,
        };
        write_unaligned(&mut buf, seg_table_off, seg);

        let entry = KexCapManifestEntry {
            name_off: 0,
            type_tag: 0,
            rights: SERIAL_RIGHTS,
            bind: KEX_CAP_BIND_REQUIRED,
            policy: KEX_CAP_POLICY_STRICT,
            flags: 0,
            reserved: 0,
        };
        write_unaligned(&mut buf, cap_manifest_off, entry);
        buf[str_table_off..str_table_off + str_table.len()].copy_from_slice(&str_table);

        let hash_desc = KexHashDescV1 {
            alg: 1,
            flags: 0,
            digest_off: digest_off as u32,
            digest_len: 32,
        };
        write_unaligned(&mut buf, hash_desc_off, hash_desc);

        let header = KexHeaderV1 {
            magic: KEX_MAGIC,
            version: KEX_VERSION_V1,
            arch: TEST_ARCH,
            flags: 0,
            header_len: header_len as u32,
            entry_vaddr: 0x1000,
            initial_stack_size: 0,
            reserved0: 0,
            tls_desc: Default::default(),
            seg_table_off: seg_table_off as u32,
            seg_count: 1,
            reserved1: 0,
            import_table_off: 0,
            import_count: 0,
            reserved2: 0,
            cap_manifest_off: cap_manifest_off as u32,
            cap_count: 1,
            reserved3: 0,
            str_table_off: str_table_off as u32,
            str_table_len: str_table_padded_len as u32,
            hash_desc_off: hash_desc_off as u32,
            sig_off: 0,
            sig_len: 0,
        };
        write_unaligned(&mut buf, 0, header);

        let digest = sha2::Sha256::digest(&buf[..digest_off]);
        buf[digest_off..digest_off + 32].copy_from_slice(digest.as_slice());
        buf
    }

    fn build_hashed_kex_without_manifest() -> alloc::vec::Vec<u8> {
        let header_len = core::mem::size_of::<KexHeaderV1>();
        let seg_table_off = align_up(header_len, 8);
        let payload_off = align_up(seg_table_off + core::mem::size_of::<KexSegmentDesc>(), 8);
        let payload_len = 16usize;
        let hash_desc_off = align_up(payload_off + payload_len, 8);
        let digest_off = hash_desc_off + core::mem::size_of::<KexHashDescV1>();
        let total_len = digest_off + 32;
        let mut buf = alloc::vec![0u8; total_len];
        buf[payload_off..payload_off + payload_len].fill(0xAA);

        let seg = KexSegmentDesc {
            vaddr: 0x1000,
            memsz: 0x1000,
            filesz: payload_len as u64,
            fileoff: payload_off as u64,
            perm: KEX_SEG_PERM_R | KEX_SEG_PERM_X,
            kind: KEX_SEG_KIND_CODE,
            align_log2: 12,
            flags: 0,
            reserved: 0,
        };
        write_unaligned(&mut buf, seg_table_off, seg);

        let hash_desc = KexHashDescV1 {
            alg: 1,
            flags: 0,
            digest_off: digest_off as u32,
            digest_len: 32,
        };
        write_unaligned(&mut buf, hash_desc_off, hash_desc);

        let header = KexHeaderV1 {
            magic: KEX_MAGIC,
            version: KEX_VERSION_V1,
            arch: TEST_ARCH,
            flags: 0,
            header_len: header_len as u32,
            entry_vaddr: 0x1000,
            initial_stack_size: 0,
            reserved0: 0,
            tls_desc: Default::default(),
            seg_table_off: seg_table_off as u32,
            seg_count: 1,
            reserved1: 0,
            import_table_off: 0,
            import_count: 0,
            reserved2: 0,
            cap_manifest_off: 0,
            cap_count: 0,
            reserved3: 0,
            str_table_off: 0,
            str_table_len: 0,
            hash_desc_off: hash_desc_off as u32,
            sig_off: 0,
            sig_len: 0,
        };
        write_unaligned(&mut buf, 0, header);

        let digest = sha2::Sha256::digest(&buf[..digest_off]);
        buf[digest_off..digest_off + 32].copy_from_slice(digest.as_slice());
        buf
    }

    #[test]
    fn bad_integrity_kex_never_claims_manifest_caps() {
        let mut kex_buf = build_hashed_manifest_kex("serial");
        let kex = {
            let header = unsafe { read_unaligned::<KexHeaderV1>(&kex_buf, 0) };
            let hash_desc =
                unsafe { read_unaligned::<KexHashDescV1>(&kex_buf, header.hash_desc_off as usize) };
            let digest_off = hash_desc.digest_off as usize;
            kex_buf[digest_off] ^= 0x01;
            ukex::parse_kex(&kex_buf).expect("tampered kex still parses")
        };
        let mut claimed = 0usize;
        let mut plan = NamespaceProvisioningPlan::root();
        let mut fresh_claim_owners = FreshClaimOwnerInventoryV1::new();
        let err =
            apply_verified_kex_manifest_policy_caps_with(VerifiedKexManifestPolicyCapsWithInput {
                seq: 6,
                kind: SandboxServiceKind::USER,
                caps_required: &[],
                caps_optional: &[],
                kex: &kex,
                integrity_policy: IntegrityPolicy::REQUIRE_HASH,
                expected_hash: None,
                plan: &mut plan,
                fresh_claim_owners: &mut fresh_claim_owners,
                claim: |_res: ResId, _rights: Rights| {
                    claimed += 1;
                    Err(libos_common::Error::IOError)
                },
                revoke: |_cap: &Capability| Ok(()),
            })
            .expect_err("bad integrity must be denied before claim");
        assert_eq!(err.status, SPAWN_RESP_STATUS_DENIED);
        assert_eq!(err.reason, SPAWN_REASON_BAD_INTEGRITY);
        assert_eq!(claimed, 0);
    }

    #[test]
    fn service_capability_plan_binds_all_diagnostics_caps_and_custody() {
        let mut plan = NamespaceProvisioningPlan::root();
        let mut fresh_claim_owners = FreshClaimOwnerInventoryV1::new();
        let before = libos_common::initial_image_registration::initial_image_plan_digest_v1(&plan);
        for idx in 0..25u32 {
            let custody = if idx < 4 {
                ServiceCapabilityCustody::SharedCache
            } else {
                ServiceCapabilityCustody::Claim(abi::capability::ClaimDispositionV1::NewlyAcquired)
            };
            attach_service_capability_to_plan(
                &mut plan,
                &mut fresh_claim_owners,
                Capability {
                    res_id: 0xD000 + idx,
                    rights: 0x1,
                    mac: u64::from(idx) + 1,
                },
                custody,
            )
            .expect("diagnostics capability must fit the exact plan");
        }
        assert_eq!(plan.len(), 25);
        assert_eq!(
            plan.capabilities()
                .iter()
                .filter(|grant| {
                    grant.rollback_posture == CapabilityRollbackPosture::RetainShared
                })
                .count(),
            4
        );
        assert_eq!(
            plan.capabilities()
                .iter()
                .filter(|grant| {
                    grant.rollback_posture == CapabilityRollbackPosture::RevokeOnRollback
                })
                .count(),
            21
        );
        assert_ne!(
            before,
            libos_common::initial_image_registration::initial_image_plan_digest_v1(&plan)
        );
    }

    #[test]
    fn service_claim_disposition_controls_duplicate_and_capacity_rollback() {
        let existing = Capability {
            res_id: 0xCAFE,
            rights: 0x1,
            mac: 0x11,
        };
        let mut plan = NamespaceProvisioningPlan::root();
        let mut fresh_claim_owners = FreshClaimOwnerInventoryV1::new();
        plan.add_capability_for_domain(CapabilityDomain::GENERIC, existing)
            .expect("shared existing cap");
        let revoked = Cell::new(0usize);
        attach_service_capability_to_plan_with(
            &mut plan,
            &mut fresh_claim_owners,
            existing,
            ServiceCapabilityCustody::Claim(
                abi::capability::ClaimDispositionV1::AlreadyOwnedByCaller,
            ),
            |_| {
                revoked.set(revoked.get() + 1);
                Ok(())
            },
        )
        .expect("exact duplicate is idempotent");
        assert_eq!(revoked.get(), 0);

        let fresh_duplicate = attach_service_capability_to_plan_with(
            &mut plan,
            &mut fresh_claim_owners,
            existing,
            ServiceCapabilityCustody::Claim(abi::capability::ClaimDispositionV1::NewlyAcquired),
            |_| {
                revoked.set(revoked.get() + 1);
                Ok(())
            },
        )
        .expect_err("fresh exact duplicate must release its new claim");
        assert_eq!(fresh_duplicate, libos_common::Error::IOError);
        assert_eq!(revoked.get(), 1);

        let mut full = NamespaceProvisioningPlan::root();
        fill_required_plan_to_capacity(&mut full);
        // A token mismatch is rejected before capacity is checked. Pick
        // resource IDs beyond the synthetic range to reach the full-plan arm.
        let first_unfilled =
            REQUIRED_CAPACITY_FIXTURE_RES_BASE + NamespaceProvisioningPlan::MAX_GRANTS as u32;
        let mut full_fresh_claim_owners = FreshClaimOwnerInventoryV1::new();
        let err = attach_service_capability_to_plan_with(
            &mut full,
            &mut full_fresh_claim_owners,
            Capability {
                res_id: first_unfilled,
                rights: 0x1,
                mac: 0x22,
            },
            ServiceCapabilityCustody::Claim(abi::capability::ClaimDispositionV1::NewlyAcquired),
            |_| {
                revoked.set(revoked.get() + 1);
                Ok(())
            },
        )
        .expect_err("capacity overflow must fail closed");
        assert_eq!(err, libos_common::Error::IOError);
        assert_eq!(revoked.get(), 2);

        let shared_overflow = attach_service_capability_to_plan_with(
            &mut full,
            &mut full_fresh_claim_owners,
            Capability {
                res_id: first_unfilled + 1,
                rights: 0x1,
                mac: 0x33,
            },
            ServiceCapabilityCustody::SharedCache,
            |_| {
                revoked.set(revoked.get() + 1);
                Ok(())
            },
        )
        .expect_err("shared capacity overflow fails without revocation");
        assert_eq!(shared_overflow, libos_common::Error::IOError);
        assert_eq!(revoked.get(), 2);
        assert_eq!(full.len(), NamespaceProvisioningPlan::MAX_GRANTS);
    }

    #[test]
    fn empty_manifest_kex_denies_requested_caps() {
        let kex_buf = build_hashed_kex_without_manifest();
        let kex = ukex::parse_kex(&kex_buf).expect("kex parse");
        let mut plan = NamespaceProvisioningPlan::root();
        let mut fresh_claim_owners = FreshClaimOwnerInventoryV1::new();
        let caps_required = [CapSpecV1 {
            res_id: ResId::make(0x2, 0x3f8).0,
            rights: SERIAL_RIGHTS as u32,
            domain: CapabilityDomain::GENERIC,
            flags: 0,
            reserved: 0,
        }];
        let err =
            apply_verified_kex_manifest_policy_caps_with(VerifiedKexManifestPolicyCapsWithInput {
                seq: 7,
                kind: SandboxServiceKind::USER,
                caps_required: &caps_required,
                caps_optional: &[],
                kex: &kex,
                integrity_policy: IntegrityPolicy::REQUIRE_HASH,
                expected_hash: None,
                plan: &mut plan,
                fresh_claim_owners: &mut fresh_claim_owners,
                claim: |_res: ResId, _rights: Rights| {
                    Ok((
                        Capability {
                            res_id: 0xCAFE,
                            rights: 0x1,
                            mac: 0,
                        },
                        abi::capability::ClaimDispositionV1::NewlyAcquired,
                    ))
                },
                revoke: |_cap: &Capability| Ok(()),
            })
            .expect_err("request caps without manifest must be denied");
        assert_eq!(err.status, SPAWN_RESP_STATUS_DENIED);
        assert_eq!(err.reason, SPAWN_REASON_POLICY_DENY);
    }

    #[test]
    fn shared_cache_service_cap_is_never_revoked_by_attach() {
        let mut plan = NamespaceProvisioningPlan::root();
        let mut fresh_claim_owners = FreshClaimOwnerInventoryV1::new();
        let cap = Capability {
            res_id: 0xDEAD,
            rights: 0x1,
            mac: 0x33,
        };
        attach_service_capability_to_plan(
            &mut plan,
            &mut fresh_claim_owners,
            cap,
            ServiceCapabilityCustody::SharedCache,
        )
        .expect("shared cap attaches");
        attach_service_capability_to_plan(
            &mut plan,
            &mut fresh_claim_owners,
            cap,
            ServiceCapabilityCustody::SharedCache,
        )
        .expect("shared duplicate is idempotent");
        assert_eq!(plan.len(), 1);
        assert_eq!(
            plan.capabilities()[0].rollback_posture,
            CapabilityRollbackPosture::RetainShared
        );
    }

    #[test]
    fn mismatched_already_owned_claim_is_retained_before_denial() {
        let mut plan = NamespaceProvisioningPlan::root();
        let mut fresh_claim_owners = FreshClaimOwnerInventoryV1::new();
        plan.add_capability_for_domain(
            CapabilityDomain::GENERIC,
            Capability {
                res_id: 0xDEAD,
                rights: 0x1,
                mac: 0x33,
            },
        )
        .expect("shared existing cap");
        let err = attach_service_capability_to_plan(
            &mut plan,
            &mut fresh_claim_owners,
            Capability {
                res_id: 0xDEAD,
                rights: 0x2,
                mac: 0x44,
            },
            ServiceCapabilityCustody::Claim(
                abi::capability::ClaimDispositionV1::AlreadyOwnedByCaller,
            ),
        )
        .expect_err("same resource with different authority must fail closed");
        assert_eq!(err, libos_common::Error::PermissionDenied);
        assert_eq!(plan.len(), 1);
    }

    #[test]
    fn core_masks_follow_the_flavor() {
        let arm = cfg!(target_arch = "aarch64");
        let diagnostics = match (diagnostics_remoteops_boost_enabled(), arm) {
            (true, _) => 0b1111u64,
            (false, true) => 0b1101,
            (false, false) => 0b1100,
        };
        for (flavor, available, mask) in [
            (SpawnFlavor::UserPosix, 0b1111u64, if arm { 0b1111 } else { 0b1110 }),
            (SpawnFlavor::Storage, 0b0011, if arm { 0b0011 } else { 0b0010 }),
            (SpawnFlavor::Network, 0b1111, 0b1111),
            (SpawnFlavor::Diagnostics, 0b1111, diagnostics),
        ] {
            assert_eq!(core_mask_for_flavor(flavor, available), mask);
        }
    }


    #[test]
    fn display_qos_profile_is_latency_critical() {
        let profile = qos_profile_for_flavor(SpawnFlavor::Display, 0x1, true);
        assert_eq!(profile.class, QosClassV1::LatencyCritical);
        assert_eq!(profile.latency_budget_ms, 12);
        assert_eq!(profile.affinity_mask, 0x1);
        assert!(profile.reclaim_protect);
        assert!(profile.reservation_hint.is_some());
    }

    #[test]
    fn kex_cas_backend_parse_prefers_tmpfs() {
        assert_eq!(KexCasBackend::parse(Some("tmpfs")), KexCasBackend::TmpFs);
        assert_eq!(KexCasBackend::parse(Some("TMPFS")), KexCasBackend::TmpFs);
        assert_eq!(KexCasBackend::parse(Some("rootfs")), KexCasBackend::RootFs);
        assert_eq!(KexCasBackend::parse(None), KexCasBackend::RootFs);
    }

    #[test]
    fn convert_elf_to_kex_builds_parseable_image() {
        let elf = build_test_elf_image();
        let kex = convert_elf_to_kex_bytes(&elf, 64).expect("elf->kex");
        let view = ukex::parse_kex(&kex).expect("parse generated kex");
        assert_eq!(view.header().arch, TEST_ARCH);
        assert_eq!(view.header().seg_count, 2);
        assert_eq!(view.header().entry_vaddr, 0x400000);
    }

    #[test]
    fn convert_elf_to_kex_rejects_invalid_magic() {
        let mut elf = build_test_elf_image();
        elf[0] = 0;
        let err = convert_elf_to_kex_bytes(&elf, 64).expect_err("must reject invalid ELF");
        assert_eq!(err, KexImportError::BadImage);
    }
}
