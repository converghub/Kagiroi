//! An image grant stays with its issuing group and exact subject. Shared
//! references observe revocation even if the original PID remains in use.
use alloc::sync::Arc;
use core::sync::atomic::{AtomicBool, Ordering};

#[derive(Debug)]
pub(crate) struct ImageGrant<I, R> {
    pub(crate) leader: u32,
    pub(crate) ids: I,
    pub(crate) resource: R,
    live: AtomicBool,
}

impl<I: PartialEq, R> ImageGrant<I, R> {
    pub(crate) fn new(leader: u32, ids: I, resource: R) -> Self {
        Self {
            leader,
            ids,
            resource,
            live: AtomicBool::new(true),
        }
    }

    pub(crate) fn active(&self, ids: I, original_domain: bool, narrowed: bool) -> bool {
        self.live.load(Ordering::Acquire) && self.ids == ids && original_domain && !narrowed
    }

    pub(crate) fn endorsed(
        &self,
        ids: I,
        original_domain: bool,
        narrowed: bool,
        expected: abi::proof::Digest256,
        presented: Option<abi::proof::Digest256>,
    ) -> bool {
        presented == Some(expected) && self.active(ids, original_domain, narrowed)
    }

    pub(crate) fn revoke(&self) {
        self.live.store(false, Ordering::Release);
    }
}

/// An image-local resource may be shared by threads of its issuing group.
/// Detaching a fork child only drops its reference. Replacing the issuing
/// image invalidates all copies, including ones retained by sibling threads.
#[derive(Clone)]
pub(crate) struct ImageSlot<I, R>(Option<Arc<ImageGrant<I, R>>>);

impl<I, R> Default for ImageSlot<I, R> {
    fn default() -> Self {
        Self(None)
    }
}

impl<I: PartialEq, R> ImageSlot<I, R> {
    pub(crate) fn issue(leader: u32, ids: I, resource: Option<R>) -> Result<Self, isize> {
        let grant = resource
            .map(|value| Arc::try_new(ImageGrant::new(leader, ids, value)))
            .transpose()
            .map_err(|_| -abi::errno::ENOMEM)?;
        Ok(Self(grant))
    }

    pub(crate) fn as_ref(&self) -> Option<&ImageGrant<I, R>> {
        self.0.as_deref()
    }

    pub(crate) fn inherit(&mut self, group: u32) {
        let _ = self.0.take_if(|grant| grant.leader != group);
    }

    pub(crate) fn revoke(&mut self) {
        if let Some(grant) = self.0.take() {
            grant.revoke();
        }
    }
}

/// The child may present its issuer's grant exactly once, on image replacement.
/// A delegate has a separate revocation cell shared only by its own threads.
/// No state can both exercise a grant and offer it as a candidate.
#[derive(Clone)]
pub(crate) struct ImageAuthority<I, R>(Role<I, R>);

#[derive(Clone)]
enum Role<I, R> {
    Empty,
    Issuer(Arc<ImageGrant<I, R>>),
    Candidate(Arc<ImageGrant<I, R>>),
    Delegate(Arc<ImageGrant<I, R>>, Arc<Actor>),
}

struct Actor {
    leader: u32,
    live: AtomicBool,
}

impl<I, R> Default for ImageAuthority<I, R> {
    fn default() -> Self {
        Self(Role::Empty)
    }
}

impl<I: PartialEq, R> ImageAuthority<I, R> {
    pub(crate) fn issued(grant: Option<Arc<ImageGrant<I, R>>>) -> Self {
        Self(grant.map_or(Role::Empty, Role::Issuer))
    }

    pub(crate) fn candidate(&self) -> Option<&ImageGrant<I, R>> {
        match &self.0 {
            Role::Candidate(grant) => Some(grant),
            _ => None,
        }
    }

    pub(crate) fn inherit(
        &self,
        group: u32,
        permitted: impl FnOnce(&ImageGrant<I, R>) -> bool,
    ) -> Self {
        Self(match &self.0 {
            Role::Issuer(grant) if grant.leader == group => Role::Issuer(grant.clone()),
            Role::Issuer(grant) if permitted(grant) => Role::Candidate(grant.clone()),
            Role::Delegate(grant, actor) if actor.leader == group => {
                Role::Delegate(grant.clone(), actor.clone())
            }
            _ => Role::Empty,
        })
    }

    pub(crate) fn holder<'a>(
        &self,
        group: u32,
        permitted: impl FnOnce(&ImageGrant<I, R>) -> bool,
        lookup: impl FnOnce(u32) -> Option<(I, &'a Self)>,
    ) -> Option<u32>
    where
        Self: 'a,
    {
        let grant = match &self.0 {
            Role::Issuer(grant) if grant.leader == group => grant,
            Role::Delegate(grant, actor)
                if actor.leader == group && actor.live.load(Ordering::Acquire) =>
            {
                let (ids, issuer) = lookup(grant.leader)?;
                if ids != grant.ids
                    || !matches!(&issuer.0, Role::Issuer(owner) if Arc::ptr_eq(grant, owner))
                {
                    return None;
                }
                grant
            }
            _ => return None,
        };
        permitted(grant).then_some(grant.leader)
    }

    /// Allocate before the exchange. Dropping a prepared replacement never
    /// changes the actor or the issuer, including when preparation rolls back.
    pub(crate) fn prepare_exec(
        &self,
        leader: u32,
        admitted: impl FnOnce(&ImageGrant<I, R>) -> bool,
    ) -> Result<Self, isize> {
        let Role::Candidate(grant) = &self.0 else {
            return Ok(Self::default());
        };
        if !admitted(grant) {
            return Ok(Self::default());
        }
        let actor = Arc::try_new(Actor {
            leader,
            live: AtomicBool::new(true),
        })
        .map_err(|_| -abi::errno::ENOMEM)?;
        Ok(Self(Role::Delegate(grant.clone(), actor)))
    }

    fn revoke(&self, exiting: Option<u32>) {
        match &self.0 {
            Role::Issuer(grant) if exiting.is_none_or(|pid| pid == grant.leader) => grant.revoke(),
            Role::Delegate(_, actor) if exiting.is_none_or(|pid| pid == actor.leader) => {
                actor.live.store(false, Ordering::Release);
            }
            _ => {}
        }
    }

    pub(crate) fn retire(&self, pid: u32) {
        self.revoke(Some(pid));
    }

    pub(crate) fn commit_exec(&mut self, next: Self) -> Option<&ImageGrant<I, R>> {
        self.revoke(None);
        *self = next;
        match &self.0 {
            Role::Delegate(grant, _) => Some(grant),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ImagePrepareError {
    LockContended,
    Rejected(isize),
}

impl From<isize> for ImagePrepareError {
    fn from(errno: isize) -> Self {
        Self::Rejected(errno)
    }
}

/// Only a failed nonblocking acquire permits another poll of the same image.
pub(crate) fn image_prepare_guard<T>(
    lock: &crate::sync::Mutex<T>,
) -> Result<crate::sync::MutexGuard<'_, T>, ImagePrepareError> {
    lock.try_lock().ok_or(ImagePrepareError::LockContended)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_image_slot_survives_sibling_fork_but_not_replacement_or_pid_reuse() {
        let mut owner = ImageSlot::issue(41, 7, Some((5, 12))).unwrap();
        let mut sibling = owner.clone();
        sibling.inherit(41);
        let mut child = owner.clone();
        child.inherit(42);
        assert!(child.as_ref().is_none());
        let held = sibling.as_ref().unwrap();
        assert_eq!(held.resource, (5, 12));
        assert!(held.active(7, true, false));
        assert!(!held.active(8, true, false));
        assert!(!held.active(7, false, false));
        assert!(!held.active(7, true, true));
        owner.revoke();
        assert!(owner.as_ref().is_none());
        let successor = ImageSlot::issue(41, 7, Some((5, 12))).unwrap();
        assert!(successor.as_ref().unwrap().active(7, true, false));
        assert!(!held.active(7, true, false));
        let empty = ImageSlot::<_, ()>::issue(41, 7, None).unwrap();
        assert!(empty.as_ref().is_none());
    }

    #[test]
    fn image_prepare_contention_releases_partial_guards_and_preserves_terminal_errno() {
        use crate::sync::Mutex;
        let first = Mutex::new(7);
        let last = Mutex::new(11);
        let check = |expected| -> Result<(), ImagePrepareError> {
            let first = image_prepare_guard(&first)?;
            let last = image_prepare_guard(&last)?;
            if (*first, *last) != expected {
                return Err((-abi::errno::EBUSY).into());
            }
            Ok(())
        };
        let held = last.lock();
        assert_eq!(check((7, 11)), Err(ImagePrepareError::LockContended));
        assert_eq!(*first.try_lock().unwrap(), 7);
        drop(held);
        assert_eq!(check((7, 11)), Ok(()));
        assert_eq!(
            check((7, 12)),
            Err(ImagePrepareError::Rejected(-abi::errno::EBUSY))
        );
    }

    #[test]
    fn only_an_endorsed_image_of_an_unchanged_candidate_becomes_the_delegate() {
        use abi::proof::Digest256;
        let image = Digest256::from_bytes([0x41; 32]);
        let other = Digest256::from_bytes([0x42; 32]);
        let grant = ImageGrant::new(0x1001, 1001, image);
        assert_eq!(grant.leader, 0x1001);
        for (presented, ids, initial, narrowed) in [
            (None, 1001, true, false),
            (Some(other), 1001, true, false),
            (Some(image), 2002, true, false),
            (Some(image), 1001, false, false),
            (Some(image), 1001, true, true),
        ] {
            assert!(!grant.endorsed(ids, initial, narrowed, grant.resource, presented));
        }
        assert!(grant.endorsed(1001, true, false, image, Some(image)));
        let retained = &grant;
        grant.revoke();
        assert!(!retained.endorsed(1001, true, false, image, Some(image)));
    }

    #[test]
    fn only_direct_candidates_can_delegate_and_reused_ids_cannot_substitute_an_issuer() {
        let issue = || ImageAuthority::issued(Some(Arc::new(ImageGrant::new(11, 7, ()))));
        let owner = issue();
        let other = issue();
        let active = |g: &ImageGrant<i32, ()>| g.active(7, true, false);
        let mut child = owner.inherit(12, active);
        assert!(child.candidate().is_some());
        assert!(child.holder(12, active, |_| Some((7, &owner))).is_none());
        assert!(child.inherit(13, active).candidate().is_none());
        assert!(owner.inherit(12, |_| false).candidate().is_none());
        let denied = child.prepare_exec(12, |_| false).unwrap();
        assert!(denied.holder(12, active, |_| Some((7, &owner))).is_none());
        drop(child.prepare_exec(12, active).unwrap());
        assert!(child.candidate().is_some());
        let prepared = child.prepare_exec(12, active).unwrap();
        assert_eq!(child.commit_exec(prepared).unwrap().leader, 11);
        assert!(child.candidate().is_none());
        assert!(child.inherit(13, active).candidate().is_none());
        assert!(child.holder(12, active, |_| Some((7, &other))).is_none());
        assert!(child.holder(12, active, |_| Some((8, &owner))).is_none());
        assert!(child.holder(13, active, |_| Some((7, &owner))).is_none());
        let peer = child.inherit(12, active);
        child.retire(13);
        assert_eq!(peer.holder(12, active, |_| Some((7, &owner))), Some(11));
        child.retire(12);
        assert!(peer.holder(12, active, |_| Some((7, &owner))).is_none());
        assert_eq!(owner.holder(11, active, |_| None), Some(11));
    }

    #[test]
    fn replacing_either_image_revokes_all_copies_of_its_role() {
        let mut owner = ImageAuthority::issued(Some(Arc::new(ImageGrant::new(11, 7, ()))));
        let active = |g: &ImageGrant<i32, ()>| g.active(7, true, false);
        let issuer = owner.inherit(11, active);
        let candidate = owner.inherit(12, active);
        let mut actor = candidate.prepare_exec(12, active).unwrap();
        let peer = actor.inherit(12, active);
        assert!(actor.commit_exec(ImageAuthority::default()).is_none());
        assert!(peer.holder(12, active, |_| Some((7, &issuer))).is_none());
        let other = candidate.prepare_exec(14, active).unwrap();
        assert_eq!(other.holder(14, active, |_| Some((7, &issuer))), Some(11));
        assert!(owner.commit_exec(ImageAuthority::default()).is_none());
        assert!(issuer.holder(11, active, |_| None).is_none());
        assert!(other.holder(14, active, |_| Some((7, &issuer))).is_none());
    }
}
