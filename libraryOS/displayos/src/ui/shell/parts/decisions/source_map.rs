//! source-map（根拠の地図）: the sentences of an answer on the left and
//! the records they rest on on the right, a line from each sentence to its
//! record. A sentence with no record behind it gets no line, but a mark and
//! the words that say so. Checked, the lines draw themselves one after
//! another; picking a sentence lights its line and quotes the record.

use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, SHOW_MS, STAGGER_MS, TOUCH_MS};
use super::super::super::paint::Surface;
use super::super::super::theme::ShellThemeV1;
use super::super::base::badge::Tag;
use super::super::{
    Controls, PartLook, PartV1, REST, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::common::{self, Stand};

/// The sentences: what each says, the record it rests on (`None`: none)
/// and what the record says.
const SENTENCES: [(&str, Option<usize>, &str); 4] = [
    (
        "HTTPS は接続のあと止まっていた",
        Some(0),
        "調査の記録: Claude Code 自身の HTTPS が、接続のあと止まる",
    ),
    (
        "python は 401 まで通った",
        Some(1),
        "python の記録: 同じ slot の python は TLS と API の 401 まで通る",
    ),
    (
        "原因は ICMPv6 を読まないこと",
        Some(2),
        "b25cd1a: ICMPv6 の宛先到達不能で SYN の接続をすぐ失敗させる",
    ),
    (
        "IPv4 だけにすれば直る",
        None,
        "この文を支える記録はない。答えから外すか、確かめる",
    ),
];
const RECORDS: [&str; 3] = ["調査の記録", "python の記録", "b25cd1a"];

fn row_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 19)
}

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (
        scaled(th, 372),
        common::head_h(th)
            + row_h(th) * SENTENCES.len() as i32
            + common::foot_h(th)
            + scaled(th, 4),
    )
}

fn sentence_w(th: &ShellThemeV1) -> i32 {
    scaled(th, 196)
}

fn record_rect(th: &ShellThemeV1, r: ShellRect, at: usize) -> ShellRect {
    let w = scaled(th, 104);
    ShellRect {
        x: r.right() - w,
        y: r.y + common::head_h(th) + at as i32 * row_h(th) + scaled(th, 2),
        w,
        h: row_h(th) - scaled(th, 4),
    }
}

fn tag(th: &ShellThemeV1, state: ShellPartStateV1) -> Tag<'static> {
    let t = |words, color, mark| Tag { words, color, mark };
    match state {
        ShellPartStateV1::Done => t("4 文とも確かめた", th.ok, Some(kit::Mark::Check)),
        ShellPartStateV1::Failed => t("根拠なし 1 文", th.attention, Some(kit::Mark::Cross)),
        _ => t("照らし合わせ前", th.ink_soft, None),
    }
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    kit::inside(surface, r, |surface, r| draw_in(surface, r, look));
}

fn draw_in(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let state = if look.trying {
        ShellPartStateV1::Failed
    } else {
        look.state
    };
    let now = tag(&th, state);
    let cy = common::head(surface, r, "答えの文と根拠", None, common::tag_w(&th, &now));
    let before = look.from.map(|from| tag(&th, from));
    common::head_tag(surface, r, cy, look, &now, before.as_ref());
    let checked = matches!(state, ShellPartStateV1::Done | ShellPartStateV1::Failed);
    let flagged = state == ShellPartStateV1::Failed;
    let since = if look.trying || look.clock_ms == 0 {
        REST
    } else {
        look.since_ms
    };
    let picked = (look.trying && look.value > 0).then(|| usize::from(look.value - 1));
    let t = common::value_t(look);
    let rh = row_h(&th);
    let top = r.y + common::head_h(&th);
    let sw = sentence_w(&th);
    for (k, (words, record, _)) in SENTENCES.iter().enumerate() {
        let y = top + k as i32 * rh;
        let rcy = y + rh / 2;
        let row = ShellRect {
            x: r.x,
            y,
            w: sw,
            h: rh,
        };
        if look.trying {
            let (lit, held) = common::touch(look, k as u8);
            common::row_wash(
                surface,
                row,
                lit.max(if picked == Some(k) { 0.8 } else { 0.0 }),
                held,
            );
        } else if look.state == ShellPartStateV1::Hover && k == 2 {
            common::row_wash(surface, row, look.out(0, TOUCH_MS), false);
        }
        let dim = picked.is_some_and(|p| p != k);
        let strength = if dim { 1.0 - 0.5 * t } else { 1.0 };
        let mark_w = scaled(&th, 14);
        if record.is_none() && checked {
            common::stand_mark(
                surface,
                (r.x + scaled(&th, 8)) as f32,
                rcy as f32,
                scaled(&th, 9) as f32,
                if flagged { Stand::Wrong } else { Stand::Out },
                look,
                // The sample to try shows its marks as they stand: nothing
                // lands in it when it is shown again.
                if look.trying {
                    1.0
                } else {
                    kit::mark_drawn(look)
                },
            );
        }
        let ink = if record.is_none() && flagged {
            th.attention
        } else {
            th.ink
        };
        let _ = common::text_fit(
            surface,
            r.x + mark_w + scaled(&th, 2),
            th.text_top(rcy, 12),
            th.text(12, kit::faded(look.ground, ink, strength)),
            words,
            sw - mark_w - scaled(&th, 4),
        );
        // The line to its record, drawn when checked.
        if let Some(rec) = record {
            if checked {
                let progress = if since == REST {
                    1.0
                } else {
                    super::super::super::motion::ease_out(super::super::motion::stagger::stagger(
                        since,
                        k,
                        STAGGER_MS * 2,
                        SHOW_MS,
                    ))
                };
                let to = common::side(record_rect(&th, r, *rec), false);
                let from = (r.x as f32 + sw as f32 + 4.0, rcy as f32);
                let lit = picked == Some(k);
                let (color, alpha) = if lit {
                    (look.live, 230)
                } else {
                    let (c, a) = common::rest_line(&th);
                    (c, (f32::from(a.saturating_mul(2)) * strength) as u8)
                };
                common::elbow(
                    surface,
                    from,
                    to,
                    progress,
                    if lit { 2.0 } else { 1.2 },
                    color,
                    alpha,
                );
            }
        } else if checked {
            let x = r.x + sw + scaled(&th, 10);
            let _ = common::text_fit(
                surface,
                x,
                th.text_top(rcy, 11),
                th.text(11, if flagged { th.attention } else { th.ink_faint }),
                "根拠なし",
                record_rect(&th, r, 0).x - x - scaled(&th, 4),
            );
        }
    }
    for (k, name) in RECORDS.iter().enumerate() {
        let lit = picked.is_some_and(|p| SENTENCES[p].1 == Some(k));
        let edge = if lit {
            (look.live, 220)
        } else {
            common::rest_line(&th)
        };
        common::node(surface, record_rect(&th, r, k), name, th.ink_soft, edge, 0);
    }
    let say = |v: u16| -> &'static str {
        if v > 0 {
            SENTENCES[usize::from(v - 1).min(SENTENCES.len() - 1)].2
        } else {
            match state {
                ShellPartStateV1::Done => "4 文のうち 3 文に記録がある",
                ShellPartStateV1::Failed => "「IPv4 だけにすれば直る」を支える記録がない",
                _ => "答えの文ごとに、もとの記録を探す",
            }
        }
    };
    let value = if look.trying { look.value } else { 0 };
    common::foot(
        surface,
        r,
        r.x,
        r.right(),
        common::was(look).map(say),
        say(value),
        th.text(11, th.ink_soft),
        t,
        look.ground,
    );
}

fn moving(look: &PartLook) -> bool {
    if look.trying {
        return look.value_within(MOVE_MS);
    }
    match look.state {
        ShellPartStateV1::Hover => look.within(TOUCH_MS),
        ShellPartStateV1::Done | ShellPartStateV1::Failed => {
            look.within(STAGGER_MS * 2 * 3 + SHOW_MS)
        }
        _ => false,
    }
}

fn controls(th: &ShellThemeV1, r: ShellRect, _look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    let top = r.y + common::head_h(th);
    for k in 0..SENTENCES.len() as i32 {
        out.push(ShellRect {
            x: r.x,
            y: top + k * row_h(th),
            w: sentence_w(th),
            h: row_h(th),
        });
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    let value = u16::from(control) + 1;
    Some(tried.valued(if tried.value == value { 0 } else { value }, now_ms))
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "source-map",
    group: ShellPartGroupV1::Decisions,
    name: "根拠の地図",
    role: "答えの文を左、もとの記録を右に並べ、文から記録へ線で結ぶ。記録のない文には線を引かず、印と「根拠なし」を出す。照らし合わせると線が順に引かれ、文を選ぶとその線が明るくなり記録の言葉が出る",
    status: ShellPartStatusV1::Done,
    states: &[
        ShellPartStateV1::Idle,
        ShellPartStateV1::Hover,
        ShellPartStateV1::Done,
        ShellPartStateV1::Failed,
    ],
    size,
    draw,
    moving,
    play_ms: STAGGER_MS * 6 + SHOW_MS + kit::MARK_MS,
    try_size: |th| Some(size(th)),
    controls,
    press,
    ..PartV1::BASE
};
