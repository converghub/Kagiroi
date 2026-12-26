//! Run Cargo and its optional output test in one nominated guest workspace.
use super::{launch_report, launch_report_core::Origin};
use crate::log::output_capture::OutputCapture;
use crate::orchestrator::spawn::{self, SpawnRequestHandle, SpawnTrackedResponsePoll};
use crate::shell::terminal_sessions::LateOutput;
use alloc::{format, string::String, vec::Vec};
use libos_common::dawn_build as command;
use spin::Mutex;

static OUTPUT: OutputCapture<{ 32 * 1024 - abi::log::STDOUT_RING_HEADER_BYTES_V2 }> =
    OutputCapture::new();
static BUILD: Mutex<Option<BuildJob>> = Mutex::new(None);

struct BuildJob {
    origin: Origin,
    handle: SpawnRequestHandle,
    pid: Option<u32>,
    cancelled: bool,
    signalled: bool,
    pending: Vec<u8>,
    exit: Option<i32>,
    uncertain: bool,
}

pub(crate) fn start(args: &[&str]) -> Result<(), String> {
    if args == ["--live"] || !command::args_valid(args) {
        return Err(concat!(
            "usage: run kagiroi-build-hello [--expect GREETING [NAME] | ",
            "--check-edit ASCII | --try-greeting ASCII | --live]"
        )
        .into());
    }
    let origin = launch_report::origin();
    let mut build = BUILD.lock();
    if build.is_some() {
        return Err("A guest build is already running.".into());
    }
    let (digest, _) = crate::shell::program_catalog::digest(command::PYTHON)
        .ok_or("Python is missing from the guest image")?;
    let payload =
        command::request(&digest, args).map_err(|_| "The guest build request is too large")?;
    let sink = OUTPUT
        .begin_capture()
        .ok_or("this terminal cannot receive build output")?;
    let handle = spawn::spawn_reserve_tracked_handle();
    spawn::spawn_enqueue_payload_tracked(
        handle,
        payload,
        "dawn_workspace_build",
        Some(120_000),
        sink,
    )
    .map_err(|_| "could not queue the build process")?;
    *build = Some(BuildJob {
        origin,
        handle,
        pid: None,
        cancelled: false,
        signalled: false,
        pending: Vec::new(),
        exit: None,
        uncertain: false,
    });
    Ok(())
}

pub(crate) fn interrupt() -> bool {
    let origin = launch_report::origin();
    let mut build = BUILD.lock();
    if let Some(job) = build.as_mut().filter(|job| job.origin == origin) {
        job.cancelled = true;
        true
    } else {
        false
    }
}
pub(crate) fn tick(out: &mut LateOutput<'_>) {
    let mut build = BUILD.lock();
    let Some(job) = build.as_mut() else {
        return;
    };
    if job.pid.is_none() {
        let response = if job.uncertain {
            let mut result = None;
            let _ = spawn::spawn_take_tracked_late_response(job.handle, |late| {
                result = Some(late.response);
                true
            });
            let Some(r) = result else {
                return;
            };
            r
        } else {
            match spawn::spawn_take_tracked_response(job.handle) {
                SpawnTrackedResponsePoll::Pending => return,
                SpawnTrackedResponsePoll::Lost => {
                    launch_report::say(
                        job.origin,
                        "Build launch outcome unknown; waiting for the process report.",
                    );
                    job.uncertain = true;
                    job.cancelled = true;
                    return;
                }
                SpawnTrackedResponsePoll::Ready(reply) => reply.response,
            }
        };
        if response.status != abi::spawn::SPAWN_RESP_STATUS_OK
            || !abi::proc::is_dynamic_pid_v1(response.pid)
        {
            launch_report::say(
                job.origin,
                &format!(
                    "Build process was refused (status {}, reason {}).",
                    response.status, response.reason
                ),
            );
            *build = None;
            return;
        }
        job.pid = Some(response.pid);
        // Nominate only the actual child bound to this terminal's sink.
        let grant = kagiroi_rt::sys::syscall6(
            abi::syscall::SYS_EXO_LINUX_WORKSPACE_CHANNEL_V1,
            abi::linux_workspace::AUTHORIZE_CHILD as usize,
            response.pid as usize,
            abi::linux_workspace::MAX_TEMP_WORKSPACE_BYTES,
            abi::linux_workspace::MAX_LIFETIME_TICKS as usize,
            0,
            0,
        );
        if let Err(error) = grant {
            launch_report::say(
                job.origin,
                &format!(
                    "Guest build workspace grant failed (errno {}).",
                    error.errno
                ),
            );
            job.cancelled = true;
        }
        crate::runtime::tasks::hello_world_process::dispatch_initial_if_dormant(response.pid);
    }
    let Some(pid) = job.pid else {
        return;
    };
    let open = crate::pty::is_open(job.origin.session, job.origin.generation);
    job.cancelled |= !open;
    if job.cancelled && !job.signalled && job.exit.is_none() {
        job.signalled = ioos::proc::kill(pid).is_ok();
    }
    for _ in 0..8 {
        if job.pending.is_empty()
            && !OUTPUT.drain_record(|bytes| job.pending.extend_from_slice(bytes))
        {
            break;
        }
        if open {
            let written = out.write(job.origin, &job.pending);
            job.pending.drain(..written);
            if !job.pending.is_empty() {
                break;
            }
        } else {
            job.pending.clear();
        }
    }
    if job.exit.is_none() {
        job.exit = ioos::proc::wait(pid, true).ok().flatten();
    }
    if let Some(status) = job.exit
        && job.pending.is_empty()
        && OUTPUT.is_empty()
    {
        if open {
            let lost = OUTPUT.loss_count();
            launch_report::say(
                job.origin,
                &format!(
                    "Guest build (pid {pid}) exited with status {status}; output records lost: {lost}."
                ),
            );
        }
        *build = None;
    }
}
