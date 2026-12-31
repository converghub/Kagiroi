use core::sync::atomic::{AtomicU32, Ordering as AtomicOrdering, fence};

use crate::drivers::keyboard::KeyEvent;
use crate::ui::compositor::{self, SurfaceFlags, SurfaceInfo, SurfaceState};
use abi::input as abi_input;

pub(crate) mod pending;

/// The palette, an open menu, the first guide, the sheet of what is open and
/// a window being arranged have every key for a while. The focus stays where
/// it is, so that closing them returns the keyboard to the same window.
pub fn desktop_has_keys() -> bool {
    crate::ui::shell_palette::is_open()
        || crate::ui::shell_menu::is_open()
        || crate::ui::shell_overview::is_open()
        || crate::ui::shell_welcome::is_open()
        || crate::ui::window_keys::is_active()
}

fn focused_surface() -> Option<SurfaceInfo> {
    if desktop_has_keys() {
        return None;
    }
    let win_id = compositor::focused_id()?;
    let info = compositor::surface_snapshot(win_id)?;
    if info.state != SurfaceState::Active {
        return None;
    }
    if info.flags.contains(SurfaceFlags::SECURE) {
        return None;
    }
    if !info.is_primary() {
        return None;
    }
    Some(info)
}

fn is_global_key(key: KeyEvent) -> bool {
    matches!(
        key,
        KeyEvent::CtrlP
            | KeyEvent::AltTab
            | KeyEvent::AltShiftTab
            | KeyEvent::AltDigit(_)
            | KeyEvent::AltF4
            | KeyEvent::PrintScreen { .. }
            | KeyEvent::CtrlF5
            | KeyEvent::F1
            | KeyEvent::F2
            | KeyEvent::F3
            | KeyEvent::F4
            | KeyEvent::F5
            | KeyEvent::F6
            | KeyEvent::F7
            | KeyEvent::F8
            | KeyEvent::F9
    )
}

/// Whether a window of DisplayOS's own that takes its keys itself has the
/// keyboard: the Memo's, or that of the files.
pub fn own_window_has_keyboard() -> bool {
    crate::ui::memo::has_keyboard() || crate::ui::files::has_keyboard()
}

/// Whether a key is the Memo window's: all but the desktop's own are while
/// it has the keyboard, and of those the one its composition uses.
fn is_memo_key(key: KeyEvent) -> bool {
    crate::ui::memo::has_keyboard() && (!is_global_key(key) || crate::ui::memo::composes_with(&key))
}

/// The same for the window of the files.
fn is_files_key(key: KeyEvent) -> bool {
    crate::ui::files::has_keyboard()
        && (!is_global_key(key) || crate::ui::files::composes_with(&key))
}

/// Gives a key to the one of these windows it is for. False when it is for
/// neither.
fn take_own_key(key: KeyEvent, shift: bool) -> bool {
    if is_memo_key(key) {
        crate::ui::memo::take_key(key, shift);
    } else if is_files_key(key) {
        crate::ui::files::take_key(key, shift);
    } else {
        return false;
    }
    true
}

pub fn should_enqueue_key_for_shell(key: KeyEvent) -> bool {
    if is_memo_key(key) || is_files_key(key) || crate::ui::client_seat::composes_with(&key) {
        return false;
    }
    let owned = focused_surface().is_some() || crate::ui::client_seat::takes_keys();
    !owned || is_global_key(key)
}

pub fn notify_focus_change(next: Option<u16>) {
    let Some(win_id) = next else {
        return;
    };
    if let Some(info) = compositor::surface_snapshot(win_id) {
        crate::trace::klog2::emit_focus_route_changed(info.id, info.owner_pid);
        crate::serial_println!(
            "[SURF2] focus win={} owner={} state={:?}",
            win_id,
            info.owner_pid,
            info.state
        );
    }
}

pub fn route_key_event(key: KeyEvent) -> bool {
    // DisplayOS's own windows take their keys here, before they could reach
    // a terminal behind them.
    if take_own_key(key, crate::drivers::keyboard::shift_is_held()) {
        return true;
    }
    // A client's window has the keyboard: it was given the key by its number
    // where the key arrived (`ui::client_seat`), so this one is spent.
    if crate::ui::client_seat::takes_keys() {
        return !is_global_key(key) || crate::ui::client_seat::composes_with(&key);
    }
    let Some(info) = focused_surface() else {
        return false;
    };
    if is_global_key(key) {
        return false;
    }
    let Some(ev) = encode_key_event(key) else {
        return false;
    };
    push_event(info, ev)
}

pub fn route_pointer_event(x: i32, y: i32, buttons: u8, moved: bool) -> bool {
    let Some(info) = focused_surface() else {
        return false;
    };
    let flags = if moved {
        abi_input::INPUT_POINTER_FLAG_MOVED
    } else {
        0
    };
    let ev = abi_input::InputEventV1 {
        kind: abi_input::INPUT_KIND_POINTER,
        flags,
        a: x,
        b: y,
        c: buttons as i32,
        d: 0,
    };
    push_event(info, ev)
}

fn encode_key_event(key: KeyEvent) -> Option<abi_input::InputEventV1> {
    let mut ev = abi_input::InputEventV1 {
        kind: abi_input::INPUT_KIND_KEY,
        flags: abi_input::INPUT_KEY_FLAG_PRESSED,
        ..Default::default()
    };
    match key {
        KeyEvent::Char(ch) => {
            ev.flags |= abi_input::INPUT_KEY_FLAG_CHAR;
            ev.a = ch as u32 as i32;
        }
        KeyEvent::Tab => {
            ev.a = abi_input::INPUT_KEY_TAB as i32;
        }
        KeyEvent::AltTab => {
            ev.a = abi_input::INPUT_KEY_ALT_TAB as i32;
        }
        KeyEvent::AltDigit(d) => {
            ev.a = abi_input::INPUT_KEY_ALT_DIGIT as i32;
            ev.b = d as i32;
        }
        KeyEvent::Enter => {
            ev.a = abi_input::INPUT_KEY_ENTER as i32;
        }
        KeyEvent::Esc => {
            ev.a = abi_input::INPUT_KEY_ESC as i32;
        }
        KeyEvent::Backspace => {
            ev.a = abi_input::INPUT_KEY_BACKSPACE as i32;
        }
        KeyEvent::Left => {
            ev.a = abi_input::INPUT_KEY_LEFT as i32;
        }
        KeyEvent::Right => {
            ev.a = abi_input::INPUT_KEY_RIGHT as i32;
        }
        // The client's ring has no modifiers: with Ctrl the arrows are the
        // arrows.
        KeyEvent::Up | KeyEvent::CtrlUp => {
            ev.a = abi_input::INPUT_KEY_UP as i32;
        }
        KeyEvent::Down | KeyEvent::CtrlDown => {
            ev.a = abi_input::INPUT_KEY_DOWN as i32;
        }
        KeyEvent::CtrlU => {
            ev.a = abi_input::INPUT_KEY_CTRL_U as i32;
        }
        KeyEvent::CtrlA => {
            ev.a = abi_input::INPUT_KEY_CTRL_A as i32;
        }
        KeyEvent::CtrlE => {
            ev.a = abi_input::INPUT_KEY_CTRL_E as i32;
        }
        KeyEvent::CtrlK => {
            ev.a = abi_input::INPUT_KEY_CTRL_K as i32;
        }
        KeyEvent::CtrlW => {
            ev.a = abi_input::INPUT_KEY_CTRL_W as i32;
        }
        // A client has no redo of its own in the ring: Shift is its to ask.
        KeyEvent::CtrlZ | KeyEvent::CtrlShiftZ => {
            ev.a = abi_input::INPUT_KEY_CTRL_Z as i32;
        }
        KeyEvent::CtrlR => {
            ev.a = abi_input::INPUT_KEY_CTRL_R as i32;
        }
        KeyEvent::CtrlC => {
            ev.a = abi_input::INPUT_KEY_CTRL_C as i32;
        }
        KeyEvent::CtrlV => {
            ev.a = abi_input::INPUT_KEY_CTRL_V as i32;
        }
        KeyEvent::CtrlP => {
            // The palette's key is the shell's own. A focused client gets
            // what it got before the shell took the key: the letter.
            ev.flags |= abi_input::INPUT_KEY_FLAG_CHAR;
            ev.a = 'p' as u32 as i32;
        }
        KeyEvent::WordLeft => {
            ev.a = abi_input::INPUT_KEY_WORD_LEFT as i32;
        }
        KeyEvent::WordRight => {
            ev.a = abi_input::INPUT_KEY_WORD_RIGHT as i32;
        }
        KeyEvent::F1 => {
            ev.a = abi_input::INPUT_KEY_F1 as i32;
        }
        KeyEvent::F2 => {
            ev.a = abi_input::INPUT_KEY_F2 as i32;
        }
        KeyEvent::F3 => {
            ev.a = abi_input::INPUT_KEY_F3 as i32;
        }
        KeyEvent::F4 => {
            ev.a = abi_input::INPUT_KEY_F4 as i32;
        }
        KeyEvent::F5 => {
            ev.a = abi_input::INPUT_KEY_F5 as i32;
        }
        KeyEvent::F6 => {
            ev.a = abi_input::INPUT_KEY_F6 as i32;
        }
        KeyEvent::F7 => {
            ev.a = abi_input::INPUT_KEY_F7 as i32;
        }
        KeyEvent::F8 => {
            ev.a = abi_input::INPUT_KEY_F8 as i32;
        }
        KeyEvent::F9 => {
            ev.a = abi_input::INPUT_KEY_F9 as i32;
        }
        // Alt with a letter is the shell's; to a client it is no key it knows,
        // as before the shell took it.
        KeyEvent::Unknown
        | KeyEvent::AltB
        | KeyEvent::AltF
        | KeyEvent::AltD
        | KeyEvent::Chord { .. }
        | KeyEvent::FnKey(_)
        | KeyEvent::Insert => {
            ev.a = abi_input::INPUT_KEY_UNKNOWN as i32;
        }
        KeyEvent::Delete => {
            // The client's event for the key has always been its character.
            ev.flags |= abi_input::INPUT_KEY_FLAG_CHAR;
            ev.a = 0x7f;
        }
        // Keys the client's ring has no code for.
        KeyEvent::AltShiftTab
        | KeyEvent::Home
        | KeyEvent::End
        | KeyEvent::PageUp
        | KeyEvent::PageDown
        | KeyEvent::CtrlS
        | KeyEvent::CtrlD
        | KeyEvent::CtrlL
        | KeyEvent::CtrlF5
        | KeyEvent::CtrlF
        | KeyEvent::CtrlN
        | KeyEvent::CtrlO
        | KeyEvent::CtrlX
        | KeyEvent::CtrlY
        | KeyEvent::AltF4
        | KeyEvent::PrintScreen { .. }
        | KeyEvent::ImeToggle
        | KeyEvent::ImeOn
        | KeyEvent::ImeOff
        | KeyEvent::ImeConvert
        | KeyEvent::ImeNonConvert => return None,
    }
    Some(ev)
}

fn push_event(info: SurfaceInfo, ev: abi_input::InputEventV1) -> bool {
    let Some(input) = info.input else {
        return false;
    };
    let ring_uva = input.ring_uva;
    let expected_cap = input.capacity as usize;
    if ring_uva == 0 || expected_cap == 0 {
        return false;
    }
    if (ring_uva & 0xfff) != 0 {
        log_input_reset(info.win_id, "unaligned");
        return false;
    }
    let hdr = ring_uva as *mut abi_input::InputRingHdr;
    let buf = (ring_uva + core::mem::size_of::<abi_input::InputRingHdr>())
        as *mut abi_input::InputEventV1;
    unsafe {
        let max_cap = (4096usize.saturating_sub(core::mem::size_of::<abi_input::InputRingHdr>()))
            / core::mem::size_of::<abi_input::InputEventV1>();
        if expected_cap > max_cap {
            log_input_reset(info.win_id, "cap_max");
            return false;
        }
        if (*hdr).magic != abi_input::INPUT_RING_MAGIC
            || (*hdr).version != abi_input::INPUT_RING_VER_V1
        {
            reset_input_ring(hdr, expected_cap);
            log_input_reset(info.win_id, "hdr");
            return false;
        }
        if (*hdr).capacity as usize != expected_cap {
            reset_input_ring(hdr, expected_cap);
            log_input_reset(info.win_id, "cap");
            return false;
        }
        let prod = core::ptr::read_volatile(core::ptr::addr_of!((*hdr).prod));
        let cons = core::ptr::read_volatile(core::ptr::addr_of!((*hdr).cons));
        // Both counters wrap at the ABI's u32 boundary. Widening before the
        // subtraction mistakes pending events across wrap for corruption and
        // resets the ring, discarding the consumer's unconsumed input.
        let used = prod.wrapping_sub(cons) as usize;
        if used > expected_cap {
            reset_input_ring(hdr, expected_cap);
            log_input_reset(info.win_id, "corrupt");
            return false;
        }
        let idx = prod as usize % expected_cap;
        // For arbitrary capacities, u32 wrap may select a slot still owned by
        // the consumer even before the count reaches capacity. Keep that slot
        // intact; the producer can advance once the consumer releases it.
        let pending_slot = prod < cons
            && !expected_cap.is_power_of_two()
            && (0..used)
                .any(|offset| cons.wrapping_add(offset as u32) as usize % expected_cap == idx);
        if used == expected_cap || pending_slot {
            log_input_drop(info.win_id);
            return false;
        }
        core::ptr::write_volatile(buf.add(idx), ev);
        fence(AtomicOrdering::Release);
        core::ptr::write_volatile(core::ptr::addr_of_mut!((*hdr).prod), prod.wrapping_add(1));
        crate::trace::klog2::emit_input_event_routed(info.id, info.owner_pid, ev.kind, ev.flags);
        true
    }
}

fn log_input_drop(win_id: u16) {
    static DROP_COUNT: AtomicU32 = AtomicU32::new(0);
    let n = DROP_COUNT.fetch_add(1, AtomicOrdering::Relaxed);
    if n < 8 || n.is_power_of_two() {
        crate::serial_println!("[SURF2] input ring full win={} dropped={}", win_id, n + 1);
    }
}

fn log_input_reset(win_id: u16, reason: &str) {
    static RESET_COUNT: AtomicU32 = AtomicU32::new(0);
    let n = RESET_COUNT.fetch_add(1, AtomicOrdering::Relaxed);
    if n < 8 || n.is_power_of_two() {
        crate::serial_println!(
            "[SURF2] input ring reset win={} reason={} count={}",
            win_id,
            reason,
            n + 1
        );
    }
}

unsafe fn reset_input_ring(hdr: *mut abi_input::InputRingHdr, cap: usize) {
    unsafe {
        core::ptr::write_volatile(
            core::ptr::addr_of_mut!((*hdr).magic),
            abi_input::INPUT_RING_MAGIC,
        );
        core::ptr::write_volatile(
            core::ptr::addr_of_mut!((*hdr).version),
            abi_input::INPUT_RING_VER_V1,
        );
        core::ptr::write_volatile(core::ptr::addr_of_mut!((*hdr).flags), 0);
        core::ptr::write_volatile(core::ptr::addr_of_mut!((*hdr).capacity), cap as u32);
        core::ptr::write_volatile(core::ptr::addr_of_mut!((*hdr).prod), 0);
        core::ptr::write_volatile(core::ptr::addr_of_mut!((*hdr).cons), 0);
        fence(AtomicOrdering::Release);
    }
}
