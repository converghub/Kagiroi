/// Says which shown panels a change left without room in the column, so
/// that a panel that was just turned on or defined does not stay invisible
/// without a reason.
fn shell_report_unplaced(
    before: &crate::ui::shell::ShellConfigV1,
    after: &crate::ui::shell::ShellConfigV1,
) {
    let Some((w, h, console)) = crate::ui::window::shell_shown_size() else {
        return;
    };
    let cell = (framebuffer::GLYPH_W, framebuffer::GLYPH_H);
    for name in crate::ui::shell::shell_newly_unplaced_panels((w, h), console, cell, before, after)
    {
        framebuffer::write_str(&alloc::format!(
            "{name} を置く場所がありません。パネルを切るか上へ動かしてください。\n"
        ));
    }
}

struct ConsoleComposition;
impl crate::ui::shell::CompositionIo for ConsoleComposition {
    fn write(&mut self, text: &str) {
        framebuffer::write_str(text);
    }
    fn decimal(&mut self, n: u32) {
        write_dec_u32(n);
    }
    fn unplaced(
        &mut self,
        before: &crate::ui::shell::ShellConfigV1,
        after: &crate::ui::shell::ShellConfigV1,
    ) {
        shell_report_unplaced(before, after);
    }
    fn refresh(&mut self) {
        ui::compositor::refresh_shell_composition();
    }
    fn save(&mut self, cfg: &crate::ui::shell::ShellConfigV1) -> &'static str {
        let saved = crate::ui::shell_store::save(cfg);
        if saved.is_err() {
            note_outcome(Outcome::Failed);
        }
        crate::ui::shell_store::save_report(saved)
    }
    fn program(&self, file: &str) -> Result<(), alloc::string::String> {
        crate::ui::shell_programs::check(file)
    }
    fn fix(
        &mut self,
        cfg: &crate::ui::shell::ShellConfigV1,
        word: &str,
    ) -> Result<alloc::string::String, alloc::string::String> {
        crate::ui::shell_palette::tell_asker(cfg, word)
    }
    fn snapshot(&self) -> crate::ui::shell::ShellSnapshotV1 {
        crate::ui::shell_feed::snapshot()
    }
    fn refused(&mut self, misused: bool) {
        note_outcome(if misused {
            Outcome::Misused
        } else {
            Outcome::Failed
        });
    }
    fn screen_command(&mut self, sub: &str, a: Option<&str>, b: Option<&str>) -> bool {
        match (sub, a, b) {
            #[cfg(kagiroi_cpp_notes)]
            ("tune", Some("notes"), Some(nonce)) => {
                if let Some(report) = crate::ui::memo::counts::trial::report(nonce) {
                    let key = alloc::format!("cpp{nonce}");
                    if !crate::ui::terminal::tuning::bench::export(&key, &report) {
                        fail("shell tune", "storage did not accept the C++ comparison");
                    }
                } else {
                    fail("shell tune", "invalid nonce, code, timing or C++ results");
                }
                true
            }
            ("tune", Some("save"), Some(name))
                if name.len() == 17
                    && name.starts_with("bench")
                    && name[5..].bytes().all(|b| b.is_ascii_hexdigit()) =>
            {
                if let Some(report) = crate::ui::terminal::tuning::command("status", None) {
                    if !crate::ui::terminal::tuning::bench::export(name, &report) {
                        fail("shell tune", "storage busy");
                    }
                }
                true
            }
            ("tune", Some("save"), Some(name)) => {
                if let Some(report) = crate::ui::terminal::tuning::command("status", None) {
                    match crate::storage::persistence::submit_command(name, Some(&report)) {
                        Ok(()) => framebuffer::write_str("tune: saving report\n"),
                        Err(_) => fail("shell tune", "storage did not accept the report"),
                    }
                }
                true
            }
            ("tune", Some("raw"), Some(key))
                if key.len() == 14 && key.bytes().all(|b| b.is_ascii_hexdigit()) =>
            {
                let chunk = key[..2].parse::<usize>().ok();
                if let Some(data) = chunk.and_then(crate::ui::terminal::tuning::bench::samples) {
                    let name = alloc::format!("raw{key}");
                    if !crate::ui::terminal::tuning::bench::export(&name, &data) {
                        fail("shell tune", "storage did not accept frame samples");
                    }
                }
                true
            }
            ("tune", action @ Some("self-improve" | "probe" | "bench"), binding)
            | ("tune", action, binding @ None) => {
                if let Some(text) =
                    crate::ui::terminal::tuning::command(action.unwrap_or("status"), binding)
                {
                    framebuffer::write_str(&text);
                } else {
                    misused(
                        "shell tune",
                        "start|status|stop|reset|self-improve <matching code digest>",
                    );
                }
                true
            }
            ("edit", Some(state @ ("on" | "off")), None) => {
                // Editing is a state of the screen, not of the composition: it
                // is not saved, and the pointer's edit tool switches it too.
                let mut ui = crate::ui::shell::shell_ui();
                ui.edit = state == "on";
                if crate::ui::shell::set_shell_ui(ui) {
                    ui::compositor::refresh_shell_pointer();
                }
                true
            }
            // The lines typed at the prompt: how many, where they are kept,
            // and forgetting them (on the disk too).
            ("history", None, None) => {
                framebuffer::write_str(&crate::shell::history_store::report());
                framebuffer::write_str(if crate::ui::shell::shell_config().history {
                    "残さないときは shell history off、消すときは shell history clear。\n"
                } else {
                    "残すときは shell history on、消すときは shell history clear。\n"
                });
                true
            }
            ("history", Some("clear"), None) => {
                let count = crate::shell::history_store::clear();
                framebuffer::write_str(&alloc::format!(
                    "入力の履歴を {count} 行消しました。ディスクのものも消します。\n"
                ));
                true
            }
            ("boot", None, None) => {
                // Shows the boot again, from its measured step times.
                if ui::window::shell_boot_replay() {
                    ui::compositor::mark_dirty();
                } else {
                    fail(
                        "shell",
                        "起動をもう一度見せるのは、動きが入で、作業域が端末で、デスクトップが止まっているときです",
                    );
                }
                true
            }
            ("fps", None, None) => {
                // Measured values: what was presented, and how the last
                // animations actually ran.
                use core::fmt::Write as _;
                let snap = crate::ui::shell_feed::snapshot();
                let mut out = alloc::string::String::new();
                let renderer = crate::ui::compositor::dawn_renderer_selection();
                let _ = writeln!(
                    out,
                    "renderer {} ({}), capset {}",
                    renderer.backend_name(),
                    renderer.reason_name(),
                    renderer.capset
                );
                let _ = writeln!(out, "presented in the last second: {} frames", snap.fps);
                use crate::ui::shell::spatial::{World, pace};
                crate::ui::window::complete_spatial_present();
                if let Some((samples, stats)) = crate::drivers::virtio_gpu::resident_scene_stats() {
                    let _ = writeln!(out, "resident scene target: {samples} sample(s) per pixel");
                    let average = |total: u64| {
                        total
                            .checked_div(u64::from(stats.frames.saturating_sub(1)))
                            .unwrap_or(0)
                    };
                    let avg = average(stats.steady_bytes);
                    let submit_us = average(stats.steady_us);
                    let scene_us = average(stats.steady_scene_us);
                    if stats.frames > 0 {
                        let _ = writeln!(
                            out,
                            "world: {} frames ({} resident), first flush {} us / {} bytes, then {} bytes per frame",
                            stats.frames, stats.compact, stats.first_us, stats.bytes, avg
                        );
                        if stats.frames > 1 {
                            let _ = writeln!(
                                out,
                                "world averages: CPU scene {scene_us} us, first submit to flush {submit_us} us"
                            );
                        }
                    }
                    if stats.linked_pairs > 0 {
                        crate::serial_println!(
                            "[Dawn][prelink] pairs={} total_us={} longest_us={} blocks={} transfer_us={} longest_block_us={} role=diagnostic_fallback acceptance_eligible=false release_proof=false",
                            stats.linked_pairs,
                            stats.prelink_us,
                            stats.longest_pair_us,
                            stats.idle_blocks,
                            stats.idle_transfer_us,
                            stats.longest_block_us
                        );
                    }
                    if stats.frames > 0 {
                        crate::serial_println!(
                            "[Dawn][cold] setup_us={} upload_us={} decode_within_upload_us={} bindings_us={} draw_us={} flush_us={} role=diagnostic_fallback acceptance_eligible=false release_proof=false",
                            stats.first_setup_us,
                            stats.first_upload_us.saturating_sub(stats.first_setup_us),
                            stats.decode_us,
                            stats.first_ready_us.saturating_sub(stats.first_upload_us),
                            stats.first_draw_us.saturating_sub(stats.first_ready_us),
                            stats.first_us.saturating_sub(stats.first_draw_us),
                        );
                    }
                    crate::serial_println!(
                        "[Dawn][scene] resident_samples={samples} world_frames={} compact={} first_us={} first_bytes={} steady_upload_avg={} scene_avg_us={scene_us} submit_to_flush_avg_us={submit_us} occluded_frames={} role=diagnostic_fallback acceptance_eligible=false release_proof=false",
                        stats.frames,
                        stats.compact,
                        stats.first_us,
                        stats.bytes,
                        avg,
                        stats.occluded
                    );
                }
                for world in [
                    World::Nexus,
                    World::Corridor,
                    World::Ink,
                    World::Internet,
                    World::Daybreak,
                ] {
                    if let Some([count, sky_us, scene_us]) =
                        pace::software_cost(world, crate::drivers::framebuffer::hud_tsc_hz())
                    {
                        let _ = writeln!(
                            out,
                            "{world:?} CPU averages: sky {sky_us} us, geometry {scene_us} us ({count} draws)"
                        );
                        crate::serial_println!(
                            "[Dawn][software] world={world:?} draws={count} sky_avg_us={sky_us} scene_avg_us={scene_us} role=diagnostic_fallback acceptance_eligible=false release_proof=false"
                        );
                    }
                    for (stage, row) in [
                        ("accepted", pace::last(world)),
                        ("gpu_flush", pace::last_flush(world)),
                    ] {
                        let Some(row) = row else { continue };
                        let _ = writeln!(
                            out,
                            "{world:?} {stage}: {} frames in {} ms, {}.{} fps, p95 {} us (last {} intervals)",
                            row.frames,
                            row.elapsed_ms,
                            row.fps_x10 / 10,
                            row.fps_x10 % 10,
                            row.p95_us,
                            row.samples
                        );
                        crate::serial_println!(
                            "[Dawn][tour] world={world:?} frames={} elapsed_ms={} fps_x10={} p95_us={} intervals={} ink_staged={} stage={stage} role=diagnostic_fallback acceptance_eligible=false release_proof=false",
                            row.frames,
                            row.elapsed_ms,
                            row.fps_x10,
                            row.p95_us,
                            row.samples,
                            row.ink
                        );
                    }
                }
                if renderer.backend == 3
                    && let Some(work) = crate::drivers::virtio_gpu::latest_dawn_submission()
                {
                    let us = |ticks: u64| {
                        (u128::from(ticks) * 1_000_000 / u128::from(work.counter_hz)) as u64
                    };
                    let _ = writeln!(
                        out,
                        "GPU frame {}: scene {} us, {} bytes in {} transfers, {} submits, fence {} us",
                        work.ordinal,
                        us(work.scene_ticks),
                        work.uploaded_bytes,
                        work.transfers,
                        work.submits_3d,
                        us(work.completed - work.first_submit)
                    );
                }
                let _ = writeln!(out, "last frame drawn in: {} us", snap.frame_us);
                if let Some(fps) = snap.slide_pace.fps() {
                    crate::serial_println!(
                        "[Dawn][layout] frames={} elapsed_ms={} fps={} role=diagnostic_fallback acceptance_eligible=false release_proof=false",
                        snap.slide_pace.frames,
                        snap.slide_pace.ms,
                        fps
                    );
                }
                for (name, pace) in [
                    ("value motion", snap.value_pace),
                    ("layout move", snap.slide_pace),
                    ("window arrival or leaving", snap.fx_pace),
                ] {
                    match pace.fps() {
                        Some(fps) => {
                            let _ = writeln!(
                                out,
                                "last {name}: {} frames in {} ms = {fps} fps",
                                pace.frames, pace.ms
                            );
                        }
                        None => {
                            let _ = writeln!(out, "last {name}: none measured yet");
                        }
                    }
                }
                for (name, row) in [
                    "boot",
                    "boot replay",
                    "window enter",
                    "window leave",
                    "values",
                ]
                .into_iter()
                .zip(crate::ui::shell_feed::animation_timings())
                {
                    let Some(r) = row else { continue };
                    let _ = writeln!(
                        out,
                        "{name}: {} drawn, {} 2D + {} VirGL flushes, {} spots, whole={}",
                        r.drawn, r.flush_2d, r.flush_virgl, r.painted_spots, r.ran_whole
                    );
                    if r.counter_hz != 0 {
                        let us = |ticks: u64| {
                            (u128::from(ticks) * 1_000_000 / u128::from(r.counter_hz)) as u64
                        };
                        let _ = writeln!(
                            out,
                            "  interval {} us, restore {} math {} dots {} other {} us\n  compose {} us, present call {} us",
                            us(r.end_ticks.saturating_sub(r.start_ticks)),
                            us(r.restore_ticks),
                            us(r.compute_ticks),
                            us(r.raster_ticks),
                            us(r.other_paint_ticks),
                            r.compose_us,
                            r.present_call_us
                        );
                    }
                }
                let [begun, whole, early, replaced] = crate::ui::window::shell_motion_counts();
                let _ = writeln!(
                    out,
                    "value motions since boot: {begun} begun, {whole} ran whole, {early} ended early, {replaced} replaced"
                );
                for (name, report) in ["boot", "boot shown again"]
                    .into_iter()
                    .zip(crate::ui::window::shell_boot_reports())
                {
                    use crate::ui::window::ShellBootOutcome as Outcome;
                    let _ = match report.outcome {
                        Outcome::None => writeln!(out, "{name}: none measured yet"),
                        Outcome::Assembled => writeln!(
                            out,
                            "{name}: table for {} ms, then became the desktop in {} frames over {} ms",
                            report.scene_ms, report.frames, report.ms
                        ),
                        Outcome::Cut => writeln!(
                            out,
                            "{name}: table for {} ms, then {} frames over {} ms until an input ended it ({})",
                            report.scene_ms, report.frames, report.ms, report.input
                        ),
                        Outcome::AtOnceInput => writeln!(
                            out,
                            "{name}: table for {} ms, then the desktop at once (input: {})",
                            report.scene_ms, report.input
                        ),
                        Outcome::AtOnceMotionOff => writeln!(
                            out,
                            "{name}: table for {} ms, then the desktop at once (motion off)",
                            report.scene_ms
                        ),
                        Outcome::AtOnceUnbuilt => writeln!(
                            out,
                            "{name}: table for {} ms, then the desktop at once (no layout or memory)",
                            report.scene_ms
                        ),
                    };
                }
                let [begun, whole, early] = crate::ui::window::shell_fx_counts();
                let _ = writeln!(
                    out,
                    "window arrivals and leavings since boot: {begun} begun, {whole} ran whole, {early} ended early"
                );
                let _ = writeln!(
                    out,
                    "redraws for motion of the shell's own since boot: {}",
                    ui::compositor::shell_ambient_count()
                );
                let (frames, avg_us, max_us, px) = crate::ui::window::shell_parts_draw_costs();
                let _ = writeln!(
                    out,
                    "parts view drawn cell by cell: {frames} frames, {avg_us} us on average, {max_us} us at most, {px} pixels a frame"
                );
                framebuffer::write_str(out.as_str());
                true
            }
            ("view", Some(name), None) => {
                match crate::ui::shell::ShellViewV1::from_name(name) {
                    Some(view) => ui::shell_palette::show(view),
                    None => misused_because(
                        "shell",
                        "作業域は terminal、windows、system、processes、settings、parts、city です",
                        "view <terminal|windows|system|processes|settings|parts|city>",
                    ),
                }
                true
            }
            ("palette", None, None) => {
                ui::shell_palette::toggle();
                true
            }
            _ => false,
        }
    }
    fn now_ms(&self) -> u64 {
        crate::orchestrator::monotonic_ms()
    }
    fn load(&mut self) -> Result<alloc::vec::Vec<u8>, ()> {
        // The JSON file, or the text form saved before it.
        [
            crate::ui::shell::SHELL_SETTINGS_FILE,
            crate::ui::shell::SHELL_CONFIG_FILE,
        ]
        .into_iter()
        .find_map(|name| ramfs().read_all(name).ok())
        .map(|bytes| bytes.as_slice().to_vec())
        .ok_or(())
    }
}
fn shell_composition_command(tokens: &[&[char]], count: usize) {
    crate::ui::shell::shell_composition_command(&mut ConsoleComposition, tokens, count);
}

/// `notify ...`: puts a notice in the shell's bottom bar, lists the kept
/// ones or forgets them.
fn notify_command(token_buf: &[&[char]], token_count: usize) {
    use crate::ui::shell::ShellNoticeKindV1;
    const USAGE: &str = "[info|ok|warn] <text...>\nnotify list\nnotify clear";
    let tokens = &token_buf[..token_count.min(token_buf.len())];
    let mut word = [0u8; 24];
    let first = tokens
        .get(1)
        .and_then(|tok| crate::ui::shell::shell_word(tok, &mut word));
    match (first, tokens.len()) {
        (_, 0 | 1) => misused("notify", USAGE),
        (Some("clear"), 2) => crate::ui::shell_feed::clear_notices(),
        (Some("list"), 2) => {
            let now_ms = crate::orchestrator::monotonic_ms();
            let kept = crate::ui::shell_feed::notices();
            if kept.as_slice().is_empty() {
                framebuffer::write_str("（残っている通知はありません）\n");
            }
            for notice in kept.as_slice() {
                framebuffer::write_str(notice.kind.name());
                framebuffer::write_str("  ");
                write_dec_u32(
                    (now_ms.saturating_sub(notice.at_ms) / 1000).min(u32::MAX as u64) as u32,
                );
                framebuffer::write_str(" 秒前  ");
                framebuffer::write_str(notice.text.as_str());
                framebuffer::write_str("\n");
            }
        }
        _ => {
            let kind = first.and_then(ShellNoticeKindV1::from_name);
            let from = if kind.is_some() { 2 } else { 1 };
            let mut text = alloc::string::String::new();
            for (at, tok) in tokens.iter().enumerate().skip(from) {
                if at > from {
                    text.push(' ');
                }
                text.extend(tok.iter());
            }
            if text.trim().is_empty() {
                return misused("notify", USAGE);
            }
            crate::ui::shell_feed::notify(kind.unwrap_or(ShellNoticeKindV1::Info), text.as_str());
        }
    }
}

/// `messages [n] [filter...]`: what happened since the start, oldest first;
/// with a number only the last so many, with words only those that have them
/// all. `messages show` opens them over the work area.
fn messages_command(token_buf: &[&[char]], token_count: usize) {
    use core::fmt::Write as _;
    let tokens = &token_buf[..token_count.min(token_buf.len())];
    let mut words = tokens.get(1..).unwrap_or(&[]);
    if words.len() == 1 && token_eq_ascii_ci(words[0], "show") {
        ui::shell_palette::toggle_messages();
        return;
    }
    let mut last = usize::MAX;
    if let Some(n) = words.first().and_then(|word| token_parse_usize(word)) {
        last = n;
        words = &words[1..];
    }
    let mut filter = alloc::string::String::new();
    for word in words {
        if !filter.is_empty() {
            filter.push(' ');
        }
        filter.extend(word.iter());
    }
    // Read whole first: what is written below must not wait for the record.
    let (lines, left_out, dropped) = crate::ui::shell::with_shell_messages(|messages| {
        let answers: alloc::vec::Vec<_> = messages
            .oldest()
            .filter(|message| crate::ui::shell::shell_message_answers(message, &filter))
            .copied()
            .collect();
        let from = answers.len().saturating_sub(last);
        (answers[from..].to_vec(), from, messages.dropped())
    });
    if dropped > 0 {
        let line = alloc::format!("（古い {dropped} 件は残っていません）\n");
        framebuffer::write_str(&line);
    }
    if left_out > 0 {
        let line = alloc::format!("（前に {left_out} 件）\n");
        framebuffer::write_str(&line);
    }
    if lines.is_empty() {
        framebuffer::write_str(if filter.is_empty() {
            "（起動してから知らせはありません）\n"
        } else {
            "（合う知らせはありません）\n"
        });
    }
    // Times since this boot: the counter runs on across `restart`.
    let base = crate::ui::startup_phase::boot_base_ms();
    for message in &lines {
        let at = crate::ui::startup_phase::since_boot_ms(message.at_ms, base) / 1000;
        let mut line = alloc::string::String::new();
        let _ = writeln!(
            line,
            "{:02}:{:02}:{:02}  {:<4}  {}",
            (at / 3600).min(99),
            at / 60 % 60,
            at % 60,
            message.kind.name(),
            message.text.as_str()
        );
        framebuffer::write_str(&line);
    }
}

/// `date`: the desktop's local date and time, and what does not follow it.
fn date_command() {
    let now_s = crate::ui::shell_feed::snapshot().wall_clock_s;
    let Some(text) =
        crate::ui::shell::shell_date_line(now_s, crate::ui::shell::shell_config().utc_offset_min)
    else {
        return fail("date", "この機械では時刻がわかりません");
    };
    framebuffer::write_str(&text);
    framebuffer::write_str(
        "\nデスクトップの時計の時刻です。棚のアプリとシェルも、開いたときの時計に合わせます。\n\
         ほかのプログラムは UTC のままです。夏時間には合わせません。\n\
         起動のときにホストから合わせます。shell clock <+HH:MM|jst|utc> で動かし、shell save で残します。\n",
    );
}

/// `ai`: what the Mac recorded about external AIs, as plain sentences. Reads
/// and shows; nothing here reaches the Mac.
fn ai_command(token_buf: &[&[char]], token_count: usize) {
    use crate::runtime::tasks::host_view;
    if token_count == 1 {
        for line in crate::ui::shell::shell_mac_lines(&host_view::shell_view()) {
            framebuffer::write_str(line.as_str());
            framebuffer::write_str("\n");
        }
        return;
    }
    let word = |name: &str| token_count == 2 && token_eq(token_buf[1], name);
    if word("open") {
        if !crate::ui::shell_palette::shows_mac() {
            crate::ui::shell_palette::toggle_mac();
        }
    } else if word("hide") {
        host_view::set_hidden(true);
        framebuffer::write_str("この起動では、Macの印を出しません。戻すには ai show。\n");
    } else if word("show") {
        host_view::set_hidden(false);
        framebuffer::write_str("Macの印を出します。\n");
    } else {
        misused("ai", "[open|hide|show]");
    }
}

fn dispatch_system_ui_commands(c0: &[char], token_buf: &[&[char]], token_count: usize) -> bool {
    if token_eq(c0, "task") {
        if token_count == 1 {
            ui::shell_palette::show(ui::shell::ShellViewV1::Task);
        } else {
            misused("task", "");
        }
        return true;
    }
    if token_eq(c0, "shell") {
        shell_composition_command(token_buf, token_count);
        return true;
    }

    if token_eq(c0, "notify") {
        notify_command(token_buf, token_count);
        return true;
    }

    if token_eq(c0, "messages") {
        messages_command(token_buf, token_count);
        return true;
    }

    if token_eq(c0, "shot") {
        let words: Vec<String> = token_buf[1..token_count]
            .iter()
            .map(|word| word.iter().collect())
            .collect();
        match crate::runtime::picture_core::asked(words.iter().map(String::as_str)) {
            Some(asked) => {
                if !crate::runtime::picture::take(asked.window, asked.after_s * 1000) {
                    fail("shot", "前の写しを残している途中です");
                }
            }
            None => misused("shot", "[window] [秒（1〜60）]"),
        }
        return true;
    }

    if token_eq(c0, "date") {
        date_command();
        return true;
    }

    // The kernel keeps its log to itself on this machine: there is no call
    // that reads it. What can be read is what DisplayOS was told, and reading
    // it neither changes where output goes nor drops any of it.
    #[cfg(target_arch = "aarch64")]
    if token_eq(c0, "dmesg") {
        framebuffer::write_str(
            "この機械ではカーネルの記録を読めないので、デスクトップの知らせを出します。\n",
        );
        messages_command(token_buf, token_count);
        return true;
    }

    if token_eq(c0, "ai") {
        ai_command(token_buf, token_count);
        return true;
    }

    if token_eq(c0, "theme") {
        // With the desktop shown, `theme` names one of the shell's themes:
        // the text console's colors below would paint over the desktop.
        if crate::ui::shell_feed::shell_active() {
            let preset = if token_count == 2 {
                crate::ui::shell::console_theme_alias(token_buf[1])
            } else {
                None
            };
            let Some(preset) = preset else {
                misused(
                    "theme",
                    "<dark|light|modern>   （デスクトップでは shell theme <name>、shell themes）",
                );
                return true;
            };
            let shell: alloc::vec::Vec<char> = "shell".chars().collect();
            let theme: alloc::vec::Vec<char> = "theme".chars().collect();
            let name: alloc::vec::Vec<char> = preset.chars().collect();
            shell_composition_command(&[&shell, &theme, &name], 3);
            return true;
        }
        if token_count >= 2 {
            // 2トークン目でテーマ指定
            let name = token_buf[1];
            let is_light = if token_eq_ascii_ci(name, "dark") {
                Some(false)
            } else if token_eq_ascii_ci(name, "light") {
                Some(true)
            } else {
                None
            };
            let eq_modern = token_eq_ascii_ci(name, "modern");
            if eq_modern {
                drivers::framebuffer::apply_theme_modern();
                drivers::framebuffer::hud_render();
                // プロンプト表示は Enter 処理側で統一
            } else {
                match is_light {
                    Some(v) => {
                        drivers::framebuffer::apply_theme(v);
                        drivers::framebuffer::hud_render();
                        // プロンプト表示は Enter 処理側で統一
                    }
                    None => misused("theme", "<dark|light|modern>"),
                }
            }
        } else {
            misused("theme", "<dark|light|modern>");
        }
        return true;
    }

    if token_eq(c0, "scene3d") || token_eq(c0, "space") {
        let usage = "<status|off|stack|carousel|cyberspace|toggle|reset>";
        let scene_name = if token_eq(c0, "space") {
            "space"
        } else {
            "scene3d"
        };
        if token_count < 2 || token_eq_ascii_ci(token_buf[1], "status") {
            let mode = ui::gpu::scene3d::selected_scene_mode();
            framebuffer::write_str("[scene3d] mode=");
            framebuffer::write_str(mode.as_str());
            framebuffer::write_str(if ui::gpu::scene3d::scene_mode_override_active() {
                " override=runtime\n"
            } else {
                " override=compile-default\n"
            });
            return true;
        }

        let next = if token_eq_ascii_ci(token_buf[1], "toggle") {
            ui::gpu::scene3d::cycle_scene_mode()
        } else if token_eq_ascii_ci(token_buf[1], "reset") {
            ui::gpu::scene3d::clear_scene_mode_override();
            ui::gpu::scene3d::selected_scene_mode()
        } else {
            let Some(mode_token) = token_to_string::<32>(token_buf[1]) else {
                misused(scene_name, usage);
                return true;
            };
            let Some(mode) = ui::gpu::scene3d::parse_scene_mode(mode_token.as_str()) else {
                misused(scene_name, usage);
                return true;
            };
            ui::gpu::scene3d::set_scene_mode(mode);
            mode
        };

        crate::serial_println!(
            "[GUI][GPU] scene3d runtime mode={} override={} source=shell",
            next.as_str(),
            ui::gpu::scene3d::scene_mode_override_active() as u8
        );
        framebuffer::write_str("[scene3d] mode=");
        framebuffer::write_str(next.as_str());
        framebuffer::write_str("\n");
        ui::compositor::force_full_next_tag("scene3d-runtime-switch");
        ui::compositor::mark_dirty();
        ui_runtime::request_render(RenderRequest::force_full("scene3d-runtime-switch"));
        ui::compositor::draw_all();
        return true;
    }

    if token_eq(c0, "term") {
        if token_count >= 2 && token_eq_ascii_ci(token_buf[1], "nerd") {
            let current = crate::ui::terminal::nerd_font_mode();
            let mut next: Option<bool> = None;
            if token_count >= 3 {
                if token_eq_ascii_ci(token_buf[2], "on") {
                    next = Some(true);
                } else if token_eq_ascii_ci(token_buf[2], "off") {
                    next = Some(false);
                } else if token_eq_ascii_ci(token_buf[2], "toggle") {
                    next = Some(!current);
                } else if token_eq_ascii_ci(token_buf[2], "status") {
                    next = None;
                } else {
                    misused("term", "nerd <on|off|toggle|status>");
                    return true;
                }
            }
            if let Some(enabled) = next {
                crate::ui::terminal::set_nerd_font_mode(enabled);
                ui::compositor::mark_dirty();
                ui_runtime::request_render(RenderRequest::dirty("term-nerd"));
            }
            framebuffer::write_str("[term] nerd-font=");
            framebuffer::write_str(if crate::ui::terminal::nerd_font_mode() {
                "on\n"
            } else {
                "off\n"
            });
            return true;
        }
        // Another terminal, in a window of its own; it takes the keyboard.
        if token_count == 2 && token_eq_ascii_ci(token_buf[1], "new") {
            if !crate::shell::terminal_sessions::open_terminal() {
                fail("term", "これ以上端末を開けません");
            }
            return true;
        }
        misused("term", "new | term nerd <on|off|toggle|status>");
        return true;
    }

    false
}
