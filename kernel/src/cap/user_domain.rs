//! Generation-stable identity domains and attenuation of their authority.
use super::credentials::{Credentials, Ids};
use super::user_id_map::{
    CAP_SETFCAP, CAP_SYS_ADMIN, CAP_SYS_CHROOT, Caps, File, Maps, OVERFLOW_ID, WriteError,
};
use crate::sync::Mutex;
use abi::errno::{EAGAIN, EINVAL, EPERM};
use abi::linux_credentials::{IdUpdate, MapRead, MapWrite};
use alloc::sync::Arc;
use core::sync::atomic::{AtomicU64, Ordering};

#[derive(Debug)]
pub(crate) struct Domain {
    inode: u64,
    parent: Option<Arc<Domain>>,
    outer_uid: u32,
    outer_gid: u32,
    maps: Mutex<Maps>,
}

#[derive(Clone, Default)]
pub(crate) struct Membership {
    domain: Option<Arc<Domain>>,
    caps: Caps,
}

/// A retained domain mapping and its shared position. Duplicating a
/// descriptor retains this same object and the opener's authority.
#[derive(Debug)]
pub(crate) struct MapDescription {
    domain: Option<Arc<Domain>>,
    file: File,
    opener: Caps,
    position: Mutex<usize>,
}

impl MapDescription {
    pub(crate) fn new(member: &Membership, file: File) -> Self {
        Self {
            domain: member.domain.clone(),
            file,
            opener: member.caps,
            position: Mutex::new(0),
        }
    }

    pub(crate) fn identity(&self) -> u64 {
        self.domain.as_ref().map_or(INITIAL_INODE, |d| d.identity())
    }

    pub(crate) fn file(&self) -> File {
        self.file
    }

    pub(crate) fn owned_by(&self, member: &Membership) -> bool {
        member.owns(self.domain.as_ref())
    }

    pub(crate) fn position(&self) -> u64 {
        *self.position.lock() as u64
    }

    fn snapshot(&self) -> MapRead {
        match self.domain.as_deref() {
            Some(domain) => domain.snapshot(self.file),
            None if self.file == File::Setgroups => MapRead::Groups(true),
            None => MapRead::Identity,
        }
    }

    pub(crate) fn read_facts(&self) -> (u64, MapRead) {
        let position = self.position.lock();
        (*position as u64, self.snapshot())
    }

    pub(crate) fn finish_read(
        &self,
        expected: u64,
        requested: usize,
        length: usize,
        deliver: impl FnOnce() -> Result<(), isize>,
    ) -> Result<(), isize> {
        let mut position = self.position.lock();
        let remaining = self
            .snapshot()
            .presentation_size()
            .saturating_sub(*position);
        if expected != *position as u64 || length != requested.min(remaining) {
            return Err(-EAGAIN);
        }
        deliver()?;
        *position += length;
        Ok(())
    }

    pub(crate) fn finish_write(
        &self,
        expected: u64,
        count: usize,
        update: Option<MapWrite>,
    ) -> Result<(), isize> {
        let mut position = self.position.lock();
        if expected != *position as u64 {
            return Err(-EAGAIN);
        }
        if *position != 0 {
            return Err(-EINVAL);
        }
        self.domain
            .as_ref()
            .ok_or(-EPERM)?
            .write(self.file, update, self.opener)
            .map_err(|error| match error {
                WriteError::Invalid => -EINVAL,
                WriteError::Denied => -EPERM,
            })?;
        *position = count;
        Ok(())
    }
}

impl Domain {
    fn outer(&self, file: File) -> u32 {
        if file == File::Uid {
            self.outer_uid
        } else {
            self.outer_gid
        }
    }

    fn project(&self, file: File, outer: u32) -> Option<u32> {
        (self.outer(file) == outer)
            .then(|| self.maps.lock().mapping(file))
            .flatten()
            .map(|m| m.inside)
    }

    fn depth(&self) -> usize {
        let mut n = 1;
        let mut p = self.parent.as_deref();
        while let Some(parent) = p {
            n += 1;
            p = parent.parent.as_deref();
        }
        n
    }

    pub(crate) fn identity(&self) -> u64 {
        self.inode
    }

    pub(crate) fn snapshot(&self, file: File) -> MapRead {
        self.maps.lock().snapshot(file)
    }

    pub(crate) fn write(
        &self,
        file: File,
        update: Option<MapWrite>,
        opener: Caps,
    ) -> Result<(), WriteError> {
        self.maps.lock().write(file, update, opener)
    }
}

impl Membership {
    /// Create a child identity domain from already-held outer IDs.
    pub(crate) fn create_child(&self, outer: Credentials) -> Result<Self, isize> {
        let uid = outer.uid.effective;
        let gid = outer.gid.effective;
        if uid == 0 || gid == 0 || outer.uid.values() != [uid; 3] || outer.gid.values() != [gid; 3]
        {
            return Err(-abi::errno::EPERM);
        }
        let parent = self.domain.clone();
        let (parent_uid, parent_gid, groups) = if let Some(p) = &parent {
            if p.depth() >= 32 {
                return Err(-abi::errno::ENOSPC);
            }
            (
                p.project(File::Uid, uid).ok_or(-abi::errno::EPERM)?,
                p.project(File::Gid, gid).ok_or(-abi::errno::EPERM)?,
                p.maps.lock().groups_allowed,
            )
        } else {
            (uid, gid, true)
        };
        let parent_could_setfcap = self.caps.effective & CAP_SETFCAP != 0;
        Ok(Self {
            domain: Some(
                Arc::try_new(Domain {
                    inode: NEXT_DOMAIN
                        .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
                            (n < (u64::MAX >> 2)).then_some(n + 1)
                        })
                        .map_err(|_| -abi::errno::ENOSPC)?,
                    parent,
                    outer_uid: uid,
                    outer_gid: gid,
                    maps: Mutex::new(Maps::new(
                        parent_uid,
                        parent_gid,
                        groups,
                        parent_could_setfcap,
                    )),
                })
                .map_err(|_| -abi::errno::ENOMEM)?,
            ),
            caps: Caps::child(),
        })
    }

    pub(crate) fn domain(&self) -> Option<&Arc<Domain>> {
        self.domain.as_ref()
    }

    pub(crate) fn identity(&self) -> u64 {
        self.domain
            .as_ref()
            .map_or(INITIAL_INODE, |domain| domain.inode)
    }

    pub(crate) fn owns(&self, held: Option<&Arc<Domain>>) -> bool {
        match (held, &self.domain) {
            (Some(held), Some(current)) => Arc::ptr_eq(held, current),
            (None, None) => true,
            _ => false,
        }
    }

    pub(crate) fn capabilities(&self) -> Caps {
        self.caps
    }

    pub(crate) fn attenuate(&mut self, requested: Caps) -> bool {
        self.caps.reduce(requested)
    }

    pub(crate) fn is_initial(&self) -> bool {
        self.domain.is_none()
    }
    pub(crate) fn can_create_pid_namespace(&self) -> bool {
        self.domain.is_some() && self.caps.effective & CAP_SYS_ADMIN != 0
    }

    pub(crate) fn ids(&self, creds: Credentials) -> Credentials {
        let Some(domain) = &self.domain else {
            return creds;
        };
        let project = |file, ids: Ids| {
            let [real, effective, saved] = ids
                .values()
                .map(|v| domain.project(file, v).unwrap_or(OVERFLOW_ID));
            Ids {
                real,
                effective,
                saved,
            }
        };
        Credentials {
            uid: project(File::Uid, creds.uid),
            gid: project(File::Gid, creds.gid),
        }
    }

    pub(crate) fn outer_request(&self, user: bool, requested: IdUpdate) -> Result<IdUpdate, isize> {
        let Some(domain) = &self.domain else {
            return Ok(requested);
        };
        let file = if user { File::Uid } else { File::Gid };
        let mapping = domain.maps.lock().mapping(file);
        let mut translated = requested;
        for val in translated.iter_mut().flatten() {
            if mapping.is_none_or(|m| m.inside != *val) {
                return Err(-abi::errno::EINVAL);
            }
            *val = domain.outer(file);
        }
        Ok(translated)
    }

    /// A delegated exec may outlive its caller's current scheduling slice.
    /// Both one-shot mappings must be immutable before its loader can use them.
    pub(crate) fn exec_ids(&self, creds: Credentials) -> Result<(u64, Credentials), isize> {
        let Some(domain) = &self.domain else {
            return Ok((INITIAL_INODE, creds));
        };
        {
            let maps = domain.maps.lock();
            if maps.mapping(File::Uid).is_none() || maps.mapping(File::Gid).is_none() {
                return Err(-abi::errno::EAGAIN);
            }
        }
        Ok((domain.inode, self.ids(creds)))
    }

    pub(crate) fn can_chroot(&self) -> bool {
        // CAP_SYS_CHROOT applies in the task's current user namespace.
        self.domain.is_some() && self.caps.effective & CAP_SYS_CHROOT != 0
    }

    /// The same domain, with the same authority in it.
    pub(crate) fn same(&self, other: &Self) -> bool {
        self.caps == other.caps
            && match (&self.domain, &other.domain) {
                (None, None) => true,
                (Some(ours), Some(theirs)) => Arc::ptr_eq(ours, theirs),
                _ => false,
            }
    }

    pub(crate) fn after_exec(&mut self) {
        // No set-ID or file capabilities are granted by exec here.
        self.caps = Caps::default();
    }
}

// nsfs inode values survive descriptor duplication, fork, and unshare. An
// opened namespace descriptor holds the old domain until its last reference.
pub(crate) const INITIAL_INODE: u64 = 1;
static NEXT_DOMAIN: AtomicU64 = AtomicU64::new(2);

#[derive(Debug)]
pub(crate) enum NamespaceNode {
    Namespace(Option<Arc<Domain>>),
    PidNamespace(u64),
    Map(MapDescription),
}

impl NamespaceNode {
    fn inode(&self) -> u64 {
        match self {
            Self::PidNamespace(inode) => *inode,
            Self::Map(map) => map.identity(),
            Self::Namespace(domain) => domain.as_ref().map_or(INITIAL_INODE, |d| d.identity()),
        }
    }

    pub(crate) fn facts(&self) -> abi::proc_self::NamespaceFactsV1 {
        let object = match self {
            Self::Namespace(_) => abi::proc_self::NamespaceObjectV1::User,
            Self::PidNamespace(_) => abi::proc_self::NamespaceObjectV1::Pid,
            Self::Map(map) => map_object(map.file()),
        };
        abi::proc_self::NamespaceFactsV1 {
            object,
            identity: self.inode(),
        }
    }
}

pub(crate) fn map_object(file: File) -> abi::proc_self::NamespaceObjectV1 {
    match file {
        File::Uid => abi::proc_self::NamespaceObjectV1::UidMap,
        File::Gid => abi::proc_self::NamespaceObjectV1::GidMap,
        File::Setgroups => abi::proc_self::NamespaceObjectV1::Setgroups,
    }
}

#[derive(Debug)]
pub(crate) struct NamespaceDescription {
    pub(crate) node: NamespaceNode,
}
