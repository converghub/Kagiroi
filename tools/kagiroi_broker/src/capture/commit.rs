//! The irreversible file portion of a decided capture. Both the original
//! owner and stale-owner recovery use this exact state machine. No missing
//! control record is synthesized, and no preimage is restored after decision.
use super::{Paths, Snapshot, invalid, journal};
use crate::{fsio, native_resources::PreparedFile, protected_data as data};
use serde_json::{Value, json};
use std::{fs, io, path::Path};

pub(crate) fn decision(value: &Value) -> io::Result<Value> {
    journal::core(value)?;
    if !matches!(value["state"].as_str(), Some("commit_ready" | "terminal")) {
        return Err(invalid("capture commit decision missing"));
    }
    let mut result = value.clone();
    result["state"] = json!("commit_ready");
    result["complete"] = json!(false);
    Ok(result)
}

fn present(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

struct View {
    journal: Value,
    control_stage: bool,
    control: bool,
    anchor: bool,
}

#[allow(clippy::too_many_arguments)]
fn inspect(
    p: &Paths,
    expected: &Value,
    captured: &Snapshot,
    stage: &PreparedFile,
    payload: &PreparedFile,
    fence: &mut impl FnMut() -> io::Result<()>,
    progress: &mut impl FnMut() -> io::Result<()>,
) -> io::Result<View> {
    fence()?;
    let expected = decision(expected)?;
    let current = journal::frontier(&p.journal)?;
    if decision(&current)? != expected {
        return Err(invalid("capture commit decision changed"));
    }
    let core = journal::core(&expected)?;
    let control_file = journal::commit_file(&expected)?;
    if control_file.path != p.control_stage
        || !control_file.directory.unchanged(true)
        || stage.path != p.stage
        || !stage.directory.unchanged(false)
        || payload.path != p.payload
        || !payload.directory.unchanged(true)
    {
        return Err(invalid("capture commit resource namespace changed"));
    }
    let transaction = super::transaction_contract(p, &core, &expected["transaction_identity"]);
    if fsio::sha256_label(fsio::canonical_json(&transaction).as_bytes())
        != expected["transaction_digest"]
    {
        return Err(invalid("capture commit transaction changed"));
    }
    stage.identity_at(&p.canonical, &[1])?;
    if Snapshot::read_with(&p.canonical, &[1], progress)? != *captured
        || captured.digest != core["staged_digest"]
        || captured.len != core["staged_byte_len"]
    {
        return Err(invalid("capture commit preserves foreign canonical"));
    }
    payload.identity_at(&p.payload, &[1])?;
    let immutable = Snapshot::read_with(&p.payload, &[1], progress)?;
    if immutable.digest != captured.digest
        || immutable.len != captured.len
        || immutable.mode != 0o600
    {
        return Err(invalid("capture commit immutable payload changed"));
    }
    for absent in [
        &p.stage,
        &p.quarantine,
        &p.capsule,
        &p.capsule_dir,
        &p.control_stage.with_extension("stage.json"),
        &p.control_stage.with_extension("write.json"),
    ] {
        if present(absent)? {
            return Err(invalid("capture commit unexpected file frontier"));
        }
    }
    let control_stage = present(&p.control_stage)?;
    let control = present(&p.control)?;
    let count = u64::from(control_stage) + u64::from(control);
    if count == 0 {
        return Err(invalid("capture commit control missing"));
    }
    let expected_control = json!({"schema":"kagiroi.build_flight_broker.captured_stdout_terminal_commit.v2","contract":"BuildFlightBrokerV1.CapturedStdoutTerminalCommitV2","state":"committed","transaction_identity":expected["transaction_identity"],"transaction_digest":expected["transaction_digest"],"result_path":p.owner.join("result.json"),"result_digest":expected["result_digest"],"publication_path":p.owner.join("publication.json"),"publication_digest":expected["publication_digest"],"immutable_payload_path":p.payload,"immutable_payload_digest":captured.digest,"immutable_payload_byte_len":captured.len,"journal_path":p.journal,"complete":true,"acceptance_eligible":false,"release_proof":false});
    for (path, exists) in [(&p.control_stage, control_stage), (&p.control, control)] {
        if exists {
            let identity = control_file.identity_at(path, &[count])?;
            let bytes = fsio::stable_read(path, fsio::MAX_RECEIPT_BYTES, &[count], Some(0o600))?;
            if fsio::sha256_label(&bytes) != expected["terminal_commit_digest"]
                || data::unique_json(&bytes)? != expected_control
                || !identity.unchanged(path)
            {
                return Err(invalid("capture commit control binding changed"));
            }
        }
    }
    let old = Snapshot::from_old(&core["old_state"])?;
    let anchor = present(&p.anchor)?;
    if anchor {
        if old.as_ref() != Some(&Snapshot::read_with(&p.anchor, &[1], progress)?) {
            return Err(invalid("capture commit preserves foreign anchor"));
        }
    } else if old.is_some() && !control {
        return Err(invalid("capture commit preimage retired before control"));
    }
    if current["state"] == "terminal" && (!control || control_stage || anchor) {
        return Err(invalid("capture terminal cleanup incomplete"));
    }
    fence()?;
    Ok(View {
        journal: current,
        control_stage,
        control,
        anchor,
    })
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn validate_frontier(
    p: &Paths,
    expected: &Value,
    captured: &Snapshot,
    stage: &PreparedFile,
    payload: &PreparedFile,
    fence: &mut impl FnMut() -> io::Result<()>,
    progress: &mut impl FnMut() -> io::Result<()>,
    closed: bool,
) -> io::Result<()> {
    let view = inspect(p, expected, captured, stage, payload, fence, progress)?;
    if closed && view.journal["state"] != "terminal" {
        return Err(invalid("capture commit not closed"));
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn finish(
    p: &Paths,
    expected: &Value,
    captured: &Snapshot,
    stage: &PreparedFile,
    payload: &PreparedFile,
    fence: &mut impl FnMut() -> io::Result<()>,
    progress: &mut impl FnMut() -> io::Result<()>,
) -> io::Result<Value> {
    finish_with(
        p,
        expected,
        captured,
        stage,
        payload,
        fence,
        progress,
        &mut |_| Ok(()),
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn finish_with(
    p: &Paths,
    expected: &Value,
    captured: &Snapshot,
    stage: &PreparedFile,
    payload: &PreparedFile,
    fence: &mut impl FnMut() -> io::Result<()>,
    progress: &mut impl FnMut() -> io::Result<()>,
    edge: &mut impl FnMut(&str) -> io::Result<()>,
) -> io::Result<Value> {
    inspect(p, expected, captured, stage, payload, fence, progress)?;
    journal::resume(&p.journal, &journal::core(expected)?, fence)?;
    for _ in 0..5 {
        let view = inspect(p, expected, captured, stage, payload, fence, progress)?;
        fence()?;
        if !view.control {
            fs::hard_link(&p.control_stage, &p.control)?;
            fsio::fsync_dir(&p.flight)?;
            edge("control_linked")?;
        } else if view.control_stage {
            fs::remove_file(&p.control_stage)?;
            fsio::fsync_dir(&p.flight)?;
            edge("control_stage_retired")?;
        } else if view.anchor {
            fs::remove_file(&p.anchor)?;
            fsio::fsync_dir(p.anchor.parent().unwrap())?;
            edge("preimage_anchor_retired")?;
        } else if view.journal["state"] != "terminal" {
            let mut terminal = view.journal.clone();
            terminal["state"] = json!("terminal");
            terminal["complete"] = json!(true);
            journal::write_guarded(&p.journal, Some(&view.journal), &terminal, fence)?;
            edge("journal_terminal")?;
        } else {
            journal::require_settled(&p.journal)?;
            return Ok(view.journal);
        }
    }
    Err(invalid("capture commit frontier bound exceeded"))
}
