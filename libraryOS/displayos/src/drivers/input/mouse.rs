// no direct event types needed here; keyboard driver demultiplexes IRQ ring
// Reuse the shared IRQ ring managed by the keyboard driver
use super::keyboard;
use core::sync::atomic::{AtomicBool, AtomicI32, AtomicU8, AtomicU32, Ordering};
use libos_common::event::{EVENT_TYPE_IRQ, IRQ_MOUSE};

// evdev button codes (for virtio-input)
const BTN_LEFT: u16 = 0x110;
const BTN_RIGHT: u16 = 0x111;
const BTN_MIDDLE: u16 = 0x112;

#[derive(Clone, Copy, Debug, Default)]
pub struct MouseNorm {
    pub dx: i16,
    pub dy: i16,     // 画面座標系に合わせて後段で反転可
    pub buttons: u8, // bit0:L, bit1:R, bit2:M
    pub wheel: i8,   // -1,0,1 程度（4バイト時）
}

#[inline]
fn decode_ps2_raw(data64: u64) -> Option<MouseNorm> {
    let len = ((data64 >> 24) & 0xFF) as u8;
    let b0 = (data64 & 0xFF) as u8;
    let b1 = ((data64 >> 8) & 0xFF) as u8;
    let b2 = ((data64 >> 16) & 0xFF) as u8;
    let mut ev = MouseNorm::default();
    if len == 3 || len == 4 {
        // b0: bit0=L, bit1=R, bit2=M, bit3=1, bit4=Xsign, bit5=Ysign, bit6=Xovf, bit7=Yovf
        ev.buttons = b0 & 0x07;
        // PS/2 の dx/dy は 8bit 符号付 (sign bitはb1/b2にも含まれる)。
        ev.dx = (b1 as i8) as i16;
        ev.dy = (b2 as i8) as i16; // 画面座標系では後で符号反転する場合あり
        if len == 4 {
            let b3 = ((data64 >> 32) & 0xFF) as u8;
            ev.wheel = b3 as i8;
        }
        return Some(ev);
    }
    None
}

/// 1件だけマウスイベントを取り出し、正規化して返す
pub fn poll() -> Option<MouseNorm> {
    // 非消費ポーリング: 入力リングのバインド状態だけ保証して、
    // 実際の取り出しは keyboard 側のデマルチプレクサに任せる
    keyboard::ensure_irq_ring_bound();
    None
}

/// Apply a single PS/2 raw `data64` packet to the on-screen cursor.
// --- Event coalescing for smooth cursor ---
static DX_ACC: AtomicI32 = AtomicI32::new(0);
static DY_ACC: AtomicI32 = AtomicI32::new(0);
static WHEEL_ACC: AtomicI32 = AtomicI32::new(0);
/// A button transition belongs to the pointer location at input delivery,
/// even if more motion or the release arrives before the next shell step.
pub(crate) type LeftEdges = heapless::Deque<(i32, i32, bool), 32>;
static LEFT_EDGES: crate::util::sync::Mutex<LeftEdges> =
    crate::util::sync::Mutex::new(LeftEdges::new());
static LEFT_EDGES_LOST: AtomicBool = AtomicBool::new(false);

/// Presses and releases of the other buttons, with the place each happened:
/// the bit of the button, x, y and whether it went down.
pub(crate) type OtherEdges = heapless::Deque<(u8, i32, i32, bool), 32>;
static OTHER_EDGES: crate::util::sync::Mutex<OtherEdges> =
    crate::util::sync::Mutex::new(OtherEdges::new());

/// Where the pointer is with the motion that was not drawn yet.
fn delivered_xy() -> (i32, i32) {
    let (x, y) = crate::drivers::framebuffer::cursor_xy_px();
    let (w, h) = crate::drivers::framebuffer::fb_size().unwrap_or((0, 0));
    let x = (x as i32)
        .saturating_add(DX_ACC.load(Ordering::Relaxed))
        .clamp(0, (w as i32).saturating_sub(1).max(0));
    let y = (y as i32)
        .saturating_add(DY_ACC.load(Ordering::Relaxed))
        .clamp(0, (h as i32).saturating_sub(1).max(0));
    (x, y)
}

/// Queues what changed of the buttons with the place it happened.
fn record_edges(previous: u8, next: u8) {
    record_left_edge(previous, next);
    let changed = (previous ^ next) & 0b110;
    if changed == 0 {
        return;
    }
    let (x, y) = delivered_xy();
    for bit in [0b010, 0b100] {
        if changed & bit != 0
            && let Some(mut edges) = OTHER_EDGES.try_lock()
        {
            let _ = edges.push_back((bit, x, y, next & bit != 0));
        }
    }
}

/// The presses and releases of the right and the middle button since the
/// last call.
pub(crate) fn take_other_edges() -> OtherEdges {
    core::mem::take(&mut *OTHER_EDGES.lock())
}

fn record_left_edge(previous: u8, next: u8) {
    if (previous ^ next) & 1 == 0 {
        return;
    }
    let (x, y) = delivered_xy();
    if !LEFT_EDGES
        .try_lock()
        .is_some_and(|mut edges| edges.push_back((x, y, next & 1 != 0)).is_ok())
    {
        LEFT_EDGES_LOST.store(true, Ordering::Release);
    }
}

/// A change of the left button in a virtio-input report, waiting for the
/// report's end (`EV_SYN`): a pointer position in the same report comes
/// before it, and the change belongs to that position.
static PENDING_LEFT: crate::util::sync::Mutex<Option<(u8, u8)>> =
    crate::util::sync::Mutex::new(None);

/// The end of a virtio-input report: a change of the left button in it is
/// queued with the place the report left the pointer at.
pub fn commit_report() {
    let pending = PENDING_LEFT.lock().take();
    if let Some((previous, next)) = pending {
        record_edges(previous, next);
    }
}

pub(crate) fn take_left_edges() -> Option<LeftEdges> {
    let edges = core::mem::take(&mut *LEFT_EDGES.lock());
    (!LEFT_EDGES_LOST.swap(false, Ordering::AcqRel)).then_some(edges)
}

static BUTTONS_LAT: AtomicU8 = AtomicU8::new(0);
static PREV_BUTTONS: AtomicU8 = AtomicU8::new(0);
static ABS_MOVED: AtomicBool = AtomicBool::new(false);
static BUTTON_EVENT: AtomicBool = AtomicBool::new(false);
static LOG_BTN_LAST: AtomicU8 = AtomicU8::new(0xFF);
static LOG_BTN_CNT: AtomicU32 = AtomicU32::new(0);
static LOG_MOVE_CNT: AtomicU32 = AtomicU32::new(0);
static IRQ12_SEEN: AtomicU32 = AtomicU32::new(0);
static IRQ12_ZERO_LOG: AtomicU32 = AtomicU32::new(0);
static IRQ12_SEEN_ONCE: AtomicBool = AtomicBool::new(false);
static EVENT_PENDING: AtomicBool = AtomicBool::new(false);
const POINTER_PS2_SUPPRESS_MS: u64 = 200;

fn log_if_no_irq12(label: &str) {
    if IRQ12_SEEN.load(Ordering::Relaxed) > 0 {
        return;
    }
    let sample = IRQ12_ZERO_LOG.fetch_add(1, Ordering::Relaxed);
    if sample < 8 || sample.is_power_of_two() {
        crate::serial_println!(
            "[IRQ] mouse irq12 not observed label={} sample={}",
            label,
            sample + 1
        );
    }
}

#[cfg(target_arch = "x86_64")]
pub fn record_irq12(label: &str) {
    let prev = IRQ12_SEEN.fetch_add(1, Ordering::Relaxed);
    if prev == 0 {
        IRQ12_SEEN_ONCE.store(true, Ordering::Release);
        crate::serial_println!(
            "[IRQ] mouse irq12 first event label={} total={}",
            label,
            prev + 1
        );
    } else if (prev + 1).is_power_of_two() && prev < 256 {
        crate::serial_println!("[IRQ] mouse irq12 count={} label={}", prev + 1, label);
    }
}

#[cfg(not(target_arch = "x86_64"))]
pub fn record_irq12(label: &str) {
    let _ = label;
}

#[cfg(target_arch = "x86_64")]
pub fn warn_irq12_if_absent(label: &str) {
    log_if_no_irq12(label);
}

#[cfg(not(target_arch = "x86_64"))]
pub fn warn_irq12_if_absent(label: &str) {
    let _ = label;
}

pub fn apply_event_data64(data64: u64) {
    record_irq12("apply");
    if let Some(m) = decode_ps2_raw(data64) {
        EVENT_PENDING.store(true, Ordering::Release);
        if m.dx != 0 || m.dy != 0 || m.wheel != 0 {
            let n = LOG_MOVE_CNT.fetch_add(1, Ordering::Relaxed);
            if n < 8 || n.is_power_of_two() {
                crate::serial_println!(
                    "[MOUSE] move dx={} dy={} wheel={} buttons=0x{:02x}",
                    m.dx,
                    m.dy,
                    m.wheel,
                    m.buttons
                );
            }
        }
        // Yは画面下向きに反転して合算
        DX_ACC.fetch_add(m.dx as i32, Ordering::Relaxed);
        DY_ACC.fetch_add(-(m.dy as i32), Ordering::Relaxed);
        if m.wheel != 0 {
            WHEEL_ACC.fetch_add(m.wheel as i32, Ordering::Relaxed);
        }
        record_edges(BUTTONS_LAT.swap(m.buttons, Ordering::Relaxed), m.buttons);
        BUTTON_EVENT.store(true, Ordering::Relaxed);
        // 最小限のデバッグ: ボタン状態が変化した最初の数回だけ表示
        let last = LOG_BTN_LAST.load(Ordering::Relaxed);
        if last != m.buttons {
            LOG_BTN_LAST.store(m.buttons, Ordering::Relaxed);
            let n = LOG_BTN_CNT.fetch_add(1, Ordering::Relaxed);
            if n < 8 {
                crate::serial_println!(
                    "[MOUSE] buttons=0x{:02x} dx={} dy={} wheel={}",
                    m.buttons,
                    m.dx,
                    m.dy,
                    m.wheel
                );
            }
        }
    }
}

/// virtio-input の相対移動/ホイール反映（累積）
pub fn apply_virtio_rel(dx: i32, dy: i32, wheel: i32) {
    if dx != 0 || dy != 0 || wheel != 0 {
        EVENT_PENDING.store(true, Ordering::Release);
    }
    if (dx != 0 || dy != 0)
        && let Some((w, h)) = crate::drivers::framebuffer::fb_size()
    {
        let (x, y) = crate::drivers::framebuffer::cursor_xy_px();
        // Clipping after the sum loses movement away from a screen edge when
        // two reports (e.g. home then move) arrive before the next repaint.
        for (acc, pos, delta, size) in [(&DX_ACC, x as i32, dx, w), (&DY_ACC, y as i32, dy, h)] {
            if delta != 0 && size > 0 {
                let _ = acc.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |old| {
                    Some(
                        pos.saturating_add(old)
                            .saturating_add(delta)
                            .clamp(0, size as i32 - 1)
                            - pos,
                    )
                });
            }
        }
    }
    if wheel != 0 {
        WHEEL_ACC.fetch_add(wheel.clamp(-6, 6), Ordering::Relaxed);
    }
}

/// virtio-input の絶対座標を画面座標へマッピングして反映
pub fn apply_virtio_abs(x: i32, y: i32, min_x: i32, max_x: i32, min_y: i32, max_y: i32) {
    let Some((w, h)) = crate::drivers::framebuffer::fb_size() else {
        return;
    };
    let w = w as i32;
    let h = h as i32;
    if w <= 0 || h <= 0 {
        return;
    }
    let px = if max_x > min_x {
        let span = (max_x - min_x).max(1) as i64;
        let v = (x - min_x).clamp(0, max_x - min_x) as i64;
        ((v * (w as i64 - 1)) / span) as i32
    } else {
        x.clamp(0, w - 1)
    };
    let py = if max_y > min_y {
        let span = (max_y - min_y).max(1) as i64;
        let v = (y - min_y).clamp(0, max_y - min_y) as i64;
        ((v * (h as i64 - 1)) / span) as i32
    } else {
        y.clamp(0, h - 1)
    };
    EVENT_PENDING.store(true, Ordering::Release);
    let (cx, cy) = crate::drivers::framebuffer::cursor_xy_px();
    if cx as i32 != px || cy as i32 != py {
        crate::drivers::framebuffer::cursor_set_xy_px(px, py);
        ABS_MOVED.store(true, Ordering::Relaxed);
    }
}

/// virtio-input のボタン状態更新（EV_KEY BTN_*）
pub fn apply_virtio_button(code: u16, pressed: bool) {
    let mask = match code {
        BTN_LEFT => 0x1,
        BTN_RIGHT => 0x2,
        BTN_MIDDLE => 0x4,
        _ => 0,
    };
    if mask == 0 {
        return;
    }
    EVENT_PENDING.store(true, Ordering::Release);
    loop {
        let cur = BUTTONS_LAT.load(Ordering::Relaxed);
        let next = if pressed { cur | mask } else { cur & !mask };
        if BUTTONS_LAT
            .compare_exchange(cur, next, Ordering::SeqCst, Ordering::Relaxed)
            .is_ok()
        {
            BUTTON_EVENT.store(true, Ordering::Relaxed);
            // Queued at the report's end, with its position. A change whose
            // report never ended goes first, at the place it had.
            let earlier = PENDING_LEFT.lock().replace((cur, next));
            if let Some((previous, next)) = earlier {
                record_edges(previous, next);
            }
            if cur != next {
                LOG_BTN_LAST.store(next, Ordering::Relaxed);
                let n = LOG_BTN_CNT.fetch_add(1, Ordering::Relaxed);
                if n < 8 {
                    crate::serial_println!(
                        "[MOUSE] virtio buttons=0x{:02x} code=0x{:x} pressed={}",
                        next,
                        code,
                        pressed
                    );
                }
            }
            break;
        }
    }
}

/// 1フレームあたり1回だけ呼び、合算した移動/ホイールを反映。
pub fn flush_coalesced() -> bool {
    let dx = DX_ACC.swap(0, Ordering::Relaxed) as i16;
    let dy = DY_ACC.swap(0, Ordering::Relaxed) as i16;
    let mut moved = ABS_MOVED.swap(false, Ordering::Relaxed);
    let button_event = BUTTON_EVENT.swap(false, Ordering::Relaxed);
    if button_event {
        moved = true;
    }
    if dx != 0 || dy != 0 {
        crate::drivers::framebuffer::cursor_move_by(dx, dy);
        moved = true;
    }
    let wheel = WHEEL_ACC.swap(0, Ordering::Relaxed);
    if wheel != 0 {
        let lines = wheel.clamp(-6, 6); // まとめて来た分を安全にクランプ
        let (x, y) = crate::drivers::framebuffer::cursor_xy_px();
        // The first guide has nothing to scroll, and nothing under it does.
        if !crate::ui::shell_welcome::is_open()
            && !crate::ui::shell_bar::wheel(lines, (x as i32, y as i32))
            && !crate::ui::client_seat::wheel(lines, (x as i32, y as i32))
            && !crate::ui::memo::wheel(lines)
            && !crate::ui::files::wheel(lines)
            && !crate::ui::shell_palette::parts_wheel(lines, (x as i32, y as i32))
            && !crate::ui::shell_palette::settings_wheel(lines, (x as i32, y as i32))
            && !crate::ui::terminal::surface_scroll_history(lines * 3, true)
        {
            crate::drivers::framebuffer::scrollback_wheel(lines);
        }
        moved = true;
    }
    let _buttons = BUTTONS_LAT.load(Ordering::Relaxed);
    // 更新の最後に前回ボタン状態を反映
    PREV_BUTTONS.store(_buttons, Ordering::Relaxed);
    moved
}

/// 最後のポインタ入力があったかどうかを取得し、フラグをクリアする。
pub fn take_event_pending() -> bool {
    EVENT_PENDING.swap(false, Ordering::AcqRel)
}

/// pollした正規化イベントを画面へ反映（カーソル移動）
pub fn pump_and_render_cursor() {
    if crate::drivers::virtio_input::pointer_active_recent(POINTER_PS2_SUPPRESS_MS) {
        return;
    }
    // IRQ12 専用リングを積極的にドレイン
    keyboard::ensure_irq_ring_bound();
    for _ in 0..64 {
        if let Some(ev) = keyboard::ring_pop_mouse_irq() {
            if ev.type_ == EVENT_TYPE_IRQ && ev.data32 == IRQ_MOUSE {
                apply_event_data64(ev.data64);
            }
        } else {
            break;
        }
    }
}

/// 現在のボタン状態（bit0:L, bit1:R, bit2:M）
pub fn buttons_state() -> u8 {
    BUTTONS_LAT.load(Ordering::Relaxed)
}
/// 前回から押されたボタンのビット
pub fn buttons_pressed() -> u8 {
    let cur = BUTTONS_LAT.load(Ordering::Relaxed);
    let prev = PREV_BUTTONS.load(Ordering::Relaxed);
    cur & !prev
}
/// 前回から離されたボタンのビット
pub fn buttons_released() -> u8 {
    let cur = BUTTONS_LAT.load(Ordering::Relaxed);
    let prev = PREV_BUTTONS.load(Ordering::Relaxed);
    (!cur) & prev
}
