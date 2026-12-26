//! A playback of the four actual Memo stages. The city and its current
//! frame counters keep their own time. No signal is inferred from the
//! ambient traffic in the city, and this view has no editor handle.
use super::super::turns::{Reading, Row};
use super::*;

const TALL: i32 = 258;

pub(super) fn panel(area: ShellRect) -> Option<ShellRect> {
    let w = (area.w - 24).min(540);
    // Preserve the live strip and the scene buttons on small layouts.
    let available = area.h - 122;
    if w < 268 || available < 132 {
        return None;
    }
    let h = if available >= TALL { TALL } else { 132 };
    Some(ShellRect {
        x: area.right() - w - 12,
        y: area.bottom() - 53 - h,
        w,
        h,
    })
}

pub(super) fn toggle(area: ShellRect) -> Option<ShellRect> {
    panel(area)?;
    let right = area.right() - if area.w >= 500 { 349 } else { 253 };
    let w = (right - area.x - 12).min(101);
    (w >= 27).then_some(ShellRect {
        x: right - w,
        y: area.y + 12,
        w,
        h: 30,
    })
}

pub(super) fn buttons(panel: ShellRect, mut visit: impl FnMut(ShellRect, Browse, &str)) {
    let w = (panel.w - 30) / 4;
    for (i, (choice, label)) in [
        (Browse::Older, "← 前へ"),
        (Browse::Newer, "次へ →"),
        (Browse::Latest, "最新"),
        (Browse::Toggle, "R 閉じる"),
    ]
    .into_iter()
    .enumerate()
    {
        visit(
            ShellRect {
                x: panel.x + 9 + i as i32 * (w + 4),
                y: panel.bottom() - 41,
                w,
                h: 32,
            },
            choice,
            label,
        );
    }
}

/// Only a visible site receives a circular pin. A projected point outside
/// the viewport gets a labelled direction marker, clear of the controls.
fn callout(
    area: ShellRect,
    panel: ShellRect,
    [x, y]: [f32; 2],
) -> Option<([f32; 2], Option<[f32; 2]>)> {
    if x >= area.x as f32
        && x < area.right() as f32
        && y >= area.y as f32
        && y < area.bottom() as f32
    {
        let clear = x >= (area.x + 54) as f32
            && x <= (area.right() - 54) as f32
            && y >= (area.y + 102) as f32
            && y <= (area.bottom() - 68) as f32
            && (x <= (panel.x - 56) as f32 || y <= (panel.y - 14) as f32);
        return clear.then_some(([x, y], None));
    }
    let mut u = x.clamp((area.x + 84) as f32, (area.right() - 84) as f32);
    let mut v = y.clamp((area.y + 106) as f32, (area.bottom() - 76) as f32);
    if u > (panel.x - 84) as f32 && v > (panel.y - 23) as f32 {
        if panel.x - area.x >= 168 {
            u = (panel.x - 84) as f32;
        } else if panel.y - area.y >= 129 {
            v = (panel.y - 23) as f32;
        } else {
            return None;
        }
    }
    let (dx, dy) = (x - u, y - v);
    let d = libm::sqrtf(dx * dx + dy * dy);
    Some(([u, v], Some([dx / d, dy / d])))
}

/// The elbow marks the source of the readings. It never carries a packet.
fn pin(s: &mut Surface<'_>, area: ShellRect, panel: ShellRect, cam: &Camera, mesh: &Mesh<'_>) {
    let Some(([x, y], arrow)) = mesh
        .site(2)
        .and_then(|p| cam.project(p))
        .and_then(|p| callout(area, panel, p))
    else {
        return;
    };
    let hud = Hud::of(&s.th);
    if y >= panel.y as f32 {
        paint::line(s, (x, y), (panel.x as f32, y), 1., CYAN, 175);
    } else {
        let join = (panel.x + panel.w / 2) as f32;
        paint::line(s, (x, y), (join, y), 1., CYAN, 175);
        paint::line(s, (join, y), (join, panel.y as f32), 1., CYAN, 175);
    }
    paint::fill_circle(s, x, y, 10., hud.ground, 240);
    let (label, w) = if let Some([dx, dy]) = arrow {
        paint::triangle(
            s,
            [
                [x + 9. * dx, y + 9. * dy],
                [x - 5. * dx + 5. * dy, y - 5. * dy - 5. * dx],
                [x - 5. * dx - 5. * dy, y - 5. * dy + 5. * dx],
            ],
            hud.live,
            255,
        );
        ("DisplayOS  画面外", 144)
    } else {
        paint::ring(s, x, y, 7., 1.5, hud.live, 255);
        paint::fill_circle(s, x, y, 2.5, hud.ink, 255);
        ("DisplayOS", 90)
    };
    let tag = ShellRect {
        x: x as i32 - w / 2,
        y: y as i32 - 34,
        w,
        h: 21,
    };
    hud.plate(s, tag, hud.line);
    text(s, tag, label, hud.ink, 13);
}

/// A single isometric tower. Height uses the binary order of the policy
/// width, so a large page cannot hide the converter or the route.
fn tower(s: &mut Surface<'_>, x: f32, y: f32, radius: f32, bytes: u32, ink: Rgb) {
    let h = 8. + (32 - bytes.leading_zeros()).min(13) as f32 * 2.55;
    let [l, a, r, b] = [
        [x - radius, y - h],
        [x, y - h - 5.],
        [x + radius, y - h],
        [x, y - h + 5.],
    ];
    let [ll, rr, bb] = [[x - radius, y], [x + radius, y], [x, y + 5.]];
    let shade = Hud::of(&s.th).shade;
    for (u, v, w, z, light) in [
        (ll, l, b, bb, 0.57),
        (bb, b, r, rr, 0.3),
        (l, a, r, b, 0.96),
    ] {
        let color = paint::mix(shade, ink, light);
        paint::triangle(s, [u, v, w], color, 255);
        paint::triangle(s, [u, w, z], color, 255);
    }
    paint::line(s, (x, y - h + 5.), (x, y + 4.), 1., ink, 165);
}

fn route(s: &mut Surface<'_>, p: ShellRect, reading: &Reading, phase: f32) {
    let hud = Hud::of(&s.th);
    let row = reading.row;
    let step = (p.w - 24) / 4;
    let start = p.x + (p.w - 4 * step) / 2;
    let y = (p.y + 90) as f32;
    // During a merge the two towers move toward their new shared pier.
    let offset = |r: Row, i: usize| {
        if i > 0 && r.owner(i - 1) == r.owner(i) {
            -0.19
        } else if i < 3 && r.owner(i + 1) == r.owner(i) {
            0.19
        } else {
            0.
        }
    };
    let delivery = reading.deliveries().is_some();
    let before = reading.before.filter(|_| delivery).unwrap_or(row);
    let k = phase * phase * (3. - 2. * phase);
    let positions: [f32; 4] = core::array::from_fn(|i| {
        let shift = offset(before, i) * (1. - k) + offset(row, i) * k;
        start as f32 + (i as f32 + 0.5 + shift) * step as f32
    });
    let owner_color = |i| {
        [hud.ok, hud.live, hud.warm, hud.rose]
            .get(row.owner(i))
            .copied()
            .unwrap_or(hud.soft)
    };
    for i in 0..3 {
        let local = row.owner(i) == row.owner(i + 1);
        let a = (positions[i], y);
        let b = (positions[i + 1], y);
        if local {
            paint::line(s, a, b, 17., owner_color(i), 87);
        }
        paint::line(
            s,
            a,
            b,
            1.5,
            if local { owner_color(i) } else { hud.soft },
            182,
        );
        let t = phase * 3. - i as f32;
        if delivery && (0.0..1.0).contains(&t) {
            let x = a.0 + t * (b.0 - a.0);
            paint::fill_circle(s, x, y, 6., hud.ink, 93);
            paint::fill_circle(s, x, y, 2.5, hud.ink, 255);
        }
    }
    for (i, label) in ["受付", "変換", "編集", "受渡"].into_iter().enumerate() {
        let color = owner_color(i);
        tower(
            s,
            positions[i],
            y,
            (step as f32 * 0.2).min(20.),
            row.width[i],
            color,
        );
        let line = |dy| ShellRect {
            x: start + i as i32 * step,
            y: p.y + dy,
            w: step,
            h: 17,
        };
        text(s, line(102), label, color, 13);
        let bytes = format::text(format_args!("{} B", row.width[i]));
        text(s, line(119), bytes.as_str(), hud.soft, 11);
    }
}

fn timeline(s: &mut Surface<'_>, p: ShellRect, reading: &Reading) {
    let hud = Hud::of(&s.th);
    let y = (p.bottom() - 55) as f32;
    let w = (p.w - 36) as f32;
    let left = (p.x + 18) as f32;
    paint::line(s, (left, y), (left + w, y), 1., hud.soft, 98);
    for i in 0..reading.count {
        let x = left + w * i as f32 / (reading.count - 1).max(1) as f32;
        let bit = 1u32 << (reading.count - 1 - i);
        if reading.writes & bit != 0 {
            paint::line(s, (x, y - 5.), (x, y + 5.), 2., hud.ok, 244);
        }
        let changed = reading.changes & bit != 0;
        let ink = if changed { hud.warm } else { hud.soft };
        paint::fill_circle(s, x, y, if changed { 3. } else { 1.5 }, ink, 244);
        if reading.index == i {
            paint::ring(s, x, y, 5.5, 1.8, hud.ink, 255);
        }
    }
}

pub(super) fn draw(
    s: &mut Surface<'_>,
    area: ShellRect,
    p: ShellRect,
    snap: &ShellSnapshotV1,
    mesh: &Mesh<'_>,
    cam: &Camera,
) {
    let nav = &snap.ui.spatial;
    let selected = nav.history.read();
    if selected.is_some() && matches!(nav.world, World::Nexus | World::Ink) {
        pin(s, area, p, cam, mesh);
    }
    let hud = Hud::of(&s.th);
    hud.plate(s, p, hud.line);
    let line = |dy| ShellRect {
        x: p.x + 9,
        y: p.y + dy,
        w: p.w - 18,
        h: 19,
    };
    if let Some(reading) = selected {
        let row = reading.row;
        let title = format::text(format_args!(
            "{}メモ履歴   {} / {}    表示のみ",
            if p.w >= 380 { "DisplayOS   /   " } else { "" },
            reading.index + 1,
            reading.count
        ));
        text(s, line(7), title.as_str(), hud.ink, 14);
        if p.h == TALL {
            let hint = if row.dropped != 0 {
                "入力の欠落あり"
            } else if reading.changes & (1 << (reading.count - 1 - reading.index)) != 0 {
                "担当が変化"
            } else {
                "同色は同じ担当"
            };
            let key = format::text(format_args!(
                "{}{}   背景は演出",
                hint,
                if p.w >= 390 {
                    "  黄点は変更  緑線は確定"
                } else {
                    ""
                }
            ));
            text(
                s,
                line(26),
                key.as_str(),
                if row.dropped == 0 { hud.soft } else { hud.warm },
                11,
            );
            route(s, p, &reading, nav.history.phase(snap.anim_ms));
        }
        let body = if !row.has_page {
            format::text(format_args!("本文なし   未確定 {}字", row.preedit))
        } else if p.w >= 390 {
            format::text(format_args!(
                "本文 {} B   カーソルは先頭から{}字   未確定 {}字",
                row.bytes, row.caret, row.preedit
            ))
        } else {
            format::text(format_args!(
                "本文 {}B  位置 {}字  未確定 {}字",
                row.bytes, row.caret, row.preedit
            ))
        };
        text(s, line(p.h - 107), body.as_str(), hud.ink, 12);
        let index = if row.confirmed > 0 {
            format::text(format_args!("共有索引 第{}世代", row.generation))
        } else {
            format::plain("索引確定なし")
        };
        let detail = if let Some((local, sent)) = reading.deliveries() {
            format::text(format_args!(
                "{}   内部 {}   受渡 {}",
                index.as_str(),
                local,
                sent
            ))
        } else {
            format::text(format_args!("{}   配送数は不明", index.as_str()))
        };
        text(s, line(p.h - 88), detail.as_str(), hud.soft, 12);
        timeline(s, p, &reading);
    } else {
        text(s, line(10), "メモ履歴　表示のみ", hud.ink, 14);
        let hint = if nav.history.empty() {
            "メモで入力すると、ここに記録が残ります"
        } else {
            "記録範囲外です。「最新」で読み直せます"
        };
        text(s, line((p.h - 40) / 2), hint, hud.soft, 12);
    }
    buttons(p, |r, choice, label| {
        let hit = ShellHitV1::Spatial(Action::History(choice));
        hud.key(s, r, false, snap.ui.hover == hit, snap.ui.pressed == hit);
        text(s, r, label, hud.ink, 12);
    });
}

#[test]
fn the_opening_lens_labels_an_offscreen_source_without_moving_the_camera() {
    let area = ShellRect {
        x: 18,
        y: 60,
        w: 948,
        h: 611,
    };
    let p = panel(area).unwrap();
    for world in [World::Nexus, World::Ink] {
        let mut nav = Navigation::REST;
        nav.world = world;
        let mesh = world.mesh().unwrap();
        let cam = Camera::new(area, &mesh, &nav, 100);
        let site = cam.project(mesh.site(2).unwrap()).unwrap();
        let ([x, y], arrow) = callout(area, p, site).unwrap();
        assert!(!p.contains(x as i32, y as i32));
        assert!(area.contains(x as i32, y as i32));
        if let Some([u, v]) = arrow {
            assert_eq!(world, World::Nexus);
            let (dx, dy) = (site[0] - x, site[1] - y);
            assert!(u * dx + v * dy > 0.);
            assert!((u * dy - v * dx).abs() < 0.001);
        } else {
            assert_eq!(world, World::Ink);
            assert_eq!(site, [x, y]);
        }
    }
}

#[test]
fn narrow_history_controls_reach_every_retained_action() {
    for w in [292, 306, 337, 365, 366, 390, 499, 500, 820, 1440] {
        let area = ShellRect {
            x: 63,
            y: 18,
            w,
            h: 420,
        };
        let top = toggle(area).unwrap();
        assert!(top.x >= area.x + 12 && top.w >= 27);
        for world in [World::Nexus, World::Corridor] {
            let mut nav = Navigation::REST;
            nav.world = world;
            for motion in [true, false] {
                let mut toggles = 0;
                let mut orbit = 0;
                super::controls(area, &nav, motion, |r, action, _| {
                    if action == Action::History(Browse::Toggle) {
                        toggles += 1;
                        assert_eq!(r, top);
                    } else if action == Action::Processes {
                        // The process shortcut occupies spare space on the left.
                        orbit += 1;
                        assert_eq!(r.y, top.y);
                        assert!(r.x >= area.x + 12 && r.right() < top.x);
                    } else if r.y == top.y {
                        assert!(top.right() < r.x);
                    }
                });
                assert_eq!(toggles, 1);
                assert_eq!(
                    orbit,
                    usize::from(world == World::Nexus && top.x - area.x >= 48)
                );
            }
        }
        let p = panel(area).unwrap();
        let mut last = p.x;
        let mut visited = 0;
        buttons(p, |r, _, _| {
            assert!(r.x > last && r.right() < p.right());
            assert!(r.w >= 59 && r.h >= 32);
            last = r.right();
            visited += 1;
        });
        assert_eq!(visited, 4);
    }
}
