fn token_eq(tok: &[char], lit: &str) -> bool {
    crate::shell::completion::word_is(tok, lit)
}

/// What `ansi check` found: whether the terminal kept the sample it wrote,
/// every character in its colors. Also on the serial log, as one line.
fn ansi_check_report() {
    use crate::ui::terminal::SampleCheck;
    let line = match ui::terminal::ansi_sample_check() {
        SampleCheck::Kept(cells) => {
            alloc::format!("ansi check: kept, {cells} cells each in its colors\n")
        }
        SampleCheck::NotFound => {
            alloc::string::String::from("ansi check: no sample on the terminal; run `ansi` first\n")
        }
        SampleCheck::Differs {
            line,
            col,
            want,
            got,
        } => alloc::format!(
            "ansi check: differs at line {line} column {col}: wanted {want:?}, the terminal has {got:?}\n"
        ),
    };
    crate::serial_println!("[TERM] {}", line.trim_end());
    // The report keeps its words, which the serial line has too; a sample
    // that is not kept is a failed check.
    if line.starts_with("ansi check: kept") {
        framebuffer::write_str(&line);
    } else {
        fail_said(&line);
    }
}

fn token_eq_ascii_ci(tok: &[char], lit: &str) -> bool {
    crate::shell::completion::word_is_ascii_ci(tok, lit)
}

fn orch_mutation_subcommand(tok: &[char]) -> bool {
    token_eq(tok, "reload")
        || token_eq(tok, "update")
        || token_eq(tok, "simulate")
        || token_eq(tok, "fail")
        || token_eq(tok, "recovery")
        || token_eq(tok, "recover-done")
        || token_eq(tok, "recovery-complete")
}

fn klog2_command_hash(cmd: &[char]) -> u64 {
    #[cfg(all(
        feature = "resident-images",
        target_arch = "aarch64",
        target_os = "none"
    ))]
    if libos_common::resident::executing() == 2 {
        return command_hash::hash::<true>(cmd);
    }
    command_hash::hash::<false>(cmd)
}

fn klog2_shell_effect_code(token: &[char]) -> u32 {
    (klog2_command_hash(token) & 0xffff_ffff) as u32
}

const SHELL_TOKEN_CAPACITY: usize = 32;

fn guest_codex_auth_lower_hex_nibble_v1(ch: char) -> Option<u8> {
    match ch {
        '0'..='9' => Some(ch as u8 - b'0'),
        'a'..='f' => Some(ch as u8 - b'a' + 10),
        _ => None,
    }
}

fn guest_codex_auth_decode_nonzero_hex_v1<const N: usize>(token: &[char]) -> Option<[u8; N]> {
    if token.len() != N.checked_mul(2)? {
        return None;
    }
    let mut output = [0u8; N];
    for (index, byte) in output.iter_mut().enumerate() {
        let high = guest_codex_auth_lower_hex_nibble_v1(token[index * 2])?;
        let low = guest_codex_auth_lower_hex_nibble_v1(token[index * 2 + 1])?;
        *byte = (high << 4) | low;
    }
    output.iter().any(|byte| *byte != 0).then_some(output)
}

fn parse_guest_codex_auth_arm_tokens_v1(
    tokens: &[&[char]],
) -> Option<crate::runtime::tasks::GuestCodexAuthProjectionExpectedBindingsV1> {
    if tokens.len() != 10 || !token_eq(tokens[0], GUEST_CODEX_AUTH_ARM_COMMAND_V1) {
        return None;
    }
    Some(
        crate::runtime::tasks::GuestCodexAuthProjectionExpectedBindingsV1 {
            run_id: guest_codex_auth_decode_nonzero_hex_v1(tokens[1])?,
            source_generation: guest_codex_auth_decode_nonzero_hex_v1(tokens[2])?,
            challenge: guest_codex_auth_decode_nonzero_hex_v1(tokens[3])?,
            task_id: guest_codex_auth_decode_nonzero_hex_v1(tokens[4])?,
            turn_one_nonce: guest_codex_auth_decode_nonzero_hex_v1(tokens[5])?,
            qemu_start_digest: guest_codex_auth_decode_nonzero_hex_v1(tokens[6])?,
            endpoint_digest: guest_codex_auth_decode_nonzero_hex_v1(tokens[7])?,
            projection_id: guest_codex_auth_decode_nonzero_hex_v1(tokens[8])?,
            auth_metadata_digest: guest_codex_auth_decode_nonzero_hex_v1(tokens[9])?,
        },
    )
}

include!("dispatch_helpers/network_commands.rs");
include!("dispatch_helpers/proc_surface_commands.rs");
include!("dispatch_helpers/run_command.rs");
include!("dispatch_helpers/spawn_import_commands.rs");
include!("dispatch_helpers/system_ui_commands.rs");
include!("dispatch_helpers/ime_commands.rs");

fn trim_persistence_separator(line: &[char]) -> &[char] {
    let start = line
        .iter()
        .take_while(|ch| matches!(ch, ' ' | '\t'))
        .count();
    &line[start..]
}

fn split_persistence_word(line: &[char]) -> (&[char], &[char]) {
    let line = trim_persistence_separator(line);
    let split = line
        .iter()
        .position(|ch| matches!(ch, ' ' | '\t'))
        .unwrap_or(line.len());
    line.split_at(split)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum PersistenceAction {
    Write,
    Read,
    Copy,
    Verify,
}

pub(crate) fn persistence_command(line: &[char]) -> Option<(PersistenceAction, &[char])> {
    use PersistenceAction::*;
    let (root, rest) = split_persistence_word(line);
    if !root.iter().copied().eq("storage".chars()) {
        return None;
    }
    let (command, args) = split_persistence_word(rest);
    if command.iter().copied().eq("persist-write".chars()) {
        Some((Write, args))
    } else if command.iter().copied().eq("persist-read".chars()) {
        Some((Read, args))
    } else if command.iter().copied().eq("build-copy".chars()) {
        Some((Copy, args))
    } else if command.iter().copied().eq("build-verify".chars()) {
        Some((Verify, args))
    } else {
        None
    }
}

fn dispatch_persistence_command(action: PersistenceAction, args: &[char]) {
    use PersistenceAction::*;
    let save = matches!(action, Write | Copy);
    let build = matches!(action, Copy | Verify);
    let (name, content) = split_persistence_word(args);
    let content = trim_persistence_separator(content);
    if name.is_empty() || save == content.is_empty() {
        misused(
            "storage",
            match action {
                Copy => "build-copy <volume> <sha256>",
                Verify => "build-verify <volume>",
                Write => "persist-write <name> <text...>",
                Read => "persist-read <name>",
            },
        );
        return;
    }
    let name: String = name.iter().collect();
    let text: String = content.iter().collect();
    let content = save.then_some(text.as_str());
    let result = if build {
        crate::storage::persistence::submit_build_volume(&name, content)
    } else {
        crate::storage::persistence::submit_command(&name, content)
    };
    match result {
        // The answer comes later, from StorageOS.
        Ok(()) => {
            framebuffer::write_str("[storage] request queued\n");
            goes_on();
        }
        Err(error) => fail("storage", &alloc::format!("要求を出せません（{error:?}）")),
    }
}

fn dispatch_note_command(line: NoteLine) {
    use crate::storage::documents;
    let job = match line {
        NoteLine::Do(job) => job,
        NoteLine::Open(title) => return crate::ui::memo::open(title.as_deref()),
        NoteLine::AskPurge => {
            let question =
                documents::with_index(|index| note_commands::note_purge_question(Some(index)));
            let question = question.unwrap_or_else(|| note_commands::note_purge_question(None));
            return framebuffer::write_str(&question);
        }
        NoteLine::Usage => return misused("note", note_commands::NOTE_FORMS),
    };
    // The answer comes later, when another terminal may have the keyboard.
    let asker = documents::Asker::Terminal(crate::ui::terminal::active_session() as u8);
    match documents::request(asker, job) {
        Ok(()) => goes_on(),
        Err(why) => fail("note", why.words()),
    }
}

/// Runs a command line; its block gets the exit status of what it ended
/// with (`run_line_for_its_status`).
pub(crate) fn handle_command_vec_with_meta(
    cmd: &[char],
    bypass_gate: bool,
    line_seq: u64,
    source: u8,
) {
    run_line_for_its_status(|| dispatch_line(cmd, bypass_gate, line_seq, source));
}

fn dispatch_line(cmd: &[char], bypass_gate: bool, line_seq: u64, source: u8) {
    // A line of several commands the prompt could not cut: nothing runs.
    if let crate::shell::chain::Chain::Refused(why) = chain_of(cmd) {
        framebuffer::write_str(&why);
        note_outcome(Outcome::Misused);
        return;
    }
    // The user's alias of the first word, once (`ui::shell::aliases`).
    let expanded = alias_expanded(cmd);
    let cmd: &[char] = expanded.as_deref().unwrap_or(cmd);
    if let Some((action, args)) = persistence_command(cmd) {
        dispatch_persistence_command(action, args);
        return;
    }
    if let Some(line) = note_line(cmd) {
        dispatch_note_command(line);
        return;
    }
    if dispatch_program_command(cmd) {
        return;
    }
    // dispatch_seq/source を先にセットし、後続のストレージログで参照可能にする
    LAST_SHELL_DISPATCH_SEQ.store(line_seq, AtomicOrdering::Release);
    LAST_SHELL_DISPATCH_SOURCE.store(source, AtomicOrdering::Release);
    let sample = HANDLE_COMMAND_LOG_COUNT.fetch_add(1, AtomicOrdering::Relaxed);
    let dispatch_seq = LAST_SHELL_DISPATCH_SEQ.load(AtomicOrdering::Acquire);
    let dispatch_source = LAST_SHELL_DISPATCH_SOURCE.load(AtomicOrdering::Acquire);
    let redaction_text = shell_command_redaction_text(cmd);
    let collaboration_envelope = redaction_text.is_some();
    if crate::SHELL_TRACE_ENABLED && sample < 64 {
        if collaboration_envelope {
            crate::serial_println!(
                "[FSDBG] handle_command_vec iter={} len={} command={} line_seq={} source={}",
                sample + 1,
                cmd.len(),
                redaction_text.unwrap_or(OFFICIAL_CODEX_COLLABORATION_REDACTED),
                dispatch_seq,
                dispatch_source
            );
        } else {
            let first = cmd.first().copied().unwrap_or('\0') as u32;
            crate::serial_println!(
                "[FSDBG] handle_command_vec iter={} len={} first_char=0x{:02x} line_seq={} source={}",
                sample + 1,
                cmd.len(),
                first,
                dispatch_seq,
                dispatch_source
            );
        }
    }
    if crate::SHELL_TRACE_ENABLED {
        if collaboration_envelope {
            crate::serial_println!(
                "[FSDBG] shell command raw=\"{}\"",
                redaction_text.unwrap_or(OFFICIAL_CODEX_COLLABORATION_REDACTED)
            );
        } else {
            crate::serial_print!("[FSDBG] shell command raw=\"");
            for ch in cmd.iter() {
                crate::serial_print!("{}", ch);
            }
            crate::serial_println!("\"");
        }
    }
    if cmd.is_empty() {
        if crate::SHELL_TRACE_ENABLED {
            crate::serial_println!(
                "[FSDBG] handle_command_vec empty_line line_seq={} source={}",
                dispatch_seq,
                dispatch_source
            );
        }
        shell_storage_log("shell_command_empty", |log| {
            log.dec("line_seq", dispatch_seq);
            log.dec("dispatch_source", dispatch_source as u64);
            log.bool_flag("bypass", bypass_gate);
        });
        return;
    }
    let cmd_text: String = if let Some(redacted) = redaction_text {
        String::from(redacted)
    } else {
        cmd.iter().collect()
    };
    if crate::SHELL_TRACE_ENABLED {
        if collaboration_envelope {
            crate::serial_println!(
                "[FSDBG] shell command ascii len={} text=\"{}\"",
                cmd.len(),
                redaction_text.unwrap_or(OFFICIAL_CODEX_COLLABORATION_REDACTED)
            );
        } else {
            if !cmd_text.is_empty() {
                crate::serial_println!(
                    "[FSDBG] shell command ascii len={} text=\"{}\"",
                    cmd_text.len(),
                    cmd_text
                );
            }
            let mut hex = String::new();
            for ch in cmd.iter() {
                let _ = core::fmt::Write::write_fmt(&mut hex, format_args!("{:02x} ", *ch as u32));
            }
            crate::serial_println!("[FSDBG] shell command hex bytes=\"{}\"", hex.trim_end());
            let mut seq_bytes = String::new();
            for (idx, ch) in cmd.iter().enumerate() {
                let _ = core::fmt::Write::write_fmt(
                    &mut seq_bytes,
                    format_args!("{}:0x{:02x} ", idx, *ch as u32),
                );
            }
            crate::serial_println!(
                "[FSDBG] shell command seqbytes len={} data=\"{}\"",
                cmd.len(),
                seq_bytes.trim_end()
            );
        }
    }
    let gate_unlocked = gate_is_open();
    let deferred_len = DEFERRED_COMMAND_QUEUE.lock().len();
    let linebuf_seq = SHELL_LINEBUF_SEQ.fetch_add(1, AtomicOrdering::Relaxed) + 1;
    shell_storage_log("shell_linebuf_raw", |log| {
        log.dec("seq", linebuf_seq);
        log.note("text", cmd_text.as_str());
        log.dec("len", cmd.len() as u64);
        log.bool_flag("bypass", bypass_gate);
        log.bool_flag("gate_unlocked", gate_unlocked);
        log.dec("deferred_len", deferred_len as u64);
        log.dec("dispatch_seq", dispatch_seq);
        log.dec("dispatch_source", dispatch_source as u64);
    });
    shell_storage_log("shell_command", |log| {
        log.note("text", cmd_text.as_str());
        log.dec("len", cmd.len() as u64);
        log.bool_flag("bypass", bypass_gate);
        log.bool_flag("gate_unlocked", gate_unlocked);
        log.dec("deferred_len", deferred_len as u64);
        log.dec("line_seq", linebuf_seq);
        log.dec("dispatch_seq", dispatch_seq);
        log.dec("dispatch_source", dispatch_source as u64);
    });
    if crate::SHELL_TRACE_ENABLED && sample < 64 {
        let mut direct = HString::<256>::new();
        let _ = write!(direct, "[FSDBG] handle_command direct raw=\"");
        if collaboration_envelope {
            let _ =
                direct.push_str(redaction_text.unwrap_or(OFFICIAL_CODEX_COLLABORATION_REDACTED));
        } else {
            for ch in cmd.iter() {
                if direct.len() + 1 >= direct.capacity() {
                    let _ = direct.push_str("...");
                    break;
                }
                let _ = direct.push(*ch);
            }
        }
        let _ = direct.push('"');
        storage_client::log_fs_direct_line(direct.as_bytes());
    }
    // トークン分割（空白区切り）
    fn is_space(c: char) -> bool {
        c == ' ' || c == '\t'
    }
    // heapless::Vecの代わりに固定配列を使用（より安全）。
    // Codex CLI task commands need enough argv slots for scoped runtime flags
    // plus the prompt; overflow must not silently drop the final argument.
    let mut token_buf: [&[char]; SHELL_TOKEN_CAPACITY] = [&[]; SHELL_TOKEN_CAPACITY];
    let mut token_count = 0usize;
    let mut i = 0usize;
    while i < cmd.len() && token_count < token_buf.len() {
        while i < cmd.len() && is_space(cmd[i]) {
            i += 1;
        }
        if i >= cmd.len() {
            break;
        }
        let start = i;
        while i < cmd.len() && !is_space(cmd[i]) {
            i += 1;
        }
        let end = i;
        token_buf[token_count] = &cmd[start..end];
        token_count += 1;
    }
    while i < cmd.len() && is_space(cmd[i]) {
        i += 1;
    }
    if i < cmd.len() {
        if guest_codex_auth_arm_command(cmd) {
            crate::runtime::tasks::guest_codex_auth_projection_reject_arm_attempt_v1();
            return;
        }
        shell_storage_log("shell_command_rejected", |log| {
            log.note("reason", "too_many_tokens");
            log.dec("token_capacity", SHELL_TOKEN_CAPACITY as u64);
            log.dec("len", cmd.len() as u64);
            log.dec("dispatch_seq", dispatch_seq);
            log.dec("dispatch_source", dispatch_source as u64);
        });
        crate::serial_println!(
            "[SHELL] command reject reason=too_many_tokens capacity={} line_seq={} source={}",
            SHELL_TOKEN_CAPACITY,
            dispatch_seq,
            dispatch_source
        );
        misused_because(
            "shell",
            &alloc::format!("語が多すぎます（{SHELL_TOKEN_CAPACITY} 語まで）"),
            "<command> [words...]",
        );
        return;
    }

    if token_count == 0 {
        if crate::SHELL_TRACE_ENABLED {
            crate::serial_println!(
                "[FSDBG] handle_command_vec empty_line dispatch_seq={} source={}",
                dispatch_seq,
                dispatch_source
            );
        }
        return;
    }

    // The arm envelope is a separate, one-shot control command.  Consume
    // every recognized spelling before generic command/effect logging so the
    // only success evidence is the Ready KLog transition.  Exact lowercase
    // grammar failures still make the projection sticky-armed and invalid.
    if guest_codex_auth_arm_command(cmd) {
        // The projection needs the UART lease the Mac's display lane holds.
        crate::runtime::tasks::host_view::hand_over();
        if let Some(expected) = parse_guest_codex_auth_arm_tokens_v1(&token_buf[..token_count]) {
            let _ = crate::runtime::tasks::guest_codex_auth_projection_arm_v1(expected);
        } else {
            crate::runtime::tasks::guest_codex_auth_projection_reject_arm_attempt_v1();
        }
        return;
    }

    let mut klog2_flags = 0u8;
    if bypass_gate {
        klog2_flags |= 1;
    }
    if gate_unlocked {
        klog2_flags |= 2;
    }
    crate::trace::klog2::emit_shell_command_parsed(
        linebuf_seq,
        klog2_command_hash(cmd),
        cmd.len().min(u32::MAX as usize) as u32,
        token_count.min(u16::MAX as usize) as u16,
        source,
        klog2_flags,
    );

    const ROUTE_TOKEN: &[char] = &['r', 'o', 'u', 't', 'e'];

    /// `route 0` without its first letters. The serial harness types it as
    /// its first line (`route 0` and then its command), and the UART can
    /// lose what arrives before the kernel polls it. Only letters at the
    /// front go missing, so only an end of the word counts; nothing else is
    /// ever run in place of what was typed.
    fn cut_route_line(tokens: &[&[char]]) -> bool {
        let [word, zero] = tokens else {
            return false;
        };
        token_eq(zero, "0")
            && ["oute", "ute", "te"]
                .into_iter()
                .any(|end| token_eq(word, end))
    }

    let original_tok0: Option<FsName> = token_to_string(token_buf[0]);
    let mut repaired_route = false;

    if let Some(tok0) = original_tok0.as_ref() {
        if tok0.eq_ignore_ascii_case("route") || tok0.eq_ignore_ascii_case("sched") {
            crate::serial_println!("[SHELL] cmd tok0={} tokens={}", tok0, token_count);
        }
        let is_gate_sensitive =
            tok0.eq_ignore_ascii_case("storage") || tok0.eq_ignore_ascii_case("fs");
        if is_gate_sensitive {
            let unlocked = gate_is_open();
            let queue_len = DEFERRED_COMMAND_QUEUE.lock().len();
            if crate::SHELL_TRACE_ENABLED {
                crate::serial_println!(
                    "[FSDBG] shell cmd gate tok0={} bypass={} unlocked={} queue_len={}",
                    tok0,
                    bypass_gate as u8,
                    unlocked as u8,
                    queue_len
                );
            }
            shell_storage_log("shell_command_gate_check", |log| {
                log.note("tok0", tok0);
                log.bool_flag("bypass", bypass_gate);
                log.bool_flag("unlocked", unlocked);
                log.dec("queue_len", queue_len as u64);
            });
        }
    }

    let is_storage_cmd = original_tok0
        .as_ref()
        .map(|s| s.eq_ignore_ascii_case("storage") || s.eq_ignore_ascii_case("fs"))
        .unwrap_or(false);
    if !bypass_gate && is_storage_cmd && !storage_command_phase_allows_execution() {
        let phase_snapshot = {
            let ctx = STORAGE_BOOTSTRAP_CTX.lock();
            ctx.phase
        };
        shell_storage_log("shell_command_blocked", |log| {
            log.note("tok0", original_tok0.as_deref().unwrap_or(""));
            log.phase(storage_bootstrap_phase_label(phase_snapshot));
            log.bool_flag("bypass", bypass_gate);
            log.bool_flag("gate_unlocked", gate_is_open());
            log.dec("deferred_len", DEFERRED_COMMAND_QUEUE.lock().len() as u64);
        });
        let allow_route = original_tok0
            .as_ref()
            .map(|s| s.eq_ignore_ascii_case("route"))
            .unwrap_or(false);
        if !allow_route {
            // It runs once the storage is up.
            goes_on();
            enqueue_deferred_command(cmd, phase_snapshot);
            log_deferred_queue_snapshot("blocked");
            log_enter_backlog_queue_snapshot("blocked");
            return;
        }
    }

    if cut_route_line(&token_buf[..token_count]) {
        if crate::SHELL_TRACE_ENABLED {
            crate::serial_println!("[FSDBG] serial line lost its start; taken as 'route 0'");
        }
        token_buf[0] = ROUTE_TOKEN;
        repaired_route = true;
    }

    let c0 = token_buf[0];

    shell_storage_log("shell_command_result", |log| {
        log.dec("dispatch_seq", dispatch_seq);
        log.dec("dispatch_source", dispatch_source as u64);
        log.bool_flag("bypass", bypass_gate);
        log.bool_flag("gate_unlocked", gate_is_open());
        log.dec("len", cmd.len() as u64);
        log.note(
            "tok0",
            token_to_string::<{ fs_shell::FS_NAME_CAP }>(c0)
                .as_deref()
                .unwrap_or(""),
        );
    });
    let mut effect_flags = klog2_flags as u32;
    if repaired_route {
        effect_flags |= 1 << 9;
    }
    crate::trace::klog2::emit_app_effect_observed(
        linebuf_seq,
        klog2_shell_effect_code(c0),
        1,
        0,
        effect_flags,
    );

    if collaboration_envelope {
        crate::serial_println!(
            "[SHELL] exec {}",
            redaction_text.unwrap_or(OFFICIAL_CODEX_COLLABORATION_REDACTED)
        );
    } else if token_count > 0 {
        crate::serial_print!("[SHELL] exec ");
        for ch in c0.iter() {
            crate::serial_print!("{}", ch);
        }
        crate::serial_print!(" args=");
        if token_count > 1 {
            for (idx, token) in token_buf.iter().enumerate().take(token_count).skip(1) {
                if idx > 1 {
                    crate::serial_print!(",");
                }
                crate::serial_print!("[");
                for ch in token.iter() {
                    crate::serial_print!("{}", ch);
                }
                crate::serial_print!("]");
            }
        }
        crate::serial_println!("");
    }
    // A line whose first word names no command is kept for the fix its
    // error may offer.
    if !collaboration_envelope {
        crate::shell::assist_live::line_dispatched(cmd);
    }
    if !collaboration_envelope && crate::shell::shell_line::takes(cmd, &the_shell_may_start) {
        shell_line_command(cmd);
        return;
    }
    // Lines whose exact words are checked elsewhere are not read for pipes.
    match crate::shell::pipe::plan(cmd, collaboration_envelope) {
        crate::shell::pipe::Plan::Plain => run_command(
            cmd,
            &token_buf[..token_count],
            linebuf_seq,
            dispatch_seq,
            dispatch_source,
        ),
        crate::shell::pipe::Plan::Refused(why) => {
            framebuffer::write_str(&why);
            note_outcome(Outcome::Misused);
        }
        crate::shell::pipe::Plan::Piped(bar, stages, target) => {
            // The words before the bar, which are ranges of the line.
            let bar_at = cmd[bar..].as_ptr();
            let count = token_buf[..token_count]
                .iter()
                .take_while(|token| token.as_ptr() < bar_at)
                .count();
            let printed = crate::shell::pipe::captured(|| {
                run_command(
                    &cmd[..bar],
                    &token_buf[..count],
                    linebuf_seq,
                    dispatch_seq,
                    dispatch_source,
                );
            });
            let (text, paged) = crate::shell::pipe::passed(&printed, &stages);
            if let Some(target) = target {
                match crate::shell::fs::write_output(&target, &text) {
                    Ok(said) => framebuffer::write_str(&said),
                    Err(why) => fail("shell", &why),
                }
            } else if paged && !text.is_empty() {
                crate::shell_utils::pager_view_text(text.chars().collect());
            } else {
                crate::shell_utils::write_drained(text.chars());
            }
        }
    }
}

/// `alias` and `unalias`: lists, defines and removes the user's aliases,
/// which are part of the composition (`shell save` keeps them).
fn alias_command(remove: bool, rest: &str) {
    use crate::shell::alias_cmd::{ALIAS_FORM, AliasLine, UNALIAS_FORM, alias_line, alias_row};
    let name = if remove { "unalias" } else { "alias" };
    let current = ui::shell::shell_config();
    let next = match alias_line(rest, remove) {
        AliasLine::Misused => {
            return misused(name, if remove { UNALIAS_FORM } else { ALIAS_FORM });
        }
        AliasLine::List => {
            if current.aliases().next().is_none() {
                framebuffer::write_str("alias はありません。alias <名前>=<コマンド> で作ります\n");
            }
            for alias in current.aliases() {
                framebuffer::write_str(&alias_row(alias.name.as_str(), alias.command.as_str()));
            }
            return;
        }
        AliasLine::Show(word) => {
            match current.aliases().find(|alias| alias.name.as_str() == word) {
                Some(alias) => {
                    framebuffer::write_str(&alias_row(alias.name.as_str(), alias.command.as_str()))
                }
                None => fail("alias", &alloc::format!("{word} という alias はありません")),
            }
            return;
        }
        AliasLine::Define(word, command) => {
            if ui::shell::shell_word_is_reserved(&word) {
                return fail(
                    "alias",
                    &alloc::format!("{word} は組み込みのコマンドです。組み込みは隠せません"),
                );
            }
            let defined = ui::shell::parse_shell_alias(&word, &command)
                .and_then(|alias| current.with_alias(alias));
            match defined {
                Ok(next) => next,
                Err(why) => return fail("alias", &alloc::format!("{word}: {why}")),
            }
        }
        AliasLine::Remove(word) => match current.without_alias(&word) {
            Some(next) => next,
            None => {
                return fail(
                    "unalias",
                    &alloc::format!("{word} という alias はありません"),
                );
            }
        },
    };
    let now = crate::orchestrator::monotonic_ms();
    if !ui::shell::apply_shell_config(next, ui::shell::ShellChangeSourceV1::Typed, now) {
        fail(name, "構成を受け付けません");
    }
}

/// Runs the command a line names. `cmd` is that line, its words in
/// `token_buf`; the line's pipes are the caller's.
fn run_command(
    cmd: &[char],
    token_buf: &[&[char]],
    linebuf_seq: u64,
    dispatch_seq: u64,
    dispatch_source: u8,
) {
    let token_count = token_buf.len();
    let c0 = token_buf[0];
    if token_eq(c0, "help") {
        let word = (token_count >= 2).then(|| token_buf[1]);
        if let Some(word) = word
            && crate::shell::completion::named(word).is_none()
        {
            let word: String = word.iter().collect();
            return fail("help", &alloc::format!("{word} というコマンドはありません"));
        }
        // `shell` has many words: they are listed by group.
        let words = word
            .filter(|word| crate::shell::completion::word_is(word, "shell"))
            .map(|_| ui::shell::shell_overview());
        framebuffer::write_str(&crate::shell::completion::help_with_words(
            word,
            words.as_deref(),
        ));
        return;
    }
    if token_eq(c0, "hud") {
        // usage:
        //   hud <on|off|toggle|status>
        //   hud dev <on|off|toggle|status>
        //   hud phase <on|off|toggle|status>
        let usage = "[dev|phase] <on|off|toggle|status>";
        if token_count >= 2 && token_eq(token_buf[1], "dev") {
            let current = ui::compositor::dev_hud_enabled();
            if token_count < 3 || token_eq(token_buf[2], "status") {
                framebuffer::write_str("[hud] dev ");
                framebuffer::write_str(if current { "on\n" } else { "off\n" });
                return;
            }
            let mut target = None;
            if token_eq(token_buf[2], "on") || token_eq(token_buf[2], "enable") {
                target = Some(true);
            } else if token_eq(token_buf[2], "off") || token_eq(token_buf[2], "disable") {
                target = Some(false);
            } else if token_eq(token_buf[2], "toggle") {
                target = Some(!current);
            }
            let Some(next) = target else {
                return misused("hud", usage);
            };
            ui::compositor::dev_hud_set(next);
            framebuffer::write_str("[hud] dev ");
            framebuffer::write_str(if next { "on\n" } else { "off\n" });
            ui::compositor::draw_all();
            return;
        }
        if token_count >= 2 && token_eq(token_buf[1], "phase") {
            let current = ui::compositor::phase_hud_enabled();
            if token_count < 3 || token_eq(token_buf[2], "status") {
                framebuffer::write_str("[hud] phase ");
                framebuffer::write_str(if current { "on\n" } else { "off\n" });
                return;
            }
            let mut target = None;
            if token_eq(token_buf[2], "on") || token_eq(token_buf[2], "enable") {
                target = Some(true);
            } else if token_eq(token_buf[2], "off") || token_eq(token_buf[2], "disable") {
                target = Some(false);
            } else if token_eq(token_buf[2], "toggle") {
                target = Some(!current);
            }
            let Some(next) = target else {
                return misused("hud", usage);
            };
            ui::compositor::phase_hud_set(next);
            framebuffer::write_str("[hud] phase ");
            framebuffer::write_str(if next { "on\n" } else { "off\n" });
            ui::compositor::draw_all();
            return;
        }

        // default: status-line HUD (existing F2 toggle)
        let current = drivers::framebuffer::hud_is_enabled();
        if token_count < 2 || token_eq(token_buf[1], "status") {
            framebuffer::write_str("[hud] status ");
            framebuffer::write_str(if current { "on\n" } else { "off\n" });
            return;
        }
        let mut target = None;
        if token_eq(token_buf[1], "on") || token_eq(token_buf[1], "enable") {
            target = Some(true);
        } else if token_eq(token_buf[1], "off") || token_eq(token_buf[1], "disable") {
            target = Some(false);
        } else if token_eq(token_buf[1], "toggle") {
            target = Some(!current);
        }
        let Some(next) = target else {
            return misused("hud", usage);
        };
        drivers::framebuffer::hud_set_enabled(next);
        drivers::framebuffer::hud_render();
        framebuffer::write_str("[hud] status ");
        framebuffer::write_str(if next { "on\n" } else { "off\n" });
        return;
    }
    if token_eq(c0, "governor") || token_eq(c0, "gov") {
        let usage = "status | governor cap <grant|revoke> <provider> <consumer> <cap>\ngovernor gate <open|close> <node>\ngovernor doorbell set diagnostics --rate <n> --burst <n>";
        if token_count == 2 && token_eq(token_buf[1], "help") {
            framebuffer::write_str(&alloc::format!(
                "使い方: governor {}\n",
                usage.replace('\n', "\n        ")
            ));
            return;
        }
        if token_count < 2 {
            return misused("governor", usage);
        }
        if token_eq(token_buf[1], "status") {
            let db = crate::diagnostics_ring::diagnostics_doorbell_snapshot();
            if db.ready && (db.rate != 0 || db.burst != 0) {
                let line = if db.event_id != 0 {
                    alloc::format!(
                        "[gov] doorbell diagnostics rate={} burst={} event_id={}\n",
                        db.rate,
                        db.burst,
                        db.event_id
                    )
                } else {
                    alloc::format!(
                        "[gov] doorbell diagnostics rate={} burst={}\n",
                        db.rate,
                        db.burst
                    )
                };
                framebuffer::write_str(&line);
            } else {
                framebuffer::write_str("[gov] doorbell diagnostics --\n");
            }
            framebuffer::write_str("[gov] authority external owner=orchestrator_admin\n");
            framebuffer::write_str("[gov] cap/gate local mutation disabled\n");
            return;
        }
        if token_eq(token_buf[1], "cap") {
            if token_count < 6 {
                return misused("governor", usage);
            }
            let action_grant = token_eq(token_buf[2], "grant");
            let action_revoke = token_eq(token_buf[2], "revoke");
            if !action_grant && !action_revoke {
                return misused("governor", usage);
            }
            let Some(provider) = token_to_string::<128>(token_buf[3]) else {
                return fail("governor", "provider の名前が長すぎます");
            };
            let Some(consumer) = token_to_string::<128>(token_buf[4]) else {
                return fail("governor", "consumer の名前が長すぎます");
            };
            let Some(cap) = token_to_string::<128>(token_buf[5]) else {
                return fail("governor", "cap の名前が長すぎます");
            };
            crate::serial_println!(
                "[ORCH] gov cap blocked action={} provider={} consumer={} cap={} owner=orchestrator_admin",
                if action_grant { "grant" } else { "revoke" },
                provider.as_str(),
                consumer.as_str(),
                cap.as_str()
            );
            return fail("governor", "権限の付け外しは orchestrator_admin が行います");
        }
        if token_eq(token_buf[1], "gate") {
            if token_count < 4 {
                return misused("governor", usage);
            }
            let open = if token_eq(token_buf[2], "open") {
                true
            } else if token_eq(token_buf[2], "close") {
                false
            } else {
                return misused("governor", usage);
            };
            let Some(node) = token_to_string::<128>(token_buf[3]) else {
                return fail("governor", "gate の名前が長すぎます");
            };
            crate::serial_println!(
                "[ORCH] gov gate blocked action={} node={} owner=orchestrator_admin",
                if open { "open" } else { "close" },
                node.as_str()
            );
            return fail(
                "governor",
                "gate の開け閉めは orchestrator_admin が行います",
            );
        }
        if token_eq(token_buf[1], "doorbell") {
            if token_count < 5
                || !token_eq(token_buf[2], "set")
                || !token_eq(token_buf[3], "diagnostics")
            {
                return misused("governor", usage);
            }
            let mut rate = None;
            let mut burst = None;
            if token_count >= 6 {
                rate = token_parse_u32(token_buf[4]);
                burst = token_parse_u32(token_buf[5]);
            }
            if rate.is_none() || burst.is_none() {
                let mut i = 4;
                while i < token_count {
                    if token_eq(token_buf[i], "--rate") || token_eq(token_buf[i], "rate") {
                        if i + 1 < token_count {
                            rate = token_parse_u32(token_buf[i + 1]);
                        }
                        i += 2;
                        continue;
                    }
                    if token_eq(token_buf[i], "--burst") || token_eq(token_buf[i], "burst") {
                        if i + 1 < token_count {
                            burst = token_parse_u32(token_buf[i + 1]);
                        }
                        i += 2;
                        continue;
                    }
                    i += 1;
                }
            }
            let Some(rate) = rate else {
                return misused("governor", usage);
            };
            let Some(burst) = burst else {
                return misused("governor", usage);
            };
            match crate::diagnostics_ring::update_diagnostics_doorbell(rate, burst) {
                Ok(event_id) => {
                    let line = alloc::format!(
                        "[gov] doorbell diagnostics rate={} burst={} event_id={}\n",
                        rate,
                        burst,
                        event_id
                    );
                    framebuffer::write_str(&line);
                    crate::serial_println!(
                        "[DIAG] gov doorbell diagnostics rate={} burst={} event_id={}",
                        rate,
                        burst,
                        event_id
                    );
                    ui::compositor::draw_all();
                }
                Err(err) => {
                    crate::serial_println!("[DIAG] gov doorbell failed err={:?}", err);
                    fail("governor", "doorbell を変えられませんでした");
                }
            }
            return;
        }
        return misused("governor", usage);
    }
    if token_eq(c0, "power") {
        if token_count >= 2 {
            if token_eq(token_buf[1], "suspend") {
                power_suspend_soft();
                return;
            }
            if token_eq(token_buf[1], "resume") {
                power_resume_soft();
                return;
            }
            if token_eq(token_buf[1], "status") {
                power_status();
                return;
            }
            if token_eq(token_buf[1], "off") {
                crate::runtime::machine_power::poweroff_command();
                return;
            }
        }
        return misused("power", "<suspend|resume|status|off>");
    }
    if token_eq(c0, "keytrace") {
        let count = if token_count >= 2 {
            token_parse_u32(token_buf[1]).unwrap_or(64)
        } else {
            64
        };
        let count = count.clamp(1, 512);
        drivers::keyboard::request_keytrace("shell", count);
        framebuffer::write_str("[debug] keytrace armed\n");
        return;
    }
    if token_eq(c0, "poweroff") {
        crate::runtime::machine_power::poweroff_command();
        return;
    }
    if token_eq(c0, "shutdown") || token_eq(c0, "restart") {
        use crate::runtime::machine_power_core::PowerAction;
        let action = if token_eq(c0, "shutdown") {
            PowerAction::Off
        } else {
            PowerAction::Restart
        };
        match token_count {
            1 => crate::runtime::machine_power::request(action, false),
            2 if token_eq(token_buf[1], "now") => {
                crate::runtime::machine_power::request(action, true);
            }
            _ => {
                let name = if token_eq(c0, "shutdown") {
                    "shutdown"
                } else {
                    "restart"
                };
                misused(name, "[now]   （now: 保存の確認を待たない）");
            }
        }
        return;
    }
    if token_eq(c0, "orch") {
        if token_count >= 2 && token_eq(token_buf[1], "epochs") {
            let e = crate::orchestrator::orch_epoch_snapshot();
            let msg = alloc::format!(
                "[orch] trace=0x{:016x} gate_epoch=0x{:016x} cap_epoch=0x{:016x}\n",
                e.trace_epoch,
                e.gate_epoch,
                e.cap_epoch
            );
            framebuffer::write_str(&msg);
            return;
        }
        if token_count >= 2 && token_eq(token_buf[1], "leases") {
            let leases = crate::orchestrator::orch_leases_snapshot(32);
            framebuffer::write_str("[orch] leases (up to 32):\n");
            if leases.is_empty() {
                framebuffer::write_str("  <none>\n");
            } else {
                for lease in leases {
                    let revoke = lease
                        .revoke_epoch
                        .map(|v| alloc::format!("0x{:016x}", v))
                        .unwrap_or_else(|| alloc::string::String::from("-"));
                    let line = alloc::format!(
                        "  active={} grant=0x{:016x} revoke={} {} -> {} cap={}\n",
                        lease.active as u8,
                        lease.grant_epoch,
                        revoke,
                        lease.provider,
                        lease.consumer,
                        lease.cap
                    );
                    framebuffer::write_str(&line);
                }
            }
            return;
        }
        if token_count >= 2 && orch_mutation_subcommand(token_buf[1]) {
            return fail(
                "orch",
                "制御面は DisplayOS のシェルからは変えられません。OrchestratorOS の管理面を使ってください",
            );
        }
        return misused("orch", "epochs | orch leases");
    }
    if token_eq(c0, "storage") {
        #[cfg(all(target_os = "none", feature = "live-source"))]
        if token_count >= 2 && token_eq(token_buf[1], "evolve") {
            if token_count == 5
                && let (Some(parent), Some(next)) =
                    (token_parse_u32(token_buf[2]), token_parse_u32(token_buf[3]))
            {
                let token: String = token_buf[4].iter().collect();
                match crate::storage::persistence::evolve(parent, next, &token) {
                    Ok(()) => goes_on(),
                    Err(error) => fail("storage evolve", &alloc::format!("{error:?}")),
                }
                return;
            }
            return misused("storage evolve", "<parent> <generation> <challenge>");
        }
        if token_count >= 2 && token_eq(token_buf[1], "reader") {
            #[cfg(all(
                debug_assertions,
                feature = "reader-restart",
                not(target_arch = "wasm32")
            ))]
            if token_count == 4 && token_eq(token_buf[2], "panel") {
                let tag: String = token_buf[3].iter().collect();
                if crate::storage::persistence::reader_open(&tag) {
                    use crate::ui::shell::{ShellActionV1, ShellViewV1};
                    crate::ui::shell_palette::act(ShellActionV1::View(ShellViewV1::Reader));
                } else {
                    fail("storage reader panel", "試験中か、16桁の試験IDが違います");
                }
                return;
            }
            #[cfg(debug_assertions)]
            if token_count == 7 && token_eq(token_buf[2], "score") {
                let tag: String = token_buf[3].iter().collect();
                if let (Some(g), Some(reads), Some(transfers)) = (
                    token_parse_u32(token_buf[4]),
                    token_parse_u32(token_buf[5]),
                    token_parse_u32(token_buf[6]),
                ) && crate::runtime::run_job::score_reader(&tag, g, reads, transfers)
                {
                    framebuffer::write_str("[storage] sent verified counters to the lab\n");
                } else {
                    fail("storage reader score", "no matching observation");
                }
                return;
            }
            #[cfg(debug_assertions)]
            if token_count == 4
                && (token_eq(token_buf[2], "watch")
                    || (cfg!(feature = "reader-page") && token_eq(token_buf[2], "handoff"))
                    || token_eq(token_buf[2], "joint")
                    || token_eq(token_buf[2], "trace")
                    || (cfg!(feature = "resident-images") && token_eq(token_buf[2], "glass"))
                    || (cfg!(feature = "resident-images") && token_eq(token_buf[2], "supervisor"))
                    || (cfg!(feature = "resident-files") && token_eq(token_buf[2], "compat"))
                    || token_eq(token_buf[2], "lab"))
            {
                let tag: String = token_buf[3].iter().collect();
                use crate::runtime::reader_stream::Mode;
                let mode = if token_eq(token_buf[2], "handoff") {
                    Mode::Handoff
                } else if token_eq(token_buf[2], "compat") {
                    Mode::Compat
                } else if token_eq(token_buf[2], "supervisor") {
                    Mode::Supervisor
                } else if token_eq(token_buf[2], "glass") {
                    Mode::Glass
                } else if token_eq(token_buf[2], "lab") {
                    Mode::Lab
                } else if token_eq(token_buf[2], "trace") {
                    Mode::Trace
                } else if token_eq(token_buf[2], "joint") {
                    Mode::Joint
                } else {
                    Mode::Watch
                };
                match crate::runtime::run_job::watch_reader(&tag, mode) {
                    Ok(()) => {
                        framebuffer::write_str("[storage] watching the next four transitions\n")
                    }
                    Err(why) => fail("storage reader watch", &why),
                }
                return;
            }
            if !((token_count == 3 && token_eq(token_buf[2], "status"))
                || (token_count == 4 && token_eq(token_buf[2], "undo"))
                || (cfg!(all(debug_assertions, feature = "reader-restart"))
                    && token_count == 5
                    && (token_eq(token_buf[2], "keep") || token_eq(token_buf[2], "retire")))
                || (token_count == 6
                    && (token_eq(token_buf[2], "apply")
                        || token_eq(token_buf[2], "wasm")
                        || (cfg!(all(feature = "reader-page", debug_assertions))
                            && token_eq(token_buf[2], "native"))
                        || (cfg!(debug_assertions) && token_eq(token_buf[2], "build")))))
            {
                return misused(
                    "storage reader",
                    if cfg!(debug_assertions) {
                        "status | apply <generation> <widths> <file> | build <generation> <file> <expression> | wasm <generation> <file> <hex> | undo <generation>"
                    } else {
                        "status | apply <generation> <widths> <file> | wasm <generation> <file> <hex> | undo <generation>"
                    },
                );
            }
            let mut line = String::new();
            for token in &token_buf[2..] {
                if !line.is_empty() {
                    line.push(' ');
                }
                line.extend(token.iter().copied());
            }
            match crate::storage::persistence::submit_reader_control(&line) {
                Ok(()) => goes_on(),
                Err(error) => fail(
                    "storage reader",
                    &alloc::format!("要求を出せません（{error:?}）"),
                ),
            }
            return;
        }
        const STORAGE_FORM: &str = "<persist-write|persist-read|reader|bootstrap|mount|unmount|swaptest|waitguard|backlog|enter-bypass|acltest> ...";
        if token_count >= 2 {
            if token_eq(token_buf[1], "bootstrap")
                || token_eq(token_buf[1], "mount")
                || token_eq(token_buf[1], "ping")
            {
                if token_eq(token_buf[1], "ping") {
                    framebuffer::write_str("[storage] `ping` is deprecated; use `bootstrap`\n");
                }
                crate::storage_auto_bootstrap_set(true, "shell_storage_mount");
                crate::ui::shell_store::set_unmounted(false);
                if crate::storage_is_global_logfs_mounted() {
                    framebuffer::write_str("[storage] already mounted\n");
                    return;
                }
                let already = namespace_registry::contains_flavor(LibOsFlavor::Storage);
                let pending = crate::orchestrator::spawn::spawn_pending_storage();
                let _ = crate::storage_auto_bootstrap_kick("shell_storage_bootstrap");
                let requested =
                    crate::storage_bootstrap::storage_bootstrap_request("shell_storage_bootstrap");
                if !already && !pending {
                    let queued = crate::orchestrator::spawn::spawn_enqueue_request(
                        LibOsFlavor::Storage,
                        "shell_storage_bootstrap",
                        None,
                    );
                    framebuffer::write_str(
                        "[storage] bootstrap delegated to orchestrator/storageos\n",
                    );
                    if queued {
                        framebuffer::write_str("[storage] storage service spawn requested\n");
                    } else {
                        framebuffer::write_str("[storage] spawn request rejected (queue busy)\n");
                    }
                } else if already {
                    framebuffer::write_str("[storage] storage service already active\n");
                } else {
                    framebuffer::write_str("[storage] spawn request already pending\n");
                }
                framebuffer::write_str("[storage] bootstrap phase request queued\n");
                if !requested {
                    framebuffer::write_str("[storage] bootstrap request already pending\n");
                }
            } else if token_eq(token_buf[1], "unmount") {
                crate::storage_auto_bootstrap_set(false, "shell_storage_unmount");
                let unmounted = crate::storage_bootstrap::storage_unmount("shell_storage_unmount");
                if unmounted.is_ok() {
                    crate::ui::shell_store::set_unmounted(true);
                }
                match unmounted {
                    Ok(true) => framebuffer::write_str("[storage] unmounted\n"),
                    Ok(false) => framebuffer::write_str("[storage] already unmounted\n"),
                    Err(err) => {
                        fail("storage", "外せませんでした（serial.log を見てください）");
                        crate::serial_println!("[FS] storage unmount err={:?}", err);
                    }
                }
            } else if token_eq(token_buf[1], "swaptest") {
                let mode = if token_count >= 3 {
                    let token_str: Option<FsName> = token_to_string(token_buf[2]);
                    crate::serial_println!(
                        "[SHELL] swaptest arg token={:?}",
                        token_str.as_ref().map(|s| s.as_str())
                    );
                    match token_str.as_ref().map(|s| s.as_str().trim()) {
                        Some("ramfs") | None => StorageSwapTestMode::RamFs,
                        Some("storageos") => StorageSwapTestMode::StorageOs,
                        _ => return misused("storage", "swaptest [ramfs|storageos]"),
                    }
                } else {
                    StorageSwapTestMode::RamFs
                };
                let _ = storage_cmd_swap_test(mode);
            } else if token_eq(token_buf[1], "waitguard") {
                if token_count >= 3 && token_eq(token_buf[2], "stats") {
                    let _ = storage_cmd_waitguard_stats();
                } else if token_count >= 3 && token_eq(token_buf[2], "recover") {
                    let iterations = if token_count >= 4 {
                        token_parse_usize(token_buf[3]).unwrap_or(1)
                    } else {
                        1
                    };
                    let _ = storage_cmd_waitguard_recover(iterations);
                } else {
                    misused("storage", "waitguard <stats|recover count>");
                }
            } else if token_eq(token_buf[1], "backlog") {
                if token_count >= 3 && token_eq(token_buf[2], "snapshot") {
                    let label_token = if token_count >= 4 {
                        token_to_string::<{ fs_shell::FS_NAME_CAP }>(token_buf[3])
                    } else {
                        None
                    };
                    let label = label_token.as_ref().map(|s| s.as_str()).unwrap_or("manual");
                    storage_cmd_backlog_snapshot(label);
                } else {
                    misused("storage", "backlog snapshot [label]");
                }
            } else if token_eq(token_buf[1], "enter-bypass") {
                let current = enter_backlog_bypass_enabled();
                if token_count < 3 {
                    framebuffer::write_str("[storage] enter backlog bypass is ");
                    framebuffer::write_str(if current { "enabled\n" } else { "disabled\n" });
                    return;
                }
                let arg: FsName = match token_to_string(token_buf[2]) {
                    Some(s) => s,
                    None => return misused("storage", "enter-bypass <on|off|toggle|status>"),
                };
                let lowered = arg.to_ascii_lowercase();
                let mut target_state = None;
                let mut status_only = false;
                match lowered.as_str() {
                    "on" | "enable" | "1" | "true" => target_state = Some(true),
                    "off" | "disable" | "0" | "false" => target_state = Some(false),
                    "toggle" => target_state = Some(!current),
                    "status" => status_only = true,
                    _ => {}
                }
                if target_state.is_none() && !status_only {
                    return misused("storage", "enter-bypass <on|off|toggle|status>");
                }
                let final_state = if let Some(state) = target_state {
                    let reason = format!("storage_enter_bypass_cmd:{}", lowered);
                    set_enter_backlog_bypass(state, reason.as_str());
                    state
                } else {
                    current
                };
                framebuffer::write_str("[storage] enter backlog bypass ");
                framebuffer::write_str(if final_state {
                    "enabled\n"
                } else {
                    "disabled\n"
                });
            } else if token_eq(token_buf[1], "acltest") {
                storage_acl_test();
            } else {
                misused("storage", STORAGE_FORM);
            }
        } else {
            misused("storage", STORAGE_FORM);
        }
        return;
    }
    if token_eq(c0, "pf") {
        const PF_FORM: &str = "<info|stats|touch [pages] [fill]|swapout|reset>";
        if token_count == 2 && token_eq(token_buf[1], "help") {
            framebuffer::write_str(&alloc::format!("使い方: pf {PF_FORM}\n"));
            return;
        }
        if token_count == 1 {
            return misused("pf", PF_FORM);
        }
        if token_eq(token_buf[1], "info") {
            framebuffer::write_str("[pf] region base=0x");
            write_hex_u64(PF_DEMO_BASE as u64);
            framebuffer::write_str(" len=");
            udec_print(PF_DEMO_LEN as u64 / 1024);
            framebuffer::write_str("KiB pages=");
            udec_print(PF_DEMO_PAGE_COUNT as u64);
            framebuffer::write_char('\n');
            return;
        }
        if token_eq(token_buf[1], "stats") {
            pf_demo_print_stats();
            return;
        }
        if token_eq(token_buf[1], "swapout") {
            let pages = LAST_TOUCH_PAGES.load(AtomicOrdering::Relaxed);
            if pages == 0 {
                framebuffer::write_str("[pf] swapout skipped (no recent touch)\n");
            } else {
                crate::serial_println!("[PF][demo] swapout command pages={}", pages);
                crate::reclaim::force_swap_out_range(PF_DEMO_BASE, pages);
                framebuffer::write_str("[pf] swapout triggered\n");
            }
            return;
        }
        if token_eq(token_buf[1], "reset") {
            if pf_demo_reset() {
                framebuffer::write_str("[pf] unmapped demo region\n");
            } else {
                fail("pf", "領域を外せません（もう外れているかもしれません）");
            }
            pf_demo_print_stats();
            drivers::framebuffer::hud_render();
            return;
        }
        if token_eq(token_buf[1], "touch") {
            let pages = if token_count >= 3 {
                token_parse_u32(token_buf[2]).unwrap_or(1) as usize
            } else {
                1usize
            };
            let fill = if token_count >= 4 {
                (token_parse_u32(token_buf[3]).unwrap_or(PF_DEMO_DEFAULT_FILL as u32) & 0xFF) as u8
            } else {
                PF_DEMO_DEFAULT_FILL
            };
            let touched = pf_demo_touch(pages, fill);
            framebuffer::write_str("[pf] touched pages=");
            udec_print(touched as u64);
            framebuffer::write_str(" fill=0x");
            write_hex_u32(fill as u32);
            framebuffer::write_char('\n');
            pf_demo_print_stats();
            drivers::framebuffer::hud_render();
            return;
        }
        return misused("pf", PF_FORM);
    }
    if token_eq(c0, "fs") {
        if token_count < 2 {
            return misused("fs", crate::shell::fs::FS_FORMS);
        }
        let sub = token_buf[1];
        if token_eq(sub, "import") {
            match fs_shell::import_command(&token_buf[2..token_count]) {
                Ok(said) => framebuffer::write_str(said),
                Err(fs_shell::ImportRefused::Misused) => misused("fs", fs_shell::FS_IMPORT_FORM),
                Err(fs_shell::ImportRefused::Failed(what)) => fail("fs", what),
            }
            return;
        }
        if token_eq(sub, "ls") {
            crate::serial_println!("[FS] ls start");
            let mut entries = ramfs().list();
            entries.sort_unstable_by(|a, b| a.name.cmp(&b.name));
            crate::serial_println!("[FS] ls entries={}", entries.len());
            if entries.is_empty() {
                framebuffer::write_str("（ファイルはありません）\n");
            } else {
                for record in entries.iter() {
                    framebuffer::write_str("- ");
                    framebuffer::write_str(record.name.as_str());
                    framebuffer::write_str(" (");
                    if record.size > u32::MAX as usize {
                        framebuffer::write_str(">4GiB");
                    } else {
                        write_dec_u32(record.size as u32);
                        framebuffer::write_str(" bytes");
                    }
                    framebuffer::write_str(")\n");
                }
            }
            return;
        }
        if token_eq(sub, "acltest") {
            run_fs_acl_demo(LAST_SPAWN_FS_NS.load(AtomicOrdering::Relaxed));
            return;
        }
        if token_eq(sub, "write") {
            crate::serial_println!("[FS] write start tokens={}", token_count);
            if token_count < 3 {
                return misused("fs", "write <name> <text...>");
            }
            let name: FsName = match token_to_string(token_buf[2]) {
                Some(n) => n,
                None => return fail("fs", "名前が長すぎます"),
            };
            let data: FsData = if token_count > 3 {
                match join_tokens(&token_buf[3..token_count]) {
                    Some(d) => d,
                    None => return fail("fs", "中身が長すぎます"),
                }
            } else {
                FsData::new()
            };
            let _ = shell_fs_write(&name, &data);
            return;
        }
        if token_eq(sub, "cat") {
            crate::serial_println!("[FS] cat start tokens={}", token_count);
            // `-n` numbers every line; `<name>:<from>-<to>` (or `:<line>`)
            // prints only those lines, numbered.
            let numbered = token_count > 2 && token_eq(token_buf[2], "-n");
            let at = 2 + usize::from(numbered);
            if token_count <= at {
                return misused("fs", "cat [-n] <name>[:<from>-<to>]");
            }
            let target: alloc::string::String = token_buf[at].iter().collect();
            let (name, range) = crate::shell::cat_lines::split_target(&target);
            let mut file = FsName::new();
            if file.push_str(name).is_err() {
                return fail("fs", "名前が長すぎます");
            }
            match range {
                None if !numbered => shell_fs_cat(&file),
                None => crate::shell::fs::shell_fs_cat_lines(&file, None),
                Some(Ok(range)) => crate::shell::fs::shell_fs_cat_lines(&file, Some(range)),
                Some(Err(why)) => {
                    misused_because("fs", &why, "cat [-n] <name>[:<from>-<to>]");
                }
            }
            return;
        }
        if token_eq(sub, "rm") {
            crate::serial_println!("[FS] rm start tokens={}", token_count);
            if token_count < 3 {
                return misused("fs", "rm <name>");
            }
            let name: FsName = match token_to_string(token_buf[2]) {
                Some(n) => n,
                None => return fail("fs", "名前が長すぎます"),
            };
            match ramfs().remove(name.as_str()) {
                Ok(()) => {
                    crate::serial_println!("[FS] rm ok name={}", name.as_str());
                    framebuffer::write_str(&alloc::format!("{} を消しました。\n", name.as_str()));
                }
                Err(Error::PermissionDenied) => {
                    crate::serial_println!(
                        "[FS] rm err name={} err=PermissionDenied",
                        name.as_str()
                    );
                    fail(
                        "fs",
                        &alloc::format!("{} を消す権限がありません", name.as_str()),
                    );
                }
                Err(err) => {
                    crate::serial_println!("[FS] rm err name={} err={:?}", name.as_str(), err);
                    fail("fs", &alloc::format!("{} はありません", name.as_str()));
                }
            }
            return;
        }
        if token_eq(sub, "clear") {
            shell_fs_clear();
            return;
        }
        let sub: String = sub.iter().collect();
        return misused_because(
            "fs",
            &alloc::format!("{sub} という下位語はありません"),
            crate::shell::fs::FS_FORMS,
        );
    }
    if token_eq(c0, "files") {
        let said = crate::shell::pipe::unquoted(cmd)[1..].join(" ");
        let here = crate::runtime::run_job::folder();
        let folder = crate::shell::shell_line::folder_from(&here, &said);
        return ui::files::open((!said.is_empty()).then_some(folder.as_str()));
    }
    if token_eq(c0, "clear") {
        framebuffer::clear_screen();
        // Terminal window側も同時にクリアし、プロンプトを行0に描く
        clear_terminal();
        // 画面全消去後にコンポジタ側もダーティにしpresent
        ui::compositor::mark_dirty();
        ui::compositor::draw_all();
        return;
    }
    if token_eq(c0, "alias") || token_eq(c0, "unalias") {
        let text: String = cmd.iter().collect();
        let rest = text
            .trim_start()
            .split_once([' ', '\t'])
            .map_or("", |(_, rest)| rest);
        return alias_command(token_eq(c0, "unalias"), rest);
    }
    if token_eq(c0, "echo") {
        let words = crate::shell::pipe::unquoted(cmd);
        framebuffer::write_str(&words[1..].join(" "));
        framebuffer::write_char('\n');
        return;
    }

    // 直指定: less <text...> でもpager表示
    if token_eq(c0, "less") {
        let text = crate::shell::pipe::unquoted(cmd)[1..].join(" ");
        crate::shell_utils::pager_view_text(text.chars().collect());
        return;
    }
    if token_eq(c0, "ansi") {
        // The sample goes out like any command's output, and the terminal
        // reads its escape sequences; `ansi check` reads the colors back.
        let arg = (token_count >= 2).then(|| token_buf[1]);
        if arg.is_some_and(|t| token_eq(t, "check")) {
            ansi_check_report();
            return;
        }
        // The terminal's check program, drawn as `run --tty` draws one.
        if arg.is_some_and(|t| token_eq(t, "vt")) {
            match crate::shell::term_check::start() {
                Ok(()) => goes_on(),
                Err(why) => fail("ansi vt", &why),
            }
            return;
        }
        // What the screens of programs (`run --tty`) read and did not act
        // on, by kind.
        if arg.is_some_and(|t| token_eq(t, "skipped")) {
            let report = ui::terminal::skipped_report();
            crate::serial_println!(
                "[TERM] ansi skipped: {}",
                report.lines().next().unwrap_or("")
            );
            framebuffer::write_str(&report);
            return;
        }
        if arg.is_some_and(|t| token_eq(t, "--clear")) {
            framebuffer::clear_screen();
            ui::terminal::surface_clear_all();
        }
        framebuffer::write_str(ui::terminal::ANSI_SAMPLE);
        return;
    }
    if token_eq(c0, "perf") {
        // usage: perf fps <hz|status|default> / perf tsc <mhz>
        if token_count >= 2 && token_eq(token_buf[1], "fps") {
            let (min_hz, max_hz) = ui_runtime::target_frame_hz_bounds();
            if token_count < 3 || token_eq(token_buf[2], "status") {
                let cur = ui_runtime::target_frame_hz();
                framebuffer::write_str("perf: fps target ");
                udec_print(cur);
                framebuffer::write_str(" hz\n");
                return;
            }
            if token_eq(token_buf[2], "default") {
                let cur = ui_runtime::reset_target_frame_hz();
                framebuffer::write_str("perf: fps target reset ");
                udec_print(cur);
                framebuffer::write_str(" hz\n");
                return;
            }
            if let Some(v) = token_to_u32(token_buf[2]).map(u64::from) {
                let applied = ui_runtime::set_target_frame_hz(v);
                framebuffer::write_str("perf: fps target ");
                udec_print(applied);
                framebuffer::write_str(" hz\n");
            } else {
                misused(
                    "perf",
                    &alloc::format!("fps <hz|status|default>   （hz は {min_hz}〜{max_hz}）"),
                );
            }
            return;
        }
        if token_count >= 3 && token_eq(token_buf[1], "tsc") {
            if let Some(v) = token_to_u32(token_buf[2]).filter(|v| (100..=10000).contains(v)) {
                drivers::framebuffer::hud_set_tsc_mhz(v);
                framebuffer::write_str("perf: tsc set to ");
                udec_print(v as u64);
                framebuffer::write_str(" MHz\n");
            } else {
                misused("perf", "tsc <mhz>   （mhz は 100〜10000）");
            }
        } else {
            misused("perf", "fps <hz|status|default> | perf tsc <mhz>");
        }
        return;
    }
    if token_eq(c0, "route") {
        if token_count >= 2 {
            let v = parse_route_value(token_buf[1]);
            match v {
                Some(0) => {
                    let _ = kagiroi_rt::io::route_set(0);
                    drivers::framebuffer::hud_set_route_ring(false);
                    drivers::framebuffer::hud_render();
                    framebuffer::write_str("route: Serial\n");
                }
                Some(1) => {
                    let _ = kagiroi_rt::io::route_set(1);
                    drivers::framebuffer::hud_set_route_ring(true);
                    drivers::framebuffer::hud_render();
                    framebuffer::write_str("route: Ring\n");
                }
                _ => misused("route", "<0|1>"),
            }
        } else {
            misused("route", "<0|1>");
        }
        return;
    }

    if token_eq(c0, "namespace") || token_eq(c0, "ns") {
        if token_count >= 2 && token_eq(token_buf[1], "list") {
            let snapshot = namespace_registry::snapshot();
            if snapshot.is_empty() {
                framebuffer::write_str("（覚えている名前空間の計画はありません）\n");
            } else {
                framebuffer::write_str("namespace entries:\n");
                for record in snapshot.iter() {
                    framebuffer::write_str("  pid=");
                    write_dec_u32(record.pid);
                    framebuffer::write_str(" flavor=");
                    framebuffer::write_str(record.flavor.log_tag());
                    framebuffer::write_str(" fs=");
                    write_dec_u32(record.fs_ns.raw());
                    framebuffer::write_str(" net=");
                    write_dec_u32(record.net_ns.raw());
                    framebuffer::write_str(" pid_ns=");
                    write_dec_u32(record.pid_ns.raw());
                    framebuffer::write_char('\n');
                }
            }
            return;
        }

        let pid_req = if token_count >= 2 {
            match token_to_u32(token_buf[1]) {
                Some(v) => v,
                None => {
                    crate::serial_println!("[NS] cmd invalid pid token");
                    return misused_because("namespace", "pid は数で書きます", "[list|<pid>]");
                }
            }
        } else {
            0
        };
        crate::serial_println!("[NS] cmd query pid={} (0=current)", pid_req);
        match uproc::namespace(pid_req) {
            Ok(info) => {
                let target_pid = if pid_req == 0 { None } else { Some(pid_req) };
                framebuffer::write_str("namespace: pid=");
                if pid_req == 0 {
                    framebuffer::write_str("(current)");
                } else {
                    write_dec_u32(pid_req);
                }
                framebuffer::write_str(" fs=");
                write_dec_u32(info.fs.raw());
                framebuffer::write_str(" net=");
                write_dec_u32(info.net.raw());
                framebuffer::write_str(" pid_ns=");
                write_dec_u32(info.pid.raw());
                framebuffer::write_str(" ver=");
                write_dec_u32(info.version as u32);
                framebuffer::write_char('\n');
                crate::serial_println!(
                    "[NS] cmd result fs={} net={} pid_ns={} ver={}",
                    info.fs.raw(),
                    info.net.raw(),
                    info.pid.raw(),
                    info.version
                );

                if let Some(tp) = target_pid {
                    if let Some(record) = namespace_registry::get(tp) {
                        framebuffer::write_str("  plan flavor=");
                        framebuffer::write_str(record.flavor.log_tag());
                        framebuffer::write_str(" libos_domain=");
                        if let Some(id) = record.libos_domain {
                            write_dec_u32(id as u32);
                        } else {
                            framebuffer::write_str("(none)");
                        }
                        framebuffer::write_char('\n');
                        if record.fs_allow_all {
                            framebuffer::write_str("  fs allow: * (all)\n");
                        } else if record.fs_rules.is_empty() {
                            framebuffer::write_str("  fs allow: (none)\n");
                        } else {
                            framebuffer::write_str("  fs allow rules:\n");
                            for rule in record.fs_rules.iter() {
                                framebuffer::write_str("    - ");
                                framebuffer::write_str(rule.as_str());
                                framebuffer::write_char('\n');
                            }
                        }
                    } else {
                        framebuffer::write_str("  (no cached namespace plan info)\n");
                    }

                    let mut caps: [CapabilityInfoV1; 16] = [CapabilityInfoV1::default(); 16];
                    match cap::query(tp, &mut caps) {
                        Ok(count) => {
                            framebuffer::write_str("  capabilities (max 16):\n");
                            let show = count.min(caps.len());
                            for cap_info in caps.iter().take(show) {
                                framebuffer::write_str("    res=0x");
                                write_hex_u32(cap_info.res_id);
                                framebuffer::write_str(" rights=0x");
                                write_hex_u32(cap_info.rights);
                                framebuffer::write_str(" ns=");
                                write_dec_u32(cap_info.namespace.raw());
                                framebuffer::write_str(" domain=0x");
                                write_hex_u32(cap_info.domain.as_raw() as u32);
                                framebuffer::write_char('\n');
                            }
                            if count > caps.len() {
                                framebuffer::write_str("    ... more entries omitted ...\n");
                            }
                        }
                        Err(_) => {
                            fail("namespace", "capability を問い合わせられませんでした");
                        }
                    }
                } else {
                    framebuffer::write_str("  (pid unspecified; plan cache unavailable)\n");
                    framebuffer::write_str("  (capability query skipped for current shell)\n");
                }
            }
            Err(_) => {
                fail("namespace", "問い合わせに失敗しました");
                crate::serial_println!("[NS] cmd query failed pid={}", pid_req);
            }
        }
        return;
    }

    if token_eq(c0, "log") {
        let usage = "<stats|tail [max]|stream [loops]>";
        if token_count >= 2 && token_eq(token_buf[1], "stats") {
            let stats = log_stats_snapshot();
            let msg = alloc::format!(
                "[log] stdout_dropped={} slog_last_seq={} slog_gap_reports={} slog_unhandled={} slog_corrupt={} binary_drop={} mesh_pushed={} mesh_dropped={} mesh_oversize={} mesh_ring_drops={}\n",
                stats.stdout_dropped,
                stats.stdout_slog_last_seq,
                stats.stdout_slog_gap_reports,
                stats.stdout_slog_unhandled,
                stats.stdout_slog_corrupt,
                stats.stdout_binary_drop,
                stats.mesh_pushed,
                stats.mesh_dropped,
                stats.mesh_oversize,
                stats.mesh_ring_drops
            );
            framebuffer::write_str(&msg);
            return;
        }
        if token_count >= 2 && token_eq(token_buf[1], "tail") {
            let max = if token_count >= 3 {
                token_parse_usize(token_buf[2]).unwrap_or(128)
            } else {
                128
            };
            let max = max.clamp(1, 2048);
            let mut remaining = max;
            while remaining > 0 {
                let batch = core::cmp::min(remaining, 64);
                let any = drain_stdout_to_fb_budgeted(batch);
                if !any {
                    break;
                }
                remaining = remaining.saturating_sub(batch);
            }
            return;
        }
        if token_count >= 2 && token_eq(token_buf[1], "stream") {
            let loops = if token_count >= 3 {
                token_parse_u32(token_buf[2]).unwrap_or(128)
            } else {
                128
            };
            let loops = loops.clamp(1, 4096);
            framebuffer::write_str("[log] stream start\n");
            for _ in 0..loops {
                let any = drain_stdout_to_fb_budgeted(64);
                if !any {
                    kagiroi_rt::wait::wait(WaitSet::TIMER0);
                }
            }
            framebuffer::write_str("[log] stream done\n");
            return;
        }
        return misused("log", usage);
    }

    // AArch64 has no call that reads the kernel's log: `dmesg` is answered
    // with the desktop's messages there (`dispatch_system_ui_commands`).
    #[cfg(not(target_arch = "aarch64"))]
    if token_eq(c0, "dmesg") {
        // dmesg は画面に内容を出したいので一時的に Ring へ切替
        if kagiroi_rt::io::route_set(1).is_err() {
            return fail("dmesg", "出力の経路を切り替えられません");
        }
        drivers::framebuffer::hud_set_route_ring(true);
        drivers::framebuffer::hud_render();
        // [PRE-DRAIN] 既存のリング内容を先に吐き切って空きを作る
        {
            let mut iter = 0usize;
            while iter < 1024 {
                let mut progressed = false;
                if stdout_ring::is_ready() && !drivers::framebuffer::is_repainting() {
                    while stdout_ring::drain_to(|bytes| {
                        if crate::drivers::framebuffer::text_console_enabled() {
                            unsafe { display_state_mut().ansi.feed(bytes) }
                        } else {
                            crate::ui::terminal::surface_print_bytes(bytes)
                        }
                    }) {
                        progressed = true;
                        // 大量ドレイン中もマウス移動を反映してUI応答性を維持
                        pump_pointer_during_drain("dmesg-pre");
                    }
                }
                if !progressed {
                    break;
                }
                // 外側の反復ごとにも一度反映
                pump_pointer_during_drain("dmesg-pre");
                iter += 1;
            }
        }
        // ヘッダ（tailであることを明示）
        framebuffer::write_str("---- dmesg tail (up to 32KiB) ----\n");
        // 断片の混入を避けるため、未読を破棄してリングを空にする
        stdout_ring::drop_pending();
        // カーネルのdmesgリングを現在の経路にダンプ
        // 過大レコード化を避けるため、最大 32KiB に抑制（カーネル側も分割書き込み）
        let max = 32 * 1024;
        if syscall::sys_debug_dmesg_dump(max).is_err() {
            let _ = kagiroi_rt::io::route_set(0);
            drivers::framebuffer::hud_set_route_ring(false);
            fail("dmesg", "カーネルの記録を読む呼び出しが使えません");
            drivers::framebuffer::hud_render();
            return;
        }
        // 直後にリングを即時ドレインして、プロンプトより先に内容を出す
        let mut iter = 0usize;
        while iter < 1024 {
            let mut progressed = false;
            if stdout_ring::is_ready() && !drivers::framebuffer::is_repainting() {
                while stdout_ring::drain_to(|bytes| {
                    if crate::drivers::framebuffer::text_console_enabled() {
                        unsafe { display_state_mut().ansi.feed(bytes) }
                    } else {
                        crate::ui::terminal::surface_print_bytes(bytes)
                    }
                }) {
                    progressed = true;
                    pump_pointer_during_drain("dmesg-post");
                }
            }
            if !progressed {
                break;
            }
            pump_pointer_during_drain("dmesg-post");
            iter += 1;
        }
        // フッタは出さない（最終行の再描画時に消える違和感を避ける）
        drivers::framebuffer::hud_render();
        // dmesgの後は既定経路をSerialに戻す（リングに残骸を蓄積しない）
        let _ = kagiroi_rt::io::route_set(0);
        drivers::framebuffer::hud_set_route_ring(false);
        return;
    }
    if token_eq(c0, "acpi") {
        if token_count >= 2 && token_eq(token_buf[1], "list") {
            let boot_info_ptr = unsafe { display_state_ref().boot_info_ptr };
            let Some(boot) =
                (unsafe { libos_common::bootinfo::BootInfo::from_ptr(boot_info_ptr.cast::<u8>()) })
            else {
                return fail("acpi", "起動情報が読めません");
            };
            let rsdp = unsafe { boot.acpi_rsdp_phys() };
            framebuffer::write_str("[acpi] rsdp=");
            match rsdp {
                Some(addr) => {
                    write_hex_u64(addr);
                    framebuffer::write_char('\n');
                }
                None => {
                    framebuffer::write_str("(none)\n");
                }
            }
            let tables = unsafe { boot.acpi_tables() };
            match tables {
                Some(entries) => {
                    framebuffer::write_str("[acpi] tables=");
                    write_dec_u32(entries.len() as u32);
                    framebuffer::write_char('\n');
                    for entry in entries.iter() {
                        framebuffer::write_str("  sig=");
                        let sig_bytes = entry.signature.to_le_bytes();
                        if let Ok(sig) = core::str::from_utf8(&sig_bytes) {
                            framebuffer::write_str(sig);
                        } else {
                            write_hex_u32(entry.signature);
                        }
                        framebuffer::write_str(" len=");
                        write_dec_u32(entry.length);
                        framebuffer::write_str(" addr=");
                        write_hex_u64(entry.phys_addr);
                        framebuffer::write_char('\n');
                        crate::serial_println!(
                            "[SHELL] acpi table sig=0x{:08x} len={} addr=0x{:x}",
                            entry.signature,
                            entry.length,
                            entry.phys_addr
                        );
                    }
                }
                None => {
                    fail("acpi", "表が読めません");
                }
            }
            return;
        }
        return misused("acpi", "list");
    }
    if token_eq(c0, "sched") {
        // DisplayOS owns scheduling policy only; process construction belongs to OrchestratorOS.
        if token_count >= 2 {
            let sub = token_buf[1];
            if token_eq(sub, "wasm") {
                let pid = if token_count >= 3 {
                    token_to_u32(token_buf[2]).unwrap_or(0)
                } else {
                    0
                };
                #[cfg(feature = "kwasm-policy")]
                {
                    crate::kwasm_policy::apply_sched_wasm(pid);
                    return;
                }
                #[cfg(not(feature = "kwasm-policy"))]
                {
                    let _ = pid;
                    return fail(
                        "sched",
                        "wasm は使えません（displayos を --features kwasm-policy で作ってください）",
                    );
                }
            }
            if token_eq(sub, "rr") {
                ioos::sched::set_policy(Policy::RoundRobin);
                framebuffer::write_str("policy: round-robin\n");
                return;
            }
            if token_eq(sub, "wrr") {
                ioos::sched::set_policy(Policy::Weighted);
                framebuffer::write_str("policy: weighted\n");
                return;
            }
            if token_eq(sub, "clear") {
                ioos::sched::reset();
                framebuffer::write_str("スケジューラを初めに戻しました。\n");
                return;
            }
        }
        return misused("sched", "<rr|wrr|clear|wasm [pid]>");
    }
    if token_eq(c0, "res") {
        if token_count >= 2 && token_eq(token_buf[1], "snapshot") {
            let pid_opt = if token_count >= 3 {
                match token_to_u32(token_buf[2]) {
                    Some(val) => Some(val),
                    None => return misused_because("res", "pid は数で書きます", "snapshot [pid]"),
                }
            } else {
                None
            };
            let snap = libos_common::resource::collect(pid_opt);
            framebuffer::write_str("[res] pid=");
            if let Some(pid_val) = pid_opt {
                write_dec_u32(pid_val);
            } else {
                framebuffer::write_str("self");
            }
            framebuffer::write_char('\n');
            if let Some(ns) = snap.namespace {
                framebuffer::write_str("  ns fs=");
                write_dec_u32(ns.fs.raw());
                framebuffer::write_str(" net=");
                write_dec_u32(ns.net.raw());
                framebuffer::write_str(" pid=");
                write_dec_u32(ns.pid.raw());
                framebuffer::write_char('\n');
            }
            if let Some(cfg) = snap.scheduler_config {
                framebuffer::write_str("  sched policy=");
                let policy_label =
                    match libos_common::scheduler::ProcSchedPolicyV1::from_raw(cfg.policy) {
                        Some(pol) => match pol {
                            libos_common::scheduler::ProcSchedPolicyV1::RoundRobin => "round_robin",
                            libos_common::scheduler::ProcSchedPolicyV1::Weighted => "weighted",
                            libos_common::scheduler::ProcSchedPolicyV1::UserDefined => "user",
                        },
                        None => "unknown",
                    };
                framebuffer::write_str(policy_label);
                framebuffer::write_str(" slice=");
                write_dec_u32(cfg.base_timeslice_ticks);
                framebuffer::write_str(" nice=");
                write_dec_u32(cfg.nice as u32);
                framebuffer::write_str(" prio=");
                write_dec_u32(cfg.priority as u32);
                framebuffer::write_char('\n');
            }
            if let Some(aff) = snap.scheduler_affinity {
                framebuffer::write_str("  affinity mask=0x");
                write_hex_u64(aff.mask);
                framebuffer::write_char('\n');
            }
            if let Some(tel) = snap.telemetry {
                framebuffer::write_str("  telemetry ticks=");
                write_dec_u32(tel.scheduler_ticks as u32);
                framebuffer::write_str(" preempt=");
                write_dec_u32(tel.quantum_preempts as u32);
                framebuffer::write_char('\n');
            }
            if !snap.capabilities.is_empty() {
                framebuffer::write_str("  caps total=");
                write_dec_u32(snap.capabilities.len() as u32);
                framebuffer::write_char('\n');
                for cap in snap.capabilities.iter().take(8) {
                    framebuffer::write_str("    res=0x");
                    write_hex_u32(cap.res_id);
                    framebuffer::write_str(" rights=0x");
                    write_hex_u32(cap.rights);
                    framebuffer::write_str(" domain=");
                    write_dec_u32(cap.domain.as_raw() as u32);
                    framebuffer::write_str(" ns=");
                    write_dec_u32(cap.namespace.raw());
                    framebuffer::write_char('\n');
                }
                if snap.capabilities.len() > 8 {
                    framebuffer::write_str("    ...\n");
                }
            }
            crate::serial_println!(
                "[RES] snapshot pid={:?} caps={}",
                pid_opt,
                snap.capabilities.len()
            );
            return;
        }
        return misused("res", "snapshot [pid]");
    }
    if token_eq(c0, "diag") {
        if token_count >= 2 && token_eq(token_buf[1], "snapshot") {
            let max_entries = if token_count >= 3 {
                token_parse_usize(token_buf[2]).unwrap_or(DIAG_SNAPSHOT_DEFAULT_ENTRIES)
            } else {
                DIAG_SNAPSHOT_DEFAULT_ENTRIES
            };
            run_diag_snapshot(max_entries);
        } else {
            misused("diag", "snapshot [max_entries]");
        }
        return;
    }
    if dispatch_net_udp_command(c0, &token_buf[..token_count], token_count) {
        return;
    }

    if token_eq(c0, "ringstat") {
        // Stdout リングの状態を確認
        unsafe {
            let cap = stdout_ring::STDOUT_RING.hdr.size as usize;
            let prod = stdout_ring::STDOUT_RING
                .hdr
                .prod
                .load(core::sync::atomic::Ordering::Acquire) as usize;
            let cons = stdout_ring::STDOUT_RING
                .hdr
                .cons
                .load(core::sync::atomic::Ordering::Acquire) as usize;
            framebuffer::write_str("ring size=");
            write_dec_u32(cap as u32);
            framebuffer::write_str(" prod=");
            write_dec_u32(prod as u32);
            framebuffer::write_str(" cons=");
            write_dec_u32(cons as u32);
            framebuffer::write_str(" used=");
            let used = if prod >= cons {
                prod - cons
            } else {
                cap - (cons - prod)
            };
            write_dec_u32(used as u32);
            framebuffer::write_str(
                "
",
            );
        }
        return;
    }
    if token_eq(c0, "rebind_stdout") {
        stdout_ring::init_and_bind();
        framebuffer::write_str("出力のリングをつなぎ直しました。\n");
        return;
    }

    if token_eq(c0, "wayland") {
        // Experimental: the same probe over shared-page rings (no AF_UNIX).
        if token_count == 4
            && token_eq(token_buf[1], "probe")
            && token_eq(token_buf[2], "xdg-toplevel")
            && token_eq(token_buf[3], "channel")
        {
            let queued = wayland_probe_xdg_toplevel_channel();
            crate::trace::klog2::emit_app_effect_observed(
                linebuf_seq,
                WAYLAND_PROBE_QUEUE_EFFECT_CODE_V1,
                if queued { 2 } else { 3 },
                0,
                0,
            );
            crate::trace::klog2::request_artifact_stream_snapshot_freeze();
            return;
        }
        if token_count == 3
            && token_eq(token_buf[1], "probe")
            && token_eq(token_buf[2], "xdg-toplevel")
        {
            let queued = wayland_probe_xdg_toplevel();
            crate::trace::klog2::emit_app_effect_observed(
                linebuf_seq,
                WAYLAND_PROBE_QUEUE_EFFECT_CODE_V1,
                if queued { 2 } else { 3 },
                0,
                0,
            );
            crate::trace::klog2::request_artifact_stream_snapshot_freeze();
        } else {
            misused("wayland", "probe xdg-toplevel");
        }
        return;
    }

    if dispatch_proc_surface_commands(c0, &token_buf[..token_count], token_count) {
        return;
    }
    if dispatch_spawn_import_commands(
        cmd,
        c0,
        &token_buf[..token_count],
        token_count,
        dispatch_seq,
        dispatch_source,
    ) {
        return;
    }
    if dispatch_system_ui_commands(c0, &token_buf[..token_count], token_count) {
        return;
    }
    if token_eq(c0, "pkg") {
        pkg_command(&token_buf[..token_count]);
        return;
    }
    if token_eq(c0, "update") {
        update_command(&token_buf[1..token_count]);
        return;
    }
    if token_eq(c0, "licences") {
        if !crate::shell::licences::print(&token_buf[..token_count], framebuffer::write_str) {
            note_outcome(Outcome::Misused);
        }
        return;
    }
    if token_eq(c0, "ime") {
        ime_command(&token_buf[..token_count]);
        return;
    }
    let word: String = c0.iter().collect();
    // The near name below the error, and Tab at the next prompt to fix the
    // line with it.
    let near = crate::shell::assist_live::offer_near(c0);
    framebuffer::write_str(&crate::shell::outcome::unknown(&word, near.as_deref()));
    note_outcome(Outcome::Unknown);
}

/// A line the system's shell runs (`shell::shell_line`).
fn shell_line_command(line: &[char]) {
    use crate::runtime::launch_report::{PROGRAM_PAGES, room_for};
    let label = crate::shell::shell_line::label(line);
    let text: String = line.iter().collect();
    let start = || {
        room_for(&label, PROGRAM_PAGES)?;
        let shell = crate::shell::program_catalog::find_program("bash")
            .ok_or_else(|| String::from("シェル（bash）がこのシステムにありません"))?;
        crate::runtime::run_job::start_line(&label, &shell.path, text.trim())
    };
    match start() {
        Ok(()) => goes_on(),
        Err(why) => fail(&label, &why),
    }
}

/// A whole file of the image, read the way the program list reads it. None
/// when it is missing or larger than a package store's record can be.
fn pkg_read_image_file(path: &str) -> Option<alloc::vec::Vec<u8>> {
    const CHUNK: usize = 64 * 1024;
    const MAX: usize = 32 * 1024 * 1024;
    let mut bytes = alloc::vec::Vec::new();
    let mut buf = alloc::vec![0u8; CHUNK];
    loop {
        match ioos::elf::read_rootfs_at_kernel_first(path, bytes.len(), &mut buf) {
            Ok(0) => return Some(bytes),
            Ok(n) => bytes.extend_from_slice(&buf[..n.min(CHUNK)]),
            Err(_) if bytes.is_empty() => return None,
            Err(_) => return Some(bytes),
        }
        if bytes.len() > MAX {
            return None;
        }
    }
}

/// The desktop disk as `pkg` reads and writes it: StorageOS's raw block
/// requests on the same channel as the named files.
struct PkgDisk;

impl crate::shell::pkg::Disk for PkgDisk {
    fn read(&mut self, lba: u64, blocks: u32) -> Option<alloc::vec::Vec<u8>> {
        crate::storage::persistence::read_disk_blocks(lba, blocks).ok()
    }

    fn read_span(&mut self, lba: u64, sectors: u64) -> Option<alloc::vec::Vec<u8>> {
        crate::storage::persistence::read_disk_span(lba, sectors).ok()
    }

    fn ends_before(&mut self, lba: u64) -> bool {
        crate::storage::persistence::read_disk_blocks(lba, 1)
            == Err(crate::storage::persistence::Error::OutOfRange)
    }

    fn write(&mut self, lba: u64, data: &[u8]) -> Result<(), alloc::string::String> {
        crate::storage::persistence::write_disk_blocks(lba, data)
            .map_err(|e| alloc::format!("{e:?}"))
    }
}

/// `pkg`: the packages of this guest (`shell::pkg`).
fn pkg_command(tokens: &[&[char]]) {
    use crate::shell::pkg::{FORMS, Io, Refusal, Start, run, start, wants_json};
    let json = wants_json(tokens);
    let mut disk = PkgDisk;
    let has_disk = crate::storage::persistence::channel_mapped();
    let mut now = crate::orchestrator::monotonic_ms;
    // With --json the lines also go to the serial log, so a host-side agent can read them.
    let mut write = |text: &str| {
        if let Some(machine) = text.strip_prefix(crate::shell::pkg::MACHINE_COPY) {
            crate::serial_print!("[PKG][JSON] {}", machine);
            return;
        }
        framebuffer::write_str(text);
        if json {
            crate::serial_print!("[PKG][JSON] {}", text);
        }
    };
    let mut io = Io {
        read: &mut pkg_read_image_file,
        disk: if has_disk {
            Some(&mut disk as &mut dyn crate::shell::pkg::Disk)
        } else {
            None
        },
        now_ms: &mut now,
        write: &mut write,
    };
    let result = if tokens.get(1).is_some_and(|verb| token_eq(verb, "run")) {
        match start(tokens, &mut io) {
            Ok(Start::Kex(launch)) => pkg_start(launch),
            Ok(Start::Run { said, line }) => {
                framebuffer::write_str(&alloc::format!("{said}\n"));
                let chars: alloc::vec::Vec<char> = line.chars().collect();
                // `run` が行の状態（終わるまで続く、など）を決める。
                dispatch_program_command(&chars);
                return;
            }
            Err(why) => Err(why),
        }
    } else {
        run(tokens, &mut io)
    };
    match result {
        Ok(()) => {}
        Err(why) if json => {
            let line = why.json();
            framebuffer::write_str(&line);
            crate::serial_print!("[PKG][JSON] {}", line);
        }
        Err(Refusal::Misused) => misused("pkg", FORMS),
        Err(why) => fail("pkg", &why.message()),
    }
}

/// Once per shell step: the rollbacks the live-swap supervisor reported
/// (`shell::pkg::rollback`), followed in the package store on the desktop
/// disk. Waits while a named-file request is in flight (the disk's channel
/// answers one request at a time); the request stays queued.
pub(crate) fn pkg_store_requests() {
    use crate::shell::pkg::rollback::{apply, outcome_json, parse_request, supervisor_line};
    if crate::storage::persistence::has_pending_wait() {
        return;
    }
    while let Some(words) = crate::runtime::run_job::take_store_request() {
        let request = match parse_request(&words) {
            Ok(request) => request,
            Err(why) => {
                crate::serial_println!("[PKG][ROLLBACK] refused a request ({why}): {words}");
                continue;
            }
        };
        let result = if crate::storage::persistence::channel_mapped() {
            let mut disk = PkgDisk;
            apply(&request, &mut disk)
        } else {
            Err(crate::shell::pkg::Refusal::Coded {
                code: "PKG_GUEST_NO_STORE_DISK",
                message: alloc::string::String::from("デスクトップのディスクがつながっていない"),
                next: "置き場のディスクで起動する",
            })
        };
        crate::serial_print!("[PKG][JSON] {}", outcome_json(&request, &result));
        let fed = crate::runtime::run_job::feed_job(
            crate::shell::pkg::SUPERVISOR_JOB,
            supervisor_line(&request, &result).as_bytes(),
        );
        crate::serial_println!(
            "[PKG][ROLLBACK] service={} version={} state={} told_supervisor={}",
            request.service,
            request.version,
            match &result {
                Ok(outcome) => outcome.state,
                Err(_) => "failed",
            },
            u8::from(fed.is_ok())
        );
    }
}

/// The desktop's side of `shell::pkg::live`.
struct PkgDesk {
    disk: PkgDisk,
    ground: PkgGround,
    kernel: PkgKernel,
    /// Reading the store may wait (a key was just pressed).
    later: bool,
}

/// The memory new code of the desktop goes to (`shell::pkg::core_code`).
struct PkgGround;

#[cfg(all(
    target_arch = "aarch64",
    target_os = "none",
    not(feature = "resident-images")
))]
impl crate::shell::pkg::core_code::Ground for PkgGround {
    fn own(&self, start: u64, length: u64) -> Option<&[u8]> {
        use kagiroi_pkg_format::live_code::{PAGE, lies_in_image};
        let image = crate::runtime::r#loop::live::started();
        if image.end.checked_sub(image.start)? < PAGE {
            return None;
        }
        // SAFETY: the image this desktop was started with begins with its
        // header, in its constants, and stays for the whole run.
        let head = unsafe { core::slice::from_raw_parts(image.start as *const u8, PAGE as usize) };
        // SAFETY: inside one part of that image no one writes. An update made
        // for another image may name the unmapped addresses between two.
        lies_in_image(head, start, length)
            .then(|| unsafe { core::slice::from_raw_parts(start as *const u8, length as usize) })
    }

    fn take(&mut self, address: u64) -> bool {
        use libos_common::cap::Perm;
        // One page brings the block it lies in, cleared and not executable.
        kagiroi_compat_rt::exo_alloc_and_map_rootless(address as usize, Perm::R | Perm::W).is_ok()
    }

    fn fill(&mut self, address: u64, bytes: &[u8]) {
        // SAFETY: blocks from `take`, which nothing else knows of yet.
        unsafe {
            core::ptr::copy_nonoverlapping(bytes.as_ptr(), address as *mut u8, bytes.len());
        }
    }

    fn settle(&mut self, segment: &kagiroi_pkg_format::live_code::Segment) -> bool {
        use abi::linux_memory::{PROT_EXEC, PROT_READ, PROT_WRITE};
        use kagiroi_pkg_format::live_code::Access;
        let access = match segment.access {
            Access::Code => PROT_READ | PROT_EXEC,
            Access::Constants => PROT_READ,
            Access::Data => PROT_READ | PROT_WRITE,
        };
        let blocks = segment.blocks();
        // SAFETY: the blocks are whole, this program's own and written.
        let answer = unsafe {
            kagiroi_rt::sys::raw_syscall3(
                abi::syscall::SYS_MPROTECT,
                blocks.start as usize,
                (blocks.end - blocks.start) as usize,
                (access | abi::syscall::PROT_SETTLED_V1) as usize,
            )
        };
        answer == 0
    }

    fn give_back(&mut self, address: u64) {
        let block = kagiroi_pkg_format::live_code::BLOCK as usize;
        if let Err(why) = kagiroi_compat_rt::sys_munmap(address as usize, block) {
            crate::serial_println!("[UPDATE] a block of code stays: {address:#x} {why:?}");
        }
    }

    fn switch(&mut self, change: crate::shell::pkg::core_code::Change) {
        // SAFETY: `Core` checked the code against this run before.
        unsafe { crate::runtime::r#loop::live::switch(change) }
    }

    fn keep(&mut self) {
        crate::runtime::r#loop::live::keep();
    }

    fn outcome(&mut self) -> Option<crate::shell::pkg::core_code::Outcome> {
        crate::runtime::r#loop::live::take_outcome().inspect(|_| draw_anew())
    }
}

/// Newer Kernel code goes to the Kernel (`abi::kernel_code`).
struct PkgKernel;

#[cfg(all(
    target_arch = "aarch64",
    target_os = "none",
    not(feature = "resident-images")
))]
/// Where the version is entered that the Kernel was last told to run.
static KERNEL_ENTRY: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

#[cfg(all(
    target_arch = "aarch64",
    target_os = "none",
    not(feature = "resident-images")
))]
/// Whether the Kernel took up a version, for the next step.
static KERNEL_ANSWER: crate::util::sync::Mutex<Option<crate::shell::pkg::core_code::Outcome>> =
    crate::util::sync::Mutex::new(None);

#[cfg(all(
    target_arch = "aarch64",
    target_os = "none",
    not(feature = "resident-images")
))]
impl PkgKernel {
    fn ask(op: u64, first: u64, second: u64) -> Result<(), alloc::string::String> {
        use abi::errno::{EBUSY, ENODEV, ENOSYS, EPERM, ESTALE};
        // SAFETY: the Kernel reads `second` bytes at `first`, which the
        // callers borrow, or takes both as numbers.
        let answer = unsafe {
            kagiroi_rt::sys::raw_syscall3(
                abi::syscall::SYS_EXO_KERNEL_CODE_V1,
                op as usize,
                first as usize,
                second as usize,
            )
        };
        Err(match -answer {
            0 => return Ok(()),
            EPERM | ESTALE => "この更新は、いまの起動のために作られたものではない".into(),
            EBUSY => "新しいコードを置く場所が足りない（再起動すると入る）".into(),
            ENODEV | ENOSYS => "このカーネルは、動かしたままの更新に対応していない".into(),
            errno => alloc::format!("カーネルが受け取らない（{errno}）"),
        })
    }
}

#[cfg(all(
    target_arch = "aarch64",
    target_os = "none",
    not(feature = "resident-images")
))]
impl crate::shell::pkg::core_code::Ground for PkgKernel {
    fn begin(&mut self, page: &[u8]) -> Result<u64, alloc::string::String> {
        use abi::kernel_code as wire;
        let head = page
            .first_chunk()
            .and_then(wire::Head::decode)
            .ok_or("見出しを読めない")?;
        Self::ask(wire::OP_BEGIN, page.as_ptr() as u64, page.len() as u64)?;
        Ok(head.vectors)
    }

    fn hand(&mut self, bytes: &[u8]) -> Result<(), alloc::string::String> {
        use abi::kernel_code as wire;
        bytes
            .chunks(wire::PART_MAX)
            .try_for_each(|part| Self::ask(wire::OP_PART, part.as_ptr() as u64, part.len() as u64))
    }

    fn switch(&mut self, change: crate::shell::pkg::core_code::Change) {
        use crate::shell::pkg::core_code::{Outcome, Rebuilt};
        let how = u64::from(change.again) * abi::kernel_code::RUN_RESTARTS;
        let answer = match Self::ask(abi::kernel_code::OP_RUN, change.to.entry, how) {
            Ok(()) => {
                KERNEL_ENTRY.store(change.to.entry, core::sync::atomic::Ordering::Relaxed);
                Outcome::Went(Rebuilt::default())
            }
            Err(why) => Outcome::Stayed(why),
        };
        *KERNEL_ANSWER.lock() = Some(answer);
    }

    fn outcome(&mut self) -> Option<crate::shell::pkg::core_code::Outcome> {
        KERNEL_ANSWER.lock().take()
    }

    fn keep(&mut self) {
        // It runs already; only what happens when it stops is new.
        let _ = Self::ask(
            abi::kernel_code::OP_RUN,
            KERNEL_ENTRY.load(core::sync::atomic::Ordering::Relaxed),
            abi::kernel_code::RUN_RESTARTS,
        );
    }
}

/// The version that goes on draws the whole desktop once.
#[cfg(all(
    target_arch = "aarch64",
    target_os = "none",
    not(feature = "resident-images")
))]
fn draw_anew() {
    use crate::ui::{compositor, runtime, window};
    window::shell_code_changed();
    compositor::force_full_next_tag("live-code");
    compositor::mark_dirty_tag("live-code");
    runtime::request_render(runtime::RenderRequest::force_full("live-code"));
}

/// The running desktop's place in the package store.
static LIVE: crate::util::sync::Mutex<crate::shell::pkg::live::Live> =
    crate::util::sync::Mutex::new(crate::shell::pkg::live::Live::new());
/// Pressed on a notice or in the updates view, for the next step.
static ASKED: crate::util::sync::Mutex<Option<crate::shell::pkg::live::Ask>> =
    crate::util::sync::Mutex::new(None);

impl crate::shell::pkg::live::Desk for PkgDesk {
    fn disk(&mut self) -> Option<&mut dyn crate::shell::pkg::Disk> {
        use crate::storage::persistence::{channel_mapped, has_pending_wait};
        (!self.later && channel_mapped() && !has_pending_wait()).then_some(&mut self.disk)
    }

    fn machine(
        &mut self,
        part: crate::shell::pkg::core_code::Part,
    ) -> Option<(
        Option<&mut dyn crate::shell::pkg::Disk>,
        &mut dyn crate::shell::pkg::core_code::Ground,
    )> {
        use crate::storage::persistence::{channel_mapped, has_pending_wait};
        #[cfg(all(
            target_arch = "aarch64",
            target_os = "none",
            not(feature = "resident-images")
        ))]
        {
            use crate::shell::pkg::core_code::Part;
            let free = channel_mapped() && !has_pending_wait();
            #[cfg(feature = "live-sentence-trial")]
            let free = free && !crate::runtime::live_trial::holds();
            let disk = free.then_some(&mut self.disk as &mut dyn crate::shell::pkg::Disk);
            Some(match part {
                Part::Desktop => (disk, &mut self.ground),
                Part::Kernel => (disk, &mut self.kernel),
            })
        }
        #[cfg(not(all(
            target_arch = "aarch64",
            target_os = "none",
            not(feature = "resident-images")
        )))]
        {
            let _ = (
                channel_mapped,
                has_pending_wait,
                &self.ground,
                &self.kernel,
                part,
            );
            None
        }
    }

    fn supervisor_runs(&mut self) -> bool {
        crate::runtime::run_job::runs(crate::shell::pkg::SUPERVISOR_JOB)
    }

    fn start_supervisor(&mut self, program: &str) -> Result<(), alloc::string::String> {
        let words = [
            libos_common::app_net_grant::dawn_run::PYTHON,
            "-I",
            "-S",
            "-B",
            program,
            "--background",
        ]
        .map(alloc::string::String::from);
        crate::runtime::run_job::start_background(crate::shell::pkg::SUPERVISOR_JOB, &words)
    }

    fn feed_supervisor(&mut self, bytes: &[u8]) -> bool {
        crate::runtime::run_job::feed_job(crate::shell::pkg::SUPERVISOR_JOB, bytes).is_ok()
    }

    fn next_event(&mut self) -> Option<alloc::string::String> {
        crate::runtime::run_job::take_live_event()
    }

    fn notice(
        &mut self,
        tone: crate::shell::pkg::live::Tone,
        text: &str,
        leads: crate::shell::pkg::live::Leads,
    ) {
        use crate::shell::pkg::live::{Leads, Tone};
        use crate::ui::shell::{ShellNoticeKindV1 as Kind, ShellNoticeOpenV1 as Open};
        crate::ui::shell_feed::notify_opening(
            match tone {
                Tone::Info => Kind::Info,
                Tone::Ok => Kind::Ok,
                Tone::Attention => Kind::Attention,
            },
            &version_times(text).unwrap_or_else(|| text.into()),
            match leads {
                Leads::Nowhere => Open::Nothing,
                Leads::Look => Open::Update,
                Leads::Apply(told) => Open::UpdateApply(told),
                Leads::Again { launch, back } => Open::Again { launch, back },
            },
        );
    }

    fn record(&mut self, line: &str) {
        crate::serial_print!("[UPDATE] {}", line);
    }

    fn clock(&mut self) -> alloc::string::String {
        crate::ui::shell::shell_clock_line(
            crate::ui::shell_feed::snapshot().wall_clock_s,
            crate::ui::shell::shell_config().utc_offset_min,
        )
    }

    fn programs(&mut self, programs: alloc::vec::Vec<crate::ui::shell::ShellInstalledV1>) {
        crate::shell::program_catalog::set_installed(&programs);
        crate::ui::shell_dock::set_programs(programs);
    }

    fn open_again(&mut self, launch: u64) {
        crate::runtime::launch_report::open_again(launch);
    }
}

/// What a person is shown for the versions the Mac's tool named by the time.
fn version_times(text: &str) -> Option<alloc::string::String> {
    crate::ui::shell::shell_version_times(
        text,
        crate::ui::shell_feed::snapshot().wall_clock_s,
        crate::ui::shell::shell_config().utc_offset_min,
    )
}

/// `update`: what arrived from the host, and one step back.
fn update_command(words: &[&[char]]) {
    use crate::shell::pkg::{Refusal, live::FORMS};
    let words: alloc::vec::Vec<alloc::string::String> =
        words.iter().map(|word| word.iter().collect()).collect();
    let words: alloc::vec::Vec<&str> = words.iter().map(|word| word.as_str()).collect();
    let mut desk = PkgDesk {
        disk: PkgDisk,
        ground: PkgGround,
        kernel: PkgKernel,
        later: false,
    };
    let result = LIVE
        .lock()
        .command(&words, &mut desk, &mut |text| framebuffer::write_str(text));
    match result {
        Ok(()) => {}
        Err(Refusal::Misused) => misused("update", FORMS),
        Err(why) => fail("update", &why.message()),
    }
}

/// Once per shell step: the running desktop follows the package store.
pub(crate) fn pkg_live_step(now_ms: u64) {
    if !matches!(
        crate::orchestrator::orchestrator_state(),
        crate::orchestrator::OrchestratorState::Runtime
    ) {
        return;
    }
    let mut live = LIVE.lock();
    if let Some(ask) = ASKED.lock().take() {
        live.asked(ask);
    }
    // The city shows the same board as light on its towers.
    let open = matches!(
        crate::ui::shell::shell_ui().view,
        crate::ui::shell::ShellViewV1::Updates | crate::ui::shell::ShellViewV1::City
    );
    #[cfg(feature = "live-sentence-trial")]
    crate::runtime::live_trial::reads(live.read());
    let mut desk = PkgDesk {
        disk: PkgDisk,
        ground: PkgGround,
        kernel: PkgKernel,
        // The press itself is input: what it asked for does not wait.
        later: !live.hurries(open) && crate::ui::runtime::input_recent(now_ms, 500),
    };
    live.step(now_ms, &mut desk);
    let board = open.then(|| live.board(&mut desk).worded(version_times));
    crate::ui::shell_feed::note_updates(
        board.and_then(|board| crate::ui::shell::set_shell_updates(board, now_ms)),
        live.waits(),
    );
    let offered = live.offered();
    drop(live);
    crate::ui::shell_toast::settled(
        |open| matches!(open, crate::ui::shell::ShellNoticeOpenV1::UpdateApply(told) if offered != Some(told)),
    );
}

/// A press in the updates view, or on a notice about an update: done in the
/// next step.
pub(crate) fn pkg_live_press(press: crate::ui::shell::ShellUpdatesPressV1) {
    use crate::shell::pkg::live::Ask;
    use crate::ui::shell::ShellUpdatesPressV1 as Press;
    use kagiroi_pkg_format::Profile;
    *ASKED.lock() = Some(match press {
        Press::Apply(told) => Ask::Apply(told),
        Press::Undo => Ask::Undo,
        Press::Auto(on) => Ask::Auto(on),
        Press::Go(true, number) => Ask::Go(Profile::User, number),
        Press::Go(false, number) => Ask::Go(Profile::System, number),
        Press::Put(mark) => Ask::Put(mark),
        Press::Take(mark) => Ask::Take(mark),
        // The view's own, and what a terminal runs.
        Press::Moment(..)
        | Press::Open(_)
        | Press::Start(_)
        | Press::Page(_)
        | Press::Leaf(_)
        | Press::Pick(_) => return,
    });
}

/// The program of `package`, opened as `launch`, ended; `fell` says why, when
/// nobody ended it.
pub(crate) fn pkg_live_ended(package: &str, launch: u64, fell: Option<alloc::string::String>) {
    let now_ms = crate::orchestrator::monotonic_ms();
    LIVE.lock().ended(package, launch, fell, now_ms);
}

/// "前の版に戻す" on the card of a program that fell: this generation is in
/// use from the next step on, and the program opens again.
pub(crate) fn pkg_live_back(own: bool, number: u64, launch: u64) {
    use kagiroi_pkg_format::Profile;
    let profile = if own { Profile::User } else { Profile::System };
    *ASKED.lock() = Some(crate::shell::pkg::live::Ask::Back(profile, number, launch));
}

/// When `pkg_live_step` wants to be called again.
pub(crate) fn pkg_live_next(now_ms: u64) -> Option<u64> {
    if ASKED.lock().is_some() {
        return Some(now_ms);
    }
    LIVE.lock().next_look(now_ms)
}

/// Asks OrchestratorOS to start a checked `kex` entry. The hash it is held
/// to is the KEX image's own digest.
fn pkg_start(launch: crate::shell::pkg::Launch) -> Result<(), crate::shell::pkg::Refusal> {
    use crate::shell::pkg::Refusal;
    let failed = |why: &str| Refusal::Failed(alloc::format!("{}: {why}", launch.name));
    let digest = ioos::kex::parse_kex(&launch.image)
        .and_then(|image| image.verified_image_digest())
        .map_err(|_| failed("KEX として読めない"))?;
    let mut request = libos_common::spawn_request::SpawnRequestBuilderV2::new();
    request
        .set_runtime(launch.runtime)
        .set_entry_kind(launch.entry)
        .set_sandbox_service(SandboxServiceKind::USER)
        .set_integrity_policy(IntegrityPolicy::REQUIRE_HASH)
        .set_integrity_hash(&digest)
        .set_image(ImageKind::KEX, &launch.image);
    let payload = request
        .build()
        .map_err(|_| failed("起動の要求を組み立てられない"))?;
    if !crate::orchestrator::spawn::spawn_enqueue_payload(payload, "shell_pkg_run", None) {
        return Err(failed("起動の要求を出せない"));
    }
    framebuffer::write_str(&alloc::format!(
        "{} を起動する（{}、{} バイト）。この形（kex）は、触れるファイルをまだ絞っていない\n",
        launch.name,
        launch.path,
        launch.image.len()
    ));
    Ok(())
}
