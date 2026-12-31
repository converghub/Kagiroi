/// A share in permille as a percentage with one decimal; `-` when unknown.
fn permille_text(share: Option<u32>) -> String {
    share.map_or_else(
        || String::from("-"),
        |share| format!("{}.{}%", share / 10, share % 10),
    )
}

/// One line of `ps`. The heading goes through it too, so the numbers stay
/// under their names however many digits they have.
fn ps_line(cells: [&str; 7]) -> String {
    let [pid, name, state, core, cpu, ticks, last_tick] = cells;
    format!("{pid:>6}  {name:<16}  {state:<7}  {core:<4}  {cpu:>6}  {ticks:>10}  {last_tick:>10}\n")
}

fn dispatch_proc_surface_commands(c0: &[char], token_buf: &[&[char]], token_count: usize) -> bool {
    if token_eq(c0, "procstats") {
        if token_count >= 2 {
            if token_eq(token_buf[1], "on") {
                PROC_STATS_AUTO_LOG.store(true, AtomicOrdering::Relaxed);
                framebuffer::write_str("プロセスの数字をシリアルに出し続けます。\n");
                return true;
            }
            if token_eq(token_buf[1], "off") {
                PROC_STATS_AUTO_LOG.store(false, AtomicOrdering::Relaxed);
                framebuffer::write_str("プロセスの数字を出し続けるのをやめました。\n");
                return true;
            }
        }
        log_proc_stats_snapshot();
        if token_count >= 2 {
            misused("procstats", "[on|off]");
        } else {
            framebuffer::write_str("プロセスの数字をシリアルに出しました。\n");
        }
        return true;
    }

    if token_eq(c0, "ps") {
        let mut raw: [libos_common::proc::ProcStatEntryV1; 64] =
            [libos_common::proc::ProcStatEntryV1::default(); 64];
        match ioos::sched::proc_stats(&mut raw) {
            Some((meta, count)) => {
                crate::serial_println!(
                    "[PS] snapshot version={} active={} returned={} running={} truncated={} ticks={}",
                    meta.version,
                    meta.active_count,
                    meta.returned_count,
                    meta.running_count,
                    meta.truncated_count,
                    meta.scheduler_ticks
                );
                if count == 0 {
                    framebuffer::write_str("（プロセスはありません）\n");
                } else {
                    framebuffer::write_str(&ps_line([
                        "PID", "NAME", "STATE", "CORE", "CPU", "TICKS", "LAST_TICK",
                    ]));
                    for entry in raw.iter().take(count) {
                        let state_label = match entry.state {
                            ProcStateV1::Running => "RUN",
                            ProcStateV1::Runnable => "RDY",
                            ProcStateV1::Dormant => "DRM",
                            ProcStateV1::Unknown => "UNK",
                        };
                        let core = if entry.current_core >= 0 {
                            format!("{}", entry.current_core)
                        } else {
                            String::from("-")
                        };
                        framebuffer::write_str(&ps_line([
                            &format!("{}", entry.pid),
                            &process_name(entry.pid),
                            state_label,
                            &core,
                            &permille_text(crate::runtime::cpu_usage::cpu_usage(entry.pid)),
                            &format!("{}", entry.total_ticks),
                            &format!("{}", entry.last_run_tick),
                        ]));
                        crate::serial_println!(
                            "[PS] pid={} state={:?} core={} ticks={} last_tick={} cr3=0x{:x} entry=0x{:x}",
                            entry.pid,
                            entry.state,
                            entry.current_core,
                            entry.total_ticks,
                            entry.last_run_tick,
                            entry.cr3_phys,
                            entry.entry_point
                        );
                    }
                    framebuffer::write_str(
                        "CPU: 直近 1 秒に 1 コアのうち使った割合（プログラムのスレッドの合計）\n使用中: 1 コアの ",
                    );
                    framebuffer::write_str(&permille_text(
                        crate::runtime::cpu_usage::busy_permille(),
                    ));
                    framebuffer::write_str("、いま動いているコア ");
                    write_dec_u32(meta.running_count);
                    framebuffer::write_str("\n");
                    if meta.truncated_count > 0 {
                        framebuffer::write_str("…ほかに ");
                        write_dec_u32(meta.truncated_count);
                        framebuffer::write_str(" 件を省きました\n");
                    }
                }
            }
            None => {
                fail("ps", "プロセスを問い合わせられませんでした");
                crate::serial_println!("[PS] snapshot query failed");
            }
        }
        return true;
    }

    if token_eq(c0, "kill") {
        const KILL_FORM: &str = "<pid>   （ps が並べる。ここから始めたプログラムだけ）";
        if token_count >= 2 {
            // 数字に限定してu32に変換
            let mut pid: u32 = 0;
            let mut ok = true;
            for &ch in token_buf[1] {
                if !ch.is_ascii_digit() {
                    ok = false;
                    break;
                }
                pid = pid
                    .saturating_mul(10)
                    .saturating_add((ch as u32) - ('0' as u32));
            }
            if ok {
                // Said when it is seen, not when it is asked for: the end of
                // the program is observed before anything is called stopped.
                let line = match crate::runtime::run_job::stop_pid(pid) {
                    Some(line) => Ok(line),
                    None => crate::runtime::launch_report::stop(pid),
                };
                match line {
                    Ok(line) => framebuffer::write_str(&format!("{line}\n")),
                    Err(why) => fail("kill", &why),
                }
            } else {
                misused_because("kill", "pid は数で書きます", KILL_FORM);
            }
        } else {
            misused("kill", KILL_FORM);
        }
        return true;
    }

    if token_eq(c0, "surf") {
        if token_count >= 2 {
            let sub = token_buf[1];
            if token_eq(sub, "list") {
                surf_print_list();
                return true;
            }
            if token_eq(sub, "focus") {
                if token_count >= 3 {
                    let arg = token_buf[2];
                    if token_eq(arg, "none") {
                        ui::compositor::set_focus(None);
                        framebuffer::write_str("フォーカスを外しました。\n");
                        return true;
                    }
                    if let Some(id) = token_to_u32(arg) {
                        let win = id as u16;
                        ui::compositor::bring_to_front(win);
                        ui::compositor::draw_all();
                        framebuffer::write_str("フォーカスを移しました。\n");
                        return true;
                    }
                }
                misused("surf", "focus <win_id|none>");
                return true;
            }
            if token_eq(sub, "compose") {
                ui::compositor::mark_dirty_tag("surf_compose");
                ui::compositor::draw_all();
                framebuffer::write_str("描き直しました。\n");
                return true;
            }
            misused("surf", "<list|focus|compose>");
            return true;
        }
        misused("surf", "<list|focus|compose>");
        return true;
    }

    if token_eq(c0, "win") {
        const USAGE: &str = "<list|open|next>
win <focus|raise|close|minimize|tile|float|arrange> <id>
win move <id> <x> <y>, win resize <id> <width> <height>
キー: Alt+Tab 窓を切り替える（Shift で逆回り）、Alt+1…9 n 番目の印・タブ、Alt+F4 閉じる、F6 動かす・大きさ";
        if token_count < 2 {
            misused("win", USAGE);
            return true;
        }
        let sub = token_buf[1];
        let id_arg = if token_count >= 3 {
            token_to_u32(token_buf[2]).and_then(|v| u16::try_from(v).ok())
        } else {
            None
        };
        if token_eq(sub, "list") {
            let mut rows = [ui::compositor::WindowSummary {
                id: 0,
                title: "",
                rect: ui::window::Rect {
                    x: 0,
                    y: 0,
                    w: 0,
                    h: 0,
                },
                visible: false,
                focused: false,
                external: false,
            }; 16];
            let n = ui::compositor::window_summaries(&mut rows);
            framebuffer::write_str("  id  kind     state    x,y         wxh        title\n");
            for r in rows.iter().take(n) {
                let line = alloc::format!(
                    "{:>4}  {:<7}  {:<7}  {:>4},{:<5}  {:>4}x{:<4}  {}\n",
                    r.id,
                    if r.external { "wayland" } else { "system" },
                    if r.focused {
                        "focused"
                    } else if r.visible {
                        "shown"
                    } else {
                        "hidden"
                    },
                    r.rect.x,
                    r.rect.y,
                    r.rect.w,
                    r.rect.h,
                    r.title
                );
                framebuffer::write_str(line.as_str());
            }
            return true;
        }
        if token_eq(sub, "open") {
            // An empty window of the window manager's own.
            match ui::compositor::open_scratch_window() {
                Some(id) => {
                    framebuffer::write_str(&alloc::format!("窓 {id} を開きました。\n"));
                }
                None => fail("win", "空の窓をこれ以上開けません"),
            }
            return true;
        }
        if token_eq(sub, "next") {
            ui::shell_overview::go_back();
            framebuffer::write_str("前に使っていた窓に移りました。\n");
            return true;
        }
        let Some(id) = id_arg else {
            misused("win", USAGE);
            return true;
        };
        if ui::compositor::get_window_rect(id).is_none() {
            fail("win", &alloc::format!("窓 {id} はありません"));
            return true;
        }
        if token_eq(sub, "focus") || token_eq(sub, "raise") {
            let _ = ui::compositor::set_window_visible(id, true);
            ui::compositor::bring_to_front(id);
            framebuffer::write_str("前に出してフォーカスしました。\n");
            return true;
        }
        if token_eq(sub, "close") {
            match ui::compositor::request_window_close(id) {
                ui::compositor::WindowCloseOutcome::RequestedFromClient => {
                    framebuffer::write_str("プログラムに閉じるよう頼みました。\n")
                }
                ui::compositor::WindowCloseOutcome::Closed => {
                    framebuffer::write_str("閉じました。\n")
                }
                ui::compositor::WindowCloseOutcome::Refused => {
                    fail("win", "Dawn の作業場は閉じられません")
                }
                ui::compositor::WindowCloseOutcome::NotFound => {
                    fail("win", &alloc::format!("窓 {id} はありません"))
                }
            }
            return true;
        }
        if token_eq(sub, "minimize") {
            if ui::compositor::minimize_window(id) {
                framebuffer::write_str("タブにしまいました。\n");
            } else {
                fail("win", "端末は今の場所にとどまります");
            }
            return true;
        }
        if token_eq(sub, "tile") || token_eq(sub, "float") {
            let tiled = token_eq(sub, "tile");
            let done = ui::compositor::set_window_visible(id, true)
                && ui::compositor::set_window_tiled(id, tiled);
            ui::shell_feed::request_refresh();
            match (done, tiled) {
                (true, true) => framebuffer::write_str("作業域のタイルにしました。\n"),
                (true, false) => framebuffer::write_str("浮かせました。\n"),
                (false, _) => fail("win", "その場所がありません"),
            }
            return true;
        }
        if token_eq(sub, "arrange") {
            ui::window_keys::begin(id);
            return true;
        }
        if token_eq(sub, "move") {
            let x = if token_count >= 4 {
                win_token_to_i32(token_buf[3])
            } else {
                None
            };
            let y = if token_count >= 5 {
                win_token_to_i32(token_buf[4])
            } else {
                None
            };
            if let (Some(x), Some(y)) = (x, y) {
                let _ = ui::compositor::set_window_pos(id, x, y);
                framebuffer::write_str("動かしました。\n");
            } else {
                misused("win", USAGE);
            }
            return true;
        }
        if token_eq(sub, "resize") {
            if token_count != 5 {
                misused("win", USAGE);
                return true;
            }
            let width = win_token_to_i32(token_buf[3]);
            let height = win_token_to_i32(token_buf[4]);
            let (Some(width), Some(height)) = (width, height) else {
                misused("win", USAGE);
                return true;
            };
            use crate::runtime::tasks::WaylandResizeOutcome;
            // The window manager's own windows take the size at once; a tile
            // has the size of its place.
            if let Some(rect) = ui::compositor::get_window_rect(id)
                && ui::compositor::window_has_server_chrome(id)
            {
                let fits = !ui::compositor::is_maximized(id)
                    && ui::compositor::can_arrange(id)
                    && width >= ui::window::geometry::RESIZE_MIN_W
                    && height >= ui::window::geometry::RESIZE_MIN_H;
                let rect = ui::window::Rect {
                    w: width,
                    h: height,
                    ..rect
                };
                if fits && ui::compositor::set_window_rect(id, rect) {
                    framebuffer::write_str("大きさを変えました。\n");
                } else {
                    fail("win", "この窓はその大きさになれません");
                }
                return true;
            }
            match crate::runtime::tasks::wayland_request_toplevel_resize(id, width, height) {
                WaylandResizeOutcome::Requested => {
                    framebuffer::write_str("プログラムに大きさを変えるよう頼みました。\n")
                }
                WaylandResizeOutcome::NotReady => {
                    fail("win", "プログラムが前の構成をまだ終えていません")
                }
                WaylandResizeOutcome::NotFound => {
                    fail("win", "この窓には動いている Wayland のプログラムがありません")
                }
                WaylandResizeOutcome::InvalidSize => {
                    fail("win", "大きさは正の数で、画面に収まる必要があります")
                }
            }
            return true;
        }
        let sub: String = sub.iter().collect();
        misused_because("win", &alloc::format!("{sub} という下位語はありません"), USAGE);
        return true;
    }

    false
}

/// What a process is called: a program started from here by its own name,
/// the system's services by theirs.
fn process_name(pid: u32) -> String {
    use libos_common::spawn_policy as policy;
    if let Some(name) = crate::runtime::run_job::name_of(pid) {
        return name;
    }
    if let Some(name) = crate::runtime::launch_report::name_of(pid) {
        return name;
    }
    String::from(match pid {
        policy::ORCHESTRATOROS_PID => "OrchestratorOS",
        policy::DISPLAYOS_PID => "DisplayOS",
        policy::STORAGEOS_PID => "StorageOS",
        policy::NETWORKOS_PID => "NetworkOS",
        policy::DIAGNOSTICSOS_PID => "DiagnosticsOS",
        _ if kagiroi_rt::linux_forward::bound_pid().is_ok_and(|bound| bound == pid) => "LinuxCompat",
        _ => "-",
    })
}

/// Signed decimal token (`-12`, `40`) for window coordinates.
fn win_token_to_i32(tok: &[char]) -> Option<i32> {
    match tok.split_first() {
        Some(('-', rest)) => token_to_u32(rest)
            .and_then(|v| i32::try_from(v).ok())
            .map(|v| -v),
        _ => token_to_u32(tok).and_then(|v| i32::try_from(v).ok()),
    }
}
