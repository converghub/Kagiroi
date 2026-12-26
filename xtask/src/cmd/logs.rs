use crate::cmd::klog2::{Klog2AuditGate, Klog2RenderFormat};
use crate::paths::log_paths::resolve_log_dir;
use anyhow::{Context, Result};
use clap::Subcommand;
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Subcommand, Clone)]
pub enum LogsCommand {
    /// serial.log の実体パスと run metadata を表示します
    Locate {
        /// JSON 形式で出力する
        #[arg(long)]
        json: bool,
    },
    /// KLog2 event registry markdown を生成します
    Registry {
        /// 出力先
        #[arg(
            long,
            value_name = "PATH",
            default_value = "docs/reference/traceability/klog2-event-registry.md"
        )]
        out: PathBuf,
    },
    /// KLog2 binary trace を text / markdown / JSON に render します
    Render {
        /// 入力 KLog2 file または directory
        #[arg(long, value_name = "PATH")]
        input: PathBuf,
        /// 出力形式
        #[arg(long, value_enum, default_value = "text")]
        format: Klog2RenderFormat,
        /// gate に関連する event だけへ絞り込む
        #[arg(long)]
        gate: Option<String>,
        /// entity:12 / surface:12 / 12 の形で絞り込む
        #[arg(long)]
        entity: Option<String>,
    },
    /// KLog2 binary trace を簡易 predicate で検索します
    Query {
        /// 入力 KLog2 file または directory
        #[arg(long, value_name = "PATH")]
        input: PathBuf,
        /// 例: event=WindowReady && actor=displayos
        #[arg(long = "where", value_name = "EXPR")]
        where_expr: String,
        /// JSON 形式で出力する
        #[arg(long)]
        json: bool,
    },
    /// KLog2 binary trace を gate として監査します
    Audit {
        /// 入力 KLog2 file または directory
        #[arg(long, value_name = "PATH")]
        input: PathBuf,
        /// 対象 gate
        #[arg(long, value_enum)]
        gate: Klog2AuditGate,
        /// JSON レポートの保存先
        #[arg(long, value_name = "PATH")]
        out: Option<PathBuf>,
        /// JSON レポートを標準出力へ pretty print する
        #[arg(long)]
        json: bool,
        /// 重要ゲートが1つでも失敗したら非0で終了する
        #[arg(long)]
        strict: bool,
    },
    /// KLog2 index 相当の compact AI summary を生成します
    Explain {
        /// 入力 KLog2 file または directory
        #[arg(long, value_name = "PATH")]
        input: PathBuf,
        /// 対象 gate
        #[arg(long)]
        gate: Option<String>,
        /// AI summary の概算 budget
        #[arg(long, default_value_t = 4000)]
        budget: usize,
        /// JSON 出力先
        #[arg(long = "json-out", value_name = "PATH")]
        json_out: Option<PathBuf>,
    },
}

pub fn run(command: LogsCommand) -> Result<()> {
    match command {
        LogsCommand::Locate { json } => locate(json),
        LogsCommand::Registry { out } => crate::cmd::klog2::write_registry_markdown(&out),
        LogsCommand::Render {
            input,
            format,
            gate,
            entity,
        } => crate::cmd::klog2::render(&input, format, gate.as_deref(), entity.as_deref()),
        LogsCommand::Query {
            input,
            where_expr,
            json,
        } => crate::cmd::klog2::query(&input, &where_expr, json),
        LogsCommand::Audit {
            input,
            gate,
            out,
            json,
            strict,
        } => crate::cmd::klog2::audit(&input, gate, out.as_deref(), json, strict),
        LogsCommand::Explain {
            input,
            gate,
            budget,
            json_out,
        } => crate::cmd::klog2::explain(&input, gate.as_deref(), budget, json_out.as_deref()),
    }
}

fn pick_active_log(log_dir: &Path) -> Option<PathBuf> {
    let active = log_dir.join("serial.log");
    if active.exists() {
        return Some(active);
    }
    let current = log_dir.join("current").join("serial.log");
    if current.exists() {
        return Some(current);
    }
    let root = PathBuf::from("serial.log");
    if root.exists() {
        return Some(root);
    }
    None
}

fn locate(json: bool) -> Result<()> {
    let log_dir = resolve_log_dir();
    let active = pick_active_log(&log_dir);
    let root = PathBuf::from("serial.log");
    let current = log_dir.join("current").join("serial.log");
    let meta_path = log_dir.join("run-meta.json");
    let meta = if meta_path.exists() {
        let text = fs::read_to_string(&meta_path)
            .with_context(|| format!("run meta を読めません: {}", meta_path.display()))?;
        serde_json::from_str::<Value>(&text).ok()
    } else {
        None
    };

    if json {
        let payload = serde_json::json!({
            "log_dir": log_dir.display().to_string(),
            "active": active.as_ref().map(|p| p.display().to_string()),
            "root": root.display().to_string(),
            "current": current.display().to_string(),
            "meta": meta,
        });
        println!("{}", serde_json::to_string_pretty(&payload)?);
        return Ok(());
    }

    println!("log_dir: {}", log_dir.display());
    match active {
        Some(path) => println!("active: {}", path.display()),
        None => println!("active: (not found)"),
    }
    println!("root: {}", root.display());
    println!("current: {}", current.display());
    if let Some(meta) = meta {
        if let Some(run_id) = meta.get("run_id").and_then(|v| v.as_str()) {
            println!("run_id: {}", run_id);
        }
        if let Some(arch) = meta.get("arch").and_then(|v| v.as_str()) {
            println!("arch: {}", arch);
        }
        if let Some(bin) = meta.get("qemu_binary").and_then(|v| v.as_str()) {
            println!("qemu: {}", bin);
        }
        if let Some(args) = meta.get("qemu_args").and_then(|v| v.as_array()) {
            let joined = args
                .iter()
                .filter_map(|v| v.as_str())
                .collect::<Vec<_>>()
                .join(" ");
            if !joined.is_empty() {
                println!("qemu_args: {}", joined);
            }
        }
    }
    Ok(())
}
