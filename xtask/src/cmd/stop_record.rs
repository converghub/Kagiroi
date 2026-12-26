//! Host commands for the unified Kernel stop record: the reason dictionary
//! (`gen/kernel_stop_reasons.json`) and an offline `StopVerdictV1`. Both are
//! diagnostic only; a verdict is never acceptance or release evidence.
use anyhow::{Context, Result, bail, ensure};
use kagiroi_artifact_stream_host::stop_verdict as sv;
use std::fs;
use std::path::{Path, PathBuf};

/// Source roots whose file ids a stop site may carry.
pub(crate) const FILE_ROOTS: [&str; 2] = ["kernel/src", "abi/src"];

fn repo_root() -> Result<PathBuf> {
    let root = crate::env::env_utils::try_workspace_root()?;
    ensure!(
        root.join(sv::REASON_SOURCE_PATH).is_file(),
        "reason source missing"
    );
    Ok(root)
}

/// Generates the dictionary from the current reason source. `--check`
/// compares it with the checked-in file; `--out` writes it outside the
/// source tree (the checked-in copy is a source edit, never a flight effect).
pub fn dictionary(out: Option<&Path>, check: bool) -> Result<()> {
    let root = repo_root()?;
    let source = fs::read_to_string(root.join(sv::REASON_SOURCE_PATH))?;
    let rendered = sv::render_dictionary(&sv::generate_dictionary(&source)?)?;
    if let Some(out) = out {
        ensure!(
            !out.starts_with(root.join("gen")) && !out.starts_with("gen"),
            "STOP_DICTIONARY_OUT_INSIDE_SOURCE: write gen/ only as a reviewed source edit"
        );
        if let Some(parent) = out.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(out, &rendered)?;
        println!("stop reason dictionary: {}", out.display());
    }
    if check {
        let current = fs::read_to_string(root.join(sv::DICTIONARY_PATH))
            .with_context(|| format!("read {}", sv::DICTIONARY_PATH))?;
        if current != rendered {
            bail!(
                "STOP_DICTIONARY_STALE: {} differs from {}",
                sv::DICTIONARY_PATH,
                sv::REASON_SOURCE_PATH
            );
        }
        println!("stop reason dictionary is current: {}", sv::DICTIONARY_PATH);
    }
    ensure!(
        out.is_some() || check,
        "stop-dictionary needs --out or --check"
    );
    Ok(())
}

pub struct VerdictArgs<'a> {
    pub record: &'a Path,
    pub registers: Option<&'a Path>,
    pub kernel_elf: Option<&'a Path>,
    pub out: &'a Path,
    pub progress_deadline_ticks: Option<u64>,
}

/// `StopVerdictV1` of one saved raw record with the checkout's reason
/// dictionary and file table. `registers` takes the existing
/// `gpu-failure-registers.json` (or raw HMP text). Shared by `stop-verdict`
/// and `observe`.
pub(crate) fn verdict_value(
    raw: &[u8],
    registers: Option<&Path>,
    kernel_elf: Option<&Path>,
    progress_deadline_ticks: Option<u64>,
) -> Result<serde_json::Value> {
    let root = repo_root()?;
    let registers = registers
        .map(|path| -> Result<String> {
            let text = fs::read_to_string(path)?;
            Ok(match serde_json::from_str::<serde_json::Value>(&text) {
                Ok(value) => value["observation"]["registers_text"]
                    .as_str()
                    .context("registers_text missing")?
                    .to_owned(),
                Err(_) => text,
            })
        })
        .transpose()?;
    let elf = kernel_elf.map(fs::read).transpose()?;
    let (dictionary, bound) = sv::load_dictionary(&root)?;
    let files = sv::file_table(&root, &FILE_ROOTS)?;
    sv::verdict(&sv::VerdictInputsV1 {
        raw,
        registers_text: registers.as_deref(),
        elf: elf.as_deref(),
        dictionary: Some(&dictionary),
        dictionary_bound: bound,
        files: &files,
        progress_deadline_ticks,
        read_word: None,
    })
}

/// Builds a verdict from saved artifacts of one run. `--registers` takes the
/// existing `gpu-failure-registers.json` (or raw HMP text).
pub fn verdict(args: &VerdictArgs<'_>) -> Result<()> {
    let raw = fs::read(args.record).with_context(|| format!("read {}", args.record.display()))?;
    let value = verdict_value(
        &raw,
        args.registers,
        args.kernel_elf,
        args.progress_deadline_ticks,
    )?;
    if let Some(parent) = args.out.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(args.out, serde_json::to_vec_pretty(&value)?)?;
    println!(
        "stop verdict: {} coverage={} out={}",
        value["verdict"],
        value["coverage"],
        args.out.display()
    );
    Ok(())
}
