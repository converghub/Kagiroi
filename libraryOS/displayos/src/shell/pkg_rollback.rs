//! The supervisor rolled a version back: tell the package store.
//!
//! The live-swap supervisor (`apps/live_swap/swapd.py`, the terminal job
//! `kagiroi-live-swap`) puts a version that `pkg add` handed it on trial and
//! goes back to the previous version when the trial fails. The supervisor is a
//! Linux process and cannot reach the store disk; DisplayOS already carries
//! the hand-off to it (`pkg add` writes the bundle to its input), so the way
//! back is the same job's output: on a rollback of a version that came from
//! the store, the supervisor writes one line that starts with
//! [`STORE_REQUEST`] (it is not shown on the terminal, [`Splitter`]).
//! DisplayOS then, under the store's writer rules that StorageOS checks:
//!
//! 1. appends a rollback record (`kagiroi-pkg-rollback-v1`) and an index that
//!    adds it (index version 3),
//! 2. writes the unused superblock slot with that index and, when the
//!    previous generation differs from the current one only in that package
//!    and has the version the supervisor went back to, the previous
//!    generation made current (what `pkg undo` writes).
//!
//! The answer goes to the serial log (`[PKG][JSON]`, `kagiroi.pkg.rollback.v1`)
//! and back to the supervisor's input (`{"op":"store_result",...}`), which
//! adds it to its own record. Later `pkg add` asks a person before it puts
//! the same version in again (`PKG_POLICY_ROLLED_BACK`).
//!
//! Pure code: the caller gives the disk (`super::Disk`).

use super::{
    Disk, DiskImage, Refusal, SECTOR, SUPERVISOR_JOB, coded, js, no_disk, open_disk, staged,
    write_slot,
};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use kagiroi_pkg_format::image::{CurrentGeneration, IMAGE_BLOCK_BYTES};
use kagiroi_pkg_format::rollback::{self, RollbackRecord};
use kagiroi_pkg_format::{Profile, Sha256Digest};

/// The start of the supervisor's line that asks the store to follow a
/// rollback: `\x01kagiroi-store rollback <service> <version> <back_to>
/// <profile> <generation> <session> <seq> <at_unix_ms|-> <reason>`.
pub(crate) const STORE_REQUEST: &str = "\u{1}kagiroi-store ";
/// The longest such line kept back from the terminal.
const MAX_REQUEST: usize = 512;

/// A rollback the supervisor reported.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct StoreRequest {
    pub(crate) service: String,
    /// The version that failed its trial.
    pub(crate) version: String,
    /// The version the supervisor went back to.
    pub(crate) back_to: String,
    /// Where `pkg add` put the version (the hand-off's `store`).
    pub(crate) profile: Profile,
    pub(crate) generation: u64,
    pub(crate) session: String,
    pub(crate) seq: u64,
    pub(crate) at_unix_ms: Option<u64>,
    pub(crate) reason: String,
    /// Who went back.
    pub(crate) by: &'static str,
}

/// Reads the words after [`STORE_REQUEST`].
pub(crate) fn parse_request(text: &str) -> Result<StoreRequest, &'static str> {
    let words: Vec<&str> = text.trim_end_matches(['\r', '\n']).split(' ').collect();
    let [
        "rollback",
        service,
        version,
        back_to,
        profile,
        generation,
        session,
        seq,
        at,
        reason,
    ] = words.as_slice()
    else {
        return Err("rollback と 9 つの語");
    };
    let number = |word: &str| {
        (!word.is_empty() && word.bytes().all(|b| b.is_ascii_digit()) && word.len() <= 19)
            .then(|| word.parse::<u64>().ok())
            .flatten()
    };
    let request = StoreRequest {
        service: service.to_string(),
        version: version.to_string(),
        back_to: back_to.to_string(),
        profile: Profile::parse(profile)
            .filter(|profile| Profile::ALL.contains(profile))
            .ok_or("profile は system か user")?,
        generation: number(generation).ok_or("世代の番号")?,
        session: session.to_string(),
        seq: number(seq).ok_or("seq")?,
        at_unix_ms: match *at {
            "-" => None,
            at => Some(number(at).ok_or("時刻")?),
        },
        reason: reason.to_string(),
        by: SUPERVISOR_JOB,
    };
    if !kagiroi_pkg_format::names::package_name_ok(&request.service)
        || !kagiroi_pkg_format::names::version_ok(&request.version)
        || !kagiroi_pkg_format::names::version_ok(&request.back_to)
        || !rollback::session_ok(&request.session)
        || !rollback::reason_ok(&request.reason)
        || request.generation == 0
    {
        return Err("名前・版・session・理由の決まり");
    }
    Ok(request)
}

/// Takes the supervisor's [`STORE_REQUEST`] lines out of its output: a line
/// that starts with `\x01` is held until its end; a whole request goes to
/// `request`, anything else goes on to the terminal as it was.
#[derive(Debug, Default)]
pub(crate) struct Splitter {
    mid_line: bool,
    held: Option<Vec<u8>>,
}

impl Splitter {
    /// The bytes of `bytes` for the terminal.
    pub(crate) fn feed(&mut self, bytes: &[u8], request: &mut dyn FnMut(&str)) -> Vec<u8> {
        let mut out = Vec::with_capacity(bytes.len());
        for &byte in bytes {
            if let Some(held) = self.held.as_mut() {
                held.push(byte);
                if byte == b'\n' {
                    let line = self.held.take().unwrap_or_default();
                    match core::str::from_utf8(&line)
                        .ok()
                        .and_then(|l| l.strip_prefix(STORE_REQUEST))
                    {
                        Some(words) => request(words),
                        None => out.extend_from_slice(&line),
                    }
                    self.mid_line = false;
                } else if held.len() > MAX_REQUEST {
                    // Not a request after all: give it back as it came.
                    out.extend(self.held.take().unwrap_or_default());
                    self.mid_line = true;
                }
                continue;
            }
            if !self.mid_line && byte == 0x01 {
                self.held = Some(alloc::vec![byte]);
                continue;
            }
            out.push(byte);
            self.mid_line = byte != b'\n';
        }
        out
    }
}

/// What became of a request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Outcome {
    /// `rolled_back` (record written and the previous generation current),
    /// `marked` (record written, generation kept: `why` says why) or
    /// `unchanged` (nothing written: `why` says why).
    pub(crate) state: &'static str,
    pub(crate) why: Option<String>,
    pub(crate) from: Option<u64>,
    pub(crate) to: Option<u64>,
    pub(crate) record: Option<Sha256Digest>,
    pub(crate) sequence: Option<u64>,
    pub(crate) slot: Option<usize>,
}

impl Outcome {
    fn unchanged(why: impl Into<String>) -> Self {
        Self {
            state: "unchanged",
            why: Some(why.into()),
            from: None,
            to: None,
            record: None,
            sequence: None,
            slot: None,
        }
    }
}

/// Writes `bytes` (whole blocks) at byte `offset` of the image, 4 KiB at a
/// time (one storage request carries at most 8 sectors).
pub(super) fn append(image: &mut DiskImage<'_>, offset: u64, bytes: &[u8]) -> Result<(), Refusal> {
    for (n, chunk) in bytes.chunks(IMAGE_BLOCK_BYTES as usize).enumerate() {
        let at = image.base + offset + n as u64 * IMAGE_BLOCK_BYTES;
        image.disk.write(at / SECTOR, chunk).map_err(|why| {
            coded(
                "PKG_GUEST_WRITE_REFUSED",
                format!("置き場に書き足せない: {why}"),
                "pkg status で置き場を読み直し、pkg undo で前の世代に戻す",
            )
        })?;
    }
    Ok(())
}

/// Follows the supervisor's rollback in the store on `disk`.
pub(crate) fn apply(request: &StoreRequest, disk: &mut dyn Disk) -> Result<Outcome, Refusal> {
    let mut view = open_disk(disk)?.ok_or_else(no_disk)?;
    let marks = view.reader.rollbacks().map_err(|e| {
        coded(
            e.code(),
            format!("戻した記録: {e}"),
            "ホストで kagiroi-pkg image verify --disk を実行する",
        )
    })?;
    if marks
        .iter()
        .any(|r| r.session == request.session && r.seq == request.seq)
    {
        return Ok(Outcome::unchanged("同じ監督の記録の戻しは、もう書いてある"));
    }
    let profile = request.profile;
    let (generation, _) = super::View::current(&mut view, profile)?;
    let Some(package) = generation
        .packages
        .iter()
        .find(|p| p.name == request.service)
        .cloned()
    else {
        return Ok(Outcome::unchanged(format!(
            "{} の今の世代 {} に {} が無い",
            profile.as_str(),
            generation.number,
            request.service
        )));
    };
    if package.version != request.version {
        return Ok(Outcome::unchanged(format!(
            "今の世代の {} は {}（戻したのは {}。置き場から入れた版でない）",
            request.service, package.version, request.version
        )));
    }
    // The previous generation is made current only when it is the one the
    // supervisor went back to: the same packages but this one, which is at
    // the version the supervisor runs now.
    let mut switch_to = None;
    let mut why = None;
    if generation.number != request.generation {
        why = Some(format!(
            "今の世代 {} が、入れたときの世代 {} と違う（ほかの変更のあと）",
            generation.number, request.generation
        ));
    } else if let Some(previous) = generation.previous {
        let before = super::View::generation(&mut view, profile, previous.number)?;
        let back = before.packages.iter().find(|p| p.name == request.service);
        let others_same = generation
            .packages
            .iter()
            .filter(|p| p.name != request.service)
            .all(|p| {
                before
                    .packages
                    .iter()
                    .any(|b| b.name == p.name && b.id == p.id)
            })
            && before
                .packages
                .iter()
                .filter(|b| b.name != request.service)
                .all(|b| generation.packages.iter().any(|p| p.name == b.name));
        match back {
            Some(back) if back.version == request.back_to && others_same => {
                switch_to = Some(CurrentGeneration {
                    number: previous.number,
                    id: previous.id,
                });
            }
            Some(back) if back.version != request.back_to => {
                why = Some(format!(
                    "前の世代 {} の {} は {}（監督が戻った先は {}）",
                    previous.number, request.service, back.version, request.back_to
                ));
            }
            None => {
                why = Some(format!(
                    "前の世代 {} に {} が無い",
                    previous.number, request.service
                ));
            }
            Some(_) => {
                why = Some(format!(
                    "前の世代 {} とは、ほかのパッケージも違う",
                    previous.number
                ));
            }
        }
    } else {
        why = Some(format!("世代 {} に前の世代が無い", generation.number));
    }
    let current = *view.reader.superblock();
    // Behind the used range, and behind an update the host staged there.
    let append_block = staged(&mut view)
        .map_or(current.used_blocks, |next| {
            next.used_blocks.max(current.used_blocks)
        })
        .max(current.used_blocks);
    let record = RollbackRecord {
        profile,
        package: package.id,
        name: request.service.clone(),
        version: request.version.clone(),
        back_to: request.back_to.clone(),
        from_generation: generation.number,
        to_generation: switch_to.map(|g| g.number),
        reason: request.reason.clone(),
        by: request.by.to_string(),
        session: request.session.clone(),
        seq: request.seq,
        at_unix_ms: request.at_unix_ms,
        sequence: current.sequence + 1,
    };
    let plan = rollback::plan(
        view.reader.slot(),
        &current,
        view.reader.index(),
        &record,
        switch_to,
        append_block,
    )
    .map_err(|e| {
        coded(
            "PKG_GUEST_ROLLBACK_PLAN",
            format!("戻した記録を書く手順が決まりに合わない: {e}"),
            "pkg status で置き場を読み直し、pkg undo で前の世代に戻す",
        )
    })?;
    for (offset, bytes) in &plan.appends {
        append(view.reader.source_mut(), *offset, bytes)?;
    }
    write_slot(&mut view, plan.slot, &plan.slot_bytes)?;
    Ok(Outcome {
        state: if switch_to.is_some() {
            "rolled_back"
        } else {
            "marked"
        },
        why,
        from: Some(generation.number),
        to: switch_to.map(|g| g.number),
        record: Some(plan.record_id),
        sequence: Some(plan.superblock.sequence),
        slot: Some(plan.slot),
    })
}

fn opt_u64(value: Option<u64>) -> String {
    value.map_or("null".to_string(), |n| n.to_string())
}

/// The answer for the serial log: `kagiroi.pkg.rollback.v1`, one line.
pub(crate) fn outcome_json(request: &StoreRequest, result: &Result<Outcome, Refusal>) -> String {
    let (state, code, why, outcome) = match result {
        Ok(o) => (o.state, "null".to_string(), o.why.clone(), Some(o)),
        Err(Refusal::Coded { code, message, .. }) => {
            ("failed", js(code), Some(message.clone()), None)
        }
        Err(other) => (
            "failed",
            js("PKG_GUEST_FAILED"),
            Some(other.message()),
            None,
        ),
    };
    format!(
        "{{\"schema\":\"kagiroi.pkg.rollback.v1\",\"state\":{},\"code\":{code},\"why\":{},\"service\":{},\"version\":{},\"back_to\":{},\"profile\":{},\"from\":{},\"to\":{},\"record\":{},\"sequence\":{},\"slot\":{},\"supervisor\":{{\"session\":{},\"seq\":{},\"at_unix_ms\":{}}},\"reason\":{},\"role\":\"diagnostic_fallback\",\"acceptance_eligible\":false,\"release_proof\":false}}\n",
        js(state),
        why.as_deref().map_or("null".to_string(), js),
        js(&request.service),
        js(&request.version),
        js(&request.back_to),
        js(request.profile.as_str()),
        opt_u64(outcome.and_then(|o| o.from)),
        opt_u64(outcome.and_then(|o| o.to)),
        outcome
            .and_then(|o| o.record)
            .map_or("null".to_string(), |r| js(&r.to_text())),
        opt_u64(outcome.and_then(|o| o.sequence)),
        outcome
            .and_then(|o| o.slot)
            .map_or("null".to_string(), |s| s.to_string()),
        js(&request.session),
        request.seq,
        opt_u64(request.at_unix_ms),
        js(&request.reason),
    )
}

/// The line for the supervisor's input: the same answer as a request it
/// records (`{"op":"store_result",...}`).
pub(crate) fn supervisor_line(request: &StoreRequest, result: &Result<Outcome, Refusal>) -> String {
    let json = outcome_json(request, result);
    // `{"schema":...` → `{"op":"store_result","schema":...`
    format!("{{\"op\":\"store_result\",{}", &json[1..])
}
