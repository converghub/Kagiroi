//! avatar（名前の印）: whose work something is — the person at the
//! machine, an agent or a service — as its initials on a disc of its color:
//! round for people and agents, square for services. The pointer brings
//! its name. An agent at work is ringed in the light, drawn round once and
//! then still (a turning sign is the spinner's, beside it); when the work
//! ends the ring takes the color of how it went and a small mark lands on
//! its corner. One that cannot act now (not signed in) is faint.

use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, SHOW_MS, SWAP_PX, TOUCH_MS};
use super::super::super::paint::{self, Rgb, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::super::widgets::Touch;
use super::super::{
    Controls, PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};

/// What kind of doer an avatar stands for: its shape.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in super::super) enum Kind {
    Person,
    Agent,
    Service,
}

/// How an avatar shows at one moment.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in super::super) struct Face {
    pub lit: f32,
    /// The ring round it: its color, and how far round it is drawn.
    pub ring: Option<(Rgb, f32)>,
    /// The mark on its corner: which, how far it is drawn, its color.
    pub badge: Option<(kit::Mark, f32, Rgb)>,
    pub dim: bool,
}

impl Face {
    pub(in super::super) const REST: Self = Self {
        lit: 0.0,
        ring: None,
        badge: None,
        dim: false,
    };
}

/// The side of an avatar.
pub(in super::super) fn side(th: &ShellThemeV1) -> i32 {
    scaled(th, 28)
}

/// An avatar `d` across round (`cx`, `cy`) in `hue`, with `initials`.
pub(in super::super) fn draw_avatar(
    surface: &mut Surface<'_>,
    cx: i32,
    cy: i32,
    d: i32,
    initials: &str,
    kind: Kind,
    hue: Rgb,
    face: Face,
    ground: Rgb,
) {
    let th = surface.th;
    let hue = if face.dim { th.ink_dim } else { hue };
    let fill = kit::faded(ground, hue, if face.dim { 0.12 } else { 0.22 });
    let r = ShellRect {
        x: cx - d / 2,
        y: cy - d / 2,
        w: d,
        h: d,
    };
    let radius = match kind {
        Kind::Service => scaled(&th, 7),
        _ => d / 2,
    };
    paint::fill_round_rect(surface, r, radius, fill, 255);
    paint::stroke_round_rect(surface, r, radius, hue, if face.dim { 60 } else { 90 });
    if face.lit > 0.0 && !face.dim {
        paint::stroke_round_rect(
            surface,
            kit::grown(r, 2),
            radius + 2,
            th.ink_faint,
            (170.0 * face.lit) as u8,
        );
    }
    // The initials lean toward the ink, so that they read on the pale
    // disc in every look, the light ones included.
    let ink = if face.dim {
        hue
    } else {
        paint::mix(hue, th.ink, 0.35)
    };
    let style = th.text(11, ink).semibold();
    let w = paint::measure(initials, style);
    let _ = paint::text(
        surface,
        cx - w / 2,
        th.text_top(cy, 11),
        style,
        initials,
        w + 1,
    );
    if let Some((color, drawn)) = face.ring {
        ring(surface, cx, cy, d, kind, color, drawn);
    }
    if let Some((mark, drawn, color)) = face.badge {
        let b = scaled(&th, 12);
        let (bx, by) = (
            r.right() - b + scaled(&th, 3),
            r.bottom() - b + scaled(&th, 3),
        );
        paint::fill_circle(
            surface,
            (bx + b / 2) as f32,
            (by + b / 2) as f32,
            b as f32 / 2.0 + 1.5,
            ground,
            255,
        );
        paint::fill_circle(
            surface,
            (bx + b / 2) as f32,
            (by + b / 2) as f32,
            b as f32 / 2.0,
            color,
            255,
        );
        kit::mark(
            surface, bx as f32, by as f32, b as f32, mark, drawn, th.card,
        );
    }
}

/// The ring round an avatar, drawn from the top clockwise `drawn` (0.0 to
/// 1.0) of the way round.
fn ring(surface: &mut Surface<'_>, cx: i32, cy: i32, d: i32, kind: Kind, color: Rgb, drawn: f32) {
    let th = surface.th;
    let drawn = drawn.clamp(0.0, 1.0);
    if drawn <= 0.0 {
        return;
    }
    let gap = scaled(&th, 3) as f32;
    let thick = (scaled(&th, 2) as f32).max(1.5);
    if kind == Kind::Service {
        // A square ring: its outline, drawn whole once it is drawn.
        let r = kit::grown(
            ShellRect {
                x: cx - d / 2,
                y: cy - d / 2,
                w: d,
                h: d,
            },
            gap as i32,
        );
        paint::stroke_round_rect(surface, r, scaled(&th, 9), color, (255.0 * drawn) as u8);
        return;
    }
    let radius = d as f32 / 2.0 + gap;
    if drawn >= 1.0 {
        paint::ring(surface, cx as f32, cy as f32, radius, thick, color, 255);
        return;
    }
    let steps = libm::ceilf(48.0 * drawn).max(1.0) as usize;
    let end = core::f32::consts::TAU * drawn;
    let at = |a: f32| {
        (
            cx as f32 + libm::sinf(a) * radius,
            cy as f32 - libm::cosf(a) * radius,
        )
    };
    let mut last = at(0.0);
    for k in 1..=steps {
        let p = at(end * k as f32 / steps as f32);
        paint::line(surface, last, p, thick, color, 255);
        last = p;
    }
}

// ---- the sample: who works on Kagiroi --------------------------------------------------

/// The doers of the sample: initials, name, what it is, its kind.
const WHO: [(&str, &str, &str, Kind); 4] = [
    ("本", "本人", "このマシンを使う人", Kind::Person),
    ("Cl", "Claude", "ゲストのエージェント", Kind::Agent),
    ("Cx", "Codex", "ゲストのエージェント", Kind::Agent),
    ("pk", "pkgd", "パッケージのサービス", Kind::Service),
];

/// The color of each doer: plain ink for the person, the warm color and
/// the horizon for the agents, quiet ink for a service (whose shape also
/// differs).
fn hue(th: &ShellThemeV1, at: usize) -> Rgb {
    match at {
        0 => th.ink,
        1 => th.brand,
        2 => th.brand_low,
        _ => th.ink_faint,
    }
}

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 212), scaled(th, 66))
}

/// The middles of the avatars in `r`.
fn places(th: &ShellThemeV1, r: ShellRect) -> [(i32, i32); 4] {
    let d = side(th);
    let gap = scaled(th, 14);
    let x0 = r.x + scaled(th, 8) + d / 2;
    let cy = r.y + scaled(th, 6) + d / 2;
    core::array::from_fn(|at| (x0 + at as i32 * (d + gap), cy))
}

/// The line under the avatars, `strength` of the way in, risen `dy`.
fn caption(
    surface: &mut Surface<'_>,
    r: ShellRect,
    words: &str,
    note: &str,
    strength: f32,
    dy: f32,
    color: Rgb,
    ground: Rgb,
) {
    if strength <= 0.0 {
        return;
    }
    let th = surface.th;
    let y = r.bottom() - scaled(&th, 20) + libm::roundf(dy) as i32;
    let x = r.x + scaled(&th, 8);
    let style = th.text(12, kit::faded(ground, color, strength));
    let w = kit::text_in(surface, r, x, y, style, words);
    let _ = kit::text_in(
        surface,
        r,
        x + w + scaled(&th, 8),
        y + scaled(&th, 1),
        th.text(11, kit::faded(ground, th.ink_faint, strength)),
        note,
    );
}

fn draw_state(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let state = look.state;
    let since = (!look.at_rest_now() && look.clock_ms != 0).then_some(look.since_ms);
    let d = side(&th);
    // The state is Claude Code's; the one that cannot act is Codex.
    let ring_drawn = kit::eased(since, 0, SHOW_MS);
    let turned = kit::eased(since, 0, MOVE_MS);
    for (at, (cx, cy)) in places(&th, r).iter().enumerate() {
        let (initials, _, _, kind) = WHO[at];
        let mut face = Face::REST;
        match (state, at) {
            (ShellPartStateV1::Hover, 1) => face.lit = kit::eased(since, 0, TOUCH_MS),
            (ShellPartStateV1::Running, 1) => face.ring = Some((th.brand, ring_drawn)),
            (ShellPartStateV1::Done, 1) => {
                face.ring = Some((paint::mix(th.brand, th.ok, turned), 1.0));
                face.badge = Some((kit::Mark::Check, kit::landed(since), th.ok));
            }
            (ShellPartStateV1::Failed, 1) => {
                face.ring = Some((paint::mix(th.brand, th.attention, turned), 1.0));
                face.badge = Some((kit::Mark::Cross, kit::landed(since), th.attention));
            }
            (ShellPartStateV1::Disabled, 2) => face.dim = true,
            _ => {}
        }
        draw_avatar(
            surface,
            *cx,
            *cy,
            d,
            initials,
            kind,
            hue(&th, at),
            face,
            look.ground,
        );
    }
    let rise = SWAP_PX * th.font_scale as f32 / 100.0 * 0.5;
    let (words, note, color, strength) = match state {
        ShellPartStateV1::Hover => (
            "Claude",
            "ゲストのエージェント",
            th.ink,
            kit::eased(since, MOVE_MS, SHOW_MS),
        ),
        ShellPartStateV1::Running => ("Claude", "作業中", th.ink, kit::eased(since, 0, SHOW_MS)),
        ShellPartStateV1::Done => ("Claude", "終えた・2 分 14 秒", th.ink, 1.0),
        ShellPartStateV1::Failed => ("Claude", "止まった・許可が無い", th.ink, 1.0),
        ShellPartStateV1::Disabled => ("Codex", "ログインしていない", th.ink_soft, 1.0),
        _ => return,
    };
    caption(
        surface,
        r,
        words,
        note,
        strength,
        rise * (1.0 - strength),
        color,
        look.ground,
    );
}

fn moving(look: &PartLook) -> bool {
    if look.trying {
        return look.value_within(MOVE_MS);
    }
    match look.state {
        ShellPartStateV1::Hover => look.within(MOVE_MS + SHOW_MS),
        ShellPartStateV1::Running => look.within(SHOW_MS),
        ShellPartStateV1::Done | ShellPartStateV1::Failed => look.within(MOVE_MS.max(kit::MARK_MS)),
        _ => false,
    }
}

// ---- the sample to try: who each one is -----------------------------------------------

fn controls(th: &ShellThemeV1, r: ShellRect, look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    if look.trying {
        let d = side(th);
        for (cx, cy) in places(th, r) {
            out.push(ShellRect {
                x: cx - d / 2 - scaled(th, 3),
                y: cy - d / 2 - scaled(th, 3),
                w: d + scaled(th, 6),
                h: d + scaled(th, 6),
            });
        }
    }
    out
}

fn draw_try(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let d = side(&th);
    let shown = usize::from(look.value);
    for (at, (cx, cy)) in places(&th, r).iter().enumerate() {
        let (initials, _, _, kind) = WHO[at];
        let touch = look.touch_of(at as u8);
        let face = Face {
            lit: if touch != Touch::Rest || shown == at + 1 {
                1.0
            } else {
                0.0
            },
            ..Face::REST
        };
        draw_avatar(
            surface,
            *cx,
            *cy,
            d,
            initials,
            kind,
            hue(&th, at),
            face,
            look.ground,
        );
    }
    // Who the one pressed is: the line makes way for the next one's.
    let since = look.value_since();
    let t = kit::eased(since, 0, MOVE_MS);
    let travel = SWAP_PX * th.font_scale as f32 / 100.0 * 0.6;
    let line = |surface: &mut Surface<'_>, which: usize, strength: f32, dy: f32| {
        if which == 0 {
            return;
        }
        let (_, name, what, _) = WHO[which - 1];
        caption(surface, r, name, what, strength, dy, th.ink, look.ground);
    };
    let was = usize::from(look.was);
    if since.is_some() && was != shown {
        let place = super::super::motion::swap::swap(t, travel);
        line(surface, was, place.old_strength, place.old_dy);
        line(surface, shown, place.new_strength, place.new_dy);
    } else {
        line(surface, shown, 1.0, 0.0);
    }
    if shown == 0 {
        caption(
            surface,
            r,
            "押すと名前が出ます",
            "",
            if since.is_some() && was != 0 { t } else { 1.0 },
            0.0,
            th.ink_faint,
            look.ground,
        );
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

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    let at = u16::from(control) + 1;
    (usize::from(control) < WHO.len())
        .then(|| tried.valued(if tried.value == at { 0 } else { at }, now_ms))
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "avatar",
    group: ShellPartGroupV1::Base,
    name: "名前の印",
    role: "誰の作業か（本人・エージェント・サービス）を頭文字と色で示す",
    status: ShellPartStatusV1::Done,
    states: &[
        ShellPartStateV1::Idle,
        ShellPartStateV1::Hover,
        ShellPartStateV1::Running,
        ShellPartStateV1::Done,
        ShellPartStateV1::Failed,
        ShellPartStateV1::Disabled,
    ],
    size,
    draw,
    moving,
    play_ms: MOVE_MS + SHOW_MS + TOUCH_MS,
    try_size: |th| Some(size(th)),
    controls,
    press,
    ..PartV1::BASE
};
