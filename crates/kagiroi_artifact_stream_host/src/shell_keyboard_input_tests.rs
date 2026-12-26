use super::*;
use abi::klog2::{
    ArtifactStreamControlPageSlotV1, KlogAppEffectEdge, KlogProducerKind, KlogShellCommandEdge,
    KlogWaylandEdge,
};
use libos_common::trace::klog2::{KlogAlignedBuffer, KlogRing};

const STREAM: TraceId128 = TraceId128([7; 16]);
const OTHER_STREAM: TraceId128 = TraceId128([9; 16]);

#[derive(Clone, Debug)]
enum Ev {
    RootGraphics(abi::klog2::KlogRootGraphicsDisplayInfoV1, u32, u64),
    ShellReady,
    InputReady,
    Command {
        line_seq: u64,
        line: String,
        tokens: u16,
    },
    Effect {
        effect: u32,
        status: u32,
        parent: u32,
        lines: u32,
    },
    Editor(abi::klog2::KlogShellLineEditorV1),
    Pointer(abi::klog2::KlogShellPointerV1),
    Loss,
}

fn command(line_seq: u64, line: &str) -> Ev {
    Ev::Command {
        line_seq,
        line: line.to_string(),
        tokens: line.split(' ').count() as u16,
    }
}

/// The shell's own per-command effect; never the driver's stop report.
const SHELL_EFFECT: Ev = Ev::Effect {
    effect: 7,
    status: 0,
    parent: 0,
    lines: 0,
};

fn stop_report(status: u32) -> Ev {
    Ev::Effect {
        effect: if status == STOP_COMPLETE_STATUS {
            STOP_RETIRED_EFFECT
        } else {
            STOP_BLOCKED_EFFECT
        },
        status,
        parent: libos_common::spawn_policy::ORCHESTRATOROS_PID,
        lines: 2,
    }
}

/// Shell counters while the program runs: dispatch `line_seq` of the first
/// program line and the Enter-submit count before it.
const FIRST_DISPATCH: u64 = 5;
const SUBMITS_BEFORE: u64 = 0;

#[allow(clippy::too_many_arguments)]
fn editor(
    seq: u64,
    transition: u8,
    submits: u64,
    dispatch: u64,
    history: u32,
    line: &str,
    cursor: u32,
    query: &str,
) -> Ev {
    Ev::Editor(abi::klog2::KlogShellLineEditorV1 {
        editor_seq: seq,
        submit_seq: SUBMITS_BEFORE + submits,
        dispatch_seq: dispatch,
        line_hash: initial_export_shell_command_hash(line),
        query_hash: initial_export_shell_command_hash(query),
        line_len: line.chars().count() as u32,
        cursor,
        query_len: query.chars().count() as u32,
        history_len: history,
        transition,
        mode: abi::klog2::SHELL_LINE_EDITOR_MODE_REVERSE_SEARCH,
        flags: abi::klog2::SHELL_LINE_EDITOR_FLAG_MATCH,
        version: abi::klog2::SHELL_LINE_EDITOR_VERSION_V1,
        reserved: 0,
    })
}

const GEOMETRY: EditRowGeometryV1 = EditRowGeometryV1 {
    row_x: 48,
    row_y: 600,
    cell_w: 8,
    cell_h: 16,
};
const MOV: u8 = abi::klog2::SHELL_POINTER_TRANSITION_MOVED;
const PRE: u8 = abi::klog2::SHELL_POINTER_TRANSITION_PRESSED;
const DRG: u8 = abi::klog2::SHELL_POINTER_TRANSITION_DRAGGED;
const REL: u8 = abi::klog2::SHELL_POINTER_TRANSITION_RELEASED;
const ON: u8 = abi::klog2::SHELL_POINTER_FLAG_ON_EDIT_ROW;
const SELN: u8 = abi::klog2::SHELL_POINTER_FLAG_SELECTION;
const COPY: u8 = abi::klog2::SHELL_POINTER_FLAG_COPIED;

/// A pointer observation on the drag line (`echo drag9`).
#[allow(clippy::too_many_arguments)]
fn pointer(
    seq: u64,
    transition: u8,
    x: u32,
    y: u32,
    buttons: u8,
    flags: u8,
    line_len: u16,
    cursor: u16,
    selection: Option<(u16, u16)>,
) -> Ev {
    let (lo, hi) = selection.unwrap_or((cursor, cursor));
    let text: String = "echo drag9"
        .chars()
        .skip(lo as usize)
        .take((hi - lo) as usize)
        .collect();
    Ev::Pointer(abi::klog2::KlogShellPointerV1 {
        pointer_seq: seq,
        line_hash: initial_export_shell_command_hash("echo drag9"),
        selection_hash: initial_export_shell_command_hash(&text),
        pointer_x: x,
        pointer_y: y,
        row_x: GEOMETRY.row_x,
        row_y: GEOMETRY.row_y,
        cell_w: GEOMETRY.cell_w,
        cell_h: GEOMETRY.cell_h,
        line_len,
        cursor,
        selection_lo: lo,
        selection_hi: hi,
        buttons,
        transition,
        flags,
        version: abi::klog2::SHELL_POINTER_VERSION_V1,
        reserved: 0,
    })
}

const ACT: u8 = abi::klog2::SHELL_LINE_EDITOR_TRANSITION_ACTIVATED;
const UPD: u8 = abi::klog2::SHELL_LINE_EDITOR_TRANSITION_UPDATED;
const SEL: u8 = abi::klog2::SHELL_LINE_EDITOR_TRANSITION_SELECTED;
const CAN: u8 = abi::klog2::SHELL_LINE_EDITOR_TRANSITION_CANCELLED;

/// Chunk index of each step's completing event (chunk 0 is readiness).
fn chunk_of(step_id: &str) -> usize {
    1 + PROGRAM_V2.iter().position(|s| s.id == step_id).unwrap()
}

/// Index of the chunk that carries the `poweroff` line and the stop report.
const STOP_CHUNK: usize = PROGRAM_V2.len();

/// The guest the program expects: readiness, one completing event per step,
/// the line editor's own observations of both searches, and the driver's
/// complete stop report after the last line.
fn positive() -> Vec<Vec<Ev>> {
    let d = FIRST_DISPATCH;
    let mut chunks = vec![vec![Ev::ShellReady, Ev::InputReady]];
    for (index, line) in ["echo kbd1", "echo kbd2", "echo KBD3", "echo kbd4"]
        .iter()
        .enumerate()
    {
        chunks.push(vec![command(d + index as u64, line), SHELL_EFFECT]);
    }
    let last = d + 3;
    // h1: Ctrl-R on the empty line.
    chunks.push(vec![editor(1, ACT, 4, last, 4, "", 0, "")]);
    // h2: the empty query previews the newest line, then the typed query.
    chunks.push(vec![
        editor(2, UPD, 4, last, 4, "echo kbd4", 9, ""),
        editor(3, UPD, 4, last, 4, "echo kbd4", 9, "d"),
        editor(4, UPD, 4, last, 4, "echo kbd2", 9, "d2"),
    ]);
    // h3: Enter selects; nothing is dispatched.
    chunks.push(vec![editor(5, SEL, 4, last, 4, "echo kbd2", 9, "d2")]);
    // h4: the selected line, edited, is the next dispatch.
    chunks.push(vec![command(last + 1, "echo kbd2 x")]);
    // h5: a draft with the cursor moved left, then Ctrl-R.
    chunks.push(vec![editor(6, ACT, 5, last + 1, 5, "echo kb5", 7, "")]);
    chunks.push(vec![
        editor(7, UPD, 5, last + 1, 5, "echo kbd2 x", 11, ""),
        editor(8, UPD, 5, last + 1, 5, "echo kbd1", 9, "d1"),
    ]);
    // h7: Escape restores the draft and its cursor.
    chunks.push(vec![editor(9, CAN, 5, last + 1, 5, "echo kb5", 7, "d1")]);
    // h8: a key typed at the restored cursor.
    chunks.push(vec![command(last + 2, "echo kbd5")]);
    // d1..d5: the pointer homes, moves onto cell 5, presses, drags to cell 9
    // and releases; d6 types at the cursor the pointer left.
    let (x5, y) = GEOMETRY.cell_centre(5);
    let (x9, _) = GEOMETRY.cell_centre(9);
    chunks.push(vec![pointer(1, MOV, 0, 0, 0, 0, 10, 10, None)]);
    chunks.push(vec![pointer(2, MOV, x5, y, 0, ON, 10, 10, None)]);
    chunks.push(vec![pointer(
        3,
        PRE,
        x5,
        y,
        1,
        ON | SELN,
        10,
        5,
        Some((5, 5)),
    )]);
    chunks.push(vec![pointer(
        4,
        DRG,
        x9,
        y,
        1,
        ON | SELN,
        10,
        9,
        Some((5, 9)),
    )]);
    chunks.push(vec![pointer(
        5,
        REL,
        x9,
        y,
        0,
        ON | SELN | COPY,
        10,
        9,
        Some((5, 9)),
    )]);
    chunks.push(vec![command(last + 3, "echo dragx9")]);
    chunks.push(vec![
        command(last + 4, "poweroff"),
        stop_report(STOP_COMPLETE_STATUS),
    ]);
    assert_eq!(chunks.len(), PROGRAM_V2.len() + 1);
    chunks
}

fn encode(chunks: &[Vec<Ev>], stream: TraceId128, producer: ActorId) -> Vec<Vec<u8>> {
    let mut backing = KlogAlignedBuffer::<4096>::zeroed();
    let mut frozen = vec![0u8; 4096 * 8];
    let kind = if producer == ActorId::DisplayOS {
        KlogProducerKind::DisplayOS
    } else {
        KlogProducerKind::DiagnosticsOS
    };
    let actor = producer as u32;
    let mut ring = KlogRing::init_v2_with_frozen_chunks(
        backing.as_mut_slice(),
        &mut frozen,
        4096,
        actor,
        kind,
        0,
    )
    .unwrap();
    let mut out = Vec::new();
    for (index, chunk) in chunks.iter().enumerate() {
        for ev in chunk {
            match ev {
                Ev::RootGraphics(record, subject, correlation) => {
                    ring.emit_pod(
                        KlogEventId::RootGraphicsDisplayInfoObserved as u32,
                        actor,
                        *subject,
                        *correlation,
                        record.generation,
                        record,
                    )
                    .unwrap();
                }
                Ev::ShellReady => ring
                    .emit_pod(
                        KlogEventId::ShellReady as u32,
                        actor,
                        0,
                        0,
                        1,
                        &KlogWaylandEdge::default(),
                    )
                    .unwrap(),
                Ev::InputReady => ring
                    .emit_pod(
                        KlogEventId::InputDeviceReady as u32,
                        actor,
                        2,
                        0,
                        0,
                        &KlogWaylandEdge {
                            object_id: 2,
                            level: 1,
                            flags: abi::input::INPUT_KIND_POINTER,
                            ..KlogWaylandEdge::default()
                        },
                    )
                    .unwrap(),
                Ev::Command {
                    line_seq,
                    line,
                    tokens,
                } => ring
                    .emit_pod(
                        KlogEventId::ShellCommandParsed as u32,
                        actor,
                        0,
                        *line_seq,
                        initial_export_shell_command_hash(line),
                        &KlogShellCommandEdge {
                            line_seq: *line_seq,
                            command_hash: initial_export_shell_command_hash(line),
                            command_len: line.chars().count() as u32,
                            token_count: *tokens,
                            source: 1,
                            flags: 0,
                        },
                    )
                    .unwrap(),
                Ev::Effect {
                    effect,
                    status,
                    parent,
                    lines,
                } => ring
                    .emit_pod(
                        KlogEventId::AppEffectObserved as u32,
                        actor,
                        *parent,
                        0,
                        u64::from(*effect),
                        &KlogAppEffectEdge {
                            line_seq: 0,
                            effect_code: *effect,
                            status_code: *status,
                            target_entity_id: *parent,
                            flags: *lines,
                        },
                    )
                    .unwrap(),
                Ev::Editor(payload) => ring
                    .emit_pod(
                        KlogEventId::ShellLineEditorObserved as u32,
                        actor,
                        0,
                        payload.editor_seq,
                        u64::from(payload.transition),
                        payload,
                    )
                    .unwrap(),
                Ev::Pointer(payload) => ring
                    .emit_pod(
                        KlogEventId::ShellPointerObserved as u32,
                        actor,
                        0,
                        payload.pointer_seq,
                        u64::from(payload.transition),
                        payload,
                    )
                    .unwrap(),
                Ev::Loss => ring
                    .emit_pod(
                        KlogEventId::TraceLoss as u32,
                        actor,
                        0,
                        0,
                        0,
                        &abi::klog2::KlogTraceLoss::default(),
                    )
                    .unwrap(),
            }
        }
        let slot = ring.freeze_current_chunk_for_artifact_snapshot().unwrap();
        out.push(
            ring.frozen_chunk_bytes(slot.slot_index as usize)
                .unwrap()
                .to_vec(),
        );
        let frame = ring
            .artifact_publish_frame(stream, actor, slot.chunk_seq)
            .unwrap();
        ring.artifact_accept_host_ack(
            ArtifactAckV1 {
                stream_id: stream,
                producer_id: actor,
                chunk_seq: slot.chunk_seq,
                committed_offset: frame.total_len,
                payload_digest: frame.payload_digest,
                host_commit_seq: index as u64 + 1,
            },
            stream,
            actor,
        )
        .unwrap();
    }
    out
}

fn status(seq: u64) -> ArtifactStreamControlPageV1 {
    let mut status = ArtifactStreamControlPageV1 {
        header: Default::default(),
        static_body: Default::default(),
        dynamic_body: Default::default(),
        slots: [ArtifactStreamControlPageSlotV1::ZERO; 8],
        reserved: [0; 3008],
    };
    status.header.publication_seq = (seq + 1) * 2;
    status.dynamic_body.last_host_commit_seq = seq + 1;
    status
}

fn ack_on(window: &mut ShellKeyboardInputWindowV1, seq: u64, stream: TraceId128) -> Result<bool> {
    window.observe_ack(
        &ArtifactAckV1 {
            stream_id: stream,
            producer_id: ActorId::DisplayOS as u32,
            chunk_seq: seq,
            host_commit_seq: seq + 1,
            ..Default::default()
        },
        seq,
        (seq + 1) * 96,
        (seq + 1) * 96,
        &status(seq),
    )
}

/// Live-like driver: each chunk is observed and ACKed, then the next step may
/// be released. Returns the released step indices in order.
fn drive(raw: &[Vec<u8>]) -> Result<(ShellKeyboardInputWindowV1, Vec<usize>)> {
    let mut window = ShellKeyboardInputWindowV1::new();
    window.set_stream(STREAM);
    let mut released = Vec::new();
    for (seq, bytes) in raw.iter().enumerate() {
        window.observe_chunk(bytes, seq as u64)?;
        let complete = ack_on(&mut window, seq as u64, STREAM)?;
        if let Some(input) = window.input_step_to_send() {
            released.push(input.step);
        }
        ensure!(!complete || seq + 1 == raw.len(), "TEST_COMPLETED_EARLY");
    }
    Ok((window, released))
}

fn report_of(window: &ShellKeyboardInputWindowV1) -> Value {
    window.verdict_json().unwrap()
}

fn err(chunks: &[Vec<Ev>]) -> String {
    match drive(&encode(chunks, STREAM, ActorId::DisplayOS)) {
        Ok((window, _)) if window.complete() => panic!("mutated stream unexpectedly passed"),
        Ok((window, _)) => format!("INCOMPLETE {:?}", window.failure),
        Err(error) => format!("{error:#}"),
    }
}

#[test]
fn every_step_is_released_only_after_the_previous_completion_is_acknowledged() {
    let raw = encode(&positive(), STREAM, ActorId::DisplayOS);
    let (window, released) = drive(&raw).unwrap();
    assert!(window.complete(), "{:?}", window.failure);
    assert_eq!(released, (0..PROGRAM_V2.len()).collect::<Vec<_>>());
    let report = window.verdict_json().unwrap();
    assert_eq!(report["verdict"], "pass");
    assert_eq!(report["acceptance_eligible"], false);
    assert_eq!(report["release_proof"], false);
    assert_eq!(report["direct_merge"], false);
    for step in PROGRAM_V2 {
        assert_eq!(
            report["criteria"][step.criterion]["verdict"], "pass",
            "{}",
            step.criterion
        );
    }
    let stop = &report["criteria"]["device_stop_and_parent_completion"]["steps"][0]["evidence"];
    assert_eq!(
        stop[1]["input_retired"]["status_code"],
        STOP_COMPLETE_STATUS
    );
    // Selection and cancel evidence carry the cross-step facts.
    let not_executed =
        &report["criteria"]["search_select_does_not_execute"]["steps"][0]["evidence"];
    assert_eq!(not_executed[0]["unchanged_since_activation"], true);
    assert_eq!(not_executed[1]["edited_after_select"], true);
    let restored =
        &report["criteria"]["search_cancel_restores_line_and_cursor"]["steps"][0]["evidence"];
    assert_eq!(restored[0]["restored_cursor"], DRAFT_CURSOR);
    assert_eq!(restored[1]["inserted_at_restored_cursor"], DRAFT_CURSOR);
    assert_eq!(report["durable_chunk_count"], raw.len());

    // A chunk that is observed but not yet ACKed releases nothing.
    let mut window = ShellKeyboardInputWindowV1::new();
    window.set_stream(STREAM);
    window.observe_chunk(&raw[0], 0).unwrap();
    assert_eq!(window.input_step_to_send(), None);
    ack_on(&mut window, 0, STREAM).unwrap();
    assert_eq!(window.input_step_to_send().map(|input| input.step), Some(0));
    // One step at a time: nothing more until its completion arrives.
    assert_eq!(window.input_step_to_send(), None);
}

#[test]
fn a_line_that_kept_or_lost_a_key_fails_the_run() {
    // Ctrl-U not applied: the junk and a literal `u` stay in the line.
    let mut chunks = positive();
    chunks[2] = vec![Ev::Command {
        line_seq: FIRST_DISPATCH + 1,
        line: "zzzzuecho kbd2".to_string(),
        tokens: 2,
    }];
    assert!(err(&chunks).contains("SHELL_KEYBOARD_INPUT_COMMAND_MISMATCH"));
    // Shift not applied, or not released before the digit.
    for wrong in ["echo kbd3", "echo KBD#"] {
        let mut chunks = positive();
        chunks[3] = vec![command(FIRST_DISPATCH + 2, wrong)];
        assert!(err(&chunks).contains("SHELL_KEYBOARD_INPUT_COMMAND_MISMATCH"));
    }
    // Backspace or Left not applied.
    for wrong in ["echo kb4xd", "echo kb4d"] {
        let mut chunks = positive();
        chunks[4] = vec![command(FIRST_DISPATCH + 3, wrong)];
        assert!(err(&chunks).contains("SHELL_KEYBOARD_INPUT_COMMAND_MISMATCH"));
    }
    // Right line, wrong token count.
    let mut chunks = positive();
    chunks[1] = vec![Ev::Command {
        line_seq: FIRST_DISPATCH,
        line: "echo kbd1".to_string(),
        tokens: 3,
    }];
    assert!(err(&chunks).contains("SHELL_KEYBOARD_INPUT_COMMAND_MISMATCH"));
}

#[test]
fn loss_foreign_producer_and_wrong_ack_progress_fail_closed() {
    let mut chunks = positive();
    chunks[2].insert(0, Ev::Loss);
    // The chunk parser already refuses a chunk that records loss.
    assert!(err(&chunks).contains("INITIAL_EXPORT_RUNTIME_CHUNK_INVALID"));

    // The same records from another producer are not the shell's.
    let foreign = encode(&positive(), STREAM, ActorId::DiagnosticsOS);
    let error = drive(&foreign).map(drop).unwrap_err();
    assert!(format!("{error:#}").contains("SHELL_KEYBOARD_INPUT_PRODUCER_INVALID"));

    let raw = encode(&positive(), STREAM, ActorId::DisplayOS);
    // A chunk observed twice without its ACK.
    let mut window = ShellKeyboardInputWindowV1::new();
    window.set_stream(STREAM);
    window.observe_chunk(&raw[0], 0).unwrap();
    assert!(window.observe_chunk(&raw[1], 1).is_err());
    assert!(window.observe_chunk(&raw[1], 1).is_err(), "sticky");
    // An ACK of another stream, and an ACK out of order.
    let mut window = ShellKeyboardInputWindowV1::new();
    window.set_stream(STREAM);
    window.observe_chunk(&raw[0], 0).unwrap();
    assert!(ack_on(&mut window, 0, OTHER_STREAM).is_err());
    let mut window = ShellKeyboardInputWindowV1::new();
    window.set_stream(STREAM);
    window.observe_chunk(&raw[0], 0).unwrap();
    assert!(ack_on(&mut window, 1, STREAM).is_err());
    // Chunks out of order.
    let mut window = ShellKeyboardInputWindowV1::new();
    window.set_stream(STREAM);
    assert!(window.observe_chunk(&raw[1], 1).is_err());
    // No stream bound.
    let mut window = ShellKeyboardInputWindowV1::new();
    assert!(window.observe_chunk(&raw[0], 0).is_err());
}

#[test]
fn an_incomplete_program_never_reports_a_passing_criterion() {
    let mut chunks = positive();
    chunks.truncate(chunk_of("h3_enter_selects_candidate") + 1);
    let (window, released) = drive(&encode(&chunks, STREAM, ActorId::DisplayOS)).unwrap();
    assert_eq!(released.len(), chunk_of("h3_enter_selects_candidate") + 1);
    assert!(!window.complete());
    let report = window.verdict_json().unwrap();
    assert_eq!(report["verdict"], "fail");
    for step in PROGRAM_V2 {
        assert_eq!(report["criteria"][step.criterion]["verdict"], "fail");
    }
}

#[test]
fn the_poweroff_step_completes_only_with_the_drivers_complete_stop_report() {
    // The line alone is not the stop.
    let mut chunks = positive();
    chunks[STOP_CHUNK].truncate(1);
    let (window, released) = drive(&encode(&chunks, STREAM, ActorId::DisplayOS)).unwrap();
    assert_eq!(released.len(), PROGRAM_V2.len());
    assert!(!window.complete());
    let report = report_of(&window);
    assert_eq!(report["verdict"], "fail");
    assert_eq!(report["milestones"]["awaiting_stop_report"], true);
    assert_eq!(
        report["criteria"]["device_stop_and_parent_completion"]["verdict"],
        "fail"
    );

    // The report may arrive in a later chunk than the line.
    let mut chunks = positive();
    let report = chunks[STOP_CHUNK].pop().unwrap();
    chunks.push(vec![report]);
    let (window, _) = drive(&encode(&chunks, STREAM, ActorId::DisplayOS)).unwrap();
    assert!(window.complete());

    // Every observation is required: one missing bit is a blocked stop.
    for bit in 0..10 {
        let mut chunks = positive();
        chunks[STOP_CHUNK][1] = stop_report(STOP_COMPLETE_STATUS & !(1 << bit));
        assert!(
            err(&chunks).contains("SHELL_KEYBOARD_INPUT_STOP_INCOMPLETE"),
            "bit {bit}"
        );
    }
    // A complete status under the blocked code, another parent, or a line
    // count the standard PCI input set cannot have.
    let complete = STOP_COMPLETE_STATUS;
    let parent = libos_common::spawn_policy::ORCHESTRATOROS_PID;
    for (effect, parent, lines) in [
        (STOP_BLOCKED_EFFECT, parent, 2),
        (STOP_RETIRED_EFFECT, parent + 1, 2),
        (STOP_RETIRED_EFFECT, 0, 2),
        (STOP_RETIRED_EFFECT, parent, 0),
        (STOP_RETIRED_EFFECT, parent, 3),
    ] {
        let mut chunks = positive();
        chunks[STOP_CHUNK][1] = Ev::Effect {
            effect,
            status: complete,
            parent,
            lines,
        };
        assert!(err(&chunks).contains("SHELL_KEYBOARD_INPUT_STOP_INCOMPLETE"));
    }
}

#[test]
fn root_graphics_requires_the_root_response_from_the_same_acknowledged_raw_chunk() {
    use abi::klog2::KlogRootGraphicsDisplayInfoV1 as Observation;
    use abi::proof::Digest256;
    let record = Observation {
        generation: 1,
        identity: Digest256([11; 32]),
        nonce: 5,
        backend_incarnation: 2,
        endpoint: root_graphics_window::ROOT_GRAPHICS_ENDPOINT,
        endpoint_resource: 7,
        endpoint_generation: 9,
        mapping_generation: 4,
        address_incarnation: 13,
        enabled_scanouts: 1,
        response_digest: Digest256([17; 32]),
        activation_commit_digest: Digest256([21; 32]),
    };
    let root = libos_common::spawn_policy::ORCHESTRATOROS_PID;
    let run = |extra: Vec<Ev>, actor| -> Result<_> {
        let mut chunks = positive();
        chunks[STOP_CHUNK].splice(1..1, extra);
        let raw = encode(&chunks, STREAM, actor);
        let mut window = RootGraphicsWindow::default();
        window.set_stream(STREAM);
        for (i, bytes) in raw.iter().enumerate() {
            let seq = i as u64;
            window.observe_chunk(bytes, seq)?;
            let hash = libos_common::trace::klog2::artifact_chunk_payload_digest(bytes);
            window.observe_ack(
                &ArtifactAckV1 {
                    stream_id: STREAM,
                    producer_id: actor as u32,
                    chunk_seq: seq,
                    host_commit_seq: seq + 1,
                    committed_offset: bytes.len() as u32,
                    payload_digest: Digest256(hash),
                },
                seq,
                (seq + 1) * 4096,
                (seq + 1) * 4096,
                &status(seq),
            )?;
            assert!(window.input_step_to_send().is_none());
        }
        Ok((window, raw))
    };
    let good = Ev::RootGraphics(record, root, record.nonce);
    let (window, raw) = run(vec![good.clone()], ActorId::DisplayOS).unwrap();
    assert!(window.complete());
    let descriptor = ArtifactStreamDescriptorV1 {
        stream_id: STREAM,
        producer_id: ActorId::DisplayOS as u32,
        ..Default::default()
    };
    let report = window.report(&descriptor, Value::Null);
    verify_root_graphics_chunk(&report, &raw[STOP_CHUNK]).unwrap();
    assert!(verify_root_graphics_chunk(&report, &raw[0]).is_err());
    let mut altered = report.clone();
    altered["root_graphics"]["nonce"] = json!(record.nonce + 1);
    assert!(verify_root_graphics_chunk(&altered, &raw[STOP_CHUNK]).is_err());
    altered = report;
    altered["chunks"][STOP_CHUNK]["payload_digest"] = Value::Null;
    assert!(verify_root_graphics_chunk(&altered, &raw[STOP_CHUNK]).is_err());
    assert!(!run(vec![], ActorId::DisplayOS).unwrap().0.complete());
    for foreign in [
        vec![Ev::RootGraphics(record, root + 1, record.nonce)],
        vec![Ev::RootGraphics(record, root, record.nonce + 1)],
        vec![Ev::RootGraphics(
            Observation {
                endpoint: 24,
                ..record
            },
            root,
            record.nonce,
        )],
        vec![Ev::RootGraphics(
            Observation {
                response_digest: Digest256::zero(),
                ..record
            },
            root,
            record.nonce,
        )],
        vec![good.clone(), good.clone()],
    ] {
        assert!(run(foreign, ActorId::DisplayOS).is_err());
    }
    assert!(run(vec![good], ActorId::DiagnosticsOS).is_err());
}

#[test]
fn no_key_is_released_before_shell_and_input_readiness() {
    for readiness in [vec![Ev::ShellReady], vec![Ev::InputReady]] {
        let mut chunks = positive();
        chunks[0] = readiness;
        chunks.truncate(1);
        let (window, released) = drive(&encode(&chunks, STREAM, ActorId::DisplayOS)).unwrap();
        assert!(released.is_empty());
        assert!(!window.complete());
        assert_eq!(window.verdict_json().unwrap()["verdict"], "fail");
    }
}
