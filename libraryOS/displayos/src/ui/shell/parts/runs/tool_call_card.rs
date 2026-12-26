//! tool-call-card（道具の呼び出しの行）: one thing an agent did with a
//! tool, as a line: what it did, to what, and how long it has taken. While
//! the call runs its ring turns and the seconds go on; when it ends the
//! ring gives way to a mark. Pressed, the line opens to say what came of
//! it. Lines of calls that follow each other come up one after another.

use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, RISE_PX, SHOW_MS, TOUCH_MS, ease_out};
use super::super::super::paint::{self, Rgb, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::base::spinner::{self, Spin};
use super::super::motion::stagger;
use super::super::{
    Controls, PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};

/// One call: what it did, to what, and what came of it.
#[derive(Clone, Copy, Debug)]
pub(in super::super) struct Call<'a> {
    pub verb: &'a str,
    pub object: &'a str,
    pub detail: &'a str,
}

/// How a line shows at one moment.
#[derive(Clone, Copy, Debug)]
pub(in super::super) struct Line<'a> {
    pub spin: Spin,
    /// The seconds it has taken, as written.
    pub seconds: &'a str,
    /// How strong the pointer's wash is, 0.0 to 1.0.
    pub wash: f32,
    /// How far it is open, 0.0 to 1.0.
    pub open: f32,
    /// How far below its place it still is, and how strong, while it comes.
    pub coming: (f32, f32),
}

/// How high a closed line is, and how much an open one adds.
pub(in super::super) fn line_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 30)
}

pub(in super::super) fn detail_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 20)
}

/// A call's line at the top of `r`, `r.w` wide.
pub(in super::super) fn draw_line(
    surface: &mut Surface<'_>,
    r: ShellRect,
    call: &Call<'_>,
    line: &Line<'_>,
    ground: Rgb,
) {
    let th = surface.th;
    let (dy, strength) = line.coming;
    if strength <= 0.0 {
        return;
    }
    let lh = line_h(&th);
    let open_h = libm::roundf(detail_h(&th) as f32 * line.open.clamp(0.0, 1.0)) as i32;
    let row = ShellRect {
        x: r.x,
        y: r.y + libm::roundf(dy) as i32,
        w: r.w,
        h: lh + open_h,
    };
    if line.wash > 0.0 {
        paint::fill_round_rect(
            surface,
            row,
            scaled(&th, 6),
            th.line,
            (13.0 * line.wash * strength) as u8,
        );
    }
    let pad = scaled(&th, 8);
    let gap = scaled(&th, 10);
    let icon = scaled(&th, 14);
    let cy = row.y + lh / 2;
    let x = row.x + pad;
    let fade = |color: Rgb| kit::faded(ground, color, strength);
    if strength >= 1.0 {
        spinner::draw_ring(
            surface,
            (x + icon / 2) as f32,
            cy as f32,
            icon as f32,
            line.spin,
        );
    } else {
        // While it comes up the ring is only its track, faint.
        paint::ring(
            surface,
            (x + icon / 2) as f32,
            cy as f32,
            icon as f32 / 2.0 - 1.0,
            1.5,
            th.line,
            (40.0 * strength) as u8,
        );
    }
    let secs = kit::digits(th.text(11, fade(th.ink_faint)));
    let secs_w = paint::measure(line.seconds, secs);
    let right = row.right() - pad;
    let _ = paint::text(
        surface,
        right - secs_w,
        th.text_top(cy, 11),
        secs,
        line.seconds,
        secs_w + 1,
    );
    let verb_x = x + icon + gap;
    let verb = th.text(13, fade(th.ink)).semibold();
    let verb_w = paint::text(
        surface,
        verb_x,
        th.text_top(cy, 13),
        verb,
        call.verb,
        right - secs_w - verb_x,
    );
    let object_x = verb_x + verb_w + gap;
    let object = th.text(13, fade(th.ink_soft));
    let room = right - secs_w - gap - object_x;
    if room > 0 {
        let shown = if paint::measure(call.object, object) > room {
            // Cut with an ellipsis where it no longer fits.
            let mut end = 0;
            for (at, ch) in call.object.char_indices() {
                let next = at + ch.len_utf8();
                let mut cut = super::super::super::format::plain(&call.object[..next]);
                let _ = core::fmt::Write::write_str(&mut cut, "…");
                if paint::measure(cut.as_str(), object) > room {
                    break;
                }
                end = next;
            }
            let mut cut = super::super::super::format::plain(&call.object[..end]);
            let _ = core::fmt::Write::write_str(&mut cut, "…");
            cut
        } else {
            super::super::super::format::plain(call.object)
        };
        let _ = paint::text(
            surface,
            object_x,
            th.text_top(cy, 13),
            object,
            shown.as_str(),
            room,
        );
    }
    if open_h > 0 {
        // What came of it, under the words, as far as it is open.
        let clip = ShellRect {
            x: verb_x,
            y: row.y + lh - scaled(&th, 4),
            w: right - verb_x,
            h: open_h + scaled(&th, 2),
        };
        let _ = kit::text_in(
            surface,
            clip,
            verb_x,
            row.y + lh - scaled(&th, 4),
            th.text(12, fade(th.ink_soft)),
            call.detail,
        );
    }
}

/// The seconds `ms` as a line writes them.
fn seconds(ms: u64) -> super::super::super::format::ShellText {
    super::super::super::format::text(format_args!("{}.{} 秒", ms / 1000, ms % 1000 / 100))
}

// ---- the sample -------------------------------------------------------------------

/// The sample's calls, with how long each takes, as in the design.
const CALLS: [(Call<'static>, u64); 4] = [
    (
        Call {
            verb: "調べる",
            object: "システムコールの回数（直近 10 秒）",
            detail: "displayos が accept4 を毎秒 約 5,000 回呼んでいる。戻り値はすべて EAGAIN",
        },
        800,
    ),
    (
        Call {
            verb: "読む",
            object: "displayos の接続待ちの処理",
            detail: "接続が来たかを、待たずに繰り返し確かめている",
        },
        400,
    ),
    (
        Call {
            verb: "頼む",
            object: "ホスト側の Claude（MCP）",
            detail: "接続が来るまで待つ形に直した版を作ってほしい。証拠 2 件を付けた",
        },
        1_600,
    ),
    (
        Call {
            verb: "確かめる",
            object: "システムコールの回数（直近 10 秒）",
            detail: "accept4 は 0 回",
        },
        900,
    ),
];
/// The pause between one call ending and the next one coming.
const BETWEEN_MS: u64 = 260;

/// When call `at` of the sample starts.
fn start_of(at: usize) -> u64 {
    CALLS[..at].iter().map(|(_, ms)| ms + BETWEEN_MS).sum()
}

/// When the last call of the sample has ended and its mark is drawn.
fn all_done_ms() -> u64 {
    start_of(CALLS.len() - 1) + CALLS[CALLS.len() - 1].1 + kit::MARK_MS
}

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 330), line_h(th) + detail_h(th))
}

fn try_size(th: &ShellThemeV1) -> (i32, i32) {
    (
        scaled(th, 330),
        line_h(th) * CALLS.len() as i32 + detail_h(th),
    )
}

/// A look for one line of the sample at `since` into its call: running
/// until it took `ms`, then ended.
fn line_look(look: &PartLook, since: u64, ms: u64) -> (PartLook, u64) {
    let mut one = *look;
    if look.at_rest_now() || since >= ms {
        one.state = ShellPartStateV1::Done;
        one.from = Some(ShellPartStateV1::Running);
        one.since_ms = if look.at_rest_now() {
            look.since_ms
        } else {
            since - ms
        };
        (one, ms)
    } else {
        one.state = ShellPartStateV1::Running;
        (one, since)
    }
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    if look.trying {
        draw_sample(surface, r, look);
        return;
    }
    let (call, ms) = CALLS[0];
    let elapsed = match look.state {
        ShellPartStateV1::Running if look.moves() => look.since_ms % 9_900,
        ShellPartStateV1::Running => 400,
        ShellPartStateV1::Failed => 1_200,
        ShellPartStateV1::Idle | ShellPartStateV1::Hover | ShellPartStateV1::Pressed => ms,
        _ => ms,
    };
    let text = match look.state {
        ShellPartStateV1::Idle => super::super::super::format::plain("待ち"),
        _ => seconds(elapsed),
    };
    let line = Line {
        spin: match look.state {
            ShellPartStateV1::Idle => Spin::Waiting,
            ShellPartStateV1::Hover | ShellPartStateV1::Pressed => Spin::Ended {
                mark: kit::Mark::Check,
                t: 1.0,
                drawn: 1.0,
            },
            _ => Spin::of(look),
        },
        seconds: text.as_str(),
        wash: match look.state {
            ShellPartStateV1::Hover => look.out(0, TOUCH_MS),
            ShellPartStateV1::Pressed => 1.0,
            _ => 0.0,
        },
        open: if look.state == ShellPartStateV1::Pressed {
            look.out(0, MOVE_MS)
        } else {
            0.0
        },
        coming: (0.0, 1.0),
    };
    let _ = th;
    draw_line(surface, r, &call, &line, look.ground);
}

/// The sample to try: the calls come one after another, each running for
/// its time; a press opens or closes a line.
fn draw_sample(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let rise = RISE_PX * th.font_scale as f32 / 100.0;
    let mut y = r.y;
    for (at, (call, ms)) in CALLS.iter().enumerate() {
        let start = start_of(at);
        if !look.at_rest_now() && look.since_ms < start {
            break;
        }
        let since = if look.at_rest_now() {
            u64::MAX
        } else {
            look.since_ms - start
        };
        let (one, taken) = line_look(look, since, *ms);
        let coming = if look.at_rest_now() {
            (0.0, 1.0)
        } else {
            stagger::rise(
                ease_out(super::super::motion::progress(since, SHOW_MS)),
                rise,
            )
        };
        let open = open_of(look, at);
        let text = seconds(taken);
        let line = Line {
            spin: Spin::of(&one),
            seconds: text.as_str(),
            wash: look.lit(at as u8),
            open,
            coming,
        };
        draw_line(
            surface,
            ShellRect {
                y,
                h: line_h(&th),
                ..r
            },
            call,
            &line,
            look.ground,
        );
        y += line_h(&th) + libm::roundf(detail_h(&th) as f32 * open) as i32;
    }
}

/// How far line `at` of the sample is open: the one chosen opens, the one
/// before closes.
fn open_of(look: &PartLook, at: usize) -> f32 {
    let t = look.value_out(MOVE_MS);
    let now = usize::from(look.value) == at + 1;
    let was = usize::from(look.was) == at + 1;
    match (now, was) {
        (true, false) => t,
        (false, true) => 1.0 - t,
        (true, true) => 1.0,
        _ => 0.0,
    }
}

fn moving(look: &PartLook) -> bool {
    if look.trying {
        return look.within(all_done_ms()) || look.value_within(MOVE_MS);
    }
    match look.state {
        ShellPartStateV1::Hover => look.within(TOUCH_MS),
        ShellPartStateV1::Pressed => look.within(MOVE_MS),
        _ => Spin::moving(look),
    }
}

fn controls(th: &ShellThemeV1, r: ShellRect, look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    let mut y = r.y;
    for at in 0..CALLS.len() {
        if !look.at_rest_now() && look.since_ms < start_of(at) {
            break;
        }
        let h = line_h(th) + libm::roundf(detail_h(th) as f32 * open_of(look, at)) as i32;
        out.push(ShellRect { y, h, ..r });
        y += h;
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    let open = u16::from(control) + 1;
    let next = if tried.value == open { 0 } else { open };
    Some(
        ShellPartsTryV1 {
            state: ShellPartStateV1::Running,
            ..*tried
        }
        .valued(next, now_ms),
    )
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "tool-call-card",
    group: ShellPartGroupV1::Runs,
    name: "道具の呼び出しの行",
    role: "エージェントが道具でしたことを一行ずつ出す。動いている間は輪が回って秒数が進み、終わると印になる。押すと結果が開く",
    status: ShellPartStatusV1::Done,
    states: &[
        ShellPartStateV1::Idle,
        ShellPartStateV1::Hover,
        ShellPartStateV1::Pressed,
        ShellPartStateV1::Running,
        ShellPartStateV1::Done,
        ShellPartStateV1::Failed,
    ],
    size,
    draw,
    moving,
    play_ms: 5_200,
    try_size: |th| Some(try_size(th)),
    controls,
    press,
    ..PartV1::BASE
};
