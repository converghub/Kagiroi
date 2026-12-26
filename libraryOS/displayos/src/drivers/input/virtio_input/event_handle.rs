// The qualification owner gates only regular UI emission. All input metadata,
// query/counter/state/MSC consumption and device validation remain unconditional.
fn handle_input_event(rt: &mut InputRuntime, ev: VirtioInputEvent, emit_ui: bool) {
    // packed構造体なのでフィールドを先にコピーしてから扱う
    let type_ = ev.type_;
    let code = ev.code;
    let value = ev.value;
    INPUT_EVENT_TOTAL.fetch_add(1, Ordering::Relaxed);
    INPUT_LAST_EVENT_MS.store(crate::orchestrator::monotonic_ms(), Ordering::Relaxed);
    INPUT_LAST_EVENT_TYPE.store(type_ as u32, Ordering::Relaxed);
    INPUT_LAST_DEV_IDX.store(rt.dev_idx as u32, Ordering::Relaxed);
    let sample = EV_LOG_CNT.fetch_add(1, Ordering::Relaxed);
    if sample < 32 || sample.is_power_of_two() {
        crate::serial_println!(
            "[VINPUT][RAW] type=0x{:x} code=0x{:x} val=0x{:x}",
            type_,
            code,
            value
        );
    }
    if !rt.pointer_primary {
        let primary = PRIMARY_POINTER_DEV_IDX.load(Ordering::Relaxed);
        if primary == rt.dev_idx as u32 {
            rt.pointer_primary = true;
        }
    }
    if !rt.keyboard_primary {
        let primary = PRIMARY_KEYBOARD_DEV_IDX.load(Ordering::Relaxed);
        if primary == rt.dev_idx as u32 {
            rt.keyboard_primary = true;
        }
    }
    if rt.probe.score == 0 && !rt.cfg_reprobe_attempted && !rt.cfg_probe_disabled {
        rt.cfg_reprobe_attempted = true;
        if let Some(cfg_ptr) = rt.cfg_ptr {
            let reprobe = probe_device_cfg(Some(cfg_ptr));
            if reprobe.score != 0 {
                rt.probe = reprobe;
                rt.has_key |= reprobe.key_any;
                rt.has_rel |= reprobe.rel_any;
                rt.has_abs |= reprobe.abs_any;
                rt.abs = read_abs_state(Some(cfg_ptr), rt.dev_idx);
                if let Some(name) = read_device_name(Some(cfg_ptr)) {
                    crate::serial_println!("[VINPUT] dev{} name={}", rt.dev_idx, name);
                }
                log_ev_bits_summary(Some(cfg_ptr), rt.dev_idx);
                crate::serial_println!(
                    "[VINPUT] dev{} cfg_probe recovered key={} rel={} abs={} name={}",
                    rt.dev_idx,
                    reprobe.key_any as u8,
                    reprobe.rel_any as u8,
                    reprobe.abs_any as u8,
                    reprobe.name_present as u8
                );
            } else {
                if !rt.mmio_regs.is_null() {
                    log_mmio_regs_snapshot(rt.mmio_regs, rt.dev_idx, "reprobe0");
                }
                log_cfg_probe_details(Some(cfg_ptr), rt.dev_idx, "reprobe0");
            }
        }
    }
    match type_ {
        EV_SYN => {
            if rt.pointer_primary
                && rt.pointer_mode == Some(PointerMode::Abs)
                && rt.abs.dirty
                && rt.abs.have_x
                && rt.abs.have_y
            {
                if emit_ui {
                    mouse::apply_virtio_abs(
                        rt.abs.x,
                        rt.abs.y,
                        rt.abs.min_x,
                        rt.abs.max_x,
                        rt.abs.min_y,
                        rt.abs.max_y,
                    );
                }
            }
            rt.abs.dirty = false;
            if emit_ui {
                mouse::commit_report();
            }
            if rt.last_msc_scan.is_some() {
                rt.last_msc_scan = None;
            }
        }
        EV_MSC => {
            if code == MSC_SCAN && value >= 0 {
                rt.last_msc_scan = Some(value as u32);
                let sample = MSC_LOG_CNT.fetch_add(1, Ordering::Relaxed);
                if sample < 8 || sample.is_power_of_two() {
                    crate::serial_println!(
                        "[VINPUT] msc scan dev={} code=0x{:x} val=0x{:x}",
                        rt.dev_idx,
                        code,
                        value
                    );
                }
            }
        }
        EV_KEY => {
            let now_ms = crate::orchestrator::monotonic_ms();
            // map Linux keycode to set1 scancode (main block is 1:1 for 1..=0x58 range)
            if let Some(btn_code) = map_pointer_button(code) {
                INPUT_LAST_POINTER_MS.store(now_ms, Ordering::Relaxed);
                if !rt.has_abs && !rt.has_rel {
                    rt.has_rel = true;
                    if PRIMARY_POINTER_MODE.load(Ordering::Relaxed) == 0 {
                        rt.pointer_primary = true;
                        rt.pointer_mode = Some(PointerMode::Rel);
                        PRIMARY_POINTER_DEV_IDX.store(rt.dev_idx as u32, Ordering::Release);
                        PRIMARY_POINTER_MODE.store(2, Ordering::Release);
                        PRIMARY_POINTER_LAST_ABS_MS.store(0, Ordering::Release);
                    }
                }
                if rt.has_abs || rt.has_rel {
                    let pressed = value != 0;
                    if BTN_LOG_CNT.fetch_add(1, Ordering::Relaxed) < 4 {
                        crate::serial_println!(
                            "[VINPUT] btn code=0x{:x} pressed={} val={}",
                            code,
                            pressed,
                            value
                        );
                    }
                    if emit_ui {
                        mouse::apply_virtio_button(btn_code, pressed);
                    }
                }
                return;
            }
            if !rt.keyboard_primary {
                if !rt.has_key {
                    rt.has_key = true;
                }
                let primary = PRIMARY_KEYBOARD_DEV_IDX.load(Ordering::Relaxed);
                if primary == u32::MAX {
                    PRIMARY_KEYBOARD_DEV_IDX.store(rt.dev_idx as u32, Ordering::Release);
                    rt.keyboard_primary = true;
                    PRIMARY_KEYBOARD_LAST_MS.store(now_ms, Ordering::Release);
                    crate::drivers::keyboard::set_virtio_keyboard_present(true);
                } else if primary != rt.dev_idx as u32 {
                    let last = PRIMARY_KEYBOARD_LAST_MS.load(Ordering::Relaxed);
                    if last != 0 && now_ms.saturating_sub(last) > KEY_PRIMARY_STEAL_MS {
                        PRIMARY_KEYBOARD_DEV_IDX.store(rt.dev_idx as u32, Ordering::Release);
                        rt.keyboard_primary = true;
                        PRIMARY_KEYBOARD_LAST_MS.store(now_ms, Ordering::Release);
                        crate::drivers::keyboard::set_virtio_keyboard_present(true);
                    } else {
                        return;
                    }
                }
            }
            INPUT_LAST_KEY_MS.store(now_ms, Ordering::Relaxed);
            PRIMARY_KEYBOARD_LAST_MS.store(now_ms, Ordering::Relaxed);
            let pressed = value != 0;
            if emit_ui {
                crate::ui::client_seat::key(code, pressed, now_ms);
            }
            if let Some(scan) = rt.last_msc_scan.take() {
                if let Some(seq) = msc_scan_to_scancode_seq(scan) {
                    if emit_ui {
                        inject_scancode_seq(seq, pressed);
                    }
                    return;
                }
                let sample = MSC_LOG_CNT.fetch_add(1, Ordering::Relaxed);
                if sample < 8 || sample.is_power_of_two() {
                    crate::serial_println!(
                        "[VINPUT] msc scan unsupported dev={} val=0x{:x}",
                        rt.dev_idx,
                        scan
                    );
                }
            }
            if let Some(seq) = keycode_to_scancode_seq(code) {
                if emit_ui {
                    inject_scancode_seq(seq, pressed);
                }
            } else {
                crate::serial_println!("[VINPUT] unsupported key code=0x{:x} val={}", code, value);
            }
        }
        EV_REL => {
            INPUT_LAST_POINTER_MS.store(crate::orchestrator::monotonic_ms(), Ordering::Relaxed);
            if !rt.has_rel {
                rt.has_rel = true;
                if PRIMARY_POINTER_MODE.load(Ordering::Relaxed) == 0 {
                    rt.pointer_primary = true;
                    rt.pointer_mode = Some(PointerMode::Rel);
                    PRIMARY_POINTER_DEV_IDX.store(rt.dev_idx as u32, Ordering::Release);
                    PRIMARY_POINTER_MODE.store(2, Ordering::Release);
                    PRIMARY_POINTER_LAST_ABS_MS.store(0, Ordering::Release);
                }
            }
            match code {
                REL_X => {
                    if allow_rel_input(rt) {
                        if emit_ui {
                            mouse::apply_virtio_rel(value, 0, 0);
                        }
                        if REL_LOG_CNT.fetch_add(1, Ordering::Relaxed) < 4 {
                            crate::serial_println!("[VINPUT] rel dx={} dy=0 wheel=0", value);
                        }
                    }
                }
                REL_Y => {
                    if allow_rel_input(rt) {
                        if emit_ui {
                            mouse::apply_virtio_rel(0, value, 0);
                        }
                        if REL_LOG_CNT.fetch_add(1, Ordering::Relaxed) < 4 {
                            crate::serial_println!("[VINPUT] rel dx=0 dy={} wheel=0", value);
                        }
                    }
                }
                REL_WHEEL => {
                    if rt.pointer_primary || allow_rel_input(rt) {
                        if emit_ui {
                            mouse::apply_virtio_rel(0, 0, value);
                        }
                        if REL_LOG_CNT.fetch_add(1, Ordering::Relaxed) < 4 {
                            crate::serial_println!("[VINPUT] wheel={} ", value);
                        }
                    }
                }
                _ => {}
            }
        }
        EV_ABS => match code {
            ABS_X => {
                INPUT_LAST_POINTER_MS.store(crate::orchestrator::monotonic_ms(), Ordering::Relaxed);
                if !rt.has_abs {
                    rt.has_abs = true;
                    if PRIMARY_POINTER_MODE.load(Ordering::Relaxed) == 0 {
                        rt.pointer_primary = true;
                        rt.pointer_mode = Some(PointerMode::Abs);
                        PRIMARY_POINTER_DEV_IDX.store(rt.dev_idx as u32, Ordering::Release);
                        PRIMARY_POINTER_MODE.store(1, Ordering::Release);
                        PRIMARY_POINTER_LAST_ABS_MS.store(0, Ordering::Release);
                    }
                }
                if !(rt.pointer_primary && rt.pointer_mode == Some(PointerMode::Abs)) {
                    return;
                }
                PRIMARY_POINTER_LAST_ABS_MS
                    .store(crate::orchestrator::monotonic_ms(), Ordering::Relaxed);
                rt.abs.x = value;
                rt.abs.have_x = true;
                if rt.abs.max_x <= rt.abs.min_x {
                    rt.abs.min_x = 0;
                    let fb_hint = crate::drivers::framebuffer::fb_size()
                        .map(|(w, _)| (w as i32).saturating_sub(1))
                        .filter(|v| *v > 0);
                    let val = value.max(0);
                    rt.abs.max_x = if let Some(fb_max) = fb_hint {
                        if val <= fb_max {
                            fb_max
                        } else if val > 0x7fff {
                            0xffff
                        } else {
                            0x7fff
                        }
                    } else if val > 0x7fff {
                        0xffff
                    } else {
                        0x7fff
                    };
                    if !ABS_FALLBACK_LOGGED.swap(true, Ordering::Relaxed) {
                        crate::serial_println!(
                            "[VINPUT] abs_range fallback x=[{},{}]",
                            rt.abs.min_x,
                            rt.abs.max_x
                        );
                    }
                } else if value > rt.abs.max_x && rt.abs.max_x <= 0x7fff {
                    let new_max = if value > 0x7fff { 0xffff } else { 0x7fff };
                    if new_max > rt.abs.max_x {
                        rt.abs.max_x = new_max;
                        if !ABS_FALLBACK_LOGGED.swap(true, Ordering::Relaxed) {
                            crate::serial_println!(
                                "[VINPUT] abs_range expand x=[{},{}]",
                                rt.abs.min_x,
                                rt.abs.max_x
                            );
                        }
                    }
                }
                rt.abs.dirty = true;
            }
            ABS_Y => {
                INPUT_LAST_POINTER_MS.store(crate::orchestrator::monotonic_ms(), Ordering::Relaxed);
                if !rt.has_abs {
                    rt.has_abs = true;
                    if PRIMARY_POINTER_MODE.load(Ordering::Relaxed) == 0 {
                        rt.pointer_primary = true;
                        rt.pointer_mode = Some(PointerMode::Abs);
                        PRIMARY_POINTER_DEV_IDX.store(rt.dev_idx as u32, Ordering::Release);
                        PRIMARY_POINTER_MODE.store(1, Ordering::Release);
                        PRIMARY_POINTER_LAST_ABS_MS.store(0, Ordering::Release);
                    }
                }
                if !(rt.pointer_primary && rt.pointer_mode == Some(PointerMode::Abs)) {
                    return;
                }
                PRIMARY_POINTER_LAST_ABS_MS
                    .store(crate::orchestrator::monotonic_ms(), Ordering::Relaxed);
                rt.abs.y = value;
                rt.abs.have_y = true;
                if rt.abs.max_y <= rt.abs.min_y {
                    rt.abs.min_y = 0;
                    let fb_hint = crate::drivers::framebuffer::fb_size()
                        .map(|(_, h)| (h as i32).saturating_sub(1))
                        .filter(|v| *v > 0);
                    let val = value.max(0);
                    rt.abs.max_y = if let Some(fb_max) = fb_hint {
                        if val <= fb_max {
                            fb_max
                        } else if val > 0x7fff {
                            0xffff
                        } else {
                            0x7fff
                        }
                    } else if val > 0x7fff {
                        0xffff
                    } else {
                        0x7fff
                    };
                    if !ABS_FALLBACK_LOGGED.swap(true, Ordering::Relaxed) {
                        crate::serial_println!(
                            "[VINPUT] abs_range fallback y=[{},{}]",
                            rt.abs.min_y,
                            rt.abs.max_y
                        );
                    }
                } else if value > rt.abs.max_y && rt.abs.max_y <= 0x7fff {
                    let new_max = if value > 0x7fff { 0xffff } else { 0x7fff };
                    if new_max > rt.abs.max_y {
                        rt.abs.max_y = new_max;
                        if !ABS_FALLBACK_LOGGED.swap(true, Ordering::Relaxed) {
                            crate::serial_println!(
                                "[VINPUT] abs_range expand y=[{},{}]",
                                rt.abs.min_y,
                                rt.abs.max_y
                            );
                        }
                    }
                }
                rt.abs.dirty = true;
            }
            _ => {}
        },
        _ => {}
    }
}
