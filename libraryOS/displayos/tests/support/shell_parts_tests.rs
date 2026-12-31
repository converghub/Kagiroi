//! Host tests of the parts (`src/ui/shell/parts`): the checklist and its
//! table (`PARTS.md`), the contract every part keeps whatever group made it
//! (drawn inside its rectangle in every state, look and moment; still once
//! its change is over; its controls inside it), and the parts view (opened
//! by the command and the palette, drawn again cell by cell, answering the
//! pointer and the keys). Included by `shell_workbench_tests.rs`, whose
//! helpers they use. They run the production renderer on plain buffers;
//! they are not a guest scanout or input witness.
//!
//! A group's own checks go in `parts/<group>_tests.rs`, which each group
//! writes alone.

use super::shell::{
    self, ShellHitV1, ShellPartGroupV1, ShellPartProbeV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsKeyV1, ShellPartsTryV1, ShellPartsV1, ShellRect, ShellThemePresetV1, ShellThemeV1,
    ShellUiV1, ShellViewV1,
};
use super::{MEASURING, SIZES, layout, layout_with, render, sample_snapshot};

#[path = "parts/base_tests.rs"]
mod base_tests;
#[path = "parts/charts_tests.rs"]
mod charts_tests;
#[path = "parts/chat_tests.rs"]
mod chat_tests;
#[path = "parts/decisions_tests.rs"]
mod decisions_tests;
#[path = "parts/effects_tests.rs"]
mod effects_tests;
#[path = "parts/graphs_tests.rs"]
mod graphs_tests;
#[path = "parts/overlay_tests.rs"]
mod overlay_tests;
#[path = "parts/runs_tests.rs"]
mod runs_tests;

/// A color no part draws: what is left of it was not touched.
const UNTOUCHED: u32 = 0xFF12_3457;
/// Room around a part on its test surface.
const MARGIN: i32 = 24;

/// The place among all parts of the part `id`.
pub(super) fn index_of(id: &str) -> usize {
    shell::shell_parts_registered()
        .iter()
        .position(|part| part.id == id)
        .unwrap_or_else(|| panic!("{id} is not registered"))
}

/// A probe of `state`, `since_ms` into it on a running clock; `None` for
/// the final look with motion off.
pub(super) fn probe(state: ShellPartStateV1, since_ms: Option<u64>) -> ShellPartProbeV1 {
    ShellPartProbeV1 {
        state,
        since_ms: since_ms.unwrap_or(0),
        clock_ms: since_ms.map_or(0, |since| 50_000 + since),
        tried: None,
    }
}

/// A probe of the sample to try as `tried` left it, at `clock_ms`.
pub(super) fn trying(tried: ShellPartsTryV1, clock_ms: u64) -> ShellPartProbeV1 {
    ShellPartProbeV1 {
        state: tried.state,
        since_ms: 0,
        clock_ms,
        tried: Some(tried),
    }
}

/// Moments a state is looked at: the start of its change, through it, and
/// long after.
const MOMENTS: [u64; 15] = [
    0, 8, 40, 90, 120, 180, 260, 340, 520, 800, 1_200, 1_700, 2_700, 4_200, 7_300,
];

/// Every way the sample to try of part `index` is looked at: as it starts,
/// and after each of its controls is pressed once and twice, at moments
/// through what follows.
fn try_probes(th: &ShellThemeV1, index: usize) -> Vec<ShellPartProbeV1> {
    let mut out = Vec::new();
    let Some((w, h)) = shell::shell_part_size(th, index, true) else {
        return out;
    };
    let r = ShellRect { x: 0, y: 0, w, h };
    let start = ShellPartsTryV1::start(index as u16, 1_000);
    for at in [0, 1_000, 1_200, 3_000, 9_000] {
        out.push(trying(start, at));
    }
    for control in 0..32u8 {
        let mut tried = start;
        for press in 0..2u64 {
            let at = 2_000 + press * 2_500;
            let controls = shell::shell_part_controls(th, index, r, &trying(tried, at));
            if usize::from(control) >= controls.len() {
                break;
            }
            let Some(next) = shell::shell_part_press(index, &tried, control, at) else {
                break;
            };
            tried = next;
            for later in MOMENTS {
                out.push(trying(tried, at + later));
            }
            out.push(trying(tried, 0));
        }
    }
    out
}

/// Draws part `index` alone on a surface with room round it; returns the
/// surface, its width and where the part is.
fn drawn(
    th: ShellThemeV1,
    index: usize,
    try_it: bool,
    probe: &ShellPartProbeV1,
) -> (Vec<u32>, usize, ShellRect) {
    let (w, h, r) = part_surface(&th, index, try_it);
    let mut buf = vec![UNTOUCHED; w * h];
    shell::shell_part_draw(&mut buf, w, h, th, index, r, probe, th.tile);
    (buf, w, r)
}

fn part_surface(th: &ShellThemeV1, index: usize, try_it: bool) -> (usize, usize, ShellRect) {
    let (pw, ph) = shell::shell_part_size(th, index, try_it).unwrap();
    let (w, h) = ((pw + MARGIN * 2) as usize, (ph + MARGIN * 2) as usize);
    let r = ShellRect {
        x: MARGIN,
        y: MARGIN,
        w: pw,
        h: ph,
    };
    (w, h, r)
}

// Compare exact slices first. On the normal equal path there is no
// per-pixel coordinate calculation and no diagnostic search.
fn first_different(a: &[u32], b: &[u32]) -> Option<usize> {
    if a == b {
        return None;
    }
    assert_eq!(a.len(), b.len());
    a.iter().zip(b).position(|(x, y)| x != y)
}

fn different_inside(buf: &[u32], other: &[u32], w: usize, r: ShellRect) -> Option<usize> {
    assert_eq!(buf.len(), other.len());
    assert_eq!(buf.len() % w, 0);
    let h = buf.len() / w;
    let x = r.x.clamp(0, w as i32) as usize;
    let end = r.right().clamp(0, w as i32) as usize;
    if x >= end {
        return None;
    }
    for y in (r.y.max(0) as usize)..(r.bottom().clamp(0, h as i32) as usize) {
        let i = y * w + x;
        let j = y * w + end;
        if let Some(offset) = first_different(&buf[i..j], &other[i..j]) {
            return Some(i + offset);
        }
    }
    None
}

fn outside_touched(buf: &[u32], blank: &[u32], w: usize, r: ShellRect) -> Option<(usize, usize)> {
    assert_eq!(buf.len(), blank.len());
    assert_eq!(buf.len() % w, 0);
    assert!(r.x >= 0 && r.y >= 0 && r.w >= 0 && r.h >= 0);
    let (x1, x2) = (r.x as usize, r.right() as usize);
    let (y1, y2) = (r.y as usize, r.bottom() as usize);
    assert!(x2 <= w && y2 <= buf.len() / w);
    let mut start = 0;
    for y in y1..y2 {
        // One span covers the previous right margin and this left margin.
        let end = y * w + x1;
        if let Some(i) = first_different(&buf[start..end], &blank[start..end]) {
            return Some(((start + i) % w, (start + i) / w));
        }
        start = y * w + x2;
    }
    first_different(&buf[start..], &blank[start..]).map(|i| ((start + i) % w, (start + i) / w))
}

#[test]
fn row_comparison_finds_every_boundary_pixel_and_the_first_mismatch() {
    let (w, h) = (13, 9);
    let blank = vec![UNTOUCHED; w * h];
    for r in [
        ShellRect {
            x: 2,
            y: 1,
            w: 7,
            h: 6,
        },
        ShellRect {
            x: 0,
            y: 0,
            w: w as i32,
            h: h as i32,
        },
        ShellRect::EMPTY,
    ] {
        let mut buf = blank.clone();
        for at in 0..w * h {
            let p = (at % w, at / w);
            buf[at] ^= 1;
            let inside = r.contains(p.0 as i32, p.1 as i32);
            assert_eq!(outside_touched(&buf, &blank, w, r), (!inside).then_some(p));
            assert_eq!(different_inside(&buf, &blank, w, r), inside.then_some(at));
            buf[at] ^= 1;
        }
        assert_eq!(outside_touched(&buf, &blank, w, r), None);
        assert_eq!(different_inside(&buf, &blank, w, r), None);
    }
    // Clipping must not move the first mismatch to an adjacent row.
    let crop = ShellRect {
        x: -2,
        y: -1,
        w: 8,
        h: 6,
    };
    let mut changed = blank.clone();
    changed[7] = 1;
    changed[w + 4] = 2;
    assert_eq!(different_inside(&changed, &blank, w, crop), Some(w + 4));
    let mut changed = blank.clone();
    changed[3] = 0;
    changed[21] = 1;
    assert_eq!(first_different(&changed, &blank), Some(3));
}

#[test]
fn the_checklist_has_its_186_names_in_their_groups() {
    let list = shell::shell_parts_checklist();
    assert_eq!(list.len(), 186);
    let count = |group: ShellPartGroupV1| list.iter().filter(|(_, g)| *g == group).count();
    assert_eq!(
        ShellPartGroupV1::ALL.map(count),
        [26, 22, 21, 24, 25, 25, 32, 11],
        "175 parts and 11 motions"
    );
    let mut ids: Vec<&str> = list.iter().map(|(id, _)| *id).collect();
    ids.sort_unstable();
    ids.dedup();
    assert_eq!(ids.len(), 186, "every name once");
}

#[test]
fn every_registered_part_is_one_of_the_checklist_in_its_group_and_order() {
    let list = shell::shell_parts_checklist();
    let parts = shell::shell_parts_registered();
    assert!(!parts.is_empty());
    let mut last: Option<(usize, usize)> = None;
    for part in &parts {
        let at = list
            .iter()
            .position(|(id, _)| *id == part.id)
            .unwrap_or_else(|| panic!("{} is not in the checklist", part.id));
        assert_eq!(list[at].1, part.group, "{} is in another group", part.id);
        // Group after group, and in the checklist's order within one.
        let key = (part.group.index(), at);
        if let Some(before) = last {
            assert!(key > before, "{} stands out of order", part.id);
        }
        last = Some(key);
        assert!(
            !part.name.is_empty() && !part.role.is_empty(),
            "{}",
            part.id
        );
        assert!(!part.states.is_empty(), "{} has no state", part.id);
        let places: Vec<usize> = part
            .states
            .iter()
            .map(|s| ShellPartStateV1::ALL.iter().position(|a| a == s).unwrap())
            .collect();
        assert!(
            places.windows(2).all(|pair| pair[0] < pair[1]),
            "{}: states once each, in order",
            part.id
        );
    }
}

/// The rows of `PARTS.md`: group heading, then id, name, role, state and
/// reason.
fn table() -> Vec<(String, [String; 5])> {
    let text = include_str!("../../src/ui/shell/parts/PARTS.md");
    let mut group = String::new();
    let mut rows = Vec::new();
    for line in text.lines() {
        if let Some(heading) = line.strip_prefix("## ") {
            group = heading.split('（').next().unwrap().trim().to_string();
            continue;
        }
        if !line.starts_with("| ") || line.starts_with("| id ") || line.starts_with("| ---") {
            continue;
        }
        let cells: Vec<String> = line
            .trim_matches('|')
            .split('|')
            .map(|cell| cell.trim().to_string())
            .collect();
        assert_eq!(cells.len(), 5, "a row of five cells: {line}");
        rows.push((group.clone(), core::array::from_fn(|i| cells[i].clone())));
    }
    rows
}

#[test]
fn the_table_of_parts_names_every_checklist_name_once_and_agrees_with_what_is_made() {
    let rows = table();
    let list = shell::shell_parts_checklist();
    assert_eq!(rows.len(), list.len(), "one row a name");
    let parts = shell::shell_parts_registered();
    for (id, group) in list {
        let found: Vec<_> = rows.iter().filter(|(_, row)| row[0] == *id).collect();
        assert_eq!(found.len(), 1, "{id} once in PARTS.md");
        let (heading, [_, name, role, state, why]) = found[0];
        assert_eq!(heading, group.name(), "{id} under its group");
        assert!(!name.is_empty(), "{id} has a Japanese name");
        assert!(
            ["未着手", "作成中", "完了", "入れない"].contains(&state.as_str()),
            "{id}: {state}"
        );
        match parts.iter().find(|part| part.id == *id) {
            Some(part) => {
                let made = match part.status {
                    ShellPartStatusV1::Done => "完了",
                    ShellPartStatusV1::Making => "作成中",
                };
                assert_eq!(state, made, "{id}: the table and the part");
                assert_eq!(name, part.name, "{id}: its name");
                assert_eq!(role, part.role, "{id}: its role");
            }
            None => {
                assert!(
                    state == "未着手" || state == "入れない",
                    "{id} is {state} but not registered"
                );
                if state == "入れない" {
                    assert!(!why.is_empty(), "{id}: why it is not taken in");
                } else {
                    assert!(!role.is_empty(), "{id}: what it does on Dawn");
                }
            }
        }
    }
}

/// Runs `check` for each of `all` on a few threads. The parts have nothing
/// to do with each other, and the longest test decides how long the whole
/// run takes.
fn side_by_side<T: Sync>(all: &[T], check: impl Fn(&T) + Sync) {
    let next = std::sync::atomic::AtomicUsize::new(0);
    std::thread::scope(|scope| {
        let work = || {
            while let Some(one) = all.get(next.fetch_add(1, std::sync::atomic::Ordering::Relaxed)) {
                check(one);
            }
        };
        let workers: Vec<_> = (0..4).map(|_| scope.spawn(work)).collect();
        for worker in workers {
            if let Err(why) = worker.join() {
                std::panic::resume_unwind(why);
            }
        }
    });
}

#[test]
fn every_part_draws_inside_its_rectangle_in_every_state_look_and_moment() {
    let registered = shell::shell_parts_registered();
    let parts = registered.iter().enumerate();
    let all: Vec<_> = parts
        .flat_map(|part| ShellThemePresetV1::ALL.map(|preset| (preset, part)))
        .collect();
    side_by_side(&all, |&(preset, (index, part))| {
        let th = preset.theme();
        {
            let mut probes: Vec<(bool, ShellPartProbeV1)> = Vec::new();
            for state in part.states {
                probes.push((false, probe(*state, None)));
                for since in MOMENTS {
                    probes.push((false, probe(*state, Some(since))));
                }
            }
            if shell::shell_part_size(&th, index, true).is_some() {
                probes.extend(try_probes(&th, index).into_iter().map(|p| (true, p)));
            }
            let mut blank = Vec::new();
            let mut buf = Vec::new();
            for (try_it, p) in probes {
                let (w, h, r) = part_surface(&th, index, try_it);
                blank.resize(w * h, UNTOUCHED);
                // Reset every pixel before every state, including all margins.
                buf.clone_from(&blank);
                shell::shell_part_draw(&mut buf, w, h, th, index, r, &p, th.tile);
                assert_eq!(
                    outside_touched(&buf, &blank, w, r),
                    None,
                    "{} ({preset:?}) drew outside its rectangle at {p:?}",
                    part.id
                );
                // At rest every state shows something: a part looks whole
                // when nothing moves.
                if p.clock_ms == 0 {
                    assert!(
                        buf.iter().any(|px| *px != UNTOUCHED),
                        "{} ({preset:?}) shows nothing at {p:?}",
                        part.id
                    );
                }
            }
        }
    });
}

#[test]
fn a_part_is_still_at_rest_and_only_its_work_moves_on_and_on() {
    for (index, part) in shell::shell_parts_registered().iter().enumerate() {
        for state in part.states {
            assert!(
                !shell::shell_part_moving(index, &probe(*state, None)),
                "{} moves with motion off in {state:?}",
                part.id
            );
            // A change is over in time; only work that goes on moves on.
            let late = probe(*state, Some(30_000));
            if *state != ShellPartStateV1::Running {
                assert!(
                    !shell::shell_part_moving(index, &late),
                    "{} still moves long after it came into {state:?}",
                    part.id
                );
            }
        }
        let start = ShellPartsTryV1::start(index as u16, 0);
        assert!(!shell::shell_part_moving(index, &trying(start, 0)));
    }
}

#[test]
fn the_controls_of_a_sample_lie_inside_it() {
    let th = ShellThemeV1::MIDNIGHT;
    for (index, part) in shell::shell_parts_registered().iter().enumerate() {
        let Some((w, h)) = shell::shell_part_size(&th, index, true) else {
            continue;
        };
        let r = ShellRect { x: 5, y: 7, w, h };
        for p in try_probes(&th, index) {
            for c in shell::shell_part_controls(&th, index, r, &p) {
                assert!(
                    !c.is_empty() && super::inside(r, c),
                    "{}: control {c:?} outside {r:?}",
                    part.id
                );
            }
        }
    }
}

// ---- the parts view -------------------------------------------------------------

/// The parts view in `l`, opened at `opened_ms` and stamped then.
pub(super) fn viewing_parts(
    l: shell::ShellLayoutV1,
    opened_ms: u64,
) -> (shell::ShellLayoutV1, shell::ShellSnapshotV1) {
    let mut snap = sample_snapshot();
    let mut ui = ShellUiV1::REST;
    ui.view = ShellViewV1::Parts;
    let ui = shell::shell_parts_opened(ui);
    let l = l.with_view(ShellViewV1::Parts);
    snap.ui = shell::shell_parts_stamped(Some(&l), ui, opened_ms);
    snap.anim_ms = opened_ms;
    (l, snap)
}

#[test]
fn the_parts_view_is_opened_by_the_command_and_the_palette_and_not_from_the_rail() {
    assert_eq!(ShellViewV1::from_name("parts"), Some(ShellViewV1::Parts));
    assert_eq!(ShellViewV1::Parts.name(), "parts");
    // The rail, and with it the desktop as it starts, has no new button.
    assert!(!ShellViewV1::ALL.contains(&ShellViewV1::Parts));
    let cfg = MEASURING;
    let entries = shell::shell_palette_entries(&cfg, &ShellUiV1::REST);
    let (action, title) = entries
        .iter()
        .find(|(action, _)| *action == shell::ShellActionV1::View(ShellViewV1::Parts))
        .expect("the palette offers the parts view");
    assert_eq!(title, "表示: 部品の一覧");
    let out = shell::shell_act(cfg, ShellUiV1::REST, *action);
    assert_eq!(out.ui.view, ShellViewV1::Parts);
    let parts = out.ui.parts.expect("the view's state is made");
    assert_eq!(parts.pending, Some(shell::ShellPartsPendingV1::Open));
    // The clock is taken when the state is put into effect.
    let stamped = shell::shell_parts_stamped(None, out.ui, 4_321);
    assert_eq!(stamped.ui_parts().played_ms, 4_321);
    assert_eq!(stamped.ui_parts().pending, None);
    // Another view drops it: opened again, it starts over.
    let back = shell::shell_act(
        cfg,
        stamped,
        shell::ShellActionV1::View(ShellViewV1::Terminal),
    );
    assert_eq!(back.ui.parts, None);
}

/// The parts view's state of `ui`.
trait PartsOf {
    fn ui_parts(&self) -> ShellPartsV1;
}

impl PartsOf for ShellUiV1 {
    fn ui_parts(&self) -> ShellPartsV1 {
        self.parts.expect("the parts view is shown")
    }
}

#[test]
fn the_parts_view_shows_its_cells_inside_the_work_area_in_every_size_and_look() {
    for (w, h) in SIZES {
        for preset in ShellThemePresetV1::ALL {
            let cfg = MEASURING.with_theme_kept(preset);
            let l = layout_with(w, h, &cfg, true).unwrap();
            let (l, snap) = viewing_parts(l, 10_000);
            let cells = shell::shell_parts_cells(&l, &snap);
            assert!(!cells.is_empty(), "{w}x{h} {preset:?} shows no part");
            for (at, (r, id, _)) in cells.iter().enumerate() {
                assert!(super::inside(l.main, *r), "{id} leaves the work area");
                for (other, _, _) in &cells[at + 1..] {
                    assert!(!r.intersects(*other), "{id} lies over another cell");
                }
            }
            // It is drawn without touching what is outside the work area.
            let with = render(&l, &snap);
            let without = render(&l, &{
                let mut s = snap;
                s.ui.parts = None;
                s
            });
            for (at, (a, b)) in with.iter().zip(&without).enumerate() {
                let (x, y) = ((at % w) as i32, (at / w) as i32);
                if a != b {
                    assert!(
                        l.main.contains(x, y),
                        "drawn outside the work area at {x},{y}"
                    );
                }
            }
        }
    }
}

/// `snap` with the row of the part `id` chosen by the keys, and shown.
pub(super) fn choosing(
    l: &shell::ShellLayoutV1,
    mut snap: shell::ShellSnapshotV1,
    id: &str,
) -> shell::ShellSnapshotV1 {
    let at = index_of(id) as u16;
    while snap.ui.ui_parts().chosen < at {
        snap.ui = shell::shell_parts_key(l, MEASURING, snap.ui, ShellPartsKeyV1::Down).ui;
    }
    snap
}

#[test]
fn a_frame_of_the_parts_view_drawn_cell_by_cell_is_the_full_render() {
    for (w, h) in [(1280, 720), (1920, 1080)] {
        let (l, snap) = viewing_parts(layout(w, h), 10_000);
        // The row of the thinking loader is the chosen one: its work goes on.
        let snap = choosing(&l, snap, "thinking-loader");
        let mut prev = snap;
        prev.anim_ms = 10_100;
        let mut frame = render(&l, &prev);
        let mut drawn_any = false;
        for t in [
            10_116, 10_133, 10_190, 10_260, 10_420, 10_700, 11_200, 12_900, 16_000, 25_000,
        ] {
            let mut next = prev;
            next.anim_ms = t;
            let before = frame.clone();
            let rects = shell::shell_redraw_parts(&mut frame, &l, &prev, &next);
            drawn_any |= !rects.is_empty();
            // The work area is the view's: elsewhere the motion clock moves
            // other parts of the shell, which their own regions draw.
            let full = render(&l, &next);
            if let Some(at) = different_inside(&frame, &full, w, l.main) {
                panic!(
                    "{w}x{h} at {t}: the cells differ from a full render at {},{}",
                    at % w,
                    at / w
                );
            }
            // Nothing outside the rectangles it gave was written.
            for (y, (after, prior)) in frame
                .chunks_exact(w)
                .zip(before.chunks_exact(w))
                .enumerate()
            {
                if after != prior {
                    for (x, (a, b)) in after.iter().zip(prior).enumerate() {
                        assert!(
                            a == b || rects.iter().any(|r| r.contains(x as i32, y as i32)),
                            "wrote {x},{y} outside"
                        );
                    }
                }
            }
            prev = next;
        }
        assert!(drawn_any, "something moved");
    }
}

/// Every part of `group` chosen in the parts view, the first control of its
/// sample to try pressed at `presses`: at each of `times` the frame drawn
/// again cell by cell from the one before is the full render. A part whose
/// `moving` says still while it looks different would leave a stale cell here.
pub(super) fn group_draws_again_at(group: ShellPartGroupV1, times: &[u64], presses: &[u64]) {
    let l0 = layout(1280, 720);
    let w = l0.w as usize;
    let mut view = [false; shell::SHELL_REGION_COUNT];
    view[shell::SHELL_REGION_VIEW] = true;
    let registered = shell::shell_parts_registered();
    let parts = registered.iter().enumerate();
    let own: Vec<_> = parts.filter(|(_, part)| part.group == group).collect();
    side_by_side(&own, |&(index, part)| {
        let (l, snap) = viewing_parts(l0, 10_000);
        let ground = super::base(&l);
        let mut prev = choosing(&l, snap, part.id);
        prev.anim_ms = 10_000;
        let mut frame = render(&l, &prev);
        let mut full = frame.clone();
        for &t in times {
            let mut next = prev;
            next.anim_ms = t;
            if presses.contains(&t) {
                // A press changes the view's state: the whole is drawn.
                let hit = ShellHitV1::PartsControl(index as u16, 0);
                let mut ui = next.ui;
                ui.pressed = hit;
                next.ui = shell::shell_release(MEASURING, ui, hit).ui;
                next.ui = shell::shell_parts_stamped(Some(&l), next.ui, t);
                frame = render(&l, &next);
                prev = next;
                continue;
            }
            let _ = shell::shell_redraw_parts(&mut frame, &l, &prev, &next);
            let _ = shell::shell_redraw_regions(&mut full, &ground, &l, &next, &view);
            if let Some(at) = different_inside(&frame, &full, w, l.main) {
                panic!(
                    "{} at {t}: a cell drawn again differs from the full render at {},{}",
                    part.id,
                    at % w,
                    at / w
                );
            }
            prev = next;
        }
    });
}

/// `group_draws_again_at` with two presses close together, as a quick hand
/// does.
pub(super) fn group_draws_again_after_quick_presses(group: ShellPartGroupV1) {
    group_draws_again_at(
        group,
        &[
            10_016, 10_130, 10_350, 11_000, 11_020, 11_090, 11_110, 11_330, 12_100, 13_600,
        ],
        &[11_000, 11_090],
    );
}

#[test]
fn the_parts_view_comes_to_rest_and_stays_still_with_motion_off() {
    let (l, snap) = viewing_parts(layout(1280, 720), 10_000);
    let mut now = snap;
    now.anim_ms = 10_050;
    assert!(
        shell::shell_parts_moving(&l, &now),
        "the samples play when the view opens"
    );
    // The chosen row is the badge, which does not go on by itself: long
    // after, nothing moves and nothing is drawn again.
    now.anim_ms = 60_000;
    assert!(!shell::shell_parts_moving(&l, &now));
    let mut later = now;
    later.anim_ms = 60_500;
    let mut frame = render(&l, &now);
    assert!(shell::shell_redraw_parts(&mut frame, &l, &now, &later).is_empty());
    // With motion off the clock stands at zero: nothing moves at all.
    let mut off = snap;
    off.anim_ms = 0;
    assert!(!shell::shell_parts_moving(&l, &off));
    let _ = render(&l, &off);
}

#[test]
fn the_pointer_shows_samples_again_and_presses_a_sample_to_try() {
    let (l, snap) = viewing_parts(layout(1920, 1080), 10_000);
    let cfg = MEASURING;
    // The button that shows every sample again.
    let r = shell::shell_parts_replay_rect(&l);
    assert!(!r.is_empty() && l.main.contains(r.x, r.y) && r.y < l.main.y + 60);
    let replay = (r.x + r.w / 2, r.y + r.h / 2);
    for (x, y) in [replay, (r.x, r.y), (r.right() - 1, r.bottom() - 1)] {
        assert_eq!(shell::shell_hit(&l, &snap, x, y), ShellHitV1::PartsReplay);
    }
    for (x, y) in [
        (r.x - 1, replay.1),
        (r.right(), replay.1),
        (replay.0, r.y - 1),
        (replay.0, r.bottom()),
    ] {
        assert_ne!(shell::shell_hit(&l, &snap, x, y), ShellHitV1::PartsReplay);
    }
    let mut ui = snap.ui;
    ui.pressed = ShellHitV1::PartsReplay;
    let out = shell::shell_release(cfg, ui, shell::shell_hit(&l, &snap, replay.0, replay.1));
    assert_eq!(
        out.ui.ui_parts().pending,
        Some(shell::ShellPartsPendingV1::ReplayAll)
    );
    assert_eq!(
        shell::shell_parts_stamped(Some(&l), out.ui, 20_000)
            .ui_parts()
            .played_ms,
        20_000
    );
    // The first control of the approval card's sample to try: it starts the
    // work, and the work ends by itself.
    let snap = choosing(&l, snap, "approval-card");
    let card = shell::shell_parts_try_cell(&l, &snap, "approval-card").expect("shown");
    let index = index_of("approval-card");
    let control = shell::shell_part_controls(
        &l.theme,
        index,
        card,
        &trying(ShellPartsTryV1::start(index as u16, 10_000), 10_000),
    )[0];
    let (x, y) = (control.x + control.w / 2, control.y + control.h / 2);
    let hit = shell::shell_hit(&l, &snap, x, y);
    assert_eq!(hit, ShellHitV1::PartsControl(index as u16, 0));
    let mut ui = snap.ui;
    ui.pressed = hit;
    let pressed =
        shell::shell_parts_stamped(Some(&l), shell::shell_release(cfg, ui, hit).ui, 12_000);
    let tried = pressed.ui_parts().tried.expect("the sample is being tried");
    assert_eq!(tried.state, ShellPartStateV1::Running);
    assert_eq!(
        shell::shell_part_try_state(index, &tried, 12_100),
        Some(ShellPartStateV1::Running)
    );
    assert_eq!(
        shell::shell_part_try_state(index, &tried, 14_000),
        Some(ShellPartStateV1::Done)
    );
    // The row that was pressed is the chosen one.
    let listed = shell::shell_parts_registered();
    assert_eq!(
        listed[pressed.ui_parts().chosen as usize].id,
        "approval-card"
    );
}

#[test]
fn the_keys_step_through_the_parts_and_groups_and_lead_back_to_the_terminal() {
    let (l, snap) = viewing_parts(layout(1280, 720), 10_000);
    let cfg = MEASURING;
    let count = shell::shell_parts_registered().len() as u16;
    let mut ui = snap.ui;
    for step in 1..count {
        ui = shell::shell_parts_key(&l, cfg, ui, ShellPartsKeyV1::Down).ui;
        let parts = ui.ui_parts();
        assert_eq!(parts.chosen, step);
        // The chosen row is shown whole.
        let mut shown = snap;
        shown.ui = ui;
        let id = shell::shell_parts_registered()[step as usize].id;
        assert!(
            shell::shell_parts_cells(&l, &shown)
                .iter()
                .any(|(_, at, _)| *at == id),
            "{id} is not shown when chosen"
        );
    }
    ui = shell::shell_parts_key(&l, cfg, ui, ShellPartsKeyV1::Down).ui;
    assert_eq!(ui.ui_parts().chosen, count - 1, "the last stays chosen");
    ui = shell::shell_parts_key(&l, cfg, ui, ShellPartsKeyV1::Home).ui;
    assert_eq!((ui.ui_parts().chosen, ui.ui_parts().scroll), (0, 0));
    // A page down moves the list and chooses the row at its top.
    let paged = shell::shell_parts_key(&l, cfg, ui, ShellPartsKeyV1::PageDown).ui;
    assert!(paged.ui_parts().scroll > 0 && paged.ui_parts().chosen > 0);
    // The groups, round.
    for group in 1..=8u8 {
        ui = shell::shell_parts_key(&l, cfg, ui, ShellPartsKeyV1::Right).ui;
        assert_eq!(ui.ui_parts().group, group);
    }
    ui = shell::shell_parts_key(&l, cfg, ui, ShellPartsKeyV1::Right).ui;
    assert_eq!(ui.ui_parts().group, 0);
    ui = shell::shell_parts_key(&l, cfg, ui, ShellPartsKeyV1::Left).ui;
    assert_eq!(ui.ui_parts().group, 8);
    // Space and R show samples again once the clock is known.
    ui = shell::shell_parts_key(&l, cfg, ui, ShellPartsKeyV1::ReplayAll).ui;
    assert_eq!(
        ui.ui_parts().pending,
        Some(shell::ShellPartsPendingV1::ReplayAll)
    );
    let out = shell::shell_parts_key(&l, cfg, ui, ShellPartsKeyV1::Esc);
    assert_eq!(out.ui.view, ShellViewV1::Terminal);
    assert_eq!(out.ui.parts, None);
    assert_eq!(out.focus, Some(shell::ShellFocusV1::Terminal));
}

#[test]
fn the_wheel_moves_the_rows_without_leaving_rows_empty_below() {
    let (l, snap) = viewing_parts(layout(1024, 768), 10_000);
    let down = shell::shell_parts_wheel(&l, snap.ui, -3);
    assert!(down.ui_parts().scroll > 0, "the rows move down the list");
    // Far past the end, however long the list grows: every part of the
    // checklist in rows is longer than 65,535 pixels.
    let far = shell::shell_parts_wheel(&l, snap.ui, -100_000);
    let last = shell::shell_parts_registered().len() - 1;
    let mut shown = snap;
    shown.ui = far;
    let last_id = shell::shell_parts_registered()[last].id;
    assert!(
        shell::shell_parts_cells(&l, &shown)
            .iter()
            .any(|(_, id, _)| *id == last_id),
        "the last part is still in view"
    );
    let up = shell::shell_parts_wheel(&l, far, 100_000);
    assert_eq!(up.ui_parts().scroll, 0);
}

#[test]
fn a_press_on_the_sample_to_try_plays_that_cell_alone() {
    let (l, snap) = viewing_parts(layout(1920, 1080), 10_000);
    let mut snap = choosing(&l, snap, "button");
    snap.ui = shell::shell_parts_stamped(Some(&l), snap.ui, 10_000);
    // Long after, nothing of the row moves.
    let id_cells = |snap: &shell::ShellSnapshotV1| -> Vec<(ShellRect, bool)> {
        shell::shell_parts_cells(&l, snap)
            .into_iter()
            .filter(|(_, id, _)| *id == "button")
            .map(|(r, _, moving)| (r, moving))
            .collect()
    };
    let mut later = snap;
    later.anim_ms = 20_000;
    assert!(id_cells(&later).iter().all(|(_, moving)| !moving));
    // Enter presses the sample: only its own cell plays.
    later.ui = shell::shell_parts_key(&l, MEASURING, later.ui, ShellPartsKeyV1::Enter).ui;
    later.ui = shell::shell_parts_stamped(Some(&l), later.ui, 20_000);
    later.anim_ms = 20_050;
    let try_cell = shell::shell_parts_try_cell(&l, &later, "button").expect("shown");
    let cells = id_cells(&later);
    let moving: Vec<_> = cells.iter().filter(|(_, moving)| *moving).collect();
    assert_eq!(moving.len(), 1, "only the cell pressed moves: {cells:?}");
    assert!(moving[0].0.contains(try_cell.x + 1, try_cell.y + 1));
    // Shown again, every cell of the row plays.
    later.ui = shell::shell_parts_key(&l, MEASURING, later.ui, ShellPartsKeyV1::Replay).ui;
    later.ui = shell::shell_parts_stamped(Some(&l), later.ui, 30_000);
    later.anim_ms = 30_050;
    assert!(
        id_cells(&later)
            .iter()
            .filter(|(_, moving)| *moving)
            .count()
            > 1
    );
}

#[test]
fn the_sample_of_a_text_field_takes_what_is_typed_japanese_and_a_paste() {
    let (l, snap) = viewing_parts(layout(1280, 720), 10_000);
    let cfg = MEASURING;
    let mut snap = choosing(&l, snap, "text-field");
    snap.ui = shell::shell_parts_stamped(Some(&l), snap.ui, 10_000);
    assert!(!shell::shell_parts_typing(&snap.ui));
    let key = |ui: ShellUiV1, key: ShellPartsKeyV1| shell::shell_parts_key(&l, cfg, ui, key).ui;
    // Enter on the field gives it the keyboard.
    let mut ui = key(snap.ui, ShellPartsKeyV1::Enter);
    ui = shell::shell_parts_stamped(Some(&l), ui, 11_000);
    assert!(shell::shell_parts_typing(&ui));
    let text = |ui: &ShellUiV1| {
        let tried = ui.ui_parts().tried.expect("the sample is tried");
        (tried.text.as_str().to_string(), tried.caret)
    };
    assert_eq!(text(&ui), ("kagi-sh".to_string(), 7));
    // Characters, Backspace, the caret's keys, a space and R are typed.
    for k in [
        ShellPartsKeyV1::Backspace,
        ShellPartsKeyV1::Backspace,
        ShellPartsKeyV1::Char('-'),
        ShellPartsKeyV1::Char(' '),
        ShellPartsKeyV1::Char('r'),
        ShellPartsKeyV1::Home,
        ShellPartsKeyV1::Delete,
        ShellPartsKeyV1::Char('作'),
        ShellPartsKeyV1::End,
    ] {
        ui = key(ui, k);
    }
    assert_eq!(text(&ui), ("作agi-- r".to_string(), 8));
    assert!(shell::shell_parts_typing(&ui), "typing goes on");
    // What is composed shows at the caret and is drawn.
    ui = shell::shell_parts_composed(ui, &['さ', 'ぎ'], true);
    assert_eq!(ui.ui_parts().preedit.as_str(), "さぎ");
    let mut shown = snap;
    shown.ui = ui;
    shown.anim_ms = 11_100;
    let with = render(&l, &shown);
    shown.ui = shell::shell_parts_composed(ui, &[], false);
    assert_ne!(with, render(&l, &shown), "the composed text is drawn");
    // A paste arrives as its characters; the text keeps to its room.
    for _ in 0..200 {
        ui = key(ui, ShellPartsKeyV1::Char('長'));
    }
    assert!(text(&ui).0.len() <= shell::ShellPartsTextV1::BYTES);
    // Esc stops typing and stays in the view; the next Esc leaves it.
    ui = key(ui, ShellPartsKeyV1::Esc);
    assert!(!shell::shell_parts_typing(&ui));
    assert_eq!(ui.view, ShellViewV1::Parts);
    assert!(ui.ui_parts().preedit.is_empty());
    // Tab, as an arrow up or down, stops typing and does what it does.
    ui = key(ui, ShellPartsKeyV1::Enter);
    ui = shell::shell_parts_stamped(Some(&l), ui, 12_000);
    assert!(shell::shell_parts_typing(&ui));
    ui = key(ui, ShellPartsKeyV1::Tab);
    ui = shell::shell_parts_stamped(Some(&l), ui, 12_100);
    assert!(!shell::shell_parts_typing(&ui));
    assert_eq!(ui.ui_parts().control, 1);
    // A press elsewhere than the field takes the keyboard back too; the
    // keys are the view's again.
    let chosen = ui.ui_parts().chosen;
    ui = key(ui, ShellPartsKeyV1::Down);
    assert_eq!(ui.ui_parts().chosen, chosen + 1);
}

#[test]
fn the_view_rings_the_control_the_keyboard_is_on_and_gives_it_to_the_part() {
    let (l, snap) = viewing_parts(layout(1280, 720), 10_000);
    let mut snap = choosing(&l, snap, "text-field");
    snap.ui = shell::shell_parts_stamped(Some(&l), snap.ui, 10_000);
    snap.anim_ms = 30_000;
    let cell = shell::shell_parts_try_cell(&l, &snap, "text-field").expect("shown");
    let first = render(&l, &snap);
    // Tab steps the ring to the next control.
    let mut next = snap;
    next.ui = shell::shell_parts_key(&l, MEASURING, next.ui, ShellPartsKeyV1::Tab).ui;
    next.ui = shell::shell_parts_stamped(Some(&l), next.ui, 30_000);
    assert_eq!(next.ui.ui_parts().control, 1);
    let second = render(&l, &next);
    let w = l.w as usize;
    let differs = first.iter().zip(&second).enumerate().any(|(at, (a, b))| {
        a != b && kit_grown(cell, 6).contains((at % w) as i32, (at / w) as i32)
    });
    assert!(differs, "the ring moved inside the sample");
    // While the field is typed into, the field shows the keyboard itself
    // and the view draws no ring; Esc gives the ring back.
    let mut typing = snap;
    typing.ui = shell::shell_parts_key(&l, MEASURING, typing.ui, ShellPartsKeyV1::Enter).ui;
    typing.ui = shell::shell_parts_stamped(Some(&l), typing.ui, 30_000);
    typing.anim_ms = 31_000;
    let typed = render(&l, &typing);
    typing.ui = shell::shell_parts_key(&l, MEASURING, typing.ui, ShellPartsKeyV1::Esc).ui;
    let stopped = render(&l, &typing);
    assert_ne!(typed, stopped);
    assert_eq!(typing.ui.view, ShellViewV1::Parts);
}

#[test]
fn a_press_by_the_pointer_tells_the_sample_where_it_went_down_and_came_up() {
    let (l, snap) = viewing_parts(layout(1920, 1080), 10_000);
    let mut snap = choosing(&l, snap, "button");
    snap.ui = shell::shell_parts_stamped(Some(&l), snap.ui, 10_000);
    let cell = shell::shell_parts_try_cell(&l, &snap, "button").expect("shown");
    let index = index_of("button");
    let control = shell::shell_part_controls(
        &l.theme,
        index,
        cell,
        &trying(ShellPartsTryV1::start(index as u16, 10_000), 10_000),
    )[0];
    let down = (control.x + 3, control.y + 4);
    let up = (control.x + 9, control.y + 5);
    let hit = shell::shell_hit(&l, &snap, down.0, down.1);
    assert_eq!(hit, ShellHitV1::PartsControl(index as u16, 0));
    // Down, moved while held, and up where it was let go.
    let mut ui = snap.ui;
    ui.pressed = hit;
    ui = shell::shell_parts_pointer(ui, Some(down), 11_000);
    ui = shell::shell_parts_pointer(ui, Some(up), 11_050);
    let grab = ui.ui_parts().grab.expect("held");
    assert_eq!(
        (grab.x, grab.y, grab.at_ms),
        (down.0 as i16, down.1 as i16, 11_000)
    );
    let released = shell::shell_release(MEASURING, ui, hit).ui;
    // The pointer is followed after the release too; the press keeps where
    // it went down until it is done.
    let released = shell::shell_parts_pointer(released, Some(up), 11_060);
    let done = shell::shell_parts_stamped(Some(&l), released, 11_100);
    let tried = done.ui_parts().tried.expect("pressed");
    let from = |(x, y): (i32, i32)| Some(((x - cell.x) as i16, (y - cell.y) as i16));
    assert_eq!(tried.pointer_down, from(down));
    assert_eq!(tried.pointer_up, from(up));
    assert_eq!(done.ui_parts().grab, None);
    // A press by the keys has neither.
    let keyed = shell::shell_parts_key(&l, MEASURING, done, ShellPartsKeyV1::Enter).ui;
    let keyed = shell::shell_parts_stamped(Some(&l), keyed, 20_000);
    let tried = keyed.ui_parts().tried.expect("pressed");
    assert_eq!((tried.pointer_down, tried.pointer_up), (None, None));
}

#[test]
fn a_pointer_that_only_moved_draws_the_sample_under_it_again_cell_by_cell() {
    let (w, h) = (1280, 720);
    let (l, snap) = viewing_parts(layout(w, h), 10_000);
    let mut snap = choosing(&l, snap, "button");
    snap.ui = shell::shell_parts_stamped(Some(&l), snap.ui, 10_000);
    snap.anim_ms = 40_000;
    let cell = shell::shell_parts_try_cell(&l, &snap, "button").expect("shown");
    let mut prev = snap;
    prev.ui = shell::shell_parts_pointer(prev.ui, Some((cell.x + 2, cell.y + 2)), 40_000);
    let mut frame = render(&l, &prev);
    let mut next = prev;
    next.ui = shell::shell_parts_pointer(next.ui, Some((cell.x + 20, cell.y + 6)), 40_000);
    let rects = shell::shell_redraw_parts(&mut frame, &l, &prev, &next);
    assert!(
        !rects.is_empty(),
        "the sample under the pointer is drawn again"
    );
    let full = render(&l, &next);
    if let Some(at) = different_inside(&frame, &full, w, l.main) {
        panic!("differs from a full render at {},{}", at % w, at / w);
    }
}

#[test]
fn enter_after_a_press_that_left_fewer_controls_presses_one_that_is_there() {
    let (l, snap) = viewing_parts(layout(1920, 1080), 10_000);
    let mut snap = choosing(&l, snap, "select");
    snap.ui = shell::shell_parts_stamped(Some(&l), snap.ui, 10_000);
    let step = |ui: ShellUiV1, key: ShellPartsKeyV1, at: u64| {
        let ui = shell::shell_parts_key(&l, MEASURING, ui, key).ui;
        shell::shell_parts_stamped(Some(&l), ui, at)
    };
    // Open the list, step to its third look and choose it: the list folds
    // to its box alone.
    let mut ui = step(snap.ui, ShellPartsKeyV1::Enter, 11_000);
    for at in 0..3 {
        ui = step(ui, ShellPartsKeyV1::Tab, 11_100 + at);
    }
    assert_eq!(ui.ui_parts().control, 3);
    ui = step(ui, ShellPartsKeyV1::Enter, 12_000);
    assert_eq!(ui.ui_parts().control, 0, "the keyboard is on the box");
    // Enter opens it again.
    let before = ui.ui_parts().tried.expect("tried").value;
    ui = step(ui, ShellPartsKeyV1::Enter, 13_000);
    assert_ne!(ui.ui_parts().tried.expect("tried").value, before);
}

// ---- frame after frame ------------------------------------------------------------
//
// The recording of the desktop looks at the screen every 40 ms and counts a
// blink where a part of it changes and is back within three looks. Two
// things make one: a cell drawn again cell by cell that is not what a full
// render shows (the view stopped drawing it while it still moved), and a
// part whose own look goes there and back that fast (a spring's last swings
// of less than a pixel). The checks below follow every part frame after
// frame for both.

/// How long a press, or a row shown again, is followed, and how often.
const FOLLOW_MS: u64 = 2_000;
const FRAME_MS: u64 = 16;

/// `snap` with the row of the part `index` chosen by the keys, a row at a
/// time as a person steps there, each step put into effect at `at_ms`.
fn stepped_to(
    l: &shell::ShellLayoutV1,
    mut snap: shell::ShellSnapshotV1,
    index: usize,
    at_ms: u64,
) -> shell::ShellSnapshotV1 {
    while usize::from(snap.ui.ui_parts().chosen) < index {
        snap.ui = shell::shell_parts_key(l, MEASURING, snap.ui, ShellPartsKeyV1::Down).ui;
        snap.ui = shell::shell_parts_stamped(Some(l), snap.ui, at_ms);
    }
    snap.anim_ms = at_ms;
    snap
}

/// Draws the frames after `prev` up to `until`, a frame every `FRAME_MS`,
/// cell by cell as the shell does on its own; in the work area each must be
/// the view drawn whole over the shell's `base`.
fn follow_cell_by_cell(
    l: &shell::ShellLayoutV1,
    base: &[u32],
    frame: &mut [u32],
    prev: &mut shell::ShellSnapshotV1,
    until: u64,
    what: &str,
) -> Result<(), String> {
    let w = l.w as usize;
    let mut view = [false; shell::SHELL_REGION_COUNT];
    view[shell::SHELL_REGION_VIEW] = true;
    let area = shell::shell_region_rect(l, shell::SHELL_REGION_VIEW);
    let mut full = base.to_vec();
    while prev.anim_ms + FRAME_MS <= until {
        let mut next = *prev;
        next.anim_ms = prev.anim_ms + FRAME_MS;
        let _ = shell::shell_redraw_parts(frame, l, prev, &next);
        let _ = shell::shell_redraw_regions(&mut full, base, l, &next, &view);
        if let Some(at) = frame
            .iter()
            .zip(&full)
            .enumerate()
            .find(|(at, (a, b))| {
                let (x, y) = ((*at % w) as i32, (*at / w) as i32);
                a != b && l.main.contains(x, y) && area.contains(x, y)
            })
            .map(|(at, _)| at)
        {
            let (x, y) = ((at % w) as i32, (at / w) as i32);
            // Which cell, and what its part said of moving then and before.
            let cell = |snap: &shell::ShellSnapshotV1| {
                shell::shell_parts_cells(l, snap)
                    .into_iter()
                    .enumerate()
                    .find(|(_, (r, _, _))| r.contains(x, y))
                    .map(|(n, (_, id, moving))| (n, id, moving))
            };
            return Err(format!(
                "{what} at {}: the frame drawn cell by cell differs from the full render at \
                 {x},{y}, in cell {:?} (before: {:?})",
                next.anim_ms,
                cell(&next),
                cell(prev)
            ));
        }
        *prev = next;
    }
    Ok(())
}

/// Every part of `group`: its row chosen (its states play), then each
/// control of its sample to try pressed once in turn; through the 2 s after
/// each, every 16 ms, the frame drawn cell by cell is the full render.
/// Slow (minutes a group: run with `--ignored`) after a change of how parts
/// move or how the view draws them again.
fn group_draws_again_cell_by_cell_frame_after_frame(group: ShellPartGroupV1) {
    let l0 = layout(1280, 720);
    let th = l0.theme;
    let only = std::env::var("KAGIROI_PARTS_ONLY").ok();
    let mut found = Vec::new();
    for (index, part) in shell::shell_parts_registered().iter().enumerate() {
        if part.group != group || only.as_deref().is_some_and(|id| id != part.id) {
            continue;
        }
        let (l, snap) = viewing_parts(l0, 10_000);
        let ground = super::base(&l);
        let mut prev = stepped_to(&l, snap, index, 12_000);
        let mut frame = render(&l, &prev);
        if let Err(why) = follow_cell_by_cell(
            &l,
            &ground,
            &mut frame,
            &mut prev,
            12_000 + FOLLOW_MS,
            part.id,
        ) {
            found.push(why);
            continue;
        }
        let controls = shell::shell_part_size(&th, index, true).map_or(0, |(w, h)| {
            let start = ShellPartsTryV1::start(index as u16, 12_000);
            shell::shell_part_controls(
                &th,
                index,
                ShellRect { x: 0, y: 0, w, h },
                &trying(start, prev.anim_ms),
            )
            .len()
        });
        for control in 0..controls as u8 {
            // A press changes the view's state: the whole is drawn, as the
            // shell does for a new state.
            let mut next = prev;
            next.anim_ms = prev.anim_ms + FRAME_MS;
            let hit = ShellHitV1::PartsControl(index as u16, control);
            let mut ui = next.ui;
            ui.pressed = hit;
            next.ui = shell::shell_release(MEASURING, ui, hit).ui;
            next.ui = shell::shell_parts_stamped(Some(&l), next.ui, next.anim_ms);
            frame = render(&l, &next);
            prev = next;
            let what = format!("{} after control {control}", part.id);
            if let Err(why) = follow_cell_by_cell(
                &l,
                &ground,
                &mut frame,
                &mut prev,
                next.anim_ms + FOLLOW_MS,
                &what,
            ) {
                found.push(why);
                break;
            }
        }
    }
    assert!(found.is_empty(), "{}", found.join("\n"));
}

#[test]
#[ignore = "takes minutes; run after changing how parts are drawn again"]
fn the_base_parts_draw_again_cell_by_cell_frame_after_frame() {
    group_draws_again_cell_by_cell_frame_after_frame(ShellPartGroupV1::Base);
}

#[test]
#[ignore = "takes minutes; run after changing how parts are drawn again"]
fn the_overlay_parts_draw_again_cell_by_cell_frame_after_frame() {
    group_draws_again_cell_by_cell_frame_after_frame(ShellPartGroupV1::Overlay);
}

#[test]
#[ignore = "takes minutes; run after changing how parts are drawn again"]
fn the_chart_parts_draw_again_cell_by_cell_frame_after_frame() {
    group_draws_again_cell_by_cell_frame_after_frame(ShellPartGroupV1::Charts);
}

#[test]
#[ignore = "takes minutes; run after changing how parts are drawn again"]
fn the_chat_parts_draw_again_cell_by_cell_frame_after_frame() {
    group_draws_again_cell_by_cell_frame_after_frame(ShellPartGroupV1::Chat);
}

#[test]
#[ignore = "takes minutes; run after changing how parts are drawn again"]
fn the_run_parts_draw_again_cell_by_cell_frame_after_frame() {
    group_draws_again_cell_by_cell_frame_after_frame(ShellPartGroupV1::Runs);
}

#[test]
#[ignore = "takes minutes; run after changing how parts are drawn again"]
fn the_graph_parts_draw_again_cell_by_cell_frame_after_frame() {
    group_draws_again_cell_by_cell_frame_after_frame(ShellPartGroupV1::Graphs);
}

#[test]
#[ignore = "takes minutes; run after changing how parts are drawn again"]
fn the_decision_parts_draw_again_cell_by_cell_frame_after_frame() {
    group_draws_again_cell_by_cell_frame_after_frame(ShellPartGroupV1::Decisions);
}

#[test]
#[ignore = "takes minutes; run after changing how parts are drawn again"]
fn the_effect_parts_draw_again_cell_by_cell_frame_after_frame() {
    group_draws_again_cell_by_cell_frame_after_frame(ShellPartGroupV1::Effects);
}

/// How often the recording looks, and how soon a change it sees must be
/// undone to be a blink (`scripts/kagiroi_dawn_record.py`).
const LOOK_MS: u64 = 40;
const BLINK_WITHIN: usize = 3;

/// The blinks of a look followed every 8 ms (`pictures`, from `from_ms`):
/// where, looked at every 40 ms from any of the 8 ms between, the picture
/// changes and is back within three looks. A part that moves on its way
/// never comes back to a picture it left that soon.
fn blinks_in(pictures: &[u64], from_ms: u64) -> Vec<(u64, u64)> {
    let step = (LOOK_MS / 8) as usize;
    let mut out = Vec::new();
    for phase in 0..step {
        let looks: Vec<(u64, u64)> = pictures
            .iter()
            .enumerate()
            .skip(phase)
            .step_by(step)
            .map(|(at, p)| (from_ms + at as u64 * 8, *p))
            .collect();
        for k in 1..looks.len() {
            if looks[k].1 == looks[k - 1].1 {
                continue;
            }
            if let Some(back) = looks[k + 1..]
                .iter()
                .take(BLINK_WITHIN)
                .find(|(_, p)| *p == looks[k - 1].1)
            {
                out.push((looks[k].0, back.0));
            }
        }
    }
    out.sort_unstable();
    out.dedup();
    out
}

/// The pictures of a look every 8 ms for `length_ms` (`picture` of the
/// time since it began), cut short once it has shown its picture at rest
/// (`rest`) for longer than the recording looks for a blink.
fn followed(length_ms: u64, rest: u64, mut picture: impl FnMut(u64) -> u64) -> Vec<u64> {
    let still = (LOOK_MS * (BLINK_WITHIN as u64 + 2) / 8) as usize;
    let mut out: Vec<u64> = Vec::new();
    for k in 0..=length_ms / 8 {
        out.push(picture(k * 8));
        if out.len() > still && out[out.len() - still..].iter().all(|p| *p == rest) {
            break;
        }
    }
    out
}

/// The movements that go past their place and come back by design, where
/// the recording sees both ways: the part, the state it is shown in or the
/// control pressed (and which press of it), and what moves. Two kinds of
/// movement do so (`CONTRACT.md`, 9): a spring that carries a thing more
/// than a pixel past where it goes, and a length on `ease_spring`, "past
/// the end a little, then back". Nothing else may stand here; a pixel or a
/// step of a color that flips is a fault of the part.
const SWINGS: &[(&str, &str, &str)] = &[
    (
        "segmented-control",
        "Done",
        "the raised piece on its spring",
    ),
    (
        "segmented-control",
        "control 1 press 0",
        "the raised piece on its spring",
    ),
    (
        "toggle-group",
        "Done",
        "the ground of the button chosen, on ease_spring",
    ),
    (
        "toggle-group",
        "control 0 press 0",
        "the ground of the button chosen, on ease_spring",
    ),
    (
        "toggle-group",
        "control 2 press 0",
        "the ground of the button chosen, on ease_spring",
    ),
    (
        "resizable",
        "Running",
        "the hand that drags the edge turns round past half way",
    ),
    (
        "scroll-area",
        "control 0 press 0",
        "the view sent past its first line gives a little",
    ),
    (
        "scroll-area",
        "control 0 press 1",
        "the view sent past its first line gives a little",
    ),
    (
        "scroll-area",
        "control 2 press 0",
        "the view sent past its first line gives a little",
    ),
    (
        "scroll-area",
        "control 2 press 1",
        "the view sent past its first line gives a little",
    ),
    (
        "scroll-area",
        "control 6 press 0",
        "the view sent past its first line gives a little",
    ),
    (
        "scroll-area",
        "control 6 press 1",
        "the view sent past its first line gives a little",
    ),
    (
        "cost-waterfall",
        "Done",
        "the bar that takes its new length, on ease_spring",
    ),
    (
        "plan-vs-actual",
        "Done",
        "the bar that takes its new length, on ease_spring",
    ),
    (
        "rate-limit-planner",
        "control 0 press 0",
        "the runs at their new places, on ease_spring",
    ),
    (
        "rate-limit-planner",
        "control 0 press 1",
        "the runs at their new places, on ease_spring",
    ),
    (
        "rate-limit-planner",
        "control 1 press 0",
        "the runs at their new places, on ease_spring",
    ),
    (
        "chat-composer",
        "control 3 press 0",
        "the tag that comes in, on ease_spring",
    ),
    (
        "chat-composer",
        "control 3 press 1",
        "the tag that comes in, on ease_spring",
    ),
    (
        "decision-card",
        "control 3 press 0",
        "the band on its spring",
    ),
    ("agent-checkpoints", "Running", "the band on its spring"),
    (
        "agent-checkpoints",
        "control 0 press 0",
        "the band on its spring",
    ),
    (
        "agent-checkpoints",
        "control 0 press 1",
        "the band on its spring",
    ),
    (
        "agent-checkpoints",
        "control 1 press 0",
        "the band on its spring",
    ),
    (
        "agent-checkpoints",
        "control 1 press 1",
        "the band on its spring",
    ),
    (
        "agent-checkpoints",
        "control 2 press 1",
        "the band on its spring",
    ),
    (
        "diff-timeline",
        "control 0 press 0",
        "the band under the change picked, on its spring",
    ),
];

/// What is wrong with the blinks (`blinks_in`) of one movement: a movement
/// by design goes past its place once, so all of them are ways of looking
/// at the same going and coming back, and it stands in `SWINGS`; any other
/// has none.
fn wrong_blinks(id: &str, what: &str, blinks: &[(u64, u64)]) -> Option<String> {
    let meant = SWINGS
        .iter()
        .any(|(part, when, _)| *part == id && *when == what);
    let once = match (
        blinks.iter().map(|(at, _)| at).max(),
        blinks.iter().map(|(_, back)| back).min(),
    ) {
        (Some(last), Some(first_back)) => last < first_back,
        _ => true,
    };
    let why = match (meant, blinks.is_empty()) {
        (false, true) => return None,
        (false, false) => "blinks",
        (true, true) => "goes there and back no more: take it out of SWINGS",
        (true, false) if once => return None,
        (true, false) => "goes there and back more than once",
    };
    Some(format!("{id} {what} {why}: {blinks:?}"))
}

#[test]
fn a_movement_past_its_place_is_a_blink_unless_it_is_meant_and_happens_once() {
    let (id, what, _) = SWINGS[0];
    // Looked at from two of the moments between: one going and coming back.
    let once = [(280, 360), (288, 328)];
    assert_eq!(wrong_blinks(id, what, &once), None);
    for (id, what, blinks) in [
        // Another part, another state, twice, and one that does so no more.
        ("switch", what, &once[..]),
        (id, "Hover", &once[..]),
        (id, what, &[(280, 360), (400, 440)][..]),
        (id, what, &[][..]),
    ] {
        assert!(wrong_blinks(id, what, blinks).is_some(), "{id} {what}");
    }
    assert_eq!(wrong_blinks("switch", "Done", &[]), None);
    for (k, (id, what, why)) in SWINGS.iter().enumerate() {
        assert!(!why.is_empty());
        assert!(
            shell::shell_parts_registered().iter().any(|p| p.id == *id),
            "{id}"
        );
        assert!(
            SWINGS[..k].iter().all(|(a, b, _)| (a, b) != (id, what)),
            "{id} {what} twice"
        );
    }
}

/// Every part of `group`, alone, followed every 8 ms: each state as it
/// plays after it is shown again, and its sample to try after each control
/// is pressed and pressed again. None goes from one picture to another and
/// back within three looks of the recording, but for the movements that go
/// past their place by design (`SWINGS`), and those do. Run with
/// `--ignored` (a few minutes) after a change of how a part moves. The
/// recording counts the movements of `SWINGS` as well.
fn group_blinks_not(group: ShellPartGroupV1) {
    let th = ShellThemeV1::MIDNIGHT;
    let mut found = Vec::new();
    for (index, part) in shell::shell_parts_registered().iter().enumerate() {
        if part.group != group {
            continue;
        }
        let picture = |try_it: bool, probe: &ShellPartProbeV1| {
            let (buf, _, _) = drawn(th, index, try_it, probe);
            super::fnv1a64(&buf)
        };
        for state in part.states {
            let rest = picture(false, &probe(*state, None));
            let pictures = followed(part.play_ms + 600, rest, |t| {
                picture(false, &probe(*state, Some(t)))
            });
            found.extend(wrong_blinks(
                part.id,
                &format!("{state:?}"),
                &blinks_in(&pictures, 0),
            ));
        }
        let Some((w, h)) = shell::shell_part_size(&th, index, true) else {
            continue;
        };
        let start = ShellPartsTryV1::start(index as u16, 1_000);
        let controls = shell::shell_part_controls(
            &th,
            index,
            ShellRect { x: 0, y: 0, w, h },
            &trying(start, 2_000),
        )
        .len();
        for control in 0..controls as u8 {
            let mut tried = start;
            for press in 0..2u64 {
                let at = 2_000 + press * 2_500;
                let Some(next) = shell::shell_part_press(index, &tried, control, at) else {
                    break;
                };
                tried = next;
                let rest = picture(true, &trying(tried, 0));
                let pictures = followed(2_500, rest, |t| picture(true, &trying(tried, at + t)));
                found.extend(wrong_blinks(
                    part.id,
                    &format!("control {control} press {press}"),
                    &blinks_in(&pictures, at),
                ));
            }
        }
    }
    assert!(
        found.is_empty(),
        "{} movements:\n{}",
        found.len(),
        found.join("\n")
    );
}

#[test]
#[ignore = "takes minutes; run after changing how a part moves"]
fn no_base_part_blinks_as_it_moves() {
    group_blinks_not(ShellPartGroupV1::Base);
}

#[test]
#[ignore = "takes minutes; run after changing how a part moves"]
fn no_overlay_part_blinks_as_it_moves() {
    group_blinks_not(ShellPartGroupV1::Overlay);
}

#[test]
#[ignore = "takes minutes; run after changing how a part moves"]
fn no_chart_part_blinks_as_it_moves() {
    group_blinks_not(ShellPartGroupV1::Charts);
}

#[test]
#[ignore = "takes minutes; run after changing how a part moves"]
fn no_chat_part_blinks_as_it_moves() {
    group_blinks_not(ShellPartGroupV1::Chat);
}

#[test]
#[ignore = "takes minutes; run after changing how a part moves"]
fn no_run_part_blinks_as_it_moves() {
    group_blinks_not(ShellPartGroupV1::Runs);
}

#[test]
#[ignore = "takes minutes; run after changing how a part moves"]
fn no_graph_part_blinks_as_it_moves() {
    group_blinks_not(ShellPartGroupV1::Graphs);
}

#[test]
#[ignore = "takes minutes; run after changing how a part moves"]
fn no_decision_part_blinks_as_it_moves() {
    group_blinks_not(ShellPartGroupV1::Decisions);
}

#[test]
#[ignore = "takes minutes; run after changing how a part moves"]
fn no_effect_part_blinks_as_it_moves() {
    group_blinks_not(ShellPartGroupV1::Effects);
}

/// `r` grown by `by` on every side.
fn kit_grown(r: ShellRect, by: i32) -> ShellRect {
    ShellRect {
        x: r.x - by,
        y: r.y - by,
        w: r.w + by * 2,
        h: r.h + by * 2,
    }
}

/// Writes PPM previews of the parts view for design review:
/// `KAGIROI_SHELL_PREVIEW_OUT=<prefix> cargo test ... --test dawn_zero_contract_tests -- --ignored parts_preview_dump`.
#[test]
#[ignore = "writes preview images for review; set KAGIROI_SHELL_PREVIEW_OUT"]
fn parts_preview_dump() {
    let Ok(prefix) = std::env::var("KAGIROI_SHELL_PREVIEW_OUT") else {
        return;
    };
    let write = |name: &str, l: &shell::ShellLayoutV1, snap: &shell::ShellSnapshotV1| {
        let buf = render(l, snap);
        let mut out = format!("P6\n{} {}\n255\n", l.w, l.h).into_bytes();
        for px in buf {
            out.extend_from_slice(&[(px >> 16) as u8, (px >> 8) as u8, px as u8]);
        }
        std::fs::write(format!("{prefix}_{name}.ppm"), out).expect("write preview");
    };
    for preset in ShellThemePresetV1::ALL {
        for (w, h) in [(1280, 720), (1920, 1080)] {
            let cfg = MEASURING.with_theme_kept(preset);
            let (l, snap) = viewing_parts(layout_with(w, h, &cfg, true).unwrap(), 10_000);
            let mut at = snap;
            at.anim_ms = 40_000;
            write(&format!("{}_{w}x{h}_rest", preset.name()), &l, &at);
        }
    }
    let (l, snap) = viewing_parts(layout(1280, 720), 10_000);
    for t in [60, 160, 260, 420, 900, 1_600, 3_400] {
        let mut at = snap;
        at.anim_ms = 10_000 + t;
        write(&format!("open_{t}"), &l, &at);
    }
    for id in [
        "spinner",
        "thinking-loader",
        "approval-card",
        "tool-call-card",
        "agent-checkpoints",
    ] {
        let chosen = choosing(&l, snap, id);
        for t in [300, 1_800, 4_000] {
            let mut at = chosen;
            at.anim_ms = 10_000 + t;
            write(&format!("{id}_{t}"), &l, &at);
        }
    }
    // The approval card's sample, pressed.
    let chosen = choosing(&l, snap, "approval-card");
    let mut ui = chosen.ui;
    let index = index_of("approval-card") as u16;
    ui.pressed = ShellHitV1::PartsControl(index, 0);
    let pressed = shell::shell_release(MEASURING, ui, ShellHitV1::PartsControl(index, 0)).ui;
    let pressed = shell::shell_parts_stamped(Some(&l), pressed, 20_000);
    for t in [100, 700, 1_600, 2_200] {
        let mut at = chosen;
        at.ui = pressed;
        at.anim_ms = 20_000 + t;
        write(&format!("approval_pressed_{t}"), &l, &at);
    }
}

/// Writes PPM previews of the second round of the foundation for review:
/// the eight effects in each of their states (still, and at moments while
/// they move) in two looks, and the parts view with the text-field's
/// sample typed into, Japanese composed, and the ring on a control:
/// `KAGIROI_SHELL_PREVIEW_OUT=<prefix> cargo test ... -- --ignored kit2_preview_dump`.
#[test]
#[ignore = "writes preview images for review; set KAGIROI_SHELL_PREVIEW_OUT"]
fn kit2_preview_dump() {
    let Ok(prefix) = std::env::var("KAGIROI_SHELL_PREVIEW_OUT") else {
        return;
    };
    let ppm = |name: &str, buf: &[u32], w: usize, h: usize| {
        let mut out = format!("P6\n{w} {h}\n255\n").into_bytes();
        for px in buf {
            out.extend_from_slice(&[(px >> 16) as u8, (px >> 8) as u8, *px as u8]);
        }
        std::fs::write(format!("{prefix}_{name}.ppm"), out).expect("write preview");
    };
    for id in [
        "apricot-gradient",
        "gradient-floor",
        "gradient-text",
        "grid-background",
        "iris-gradient",
        "lagoon-gradient",
        "text-reveal",
        "tilt-card",
    ] {
        let index = index_of(id);
        let info = shell::shell_parts_registered()[index];
        for preset in [ShellThemePresetV1::Midnight, ShellThemePresetV1::Paper] {
            let th = preset.theme();
            let (pw, ph) = shell::shell_part_size(&th, index, false).unwrap();
            let moments: [Option<u64>; 4] = [None, Some(200), Some(900), Some(6_000)];
            let (cw, chh) = (pw + 16, ph + 16);
            let (w, h) = (
                (cw * moments.len() as i32) as usize,
                (chh * info.states.len() as i32) as usize,
            );
            let mut sheet = vec![0u32; w * h];
            for (row, state) in info.states.iter().enumerate() {
                for (col, since) in moments.iter().enumerate() {
                    let mut buf = vec![UNTOUCHED; (cw * chh) as usize];
                    let r = ShellRect {
                        x: 8,
                        y: 8,
                        w: pw,
                        h: ph,
                    };
                    let probe = probe(*state, *since);
                    for px in buf.iter_mut() {
                        *px = 0xFF00_0000
                            | (u32::from(th.tile[0]) << 16)
                            | (u32::from(th.tile[1]) << 8)
                            | u32::from(th.tile[2]);
                    }
                    shell::shell_part_draw(
                        &mut buf,
                        cw as usize,
                        chh as usize,
                        th,
                        index,
                        r,
                        &probe,
                        th.tile,
                    );
                    for y in 0..chh as usize {
                        let at = (row * chh as usize + y) * w + col * cw as usize;
                        sheet[at..at + cw as usize]
                            .copy_from_slice(&buf[y * cw as usize..(y + 1) * cw as usize]);
                    }
                }
            }
            ppm(&format!("{id}_{}", preset.name()), &sheet, w, h);
        }
    }
    // The text-field's sample typed into, with Japanese composed.
    let (l, snap) = viewing_parts(layout(1280, 720), 10_000);
    let mut snap = choosing(&l, snap, "text-field");
    snap.ui = shell::shell_parts_stamped(Some(&l), snap.ui, 10_000);
    let mut ui = shell::shell_parts_key(&l, MEASURING, snap.ui, ShellPartsKeyV1::Enter).ui;
    ui = shell::shell_parts_stamped(Some(&l), ui, 11_000);
    for ch in "-dev".chars() {
        ui = shell::shell_parts_key(&l, MEASURING, ui, ShellPartsKeyV1::Char(ch)).ui;
    }
    snap.anim_ms = 12_000;
    snap.ui = ui;
    ppm("typing", &render(&l, &snap), l.w as usize, l.h as usize);
    snap.ui = shell::shell_parts_composed(ui, &['さ', 'ぎ', 'ょ', 'う'], true);
    ppm("composing", &render(&l, &snap), l.w as usize, l.h as usize);
    // Esc stops typing; Tab puts the ring on the next control.
    let stopped = shell::shell_parts_key(&l, MEASURING, ui, ShellPartsKeyV1::Esc).ui;
    let ringed = shell::shell_parts_key(&l, MEASURING, stopped, ShellPartsKeyV1::Tab).ui;
    snap.ui = shell::shell_parts_stamped(Some(&l), ringed, 12_000);
    ppm("ring", &render(&l, &snap), l.w as usize, l.h as usize);
}

/// Writes a digest of every registered part drawn in every look, state,
/// moment and press of its sample to try, a line each, for comparing the
/// parts before and after a change of what they are drawn with:
/// `KAGIROI_PARTS_DIGEST_OUT=<file> cargo test ... -- --ignored parts_pixel_digest_dump`.
#[test]
#[ignore = "writes a digest of every part for comparison; set KAGIROI_PARTS_DIGEST_OUT"]
fn parts_pixel_digest_dump() {
    let Ok(path) = std::env::var("KAGIROI_PARTS_DIGEST_OUT") else {
        return;
    };
    let mut out = String::new();
    for preset in ShellThemePresetV1::ALL {
        let th = preset.theme();
        for (index, part) in shell::shell_parts_registered().iter().enumerate() {
            let mut probes: Vec<(bool, ShellPartProbeV1)> = Vec::new();
            for state in part.states {
                probes.push((false, probe(*state, None)));
                for since in MOMENTS {
                    probes.push((false, probe(*state, Some(since))));
                }
            }
            if shell::shell_part_size(&th, index, true).is_some() {
                probes.extend(try_probes(&th, index).into_iter().map(|p| (true, p)));
            }
            for (at, (try_it, p)) in probes.iter().enumerate() {
                let (buf, _, _) = drawn(th, index, *try_it, p);
                out.push_str(&format!(
                    "{}|{}|{}|{at}|{:?}|{}|{}|{:016x}\n",
                    part.id,
                    preset.name(),
                    if *try_it { "try" } else { "state" },
                    p.state,
                    p.since_ms,
                    p.clock_ms,
                    super::fnv1a64(&buf)
                ));
            }
        }
    }
    std::fs::write(path, out).expect("write the digests");
}

#[test]
fn comparison_receipts_use_the_active_parts_at_each_density() {
    let mut image = Vec::new();
    for th in [
        ShellThemeV1::MIDNIGHT,
        ShellThemeV1::GRAPHITE,
        ShellThemeV1::PAPER,
        ShellThemeV1::CONTRAST,
    ] {
        for density in [1, 2] {
            let width = 416;
            let mut previous = Vec::new();
            for (header, a, b, rows) in [
                ([0, 0, 0, 0], [0; 4], [0; 4], 3),
                ([1, 0, 0, 0], [0; 4], [0; 4], 4),
                ([1, 2, 4, 0], [401, 1100, 450, 990], [65, 73, 70, 81], 4),
                ([1, 1, 4, 0], [401, 1100, 450, 990], [65, 73, 70, 81], 4),
                ([6, 1, 4, 0], [401, 1100, 450, 990], [65, 73, 70, 81], 4),
                ([7, 1, 4, 0], [401, 1100, 450, 990], [65, 73, 70, 81], 4),
                ([7, 3, 4, 0], [0, 0, 0, 1049088], [8, 35, 14, 439], 4),
                ([1, 3, 4, 0], [401, 1100, 450, 990], [65, 73, 70, 81], 4),
                ([2, 4, 0, 0], [401, 1100, 450, 990], [65, 73, 70, 81], 4),
                ([3, 5, 3, 0], [401, 1100, 450, 990], [65, 73, 70, 81], 4),
                ([0, 1, 1, 3], [401, 1100, 450, 0], [65, 73, 70, 0], 3),
                ([4, 1, 4, 0], [68, 48, 42, 34], [0; 4], 4),
                ([5, 1, 2, 0], [65535, 782, 3900, 0], [912, 850, 657, 0], 3),
            ] {
                assert!(
                    shell::shell_draw_comparison(&mut image, width, density, th, header, a, b),
                    "{header:?}"
                );
                let row_h = if header[1] == 0 { 38 } else { 52 };
                let pitch = width * density * density;
                assert_eq!(image.len(), pitch * (12 + rows * row_h));
                for row in 0..rows {
                    let start = pitch * (6 + row * row_h);
                    assert!(
                        image[start..start + pitch * row_h]
                            .iter()
                            .any(|&p| p != image[0])
                    );
                }
                assert!(previous != image, "{header:?}");
                previous.clone_from(&image);
            }
        }
    }
}

#[test]
fn comparison_refuses_ambiguous_or_oversized_data_before_allocating() {
    let mut image = vec![44];
    for (width, density, header) in [
        (usize::MAX, 1, [1, 1, 4, 0]),
        (400, 3, [1, 1, 4, 0]),
        (240, 0, [1, 1, 4, 0]),
        (400, 2, [0, 1, 4, 0]),
        (400, 2, [0, 0, 1, 0]),
        (400, 1, [3, 1, 3, 1]),
        (400, 1, [7, 0, 0, 0]),
        (400, 1, [7, 1, 4, 0]),
        (400, 1, [8, 1, 4, 0]),
        (400, 1, [4, 1, 1, 0]),
        (400, 1, [1, 4, 1, 0]),
    ] {
        assert!(!shell::shell_draw_comparison(
            &mut image,
            width,
            density,
            ShellThemeV1::MIDNIGHT,
            header,
            [0; 4],
            [0; 4]
        ));
        assert_eq!(image, [44]);
    }
    assert!(!shell::shell_draw_comparison(
        &mut image,
        240,
        1,
        ShellThemeV1::PAPER,
        [2, 1, 4, 0],
        [u32::MAX; 4],
        [u32::MAX; 4]
    ));
    assert_eq!(image, [44]);
}
