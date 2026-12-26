//! project-card（レーンのカード）: one lane an agent works in: its name,
//! its branch, its head commit and base, who holds it and for how long,
//! and how its check stands. While the check runs a ring turns; when it
//! ends the tag lands its mark. A lane whose lease ran out is dimmed and
//! says so.

use super::super::super::layout::ShellRect;
use super::super::super::motion::MOVE_MS;
use super::super::super::paint::Surface;
use super::super::super::theme::ShellThemeV1;
use super::super::super::widgets::{self, ButtonLevel};
use super::super::base::badge::Tag;
use super::super::{
    Controls, PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::common::{self, Stand};

const NAME: &str = "parts-decisions";
const ROWS: [(&str, &str); 4] = [
    ("枝", "feature/parts-decisions"),
    ("先頭", "9ed73c5 判断の流れ・判断の繰り返し ほか"),
    ("基点", "99a5e08 基本の組の先頭"),
    ("持ち主", "部品の担当 · 残り 13 日"),
];
/// How long the sample's check takes.
const WORK_MS: u64 = 1_400;

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 360), scaled(th, 124))
}

fn tag(th: &ShellThemeV1, state: ShellPartStateV1) -> Tag<'static> {
    let t = |words, color, mark| Tag { words, color, mark };
    match state {
        ShellPartStateV1::Running => t("検査中", th.brand_low, None),
        ShellPartStateV1::Done => t("検査 5 段 ok", th.ok, Some(kit::Mark::Check)),
        ShellPartStateV1::Failed => t("整形で落ちた", th.attention, Some(kit::Mark::Cross)),
        ShellPartStateV1::Disabled => t("期限切れ", th.ink_faint, None),
        _ => t("作業中", th.ink_soft, None),
    }
}

fn button_rect(th: &ShellThemeV1, r: ShellRect, words: &str) -> ShellRect {
    let pad = scaled(th, 12);
    let w = widgets::button_width(th, words);
    ShellRect {
        x: r.right() - pad - w,
        y: r.bottom() - pad - common::button_h(th) + scaled(th, 4),
        w,
        h: common::button_h(th),
    }
}

fn words_of(state: ShellPartStateV1) -> &'static str {
    match state {
        ShellPartStateV1::Idle => "検査する",
        _ => "もう一度",
    }
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    kit::inside(surface, r, |surface, r| draw_in(surface, r, look));
}

fn draw_in(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    widgets::card(surface, r);
    let off = look.state == ShellPartStateV1::Disabled;
    let strength = if off { 0.5 } else { 1.0 };
    let pad = scaled(&th, 12);
    let inner = kit::grown(r, -pad);
    let now = tag(&th, look.state);
    let tw = common::tag_w(&th, &now);
    let running = look.state == ShellPartStateV1::Running;
    let ring = if running { scaled(&th, 16) } else { 0 };
    let cy = inner.y + scaled(&th, 8);
    let _ = common::text_fit(
        surface,
        inner.x,
        th.text_top(cy, 12),
        common::mono(&th, 12, kit::faded(th.card, th.ink, strength)).semibold(),
        NAME,
        inner.w - tw - ring - scaled(&th, 8),
    );
    let before = look.from.map(|from| tag(&th, from));
    let mut l = *look;
    l.ground = th.card;
    common::head_tag(surface, inner, cy, &l, &now, before.as_ref());
    if running {
        common::stand_mark(
            surface,
            (inner.right() - tw - ring / 2 - 2) as f32,
            cy as f32,
            scaled(&th, 11) as f32,
            Stand::At,
            look,
            1.0,
        );
    }
    let label_w = scaled(&th, 46);
    for (at, (label, value)) in ROWS.iter().enumerate() {
        let y = inner.y + scaled(&th, 24) + at as i32 * scaled(&th, 16);
        let _ = common::text_fit(
            surface,
            inner.x,
            th.text_top(y, 11),
            th.text(11, kit::faded(th.card, th.ink_faint, strength)),
            label,
            label_w,
        );
        let mono = at <= 2;
        let style = if mono {
            common::mono(&th, 11, kit::faded(th.card, th.ink_soft, strength))
        } else {
            th.text(11, kit::faded(th.card, th.ink_soft, strength))
        };
        let room = if look.trying && at == ROWS.len() - 1 && !running {
            button_rect(&th, r, words_of(look.state)).x - inner.x - label_w - scaled(&th, 8)
        } else {
            inner.w - label_w
        };
        let _ = common::text_fit(
            surface,
            inner.x + label_w,
            th.text_top(y, 11),
            style,
            value,
            room,
        );
    }
    if off {
        let _ = common::text_fit(
            surface,
            inner.x,
            th.text_top(inner.bottom() - scaled(&th, 4), 11),
            th.text(11, th.ink_soft),
            "リースが切れた。片付ける前に本人が確かめる",
            inner.w,
        );
    }
    if look.trying && !running {
        let words = words_of(look.state);
        let level = if look.state == ShellPartStateV1::Idle {
            ButtonLevel::Primary
        } else {
            ButtonLevel::Normal
        };
        common::button(surface, button_rect(&th, r, words), look, 0, words, level);
    }
}

fn moving(look: &PartLook) -> bool {
    match look.state {
        ShellPartStateV1::Running => look.moves(),
        // The expired tag fades in from the active lane's label.
        ShellPartStateV1::Disabled => look.within(MOVE_MS),
        ShellPartStateV1::Done | ShellPartStateV1::Failed => look.within(MOVE_MS.max(kit::MARK_MS)),
        _ => false,
    }
}

fn try_look(tried: &ShellPartsTryV1, now_ms: u64) -> PartLook {
    common::ending_look(tried, now_ms, WORK_MS, false)
}

fn controls(th: &ShellThemeV1, r: ShellRect, look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    if !matches!(
        look.state,
        ShellPartStateV1::Running | ShellPartStateV1::Disabled
    ) {
        out.push(button_rect(th, r, words_of(look.state)));
    }
    out
}

fn press(tried: &ShellPartsTryV1, _control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    let look = try_look(tried, now_ms);
    match look.state {
        ShellPartStateV1::Idle => Some(tried.going(ShellPartStateV1::Running, now_ms)),
        ShellPartStateV1::Running => None,
        _ => Some(ShellPartsTryV1::start(tried.part, now_ms)),
    }
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "project-card",
    group: ShellPartGroupV1::Decisions,
    name: "レーンのカード",
    role: "並行の作業場（レーン）を一枚で見せる。名前、枝、先頭と基点、持ち主と残りの期限、検査の結果を示す。検査中は輪が回り、終わると札に印。期限が切れたレーンは淡くなる",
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
    play_ms: MOVE_MS + kit::MARK_MS,
    try_size: |th| Some(size(th)),
    try_look,
    controls,
    press,
};
