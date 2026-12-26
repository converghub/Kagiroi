//! memory-panel（記憶の一覧）: what an agent keeps between sessions, one
//! row an entry: what kind it is (a decision, where to look, a lesson),
//! what it says and where it came from. Tabs pick a kind; the rows of the
//! kind come one after another. An entry just kept comes in at the top.
//! With memory off, the list stays but is dimmed and says so.

use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, TOUCH_MS};
use super::super::super::paint::{self, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::{
    Controls, PartLook, PartV1, REST, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::common;

const KINDS: [&str; 4] = ["すべて", "決めたこと", "参照先", "教訓"];
/// The entries: kind (1 to 3), what it says, where it came from.
const ENTRIES: [(usize, &str, &str); 6] = [
    (1, "決めた範囲の入れ替えは自動で進める", "決定 12-08"),
    (
        3,
        "文字の行はばねで動かさない（録画でちらつく）",
        "画面の録画 12-08",
    ),
    (1, "Cargo と QEMU は broker から起動する", "文書 12-05"),
    (2, "手順は docs/ops/runbooks にある", "文書 12-05"),
    (1, "画面の大きさを変えたら、写しの値も直す", "画面 12-05"),
    (2, "開発の決まりは AGENTS.md にある", "文書 12-06"),
];
/// The entry kept last, in the cell of `Done`.
const KEPT: usize = 0;

fn row_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 17)
}

const ROWS: usize = 4;

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (
        scaled(th, 372),
        scaled(th, 24) + row_h(th) * ROWS as i32 + common::foot_h(th) + scaled(th, 2),
    )
}

fn tab_rects(th: &ShellThemeV1, r: ShellRect) -> [ShellRect; 4] {
    let style = th.text(12, th.ink);
    let gap = scaled(th, 14);
    let mut x = r.x;
    core::array::from_fn(|at| {
        let w = paint::measure(KINDS[at], style) + scaled(th, 4);
        let rect = ShellRect {
            x,
            y: r.y,
            w,
            h: scaled(th, 22),
        };
        x += w + gap;
        rect
    })
}

/// The entries of kind `kind` (0: all), in order, up to `ROWS`; without
/// the one kept last when `fresh` is false.
fn listed(kind: usize, fresh: bool) -> ([usize; ROWS], usize) {
    let mut out = [0; ROWS];
    let mut n = 0;
    for (at, (k, _, _)) in ENTRIES.iter().enumerate() {
        if (kind == 0 || *k == kind) && (fresh || at != KEPT) && n < ROWS {
            out[n] = at;
            n += 1;
        }
    }
    (out, n)
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    kit::inside(surface, r, |surface, r| draw_in(surface, r, look));
}

fn draw_in(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let off = look.state == ShellPartStateV1::Disabled;
    let strength = if off { 0.5 } else { 1.0 };
    let kind = if look.trying {
        usize::from(look.value).min(3)
    } else {
        0
    };
    // The tabs, the one picked underlined.
    for (at, t) in tab_rects(&th, r).iter().enumerate() {
        let on = at == kind;
        let (lit, _) = if look.trying {
            common::touch(look, at as u8)
        } else {
            (0.0, false)
        };
        let ink = if on {
            th.ink
        } else {
            paint::mix(th.ink_faint, th.ink, lit)
        };
        let style = th.text(12, kit::faded(look.ground, ink, strength));
        let _ = paint::text(
            surface,
            t.x + scaled(&th, 2),
            th.text_top(t.y + scaled(&th, 9), 12),
            if on { style.semibold() } else { style },
            KINDS[at],
            t.w,
        );
        if on {
            paint::fill_rect(
                surface,
                ShellRect {
                    x: t.x,
                    y: t.bottom() - scaled(&th, 3),
                    w: t.w,
                    h: 2,
                },
                kit::faded(look.ground, look.live, strength),
            );
        }
    }
    let fresh = look.state == ShellPartStateV1::Done || look.trying;
    let (rows, n) = listed(kind, fresh);
    let rh = row_h(&th);
    let top = r.y + scaled(&th, 24);
    // Rows come one after another on a new tab; the entry just kept comes
    // in at the top.
    let since = if look.trying {
        if look.clock_ms == 0 {
            REST
        } else {
            look.value_since_ms
        }
    } else if look.state == ShellPartStateV1::Done && look.clock_ms != 0 {
        look.since_ms
    } else {
        REST
    };
    let kind_w = scaled(&th, 62);
    let source_w = scaled(&th, 98);
    for (i, at) in rows[..n].iter().enumerate() {
        let (k, words, source) = ENTRIES[*at];
        let (dy, s) = if look.trying || (*at == KEPT && look.state == ShellPartStateV1::Done) {
            let index = if look.trying { i } else { 0 };
            common::coming(&th, look, since, index)
        } else {
            (0, 1.0)
        };
        let y = top + i as i32 * rh + dy;
        let rcy = y + rh / 2;
        if look.state == ShellPartStateV1::Hover && i == 1 && !look.trying {
            common::row_wash(
                surface,
                ShellRect {
                    x: r.x,
                    y,
                    w: r.w,
                    h: rh,
                },
                look.out(0, TOUCH_MS),
                false,
            );
        }
        let s = s * strength;
        let kept = *at == KEPT && fresh;
        let kind_ink = if kept { th.ok } else { th.ink_faint };
        let _ = common::text_fit(
            surface,
            r.x + scaled(&th, 2),
            th.text_top(rcy, 11),
            th.text(11, kit::faded(look.ground, kind_ink, s)),
            if kept { "新しく覚えた" } else { KINDS[k] },
            kind_w - scaled(&th, 6),
        );
        let _ = common::text_fit(
            surface,
            r.x + kind_w,
            th.text_top(rcy, 12),
            th.text(12, kit::faded(look.ground, th.ink, s)),
            words,
            r.w - kind_w - source_w - scaled(&th, 8),
        );
        let _ = common::text_fit_right(
            surface,
            r.right(),
            th.text_top(rcy, 11),
            th.text(11, kit::faded(look.ground, th.ink_faint, s)),
            source,
            source_w,
        );
    }
    let says = if off {
        "記憶を使わない設定。一覧は読むだけ"
    } else if look.state == ShellPartStateV1::Done && !look.trying {
        "本人の決定を 1 件覚えた。出どころは決定の記録"
    } else {
        "出どころのない記憶は持たない。権限は記憶から決めない"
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
        return look.value_within(common::coming_ms(ROWS));
    }
    match look.state {
        ShellPartStateV1::Hover => look.within(TOUCH_MS),
        ShellPartStateV1::Done => look.within(common::coming_ms(1).max(MOVE_MS)),
        _ => false,
    }
}

fn controls(th: &ShellThemeV1, r: ShellRect, look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    if look.state == ShellPartStateV1::Disabled {
        return out;
    }
    for t in tab_rects(th, r) {
        out.push(t);
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    let value = u16::from(control);
    if tried.value == value {
        return None;
    }
    Some(tried.valued(value, now_ms))
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "memory-panel",
    group: ShellPartGroupV1::Decisions,
    name: "記憶の一覧",
    role: "エージェントが覚えていること（決めたこと・参照先・教訓）と出どころを一行ずつ並べる。種類のタブで絞ると行が順に現れ、新しく覚えた記憶は上から入る。記憶を使わない設定では淡くなる",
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
    play_ms: MOVE_MS + 200,
    try_size: |th| Some(size(th)),
    controls,
    press,
    ..PartV1::BASE
};
