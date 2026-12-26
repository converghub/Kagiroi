//! context-map（文脈の地図）: what an agent has in its context and what it
//! left out: the context as one bar split into what was read (as long as
//! each is large), what is free, and under it the list of what was read
//! and what was not, each with its size. Read, the pieces come into the
//! bar one after another; what did not fit is said so. Picking a piece
//! lights its part of the bar.

use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, SHOW_MS, STAGGER_MS};
use super::super::super::paint::{self, Rgb, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::base::badge::Tag;
use super::super::{
    Controls, PartLook, PartV1, REST, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::common::{self, Stand};

/// The window, in thousands of tokens.
const WINDOW: u32 = 200;
/// What was read: the name, its size (k tokens), and whether it is the
/// conversation rather than a file.
const READ: [(&str, u32, bool); 4] = [
    ("CONTRACT.md・PARTS.md", 14, false),
    ("mod.rs・kit.rs・motion/", 22, false),
    ("見本の部品 4 つ", 26, false),
    ("依頼文と会話", 48, true),
];
/// What was not read, and why.
const LEFT: [(&str, &str); 2] = [
    (
        "gallery.rs の後半",
        "一覧の画面の描き方。部品は呼ばれるだけ",
    ),
    ("charts/・chat/", "ほかの組。この組では使わない"),
];

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 360), scaled(th, 130))
}

fn tag(th: &ShellThemeV1, state: ShellPartStateV1) -> Tag<'static> {
    let t = |words, color, mark| Tag { words, color, mark };
    match state {
        ShellPartStateV1::Running => t("読んでいる", th.brand_low, None),
        ShellPartStateV1::Done => t("110k / 200k", th.ok, Some(kit::Mark::Check)),
        ShellPartStateV1::Failed => t("入りきらない", th.attention, Some(kit::Mark::Cross)),
        _ => t("110k / 200k", th.ink_soft, None),
    }
}

fn bar_rect(th: &ShellThemeV1, r: ShellRect) -> ShellRect {
    ShellRect {
        x: r.x,
        y: r.y + common::head_h(th) + scaled(th, 2),
        w: r.w,
        h: scaled(th, 10),
    }
}

fn row_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 15)
}

fn rows_y(th: &ShellThemeV1, r: ShellRect) -> i32 {
    bar_rect(th, r).bottom() + scaled(th, 6)
}

/// How many pieces have come into the bar in `look`, and how far each is.
fn come(look: &PartLook, at: usize) -> f32 {
    if look.trying {
        return 1.0;
    }
    let since = if look.clock_ms == 0 {
        REST
    } else {
        look.since_ms
    };
    match look.state {
        ShellPartStateV1::Idle | ShellPartStateV1::Hover => 1.0,
        ShellPartStateV1::Running if at >= 2 => 0.0,
        _ if since == REST => 1.0,
        _ => super::super::super::motion::ease_out(super::super::motion::stagger::stagger(
            since,
            at,
            STAGGER_MS * 2,
            SHOW_MS,
        )),
    }
}

fn color_of(th: &ShellThemeV1, live: Rgb, talk: bool) -> Rgb {
    if talk { th.ink_faint } else { live }
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    kit::inside(surface, r, |surface, r| draw_in(surface, r, look));
}

fn draw_in(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let now = tag(&th, look.state);
    let ring = if look.state == ShellPartStateV1::Running {
        scaled(&th, 16)
    } else {
        0
    };
    let cy = common::head(
        surface,
        r,
        "Claude の文脈",
        None,
        common::tag_w(&th, &now) + ring,
    );
    let before = look.from.map(|from| tag(&th, from));
    common::head_tag(surface, r, cy, look, &now, before.as_ref());
    if ring > 0 {
        common::stand_mark(
            surface,
            (r.right() - common::tag_w(&th, &now) - ring / 2 - 2) as f32,
            cy as f32,
            scaled(&th, 11) as f32,
            Stand::At,
            look,
            1.0,
        );
    }
    let picked = (look.trying && look.value > 0).then(|| usize::from(look.value - 1));
    let t = common::value_t(look);
    // The bar: each piece as long as it is large, then what is free.
    let bar = bar_rect(&th, r);
    paint::fill_round_rect(surface, bar, scaled(&th, 3), th.line, th.line_alpha.max(16));
    let per = bar.w as f32 / WINDOW as f32;
    let mut x = bar.x as f32;
    let failed = look.state == ShellPartStateV1::Failed;
    let extra = if failed { 120 } else { 0 };
    for (at, (_, k, talk)) in READ.iter().enumerate() {
        let k = if *talk { *k + extra } else { *k };
        let w = (k as f32 * per * come(look, at)).min(bar.right() as f32 - x);
        if w <= 0.0 {
            continue;
        }
        let dim = picked.is_some_and(|p| p != at);
        let alpha = if dim { 230.0 - 150.0 * t } else { 230.0 };
        // A pixel of the ground between two pieces.
        let pw = (libm::roundf(x + w) - libm::roundf(x)) as i32 - 1;
        if pw <= 0 {
            x += w;
            continue;
        }
        paint::fill_rect(
            surface,
            ShellRect {
                x: libm::roundf(x) as i32,
                y: bar.y,
                w: pw,
                h: bar.h,
            },
            kit::faded(look.ground, color_of(&th, look.live, *talk), alpha / 255.0),
        );
        x += w;
    }
    // What does not fit is cut at the end of the bar, marked.
    if failed && x >= bar.right() as f32 - 1.0 {
        common::stand_mark(
            surface,
            (bar.right() - scaled(&th, 6)) as f32,
            (bar.y + bar.h / 2) as f32,
            scaled(&th, 9) as f32,
            Stand::Wrong,
            look,
            kit::mark_drawn(look),
        );
    }
    // The list: what was read, then what was not.
    let rh = row_h(&th);
    let top = rows_y(&th, r);
    let half = r.w / 2;
    for (at, (name, k, talk)) in READ.iter().enumerate() {
        let y = top + (at as i32 % 2) * rh;
        let x = r.x + (at as i32 / 2) * half;
        let rcy = y + rh / 2;
        let row = ShellRect {
            x,
            y,
            w: half - scaled(&th, 4),
            h: rh,
        };
        if look.trying {
            let (lit, held) = common::touch(look, at as u8);
            common::row_wash(
                surface,
                row,
                lit.max(if picked == Some(at) { 0.8 } else { 0.0 }),
                held,
            );
        }
        let shown = come(look, at) > 0.0;
        paint::fill_rect(
            surface,
            ShellRect {
                x: x + scaled(&th, 3),
                y: rcy - scaled(&th, 3),
                w: scaled(&th, 6),
                h: scaled(&th, 6),
            },
            if shown {
                color_of(&th, look.live, *talk)
            } else {
                th.line
            },
        );
        let size = super::super::super::format::text(format_args!(
            "{}k",
            if *talk { *k + extra } else { *k }
        ));
        let num = common::mono(&th, 11, th.ink_faint);
        let nw = paint::measure(size.as_str(), num);
        let _ = paint::text(
            surface,
            row.right() - nw - scaled(&th, 4),
            th.text_top(rcy, 11),
            num,
            size.as_str(),
            nw + 1,
        );
        let _ = common::text_fit(
            surface,
            x + scaled(&th, 13),
            th.text_top(rcy, 11),
            th.text(11, if shown { th.ink } else { th.ink_faint }),
            name,
            row.right() - nw - scaled(&th, 10) - x - scaled(&th, 13),
        );
    }
    let ly = top + rh * 2 + scaled(&th, 4);
    let _ = paint::text(
        surface,
        r.x,
        th.text_top(ly + rh / 2, 11),
        th.text(11, th.ink_faint),
        "読まなかった",
        scaled(&th, 70),
    );
    for (at, (name, _)) in LEFT.iter().enumerate() {
        let x = r.x + scaled(&th, 76) + at as i32 * scaled(&th, 140);
        let chip = ShellRect {
            x,
            y: ly + scaled(&th, 1),
            w: scaled(&th, 132),
            h: rh - scaled(&th, 2),
        };
        paint::stroke_round_rect(
            surface,
            chip,
            scaled(&th, 4),
            th.line,
            th.line_alpha.max(50),
        );
        let _ = common::text_fit(
            surface,
            chip.x + scaled(&th, 6),
            th.text_top(chip.y + chip.h / 2, 11),
            th.text(11, th.ink_soft),
            name,
            chip.w - scaled(&th, 12),
        );
    }
    let say = |v: u16| -> &'static str {
        match v {
            0 => match look.state {
                ShellPartStateV1::Running => "見本の部品を読んでいる",
                ShellPartStateV1::Failed => "会話が長く、見本の部品の 2 つが入らない",
                _ => LEFT[0].1,
            },
            1 => "部品を書く人の決まりの正本と項目表",
            2 => "部品の型と、組で使う描き方",
            3 => "ボタン・段階の進み・承認のカード・世代の履歴",
            _ => "依頼文と、これまでのやりとり",
        }
    };
    let value = if look.trying { look.value } else { 0 };
    common::foot(
        surface,
        r,
        r.x,
        r.right(),
        common::was(look).map(say),
        say(value),
        th.text(11, th.ink_soft),
        t,
        look.ground,
    );
}

fn moving(look: &PartLook) -> bool {
    if look.trying {
        return look.value_within(MOVE_MS);
    }
    match look.state {
        ShellPartStateV1::Running => look.moves(),
        ShellPartStateV1::Done | ShellPartStateV1::Failed => {
            look.within(STAGGER_MS * 6 + SHOW_MS + kit::MARK_MS)
        }
        _ => false,
    }
}

fn controls(th: &ShellThemeV1, r: ShellRect, _look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    let top = rows_y(th, r);
    let half = r.w / 2;
    for at in 0..READ.len() as i32 {
        out.push(ShellRect {
            x: r.x + (at / 2) * half,
            y: top + (at % 2) * row_h(th),
            w: half - scaled(th, 4),
            h: row_h(th),
        });
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    let value = u16::from(control) + 1;
    Some(tried.valued(if tried.value == value { 0 } else { value }, now_ms))
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "context-map",
    group: ShellPartGroupV1::Decisions,
    name: "文脈の地図",
    role: "エージェントの文脈を一本の棒に分け、読んだもの（大きさの長さ）と空きを示し、下に読んだもの・読まなかったものと大きさを並べる。読むと順に棒に入り、入りきらないときはそう示す",
    status: ShellPartStatusV1::Done,
    states: &[
        ShellPartStateV1::Idle,
        ShellPartStateV1::Running,
        ShellPartStateV1::Done,
        ShellPartStateV1::Failed,
    ],
    size,
    draw,
    moving,
    play_ms: STAGGER_MS * 6 + SHOW_MS + kit::MARK_MS,
    try_size: |th| Some(size(th)),
    controls,
    press,
    ..PartV1::BASE
};
