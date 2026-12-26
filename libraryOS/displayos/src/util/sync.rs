//! The spin lock DisplayOS uses, with a watch in development builds.
//!
//! A spin lock taken again while it is held (a nested `lock()` of the same
//! lock, or two locks taken in opposite orders) spins for ever and stops
//! the loop with no trace: the guest just stops answering. In development
//! builds (`debug_assertions`) each lock keeps where it was last taken, and
//! a `lock()` that has spun for long reports on the serial line where it
//! waits and where the lock was taken, once, then goes on spinning. Release
//! builds take the lock as `spin::Mutex` does, with nothing kept.

#[cfg(debug_assertions)]
use core::panic::Location;
#[cfg(debug_assertions)]
use core::sync::atomic::{AtomicPtr, AtomicUsize, Ordering};

pub use spin::MutexGuard;

/// Spins before a waiting `lock()` reports: far longer than any lock in
/// DisplayOS is held, short enough that a stuck loop says so at once.
#[cfg(debug_assertions)]
pub const STUCK_SPINS: u64 = 200_000_000;

/// How many stuck waits have been reported since boot.
#[cfg(debug_assertions)]
pub static STUCK_REPORTS: AtomicUsize = AtomicUsize::new(0);

pub struct Mutex<T: ?Sized> {
    #[cfg(debug_assertions)]
    taken_at: AtomicPtr<Location<'static>>,
    inner: spin::Mutex<T>,
}

impl<T> Mutex<T> {
    pub const fn new(value: T) -> Self {
        Self {
            #[cfg(debug_assertions)]
            taken_at: AtomicPtr::new(core::ptr::null_mut()),
            inner: spin::Mutex::new(value),
        }
    }

    pub fn into_inner(self) -> T {
        self.inner.into_inner()
    }
}

impl<T: ?Sized> Mutex<T> {
    #[track_caller]
    #[inline]
    pub fn lock(&self) -> MutexGuard<'_, T> {
        #[cfg(debug_assertions)]
        return self.lock_within(STUCK_SPINS);
        #[cfg(not(debug_assertions))]
        self.inner.lock()
    }

    /// `lock`, reporting once a wait has spun `limit` times.
    #[cfg(debug_assertions)]
    #[track_caller]
    pub fn lock_within(&self, limit: u64) -> MutexGuard<'_, T> {
        let here = Location::caller();
        let mut spins = 0u64;
        loop {
            if let Some(guard) = self.inner.try_lock() {
                self.note(here);
                return guard;
            }
            spins += 1;
            if spins == limit {
                self.report(here);
            }
            core::hint::spin_loop();
        }
    }

    /// Where the lock was last taken.
    #[cfg(debug_assertions)]
    pub fn taken_at(&self) -> Option<&'static Location<'static>> {
        // SAFETY: only ever set from a `&'static Location`.
        unsafe { self.taken_at.load(Ordering::Relaxed).as_ref() }
    }

    #[track_caller]
    #[inline]
    pub fn try_lock(&self) -> Option<MutexGuard<'_, T>> {
        let guard = self.inner.try_lock()?;
        #[cfg(debug_assertions)]
        self.note(Location::caller());
        Some(guard)
    }

    pub fn is_locked(&self) -> bool {
        self.inner.is_locked()
    }

    pub fn get_mut(&mut self) -> &mut T {
        self.inner.get_mut()
    }

    /// # Safety
    /// As `spin::Mutex::force_unlock`.
    pub unsafe fn force_unlock(&self) {
        unsafe { self.inner.force_unlock() }
    }

    #[cfg(debug_assertions)]
    fn note(&self, at: &'static Location<'static>) {
        self.taken_at
            .store(at as *const Location<'static> as *mut _, Ordering::Relaxed);
    }

    #[cfg(debug_assertions)]
    #[cold]
    fn report(&self, waits: &'static Location<'static>) {
        STUCK_REPORTS.fetch_add(1, Ordering::Relaxed);
        match self.taken_at() {
            Some(taken) => crate::serial_println!(
                "[LOCK] stuck: {}:{} waits for a lock taken at {}:{} (role=diagnostic_fallback acceptance_eligible=false release_proof=false)",
                waits.file(),
                waits.line(),
                taken.file(),
                taken.line()
            ),
            None => crate::serial_println!(
                "[LOCK] stuck: {}:{} waits for a lock held since boot (role=diagnostic_fallback acceptance_eligible=false release_proof=false)",
                waits.file(),
                waits.line()
            ),
        }
    }
}

impl<T: ?Sized + Default> Default for Mutex<T> {
    fn default() -> Self {
        Self::new(T::default())
    }
}

impl<T: ?Sized + core::fmt::Debug> core::fmt::Debug for Mutex<T> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        self.inner.fmt(f)
    }
}
