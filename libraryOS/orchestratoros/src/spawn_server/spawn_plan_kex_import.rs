fn spawn_flavor_for_request(kind: SandboxServiceKind, runtime: RuntimeId) -> SpawnFlavor {
    match kind {
        SandboxServiceKind::STORAGE => SpawnFlavor::Storage,
        SandboxServiceKind::NETWORK => SpawnFlavor::Network,
        SandboxServiceKind::DIAGNOSTICS => SpawnFlavor::Diagnostics,
        SandboxServiceKind::DISPLAY => SpawnFlavor::Display,
        SandboxServiceKind::AGENTWORKSPACEOS_BROKER => SpawnFlavor::AgentWorkspaceBroker,
        _ => {
            if runtime == RuntimeId::WINDOWS {
                SpawnFlavor::UserWindows
            } else {
                SpawnFlavor::UserPosix
            }
        }
    }
}

const PROC_STATS_CAPACITY: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CapabilityPlanMode {
    RequestDriven,
}

fn reserved_pid_for_flavor(flavor: SpawnFlavor) -> Option<u32> {
    match flavor {
        SpawnFlavor::Storage => Some(spawn_policy::STORAGEOS_PID),
        SpawnFlavor::Network => Some(spawn_policy::NETWORKOS_PID),
        SpawnFlavor::Diagnostics => Some(spawn_policy::DIAGNOSTICSOS_PID),
        SpawnFlavor::Display => Some(spawn_policy::DISPLAYOS_PID),
        SpawnFlavor::UserPosix | SpawnFlavor::UserWindows | SpawnFlavor::AgentWorkspaceBroker => {
            None
        }
    }
}

fn is_pid_active(pid: u32) -> bool {
    let mut entries = [ProcStatEntryV1::default(); PROC_STATS_CAPACITY];
    let Some((_meta, count)) = sched::proc_stats(&mut entries) else {
        return false;
    };
    entries.iter().take(count).any(|entry| {
        entry.pid == pid
            && matches!(
                entry.state,
                ProcStateV1::Running | ProcStateV1::Runnable | ProcStateV1::Dormant
            )
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ReservedSpawnOccupancy {
    Vacant,
    Committed,
    PhantomActive,
    StaleAuthority,
}

fn classify_reserved_spawn_occupancy(
    kernel_active: bool,
    authority_committed_exact: bool,
) -> ReservedSpawnOccupancy {
    match (kernel_active, authority_committed_exact) {
        (false, false) => ReservedSpawnOccupancy::Vacant,
        (true, true) => ReservedSpawnOccupancy::Committed,
        (true, false) => ReservedSpawnOccupancy::PhantomActive,
        (false, true) => ReservedSpawnOccupancy::StaleAuthority,
    }
}

fn reserved_spawn_occupancy(
    flavor: SpawnFlavor,
    pid: u32,
) -> Result<ReservedSpawnOccupancy, &'static str> {
    let node = authority_node_for_flavor(flavor).ok_or("not_reserved_flavor")?;
    let authority_committed_exact = with_spawn_authority_system(|sys| {
        sys.is_spawned(node)
            && sys
                .service_record(node)
                .and_then(|record| record.pid)
                .is_some_and(|recorded_pid| recorded_pid == pid)
    })?;
    Ok(classify_reserved_spawn_occupancy(
        is_pid_active(pid),
        authority_committed_exact,
    ))
}

#[cfg(test)]
mod reserved_spawn_occupancy_tests {
    use super::{ReservedSpawnOccupancy, classify_reserved_spawn_occupancy};

    #[test]
    fn only_kernel_and_exact_authority_commit_is_idempotent_success() {
        assert_eq!(
            classify_reserved_spawn_occupancy(false, false),
            ReservedSpawnOccupancy::Vacant
        );
        assert_eq!(
            classify_reserved_spawn_occupancy(true, true),
            ReservedSpawnOccupancy::Committed
        );
        assert_eq!(
            classify_reserved_spawn_occupancy(true, false),
            ReservedSpawnOccupancy::PhantomActive
        );
        assert_eq!(
            classify_reserved_spawn_occupancy(false, true),
            ReservedSpawnOccupancy::StaleAuthority
        );
    }
}

fn build_spawn_plan(
    req: &abi::spawn::SpawnRequestRef<'_>,
    kind: SandboxServiceKind,
    flavor: SpawnFlavor,
    cap_mode: CapabilityPlanMode,
) -> Result<SpawnPlan, SpawnFailure> {
    let mut plan = build_spawn_plan_base(req.header.budget, kind, flavor)?;
    if cap_mode == CapabilityPlanMode::RequestDriven {
        let caps_required: alloc::vec::Vec<abi::spawn::CapSpecV1> = req.caps_required().collect();
        let caps_optional: alloc::vec::Vec<abi::spawn::CapSpecV1> = req.caps_optional().collect();
        apply_cap_policy_caps(&caps_required, &caps_optional, kind, &mut plan)?;
    }

    plan.cap_count = (plan.plan.len() + plan.plan.optional_len()) as u32;
    Ok(plan)
}

fn build_spawn_plan_base(
    budget_req: BudgetSpecV1,
    kind: SandboxServiceKind,
    flavor: SpawnFlavor,
) -> Result<SpawnPlan, SpawnFailure> {
    if !rollback_claim_custody_is_healthy_v1() {
        serial_println!(
            "[ORCH][SPAWN] deny reason=claim_rollback_quarantined role=claim_custody acceptance_eligible=0 release_proof=0"
        );
        return Err(SpawnFailure::internal(SPAWN_REASON_INTERNAL));
    }
    let limits = spawn_policy::budget_limits_for_service(kind);
    let budget = effective_budget(budget_req, limits)?;
    let (plan, dynamic_namespace_lease) = build_namespace_plan(flavor)?;
    let cap_count = (plan.len() + plan.optional_len()) as u32;
    Ok(SpawnPlan {
        plan,
        cap_count,
        budget,
        dynamic_namespace_lease,
        fresh_claim_owners: Some(FreshClaimOwnerInventoryV1::new()),
    })
}

fn build_spawn_plan_v2(
    caps_required: &[abi::spawn::CapSpecV1],
    caps_optional: &[abi::spawn::CapSpecV1],
    budget_req: BudgetSpecV1,
    kind: SandboxServiceKind,
    flavor: SpawnFlavor,
    cap_mode: CapabilityPlanMode,
) -> Result<SpawnPlan, SpawnFailure> {
    let mut plan = build_spawn_plan_base(budget_req, kind, flavor)?;
    if cap_mode == CapabilityPlanMode::RequestDriven {
        apply_cap_policy_caps(caps_required, caps_optional, kind, &mut plan)?;
    }
    plan.cap_count = (plan.plan.len() + plan.plan.optional_len()) as u32;
    Ok(plan)
}

fn capabilities_equal(lhs: &Capability, rhs: &Capability) -> bool {
    lhs.res_id == rhs.res_id && lhs.rights == rhs.rights && lhs.mac == rhs.mac
}

const ROLLBACK_CLAIM_CUSTODY_CAPACITY_V1: usize = NamespaceProvisioningPlan::MAX_GRANTS * 2 + 1;

/// Move-only ownership of one exact Fresh claim that is still rollback-live.
/// Copyable ABI token bytes may be observed through `capability`, but custody
/// itself moves exactly once into a plan failure or the global quarantine.
#[derive(Debug)]
struct FreshClaimRollbackOwnerV1 {
    capability: Capability,
}

impl FreshClaimRollbackOwnerV1 {
    const fn new(capability: Capability) -> Self {
        Self { capability }
    }

    const fn capability(&self) -> &Capability {
        &self.capability
    }

    fn terminalize_spawn_success(self) {
        // The committed child now owns the resident capability. Consuming this
        // wrapper is the sole success transition out of rollback custody.
        core::hint::black_box(self.capability());
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FreshClaimRetainOutcomeV1 {
    Inserted,
    DuplicateExact,
}

#[derive(Debug)]
struct FreshClaimOwnerInventoryV1 {
    slots: Vec<FreshClaimRollbackOwnerV1>,
}

impl FreshClaimOwnerInventoryV1 {
    const fn new() -> Self {
        Self { slots: Vec::new() }
    }

    const fn is_empty(&self) -> bool {
        self.slots.is_empty()
    }

    #[cfg(test)]
    const fn len(&self) -> usize {
        self.slots.len()
    }

    fn contains(&self, capability: &Capability) -> bool {
        self.slots
            .iter()
            .any(|owner| capabilities_equal(owner.capability(), capability))
    }

    fn try_retain(
        &mut self,
        owner: FreshClaimRollbackOwnerV1,
    ) -> Result<FreshClaimRetainOutcomeV1, FreshClaimRollbackOwnerV1> {
        if self.contains(owner.capability()) {
            return Ok(FreshClaimRetainOutcomeV1::DuplicateExact);
        }
        // Capacity or allocation failure returns the exact move-only owner.
        // The caller retains it in quarantine or its terminal fail-stop frame;
        // no post-effect allocation failure may silently drop claim custody.
        if self.slots.len() >= ROLLBACK_CLAIM_CUSTODY_CAPACITY_V1
            || self.slots.try_reserve(1).is_err()
        {
            return Err(owner);
        }
        self.slots.push(owner);
        Ok(FreshClaimRetainOutcomeV1::Inserted)
    }

    fn into_owners(self) -> impl Iterator<Item = FreshClaimRollbackOwnerV1> {
        self.slots.into_iter()
    }

    fn pop(&mut self) -> Option<FreshClaimRollbackOwnerV1> {
        self.slots.pop()
    }

    fn absorb_or_fail_stop(&mut self, owners: FreshClaimOwnerInventoryV1) {
        for owner in owners.into_owners() {
            if let Err(owner) = self.try_retain(owner) {
                claim_rollback_custody_overflow_fail_stop(owner);
            }
        }
    }

    fn terminalize_spawn_success(self) {
        for owner in self.into_owners() {
            owner.terminalize_spawn_success();
        }
    }
}

#[cold]
fn claim_rollback_custody_overflow_fail_stop(owner: FreshClaimRollbackOwnerV1) -> ! {
    // This frame never unwinds: black_box keeps the exact move-only owner
    // lexically live while admission remains terminally closed.
    ROLLBACK_CLAIM_PLAN_POISONED_V1.store(true, Ordering::Release);
    loop {
        core::hint::black_box(&owner);
        core::hint::spin_loop();
    }
}

#[cold]
fn claim_rollback_custody_state_fail_stop() -> ! {
    loop {
        core::hint::spin_loop();
    }
}

#[derive(Debug)]
struct RollbackPlanClaimsFailureV1 {
    claims: FreshClaimOwnerInventoryV1,
}

static ROLLBACK_CLAIM_QUARANTINE_V1: Mutex<FreshClaimOwnerInventoryV1> =
    Mutex::new(FreshClaimOwnerInventoryV1::new());
static ROLLBACK_CLAIM_PLAN_POISONED_V1: AtomicBool = AtomicBool::new(false);

fn retain_failed_claim_custody_in_v1(
    poisoned: &AtomicBool,
    quarantine: &Mutex<FreshClaimOwnerInventoryV1>,
    owner: FreshClaimRollbackOwnerV1,
) -> Result<FreshClaimRetainOutcomeV1, FreshClaimRollbackOwnerV1> {
    // Admission closes before attempting retention, so no new plan can race a
    // full quarantine and manufacture additional rollback-live authority.
    poisoned.store(true, Ordering::Release);
    quarantine.lock().try_retain(owner)
}

fn retain_failed_claim_custody_v1(owner: FreshClaimRollbackOwnerV1) {
    if let Err(owner) = retain_failed_claim_custody_in_v1(
        &ROLLBACK_CLAIM_PLAN_POISONED_V1,
        &ROLLBACK_CLAIM_QUARANTINE_V1,
        owner,
    ) {
        claim_rollback_custody_overflow_fail_stop(owner);
    }
}

fn revoke_or_retain_fresh_claim_with_v1<FRevoke>(
    owner: FreshClaimRollbackOwnerV1,
    revoke: &mut FRevoke,
    poisoned: &AtomicBool,
    quarantine: &Mutex<FreshClaimOwnerInventoryV1>,
) where
    FRevoke: FnMut(&Capability) -> libos_common::Result<()>,
{
    if revoke(owner.capability()).is_err() {
        if let Err(owner) = retain_failed_claim_custody_in_v1(poisoned, quarantine, owner) {
            claim_rollback_custody_overflow_fail_stop(owner);
        }
    }
}

fn revoke_or_retain_fresh_claim_v1<FRevoke>(owner: FreshClaimRollbackOwnerV1, revoke: &mut FRevoke)
where
    FRevoke: FnMut(&Capability) -> libos_common::Result<()>,
{
    revoke_or_retain_fresh_claim_with_v1(
        owner,
        revoke,
        &ROLLBACK_CLAIM_PLAN_POISONED_V1,
        &ROLLBACK_CLAIM_QUARANTINE_V1,
    );
}

fn rollback_claim_custody_is_healthy_v1() -> bool {
    let quarantine = ROLLBACK_CLAIM_QUARANTINE_V1.lock();
    !ROLLBACK_CLAIM_PLAN_POISONED_V1.load(Ordering::Acquire) && quarantine.is_empty()
}

#[must_use = "rollback failures retain live capability custody and must be propagated"]
fn rollback_fresh_claim_owner_inventory_with<FRevoke>(
    owners: FreshClaimOwnerInventoryV1,
    mut revoke: FRevoke,
) -> Result<(), RollbackPlanClaimsFailureV1>
where
    FRevoke: FnMut(&Capability) -> libos_common::Result<()>,
{
    let mut failures = FreshClaimOwnerInventoryV1::new();
    for owner in owners.into_owners() {
        if revoke(owner.capability()).is_err() {
            if let Err(owner) = failures.try_retain(owner) {
                claim_rollback_custody_overflow_fail_stop(owner);
            }
        }
    }
    if failures.is_empty() {
        Ok(())
    } else {
        Err(RollbackPlanClaimsFailureV1 { claims: failures })
    }
}

#[must_use = "rollback custody is one-shot and its terminal transition must be observed"]
fn rollback_plan_claims_with<FRevoke>(
    plan: &mut SpawnPlan,
    revoke: FRevoke,
) -> Result<FreshClaimCustodyTransitionV1, RollbackPlanClaimsFailureV1>
where
    FRevoke: FnMut(&Capability) -> libos_common::Result<()>,
{
    let Some(owners) = plan.take_fresh_claim_owners() else {
        return Ok(FreshClaimCustodyTransitionV1::AlreadyTerminal);
    };
    rollback_fresh_claim_owner_inventory_with(owners, revoke)?;
    Ok(FreshClaimCustodyTransitionV1::Consumed)
}

fn quarantine_failed_fresh_claim_owners_v1(failure: RollbackPlanClaimsFailureV1) {
    for owner in failure.claims.into_owners() {
        retain_failed_claim_custody_v1(owner);
    }
}

fn rollback_abandoned_fresh_claim_owners_v1(owners: FreshClaimOwnerInventoryV1) {
    if let Err(failure) = rollback_fresh_claim_owner_inventory_with(owners, cap::revoke) {
        quarantine_failed_fresh_claim_owners_v1(failure);
    }
}

fn rollback_plan_claims(seq: u64, stage: &str, plan: &mut SpawnPlan) {
    let result = rollback_plan_claims_with(plan, |cap| {
        if let Err(err) = cap::revoke(cap) {
            let res_id = unsafe { core::ptr::read_unaligned(core::ptr::addr_of!(cap.res_id)) };
            serial_println!(
                "[ORCH][SPAWN] seq={} rollback revoke fail stage={} res=0x{:08x} err={:?}",
                seq,
                stage,
                res_id,
                err
            );
            return Err(err);
        }
        Ok(())
    });
    if let Err(failure) = result {
        for owner in failure.claims.into_owners() {
            let res_id = owner.capability().res_id;
            retain_failed_claim_custody_v1(owner);
            serial_println!(
                "[ORCH][SPAWN] seq={} rollback quarantine stage={} res=0x{:08x} role=claim_custody acceptance_eligible=0 release_proof=0",
                seq,
                stage,
                res_id
            );
        }
    }
}

fn effective_budget(
    req: BudgetSpecV1,
    limits: BudgetLimits,
) -> Result<EffectiveBudget, SpawnFailure> {
    if req.flags != 0 || req.cpu_max_usec != 0 || req.reserved != 0 {
        return Err(SpawnFailure::denied(SPAWN_REASON_POLICY_DENY));
    }

    let mut cpu_weight = req.cpu_weight;
    let mut mem_bytes = req.mem_bytes;
    let mut io_bytes_per_sec = req.io_bytes_per_sec;

    if cpu_weight == 0 {
        cpu_weight = limits.cpu_weight;
    }
    if mem_bytes == 0 {
        mem_bytes = limits.mem_bytes;
    }
    if io_bytes_per_sec == 0 {
        io_bytes_per_sec = limits.io_bytes_per_sec;
    }

    if cpu_weight > limits.cpu_weight {
        cpu_weight = limits.cpu_weight;
    }
    if mem_bytes > limits.mem_bytes {
        mem_bytes = limits.mem_bytes;
    }
    if io_bytes_per_sec > limits.io_bytes_per_sec {
        io_bytes_per_sec = limits.io_bytes_per_sec;
    }

    Ok(EffectiveBudget {
        cpu_weight,
        mem_bytes,
        io_bytes_per_sec,
    })
}

fn build_namespace_plan(
    flavor: SpawnFlavor,
) -> Result<(NamespaceProvisioningPlan, Option<DynamicNamespaceLeaseV1>), SpawnFailure> {
    let (mut plan, dynamic_namespace_lease) = match flavor {
        SpawnFlavor::Storage => {
            let mut plan = NamespaceProvisioningPlan::root();
            plan.set_namespace_ids(
                NamespaceId::root(),
                NamespaceId::root(),
                NamespaceId::new(spawn_policy::STORAGEOS_PID),
            );
            (plan, None)
        }
        SpawnFlavor::Network => {
            let mut plan = NamespaceProvisioningPlan::root();
            plan.set_namespace_ids(
                NamespaceId::root(),
                NamespaceId::root(),
                NamespaceId::new(spawn_policy::NETWORKOS_PID),
            );
            (plan, None)
        }
        SpawnFlavor::Diagnostics => {
            let mut plan = NamespaceProvisioningPlan::root();
            plan.set_namespace_ids(
                NamespaceId::root(),
                NamespaceId::root(),
                NamespaceId::new(spawn_policy::DIAGNOSTICSOS_PID),
            );
            (plan, None)
        }
        SpawnFlavor::Display => {
            let mut plan = NamespaceProvisioningPlan::root();
            plan.set_namespace_ids(
                NamespaceId::root(),
                NamespaceId::root(),
                spawn_policy::display_bootstrap_pid_namespace_v1(),
            );
            (plan, None)
        }
        SpawnFlavor::UserWindows | SpawnFlavor::UserPosix | SpawnFlavor::AgentWorkspaceBroker => {
            // Reserve the libOS-owned identity before constructing any policy
            // that embeds it. The linear owner remains attached to SpawnPlan
            // until the creation transaction consumes or aborts it.
            let lease = reserve_namespace_lease_v1()
                .map_err(|_| SpawnFailure::internal(SPAWN_REASON_INTERNAL))?;
            let identity = lease.identity();
            let windows = flavor == SpawnFlavor::UserWindows;
            (
                scoped_plan(identity.namespace_id, lease.domain_id(), windows),
                Some(lease),
            )
        }
    };
    if let Some(pid) = reserved_pid_for_flavor(flavor) {
        // Reserved target selection is OrchestratorOS policy and remains
        // separate from persistent namespace membership.
        plan.select_bootstrap_reserved_target(pid)
            .map_err(|_| SpawnFailure::internal(SPAWN_REASON_INTERNAL))?;
    }
    Ok((plan, dynamic_namespace_lease))
}

fn scoped_plan(ns_id: u32, domain_id: u16, windows: bool) -> NamespaceProvisioningPlan {
    let mut plan = NamespaceProvisioningPlan::with_namespace_ids(
        NamespaceId::new(ns_id),
        NamespaceId::root(),
        NamespaceId::new(ns_id),
    );
    plan.assign_libos_domain(domain_id);
    allow_rules(&mut plan, ns_id, &["logs/*", "user/*"]);
    if windows {
        allow_rules(&mut plan, ns_id, &["win/*"]);
    } else {
        allow_rules(&mut plan, ns_id, &["posix/*"]);
    }
    plan
}

fn allow_rules(plan: &mut NamespaceProvisioningPlan, ns_id: u32, rules: &[&str]) {
    for rule in rules {
        if let Err(_err) = plan.allow_fs_path(rule) {
            serial_println!(
                "[ORCH][SPAWN] allow_fs_path {} failed (ns={:08X})",
                rule,
                ns_id
            );
        }
    }
}

fn apply_cap_policy_caps(
    caps_required: &[abi::spawn::CapSpecV1],
    caps_optional: &[abi::spawn::CapSpecV1],
    kind: SandboxServiceKind,
    plan: &mut SpawnPlan,
) -> Result<(), SpawnFailure> {
    let Some((namespace_plan, fresh_claim_owners)) = plan.active_claim_parts_mut() else {
        return Err(SpawnFailure::internal(SPAWN_REASON_INTERNAL));
    };
    apply_cap_policy_caps_with(
        caps_required,
        caps_optional,
        kind,
        namespace_plan,
        fresh_claim_owners,
        exo_claim_with_disposition,
        cap::revoke,
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ClaimAttachResult {
    Added,
    AlreadyPresent,
    ClaimFailed,
    AddFailed,
}

/// Move-only request-local custody for every Fresh claim created while a plan
/// is assembled. The claim is recorded before the next fallible operation.
/// Any early return therefore unwinds in reverse order and restores the exact
/// plan checkpoint; success moves custody into the owning `SpawnPlan`
/// inventory without reconstructing it from copyable grant metadata.
struct FreshClaimLedgerV1<'a, FRevoke>
where
    FRevoke: FnMut(&Capability) -> libos_common::Result<()>,
{
    plan: &'a mut NamespaceProvisioningPlan,
    revoke: &'a mut FRevoke,
    checkpoint: libos_common::namespace_plan::CapabilityPlanCheckpointV1,
    fresh_claims: FreshClaimOwnerInventoryV1,
    armed: bool,
}

impl<'a, FRevoke> FreshClaimLedgerV1<'a, FRevoke>
where
    FRevoke: FnMut(&Capability) -> libos_common::Result<()>,
{
    fn new(
        plan: &'a mut NamespaceProvisioningPlan,
        revoke: &'a mut FRevoke,
    ) -> Result<Self, SpawnFailure> {
        let checkpoint = plan.capability_checkpoint();
        Ok(Self {
            plan,
            revoke,
            checkpoint,
            fresh_claims: FreshClaimOwnerInventoryV1::new(),
            armed: true,
        })
    }

    fn claim_and_attach<FClaim>(
        &mut self,
        domain: CapabilityDomain,
        res: ResId,
        rights: Rights,
        optional: bool,
        claim: &mut FClaim,
    ) -> ClaimAttachResult
    where
        FClaim: FnMut(
            ResId,
            Rights,
        )
            -> libos_common::Result<(Capability, abi::capability::ClaimDispositionV1)>,
    {
        let (claimed, disposition) = match claim(res, rights) {
            Ok(claimed) => claimed,
            Err(_) => return ClaimAttachResult::ClaimFailed,
        };
        let rollback_posture = match disposition {
            abi::capability::ClaimDispositionV1::NewlyAcquired => {
                // Move-only custody is retained before plan insertion or any
                // subsequent validation can fail.
                let owner = FreshClaimRollbackOwnerV1::new(claimed);
                if let Err(owner) = self.fresh_claims.try_retain(owner) {
                    claim_rollback_custody_overflow_fail_stop(owner);
                }
                if !Rights::from_bits_retain(claimed.rights).contains(Rights::S) {
                    return ClaimAttachResult::AddFailed;
                }
                CapabilityRollbackPosture::RevokeOnRollback
            }
            abi::capability::ClaimDispositionV1::AlreadyOwnedByCaller => {
                CapabilityRollbackPosture::RetainShared
            }
        };
        let add_result = if optional {
            self.plan
                .add_capability_optional_for_domain_with_rollback_posture(
                    domain,
                    claimed,
                    rollback_posture,
                )
        } else {
            self.plan.add_capability_for_domain_with_rollback_posture(
                domain,
                claimed,
                rollback_posture,
            )
        };
        match add_result {
            Ok(()) => ClaimAttachResult::Added,
            Err(libos_common::namespace_plan::AddCapabilityError::DuplicateExact)
                if disposition == abi::capability::ClaimDispositionV1::AlreadyOwnedByCaller =>
            {
                ClaimAttachResult::AlreadyPresent
            }
            Err(_) => ClaimAttachResult::AddFailed,
        }
    }

    fn commit_into(mut self, destination: &mut FreshClaimOwnerInventoryV1) {
        self.armed = false;
        let owners = core::mem::replace(&mut self.fresh_claims, FreshClaimOwnerInventoryV1::new());
        destination.absorb_or_fail_stop(owners);
    }

    fn rollback_in_place(&mut self) {
        if !self.armed {
            return;
        }
        self.armed = false;
        while let Some(owner) = self.fresh_claims.pop() {
            revoke_or_retain_fresh_claim_v1(owner, &mut *self.revoke);
        }
        if self
            .plan
            .restore_capability_checkpoint(self.checkpoint)
            .is_err()
        {
            ROLLBACK_CLAIM_PLAN_POISONED_V1.store(true, Ordering::Release);
        }
    }
}

impl<FRevoke> Drop for FreshClaimLedgerV1<'_, FRevoke>
where
    FRevoke: FnMut(&Capability) -> libos_common::Result<()>,
{
    fn drop(&mut self) {
        self.rollback_in_place();
    }
}

fn apply_cap_policy_caps_with<FClaim, FRevoke>(
    caps_required: &[abi::spawn::CapSpecV1],
    caps_optional: &[abi::spawn::CapSpecV1],
    kind: SandboxServiceKind,
    plan: &mut NamespaceProvisioningPlan,
    fresh_claim_owners: &mut FreshClaimOwnerInventoryV1,
    mut claim: FClaim,
    mut revoke: FRevoke,
) -> Result<(), SpawnFailure>
where
    FClaim: FnMut(
        ResId,
        Rights,
    ) -> libos_common::Result<(Capability, abi::capability::ClaimDispositionV1)>,
    FRevoke: FnMut(&Capability) -> libos_common::Result<()>,
{
    let whitelist = spawn_policy::cap_whitelist_for_service(kind);
    let mut ledger = FreshClaimLedgerV1::new(plan, &mut revoke)?;

    for spec in caps_required {
        if spec.flags != 0 || spec.reserved != 0 {
            return Err(SpawnFailure::denied(SPAWN_REASON_POLICY_DENY));
        }
        let Some(entry) = whitelist_entry(whitelist, spec.res_id, spec.domain) else {
            return Err(SpawnFailure::denied(SPAWN_REASON_POLICY_DENY));
        };
        if (spec.rights & !entry.rights) != 0 || spec.rights == 0 {
            return Err(SpawnFailure::denied(SPAWN_REASON_POLICY_DENY));
        }
        let rights = Rights::from_bits_truncate(spec.rights);
        if !rights.contains(Rights::S) {
            return Err(SpawnFailure::denied(SPAWN_REASON_POLICY_DENY));
        }
        let res = ResId::new(spec.res_id);
        match ledger.claim_and_attach(spec.domain, res, rights, false, &mut claim) {
            ClaimAttachResult::Added | ClaimAttachResult::AlreadyPresent => {}
            ClaimAttachResult::ClaimFailed | ClaimAttachResult::AddFailed => {
                return Err(SpawnFailure::denied(SPAWN_REASON_POLICY_DENY));
            }
        }
    }

    for spec in caps_optional {
        if spec.flags != 0 || spec.reserved != 0 {
            continue;
        }
        let Some(entry) = whitelist_entry(whitelist, spec.res_id, spec.domain) else {
            continue;
        };
        let rights_bits = spec.rights & entry.rights;
        if rights_bits == 0 {
            continue;
        }
        let rights = Rights::from_bits_truncate(rights_bits);
        if !rights.contains(Rights::S) {
            serial_println!(
                "[ORCH][SPAWN] optional cap denied reason=missing_rollback_authority res=0x{:08x}",
                spec.res_id
            );
            continue;
        }
        let res = ResId::new(spec.res_id);
        match ledger.claim_and_attach(spec.domain, res, rights, true, &mut claim) {
            ClaimAttachResult::Added | ClaimAttachResult::AlreadyPresent => {}
            ClaimAttachResult::ClaimFailed => {
                serial_println!(
                    "[ORCH][SPAWN] optional cap claim failed res=0x{:08x}",
                    spec.res_id
                );
            }
            ClaimAttachResult::AddFailed => {
                serial_println!(
                    "[ORCH][SPAWN] optional cap add failed res=0x{:08x}",
                    spec.res_id
                );
                return Err(SpawnFailure::denied(SPAWN_REASON_POLICY_DENY));
            }
        }
    }

    append_serial_optional_with(&mut ledger, whitelist, &mut claim)?;

    ledger.commit_into(fresh_claim_owners);
    Ok(())
}

fn append_serial_optional_with<FClaim, FRevoke>(
    ledger: &mut FreshClaimLedgerV1<'_, FRevoke>,
    entries: &[CapWhitelistEntry],
    claim: &mut FClaim,
) -> Result<(), SpawnFailure>
where
    FClaim: FnMut(
        ResId,
        Rights,
    ) -> libos_common::Result<(Capability, abi::capability::ClaimDispositionV1)>,
    FRevoke: FnMut(&Capability) -> libos_common::Result<()>,
{
    let Some(entry) = entries
        .iter()
        .find(|entry| entry.res_id == ResId::make(0x2, 0x3f8).0)
    else {
        return Ok(());
    };
    let rights = Rights::from_bits_truncate(entry.rights);
    let res = ResId::new(entry.res_id);
    if ledger.plan.has_capability(entry.res_id, entry.domain) {
        return Ok(());
    }
    match ledger.claim_and_attach(entry.domain, res, rights, true, claim) {
        ClaimAttachResult::Added
        | ClaimAttachResult::AlreadyPresent
        | ClaimAttachResult::ClaimFailed => Ok(()),
        ClaimAttachResult::AddFailed => Err(SpawnFailure::denied(SPAWN_REASON_POLICY_DENY)),
    }
}

fn read_cap_res_id(cap: &Capability) -> u32 {
    unsafe { core::ptr::read_unaligned(core::ptr::addr_of!(cap.res_id)) }
}

fn read_cap_rights(cap: &Capability) -> u32 {
    unsafe { core::ptr::read_unaligned(core::ptr::addr_of!(cap.rights)) }
}

fn cap_whitelist_fingerprint(entries: &[CapWhitelistEntry]) -> u64 {
    // Stable 64-bit FNV-1a over whitelist rows for audit correlation.
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for entry in entries {
        for word in [
            entry.res_id as u64,
            entry.rights as u64,
            entry.domain.as_raw() as u64,
        ] {
            h ^= word;
            h = h.wrapping_mul(0x1000_0000_01b3);
        }
    }
    h
}

fn enforce_spawn_plan_whitelist(
    seq: u64,
    kind: SandboxServiceKind,
    plan: &NamespaceProvisioningPlan,
) -> Result<(), SpawnFailure> {
    let whitelist = spawn_policy::cap_whitelist_for_service(kind);
    let fp = cap_whitelist_fingerprint(whitelist);

    for grant in plan.capabilities() {
        let res_id = read_cap_res_id(&grant.capability);
        let rights = read_cap_rights(&grant.capability);
        let Some(entry) = whitelist_entry(whitelist, res_id, grant.domain) else {
            serial_println!(
                "[ORCH][SPAWN] deny seq={} reason=whitelist_miss res=0x{:08x} domain={} fp=0x{:016x}",
                seq,
                res_id,
                grant.domain.as_raw(),
                fp
            );
            return Err(SpawnFailure::denied(SPAWN_REASON_POLICY_DENY));
        };
        if rights == 0 || (rights & !entry.rights) != 0 {
            serial_println!(
                "[ORCH][SPAWN] deny seq={} reason=whitelist_rights res=0x{:08x} req=0x{:x} allow=0x{:x} fp=0x{:016x}",
                seq,
                res_id,
                rights,
                entry.rights,
                fp
            );
            return Err(SpawnFailure::denied(SPAWN_REASON_POLICY_DENY));
        }
    }

    for grant in plan.optional_capabilities() {
        let res_id = read_cap_res_id(&grant.capability);
        let rights = read_cap_rights(&grant.capability);
        let Some(entry) = whitelist_entry(whitelist, res_id, grant.domain) else {
            serial_println!(
                "[ORCH][SPAWN] deny seq={} reason=whitelist_opt_miss res=0x{:08x} domain={} fp=0x{:016x}",
                seq,
                res_id,
                grant.domain.as_raw(),
                fp
            );
            return Err(SpawnFailure::denied(SPAWN_REASON_POLICY_DENY));
        };
        if rights == 0 || (rights & !entry.rights) != 0 {
            serial_println!(
                "[ORCH][SPAWN] deny seq={} reason=whitelist_opt_rights res=0x{:08x} req=0x{:x} allow=0x{:x} fp=0x{:016x}",
                seq,
                res_id,
                rights,
                entry.rights,
                fp
            );
            return Err(SpawnFailure::denied(SPAWN_REASON_POLICY_DENY));
        }
    }

    serial_println!(
        "[ORCH][SPAWN] whitelist seq={} kind=0x{:x} fp=0x{:016x} req_caps={} opt_caps={}",
        seq,
        kind.0,
        fp,
        plan.len(),
        plan.optional_len()
    );
    Ok(())
}

#[cfg(test)]
fn apply_namespace_hint(
    seq: u64,
    kind: SandboxServiceKind,
    req: &abi::spawn::SpawnRequestRef<'_>,
    plan: &mut NamespaceProvisioningPlan,
) -> Result<(), SpawnFailure> {
    apply_namespace_hint_policy(seq, kind, req.header.namespace_hint, plan)
}

fn apply_namespace_hint_to_spawn_plan(
    seq: u64,
    kind: SandboxServiceKind,
    req: &abi::spawn::SpawnRequestRef<'_>,
    plan: &mut SpawnPlan,
) -> Result<(), SpawnFailure> {
    apply_namespace_hint_policy_to_spawn_plan(seq, kind, req.header.namespace_hint, plan)
}

fn apply_namespace_hint_policy_to_spawn_plan(
    seq: u64,
    kind: SandboxServiceKind,
    hint: NamespaceId,
    plan: &mut SpawnPlan,
) -> Result<(), SpawnFailure> {
    let Some(identity) = plan.dynamic_namespace_identity() else {
        return apply_namespace_hint_policy(seq, kind, hint, &mut plan.plan);
    };
    if hint.is_unbound() {
        return Ok(());
    }
    if hint.raw() != identity.namespace_id {
        serial_println!(
            "[ORCH][SPAWN] deny seq={} reason=leased_namespace_hint_mismatch kind=0x{:x} leased={} generation={} hint={} role=namespace_lease acceptance_eligible=0 release_proof=0",
            seq,
            kind.0,
            identity.namespace_id,
            identity.generation,
            hint.raw()
        );
        return Err(SpawnFailure::denied(SPAWN_REASON_POLICY_DENY));
    }

    // An exact hint is an idempotent assertion, never authority to rebase the
    // identity already bound into the plan by the lease.
    let cfg = plan.plan.namespace_config();
    let domain_matches = plan
        .plan
        .libos_domain()
        .is_some_and(|domain| u32::from(domain) == identity.namespace_id);
    if cfg.fs.raw() != identity.namespace_id
        || cfg.pid.raw() != identity.namespace_id
        || !domain_matches
    {
        serial_println!(
            "[ORCH][SPAWN] deny seq={} reason=leased_namespace_plan_identity_mismatch leased={} generation={} fs={} pid={} domain={:?} role=namespace_lease acceptance_eligible=0 release_proof=0",
            seq,
            identity.namespace_id,
            identity.generation,
            cfg.fs.raw(),
            cfg.pid.raw(),
            plan.plan.libos_domain()
        );
        return Err(SpawnFailure::internal(SPAWN_REASON_INTERNAL));
    }
    Ok(())
}

fn apply_namespace_hint_policy(
    seq: u64,
    kind: SandboxServiceKind,
    hint: NamespaceId,
    plan: &mut NamespaceProvisioningPlan,
) -> Result<(), SpawnFailure> {
    const FIRST_DYNAMIC_USER_NAMESPACE_ID: u32 = 100;
    if hint.raw() == NamespaceId::root().raw() || hint.is_unbound() {
        return Ok(());
    }
    let targets = spawn_policy::namespace_hint_targets_for_service(kind);
    if !targets.fs && !targets.net && !targets.pid {
        serial_println!(
            "[ORCH][SPAWN] deny seq={} reason=namespace_hint kind=0x{:x} hint={}",
            seq,
            kind.0,
            hint.raw()
        );
        return Err(SpawnFailure::denied(SPAWN_REASON_POLICY_DENY));
    }
    if hint.raw() > 0x7FFF {
        serial_println!(
            "[ORCH][SPAWN] deny seq={} reason=namespace_hint_range hint={}",
            seq,
            hint.raw()
        );
        return Err(SpawnFailure::denied(SPAWN_REASON_POLICY_DENY));
    }
    if !known_user_namespace(hint) && hint.raw() < FIRST_DYNAMIC_USER_NAMESPACE_ID {
        serial_println!(
            "[ORCH][SPAWN] deny seq={} reason=namespace_hint_reserved hint={}",
            seq,
            hint.raw()
        );
        return Err(SpawnFailure::denied(SPAWN_REASON_POLICY_DENY));
    }
    let base_cfg = plan.namespace_config();
    let mut cfg = base_cfg;
    if targets.fs {
        cfg.fs = hint;
    }
    if targets.net {
        cfg.net = hint;
    }
    if targets.pid {
        cfg.pid = hint;
    }

    if kind == SandboxServiceKind::USER {
        // v0 rule: USER hint may rebase fs/pid only; net keeps baseline plan.
        if cfg.fs.raw() != cfg.pid.raw() {
            serial_println!(
                "[ORCH][SPAWN] deny seq={} reason=namespace_hint_conflict fs={} pid={}",
                seq,
                cfg.fs.raw(),
                cfg.pid.raw()
            );
            return Err(SpawnFailure::denied(SPAWN_REASON_POLICY_DENY));
        }
        if !targets.net && cfg.net.raw() != base_cfg.net.raw() {
            serial_println!(
                "[ORCH][SPAWN] deny seq={} reason=namespace_hint_net_override net={} base_net={}",
                seq,
                cfg.net.raw(),
                base_cfg.net.raw()
            );
            return Err(SpawnFailure::denied(SPAWN_REASON_POLICY_DENY));
        }
    }

    plan.set_namespace_ids(cfg.fs, cfg.net, cfg.pid);
    if targets.fs || targets.net || targets.pid {
        let domain_id = u16::try_from(cfg.fs.raw()).map_err(|_| {
            serial_println!(
                "[ORCH][SPAWN] deny seq={} reason=namespace_hint_domain_range hint={}",
                seq,
                hint.raw()
            );
            SpawnFailure::denied(SPAWN_REASON_POLICY_DENY)
        })?;
        plan.assign_libos_domain(domain_id);
    }
    serial_println!(
        "[ORCH][SPAWN] namespace_hint seq={} hint={} base_fs={} base_net={} base_pid={} fs={} net={} pid={} precedence=hint(fs={},net={},pid={})",
        seq,
        hint.raw(),
        base_cfg.fs.raw(),
        base_cfg.net.raw(),
        base_cfg.pid.raw(),
        cfg.fs.raw(),
        cfg.net.raw(),
        cfg.pid.raw(),
        targets.fs as u8,
        targets.net as u8,
        targets.pid as u8
    );
    Ok(())
}

fn verify_raw_image_integrity(
    policy: IntegrityPolicy,
    image: &[u8],
    expected_hash: Option<&[u8]>,
) -> Result<(), SpawnFailure> {
    if image.starts_with(b"KEX1") {
        let kex =
            ukex::parse_kex(image).map_err(|_| SpawnFailure::denied(SPAWN_REASON_BAD_INTEGRITY))?;
        return ukex::verify_integrity(&kex, policy, expected_hash)
            .map_err(|_| SpawnFailure::denied(SPAWN_REASON_BAD_INTEGRITY));
    }
    match policy {
        IntegrityPolicy::ALLOW_UNSIGNED => return Ok(()),
        IntegrityPolicy::REQUIRE_HASH => {}
        _ => return Err(SpawnFailure::denied(SPAWN_REASON_BAD_INTEGRITY)),
    }
    let Some(expected) = expected_hash else {
        return Err(SpawnFailure::denied(SPAWN_REASON_BAD_INTEGRITY));
    };
    if expected.len() != 32 {
        return Err(SpawnFailure::denied(SPAWN_REASON_BAD_INTEGRITY));
    }
    let calc = Sha256::digest(image);
    if calc.as_slice() != expected {
        return Err(SpawnFailure::denied(SPAWN_REASON_BAD_INTEGRITY));
    }
    Ok(())
}

fn enforce_direct_image_integrity_posture(
    flavor: SpawnFlavor,
    image_kind: ImageKind,
    policy: IntegrityPolicy,
) -> Result<(), SpawnFailure> {
    if is_user_flavor(flavor)
        && matches!(image_kind, ImageKind::KEX | ImageKind::ELF | ImageKind::PE)
        && policy == IntegrityPolicy::ALLOW_UNSIGNED
    {
        return Err(SpawnFailure::denied(SPAWN_REASON_BAD_INTEGRITY));
    }
    Ok(())
}

fn verify_kex_integrity_for_spawn(
    kex: &ukex::KexView<'_>,
    policy: IntegrityPolicy,
    expected_hash: Option<&[u8]>,
) -> Result<(), SpawnFailure> {
    ukex::verify_integrity(kex, policy, expected_hash)
        .map_err(|_| SpawnFailure::denied(SPAWN_REASON_BAD_INTEGRITY))
}

#[cfg(target_arch = "x86_64")]
const TARGET_KEX_ARCH: KexArch = KexArch::X86_64;
#[cfg(target_arch = "aarch64")]
const TARGET_KEX_ARCH: KexArch = KexArch::AARCH64;

#[cfg(target_arch = "x86_64")]
const TARGET_ELF_MACHINE: u16 = EM_X86_64;
#[cfg(target_arch = "aarch64")]
const TARGET_ELF_MACHINE: u16 = EM_AARCH64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum KexCasBackend {
    RootFs,
    TmpFs,
}

impl KexCasBackend {
    fn parse(raw: Option<&str>) -> Self {
        match raw {
            Some(v) if v.trim().eq_ignore_ascii_case("tmpfs") => Self::TmpFs,
            _ => Self::RootFs,
        }
    }

    fn from_env() -> Self {
        let raw = option_env!("KAGIROI_KEX_CAS_BACKEND").or(option_env!("KEX_CAS_BACKEND"));
        Self::parse(raw)
    }

    fn label(self) -> &'static str {
        match self {
            Self::RootFs => "rootfs",
            Self::TmpFs => "tmpfs",
        }
    }

    fn base_dir(self) -> &'static str {
        match self {
            Self::RootFs => KEX_CAS_ROOTFS_DIR,
            Self::TmpFs => KEX_CAS_TMPFS_DIR,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum KexImportError {
    BadImage,
    BadIntegrity,
    Internal,
}

#[derive(Clone, Copy, Debug)]
struct ElfLoadSegmentTmp {
    vaddr: u64,
    memsz: u64,
    filesz: u64,
    fileoff: u64,
    perm: u8,
    kind: u8,
    align_log2: u8,
}

fn is_user_flavor(flavor: SpawnFlavor) -> bool {
    matches!(flavor, SpawnFlavor::UserPosix | SpawnFlavor::UserWindows)
}

fn kex_import_failure_to_response(seq: u64, err: KexImportError) -> SpawnResponsePacket {
    let (status, reason) = match err {
        KexImportError::BadImage => (SPAWN_RESP_STATUS_INVALID, SPAWN_REASON_BAD_IMAGE),
        KexImportError::BadIntegrity => (SPAWN_RESP_STATUS_DENIED, SPAWN_REASON_BAD_INTEGRITY),
        KexImportError::Internal => (SPAWN_RESP_STATUS_ERROR, SPAWN_REASON_INTERNAL),
    };
    build_response_packet(seq, status, reason, 0, 0)
}

#[cfg(target_arch = "x86_64")]
fn target_arch_label() -> &'static str {
    "x86_64"
}

#[cfg(target_arch = "aarch64")]
fn target_arch_label() -> &'static str {
    "aarch64"
}

fn read_u16_le_checked(bytes: &[u8], off: usize) -> Result<u16, KexImportError> {
    let end = off.checked_add(2).ok_or(KexImportError::BadImage)?;
    if end > bytes.len() {
        return Err(KexImportError::BadImage);
    }
    Ok(u16::from_le_bytes([bytes[off], bytes[off + 1]]))
}

fn read_u32_le_checked(bytes: &[u8], off: usize) -> Result<u32, KexImportError> {
    let end = off.checked_add(4).ok_or(KexImportError::BadImage)?;
    if end > bytes.len() {
        return Err(KexImportError::BadImage);
    }
    Ok(u32::from_le_bytes([
        bytes[off],
        bytes[off + 1],
        bytes[off + 2],
        bytes[off + 3],
    ]))
}

fn read_u64_le_checked(bytes: &[u8], off: usize) -> Result<u64, KexImportError> {
    let end = off.checked_add(8).ok_or(KexImportError::BadImage)?;
    if end > bytes.len() {
        return Err(KexImportError::BadImage);
    }
    Ok(u64::from_le_bytes([
        bytes[off],
        bytes[off + 1],
        bytes[off + 2],
        bytes[off + 3],
        bytes[off + 4],
        bytes[off + 5],
        bytes[off + 6],
        bytes[off + 7],
    ]))
}

fn checked_align_up(value: usize, align: usize) -> Option<usize> {
    if align == 0 {
        return Some(value);
    }
    let add = value.checked_add(align - 1)?;
    Some(add & !(align - 1))
}

fn log2_align(value: u64) -> u8 {
    if value == 0 || !value.is_power_of_two() {
        return 12;
    }
    value.trailing_zeros() as u8
}

fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len().saturating_mul(2));
    for b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

fn build_elf_cas_path(backend: KexCasBackend, key_hex: &str) -> String {
    alloc::format!(
        "{}/{}/{}.kex",
        backend.base_dir(),
        target_arch_label(),
        key_hex
    )
}

fn convert_elf_to_kex_bytes(elf: &[u8], stack_pages: usize) -> Result<Vec<u8>, KexImportError> {
    if elf.len() < 64 {
        return Err(KexImportError::BadImage);
    }
    if &elf[0..4] != b"\x7fELF" {
        return Err(KexImportError::BadImage);
    }
    if elf[EI_CLASS] != ELFCLASS64 || elf[EI_DATA] != ELFDATA2LSB {
        return Err(KexImportError::BadImage);
    }

    let e_type = read_u16_le_checked(elf, 16)?;
    if e_type != ET_EXEC && e_type != ET_DYN {
        return Err(KexImportError::BadImage);
    }
    let e_machine = read_u16_le_checked(elf, 18)?;
    if e_machine != TARGET_ELF_MACHINE {
        return Err(KexImportError::BadImage);
    }
    let e_entry = read_u64_le_checked(elf, 24)?;
    let e_phoff =
        usize::try_from(read_u64_le_checked(elf, 32)?).map_err(|_| KexImportError::BadImage)?;
    let e_phentsize = read_u16_le_checked(elf, 54)? as usize;
    let e_phnum = read_u16_le_checked(elf, 56)? as usize;
    if e_phentsize < 56 || e_phnum == 0 {
        return Err(KexImportError::BadImage);
    }
    let ph_size = e_phentsize
        .checked_mul(e_phnum)
        .ok_or(KexImportError::BadImage)?;
    let ph_end = e_phoff
        .checked_add(ph_size)
        .ok_or(KexImportError::BadImage)?;
    if ph_end > elf.len() {
        return Err(KexImportError::BadImage);
    }

    let mut segs: Vec<ElfLoadSegmentTmp> = Vec::new();
    for i in 0..e_phnum {
        let off = e_phoff
            .checked_add(i.checked_mul(e_phentsize).ok_or(KexImportError::BadImage)?)
            .ok_or(KexImportError::BadImage)?;
        let ph_end = off.checked_add(56).ok_or(KexImportError::BadImage)?;
        if ph_end > elf.len() {
            return Err(KexImportError::BadImage);
        }

        let p_type = read_u32_le_checked(elf, off)?;
        if p_type != PT_LOAD {
            continue;
        }
        let p_flags = read_u32_le_checked(elf, off + 4)?;
        let p_offset = read_u64_le_checked(elf, off + 8)?;
        let p_vaddr = read_u64_le_checked(elf, off + 16)?;
        let p_filesz = read_u64_le_checked(elf, off + 32)?;
        let p_memsz = read_u64_le_checked(elf, off + 40)?;
        let p_align = read_u64_le_checked(elf, off + 48)?;

        if p_filesz > p_memsz {
            return Err(KexImportError::BadImage);
        }

        let src_off = usize::try_from(p_offset).map_err(|_| KexImportError::BadImage)?;
        let file_len = usize::try_from(p_filesz).map_err(|_| KexImportError::BadImage)?;
        let src_end = src_off
            .checked_add(file_len)
            .ok_or(KexImportError::BadImage)?;
        if src_end > elf.len() {
            return Err(KexImportError::BadImage);
        }

        let mut perm = 0u8;
        if (p_flags & PF_R) != 0 {
            perm |= KEX_SEG_PERM_R;
        }
        if (p_flags & PF_W) != 0 {
            perm |= KEX_SEG_PERM_W;
        }
        if (p_flags & PF_X) != 0 {
            perm |= KEX_SEG_PERM_X;
        }
        let kind = if (perm & KEX_SEG_PERM_X) != 0 {
            KEX_SEG_KIND_CODE
        } else if (perm & KEX_SEG_PERM_W) != 0 {
            KEX_SEG_KIND_DATA
        } else {
            KEX_SEG_KIND_RODATA
        };

        segs.push(ElfLoadSegmentTmp {
            vaddr: p_vaddr,
            memsz: p_memsz,
            filesz: p_filesz,
            fileoff: p_offset,
            perm,
            kind,
            align_log2: log2_align(p_align),
        });
    }
    if segs.is_empty() {
        return Err(KexImportError::BadImage);
    }
    segs.sort_by_key(|s| s.vaddr);

    let header_len = core::mem::size_of::<KexHeaderV1>();
    let seg_table_off = checked_align_up(header_len, 8).ok_or(KexImportError::BadImage)?;
    let seg_table_len = segs
        .len()
        .checked_mul(core::mem::size_of::<KexSegmentDesc>())
        .ok_or(KexImportError::BadImage)?;
    let payload_base = checked_align_up(
        seg_table_off
            .checked_add(seg_table_len)
            .ok_or(KexImportError::BadImage)?,
        8,
    )
    .ok_or(KexImportError::BadImage)?;

    let mut payload: Vec<u8> = Vec::new();
    let mut segments: Vec<KexSegmentDesc> = Vec::with_capacity(segs.len());
    for seg in segs.iter() {
        let src_off = usize::try_from(seg.fileoff).map_err(|_| KexImportError::BadImage)?;
        let file_len = usize::try_from(seg.filesz).map_err(|_| KexImportError::BadImage)?;
        let src_end = src_off
            .checked_add(file_len)
            .ok_or(KexImportError::BadImage)?;
        if src_end > elf.len() {
            return Err(KexImportError::BadImage);
        }
        let dst_off = payload_base
            .checked_add(payload.len())
            .ok_or(KexImportError::BadImage)?;
        if file_len > 0 {
            payload.extend_from_slice(&elf[src_off..src_end]);
        }
        segments.push(KexSegmentDesc {
            vaddr: seg.vaddr,
            memsz: seg.memsz,
            filesz: seg.filesz,
            fileoff: dst_off as u64,
            perm: seg.perm,
            kind: seg.kind,
            align_log2: seg.align_log2,
            flags: 0,
            reserved: 0,
        });
    }

    let mut out: Vec<u8> = vec![0; header_len];
    if out.len() < seg_table_off {
        out.resize(seg_table_off, 0);
    }
    let seg_bytes = unsafe {
        core::slice::from_raw_parts(
            segments.as_ptr() as *const u8,
            segments.len() * core::mem::size_of::<KexSegmentDesc>(),
        )
    };
    out.extend_from_slice(seg_bytes);
    if out.len() < payload_base {
        out.resize(payload_base, 0);
    }
    out.extend_from_slice(payload.as_slice());

    let hash_desc_off = checked_align_up(out.len(), 8).ok_or(KexImportError::BadImage)?;
    if out.len() < hash_desc_off {
        out.resize(hash_desc_off, 0);
    }
    let digest_off = hash_desc_off
        .checked_add(core::mem::size_of::<KexHashDescV1>())
        .ok_or(KexImportError::BadImage)?;
    let digest_off_u32 = u32::try_from(digest_off).map_err(|_| KexImportError::BadImage)?;
    let hash_desc = KexHashDescV1 {
        alg: 1,
        flags: 0,
        digest_off: digest_off_u32,
        digest_len: 32,
    };
    let hash_desc_bytes = unsafe {
        core::slice::from_raw_parts(
            &hash_desc as *const KexHashDescV1 as *const u8,
            core::mem::size_of::<KexHashDescV1>(),
        )
    };
    out.extend_from_slice(hash_desc_bytes);
    if out.len() < digest_off {
        out.resize(digest_off, 0);
    }
    let digest_end = digest_off.checked_add(32).ok_or(KexImportError::BadImage)?;
    out.resize(digest_end, 0);

    let initial_stack_size = stack_pages
        .checked_mul(4096)
        .and_then(|v| u32::try_from(v).ok())
        .ok_or(KexImportError::Internal)?;
    let seg_table_off_u32 = u32::try_from(seg_table_off).map_err(|_| KexImportError::BadImage)?;
    let seg_count_u16 = u16::try_from(segments.len()).map_err(|_| KexImportError::BadImage)?;
    let hash_desc_off_u32 = u32::try_from(hash_desc_off).map_err(|_| KexImportError::BadImage)?;
    let header = KexHeaderV1 {
        magic: KEX_MAGIC,
        version: KEX_VERSION_V1,
        arch: TARGET_KEX_ARCH,
        flags: 0,
        header_len: header_len as u32,
        entry_vaddr: e_entry,
        initial_stack_size,
        reserved0: 0,
        tls_desc: Default::default(),
        seg_table_off: seg_table_off_u32,
        seg_count: seg_count_u16,
        reserved1: 0,
        import_table_off: 0,
        import_count: 0,
        reserved2: 0,
        cap_manifest_off: 0,
        cap_count: 0,
        reserved3: 0,
        str_table_off: 0,
        str_table_len: 0,
        hash_desc_off: hash_desc_off_u32,
        sig_off: 0,
        sig_len: 0,
    };
    let header_bytes = unsafe {
        core::slice::from_raw_parts(
            &header as *const KexHeaderV1 as *const u8,
            core::mem::size_of::<KexHeaderV1>(),
        )
    };
    out[0..header_bytes.len()].copy_from_slice(header_bytes);

    let mut hasher = Sha256::new();
    hasher.update(&out[..digest_off]);
    let digest = hasher.finalize();
    out[digest_off..digest_off + 32].copy_from_slice(digest.as_slice());

    ukex::parse_kex(out.as_slice()).map_err(|_| KexImportError::BadImage)?;
    Ok(out)
}

fn import_user_elf_to_kex_with_cas(
    seq: u64,
    image_bytes: &[u8],
    policy: IntegrityPolicy,
    expected_hash: Option<&[u8]>,
) -> Result<Vec<u8>, KexImportError> {
    verify_raw_image_integrity(policy, image_bytes, expected_hash)
        .map_err(|_| KexImportError::BadIntegrity)?;

    let backend = KexCasBackend::from_env();
    let key_hash = Sha256::digest(image_bytes);
    let key_hex = hex_encode(key_hash.as_slice());
    let cas_path = build_elf_cas_path(backend, key_hex.as_str());
    let fs = libos_common::fs::global_fs();

    match fs.read_all(cas_path.as_str()) {
        Ok(cached) => match ukex::parse_kex(cached.as_slice()) {
            Ok(_) => {
                serial_println!(
                    "[ORCH][KEXIMP] seq={} hit backend={} key={} bytes={}",
                    seq,
                    backend.label(),
                    key_hex.as_str(),
                    cached.len()
                );
                return Ok(cached);
            }
            Err(err) => {
                serial_println!(
                    "[ORCH][KEXIMP] seq={} stale backend={} key={} err={:?}",
                    seq,
                    backend.label(),
                    key_hex.as_str(),
                    err
                );
            }
        },
        Err(libos_common::Error::NotFound) => {}
        Err(err) => {
            serial_println!(
                "[ORCH][KEXIMP] seq={} read_err backend={} key={} err={:?}",
                seq,
                backend.label(),
                key_hex.as_str(),
                err
            );
            return Err(KexImportError::Internal);
        }
    }

    let generated = convert_elf_to_kex_bytes(image_bytes, DEFAULT_STACK_PAGES_USER)?;
    if let Err(err) = fs.write_all(cas_path.as_str(), generated.as_slice()) {
        // CAS is an optimization. If write-back fails, continue with freshly
        // generated KEX instead of failing app launch.
        serial_println!(
            "[ORCH][KEXIMP] seq={} write_err backend={} key={} err={:?} fallback=generated",
            seq,
            backend.label(),
            key_hex.as_str(),
            err
        );
    }
    serial_println!(
        "[ORCH][KEXIMP] seq={} miss backend={} key={} bytes={}",
        seq,
        backend.label(),
        key_hex.as_str(),
        generated.len()
    );
    Ok(generated)
}

#[cfg(test)]
mod tests {
    use super::*;
    use abi::capability::CapabilityDomain;
    use abi::spawn::{
        CapSpecV1, IntegrityPolicy, KEX_SEG_KIND_CODE, KEX_SEG_PERM_R, KEX_SEG_PERM_X,
        KEX_SIG_LEN_ML_DSA_87, KexArch, KexHashDescV1, KexHeaderV1, KexSegmentDesc,
    };
    use kagiroi_pqc::{Signer, SigningKey};
    use sha2::{Digest, Sha256};
    use std::cell::Cell;
    use std::vec::Vec;

    const DEV_KEX_SIGNING_SEED: [u8; 32] = [
        100, 244, 130, 164, 99, 232, 22, 32, 215, 167, 80, 144, 160, 132, 73, 22, 15, 153, 43, 35,
        218, 208, 228, 149, 24, 183, 23, 47, 93, 131, 215, 75,
    ];

    #[test]
    fn display_bootstrap_namespace_policy_is_fixed_through_hint_validation() {
        let (mut plan, lease) = build_namespace_plan(SpawnFlavor::Display).unwrap();
        assert!(lease.is_none());
        let expected = plan.namespace_config();
        assert_eq!(
            expected.pid,
            spawn_policy::display_bootstrap_pid_namespace_v1()
        );
        assert_ne!(expected.pid, NamespaceId::root());
        assert_eq!(expected.fs, NamespaceId::root());
        assert_eq!(expected.net, NamespaceId::root());
        let targets = spawn_policy::namespace_hint_targets_for_service(SandboxServiceKind::DISPLAY);
        assert!(!targets.fs && !targets.net && !targets.pid);
        for hint in [NamespaceId::root(), NamespaceId::unbound()] {
            assert!(
                apply_namespace_hint_policy(1, SandboxServiceKind::DISPLAY, hint, &mut plan)
                    .is_ok()
            );
            assert_eq!(plan.namespace_config(), expected);
        }
        for hint in [2, 5, 100] {
            assert!(
                apply_namespace_hint_policy(
                    1,
                    SandboxServiceKind::DISPLAY,
                    NamespaceId::new(hint),
                    &mut plan
                )
                .is_err()
            );
            assert_eq!(plan.namespace_config(), expected);
        }
    }

    #[test]
    fn reserved_service_plan_separates_target_policy_from_namespace_membership() {
        let (display_plan, display_lease) =
            build_namespace_plan(SpawnFlavor::Display).expect("display namespace plan");
        assert!(display_lease.is_none());
        let display = display_plan.namespace_config();
        assert_eq!(
            display.pid,
            spawn_policy::display_bootstrap_pid_namespace_v1()
        );
        assert_eq!(display.reserved0, 0);
        assert_eq!(
            display_plan.bootstrap_reserved_target_pid(),
            Some(spawn_policy::DISPLAYOS_PID)
        );

        let (user_plan, user_lease) =
            build_namespace_plan(SpawnFlavor::UserPosix).expect("leased user namespace plan");
        let user = user_plan.namespace_config();
        assert_eq!(user.reserved0, 0);
        assert_eq!(user_plan.bootstrap_reserved_target_pid(), None);
        assert!(user.has_valid_reserved());
        assert!(matches!(
            user_lease
                .expect("dynamic user plan owns exact lease")
                .abort_precommit(),
            DynamicNamespaceAbortAttemptV1::Aborted
        ));
    }

    #[test]
    fn leased_dynamic_hint_accepts_exact_identity_and_rejects_rebase() {
        let (namespace_plan, lease) =
            build_namespace_plan(SpawnFlavor::UserPosix).expect("leased user namespace plan");
        let lease = lease.expect("dynamic user plan owns exact lease");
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

        let final_plan_digest =
            libos_common::initial_image_registration::initial_image_plan_digest_v1(&plan.plan);
        assert_eq!(
            plan.validate_dynamic_namespace_precommit_exact(final_plan_digest),
            Ok(Some(identity))
        );
        assert_eq!(
            plan.validate_dynamic_namespace_precommit_exact(Digest256::from_bytes([0x55; 32])),
            Err(NamespaceLeaseErrorV1::BindingMismatch)
        );

        apply_namespace_hint_policy_to_spawn_plan(
            41,
            SandboxServiceKind::USER,
            NamespaceId::new(identity.namespace_id),
            &mut plan,
        )
        .expect("exact leased namespace hint is idempotent");
        apply_namespace_hint_policy_to_spawn_plan(
            41,
            SandboxServiceKind::USER,
            NamespaceId::unbound(),
            &mut plan,
        )
        .expect("absent namespace hint preserves the exact dynamic lease");
        let root_failure = apply_namespace_hint_policy_to_spawn_plan(
            41,
            SandboxServiceKind::USER,
            NamespaceId::new(abi::namespace::NAMESPACE_ROOT),
            &mut plan,
        )
        .expect_err("root is an explicit identity, never an absent dynamic hint");
        assert_eq!(root_failure.status, SPAWN_RESP_STATUS_DENIED);
        assert_eq!(root_failure.reason, SPAWN_REASON_POLICY_DENY);

        let mismatched =
            if identity.namespace_id < u32::from(namespace_lease::LAST_DYNAMIC_NAMESPACE_ID_V1) {
                identity.namespace_id + 1
            } else {
                identity.namespace_id - 1
            };
        let failure = apply_namespace_hint_policy_to_spawn_plan(
            42,
            SandboxServiceKind::USER,
            NamespaceId::new(mismatched),
            &mut plan,
        )
        .expect_err("leased namespace cannot be rebased by a hint");
        assert_eq!(failure.status, SPAWN_RESP_STATUS_DENIED);
        assert_eq!(failure.reason, SPAWN_REASON_POLICY_DENY);

        // The SpawnPlan Drop path performs exact precommit abort. Taking the
        // owner here proves the explicit integration accessor has identical
        // ownership semantics without leaving this test's global slot live.
        assert!(matches!(
            plan.take_dynamic_namespace_lease()
                .expect("lease still owned before commit")
                .abort_precommit(),
            DynamicNamespaceAbortAttemptV1::Aborted
        ));
    }

    fn align_up(value: usize, align: usize) -> usize {
        if align == 0 {
            return value;
        }
        (value + align - 1) & !(align - 1)
    }

    fn write_unaligned<T: Copy>(buf: &mut [u8], off: usize, value: T) {
        let ptr = unsafe { buf.as_mut_ptr().add(off) as *mut T };
        unsafe {
            core::ptr::write_unaligned(ptr, value);
        }
    }

    fn build_signed_kex() -> (Vec<u8>, [u8; 32]) {
        let header_len = core::mem::size_of::<KexHeaderV1>();
        let seg_table_off = align_up(header_len, 8);
        let seg_table_len = core::mem::size_of::<KexSegmentDesc>();
        let payload_off = align_up(seg_table_off + seg_table_len, 8);
        let payload_len = 16usize;
        let hash_desc_off = align_up(payload_off + payload_len, 8);
        let digest_off = hash_desc_off + core::mem::size_of::<KexHashDescV1>();
        let sig_off = digest_off + 32;
        let total_len = sig_off + KEX_SIG_LEN_ML_DSA_87 as usize;
        let mut buf = vec![0u8; total_len];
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

        let desc = KexHashDescV1 {
            alg: 1,
            flags: 0,
            digest_off: digest_off as u32,
            digest_len: 32,
        };
        write_unaligned(&mut buf, hash_desc_off, desc);

        let header = KexHeaderV1 {
            magic: abi::spawn::KEX_MAGIC,
            version: abi::spawn::KEX_VERSION_V2,
            arch: KexArch::AARCH64,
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
            sig_off: sig_off as u32,
            sig_len: KEX_SIG_LEN_ML_DSA_87,
        };
        write_unaligned(&mut buf, 0, header);

        let digest = Sha256::digest(&buf[..digest_off]);
        let mut expected = [0u8; 32];
        expected.copy_from_slice(digest.as_slice());
        buf[digest_off..digest_off + 32].copy_from_slice(&expected);

        let signing_key = SigningKey::from_seed((&DEV_KEX_SIGNING_SEED).into());
        let signature = signing_key.sign(&buf[..sig_off]);
        buf[sig_off..sig_off + KEX_SIG_LEN_ML_DSA_87 as usize].copy_from_slice(&signature.encode());
        (buf, expected)
    }

    fn fill_required_plan_to_capacity(plan: &mut NamespaceProvisioningPlan) {
        for idx in 0..NamespaceProvisioningPlan::MAX_GRANTS {
            let cap = Capability {
                res_id: 0xA000 + idx as u32,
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
                res_id: 0xB000 + idx as u32,
                rights: 0x1,
                mac: 0,
            };
            plan.add_capability_optional_for_domain(CapabilityDomain::GENERIC, cap)
                .expect("fill optional capacity");
        }
    }

    fn serial_spec() -> CapSpecV1 {
        CapSpecV1 {
            res_id: ResId::make(0x2, 0x3f8).0,
            rights: ((1 << 2) | (1 << 5) | (1 << 6)) as u32,
            domain: CapabilityDomain::GENERIC,
            flags: 0,
            reserved: 0,
        }
    }

    fn spawn_plan_with_fresh_claim_owners(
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

    #[test]
    fn kex_manifest_authoritative_plan_does_not_auto_inject_serial() {
        let plan = build_spawn_plan_base(
            BudgetSpecV1::default(),
            SandboxServiceKind::USER,
            SpawnFlavor::UserPosix,
        )
        .expect("kex base plan");
        assert_eq!(plan.cap_count, 0);
        assert_eq!(plan.plan.len(), 0);
        assert_eq!(plan.plan.optional_len(), 0);
    }

    #[test]
    fn verify_raw_image_integrity_accepts_signed_kex() {
        let (buf, expected) = build_signed_kex();
        verify_raw_image_integrity(
            IntegrityPolicy::REQUIRE_HASH_AND_SIG,
            buf.as_slice(),
            Some(expected.as_slice()),
        )
        .expect("signed kex accepted");
        let mut damaged = buf;
        *damaged.last_mut().unwrap() ^= 1;
        // Pin the weakest ABI request alongside the two explicit policies.
        let default = IntegrityPolicy::default();
        assert_eq!(default.0, 0);
        for policy in [
            default,
            IntegrityPolicy::REQUIRE_HASH,
            IntegrityPolicy::REQUIRE_HASH_AND_SIG,
        ] {
            assert!(verify_raw_image_integrity(policy, &damaged, Some(&expected)).is_err());
        }
    }

    #[test]
    fn direct_user_images_reject_allow_unsigned_posture() {
        let err = enforce_direct_image_integrity_posture(
            SpawnFlavor::UserPosix,
            ImageKind::ELF,
            IntegrityPolicy::ALLOW_UNSIGNED,
        )
        .expect_err("must reject");
        assert_eq!(err.reason, SPAWN_REASON_BAD_INTEGRITY);
    }

    #[test]
    fn service_images_keep_allow_unsigned_posture() {
        enforce_direct_image_integrity_posture(
            SpawnFlavor::Display,
            ImageKind::KEX,
            IntegrityPolicy::ALLOW_UNSIGNED,
        )
        .expect("service KEX may remain unsigned");
    }

    #[test]
    fn required_fresh_claim_is_revoked_when_plan_add_fails() {
        let mut plan = NamespaceProvisioningPlan::root();
        fill_required_plan_to_capacity(&mut plan);
        let mut fresh_claim_owners = FreshClaimOwnerInventoryV1::new();
        let revoked = Cell::new(0usize);
        let err = apply_cap_policy_caps_with(
            &[serial_spec()],
            &[],
            SandboxServiceKind::USER,
            &mut plan,
            &mut fresh_claim_owners,
            |res, rights| {
                Ok((
                    Capability {
                        res_id: res.0,
                        rights: rights.bits(),
                        mac: 0,
                    },
                    abi::capability::ClaimDispositionV1::NewlyAcquired,
                ))
            },
            |_| {
                revoked.set(revoked.get() + 1);
                Ok(())
            },
        )
        .expect_err("required add failure should deny");
        assert_eq!(err.status, SPAWN_RESP_STATUS_DENIED);
        assert_eq!(err.reason, SPAWN_REASON_POLICY_DENY);
        assert_eq!(revoked.get(), 1);
    }

    #[test]
    fn request_missing_set_right_is_rejected_before_claim() {
        let mut spec = serial_spec();
        spec.rights = Rights::X.bits();
        let mut plan = NamespaceProvisioningPlan::root();
        let mut fresh_claim_owners = FreshClaimOwnerInventoryV1::new();
        let claims = Cell::new(0usize);
        let err = apply_cap_policy_caps_with(
            &[spec],
            &[],
            SandboxServiceKind::USER,
            &mut plan,
            &mut fresh_claim_owners,
            |_res, _rights| {
                claims.set(claims.get() + 1);
                Err(libos_common::Error::PermissionDenied)
            },
            |_cap| Ok(()),
        )
        .expect_err("fresh request without S must fail before syscall claim");
        assert_eq!(err.status, SPAWN_RESP_STATUS_DENIED);
        assert_eq!(claims.get(), 0);
        assert!(plan.capabilities().is_empty());
    }

    #[test]
    fn optional_fresh_claim_add_failure_rolls_back_and_denies() {
        let mut plan = NamespaceProvisioningPlan::root();
        fill_optional_plan_to_capacity(&mut plan);
        let mut fresh_claim_owners = FreshClaimOwnerInventoryV1::new();
        let revoked = Cell::new(0usize);
        let err = apply_cap_policy_caps_with(
            &[],
            &[serial_spec()],
            SandboxServiceKind::USER,
            &mut plan,
            &mut fresh_claim_owners,
            |res, rights| {
                Ok((
                    Capability {
                        res_id: res.0,
                        rights: rights.bits(),
                        mac: 0,
                    },
                    abi::capability::ClaimDispositionV1::NewlyAcquired,
                ))
            },
            |_| {
                revoked.set(revoked.get() + 1);
                Ok(())
            },
        )
        .expect_err("optional fresh add failure must fail closed");
        assert_eq!(err.status, SPAWN_RESP_STATUS_DENIED);
        assert_eq!(revoked.get(), 1);
        assert_eq!(plan.optional_len(), NamespaceProvisioningPlan::MAX_GRANTS);
    }

    #[test]
    fn successful_fresh_claim_rollback_is_one_shot_without_reconstruction() {
        let mut plan = NamespaceProvisioningPlan::root();
        let mut fresh_claim_owners = FreshClaimOwnerInventoryV1::new();
        let revoked = Cell::new(0usize);
        apply_cap_policy_caps_with(
            &[serial_spec()],
            &[],
            SandboxServiceKind::USER,
            &mut plan,
            &mut fresh_claim_owners,
            |res, rights| {
                Ok((
                    Capability {
                        res_id: res.0,
                        rights: rights.bits(),
                        mac: 0x51,
                    },
                    abi::capability::ClaimDispositionV1::NewlyAcquired,
                ))
            },
            |_| {
                revoked.set(revoked.get() + 1);
                Ok(())
            },
        )
        .expect("fresh public claim attaches with rollback custody");

        let mut plan = spawn_plan_with_fresh_claim_owners(plan, fresh_claim_owners);
        assert_eq!(plan.plan.len(), 1);
        assert_eq!(
            plan.plan.capabilities()[0].rollback_posture,
            CapabilityRollbackPosture::RevokeOnRollback
        );
        assert_eq!(
            rollback_plan_claims_with(&mut plan, |_| {
                revoked.set(revoked.get() + 1);
                Ok(())
            })
            .expect("fresh rollback revoke"),
            FreshClaimCustodyTransitionV1::Consumed
        );
        assert_eq!(revoked.get(), 1);
        assert_eq!(
            rollback_plan_claims_with(&mut plan, |_| {
                revoked.set(revoked.get() + 1);
                Ok(())
            })
            .expect("second rollback is terminal no-op"),
            FreshClaimCustodyTransitionV1::AlreadyTerminal
        );
        assert_eq!(revoked.get(), 1, "owner must never be reconstructed");
    }

    #[test]
    fn spawn_success_terminalizes_fresh_claim_owner_without_revoke() {
        let capability = Capability {
            res_id: 0xA100_00F0,
            rights: Rights::S.bits(),
            mac: 0xF0,
        };
        let mut owners = FreshClaimOwnerInventoryV1::new();
        owners
            .try_retain(FreshClaimRollbackOwnerV1::new(capability))
            .expect("retain success-path owner");
        let mut plan =
            spawn_plan_with_fresh_claim_owners(NamespaceProvisioningPlan::root(), owners);
        assert_eq!(
            plan.terminalize_fresh_claim_owners_on_success(),
            FreshClaimCustodyTransitionV1::Consumed
        );
        let revoked = Cell::new(0usize);
        assert_eq!(
            rollback_plan_claims_with(&mut plan, |_| {
                revoked.set(revoked.get() + 1);
                Ok(())
            })
            .expect("success-terminal owner cannot re-enter rollback"),
            FreshClaimCustodyTransitionV1::AlreadyTerminal
        );
        assert_eq!(revoked.get(), 0);
    }

    #[test]
    fn rollback_failure_returns_exact_fresh_custody() {
        let capability = Capability {
            res_id: 0xA100_00F1,
            rights: 0x21,
            mac: 0x1122_3344,
        };
        let mut owners = FreshClaimOwnerInventoryV1::new();
        owners
            .try_retain(FreshClaimRollbackOwnerV1::new(capability))
            .expect("retain exact rollback owner");
        let mut plan =
            spawn_plan_with_fresh_claim_owners(NamespaceProvisioningPlan::root(), owners);

        let failure = rollback_plan_claims_with(&mut plan, |_| Err(libos_common::Error::IOError))
            .expect_err("failed revoke must remain observable");
        assert_eq!(failure.claims.len(), 1);
        assert!(failure.claims.contains(&capability));
    }

    /*
     * FreshClaimLedger rollback behavior below intentionally operates before
     * custody is transferred into SpawnPlan.
     */
    #[test]
    fn fresh_claim_ledger_rolls_back_first_claim_when_second_claim_fails() {
        let retained = Capability {
            res_id: 0xA100_00F2,
            rights: Rights::S.bits(),
            mac: 0xF2,
        };
        let fresh = Capability {
            res_id: 0xA100_00F3,
            rights: Rights::S.bits(),
            mac: 0xF3,
        };
        let mut plan = NamespaceProvisioningPlan::root();
        plan.add_capability_for_domain(CapabilityDomain::GENERIC, retained)
            .unwrap();
        let mut revoked = Vec::new();
        let mut revoke = |capability: &Capability| {
            revoked.push(*capability);
            Ok(())
        };
        {
            let mut ledger = FreshClaimLedgerV1::new(&mut plan, &mut revoke).unwrap();
            let mut first = |_res: ResId, _rights: Rights| {
                Ok((fresh, abi::capability::ClaimDispositionV1::NewlyAcquired))
            };
            assert_eq!(
                ledger.claim_and_attach(
                    CapabilityDomain::GENERIC,
                    ResId::new(fresh.res_id),
                    Rights::S,
                    false,
                    &mut first,
                ),
                ClaimAttachResult::Added
            );
            let mut second =
                |_res: ResId, _rights: Rights| Err(libos_common::Error::PermissionDenied);
            assert_eq!(
                ledger.claim_and_attach(
                    CapabilityDomain::GENERIC,
                    ResId::new(0xA100_00F4),
                    Rights::S,
                    false,
                    &mut second,
                ),
                ClaimAttachResult::ClaimFailed
            );
        }
        assert_eq!(revoked, vec![fresh]);
        assert_eq!(plan.capabilities().len(), 1);
        assert_eq!(plan.capabilities()[0].capability, retained);
    }

    #[test]
    fn fresh_claim_ledger_reverses_exact_claims_on_second_add_mismatch() {
        let first = Capability {
            res_id: 0xA100_00F5,
            rights: Rights::S.bits(),
            mac: 0xF5,
        };
        let second = Capability { mac: 0xF6, ..first };
        let mut plan = NamespaceProvisioningPlan::root();
        let mut revoked = Vec::new();
        let mut revoke = |capability: &Capability| {
            revoked.push(*capability);
            Ok(())
        };
        {
            let mut ledger = FreshClaimLedgerV1::new(&mut plan, &mut revoke).unwrap();
            for (capability, expected) in [
                (first, ClaimAttachResult::Added),
                (second, ClaimAttachResult::AddFailed),
            ] {
                let mut claim = move |_res: ResId, _rights: Rights| {
                    Ok((
                        capability,
                        abi::capability::ClaimDispositionV1::NewlyAcquired,
                    ))
                };
                assert_eq!(
                    ledger.claim_and_attach(
                        CapabilityDomain::GENERIC,
                        ResId::new(capability.res_id),
                        Rights::S,
                        false,
                        &mut claim,
                    ),
                    expected
                );
            }
        }
        assert_eq!(revoked, vec![second, first]);
        assert!(plan.capabilities().is_empty());
    }

    #[test]
    fn fresh_claim_ledger_restores_shared_plan_entry_without_revoking_it() {
        let shared = Capability {
            res_id: 0xA100_00F7,
            rights: Rights::R.bits(),
            mac: 0xF7,
        };
        let mut plan = NamespaceProvisioningPlan::root();
        let mut revoked = Vec::new();
        let mut revoke = |capability: &Capability| {
            revoked.push(*capability);
            Ok(())
        };
        {
            let mut ledger = FreshClaimLedgerV1::new(&mut plan, &mut revoke).unwrap();
            let mut claim = |_res: ResId, _rights: Rights| {
                Ok((
                    shared,
                    abi::capability::ClaimDispositionV1::AlreadyOwnedByCaller,
                ))
            };
            assert_eq!(
                ledger.claim_and_attach(
                    CapabilityDomain::GENERIC,
                    ResId::new(shared.res_id),
                    Rights::R,
                    false,
                    &mut claim,
                ),
                ClaimAttachResult::Added
            );
        }
        assert!(revoked.is_empty());
        assert!(plan.capabilities().is_empty());
    }

    #[test]
    fn fresh_claim_ledger_rollback_failure_quarantines_exact_capability() {
        let fresh = Capability {
            res_id: 0xA100_00F8,
            rights: Rights::S.bits(),
            mac: 0xF8,
        };
        let poison = AtomicBool::new(false);
        let quarantine = Mutex::new(FreshClaimOwnerInventoryV1::new());
        let mut revoke = |_capability: &Capability| Err(libos_common::Error::IOError);
        revoke_or_retain_fresh_claim_with_v1(
            FreshClaimRollbackOwnerV1::new(fresh),
            &mut revoke,
            &poison,
            &quarantine,
        );
        assert!(poison.load(Ordering::Acquire));
        assert!(quarantine.lock().contains(&fresh));
    }

    #[test]
    fn fresh_claim_quarantine_is_fixed_capacity_and_duplicate_exact() {
        assert!(
            core::mem::size_of::<FreshClaimOwnerInventoryV1>() < 128,
            "rollback capacity must not become a maximum-size stack allocation"
        );
        let first = Capability {
            res_id: 0xA100_0A01,
            rights: Rights::S.bits(),
            mac: 0xA01,
        };
        let mut quarantine = FreshClaimOwnerInventoryV1::new();
        assert_eq!(
            quarantine
                .try_retain(FreshClaimRollbackOwnerV1::new(first))
                .unwrap(),
            FreshClaimRetainOutcomeV1::Inserted
        );
        assert_eq!(
            quarantine
                .try_retain(FreshClaimRollbackOwnerV1::new(first))
                .unwrap(),
            FreshClaimRetainOutcomeV1::DuplicateExact
        );
        assert_eq!(quarantine.len(), 1);
        assert!(quarantine.contains(&first));

        // All but the last slot are filled directly: looking for a duplicate
        // before every one of them took most of this crate's test time.
        let owner = |index: usize| {
            FreshClaimRollbackOwnerV1::new(Capability {
                res_id: 0xA200_0000 | index as u32,
                rights: Rights::S.bits(),
                mac: index as u64,
            })
        };
        let last = ROLLBACK_CLAIM_CUSTODY_CAPACITY_V1 - 1;
        quarantine.slots.extend((1..last).map(owner));
        assert_eq!(
            quarantine.try_retain(owner(last)).unwrap(),
            FreshClaimRetainOutcomeV1::Inserted
        );
        assert_eq!(quarantine.len(), ROLLBACK_CLAIM_CUSTODY_CAPACITY_V1);
        let overflow = Capability {
            res_id: 0xA2FF_FFFE,
            rights: Rights::S.bits(),
            mac: 0xFFFF,
        };
        let retained = quarantine
            .try_retain(FreshClaimRollbackOwnerV1::new(overflow))
            .expect_err("full fixed quarantine must return exact owner");
        assert_eq!(*retained.capability(), overflow);
    }

    #[test]
    fn failed_claim_retention_poisons_admission_before_fixed_insertion() {
        let poison = AtomicBool::new(false);
        let quarantine = Mutex::new(FreshClaimOwnerInventoryV1::new());
        let capability = Capability {
            res_id: 0xA100_0A02,
            rights: Rights::S.bits(),
            mac: 0xA02,
        };
        assert_eq!(
            retain_failed_claim_custody_in_v1(
                &poison,
                &quarantine,
                FreshClaimRollbackOwnerV1::new(capability),
            )
            .unwrap(),
            FreshClaimRetainOutcomeV1::Inserted
        );
        assert!(poison.load(Ordering::Acquire));
        assert!(quarantine.lock().contains(&capability));
    }

    #[test]
    fn build_spawn_plan_base_does_not_auto_inject_serial_for_kex_path() {
        let plan = build_spawn_plan_base(
            BudgetSpecV1::default(),
            SandboxServiceKind::USER,
            SpawnFlavor::UserPosix,
        )
        .expect("base spawn plan");
        let serial_res = ResId::make(0x2, 0x3f8).0;
        assert!(
            !plan
                .plan
                .capabilities()
                .iter()
                .any(|grant| read_cap_res_id(&grant.capability) == serial_res)
        );
        assert!(
            !plan
                .plan
                .optional_capabilities()
                .iter()
                .any(|grant| read_cap_res_id(&grant.capability) == serial_res)
        );
    }
}
