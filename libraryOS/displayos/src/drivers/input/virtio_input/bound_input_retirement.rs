use abi::capability::CapToken;
use libos_common::Error;
use spin::Mutex;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct BoundInputDmaOwnerV1 {
    pub(crate) region_id: u32,
    pub(crate) capability: CapToken,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct BoundInputStopObservationV1 {
    pub(crate) status_reset: bool,
    pub(crate) queue_stopped: bool,
    pub(crate) bus_master_off: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BoundInputRetirementPhaseV1 {
    Unarmed,
    Armed,
    Stopping,
    MaskingIrqs,
    Unmapping,
    ParentRetirementPending,
    Quarantined,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BoundInputRetirementStepV1 {
    Stop(usize),
    MaskIrqs,
    Unmap(usize),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BoundInputRetirementErrorV1 {
    NotReady,
    InvalidOwners,
    Replay,
    StopIncomplete(usize),
    IrqMaskFailed(Error),
    UnmapFailed(usize, Error),
}

/// Local operands/outcomes only; no parent-issued retirement/exit permission.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct BoundInputRetirementSnapshotV1 {
    pub(crate) phase: BoundInputRetirementPhaseV1,
    pub(crate) owners: Option<[BoundInputDmaOwnerV1; 2]>,
    pub(crate) pending: Option<BoundInputRetirementStepV1>,
    pub(crate) stops: [Option<BoundInputStopObservationV1>; 2],
    pub(crate) irq_mask: Option<Result<(), Error>>,
    pub(crate) unmaps: [Option<Result<(), Error>>; 2],
}

/// KLog2 `AppEffectObserved` code of a completed stop ("IN" 1): every status
/// bit below is set.
pub(crate) const BOUND_INPUT_RETIRED_EFFECT: u32 = 0x494e_0001;
/// Code of a stop that did not complete ("IN" 2); the status names what was
/// observed.
pub(crate) const BOUND_INPUT_BLOCKED_EFFECT: u32 = 0x494e_0002;
const REPORT_COMPLETE_STATUS: u32 = 0x3ff;

/// The stop's observations packed for one structured event. Each status bit
/// restates an observation the stop already made; none is an authority, a
/// retry or a permission. A host reader checks the same layout:
/// - bits 0..=2: device 0 status reset confirmed, queue stopped, bus master off
/// - bits 3..=5: the same for device 1
/// - bit 6: every bound interrupt line was returned to the Kernel
/// - bits 7..=8: the DMA registration of device 0 / device 1 was removed
/// - bit 9: the parent's completion was observed through the Kernel event of
///   the lifecycle grant
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct BoundInputRetirementReportV1 {
    pub(crate) effect: u32,
    pub(crate) status: u32,
    /// The process that granted the lifecycle, or 0 before its completion.
    pub(crate) parent_pid: u32,
    /// Interrupt lines returned, or 0 while any is still bound.
    pub(crate) irq_lines: u32,
}

impl BoundInputRetirementSnapshotV1 {
    /// Copies observations only; `parent` is the grantor of an observed
    /// completion and `bound_lines` the number of lines the driver bound.
    pub(crate) fn report(
        &self,
        parent: Option<u32>,
        bound_lines: u32,
    ) -> BoundInputRetirementReportV1 {
        let mut status = 0;
        for (slot, stop) in self.stops.iter().enumerate() {
            let stop = stop.unwrap_or_default();
            let base = slot as u32 * 3;
            status |= u32::from(stop.status_reset) << base;
            status |= u32::from(stop.queue_stopped) << (base + 1);
            status |= u32::from(stop.bus_master_off) << (base + 2);
        }
        let irqs_retired = self.irq_mask == Some(Ok(()));
        status |= u32::from(irqs_retired) << 6;
        for (slot, unmap) in self.unmaps.iter().enumerate() {
            status |= u32::from(*unmap == Some(Ok(()))) << (7 + slot as u32);
        }
        status |= u32::from(parent.is_some()) << 9;
        BoundInputRetirementReportV1 {
            effect: if status == REPORT_COMPLETE_STATUS {
                BOUND_INPUT_RETIRED_EFFECT
            } else {
                BOUND_INPUT_BLOCKED_EFFECT
            },
            status,
            parent_pid: parent.unwrap_or(0),
            irq_lines: if irqs_retired { bound_lines } else { 0 },
        }
    }
}

pub(crate) struct BoundInputRetirementV1(Mutex<BoundInputRetirementSnapshotV1>);

impl BoundInputRetirementV1 {
    pub(crate) const fn new() -> Self {
        Self(Mutex::new(BoundInputRetirementSnapshotV1 {
            phase: BoundInputRetirementPhaseV1::Unarmed,
            owners: None,
            pending: None,
            stops: [None; 2],
            irq_mask: None,
            unmaps: [None; 2],
        }))
    }

    pub(crate) fn snapshot(&self) -> BoundInputRetirementSnapshotV1 {
        *self.0.lock()
    }

    pub(crate) fn arm(
        &self,
        owners: [BoundInputDmaOwnerV1; 2],
    ) -> Result<(), BoundInputRetirementErrorV1> {
        if owners[0].region_id == owners[1].region_id
            || owners[0].capability.res_id == owners[1].capability.res_id
            || owners
                .iter()
                .any(|owner| owner.capability == CapToken::default())
        {
            return Err(BoundInputRetirementErrorV1::InvalidOwners);
        }
        let mut state = self.0.lock();
        if state.phase != BoundInputRetirementPhaseV1::Unarmed {
            return Err(BoundInputRetirementErrorV1::Replay);
        }
        state.owners = Some(owners);
        state.phase = BoundInputRetirementPhaseV1::Armed;
        Ok(())
    }

    /// Callbacks execute without this owner's lock. An interrupted callback
    /// leaves its pending operand resident and prevents subsequent replay.
    pub(crate) fn retire_with(
        &self,
        mut stop: impl FnMut(usize) -> BoundInputStopObservationV1,
        mask_irqs: impl FnOnce() -> Result<(), Error>,
        mut unmap: impl FnMut(usize, BoundInputDmaOwnerV1) -> Result<(), Error>,
    ) -> Result<(), BoundInputRetirementErrorV1> {
        let owners = {
            let mut state = self.0.lock();
            if state.phase == BoundInputRetirementPhaseV1::ParentRetirementPending {
                return Ok(());
            }
            if state.phase != BoundInputRetirementPhaseV1::Armed || state.pending.is_some() {
                return Err(BoundInputRetirementErrorV1::NotReady);
            }
            let owners = state.owners.ok_or(BoundInputRetirementErrorV1::NotReady)?;
            state.phase = BoundInputRetirementPhaseV1::Stopping;
            owners
        };
        let mut failed_stop = None;
        for slot in (0..2).rev() {
            self.0.lock().pending = Some(BoundInputRetirementStepV1::Stop(slot));
            let observed = stop(slot);
            let mut state = self.0.lock();
            state.stops[slot] = Some(observed);
            if !observed.status_reset || !observed.queue_stopped || !observed.bus_master_off {
                failed_stop.get_or_insert(slot);
            }
            state.pending = None;
        }
        if let Some(slot) = failed_stop {
            let mut state = self.0.lock();
            state.phase = BoundInputRetirementPhaseV1::Quarantined;
            state.pending = Some(BoundInputRetirementStepV1::Stop(slot));
            return Err(BoundInputRetirementErrorV1::StopIncomplete(slot));
        }
        {
            let mut state = self.0.lock();
            state.phase = BoundInputRetirementPhaseV1::MaskingIrqs;
            state.pending = Some(BoundInputRetirementStepV1::MaskIrqs);
        }
        let masked = mask_irqs();
        {
            let mut state = self.0.lock();
            state.irq_mask = Some(masked);
            if let Err(error) = masked {
                state.phase = BoundInputRetirementPhaseV1::Quarantined;
                return Err(BoundInputRetirementErrorV1::IrqMaskFailed(error));
            }
            state.pending = None;
        }
        self.0.lock().phase = BoundInputRetirementPhaseV1::Unmapping;
        for slot in (0..2).rev() {
            self.0.lock().pending = Some(BoundInputRetirementStepV1::Unmap(slot));
            let observed = unmap(slot, owners[slot]);
            let mut state = self.0.lock();
            state.unmaps[slot] = Some(observed);
            if let Err(error) = observed {
                state.phase = BoundInputRetirementPhaseV1::Quarantined;
                return Err(BoundInputRetirementErrorV1::UnmapFailed(slot, error));
            }
            state.pending = None;
        }
        self.0.lock().phase = BoundInputRetirementPhaseV1::ParentRetirementPending;
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BoundInputShutdownV1 {
    NotApplicable,
    PreparationUnresolved,
    ParentRetirementPending,
    Blocked(BoundInputRetirementErrorV1),
}

impl BoundInputShutdownV1 {
    pub(crate) fn waits_for_parent(self) -> bool {
        matches!(self, Self::ParentRetirementPending)
    }
    pub(crate) fn allows_process_exit(self) -> bool {
        matches!(self, Self::NotApplicable)
    }
}
