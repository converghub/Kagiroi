//! Bounded idle window before DisplayOS completes its artifact stream.
//!
//! When the stream could otherwise complete, nothing the run asked for is
//! pending. The window then measures, for a fixed time, how often the shell
//! crosses its wait boundary and how much CPU each core service takes, and
//! only afterwards lets the stream complete, so the host receives the result
//! in the same run. Pure state: no syscalls, no clock, no emission.

/// Fixed observation length.
pub const IDLE_WINDOW_MS: u64 = 2000;
/// Core service PIDs whose CPU ticks are sampled (Orchestrator..Diagnostics).
pub const IDLE_WINDOW_SERVICE_PIDS: [u32; 5] = [1, 2, 3, 4, 5];

/// What a call site recorded in the window did (`SiteCount::kind`).
pub const SITE_DRAW_ALL: u32 = 1;
pub const SITE_RENDER_REQUEST: u32 = 2;
pub const SITE_DIRTY_TAG: u32 = 3;
pub const SITE_DIRTY: u32 = 4;
pub const SITE_TIMER_ARM: u32 = 5;
/// Distinct call sites kept per window; further ones only count as overflow.
pub const IDLE_SITE_SLOTS: usize = 24;

/// One call site seen in the window. `key` is `site_key` of the reason or
/// tag text, or of the caller's file base name; `line` is the caller's line.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SiteCount {
    pub kind: u32,
    pub key: u32,
    pub line: u32,
    pub count: u32,
}

/// Call sites that drew, asked for a render, marked the compositor dirty or
/// armed the shell timer while the window was observing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SiteTable {
    slots: [SiteCount; IDLE_SITE_SLOTS],
    used: usize,
    overflow: u32,
}

impl Default for SiteTable {
    fn default() -> Self {
        Self::new()
    }
}

impl SiteTable {
    pub const fn new() -> Self {
        Self {
            slots: [SiteCount {
                kind: 0,
                key: 0,
                line: 0,
                count: 0,
            }; IDLE_SITE_SLOTS],
            used: 0,
            overflow: 0,
        }
    }

    pub fn note(&mut self, kind: u32, key: u32, line: u32) {
        if let Some(slot) = self.slots[..self.used]
            .iter_mut()
            .find(|s| s.kind == kind && s.key == key && s.line == line)
        {
            slot.count = slot.count.saturating_add(1);
        } else if self.used < IDLE_SITE_SLOTS {
            self.slots[self.used] = SiteCount {
                kind,
                key,
                line,
                count: 1,
            };
            self.used += 1;
        } else {
            self.overflow = self.overflow.saturating_add(1);
        }
    }

    pub fn entries(&self) -> &[SiteCount] {
        &self.slots[..self.used]
    }

    /// Calls that found no free slot.
    pub fn overflow(&self) -> u32 {
        self.overflow
    }
}

/// FNV-1a (32-bit) of a site name. File paths are reduced to their base
/// name, so the key does not depend on the build's path prefix.
pub fn site_key(name: &str) -> u32 {
    let base = name.rsplit(['/', '\\']).next().unwrap_or(name);
    base.bytes().fold(0x811c_9dc5u32, |hash, byte| {
        (hash ^ u32::from(byte)).wrapping_mul(0x0100_0193)
    })
}

/// Shell state bits carried by `ShellWork::state` (end of the window).
pub const SHELL_STATE_DIRTY: u32 = 1;
pub const SHELL_STATE_RENDER_PENDING: u32 = 2;
pub const SHELL_STATE_WAYLAND_LISTENER: u32 = 4;
pub const SHELL_STATE_WAYLAND_ACTIVE: u32 = 8;
pub const SHELL_STATE_SURFV2: u32 = 16;

/// DisplayOS's own work: where the shell's time goes between waits.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ShellWork {
    /// Milliseconds spent inside registered waits.
    pub registered_wait_ms: u64,
    /// Registered waits that carried a task deadline, and their sum (ms).
    pub deadline_waits: u64,
    pub deadline_ms_sum: u64,
    pub presents: u64,
    pub draws: u64,
    /// `SHELL_STATE_*` bits at the snapshot (not a counter).
    pub state: u32,
}

impl ShellWork {
    /// Counter deltas since `start`; the state is the one at `self`.
    pub fn since(self, start: ShellWork) -> ShellWork {
        ShellWork {
            registered_wait_ms: self
                .registered_wait_ms
                .saturating_sub(start.registered_wait_ms),
            deadline_waits: self.deadline_waits.saturating_sub(start.deadline_waits),
            deadline_ms_sum: self.deadline_ms_sum.saturating_sub(start.deadline_ms_sum),
            presents: self.presents.saturating_sub(start.presents),
            draws: self.draws.saturating_sub(start.draws),
            state: self.state,
        }
    }
}

/// Monotonic counters taken at both ends of the window.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct IdleSnapshot {
    pub now_ms: u64,
    pub scheduler_ticks: u64,
    /// Registered waits that resumed (any completion).
    pub registered: u64,
    /// Resumes whose completion carried an event bit (not TIMER0 / CANCEL).
    pub event_wakes: u64,
    /// Resumes completed by their TIMER0 deadline only.
    pub timer_wakes: u64,
    /// Non-blocking boundaries the task asked for.
    pub nohang: u64,
    /// Hinted cooperate waits.
    pub cooperate: u64,
    /// `total_ticks` per entry of `IDLE_WINDOW_SERVICE_PIDS` (u64::MAX = absent).
    pub service_ticks: [u64; 5],
    pub work: ShellWork,
}

/// What the window observed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct IdleWindowResult {
    pub window_ms: u64,
    pub scheduler_ticks: u64,
    pub registered: u64,
    pub event_wakes: u64,
    pub timer_wakes: u64,
    pub nohang: u64,
    pub cooperate: u64,
    /// Ticks delta per service (u64::MAX when the service was absent).
    pub service_ticks: [u64; 5],
    pub work: ShellWork,
}

impl IdleWindowResult {
    /// Shell wait-boundary crossings per second (registered resumes plus
    /// non-blocking boundaries), rounded down.
    pub fn boundary_crossings_per_second(&self) -> u64 {
        if self.window_ms == 0 {
            return 0;
        }
        (self.registered + self.nohang + self.cooperate).saturating_mul(1000) / self.window_ms
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IdlePhase {
    NotRequested,
    Requested,
    Observing(IdleSnapshot),
    Done,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IdleWindow {
    phase: IdlePhase,
}

impl Default for IdleWindow {
    fn default() -> Self {
        Self::new()
    }
}

impl IdleWindow {
    pub const fn new() -> Self {
        Self {
            phase: IdlePhase::NotRequested,
        }
    }

    pub fn phase(&self) -> IdlePhase {
        self.phase
    }

    /// Asked by the stream-completion gate. The first request starts the
    /// window; completion is allowed only once the window has finished.
    pub fn completion_allowed(&mut self) -> bool {
        match self.phase {
            IdlePhase::NotRequested => {
                self.phase = IdlePhase::Requested;
                false
            }
            IdlePhase::Requested | IdlePhase::Observing(_) => false,
            IdlePhase::Done => true,
        }
    }

    /// Whether `drive` needs a snapshot now (start or possible end).
    pub fn wants_snapshot(&self) -> bool {
        matches!(self.phase, IdlePhase::Requested | IdlePhase::Observing(_))
    }

    /// Driven from the shell wait boundary with a fresh snapshot. Returns the
    /// result exactly once, when the fixed window has elapsed.
    pub fn drive(&mut self, now: IdleSnapshot) -> Option<IdleWindowResult> {
        match self.phase {
            IdlePhase::Requested => {
                self.phase = IdlePhase::Observing(now);
                None
            }
            IdlePhase::Observing(start)
                if now.now_ms.saturating_sub(start.now_ms) >= IDLE_WINDOW_MS =>
            {
                self.phase = IdlePhase::Done;
                let mut service_ticks = [u64::MAX; 5];
                for (i, slot) in service_ticks.iter_mut().enumerate() {
                    if start.service_ticks[i] != u64::MAX && now.service_ticks[i] != u64::MAX {
                        *slot = now.service_ticks[i].saturating_sub(start.service_ticks[i]);
                    }
                }
                Some(IdleWindowResult {
                    window_ms: now.now_ms.saturating_sub(start.now_ms),
                    scheduler_ticks: now.scheduler_ticks.saturating_sub(start.scheduler_ticks),
                    registered: now.registered.saturating_sub(start.registered),
                    event_wakes: now.event_wakes.saturating_sub(start.event_wakes),
                    timer_wakes: now.timer_wakes.saturating_sub(start.timer_wakes),
                    nohang: now.nohang.saturating_sub(start.nohang),
                    cooperate: now.cooperate.saturating_sub(start.cooperate),
                    service_ticks,
                    work: now.work.since(start.work),
                })
            }
            _ => None,
        }
    }
}
