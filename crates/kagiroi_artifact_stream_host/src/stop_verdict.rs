//! Host decoder and `StopVerdictV1` for the unified Kernel stop record.
//!
//! One symbol (`KAGIROI_STOP_V1`), one decoder, one verdict. The verdict
//! classifies every paused core as Idle, Stopped, Progressing, Partial or
//! Unexplained and fails closed (`UNEXPLAINED_STOP`) when any core is not
//! explained by a fixed idle symbol, a complete stop slot inside the stop
//! primitive, or a fresh progress stamp. It is diagnostic only: never
//! acceptance, release proof or direct-merge authority.
use abi::stop_record::{self as w, SlotV1, StopRecordV1};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

pub const SCHEMA: &str = "kagiroi.stop_verdict.v1";
pub const DICTIONARY_SCHEMA: &str = "kagiroi.stop_reason_dictionary.v1";
pub const DICTIONARY_PATH: &str = "gen/kernel_stop_reasons.json";
pub const REASON_SOURCE_PATH: &str = "kernel/src/stop/reason.rs";
/// Default definition of a fresh progress stamp: within one second of counter
/// ticks (header frequency) of the newest stamp on any core. A definition of
/// the verdict, never a pass condition of the run.
pub const DEFAULT_PROGRESS_DEADLINE_SECONDS: u64 = 1;

/// Symbols whose code is the fixed idle entry. A paused PC inside them is an
/// idle core; the secondary loop is the only Kernel idle loop.
pub const IDLE_SYMBOLS: [&str; 2] = [
    "__kagiroi_secondary_idle_loop",
    "wait_for_interrupt_preserving_exception_return",
];

fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

/// Generates the reason dictionary from `kernel/src/stop/reason.rs`. Every
/// `pub(crate) enum` must have exactly one `StopReasonV1` impl naming a known
/// domain; discriminants are explicit, nonzero and unique per enum.
pub fn generate_dictionary(source: &str) -> Result<Value> {
    let mut enums: Vec<(String, Vec<Value>)> = Vec::new();
    let mut domains: Vec<(String, String)> = Vec::new();
    let mut current: Option<(String, Vec<Value>)> = None;
    let mut pending_impl: Option<String> = None;
    for (index, line) in source.lines().enumerate() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("pub(crate) enum ") {
            ensure!(
                current.is_none(),
                "nested reason enum at line {}",
                index + 1
            );
            let name = rest.trim_end_matches('{').trim();
            ensure!(name.ends_with("StopReason"), "reason enum name {name}");
            current = Some((name.to_owned(), Vec::new()));
            continue;
        }
        if let Some((name, variants)) = current.as_mut() {
            if trimmed == "}" {
                ensure!(!variants.is_empty(), "empty reason enum {name}");
                enums.push(current.take().unwrap());
                continue;
            }
            let (variant, value) = trimmed
                .trim_end_matches(',')
                .split_once(" = ")
                .with_context(|| format!("reason variant without discriminant: {trimmed}"))?;
            let code: u32 = value.parse().context("reason discriminant")?;
            ensure!(code != 0, "zero reason discriminant {name}::{variant}");
            ensure!(
                variants
                    .iter()
                    .all(|v| v["code"] != code && v["name"] != variant),
                "duplicate reason {name}::{variant}"
            );
            variants.push(json!({"code": code, "name": variant, "line": index + 1}));
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("impl StopReasonV1 for ") {
            pending_impl = Some(rest.trim_end_matches('{').trim().to_owned());
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("const DOMAIN: StopDomain = StopDomain::") {
            let name = pending_impl
                .take()
                .context("DOMAIN outside StopReasonV1 impl")?;
            domains.push((name, rest.trim_end_matches(';').to_owned()));
        }
    }
    ensure!(current.is_none(), "unterminated reason enum");
    let mut rows = Vec::new();
    for (name, variants) in enums {
        let matching: Vec<_> = domains
            .iter()
            .filter(|(enum_name, _)| *enum_name == name)
            .collect();
        ensure!(
            matching.len() == 1,
            "reason enum {name} needs exactly one StopReasonV1 impl"
        );
        let domain_name = &matching[0].1;
        let domain = w::StopDomain::ALL
            .iter()
            .find(|domain| domain.name() == domain_name)
            .with_context(|| format!("unknown StopDomain::{domain_name}"))?;
        rows.push(json!({
            "domain": domain.name(),
            "domain_code": *domain as u64,
            "enum": name,
            "reasons": variants,
        }));
    }
    let mut seen = std::collections::BTreeSet::new();
    for row in &rows {
        ensure!(
            seen.insert(row["domain_code"].as_u64()),
            "duplicate domain {}",
            row["domain"]
        );
    }
    ensure!(
        domains.len() == rows.len(),
        "StopReasonV1 impl without enum"
    );
    rows.sort_by_key(|row| row["domain_code"].as_u64());
    Ok(json!({
        "schema": DICTIONARY_SCHEMA,
        "source": {"path": REASON_SOURCE_PATH, "sha256": sha256_hex(source.as_bytes())},
        "domains": rows,
        "role": "diagnostic_fallback",
        "acceptance_eligible": false,
        "release_proof": false,
    }))
}

/// Canonical file bytes of a generated dictionary.
pub fn render_dictionary(dictionary: &Value) -> Result<String> {
    Ok(serde_json::to_string_pretty(dictionary)? + "\n")
}

fn reason_name(dictionary: Option<&Value>, domain: w::StopDomain, code: u32) -> Option<String> {
    dictionary?["domains"]
        .as_array()?
        .iter()
        .find(|row| row["domain_code"].as_u64() == Some(domain as u64))?["reasons"]
        .as_array()?
        .iter()
        .find(|reason| reason["code"].as_u64() == Some(u64::from(code)))?["name"]
        .as_str()
        .map(str::to_owned)
}

/// Best-effort readable path of a Rust v0 or legacy mangled symbol: the
/// length-prefixed identifiers in order. Diagnostic text only.
pub fn approximate_symbol_path(symbol: &str) -> String {
    // Unmangled names (asm labels, `no_mangle` items) are already readable.
    let Some(body) = symbol
        .strip_prefix("_R")
        .or_else(|| symbol.strip_prefix("_ZN"))
    else {
        return symbol.to_owned();
    };
    let bytes = body.as_bytes();
    let mut parts: Vec<&str> = Vec::new();
    let mut index = 0;
    // End of the last identifier: a length prefix may follow an identifier
    // that itself ends in a digit (`7aarch648usermode`).
    let mut boundary = 0;
    while index < bytes.len() {
        // A v0 disambiguator `s<base62>_` after a crate root (`C`) or an
        // impl path (`M`, `X`, `Y`) carries no identifier.
        if bytes[index] == b's'
            && index > 0
            && matches!(bytes[index - 1], b'C' | b'M' | b'X' | b'Y')
        {
            if let Some(end) = body[index + 1..].find('_') {
                index += end + 2;
                continue;
            }
        }
        if bytes[index].is_ascii_digit()
            && (index == 0 || index == boundary || !bytes[index - 1].is_ascii_digit())
        {
            let start = index;
            while index < bytes.len() && bytes[index].is_ascii_digit() {
                index += 1;
            }
            let Ok(length) = body[start..index].parse::<usize>() else {
                break;
            };
            let begin = if bytes.get(index) == Some(&b'_') {
                index + 1
            } else {
                index
            };
            let end = begin + length;
            if length == 0 || end > bytes.len() {
                index += 1;
                continue;
            }
            let ident = &body[begin..end];
            if !ident.starts_with(|c: char| c.is_ascii_digit())
                && ident.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
            {
                parts.push(ident);
                index = end;
                boundary = end;
                continue;
            }
        }
        index += 1;
    }
    if parts.is_empty() {
        symbol.to_owned()
    } else {
        parts.join("::")
    }
}

/// Function symbols of a sealed ELF, sorted by address: (start, size, name).
/// Unsized asm labels (`_start`, vector entries) count: `is_definition` would
/// drop every size-0 `STT_NOTYPE` label, so section membership decides.
pub fn function_symbols(elf: &[u8]) -> Result<Vec<(u64, u64, String)>> {
    use object::{Object, ObjectSymbol, SymbolKind};
    let file = object::File::parse(elf).context("parse sealed Kernel ELF")?;
    let mut symbols: Vec<(u64, u64, String)> = file
        .symbols()
        .filter(|symbol| {
            matches!(
                symbol.kind(),
                SymbolKind::Text | SymbolKind::Label | SymbolKind::Unknown
            ) && symbol.section_index().is_some()
        })
        .filter_map(|symbol| {
            Some((
                symbol.address(),
                symbol.size(),
                symbol.name().ok()?.to_owned(),
            ))
        })
        .filter(|(address, _, name)| *address != 0 && !name.is_empty() && !name.starts_with('$'))
        .collect();
    symbols.sort();
    Ok(symbols)
}

/// Data object symbols (statics) of a sealed ELF, sorted by address. Lock ids
/// are addresses of statics, so they resolve here, not to the nearest label.
pub fn data_symbols(elf: &[u8]) -> Result<Vec<(u64, u64, String)>> {
    use object::{Object, ObjectSymbol, SymbolKind};
    let file = object::File::parse(elf).context("parse sealed Kernel ELF")?;
    let mut symbols: Vec<(u64, u64, String)> = file
        .symbols()
        .filter(|symbol| symbol.kind() == SymbolKind::Data && symbol.section_index().is_some())
        .filter_map(|symbol| {
            Some((
                symbol.address(),
                symbol.size(),
                symbol.name().ok()?.to_owned(),
            ))
        })
        .filter(|(address, size, name)| *address != 0 && *size != 0 && !name.is_empty())
        .collect();
    symbols.sort();
    Ok(symbols)
}

fn containing<'a>(
    symbols: &'a [(u64, u64, String)],
    address: u64,
) -> Option<&'a (u64, u64, String)> {
    let index = symbols.partition_point(|(start, _, _)| *start <= address);
    symbols[..index].iter().rev().find(|(start, size, _)| {
        address >= *start && (*size == 0 || address < start.saturating_add(*size))
    })
}

/// A return address names its call site: the call may be the last
/// instruction of a function that never returns, so the address itself can be
/// the first instruction of the next function. Look up `address - 1`.
fn symbolize_return(symbols: Option<&[(u64, u64, String)]>, address: u64) -> Value {
    match symbols.and_then(|symbols| containing(symbols, address.saturating_sub(1))) {
        Some((start, _, name)) => json!({
            "address": format!("{address:#x}"),
            "symbol": name,
            "offset": address - start,
            "path": approximate_symbol_path(name),
        }),
        None => json!({"address": format!("{address:#x}"), "symbol": null}),
    }
}

fn symbolize(symbols: Option<&[(u64, u64, String)]>, address: u64) -> Value {
    match symbols.and_then(|symbols| containing(symbols, address)) {
        Some((start, _, name)) => json!({
            "address": format!("{address:#x}"),
            "symbol": name,
            "offset": address - start,
            "path": approximate_symbol_path(name),
        }),
        None => json!({"address": format!("{address:#x}"), "symbol": null}),
    }
}

fn in_named_range(symbols: &[(u64, u64, String)], pc: u64, names: &[&str]) -> Option<String> {
    let found = containing(symbols, pc)?;
    names
        .iter()
        .any(|name| found.2 == *name || found.2.contains(name) || found.2.starts_with(name))
        .then(|| found.2.clone())
        .or_else(|| {
            // `__kagiroi_secondary_idle_loop` is bracketed by begin/end labels.
            let begin = symbols
                .iter()
                .find(|s| s.2 == "__kagiroi_secondary_idle_loop_begin")?;
            let end = symbols
                .iter()
                .find(|s| s.2 == "__kagiroi_secondary_idle_loop_end")?;
            (begin.0 <= pc && pc < end.0).then(|| "__kagiroi_secondary_idle_loop".to_owned())
        })
}

/// Paused per-CPU registers from the QEMU HMP `info registers -a` text.
pub fn parse_registers(text: &str) -> Vec<(usize, Option<u64>, Option<u64>, Option<u64>)> {
    let mut cpus = Vec::new();
    for chunk in text.split("CPU#").skip(1) {
        let Some(index) = chunk
            .split(|c: char| !c.is_ascii_digit())
            .next()
            .and_then(|digits| digits.parse::<usize>().ok())
        else {
            continue;
        };
        let value = |name: &str| {
            chunk
                .split_whitespace()
                .find_map(|token| token.strip_prefix(name))
                .and_then(|hex| u64::from_str_radix(hex, 16).ok())
        };
        cpus.push((index, value("PC="), value("X30="), value("SP=")));
    }
    cpus
}

/// Per-CPU exception level from the QEMU HMP `info registers -a` text: the
/// `ELnh`/`ELnt` token that follows the AArch64 `PSTATE=` word.
pub fn parse_exception_levels(text: &str) -> Vec<(usize, Option<u8>)> {
    let mut cpus = Vec::new();
    for chunk in text.split("CPU#").skip(1) {
        let Some(index) = chunk
            .split(|c: char| !c.is_ascii_digit())
            .next()
            .and_then(|digits| digits.parse::<usize>().ok())
        else {
            continue;
        };
        let level = chunk.split_whitespace().find_map(|token| {
            let rest = token.strip_prefix("EL")?;
            let mut chars = rest.chars();
            let digit = chars.next()?.to_digit(10)?;
            matches!((chars.next(), chars.next()), (Some('h' | 't'), None) if digit <= 3)
                .then_some(digit as u8)
        });
        cpus.push((index, level));
    }
    cpus
}

/// The Kernel's per-core current-PID array (`CORE_CURRENT_PID`): address and
/// size of the unique data symbol whose path has that component.
pub fn core_current_pid_symbol(elf: &[u8]) -> Result<(u64, u64)> {
    let mut found = None;
    for (address, size, name) in data_symbols(elf)? {
        // The legacy mangled path ends with its hash component.
        if approximate_symbol_path(&name)
            .split("::")
            .any(|part| part == "CORE_CURRENT_PID")
        {
            anyhow::ensure!(found.is_none(), "CORE_CURRENT_PID_SYMBOL_AMBIGUOUS");
            found = Some((address, size));
        }
    }
    let (address, size) = found.context("CORE_CURRENT_PID_SYMBOL_MISSING")?;
    anyhow::ensure!(
        size > 0 && size % 4 == 0 && size <= 4 * 64,
        "CORE_CURRENT_PID_SYMBOL_SIZE"
    );
    Ok((address, size))
}

/// One paused CPU, mapped as far as the paused inputs allow. Nothing here is a
/// verdict about which candidate cause holds.
pub fn describe_paused_cpus(
    registers_text: &str,
    core_current_pid: Option<&[u32]>,
    kernel_elf: &[u8],
    orchestrator_elf: Option<&[u8]>,
    orchestrator_pid: u32,
) -> Result<Vec<Value>> {
    let kernel_functions = function_symbols(kernel_elf)?;
    let orchestrator_functions = orchestrator_elf.map(function_symbols).transpose()?;
    Ok(describe_paused_cpus_with(
        registers_text,
        core_current_pid,
        &kernel_functions,
        orchestrator_functions.as_deref(),
        orchestrator_pid,
    ))
}

fn describe_paused_cpus_with(
    registers_text: &str,
    core_current_pid: Option<&[u32]>,
    kernel_functions: &[(u64, u64, String)],
    orchestrator_functions: Option<&[(u64, u64, String)]>,
    orchestrator_pid: u32,
) -> Vec<Value> {
    let levels: std::collections::BTreeMap<usize, Option<u8>> =
        parse_exception_levels(registers_text).into_iter().collect();
    let named = |symbols: &[(u64, u64, String)], pc: u64| {
        containing(symbols, pc).map(
            |(start, _, name)| json!({"symbol":approximate_symbol_path(name),"offset":pc - start}),
        )
    };
    parse_registers(registers_text)
        .into_iter()
        .map(|(cpu, pc, x30, sp)| {
            let level = levels.get(&cpu).copied().flatten();
            let current = core_current_pid.and_then(|pids| pids.get(cpu).copied());
            let (image, symbol) = match (level, pc) {
                (Some(1), Some(pc)) => ("kernel", named(kernel_functions, pc)),
                (Some(0), Some(pc)) if current == Some(orchestrator_pid) => (
                    "orchestrator",
                    orchestrator_functions.and_then(|symbols| named(symbols, pc)),
                ),
                (Some(0), Some(_)) => ("user_image_unresolved", None),
                _ => ("unresolved", None),
            };
            json!({
                "cpu":cpu,"pc":pc,"x30":x30,"sp":sp,"exception_level":level,
                "kernel_current_pid":current,"pid_is_orchestrator":current == Some(orchestrator_pid),
                "pc_image":image,"pc_symbol":symbol,
            })
        })
        .collect()
}

/// Everything a verdict may use. All of it is host-observed data bound to
/// one paused run; nothing here grants authority.
pub struct VerdictInputsV1<'a> {
    pub raw: &'a [u8],
    pub registers_text: Option<&'a str>,
    pub elf: Option<&'a [u8]>,
    pub dictionary: Option<&'a Value>,
    /// The checkout's `kernel/src/stop/reason.rs` digest matched the
    /// dictionary source digest.
    pub dictionary_bound: bool,
    /// (file id, repository-relative path) for the checkout's source files.
    pub files: &'a [(u64, String)],
    /// A non-stopped core whose newest progress stamp is more than this many
    /// counter ticks behind the newest stamp of any core is unexplained. None
    /// uses `DEFAULT_PROGRESS_DEADLINE_SECONDS` of the recorded frequency.
    pub progress_deadline_ticks: Option<u64>,
    /// Reads one little-endian word of guest physical memory (for lock owner
    /// words); None when the RAM is no longer available.
    pub read_word: Option<&'a dyn Fn(u64) -> Option<u64>>,
}

fn record_json(
    record: &StopRecordV1,
    inputs: &VerdictInputsV1<'_>,
    symbols: Option<&[(u64, u64, String)]>,
) -> Value {
    let file = inputs
        .files
        .iter()
        .find(|(id, _)| *id == record.file)
        .map(|(_, path)| path.clone());
    let reason = if inputs.dictionary_bound {
        reason_name(inputs.dictionary, record.domain, record.reason)
    } else {
        None
    };
    let held: Vec<Value> = record
        .held
        .iter()
        .flatten()
        .map(|held| {
            json!({
                "key": held.key,
                "name": w::held_key::name(held.key),
                "value": format!("{:#x}", held.value),
            })
        })
        .collect();
    let hw_names = match record.arch {
        w::Arch::Aarch64 => ["esr", "far", "elr", "spsr", "sp", "lr"],
        w::Arch::X86_64 => ["rip", "cr2", "error_code", "rflags", "rsp", "return"],
    };
    let hw: serde_json::Map<String, Value> = hw_names
        .iter()
        .zip(record.hw)
        .filter_map(|(name, value)| {
            value.map(|value| ((*name).to_owned(), json!(format!("{value:#x}"))))
        })
        .collect();
    json!({
        "seq": record.seq,
        "class": record.class.name(),
        "domain": record.domain.name(),
        "reason_code": record.reason,
        "reason": reason,
        "reason_resolution": if reason.is_some() { "dictionary" } else if inputs.dictionary_bound { "unknown_code" } else { "foreign_source" },
        "site": {
            "file_id": format!("{:#018x}", record.file),
            "file": file,
            "line": record.line,
            "column": record.column,
        },
        "pid": record.pid,
        "counter": record.counter,
        "counter_kind": record.counter_kind.map(w::CounterKind::name),
        "arch": record.arch.name(),
        "held": held,
        "hw": hw,
        "frames": record.frames.iter().flatten().map(|frame| symbolize_return(symbols, *frame)).collect::<Vec<_>>(),
        "cause_core": record.cause_core,
        "lock": record.lock.map(|lock| json!({
            "lock": format!("{:#x}", lock.lock),
            "owner_core": lock.owner_core,
            "owner_file_id": lock.owner_file.map(|f| format!("{f:#018x}")),
            // The owner word carries the low 32 bits of the owner's file id.
            "owner_file": lock.owner_file.and_then(|f| inputs.files.iter().find(|(id, _)| *id & 0xffff_ffff == f & 0xffff_ffff).map(|(_, p)| p.clone())),
            "owner_line": lock.owner_line,
            "wait_start": lock.wait_start,
        })),
    })
}

pub fn verdict(inputs: &VerdictInputsV1<'_>) -> Result<Value> {
    ensure!(
        inputs.raw.len() == w::BYTES,
        "KAGIROI_STOP_V1 length {}",
        inputs.raw.len()
    );
    let snapshot = match w::decode(inputs.raw) {
        Ok(snapshot) => snapshot,
        Err(error) => {
            return Ok(json!({
                "schema": SCHEMA,
                "status": "invalid",
                "decode_error": format!("{error:?}"),
                "raw_sha256": format!("sha256:{}", sha256_hex(inputs.raw)),
                "verdict": "UNEXPLAINED_STOP",
                "coverage": "unexplained",
                "role": "diagnostic_fallback",
                "acceptance_eligible": false,
                "release_proof": false,
                "direct_merge": false,
            }));
        }
    };
    let (deadline, deadline_basis) =
        match (inputs.progress_deadline_ticks, snapshot.counter_frequency) {
            (Some(ticks), _) => (ticks, "explicit_ticks"),
            (None, Some(hz)) => (
                hz.saturating_mul(DEFAULT_PROGRESS_DEADLINE_SECONDS),
                "default_seconds_of_recorded_frequency",
            ),
            (None, None) => (0, "no_frequency_only_newest_stamp_is_fresh"),
        };
    let symbols = inputs.elf.map(function_symbols).transpose()?;
    let statics = inputs.elf.map(data_symbols).transpose()?;
    let registers = inputs
        .registers_text
        .map(parse_registers)
        .unwrap_or_default();
    let newest = snapshot
        .cores
        .iter()
        .filter_map(|core| core.progress.map(|progress| progress.tick))
        .max();
    let mut cores = Vec::new();
    let mut unexplained = Vec::new();
    for (index, core) in snapshot.cores.iter().enumerate() {
        let regs = registers.iter().find(|row| row.0 == index);
        let pc = regs.and_then(|row| row.1);
        let pc_symbol = pc.map(|pc| symbolize(symbols.as_deref(), pc));
        let idle_symbol = match (pc, symbols.as_deref()) {
            (Some(pc), Some(symbols)) => in_named_range(symbols, pc, &IDLE_SYMBOLS),
            _ => None,
        };
        let in_primitive = match (pc, symbols.as_deref()) {
            (Some(pc), Some(symbols)) => containing(symbols, pc).is_some_and(|(_, _, name)| {
                approximate_symbol_path(name).contains("kagiroi_kernel::stop::")
            }),
            _ => false,
        };
        let progress_fresh = core.progress.zip(newest).is_some_and(|(progress, newest)| {
            progress.phase != w::ProgressPhase::Stopped
                && newest.saturating_sub(progress.tick) <= deadline
        });
        let (state, basis) = match core.stop {
            SlotV1::Complete(_) if pc.is_none() || in_primitive => (
                "Stopped",
                if pc.is_some() {
                    "complete_slot_and_pc_in_stop_primitive"
                } else {
                    "complete_slot_without_paused_pc"
                },
            ),
            SlotV1::Complete(_) => ("Unexplained", "complete_slot_but_pc_outside_stop_primitive"),
            SlotV1::Writing(_) => ("Partial", "slot_claimed_but_never_published"),
            SlotV1::Empty if idle_symbol.is_some() => ("Idle", "pc_in_fixed_idle_symbol"),
            SlotV1::Empty if in_primitive => ("Unexplained", "pc_in_stop_primitive_without_record"),
            SlotV1::Empty if progress_fresh => ("Progressing", "progress_stamp_within_deadline"),
            SlotV1::Empty => ("Unexplained", "no_idle_symbol_record_or_fresh_progress"),
        };
        if !matches!(state, "Idle" | "Stopped" | "Progressing") {
            unexplained.push(index);
        }
        let wait = core.progress.and_then(|progress| progress.wait).map(|wait| {
            let owner = inputs
                .read_word
                .and_then(|read| read(wait.lock))
                .and_then(w::lock_owner::decode);
            json!({
                "lock": format!("{:#x}", wait.lock),
                "lock_symbol": symbolize(statics.as_deref(), wait.lock),
                "wait_start": wait.start,
                "waiter_file_id": format!("{:#018x}", wait.file),
                "waiter_file": inputs.files.iter().find(|(id, _)| *id == wait.file).map(|(_, p)| p.clone()),
                "waiter_line": wait.line,
                "owner": owner.map(|owner| json!({
                    "core": owner.core,
                    "line": owner.line,
                    "file_id_low32": format!("{:#010x}", owner.file_low32),
                    "file": inputs.files.iter().find(|(id, _)| *id & 0xffff_ffff == owner.file_low32).map(|(_, p)| p.clone()),
                })),
            })
        });
        cores.push(json!({
            "core": index,
            "state": state,
            "basis": basis,
            "pc": pc_symbol,
            "lr": regs.and_then(|row| row.2).map(|lr| symbolize_return(symbols.as_deref(), lr)),
            "sp": regs.and_then(|row| row.3).map(|sp| format!("{sp:#x}")),
            "idle_symbol": idle_symbol,
            "record": match &core.stop {
                SlotV1::Complete(record) => record_json(record, inputs, symbols.as_deref()),
                SlotV1::Writing(words) => json!({"partial_words": words.iter().map(|w| format!("{w:#x}")).collect::<Vec<_>>()}),
                SlotV1::Empty => Value::Null,
            },
            "progress": core.progress.map(|progress| json!({
                "seq": progress.seq,
                "phase": progress.phase.name(),
                "pid": progress.pid,
                "syscall": progress.syscall,
                "tick": progress.tick,
                "behind_newest": newest.map(|newest| newest.saturating_sub(progress.tick)),
            })),
            "wait": wait,
        }));
    }
    let edges: Vec<Value> = cores
        .iter()
        .filter_map(|core| {
            let owner = core["wait"]["owner"]["core"].as_u64()?;
            Some(json!({"waiter": core["core"], "owner": owner, "lock": core["wait"]["lock"]}))
        })
        .collect();
    let cycle = wait_cycle(&edges);
    let coverage = if unexplained.is_empty() {
        "complete"
    } else {
        "unexplained"
    };
    Ok(json!({
        "schema": SCHEMA,
        "status": "decoded",
        "verdict": if unexplained.is_empty() { "EXPLAINED" } else { "UNEXPLAINED_STOP" },
        "coverage": coverage,
        "unexplained_cores": unexplained,
        "raw_sha256": format!("sha256:{}", sha256_hex(inputs.raw)),
        "stop_seq": snapshot.stop_seq,
        "build_flags": {
            "frame_pointers": snapshot.build_flags & w::build_flag::FRAME_POINTERS != 0,
            "diagnostic_build": snapshot.build_flags & w::build_flag::DIAGNOSTIC_BUILD != 0,
            "lock_wait_bound": snapshot.build_flags & w::build_flag::LOCK_WAIT_BOUND != 0,
            "progress_slots": snapshot.build_flags & w::build_flag::PROGRESS_SLOTS != 0,
            "witness_locks": snapshot.build_flags & w::build_flag::WITNESS_LOCKS != 0,
        },
        "boot_identity": snapshot.boot_identity,
        "counter_frequency": snapshot.counter_frequency,
        "progress_deadline_ticks": deadline,
        "progress_deadline_basis": deadline_basis,
        "dictionary_bound": inputs.dictionary_bound,
        "registers_present": inputs.registers_text.is_some(),
        "elf_symbols_present": symbols.is_some(),
        "cores": cores,
        "wait_for_edges": edges,
        "wait_for_cycle": cycle,
        "role": "diagnostic_fallback",
        "acceptance_eligible": false,
        "release_proof": false,
        "direct_merge": false,
    }))
}

/// The first wait-for cycle among cores, if any (each core waits on at most
/// one lock, so following owners from each waiter is enough).
fn wait_cycle(edges: &[Value]) -> Option<Vec<u64>> {
    let next = |core: u64| {
        edges
            .iter()
            .find(|edge| edge["waiter"].as_u64() == Some(core))
            .and_then(|edge| edge["owner"].as_u64())
    };
    for edge in edges {
        let start = edge["waiter"].as_u64()?;
        let mut path = vec![start];
        let mut current = start;
        while let Some(owner) = next(current) {
            if let Some(position) = path.iter().position(|core| *core == owner) {
                return Some(path[position..].to_vec());
            }
            path.push(owner);
            current = owner;
        }
    }
    None
}

/// File table for a checkout: FNV-1a file ids of every Rust source under the
/// given repository-relative roots.
pub fn file_table(root: &std::path::Path, roots: &[&str]) -> Result<Vec<(u64, String)>> {
    fn walk(
        base: &std::path::Path,
        dir: &std::path::Path,
        out: &mut Vec<(u64, String)>,
    ) -> Result<()> {
        for entry in std::fs::read_dir(dir).with_context(|| format!("read {}", dir.display()))? {
            let entry = entry?;
            let path = entry.path();
            let kind = entry.file_type()?;
            if kind.is_dir() {
                walk(base, &path, out)?;
            } else if kind.is_file() && path.extension().is_some_and(|ext| ext == "rs") {
                let relative = path
                    .strip_prefix(base)?
                    .to_string_lossy()
                    .replace('\\', "/");
                out.push((w::file_id(relative.as_bytes()), relative));
            }
        }
        Ok(())
    }
    let mut out = Vec::new();
    for relative in roots {
        let dir = root.join(relative);
        if dir.is_dir() {
            walk(root, &dir, &mut out)?;
        }
    }
    out.sort();
    out.dedup();
    Ok(out)
}

/// Loads the checked-in dictionary and reports whether it was generated from
/// the checkout's current reason source.
pub fn load_dictionary(root: &std::path::Path) -> Result<(Value, bool)> {
    let dictionary: Value = serde_json::from_slice(&std::fs::read(root.join(DICTIONARY_PATH))?)?;
    if dictionary["schema"] != DICTIONARY_SCHEMA {
        bail!("stop reason dictionary schema mismatch");
    }
    let source = std::fs::read(root.join(REASON_SOURCE_PATH))?;
    let bound = dictionary["source"]["sha256"].as_str() == Some(sha256_hex(&source).as_str());
    Ok((dictionary, bound))
}

#[cfg(test)]
mod tests {
    use super::*;
    use abi::stop_record::{Arch, HeldV1, StopClass, StopDomain, held_key};

    const REASONS: &str = include_str!("../../../kernel/src/stop/reason.rs");
    const CHECKED_IN: &str = include_str!("../../../gen/kernel_stop_reasons.json");

    fn image(
        slots: &[(usize, [u64; w::STOP_SLOT_WORDS])],
        progress: &[(usize, [u64; w::PROGRESS_SLOT_WORDS])],
        seq: u64,
    ) -> Vec<u8> {
        let mut words = [0u64; w::WORDS];
        words[..w::HEADER_WORDS].copy_from_slice(&w::initial_header(
            w::build_flag::FRAME_POINTERS | w::build_flag::PROGRESS_SLOTS,
        ));
        words[w::header::STOP_SEQ] = seq;
        for (core, slot) in slots {
            words[w::stop_slot_word(*core)..w::stop_slot_word(*core) + w::STOP_SLOT_WORDS]
                .copy_from_slice(slot);
        }
        for (core, slot) in progress {
            words[w::progress_slot_word(*core)
                ..w::progress_slot_word(*core) + w::PROGRESS_SLOT_WORDS]
                .copy_from_slice(slot);
        }
        words.iter().flat_map(|word| word.to_le_bytes()).collect()
    }

    fn stamp(phase: w::ProgressPhase, tick: u64) -> [u64; w::PROGRESS_SLOT_WORDS] {
        let mut slot = [0u64; w::PROGRESS_SLOT_WORDS];
        slot[w::progress::SEQ] = 1;
        slot[w::progress::PHASE] = phase as u64;
        slot[w::progress::TICK] = tick;
        slot
    }

    fn stop(core: u64) -> StopRecordV1 {
        let mut record = StopRecordV1::new(
            1,
            StopClass::Invariant,
            core,
            w::file_id(b"kernel/src/proc/arch/aarch64.rs"),
            3350,
            5,
            StopDomain::Proc,
            1,
            Arch::Aarch64,
        );
        record.held[0] = Some(HeldV1::new(held_key::PID, 0x1006));
        record
    }

    fn inputs<'a>(
        raw: &'a [u8],
        dictionary: &'a Value,
        files: &'a [(u64, String)],
    ) -> VerdictInputsV1<'a> {
        VerdictInputsV1 {
            raw,
            registers_text: None,
            elf: None,
            dictionary: Some(dictionary),
            dictionary_bound: true,
            files,
            progress_deadline_ticks: Some(100),
            read_word: None,
        }
    }

    #[test]
    fn checked_in_dictionary_is_generated_from_the_current_reason_source() {
        let generated = render_dictionary(&generate_dictionary(REASONS).unwrap()).unwrap();
        assert_eq!(
            generated, CHECKED_IN,
            "regenerate {DICTIONARY_PATH} with `xtask stop-dictionary --out <file>` and review the copy"
        );
    }

    #[test]
    fn every_core_explained_is_complete_and_names_resolve_from_the_dictionary() {
        let dictionary = generate_dictionary(REASONS).unwrap();
        let files = vec![(
            w::file_id(b"kernel/src/proc/arch/aarch64.rs"),
            "kernel/src/proc/arch/aarch64.rs".to_owned(),
        )];
        let raw = image(
            &[(0, stop(0).words())],
            &[
                (1, stamp(w::ProgressPhase::SyscallDispatch, 1000)),
                (2, stamp(w::ProgressPhase::UserReturn, 950)),
                (3, stamp(w::ProgressPhase::Idle, 990)),
            ],
            1,
        );
        let verdict = verdict(&inputs(&raw, &dictionary, &files)).unwrap();
        assert_eq!(verdict["coverage"], "complete", "{verdict:#}");
        assert_eq!(verdict["verdict"], "EXPLAINED");
        let core0 = &verdict["cores"][0];
        assert_eq!(core0["state"], "Stopped");
        assert_eq!(core0["record"]["reason"], "GroupExitPreclaimed");
        assert_eq!(
            core0["record"]["site"]["file"],
            "kernel/src/proc/arch/aarch64.rs"
        );
        assert_eq!(verdict["cores"][2]["state"], "Progressing");
        assert_eq!(verdict["acceptance_eligible"], false);
        assert_eq!(verdict["release_proof"], false);
    }

    #[test]
    fn stale_progress_partial_slot_and_foreign_source_fail_closed() {
        let dictionary = generate_dictionary(REASONS).unwrap();
        let files = Vec::new();
        let mut partial = [0u64; w::STOP_SLOT_WORDS];
        partial[w::slot::STATE] = 1;
        partial[w::slot::SEQ] = 2;
        let raw = image(
            &[(0, stop(0).words()), (3, partial)],
            &[
                (1, stamp(w::ProgressPhase::SyscallDispatch, 1000)),
                (2, stamp(w::ProgressPhase::LockWait, 500)),
            ],
            2,
        );
        let mut foreign = inputs(&raw, &dictionary, &files);
        foreign.dictionary_bound = false;
        let verdict = verdict(&foreign).unwrap();
        assert_eq!(verdict["verdict"], "UNEXPLAINED_STOP");
        assert_eq!(verdict["unexplained_cores"], json!([2, 3]));
        assert_eq!(verdict["cores"][3]["state"], "Partial");
        assert_eq!(
            verdict["cores"][2]["basis"],
            "no_idle_symbol_record_or_fresh_progress"
        );
        assert_eq!(verdict["cores"][0]["record"]["reason"], Value::Null);
        assert_eq!(
            verdict["cores"][0]["record"]["reason_resolution"],
            "foreign_source"
        );
        let mut bad = raw.clone();
        bad[0] ^= 1;
        let invalid = super::verdict(&inputs(&bad, &dictionary, &files)).unwrap();
        assert_eq!(invalid["status"], "invalid");
        assert_eq!(invalid["coverage"], "unexplained");
    }

    #[test]
    fn wait_for_graph_reports_owner_cycles_from_lock_owner_words() {
        let dictionary = generate_dictionary(REASONS).unwrap();
        let waitset = w::file_id(b"kernel/src/sched/waitset.rs");
        let files = vec![(waitset, "kernel/src/sched/waitset.rs".to_owned())];
        let waiting = |lock: u64, tick: u64| {
            let mut slot = stamp(w::ProgressPhase::LockWait, tick);
            slot[w::progress::WAIT_LOCK] = lock;
            slot[w::progress::WAIT_START] = tick;
            slot[w::progress::WAIT_FILE] = waitset;
            slot[w::progress::WAIT_LINE] = 10 + lock;
            slot
        };
        // Cores 1 and 2 each wait on the lock the other owns; core 3 waits on
        // a lock owned by a core the architecture did not record.
        let raw = image(
            &[],
            &[
                (0, stamp(w::ProgressPhase::Idle, 1000)),
                (1, waiting(0x40, 800)),
                (2, waiting(0x80, 950)),
                (3, waiting(0xc0, 990)),
            ],
            0,
        );
        let read = |lock: u64| match lock {
            0x40 => Some(w::lock_owner::encode(Some(2), waitset, 77)),
            0x80 => Some(w::lock_owner::encode(Some(1), waitset, 88)),
            0xc0 => Some(w::lock_owner::encode(None, waitset, 99)),
            _ => None,
        };
        let mut with_owners = inputs(&raw, &dictionary, &files);
        with_owners.read_word = Some(&read);
        let verdict = verdict(&with_owners).unwrap();
        assert_eq!(verdict["wait_for_cycle"], json!([1, 2]));
        assert_eq!(
            verdict["wait_for_edges"],
            json!([
                {"waiter": 1, "owner": 2, "lock": "0x40"},
                {"waiter": 2, "owner": 1, "lock": "0x80"},
            ])
        );
        let owner = &verdict["cores"][3]["wait"]["owner"];
        assert_eq!(
            (owner["core"].clone(), owner["line"].clone()),
            (Value::Null, json!(99))
        );
        assert_eq!(owner["file"], "kernel/src/sched/waitset.rs");
        assert_eq!(verdict["cores"][1]["wait"]["waiter_line"], 0x4a);
        // A wait that started past the deadline is not progress: the verdict
        // stays fail-closed and carries the graph as data. Recent waits are.
        assert_eq!(verdict["unexplained_cores"], json!([1]));
        assert_eq!(verdict["cores"][2]["state"], "Progressing");
        let edges = vec![
            json!({"waiter": 1, "owner": 2, "lock": "0x10"}),
            json!({"waiter": 2, "owner": 1, "lock": "0x20"}),
            json!({"waiter": 3, "owner": 1, "lock": "0x10"}),
        ];
        assert_eq!(wait_cycle(&edges), Some(vec![1, 2]));
        assert_eq!(wait_cycle(&edges[2..]), None);
    }
}
