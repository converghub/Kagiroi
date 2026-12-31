//! tooltip（一言の説明）: the name and the key of a button that shows only
//! its sign — the top bar's. It comes when the pointer has rested on the
//! button a moment, and goes the moment the button is pressed. It prefers
//! to stand above the button; at the top of the screen there is no room,
//! so it stands below, and at the left end it moves in while its arrow
//! keeps pointing at the button. Moving to the next button while one shows,
//! it goes there at once and its words make way.

use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, SWAP_PX, TOUCH_MS};
use super::super::super::paint::{self, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::super::widgets::{self, Icon, Touch};
use super::super::{
    Controls, PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::hover_card::between;
use super::popover::{
    Align, Side, draw_keys, float, key_rects, open_at, outside, place, sent, swing, swing_moving,
    swinging,
};

/// How long the pointer rests on a button before its tooltip comes.
const REST_MS: u64 = super::super::super::motion::NAME_DELAY_MS;

/// A button of the bar: its sign, its name, its key, and why it cannot be
/// pressed now when it cannot.
struct Tool {
    icon: Icon,
    name: &'static str,
    key: Option<&'static str>,
    off: Option<&'static str>,
}

const TOOLS: [Tool; 5] = [
    Tool {
        icon: Icon::Search,
        name: "探して実行",
        key: Some("Ctrl+P"),
        off: None,
    },
    Tool {
        icon: Icon::Windows,
        name: "窓を切り替える",
        key: Some("Alt+Tab"),
        off: Some("ほかの窓がありません"),
    },
    Tool {
        icon: Icon::Pulse,
        name: "計器を重ねる",
        key: Some("F2"),
        off: None,
    },
    Tool {
        icon: Icon::Look,
        name: "見た目を変える",
        key: Some("Ctrl+F5"),
        off: None,
    },
    Tool {
        icon: Icon::Gear,
        name: "設定",
        key: None,
        off: None,
    },
];

const KEYS: [&str; 1] = ["Esc"];

/// How large the sample to try is; a state's cell leaves out the keys.
fn size(th: &ShellThemeV1) -> (i32, i32) {
    let (w, h) = full_size(th);
    (w, h - super::popover::keys_room(th))
}

fn full_size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 340), scaled(th, 132))
}

/// The bar, at the top of the sample: like the top of the screen, it has
/// no room above.
fn bar(th: &ShellThemeV1, r: ShellRect) -> ShellRect {
    ShellRect {
        h: scaled(th, 36),
        ..r
    }
}

fn tool_rect(th: &ShellThemeV1, r: ShellRect, at: usize) -> ShellRect {
    let b = bar(th, r);
    let d = scaled(th, 28);
    let gap = scaled(th, 6);
    ShellRect {
        x: b.x + scaled(th, 4) + at as i32 * (d + gap),
        y: b.y + (b.h - d) / 2,
        w: d,
        h: d,
    }
}

/// How large a tooltip saying `tool` is.
fn tip_size(th: &ShellThemeV1, tool: &Tool) -> (i32, i32) {
    let name = paint::measure(tool.name, th.text(12, [0; 3]));
    let key = tool
        .key
        .map_or(0, |k| scaled(th, 10) + widgets::key_cap_width_in(th, k));
    let off = tool
        .off
        .map_or(0, |o| paint::measure(o, th.text(11, [0; 3])));
    let h = if tool.off.is_some() {
        scaled(th, 44)
    } else {
        scaled(th, 28)
    };
    ((name + key).max(off) + scaled(th, 20), h)
}

/// Where the tooltip of tool `at` goes: above it when there is room,
/// below at the top of the screen; moved in at the ends.
fn tip_rect(th: &ShellThemeV1, r: ShellRect, at: usize) -> (ShellRect, Side) {
    place(
        tool_rect(th, r, at),
        tip_size(th, &TOOLS[at]),
        kit::grown(r, -scaled(th, 2)),
        Side::Above,
        Align::Center,
        scaled(th, 8),
    )
}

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
    on: usize,
    from: Option<usize>,
    t: f32,
    open: f32,
    opened: bool,
    /// The button the pointer is on, how far its touch has come and
    /// whether it is held down.
    touch: Option<(usize, f32, bool)>,
    /// The button that cannot be pressed now.
    off: bool,
}

/// In a state's cell: the button the pointer rests on.
const SHOWN_AT: usize = 0;
const OFF_AT: usize = 1;

fn shown(look: &PartLook) -> Shown {
    let clock = look.clock_ms;
    if look.trying {
        let on = usize::from(look.value & 7).min(TOOLS.len() - 1);
        let from = usize::from((look.value >> 3) & 7);
        let t = if clock == 0 {
            1.0
        } else {
            look.value_out(MOVE_MS)
        };
        return Shown {
            on,
            from: (from < TOOLS.len() && from != on && t < 1.0).then_some(from),
            t,
            open: open_at(look.spring, clock),
            opened: look.spring.to > 0.0,
            touch: None,
            off: false,
        };
    }
    let base = Shown {
        on: SHOWN_AT,
        from: None,
        t: 1.0,
        open: 0.0,
        opened: false,
        touch: None,
        off: false,
    };
    match look.state {
        ShellPartStateV1::Hover => Shown {
            open: swing(look, true, REST_MS),
            opened: true,
            touch: Some((SHOWN_AT, look.out(0, TOUCH_MS), false)),
            ..base
        },
        // Pressed, the button does its work: the tooltip goes at once.
        ShellPartStateV1::Pressed => Shown {
            open: swing(look, false, 0),
            touch: Some((SHOWN_AT, 1.0, true)),
            ..base
        },
        // A button that cannot be pressed says why.
        ShellPartStateV1::Disabled => Shown {
            on: OFF_AT,
            open: swing(look, true, REST_MS),
            opened: true,
            touch: Some((OFF_AT, look.out(0, TOUCH_MS), false)),
            off: true,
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
    let b = bar(&th, r);
    paint::fill_round_rect(surface, b, th.radius(), th.card, th.card_alpha);
    paint::blend_rect(
        surface,
        ShellRect {
            x: b.x,
            y: b.bottom() - 1,
            w: b.w,
            h: 1,
        },
        th.line,
        th.line_alpha.max(30),
    );
    let _ = paint::text_right(
        surface,
        b.right() - scaled(&th, 12),
        th.text_top(b.y + b.h / 2, 11),
        kit::digits(th.text(11, th.ink_faint)),
        "09:41",
        scaled(&th, 60),
    );
    let off_now = |at: usize| (look.trying || s.off) && TOOLS[at].off.is_some();
    for (at, tool) in TOOLS.iter().enumerate() {
        let t = tool_rect(&th, r, at);
        let touch = if look.trying {
            look.touch_of(at as u8)
        } else {
            match s.touch {
                Some((on, _, true)) if on == at => Touch::Pressed,
                Some((on, lit, false)) if on == at && lit > 0.0 => Touch::Hover,
                _ => Touch::Rest,
            }
        };
        let open_on = look.trying && s.opened && s.on == at;
        let touch = if open_on && touch == Touch::Rest {
            Touch::Hover
        } else {
            touch
        };
        let (ink, cx, cy) = widgets::tool_button(surface, t, touch, None);
        let ink = if off_now(at) { th.ink_dim } else { ink };
        widgets::icon(surface, tool.icon, cx, cy, ink);
    }
    let esc = (look.trying && s.opened).then_some(TOOLS.len() as u8);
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
    let (to_rect, side) = tip_rect(&th, r, s.on);
    let to_tip = {
        let t = tool_rect(&th, r, s.on);
        t.x + t.w / 2
    };
    let (rect, tip) = match s.from {
        Some(from) => {
            let (from_rect, _) = tip_rect(&th, r, from);
            let f = tool_rect(&th, r, from);
            let from_tip = f.x + f.w / 2;
            (
                between(from_rect, to_rect, s.t),
                from_tip + libm::roundf((to_tip - from_tip) as f32 * s.t) as i32,
            )
        }
        None => (to_rect, to_tip),
    };
    let on = s.on;
    let from = s.from;
    let t = s.t;
    let off = off_now(on);
    float(surface, rect, side, s.open, Some(tip), |surface, at| {
        draw_tip(surface, at, on, from, t, off);
    });
}

/// The tooltip's words: the name, the key, and why it cannot be pressed.
fn draw_tip(
    surface: &mut Surface<'_>,
    at: ShellRect,
    on: usize,
    from: Option<usize>,
    t: f32,
    off: bool,
) {
    let th = surface.th;
    let tool = &TOOLS[on];
    let pad = scaled(&th, 10);
    let cy = at.y + scaled(&th, 14);
    let style = th.text(12, th.ink);
    let clip = kit::grown(at, -1);
    let travel = SWAP_PX * th.font_scale as f32 / 100.0 * 0.7;
    kit::text_swap(
        surface,
        clip,
        at.x + pad,
        th.text_top(cy, 12),
        from.map(|f| TOOLS[f].name)
            .filter(|n| *n != tool.name)
            .map(|n| (n, style)),
        (tool.name, style),
        t,
        travel,
        th.card,
    );
    if let Some(key) = tool.key
        && t >= 1.0
    {
        let _ = widgets::key_cap(surface, at.right() - pad, cy, key);
    }
    if off && let Some(why) = tool.off {
        let _ = paint::text(
            surface,
            at.x + pad,
            th.text_top(at.y + scaled(&th, 31), 11),
            th.text(11, th.ink_faint),
            why,
            at.w - pad * 2,
        );
    }
}

fn moving(look: &PartLook) -> bool {
    if look.trying {
        return swinging(look.spring, look.clock_ms) || look.value_within(MOVE_MS);
    }
    match look.state {
        ShellPartStateV1::Hover | ShellPartStateV1::Disabled => {
            look.within(TOUCH_MS) || swing_moving(look, true, REST_MS)
        }
        ShellPartStateV1::Pressed => swing_moving(look, false, 0),
        _ => false,
    }
}

fn try_look(tried: &ShellPartsTryV1, now_ms: u64) -> PartLook {
    let mut look = super::super::default_try_look(tried, now_ms);
    look.state = ShellPartStateV1::Idle;
    look
}

fn controls(th: &ShellThemeV1, r: ShellRect, look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    if !look.trying {
        return out;
    }
    for at in 0..TOOLS.len() {
        out.push(tool_rect(th, r, at));
    }
    if look.spring.to > 0.0 {
        let [esc] = keys_at(th, r);
        out.push(esc);
        out.push(outside(r));
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    let spring = tried.spring();
    let open = tried.spring_to > 0;
    let on = tried.value & 7;
    let count = TOOLS.len() as u8;
    let shut = || {
        ShellPartsTryV1 { ..*tried }
            .going(ShellPartStateV1::Idle, now_ms)
            .with_spring(sent(spring, false, now_ms))
    };
    if control < count {
        let at = u16::from(control);
        if open && at == on {
            return Some(shut());
        }
        if open {
            return Some(ShellPartsTryV1 {
                value: 0x8000 | at | (on << 3),
                changed_ms: now_ms,
                ..*tried
            });
        }
        return Some(
            ShellPartsTryV1 {
                value: 0x8000 | at | (7 << 3),
                changed_ms: 0,
                ..*tried
            }
            .going(ShellPartStateV1::Idle, now_ms)
            .with_spring(sent(spring, true, now_ms)),
        );
    }
    (open && (control == count || control == count + 1)).then(shut)
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "tooltip",
    group: ShellPartGroupV1::Overlay,
    name: "一言の説明",
    role: "印だけのボタンの名前とキーを示す。指を少し置くと出て、押すとすぐ消える。上に場所が無ければ下に、端では内へ寄せて矢印はボタンを指したまま。隣へ移ると、待たずにそこへ動く",
    status: ShellPartStatusV1::Done,
    states: &[
        ShellPartStateV1::Idle,
        ShellPartStateV1::Hover,
        ShellPartStateV1::Pressed,
        ShellPartStateV1::Disabled,
    ],
    size,
    draw,
    moving,
    play_ms: REST_MS + 900,
    try_size: |th| Some(full_size(th)),
    try_look,
    controls,
    press,
};
