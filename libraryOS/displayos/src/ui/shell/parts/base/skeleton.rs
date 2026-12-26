//! skeleton（読み込み中の形）: where something will be before it comes,
//! drawn as pale shapes where its rows will stand. The shapes stand still:
//! nothing in them pretends to move while nothing arrives. When the rows
//! come, each shape gives way to its words, one row after another; when
//! they cannot come, the shapes go and a line says what could not be read.

use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, RISE_PX, SHOW_MS, STAGGER_MS, ease_out};
use super::super::super::paint::{self, Rgb, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::super::widgets::{self, ButtonLevel, Touch};
use super::super::motion::stagger;
use super::super::{
    Controls, PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};

/// A pale shape where a word will stand: `w` wide at `x`, its middle at
/// `cy`, `strength` of the way in over `ground`.
pub(in super::super) fn draw_shape(
    surface: &mut Surface<'_>,
    x: i32,
    cy: i32,
    w: i32,
    strength: f32,
    ground: Rgb,
) {
    if strength <= 0.0 || w <= 0 {
        return;
    }
    let th = surface.th;
    let h = scaled(&th, 8);
    paint::fill_round_rect(
        surface,
        ShellRect {
            x,
            y: cy - h / 2,
            w,
            h,
        },
        h / 2,
        kit::faded(ground, th.ink_faint, 0.22 * strength.clamp(0.0, 1.0)),
        255,
    );
}

// ---- the sample: the services panel as it is read ------------------------------------

const ROWS: [(&str, &str); 4] = [
    ("Orchestrator", "稼働・たった今"),
    ("ストレージ", "マウント済み"),
    ("ネットワーク", "稼働中"),
    ("診断", "応答 たった今"),
];

/// How wide the shapes of a row are, as parts of the room for names and
/// for values: guesses, since what will come is not known yet.
const SHAPES: [(f32, f32); 4] = [(0.62, 0.52), (0.48, 0.44), (0.56, 0.30), (0.34, 0.50)];

fn card_size(th: &ShellThemeV1) -> (i32, i32) {
    (
        scaled(th, 272),
        scaled(th, 36) + row_h(th) * ROWS.len() as i32 + scaled(th, 8),
    )
}

fn row_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 24)
}

fn size(th: &ShellThemeV1) -> (i32, i32) {
    card_size(th)
}

/// What the card shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Shows {
    /// The shapes: the rows are being read.
    Shapes,
    /// The rows, `since` ago they came (`None`: long ago).
    Rows(Option<u64>),
    /// They could not be read, `since` ago.
    Unread(Option<u64>),
}

fn draw_card(surface: &mut Surface<'_>, card: ShellRect, shows: Shows) {
    let th = surface.th;
    widgets::card(surface, card);
    let ground = th.card;
    let pad = scaled(&th, 14);
    let head_cy = card.y + scaled(&th, 18);
    let _ = kit::text_in(
        surface,
        card,
        card.x + pad,
        th.text_top(head_cy, 12),
        th.text(12, th.ink_soft),
        "サービス",
    );
    let top = card.y + scaled(&th, 36);
    let rh = row_h(&th);
    let names_w = (card.w - pad * 2) / 2;
    let values_w = (card.w - pad * 2) / 2 - scaled(&th, 8);
    let rise = RISE_PX * th.font_scale as f32 / 100.0;
    // The shapes go as their rows come, or all at once when nothing comes.
    for (at, (name, value)) in ROWS.iter().enumerate() {
        let cy = top + at as i32 * rh + rh / 2;
        let (shape, words) = match shows {
            Shows::Shapes => (1.0, 0.0),
            Shows::Rows(None) => (0.0, 1.0),
            Shows::Rows(Some(t)) => {
                let k = ease_out(stagger::stagger(t, at, STAGGER_MS, SHOW_MS));
                (1.0 - k, k)
            }
            Shows::Unread(since) => (1.0 - kit::eased(since, 0, MOVE_MS), 0.0),
        };
        let dot_x = card.x + pad + scaled(&th, 3);
        let name_x = card.x + pad + scaled(&th, 16);
        let (fn_, fv) = SHAPES[at];
        if shape > 0.0 {
            paint::fill_circle(
                surface,
                dot_x as f32,
                cy as f32,
                scaled(&th, 3) as f32,
                kit::faded(ground, th.ink_faint, 0.22),
                (255.0 * shape) as u8,
            );
            draw_shape(
                surface,
                name_x,
                cy,
                libm::roundf(names_w as f32 * fn_) as i32,
                shape,
                ground,
            );
            let vw = libm::roundf(values_w as f32 * fv) as i32;
            draw_shape(surface, card.right() - pad - vw, cy, vw, shape, ground);
        }
        if words > 0.0 {
            let (dy, strength) = stagger::rise(words, rise);
            let cy = cy + libm::roundf(dy) as i32;
            paint::fill_circle(
                surface,
                dot_x as f32,
                cy as f32,
                scaled(&th, 3) as f32,
                th.ok,
                (255.0 * strength) as u8,
            );
            let _ = kit::text_in(
                surface,
                card,
                name_x,
                th.text_top(cy, 12),
                th.text(12, kit::faded(ground, th.ink, strength)),
                name,
            );
            let style = th.text(11, kit::faded(ground, th.ink_soft, strength));
            let vw = paint::measure(value, style);
            let _ = kit::text_in(
                surface,
                card,
                card.right() - pad - vw,
                th.text_top(cy, 11),
                style,
                value,
            );
        }
    }
    if let Shows::Unread(since) = shows {
        let strength = kit::eased(since, MOVE_MS / 2, SHOW_MS);
        let cy = top + rh / 2 + scaled(&th, 4);
        let size = scaled(&th, 12);
        kit::mark(
            surface,
            (card.x + pad) as f32,
            (cy - size / 2) as f32,
            size as f32,
            kit::Mark::Cross,
            kit::landed(since.map(|t| t.saturating_sub(MOVE_MS / 2))),
            th.attention,
        );
        let x = card.x + pad + size + scaled(&th, 8);
        let _ = kit::text_in(
            surface,
            card,
            x,
            th.text_top(cy, 12),
            th.text(12, kit::faded(ground, th.ink, strength)),
            "サービスの状態を読めませんでした",
        );
        let _ = kit::text_in(
            surface,
            card,
            x,
            th.text_top(cy + scaled(&th, 20), 11),
            th.text(11, kit::faded(ground, th.ink_faint, strength)),
            "orchestratoros から 5 秒応答がありません",
        );
    }
}

fn draw_state(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let since = (!look.at_rest_now() && look.clock_ms != 0).then_some(look.since_ms);
    let shows = match look.state {
        ShellPartStateV1::Done => Shows::Rows(since),
        ShellPartStateV1::Failed => Shows::Unread(since),
        _ => Shows::Shapes,
    };
    draw_card(surface, r, shows);
}

/// How long the rows take to come, one after another.
const ARRIVE_MS: u64 = STAGGER_MS * (ROWS.len() as u64 - 1) + SHOW_MS;
/// How long the line of what could not be read takes to come.
const UNREAD_MS: u64 = MOVE_MS / 2 + kit::MARK_MS;

fn moving(look: &PartLook) -> bool {
    match look.state {
        ShellPartStateV1::Done => look.within(ARRIVE_MS),
        ShellPartStateV1::Failed => look.within(UNREAD_MS.max(MOVE_MS / 2 + SHOW_MS)),
        _ => false,
    }
}

// ---- the sample to try: read again ---------------------------------------------------

/// How long the sample takes to read.
const READ_MS: u64 = 1_200;
/// The sample's value: the read that comes to nothing.
const NOTHING: u16 = 1;

fn try_size(th: &ShellThemeV1) -> (i32, i32) {
    let (w, h) = card_size(th);
    (w, h + scaled(th, 8) + scaled(th, 26))
}

fn try_buttons(th: &ShellThemeV1, r: ShellRect) -> [(ShellRect, &'static str); 2] {
    let h = scaled(th, 26);
    let y = r.bottom() - h;
    let first = widgets::button_width(th, "読み直す");
    let second = widgets::button_width(th, "届かない場合");
    [
        (
            ShellRect {
                x: r.x,
                y,
                w: first,
                h,
            },
            "読み直す",
        ),
        (
            ShellRect {
                x: r.x + first + scaled(th, 6),
                y,
                w: second,
                h,
            },
            "届かない場合",
        ),
    ]
}

fn try_look(tried: &ShellPartsTryV1, now_ms: u64) -> PartLook {
    let mut look = super::super::default_try_look(tried, now_ms);
    match tried.state {
        // As it starts, the rows were read long ago.
        ShellPartStateV1::Idle => {
            look.state = ShellPartStateV1::Done;
            look.from = None;
            look.since_ms = super::super::REST;
        }
        ShellPartStateV1::Running if look.at_rest_now() || look.since_ms >= READ_MS => {
            let came = if tried.value == NOTHING {
                ShellPartStateV1::Failed
            } else {
                ShellPartStateV1::Done
            };
            look.state = came;
            look.from = Some(ShellPartStateV1::Running);
            if !look.at_rest_now() {
                look.since_ms -= READ_MS;
            }
        }
        _ => {}
    }
    look
}

fn draw_try(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let (w, h) = card_size(&th);
    let card = ShellRect {
        x: r.x,
        y: r.y,
        w,
        h,
    };
    let since = (!look.at_rest_now() && look.clock_ms != 0).then_some(look.since_ms);
    let shows = match look.state {
        ShellPartStateV1::Done => Shows::Rows(since),
        ShellPartStateV1::Failed => Shows::Unread(since),
        _ => Shows::Shapes,
    };
    draw_card(surface, card, shows);
    let reading = look.state == ShellPartStateV1::Running;
    for (at, (b, words)) in try_buttons(&th, r).iter().enumerate() {
        let touch = look.touch_of(at as u8);
        if reading {
            kit::disabled_button(surface, *b, words);
        } else {
            widgets::button(
                surface,
                *b,
                words,
                ButtonLevel::Normal,
                widgets::touch_amount(touch, None, false),
                touch == Touch::Pressed,
            );
        }
    }
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    kit::inside(surface, r, |surface, r| {
        if look.trying {
            draw_try(surface, r, look);
        } else {
            draw_state(surface, r, look);
        }
    });
}

fn try_moving(look: &PartLook) -> bool {
    if look.trying && look.state == ShellPartStateV1::Running {
        // The shapes stand still while it reads, but the frames go on: the
        // rows come at a time of their own, and a frame must be there then.
        return look.clock_ms != 0;
    }
    moving(look)
}

fn controls(th: &ShellThemeV1, r: ShellRect, look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    if look.trying && look.state != ShellPartStateV1::Running {
        for (b, _) in try_buttons(th, r) {
            out.push(b);
        }
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    if try_look(tried, now_ms).state == ShellPartStateV1::Running || control > 1 {
        return None;
    }
    Some(ShellPartsTryV1 {
        value: u16::from(control == 1),
        ..tried.going(ShellPartStateV1::Running, now_ms)
    })
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "skeleton",
    group: ShellPartGroupV1::Base,
    name: "読み込み中の形",
    role: "中身が来る前の場所を、来るものと同じ形の淡い面で示す。面は動かず、届いた行から順に言葉に替わる",
    status: ShellPartStatusV1::Done,
    states: &[
        ShellPartStateV1::Running,
        ShellPartStateV1::Done,
        ShellPartStateV1::Failed,
    ],
    size,
    draw,
    moving: try_moving,
    play_ms: READ_MS + ARRIVE_MS + MOVE_MS,
    try_size: |th| Some(try_size(th)),
    try_look,
    controls,
    press,
    ..PartV1::BASE
};
