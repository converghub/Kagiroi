//! integration-settings（つなぐ先の設定）: what one joined door may do,
//! one row an operation, each set to allow, ask, or refuse in a small
//! segmented choice whose mark slides to the setting. An operation that
//! may never go ahead without the person is locked and says so. Saved, the
//! tag lands its mark; a door that is cut off dims its rows.

use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, TOUCH_MS};
use super::super::super::paint::{self, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::base::badge::Tag;
use super::super::{
    Controls, PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::common;

const CHOICES: [&str; 3] = ["許す", "確かめる", "許さない"];
/// The operations: name, setting at first, and whether it is locked.
const OPS: [(&str, u16, bool); 5] = [
    ("状態と記録を読む", 0, false),
    ("ビルド・検査を頼む", 0, false),
    ("複製した VM で比べる", 1, false),
    ("新しい版を届ける", 1, true),
    ("ホストのファイルを消す", 2, true),
];

fn row_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 18)
}

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (
        scaled(th, 372),
        common::head_h(th) + row_h(th) * OPS.len() as i32 + common::foot_h(th) + scaled(th, 4),
    )
}

/// The setting of operation `at` in a sample whose value is `value`.
fn setting(value: u16, at: usize) -> u16 {
    let changed = (value >> (at * 2)) & 0b11;
    (OPS[at].1 + changed) % 3
}

fn segments(th: &ShellThemeV1, row: ShellRect) -> [ShellRect; 3] {
    let w = scaled(th, 56);
    let x0 = row.right() - w * 3 - scaled(th, 2);
    let h = row.h - scaled(th, 4);
    core::array::from_fn(|k| ShellRect {
        x: x0 + w * k as i32,
        y: row.y + scaled(th, 2),
        w,
        h,
    })
}

fn tag(th: &ShellThemeV1, state: ShellPartStateV1) -> Tag<'static> {
    let t = |words, color, mark| Tag { words, color, mark };
    match state {
        ShellPartStateV1::Done => t("保存した", th.ok, Some(kit::Mark::Check)),
        ShellPartStateV1::Disabled => t("切れている", th.ink_faint, None),
        _ => t("mcpfs · 16 MiB まで", th.ink_soft, None),
    }
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    kit::inside(surface, r, |surface, r| draw_in(surface, r, look));
}

fn draw_in(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let off = look.state == ShellPartStateV1::Disabled;
    let strength = if off { 0.5 } else { 1.0 };
    let now = tag(&th, look.state);
    let cy = common::head(
        surface,
        r,
        "kagiroi-host にできること",
        None,
        common::tag_w(&th, &now),
    );
    let before = look.from.map(|from| tag(&th, from));
    common::head_tag(surface, r, cy, look, &now, before.as_ref());
    let rh = row_h(&th);
    let top = r.y + common::head_h(&th);
    let value = if look.trying { look.value } else { 0 };
    let was = common::was(look);
    for (at, (name, _, locked)) in OPS.iter().enumerate() {
        let y = top + at as i32 * rh;
        let rcy = y + rh / 2;
        let row = ShellRect {
            x: r.x,
            y,
            w: r.w,
            h: rh,
        };
        let control = OPS[..at].iter().filter(|o| !o.2).count();
        if look.trying && !locked {
            let (lit, held) = common::touch(look, control as u8);
            common::row_wash(surface, row, lit, held);
        } else if look.state == ShellPartStateV1::Hover && at == 2 {
            common::row_wash(surface, row, look.out(0, TOUCH_MS), false);
        }
        let segs = segments(&th, row);
        let _ = common::text_fit(
            surface,
            r.x + scaled(&th, 4),
            th.text_top(rcy, 12),
            th.text(12, kit::faded(look.ground, th.ink, strength)),
            name,
            segs[0].x - r.x - scaled(&th, if *locked { 52 } else { 8 }),
        );
        if *locked {
            let _ = common::text_fit_right(
                surface,
                segs[0].x - scaled(&th, 8),
                th.text_top(rcy, 11),
                th.text(11, kit::faded(look.ground, th.ink_faint, strength)),
                "変えられない",
                scaled(&th, 64),
            );
        }
        // The segments, and the mark of the setting sliding to it.
        let now = setting(value, at);
        let from = was.map_or(now, |w| setting(w, at));
        let t = if from != now {
            look.value_out(MOVE_MS)
        } else {
            1.0
        };
        let mx = segs[from as usize].x as f32
            + (segs[now as usize].x - segs[from as usize].x) as f32 * t;
        let mark = ShellRect {
            x: libm::roundf(mx) as i32,
            ..segs[0]
        };
        paint::stroke_round_rect(
            surface,
            ShellRect {
                x: segs[0].x,
                w: segs[2].right() - segs[0].x,
                ..segs[0]
            },
            scaled(&th, 4),
            th.line,
            th.line_alpha.max(40),
        );
        let color = match now {
            0 => th.ok,
            1 => look.live,
            _ => th.attention,
        };
        paint::fill_round_rect(
            surface,
            mark,
            scaled(&th, 4),
            color,
            ((if *locked { 30.0 } else { 46.0 }) * strength) as u8,
        );
        for (k, seg) in segs.iter().enumerate() {
            let chosen = k as u16 == now;
            let _ = common::text_mid(
                surface,
                seg.x,
                th.text_top(seg.y + seg.h / 2, 11),
                th.text(
                    11,
                    kit::faded(
                        look.ground,
                        if chosen { th.ink } else { th.ink_faint },
                        strength,
                    ),
                ),
                CHOICES[k],
                seg.w,
            );
        }
    }
    let says = if off {
        "mcpfs の接続が切れている。つなぎ直すまで使えない"
    } else if look.state == ShellPartStateV1::Done && !look.trying {
        "保存した。次の呼び出しから効く"
    } else {
        "届ける・消すは本人の確認がいつも要る（決めた範囲の外）"
    };
    common::foot(
        surface,
        r,
        r.x,
        r.right(),
        None,
        says,
        th.text(11, th.ink_soft),
        1.0,
        look.ground,
    );
}

fn moving(look: &PartLook) -> bool {
    if look.trying {
        return look.value_within(MOVE_MS);
    }
    match look.state {
        ShellPartStateV1::Hover => look.within(TOUCH_MS),
        ShellPartStateV1::Done => look.within(MOVE_MS.max(kit::MARK_MS)),
        _ => false,
    }
}

fn controls(th: &ShellThemeV1, r: ShellRect, look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    if look.state == ShellPartStateV1::Disabled {
        return out;
    }
    let top = r.y + common::head_h(th);
    for (at, (_, _, locked)) in OPS.iter().enumerate() {
        if !locked {
            out.push(ShellRect {
                x: r.x,
                y: top + at as i32 * row_h(th),
                w: r.w,
                h: row_h(th),
            });
        }
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    let at = OPS
        .iter()
        .enumerate()
        .filter(|(_, o)| !o.2)
        .nth(usize::from(control))?
        .0;
    let shift = at * 2;
    let changed = ((tried.value >> shift) & 0b11) + 1;
    let value = (tried.value & !(0b11 << shift)) | ((changed % 3) << shift);
    Some(tried.valued(value, now_ms))
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "integration-settings",
    group: ShellPartGroupV1::Decisions,
    name: "つなぐ先の設定",
    role: "つないだ窓口（mcpfs の kagiroi-host）にできることを操作ごとに、許す・確かめる・許さないの区切りで設定する。印は選んだ所へ滑る。本人の確認がいつも要る操作は変えられないと書く。保存すると札に印",
    status: ShellPartStatusV1::Done,
    states: &[
        ShellPartStateV1::Idle,
        ShellPartStateV1::Hover,
        ShellPartStateV1::Done,
        ShellPartStateV1::Disabled,
    ],
    size,
    draw,
    moving,
    play_ms: MOVE_MS + kit::MARK_MS,
    try_size: |th| Some(size(th)),
    controls,
    press,
    ..PartV1::BASE
};
