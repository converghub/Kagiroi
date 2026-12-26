//! Dedicated tracked stdout/controller path, independent of GTK frame criteria.
use super::gio_probe_contract::{Owner, Phase};
use crate::log::output_capture::OutputCapture;
use crate::orchestrator::spawn::{self, SpawnRequestHandle, SpawnTrackedResponsePoll};
#[cfg(test)]
use abi::spawn::{ImageKind, IntegrityPolicy, RuntimeId};
use alloc::vec::Vec;
use libos_common::gio_probe::{
    self as wire, ChunkV1, FrozenRecordV1, Reason, RecordKind, RecordV1, SnapshotReleasedV1,
    SpawnAcceptedV1, SpecSeedV1, SpecV1,
};

pub(crate) const SOURCE: &str = wire::SOURCE;
const PRODUCER_QUERY_INTERVAL_MS: u64 = 250;
static OUTPUT: OutputCapture<{ wire::OUTPUT_RING_BYTES - abi::log::STDOUT_RING_HEADER_BYTES_V2 }> =
    OutputCapture::new();
struct State {
    owner: Option<Owner>,
    handle: Option<SpawnRequestHandle>,
    stdout: Vec<u8>,
    overflow: u64,
    accepted: Option<SpawnAcceptedV1>,
    stop: Option<FrozenRecordV1>,
    terminal: Option<FrozenRecordV1>,
    producer_next_ms: u64,
}
static STATE: spin::Mutex<State> = spin::Mutex::new(State {
    owner: None,
    handle: None,
    stdout: Vec::new(),
    overflow: 0,
    accepted: None,
    stop: None,
    terminal: None,
    producer_next_ms: 0,
});

fn payload(spec: SpecV1, image: &[u8]) -> Option<Vec<u8>> {
    if !spec.valid() || wire::digest(image) != spec.image_digest {
        return None;
    }
    wire::spawn_request(image)
}
/// Fixed profile inputs only. A successful return means ordered enqueue, not
/// spawn, current liveness or program completion. The start epoch never moves.
pub(crate) fn start_seed(seed: SpecSeedV1) -> bool {
    let Some(spec) = seed.at_guest_start(crate::orchestrator::monotonic_ms()) else {
        return false;
    };
    start(spec)
}
fn start(spec: SpecV1) -> bool {
    let mut s = STATE.lock();
    if !spec.valid() || s.owner.is_some() {
        return false;
    }
    let Some(image) = ioos::elf::read_kernel_rootfs_only_file(wire::ENTRY_PATH) else {
        return false;
    };
    let Some(payload) = payload(spec, &image) else {
        return false;
    };
    let Some(sink) = OUTPUT.begin_capture() else {
        return false;
    };
    let handle = spawn::spawn_reserve_tracked_handle();
    let Some(owner) = Owner::new(spec, handle.trace_id()) else {
        return false;
    };
    s.owner = Some(owner);
    s.handle = Some(handle);
    let now = crate::orchestrator::monotonic_ms();
    if now >= spec.stop_ms
        || spawn::spawn_enqueue_payload_tracked(
            handle,
            payload,
            SOURCE,
            Some(spec.stop_ms.saturating_sub(now)),
            sink,
        )
        .is_err()
    {
        let o = s.owner.as_mut().unwrap();
        o.reason = Reason::SpawnLost;
        o.response_consumed = true;
        o.spawn_absent_known = true;
        o.phase = Phase::Draining;
        return false;
    }
    true
}
fn drain(s: &mut State) {
    for _ in 0..128 {
        if !OUTPUT.drain_one(|bytes| {
            let take = core::cmp::min(
                bytes.len(),
                wire::MAX_STDOUT_BYTES.saturating_sub(s.stdout.len()),
            );
            s.stdout.extend_from_slice(&bytes[..take]);
            s.overflow = s.overflow.saturating_add((bytes.len() - take) as u64);
        }) {
            break;
        }
    }
    if (s.overflow != 0 || OUTPUT.loss_count() != 0)
        && s.owner.as_ref().is_some_and(|o| o.reason == Reason::None)
    {
        s.owner.as_mut().unwrap().reason = Reason::StdoutLoss;
    }
}
fn frozen(s: &State, kind: RecordKind, now: u64) -> Option<FrozenRecordV1> {
    let o = s.owner.as_ref()?;
    let primary = o.primary();
    let mut flags = 0;
    if o.identity.is_some() {
        flags |= wire::FLAG_IDENTITY;
    }
    if o.exit.is_some() {
        flags |= wire::FLAG_EXIT | wire::FLAG_REAPED;
    }
    if o.producer_closed {
        flags |= wire::FLAG_PRODUCER_CLOSED;
    }
    if o.drained() {
        flags |= wire::FLAG_POST_EXIT_DRAIN;
    }
    if primary.is_some_and(|c| c.kill_attempted) {
        flags |= wire::FLAG_KILL_ATTEMPTED;
    }
    if o.snapshot_digest != [0; 32] {
        flags |= wire::FLAG_SNAPSHOT_RELEASED;
    }
    let loss = OUTPUT.loss_count();
    let reason = if o.reason == Reason::None && (loss != 0 || s.overflow != 0) {
        Reason::StdoutLoss
    } else {
        o.reason
    };
    RecordV1 {
        kind,
        spec: o.spec,
        identity: o.identity,
        request_trace: o.trace,
        request_seq: o.sequence,
        sequence: if kind == RecordKind::Terminal
            && (s.stop.is_some() || o.reserve_digest != [0; 32])
        {
            2
        } else {
            1
        },
        emitted_ms: now,
        target_pid: o.pid,
        target_generation: abi::proc::pid_generation_v1(o.pid),
        flags,
        exit_status: o.exit.unwrap_or(0),
        reap_status: o.exit.unwrap_or(0),
        kill_status: primary.map_or(0, |c| c.kill_status),
        capture_loss: loss,
        overflow_bytes: s.overflow,
        reason,
        stop_record_digest: if kind == RecordKind::Terminal {
            o.stop_digest
        } else {
            [0; 32]
        },
        snapshot_digest: o.snapshot_digest,
        snapshot_available: o.snapshot_available,
        reserve_record_digest: o.reserve_digest,
        stdout: s.stdout.clone(),
    }
    .freeze()
}
fn group_closed(o: &Owner) -> Option<bool> {
    let mut rows =
        alloc::vec![libos_common::proc::ProcStatEntryV1::default();abi::proc::PID_SLOT_COUNT_V1];
    let (snapshot, count) = ioos::sched::proc_stats(&mut rows)?;
    if snapshot.truncated_count != 0 || count != snapshot.active_count as usize {
        return None;
    }
    Some(!rows[..count].iter().any(|r| {
        o.children
            .iter()
            .any(|c| c.pid != 0 && (r.pid == c.pid || r.linux_tgid == c.pid))
    }))
}
fn observe_children(o: &mut Owner) {
    for i in 0..o.children.len() {
        let child = o.children[i];
        if child.pid != 0 && child.exit.is_none() {
            if let Ok(Some(status)) = ioos::proc::wait(child.pid, true) {
                o.observed_wait(child.pid, status);
            }
        }
    }
}
fn cleanup_released(o: &mut Owner) {
    for _ in 0..2 {
        let Some(pid) = o.next_kill() else {
            break;
        };
        // Attempt was marked before the effect. A failed/unknown kill is never
        // retried or treated as exit; actual consuming wait retains custody.
        o.kill_result(pid, ioos::proc::kill(pid).is_ok());
    }
}
pub(crate) fn tick(now: u64) {
    let mut s = STATE.lock();
    let Some(handle) = s.handle else {
        return;
    };
    if !s.owner.as_ref().unwrap().response_consumed {
        match spawn::spawn_take_tracked_response(handle) {
            SpawnTrackedResponsePoll::Ready(v) => {
                s.owner.as_mut().unwrap().response(
                    v.handle.trace_id(),
                    v.response,
                    v.gio_probe_identity,
                );
            }
            SpawnTrackedResponsePoll::Lost => {
                let o = s.owner.as_mut().unwrap();
                o.response_consumed = true;
                o.reason = Reason::SpawnLost;
            }
            SpawnTrackedResponsePoll::Pending => {}
        }
    }
    if let Some(late) = spawn::spawn_take_tracked_late_response(handle, |v| {
        let o = s.owner.as_ref().unwrap();
        (o.sequence == 0 || o.sequence == v.response.req_seq)
            && o.can_track(&[v.response.pid, v.conflicting_response.map_or(0, |r| r.pid)])
    }) {
        let o = s.owner.as_mut().unwrap();
        o.late(late.response);
        if let Some(other) = late.conflicting_response {
            o.late(other);
        }
    }
    if s.accepted.is_none() {
        let o = s.owner.as_ref().unwrap();
        if let Some(identity) = o.identity {
            let accepted = SpawnAcceptedV1 {
                spec: o.spec,
                identity,
                accepted_ms: now,
            };
            if accepted.valid() {
                s.accepted = Some(accepted);
            }
        }
    }
    observe_children(s.owner.as_mut().unwrap());
    cleanup_released(s.owner.as_mut().unwrap());
    if s.terminal.is_some() {
        return;
    } // Custody above remains active after a failed terminal.
    drain(&mut s);
    if s.owner.as_ref().is_some_and(|o| {
        o.exit.is_none()
            && matches!(o.phase, Phase::Queued | Phase::Running)
            && now >= o.spec.stop_ms
    }) {
        if let Some(record) = frozen(&s, RecordKind::StopReady, now) {
            if s.owner.as_mut().unwrap().mark_stop(&record) {
                s.stop = Some(record);
            }
        }
    }
    if s.owner.as_ref().unwrap().all_reaped()
        && !s.owner.as_ref().unwrap().producer_closed
        && now >= s.producer_next_ms
    {
        s.producer_next_ms = now.saturating_add(PRODUCER_QUERY_INTERVAL_MS);
        if let Some(closed) = group_closed(s.owner.as_ref().unwrap()) {
            s.owner
                .as_mut()
                .unwrap()
                .producer_observation(true, !closed);
        }
    }
    let empty = OUTPUT.is_empty();
    s.owner.as_mut().unwrap().drain(empty);
    let o = s.owner.as_ref().unwrap();
    let complete = o.drained();
    let failed_no_child = o.spawn_absent_known;
    let expired = now >= o.spec.retire_ms;
    if complete || failed_no_child || expired {
        if expired
            && !complete
            && !failed_no_child
            && matches!(
                s.owner.as_ref().unwrap().reason,
                Reason::None | Reason::Deadline | Reason::HostReserve
            )
        {
            s.owner.as_mut().unwrap().reason = Reason::RetireDeadline;
        }
        if let Some(record) = frozen(&s, RecordKind::Terminal, now) {
            s.owner.as_mut().unwrap().phase = Phase::Terminal;
            s.terminal = Some(record);
        }
    }
}
/// Non-consuming immutable getters. Accepted identity and StopReady remain
/// available after Terminal publication until the run owner closes the guest.
pub(crate) fn accepted() -> Option<SpawnAcceptedV1> {
    STATE.lock().accepted
}
pub(crate) fn spec() -> Option<SpecV1> {
    STATE.lock().owner.as_ref().map(|o| o.spec)
}
pub(crate) fn chunk(sequence: u64, index: u32) -> Option<ChunkV1> {
    let s = STATE.lock();
    let record = match sequence {
        1 => s.stop.as_ref().or(s.terminal.as_ref()),
        2 => s.terminal.as_ref(),
        _ => None,
    }?;
    if record.sequence != sequence {
        return None;
    }
    record.chunk(index)
}
pub(crate) fn record_meta_for(sequence: u64) -> Option<(u64, u32, [u8; 32], RecordKind)> {
    let s = STATE.lock();
    let r = match sequence {
        1 => s.stop.as_ref().or(s.terminal.as_ref()),
        2 => s.terminal.as_ref(),
        _ => None,
    }?;
    (r.sequence == sequence).then_some((r.sequence, r.chunk_count(), r.record_digest, r.kind))
}
pub(crate) fn record_meta() -> Option<(u64, u32, [u8; 32], RecordKind)> {
    let s = STATE.lock();
    let r = s.terminal.as_ref().or(s.stop.as_ref())?;
    Some((r.sequence, r.chunk_count(), r.record_digest, r.kind))
}
pub(crate) fn release_snapshot(ack: SnapshotReleasedV1) -> bool {
    let mut s = STATE.lock();
    let Some(record) = s.stop.take() else {
        return false;
    };
    let accepted = s.owner.as_mut().is_some_and(|o| o.release(ack, &record));
    s.stop = Some(record);
    accepted
}
pub(crate) fn release_reserved(ack: SnapshotReleasedV1) -> bool {
    let mut s = STATE.lock();
    let Some(accepted) = s.accepted else {
        return false;
    };
    s.owner
        .as_mut()
        .is_some_and(|o| o.release_reserved(ack, &accepted))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn dedicated_payload_is_fixed_and_does_not_start_gtk_actor() {
        let image = b"\x7fELF fixed diagnostic image";
        let spec = SpecV1 {
            scope_digest: [1; 32],
            rootfs_digest: [2; 32],
            image_digest: wire::digest(image),
            layout_digest: [4; 32],
            observer_link_vaddr: 0x4000,
            observer_bytes: 97304,
            observer_schema: 2,
            start_ms: 1,
            stop_ms: 120001,
            retire_ms: 150001,
        };
        let bytes = payload(spec, image).unwrap();
        let r = abi::spawn::validate_spawn_request_v3(&bytes).unwrap();
        assert_eq!(r.header.runtime, RuntimeId::LINUX);
        assert_eq!(r.header.image.kind, ImageKind::ELF);
        assert_eq!(r.header.integrity.policy, IntegrityPolicy::REQUIRE_HASH);
        assert_eq!(
            r.argv().map(|a| r.str_slice(a)).collect::<Vec<_>>(),
            [wire::ENTRY_PATH, "--address", wire::BUS_ADDRESS]
        );
        assert_eq!(r.header.wayland.flags, 0);
        assert_eq!(
            r.header.dbus.flags,
            abi::spawn::DBUS_POLICY_FLAG_INTERNAL_BUS
        );
        assert!(payload(spec, b"other ELF").is_none());
        let owner = Owner::new(
            spec,
            abi::spawn::SPAWN_TRACE_STDOUT_SINK_BINDING_REQUIRED | 1,
        )
        .unwrap();
        assert_eq!(owner.spec.start_ms, 1);
        assert_eq!(owner.spec.stop_ms, 120001);
    }
}
