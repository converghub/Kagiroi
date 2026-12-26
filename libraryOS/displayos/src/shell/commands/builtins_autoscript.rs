fn power_suspend_soft() {
    let was = POWER_SUSPENDED.swap(true, AtomicOrdering::SeqCst);
    if !was {
        crate::serial_println!("[SHELL] power suspend (soft)");
        framebuffer::write_str("[power] soft suspend (no hw)\n");
    } else {
        framebuffer::write_str("[power] already suspended\n");
    }
}

fn power_resume_soft() {
    let was = POWER_SUSPENDED.swap(false, AtomicOrdering::SeqCst);
    if was {
        crate::serial_println!("[SHELL] power resume (soft)");
        framebuffer::write_str("[power] resume\n");
    } else {
        framebuffer::write_str("[power] already running\n");
    }
}

fn power_status() {
    let active = POWER_SUSPENDED.load(AtomicOrdering::Acquire);
    framebuffer::write_str("[power] suspended=");
    framebuffer::write_str(if active { "on\n" } else { "off\n" });
}

pub(crate) fn print_prompt() {
    if crate::runtime::run_job::owns_display() {
        return;
    }
    // Begin a new edit session at the current terminal output position
    with_prompt(|prompt| {
        crate::ui::terminal::surface_begin_edit(prompt);
        crate::ui::terminal::surface_draw_input(prompt, &['\0'; 0], 0);
    });
}

/// The active terminal's prompt: the shell's, or while a program runs in it
/// what that program last wrote and did not end. The shell's says how the
/// command before it went, once its block has ended.
fn with_prompt<T>(f: impl FnOnce(&ui::terminal::Prompt) -> T) -> T {
    match crate::runtime::run_job::prompt() {
        Some(prompt) => f(&ui::terminal::Prompt::plain(&prompt)),
        None => {
            end_running_block();
            let chosen = ui::shell::shell_config().prompt;
            let folder = crate::shell::shell_line::shown(&crate::runtime::run_job::folder());
            let style = ui::terminal::PromptStyle {
                name: chosen.name.as_str(),
                arrow: chosen.arrow.as_str(),
                status: chosen.status,
                time: chosen.time,
                folder: folder.as_deref(),
            };
            f(&ui::terminal::Prompt::shell(
                &style,
                ui::terminal::surface_last_block(),
            ))
        }
    }
}

/// The exit status the shell gave the line it ran last, for that command's
/// block: what its command ended with (`shell::outcome`).
static BLOCK_STATUS: crate::util::sync::Mutex<Option<i32>> = crate::util::sync::Mutex::new(None);

/// What the line being run ended with so far: `None` until a branch notes
/// something other than success.
static LINE_OUTCOME: crate::util::sync::Mutex<Option<Outcome>> =
    crate::util::sync::Mutex::new(None);

/// The line being run ends with `outcome`, unless it noted a worse one.
pub(crate) fn note_outcome(outcome: Outcome) {
    let mut held = LINE_OUTCOME.lock();
    *held = Some(held.map_or(outcome, |was| was.and(outcome)));
}

/// `<command>: <what>`: the command could not do what was asked.
pub(crate) fn fail(command: &str, what: &str) {
    framebuffer::write_str(&crate::shell::outcome::failure(command, what));
    note_outcome(Outcome::Failed);
}

/// A diagnostic command's line that says it could not, in the words tools
/// and runbooks know (`[net] tcp connect timeout`): written as it is, and
/// the line failed.
pub(crate) fn fail_said(line: &str) {
    framebuffer::write_str(line);
    note_outcome(Outcome::Failed);
}

/// The command was used the wrong way: says so, and how it is used (`form`
/// is what stands behind its name).
pub(crate) fn misused(command: &str, form: &str) {
    misused_because(command, crate::shell::outcome::MISUSED, form);
}

/// `misused` with what exactly was wrong.
pub(crate) fn misused_because(command: &str, what: &str, form: &str) {
    framebuffer::write_str(&crate::shell::outcome::misuse(command, what, form));
    note_outcome(Outcome::Misused);
}

/// The command goes on after the line returns: its end is not the shell's
/// to say now.
pub(crate) fn goes_on() {
    note_outcome(Outcome::Later);
}

/// Runs a command line and gives its block the exit status of what it
/// ended with: 0 unless a branch noted otherwise, and none while it goes on.
fn run_line_for_its_status(run: impl FnOnce()) {
    *LINE_OUTCOME.lock() = None;
    run();
    let outcome = LINE_OUTCOME.lock().take().unwrap_or(Outcome::Done);
    *BLOCK_STATUS.lock() = outcome.status();
}

/// The shell's prompt is back in the active terminal: the command entered
/// there last has ended. Its status is the one its job ended with, or the
/// one the shell gave the line, when either is known.
fn end_running_block() {
    let job = crate::runtime::run_job::take_ended_status(crate::runtime::launch_report::origin());
    let given = BLOCK_STATUS.lock().take();
    let status = match job {
        Some(status) => status,
        None => given,
    };
    ui::terminal::surface_end_block(status, crate::orchestrator::monotonic_ms());
}

/// Draws the edit line at the output position, after it was taken away for
/// output that arrived meanwhile.
pub(crate) fn draw_line_again(line: &[char], cursor: usize) {
    if crate::runtime::run_job::owns_display() {
        return;
    }
    redraw_line_now(line, cursor);
    ui_runtime::request_render(RenderRequest::dirty("late-output"));
}

/// Enter while a program runs in the active terminal: the line goes to the
/// program. False when there is none, and then nothing was done.
pub(crate) fn submit_line_to_program(
    line_buf: &[char],
    line_len: &mut usize,
    cursor: &mut usize,
) -> bool {
    let text: String = line_buf[..(*line_len).min(line_buf.len())].iter().collect();
    let Some(sent) = crate::runtime::run_job::line(&text) else {
        return false;
    };
    ui::terminal::surface_withdraw_edit();
    match sent {
        // The row as it stood: what the program wrote of it, then the line.
        Ok(before) => {
            crate::pty::write_output(&before);
            crate::pty::write_output(text.as_bytes());
            crate::pty::write_output(b"\n");
        }
        Err(why) => {
            crate::pty::write_output(b"[");
            crate::pty::write_output(why.as_bytes());
            crate::pty::write_output(b"]\n");
        }
    }
    ui::terminal::surface_drain_and_render();
    *line_len = 0;
    *cursor = 0;
    print_prompt();
    ui::compositor::mark_dirty();
    ui_runtime::request_render(RenderRequest::dirty("program-line"));
    true
}

/// What the logs say in place of a line, when it holds text that is not
/// to be kept: the line itself, or any command of it after a `;`, `&&` or
/// `||` (`shell::chain`).
pub(crate) fn shell_command_redaction_text(raw: &[char]) -> Option<&'static str> {
    if let Some(text) = one_command_redaction_text(raw) {
        return Some(text);
    }
    let pieces = crate::shell::chain::pieces(raw);
    if pieces.len() < 2 {
        return None;
    }
    pieces
        .into_iter()
        .find_map(|(_, range)| one_command_redaction_text(&raw[range]))
}

/// `line` with its first word put in place of what the user's alias of
/// that name stands for (`ui::shell::aliases`). `None` when it names no
/// alias; the lines whose exact words are checked elsewhere are never
/// read for one.
pub(crate) fn alias_expanded(line: &[char]) -> Option<alloc::vec::Vec<char>> {
    if official_codex_collaboration_command(line) || guest_codex_auth_arm_command(line) {
        return None;
    }
    ui::shell::shell_alias_expanded(&ui::shell::shell_config().aliases, line)
}

/// Whether a line has its own admission and redaction before any deferred
/// text queue: the line itself, or what its alias stands for.
pub(crate) fn has_own_admission(line: &[char]) -> bool {
    let own = |line: &[char]| {
        guest_codex_auth_arm_command(line)
            || persistence_command(line).is_some()
            || note_line(line).is_some()
    };
    own(line) || alias_expanded(line).is_some_and(|expanded| own(&expanded))
}

/// `plain_redaction_text` of the line, or of what its alias stands for.
fn one_command_redaction_text(raw: &[char]) -> Option<&'static str> {
    plain_redaction_text(raw)
        .or_else(|| alias_expanded(raw).and_then(|line| plain_redaction_text(&line)))
}

#[inline]
fn plain_redaction_text(raw: &[char]) -> Option<&'static str> {
    if let Some(text) = withheld_text(raw) {
        Some(text)
    } else if command_rest(raw, "tool").is_some() || command_rest(raw, "service").is_some() {
        Some("[service job arguments redacted]")
    } else if persistence_command(raw).is_some() {
        Some("[storage file arguments redacted]")
    } else if note_line(raw).is_some() {
        Some("[note arguments redacted]")
    } else {
        None
    }
}

/// Whether the end of what a command does comes later from another
/// program, with no job of this terminal to wait for: a `note` request and
/// `storage persist-*`. A `&&` or `||` cannot follow one.
fn answers_later(line: &[char]) -> bool {
    let later = |line: &[char]| {
        matches!(note_line(line), Some(NoteLine::Do(_))) || persistence_command(line).is_some()
    };
    later(line) || alias_expanded(line).is_some_and(|expanded| later(&expanded))
}

/// Whether a word that is no command names a program for the system's shell:
/// one of the image or a path. A program with a window has its own way to
/// start, and so has one that is given a way out to the network, which is
/// looked for in what the runner is started with.
pub(crate) fn the_shell_may_start(word: &str) -> bool {
    use crate::shell::program_catalog::{app_of, find_program};
    match find_program(word) {
        Some(program) => {
            app_of(&program.path).is_none()
                && libos_common::app_net_grant::row_for_run(&program.path).is_none()
        }
        None => word.contains('/'),
    }
}

/// A line read for its commands joined by `;`, `&&` and `||`. The lines
/// whose exact words are checked elsewhere are one command whatever they
/// hold.
pub(crate) fn chain_of(line: &[char]) -> crate::shell::chain::Chain {
    if official_codex_collaboration_command(line) || guest_codex_auth_arm_command(line) {
        return crate::shell::chain::Chain::One;
    }
    // The system's shell takes a line of its own with all that joins it.
    if crate::shell::shell_line::takes_all(line, &the_shell_may_start) {
        return crate::shell::chain::Chain::One;
    }
    crate::shell::chain::chain(line, answers_later)
}

/// What the history keeps of the next line submitted instead of that line:
/// the whole line typed, when its first command runs alone, and nothing
/// for a command that follows it.
static HISTORY_INSTEAD: crate::util::sync::Mutex<Option<alloc::vec::Vec<char>>> =
    crate::util::sync::Mutex::new(None);

/// The next line submitted is kept in the history as `line` (empty: not
/// kept).
pub(crate) fn keep_in_history_instead(line: alloc::vec::Vec<char>) {
    *HISTORY_INSTEAD.lock() = Some(line);
}

/// Whether a line may be kept: in the history, and as text a kill key took.
#[inline]
pub(crate) fn shell_command_history_allowed(raw: &[char]) -> bool {
    shell_command_redaction_text(raw).is_none()
}

#[inline]
fn line_signature(line: &[char], cursor: usize) -> u64 {
    // 軽量シグネチャ: 同一行の連続再要求を抑制するための近似ハッシュ。
    let mut h = 0xcbf2_9ce4_8422_2325u64 ^ (cursor as u64);
    h ^= (line.len() as u64) << 32;
    for &ch in line.iter() {
        h ^= ch as u32 as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3u64);
    }
    h
}

pub(crate) fn redraw_line(line: &[char], cursor: usize) {
    if crate::runtime::run_job::owns_display() {
        return;
    }
    static LAST_SIG: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
    static LAST_REQ_MS: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

    let sig = line_signature(line, cursor);
    let now_ms = crate::orchestrator::monotonic_ms();
    let last_sig = LAST_SIG.load(core::sync::atomic::Ordering::Relaxed);
    let last_ms = LAST_REQ_MS.load(core::sync::atomic::Ordering::Relaxed);
    let changed = sig != last_sig;
    // 無入力時の定期再要求は頻度を落とし、不要な全面 present を抑制する。
    let stale = last_ms == 0 || now_ms.wrapping_sub(last_ms) >= 5_000;

    if changed || stale {
        redraw_line_now(line, cursor);
        LAST_SIG.store(sig, core::sync::atomic::Ordering::Relaxed);
        LAST_REQ_MS.store(now_ms, core::sync::atomic::Ordering::Relaxed);
        ui_runtime::request_render(RenderRequest::dirty("redraw-line"));
    } else {
        redraw_line_overlay_now(line, cursor);
    }
}

/// Draw prompt/input buffer onto terminal surface without toggling compositor dirty.
/// Use this only when already inside an active compositor draw pass.
pub(crate) fn redraw_line_overlay_now(line: &[char], cursor: usize) {
    if crate::runtime::run_job::owns_display() {
        return;
    }
    let presentation = shell_presentation_line(line);
    let rendered = presentation.as_slice();
    with_prompt(|prompt| {
        crate::ui::terminal::surface_draw_input(prompt, rendered, cursor.min(rendered.len()));
    });
}

pub(crate) fn redraw_line_now(line: &[char], cursor: usize) {
    redraw_line_overlay_now(line, cursor);
    ui::compositor::mark_dirty();
}

pub(crate) fn submit_shell_command_line(
    line_buf: &mut [char],
    line_len: &mut usize,
    cursor: &mut usize,
    prompt_drawn: &mut bool,
    edits: &mut crate::shell::line_edit::LineEdits,
    dispatch: impl FnOnce(&[char], ShellSubmitMeta),
) {
    if *line_len > line_buf.len() {
        *line_len = line_buf.len();
    }
    if *cursor > *line_len {
        *cursor = *line_len;
    }
    let enter_sample = KEY_ENTER_LOG_COUNT.fetch_add(1, AtomicOrdering::Relaxed);
    if crate::SHELL_TRACE_ENABLED && should_log_loop_sample(enter_sample, KEY_EVENT_LOG_LIMIT) {
        crate::serial_println!("[FSDBG] key_enter idx={}", enter_sample + 1);
    }
    ui::terminal::erase_caret_now();
    if line_buf[..*line_len].iter().any(|ch| !ch.is_whitespace()) {
        // The line just committed heads the command's block.
        *BLOCK_STATUS.lock() = None;
        ui::terminal::surface_begin_block(
            crate::orchestrator::monotonic_ms(),
            &line_buf[..*line_len],
        );
    }
    framebuffer::write_char('\n');
    let line_slice = &line_buf[0..*line_len];
    let redaction_text = shell_command_redaction_text(line_slice);
    let privacy_redacted = redaction_text.is_some();
    // The line as entered, for the history: what the command does may
    // change the line before it is kept. A command of a line of several is
    // kept as that whole line, once.
    let instead = HISTORY_INSTEAD.lock().take();
    let kept = instead.as_deref().unwrap_or(line_slice);
    let history_allowed = !kept.is_empty() && shell_command_history_allowed(kept);
    // A command that follows another keeps what Ctrl+Y has unless it is
    // text not to be kept itself.
    let keep_killed =
        history_allowed || (kept.is_empty() && shell_command_history_allowed(line_slice));
    let entered: alloc::vec::Vec<char> = if history_allowed {
        kept.to_vec()
    } else {
        alloc::vec::Vec::new()
    };
    let gate_unlocked = gate_is_open();
    let bootstrap_pending = storage_bootstrap_flag();
    let (ctx_phase, ctx_pending_seq) = {
        if let Some(ctx) = STORAGE_BOOTSTRAP_CTX.try_lock() {
            (ctx.phase, ctx.pending_seq_value())
        } else {
            if crate::SHELL_TRACE_ENABLED {
                crate::serial_println!("[FSDBG] submit_shell_command_line ctx lock busy");
            }
            (StorageBootstrapPhase::Idle, 0)
        }
    };
    let deferred_len_snapshot = {
        let queue = DEFERRED_COMMAND_QUEUE.lock();
        queue.len()
    };
    let enter_backlog_len = {
        let queue = ENTER_BACKLOG_QUEUE.lock();
        queue.len()
    };
    let submit_seq = SHELL_ENTER_SEQ.fetch_add(1, AtomicOrdering::Relaxed) + 1;
    let ring_snapshot = drivers::keyboard::ring_backlog_snapshot();
    let key_backlog = ring_snapshot.pending;
    let tsc_submit = read_tsc();
    let submit_meta = ShellSubmitMeta {
        line_seq: submit_seq,
        gate_unlocked,
        bootstrap_phase: ctx_phase,
        bootstrap_pending,
        pending_seq: ctx_pending_seq,
        deferred_len: deferred_len_snapshot,
        enter_backlog_len,
        key_backlog,
        line_len: line_slice.len(),
        tsc_enter: tsc_submit,
        ring_read: ring_snapshot.read,
        ring_write: ring_snapshot.write,
        ring_bound: ring_snapshot.bound,
    };
    shell_storage_log("shell_enter_submit", |log| {
        log.dec("line_seq", submit_seq);
        log.dec("len", line_slice.len() as u64);
        log.bool_flag("gate_unlocked", gate_unlocked);
        log.bool_flag("bootstrap_pending", bootstrap_pending);
        log.bool_flag("enter_bypass", enter_backlog_bypass_enabled());
        log.phase(storage_bootstrap_phase_label(ctx_phase));
        log.seq(ctx_pending_seq);
        log.dec("deferred_len", deferred_len_snapshot as u64);
        log.dec("enter_len", enter_backlog_len as u64);
        log.dec("key_backlog", key_backlog as u64);
        log.hex("tsc", tsc_submit);
        log.hex("ring_read", ring_snapshot.read as u64);
        log.hex("ring_write", ring_snapshot.write as u64);
        log.bool_flag("ring_bound", ring_snapshot.bound);
    });
    if crate::SHELL_TRACE_ENABLED
        && should_log_loop_sample(submit_seq as usize, KEY_EVENT_LOG_LIMIT)
    {
        if privacy_redacted {
            crate::serial_println!(
                "[FSDBG] shell enter line seq={} len={} text=\"{}\"",
                submit_seq,
                line_slice.len(),
                redaction_text.unwrap_or(OFFICIAL_CODEX_COLLABORATION_REDACTED)
            );
        } else {
            let preview: String = line_slice.iter().collect();
            crate::serial_println!(
                "[FSDBG] shell enter line seq={} len={} text=\"{}\"",
                submit_seq,
                line_slice.len(),
                preview
            );
            let mut hex = String::new();
            for ch in line_slice {
                let _ = core::fmt::Write::write_fmt(&mut hex, format_args!("{:02x} ", *ch as u32));
            }
            crate::serial_println!(
                "[FSDBG] shell enter hex seq={} bytes=\"{}\"",
                submit_seq,
                hex.trim_end()
            );
        }
    }
    if crate::SHELL_TRACE_ENABLED && !line_slice.is_empty() {
        if privacy_redacted {
            crate::serial_println!(
                "[FSDBG] shell enter line (all) seq={} len={} text=\"{}\"",
                submit_seq,
                line_slice.len(),
                redaction_text.unwrap_or(OFFICIAL_CODEX_COLLABORATION_REDACTED)
            );
        } else {
            let preview: String = line_slice.iter().collect();
            crate::serial_println!(
                "[FSDBG] shell enter line (all) seq={} len={} text=\"{}\"",
                submit_seq,
                line_slice.len(),
                preview
            );
            let mut hex = String::new();
            for ch in line_slice {
                let _ = core::fmt::Write::write_fmt(&mut hex, format_args!("{:02x} ", *ch as u32));
            }
            crate::serial_println!(
                "[FSDBG] shell enter hex (all) seq={} bytes=\"{}\"",
                submit_seq,
                hex.trim_end()
            );
        }
    }
    log_shell_input_state("enter_submit");
    if crate::SHELL_TRACE_ENABLED {
        crate::serial_println!(
            "[FSDBG] shell enter submit seq={} len={} gate={} bootstrap_pending={} phase={} deferred={} enter_len={} key_backlog={}",
            submit_seq,
            line_slice.len(),
            gate_unlocked as u8,
            bootstrap_pending as u8,
            storage_bootstrap_phase_label(ctx_phase),
            deferred_len_snapshot,
            enter_backlog_len,
            key_backlog
        );
    }
    dispatch(line_slice, submit_meta);
    // A line longer than an entry is not kept rather than cut: run again,
    // a cut line would be another command.
    // A line that cleared the history is not its first line.
    let cleared = crate::shell::history_store::take_cleared();
    if history_allowed && !cleared {
        let added = unsafe {
            let state = display_state_mut();
            state.hist_idx = -1;
            crate::shell::history_file::add(&mut state.history, &entered)
        };
        if added {
            crate::shell::history_store::changed();
        }
    }
    drain_output();
    ui::compositor::mark_dirty();
    ui::compositor::draw_all();
    *line_len = 0;
    *cursor = 0;
    // A text to be paged comes before the prompt.
    if !crate::shell_utils::pager_pending() {
        print_prompt();
        *prompt_drawn = true;
    }
    edits.forget_line(keep_killed);
}

#[cfg(feature = "auto-route-serial")]
pub(crate) const AUTO_ROUTE_SERIAL_CMD: [char; 7] = ['r', 'o', 'u', 't', 'e', ' ', '0'];

pub(crate) fn drive_auto_fence_commands() {
    codex_linux_compat_tick();
    if AUTO_FENCE_SCHEDULED.swap(true, AtomicOrdering::SeqCst) {
        return;
    }
    let force_route_serial = option_env!("KAGIROI_AUTO_FENCE_ROUTE")
        .map(|v| {
            let v = v.trim();
            v.eq_ignore_ascii_case("1")
                || v.eq_ignore_ascii_case("on")
                || v.eq_ignore_ascii_case("true")
                || v.eq_ignore_ascii_case("yes")
        })
        .unwrap_or(false);
    let hud_ring = drivers::framebuffer::hud_route_is_ring();
    let stdout_ready = stdout_ring::is_ready();
    if force_route_serial {
        let seq_route = SHELL_ENTER_SEQ.fetch_add(1, AtomicOrdering::Relaxed) + 1;
        shell_storage_log("auto_fence_route", |log| {
            log.dec("line_seq", seq_route);
            log.note("text", "route 0");
            log.bool_flag("force", force_route_serial);
            log.bool_flag("stdout_ready", stdout_ready);
            log.bool_flag("hud_ring", hud_ring);
        });
        // What `route 0` does, without typing it into the shell: the command
        // answers in the user's terminal, where "route: Serial" was the first
        // line of every session.
        let _ = kagiroi_rt::io::route_set(0);
        drivers::framebuffer::hud_set_route_ring(false);
        drivers::framebuffer::hud_render();
        crate::serial_println!("[SHELL] auto_fence route set: Serial");
    } else {
        if !hud_ring {
            drivers::framebuffer::hud_set_route_ring(true);
            let _ = kagiroi_rt::io::route_set(1);
            crate::serial_println!("[SHELL] auto_fence route restore: Ring");
        }
        crate::serial_println!(
            "[SHELL] auto_fence route skipped (stdout_ready={} hud_ring={} force=0)",
            stdout_ready as u8,
            hud_ring as u8
        );
    }

    // Storage bootstrap は DisplayOS で同期駆動せず、Orchestrator/StorageOS 側へ委譲する。
    let seq_ping = SHELL_ENTER_SEQ.fetch_add(1, AtomicOrdering::Relaxed) + 1;
    shell_storage_log("auto_fence_bootstrap", |log| {
        log.dec("line_seq", seq_ping);
        log.note("text", "storage bootstrap (delegated)");
    });
    crate::orchestrator::orchestrator_autobootstrap_storage(orchestrator::monotonic_ms());
}

pub(crate) fn complete_builtin(prefix: &[char]) -> Option<heapless::Vec<char, 256>> {
    let matches = crate::shell::completion::commands_like(prefix);
    crate::serial_println!(
        "[SHELL] completion prefix_len={} matches={} unique={}",
        prefix.len(),
        matches.len(),
        usize::from(matches.len() == 1)
    );
    match matches[..] {
        [only] => Some(only.chars().collect()),
        _ => None,
    }
}

/// Draws what was printed and is not in the terminal yet.
pub(crate) fn drain_output() {
    for _ in 0..32 {
        if !ui::terminal::surface_drain_and_render() {
            break;
        }
    }
}

/// The prompt, behind everything that was printed before it.
pub(crate) fn prompt_after_output() {
    drain_output();
    print_prompt();
}

/// Empties the terminal and draws the prompt on its first row. What was
/// printed before goes with it: drawn afterwards, the line feed behind the
/// entered line would push the prompt down by one.
pub(crate) fn clear_terminal() {
    drain_output();
    ui::terminal::surface_clear_all();
    print_prompt();
}

pub(crate) fn unlock_shell_commands(reason: &'static str) {
    let was_unlocked = gate_swap_bool(true);
    if !was_unlocked {
        crate::serial_println!("[SHELL] command gate unlocked reason={}", reason);
        shell_storage_log("shell_gate_unlock", |log| {
            log.note("reason", reason);
        });
        drivers::keyboard::request_keytrace(reason, 128);
        set_enter_backlog_bypass(true, reason);
    }
    // `_start` opens the command gate before storage starts, so the edge
    // above never marks the end of storage bootstrap; every caller here does.
    // Report it to OrchestratorOS (once per boot).
    orchestrator::record_runtime_unlock(reason);
    log_shell_command_gate_state(reason);
    drive_enter_backlog_commands(reason);
    replay_deferred_commands(reason);
    replay_enter_backlog_commands(reason);
}

fn handle_command_vec(cmd: &[char]) {
    handle_command_vec_with_meta(cmd, false, 0, DISPATCH_SOURCE_INTERNAL);
}
