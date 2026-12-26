use core::cell::UnsafeCell;

use crate::ansi;
use libos_common::bootinfo::BootInfo;

pub(crate) const HIST_MAX: usize = 512;

#[derive(Clone, Copy)]
pub(crate) struct HudTscCalibState {
    pub armed: bool,
    pub start_ticks: u64,
    pub start_tsc: u64,
}

pub(crate) struct DisplayState {
    pub ansi: ansi::Ansi,
    pub hud_tsc_calib: HudTscCalibState,
    pub boot_info_ptr: *const BootInfo,
    pub next_cap_idx: usize,
    pub next_ram_idx: usize,
    pub history: heapless::Vec<heapless::Vec<char, 256>, HIST_MAX>,
    pub hist_idx: isize,
}

impl DisplayState {
    pub const fn new() -> Self {
        Self {
            ansi: ansi::Ansi::new(),
            hud_tsc_calib: HudTscCalibState {
                armed: false,
                start_ticks: 0,
                start_tsc: 0,
            },
            boot_info_ptr: core::ptr::null(),
            next_cap_idx: 0,
            next_ram_idx: 0,
            history: heapless::Vec::new(),
            hist_idx: -1,
        }
    }
}

// NOTE: DisplayOS state is single-threaded by design; access is centralized here.
// UnsafeCell is used to keep refactor no-behavior-change while making the invariant explicit.
struct DisplayStateCell(UnsafeCell<DisplayState>);

unsafe impl Sync for DisplayStateCell {}

static DISPLAY_STATE: DisplayStateCell = DisplayStateCell(UnsafeCell::new(DisplayState::new()));

#[inline]
pub(crate) unsafe fn state_ptr() -> *mut DisplayState {
    DISPLAY_STATE.0.get()
}
