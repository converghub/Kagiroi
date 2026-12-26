//! The words for what the Mac recorded. Each sentence names only what its
//! record says; what is not known is said as not known.

extern crate alloc;

use alloc::vec::Vec;
use core::fmt::Write as _;

use libos_common::host_view::{
    HostViewEntranceV1, HostViewFactsV1, HostViewGenerationV1, HostViewOperationStateV1,
    HostViewOperationV1, HostViewProviderV1, HostViewRecordV1, HostViewResidentV1, HostViewRowV1,
    HostViewSourceV1, HostViewStepV1, HostViewStopV1, HostViewVerificationV1,
};

use super::lane::waits;
use super::{MacText, ShellMacChangeV1, ShellMacLaneV1, ShellMacNoticeV1, ShellMacV1};

/// The sentence of a desktop that has no copy at all.
const NO_LANE: &str = "この起動は、Macの作業画面につながっていません。つなぐには、Macで --workbench を付けて起動します。";

/// The sign for a state: shape first, then a word, then a color.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mark {
    /// Takes part.
    Dot,
    /// An operation was accepted.
    Dots,
    /// An operation was recorded as started.
    Ring,
    /// A verification runs.
    RingDot,
    /// Something waits for the owner.
    Bar,
    StopRequested,
    StopConfirmed,
    /// Not known: a stop that is not confirmed, a result that is missing.
    Broken,
    /// Old, or not renewed.
    Outline,
}

/// The beginning of a name, cut at `max` characters.
fn short(name: &str, max: usize) -> MacText<64> {
    let mut out = MacText::EMPTY;
    for (at, ch) in name.chars().enumerate() {
        if at == max {
            let _ = out.write_str("…");
            break;
        }
        let _ = out.write_char(ch);
    }
    out
}

fn active(row: &HostViewRowV1) -> bool {
    row.resident == HostViewResidentV1::Active && !row.expired
}

fn started(row: &HostViewRowV1) -> Option<HostViewOperationV1> {
    match row.operation {
        Some((kind, HostViewOperationStateV1::Started)) => Some(kind),
        _ => None,
    }
}

fn accepted(row: &HostViewRowV1) -> bool {
    matches!(row.operation, Some((_, HostViewOperationStateV1::Accepted)))
}

fn verifying(row: &HostViewRowV1) -> bool {
    row.verification == HostViewVerificationV1::Running
        || started(row) == Some(HostViewOperationV1::Validate)
}

/// True when the top bar has something to say about these facts.
pub(super) fn something_to_show(facts: &HostViewFactsV1) -> bool {
    waits(facts.owner_step) || facts.rows().iter().any(|row| active(row) || row_open(row))
}

/// A permit that ended and still has something open.
fn row_open(row: &HostViewRowV1) -> bool {
    row.operation.is_some()
        || matches!(
            row.stop,
            HostViewStopV1::Requested | HostViewStopV1::Unconfirmed
        )
        || waits(row.waiting)
}

/// How a person in a seat of the top bar stands, said by shape first: a
/// filled sign for one that called (`Moving`), a ring for one that was let
/// in and has not called yet (`Waiting`), a faint point for one that is
/// gone or not known now (`Away`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SeatState {
    Moving,
    Waiting,
    Away,
}

/// One person of the top bar: whose mark, the name the owner gave, and how
/// they stand.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Seat {
    pub provider: HostViewProviderV1,
    pub name: MacText<64>,
    pub state: SeatState,
    /// Its permit has something the owner should look at.
    pub attention: bool,
    /// The point of its mark that lights up when its record goes on, and
    /// when that happened (`ShellMacV1::contact_ms`).
    pub twinkle: u8,
    pub contact_ms: u64,
}

/// What the top bar shows of the Mac's side: a seat per person, at most
/// three, or one empty seat; and what waits for the owner.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Seats {
    pub seats: [Option<Seat>; 3],
    /// The word of the empty seat, when nobody is shown: the place itself
    /// ("外部AI"), or that the copy stopped.
    pub empty: Option<&'static str>,
    /// What waits for the owner ("申請 1", "確認待ち"), and since when.
    pub ask: Option<MacText<32>>,
    pub asked_ms: u64,
    /// The copy is old or not there: everything is drawn faint.
    pub faint: bool,
}

impl Seats {
    pub fn count(&self) -> usize {
        self.seats.iter().flatten().count()
    }
}

/// True when something waits for the owner: an application, or a step.
pub(super) fn asks(facts: &HostViewFactsV1) -> bool {
    facts.pending_applications > 0 || waits(facts.owner_step)
}

/// The badge of what waits: the applications counted, any other step as
/// one word.
fn ask_badge(facts: &HostViewFactsV1) -> Option<MacText<32>> {
    if facts.owner_step == HostViewStepV1::Application || facts.pending_applications > 0 {
        let count = facts
            .pending_applications
            .max(if facts.owner_step == HostViewStepV1::Application {
                facts.owner_step_count
            } else {
                0
            })
            .max(1);
        return Some(MacText::of(format_args!("申請 {count}")));
    }
    waits(facts.owner_step).then(|| MacText::of(format_args!("確認待ち")))
}

fn seat_of(row: &HostViewRowV1, lane: ShellMacLaneV1, contact_ms: u64) -> Seat {
    let state = if lane == ShellMacLaneV1::Lost || !active(row) {
        SeatState::Away
    } else if row.rung >= 4 || row.operation.is_some() {
        SeatState::Moving
    } else {
        SeatState::Waiting
    };
    Seat {
        provider: row.provider,
        name: short(row.name.as_str(), 6),
        state,
        attention: row_state(row, lane).2,
        twinkle: (row.sequence % 9) as u8,
        contact_ms,
    }
}

/// The seats of the top bar. A desktop that receives the copy keeps a seat
/// even while nobody takes part; one without it, or with the copy hidden,
/// shows none.
pub fn shell_mac_seats(mac: &ShellMacV1) -> Option<Seats> {
    let mut out = Seats {
        seats: [None; 3],
        empty: None,
        ask: None,
        asked_ms: 0,
        faint: true,
    };
    if mac.hidden {
        return None;
    }
    match mac.lane {
        ShellMacLaneV1::Off | ShellMacLaneV1::Busy => return None,
        ShellMacLaneV1::Listening => {
            out.empty = Some("外部AI");
            return Some(out);
        }
        ShellMacLaneV1::OtherBoot => {
            out.empty = Some("表示停止");
            return Some(out);
        }
        ShellMacLaneV1::Live | ShellMacLaneV1::Late | ShellMacLaneV1::Lost => {}
    }
    let reachable = mac.facts.source == HostViewSourceV1::Reachable;
    out.faint = mac.lane != ShellMacLaneV1::Live || !reachable;
    let rows = if reachable { mac.facts.rows() } else { &[] };
    for (at, row) in rows.iter().enumerate().take(3) {
        out.seats[at] = Some(seat_of(row, mac.lane, mac.contact_ms[at]));
    }
    if rows.is_empty() {
        out.empty = Some("外部AI");
    }
    if !out.faint {
        out.ask = ask_badge(&mac.facts);
        out.asked_ms = mac.asked_ms;
    }
    Some(out)
}

/// The one sentence at the left end of the bottom bar, while the desktop's
/// own services have nothing to say there.
pub fn shell_mac_sentence(mac: &ShellMacV1) -> Option<(Mark, MacText<192>)> {
    if mac.hidden {
        return None;
    }
    if mac.lane == ShellMacLaneV1::Live && mac.facts.source == HostViewSourceV1::Reachable {
        let sentence = waiting_sentence(mac);
        if sentence.is_some() {
            return sentence;
        }
    }
    let ends = mac.session_ends_unix_ms;
    let left_ms = ends.checked_sub(mac.now_unix_ms())?;
    (ends != 0 && left_ms <= 600_000).then(|| {
        let (hour, minute) = clock(ends, mac.tz_offset_min);
        (
            Mark::Bar,
            MacText::of(format_args!("この画面は {hour}:{minute:02} に終わります")),
        )
    })
}

fn waiting_sentence(mac: &ShellMacV1) -> Option<(Mark, MacText<192>)> {
    let facts = &mac.facts;
    let count = facts.owner_step_count.max(1);
    let named = |step: HostViewStepV1| {
        facts
            .rows()
            .iter()
            .find(|row| row.waiting == step)
            .map_or(MacText::EMPTY, |row| short(row.name.as_str(), 12))
    };
    let text = match facts.owner_step {
        HostViewStepV1::None => return None,
        HostViewStepV1::StopUnconfirmed => {
            return Some((
                Mark::Broken,
                MacText::of(format_args!("停止を確認できません")),
            ));
        }
        HostViewStepV1::UnknownResult => {
            return Some((
                Mark::Broken,
                MacText::of(format_args!("結果が分からない操作があります")),
            ));
        }
        HostViewStepV1::Application => {
            MacText::of(format_args!("参加の申請が{count}件、あなたを待っています"))
        }
        HostViewStepV1::Review => {
            let name = named(HostViewStepV1::Review);
            if name.as_str().is_empty() {
                MacText::of(format_args!("変更が、あなたの確認を待っています"))
            } else {
                MacText::of(format_args!(
                    "{}の変更が、あなたの確認を待っています",
                    name.as_str()
                ))
            }
        }
        HostViewStepV1::ReflectionHold => {
            MacText::of(format_args!("変更の反映が、あなたの確認を待っています"))
        }
        HostViewStepV1::WriterMissing => MacText::of(format_args!("書き込み担当がいません")),
        HostViewStepV1::GenerationEnding => {
            let left_ms = facts
                .generation_ends_unix_ms
                .saturating_sub(mac.now_unix_ms());
            MacText::of(format_args!(
                "作業サーバーはあと{}分で終わります",
                minutes_up(left_ms)
            ))
        }
    };
    Some((Mark::Bar, text))
}

/// Minutes left, rounded up: never "0 minutes" while there is time.
fn minutes_up(ms: u64) -> u64 {
    ms.div_ceil(60_000).max(1)
}

// ---- what changed between two frames --------------------------------------------

fn notice(attention: bool, mark: Mark, now_ms: u64, text: MacText<96>) -> ShellMacNoticeV1 {
    ShellMacNoticeV1 {
        text,
        attention,
        mark,
        at_ms: now_ms,
    }
}

pub(super) fn stale_notice(now_ms: u64) -> ShellMacNoticeV1 {
    notice(
        true,
        Mark::Outline,
        now_ms,
        MacText::of(format_args!("Mac｜更新が止まりました")),
    )
}

pub(super) fn ending_notice(left_ms: u64, now_ms: u64) -> ShellMacNoticeV1 {
    notice(
        false,
        Mark::Bar,
        now_ms,
        MacText::of(format_args!(
            "Mac｜作業サーバーはあと{}分で終わります",
            minutes_up(left_ms)
        )),
    )
}

/// The heaviest change from one snapshot to the next; a frame tells at most
/// one.
pub(super) fn notice_between(
    before: &HostViewFactsV1,
    after: &HostViewFactsV1,
    now_ms: u64,
) -> Option<ShellMacNoticeV1> {
    let plain = |attention, mark, text: &str| {
        Some(notice(
            attention,
            mark,
            now_ms,
            MacText::of(format_args!("Mac｜{text}")),
        ))
    };
    let was = |row: &HostViewRowV1| {
        before
            .rows()
            .iter()
            .find(|old| row.row_key != [0; 8] && old.row_key == row.row_key)
    };
    let pairs = || {
        after
            .rows()
            .iter()
            .filter_map(|row| was(row).map(|old| (old, row)))
    };
    let turned =
        |stop: HostViewStopV1| pairs().any(|(old, row)| old.stop != stop && row.stop == stop);

    if turned(HostViewStopV1::Unconfirmed) {
        return plain(true, Mark::Broken, "停止を確認できません");
    }
    if after.unknown_results > before.unknown_results {
        return plain(true, Mark::Broken, "結果が分からない操作があります");
    }
    let verified = |outcome: HostViewVerificationV1| {
        pairs().find(|(old, row)| {
            row.verification == outcome
                && (old.verification != outcome
                    || old.verification_revision != row.verification_revision)
        })
    };
    let revision = |row: &HostViewRowV1| row.verification_revision.unwrap_or(row.revision);
    if let Some((_, row)) = verified(HostViewVerificationV1::FailedCurrent) {
        return Some(notice(
            true,
            Mark::Broken,
            now_ms,
            MacText::of(format_args!(
                "Mac｜検証に通りませんでした（版{}）",
                revision(row)
            )),
        ));
    }
    if turned(HostViewStopV1::Confirmed) {
        return plain(false, Mark::StopConfirmed, "書き込みが止まりました");
    }
    // Present and recorded as having left, or no longer among the open
    // permits: the copy does not say why, and neither does the sentence.
    if let Some((_, row)) = pairs().find(|(old, row)| {
        old.resident == HostViewResidentV1::Active && row.resident == HostViewResidentV1::Left
    }) {
        return Some(named_notice(row, "が退出しました", now_ms));
    }
    if pairs().any(|(old, row)| old.rung < 5 && row.rung == 5) {
        return plain(false, Mark::Dot, "最初の操作が記録されました");
    }
    if let Some((_, row)) = verified(HostViewVerificationV1::PassedCurrent) {
        return Some(notice(
            false,
            Mark::Dot,
            now_ms,
            MacText::of(format_args!(
                "Mac｜検証に合格しました（版{}）",
                revision(row)
            )),
        ));
    }
    None
}

fn named_notice(row: &HostViewRowV1, what: &str, now_ms: u64) -> ShellMacNoticeV1 {
    notice(
        false,
        Mark::Dot,
        now_ms,
        MacText::of(format_args!(
            "Mac｜{}{what}",
            short(row.name.as_str(), 12).as_str()
        )),
    )
}

// ---- one permit ------------------------------------------------------------------

/// The word and the sign of a permit in the sheet and in `ai`.
pub(super) fn row_state(row: &HostViewRowV1, lane: ShellMacLaneV1) -> (Mark, &'static str, bool) {
    if lane == ShellMacLaneV1::Lost {
        return (Mark::Outline, "不明", false);
    }
    if row.record == HostViewRecordV1::LastVerified {
        return (Mark::Outline, "記録を確かめられません", true);
    }
    if row.stop == HostViewStopV1::Unconfirmed || row.waiting == HostViewStepV1::StopUnconfirmed {
        return (Mark::Broken, "停止未確認", true);
    }
    if row.waiting == HostViewStepV1::UnknownResult {
        return (Mark::Broken, "結果不明", true);
    }
    if row.stop == HostViewStopV1::Requested {
        return (Mark::StopRequested, "停止を依頼済み", false);
    }
    match row.resident {
        HostViewResidentV1::Active if row.expired => return (Mark::Outline, "期限切れ", false),
        HostViewResidentV1::Active => {}
        HostViewResidentV1::Left => return (Mark::Outline, "退出しました", false),
        HostViewResidentV1::Revoked => return (Mark::Outline, "取り消しました", false),
        HostViewResidentV1::Expired => return (Mark::Outline, "期限切れ", false),
    }
    if row.waiting == HostViewStepV1::Review {
        return (Mark::Bar, "あなたの確認待ち", true);
    }
    if row.waiting == HostViewStepV1::ReflectionHold {
        return (Mark::Bar, "反映の保留", true);
    }
    if verifying(row) {
        return (Mark::RingDot, "検証中", false);
    }
    if started(row).is_some() {
        return (Mark::Ring, "作業中", false);
    }
    if accepted(row) {
        return (Mark::Dots, "受付済み", false);
    }
    if row.handoff_open {
        return (Mark::Dots, "交代中", false);
    }
    if row.stop == HostViewStopV1::Confirmed {
        return (Mark::StopConfirmed, "停止を確認", false);
    }
    if !row.attached && row.rung < 3 {
        return (Mark::Dot, "まだ来ていません", false);
    }
    (Mark::Dot, "参加中", false)
}

pub(super) const fn pen_word(row: &HostViewRowV1) -> &'static str {
    if row.pen {
        "書き込み担当"
    } else {
        "読むだけ"
    }
}

/// Who the owner says this is. The Mac verifies no provider.
pub(in super::super) const fn provider_line(provider: HostViewProviderV1) -> &'static str {
    match provider {
        HostViewProviderV1::LocalTest => "模擬クライアント",
        HostViewProviderV1::OpenaiDots => "提供元は未確認（あなたの選択: OpenAI dots）",
        HostViewProviderV1::MetaMuse => "提供元は未確認（あなたの選択: Meta Muse）",
        HostViewProviderV1::Other => "提供元は未確認（あなたの選択: その他）",
    }
}

const fn operation_word(operation: HostViewOperationV1) -> &'static str {
    match operation {
        HostViewOperationV1::Describe => "説明",
        HostViewOperationV1::Observe => "状態の確認",
        HostViewOperationV1::Read => "読み取り",
        HostViewOperationV1::Write => "書き込み",
        HostViewOperationV1::Execute => "テストの実行",
        HostViewOperationV1::Validate => "検証",
        HostViewOperationV1::Interact => "発言",
        HostViewOperationV1::Handoff => "引き継ぎ",
        HostViewOperationV1::Cancel => "取り消し",
        HostViewOperationV1::Leave => "退出",
    }
}

/// What the permit allows, in one line.
pub(super) fn can_line(row: &HostViewRowV1) -> MacText<128> {
    use HostViewOperationV1 as Op;
    let can = [
        (Op::Read, "読む"),
        (Op::Interact, "発言する"),
        (Op::Write, "書き込む"),
        (Op::Execute, "テストを実行する"),
        (Op::Validate, "検証する"),
        (Op::Handoff, "引き継ぐ"),
        (Op::Cancel, "取り消す"),
    ];
    let mut out = MacText::EMPTY;
    let mut first = true;
    for (operation, word) in can {
        if row.may(operation) {
            let _ = write!(out, "{}{word}", if first { "" } else { "・" });
            first = false;
        }
    }
    if first {
        let _ = out.write_str("なし");
    }
    out
}

/// One of the five stations of a work, as the record has it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Station {
    Done,
    Now,
    NotYet,
    Failed,
    PassedEarlier,
    Unknown,
}

pub(super) const STATIONS: [&str; 5] = ["依頼", "作業", "検証", "あなたの確認", "反映"];

pub(super) fn stations(row: &HostViewRowV1) -> [Station; 5] {
    core::array::from_fn(|at| {
        let place = at as u8 + 1;
        if row.station == 0 {
            return Station::Unknown;
        }
        if place == 3 {
            match row.verification {
                HostViewVerificationV1::FailedCurrent => return Station::Failed,
                HostViewVerificationV1::PassedEarlier => return Station::PassedEarlier,
                HostViewVerificationV1::Unknown | HostViewVerificationV1::EvaluatorChanged => {
                    return Station::Unknown;
                }
                _ => {}
            }
        }
        match place.cmp(&row.station) {
            core::cmp::Ordering::Less => Station::Done,
            core::cmp::Ordering::Equal => Station::Now,
            core::cmp::Ordering::Greater => Station::NotYet,
        }
    })
}

/// The stations as one sentence.
fn path_line(row: &HostViewRowV1) -> MacText<255> {
    let mut out = MacText::EMPTY;
    if row.station == 0 {
        let _ = out.write_str("道: 分かりません。");
        return out;
    }
    let _ = out.write_str("道: ");
    for (at, (name, station)) in STATIONS.into_iter().zip(stations(row)).enumerate() {
        let _ = match station {
            Station::Done => write!(out, "{name}は済み。"),
            Station::NotYet => write!(out, "{name}はまだ。"),
            Station::Failed => write!(out, "{name}は不合格。"),
            Station::PassedEarlier => write!(out, "{name}は古い版の合格。"),
            Station::Unknown => write!(out, "{name}は分かりません。"),
            Station::Now => out.write_str(match at {
                0 => "いまは依頼。",
                1 if started(row).is_some() => "作業中。",
                1 => "いまは作業。",
                2 if verifying(row) => "検証中。",
                2 => "いまは検証。",
                3 => "いまはあなたの確認。",
                _ => "いまは反映。",
            }),
        };
    }
    out
}

// ---- the five steps of a connection -----------------------------------------------

/// The five steps a connection goes through, as the Mac's page names them.
pub(super) const RUNGS: [&str; 5] = ["申請", "許可", "鍵", "最初の連絡", "最初の操作"];

/// One step of a connection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rung {
    Done,
    /// The next step, which the connection waits for.
    Now,
    /// The next step, which cannot come as the record stands.
    Stopped,
    NotYet,
}

/// How far a connection came (`HostViewRowV1::rung`): the steps, why it
/// cannot go on when the record says so, and one sentence.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ladder {
    pub rungs: [Rung; 5],
    pub stop: Option<&'static str>,
    pub line: &'static str,
    /// The work was joined over a connection made for another one: its
    /// steps are that one's.
    pub attached: bool,
}

/// Why a permit cannot go further, from what the copy says; `None` when
/// nothing in it says so.
fn stop_reason(row: &HostViewRowV1, mac: &ShellMacV1) -> Option<&'static str> {
    if row.record == HostViewRecordV1::LastVerified {
        return Some("記録を確かめられません");
    }
    match row.stop {
        HostViewStopV1::Unconfirmed => return Some("停止を確認できません"),
        HostViewStopV1::Requested => return Some("停止を依頼済みです"),
        HostViewStopV1::Confirmed => return Some("停止を確認しました"),
        HostViewStopV1::None => {}
    }
    match row.resident {
        HostViewResidentV1::Left => return Some("退出しました"),
        HostViewResidentV1::Revoked => return Some("取り消しました"),
        HostViewResidentV1::Expired => return Some("期限が切れました"),
        HostViewResidentV1::Active if row.expired => return Some("期限が切れました"),
        HostViewResidentV1::Active => {}
    }
    if mac.facts.entrance == HostViewEntranceV1::Closed {
        return Some("入口は、この起動の間は閉じています");
    }
    if mac.facts.generation == HostViewGenerationV1::Ended {
        return Some("作業サーバーは終わりました");
    }
    None
}

/// The steps of one permit's connection.
pub fn shell_mac_ladder(row: &HostViewRowV1, mac: &ShellMacV1) -> Ladder {
    if row.rung == 0 && row.attached {
        return Ladder {
            rungs: [Rung::NotYet; 5],
            stop: None,
            line: "同じ接続で、ほかの作業から参加しています。",
            attached: true,
        };
    }
    let reached = usize::from(row.rung.min(5));
    let stop = stop_reason(row, mac);
    let rungs = core::array::from_fn(|at| match at.cmp(&reached) {
        core::cmp::Ordering::Less => Rung::Done,
        core::cmp::Ordering::Equal if stop.is_some() => Rung::Stopped,
        core::cmp::Ordering::Equal => Rung::Now,
        core::cmp::Ordering::Greater => Rung::NotYet,
    });
    let line = if mac.lane == ShellMacLaneV1::Lost {
        "いまの段は分かりません。"
    } else {
        match reached {
            0 => "まだ申請はありません。",
            1 => "申請が届いています。まだ何も許していません。",
            2 => "許可しました。まだ来ていません。",
            3 => "鍵を渡しました。まだ連絡はありません。",
            4 => "連絡がありました。まだ操作の記録はありません。",
            _ => "最初の操作が記録されました。",
        }
    };
    Ladder {
        rungs,
        stop,
        line,
        attached: false,
    }
}

/// The steps in one line: "●●●◐○ 鍵まで".
fn ladder_line(row: &HostViewRowV1, mac: &ShellMacV1) -> MacText<255> {
    let ladder = shell_mac_ladder(row, mac);
    if ladder.attached {
        return MacText::of(format_args!("つながり: {}", ladder.line));
    }
    let mut out = MacText::EMPTY;
    let _ = out.write_str("つながり: ");
    for rung in ladder.rungs {
        let _ = out.write_str(match rung {
            Rung::Done => "●",
            Rung::Now => "◐",
            Rung::Stopped => "◌",
            Rung::NotYet => "○",
        });
    }
    let reached = ladder.rungs.iter().filter(|r| **r == Rung::Done).count();
    let _ = match reached {
        0 => out.write_str(" まだ。"),
        n => write!(out, " {}まで。", RUNGS[n - 1]),
    };
    if let Some(stop) = ladder.stop {
        let _ = write!(out, "止まっています: {stop}。");
    }
    out
}

// ---- the entrance and the freshness of the copy ----------------------------------

/// The three ways the entrance can stand, as its band shows them.
pub(super) const ENTRANCES: [&str; 3] = ["閉", "Macだけ", "公開"];

/// Which of `ENTRANCES` the copy says, and the words that go with it.
pub(super) fn entrance(mac: &ShellMacV1) -> (Option<usize>, &'static str) {
    let known = matches!(
        mac.lane,
        ShellMacLaneV1::Live | ShellMacLaneV1::Late | ShellMacLaneV1::Lost
    ) && mac.facts.source == HostViewSourceV1::Reachable;
    if !known {
        return (None, "分かりません");
    }
    match mac.facts.entrance {
        HostViewEntranceV1::Off => (Some(0), "この起動では開いていません"),
        HostViewEntranceV1::Closed => (Some(0), "この起動の間は閉じています"),
        HostViewEntranceV1::MacOnly => (Some(1), "このMacの中だけで待ち受けています"),
        HostViewEntranceV1::DeclaredPublic => {
            (Some(2), "外向きのURLを名乗っています（届くかは未確認）")
        }
        HostViewEntranceV1::Unknown => (None, "分かりません"),
    }
}

/// How new the copy is, at the right of the band.
pub(super) fn freshness(mac: &ShellMacV1) -> MacText<96> {
    let age = super::seconds(mac.age_s);
    match mac.lane {
        ShellMacLaneV1::Live => MacText::of(format_args!("写し {}前", age.as_str())),
        ShellMacLaneV1::Late => MacText::of(format_args!("遅れています · {}前", age.as_str())),
        ShellMacLaneV1::Lost => {
            MacText::of(format_args!("途絶えました · 最後の写し {}前", age.as_str()))
        }
        ShellMacLaneV1::Listening => MacText::of(format_args!("最初の写しを待っています")),
        ShellMacLaneV1::OtherBoot => MacText::of(format_args!("表示を止めました")),
        ShellMacLaneV1::Busy => MacText::of(format_args!("使えません")),
        ShellMacLaneV1::Off => MacText::of(format_args!("写しはありません")),
    }
}

// ---- what waits for the owner, and the seats of nobody ------------------------------

/// The card under the permits while something waits for the owner: who
/// waits for what, and where it is decided. Only what the copy says: the
/// code that ties the two screens is not in it, so it is named, not shown.
pub(super) fn ask_lines(mac: &ShellMacV1) -> Option<[MacText<192>; 4]> {
    let facts = &mac.facts;
    if mac.lane != ShellMacLaneV1::Live
        || facts.source != HostViewSourceV1::Reachable
        || !asks(facts)
    {
        return None;
    }
    let applies = facts.owner_step == HostViewStepV1::Application || facts.pending_applications > 0;
    let applicant = facts
        .rows()
        .iter()
        .find(|row| row.rung <= 1 && !row.attached && active(row));
    let who = match (applies, applicant) {
        (true, Some(row)) => MacText::of(format_args!(
            "{}が参加を申請しています",
            short(row.name.as_str(), 12).as_str()
        )),
        (true, None) => MacText::of(format_args!(
            "参加の申請が{}件、あなたを待っています",
            facts
                .pending_applications
                .max(facts.owner_step_count)
                .max(1)
        )),
        (false, _) => waiting_sentence(mac)
            .map(|(_, text)| text)
            .unwrap_or(MacText::of(format_args!(
                "あなたを待っているものがあります"
            ))),
    };
    let place: MacText<96> = match mac.port {
        0 => MacText::of(format_args!("Macの作業画面の「外部AI」")),
        port => MacText::of(format_args!(
            "Macの作業画面の「外部AI」（localhost:{port}）"
        )),
    };
    let lines = if applies {
        [
            MacText::of(format_args!("許可は、{}で行います。", place.as_str())),
            MacText::of(format_args!(
                "Macの画面に出ている6文字を、相手の画面と照らしてください。"
            )),
            MacText::of(format_args!("このデスクトップからは許可できません。")),
        ]
    } else {
        [
            MacText::of(format_args!("決めるのは、{}です。", place.as_str())),
            MacText::of(format_args!("このデスクトップからは決められません。")),
            MacText::EMPTY,
        ]
    };
    let [decide, check, cannot] = lines;
    Some([who, decide, check, cannot])
}

/// The line a terminal is told when something begins to wait for the
/// owner: who waits for what, and where it is decided. It asks nothing of
/// the terminal: no key there answers it.
pub fn shell_mac_ask_note(mac: &ShellMacV1) -> Option<(MacText<192>, &'static str)> {
    let [who, ..] = ask_lines(mac)?;
    Some((who, "Macの作業画面で決めます"))
}

/// The seats shown while nobody was let in: the two the owner can welcome,
/// with the sentence above them.
pub(super) const OPEN_SEATS: [(&str, &str, HostViewProviderV1); 2] = [
    (
        "アシスタント",
        "OpenAI dots · まだ迎えていません",
        HostViewProviderV1::OpenaiDots,
    ),
    (
        "Muse",
        "Meta Muse · まだ迎えていません",
        HostViewProviderV1::MetaMuse,
    ),
];

/// True when the sheet shows the open seats: nobody takes part in a copy
/// that can be read, or there is no copy at all.
pub(super) fn open_seats(mac: &ShellMacV1) -> bool {
    match mac.lane {
        ShellMacLaneV1::Off => true,
        ShellMacLaneV1::Live | ShellMacLaneV1::Late => {
            mac.facts.source == HostViewSourceV1::Reachable && mac.facts.rows().is_empty()
        }
        _ => false,
    }
}

// ---- times on the Mac --------------------------------------------------------------

/// The hour and the minute on the Mac's clock.
fn clock(unix_ms: u64, tz_offset_min: i16) -> (u64, u64) {
    let local = (unix_ms / 1000).saturating_add_signed(i64::from(tz_offset_min) * 60);
    ((local / 3600) % 24, (local / 60) % 60)
}

/// The month and the day on the Mac's calendar.
fn date(unix_ms: u64, tz_offset_min: i16) -> (u64, u64) {
    let local = (unix_ms / 1000).saturating_add_signed(i64::from(tz_offset_min) * 60);
    // Days since 0000-03-01 of the proleptic Gregorian calendar.
    let days = local / 86_400 + 719_468;
    let of_era = days % 146_097;
    let year = (of_era - of_era / 1_460 + of_era / 36_524 - of_era / 146_096) / 365;
    let of_year = of_era - (365 * year + year / 4 - year / 100);
    let shifted = (5 * of_year + 2) / 153;
    let day = of_year - (153 * shifted + 2) / 5 + 1;
    let month = if shifted < 10 {
        shifted + 3
    } else {
        shifted - 9
    };
    (month, day)
}

/// Until when the permit holds: "12月4日 18:00 まで".
pub(super) fn until(row: &HostViewRowV1, tz_offset_min: i16) -> MacText<48> {
    if row.expires_unix_ms == 0 {
        return MacText::of(format_args!("期限は分かりません"));
    }
    let (month, day) = date(row.expires_unix_ms, tz_offset_min);
    let (hour, minute) = clock(row.expires_unix_ms, tz_offset_min);
    MacText::of(format_args!("{month}月{day}日 {hour}:{minute:02} まで"))
}

// ---- the sheet ---------------------------------------------------------------------

/// The right end of the sheet's head: of which run this is. How old it is
/// stands in the band under the head (`freshness`).
pub(super) fn sheet_status(mac: &ShellMacV1) -> MacText<96> {
    match mac.lane {
        ShellMacLaneV1::Live | ShellMacLaneV1::Late | ShellMacLaneV1::Lost => {
            MacText::of(format_args!("この起動 {:04X}", mac.run_code))
        }
        ShellMacLaneV1::Off
        | ShellMacLaneV1::Busy
        | ShellMacLaneV1::Listening
        | ShellMacLaneV1::OtherBoot => MacText::EMPTY,
    }
}

/// The sheet's one sentence about the copy itself, and whether the permits
/// are shown under it. `None` says nothing: the permits speak.
pub(super) fn sheet_state(mac: &ShellMacV1) -> (Option<MacText<192>>, bool) {
    let says = |text: &str| Some(MacText::of(format_args!("{text}")));
    match mac.lane {
        ShellMacLaneV1::Off => return (says(NO_LANE), false),
        ShellMacLaneV1::Busy => {
            return (says("この表示は使えません（ほかの機能が使用中）。"), false);
        }
        ShellMacLaneV1::Listening => return (says("Macからの知らせを待っています。"), false),
        ShellMacLaneV1::OtherBoot => {
            return (
                says("別の起動の情報が届いたため、表示を止めました。"),
                false,
            );
        }
        ShellMacLaneV1::Lost => {
            let (hour, minute) = clock(mac.host_unix_ms, mac.tz_offset_min);
            return (
                Some(MacText::of(format_args!(
                    "Macからの更新が止まっています（最後 {hour}:{minute:02}）"
                ))),
                true,
            );
        }
        ShellMacLaneV1::Live | ShellMacLaneV1::Late => {}
    }
    match mac.facts.source {
        HostViewSourceV1::NotRunning => {
            return (says("Macの作業サーバーは動いていません。"), false);
        }
        HostViewSourceV1::Unreadable => {
            return (says("Macから読めない内容が届きました。"), false);
        }
        HostViewSourceV1::Reachable => {}
    }
    let nobody = mac.facts.rows().is_empty();
    let about_server = match (mac.change, mac.facts.generation) {
        (ShellMacChangeV1::OtherServer, _) => Some("別の作業サーバーに変わりました。"),
        (_, HostViewGenerationV1::Ended) => Some("作業サーバーは終わりました。"),
        (ShellMacChangeV1::Restarted, _) => Some("作業サーバーが起動し直されました。"),
        (_, HostViewGenerationV1::Closing) => {
            Some("作業サーバーはまもなく終わります。新しい操作は次の開始まで受け付けません。")
        }
        _ => None,
    };
    let waits = waiting_sentence(mac).map(|(_, text)| text);
    let sentence = match (waits, about_server) {
        (Some(text), _) => Some(text),
        (None, Some(text)) => says(text),
        (None, None) if nobody => {
            says("いまは、だれも参加していません。迎えるのは、Macの作業画面で行います。")
        }
        (None, None) => None,
    };
    (sentence, !nobody)
}

/// The lines at the foot of the sheet.
pub(super) fn sheet_foot(mac: &ShellMacV1) -> [MacText<192>; 2] {
    let decides = match mac.port {
        0 => MacText::of(format_args!("決めるのは、Macの作業画面です。")),
        port => MacText::of(format_args!(
            "決めるのは、Macの作業画面です（localhost:{port}）。"
        )),
    };
    [
        decides,
        MacText::of(format_args!(
            "この写しは、Macからの片道です。このデスクトップの中に外部AIが入る入口は、まだありません。"
        )),
    ]
}

/// What is good to know about this copy; the last item of the sheet.
pub const SHEET_NOTES: [&str; 3] = [
    "キーやマウスの入力は、このデスクトップを起動したMac側のプログラムからも届きます。",
    "人の操作と区別できません。",
    "「この起動」の4文字は、見分けるための番号です。本人確認ではありません。",
];

pub fn sheet_notes() -> &'static [&'static str] {
    &SHEET_NOTES
}

/// The sentence a shutdown or a restart of the desktop adds to its question:
/// the Mac's work does not end with the desktop. `None` adds nothing.
pub fn shell_mac_shutdown_note(mac: &ShellMacV1) -> Option<MacText<192>> {
    match mac.lane {
        ShellMacLaneV1::Live if mac.facts.source == HostViewSourceV1::Reachable => mac
            .facts
            .rows()
            .iter()
            .find(|row| row.operation.is_some())
            .map(|row| {
                MacText::of(format_args!(
                    "{}の実行はMacで続きます。この画面を終えても止まりません。",
                    short(row.name.as_str(), 12).as_str()
                ))
            }),
        ShellMacLaneV1::Late | ShellMacLaneV1::Lost => Some(MacText::of(format_args!(
            "Macの作業の状態は分かりません。この画面を終えても、Macの作業は止まりません。"
        ))),
        _ => None,
    }
}

// ---- the command -------------------------------------------------------------------

/// The sheet's facts as plain sentences, one fact a line: for reading
/// aloud, for copying, and for a screen of any size.
pub fn shell_mac_lines(mac: &ShellMacV1) -> Vec<MacText<255>> {
    let mut out: Vec<MacText<255>> = Vec::new();
    let mut say = |text: MacText<255>| out.push(text);
    let (sentence, permits) = sheet_state(mac);
    match mac.lane {
        ShellMacLaneV1::Live => say(MacText::of(format_args!(
            "Mac側のみ。{}前に確認。",
            super::seconds(mac.age_s).as_str()
        ))),
        ShellMacLaneV1::Late => say(MacText::of(format_args!(
            "Mac側のみ。{}前の写しです。",
            super::seconds(mac.age_s).as_str()
        ))),
        ShellMacLaneV1::Lost => say(MacText::of(format_args!(
            "Mac側のみ。途絶えました（最後の写し {}前）。",
            super::seconds(mac.age_s).as_str()
        ))),
        _ => {}
    }
    if let (Some(at), note) = entrance(mac) {
        say(MacText::of(format_args!(
            "入口: {}。{note}。",
            ENTRANCES[at]
        )));
    }
    if let Some(sentence) = sentence {
        say(MacText::of(format_args!("{}", sentence.as_str())));
    }
    if permits {
        for row in mac.facts.rows() {
            let (_, state, _) = row_state(row, mac.lane);
            say(MacText::of(format_args!(
                "{}。{}。{state}。",
                row.name.as_str(),
                pen_word(row)
            )));
            say(MacText::of(format_args!(
                "{}。印 {:04X}。",
                provider_line(row.provider),
                row.tag
            )));
            say(MacText::of(format_args!("作業: {}。", row.intent.as_str())));
            say(MacText::of(format_args!(
                "期限: {}。",
                until(row, mac.tz_offset_min).as_str()
            )));
            if mac.lane == ShellMacLaneV1::Lost {
                say(MacText::of(format_args!("いまの状態は分かりません。")));
                continue;
            }
            say(ladder_line(row, mac));
            say(path_line(row));
            say(MacText::of(format_args!(
                "できること: {}。",
                can_line(row).as_str()
            )));
            say(match row.operation {
                Some((kind, state)) => MacText::of(format_args!(
                    "直近の記録 {}。{}、{}。",
                    row.sequence,
                    operation_word(kind),
                    match state {
                        HostViewOperationStateV1::Accepted => "受付",
                        HostViewOperationStateV1::Started => "開始",
                    }
                )),
                None => MacText::of(format_args!("直近の記録 {}。", row.sequence)),
            });
        }
        let more = (mac.facts.residents as usize).saturating_sub(mac.facts.rows().len());
        if more > 0 {
            say(MacText::of(format_args!("ほか{more}件。")));
        }
    }
    if mac.lane == ShellMacLaneV1::Live
        && mac.facts.source == HostViewSourceV1::Reachable
        && waiting_sentence(mac).is_none()
    {
        say(MacText::of(format_args!("あなたを待っているもの: なし。")));
    }
    match mac.lane {
        ShellMacLaneV1::Live | ShellMacLaneV1::Late | ShellMacLaneV1::Lost => {
            let (hour, minute) = clock(mac.host_unix_ms, mac.tz_offset_min);
            let second = (mac.host_unix_ms / 1000) % 60;
            say(MacText::of(format_args!(
                "この表示は、Mac側の記録の写しです（{hour}:{minute:02}:{second:02} に確認、照合 {:04X}）",
                mac.run_code
            )));
        }
        _ => {}
    }
    out
}
