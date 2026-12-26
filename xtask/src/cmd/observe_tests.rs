use super::*;
use abi::klog2::{ActorId, KlogEventId, KlogGateVerdict, KlogProducerKind};
use libos_common::trace::klog2::{KlogClock, KlogRing};
use std::sync::atomic::{AtomicU64, Ordering};
use tempfile::TempDir;

fn gate(n: u32) -> KlogGateVerdict {
    KlogGateVerdict {
        gate_id: n,
        verdict: 1,
        blocker_code: 0,
        missing_edge_count: 0,
        trace_loss_count: 0,
    }
}

#[derive(Clone, Copy)]
enum Header {
    V1,
    V2,
}

fn klog_bytes(
    header: Header,
    producer_id: u32,
    kind: KlogProducerKind,
    clock: Option<&dyn KlogClock>,
    events: u32,
) -> Vec<u8> {
    let mut buffer = vec![0u8; 8192];
    let mut ring = match (header, clock) {
        (Header::V1, _) => KlogRing::init(&mut buffer, producer_id, kind, 0),
        (Header::V2, None) => KlogRing::init_v2(&mut buffer, producer_id, kind, 0),
        (Header::V2, Some(clock)) => {
            KlogRing::init_v2_with_clock(&mut buffer, producer_id, kind, clock)
        }
    }
    .expect("test ring");
    for n in 0..events {
        ring.emit_pod(
            KlogEventId::GateVerdict as u32,
            ActorId::DisplayOS as u32,
            1,
            1,
            u64::from(n),
            &gate(n),
        )
        .expect("test event");
    }
    ring.committed_bytes().to_vec()
}

struct StepClock(AtomicU64);

impl KlogClock for StepClock {
    fn counter(&self) -> u64 {
        self.0.fetch_add(10, Ordering::Relaxed)
    }
}

/// Header plus buffer of a stdout ring V2 holding `records` from `cons`.
fn stdout_ring(capacity: usize, cons: usize, records: &[&[u8]], dropped: u32) -> Vec<u8> {
    let mut buffer = vec![0u8; capacity];
    let mut prod = cons;
    for record in records {
        let len = (record.len() as u32).to_le_bytes();
        for byte in len.iter().chain(record.iter()) {
            buffer[prod] = *byte;
            prod = (prod + 1) % capacity;
        }
    }
    let mut bytes = Vec::new();
    bytes.extend_from_slice(&STDOUT_RING_MAGIC_V2.to_le_bytes());
    bytes.extend_from_slice(&STDOUT_RING_VERSION_V2.to_le_bytes());
    bytes.extend_from_slice(&0u16.to_le_bytes());
    bytes.extend_from_slice(&(capacity as u32).to_le_bytes());
    bytes.extend_from_slice(&(prod as u32).to_le_bytes());
    bytes.extend_from_slice(&(cons as u32).to_le_bytes());
    bytes.extend_from_slice(&dropped.to_le_bytes());
    assert_eq!(bytes.len(), STDOUT_RING_HEADER_BYTES_V2);
    bytes.extend_from_slice(&buffer);
    bytes
}

/// KAGIROI_STOP_V1 with core 0 stopped (counter recorded) and cores 1..3
/// stamped within one second of a 1 kHz counter: every core explained.
fn explained_stop_record() -> Vec<u8> {
    let mut words = [0u64; w::WORDS];
    words[..w::HEADER_WORDS].copy_from_slice(&w::initial_header(
        w::build_flag::FRAME_POINTERS
            | w::build_flag::PROGRESS_SLOTS
            | w::build_flag::COUNTER_FREQUENCY_PRESENT,
    ));
    words[w::header::STOP_SEQ] = 1;
    words[w::header::COUNTER_FREQUENCY] = 1000;
    let mut record = w::StopRecordV1::new(
        1,
        w::StopClass::Invariant,
        0,
        w::file_id(b"kernel/src/proc/arch/aarch64.rs"),
        3350,
        5,
        w::StopDomain::Proc,
        1,
        w::Arch::Aarch64,
    );
    record.held[0] = Some(w::HeldV1::new(w::held_key::PID, 0x1006));
    record.counter = Some(5000);
    record.counter_kind = Some(w::CounterKind::VirtualCount);
    record.pid = Some(0x1006);
    let slot = w::stop_slot_word(0);
    words[slot..slot + w::STOP_SLOT_WORDS].copy_from_slice(&record.words());
    for (core, (phase, tick)) in [
        (1, (w::ProgressPhase::SyscallDispatch, 1000)),
        (2, (w::ProgressPhase::UserReturn, 950)),
        (3, (w::ProgressPhase::Idle, 990)),
    ] {
        let base = w::progress_slot_word(core);
        words[base + w::progress::SEQ] = 1;
        words[base + w::progress::PHASE] = phase as u64;
        words[base + w::progress::TICK] = tick;
    }
    words.iter().flat_map(|word| word.to_le_bytes()).collect()
}

fn no_filters() -> FiltersV1 {
    FiltersV1 {
        producer: None,
        kind: None,
        class: None,
        pid: None,
        fd: None,
        since: None,
        until: None,
    }
}

fn producer<'a>(timeline: &'a TimelineV1, stream_prefix: &str) -> &'a ProducerCompletenessV1 {
    timeline
        .producers
        .iter()
        .find(|producer| producer.stream.starts_with(stream_prefix))
        .unwrap_or_else(|| panic!("no producer with stream {stream_prefix}"))
}

fn codes(judgment: &JudgmentV1) -> Vec<&'static str> {
    judgment.reasons.iter().map(|reason| reason.code).collect()
}

/// Fixture 1: a KLog2 V1 record and a V2 record without a clock both keep
/// `t_origin=unknown` and their source order; only a V2 clock delta sets it.
#[test]
fn klog2_v1_and_clockless_v2_keep_unknown_origin_and_source_order() -> Result<()> {
    let run = TempDir::new()?;
    let klog = run.path().join("klog2");
    fs::create_dir_all(&klog)?;
    fs::write(
        klog.join("a-v1.klog"),
        klog_bytes(Header::V1, 2, KlogProducerKind::DisplayOS, None, 3),
    )?;
    fs::write(
        klog.join("b-v2.klog"),
        klog_bytes(Header::V2, 3, KlogProducerKind::NetworkOS, None, 3),
    )?;
    let timeline = build_timeline(run.path(), None)?;
    let events: Vec<&ObsRecordV1> = timeline
        .records
        .iter()
        .filter(|record| record.kind == ObsKind::Event)
        .collect();
    assert_eq!(events.len(), 6);
    assert!(
        events
            .iter()
            .all(|record| record.t_origin == TOrigin::Unknown)
    );
    for (stream, header) in [("#DisplayOS/2", 1), ("#NetworkOS/3", 2)] {
        let seqs: Vec<u64> = events
            .iter()
            .filter(|record| record.stream.ends_with(stream))
            .map(|record| record.seq)
            .collect();
        assert_eq!(seqs, vec![1, 2, 3], "{stream} keeps the producer order");
        assert!(
            events
                .iter()
                .filter(|record| record.stream.ends_with(stream))
                .all(|record| record.seq_basis == SeqBasis::Producer)
        );
        let PayloadV1::Typed { value, .. } = &events
            .iter()
            .find(|record| record.stream.ends_with(stream))
            .unwrap()
            .payload
        else {
            panic!("typed KLog2 payload");
        };
        assert_eq!(value["header_version"], header);
    }
    let v1 = producer(&timeline, "klog2:klog2#DisplayOS/2");
    assert_eq!(v1.capture_coverage.status, JudgmentStatus::Partial);
    assert!(codes(&v1.capture_coverage).contains(&"KLOG2_V1_TIMESTAMP_IS_ORDER"));
    let v2 = producer(&timeline, "klog2:klog2#NetworkOS/3");
    assert_eq!(v2.capture_coverage.status, JudgmentStatus::Partial);
    assert!(codes(&v2.capture_coverage).contains(&"KLOG2_V2_CLOCK_ABSENT"));
    assert!(
        v1.capture_coverage
            .reasons
            .iter()
            .chain(&v2.capture_coverage.reasons)
            .all(|reason| reason.expected_legacy)
    );

    // Contrast: a V2 producer with a clock provider names its own domain.
    let clocked = TempDir::new()?;
    let clock = StepClock(AtomicU64::new(100));
    fs::write(
        clocked.path().join("c-v2-clock.klog"),
        klog_bytes(
            Header::V2,
            4,
            KlogProducerKind::DiagnosticsOS,
            Some(&clock),
            2,
        ),
    )?;
    let timeline = build_timeline(clocked.path(), None)?;
    let times: Vec<&TOrigin> = timeline
        .records
        .iter()
        .map(|record| &record.t_origin)
        .collect();
    let TOrigin::Known(first) = times[0] else {
        panic!("V2 clock delta sets t_origin");
    };
    assert_eq!(first.domain, "klog2-clock.DiagnosticsOS.4");
    assert_eq!(first.ticks, 110);
    assert_eq!(first.frequency_hz, None);
    Ok(())
}

/// Fixture 2: stdout and stderr bytes mixed in one ring without an fd stay
/// fd unknown, and capture coverage is partial with the reason.
#[test]
fn stdout_ring_without_fd_keeps_fd_unknown_and_partial_capture() -> Result<()> {
    let run = TempDir::new()?;
    // Written by fd 1 then fd 2 of one process; the ring cannot tell.
    let records: [&[u8]; 2] = [b"out: A\n", b"err: B\n"];
    fs::write(
        run.path().join("stdout-ring.bin"),
        stdout_ring(64, 50, &records, 0),
    )?;
    let timeline = build_timeline(run.path(), None)?;
    let stdio: Vec<&ObsRecordV1> = timeline
        .records
        .iter()
        .filter(|record| record.kind == ObsKind::Stdio)
        .collect();
    assert_eq!(stdio.len(), 2);
    for (record, expected) in stdio.iter().zip(records) {
        assert_eq!(record.producer, "Linux{pid=unknown,fd=unknown}");
        assert_eq!(record.fd, None);
        assert_eq!(record.pid, None);
        assert_eq!(record.t_origin, TOrigin::Unknown);
        let PayloadV1::Bytes { bytes, .. } = &record.payload else {
            panic!("stdio payload is bytes");
        };
        assert_eq!(bytes.as_slice(), expected, "wrapped record decodes exactly");
    }
    let ring = producer(&timeline, "stdio:stdout-ring.bin");
    assert_eq!(ring.capture_coverage.status, JudgmentStatus::Partial);
    let fd_reason = ring
        .capture_coverage
        .reasons
        .iter()
        .find(|reason| reason.code == "STDOUT_RING_V2_NO_SOURCE_FD")
        .expect("fd reason");
    assert!(fd_reason.expected_legacy);
    assert!(fd_reason.detail.contains("stdout and stderr"));
    assert_eq!(ring.transport_closure.status, JudgmentStatus::Partial);
    assert_eq!(
        codes(&ring.transport_closure),
        vec!["STDOUT_RING_V2_NO_END_RECORD"]
    );
    for fd in [1, 2] {
        let filters = FiltersV1 {
            fd: Some(fd),
            ..no_filters()
        };
        assert!(
            apply_filters(&timeline, &filters).records.is_empty(),
            "an unknown fd never matches --fd {fd}"
        );
    }
    let json: Value = serde_json::from_str(&render_json(
        &timeline,
        &no_filters(),
        &apply_filters(&timeline, &no_filters()),
    )?)?;
    assert_eq!(json["role"], "diagnostic_fallback");
    assert_eq!(json["acceptance_eligible"], false);
    assert_eq!(json["release_proof"], false);
    assert_eq!(json["records"][0]["schema"], ENVELOPE_SCHEMA);
    assert_eq!(json["records"][0]["t_origin"], "unknown");
    assert_eq!(
        json["completeness"]["run"]["capture_coverage"]["status"],
        "partial"
    );
    Ok(())
}

/// Fixture 3: a stop record explains every core while a producer never sent
/// `end`: stop coverage is complete and transport closure is partial,
/// reported separately; no `end` is synthesized.
#[test]
fn stop_record_without_end_reports_stop_complete_and_transport_partial() -> Result<()> {
    let run = TempDir::new()?;
    fs::write(run.path().join("stop-record.bin"), explained_stop_record())?;
    fs::write(
        run.path().join("displayos.klog"),
        klog_bytes(Header::V2, 2, KlogProducerKind::DisplayOS, None, 2),
    )?;
    let timeline = build_timeline(run.path(), None)?;
    assert_eq!(
        timeline.run.stop_coverage.status,
        JudgmentStatus::Complete,
        "{:?}",
        timeline.run.stop_coverage
    );
    assert_eq!(
        timeline.run.transport_closure.status,
        JudgmentStatus::Partial
    );
    let stop = producer(&timeline, "stop:KAGIROI_STOP_V1");
    assert_eq!(stop.stop_coverage.status, JudgmentStatus::Complete);
    assert_eq!(stop.transport_closure.status, JudgmentStatus::NotApplicable);
    let klog = producer(&timeline, "klog2:.#DisplayOS/2");
    assert_eq!(klog.stop_coverage.status, JudgmentStatus::NotApplicable);
    assert_eq!(klog.transport_closure.status, JudgmentStatus::Partial);
    assert_eq!(
        codes(&klog.transport_closure),
        vec!["ARTIFACT_STREAM_END_ABSENT"]
    );
    assert!(
        !timeline.records.iter().any(|record| matches!(
            &record.payload,
            PayloadV1::Typed { value, .. } if value["event"] == "ArtifactStreamCompleted"
        )),
        "no end record is synthesized"
    );
    let last = timeline.records.last().expect("records");
    assert_eq!(last.kind, ObsKind::Stop);
    let PayloadV1::Typed { schema, value } = &last.payload else {
        panic!("verdict payload");
    };
    assert_eq!(schema, kagiroi_artifact_stream_host::stop_verdict::SCHEMA);
    assert_eq!(value["verdict"], "EXPLAINED");
    let slot = timeline
        .records
        .iter()
        .find(|record| {
            record.kind == ObsKind::Stop
                && matches!(&record.payload, PayloadV1::Typed { schema, .. } if schema == "kagiroi.stop_record.slot.v1")
        })
        .expect("stop slot record");
    assert_eq!(
        slot.t_origin,
        TOrigin::Known(KnownTimeV1 {
            domain: "guest.VirtualCount".to_owned(),
            ticks: 5000,
            frequency_hz: Some(1000),
            basis: "stop_record_v1.slot.counter+counter_kind (+header.counter_frequency)",
        })
    );
    assert!(
        timeline
            .records
            .iter()
            .filter(|record| record.kind == ObsKind::Progress)
            .all(|record| record.t_origin == TOrigin::Unknown),
        "progress ticks have no counter kind on the wire"
    );
    let text = render_text(
        &timeline,
        &no_filters(),
        &apply_filters(&timeline, &no_filters()),
    );
    assert!(text.contains("#   run stop=complete capture=partial transport=partial"));
    assert!(text.contains("StopVerdictV1 verdict=EXPLAINED coverage=complete"));
    assert!(text.contains("    core 1 state=Progressing"));
    Ok(())
}

/// Fixture 4: control bytes in stdio are escaped and annotated in `text`
/// and written raw, byte for byte, by `--export-stdio`.
#[test]
fn stdio_control_bytes_escape_in_text_and_export_raw() -> Result<()> {
    let run = TempDir::new()?;
    let raw: &[u8] = b"ok\x1b[31mred\x07\r\n\x00end\\\xff";
    fs::write(
        run.path().join("stdout-ring.bin"),
        stdout_ring(128, 0, &[raw, b"tail\n"], 3),
    )?;
    let timeline = build_timeline(run.path(), None)?;
    let text = render_text(
        &timeline,
        &no_filters(),
        &apply_filters(&timeline, &no_filters()),
    );
    let line = text
        .lines()
        .find(|line| line.contains("stdio:stdout-ring.bin#1"))
        .expect("stdio line");
    assert!(line.ends_with(&format!(
        "[stdio pid=unknown fd=unknown len={} escaped] ok\\x1b[31mred\\x07\\r\\n\\x00end\\\\\\xff",
        raw.len()
    )));
    assert!(line.starts_with("Linux{pid=unknown,fd=unknown} stdio"));
    assert!(
        !text.contains('\u{1b}') && !text.contains('\u{7}') && !text.contains('\0'),
        "no raw control byte reaches the text view"
    );

    let export = TempDir::new()?;
    let written = export_stdio(&timeline, export.path())?;
    let log = export
        .path()
        .join("stdio/unknown-pid.stdout-ring.unknown.log");
    assert!(written.contains(&log));
    let mut expected = raw.to_vec();
    expected.extend_from_slice(b"tail\n");
    assert_eq!(
        fs::read(&log)?,
        expected,
        "export is the accepted bytes raw"
    );
    assert!(
        !export
            .path()
            .join("stdio/unknown-pid.stdout-ring.out.log")
            .exists()
    );
    assert!(
        !export
            .path()
            .join("stdio/unknown-pid.stdout-ring.err.log")
            .exists()
    );
    let gaps: Value = serde_json::from_slice(&fs::read(
        export
            .path()
            .join("stdio/unknown-pid.stdout-ring.gaps.json"),
    )?)?;
    assert_eq!(gaps["schema"], STDIO_GAPS_SCHEMA);
    assert_eq!(gaps["acceptance_eligible"], false);
    let kinds: Vec<&str> = gaps["gaps"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|gap| gap["kind"].as_str())
        .collect();
    for kind in [
        "fd_unknown",
        "pid_unknown",
        "history_before_snapshot",
        "producer_dropped",
    ] {
        assert!(kinds.contains(&kind), "{kind}");
    }
    let boundaries: Vec<(u64, u64)> = gaps["gaps"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|gap| gap["kind"] == "record_boundary")
        .map(|gap| {
            (
                gap["export_offset"].as_u64().unwrap(),
                gap["len"].as_u64().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        boundaries,
        vec![(0, raw.len() as u64), (raw.len() as u64, 5)]
    );
    assert!(
        export_stdio(&timeline, export.path()).is_err(),
        "an existing export is never overwritten"
    );
    Ok(())
}

#[test]
fn same_domain_heads_merge_by_time_and_unknown_streams_keep_order() {
    let ctx = BuildContext {
        run: Path::new("/run"),
        run_id: RunIdV1::default(),
    };
    let observed = HostObservedV1 {
        unix_ns: None,
        source: "file_mtime",
        path: String::new(),
    };
    let make = |stream: &str, seq: u64, ticks: Option<u64>| {
        ctx.record(
            stream,
            "Kernel",
            None,
            ObsKind::Event,
            seq,
            SeqBasis::Producer,
            ticks.map_or(TOrigin::Unknown, |ticks| {
                TOrigin::Known(KnownTimeV1 {
                    domain: "d".to_owned(),
                    ticks,
                    frequency_hz: None,
                    basis: "test",
                })
            }),
            &observed,
            PayloadV1::bytes(Vec::new()),
            None,
            SourceRefV1 {
                path: String::new(),
                offset: None,
            },
        )
    };
    let merged = merge_streams(vec![
        vec![make("u", 1, None), make("u", 2, None)],
        vec![make("a", 1, Some(30)), make("a", 2, Some(10))],
        vec![make("b", 1, Some(20))],
    ]);
    let order: Vec<(String, u64)> = merged
        .iter()
        .map(|record| (record.stream.clone(), record.seq))
        .collect();
    assert_eq!(
        order,
        vec![
            ("u".to_owned(), 1),
            ("u".to_owned(), 2),
            ("b".to_owned(), 1),
            ("a".to_owned(), 1),
            ("a".to_owned(), 2),
        ],
        "a stream never reorders itself; known heads of one domain merge by time"
    );
}

#[test]
fn run_identity_conflict_and_ambiguous_serial_fail_closed() -> Result<()> {
    let run = TempDir::new()?;
    fs::write(
        run.path().join("stop-record.json"),
        r#"{"source_generation":"sha256:aa"}"#,
    )?;
    fs::write(
        run.path().join("guest-terminal.json"),
        r#"{"source_generation":"sha256:bb"}"#,
    )?;
    let error = build_timeline(run.path(), None).err().expect("conflict");
    assert!(error.to_string().contains("OBSERVE_RUN_IDENTITY_CONFLICT"));

    let run = TempDir::new()?;
    fs::write(run.path().join("serial.log"), b"[INIT] a\n")?;
    fs::write(run.path().join("serial.diagnostic.log"), b"[INIT] a\n")?;
    let error = build_timeline(run.path(), None).err().expect("ambiguous");
    assert!(
        error
            .to_string()
            .contains("OBSERVE_SERIAL_SOURCE_AMBIGUOUS")
    );

    let run = TempDir::new()?;
    fs::write(run.path().join("serial.log"), b"[INIT] a\n[INIT] b")?;
    let timeline = build_timeline(run.path(), None)?;
    let boot: Vec<&ObsRecordV1> = timeline
        .records
        .iter()
        .filter(|record| record.kind == ObsKind::Boot)
        .collect();
    assert_eq!(boot.len(), 2);
    assert!(
        boot.iter()
            .all(|record| record.seq_basis == SeqBasis::HostOrdinal)
    );
    let text = render_text(
        &timeline,
        &no_filters(),
        &apply_filters(&timeline, &no_filters()),
    );
    assert!(text.contains("serial:serial.log#2 [INIT] b [unterminated]"));
    let serial = producer(&timeline, "serial:serial.log");
    assert!(
        serial
            .capture_coverage
            .reasons
            .iter()
            .chain(&serial.transport_closure.reasons)
            .all(|reason| reason.expected_legacy)
    );
    Ok(())
}

#[test]
fn time_bounds_compare_only_inside_one_clock_domain() -> Result<()> {
    let run = TempDir::new()?;
    fs::write(run.path().join("stop-record.bin"), explained_stop_record())?;
    let timeline = build_timeline(run.path(), None)?;
    assert_eq!(
        timeline.run.transport_closure.status,
        JudgmentStatus::NotApplicable,
        "no stream transport is not a closed transport"
    );
    let args = |since: &str| ObserveArgs {
        run: run.path().to_path_buf(),
        producer: None,
        kind: None,
        class: None,
        pid: None,
        fd: None,
        since: Some(since.to_owned()),
        until: None,
        format: ObsFormat::Text,
        export_stdio: None,
        kernel_elf: None,
        failures: false,
    };
    let view = apply_filters(
        &timeline,
        &FiltersV1::from_args(&args("guest.VirtualCount:4000"))?,
    );
    assert_eq!(
        view.records.len(),
        1,
        "only the stop slot carries that domain"
    );
    assert_eq!(
        view.excluded_without_comparable_time,
        timeline.records.len() - 1
    );
    let view = apply_filters(
        &timeline,
        &FiltersV1::from_args(&args("guest.VirtualCount:6000"))?,
    );
    assert!(view.records.is_empty());
    assert!(
        FiltersV1::from_args(&args("4000")).is_err(),
        "a bare number names no domain"
    );
    Ok(())
}

// ---- stdio ring V3 ---------------------------------------------------------

const TIME: u16 = abi::log::STDIO_RECORD_FLAG_TIME_PRESENT;
const START: u16 = abi::log::STDIO_RECORD_FLAG_WRITE_START;
const VIRTUAL_COUNT: Option<(u16, u64)> = Some((w::CounterKind::VirtualCount as u16, 62_500_000));

/// One record of a test stdio ring V3.
struct V3Rec {
    tgid: u32,
    pid: u32,
    fd: u32,
    stream: u8,
    flags: u16,
    seq: u64,
    t_accept: u64,
    payload: Vec<u8>,
}

#[allow(clippy::too_many_arguments)]
fn stdio_v3_record(
    tgid: u32,
    pid: u32,
    fd: u32,
    stream: u8,
    flags: u16,
    seq: u64,
    t_accept: u64,
    payload: &[u8],
) -> V3Rec {
    V3Rec {
        tgid,
        pid,
        fd,
        stream,
        flags,
        seq,
        t_accept,
        payload: payload.to_vec(),
    }
}

/// Header plus buffer of a stdio ring V3 holding `records` from `cons`,
/// written with the ABI encoders and wrapped byte by byte.
fn stdio_ring_v3(
    capacity: usize,
    cons: usize,
    counter: Option<(u16, u64)>,
    records: &[V3Rec],
) -> Vec<u8> {
    let mut buffer = vec![0u8; capacity];
    let mut prod = cons;
    for record in records {
        let header = abi::log::encode_stdio_record_header_v3(&StdioRecordHeaderV3 {
            payload_len: record.payload.len() as u32,
            stream: record.stream,
            flags: record.flags,
            pid: record.pid,
            tgid: record.tgid,
            fd: record.fd,
            sink_seq: record.seq,
            t_accept: record.t_accept,
        });
        for byte in header.iter().chain(&record.payload) {
            buffer[prod] = *byte;
            prod = (prod + 1) % capacity;
        }
    }
    let (counter_kind, counter_frequency_hz) = counter.unwrap_or((0, 0));
    let mut bytes = abi::log::encode_stdio_ring_header_v3(&StdioRingHeaderFieldsV3 {
        capacity: capacity as u32,
        prod: prod as u32,
        cons: cons as u32,
        full_refusals: 2,
        writer_waiting: 0,
        counter_kind,
        counter_frequency_hz,
    })
    .to_vec();
    bytes.extend_from_slice(&buffer);
    bytes
}

fn stdio_records(timeline: &TimelineV1) -> Vec<&ObsRecordV1> {
    timeline
        .records
        .iter()
        .filter(|record| record.kind == ObsKind::Stdio)
        .collect()
}

fn payload(record: &ObsRecordV1) -> &[u8] {
    match &record.payload {
        PayloadV1::Bytes { bytes, .. } => bytes,
        PayloadV1::Typed { .. } => panic!("stdio payload is bytes"),
    }
}

fn gap_kinds(gaps: &Value) -> Vec<&str> {
    gaps["gaps"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|gap| gap["kind"].as_str())
        .collect()
}

fn boundaries(gaps: &Value) -> Vec<&Value> {
    gaps["gaps"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|gap| gap["kind"] == "record_boundary")
        .collect()
}

const V3_STREAM: &str = "stdio:unknown/unknown/unknown@stdout-ring.bin";

/// Fixture 5: stdout and stderr of two processes alternate in one V3 ring.
/// pid (tgid), fd (stream), seq and t_origin come from the record, the
/// thread and syscall fd stay as attributes, capture coverage has no fd
/// reason, and the export splits by tgid and stream.
#[test]
fn stdio_ring_v3_alternating_streams_export_per_tgid_and_stream() -> Result<()> {
    let run = TempDir::new()?;
    let records = [
        stdio_v3_record(100, 100, 1, 1, TIME | START, 1, 1000, b"out A\n"),
        stdio_v3_record(100, 101, 2, 2, TIME | START, 2, 1010, b"err B\n"),
        // dup(1) -> fd 5 stays stream 1.
        stdio_v3_record(100, 100, 5, 1, TIME | START, 3, 1020, b"out C\n"),
        // 2>&1: fd 2 writes stream 1.
        stdio_v3_record(100, 100, 2, 1, TIME | START, 4, 1030, b"out D\n"),
        stdio_v3_record(200, 200, 2, 2, TIME | START, 5, 1040, b"err E\n"),
    ];
    fs::write(
        run.path().join("stdout-ring.bin"),
        stdio_ring_v3(512, 0, VIRTUAL_COUNT, &records),
    )?;
    let timeline = build_timeline(run.path(), None)?;
    let stdio = stdio_records(&timeline);
    assert_eq!(stdio.len(), 5);
    for (record, expected) in stdio.iter().zip(&records) {
        assert_eq!(record.stream, V3_STREAM);
        assert_eq!(
            record.producer,
            format!("Linux{{pid={},fd={}}}", expected.tgid, expected.stream)
        );
        assert_eq!(record.pid, Some(u64::from(expected.tgid)));
        assert_eq!(record.fd, Some(expected.stream));
        assert_eq!(record.seq, expected.seq);
        assert_eq!(record.seq_basis, SeqBasis::Producer);
        assert_eq!(record.dropped, None);
        assert_eq!(
            record.t_origin,
            TOrigin::Known(KnownTimeV1 {
                domain: "guest.VirtualCount".to_owned(),
                ticks: expected.t_accept,
                frequency_hz: Some(62_500_000),
                basis: "stdio_ring_v3.record.t_accept+header.counter_kind+header.counter_frequency_hz",
            })
        );
        assert_eq!(payload(record), expected.payload.as_slice());
        let attributes = record.attributes.as_ref().expect("V3 attributes");
        assert_eq!(attributes["thread_pid"], expected.pid);
        assert_eq!(attributes["syscall_fd"], expected.fd);
        assert_eq!(attributes["write_start"], true);
    }
    let ring = producer(&timeline, V3_STREAM);
    assert_eq!(
        ring.producer,
        "Linux{pid=100,fd=1}+Linux{pid=100,fd=2}+Linux{pid=200,fd=2}"
    );
    assert_eq!(ring.capture_coverage.status, JudgmentStatus::Partial);
    assert_eq!(
        codes(&ring.capture_coverage),
        vec![
            "STDIO_RING_V3_SINK_IDENTITY_UNKNOWN",
            "STDIO_RING_V3_SNAPSHOT_UNCONSUMED_ONLY"
        ],
        "fd and stream are known: no fd reason"
    );
    assert!(
        ring.capture_coverage
            .reasons
            .iter()
            .all(|reason| reason.expected_legacy)
    );
    assert_eq!(
        codes(&ring.transport_closure),
        vec!["STDIO_RING_V3_NO_END_RECORD"]
    );
    assert_eq!(ring.transport_closure.status, JudgmentStatus::Partial);

    let count = |filters: FiltersV1| apply_filters(&timeline, &filters).records.len();
    assert_eq!(
        count(FiltersV1 {
            fd: Some(2),
            ..no_filters()
        }),
        2
    );
    assert_eq!(
        count(FiltersV1 {
            pid: Some(100),
            fd: Some(1),
            ..no_filters()
        }),
        3
    );
    assert_eq!(
        count(FiltersV1 {
            since: Some(("guest.VirtualCount".to_owned(), 1020)),
            ..no_filters()
        }),
        3
    );

    let text = render_text(
        &timeline,
        &no_filters(),
        &apply_filters(&timeline, &no_filters()),
    );
    let line = text
        .lines()
        .find(|line| line.contains(&format!("{V3_STREAM}#3 ")))
        .expect("seq 3 line");
    assert!(line.starts_with("Linux{pid=100,fd=1}"));
    assert!(line.contains("guest.VirtualCount:1020"));
    assert!(line.ends_with(
        "[stdio pid=100 fd=1 len=6 thread_pid=100 syscall_fd=5 write_start escaped] out C\\n"
    ));
    assert!(text.contains("STDIO_RING_V3_NO_END_RECORD [legacy]"));

    let jsonl = render_jsonl(
        &timeline,
        &no_filters(),
        &apply_filters(&timeline, &no_filters()),
    )?;
    let lines: Vec<Value> = jsonl
        .lines()
        .map(serde_json::from_str)
        .collect::<std::result::Result<_, _>>()?;
    let header = &lines[0];
    assert_eq!(header["role"], "diagnostic_fallback");
    assert_eq!(header["acceptance_eligible"], false);
    assert_eq!(header["release_proof"], false);
    let source = header["sources"]
        .as_array()
        .unwrap()
        .iter()
        .find(|source| source["source"] == "stdout_ring")
        .unwrap();
    assert_eq!(source["format"], "stdio_ring_v3");
    assert_eq!(source["full_refusals"], 2);
    assert_eq!(source["counter_kind"], "VirtualCount");
    let second = lines
        .iter()
        .find(|line| line["stream"] == V3_STREAM && line["seq"] == 2)
        .expect("jsonl seq 2");
    assert_eq!(second["schema"], ENVELOPE_SCHEMA);
    assert_eq!(second["producer"], "Linux{pid=100,fd=2}");
    assert_eq!(second["seq_basis"], "producer");
    assert_eq!(second["t_origin"]["domain"], "guest.VirtualCount");
    assert_eq!(second["t_origin"]["ticks"], 1010);
    assert_eq!(second["t_origin"]["frequency_hz"], 62_500_000);
    assert_eq!(second["attributes"]["thread_pid"], 101);
    assert_eq!(second["attributes"]["stream_name"], "stderr");
    assert_eq!(second["payload"]["hex"], hex::encode(b"err B\n"));
    assert_eq!(second["dropped"], Value::Null);

    let export = TempDir::new()?;
    let written = export_stdio(&timeline, export.path())?;
    let stdio_dir = export.path().join("stdio");
    assert_eq!(
        fs::read(stdio_dir.join("100.out.log"))?,
        b"out A\nout C\nout D\n"
    );
    assert_eq!(fs::read(stdio_dir.join("100.err.log"))?, b"err B\n");
    assert_eq!(fs::read(stdio_dir.join("200.err.log"))?, b"err E\n");
    assert!(!stdio_dir.join("200.out.log").exists());
    assert_eq!(written.len(), 5, "three logs and two gaps files");
    let gaps: Value = serde_json::from_slice(&fs::read(stdio_dir.join("100.gaps.json"))?)?;
    assert_eq!(gaps["stream"], V3_STREAM);
    assert_eq!(gaps["records"], 4);
    assert_eq!(gaps["files"].as_array().unwrap().len(), 2);
    assert_eq!(gaps["acceptance_eligible"], false);
    let kinds = gap_kinds(&gaps);
    assert!(kinds.contains(&"sink_identity_unknown"));
    assert!(kinds.contains(&"history_before_snapshot"));
    assert!(!kinds.contains(&"fd_unknown") && !kinds.contains(&"pid_unknown"));
    let boundary: Vec<(String, u64, u64, u64)> = boundaries(&gaps)
        .iter()
        .map(|gap| {
            (
                gap["file"].as_str().unwrap().to_owned(),
                gap["export_offset"].as_u64().unwrap(),
                gap["sink_seq"].as_u64().unwrap(),
                gap["syscall_fd"].as_u64().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        boundary,
        vec![
            ("100.out.log".to_owned(), 0, 1, 1),
            ("100.err.log".to_owned(), 0, 2, 2),
            ("100.out.log".to_owned(), 6, 3, 5),
            ("100.out.log".to_owned(), 12, 4, 2),
        ]
    );
    let other: Value = serde_json::from_slice(&fs::read(stdio_dir.join("200.gaps.json"))?)?;
    assert_eq!(other["records"], 1);
    assert_eq!(boundaries(&other).len(), 1);
    Ok(())
}

/// Fixture 6: one 5,000-byte write split into 2,048 / 2,048 / 904 records
/// with `WRITE_START` on the first only, then a second write. Without
/// `TIME_PRESENT` the origin stays unknown and the sink order is kept.
#[test]
fn stdio_ring_v3_split_write_marks_only_the_first_record() -> Result<()> {
    let run = TempDir::new()?;
    let write: Vec<u8> = (0..5000u32).map(|n| (n % 251) as u8).collect();
    let records = [
        stdio_v3_record(7, 7, 1, 1, START, 1, 0, &write[..2048]),
        stdio_v3_record(7, 7, 1, 1, 0, 2, 0, &write[2048..4096]),
        stdio_v3_record(7, 7, 1, 1, 0, 3, 0, &write[4096..]),
        stdio_v3_record(7, 7, 1, 1, START, 4, 0, b"next\n"),
    ];
    fs::write(
        run.path().join("stdout-ring.bin"),
        stdio_ring_v3(8192, 4000, None, &records),
    )?;
    let timeline = build_timeline(run.path(), None)?;
    let stdio = stdio_records(&timeline);
    assert_eq!(
        stdio
            .iter()
            .map(|record| payload(record).len())
            .collect::<Vec<_>>(),
        vec![2048, 2048, 904, 5]
    );
    assert!(
        stdio
            .iter()
            .all(|record| record.t_origin == TOrigin::Unknown)
    );
    let ring = producer(&timeline, V3_STREAM);
    let time = ring
        .capture_coverage
        .reasons
        .iter()
        .find(|reason| reason.code == "STDIO_RING_V3_TIME_ABSENT")
        .expect("time reason");
    assert!(time.expected_legacy);
    assert!(time.detail.starts_with("4 of 4 records"));

    let export = TempDir::new()?;
    export_stdio(&timeline, export.path())?;
    let mut expected = write.clone();
    expected.extend_from_slice(b"next\n");
    assert_eq!(fs::read(export.path().join("stdio/7.out.log"))?, expected);
    let gaps: Value = serde_json::from_slice(&fs::read(export.path().join("stdio/7.gaps.json"))?)?;
    let split: Vec<(u64, u64, bool)> = boundaries(&gaps)
        .iter()
        .map(|gap| {
            (
                gap["export_offset"].as_u64().unwrap(),
                gap["len"].as_u64().unwrap(),
                gap["write_start"].as_bool().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        split,
        vec![
            (0, 2048, true),
            (2048, 2048, false),
            (4096, 904, false),
            (5000, 5, true)
        ]
    );
    assert!(!gap_kinds(&gaps).contains(&"seq_gap"));
    Ok(())
}

/// Fixture 7: `TIME_PRESENT` sets `t_origin` only on its own record, and a
/// record that claims a time in a ring without a counter is source invalid.
#[test]
fn stdio_ring_v3_time_present_sets_origin_per_record() -> Result<()> {
    let run = TempDir::new()?;
    fs::write(
        run.path().join("stdout-ring.bin"),
        stdio_ring_v3(
            256,
            0,
            VIRTUAL_COUNT,
            &[
                stdio_v3_record(3, 3, 1, 1, TIME | START, 1, 500, b"timed\n"),
                stdio_v3_record(3, 3, 1, 1, START, 2, 0, b"untimed\n"),
            ],
        ),
    )?;
    let timeline = build_timeline(run.path(), None)?;
    let stdio = stdio_records(&timeline);
    assert!(matches!(&stdio[0].t_origin, TOrigin::Known(time) if time.ticks == 500));
    assert_eq!(stdio[1].t_origin, TOrigin::Unknown);
    let ring = producer(&timeline, V3_STREAM);
    assert!(codes(&ring.capture_coverage).contains(&"STDIO_RING_V3_TIME_ABSENT"));

    let run = TempDir::new()?;
    fs::write(
        run.path().join("stdout-ring.bin"),
        stdio_ring_v3(
            256,
            0,
            None,
            &[
                stdio_v3_record(3, 3, 1, 1, START, 1, 0, b"kept\n"),
                stdio_v3_record(3, 3, 1, 1, TIME | START, 2, 9, b"claims a time\n"),
            ],
        ),
    )?;
    let timeline = build_timeline(run.path(), None)?;
    assert_eq!(
        stdio_records(&timeline).len(),
        1,
        "the record before is kept"
    );
    let ring = producer(&timeline, V3_STREAM);
    let invalid = ring
        .capture_coverage
        .reasons
        .iter()
        .find(|reason| reason.code == "STDIO_RING_V3_SOURCE_INVALID")
        .expect("source invalid");
    assert!(!invalid.expected_legacy);
    assert!(invalid.detail.contains("names no counter"));
    Ok(())
}

/// Fixture 8: a record whose header and payload cross the end of the buffer
/// decodes byte for byte.
#[test]
fn stdio_ring_v3_record_across_the_wrap_boundary_decodes_exactly() -> Result<()> {
    let run = TempDir::new()?;
    let wrapped: Vec<u8> = (0..30u8).collect();
    fs::write(
        run.path().join("stdout-ring.bin"),
        stdio_ring_v3(
            256,
            240,
            None,
            &[
                stdio_v3_record(4, 4, 2, 2, START, 9, 0, &wrapped),
                stdio_v3_record(4, 4, 2, 2, START, 10, 0, b"after\n"),
            ],
        ),
    )?;
    let timeline = build_timeline(run.path(), None)?;
    let stdio = stdio_records(&timeline);
    assert_eq!(stdio.len(), 2);
    assert_eq!(payload(stdio[0]), wrapped.as_slice());
    assert_eq!(payload(stdio[1]), b"after\n");
    // The header starts 16 bytes before the end of the buffer: its sink_seq
    // word and the whole payload wrap to the start.
    assert_eq!(stdio[0].source.offset, Some(64 + 240));
    assert_eq!(stdio[1].source.offset, Some(64 + (240 + 70) % 256));
    assert_eq!(
        stdio.iter().map(|record| record.seq).collect::<Vec<_>>(),
        vec![9, 10]
    );
    let ring = producer(&timeline, V3_STREAM);
    let unconsumed = ring
        .capture_coverage
        .reasons
        .iter()
        .find(|reason| reason.code == "STDIO_RING_V3_SNAPSHOT_UNCONSUMED_ONLY")
        .unwrap();
    assert!(unconsumed.detail.contains("sink_seq 9..=10"));
    Ok(())
}

/// Fixture 9: an invalid V3 header is `source_invalid` with its reason and
/// partial judgments, never a command failure; an invalid record keeps the
/// records before it; a seq gap is loss.
#[test]
fn stdio_ring_v3_invalid_source_is_partial_with_reason() -> Result<()> {
    let valid = stdio_ring_v3(
        256,
        0,
        None,
        &[stdio_v3_record(5, 5, 1, 1, START, 1, 0, b"x\n")],
    );
    let mut reserved = valid.clone();
    reserved[abi::log::STDIO_RING_RESERVED1_OFFSET_V3] = 1;
    let mut cursor = valid.clone();
    cursor[abi::log::STDIO_RING_CONS_OFFSET_V3..abi::log::STDIO_RING_CONS_OFFSET_V3 + 4]
        .copy_from_slice(&256u32.to_le_bytes());
    for (bytes, expected) in [
        (stdio_ring_v3(84, 0, None, &[]), "Capacity"),
        (reserved, "Reserved"),
        (cursor, "Cursor"),
        (valid[..100].to_vec(), "header plus capacity"),
    ] {
        let run = TempDir::new()?;
        fs::write(run.path().join("stdout-ring.bin"), bytes)?;
        let timeline = build_timeline(run.path(), None)?;
        assert!(stdio_records(&timeline).is_empty());
        let ring = producer(&timeline, V3_STREAM);
        for judgment in [&ring.capture_coverage, &ring.transport_closure] {
            assert_eq!(judgment.status, JudgmentStatus::Partial);
            assert_eq!(codes(judgment), vec!["STDIO_RING_V3_SOURCE_INVALID"]);
            assert!(!judgment.reasons[0].expected_legacy);
            assert!(judgment.reasons[0].detail.contains(expected), "{expected}");
        }
        let source = timeline
            .sources
            .iter()
            .find(|source| source["source"] == "stdout_ring")
            .unwrap();
        assert_eq!(source["status"], "invalid");
        assert_eq!(source["format"], "stdio_ring_v3");
        assert_eq!(
            timeline.run.capture_coverage.status,
            JudgmentStatus::Partial
        );
        let export = TempDir::new()?;
        export_stdio(&timeline, export.path())?;
        let gaps: Value = serde_json::from_slice(&fs::read(
            export
                .path()
                .join("stdio/unknown-pid.stdout-ring.gaps.json"),
        )?)?;
        assert_eq!(gap_kinds(&gaps), vec!["source_invalid"]);
        assert_eq!(gaps["records"], 0);
    }

    let run = TempDir::new()?;
    fs::write(
        run.path().join("stdout-ring.bin"),
        stdio_ring_v3(
            512,
            0,
            None,
            &[
                stdio_v3_record(6, 6, 1, 1, START, 1, 0, b"one\n"),
                stdio_v3_record(6, 6, 1, 1, START, 2, 0, b"two\n"),
                stdio_v3_record(6, 6, 1, 1, START, 5, 0, b"five\n"),
                stdio_v3_record(6, 6, 1, 3, START, 6, 0, b"bad stream\n"),
                stdio_v3_record(6, 6, 1, 1, START, 7, 0, b"never read\n"),
            ],
        ),
    )?;
    let timeline = build_timeline(run.path(), None)?;
    assert_eq!(
        stdio_records(&timeline)
            .iter()
            .map(|record| record.seq)
            .collect::<Vec<_>>(),
        vec![1, 2, 5]
    );
    let ring = producer(&timeline, V3_STREAM);
    let codes = codes(&ring.capture_coverage);
    assert!(codes.contains(&"STDIO_RING_V3_SEQ_GAP"));
    assert!(codes.contains(&"STDIO_RING_V3_SOURCE_INVALID"));
    for reason in &ring.capture_coverage.reasons {
        if reason.code == "STDIO_RING_V3_SEQ_GAP" {
            assert!(!reason.expected_legacy);
            assert!(reason.detail.starts_with("sink_seq 3..=4 (2 records)"));
        }
        if reason.code == "STDIO_RING_V3_SOURCE_INVALID" {
            assert!(reason.detail.contains("Stream"));
        }
    }
    let export = TempDir::new()?;
    export_stdio(&timeline, export.path())?;
    assert_eq!(
        fs::read(export.path().join("stdio/6.out.log"))?,
        b"one\ntwo\nfive\n"
    );
    let gaps: Value = serde_json::from_slice(&fs::read(export.path().join("stdio/6.gaps.json"))?)?;
    let gap = gaps["gaps"]
        .as_array()
        .unwrap()
        .iter()
        .find(|gap| gap["kind"] == "seq_gap")
        .expect("seq gap");
    assert_eq!(gap["sink_seq_first"], 3);
    assert_eq!(gap["sink_seq_last"], 4);
    assert_eq!(gap["loss"], true);
    assert!(gap_kinds(&gaps).contains(&"source_invalid"));
    Ok(())
}

/// Fixture 10: V2 and V3 snapshots in one run are told apart by magic alone;
/// an unknown magic is an invalid V2 source naming both formats; two V3
/// streams of one tgid refuse to share an export name.
#[test]
fn stdio_ring_v2_and_v3_snapshots_are_told_apart_by_magic() -> Result<()> {
    let run = TempDir::new()?;
    fs::write(
        run.path().join("stdout-ring-a.bin"),
        stdout_ring(64, 0, &[b"legacy\n".as_slice()], 0),
    )?;
    fs::write(
        run.path().join("stdout-ring-b.bin"),
        stdio_ring_v3(
            256,
            0,
            None,
            &[stdio_v3_record(9, 9, 1, 1, START, 1, 0, b"new\n")],
        ),
    )?;
    fs::write(run.path().join("stdout-ring-c.bin"), [0u8; 128])?;
    let timeline = build_timeline(run.path(), None)?;
    let formats: Vec<(&str, &str)> = timeline
        .sources
        .iter()
        .filter(|source| source["source"] == "stdout_ring")
        .map(|source| {
            (
                source["path"].as_str().unwrap(),
                source["format"].as_str().unwrap_or("none"),
            )
        })
        .collect();
    assert_eq!(
        formats,
        vec![
            ("stdout-ring-a.bin", "stdout_ring_v2"),
            ("stdout-ring-b.bin", "stdio_ring_v3"),
            ("stdout-ring-c.bin", "none"),
        ]
    );
    let legacy = producer(&timeline, "stdio:stdout-ring-a.bin");
    assert_eq!(legacy.producer, "Linux{pid=unknown,fd=unknown}");
    assert!(codes(&legacy.capture_coverage).contains(&"STDOUT_RING_V2_NO_SOURCE_FD"));
    let current = producer(&timeline, "stdio:unknown/unknown/unknown@stdout-ring-b.bin");
    assert_eq!(current.producer, "Linux{pid=9,fd=1}");
    assert!(
        !codes(&current.capture_coverage)
            .iter()
            .any(|code| code.contains("FD"))
    );
    let unknown = producer(&timeline, "stdio:stdout-ring-c.bin");
    assert_eq!(
        codes(&unknown.capture_coverage),
        vec!["STDOUT_RING_HEADER_INVALID"]
    );
    assert!(
        unknown.capture_coverage.reasons[0]
            .detail
            .contains("not stdio ring V3 (KSO3) either")
    );
    let export = TempDir::new()?;
    export_stdio(&timeline, export.path())?;
    let stdio_dir = export.path().join("stdio");
    assert_eq!(
        fs::read(stdio_dir.join("unknown-pid.stdout-ring-a.unknown.log"))?,
        b"legacy\n"
    );
    assert_eq!(fs::read(stdio_dir.join("9.out.log"))?, b"new\n");
    assert!(
        stdio_dir
            .join("unknown-pid.stdout-ring-a.gaps.json")
            .exists()
    );
    assert!(stdio_dir.join("9.gaps.json").exists());

    fs::write(
        run.path().join("stdout-ring-d.bin"),
        stdio_ring_v3(
            256,
            0,
            None,
            &[stdio_v3_record(9, 9, 1, 1, START, 1, 0, b"other sink\n")],
        ),
    )?;
    let timeline = build_timeline(run.path(), None)?;
    let export = TempDir::new()?;
    let error = export_stdio(&timeline, export.path())
        .err()
        .expect("name conflict");
    assert!(
        error
            .to_string()
            .contains("OBSERVE_EXPORT_STDIO_NAME_CONFLICT")
    );
    assert!(
        !export.path().join("stdio").exists(),
        "nothing is written on a conflict"
    );
    Ok(())
}
