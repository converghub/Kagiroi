//! `xtask observe --failures`: the refused calls of one saved run, each from
//! the one record that holds it.
//!
//! Two records are read. `libos-refusals.bin` holds one row per failed Linux
//! call: the errno the program got and where the libOS refused it, under one
//! request number (`linux_libos::refusal`). `image-replacement-timing.bin`
//! holds the first refusal of each kind the Kernel met
//! (`abi::execution_rejection`). Nothing joins a row of one to a row of the
//! other: the Kernel's rows carry no request number, and a PID, an errno or
//! the clock alone never joins two records.
use super::{ObsFormat, ObserveArgs, ROLE, RunIdV1, run_identity};
use abi::execution_rejection::{self as rejection, Row as KernelRow, Site as KernelSite};
use abi::image_replacement_timing as timing;
use anyhow::{Result, bail};
use refusal::{PEER_SLOT_SHIFT, ROW_BYTES, Row, RowError, Site};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::fmt::Write as _;
use std::path::Path;

#[path = "../../../libraryOS/linux_libos/src/refusal.rs"]
#[allow(dead_code)] // The writer's half is used by the tests.
pub(crate) mod refusal;

const SCHEMA: &str = "kagiroi.obs.failures.v1";
pub(crate) const REFUSALS_FILE: &str = "libos-refusals.bin";
/// The milestone in which a capture states the digest of that file.
pub(crate) const REFUSALS_SHA256: &str = "libos_refusals_sha256";
const TIMING_FILE: &str = "image-replacement-timing.bin";
const LIMITS: [&str; 2] = [
    "空の記録は、断られた要求が無かった証明にはならない",
    "カーネルの記録に残るのは、種類ごとに最初の1件だけ",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Status {
    Read,
    Absent,
    /// The bytes are whole, and of a version this reader does not know.
    UnsupportedVersion,
    /// The record was still being written when it was saved.
    Writing,
    Corrupt,
    /// Not the bytes the report of the capture describes.
    DigestMismatch,
}

#[derive(Debug, Serialize)]
struct Source {
    path: &'static str,
    status: Status,
    detail: String,
}

/// Where a finding is in the saved run.
#[derive(Debug, Serialize)]
struct Evidence {
    path: &'static str,
    sha256: String,
    offset: usize,
    length: usize,
}

#[derive(Debug, Serialize)]
struct Failure {
    evidence: Evidence,
    /// The process number with its generation.
    process: Option<u32>,
    request: Option<u32>,
    call: Option<u32>,
    errno: Option<i64>,
    site: Option<String>,
    observed: Vec<String>,
    undetermined: Vec<String>,
    next_step: &'static str,
}

#[derive(Debug, Serialize)]
struct Report {
    schema: &'static str,
    role: &'static str,
    acceptance_eligible: bool,
    release_proof: bool,
    direct_merge: bool,
    run_id: RunIdV1,
    sources: Vec<Source>,
    failures: Vec<Failure>,
    limits: [&'static str; 2],
}

const COPY: &str = "渡す番地を、直前に読み書きできた領域に替えて、同じ呼び出しを一度試す。通れば番地の誤りが残る。同じ段階で断られれば、番地の誤りという説明を退け、コピーの側を調べる";
const ALONE: &str = "ほかの処理を止めて、同じ呼び出しを一度試す。通れば取り合いが残る。同じ段階で断られれば、取り合いという説明を退け、要求そのものを調べる";
const CHILDREN: &str = "動いている子が無い状態で、同じ作成を一度試す。通れば子の数や取り合いが残る。同じ理由で断られれば、それらの説明を退け、親の状態を調べる";
const FILE: &str = "同じファイルを cat で最後まで読む。読めればファイルの中身か実行の権限が残る。同じ errno なら中身という説明を退け、作業領域の応答を調べる";

/// What the stage is, and the one thing to try next with what each result
/// rules out.
fn libos_stage(site: Site) -> (&'static str, &'static str) {
    match site {
        Site::WorkspaceAdmission => ("作業領域への要求を、カーネルが受け付けなかった", COPY),
        Site::WorkspaceTimeout => ("作業領域の応答が、期限までに来なかった", ALONE),
        Site::WorkspaceMismatch => ("作業領域の応答が、出した要求と合わなかった", ALONE),
        Site::WorkspaceAnswer => (
            "作業領域のサーバーが、この errno を答えた",
            "同じ操作を別の新しいファイルで一度試す。通れば元のファイルの状態が残る。同じ errno なら、ファイルの状態という説明を退け、サーバーを調べる",
        ),
        Site::WorkspaceBuffer => ("作業領域の応答を、渡された領域へ書けなかった", COPY),
        Site::WorkspaceBinding => ("ファイルの番号を、作業領域につなげなかった", ALONE),
        Site::ExecInput => ("呼び出しが渡した名前か、引数か、環境を読めなかった", COPY),
        Site::ExecOpen => (
            "実行するファイルを開けなかったか、実行を許されなかった",
            FILE,
        ),
        Site::ExecRead => (
            "実行するファイルの先頭を、プログラムとして読めなかった",
            FILE,
        ),
        Site::ExecLoad => ("新しいプログラムの配置を作れなかった", FILE),
        Site::ExecImage => ("新しいプログラムへの切替を、カーネルが断った", ALONE),
    }
}

fn kernel_stage(site: KernelSite) -> (&'static str, &'static str) {
    match site {
        KernelSite::PathCopyIn
        | KernelSite::UnlockedSyscallCopyIn
        | KernelSite::PollInitialRead
        | KernelSite::FutexInitialRead => ("利用者のメモリーから読むコピー", COPY),
        KernelSite::UnlockedSyscallCopyOut
        | KernelSite::PollInitialWrite
        | KernelSite::CloneParentTidCopyOut
        | KernelSite::CloneChildTidCopyOut => ("利用者のメモリーへ書くコピー", COPY),
        KernelSite::WaitsetRegistration => ("待機の登録", ALONE),
        KernelSite::WaitsetCompletion => ("待機からの再開", ALONE),
        KernelSite::CloneAdmission | KernelSite::CloneBusy => ("子の作成の受付", CHILDREN),
        KernelSite::ReleaseAdmission => ("終わったプロセスの解放の受付", ALONE),
    }
}

fn errno_text(errno: i64) -> String {
    let name = match errno {
        2 => "ENOENT",
        5 => "EIO",
        7 => "E2BIG",
        8 => "ENOEXEC",
        11 => "EAGAIN",
        12 => "ENOMEM",
        14 => "EFAULT",
        16 => "EBUSY",
        28 => "ENOSPC",
        _ => return format!("errno {errno}"),
    };
    format!("{name}（{errno}）")
}

fn call_text(call: u32) -> String {
    let name = match call {
        56 => "openat",
        57 => "close",
        61 => "getdents64",
        63 => "read",
        64 => "write",
        67 => "pread64",
        68 => "pwrite64",
        79 => "newfstatat",
        80 => "fstat",
        220 => "clone",
        221 => "execve",
        222 => "mmap",
        281 => "execveat",
        435 => "clone3",
        _ => return format!("システムコール {call} 番"),
    };
    format!("システムコール {name}（{call} 番）")
}

fn process_text(process: u32) -> String {
    format!(
        "プロセス {process}（枠 {}、世代 {}）",
        abi::proc::pid_slot_v1(process),
        abi::proc::pid_generation_v1(process)
    )
}

fn libos_failure(row: &Row, evidence: Evidence) -> Failure {
    let refusal = row.refusal;
    let site = Site::from_code(refusal.site);
    let mut observed = vec![format!(
        "{}の{}に、{}が返った（要求 {}）",
        process_text(row.process),
        call_text(row.call),
        errno_text(row.errno.into()),
        row.request
    )];
    let mut undetermined = Vec::new();
    let next_step = if let Some(site) = site {
        let (stage, next) = libos_stage(site);
        let mut text = format!(
            "同じ要求の中で断った所: {stage}（{site:?}、{}",
            errno_text(refusal.errno.into())
        );
        if refusal.operation != 0 {
            let _ = write!(text, "、操作 {}", refusal.operation);
        }
        if refusal.peer != 0 {
            let seq = refusal.peer & ((1 << PEER_SLOT_SHIFT) - 1);
            let slot = (refusal.peer >> PEER_SLOT_SHIFT) - 1;
            let _ = write!(text, "、接続の枠 {slot} の {seq} 番");
        }
        observed.push(text + "）");
        undetermined.push("その段階のどの条件に当たったか。条件までは記録しない".to_owned());
        next
    } else {
        undetermined.push(if refusal.site == 0 {
            "どの段階で断られたか。互換層に、この所を残す記録が無い".to_owned()
        } else {
            format!("どの段階か。この読取器は、段階 {} を知らない", refusal.site)
        });
        "同じ呼び出しを一度だけ行う短いプログラムで試す。通れば呼び出しの種類という説明を退け、その時の状態を調べる。断られれば、その呼び出しを互換層で追う"
    };
    if site.is_some() && refusal.errno != row.errno {
        undetermined.push("段階の errno が、返った errno に変わった所".to_owned());
    }
    if row.refusals > 1 {
        undetermined.push(format!(
            "この要求の中のほかの {} 件の拒否。返った errno につながる最初の1件だけが残る",
            row.refusals - 1
        ));
    }
    if row.lost != 0 {
        undetermined.push(format!("書けなかったほかの失敗 {} 件", row.lost));
    }
    if row.request == refusal::LAST_REQUEST {
        undetermined.push("このプログラムの後の失敗。書く数の上限に達した".to_owned());
    }
    Failure {
        evidence,
        process: Some(row.process),
        request: Some(row.request),
        call: Some(row.call),
        errno: Some(row.errno.into()),
        site: site.map(|site| format!("{site:?}")),
        observed,
        undetermined,
        next_step,
    }
}

fn kernel_failure(record: rejection::Record, evidence: Evidence) -> Option<Failure> {
    let words = record.words();
    let site = KernelSite::from_code(words[1])?;
    let value = |word: usize| (words[3] & (1 << (word - 5)) != 0).then_some(words[word]);
    let (stage, next_step) = kernel_stage(site);
    let process = value(5).and_then(|pid| u32::try_from(pid).ok());
    let errno = value(14).map(|errno| (errno as i64).wrapping_neg());
    // These two copies state the Linux call they belong to.
    let call = matches!(
        site,
        KernelSite::UnlockedSyscallCopyIn | KernelSite::UnlockedSyscallCopyOut
    )
    .then(|| value(13).and_then(|call| u32::try_from(call).ok()))
    .flatten();
    let mut observed = vec![format!(
        "カーネルが断った所: {stage}（{site:?}、理由 {}、値 {:?} {:?}）",
        words[2],
        value(12),
        value(13)
    )];
    if let Some(errno) = errno {
        observed.push(format!("返す値は {}", errno_text(errno)));
    }
    observed.extend(process.map(process_text));
    observed.extend(call.map(call_text));
    Some(Failure {
        evidence,
        process,
        request: None,
        call,
        errno,
        site: Some(format!("{site:?}")),
        observed,
        undetermined: vec![
            "利用者のどの要求か。カーネルの記録に要求番号が無い".to_owned(),
            "同じ種類の、後の拒否".to_owned(),
        ],
        next_step,
    })
}

/// The rows that end `bytes`: a program in the guest appends them to its own
/// output, and each row shows by its check word that it is one.
pub(crate) fn trailing_rows(bytes: &[u8]) -> &[u8] {
    let (_, rows) = bytes.as_rchunks::<ROW_BYTES>();
    let count = rows
        .iter()
        .rev()
        .take_while(|row| Row::decode(row).is_ok())
        .count();
    &bytes[bytes.len() - count * ROW_BYTES..]
}

/// The report of the capture that states a digest, and the digest. A capture
/// that ended early leaves its milestones in the file of its failure.
fn capture_digest(run: &Path) -> Option<(String, String)> {
    std::fs::read_dir(run).ok()?.flatten().find_map(|entry| {
        let name = entry.file_name().into_string().ok()?;
        let report = (name.starts_with("initial-export-") && name.ends_with(".json"))
            .then(|| super::read_json_object(&entry.path()))??;
        let milestones = ["/capture/milestones", "/milestones"]
            .iter()
            .find_map(|at| report.pointer(at))?;
        Some((name, milestones[REFUSALS_SHA256].as_str()?.to_owned()))
    })
}

/// The bytes of a record and their digest, unless `stated` (a report of the
/// capture and the digest it states) contradicts them.
fn load(
    run: &Path,
    path: &'static str,
    stated: Option<(String, String)>,
    sources: &mut Vec<Source>,
) -> Option<(Vec<u8>, String)> {
    let mut source = |status, detail| {
        sources.push(Source {
            path,
            status,
            detail,
        });
    };
    let bytes = match std::fs::read(run.join(path)) {
        Ok(bytes) => bytes,
        Err(error) => {
            source(Status::Absent, error.to_string());
            return None;
        }
    };
    let sha256 = hex::encode(Sha256::digest(&bytes));
    let detail = match stated {
        Some((report, digest)) if digest != sha256 => {
            let detail = format!("{report} が述べる記録と違うので使わない");
            source(Status::DigestMismatch, detail);
            return None;
        }
        Some((report, _)) => format!("{report} の述べるダイジェストと一致"),
        None => "この記録を述べる報告が無く、どの起動のものか確かめられない".to_owned(),
    };
    source(Status::Read, detail);
    Some((bytes, sha256))
}

fn mark(sources: &mut [Source], status: Status, detail: String) {
    if let Some(source) = sources.last_mut() {
        source.status = status;
        source.detail = detail;
    }
}

fn libos_failures(run: &Path, sources: &mut Vec<Source>) -> Vec<Failure> {
    let Some((bytes, sha256)) = load(run, REFUSALS_FILE, capture_digest(run), sources) else {
        return Vec::new();
    };
    let (rows, rest) = bytes.as_chunks::<ROW_BYTES>();
    let mut failures = Vec::new();
    // Each row carries its own check, so the others still count.
    if !rest.is_empty() {
        let detail = format!("最後の {} バイトは行の途中", rest.len());
        mark(sources, Status::Writing, detail);
    }
    for (index, row) in rows.iter().enumerate() {
        match Row::decode(row) {
            Ok(row) => failures.push(libos_failure(
                &row,
                Evidence {
                    path: REFUSALS_FILE,
                    sha256: sha256.clone(),
                    offset: index * ROW_BYTES,
                    length: ROW_BYTES,
                },
            )),
            Err(RowError::Version(version)) => mark(
                sources,
                Status::UnsupportedVersion,
                format!("{} 行目は、この読取器が知らない版 {version}", index + 1),
            ),
            Err(RowError::Damaged) => mark(
                sources,
                Status::Corrupt,
                format!("{} 行目が壊れている", index + 1),
            ),
        }
    }
    failures
}

fn kernel_failures(run: &Path, sources: &mut Vec<Source>) -> Vec<Failure> {
    let report = "image-replacement-observer.json";
    let stated = super::read_json_object(&run.join(report)).and_then(|value| {
        let digest = value.pointer("/timing/raw_sha256")?.as_str()?;
        Some((report.to_owned(), digest.to_owned()))
    });
    let Some((bytes, sha256)) = load(run, TIMING_FILE, stated, sources) else {
        return Vec::new();
    };
    let rows = match timing::decode(&bytes).map(|snapshot| snapshot.execution_rejections) {
        Ok(Some(rows)) => rows,
        Err(timing::Error::Writing) => {
            mark(sources, Status::Writing, "採取した時に書込みの途中".into());
            return Vec::new();
        }
        Ok(None) | Err(_) => {
            // The versions are compared before the content is called damaged.
            let word = |at: usize| bytes.get(at..at + 8).map(|raw| raw.try_into().unwrap());
            let version = |at: usize| word(at + 8).map(u64::from_le_bytes);
            let own = word(0) == Some(timing::MAGIC.to_le_bytes());
            let (status, detail) = if own
                && (version(0) != Some(timing::VERSION)
                    || version(timing::EXECUTION_REJECTION_OFFSET) != Some(rejection::VERSION))
                && bytes.len() == timing::BYTES
            {
                let known = (timing::VERSION, rejection::VERSION);
                let detail = format!("記録と拒否の欄の版が、この読取器の {known:?} と違う");
                (Status::UnsupportedVersion, detail)
            } else {
                (
                    Status::Corrupt,
                    "長さか値が、決まった形に合わない".to_owned(),
                )
            };
            mark(sources, status, detail);
            return Vec::new();
        }
    };
    rows.into_iter()
        .enumerate()
        .filter_map(|(index, row)| {
            let KernelRow::Complete(record) = row else {
                return None;
            };
            let words = rejection::HEADER_WORDS + index * rejection::ROW_WORDS;
            let evidence = Evidence {
                path: TIMING_FILE,
                sha256: sha256.clone(),
                offset: timing::EXECUTION_REJECTION_OFFSET + words * 8,
                length: rejection::ROW_WORDS * 8,
            };
            kernel_failure(record, evidence)
        })
        .collect()
}

fn build(run: &Path, pid: Option<u64>) -> Result<Report> {
    if !run.is_dir() {
        bail!("OBSERVE_RUN_NOT_DIRECTORY: {}", run.display());
    }
    let mut sources = Vec::new();
    let mut failures = libos_failures(run, &mut sources);
    failures.extend(kernel_failures(run, &mut sources));
    failures.retain(|failure| pid.is_none_or(|pid| failure.process.map(u64::from) == Some(pid)));
    Ok(Report {
        schema: SCHEMA,
        role: ROLE,
        acceptance_eligible: false,
        release_proof: false,
        direct_merge: false,
        run_id: run_identity(run)?.0,
        sources,
        failures,
        limits: LIMITS,
    })
}

fn text(report: &Report) -> String {
    let mut out = format!(
        "断られた要求: {} 件（診断用。受入れの根拠にはならない）\n\n読んだ記録\n",
        report.failures.len()
    );
    for source in &report.sources {
        let status = match source.status {
            Status::Read => "読めた",
            Status::Absent => "無い",
            Status::UnsupportedVersion => "版が非対応",
            Status::Writing => "書込みの途中",
            Status::Corrupt => "壊れている",
            Status::DigestMismatch => "ダイジェスト不一致",
        };
        let _ = writeln!(out, "- {}: {status}。{}", source.path, source.detail);
    }
    for (index, failure) in report.failures.iter().enumerate() {
        let _ = writeln!(out, "\n{}. 観測できたこと", index + 1);
        for line in &failure.observed {
            let _ = writeln!(out, "   - {line}");
        }
        let Evidence {
            path,
            sha256,
            offset,
            length,
        } = &failure.evidence;
        let _ = writeln!(
            out,
            "   - 根拠: {path} の {offset} バイト目から {length} バイト（sha256 {sha256}）"
        );
        let _ = writeln!(out, "   まだ特定できないこと");
        for line in &failure.undetermined {
            let _ = writeln!(out, "   - {line}");
        }
        let _ = writeln!(out, "   次に試すこと\n   - {}", failure.next_step);
    }
    let _ = writeln!(out, "\n読むときの注意");
    for line in report.limits {
        let _ = writeln!(out, "- {line}");
    }
    out
}

pub(super) fn run(args: &ObserveArgs) -> Result<()> {
    let report = build(&args.run, args.pid)?;
    match args.format {
        ObsFormat::Text => print!("{}", text(&report)),
        ObsFormat::Json => println!("{}", serde_json::to_string_pretty(&report)?),
        ObsFormat::Jsonl => println!("{}", serde_json::to_string(&report)?),
    }
    Ok(())
}

#[cfg(test)]
#[path = "observe_failure_tests.rs"]
mod tests;
