//! Lock-free address-space identity mirror for execution safe points.
//!
//! Each adapter serializes writers under its owning lifecycle boundary:
//! ProcTable for the universal process identity, or MappingLease for an
//! optional leased identity. Revision/incarnation is published last and
//! cleared first, so readers never combine a root from one address-space
//! lifetime with another lifetime's generation.

use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

pub struct ExecutionAddressIdentityMirrorV1<const SLOTS: usize> {
    pids: [AtomicU32; SLOTS],
    roots: [AtomicU64; SLOTS],
    incarnations: [AtomicU64; SLOTS],
    controls: [AtomicU64; SLOTS],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ExactWriteRefusal {
    IdentityChanged,
    ReadersActive,
    WriterActive,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ExactPinRefusal {
    IdentityChanged,
    WriterActive,
    PinLimit,
}

const IDENTITY_WRITER: u64 = 1 << 63;
const IDENTITY_PIN_MASK: u64 = IDENTITY_WRITER - 1;

#[cfg_attr(
    not(test),
    allow(
        dead_code,
        reason = "specialized Proc and MappingLease adapters own production pin paths"
    )
)]
pub struct ExecutionAddressIdentityPinV1<'a, const SLOTS: usize> {
    mirror: &'a ExecutionAddressIdentityMirrorV1<SLOTS>,
    index: usize,
    pid: u32,
    root: u64,
    incarnation: u64,
    active: bool,
}

pub struct ExecutionAddressIdentityWriteGuardV1<'a, const SLOTS: usize> {
    mirror: &'a ExecutionAddressIdentityMirrorV1<SLOTS>,
    index: usize,
    expectation: ExecutionAddressIdentityWriteExpectationV1,
    active: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ExecutionAddressIdentityWriteExpectationV1 {
    Empty,
    Exact {
        pid: u32,
        root: u64,
        incarnation: u64,
    },
}

impl<const SLOTS: usize> Drop for ExecutionAddressIdentityWriteGuardV1<'_, SLOTS> {
    fn drop(&mut self) {
        if self.active {
            self.mirror.controls[self.index].store(0, Ordering::Release);
            self.active = false;
        }
    }
}

#[cfg_attr(
    not(test),
    allow(
        dead_code,
        reason = "specialized Proc and MappingLease adapters own production pin paths"
    )
)]
impl<'a, const SLOTS: usize> ExecutionAddressIdentityPinV1<'a, SLOTS> {
    pub const fn pid(&self) -> u32 {
        self.pid
    }

    pub const fn root(&self) -> u64 {
        self.root
    }

    pub const fn incarnation(&self) -> u64 {
        self.incarnation
    }

    pub fn revalidate(&self) -> bool {
        self.active
            && self.mirror.observe_exact(self.index, self.pid)
                == Some((self.root, self.incarnation))
    }

    /// Borrow only the three actual observation cells while this exact pin
    /// owns the identity. The caller cannot publish or retain another pin by
    /// copying their addresses; the existing writer still invalidates the
    /// revision first and publishes it last.
    #[cfg(any(test, target_arch = "aarch64"))]
    pub(crate) fn observation_cells_exact(&self) -> Option<(&AtomicU32, &AtomicU64, &AtomicU64)> {
        self.revalidate().then(|| {
            (
                &self.mirror.pids[self.index],
                &self.mirror.roots[self.index],
                &self.mirror.incarnations[self.index],
            )
        })
    }

    /// Explicit exact release for no-return compositors. Failure preserves the
    /// owner so the caller can quarantine rather than silently losing a pin.
    pub fn release_exact(mut self) -> Result<(), Self> {
        if !self.revalidate() {
            return Err(self);
        }
        let control = &self.mirror.controls[self.index];
        if control
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |current| {
                (current != 0 && current & IDENTITY_WRITER == 0).then_some(current - 1)
            })
            .is_err()
        {
            return Err(self);
        }
        self.active = false;
        Ok(())
    }

    /// Atomically transfer the sole exact reader pin into exclusive writer
    /// authority. A second pin or any writer makes the transfer fail without
    /// releasing this pin.
    pub fn try_upgrade_to_writer(
        mut self,
    ) -> Result<ExecutionAddressIdentityWriteGuardV1<'a, SLOTS>, Self> {
        if !self.revalidate() {
            return Err(self);
        }
        if self.mirror.controls[self.index]
            .compare_exchange(1, IDENTITY_WRITER, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return Err(self);
        }
        self.active = false;
        Ok(ExecutionAddressIdentityWriteGuardV1 {
            mirror: self.mirror,
            index: self.index,
            expectation: ExecutionAddressIdentityWriteExpectationV1::Exact {
                pid: self.pid,
                root: self.root,
                incarnation: self.incarnation,
            },
            active: true,
        })
    }
}

impl<const SLOTS: usize> ExecutionAddressIdentityWriteGuardV1<'_, SLOTS> {
    pub const fn index(&self) -> usize {
        self.index
    }

    pub fn is_bound_exact(&self, pid: u32, root: u64, incarnation: u64) -> bool {
        self.active
            && self.expectation
                == ExecutionAddressIdentityWriteExpectationV1::Exact {
                    pid,
                    root,
                    incarnation,
                }
            && self.mirror.observe_exact(self.index, pid) == Some((root, incarnation))
    }

    pub fn is_bound_empty(&self) -> bool {
        self.active
            && self.expectation == ExecutionAddressIdentityWriteExpectationV1::Empty
            && self.mirror.observe(self.index).is_none()
    }
}

impl<const SLOTS: usize> Drop for ExecutionAddressIdentityPinV1<'_, SLOTS> {
    fn drop(&mut self) {
        if self.active {
            self.mirror.controls[self.index].fetch_sub(1, Ordering::Release);
            self.active = false;
        }
    }
}

impl<const SLOTS: usize> ExecutionAddressIdentityMirrorV1<SLOTS> {
    /// Read-only layout description, evaluated by this target's compiler.
    /// It exposes no identity, pin, write, notification or policy authority.
    pub const fn observation_layout_bytes_v1() -> [u8; 96] {
        let mut bytes = [0u8; 96];
        let magic = *b"KAEIDL01";
        let mut i = 0;
        while i < 8 {
            bytes[i] = magic[i];
            i += 1;
        }
        bytes[8] = 1;
        bytes[10] = 96;
        let slots = (SLOTS as u32).to_le_bytes();
        i = 0;
        while i < 4 {
            bytes[12 + i] = slots[i];
            i += 1;
        }
        let words = [
            core::mem::size_of::<Self>() as u64,
            core::mem::offset_of!(Self, pids) as u64,
            core::mem::offset_of!(Self, roots) as u64,
            core::mem::offset_of!(Self, incarnations) as u64,
            core::mem::offset_of!(Self, controls) as u64,
            core::mem::size_of::<AtomicU32>() as u64,
            core::mem::size_of::<AtomicU64>() as u64,
            IDENTITY_WRITER,
        ];
        i = 0;
        while i < words.len() {
            let encoded = words[i].to_le_bytes();
            let mut j = 0;
            while j < 8 {
                bytes[16 + i * 8 + j] = encoded[j];
                j += 1;
            }
            i += 1;
        }
        bytes
    }

    pub const fn new() -> Self {
        Self {
            pids: [const { AtomicU32::new(0) }; SLOTS],
            roots: [const { AtomicU64::new(0) }; SLOTS],
            incarnations: [const { AtomicU64::new(0) }; SLOTS],
            controls: [const { AtomicU64::new(0) }; SLOTS],
        }
    }

    #[cfg(test)]
    pub fn publish(&self, index: usize, pid: u32, root: u64, incarnation: u64) -> bool {
        let Some(mut writer) = self.claim_write_empty(index) else {
            return false;
        };
        self.publish_claimed(&mut writer, pid, root, incarnation)
    }

    pub fn publish_claimed(
        &self,
        writer: &mut ExecutionAddressIdentityWriteGuardV1<'_, SLOTS>,
        pid: u32,
        root: u64,
        incarnation: u64,
    ) -> bool {
        let index = writer.index;
        let expectation_valid = match writer.expectation {
            ExecutionAddressIdentityWriteExpectationV1::Empty => self.observe(index).is_none(),
            ExecutionAddressIdentityWriteExpectationV1::Exact {
                pid: expected_pid,
                root: expected_root,
                incarnation: expected_incarnation,
            } => {
                expected_pid == pid
                    && expected_root == root
                    && expected_incarnation == incarnation
                    && self.observe_exact(index, pid) == Some((root, incarnation))
            }
        };
        if !writer.active || !core::ptr::eq(writer.mirror, self) || !expectation_valid {
            return false;
        }
        let Some((pid_slot, (root_slot, incarnation_slot))) = self
            .pids
            .get(index)
            .zip(self.roots.get(index).zip(self.incarnations.get(index)))
        else {
            return false;
        };
        if pid == 0 || root == 0 || incarnation == 0 {
            return false;
        }
        // Invalidate the prior identity before changing either payload field.
        // A reader can therefore observe old, unavailable, or new state, but
        // never new root/PID combined with the prior incarnation.
        incarnation_slot.store(0, Ordering::Release);
        root_slot.store(root, Ordering::Release);
        pid_slot.store(pid, Ordering::Release);
        incarnation_slot.store(incarnation, Ordering::Release);
        writer.expectation = ExecutionAddressIdentityWriteExpectationV1::Exact {
            pid,
            root,
            incarnation,
        };
        true
    }

    #[cfg(test)]
    pub fn clear(&self, index: usize, pid: u32) -> bool {
        let Some((root, incarnation)) = self.observe_exact(index, pid) else {
            return false;
        };
        let Some(mut writer) = self.claim_write_exact(index, pid, root, incarnation) else {
            return false;
        };
        self.clear_claimed(&mut writer, pid)
    }

    pub fn clear_claimed(
        &self,
        writer: &mut ExecutionAddressIdentityWriteGuardV1<'_, SLOTS>,
        pid: u32,
    ) -> bool {
        let index = writer.index;
        if !writer.active || !core::ptr::eq(writer.mirror, self) {
            return false;
        }
        let Some((pid_slot, (root_slot, incarnation_slot))) = self
            .pids
            .get(index)
            .zip(self.roots.get(index).zip(self.incarnations.get(index)))
        else {
            return false;
        };
        let root = root_slot.load(Ordering::Acquire);
        let incarnation = incarnation_slot.load(Ordering::Acquire);
        if pid == 0
            || pid_slot.load(Ordering::Acquire) != pid
            || writer.expectation
                != (ExecutionAddressIdentityWriteExpectationV1::Exact {
                    pid,
                    root,
                    incarnation,
                })
            || root == 0
            || incarnation == 0
        {
            return false;
        }
        incarnation_slot.store(0, Ordering::Release);
        root_slot.store(0, Ordering::Release);
        pid_slot.store(0, Ordering::Release);
        writer.expectation = ExecutionAddressIdentityWriteExpectationV1::Empty;
        true
    }

    pub fn observe(&self, index: usize) -> Option<(u32, u64, u64)> {
        let (pid_slot, (root_slot, incarnation_slot)) = self
            .pids
            .get(index)
            .zip(self.roots.get(index).zip(self.incarnations.get(index)))?;
        let before = incarnation_slot.load(Ordering::Acquire);
        if before == 0 {
            return None;
        }
        let pid = pid_slot.load(Ordering::Acquire);
        let root = root_slot.load(Ordering::Acquire);
        let after = incarnation_slot.load(Ordering::Acquire);
        (pid != 0 && root != 0 && before == after).then_some((pid, root, after))
    }

    pub fn observe_exact(&self, index: usize, pid: u32) -> Option<(u64, u64)> {
        let (observed_pid, root, incarnation) = self.observe(index)?;
        (pid != 0 && observed_pid == pid).then_some((root, incarnation))
    }

    #[cfg_attr(
        not(test),
        allow(
            dead_code,
            reason = "specialized Proc and MappingLease adapters own production pin paths"
        )
    )]
    pub fn pin_exact(
        &self,
        index: usize,
        pid: u32,
        root: u64,
        incarnation: u64,
    ) -> Option<ExecutionAddressIdentityPinV1<'_, SLOTS>> {
        self.try_pin_exact(index, pid, root, incarnation).ok()
    }

    pub(crate) fn try_pin_exact(
        &self,
        index: usize,
        pid: u32,
        root: u64,
        incarnation: u64,
    ) -> Result<ExecutionAddressIdentityPinV1<'_, SLOTS>, ExactPinRefusal> {
        let still_exact = || self.observe_exact(index, pid) == Some((root, incarnation));
        if !still_exact() {
            return Err(ExactPinRefusal::IdentityChanged);
        }
        let control = &self.controls[index];
        if let Err(observed) =
            control.fetch_update(Ordering::AcqRel, Ordering::Acquire, |current| {
                (current < IDENTITY_PIN_MASK).then(|| current + 1)
            })
        {
            // Only an actual writer on the same observed tuple can defer
            // dispatch. No permission survives a refused reader acquisition.
            return Err(if !still_exact() {
                ExactPinRefusal::IdentityChanged
            } else if observed == IDENTITY_WRITER {
                ExactPinRefusal::WriterActive
            } else {
                ExactPinRefusal::PinLimit
            });
        }
        if !still_exact() {
            control.fetch_sub(1, Ordering::Release);
            return Err(ExactPinRefusal::IdentityChanged);
        }
        Ok(ExecutionAddressIdentityPinV1 {
            mirror: self,
            index,
            pid,
            root,
            incarnation,
            active: true,
        })
    }

    pub fn claim_write_empty(
        &self,
        index: usize,
    ) -> Option<ExecutionAddressIdentityWriteGuardV1<'_, SLOTS>> {
        if self.observe(index).is_some() {
            return None;
        }
        let control = self.controls.get(index)?;
        control
            .compare_exchange(0, IDENTITY_WRITER, Ordering::AcqRel, Ordering::Acquire)
            .ok()?;
        if self.observe(index).is_some() {
            control.store(0, Ordering::Release);
            return None;
        }
        Some(ExecutionAddressIdentityWriteGuardV1 {
            mirror: self,
            index,
            expectation: ExecutionAddressIdentityWriteExpectationV1::Empty,
            active: true,
        })
    }

    pub fn claim_write_exact(
        &self,
        index: usize,
        pid: u32,
        root: u64,
        incarnation: u64,
    ) -> Option<ExecutionAddressIdentityWriteGuardV1<'_, SLOTS>> {
        self.try_claim_write_exact(index, pid, root, incarnation)
            .ok()
    }

    pub(crate) fn try_claim_write_exact(
        &self,
        index: usize,
        pid: u32,
        root: u64,
        incarnation: u64,
    ) -> Result<ExecutionAddressIdentityWriteGuardV1<'_, SLOTS>, ExactWriteRefusal> {
        if self.observe_exact(index, pid) != Some((root, incarnation)) {
            return Err(ExactWriteRefusal::IdentityChanged);
        }
        let control = self
            .controls
            .get(index)
            .ok_or(ExactWriteRefusal::IdentityChanged)?;
        if let Err(observed) =
            control.compare_exchange(0, IDENTITY_WRITER, Ordering::AcqRel, Ordering::Acquire)
        {
            return Err(
                if self.observe_exact(index, pid) != Some((root, incarnation)) {
                    ExactWriteRefusal::IdentityChanged
                } else if observed & IDENTITY_WRITER != 0 {
                    ExactWriteRefusal::WriterActive
                } else {
                    ExactWriteRefusal::ReadersActive
                },
            );
        }
        if self.observe_exact(index, pid) != Some((root, incarnation)) {
            control.store(0, Ordering::Release);
            return Err(ExactWriteRefusal::IdentityChanged);
        }
        Ok(ExecutionAddressIdentityWriteGuardV1 {
            mirror: self,
            index,
            expectation: ExecutionAddressIdentityWriteExpectationV1::Exact {
                pid,
                root,
                incarnation,
            },
            active: true,
        })
    }
}

impl<const SLOTS: usize> Default for ExecutionAddressIdentityMirrorV1<SLOTS> {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn static_layout_descriptor_addresses_the_actual_private_cells() {
        let descriptor = ExecutionAddressIdentityMirrorV1::<4>::observation_layout_bytes_v1();
        assert_eq!(&descriptor[..8], b"KAEIDL01");
        let word = |o| u64::from_le_bytes(descriptor[o..o + 8].try_into().unwrap());
        let mirror = ExecutionAddressIdentityMirrorV1::<4>::new();
        assert_eq!(word(16), core::mem::size_of_val(&mirror) as u64);
        assert!(mirror.publish(1, 0x1001, 0x4000, 7));
        let base = core::ptr::addr_of!(mirror).cast::<u8>();
        let pid = unsafe { &*base.add(word(24) as usize + 4).cast::<AtomicU32>() };
        let root = unsafe { &*base.add(word(32) as usize + 8).cast::<AtomicU64>() };
        let revision = unsafe { &*base.add(word(40) as usize + 8).cast::<AtomicU64>() };
        assert_eq!(pid.load(Ordering::Acquire), 0x1001);
        assert_eq!(root.load(Ordering::Acquire), 0x4000);
        assert_eq!(revision.load(Ordering::Acquire), 7);
        let pin = mirror.pin_exact(1, 0x1001, 0x4000, 7).unwrap();
        assert_eq!(
            (pin.pid(), pin.root(), pin.incarnation()),
            (0x1001, 0x4000, 7)
        );
        assert!(pin.release_exact().is_ok());
        let writer = mirror.claim_write_exact(1, 0x1001, 0x4000, 7).unwrap();
        assert_eq!(writer.index(), 1);
        drop(writer);
        assert_eq!(word(56), 4);
        assert_eq!(word(64), 8);
        assert_eq!(word(72), 1u64 << 63);
        assert!(descriptor[80..].iter().all(|v| *v == 0));
    }

    #[test]
    fn self_exit_does_not_hold_target_and_predecessor_address_pins() {
        let mirror = ExecutionAddressIdentityMirrorV1::<2>::new();
        assert!(mirror.publish(1, 0x1001, 0x4000, 7));
        let target = mirror.pin_exact(1, 0x1001, 0x4000, 7).unwrap();
        let predecessor = mirror.pin_exact(1, 0x1001, 0x4000, 7).unwrap();
        assert!(mirror.claim_write_exact(1, 0x1001, 0x4000, 7).is_none());
        drop(target);
        assert!(mirror.claim_write_exact(1, 0x1001, 0x4000, 7).is_none());
        drop(predecessor);
        let writer = mirror.claim_write_exact(1, 0x1001, 0x4000, 7).unwrap();
        assert!(writer.is_bound_exact(0x1001, 0x4000, 7));
        for number in [93, 94] {
            let exit_call = abi::linux_entry::Call::select(number, Some(0x1001)).unwrap();
            assert_eq!(
                exit_call.address_scope(0, |_| panic!("exit pinned the retiring identity")),
                None::<()>
            );
        }
    }

    #[test]
    fn a_reader_defers_only_for_a_writer_on_the_same_identity() {
        let mirror = ExecutionAddressIdentityMirrorV1::<2>::new();
        assert!(mirror.publish(1, 0x1001, 0x4000, 7));
        let writer = mirror.claim_write_exact(1, 0x1001, 0x4000, 7).unwrap();
        let refused = |pid, root, rev| mirror.try_pin_exact(1, pid, root, rev).err();
        assert_eq!(
            refused(0x1001, 0x4000, 7),
            Some(ExactPinRefusal::WriterActive)
        );
        for (pid, root, rev) in [
            (0x2001, 0x4000, 7),
            (0x1001, 0x5000, 7),
            (0x1001, 0x4000, 8),
        ] {
            assert_eq!(
                refused(pid, root, rev),
                Some(ExactPinRefusal::IdentityChanged)
            );
        }
        drop(writer);
        assert!(
            mirror
                .try_pin_exact(1, 0x1001, 0x4000, 7)
                .unwrap()
                .revalidate()
        );
        assert_eq!(mirror.controls[1].load(Ordering::Acquire), 0);
        mirror.controls[1].store(IDENTITY_PIN_MASK, Ordering::Release);
        assert_eq!(refused(0x1001, 0x4000, 7), Some(ExactPinRefusal::PinLimit));
        assert_eq!(
            mirror.controls[1].load(Ordering::Acquire),
            IDENTITY_PIN_MASK
        );
    }

    #[test]
    fn observation_borrows_actual_cells_only_from_a_current_exact_pin() {
        let mirror = ExecutionAddressIdentityMirrorV1::<2>::new();
        assert!(mirror.publish(1, 0x1001, 0x4000, 7));
        let pin = mirror.pin_exact(1, 0x1001, 0x4000, 7).unwrap();
        let (pid, root, revision) = pin.observation_cells_exact().unwrap();
        assert!(core::ptr::eq(pid, &mirror.pids[1]));
        assert!(core::ptr::eq(root, &mirror.roots[1]));
        assert!(core::ptr::eq(revision, &mirror.incarnations[1]));
        assert_eq!(pid.load(Ordering::Acquire), 0x1001);
        assert_eq!(root.load(Ordering::Acquire), 0x4000);
        assert_eq!(revision.load(Ordering::Acquire), 7);
        assert!(mirror.pin_exact(1, 0x2001, 0x4000, 7).is_none());
        assert!(mirror.claim_write_exact(1, 0x1001, 0x4000, 7).is_none());
        // Simulate an invalidation/invariant loss: the accessor must not
        // export remembered values from the pin after the mirror is stale.
        mirror.incarnations[1].store(0, Ordering::Release);
        assert!(pin.observation_cells_exact().is_none());
    }

    #[test]
    fn mirror_binds_root_and_incarnation_without_locks() {
        let mirror = ExecutionAddressIdentityMirrorV1::<4>::new();
        let first_pid = 0x1001;
        let next_pid = 0x2001;
        assert_eq!(mirror.observe_exact(1, first_pid), None);
        assert!(!mirror.publish(4, first_pid, 0x4000, 1));
        assert!(!mirror.publish(1, 0, 0x4000, 1));
        assert!(!mirror.publish(1, first_pid, 0, 1));
        assert!(!mirror.publish(1, first_pid, 0x4000, 0));
        assert!(mirror.publish(1, first_pid, 0x4000, 7));
        assert_eq!(mirror.observe_exact(1, first_pid), Some((0x4000, 7)));
        let writer = mirror.claim_write_exact(1, first_pid, 0x4000, 7).unwrap();
        assert!(mirror.pin_exact(1, first_pid, 0x4000, 7).is_none());
        drop(writer);
        let pin = mirror.pin_exact(1, first_pid, 0x4000, 7).unwrap();
        assert!(pin.revalidate());
        assert!(mirror.claim_write_exact(1, first_pid, 0x4000, 7).is_none());
        assert!(!mirror.clear(1, first_pid));
        assert!(!mirror.publish(1, next_pid, 0x8000, 8));
        drop(pin);
        assert_eq!(mirror.observe_exact(1, next_pid), None);
        assert!(!mirror.clear(1, next_pid));
        assert_eq!(mirror.observe_exact(1, first_pid), Some((0x4000, 7)));
        assert!(mirror.clear(1, first_pid));
        assert!(mirror.publish(1, next_pid, 0x8000, 8));
        assert_eq!(mirror.observe_exact(1, next_pid), Some((0x8000, 8)));
        assert!(!mirror.clear(1, first_pid));
        assert!(mirror.clear(1, next_pid));
        assert_eq!(mirror.observe(1), None);
    }

    #[test]
    fn exact_pin_upgrades_only_when_it_is_the_sole_reader() {
        let mirror = ExecutionAddressIdentityMirrorV1::<2>::new();
        assert!(mirror.publish(1, 0x1001, 0x4000, 7));
        let first = mirror.pin_exact(1, 0x1001, 0x4000, 7).unwrap();
        let second = mirror.pin_exact(1, 0x1001, 0x4000, 7).unwrap();
        let first = match first.try_upgrade_to_writer() {
            Ok(_) => panic!("multiple pins must block writer upgrade"),
            Err(pin) => pin,
        };
        assert!(first.revalidate());
        drop(second);
        let writer = match first.try_upgrade_to_writer() {
            Ok(writer) => writer,
            Err(_) => panic!("sole exact pin must upgrade to writer"),
        };
        assert!(writer.is_bound_exact(0x1001, 0x4000, 7));
        assert!(mirror.pin_exact(1, 0x1001, 0x4000, 7).is_none());
        assert!(mirror.claim_write_exact(1, 0x1001, 0x4000, 7).is_none());
        drop(writer);
        assert!(mirror.claim_write_exact(1, 0x1001, 0x4000, 7).is_some());
    }

    #[test]
    fn empty_and_exact_writer_claims_reject_split_brain_state() {
        let mirror = ExecutionAddressIdentityMirrorV1::<2>::new();
        let mut empty = mirror.claim_write_empty(1).unwrap();
        assert!(empty.is_bound_empty());
        assert!(mirror.publish_claimed(&mut empty, 0x1001, 0x4000, 7));
        drop(empty);
        assert!(mirror.claim_write_empty(1).is_none());
        assert!(mirror.claim_write_exact(1, 0x1001, 0x4000, 8).is_none());
        let exact = mirror.claim_write_exact(1, 0x1001, 0x4000, 7).unwrap();
        assert!(exact.is_bound_exact(0x1001, 0x4000, 7));
    }
}
