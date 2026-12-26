//! model-router（モデルの振り分け）: which agent each request went to —
//! looking into the running Kagiroi stays with Claude Code in the guest,
//! building and comparing goes to Claude on the host — one row a request,
//! a line from its words to whom it went. A request that comes in draws
//! its line once it is there and lands on its agent. A row chosen shows
//! the rule that sent it there; a request no agent can take ends in a
//! cross, and the rule says what is missing.
//!
//! Read for Kagiroi: not models, but the agents in and around the guest,
//! and the rules that share the work between them.

use super::super::super::format;
use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, SHOW_MS, STROKE_MS, SWAP_PX, TOUCH_MS};
use super::super::super::paint::{self, Rgb, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::super::widgets::Touch;
use super::super::base::avatar::{self, Face, Kind};
use super::super::base::text_field::{eased, landed, value_since};
use super::super::{
    Controls, PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::ai_answer::{self, Who, coming};

/// A request as it was shared out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in super::super) struct Route<'a> {
    pub request: &'a str,
    /// Whom it went to; `None`: no one could take it.
    pub to: Option<Who>,
    /// The rule that sent it there, or why no one took it.
    pub rule: &'a str,
}

fn row_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 24)
}

fn head_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 22)
}

fn rule_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 36)
}

/// How a route's row shows at one moment.
#[derive(Clone, Copy, Debug, PartialEq)]
struct RowLook {
    /// How it comes up, as it arrives.
    coming: (i32, f32),
    /// How far its line is drawn.
    line: f32,
    /// How far its agent has landed (its mark, when no one took it).
    landed: f32,
    lit: f32,
    held: bool,
    chosen: f32,
}

/// The agent's chip at the right end of a row: its disc and short name.
fn chip_w(th: &ShellThemeV1, to: Option<Who>) -> i32 {
    let words = to.map_or("なし", Who::short);
    paint::measure(words, th.text(11, [0; 3])) + scaled(th, 22)
}

fn draw_route(
    surface: &mut Surface<'_>,
    r: ShellRect,
    route: &Route<'_>,
    row: RowLook,
    accent: Rgb,
    ground: Rgb,
) {
    let th = surface.th;
    let (dy, strength) = row.coming;
    if strength <= 0.0 {
        return;
    }
    let r = ShellRect { y: r.y + dy, ..r };
    if row.chosen > 0.0 {
        paint::fill_round_rect(
            surface,
            r,
            scaled(&th, 5),
            accent,
            (26.0 * row.chosen) as u8,
        );
    }
    if row.lit > 0.0 || row.held {
        let wash = if row.held {
            Touch::Pressed.wash()
        } else {
            (f32::from(Touch::Hover.wash()) * row.lit) as u8
        };
        paint::fill_round_rect(surface, r, scaled(&th, 5), th.line, wash);
    }
    let cy = r.y + r.h / 2;
    let x = r.x + scaled(&th, 6);
    let cw = chip_w(&th, route.to);
    let chip_x = r.right() - scaled(&th, 6) - cw;
    let words_room = (r.w * 11 / 20).min(chip_x - x - scaled(&th, 30));
    let style = th.text(12, kit::faded(ground, th.ink_soft, strength));
    let shown = ai_answer::fit(route.request, style, words_room);
    let ww = paint::text(surface, x, th.text_top(cy, 12), style, &shown, words_room);
    // The line from the words to the agent, drawn from the left.
    let (x0, x1) = (x + ww + scaled(&th, 6), chip_x - scaled(&th, 6));
    if row.line > 0.0 && x1 > x0 {
        let end = x0 as f32 + (x1 - x0) as f32 * row.line.clamp(0.0, 1.0);
        let color = if route.to.is_some() {
            th.ink_faint
        } else {
            th.attention
        };
        paint::line(
            surface,
            (x0 as f32, cy as f32),
            (end, cy as f32),
            1.0,
            color,
            (160.0 * strength) as u8,
        );
        if row.line >= 1.0 {
            let arm = scaled(&th, 3) as f32;
            for dy in [-arm, arm] {
                paint::line(
                    surface,
                    (end, cy as f32),
                    (end - arm, cy as f32 + dy),
                    1.0,
                    color,
                    (160.0 * strength) as u8,
                );
            }
        }
    }
    // The agent it went to, or the cross of none.
    if row.landed > 0.0 {
        let s = row.landed.clamp(0.0, 1.0);
        let d = scaled(&th, 14);
        let dcx = chip_x + d / 2;
        match route.to {
            Some(who) => {
                avatar::draw_avatar(
                    surface,
                    dcx,
                    cy,
                    d,
                    "",
                    Kind::Agent,
                    kit::faded(ground, who.hue(&th, accent), s),
                    Face::REST,
                    ground,
                );
                let _ = paint::text(
                    surface,
                    chip_x + d + scaled(&th, 5),
                    th.text_top(cy, 11),
                    th.text(11, kit::faded(ground, th.ink, s)),
                    who.short(),
                    cw,
                );
            }
            None => {
                kit::mark(
                    surface,
                    chip_x as f32,
                    (cy - d / 2) as f32,
                    d as f32,
                    kit::Mark::Cross,
                    s,
                    th.attention,
                );
                let _ = paint::text(
                    surface,
                    chip_x + d + scaled(&th, 5),
                    th.text_top(cy, 11),
                    th.text(11, th.attention),
                    "なし",
                    cw,
                );
            }
        }
    }
}

// ---- the sample: how the requests about accept4 were shared out ----------------------------

const ROUTES: [Route<'static>; 4] = [
    Route {
        request: "待機中の CPU の原因を調べる",
        to: Some(Who::Guest),
        rule: "動いている Kagiroi を見る仕事はゲストの中で",
    },
    Route {
        request: "直した版をビルドして検査する",
        to: Some(Who::Host),
        rule: "ゲスト内のビルドは Mac の約 36 倍遅いのでホストへ",
    },
    Route {
        request: "複製した VM で基準と比べる",
        to: Some(Who::Host),
        rule: "VM を複製できるのはホストだけ",
    },
    Route {
        request: "codex login からフォームまで測る",
        to: Some(Who::Codex),
        rule: "codex login の経路は Codex で測る",
    },
];
const NO_ONE: Route<'static> = Route {
    request: "codex login からフォームまで測る",
    to: None,
    rule: "Codex がログインしていないので回せません",
};
/// When each request arrives in the sample to try.
const ARRIVALS: [u64; 4] = [0, 500, 1_000, 1_500];

/// How long a request takes from arriving to landing on its agent.
const LAND_MS: u64 = SHOW_MS + STROKE_MS + kit::MARK_MS;

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (
        scaled(th, 272),
        head_h(th) + row_h(th) * ROUTES.len() as i32 + scaled(th, 4) + rule_h(th),
    )
}

/// How a request that arrived `since` ago shows: it comes up, its line is
/// drawn, its agent lands.
fn arriving(th: &ShellThemeV1, since: Option<u64>) -> ((i32, f32), f32, f32) {
    match since {
        None => ((0, 1.0), 1.0, 1.0),
        Some(t) => (
            coming(th, Some(t)),
            eased(Some(t), SHOW_MS / 2, STROKE_MS),
            landed(t.checked_sub(SHOW_MS / 2 + STROKE_MS).or(Some(0))),
        ),
    }
}

/// Draws the sample: `n` routes arrived, the last `since` ago, row `chosen`
/// (shown `chosen_t` of the way) and its rule.
fn draw_routes(
    surface: &mut Surface<'_>,
    r: ShellRect,
    look: &PartLook,
    routes: &[Route<'_>],
    since: Option<u64>,
    chosen: (Option<usize>, Option<usize>, f32),
    lit: &dyn Fn(usize) -> (f32, bool),
    head: (&str, Rgb),
) {
    let th = surface.th;
    let ground = look.ground;
    let cy = r.y + head_h(&th) / 2;
    let x = r.x + scaled(&th, 4);
    let (words, ink) = head;
    let _ = paint::text(
        surface,
        x,
        th.text_top(cy, 11),
        th.text(11, ink),
        words,
        r.w - scaled(&th, 8),
    );
    let n = routes.len();
    let (now, was, t) = chosen;
    for (k, route) in routes.iter().enumerate() {
        let last = k + 1 == n;
        let ((dy, strength), line, land) = arriving(&th, since.filter(|_| last));
        let (l, held) = lit(k);
        let pick = match (was == Some(k), now == Some(k)) {
            (false, true) => t,
            (true, false) => 1.0 - t,
            (_, on) => f32::from(u8::from(on)),
        };
        draw_route(
            surface,
            ShellRect {
                y: r.y + head_h(&th) + k as i32 * row_h(&th),
                h: row_h(&th),
                ..r
            },
            route,
            RowLook {
                coming: (dy, strength),
                line,
                landed: land,
                lit: l,
                held,
                chosen: pick,
            },
            look.live,
            ground,
        );
    }
    // The rule of the chosen row.
    let rule_r = ShellRect {
        x: r.x,
        y: r.y + head_h(&th) + row_h(&th) * ROUTES.len() as i32 + scaled(&th, 4),
        w: r.w,
        h: rule_h(&th),
    };
    paint::blend_rect(
        surface,
        ShellRect {
            x: rule_r.x + scaled(&th, 4),
            y: rule_r.y,
            w: rule_r.w - scaled(&th, 8),
            h: 1,
        },
        th.line,
        th.line_alpha.max(20),
    );
    let rule_of = |k: Option<usize>| -> (&str, Rgb) {
        match k.and_then(|k| routes.get(k)) {
            Some(route) if route.to.is_none() => (route.rule, th.attention),
            Some(route) => (route.rule, th.ink_soft),
            None => ("行を選ぶと、振り分けた決まりが出ます", th.ink_faint),
        }
    };
    let (rule, rule_ink) = rule_of(now);
    let label_cy = rule_r.y + scaled(&th, 11);
    let _ = paint::text(
        surface,
        x,
        th.text_top(label_cy, 11),
        th.text(11, th.ink_faint),
        "決まり",
        scaled(&th, 60),
    );
    let travel = SWAP_PX * th.font_scale as f32 / 100.0 * 0.7;
    let words_cy = label_cy + scaled(&th, 16);
    let clip = ShellRect {
        x,
        y: words_cy - scaled(&th, 9),
        w: r.w - scaled(&th, 8),
        h: scaled(&th, 18),
    };
    let old = (was != now).then(|| rule_of(was));
    kit::text_swap(
        surface,
        clip,
        x,
        th.text_top(words_cy, 12),
        old.filter(|_| t < 1.0).map(|(w, c)| (w, th.text(12, c))),
        (rule, th.text(12, rule_ink)),
        t,
        travel,
        ground,
    );
}

fn count_words(n: usize) -> format::ShellText {
    format::text(format_args!("振り分けた頼み {n} 件"))
}

fn draw_state(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let moving = look.clock_ms != 0 && !look.at_rest_now();
    let t = moving.then_some(look.since_ms);
    let all = count_words(ROUTES.len());
    match look.state {
        ShellPartStateV1::Hover => draw_routes(
            surface,
            r,
            look,
            &ROUTES,
            None,
            (Some(1), None, look.out(0, TOUCH_MS)),
            &|k| (if k == 1 { look.out(0, TOUCH_MS) } else { 0.0 }, false),
            (all.as_str(), th.ink_faint),
        ),
        ShellPartStateV1::Running => {
            let three = count_words(ROUTES.len() - 1);
            draw_routes(
                surface,
                r,
                look,
                &ROUTES,
                Some(t.unwrap_or(u64::MAX)).filter(|t| *t < LAND_MS),
                (None, None, 1.0),
                &|_| (0.0, false),
                (
                    if t.is_some_and(|t| t < LAND_MS) {
                        three.as_str()
                    } else {
                        all.as_str()
                    },
                    th.ink_faint,
                ),
            );
        }
        ShellPartStateV1::Done => draw_routes(
            surface,
            r,
            look,
            &ROUTES,
            None,
            (Some(1), None, look.out(0, MOVE_MS)),
            &|_| (0.0, false),
            (
                "4 件を振り分けました · ゲスト 1、ホスト 2、Codex 1",
                th.ink_soft,
            ),
        ),
        ShellPartStateV1::Failed => {
            let routes = [ROUTES[0], ROUTES[1], ROUTES[2], NO_ONE];
            draw_routes(
                surface,
                r,
                look,
                &routes,
                t.filter(|t| *t < LAND_MS),
                (Some(3), None, look.out(LAND_MS - kit::MARK_MS, MOVE_MS)),
                &|_| (0.0, false),
                ("1 件を回せませんでした", th.attention),
            );
        }
        _ => draw_routes(
            surface,
            r,
            look,
            &ROUTES,
            None,
            (None, None, 1.0),
            &|_| (0.0, false),
            (all.as_str(), th.ink_faint),
        ),
    }
}

// ---- the sample to try: the requests come; a row shows its rule ---------------------------

/// When the sample's requests have all landed.
const END_MS: u64 = ARRIVALS[3] + LAND_MS;

fn draw_try(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let moving = look.clock_ms != 0 && !look.at_rest_now();
    let t = if moving { look.since_ms } else { u64::MAX };
    let (n, last) = ai_answer::arrived(&ARRIVALS, t);
    let since = (last < LAND_MS && moving).then_some(last);
    let vs = value_since(look);
    let chosen = |v: u16| (v != 0).then(|| usize::from(v - 1));
    let head = count_words(n);
    draw_routes(
        surface,
        r,
        look,
        &ROUTES[..n.max(1)],
        since,
        (chosen(look.value), chosen(look.was), eased(vs, 0, MOVE_MS)),
        &|k| (look.lit(k as u8), look.touch_of(k as u8) == Touch::Pressed),
        (head.as_str(), th.ink_faint),
    );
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

fn moving(look: &PartLook) -> bool {
    if look.trying {
        return look.within(END_MS) || look.value_within(MOVE_MS);
    }
    match look.state {
        ShellPartStateV1::Hover => look.within(TOUCH_MS),
        ShellPartStateV1::Running | ShellPartStateV1::Failed => look.within(LAND_MS + MOVE_MS),
        ShellPartStateV1::Done => look.within(MOVE_MS),
        _ => false,
    }
}

fn controls(th: &ShellThemeV1, r: ShellRect, look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    if look.trying {
        let t = if look.at_rest_now() {
            u64::MAX
        } else {
            look.since_ms
        };
        let (n, _) = ai_answer::arrived(&ARRIVALS, t);
        for k in 0..n {
            out.push(ShellRect {
                y: r.y + head_h(th) + k as i32 * row_h(th),
                h: row_h(th),
                ..r
            });
        }
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    let row = u16::from(control) + 1;
    let next = if tried.value == row { 0 } else { row };
    Some(tried.valued(next, now_ms))
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "model-router",
    group: ShellPartGroupV1::Chat,
    name: "相手の振り分け",
    role: "どの頼みをどのエージェント（ゲストの Claude・Codex、ホスト側の Claude）に回したかを、頼みから相手への線で示す。行を選ぶと振り分けた決まりが出る",
    status: ShellPartStatusV1::Done,
    states: &[
        ShellPartStateV1::Idle,
        ShellPartStateV1::Hover,
        ShellPartStateV1::Running,
        ShellPartStateV1::Done,
        ShellPartStateV1::Failed,
    ],
    size,
    draw,
    moving,
    play_ms: END_MS + MOVE_MS,
    try_size: |th| Some(size(th)),
    controls,
    press,
    ..PartV1::BASE
};
