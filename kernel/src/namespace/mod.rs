pub mod acl;

pub use acl::*;

use crate::sync::{Mutex, MutexGuard};
use abi::namespace::{NamespaceConfig, NamespaceId, VERSION_V1};
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering, fence};

use crate::proc::{MAX_ENVS, pid_index};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NamespaceBinding {
    pub fs: NamespaceId,
    pub net: NamespaceId,
    pub pid: NamespaceId,
}

impl NamespaceBinding {
    pub const fn root() -> Self {
        Self {
            fs: NamespaceId::root(),
            net: NamespaceId::root(),
            pid: NamespaceId::root(),
        }
    }

    pub const fn unbound() -> Self {
        Self {
            fs: NamespaceId::unbound(),
            net: NamespaceId::unbound(),
            pid: NamespaceId::unbound(),
        }
    }

    pub fn from_config(cfg: NamespaceConfig) -> Self {
        Self {
            fs: cfg.fs,
            net: cfg.net,
            pid: cfg.pid,
        }
    }
}

impl Default for NamespaceBinding {
    fn default() -> Self {
        Self::unbound()
    }
}

impl From<NamespaceConfig> for NamespaceBinding {
    fn from(cfg: NamespaceConfig) -> Self {
        Self::from_config(cfg)
    }
}

#[derive(Clone, Copy)]
struct NamespaceSlot {
    owner_pid: u32,
    binding: NamespaceBinding,
    valid: bool,
    version: u16,
}

impl NamespaceSlot {
    const fn vacant() -> Self {
        Self {
            owner_pid: 0,
            binding: NamespaceBinding::unbound(),
            valid: false,
            version: VERSION_V1,
        }
    }
}

const NAMESPACE_READ_MIRROR_VALID_V1: u32 = 1 << 16;

/// One slot of the lock-free read mirror. The sequence is odd only while the
/// table owner stores a new slot value.
struct NamespaceReadMirrorSlotV1 {
    sequence: AtomicU64,
    owner_pid: AtomicU32,
    fs: AtomicU32,
    net: AtomicU32,
    pid: AtomicU32,
    valid_version: AtomicU32,
}

impl NamespaceReadMirrorSlotV1 {
    const fn vacant() -> Self {
        let vacant = NamespaceSlot::vacant();
        Self {
            sequence: AtomicU64::new(0),
            owner_pid: AtomicU32::new(vacant.owner_pid),
            fs: AtomicU32::new(vacant.binding.fs.raw()),
            net: AtomicU32::new(vacant.binding.net.raw()),
            pid: AtomicU32::new(vacant.binding.pid.raw()),
            valid_version: AtomicU32::new(vacant.version as u32),
        }
    }
}

/// Lock-free single-PID read mirror of the global namespace table.
///
/// Group terminal preparation retains `NAMESPACE_TABLE` from its seal until
/// the replacement executor runs, while it acquires MappingLease, Proc, RES
/// and CapTable custody. Pure single-PID binding reads run beneath those same
/// custodies (root/capability capture and its namespace recheck), so they
/// must never wait for the table mutex. Every slot write is published here by
/// the table while its owner holds the mutex, so writers are serialized; a
/// reader retries only while a store is in progress and never waits for a
/// lock holder. Reads remain exact single-slot snapshots, as before.
pub(crate) struct NamespaceReadMirrorV1 {
    slots: [NamespaceReadMirrorSlotV1; MAX_ENVS],
}

impl NamespaceReadMirrorV1 {
    const fn new() -> Self {
        Self {
            slots: [const { NamespaceReadMirrorSlotV1::vacant() }; MAX_ENVS],
        }
    }

    fn publish(&self, index: usize, slot: NamespaceSlot) {
        let mirror = &self.slots[index];
        let sequence = mirror.sequence.load(Ordering::Relaxed);
        mirror
            .sequence
            .store(sequence.wrapping_add(1), Ordering::Relaxed);
        fence(Ordering::Release);
        mirror.owner_pid.store(slot.owner_pid, Ordering::Relaxed);
        mirror.fs.store(slot.binding.fs.raw(), Ordering::Relaxed);
        mirror.net.store(slot.binding.net.raw(), Ordering::Relaxed);
        mirror.pid.store(slot.binding.pid.raw(), Ordering::Relaxed);
        let valid = if slot.valid {
            NAMESPACE_READ_MIRROR_VALID_V1
        } else {
            0
        };
        mirror
            .valid_version
            .store(u32::from(slot.version) | valid, Ordering::Relaxed);
        mirror
            .sequence
            .store(sequence.wrapping_add(2), Ordering::Release);
    }

    fn get(&self, pid: u32) -> Option<(NamespaceBinding, u16)> {
        let mirror = self.slots.get(pid_index(pid))?;
        loop {
            let start = mirror.sequence.load(Ordering::Acquire);
            if start & 1 == 0 {
                let owner_pid = mirror.owner_pid.load(Ordering::Relaxed);
                let binding = NamespaceBinding {
                    fs: NamespaceId::new(mirror.fs.load(Ordering::Relaxed)),
                    net: NamespaceId::new(mirror.net.load(Ordering::Relaxed)),
                    pid: NamespaceId::new(mirror.pid.load(Ordering::Relaxed)),
                };
                let valid_version = mirror.valid_version.load(Ordering::Relaxed);
                fence(Ordering::Acquire);
                if mirror.sequence.load(Ordering::Relaxed) == start {
                    let valid = valid_version & NAMESPACE_READ_MIRROR_VALID_V1 != 0;
                    return (valid && owner_pid == pid).then_some((binding, valid_version as u16));
                }
            }
            core::hint::spin_loop();
        }
    }

    fn config_exact(&self, pid: u32) -> Option<NamespaceConfig> {
        let (binding, version) = self.get(pid)?;
        Some(namespace_config_v1(binding, version))
    }
}

fn namespace_config_v1(binding: NamespaceBinding, version: u16) -> NamespaceConfig {
    NamespaceConfig {
        version,
        reserved0: 0,
        fs: binding.fs,
        net: binding.net,
        pid: binding.pid,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NamespaceAssignError {
    InvalidPid,
}

pub struct NamespaceTable {
    slots: [NamespaceSlot; MAX_ENVS],
    mirror: Option<&'static NamespaceReadMirrorV1>,
}

impl NamespaceTable {
    #[cfg(test)]
    const fn new() -> Self {
        Self {
            slots: [NamespaceSlot::vacant(); MAX_ENVS],
            mirror: None,
        }
    }

    const fn published(mirror: &'static NamespaceReadMirrorV1) -> Self {
        Self {
            slots: [NamespaceSlot::vacant(); MAX_ENVS],
            mirror: Some(mirror),
        }
    }

    /// The only slot store. The caller holds this table's owning mutex (or
    /// owns a private test table), so mirror publication is serialized.
    fn write_slot(&mut self, index: usize, slot: NamespaceSlot) {
        self.slots[index] = slot;
        if let Some(mirror) = self.mirror {
            mirror.publish(index, slot);
        }
    }

    fn assign(
        &mut self,
        pid: u32,
        binding: NamespaceBinding,
        version: u16,
    ) -> Result<(), NamespaceAssignError> {
        let idx = pid_index(pid);
        if idx >= MAX_ENVS {
            return Err(NamespaceAssignError::InvalidPid);
        }
        let slot = self.slots[idx];
        if slot.valid && slot.owner_pid != pid {
            return Err(NamespaceAssignError::InvalidPid);
        }
        self.write_slot(
            idx,
            NamespaceSlot {
                owner_pid: pid,
                binding,
                valid: true,
                version,
            },
        );
        Ok(())
    }

    #[cfg(test)]
    fn get(&self, pid: u32) -> Option<(NamespaceBinding, u16)> {
        let idx = pid_index(pid);
        if idx >= MAX_ENVS {
            return None;
        }
        let slot = &self.slots[idx];
        if !slot.valid || slot.owner_pid != pid {
            return None;
        }
        Some((slot.binding, slot.version))
    }

    #[cfg(test)]
    fn config_exact(&self, pid: u32) -> Option<NamespaceConfig> {
        let (binding, version) = self.get(pid)?;
        Some(namespace_config_v1(binding, version))
    }

    fn staged_root_binding_exact(
        &self,
        identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    ) -> bool {
        let index = pid_index(identity.full_pid());
        index < MAX_ENVS
            && self.slots.get(index).is_some_and(|slot| {
                slot.valid
                    && slot.owner_pid == identity.full_pid()
                    && slot.binding == NamespaceBinding::root()
                    && slot.version == VERSION_V1
            })
    }

    fn owned_binding_slot_exact(
        &self,
        identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    ) -> bool {
        let index = pid_index(identity.full_pid());
        index < MAX_ENVS
            && self
                .slots
                .get(index)
                .is_some_and(|slot| slot.valid && slot.owner_pid == identity.full_pid())
    }

    /// Before the selector CAS, the unpublished slot is immutable root state.
    /// Once the exact selector admission is visible, namespace policy may have
    /// already changed the binding or version; only the exact full-PID owner is
    /// still part of generation custody.
    fn binding_matches_selector_phase_exact(
        &self,
        identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
        selector_identity: Option<
            crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
        >,
    ) -> bool {
        match selector_identity {
            None => self.staged_root_binding_exact(identity),
            Some(selector_identity) if selector_identity == identity => {
                self.owned_binding_slot_exact(identity)
            }
            Some(_) => false,
        }
    }

    fn stage_unpublished_root_binding_exact(
        &mut self,
        identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    ) -> bool {
        let index = pid_index(identity.full_pid());
        let Some(slot) = self.slots.get(index).copied() else {
            return false;
        };
        if slot.valid
            || slot.owner_pid != 0
            || slot.binding != NamespaceBinding::unbound()
            || slot.version != VERSION_V1
        {
            return false;
        }
        self.write_slot(
            index,
            NamespaceSlot {
                owner_pid: identity.full_pid(),
                binding: NamespaceBinding::root(),
                valid: true,
                version: VERSION_V1,
            },
        );
        self.staged_root_binding_exact(identity)
    }

    fn rollback_unpublished_root_binding_exact(
        &mut self,
        identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    ) -> bool {
        if !self.staged_root_binding_exact(identity) {
            return false;
        }
        self.write_slot(pid_index(identity.full_pid()), NamespaceSlot::vacant());
        self.terminal_vacant_exact(identity.full_pid())
    }

    fn terminal_vacant_exact(&self, pid: u32) -> bool {
        let index = pid_index(pid);
        index < MAX_ENVS
            && self.slots.get(index).is_some_and(|slot| {
                !slot.valid
                    && slot.owner_pid == 0
                    && slot.binding == NamespaceBinding::unbound()
                    && slot.version == VERSION_V1
            })
    }

    /// The caller retains the exact full-PID inventory and the table lock.
    /// Every bounds/owner check is completed before the terminal frontier.
    fn clear_terminal_infallible(&mut self, index: usize) {
        self.write_slot(index, NamespaceSlot::vacant());
    }

    #[cfg(test)]
    fn clear_exact(&mut self, pid: u32) -> bool {
        let idx = pid_index(pid);
        if idx < MAX_ENVS && self.slots[idx].owner_pid == pid {
            self.write_slot(idx, NamespaceSlot::vacant());
            return true;
        }
        false
    }
}

static NAMESPACE_READ_MIRROR: NamespaceReadMirrorV1 = NamespaceReadMirrorV1::new();

/// Writers and terminal seals own this mutex. Pure single-PID reads use
/// `NAMESPACE_READ_MIRROR` and never acquire it.
pub static NAMESPACE_TABLE: Mutex<NamespaceTable> =
    Mutex::new(NamespaceTable::published(&NAMESPACE_READ_MIRROR));

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NamespaceQueryErrorV1 {
    InvalidArgument,
    Unavailable,
    CopyoutFailed,
}
impl NamespaceQueryErrorV1 {
    pub(crate) fn syscall_status(self) -> isize {
        match self {
            Self::InvalidArgument | Self::CopyoutFailed => -(abi::errno::EINVAL as isize),
            Self::Unavailable => -(abi::errno::ESRCH as isize),
        }
    }
}

fn namespace_query_target_v1(
    requested: u64,
    caller: Option<u32>,
) -> Result<u32, NamespaceQueryErrorV1> {
    let requested = u32::try_from(requested).map_err(|_| NamespaceQueryErrorV1::InvalidArgument)?;
    let caller = caller
        .filter(|pid| abi::proc::exact_pid_identity_is_valid_v1(*pid))
        .ok_or(NamespaceQueryErrorV1::Unavailable)?;
    let target = if requested == 0 { caller } else { requested };
    if !abi::proc::exact_pid_identity_is_valid_v1(target) {
        return Err(NamespaceQueryErrorV1::InvalidArgument);
    }
    Ok(target)
}

/// The two syscall adapters compose this same mechanism. Only a Kernel entry
/// supplies caller identity; DTO bytes cannot select or recreate that caller.
fn namespace_query_with_v1<G, T>(
    requested: u64,
    caller: Option<u32>,
    acquire_generation: impl FnOnce(u32) -> Option<G>,
    snapshot: impl FnOnce(u32) -> Option<NamespaceConfig>,
    copyout: impl FnOnce(&NamespaceConfig) -> Result<T, ()>,
) -> Result<T, NamespaceQueryErrorV1> {
    let target = namespace_query_target_v1(requested, caller)?;
    let generation = acquire_generation(target).ok_or(NamespaceQueryErrorV1::Unavailable)?;
    let config = snapshot(target).ok_or(NamespaceQueryErrorV1::Unavailable)?;
    let result = copyout(&config).map_err(|()| NamespaceQueryErrorV1::CopyoutFailed);
    drop(generation);
    result
}

pub(crate) fn query_config_to_user_v1<T>(
    requested: u64,
    caller: Option<u32>,
    copyout: impl FnOnce(&NamespaceConfig) -> Result<T, ()>,
) -> Result<T, NamespaceQueryErrorV1> {
    namespace_query_with_v1(
        requested,
        caller,
        crate::sched::config::begin_runtime_generation_operation,
        |target| {
            // Return a Copy snapshot from the lock-free read mirror.
            NAMESPACE_READ_MIRROR.config_exact(target)
        },
        copyout,
    )
}

pub fn assign(pid: u32, cfg: NamespaceConfig) -> Result<(), NamespaceAssignError> {
    let Some(_generation_operation) = crate::sched::config::begin_runtime_generation_operation(pid)
    else {
        return Err(NamespaceAssignError::InvalidPid);
    };
    let version = cfg.version;
    let binding = NamespaceBinding::from(cfg);
    NAMESPACE_TABLE.lock().assign(pid, binding, version)
}

pub fn binding(pid: u32) -> Option<NamespaceBinding> {
    let _generation_operation = crate::sched::config::begin_runtime_generation_operation(pid)?;
    NAMESPACE_READ_MIRROR.get(pid).map(|(binding, _)| binding)
}

/// The replacement's actual Config writer excludes assign/clear operations.
/// A copied PID/tuple cannot use this entry, and hidden materialization ends
/// the predecessor-only query window. No ordinary ACTIVE admission is opened.
#[cfg(test)]
pub(crate) fn binding_for_image_replacement(
    writer: &crate::sched::config::PreparedConfigImageReplacementV1,
    expected_filesystem: u32,
) -> Option<NamespaceBinding> {
    let identity = writer.frozen_predecessor_identity_exact()?;
    let binding = NAMESPACE_READ_MIRROR.get(identity.full_pid())?.0;
    if binding.fs.is_unbound()
        || binding.fs.raw() != expected_filesystem
        || writer.frozen_predecessor_identity_exact() != Some(identity)
    {
        return None;
    }
    Some(binding)
}

#[cfg(test)]
pub(crate) fn with_image_replacement_test_binding<T>(
    pid: u32,
    observed_owner: Option<u32>,
    filesystem: u32,
    test: impl FnOnce() -> T,
) -> T {
    struct RestoreSlot {
        index: usize,
        before: NamespaceSlot,
    }
    impl Drop for RestoreSlot {
        fn drop(&mut self) {
            NAMESPACE_TABLE.lock().write_slot(self.index, self.before);
        }
    }
    let index = pid_index(pid);
    let _restore = {
        let mut table = NAMESPACE_TABLE.lock();
        let before = table.slots[index];
        table.write_slot(
            index,
            observed_owner.map_or_else(NamespaceSlot::vacant, |owner| NamespaceSlot {
                owner_pid: owner,
                binding: NamespaceBinding {
                    fs: NamespaceId::new(filesystem),
                    ..NamespaceBinding::root()
                },
                valid: true,
                version: VERSION_V1,
            }),
        );
        RestoreSlot { index, before }
    };
    test()
}

pub fn binding_or_unbound(pid: u32) -> NamespaceBinding {
    binding(pid).unwrap_or_default()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum UnpublishedNamespaceRootBindingPhaseV1 {
    StagedHidden,
    VisibleRetained,
    Terminal,
}

/// Move-only ownership of the exact root namespace binding for one unpublished
/// execution generation. The table write is complete while config and the
/// common selector still hide the generation; post-CAS only this local phase
/// changes.
#[must_use = "unpublished namespace custody must publish, roll back, or finish after terminal"]
pub(crate) struct UnpublishedNamespaceRootBindingCustodyV1 {
    identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    phase: UnpublishedNamespaceRootBindingPhaseV1,
    armed: bool,
    _not_sync: core::marker::PhantomData<core::cell::Cell<()>>,
}

pub(crate) fn stage_unpublished_root_namespace_binding_exact_v1(
    identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
) -> Option<UnpublishedNamespaceRootBindingCustodyV1> {
    if crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1::try_new(
        identity.full_pid(),
        identity.root(),
        identity.root_generation(),
        identity.cap_table_owner_generation(),
    ) != Some(identity)
        || crate::proc::unpublished_generation::published_execution_generation_admission_for_pid_root(
            identity.full_pid(),
            identity.root(),
        )
        .is_some()
    {
        return None;
    }
    let mut table = NAMESPACE_TABLE.lock();
    if !table.stage_unpublished_root_binding_exact(identity) {
        return None;
    }
    drop(table);
    let custody = UnpublishedNamespaceRootBindingCustodyV1 {
        identity,
        phase: UnpublishedNamespaceRootBindingPhaseV1::StagedHidden,
        armed: true,
        _not_sync: core::marker::PhantomData,
    };
    custody
        .revalidate_hidden_or_visible_exact()
        .then_some(custody)
}

impl UnpublishedNamespaceRootBindingCustodyV1 {
    pub(crate) const fn identity(
        &self,
    ) -> crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1 {
        self.identity
    }

    /// Owner-local retention check, not a namespace read or runtime admission.
    /// Terminal preparation may already hold NAMESPACE_TABLE; its typed seal
    /// validates the actual slot and finish_after_terminal checks vacancy.
    #[cfg(target_arch = "aarch64")]
    pub(crate) fn visible_retained_identity_is_exact(
        &self,
        identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    ) -> bool {
        self.armed
            && self.phase == UnpublishedNamespaceRootBindingPhaseV1::VisibleRetained
            && self.identity == identity
    }

    pub(crate) fn revalidate_hidden_or_visible_exact(&self) -> bool {
        if !self.armed {
            return false;
        }
        let table = NAMESPACE_TABLE.lock();
        match self.phase {
            UnpublishedNamespaceRootBindingPhaseV1::StagedHidden => {
                // Hold the namespace lock while sampling the selector. If the
                // CAS races this read, a policy writer cannot change the slot
                // until this hidden/root observation has completed.
                let selector_identity =
                    crate::proc::unpublished_generation::published_execution_generation_admission_for_pid_exact(
                        self.identity.full_pid(),
                    )
                    .map(|admission| admission.identity());
                table.binding_matches_selector_phase_exact(self.identity, selector_identity)
            }
            UnpublishedNamespaceRootBindingPhaseV1::VisibleRetained => {
                table.owned_binding_slot_exact(self.identity)
            }
            UnpublishedNamespaceRootBindingPhaseV1::Terminal => false,
        }
    }

    /// The selector already owns visibility. This transition is deliberately
    /// owner-local and performs no namespace-table write.
    pub(crate) fn enter_visible_retained_ownership_infallible(&mut self) {
        let table = NAMESPACE_TABLE.lock();
        let selector_identity =
            crate::proc::unpublished_generation::published_execution_generation_admission_for_pid_exact(
                self.identity.full_pid(),
            )
            .map(|admission| admission.identity());
        if self.phase != UnpublishedNamespaceRootBindingPhaseV1::StagedHidden
            || selector_identity != Some(self.identity)
            || !table.owned_binding_slot_exact(self.identity)
        {
            namespace_generation_fail_stop();
        }
        drop(table);
        self.phase = UnpublishedNamespaceRootBindingPhaseV1::VisibleRetained;
        if !self.revalidate_hidden_or_visible_exact() {
            namespace_generation_fail_stop();
        }
    }

    fn rollback_hidden_in_place(&mut self) {
        if !self.armed {
            return;
        }
        if self.phase != UnpublishedNamespaceRootBindingPhaseV1::StagedHidden
            || crate::proc::unpublished_generation::published_execution_generation_admission_for_pid_root(
                self.identity.full_pid(),
                self.identity.root(),
            )
            .is_some()
            || !NAMESPACE_TABLE
                .lock()
                .rollback_unpublished_root_binding_exact(self.identity)
        {
            self.armed = false;
            namespace_generation_fail_stop();
        }
        self.phase = UnpublishedNamespaceRootBindingPhaseV1::Terminal;
        self.armed = false;
    }
}

impl Drop for UnpublishedNamespaceRootBindingCustodyV1 {
    fn drop(&mut self) {
        self.rollback_hidden_in_place();
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg(any(test, target_arch = "aarch64"))]
pub(crate) enum NamespaceGroupTerminalSealErrorV1 {
    GenerationNotTerminalDrained { pid: u32 },
    WrongOwner { pid: u32, observed_pid: u32 },
}

/// Reversible namespace teardown owner. The table lock is acquired before the
/// terminal frontier and remains held until abort or bounded commit.
#[cfg(any(test, target_arch = "aarch64"))]
pub(crate) struct NamespaceGroupTerminalSealV1<const CAPACITY: usize> {
    members: crate::sched::execution_retirement_core::ExactPidSetV1<CAPACITY>,
    table: MutexGuard<'static, NamespaceTable>,
}

#[cfg(any(test, target_arch = "aarch64"))]
impl<const CAPACITY: usize> NamespaceGroupTerminalSealV1<CAPACITY> {
    #[cfg(any(test, target_arch = "aarch64"))]
    pub(crate) fn abort(self) {}

    #[cfg(any(test, target_arch = "aarch64"))]
    pub(crate) fn arm_terminal_commit(
        self,
    ) -> Result<
        NamespaceGroupTerminalCommitArmedV1<CAPACITY>,
        (NamespaceGroupTerminalSealErrorV1, Self),
    > {
        for pid in self.members.as_slice() {
            if !crate::sched::config::runtime_generation_terminal_is_drained(*pid) {
                return Err((
                    NamespaceGroupTerminalSealErrorV1::GenerationNotTerminalDrained { pid: *pid },
                    self,
                ));
            }
        }
        if let Err(error) = validate_namespace_terminal_owners(&self.members, &self.table) {
            return Err((error, self));
        }
        Ok(NamespaceGroupTerminalCommitArmedV1 {
            members: self.members,
            table: self.table,
        })
    }
}

/// Armed owner whose commit suffix performs no lock acquisition or fallible
/// lookup. Dropping it before commit only unlocks the table and preserves data.
pub(crate) struct NamespaceGroupTerminalCommitArmedV1<const CAPACITY: usize> {
    members: crate::sched::execution_retirement_core::ExactPidSetV1<CAPACITY>,
    table: MutexGuard<'static, NamespaceTable>,
}

#[cfg_attr(
    not(target_arch = "aarch64"),
    allow(
        dead_code,
        reason = "x86 uses reversible closeout; committed custody is consumed by the AArch64 T3b-1 no-return compositor"
    )
)]
impl<const CAPACITY: usize> NamespaceGroupTerminalCommitArmedV1<CAPACITY> {
    pub(crate) fn exact_members(
        &self,
    ) -> &crate::sched::execution_retirement_core::ExactPidSetV1<CAPACITY> {
        &self.members
    }

    pub(crate) fn abort(self) {}

    /// Complete the same exact clear while execution is still reversible.
    /// The held table guard is released before this method returns, so this
    /// path cannot be used after the no-return terminal frontier.
    pub(crate) fn commit_for_reversible_release(mut self) {
        let members = self.members.as_slice();
        let mut cursor = 0;
        while cursor < members.len() {
            self.table
                .clear_terminal_infallible(pid_index(members[cursor]));
            cursor += 1;
        }
    }
}

#[cfg(any(test, target_arch = "aarch64"))]
pub(crate) fn arm_group_terminal_seal<const CAPACITY: usize>(
    members: crate::sched::execution_retirement_core::ExactPidSetV1<CAPACITY>,
) -> Result<NamespaceGroupTerminalSealV1<CAPACITY>, NamespaceGroupTerminalSealErrorV1> {
    for pid in members.as_slice() {
        if !crate::sched::config::runtime_generation_terminal_is_drained(*pid) {
            return Err(
                NamespaceGroupTerminalSealErrorV1::GenerationNotTerminalDrained { pid: *pid },
            );
        }
    }
    let table = NAMESPACE_TABLE.lock();
    for pid in members.as_slice() {
        if !crate::sched::config::runtime_generation_terminal_is_drained(*pid) {
            return Err(
                NamespaceGroupTerminalSealErrorV1::GenerationNotTerminalDrained { pid: *pid },
            );
        }
    }
    validate_namespace_terminal_owners(&members, &table)?;
    Ok(NamespaceGroupTerminalSealV1 { members, table })
}

#[cfg(any(test, target_arch = "aarch64"))]
fn validate_namespace_terminal_owners<const CAPACITY: usize>(
    members: &crate::sched::execution_retirement_core::ExactPidSetV1<CAPACITY>,
    table: &NamespaceTable,
) -> Result<(), NamespaceGroupTerminalSealErrorV1> {
    for pid in members.as_slice() {
        let observed_pid = table.slots[pid_index(*pid)].owner_pid;
        if observed_pid != 0 && observed_pid != *pid {
            return Err(NamespaceGroupTerminalSealErrorV1::WrongOwner {
                pid: *pid,
                observed_pid,
            });
        }
    }
    Ok(())
}

#[cold]
#[track_caller]
fn namespace_generation_fail_stop() -> ! {
    #[cfg(test)]
    panic!("unpublished namespace generation custody lost");
    #[cfg(not(test))]
    crate::stop::kernel_stop(
        abi::stop_record::StopClass::Invariant,
        crate::stop::NamespaceStopReason::Generation,
        &[],
    );
}

#[cfg(test)]
pub fn clear_pid(pid: u32) {
    // Compatibility returning cleanup only. Once scheduler/config has entered
    // COMMITTING this path intentionally becomes a no-op; terminal teardown
    // must use the typed seal below and be composed by proc before release.
    let Some(_generation_operation) = crate::sched::config::begin_runtime_generation_operation(pid)
    else {
        return;
    };
    NAMESPACE_TABLE.lock().clear_exact(pid);
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::cell::Cell;

    struct QueryGenerationProbe<'a> {
        live: &'a Cell<bool>,
        drops: &'a Cell<usize>,
    }

    impl Drop for QueryGenerationProbe<'_> {
        fn drop(&mut self) {
            assert!(self.live.replace(false));
            self.drops.set(self.drops.get() + 1);
        }
    }

    #[test]
    fn namespace_query_v1_invalid_or_unknown_identity_has_no_lookup_or_output_effect() {
        let target: u32 = (7 << abi::proc::PID_INDEX_BITS_V1) | 0x321;
        for (requested, caller, expected) in [
            (0, None, NamespaceQueryErrorV1::Unavailable),
            (0, Some(0), NamespaceQueryErrorV1::Unavailable),
            (0, Some(u32::MAX), NamespaceQueryErrorV1::Unavailable),
            (u64::from(target), None, NamespaceQueryErrorV1::Unavailable),
            (
                u64::from(u32::MAX) + 1,
                Some(1),
                NamespaceQueryErrorV1::InvalidArgument,
            ),
            (
                u64::from(target) | (1 << 32),
                Some(1),
                NamespaceQueryErrorV1::InvalidArgument,
            ),
            (
                u64::from(target) | (1 << 28),
                Some(1),
                NamespaceQueryErrorV1::InvalidArgument,
            ),
            (6, Some(1), NamespaceQueryErrorV1::InvalidArgument),
        ] {
            let result = namespace_query_with_v1::<(), ()>(
                requested,
                caller,
                |_| panic!("invalid identity must not acquire a generation"),
                |_| panic!("invalid identity must not read namespace state"),
                |_| panic!("invalid identity must not copy output"),
            );
            assert_eq!(result, Err(expected));
        }
        assert_eq!(
            NamespaceQueryErrorV1::Unavailable.syscall_status(),
            -(abi::errno::ESRCH as isize)
        );
        assert_eq!(
            NamespaceQueryErrorV1::InvalidArgument.syscall_status(),
            -(abi::errno::EINVAL as isize)
        );
    }

    #[test]
    fn namespace_query_v1_missing_stale_cleared_or_unpublished_generation_cannot_copy() {
        let target: u32 = (7 << abi::proc::PID_INDEX_BITS_V1) | 0x321;
        let stale = (8 << abi::proc::PID_INDEX_BITS_V1) | 0x321;
        let table = Mutex::new(NamespaceTable::new());
        table
            .lock()
            .assign(target, NamespaceBinding::root(), VERSION_V1)
            .unwrap();
        let live = Cell::new(false);
        let drops = Cell::new(0);
        for wanted in [stale, target] {
            if wanted == target {
                assert!(table.lock().clear_exact(target));
            }
            let result = namespace_query_with_v1::<_, ()>(
                u64::from(wanted),
                Some(1),
                |actual| {
                    assert_eq!(actual, wanted);
                    live.set(true);
                    Some(QueryGenerationProbe {
                        live: &live,
                        drops: &drops,
                    })
                },
                |actual| table.lock().config_exact(actual),
                |_| panic!("missing exact generation cannot copy output"),
            );
            assert_eq!(result, Err(NamespaceQueryErrorV1::Unavailable));
            assert!(!live.get());
        }
        assert_eq!(drops.get(), 2);
        let result = namespace_query_with_v1::<(), ()>(
            u64::from(target),
            Some(1),
            |actual| {
                assert_eq!(actual, target);
                None
            },
            |_| panic!("unpublished/fenced runtime generation cannot read namespace"),
            |_| panic!("unpublished/fenced runtime generation cannot copy output"),
        );
        assert_eq!(result, Err(NamespaceQueryErrorV1::Unavailable));
    }

    #[test]
    fn namespace_query_v1_copyout_failure_releases_only_after_the_attempt() {
        let target: u32 = (7 << abi::proc::PID_INDEX_BITS_V1) | 0x321;
        let table = Mutex::new(NamespaceTable::new());
        table
            .lock()
            .assign(target, NamespaceBinding::root(), VERSION_V1)
            .unwrap();
        let live = Cell::new(false);
        let drops = Cell::new(0);
        let attempts = Cell::new(0);
        let result = namespace_query_with_v1::<_, ()>(
            0,
            Some(target),
            |_| {
                live.set(true);
                Some(QueryGenerationProbe {
                    live: &live,
                    drops: &drops,
                })
            },
            |actual| table.lock().config_exact(actual),
            |_| {
                assert!(live.get());
                assert!(table.try_lock().is_some());
                attempts.set(attempts.get() + 1);
                Err(())
            },
        );
        assert_eq!(result, Err(NamespaceQueryErrorV1::CopyoutFailed));
        assert_eq!(attempts.get(), 1);
        assert!(!live.get());
        assert_eq!(drops.get(), 1);
        assert_eq!(
            NamespaceQueryErrorV1::CopyoutFailed.syscall_status(),
            -(abi::errno::EINVAL as isize)
        );
    }

    fn unpublished_identity(
        full_pid: u32,
        root: u64,
    ) -> crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1 {
        crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1::try_new(
            full_pid,
            root,
            1,
            u64::from(full_pid),
        )
        .expect("valid unpublished namespace identity")
    }

    #[test]
    fn hidden_namespace_custody_drop_restores_vacant_and_preserves_collision() {
        let identity = unpublished_identity(0x0000_4fd1, 0x0000_9000);
        let collision = unpublished_identity(0x0000_5fd1, 0x0000_a000);
        let custody = stage_unpublished_root_namespace_binding_exact_v1(identity).unwrap();
        assert!(custody.revalidate_hidden_or_visible_exact());
        assert!(
            binding(identity.full_pid()).is_none(),
            "hidden root is not runtime authority"
        );
        assert!(stage_unpublished_root_namespace_binding_exact_v1(collision).is_none());
        assert!(custody.revalidate_hidden_or_visible_exact());
        drop(custody);
        assert!(
            NAMESPACE_TABLE
                .lock()
                .terminal_vacant_exact(identity.full_pid())
        );
        let next = stage_unpublished_root_namespace_binding_exact_v1(collision).unwrap();
        assert!(next.revalidate_hidden_or_visible_exact());
        drop(next);
        assert!(
            NAMESPACE_TABLE
                .lock()
                .terminal_vacant_exact(collision.full_pid())
        );
    }

    #[test]
    fn stale_generation_cannot_read_or_clear_reused_slot() {
        let stale_pid = 0x0000_100a;
        let current_pid = 0x0000_200a;
        let mut table = NamespaceTable::new();
        let cfg = NamespaceConfig::new(
            NamespaceId::new(7),
            NamespaceId::new(8),
            NamespaceId::new(9),
        );
        table.assign(current_pid, cfg.into(), cfg.version).unwrap();

        assert!(table.get(stale_pid).is_none());
        assert!(!table.clear_exact(stale_pid));
        assert_eq!(
            table.get(current_pid).map(|(_, version)| version),
            Some(VERSION_V1)
        );
    }

    #[test]
    fn unpublished_root_binding_collision_preserves_first_owner() {
        let first = unpublished_identity(0x0000_400f, 0x0000_5000);
        let reused_slot = unpublished_identity(0x0000_500f, 0x0000_6000);
        let mut table = NamespaceTable::new();

        assert!(table.stage_unpublished_root_binding_exact(first));
        assert!(!table.stage_unpublished_root_binding_exact(reused_slot));
        assert!(table.staged_root_binding_exact(first));
        assert!(!table.owned_binding_slot_exact(reused_slot));
    }

    #[test]
    fn selector_cas_then_immediate_policy_mutation_preserves_exact_namespace_owner() {
        let identity = unpublished_identity(0x0000_4010, 0x0000_7000);
        let wrong_selector_identity = unpublished_identity(identity.full_pid(), 0x0000_8000);
        let mut table = NamespaceTable::new();
        assert!(table.stage_unpublished_root_binding_exact(identity));
        assert!(table.binding_matches_selector_phase_exact(identity, None));

        // Deterministic model of the exact selector CAS winning immediately
        // before another core performs a legitimate namespace policy write.
        let selector_identity = Some(identity);
        let cfg = NamespaceConfig::new(
            NamespaceId::new(31),
            NamespaceId::new(32),
            NamespaceId::new(33),
        );

        table
            .assign(identity.full_pid(), cfg.into(), VERSION_V1.wrapping_add(1))
            .unwrap();

        assert!(!table.staged_root_binding_exact(identity));
        assert!(table.owned_binding_slot_exact(identity));
        assert!(!table.binding_matches_selector_phase_exact(identity, None));
        assert!(table.binding_matches_selector_phase_exact(identity, selector_identity));
        assert!(
            !table.binding_matches_selector_phase_exact(identity, Some(wrong_selector_identity),)
        );
    }

    #[test]
    fn single_pid_reads_complete_while_a_terminal_seal_retains_the_table() {
        // Terminal preparation retains the table mutex from its seal while it
        // takes MappingLease, RES and CapTable custody. Reads performed under
        // those custodies (alloc_and_map root capture and its namespace
        // recheck) must not need the mutex, or the two form a lock cycle.
        let pid = (5 << abi::proc::PID_INDEX_BITS_V1) | 0xf71;
        let older = (4 << abi::proc::PID_INDEX_BITS_V1) | 0xf71;
        let cfg = NamespaceConfig::new(
            NamespaceId::new(31),
            NamespaceId::new(32),
            NamespaceId::new(33),
        );
        NAMESPACE_TABLE
            .lock()
            .assign(pid, cfg.into(), cfg.version)
            .unwrap();
        {
            let members =
                crate::sched::execution_retirement_core::ExactPidSetV1::<1>::from_sorted(&[pid])
                    .unwrap();
            let guard = NAMESPACE_TABLE.lock();
            validate_namespace_terminal_owners(&members, &guard).unwrap();
            let seal = NamespaceGroupTerminalSealV1 {
                members,
                table: guard,
            };
            assert_eq!(
                NAMESPACE_READ_MIRROR.get(pid),
                Some((NamespaceBinding::from(cfg), cfg.version))
            );
            assert_eq!(NAMESPACE_READ_MIRROR.config_exact(pid), Some(cfg));
            // The exact full PID is still required: an older generation in
            // the same slot reads nothing.
            assert_eq!(NAMESPACE_READ_MIRROR.get(older), None);
            seal.abort();
        }
        NAMESPACE_TABLE.lock().clear_exact(pid);
        assert_eq!(NAMESPACE_READ_MIRROR.get(pid), None);
    }

    #[test]
    fn read_mirror_never_returns_a_torn_slot_under_concurrent_writes() {
        static MIRROR: NamespaceReadMirrorV1 = NamespaceReadMirrorV1::new();
        static TABLE: Mutex<NamespaceTable> = Mutex::new(NamespaceTable::published(&MIRROR));
        static DONE: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
        let pid = (5 << abi::proc::PID_INDEX_BITS_V1) | 0xf73;
        let writer = std::thread::spawn(move || {
            for round in 1..=20_000u32 {
                let id = NamespaceId::new(round);
                TABLE
                    .lock()
                    .assign(
                        pid,
                        NamespaceBinding {
                            fs: id,
                            net: id,
                            pid: id,
                        },
                        (round % 7) as u16,
                    )
                    .unwrap();
                if round % 3 == 0 {
                    assert!(TABLE.lock().clear_exact(pid));
                }
            }
            DONE.store(true, Ordering::Release);
        });
        while !DONE.load(Ordering::Acquire) {
            if let Some((binding, version)) = MIRROR.get(pid) {
                assert_eq!(binding.fs, binding.net);
                assert_eq!(binding.net, binding.pid);
                assert_eq!(u32::from(version), binding.fs.raw() % 7);
            }
        }
        writer.join().unwrap();
        assert_eq!(MIRROR.get(pid), TABLE.lock().get(pid));
    }

    #[test]
    fn vacant_namespace_slot_is_valid_terminal_inventory() {
        let pid = 0x0000_300c;
        let members =
            crate::sched::execution_retirement_core::ExactPidSetV1::<1>::from_sorted(&[pid])
                .unwrap();
        let mut table = NamespaceTable::new();
        assert_eq!(validate_namespace_terminal_owners(&members, &table), Ok(()));
        table.clear_terminal_infallible(pid_index(pid));
        assert!(table.get(pid).is_none());
    }
}
