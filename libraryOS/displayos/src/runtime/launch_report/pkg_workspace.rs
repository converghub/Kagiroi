// SPDX-License-Identifier: Apache-2.0
//! Bind an interactive package or build job to its actual child's workspace.
//! This uses the same DisplayOS-owned stdout capability as other tracked jobs.
use super::{Origin, Voice};
use crate::log::output_capture::OutputCapture;
use crate::orchestrator::spawn::{self, SpawnRequestHandle, SpawnTrackedResponsePoll};
use crate::util::sync::Mutex;
use alloc::vec::Vec;

pub(crate) const SOURCE: &str = "shell_pkg";
pub(crate) const LIVE_BUILD: &str = "dawn_live_build";
static OUTPUT: OutputCapture<{ 65536 - abi::log::STDOUT_RING_HEADER_BYTES_V2 }> =
    OutputCapture::new();
static PENDING: Mutex<Option<(SpawnRequestHandle, Option<u64>, Origin, &'static str)>> =
    Mutex::new(None);

pub(super) fn enqueue(
    payload: Vec<u8>,
    source: &'static str,
    label: &str,
    voice: Voice,
    origin: Origin,
) -> Option<u64> {
    let mut pending = PENDING.lock();
    if pending.is_some() {
        return None;
    }
    let sink = OUTPUT.register()?;
    let handle = spawn::spawn_reserve_tracked_handle();
    spawn::spawn_enqueue_payload_tracked_observed(handle, payload, source, None, sink, || {
        super::register(handle.trace_id(), origin, label, voice);
    })
    .ok()?;
    *pending = Some((handle, None, origin, source));
    Some(handle.trace_id())
}

pub(super) fn tick(now_ms: u64) {
    for _ in 0..16 {
        if !OUTPUT.drain_record(|bytes| {
            if let Ok(text) = core::str::from_utf8(bytes) {
                crate::serial::package_record(text);
            }
        }) {
            break;
        }
    }
    let mut pending = PENDING.lock();
    let Some((handle, late, origin, source)) = *pending else {
        return;
    };
    let reply = if let Some(deadline) = late {
        let mut received = None;
        spawn::spawn_take_tracked_late_response(handle, |answer| {
            received = Some(answer.response);
            true
        });
        let Some(answer) = received else {
            if now_ms >= deadline {
                *pending = None;
            }
            return;
        };
        answer
    } else {
        match spawn::spawn_take_tracked_response(handle) {
            SpawnTrackedResponsePoll::Pending => return,
            SpawnTrackedResponsePoll::Lost => {
                super::note_overdue(handle.trace_id());
                *pending = Some((handle, Some(now_ms.saturating_add(15_000)), origin, source));
                return;
            }
            SpawnTrackedResponsePoll::Ready(answer) => answer.response,
        }
    };
    *pending = None;
    drop(pending);
    if reply.status == abi::spawn::SPAWN_RESP_STATUS_OK && abi::proc::is_dynamic_pid_v1(reply.pid) {
        let grant = kagiroi_rt::sys::syscall6(
            abi::syscall::SYS_EXO_LINUX_WORKSPACE_CHANNEL_V1,
            abi::linux_workspace::AUTHORIZE_CHILD as usize,
            reply.pid as usize,
            abi::linux_workspace::MAX_TEMP_WORKSPACE_BYTES,
            abi::linux_workspace::MAX_LIFETIME_TICKS as usize,
            0,
            0,
        );
        if source == SOURCE {
            crate::serial_println!(
                "[PKG][WORKSPACE] pid={} errno={} role=diagnostic_fallback acceptance_eligible=0 release_proof=0",
                reply.pid,
                grant.as_ref().err().map_or(0, |err| err.errno)
            );
        }
        if let Err(err) = grant {
            super::say(
                origin,
                &alloc::format!(
                    "{source}: 作業領域を割り当てられません (errno {})",
                    err.errno
                ),
            );
        }
    }
    super::note_response(handle.trace_id(), reply.status, reply.reason, reply.pid);
}
