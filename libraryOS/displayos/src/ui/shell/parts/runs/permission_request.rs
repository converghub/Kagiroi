//! permission-request（許可の求め）: Claude Code asks before it uses a
//! tool — what it wants to run, on what, and why — and the person answers:
//! once, for the rest of this run, or no. Once allowed, the ring by the
//! command turns while the tool runs and the lines make way for what came
//! of it; refused, the card says so and that Claude Code was told. The tag
//! says where the question stands, and an answer can be taken back.

use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, SHOW_MS, STAGGER_MS, TOUCH_MS};
use super::super::super::paint::{self, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::super::widgets::{self, ButtonLevel};
use super::super::base::badge::{self, Tag};
use super::super::base::card;
use super::super::base::spinner::{self, Spin};
use super::super::{
    Controls, PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::run_controls::{Decided, button, button_off, text_fit};

/// What Claude Code asks to do.
#[derive(Clone, Copy, Debug)]
pub(in super::super) struct Ask<'a> {
    /// The kind of tool, in words: "コマンドを実行", "ファイルを書く".
    pub kind: &'a str,
    /// What it would run or touch, as written.
    pub command: &'a str,
    /// What it touches, and why it asks, as a key and a value each.
    pub lines: &'a [(&'a str, &'a str)],
}

/// The answer given.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Answer {
    Once,
    ForTheRun,
    No,
}

impl Answer {
    const fn of(value: u16) -> Self {
        match value {
            1 => Self::ForTheRun,
            2 => Self::No,
            _ => Self::Once,
        }
    }
}

const ASK: Ask<'static> = Ask {
    kind: "コマンドを実行",
    command: "pkg add ripgrep",
    lines: &[
        ("対象", "置き場に書く · 新しい世代 43 を作る"),
        // Why it asks at all: the package service's verdict.
        ("範囲の外", "新しい出どころからの取得（pkgd の判定）"),
        ("理由", "ファイルの検索に rg を使いたい"),
    ],
};

/// How long the tool runs in the sample to try.
const WORK_MS: u64 = 1_300;

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 400), scaled(th, 168))
}

fn tag(th: &ShellThemeV1, state: ShellPartStateV1, answer: Answer) -> Tag<'static> {
    let t = |words, color, mark| Tag { words, color, mark };
    match state {
        ShellPartStateV1::Running => t("実行中", th.brand_low, None),
        ShellPartStateV1::Done => t("許した", th.ok, Some(kit::Mark::Check)),
        ShellPartStateV1::Failed => t("断った", th.ink_soft, Some(kit::Mark::Cross)),
        ShellPartStateV1::Disabled => t("期限切れ", th.ink_faint, None),
        _ if answer == Answer::No => t("断った", th.ink_soft, Some(kit::Mark::Cross)),
        _ => Decided::Outside.tag(th),
    }
}

/// What the card says under the command in `state`.
fn lines(state: ShellPartStateV1, answer: Answer) -> &'static [(&'static str, &'static str)] {
    match (state, answer) {
        (ShellPartStateV1::Running, Answer::ForTheRun) => &[
            ("実行", "pkg add ripgrep を実行しています"),
            ("許可", "この作業の間は聞かずに通す"),
        ],
        (ShellPartStateV1::Running, _) => &[
            ("実行", "pkg add ripgrep を実行しています"),
            ("許可", "1 回だけ · 04:02"),
        ],
        (ShellPartStateV1::Done, Answer::ForTheRun) => &[
            ("結果", "世代 43 を作った · ripgrep 14.1.1"),
            ("許可", "この作業の間は聞かずに通す"),
        ],
        (ShellPartStateV1::Done, _) => &[
            ("結果", "世代 43 を作った · ripgrep 14.1.1"),
            ("許可", "1 回だけ · 04:02"),
        ],
        (ShellPartStateV1::Failed, _) => &[
            ("答え", "断った · 04:02"),
            ("Claude", "断られたことを伝えた"),
        ],
        (ShellPartStateV1::Disabled, _) => &[
            ("対象", "置き場に書く · 新しい世代 43 を作る"),
            ("期限", "作業が終わったので答えられません"),
        ],
        _ => ASK.lines,
    }
}

/// The answers the card offers.
fn answers(
    state: ShellPartStateV1,
    answer: Answer,
    trying: bool,
) -> &'static [(&'static str, ButtonLevel)] {
    match (state, answer) {
        (ShellPartStateV1::Running, _) => &[],
        (ShellPartStateV1::Done, Answer::ForTheRun) => &[("許可を返す", ButtonLevel::Normal)],
        (ShellPartStateV1::Done, _) if trying => &[("最初から", ButtonLevel::Normal)],
        (ShellPartStateV1::Done, _) => &[("記録を見る", ButtonLevel::Quiet)],
        (ShellPartStateV1::Failed, _) => &[("答えを取り消す", ButtonLevel::Normal)],
        _ => &[
            ("1 回だけ許す", ButtonLevel::Primary),
            ("この作業の間は許す", ButtonLevel::Normal),
            ("断る", ButtonLevel::Quiet),
        ],
    }
}

fn answer_rects(th: &ShellThemeV1, r: ShellRect, list: &[(&str, ButtonLevel)]) -> [ShellRect; 3] {
    let pad = scaled(th, 12);
    let h = scaled(th, 26);
    let y = r.bottom() - pad - h;
    let mut out = [ShellRect::EMPTY; 3];
    let mut x = r.x + pad;
    for (at, (words, _)) in list.iter().enumerate().take(3) {
        let w = widgets::button_width(th, words);
        out[at] = ShellRect { x, y, w, h };
        x += w + scaled(th, 6);
    }
    out
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    kit::inside(surface, r, |surface, r| draw_ask(surface, r, look, &ASK));
}

/// The card of a question in `r` as `look` shows it.
pub(in super::super) fn draw_ask(
    surface: &mut Surface<'_>,
    r: ShellRect,
    look: &PartLook,
    ask: &Ask<'_>,
) {
    let th = surface.th;
    let state = look.state;
    let answer = Answer::of(look.value);
    let disabled = state == ShellPartStateV1::Disabled;
    widgets::card(surface, r);
    let pad = scaled(&th, 12);
    let head_cy = r.y + pad + scaled(&th, 8);
    let now = tag(&th, state, answer);
    let before = look.from.map(|from| tag(&th, from, Answer::of(look.was)));
    let tag_w = badge::width(&th, &now);
    let title = th
        .text(13, if disabled { th.ink_soft } else { th.ink })
        .semibold();
    let _ = text_fit(
        surface,
        r.x + pad,
        th.text_top(head_cy, 13),
        title,
        "Claude が許可を求めています",
        r.w - pad * 3 - tag_w,
    );
    badge::draw_tag(
        surface,
        r.right() - pad,
        head_cy,
        &now,
        before.as_ref().filter(|b| b.words != now.words),
        look.out(0, MOVE_MS),
        kit::mark_drawn(look),
        th.card,
    );
    // The command, in a box of its own, and what it does now.
    let cmd_cy = head_cy + scaled(&th, 25);
    let kind_style = th.text(11, if disabled { th.ink_dim } else { th.ink_faint });
    let kind_w = paint::text(
        surface,
        r.x + pad,
        th.text_top(cmd_cy, 11),
        kind_style,
        ask.kind,
        r.w / 3,
    );
    let mono = kit::digits(th.text(12, if disabled { th.ink_soft } else { th.ink }));
    let chip_x = r.x + pad + kind_w + scaled(&th, 8);
    let chip_w = (paint::measure(ask.command, mono) + scaled(&th, 14))
        .min(r.right() - pad - chip_x - scaled(&th, 24));
    let chip = ShellRect {
        x: chip_x,
        y: cmd_cy - scaled(&th, 11),
        w: chip_w,
        h: scaled(&th, 22),
    };
    paint::fill_round_rect(surface, chip, scaled(&th, 5), th.line, 12);
    paint::stroke_round_rect(
        surface,
        chip,
        scaled(&th, 5),
        th.line,
        th.line_alpha.max(30) / 2,
    );
    let _ = text_fit(
        surface,
        chip.x + scaled(&th, 7),
        th.text_top(cmd_cy, 12),
        mono,
        ask.command,
        chip.w - scaled(&th, 14),
    );
    // While the tool runs, a ring by the command; when it ends, its mark.
    let ring_cx = (chip.right() + scaled(&th, 14)) as f32;
    let ring = scaled(&th, 13) as f32;
    match state {
        ShellPartStateV1::Running => spinner::draw_ring(
            surface,
            ring_cx,
            cmd_cy as f32,
            ring,
            Spin::Turning((look.clock_ms != 0 && !look.at_rest_now()).then_some(look.clock_ms)),
        ),
        ShellPartStateV1::Done => {
            spinner::draw_ring(surface, ring_cx, cmd_cy as f32, ring, Spin::of(look))
        }
        _ => {}
    }
    // The lines: what it touches and why; then what came of it.
    let shown = lines(state, answer);
    let arriving = (matches!(
        state,
        ShellPartStateV1::Running | ShellPartStateV1::Done | ShellPartStateV1::Failed
    ) && look.moves())
    .then_some(look.since_ms);
    card::draw_pairs(
        surface,
        r.x + pad,
        cmd_cy + scaled(&th, 17),
        r.w - pad * 2,
        shown,
        disabled,
        arriving,
        th.card,
    );
    // The answers.
    let list = answers(state, answer, look.trying);
    let rects = answer_rects(&th, r, list);
    for (at, (words, level)) in list.iter().enumerate() {
        if disabled {
            button_off(surface, rects[at], words);
        } else {
            button(surface, rects[at], look, at as u8, words, *level);
        }
    }
    if state == ShellPartStateV1::Running {
        let cy = r.bottom() - pad - scaled(&th, 13);
        let _ = paint::text(
            surface,
            r.x + pad,
            th.text_top(cy, 11),
            th.text(11, th.ink_faint),
            "答えを伝えました。Claude が続けています",
            r.w - pad * 2,
        );
    }
}

fn moving(look: &PartLook) -> bool {
    match look.state {
        ShellPartStateV1::Hover => look.within(TOUCH_MS),
        ShellPartStateV1::Running => look.clock_ms != 0 && !look.at_rest_now(),
        ShellPartStateV1::Done | ShellPartStateV1::Failed => {
            look.within(MOVE_MS.max(kit::MARK_MS).max(SHOW_MS + 2 * STAGGER_MS))
        }
        ShellPartStateV1::Idle if look.trying => look.within(MOVE_MS),
        _ => false,
    }
}

fn try_look(tried: &ShellPartsTryV1, now_ms: u64) -> PartLook {
    let mut look = super::super::default_try_look(tried, now_ms);
    if tried.state == ShellPartStateV1::Running {
        if look.at_rest_now() {
            look.state = ShellPartStateV1::Done;
            look.from = None;
        } else if look.since_ms >= WORK_MS {
            look.state = ShellPartStateV1::Done;
            look.from = Some(ShellPartStateV1::Running);
            look.since_ms -= WORK_MS;
        }
    }
    look
}

fn controls(th: &ShellThemeV1, r: ShellRect, look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    if look.state == ShellPartStateV1::Disabled {
        return out;
    }
    let list = answers(look.state, Answer::of(look.value), look.trying);
    let rects = answer_rects(th, r, list);
    for rect in rects.iter().take(list.len()) {
        out.push(*rect);
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    let look = try_look(tried, now_ms);
    let with = |state, value| ShellPartsTryV1 {
        state,
        from: Some(look.state),
        at_ms: now_ms,
        was: tried.value,
        value,
        changed_ms: now_ms,
        ..*tried
    };
    Some(match (look.state, control) {
        (ShellPartStateV1::Running, _) => return None,
        (ShellPartStateV1::Done | ShellPartStateV1::Failed, _) => with(ShellPartStateV1::Idle, 0),
        (_, 0) => with(ShellPartStateV1::Running, 0),
        (_, 1) => with(ShellPartStateV1::Running, 1),
        (_, 2) => with(ShellPartStateV1::Failed, 2),
        _ => return None,
    })
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "permission-request",
    group: ShellPartGroupV1::Runs,
    name: "許可の求め",
    role: "Claude が道具を使う許可を求めたときに、するコマンドと対象、自動で進める範囲の外である理由を見せ、1 回だけ許す・この作業の間は許す・断るで答える",
    status: ShellPartStatusV1::Done,
    states: &[
        ShellPartStateV1::Idle,
        ShellPartStateV1::Hover,
        ShellPartStateV1::Pressed,
        ShellPartStateV1::Running,
        ShellPartStateV1::Done,
        ShellPartStateV1::Failed,
        ShellPartStateV1::Disabled,
    ],
    size,
    draw,
    moving,
    play_ms: 2_000,
    try_size: |th| Some(size(th)),
    try_look,
    controls,
    press,
};
