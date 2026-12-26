//! Kernel-owned real, effective and saved IDs. The Linux adapter normalizes
//! requests before admission; authorization uses outer IDs only.
use abi::linux_credentials::IdUpdate;
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Ids {
    pub(crate) real: u32,
    pub(crate) effective: u32,
    pub(crate) saved: u32,
}

impl Ids {
    pub(crate) fn values(self) -> [u32; 3] {
        [self.real, self.effective, self.saved]
    }

    fn changed(self, requested: IdUpdate, privileged: bool) -> Option<Self> {
        let old = self.values();
        let new = core::array::from_fn::<_, 3, _>(|i| requested[i].unwrap_or(old[i]));
        if !privileged && new.iter().any(|id| !old.contains(id)) {
            return None;
        }
        Some(Self {
            real: new[0],
            effective: new[1],
            saved: new[2],
        })
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Credentials {
    pub(crate) uid: Ids,
    pub(crate) gid: Ids,
}

impl Credentials {
    pub(crate) fn user(uid: u32, gid: u32) -> Self {
        let all = |id| Ids {
            real: id,
            effective: id,
            saved: id,
        };
        Self {
            uid: all(uid),
            gid: all(gid),
        }
    }

    /// Compare only outer identities. A private domain may project the
    /// same local ID for two unrelated subjects.
    pub(crate) fn may_signal(self, target: Self) -> bool {
        let allowed = [target.uid.real, target.uid.saved];
        allowed.contains(&self.uid.effective) || allowed.contains(&self.uid.real)
    }

    /// Crossing a group or narrowing a shared directory requires all six
    /// outer identifiers to have relinquished the initial authority.
    pub(crate) fn holds_root_id(self) -> bool {
        self.uid.values().contains(&0) || self.gid.values().contains(&0)
    }

    pub(crate) fn after_exec(&mut self) {
        // Every successful non-set-ID exec copies effective IDs to saved IDs.
        self.uid.saved = self.uid.effective;
        self.gid.saved = self.gid.effective;
    }

    pub(crate) fn apply_update(&mut self, user: bool, requested: IdUpdate) -> bool {
        // The initial root personality has the ID-setting authority.
        // No executable, file mode, namespace or child confers it on a user.
        let privileged = self.uid.effective == 0;
        let ids = if user { &mut self.uid } else { &mut self.gid };
        let Some(next) = ids.changed(requested, privileged) else {
            return false;
        };
        *ids = next;
        true
    }
}
