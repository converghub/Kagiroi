//! `xtask observe`: the Phase 0 viewer of the observation timeline
//! (`docs/plans/observation-timeline-v1-20261024.md` §3.4 and the "0 viewer"
//! row of §5).
//!
//! It normalizes data that one run already left on disk (the serial log,
//! KLog2 chunks, a stdio ring snapshot, the unified stop record and host
//! JSON) into `kagiroi.obs.v1` envelopes on one timeline. Guest, libOS and
//! the capture paths are untouched, and every reader is an existing one
//! (`klog2::observation_trace`, the ABI stdio ring codecs and bounds,
//! `abi::stop_record` and `stop_record::verdict_value`).
//!
//! A stdio ring snapshot is read by its magic alone: stdio ring V3 (`KSO3`,
//! `docs/plans/observation-timeline-phase1-stdio-v1-20261024.md` §3.3) or
//! stdout ring V2 (`XORO`). There is no flag or environment switch.
//!
//! Rules kept here (§3.1, §3.5):
//! - `t_origin` is set only where the record itself names its clock (a KLog2
//!   V2 event with a clock delta, a stop slot with counter and counter kind).
//!   KLog2 V1 `timestamp_delta` is an order key, a zero V2 clock delta means
//!   no clock provider, and nothing else carries an origin time; those stay
//!   `unknown` and keep their source order. No time is reconstructed.
//! - `stop_coverage`, `capture_coverage` and `transport_closure` are reported
//!   separately per producer instance with reasons. Legacy shortfalls are
//!   `partial` with `expected_legacy=true` and never fail the command. An
//!   `end` record is never synthesized.
//! - Serial text is shown, never interpreted: no judgement reads its content.
//! - Every output is `role=diagnostic_fallback`, `acceptance_eligible=false`,
//!   `release_proof=false`. The display order is not a causal order.
//!
//! `--failures` is a second view of the same run directory: the recorded
//! refusals of requests instead of the timeline (`failure`).
use crate::cmd::klog2;
use abi::log::{
    STDIO_RECORD_HEADER_BYTES_V3, STDIO_RING_HEADER_BYTES_V3, STDIO_RING_MAGIC_V3,
    STDIO_STREAM_STDERR, STDIO_STREAM_STDOUT, STDOUT_RING_CAPACITY_OFFSET_V2,
    STDOUT_RING_CONS_OFFSET_V2, STDOUT_RING_DROPPED_OFFSET_V2, STDOUT_RING_FLAGS_OFFSET_V2,
    STDOUT_RING_HEADER_BYTES_V2, STDOUT_RING_MAGIC_OFFSET_V2, STDOUT_RING_MAGIC_V2,
    STDOUT_RING_PROD_OFFSET_V2, STDOUT_RING_RECORD_HEADER_BYTES_V2, STDOUT_RING_VERSION_OFFSET_V2,
    STDOUT_RING_VERSION_V2, StdioRecordHeaderV3, StdioRingHeaderFieldsV3,
    decode_stdio_record_header_v3, decode_stdio_ring_header_v3, stdio_ring_copy_wrapped_v3,
    stdio_ring_record_is_readable_v3, stdio_ring_used_bytes_v3, stdout_ring_capacity_is_valid_v2,
    stdout_ring_record_is_readable_v2, stdout_ring_record_wire_len_v2, stdout_ring_used_bytes_v2,
};
use abi::stop_record as w;
use anyhow::{Context, Result, bail};
use clap::{Args, ValueEnum};
use serde::{Serialize, Serializer};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::fs::{self, OpenOptions};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

#[path = "observe_failure.rs"]
pub(crate) mod failure;

pub const ENVELOPE_SCHEMA: &str = "kagiroi.obs.v1";
pub const TIMELINE_SCHEMA: &str = "kagiroi.obs.timeline.v1";
pub const STDIO_GAPS_SCHEMA: &str = "kagiroi.obs.stdio_gaps.v1";
const ROLE: &str = "diagnostic_fallback";
/// Serial log names written by `xtask run` and by the fixed capture paths.
/// A run directory must hold at most one of them.
const SERIAL_LOG_NAMES: [&str; 2] = ["serial.log", "serial.diagnostic.log"];
const STOP_RECORD_FILE: &str = "stop-record.bin";
const STOP_REGISTERS_FILE: &str = "gpu-failure-registers.json";
/// Host JSON written next to a run by the capture paths. A capture-time
/// `stop-verdict.json` is shown as written; the judgments use only the
/// verdict this command derives from `stop-record.bin`.
const HOST_JSON_FILES: [&str; 4] = [
    "guest-terminal.json",
    "stop-record.json",
    "stop-verdict.json",
    "qemu-run-outcome.json",
];
/// (file, field, identity key) pairs that name the run.
const RUN_IDENTITY_FIELDS: [(&str, &str, &str); 5] = [
    ("stop-record.json", "run_sha256", "run_sha256"),
    ("stop-record.json", "source_generation", "source_generation"),
    (
        "guest-terminal.json",
        "source_generation",
        "source_generation",
    ),
    ("run-meta.json", "boot_id", "boot_id"),
    ("manifest.json", "boot_id", "boot_id"),
];
const KLOG2_DISCOVERY_MAX_DEPTH: usize = 6;
const ORDERING: &str = "source order within each stream; streams in kind rank (boot, event, stdio, host, stop); heads that share a known clock domain merge by t_origin; display order only, never a causal order";

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum ObsKind {
    Boot,
    Event,
    Stdio,
    Stop,
    Progress,
    Gate,
    Host,
}

impl ObsKind {
    fn name(self) -> &'static str {
        match self {
            Self::Boot => "boot",
            Self::Event => "event",
            Self::Stdio => "stdio",
            Self::Stop => "stop",
            Self::Progress => "progress",
            Self::Gate => "gate",
            Self::Host => "host",
        }
    }
}

/// KLog2 `EventClass`, as named by the KLog2 reader.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum ObsClass {
    Proof,
    Diagnostic,
    Perf,
    Emergency,
}

impl ObsClass {
    fn name(self) -> &'static str {
        match self {
            Self::Proof => "proof",
            Self::Diagnostic => "diagnostic",
            Self::Perf => "perf",
            Self::Emergency => "emergency",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum ObsFormat {
    Text,
    Json,
    Jsonl,
}

#[derive(Clone, Debug, Args)]
pub struct ObserveArgs {
    /// Run directory (Phase 0 resolves a path only; there is no run journal yet)
    #[arg(long, value_name = "PATH")]
    pub run: PathBuf,
    /// Producer display name (`Kernel`, `DisplayOS`, `Linux`, `Host`, ...)
    #[arg(long, value_name = "NAME")]
    pub producer: Option<String>,
    #[arg(long, value_enum)]
    pub kind: Option<ObsKind>,
    /// KLog2 EventClass; records without a class never match
    #[arg(long, value_enum)]
    pub class: Option<ObsClass>,
    /// Records whose pid is known and equal; an unknown pid never matches
    #[arg(long, value_name = "N")]
    pub pid: Option<u64>,
    /// stdio records whose fd (the stream: 1 stdout, 2 stderr) is known and equal; an unknown fd never matches
    #[arg(long, value_parser = clap::value_parser!(u8).range(1..=2))]
    pub fd: Option<u8>,
    /// Lower bound `<clock-domain>:<ticks>`; records without that domain are excluded
    #[arg(long, value_name = "DOMAIN:TICKS")]
    pub since: Option<String>,
    /// Upper bound `<clock-domain>:<ticks>`; records without that domain are excluded
    #[arg(long, value_name = "DOMAIN:TICKS")]
    pub until: Option<String>,
    #[arg(long, value_enum, default_value_t = ObsFormat::Text)]
    pub format: ObsFormat,
    /// Write accepted stdio bytes raw to `<DIR>/stdio/` (independent of the display filters)
    #[arg(long, value_name = "DIR")]
    pub export_stdio: Option<PathBuf>,
    /// Sealed Kernel ELF of the same run, passed to StopVerdictV1 for symbols
    #[arg(long, value_name = "PATH")]
    pub kernel_elf: Option<PathBuf>,
    /// Print the recorded refusals of requests instead of the timeline (`--pid` and `--format` apply)
    #[arg(long, conflicts_with_all = ["producer", "kind", "class", "fd", "since", "until", "export_stdio", "kernel_elf"])]
    pub failures: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct RunIdV1 {
    pub path: String,
    pub run_sha256: Option<String>,
    pub source_generation: Option<String>,
    pub boot_id: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SeqBasis {
    /// Assigned by the producer; a gap is loss.
    Producer,
    /// Assigned by this viewer in source order; a gap means nothing.
    HostOrdinal,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct KnownTimeV1 {
    pub domain: String,
    pub ticks: u64,
    pub frequency_hz: Option<u64>,
    pub basis: &'static str,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TOrigin {
    Unknown,
    Known(KnownTimeV1),
}

impl Serialize for TOrigin {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        match self {
            Self::Unknown => serializer.serialize_str("unknown"),
            Self::Known(time) => time.serialize(serializer),
        }
    }
}

impl TOrigin {
    fn label(&self) -> String {
        match self {
            Self::Unknown => "unknown".to_owned(),
            Self::Known(time) => format!("{}:{}", time.domain, time.ticks),
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct HostObservedV1 {
    pub unix_ns: Option<u64>,
    pub source: &'static str,
    pub path: String,
}

fn serialize_hex<S: Serializer>(
    bytes: &[u8],
    serializer: S,
) -> std::result::Result<S::Ok, S::Error> {
    serializer.serialize_str(&hex::encode(bytes))
}

#[derive(Clone, Debug, Serialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum PayloadV1 {
    Bytes {
        len: usize,
        #[serde(rename = "hex", serialize_with = "serialize_hex")]
        bytes: Vec<u8>,
    },
    Typed {
        schema: String,
        value: Value,
    },
}

impl PayloadV1 {
    fn bytes(bytes: Vec<u8>) -> Self {
        Self::Bytes {
            len: bytes.len(),
            bytes,
        }
    }

    fn digest(&self) -> String {
        let digest = match self {
            Self::Bytes { bytes, .. } => Sha256::digest(bytes),
            Self::Typed { value, .. } => {
                Sha256::digest(serde_json::to_vec(value).unwrap_or_default())
            }
        };
        format!("sha256:{}", hex::encode(digest))
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct SourceRefV1 {
    pub path: String,
    pub offset: Option<u64>,
}

/// One `kagiroi.obs.v1` envelope.
#[derive(Clone, Debug, Serialize)]
pub struct ObsRecordV1 {
    pub schema: &'static str,
    pub run_id: RunIdV1,
    pub stream: String,
    pub producer: String,
    pub class: Option<String>,
    pub kind: ObsKind,
    pub seq: u64,
    pub seq_basis: SeqBasis,
    pub t_origin: TOrigin,
    pub t_host_observed: HostObservedV1,
    pub payload: PayloadV1,
    pub dropped: Option<u64>,
    pub digest: String,
    pub source: SourceRefV1,
    /// Source facts kept beside the envelope fields (stdio ring V3: the
    /// writing thread, the syscall fd and the record flags).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attributes: Option<Value>,
    #[serde(skip)]
    pid: Option<u64>,
    #[serde(skip)]
    fd: Option<u8>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum JudgmentStatus {
    Complete,
    Partial,
    Unexplained,
    NotApplicable,
}

impl JudgmentStatus {
    fn name(self) -> &'static str {
        match self {
            Self::Complete => "complete",
            Self::Partial => "partial",
            Self::Unexplained => "unexplained",
            Self::NotApplicable => "not_applicable",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ReasonV1 {
    pub code: &'static str,
    pub detail: String,
    /// A shortfall of the pre-observation formats (KLog2 V1, rings without
    /// `end`, no clock); explained as `partial`, never a phase failure.
    pub expected_legacy: bool,
}

fn reason(code: &'static str, expected_legacy: bool, detail: impl Into<String>) -> ReasonV1 {
    ReasonV1 {
        code,
        detail: detail.into(),
        expected_legacy,
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct JudgmentV1 {
    pub status: JudgmentStatus,
    pub basis: String,
    pub reasons: Vec<ReasonV1>,
}

impl JudgmentV1 {
    fn not_applicable(basis: impl Into<String>) -> Self {
        Self {
            status: JudgmentStatus::NotApplicable,
            basis: basis.into(),
            reasons: Vec::new(),
        }
    }

    /// Complete when nothing is missing, otherwise partial with the reasons.
    fn from_reasons(basis: impl Into<String>, reasons: Vec<ReasonV1>) -> Self {
        Self {
            status: if reasons.is_empty() {
                JudgmentStatus::Complete
            } else {
                JudgmentStatus::Partial
            },
            basis: basis.into(),
            reasons,
        }
    }
}

const STOP_NOT_APPLICABLE: &str =
    "stop coverage belongs to the Kernel stop record producer (KAGIROI_STOP_V1)";

#[derive(Clone, Debug, Serialize)]
pub struct ProducerCompletenessV1 {
    pub stream: String,
    pub producer: String,
    pub kind: ObsKind,
    pub records: usize,
    pub stop_coverage: JudgmentV1,
    pub capture_coverage: JudgmentV1,
    pub transport_closure: JudgmentV1,
}

#[derive(Clone, Debug, Serialize)]
pub struct RunCompletenessV1 {
    pub stop_coverage: JudgmentV1,
    pub capture_coverage: JudgmentV1,
    pub transport_closure: JudgmentV1,
}

/// Raw byte layout of one stdio stream for `--export-stdio`.
#[derive(Clone, Debug, Default)]
struct StdioGapsV1 {
    source: String,
    /// Gaps of the whole stream, written into every gaps file of the stream.
    gaps: Vec<Value>,
    /// Gaps of one export key (`<pid>` or `unknown-pid.<stem>`), such as the
    /// record boundaries of that key's files.
    keyed: BTreeMap<String, Vec<Value>>,
}

pub struct TimelineV1 {
    pub run_id: RunIdV1,
    pub run_id_provenance: BTreeMap<String, String>,
    pub sources: Vec<Value>,
    pub producers: Vec<ProducerCompletenessV1>,
    pub run: RunCompletenessV1,
    pub records: Vec<ObsRecordV1>,
    stdio_gaps: BTreeMap<String, StdioGapsV1>,
}

struct StreamBuild {
    records: Vec<ObsRecordV1>,
    completeness: ProducerCompletenessV1,
}

struct BuildContext<'a> {
    run: &'a Path,
    run_id: RunIdV1,
}

impl BuildContext<'_> {
    fn relative(&self, path: &Path) -> String {
        path.strip_prefix(self.run)
            .unwrap_or(path)
            .display()
            .to_string()
    }

    #[allow(clippy::too_many_arguments)]
    fn record(
        &self,
        stream: &str,
        producer: &str,
        class: Option<String>,
        kind: ObsKind,
        seq: u64,
        seq_basis: SeqBasis,
        t_origin: TOrigin,
        observed: &HostObservedV1,
        payload: PayloadV1,
        dropped: Option<u64>,
        source: SourceRefV1,
    ) -> ObsRecordV1 {
        ObsRecordV1 {
            schema: ENVELOPE_SCHEMA,
            run_id: self.run_id.clone(),
            stream: stream.to_owned(),
            producer: producer.to_owned(),
            class,
            kind,
            seq,
            seq_basis,
            t_origin,
            t_host_observed: observed.clone(),
            digest: payload.digest(),
            payload,
            dropped,
            source,
            attributes: None,
            pid: None,
            fd: None,
        }
    }
}

/// Collection time of a file: its modification time, never an origin time.
fn host_observed(ctx: &BuildContext<'_>, path: &Path) -> HostObservedV1 {
    let unix_ns = fs::metadata(path)
        .and_then(|meta| meta.modified())
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .and_then(|elapsed| u64::try_from(elapsed.as_nanos()).ok());
    HostObservedV1 {
        unix_ns,
        source: "file_mtime",
        path: ctx.relative(path),
    }
}

fn read_json_object(path: &Path) -> Option<Value> {
    let value: Value = serde_json::from_slice(&fs::read(path).ok()?).ok()?;
    value.is_object().then_some(value)
}

fn run_identity(run: &Path) -> Result<(RunIdV1, BTreeMap<String, String>)> {
    let mut values: BTreeMap<&str, (String, &str)> = BTreeMap::new();
    for (file, field, key) in RUN_IDENTITY_FIELDS {
        let Some(value) = read_json_object(&run.join(file)) else {
            continue;
        };
        let Some(found) = value[field].as_str() else {
            continue;
        };
        match values.get(key) {
            Some((existing, origin)) if existing != found => bail!(
                "OBSERVE_RUN_IDENTITY_CONFLICT: {key} is {existing} in {origin} but {found} in {file}; one timeline holds one run"
            ),
            Some(_) => {}
            None => {
                values.insert(key, (found.to_owned(), file));
            }
        }
    }
    let get = |key: &str| values.get(key).map(|(value, _)| value.clone());
    let identity = RunIdV1 {
        path: run.display().to_string(),
        run_sha256: get("run_sha256"),
        source_generation: get("source_generation"),
        boot_id: get("boot_id"),
    };
    let provenance = values
        .iter()
        .map(|(key, (_, file))| ((*key).to_owned(), (*file).to_owned()))
        .collect();
    Ok((identity, provenance))
}

/// Builds the whole timeline of one run directory (unfiltered).
pub fn build_timeline(run: &Path, kernel_elf: Option<&Path>) -> Result<TimelineV1> {
    if !run.is_dir() {
        bail!("OBSERVE_RUN_NOT_DIRECTORY: {}", run.display());
    }
    let (run_id, run_id_provenance) = run_identity(run)?;
    let ctx = BuildContext { run, run_id };
    let mut sources = Vec::new();
    let mut ranked: Vec<StreamBuild> = Vec::new();
    let mut stdio_gaps = BTreeMap::new();
    let mut run_capture_reasons = Vec::new();

    match serial_stream(&ctx)? {
        Some((stream, source)) => {
            ranked.push(stream);
            sources.push(source);
        }
        None => {
            sources.push(json!({"source": "serial", "status": "absent", "detail": "no serial.log or serial.diagnostic.log in the run directory"}));
            run_capture_reasons.push(reason(
                "SERIAL_SOURCE_ABSENT",
                false,
                "no serial.log or serial.diagnostic.log in the run directory",
            ));
        }
    }

    let klog2_dirs = klog2_dirs(run)?;
    if klog2_dirs.is_empty() {
        sources.push(json!({"source": "klog2", "status": "absent", "detail": "no directory with .klog files within the run directory"}));
        run_capture_reasons.push(reason(
            "KLOG2_SOURCE_ABSENT",
            false,
            "no directory with .klog files within the run directory",
        ));
    }
    for dir in &klog2_dirs {
        let (streams, source) = klog2_streams(&ctx, dir)?;
        ranked.extend(streams);
        sources.push(source);
    }

    let rings = stdout_ring_files(run)?;
    if rings.is_empty() {
        sources.push(json!({"source": "stdout_ring", "status": "absent", "detail": "no stdout-ring.bin or stdout-ring-*.bin snapshot in the run directory"}));
        run_capture_reasons.push(reason(
            "STDOUT_RING_SNAPSHOT_ABSENT",
            true,
            "no stdio ring snapshot (V3 or V2) in the run directory; the current capture paths do not save that region, so Linux stdio of this run is not in the timeline",
        ));
    }
    for ring in &rings {
        let (stream, source, gaps) = stdout_ring_stream(&ctx, ring)?;
        if let Some(gaps) = gaps {
            stdio_gaps.insert(stream.completeness.stream.clone(), gaps);
        }
        ranked.push(stream);
        sources.push(source);
    }

    for file in HOST_JSON_FILES {
        let path = run.join(file);
        if let Some(value) = read_json_object(&path) {
            ranked.push(host_stream(&ctx, &path, value));
            sources.push(json!({"source": "host", "status": "found", "path": file}));
        }
    }
    sources.push(json!({"source": "gate", "status": "not_declared_in_phase0", "detail": "no gate verdict artifact is written into a run directory yet"}));

    let stop = match stop_stream(&ctx, kernel_elf)? {
        Some((stream, source)) => {
            sources.push(source);
            Some(stream)
        }
        None => {
            sources.push(json!({"source": "stop_record", "status": "absent", "detail": "no stop-record.bin in the run directory"}));
            None
        }
    };
    let run_stop = match &stop {
        Some(stream) => stream.completeness.stop_coverage.clone(),
        None => JudgmentV1 {
            status: JudgmentStatus::Partial,
            basis: "KAGIROI_STOP_V1 snapshot of the run".to_owned(),
            reasons: vec![reason(
                "STOP_RECORD_ABSENT",
                false,
                "no stop-record.bin in the run directory; the pause state of the cores is not explained",
            )],
        },
    };
    ranked.extend(stop);

    let producers: Vec<ProducerCompletenessV1> = ranked
        .iter()
        .map(|stream| stream.completeness.clone())
        .collect();
    let run_summary = RunCompletenessV1 {
        stop_coverage: run_stop,
        capture_coverage: roll_up(
            &producers,
            |p| &p.capture_coverage,
            run_capture_reasons,
            "every declared source is present and every producer instance is complete",
        ),
        transport_closure: if producers
            .iter()
            .all(|p| p.transport_closure.status == JudgmentStatus::NotApplicable)
        {
            JudgmentV1::not_applicable(
                "no producer instance in the timeline has a stream transport",
            )
        } else {
            roll_up(
                &producers,
                |p| &p.transport_closure,
                Vec::new(),
                "every producer instance with a transport closed (end, ACK, guest cursor)",
            )
        },
    };
    let records = merge_streams(ranked.into_iter().map(|stream| stream.records).collect());
    Ok(TimelineV1 {
        run_id: ctx.run_id.clone(),
        run_id_provenance,
        sources,
        producers,
        run: run_summary,
        records,
        stdio_gaps,
    })
}

fn roll_up(
    producers: &[ProducerCompletenessV1],
    judgment: impl Fn(&ProducerCompletenessV1) -> &JudgmentV1,
    mut reasons: Vec<ReasonV1>,
    basis: &str,
) -> JudgmentV1 {
    for producer in producers {
        let value = judgment(producer);
        if matches!(
            value.status,
            JudgmentStatus::Partial | JudgmentStatus::Unexplained
        ) {
            let codes = value
                .reasons
                .iter()
                .map(|reason| reason.code)
                .collect::<Vec<_>>()
                .join(",");
            reasons.push(reason(
                "PRODUCER_NOT_COMPLETE",
                value.reasons.iter().all(|reason| reason.expected_legacy),
                format!(
                    "{} [{}] is {} ({codes})",
                    producer.producer,
                    producer.stream,
                    value.status.name()
                ),
            ));
        }
    }
    JudgmentV1::from_reasons(basis, reasons)
}

/// Merges streams that are each in source order. The first unfinished
/// stream in rank order supplies the next record unless another head shares
/// its known clock domain with an earlier `t_origin`. Every stream keeps its
/// own order, so a stream of `unknown` records is never reordered.
fn merge_streams(streams: Vec<Vec<ObsRecordV1>>) -> Vec<ObsRecordV1> {
    let total = streams.iter().map(Vec::len).sum();
    let mut cursors = vec![0usize; streams.len()];
    let mut merged = Vec::with_capacity(total);
    while let Some(first) = (0..streams.len()).find(|&i| cursors[i] < streams[i].len()) {
        let mut pick = first;
        if let TOrigin::Known(base) = &streams[first][cursors[first]].t_origin {
            let mut best = base.ticks;
            for (index, stream) in streams.iter().enumerate().skip(first + 1) {
                let Some(head) = stream.get(cursors[index]) else {
                    continue;
                };
                if let TOrigin::Known(time) = &head.t_origin
                    && time.domain == base.domain
                    && time.ticks < best
                {
                    best = time.ticks;
                    pick = index;
                }
            }
        }
        merged.push(streams[pick][cursors[pick]].clone());
        cursors[pick] += 1;
    }
    merged
}

// ---- serial ----------------------------------------------------------------

fn serial_stream(ctx: &BuildContext<'_>) -> Result<Option<(StreamBuild, Value)>> {
    let present: Vec<&str> = SERIAL_LOG_NAMES
        .into_iter()
        .filter(|name| ctx.run.join(name).is_file())
        .collect();
    let name = match present.as_slice() {
        [] => return Ok(None),
        [name] => *name,
        _ => bail!(
            "OBSERVE_SERIAL_SOURCE_AMBIGUOUS: {} hold {}; keep exactly one serial log per run directory",
            ctx.run.display(),
            present.join(" and ")
        ),
    };
    let path = ctx.run.join(name);
    let bytes = fs::read(&path).with_context(|| format!("read {}", path.display()))?;
    let observed = host_observed(ctx, &path);
    let stream = format!("serial:{name}");
    let mut records = Vec::new();
    let mut offset = 0u64;
    for (index, line) in bytes.split_inclusive(|byte| *byte == b'\n').enumerate() {
        records.push(ctx.record(
            &stream,
            "Kernel",
            None,
            ObsKind::Boot,
            index as u64 + 1,
            SeqBasis::HostOrdinal,
            TOrigin::Unknown,
            &observed,
            PayloadV1::bytes(line.to_vec()),
            None,
            SourceRefV1 {
                path: name.to_owned(),
                offset: Some(offset),
            },
        ));
        offset += line.len() as u64;
    }
    let completeness = ProducerCompletenessV1 {
        stream: stream.clone(),
        producer: "Kernel".to_owned(),
        kind: ObsKind::Boot,
        records: records.len(),
        stop_coverage: JudgmentV1::not_applicable(STOP_NOT_APPLICABLE),
        capture_coverage: JudgmentV1::from_reasons(
            "UART byte stream captured by the host serial reader",
            vec![
                reason(
                    "UART_TEXT_NO_FRAMING",
                    true,
                    "UART text has no producer seq, record framing or drop counter; loss and truncation are not detectable",
                ),
                reason(
                    "UART_NO_ORIGIN_TIME",
                    true,
                    "UART lines carry no origin time; t_origin is unknown and the line order is kept",
                ),
            ],
        ),
        transport_closure: JudgmentV1::from_reasons(
            "producer end record of the UART stream",
            vec![reason(
                "UART_NO_END_RECORD",
                true,
                "the UART stream has no end record; the end of the host reader is not the end of the producer",
            )],
        ),
    };
    let source = json!({
        "source": "serial",
        "status": "found",
        "path": name,
        "bytes": bytes.len(),
        "sha256": hex::encode(Sha256::digest(&bytes)),
        "note": "the raw serial dump beside it holds the same stream and is not read",
    });
    Ok(Some((
        StreamBuild {
            records,
            completeness,
        },
        source,
    )))
}

// ---- KLog2 -----------------------------------------------------------------

fn klog2_dirs(run: &Path) -> Result<Vec<PathBuf>> {
    let mut found = Vec::new();
    let mut frontier = vec![(run.to_path_buf(), 0usize)];
    while let Some((dir, depth)) = frontier.pop() {
        if klog2::is_klog2_input(&dir) {
            found.push(dir.clone());
        }
        if depth >= KLOG2_DISCOVERY_MAX_DEPTH {
            continue;
        }
        for entry in fs::read_dir(&dir).with_context(|| format!("read {}", dir.display()))? {
            let entry = entry?;
            if entry.file_type()?.is_dir() {
                frontier.push((entry.path(), depth + 1));
            }
        }
    }
    found.sort();
    Ok(found)
}

fn producer_display_name(kind: u16, producer_id: u32) -> String {
    use abi::klog2::KlogProducerKind as K;
    match kind {
        x if x == K::Kernel as u16 => "Kernel".to_owned(),
        x if x == K::DisplayOS as u16 => "DisplayOS".to_owned(),
        x if x == K::NetworkOS as u16 => "NetworkOS".to_owned(),
        x if x == K::DiagnosticsOS as u16 => "DiagnosticsOS".to_owned(),
        x if x == K::OrchestratorOS as u16 => "OrchestratorOS".to_owned(),
        x if x == K::App as u16 => format!("App{{{producer_id}}}"),
        x if x == K::HostCollector as u16 => "HostCollector".to_owned(),
        other => format!("Unknown{{kind={other}}}"),
    }
}

fn klog2_streams(ctx: &BuildContext<'_>, dir: &Path) -> Result<(Vec<StreamBuild>, Value)> {
    let trace = klog2::observation_trace(dir)?;
    let relative_dir = ctx.relative(dir);
    let relative_dir = if relative_dir.is_empty() {
        ".".to_owned()
    } else {
        relative_dir
    };
    let mut producers: Vec<(u32, u16)> = Vec::new();
    for chunk in &trace.chunks {
        if !producers.contains(&(chunk.producer_id, chunk.producer_kind)) {
            producers.push((chunk.producer_id, chunk.producer_kind));
        }
    }
    let report_streams = trace.artifact_stream_report["streams"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let mut streams = Vec::new();
    for (producer_id, producer_kind) in producers {
        let producer = producer_display_name(producer_kind, producer_id);
        let stream = format!("klog2:{relative_dir}#{producer}/{producer_id}");
        let domain = format!("klog2-clock.{producer}.{producer_id}");
        let chunk_indices: Vec<usize> = trace
            .chunks
            .iter()
            .enumerate()
            .filter(|(_, chunk)| {
                chunk.producer_id == producer_id && chunk.producer_kind == producer_kind
            })
            .map(|(index, _)| index)
            .collect();
        let mut records = Vec::new();
        let mut v1_events = 0usize;
        let mut v2_without_clock = 0usize;
        let mut seqs = Vec::new();
        let mut observed_by_file: BTreeMap<String, HostObservedV1> = BTreeMap::new();
        for event in trace.events.iter().filter(|event| {
            event
                .chunk_index
                .is_some_and(|i| chunk_indices.contains(&i))
        }) {
            let chunk = &trace.chunks[event.chunk_index.unwrap_or_default()];
            let t_origin = if event.header_version < 2 {
                v1_events += 1;
                TOrigin::Unknown
            } else if event.monotonic_counter_delta == 0 {
                v2_without_clock += 1;
                TOrigin::Unknown
            } else {
                match chunk
                    .base_counter
                    .checked_add(event.monotonic_counter_delta)
                {
                    Some(ticks) => TOrigin::Known(KnownTimeV1 {
                        domain: domain.clone(),
                        ticks,
                        frequency_hz: None,
                        basis: "klog2_v2.chunk_base_counter+monotonic_counter_delta (producer clock; unit not recorded)",
                    }),
                    None => TOrigin::Unknown,
                }
            };
            seqs.push(event.event_seq);
            let path = Path::new(&event.file);
            let observed = observed_by_file
                .entry(event.file.clone())
                .or_insert_with(|| host_observed(ctx, path))
                .clone();
            let payload = PayloadV1::Typed {
                schema: "kagiroi.klog2.event.v1".to_owned(),
                value: json!({
                    "event_id": format!("{:#010x}", event.event_id),
                    "event": event.event_name,
                    "actor": event.actor_name,
                    "entity_id": event.entity_id,
                    "correlation": format!("{:016x}{:016x}", event.correlation_id_hi, event.correlation_id_lo),
                    "aux": event.aux,
                    "header_version": event.header_version,
                    "event_seq": event.event_seq,
                    "monotonic_counter_delta": event.monotonic_counter_delta,
                    "chunk_seq": event.chunk_seq,
                    "payload_version": event.payload_version,
                    "payload_len": event.payload.len(),
                    "payload_hex": hex::encode(&event.payload),
                    "decoded": event.decoded,
                }),
            };
            records.push(ctx.record(
                &stream,
                &producer,
                Some(event.event_class.clone()),
                ObsKind::Event,
                event.event_seq,
                SeqBasis::Producer,
                t_origin,
                &observed,
                payload,
                Some(u64::from(chunk.dropped_count)),
                SourceRefV1 {
                    path: ctx.relative(path),
                    offset: Some(event.offset as u64),
                },
            ));
        }
        let mut capture = Vec::new();
        if !trace.errors.is_empty() {
            capture.push(reason("KLOG2_PARSE_ERROR", false, trace.errors.join("; ")));
        }
        let mut chunk_seqs: Vec<u64> = chunk_indices
            .iter()
            .map(|&index| trace.chunks[index].chunk_seq)
            .collect();
        chunk_seqs.sort_unstable();
        let duplicate_chunks = chunk_seqs.windows(2).filter(|w| w[0] == w[1]).count();
        chunk_seqs.dedup();
        let missing_chunks: Vec<String> = chunk_seqs
            .windows(2)
            .filter(|w| w[1] > w[0] + 1)
            .map(|w| format!("{}..{}", w[0] + 1, w[1] - 1))
            .collect();
        if !missing_chunks.is_empty() {
            capture.push(reason(
                "KLOG2_CHUNK_SEQ_GAP",
                false,
                format!(
                    "chunk_seq ranges not captured: {}",
                    missing_chunks.join(",")
                ),
            ));
        }
        if duplicate_chunks > 0 {
            capture.push(reason(
                "KLOG2_CHUNK_SEQ_DUPLICATE",
                false,
                format!("{duplicate_chunks} chunk_seq values appear more than once; their events are shown as captured"),
            ));
        }
        match seqs.first() {
            Some(&first) if first > 1 => capture.push(reason(
                "KLOG2_HISTORY_BEFORE_FIRST_EVENT",
                false,
                format!(
                    "first captured event_seq is {first}; events 1..{} are outside the captured chunks",
                    first - 1
                ),
            )),
            _ => {}
        }
        let gaps = seqs.windows(2).filter(|w| w[1] > w[0] + 1).count();
        let regressions = seqs.windows(2).filter(|w| w[1] <= w[0]).count();
        if gaps > 0 {
            capture.push(reason(
                "KLOG2_EVENT_SEQ_GAP",
                false,
                format!("{gaps} gaps in the producer event_seq (loss)"),
            ));
        }
        if regressions > 0 {
            capture.push(reason(
                "KLOG2_EVENT_SEQ_NOT_INCREASING",
                false,
                format!("{regressions} events do not advance event_seq in source order"),
            ));
        }
        let dropped = chunk_indices
            .iter()
            .map(|&index| trace.chunks[index].dropped_count)
            .max()
            .unwrap_or(0);
        if dropped > 0 {
            capture.push(reason(
                "KLOG2_PRODUCER_REPORTED_DROPS",
                false,
                format!("chunk header dropped_count reaches {dropped}"),
            ));
        }
        if v1_events > 0 {
            capture.push(reason(
                "KLOG2_V1_TIMESTAMP_IS_ORDER",
                true,
                format!("{v1_events} events use the V1 header; timestamp_delta is the producer order key, so t_origin is unknown"),
            ));
        }
        if v2_without_clock > 0 {
            capture.push(reason(
                "KLOG2_V2_CLOCK_ABSENT",
                true,
                format!("{v2_without_clock} V2 events carry monotonic_counter_delta=0 (no clock provider), so t_origin is unknown"),
            ));
        }
        let transport = klog2_transport(&report_streams, producer_id, producer_kind);
        streams.push(StreamBuild {
            completeness: ProducerCompletenessV1 {
                stream: stream.clone(),
                producer: producer.clone(),
                kind: ObsKind::Event,
                records: records.len(),
                stop_coverage: JudgmentV1::not_applicable(STOP_NOT_APPLICABLE),
                capture_coverage: JudgmentV1::from_reasons(
                    "KLog2 chunks of this producer: chunk_seq and event_seq continuity, drop counter, origin clock",
                    capture,
                ),
                transport_closure: transport,
            },
            records,
        });
    }
    let source = json!({
        "source": "klog2",
        "status": "found",
        "path": relative_dir,
        "files": trace.input_files.iter().map(|file| ctx.relative(Path::new(file))).collect::<Vec<_>>(),
        "parse_errors": trace.errors,
        "artifact_stream_report": {
            "verdict": trace.artifact_stream_report["verdict"],
            "primary_reason": trace.artifact_stream_report["primary_reason"],
            "stream_count": trace.artifact_stream_report["stream_count"],
        },
    });
    Ok((streams, source))
}

fn klog2_transport(report_streams: &[Value], producer_id: u32, producer_kind: u16) -> JudgmentV1 {
    let basis = "existing KLog2 ArtifactStream report: ArtifactStreamCompleted (end) and a guest ArtifactChunkAcked (host ACK accepted, guest cursor advanced) for every published chunk";
    let matching: Vec<&Value> = report_streams
        .iter()
        .filter(|stream| {
            stream["producer_id"].as_u64() == Some(u64::from(producer_id))
                && stream["producer_kind"]
                    .as_u64()
                    .is_none_or(|kind| kind == u64::from(producer_kind))
        })
        .collect();
    if matching.is_empty() {
        return JudgmentV1::from_reasons(
            basis,
            vec![reason(
                "ARTIFACT_STREAM_END_ABSENT",
                true,
                "no ArtifactStream descriptor, ArtifactStreamCompleted (end) or guest ArtifactChunkAcked of this producer in the captured KLog2; the framing has no end record and none is synthesized",
            )],
        );
    }
    let mut reasons = Vec::new();
    for stream in matching {
        let id = stream["stream_id"].as_str().unwrap_or("unknown");
        if stream["completed"] != true {
            reasons.push(reason(
                "ARTIFACT_STREAM_END_MISSING",
                false,
                format!("stream {id}: no ArtifactStreamCompleted; a stopped producer emits no end and the viewer does not synthesize one"),
            ));
        }
        for (field, code) in [
            ("missing_ack_chunks", "ARTIFACT_STREAM_ACK_MISSING"),
            ("incomplete_chunks", "ARTIFACT_STREAM_CHUNK_INCOMPLETE"),
        ] {
            if stream[field]
                .as_array()
                .is_some_and(|chunks| !chunks.is_empty())
            {
                reasons.push(reason(
                    code,
                    false,
                    format!("stream {id}: {field}={}", stream[field]),
                ));
            }
        }
        for (field, code) in [
            ("invalidated_count", "ARTIFACT_STREAM_INVALIDATED"),
            ("ack_rejected_count", "ARTIFACT_ACK_REJECTED"),
            ("sequence_gap_count", "ARTIFACT_SEQUENCE_GAP"),
        ] {
            if stream[field].as_u64().unwrap_or(0) > 0 {
                reasons.push(reason(
                    code,
                    false,
                    format!("stream {id}: {field}={}", stream[field]),
                ));
            }
        }
        if stream["opened"] != true || stream["descriptor_verified"] != true {
            reasons.push(reason(
                "ARTIFACT_DESCRIPTOR_MISSING",
                false,
                format!(
                    "stream {id}: descriptor opened={} verified={}",
                    stream["opened"], stream["descriptor_verified"]
                ),
            ));
        }
    }
    JudgmentV1::from_reasons(basis, reasons)
}

// ---- stdio ring snapshot (V3 or V2) ----------------------------------------

fn stdout_ring_files(run: &Path) -> Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    for entry in fs::read_dir(run).with_context(|| format!("read {}", run.display()))? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let is_ring = name == "stdout-ring.bin"
            || (name.starts_with("stdout-ring-") && name.ends_with(".bin"));
        if is_ring && entry.file_type()?.is_file() {
            files.push(entry.path());
        }
    }
    files.sort();
    Ok(files)
}

/// The unconsumed records of one stdout ring V2 snapshot (header plus
/// buffer bytes as they were in guest memory).
#[derive(Debug)]
pub(crate) struct StdoutRingSnapshotV2 {
    pub(crate) flags: u16,
    pub(crate) capacity: usize,
    pub(crate) prod: usize,
    pub(crate) cons: usize,
    pub(crate) dropped: u32,
    pub(crate) trailing_bytes: usize,
    /// (ring offset of the record header, payload)
    pub(crate) records: Vec<(usize, Vec<u8>)>,
    pub(crate) undecodable: Option<String>,
}

fn le_u32(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap_or_default())
}

/// Decodes `[cons, prod)` with the ABI bounds of the producer and consumer.
/// Bytes before `cons` were already drained or overwritten and are not
/// reconstructed.
pub(crate) fn decode_stdout_ring_v2(bytes: &[u8]) -> Result<StdoutRingSnapshotV2, String> {
    if bytes.len() < STDOUT_RING_HEADER_BYTES_V2 {
        return Err(format!(
            "{} bytes is shorter than the ring header",
            bytes.len()
        ));
    }
    let magic = le_u32(bytes, STDOUT_RING_MAGIC_OFFSET_V2);
    let version = u16::from_le_bytes([
        bytes[STDOUT_RING_VERSION_OFFSET_V2],
        bytes[STDOUT_RING_VERSION_OFFSET_V2 + 1],
    ]);
    if magic != STDOUT_RING_MAGIC_V2 || version != STDOUT_RING_VERSION_V2 {
        return Err(format!(
            "magic {magic:#x} version {version} is not stdout ring V2"
        ));
    }
    let flags = u16::from_le_bytes([
        bytes[STDOUT_RING_FLAGS_OFFSET_V2],
        bytes[STDOUT_RING_FLAGS_OFFSET_V2 + 1],
    ]);
    let capacity = le_u32(bytes, STDOUT_RING_CAPACITY_OFFSET_V2) as usize;
    let prod = le_u32(bytes, STDOUT_RING_PROD_OFFSET_V2) as usize;
    let cons = le_u32(bytes, STDOUT_RING_CONS_OFFSET_V2) as usize;
    let dropped = le_u32(bytes, STDOUT_RING_DROPPED_OFFSET_V2);
    if !stdout_ring_capacity_is_valid_v2(capacity) {
        return Err(format!("capacity {capacity} is invalid"));
    }
    let Some(end) = STDOUT_RING_HEADER_BYTES_V2.checked_add(capacity) else {
        return Err("capacity overflows".to_owned());
    };
    if bytes.len() < end {
        return Err(format!(
            "snapshot holds {} bytes but header plus capacity is {end}",
            bytes.len()
        ));
    }
    let Some(used) = stdout_ring_used_bytes_v2(capacity, prod, cons) else {
        return Err(format!(
            "cursors prod={prod} cons={cons} are invalid for capacity {capacity}"
        ));
    };
    let buffer = &bytes[STDOUT_RING_HEADER_BYTES_V2..end];
    let at = |offset: usize| buffer[offset % capacity];
    let mut records = Vec::new();
    let mut undecodable = None;
    let mut cursor = cons;
    let mut remaining = used;
    while remaining > 0 {
        if remaining < STDOUT_RING_RECORD_HEADER_BYTES_V2 {
            undecodable = Some(format!(
                "{remaining} bytes at ring offset {cursor} are shorter than a record header"
            ));
            break;
        }
        let header: [u8; STDOUT_RING_RECORD_HEADER_BYTES_V2] =
            std::array::from_fn(|index| at(cursor + index));
        let len = u32::from_le_bytes(header) as usize;
        let Some(wire) = stdout_ring_record_wire_len_v2(capacity, len) else {
            undecodable = Some(format!(
                "record length {len} at ring offset {cursor} is outside the ring bound; {remaining} bytes not decoded"
            ));
            break;
        };
        if !stdout_ring_record_is_readable_v2(capacity, prod, cursor, len) {
            undecodable = Some(format!(
                "record at ring offset {cursor} extends past prod={prod}; {remaining} bytes not decoded"
            ));
            break;
        }
        let payload = (0..len)
            .map(|index| at(cursor + STDOUT_RING_RECORD_HEADER_BYTES_V2 + index))
            .collect();
        records.push((cursor, payload));
        cursor = (cursor + wire) % capacity;
        remaining -= wire;
    }
    Ok(StdoutRingSnapshotV2 {
        flags,
        capacity,
        prod,
        cons,
        dropped,
        trailing_bytes: bytes.len() - end,
        records,
        undecodable,
    })
}

const LINUX_UNKNOWN_PRODUCER: &str = "Linux{pid=unknown,fd=unknown}";

fn stdout_ring_stream(
    ctx: &BuildContext<'_>,
    path: &Path,
) -> Result<(StreamBuild, Value, Option<StdioGapsV1>)> {
    let bytes = fs::read(path).with_context(|| format!("read {}", path.display()))?;
    let name = ctx.relative(path);
    let observed = host_observed(ctx, path);
    let magic = snapshot_magic(&bytes);
    if magic == Some(STDIO_RING_MAGIC_V3) {
        return Ok(stdio_ring_v3_stream(ctx, &name, &bytes, &observed));
    }
    let stream = format!("stdio:{name}");
    let snapshot = match decode_stdout_ring_v2(&bytes) {
        Ok(snapshot) => snapshot,
        Err(error) => {
            let error = if magic == Some(STDOUT_RING_MAGIC_V2) {
                error
            } else {
                format!("{error}; it is not stdio ring V3 (KSO3) either")
            };
            let completeness = ProducerCompletenessV1 {
                stream: stream.clone(),
                producer: LINUX_UNKNOWN_PRODUCER.to_owned(),
                kind: ObsKind::Stdio,
                records: 0,
                stop_coverage: JudgmentV1::not_applicable(STOP_NOT_APPLICABLE),
                capture_coverage: JudgmentV1::from_reasons(
                    "stdout ring V2 snapshot",
                    vec![reason("STDOUT_RING_HEADER_INVALID", false, error.clone())],
                ),
                transport_closure: JudgmentV1::from_reasons(
                    "stdout ring V2 snapshot",
                    vec![reason("STDOUT_RING_HEADER_INVALID", false, error.clone())],
                ),
            };
            let source = json!({"source": "stdout_ring", "status": "invalid", "path": name, "detail": error});
            return Ok((
                StreamBuild {
                    records: Vec::new(),
                    completeness,
                },
                source,
                None,
            ));
        }
    };
    let mut records = Vec::new();
    let mut gaps = vec![
        json!({"kind": "fd_unknown", "detail": "stdout ring V2 records hold only length + payload; stdout and stderr are not distinguished, so every byte goes to the .unknown.log file and no fd is assigned"}),
        json!({"kind": "pid_unknown", "detail": "the writer pid is not recorded in the ring"}),
        json!({"kind": "history_before_snapshot", "ring_cons": snapshot.cons, "detail": "bytes drained or overwritten before the pause are not in the snapshot; the export starts at cons"}),
    ];
    if snapshot.dropped > 0 {
        gaps.push(json!({"kind": "producer_dropped", "count": snapshot.dropped, "detail": "records the Kernel rejected (ring full or oversize); their bytes went to the UART fallback or were lost"}));
    }
    let mut exported = 0usize;
    for (index, (ring_offset, payload)) in snapshot.records.iter().enumerate() {
        gaps.push(json!({
            "kind": "record_boundary",
            "seq": index + 1,
            "export_offset": exported,
            "len": payload.len(),
            "ring_offset": ring_offset,
        }));
        exported += payload.len();
        records.push(ctx.record(
            &stream,
            LINUX_UNKNOWN_PRODUCER,
            None,
            ObsKind::Stdio,
            index as u64 + 1,
            SeqBasis::HostOrdinal,
            TOrigin::Unknown,
            &observed,
            PayloadV1::bytes(payload.clone()),
            Some(u64::from(snapshot.dropped)),
            SourceRefV1 {
                path: name.clone(),
                offset: Some((STDOUT_RING_HEADER_BYTES_V2 + ring_offset) as u64),
            },
        ));
    }
    let mut capture = vec![
        reason(
            "STDOUT_RING_V2_NO_SOURCE_FD",
            true,
            "ring V2 records carry only length + payload; stdout and stderr of one sink are indistinguishable, so fd stays unknown",
        ),
        reason(
            "STDOUT_RING_V2_NO_SOURCE_PID",
            true,
            "the ring does not record the writer pid; pid stays unknown",
        ),
        reason(
            "STDOUT_RING_V2_NO_SEQ_OR_ORIGIN_TIME",
            true,
            "records have no producer seq and no origin time; t_origin is unknown and the ring order is kept",
        ),
        reason(
            "STDOUT_RING_SNAPSHOT_UNCONSUMED_ONLY",
            true,
            format!(
                "only [cons={}, prod={}) of capacity {} is decodable; bytes drained or overwritten before the pause are not in the snapshot",
                snapshot.cons, snapshot.prod, snapshot.capacity
            ),
        ),
    ];
    if snapshot.dropped > 0 {
        capture.push(reason(
            "STDOUT_RING_PRODUCER_REPORTED_DROPS",
            false,
            format!(
                "ring header dropped={} (records the Kernel rejected)",
                snapshot.dropped
            ),
        ));
    }
    if let Some(detail) = &snapshot.undecodable {
        capture.push(reason(
            "STDOUT_RING_RECORD_UNDECODABLE",
            false,
            detail.clone(),
        ));
        gaps.push(json!({"kind": "undecodable_tail", "detail": detail}));
    }
    let completeness = ProducerCompletenessV1 {
        stream: stream.clone(),
        producer: LINUX_UNKNOWN_PRODUCER.to_owned(),
        kind: ObsKind::Stdio,
        records: records.len(),
        stop_coverage: JudgmentV1::not_applicable(STOP_NOT_APPLICABLE),
        capture_coverage: JudgmentV1::from_reasons("stdout ring V2 snapshot at pause", capture),
        transport_closure: JudgmentV1::from_reasons(
            "producer end record of the ring",
            vec![reason(
                "STDOUT_RING_V2_NO_END_RECORD",
                true,
                "the stdout ring V2 framing has no end record; none is synthesized",
            )],
        ),
    };
    let source = json!({
        "source": "stdout_ring",
        "format": "stdout_ring_v2",
        "status": "found",
        "path": name,
        "bytes": bytes.len(),
        "capacity": snapshot.capacity,
        "flags": snapshot.flags,
        "prod": snapshot.prod,
        "cons": snapshot.cons,
        "dropped": snapshot.dropped,
        "trailing_bytes": snapshot.trailing_bytes,
        "records": records.len(),
    });
    Ok((
        StreamBuild {
            records,
            completeness,
        },
        source,
        Some(StdioGapsV1 {
            source: name,
            gaps,
            keyed: BTreeMap::new(),
        }),
    ))
}

fn snapshot_magic(bytes: &[u8]) -> Option<u32> {
    let magic: [u8; 4] = bytes.get(..4)?.try_into().ok()?;
    Some(u32::from_le_bytes(magic))
}

/// One decoded record of a stdio ring V3 snapshot.
#[derive(Debug)]
pub(crate) struct StdioRingRecordV3 {
    /// Ring offset of the record header.
    pub(crate) ring_offset: usize,
    pub(crate) header: StdioRecordHeaderV3,
    pub(crate) payload: Vec<u8>,
}

/// The unconsumed records of one stdio ring V3 snapshot (header plus
/// buffer bytes as they were in guest memory).
#[derive(Debug)]
pub(crate) struct StdioRingSnapshotV3 {
    pub(crate) header: StdioRingHeaderFieldsV3,
    pub(crate) trailing_bytes: usize,
    pub(crate) records: Vec<StdioRingRecordV3>,
    /// Why decoding stopped before `prod` (a `source_invalid` record).
    pub(crate) undecodable: Option<String>,
}

/// Decodes `[cons, prod)` with the ABI codecs and bounds of stdio ring V3.
/// A record that fails a check stops decoding there: its bytes and every
/// later byte are reported, never guessed. Bytes before `cons` were already
/// consumed and are not reconstructed.
pub(crate) fn decode_stdio_ring_v3(bytes: &[u8]) -> Result<StdioRingSnapshotV3, String> {
    let header = decode_stdio_ring_header_v3(bytes)
        .map_err(|error| format!("stdio ring V3 header is invalid: {error:?}"))?;
    let capacity = header.capacity as usize;
    let end = STDIO_RING_HEADER_BYTES_V3 + capacity;
    if bytes.len() < end {
        return Err(format!(
            "snapshot holds {} bytes but header plus capacity is {end}",
            bytes.len()
        ));
    }
    let prod = header.prod as usize;
    let cons = header.cons as usize;
    let Some(used) = stdio_ring_used_bytes_v3(capacity, prod, cons) else {
        return Err(format!(
            "cursors prod={prod} cons={cons} are invalid for capacity {capacity}"
        ));
    };
    let buffer = &bytes[STDIO_RING_HEADER_BYTES_V3..end];
    let mut records: Vec<StdioRingRecordV3> = Vec::new();
    let mut undecodable = None;
    let mut cursor = cons;
    let mut remaining = used;
    while remaining > 0 {
        let not_decoded = format!("{remaining} bytes from ring offset {cursor} not decoded");
        if remaining < STDIO_RECORD_HEADER_BYTES_V3 {
            undecodable = Some(format!(
                "{remaining} bytes at ring offset {cursor} are shorter than a record header"
            ));
            break;
        }
        let mut raw = [0u8; STDIO_RECORD_HEADER_BYTES_V3];
        if !stdio_ring_copy_wrapped_v3(buffer, cursor, &mut raw) {
            undecodable = Some(format!(
                "record header at ring offset {cursor} is outside the buffer; {not_decoded}"
            ));
            break;
        }
        let record = match decode_stdio_record_header_v3(&raw) {
            Ok(record) => record,
            Err(error) => {
                undecodable = Some(format!(
                    "record header at ring offset {cursor} is invalid ({error:?}); {not_decoded}"
                ));
                break;
            }
        };
        let len = record.payload_len as usize;
        if !stdio_ring_record_is_readable_v3(capacity, prod, cursor, len) {
            undecodable = Some(format!(
                "record of {len} payload bytes at ring offset {cursor} exceeds the bound of capacity {capacity} or extends past prod={prod}; {not_decoded}"
            ));
            break;
        }
        if record.time_present() && !header.time_present() {
            undecodable = Some(format!(
                "record sink_seq {} at ring offset {cursor} sets TIME_PRESENT but the ring header names no counter; {not_decoded}",
                record.sink_seq
            ));
            break;
        }
        if let Some(previous) = records.last()
            && record.sink_seq <= previous.header.sink_seq
        {
            undecodable = Some(format!(
                "record sink_seq {} at ring offset {cursor} does not follow sink_seq {}; {not_decoded}",
                record.sink_seq, previous.header.sink_seq
            ));
            break;
        }
        let mut payload = vec![0u8; len];
        if !stdio_ring_copy_wrapped_v3(
            buffer,
            (cursor + STDIO_RECORD_HEADER_BYTES_V3) % capacity,
            &mut payload,
        ) {
            undecodable = Some(format!(
                "payload at ring offset {cursor} is outside the buffer; {not_decoded}"
            ));
            break;
        }
        let wire = STDIO_RECORD_HEADER_BYTES_V3 + len;
        records.push(StdioRingRecordV3 {
            ring_offset: cursor,
            header: record,
            payload,
        });
        cursor = (cursor + wire) % capacity;
        remaining -= wire;
    }
    Ok(StdioRingSnapshotV3 {
        header,
        trailing_bytes: bytes.len() - end,
        records,
        undecodable,
    })
}

/// A ring snapshot file names no sink owner, sink id or sink generation, and
/// no sidecar does; the identity stays this explicit unknown.
const STDIO_SINK_IDENTITY_UNKNOWN: &str = "unknown/unknown/unknown";

fn stdio_stream_name(stream: u8) -> &'static str {
    match stream {
        STDIO_STREAM_STDOUT => "stdout",
        STDIO_STREAM_STDERR => "stderr",
        _ => "unknown",
    }
}

fn stdio_export_suffix(fd: Option<u8>) -> &'static str {
    match fd {
        Some(STDIO_STREAM_STDOUT) => "out",
        Some(STDIO_STREAM_STDERR) => "err",
        _ => "unknown",
    }
}

fn unknown_sink_identity() -> Value {
    json!({"owner_pid": "unknown", "sink_id": "unknown", "generation": "unknown"})
}

fn stdio_ring_v3_stream(
    ctx: &BuildContext<'_>,
    name: &str,
    bytes: &[u8],
    observed: &HostObservedV1,
) -> (StreamBuild, Value, Option<StdioGapsV1>) {
    let stream = format!("stdio:{STDIO_SINK_IDENTITY_UNKNOWN}@{name}");
    let basis = "stdio ring V3 snapshot at pause";
    let snapshot = match decode_stdio_ring_v3(bytes) {
        Ok(snapshot) => snapshot,
        Err(error) => {
            // Not a legacy shortfall, but stage 0 has no V3 producer to fail.
            let invalid = || {
                JudgmentV1::from_reasons(
                    basis,
                    vec![reason("STDIO_RING_V3_SOURCE_INVALID", false, error.clone())],
                )
            };
            let completeness = ProducerCompletenessV1 {
                stream: stream.clone(),
                producer: LINUX_UNKNOWN_PRODUCER.to_owned(),
                kind: ObsKind::Stdio,
                records: 0,
                stop_coverage: JudgmentV1::not_applicable(STOP_NOT_APPLICABLE),
                capture_coverage: invalid(),
                transport_closure: invalid(),
            };
            let source = json!({"source": "stdout_ring", "format": "stdio_ring_v3", "status": "invalid", "path": name, "detail": error});
            let gaps = StdioGapsV1 {
                source: name.to_owned(),
                gaps: vec![json!({"kind": "source_invalid", "scope": "sink", "detail": error})],
                keyed: BTreeMap::new(),
            };
            return (
                StreamBuild {
                    records: Vec::new(),
                    completeness,
                },
                source,
                Some(gaps),
            );
        }
    };
    let header = snapshot.header;
    let counter = (header.counter_kind != 0)
        .then(|| w::CounterKind::from_code(u64::from(header.counter_kind)))
        .flatten();
    let first_seq = snapshot
        .records
        .first()
        .map(|record| record.header.sink_seq);
    let last_seq = snapshot.records.last().map(|record| record.header.sink_seq);
    let mut gaps = vec![
        json!({"kind": "sink_identity_unknown", "scope": "sink", "sink": unknown_sink_identity(), "detail": "the snapshot file names no sink owner pid, sink id or sink generation; nothing is inferred"}),
        json!({"kind": "history_before_snapshot", "scope": "sink", "ring_cons": header.cons, "sink_seq_first_in_snapshot": first_seq, "loss": false, "detail": "records consumed before the pause are not in the snapshot; the export starts at cons"}),
    ];
    let mut capture = vec![
        reason(
            "STDIO_RING_V3_SINK_IDENTITY_UNKNOWN",
            true,
            format!(
                "the snapshot {name} names no sink owner pid, sink id or sink generation and no sidecar names them; the stream stays stdio:{STDIO_SINK_IDENTITY_UNKNOWN}"
            ),
        ),
        reason(
            "STDIO_RING_V3_SNAPSHOT_UNCONSUMED_ONLY",
            true,
            format!(
                "only [cons={}, prod={}) of capacity {} is decodable ({}); records consumed before the pause are not in the snapshot and are not loss",
                header.cons,
                header.prod,
                header.capacity,
                match (first_seq, last_seq) {
                    (Some(first), Some(last)) => format!("sink_seq {first}..={last}"),
                    _ => "no record".to_owned(),
                }
            ),
        ),
    ];
    let mut records = Vec::new();
    let mut keyed: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    let mut export_offsets: BTreeMap<(u32, u8), usize> = BTreeMap::new();
    let mut producers: Vec<String> = Vec::new();
    let mut timeless = 0usize;
    let mut previous_seq: Option<u64> = None;
    for record in &snapshot.records {
        let h = &record.header;
        if let Some(previous) = previous_seq
            && h.sink_seq > previous + 1
        {
            let (first, last) = (previous + 1, h.sink_seq - 1);
            gaps.push(json!({
                "kind": "seq_gap",
                "scope": "sink",
                "sink_seq_first": first,
                "sink_seq_last": last,
                "records": last - first + 1,
                "loss": true,
                "before_ring_offset": record.ring_offset,
                "detail": "sink_seq values missing between two records of the snapshot; the writer of the missing records is not known",
            }));
            capture.push(reason(
                "STDIO_RING_V3_SEQ_GAP",
                false,
                format!(
                    "sink_seq {first}..={last} ({} records) missing before ring offset {}; a gap is loss",
                    last - first + 1,
                    record.ring_offset
                ),
            ));
        }
        previous_seq = Some(h.sink_seq);
        let producer = format!("Linux{{pid={},fd={}}}", h.tgid, h.stream);
        if !producers.contains(&producer) {
            producers.push(producer.clone());
        }
        let t_origin = match counter {
            Some(kind) if h.time_present() => TOrigin::Known(KnownTimeV1 {
                domain: format!("guest.{}", kind.name()),
                ticks: h.t_accept,
                frequency_hz: Some(header.counter_frequency_hz),
                basis: "stdio_ring_v3.record.t_accept+header.counter_kind+header.counter_frequency_hz",
            }),
            _ => {
                timeless += 1;
                TOrigin::Unknown
            }
        };
        let key = h.tgid.to_string();
        let file = format!("{key}.{}.log", stdio_export_suffix(Some(h.stream)));
        let offset = export_offsets.entry((h.tgid, h.stream)).or_default();
        keyed.entry(key).or_default().push(json!({
            "kind": "record_boundary",
            "file": file,
            "export_offset": *offset,
            "len": record.payload.len(),
            "sink_seq": h.sink_seq,
            "thread_pid": h.pid,
            "syscall_fd": h.fd,
            "stream": stdio_stream_name(h.stream),
            "write_start": h.write_start(),
            "ring_offset": record.ring_offset,
        }));
        *offset += record.payload.len();
        let mut obs = ctx.record(
            &stream,
            &producer,
            None,
            ObsKind::Stdio,
            h.sink_seq,
            SeqBasis::Producer,
            t_origin,
            observed,
            PayloadV1::bytes(record.payload.clone()),
            None,
            SourceRefV1 {
                path: name.to_owned(),
                offset: Some((STDIO_RING_HEADER_BYTES_V3 + record.ring_offset) as u64),
            },
        );
        obs.pid = Some(u64::from(h.tgid));
        obs.fd = Some(h.stream);
        obs.attributes = Some(json!({
            "format": "stdio_ring_v3",
            "thread_pid": h.pid,
            "tgid": h.tgid,
            "syscall_fd": h.fd,
            "stream": h.stream,
            "stream_name": stdio_stream_name(h.stream),
            "flags": h.flags,
            "time_present": h.time_present(),
            "write_start": h.write_start(),
            "sink": unknown_sink_identity(),
        }));
        records.push(obs);
    }
    if timeless > 0 {
        capture.push(reason(
            "STDIO_RING_V3_TIME_ABSENT",
            true,
            format!(
                "{timeless} of {} records carry no TIME_PRESENT; their t_origin is unknown and the sink order is kept",
                records.len()
            ),
        ));
    }
    if let Some(detail) = &snapshot.undecodable {
        capture.push(reason(
            "STDIO_RING_V3_SOURCE_INVALID",
            false,
            detail.clone(),
        ));
        gaps.push(json!({"kind": "source_invalid", "scope": "sink", "detail": detail}));
    }
    let producer = if producers.is_empty() {
        LINUX_UNKNOWN_PRODUCER.to_owned()
    } else {
        producers.join("+")
    };
    let completeness = ProducerCompletenessV1 {
        stream: stream.clone(),
        producer,
        kind: ObsKind::Stdio,
        records: records.len(),
        stop_coverage: JudgmentV1::not_applicable(STOP_NOT_APPLICABLE),
        capture_coverage: JudgmentV1::from_reasons(basis, capture),
        transport_closure: JudgmentV1::from_reasons(
            "producer end record of the stdio stream",
            vec![reason(
                "STDIO_RING_V3_NO_END_RECORD",
                true,
                "a ring snapshot holds no end record of the stdio stream; none is synthesized",
            )],
        ),
    };
    let source = json!({
        "source": "stdout_ring",
        "format": "stdio_ring_v3",
        "status": "found",
        "path": name,
        "bytes": bytes.len(),
        "capacity": header.capacity,
        "prod": header.prod,
        "cons": header.cons,
        "full_refusals": header.full_refusals,
        "writer_waiting": header.writer_waiting,
        "counter_kind": counter.map(w::CounterKind::name),
        "counter_frequency_hz": header.counter_frequency_hz,
        "trailing_bytes": snapshot.trailing_bytes,
        "records": records.len(),
        "sink": unknown_sink_identity(),
    });
    (
        StreamBuild {
            records,
            completeness,
        },
        source,
        Some(StdioGapsV1 {
            source: name.to_owned(),
            gaps,
            keyed,
        }),
    )
}

// ---- host JSON -------------------------------------------------------------

fn host_stream(ctx: &BuildContext<'_>, path: &Path, value: Value) -> StreamBuild {
    let name = ctx.relative(path);
    let stream = format!("host:{name}");
    let producer = format!(
        "Host{{{}}}",
        value["action_id"].as_str().unwrap_or("unknown")
    );
    let observed = host_observed(ctx, path);
    let record = ctx.record(
        &stream,
        &producer,
        None,
        ObsKind::Host,
        1,
        SeqBasis::HostOrdinal,
        TOrigin::Unknown,
        &observed,
        PayloadV1::Typed {
            schema: value["schema"].as_str().unwrap_or("unknown").to_owned(),
            value,
        },
        None,
        SourceRefV1 {
            path: name,
            offset: None,
        },
    );
    StreamBuild {
        completeness: ProducerCompletenessV1 {
            stream,
            producer,
            kind: ObsKind::Host,
            records: 1,
            stop_coverage: JudgmentV1::not_applicable(STOP_NOT_APPLICABLE),
            capture_coverage: JudgmentV1::from_reasons(
                "host JSON artifact read whole; it names no origin time, so t_origin is unknown",
                Vec::new(),
            ),
            transport_closure: JudgmentV1::not_applicable("host-local file; no stream transport"),
        },
        records: vec![record],
    }
}

// ---- unified stop record ---------------------------------------------------

fn stop_stream(
    ctx: &BuildContext<'_>,
    kernel_elf: Option<&Path>,
) -> Result<Option<(StreamBuild, Value)>> {
    let path = ctx.run.join(STOP_RECORD_FILE);
    if !path.is_file() {
        return Ok(None);
    }
    let raw = fs::read(&path).with_context(|| format!("read {}", path.display()))?;
    let stream = format!("stop:{}", w::SYMBOL);
    let observed = host_observed(ctx, &path);
    let registers = ctx.run.join(STOP_REGISTERS_FILE);
    let registers = registers.is_file().then_some(registers);
    let source_ref = |offset: Option<u64>| SourceRefV1 {
        path: STOP_RECORD_FILE.to_owned(),
        offset,
    };
    let mut capture = Vec::new();
    let verdict = if raw.len() == w::BYTES {
        Some(crate::cmd::stop_record::verdict_value(
            &raw,
            registers.as_deref(),
            kernel_elf,
            None,
        )?)
    } else {
        capture.push(reason(
            "STOP_RECORD_LENGTH_INVALID",
            false,
            format!("{} bytes, KAGIROI_STOP_V1 is {}", raw.len(), w::BYTES),
        ));
        None
    };
    let snapshot = w::decode(&raw);
    let mut records = Vec::new();
    let mut ordinal = 0u64;
    let mut push = |records: &mut Vec<ObsRecordV1>,
                    kind: ObsKind,
                    t_origin: TOrigin,
                    payload: PayloadV1,
                    offset: Option<u64>,
                    pid: Option<u64>| {
        ordinal += 1;
        let mut record = ctx.record(
            &stream,
            "Kernel",
            None,
            kind,
            ordinal,
            SeqBasis::HostOrdinal,
            t_origin,
            &observed,
            payload,
            None,
            source_ref(offset),
        );
        record.pid = pid;
        records.push(record);
    };
    match &snapshot {
        Ok(snapshot) => {
            if snapshot.build_flags & w::build_flag::PROGRESS_SLOTS == 0 {
                capture.push(reason(
                    "STOP_RECORD_PROGRESS_SLOTS_DISABLED",
                    false,
                    "the build did not stamp progress slots; running cores are not described",
                ));
            }
            for (core, entry) in snapshot.cores.iter().enumerate() {
                let Some(progress) = entry.progress else {
                    continue;
                };
                push(
                    &mut records,
                    ObsKind::Progress,
                    TOrigin::Unknown,
                    PayloadV1::Typed {
                        schema: "kagiroi.stop_record.progress.v1".to_owned(),
                        value: json!({
                            "core": core,
                            "seq": progress.seq,
                            "phase": progress.phase.name(),
                            "pid": progress.pid,
                            "syscall": progress.syscall,
                            "tick": progress.tick,
                            "tick_clock": "not recorded on the wire (no counter kind in the progress slot)",
                            "wait": progress.wait.map(|wait| json!({
                                "lock": format!("{:#x}", wait.lock),
                                "start": wait.start,
                                "file_id": format!("{:#018x}", wait.file),
                                "line": wait.line,
                            })),
                        }),
                    },
                    Some((w::progress_slot_word(core) * 8) as u64),
                    progress.pid,
                );
            }
            let mut slots: Vec<(usize, Option<&w::StopRecordV1>)> = snapshot
                .cores
                .iter()
                .enumerate()
                .filter_map(|(core, entry)| match &entry.stop {
                    w::SlotV1::Complete(record) => Some((core, Some(record))),
                    w::SlotV1::Writing(_) => Some((core, None)),
                    w::SlotV1::Empty => None,
                })
                .collect();
            slots.sort_by_key(|(core, record)| (record.map_or(u64::MAX, |r| r.seq), *core));
            for (core, record) in slots {
                let described = verdict
                    .as_ref()
                    .map(|verdict| verdict["cores"][core]["record"].clone())
                    .unwrap_or(Value::Null);
                let t_origin = match record {
                    Some(record) => match (record.counter, record.counter_kind) {
                        (Some(ticks), Some(kind)) => TOrigin::Known(KnownTimeV1 {
                            domain: format!("guest.{}", kind.name()),
                            ticks,
                            frequency_hz: snapshot.counter_frequency,
                            basis: "stop_record_v1.slot.counter+counter_kind (+header.counter_frequency)",
                        }),
                        _ => TOrigin::Unknown,
                    },
                    None => TOrigin::Unknown,
                };
                push(
                    &mut records,
                    ObsKind::Stop,
                    t_origin,
                    PayloadV1::Typed {
                        schema: "kagiroi.stop_record.slot.v1".to_owned(),
                        value: json!({
                            "core": core,
                            "publication": if record.is_some() { "complete" } else { "writing" },
                            "record": described,
                        }),
                    },
                    Some((w::stop_slot_word(core) * 8) as u64),
                    record.and_then(|record| record.pid),
                );
            }
        }
        Err(error) => capture.push(reason(
            "STOP_RECORD_DECODE_INVALID",
            false,
            format!("KAGIROI_STOP_V1 decode failed: {error:?}"),
        )),
    }
    let stop_coverage = match &verdict {
        Some(verdict) => {
            let basis = format!(
                "StopVerdictV1 over stop-record.bin (registers={}, elf_symbols={}, dictionary_bound={}, paused_ram=absent: lock owner words are not read offline)",
                if verdict["registers_present"] == true {
                    "present"
                } else {
                    "absent"
                },
                if verdict["elf_symbols_present"] == true {
                    "present"
                } else {
                    "absent"
                },
                verdict["dictionary_bound"],
            );
            if verdict["coverage"] == "complete" {
                JudgmentV1 {
                    status: JudgmentStatus::Complete,
                    basis,
                    reasons: Vec::new(),
                }
            } else {
                let mut reasons: Vec<ReasonV1> = verdict["cores"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|core| {
                        !matches!(
                            core["state"].as_str(),
                            Some("Idle" | "Stopped" | "Progressing")
                        )
                    })
                    .map(|core| {
                        reason(
                            "STOP_CORE_UNEXPLAINED",
                            false,
                            format!(
                                "core {} state={} basis={}",
                                core["core"],
                                core["state"].as_str().unwrap_or("unknown"),
                                core["basis"].as_str().unwrap_or("unknown")
                            ),
                        )
                    })
                    .collect();
                if verdict["status"] == "invalid" {
                    reasons.push(reason(
                        "STOP_RECORD_DECODE_INVALID",
                        false,
                        verdict["decode_error"]
                            .as_str()
                            .unwrap_or("invalid")
                            .to_owned(),
                    ));
                }
                // A missing ELF matters only for a decoded record.
                if verdict["status"] == "decoded" && verdict["elf_symbols_present"] != true {
                    reasons.push(reason(
                        "STOP_VERDICT_WITHOUT_KERNEL_ELF",
                        false,
                        "no --kernel-elf: paused PCs cannot be placed in the stop primitive or idle symbols",
                    ));
                }
                let waits_without_owner = verdict["cores"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|core| core["wait"].is_object() && core["wait"]["owner"].is_null())
                    .count();
                if waits_without_owner > 0 {
                    reasons.push(reason(
                        "STOP_VERDICT_WITHOUT_PAUSED_RAM",
                        false,
                        format!("{waits_without_owner} lock waits have no owner: the owner word lives in the paused RAM, which the run directory does not keep, so wait-for edges are absent offline"),
                    ));
                }
                JudgmentV1 {
                    status: JudgmentStatus::Unexplained,
                    basis,
                    reasons,
                }
            }
        }
        None => JudgmentV1::from_reasons("StopVerdictV1 coverage", capture.clone()),
    };
    if let Some(verdict) = &verdict {
        push(
            &mut records,
            ObsKind::Stop,
            TOrigin::Unknown,
            PayloadV1::Typed {
                schema: verdict["schema"]
                    .as_str()
                    .unwrap_or("kagiroi.stop_verdict.v1")
                    .to_owned(),
                value: verdict.clone(),
            },
            None,
            None,
        );
    }
    let completeness = ProducerCompletenessV1 {
        stream: stream.clone(),
        producer: "Kernel".to_owned(),
        kind: ObsKind::Stop,
        records: records.len(),
        stop_coverage,
        capture_coverage: JudgmentV1::from_reasons(
            "KAGIROI_STOP_V1 read at pause: first stop per core and the progress slots",
            capture,
        ),
        transport_closure: JudgmentV1::not_applicable(
            "pause-time read of a fixed Kernel symbol; no stream transport, ACK or end record applies",
        ),
    };
    let source = json!({
        "source": "stop_record",
        "status": "found",
        "path": STOP_RECORD_FILE,
        "bytes": raw.len(),
        "sha256": hex::encode(Sha256::digest(&raw)),
        "registers": registers.as_ref().map(|path| ctx.relative(path)),
        "kernel_elf": kernel_elf.map(|path| path.display().to_string()),
    });
    Ok(Some((
        StreamBuild {
            records,
            completeness,
        },
        source,
    )))
}

// ---- filters ---------------------------------------------------------------

pub struct FiltersV1 {
    pub producer: Option<String>,
    pub kind: Option<ObsKind>,
    pub class: Option<ObsClass>,
    pub pid: Option<u64>,
    pub fd: Option<u8>,
    pub since: Option<(String, u64)>,
    pub until: Option<(String, u64)>,
}

fn parse_bound(value: &str) -> Result<(String, u64)> {
    let Some((domain, ticks)) = value.rsplit_once(':') else {
        bail!(
            "OBSERVE_TIME_BOUND_INVALID: {value} is not <clock-domain>:<ticks> (t_origin is compared only inside its clock domain)"
        );
    };
    let ticks = ticks
        .parse::<u64>()
        .with_context(|| format!("OBSERVE_TIME_BOUND_INVALID: ticks of {value}"))?;
    if domain.is_empty() {
        bail!("OBSERVE_TIME_BOUND_INVALID: {value} names no clock domain");
    }
    Ok((domain.to_owned(), ticks))
}

impl FiltersV1 {
    pub fn from_args(args: &ObserveArgs) -> Result<Self> {
        let since = args.since.as_deref().map(parse_bound).transpose()?;
        let until = args.until.as_deref().map(parse_bound).transpose()?;
        if let (Some(since), Some(until)) = (&since, &until)
            && since.0 != until.0
        {
            bail!("OBSERVE_TIME_BOUND_INVALID: --since and --until name different clock domains");
        }
        Ok(Self {
            producer: args.producer.clone(),
            kind: args.kind,
            class: args.class,
            pid: args.pid,
            fd: args.fd,
            since,
            until,
        })
    }

    fn is_empty(&self) -> bool {
        self.producer.is_none()
            && self.kind.is_none()
            && self.class.is_none()
            && self.pid.is_none()
            && self.fd.is_none()
            && self.since.is_none()
            && self.until.is_none()
    }

    fn producer_matches(&self, producer: &str) -> bool {
        let Some(wanted) = &self.producer else {
            return true;
        };
        let base = producer.split('{').next().unwrap_or(producer);
        producer.eq_ignore_ascii_case(wanted) || base.eq_ignore_ascii_case(wanted)
    }

    fn time_matches(&self, record: &ObsRecordV1) -> Option<bool> {
        if self.since.is_none() && self.until.is_none() {
            return Some(true);
        }
        let TOrigin::Known(time) = &record.t_origin else {
            return None;
        };
        let domain = self
            .since
            .as_ref()
            .or(self.until.as_ref())
            .map(|bound| bound.0.as_str());
        if domain != Some(time.domain.as_str()) {
            return None;
        }
        Some(
            self.since
                .as_ref()
                .is_none_or(|bound| time.ticks >= bound.1)
                && self
                    .until
                    .as_ref()
                    .is_none_or(|bound| time.ticks <= bound.1),
        )
    }

    fn matches(&self, record: &ObsRecordV1) -> Option<bool> {
        let base = self.producer_matches(&record.producer)
            && self.kind.is_none_or(|kind| kind == record.kind)
            && self
                .class
                .is_none_or(|class| record.class.as_deref() == Some(class.name()))
            && self.pid.is_none_or(|pid| record.pid == Some(pid))
            && self.fd.is_none_or(|fd| record.fd == Some(fd));
        if !base {
            return Some(false);
        }
        self.time_matches(record)
    }

    fn describe(&self) -> Value {
        json!({
            "producer": self.producer,
            "kind": self.kind,
            "class": self.class.map(ObsClass::name),
            "pid": self.pid,
            "fd": self.fd,
            "since": self.since.as_ref().map(|(domain, ticks)| format!("{domain}:{ticks}")),
            "until": self.until.as_ref().map(|(domain, ticks)| format!("{domain}:{ticks}")),
            "unknown_pid_or_fd_never_matches": true,
        })
    }
}

pub struct ViewV1<'a> {
    pub records: Vec<&'a ObsRecordV1>,
    pub excluded_without_comparable_time: usize,
}

pub fn apply_filters<'a>(timeline: &'a TimelineV1, filters: &FiltersV1) -> ViewV1<'a> {
    let mut records = Vec::new();
    let mut excluded_without_comparable_time = 0;
    for record in &timeline.records {
        match filters.matches(record) {
            Some(true) => records.push(record),
            Some(false) => {}
            None => excluded_without_comparable_time += 1,
        }
    }
    ViewV1 {
        records,
        excluded_without_comparable_time,
    }
}

// ---- output ----------------------------------------------------------------

fn header_value(timeline: &TimelineV1, filters: &FiltersV1, view: &ViewV1<'_>) -> Value {
    json!({
        "schema": TIMELINE_SCHEMA,
        "envelope_schema": ENVELOPE_SCHEMA,
        "role": ROLE,
        "acceptance_eligible": false,
        "release_proof": false,
        "direct_merge": false,
        "run_id": timeline.run_id,
        "run_id_provenance": timeline.run_id_provenance,
        "ordering": ORDERING,
        "sources": timeline.sources,
        "completeness": {
            "run": timeline.run,
            "producers": timeline.producers,
        },
        "filters": filters.describe(),
        "record_count": timeline.records.len(),
        "shown_count": view.records.len(),
        "excluded_without_comparable_time": view.excluded_without_comparable_time,
    })
}

pub fn render_json(
    timeline: &TimelineV1,
    filters: &FiltersV1,
    view: &ViewV1<'_>,
) -> Result<String> {
    let mut value = header_value(timeline, filters, view);
    value["records"] = serde_json::to_value(&view.records)?;
    Ok(serde_json::to_string_pretty(&value)? + "\n")
}

pub fn render_jsonl(
    timeline: &TimelineV1,
    filters: &FiltersV1,
    view: &ViewV1<'_>,
) -> Result<String> {
    let mut out = serde_json::to_string(&header_value(timeline, filters, view))?;
    out.push('\n');
    for record in &view.records {
        out.push_str(&serde_json::to_string(record)?);
        out.push('\n');
    }
    Ok(out)
}

/// Byte-exact escape for display: printable ASCII stays, everything else
/// (newline, control bytes, non-ASCII bytes) becomes an escape.
pub fn escape_bytes(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len());
    for byte in bytes {
        match byte {
            b'\n' => out.push_str("\\n"),
            b'\r' => out.push_str("\\r"),
            b'\t' => out.push_str("\\t"),
            b'\\' => out.push_str("\\\\"),
            0x20..=0x7e => out.push(*byte as char),
            other => {
                let _ = write!(out, "\\x{other:02x}");
            }
        }
    }
    out
}

fn judgment_label(judgment: &JudgmentV1) -> &'static str {
    judgment.status.name()
}

fn text_summary(record: &ObsRecordV1) -> Vec<String> {
    let typed = match &record.payload {
        PayloadV1::Typed { value, .. } => value,
        PayloadV1::Bytes { bytes, .. } => {
            return vec![match record.kind {
                ObsKind::Boot => match bytes.strip_suffix(b"\n") {
                    Some(line) => escape_bytes(line),
                    None => format!("{} [unterminated]", escape_bytes(bytes)),
                },
                _ => {
                    let mut tag = format!(
                        "stdio pid={} fd={} len={}",
                        record
                            .pid
                            .map_or("unknown".to_owned(), |pid| pid.to_string()),
                        record.fd.map_or("unknown".to_owned(), |fd| fd.to_string()),
                        bytes.len()
                    );
                    if let Some(attributes) = &record.attributes {
                        let _ = write!(
                            tag,
                            " thread_pid={} syscall_fd={}",
                            attributes["thread_pid"], attributes["syscall_fd"]
                        );
                        if attributes["write_start"] == true {
                            tag.push_str(" write_start");
                        }
                    }
                    format!("[{tag} escaped] {}", escape_bytes(bytes))
                }
            }];
        }
    };
    match record.kind {
        ObsKind::Event => vec![format!(
            "{}({}) class={} actor={} entity={} corr={} aux={} decoded={}",
            typed["event"].as_str().unwrap_or("unknown"),
            typed["event_id"].as_str().unwrap_or("unknown"),
            record.class.as_deref().unwrap_or("unknown"),
            typed["actor"].as_str().unwrap_or("unknown"),
            typed["entity_id"],
            typed["correlation"].as_str().unwrap_or(""),
            typed["aux"],
            typed["decoded"]
        )],
        ObsKind::Progress => vec![format!(
            "progress core={} phase={} pid={} seq={} tick={} wait={}",
            typed["core"],
            typed["phase"].as_str().unwrap_or("unknown"),
            typed["pid"],
            typed["seq"],
            typed["tick"],
            typed["wait"]
        )],
        ObsKind::Stop | ObsKind::Host
            if typed["schema"] == kagiroi_artifact_stream_host::stop_verdict::SCHEMA =>
        {
            let mut lines = vec![format!(
                "{}StopVerdictV1 verdict={} coverage={} status={} registers_present={} elf_symbols_present={}",
                if record.kind == ObsKind::Host {
                    "capture-time (shown as written, not used for the judgments) "
                } else {
                    ""
                },
                typed["verdict"].as_str().unwrap_or("unknown"),
                typed["coverage"].as_str().unwrap_or("unknown"),
                typed["status"].as_str().unwrap_or("unknown"),
                typed["registers_present"],
                typed["elf_symbols_present"]
            )];
            for core in typed["cores"].as_array().into_iter().flatten() {
                lines.push(format!(
                    "    core {} state={} basis={} phase={} pc={}",
                    core["core"],
                    core["state"].as_str().unwrap_or("unknown"),
                    core["basis"].as_str().unwrap_or("unknown"),
                    core["progress"]["phase"].as_str().unwrap_or("none"),
                    core["pc"]["path"]
                        .as_str()
                        .or(core["pc"]["address"].as_str())
                        .unwrap_or("none")
                ));
            }
            for edge in typed["wait_for_edges"].as_array().into_iter().flatten() {
                lines.push(format!(
                    "    wait-for core {} -> core {} lock={}",
                    edge["waiter"],
                    edge["owner"],
                    edge["lock"].as_str().unwrap_or("unknown")
                ));
            }
            lines.push(format!("    wait_for_cycle={}", typed["wait_for_cycle"]));
            lines
        }
        ObsKind::Stop => {
            let slot = &typed["record"];
            vec![format!(
                "stop slot core={} publication={} class={} domain={} reason={} site={}:{}:{} pid={} seq={}",
                typed["core"],
                typed["publication"].as_str().unwrap_or("unknown"),
                slot["class"].as_str().unwrap_or("unknown"),
                slot["domain"].as_str().unwrap_or("unknown"),
                slot["reason"]
                    .as_str()
                    .map(str::to_owned)
                    .unwrap_or_else(|| slot["reason_code"].to_string()),
                slot["site"]["file"]
                    .as_str()
                    .or(slot["site"]["file_id"].as_str())
                    .unwrap_or("unknown"),
                slot["site"]["line"],
                slot["site"]["column"],
                slot["pid"],
                slot["seq"]
            )]
        }
        _ => {
            let mut line = format!(
                "{} {}",
                match &record.payload {
                    PayloadV1::Typed { schema, .. } => schema.as_str(),
                    PayloadV1::Bytes { .. } => "bytes",
                },
                record.source.path
            );
            for field in ["status", "verdict", "capture_error", "unavailable_reason"] {
                if let Some(value) = typed[field].as_str() {
                    let _ = write!(line, " {field}={value}");
                }
            }
            vec![line]
        }
    }
}

fn reasons_text(out: &mut String, label: &str, judgment: &JudgmentV1) {
    for reason in &judgment.reasons {
        let _ = writeln!(
            out,
            "#     {label} {}{} {}",
            reason.code,
            if reason.expected_legacy {
                " [legacy]"
            } else {
                ""
            },
            reason.detail
        );
    }
}

pub fn render_text(timeline: &TimelineV1, filters: &FiltersV1, view: &ViewV1<'_>) -> String {
    let mut out = String::new();
    let id = &timeline.run_id;
    let unknown = |value: &Option<String>| value.clone().unwrap_or_else(|| "unknown".to_owned());
    let _ = writeln!(
        out,
        "# {TIMELINE_SCHEMA} role={ROLE} acceptance_eligible=false release_proof=false"
    );
    let _ = writeln!(
        out,
        "# run path={} run_sha256={} source_generation={} boot_id={}",
        id.path,
        unknown(&id.run_sha256),
        unknown(&id.source_generation),
        unknown(&id.boot_id)
    );
    let _ = writeln!(out, "# ordering: {ORDERING}");
    let _ = writeln!(out, "# sources:");
    for source in &timeline.sources {
        let _ = writeln!(
            out,
            "#   {:<12} {:<22} {}",
            source["source"].as_str().unwrap_or(""),
            source["status"].as_str().unwrap_or(""),
            source["path"]
                .as_str()
                .or(source["detail"].as_str())
                .unwrap_or("")
        );
    }
    let _ = writeln!(
        out,
        "# completeness per producer instance (stop_coverage / capture_coverage / transport_closure):"
    );
    let _ = writeln!(
        out,
        "#   run stop={} capture={} transport={}",
        judgment_label(&timeline.run.stop_coverage),
        judgment_label(&timeline.run.capture_coverage),
        judgment_label(&timeline.run.transport_closure)
    );
    reasons_text(&mut out, "stop_coverage", &timeline.run.stop_coverage);
    for producer in &timeline.producers {
        let _ = writeln!(
            out,
            "#   {} [{}] records={} stop={} capture={} transport={}",
            producer.producer,
            producer.stream,
            producer.records,
            judgment_label(&producer.stop_coverage),
            judgment_label(&producer.capture_coverage),
            judgment_label(&producer.transport_closure)
        );
        reasons_text(&mut out, "stop_coverage", &producer.stop_coverage);
        reasons_text(&mut out, "capture_coverage", &producer.capture_coverage);
        reasons_text(&mut out, "transport_closure", &producer.transport_closure);
    }
    let _ = writeln!(
        out,
        "# filters: {} shown={}/{} excluded_without_comparable_time={}",
        if filters.is_empty() {
            "none".to_owned()
        } else {
            filters.describe().to_string()
        },
        view.records.len(),
        timeline.records.len(),
        view.excluded_without_comparable_time
    );
    for record in &view.records {
        let mut lines = text_summary(record).into_iter();
        let first = lines.next().unwrap_or_default();
        let _ = writeln!(
            out,
            "{:<24} {:<8} {:<34} {}#{} {}",
            record.producer,
            record.kind.name(),
            record.t_origin.label(),
            record.stream,
            record.seq,
            first
        );
        for line in lines {
            let _ = writeln!(out, "{line}");
        }
    }
    out
}

// ---- stdio export ----------------------------------------------------------

fn write_new(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .with_context(|| {
            format!(
                "OBSERVE_EXPORT_TARGET_EXISTS_OR_UNWRITABLE: {}",
                path.display()
            )
        })?;
    file.write_all(bytes)?;
    Ok(())
}

/// Writes accepted stdio bytes raw, one file per (pid, fd) of each stdio
/// stream, and one gaps file per pid beside them. The pid of a stdio ring V3
/// record is its tgid and the fd its stream. An unknown fd goes to
/// `.unknown.log` and an unknown pid becomes `unknown-pid.<stream file
/// stem>`; neither is invented. Every name is planned before anything is
/// written: a name that two streams would both write is refused, and an
/// existing file is never overwritten.
pub fn export_stdio(timeline: &TimelineV1, dir: &Path) -> Result<Vec<PathBuf>> {
    let stdio_dir = dir.join("stdio");
    let mut streams: BTreeMap<&str, Vec<&ObsRecordV1>> = BTreeMap::new();
    for record in timeline.records.iter().filter(|r| r.kind == ObsKind::Stdio) {
        streams
            .entry(record.stream.as_str())
            .or_default()
            .push(record);
    }
    let mut planned: Vec<(String, Vec<u8>)> = Vec::new();
    for (stream, info) in &timeline.stdio_gaps {
        let records = streams.remove(stream.as_str()).unwrap_or_default();
        let stem = Path::new(&info.source)
            .file_stem()
            .map(|stem| stem.to_string_lossy().into_owned())
            .unwrap_or_else(|| "stream".to_owned());
        let mut files: BTreeMap<String, Vec<u8>> = BTreeMap::new();
        let mut keys: Vec<(String, usize, BTreeSet<String>)> = Vec::new();
        for record in &records {
            let key = record
                .pid
                .map_or_else(|| format!("unknown-pid.{stem}"), |pid| pid.to_string());
            let name = format!("{key}.{}.log", stdio_export_suffix(record.fd));
            if let PayloadV1::Bytes { bytes, .. } = &record.payload {
                files
                    .entry(name.clone())
                    .or_default()
                    .extend_from_slice(bytes);
            }
            match keys.iter_mut().find(|(known, ..)| *known == key) {
                Some((_, count, names)) => {
                    *count += 1;
                    names.insert(name);
                }
                None => keys.push((key, 1, BTreeSet::from([name]))),
            }
        }
        if keys.is_empty() {
            keys.push((format!("unknown-pid.{stem}"), 0, BTreeSet::new()));
        }
        let mut gap_files = Vec::new();
        for (key, count, names) in keys {
            let file_entries: Vec<Value> = names
                .iter()
                .filter_map(|name| files.get(name).map(|bytes| (name, bytes)))
                .map(|(name, bytes)| {
                    json!({
                        "path": name,
                        "bytes": bytes.len(),
                        "sha256": hex::encode(Sha256::digest(bytes)),
                    })
                })
                .collect();
            let mut key_gaps = info.gaps.clone();
            key_gaps.extend(info.keyed.get(&key).cloned().unwrap_or_default());
            let gaps = json!({
                "schema": STDIO_GAPS_SCHEMA,
                "role": ROLE,
                "acceptance_eligible": false,
                "release_proof": false,
                "run_id": timeline.run_id,
                "stream": stream,
                "source": info.source,
                "records": count,
                "files": file_entries,
                "gaps": key_gaps,
            });
            gap_files.push((
                format!("{key}.gaps.json"),
                serde_json::to_vec_pretty(&gaps)?,
            ));
        }
        planned.extend(files);
        planned.extend(gap_files);
    }
    let mut names = BTreeSet::new();
    for (name, _) in &planned {
        if !names.insert(name.as_str()) {
            bail!(
                "OBSERVE_EXPORT_STDIO_NAME_CONFLICT: two stdio streams would both write stdio/{name}; nothing was written"
            );
        }
    }
    fs::create_dir_all(&stdio_dir)?;
    let mut written = Vec::new();
    for (name, bytes) in planned {
        let path = stdio_dir.join(name);
        write_new(&path, &bytes)?;
        written.push(path);
    }
    Ok(written)
}

pub fn run(args: &ObserveArgs) -> Result<()> {
    if args.failures {
        return failure::run(args);
    }
    let filters = FiltersV1::from_args(args)?;
    let timeline = build_timeline(&args.run, args.kernel_elf.as_deref())?;
    if let Some(dir) = &args.export_stdio {
        let written = export_stdio(&timeline, dir)?;
        eprintln!(
            "observe: exported {} stdio files under {}",
            written.len(),
            dir.join("stdio").display()
        );
    }
    let view = apply_filters(&timeline, &filters);
    let rendered = match args.format {
        ObsFormat::Text => render_text(&timeline, &filters, &view),
        ObsFormat::Json => render_json(&timeline, &filters, &view)?,
        ObsFormat::Jsonl => render_jsonl(&timeline, &filters, &view)?,
    };
    let mut stdout = std::io::stdout().lock();
    stdout.write_all(rendered.as_bytes())?;
    stdout.flush()?;
    Ok(())
}

#[cfg(test)]
#[path = "observe_tests.rs"]
mod tests;
