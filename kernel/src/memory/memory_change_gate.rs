//! Serialize mapping changes while retaining the exact execution address.
use crate::sync::{Mutex, MutexGuard};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct MemoryChangeIdentityV1 {
    pub(crate) owner: u32,
    pub(crate) root: u64,
    pub(crate) revision: u64,
}

pub(crate) struct MemoryChangeGatesV1<const N: usize> {
    slots: [Mutex<()>; N],
}
pub(crate) struct MemoryChangeGuardV1<'a> {
    identity: MemoryChangeIdentityV1,
    _gate: MutexGuard<'a, ()>,
}
pub(crate) struct RetainedMemoryChangeGuardV1<'a, P> {
    // Rust drops fields in declaration order: every pin precedes gate release.
    pins: P,
    gate: MemoryChangeGuardV1<'a>,
}

impl<const N: usize> MemoryChangeGatesV1<N> {
    pub(crate) const fn new() -> Self {
        Self {
            slots: [const { Mutex::new(()) }; N],
        }
    }
    pub(crate) fn acquire(
        &self,
        mut observe: impl FnMut() -> Option<MemoryChangeIdentityV1>,
    ) -> Option<MemoryChangeGuardV1<'_>> {
        let identity = observe()?;
        if !abi::proc::exact_pid_identity_is_valid_v1(identity.owner)
            || identity.root == 0
            || identity.root % 4096 != 0
            || identity.revision == 0
        {
            return None;
        }
        let slot = self.slots.get(abi::proc::pid_slot_v1(identity.owner))?;
        // No identity pin or inner lock may be held while waiting for this gate.
        let gate = slot.lock();
        (observe() == Some(identity)).then_some(MemoryChangeGuardV1 {
            identity,
            _gate: gate,
        })
    }
}

impl<'a> MemoryChangeGuardV1<'a> {
    pub(crate) fn identity(&self) -> MemoryChangeIdentityV1 {
        self.identity
    }
    pub(crate) fn try_retain<P>(
        self,
        pin: impl FnOnce() -> Option<P>,
        observe: impl FnOnce() -> Option<MemoryChangeIdentityV1>,
    ) -> Option<RetainedMemoryChangeGuardV1<'a, P>> {
        let pins = pin()?;
        if observe() != Some(self.identity) {
            return None;
        }
        Some(RetainedMemoryChangeGuardV1 { pins, gate: self })
    }
}
impl<P> RetainedMemoryChangeGuardV1<'_, P> {
    pub(crate) fn identity(&self) -> MemoryChangeIdentityV1 {
        self.gate.identity
    }
    pub(crate) fn pins(&self) -> &P {
        &self.pins
    }
}

#[cfg(all(target_arch = "aarch64", target_os = "none"))]
mod active {
    use super::{MemoryChangeGatesV1, MemoryChangeIdentityV1, RetainedMemoryChangeGuardV1};

    static MEMORY_CHANGE_GATES: MemoryChangeGatesV1<{ crate::proc::MAX_ENVS }> =
        MemoryChangeGatesV1::new();

    pub(crate) type MemoryChangePins = (
        Option<crate::proc::execution_address_identity::ProcExecutionAddressIdentityPinV1>,
        crate::proc::execution_address_identity::ProcExecutionAddressIdentityPinV1,
    );
    pub(crate) type MemoryChangeGuard = RetainedMemoryChangeGuardV1<'static, MemoryChangePins>;

    fn current_identity(pid: u32) -> Option<MemoryChangeIdentityV1> {
        use crate::proc::execution_address_identity::proc_execution_address_identity_for_pid;
        let caller = proc_execution_address_identity_for_pid(pid)?;
        let owner_pid = crate::memory::proc_mem::shared_vm_owner_for_pid(pid);
        let owner = proc_execution_address_identity_for_pid(owner_pid)?;
        if caller.root != owner.root {
            return None;
        }
        Some(MemoryChangeIdentityV1 {
            owner: owner.pid,
            root: owner.root,
            revision: owner.address_revision,
        })
    }

    pub(crate) fn begin(pid: u32) -> Option<MemoryChangeGuard> {
        use crate::proc::execution_address_identity::{
            pin_proc_execution_address_identity_exact, proc_execution_address_identity_for_pid,
        };
        // Wait before acquiring an address pin or any resource or mapping lock.
        let gate = MEMORY_CHANGE_GATES.acquire(|| current_identity(pid))?;
        let expected = gate.identity();
        let held = gate.try_retain(
            || {
                let caller_identity = proc_execution_address_identity_for_pid(pid)?;
                if caller_identity.root != expected.root {
                    return None;
                }
                let caller = pin_proc_execution_address_identity_exact(caller_identity)?;
                let owner = if pid == expected.owner {
                    None
                } else {
                    let identity = proc_execution_address_identity_for_pid(expected.owner)?;
                    if identity.root != expected.root
                        || identity.address_revision != expected.revision
                    {
                        return None;
                    }
                    Some(pin_proc_execution_address_identity_exact(identity)?)
                };
                if !caller.revalidate() || owner.as_ref().is_some_and(|pin| !pin.revalidate()) {
                    return None;
                }
                Some((owner, caller))
            },
            || current_identity(pid),
        )?;
        let (owner, caller) = held.pins();
        if !caller.revalidate() || owner.as_ref().is_some_and(|pin| !pin.revalidate()) {
            return None;
        }
        Some(held)
    }
}

#[cfg(all(target_arch = "aarch64", target_os = "none"))]
pub(crate) use active::begin;

#[cfg(test)]
mod tests {
    use super::*;
    use core::sync::atomic::{AtomicUsize, Ordering};
    fn identity() -> MemoryChangeIdentityV1 {
        MemoryChangeIdentityV1 {
            owner: 4103,
            root: 0x400000,
            revision: 3,
        }
    }
    #[test]
    fn different_vm_slot_remains_available_and_same_slot_is_serialized() {
        let gates = MemoryChangeGatesV1::<16>::new();
        let id = identity();
        let held = gates.acquire(|| Some(id)).unwrap();
        assert!(gates.slots[7].try_lock().is_none());
        let other = gates
            .acquire(|| Some(MemoryChangeIdentityV1 { owner: 4104, ..id }))
            .unwrap();
        drop(other);
        drop(held);
        assert!(gates.slots[7].try_lock().is_some());
    }
    #[test]
    fn pid_reuse_root_revision_and_owner_switch_are_rejected_after_acquire() {
        let gates = MemoryChangeGatesV1::<16>::new();
        let id = identity();
        for changed in [
            MemoryChangeIdentityV1 { owner: 8199, ..id },
            MemoryChangeIdentityV1 {
                root: 0x500000,
                ..id
            },
            MemoryChangeIdentityV1 { revision: 4, ..id },
            MemoryChangeIdentityV1 { owner: 4104, ..id },
        ] {
            let mut calls = 0;
            assert!(
                gates
                    .acquire(|| {
                        calls += 1;
                        Some(if calls == 1 { id } else { changed })
                    })
                    .is_none()
            );
            assert!(gates.slots[7].try_lock().is_some());
        }
    }
    #[test]
    fn retained_pins_drop_before_the_gate_on_success_and_validation_failure() {
        let gates = MemoryChangeGatesV1::<16>::new();
        let drops = AtomicUsize::new(0);
        let id = identity();
        struct Pins<'a> {
            gates: &'a MemoryChangeGatesV1<16>,
            drops: &'a AtomicUsize,
        }
        impl Drop for Pins<'_> {
            fn drop(&mut self) {
                assert!(self.gates.slots[7].try_lock().is_none());
                self.drops.fetch_add(1, Ordering::SeqCst);
            }
        }
        let gate = gates.acquire(|| Some(id)).unwrap();
        assert_eq!(gate.identity(), id);
        let held = gate
            .try_retain(
                || {
                    Some(Pins {
                        gates: &gates,
                        drops: &drops,
                    })
                },
                || Some(id),
            )
            .unwrap();
        assert_eq!(held.identity(), id);
        let _ = held.pins();
        drop(held);
        assert_eq!(drops.load(Ordering::SeqCst), 1);
        assert!(gates.slots[7].try_lock().is_some());
        assert!(
            gates
                .acquire(|| Some(id))
                .unwrap()
                .try_retain(
                    || Some(Pins {
                        gates: &gates,
                        drops: &drops
                    }),
                    || None
                )
                .is_none()
        );
        assert_eq!(drops.load(Ordering::SeqCst), 2);
        assert!(gates.slots[7].try_lock().is_some());
    }
}
