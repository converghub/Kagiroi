use crate::paths::out_paths;
use crate::util::build_cache::BuildCache;
use anyhow::{Context, Result};
use clap::Subcommand;
use humantime::format_duration;
use serde_json::Value;
use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[derive(Clone, Debug, Subcommand)]
pub enum CacheCommand {
    /// build cache の統計を表示します
    Stats,
    /// build cache を削除します
    Clear,
    /// 出力が欠けた cache entry を掃除します
    Gc {
        /// KEX CAS 履歴も掃除対象にする (既定は dry-run)
        #[arg(long)]
        kex_cas: bool,
        /// 指定日数以上古い KEX CAS のみ対象にする (0 は全対象)
        #[arg(long, default_value_t = 30)]
        older_than_days: u64,
        /// 指定したGCの削除を実行する (既定はdry-run)
        #[arg(long, alias = "force")]
        apply: bool,
    },
}

pub fn run(command: CacheCommand) -> Result<()> {
    match command {
        CacheCommand::Stats => stats(),
        CacheCommand::Clear => clear(),
        CacheCommand::Gc {
            kex_cas,
            older_than_days,
            apply,
        } => gc(kex_cas, older_than_days, apply),
    }
}

fn stats() -> Result<()> {
    let path = out_paths::resolve_build_cache_path();
    let cache = BuildCache::load(&path)?;
    println!("🧠 build cache: {}", path.display());
    println!("entries: {}", cache.entries().len());
    for (key, entry) in cache.entries() {
        let missing = entry
            .outputs
            .iter()
            .filter(|p| !Path::new(p.as_str()).exists())
            .count();
        let age = format_age(entry.updated_unix_ms);
        println!(
            " - {} outputs={} missing={} age={}",
            key,
            entry.outputs.len(),
            missing,
            age
        );
    }
    let kex = summarize_kex_cas()?;
    let cargo_target = path_size(&out_paths::resolve_cargo_target_dir())?;
    println!(
        "🧩 kex cas: dirs={} files={} bytes={} ({})",
        kex.dirs,
        kex.files,
        kex.bytes,
        format_bytes(kex.bytes)
    );
    println!(
        "📦 cargo target: path={} bytes={} ({})",
        out_paths::resolve_cargo_target_dir().display(),
        cargo_target,
        format_bytes(cargo_target)
    );
    Ok(())
}

fn clear() -> Result<()> {
    let path = out_paths::resolve_build_cache_path();
    if path.exists() {
        fs::remove_file(&path)
            .with_context(|| format!("build cache 削除失敗: {}", path.display()))?;
        println!("🧹 build cache cleared: {}", path.display());
    } else {
        println!("🧹 build cache は既に空です: {}", path.display());
    }
    Ok(())
}

fn gc(kex_cas: bool, older_than_days: u64, force: bool) -> Result<()> {
    let path = out_paths::resolve_build_cache_path();
    let mut cache = BuildCache::load(&path)?;
    let removed = cache.gc_missing_outputs();
    cache.save(&path)?;
    println!(
        "🧹 build cache GC: removed={removed} path={}",
        path.display()
    );
    let cargo_target = path_size(&out_paths::resolve_cargo_target_dir())?;
    println!(
        "📦 cargo target: path={} bytes={} ({})",
        out_paths::resolve_cargo_target_dir().display(),
        cargo_target,
        format_bytes(cargo_target)
    );
    if kex_cas {
        gc_kex_cas(older_than_days, force)?;
    } else {
        println!("ℹ️ KEX CAS は未指定のため保持します (--kex-cas で dry-run)");
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, Default)]
struct KexCasSummary {
    dirs: usize,
    files: usize,
    bytes: u64,
}

fn summarize_kex_cas() -> Result<KexCasSummary> {
    let mut summary = KexCasSummary::default();
    for dir in collect_kex_cas_dirs()? {
        summary.dirs += 1;
        let dir_summary = summarize_files_in_dir(&dir)?;
        summary.files += dir_summary.files;
        summary.bytes += dir_summary.bytes;
    }
    Ok(summary)
}

fn summarize_files_in_dir(dir: &Path) -> Result<KexCasSummary> {
    let mut summary = KexCasSummary::default();
    if !dir.exists() {
        return Ok(summary);
    }
    for entry in
        fs::read_dir(dir).with_context(|| format!("CAS dir 読取失敗: {}", dir.display()))?
    {
        let entry = entry?;
        let path = entry.path();
        if path.is_dir() {
            let nested = summarize_files_in_dir(&path)?;
            summary.files += nested.files;
            summary.bytes += nested.bytes;
            continue;
        }
        if !path.is_file() {
            continue;
        }
        let meta = entry.metadata()?;
        summary.files += 1;
        summary.bytes += meta.len();
    }
    Ok(summary)
}

fn collect_kex_cas_dirs() -> Result<Vec<PathBuf>> {
    let root = PathBuf::from("gen/kex");
    let mut dirs = Vec::new();
    if !root.exists() {
        return Ok(dirs);
    }
    collect_kex_cas_dirs_in(&root, &mut dirs)?;
    dirs.sort();
    dirs.dedup();
    Ok(dirs)
}

fn collect_kex_cas_dirs_in(dir: &Path, out: &mut Vec<PathBuf>) -> Result<()> {
    for entry in
        fs::read_dir(dir).with_context(|| format!("KEX dir 読取失敗: {}", dir.display()))?
    {
        let entry = entry?;
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        if path.file_name().and_then(|name| name.to_str()) == Some("cas") {
            out.push(path);
            continue;
        }
        collect_kex_cas_dirs_in(&path, out)?;
    }
    Ok(())
}

fn gc_kex_cas(older_than_days: u64, force: bool) -> Result<()> {
    let active_refs = active_artifact_refs()?;
    let cutoff = kex_cas_cutoff(older_than_days);
    let mut candidates = Vec::new();
    let mut skipped_active = 0usize;
    let mut skipped_current_head = 0usize;
    let mut skipped_non_kex = 0usize;
    for dir in collect_kex_cas_dirs()? {
        let current_heads = current_head_kex_bytes(&dir)?;
        let mut collector = KexCasCandidateCollector {
            cutoff,
            active_refs: &active_refs,
            current_heads: &current_heads,
            out: &mut candidates,
            skipped_active: &mut skipped_active,
            skipped_current_head: &mut skipped_current_head,
            skipped_non_kex: &mut skipped_non_kex,
        };
        collect_kex_cas_candidates(&dir, &mut collector)?;
    }
    candidates.sort_by(|a, b| a.path.cmp(&b.path));
    let files = candidates.len();
    let bytes = candidates.iter().map(|c| c.bytes).sum::<u64>();
    let oldest_age = candidates
        .iter()
        .filter_map(|c| c.age)
        .max()
        .map(format_duration)
        .map(|age| age.to_string())
        .unwrap_or_else(|| "not_applicable".to_string());
    let mode = if force { "delete" } else { "dry-run" };
    println!(
        "🧹 kex cas GC ({mode}): candidates={} bytes={} ({}) skipped_active={} skipped_current_head={} skipped_non_kex={} older_than_days={} oldest_candidate_age={}",
        files,
        bytes,
        format_bytes(bytes),
        skipped_active,
        skipped_current_head,
        skipped_non_kex,
        older_than_days,
        oldest_age
    );
    if !force {
        println!("ℹ️ 実削除するには `xtask cache gc --kex-cas --apply` を使います");
        return Ok(());
    }
    let mut removed = 0usize;
    let mut removed_bytes = 0u64;
    for candidate in candidates {
        match fs::remove_file(&candidate.path) {
            Ok(()) => {
                removed += 1;
                removed_bytes += candidate.bytes;
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => {
                return Err(err)
                    .with_context(|| format!("KEX CAS 削除失敗: {}", candidate.path.display()));
            }
        }
    }
    println!(
        "✅ kex cas GC: removed={} bytes={} ({})",
        removed,
        removed_bytes,
        format_bytes(removed_bytes)
    );
    Ok(())
}

#[derive(Clone, Debug)]
struct DeleteCandidate {
    path: PathBuf,
    bytes: u64,
    age: Option<Duration>,
}

struct KexCasCandidateCollector<'a> {
    cutoff: Option<SystemTime>,
    active_refs: &'a BTreeSet<PathBuf>,
    current_heads: &'a [Vec<u8>],
    out: &'a mut Vec<DeleteCandidate>,
    skipped_active: &'a mut usize,
    skipped_current_head: &'a mut usize,
    skipped_non_kex: &'a mut usize,
}

fn collect_kex_cas_candidates(
    dir: &Path,
    collector: &mut KexCasCandidateCollector<'_>,
) -> Result<()> {
    if !dir.exists() {
        return Ok(());
    }
    for entry in
        fs::read_dir(dir).with_context(|| format!("CAS dir 読取失敗: {}", dir.display()))?
    {
        let entry = entry?;
        let path = entry.path();
        if path.is_dir() {
            collect_kex_cas_candidates(&path, collector)?;
            continue;
        }
        if !path.is_file() {
            continue;
        }
        if path.extension().and_then(|ext| ext.to_str()) != Some("kex") {
            *collector.skipped_non_kex += 1;
            continue;
        }
        let canonical = fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
        if collector.active_refs.contains(&canonical) {
            *collector.skipped_active += 1;
            continue;
        }
        let meta = entry.metadata()?;
        let modified = meta.modified().ok();
        if let Some(cutoff) = collector.cutoff {
            if modified.map(|modified| modified >= cutoff).unwrap_or(true) {
                continue;
            }
        }
        let bytes =
            fs::read(&path).with_context(|| format!("KEX CAS 読み込み失敗: {}", path.display()))?;
        if collector
            .current_heads
            .iter()
            .any(|head| head.as_slice() == bytes.as_slice())
        {
            *collector.skipped_current_head += 1;
            continue;
        }
        collector.out.push(DeleteCandidate {
            path,
            bytes: meta.len(),
            age: modified.and_then(|modified| SystemTime::now().duration_since(modified).ok()),
        });
    }
    Ok(())
}

fn current_head_kex_bytes(cas_dir: &Path) -> Result<Vec<Vec<u8>>> {
    let Some(parent) = cas_dir.parent() else {
        return Ok(Vec::new());
    };
    let mut heads = Vec::new();
    for entry in fs::read_dir(parent)
        .with_context(|| format!("KEX current head dir 読取失敗: {}", parent.display()))?
    {
        let entry = entry?;
        let path = entry.path();
        if !path.is_file() || path.extension().and_then(|ext| ext.to_str()) != Some("kex") {
            continue;
        }
        heads.push(
            fs::read(&path)
                .with_context(|| format!("KEX current head 読み込み失敗: {}", path.display()))?,
        );
    }
    Ok(heads)
}

fn kex_cas_cutoff(older_than_days: u64) -> Option<SystemTime> {
    if older_than_days == 0 {
        return None;
    }
    let seconds = older_than_days.saturating_mul(24 * 60 * 60);
    SystemTime::now().checked_sub(Duration::from_secs(seconds))
}

fn active_artifact_refs() -> Result<BTreeSet<PathBuf>> {
    let mut refs = BTreeSet::new();
    let active_dir = out_paths::resolve_run_dir().join("active");
    if !active_dir.exists() {
        return Ok(refs);
    }
    for entry in fs::read_dir(&active_dir)
        .with_context(|| format!("active run dir 読取失敗: {}", active_dir.display()))?
    {
        let entry = entry?;
        let path = entry.path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
            continue;
        }
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
            Err(err) => {
                return Err(err)
                    .with_context(|| format!("active run lease 読取失敗: {}", path.display()));
            }
        };
        let Ok(value) = serde_json::from_str::<Value>(&text) else {
            continue;
        };
        collect_path_values(&value, &mut refs);
    }
    Ok(refs)
}

fn collect_path_values(value: &Value, refs: &mut BTreeSet<PathBuf>) {
    match value {
        Value::String(s) => {
            if looks_like_artifact_path(s) {
                let path = PathBuf::from(s);
                let canonical = fs::canonicalize(&path).unwrap_or(path);
                refs.insert(canonical);
            }
        }
        Value::Array(values) => {
            for value in values {
                collect_path_values(value, refs);
            }
        }
        Value::Object(map) => {
            for value in map.values() {
                collect_path_values(value, refs);
            }
        }
        _ => {}
    }
}

fn looks_like_artifact_path(value: &str) -> bool {
    value.starts_with("out/")
        || value.starts_with("gen/")
        || value.starts_with('/')
        || value.contains("/out/")
        || value.contains("/gen/")
}

fn format_bytes(bytes: u64) -> String {
    const UNITS: &[&str] = &["B", "KiB", "MiB", "GiB", "TiB"];
    let mut value = bytes as f64;
    let mut unit = 0usize;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{} {}", bytes, UNITS[unit])
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

fn path_size(path: &Path) -> Result<u64> {
    if !path.exists() {
        return Ok(0);
    }
    let meta = fs::symlink_metadata(path)
        .with_context(|| format!("メタデータ取得失敗: {}", path.display()))?;
    if meta.is_file() {
        return Ok(meta.len());
    }
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Ok(0);
    }
    let mut total = 0u64;
    for entry in
        fs::read_dir(path).with_context(|| format!("ディレクトリ読取失敗: {}", path.display()))?
    {
        let entry = entry?;
        total = total.saturating_add(path_size(&entry.path())?);
    }
    Ok(total)
}

fn format_age(updated_ms: u128) -> String {
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    if updated_ms == 0 || now_ms <= updated_ms {
        return "0s".to_string();
    }
    let delta = now_ms - updated_ms;
    format_duration(Duration::from_millis(delta as u64)).to_string()
}

#[cfg(test)]
mod tests {
    use super::{
        KexCasCandidateCollector, collect_kex_cas_candidates, current_head_kex_bytes, format_bytes,
        kex_cas_cutoff,
    };
    use std::collections::BTreeSet;
    use std::fs;
    use std::time::SystemTime;

    #[test]
    fn format_bytes_uses_binary_units() {
        assert_eq!(format_bytes(0), "0 B");
        assert_eq!(format_bytes(1024), "1.0 KiB");
        assert_eq!(format_bytes(1024 * 1024), "1.0 MiB");
    }

    #[test]
    fn kex_cas_candidates_preserve_active_refs() {
        let temp = tempfile::tempdir().expect("tempdir");
        let cas = temp.path().join("cas");
        fs::create_dir_all(&cas).expect("cas dir");
        let keep = cas.join("keep.kex");
        let delete = cas.join("delete.kex");
        fs::write(&keep, b"keep").expect("write keep");
        fs::write(&delete, b"delete").expect("write delete");

        let mut active = BTreeSet::new();
        active.insert(fs::canonicalize(&keep).expect("canonical keep"));
        let mut out = Vec::new();
        let mut skipped = 0usize;
        let mut skipped_head = 0usize;
        let mut skipped_non_kex = 0usize;
        let mut collector = KexCasCandidateCollector {
            cutoff: None,
            active_refs: &active,
            current_heads: &[],
            out: &mut out,
            skipped_active: &mut skipped,
            skipped_current_head: &mut skipped_head,
            skipped_non_kex: &mut skipped_non_kex,
        };
        collect_kex_cas_candidates(&cas, &mut collector).expect("collect");

        assert_eq!(skipped, 1);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].path, delete);
    }

    #[test]
    fn kex_cas_candidates_preserve_current_head_content() {
        let temp = tempfile::tempdir().expect("tempdir");
        let out_dir = temp.path().join("gen/kex/aarch64/debug");
        let cas = out_dir.join("cas");
        fs::create_dir_all(&cas).expect("cas dir");
        let head = out_dir.join("displayos.kex");
        let keep = cas.join("head-copy.kex");
        let delete = cas.join("old.kex");
        let note = cas.join("note.txt");
        fs::write(&head, b"head").expect("write head");
        fs::write(&keep, b"head").expect("write keep");
        fs::write(&delete, b"old").expect("write delete");
        fs::write(&note, b"note").expect("write note");

        let heads = current_head_kex_bytes(&cas).expect("heads");
        let mut out = Vec::new();
        let mut skipped_active = 0usize;
        let mut skipped_head = 0usize;
        let mut skipped_non_kex = 0usize;
        let active_refs = BTreeSet::new();
        let mut collector = KexCasCandidateCollector {
            cutoff: None,
            active_refs: &active_refs,
            current_heads: &heads,
            out: &mut out,
            skipped_active: &mut skipped_active,
            skipped_current_head: &mut skipped_head,
            skipped_non_kex: &mut skipped_non_kex,
        };
        collect_kex_cas_candidates(&cas, &mut collector).expect("collect");

        assert_eq!(skipped_active, 0);
        assert_eq!(skipped_head, 1);
        assert_eq!(skipped_non_kex, 1);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].path, delete);
    }

    #[test]
    fn zero_day_cutoff_targets_all() {
        assert!(kex_cas_cutoff(0).is_none());
        assert!(kex_cas_cutoff(1).is_some());
        assert!(kex_cas_cutoff(1).unwrap() <= SystemTime::now());
    }
}
