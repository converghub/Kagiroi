use core::marker::PhantomData;

use crate::cap::Capability;
use crate::task::{Poll, StepErr, StepResult, Task, TaskRuntime, WaitSet};
use crate::{Error, Result, errno_translate};

pub struct Active;
pub struct Revoking;
pub struct Revoked;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LeaseId(pub u32);

/// Lease revoke notice (deadline upcall v0).
#[must_use]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LeaseNotice {
    inner: abi::lease::LeaseNoticeV1,
}

impl LeaseNotice {
    pub fn lease_id(&self) -> LeaseId {
        LeaseId(self.inner.lease_id)
    }

    pub fn res_id(&self) -> u32 {
        self.inner.res_id
    }

    pub fn provider_pid(&self) -> u32 {
        self.inner.provider_pid
    }

    pub fn deadline_tick(&self) -> u64 {
        self.inner.deadline_tick
    }

    pub fn into_inner(self) -> abi::lease::LeaseNoticeV1 {
        self.inner
    }

    /// Bind a revoke notice to a lease instance and enter Revoking state.
    pub fn bind<T>(self, lease: Lease<T, Active>) -> Result<LeaseRevocation<T>> {
        if lease.lease_id != self.lease_id() {
            return Err(Error::InvalidArgument);
        }
        Ok(LeaseRevocation {
            lease: lease.begin_revoking(),
            deadline_tick: self.inner.deadline_tick,
        })
    }
}

/// Revocation in progress (consumer side). Ack is required to finalize.
#[must_use]
pub struct LeaseRevocation<T> {
    lease: Lease<T, Revoking>,
    deadline_tick: u64,
}

impl<T> LeaseRevocation<T> {
    pub fn lease_id(&self) -> LeaseId {
        self.lease.lease_id
    }

    pub fn deadline_tick(&self) -> u64 {
        self.deadline_tick
    }

    pub fn with<R>(&self, f: impl FnOnce(&T) -> R) -> R {
        f(&self.lease.inner)
    }

    pub fn with_mut<R>(&mut self, f: impl FnOnce(&mut T) -> R) -> R {
        f(&mut self.lease.inner)
    }

    /// Ack the revocation and transition to Revoked.
    pub fn ack(self) -> Result<Lease<T, Revoked>> {
        exo_lease_ack(self.lease.lease_id)?;
        Ok(self.lease.commit_revoked())
    }
}

pub struct Lease<T, S> {
    inner: T,
    lease_id: LeaseId,
    _state: PhantomData<S>,
}

impl<T> Lease<T, Active> {
    pub const fn new(inner: T, lease_id: LeaseId) -> Self {
        Self {
            inner,
            lease_id,
            _state: PhantomData,
        }
    }

    pub const fn lease_id(&self) -> LeaseId {
        self.lease_id
    }

    pub fn with<R>(&self, f: impl FnOnce(&T) -> R) -> R {
        f(&self.inner)
    }

    pub fn with_mut<R>(&mut self, f: impl FnOnce(&mut T) -> R) -> R {
        f(&mut self.inner)
    }

    pub fn begin_revoking(self) -> Lease<T, Revoking> {
        Lease {
            inner: self.inner,
            lease_id: self.lease_id,
            _state: PhantomData,
        }
    }
}

impl<T> Lease<T, Revoking> {
    pub const fn lease_id(&self) -> LeaseId {
        self.lease_id
    }

    pub fn with<R>(&self, f: impl FnOnce(&T) -> R) -> R {
        f(&self.inner)
    }

    pub fn with_mut<R>(&mut self, f: impl FnOnce(&mut T) -> R) -> R {
        f(&mut self.inner)
    }

    /// Ack the revocation and transition to Revoked.
    pub fn ack(self) -> Result<Lease<T, Revoked>> {
        exo_lease_ack(self.lease_id)?;
        Ok(self.commit_revoked())
    }

    pub fn commit_revoked(self) -> Lease<T, Revoked> {
        Lease {
            inner: self.inner,
            lease_id: self.lease_id,
            _state: PhantomData,
        }
    }
}

impl<T> Lease<T, Revoked> {
    pub const fn lease_id(&self) -> LeaseId {
        self.lease_id
    }
}

/// Grant a delegated capability (CAP_D) and receive a lease id (v0 opt-in).
pub fn exo_grant_with_lease(
    to_pid: u32,
    cap: &Capability,
    domain: abi::capability::CapabilityDomain,
) -> Result<LeaseId> {
    let mut lease_id: u32 = 0;
    let ret = unsafe {
        super::raw_syscall6(
            crate::SYS_EXO_GRANT,
            to_pid as usize,
            cap as *const _ as usize,
            domain.as_raw() as usize,
            &mut lease_id as *mut u32 as usize,
            0,
            0,
        )
    };
    let _ = errno_translate(ret)?;
    Ok(LeaseId(lease_id))
}

/// Begin revocation of a lease (provider side).
pub fn exo_revoke_lease(cap: &Capability, lease_id: LeaseId, deadline_ticks: u64) -> Result<()> {
    let ret = unsafe {
        super::raw_syscall6(
            crate::SYS_EXO_REVOKE,
            cap as *const _ as usize,
            lease_id.0 as usize,
            deadline_ticks as usize,
            0, // flags
            0,
            0,
        )
    };
    let _ = errno_translate(ret)?;
    Ok(())
}

/// Poll one pending revocation notice for the current process (consumer side).
pub fn exo_lease_poll() -> Result<Option<abi::lease::LeaseNoticeV1>> {
    let mut notice = abi::lease::LeaseNoticeV1::default();
    let ret = unsafe {
        super::raw_syscall3(
            crate::SYS_EXO_LEASE_POLL,
            &mut notice as *mut _ as usize,
            core::mem::size_of::<abi::lease::LeaseNoticeV1>(),
            0,
        )
    };
    match errno_translate(ret) {
        Ok(_) => Ok(Some(notice)),
        Err(crate::Error::WouldBlock) => Ok(None),
        Err(e) => Err(e),
    }
}

/// Poll one pending revocation notice and wrap it as a typed notice.
pub fn poll_notice() -> Result<Option<LeaseNotice>> {
    Ok(exo_lease_poll()?.map(|inner| LeaseNotice { inner }))
}

pub fn exo_lease_ack(lease_id: LeaseId) -> Result<()> {
    let ret = unsafe { super::raw_syscall3(crate::SYS_EXO_LEASE_ACK, lease_id.0 as usize, 0, 0) };
    let _ = errno_translate(ret)?;
    Ok(())
}

pub fn exo_lease_query(lease_id: LeaseId) -> Result<abi::lease::LeaseInfoV1> {
    let mut info = abi::lease::LeaseInfoV1::default();
    let ret = unsafe {
        super::raw_syscall3(
            crate::SYS_EXO_LEASE_QUERY,
            lease_id.0 as usize,
            &mut info as *mut _ as usize,
            core::mem::size_of::<abi::lease::LeaseInfoV1>(),
        )
    };
    let _ = errno_translate(ret)?;
    Ok(info)
}

pub fn exo_lease_stats() -> Result<abi::lease::LeaseStatsV1> {
    let mut stats = abi::lease::LeaseStatsV1::default();
    let ret = unsafe {
        super::raw_syscall3(
            crate::SYS_EXO_LEASE_STATS,
            &mut stats as *mut _ as usize,
            core::mem::size_of::<abi::lease::LeaseStatsV1>(),
            0,
        )
    };
    let _ = errno_translate(ret)?;
    Ok(stats)
}

/// Lease revoke notice poller for Task/Poll/WaitSet.
#[derive(Default)]
pub struct LeasePoller;

impl LeasePoller {
    pub const fn new() -> Self {
        Self
    }
}

impl<C, R> Task<C, LeaseNotice, R> for LeasePoller
where
    R: TaskRuntime,
{
    fn step(&mut self, _ctx: &mut C, _rt: &mut R) -> Poll<StepResult<LeaseNotice>> {
        match poll_notice() {
            Ok(Some(notice)) => Poll::Ready(Ok(notice)),
            Ok(None) => Poll::Pending(WaitSet::LEASE | WaitSet::TIMER0),
            Err(err) => Poll::Ready(Err(StepErr::Io(-(err as i32)))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typestate_transitions_compile_and_hold_id() {
        let cap = Capability::default();
        let l = Lease::new(cap, LeaseId(0x1234));
        assert_eq!(l.lease_id(), LeaseId(0x1234));

        let l = l.begin_revoking();
        assert_eq!(l.lease_id(), LeaseId(0x1234));

        let l = l.commit_revoked();
        assert_eq!(l.lease_id(), LeaseId(0x1234));
    }
}
