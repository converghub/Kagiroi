//! Exact root-member introduction custody. A gate clone only retains the
//! same core; it never introduces, publishes, or retires a member.

use crate::sync::Mutex;
use alloc::sync::Arc;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RootMemberAdmissionErrorV1 {
    Invalid,
    Busy,
    NoMemory,
    Exhausted,
}

#[derive(Debug)]
struct AdmissionStateV1 {
    next_nonce: u64,
    pending: u32,
    excluded: Option<u64>,
    retiring: Option<u64>,
}

impl AdmissionStateV1 {
    fn reserve_nonce(&mut self) -> Result<u64, RootMemberAdmissionErrorV1> {
        let next = self
            .next_nonce
            .checked_add(1)
            .ok_or(RootMemberAdmissionErrorV1::Exhausted)?;
        let nonce = self.next_nonce;
        if nonce == 0 {
            return Err(RootMemberAdmissionErrorV1::Exhausted);
        }
        self.next_nonce = next;
        Ok(nonce)
    }
}

#[derive(Debug)]
struct AdmissionCoreV1 {
    root: u64,
    incarnation: u64,
    state: Mutex<AdmissionStateV1>,
}

#[derive(Clone, Debug)]
pub(super) struct RootMemberAdmissionV1(Arc<AdmissionCoreV1>);

impl RootMemberAdmissionV1 {
    pub(super) fn try_new(root: u64, incarnation: u64) -> Result<Self, RootMemberAdmissionErrorV1> {
        if root == 0 || incarnation == 0 {
            return Err(RootMemberAdmissionErrorV1::Invalid);
        }
        Arc::try_new(AdmissionCoreV1 {
            root,
            incarnation,
            state: Mutex::new(AdmissionStateV1 {
                next_nonce: 1,
                pending: 0,
                excluded: None,
                retiring: None,
            }),
        })
        .map(Self)
        .map_err(|_| RootMemberAdmissionErrorV1::NoMemory)
    }

    pub(super) fn matches(&self, root: u64, incarnation: u64) -> bool {
        self.0.root == root && self.0.incarnation == incarnation
    }

    #[cfg(any(test, kagiroi_linux_personality_active))]
    pub(super) fn is_idle(&self) -> bool {
        let state = self.0.state.lock();
        state.pending == 0 && state.excluded.is_none() && state.retiring.is_none()
    }

    pub(super) fn is_excluded(&self) -> bool {
        self.0.state.lock().excluded.is_some()
    }

    pub(super) fn install_allowed(&self) -> bool {
        let state = self.0.state.lock();
        state.excluded.is_none() && state.retiring.is_none()
    }

    pub(super) fn permits_retirement(&self) -> bool {
        let state = self.0.state.lock();
        state.pending == 0 && state.excluded.is_none()
    }

    pub(super) fn introduce(
        &self,
        full_pid: u32,
    ) -> Result<RootMemberIntroductionV1, RootMemberAdmissionErrorV1> {
        if full_pid == 0 {
            return Err(RootMemberAdmissionErrorV1::Invalid);
        }
        let mut state = self.0.state.lock();
        if state.excluded.is_some() || state.retiring.is_some() {
            return Err(RootMemberAdmissionErrorV1::Busy);
        }
        let pending = state
            .pending
            .checked_add(1)
            .ok_or(RootMemberAdmissionErrorV1::Exhausted)?;
        let nonce = state.reserve_nonce()?;
        state.pending = pending;
        Ok(RootMemberIntroductionV1 {
            gate: self.clone(),
            full_pid,
            nonce,
            armed: true,
        })
    }

    /// The registry checks its actual member inventory under its own lock
    /// before calling this method. No mutex guard escapes into the owner.
    pub(super) fn exclude(&self) -> Result<RootMemberExclusionV1, RootMemberAdmissionErrorV1> {
        let mut state = self.0.state.lock();
        if state.pending != 0 || state.excluded.is_some() || state.retiring.is_some() {
            return Err(RootMemberAdmissionErrorV1::Busy);
        }
        let nonce = state.reserve_nonce()?;
        state.excluded = Some(nonce);
        Ok(RootMemberExclusionV1 {
            gate: self.clone(),
            nonce,
            armed: true,
        })
    }

    #[cfg(any(test, target_arch = "aarch64"))]
    pub(super) fn reserve_retirement(
        &self,
    ) -> Result<RootMemberRetirementV1, RootMemberAdmissionErrorV1> {
        let mut state = self.0.state.lock();
        if state.pending != 0 || state.excluded.is_some() || state.retiring.is_some() {
            return Err(RootMemberAdmissionErrorV1::Busy);
        }
        let nonce = state.reserve_nonce()?;
        state.retiring = Some(nonce);
        Ok(RootMemberRetirementV1 {
            gate: self.clone(),
            nonce,
        })
    }

    pub(super) fn prepare_publication(
        &self,
        ticket: RootMemberIntroductionV1,
        pid: u32,
    ) -> Result<PreparedRootMemberPublicationV1, RootMemberIntroductionV1> {
        if !ticket.matches(self, pid) {
            return Err(ticket);
        }
        let state = self.0.state.lock();
        if state.pending == 0 || state.excluded.is_some() || state.retiring.is_some() {
            return Err(ticket);
        }
        drop(state);
        Ok(PreparedRootMemberPublicationV1 { ticket })
    }
}

#[must_use = "pending introduction must publish into the actual member or abort after rollback"]
#[derive(Debug)]
pub(crate) struct RootMemberIntroductionV1 {
    gate: RootMemberAdmissionV1,
    full_pid: u32,
    nonce: u64,
    armed: bool,
}

impl RootMemberIntroductionV1 {
    pub(super) fn matches(&self, gate: &RootMemberAdmissionV1, full_pid: u32) -> bool {
        self.armed
            && self.nonce != 0
            && self.full_pid == full_pid
            && Arc::ptr_eq(&self.gate.0, &gate.0)
    }

    fn release_infallible(&mut self) {
        assert!(
            self.armed && self.nonce != 0,
            "root introduction lost its exact owner"
        );
        let mut state = self.gate.0.state.lock();
        assert!(
            state.pending != 0 && state.excluded.is_none() && state.retiring.is_none(),
            "root introduction accounting changed"
        );
        state.pending -= 1;
        self.armed = false;
    }
}

impl Drop for RootMemberIntroductionV1 {
    fn drop(&mut self) {
        if self.armed {
            self.release_infallible();
        }
    }
}

/// Created by the actual registry before its first member effect. The live
/// pending obligation survives through member install and Proc publication.
#[must_use = "publication custody must survive until actual Proc/member visibility"]
#[derive(Debug)]
pub(crate) struct PreparedRootMemberPublicationV1 {
    ticket: RootMemberIntroductionV1,
}

impl PreparedRootMemberPublicationV1 {
    pub(super) fn belongs_to(&self, gate: &RootMemberAdmissionV1, pid: u32) -> bool {
        self.ticket.matches(gate, pid)
    }

    #[cfg(any(test, target_arch = "aarch64"))]
    pub(crate) fn matches(&self, pid: u32, root: u64) -> bool {
        self.ticket.armed && self.ticket.full_pid == pid && self.ticket.gate.0.root == root
    }

    pub(crate) fn commit_after_member_visible_infallible(mut self) {
        self.ticket.release_infallible();
    }
}

/// The actual Proc reservation retains this owner from slot reservation
/// through rollback or final publication. Preparing never releases pending.
#[derive(Debug, Default)]
#[cfg(any(test, target_arch = "aarch64"))]
pub(crate) struct RootMemberRegistrationV1 {
    pending: Option<RootMemberIntroductionV1>,
    ready: Option<PreparedRootMemberPublicationV1>,
}

#[cfg(any(test, target_arch = "aarch64"))]
impl RootMemberRegistrationV1 {
    pub(crate) fn new(pending: Option<RootMemberIntroductionV1>) -> Self {
        Self {
            pending,
            ready: None,
        }
    }

    pub(crate) fn has_custody(&self) -> bool {
        self.pending.is_some() || self.ready.is_some()
    }

    #[cfg(any(test, kagiroi_linux_personality_active))]
    pub(crate) fn pending_for(&self, pid: u32, root: u64, incarnation: u64) -> bool {
        self.pending.as_ref().is_some_and(|ticket| {
            ticket.armed && ticket.full_pid == pid && ticket.gate.matches(root, incarnation)
        }) && self.ready.is_none()
    }

    pub(crate) fn prepare_publication_with<E>(
        &mut self,
        prepare: impl FnOnce(
            RootMemberIntroductionV1,
        )
            -> Result<PreparedRootMemberPublicationV1, (E, RootMemberIntroductionV1)>,
    ) -> Result<(), E> {
        let Some(ticket) = self.pending.take() else {
            return Ok(());
        };
        match prepare(ticket) {
            Ok(ready) => {
                self.ready = Some(ready);
                Ok(())
            }
            Err((error, ticket)) => {
                self.pending = Some(ticket);
                Err(error)
            }
        }
    }

    pub(crate) fn publication_ready(&self, pid: u32, root: u64) -> bool {
        self.pending.is_none()
            && self
                .ready
                .as_ref()
                .is_none_or(|ready| ready.matches(pid, root))
    }

    pub(crate) fn commit_after_proc_visible_infallible(&mut self) {
        assert!(
            self.pending.is_none(),
            "Proc publication lacks prepared member custody"
        );
        if let Some(ready) = self.ready.take() {
            ready.commit_after_member_visible_infallible();
        }
    }
}

/// Only participant exclusion. It does not confer memory mutation, CPU
/// execution exclusion, selector exchange, or old-root reclamation authority.
#[must_use = "participant exclusion must survive its transaction or be explicitly dropped"]
#[derive(Debug)]
pub struct RootMemberExclusionV1 {
    gate: RootMemberAdmissionV1,
    nonce: u64,
    armed: bool,
}

impl RootMemberExclusionV1 {
    pub fn matches(&self, root: u64, incarnation: u64) -> bool {
        self.armed
            && self.gate.matches(root, incarnation)
            && self.gate.0.state.lock().excluded == Some(self.nonce)
    }

    #[cfg(any(test, kagiroi_linux_personality_active))]
    pub(super) fn holds(&self, gate: &RootMemberAdmissionV1) -> bool {
        Arc::ptr_eq(&self.gate.0, &gate.0) && self.matches(gate.0.root, gate.0.incarnation)
    }

    #[cfg(any(test, kagiroi_linux_personality_active))]
    /// Consume this exact exclusion without opening an introduction window.
    /// This is only participant-lifetime custody; an architecture adapter
    /// still needs the old image's exact selector and memory authorities.
    #[cfg(any(test, target_arch = "aarch64"))]
    pub(crate) fn into_retirement_exact(
        mut self,
        root: u64,
        incarnation: u64,
    ) -> Result<RootMemberRetirementV1, Self> {
        if !self.armed || !self.gate.matches(root, incarnation) {
            return Err(self);
        }
        {
            let mut state = self.gate.0.state.lock();
            if state.pending != 0 || state.excluded != Some(self.nonce) || state.retiring.is_some()
            {
                drop(state);
                return Err(self);
            }
            state.retiring = Some(self.nonce);
            state.excluded = None;
            self.armed = false;
        }
        Ok(RootMemberRetirementV1 {
            gate: self.gate.clone(),
            nonce: self.nonce,
        })
    }
}

impl Drop for RootMemberExclusionV1 {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let mut state = self.gate.0.state.lock();
        assert!(
            state.pending == 0 && state.excluded == Some(self.nonce),
            "root exclusion lost its exact owner"
        );
        state.excluded = None;
        self.armed = false;
    }
}

/// A retained exclusion against new root introductions, acquired while the
/// existing retirement is still reversible. It grants no reclamation authority.
#[must_use = "root retirement exclusion must survive abort or terminal completion"]
#[derive(Debug)]
#[cfg(any(test, target_arch = "aarch64"))]
pub(crate) struct RootMemberRetirementV1 {
    gate: RootMemberAdmissionV1,
    nonce: u64,
}

#[cfg(any(test, target_arch = "aarch64"))]
impl RootMemberRetirementV1 {
    pub(crate) fn retains_root(&self, root: u64) -> bool {
        self.gate.0.root == root && self.gate.0.state.lock().retiring == Some(self.nonce)
    }
}

#[cfg(any(test, target_arch = "aarch64"))]
impl Drop for RootMemberRetirementV1 {
    fn drop(&mut self) {
        let mut state = self.gate.0.state.lock();
        assert!(
            state.pending == 0 && state.excluded.is_none() && state.retiring == Some(self.nonce),
            "root retirement lost its exact owner"
        );
        state.retiring = None;
    }
}

#[cfg(test)]
mod tests {
    use super::{RootMemberAdmissionErrorV1 as Error, RootMemberAdmissionV1};

    #[test]
    fn image_exclusion_transfers_to_retirement_without_a_ticket_window() {
        let gate = RootMemberAdmissionV1::try_new(0x4000, 7).unwrap();
        let exclusion = gate.exclude().unwrap();
        let exclusion = exclusion.into_retirement_exact(0x4000, 8).unwrap_err();
        assert!(gate.is_excluded());
        assert!(matches!(gate.introduce(4103), Err(Error::Busy)));
        let retirement = exclusion.into_retirement_exact(0x4000, 7).unwrap();
        assert!(!gate.is_excluded());
        assert!(!gate.is_idle());
        assert!(retirement.retains_root(0x4000));
        assert!(matches!(gate.introduce(4103), Err(Error::Busy)));
        assert!(matches!(gate.exclude(), Err(Error::Busy)));
        assert!(matches!(gate.reserve_retirement(), Err(Error::Busy)));
        drop(retirement);
        let ticket = gate.introduce(4103).unwrap();
        drop(ticket);
        assert!(gate.is_idle());
    }

    #[test]
    fn root_member_nonce_exhaustion_leaves_pending_and_fences_unchanged() {
        let gate = RootMemberAdmissionV1::try_new(0x4000, 7).unwrap();
        gate.0.state.lock().next_nonce = u64::MAX;
        assert!(matches!(gate.introduce(4103), Err(Error::Exhausted)));
        assert!(matches!(gate.exclude(), Err(Error::Exhausted)));
        assert!(matches!(gate.reserve_retirement(), Err(Error::Exhausted)));
        assert!(gate.is_idle());
    }

    #[test]
    fn root_member_foreign_incarnation_or_full_pid_cannot_convert_an_introduction() {
        let gate = RootMemberAdmissionV1::try_new(0x4000, 7).unwrap();
        let reused = RootMemberAdmissionV1::try_new(0x4000, 8).unwrap();
        let ticket = gate.introduce(4103).unwrap();
        let ticket = reused.prepare_publication(ticket, 4103).unwrap_err();
        let ticket = gate.prepare_publication(ticket, 8199).unwrap_err();
        assert!(!gate.is_idle());
        drop(ticket);
        assert!(gate.is_idle() && reused.is_idle());
    }
}
