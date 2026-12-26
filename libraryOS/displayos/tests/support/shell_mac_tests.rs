//! Host tests of the Mac's copy on the desktop: receiving it, saying it and
//! drawing it. A fake UART carries real frames; nothing here is a guest.

use std::collections::VecDeque;

use libos_common::host_view::{
    HOST_VIEW_MAX_WIRE, HostViewEntranceV1, HostViewFactsV1, HostViewGenerationV1,
    HostViewHeaderV1, HostViewKindV1, HostViewOperationStateV1 as OpState,
    HostViewOperationV1 as Op, HostViewProviderV1, HostViewRecordV1, HostViewResidentV1,
    HostViewRoleV1, HostViewRowV1, HostViewSourceV1, HostViewStepV1 as Step,
    HostViewStopV1 as Stop, HostViewTextV1, HostViewVerificationV1 as Verified, encode_host_view,
};

use super::shell::{
    self, HOST_VIEW_READ_MAX, HostViewEventV1, HostViewIoErrorV1, HostViewIoV1, HostViewReceiverV1,
    Rung, SeatState, ShellConfigV1, ShellHitV1, ShellLayoutV1, ShellMacChangeV1,
    ShellMacLaneV1 as Lane, ShellMacV1, ShellPaletteKeyV1, ShellRect, ShellSheetV1,
    ShellSnapshotV1, ShellThemePresetV1, ShellUiV1,
};
use super::{layout_with, render, sample_snapshot, themed};

const REGION_MAC: usize = 10;
/// 2026-12-01 12:34:56 on a Mac at UTC+9.
const HOST_MS: u64 = 1_796_096_096_000;
const HOUR_MS: u64 = 3_600_000;

fn name(text: &str) -> HostViewTextV1<47> {
    HostViewTextV1::stripped(text)
}

fn assistant() -> HostViewRowV1 {
    HostViewRowV1 {
        row_key: [1; 8],
        tag: 0x7F2A,
        task_state: libos_common::host_view::HostViewTaskStateV1::Ready,
        external_status: libos_common::host_view::HostViewExternalStatusV1::Operating,
        pen: true,
        role: HostViewRoleV1::Writer,
        provider: HostViewProviderV1::OpenaiDots,
        rung: 5,
        station: 2,
        revision: 4,
        operations: [
            Op::Describe,
            Op::Observe,
            Op::Read,
            Op::Interact,
            Op::Write,
            Op::Validate,
        ]
        .into_iter()
        .fold(0, |bits, operation| bits | operation.bit()),
        sequence: 48,
        // 2026-12-04 18:00 at UTC+9.
        expires_unix_ms: 1_796_374_800_000,
        intent: HostViewTextV1::stripped("起動の説明を直す"),
        name: name("アシスタント"),
        ..HostViewRowV1::EMPTY
    }
}

fn muse() -> HostViewRowV1 {
    HostViewRowV1 {
        row_key: [2; 8],
        tag: 0x31C0,
        pen: false,
        role: HostViewRoleV1::Reader,
        provider: HostViewProviderV1::MetaMuse,
        rung: 4,
        station: 1,
        operations: Op::Read.bit() | Op::Interact.bit(),
        sequence: 12,
        intent: HostViewTextV1::stripped("README を読んで、分かりにくいところを挙げる"),
        name: name("Muse"),
        ..assistant()
    }
}

fn practice() -> HostViewRowV1 {
    HostViewRowV1 {
        row_key: [3; 8],
        tag: 0x0000,
        pen: false,
        provider: HostViewProviderV1::LocalTest,
        rung: 2,
        station: 1,
        sequence: 3,
        intent: HostViewTextV1::stripped("練習: 許可から停止まで"),
        name: name("練習用の相手"),
        ..muse()
    }
}

fn facts(rows: &[HostViewRowV1]) -> HostViewFactsV1 {
    let mut facts = HostViewFactsV1::without_answer(HostViewSourceV1::Reachable);
    facts.generation = HostViewGenerationV1::Accepting;
    facts.entrance = HostViewEntranceV1::MacOnly;
    facts.observed_unix_ms = HOST_MS;
    facts.generation_ends_unix_ms = HOST_MS + HOUR_MS;
    facts.installation_tag = [1; 8];
    facts.generation_tag = [2; 8];
    facts.residents = rows.len() as u8;
    for row in rows {
        assert!(facts.push_row(*row));
    }
    facts
}

fn started(kind: Op) -> HostViewRowV1 {
    HostViewRowV1 {
        operation: Some((kind, OpState::Started)),
        ..assistant()
    }
}

fn waiting(step: Step, count: u8, rows: &[HostViewRowV1]) -> HostViewFactsV1 {
    let mut facts = facts(rows);
    facts.owner_step = step;
    facts.owner_step_count = count;
    facts
}

fn live(facts: HostViewFactsV1) -> ShellMacV1 {
    ShellMacV1 {
        lane: Lane::Live,
        age_s: 2,
        run_code: 0x4F2A,
        port: 12_081,
        host_unix_ms: HOST_MS,
        tz_offset_min: 540,
        shown: facts.owner_step != Step::None || !facts.rows().is_empty(),
        facts,
        ..ShellMacV1::OFF
    }
}

fn aged(facts: HostViewFactsV1, lane: Lane, age_s: u32) -> ShellMacV1 {
    ShellMacV1 {
        lane,
        age_s,
        ..live(facts)
    }
}

// ---- receiving -------------------------------------------------------------------

#[derive(Default)]
struct Uart {
    unavailable: bool,
    busy: u32,
    broken: bool,
    bytes: VecDeque<u8>,
    held: Option<u32>,
    longest: usize,
}

impl HostViewIoV1 for Uart {
    fn available(&mut self) -> bool {
        !self.unavailable
    }

    fn acquire(&mut self) -> Result<u32, HostViewIoErrorV1> {
        if self.busy > 0 {
            self.busy -= 1;
            return Err(HostViewIoErrorV1::WouldBlock);
        }
        self.held = Some(9);
        Ok(9)
    }

    fn read(&mut self, token: u32, out: &mut [u8]) -> Result<usize, HostViewIoErrorV1> {
        assert_eq!(self.held, Some(token));
        if self.broken {
            return Err(HostViewIoErrorV1::Failed);
        }
        let n = out.len().min(self.bytes.len());
        self.longest = self.longest.max(n);
        for (slot, byte) in out.iter_mut().zip(self.bytes.drain(..n)) {
            *slot = byte;
        }
        if n == 0 {
            Err(HostViewIoErrorV1::WouldBlock)
        } else {
            Ok(n)
        }
    }

    fn release(&mut self, token: u32) {
        assert_eq!(self.held.take(), Some(token));
    }
}

/// A desktop with its lane, the launcher that feeds it, and one clock.
struct Desk {
    uart: Uart,
    receiver: HostViewReceiverV1,
    now_ms: u64,
    header: HostViewHeaderV1,
    events: Vec<HostViewEventV1>,
}

impl Desk {
    fn new() -> Self {
        Self {
            uart: Uart::default(),
            receiver: HostViewReceiverV1::new(),
            now_ms: 1_000,
            header: HostViewHeaderV1 {
                kind: HostViewKindV1::Beat,
                seq: 0,
                run_tag: [0x4F, 0x2A, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
                view_session: [7; 16],
                host_unix_ms: HOST_MS,
                session_ends_unix_ms: 0,
                tz_offset_min: 540,
                workbench_port: 12_081,
                boot_epoch: 0,
            },
            events: Vec::new(),
        }
    }

    fn step(&mut self) -> Option<u64> {
        let (due, event) = self.receiver.tick(self.now_ms, &mut self.uart);
        self.events.extend(event);
        due
    }

    /// Runs the lane's own deadlines until the clock stands at `until_ms`.
    fn run_to(&mut self, until_ms: u64) {
        loop {
            let due = self.step().unwrap_or(u64::MAX);
            if due > until_ms {
                break;
            }
            assert!(due > self.now_ms, "the lane asks for its own time again");
            self.now_ms = due;
        }
        self.now_ms = until_ms;
        self.step();
    }

    fn run(&mut self, ms: u64) {
        self.run_to(self.now_ms + ms);
    }

    fn wire(&mut self, kind: HostViewKindV1, facts: Option<&HostViewFactsV1>) -> Vec<u8> {
        self.header.kind = kind;
        self.header.seq += 1;
        self.header.host_unix_ms = HOST_MS + self.now_ms;
        let mut out = [0u8; HOST_VIEW_MAX_WIRE];
        let len = encode_host_view(&self.header, facts, &mut out).unwrap();
        out[..len].to_vec()
    }

    fn send(&mut self, kind: HostViewKindV1, facts: Option<&HostViewFactsV1>) {
        let bytes = self.wire(kind, facts);
        self.uart.bytes.extend(bytes);
        // The longest wait between two looks, and the time a frame takes.
        self.run(300);
    }

    fn snapshot(&mut self, facts: &HostViewFactsV1) {
        self.send(HostViewKindV1::Snapshot, Some(facts));
    }

    fn beat(&mut self) {
        self.send(HostViewKindV1::Beat, None);
    }

    fn view(&self) -> ShellMacV1 {
        self.receiver.view(self.now_ms)
    }

    fn notice(&self) -> Option<String> {
        self.view().notice.map(|n| n.text.as_str().to_owned())
    }
}

#[test]
fn a_boot_without_the_mechanism_shows_nothing_and_asks_for_no_time() {
    let mut desk = Desk::new();
    desk.uart.unavailable = true;
    assert_eq!(desk.step(), None);
    assert_eq!(desk.view().lane, Lane::Off);
    assert_eq!(desk.uart.held, None);
}

#[test]
fn a_busy_uart_is_asked_again_for_a_moment_and_then_never() {
    let mut desk = Desk::new();
    desk.uart.busy = 3;
    desk.run(200);
    assert_eq!(desk.uart.held, Some(9));
    assert_eq!(desk.view().lane, Lane::Listening);

    let mut desk = Desk::new();
    desk.uart.busy = u32::MAX;
    desk.run(5_000);
    assert_eq!(desk.view().lane, Lane::Busy);
    let asked = u32::MAX - desk.uart.busy;
    assert!(asked <= 41, "{asked}");
    desk.run(60_000);
    assert_eq!(u32::MAX - desk.uart.busy, asked);
}

#[test]
fn the_copy_goes_live_late_and_lost_by_the_age_of_its_newest_frame() {
    let mut desk = Desk::new();
    desk.run(8_000);
    assert_eq!(desk.view().lane, Lane::Listening);
    desk.snapshot(&facts(&[assistant()]));
    let view = desk.view();
    assert_eq!(
        (view.lane, view.run_code, view.port),
        (Lane::Live, 0x4F2A, 12_081)
    );
    assert_eq!(view.facts, facts(&[assistant()]));
    assert_eq!(desk.events, [HostViewEventV1::First]);
    // A beat keeps it new, and says that the snapshot still holds.
    desk.run(4_000);
    desk.beat();
    desk.run(5_000);
    assert_eq!(desk.view().lane, Lane::Live);
    desk.run(2_000);
    assert_eq!(desk.view().lane, Lane::Late);
    assert_eq!(desk.notice(), None);
    desk.run(25_000);
    assert_eq!(desk.view().lane, Lane::Lost);
    assert_eq!(desk.notice().as_deref(), Some("Mac｜更新が止まりました"));
    assert_eq!(
        desk.events,
        [HostViewEventV1::First, HostViewEventV1::Stale]
    );
    // Said once per silence.
    desk.run(120_000);
    assert_eq!(desk.events.len(), 2);
    desk.beat();
    assert_eq!(desk.view().lane, Lane::Live);
}

#[test]
fn a_silence_about_nobody_is_not_announced() {
    let mut desk = Desk::new();
    desk.snapshot(&facts(&[]));
    desk.run(40_000);
    assert_eq!((desk.view().lane, desk.notice()), (Lane::Lost, None));
}

#[test]
fn an_orderly_end_is_lost_at_once() {
    let mut desk = Desk::new();
    desk.snapshot(&facts(&[assistant()]));
    desk.send(HostViewKindV1::Bye, None);
    assert_eq!(desk.view().lane, Lane::Lost);
}

#[test]
fn a_repeated_frame_changes_nothing() {
    let mut desk = Desk::new();
    let old = desk.wire(HostViewKindV1::Snapshot, Some(&facts(&[assistant()])));
    desk.uart.bytes.extend(&old);
    desk.run(300);
    desk.snapshot(&facts(&[muse()]));
    desk.run(7_000);
    desk.uart.bytes.extend(&old);
    desk.run(300);
    let view = desk.view();
    assert_eq!((view.lane, view.facts), (Lane::Late, facts(&[muse()])));
    assert_eq!(desk.receiver.refused, 1);
}

#[test]
fn frames_of_another_run_stop_the_copy_for_this_boot() {
    for change in [
        (|header: &mut HostViewHeaderV1| header.run_tag[0] ^= 1) as fn(&mut HostViewHeaderV1),
        |header| header.view_session[15] ^= 1,
    ] {
        let mut desk = Desk::new();
        desk.snapshot(&facts(&[assistant()]));
        let own = desk.header;
        change(&mut desk.header);
        desk.snapshot(&facts(&[muse()]));
        assert_eq!(desk.view().lane, Lane::OtherBoot);
        assert!(desk.view().facts.rows().is_empty());
        assert_eq!(
            desk.events,
            [HostViewEventV1::First, HostViewEventV1::Refused]
        );
        // The run it knew does not bring it back, and nothing is read.
        desk.header = own;
        desk.header.seq = 1_000;
        desk.snapshot(&facts(&[assistant()]));
        assert_eq!(desk.view().lane, Lane::OtherBoot);
        assert!(!desk.uart.bytes.is_empty());
        assert_eq!(desk.step(), None);
    }
}

#[test]
fn a_boot_that_begins_in_the_middle_of_a_run_takes_what_comes_next() {
    let mut desk = Desk::new();
    desk.header.seq = 4_711;
    let cut = desk.wire(HostViewKindV1::Snapshot, Some(&facts(&[muse()])));
    desk.uart.bytes.extend(&cut[300..]);
    desk.run(300);
    assert_eq!(desk.view().lane, Lane::Listening);
    desk.snapshot(&facts(&[assistant()]));
    assert_eq!(desk.view().facts, facts(&[assistant()]));
}

#[test]
fn a_frame_without_an_end_is_dropped_and_the_next_one_is_taken() {
    let mut desk = Desk::new();
    let whole = desk.wire(HostViewKindV1::Snapshot, Some(&facts(&[assistant()])));
    desk.uart.bytes.extend(&whole[..200]);
    desk.run(300);
    // While a frame is open the lane looks often, for at most three seconds.
    let due = desk.step().unwrap();
    assert!(due - desk.now_ms <= 4, "{}", due - desk.now_ms);
    desk.run(3_200);
    assert_eq!(desk.receiver.refused, 1);
    let looks = |desk: &mut Desk| {
        let mut looks = 0;
        let until = desk.now_ms + 1_000;
        while let Some(due) = desk.step().filter(|due| *due <= until) {
            desk.now_ms = due;
            looks += 1;
        }
        looks
    };
    assert!(looks(&mut desk) <= 4);
    desk.uart.bytes.extend(&whole[200..]);
    desk.snapshot(&facts(&[muse()]));
    assert_eq!(desk.view().facts, facts(&[muse()]));
}

#[test]
fn a_flood_of_noise_costs_bounded_steps_and_shows_nothing() {
    let mut desk = Desk::new();
    let mut state = 7u32;
    desk.uart.bytes.extend((0..65_536).map(|_| {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (state >> 24) as u8
    }));
    desk.run(2_000);
    assert!(desk.uart.bytes.is_empty());
    assert!(desk.uart.longest <= HOST_VIEW_READ_MAX);
    assert_eq!(desk.view().lane, Lane::Listening);
    desk.snapshot(&facts(&[assistant()]));
    assert_eq!(desk.view().lane, Lane::Live);
}

#[test]
fn the_uart_is_given_back_when_another_feature_needs_it() {
    let mut desk = Desk::new();
    desk.snapshot(&facts(&[assistant()]));
    desk.receiver.hand_over(&mut desk.uart);
    assert_eq!(desk.uart.held, None);
    let view = desk.view();
    assert_eq!((view.lane, view.facts.rows().len()), (Lane::Busy, 0));
    assert_eq!(desk.step(), None);

    let mut desk = Desk::new();
    desk.snapshot(&facts(&[assistant()]));
    desk.uart.broken = true;
    desk.run(1_000);
    assert_eq!(desk.view().lane, Lane::Busy);
}

#[test]
fn another_server_and_another_start_are_told_apart() {
    let mut desk = Desk::new();
    desk.snapshot(&facts(&[assistant()]));
    let mut down = HostViewFactsV1::without_answer(HostViewSourceV1::NotRunning);
    desk.snapshot(&down);
    let mut restarted = facts(&[muse()]);
    restarted.generation_tag = [3; 8];
    desk.snapshot(&restarted);
    assert_eq!(desk.view().change, ShellMacChangeV1::Restarted);
    // A new start sets the baseline: nobody joined or left.
    assert_eq!(desk.notice(), None);
    for _ in 0..30 {
        desk.run(2_000);
        desk.beat();
    }
    assert_eq!(desk.view().change, ShellMacChangeV1::None);
    let mut other = facts(&[assistant()]);
    other.installation_tag = [9; 8];
    desk.snapshot(&other);
    down.generation_tag = [0; 8];
    desk.snapshot(&down);
    for _ in 0..30 {
        desk.run(2_000);
        desk.beat();
    }
    assert_eq!(desk.view().change, ShellMacChangeV1::OtherServer);
}

// ---- what changed ------------------------------------------------------------------

/// The notice of the step from `before` to `after`, both seen live.
fn told(before: &HostViewFactsV1, after: &HostViewFactsV1) -> Option<String> {
    let mut desk = Desk::new();
    desk.snapshot(before);
    assert_eq!(desk.notice(), None, "the first frame tells nothing");
    desk.run(2_000);
    desk.snapshot(after);
    desk.notice()
}

#[test]
fn identical_labels_on_different_work_do_not_create_a_notice() {
    let old = assistant();
    let mut other = old;
    other.row_key = [5; 8];
    other.stop = Stop::Confirmed;
    assert_eq!(told(&facts(&[old]), &facts(&[other])), None);
}

#[test]
fn the_heaviest_change_is_told_and_only_from_records() {
    let with = |change: fn(&mut HostViewRowV1)| {
        let mut row = assistant();
        change(&mut row);
        row
    };
    let base = facts(&[assistant()]);
    for (after, expected) in [
        (facts(&[assistant()]), None),
        (facts(&[assistant(), muse()]), None),
        (facts(&[]), None),
        (
            facts(&[with(|row| row.resident = HostViewResidentV1::Left)]),
            Some("Mac｜アシスタントが退出しました"),
        ),
        (
            facts(&[with(|row| {
                row.verification = Verified::PassedCurrent;
                row.verification_revision = Some(4);
            })]),
            Some("Mac｜検証に合格しました（版4）"),
        ),
        (
            facts(&[with(|row| {
                row.verification = Verified::FailedCurrent;
                row.verification_revision = Some(5);
            })]),
            Some("Mac｜検証に通りませんでした（版5）"),
        ),
        (
            facts(&[with(|row| row.stop = Stop::Confirmed)]),
            Some("Mac｜書き込みが止まりました"),
        ),
        // Asked for is not stopped.
        (facts(&[with(|row| row.stop = Stop::Requested)]), None),
        (
            facts(&[with(|row| row.stop = Stop::Unconfirmed)]),
            Some("Mac｜停止を確認できません"),
        ),
        // An operation that started is no news, and neither is its end.
        (facts(&[started(Op::Execute)]), None),
        (
            facts(&[with(|row| row.stop = Stop::Unconfirmed), muse()]),
            Some("Mac｜停止を確認できません"),
        ),
    ] {
        assert_eq!(told(&base, &after).as_deref(), expected);
    }
    let mut unknown = facts(&[assistant()]);
    unknown.unknown_results = 1;
    assert_eq!(
        told(&base, &unknown).as_deref(),
        Some("Mac｜結果が分からない操作があります")
    );
    let arrived = facts(&[with(|row| row.rung = 4)]);
    assert_eq!(
        told(&arrived, &base).as_deref(),
        Some("Mac｜最初の操作が記録されました")
    );
    // With more permits than are sent, who came or went is not known.
    let mut many = facts(&[assistant(), muse(), practice()]);
    many.residents = 5;
    let mut other = facts(&[assistant(), practice(), muse()]);
    other.residents = 5;
    assert_eq!(told(&many, &other), None);
    let mut gone = facts(&[assistant(), muse()]);
    gone.residents = 4;
    assert_eq!(told(&many, &gone), None);
}

#[test]
fn a_gap_and_a_server_that_was_gone_set_a_new_baseline() {
    let mut desk = Desk::new();
    desk.snapshot(&facts(&[assistant()]));
    desk.run(31_000);
    let silence = desk.notice();
    desk.snapshot(&facts(&[assistant(), muse()]));
    assert_eq!(desk.notice(), silence, "nothing is told across a gap");

    let mut desk = Desk::new();
    desk.snapshot(&facts(&[assistant()]));
    desk.snapshot(&HostViewFactsV1::without_answer(
        HostViewSourceV1::Unreadable,
    ));
    desk.snapshot(&facts(&[assistant(), muse()]));
    assert_eq!(desk.notice(), None);
}

#[test]
fn the_end_of_the_server_is_told_once() {
    let mut desk = Desk::new();
    let mut ending = facts(&[assistant()]);
    ending.generation_ends_unix_ms = HOST_MS + desk.now_ms + 280_000;
    desk.snapshot(&ending);
    assert_eq!(
        desk.notice().as_deref(),
        Some("Mac｜作業サーバーはあと5分で終わります")
    );
    let at = desk.view().notice.unwrap().at_ms;
    desk.run(2_000);
    desk.beat();
    assert_eq!(desk.view().notice.unwrap().at_ms, at);
}

// ---- words -------------------------------------------------------------------------

/// The seats of the top bar in words: each seat's name and how it stands,
/// the empty seat's word, and what waits.
fn seats(
    mac: &ShellMacV1,
) -> Option<(
    Vec<(String, SeatState)>,
    Option<&'static str>,
    Option<String>,
    bool,
)> {
    shell::shell_mac_seats(mac).map(|seats| {
        (
            seats
                .seats
                .iter()
                .flatten()
                .map(|seat| (seat.name.as_str().to_owned(), seat.state))
                .collect(),
            seats.empty,
            seats.ask.map(|ask| ask.as_str().to_owned()),
            seats.faint,
        )
    })
}

#[test]
fn the_top_bar_keeps_a_seat_for_each_person_and_one_for_nobody() {
    let away = |resident| HostViewRowV1 {
        resident,
        ..assistant()
    };
    let named = |rows: &[(&str, SeatState)]| {
        rows.iter()
            .map(|(name, state)| ((*name).to_owned(), *state))
            .collect::<Vec<_>>()
    };
    // No copy, another feature's UART, or hidden: no seat at all.
    assert_eq!(seats(&ShellMacV1::OFF), None);
    assert_eq!(seats(&aged(facts(&[assistant()]), Lane::Busy, 0)), None);
    let hidden = ShellMacV1 {
        hidden: true,
        ..live(facts(&[assistant()]))
    };
    assert_eq!(seats(&hidden), None);
    // A copy is received: the seat stays while nobody takes part.
    assert_eq!(
        seats(&live(facts(&[]))),
        Some((vec![], Some("外部AI"), None, false))
    );
    assert_eq!(
        seats(&aged(facts(&[]), Lane::Listening, 0)),
        Some((vec![], Some("外部AI"), None, true))
    );
    assert_eq!(
        seats(&aged(facts(&[]), Lane::OtherBoot, 0)),
        Some((vec![], Some("表示停止"), None, true))
    );
    assert_eq!(
        seats(&live(facts(&[assistant()]))),
        Some((
            named(&[("アシスタント", SeatState::Moving)]),
            None,
            None,
            false
        ))
    );
    assert_eq!(
        seats(&live(facts(&[assistant(), muse(), practice()]))),
        Some((
            named(&[
                ("アシスタント", SeatState::Moving),
                ("Muse", SeatState::Moving),
                ("練習用の相手", SeatState::Waiting),
            ]),
            None,
            None,
            false
        ))
    );
    assert_eq!(
        seats(&live(facts(&[away(HostViewResidentV1::Revoked)]))),
        Some((
            named(&[("アシスタント", SeatState::Away)]),
            None,
            None,
            false
        ))
    );
    // What waits stands beside the seats: applications counted.
    let mut asks = facts(&[]);
    asks.pending_applications = 2;
    assert_eq!(
        seats(&live(asks)),
        Some((vec![], Some("外部AI"), Some("申請 2".to_owned()), false))
    );
    assert_eq!(
        seats(&live(waiting(Step::Review, 1, &[assistant()])))
            .unwrap()
            .2
            .as_deref(),
        Some("確認待ち")
    );
    // An old copy says nothing of what waits now, and is drawn faint; a
    // lost one does not know how anybody stands.
    let late = seats(&aged(
        waiting(Step::Application, 1, &[assistant()]),
        Lane::Late,
        12,
    ))
    .unwrap();
    assert_eq!((late.2, late.3), (None, true));
    let lost = seats(&aged(facts(&[assistant()]), Lane::Lost, 40)).unwrap();
    assert_eq!(lost.0, named(&[("アシスタント", SeatState::Away)]));
    // A long name is cut.
    let long = HostViewRowV1 {
        name: name("とても長い名前の相手"),
        ..assistant()
    };
    assert_eq!(
        seats(&live(facts(&[long]))).unwrap().0[0].0,
        "とても長い名…"
    );
}

fn sentence(mac: &ShellMacV1) -> Option<String> {
    shell::shell_mac_sentence(mac).map(|(_, text)| text.as_str().to_owned())
}

#[test]
fn the_end_of_this_desktop_is_told_ten_minutes_before_it() {
    // 23:40 on the Mac's clock, whatever the work server does.
    let ends = HOST_MS + (11 * 60 + 5) * 60_000 + 4_000;
    let mac = |before_ms: u64, source| ShellMacV1 {
        session_ends_unix_ms: ends,
        host_unix_ms: ends - before_ms,
        age_s: 0,
        facts: HostViewFactsV1::without_answer(source),
        ..live(facts(&[]))
    };
    for source in [HostViewSourceV1::NotRunning, HostViewSourceV1::Unreadable] {
        assert_eq!(
            sentence(&mac(600_000, source)).as_deref(),
            Some("この画面は 23:40 に終わります")
        );
        assert_eq!(sentence(&mac(601_000, source)), None);
    }
    // Unknown says nothing, and so does a time that has passed.
    let unknown = ShellMacV1 {
        session_ends_unix_ms: 0,
        ..mac(1_000, HostViewSourceV1::NotRunning)
    };
    assert_eq!(sentence(&unknown), None);
}

fn lines(mac: &ShellMacV1) -> Vec<String> {
    shell::shell_mac_lines(mac)
        .iter()
        .map(|line| line.as_str().to_owned())
        .collect()
}

#[test]
fn a_permit_that_is_not_known_is_not_said_as_if_it_were() {
    let with = |change: fn(&mut HostViewRowV1)| {
        let mut row = started(Op::Write);
        change(&mut row);
        lines(&live(facts(&[row])))[2].clone()
    };
    for (line, expected) in [
        (
            with(|row| row.record = HostViewRecordV1::LastVerified),
            "アシスタント。書き込み担当。記録を確かめられません。",
        ),
        (
            with(|row| row.stop = Stop::Unconfirmed),
            "アシスタント。書き込み担当。停止未確認。",
        ),
        (
            with(|row| row.waiting = Step::UnknownResult),
            "アシスタント。書き込み担当。結果不明。",
        ),
        (
            with(|row| row.resident = HostViewResidentV1::Revoked),
            "アシスタント。書き込み担当。取り消しました。",
        ),
        (
            with(|row| row.expired = true),
            "アシスタント。書き込み担当。期限切れ。",
        ),
        (
            with(|row| row.operation = None),
            "アシスタント。書き込み担当。参加中。",
        ),
    ] {
        assert_eq!(line, expected);
    }
    let arriving = lines(&live(facts(&[practice()])));
    assert_eq!(arriving[2], "練習用の相手。読むだけ。まだ来ていません。");
    assert_eq!(arriving[3], "模擬クライアント。印 0000。");
    assert_eq!(arriving[6], "つながり: ●●◐○○ 許可まで。");
    let station = |station, verification| {
        let row = HostViewRowV1 {
            station,
            verification,
            ..assistant()
        };
        lines(&live(facts(&[row])))[7].clone()
    };
    assert_eq!(station(0, Verified::None), "道: 分かりません。");
    assert_eq!(
        station(3, Verified::FailedCurrent),
        "道: 依頼は済み。作業は済み。検証は不合格。あなたの確認はまだ。反映はまだ。"
    );
    assert_eq!(
        station(4, Verified::PassedEarlier),
        "道: 依頼は済み。作業は済み。検証は古い版の合格。いまはあなたの確認。反映はまだ。"
    );
}

#[test]
fn no_word_claims_more_than_the_record() {
    let mut said = String::new();
    let states = [
        live(facts(&[assistant(), muse(), practice()])),
        live(facts(&[started(Op::Execute)])),
        live(waiting(Step::Application, 2, &[assistant()])),
        aged(facts(&[assistant()]), Lane::Late, 12),
        aged(facts(&[assistant()]), Lane::Lost, 60),
        aged(facts(&[]), Lane::Busy, 0),
        ShellMacV1::OFF,
    ];
    for mac in &states {
        said.extend(lines(mac));
        if let Some((seated, empty, ask, _)) = seats(mac) {
            said.extend(seated.into_iter().map(|(name, _)| name));
            said.extend(empty.map(str::to_owned));
            said.extend(ask);
        }
        said.extend(sentence(mac));
        said.extend(shell::shell_mac_shutdown_note(mac).map(|n| n.as_str().to_owned()));
    }
    for word in [
        "接続中",
        "オンライン",
        "連携済み",
        "認証済み",
        "安全です",
        "RemoteOps",
        "承認しました",
        "停止しました",
        "止めました",
        "住人",
        "主体",
        "世代",
        "nonce",
    ] {
        assert!(!said.contains(word), "{word}");
    }
}

#[test]
fn ending_the_desktop_says_that_the_work_on_the_mac_goes_on() {
    let note =
        |mac: &ShellMacV1| shell::shell_mac_shutdown_note(mac).map(|note| note.as_str().to_owned());
    assert_eq!(
        note(&live(facts(&[muse(), started(Op::Execute)]))).as_deref(),
        Some("アシスタントの実行はMacで続きます。この画面を終えても止まりません。")
    );
    for lane in [Lane::Late, Lane::Lost] {
        assert_eq!(
            note(&aged(facts(&[]), lane, 12)).as_deref(),
            Some("Macの作業の状態は分かりません。この画面を終えても、Macの作業は止まりません。")
        );
    }
    assert_eq!(note(&live(facts(&[assistant()]))), None);
    assert_eq!(note(&ShellMacV1::OFF), None);
}

// ---- on the screen -----------------------------------------------------------------

fn lane_layout(w: usize, h: usize, cfg: &ShellConfigV1) -> ShellLayoutV1 {
    ShellLayoutV1 {
        mac: true,
        ..layout_with(w, h, cfg, true).expect("shell must fit")
    }
}

fn shown(mac: ShellMacV1) -> ShellSnapshotV1 {
    ShellSnapshotV1 {
        mac,
        ..sample_snapshot()
    }
}

fn with_sheet(mut snap: ShellSnapshotV1, first: u8) -> ShellSnapshotV1 {
    let cfg = ShellConfigV1::DEFAULT;
    snap.ui = shell::shell_mac_sheet(cfg, snap.ui).ui;
    for _ in 0..first {
        snap.ui = shell::shell_palette_key(cfg, snap.ui, ShellPaletteKeyV1::Down).ui;
    }
    snap
}

fn draw(layout: &ShellLayoutV1, snap: &ShellSnapshotV1) -> Vec<u32> {
    let mut buf = render(layout, snap);
    shell::render_shell_palette(&mut buf, layout, snap);
    buf
}

#[test]
fn the_copy_redraws_only_its_own_parts() {
    let layout = lane_layout(1280, 720, &ShellConfigV1::DEFAULT);
    let flagged = |a: &ShellSnapshotV1, b: &ShellSnapshotV1| -> Vec<usize> {
        shell::shell_region_changes(&layout, a, b)
            .iter()
            .enumerate()
            .filter_map(|(region, changed)| changed.then_some(region))
            .collect()
    };
    let quiet = shown(live(facts(&[])));
    let joined = shown(live(facts(&[assistant()])));
    assert_eq!(flagged(&quiet, &joined), [REGION_MAC]);
    // Time alone changes nothing while the copy is new.
    let mut later = joined;
    later.mac.age_s = 5;
    later.mac.host_unix_ms += 2_000;
    assert_eq!(flagged(&joined, &later), [0usize; 0]);
    let waits = shown(live(waiting(Step::Application, 1, &[assistant()])));
    assert_eq!(flagged(&joined, &waits), [super::REGION_STATUS, REGION_MAC]);
    // An old copy names its age in the sheet; the bars stay as they are.
    let late = shown(aged(facts(&[assistant()]), Lane::Late, 12));
    let older = shown(aged(facts(&[assistant()]), Lane::Late, 13));
    assert_eq!(flagged(&late, &older), [0usize; 0]);
    assert_eq!(flagged(&joined, &late), [REGION_MAC]);
}

#[test]
fn a_problem_of_the_desktops_own_services_goes_before_what_waits_on_the_mac() {
    let layout = lane_layout(1280, 720, &ShellConfigV1::DEFAULT);
    let mut fine = shown(live(waiting(Step::Application, 1, &[])));
    let mut without = fine;
    without.mac = ShellMacV1::OFF;
    assert_ne!(draw(&layout, &fine), draw(&layout, &without));
    for snap in [&mut fine, &mut without] {
        snap.storage_label = "error";
        // The mark itself is not part of this.
        snap.mac.hidden = false;
    }
    let left = ShellRect {
        x: 0,
        y: layout.status.y,
        w: 400,
        h: layout.status.h,
    };
    let (a, b) = (draw(&layout, &fine), draw(&layout, &without));
    for y in left.y..left.bottom() {
        for x in left.x..left.right() {
            let at = (y * 1280 + x) as usize;
            assert_eq!(a[at], b[at], "the left end changed at {x},{y}");
        }
    }
}

#[test]
fn every_way_in_opens_the_sheet_and_nothing_in_it_acts() {
    let layout = lane_layout(1280, 720, &ShellConfigV1::DEFAULT);
    let cfg = ShellConfigV1::DEFAULT;
    let snap = shown(live(waiting(Step::Application, 1, &[assistant()])));
    let place = shell::shell_region_rect(&layout, REGION_MAC);
    let hits = [
        (place.right() - 20, place.y + place.h / 2),
        (40, layout.status.y + 14),
    ];
    for (x, y) in hits {
        assert_eq!(shell::shell_hit(&layout, &snap, x, y), ShellHitV1::Mac);
    }
    let pressed = ShellUiV1 {
        pressed: ShellHitV1::Mac,
        ..ShellUiV1::REST
    };
    let opened = shell::shell_release(cfg, pressed, ShellHitV1::Mac);
    assert_eq!(
        opened.ui.palette.map(|open| open.sheet()),
        Some(ShellSheetV1::Mac)
    );
    assert_eq!((opened.cfg, opened.io, opened.run), (cfg, None, None));
    // Quiet: the seat of nobody opens it too; the bottom bar has nothing
    // to say and answers as ever.
    let quiet = shown(live(facts(&[])));
    assert_eq!(
        shell::shell_hit(&layout, &quiet, hits[0].0, hits[0].1),
        ShellHitV1::Mac
    );
    let baseline = shown(ShellMacV1::OFF);
    assert_eq!(
        shell::shell_hit(&layout, &quiet, hits[1].0, hits[1].1),
        shell::shell_hit(&layout, &baseline, hits[1].0, hits[1].1)
    );
    assert_ne!(
        shell::shell_hit(&layout, &baseline, hits[0].0, hits[0].1),
        ShellHitV1::Mac
    );
    // Nothing typed there becomes a query or a command.
    let mut ui = opened.ui;
    for key in [
        ShellPaletteKeyV1::Char('>'),
        ShellPaletteKeyV1::Char('x'),
        ShellPaletteKeyV1::Backspace,
        ShellPaletteKeyV1::Down,
        ShellPaletteKeyV1::Up,
    ] {
        let next = shell::shell_palette_key(cfg, ui, key);
        assert_eq!((next.cfg, next.run, next.io), (cfg, None, None));
        ui = next.ui;
        assert_eq!(ui.palette.unwrap().query(), "");
    }
    for key in [ShellPaletteKeyV1::Enter, ShellPaletteKeyV1::Esc] {
        let next = shell::shell_palette_key(cfg, ui, key);
        assert_eq!((next.ui.palette, next.run), (None, None));
    }
    // Ctrl+P and `ai` find it.
    let found = "ai".chars().fold(
        shell::shell_palette_toggled(cfg, ShellUiV1::REST).ui,
        |ui, ch| shell::shell_palette_key(cfg, ui, ShellPaletteKeyV1::Char(ch)).ui,
    );
    let row = found.palette.unwrap().rows[0].unwrap();
    assert_eq!(row.title(), "外部AI（Mac側の写し）");
    let opened = shell::shell_palette_key(cfg, found, ShellPaletteKeyV1::Enter);
    assert_eq!(opened.ui.palette.unwrap().sheet(), ShellSheetV1::Mac);
}

#[test]
fn the_fullest_sheet_is_recorded_whole_for_the_gpu() {
    let full = live(waiting(
        Step::Application,
        1,
        &[started(Op::Execute), muse(), practice()],
    ));
    for preset in ShellThemePresetV1::ALL {
        let layout = lane_layout(1280, 720, &themed(preset));
        for first in [0, 1] {
            let snap = with_sheet(shown(full), first);
            assert!(
                shell::shell_draw_list(&layout, &snap, None).is_some(),
                "{preset:?} {first}"
            );
        }
    }
}

/// Paints the production Task view with HostView replay facts. A real guest
/// connection and the contents of a candidate diff are separate observations.
#[test]
fn task_review_controls_follow_the_available_width_and_keep_the_return_window() {
    use libos_common::host_view::HostViewTaskStateV1 as State;
    use shell::{ShellViewV1, TaskAction, TaskDrawer, TaskTab};
    let export = std::env::var_os("KAGIROI_TASK_VIEW_PREVIEW");
    for (width, height) in [(1440, 900), (1024, 900), (390, 844)] {
        for (preset, theme) in [
            (ShellThemePresetV1::Paper, "light"),
            (ShellThemePresetV1::Midnight, "dark"),
        ] {
            let cfg = themed(preset);
            let l = shell::shell_viewport_layout(width, height, &cfg, true, 8, 16)
                .unwrap()
                .with_view(ShellViewV1::Task);
            for (state, verification, slug) in [
                (State::Executing, Verified::Running, "executing"),
                (
                    State::AwaitingApproval,
                    Verified::PassedCurrent,
                    "awaiting_approval",
                ),
                (State::Failed, Verified::FailedCurrent, "failed"),
            ] {
                let row = HostViewRowV1 {
                    task_state: state,
                    verification,
                    revision: 1,
                    sequence: 5,
                    verification_revision: Some(1),
                    changed_files: Some(1),
                    intent: HostViewTextV1::stripped(
                        "名前を引数で受け取り、日本語で挨拶するようにして",
                    ),
                    ..assistant()
                };
                let mut snap = sample_snapshot();
                snap.ui.view = ShellViewV1::Task;
                snap.ui.task.origin_window = Some(29);
                snap.mac = live(facts(&[row]));
                let pixels = render(&l, &snap);
                if let Some(dir) = &export {
                    let dest =
                        std::path::Path::new(dir).join(format!("{width}-{theme}-{slug}.ppm"));
                    let mut file = format!("P6\n{} {}\n255\n", l.w, l.h).into_bytes();
                    for px in pixels {
                        file.extend_from_slice(&[(px >> 16) as u8, (px >> 8) as u8, px as u8]);
                    }
                    std::fs::write(dest, file).unwrap();
                }
                let press = |snap: &mut ShellSnapshotV1, action: TaskAction| {
                    let expected = ShellHitV1::Task(action);
                    let found = (l.main.y..l.main.bottom()).step_by(8).any(|y| {
                        (l.main.x..l.main.right())
                            .step_by(8)
                            .any(|x| shell::shell_hit(&l, snap, x, y) == expected)
                    });
                    assert!(found, "{width}x{height} {action:?}");
                    assert!(expected.is_button());
                    snap.ui.pressed = expected;
                    let out = shell::shell_release(cfg, snap.ui, expected);
                    snap.ui = out.ui;
                    out
                };
                if l.main.w <= 820 {
                    press(&mut snap, TaskAction::Drawer(TaskDrawer::Navigation));
                    press(&mut snap, TaskAction::Drawer(TaskDrawer::Closed));
                }
                if l.main.w <= 1180 {
                    press(&mut snap, TaskAction::Drawer(TaskDrawer::Details));
                }
                press(&mut snap, TaskAction::Tab(TaskTab::Diff));
                assert_eq!(snap.ui.task.tab, TaskTab::Diff);
                assert_eq!(snap.ui.task.drawer, TaskDrawer::Closed);
                let out = press(&mut snap, TaskAction::Back);
                assert_eq!(out.focus, Some(shell::ShellFocusV1::WindowId(29)));
            }
        }
    }
}

// ---- the connections ---------------------------------------------------------------

fn rungs(row: HostViewRowV1, mac: &ShellMacV1) -> (Vec<Rung>, Option<&'static str>, &'static str) {
    let ladder = shell::shell_mac_ladder(&row, mac);
    (ladder.rungs.to_vec(), ladder.stop, ladder.line)
}

#[test]
fn the_five_steps_follow_the_rung_and_say_why_they_stop() {
    use Rung::{Done as D, NotYet as N, Now as W, Stopped as S};
    let mac = live(facts(&[assistant()]));
    let at = |rung| HostViewRowV1 {
        rung,
        ..assistant()
    };
    for (rung, steps, line) in [
        (0, [W, N, N, N, N], "まだ申請はありません。"),
        (
            1,
            [D, W, N, N, N],
            "申請が届いています。まだ何も許していません。",
        ),
        (2, [D, D, W, N, N], "許可しました。まだ来ていません。"),
        (3, [D, D, D, W, N], "鍵を渡しました。まだ連絡はありません。"),
        (
            4,
            [D, D, D, D, W],
            "連絡がありました。まだ操作の記録はありません。",
        ),
        (5, [D, D, D, D, D], "最初の操作が記録されました。"),
    ] {
        assert_eq!(
            rungs(at(rung), &mac),
            (steps.to_vec(), None, line),
            "{rung}"
        );
    }
    // A permit that was taken back cannot go on: its next step is an
    // outline with the reason.
    let revoked = HostViewRowV1 {
        rung: 2,
        resident: HostViewResidentV1::Revoked,
        ..assistant()
    };
    assert_eq!(rungs(revoked, &mac).0, [D, D, S, N, N].to_vec());
    assert_eq!(rungs(revoked, &mac).1, Some("取り消しました"));
    let mut closed = facts(&[at(3)]);
    closed.entrance = HostViewEntranceV1::Closed;
    assert_eq!(
        rungs(at(3), &live(closed)).1,
        Some("入口は、この起動の間は閉じています")
    );
    // Joined over another work's connection: its steps are that one's.
    let attached = HostViewRowV1 {
        rung: 0,
        attached: true,
        ..assistant()
    };
    let ladder = shell::shell_mac_ladder(&attached, &mac);
    assert!(ladder.attached);
    assert_eq!(
        lines(&live(facts(&[attached])))[6],
        "つながり: 同じ接続で、ほかの作業から参加しています。"
    );
    let stopped = lines(&live(facts(&[revoked])));
    assert_eq!(
        stopped[6],
        "つながり: ●●◌○○ 許可まで。止まっています: 取り消しました。"
    );
}

#[test]
fn the_receiver_marks_when_waiting_began_and_when_a_connection_went_on() {
    let mut desk = Desk::new();
    let mut row = HostViewRowV1 {
        rung: 2,
        sequence: 3,
        ..assistant()
    };
    desk.snapshot(&facts(&[]));
    assert_eq!(desk.view().asked_ms, 0);
    let mut asks = facts(&[]);
    asks.pending_applications = 1;
    desk.run(1_700);
    desk.snapshot(&asks);
    let asked = desk.view().asked_ms;
    assert!(asked != 0 && asked <= desk.now_ms);
    desk.run(1_700);
    desk.snapshot(&asks);
    assert_eq!(desk.view().asked_ms, asked, "the same wait began once");
    desk.run(1_700);
    desk.snapshot(&facts(&[row]));
    let view = desk.view();
    assert_eq!(view.asked_ms, 0);
    let came = view.rung_ms[0];
    assert!(came != 0, "a permit that came is a step further");
    desk.run(1_700);
    row.rung = 3;
    desk.snapshot(&facts(&[row]));
    let view = desk.view();
    assert!(view.rung_ms[0] > came);
    assert_eq!(view.contact_ms[0], view.rung_ms[0]);
    let stepped = view.rung_ms[0];
    desk.run(1_700);
    row.sequence = 4;
    desk.snapshot(&facts(&[row]));
    let view = desk.view();
    assert_eq!(view.rung_ms[0], stepped);
    assert!(view.contact_ms[0] > stepped, "the record went on");
    assert!(view.frame_ms > stepped);
    // The point that lights up for it moves by itself for a moment only.
    assert!(shell::shell_mac_stirs(&view, view.contact_ms[0] + 10));
    assert!(!shell::shell_mac_stirs(&view, view.contact_ms[0] + 1_000));
}
