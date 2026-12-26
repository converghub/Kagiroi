//! Fixed DisplayOS shell keyboard program and its fail-closed verifier over
//! the Display initial-export KLog2 stream.
//!
//! The program types through the guest's ordinary keyboard: the IOMMU-bound
//! PCI virtio keyboard of the standard build, delivered by the normal decoder
//! and ring to the shell. The key program, its QMP key batches and every
//! expectation are fixed in this source; a caller supplies no key, QMP text
//! or expectation. Each step is released only after the durable, host-ACKed
//! and guest-consumed chunk that carries the structured guest event
//! confirming the previous step.
//!
//! `ShellCommandParsed` shows that a typed line reached the shell's parser
//! with exactly the expected content. It does not show what the command did.
//! `ShellLineEditorObserved` shows the shell line editor's reverse history
//! search (Ctrl-R) at each edit boundary, projected from the shell's own line
//! buffer: start, query and preview, Enter selection without dispatch, and
//! Escape restoring the edit line and cursor.
//!
//! The last step types `poweroff`. Its line is followed by the driver's own
//! stop report (DisplayOS `BoundInputRetirementReportV1`), which must carry
//! every observation: both devices reset with their queues stopped and bus
//! mastering off, the interrupt lines returned, both DMA registrations
//! removed, and the parent's completion observed. The report is what the
//! guest's stop path observed; the host adds no observation of its own.
//! The driver's input-path observations ("IN" 3..=5) are recorded as
//! diagnostics; a device the driver disabled before `poweroff` fails the run.
//! Results stay local diagnostics: `acceptance_eligible=false`,
//! `release_proof=false`, `direct_merge=false`.
use crate::initial_export_stream::{
    InitialExportOperationWindow, initial_export_shell_command_hash,
    parse_single_runtime_chunk_events, validate_runtime_chunk_event_sequence,
};
use abi::klog2::{
    ActorId, ArtifactAckV1, ArtifactStreamControlPageV1, ArtifactStreamDescriptorV1, EventClass,
    KlogEventId, SHELL_LINE_EDITOR_FLAG_LINE_REDACTED, SHELL_LINE_EDITOR_FLAG_MATCH,
    SHELL_LINE_EDITOR_FLAG_SYNTHETIC_BUILD, SHELL_LINE_EDITOR_FLAGS_KNOWN,
    SHELL_LINE_EDITOR_MODE_REVERSE_SEARCH, SHELL_LINE_EDITOR_TRANSITION_ACTIVATED,
    SHELL_LINE_EDITOR_TRANSITION_CANCELLED, SHELL_LINE_EDITOR_TRANSITION_SELECTED,
    SHELL_LINE_EDITOR_TRANSITION_UPDATED, SHELL_LINE_EDITOR_VERSION_V1, SHELL_POINTER_FLAG_COPIED,
    SHELL_POINTER_FLAG_LINE_REDACTED, SHELL_POINTER_FLAG_ON_EDIT_ROW, SHELL_POINTER_FLAG_SELECTION,
    SHELL_POINTER_FLAG_SYNTHETIC_BUILD, SHELL_POINTER_FLAGS_KNOWN, SHELL_POINTER_NO_ROW,
    SHELL_POINTER_TRANSITION_DRAGGED, SHELL_POINTER_TRANSITION_MOVED,
    SHELL_POINTER_TRANSITION_PRESSED, SHELL_POINTER_TRANSITION_RELEASED, SHELL_POINTER_VERSION_V1,
};
use abi::proof::TraceId128;
use anyhow::{Context, Result, bail, ensure};
use kagiroi_proof::runtime_chunk::RuntimeEvent;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

pub const SCHEMA: &str = "kagiroi.displayos.shell_keyboard_input_live.v3";
pub const PROGRAM_ID: &str = "kagiroi.displayos.shell_keyboard_input_program.v3";
pub const OPERATION_KIND: &str = "fixed_shell_keyboard_input";
#[path = "root_graphics_window.rs"]
mod root_graphics_window;
pub use root_graphics_window::{
    ROOT_GRAPHICS_CAPTURE_MODE, ROOT_GRAPHICS_SCHEMA, RootGraphicsWindow, root_graphics_device,
    root_graphics_operation, verify_root_graphics_chunk,
};
pub const CAPTURE_MODE: &str = "fixed_shell_keyboard_input";
pub const WINDOW_NAME: &str = "shell_keyboard_input";
pub const RUN_PREFIX: &str = "keyboard-input";
/// The keyboard the program types on, as the standard PCI input set names it.
pub const KEYBOARD: &str = "virtio-keyboard-pci behind virtio-iommu-pci (standard PCI input set)";
/// The standard PCI input set as QEMU arguments: the virtio IOMMU at 02.0
/// with its two fw_cfg switches, the keyboard at 03.0 and the relative mouse
/// at 04.0, both modern and behind the IOMMU. xtask's run and the contained
/// input VM worker append exactly these arguments and nothing else for input,
/// so the two cannot drift apart.
pub const PCI_INPUT_QEMU_ARGS_V1: [&str; 10] = [
    "-device",
    "virtio-iommu-pci,addr=0x2,boot-bypass=off,granule=4k",
    "-fw_cfg",
    "name=opt/kagiroi/iommu_on,string=1",
    "-fw_cfg",
    "name=opt/kagiroi/iommu_backend_virtio,string=1",
    "-device",
    "virtio-keyboard-pci,id=virtio-kbd0,addr=0x3,iommu_platform=on,disable-legacy=on",
    "-device",
    "virtio-mouse-pci,id=virtio-mouse0,addr=0x4,iommu_platform=on,disable-legacy=on",
];
const MAX_CHUNKS: usize = 4096;
const SHELL_COMMAND_PAYLOAD_LEN: usize = 24;
const APP_EFFECT_PAYLOAD_LEN: usize = 24;
const LINE_EDITOR_PAYLOAD_LEN: usize = 64;
const POINTER_PAYLOAD_LEN: usize = 64;
/// The shell's history bound (`HIST_MAX`); a full history stops growing.
const HISTORY_LIMIT: u32 = 512;
/// DisplayOS's stop report codes ("IN" 1 completed, "IN" 2 blocked) and the
/// status of a completed stop. Status bits: 0..=2 device 0 reset confirmed,
/// queue stopped, bus master off; 3..=5 the same for device 1; 6 interrupt
/// lines returned; 7..=8 DMA registration of device 0 / 1 removed; 9 the
/// parent's completion observed. The host decodes this layout on its own.
pub const STOP_RETIRED_EFFECT: u32 = 0x494e_0001;
pub const STOP_BLOCKED_EFFECT: u32 = 0x494e_0002;
pub const STOP_COMPLETE_STATUS: u32 = 0x3ff;
/// DisplayOS input-path observations ("IN" 3 device disabled, 4 used-ring
/// work pending without progress, 5 that episode ended). Diagnostics only.
pub const INPUT_DEVICE_DISABLED_EFFECT: u32 = 0x494e_0003;
pub const INPUT_PENDING_STALL_EFFECT: u32 = 0x494e_0004;
pub const INPUT_PENDING_CLEARED_EFFECT: u32 = 0x494e_0005;
const INPUT_POINTER_DEVICE_ID: u32 = 2;
/// The standard PCI input set has two devices; they may share one line.
const INPUT_IRQ_LINES: core::ops::RangeInclusive<u32> = 1..=2;

/// One fixed key of the program.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyV1 {
    /// Lower-case letters, digits and spaces, one key each.
    Text(&'static str),
    /// Letters typed while Shift is held: one press of Shift, the letters,
    /// one release of Shift.
    Shifted(&'static str),
    Enter,
    Backspace,
    /// An extended (E0-prefixed) key.
    Left,
    Right,
    Escape,
    /// Ctrl held around `u`: the shell clears the line.
    CtrlU,
    /// Ctrl held around `r`: the shell starts reverse history search.
    CtrlR,
}

/// One fixed pointer action of a step, sent after the step's keys on the
/// standard set's relative `virtio-mouse-pci`. Moves are aimed at line cells
/// of the edit row whose pixel geometry the guest reported in
/// `ShellPointerObserved`; the program fixes the cells, never the pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PointerV1 {
    /// A relative move far past the top-left corner; the shell clamps the
    /// pointer to (0, 0).
    Home,
    /// A relative move from (0, 0) to the centre of line cell `n`.
    ToCell(u16),
    /// Primary button down.
    Press,
    /// A horizontal relative move, button held, to the centre of cell `n`.
    DragToCell(u16),
    /// Primary button up.
    Release,
}

/// The structured guest event that completes a step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExpectV1 {
    /// Exactly the next `ShellCommandParsed`; `stops_input` also needs the
    /// driver's completed stop report after the line.
    Command {
        line: &'static str,
        tokens: u16,
        stops_input: bool,
    },
    /// `ShellLineEditorObserved(activated)` with the pre-activation line.
    SearchActivated { original: &'static str, cursor: u32 },
    /// `ShellLineEditorObserved(updated)` reaching this query and preview.
    SearchQuery { query: &'static str },
    /// `ShellLineEditorObserved(selected)`; nothing is dispatched.
    SearchSelected { line: &'static str },
    /// `ShellLineEditorObserved(cancelled)` restoring the activation line.
    SearchCancelled,
    /// `ShellPointerObserved` at (0, 0) with no button, carrying a usable
    /// edit-row geometry.
    PointerHome,
    /// `ShellPointerObserved(moved)` on the centre of line cell `cell`.
    PointerOnCell { cell: u16 },
    /// `ShellPointerObserved(pressed)` there: cursor and empty selection at
    /// `cell` on the typed line.
    PointerPressed { cell: u16 },
    /// `ShellPointerObserved(dragged)` reaching `cell`: selection
    /// `anchor..cell`, cursor at `cell`.
    PointerDragged { anchor: u16, cell: u16 },
    /// `ShellPointerObserved(released)`: the selection `lo..hi` holding
    /// `text` was copied; the cursor stays at `hi`.
    PointerReleased {
        lo: u16,
        hi: u16,
        text: &'static str,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StepV1 {
    pub id: &'static str,
    /// What a pass of this step shows.
    pub criterion: &'static str,
    pub keys: &'static [KeyV1],
    /// Sent after the keys, as one batch.
    pub pointer: Option<PointerV1>,
    pub expect: ExpectV1,
}

const fn command(line: &'static str, tokens: u16) -> ExpectV1 {
    ExpectV1::Command {
        line,
        tokens,
        stops_input: false,
    }
}

/// The selected history line, the line after editing it, and the draft whose
/// search is cancelled (cursor one left of its end) with its fence line.
const SELECTED: &str = "echo kbd2";
const SELECTED_EDITED: &str = "echo kbd2 x";
const DRAFT: &str = "echo kb5";
const DRAFT_CURSOR: u32 = 7;
const FENCE: &str = "echo kbd5";
/// The line the pointer works on, the cells it presses at and drags to, the
/// text that selection holds, and the line after a key typed at the cursor the
/// pointer left.
const DRAG_LINE: &str = "echo drag9";
const DRAG_ANCHOR: u16 = 5;
const DRAG_END: u16 = 9;
const DRAG_SELECTION: &str = "drag";
const DRAG_EDITED: &str = "echo dragx9";
/// Far enough past any framebuffer edge; within the guest's i16 accumulator.
const POINTER_HOME_DELTA: i32 = -16_000;

pub const PROGRAM_V2: [StepV1; 19] = [
    StepV1 {
        id: "k1_text_and_enter",
        criterion: "text_input",
        keys: &[KeyV1::Text("echo kbd1"), KeyV1::Enter],
        pointer: None,
        expect: command("echo kbd1", 2),
    },
    StepV1 {
        id: "k2_ctrl_u_clears_line",
        criterion: "control_key",
        keys: &[
            KeyV1::Text("zzzz"),
            KeyV1::CtrlU,
            KeyV1::Text("echo kbd2"),
            KeyV1::Enter,
        ],
        pointer: None,
        expect: command("echo kbd2", 2),
    },
    StepV1 {
        id: "k3_shift_press_and_release",
        criterion: "modifier_press_and_release",
        keys: &[
            KeyV1::Text("echo "),
            KeyV1::Shifted("kbd"),
            KeyV1::Text("3"),
            KeyV1::Enter,
        ],
        pointer: None,
        expect: command("echo KBD3", 2),
    },
    StepV1 {
        id: "k4_backspace_and_left",
        criterion: "editing_and_extended_key",
        keys: &[
            KeyV1::Text("echo kb4x"),
            KeyV1::Backspace,
            KeyV1::Left,
            KeyV1::Text("d"),
            KeyV1::Enter,
        ],
        pointer: None,
        expect: command("echo kbd4", 2),
    },
    StepV1 {
        id: "h1_search_start_on_empty_line",
        criterion: "search_start",
        keys: &[KeyV1::CtrlR],
        pointer: None,
        expect: ExpectV1::SearchActivated {
            original: "",
            cursor: 0,
        },
    },
    StepV1 {
        id: "h2_search_query_input",
        criterion: "search_query_input",
        keys: &[KeyV1::Text("d2")],
        pointer: None,
        expect: ExpectV1::SearchQuery { query: "d2" },
    },
    StepV1 {
        id: "h3_enter_selects_candidate",
        criterion: "search_candidate_select",
        keys: &[KeyV1::Enter],
        pointer: None,
        expect: ExpectV1::SearchSelected { line: SELECTED },
    },
    StepV1 {
        id: "h4_selected_line_edited_then_executed",
        criterion: "search_select_does_not_execute",
        keys: &[KeyV1::Text(" x"), KeyV1::Enter],
        pointer: None,
        expect: command(SELECTED_EDITED, 3),
    },
    StepV1 {
        id: "h5_draft_then_search_start",
        criterion: "search_start",
        keys: &[KeyV1::Text(DRAFT), KeyV1::Left, KeyV1::CtrlR],
        pointer: None,
        expect: ExpectV1::SearchActivated {
            original: DRAFT,
            cursor: DRAFT_CURSOR,
        },
    },
    StepV1 {
        id: "h6_search_query_input",
        criterion: "search_query_input",
        keys: &[KeyV1::Text("d1")],
        pointer: None,
        expect: ExpectV1::SearchQuery { query: "d1" },
    },
    StepV1 {
        id: "h7_escape_cancels_search",
        criterion: "search_cancel",
        keys: &[KeyV1::Escape],
        pointer: None,
        expect: ExpectV1::SearchCancelled,
    },
    StepV1 {
        id: "h8_insert_at_restored_cursor",
        criterion: "search_cancel_restores_line_and_cursor",
        keys: &[KeyV1::Text("d"), KeyV1::Enter],
        pointer: None,
        expect: command(FENCE, 2),
    },
    StepV1 {
        id: "d1_type_then_pointer_home",
        criterion: "pointer_edit_row_geometry",
        keys: &[KeyV1::Text(DRAG_LINE)],
        pointer: Some(PointerV1::Home),
        expect: ExpectV1::PointerHome,
    },
    StepV1 {
        id: "d2_pointer_to_line_cell",
        criterion: "pointer_move",
        keys: &[],
        pointer: Some(PointerV1::ToCell(DRAG_ANCHOR)),
        expect: ExpectV1::PointerOnCell { cell: DRAG_ANCHOR },
    },
    StepV1 {
        id: "d3_press_on_line_cell",
        criterion: "pointer_drag_selects_and_copies",
        keys: &[],
        pointer: Some(PointerV1::Press),
        expect: ExpectV1::PointerPressed { cell: DRAG_ANCHOR },
    },
    StepV1 {
        id: "d4_drag_to_line_cell",
        criterion: "pointer_drag_selects_and_copies",
        keys: &[],
        pointer: Some(PointerV1::DragToCell(DRAG_END)),
        expect: ExpectV1::PointerDragged {
            anchor: DRAG_ANCHOR,
            cell: DRAG_END,
        },
    },
    StepV1 {
        id: "d5_release_copies_selection",
        criterion: "pointer_drag_selects_and_copies",
        keys: &[],
        pointer: Some(PointerV1::Release),
        expect: ExpectV1::PointerReleased {
            lo: DRAG_ANCHOR,
            hi: DRAG_END,
            text: DRAG_SELECTION,
        },
    },
    StepV1 {
        id: "d6_type_at_pointer_cursor",
        criterion: "pointer_moves_cursor",
        // A bare character replaces the selected text. Clear the selection
        // and return the caret to the boundary reached by the drag first.
        keys: &[KeyV1::Left, KeyV1::Right, KeyV1::Text("x"), KeyV1::Enter],
        pointer: None,
        expect: command(DRAG_EDITED, 2),
    },
    StepV1 {
        id: "k5_poweroff_stops_input",
        criterion: "device_stop_and_parent_completion",
        keys: &[KeyV1::Text("poweroff"), KeyV1::Enter],
        pointer: None,
        expect: ExpectV1::Command {
            line: "poweroff",
            tokens: 1,
            stops_input: true,
        },
    },
];

fn qcode(ch: char) -> Result<String> {
    match ch {
        'a'..='z' | '0'..='9' => Ok(ch.to_string()),
        ' ' => Ok("spc".into()),
        _ => bail!("SHELL_KEYBOARD_INPUT_PROGRAM_KEY_UNSUPPORTED"),
    }
}

fn key_event(code: &str, down: bool) -> Value {
    json!({"type":"key","data":{"down":down,"key":{"type":"qcode","data":code}}})
}

fn press(code: &str) -> Value {
    json!({"events":[key_event(code, true), key_event(code, false)]})
}

fn ctrl_chord(code: &str) -> Value {
    json!({"events":[
        key_event("ctrl", true), key_event(code, true),
        key_event(code, false), key_event("ctrl", false)
    ]})
}

/// QMP `input-send-event` argument objects of one step. A plain key is one
/// batch; a chord is one batch that holds its modifier around its keys. No
/// batch approaches the virtio-input event queue.
pub fn qmp_batches(step: usize) -> Result<Vec<Value>> {
    let step = PROGRAM_V2
        .get(step)
        .context("SHELL_KEYBOARD_INPUT_PROGRAM_STEP_UNKNOWN")?;
    let mut batches = Vec::new();
    for key in step.keys {
        match key {
            KeyV1::Text(text) => {
                for ch in text.chars() {
                    batches.push(press(&qcode(ch)?));
                }
            }
            KeyV1::Shifted(text) => {
                let mut events = vec![key_event("shift", true)];
                for ch in text.chars() {
                    ensure!(
                        ch.is_ascii_lowercase(),
                        "SHELL_KEYBOARD_INPUT_PROGRAM_KEY_UNSUPPORTED"
                    );
                    let code = qcode(ch)?;
                    events.push(key_event(&code, true));
                    events.push(key_event(&code, false));
                }
                events.push(key_event("shift", false));
                batches.push(json!({ "events": events }));
            }
            KeyV1::Enter => batches.push(press("ret")),
            KeyV1::Backspace => batches.push(press("backspace")),
            KeyV1::Left => batches.push(press("left")),
            KeyV1::Right => batches.push(press("right")),
            KeyV1::Escape => batches.push(press("esc")),
            KeyV1::CtrlU => batches.push(ctrl_chord("u")),
            KeyV1::CtrlR => batches.push(ctrl_chord("r")),
        }
    }
    Ok(batches)
}

/// Edit-row geometry the guest reported: the left edge of the first line
/// cell, the top of the row and one cell's size, in framebuffer pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EditRowGeometryV1 {
    pub row_x: u32,
    pub row_y: u32,
    pub cell_w: u16,
    pub cell_h: u16,
}

impl EditRowGeometryV1 {
    /// Centre of line cell `cell`.
    pub fn cell_centre(&self, cell: u16) -> (u32, u32) {
        (
            self.row_x + u32::from(cell) * u32::from(self.cell_w) + u32::from(self.cell_w) / 2,
            self.row_y + u32::from(self.cell_h) / 2,
        )
    }
}

fn rel_event(axis: &str, value: i64) -> Value {
    json!({"type":"rel","data":{"axis":axis,"value":value}})
}

fn button_event(down: bool) -> Value {
    json!({"type":"btn","data":{"down":down,"button":"left"}})
}

/// The QMP batch of one pointer action. Cell moves need the guest-reported
/// geometry and the cell the pointer currently sits on (`None` = (0, 0)).
pub fn pointer_batch(
    pointer: PointerV1,
    geometry: Option<EditRowGeometryV1>,
    from_cell: Option<u16>,
) -> Result<Value> {
    let delta = |cell: u16| -> Result<(i64, i64)> {
        let geometry = geometry.context("SHELL_KEYBOARD_INPUT_POINTER_GEOMETRY_MISSING")?;
        let (x, y) = geometry.cell_centre(cell);
        let (from_x, from_y) = from_cell.map_or((0, 0), |from| geometry.cell_centre(from));
        Ok((
            i64::from(x) - i64::from(from_x),
            i64::from(y) - i64::from(from_y),
        ))
    };
    Ok(match pointer {
        PointerV1::Home => json!({"events":[
            rel_event("x", POINTER_HOME_DELTA.into()), rel_event("y", POINTER_HOME_DELTA.into())]}),
        PointerV1::ToCell(cell) => {
            ensure!(
                from_cell.is_none(),
                "SHELL_KEYBOARD_INPUT_POINTER_ORIGIN_INVALID"
            );
            let (dx, dy) = delta(cell)?;
            json!({"events":[rel_event("x", dx), rel_event("y", dy)]})
        }
        PointerV1::DragToCell(cell) => {
            ensure!(
                from_cell.is_some(),
                "SHELL_KEYBOARD_INPUT_POINTER_ORIGIN_INVALID"
            );
            let (dx, dy) = delta(cell)?;
            ensure!(dy == 0, "SHELL_KEYBOARD_INPUT_POINTER_DRAG_NOT_HORIZONTAL");
            json!({"events":[rel_event("x", dx)]})
        }
        PointerV1::Press => json!({"events":[button_event(true)]}),
        PointerV1::Release => json!({"events":[button_event(false)]}),
    })
}

/// Source-fixed description of a pointer action for the program digest.
fn pointer_template(pointer: PointerV1) -> Value {
    match pointer {
        PointerV1::Home => json!({"kind":"rel","dx":POINTER_HOME_DELTA,"dy":POINTER_HOME_DELTA}),
        PointerV1::ToCell(cell) => json!({"kind":"rel_from_origin_to_cell_centre","cell":cell,
            "geometry":"ShellPointerObserved_edit_row"}),
        PointerV1::DragToCell(cell) => json!({"kind":"rel_x_from_current_cell_to_cell_centre",
            "cell":cell,"button":"left_held","geometry":"ShellPointerObserved_edit_row"}),
        PointerV1::Press => json!({"kind":"btn","button":"left","down":true}),
        PointerV1::Release => json!({"kind":"btn","button":"left","down":false}),
    }
}

/// Input events (key, pointer move axis, button) the whole program sends.
pub fn program_key_events() -> Result<usize> {
    let mut events = 0;
    for (index, step) in PROGRAM_V2.iter().enumerate() {
        for batch in qmp_batches(index)? {
            events += batch["events"].as_array().map_or(0, Vec::len);
        }
        events += match step.pointer {
            None => 0,
            Some(PointerV1::Home | PointerV1::ToCell(_)) => 2,
            Some(PointerV1::DragToCell(_) | PointerV1::Press | PointerV1::Release) => 1,
        };
    }
    Ok(events)
}

fn hash(text: &str) -> u64 {
    initial_export_shell_command_hash(text)
}

fn expect_json(expect: ExpectV1) -> Value {
    match expect {
        ExpectV1::Command {
            line,
            tokens,
            stops_input,
        } => json!({"kind":"shell_command_parsed","line_hash":hash(line),
            "line_len":line.chars().count(),"token_count":tokens,
            "then_input_retired":stops_input.then_some(json!({
                "event":"AppEffectObserved","effect_code":STOP_RETIRED_EFFECT,
                "status_code":STOP_COMPLETE_STATUS,
                "target_entity_id":libos_common::spawn_policy::ORCHESTRATOROS_PID}))}),
        ExpectV1::SearchActivated { original, cursor } => {
            json!({"kind":"shell_line_editor_activated","line_hash":hash(original),
                "line_len":original.chars().count(),"cursor":cursor})
        }
        ExpectV1::SearchQuery { query } => {
            json!({"kind":"shell_line_editor_updated","query_hash":hash(query),
                "query_len":query.chars().count(),"preview":"newest_submitted_line_containing_query"})
        }
        ExpectV1::SearchSelected { line } => {
            json!({"kind":"shell_line_editor_selected","line_hash":hash(line),
                "line_len":line.chars().count(),"dispatch":"none"})
        }
        ExpectV1::SearchCancelled => {
            json!({"kind":"shell_line_editor_cancelled","restores":"activation_line_and_cursor"})
        }
        ExpectV1::PointerHome => {
            json!({"kind":"shell_pointer_observed","at":[0,0],"buttons":0,"geometry":"required"})
        }
        ExpectV1::PointerOnCell { cell } => {
            json!({"kind":"shell_pointer_observed","transition":"moved","cell":cell})
        }
        ExpectV1::PointerPressed { cell } => {
            json!({"kind":"shell_pointer_observed","transition":"pressed","cell":cell,
                "line_hash":hash(DRAG_LINE),"cursor":cell})
        }
        ExpectV1::PointerDragged { anchor, cell } => {
            json!({"kind":"shell_pointer_observed","transition":"dragged","selection":[anchor,cell],
                "cursor":cell})
        }
        ExpectV1::PointerReleased { lo, hi, text } => {
            json!({"kind":"shell_pointer_observed","transition":"released","selection":[lo,hi],
                "selection_hash":hash(text),"copied":true,"cursor":hi})
        }
    }
}

/// Canonical program description; its digest binds the expected context.
pub fn program_json() -> Result<Value> {
    let mut steps = Vec::new();
    for (index, step) in PROGRAM_V2.iter().enumerate() {
        steps.push(
            json!({"index":index,"id":step.id,"criterion":step.criterion,
            "qmp_input_send_event":qmp_batches(index)?,
            "pointer":step.pointer.map(pointer_template),"completion":expect_json(step.expect)}),
        );
    }
    Ok(
        json!({"program_id":PROGRAM_ID,"steps":steps,"key_events":program_key_events()?,
        "hash":"fnv1a64_over_scalar_u32_le",
        "release":"after_durable_host_ack_and_guest_consumption_of_confirming_event"}),
    )
}

pub fn program_digest() -> Result<String> {
    Ok(format!(
        "sha256:{:x}",
        Sha256::digest(serde_json::to_vec(&program_json()?)?)
    ))
}

/// Expected operation recorded in `initial-export-expected-context.json`.
pub fn expected_operation() -> Result<Value> {
    Ok(
        json!({"kind":OPERATION_KIND,"program_id":PROGRAM_ID,"program_digest":program_digest()?,
        "producer_id":ActorId::DisplayOS as u32,"window":"descriptor_to_stop_report_ack",
        "keyboard":KEYBOARD,"step_count":PROGRAM_V2.len(),"key_events":program_key_events()?,
        "chunk_seq_start":0,"maximum_chunks":MAX_CHUNKS}),
    )
}

/// Independent reference preview: newest submitted line containing `query`
/// as a contiguous scalar sequence; the empty query selects the newest line.
fn reference_preview(history: &[&'static str], query: &str) -> Option<&'static str> {
    let query: Vec<char> = query.chars().collect();
    history.iter().rev().copied().find(|line| {
        let line: Vec<char> = line.chars().collect();
        query.is_empty()
            || (line.len() >= query.len() && line.windows(query.len()).any(|w| w == query))
    })
}

fn u64_at(bytes: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes(bytes[offset..offset + 8].try_into().expect("bounded"))
}
fn u32_at(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().expect("bounded"))
}
fn u16_at(bytes: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes(bytes[offset..offset + 2].try_into().expect("bounded"))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct EditorV1 {
    editor_seq: u64,
    submit_seq: u64,
    dispatch_seq: u64,
    line_hash: u64,
    query_hash: u64,
    line_len: u32,
    cursor: u32,
    query_len: u32,
    history_len: u32,
    transition: u8,
    flags: u8,
}

fn decode_editor(event: &RuntimeEvent) -> Result<EditorV1> {
    let p = &event.payload;
    ensure!(
        event.event_class == EventClass::Proof as u8
            && event.payload_version == 1
            && p.len() == LINE_EDITOR_PAYLOAD_LEN
            && usize::from(event.payload_len) == LINE_EDITOR_PAYLOAD_LEN,
        "SHELL_KEYBOARD_INPUT_EDITOR_EVENT_SHAPE_INVALID"
    );
    ensure!(
        p[57] == SHELL_LINE_EDITOR_MODE_REVERSE_SEARCH
            && p[59] == SHELL_LINE_EDITOR_VERSION_V1
            && u32_at(p, 60) == 0,
        "SHELL_KEYBOARD_INPUT_EDITOR_EVENT_VERSION_INVALID"
    );
    let flags = p[58];
    ensure!(
        flags & !SHELL_LINE_EDITOR_FLAGS_KNOWN == 0,
        "SHELL_KEYBOARD_INPUT_EDITOR_FLAGS_UNKNOWN"
    );
    ensure!(
        flags & SHELL_LINE_EDITOR_FLAG_SYNTHETIC_BUILD == 0,
        "SHELL_KEYBOARD_INPUT_SYNTHETIC_MARKER_BUILD"
    );
    ensure!(
        flags & SHELL_LINE_EDITOR_FLAG_LINE_REDACTED == 0,
        "SHELL_KEYBOARD_INPUT_EDITOR_LINE_REDACTED"
    );
    let editor = EditorV1 {
        editor_seq: u64_at(p, 0),
        submit_seq: u64_at(p, 8),
        dispatch_seq: u64_at(p, 16),
        line_hash: u64_at(p, 24),
        query_hash: u64_at(p, 32),
        line_len: u32_at(p, 40),
        cursor: u32_at(p, 44),
        query_len: u32_at(p, 48),
        history_len: u32_at(p, 52),
        transition: p[56],
        flags,
    };
    ensure!(
        event.correlation_id == editor.editor_seq && event.aux == u64::from(editor.transition),
        "SHELL_KEYBOARD_INPUT_EDITOR_HEADER_BINDING_INVALID"
    );
    Ok(editor)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PointerObsV1 {
    pointer_seq: u64,
    line_hash: u64,
    selection_hash: u64,
    x: u32,
    y: u32,
    geometry: Option<EditRowGeometryV1>,
    line_len: u16,
    cursor: u16,
    lo: u16,
    hi: u16,
    buttons: u8,
    transition: u8,
    flags: u8,
}

fn decode_pointer(event: &RuntimeEvent) -> Result<PointerObsV1> {
    let p = &event.payload;
    ensure!(
        event.event_class == EventClass::Proof as u8
            && event.payload_version == 1
            && p.len() == POINTER_PAYLOAD_LEN
            && usize::from(event.payload_len) == POINTER_PAYLOAD_LEN,
        "SHELL_KEYBOARD_INPUT_POINTER_EVENT_SHAPE_INVALID"
    );
    ensure!(
        p[55] == SHELL_POINTER_VERSION_V1 && u64_at(p, 56) == 0,
        "SHELL_KEYBOARD_INPUT_POINTER_EVENT_VERSION_INVALID"
    );
    let flags = p[54];
    ensure!(
        flags & !SHELL_POINTER_FLAGS_KNOWN == 0,
        "SHELL_KEYBOARD_INPUT_POINTER_FLAGS_UNKNOWN"
    );
    ensure!(
        flags & SHELL_POINTER_FLAG_SYNTHETIC_BUILD == 0,
        "SHELL_KEYBOARD_INPUT_SYNTHETIC_MARKER_BUILD"
    );
    ensure!(
        flags & SHELL_POINTER_FLAG_LINE_REDACTED == 0,
        "SHELL_KEYBOARD_INPUT_POINTER_LINE_REDACTED"
    );
    let transition = p[53];
    ensure!(
        matches!(
            transition,
            SHELL_POINTER_TRANSITION_MOVED
                | SHELL_POINTER_TRANSITION_PRESSED
                | SHELL_POINTER_TRANSITION_DRAGGED
                | SHELL_POINTER_TRANSITION_RELEASED
        ),
        "SHELL_KEYBOARD_INPUT_POINTER_TRANSITION_UNKNOWN"
    );
    let (row_x, row_y, cell_w, cell_h) =
        (u32_at(p, 32), u32_at(p, 36), u16_at(p, 40), u16_at(p, 42));
    let geometry = (row_x != SHELL_POINTER_NO_ROW
        && row_y != SHELL_POINTER_NO_ROW
        && cell_w != 0
        && cell_h != 0)
        .then_some(EditRowGeometryV1 {
            row_x,
            row_y,
            cell_w,
            cell_h,
        });
    let pointer = PointerObsV1 {
        pointer_seq: u64_at(p, 0),
        line_hash: u64_at(p, 8),
        selection_hash: u64_at(p, 16),
        x: u32_at(p, 24),
        y: u32_at(p, 28),
        geometry,
        line_len: u16_at(p, 44),
        cursor: u16_at(p, 46),
        lo: u16_at(p, 48),
        hi: u16_at(p, 50),
        buttons: p[52],
        transition,
        flags,
    };
    ensure!(
        event.correlation_id == pointer.pointer_seq && event.aux == u64::from(transition),
        "SHELL_KEYBOARD_INPUT_POINTER_HEADER_BINDING_INVALID"
    );
    Ok(pointer)
}

/// One reverse-search session, from its activation.
#[derive(Clone, Copy, Debug)]
struct SessionV1 {
    original_hash: u64,
    original_len: u32,
    original_cursor: u32,
    submit_seq: u64,
    dispatch_seq: u64,
    history_len: u32,
    /// Lines the program submitted before this session, newest last.
    history_count: usize,
    query: Option<(u64, u32)>,
}

pub struct ShellKeyboardInputWindowV1 {
    stream: Option<TraceId128>,
    last_event_seq: u64,
    hashes: Vec<String>,
    chunks: Vec<Value>,
    acknowledged: usize,
    hasher: Sha256,
    bytes: u64,
    cursor: u64,
    publication: u64,
    shell_ready: bool,
    input_ready: bool,
    released: usize,
    completed: usize,
    /// The released step's line arrived; its stop report has not.
    awaiting_stop: bool,
    stop_report: Option<Value>,
    last_dispatch: Option<u64>,
    editor_seq: u64,
    first_activation: Option<(u64, u32)>,
    session: Option<SessionV1>,
    /// Lines the program submitted, oldest first.
    submitted: Vec<&'static str>,
    /// (line hash, submit, dispatch) of the line Enter selected.
    selected: Option<(u64, u64, u64)>,
    /// (line hash, line len, cursor) Escape restored.
    restored: Option<(u64, u32, u32)>,
    pointer_seq: u64,
    /// The edit-row geometry the guest reported at pointer home.
    pointer_geometry: Option<EditRowGeometryV1>,
    /// The line cell the pointer sits on (`None` = (0, 0) or not yet homed).
    pointer_cell: Option<u16>,
    /// The driver's input-path observations ("IN" 3..=5), diagnostics only.
    input_path: Vec<Value>,
    transitions: Vec<Value>,
    evidence: Vec<Vec<Value>>,
    failure: Option<String>,
}

impl Default for ShellKeyboardInputWindowV1 {
    fn default() -> Self {
        Self::new()
    }
}

impl ShellKeyboardInputWindowV1 {
    pub fn new() -> Self {
        Self {
            stream: None,
            last_event_seq: 0,
            hashes: Vec::new(),
            chunks: Vec::new(),
            acknowledged: 0,
            hasher: Sha256::new(),
            bytes: 0,
            cursor: 0,
            publication: 0,
            shell_ready: false,
            input_ready: false,
            released: 0,
            completed: 0,
            awaiting_stop: false,
            stop_report: None,
            last_dispatch: None,
            editor_seq: 0,
            first_activation: None,
            session: None,
            submitted: Vec::new(),
            selected: None,
            restored: None,
            pointer_seq: 0,
            pointer_geometry: None,
            pointer_cell: None,
            input_path: Vec::new(),
            transitions: Vec::new(),
            evidence: vec![Vec::new(); PROGRAM_V2.len()],
            failure: None,
        }
    }

    pub fn complete(&self) -> bool {
        self.failure.is_none() && self.completed == PROGRAM_V2.len()
    }

    /// The released step awaiting its completing event.
    fn pending_step(&self) -> Option<(usize, &'static StepV1)> {
        (self.completed < self.released && !self.awaiting_stop)
            .then(|| (self.completed, &PROGRAM_V2[self.completed]))
    }

    fn evidence(&mut self, index: usize, detail: Value) {
        if let Some(evidence) = self.evidence.get_mut(index) {
            evidence.push(detail);
        }
    }

    fn complete_step(&mut self, event: &RuntimeEvent, index: usize, detail: Value) {
        self.transitions.push(
            json!({"kind":"step_completed","step":index,"step_id":PROGRAM_V2[index].id,
                "chunk_seq":event.chunk_seq,"event_seq":event.timestamp_delta,"detail":detail}),
        );
        self.completed += 1;
    }

    /// Every dispatch must be exactly the released step's line: a line that
    /// kept a character the program removed, lost one it typed, arrived with
    /// no step released, during a search, or is the selected line itself
    /// fails the run.
    fn observe_command(&mut self, event: &RuntimeEvent) -> Result<()> {
        let p = &event.payload;
        ensure!(
            event.event_class == EventClass::Proof as u8
                && event.payload_version == 1
                && p.len() == SHELL_COMMAND_PAYLOAD_LEN,
            "SHELL_KEYBOARD_INPUT_COMMAND_EVENT_SHAPE_INVALID"
        );
        let line_seq = u64_at(p, 0);
        let command_hash = u64_at(p, 8);
        let command_len = u32_at(p, 16);
        let token_count = u16_at(p, 20);
        ensure!(
            self.session.is_none(),
            "SHELL_KEYBOARD_INPUT_COMMAND_DURING_SEARCH"
        );
        if let Some((selected_hash, _, _)) = self.selected {
            ensure!(
                command_hash != selected_hash,
                "SHELL_KEYBOARD_INPUT_SELECTED_LINE_EXECUTED"
            );
        }
        let (index, step) = self
            .pending_step()
            .context("SHELL_KEYBOARD_INPUT_COMMAND_WITHOUT_RELEASED_STEP")?;
        let ExpectV1::Command {
            line,
            tokens,
            stops_input,
        } = step.expect
        else {
            bail!("SHELL_KEYBOARD_INPUT_COMMAND_UNEXPECTED");
        };
        ensure!(
            command_hash == hash(line)
                && command_len as usize == line.chars().count()
                && token_count == tokens,
            "SHELL_KEYBOARD_INPUT_COMMAND_MISMATCH"
        );
        match self.last_dispatch {
            Some(previous) => ensure!(
                Some(line_seq) == previous.checked_add(1),
                "SHELL_KEYBOARD_INPUT_DISPATCH_SEQUENCE_GAP"
            ),
            None => ensure!(
                line_seq != 0,
                "SHELL_KEYBOARD_INPUT_DISPATCH_SEQUENCE_INVALID"
            ),
        }
        let detail = json!({"chunk_seq":event.chunk_seq,"event_seq":event.timestamp_delta,
            "step":index,"step_id":step.id,"criterion":step.criterion,
            "line_seq":line_seq,"command_hash":command_hash,"command_len":command_len,
            "token_count":token_count,"source":p[22],"flags":p[23]});
        if let Some((_, _, dispatch)) = self.selected.take() {
            // The only dispatch after a selection is the explicitly edited line.
            ensure!(
                line == SELECTED_EDITED && Some(line_seq) == dispatch.checked_add(1),
                "SHELL_KEYBOARD_INPUT_SELECTED_LINE_EXECUTED"
            );
            self.evidence(
                index,
                json!({"next_dispatch_line_hash":command_hash,"next_dispatch_line_seq":line_seq,
                    "selected_dispatch_seq":dispatch,"edited_after_select":true}),
            );
        }
        if line == FENCE {
            let restored = self
                .restored
                .take()
                .context("SHELL_KEYBOARD_INPUT_FENCE_BEFORE_RESTORE")?;
            self.evidence(
                index,
                json!({"fence_line_hash":command_hash,"inserted_at_restored_cursor":restored.2,
                    "fence_line_seq":line_seq}),
            );
        }
        self.last_dispatch = Some(line_seq);
        self.submitted.push(line);
        self.evidence(index, detail.clone());
        if stops_input {
            self.awaiting_stop = true;
            self.transitions.push(
                json!({"kind":"step_line_parsed","step":index,"step_id":step.id,"detail":detail}),
            );
            return Ok(());
        }
        self.complete_step(event, index, detail);
        Ok(())
    }

    /// No search observation may hide a dispatch the stream did not carry.
    fn check_counters(&self, editor: &EditorV1) -> Result<()> {
        if let Some(dispatch) = self.last_dispatch {
            ensure!(
                editor.dispatch_seq == dispatch,
                "SHELL_KEYBOARD_INPUT_HIDDEN_DISPATCH"
            );
        }
        Ok(())
    }

    fn check_session(session: &SessionV1, editor: &EditorV1) -> Result<()> {
        ensure!(
            editor.submit_seq == session.submit_seq && editor.dispatch_seq == session.dispatch_seq,
            "SHELL_KEYBOARD_INPUT_SUBMITTED_DURING_SEARCH"
        );
        ensure!(
            editor.history_len == session.history_len,
            "SHELL_KEYBOARD_INPUT_HISTORY_CHANGED_DURING_SEARCH"
        );
        Ok(())
    }

    /// The query step that precedes a select or cancel step.
    fn previous_query(index: usize) -> Result<&'static str> {
        match index
            .checked_sub(1)
            .and_then(|i| PROGRAM_V2.get(i))
            .map(|s| s.expect)
        {
            Some(ExpectV1::SearchQuery { query }) => Ok(query),
            _ => bail!("SHELL_KEYBOARD_INPUT_PROGRAM_INVALID"),
        }
    }

    fn observe_editor(&mut self, event: &RuntimeEvent) -> Result<()> {
        let editor = decode_editor(event)?;
        ensure!(
            Some(editor.editor_seq) == self.editor_seq.checked_add(1),
            "SHELL_KEYBOARD_INPUT_EDITOR_SEQUENCE_INVALID"
        );
        self.editor_seq = editor.editor_seq;
        self.check_counters(&editor)?;
        let detail = json!({"chunk_seq":event.chunk_seq,"event_seq":event.timestamp_delta,
            "editor_seq":editor.editor_seq,"transition":editor.transition,
            "submit_seq":editor.submit_seq,"dispatch_seq":editor.dispatch_seq,
            "line_hash":editor.line_hash,"line_len":editor.line_len,"cursor":editor.cursor,
            "query_hash":editor.query_hash,"query_len":editor.query_len,
            "history_len":editor.history_len,"flags":editor.flags});
        match editor.transition {
            SHELL_LINE_EDITOR_TRANSITION_ACTIVATED => {
                ensure!(
                    self.session.is_none(),
                    "SHELL_KEYBOARD_INPUT_ACTIVATION_DURING_SEARCH"
                );
                let (index, step) = self
                    .pending_step()
                    .context("SHELL_KEYBOARD_INPUT_ACTIVATION_WITHOUT_RELEASED_STEP")?;
                let ExpectV1::SearchActivated { original, cursor } = step.expect else {
                    bail!("SHELL_KEYBOARD_INPUT_ACTIVATION_UNEXPECTED");
                };
                ensure!(
                    editor.line_hash == hash(original)
                        && editor.line_len as usize == original.chars().count()
                        && editor.cursor == cursor
                        && editor.query_len == 0
                        && editor.query_hash == hash(""),
                    "SHELL_KEYBOARD_INPUT_ACTIVATION_STATE_MISMATCH"
                );
                ensure!(
                    editor.history_len as usize >= self.submitted.len()
                        && (editor.flags & SHELL_LINE_EDITOR_FLAG_MATCH != 0)
                            == (editor.history_len != 0),
                    "SHELL_KEYBOARD_INPUT_ACTIVATION_HISTORY_INVALID"
                );
                match self.first_activation {
                    None => self.first_activation = Some((editor.submit_seq, editor.history_len)),
                    Some((submit, history)) => ensure!(
                        // Exactly one explicit submit (h4) between the sessions.
                        Some(editor.submit_seq) == submit.checked_add(1)
                            && (history == HISTORY_LIMIT
                                || Some(editor.history_len) == history.checked_add(1)),
                        "SHELL_KEYBOARD_INPUT_ACTIVATION_SUBMIT_INVALID"
                    ),
                }
                self.session = Some(SessionV1 {
                    original_hash: editor.line_hash,
                    original_len: editor.line_len,
                    original_cursor: editor.cursor,
                    submit_seq: editor.submit_seq,
                    dispatch_seq: editor.dispatch_seq,
                    history_len: editor.history_len,
                    history_count: self.submitted.len(),
                    query: None,
                });
                self.evidence(index, detail.clone());
                self.complete_step(event, index, detail);
            }
            SHELL_LINE_EDITOR_TRANSITION_UPDATED => {
                let session = self
                    .session
                    .context("SHELL_KEYBOARD_INPUT_UPDATE_OUTSIDE_SEARCH")?;
                Self::check_session(&session, &editor)?;
                // The query step that follows activation; its keys exist only
                // once it is released, so an earlier update has an empty query.
                let index = self.completed;
                let step = PROGRAM_V2
                    .get(index)
                    .context("SHELL_KEYBOARD_INPUT_UPDATE_OUTSIDE_PROGRAM")?;
                let ExpectV1::SearchQuery { query } = step.expect else {
                    bail!("SHELL_KEYBOARD_INPUT_UPDATE_UNEXPECTED");
                };
                let released = self.completed < self.released;
                let query_chars: Vec<char> = query.chars().collect();
                let prefix_len = editor.query_len as usize;
                ensure!(
                    prefix_len <= query_chars.len() && (released || prefix_len == 0),
                    "SHELL_KEYBOARD_INPUT_QUERY_UNEXPECTED"
                );
                let prefix: String = query_chars[..prefix_len].iter().collect();
                ensure!(
                    editor.query_hash == hash(&prefix),
                    "SHELL_KEYBOARD_INPUT_QUERY_UNEXPECTED"
                );
                let history = &self.submitted[..session.history_count];
                let preview = reference_preview(history, &prefix)
                    .context("SHELL_KEYBOARD_INPUT_PREVIEW_UNEXPECTED")?;
                ensure!(
                    editor.line_hash == hash(preview)
                        && editor.line_len as usize == preview.chars().count()
                        && editor.cursor == editor.line_len
                        && editor.flags & SHELL_LINE_EDITOR_FLAG_MATCH != 0,
                    "SHELL_KEYBOARD_INPUT_PREVIEW_MISMATCH"
                );
                if let Some(session) = self.session.as_mut() {
                    session.query = Some((editor.query_hash, editor.query_len));
                }
                if released && prefix_len == query_chars.len() {
                    self.evidence(index, detail.clone());
                    self.complete_step(event, index, detail);
                } else {
                    self.transitions
                        .push(json!({"kind":"line_editor_updated","step":index,"detail":detail}));
                }
            }
            SHELL_LINE_EDITOR_TRANSITION_SELECTED => {
                let session = self
                    .session
                    .context("SHELL_KEYBOARD_INPUT_SELECT_OUTSIDE_SEARCH")?;
                Self::check_session(&session, &editor)?;
                let (index, step) = self
                    .pending_step()
                    .context("SHELL_KEYBOARD_INPUT_SELECT_WITHOUT_RELEASED_STEP")?;
                let ExpectV1::SearchSelected { line } = step.expect else {
                    bail!("SHELL_KEYBOARD_INPUT_SELECT_UNEXPECTED");
                };
                let query = Self::previous_query(index)?;
                ensure!(
                    session.query == Some((hash(query), query.chars().count() as u32))
                        && editor.query_hash == hash(query)
                        && editor.query_len as usize == query.chars().count(),
                    "SHELL_KEYBOARD_INPUT_SELECT_QUERY_MISMATCH"
                );
                ensure!(
                    editor.line_hash == hash(line)
                        && editor.line_len as usize == line.chars().count()
                        && editor.cursor == editor.line_len
                        && editor.flags & SHELL_LINE_EDITOR_FLAG_MATCH != 0,
                    "SHELL_KEYBOARD_INPUT_SELECT_LINE_MISMATCH"
                );
                self.selected = Some((editor.line_hash, editor.submit_seq, editor.dispatch_seq));
                self.session = None;
                // The next step's evidence opens with the unchanged counters.
                self.evidence(
                    index + 1,
                    json!({"selected_editor_seq":editor.editor_seq,"submit_seq":editor.submit_seq,
                        "dispatch_seq":editor.dispatch_seq,"unchanged_since_activation":true,
                        "line_remains_editable_with_cursor":editor.cursor}),
                );
                self.evidence(index, detail.clone());
                self.complete_step(event, index, detail);
            }
            SHELL_LINE_EDITOR_TRANSITION_CANCELLED => {
                let session = self
                    .session
                    .context("SHELL_KEYBOARD_INPUT_CANCEL_OUTSIDE_SEARCH")?;
                Self::check_session(&session, &editor)?;
                let (index, step) = self
                    .pending_step()
                    .context("SHELL_KEYBOARD_INPUT_CANCEL_WITHOUT_RELEASED_STEP")?;
                ensure!(
                    step.expect == ExpectV1::SearchCancelled,
                    "SHELL_KEYBOARD_INPUT_CANCEL_UNEXPECTED"
                );
                let query = Self::previous_query(index)?;
                ensure!(
                    session.query == Some((hash(query), query.chars().count() as u32))
                        && editor.query_hash == hash(query)
                        && editor.query_len as usize == query.chars().count(),
                    "SHELL_KEYBOARD_INPUT_CANCEL_QUERY_MISMATCH"
                );
                ensure!(
                    editor.line_hash == session.original_hash
                        && editor.line_len == session.original_len
                        && editor.line_hash == hash(DRAFT),
                    "SHELL_KEYBOARD_INPUT_ESCAPE_LINE_NOT_RESTORED"
                );
                ensure!(
                    editor.cursor == session.original_cursor && editor.cursor == DRAFT_CURSOR,
                    "SHELL_KEYBOARD_INPUT_ESCAPE_CURSOR_NOT_RESTORED"
                );
                self.restored = Some((editor.line_hash, editor.line_len, editor.cursor));
                self.session = None;
                self.evidence(
                    index + 1,
                    json!({"activation_line_hash":session.original_hash,
                        "activation_line_len":session.original_len,
                        "activation_cursor":session.original_cursor,
                        "restored_line_hash":editor.line_hash,"restored_line_len":editor.line_len,
                        "restored_cursor":editor.cursor}),
                );
                self.evidence(index, detail.clone());
                self.complete_step(event, index, detail);
            }
            _ => bail!("SHELL_KEYBOARD_INPUT_EDITOR_TRANSITION_UNKNOWN"),
        }
        Ok(())
    }

    /// The shell's pointer on the edit line. Pointer observations exist only
    /// while a released pointer step is pending; intermediate positions of a
    /// split relative move are recorded, and a step completes exactly at its
    /// target with the line, cursor and selection the shell reported.
    fn observe_pointer(&mut self, event: &RuntimeEvent) -> Result<()> {
        let pointer = decode_pointer(event)?;
        ensure!(
            Some(pointer.pointer_seq) == self.pointer_seq.checked_add(1),
            "SHELL_KEYBOARD_INPUT_POINTER_SEQUENCE_INVALID"
        );
        self.pointer_seq = pointer.pointer_seq;
        let (index, step) = self
            .pending_step()
            .context("SHELL_KEYBOARD_INPUT_POINTER_OUTSIDE_PROGRAM")?;
        let detail = json!({"chunk_seq":event.chunk_seq,"event_seq":event.timestamp_delta,
            "pointer_seq":pointer.pointer_seq,"transition":pointer.transition,
            "x":pointer.x,"y":pointer.y,"buttons":pointer.buttons,"flags":pointer.flags,
            "geometry":pointer.geometry.map(|g| json!({"row_x":g.row_x,"row_y":g.row_y,
                "cell_w":g.cell_w,"cell_h":g.cell_h})),
            "line_hash":pointer.line_hash,"line_len":pointer.line_len,"cursor":pointer.cursor,
            "selection":[pointer.lo,pointer.hi],"selection_hash":pointer.selection_hash});
        let down = pointer.buttons & 1 != 0;
        let on_row = pointer.flags & SHELL_POINTER_FLAG_ON_EDIT_ROW != 0;
        let selection = pointer.flags & SHELL_POINTER_FLAG_SELECTION != 0;
        let copied = pointer.flags & SHELL_POINTER_FLAG_COPIED != 0;
        // The pointer never leaves the row it was aimed at.
        if let (Some(known), Some(reported)) = (self.pointer_geometry, pointer.geometry) {
            ensure!(
                known == reported,
                "SHELL_KEYBOARD_INPUT_POINTER_GEOMETRY_CHANGED"
            );
        }
        let target = |cell: u16| -> Result<(u32, u32)> {
            Ok(self
                .pointer_geometry
                .context("SHELL_KEYBOARD_INPUT_POINTER_GEOMETRY_MISSING")?
                .cell_centre(cell))
        };
        let typed_line = pointer.line_hash == hash(DRAG_LINE)
            && pointer.line_len as usize == DRAG_LINE.chars().count();
        let completes = match step.expect {
            ExpectV1::PointerHome => {
                ensure!(
                    pointer.transition == SHELL_POINTER_TRANSITION_MOVED && !down && !copied,
                    "SHELL_KEYBOARD_INPUT_POINTER_HOME_INVALID"
                );
                if (pointer.x, pointer.y) == (0, 0) {
                    self.pointer_geometry = Some(
                        pointer
                            .geometry
                            .context("SHELL_KEYBOARD_INPUT_POINTER_GEOMETRY_MISSING")?,
                    );
                    self.pointer_cell = None;
                    true
                } else {
                    false
                }
            }
            ExpectV1::PointerOnCell { cell } => {
                ensure!(
                    pointer.transition == SHELL_POINTER_TRANSITION_MOVED && !down && !copied,
                    "SHELL_KEYBOARD_INPUT_POINTER_MOVE_INVALID"
                );
                if (pointer.x, pointer.y) == target(cell)? {
                    ensure!(on_row, "SHELL_KEYBOARD_INPUT_POINTER_NOT_ON_EDIT_ROW");
                    self.pointer_cell = Some(cell);
                    true
                } else {
                    false
                }
            }
            ExpectV1::PointerPressed { cell } => {
                ensure!(
                    pointer.transition == SHELL_POINTER_TRANSITION_PRESSED
                        && down
                        && (pointer.x, pointer.y) == target(cell)?
                        && on_row
                        && !copied,
                    "SHELL_KEYBOARD_INPUT_POINTER_PRESS_INVALID"
                );
                ensure!(
                    typed_line
                        && selection
                        && pointer.cursor == cell
                        && (pointer.lo, pointer.hi) == (cell, cell),
                    "SHELL_KEYBOARD_INPUT_POINTER_PRESS_STATE_MISMATCH"
                );
                true
            }
            ExpectV1::PointerDragged { anchor, cell } => {
                let (_, target_y) = target(cell)?;
                ensure!(
                    pointer.transition == SHELL_POINTER_TRANSITION_DRAGGED
                        && down
                        && pointer.y == target_y
                        && !copied,
                    "SHELL_KEYBOARD_INPUT_POINTER_DRAG_INVALID"
                );
                ensure!(
                    typed_line
                        && selection
                        && (anchor..=cell).contains(&pointer.cursor)
                        && (pointer.lo, pointer.hi) == (anchor, pointer.cursor),
                    "SHELL_KEYBOARD_INPUT_POINTER_DRAG_STATE_MISMATCH"
                );
                if (pointer.x, pointer.y) == target(cell)? {
                    ensure!(
                        on_row && pointer.cursor == cell,
                        "SHELL_KEYBOARD_INPUT_POINTER_DRAG_STATE_MISMATCH"
                    );
                    self.pointer_cell = Some(cell);
                    true
                } else {
                    false
                }
            }
            ExpectV1::PointerReleased { lo, hi, text } => {
                ensure!(
                    pointer.transition == SHELL_POINTER_TRANSITION_RELEASED
                        && !down
                        && Some((pointer.x, pointer.y))
                            == self.pointer_cell.map(&target).transpose()?
                        && on_row,
                    "SHELL_KEYBOARD_INPUT_POINTER_RELEASE_INVALID"
                );
                ensure!(
                    typed_line
                        && selection
                        && copied
                        && (pointer.lo, pointer.hi) == (lo, hi)
                        && pointer.cursor == hi
                        && pointer.selection_hash == hash(text),
                    "SHELL_KEYBOARD_INPUT_POINTER_SELECTION_NOT_COPIED"
                );
                true
            }
            _ => bail!("SHELL_KEYBOARD_INPUT_POINTER_UNEXPECTED"),
        };
        if completes {
            self.evidence(index, detail.clone());
            self.complete_step(event, index, detail);
        } else {
            self.transitions
                .push(json!({"kind":"pointer_intermediate","step":index,"detail":detail}));
        }
        Ok(())
    }

    /// The batches of a released step: its source-fixed keys, then its
    /// pointer action derived from the guest-reported edit-row geometry.
    fn step_batches(&self, index: usize) -> Result<Vec<Value>> {
        let mut batches = qmp_batches(index)?;
        if let Some(pointer) = PROGRAM_V2[index].pointer {
            batches.push(pointer_batch(
                pointer,
                self.pointer_geometry,
                self.pointer_cell,
            )?);
        }
        Ok(batches)
    }

    /// The driver's stop report, and its input-path observations. Other app
    /// effects are not this program's. A stop report that is blocked,
    /// incomplete, repeated or not asked for fails, as does a device the
    /// driver disabled before `poweroff` reached the parser.
    fn observe_effect(&mut self, event: &RuntimeEvent) -> Result<()> {
        let p = &event.payload;
        if p.len() != APP_EFFECT_PAYLOAD_LEN {
            return Ok(());
        }
        let effect = u32_at(p, 8);
        let status = u32_at(p, 12);
        let target = u32_at(p, 16);
        let flags = u32_at(p, 20);
        if matches!(
            effect,
            INPUT_DEVICE_DISABLED_EFFECT
                | INPUT_PENDING_STALL_EFFECT
                | INPUT_PENDING_CLEARED_EFFECT
        ) {
            let view = u64_at(p, 0);
            self.input_path.push(json!({"chunk_seq":event.chunk_seq,
                "event_seq":event.timestamp_delta,"effect_code":effect,"status_code":status,
                "device":target,"flags":flags,"used_idx":view & 0xffff,
                "last_used_idx":(view >> 16) & 0xffff,"avail_idx":(view >> 32) & 0xffff,
                "line_state":view >> 48,"after_released_steps":self.released,
                "after_completed_steps":self.completed,
                "role":"diagnostic_fallback","acceptance_eligible":false}));
            ensure!(
                effect != INPUT_DEVICE_DISABLED_EFFECT
                    || self.awaiting_stop
                    || self.completed == PROGRAM_V2.len(),
                "SHELL_KEYBOARD_INPUT_DEVICE_DISABLED"
            );
            return Ok(());
        }
        if effect != STOP_RETIRED_EFFECT && effect != STOP_BLOCKED_EFFECT {
            return Ok(());
        }
        let detail = json!({"chunk_seq":event.chunk_seq,"event_seq":event.timestamp_delta,
            "effect_code":effect,"status_code":status,"parent_pid":target,"irq_lines":flags});
        self.stop_report = Some(detail.clone());
        ensure!(
            self.awaiting_stop,
            "SHELL_KEYBOARD_INPUT_STOP_REPORT_WITHOUT_POWEROFF"
        );
        ensure!(
            event.event_class == EventClass::Proof as u8
                && event.payload_version == 1
                && u64_at(p, 0) == 0
                && effect == STOP_RETIRED_EFFECT
                && status == STOP_COMPLETE_STATUS
                && target == libos_common::spawn_policy::ORCHESTRATOROS_PID
                && INPUT_IRQ_LINES.contains(&flags),
            "SHELL_KEYBOARD_INPUT_STOP_INCOMPLETE"
        );
        let index = self.completed;
        self.evidence(index, json!({"input_retired":detail.clone()}));
        self.awaiting_stop = false;
        self.complete_step(event, index, detail);
        Ok(())
    }

    fn observe_event(&mut self, event: &RuntimeEvent, seq: u64) -> Result<()> {
        ensure!(
            event.producer_id == ActorId::DisplayOS as u32
                && event.actor_id == ActorId::DisplayOS as u32
                && event.chunk_seq == seq,
            "SHELL_KEYBOARD_INPUT_PRODUCER_INVALID"
        );
        match event.event_id {
            id if id == KlogEventId::ShellReady as u32 => {
                ensure!(
                    event.event_class == EventClass::Proof as u8,
                    "SHELL_KEYBOARD_INPUT_SHELL_READY_CLASS_INVALID"
                );
                self.shell_ready = true;
            }
            id if id == KlogEventId::InputDeviceReady as u32 => {
                // Emitted after the post-interactive input initialization.
                let p = &event.payload;
                if p.len() == 24
                    && u32_at(p, 12) == INPUT_POINTER_DEVICE_ID
                    && u16_at(p, 22) == abi::input::INPUT_KIND_POINTER
                {
                    self.input_ready = true;
                }
            }
            id if id == KlogEventId::ShellCommandParsed as u32 => self.observe_command(event)?,
            id if id == KlogEventId::ShellLineEditorObserved as u32 => {
                self.observe_editor(event)?
            }
            id if id == KlogEventId::ShellPointerObserved as u32 => self.observe_pointer(event)?,
            id if id == KlogEventId::AppEffectObserved as u32 => self.observe_effect(event)?,
            id if id == KlogEventId::TraceLoss as u32
                || id == KlogEventId::ArtifactStreamInvalidated as u32 =>
            {
                bail!("SHELL_KEYBOARD_INPUT_LOSS_OR_INVALIDATION")
            }
            _ => {}
        }
        Ok(())
    }

    fn observe_chunk_inner(&mut self, bytes: &[u8], seq: u64) -> Result<()> {
        ensure!(
            self.stream.is_some()
                && seq == self.hashes.len() as u64
                && self.hashes.len() < MAX_CHUNKS
                && self.acknowledged == self.hashes.len(),
            "SHELL_KEYBOARD_INPUT_CHUNK_SEQUENCE_INVALID"
        );
        let events = parse_single_runtime_chunk_events(bytes)?;
        let last = validate_runtime_chunk_event_sequence(&events, self.last_event_seq)?;
        for event in &events {
            self.observe_event(event, seq)?;
        }
        self.last_event_seq = last;
        self.hashes
            .push(format!("sha256:{:x}", Sha256::digest(bytes)));
        self.hasher.update(bytes);
        self.bytes = self
            .bytes
            .checked_add(bytes.len() as u64)
            .context("SHELL_KEYBOARD_INPUT_BYTES_OVERFLOW")?;
        Ok(())
    }

    fn next_step(&mut self) -> Option<usize> {
        if self.failure.is_some()
            || !self.shell_ready
            || !self.input_ready
            || self.hashes.is_empty()
            || self.acknowledged != self.hashes.len()
            || self.released != self.completed
            || self.released >= PROGRAM_V2.len()
        {
            return None;
        }
        self.released += 1;
        self.transitions
            .push(json!({"kind":"step_released","step":self.released - 1,
                "step_id":PROGRAM_V2[self.released - 1].id,"after_chunk_seq":self.hashes.len() - 1}));
        Some(self.released - 1)
    }

    /// A criterion passes only when the whole program completed and every
    /// step that carries it has its evidence.
    fn criteria(&self) -> Value {
        let mut criteria = serde_json::Map::new();
        for (index, step) in PROGRAM_V2.iter().enumerate() {
            let entry = criteria
                .entry(step.criterion.to_string())
                .or_insert_with(|| json!({"verdict":"pass","steps":[]}));
            if !(self.complete() && self.completed > index && !self.evidence[index].is_empty()) {
                entry["verdict"] = json!("fail");
            }
            if let Some(steps) = entry["steps"].as_array_mut() {
                steps.push(json!({"step":index,"step_id":step.id,"evidence":self.evidence[index]}));
            }
        }
        Value::Object(criteria)
    }

    fn milestones(&self) -> Value {
        json!({"shell_ready":self.shell_ready,"input_ready":self.input_ready,
            "released_steps":self.released,"completed_steps":self.completed,
            "awaiting_stop_report":self.awaiting_stop,"stop_report":self.stop_report,
            "last_dispatch_line_seq":self.last_dispatch,"last_editor_seq":self.editor_seq,
            "last_pointer_seq":self.pointer_seq,"pointer_geometry":self.pointer_geometry.map(|g|
                json!({"row_x":g.row_x,"row_y":g.row_y,"cell_w":g.cell_w,"cell_h":g.cell_h})),
            "search_session_open":self.session.is_some(),
            "observed_chunk_count":self.hashes.len(),"acknowledged_chunk_count":self.acknowledged,
            "last_producer_event_seq":self.last_event_seq,
            "input_path_observations":self.input_path,"failure":self.failure})
    }

    fn verdict_json(&self) -> Result<Value> {
        Ok(json!({"schema":SCHEMA,
            "role":"local_runtime_diagnostic","evidence_class":"klog2_initial_export_artifact_stream",
            "execution_class":"authority-free-local-diagnostic",
            "acceptance_eligible":false,"release_proof":false,"direct_merge":false,
            "verdict":if self.complete() {"pass"} else {"fail"},
            "shows":"each typed line reached the shell parser with exactly the expected content; reverse history search started, took its query, selected a candidate without dispatch and cancelled back to the edit line and cursor, as the shell's own line editor observed; a relative pointer aimed at line cells of the edit row the guest reported pressed, dragged and released there, selecting and copying the expected text and leaving the cursor where a typed key then landed; after poweroff the driver reported both devices stopped, lines returned, DMA unmapped and the parent's completion",
            "does_not_show":"other command effects, pointer input outside the edit row, a host-side observation of the stop, or any acceptance",
            "criteria":self.criteria(),
            "program":{"program_id":PROGRAM_ID,"program_digest":program_digest()?,
                "key_events":program_key_events()?},
            "keyboard":KEYBOARD,
            "transitions":self.transitions,"raw_chunk_sha256":self.hashes,
            "payload_digest":format!("sha256:{:x}", self.hasher.clone().finalize()),
            "payload_bytes":self.bytes,"durable_chunk_count":self.hashes.len(),
            "milestones":self.milestones()}))
    }

    fn fail(&mut self, error: anyhow::Error) -> anyhow::Error {
        if self.failure.is_none() {
            self.failure = Some(format!("{error:#}"));
        }
        error
    }
}

impl InitialExportOperationWindow for ShellKeyboardInputWindowV1 {
    fn name(&self) -> &'static str {
        WINDOW_NAME
    }
    fn set_stream(&mut self, stream: TraceId128) {
        self.stream = Some(stream);
    }
    fn chunk_count(&self) -> usize {
        self.chunks.len()
    }
    fn observe_chunk(&mut self, bytes: &[u8], seq: u64) -> Result<()> {
        if self.failure.is_some() {
            bail!("SHELL_KEYBOARD_INPUT_ALREADY_FAILED");
        }
        self.observe_chunk_inner(bytes, seq)
            .map_err(|error| self.fail(error))
    }
    fn observe_ack(
        &mut self,
        ack: &ArtifactAckV1,
        record_seq: u64,
        next: u64,
        published: u64,
        status: &ArtifactStreamControlPageV1,
    ) -> Result<bool> {
        let valid = self.stream == Some(ack.stream_id)
            && ack.producer_id == ActorId::DisplayOS as u32
            && ack.chunk_seq == self.chunks.len() as u64
            && ack.host_commit_seq == self.chunks.len() as u64 + 1
            && self.hashes.len() == self.chunks.len() + 1
            && self.acknowledged + 1 == self.hashes.len()
            && published > self.cursor
            && status.header.publication_seq > self.publication
            && status.dynamic_body.last_host_commit_seq == ack.host_commit_seq;
        if !valid {
            return Err(self.fail(anyhow::anyhow!("SHELL_KEYBOARD_INPUT_ACK_PROGRESS_INVALID")));
        }
        self.acknowledged += 1;
        self.chunks.push(json!({"record_seq":record_seq,"record_consumer_cursor":next,
            "chunk_seq":ack.chunk_seq,"payload_len":ack.committed_offset,
            "payload_digest":hex::encode(ack.payload_digest.0),"host_commit_seq":ack.host_commit_seq,
            "guest_ack_consumer_cursor":published,"status_publication_seq":status.header.publication_seq}));
        self.cursor = published;
        self.publication = status.header.publication_seq;
        Ok(self.complete())
    }
    fn command_to_send(&mut self) -> Option<&[u8]> {
        None
    }
    fn input_step_to_send(&mut self) -> Option<crate::FixedInputStepV1> {
        let step = self.next_step()?;
        match self.step_batches(step) {
            Ok(batches) => Some(crate::FixedInputStepV1 { step, batches }),
            Err(error) => {
                let _ = self.fail(error);
                None
            }
        }
    }
    fn diagnostic(&self) -> Value {
        json!({"milestones":self.milestones(),"transitions":self.transitions})
    }
    fn report(&self, descriptor: &ArtifactStreamDescriptorV1, binding: Value) -> Value {
        let mut report = self.verdict_json().unwrap_or_else(|error| {
            json!({"schema":SCHEMA,"verdict":"fail","error":format!("{error:#}"),
                "acceptance_eligible":false,"release_proof":false,"direct_merge":false})
        });
        report["binding"] = binding;
        report["expected_operation"] = expected_operation().unwrap_or(Value::Null);
        report["stream_descriptor"] = json!({"stream_id":hex::encode(descriptor.stream_id.0),
            "producer_id":descriptor.producer_id,
            "descriptor_digest":format!("sha256:{}", hex::encode(descriptor.descriptor_digest.0))});
        report["chunks"] = json!(self.chunks);
        report["window"] = json!("descriptor_to_stop_report_ack");
        report
    }
}

#[cfg(test)]
#[path = "shell_keyboard_input_tests.rs"]
mod tests;
