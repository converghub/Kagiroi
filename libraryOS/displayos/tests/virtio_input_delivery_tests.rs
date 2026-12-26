//! Actual input event-handler body with synthetic device/query/UI endpoints.
//! Proves only emission ownership and metadata effects, not live IRQ/queue IO.
use std::sync::{
    Mutex,
    atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering},
};
static TEST_LOCK: Mutex<()> = Mutex::new(());
static UI: AtomicU32 = AtomicU32::new(0);
static REPORTS_ENDED: AtomicU32 = AtomicU32::new(0);
static QUERIES: AtomicU32 = AtomicU32::new(0);
static KEY_PRESENT: AtomicU32 = AtomicU32::new(0);
static SEAT_KEYS: AtomicU32 = AtomicU32::new(0);
#[macro_export]
macro_rules! serial_println { ($($v:tt)*) => { { let _ = format_args!($($v)*); } }; }
mod orchestrator {
    pub fn monotonic_ms() -> u64 {
        super::QUERIES.fetch_add(1, super::Ordering::Relaxed);
        100
    }
}
mod drivers {
    pub mod keyboard {
        pub fn set_virtio_keyboard_present(_: bool) {
            super::super::KEY_PRESENT.fetch_add(1, super::super::Ordering::Relaxed);
        }
    }
    pub mod framebuffer {
        pub fn fb_size() -> Option<(u32, u32)> {
            super::super::QUERIES.fetch_add(1, super::super::Ordering::Relaxed);
            Some((1280, 720))
        }
    }
}
mod ui {
    pub mod client_seat {
        /// A key on its way to the clients' seat, counted apart from the
        /// effects: the shell gets the same key as a scancode.
        pub fn key(_: u16, _: bool, _: u64) {
            super::super::SEAT_KEYS.fetch_add(1, super::super::Ordering::Relaxed);
        }
    }
}
mod mouse {
    fn effect() {
        super::UI.fetch_add(1, super::Ordering::Relaxed);
    }
    pub fn apply_virtio_abs(_: i32, _: i32, _: i32, _: i32, _: i32, _: i32) {
        effect();
    }
    pub fn apply_virtio_button(_: u16, _: bool) {
        effect();
    }
    pub fn apply_virtio_rel(_: i32, _: i32, _: i32) {
        effect();
    }
    /// The end of a report: it queues a button change seen in the report,
    /// and is counted apart from the effects.
    pub fn commit_report() {
        super::REPORTS_ENDED.fetch_add(1, super::Ordering::Relaxed);
    }
}
#[allow(dead_code)]
#[path = "../src/drivers/input/keymap.rs"]
mod keymap;
use keymap::{ScancodeSeq, keycode_to_scancode_seq, msc_scan_to_scancode_seq};
fn inject_scancode_seq(_: ScancodeSeq, _: bool) {
    UI.fetch_add(1, Ordering::Relaxed);
}
const EV_SYN: u16 = 0;
const EV_KEY: u16 = 1;
const EV_REL: u16 = 2;
const EV_ABS: u16 = 3;
const EV_MSC: u16 = 4;
const REL_X: u16 = 0;
const REL_Y: u16 = 1;
const REL_WHEEL: u16 = 8;
const ABS_X: u16 = 0;
const ABS_Y: u16 = 1;
const MSC_SCAN: u16 = 4;
const KEY_PRIMARY_STEAL_MS: u64 = 500;
static INPUT_EVENT_TOTAL: AtomicU64 = AtomicU64::new(0);
static INPUT_LAST_EVENT_MS: AtomicU64 = AtomicU64::new(0);
static INPUT_LAST_EVENT_TYPE: AtomicU32 = AtomicU32::new(0);
static INPUT_LAST_DEV_IDX: AtomicU32 = AtomicU32::new(0);
static INPUT_LAST_KEY_MS: AtomicU64 = AtomicU64::new(0);
static INPUT_LAST_POINTER_MS: AtomicU64 = AtomicU64::new(0);
static PRIMARY_POINTER_DEV_IDX: AtomicU32 = AtomicU32::new(u32::MAX);
static PRIMARY_POINTER_MODE: AtomicU8 = AtomicU8::new(0);
static PRIMARY_POINTER_LAST_ABS_MS: AtomicU64 = AtomicU64::new(0);
static PRIMARY_KEYBOARD_DEV_IDX: AtomicU32 = AtomicU32::new(u32::MAX);
static PRIMARY_KEYBOARD_LAST_MS: AtomicU64 = AtomicU64::new(0);
static EV_LOG_CNT: AtomicU8 = AtomicU8::new(0);
static MSC_LOG_CNT: AtomicU8 = AtomicU8::new(0);
static BTN_LOG_CNT: AtomicU8 = AtomicU8::new(0);
static REL_LOG_CNT: AtomicU8 = AtomicU8::new(0);
static ABS_FALLBACK_LOGGED: AtomicBool = AtomicBool::new(false);
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PointerMode {
    Rel,
    Abs,
}
#[derive(Clone, Copy)]
struct VirtioInputEvent {
    type_: u16,
    code: u16,
    value: i32,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct AbsState {
    x: i32,
    y: i32,
    min_x: i32,
    max_x: i32,
    min_y: i32,
    max_y: i32,
    have_x: bool,
    have_y: bool,
    dirty: bool,
}
#[derive(Clone, Copy, Default)]
struct InputCfgProbe {
    score: u8,
    key_any: bool,
    rel_any: bool,
    abs_any: bool,
    name_present: bool,
}
struct InputRuntime {
    dev_idx: usize,
    pointer_primary: bool,
    keyboard_primary: bool,
    probe: InputCfgProbe,
    cfg_reprobe_attempted: bool,
    cfg_probe_disabled: bool,
    cfg_ptr: Option<*mut u8>,
    mmio_regs: *mut u8,
    has_key: bool,
    has_rel: bool,
    has_abs: bool,
    pointer_mode: Option<PointerMode>,
    abs: AbsState,
    last_msc_scan: Option<u32>,
}
fn probe_device_cfg(_: Option<*mut u8>) -> InputCfgProbe {
    InputCfgProbe::default()
}
fn read_abs_state(_: Option<*mut u8>, _: usize) -> AbsState {
    AbsState::default()
}
fn read_device_name(_: Option<*mut u8>) -> Option<&'static str> {
    None
}
fn log_ev_bits_summary(_: Option<*mut u8>, _: usize) {}
fn log_mmio_regs_snapshot(_: *mut u8, _: usize, _: &str) {}
fn log_cfg_probe_details(_: Option<*mut u8>, _: usize, _: &str) {}
fn map_pointer_button(code: u16) -> Option<u16> {
    (code == 0x110).then_some(code)
}
fn allow_rel_input(rt: &InputRuntime) -> bool {
    rt.pointer_primary && rt.pointer_mode == Some(PointerMode::Rel)
}
include!("../src/drivers/input/virtio_input/event_handle.rs");
fn runtime(slot: usize) -> InputRuntime {
    InputRuntime {
        dev_idx: slot,
        pointer_primary: slot == 1,
        keyboard_primary: slot == 0,
        probe: InputCfgProbe {
            score: 1,
            ..InputCfgProbe::default()
        },
        cfg_reprobe_attempted: false,
        cfg_probe_disabled: true,
        cfg_ptr: None,
        mmio_regs: core::ptr::null_mut(),
        has_key: slot == 0,
        has_rel: false,
        has_abs: slot == 1,
        pointer_mode: (slot == 1).then_some(PointerMode::Abs),
        abs: AbsState {
            max_x: 32767,
            max_y: 32767,
            ..AbsState::default()
        },
        last_msc_scan: None,
    }
}
fn reset() {
    for v in [
        &UI,
        &REPORTS_ENDED,
        &QUERIES,
        &KEY_PRESENT,
        &INPUT_LAST_EVENT_TYPE,
        &INPUT_LAST_DEV_IDX,
    ] {
        v.store(0, Ordering::Relaxed);
    }
    for v in [
        &INPUT_EVENT_TOTAL,
        &INPUT_LAST_EVENT_MS,
        &INPUT_LAST_KEY_MS,
        &INPUT_LAST_POINTER_MS,
        &PRIMARY_POINTER_LAST_ABS_MS,
        &PRIMARY_KEYBOARD_LAST_MS,
    ] {
        v.store(0, Ordering::Relaxed);
    }
    PRIMARY_POINTER_DEV_IDX.store(u32::MAX, Ordering::Relaxed);
    PRIMARY_KEYBOARD_DEV_IDX.store(u32::MAX, Ordering::Relaxed);
    PRIMARY_POINTER_MODE.store(0, Ordering::Relaxed);
}
fn event(rt: &mut InputRuntime, kind: u16, code: u16, value: i32, emit: bool) {
    handle_input_event(
        rt,
        VirtioInputEvent {
            type_: kind,
            code,
            value,
        },
        emit,
    );
}
#[test]
fn exclusive_eleven_cycle_delivery_preserves_metadata_and_queries_but_dawn_receives_zero() {
    let _guard = TEST_LOCK.lock().unwrap();
    let execute = |emit| {
        reset();
        let mut key = runtime(0);
        let mut abs = runtime(1);
        for cycle in 1..=11 {
            let code = if cycle % 2 == 1 { 30 } else { 14 };
            event(&mut key, EV_KEY, code, 1, emit);
            event(&mut key, EV_KEY, code, 0, emit);
            event(&mut key, EV_SYN, 0, 0, emit);
            event(&mut abs, EV_ABS, ABS_X, 8192, emit);
            event(&mut abs, EV_ABS, ABS_Y, 16384, emit);
            event(&mut abs, EV_SYN, 0, 0, emit);
        }
        (
            (
                INPUT_EVENT_TOTAL.load(Ordering::Relaxed),
                QUERIES.load(Ordering::Relaxed),
                INPUT_LAST_EVENT_MS.load(Ordering::Relaxed),
                INPUT_LAST_KEY_MS.load(Ordering::Relaxed),
                INPUT_LAST_POINTER_MS.load(Ordering::Relaxed),
                abs.abs,
                key.last_msc_scan,
                abs.last_msc_scan,
            ),
            UI.load(Ordering::Relaxed),
        )
    };
    let (regular, effects) = execute(true);
    // Every report's end reaches the pointer driver, which queues a button
    // change at the place the report left the pointer.
    assert_eq!(REPORTS_ENDED.load(Ordering::Relaxed), 22);
    let (exclusive, suppressed) = execute(false);
    assert_eq!(REPORTS_ENDED.load(Ordering::Relaxed), 0);
    assert_eq!(regular, exclusive);
    assert_eq!(regular.0, 66);
    assert_eq!(effects, 33);
    assert_eq!(suppressed, 0);
    assert_eq!(exclusive.5.x, 8192);
    assert_eq!(exclusive.5.y, 16384);
    assert!(!exclusive.5.dirty);
}
#[test]
fn msc_consumption_primary_recovery_and_keyboard_presence_are_not_ui_gated() {
    let _guard = TEST_LOCK.lock().unwrap();
    reset();
    let mut key = runtime(0);
    key.keyboard_primary = false;
    key.has_key = false;
    event(&mut key, EV_MSC, MSC_SCAN, 0x1e, false);
    event(&mut key, EV_KEY, 30, 1, false);
    assert!(key.keyboard_primary && key.has_key);
    assert_eq!(key.last_msc_scan, None);
    assert_eq!(KEY_PRESENT.load(Ordering::Relaxed), 1);
    assert_eq!(UI.load(Ordering::Relaxed), 0);
    assert_eq!(PRIMARY_KEYBOARD_DEV_IDX.load(Ordering::Relaxed), 0);
    assert_eq!(INPUT_LAST_KEY_MS.load(Ordering::Relaxed), 100);
    event(&mut key, EV_SYN, 0, 0, false);
    assert_eq!(key.last_msc_scan, None);
}
#[test]
fn button_relative_and_abs_state_continue_without_duplicate_ui_effects() {
    let _guard = TEST_LOCK.lock().unwrap();
    for emit in [false, true] {
        reset();
        let mut rt = runtime(1);
        rt.pointer_mode = Some(PointerMode::Rel);
        rt.has_rel = true;
        event(&mut rt, EV_KEY, 0x110, 1, emit);
        event(&mut rt, EV_REL, REL_X, 1, emit);
        event(&mut rt, EV_REL, REL_Y, 2, emit);
        event(&mut rt, EV_REL, REL_WHEEL, 3, emit);
        assert_eq!(UI.load(Ordering::Relaxed), if emit { 4 } else { 0 });
        assert_eq!(INPUT_EVENT_TOTAL.load(Ordering::Relaxed), 4);
        assert_eq!(INPUT_LAST_POINTER_MS.load(Ordering::Relaxed), 100);
    }
}

#[test]
fn every_key_of_a_japanese_keyboard_has_its_scancode() {
    let seq = |code: u16| match keycode_to_scancode_seq(code) {
        Some(ScancodeSeq::Single(sc)) => Some((false, sc)),
        Some(ScancodeSeq::E0(sc)) => Some((true, sc)),
        None => None,
    };
    for (code, scancode) in [
        (85, 0x76),
        (89, 0x73),
        (90, 0x78),
        (91, 0x77),
        (92, 0x79),
        (93, 0x70),
        (94, 0x7B),
        (122, 0x72),
        (123, 0x71),
        (124, 0x7D),
    ] {
        assert_eq!(seq(code), Some((true, scancode)), "code {code}");
    }
    // The neighbors of 85 are what they were.
    assert_eq!(seq(84), Some((false, 84)));
    assert_eq!(seq(86), Some((false, 86)));
    assert_eq!(seq(0x58), Some((false, 0x58)));
    // No two keys share a code, so none is taken for another.
    let mut seen = std::collections::BTreeSet::new();
    for code in (1..=127).filter(|code| *code != 99) {
        if let Some(pair) = seq(code) {
            assert!(seen.insert(pair), "code {code}");
        }
    }
}
