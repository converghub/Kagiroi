//! stepper-form（段階の入力）: writing a package's manifest in three steps —
//! the places its program may touch, its name, and a last look before it is
//! kept. The steps stand in a row at the top; going on, the line to the next
//! fills and the step left gets its mark drawn, while the form slides away
//! to the side it came from and the next comes in from the other. A step
//! that is not complete says what it needs and does not go on.

use super::super::super::layout::ShellRect;
use super::super::super::motion::{BAR_MS, MOVE_MS, ease_out, ease_spring};
use super::super::super::paint::{self, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::super::widgets::{ButtonLevel, Touch};
use super::super::motion::progress;
use super::super::{
    Controls, PartLook, PartV1, REST, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::filter_menu::{field, tick_box};
use super::popover;

const STEPS: [&str; 3] = ["許す場所", "名前", "確かめる"];

/// The places the program may touch, as the manifest's `[caps] fs` has them.
const PLACES: [&str; 3] = [
    "home:ro　自分のファイルを読む",
    "work:rw　作業フォルダーを読み書きする",
    "tmp:rw　一時ファイルを読み書きする",
];

/// The package's name as typed, and with its version as the list shows it.
const NAME: &str = "greeting";
const LISTED: &str = "greeting 1.0.0";

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 380), scaled(th, 256))
}

fn step_center(th: &ShellThemeV1, r: ShellRect, at: usize) -> (i32, i32) {
    let span = r.w - scaled(th, 80);
    (
        r.x + scaled(th, 40) + span * at as i32 / 2,
        r.y + scaled(th, 14),
    )
}

/// The form under the steps.
fn form(th: &ShellThemeV1, r: ShellRect) -> ShellRect {
    ShellRect {
        x: r.x,
        y: r.y + scaled(th, 50),
        w: r.w,
        h: r.h - scaled(th, 50) - scaled(th, 40),
    }
}

fn place_rect(th: &ShellThemeV1, f: ShellRect, at: usize) -> ShellRect {
    ShellRect {
        x: f.x + scaled(th, 8),
        y: f.y + scaled(th, 26) + at as i32 * scaled(th, 26),
        w: f.w - scaled(th, 16),
        h: scaled(th, 24),
    }
}

fn button_rects(th: &ShellThemeV1, r: ShellRect, go: &str) -> [ShellRect; 2] {
    let h = scaled(th, 28);
    let y = r.bottom() - h - scaled(th, 4);
    let go_w = super::super::super::widgets::button_width(th, go);
    let back_w = super::super::super::widgets::button_width(th, "戻る");
    let go_r = ShellRect {
        x: r.right() - go_w - scaled(th, 4),
        y,
        w: go_w,
        h,
    };
    [
        ShellRect {
            x: go_r.x - scaled(th, 8) - back_w,
            y,
            w: back_w,
            h,
        },
        go_r,
    ]
}

fn go_words(step: usize) -> &'static str {
    if step == 2 { "保存する" } else { "次へ" }
}

/// The sample's value: the step, the places chosen, and whether it was
/// kept; `was` keeps the step before the last change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Value {
    step: usize,
    places: u8,
    kept: bool,
}

impl Value {
    const fn of(v: u16) -> Self {
        if v & 0x8000 == 0 {
            return Self {
                step: 0,
                places: 0,
                kept: false,
            };
        }
        Self {
            step: (v & 3) as usize,
            places: ((v >> 2) & 7) as u8,
            kept: v & 0x20 != 0,
        }
    }

    const fn packed(self) -> u16 {
        0x8000 | self.step as u16 | ((self.places as u16) << 2) | if self.kept { 0x20 } else { 0 }
    }
}

struct Shown {
    value: Value,
    was_step: usize,
    /// How long ago the step changed, a place was chosen (which), or it
    /// was kept.
    changed_ms: u64,
    ticked: Option<usize>,
    kept_ms: u64,
    refused_ms: Option<u64>,
    disabled: bool,
}

fn shown(look: &PartLook) -> Shown {
    let clock = look.clock_ms;
    let since = if clock == 0 { REST } else { look.since_ms };
    if look.trying {
        let value = Value::of(look.value);
        let was = Value::of(look.was);
        return Shown {
            value,
            was_step: was.step,
            changed_ms: if clock == 0 {
                REST
            } else {
                look.value_since_ms
            },
            ticked: (was.step == value.step && was.places != value.places)
                .then(|| (was.places ^ value.places).trailing_zeros() as usize),
            kept_ms: if value.kept { since } else { REST },
            refused_ms: (look.state == ShellPartStateV1::Failed).then_some(since),
            disabled: false,
        };
    }
    let base = Shown {
        value: Value::of(0),
        was_step: 0,
        changed_ms: REST,
        ticked: None,
        kept_ms: REST,
        refused_ms: None,
        disabled: false,
    };
    match look.state {
        // On to signing in: the line fills, the first step's mark is drawn,
        // the form slides.
        ShellPartStateV1::Running => Shown {
            value: Value {
                step: 1,
                places: 0b011,
                kept: false,
            },
            was_step: 0,
            changed_ms: since,
            ..base
        },
        ShellPartStateV1::Done => Shown {
            value: Value {
                step: 2,
                places: 0b011,
                kept: true,
            },
            was_step: 2,
            kept_ms: since,
            ..base
        },
        ShellPartStateV1::Failed => Shown {
            refused_ms: Some(since),
            ..base
        },
        ShellPartStateV1::Disabled => Shown {
            disabled: true,
            ..base
        },
        _ => base,
    }
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    kit::inside(surface, r, |surface, r| draw_inside(surface, r, look));
}

fn draw_inside(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let s = shown(look);
    let v = s.value;
    let t = if s.changed_ms == REST {
        1.0
    } else {
        ease_out(progress(s.changed_ms, MOVE_MS))
    };
    // The steps and the lines between them.
    let all_done = v.kept;
    for k in 0..STEPS.len() {
        let (cx, cy) = step_center(&th, r, k);
        if k + 1 < STEPS.len() {
            let (nx, _) = step_center(&th, r, k + 1);
            let line = ShellRect {
                x: cx + scaled(&th, 14),
                y: cy,
                w: nx - cx - scaled(&th, 28),
                h: 2,
            };
            paint::fill_rect(surface, line, kit::faded(look.ground, th.line, 0.18));
            // The line to a step reached fills, on the bar's curve.
            let filled = if v.step > k || all_done {
                if s.was_step <= k && s.changed_ms != REST {
                    ease_spring(progress(s.changed_ms, BAR_MS)).clamp(0.0, 1.0)
                } else {
                    1.0
                }
            } else if s.was_step > k && s.changed_ms != REST {
                1.0 - ease_out(progress(s.changed_ms, MOVE_MS))
            } else {
                0.0
            };
            let fw = libm::roundf(line.w as f32 * filled) as i32;
            if fw > 0 {
                paint::fill_rect(surface, ShellRect { w: fw, ..line }, th.ok);
            }
        }
        let rad = scaled(&th, 11) as f32;
        let done = v.step > k || all_done;
        let current = v.step == k && !all_done;
        let ring = if s.disabled {
            th.ink_dim
        } else if done {
            th.ok
        } else if current {
            look.live
        } else {
            th.ink_faint
        };
        if done {
            paint::fill_circle(
                surface,
                cx as f32,
                cy as f32,
                rad,
                kit::faded(look.ground, th.ok, 0.22),
                255,
            );
        }
        paint::ring(surface, cx as f32, cy as f32, rad - 0.5, 1.4, ring, 255);
        if done {
            // Its mark is drawn as it is left behind.
            let drawn = if s.was_step == k && s.changed_ms != REST {
                let mut moment = *look;
                moment.since_ms = s.changed_ms;
                kit::mark_drawn(&moment)
            } else if all_done && k == 2 && s.kept_ms != REST {
                let mut moment = *look;
                moment.since_ms = s.kept_ms;
                kit::mark_drawn(&moment)
            } else {
                1.0
            };
            let size = rad * 1.3;
            kit::mark(
                surface,
                cx as f32 - size / 2.0,
                cy as f32 - size / 2.0,
                size,
                kit::Mark::Check,
                drawn,
                th.ok,
            );
        } else {
            let n = super::super::super::format::text(format_args!("{}", k + 1));
            let style = kit::digits(th.text(11, if current { th.ink } else { th.ink_faint }));
            let w = paint::measure(n.as_str(), style);
            let _ = paint::text(
                surface,
                cx - w / 2,
                th.text_top(cy, 11),
                style,
                n.as_str(),
                w + 1,
            );
        }
        let style = th.text(11, if current { th.ink } else { th.ink_soft });
        let w = paint::measure(STEPS[k], style);
        let _ = paint::text(
            surface,
            cx - w / 2,
            th.text_top(cy + scaled(&th, 22), 11),
            style,
            STEPS[k],
            w + 1,
        );
    }
    // The form: the step left slides out, the step come slides in.
    let f = form(&th, r);
    popover::clipped(surface, f, |surface| {
        if t < 1.0 && s.was_step != v.step {
            let dir = if v.step > s.was_step { 1 } else { -1 };
            let shift = libm::roundf(f.w as f32 * 0.4 * t) as i32;
            let mut left = f;
            left.x -= dir * shift;
            draw_step(surface, left, s.was_step, &s, look, 1.0 - t);
            let mut come = f;
            come.x += dir * (libm::roundf(f.w as f32 * 0.4) as i32 - shift);
            draw_step(surface, come, v.step, &s, look, t);
        } else {
            draw_step(surface, f, v.step, &s, look, 1.0);
        }
    });
    // The buttons, or what came of it.
    if v.kept {
        let cy = r.bottom() - scaled(&th, 18);
        let mut moment = *look;
        moment.since_ms = s.kept_ms;
        let drawn = if s.kept_ms == REST {
            1.0
        } else {
            kit::mark_drawn(&moment)
        };
        popover::result_line(
            surface,
            ShellRect {
                x: r.x,
                y: cy - scaled(&th, 10),
                w: r.w - scaled(&th, 100),
                h: scaled(&th, 20),
            },
            r.x + scaled(&th, 4),
            cy,
            ("説明書きを保存しました", th.ink_soft),
            None,
            Some((kit::Mark::Check, drawn)),
            s.kept_ms,
            look.ground,
        );
        if look.trying {
            let b = button_rects(&th, r, "もう一度")[1];
            let (lit, pressed) = popover::touched(look, 0);
            popover::small_button(
                surface,
                b,
                "もう一度",
                ButtonLevel::Normal,
                lit,
                pressed,
                true,
            );
        }
        return;
    }
    let go = go_words(v.step);
    let [back, next] = button_rects(&th, r, go);
    let base = if v.step == 0 { PLACES.len() as u8 } else { 0 };
    let (lit, pressed) = if look.trying {
        popover::touched(look, base)
    } else {
        (0.0, false)
    };
    popover::small_button(
        surface,
        back,
        "戻る",
        ButtonLevel::Normal,
        lit,
        pressed,
        v.step > 0 && !s.disabled,
    );
    let (lit, pressed) = if look.trying {
        popover::touched(look, base + u8::from(v.step > 0))
    } else {
        (0.0, false)
    };
    popover::small_button(
        surface,
        next,
        go,
        ButtonLevel::Primary,
        lit,
        pressed,
        !s.disabled,
    );
    if s.disabled {
        let _ = paint::text(
            surface,
            r.x + scaled(&th, 4),
            th.text_top(back.y + back.h / 2, 11),
            th.text(11, th.ink_faint),
            "ほかの端末で書いています",
            back.x - r.x - scaled(&th, 8),
        );
    }
}

/// What step `step` asks, in `f`, at `strength`.
fn draw_step(
    surface: &mut Surface<'_>,
    f: ShellRect,
    step: usize,
    s: &Shown,
    look: &PartLook,
    strength: f32,
) {
    let th = surface.th;
    let ground = look.ground;
    let ink = |c| kit::faded(ground, c, strength);
    let lead = [
        "このプログラムが触れてよい場所を選びます",
        "パッケージに名前を付けます",
        "この内容で保存します",
    ][step];
    let _ = paint::text(
        surface,
        f.x + scaled(&th, 8),
        th.text_top(f.y + scaled(&th, 10), 12),
        th.text(12, ink(th.ink)),
        lead,
        f.w - scaled(&th, 16),
    );
    match step {
        0 => {
            let refused = s.refused_ms.is_some();
            if refused {
                let all = ShellRect {
                    y: place_rect(&th, f, 0).y - 2,
                    h: scaled(&th, 26) * 3 + 2,
                    ..place_rect(&th, f, 0)
                };
                paint::stroke_round_rect(surface, all, 6, th.attention, (200.0 * strength) as u8);
            }
            for (k, place) in PLACES.iter().enumerate() {
                let row = place_rect(&th, f, k);
                let on = s.value.places & (1 << k) != 0;
                let touch = if look.trying {
                    look.touch_of(k as u8)
                } else {
                    Touch::Rest
                };
                let drawn = if !on {
                    0.0
                } else if s.ticked == Some(k) && s.changed_ms != REST {
                    let mut moment = *look;
                    moment.since_ms = s.changed_ms;
                    kit::mark_drawn(&moment)
                } else {
                    1.0
                };
                let d = scaled(&th, 14);
                tick_box(
                    surface,
                    ShellRect {
                        x: row.x + scaled(&th, 4),
                        y: row.y + (row.h - d) / 2,
                        w: d,
                        h: d,
                    },
                    drawn * strength,
                    look.live,
                    touch,
                );
                let _ = paint::text(
                    surface,
                    row.x + scaled(&th, 26),
                    th.text_top(row.y + row.h / 2, 12),
                    kit::digits(th.text(12, ink(if on { th.ink } else { th.ink_soft }))),
                    place,
                    row.w - scaled(&th, 30),
                );
            }
            if refused {
                let _ = paint::text(
                    surface,
                    f.x + scaled(&th, 8),
                    th.text_top(place_rect(&th, f, 2).bottom() + scaled(&th, 12), 11),
                    th.text(11, ink(th.attention)),
                    "場所を一つ以上選んでください",
                    f.w,
                );
            }
        }
        1 => {
            let style = kit::digits(th.text(20, ink(th.ink)).semibold());
            let w = paint::measure(LISTED, style);
            let _ = paint::text(
                surface,
                f.x + (f.w - w) / 2,
                th.text_top(f.y + scaled(&th, 46), 20),
                style,
                LISTED,
                w + 1,
            );
            let _ = paint::text(
                surface,
                f.x + scaled(&th, 8),
                th.text_top(f.y + scaled(&th, 74), 11),
                th.text(11, ink(th.ink_faint)),
                "パッケージの一覧には、名前と版が並びます",
                f.w - scaled(&th, 16),
            );
            field(
                surface,
                ShellRect {
                    x: f.x + scaled(&th, 8),
                    y: f.y + scaled(&th, 88),
                    w: f.w / 2,
                    h: scaled(&th, 26),
                },
                NAME,
                "パッケージの名前",
            );
        }
        _ => {
            let n = s.value.places.count_ones();
            for (k, (key, value)) in [
                (
                    "許す場所",
                    super::super::super::format::text(format_args!("{n} 件")),
                ),
                ("名前", super::super::super::format::plain(NAME)),
                (
                    "書く先",
                    super::super::super::format::plain("kagiroi-package.toml"),
                ),
            ]
            .iter()
            .enumerate()
            {
                let y = f.y + scaled(&th, 30) + k as i32 * scaled(&th, 20);
                let _ = paint::text(
                    surface,
                    f.x + scaled(&th, 8),
                    th.text_top(y, 11),
                    th.text(11, ink(th.ink_faint)),
                    key,
                    scaled(&th, 60),
                );
                let _ = paint::text(
                    surface,
                    f.x + scaled(&th, 74),
                    th.text_top(y, 12),
                    kit::digits(th.text(12, ink(th.ink_soft))),
                    value.as_str(),
                    f.w - scaled(&th, 80),
                );
            }
        }
    }
}

fn moving(look: &PartLook) -> bool {
    let s = shown(look);
    let changing = s.changed_ms != REST && s.changed_ms < BAR_MS.max(kit::MARK_MS);
    let kept = s.kept_ms != REST && s.kept_ms < kit::MARK_MS.max(MOVE_MS);
    if look.trying {
        return changing || kept;
    }
    match look.state {
        ShellPartStateV1::Running => changing,
        ShellPartStateV1::Done => kept,
        _ => false,
    }
}

fn try_look(tried: &ShellPartsTryV1, now_ms: u64) -> PartLook {
    let mut look = super::super::default_try_look(tried, now_ms);
    look.state = tried.state;
    look
}

fn controls(th: &ShellThemeV1, r: ShellRect, look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    if !look.trying {
        return out;
    }
    let s = shown(look);
    let v = s.value;
    if v.kept {
        out.push(button_rects(th, r, "もう一度")[1]);
        return out;
    }
    if v.step == 0 {
        for k in 0..PLACES.len() {
            out.push(place_rect(th, form(th, r), k));
        }
    }
    let [back, next] = button_rects(th, r, go_words(v.step));
    if v.step > 0 {
        out.push(back);
    }
    out.push(next);
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    let v = Value::of(tried.value);
    let to = |next: Value| ShellPartsTryV1 {
        value: next.packed(),
        was: v.packed(),
        changed_ms: now_ms,
        state: ShellPartStateV1::Running,
        from: Some(tried.state),
        at_ms: now_ms,
        ..*tried
    };
    if v.kept {
        return Some(ShellPartsTryV1::start(tried.part, now_ms));
    }
    let c = usize::from(control);
    if v.step == 0 {
        if c < PLACES.len() {
            return Some(ShellPartsTryV1 {
                state: ShellPartStateV1::Idle,
                ..to(Value {
                    places: v.places ^ (1 << c),
                    ..v
                })
            });
        }
        // Without a place it may touch, it does not go on.
        if v.places == 0 {
            return Some(ShellPartsTryV1 {
                state: ShellPartStateV1::Failed,
                from: Some(tried.state),
                at_ms: now_ms,
                ..*tried
            });
        }
        return Some(to(Value { step: 1, ..v }));
    }
    match c {
        0 => Some(to(Value {
            step: v.step - 1,
            ..v
        })),
        _ if v.step < 2 => Some(to(Value {
            step: v.step + 1,
            ..v
        })),
        _ => Some(ShellPartsTryV1 {
            value: Value { kept: true, ..v }.packed(),
            was: v.packed(),
            state: ShellPartStateV1::Done,
            from: Some(tried.state),
            at_ms: now_ms,
            ..*tried
        }),
    }
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "stepper-form",
    group: ShellPartGroupV1::Overlay,
    name: "段階の入力",
    role: "パッケージの説明書き（許す場所、名前、確かめる）を段階に分けて書く。進むと次への線が満ち、離れた段階に印が描かれ、入力は来た側へ抜けて次が反対から入る。足りない段階は理由を示して進まない",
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
    play_ms: 1_200,
    try_size: |th| Some(size(th)),
    try_look,
    controls,
    press,
};
