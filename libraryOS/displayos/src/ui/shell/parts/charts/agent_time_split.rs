//! agent-time-split（時間の内訳）: whose time one piece of work took, as a
//! ring cut into parts — the guest's Claude Code, the host's Claude, and
//! waiting for the person — told apart by their fills and named beside it
//! with their time and share. The middle says the whole. Pointed at, a
//! part stands out from the ring and the middle says its time. While the
//! work goes on the shares are those of the time so far and the part at
//! work says so; when one part's time could not be read, no share is
//! drawn, only the times that are known.
//!
//! The sample is an example: the same fix as agent-timing's sample.

use super::super::super::format::{self, ShellText};
use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, TOUCH_MS, ease_out};
use super::super::super::paint::{self, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::{
    Controls, PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::agent_timing::{Who, duration};
use super::plot::{self, Key, Reading};

/// The ring in `r`: each one's time (`Pending`: still at it, `so_far`
/// seconds); one `chosen` lit; `middle` its own words when nothing is.
pub(in super::super) fn draw_split(
    surface: &mut Surface<'_>,
    r: ShellRect,
    title: &str,
    times: &[(Who, Reading); 3],
    so_far: f32,
    chosen: Option<(usize, f32)>,
    middle: (&str, &str),
    mark: Option<kit::Mark>,
    look: &PartLook,
) {
    use core::f32::consts::TAU;
    let th = surface.th;
    let ground = look.ground;
    let _ = plot::words(
        surface,
        r,
        r.x,
        r.y + scaled(&th, 7),
        th.text(12, th.ink_soft),
        title,
    );
    let seconds: [Option<f32>; 3] = core::array::from_fn(|k| match times[k].1 {
        Reading::Value(v) => Some(v),
        Reading::Pending => Some(so_far),
        _ => None,
    });
    let known = seconds.iter().all(Option::is_some);
    let total: f32 = seconds.iter().flatten().sum();
    let radius = scaled(&th, 38) as f32;
    let thick = scaled(&th, 13) as f32;
    let (cx, cy) = (
        r.x as f32 + radius + 3.0,
        r.y as f32 + scaled(&th, 18) as f32 + radius + 2.0,
    );
    if known && total > 0.0 {
        let mut a = 0.0f32;
        let gap = 1.2 / radius;
        for (k, (who, _)) in times.iter().enumerate() {
            let share = seconds[k].unwrap_or(0.0) / total;
            let a1 = a + share * TAU;
            let lit = chosen.filter(|(c, _)| *c == k).map_or(0.0, |(_, l)| l);
            let dim = chosen.map_or(1.0, |(c, l)| if c == k { 1.0 } else { 1.0 - 0.5 * l });
            let lift = 2.5 * lit;
            plot::sector(
                surface,
                cx,
                cy,
                radius - thick + lift,
                radius + lift,
                a + gap,
                (a1 - gap).max(a + gap * 1.5),
                who.fill(),
                who.color(&th),
                dim,
            );
            a = a1;
        }
    } else {
        // Shares cannot be drawn without every time: the ring stays empty.
        let steps = 48;
        for k in 0..steps {
            if k % 2 == 1 {
                continue;
            }
            let a0 = k as f32 / steps as f32 * TAU;
            let a1 = (k + 1) as f32 / steps as f32 * TAU;
            plot::sector(
                surface,
                cx,
                cy,
                radius - 1.5,
                radius,
                a0,
                a1,
                plot::Fill::Solid,
                th.ink_faint,
                0.8,
            );
        }
    }
    // The middle.
    let inner = ShellRect {
        x: (cx - radius + thick) as i32,
        y: (cy - radius + thick) as i32,
        w: ((radius - thick) * 2.0) as i32,
        h: ((radius - thick) * 2.0) as i32,
    };
    let (top, bottom) = match chosen {
        Some((k, _)) => (
            seconds[k].map_or(format::plain("—"), duration),
            format::plain(times[k].0.name()),
        ),
        None => (format::plain(middle.0), format::plain(middle.1)),
    };
    if let Some(mark) = mark.filter(|_| chosen.is_none()) {
        let size = scaled(&th, 12) as f32;
        let color = if mark == kit::Mark::Check {
            th.ok
        } else {
            th.attention
        };
        kit::mark(
            surface,
            cx - size / 2.0,
            cy - size - 1.0,
            size,
            mark,
            kit::mark_drawn(look),
            color,
        );
        let _ = plot::words_mid(
            surface,
            inner,
            cx as i32,
            cy as i32 + scaled(&th, 6),
            plot::note(&th, th.ink_soft),
            bottom.as_str(),
        );
    } else {
        let _ = plot::words_mid(
            surface,
            inner,
            cx as i32,
            cy as i32 - scaled(&th, 6),
            plot::digits(&th, 11, th.ink),
            top.as_str(),
        );
        let _ = plot::words_mid(
            surface,
            inner,
            cx as i32,
            cy as i32 + scaled(&th, 8),
            plot::note(&th, th.ink_faint),
            bottom.as_str(),
        );
    }
    // Who, with their time and share.
    let lx = r.x + (radius * 2.0) as i32 + scaled(&th, 22);
    let legend = ShellRect {
        x: lx,
        w: r.right() - lx,
        ..r
    };
    for (k, (who, reading)) in times.iter().enumerate() {
        let ly = r.y + scaled(&th, 32) + scaled(&th, 20) * k as i32;
        let dim = chosen.map_or(1.0, |(c, l)| if c == k { 1.0 } else { 1.0 - 0.5 * l });
        let lit = chosen.filter(|(c, _)| *c == k).map_or(0.0, |(_, l)| l);
        if lit > 0.0 {
            paint::fill_round_rect(
                surface,
                ShellRect {
                    x: lx - scaled(&th, 5),
                    y: ly - scaled(&th, 9),
                    w: r.right() - lx + scaled(&th, 5),
                    h: scaled(&th, 18),
                },
                scaled(&th, 4),
                th.line,
                (22.0 * lit) as u8,
            );
        }
        let _ = plot::entry(
            surface,
            legend,
            lx,
            ly,
            Key::Area(who.fill()),
            who.color(&th),
            who.name(),
            ground,
            dim,
        );
        let share_right = r.right();
        let time_right = r.right() - scaled(&th, 40);
        match reading {
            Reading::Failed | Reading::Absent => {
                let size = scaled(&th, 9) as f32;
                if *reading == Reading::Failed {
                    kit::mark(
                        surface,
                        (time_right - size as i32) as f32,
                        ly as f32 - size / 2.0,
                        size,
                        kit::Mark::Cross,
                        kit::mark_drawn(look),
                        th.attention,
                    );
                }
                let _ = plot::words_right(
                    surface,
                    legend,
                    share_right,
                    ly,
                    plot::note(&th, th.ink_faint),
                    plot::missing_words(*reading),
                );
            }
            _ => {
                let secs = seconds[k].unwrap_or(0.0);
                let _ = plot::words_right(
                    surface,
                    legend,
                    time_right,
                    ly,
                    plot::digits(&th, 11, th.ink_soft),
                    duration(secs).as_str(),
                );
                if known && total > 0.0 {
                    let pct = format::text(format_args!(
                        "{}%",
                        libm::roundf(secs / total * 100.0) as u32
                    ));
                    let _ = plot::words_right(
                        surface,
                        legend,
                        share_right,
                        ly,
                        plot::digits(&th, 11, th.ink),
                        pct.as_str(),
                    );
                }
                if *reading == Reading::Pending {
                    let size = scaled(&th, 10) as f32;
                    let x =
                        lx + plot::entry_w(&th, Key::Area(who.fill()), who.name()) + scaled(&th, 6);
                    plot::missing(
                        surface,
                        Reading::Pending,
                        x as f32 + size / 2.0,
                        ly as f32,
                        size,
                        look,
                        1.0,
                    );
                }
            }
        }
    }
}

// ---- the sample -------------------------------------------------------------------

/// An example: the fix of agent-timing's sample, by who spent the time.
const TIMES: [(Who, Reading); 3] = [
    (Who::Guest, Reading::Value(56.479)),
    (Who::Host, Reading::Value(335.0)),
    (Who::Person, Reading::Value(450.0)),
];

const TITLE: &str = "誰が時間を使ったか";

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 330), scaled(th, 100))
}

fn total() -> f32 {
    TIMES.iter().filter_map(|(_, r)| r.value()).sum()
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    kit::inside(surface, r, |surface, r| {
        let th = surface.th;
        let mut times = TIMES;
        let mut chosen = None;
        let whole = duration(total());
        let mut middle: (ShellText, &str) = (whole, "合計");
        let mut mark = None;
        let mut so_far = 0.0;
        if look.trying {
            let k = usize::from(look.value);
            if k > 0 {
                let lit = if look.was == look.value {
                    1.0
                } else {
                    ease_out(look.value_out(MOVE_MS))
                };
                chosen = Some((k - 1, lit));
            }
        } else {
            match look.state {
                ShellPartStateV1::Hover => chosen = Some((2, look.out(0, TOUCH_MS))),
                ShellPartStateV1::Running => {
                    times[2].1 = Reading::Pending;
                    let elapsed = if look.clock_ms != 0 && !look.at_rest_now() {
                        look.since_ms / 1000
                    } else {
                        0
                    };
                    so_far = 210.0 + elapsed as f32;
                    let now: f32 = 56.479 + 335.0 + so_far;
                    middle = (duration(now), "ここまで");
                }
                ShellPartStateV1::Done => {
                    mark = Some(kit::Mark::Check);
                    middle = (whole, "終わった");
                }
                ShellPartStateV1::Failed => {
                    times[1].1 = Reading::Failed;
                    mark = Some(kit::Mark::Cross);
                    middle = (format::plain("—"), "出せません");
                }
                ShellPartStateV1::Disabled => {
                    let _ = plot::words(
                        surface,
                        r,
                        r.x,
                        r.y + scaled(&th, 7),
                        th.text(12, th.ink_soft),
                        TITLE,
                    );
                    plot::nothing(
                        surface,
                        ShellRect {
                            x: r.x,
                            y: r.y + scaled(&th, 18),
                            w: r.w,
                            h: r.h - scaled(&th, 20),
                        },
                        "値がありません",
                        "まだ作業をしていません",
                    );
                    return;
                }
                _ => {}
            }
        }
        draw_split(
            surface,
            r,
            TITLE,
            &times,
            so_far,
            chosen,
            (middle.0.as_str(), middle.1),
            mark,
            look,
        );
        plot::example_tag(
            surface,
            ShellRect {
                y: r.y,
                h: scaled(&th, 15),
                ..r
            },
            look.ground,
        );
    });
}

fn moving(look: &PartLook) -> bool {
    if look.trying {
        return look.value_within(MOVE_MS);
    }
    match look.state {
        ShellPartStateV1::Hover => look.within(TOUCH_MS),
        ShellPartStateV1::Running => look.clock_ms != 0 && !look.at_rest_now(),
        ShellPartStateV1::Done | ShellPartStateV1::Failed => look.within(kit::MARK_MS),
        _ => false,
    }
}

fn controls(th: &ShellThemeV1, r: ShellRect, _look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    let radius = scaled(th, 38);
    let lx = r.x + radius * 2 + scaled(th, 22);
    for k in 0..3 {
        let ly = r.y + scaled(th, 32) + scaled(th, 20) * k;
        out.push(ShellRect {
            x: lx - scaled(th, 5),
            y: ly - scaled(th, 9),
            w: r.right() - lx + scaled(th, 5),
            h: scaled(th, 18),
        });
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    let k = u16::from(control) + 1;
    Some(tried.valued(if tried.value == k { 0 } else { k }, now_ms))
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "agent-time-split",
    group: ShellPartGroupV1::Charts,
    name: "時間の内訳",
    role: "一つの作業の時間を、誰が使ったか（ゲストの Claude、ホスト側の Claude、本人の確認待ち）で輪に分け、時間と割合を並べる",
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
    play_ms: kit::MARK_MS,
    try_size: |th| Some(size(th)),
    controls,
    press,
    ..PartV1::BASE
};
