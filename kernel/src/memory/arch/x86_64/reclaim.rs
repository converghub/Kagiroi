use crate::sync::Mutex;
use abi::reclaim::{
    ExoReclaimReleaseV1, ExoReclaimRequestV1, REQUEST_VERSION_V1, STATUS_DEFER, STATUS_PARTIAL,
};
use core::cmp::max;
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering as AtomicOrdering};
use x86_64::PhysAddr;
use x86_64::structures::paging::{PhysFrame, Size4KiB};

use crate::cap::res_table::RES_TABLE;
use crate::cap::resid::ResId;
use crate::serial_println;
use crate::storage::DISPLAYOS_PID;

const DEFAULT_TARGET_PAGES: u32 = 16;
const DEADLINE_SOFT_USEC: u32 = 300_000;
const DEADLINE_HARD_USEC: u32 = 150_000;
const MAX_TARGET_PAGES: u32 = 1024;
const SOFT_WATERMARK_PCT: u64 = 10;
const HARD_WATERMARK_PCT: u64 = 2;
const MIN_FREE_SOFT_PAGES: u64 = 256;
const MIN_FREE_HARD_PAGES: u64 = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Session {
    session_id: u32,
    pressure: u16,
    target_pages: u32,
    deadline_usec: u32,
    released_pages: u32,
    issued: bool,
}

impl Session {
    fn to_request(&self) -> ExoReclaimRequestV1 {
        ExoReclaimRequestV1 {
            version: REQUEST_VERSION_V1,
            pressure: self.pressure,
            session_id: self.session_id,
            target_pages: self.target_pages,
            deadline_usec: self.deadline_usec,
            reserved: 0,
        }
    }
}

struct ReclaimManager {
    session: Option<Session>,
}

impl ReclaimManager {
    const fn new() -> Self {
        Self { session: None }
    }

    #[cfg(feature = "force-reclaim")]
    fn ensure_force_session(&mut self) {
        if self.session.is_some() {
            return;
        }
        let session = Session {
            session_id: next_session_id(),
            pressure: abi::reclaim::PRESSURE_HARD,
            target_pages: DEFAULT_TARGET_PAGES,
            deadline_usec: DEADLINE_HARD_USEC,
            released_pages: 0,
            issued: false,
        };
        serial_println!(
            "[RECLAIM] force session id={} target={} pressure=hard",
            session.session_id,
            session.target_pages
        );
        notify_reclaim(&session);
        self.session = Some(session);
    }

    #[cfg(not(feature = "force-reclaim"))]
    fn ensure_force_session(&mut self) {}

    fn ensure_session(&mut self, hint: PressureHint, reason: &'static str) {
        match self.session.as_mut() {
            None => {
                let session = Session {
                    session_id: next_session_id(),
                    pressure: hint.pressure,
                    target_pages: hint.target_pages,
                    deadline_usec: hint.deadline_usec,
                    released_pages: 0,
                    issued: false,
                };
                serial_println!(
                    "[RECLAIM] session start id={} target={} pressure={} free={}/{} reason={}",
                    session.session_id,
                    session.target_pages,
                    pressure_label(session.pressure),
                    hint.free_frames,
                    hint.total_frames,
                    reason
                );
                notify_reclaim(&session);
                self.session = Some(session);
            }
            Some(session) => {
                let mut updated = false;
                if hint.pressure > session.pressure {
                    session.pressure = hint.pressure;
                    updated = true;
                }
                if hint.target_pages > session.target_pages {
                    session.target_pages = hint.target_pages;
                    updated = true;
                }
                if hint.deadline_usec < session.deadline_usec {
                    session.deadline_usec = hint.deadline_usec;
                    updated = true;
                }
                if updated {
                    session.issued = false;
                    serial_println!(
                        "[RECLAIM] session update id={} target={} pressure={} free={}/{} reason={}",
                        session.session_id,
                        session.target_pages,
                        pressure_label(session.pressure),
                        hint.free_frames,
                        hint.total_frames,
                        reason
                    );
                    notify_reclaim(session);
                }
            }
        }
    }
}

static NEXT_SESSION_ID: AtomicU32 = AtomicU32::new(1);
static MANAGER: Mutex<ReclaimManager> = Mutex::new(ReclaimManager::new());
static TOTAL_FRAMES: AtomicU64 = AtomicU64::new(0);

fn notify_reclaim(session: &Session) {
    crate::event::push_reclaim_event(session.session_id, session.target_pages);
    crate::sched::waitset::signal(DISPLAYOS_PID, abi::waitset::WAITSET_RECLAIM);
    crate::sched::wake_pid(DISPLAYOS_PID);
}

#[derive(Debug)]
pub enum PollError {
    NoRequest,
}

#[derive(Debug)]
pub enum ReleaseError {
    NoSession,
    InvalidSession,
    InvalidResource,
    NotOwner,
}

#[derive(Debug)]
pub enum StatusError {
    NoSession,
    InvalidSession,
}

fn next_session_id() -> u32 {
    let raw = NEXT_SESSION_ID
        .fetch_add(1, AtomicOrdering::Relaxed)
        .wrapping_add(0);
    if raw == 0 {
        NEXT_SESSION_ID.store(1, AtomicOrdering::Relaxed);
        1
    } else {
        raw
    }
}

fn pressure_label(pressure: u16) -> &'static str {
    if pressure == abi::reclaim::PRESSURE_HARD {
        "hard"
    } else {
        "soft"
    }
}

struct PressureHint {
    pressure: u16,
    target_pages: u32,
    deadline_usec: u32,
    free_frames: u64,
    total_frames: u64,
}

fn target_pages_for(pressure: u16, total_frames: u64) -> u32 {
    let total_u32 = core::cmp::min(total_frames, u32::MAX as u64) as u32;
    let scale = if pressure == abi::reclaim::PRESSURE_HARD {
        total_u32 / 64
    } else {
        total_u32 / 128
    };
    let base = if pressure == abi::reclaim::PRESSURE_HARD {
        DEFAULT_TARGET_PAGES.saturating_mul(4)
    } else {
        DEFAULT_TARGET_PAGES.saturating_mul(2)
    };
    let desired = base.max(scale).max(DEFAULT_TARGET_PAGES);
    desired.min(MAX_TARGET_PAGES)
}

fn pressure_hint(free_frames: u64, total_frames: u64) -> Option<PressureHint> {
    if total_frames == 0 {
        return None;
    }
    let soft_mark = max(
        total_frames.saturating_mul(SOFT_WATERMARK_PCT) / 100,
        MIN_FREE_SOFT_PAGES,
    );
    let hard_mark = max(
        total_frames.saturating_mul(HARD_WATERMARK_PCT) / 100,
        MIN_FREE_HARD_PAGES,
    );
    if free_frames <= hard_mark {
        Some(PressureHint {
            pressure: abi::reclaim::PRESSURE_HARD,
            target_pages: target_pages_for(abi::reclaim::PRESSURE_HARD, total_frames),
            deadline_usec: DEADLINE_HARD_USEC,
            free_frames,
            total_frames,
        })
    } else if free_frames <= soft_mark {
        Some(PressureHint {
            pressure: abi::reclaim::PRESSURE_SOFT,
            target_pages: target_pages_for(abi::reclaim::PRESSURE_SOFT, total_frames),
            deadline_usec: DEADLINE_SOFT_USEC,
            free_frames,
            total_frames,
        })
    } else {
        None
    }
}

pub fn set_total_frames(total_frames: u64) {
    TOTAL_FRAMES.store(total_frames, AtomicOrdering::Relaxed);
}

fn total_frames() -> u64 {
    TOTAL_FRAMES.load(AtomicOrdering::Relaxed)
}

pub fn notify_allocation_failure() {
    let total = total_frames().max(1);
    let hint = PressureHint {
        pressure: abi::reclaim::PRESSURE_HARD,
        target_pages: target_pages_for(abi::reclaim::PRESSURE_HARD, total),
        deadline_usec: DEADLINE_HARD_USEC,
        free_frames: 0,
        total_frames: total,
    };
    let mut mgr = MANAGER.lock();
    mgr.ensure_session(hint, "alloc_fail");
}

pub fn notify_low_watermark(free_frames: u64, total_frames: u64) {
    let Some(hint) = pressure_hint(free_frames, total_frames) else {
        return;
    };
    let mut mgr = MANAGER.lock();
    mgr.ensure_session(hint, "low_watermark");
}

pub fn poll_request() -> Result<ExoReclaimRequestV1, PollError> {
    let mut mgr = MANAGER.lock();
    mgr.ensure_force_session();
    let session = mgr.session.as_mut().ok_or(PollError::NoRequest)?;
    session.issued = true;
    Ok(session.to_request())
}

pub fn release_pages(
    session_id: u32,
    entries: &[ExoReclaimReleaseV1],
    caller_pid: u32,
) -> Result<u32, ReleaseError> {
    let mut mgr = MANAGER.lock();
    let session = mgr.session.as_mut().ok_or(ReleaseError::NoSession)?;
    if session.session_id != session_id {
        return Err(ReleaseError::InvalidSession);
    }

    let mut accepted = 0u32;
    for entry in entries {
        if entry.res_id == 0 {
            return Err(ReleaseError::InvalidResource);
        }
        let res = ResId::new(entry.res_id);
        if res.ty() != 0 {
            return Err(ReleaseError::InvalidResource);
        }
        let pfn = res.payload() as u64;
        match RES_TABLE.release(res, caller_pid) {
            Ok(()) => {
                let phys = PhysAddr::new(pfn << 12);
                if let Some(allocator) = crate::FRAME_ALLOCATOR.lock().as_mut() {
                    if let Ok(frame) = PhysFrame::<Size4KiB>::from_start_address(phys) {
                        allocator.free_frame(frame);
                    }
                }
                accepted += 1;
            }
            Err(_) => return Err(ReleaseError::NotOwner),
        }
    }

    session.released_pages = session.released_pages.saturating_add(accepted);
    Ok(accepted)
}

pub fn update_status(
    session_id: u32,
    status_flags: u32,
    released_pages: u32,
) -> Result<(), StatusError> {
    let mut mgr = MANAGER.lock();
    let session = mgr.session.as_mut().ok_or(StatusError::NoSession)?;
    if session.session_id != session_id {
        return Err(StatusError::InvalidSession);
    }
    session.released_pages = released_pages;

    if (status_flags & STATUS_DEFER) != 0 {
        session.issued = false;
        if (status_flags & STATUS_PARTIAL) != 0 {
            serial_println!(
                "[RECLAIM] session id={} partial={} keep active",
                session.session_id,
                released_pages
            );
        }
        return Ok(());
    }

    serial_println!(
        "[RECLAIM] session id={} complete released={} flags=0x{:x}",
        session.session_id,
        released_pages,
        status_flags
    );
    mgr.session = None;
    Ok(())
}
