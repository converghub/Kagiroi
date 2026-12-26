//! agent-handoff（引き継ぎ）: what Claude Code in the guest hands to
//! Claude on the host — what it asks for and the evidence it sends — and
//! what comes back. Two lanes, the guest's and the host's; the request
//! slides across to the host's lane when it is sent, the host's ring
//! turns while the record says it works, and the answer crosses back with
//! its mark: a check for a build that passed, a cross for one that did not.

use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, SHOW_MS, TOUCH_MS, ease_out};
use super::super::super::paint::{self, Rgb, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::super::widgets::{self, ButtonLevel};
use super::super::base::spinner::{self, Spin};
use super::super::{
    Controls, PartLook, PartV1, REST, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::run_controls::{Who, button, button_off, dot, length, swap_words, text_fit};

/// What is handed over, or handed back.
#[derive(Clone, Copy, Debug)]
pub(in super::super) struct Packet<'a> {
    pub title: &'a str,
    pub lines: [&'a str; 2],
}

const ASKED: Packet<'static> = Packet {
    title: "頼み: 接続待ちを直した版を作る",
    lines: ["証拠 2 件 · KLog2 の抜き出し", "accept4 が毎秒 約 5,000 回"],
};
const BACK: Packet<'static> = Packet {
    title: "返り: 版 9c41e0",
    lines: ["check 合格 · 11.3 秒", "複製した VM 10 回ずつ 合格"],
};
const FAILED: Packet<'static> = Packet {
    title: "返り: ビルドに失敗",
    lines: ["rustc のエラー 2 件", "listen.rs の 142 行目"],
};

/// How long the host works in the sample to try.
const WORK_MS: u64 = 1_700;
/// How long a packet takes to cross from lane to lane: as long as anything
/// shows up.
const CROSS_MS: u64 = SHOW_MS;

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 440), scaled(th, 176))
}

/// Where things stand: which packet, where (0.0 the guest's lane, 1.0 the
/// host's), whether the host works and since when, and how it ended.
#[derive(Clone, Copy, Debug)]
struct Stand {
    packet: Packet<'static>,
    at: f32,
    working: Option<u64>,
    ended: Option<(kit::Mark, u64)>,
    springing: bool,
}

/// Where a packet crossing from `from` to `to` stands `since` into its
/// crossing, and whether it still moves. It slides and settles without
/// passing its lane: past the lane's edge it would show for a frame where
/// nothing stands.
fn crossing(from: f32, to: f32, since: u64) -> (f32, bool) {
    if since == REST {
        return (to, false);
    }
    let t = ease_out(super::super::motion::progress(since, CROSS_MS));
    (from + (to - from) * t, since < CROSS_MS)
}

fn stand(look: &PartLook) -> Stand {
    let still = look.at_rest_now() || look.clock_ms == 0;
    let since = if still { REST } else { look.since_ms };
    let state = look.state;
    let idle = Stand {
        packet: ASKED,
        at: 0.0,
        working: None,
        ended: None,
        springing: false,
    };
    match state {
        ShellPartStateV1::Running => {
            let (at, springing) = crossing(0.0, 1.0, since);
            Stand {
                packet: ASKED,
                at,
                working: Some(since),
                ended: None,
                springing,
            }
        }
        ShellPartStateV1::Done | ShellPartStateV1::Failed => {
            let (at, springing) = crossing(1.0, 0.0, since);
            let failed = state == ShellPartStateV1::Failed;
            Stand {
                packet: if failed { FAILED } else { BACK },
                at,
                working: None,
                ended: Some((
                    if failed {
                        kit::Mark::Cross
                    } else {
                        kit::Mark::Check
                    },
                    since,
                )),
                springing,
            }
        }
        _ => idle,
    }
}

fn answers(state: ShellPartStateV1, trying: bool) -> &'static [(&'static str, ButtonLevel)] {
    match state {
        ShellPartStateV1::Running => &[],
        ShellPartStateV1::Done if trying => &[("最初から", ButtonLevel::Normal)],
        ShellPartStateV1::Done => &[("記録を見る", ButtonLevel::Quiet)],
        ShellPartStateV1::Failed => &[("もう一度頼む", ButtonLevel::Primary)],
        _ => &[("送る", ButtonLevel::Primary)],
    }
}

fn answer_rect(th: &ShellThemeV1, r: ShellRect, words: &str) -> ShellRect {
    let pad = scaled(th, 12);
    let h = scaled(th, 26);
    ShellRect {
        x: r.x + pad,
        y: r.bottom() - pad - h,
        w: widgets::button_width(th, words).max(scaled(th, 64)),
        h,
    }
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    kit::inside(surface, r, |surface, r| draw_in(surface, r, look));
}

fn draw_packet(
    surface: &mut Surface<'_>,
    p: ShellRect,
    packet: &Packet<'_>,
    edge: Rgb,
    mark: Option<(kit::Mark, f32)>,
    dim: bool,
) {
    let th = surface.th;
    let ground = paint::mix(th.card, th.line, 0.06);
    paint::fill_round_rect(surface, p, scaled(&th, 7), ground, 255);
    paint::stroke_round_rect(surface, p, scaled(&th, 7), th.line, th.line_alpha.max(40));
    paint::fill_rect(
        surface,
        ShellRect {
            x: p.x + 1,
            y: p.y + scaled(&th, 6),
            w: 2,
            h: p.h - scaled(&th, 12),
        },
        edge,
    );
    let x = p.x + scaled(&th, 11);
    let mut title_x = x;
    if let Some((which, drawn)) = mark {
        let size = scaled(&th, 11) as f32;
        let color = if which == kit::Mark::Check {
            th.ok
        } else {
            th.attention
        };
        kit::mark(
            surface,
            x as f32,
            (p.y + scaled(&th, 8)) as f32,
            size,
            which,
            drawn,
            color,
        );
        title_x += scaled(&th, 15);
    }
    let _ = text_fit(
        surface,
        title_x,
        p.y + scaled(&th, 6),
        th.text(12, if dim { th.ink_soft } else { th.ink })
            .semibold(),
        packet.title,
        p.right() - scaled(&th, 8) - title_x,
    );
    for (at, line) in packet.lines.iter().enumerate() {
        let _ = text_fit(
            surface,
            x,
            p.y + scaled(&th, 26) + at as i32 * scaled(&th, 16),
            th.text(11, if dim { th.ink_dim } else { th.ink_soft }),
            line,
            p.w - scaled(&th, 18),
        );
    }
}

fn draw_in(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let pad = scaled(&th, 12);
    let disabled = look.state == ShellPartStateV1::Disabled;
    let now = stand(look);
    let mid = r.x + r.w / 2;
    // The lanes, with whose they are.
    let head_cy = r.y + pad + scaled(&th, 4);
    for (who, x) in [(Who::Guest, r.x + pad), (Who::Host, mid + scaled(&th, 6))] {
        dot(
            surface,
            x as f32 + 3.0,
            head_cy as f32,
            3.0,
            if disabled { th.ink_dim } else { who.color(&th) },
            1.0,
        );
        let _ = paint::text(
            surface,
            x + scaled(&th, 10),
            th.text_top(head_cy, 12),
            th.text(12, if disabled { th.ink_dim } else { th.ink })
                .semibold(),
            who.name(),
            r.w / 2 - pad * 2,
        );
    }
    paint::blend_rect(
        surface,
        ShellRect {
            x: mid,
            y: r.y + pad,
            w: 1,
            h: scaled(&th, 104),
        },
        th.line,
        th.line_alpha.max(40) / 2,
    );
    // The packet, where it is on its way.
    let lane_w = r.w / 2 - pad - scaled(&th, 6);
    let packet_y = r.y + pad + scaled(&th, 20);
    let packet_h = scaled(&th, 62);
    let x0 = r.x + pad;
    let x1 = mid + scaled(&th, 6);
    let px = x0 as f32 + (x1 - x0) as f32 * now.at;
    let edge = if now.ended.is_some() {
        Who::Host.color(&th)
    } else {
        Who::Guest.color(&th)
    };
    let mark = now.ended.map(|(which, since)| {
        let mut ended = *look;
        ended.since_ms = since;
        (which, kit::mark_drawn(&ended))
    });
    draw_packet(
        surface,
        ShellRect {
            x: libm::roundf(px) as i32,
            y: packet_y,
            w: lane_w,
            h: packet_h,
        },
        &now.packet,
        if disabled { th.ink_dim } else { edge },
        mark,
        disabled,
    );
    // Under the lanes: what each side is doing.
    let state_cy = packet_y + packet_h + scaled(&th, 14);
    let icon = scaled(&th, 12) as f32;
    let (guest_words, host_words): (&str, Option<&str>) = match look.state {
        ShellPartStateV1::Running => ("返りを待っています", Some("作っています")),
        ShellPartStateV1::Done => ("受け取りました · 04:02:41", Some("返しました")),
        ShellPartStateV1::Failed => ("受け取りました · 直し方を調べます", Some("返しました")),
        ShellPartStateV1::Disabled => ("ホスト側とつながっていません", None),
        _ => ("まだ送っていません", None),
    };
    let _ = text_fit(
        surface,
        r.x + pad,
        th.text_top(state_cy, 11),
        th.text(11, if disabled { th.attention } else { th.ink_faint }),
        guest_words,
        r.w / 2 - pad * 2,
    );
    if let Some(words) = host_words {
        let mut x = x1;
        if let Some(since) = now.working {
            let clock = (since != REST && look.clock_ms != 0).then_some(look.clock_ms);
            spinner::draw_ring(
                surface,
                x as f32 + icon / 2.0,
                state_cy as f32,
                icon,
                Spin::Turning(clock),
            );
            x += scaled(&th, 17);
        }
        let style = th.text(
            11,
            if now.working.is_some() {
                th.ink
            } else {
                th.ink_faint
            },
        );
        let w = paint::text(
            surface,
            x,
            th.text_top(state_cy, 11),
            style,
            words,
            r.right() - pad - x,
        );
        if let Some(since) = now.working {
            // The sample to try counts from when it was sent; a state's
            // cell from a run already 9.4 seconds in.
            let ran = if since == REST { 0 } else { since };
            let taken = length(if look.trying { ran } else { 9_400 + ran });
            let _ = paint::text(
                surface,
                x + w + scaled(&th, 8),
                th.text_top(state_cy, 11),
                kit::digits(th.text(11, th.ink_faint)),
                taken.as_str(),
                scaled(&th, 70),
            );
        }
    }
    // The answer, and the line beside it.
    let list = answers(look.state, look.trying);
    let note_cy = r.bottom() - pad - scaled(&th, 13);
    let mut note_x = r.x + pad;
    if let Some((words, level)) = list.first() {
        let b = answer_rect(&th, r, words);
        if disabled {
            button_off(surface, b, words);
        } else {
            button(surface, b, look, 0, words, *level);
        }
        note_x = b.right() + scaled(&th, 12);
    }
    let note = |state| match state {
        ShellPartStateV1::Running => "mcpfs 経由で送りました。使っている Kagiroi は止めません",
        ShellPartStateV1::Done => "版 9c41e0 は「改善の記録」で確認を待ちます",
        ShellPartStateV1::Failed => "失敗の記録を付けて、もう一度頼めます",
        ShellPartStateV1::Disabled => "mcpfs が応答しません",
        _ => "送ると、ホスト側でビルドと検査をします",
    };
    let clip = ShellRect {
        x: note_x,
        y: note_cy - scaled(&th, 9),
        w: r.right() - pad - note_x,
        h: scaled(&th, 18),
    };
    let before = look.from.map(note).filter(|_| look.moves());
    swap_words(
        surface,
        clip,
        note_x,
        th.text_top(note_cy, 11),
        before,
        note(look.state),
        th.text(11, if disabled { th.ink_dim } else { th.ink_faint }),
        look.out(0, MOVE_MS),
        look.ground,
    );
}

fn moving(look: &PartLook) -> bool {
    if look.clock_ms == 0 || look.at_rest_now() {
        return false;
    }
    match look.state {
        ShellPartStateV1::Hover => look.within(TOUCH_MS),
        ShellPartStateV1::Running => true,
        ShellPartStateV1::Done | ShellPartStateV1::Failed => {
            stand(look).springing || look.within(kit::MARK_MS.max(MOVE_MS))
        }
        ShellPartStateV1::Idle if look.trying => look.within(MOVE_MS),
        _ => false,
    }
}

fn try_look(tried: &ShellPartsTryV1, now_ms: u64) -> PartLook {
    let mut look = super::super::default_try_look(tried, now_ms);
    if tried.state == ShellPartStateV1::Running {
        if look.at_rest_now() {
            look.state = ShellPartStateV1::Done;
            look.from = None;
        } else if look.since_ms >= WORK_MS {
            look.state = ShellPartStateV1::Done;
            look.from = Some(ShellPartStateV1::Running);
            look.since_ms -= WORK_MS;
        }
    }
    look
}

fn controls(th: &ShellThemeV1, r: ShellRect, look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    if look.state == ShellPartStateV1::Disabled {
        return out;
    }
    if let Some((words, _)) = answers(look.state, look.trying).first() {
        out.push(answer_rect(th, r, words));
    }
    out
}

fn press(tried: &ShellPartsTryV1, _control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    let look = try_look(tried, now_ms);
    Some(match look.state {
        ShellPartStateV1::Running => return None,
        ShellPartStateV1::Done => ShellPartsTryV1 {
            from: Some(ShellPartStateV1::Done),
            ..ShellPartsTryV1::start(tried.part, now_ms)
        },
        _ => ShellPartsTryV1 {
            from: Some(look.state),
            ..tried.going(ShellPartStateV1::Running, now_ms)
        },
    })
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "agent-handoff",
    group: ShellPartGroupV1::Runs,
    name: "引き継ぎ",
    role: "ゲスト内の Claude からホスト側の Claude へ、頼みと証拠を渡し、返りを受け取る。頼みがホストの側へ滑って渡り、作っている間だけ輪が回り、返りが印とともに戻る",
    status: ShellPartStatusV1::Done,
    states: &[
        ShellPartStateV1::Idle,
        ShellPartStateV1::Hover,
        ShellPartStateV1::Pressed,
        ShellPartStateV1::Running,
        ShellPartStateV1::Done,
        ShellPartStateV1::Failed,
        ShellPartStateV1::Disabled,
    ],
    size,
    draw,
    moving,
    play_ms: 2_400,
    try_size: |th| Some(size(th)),
    try_look,
    controls,
    press,
};
