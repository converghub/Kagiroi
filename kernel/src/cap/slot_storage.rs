//! Resident token storage, not resource minting or authentication.
//! Control slots keep their fixed geometry. RAM slots are bounded and grown
//! privately before publication; a rejected preparation leaves the table intact.

use super::{CapSlot, CapTableError, MAX_CAPS_PER_PROC};
use alloc::vec::Vec;
use core::ops::{Index, IndexMut};

// A process may retain the page tokens for multiple allocations and shared
// mappings. The per-call allocator batch limit is not a resident-table limit.
// Keep this per-process representation bound independent of the larger global
// RES inventory. In particular, growing global multiplexing capacity must not
// widen a process's token storage or overflow u16 authority slot projections.
// This does not reserve resources or promise allocation under contention.
// DisplayOS holds one token per page of the framebuffer, of its GPU region
// (up to three framebuffers and its textures) and of the buffers its clients
// share; a 3840x2160 display needs about 44,000 before any client buffer.
// The bound stays below the u16 slot ordinals of the authority projections.
pub(super) const MAX_RAM_CAPS_PER_PROC_V1: usize = 65_280;
const _: () = assert!(MAX_RAM_CAPS_PER_PROC_V1 <= crate::cap::res_table::RES_TABLE_SIZE);
const RAM_SLOT_GROWTH_V1: usize = 64;

#[cfg_attr(test, derive(Clone))]
#[derive(PartialEq, Eq)]
pub(super) struct CapSlotStorageV1 {
    pub(super) control: [CapSlot; MAX_CAPS_PER_PROC],
    ram: Vec<CapSlot>,
}

#[must_use = "private slot capacity must publish or be dropped without mutation"]
pub(super) struct CapSlotPreparationV1 {
    pub(super) index: usize,
    pub(super) previous: CapSlot,
    growth: Option<Vec<CapSlot>>,
}

/// Private preparation for a contiguous allocator-produced RAM batch. Nothing
/// in the resident table or publication epoch changes until installation.
#[cfg(any(test, target_arch = "aarch64"))]
pub(super) struct CapRamBatchPreparationV1 {
    previous_len: usize,
    replacements: Vec<(usize, CapSlot)>,
    prepared: Vec<CapSlot>,
    first_epoch: u64,
    next_epoch: u64,
}

impl CapSlotStorageV1 {
    pub(super) const fn new() -> Self {
        Self {
            control: [CapSlot::vacant(); MAX_CAPS_PER_PROC],
            ram: Vec::new(),
        }
    }

    pub(super) fn len(&self) -> usize {
        MAX_CAPS_PER_PROC + self.ram.len()
    }

    pub(super) fn iter(&self) -> impl Iterator<Item = &CapSlot> {
        self.control.iter().chain(self.ram.iter())
    }

    pub(super) fn iter_mut(&mut self) -> impl Iterator<Item = &mut CapSlot> {
        self.control.iter_mut().chain(self.ram.iter_mut())
    }

    pub(super) fn get(&self, index: usize) -> Option<&CapSlot> {
        if index < MAX_CAPS_PER_PROC {
            self.control.get(index)
        } else {
            self.ram.get(index - MAX_CAPS_PER_PROC)
        }
    }

    pub(super) fn ram_contains_only_ram(&self) -> bool {
        self.ram
            .iter()
            .all(|slot| !slot.valid || super::ResId::new(slot.cap.res_id).ty() == 0)
    }

    #[cfg(test)]
    pub(super) fn ram_is_vacant(&self) -> bool {
        self.ram.iter().all(|slot| *slot == CapSlot::vacant())
    }

    pub(super) fn release_ram_capacity(&mut self) {
        self.ram = Vec::new();
    }

    pub(super) fn restore_ram_capacity(&mut self, previous: Vec<CapSlot>) {
        self.ram = previous;
    }

    #[cfg(any(test, target_arch = "aarch64"))]
    pub(super) fn prepare_ram_batch(
        &self,
        caps: &[super::Capability],
        namespace: super::NamespaceId,
        domain: super::CapabilityDomain,
        first_epoch: u64,
    ) -> Result<CapRamBatchPreparationV1, CapTableError> {
        if caps.is_empty()
            || caps.len() > MAX_RAM_CAPS_PER_PROC_V1
            || caps.len() > abi::syscall::EXO_ALLOC_UNMAPPED_RAM_MAX_PAGES_V1
            || first_epoch == 0
            || !self.ram_contains_only_ram()
        {
            return Err(CapTableError);
        }
        let next_epoch = first_epoch
            .checked_add(u64::try_from(caps.len()).map_err(|_| CapTableError)?)
            .ok_or(CapTableError)?;
        let base = caps[0].res_id;
        if base == 0 || super::ResId::new(base).ty() != 0 {
            return Err(CapTableError);
        }
        let end = base
            .checked_add(u32::try_from(caps.len()).map_err(|_| CapTableError)?)
            .filter(|end| *end <= 1 << 28)
            .ok_or(CapTableError)?;
        if caps
            .iter()
            .enumerate()
            .any(|(ordinal, cap)| cap.res_id != base + ordinal as u32)
            || self.iter().any(|slot| {
                let resource = slot.cap.res_id;
                slot.valid && (base..end).contains(&resource)
            })
        {
            return Err(CapTableError);
        }
        let vacancies = self.ram.iter().filter(|slot| !slot.valid).count();
        let missing = caps.len().saturating_sub(vacancies);
        let growth = missing
            .checked_add(RAM_SLOT_GROWTH_V1 - 1)
            .map(|n| n / RAM_SLOT_GROWTH_V1 * RAM_SLOT_GROWTH_V1)
            .ok_or(CapTableError)?;
        let next_len = self
            .ram
            .len()
            .checked_add(growth)
            .filter(|len| *len <= MAX_RAM_CAPS_PER_PROC_V1)
            .ok_or(CapTableError)?;
        let mut replacements = Vec::new();
        replacements
            .try_reserve_exact(caps.len())
            .map_err(|_| CapTableError)?;
        let mut prepared = Vec::new();
        prepared
            .try_reserve_exact(next_len)
            .map_err(|_| CapTableError)?;
        prepared.extend_from_slice(&self.ram);
        prepared.resize(next_len, CapSlot::vacant());
        for (index, slot) in prepared.iter_mut().enumerate() {
            if slot.valid || replacements.len() == caps.len() {
                continue;
            }
            let ordinal = replacements.len();
            replacements.push((index, *slot));
            *slot = CapSlot {
                cap: caps[ordinal],
                namespace,
                domain,
                publication_epoch: first_epoch + ordinal as u64,
                valid: true,
            };
        }
        if replacements.len() != caps.len() {
            return Err(CapTableError);
        }
        Ok(CapRamBatchPreparationV1 {
            previous_len: self.ram.len(),
            replacements,
            prepared,
            first_epoch,
            next_epoch,
        })
    }

    pub(super) fn prepare(
        &self,
        res_id: u32,
        require_vacant: bool,
    ) -> Result<CapSlotPreparationV1, CapTableError> {
        let existing = self
            .iter()
            .position(|slot| slot.valid && slot.cap.res_id == res_id);
        if let Some(index) = existing {
            if require_vacant {
                return Err(CapTableError);
            }
            return Ok(CapSlotPreparationV1 {
                index,
                previous: self[index],
                growth: None,
            });
        }
        if super::ResId::new(res_id).ty() != 0 {
            let index = self
                .control
                .iter()
                .position(|slot| !slot.valid)
                .ok_or(CapTableError)?;
            return Ok(CapSlotPreparationV1 {
                index,
                previous: self[index],
                growth: None,
            });
        }
        if let Some(index) = self.ram.iter().position(|slot| !slot.valid) {
            let index = MAX_CAPS_PER_PROC + index;
            return Ok(CapSlotPreparationV1 {
                index,
                previous: self[index],
                growth: None,
            });
        }
        let next_len = self
            .ram
            .len()
            .checked_add(RAM_SLOT_GROWTH_V1)
            .filter(|len| *len <= MAX_RAM_CAPS_PER_PROC_V1)
            .ok_or(CapTableError)?;
        let mut growth = Vec::new();
        growth
            .try_reserve_exact(next_len)
            .map_err(|_| CapTableError)?;
        growth.extend_from_slice(&self.ram);
        growth.resize(next_len, CapSlot::vacant());
        Ok(CapSlotPreparationV1 {
            index: MAX_CAPS_PER_PROC + self.ram.len(),
            previous: CapSlot::vacant(),
            growth: Some(growth),
        })
    }
}

#[cfg(any(test, target_arch = "aarch64"))]
impl CapRamBatchPreparationV1 {
    pub(super) fn len(&self) -> usize {
        self.replacements.len()
    }

    pub(super) fn capability(&self, ordinal: usize) -> Option<super::Capability> {
        self.replacements
            .get(ordinal)
            .map(|(index, _)| self.prepared[*index].cap)
    }

    pub(super) fn first_epoch(&self) -> u64 {
        self.first_epoch
    }

    pub(super) fn next_epoch(&self) -> u64 {
        self.next_epoch
    }

    pub(super) fn still_matches(&self, slots: &CapSlotStorageV1) -> bool {
        if slots.ram.len() != self.previous_len
            || self.prepared.len() < self.previous_len
            || self.prepared.len() > MAX_RAM_CAPS_PER_PROC_V1
        {
            return false;
        }
        let mut replacement = 0;
        for index in 0..self.prepared.len() {
            let expected_before = if self
                .replacements
                .get(replacement)
                .is_some_and(|(slot_index, _)| *slot_index == index)
            {
                let previous = self.replacements[replacement].1;
                replacement += 1;
                previous
            } else {
                self.prepared[index]
            };
            if slots.ram.get(index).copied().unwrap_or(CapSlot::vacant()) != expected_before {
                return false;
            }
        }
        replacement == self.replacements.len()
    }

    pub(super) fn install(self, slots: &mut CapSlotStorageV1) {
        if !self.still_matches(slots) {
            super::cap_table_publication_fail_stop();
        }
        slots.ram = self.prepared;
    }
}

impl CapSlotPreparationV1 {
    pub(super) fn still_matches(&self, slots: &CapSlotStorageV1) -> bool {
        match &self.growth {
            None => slots.get(self.index) == Some(&self.previous),
            Some(growth) => {
                self.index == slots.len()
                    && self.previous == CapSlot::vacant()
                    && growth.len() == slots.ram.len() + RAM_SLOT_GROWTH_V1
                    && growth.len() <= MAX_RAM_CAPS_PER_PROC_V1
                    && growth[..slots.ram.len()] == slots.ram
                    && growth[slots.ram.len()..]
                        .iter()
                        .all(|slot| *slot == CapSlot::vacant())
            }
        }
    }

    /// Caller retains CAP_TABLES. The old allocation permits an exact guarded
    /// transfer rollback; ordinary publication may discard it after commit.
    pub(super) fn install(mut self, slots: &mut CapSlotStorageV1) -> Option<Vec<CapSlot>> {
        if !self.still_matches(slots) {
            super::cap_table_publication_fail_stop();
        }
        self.growth
            .take()
            .map(|growth| core::mem::replace(&mut slots.ram, growth))
    }
}

impl Index<usize> for CapSlotStorageV1 {
    type Output = CapSlot;
    fn index(&self, index: usize) -> &CapSlot {
        self.get(index).expect("prepared capability slot")
    }
}

impl IndexMut<usize> for CapSlotStorageV1 {
    fn index_mut(&mut self, index: usize) -> &mut CapSlot {
        if index < MAX_CAPS_PER_PROC {
            &mut self.control[index]
        } else {
            &mut self.ram[index - MAX_CAPS_PER_PROC]
        }
    }
}
