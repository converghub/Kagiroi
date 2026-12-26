//! decision-table（判断の表）: ways to do one thing against what matters,
//! one way a row: a check where a way meets a condition, a dash where it
//! half does, a cross where it does not — shapes, not colors alone — and
//! what was decided in the last column. When the decision is made a band
//! lands on the way chosen. Two tables of the day's decisions; picking a
//! way says why it stands as it does.

use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, TOUCH_MS};
use super::super::super::paint::{self, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::{
    Controls, PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::common::{self, Stand};

/// How a way meets a condition.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in super::super) enum Meets {
    Yes,
    Partly,
    No,
}

/// One table: what was to be decided, the conditions, and each way with
/// how it meets them, what was decided of it and why.
#[derive(Clone, Copy, Debug)]
pub(in super::super) struct Table<'a> {
    pub tab: &'a str,
    pub conditions: [&'a str; 3],
    pub ways: [(&'a str, [Meets; 3], &'a str, &'a str); 3],
    pub chosen: usize,
}

const TABLES: [Table<'static>; 2] = [
    Table {
        tab: "置き場をゲストに渡す形",
        conditions: ["線を足さない", "手間が小さい", "持ち主は同じ"],
        ways: [
            (
                "(a) ディスクの範囲",
                [Meets::Yes, Meets::Yes, Meets::Yes],
                "決定",
                "今のデスクトップのディスクに範囲を置く。線を足さない",
            ),
            (
                "(b) 線を共有",
                [Meets::Partly, Meets::Partly, Meets::Yes],
                "次の案",
                "StorageOS のディスクどうしで線を共有。(a) がだめなとき",
            ),
            (
                "(c) MSI-X",
                [Meets::No, Meets::No, Meets::Yes],
                "後",
                "割り込みの仕組みから作る。今はしない",
            ),
        ],
        chosen: 0,
    },
    Table {
        tab: "認証の保存",
        conditions: ["再起動で残る", "ABI のまま", "取り合いなし"],
        ways: [
            (
                "A ワークスペース",
                [Meets::Yes, Meets::Yes, Meets::No],
                "決定",
                "~/.claude が /home/claude に残る。ワークスペースは 1 つだけ",
            ),
            (
                "B 持ち主のファイル",
                [Meets::Yes, Meets::No, Meets::Yes],
                "見送り",
                "DisplayOS が資格情報を保存する。abi の変更が要る",
            ),
            (
                "C 設定の場所だけ",
                [Meets::No, Meets::Yes, Meets::Yes],
                "見送り",
                "永続の /home がワークスペースの外から見えず、残らない",
            ),
        ],
        chosen: 0,
    },
];

fn row_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 19)
}

fn tabs_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 22)
}

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (
        scaled(th, 380),
        tabs_h(th) + scaled(th, 18) + row_h(th) * 3 + scaled(th, 22),
    )
}

/// The columns: where the ways' names end, where each condition's middle
/// is, and where the decision starts.
fn columns(th: &ShellThemeV1, r: ShellRect) -> (i32, [i32; 3], i32) {
    let name_w = scaled(th, 124);
    let col = scaled(th, 68);
    let x0 = r.x + name_w;
    (
        x0,
        core::array::from_fn(|at| x0 + col * at as i32 + col / 2),
        x0 + col * 3 + scaled(th, 6),
    )
}

/// The table shown, and the way picked (`None`: the way decided).
fn shown(look: &PartLook) -> (usize, Option<usize>) {
    if look.trying {
        let tab = usize::from(look.value / 4).min(1);
        let row = look.value % 4;
        (tab, (row > 0).then(|| usize::from(row - 1)))
    } else {
        (0, None)
    }
}

fn tab_rects(th: &ShellThemeV1, r: ShellRect) -> [ShellRect; 2] {
    let style = th.text(12, th.ink);
    let gap = scaled(th, 16);
    let mut x = r.x;
    core::array::from_fn(|at| {
        let w = paint::measure(TABLES[at].tab, style) + scaled(th, 4);
        let rect = ShellRect {
            x,
            y: r.y,
            w,
            h: tabs_h(th),
        };
        x += w + gap;
        rect
    })
}

fn rows_y(th: &ShellThemeV1, r: ShellRect) -> i32 {
    r.y + tabs_h(th) + scaled(th, 18)
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    kit::inside(surface, r, |surface, r| draw_in(surface, r, look));
}

fn draw_in(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let disabled = look.state == ShellPartStateV1::Disabled;
    let strength = if disabled { 0.55 } else { 1.0 };
    let (tab, picked) = shown(look);
    let table = &TABLES[tab];
    // The tabs, the one shown underlined.
    for (at, t) in tab_rects(&th, r).iter().enumerate() {
        let on = at == tab;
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
        let style = if on { style.semibold() } else { style };
        let _ = paint::text(
            surface,
            t.x + scaled(&th, 2),
            th.text_top(t.y + scaled(&th, 9), 12),
            style,
            TABLES[at].tab,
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
    let (x0, cols, decision_x) = columns(&th, r);
    // The conditions over their columns.
    let hy = r.y + tabs_h(&th) + scaled(&th, 9);
    let col = cols[1] - cols[0];
    for (at, c) in table.conditions.iter().enumerate() {
        let _ = common::text_mid(
            surface,
            cols[at] - col / 2,
            th.text_top(hy, 11),
            th.text(11, th.ink_faint),
            c,
            col - scaled(&th, 2),
        );
    }
    let _ = paint::text(
        surface,
        decision_x,
        th.text_top(hy, 11),
        th.text(11, th.ink_faint),
        "決めたこと",
        r.right() - decision_x,
    );
    let rh = row_h(&th);
    let top = rows_y(&th, r);
    // The band on the way decided (or picked).
    let decided = matches!(
        look.state,
        ShellPartStateV1::Done | ShellPartStateV1::Disabled
    ) || look.trying;
    if decided {
        let at = if look.trying {
            common::spring_at(look, table.chosen as f32, ROW_UNIT_PX)
        } else {
            table.chosen as f32
        };
        let land = if look.trying {
            1.0
        } else {
            look.out(0, MOVE_MS)
        };
        common::band(
            surface,
            ShellRect {
                x: r.x,
                y: top,
                w: r.w,
                h: rh * 3,
            },
            at * rh as f32,
            rh as f32,
            true,
            look.live,
            (24.0 * land * strength) as u8,
        );
    }
    for (at, (name, meets, decision, _)) in table.ways.iter().enumerate() {
        let y = top + at as i32 * rh;
        let cy = y + rh / 2;
        if look.state == ShellPartStateV1::Hover && at == 1 {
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
        } else if look.trying {
            let (lit, held) = common::touch(look, 2 + at as u8);
            common::row_wash(
                surface,
                ShellRect {
                    x: r.x,
                    y,
                    w: r.w,
                    h: rh,
                },
                lit,
                held,
            );
        }
        let is_chosen = decided && at == table.chosen;
        let style = th.text(12, kit::faded(look.ground, th.ink, strength));
        let style = if is_chosen { style.semibold() } else { style };
        let _ = common::text_fit(
            surface,
            r.x + scaled(&th, 6),
            th.text_top(cy, 12),
            style,
            name,
            x0 - r.x - scaled(&th, 12),
        );
        let size = scaled(&th, 10) as f32;
        for (c, m) in meets.iter().enumerate() {
            let cx = cols[c] as f32;
            match m {
                Meets::Yes => {
                    common::stand_mark(surface, cx, cy as f32, size, Stand::Ok, look, 1.0)
                }
                Meets::No => {
                    common::stand_mark(surface, cx, cy as f32, size, Stand::Wrong, look, 1.0)
                }
                Meets::Partly => {
                    paint::line(
                        surface,
                        (cx - size * 0.35, cy as f32),
                        (cx + size * 0.35, cy as f32),
                        1.6,
                        th.ink_soft,
                        230,
                    );
                }
            }
        }
        // What was decided of it, once it was.
        if decided || look.state == ShellPartStateV1::Idle {
            let (words, ink) = if decided {
                (*decision, if is_chosen { th.ok } else { th.ink_soft })
            } else {
                ("—", th.ink_faint)
            };
            let t = if decided && !look.trying {
                look.out(0, MOVE_MS)
            } else {
                1.0
            };
            let mut x = decision_x;
            if is_chosen {
                common::stand_mark(
                    surface,
                    (x as f32) + size / 2.0,
                    cy as f32,
                    size,
                    Stand::Ok,
                    look,
                    if look.trying {
                        1.0
                    } else {
                        kit::mark_drawn(look)
                    },
                );
                x += scaled(&th, 14);
            }
            let _ = common::text_fit(
                surface,
                x,
                th.text_top(cy, 12),
                th.text(12, kit::faded(look.ground, ink, t * strength)),
                words,
                r.right() - x,
            );
        }
    }
    // Why: of the way picked, or what is still to decide.
    let ly = r.bottom() - scaled(&th, 9);
    let say = |tab: usize, row: Option<usize>| -> &'static str {
        match row {
            Some(row) => TABLES[tab].ways[row].3,
            None if decided => TABLES[tab].ways[TABLES[tab].chosen].3,
            None => "まだ決めていない。3 つの案を比べている",
        }
    };
    let new = say(tab, picked);
    let old = common::was(look).map(|w| {
        let row = w % 4;
        say(
            usize::from(w / 4).min(1),
            (row > 0).then(|| usize::from(row - 1)),
        )
    });
    common::swap_words(
        surface,
        ShellRect {
            x: r.x,
            y: ly - scaled(&th, 9),
            w: r.w,
            h: scaled(&th, 18),
        },
        r.x + scaled(&th, 6),
        th.text_top(ly, 11),
        old,
        new,
        th.text(11, kit::faded(look.ground, th.ink_soft, strength)),
        common::value_t(look),
        look.ground,
    );
}

fn moving(look: &PartLook) -> bool {
    if look.trying {
        return look.value_within(MOVE_MS) || common::spring_moving(look, ROW_UNIT_PX);
    }
    match look.state {
        ShellPartStateV1::Hover => look.within(TOUCH_MS),
        ShellPartStateV1::Done => look.within(MOVE_MS.max(kit::MARK_MS)),
        _ => false,
    }
}

fn controls(th: &ShellThemeV1, r: ShellRect, _look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    for t in tab_rects(th, r) {
        out.push(t);
    }
    let top = rows_y(th, r);
    for at in 0..3 {
        out.push(ShellRect {
            x: r.x,
            y: top + at * row_h(th),
            w: r.w,
            h: row_h(th),
        });
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    let tab = tried.value / 4;
    let row = tried.value % 4;
    if control < 2 {
        let to = u16::from(control);
        if to == tab {
            return None;
        }
        // Another table: its band starts at the way it decided.
        let chosen = TABLES[usize::from(to)].chosen as f32;
        let spring = super::super::motion::spring::Spring::at_rest(chosen);
        let spring = super::super::motion::spring::Spring {
            at_ms: now_ms.max(1),
            ..spring
        };
        return Some(tried.valued(to * 4, now_ms).with_spring(spring));
    }
    let pick = u16::from(control - 2) + 1;
    if pick == row {
        return None;
    }
    let from = if row == 0 {
        TABLES[usize::from(tab).min(1)].chosen as f32
    } else {
        f32::from(row - 1)
    };
    let spring = common::spring_to(tried, from, f32::from(pick - 1), now_ms);
    Some(tried.valued(tab * 4 + pick, now_ms).with_spring(spring))
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "decision-table",
    group: ShellPartGroupV1::Decisions,
    name: "判断の表",
    role: "案を行、条件を列にして、満たす・半ば・満たさないをチェック・横線・バツの形で示し、決めたことを最後の列に書く。決めると帯がその案に降りる。案を選ぶと理由が出る",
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

/// The pixels a unit of the sample's spring is drawn as: it rests by them.
const ROW_UNIT_PX: f32 = 19.0;
