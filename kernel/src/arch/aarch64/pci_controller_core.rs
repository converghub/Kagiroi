//! Exact boot-time PCI controller BAR transaction. This owns hardware address
//! decoding only; it cannot publish user caps, attach endpoints or enable DMA.
use super::pci_discovery_core::PciHeader;
use alloc::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ControllerError {
    InvalidIdentity,
    UnsupportedPeerState,
    InvalidBar,
    ApertureFull,
    ConfigAccess,
    ReadbackMismatch,
    RestoreUnknown,
    InvalidTransport,
    ConsumerBusy,
}

pub(crate) trait ConfigAccess {
    fn read32(&mut self, header: PciHeader, offset: u16) -> Result<u32, ControllerError>;
    fn read16(&mut self, header: PciHeader, offset: u16) -> Result<u16, ControllerError>;
    fn write32(
        &mut self,
        header: PciHeader,
        offset: u16,
        value: u32,
    ) -> Result<(), ControllerError>;
    fn write16(
        &mut self,
        header: PciHeader,
        offset: u16,
        value: u16,
    ) -> Result<(), ControllerError>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ControllerBar {
    start: u64,
    length: u64,
}

impl ControllerBar {
    pub(crate) fn subrange(self, offset: u64, length: u64) -> Option<(u64, u64)> {
        if length == 0 || offset.checked_add(length)? > self.length {
            return None;
        }
        Some((self.start.checked_add(offset)?, length))
    }
}

/// Kernel-owned, boot-lifetime controller range. Not a copyable or user-visible
/// capability. The architecture retains this in its one-shot controller owner.
#[derive(Debug)]
pub(crate) struct AssignedFunction {
    pub(crate) header: PciHeader,
    bars: [Option<ControllerBar>; 6],
    original: [u32; 6],
    command: u16,
    bootstrap_controller: bool,
}

impl AssignedFunction {
    pub(crate) fn bar(&self, index: u8) -> Option<ControllerBar> {
        self.bars.get(usize::from(index)).copied().flatten()
    }
}

/// Exact normal command values derived from the immutable assignment. This is
/// comparison data, not PCI or IRQ authority and not a permissive bit mask.
#[derive(Clone, Copy, Debug)]
pub(crate) struct NormalIntxCommandV2 {
    baseline: u16,
    enabled: u16,
}
impl NormalIntxCommandV2 {
    pub(crate) fn from_assignment(owner: &AssignedFunction) -> Self {
        let baseline = owner.command | 2;
        Self {
            baseline,
            enabled: (baseline | 4) & !(1 << 10),
        }
    }
    pub(crate) fn baseline(&self) -> u16 {
        self.baseline
    }
    pub(crate) fn enabled(&self) -> u16 {
        self.enabled
    }
    fn matches(&self, owner: &AssignedFunction) -> bool {
        self.baseline == (owner.command | 2) && self.enabled == ((self.baseline | 4) & !(1 << 10))
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NormalIntxStopSourceV2 {
    Baseline,
    Enabled,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum NormalCommandPhaseV2 {
    Enabling,
    Enabled,
    Stopping,
    Retired,
    Unknown,
}
/// Per-assignment physical command custody. Global quarantine blocks admission,
/// but cannot revoke a retained owner's one-way safety stop.
pub(crate) struct NormalCommandOwnerV2 {
    commands: NormalIntxCommandV2,
    phase: NormalCommandPhaseV2,
    stop_attempted: bool,
    failed: bool,
}
impl NormalCommandOwnerV2 {
    pub(crate) fn prepare(owner: &AssignedFunction) -> Self {
        Self {
            commands: NormalIntxCommandV2::from_assignment(owner),
            phase: NormalCommandPhaseV2::Enabling,
            stop_attempted: false,
            failed: false,
        }
    }
    pub(crate) fn commands(&self) -> NormalIntxCommandV2 {
        self.commands
    }
    pub(crate) fn finish_enable(&mut self, success: bool) {
        self.failed |= !success;
        self.phase = if success {
            NormalCommandPhaseV2::Enabled
        } else {
            NormalCommandPhaseV2::Unknown
        };
    }
    pub(crate) fn begin_stop(&mut self) -> Result<NormalIntxCommandV2, ControllerError> {
        if self.stop_attempted
            || matches!(
                self.phase,
                NormalCommandPhaseV2::Stopping | NormalCommandPhaseV2::Retired
            )
        {
            return Err(ControllerError::UnsupportedPeerState);
        }
        self.stop_attempted = true;
        self.phase = NormalCommandPhaseV2::Stopping;
        Ok(self.commands)
    }
    pub(crate) fn finish_stop(&mut self, success: bool) -> bool {
        self.failed |= !success;
        self.phase = if success {
            NormalCommandPhaseV2::Retired
        } else {
            NormalCommandPhaseV2::Unknown
        };
        self.failed
    }
}

// Allocate retention before BAR effects. No consumer can observe the pending
// assignment: complete consumes the only prepared owner before publication.
pub(crate) struct PreparedAssignedFunctionRetentionV1 {
    assignment: Arc<Option<AssignedFunction>>,
}

impl PreparedAssignedFunctionRetentionV1 {
    pub(crate) fn new() -> Self {
        Self {
            assignment: Arc::new(None),
        }
    }

    pub(crate) fn complete(mut self, assignment: AssignedFunction) -> RetainedAssignedFunctionV1 {
        *Arc::get_mut(&mut self.assignment).expect("unpublished assignment has one owner") =
            Some(assignment);
        RetainedAssignedFunctionV1 {
            assignment: self.assignment,
        }
    }
}

/// Actual assignment custody, not a copied address grant. The architecture
/// retains this owner under its PCI registry lock through restore/removal.
pub(crate) struct RetainedAssignedFunctionV1 {
    assignment: Arc<Option<AssignedFunction>>,
}

impl RetainedAssignedFunctionV1 {
    pub(crate) fn function(&self) -> &AssignedFunction {
        self.assignment.as_ref().as_ref().expect("known assignment")
    }

    /// Kernel CPU access only. User PTE publication requires its separate
    /// typed projection/terminal owner; this byte window is not that authority.
    pub(crate) fn retain_cpu_window(
        &self,
        physical: u64,
        length: u64,
    ) -> Result<RetainedCpuBarWindowV1, ControllerError> {
        let in_actual_bar = self.function().bars.iter().flatten().any(|bar| {
            physical
                .checked_sub(bar.start)
                .and_then(|offset| bar.subrange(offset, length))
                == Some((physical, length))
        });
        if !in_actual_bar {
            return Err(ControllerError::InvalidBar);
        }
        Ok(RetainedCpuBarWindowV1 {
            assignment: Arc::clone(&self.assignment),
            physical,
            length,
        })
    }

    pub(crate) fn validate_cpu_window(
        &mut self,
        config: &mut impl ConfigAccess,
        physical: u64,
        length: u64,
        inspect: impl FnOnce(&RetainedCpuBarWindowV1) -> Result<(), ControllerError>,
    ) -> Result<(), ControllerError> {
        let validation = match self.retain_cpu_window(physical, length) {
            Ok(window) => inspect(&window),
            Err(error) => Err(error),
        };
        // The CPU window is gone before rollback. RestoreUnknown makes the
        // architecture quarantine reuse; the assignment is never published.
        if let Err(error) = validation {
            self.restore(config)
                .map_err(|_| ControllerError::RestoreUnknown)?;
            return Err(error);
        }
        Ok(())
    }

    pub(crate) fn restore(
        &mut self,
        config: &mut impl ConfigAccess,
    ) -> Result<(), ControllerError> {
        // This is a physical lifetime guard, never proof of a PTE/TLBI
        // terminal. Future armed projection owners must retain their reference
        // until an exact terminal, including on panic/unknown outcomes.
        if Arc::strong_count(&self.assignment) != 1 {
            return Err(ControllerError::ConsumerBusy);
        }
        restore_assigned(config, self.function())
    }
}

/// Move-only CPU window. It cannot clone/weak-reference the actual assignment
/// or authorize user mapping. Keep it through the final CPU access.
pub(crate) struct RetainedCpuBarWindowV1 {
    assignment: Arc<Option<AssignedFunction>>,
    physical: u64,
    length: u64,
}

impl RetainedCpuBarWindowV1 {
    pub(crate) fn range(&self) -> (u64, u64) {
        debug_assert!(self.assignment.as_ref().is_some());
        (self.physical, self.length)
    }
    pub(super) fn belongs_to(&self, owner: &RetainedAssignedFunctionV1) -> bool {
        Arc::ptr_eq(&self.assignment, &owner.assignment)
    }
}

/// Pure protection precondition, never DMA or BME authority. Actual register
/// custody and both writers must independently surround the selected read.
pub(crate) fn validate_probe_platform_features_v1(
    offered: u64,
    driver: u64,
    status: u8,
) -> Result<(), ControllerError> {
    let required = (1u64 << 32) | (1u64 << 33); // VERSION_1 / ACCESS_PLATFORM
    if offered & required != required
        || driver & required != required
        || driver & !offered != 0
        || status != 15
    {
        return Err(ControllerError::InvalidTransport);
    }
    Ok(())
}

#[cfg(test)]
mod probe_platform_feature_tests {
    use super::*;
    #[test]
    fn offered_driver_and_features_ok_are_all_required_without_dma_promotion() {
        let required = (1u64 << 32) | (1u64 << 33);
        assert_eq!(
            validate_probe_platform_features_v1(required, required, 15),
            Ok(())
        );
        for bit in [1u64 << 32, 1u64 << 33] {
            assert!(validate_probe_platform_features_v1(required & !bit, required, 15).is_err());
            assert!(validate_probe_platform_features_v1(required, required & !bit, 15).is_err());
        }
        assert!(validate_probe_platform_features_v1(required, required | 1, 15).is_err());
        for status in 0..=255u8 {
            assert_eq!(
                validate_probe_platform_features_v1(required, required, status).is_ok(),
                status == 15
            );
        }
    }
}

fn exact_header(config: &mut impl ConfigAccess, h: PciHeader) -> Result<(), ControllerError> {
    if config.read32(h, 0)? != (u32::from(h.device_id) << 16) | u32::from(h.vendor_id)
        || (config.read32(h, 12)? >> 16) as u8 != h.header_type
        || (config.read32(h, 0x3c)? >> 8) as u8 != h.interrupt_pin
        || h.header_type & 0x7f != 0
    {
        return Err(ControllerError::InvalidIdentity);
    }
    Ok(())
}

/// Explicitly read one aligned DWORD from the retained assigned function.
/// Standard identity/BAR validation brackets the selected read; no implicit
/// capability payload scan occurs. A requested device read may have effects.
pub(crate) fn read_assigned_pci_dword_v1(
    assigned: &AssignedFunction,
    config: &mut impl ConfigAccess,
    offset: u16,
) -> Result<u32, ControllerError> {
    if offset > 252 || offset % 4 != 0 {
        return Err(ControllerError::InvalidIdentity);
    }
    validate_assigned(config, assigned, false)?;
    let value = config
        .read32(assigned.header, offset)
        .map_err(|_| ControllerError::RestoreUnknown)?;
    validate_assigned(config, assigned, false).map_err(|_| ControllerError::RestoreUnknown)?;
    Ok(value)
}

fn require_unassigned(
    config: &mut impl ConfigAccess,
    h: PciHeader,
) -> Result<([u32; 6], u16), ControllerError> {
    exact_header(config, h)?;
    let command = config.read16(h, 4)?;
    if command & 7 != 0 || config.read32(h, 0x30)? & 0xffff_f800 != 0 {
        return Err(ControllerError::UnsupportedPeerState);
    }
    let mut words = [0; 6];
    for (i, word) in words.iter_mut().enumerate() {
        *word = config.read32(h, 0x10 + i as u16 * 4)?;
    }
    let mut index = 0;
    while index < 6 {
        let low = words[index];
        let is_io = low & 1 != 0;
        if low & if is_io { !3 } else { !15 } != 0 {
            return Err(ControllerError::UnsupportedPeerState);
        }
        if !is_io && low & 6 == 4 {
            index += 1;
            if index == 6 || words[index] != 0 {
                return Err(ControllerError::UnsupportedPeerState);
            }
        } else if !is_io && low & 6 != 0 {
            return Err(ControllerError::InvalidBar);
        }
        index += 1;
    }
    Ok((words, command))
}

struct BarTransaction<'a, C: ConfigAccess> {
    config: &'a mut C,
    header: PciHeader,
    original: [u32; 6],
    command: u16,
    terminal: bool,
}

impl<C: ConfigAccess> BarTransaction<'_, C> {
    fn restore(&mut self) -> Result<(), ControllerError> {
        // Restore address words only with decoding and bus mastering disabled.
        // A failed readback makes the entire one-shot owner quarantined.
        self.config.write16(self.header, 4, self.command & !7)?;
        if self.config.read16(self.header, 4)? != self.command & !7 {
            return Err(ControllerError::RestoreUnknown);
        }
        for index in (0..6).rev() {
            self.config
                .write32(self.header, 0x10 + index as u16 * 4, self.original[index])?;
        }
        for index in 0..6 {
            if self.config.read32(self.header, 0x10 + index as u16 * 4)? != self.original[index] {
                return Err(ControllerError::RestoreUnknown);
            }
        }
        self.config.write16(self.header, 4, self.command)?;
        if self.config.read16(self.header, 4)? != self.command {
            return Err(ControllerError::RestoreUnknown);
        }
        Ok(())
    }

    fn assign(
        &mut self,
        aperture: (u64, u64),
        occupied: &[&AssignedFunction],
    ) -> Result<AssignedFunction, ControllerError> {
        let mut result = AssignedFunction {
            header: self.header,
            bars: [None; 6],
            original: self.original,
            command: self.command,
            bootstrap_controller: false,
        };
        let mut cursor = aperture.0;
        let mut index = 0;
        while index < 6 {
            let offset = 0x10 + index as u16 * 4;
            let low = self.original[index];
            // Controller transport has no use for a PIO BAR.
            if low & 1 != 0 {
                return Err(ControllerError::InvalidBar);
            }
            let is_64 = low & 6 == 4;
            self.config.write32(self.header, offset, u32::MAX)?;
            if is_64 {
                self.config.write32(self.header, offset + 4, u32::MAX)?;
            }
            let mask_low = self.config.read32(self.header, offset)?;
            let mask_high = if is_64 {
                self.config.read32(self.header, offset + 4)?
            } else {
                u32::MAX
            };
            // Restore both words before interpreting the result. No register
            // mask or proposed address survives an early validation failure.
            if is_64 {
                self.config.write32(self.header, offset + 4, 0)?;
            }
            self.config.write32(self.header, offset, low)?;
            if self.config.read32(self.header, offset)? != low
                || (is_64 && self.config.read32(self.header, offset + 4)? != 0)
            {
                return Err(ControllerError::ReadbackMismatch);
            }
            if mask_low == 0 && !is_64 {
                index += 1;
                continue;
            }
            if mask_low & 15 != low & 15 {
                return Err(ControllerError::InvalidBar);
            }
            let mask = u64::from(mask_low & !15) | (u64::from(mask_high) << 32);
            let size = (!mask)
                .checked_add(1)
                .filter(|n| n.is_power_of_two())
                .ok_or(ControllerError::InvalidBar)?;
            // A zero low address mask is an unimplemented or unsupported huge
            // aperture, never an invented 4 GiB region.
            if mask_low & !15 == 0 {
                return Err(ControllerError::InvalidBar);
            }
            let (start, end) = free_bar_range(cursor, size, aperture.1, occupied)?;
            self.config
                .write32(self.header, offset, start as u32 | low)?;
            if is_64 {
                self.config
                    .write32(self.header, offset + 4, (start >> 32) as u32)?;
            }
            if self.config.read32(self.header, offset)? != start as u32 | low
                || (is_64 && self.config.read32(self.header, offset + 4)? != (start >> 32) as u32)
            {
                return Err(ControllerError::ReadbackMismatch);
            }
            result.bars[index] = Some(ControllerBar {
                start,
                length: size,
            });
            cursor = end;
            index += if is_64 { 2 } else { 1 };
        }
        if result.bars.iter().all(Option::is_none) {
            return Err(ControllerError::InvalidBar);
        }
        // Only CPU MMIO decoding; DMA/BUS MASTER remains zero.
        self.config.write16(self.header, 4, self.command | 2)?;
        if self.config.read16(self.header, 4)? != self.command | 2 {
            return Err(ControllerError::ReadbackMismatch);
        }
        Ok(result)
    }
}

impl<C: ConfigAccess> Drop for BarTransaction<'_, C> {
    fn drop(&mut self) {
        if !self.terminal {
            // No unwinding is used in the production kernel. A test unwinding
            // through its inspector still restores the exact hardware state.
            if self.restore().is_err() {
                panic!("PCI controller restoration unconfirmed");
            }
        }
    }
}

pub(crate) fn assign_controller<T, C: ConfigAccess>(
    config: &mut C,
    headers: &[PciHeader],
    controller: PciHeader,
    aperture: (u64, u64),
    inspect: impl FnOnce(&AssignedFunction, &mut C) -> Result<T, ControllerError>,
) -> Result<(AssignedFunction, T), ControllerError> {
    if aperture.0 < 0x1000
        || aperture.0 >= aperture.1
        || aperture.1 > 0x4000_0000
        || controller.vendor_id != 0x1af4
        || controller.device_id != 0x1057
        || !headers.contains(&controller)
    {
        return Err(ControllerError::InvalidIdentity);
    }
    // The initial adapter supports a quiescent, unassigned boot inventory.
    // A configured peer requires a future exact aperture inventory, never a
    // second allocator or guessed spare address at the end of the window.
    for &header in headers {
        require_unassigned(config, header)?;
    }
    let (original, command) = require_unassigned(config, controller)?;
    let mut transaction = BarTransaction {
        config,
        header: controller,
        original,
        command,
        terminal: false,
    };
    let result = transaction.assign(aperture, &[]).and_then(|mut assigned| {
        assigned.bootstrap_controller = true;
        let observed = inspect(&assigned, transaction.config)?;
        Ok((assigned, observed))
    });
    let result = match result {
        Ok(value) => Ok(value),
        Err(error) => {
            if transaction.restore().is_ok() {
                Err(error)
            } else {
                Err(ControllerError::RestoreUnknown)
            }
        }
    };
    transaction.terminal = true;
    result
}

/// Pure range multiplexing over actual retained owners, never a guessed tail.
fn free_bar_range(
    mut cursor: u64,
    size: u64,
    end: u64,
    occupied: &[&AssignedFunction],
) -> Result<(u64, u64), ControllerError> {
    if !size.is_power_of_two() || occupied.len() > 128 {
        return Err(ControllerError::InvalidBar);
    }
    for _ in 0..=occupied.len() * 6 {
        let first = cursor
            .checked_add(size - 1)
            .map(|v| v & !(size - 1))
            .ok_or(ControllerError::ApertureFull)?;
        let last = first
            .checked_add(size)
            .filter(|v| *v <= end)
            .ok_or(ControllerError::ApertureFull)?;
        let conflict = occupied
            .iter()
            .flat_map(|owner| owner.bars.iter().flatten())
            .find(|bar| {
                bar.start
                    .checked_add(bar.length)
                    .is_none_or(|limit| first < limit && bar.start < last)
            });
        match conflict {
            Some(bar) => {
                cursor = bar
                    .start
                    .checked_add(bar.length)
                    .ok_or(ControllerError::InvalidBar)?
            }
            None => return Ok((first, last)),
        }
    }
    Err(ControllerError::ApertureFull)
}

pub(crate) fn validate_assigned(
    config: &mut impl ConfigAccess,
    owner: &AssignedFunction,
    allow_master: bool,
) -> Result<(), ControllerError> {
    exact_header(config, owner.header)?;
    let command = config.read16(owner.header, 4)?;
    if command & !4 != owner.command | 2 || (!allow_master && command & 4 != 0) {
        return Err(ControllerError::UnsupportedPeerState);
    }
    validate_assignment_windows(config, owner)
}
pub(crate) fn validate_normal_intx_enabled(
    config: &mut impl ConfigAccess,
    owner: &AssignedFunction,
    commands: &NormalIntxCommandV2,
) -> Result<(), ControllerError> {
    exact_header(config, owner.header)?;
    if !commands.matches(owner) || config.read16(owner.header, 4)? != commands.enabled() {
        return Err(ControllerError::UnsupportedPeerState);
    }
    validate_assignment_windows(config, owner)
}
pub(crate) fn observe_normal_intx_stop_source(
    config: &mut impl ConfigAccess,
    owner: &AssignedFunction,
    commands: &NormalIntxCommandV2,
) -> Result<NormalIntxStopSourceV2, ControllerError> {
    exact_header(config, owner.header)?;
    if !commands.matches(owner) {
        return Err(ControllerError::InvalidIdentity);
    }
    let current = config.read16(owner.header, 4)?;
    let source = if current == commands.baseline() {
        NormalIntxStopSourceV2::Baseline
    } else if current == commands.enabled() {
        NormalIntxStopSourceV2::Enabled
    } else {
        return Err(ControllerError::UnsupportedPeerState);
    };
    validate_assignment_windows(config, owner)?;
    Ok(source)
}
fn validate_assignment_windows(
    config: &mut impl ConfigAccess,
    owner: &AssignedFunction,
) -> Result<(), ControllerError> {
    if config.read32(owner.header, 0x30)? & 0xffff_f800 != 0 {
        return Err(ControllerError::UnsupportedPeerState);
    }
    let mut expected = owner.original;
    for (index, bar) in owner
        .bars
        .iter()
        .enumerate()
        .filter_map(|(i, b)| b.as_ref().map(|b| (i, b)))
    {
        expected[index] = bar.start as u32 | owner.original[index];
        if owner.original[index] & 6 == 4 {
            expected[index + 1] = (bar.start >> 32) as u32;
        }
    }
    for (index, word) in expected.iter().enumerate() {
        if config.read32(owner.header, 0x10 + index as u16 * 4)? != *word {
            return Err(ControllerError::ReadbackMismatch);
        }
    }
    Ok(())
}

pub(crate) fn assign_endpoint<T, C: ConfigAccess>(
    config: &mut C,
    headers: &[PciHeader],
    target: PciHeader,
    aperture: (u64, u64),
    occupied: &[&AssignedFunction],
    inspect: impl FnOnce(&AssignedFunction, &mut C) -> Result<T, ControllerError>,
) -> Result<(AssignedFunction, T), ControllerError> {
    if aperture.0 < 0x1000
        || aperture.0 >= aperture.1
        || aperture.1 > 0x4000_0000
        || !headers.contains(&target)
        || occupied.len() > 128
        || occupied.iter().any(|o| o.header == target)
    {
        return Err(ControllerError::InvalidIdentity);
    }
    for (i, known) in occupied.iter().enumerate() {
        if !headers.contains(&known.header)
            || occupied[..i].iter().any(|o| o.header == known.header)
        {
            return Err(ControllerError::InvalidIdentity);
        }
        validate_assigned(config, known, known.bootstrap_controller)?;
    }
    for &header in headers {
        if !occupied.iter().any(|o| o.header == header) {
            require_unassigned(config, header)?;
        }
    }
    let (original, command) = require_unassigned(config, target)?;
    let mut tx = BarTransaction {
        config,
        header: target,
        original,
        command,
        terminal: false,
    };
    let result = tx.assign(aperture, occupied).and_then(|owner| {
        let observed = inspect(&owner, tx.config)?;
        Ok((owner, observed))
    });
    let result = match result {
        Ok(v) => Ok(v),
        Err(error) => {
            if tx.restore().is_ok() {
                Err(error)
            } else {
                Err(ControllerError::RestoreUnknown)
            }
        }
    };
    tx.terminal = true;
    result
}

pub(crate) fn restore_assigned(
    config: &mut impl ConfigAccess,
    owner: &AssignedFunction,
) -> Result<(), ControllerError> {
    validate_assigned(config, owner, false)?;
    let mut tx = BarTransaction {
        config,
        header: owner.header,
        original: owner.original,
        command: owner.command,
        terminal: false,
    };
    let result = tx.restore();
    tx.terminal = true;
    result
}

/// Modern PCI windows, each constrained to the assigned controller BAR.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct ModernCapabilities {
    pub(crate) common: Option<(u64, u64)>,
    pub(crate) notify: Option<(u64, u64, u32)>,
    pub(crate) device: Option<(u64, u64)>,
}

pub(crate) fn modern_endpoint_capabilities(
    assigned: &AssignedFunction,
    config: &mut impl ConfigAccess,
) -> Result<ModernCapabilities, ControllerError> {
    modern_capabilities_min(assigned, config, 1)
}
pub(crate) fn modern_capabilities(
    assigned: &AssignedFunction,
    config: &mut impl ConfigAccess,
) -> Result<ModernCapabilities, ControllerError> {
    modern_capabilities_min(assigned, config, 40)
}
fn modern_capabilities_min(
    assigned: &AssignedFunction,
    config: &mut impl ConfigAccess,
    device_min: u64,
) -> Result<ModernCapabilities, ControllerError> {
    let invalid = ControllerError::InvalidTransport;
    let header = assigned.header;
    if config.read16(header, 6)? & 0x10 == 0 {
        return Err(invalid);
    }
    let mut pointer = (config.read32(header, 0x34)? & 255) as u16;
    let mut visited = [false; 64];
    let mut caps = ModernCapabilities::default();
    while pointer != 0 {
        if !(0x40..=0xfc).contains(&pointer)
            || pointer % 4 != 0
            || visited[usize::from(pointer / 4)]
        {
            return Err(invalid);
        }
        visited[usize::from(pointer / 4)] = true;
        let first = config.read32(header, pointer)?;
        let next = ((first >> 8) & 255) as u16;
        let length = ((first >> 16) & 255) as u16;
        let kind = (first >> 24) as u8;
        let selected = match kind {
            1 => caps.common.is_none(),
            2 => caps.notify.is_none(),
            4 => caps.device.is_none(),
            _ => false,
        };
        if first as u8 == 9 && selected {
            let minimum = if kind == 2 { 20 } else { 16 };
            if length < minimum || pointer + length > 256 {
                return Err(invalid);
            }
            let index = config.read32(header, pointer + 4)? as u8;
            let offset = u64::from(config.read32(header, pointer + 8)?);
            let span = u64::from(config.read32(header, pointer + 12)?);
            let (alignment, minimum_span) = match kind {
                1 => (4, 56),
                2 => (2, 2),
                _ => (1, device_min),
            };
            if offset % alignment != 0 || span < minimum_span {
                return Err(invalid);
            }
            let (base, length) = assigned
                .bar(index)
                .and_then(|b| b.subrange(offset, span))
                .ok_or(invalid)?;
            match kind {
                1 => caps.common = Some((base, length)),
                2 => caps.notify = Some((base, length, config.read32(header, pointer + 16)?)),
                4 => caps.device = Some((base, length)),
                _ => unreachable!(),
            }
        }
        pointer = next;
    }
    Ok(caps)
}

pub(crate) fn common_config(
    assigned: &AssignedFunction,
    config: &mut impl ConfigAccess,
) -> Result<(u64, u64), ControllerError> {
    modern_capabilities(assigned, config)?
        .common
        .ok_or(ControllerError::InvalidTransport)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec::Vec;

    fn header(device: u8, device_id: u16) -> PciHeader {
        PciHeader {
            device,
            vendor_id: 0x1af4,
            device_id,
            ..PciHeader::default()
        }
    }

    #[test]
    fn assigned_identity_rejects_changed_actual_interrupt_pin_before_effects() {
        let mut io = Hardware::new();
        let h = io.devices[0].header;
        exact_header(&mut io, h).unwrap();
        io.devices[0].words[0x3c / 4] = 1 << 8;
        assert_eq!(
            exact_header(&mut io, h),
            Err(ControllerError::InvalidIdentity)
        );
        assert!(io.writes.is_empty());
    }

    struct Device {
        header: PciHeader,
        words: [u32; 64],
        masks: [u32; 6],
    }

    impl Device {
        fn new(h: PciHeader) -> Self {
            let mut words = [0; 64];
            words[0] = (u32::from(h.device_id) << 16) | u32::from(h.vendor_id);
            words[1] = 0xf910_0400; // STATUS W1C bits + INTX disabled
            words[3] = u32::from(h.header_type) << 16;
            Self {
                header: h,
                words,
                masks: [0; 6],
            }
        }
    }

    struct Hardware {
        devices: [Device; 2],
        writes: Vec<(u8, u16, u8, u32)>,
        fail_at: Option<usize>,
        fail_after_effect: bool,
        drop_at: Option<usize>,
        permanent_drop_from: Option<usize>,
    }

    impl Hardware {
        fn new() -> Self {
            let mut controller = Device::new(header(2, 0x1057));
            controller.words[8] = 12; // 64-bit prefetchable BAR4, unassigned
            controller.masks[4] = 0xffff_c00c;
            controller.masks[5] = u32::MAX;
            controller.words[0x34 / 4] = 0x40;
            controller.words[0x40 / 4] = 0x0110_0009; // modern common
            controller.words[0x44 / 4] = 4;
            controller.words[0x48 / 4] = 0x100;
            controller.words[0x4c / 4] = 56;
            Self {
                devices: [controller, Device::new(header(3, 0x1052))],
                writes: Vec::new(),
                fail_at: None,
                fail_after_effect: false,
                drop_at: None,
                permanent_drop_from: None,
            }
        }
        fn index(&self, h: PciHeader) -> usize {
            self.devices.iter().position(|d| d.header == h).unwrap()
        }
        fn mutate(
            &mut self,
            h: PciHeader,
            offset: u16,
            width: u8,
            value: u32,
        ) -> Result<(), ControllerError> {
            let sequence = self.writes.len();
            self.writes.push((h.device, offset, width, value));
            let fail = self.fail_at == Some(sequence);
            if fail && !self.fail_after_effect {
                return Err(ControllerError::ConfigAccess);
            }
            if self.drop_at != Some(sequence)
                && !self.permanent_drop_from.is_some_and(|n| sequence >= n)
            {
                let index = self.index(h);
                let d = &mut self.devices[index];
                if width == 2 {
                    assert_eq!(offset, 4);
                    assert_eq!(value & 5, 0, "no PIO decode or BUS MASTER");
                    d.words[1] = (d.words[1] & 0xffff_0000) | value;
                } else {
                    assert!(
                        (0x10..=0x24).contains(&offset),
                        "no 32-bit COMMAND/STATUS write"
                    );
                    let bar = (offset as usize - 0x10) / 4;
                    if d.masks[bar] != 0 {
                        d.words[offset as usize / 4] = value;
                    }
                }
            }
            if fail {
                Err(ControllerError::ConfigAccess)
            } else {
                Ok(())
            }
        }
        fn headers(&self) -> [PciHeader; 2] {
            [self.devices[0].header, self.devices[1].header]
        }
        fn original_words(&self) -> [[u32; 64]; 2] {
            [self.devices[0].words, self.devices[1].words]
        }
    }

    impl ConfigAccess for Hardware {
        fn read32(&mut self, h: PciHeader, offset: u16) -> Result<u32, ControllerError> {
            let d = &self.devices[self.index(h)];
            let word = d.words[offset as usize / 4];
            Ok(if (0x10..=0x24).contains(&offset) && word == u32::MAX {
                d.masks[(offset as usize - 0x10) / 4]
            } else {
                word
            })
        }
        fn read16(&mut self, h: PciHeader, offset: u16) -> Result<u16, ControllerError> {
            Ok((self.read32(h, offset & !3)? >> ((offset & 2) * 8)) as u16)
        }
        fn write32(
            &mut self,
            h: PciHeader,
            offset: u16,
            value: u32,
        ) -> Result<(), ControllerError> {
            self.mutate(h, offset, 4, value)
        }
        fn write16(
            &mut self,
            h: PciHeader,
            offset: u16,
            value: u16,
        ) -> Result<(), ControllerError> {
            self.mutate(h, offset, 2, u32::from(value))
        }
    }

    fn prepare(hardware: &mut Hardware) -> Result<(AssignedFunction, (u64, u64)), ControllerError> {
        let headers = hardware.headers();
        assign_controller(
            hardware,
            &headers,
            headers[0],
            (0x1000_0000, 0x3eff_0000),
            common_config,
        )
    }

    #[test]
    fn controller_assigns_actual_sized_bar_then_resolves_common_without_dma() {
        let mut hardware = Hardware::new();
        let peer_before = hardware.devices[1].words;
        let (assigned, common) = prepare(&mut hardware).unwrap();
        assert_eq!(
            assigned.bar(4).unwrap().subrange(0, 0x4000),
            Some((0x1000_0000, 0x4000))
        );
        assert_eq!(assigned.bar(5), None);
        assert_eq!(assigned.bar(4).unwrap().subrange(0x3fff, 2), None);
        assert_eq!(assigned.bar(4).unwrap().subrange(u64::MAX, 2), None);
        assert_eq!(common, (0x1000_0100, 56));
        assert_eq!(hardware.devices[0].words[1], 0xf910_0402);
        assert_eq!(hardware.devices[1].words, peer_before);
        assert!(hardware.writes.iter().all(|w| w.0 == 2));
        let lower_probe = hardware
            .writes
            .iter()
            .position(|w| w.1 == 0x20 && w.3 == u32::MAX)
            .unwrap();
        assert_eq!(hardware.writes[lower_probe + 1], (2, 0x24, 4, u32::MAX));
    }

    #[test]
    fn assigned_pci_dword_never_bulk_reads_read_clear_data_and_rejects_bar_drift() {
        let mut hardware = Hardware::new();
        let (assigned, _) = prepare(&mut hardware).unwrap();
        let write_count = hardware.writes.len();
        struct ReadClear<'a> {
            hardware: &'a mut Hardware,
            effects: usize,
            reads: Vec<u16>,
        }
        impl ConfigAccess for ReadClear<'_> {
            fn read32(&mut self, h: PciHeader, offset: u16) -> Result<u32, ControllerError> {
                self.reads.push(offset);
                if offset == 0xf8 {
                    self.effects += 1;
                }
                self.hardware.read32(h, offset)
            }
            fn read16(&mut self, h: PciHeader, offset: u16) -> Result<u16, ControllerError> {
                Ok((self.read32(h, offset & !3)? >> ((offset & 2) * 8)) as u16)
            }
            fn write32(&mut self, _: PciHeader, _: u16, _: u32) -> Result<(), ControllerError> {
                panic!("config read wrote device");
            }
            fn write16(&mut self, _: PciHeader, _: u16, _: u16) -> Result<(), ControllerError> {
                panic!("config read wrote device");
            }
        }
        let expected = hardware.devices[0].words[0x40 / 4];
        let mut access = ReadClear {
            hardware: &mut hardware,
            effects: 0,
            reads: Vec::new(),
        };
        assert_eq!(
            read_assigned_pci_dword_v1(&assigned, &mut access, 0x40),
            Ok(expected)
        );
        assert_eq!(access.effects, 0);
        assert!(
            !access.reads.contains(&0xf8),
            "unselected PCI_CFG data was read"
        );
        for offset in [1, 253, u16::MAX] {
            let count = access.reads.len();
            assert!(read_assigned_pci_dword_v1(&assigned, &mut access, offset).is_err());
            assert_eq!(access.reads.len(), count);
        }
        assert!(read_assigned_pci_dword_v1(&assigned, &mut access, 0xf8).is_ok());
        assert_eq!(
            access.effects, 1,
            "explicit device read is not side-effect-free"
        );
        access.hardware.devices[0].words[8] ^= 0x1000;
        assert!(read_assigned_pci_dword_v1(&assigned, &mut access, 0x40).is_err());
        assert_eq!(access.hardware.writes.len(), write_count);
    }

    #[test]
    fn controller_rejects_configured_peer_before_any_mutation() {
        for (word, value) in [
            (1, 0xf910_0404),
            (4, 0x1000_0000),
            (8, 0x2000_000c),
            (0x30 / 4, 0x1000_0001),
        ] {
            let mut hardware = Hardware::new();
            hardware.devices[1].words[word] = value;
            assert!(prepare(&mut hardware).is_err());
            assert!(hardware.writes.is_empty());
        }
        let mut hardware = Hardware::new();
        hardware.devices[0].words[0] ^= 1;
        assert!(matches!(
            prepare(&mut hardware),
            Err(ControllerError::InvalidIdentity)
        ));
        assert!(hardware.writes.is_empty());
    }

    #[test]
    fn controller_capacity_and_inspection_failure_restore_all_bars() {
        let mut hardware = Hardware::new();
        let headers = hardware.headers();
        let original = hardware.original_words();
        let result = assign_controller(
            &mut hardware,
            &headers,
            headers[0],
            (0x1000_0000, 0x1000_1000),
            common_config,
        );
        assert!(matches!(result, Err(ControllerError::ApertureFull)));
        assert_eq!(hardware.original_words(), original);
        let result = assign_controller(
            &mut hardware,
            &headers,
            headers[0],
            (0x1000_0000, 0x3eff_0000),
            |_, _| Err::<(), _>(ControllerError::InvalidTransport),
        );
        assert!(matches!(result, Err(ControllerError::InvalidTransport)));
        assert_eq!(hardware.original_words(), original);
    }

    #[test]
    fn controller_unconfirmed_restoration_is_typed_unknown() {
        let mut hardware = Hardware::new();
        // Lose every write once the lower probe mask has been published.
        // Restoration cannot turn the range back into allocator capacity.
        hardware.permanent_drop_from = Some(9);
        let result = prepare(&mut hardware);
        assert!(matches!(result, Err(ControllerError::RestoreUnknown)));
    }

    #[test]
    fn controller_transport_capability_requires_exact_bar_range_and_acyclic_list() {
        for (word, value) in [
            (0x34 / 4, 0x3c),
            (0x40 / 4, 0x0110_4009),
            (0x40 / 4, 0x010c_0009),
            (0x44 / 4, 5),
            (0x48 / 4, 0x3ff0),
            (0x48 / 4, 1),
            (0x4c / 4, 55),
            (0x4c / 4, u32::MAX),
        ] {
            let mut hardware = Hardware::new();
            hardware.devices[0].words[word] = value;
            let original = hardware.original_words();
            assert!(matches!(
                prepare(&mut hardware),
                Err(ControllerError::InvalidTransport)
            ));
            assert_eq!(hardware.original_words(), original);
        }
    }

    fn endpoint_hardware() -> (Hardware, AssignedFunction) {
        let mut hw = Hardware::new();
        let (controller, _) = prepare(&mut hw).unwrap();
        // Existing controller DMA remains owned; endpoint transaction never writes it.
        hw.devices[0].words[1] |= 4;
        let d = &mut hw.devices[1];
        d.words[8] = 12;
        d.masks[4] = 0xffff_c00c;
        d.masks[5] = u32::MAX;
        d.words[0x34 / 4] = 0x40;
        d.words[0x40 / 4] = 0x0110_5009;
        d.words[0x44 / 4] = 4;
        d.words[0x48 / 4] = 0x100;
        d.words[0x4c / 4] = 56;
        d.words[0x50 / 4] = 0x0410_6409;
        d.words[0x54 / 4] = 4;
        d.words[0x58 / 4] = 0x200;
        d.words[0x5c / 4] = 8;
        d.words[0x64 / 4] = 0x0214_0009;
        d.words[0x68 / 4] = 4;
        d.words[0x6c / 4] = 0x300;
        d.words[0x70 / 4] = 2;
        d.words[0x74 / 4] = 0;
        (hw, controller)
    }

    fn endpoint_prepare(
        hw: &mut Hardware,
        controller: &AssignedFunction,
    ) -> Result<(AssignedFunction, ModernCapabilities), ControllerError> {
        let headers = hw.headers();
        assign_endpoint(
            hw,
            &headers,
            headers[1],
            (0x10000000, 0x3eff0000),
            &[controller],
            modern_endpoint_capabilities,
        )
    }

    #[test]
    fn normal_intx_has_two_exact_commands_without_widening_candidate_validation() {
        // Seed explicit readback snapshots; the shared assignment writer still forbids BME.
        let (mut hw, controller) = endpoint_hardware();
        let (endpoint, _) = endpoint_prepare(&mut hw, &controller).unwrap();
        let commands = NormalIntxCommandV2::from_assignment(&endpoint);
        assert_eq!(commands.baseline() & ((1 << 10) | 7), (1 << 10) | 2);
        assert_eq!(commands.enabled() & ((1 << 10) | 7), 6);
        assert_eq!(
            observe_normal_intx_stop_source(&mut hw, &endpoint, &commands).unwrap(),
            NormalIntxStopSourceV2::Baseline
        );
        hw.devices[1].words[1] =
            (hw.devices[1].words[1] & 0xffff_0000) | u32::from(commands.enabled());
        validate_normal_intx_enabled(&mut hw, &endpoint, &commands).unwrap();
        assert!(validate_assigned(&mut hw, &endpoint, true).is_err());
        assert_eq!(
            observe_normal_intx_stop_source(&mut hw, &endpoint, &commands).unwrap(),
            NormalIntxStopSourceV2::Enabled
        );
        for command in [
            commands.baseline() | 4,
            commands.enabled() | 1,
            commands.enabled() & !4,
            commands.baseline() ^ 2,
            commands.enabled() | (1 << 6),
        ] {
            hw.devices[1].words[1] = (hw.devices[1].words[1] & 0xffff_0000) | u32::from(command);
            assert!(
                observe_normal_intx_stop_source(&mut hw, &endpoint, &commands).is_err(),
                "command {command:x}"
            );
        }
        hw.devices[1].words[1] =
            (hw.devices[1].words[1] & 0xffff_0000) | u32::from(commands.baseline());
        validate_assigned(&mut hw, &endpoint, false).unwrap();
        assert!(validate_normal_intx_enabled(&mut hw, &endpoint, &commands).is_err());
        restore_assigned(&mut hw, &endpoint).unwrap();
    }

    #[test]
    fn normal_sibling_failure_keeps_each_exact_safety_stop_and_failure_record() {
        let (mut first_hw, first_controller) = endpoint_hardware();
        let (first, _) = endpoint_prepare(&mut first_hw, &first_controller).unwrap();
        let (mut second_hw, second_controller) = endpoint_hardware();
        let (second, _) = endpoint_prepare(&mut second_hw, &second_controller).unwrap();
        let mut owners = [
            NormalCommandOwnerV2::prepare(&first),
            NormalCommandOwnerV2::prepare(&second),
        ];
        for (hw, owner) in [(&mut first_hw, &owners[0]), (&mut second_hw, &owners[1])] {
            hw.devices[1].words[1] =
                (hw.devices[1].words[1] & 0xffff_0000) | u32::from(owner.commands().enabled());
        }
        validate_normal_intx_enabled(&mut first_hw, &first, &owners[0].commands()).unwrap();
        owners[0].finish_enable(true);
        // The second readback can fail after BME took effect. Its failure is
        // permanent, while each owner still carries its exact stop command.
        owners[1].finish_enable(false);
        let quarantined = true;
        for (slot, hw, assigned) in [(0, &mut first_hw, &first), (1, &mut second_hw, &second)] {
            assert!(quarantined);
            let commands = owners[slot].begin_stop().unwrap();
            assert_eq!(
                observe_normal_intx_stop_source(hw, assigned, &commands).unwrap(),
                NormalIntxStopSourceV2::Enabled
            );
            hw.devices[1].words[1] =
                (hw.devices[1].words[1] & 0xffff_0000) | u32::from(commands.baseline());
            validate_assigned(hw, assigned, false).unwrap();
            assert_eq!(owners[slot].finish_stop(true), slot == 1);
            assert!(owners[slot].begin_stop().is_err());
        }
        assert!(quarantined);
    }

    #[test]
    fn endpoint_rejects_unowned_or_drifted_peer_without_writes() {
        for drift in [0, 1, 2] {
            let (mut hw, controller) = endpoint_hardware();
            if drift == 0 {
                hw.devices[0].words[8] += 0x4000;
            } else if drift == 1 {
                hw.devices[1].words[1] |= 4;
            } else {
                hw.devices[1].words[8] |= 0x20000000;
            }
            let start = hw.writes.len();
            assert!(endpoint_prepare(&mut hw, &controller).is_err());
            assert_eq!(hw.writes.len(), start);
        }
    }

    #[test]
    fn endpoint_cpu_windows_exclude_restore_before_any_config_effect() {
        let retained = PreparedAssignedFunctionRetentionV1::new();
        let (mut hw, controller) = endpoint_hardware();
        let initial_endpoint = hw.devices[1].words;
        let controller_state = hw.devices[0].words;
        let (assigned, _) = endpoint_prepare(&mut hw, &controller).unwrap();
        let mut retained = retained.complete(assigned);
        let (base, _) = retained.function().bar(4).unwrap().subrange(0, 1).unwrap();
        let first = retained.retain_cpu_window(base, 56).unwrap();
        let second = retained.retain_cpu_window(base + 0x100, 16).unwrap();
        assert_eq!(first.range(), (base, 56));
        assert!(first.belongs_to(&retained));
        let duplicate_label = PreparedAssignedFunctionRetentionV1::new();
        let (mut other_hw, other_controller) = endpoint_hardware();
        let (other_assigned, _) = endpoint_prepare(&mut other_hw, &other_controller).unwrap();
        let mut other = duplicate_label.complete(other_assigned);
        assert!(
            !first.belongs_to(&other),
            "matching BAR labels are not actual assignment custody"
        );
        other.restore(&mut other_hw).unwrap();
        let writes = hw.writes.len();
        assert_eq!(
            retained.restore(&mut hw),
            Err(ControllerError::ConsumerBusy)
        );
        assert_eq!(hw.writes.len(), writes, "Busy precedes every restore write");
        drop(first);
        assert_eq!(
            retained.restore(&mut hw),
            Err(ControllerError::ConsumerBusy)
        );
        assert_eq!(hw.writes.len(), writes);
        drop(second);
        retained.restore(&mut hw).unwrap();
        assert_eq!(hw.devices[1].words, initial_endpoint);
        assert_eq!(hw.devices[0].words, controller_state);
    }

    #[test]
    fn endpoint_cpu_window_rejects_zero_overflow_and_unowned_bar_ranges() {
        let retained = PreparedAssignedFunctionRetentionV1::new();
        let (mut hw, controller) = endpoint_hardware();
        let (assigned, _) = endpoint_prepare(&mut hw, &controller).unwrap();
        let mut retained = retained.complete(assigned);
        let bar = retained.function().bar(4).unwrap();
        let base = bar.subrange(0, 1).unwrap().0;
        let controller_base = controller.bar(4).unwrap().subrange(0, 1).unwrap().0;
        for (physical, length) in [
            (base, 0),
            (base - 1, 1),
            (base, u64::MAX),
            (u64::MAX, 2),
            (base + bar.length, 1),
            (controller_base, 56),
        ] {
            assert!(matches!(
                retained.retain_cpu_window(physical, length),
                Err(ControllerError::InvalidBar)
            ));
        }
        retained.restore(&mut hw).unwrap();
    }

    #[test]
    fn endpoint_retained_cpu_validation_failure_restores_or_reports_unknown() {
        for fail_restore in [false, true] {
            let prepared = PreparedAssignedFunctionRetentionV1::new();
            let (mut hw, controller) = endpoint_hardware();
            let initial_endpoint = hw.devices[1].words;
            let controller_state = hw.devices[0].words;
            let (assigned, caps) = endpoint_prepare(&mut hw, &controller).unwrap();
            let mut retained = prepared.complete(assigned);
            if fail_restore {
                hw.fail_at = Some(hw.writes.len());
            }
            let (base, length) = caps.common.unwrap();
            assert_eq!(
                retained.validate_cpu_window(&mut hw, base, length, |window| {
                    assert_eq!(window.range(), (base, length));
                    Err(ControllerError::InvalidTransport) // actual reader's nonzero status
                }),
                Err(if fail_restore {
                    ControllerError::RestoreUnknown
                } else {
                    ControllerError::InvalidTransport
                })
            );
            assert_eq!(hw.devices[0].words, controller_state);
            if !fail_restore {
                assert_eq!(hw.devices[1].words, initial_endpoint);
            }
        }
    }

    #[test]
    fn endpoint_every_write_prefix_before_and_after_effect_restores_target_only() {
        let (mut base, controller) = endpoint_hardware();
        let begin = base.writes.len();
        endpoint_prepare(&mut base, &controller).unwrap();
        let writes = base.writes.len() - begin;
        for after in [false, true] {
            for index in 0..writes {
                let (mut hw, controller) = endpoint_hardware();
                let before = hw.original_words();
                hw.fail_at = Some(hw.writes.len() + index);
                hw.fail_after_effect = after;
                assert!(endpoint_prepare(&mut hw, &controller).is_err());
                assert_eq!(hw.original_words(), before, "prefix {index} after={after}");
            }
        }
    }
}
