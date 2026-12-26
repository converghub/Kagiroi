// Retain known child custody after invalidation until an authoritative reap.
// Two slots cover a primary response and one conflicting PID. Further distinct
// responses stay quarantined in transport; completed identities are not reused.
// Callers must bind the PID to their spawn trace. exo_wait is a liveness/reap
// observation, not a Kernel parent-child authorization check.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Slot {
    Empty,
    Pending { pid: u32, signal_attempted: bool },
    Reaped { pid: u32 },
}

impl Slot {
    fn pid(self) -> Option<u32> {
        match self {
            Self::Empty => None,
            Self::Pending { pid, .. } | Self::Reaped { pid } => Some(pid),
        }
    }
}

pub(crate) struct OwnedChildCleanup {
    slots: [Slot; 2],
}

impl OwnedChildCleanup {
    pub(crate) const fn new() -> Self {
        Self {
            slots: [Slot::Empty; 2],
        }
    }

    pub(crate) fn can_track(&self, pids: &[u32]) -> bool {
        if pids
            .iter()
            .any(|&pid| pid != 0 && !abi::proc::is_dynamic_pid_v1(pid))
        {
            return false;
        }
        let required = pids
            .iter()
            .enumerate()
            .filter(|(index, pid)| {
                **pid != 0
                    && !self.slots.iter().any(|slot| slot.pid() == Some(**pid))
                    && !pids[..*index].contains(pid)
            })
            .count();
        required
            <= self
                .slots
                .iter()
                .filter(|slot| **slot == Slot::Empty)
                .count()
    }

    pub(crate) fn track(&mut self, pid: u32) -> bool {
        if !abi::proc::is_dynamic_pid_v1(pid) {
            return false;
        }
        if self.slots.iter().any(|slot| slot.pid() == Some(pid)) {
            return true;
        }
        let Some(slot) = self.slots.iter_mut().find(|slot| **slot == Slot::Empty) else {
            return false;
        };
        *slot = Slot::Pending {
            pid,
            signal_attempted: false,
        };
        true
    }

    pub(crate) fn track_pair(&mut self, pids: &[u32; 2]) -> bool {
        if !self.can_track(pids) {
            return false;
        }
        let mut candidate = Self { slots: self.slots };
        for &pid in pids {
            if pid != 0 && !candidate.track(pid) {
                return false;
            }
        }
        self.slots = candidate.slots;
        true
    }

    /// Preserve a terminal observation already consumed by this executor.
    /// Repeating wait cannot recover that status from a destructive wait API.
    pub(crate) fn record_reaped(&mut self, pid: u32) -> bool {
        if !self.track(pid) {
            return false;
        }
        let Some(slot) = self.slots.iter_mut().find(|slot| slot.pid() == Some(pid)) else {
            return false;
        };
        *slot = Slot::Reaped { pid };
        true
    }

    pub(crate) fn track_responses(
        &mut self,
        response: &abi::spawn::SpawnResponseV2,
        conflicting: Option<&abi::spawn::SpawnResponseV2>,
    ) -> bool {
        let valid = |value: &abi::spawn::SpawnResponseV2| {
            value.status == abi::spawn::SPAWN_RESP_STATUS_OK
                && value.req_seq != 0
                && abi::proc::is_dynamic_pid_v1(value.pid)
        };
        if !valid(response)
            || conflicting.is_some_and(|other| !valid(other) || other.req_seq != response.req_seq)
        {
            return false;
        }
        self.track_pair(&[response.pid, conflicting.map_or(0, |other| other.pid)])
    }

    /// One liveness/reap observation per bound child per existing runtime tick.
    /// A signal result (including success) never substitutes for a terminal wait.
    pub(crate) fn poll<W, K>(
        &mut self,
        mut wait: impl FnMut(u32) -> Result<Option<i32>, W>,
        mut kill: impl FnMut(u32) -> Result<(), K>,
    ) {
        for slot in &mut self.slots {
            let Slot::Pending {
                pid,
                signal_attempted,
            } = slot
            else {
                continue;
            };
            match wait(*pid) {
                Ok(Some(_)) => *slot = Slot::Reaped { pid: *pid },
                Ok(None) if !*signal_attempted => {
                    // Set before the effect. An error may be outcome-unknown;
                    // retain custody and observe rather than reissuing a signal.
                    *signal_attempted = true;
                    let _ = kill(*pid);
                }
                Ok(None) | Err(_) => {}
            }
        }
    }
}
