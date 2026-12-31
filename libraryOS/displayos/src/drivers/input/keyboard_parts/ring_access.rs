// --- Shared IRQ ring accessors (for keyboard and mouse) ---
/// Ensure the shared IRQ event ring is initialized and bound.
pub fn ensure_irq_ring_bound() {
    // Binding 中は二重起動を避ける
    if matches!(RING_STATE.load(), RingState::Binding) {
        return;
    }
    init_irq();

    // BOUND=true でもカーネル側のバインディングが失われることがあるため、
    // 初回と一定間隔で強制 rebind を行う。失敗時は BOUND を落として次回 init_irq で再試行させる。
    if kbd_bound() {
        #[cfg(target_arch = "x86_64")]
        {
            if !irq_ring2_active_kbd() {
                static REBIND_CHECK_COUNT: AtomicUsize = AtomicUsize::new(0);
                let count = REBIND_CHECK_COUNT.fetch_add(1, Ordering::Relaxed);
                if count == 0 || count % 100 == 0 {
                    unsafe {
                        if let Some(ref _cap) = SAVED_CAP {
                            let ring_uva = kbd_ring() as *const _ as usize;
                            let rebind_ret = crate::syscall::sys_exo_force_rebind_ring(ring_uva);
                            if rebind_ret == 0 {
                                if count == 0 || count % 1000 == 0 {
                                    crate::serial_println!(
                                        "[FSDBG] keyboard force_rebind success ring_uva=0x{:016x} count={}",
                                        ring_uva,
                                        count
                                    );
                                }
                            } else {
                                crate::serial_println!(
                                    "[FSDBG] keyboard force_rebind failed ring_uva=0x{:016x} ret=0x{:x} count={}",
                                    ring_uva,
                                    rebind_ret,
                                    count
                                );
                                set_kbd_state(RingState::Unbound);
                            }
                        }
                    }
                }
            }
        }
    } else {
        rebind_irq();
    }
}

/// マウス専用リングから1件取得（IRQ12のみ格納される想定）
pub fn ring_pop_mouse_irq() -> Option<ExoEvent> {
    if !mouse_bound() {
        return None;
    }
    pop_mouse_event()
}

#[derive(Clone, Copy, Debug)]
pub struct KeyboardRingSnapshot {
    pub pending: usize,
    pub read: u32,
    pub write: u32,
    pub bound: bool,
}

fn ring_backlog_state() -> (usize, u32, u32, bool) {
    let bound = kbd_bound();
    if !bound {
        return (0, 0, 0, false);
    }
    let read = kbd_ring_read();
    let write = kbd_ring_write();
    let cap = kbd_ring_len() as usize;
    let diff = write.wrapping_sub(read) as usize;
    (diff.min(cap), read, write, true)
}

fn key_event_log_class(event: Option<KeyEvent>) -> &'static str {
    match event {
        Some(KeyEvent::Char(_)) => "char",
        Some(KeyEvent::Tab) => "tab",
        Some(KeyEvent::AltTab | KeyEvent::AltShiftTab) => "alt-tab",
        Some(KeyEvent::AltDigit(_)) => "alt-digit",
        Some(KeyEvent::Enter) => "enter",
        Some(KeyEvent::Esc) => "escape",
        Some(KeyEvent::Backspace) => "backspace",
        Some(
            KeyEvent::Left
            | KeyEvent::Right
            | KeyEvent::Up
            | KeyEvent::Down
            | KeyEvent::CtrlUp
            | KeyEvent::CtrlDown
            | KeyEvent::Home
            | KeyEvent::End
            | KeyEvent::PageUp
            | KeyEvent::PageDown,
        ) => "navigation",
        Some(KeyEvent::Delete) => "delete",
        Some(
            KeyEvent::CtrlU
            | KeyEvent::CtrlA
            | KeyEvent::CtrlE
            | KeyEvent::CtrlK
            | KeyEvent::CtrlW
            | KeyEvent::CtrlZ
            | KeyEvent::CtrlShiftZ
            | KeyEvent::CtrlR
            | KeyEvent::CtrlC
            | KeyEvent::CtrlV
            | KeyEvent::CtrlP
            | KeyEvent::CtrlS
            | KeyEvent::CtrlD
            | KeyEvent::CtrlL
            | KeyEvent::CtrlF5
            | KeyEvent::CtrlF
            | KeyEvent::CtrlN
            | KeyEvent::CtrlO
            | KeyEvent::CtrlX
            | KeyEvent::CtrlY,
        ) => "control",
        Some(KeyEvent::AltF4 | KeyEvent::PrintScreen { .. }) => "alt-function",
        Some(
            KeyEvent::ImeToggle
            | KeyEvent::ImeOn
            | KeyEvent::ImeOff
            | KeyEvent::ImeConvert
            | KeyEvent::ImeNonConvert,
        ) => "ime",
        Some(KeyEvent::WordLeft | KeyEvent::WordRight) => "word-navigation",
        Some(KeyEvent::AltB | KeyEvent::AltF | KeyEvent::AltD) => "alt-word",
        Some(
            KeyEvent::F1
            | KeyEvent::F2
            | KeyEvent::F3
            | KeyEvent::F4
            | KeyEvent::F5
            | KeyEvent::F6
            | KeyEvent::F7
            | KeyEvent::F8
            | KeyEvent::F9,
        ) => "function",
        Some(KeyEvent::Unknown) => "unknown",
        // The character of a chord is not logged.
        Some(KeyEvent::Chord { .. }) => "program-chord",
        Some(KeyEvent::FnKey(_) | KeyEvent::Insert) => "program-key",
        None => "decode-none",
    }
}

fn log_keytrace(_scancode: u8, event: Option<KeyEvent>) {
    let mut current = KEYTRACE_REMAINING.load(Ordering::Relaxed);
    while current != 0 {
        match KEYTRACE_REMAINING.compare_exchange(
            current,
            current - 1,
            Ordering::SeqCst,
            Ordering::Relaxed,
        ) {
            Ok(_) => {
                let (pending, read, write, bound) = ring_backlog_state();
                crate::serial_println!(
                    "[KBTRACE] event={} content=<redacted> remaining={} bound={} pending={} read=0x{:08x} write=0x{:08x}",
                    key_event_log_class(event),
                    current - 1,
                    bound as u8,
                    pending,
                    read,
                    write
                );
                break;
            }
            Err(next) => current = next,
        }
    }
}

fn stash_recovered_scancode(sc: u8) {
    let mut queue = RECOVERED_SCANCODES.lock();
    if queue.len() >= RECOVER_SCANCODE_LIMIT {
        queue.pop_front();
        let drop_sample = RECOVERED_SC_DROP_LOG.fetch_add(1, Ordering::Relaxed);
        if should_log_sample(drop_sample) {
            crate::serial_println!(
                "[FSDBG] keyboard recovered queue drop sample={} limit={}",
                drop_sample + 1,
                RECOVER_SCANCODE_LIMIT
            );
        }
    }
    queue.push_back(sc);
}

fn push_scancode_byte(sc: u8) {
    stash_recovered_scancode(sc);
    let sample = RECOVERED_SC_PUSH_LOG.fetch_add(1, Ordering::Relaxed);
    if crate::SHELL_TRACE_ENABLED && (sample < 16 || sample.is_power_of_two()) {
        let queued = RECOVERED_SCANCODES.lock().len();
        crate::serial_println!(
            "[FSDBG] vinput scancode push content=<redacted> queued={}",
            queued
        );
    }
}

/// virtio-input 経由のスキャンコード列を注入（E0/E1 prefix 含む）。
pub fn inject_virtio_scancode_bytes(bytes: &[u8]) {
    for &b in bytes {
        push_scancode_byte(b);
    }
}

/// virtio-input 経由のスキャンコード注入。break code 付与は呼び出し側で指定。
pub fn inject_virtio_scancode(sc: u8, pressed: bool) {
    let code = if pressed { sc } else { sc | 0x80 };
    push_scancode_byte(code);
}

fn drain_scancodes_for_rebind(label: &str) {
    let mut drained = 0usize;
    loop {
        match pop_kbd_event() {
            Some(ev) if ev.type_ == EVENT_TYPE_IRQ && ev.data32 == IRQ_KEYBOARD => {
                stash_recovered_scancode(ev.data64 as u8);
                drained += 1;
            }
            Some(ev) if ev.type_ == EVENT_TYPE_IRQ => {
                mouse::apply_event_data64(ev.data64);
            }
            Some(_) => {}
            None => break,
        }
    }
    if drained > 0 {
        let queued = RECOVERED_SCANCODES.lock().len();
        crate::serial_println!(
            "[FSDBG] keyboard rebind drained {} scancodes label={} recovered_queue={}",
            drained,
            label,
            queued
        );
    }
}

/// 現在リングに溜まっているイベント件数（キャパ上限までに丸める）
pub fn ring_backlog_len() -> usize {
    ring_backlog_state().0
}

pub fn ring_backlog_snapshot() -> KeyboardRingSnapshot {
    let (pending, read, write, bound) = ring_backlog_state();
    KeyboardRingSnapshot {
        pending,
        read,
        write,
        bound,
    }
}

/// backlog と read/write をラベル付きでロギングする
pub fn ring_backlog_len_labeled(label: &str) -> usize {
    let (pending, read, write, bound) = ring_backlog_state();
    let sample = RING_BACKLOG_LOG_COUNT.fetch_add(1, Ordering::Relaxed);
    if should_log_sample(sample) {
        crate::serial_println!(
            "[FSDBG] keyring backlog label={} pending={} bound={} read=0x{:08x} write=0x{:08x}",
            label,
            pending,
            bound as u8,
            read,
            write
        );
    }
    pending
}
