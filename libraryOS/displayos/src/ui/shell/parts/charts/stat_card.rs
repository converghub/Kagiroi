//! stat-card（数値のカード）: one number with its unit, what it means and
//! where it comes from, on one card: how long a service stood still while
//! it was swapped for its new version, and how long until the new one was
//! known to be well. A new record rolls the digits to its value; a swap
//! still going on shows a turning ring where the number will be, one that
//! was rolled back a cross and why, and none at all a dash and why.
//!
//! The sample is the supervisor's record of the live swaps (live-swap,
//! 2026-12-08): 968 ms and 1,479 ms in the fifth run, measured.

use super::super::super::format::{self, ShellText};
use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, SWAP_PX, TICKER_MS, ease_out};
use super::super::super::paint::{self, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::super::widgets::{self, ButtonLevel};
use super::super::base::button::{self, Words};
use super::super::{
    Controls, PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::plot::{self, Reading};

/// A number a card shows: what it is, its value and unit, what it means
/// and where it comes from, and a second value beside it.
#[derive(Clone, Copy, Debug)]
pub(in super::super) struct Stat<'a> {
    pub label: &'a str,
    /// What it is of: the versions swapped.
    pub of: &'a str,
    pub value: Reading,
    pub unit: &'a str,
    pub second_label: &'a str,
    pub second: Reading,
    pub meaning: &'a str,
    pub source: &'a str,
}

/// How a card shows at one moment.
#[derive(Clone, Copy, Debug)]
pub(in super::super) struct Shown<'a> {
    /// The card it changes from, and how far the change is (`None`: done).
    pub was: Option<(&'a Stat<'a>, u64)>,
    /// What is said where a value is missing.
    pub why: &'a str,
    /// The mark that lands after the second value (`kit::mark_drawn`).
    pub mark: Option<(kit::Mark, f32)>,
}

/// How high a card is.
pub(in super::super) fn height(th: &ShellThemeV1) -> i32 {
    scaled(th, 92)
}

fn value_text(v: Reading) -> ShellText {
    match v {
        Reading::Value(v) => plot::number(f64::from(v), 0),
        _ => ShellText::EMPTY,
    }
}

/// The card `stat` in `r`, as `shown` says, in the state of `look`.
pub(in super::super) fn draw_stat(
    surface: &mut Surface<'_>,
    r: ShellRect,
    stat: &Stat<'_>,
    shown: &Shown<'_>,
    look: &PartLook,
) {
    let th = surface.th;
    let ground = look.ground;
    let row = |k: i32| r.y + scaled(&th, [8, 34, 62, 80][k as usize]);
    // What it is, and of what.
    let of_style = plot::note(&th, th.ink_faint);
    let of_w = paint::measure(stat.of, of_style);
    let _ = plot::words(
        surface,
        ShellRect {
            w: r.w - of_w - scaled(&th, 10),
            ..r
        },
        r.x,
        row(0),
        th.text(12, th.ink_soft),
        stat.label,
    );
    match shown.was.filter(|(was, _)| was.of != stat.of) {
        Some((was, t)) => kit::text_swap(
            surface,
            r,
            r.right() - of_w,
            plot::top(&th, row(0), 11),
            Some((was.of, of_style)),
            (stat.of, of_style),
            ease_out(super::super::motion::progress(t, MOVE_MS)),
            SWAP_PX * th.font_scale as f32 / 100.0 * 0.7,
            ground,
        ),
        None => {
            let _ = plot::words_right(surface, r, r.right(), row(0), of_style, stat.of);
        }
    }
    // The number, its unit, and the second value at the right.
    let big = plot::digits(&th, 22, th.ink);
    let adv = paint::measure("0", big);
    let cols = 5;
    let number_x = r.x;
    match stat.value {
        Reading::Value(_) => {
            let new = value_text(stat.value);
            let old = shown
                .was
                .map_or(ShellText::EMPTY, |(was, _)| value_text(was.value));
            // The number stands at the left: as many columns as the longer
            // of the two, and the unit follows it.
            let n = new.as_str().len().max(old.as_str().len()).clamp(1, cols);
            let new_w = adv * n as i32;
            kit::ticker(
                surface,
                number_x + new_w,
                plot::top(&th, row(1), 22),
                big,
                old.as_str(),
                new.as_str(),
                n,
                shown.was.map(|(_, t)| t),
                TICKER_MS,
            );
            let _ = plot::words(
                surface,
                r,
                number_x + new_w + scaled(&th, 4),
                row(1) + scaled(&th, 3),
                th.text(12, th.ink_faint),
                stat.unit,
            );
        }
        other => {
            let size = scaled(&th, 14) as f32;
            plot::missing(
                surface,
                other,
                number_x as f32 + size / 2.0,
                row(1) as f32,
                size,
                look,
                kit::mark_drawn(look),
            );
            let _ = plot::words(
                surface,
                ShellRect { w: r.w / 2, ..r },
                number_x + size as i32 + scaled(&th, 8),
                row(1),
                th.text(12, th.ink_soft),
                shown.why,
            );
        }
    }
    let second_style = plot::digits(&th, 13, th.ink_soft);
    let second = value_text(stat.second);
    let second_w = paint::measure("0", second_style) * 5;
    let unit_w = paint::measure(stat.unit, plot::note(&th, [0; 3]));
    let second_right = r.right() - unit_w - scaled(&th, 3);
    match stat.second {
        Reading::Value(_) => {
            let old = shown
                .was
                .map_or(ShellText::EMPTY, |(was, _)| value_text(was.second));
            kit::ticker(
                surface,
                second_right,
                plot::top(&th, row(1) + scaled(&th, 3), 13),
                second_style,
                old.as_str(),
                second.as_str(),
                5,
                shown.was.map(|(_, t)| t),
                TICKER_MS,
            );
            let _ = plot::words_right(
                surface,
                r,
                r.right(),
                row(1) + scaled(&th, 3),
                plot::note(&th, th.ink_faint),
                stat.unit,
            );
        }
        _ => {
            let _ = plot::words_right(
                surface,
                r,
                r.right(),
                row(1) + scaled(&th, 3),
                plot::note(&th, th.ink_dim),
                "—",
            );
        }
    }
    let label_style = plot::note(&th, th.ink_faint);
    let label_w = paint::measure(stat.second_label, label_style);
    let mut label_x = second_right - second_w - scaled(&th, 6) - label_w;
    if let Some((mark, drawn)) = shown.mark {
        let size = scaled(&th, 11) as f32;
        let color = match mark {
            kit::Mark::Check => th.ok,
            kit::Mark::Cross => th.attention,
        };
        kit::mark(
            surface,
            (label_x - scaled(&th, 15)) as f32,
            (row(1) + scaled(&th, 3)) as f32 - size / 2.0,
            size,
            mark,
            drawn,
            color,
        );
    }
    label_x = label_x.max(r.x + r.w / 2);
    let _ = plot::words(
        surface,
        r,
        label_x,
        row(1) + scaled(&th, 3),
        label_style,
        stat.second_label,
    );
    // What it means, and where it comes from.
    let _ = plot::words(
        surface,
        r,
        r.x,
        row(2),
        plot::note(&th, th.ink_faint),
        stat.meaning,
    );
    let _ = plot::words(
        surface,
        r,
        r.x,
        row(3),
        plot::note(&th, th.ink_dim),
        stat.source,
    );
}

// ---- the sample -------------------------------------------------------------------

/// The supervisor's records of the live swaps (live-swap, 2026-12-08),
/// measured: the time the service stood still and the time until the new
/// version was known to be well.
const SWAPS: [Stat<'static>; 4] = [
    record(
        "1.0.0 → 2.0.0",
        968.0,
        1_479.0,
        "監督の記録・5 回目（実測）",
    ),
    record(
        "2.0.0 → 1.0.0",
        614.0,
        1_124.0,
        "監督の記録・5 回目の undo（実測）",
    ),
    record(
        "1.0.0 → 2.0.0",
        872.0,
        1_382.0,
        "監督の記録・7 回目（実測）",
    ),
    record(
        "2.0.0 → 1.0.0",
        810.0,
        1_320.0,
        "監督の記録・7 回目の undo（実測）",
    ),
];

const fn record(
    of: &'static str,
    stalled: f32,
    healthy: f32,
    source: &'static str,
) -> Stat<'static> {
    Stat {
        label: "入れ替えで止まっていた間",
        of,
        value: Reading::Value(stalled),
        unit: "ms",
        second_label: "正常の確認まで",
        second: Reading::Value(healthy),
        meaning: "古い版の最後の確定から、新しい版の最初の確定まで",
        source,
    }
}

const NEXT: Words<'static> = Words {
    ready: "次の記録",
    working: "次の記録",
    done: "次の記録",
    failed: "次の記録",
};

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 320), height(th))
}

fn try_size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 320), height(th) + scaled(th, 32))
}

fn button_rect(th: &ShellThemeV1, r: ShellRect) -> ShellRect {
    let h = scaled(th, 24);
    ShellRect {
        x: r.x,
        y: r.bottom() - h,
        w: widgets::button_width(th, NEXT.ready),
        h,
    }
}

/// The card and how it shows in `look`.
fn shown(look: &PartLook) -> (Stat<'static>, Shown<'static>) {
    let first = SWAPS[0];
    let change = plot::since(look);
    match look.state {
        _ if look.trying => {
            let at = usize::from(look.value) % SWAPS.len();
            let was = usize::from(look.was) % SWAPS.len();
            let t = plot::value_since(look).filter(|_| at != was);
            (
                SWAPS[at],
                Shown {
                    was: t.map(|t| (&SWAPS[was], t)),
                    why: "",
                    mark: None,
                },
            )
        }
        ShellPartStateV1::Running => (
            Stat {
                value: Reading::Pending,
                second: Reading::Pending,
                source: "監督の記録を待っています",
                ..first
            },
            Shown {
                was: None,
                why: "入れ替えています",
                mark: None,
            },
        ),
        ShellPartStateV1::Done => (
            first,
            Shown {
                was: change.map(|t| (&PENDING, t)),
                why: "",
                mark: Some((kit::Mark::Check, kit::mark_drawn(look))),
            },
        ),
        ShellPartStateV1::Failed => (
            Stat {
                of: "2.0.0 → 3.0.0",
                value: Reading::Failed,
                second: Reading::Failed,
                meaning: "3.0.0 が 20 秒のうちに正常を知らせず、2.0.0 に戻した",
                source: "監督の記録・5 回目（実測）",
                ..first
            },
            Shown {
                was: None,
                why: "戻したので測れません",
                mark: None,
            },
        ),
        ShellPartStateV1::Disabled => (
            Stat {
                of: "",
                value: Reading::Absent,
                second: Reading::Absent,
                source: "監督の記録はまだありません",
                ..first
            },
            Shown {
                was: None,
                why: "まだ入れ替えていません",
                mark: None,
            },
        ),
        _ => (
            first,
            Shown {
                was: None,
                why: "",
                mark: None,
            },
        ),
    }
}

/// The card a value comes into when its record arrives: nothing yet.
const PENDING: Stat<'static> = Stat {
    value: Reading::Pending,
    second: Reading::Pending,
    ..SWAPS[0]
};

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    kit::inside(surface, r, |surface, r| {
        let th = surface.th;
        let (stat, how) = shown(look);
        let card = ShellRect {
            h: height(&th),
            ..r
        };
        draw_stat(surface, card, &stat, &how, look);
        if look.trying {
            let mut one = *look;
            one.state = ShellPartStateV1::Idle;
            button::draw_button(
                surface,
                button_rect(&th, r),
                &one,
                ButtonLevel::Quiet,
                &NEXT,
                0.0,
                0,
            );
            let place = format::text(format_args!(
                "{} / {}",
                usize::from(look.value) % SWAPS.len() + 1,
                SWAPS.len()
            ));
            let _ = plot::words_right(
                surface,
                r,
                r.right(),
                button_rect(&th, r).y + button_rect(&th, r).h / 2,
                plot::digits(&th, 11, th.ink_faint),
                place.as_str(),
            );
        }
    });
}

/// How long a new value takes to stand still.
const ROLL_MS: u64 = TICKER_MS + 4 * super::super::super::motion::STAGGER_MS;

fn moving(look: &PartLook) -> bool {
    if look.trying {
        return look.value_within(ROLL_MS.max(MOVE_MS));
    }
    match look.state {
        ShellPartStateV1::Running => look.clock_ms != 0 && !look.at_rest_now(),
        ShellPartStateV1::Done => look.within(ROLL_MS.max(kit::MARK_MS)),
        ShellPartStateV1::Failed => look.within(kit::MARK_MS),
        _ => false,
    }
}

fn controls(th: &ShellThemeV1, r: ShellRect, _look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    out.push(button_rect(th, r));
    out
}

fn press(tried: &ShellPartsTryV1, _control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    Some(tried.valued((tried.value + 1) % SWAPS.len() as u16, now_ms))
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "stat-card",
    group: ShellPartGroupV1::Charts,
    name: "数値のカード",
    role: "一つの数値を、単位・意味・出どころと一枚にまとめる。新しい記録が来ると桁が回る（入れ替えで止まっていた時間）",
    status: ShellPartStatusV1::Done,
    states: &[
        ShellPartStateV1::Idle,
        ShellPartStateV1::Running,
        ShellPartStateV1::Done,
        ShellPartStateV1::Failed,
        ShellPartStateV1::Disabled,
    ],
    size,
    draw,
    moving,
    play_ms: ROLL_MS + kit::MARK_MS,
    try_size: |th| Some(try_size(th)),
    controls,
    press,
    ..PartV1::BASE
};
