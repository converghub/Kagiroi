//! The device flow needs an app network endpoint. Its verified executable
//! receives the endpoint directly from OrchestratorOS. Only its originating
//! terminal consumes this capture. Device-flow output never enters Task logs.
use super::launch_report;
use super::launch_report_core::{LoginControl, Observed, Origin, Phase};
use crate::log::output_capture::OutputCapture;
use crate::orchestrator::spawn::{self, SpawnRequestHandle, SpawnTrackedResponsePoll};
use crate::shell::terminal_sessions::LateOutput;
#[cfg(feature = "codex-host-callback")]
#[path = "codex_host_link.rs"]
mod host_link;
use alloc::{format, string::String, vec::Vec};
use core::sync::atomic::{AtomicBool, Ordering};
use libos_common::codex_device_login::LoginMethod;
use libos_common::owner_file_store::Generation;
use libos_common::spawn_policy as policy;
use spin::Mutex;
#[path = "codex_owner_store.rs"]
pub(crate) mod owner_store;
#[path = "codex_terminal.rs"]
mod terminal;

static OUTPUT: OutputCapture<{ 32 * 1024 - abi::log::STDOUT_RING_HEADER_BYTES_V2 }> =
    OutputCapture::new();
static LOGIN: Mutex<Option<Session>> = Mutex::new(None);
// Only the tracked browser launch outlives the CLI. Never retain its OAuth URL.
#[cfg(not(feature = "codex-host-callback"))]
static LOGIN_BROWSER: Mutex<Option<u64>> = Mutex::new(None);
static HOME_READY: AtomicBool = AtomicBool::new(false);

enum Session {
    /// The originating run job owns input and advances this restore.
    Terminal {
        origin: Origin,
        job: owner_store::Job,
    },
    Interactive {
        ticket: terminal::Ticket,
        generation: Option<Generation>,
    },
    AwaitExit {
        origin: Origin,
        trace: u64,
        generation: Option<Generation>,
        child_ended: bool,
        until: u64,
    },
    // No retry or further use of this home if ownership is still uncertain.
    Unconfirmed,
    Refresh {
        origin: Origin,
        job: owner_store::Job,
    },
    Restore {
        origin: Origin,
        method: LoginMethod,
        guard: terminal::Restore,
        job: owner_store::Job,
    },
    Run(Login),
    Save {
        origin: Origin,
        job: owner_store::Job,
        logout: bool,
    },
    #[cfg(feature = "dawn-owner-store-neutral")]
    Probe {
        origin: Origin,
        job: owner_store::Job,
        saving: bool,
    },
}

struct Login {
    origin: Origin,
    save_on_success: bool,
    logout: bool,
    handle: SpawnRequestHandle,
    pid: Option<u32>,
    control: LoginControl,
    pending: Vec<u8>,
    #[cfg(feature = "codex-host-callback")]
    host: host_link::HostLink,
    #[cfg(feature = "codex-host-callback")]
    status: Option<host_link::LoginStatus>,
    browser: Option<libos_common::codex_device_login::BrowserLoginLink>,
    uncertain: bool,
}

const UNCONFIRMED: &str = "Could not confirm the previous Codex session ended. Restart the guest before using Codex again.";

pub(crate) fn start(method: libos_common::codex_device_login::LoginMethod) -> Result<(), String> {
    if cfg!(feature = "dawn-owner-store-neutral") {
        return Err("This image is reserved for the neutral account storage check.".into());
    }
    let origin = launch_report::origin();
    let mut login = LOGIN.lock();
    if matches!(login.as_ref(), Some(Session::Unconfirmed)) {
        return Err(UNCONFIRMED.into());
    }
    if login.is_some() {
        return Err("sign-in is already in progress".into());
    }
    #[cfg(not(feature = "codex-host-callback"))]
    if method == LoginMethod::Browser
        && LoginControl::browser_in_use(*LOGIN_BROWSER.lock(), launch_report::phase)
    {
        return Err("Close the previous sign-in browser before starting codex login again.".into());
    }
    let store = cfg!(feature = "dawn-owner-store") && !cfg!(feature = "codex-host-callback");
    *login = Some(if store && !HOME_READY.load(Ordering::Acquire) {
        Session::Restore {
            origin,
            method,
            guard: terminal::Restore::default(),
            job: owner_store::Job::restore(origin),
        }
    } else {
        Session::Run(start_cli(origin, method, store)?)
    });
    Ok(())
}

fn start_cli(origin: Origin, method: LoginMethod, store: bool) -> Result<Login, String> {
    let path = policy::OFFICIAL_CODEX_AARCH64_PATH;
    let (digest, _) = crate::shell::program_catalog::digest(path)
        .ok_or("the official CLI is missing from this image")?;
    let payload = libos_common::codex_device_login::request(&digest, method)
        .map_err(|_| "could not prepare the sign-in request")?;
    let sink = OUTPUT
        .begin_capture()
        .ok_or("this terminal cannot receive sign-in output")?;
    let handle = spawn::spawn_reserve_tracked_handle();
    spawn::spawn_enqueue_payload_tracked(handle, payload, "dawn_codex_login", Some(120_000), sink)
        .map_err(|_| "could not queue the sign-in process")?;
    Ok(Login {
        origin,
        save_on_success: store && method != LoginMethod::Status,
        logout: method == LoginMethod::Logout,
        handle,
        pid: None,
        control: LoginControl::default(),
        pending: Vec::new(),
        #[cfg(feature = "codex-host-callback")]
        host: Default::default(),
        #[cfg(feature = "codex-host-callback")]
        status: (method == libos_common::codex_device_login::LoginMethod::Status)
            .then(Default::default),
        browser: (method == libos_common::codex_device_login::LoginMethod::Browser)
            .then(libos_common::codex_device_login::BrowserLoginLink::default),
        uncertain: false,
    })
}

#[cfg(feature = "dawn-owner-store-neutral")]
pub(crate) fn probe(saving: bool) -> Result<(), String> {
    let origin = launch_report::origin();
    let mut state = LOGIN.lock();
    if state.is_some() {
        return Err("an owner-store job is already active".into());
    }
    let job = if saving {
        owner_store::Job::save(origin)?
    } else {
        owner_store::Job::restore(origin)
    };
    *state = Some(Session::Probe {
        origin,
        job,
        saving,
    });
    Ok(())
}

/// Reserve the same owner-store transaction as login/status, without
/// spawning a second CLI just to populate the home directory.
#[cfg(not(feature = "run-workspace-probe"))]
pub(super) fn prepare_terminal(origin: Origin) -> Result<bool, String> {
    if cfg!(feature = "dawn-owner-store-neutral") {
        return Err("This image is reserved for the neutral account storage check.".into());
    }
    let mut state = LOGIN.lock();
    if matches!(state.as_ref(), Some(Session::Unconfirmed)) {
        return Err(UNCONFIRMED.into());
    }
    if state.is_some() {
        return Err("sign-in is already in progress".into());
    }
    if !cfg!(feature = "dawn-owner-store") || cfg!(feature = "codex-host-callback") {
        return Ok(false);
    }
    *state = Some(if HOME_READY.load(Ordering::Acquire) {
        interactive(origin)
    } else {
        Session::Terminal {
            origin,
            job: owner_store::Job::restore(origin),
        }
    });
    Ok(true)
}

fn interactive(origin: Origin) -> Session {
    Session::Interactive {
        ticket: terminal::Ticket::new(origin),
        generation: owner_store::current(),
    }
}

pub(super) fn poll_terminal(origin: Origin, cancelled: bool) -> Result<bool, &'static str> {
    let mut state = LOGIN.lock();
    match state.as_mut() {
        Some(Session::Terminal { origin: owner, job }) if *owner == origin => {
            // Drain a writer even on cancellation, then discard the launch.
            match job.poll() {
                Ok(false) => return Ok(false),
                Ok(true) => HOME_READY.store(true, Ordering::Release),
                Err(error) => {
                    *state = None;
                    return Err(error);
                }
            }
            *state = Some(interactive(origin));
        }
        Some(Session::Interactive { ticket, .. }) if ticket.pending(origin) => {}
        _ => return Err("no matching account restore"),
    }
    if cancelled {
        *state = None;
        return Err("start cancelled");
    }
    Ok(true)
}

/// Only the deferred, dedicated launch may bind this one reservation.
pub(super) fn terminal_queued(origin: Origin, trace_id: u64) {
    if let Some(Session::Interactive { ticket, .. }) = LOGIN.lock().as_mut() {
        ticket.bind(origin, trace_id);
    }
}

/// The child sent a final frame. Also await the exact wrapper's retirement
/// before starting a helper. A failed enqueue releases the unbound slot.
pub(super) fn finish_terminal(origin: Origin, trace_id: u64, clean: bool, child_ended: bool) {
    let mut state = LOGIN.lock();
    let Some(Session::Interactive { ticket, generation }) = state.as_ref() else {
        return;
    };
    let Some(confirmed) = ticket.finished(origin, trace_id, clean) else {
        return;
    };
    *state = if trace_id != 0 {
        Some(Session::AwaitExit {
            origin,
            trace: trace_id,
            generation: if confirmed { *generation } else { None },
            child_ended,
            until: crate::orchestrator::monotonic_ms().saturating_add(10_000),
        })
    } else {
        None
    };
}

pub(crate) fn busy() -> bool {
    !matches!(LOGIN.lock().as_ref(), None | Some(Session::Unconfirmed))
}
pub(crate) fn saving() -> bool {
    matches!(
        LOGIN.lock().as_ref(),
        Some(Session::Save { .. } | Session::AwaitExit { .. } | Session::Refresh { .. })
    )
}
pub(crate) fn interrupt() -> bool {
    let origin = launch_report::origin();
    let mut login = LOGIN.lock();
    match login.as_mut() {
        Some(Session::Run(job)) if job.origin == origin => {
            job.control.cancel();
            true
        }
        Some(Session::Restore {
            origin: caller,
            guard,
            ..
        }) if *caller == origin => {
            guard.cancel();
            true
        }
        Some(
            Session::Save { origin: caller, .. }
            | Session::AwaitExit { origin: caller, .. }
            | Session::Refresh { origin: caller, .. },
        ) if *caller == origin => {
            launch_report::say(origin, "Completing the account save on the guest disk.");
            true
        }
        _ => false,
    }
}
pub(crate) fn tick(out: &mut LateOutput<'_>) {
    let mut login = LOGIN.lock();
    let job = match login.as_mut() {
        Some(Session::Restore {
            origin,
            method,
            guard,
            job,
        }) => {
            let (origin, method) = (*origin, *method);
            if !crate::pty::is_open(origin.session, origin.generation) {
                guard.cancel();
            }
            let result = job.poll();
            if guard.finished_cancelled(result) {
                *login = None;
                return;
            }
            match result {
                Ok(false) => return,
                Ok(true) => {
                    HOME_READY.store(true, Ordering::Release);
                    *login = match start_cli(origin, method, true) {
                        Ok(cli) => Some(Session::Run(cli)),
                        Err(e) => {
                            launch_report::say(origin, &e);
                            None
                        }
                    };
                }
                Err(e) => {
                    launch_report::say(
                        origin,
                        &format!("Could not open the private account store: {e}."),
                    );
                    *login = None;
                }
            }
            return;
        }
        Some(Session::Save {
            origin,
            job,
            logout,
        }) => {
            match job.poll() {
                Ok(false) => return,
                Ok(true) => launch_report::say(
                    *origin,
                    if *logout {
                        "Sign-out saved on this guest disk."
                    } else {
                        "Sign-in saved on this guest disk."
                    },
                ),
                Err(e) if *logout => launch_report::say(
                    *origin,
                    &format!(
                        "Sign-out was not saved. The previous sign-in may return on restart: {e}."
                    ),
                ),
                Err(e) => launch_report::say(
                    *origin,
                    &format!("The CLI signed in. Saving it on the guest disk failed: {e}."),
                ),
            }
            *login = None;
            return;
        }
        #[cfg(feature = "dawn-owner-store-neutral")]
        Some(Session::Probe {
            origin,
            job,
            saving,
        }) => {
            let result = match job.poll() {
                Ok(false) => return,
                r => r,
            };
            let phase = if *saving { "save" } else { "restore" };
            let success = result.is_ok();
            crate::serial_println!(
                "[DAWN][OWNER_FILE_PROBE] phase={} complete={} role=diagnostic_fallback acceptance_eligible=0 release_proof=0",
                phase,
                u8::from(success)
            );
            if let Err(e) = result {
                crate::serial_println!(
                    "[DAWN][OWNER_FILE_PROBE_CAUSE] cause={} role=diagnostic_fallback acceptance_eligible=0 release_proof=0",
                    e
                );
                launch_report::say(*origin, e);
            } else {
                launch_report::say(*origin, "Private file check completed.");
            }
            *login = None;
            return;
        }
        Some(Session::Terminal { .. } | Session::Interactive { .. } | Session::Unconfirmed) => {
            return;
        }
        Some(Session::AwaitExit {
            origin,
            trace,
            generation,
            child_ended,
            until,
        }) => {
            use terminal::Retirement;
            let origin = *origin;
            let phase = launch_report::phase(*trace);
            let now = crate::orchestrator::monotonic_ms();
            *login = match terminal::retired(phase, now, *until, *child_ended) {
                Retirement::Wait => return,
                Retirement::Clean => generation.map(|base| Session::Refresh {
                    origin,
                    job: owner_store::Job::refresh(origin, base),
                }),
                Retirement::Release => None,
                Retirement::Unconfirmed => {
                    launch_report::say(origin, UNCONFIRMED);
                    Some(Session::Unconfirmed)
                }
            };
            return;
        }
        Some(Session::Refresh { origin, job }) => {
            match job.poll() {
                Ok(false) => return,
                Ok(true) if job.changed() => {
                    launch_report::say(*origin, "Updated sign-in saved on this guest disk.");
                }
                Ok(true) => {}
                Err(e) => launch_report::say(
                    *origin,
                    &format!("Could not confirm the account update on the guest disk: {e}."),
                ),
            }
            *login = None;
            return;
        }
        Some(Session::Run(job)) => job,
        None => return,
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
                        "Sign-in launch outcome unknown; waiting for the process report.",
                    );
                    job.uncertain = true;
                    job.control.cancel();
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
                    "Sign-in process was refused (status {}, reason {}).",
                    response.status, response.reason
                ),
            );
            *login = None;
            return;
        }
        job.pid = Some(response.pid);
        crate::runtime::tasks::hello_world_process::dispatch_initial_if_dormant(response.pid);
    }
    let Some(pid) = job.pid else {
        return;
    };
    let open = crate::pty::is_open(job.origin.session, job.origin.generation);
    if !open {
        job.control.cancel();
    }
    // The CLI has a different PID namespace. Use the desktop's verified
    // signal helper only for the PID returned by this launch's tracked handle.
    if let Some(message) = job.control.poll(
        pid,
        job.origin,
        crate::orchestrator::monotonic_ms(),
        |pid| match ioos::proc::wait(pid, true) {
            Ok(Some(status)) => Observed::Ended(status),
            Ok(None) => Observed::Running,
            Err(_) => Observed::Unavailable,
        },
        launch_report::phase,
        launch_report::send_helper,
    ) {
        launch_report::say(job.origin, &message);
    }
    for _ in 0..8 {
        if job.pending.is_empty() {
            if !OUTPUT.drain_record(|bytes| job.pending.extend_from_slice(bytes)) {
                break;
            }
            if open
                && !job.control.cancelled()
                && let Some(url) = job
                    .browser
                    .as_mut()
                    .and_then(|browser| browser.read(&job.pending))
            {
                #[cfg(feature = "codex-host-callback")]
                job.host.offer(url);
                #[cfg(not(feature = "codex-host-callback"))]
                match crate::shell::commands::open_codex_login_link(&url, job.origin) {
                    Ok(trace) => *LOGIN_BROWSER.lock() = Some(trace),
                    Err(error) => launch_report::say(job.origin, &error),
                }
            }
        }
        #[cfg(feature = "codex-host-callback")]
        {
            if let Some(state) = job.status.as_mut() {
                state.observe(&job.pending);
            }
            job.pending.fill(0);
            job.pending.clear();
        }
        if open && !job.control.cancelled() {
            let written = out.write(job.origin, &job.pending);
            job.pending.drain(..written);
            if !job.pending.is_empty() {
                break;
            }
        } else {
            job.pending.fill(0);
            job.pending.clear();
        }
    }
    #[cfg(feature = "codex-host-callback")]
    if open && !job.control.cancelled() {
        job.host.tick();
    }
    if let Some(status) = job.control.exit
        && job.pending.is_empty()
        && OUTPUT.is_empty()
    {
        #[cfg(feature = "codex-host-callback")]
        if let Some(s) = &job.status {
            crate::serial_println!(
                "[DAWN][LOCAL_SIGNIN_STATUS] pid={} exit={} chatgpt={} absent={}",
                pid,
                status,
                u8::from(s.chatgpt),
                u8::from(s.absent)
            );
        } else {
            crate::serial_println!("[DAWN][LOCAL_SIGNIN_EXIT] pid={} exit={}", pid, status);
        }
        if open {
            launch_report::say(
                job.origin,
                &format!("codex login (pid {pid}) exited with status {status}."),
            );
        }
        *login = if job.control.should_save(job.save_on_success) {
            let save = if job.logout {
                Ok(owner_store::Job::clear(job.origin))
            } else {
                owner_store::Job::save(job.origin)
            };
            match save {
                Ok(save) => Some(Session::Save {
                    origin: job.origin,
                    job: save,
                    logout: job.logout,
                }),
                Err(e) => {
                    launch_report::say(job.origin, &format!("Account save could not start: {e}."));
                    None
                }
            }
        } else {
            None
        };
    }
}
