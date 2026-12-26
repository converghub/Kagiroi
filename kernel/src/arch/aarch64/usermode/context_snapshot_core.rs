//! Allocation-free exact revision pins for saved EL0 context snapshots.
//!
//! The saved-context mutex serializes payload access. This ledger adds the
//! missing lifetime contract: every writer must first own the slot writer bit,
//! while a replacement candidate retains an exact `(pid, revision)` reader
//! pin. A pinned snapshot therefore cannot be silently rewritten or rebound.

#![allow(
    dead_code,
    reason = "replacement context revision ownership is staged before TerminalCommitArmed connection"
)]

use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

const CONTEXT_WRITER: u64 = 1 << 63;
const CONTEXT_READER_MASK: u64 = CONTEXT_WRITER - 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ContextSnapshotRevisionErrorV1 {
    InvalidPid,
    SlotOutOfRange,
    IdentityMismatch,
    WriterOrReaderConflict,
    ReaderCountExhausted,
    RevisionExhausted,
    InvalidTransition,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ContextImagePrepareError {
    TableContended,
    RevisionContended,
    Rejected,
}

impl ContextImagePrepareError {
    pub(crate) fn is_contended(self) -> bool {
        matches!(self, Self::TableContended | Self::RevisionContended)
    }
}

struct ContextSnapshotRevisionSlotV1 {
    pid: AtomicU32,
    revision: AtomicU64,
    control: AtomicU64,
}

impl ContextSnapshotRevisionSlotV1 {
    const fn new() -> Self {
        Self {
            pid: AtomicU32::new(0),
            revision: AtomicU64::new(0),
            control: AtomicU64::new(0),
        }
    }
}

pub(crate) struct ContextSnapshotRevisionLedgerV1<const SLOTS: usize> {
    slots: [ContextSnapshotRevisionSlotV1; SLOTS],
}

pub(crate) struct ContextSnapshotRevisionPinV1<'a, const SLOTS: usize> {
    ledger: &'a ContextSnapshotRevisionLedgerV1<SLOTS>,
    index: usize,
    pid: u32,
    revision: u64,
    active: bool,
}

pub(crate) struct ContextSnapshotRevisionWriterV1<'a, const SLOTS: usize> {
    ledger: &'a ContextSnapshotRevisionLedgerV1<SLOTS>,
    index: usize,
    expected_pid: u32,
    next_pid: u32,
    next_revision: u64,
    active: bool,
}

/// A real revision writer, prepared against the payload held by its caller's
/// context mutex. No saved register or revision changes on rejection/Drop.
pub(crate) struct PreparedSavedRegisterResultV1<'a, const SLOTS: usize> {
    writer: ContextSnapshotRevisionWriterV1<'a, SLOTS>,
}

impl<'a, const SLOTS: usize> PreparedSavedRegisterResultV1<'a, SLOTS> {
    pub(crate) fn prepare(
        writer: ContextSnapshotRevisionWriterV1<'a, SLOTS>,
        pid: u32,
        payload_owner: u32,
        valid: bool,
        spsr: u64,
        local_return_revision: Option<u64>,
    ) -> Option<Self> {
        if pid == 0
            || payload_owner != pid
            || !valid
            || spsr & 0xf != 0
            || writer.expected_pid() != pid
            || writer.next_pid() != pid
            || local_return_revision
                .is_some_and(|baseline| baseline == 0 || writer.planned_revision() <= baseline)
        {
            return None;
        }
        Some(Self { writer })
    }

    /// The caller still holds the same context payload mutex. Publish the
    /// result before the revision, then let the exact wait owner unblock it.
    pub(crate) fn commit(self, registers: &mut [u64; 32], value: u64) {
        registers[0] = value;
        self.writer.commit();
    }
}

/// An interrupted syscall was saved before invoking any owned completion.
/// Only a later, exact saved-context revision can replace that live frame.
/// Readiness and a selector's failed save cannot manufacture this receipt.
pub(crate) struct BlockedReturnContextV1 {
    pid: u32,
    saved_revision: u64,
}

impl BlockedReturnContextV1 {
    pub(crate) fn new(pid: u32, saved_revision: u64) -> Option<Self> {
        (pid != 0 && saved_revision != 0).then_some(Self {
            pid,
            saved_revision,
        })
    }

    pub(crate) fn restore_completed<const SLOTS: usize>(
        self,
        current_pid: Option<u32>,
        completion: &ContextSnapshotRevisionPinV1<'_, SLOTS>,
        restore: impl FnOnce(),
    ) -> Result<(), Self> {
        if current_pid != Some(self.pid)
            || completion.pid() != self.pid
            || completion.revision() <= self.saved_revision
            || !completion.revalidate()
        {
            return Err(self);
        }
        restore();
        Ok(())
    }
}

impl<const SLOTS: usize> ContextSnapshotRevisionLedgerV1<SLOTS> {
    pub(crate) const fn new() -> Self {
        Self {
            slots: [const { ContextSnapshotRevisionSlotV1::new() }; SLOTS],
        }
    }

    /// Acquire saved payload and revision in the ordinary writer order. Only
    /// an actual busy mutex or reader/writer conflict can retain the image.
    pub(crate) fn prepare_image_write<'a, T>(
        &'a self,
        payloads: &'a crate::sync::Mutex<[T; SLOTS]>,
        index: usize,
        pid: u32,
        valid: impl FnOnce(&T) -> bool,
    ) -> Result<
        (
            crate::sync::MutexGuard<'a, [T; SLOTS]>,
            ContextSnapshotRevisionWriterV1<'a, SLOTS>,
        ),
        ContextImagePrepareError,
    > {
        let slot = self
            .slots
            .get(index)
            .ok_or(ContextImagePrepareError::Rejected)?;
        if pid == 0 || slot.pid.load(Ordering::Acquire) != pid {
            return Err(ContextImagePrepareError::Rejected);
        }
        let payloads = payloads
            .try_lock()
            .ok_or(ContextImagePrepareError::TableContended)?;
        if !valid(&payloads[index]) {
            return Err(ContextImagePrepareError::Rejected);
        }
        let writer = self
            .begin_write(index, pid, pid)
            .map_err(|error| match error {
                ContextSnapshotRevisionErrorV1::WriterOrReaderConflict => {
                    ContextImagePrepareError::RevisionContended
                }
                _ => ContextImagePrepareError::Rejected,
            })?;
        Ok((payloads, writer))
    }

    pub(crate) fn begin_write(
        &self,
        index: usize,
        expected_pid: u32,
        next_pid: u32,
    ) -> Result<ContextSnapshotRevisionWriterV1<'_, SLOTS>, ContextSnapshotRevisionErrorV1> {
        let slot = self
            .slots
            .get(index)
            .ok_or(ContextSnapshotRevisionErrorV1::SlotOutOfRange)?;
        if (expected_pid == 0 && next_pid == 0)
            || (expected_pid != 0 && next_pid != 0 && expected_pid != next_pid)
        {
            return Err(ContextSnapshotRevisionErrorV1::InvalidTransition);
        }
        if slot.pid.load(Ordering::Acquire) != expected_pid {
            return Err(ContextSnapshotRevisionErrorV1::IdentityMismatch);
        }
        slot.control
            .compare_exchange(0, CONTEXT_WRITER, Ordering::AcqRel, Ordering::Acquire)
            .map_err(|_| ContextSnapshotRevisionErrorV1::WriterOrReaderConflict)?;
        if slot.pid.load(Ordering::Acquire) != expected_pid {
            slot.control.store(0, Ordering::Release);
            return Err(ContextSnapshotRevisionErrorV1::IdentityMismatch);
        }
        let revision = slot.revision.load(Ordering::Acquire);
        let Some(next_revision) = revision.checked_add(1).filter(|next| *next != 0) else {
            slot.control.store(0, Ordering::Release);
            return Err(ContextSnapshotRevisionErrorV1::RevisionExhausted);
        };
        Ok(ContextSnapshotRevisionWriterV1 {
            ledger: self,
            index,
            expected_pid,
            next_pid,
            next_revision,
            active: true,
        })
    }

    pub(crate) fn pin_exact(
        &self,
        index: usize,
        pid: u32,
    ) -> Result<ContextSnapshotRevisionPinV1<'_, SLOTS>, ContextSnapshotRevisionErrorV1> {
        if pid == 0 {
            return Err(ContextSnapshotRevisionErrorV1::InvalidPid);
        }
        let slot = self
            .slots
            .get(index)
            .ok_or(ContextSnapshotRevisionErrorV1::SlotOutOfRange)?;
        let revision = slot.revision.load(Ordering::Acquire);
        if revision == 0 || slot.pid.load(Ordering::Acquire) != pid {
            return Err(ContextSnapshotRevisionErrorV1::IdentityMismatch);
        }
        slot.control
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |current| {
                (current & CONTEXT_WRITER == 0
                    && current & CONTEXT_READER_MASK != CONTEXT_READER_MASK)
                    .then_some(current + 1)
            })
            .map_err(|current| {
                if current & CONTEXT_WRITER != 0 {
                    ContextSnapshotRevisionErrorV1::WriterOrReaderConflict
                } else {
                    ContextSnapshotRevisionErrorV1::ReaderCountExhausted
                }
            })?;
        if slot.pid.load(Ordering::Acquire) != pid
            || slot.revision.load(Ordering::Acquire) != revision
        {
            slot.control.fetch_sub(1, Ordering::Release);
            return Err(ContextSnapshotRevisionErrorV1::IdentityMismatch);
        }
        Ok(ContextSnapshotRevisionPinV1 {
            ledger: self,
            index,
            pid,
            revision,
            active: true,
        })
    }

    #[cfg(test)]
    fn observe(&self, index: usize) -> Option<(u32, u64, u64)> {
        let slot = self.slots.get(index)?;
        Some((
            slot.pid.load(Ordering::Acquire),
            slot.revision.load(Ordering::Acquire),
            slot.control.load(Ordering::Acquire),
        ))
    }

    #[cfg(test)]
    fn force_revision(&self, index: usize, revision: u64) {
        self.slots[index]
            .revision
            .store(revision, Ordering::Release);
    }

    #[cfg(test)]
    pub(crate) fn is_current(&self, index: usize, pid: u32, revision: u64) -> bool {
        if pid == 0 || revision == 0 {
            return false;
        }
        self.pin_exact(index, pid)
            .is_ok_and(|pin| pin.revision() == revision && pin.revalidate())
    }
}

impl<const SLOTS: usize> ContextSnapshotRevisionWriterV1<'_, SLOTS> {
    pub(crate) const fn expected_pid(&self) -> u32 {
        self.expected_pid
    }

    pub(crate) const fn next_pid(&self) -> u32 {
        self.next_pid
    }

    pub(crate) const fn planned_revision(&self) -> u64 {
        self.next_revision
    }

    /// Publish the revision only after the saved-context payload mutation has
    /// completed under the context mutex.
    pub(crate) fn commit(mut self) {
        let slot = &self.ledger.slots[self.index];
        slot.pid.store(self.next_pid, Ordering::Release);
        slot.revision.store(self.next_revision, Ordering::Release);
        slot.control.store(0, Ordering::Release);
        self.active = false;
    }
}

impl<const SLOTS: usize> Drop for ContextSnapshotRevisionWriterV1<'_, SLOTS> {
    fn drop(&mut self) {
        if self.active {
            self.ledger.slots[self.index]
                .control
                .store(0, Ordering::Release);
            self.active = false;
        }
    }
}

impl<const SLOTS: usize> ContextSnapshotRevisionPinV1<'_, SLOTS> {
    pub(crate) const fn pid(&self) -> u32 {
        self.pid
    }

    pub(crate) const fn revision(&self) -> u64 {
        self.revision
    }

    pub(crate) fn revalidate(&self) -> bool {
        self.active
            && self.ledger.slots[self.index].pid.load(Ordering::Acquire) == self.pid
            && self.ledger.slots[self.index]
                .revision
                .load(Ordering::Acquire)
                == self.revision
    }
}

impl<const SLOTS: usize> Drop for ContextSnapshotRevisionPinV1<'_, SLOTS> {
    fn drop(&mut self) {
        if self.active {
            self.ledger.slots[self.index]
                .control
                .fetch_sub(1, Ordering::Release);
            self.active = false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn image_revision_plan_remains_private_until_payload_commit_and_abort_preserves_old() {
        let ledger = ContextSnapshotRevisionLedgerV1::<2>::new();
        ledger.begin_write(1, 0, 0x1001).unwrap().commit();
        let old = ledger.slots[1].revision.load(Ordering::Acquire);
        let pin = ledger.pin_exact(1, 0x1001).unwrap();
        assert!(ledger.begin_write(1, 0x1001, 0x1001).is_err());
        drop(pin);
        let writer = ledger.begin_write(1, 0x1001, 0x1001).unwrap();
        assert!(writer.planned_revision() > old);
        assert!(ledger.pin_exact(1, 0x1001).is_err());
        drop(writer);
        assert!(ledger.is_current(1, 0x1001, old));
    }

    #[test]
    fn failed_or_stale_writer_drop_cannot_publish_a_revision() {
        let ledger = ContextSnapshotRevisionLedgerV1::<2>::new();
        ledger.begin_write(1, 0, 0x1001).unwrap().commit();
        let writer = ledger.begin_write(1, 0x1001, 0).unwrap();
        drop(writer);
        assert_eq!(ledger.observe(1), Some((0x1001, 1, 0)));
        assert_eq!(
            ledger.begin_write(1, 0x2001, 0).err(),
            Some(ContextSnapshotRevisionErrorV1::IdentityMismatch)
        );
        assert_eq!(ledger.observe(1), Some((0x1001, 1, 0)));
    }

    #[test]
    fn revision_exhaustion_is_typed_and_fail_closed() {
        let ledger = ContextSnapshotRevisionLedgerV1::<1>::new();
        ledger.begin_write(0, 0, 0x1001).unwrap().commit();
        ledger.force_revision(0, u64::MAX);
        assert_eq!(
            ledger.begin_write(0, 0x1001, 0x1001).err(),
            Some(ContextSnapshotRevisionErrorV1::RevisionExhausted)
        );
        assert_eq!(ledger.observe(0), Some((0x1001, u64::MAX, 0)));
    }

    #[test]
    fn direct_generation_substitution_is_rejected() {
        let ledger = ContextSnapshotRevisionLedgerV1::<1>::new();
        ledger.begin_write(0, 0, 0x1001).unwrap().commit();
        assert_eq!(
            ledger.begin_write(0, 0x1001, 0x2001).err(),
            Some(ContextSnapshotRevisionErrorV1::InvalidTransition)
        );
    }
}
