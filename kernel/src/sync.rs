//! Kernel mutex with a lock-owner witness for the unified stop record.
//!
//! `Mutex` keeps the `spin::Mutex` API and adds one owner word in front of the
//! lock: an uncontended acquire stores the owner's core, line and file id
//! once and the guard clears it before release. A contended acquire also
//! publishes the wait in the waiter's progress slot so a paused or stopped
//! Kernel shows who waits for whom. The witness is diagnostic data only: it
//! never decides, retries or times out an acquire.
use core::fmt;
use core::ops::{Deref, DerefMut};
use core::panic::Location;
use core::sync::atomic::{AtomicU64, Ordering};

/// The lock id the waiter publishes is the address of this word.
#[repr(C)]
pub struct Mutex<T: ?Sized> {
    owner: AtomicU64,
    inner: spin::Mutex<T>,
}

pub struct MutexGuard<'a, T: ?Sized + 'a> {
    owner: &'a AtomicU64,
    inner: spin::MutexGuard<'a, T>,
}

impl<T> Mutex<T> {
    pub(crate) const fn new(value: T) -> Self {
        Self {
            owner: AtomicU64::new(0),
            inner: spin::Mutex::new(value),
        }
    }
}

impl<T: ?Sized> Mutex<T> {
    #[track_caller]
    #[inline(always)]
    pub(crate) fn lock(&self) -> MutexGuard<'_, T> {
        let location = Location::caller();
        let inner = match self.inner.try_lock() {
            Some(inner) => inner,
            None => self.lock_contended(location),
        };
        self.acquired(location, inner)
    }

    #[track_caller]
    #[inline(always)]
    pub(crate) fn try_lock(&self) -> Option<MutexGuard<'_, T>> {
        let location = Location::caller();
        self.inner
            .try_lock()
            .map(|inner| self.acquired(location, inner))
    }

    #[inline(always)]
    fn acquired<'a>(
        &'a self,
        location: &'static Location<'static>,
        inner: spin::MutexGuard<'a, T>,
    ) -> MutexGuard<'a, T> {
        self.owner
            .store(crate::stop::lock_owner_word(location), Ordering::Relaxed);
        MutexGuard {
            owner: &self.owner,
            inner,
        }
    }

    /// The owner word as last stored (0 when free or not yet stored), read
    /// without the lock. Diagnostic data only, like the witness itself.
    #[cfg_attr(
        any(test, not(target_arch = "aarch64")),
        allow(
            dead_code,
            reason = "only the AArch64 initial activation reports a refused owner"
        )
    )]
    pub(crate) fn owner_word(&self) -> u64 {
        self.owner.load(Ordering::Relaxed)
    }

    #[cold]
    #[inline(never)]
    fn lock_contended(&self, location: &'static Location<'static>) -> spin::MutexGuard<'_, T> {
        let wait = crate::stop::LockWaitWitnessV1::begin(
            core::ptr::from_ref(&self.owner) as u64,
            location,
        );
        loop {
            if let Some(inner) = self.inner.try_lock() {
                drop(wait);
                return inner;
            }
            wait.check_bound();
            core::hint::spin_loop();
        }
    }
}

impl<T: ?Sized + Default> Default for Mutex<T> {
    fn default() -> Self {
        Self::new(T::default())
    }
}

impl<T: ?Sized + fmt::Debug> fmt::Debug for Mutex<T> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.inner.fmt(formatter)
    }
}

impl<T: ?Sized> Deref for MutexGuard<'_, T> {
    type Target = T;

    fn deref(&self) -> &T {
        &self.inner
    }
}

impl<T: ?Sized> DerefMut for MutexGuard<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        &mut self.inner
    }
}

impl<T: ?Sized> Drop for MutexGuard<'_, T> {
    /// Clears the owner before `inner` releases the lock, so the next owner's
    /// store is never overwritten.
    fn drop(&mut self) {
        self.owner.store(0, Ordering::Relaxed);
    }
}

impl<T: ?Sized + fmt::Debug> fmt::Debug for MutexGuard<'_, T> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.inner.fmt(formatter)
    }
}

/// A mutex whose holders may also share it. `lock` and `try_lock` keep the
/// exclusive meaning of [`Mutex`]; `lock_shared` admits any number of holders
/// that only read the value. An exclusive acquire announces itself first, so
/// new sharers stand back while the current ones finish: a steady stream of
/// sharers cannot keep an exclusive holder out.
///
/// `writer` and `readers` are a store-then-load pair on each side, so every
/// access to them is `SeqCst`: either the sharer sees the announcement and
/// retreats, or the exclusive holder sees the sharer and waits for it.
pub struct SharedMutex<T> {
    exclusive: Mutex<()>,
    writer: core::sync::atomic::AtomicBool,
    readers: core::sync::atomic::AtomicU32,
    value: core::cell::UnsafeCell<T>,
}

// The value is reached by one exclusive holder or by sharers that only read.
unsafe impl<T: Send> Send for SharedMutex<T> {}
unsafe impl<T: Send + Sync> Sync for SharedMutex<T> {}

pub struct SharedMutexGuard<'a, T> {
    lock: &'a SharedMutex<T>,
    // Released after `drop` withdraws the announcement.
    _exclusive: MutexGuard<'a, ()>,
}

pub struct SharedMutexReadGuard<'a, T> {
    lock: &'a SharedMutex<T>,
}

impl<T> SharedMutex<T> {
    pub(crate) const fn new(value: T) -> Self {
        Self {
            exclusive: Mutex::new(()),
            writer: core::sync::atomic::AtomicBool::new(false),
            readers: core::sync::atomic::AtomicU32::new(0),
            value: core::cell::UnsafeCell::new(value),
        }
    }

    #[track_caller]
    #[inline(always)]
    pub(crate) fn lock(&self) -> SharedMutexGuard<'_, T> {
        let exclusive = self.exclusive.lock();
        self.writer.store(true, Ordering::SeqCst);
        while self.readers.load(Ordering::SeqCst) != 0 {
            core::hint::spin_loop();
        }
        SharedMutexGuard {
            lock: self,
            _exclusive: exclusive,
        }
    }

    #[cfg(any(test, kagiroi_linux_personality_active))]
    #[cfg_attr(
        not(any(test, target_arch = "aarch64")),
        allow(
            dead_code,
            reason = "only the AArch64 MappingLease paths try the shareable locks"
        )
    )]
    #[track_caller]
    #[inline(always)]
    pub(crate) fn try_lock(&self) -> Option<SharedMutexGuard<'_, T>> {
        let exclusive = self.exclusive.try_lock()?;
        self.writer.store(true, Ordering::SeqCst);
        if self.readers.load(Ordering::SeqCst) != 0 {
            // Still the only exclusive candidate: withdraw before release.
            self.writer.store(false, Ordering::SeqCst);
            return None;
        }
        Some(SharedMutexGuard {
            lock: self,
            _exclusive: exclusive,
        })
    }

    #[cfg_attr(
        not(any(test, target_arch = "aarch64")),
        allow(
            dead_code,
            reason = "only the AArch64 MappingLease paths share the locks"
        )
    )]
    #[inline(always)]
    pub(crate) fn lock_shared(&self) -> SharedMutexReadGuard<'_, T> {
        loop {
            if !self.writer.load(Ordering::SeqCst) {
                self.readers.fetch_add(1, Ordering::SeqCst);
                if !self.writer.load(Ordering::SeqCst) {
                    return SharedMutexReadGuard { lock: self };
                }
                self.readers.fetch_sub(1, Ordering::SeqCst);
            }
            core::hint::spin_loop();
        }
    }
}

impl<T> Deref for SharedMutexGuard<'_, T> {
    type Target = T;

    fn deref(&self) -> &T {
        unsafe { &*self.lock.value.get() }
    }
}

impl<T> DerefMut for SharedMutexGuard<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        unsafe { &mut *self.lock.value.get() }
    }
}

impl<T> Drop for SharedMutexGuard<'_, T> {
    /// Withdraws the announcement while still the only exclusive holder; the
    /// field then releases the exclusive mutex.
    fn drop(&mut self) {
        self.lock.writer.store(false, Ordering::SeqCst);
    }
}

impl<T> Deref for SharedMutexReadGuard<'_, T> {
    type Target = T;

    fn deref(&self) -> &T {
        unsafe { &*self.lock.value.get() }
    }
}

impl<T> Drop for SharedMutexReadGuard<'_, T> {
    fn drop(&mut self) {
        self.lock.readers.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Runs `observe` under `guard`, releases the guard, then runs `resolve` on
/// what was observed. A resolver that takes another lock therefore never
/// orders that lock beneath the guarded one. This is ordering only: nothing is
/// retried, and `resolve` sees exactly the observed value.
#[cfg_attr(
    not(target_arch = "aarch64"),
    allow(
        dead_code,
        reason = "only the aarch64 proc-stats snapshot resolves Linux metadata after its table guard"
    )
)]
pub(crate) fn observe_then_resolve<G, S, T>(
    guard: G,
    observe: impl FnOnce(&G) -> S,
    resolve: impl FnOnce(S) -> T,
) -> T {
    let observed = observe(&guard);
    drop(guard);
    resolve(observed)
}

#[cfg(test)]
impl<T> SharedMutex<T> {
    pub(crate) fn writer_announced(&self) -> bool {
        self.writer.load(Ordering::SeqCst)
    }

    pub(crate) fn reader_count(&self) -> u32 {
        self.readers.load(Ordering::SeqCst)
    }
}
