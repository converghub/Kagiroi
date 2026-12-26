//! diff-timeline（差分の時系列）: one file's changes one after another
//! along a line: at each change, how many lines it added (a bar above the
//! line, with a plus) and took out (a bar below, with a minus), its commit
//! under it. The newest is the candidate: outlined until it goes in, a ring
//! while it is checked, then a mark. Picking a change moves a band to it on
//! a spring and the line under the bars says what it did.

use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, SHOW_MS};
use super::super::super::paint::{self, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::base::badge::Tag;
use super::super::{
    Controls, PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::common::{self, Sign, Stand};

/// One change of the file: its commit, what it did, lines added and taken
/// out.
#[derive(Clone, Copy, Debug)]
pub(in super::super) struct Change<'a> {
    pub commit: &'a str,
    pub what: &'a str,
    pub added: u32,
    pub removed: u32,
}

const TITLE: &str = "accept.rs の移り変わり";
const CHANGES: [Change<'static>; 5] = [
    Change {
        commit: "3f2a77",
        what: "接続の受け口を作る",
        added: 48,
        removed: 0,
    },
    Change {
        commit: "5b7d10",
        what: "読み出しを別の関数に分ける",
        added: 12,
        removed: 9,
    },
    Change {
        commit: "7c10b2",
        what: "EAGAIN のときに試し直す",
        added: 6,
        removed: 1,
    },
    Change {
        commit: "8e44a9",
        what: "受けた数を記録に書く",
        added: 4,
        removed: 0,
    },
    Change {
        commit: "9c41e0",
        what: "接続が来るまで待つ形にする（候補）",
        added: 3,
        removed: 2,
    },
];
const LAST: usize = CHANGES.len() - 1;

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 360), scaled(th, 124))
}

/// Where the changes stand across `r`: the middle of each.
fn xs(th: &ShellThemeV1, r: ShellRect) -> [i32; 5] {
    let pad = scaled(th, 36);
    let step = (r.w - pad * 2) / LAST as i32;
    core::array::from_fn(|at| r.x + pad + step * at as i32)
}

fn step(th: &ShellThemeV1, r: ShellRect) -> i32 {
    let x = xs(th, r);
    x[1] - x[0]
}

fn axis_y(th: &ShellThemeV1, r: ShellRect) -> i32 {
    r.y + scaled(th, 52)
}

fn tag(th: &ShellThemeV1, state: ShellPartStateV1) -> Option<Tag<'static>> {
    let t = |words, color, mark| Some(Tag { words, color, mark });
    match state {
        ShellPartStateV1::Running => t("検査中", th.brand_low, None),
        ShellPartStateV1::Done => t("入れた", th.ok, Some(kit::Mark::Check)),
        ShellPartStateV1::Failed => t("戻した", th.attention, Some(kit::Mark::Cross)),
        _ => None,
    }
}

/// How the candidate stands in `state`.
fn candidate(state: ShellPartStateV1) -> Stand {
    match state {
        ShellPartStateV1::Running => Stand::At,
        ShellPartStateV1::Done => Stand::Ok,
        ShellPartStateV1::Failed => Stand::Wrong,
        _ => Stand::Ahead,
    }
}

/// The change picked: the candidate until another is.
fn picked(look: &PartLook) -> usize {
    if look.trying && look.value > 0 {
        usize::from(look.value - 1).min(LAST)
    } else {
        LAST
    }
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    kit::inside(surface, r, |surface, r| draw_in(surface, r, look));
}

fn draw_in(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let now = tag(&th, look.state);
    let tag_w = now.as_ref().map_or(0, |t| common::tag_w(&th, t));
    let cy = common::head(surface, r, TITLE, Some("5 回の変更"), tag_w);
    if let Some(now) = now {
        let before = look.from.and_then(|from| tag(&th, from));
        common::head_tag(surface, r, cy, look, &now, before.as_ref());
    }
    let x = xs(&th, r);
    let st = step(&th, r);
    let axis = axis_y(&th, r);
    let stand = candidate(look.state);
    // The band under the change picked, moved by a spring in the sample.
    let at = common::spring_at(look, LAST as f32, UNIT_PX);
    let band_w = st - scaled(&th, 8);
    common::band(
        surface,
        ShellRect {
            x: r.x,
            y: r.y + scaled(&th, 20),
            w: r.w,
            h: scaled(&th, 72),
        },
        (x[0] - r.x - band_w / 2) as f32 + at * st as f32,
        band_w as f32,
        false,
        th.line,
        (th.line_alpha / 2).clamp(10, 24),
    );
    let (line_color, line_alpha) = common::rest_line(&th);
    paint::line(
        surface,
        ((x[0] - scaled(&th, 14)) as f32, axis as f32),
        ((x[LAST] + scaled(&th, 14)) as f32, axis as f32),
        1.0,
        line_color,
        line_alpha,
    );
    let most = CHANGES
        .iter()
        .map(|c| c.added.max(c.removed))
        .max()
        .unwrap_or(1) as f32;
    let tall = scaled(&th, 24) as f32;
    let bar_w = scaled(&th, 6);
    for (at, change) in CHANGES.iter().enumerate() {
        let is_candidate = at == LAST;
        // The candidate's bars grow in as it goes in; at rest they are whole.
        let grow = if is_candidate && look.state == ShellPartStateV1::Done {
            look.out(0, SHOW_MS)
        } else {
            1.0
        };
        let strength = if is_candidate && stand == Stand::Wrong {
            0.45
        } else {
            1.0
        };
        for (count, sign) in [(change.added, Sign::Added), (change.removed, Sign::Removed)] {
            if count == 0 {
                continue;
            }
            let h = libm::roundf((tall * libm::sqrtf(count as f32 / most)).max(3.0) * grow) as i32;
            let color = kit::faded(look.ground, sign.color(&th), strength);
            let bx = x[at] - bar_w / 2;
            let bar = if sign == Sign::Added {
                ShellRect {
                    x: bx,
                    y: axis - 2 - h,
                    w: bar_w,
                    h,
                }
            } else {
                ShellRect {
                    x: bx,
                    y: axis + 2,
                    w: bar_w,
                    h,
                }
            };
            if is_candidate && stand == Stand::Ahead {
                paint::stroke_round_rect(surface, bar, 2, color, 230);
            } else {
                paint::fill_round_rect(surface, bar, 2, color, 230);
            }
            // The count beside its bar, with its sign.
            let label = super::super::super::format::text(format_args!(
                "{}{count}",
                if sign == Sign::Added { "+" } else { "−" }
            ));
            let ly = if sign == Sign::Added {
                axis - 2 - h / 2
            } else {
                axis + 2 + h / 2
            };
            let _ = paint::text(
                surface,
                x[at] + bar_w / 2 + scaled(&th, 3),
                th.text_top(ly, 11),
                common::mono(&th, 11, kit::faded(look.ground, sign.color(&th), strength)),
                label.as_str(),
                st / 2,
            );
        }
        // The commit under it; the candidate with how it stands.
        let ny = axis + tall as i32 + scaled(&th, 12);
        let ink = if at == picked(look) {
            th.ink
        } else {
            th.ink_faint
        };
        let style = common::mono(&th, 11, ink);
        let w = paint::measure(change.commit, style);
        if is_candidate {
            let size = scaled(&th, 10) as f32;
            common::stand_mark(
                surface,
                (x[at] - w / 2 - scaled(&th, 8)) as f32,
                ny as f32,
                size,
                stand,
                look,
                kit::mark_drawn(look),
            );
        }
        let _ = paint::text(
            surface,
            x[at] - w / 2,
            th.text_top(ny, 11),
            style,
            change.commit,
            w + 1,
        );
    }
    // What the change picked did.
    let line_y = r.bottom() - scaled(&th, 9);
    let pick = picked(look);
    let say = |at: usize| {
        let c = &CHANGES[at];
        super::super::super::format::text(format_args!(
            "{} · {} · +{} −{}",
            c.commit, c.what, c.added, c.removed
        ))
    };
    let new = say(pick);
    let old = common::was(look).map(|w| {
        say(if w == 0 {
            LAST
        } else {
            usize::from(w - 1).min(LAST)
        })
    });
    let clip = ShellRect {
        x: r.x,
        y: line_y - scaled(&th, 9),
        w: r.w,
        h: scaled(&th, 18),
    };
    common::swap_words(
        surface,
        clip,
        r.x,
        th.text_top(line_y, 12),
        old.as_ref().map(|o| o.as_str()),
        new.as_str(),
        th.text(12, th.ink_soft),
        look.value_out(MOVE_MS),
        look.ground,
    );
}

fn moving(look: &PartLook) -> bool {
    if look.trying {
        return look.value_within(MOVE_MS) || common::spring_moving(look, UNIT_PX);
    }
    match look.state {
        ShellPartStateV1::Running => look.moves(),
        ShellPartStateV1::Done | ShellPartStateV1::Failed => {
            look.within(SHOW_MS.max(MOVE_MS).max(kit::MARK_MS))
        }
        _ => false,
    }
}

fn controls(th: &ShellThemeV1, r: ShellRect, _look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    let st = step(th, r);
    for x in xs(th, r) {
        out.push(kit::intersect(
            r,
            ShellRect {
                x: x - st / 2 + scaled(th, 2),
                y: r.y + scaled(th, 20),
                w: st - scaled(th, 4),
                h: scaled(th, 76),
            },
        ));
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    let to = usize::from(control).min(LAST);
    let value = to as u16 + 1;
    if tried.value == value || (tried.value == 0 && to == LAST) {
        return None;
    }
    let spring = common::spring_to(tried, LAST as f32, to as f32, now_ms);
    Some(tried.valued(value, now_ms).with_spring(spring))
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "diff-timeline",
    group: ShellPartGroupV1::Decisions,
    name: "差分の時系列",
    role: "一つのファイルの変更を順に並べ、足した行（上・＋）と消した行（下・−）の数を棒で示す。いちばん新しい候補は検査中に輪が回り、結果の印になる。選ぶと帯がばねで移る",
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
    play_ms: SHOW_MS + kit::MARK_MS,
    try_size: |th| Some(size(th)),
    controls,
    press,
    ..PartV1::BASE
};

/// The pixels a unit of the sample's spring is drawn as: it rests by them.
const UNIT_PX: f32 = 60.0;
