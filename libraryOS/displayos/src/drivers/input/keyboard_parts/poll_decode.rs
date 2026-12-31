/// The key polled last came over the serial line: a program at its other end
/// typed it, and nobody at the keyboard.
static OF_LINE: AtomicBool = AtomicBool::new(false);

/// Whether the key polled last came over the serial line. Asked once for
/// each key, where it is recorded.
pub fn take_of_line() -> bool {
    OF_LINE.swap(false, Ordering::Relaxed)
}

/// A key out of the kernel's own queue of scancodes. A PS/2 keyboard fills
/// it on x86_64; elsewhere the keyboard is a virtio device, and only the
/// serial line does.
fn kernel_queue_event() -> Option<KeyEvent> {
    let event = process_keyboard_scancode(scancode_fallback()?)?;
    OF_LINE.store(cfg!(not(target_arch = "x86_64")), Ordering::Relaxed);
    Some(event)
}

pub fn poll_event() -> Option<KeyEvent> {
    OF_LINE.store(false, Ordering::Relaxed);
    // 入力飢餓防止: 未バインドなら即座に再バインドを試みる（x86_64 のみ）
    #[cfg(target_arch = "x86_64")]
    if !kbd_bound() && matches!(RING_STATE.load(), RingState::Unbound) {
        rebind_irq();
    }
    // virtio-input のイベントをポーリングし、scancode キューへ積む
    crate::drivers::virtio_input::pump();
    let hb = POLL_EVENT_HEARTBEAT.fetch_add(1, Ordering::Relaxed);
    if crate::SHELL_TRACE_ENABLED && (hb < 8 || hb.is_multiple_of(512)) {
        let read = kbd_ring_read();
        let write = kbd_ring_write();
        let len = kbd_ring_len();
        crate::serial_println!(
            "[FSDBG] keyevt heartbeat idx={} bound={} read=0x{:08x} write=0x{:08x} len={}",
            hb + 1,
            kbd_bound() as u8,
            read,
            write,
            len
        );
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        if !kbd_bound() {
            if let Some(evt) = kernel_queue_event() {
                return Some(evt);
            }
        }
    }
    // 回復キューは break code を挟むので、イベントが出るまで連続で消費する
    for _ in 0..32 {
        let sc_opt = {
            let mut pending = RECOVERED_SCANCODES.lock();
            pending.pop_front().map(|sc| (sc, pending.len()))
        };
        let Some((sc, remaining)) = sc_opt else {
            break;
        };
        let sample = RECOVERED_SC_POP_LOG.fetch_add(1, Ordering::Relaxed);
        if crate::SHELL_TRACE_ENABLED && should_log_sample(sample) {
            #[cfg(target_arch = "x86_64")]
            {
                crate::serial_println!(
                    "[FSDBG] recovered scancode content=<redacted> remain={} limit={}",
                    remaining,
                    RECOVER_SCANCODE_LIMIT
                );
            }
            #[cfg(not(target_arch = "x86_64"))]
            {
                crate::serial_println!(
                    "[FSDBG] vinput scancode pop content=<redacted> remain={} limit={}",
                    remaining,
                    RECOVER_SCANCODE_LIMIT
                );
            }
        }
        if let Some(evt) = process_keyboard_scancode(sc) {
            return Some(evt);
        }
    }
    if virtio_keyboard_present() && virtio_keyboard_recent() {
        return None;
    }
    let entry_idx = POLL_EVENT_ENTRY_LOG.fetch_add(1, Ordering::Relaxed);
    if crate::SHELL_TRACE_ENABLED && should_log_sample(entry_idx) {
        crate::serial_println!(
            "[FSDBG] run_shell keyevt entry idx={} bound={}",
            entry_idx + 1,
            kbd_bound() as u8
        );
    }
    if entry_idx < 4 {
        crate::serial_println!(
            "[SHELL] keyevt poll idx={} bound={}",
            entry_idx + 1,
            kbd_bound() as u8
        );
        #[cfg(target_arch = "x86_64")]
        {
            log_ring_snapshot("poll_entry");
        }
        #[cfg(not(target_arch = "x86_64"))]
        {
            if crate::SHELL_TRACE_ENABLED
                && !NONX86_RING_SNAPSHOT_LOGGED.swap(true, Ordering::Relaxed)
            {
                crate::serial_println!("[FSDBG] keyring snapshot skipped (non-x86)");
            }
        }
    }
    init_irq();
    #[cfg(target_arch = "x86_64")]
    if entry_idx >= 8 && (entry_idx & 63) == 0 {
        mouse::warn_irq12_if_absent("poll_event");
    }
    if !kbd_bound() {
        let sample = POLL_EVENT_NOT_BOUND_LOG_COUNT.fetch_add(1, Ordering::Relaxed);
        if crate::SHELL_TRACE_ENABLED && (sample < 16 || sample.is_power_of_two()) {
            crate::serial_println!(
                "[FSDBG] run_shell keyevt ring not bound idx={} init={} saved_cap={}",
                sample + 1,
                INIT.load(Ordering::Acquire) as u8,
                unsafe { SAVED_CAP.is_some() } as u8
            );
        }
        return fallback_poll_event();
    }

    // Drain a small burst of IRQ events, applying mouse events inline,
    // and return the first keyboard event if present.
    let mut drained_any = false;
    for _ in 0..KEY_POLL_BURST {
        let Some(ev) = pop_kbd_event() else {
            break;
        };
        drained_any = true;
        static RAW_EVENT_LOG_COUNT: AtomicUsize = AtomicUsize::new(0);
        let raw_event_sample = RAW_EVENT_LOG_COUNT.fetch_add(1, Ordering::Relaxed);
        if crate::SHELL_TRACE_ENABLED && should_log_sample(raw_event_sample) {
            let event_class = if ev.type_ == EVENT_TYPE_IRQ {
                if ev.data32 == IRQ_KEYBOARD {
                    "keyboard"
                } else {
                    "other-irq"
                }
            } else if ev.type_ == EVENT_TYPE_PGF {
                "page-fault"
            } else if ev.type_ == EVENT_TYPE_RECLAIM {
                "reclaim"
            } else {
                "other"
            };
            crate::serial_println!(
                "[FSDBG] run_shell keyevt raw sample={} class={} content=<redacted>",
                raw_event_sample + 1,
                event_class
            );
        }
        if ev.type_ == EVENT_TYPE_PGF {
            crate::serial_println!(
                "[PF][debug] event type=PF data32=0x{:x} data64=0x{:x}",
                ev.data32,
                ev.data64
            );
        }
        if ev.type_ == EVENT_TYPE_RECLAIM {
            crate::serial_println!(
                "[RECLAIM][event] session={} target={}",
                ev.data32,
                ev.data64
            );
            crate::pager::drive_reclaim();
            continue;
        }
        if ev.type_ == EVENT_TYPE_PGF {
            let cfg = crate::pager::PgfConfig::default();
            if let Some(result) = crate::pager::handle_event_with(&ev, cfg, |addr, code| {
                pfault::handle_user_fault(addr, code)
            }) {
                let addr = result.info.fault_addr;
                let code = result.info.error_code;
                let pid_hint = result.info.pid_hint().unwrap_or(0);
                match result.action {
                    crate::pager::PageFaultAction::SkippedPid => {
                        if let Some(t) = result.info.telemetry {
                            crate::serial_println!(
                                "[PF][ring] addr=0x{:x} code=0x{:x} pid_hint={} faults={} last=0x{:x}/0x{:x} status=skip",
                                addr,
                                code,
                                pid_hint,
                                t.user_faults,
                                t.last_addr,
                                t.last_code
                            );
                        } else {
                            crate::serial_println!(
                                "[PF][ring] addr=0x{:x} code=0x{:x} telemetry=unavailable status=skip",
                                addr,
                                code
                            );
                        }
                    }
                    crate::pager::PageFaultAction::SwappedIn => {
                        crate::serial_println!(
                            "[PF][ring][swap] addr=0x{:x} code=0x{:x} status=recovered",
                            addr,
                            code
                        );
                        crate::drivers::framebuffer::hud_inc_pf();
                        crate::drivers::framebuffer::hud_render();
                    }
                    crate::pager::PageFaultAction::DemandZero => {
                        if let Some(t) = result.info.telemetry {
                            crate::serial_println!(
                                "[PF][ring] addr=0x{:x} code=0x{:x} pid_hint={} faults={} last=0x{:x}/0x{:x} status=auto",
                                addr,
                                code,
                                pid_hint,
                                t.user_faults,
                                t.last_addr,
                                t.last_code
                            );
                        } else {
                            crate::serial_println!(
                                "[PF][ring] addr=0x{:x} code=0x{:x} telemetry=unavailable status=auto",
                                addr,
                                code
                            );
                        }
                        crate::drivers::framebuffer::hud_inc_pf();
                        crate::drivers::framebuffer::hud_render();
                    }
                    crate::pager::PageFaultAction::Unhandled => {
                        if let Some(t) = result.info.telemetry {
                            crate::serial_println!(
                                "[PF][ring] addr=0x{:x} code=0x{:x} pid_hint={} faults={} last=0x{:x}/0x{:x} status=unhandled",
                                addr,
                                code,
                                pid_hint,
                                t.user_faults,
                                t.last_addr,
                                t.last_code
                            );
                        } else {
                            crate::serial_println!(
                                "[PF][ring] addr=0x{:x} code=0x{:x} telemetry=unavailable status=unhandled",
                                addr,
                                code
                            );
                        }
                    }
                }
                continue;
            }
        }
        if ev.type_ != EVENT_TYPE_IRQ {
            continue;
        }
        if ev.data32 == IRQ_KEYBOARD {
            let sc = ev.data64 as u8;
            match process_keyboard_scancode(sc) {
                Some(evt) => {
                    let backlog_after = ring_backlog_len();
                    log_high_backlog("keyevt_deliver", backlog_after);
                    if crate::SHELL_TRACE_ENABLED {
                        crate::serial_println!(
                            "[FSDBG] run_shell keyevt deliver class={} content=<redacted> backlog_after={}",
                            key_event_log_class(Some(evt)),
                            backlog_after
                        );
                    }
                    return Some(evt);
                }
                None => {
                    let backlog_after = ring_backlog_len();
                    log_high_backlog("keyevt_decode_none", backlog_after);
                    let miss_sample = KEY_EVT_DECODE_MISS_LOG.fetch_add(1, Ordering::Relaxed);
                    if crate::SHELL_TRACE_ENABLED && should_log_sample(miss_sample) {
                        crate::serial_println!(
                            "[FSDBG] run_shell keyevt decode_none sample={} content=<redacted>",
                            miss_sample + 1
                        );
                    }
                }
            }
        } else {
            // Handle mouse: ここでは描かずに合算のみ（1フレーム1回の描画でチラつきを抑制）
            mouse::apply_event_data64(ev.data64);
        }
    }
    if !drained_any {
        let empty_idx = POLL_EVENT_EMPTY_LOG.fetch_add(1, Ordering::Relaxed);
        let read = kbd_ring_read();
        let write = kbd_ring_write();
        if crate::SHELL_TRACE_ENABLED && should_log_sample(empty_idx) {
            let pending = write.wrapping_sub(read);
            crate::serial_println!(
                "[FSDBG] run_shell keyevt empty sample={} bound={} pending={} read=0x{:08x} write=0x{:08x}",
                empty_idx + 1,
                kbd_bound() as u8,
                pending,
                read,
                write
            );
        }
        {
            let (pending, r_snap, w_snap, bound) = ring_backlog_state();
            if bound && pending > 0 {
                let n = POLL_EVENT_DRAINED_ONLY_LOG.fetch_add(1, Ordering::Relaxed);
                if crate::SHELL_TRACE_ENABLED && should_log_sample(n) {
                    crate::serial_println!(
                        "[FSDBG] keyevt pending but empty pending={} read=0x{:08x} write=0x{:08x}",
                        pending,
                        r_snap,
                        w_snap
                    );
                }
            }
        }
        log_ring_backlog("poll_event-empty", read, write);
        // IRQ 経路が沈黙している場合の保険: 低頻度で sys_get_scancode を試す
        let sample = FALLBACK_BOUND_POLL_COUNT.fetch_add(1, Ordering::Relaxed);
        let should_fallback = if cfg!(target_arch = "x86_64") {
            (sample & 0x7) == 0
        } else {
            !kbd_bound()
        };
        if should_fallback {
            if let Some(evt) = kernel_queue_event() {
                return Some(evt);
            }
        }
    }
    None
}

/// Shift as it is now; a selection that grows with the arrow keys reads it.
pub fn shift_is_held() -> bool {
    KEYBOARD.lock().shift_held()
}

/// Ctrl as it is now; a press or a drag of the pointer reads it.
pub fn ctrl_is_held() -> bool {
    KEYBOARD.lock().ctrl_held()
}

/// Which press of Alt it is or was last, and whether it is down now: the
/// sheet of the windows goes with the press it came with.
pub fn alt_press() -> (u32, bool) {
    let keyboard = KEYBOARD.lock();
    (keyboard.alt_presses(), keyboard.alt_held())
}

pub fn request_keytrace(label: &str, count: u32) {
    if option_env!("KAGIROI_GPU_PERF_MODE").is_some() {
        return;
    }
    KEYTRACE_REMAINING.store(count, Ordering::SeqCst);
    crate::serial_println!("[KBTRACE] armed label={} count={}", label, count);
}

fn scancode_fallback() -> Option<u8> {
    let sc = crate::syscall::sys_get_scancode();
    let sample = FALLBACK_SC_LOG.fetch_add(1, Ordering::Relaxed);
    if sc != 0 || sample < 16 {
        crate::serial_println!(
            "[IRQ] sys_get_scancode fallback sample={} available={} content=<redacted>",
            sample + 1,
            (sc != 0) as u8
        );
    }
    if sc == 0 { None } else { Some(sc) }
}

fn process_keyboard_char(scancode: u8) -> Option<char> {
    if let Some(event) = process_keyboard_scancode(scancode) {
        match event {
            KeyEvent::Char(ch) => Some(ch),
            KeyEvent::Enter => Some('\n'),
            KeyEvent::Tab => Some('\t'),
            KeyEvent::Backspace => Some('\x08'),
            _ => None,
        }
    } else {
        None
    }
}

fn fallback_char() -> Option<char> {
    let sc = scancode_fallback()?;
    process_keyboard_char(sc)
}

fn fallback_poll_event() -> Option<KeyEvent> {
    if matches!(RING_STATE.load(), RingState::Unbound) {
        rebind_irq();
    }
    kernel_queue_event()
}

fn process_keyboard_scancode(sc: u8) -> Option<KeyEvent> {
    let event = decode_keyboard_scancode(sc);
    // The bounded, redacted trace covers IRQ, recovered and serial polling
    // callers equally. Record each decoded scancode exactly once.
    log_keytrace(sc, event);
    event
}

/// The layout the desktop reads its keys with.
pub(crate) fn key_layout() -> KeyLayout {
    match crate::ui::shell::shell_keyboard() {
        crate::ui::shell::ShellKeyboardV1::Us => KeyLayout::Us,
        crate::ui::shell::ShellKeyboardV1::Jis => KeyLayout::Jis,
    }
}

fn decode_keyboard_scancode(sc: u8) -> Option<KeyEvent> {
    if crate::SHELL_TRACE_ENABLED {
        crate::serial_println!("[FSDBG] kbd scancode content=<redacted>");
    }

    let event = KEYBOARD.lock().decode(sc, key_layout())?;
    if matches!(
        event,
        KeyEvent::Char(_) | KeyEvent::Enter | KeyEvent::Backspace
    ) {
        crate::ui::terminal::on_key_event(&event);
    }
    if crate::SHELL_TRACE_ENABLED {
        crate::serial_println!(
            "[FSDBG] kbd event class={} content=<redacted>",
            key_event_log_class(Some(event))
        );
    }
    Some(event)
}
