use abi::endpoint_mmio::Descriptor;
use abi::iommu_bootinfo::InputTransportEntryV2;
use core::sync::atomic::{AtomicBool, AtomicI64, AtomicU8, AtomicU32, Ordering};
use libos_common::input_target_window::{
    PreparationFailureV1, PreparationFrontierV1, PreparationResultKindV1,
};

/// Process-local one-shot preparation, never hardware activation evidence.
pub(crate) struct BoundInputPreparationV1 {
    phase: AtomicU8,
    frontier: AtomicU8,
    slot: AtomicU8,
    resource: AtomicU32,
    result_kind: AtomicU8,
    observed_status: AtomicI64,
    observed_failure: AtomicBool,
}

impl BoundInputPreparationV1 {
    pub(crate) const fn new() -> Self {
        Self {
            phase: AtomicU8::new(0),
            frontier: AtomicU8::new(0),
            slot: AtomicU8::new(2),
            resource: AtomicU32::new(0),
            result_kind: AtomicU8::new(0),
            observed_status: AtomicI64::new(0),
            observed_failure: AtomicBool::new(false),
        }
    }

    pub(crate) fn attempted(&self) -> bool {
        self.phase.load(Ordering::Acquire) != 0
    }

    pub(crate) fn ready(&self) -> bool {
        self.phase.load(Ordering::Acquire) == 2
    }

    pub(crate) fn begin(&self) -> Result<(), &'static str> {
        self.phase
            .compare_exchange(0, 1, Ordering::AcqRel, Ordering::Acquire)
            .map(|_| ())
            .map_err(|_| "bound_input_preparation_already_attempted")
    }

    /// Only the one successful begin caller advances this local journal. A
    /// reported failure freezes its actual operation before cleanup can run.
    pub(crate) fn enter(
        &self,
        frontier: PreparationFrontierV1,
        slot: usize,
        resource: u32,
    ) -> Result<(), &'static str> {
        if self.phase.load(Ordering::Acquire) != 1
            || self.observed_failure.load(Ordering::Acquire)
            || slot > 2
        {
            return Err("bound_input_preparation_frontier_closed");
        }
        self.slot.store(slot as u8, Ordering::Relaxed);
        self.resource.store(resource, Ordering::Relaxed);
        self.result_kind.store(0, Ordering::Relaxed);
        self.observed_status.store(0, Ordering::Relaxed);
        self.frontier.store(frontier as u8, Ordering::Release);
        Ok(())
    }

    fn note_failure(&self, kind: PreparationResultKindV1, status: i64) {
        if self.phase.load(Ordering::Acquire) == 1
            && self.frontier.load(Ordering::Acquire) != 0
            && self
                .observed_failure
                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
        {
            self.observed_status.store(status, Ordering::Relaxed);
            self.result_kind.store(kind as u8, Ordering::Release);
        }
    }

    pub(crate) fn note_kernel_failure(&self, status: isize) {
        if status != 0 {
            self.note_failure(PreparationResultKindV1::KernelStatus, status as i64);
        }
    }

    pub(crate) fn note_libos_failure(&self, error: libos_common::Error) {
        let status = match error {
            libos_common::Error::InvalidArgument => 1,
            libos_common::Error::PermissionDenied => 2,
            libos_common::Error::NotFound => 3,
            libos_common::Error::WouldBlock => 4,
            libos_common::Error::IOError => 5,
        };
        self.note_failure(PreparationResultKindV1::CanonicalLibosError, status);
    }

    pub(crate) fn finish(&self, succeeded: bool) -> Option<PreparationFailureV1> {
        // An unwind leaves state 1 resident and forbids replay. A callback
        // failure can never be upgraded by an erroneous success suffix.
        let next = if succeeded && !self.observed_failure.load(Ordering::Acquire) {
            2
        } else {
            3
        };
        if self
            .phase
            .compare_exchange(1, next, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
            || next == 2
        {
            return None;
        }
        let failure = PreparationFailureV1 {
            frontier: PreparationFrontierV1::from_raw(
                self.frontier.load(Ordering::Acquire).into(),
            )?,
            slot: self.slot.load(Ordering::Acquire).into(),
            resource: self.resource.load(Ordering::Acquire),
            result_kind: PreparationResultKindV1::from_raw(
                self.result_kind.load(Ordering::Acquire).into(),
            )?,
            observed_status: self.observed_status.load(Ordering::Acquire),
        };
        failure.valid().then_some(failure)
    }
}
/// Same input stop obligation for either rendering mode. The GPU owner alone
/// projects a current-generation closed output; this predicate neither closes
/// a GPU nor substitutes a receipt for an outstanding IRQ borrow.
pub(crate) fn graphics_retirement_ready(
    irq_present: bool,
    borrow_retired: bool,
    local_gpu_retired: bool,
    closed_output: Option<libos_common::input_target_window::GpuClosedV1>,
) -> bool {
    !irq_present || (borrow_retired && local_gpu_retired && closed_output.is_some())
}

pub(crate) fn checked_bound_pair(
    entries: &[InputTransportEntryV2],
    descriptors: &[Descriptor],
) -> Result<(), &'static str> {
    if entries.len() != 2 || descriptors.len() != 2 {
        return Err("bound_input_exact_pair_required");
    }
    for index in 0..2 {
        if !entries[index].matches_descriptor(&descriptors[index]) {
            return Err("bound_input_descriptor_mismatch");
        }
    }
    let end0 = entries[0]
        .virtual_start
        .checked_add(u64::from(entries[0].byte_len))
        .ok_or("bound_input_pair_identity_invalid")?;
    let end1 = entries[1]
        .virtual_start
        .checked_add(u64::from(entries[1].byte_len))
        .ok_or("bound_input_pair_identity_invalid")?;
    if entries[0].endpoint == entries[1].endpoint
        || entries[0].binding.res_id == entries[1].binding.res_id
        || entries[0].endpoint_resource == entries[1].endpoint_resource
        || entries[0].binding.res_id == entries[1].endpoint_resource
        || entries[1].binding.res_id == entries[0].endpoint_resource
        || descriptors[0].address_space_incarnation != descriptors[1].address_space_incarnation
        || entries[0].virtual_start < end1 && entries[1].virtual_start < end0
    {
        return Err("bound_input_pair_identity_invalid");
    }
    Ok(())
}

/// Capability bitmap observations, ordered as (keys, absolute, relative).
/// Canonical input requires one keyboard and one distinct pointer.
pub(crate) fn checked_bound_roles(roles: [(bool, bool, bool); 2]) -> Result<(), &'static str> {
    let keyboard = roles
        .iter()
        .position(|&(keys, abs, rel)| keys && !abs && !rel);
    let pointer = roles.iter().position(|&(_, abs, rel)| abs || rel);
    match (keyboard, pointer) {
        (Some(keyboard), Some(pointer)) if keyboard != pointer => Ok(()),
        _ => Err("bound_input_keyboard_pointer_pair_required"),
    }
}
