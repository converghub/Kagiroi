//! Private nonwaiting owner borrowing; the native caller supplies exact
//! publication/binding validation while all owner cells remain locked.

use crate::sync::Mutex;
use core::sync::atomic::{AtomicU64, Ordering};

pub(crate) fn with_resident_owner_set_read<'s, T: 's, R, const N: usize>(
    cells: [(&'s AtomicU64, &'s Mutex<Option<T>>); N],
    validate: impl Fn(usize, u64, Option<&T>) -> bool,
    callback: impl for<'a> FnOnce(&[Option<&'a T>; N]) -> Result<R, ()>,
) -> Result<R, ()> {
    let mut guards: heapless::Vec<_, N> = heapless::Vec::new();
    let mut states: heapless::Vec<u64, N> = heapless::Vec::new();
    for (state, owner) in cells {
        let guard = owner.try_lock().ok_or(())?;
        let observed = state.load(Ordering::Acquire);
        guards.push(guard).map_err(|_| ())?;
        states.push(observed).map_err(|_| ())?;
    }
    let owners = core::array::from_fn(|index| guards[index].as_ref());
    if owners
        .iter()
        .enumerate()
        .any(|(index, owner)| !validate(index, states[index], *owner))
    {
        return Err(());
    }
    let result = callback(&owners);
    if cells
        .iter()
        .enumerate()
        .any(|(index, (state, _))| state.load(Ordering::Acquire) != states[index])
    {
        return Err(());
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::cell::Cell;
    use std::sync::Arc;

    const ACTIVE: u64 = 0x1001;
    const CLAIMED: u64 = 0x1002;

    struct Owner {
        binding: u64,
        drops: Arc<core::sync::atomic::AtomicUsize>,
    }
    impl Drop for Owner {
        fn drop(&mut self) {
            self.drops.fetch_add(1, Ordering::SeqCst);
        }
    }
    fn exact(_: usize, state: u64, owner: Option<&Owner>) -> bool {
        match (state, owner) {
            (0, None) => true,
            (ACTIVE, Some(owner)) => owner.binding == 7,
            _ => false,
        }
    }

    #[test]
    fn resident_owner_read_finds_other_slot_and_retains_all_owners() {
        let drops = Arc::new(core::sync::atomic::AtomicUsize::new(0));
        let states = [AtomicU64::new(0), AtomicU64::new(ACTIVE)];
        let owners = [
            Mutex::new(None),
            Mutex::new(Some(Owner {
                binding: 7,
                drops: drops.clone(),
            })),
        ];
        let result = with_resident_owner_set_read::<_, _, 2>(
            core::array::from_fn(|i| (&states[i], &owners[i])),
            exact,
            |borrowed| {
                assert!(borrowed[0].is_none());
                assert_eq!(borrowed[1].unwrap().binding, 7);
                assert!(owners.iter().all(|cell| cell.try_lock().is_none()));
                assert_eq!(drops.load(Ordering::SeqCst), 0);
                Ok(2)
            },
        );
        assert_eq!(result, Ok(2));
        assert_eq!(drops.load(Ordering::SeqCst), 0);
        drop(owners);
        assert_eq!(drops.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn resident_owner_read_rejects_busy_and_inconsistent_prefix_without_callback() {
        let states = [AtomicU64::new(0), AtomicU64::new(0)];
        let owners: [Mutex<Option<Owner>>; 2] = [Mutex::new(None), Mutex::new(None)];
        let called = Cell::new(false);
        let second = owners[1].lock();
        assert_eq!(
            with_resident_owner_set_read::<_, _, 2>(
                core::array::from_fn(|i| (&states[i], &owners[i])),
                exact,
                |_| {
                    called.set(true);
                    Ok(())
                },
            ),
            Err(())
        );
        assert!(!called.get());
        assert!(
            owners[0].try_lock().is_some(),
            "failed prefix releases only borrowed guards"
        );
        assert!(states.iter().all(|s| s.load(Ordering::Acquire) == 0));
        drop(second);
        for (state, has_owner) in [(0, true), (ACTIVE, false), (CLAIMED, true)] {
            states[1].store(state, Ordering::Release);
            *owners[1].lock() = has_owner.then(|| Owner {
                binding: 7,
                drops: Arc::new(core::sync::atomic::AtomicUsize::new(0)),
            });
            assert_eq!(
                with_resident_owner_set_read::<_, _, 2>(
                    core::array::from_fn(|i| (&states[i], &owners[i])),
                    exact,
                    |_| {
                        called.set(true);
                        Ok(())
                    },
                ),
                Err(())
            );
            assert!(!called.get());
        }
    }

    #[test]
    fn resident_owner_read_rejects_publication_drift_after_callback() {
        let state = AtomicU64::new(ACTIVE);
        let owner = Mutex::new(Some(Owner {
            binding: 7,
            drops: Arc::new(core::sync::atomic::AtomicUsize::new(0)),
        }));
        assert_eq!(
            with_resident_owner_set_read([(&state, &owner)], exact, |_| {
                state.store(CLAIMED, Ordering::Release);
                Ok(())
            }),
            Err(())
        );
        assert!(owner.try_lock().is_some());
    }
}
