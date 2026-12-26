//! filter-menu（絞り込み）: the conditions a list of processes is narrowed
//! by — what state they are in, what kind they are — in a menu that stays
//! open while they are chosen. A condition's mark is drawn stroke by
//! stroke as it is chosen, and the list behind answers at once: the rows
//! that no longer answer fade where they stood, the others move into
//! their new places, and the count rolls. Shut, the button says how many
//! conditions hold, and they stand beside it as tags.

use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, TICKER_MS, TOUCH_MS, ease_out};
use super::super::super::paint::{self, Rgb, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::super::widgets::{self, ButtonLevel, Touch};
use super::super::motion::progress;
use super::super::{
    Controls, PartLook, PartV1, REST, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::dropdown_menu::{opener, opener_width};
use super::popover::{
    self, Align, Side, draw_keys, float, key_rects, open_at, outside, place, sent, swing,
    swing_moving, swinging, ticker_ms,
};

/// A box that is ticked or not, in `r`: its mark drawn `drawn` of the way.
pub(in super::super) fn tick_box(
    surface: &mut Surface<'_>,
    r: ShellRect,
    drawn: f32,
    accent: Rgb,
    touch: Touch,
) {
    let th = surface.th;
    let radius = scaled(&th, 3);
    let filled = drawn > 0.0;
    if filled {
        paint::fill_round_rect(surface, r, radius, accent, (60.0 * drawn.min(1.0)) as u8);
    }
    paint::stroke_round_rect(
        surface,
        r,
        radius,
        if filled { accent } else { th.ink_faint },
        if filled || touch != Touch::Rest {
            220
        } else {
            150
        },
    );
    if filled {
        kit::mark(
            surface,
            r.x as f32,
            r.y as f32,
            r.w as f32,
            kit::Mark::Check,
            drawn,
            th.ink,
        );
    }
}

/// A minimal field of one line: a box with its words or, empty, what it is
/// for. The base group's text-field takes its place once it is there.
pub(in super::super) fn field(
    surface: &mut Surface<'_>,
    r: ShellRect,
    words: &str,
    placeholder: &str,
) {
    let th = surface.th;
    paint::fill_round_rect(surface, r, scaled(&th, 6), th.line, 10);
    paint::stroke_round_rect(surface, r, scaled(&th, 6), th.line, th.line_alpha.max(40));
    let cy = r.y + r.h / 2;
    let (shown, ink) = if words.is_empty() {
        (placeholder, th.ink_faint)
    } else {
        (words, th.ink)
    };
    let _ = paint::text(
        surface,
        r.x + scaled(&th, 10),
        th.text_top(cy, 12),
        th.text(12, ink),
        shown,
        r.w - scaled(&th, 20),
    );
}

// ---- the sample: the processes and what they are narrowed by ----------------------

/// A process: its name, kind (2 サービス, 3 アプリ, 4 エージェント) and
/// whether it runs.
const PROCESSES: [(&str, usize, bool); 6] = [
    ("displayos", 2, true),
    ("orchestratoros", 2, true),
    ("chromium", 3, false),
    ("claude-code", 4, true),
    ("codex", 4, false),
    ("memo", 3, true),
];

const KIND_NAMES: [&str; 5] = ["", "", "サービス", "アプリ", "エージェント"];

/// The conditions: two of the state, three of the kind.
const CONDITIONS: [&str; 5] = [
    "動作中",
    "止まっている",
    "サービス",
    "アプリ",
    "エージェント",
];

/// Does process `p` answer the conditions `mask`? Within the state and
/// within the kind, any chosen one; none chosen there, all.
fn answers(mask: u8, p: usize) -> bool {
    let (_, kind, runs) = PROCESSES[p];
    let state = mask & 0b11;
    let kinds = (mask >> 2) & 0b111;
    let state_ok = state == 0 || (runs && state & 1 != 0) || (!runs && state & 2 != 0);
    let kind_ok = kinds == 0 || kinds & (1 << (kind - 2)) != 0;
    state_ok && kind_ok
}

fn listed(mask: u8) -> ([usize; 6], usize) {
    let mut out = [0; 6];
    let mut n = 0;
    for p in 0..PROCESSES.len() {
        if answers(mask, p) {
            out[n] = p;
            n += 1;
        }
    }
    (out, n)
}

/// How large the sample to try is; a state's cell leaves out the keys.
fn size(th: &ShellThemeV1) -> (i32, i32) {
    let (w, h) = full_size(th);
    (w, h - super::popover::keys_room(th))
}

fn full_size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 380), scaled(th, 272))
}

/// The button, at the right end: the menu opens over the right of the
/// list and leaves the names in view.
fn button(th: &ShellThemeV1, r: ShellRect) -> ShellRect {
    let w = opener_width(th, "絞り込み 0");
    ShellRect {
        x: r.right() - w,
        y: r.y,
        w,
        h: scaled(th, 26),
    }
}

fn row_y(th: &ShellThemeV1, r: ShellRect, at: f32) -> i32 {
    r.y + scaled(th, 40) + libm::roundf(scaled(th, 26) as f32 * at) as i32
}

const ROW_PAD: i32 = 6;
const MENU_ROW: i32 = 26;

fn menu_size(th: &ShellThemeV1) -> (i32, i32) {
    (
        scaled(th, 200),
        scaled(th, 6 + 30 + 18 + MENU_ROW * 2 + 18 + MENU_ROW * 3 + 34),
    )
}

fn menu_rect(th: &ShellThemeV1, r: ShellRect) -> ShellRect {
    place(
        button(th, r),
        menu_size(th),
        r,
        Side::Below,
        Align::End,
        scaled(th, 6),
    )
    .0
}

/// The row of condition `c` in the menu.
fn cond_rect(th: &ShellThemeV1, m: ShellRect, c: usize) -> ShellRect {
    let pad = scaled(th, ROW_PAD);
    let top = m.y + pad + scaled(th, 30);
    let y = if c < 2 {
        top + scaled(th, 18) + c as i32 * scaled(th, MENU_ROW)
    } else {
        top + scaled(th, 18 + MENU_ROW * 2 + 18) + (c as i32 - 2) * scaled(th, MENU_ROW)
    };
    ShellRect {
        x: m.x + pad,
        y,
        w: m.w - pad * 2,
        h: scaled(th, MENU_ROW),
    }
}

fn clear_rect(th: &ShellThemeV1, m: ShellRect) -> ShellRect {
    let w = widgets::button_width(th, "条件を消す");
    let h = scaled(th, 24);
    ShellRect {
        x: m.right() - scaled(th, ROW_PAD) - w,
        y: m.bottom() - scaled(th, 5) - h,
        w,
        h,
    }
}

const KEYS: [&str; 1] = ["Esc"];

fn keys_at(th: &ShellThemeV1, r: ShellRect) -> [ShellRect; 1] {
    key_rects(
        th,
        r.x + scaled(th, 2),
        r.bottom() - scaled(th, 11),
        r.right(),
        KEYS,
    )
}

/// What the sample shows in `look`.
struct Shown {
    mask: u8,
    was: u8,
    /// How long ago the conditions changed, and which was touched last.
    changed_ms: u64,
    touched: Option<usize>,
    open: f32,
    opened: bool,
    button: (f32, bool),
}

/// In a state's cell: when the first condition is chosen in the open menu.
const CHOOSE_MS: u64 = 520;

fn shown(look: &PartLook) -> Shown {
    let clock = look.clock_ms;
    if look.trying {
        let opened = look.spring.to > 0.0;
        return Shown {
            mask: (look.value & 0x1F) as u8,
            was: (look.was & 0x1F) as u8,
            changed_ms: if clock == 0 {
                REST
            } else {
                look.value_since_ms
            },
            touched: ((look.value >> 5) & 7 < 5).then_some(usize::from((look.value >> 5) & 7)),
            open: open_at(look.spring, clock),
            opened,
            button: if opened {
                (0.0, false)
            } else {
                popover::touched(look, 0)
            },
        };
    }
    let since = if clock == 0 { REST } else { look.since_ms };
    let base = Shown {
        mask: 0,
        was: 0,
        changed_ms: REST,
        touched: None,
        open: 0.0,
        opened: false,
        button: (0.0, false),
    };
    match look.state {
        ShellPartStateV1::Hover => Shown {
            button: (look.out(0, TOUCH_MS), false),
            ..base
        },
        ShellPartStateV1::Pressed => Shown {
            button: (1.0, true),
            ..base
        },
        // It opens, then "動作中" is chosen and the list narrows.
        ShellPartStateV1::Running => {
            let chose = since == REST || since >= CHOOSE_MS;
            Shown {
                mask: u8::from(chose),
                was: 0,
                changed_ms: if since == REST || !chose {
                    REST
                } else {
                    since - CHOOSE_MS
                },
                touched: Some(0),
                open: swing(look, true, 0),
                opened: true,
                ..base
            }
        }
        // Shut with two conditions: the tags stand beside the button.
        ShellPartStateV1::Done => Shown {
            mask: 0b10001,
            was: 0b10001,
            open: swing(look, false, 0),
            ..base
        },
        // Nothing answers both: the list says so.
        ShellPartStateV1::Failed => Shown {
            mask: 0b00110,
            was: 0b00110,
            open: 1.0,
            opened: true,
            ..base
        },
        _ => base,
    }
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    kit::inside(surface, r, |surface, r| {
        draw_inside(surface, super::popover::with_keys(&th, r, look), look)
    });
}

fn draw_inside(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let s = shown(look);
    let held = s.mask.count_ones();
    let label = super::super::super::format::text(format_args!(
        "絞り込み{}",
        if held > 0 {
            super::super::super::format::text(format_args!(" {held}"))
        } else {
            super::super::super::format::ShellText::EMPTY
        }
        .as_str()
    ));
    let b = button(&th, r);
    opener(
        surface,
        b,
        label.as_str(),
        s.button.0,
        s.button.1,
        true,
        s.open,
    );
    // How many answer, rolling, and the tags of what holds after it.
    let (now, n) = listed(s.mask);
    let (before, n_before) = listed(s.was);
    let changing = s.changed_ms != REST && s.changed_ms < MOVE_MS.max(ticker_ms(1));
    let count = kit::digits(th.text(12, th.ink_soft));
    let cy = b.y + b.h / 2;
    let digits_right = r.x + scaled(&th, 4) + kit::ticker_width(count, 1);
    kit::ticker(
        surface,
        digits_right,
        th.text_top(cy, 12),
        count,
        super::super::super::format::text(format_args!("{n_before}")).as_str(),
        super::super::super::format::text(format_args!("{n}")).as_str(),
        1,
        changing.then_some(s.changed_ms),
        TICKER_MS,
    );
    let tail_w = paint::text(
        surface,
        digits_right + scaled(&th, 3),
        th.text_top(cy, 12),
        th.text(12, th.ink_soft),
        "件 / 6 件",
        scaled(&th, 80),
    );
    let mut x = digits_right + tail_w + scaled(&th, 12);
    for (c, name) in CONDITIONS.iter().enumerate() {
        if s.mask & (1 << c) == 0 {
            continue;
        }
        let style = th.text(11, th.ink_soft);
        let w = paint::measure(name, style) + scaled(&th, 16);
        let tag = ShellRect {
            x,
            y: b.y + (b.h - scaled(&th, 20)) / 2,
            w,
            h: scaled(&th, 20),
        };
        if tag.right() > b.x - scaled(&th, 8) {
            break;
        }
        paint::fill_round_rect(surface, tag, tag.h / 2, th.line, 14);
        let _ = paint::text(
            surface,
            tag.x + scaled(&th, 8),
            th.text_top(tag.y + tag.h / 2, 11),
            style,
            name,
            w,
        );
        x = tag.right() + scaled(&th, 5);
    }
    let t = if s.changed_ms == REST {
        1.0
    } else {
        ease_out(progress(s.changed_ms, MOVE_MS))
    };
    let draw_process = |surface: &mut Surface<'_>, p: usize, at: f32, strength: f32| {
        let (name, kind, runs) = PROCESSES[p];
        let y = row_y(&th, r, at);
        let rcy = y + scaled(&th, 11);
        let ground = look.ground;
        let _ = paint::text(
            surface,
            r.x + scaled(&th, 4),
            th.text_top(rcy, 12),
            kit::digits(th.text(12, kit::faded(ground, th.ink, strength))),
            name,
            scaled(&th, 150),
        );
        let _ = paint::text(
            surface,
            r.x + scaled(&th, 160),
            th.text_top(rcy, 11),
            th.text(11, kit::faded(ground, th.ink_faint, strength)),
            KIND_NAMES[kind],
            scaled(&th, 90),
        );
        let (dot, words) = if runs {
            (th.ok, "動作中")
        } else {
            (th.ink_faint, "止まっている")
        };
        paint::fill_circle(
            surface,
            (r.x + scaled(&th, 262)) as f32,
            rcy as f32,
            3.0,
            kit::faded(ground, dot, strength),
            255,
        );
        let _ = paint::text(
            surface,
            r.x + scaled(&th, 272),
            th.text_top(rcy, 11),
            th.text(11, kit::faded(ground, th.ink_soft, strength)),
            words,
            scaled(&th, 100),
        );
    };
    for (place, p) in now[..n].iter().enumerate() {
        let at = match before[..n_before].iter().position(|q| q == p) {
            Some(w) => w as f32 + (place as f32 - w as f32) * t,
            None => place as f32,
        };
        let strength = if before[..n_before].contains(p) {
            1.0
        } else {
            t
        };
        draw_process(surface, *p, at, strength);
    }
    if t < 1.0 {
        for (place, p) in before[..n_before].iter().enumerate() {
            if !now[..n].contains(p) {
                draw_process(surface, *p, place as f32, 1.0 - t);
            }
        }
    }
    if n == 0 {
        let _ = paint::text(
            surface,
            r.x + scaled(&th, 4),
            th.text_top(row_y(&th, r, 0.0) + scaled(&th, 11), 12),
            th.text(12, kit::faded(look.ground, th.attention, t)),
            "合うプロセスがありません。条件を減らしてください",
            r.w,
        );
    }
    let esc = (look.trying && s.opened).then_some(6u8);
    draw_keys(
        surface,
        look,
        r.x + scaled(&th, 2),
        r.bottom() - scaled(&th, 11),
        &KEYS,
        &keys_at(&th, r),
        &[esc],
    );
    if s.open <= 0.0 {
        return;
    }
    let m = menu_rect(&th, r);
    let accent = look.live;
    float(surface, m, Side::Below, s.open, None, |surface, at| {
        draw_menu(surface, at, look, &s, accent);
    });
}

fn draw_menu(surface: &mut Surface<'_>, m: ShellRect, look: &PartLook, s: &Shown, accent: Rgb) {
    let th = surface.th;
    let pad = scaled(&th, ROW_PAD);
    field(
        surface,
        ShellRect {
            x: m.x + pad,
            y: m.y + pad,
            w: m.w - pad * 2,
            h: scaled(&th, 26),
        },
        "",
        "名前で絞る",
    );
    for (title, first) in [("状態", 0usize), ("種類", 2)] {
        let row = cond_rect(&th, m, first);
        let _ = paint::text(
            surface,
            row.x + scaled(&th, 6),
            th.text_top(row.y - scaled(&th, 9), 11),
            th.text(11, th.ink_faint),
            title,
            row.w,
        );
    }
    let live = look.trying && s.opened;
    for (c, name) in CONDITIONS.iter().enumerate() {
        let row = cond_rect(&th, m, c);
        let touch = if live {
            look.touch_of(c as u8)
        } else {
            Touch::Rest
        };
        if touch != Touch::Rest {
            paint::fill_round_rect(surface, row, 7, th.line, touch.wash());
        }
        let on = s.mask & (1 << c) != 0;
        let was_on = s.was & (1 << c) != 0;
        // The mark is drawn as it is chosen, and goes at once as it is not.
        let drawn = if !on {
            0.0
        } else if s.touched == Some(c) && !was_on && s.changed_ms != REST {
            let mut moment = *look;
            moment.since_ms = s.changed_ms;
            kit::mark_drawn(&moment)
        } else {
            1.0
        };
        let d = scaled(&th, 14);
        let cy = row.y + row.h / 2;
        tick_box(
            surface,
            ShellRect {
                x: row.x + scaled(&th, 6),
                y: cy - d / 2,
                w: d,
                h: d,
            },
            drawn,
            accent,
            touch,
        );
        let _ = paint::text(
            surface,
            row.x + scaled(&th, 28),
            th.text_top(cy, 12),
            th.text(12, if on { th.ink } else { th.ink_soft }),
            name,
            row.w - scaled(&th, 34),
        );
    }
    let clear = clear_rect(&th, m);
    let (lit, pressed) = if live {
        popover::touched(look, 5)
    } else {
        (0.0, false)
    };
    popover::small_button(
        surface,
        clear,
        "条件を消す",
        ButtonLevel::Quiet,
        lit,
        pressed,
        s.mask != 0,
    );
}

fn moving(look: &PartLook) -> bool {
    let s = shown(look);
    let changing =
        s.changed_ms != REST && s.changed_ms < MOVE_MS.max(ticker_ms(1)).max(kit::MARK_MS);
    if look.trying {
        return swinging(look.spring, look.clock_ms) || changing;
    }
    match look.state {
        ShellPartStateV1::Hover => look.within(TOUCH_MS),
        ShellPartStateV1::Running => {
            swing_moving(look, true, 0)
                || look.within(CHOOSE_MS + MOVE_MS.max(ticker_ms(1)).max(kit::MARK_MS))
        }
        ShellPartStateV1::Done => swing_moving(look, false, 0),
        _ => false,
    }
}

fn try_look(tried: &ShellPartsTryV1, now_ms: u64) -> PartLook {
    let mut look = super::super::default_try_look(tried, now_ms);
    if tried.value == 0 {
        look.value = 0x7 << 5;
    }
    look.state = if tried.spring_to > 0 {
        ShellPartStateV1::Running
    } else {
        ShellPartStateV1::Idle
    };
    look
}

fn controls(th: &ShellThemeV1, r: ShellRect, look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    if !look.trying {
        return out;
    }
    if look.spring.to <= 0.0 {
        out.push(button(th, r));
        return out;
    }
    let m = menu_rect(th, r);
    for c in 0..CONDITIONS.len() {
        out.push(cond_rect(th, m, c));
    }
    out.push(clear_rect(th, m));
    out.push(keys_at(th, r)[0]);
    out.push(outside(r));
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    let spring = tried.spring();
    let mask = (tried.value & 0x1F) as u8;
    if tried.spring_to <= 0 {
        return Some(
            ShellPartsTryV1 {
                value: 0x8000 | u16::from(mask) | (0x7 << 5),
                was: u16::from(mask),
                changed_ms: 0,
                ..tried.going(ShellPartStateV1::Running, now_ms)
            }
            .with_spring(sent(spring, true, now_ms)),
        );
    }
    let changed = |next: u8, touched: u16| ShellPartsTryV1 {
        value: 0x8000 | u16::from(next) | (touched << 5),
        was: u16::from(mask),
        changed_ms: now_ms,
        ..*tried
    };
    match control {
        0..=4 => Some(changed(mask ^ (1 << control), u16::from(control))),
        5 if mask != 0 => Some(changed(0, 7)),
        6 | 7 => Some(
            tried
                .going(ShellPartStateV1::Idle, now_ms)
                .with_spring(sent(spring, false, now_ms)),
        ),
        _ => None,
    }
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "filter-menu",
    group: ShellPartGroupV1::Overlay,
    name: "絞り込み",
    role: "プロセスや記録を、状態と種類の条件で絞る。選ぶ間は開いたままで、印が線で描かれ、後ろの一覧がすぐ答える（合わない行はその場で薄れ、残る行が詰める）。閉じると条件の数と札が残る",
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
    play_ms: 1_600,
    try_size: |th| Some(full_size(th)),
    try_look,
    controls,
    press,
};
