//! NamespaceProvisioningPlan は、IOOS の原子的 initial-image registration に
//! 付随させる namespace ID と初期 capability セットをまとめて管理するための
//! ユーティリティ。
//!
//! Capability grants grow fallibly within a fixed libOS policy bound. Actual
//! Spawn-ring page sets must fit without reserving maximum-sized stack arrays.

extern crate alloc;

use crate::cap::Capability;
use abi::capability::CapabilityDomain;
use abi::namespace::{NamespaceConfig, NamespaceId};
use alloc::vec::Vec;
use heapless::{String as HString, Vec as HVec};

// The actual two Spawn rings require 8,194 page grants before Display DMA
// and control resources. This policy ceiling does not allocate or authorize
// resources: exact grant consumers still enforce residency and ownership.
// A 3840x2160 framebuffer adds 8,100 pages to those, 17,370 grants in all.
const MAX_PLAN_GRANTS: usize = 32 * 1024;
const MAX_FS_RULES: usize = 16;
const MAX_FS_PATH_LEN: usize = 96;

/// Capability plan insertion failures.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum AddCapabilityError {
    /// Dedicated typed grant cannot enter a generic transfer contract.
    InvalidContract,
    /// 件数上限を超えた、または保持領域を確保できない。
    CapacityExceeded,
    /// The exact resource/domain/capability tuple is already present.
    DuplicateExact,
    /// The resource/domain tuple exists with different authority bytes.
    DuplicateMismatch,
}

pub type PlanResult<T> = core::result::Result<T, AddCapabilityError>;

/// `NamespaceProvisioningPlan::allow_fs_path` が失敗した際に返すエラー。
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum FsAclRuleError {
    /// 追加できる FS ACL ルール数を超過した。
    CapacityExceeded,
    /// ルール文字列が固定長バッファに収まらない。
    PathTooLong,
}

pub type FsAclResult<T> = core::result::Result<T, FsAclRuleError>;

/// Invalid libOS policy selection for a reserved initial-image target.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum BootstrapReservedTargetError {
    InvalidReservedPid,
}

/// Namespace ID と初期 capability セットをまとめたプラン構造体。
#[derive(Clone, Copy, Debug)]
pub struct CapabilityGrant {
    pub capability: Capability,
    pub domain: CapabilityDomain,
    pub rollback_posture: CapabilityRollbackPosture,
    /// Source remains resident/full; this explicit target preview is data only.
    pub readonly_target: Option<abi::initial_image_readonly::Preview>,
}

/// Policy operands for the dedicated Kernel holder operation. Target Root is
/// supplied only after actual creation; it is never inferred from a scalar PID.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IommuBindingGrantV2 {
    pub controller_root: Capability,
    pub binding: Capability,
    pub endpoint: u32,
    pub hardware_domain: u32,
    pub binding_generation: u64,
    pub purpose: u32,
}
impl IommuBindingGrantV2 {
    /// Copy descriptive identity from a canonical binding reply. This does not
    /// authenticate a supplied reply or mint holder/activation authority.
    pub fn from_binding_reply(
        controller_root: Capability,
        reply: &abi::iommu_control::Reply,
        purpose: u32,
    ) -> Option<Self> {
        if !reply.canonical() || reply.kind != abi::iommu_control::KIND_BINDING {
            return None;
        }
        let value = Self {
            controller_root,
            binding: reply.capability,
            endpoint: reply.endpoint,
            hardware_domain: reply.hardware_domain,
            binding_generation: reply.binding_generation,
            purpose,
        };
        value.canonical().then_some(value)
    }

    pub fn canonical(&self) -> bool {
        abi::iommu_control::dma_binding_selector_v2_canonical(self.controller_root)
            && abi::iommu_control::dma_binding_selector_v2_canonical(self.binding)
            && self.controller_root != self.binding
            && self.hardware_domain != 0
            && self.binding_generation != 0
            && matches!(
                self.purpose,
                abi::iommu_bootinfo::PURPOSE_INPUT
                    | abi::iommu_bootinfo::PURPOSE_DISPLAY
                    | abi::iommu_bootinfo::PURPOSE_STORAGE
                    | abi::iommu_bootinfo::PURPOSE_NETWORK
            )
    }
}

/// Whether OrchestratorOS owns the authority lifetime represented by a plan
/// entry. This is policy metadata: IOOS grants both variants to the child, but
/// pre-commit rollback may revoke only per-spawn claims.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum CapabilityRollbackPosture {
    RetainShared = 0,
    RevokeOnRollback = 1,
}

impl CapabilityGrant {
    const fn new(
        capability: Capability,
        domain: CapabilityDomain,
        rollback_posture: CapabilityRollbackPosture,
    ) -> Self {
        Self {
            capability,
            domain,
            rollback_posture,
            readonly_target: None,
        }
    }
}

pub struct NamespaceProvisioningPlan {
    config: NamespaceConfig,
    bootstrap_reserved_target_pid: Option<u32>,
    grants: Vec<CapabilityGrant>,
    optional_grants: Vec<CapabilityGrant>,
    iommu_bindings: Vec<IommuBindingGrantV2>,
    input_lifecycle: Option<abi::input_lifecycle::InputLifecycleGrantV1>,
    fs_allow_all: bool,
    fs_rules: HVec<HString<MAX_FS_PATH_LEN>, MAX_FS_RULES>,
    libos_domain: Option<u16>,
}

/// Request-local rollback anchor for capability attachment. It deliberately
/// excludes namespace/ACL policy: claim ledgers are allowed to restore only
/// the capability suffix they appended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CapabilityPlanCheckpointV1 {
    grant_len: usize,
    optional_len: usize,
    iommu_binding_len: usize,
    input_lifecycle: Option<abi::input_lifecycle::InputLifecycleGrantV1>,
}

impl NamespaceProvisioningPlan {
    pub fn declare_readonly_target(
        &mut self,
        source: Capability,
        preview: abi::initial_image_readonly::Preview,
    ) -> PlanResult<()> {
        if !abi::initial_image_readonly::Request::preview(source).canonical()
            || !preview.canonical_for(source)
        {
            return Err(AddCapabilityError::InvalidContract);
        }
        let grant = self
            .grants
            .iter_mut()
            .find(|g| g.capability == source && g.domain == CapabilityDomain::GENERIC)
            .ok_or(AddCapabilityError::InvalidContract)?;
        if grant.readonly_target.is_some() {
            return Err(AddCapabilityError::DuplicateMismatch);
        }
        grant.readonly_target = Some(preview);
        Ok(())
    }
    /// プランで保持できる最大 capability 件数。
    pub const MAX_GRANTS: usize = MAX_PLAN_GRANTS;
    /// 記録できる FS ACL ルール数の上限。
    pub const MAX_FS_RULES: usize = MAX_FS_RULES;
    /// 個々の FS パスルールの最大長。
    pub const MAX_FS_PATH_LEN: usize = MAX_FS_PATH_LEN;

    /// 既定 (root namespace / grant なし) のプランを生成。
    pub const fn root() -> Self {
        Self::new(NamespaceConfig::root())
    }

    /// 任意の namespace ID を指定してプランを生成。
    pub const fn with_namespace_ids(fs: NamespaceId, net: NamespaceId, pid: NamespaceId) -> Self {
        Self::new(NamespaceConfig::new(fs, net, pid))
    }

    /// 現在の namespace 構成を取得。
    pub const fn namespace_config(&self) -> NamespaceConfig {
        self.config
    }

    pub const fn capability_checkpoint(&self) -> CapabilityPlanCheckpointV1 {
        CapabilityPlanCheckpointV1 {
            grant_len: self.grants.len(),
            optional_len: self.optional_grants.len(),
            iommu_binding_len: self.iommu_bindings.len(),
            input_lifecycle: self.input_lifecycle,
        }
    }

    /// Restore a capability-only suffix after request-local claim rollback.
    /// A checkpoint from another plan or from a future state is rejected
    /// without mutation.
    pub fn restore_capability_checkpoint(
        &mut self,
        checkpoint: CapabilityPlanCheckpointV1,
    ) -> PlanResult<()> {
        if checkpoint.grant_len > self.grants.len()
            || checkpoint.optional_len > self.optional_grants.len()
            || checkpoint.iommu_binding_len > self.iommu_bindings.len()
        {
            return Err(AddCapabilityError::DuplicateMismatch);
        }
        self.grants.truncate(checkpoint.grant_len);
        self.optional_grants.truncate(checkpoint.optional_len);
        self.iommu_bindings.truncate(checkpoint.iommu_binding_len);
        self.input_lifecycle = checkpoint.input_lifecycle;
        Ok(())
    }

    /// Exact reserved initial-image target selected by libOS policy.
    ///
    /// This value is deliberately not encoded into `NamespaceConfig`: target
    /// inventory selection and persistent namespace membership are different
    /// contracts.
    pub const fn bootstrap_reserved_target_pid(&self) -> Option<u32> {
        self.bootstrap_reserved_target_pid
    }

    /// Namespace ID を上書きする。
    pub fn set_namespace_ids(&mut self, fs: NamespaceId, net: NamespaceId, pid: NamespaceId) {
        self.config.fs = fs;
        self.config.net = net;
        self.config.pid = pid;
    }

    /// Assign a LibOS domain identifier (0-0x7FFF). When指定, `add_capability`
    /// will default to attaching capabilities to `CapabilityDomain::libos(id)`.
    pub fn assign_libos_domain(&mut self, libos_id: u16) {
        self.libos_domain = Some(libos_id & 0x7FFF);
    }

    /// Clear the LibOS domain override and fall back to namespace-scoped domains.
    pub fn clear_libos_domain(&mut self) {
        self.libos_domain = None;
    }

    pub fn libos_domain(&self) -> Option<u16> {
        self.libos_domain
    }

    /// Select a reserved initial-image target without changing namespace
    /// membership. Service identity policy remains entirely in the libOS.
    pub fn select_bootstrap_reserved_target(
        &mut self,
        pid: u32,
    ) -> Result<(), BootstrapReservedTargetError> {
        if !abi::proc::exact_pid_identity_is_valid_v1(pid)
            || abi::proc::pid_slot_v1(pid) >= abi::proc::PID_RESERVED_SERVICE_BOUND_V1
            || abi::proc::pid_generation_v1(pid) != 0
        {
            return Err(BootstrapReservedTargetError::InvalidReservedPid);
        }
        self.bootstrap_reserved_target_pid = Some(pid);
        Ok(())
    }

    /// 現在保持している capability 数を返す。
    pub const fn len(&self) -> usize {
        self.grants.len()
    }

    /// capability を 1 件も保持していないかを返す。
    pub const fn is_empty(&self) -> bool {
        self.grants.is_empty()
    }

    /// optional capability 数を返す。
    pub const fn optional_len(&self) -> usize {
        self.optional_grants.len()
    }

    /// capability を 1 件追加する。容量超過または duplicate は fail-closed。
    pub fn add_capability(&mut self, cap: Capability) -> PlanResult<()> {
        self.add_capability_with_rollback_posture(cap, CapabilityRollbackPosture::RetainShared)
    }

    /// Add one required capability with an explicit rollback posture.
    pub fn add_capability_with_rollback_posture(
        &mut self,
        cap: Capability,
        rollback_posture: CapabilityRollbackPosture,
    ) -> PlanResult<()> {
        let domain = if let Some(id) = self.libos_domain {
            CapabilityDomain::libos(id)
        } else {
            CapabilityDomain::FS
        };
        self.add_capability_for_domain_with_rollback_posture(domain, cap, rollback_posture)
    }

    /// capability と紐付ける namespace ドメインを明示して追加する。
    pub fn add_capability_for_domain(
        &mut self,
        domain: CapabilityDomain,
        cap: Capability,
    ) -> PlanResult<()> {
        self.add_capability_for_domain_with_rollback_posture(
            domain,
            cap,
            CapabilityRollbackPosture::RetainShared,
        )
    }

    /// Add one required capability with an explicit domain and rollback
    /// posture. Duplicate resource/domain tuples are rejected exactly.
    pub fn add_capability_for_domain_with_rollback_posture(
        &mut self,
        domain: CapabilityDomain,
        cap: Capability,
        rollback_posture: CapabilityRollbackPosture,
    ) -> PlanResult<()> {
        if cap.res_id >> 28 == u32::from(abi::capability::IOMMU_RESOURCE_TYPE_V2) {
            return Err(AddCapabilityError::InvalidContract);
        }
        if let Some(error) = self.duplicate_error(domain, cap) {
            return Err(error);
        }
        if self.grants.len() >= MAX_PLAN_GRANTS {
            return Err(AddCapabilityError::CapacityExceeded);
        }
        self.grants
            .try_reserve(1)
            .map_err(|_| AddCapabilityError::CapacityExceeded)?;
        self.grants
            .push(CapabilityGrant::new(cap, domain, rollback_posture));
        Ok(())
    }

    /// Make the supplied exact tokens required. Existing domain and rollback
    /// ownership are retained; only absent tokens use `domain`/RetainShared.
    /// Conflicting or ambiguous existing bindings reject the whole merge.
    /// The sorted temporary index avoids a per-page scan of the growing plan.
    pub fn require_capabilities_for_domain(
        &mut self,
        domain: CapabilityDomain,
        caps: &[Capability],
    ) -> PlanResult<()> {
        if caps
            .iter()
            .any(|cap| cap.res_id >> 28 == u32::from(abi::capability::IOMMU_RESOURCE_TYPE_V2))
        {
            return Err(AddCapabilityError::InvalidContract);
        }
        if caps.is_empty() {
            return Ok(());
        }
        let required_len = self.grants.len();
        let existing_len = required_len + self.optional_grants.len();
        let total = existing_len
            .checked_add(caps.len())
            .ok_or(AddCapabilityError::CapacityExceeded)?;
        if caps.len() > MAX_PLAN_GRANTS {
            return Err(AddCapabilityError::CapacityExceeded);
        }
        let mut index = Vec::new();
        index
            .try_reserve_exact(total)
            .map_err(|_| AddCapabilityError::CapacityExceeded)?;
        let token = |position: usize| {
            if position < required_len {
                self.grants[position].capability
            } else if position < existing_len {
                self.optional_grants[position - required_len].capability
            } else {
                caps[position - existing_len]
            }
        };
        for position in 0..total {
            index.push((token(position).res_id, position));
        }
        index.sort_unstable();
        let mut appended = Vec::new();
        appended
            .try_reserve_exact(caps.len())
            .map_err(|_| AddCapabilityError::CapacityExceeded)?;
        let mut promoted = Vec::new();
        promoted
            .try_reserve_exact(self.optional_grants.len())
            .map_err(|_| AddCapabilityError::CapacityExceeded)?;
        promoted.resize(self.optional_grants.len(), false);
        let mut start = 0;
        while start < index.len() {
            let mut end = start + 1;
            while end < index.len() && index[end].0 == index[start].0 {
                end += 1;
            }
            let group = &index[start..end];
            if let Some((_, first_input)) = group.iter().find(|(_, pos)| *pos >= existing_len) {
                let expected = token(*first_input);
                if group.iter().any(|(_, pos)| token(*pos) != expected) {
                    return Err(AddCapabilityError::DuplicateMismatch);
                }
                let existing_count = group.iter().filter(|(_, pos)| *pos < existing_len).count();
                if existing_count > 1 {
                    return Err(AddCapabilityError::DuplicateMismatch);
                }
                match group.iter().find(|(_, pos)| *pos < existing_len) {
                    Some((_, pos)) if *pos < required_len => {}
                    Some((_, pos)) => {
                        let optional_index = *pos - required_len;
                        promoted[optional_index] = true;
                        appended.push((*first_input - existing_len, Some(optional_index)));
                    }
                    None => appended.push((*first_input - existing_len, None)),
                }
            }
            start = end;
        }
        let final_len = required_len + appended.len();
        if final_len > MAX_PLAN_GRANTS {
            return Err(AddCapabilityError::CapacityExceeded);
        }
        appended.sort_unstable_by_key(|(input, _)| *input);
        let mut required = Vec::new();
        required
            .try_reserve_exact(final_len)
            .map_err(|_| AddCapabilityError::CapacityExceeded)?;
        let mut optional = Vec::new();
        optional
            .try_reserve_exact(self.optional_grants.len())
            .map_err(|_| AddCapabilityError::CapacityExceeded)?;
        required.extend_from_slice(&self.grants);
        for (input, prior_optional) in appended {
            required.push(match prior_optional {
                Some(position) => self.optional_grants[position],
                None => CapabilityGrant::new(
                    caps[input],
                    domain,
                    CapabilityRollbackPosture::RetainShared,
                ),
            });
        }
        for (position, grant) in self.optional_grants.iter().enumerate() {
            if !promoted[position] {
                optional.push(*grant);
            }
        }
        self.grants = required;
        self.optional_grants = optional;
        Ok(())
    }

    /// optional capability を 1 件追加する。容量超過または duplicate は fail-closed。
    pub fn add_capability_optional(&mut self, cap: Capability) -> PlanResult<()> {
        self.add_capability_optional_with_rollback_posture(
            cap,
            CapabilityRollbackPosture::RetainShared,
        )
    }

    /// Add one optional capability with an explicit rollback posture.
    pub fn add_capability_optional_with_rollback_posture(
        &mut self,
        cap: Capability,
        rollback_posture: CapabilityRollbackPosture,
    ) -> PlanResult<()> {
        let domain = if let Some(id) = self.libos_domain {
            CapabilityDomain::libos(id)
        } else {
            CapabilityDomain::FS
        };
        self.add_capability_optional_for_domain_with_rollback_posture(domain, cap, rollback_posture)
    }

    /// optional capability と紐付ける namespace ドメインを明示して追加する。
    pub fn add_capability_optional_for_domain(
        &mut self,
        domain: CapabilityDomain,
        cap: Capability,
    ) -> PlanResult<()> {
        self.add_capability_optional_for_domain_with_rollback_posture(
            domain,
            cap,
            CapabilityRollbackPosture::RetainShared,
        )
    }

    /// Add one optional capability with an explicit domain and rollback
    /// posture. Required and optional grants share one duplicate namespace.
    pub fn add_capability_optional_for_domain_with_rollback_posture(
        &mut self,
        domain: CapabilityDomain,
        cap: Capability,
        rollback_posture: CapabilityRollbackPosture,
    ) -> PlanResult<()> {
        if cap.res_id >> 28 == u32::from(abi::capability::IOMMU_RESOURCE_TYPE_V2) {
            return Err(AddCapabilityError::InvalidContract);
        }
        if let Some(error) = self.duplicate_error(domain, cap) {
            return Err(error);
        }
        if self.optional_grants.len() >= MAX_PLAN_GRANTS {
            return Err(AddCapabilityError::CapacityExceeded);
        }
        self.optional_grants
            .try_reserve(1)
            .map_err(|_| AddCapabilityError::CapacityExceeded)?;
        self.optional_grants
            .push(CapabilityGrant::new(cap, domain, rollback_posture));
        Ok(())
    }

    fn duplicate_error(
        &self,
        domain: CapabilityDomain,
        cap: Capability,
    ) -> Option<AddCapabilityError> {
        self.capabilities()
            .iter()
            .chain(self.optional_capabilities().iter())
            .find(|grant| grant.domain == domain && grant.capability.res_id == cap.res_id)
            .map(|grant| {
                if grant.capability == cap {
                    AddCapabilityError::DuplicateExact
                } else {
                    AddCapabilityError::DuplicateMismatch
                }
            })
    }

    pub fn allow_fs_all(&mut self) {
        self.fs_allow_all = true;
        self.fs_rules.clear();
    }

    pub fn allow_fs_path(&mut self, path: &str) -> FsAclResult<()> {
        if self.fs_allow_all {
            self.fs_allow_all = false;
        }
        if self.fs_rules.is_full() {
            return Err(FsAclRuleError::CapacityExceeded);
        }
        let mut entry = HString::<MAX_FS_PATH_LEN>::new();
        for ch in path.chars() {
            if entry.push(ch).is_err() {
                return Err(FsAclRuleError::PathTooLong);
            }
        }
        self.fs_rules
            .push(entry)
            .map_err(|_| FsAclRuleError::CapacityExceeded)
    }

    /// 追加済み capability をスライスで取得。
    pub fn capabilities(&self) -> &[CapabilityGrant] {
        &self.grants
    }

    pub fn iommu_bindings(&self) -> &[IommuBindingGrantV2] {
        &self.iommu_bindings
    }

    pub fn input_lifecycle(&self) -> Option<abi::input_lifecycle::InputLifecycleGrantV1> {
        self.input_lifecycle
    }

    pub fn input_binding_digest(&self) -> Option<abi::proof::Digest256> {
        let entries =
            self.iommu_bindings
                .iter()
                .map(|g| abi::iommu_bootinfo::BindingGrantEntryV2 {
                    binding: g.binding,
                    endpoint: g.endpoint,
                    hardware_domain: g.hardware_domain,
                    binding_generation: g.binding_generation,
                    purpose: g.purpose,
                    reserved0: 0,
                });
        abi::input_lifecycle::binding_set_digest(entries)
    }

    pub fn add_input_lifecycle(
        &mut self,
        record: abi::input_lifecycle::InputLifecycleGrantV1,
    ) -> PlanResult<()> {
        let pid = self
            .bootstrap_reserved_target_pid
            .ok_or(AddCapabilityError::InvalidContract)?;
        let digest = self
            .input_binding_digest()
            .ok_or(AddCapabilityError::InvalidContract)?;
        if !record.matches_target(pid, self.config.pid.raw(), digest) {
            return Err(AddCapabilityError::InvalidContract);
        }
        if let Some(old) = self.input_lifecycle {
            return Err(if old == record {
                AddCapabilityError::DuplicateExact
            } else {
                AddCapabilityError::DuplicateMismatch
            });
        }
        self.input_lifecycle = Some(record);
        Ok(())
    }

    /// Bind proposal data to the selected target and full immutable plan.
    /// Kernel publication remains an explicit, separately owned effect.
    pub fn iommu_binding_projection_matches(
        &self,
        view: &abi::iommu_bootinfo::BindingGrantsViewV2<'_>,
        grantor_pid: u32,
    ) -> bool {
        self.bootstrap_reserved_target_pid == Some(view.header.target_pid)
            && view.header.target_namespace == self.config.pid.raw()
            && view.header.grantor_pid == grantor_pid
            && view.header.entry_count as usize == self.iommu_bindings.len()
            && view.iter().zip(&self.iommu_bindings).all(|(entry, grant)| {
                entry.binding == grant.binding
                    && entry.purpose == grant.purpose
                    && entry.endpoint == grant.endpoint
                    && entry.hardware_domain == grant.hardware_domain
                    && entry.binding_generation == grant.binding_generation
            })
    }

    pub fn add_iommu_binding(&mut self, grant: IommuBindingGrantV2) -> PlanResult<()> {
        if self.input_lifecycle.is_some() {
            return Err(AddCapabilityError::InvalidContract);
        }
        if !grant.canonical() {
            return Err(AddCapabilityError::InvalidContract);
        }
        if let Some(existing) = self
            .iommu_bindings
            .iter()
            .find(|old| old.binding.res_id == grant.binding.res_id)
        {
            return Err(if *existing == grant {
                AddCapabilityError::DuplicateExact
            } else {
                AddCapabilityError::DuplicateMismatch
            });
        }
        if self
            .iommu_bindings
            .iter()
            .any(|old| old.endpoint == grant.endpoint)
        {
            return Err(AddCapabilityError::DuplicateMismatch);
        }
        if self.iommu_bindings.len() >= abi::iommu_bootinfo::MAX_BINDINGS {
            return Err(AddCapabilityError::CapacityExceeded);
        }
        self.iommu_bindings
            .try_reserve(1)
            .map_err(|_| AddCapabilityError::CapacityExceeded)?;
        self.iommu_bindings.push(grant);
        Ok(())
    }

    /// optional capability をスライスで取得。
    pub fn optional_capabilities(&self) -> &[CapabilityGrant] {
        &self.optional_grants
    }

    /// 指定した res_id/domain の capability を保持済みか。
    pub fn has_capability(&self, res_id: u32, domain: CapabilityDomain) -> bool {
        self.capabilities()
            .iter()
            .any(|grant| grant.domain == domain && grant.capability.res_id == res_id)
            || self
                .optional_capabilities()
                .iter()
                .any(|grant| grant.domain == domain && grant.capability.res_id == res_id)
    }

    pub fn fs_acl(&self) -> FsAclDescriptor<'_> {
        FsAclDescriptor {
            allow_all: self.fs_allow_all,
            rules: &self.fs_rules,
        }
    }

    /// ACL ルールをそのまま取得（デバッグ表示などに利用）。
    pub fn fs_rules(&self) -> &[HString<MAX_FS_PATH_LEN>] {
        &self.fs_rules
    }

    /// `allow_fs_all` が設定されているか。
    pub fn fs_allow_all(&self) -> bool {
        self.fs_allow_all
    }

    /// 内部利用: 新しいプランを生成。
    const fn new(config: NamespaceConfig) -> Self {
        Self {
            config,
            bootstrap_reserved_target_pid: None,
            grants: Vec::new(),
            optional_grants: Vec::new(),
            iommu_bindings: Vec::new(),
            input_lifecycle: None,
            fs_allow_all: true,
            fs_rules: HVec::new(),
            libos_domain: None,
        }
    }
}

pub struct FsAclDescriptor<'a> {
    pub allow_all: bool,
    pub rules: &'a [HString<MAX_FS_PATH_LEN>],
}

#[cfg(test)]
mod tests {
    #[test]
    fn readonly_target_keeps_full_source_and_binds_preview_to_exact_plan() {
        let source = Capability {
            res_id: 0x00123456,
            rights: (crate::cap::Rights::R
                | crate::cap::Rights::W
                | crate::cap::Rights::D
                | crate::cap::Rights::S)
                .bits(),
            mac: 41,
        };
        let preview = abi::initial_image_readonly::Preview {
            version: 1,
            size: 32,
            flags: 0,
            capability: Capability {
                res_id: source.res_id,
                rights: crate::cap::Rights::R.bits(),
                mac: 73,
            },
            resource_incarnation: 9,
        };
        let mut plan = NamespaceProvisioningPlan::root();
        assert!(plan.declare_readonly_target(source, preview).is_err());
        plan.add_capability_for_domain(CapabilityDomain::GENERIC, source)
            .unwrap();
        let before = crate::initial_image_registration::initial_image_plan_digest_v1(&plan);
        let mut wrong = preview;
        wrong.capability.rights |= crate::cap::Rights::W.bits();
        assert!(plan.declare_readonly_target(source, wrong).is_err());
        assert_eq!(
            crate::initial_image_registration::initial_image_plan_digest_v1(&plan),
            before
        );
        plan.declare_readonly_target(source, preview).unwrap();
        assert_eq!(plan.capabilities()[0].capability, source);
        assert_eq!(plan.capabilities()[0].readonly_target, Some(preview));
        assert_ne!(
            crate::initial_image_registration::initial_image_plan_digest_v1(&plan),
            before
        );
        assert!(plan.declare_readonly_target(source, preview).is_err());
        let mut changed = NamespaceProvisioningPlan::root();
        changed
            .add_capability_for_domain(CapabilityDomain::GENERIC, source)
            .unwrap();
        let mut newer = preview;
        newer.resource_incarnation += 1;
        changed.declare_readonly_target(source, newer).unwrap();
        assert_ne!(
            crate::initial_image_registration::initial_image_plan_digest_v1(&plan),
            crate::initial_image_registration::initial_image_plan_digest_v1(&changed)
        );
    }

    fn binding_grant() -> IommuBindingGrantV2 {
        IommuBindingGrantV2 {
            controller_root: Capability {
                res_id: 0xf000_0011,
                rights: 3,
                mac: 11,
            },
            binding: Capability {
                res_id: 0xf000_0012,
                rights: 3,
                mac: 12,
            },
            endpoint: 24,
            hardware_domain: 7,
            binding_generation: 11,
            purpose: abi::iommu_bootinfo::PURPOSE_INPUT,
        }
    }

    #[test]
    fn input_lifecycle_is_bound_to_exact_target_bindings_and_plan_digest() {
        let mut plan = NamespaceProvisioningPlan::root();
        plan.select_bootstrap_reserved_target(2).unwrap();
        let first = binding_grant();
        let second = IommuBindingGrantV2 {
            binding: Capability {
                res_id: first.binding.res_id + 1,
                mac: first.binding.mac + 1,
                ..first.binding
            },
            endpoint: first.endpoint + 1,
            hardware_domain: first.hardware_domain + 1,
            ..first
        };
        plan.add_iommu_binding(first).unwrap();
        plan.add_iommu_binding(second).unwrap();
        let digest = plan.input_binding_digest().unwrap();
        let before = crate::initial_image_registration::initial_image_plan_digest_v1(&plan);
        let checkpoint = plan.capability_checkpoint();
        let record = abi::input_lifecycle::InputLifecycleGrantV1 {
            version: 1,
            size: 88,
            grantor_pid: 1,
            target_pid: 2,
            target_namespace: plan.namespace_config().pid.raw(),
            request_signal: Capability {
                res_id: 0xd0000011,
                rights: 2,
                mac: 3,
            },
            completion_read: Capability {
                res_id: 0xd0000012,
                rights: 1,
                mac: 4,
            },
            binding_set_digest: digest,
            ..Default::default()
        };
        assert!(
            plan.add_input_lifecycle(abi::input_lifecycle::InputLifecycleGrantV1 {
                target_pid: 3,
                ..record
            })
            .is_err()
        );
        plan.add_input_lifecycle(record).unwrap();
        assert_ne!(
            crate::initial_image_registration::initial_image_plan_digest_v1(&plan),
            before
        );
        assert!(plan.add_iommu_binding(first).is_err());
        assert!(plan.add_input_lifecycle(record).is_err());
        plan.restore_capability_checkpoint(checkpoint).unwrap();
        assert_eq!(plan.input_lifecycle(), None);
        assert_eq!(
            crate::initial_image_registration::initial_image_plan_digest_v1(&plan),
            before
        );
    }

    #[test]
    fn dedicated_binding_plan_is_digest_bound_and_cannot_enter_generic_grants() {
        let mut plan = NamespaceProvisioningPlan::root();
        let checkpoint = plan.capability_checkpoint();
        let before = crate::initial_image_registration::initial_image_plan_digest_v1(&plan);
        let grant = binding_grant();
        assert_eq!(
            plan.add_capability(grant.binding),
            Err(AddCapabilityError::InvalidContract)
        );
        assert_eq!(
            plan.add_capability_optional(grant.binding),
            Err(AddCapabilityError::InvalidContract)
        );
        assert_eq!(
            plan.require_capabilities_for_domain(CapabilityDomain::GENERIC, &[grant.binding]),
            Err(AddCapabilityError::InvalidContract)
        );
        assert_eq!(
            before,
            crate::initial_image_registration::initial_image_plan_digest_v1(&plan)
        );
        plan.add_iommu_binding(grant).unwrap();
        assert!(plan.capabilities().is_empty() && plan.optional_capabilities().is_empty());
        assert_ne!(
            before,
            crate::initial_image_registration::initial_image_plan_digest_v1(&plan)
        );
        assert_eq!(
            plan.add_iommu_binding(grant),
            Err(AddCapabilityError::DuplicateExact)
        );
        assert_eq!(
            plan.add_iommu_binding(IommuBindingGrantV2 {
                purpose: abi::iommu_bootinfo::PURPOSE_DISPLAY,
                ..grant
            }),
            Err(AddCapabilityError::DuplicateMismatch)
        );
        plan.restore_capability_checkpoint(checkpoint).unwrap();
        assert!(plan.iommu_bindings().is_empty());
        assert_eq!(
            before,
            crate::initial_image_registration::initial_image_plan_digest_v1(&plan)
        );
        for changed in [
            IommuBindingGrantV2 {
                controller_root: grant.binding,
                ..grant
            },
            IommuBindingGrantV2 {
                purpose: 0,
                ..grant
            },
        ] {
            assert_eq!(
                plan.add_iommu_binding(changed),
                Err(AddCapabilityError::InvalidContract)
            );
        }
    }

    #[test]
    fn dedicated_plan_digest_commits_controller_binding_and_purpose() {
        let grant = binding_grant();
        let digest = |g| {
            let mut p = NamespaceProvisioningPlan::root();
            p.add_iommu_binding(g).unwrap();
            crate::initial_image_registration::initial_image_plan_digest_v1(&p)
        };
        let root = Capability {
            mac: 13,
            ..grant.controller_root
        };
        let binding = Capability {
            mac: 14,
            ..grant.binding
        };
        for changed in [
            IommuBindingGrantV2 {
                controller_root: root,
                ..grant
            },
            IommuBindingGrantV2 { binding, ..grant },
            IommuBindingGrantV2 {
                purpose: abi::iommu_bootinfo::PURPOSE_DISPLAY,
                ..grant
            },
            IommuBindingGrantV2 {
                endpoint: 25,
                ..grant
            },
            IommuBindingGrantV2 {
                hardware_domain: 8,
                ..grant
            },
            IommuBindingGrantV2 {
                binding_generation: 12,
                ..grant
            },
        ] {
            assert_ne!(digest(grant), digest(changed));
        }
    }

    #[test]
    fn binding_identity_reply_and_duplicate_endpoint_guards_are_explicit() {
        let grant = binding_grant();
        let mut reply = abi::iommu_control::Reply::empty();
        reply.kind = abi::iommu_control::KIND_BINDING;
        reply.capability = grant.binding;
        reply.endpoint = grant.endpoint;
        reply.hardware_domain = grant.hardware_domain;
        reply.binding_generation = grant.binding_generation;
        assert_eq!(
            IommuBindingGrantV2::from_binding_reply(grant.controller_root, &reply, grant.purpose),
            Some(grant)
        );
        reply.kind = abi::iommu_control::KIND_DOMAIN;
        assert!(
            IommuBindingGrantV2::from_binding_reply(grant.controller_root, &reply, grant.purpose)
                .is_none()
        );
        for changed in [
            IommuBindingGrantV2 {
                hardware_domain: 0,
                ..grant
            },
            IommuBindingGrantV2 {
                binding_generation: 0,
                ..grant
            },
        ] {
            assert!(!changed.canonical());
        }
        let mut plan = NamespaceProvisioningPlan::root();
        plan.add_iommu_binding(grant).unwrap();
        let other = Capability {
            res_id: grant.binding.res_id + 1,
            ..grant.binding
        };
        assert_eq!(
            plan.add_iommu_binding(IommuBindingGrantV2 {
                binding: other,
                ..grant
            }),
            Err(AddCapabilityError::DuplicateMismatch)
        );
        plan.add_iommu_binding(IommuBindingGrantV2 {
            binding: other,
            endpoint: grant.endpoint + 1,
            ..grant
        })
        .unwrap();
    }
    #[test]
    fn required_merge_preserves_bindings_and_promotes_optional_exactly() {
        let cap = |res_id| Capability {
            res_id,
            rights: 0x6b,
            mac: res_id as u64 + 1,
        };
        let mut plan = NamespaceProvisioningPlan::root();
        plan.add_capability_for_domain_with_rollback_posture(
            CapabilityDomain::FS,
            cap(1),
            CapabilityRollbackPosture::RevokeOnRollback,
        )
        .unwrap();
        plan.add_capability_optional_for_domain_with_rollback_posture(
            CapabilityDomain::NET,
            cap(2),
            CapabilityRollbackPosture::RevokeOnRollback,
        )
        .unwrap();
        plan.add_capability_optional_for_domain(CapabilityDomain::FS, cap(4))
            .unwrap();
        plan.require_capabilities_for_domain(
            CapabilityDomain::GENERIC,
            &[cap(3), cap(2), cap(1), cap(3)],
        )
        .unwrap();
        assert_eq!(
            plan.capabilities()
                .iter()
                .map(|g| g.capability.res_id)
                .collect::<Vec<_>>(),
            [1, 3, 2]
        );
        assert_eq!(plan.capabilities()[0].domain, CapabilityDomain::FS);
        assert_eq!(plan.capabilities()[2].domain, CapabilityDomain::NET);
        assert_eq!(
            plan.capabilities()[2].rollback_posture,
            CapabilityRollbackPosture::RevokeOnRollback
        );
        assert_eq!(
            plan.capabilities()[1].rollback_posture,
            CapabilityRollbackPosture::RetainShared
        );
        assert_eq!(plan.optional_capabilities()[0].capability, cap(4));
        let before = crate::initial_image_registration::initial_image_plan_digest_v1(&plan);
        plan.require_capabilities_for_domain(CapabilityDomain::GENERIC, &[cap(1), cap(2), cap(3)])
            .unwrap();
        assert_eq!(
            crate::initial_image_registration::initial_image_plan_digest_v1(&plan),
            before
        );
    }

    #[test]
    fn required_merge_rejects_conflicts_before_changing_any_grant() {
        let one = Capability {
            res_id: 1,
            rights: 0x6b,
            mac: 11,
        };
        let two = Capability {
            res_id: 2,
            rights: 0x6b,
            mac: 12,
        };
        for input in [
            vec![two, Capability { mac: 99, ..one }],
            vec![
                two,
                Capability {
                    rights: 0x6f,
                    ..two
                },
            ],
        ] {
            let mut plan = NamespaceProvisioningPlan::root();
            plan.add_capability_optional_for_domain(CapabilityDomain::FS, one)
                .unwrap();
            let before = crate::initial_image_registration::initial_image_plan_digest_v1(&plan);
            assert_eq!(
                plan.require_capabilities_for_domain(CapabilityDomain::GENERIC, &input),
                Err(AddCapabilityError::DuplicateMismatch)
            );
            assert_eq!(
                crate::initial_image_registration::initial_image_plan_digest_v1(&plan),
                before
            );
        }
        let mut ambiguous = NamespaceProvisioningPlan::root();
        ambiguous
            .add_capability_for_domain(CapabilityDomain::FS, one)
            .unwrap();
        ambiguous
            .add_capability_optional_for_domain(CapabilityDomain::NET, one)
            .unwrap();
        assert_eq!(
            ambiguous.require_capabilities_for_domain(CapabilityDomain::GENERIC, &[one]),
            Err(AddCapabilityError::DuplicateMismatch)
        );
    }

    #[test]
    fn required_merge_retains_all_display_tokens_with_scalar_plan_digest_parity() {
        let caps: Vec<_> = (0..10_136)
            .map(|i| Capability {
                res_id: 0x1200 + i,
                rights: 0x6b,
                mac: u64::from(i) + 1,
            })
            .collect();
        let mut scalar = NamespaceProvisioningPlan::root();
        for cap in &caps {
            scalar
                .add_capability_for_domain(CapabilityDomain::GENERIC, *cap)
                .unwrap();
        }
        let mut merged = NamespaceProvisioningPlan::root();
        merged
            .require_capabilities_for_domain(CapabilityDomain::GENERIC, &caps)
            .unwrap();
        assert_eq!(merged.len(), caps.len());
        assert_eq!(
            crate::initial_image_registration::initial_image_plan_digest_v1(&merged),
            crate::initial_image_registration::initial_image_plan_digest_v1(&scalar)
        );
        assert_eq!(
            merged
                .capabilities()
                .iter()
                .map(|g| g.capability)
                .collect::<Vec<_>>(),
            caps
        );
    }

    #[test]
    fn required_merge_capacity_refusal_keeps_optional_and_required_unchanged() {
        let caps: Vec<_> = (0..NamespaceProvisioningPlan::MAX_GRANTS)
            .map(|i| Capability {
                res_id: i as u32 + 1,
                rights: 0x6b,
                mac: i as u64 + 1,
            })
            .collect();
        let mut plan = NamespaceProvisioningPlan::root();
        plan.require_capabilities_for_domain(CapabilityDomain::GENERIC, &caps)
            .unwrap();
        let before = crate::initial_image_registration::initial_image_plan_digest_v1(&plan);
        assert_eq!(
            plan.require_capabilities_for_domain(
                CapabilityDomain::GENERIC,
                &[Capability {
                    res_id: 0xffff,
                    rights: 0x6b,
                    mac: 5
                }]
            ),
            Err(AddCapabilityError::CapacityExceeded)
        );
        assert_eq!(
            plan.add_capability_for_domain(CapabilityDomain::FS, Capability::default()),
            Err(AddCapabilityError::CapacityExceeded)
        );
        assert_eq!(
            crate::initial_image_registration::initial_image_plan_digest_v1(&plan),
            before
        );
    }
    use super::*;

    #[test]
    fn plan_retains_complete_display_resources_and_restores_only_the_added_suffix() {
        let mut plan = NamespaceProvisioningPlan::root();
        let retained = Capability {
            res_id: 0xa000_0001,
            rights: 3,
            mac: 17,
        };
        plan.add_capability_for_domain(CapabilityDomain::GENERIC, retained)
            .unwrap();
        let checkpoint = plan.capability_checkpoint();
        let before = crate::initial_image_registration::initial_image_plan_digest_v1(&plan);
        let ring_pages = kagiroi_rt::spawn::SPAWN_RING_PAGE_COUNT;
        assert_eq!(ring_pages, 4097);
        // Host-only token fixtures: complete plan/digest coverage, not guest
        // allocation, authenticated resource ownership or live acceptance.
        let resource_count = 2 * ring_pages + 900 + 1024 + 18;
        for index in 0..resource_count {
            plan.add_capability_for_domain(
                CapabilityDomain::GENERIC,
                Capability {
                    res_id: 0x1200 + index as u32,
                    rights: 0x6b,
                    mac: 23 + index as u64,
                },
            )
            .unwrap();
        }
        assert_eq!(plan.len(), resource_count + 1);
        for (index, grant) in plan.capabilities()[1..].iter().enumerate() {
            assert_eq!(
                grant.capability,
                Capability {
                    res_id: 0x1200 + index as u32,
                    rights: 0x6b,
                    mac: 23 + index as u64,
                }
            );
            assert_eq!(
                grant.rollback_posture,
                CapabilityRollbackPosture::RetainShared
            );
        }
        let complete = crate::initial_image_registration::initial_image_plan_digest_v1(&plan);
        plan.grants.last_mut().unwrap().capability.mac ^= 1;
        assert_ne!(
            complete,
            crate::initial_image_registration::initial_image_plan_digest_v1(&plan)
        );
        plan.restore_capability_checkpoint(checkpoint).unwrap();
        assert_eq!(plan.len(), 1);
        assert_eq!(plan.capabilities()[0].capability, retained);
        assert_eq!(
            before,
            crate::initial_image_registration::initial_image_plan_digest_v1(&plan)
        );
        assert!(
            core::mem::size_of::<NamespaceProvisioningPlan>() < 4096,
            "resource capacity must not allocate a maximum-size plan on the stack"
        );
    }

    #[test]
    fn set_namespace_ids_preserves_zero_reserved_word() {
        let mut plan = NamespaceProvisioningPlan::root();
        plan.set_namespace_ids(
            NamespaceId::new(0x1111),
            NamespaceId::new(0x2222),
            NamespaceId::new(0x3333),
        );
        let cfg = plan.namespace_config();
        assert_eq!(cfg.reserved0, 0);
        assert_eq!(cfg.fs.raw(), 0x1111);
        assert_eq!(cfg.net.raw(), 0x2222);
        assert_eq!(cfg.pid.raw(), 0x3333);
    }

    #[test]
    fn bootstrap_reserved_target_is_separate_from_namespace_membership() {
        let mut plan = NamespaceProvisioningPlan::with_namespace_ids(
            NamespaceId::new(0x1111),
            NamespaceId::new(0x2222),
            NamespaceId::new(0x3333),
        );
        plan.select_bootstrap_reserved_target(2).unwrap();
        let cfg = plan.namespace_config();
        assert_eq!(cfg.pid.raw(), 0x3333);
        assert_eq!(cfg.reserved0, 0);
        assert!(cfg.has_valid_reserved());
        assert_eq!(plan.bootstrap_reserved_target_pid(), Some(2));
        assert_eq!(
            plan.select_bootstrap_reserved_target(abi::proc::PID_RESERVED_SERVICE_BOUND_V1 as u32),
            Err(BootstrapReservedTargetError::InvalidReservedPid)
        );
    }

    #[test]
    fn libos_domain_defaults_to_namespace() {
        let mut plan = NamespaceProvisioningPlan::with_namespace_ids(
            NamespaceId::new(0x10),
            NamespaceId::root(),
            NamespaceId::new(0x10),
        );
        plan.assign_libos_domain(0x1234);
        let cap = Capability {
            res_id: 42,
            ..Default::default()
        };
        plan.add_capability(cap).unwrap();
        assert_eq!(plan.libos_domain(), Some(0x1234));
        let grant = plan.capabilities()[0];
        assert!(grant.domain.is_libos());
        assert_eq!(grant.domain.libos_id(), Some(0x1234));
    }

    #[test]
    fn has_capability_checks_required_and_optional_grants() {
        let mut plan = NamespaceProvisioningPlan::root();
        let required = Capability {
            res_id: 0x1111,
            rights: 0x1,
            mac: 0,
        };
        let optional = Capability {
            res_id: 0x2222,
            rights: 0x2,
            mac: 0,
        };
        plan.add_capability_for_domain(CapabilityDomain::GENERIC, required)
            .unwrap();
        plan.add_capability_optional_for_domain(CapabilityDomain::NET, optional)
            .unwrap();

        assert!(plan.has_capability(0x1111, CapabilityDomain::GENERIC));
        assert!(plan.has_capability(0x2222, CapabilityDomain::NET));
        assert!(!plan.has_capability(0x1111, CapabilityDomain::NET));
        assert!(!plan.has_capability(0x3333, CapabilityDomain::GENERIC));
    }

    #[test]
    fn bare_capability_cannot_select_revoke_on_rollback() {
        let mut plan = NamespaceProvisioningPlan::root();
        plan.add_capability_for_domain(
            CapabilityDomain::GENERIC,
            Capability {
                res_id: 1,
                rights: 1,
                mac: 1,
            },
        )
        .unwrap();
        assert!(
            plan.capabilities()
                .iter()
                .all(|grant| { grant.rollback_posture == CapabilityRollbackPosture::RetainShared })
        );
    }

    #[test]
    fn explicit_posture_is_preserved_for_required_and_optional_grants() {
        let mut plan = NamespaceProvisioningPlan::root();
        plan.add_capability_for_domain_with_rollback_posture(
            CapabilityDomain::GENERIC,
            Capability {
                res_id: 0xA100_0001,
                rights: 1,
                mac: 11,
            },
            CapabilityRollbackPosture::RevokeOnRollback,
        )
        .unwrap();
        plan.add_capability_optional_for_domain_with_rollback_posture(
            CapabilityDomain::NET,
            Capability {
                res_id: 0xA100_0002,
                rights: 2,
                mac: 22,
            },
            CapabilityRollbackPosture::RetainShared,
        )
        .unwrap();

        assert_eq!(
            plan.capabilities()[0].rollback_posture,
            CapabilityRollbackPosture::RevokeOnRollback
        );
        assert_eq!(
            plan.optional_capabilities()[0].rollback_posture,
            CapabilityRollbackPosture::RetainShared
        );
    }

    #[test]
    fn capability_checkpoint_restores_only_the_appended_suffix() {
        let mut plan = NamespaceProvisioningPlan::root();
        let retained = Capability {
            res_id: 0xA100_0003,
            rights: 1,
            mac: 3,
        };
        plan.add_capability_for_domain(CapabilityDomain::GENERIC, retained)
            .unwrap();
        let checkpoint = plan.capability_checkpoint();
        plan.add_capability_for_domain_with_rollback_posture(
            CapabilityDomain::GENERIC,
            Capability {
                res_id: 0xA100_0004,
                rights: 0x20,
                mac: 4,
            },
            CapabilityRollbackPosture::RevokeOnRollback,
        )
        .unwrap();
        plan.add_capability_optional_for_domain(
            CapabilityDomain::NET,
            Capability {
                res_id: 0xA100_0005,
                rights: 1,
                mac: 5,
            },
        )
        .unwrap();

        plan.restore_capability_checkpoint(checkpoint).unwrap();
        assert_eq!(plan.capabilities().len(), 1);
        assert_eq!(plan.capabilities()[0].capability, retained);
        assert!(plan.optional_capabilities().is_empty());
    }

    #[test]
    fn duplicate_resource_domain_is_rejected_exactly_across_plan_classes() {
        let mut plan = NamespaceProvisioningPlan::root();
        let cap = Capability {
            res_id: 0xA100_0010,
            rights: 3,
            mac: 33,
        };
        plan.add_capability_for_domain(CapabilityDomain::GENERIC, cap)
            .unwrap();
        assert_eq!(
            plan.add_capability_optional_for_domain_with_rollback_posture(
                CapabilityDomain::GENERIC,
                cap,
                CapabilityRollbackPosture::RevokeOnRollback,
            ),
            Err(AddCapabilityError::DuplicateExact)
        );
        assert_eq!(
            plan.add_capability_optional_for_domain(
                CapabilityDomain::GENERIC,
                Capability { rights: 7, ..cap },
            ),
            Err(AddCapabilityError::DuplicateMismatch)
        );
        assert_eq!(plan.len(), 1);
        assert_eq!(plan.optional_len(), 0);
    }
}
