//! Fixed diagnostic owner. Snapshot encoding follows the existing startup end;
//! report transport/fragmentation starts after the functional Final ACK.
use crate::util::sync::Mutex;
use abi::proof::Digest256;
use alloc::vec::Vec;
use libos_common::{
    control_retirement_probe as p, control_retirement_transport as t, input_target_window as w,
    mac_graphics_gtk_surface::GtkSurfaceV1, spawn_transport::SpawnRingEntryView,
};
pub(crate) static PROBE: p::Probe<{ p::CAPACITY }> = p::Probe::new(p::Actor::Display);
pub(crate) fn hello_clock() -> Option<p::Counter> {
    p::sample_counter()
}
#[used]
#[unsafe(export_name = "KAGIROI_CONTROL_RETIREMENT_SNAPSHOT_V1")]
static SNAPSHOT: libos_common::control_retirement_snapshot::SnapshotMemoryV1 =
    libos_common::control_retirement_snapshot::SnapshotMemoryV1::new();
struct Owner {
    config: Option<t::Config>,
    requested: bool,
    published: Option<(u64, u64)>,
    root: Option<Vec<u8>>,
    local: Option<Vec<u8>>,
    cold: Option<Vec<u8>>,
    startup: Option<Vec<u8>>,
    digests: [Option<Digest256>; 4],
    actor: u32,
    index: u32,
    next: u64,
    held: Option<(u64, Digest256)>,
    poisoned: bool,
    done: bool,
}
static OWNER: Mutex<Owner> = Mutex::new(Owner {
    config: None,
    requested: false,
    published: None,
    root: None,
    local: None,
    cold: None,
    startup: None,
    digests: [None, None, None, None],
    actor: 1,
    index: 0,
    next: t::TAIL_START,
    held: None,
    poisoned: false,
    done: false,
});
pub(crate) fn configure(scope: w::Scope) -> Result<(), ()> {
    let Some((challenge, config)) = (unsafe { t::read_configured_challenge(w::BASE + 4096) })?
    else {
        return Err(());
    };
    if !scope.same_challenge(&challenge) || !PROBE.configure(config.mode, config.scope) {
        return Err(());
    }
    #[cfg(feature = "gtk-cold-search119")]
    if !crate::runtime::tasks::gtk_cold_search119::configure(config) {
        return Err(());
    }
    let mut owner = OWNER.lock();
    if owner.config.is_some() {
        return Err(());
    }
    owner.config = Some(config);
    Ok(())
}
pub(crate) fn accepted(pid: u32, sequence: u64, trace: u64) {
    PROBE.milestone(
        0,
        p::StartupBinding {
            pid,
            request_sequence: sequence,
            trace,
        },
        None,
        p::sample_counter,
    );
}
pub(crate) fn auth(pid: u32, connection: u32, first: bool) -> Option<p::HelloToken> {
    if !PROBE.recording() {
        return None;
    }
    let key = PROBE.try_ledger().map(|s| s.markers().key);
    if let Some(key) = key.filter(|k| k.pid == pid) {
        PROBE.milestone(1, key, None, p::sample_counter);
        if first {
            return PROBE.bind_hello_client(key, connection);
        }
    }
    None
}
pub(crate) fn first_surface(surface: GtkSurfaceV1) -> bool {
    if PROBE.mode() == Some(p::Mode::Off) {
        return PROBE.freeze();
    }
    if !PROBE.recording() {
        return false;
    }
    PROBE.milestone(
        2,
        p::StartupBinding {
            pid: surface.pid,
            request_sequence: surface.request_seq,
            trace: surface.request_trace,
        },
        Some(surface),
        p::sample_counter,
    );
    PROBE.freeze()
}
pub(crate) fn publish_frozen_snapshot() {
    let _ = SNAPSHOT.publish(&PROBE);
}
pub(crate) fn request_published(seq: u64, trace: u64) {
    let mut s = OWNER.lock();
    if s.requested && s.published.is_none() {
        s.published = Some((seq, trace));
    } else {
        s.poisoned = true;
    }
}
pub(crate) fn receive(entry: SpawnRingEntryView<'_>) {
    let mut s = OWNER.lock();
    let parsed = (|| {
        let config = s.config?;
        let (seq, trace) = s.published?;
        if entry.trace_id != trace
            || abi::spawn::spawn_ring_entry_owner(entry.flags)
                != abi::spawn::SPAWN_RING_OWNER_DISPLAYOS
            || s.root.is_some()
        {
            return None;
        }
        let body = t::decode_report_response(entry.payload, seq, trace, config)?;
        let report = p::Report::decode(body)?;
        if report.actor != p::Actor::Orchestrator
            || report.mode != config.mode
            || report.scope != config.scope
        {
            return None;
        }
        Some(body.to_vec())
    })();
    if let Some(bytes) = parsed {
        s.root = Some(bytes);
    } else {
        s.poisoned = true;
    }
}
pub(crate) fn service_tail(parent_digest: Digest256) -> Result<bool, ()> {
    let request = {
        let mut s = OWNER.lock();
        if s.poisoned {
            return Err(());
        }
        if s.done {
            return Ok(true);
        }
        let config = s.config.ok_or(())?;
        let Some(drain) = (unsafe { t::read_drain(w::BASE + 4096) })? else {
            return Ok(false);
        };
        if drain.config != config || drain.parent_digest != parent_digest {
            s.poisoned = true;
            return Err(());
        }
        if !s.requested {
            s.requested = true;
            Some(t::report_request(drain).ok_or(())?.to_vec())
        } else {
            None
        }
    };
    if let Some(bytes) = request {
        // Original scopes are already frozen. Never copy/hash bulk at surface.
        let local = SNAPSHOT.report_bytes().ok_or(())?;
        #[cfg(feature = "gtk-cold-search119")]
        let cold =
            crate::runtime::tasks::gtk_cold_search119::freeze(OWNER.lock().config.ok_or(())?.scope)
                .ok_or(())?;
        OWNER.lock().local = Some(local);
        #[cfg(feature = "gtk-cold-search119")]
        {
            OWNER.lock().cold = Some(cold);
            OWNER.lock().startup =
                Some(crate::runtime::tasks::gtk_cold_search119::startup_freeze().ok_or(())?);
        }
        if !super::spawn::spawn_enqueue_payload(bytes, "control_retirement_report", None) {
            OWNER.lock().poisoned = true;
            return Err(());
        }
        return Ok(false);
    }
    let mut s = OWNER.lock();
    if s.root.is_none() || s.local.is_none() {
        return Ok(false);
    }
    if let Some((seq, digest)) = s.held {
        if !unsafe { t::consume_tail_ack(w::BASE, w::BASE + 4096, seq, digest) }? {
            return Ok(false);
        }
        s.held = None;
        s.next = seq.checked_add(1).ok_or(())?;
        if s.actor == 0 {
            s.done = true;
            return Ok(true);
        }
        let bytes = if s.actor == 1 {
            s.local.as_ref().ok_or(())?
        } else if s.actor == 2 {
            s.root.as_ref().ok_or(())?
        } else if s.actor == 3 {
            s.cold.as_ref().ok_or(())?
        } else {
            s.startup.as_ref().ok_or(())?
        };
        let count = bytes.len().div_ceil(t::PART_BYTES) as u32;
        s.index += 1;
        if s.index == count {
            s.index = 0;
            s.actor = if s.actor == 1 {
                2
            } else if s.actor == 2 && s.cold.is_some() {
                3
            } else if s.actor == 3 && s.startup.is_some() {
                4
            } else {
                0
            };
        }
        return Ok(false);
    }
    for i in 0..if s.cold.is_some() { 4 } else { 2 } {
        if s.digests[i].is_none() {
            let bytes = if i == 0 {
                s.local.as_ref().ok_or(())?
            } else if i == 1 {
                s.root.as_ref().ok_or(())?
            } else if i == 2 {
                s.cold.as_ref().ok_or(())?
            } else {
                s.startup.as_ref().ok_or(())?
            };
            s.digests[i] = Some(p::scope_digest(bytes));
        }
    }
    let config = s.config.ok_or(())?;
    let mut end = [0; 128];
    end[..32].copy_from_slice(&s.digests[0].ok_or(())?.0);
    end[32..64].copy_from_slice(&s.digests[1].ok_or(())?.0);
    let end = if s.cold.is_some() {
        end[64..96].copy_from_slice(&s.digests[2].ok_or(())?.0);
        end[96..128].copy_from_slice(&s.digests[3].ok_or(())?.0);
        end.as_slice()
    } else {
        &end[..64]
    };
    let bytes = if s.actor == 1 {
        s.local.as_ref().ok_or(())?.as_slice()
    } else if s.actor == 2 {
        s.root.as_ref().ok_or(())?.as_slice()
    } else if s.actor == 3 {
        s.cold.as_ref().ok_or(())?.as_slice()
    } else if s.actor == 4 {
        s.startup.as_ref().ok_or(())?.as_slice()
    } else {
        end
    };
    let offset = s.index as usize * t::PART_BYTES;
    let data = bytes
        .get(offset..core::cmp::min(offset + t::PART_BYTES, bytes.len()))
        .ok_or(())?;
    let digest = if s.actor == 0 {
        p::scope_digest(&end)
    } else {
        s.digests[s.actor as usize - 1].ok_or(())?
    };
    let part = t::TailPart {
        sequence: s.next,
        actor: s.actor,
        index: s.index,
        count: bytes.len().div_ceil(t::PART_BYTES) as u32,
        total: bytes.len() as u32,
        config,
        report_digest: digest,
        data,
    };
    let held = (part.sequence, part.digest().ok_or(())?);
    if unsafe { t::publish_tail(w::BASE, &part) }.is_err() {
        s.poisoned = true;
        return Err(());
    }
    s.held = Some(held);
    Ok(false)
}

// Enqueued means offered to the normal untracked queue (before coalescing),
// not an assertion of publication. Capacity is known from the fixed RT layout.
pub(crate) fn producer(stage: p::Stage, payload: &[u8], trace: u64, sequence: u64) {
    if !PROBE.recording() {
        return;
    }
    let capacity = abi::spawn::SPAWN_RING_ENTRY_STRIDE_V2
        - core::mem::size_of::<abi::spawn::SpawnRingEntryV2>()
        - (kagiroi_rt::spawn::SPAWN_RING_HEADER_BYTES % 4096);
    let view = SpawnRingEntryView {
        kind: abi::spawn::SPAWN_MSG_KIND_REQUEST,
        flags: abi::spawn::SPAWN_RING_OWNER_DISPLAYOS,
        seq: sequence,
        trace_id: trace,
        transport_endpoint_generation: None,
        payload,
    };
    PROBE.stage(
        stage,
        p::Identity::from_view(
            view,
            kagiroi_rt::spawn::SpawnRingLaneV2::DisplayOs,
            capacity,
        ),
    );
}
