//! ID maps for user namespaces created by an unprivileged process. The only
//! outer identity such a creator can delegate is its own mapped identity.
pub(crate) use abi::linux_credentials::{MapFile as File, Mapping};
use abi::linux_credentials::{MapRead, MapWrite};

pub(crate) const OVERFLOW_ID: u32 = 65_534;
pub(crate) const CAP_SETGID: u64 = 1 << 6;
pub(crate) const CAP_SETUID: u64 = 1 << 7;

pub(crate) const CAP_SYS_CHROOT: u64 = 1 << 18;
pub(crate) const CAP_SYS_ADMIN: u64 = 1 << 21;
pub(crate) const CAP_SETFCAP: u64 = 1 << 31;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Caps {
    pub effective: u64,
    pub permitted: u64,
    pub inheritable: u64,
}

impl Caps {
    pub(crate) fn child() -> Self {
        let mask = CAP_SETUID | CAP_SETGID | CAP_SYS_CHROOT | CAP_SYS_ADMIN | CAP_SETFCAP;
        Self {
            effective: mask,
            permitted: mask,
            inheritable: 0,
        }
    }

    pub(crate) fn reduce(&mut self, new: Self) -> bool {
        if new.effective & !new.permitted != 0
            || new.permitted & !self.permitted != 0
            || new.inheritable & !(self.inheritable | self.permitted) != 0
        {
            return false;
        }
        *self = new;
        true
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WriteError {
    Invalid,
    Denied,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Maps {
    parent_could_setfcap: bool,
    parent_uid: u32,
    parent_gid: u32,
    uid: Option<Mapping>,
    gid: Option<Mapping>,
    pub(crate) groups_allowed: bool,
}

impl Maps {
    pub(crate) fn new(
        parent_uid: u32,
        parent_gid: u32,
        groups_allowed: bool,
        parent_could_setfcap: bool,
    ) -> Self {
        Self {
            parent_could_setfcap,
            parent_uid,
            parent_gid,
            uid: None,
            gid: None,
            groups_allowed,
        }
    }

    pub(crate) fn mapping(self, file: File) -> Option<Mapping> {
        match file {
            File::Uid => self.uid,
            File::Gid => self.gid,
            File::Setgroups => None,
        }
    }

    pub(crate) fn snapshot(self, file: File) -> MapRead {
        if file == File::Setgroups {
            MapRead::Groups(self.groups_allowed)
        } else {
            MapRead::Map(self.mapping(file))
        }
    }

    pub(crate) fn write(
        &mut self,
        file: File,
        update: Option<MapWrite>,
        caps: Caps,
    ) -> Result<(), WriteError> {
        if caps.effective & CAP_SYS_ADMIN == 0 {
            return Err(WriteError::Denied);
        }
        let entry = match (file, update) {
            (File::Setgroups, Some(MapWrite::Groups(allow))) => {
                if (!allow && self.gid.is_some()) || (allow && !self.groups_allowed) {
                    return Err(WriteError::Denied);
                }
                self.groups_allowed = allow;
                return Ok(());
            }
            (File::Uid | File::Gid, Some(MapWrite::Map(entry))) => entry,
            _ => return Err(WriteError::Invalid),
        };
        if file == File::Uid && entry.parent == 0 && !self.parent_could_setfcap {
            return Err(WriteError::Denied);
        }
        let (slot, owner) = match file {
            File::Uid => (&mut self.uid, self.parent_uid),
            File::Gid if !self.groups_allowed => (&mut self.gid, self.parent_gid),
            _ => return Err(WriteError::Denied),
        };
        if slot.is_some() || owner != entry.parent {
            return Err(WriteError::Denied);
        }
        *slot = Some(entry);
        Ok(())
    }
}
