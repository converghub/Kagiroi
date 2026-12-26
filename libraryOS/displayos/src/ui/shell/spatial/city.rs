//! The guest's Memory City. Labels are observation points, not a claim
//! that the corresponding service is running. The live strip reads the
//! shell snapshot, the Memo instrument only the selected drained observation.
//! All input geometry comes from this same camera and layout.
use super::super::{
    ShellHitV1, ShellLayoutV1, ShellRect, ShellSnapshotV1, format, mac,
    paint::{self, Rgb, Surface},
};
use super::{
    Action, Navigation, World, camera::Camera, hud::Hud, internet, mesh::Mesh, orbits, render,
    turns::Browse,
};
#[path = "arrivals.rs"]
mod arrivals;
#[path = "ribbon.rs"]
mod ribbon;

// The light of the scene. Plates, words and keys take theirs from `Hud`.
const LIGHT: Rgb = [240, 249, 255];
const CYAN: Rgb = [103, 232, 255];
const GOLD: Rgb = [255, 197, 109];

fn viewport(l: &ShellLayoutV1) -> ShellRect {
    use super::super::panels;
    panels::region_rect(l, panels::REGION_VIEW)
}

/// Even a missing mesh gets an opaque background before its diagnostic.
pub(in super::super) fn covers_view(l: &ShellLayoutV1) -> bool {
    let area = viewport(l);
    l.view == super::ShellViewV1::City && area.w >= 30 && area.h >= 95
}

fn name(world: World, id: u8) -> &'static str {
    if world == World::Internet {
        return internet::page(id * internet::PER_PORT).map_or("", |p| p.port);
    }
    include_str!("../../../../assets/spatial/districts.txt")
        .lines()
        .nth(usize::from(id))
        .unwrap_or("")
}

fn heading_space(area: ShellRect, nav: &Navigation) -> (i32, Option<ShellRect>) {
    let room = ribbon::toggle(area).map_or_else(
        || area.w - if area.w >= 500 { 361 } else { 265 },
        |r| r.x - area.x - 18,
    );
    if nav.world != World::Nexus || nav.history.open() || nav.cinema || room < 30 {
        return (room, None);
    }
    let w = if room >= 110 { 110 } else { 30 };
    let x = area.x + 12 + room - w;
    (
        room - w - 5,
        Some(ShellRect {
            x,
            y: area.y + 12,
            w,
            h: 30,
        }),
    )
}

fn controls(
    area: ShellRect,
    nav: &Navigation,
    motion: bool,
    mut visit: impl FnMut(ShellRect, Action, &str),
) {
    let gap = 5;
    let starts = area.x + 12;
    let bottom = area.bottom() - 42;
    let width = ((area.w - 24 - 4 * gap) / 5).clamp(1, 85);
    for (i, (world, title)) in [
        (World::Nexus, "1  電脳中枢"),
        (World::Corridor, "2  記憶の回廊"),
        (World::Ink, "3  墨の織路"),
        (World::Internet, "4  ネット飛行"),
        (World::Daybreak, "5  雲海"),
    ]
    .into_iter()
    .enumerate()
    {
        visit(
            ShellRect {
                x: starts + i as i32 * (width + gap),
                y: bottom,
                w: width,
                h: 30,
            },
            Action::Scene(world),
            if width < 69 {
                ["1", "2", "3", "4", "5"][i]
            } else if width < 84 {
                ["中枢", "回廊", "織路", "ネット", "雲海"][i]
            } else {
                title
            },
        );
    }
    let mut right = area.right() - 12;
    for (act, label, w) in [
        (Action::Back, "Dawn へ", 78),
        (Action::Home, "全景", 54),
        (
            if motion {
                Action::Tour
            } else {
                Action::Next(true)
            },
            if !motion && nav.orbiting() {
                "次の PID"
            } else if !motion {
                "次の街区"
            } else if nav.touring {
                "飛行を止める"
            } else {
                "自動飛行"
            },
            94,
        ),
        (Action::Cinema, "H  全画面", 91),
    ] {
        if right - w < starts || (act == Action::Cinema && area.w < 500) {
            break;
        }
        right -= w;
        visit(
            ShellRect {
                x: right,
                y: area.y + 12,
                w,
                h: 30,
            },
            act,
            label,
        );
        right -= gap;
    }
    if let Some(button) = heading_space(area, nav).1 {
        let label = if button.w < 110 {
            "P"
        } else if nav.orbiting() {
            "P  閉じる"
        } else {
            "P  プロセス軌道"
        };
        visit(button, Action::Processes, label);
    }
    if let Some(button) = ribbon::toggle(area) {
        let label = match button.w {
            ..=40 => "R",
            41..=78 => "履歴",
            _ => "R  メモ履歴",
        };
        visit(button, Action::History(Browse::Toggle), label);
    }
    if area.w >= 553 {
        for (i, (act, label)) in [(Action::Zoom(true), "+"), (Action::Zoom(false), "−")]
            .into_iter()
            .enumerate()
        {
            visit(
                ShellRect {
                    x: area.right() - 44 - 36 * i as i32,
                    y: bottom,
                    w: 32,
                    h: 30,
                },
                act,
                label,
            );
        }
    }
}

fn markers(
    area: ShellRect,
    nav: &Navigation,
    mesh: &Mesh<'_>,
    cam: &Camera,
    taken: &[ShellRect],
    mut visit: impl FnMut(u8, [f32; 2], ShellRect),
) {
    if matches!(nav.world, World::Corridor | World::Daybreak)
        || (nav.world == World::Internet && (nav.touring || nav.selected.is_some()))
    {
        return;
    }
    let mut used = [ShellRect::EMPTY; 28];
    // Reserve the focused point first. Suppressed labels never get a hit.
    for at in 0..nav.world.sites() {
        let i = if let Some(id) = nav.selected {
            let selected = usize::from(id);
            if at == 0 {
                selected
            } else if at == selected {
                0
            } else {
                at
            }
        } else {
            at
        };
        let Some(site) = mesh.site(i) else {
            continue;
        };
        let mut pin = site;
        if nav.world == World::Internet {
            pin[1] += if i == 0 { 8.6 } else { 6.0 };
        }
        let Some([x, y]) = cam.project(pin) else {
            continue;
        };
        if x < area.x as f32 + 14.
            || x > area.right() as f32 - 14.
            // The label rises 36 px above the point. Leave the status
            // strip (65 px) and its padding free for both paint and input.
            || y < area.y as f32 + 105.
            || y > area.bottom() as f32 - 61.
        {
            continue;
        }
        let w = (name(nav.world, i as u8).len() as i32 * 8 + 16).min(area.w - 10);
        if w < 14 {
            continue;
        }
        let label = ShellRect {
            x: (x as i32 - w / 2).clamp(area.x + 5, area.right() - 5 - w),
            y: y as i32 - 36,
            w,
            h: 21,
        };
        let halo = ShellRect {
            x: label.x - 2,
            y: label.y - 2,
            w: w + 4,
            h: 52,
        };
        if used[..at]
            .iter()
            .chain(taken)
            .any(|other| other.intersects(halo))
        {
            continue;
        }
        used[at] = halo;
        visit(i as u8, [x, y], label);
    }
}

pub(in super::super) fn hit(
    l: &ShellLayoutV1,
    snap: &ShellSnapshotV1,
    x: i32,
    y: i32,
) -> Option<ShellHitV1> {
    let area = viewport(l);
    let nav = &snap.ui.spatial;
    if !area.contains(x, y) || !covers_view(l) {
        return None;
    }
    let mut found = None;
    controls(area, nav, l.motion, |r, a, _| {
        if r.contains(x, y) && (!snap.ui.edit || a == Action::Back) {
            found = Some(a)
        }
    });
    if nav.world == World::Daybreak {
        return found.map(ShellHitV1::Spatial);
    }
    if nav.history.open() {
        if !snap.ui.edit
            && let Some(panel) = ribbon::panel(area)
        {
            ribbon::buttons(panel, |r, choice, _| {
                if r.contains(x, y) {
                    found = Some(Action::History(choice));
                }
            });
        }
        return found.map(ShellHitV1::Spatial);
    }
    if nav.orbiting() {
        if found.is_none()
            && !snap.ui.edit
            && let Some(mesh) = nav.world.mesh()
        {
            let cam = Camera::new(area, &mesh, nav, snap.anim_ms);
            found = orbits::pick(area, snap, &cam, x, y);
        }
        return found.map(ShellHitV1::Spatial);
    }
    if !snap.ui.edit
        && let Some(panel) = chart(area, nav)
        && panel.contains(x, y)
    {
        chart_actions(panel, nav, |r, a, _| {
            if r.contains(x, y) {
                found = Some(a);
            }
        });
        return found.map(ShellHitV1::Spatial);
    }
    if found.is_none()
        && !snap.ui.edit
        && let Some(mesh) = nav.world.mesh()
    {
        let cam = Camera::new(area, &mesh, nav, snap.anim_ms);
        found = arrivals::hit(area, snap, &mesh, &cam, x, y);
        if found.is_some() {
            return found.map(ShellHitV1::Spatial);
        }
        let taken = arrivals::taken(area, snap, &mesh, &cam);
        markers(area, nav, &mesh, &cam, &taken, |id, [u, v], label| {
            if label.contains(x, y)
                || (x as f32 - u) * (x as f32 - u) + (y as f32 - v) * (y as f32 - v) <= 169.
            {
                found = Some(Action::Focus(id));
            }
        });
    }
    found.map(ShellHitV1::Spatial)
}

fn text(s: &mut Surface<'_>, r: ShellRect, label: &str, ink: Rgb, px: u16) {
    // As the shell's other keys: at this size a heavier face closes the kanji.
    let style = s.th.text(px, ink);
    let w = paint::measure(label, style);
    let x = r.x + ((r.w - w) / 2).max(0);
    paint::text(
        s,
        x,
        paint::text_top(r.y + r.h / 2, px),
        style,
        label,
        (r.right() - x).max(0),
    );
}

fn lights(s: &mut Surface<'_>, cam: &Camera, mesh: &Mesh<'_>, nav: &Navigation, time: f32) {
    let Some(hub) = mesh.site(0) else {
        return;
    };
    // Illustrative carriers follow the actual endpoints in world space.
    for i in 1..nav.world.sites().min(16) {
        let Some(target) = mesh.site(i) else {
            continue;
        };
        let k = time * (0.23 + 0.025 * (i % 5) as f32) + i as f32 * 0.389;
        let t = k - libm::floorf(k);
        let p = |t: f32| {
            let mut v = super::camera::mix(hub, target, t);
            v[1] += libm::sinf(t * core::f32::consts::PI) * 8.;
            cam.project(v)
        };
        let (Some([x, y]), Some([a, b])) = (p(t), p((t - 0.031).max(0.))) else {
            continue;
        };
        if (x - a).abs() + (y - b).abs() > 110. {
            continue;
        }
        let tint = if i % 3 == 0 { CYAN } else { GOLD };
        paint::line(s, (a, b), (x, y), 1.5, tint, 206);
        paint::fill_circle(s, x, y, 4.2, tint, 42);
        paint::fill_circle(s, x, y, 1.65, LIGHT, 245);
    }
}

// One layout drives both painting and hit-testing, including rows that
// disappear on a small viewport. The route itself is still keyboard accessible.
fn chart(area: ShellRect, nav: &Navigation) -> Option<ShellRect> {
    let page = internet::page(nav.page_id()?)?;
    let available = area.h - 119;
    if available < 157 || area.w < 302 {
        return None;
    }
    let rows = page.links().count() as i32;
    let links = ((available - 178) / 27).clamp(0, rows);
    Some(ShellRect {
        x: area.x + 12,
        y: area.y + 66,
        w: ((area.w - 30) / 3).clamp(277, 329),
        h: if links == 0 { 157 } else { 178 + 27 * links },
    })
}

fn chart_actions(
    panel: ShellRect,
    nav: &Navigation,
    mut visit: impl FnMut(ShellRect, Action, &str),
) {
    let Some(id) = nav.page_id() else {
        return;
    };
    let Some(current) = internet::page(id) else {
        return;
    };
    let row = |x, y, w| ShellRect {
        x: panel.x + x,
        y: panel.y + y,
        w,
        h: 25,
    };
    let w = panel.w - 24;
    let tab = (w - 12) / 4;
    for (i, number) in ["01", "02", "03", "04"].into_iter().enumerate() {
        visit(
            row(12 + (tab + 4) * i as i32, 79, tab),
            Action::Page(id / 4 * 4 + i as u8),
            number,
        );
    }
    if nav.route.has_previous() {
        visit(row(12, 116, 64), Action::Retrace, "戻る");
    }
    let x = if nav.route.has_previous() { 72 } else { 0 };
    if nav.pe_export {
        visit(
            row(12 + x, 116, w - x),
            Action::Export(id),
            if nav.route.failed {
                "変換を再試行"
            } else {
                "Windows で HTML に変換   M"
            },
        );
    } else {
        visit(
            row(12 + x, 116, w - x),
            Action::Open(id),
            if nav.route.failed {
                "開けませんでした・再試行"
            } else {
                "ブラウザで開く    Enter"
            },
        );
    }
    let visible = (panel.h - 178).max(0) as usize / 27;
    let skip = (nav.link_index() + 1).saturating_sub(visible);
    for (i, index) in current.links().skip(skip).take(visible).enumerate() {
        let dest = row(12, 168 + i as i32 * 27, w);
        if dest.bottom() > panel.bottom() {
            break;
        }
        if let Some(next) = internet::page(index) {
            let link = format::text(format_args!("{}   /   {}", next.port, next.title));
            visit(dest, Action::Page(index), link.as_str());
        }
    }
}

fn draw_chart(s: &mut Surface<'_>, panel: ShellRect, snap: &ShellSnapshotV1) {
    let nav = &snap.ui.spatial;
    let Some(id) = nav.page_id() else {
        return;
    };
    let Some(page) = internet::page(id) else {
        return;
    };
    let hud = Hud::of(&s.th);
    hud.plate(s, panel, hud.line);
    let domain = page
        .url
        .strip_prefix("https://")
        .unwrap_or(page.url)
        .split('/')
        .next()
        .unwrap_or("");
    let label = format::text(format_args!("{:02}   /   {}", id / 4 + 1, domain));
    for (y, px, color, line) in [
        (10, 12, hud.live, label.as_str()),
        (31, 17, hud.ink, page.title),
        (56, 11, hud.soft, page.url),
    ] {
        let style = s.th.text(px, color);
        // The address of a page can be longer than the panel is wide.
        let line = mac::fit(line, style, panel.w - 26);
        paint::text(
            s,
            panel.x + 13,
            panel.y + y,
            style,
            line.as_str(),
            panel.w - 26,
        );
    }
    if panel.h > 157 {
        let counter = format::text(format_args!(
            "リンク  {}/{}      J K  選択    L  飛ぶ",
            nav.link_index() + 1,
            page.links().count()
        ));
        paint::text(
            s,
            panel.x + 13,
            panel.y + 147,
            s.th.text(12, hud.soft),
            counter.as_str(),
            panel.w - 26,
        );
    }
    chart_actions(panel, nav, |r, action, line| {
        let hit = ShellHitV1::Spatial(action);
        let current = action == Action::Page(id);
        let link =
            r.y >= panel.y + 168 && nav.chosen_link().is_some_and(|i| action == Action::Page(i));
        // The one thing this panel is for: open the page.
        let open = action == Action::Open(id) || action == Action::Export(id);
        if open {
            paint::fill_round_rect(s, r, hud.radius, hud.mark, 255);
            if snap.ui.hover == hit || snap.ui.pressed == hit {
                paint::stroke_round_rect(s, r, hud.radius, hud.ink, 255);
            }
        } else {
            hud.key(
                s,
                r,
                current,
                snap.ui.hover == hit || link,
                snap.ui.pressed == hit,
            );
        }
        if r.y >= panel.y + 168 {
            if link {
                paint::fill_round_rect(
                    s,
                    ShellRect {
                        x: r.x,
                        y: r.y + 3,
                        w: 3,
                        h: 19,
                    },
                    1,
                    hud.mark,
                    254,
                );
            }
            paint::text(s, r.x + 9, r.y + 4, s.th.text(12, hud.ink), line, r.w - 16);
        } else {
            text(s, r, line, if open { hud.on_mark } else { hud.ink }, 12);
        }
    });
}

fn status(s: &mut Surface<'_>, area: ShellRect, snap: &ShellSnapshotV1, motion: bool) {
    let nav = &snap.ui.spatial;
    let hud = Hud::of(&s.th);
    let available = heading_space(area, nav).0;
    let w = available.clamp(0, 273);
    if w >= 125 {
        let r = ShellRect {
            x: area.x + 12,
            y: area.y + 12,
            w,
            h: if w > 200
                && (nav.world == World::Daybreak || snap.live && nav.world != World::Internet)
            {
                53
            } else {
                31
            },
        };
        hud.plate(s, r, hud.line);
        let title = if nav.world == World::Daybreak {
            "暁の二棟   復旧の記録"
        } else if nav.orbiting() {
            "プロセス軌道"
        } else if nav.history.open() {
            "現在の街"
        } else if nav.world == World::Internet {
            "インターネットを飛ぶ"
        } else {
            nav.selected
                .map(|id| name(nav.world, id))
                .unwrap_or("記憶を編む街")
        };
        paint::text(
            s,
            r.x + 11,
            r.y + 6,
            s.th.text(15, hud.ink).semibold(),
            title,
            w - 22,
        );
        if r.h > 31 {
            let data = if nav.orbiting() {
                if area.w >= 820 {
                    format::plain("CPU は 1 コアを 100% として表示")
                } else {
                    format::plain("← → で選択    Esc で閉じる")
                }
            } else if nav.world == World::Daybreak {
                let t = nav.seconds(snap.anim_ms);
                let progress = World::Daybreak.shot(nav.phase(snap.anim_ms)).value(23);
                let step = if progress < 0.045 {
                    "切替前"
                } else if progress < 0.24 {
                    "両者の消失"
                } else if progress < 0.44 {
                    "共に不在"
                } else if progress < 0.68 {
                    "DisplayOS 復帰"
                } else if progress < 0.91 {
                    "StorageOS 復帰"
                } else {
                    "保護域を統合"
                };
                format::text(format_args!("{}    {:.1} / 22 秒", step, t))
            } else {
                format::text(format_args!(
                    "{} fps   {} μs   プロセス {}",
                    snap.fps, snap.frame_us, snap.process_count
                ))
            };
            paint::text(
                s,
                r.x + 11,
                r.y + 29,
                s.th.text(12, hud.soft),
                data.as_str(),
                w - 22,
            );
        }
    }
    if area.w >= 820 {
        let r = ShellRect {
            x: area.x + 464,
            y: area.bottom() - 42,
            w: area.w - 556,
            h: 30,
        };
        paint::fill_round_rect(s, r, hud.radius, hud.ground, hud.alpha);
        let keys = if nav.world == World::Daybreak {
            if r.w > 499 {
                "復旧 337.922 ms の立体再生    T 一時停止   ← → 1秒   , . コマ送り   F4 戻る"
            } else {
                "T 再生   ← → 1秒   F4 戻る"
            }
        } else if nav.orbiting() {
            "← →  PID 選択    P  閉じる    F4  戻る"
        } else if nav.history.open() {
            "← → 記録   R 閉じる   F4 戻る"
        } else if nav.world == World::Internet {
            if r.w >= 495 {
                "← → 拠点   [ ] ページ   J K リンク   L 飛ぶ   Backspace 戻る   T 飛行"
            } else {
                "← → 拠点    [ ] ページ    L リンク    T 飛行"
            }
        } else if r.w >= 516 {
            "WASD 旋回   Q/E 高さ   ← → 街区   U 更新   , . コマ送り   F4 戻る"
        } else {
            "WASD 旋回   Q/E 高さ   ← → 街区   F4 戻る"
        };
        text(s, r, keys, hud.soft, 12);
    }
    controls(area, nav, motion, |r, action, label| {
        let hit = ShellHitV1::Spatial(action);
        let current = action == Action::Scene(nav.world)
            || action == Action::Processes && nav.orbiting()
            || action == Action::Tour && nav.touring
            || action == Action::History(Browse::Toggle) && nav.history.open();
        hud.key(s, r, current, snap.ui.hover == hit, snap.ui.pressed == hit);
        text(s, r, label, hud.ink, 13);
    });
}

// Depth, near clipping, stroke widths and paper use device pixels. Only
// the labels and their hit targets use the shell's logical camera.
fn project(
    s: &mut Surface<'_>,
    r: ShellRect,
    cam: &Camera,
    mesh: Mesh<'_>,
    nav: &Navigation,
    clock: f32,
) -> Option<()> {
    super::super::ShellDrawList::project(s, r, |s| {
        if let Some(scene) = s.scene.as_mut() {
            scene.world = Some(cam.world_view(nav.world, r, clock));
            if scene.resident_world {
                return Some(());
            }
        }
        render::world(s, r, cam, mesh)?;
        if let Some(rows) = cam.archive_paper(r, clock) {
            super::paper_fallback::draw(s, cam, &rows);
            return Some(());
        }
        if nav.world != World::Internet {
            lights(s, cam, &mesh, nav, clock);
        }
        super::guide::draw(s, r, cam, nav.world, clock);
        Some(())
    })
}

pub(in super::super) fn draw(s: &mut Surface<'_>, l: &ShellLayoutV1, snap: &ShellSnapshotV1) {
    if !covers_view(l) {
        return;
    }
    let r = viewport(l);
    let nav = &snap.ui.spatial;
    let ink = nav.world == World::Ink;
    // `auto` follows the light; the plates below need its actual color.
    let follows = s.th.accent.replace(l.accent);
    s.inside(r, |s| {
        if let Some(scene) = s.scene.as_mut() {
            scene.cover_background();
        }
        #[cfg(target_os = "none")]
        let measuring = nav.touring && s.scene.is_none() && !s.buf.is_empty();
        #[cfg(target_os = "none")]
        let start = measuring.then(crate::ui::runtime::rdtsc);
        let (top, bottom) = if nav.world == World::Daybreak {
            ([22, 97, 142], [251, 197, 153])
        } else if ink {
            ([246, 234, 206], [221, 203, 173])
        } else {
            ([3, 12, 37], [8, 36, 69])
        };
        for i in 0..64 {
            let y = i * r.h / 64;
            paint::fill_rect(
                s,
                ShellRect {
                    x: r.x,
                    y: r.y + y,
                    w: r.w,
                    h: (i + 1) * r.h / 64 - y,
                },
                paint::mix(top, bottom, i as f32 / 63.),
            );
        }
        let Some(mesh) = nav.world.mesh() else {
            text(s, r, "街のデータを確認できません", GOLD, 16);
            return;
        };
        let clock = nav.seconds(snap.anim_ms);
        let cam = Camera::new(r, &mesh, nav, snap.anim_ms);
        let center = if nav.world == World::Internet {
            Some([0., 12., -6.])
        } else {
            mesh.site(0)
        };
        if !ink && let Some([x, y]) = center.and_then(|p| cam.project(p)) {
            paint::radial_glow(s, r, x, y, r.h as f32 * 0.59, [0, 121, 251], 94, (0., 0.));
        }
        #[cfg(target_os = "none")]
        let projected = measuring.then(crate::ui::runtime::rdtsc);
        let geometry = if let Some((mut dense, map)) = s.dense() {
            let pixels = map.place(r);
            let camera = Camera::new(pixels, &mesh, nav, snap.anim_ms);
            project(&mut dense, pixels, &camera, mesh, nav, clock)
        } else {
            project(s, r, &cam, mesh, nav, clock)
        };
        if geometry.is_none() {
            text(s, r, "3D 描画を準備できません", GOLD, 16);
            return;
        }
        #[cfg(target_os = "none")]
        if let (Some(t0), Some(t1)) = (start, projected) {
            super::pace::painted(nav.world, t0, t1, crate::ui::runtime::rdtsc());
        }
        arrivals::light(s, snap, &mesh, &cam, clock);
        if l.cinema {
            return;
        }
        if nav.world == World::Daybreak {
            status(s, r, snap, l.motion);
            return;
        }
        if nav.history.open() {
            if let Some(panel) = ribbon::panel(r) {
                ribbon::draw(s, r, panel, snap, &mesh, &cam);
            } else {
                text(s, r, "メモ履歴   R で閉じる", GOLD, 13);
            }
            status(s, r, snap, l.motion);
            return;
        }
        if nav.orbiting() {
            orbits::draw(s, r, snap, &cam);
            status(s, r, snap, l.motion);
            return;
        }
        let hud = Hud::of(&s.th);
        let taken = arrivals::taken(r, snap, &mesh, &cam);
        markers(r, nav, &mesh, &cam, &taken, |id, [x, y], label| {
            let action = ShellHitV1::Spatial(Action::Focus(id));
            let selected = nav.selected == Some(id) || snap.ui.hover == action;
            let light = if selected { hud.mark } else { hud.live };
            paint::fill_circle(s, x, y, 8., hud.ground, 214);
            paint::ring(s, x, y, if selected { 10. } else { 7. }, 1.45, light, 245);
            paint::fill_circle(s, x, y, 2.8, light, 255);
            hud.plate(s, label, if selected { hud.mark } else { hud.line });
            let words = if selected { hud.ink } else { hud.soft };
            text(s, label, name(nav.world, id), words, 12);
        });
        arrivals::draw(s, r, snap, &mesh, &cam);
        status(s, r, snap, l.motion);
        if let Some(panel) = chart(r, nav) {
            draw_chart(s, panel, snap);
        }
    });
    s.th.accent = follows;
}

#[cfg(test)]
#[test]
fn even_one_visible_row_tracks_each_link_and_points_at_the_same_destination() {
    use super::{Navigation, ShellUiV1, ShellViewV1};
    let mut ui = ShellUiV1 {
        view: ShellViewV1::City,
        ..ShellUiV1::REST
    };
    Navigation::apply(&mut ui, Action::Scene(World::Internet));
    Navigation::apply(&mut ui, Action::Page(29));
    let panel = chart(
        ShellRect {
            x: 55,
            y: 23,
            w: 500,
            h: 332,
        },
        &ui.spatial,
    )
    .unwrap();
    let mut mask = 0u32;
    for _ in 0..7 {
        let id = ui.spatial.chosen_link().unwrap();
        let mut shown = None;
        chart_actions(panel, &ui.spatial, |r, action, _| {
            assert!(r.x >= panel.x && r.right() <= panel.right() && r.bottom() <= panel.bottom());
            if r.y >= panel.y + 168 {
                assert_eq!(shown, None);
                shown = Some(action);
            }
        });
        assert_eq!(shown, Some(Action::Page(id)));
        mask |= 1 << id;
        Navigation::apply(&mut ui, Action::Link(true));
    }
    assert_eq!(mask.count_ones(), 7);
    assert_eq!(ui.spatial.page_id(), Some(29));
    assert_eq!(ui.spatial.take_page_request(), None);
}
