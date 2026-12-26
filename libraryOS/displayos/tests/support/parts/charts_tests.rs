//! Host tests of the charts group's parts. Written by the charts group alone;
//! included by `shell_parts_tests.rs`, whose helpers (`index_of`, `probe`,
//! `trying`, `viewing_parts`, `choosing`) they may use. The checks every
//! part passes (inside its rectangle, still at rest, its controls inside
//! it, the table in `PARTS.md`) run there for every registered part; here go
//! the checks of what one part does.

use super::super::shell::{
    self, ShellPartGroupV1, ShellPartProbeV1, ShellPartStateV1 as State, ShellPartsTryV1,
    ShellRect, ShellThemePresetV1, ShellThemeV1,
};
use super::{index_of, probe, trying};

/// The sample of part `id` as it starts at `at_ms`.
fn start(id: &str, at_ms: u64) -> (usize, ShellPartsTryV1) {
    let index = index_of(id);
    (index, ShellPartsTryV1::start(index as u16, at_ms))
}

/// The sample after control `control` was pressed at `at_ms`.
fn pressed(index: usize, tried: &ShellPartsTryV1, control: u8, at_ms: u64) -> ShellPartsTryV1 {
    shell::shell_part_press(index, tried, control, at_ms)
        .unwrap_or_else(|| panic!("control {control} of part {index} answers at {at_ms}"))
}

/// The controls of the sample to try as `tried` left it at `at_ms`, in a
/// rectangle at the origin.
fn controls_of(index: usize, tried: &ShellPartsTryV1, at_ms: u64) -> Vec<ShellRect> {
    let th = ShellThemeV1::MIDNIGHT;
    let (w, h) = shell::shell_part_size(&th, index, true).expect("a sample to try");
    shell::shell_part_controls(
        &th,
        index,
        ShellRect { x: 0, y: 0, w, h },
        &trying(*tried, at_ms),
    )
}

/// Part `index` drawn alone in the look `th` as `p` says, on a ground of
/// its own: the pixels of its rectangle.
fn pixels(th: ShellThemeV1, index: usize, try_it: bool, p: &ShellPartProbeV1) -> Vec<u32> {
    let (w, h) = shell::shell_part_size(&th, index, try_it).unwrap();
    let mut buf = vec![0xFF00_0000; (w * h) as usize];
    shell::shell_part_draw(
        &mut buf,
        w as usize,
        h as usize,
        th,
        index,
        ShellRect { x: 0, y: 0, w, h },
        p,
        th.tile,
    );
    buf
}

#[test]
fn a_new_record_rolls_the_digits_of_the_stat_card_and_then_stands_still() {
    let (index, start) = start("stat-card", 0);
    assert_eq!(controls_of(index, &start, 1_000).len(), 1);
    let next = pressed(index, &start, 0, 2_000);
    assert_eq!(next.value, 1);
    assert!(shell::shell_part_moving(index, &trying(next, 2_100)));
    assert!(!shell::shell_part_moving(index, &trying(next, 4_000)));
    // Round the records and back to the first.
    let mut tried = next;
    for k in 0..3 {
        tried = pressed(index, &tried, 0, 5_000 + k * 1_000);
    }
    assert_eq!(tried.value, 0);
    // The digits are on their way between two records, and at rest after.
    let th = ShellThemeV1::MIDNIGHT;
    let rolling = pixels(th, index, true, &trying(next, 2_150));
    let still = pixels(th, index, true, &trying(next, 4_000));
    assert_ne!(rolling, still);
}

#[test]
fn every_chart_says_what_is_missing_instead_of_drawing_zero() {
    // Each state draws something different from the others: a value being
    // measured, one that failed and none at all are not the same picture.
    let th = ShellThemeV1::MIDNIGHT;
    for (index, part) in shell::shell_parts_registered().iter().enumerate() {
        if part.group != ShellPartGroupV1::Charts {
            continue;
        }
        let looks: Vec<(State, Vec<u32>)> = part
            .states
            .iter()
            .map(|state| (*state, pixels(th, index, false, &probe(*state, None))))
            .collect();
        for (at, (a, pa)) in looks.iter().enumerate() {
            for (b, pb) in &looks[at + 1..] {
                assert_ne!(pa, pb, "{}: {a:?} and {b:?} look the same", part.id);
            }
        }
    }
}

#[test]
fn every_chart_chosen_draws_again_cell_by_cell_as_the_full_render() {
    super::group_draws_again_after_quick_presses(ShellPartGroupV1::Charts);
}

// ---- previews for design review ------------------------------------------------------

/// Writes, for each part of the charts group, a sheet of its states (at
/// rest and through their change) and of its sample to try as its controls
/// are pressed, in each look:
/// `KAGIROI_SHELL_PREVIEW_OUT=<prefix> cargo test ... --test dawn_zero_contract_tests -- --ignored charts_preview_dump`.
/// `KAGIROI_SHELL_PREVIEW_PARTS=a,b` limits it to some parts, and
/// `KAGIROI_SHELL_PREVIEW_LOOKS=paper` to some looks.
#[test]
#[ignore = "writes preview images for review; set KAGIROI_SHELL_PREVIEW_OUT"]
fn charts_preview_dump() {
    let Ok(prefix) = std::env::var("KAGIROI_SHELL_PREVIEW_OUT") else {
        return;
    };
    let only: Option<Vec<String>> = std::env::var("KAGIROI_SHELL_PREVIEW_PARTS")
        .ok()
        .map(|list| list.split(',').map(str::to_string).collect());
    let looks: Option<Vec<String>> = std::env::var("KAGIROI_SHELL_PREVIEW_LOOKS")
        .ok()
        .map(|list| list.split(',').map(str::to_string).collect());
    let parts = shell::shell_parts_registered();
    for preset in ShellThemePresetV1::ALL {
        if let Some(looks) = &looks
            && !looks.iter().any(|name| name == preset.name())
        {
            continue;
        }
        let th = preset.theme();
        let ground: [u8; 3] = core::array::from_fn(|i| {
            (th.tile[i] as f32 + (th.card[i] as f32 - th.tile[i] as f32) * 0.55) as u8
        });
        for (index, part) in parts.iter().enumerate() {
            if part.group != ShellPartGroupV1::Charts {
                continue;
            }
            if let Some(only) = &only
                && !only.iter().any(|id| id == part.id)
            {
                continue;
            }
            // Columns: at rest, then moments through the change.
            const MOMENTS: [u64; 6] = [60, 160, 320, 520, 900, 1_600];
            let (pw, ph) = shell::shell_part_size(&th, index, false).unwrap();
            let try_size = shell::shell_part_size(&th, index, true);
            let pad = 12;
            let cell_w = pw.max(try_size.map_or(0, |s| s.0)) + pad * 2;
            let mut rows: Vec<(i32, Vec<(bool, ShellPartProbeV1)>)> = Vec::new();
            for state in part.states {
                let mut row = vec![(false, probe(*state, None))];
                for t in MOMENTS {
                    row.push((false, probe(*state, Some(t))));
                }
                rows.push((ph, row));
            }
            if let Some((_, tph)) = try_size {
                let tried = ShellPartsTryV1::start(index as u16, 1_000);
                rows.push((tph, vec![(true, trying(tried, 0))]));
                let controls = controls_of(index, &tried, 2_000).len();
                for control in 0..controls.min(8) {
                    let mut now = tried;
                    for press in 0..2u64 {
                        let at = 2_000 + press * 3_000;
                        let Some(next) = shell::shell_part_press(index, &now, control as u8, at)
                        else {
                            break;
                        };
                        now = next;
                        let mut row = vec![(true, trying(now, 0))];
                        for t in MOMENTS {
                            row.push((true, trying(now, at + t)));
                        }
                        rows.push((tph, row));
                    }
                }
            }
            let cols = 1 + MOMENTS.len();
            let w = (cell_w * cols as i32) as usize;
            let h = rows.iter().map(|(h, _)| h + pad * 2).sum::<i32>() as usize;
            let mut buf = vec![
                0xFF00_0000
                    | (u32::from(th.tile[0]) << 16)
                    | (u32::from(th.tile[1]) << 8)
                    | u32::from(th.tile[2]);
                w * h
            ];
            let mut y = 0;
            for (rh, row) in &rows {
                for (col, (try_it, p)) in row.iter().enumerate() {
                    let (cw, ch) = shell::shell_part_size(&th, index, *try_it).unwrap();
                    let r = ShellRect {
                        x: col as i32 * cell_w + pad,
                        y: y + pad,
                        w: cw,
                        h: ch,
                    };
                    let stage = ShellRect {
                        x: r.x - 4,
                        y: r.y - 4,
                        w: cw + 8,
                        h: ch + 8,
                    };
                    for yy in stage.y.max(0)..stage.bottom().min(h as i32) {
                        for xx in stage.x.max(0)..stage.right().min(w as i32) {
                            buf[yy as usize * w + xx as usize] = 0xFF00_0000
                                | (u32::from(ground[0]) << 16)
                                | (u32::from(ground[1]) << 8)
                                | u32::from(ground[2]);
                        }
                    }
                    shell::shell_part_draw(&mut buf, w, h, th, index, r, p, ground);
                }
                y += rh + pad * 2;
            }
            let mut out = format!("P6\n{w} {h}\n255\n").into_bytes();
            for px in buf {
                out.extend_from_slice(&[(px >> 16) as u8, (px >> 8) as u8, px as u8]);
            }
            std::fs::write(format!("{prefix}_{}_{}.ppm", part.id, preset.name()), out)
                .expect("write preview");
        }
    }
}

/// Writes the parts view showing the charts group, at rest and a moment
/// after it opened, in each look and at two sizes:
/// `KAGIROI_SHELL_PREVIEW_OUT=<prefix> cargo test ... -- --ignored charts_view_dump`.
#[test]
#[ignore = "writes preview images for review; set KAGIROI_SHELL_PREVIEW_OUT"]
fn charts_view_dump() {
    use super::super::{MEASURING, layout_with, render};
    use super::viewing_parts;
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
    let group = ShellPartGroupV1::Charts.index() as u8 + 1;
    for preset in ShellThemePresetV1::ALL {
        for (w, h) in [(1280, 720), (1920, 1080)] {
            let cfg = MEASURING.with_theme_kept(preset);
            let (l, mut snap) = viewing_parts(layout_with(w, h, &cfg, true).unwrap(), 10_000);
            let mut parts = snap.ui.parts.unwrap();
            parts.group = group;
            snap.ui.parts = Some(parts);
            let mut page = 0;
            loop {
                let mut at = snap;
                at.anim_ms = 40_000;
                write(&format!("{}_{w}x{h}_page{page}", preset.name()), &l, &at);
                let next = shell::shell_parts_wheel(&l, snap.ui, -(h as i32) / 60);
                if next.parts.unwrap().scroll == snap.ui.parts.unwrap().scroll || page > 12 {
                    break;
                }
                snap.ui = next;
                page += 1;
            }
        }
    }
}
