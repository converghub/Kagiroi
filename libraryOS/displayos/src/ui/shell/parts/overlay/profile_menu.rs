//! profile-menu（資格の一覧）: read for Kagiroi, the list behind the mark
//! of who is signed in to the guest — not people's pictures but the
//! credentials the person and the agents hold: who the person is, whether
//! Claude Code and Codex are signed in and until when, and the ways to sign
//! in and out. It opens from the mark at the top right, below it; what can
//! be done is chosen with the keys as in the other menus. Signing out
//! takes effect at once and the line of that agent says so; signing in
//! without the network allowed says why it cannot.

use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, SWAP_PX, TOUCH_MS, ease_out};
use super::super::super::paint::{self, Rgb, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::super::widgets::Touch;
use super::super::motion::progress;
use super::super::{
    Controls, PartLook, PartV1, REST, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::dropdown_menu::{Item, Slide, draw_menu, enabled_rows, menu_size, moved, row_rect};
use super::popover::{
    self, Align, Side, draw_keys, float, key_rects, open_at, outside, place, sent, swing,
    swing_moving, swinging,
};

/// The rows that can be chosen.
fn items(signed_in: bool) -> [Item<'static>; 2] {
    [
        Item::new("Codex にログインする…"),
        Item {
            danger: signed_in,
            enabled: signed_in,
            ..Item::new(if signed_in {
                "Claude Code からログアウト"
            } else {
                "Claude Code はログアウト済み"
            })
        },
    ]
}

/// What a choice comes to: the line's words and whether it went well.
const fn outcome(at: usize) -> (&'static str, bool) {
    match at {
        0 => (
            "ログインできません。auth.openai.com への接続が許されていません",
            false,
        ),
        _ => ("Claude Code からログアウトしました", true),
    }
}

const KEYS: [&str; 4] = ["↑", "↓", "Enter", "Esc"];

/// How large the sample to try is; a state's cell leaves out the keys.
fn size(th: &ShellThemeV1) -> (i32, i32) {
    let (w, h) = full_size(th);
    (w, h - super::popover::keys_room(th))
}

fn full_size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 380), scaled(th, 248))
}

/// The bar at the top, with the mark at its right end.
fn bar(th: &ShellThemeV1, r: ShellRect) -> ShellRect {
    ShellRect {
        h: scaled(th, 34),
        ..r
    }
}

fn mark_rect(th: &ShellThemeV1, r: ShellRect) -> ShellRect {
    let b = bar(th, r);
    let d = scaled(th, 26);
    ShellRect {
        x: b.right() - scaled(th, 6) - d,
        y: b.y + (b.h - d) / 2,
        w: d,
        h: d,
    }
}

/// The credentials at the head of the menu: who, and how each stands.
const HEAD_H: i32 = 104;

fn sheet_rect(th: &ShellThemeV1, r: ShellRect) -> ShellRect {
    let (w, h) = menu_size(th, &items(true));
    place(
        mark_rect(th, r),
        (w.max(scaled(th, 250)), h + scaled(th, HEAD_H)),
        r,
        Side::Below,
        Align::End,
        scaled(th, 6),
    )
    .0
}

/// The part of the sheet that holds the rows.
fn rows_part(th: &ShellThemeV1, s: ShellRect) -> ShellRect {
    ShellRect {
        y: s.y + scaled(th, HEAD_H),
        h: s.h - scaled(th, HEAD_H),
        ..s
    }
}

fn keys_at(th: &ShellThemeV1, r: ShellRect) -> [ShellRect; 4] {
    key_rects(
        th,
        r.x + scaled(th, 2),
        r.bottom() - scaled(th, 11),
        r.right(),
        KEYS,
    )
}

/// The sample's value: the row the keys are on, the one last chosen, and
/// whether Claude Code is still signed in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Value {
    active: Option<usize>,
    chosen: Option<usize>,
    signed_in: bool,
}

impl Value {
    const fn of(v: u16) -> Self {
        if v == 0 {
            return Self {
                active: None,
                chosen: None,
                signed_in: true,
            };
        }
        Self {
            active: if v & 3 == 3 {
                None
            } else {
                Some((v & 3) as usize)
            },
            chosen: if (v >> 2) & 3 == 3 {
                None
            } else {
                Some(((v >> 2) & 3) as usize)
            },
            signed_in: (v >> 4) & 1 == 0,
        }
    }

    const fn packed(self) -> u16 {
        0x8000
            | match self.active {
                Some(a) => a as u16,
                None => 3,
            }
            | (match self.chosen {
                Some(c) => c as u16,
                None => 3,
            } << 2)
            | ((!self.signed_in as u16) << 4)
    }
}

struct Shown {
    value: Value,
    open: f32,
    opened: bool,
    slide: Slide,
    result_since: u64,
    /// When Claude Code's line changed, while it makes way.
    out_since: u64,
    mark: (f32, bool),
}

const CHOICE_MS: u64 = 260;

fn shown(look: &PartLook) -> Shown {
    let clock = look.clock_ms;
    if look.trying {
        let value = Value::of(look.value);
        let chose = matches!(
            look.state,
            ShellPartStateV1::Done | ShellPartStateV1::Failed
        );
        let opened = look.spring.to > 0.0;
        let since = if chose && clock != 0 {
            look.since_ms
        } else {
            REST
        };
        return Shown {
            value,
            open: open_at(look.spring, clock),
            opened,
            slide: Slide {
                from: Slide::unpacked(look.was),
                to: value.active,
                since_ms: if clock == 0 {
                    REST
                } else {
                    look.value_since_ms
                },
            },
            result_since: since,
            out_since: if look.state == ShellPartStateV1::Done {
                since
            } else {
                REST
            },
            mark: if opened {
                (0.0, false)
            } else {
                popover::touched(look, 0)
            },
        };
    }
    let since = if clock == 0 { REST } else { look.since_ms };
    let base = Shown {
        value: Value::of(0),
        open: 0.0,
        opened: false,
        slide: Slide {
            from: None,
            to: None,
            since_ms: REST,
        },
        result_since: REST,
        out_since: REST,
        mark: (0.0, false),
    };
    let chose = |row: usize| {
        let landed = since == REST || since >= CHOICE_MS + TOUCH_MS;
        let ok = outcome(row).1;
        Shown {
            value: Value {
                active: Some(row),
                chosen: landed.then_some(row),
                signed_in: !(ok && landed),
            },
            open: swing(look, false, CHOICE_MS + TOUCH_MS),
            slide: Slide {
                from: Some(0.0),
                to: Some(row),
                since_ms: if since == REST {
                    REST
                } else {
                    since.saturating_sub(CHOICE_MS)
                },
            },
            result_since: if since == REST {
                REST
            } else {
                since.saturating_sub(CHOICE_MS + TOUCH_MS)
            },
            out_since: if ok && since != REST {
                since.saturating_sub(CHOICE_MS + TOUCH_MS)
            } else {
                REST
            },
            ..base
        }
    };
    match look.state {
        ShellPartStateV1::Hover => Shown {
            mark: (look.out(0, TOUCH_MS), false),
            ..base
        },
        ShellPartStateV1::Pressed => Shown {
            mark: (1.0, true),
            ..base
        },
        ShellPartStateV1::Running => Shown {
            open: swing(look, true, 0),
            opened: true,
            slide: Slide {
                from: None,
                to: Some(0),
                since_ms: REST,
            },
            value: Value {
                active: Some(0),
                ..Value::of(0)
            },
            ..base
        },
        ShellPartStateV1::Done => chose(1),
        ShellPartStateV1::Failed => chose(0),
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
    let b = bar(&th, r);
    paint::fill_round_rect(surface, b, th.radius(), th.card, th.card_alpha);
    paint::blend_rect(
        surface,
        ShellRect {
            y: b.bottom() - 1,
            h: 1,
            ..b
        },
        th.line,
        th.line_alpha.max(30),
    );
    let _ = paint::text(
        surface,
        b.x + scaled(&th, 12),
        th.text_top(b.y + b.h / 2, 12),
        th.text(12, th.ink_soft),
        "端末",
        scaled(&th, 60),
    );
    // The mark: the person's first letter, a ring of the state of what
    // they hold.
    let m = mark_rect(&th, r);
    let (cx, cy) = ((m.x + m.w / 2) as f32, (m.y + m.h / 2) as f32);
    if s.mark.0 > 0.0 || s.opened {
        paint::fill_circle(
            surface,
            cx,
            cy,
            m.w as f32 / 2.0 + 3.0,
            th.line,
            if s.mark.1 {
                40
            } else {
                (24.0 * s.mark.0.max(f32::from(u8::from(s.opened)))) as u8
            },
        );
    }
    paint::fill_circle(surface, cx, cy, m.w as f32 / 2.0, th.brand_low, 255);
    let letter = th.text(12, th.card).semibold();
    let lw = paint::measure("K", letter);
    let _ = paint::text(
        surface,
        m.x + (m.w - lw) / 2,
        th.text_top(m.y + m.h / 2 + i32::from(s.mark.1), 12),
        letter,
        "K",
        lw + 1,
    );
    // What came of the last choice, under the bar.
    if let Some(row) = s.value.chosen {
        let (words, ok) = outcome(row);
        let line_cy = b.bottom() + scaled(&th, 20);
        let mut moment = *look;
        moment.since_ms = s.result_since;
        let drawn = if s.result_since == REST {
            1.0
        } else {
            kit::mark_drawn(&moment)
        };
        popover::result_line(
            surface,
            ShellRect {
                x: r.x,
                y: line_cy - scaled(&th, 10),
                w: r.w,
                h: scaled(&th, 20),
            },
            r.x + scaled(&th, 4),
            line_cy,
            (words, if ok { th.ink_soft } else { th.attention }),
            None,
            Some((
                if ok {
                    kit::Mark::Check
                } else {
                    kit::Mark::Cross
                },
                drawn,
            )),
            s.result_since,
            look.ground,
        );
    }
    let live = look.trying && s.opened;
    let n = enabled_rows(&items(s.value.signed_in)).count() as u8;
    let k = |i: u8| live.then_some(n + i);
    draw_keys(
        surface,
        look,
        r.x + scaled(&th, 2),
        r.bottom() - scaled(&th, 11),
        &KEYS,
        &keys_at(&th, r),
        &[k(0), k(1), k(2), k(3)],
    );
    if s.open <= 0.0 {
        return;
    }
    let rect = sheet_rect(&th, r);
    let accent = look.live;
    float(surface, rect, Side::Below, s.open, None, |surface, at| {
        draw_head(surface, at, &s, look.ground);
        // The rows say what they said when the menu was opened.
        let shown_in = s.value.signed_in || s.out_since != REST;
        let rows = items(shown_in);
        let part = rows_part(&th, at);
        paint::blend_rect(
            surface,
            ShellRect {
                x: part.x + scaled(&th, 8),
                y: part.y,
                w: part.w - scaled(&th, 16),
                h: 1,
            },
            th.line,
            th.line_alpha.max(28),
        );
        let enabled: [Option<usize>; 2] = {
            let mut out = [None; 2];
            for (k, at) in enabled_rows(&rows).enumerate() {
                out[k] = Some(at);
            }
            out
        };
        draw_menu(surface, part, &rows, s.slide.at(), accent, |row| {
            if !live {
                return Touch::Rest;
            }
            enabled
                .iter()
                .position(|e| *e == Some(row))
                .map_or(Touch::Rest, |k| look.touch_of(k as u8))
        });
    });
}

/// The credentials: the person, then each agent with how it stands.
fn draw_head(surface: &mut Surface<'_>, at: ShellRect, s: &Shown, _ground: Rgb) {
    let th = surface.th;
    let pad = scaled(&th, 14);
    let _ = paint::text(
        surface,
        at.x + pad,
        th.text_top(at.y + scaled(&th, 20), 13),
        th.text(13, th.ink).semibold(),
        "kagi",
        at.w / 2,
    );
    let _ = paint::text(
        surface,
        at.x + pad,
        th.text_top(at.y + scaled(&th, 38), 11),
        th.text(11, th.ink_faint),
        "このゲストの本人・uid 1000",
        at.w - pad * 2,
    );
    let travel = SWAP_PX * th.font_scale as f32 / 100.0 * 0.7;
    let lines: [(&str, &str, Rgb, Option<&str>); 2] = [
        (
            "Claude Code",
            if s.value.signed_in {
                "ログイン済み・あと 6 日"
            } else {
                "ログアウトしました"
            },
            if s.value.signed_in {
                th.ok
            } else {
                th.ink_faint
            },
            (s.out_since != REST).then_some("ログイン済み・あと 6 日"),
        ),
        ("Codex", "ログインしていません", th.ink_faint, None),
    ];
    for (k, (who, how, dot, before)) in lines.iter().enumerate() {
        let cy = at.y + scaled(&th, 62) + k as i32 * scaled(&th, 20);
        paint::fill_circle(surface, (at.x + pad + 3) as f32, cy as f32, 3.0, *dot, 255);
        let _ = paint::text(
            surface,
            at.x + pad + scaled(&th, 12),
            th.text_top(cy, 12),
            th.text(12, th.ink),
            who,
            scaled(&th, 100),
        );
        let x = at.x + pad + scaled(&th, 100);
        let style = th.text(11, th.ink_soft);
        let t = if s.out_since == REST {
            1.0
        } else {
            ease_out(progress(s.out_since, MOVE_MS))
        };
        kit::text_swap(
            surface,
            ShellRect {
                x,
                y: cy - scaled(&th, 9),
                w: at.right() - pad - x,
                h: scaled(&th, 18),
            },
            x,
            th.text_top(cy, 11),
            before.map(|b| (b, style)),
            (how, style),
            t,
            travel,
            th.card,
        );
    }
}

fn moving(look: &PartLook) -> bool {
    let s = shown(look);
    let done_ms = kit::MARK_MS.max(MOVE_MS);
    if look.trying {
        return swinging(look.spring, look.clock_ms)
            || s.slide.moving()
            || (s.result_since != REST && s.result_since < done_ms);
    }
    match look.state {
        ShellPartStateV1::Hover => look.within(TOUCH_MS),
        ShellPartStateV1::Running => swing_moving(look, true, 0),
        ShellPartStateV1::Done | ShellPartStateV1::Failed => {
            swing_moving(look, false, CHOICE_MS + TOUCH_MS)
                || look.within(CHOICE_MS + TOUCH_MS + done_ms)
        }
        _ => false,
    }
}

fn try_look(tried: &ShellPartsTryV1, now_ms: u64) -> PartLook {
    let mut look = super::super::default_try_look(tried, now_ms);
    look.state = tried.state;
    look
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Open {
    Row(usize),
    Up,
    Down,
    Enter,
    Esc,
    Outside,
}

fn open_list(value: Value) -> ([Open; 8], usize) {
    let rows = items(value.signed_in);
    let mut out = [Open::Outside; 8];
    let mut n = 0;
    for at in enabled_rows(&rows) {
        out[n] = Open::Row(at);
        n += 1;
    }
    for key in [Open::Up, Open::Down, Open::Enter, Open::Esc, Open::Outside] {
        out[n] = key;
        n += 1;
    }
    (out, n)
}

fn controls(th: &ShellThemeV1, r: ShellRect, look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    if !look.trying {
        return out;
    }
    let s = shown(look);
    if !s.opened {
        out.push(mark_rect(th, r));
        return out;
    }
    let rows = items(s.value.signed_in);
    let part = rows_part(th, sheet_rect(th, r));
    let keys = keys_at(th, r);
    let (list, n) = open_list(s.value);
    for c in &list[..n] {
        out.push(match c {
            Open::Row(at) => row_rect(th, part, &rows, *at),
            Open::Up => keys[0],
            Open::Down => keys[1],
            Open::Enter => keys[2],
            Open::Esc => keys[3],
            Open::Outside => outside(r),
        });
    }
    out
}

fn wash_now(tried: &ShellPartsTryV1, now_ms: u64) -> Option<f32> {
    Slide {
        from: Slide::unpacked(tried.was),
        to: Value::of(tried.value).active,
        since_ms: if tried.changed_ms == 0 {
            REST
        } else {
            now_ms.saturating_sub(tried.changed_ms)
        },
    }
    .at()
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    let value = Value::of(tried.value);
    let spring = tried.spring();
    let rows = items(value.signed_in);
    if tried.spring_to <= 0 {
        let next = Value {
            active: moved(&rows, None, 1),
            ..value
        };
        return Some(
            ShellPartsTryV1 {
                value: next.packed(),
                was: 0,
                changed_ms: now_ms,
                ..tried.going(ShellPartStateV1::Running, now_ms)
            }
            .with_spring(sent(spring, true, now_ms)),
        );
    }
    let (list, n) = open_list(value);
    let did = *list[..n].get(usize::from(control))?;
    let slide_to = |active: Option<usize>| ShellPartsTryV1 {
        value: Value { active, ..value }.packed(),
        was: Slide::packed(wash_now(tried, now_ms)),
        changed_ms: now_ms,
        ..*tried
    };
    let choose = |at: usize| {
        let next = slide_to(Some(at));
        let (_, ok) = outcome(at);
        let v = Value {
            chosen: Some(at),
            signed_in: value.signed_in && !(ok && at == 1),
            ..Value::of(next.value)
        };
        ShellPartsTryV1 {
            value: v.packed(),
            state: if ok {
                ShellPartStateV1::Done
            } else {
                ShellPartStateV1::Failed
            },
            from: Some(ShellPartStateV1::Running),
            at_ms: now_ms + TOUCH_MS,
            ..next
        }
        .with_spring(sent(spring, false, now_ms + TOUCH_MS))
    };
    Some(match did {
        Open::Row(at) => choose(at),
        Open::Up | Open::Down => slide_to(moved(
            &rows,
            value.active,
            if did == Open::Up { -1 } else { 1 },
        )),
        Open::Enter => choose(value.active?),
        Open::Esc | Open::Outside => ShellPartsTryV1 {
            state: ShellPartStateV1::Idle,
            from: Some(ShellPartStateV1::Running),
            at_ms: now_ms,
            ..*tried
        }
        .with_spring(sent(spring, false, now_ms)),
    })
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "profile-menu",
    group: ShellPartGroupV1::Overlay,
    name: "資格の一覧",
    role: "右上の印から、ゲストの本人と、エージェント（Claude Code、Codex）のログインの状態と期限を開く。ログアウトはすぐ効いてその行が入れ替わり、接続が許されていないログインは理由を示す",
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
    play_ms: 1_400,
    try_size: |th| Some(full_size(th)),
    try_look,
    controls,
    press,
};
