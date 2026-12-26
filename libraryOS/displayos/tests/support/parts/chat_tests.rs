//! Host tests of the chat group's parts. Written by the chat group alone;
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

#[test]
fn the_loader_works_through_its_steps_and_ends_with_its_mark() {
    let index = index_of("thinking-loader");
    let start = ShellPartsTryV1::start(index as u16, 1_000);
    assert_eq!(
        shell::shell_part_try_state(index, &start, 4_000),
        Some(State::Running)
    );
    assert_eq!(
        shell::shell_part_try_state(index, &start, 8_000),
        Some(State::Done)
    );
    // Its work moves as long as it lasts; the end lands and rests.
    assert!(shell::shell_part_moving(index, &trying(start, 6_000)));
    assert!(!shell::shell_part_moving(index, &trying(start, 12_000)));
    assert!(shell::shell_part_moving(
        index,
        &probe(State::Running, Some(40_000))
    ));
}

/// The sample to try of part `id` as it starts at `at_ms`.
fn start(id: &str, at_ms: u64) -> (usize, ShellPartsTryV1) {
    let index = index_of(id);
    (index, ShellPartsTryV1::start(index as u16, at_ms))
}

#[test]
fn a_stream_stopped_keeps_what_arrived_and_starts_again() {
    let (index, tried) = start("response-stream", 1_000);
    assert_eq!(
        shell::shell_part_try_state(index, &tried, 1_500),
        Some(State::Running)
    );
    // Stopped half way: the pieces that had come stay, nothing more comes.
    let stopped = shell::shell_part_press(index, &tried, 0, 1_500).unwrap();
    assert_eq!(stopped.state, State::Failed);
    assert_eq!(stopped.value, 4, "four pieces had arrived 500 ms in");
    assert_eq!(
        shell::shell_part_try_state(index, &stopped, 9_000),
        Some(State::Failed)
    );
    assert!(!shell::shell_part_moving(index, &trying(stopped, 9_000)));
    // Pressed again, it starts over.
    let again = shell::shell_part_press(index, &stopped, 0, 9_000).unwrap();
    assert_eq!(
        shell::shell_part_try_state(index, &again, 9_100),
        Some(State::Running)
    );
    // Left alone it ends, and rests once its mark has landed.
    assert_eq!(
        shell::shell_part_try_state(index, &tried, 4_000),
        Some(State::Done)
    );
    assert!(!shell::shell_part_moving(index, &trying(tried, 9_000)));
}

#[test]
fn a_ring_of_work_stands_still_when_no_record_comes() {
    // On its own the running answer has its records 0.7 s apart, then none:
    // its ring turns while they come and stops two seconds after the last.
    for id in ["ai-answer", "response-stream", "code-block"] {
        let index = index_of(id);
        assert!(
            shell::shell_part_moving(index, &probe(State::Running, Some(600))),
            "{id} turns while its records come"
        );
        assert!(
            !shell::shell_part_moving(index, &probe(State::Running, Some(30_000))),
            "{id} still turns with no record"
        );
    }
}

#[test]
fn an_answer_folds_only_once_it_has_all_arrived() {
    let (index, tried) = start("ai-answer", 0);
    assert!(shell::shell_part_press(index, &tried, 0, 1_000).is_none());
    let folded = shell::shell_part_press(index, &tried, 0, 5_000).unwrap();
    assert_eq!(folded.value, 1);
    let opened = shell::shell_part_press(index, &folded, 0, 6_000).unwrap();
    assert_eq!(opened.value, 0);
}

#[test]
fn an_agent_that_cannot_work_is_checked_and_the_band_goes_back() {
    let (index, tried) = start("model-picker", 0);
    // Codex needs a login: chosen, it is checked, refused, and the band
    // springs back to Claude Code.
    let codex = shell::shell_part_press(index, &tried, 1, 1_000).unwrap();
    assert_eq!(codex.value & 3, 1);
    assert!(shell::shell_part_moving(index, &trying(codex, 1_300)));
    assert!(!shell::shell_part_moving(index, &trying(codex, 9_000)));
    // Claude on the host is taken; pressed on its way, the band carries on.
    let host = shell::shell_part_press(index, &codex, 2, 9_000).unwrap();
    assert_eq!((host.value & 3, (host.value >> 2) & 3), (2, 0));
    let spring = host.spring();
    let mid = spring.position(shell::SHELL_PARTS_SPRING, 9_080);
    assert!(mid > 0.0 && mid < 2.0, "on its way: {mid}");
}

#[test]
fn a_title_that_breaks_the_rule_is_not_handed_over() {
    let (index, tried) = start("email-draft", 0);
    let wrong = shell::shell_part_press(index, &tried, 1, 1_000).unwrap();
    let refused = shell::shell_part_press(index, &wrong, 0, 2_000).unwrap();
    assert_eq!(refused.state, State::Idle, "not handed over");
    assert_eq!(refused.value & 2, 2, "refused");
    let mended = shell::shell_part_press(index, &refused, 1, 3_000).unwrap();
    let handed = shell::shell_part_press(index, &mended, 0, 4_000).unwrap();
    assert_eq!(handed.state, State::Running);
    assert_eq!(
        shell::shell_part_try_state(index, &handed, 6_000),
        Some(State::Done)
    );
}

/// The chat samples get their records one after another: later moments, and
/// one press.
#[test]
fn every_chat_part_chosen_draws_again_cell_by_cell_as_the_full_render() {
    super::group_draws_again_at(
        ShellPartGroupV1::Chat,
        &[
            10_016, 10_130, 10_350, 10_900, 11_600, 12_000, 12_020, 12_240, 12_700, 13_400, 15_000,
        ],
        &[12_000],
    );
}

// ---- previews for design review ------------------------------------------------------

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

/// Writes, for each part of the chat group, a sheet of its states (at rest
/// and through their change) and of its sample to try as it plays and as
/// its controls are pressed, in each look:
/// `KAGIROI_SHELL_PREVIEW_OUT=<prefix> cargo test ... --test dawn_zero_contract_tests -- --ignored chat_preview_dump`.
/// `KAGIROI_SHELL_PREVIEW_PARTS=a,b` limits it to some parts and
/// `KAGIROI_SHELL_PREVIEW_LOOKS=midnight,paper` to some looks.
#[test]
#[ignore = "writes preview images for review; set KAGIROI_SHELL_PREVIEW_OUT"]
fn chat_preview_dump() {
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
            if part.group != ShellPartGroupV1::Chat {
                continue;
            }
            if let Some(only) = &only
                && !only.iter().any(|id| id == part.id)
            {
                continue;
            }
            // Columns: at rest, then moments through the change.
            const MOMENTS: [u64; 7] = [40, 120, 220, 340, 600, 1_400, 3_200];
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
                // The sample as it plays, then left alone, then pressed.
                let mut row = vec![(true, trying(tried, 0))];
                for t in [300, 900, 1_600, 2_400, 3_400, 5_000, 8_000] {
                    row.push((true, trying(tried, 1_000 + t)));
                }
                rows.push((tph, row));
                let at0 = 9_000;
                let controls = controls_of(index, &tried, at0).len();
                for control in 0..controls.min(8) {
                    let mut now = tried;
                    for press in 0..2u64 {
                        let at = at0 + press * 4_000;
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
