//! Exact-identity retirement publication. Payload and wait policy belong to adapters.
//! Dropping a reservation deliberately leaves Retiring; only an explicit, exact
//! still-live cancellation may reopen it. No historical consumed tombstones.

extern crate alloc;
use alloc::collections::BTreeMap;
#[cfg(any(test, not(target_arch = "wasm32")))]
use alloc::collections::BTreeSet;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CompletionState<T> {
    Missing,
    Retiring(T),
    Committed(T),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ExecutionPresence {
    Live,
    /// Exact committed retirement or exact identity absence; neither means
    /// that resource reclamation has completed. Unknown is represented by None.
    Ended,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CompletionQuery<T> {
    Pending,
    Completed(T),
    Absent,
    Unavailable,
}

/// One process-exit subscription per exact waiter PID, distinct from its
/// other event sources. The caller serializes both indices under one lock.
/// Browser units are reaped directly and do not register a blocking waiter.
#[cfg(any(test, not(target_arch = "wasm32")))]
pub(crate) struct ExitSubscriptions {
    targets: BTreeMap<u32, u32>,
    waiters: BTreeMap<u32, BTreeSet<u32>>,
}

#[cfg(any(test, not(target_arch = "wasm32")))]
impl ExitSubscriptions {
    pub(crate) const fn new() -> Self {
        Self {
            targets: BTreeMap::new(),
            waiters: BTreeMap::new(),
        }
    }

    pub(crate) fn arm(&mut self, waiter: u32, target: u32) {
        if self.targets.get(&waiter) != Some(&target) {
            self.disarm(waiter);
            self.targets.insert(waiter, target);
            self.waiters.entry(target).or_default().insert(waiter);
        }
    }

    pub(crate) fn disarm(&mut self, waiter: u32) {
        if let Some(target) = self.targets.remove(&waiter)
            && let Some(waiters) = self.waiters.get_mut(&target)
        {
            waiters.remove(&waiter);
            if waiters.is_empty() {
                self.waiters.remove(&target);
            }
        }
    }

    pub(crate) fn finish(&mut self, target: u32) -> BTreeSet<u32> {
        self.disarm(target);
        let waiters = self.waiters.remove(&target).unwrap_or_default();
        for waiter in &waiters {
            self.targets.remove(waiter);
        }
        waiters
    }
}

#[cfg(any(test, kagiroi_linux_personality_active))]
pub(crate) fn completion_ready<T>(query: CompletionQuery<T>) -> bool {
    matches!(
        query,
        CompletionQuery::Completed(_) | CompletionQuery::Absent
    )
}

/// The final ledger read closes publication between the initial read and the
/// exact presence sample. Neither an absent PID nor a Retiring payload is a
/// completion. Callers must not append a separate ProcTable classification.
pub(crate) fn query_completion<T: Copy>(
    mut read: impl FnMut() -> CompletionState<T>,
    presence: impl FnOnce() -> Option<ExecutionPresence>,
) -> CompletionQuery<T> {
    match read() {
        CompletionState::Retiring(_) => return CompletionQuery::Pending,
        CompletionState::Committed(value) => return CompletionQuery::Completed(value),
        CompletionState::Missing => {}
    }
    let presence = presence();
    match read() {
        CompletionState::Retiring(_) => CompletionQuery::Pending,
        CompletionState::Committed(value) => CompletionQuery::Completed(value),
        CompletionState::Missing => match presence {
            Some(ExecutionPresence::Live) => CompletionQuery::Pending,
            Some(ExecutionPresence::Ended) => CompletionQuery::Absent,
            None => CompletionQuery::Unavailable,
        },
    }
}

#[must_use = "a lost reservation remains Retiring; cancellation is explicit"]
pub(crate) struct CompletionReservation {
    pid: u32,
    nonce: u64,
}

#[cfg(any(test, not(target_arch = "wasm32")))]
impl CompletionReservation {
    pub(crate) const fn pid(&self) -> u32 {
        self.pid
    }
}

struct Entry<T> {
    nonce: u64,
    committed: bool,
    payload: T,
}

pub(crate) struct CompletionStore<T> {
    entries: BTreeMap<u32, Entry<T>>,
    next_nonce: u64,
}

impl<T: Copy> CompletionStore<T> {
    pub(crate) const fn new() -> Self {
        Self {
            entries: BTreeMap::new(),
            next_nonce: 1,
        }
    }

    pub(crate) fn reserve(&mut self, pid: u32, payload: T) -> Option<CompletionReservation> {
        if pid == 0 || self.entries.contains_key(&pid) {
            return None;
        }
        let nonce = self.next_nonce;
        self.next_nonce = nonce.checked_add(1)?;
        // All storage allocation precedes the retirement effect.
        self.entries.insert(
            pid,
            Entry {
                nonce,
                committed: false,
                payload,
            },
        );
        Some(CompletionReservation { pid, nonce })
    }

    /// Adapter-private successful retirement continuations are the production
    /// callers. A public copied teardown receipt is never accepted here.
    pub(crate) fn commit(&mut self, owner: CompletionReservation) -> bool {
        let Some(entry) = self.entries.get_mut(&owner.pid) else {
            return false;
        };
        if entry.nonce != owner.nonce || entry.committed {
            return false;
        }
        entry.committed = true;
        true
    }

    #[cfg(any(target_arch = "aarch64", test))]
    pub(crate) fn cancel_live(&mut self, owner: CompletionReservation, exact_live: bool) -> bool {
        if !exact_live
            || !self
                .entries
                .get(&owner.pid)
                .is_some_and(|entry| entry.nonce == owner.nonce && !entry.committed)
        {
            return false;
        }
        self.entries.remove(&owner.pid);
        true
    }

    pub(crate) fn read(&mut self, pid: u32, consume: bool) -> CompletionState<T> {
        let state = self.observe(pid);
        if consume && matches!(state, CompletionState::Committed(_)) {
            self.entries.remove(&pid);
        }
        state
    }

    pub(crate) fn observe(&self, pid: u32) -> CompletionState<T> {
        let Some(entry) = self.entries.get(&pid) else {
            return CompletionState::Missing;
        };
        let payload = entry.payload;
        if !entry.committed {
            return CompletionState::Retiring(payload);
        }
        CompletionState::Committed(payload)
    }

    #[cfg(any(kagiroi_linux_personality_active, test))]
    pub(crate) fn matching<'a>(
        &'a self,
        predicate: impl Fn(&T) -> bool + 'a,
    ) -> impl Iterator<Item = (u32, bool)> + 'a {
        self.entries.iter().filter_map(move |(&pid, entry)| {
            predicate(&entry.payload).then_some((pid, entry.committed))
        })
    }

    #[cfg(any(test, kagiroi_linux_personality_active))]
    pub(crate) fn consume_if(&mut self, pid: u32, predicate: impl FnOnce(&T) -> bool) -> bool {
        if !self
            .entries
            .get(&pid)
            .is_some_and(|entry| entry.committed && predicate(&entry.payload))
        {
            return false;
        }
        self.entries.remove(&pid);
        true
    }

    /// Update ownership metadata in place without changing a reservation's
    /// nonce or whether retirement has committed.
    #[cfg(any(kagiroi_linux_personality_active, test))]
    pub(crate) fn update_payloads(&mut self, mut update: impl FnMut(&mut T) -> bool) -> bool {
        let mut changed = false;
        for entry in self.entries.values_mut() {
            changed |= update(&mut entry.payload);
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::cell::RefCell;

    #[test]
    fn exit_subscriptions_replace_and_withdraw_without_following_reused_slots() {
        let waiter = (2 << 12) | 5;
        let target = (2 << 12) | 6;
        let successor = (3 << 12) | 6;
        let later_waiter = (3 << 12) | 5;
        let mut subscriptions = ExitSubscriptions::new();
        subscriptions.arm(waiter, target);
        subscriptions.arm(waiter, successor);
        subscriptions.arm(waiter, successor);
        subscriptions.arm(later_waiter, target);
        assert_eq!(subscriptions.finish(target), BTreeSet::from([later_waiter]));
        assert_eq!(subscriptions.finish(successor), BTreeSet::from([waiter]));
        assert!(subscriptions.finish(successor).is_empty());

        subscriptions.arm(waiter, target);
        subscriptions.arm(later_waiter, target);
        subscriptions.disarm(waiter);
        assert!(subscriptions.finish(waiter).is_empty());
        assert_eq!(subscriptions.finish(target), BTreeSet::from([later_waiter]));
        assert!(subscriptions.targets.is_empty());
        assert!(subscriptions.waiters.is_empty());
    }
    const OLD: u32 = (1 << 12) | 7;
    const NEXT: u32 = (2 << 12) | 7;

    #[test]
    fn release_before_publication_is_pending_and_consume_removes_one_full_identity() {
        let mut store = CompletionStore::new();
        let owner = store.reserve(OLD, 0).unwrap();
        assert_eq!(owner.pid(), OLD);
        for consume in [false, true] {
            assert_eq!(
                query_completion(
                    || store.read(OLD, consume),
                    || Some(ExecutionPresence::Ended)
                ),
                CompletionQuery::Pending
            );
        }
        assert!(store.commit(owner));
        assert_eq!(store.read(OLD, false), CompletionState::Committed(0));
        assert_eq!(store.read(OLD, true), CompletionState::Committed(0));
        assert_eq!(store.read(OLD, true), CompletionState::Missing);
        assert_eq!(store.matching(|_| true).count(), 0);
    }

    #[test]
    fn publication_during_presence_sample_is_seen_by_the_same_production_query() {
        for observed in [Some(ExecutionPresence::Ended), None] {
            let store = RefCell::new(CompletionStore::new());
            let outcome = query_completion(
                || store.borrow_mut().read(OLD, true),
                || {
                    let owner = store.borrow_mut().reserve(OLD, 7).unwrap();
                    assert!(store.borrow_mut().commit(owner));
                    observed
                },
            );
            assert_eq!(outcome, CompletionQuery::Completed(7));
        }
    }

    #[test]
    fn exact_cancellation_and_dropped_owner_never_publish_or_cross_generations() {
        let mut store = CompletionStore::new();
        let old = store.reserve(OLD, 7).unwrap();
        let next = store.reserve(NEXT, 137).unwrap();
        assert!(store.reserve(OLD, 0).is_none());
        assert!(store.cancel_live(old, true));
        assert_eq!(store.read(OLD, false), CompletionState::Missing);
        assert_eq!(store.read(NEXT, false), CompletionState::Retiring(137));
        assert!(!store.cancel_live(next, false));
        assert_eq!(store.read(NEXT, false), CompletionState::Retiring(137));
        let lost = store.reserve(OLD, 0).unwrap();
        drop(lost);
        assert_eq!(store.read(OLD, false), CompletionState::Retiring(0));
    }

    #[test]
    fn known_ended_is_absent_and_unknown_presence_stays_an_error() {
        assert_eq!(
            query_completion::<i32>(
                || CompletionState::Missing,
                || Some(ExecutionPresence::Ended)
            ),
            CompletionQuery::Absent
        );
        assert_eq!(
            query_completion::<i32>(|| CompletionState::Missing, || None),
            CompletionQuery::Unavailable
        );
        assert_eq!(
            query_completion::<i32>(
                || CompletionState::Missing,
                || Some(ExecutionPresence::Live)
            ),
            CompletionQuery::Pending
        );
    }

    #[test]
    fn foreign_nonce_never_commits_or_cancels_the_real_retirement() {
        let mut store = CompletionStore::new();
        let owner = store.reserve(OLD, 7).unwrap();
        let wrong = CompletionReservation {
            pid: OLD,
            nonce: owner.nonce + 1,
        };
        assert!(!store.commit(wrong));
        let wrong = CompletionReservation {
            pid: NEXT,
            nonce: owner.nonce,
        };
        assert!(!store.cancel_live(wrong, true));
        assert_eq!(store.read(OLD, false), CompletionState::Retiring(7));
        assert!(store.commit(owner));
    }

    #[test]
    fn a_retirement_started_during_presence_probe_is_pending_even_after_identity_removal() {
        let store = RefCell::new(CompletionStore::new());
        assert_eq!(
            query_completion(
                || store.borrow_mut().read(OLD, true),
                || {
                    let _held = store.borrow_mut().reserve(OLD, 137).unwrap();
                    Some(ExecutionPresence::Ended)
                },
            ),
            CompletionQuery::Pending
        );
    }
}
