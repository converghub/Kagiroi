//! Single active, generation-bound attachment to a filesystem service.
use abi::errno::{EAGAIN, EINVAL, ENOSPC, EPERM, ESTALE, ETIMEDOUT};
use abi::linux_workspace::WorkspaceIdentity;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

static LIVE_GENERATION: AtomicU64 = AtomicU64::new(0);
static EVER_ATTACHED: AtomicBool = AtomicBool::new(false);
static NEXT_GENERATION: AtomicU64 = AtomicU64::new(1);

pub(crate) fn live_generation() -> u64 {
    LIVE_GENERATION.load(Ordering::Acquire)
}

pub(crate) fn ever_attached() -> bool {
    EVER_ATTACHED.load(Ordering::Acquire)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Grant {
    pub(crate) identity: WorkspaceIdentity,
    pub(crate) byte_limit: usize,
    pub(crate) lifetime_ticks: u64,
    expires_at: Option<u64>,
}

impl Grant {
    pub(crate) fn reserve(
        pid: u32,
        fs_namespace: u32,
        byte_limit: usize,
        lifetime_ticks: u64,
        now: u64,
    ) -> Result<Self, isize> {
        let generation = NEXT_GENERATION
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| {
                (n > 0 && n < i64::MAX as u64).then_some(n + 1)
            })
            .map_err(|_| -ENOSPC)?;
        let identity = WorkspaceIdentity {
            root_pid: pid,
            fs_namespace,
            generation,
        };
        if !identity.valid() {
            return Err(-EPERM);
        }
        let expires_at = (lifetime_ticks != 0)
            .then(|| now.checked_add(lifetime_ticks).ok_or(-EINVAL))
            .transpose()?;
        Ok(Self {
            identity,
            byte_limit,
            lifetime_ticks,
            expires_at,
        })
    }

    pub(crate) fn is_live(self, now: u64) -> bool {
        self.expires_at.is_none_or(|end| now < end)
    }
}

pub(crate) struct Lease {
    pub(crate) grant: Option<Grant>,
    active: bool,
}

impl Lease {
    pub(crate) const fn new() -> Self {
        Self {
            grant: None,
            active: false,
        }
    }

    pub(crate) fn identity(&self) -> Option<WorkspaceIdentity> {
        self.grant.map(|grant| grant.identity)
    }

    pub(crate) fn attached(&self) -> Option<Grant> {
        self.grant.filter(|_| self.active)
    }

    pub(crate) fn available(
        &self,
        pid: u32,
        namespace: u32,
        expected: Option<WorkspaceIdentity>,
        now: u64,
    ) -> Result<WorkspaceIdentity, isize> {
        let grant = self.grant.ok_or(-EAGAIN)?;
        if expected.is_some_and(|scope| scope != grant.identity) {
            return Err(-ESTALE);
        }
        if !grant.is_live(now) {
            return Err(-ETIMEDOUT);
        }
        if grant.identity.root_pid != pid || grant.identity.fs_namespace != namespace {
            return Err(-EPERM);
        }
        Ok(grant.identity)
    }

    pub(crate) fn activate(&mut self, identity: WorkspaceIdentity) -> Result<(), isize> {
        if self.identity() != Some(identity) {
            return Err(-ESTALE);
        }
        self.active = true;
        LIVE_GENERATION.store(identity.generation, Ordering::Release);
        EVER_ATTACHED.store(true, Ordering::Release);
        Ok(())
    }

    pub(crate) fn clear(&mut self) {
        LIVE_GENERATION.store(0, Ordering::Release);
        self.grant = None;
        self.active = false;
    }
}
