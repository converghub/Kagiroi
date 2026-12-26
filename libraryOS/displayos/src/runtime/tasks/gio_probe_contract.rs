//! One fixed GIO child. A wait status, producer closure and post-exit drain
//! are distinct observations; only an exact snapshot release permits a kill.
use libos_common::gio_probe::{
    self as wire, FrozenRecordV1, Reason, SnapshotReleasedV1, SpawnIdentityV1, SpecV1,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Phase {
    Queued,
    Running,
    StopReady,
    Released,
    Draining,
    Terminal,
}
#[derive(Clone, Copy)]
pub(crate) struct Child {
    pub pid: u32,
    pub exit: Option<i32>,
    pub kill_attempted: bool,
    pub kill_status: u32,
}
impl Child {
    const fn empty() -> Self {
        Self {
            pid: 0,
            exit: None,
            kill_attempted: false,
            kill_status: 0,
        }
    }
}
pub(crate) struct Owner {
    pub spec: SpecV1,
    pub trace: u64,
    pub sequence: u64,
    pub pid: u32,
    pub identity: Option<SpawnIdentityV1>,
    pub phase: Phase,
    pub exit: Option<i32>,
    pub producer_closed: bool,
    pub drain_empty: u8,
    pub reason: Reason,
    pub snapshot_digest: [u8; 32],
    pub snapshot_available: bool,
    pub stop_digest: [u8; 32],
    pub reserve_digest: [u8; 32],
    pub response_consumed: bool,
    pub spawn_absent_known: bool,
    pub children: [Child; 2],
}
impl Owner {
    pub fn new(spec: SpecV1, trace: u64) -> Option<Self> {
        (spec.valid() && abi::spawn::spawn_trace_requires_stdout_sink_binding(trace)).then_some(
            Self {
                spec,
                trace,
                sequence: 0,
                pid: 0,
                identity: None,
                phase: Phase::Queued,
                exit: None,
                producer_closed: false,
                drain_empty: 0,
                reason: Reason::None,
                snapshot_digest: [0; 32],
                snapshot_available: false,
                stop_digest: [0; 32],
                reserve_digest: [0; 32],
                response_consumed: false,
                spawn_absent_known: false,
                children: [Child::empty(); 2],
            },
        )
    }
    pub fn can_track(&self, pids: &[u32]) -> bool {
        let needed = pids
            .iter()
            .enumerate()
            .filter(|(i, p)| {
                **p != 0 && !self.children.iter().any(|c| c.pid == **p) && !pids[..*i].contains(p)
            })
            .count();
        pids.iter()
            .all(|p| *p == 0 || abi::proc::is_dynamic_pid_v1(*p))
            && needed <= self.children.iter().filter(|c| c.pid == 0).count()
    }
    fn track(&mut self, pid: u32) -> bool {
        if !self.can_track(&[pid]) || pid == 0 {
            return false;
        }
        if self.children.iter().any(|c| c.pid == pid) {
            return true;
        }
        self.children.iter_mut().find(|c| c.pid == 0).unwrap().pid = pid;
        true
    }
    pub fn response(
        &mut self,
        trace: u64,
        response: abi::spawn::SpawnResponseV2,
        identity: Option<SpawnIdentityV1>,
    ) -> bool {
        if self.response_consumed || trace != self.trace || response.req_seq == 0 {
            return false;
        }
        self.response_consumed = true;
        self.sequence = response.req_seq;
        if response.status != abi::spawn::SPAWN_RESP_STATUS_OK
            || response.reason != abi::spawn::SPAWN_REASON_NONE
            || !self.track(response.pid)
        {
            self.reason = Reason::SpawnRejected;
            self.spawn_absent_known = response.pid == 0;
            self.phase = Phase::Draining;
            return false;
        }
        self.pid = response.pid;
        self.identity = identity.filter(|v| {
            v.valid()
                && v.pid == self.pid
                && v.request_seq == self.sequence
                && v.request_trace == self.trace
                && v.image_digest == self.spec.image_digest
                && v.observer_vaddr(&self.spec).is_some()
        });
        if self.identity.is_none() {
            self.reason = Reason::IdentityMissing;
        }
        if self.phase == Phase::Queued {
            self.phase = Phase::Running;
        }
        true
    }
    pub fn late(&mut self, response: abi::spawn::SpawnResponseV2) -> bool {
        if self.sequence != 0 && self.sequence != response.req_seq {
            return false;
        }
        if response.req_seq == 0
            || response.status != abi::spawn::SPAWN_RESP_STATUS_OK
            || !self.track(response.pid)
        {
            return false;
        }
        self.sequence = response.req_seq;
        if self.pid == 0 {
            self.pid = response.pid;
        }
        if self.reason == Reason::None {
            self.reason = Reason::Replay;
        }
        self.spawn_absent_known = false;
        true
    }
    /// Consuming waitpid is the sole source of both actual exit and reap.
    pub fn observed_wait(&mut self, pid: u32, status: i32) -> bool {
        let Some(c) = self.children.iter_mut().find(|c| c.pid == pid) else {
            return false;
        };
        if status < 0 || c.exit.is_some() {
            return false;
        }
        c.exit = Some(status);
        if pid == self.pid {
            self.exit = Some(status);
            if self.phase != Phase::StopReady {
                self.phase = Phase::Draining;
            }
        }
        true
    }
    pub fn mark_stop(&mut self, record: &FrozenRecordV1) -> bool {
        if self.exit.is_some()
            || !matches!(self.phase, Phase::Queued | Phase::Running)
            || record.kind != wire::RecordKind::StopReady
            || record.scope_digest != self.spec.scope_digest
        {
            return false;
        }
        self.stop_digest = record.record_digest;
        if self.reason == Reason::None {
            self.reason = Reason::Deadline;
        }
        self.phase = Phase::StopReady;
        true
    }
    pub fn release(&mut self, ack: SnapshotReleasedV1, record: &FrozenRecordV1) -> bool {
        if self.phase != Phase::StopReady
            || self.snapshot_digest != [0; 32]
            || !ack.matches_frozen(record)
        {
            return false;
        }
        self.snapshot_digest = ack.snapshot_digest;
        self.snapshot_available = ack.snapshot_available;
        self.phase = if self.exit.is_some() {
            Phase::Draining
        } else {
            Phase::Released
        };
        true
    }
    pub fn release_reserved(
        &mut self,
        ack: SnapshotReleasedV1,
        accepted: &wire::SpawnAcceptedV1,
    ) -> bool {
        if self.phase == Phase::Terminal
            || self.snapshot_digest != [0; 32]
            || accepted.spec != self.spec
            || accepted.identity.request_trace != self.trace
            || accepted.identity.pid != self.pid
            || !ack.matches_accepted(accepted)
        {
            return false;
        }
        self.snapshot_digest = ack.snapshot_digest;
        self.snapshot_available = ack.snapshot_available;
        self.reserve_digest = ack.record_digest;
        self.stop_digest = [0; 32];
        if matches!(self.reason, Reason::None | Reason::Deadline) {
            self.reason = Reason::HostReserve;
        }
        self.phase = if self.exit.is_some() {
            Phase::Draining
        } else {
            Phase::Released
        };
        true
    }
    pub fn next_kill(&mut self) -> Option<u32> {
        if self.snapshot_digest == [0; 32] {
            return None;
        }
        let c = self
            .children
            .iter_mut()
            .find(|c| c.pid != 0 && c.exit.is_none() && !c.kill_attempted)?;
        c.kill_attempted = true;
        Some(c.pid)
    }
    pub fn kill_result(&mut self, pid: u32, accepted: bool) {
        if let Some(c) = self
            .children
            .iter_mut()
            .find(|c| c.pid == pid && c.kill_attempted && c.kill_status == 0)
        {
            c.kill_status = if accepted { 1 } else { 2 };
        }
    }
    pub fn all_reaped(&self) -> bool {
        self.pid != 0 && self.children.iter().all(|c| c.pid == 0 || c.exit.is_some())
    }
    pub fn primary(&self) -> Option<Child> {
        self.children
            .iter()
            .copied()
            .find(|c| c.pid == self.pid && c.pid != 0)
    }
    pub fn producer_observation(&mut self, complete: bool, live: bool) {
        if self.all_reaped() && complete && !live {
            self.producer_closed = true;
        }
    }
    pub fn drain(&mut self, empty: bool) {
        if self.exit.is_some() && self.producer_closed && self.phase == Phase::Draining {
            self.drain_empty = if empty {
                self.drain_empty.saturating_add(1)
            } else {
                0
            };
        }
    }
    pub fn drained(&self) -> bool {
        self.all_reaped() && self.producer_closed && self.drain_empty >= 2
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn owner() -> Owner {
        Owner::new(
            SpecV1 {
                scope_digest: [1; 32],
                rootfs_digest: [2; 32],
                image_digest: [3; 32],
                layout_digest: [4; 32],
                observer_link_vaddr: 213208,
                observer_bytes: 97304,
                observer_schema: 2,
                start_ms: 100,
                stop_ms: 120100,
                retire_ms: 150100,
            },
            abi::spawn::SPAWN_TRACE_STDOUT_SINK_BINDING_REQUIRED | 5,
        )
        .unwrap()
    }
    fn response() -> abi::spawn::SpawnResponseV2 {
        abi::spawn::SpawnResponseV2 {
            req_seq: 9,
            status: 0,
            reason: 0,
            pid: 4103,
            cap_count: 0,
        }
    }
    #[test]
    fn empty_is_not_producer_or_exit() {
        let mut o = owner();
        assert!(o.response(o.trace, response(), None));
        for _ in 0..3 {
            o.drain(true);
        }
        assert!(!o.drained());
        o.observed_wait(o.pid, 0);
        for _ in 0..3 {
            o.drain(true);
        }
        assert!(!o.drained());
        o.producer_observation(true, true);
        o.drain(true);
        assert!(!o.drained());
        o.producer_observation(false, false);
        assert!(!o.producer_closed);
        o.producer_observation(true, false);
        o.drain(true);
        o.drain(true);
        assert!(o.drained());
    }
    #[test]
    fn kills_are_only_after_snapshot_release_once() {
        let mut o = owner();
        o.response(o.trace, response(), None);
        o.phase = Phase::StopReady;
        assert_eq!(o.next_kill(), None);
        o.snapshot_digest = [7; 32];
        o.phase = Phase::Released;
        assert_eq!(o.next_kill(), Some(4103));
        o.kill_result(4103, false);
        assert_eq!(o.primary().unwrap().kill_status, 2);
        assert_eq!(o.next_kill(), None);
        assert!(o.observed_wait(4103, 137));
        assert!(!o.observed_wait(4103, 0));
    }
    #[test]
    fn response_wrong_trace_or_replay_is_rejected() {
        let mut o = owner();
        let r = response();
        assert!(!o.response(o.trace ^ 1, r, None));
        assert!(o.response(o.trace, r, None));
        assert_eq!(o.reason, Reason::IdentityMissing);
        assert!(!o.response(o.trace, r, None));
        assert_eq!(o.spec.stop_ms, 120100);
    }
    #[test]
    fn mismatching_identity_is_discarded_but_pid_is_retained() {
        let mut o = owner();
        let v = SpawnIdentityV1 {
            request_seq: 9,
            request_trace: o.trace,
            pid: 4103,
            pid_generation: 1,
            transaction_generation: 1,
            mirror_generation: 2,
            address_root: 0x5000,
            address_space_incarnation: 3,
            address_revision: 4,
            main_load_bias: 0x330000000,
            main_entry: 0x330001000,
            interpreter_load_bias: 0x340000000,
            dispatch_entry: 0x340001000,
            image_digest: [8; 32],
            load_snapshot_digest: [5; 32],
            admitted_receipt_digest: [6; 32],
        };
        assert!(o.response(o.trace, response(), Some(v)));
        assert!(o.identity.is_none());
        assert_eq!(o.pid, 4103);
        assert_eq!(o.reason, Reason::IdentityMissing);
        assert_eq!(o.children[0].pid, 4103);
    }
    #[test]
    fn late_children_preserve_capacity_and_block_closed_until_all_reaped() {
        let mut o = owner();
        o.response(o.trace, response(), None);
        let mut r = response();
        r.pid = 4104;
        assert!(o.late(r));
        r.pid = 4105;
        assert!(!o.can_track(&[r.pid]));
        assert!(!o.late(r));
        o.observed_wait(4103, 0);
        o.producer_observation(true, false);
        assert!(!o.producer_closed);
        o.snapshot_digest = [1; 32];
        assert_eq!(o.next_kill(), Some(4104));
        o.kill_result(4104, true);
        assert_eq!(o.next_kill(), None);
        o.observed_wait(4104, 137);
        o.producer_observation(true, false);
        assert!(o.producer_closed);
    }
    #[test]
    fn stop_ack_replay_and_first_failure_are_preserved() {
        let mut o = owner();
        o.response(o.trace, response(), None);
        let record = wire::RecordV1 {
            kind: wire::RecordKind::StopReady,
            spec: o.spec,
            identity: None,
            request_trace: o.trace,
            request_seq: o.sequence,
            sequence: 1,
            emitted_ms: o.spec.stop_ms,
            target_pid: o.pid,
            target_generation: 1,
            flags: 0,
            exit_status: 0,
            reap_status: 0,
            kill_status: 0,
            capture_loss: 0,
            overflow_bytes: 0,
            reason: o.reason,
            stop_record_digest: [0; 32],
            snapshot_digest: [0; 32],
            snapshot_available: false,
            reserve_record_digest: [0; 32],
            stdout: alloc::vec::Vec::new(),
        }
        .freeze()
        .unwrap();
        assert!(o.mark_stop(&record));
        assert_eq!(o.reason, Reason::IdentityMissing);
        let ack = SnapshotReleasedV1 {
            scope_digest: o.spec.scope_digest,
            record_digest: record.record_digest,
            sequence: 1,
            snapshot_digest: [7; 32],
            snapshot_available: false,
        };
        assert!(!o.release(SnapshotReleasedV1 { sequence: 0, ..ack }, &record));
        assert!(o.release(ack, &record));
        assert!(!o.release(ack, &record));
        assert_eq!(o.next_kill(), Some(4103));
        assert_eq!(o.next_kill(), None);
    }
}
