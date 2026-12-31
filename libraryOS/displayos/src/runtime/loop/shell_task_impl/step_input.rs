{
        let mut prompt_drawn = false; // 本ループ中にprint_promptを呼んだか
                                      // 保険: task 側が詰まっても入力を逃さないよう、ここでも小さくポーリングする
        for _ in 0..4 {
            if let Some(ev) = keyboard::poll_event() {
                ui_runtime::record_input(ui_runtime::UiInput::Key(ev));
            } else {
                break;
            }
        }
        if pager_state.is_none() {
            if let Some(mut state) = take_pager_state() {
                let done = state.start();
                if done {
                    drivers::framebuffer::hud_render();
                    prompt_after_output();
                    redraw_line(&line_buf[0..line_len], cursor);
                    prompt_drawn = true;
                } else {
                    pager_state = Some(state);
                }
            }
        }
        // The search opens its own window even when a pager or a line
        // editor owns the terminal. Neither gets a synthetic key.
        if let Some(search) = ui::shell_palette::take_file_search() {
            crate::shell::commands::find_files(search);
        }
        // A command explicitly chosen from the palette submits to the terminal.
        if ui::shell_palette::has_pending_run() {
            if pager_state.take().is_some() {
                prompt_after_output();
            }
            reverse_isearch = None;
        }
        let mut overlay_active =
            pager_state.is_some() || reverse_isearch.is_some() || tools.overlay();
        // A key for the windows that came while the pager or the search had
        // the keyboard: it is handled below like any other.
        let mut desktop_key: Option<KeyEvent> = None;
        'keyloop: {
            if let Some(state) = pager_state.as_mut() {
                overlay_active = true;
                for _ in 0..SHELL_INPUT_BATCH_LIMIT {
                    let mut event = ui_runtime::pop_input_key();
                    if event.is_none() {
                        if let Some(ev) = keyboard::poll_event() {
                            ui_runtime::record_input(ui_runtime::UiInput::Key(ev));
                            event = ui_runtime::pop_input_key();
                        }
                    }
                    let Some(ev) = event else { break };
                    saw_event = true;
                    handled_key = true;
                    if ui::shell_palette::key(&ev) {
                        continue;
                    }
                    if ev.is_desktop() {
                        desktop_key = Some(ev);
                        break;
                    }
                    // The pager moves the view itself: back through what
                    // it showed, forward again before it shows more.
                    if state.on_key(&ev) {
                        pager_state = None;
                        ui::terminal::surface_scroll_history(i32::MIN, false);
                        drivers::framebuffer::hud_render();
                        prompt_after_output();
                        redraw_line(&line_buf[0..line_len], cursor);
                        prompt_drawn = true;
                        break;
                    }
                }
                drivers::mouse::flush_coalesced();
                if desktop_key.is_none() {
                    break 'keyloop;
                }
            } else if let Some(state) = reverse_isearch.as_mut() {
                overlay_active = true;
                match state.step(line_buf.as_mut_slice()) {
                    ReverseISearchStep::Pending {
                        len,
                        cursor: cur,
                        progressed,
                    } => {
                        line_len = len;
                        cursor = cur;
                        crate::shell::line_editor_observation::observe_reverse_search_pending(
                            state.query(),
                            &line_buf[..line_len],
                            cursor,
                        );
                        if progressed {
                            handled_key = true;
                        }
                        desktop_key = state.take_desktop_key();
                    }
                    ReverseISearchStep::Done {
                        len,
                        cursor: cur,
                        cancelled,
                    } => {
                        line_len = len;
                        cursor = cur;
                        crate::shell::line_editor_observation::observe_reverse_search_done(
                            cancelled,
                            state.query(),
                            &line_buf[..line_len],
                            cursor,
                        );
                        reverse_isearch = None;
                        redraw_line(&line_buf[0..line_len], cursor);
                        drivers::framebuffer::hud_render();
                        prompt_drawn = true;
                    }
                }
                drivers::mouse::flush_coalesced();
                if desktop_key.is_none() {
                    break 'keyloop;
                }
            } else if crate::runtime::run_job::takes_keys() {
                // A background terminal can still draw behind the city.
                for _ in 0..SHELL_INPUT_BATCH_LIMIT {
                    let mut event = ui_runtime::pop_input_key();
                    if event.is_none() {
                        if let Some(ev) = keyboard::poll_event() {
                            ui_runtime::record_input(ui_runtime::UiInput::Key(ev));
                            event = ui_runtime::pop_input_key();
                        }
                    }
                    let Some(ev) = event else { break };
                    saw_event = true;
                    handled_key = true;
                    if let core::ops::ControlFlow::Break(key) = crate::shell::program_keys::dispatch(
                        ev,
                        !ui_runtime::key_is_of_line()
                            && (ui::window::shell_crossing_space()
                                || ui::shell_palette::city_has_keyboard()
                                || ui::input::desktop_has_keys()
                                || ui::shell_palette::desk_reads()
                                || (matches!(ev, KeyEvent::F4)
                                    && ui::input::own_window_has_keyboard())),
                        |key| { ui::shell_palette::key(key); },
                        |key| crate::shell::program_keys::key(key, now_ms_loop),
                    ) {
                        desktop_key = key;
                        break;
                    }
                }
                drivers::mouse::flush_coalesced();
                if desktop_key.is_none() {
                    break 'keyloop;
                }
            } else if let Some(state) = tools.find.as_mut() {
                // Ctrl+F: the search of the output has the keys
                // (`shell::find`).
                overlay_active = true;
                match state.step() {
                    crate::shell::find::FindStep::Pending(progressed) => {
                        if progressed {
                            handled_key = true;
                        }
                        desktop_key = state.take_desktop_key();
                    }
                    crate::shell::find::FindStep::Done => {
                        tools.find = None;
                        handled_key = true;
                        redraw_line(&line_buf[0..line_len], cursor);
                    }
                }
                drivers::mouse::flush_coalesced();
                if desktop_key.is_none() {
                    break 'keyloop;
                }
            }

            // A head's tag pressed with the pointer (`r`, `c`, Enter).
            if let Some((head, act)) = ui::terminal::surface_take_block_act() {
                handled_key = true;
                match act {
                    ui::terminal::BlockAct::Again => {
                        let again: Option<alloc::vec::Vec<char>> =
                            ui::terminal::surface_block_command(head).map(|c| c.chars().collect());
                        ui::terminal::surface_unpick_block();
                        ui::terminal::surface_scroll_history(i32::MIN, false);
                                if let Some(text) = again.filter(|text| ensure_line_capacity(line_buf, text.len())) {
                                    edits.record(&line_buf[..line_len], cursor, EditKind::Other);
                                    composer.reset();
                                    ui::terminal::ime_clear_preedit();
                                    line_buf[..text.len()].copy_from_slice(&text);
                                    line_len = text.len();
                                    cursor = line_len;
                                    line_selection_anchor = None;
                                    ui::terminal::clear_input_selection();
                                    redraw_line(&line_buf[0..line_len], cursor);
                                }
                    }
                    ui::terminal::BlockAct::Copy => match ui::terminal::surface_copy_block(head) {
                        Some(lines) => ui::shell_feed::notify(
                            ui::shell::ShellNoticeKindV1::Ok,
                            &alloc::format!("出力をコピーしました（{lines}行）"),
                        ),
                        None => ui::shell_feed::notify(
                            ui::shell::ShellNoticeKindV1::Info,
                            "このブロックには写す出力がありません",
                        ),
                    },
                    ui::terminal::BlockAct::Toggle => {
                        let _ = ui::terminal::surface_toggle_block(head);
                    }
                }
            }

            // A key that can hand the keyboard to another window ends the
            // batch: the keys behind it are that window's, which the next
            // step finds out.
            let mut windows_changed = false;
            for batch_idx in 0..SHELL_INPUT_BATCH_LIMIT {
                if batch_idx == 0 {
                    let sample = POLL_BATCH_ENTER_COUNT.fetch_add(1, AtomicOrdering::Relaxed);
                    if crate::SHELL_TRACE_ENABLED
                        && should_log_loop_sample(sample, POLL_BATCH_LOG_LIMIT)
                    {
                        crate::serial_println!(
                            "[FSDBG] run_shell keybatch begin iter={} pending={} storage_pid={}",
                            sample + 1,
                            pending_storage_bootstrap as u8,
                            storage_pid_cached()
                        );
                    }
                }
                if windows_changed {
                    break;
                }
                let mut event = desktop_key.take().or_else(ui_runtime::pop_input_key);
                if event.is_none() {
                    if let Some(ev) = keyboard::poll_event() {
                        ui_runtime::record_input(ui_runtime::UiInput::Key(ev));
                        event = ui_runtime::pop_input_key();
                    }
                }
                windows_changed = event.as_ref().is_some_and(KeyEvent::is_desktop);
                // A queued command synthesizes Enter. Never let it select
                // a building or confirm a resident operation. Leave the
                // queue intact until the desktop has finished returning.
                if event.is_none() && !ui::window::shell_crossing_space()
                    && ui::shell::shell_ui().view != ui::shell::ShellViewV1::City {
                    // A command line the shell handed over (a launch entry,
                    // or one typed into the palette) replaces what stands in
                    // the input line and is submitted as if Enter had been
                    // pressed there. Undo brings the replaced line back.
                    if let Some(command) = ui::shell_palette::take_run() {
                        // A desk opens a program with a window by itself; a
                        // line that needs a terminal brings the terminal up.
                        if ui::shell::shell_ui().desk {
                            if crate::shell::commands::open_quietly(&command) {
                                continue;
                            }
                            ui::shell_palette::show_terminal();
                        }
                        if crate::runtime::run_job::takes_lines() {
                            // The next step reads it in a terminal of its own.
                            if crate::shell::terminal_sessions::open_terminal() {
                                ui::shell_palette::run(command);
                                windows_changed = true;
                                continue;
                            }
                            ui::shell_feed::notify(ui::shell::ShellNoticeKindV1::Attention, "ここではプログラムが動いています。別の端末を使ってください。");
                            continue;
                        }
                        let text = command.as_str();
                        if ensure_line_capacity(line_buf, text.len()) {
                            edits.record(&line_buf[..line_len], cursor, EditKind::Other);
                            composer.reset();
                            ui::terminal::ime_clear_preedit();
                            line_len = 0;
                            for ch in text.chars() {
                                line_buf[line_len] = ch;
                                line_len += 1;
                            }
                            cursor = line_len;
                            redraw_line(&line_buf[0..line_len], cursor);
                            event = Some(KeyEvent::Enter);
                        }
                    } else if tools.run.active() && tools.paste.is_none() {
                        // Pasted lines run one by one: the next goes when
                        // the one before ended, and a status other than 0
                        // stops them (`shell::paste::RunLines`).
                        use crate::shell::paste::RunNext;
                        let next = tools.run.next(crate::shell::term_tools::last_line());
                        let piece = matches!(next, RunNext::Piece(_));
                        match next {
                            RunNext::Send(text) | RunNext::Piece(text) => {
                                // A command that follows another of its
                                // line is not one the user typed: the
                                // history keeps the whole line once.
                                if piece {
                                    crate::shell::commands::keep_in_history_instead(alloc::vec::Vec::new());
                                    crate::shell::assist_live::piece_follows();
                                }
                                if ensure_line_capacity(line_buf, text.len()) {
                                    composer.reset();
                                    ui::terminal::ime_clear_preedit();
                                    line_buf[..text.len()].copy_from_slice(&text);
                                    line_len = text.len();
                                    cursor = line_len;
                                    redraw_line(&line_buf[0..line_len], cursor);
                                    event = Some(KeyEvent::Enter);
                                }
                            }
                            RunNext::Stopped { line, status, left } => {
                                ui::shell_feed::notify(
                                    ui::shell::ShellNoticeKindV1::Attention,
                                    &alloc::format!(
                                        "{line} 行目が終了 {status} で止まりました。残りの {left} 行は実行していません"
                                    ),
                                );
                            }
                            RunNext::Unsure { sign, left } => {
                                ui::shell_feed::notify(
                                    ui::shell::ShellNoticeKindV1::Attention,
                                    &alloc::format!(
                                        "前のコマンドの結果はあとで届くので、{sign} の先を決められません。残りの {left} 個は実行していません"
                                    ),
                                );
                            }
                            RunNext::Done(count) => {
                                ui::shell_feed::notify(
                                    ui::shell::ShellNoticeKindV1::Ok,
                                    &alloc::format!("貼り付けた {count} 行を実行しました"),
                                );
                            }
                            RunNext::Wait => {}
                        }
                    }
                }
                if let Some(ev) = event.as_ref() {
                    // A key that acts on the chosen block keeps the view on it.
                    let on_block = ui::terminal::surface_block_picked()
                        && matches!(
                            ev,
                            KeyEvent::Enter | KeyEvent::Esc | KeyEvent::Char('c' | 'y')
                        );
                    if !ev.leaves_history_view() && !on_block
                        && ui::shell::active_navigation().is_none()
                        && !ui::window::shell_crossing_space() {
                        ui::terminal::surface_scroll_history(i32::MIN, false);
                    }
                    saw_event = true;
                }
                // The command palette owns the keyboard while it is open, and
                // Ctrl+P opens it.
                if let Some(ev) = event.as_ref() {
                    if ui::shell_palette::key(ev) {
                        handled_key = true;
                        continue;
                    }
                    // A paste of several lines waits for what to do with
                    // it: Enter runs the lines one by one, Space puts them
                    // in as one line, Esc drops them.
                    if let Some(pasted) = tools.paste.take() {
                        match *ev {
                            KeyEvent::Enter => {
                                edits.record(&line_buf[..line_len], cursor, EditKind::Other);
                                line_len = 0;
                                cursor = 0;
                                redraw_line(&line_buf[0..line_len], cursor);
                                tools.run.start(pasted);
                            }
                            KeyEvent::Char(' ') => {
                                let text = crate::shell::paste::joined(&pasted);
                                if ensure_line_capacity(line_buf, text.len()) {
                                    edits.record(&line_buf[..line_len], cursor, EditKind::Other);
                                    line_buf[..text.len()].copy_from_slice(&text);
                                    line_len = text.len();
                                    cursor = line_len;
                                    redraw_line(&line_buf[0..line_len], cursor);
                                }
                            }
                            KeyEvent::Esc | KeyEvent::CtrlC => {}
                            _ => tools.paste = Some(pasted),
                        }
                        handled_key = true;
                        continue;
                    }
                    // While a block is chosen (Ctrl+Up / Ctrl+Down), Enter
                    // opens or closes it, `c` copies its output, `y` its
                    // command, `r` puts the command in the line to be run
                    // again, and Esc goes back to the prompt. Any other key
                    // goes back to the prompt and does there what it does.
                    if ui::terminal::surface_block_picked() {
                        match *ev {
                            KeyEvent::CtrlUp | KeyEvent::CtrlDown => {}
                            KeyEvent::Enter => {
                                ui::terminal::surface_toggle_picked_block();
                                handled_key = true;
                                continue;
                            }
                            KeyEvent::Char('c') => {
                                match ui::terminal::surface_copy_picked_block() {
                                    Some(lines) => ui::shell_feed::notify(
                                        ui::shell::ShellNoticeKindV1::Ok,
                                        &alloc::format!("出力をコピーしました（{lines}行）"),
                                    ),
                                    None => ui::shell_feed::notify(
                                        ui::shell::ShellNoticeKindV1::Info,
                                        "このブロックには写す出力がありません",
                                    ),
                                }
                                handled_key = true;
                                continue;
                            }
                            KeyEvent::Char('y') => {
                                let copied = ui::terminal::surface_picked_command()
                                    .filter(|command| !command.is_empty())
                                    .is_some_and(|command| ui::clipboard::set_text(&command) > 0);
                                if copied {
                                    ui::shell_feed::notify(
                                        ui::shell::ShellNoticeKindV1::Ok,
                                        "コマンドをコピーしました",
                                    );
                                }
                                handled_key = true;
                                continue;
                            }
                            KeyEvent::Char('r') => {
                                let again: Option<alloc::vec::Vec<char>> =
                                    ui::terminal::surface_picked_command().map(|c| c.chars().collect());
                                ui::terminal::surface_unpick_block();
                                ui::terminal::surface_scroll_history(i32::MIN, false);
                                if let Some(text) = again.filter(|text| ensure_line_capacity(line_buf, text.len())) {
                                    edits.record(&line_buf[..line_len], cursor, EditKind::Other);
                                    composer.reset();
                                    ui::terminal::ime_clear_preedit();
                                    line_buf[..text.len()].copy_from_slice(&text);
                                    line_len = text.len();
                                    cursor = line_len;
                                    line_selection_anchor = None;
                                    ui::terminal::clear_input_selection();
                                    redraw_line(&line_buf[0..line_len], cursor);
                                }
                                handled_key = true;
                                continue;
                            }
                            KeyEvent::Esc => {
                                ui::terminal::surface_unpick_block();
                                ui::terminal::surface_scroll_history(i32::MIN, false);
                                handled_key = true;
                                continue;
                            }
                            _ => {
                                ui::terminal::surface_unpick_block();
                            }
                        }
                    }
                    // While Codex waits for an answer in this terminal, `y`
                    // or `n` at an empty line approves or declines what it
                    // asks; the answer goes back to it (`codex_view`).
                    if let KeyEvent::Char(ch @ ('y' | 'n')) = *ev
                        && line_len == 0
                        && pager_state.is_none()
                        && reverse_isearch.is_none()
                        && !composer.enabled()
                        && ui::codex_view::asks()
                        && ui::codex_view::answer(ch == 'y', orchestrator::monotonic_ms())
                    {
                        handled_key = true;
                        continue;
                    }
                    // `?` at an empty prompt opens the list of keys
                    // (`shell_keys_asked` says when); otherwise it is typed.
                    if let KeyEvent::Char(ch) = *ev
                        && !ui_runtime::key_is_of_line()
                        && ui::shell::shell_keys_asked(ch, ui::shell::ShellKeysAskV1 {
                            line_empty: line_len == 0,
                            composing: composer.enabled() || !composer.preedit().is_empty(),
                            program_reads: crate::runtime::run_job::takes_lines(),
                            overlay: pager_state.is_some() || reverse_isearch.is_some() || tools.overlay(),
                            view: ui::shell::shell_ui().view,
                        })
                        && ui::shell_palette::toggle_keys()
                    {
                        handled_key = true;
                        continue;
                    }
                    ui::shell_palette::key_returns_to_terminal(ev);
                    // Then the terminal's Japanese composer: it takes what it
                    // composes with, and gives back what is committed.
                    let mut committed = alloc::vec::Vec::new();
                    let shift = ui_runtime::key_with_shift();
                    let taken = ui::text_target::feed(composer, ev, shift, |text| {
                        committed.extend_from_slice(text);
                    });
                    ui::terminal::ime_set_preedit(
                        composer.preedit(),
                        composer.caret(),
                        composer.candidates().map(|_| composer.focused()),
                    );
                    if !committed.is_empty() {
                        let text: alloc::string::String = committed.iter().collect();
                        if crate::runtime::run_job::raw_bytes(text.as_bytes()) {
                            handled_key = true;
                            continue;
                        }
                        line_selection_anchor = None;
                        ui::terminal::clear_input_selection();
                        edits.record(&line_buf[..line_len], cursor, EditKind::Other);
                        let _ = insert_text(
                                line_buf,
                            &mut line_len,
                            &mut cursor,
                            &committed,
                        );
                    }
                    if taken || !committed.is_empty() {
                        redraw_line(&line_buf[0..line_len], cursor);
                    }
                    if taken {
                        handled_key = true;
                        continue;
                    }
                }
                if event.as_ref().is_some_and(crate::runtime::run_job::raw_key) {
                    // An interrupt consumed by the foreground application
                    // also cancels the rest of the submitted command block.
                    if matches!(event.as_ref(), Some(KeyEvent::CtrlC)) {
                        let _ = tools.run.cancel();
                    }
                    handled_key = true;
                    continue;
                }
                // Any other key ends a run of typing (one step of undo) and
                // a run of kills (one killed text).
                if let Some(ev) = event.as_ref() {
                    edits.interrupt(
                        matches!(ev, KeyEvent::Char(_)),
                        matches!(
                            ev,
                            KeyEvent::CtrlK | KeyEvent::CtrlU | KeyEvent::CtrlW | KeyEvent::AltD
                        ),
                    );
                }
                // The list of words Tab opened, the faint rest of a line
                // from the history and the fix of a mistyped command take
                // their keys first (`shell::assist_live`).
                if let Some(ev) = event.as_ref()
                    && crate::shell::assist_live::key(
                        ev,
                        ui_runtime::key_with_shift(),
                        line_buf,
                        &mut line_len,
                        &mut cursor,
                        edits,
                        crate::shell::assist_live::Typing {
                            composing: !composer.preedit().is_empty(),
                            program_reads: crate::runtime::run_job::takes_lines(),
                            selecting: line_selection_anchor.is_some(),
                            overlay: false,
                        },
                    )
                {
                    handled_key = true;
                    line_selection_anchor = None;
                    ui::terminal::clear_input_selection();
                    redraw_line(&line_buf[0..line_len], cursor);
                    continue;
                }
                match event {
                    Some(KeyEvent::CtrlR) => {
                        handled_key = true;
                        line_selection_anchor = None;
                        ui::terminal::clear_input_selection();
                        reverse_isearch = Some(ReverseISearchState::new(
                            line_buf.as_slice(),
                            line_len,
                            cursor,
                        ));
                        crate::shell::line_editor_observation::observe_reverse_search_activated(
                            &line_buf[..line_len],
                            cursor,
                        );
                        overlay_active = true;
                        break 'keyloop;
                    }
                    // Searches the output, from the bottom bar.
                    Some(KeyEvent::CtrlF) => {
                        handled_key = true;
                        line_selection_anchor = None;
                        ui::terminal::clear_input_selection();
                        tools.find = Some(crate::shell::find::FindState::new());
                        overlay_active = true;
                        break 'keyloop;
                    }
                    Some(ev @ (KeyEvent::CtrlA | KeyEvent::Home | KeyEvent::CtrlE | KeyEvent::End)) => {
                        handled_key = true;
                        let before = cursor;
                        cursor = match ev {
                            KeyEvent::CtrlA | KeyEvent::Home => 0,
                            _ => line_len,
                        };
                        let home_or_end = matches!(ev, KeyEvent::Home | KeyEvent::End);
                        if home_or_end && ui_runtime::key_with_shift() {
                            let anchor = line_selection_anchor.get_or_insert(before);
                            let lo = (*anchor).min(cursor);
                            let hi = (*anchor).max(cursor);
                            ui::terminal::set_input_selection(Some((lo, hi)));
                        } else {
                            line_selection_anchor = None;
                            ui::terminal::clear_input_selection();
                        }
                        redraw_line(&line_buf[0..line_len], cursor);
                    }
                    Some(ev @ (KeyEvent::PageUp | KeyEvent::PageDown)) => {
                        handled_key = true;
                        let page = ui::terminal::surface_cells().1.saturating_sub(1).max(1);
                        let (_, back) = ui::terminal::surface_history_lines();
                        ui::terminal::surface_scroll_history_to(match ev {
                            KeyEvent::PageUp => back.saturating_add(page),
                            _ => back.saturating_sub(page),
                        });
                    }
                    // Forward delete; on an empty line Ctrl+D ends the
                    // terminal, and the first one, which the desktop stands
                    // on, says that it stays.
                    Some(KeyEvent::CtrlD) if line_len == 0 && crate::runtime::run_job::end_input() => { handled_key = true; }
                    Some(KeyEvent::CtrlD) if line_len == 0 => {
                        handled_key = true;
                        let session = ui::terminal::active_session();
                        match ui::terminal::session_windows().get(session).copied().flatten() {
                            Some(window) if session > 0 => {
                                let _ = ui::compositor::request_window_close(window);
                                ui::shell_feed::request_refresh();
                                windows_changed = true;
                            }
                            _ => ui::shell_feed::notify(
                                ui::shell::ShellNoticeKindV1::Info,
                                "最初の端末は閉じません",
                            ),
                        }
                    }
                    Some(KeyEvent::Delete | KeyEvent::CtrlD) => {
                        handled_key = true;
                        let selected = line_selection_anchor.take().map(|anchor| {
                            (anchor.min(cursor).min(line_len), anchor.max(cursor).min(line_len))
                        });
                        ui::terminal::clear_input_selection();
                        let (from, to) = match selected {
                            Some((from, to)) if to > from => (from, to),
                            _ => (
                                cursor,
                                ui::terminal::next_grapheme_cursor(&line_buf[..line_len], cursor),
                            ),
                        };
                        if to > from {
                            edits.record(&line_buf[..line_len], cursor, EditKind::Other);
                            remove_text(line_buf, &mut line_len, &mut cursor, from, to);
                        }
                        redraw_line(&line_buf[0..line_len], cursor);
                    }
                    Some(KeyEvent::CtrlL) => {
                        handled_key = true;
                        clear_terminal();
                        redraw_line_overlay_now(&line_buf[0..line_len], cursor);
                        ui::compositor::mark_dirty();
                        prompt_drawn = true;
                    }
                    // The kill keys: the text goes, and is kept for Ctrl+Y
                    // unless the line stays out of the history. Kills one
                    // after the other keep their text as one, as in bash.
                    Some(ev @ (KeyEvent::CtrlK | KeyEvent::CtrlU | KeyEvent::CtrlW | KeyEvent::AltD)) => {
                        handled_key = true;
                        line_selection_anchor = None;
                        ui::terminal::clear_input_selection();
                        let (from, to, side) = match ev {
                            KeyEvent::CtrlK => (cursor, line_len, KillSide::After),
                            KeyEvent::CtrlU => (0, cursor, KillSide::Before),
                            KeyEvent::CtrlW => (
                                word_left_index(line_buf.as_slice(), line_len, cursor),
                                cursor,
                                KillSide::Before,
                            ),
                            _ => (
                                cursor,
                                word_end_index(line_buf.as_slice(), line_len, cursor),
                                KillSide::After,
                            ),
                        };
                        let keep = crate::shell::commands::shell_command_history_allowed(
                            &line_buf[..line_len],
                        );
                        if to > from {
                            edits.record(&line_buf[..line_len], cursor, EditKind::Other);
                        }
                        edits.kill(&line_buf[from..to], side, keep);
                        if to > from {
                            remove_text(line_buf, &mut line_len, &mut cursor, from, to);
                        }
                        redraw_line(&line_buf[0..line_len], cursor);
                    }
                    // What the kill keys took, at the caret.
                    Some(KeyEvent::CtrlY) => {
                        handled_key = true;
                        line_selection_anchor = None;
                        ui::terminal::clear_input_selection();
                        if !edits.killed().is_empty() {
                            let text = edits.killed().to_vec();
                            edits.record(&line_buf[..line_len], cursor, EditKind::Other);
                            let _ = insert_text(line_buf, &mut line_len, &mut cursor, &text);
                            redraw_line(&line_buf[0..line_len], cursor);
                        }
                    }
                    // Back through the last edits, and forward again.
                    Some(ev @ (KeyEvent::CtrlZ | KeyEvent::CtrlShiftZ)) => {
                        handled_key = true;
                        line_selection_anchor = None;
                        ui::terminal::clear_input_selection();
                        let now = &line_buf[..line_len];
                        let step = match ev {
                            KeyEvent::CtrlZ => edits.undo(now, cursor),
                            _ => edits.redo(now, cursor),
                        };
                        if let Some((text, at)) = step
                            && ensure_line_capacity(line_buf, text.len())
                        {
                            line_buf[..text.len()].copy_from_slice(&text);
                            line_len = text.len();
                            cursor = at.min(line_len);
                            redraw_line(&line_buf[0..line_len], cursor);
                        }
                    }
                    // Alt+B and Alt+F: to the start of the word before, to the
                    // end of the word after.
                    Some(ev @ (KeyEvent::AltB | KeyEvent::AltF)) => {
                        handled_key = true;
                        line_selection_anchor = None;
                        ui::terminal::clear_input_selection();
                        cursor = match ev {
                            KeyEvent::AltB => word_left_index(line_buf.as_slice(), line_len, cursor),
                            _ => word_end_index(line_buf.as_slice(), line_len, cursor),
                        };
                        redraw_line(&line_buf[0..line_len], cursor);
                    }
                    Some(KeyEvent::Enter) => {
                        handled_key = true;
                        line_selection_anchor = None;
                        ui::terminal::clear_input_selection();
                        // While a program runs in this terminal the line is
                        // the program's, unless it starts with `!`.
                        if crate::runtime::run_job::takes_lines() {
                            if line_buf[..line_len].first() == Some(&'!') {
                                line_buf.copy_within(1..line_len, 0);
                                line_len -= 1;
                                cursor = line_len;
                            } else if crate::shell::commands::submit_line_to_program(
                                line_buf.as_slice(),
                                &mut line_len,
                                &mut cursor,
                            ) {
                                prompt_drawn = true;
                                edits.forget_line(true);
                                continue;
                            }
                        }
                        // Shift+Enter, or a `\` at the end, continues the
                        // command on the next line: what was typed waits
                        // in the bar, and the Enter after it runs the whole.
                        if !crate::runtime::run_job::takes_lines()
                            && (ui_runtime::key_with_shift()
                                || crate::shell::paste::ends_continued(&line_buf[..line_len]))
                        {
                            let piece = crate::shell::paste::continued(&line_buf[..line_len]);
                            tools.continued =
                                crate::shell::paste::with_continued(&tools.continued, &piece);
                            edits.record(&line_buf[..line_len], cursor, EditKind::Other);
                            line_len = 0;
                            cursor = 0;
                            redraw_line(&line_buf[0..line_len], cursor);
                            continue;
                        }
                        if !tools.continued.is_empty() {
                            let whole = crate::shell::paste::with_continued(
                                &core::mem::take(&mut tools.continued),
                                &line_buf[..line_len],
                            );
                            if ensure_line_capacity(line_buf, whole.len()) {
                                line_buf[..whole.len()].copy_from_slice(&whole);
                                line_len = whole.len();
                                cursor = line_len;
                                redraw_line(&line_buf[0..line_len], cursor);
                            }
                        }
                        // Commands joined by `;`, `&&` and `||`: the first
                        // runs now as its own line, and each after it when
                        // the one before ended (`shell::chain`). A line
                        // refused for its joints is refused by the dispatcher.
                        if let crate::shell::chain::Chain::Many(first, rest) =
                            crate::shell::commands::chain_of(&line_buf[..line_len])
                        {
                            let whole = line_buf[..line_len].to_vec();
                            crate::shell::commands::keep_in_history_instead(whole.clone());
                            crate::shell::assist_live::chain_entered(whole);
                            line_buf[..first.len()].copy_from_slice(&first);
                            line_len = first.len();
                            cursor = line_len;
                            tools.run.chain(rest);
                        }
                        let backlog = drivers::keyboard::ring_backlog_len();
                        let backlog_bypass = enter_backlog_bypass_enabled();
                        let backlog_high = enter_backlog_should_defer(backlog);
                        log_line_buffer_state(
                            "enter_before_submit",
                            line_buf.as_slice(),
                            line_len,
                            cursor,
                        );
                        let command_redaction_text =
                            crate::shell::commands::shell_command_redaction_text(
                                &line_buf[..line_len],
                            );
                        let privacy_redacted = command_redaction_text.is_some();
                        submit_shell_command_line(
                            line_buf.as_mut_slice(),
                            &mut line_len,
                            &mut cursor,
                            &mut prompt_drawn,
                            edits,
                            |line_slice, meta| {
                                if crate::SHELL_TRACE_ENABLED
                                    && should_log_loop_sample(
                                        meta.line_seq as usize,
                                        KEY_EVENT_LOG_LIMIT,
                                    )
                                {
                                    if let Some(redacted) = command_redaction_text {
                                        crate::serial_println!(
                                            "[FSDBG] submit line seq={} len={} backlog={} text=\"{}\"",
                                            meta.line_seq,
                                            line_slice.len(),
                                            backlog,
                                            redacted
                                        );
                                    } else {
                                        let line_text: String = line_slice.iter().collect();
                                        crate::serial_println!(
                                            "[FSDBG] submit line seq={} len={} backlog={} text=\"{}\"",
                                            meta.line_seq,
                                            line_slice.len(),
                                            backlog,
                                            line_text
                                        );
                                    }
                                }
                                // These commands have their own admission and
                                // redaction before any deferred text queue.
                                if crate::shell::commands::has_own_admission(line_slice) {
                                    handle_command_vec_with_meta(
                                        line_slice,
                                        false,
                                        meta.line_seq,
                                        DISPATCH_SOURCE_IMMEDIATE,
                                    );
                                    return;
                                }
                                // gate が開いていれば最速パスで即実行し、キュー待ちを避ける
                                if storage_command_phase_allows_execution() {
                                    shell_storage_log("shell_enter_dispatch", |log| {
                                        log.note("label", "immediate");
                                        log.dec("line_seq", meta.line_seq);
                                        log.phase(storage_bootstrap_phase_label(
                                            meta.bootstrap_phase,
                                        ));
                                        log.seq(meta.pending_seq);
                                        log.bool_flag("gate_unlocked", meta.gate_unlocked);
                                        log.bool_flag("bootstrap_pending", meta.bootstrap_pending);
                                        log.bool_flag("enter_bypass", backlog_bypass);
                                        log.dec("deferred_len", meta.deferred_len as u64);
                                        log.dec("key_backlog", meta.key_backlog as u64);
                                        log.dec("enter_len", meta.enter_backlog_len as u64);
                                        log.hex("ring_read", meta.ring_read as u64);
                                        log.hex("ring_write", meta.ring_write as u64);
                                        log.bool_flag("ring_bound", meta.ring_bound);
                                    });
                                    handle_command_vec_with_meta(
                                        line_slice,
                                        false,
                                        meta.line_seq,
                                        DISPATCH_SOURCE_IMMEDIATE,
                                    );
                                    return;
                                }

                                // gate が閉じている場合は既存フローでキュー投入か backlog 処理へ
                                let orch_state = orchestrator::orchestrator_state();
                                let is_storage_cmd = {
                                    let mut i = 0usize;
                                    while i < line_slice.len() && line_slice[i].is_whitespace() {
                                        i += 1;
                                    }
                                    let start = i;
                                    while i < line_slice.len() && !line_slice[i].is_whitespace() {
                                        i += 1;
                                    }
                                    let tok0 = &line_slice[start..i];
                                    let token_eq_ascii = |tok: &[char], lit: &[u8]| -> bool {
                                        if tok.len() != lit.len() {
                                            return false;
                                        }
                                        for (idx, ch) in tok.iter().enumerate() {
                                            if !ch.is_ascii() {
                                                return false;
                                            }
                                            let c = (*ch as u8) | 0x20;
                                            if c != lit[idx] {
                                                return false;
                                            }
                                        }
                                        true
                                    };
                                    token_eq_ascii(tok0, b"storage") || token_eq_ascii(tok0, b"fs")
                                };
                                let gate_locked =
                                    !matches!(orch_state, OrchestratorState::Runtime)
                                        && is_storage_cmd;
                                if gate_locked {
                                    let line_text: String = line_slice.iter().collect();
                                    let enqueue_res =
                                        crate::orchestrator::orchestrator_enqueue_input(
                                            crate::orchestrator::ORCH_NODE_DISPLAY,
                                            line_text.as_bytes(),
                                            meta.line_seq,
                                            None,
                                        );
                                    shell_storage_log("orch_input_buffer", |log| {
                                        log.dec("line_seq", meta.line_seq);
                                        log.dec("len", line_slice.len() as u64);
                                        log.note("state", orch_state.label());
                                        log.note("result", enqueue_res.as_log_label());
                                    });
                                    if crate::SHELL_TRACE_ENABLED
                                        && should_log_loop_sample(
                                            meta.line_seq as usize,
                                            KEY_EVENT_LOG_LIMIT,
                                        )
                                    {
                                        crate::serial_println!(
                                        "[FSDBG] orch input buffered state={} seq={} len={} res={:?}",
                                        orch_state.label(),
                                        meta.line_seq,
                                        line_slice.len(),
                                        enqueue_res
                                    );
                                    }
                                } else {
                                    let mut bypass_gate = false;
                                    if backlog_high {
                                        if crate::SHELL_TRACE_ENABLED {
                                            crate::serial_println!(
                                        "[FSDBG] key_enter backlog queue backlog={} line_len={} seq={}",
                                        backlog,
                                        line_slice.len(),
                                        meta.line_seq
                                    );
                                        }
                                        if backlog_high {
                                            keyboard::ring_backlog_len_labeled("enter_defer");
                                        }
                                        shell_storage_log("shell_enter_defer", |log| {
                                            log.dec("backlog", backlog as u64);
                                            log.dec("len", line_slice.len() as u64);
                                            log.dec("line_seq", meta.line_seq);
                                            log.phase(storage_bootstrap_phase_label(
                                                meta.bootstrap_phase,
                                            ));
                                            log.seq(meta.pending_seq);
                                            log.bool_flag("gate_unlocked", meta.gate_unlocked);
                                            log.bool_flag(
                                                "bootstrap_pending",
                                                meta.bootstrap_pending,
                                            );
                                            log.bool_flag("enter_bypass", backlog_bypass);
                                            log.dec("deferred_len", meta.deferred_len as u64);
                                            log.dec("enter_len", meta.enter_backlog_len as u64);
                                            log.dec("key_backlog", meta.key_backlog as u64);
                                            log.hex("ring_read", meta.ring_read as u64);
                                            log.hex("ring_write", meta.ring_write as u64);
                                            log.bool_flag("ring_bound", meta.ring_bound);
                                        });
                                        enqueue_enter_backlog_command(line_slice, meta);
                                    } else {
                                        if backlog_bypass && backlog > ENTER_BACKLOG_LIMIT {
                                            if crate::SHELL_TRACE_ENABLED {
                                                crate::serial_println!(
                                            "[FSDBG] key_enter backlog bypass dispatch backlog={} limit={} line_len={} seq={}",
                                            backlog,
                                            ENTER_BACKLOG_LIMIT,
                                            line_slice.len(),
                                            meta.line_seq
                                        );
                                            }
                                            shell_storage_log(
                                                "shell_enter_bypass_dispatch",
                                                |log| {
                                                    log.dec("backlog", backlog as u64);
                                                    log.dec("limit", ENTER_BACKLOG_LIMIT as u64);
                                                    log.dec("line_seq", meta.line_seq);
                                                    log.dec("len", line_slice.len() as u64);
                                                    log.bool_flag("enter_bypass", true);
                                                },
                                            );
                                        }
                                        shell_storage_log("shell_enter_dispatch", |log| {
                                            log.note("label", "immediate");
                                            log.dec("line_seq", meta.line_seq);
                                            log.phase(storage_bootstrap_phase_label(
                                                meta.bootstrap_phase,
                                            ));
                                            log.seq(meta.pending_seq);
                                            log.bool_flag("gate_unlocked", meta.gate_unlocked);
                                            log.bool_flag(
                                                "bootstrap_pending",
                                                meta.bootstrap_pending,
                                            );
                                            log.bool_flag("enter_bypass", backlog_bypass);
                                            log.dec("deferred_len", meta.deferred_len as u64);
                                            log.dec("key_backlog", meta.key_backlog as u64);
                                            log.dec("enter_len", meta.enter_backlog_len as u64);
                                            log.hex("ring_read", meta.ring_read as u64);
                                            log.hex("ring_write", meta.ring_write as u64);
                                            log.bool_flag("ring_bound", meta.ring_bound);
                                        });
                                        handle_command_vec_with_meta(
                                            line_slice,
                                            bypass_gate,
                                            meta.line_seq,
                                            DISPATCH_SOURCE_IMMEDIATE,
                                        );
                                    }
                                }
                            },
                        );
                        if privacy_redacted {
                            line_buf.fill('\0');
                        }
                        log_line_buffer_state(
                            "enter_after_submit",
                            line_buf.as_slice(),
                            line_len,
                            cursor,
                        );
                        if pager_state.is_none() {
                            if let Some(mut state) = take_pager_state() {
                                let done = state.start();
                                if done {
                                    drivers::framebuffer::hud_render();
                                    prompt_after_output();
                                    redraw_line(&line_buf[0..line_len], cursor);
                                    prompt_drawn = true;
                                } else {
                                    pager_state = Some(state);
                                    overlay_active = true;
                                    break 'keyloop;
                                }
                            }
                        }
                    }
                    Some(KeyEvent::Backspace) => {
                        handled_key = true;
                        let selected = line_selection_anchor.map(|anchor| {
                            (anchor.min(cursor).min(line_len), anchor.max(cursor).min(line_len))
                        });
                        if let Some((from, to)) = selected.filter(|(from, to)| to > from) {
                            // Text selected in the line goes as a whole.
                            line_selection_anchor = None;
                            ui::terminal::clear_input_selection();
                            edits.record(&line_buf[..line_len], cursor, EditKind::Other);
                            remove_text(line_buf, &mut line_len, &mut cursor, from, to);
                            redraw_line(&line_buf[0..line_len], cursor);
                        } else if cursor > 0 && line_len > 0 {
                            line_selection_anchor = None;
                            ui::terminal::clear_input_selection();
                            // Undo保存
                            edits.record(&line_buf[..line_len], cursor, EditKind::Other);
                            let prev =
                                ui::terminal::prev_grapheme_boundary(line_buf.as_slice(), cursor);
                            let del = cursor.saturating_sub(prev);
                            cursor = prev;
                            // 配列内の要素を前にずらす
                            for i in cursor..line_len {
                                if i + del < line_buf.len() {
                                    line_buf[i] = line_buf[i + del];
                                }
                            }
                            line_len = line_len.saturating_sub(del);
                            redraw_line(&line_buf[0..line_len], cursor);
                        }
                    }
                    Some(KeyEvent::Left) => {
                        handled_key = true;
                        let before = cursor;
                        cursor = ui::terminal::prev_grapheme_boundary(line_buf.as_slice(), cursor);
                        if ui_runtime::key_with_shift() {
                            let anchor = line_selection_anchor.get_or_insert(before);
                            let lo = (*anchor).min(cursor);
                            let hi = (*anchor).max(cursor);
                            ui::terminal::set_input_selection(Some((lo, hi)));
                        } else {
                            line_selection_anchor = None;
                            ui::terminal::clear_input_selection();
                        }
                        redraw_line(&line_buf[0..line_len], cursor);
                    }
                    Some(KeyEvent::WordLeft) => {
                        handled_key = true;
                        let before = cursor;
                        let ni = word_left_index(line_buf.as_slice(), line_len, cursor);
                        cursor = ni;
                        if ui_runtime::key_with_shift() {
                            let anchor = line_selection_anchor.get_or_insert(before);
                            let lo = (*anchor).min(cursor);
                            let hi = (*anchor).max(cursor);
                            ui::terminal::set_input_selection(Some((lo, hi)));
                        } else {
                            line_selection_anchor = None;
                            ui::terminal::clear_input_selection();
                        }
                        redraw_line(&line_buf[0..line_len], cursor);
                    }
                    Some(KeyEvent::Right) => {
                        handled_key = true;
                        let before = cursor;
                        cursor =
                            ui::terminal::next_grapheme_cursor(&line_buf[..line_len], cursor);
                        if ui_runtime::key_with_shift() {
                            let anchor = line_selection_anchor.get_or_insert(before);
                            let lo = (*anchor).min(cursor);
                            let hi = (*anchor).max(cursor);
                            ui::terminal::set_input_selection(Some((lo, hi)));
                        } else {
                            line_selection_anchor = None;
                            ui::terminal::clear_input_selection();
                        }
                        redraw_line(&line_buf[0..line_len], cursor);
                    }
                    Some(KeyEvent::WordRight) => {
                        handled_key = true;
                        let before = cursor;
                        let ni = word_right_index(line_buf.as_slice(), line_len, cursor);
                        cursor = ni;
                        if ui_runtime::key_with_shift() {
                            let anchor = line_selection_anchor.get_or_insert(before);
                            let lo = (*anchor).min(cursor);
                            let hi = (*anchor).max(cursor);
                            ui::terminal::set_input_selection(Some((lo, hi)));
                        } else {
                            line_selection_anchor = None;
                            ui::terminal::clear_input_selection();
                        }
                        redraw_line(&line_buf[0..line_len], cursor);
                    }
                    Some(KeyEvent::Up) => unsafe {
                        handled_key = true;
                        line_selection_anchor = None;
                        ui::terminal::clear_input_selection();
                        let state = display_state_mut();
                        let len = state.history.len();
                        if len > 0 {
                            if state.hist_idx < 0 {
                                state.hist_idx = (len as isize) - 1;
                            } else if state.hist_idx > 0 {
                                state.hist_idx -= 1;
                            }
                            if let Some(sel) = state.history.get(state.hist_idx as usize) {
                                let target_len = sel.len();
                                if ensure_line_capacity(line_buf, target_len) {
                                    line_len = target_len;
                                } else {
                                    line_len = target_len.min(line_buf.len());
                                }
                                for i in 0..line_len {
                                    line_buf[i] = sel[i];
                                }
                            }
                            cursor = line_len;
                            redraw_line(&line_buf[0..line_len], cursor);
                        }
                    },
                    Some(KeyEvent::Down) => unsafe {
                        handled_key = true;
                        line_selection_anchor = None;
                        ui::terminal::clear_input_selection();
                        let state = display_state_mut();
                        let len = state.history.len();
                        if len > 0 {
                            if state.hist_idx >= 0 {
                                state.hist_idx += 1;
                            }
                            if state.hist_idx >= len as isize {
                                state.hist_idx = -1;
                                line_len = 0;
                            } else if let Some(sel) = state.history.get(state.hist_idx as usize) {
                                let target_len = sel.len();
                                if ensure_line_capacity(line_buf, target_len) {
                                    line_len = target_len;
                                } else {
                                    line_len = target_len.min(line_buf.len());
                                }
                                for i in 0..line_len {
                                    line_buf[i] = sel[i];
                                }
                            }
                            cursor = line_len;
                            redraw_line(&line_buf[0..line_len], cursor);
                        }
                    },
                    Some(ev @ (KeyEvent::CtrlUp | KeyEvent::CtrlDown)) => {
                        // Chooses the block before or after the chosen one;
                        // past the newest, back to the prompt. With Shift,
                        // the failed one before or after.
                        if ui_runtime::key_with_shift() {
                            if !ui::terminal::surface_pick_failed(matches!(ev, KeyEvent::CtrlUp)) {
                                ui::shell_feed::notify(
                                    ui::shell::ShellNoticeKindV1::Info,
                                    if ui::terminal::surface_block_picked() {
                                        "その先に失敗したブロックはありません"
                                    } else {
                                        "失敗したブロックはありません"
                                    },
                                );
                            }
                        } else if ui::terminal::surface_pick_block(matches!(ev, KeyEvent::CtrlUp)) {
                            ui::terminal::surface_reveal_picked_block();
                        } else {
                            ui::terminal::surface_scroll_history(i32::MIN, false);
                        }
                        handled_key = true;
                    }
                    // Esc at an empty line, with nothing selected and no
                    // continued lines, puts the front card of a notice
                    // away; the keyboard stays here.
                    Some(KeyEvent::Esc)
                        if line_len == 0
                            && line_selection_anchor.is_none()
                            && tools.continued.is_empty()
                            && ui::shell_toast::fold_front() =>
                    {
                        handled_key = true;
                    }
                    Some(KeyEvent::Esc) => {
                        handled_key = true;
                        line_selection_anchor = None;
                        ui::terminal::clear_input_selection();
                        if !tools.continued.is_empty() {
                            tools.continued.clear();
                            ui::shell_feed::notify(
                                ui::shell::ShellNoticeKindV1::Info,
                                "続きの行をやめました",
                            );
                        }
                        redraw_line(&line_buf[0..line_len], cursor);
                    }
                    Some(KeyEvent::F1) => {
                        handled_key = true;
                        ui::terminal::erase_caret_now();
                        framebuffer::write_char('\n');
                        framebuffer::write_str(&crate::shell::completion::help(None));
                        prompt_after_output();
                        redraw_line(&line_buf[0..line_len], cursor);
                        prompt_drawn = true;
                    }
                    Some(ev @ (KeyEvent::AltTab | KeyEvent::AltShiftTab)) => {
                        handled_key = true;
                        ui::shell_overview::lap(matches!(ev, KeyEvent::AltShiftTab));
                    }
                    Some(KeyEvent::F2) => {
                        handled_key = true;
                        drivers::framebuffer::hud_toggle_enabled();
                        drivers::framebuffer::hud_render();
                    }
                    Some(KeyEvent::F3) => {
                        // What is open; the sheet itself takes the next F3.
                        handled_key = true;
                        if ui::shell_feed::shell_active() {
                            ui::shell_overview::toggle();
                        }
                    }
                    Some(KeyEvent::AltDigit(n)) => {
                        handled_key = true;
                        // On a desk the nth sign of the dock; beside one
                        // the nth tab, the first terminal's being the first.
                        if !ui::shell_dock::open_nth(usize::from(n)) {
                            ui::compositor::focus_nth_tab(usize::from(n));
                        }
                    }
                    Some(KeyEvent::AltF4) => {
                        handled_key = true;
                        ui::shell_palette::close_focused();
                    }
                    Some(KeyEvent::CtrlF5) => {
                        handled_key = true;
                        if ui::shell_feed::shell_active() {
                            // The next of the desktop's looks. The text
                            // console's colors would paint over it.
                            let next = ui::shell::shell_config().with_theme_stepped();
                            let source = ui::shell::ShellChangeSourceV1::Typed;
                            if ui::shell::apply_shell_config(next, source, orchestrator::monotonic_ms()) {
                                ui::compositor::refresh_shell_composition();
                            }
                        } else {
                            drivers::framebuffer::toggle_theme();
                            drivers::framebuffer::hud_render();
                            print_prompt();
                            prompt_drawn = true;
                        }
                    }
                    // Keys without a meaning at the prompt.
                    Some(KeyEvent::F4 | KeyEvent::F5 | KeyEvent::CtrlS) => {
                        handled_key = true;
                    }
                    // Taken before this match: it arranges the focused window.
                    Some(KeyEvent::F6) => {
                        handled_key = true;
                    }
                    Some(KeyEvent::F7) => {
                        handled_key = true;
                        let sz = drivers::framebuffer::cursor_toggle_size();
                        framebuffer::write_str("\n[GUI] cursor size toggled: ");
                        write_dec_u32(sz as u32);
                        framebuffer::write_str("px\n");
                        drivers::framebuffer::hud_render();
                    }
                    Some(KeyEvent::F8) => {
                        handled_key = true;
                        let on = !ui::compositor::soul_enabled();
                        ui::compositor::set_soul_enabled(on);
                        if on {
                            framebuffer::write_str("\n[GUI] background: ON\n");
                        } else {
                            framebuffer::write_str("\n[GUI] background: OFF\n");
                        }
                        drivers::framebuffer::hud_render();
                    }
                    Some(KeyEvent::F9) => {
                        handled_key = true;
                        framebuffer::write_str("\n[storage] backlog snapshot (F9)\n");
                        storage_cmd_backlog_snapshot("hotkey");
                    }
                    Some(KeyEvent::Tab) => {
                        handled_key = true;
                        line_selection_anchor = None;
                        ui::terminal::clear_input_selection();
                        // As far as the words it can become agree, and the
                        // list of them over the line when there are several.
                        crate::shell::assist_live::tab(line_buf, &mut line_len, &mut cursor, edits);
                        redraw_line(&line_buf[0..line_len], cursor);
                    }
                    Some(KeyEvent::CtrlC) => {
                        handled_key = true;
                        let mut copied_line = false;
                        if let Some(anchor) = line_selection_anchor {
                            let lo = anchor.min(cursor).min(line_len);
                            let hi = anchor.max(cursor).min(line_len);
                            if hi > lo {
                                let text: String = line_buf[lo..hi].iter().collect();
                                let copied = ui::clipboard::set_text(text.as_str());
                                if copied > 0 {
                                    copied_line = true;
                                    crate::serial_println!(
                                        "[SHELL] clipboard copy kind=line bytes={}",
                                        copied
                                    );
                                }
                            }
                        }
                        // Without a selection in the edit line, the text
                        // selected on the grid.
                        if copied_line || ui::terminal::selection_copy() > 0 {
                            ui::shell_feed::notify(
                                ui::shell::ShellNoticeKindV1::Ok,
                                "選んだ文字をコピーしました",
                            );
                        } else if crate::runtime::run_job::interrupt(orchestrator::monotonic_ms()) {
                            // The running job owns this interrupt; the
                            // commands of its line after it do not run.
                            let left = tools.run.cancel();
                            if left > 0 {
                                ui::shell_feed::notify(
                                    ui::shell::ShellNoticeKindV1::Info,
                                    &alloc::format!("残りの {left} 個はやめました"),
                                );
                            }
                        } else {
                            // With nothing to copy it gives the line up and
                            // starts a new one; Ctrl+Z brings it back. Lines
                            // still to run and continued ones go too.
                            let left = tools.run.cancel();
                            if left > 0 {
                                ui::shell_feed::notify(
                                    ui::shell::ShellNoticeKindV1::Info,
                                    &alloc::format!("残りの {left} 個はやめました"),
                                );
                            }
                            tools.continued.clear();
                            if line_len > 0 {
                                edits.record(&line_buf[..line_len], cursor, EditKind::Other);
                            }
                            line_selection_anchor = None;
                            ui::terminal::clear_input_selection();
                            ui::terminal::erase_caret_now();
                            framebuffer::write_str("^C\n");
                            line_len = 0;
                            cursor = 0;
                            prompt_after_output();
                            redraw_line(&line_buf[0..line_len], cursor);
                            prompt_drawn = true;
                        }
                    }
                    Some(KeyEvent::CtrlV) => {
                        handled_key = true;
                        // クリップボード文字列を現在行に貼り付け
                        let bytes = ui::clipboard::get_text();
                        if !bytes.is_empty() {
                            let mut decoded: alloc::vec::Vec<char> = alloc::vec::Vec::new();
                            let mut bi = 0usize;
                            while bi < bytes.len() {
                                let b = bytes[bi];
                                let ch = if b < 0x80 {
                                    bi += 1;
                                    b as char
                                } else {
                                    let need = if (b & 0b1110_0000) == 0b1100_0000 {
                                        2
                                    } else if (b & 0b1111_0000) == 0b1110_0000 {
                                        3
                                    } else if (b & 0b1111_1000) == 0b1111_0000 {
                                        4
                                    } else {
                                        0
                                    };
                                    if need == 0 || bi + need > bytes.len() {
                                        bi += 1;
                                        '\u{FFFD}'
                                    } else {
                                        match core::str::from_utf8(&bytes[bi..bi + need]) {
                                            Ok(s) => {
                                                bi += need;
                                                s.chars().next().unwrap_or('\u{FFFD}')
                                            }
                                            Err(_) => {
                                                bi += 1;
                                                '\u{FFFD}'
                                            }
                                        }
                                    }
                                };
                                decoded.push(ch);
                            }
                            // At the prompt the lines of a paste are asked
                            // about; a program reading lines gets them as
                            // one, as before.
                            let lines = crate::shell::paste::paste_lines(&decoded);
                            if !crate::runtime::run_job::takes_lines()
                                && crate::shell::paste::asked(&lines).is_some()
                            {
                                // What stands before and after the caret
                                // stays with the first and the last line.
                                let mut whole = line_buf[..cursor.min(line_len)].to_vec();
                                whole.extend_from_slice(&decoded);
                                whole.extend_from_slice(&line_buf[cursor.min(line_len)..line_len]);
                                tools.paste = Some(crate::shell::paste::paste_lines(&whole));
                                line_selection_anchor = None;
                                ui::terminal::clear_input_selection();
                                continue;
                            }
                            let decoded = crate::shell::paste::joined(&lines);
                            if decoded.is_empty() {
                                continue;
                            }
                            crate::serial_println!(
                                "[SHELL] clipboard paste bytes={} chars={} ime={}",
                                bytes.len(),
                                decoded.len(),
                                composer.enabled() as u8
                            );
                            line_selection_anchor = None;
                            ui::terminal::clear_input_selection();
                            edits.record(&line_buf[..line_len], cursor, EditKind::Other);
                            let _ = insert_text(
                                line_buf,
                                &mut line_len,
                                &mut cursor,
                                &decoded,
                            );
                            redraw_line(&line_buf[0..line_len], cursor);
                        }
                    }
                    // Ctrl+D with nothing typed: the end of the input of the
                    // program that runs in this terminal.
                    Some(KeyEvent::Char('\u{4}'))
                        if line_len == 0 && crate::runtime::run_job::end_input() =>
                    {
                        handled_key = true;
                    }
                    Some(KeyEvent::Char(ch)) => {
                        handled_key = true;
                        let char_sample = KEY_CHAR_LOG_COUNT.fetch_add(1, AtomicOrdering::Relaxed);
                        if crate::SHELL_TRACE_ENABLED
                            && should_log_loop_sample(char_sample, KEY_EVENT_LOG_LIMIT)
                        {
                            crate::serial_println!(
                                "[FSDBG] key_char idx={} class=char content=<redacted>",
                                char_sample + 1
                            );
                        }
                        if !ch.is_control() {
                            let selected = line_selection_anchor.take().map(|anchor| {
                                (
                                    anchor.min(cursor).min(line_len),
                                    anchor.max(cursor).min(line_len),
                                )
                            });
                            ui::terminal::clear_input_selection();
                            // Characters typed one after the other are one
                            // step of undo; one typed over a selection is not.
                            let kind = if selected.is_some_and(|(from, to)| to > from) {
                                EditKind::Other
                            } else {
                                EditKind::Typing
                            };
                            edits.record(&line_buf[..line_len], cursor, kind);
                            // Typing replaces the text selected in the line.
                            if let Some((from, to)) = selected.filter(|(from, to)| to > from) {
                                remove_text(line_buf, &mut line_len, &mut cursor, from, to);
                            }
                            let _ =
                                insert_text(
                                line_buf, &mut line_len, &mut cursor, &[ch]);
                            redraw_line(&line_buf[0..line_len], cursor);
                        }
                    }
                    // Taken before this match: it opens the command palette.
                    // The composer takes its keys, above.
                    Some(
                        KeyEvent::ImeToggle
                        | KeyEvent::ImeOn
                        | KeyEvent::ImeOff
                        | KeyEvent::ImeConvert
                        | KeyEvent::ImeNonConvert
                        | KeyEvent::CtrlP,
                    )
                    | Some(KeyEvent::PrintScreen { .. })
                    | Some(KeyEvent::Unknown)
                    | Some(KeyEvent::Chord { .. })
                    | Some(KeyEvent::FnKey(_))
                    | Some(KeyEvent::Insert) => {
                        handled_key = true;
                        continue;
                    }
                    // The edit line has no use for these; the Memo window,
                    // when it has the keyboard, took them before.
                    Some(
                        KeyEvent::CtrlN
                        | KeyEvent::CtrlO
                        | KeyEvent::CtrlX,
                    ) => {
                        handled_key = true;
                        continue;
                    }
                    None => break,
                }
            }
            if !saw_event {
                let idle_idx = POLL_BATCH_IDLE_COUNT.fetch_add(1, AtomicOrdering::Relaxed);
                if crate::SHELL_TRACE_ENABLED && idle_idx < 8 {
                    let ctx_snapshot = {
                        let ctx = STORAGE_BOOTSTRAP_CTX.lock();
                        (ctx.phase, ctx.pending_seq_value())
                    };
                    crate::serial_println!(
                    "[FSDBG] run_shell keybatch idle sample={} pending={} ctx_phase={:?} ctx_seq=0x{:016x}",
                    idle_idx + 1,
                    pending_storage_bootstrap as u8,
                    ctx_snapshot.0,
                    ctx_snapshot.1
                );
                }
            }
            if handled_key {
                if crate::runtime::tasks::gpu_perf_visual_quiet_mode() {
                    ui::compositor::mark_dirty_tag("key-input");
                    ui_runtime::request_render(crate::ui::runtime::RenderRequest::dirty(
                        "key-input",
                    ));
                }
                drain_render_pending_once("key-input");
            }
        }
        // The list follows the line, the faint rest and the busy bar are
        // drawn for it, and the bar says how to go on with them.
        let (hint, assist_redraw) = crate::shell::assist_live::after_keys(
            &line_buf[..line_len],
            cursor,
            crate::shell::assist_live::Typing {
                composing: !composer.preedit().is_empty(),
                program_reads: crate::runtime::run_job::takes_lines(),
                selecting: line_selection_anchor.is_some(),
                overlay: pager_state.is_some() || reverse_isearch.is_some() || tools.overlay(),
            },
        );
        if assist_redraw && pager_state.is_none() && reverse_isearch.is_none() && !tools.overlay() {
            redraw_line(&line_buf[0..line_len], cursor);
        }
        // What the bottom bar says of this terminal's text: the pager or the
        // search while one has the keys, else the composer.
        ui::shell_feed::set_input(
            ui::shell_feed::InputOwner::Terminal,
            Some(match (pager_state.as_ref(), reverse_isearch.as_ref(), tools.find.as_ref()) {
                (Some(pager), _, _) => pager.said(),
                (None, Some(search), _) => search.said(),
                (None, None, Some(find)) => find.said(),
                (None, None, None) => match tools.paste.as_ref() {
                    Some(pasted) => ui::shell::ShellInputV1::EMPTY.with_said(
                        "貼り付け",
                        &crate::shell::paste::paste_question(
                            crate::shell::paste::asked(pasted).unwrap_or(pasted.len()),
                        )
                        .chars()
                        .collect::<alloc::vec::Vec<char>>(),
                    ),
                    None if !tools.continued.is_empty() => ui::shell_feed::composing(composer)
                        .with_said("続きの行", &tools.continued)
                        .with_hint("Enter まとめて実行　Esc やめる"),
                    None => ui::shell_feed::composing(composer).with_hint(hint),
                },
            }),
        );
    (prompt_drawn, overlay_active)
}
