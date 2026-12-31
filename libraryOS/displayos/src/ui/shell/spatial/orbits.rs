//! Read-only instrument in front of the Nexus. The orbit is in the
//! city's camera coordinates. Its depth and light are visual cues only.
//! A sphere always belongs to one full process ID from one real table.
use super::super::{
    ShellHitV1, ShellProcessListV1, ShellProcessV1, ShellRect, ShellSnapshotV1, format,
    paint::{self, Rgb, Surface},
    processes,
};
use super::{Action, camera::Camera, hud::Hud, wires};

const PER_PAGE: usize = 10;
// The light of the spheres and of their orbit in the scene.
const PEARL: Rgb = [237, 250, 255];
const ICE: Rgb = [98, 232, 255];
const GOLD: Rgb = [255, 207, 119];
const LILAC: Rgb = [189, 179, 255];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Selection {
    // A Processes view from minutes ago can still be in the shared slot.
    prior: u32,
    pid: Option<u32>,
}

impl Selection {
    pub(super) fn open() -> Self {
        Self {
            prior: processes::observed(|generation, _| generation),
            pid: None,
        }
    }

    pub(super) fn choose(&mut self, action: Action) {
        processes::observed(|generation, list| self.select(action, generation, list));
    }

    fn position(&self, list: &ShellProcessListV1) -> Option<usize> {
        match self.pid {
            Some(pid) => list.rows().position(|row| row.pid == pid),
            None => (!list.is_empty()).then_some(0),
        }
    }

    fn select(&mut self, action: Action, generation: u32, list: &ShellProcessListV1) {
        let count = list.len();
        if generation == 0 || generation == self.prior || count == 0 {
            return;
        }
        let at = self.position(list);
        self.pid = match action {
            Action::Process(pid) if list.rows().any(|row| row.pid == pid) => Some(pid),
            Action::Next(forward) => {
                // Keep a vanished selection visible as such until the user
                // chooses again. A reused row index cannot change the PID.
                let i = if forward {
                    at.map_or(0, |i| (i + 1) % count)
                } else {
                    (at.unwrap_or(0) + count - 1) % count
                };
                list.rows().nth(i).map(|row| row.pid)
            }
            _ => return,
        };
    }

    fn read(
        self,
        visible: u32,
        current: u32,
        list: &ShellProcessListV1,
        slots: usize,
    ) -> Option<Page> {
        if current == 0 || current == self.prior || current != visible {
            return None;
        }
        let selected = self.position(list);
        let start = selected.unwrap_or(0) / slots * slots;
        let mut page = Page {
            rows: [None; PER_PAGE],
            selected,
            start,
            count: list.len(),
            more: list.more(),
        };
        for (slot, row) in page
            .rows
            .iter_mut()
            .zip(list.rows().skip(start).take(slots))
        {
            *slot = Some(*row);
        }
        Some(page)
    }
}

struct Page {
    rows: [Option<ShellProcessV1>; PER_PAGE],
    selected: Option<usize>,
    start: usize,
    count: usize,
    more: u32,
}

impl Page {
    fn visible(snap: &ShellSnapshotV1, slots: usize) -> Option<Self> {
        if !snap.live || !snap.ui.spatial.orbiting() {
            return None;
        }
        let selection = snap.ui.spatial.orbits?;
        processes::observed(|id, list| selection.read(snap.process_list, id, list, slots))
    }

    fn active(&self) -> Option<ShellProcessV1> {
        self.rows[self.selected? - self.start]
    }
}

#[derive(Clone, Copy)]
struct Moon {
    x: f32,
    y: f32,
    r: f32,
}

impl Moon {
    fn label(self, pid: u32) -> ShellRect {
        let w = match pid {
            ..=99 => 57,
            ..=99_999 => 78,
            _ => 112,
        };
        ShellRect {
            x: self.x as i32 - w / 2,
            y: (self.y + self.r) as i32 - 2,
            w,
            h: 21,
        }
    }

    fn target(self, pid: u32, x: i32, y: i32) -> bool {
        let dx = x as f32 - self.x;
        let dy = y as f32 - self.y;
        let radius = self.r.max(12.) + 3.;
        self.label(pid).contains(x, y) || dx * dx + dy * dy <= radius * radius
    }
}

struct Orbit<'a> {
    camera: &'a Camera,
    axis: [f32; 3],
    offset: f32,
    radius: f32,
}

fn card(area: ShellRect) -> Option<ShellRect> {
    wires::panels(area).map(|(processes, _)| processes)
}

impl<'a> Orbit<'a> {
    fn new(area: ShellRect, panel: ShellRect, camera: &'a Camera) -> Option<Self> {
        // Fit a tilted ellipse in the clear space. In units where the
        // centre lies at depth 1, z = 1 - d sin(t). Perspective moves
        // the centre and stretches the near side. Compensate *before*
        // projecting so the two extrema land on the requested margins.
        let radius = (area.w.min(area.h) as f32 / 24.).clamp(12., 32.);
        let reach = radius * 1.34;
        let top = (area.y + 85) as f32 + reach;
        let bottom = (panel.y - 29) as f32 - reach;
        let rx = area.w as f32 * 0.5 - 66.;
        let ry = (bottom - top) * 0.5;
        if rx < 34. || ry < 34. {
            return None;
        }
        let f = camera.focal;
        let cy = (top + bottom) * 0.5 - area.y as f32 - area.h as f32 * 0.5;
        let d = (rx / f * 0.66).min(0.24);
        Some(Self {
            camera,
            axis: [rx * libm::sqrtf(1. - d * d) / f, (ry - cy * d) / f, d],
            offset: (cy - ry * d) / f,
            radius: radius / f,
        })
    }

    fn point(&self, phase: f32) -> Moon {
        let (sn, cs) = libm::sincosf(phase);
        let [a, b, d] = self.axis;
        let z = 1. - d * sn;
        let [x, y] = self.camera.screen([a * cs, self.offset + b * sn, z]);
        Moon {
            x,
            y,
            r: self.camera.focal * self.radius / z,
        }
    }

    fn moon(&self, i: usize, slots: usize) -> Moon {
        self.point(core::f32::consts::PI + core::f32::consts::TAU * i as f32 / slots as f32)
    }

    // Reserve the longest PID label as well as its hit area. The last
    // page can be shorter. Verify every number of equally spaced spheres.
    fn capacity(&self) -> usize {
        let mut bounds = [ShellRect::EMPTY; PER_PAGE];
        for count in 2..=PER_PAGE {
            let mut clear = true;
            for i in 0..count {
                let m = self.moon(i, count);
                let r = (m.r as i32 + 11).max(17);
                let bound = ShellRect {
                    x: m.x as i32 - 59,
                    y: m.y as i32 - r,
                    w: 118,
                    h: 2 * r + 13,
                };
                if bounds[..i].iter().any(|b| b.intersects(bound)) {
                    clear = false;
                    break;
                }
                bounds[i] = bound;
            }
            if !clear {
                return count - 1;
            }
        }
        PER_PAGE
    }
}

/// Keep procedural highlights inside small quads on both renderers.
fn glow(s: &mut Surface<'_>, x: f32, y: f32, r: f32, light: Rgb, alpha: u8) {
    let n = r as i32 + 2;
    let area = ShellRect {
        x: x as i32 - n,
        y: y as i32 - n,
        w: 2 * n,
        h: 2 * n,
    };
    paint::radial_glow(s, area, x, y, r, light, alpha, (0., 0.));
}

fn sphere(s: &mut Surface<'_>, m: Moon, row: &ShellProcessV1, selected: bool, hot: bool, t: f32) {
    let Moon { x, y, r } = m;
    let light = if selected {
        GOLD
    } else if row.waiting {
        LILAC
    } else {
        ICE
    };
    let dark = if selected {
        [122, 50, 20]
    } else {
        [13, 41, 103]
    };
    glow(
        s,
        x,
        y,
        r * 2.1,
        light,
        if selected || hot { 124 } else { 68 },
    );
    paint::fill_circle(s, x, y, r, dark, 217);
    // First the cool earthshine, then a warm grazing light across the
    // opposite limb, a reflected point, and the thin atmospheric rim.
    glow(s, x + r * 0.19, y + r * 0.57, r * 0.39, light, 116);
    glow(s, x - r * 0.25, y - r * 0.26, r * 0.65, light, 236);
    paint::ring(s, x, y, r - 1.4, 2.2, light, 89);
    paint::ring(s, x, y, r, 1.25, light, 246);
    paint::fill_circle(
        s,
        x - 0.42 * r,
        y - 0.5 * r,
        (r * 0.11).max(1.5),
        PEARL,
        238,
    );
    paint::fill_circle(s, x - 0.18 * r, y - 0.67 * r, 1., PEARL, 217);
    if selected || hot {
        paint::ring(s, x, y, r + 4.5, 1., light, 183);
        let angle = core::f32::consts::PI * 1.66 + libm::sinf(t) * 0.32;
        let (sn, cs) = libm::sincosf(angle);
        let u = x + cs * (r + 4.5);
        let v = y + sn * (r + 4.5);
        glow(s, u, v, 8.5, light, 240);
        paint::fill_circle(s, u, v, 1.85, PEARL, 255);
    }
    let tag = m.label(row.pid);
    let hud = Hud::of(&s.th);
    let edge = if selected {
        hud.mark
    } else if hot {
        hud.live
    } else {
        hud.line
    };
    hud.plate(s, tag, edge);
    let title = format::text(format_args!("PID {}", row.pid));
    let style =
        s.th.text(12, if selected { hud.ink } else { hud.soft })
            .semibold();
    let from = tag.x + ((tag.w - paint::measure(title.as_str(), style)) / 2).max(2);
    paint::text(
        s,
        from,
        tag.y + 2,
        style,
        title.as_str(),
        tag.right() - from - 1,
    );
}

fn cpu(value: Option<u16>) -> format::ShellText {
    match value {
        Some(v) => format::text(format_args!("CPU {}.{}%", v / 10, v % 10)),
        None => format::plain("CPU 未計測"),
    }
}

fn information(s: &mut Surface<'_>, r: ShellRect, view: Option<&Page>, missing: Option<u32>) {
    let hud = Hud::of(&s.th);
    hud.plate(s, r, hud.line);
    let (Some(page), Some(row)) = (view, view.and_then(Page::active)) else {
        let note = match (view, missing) {
            (None, _) => format::plain("プロセス表を確認中"),
            (Some(_), Some(pid)) => format::text(format_args!("PID {pid} は一覧にありません")),
            _ => format::plain("表示できるプロセスなし"),
        };
        paint::text(
            s,
            r.x + 12,
            paint::text_top(r.y + r.h / 2, 14),
            s.th.text(14, hud.soft),
            note.as_str(),
            r.w - 24,
        );
        return;
    };
    let state = if row.waiting {
        "待機中"
    } else {
        "実行可能"
    };
    let color = if row.waiting { hud.soft } else { hud.ok };
    let share = cpu(row.cpu_permille);
    let t = r.y + if r.h > 43 { 9 } else { 3 };
    let title = if row.name.is_empty() {
        row.kind.name()
    } else {
        row.name.as_str()
    };
    let name = format::text(format_args!("PID {}   {}", row.pid, title));
    let index = page.selected.unwrap_or(0) + 1;
    let position = if page.more == 0 {
        format::text(format_args!("{index} / {}", page.count))
    } else if r.w >= 354 {
        format::text(format_args!(
            "{index} / {}   ほか {} 件",
            page.count, page.more
        ))
    } else {
        format::text(format_args!("{index} / {} +", page.count))
    };
    let with_count = r.w >= 225;
    let title_width = if with_count {
        let n = paint::text_right(
            s,
            r.right() - 15,
            t + 2,
            s.th.text(12, hud.soft),
            position.as_str(),
            r.w / 2,
        );
        r.w - n - 44
    } else {
        r.w - 24
    };
    paint::text(
        s,
        r.x + 12,
        t,
        s.th.text(15, hud.ink).semibold(),
        name.as_str(),
        title_width,
    );
    let baseline = r.bottom() - if r.h > 43 { 26 } else { 19 };
    let details = if r.w >= 280 {
        format::text(format_args!(
            "{state}     {} スレッド     {}",
            row.threads,
            share.as_str()
        ))
    } else {
        format::text(format_args!("{state}    {}", share.as_str()))
    };
    paint::fill_circle(s, (r.x + 16) as f32, (baseline + 9) as f32, 3.2, color, 248);
    paint::text(
        s,
        r.x + 27,
        baseline,
        s.th.text(12, hud.soft),
        details.as_str(),
        r.w - 34,
    );
}

pub(super) fn pick(
    area: ShellRect,
    snap: &ShellSnapshotV1,
    camera: &Camera,
    x: i32,
    y: i32,
) -> Option<Action> {
    let orbit = Orbit::new(area, card(area)?, camera)?;
    let page = Page::visible(snap, orbit.capacity())?;
    let n = page.rows.iter().flatten().count();
    for (i, row) in page.rows.iter().flatten().enumerate() {
        if orbit.moon(i, n).target(row.pid, x, y) {
            return Some(Action::Process(row.pid));
        }
    }
    None
}

pub(super) fn draw(s: &mut Surface<'_>, area: ShellRect, snap: &ShellSnapshotV1, camera: &Camera) {
    let Some(panel) = card(area) else {
        if area.h > 147 {
            let hud = Hud::of(&s.th);
            let note = ShellRect {
                x: area.x + 6,
                y: area.y + 69,
                w: (area.w - 12).min(84),
                h: 22,
            };
            hud.plate(s, note, hud.line);
            paint::text(
                s,
                area.x + 10,
                area.y + 72,
                s.th.text(12, hud.ink),
                "P で閉じる",
                area.w - 20,
            );
        }
        return;
    };
    let orbit = Orbit::new(area, panel, camera);
    let page = Page::visible(snap, orbit.as_ref().map_or(1, Orbit::capacity));
    if let (Some(o), Some(page)) = (&orbit, &page)
        && page.count != 0
    {
        let mut last = o.point(0.);
        for i in 1..=112 {
            let phase = core::f32::consts::TAU * i as f32 / 112.;
            let m = o.point(phase);
            let a = (last.x, last.y);
            let b = (m.x, m.y);
            paint::line(s, a, b, 3., [24, 79, 137], 108);
            paint::line(s, a, b, 1.1, ICE, (140. + 62. * libm::sinf(phase)) as u8);
            last = m;
        }
        let n = page.rows.iter().flatten().count();
        let t = (snap.anim_ms % 6000) as f32 * (core::f32::consts::TAU / 6000.);
        for (i, row) in page.rows.iter().flatten().enumerate() {
            let m = o.moon(i, n);
            let hot = snap.ui.hover == ShellHitV1::Spatial(Action::Process(row.pid));
            sphere(s, m, row, page.selected == Some(page.start + i), hot, t);
        }
    }
    if let Some((_, Some(channel))) = wires::panels(area) {
        wires::draw(s, channel, snap);
    }
    information(
        s,
        panel,
        page.as_ref(),
        snap.ui.spatial.orbits.and_then(|o| o.pid),
    );
}

#[cfg(test)]
mod tests {
    use super::super::super::{ShellNameV1, ShellProcessKindV1, ShellProcessSeenV1};
    use super::super::{Navigation, World};
    use super::*;

    fn row(pid: u32) -> ShellProcessSeenV1 {
        ShellProcessSeenV1 {
            pid,
            group: pid,
            waiting: pid % 2 == 0,
            name: ShellNameV1::EMPTY,
            kind: ShellProcessKindV1::Program,
            stamp: None,
            cpu_permille: None,
        }
    }

    #[test]
    fn full_pids_are_never_rebound_to_a_slot_or_a_replacement() {
        let list = ShellProcessListV1::of(&[row(2), row(4104), row(4105)], 0);
        let mut cursor = Selection {
            prior: 7,
            pid: None,
        };
        for (seen, current) in [(7, 7), (7, 8), (8, 9), (0, 0)] {
            assert!(cursor.read(seen, current, &list, 2).is_none());
        }
        cursor.select(Action::Next(true), 7, &list);
        assert_eq!(cursor.pid, None);
        cursor.select(Action::Next(true), 8, &list);
        assert_eq!(cursor.pid, Some(4104));
        let current = ShellProcessListV1::of(&[row(2), row(8200), row(4105)], 0);
        let missing = cursor.read(9, 9, &current, 2).unwrap();
        assert!(missing.active().is_none());
        cursor.select(Action::Process(4104), 9, &current);
        assert_eq!(cursor.pid, Some(4104));
        cursor.select(Action::Next(false), 9, &current);
        let page = cursor.read(9, 9, &current, 2).unwrap();
        assert_eq!((page.start, page.active().unwrap().pid), (2, 8200));
        cursor.select(Action::Process(4105), 9, &current);
        assert_eq!(cursor.pid, Some(4105));
        assert_ne!(cpu(None), cpu(Some(0)));
        assert_eq!(cpu(Some(1689)).as_str(), "CPU 168.9%");
    }

    #[test]
    fn every_retained_row_is_reachable_and_overflow_is_explicit() {
        let entries = core::array::from_fn::<_, 77, _>(|i| row(4102 + i as u32));
        let list = ShellProcessListV1::of(&entries, 9);
        for slots in 1..=PER_PAGE {
            let mut cursor = Selection {
                prior: 12,
                pid: None,
            };
            for i in 0..64 {
                let page = cursor.read(13, 13, &list, slots).unwrap();
                assert_eq!((page.count, page.more), (64, 22));
                assert_eq!(page.active().unwrap().pid, 4102 + i);
                cursor.select(Action::Next(true), 13, &list);
            }
            assert_eq!(cursor.pid, Some(4102));
        }
    }

    #[test]
    fn at_every_page_length_labels_and_spheres_are_disjoint_in_the_clear_view() {
        let mesh = World::Nexus.mesh().unwrap();
        for (w, h) in [
            (196, 190),
            (212, 365),
            (350, 630),
            (861, 634),
            (1254, 424),
            (1440, 860),
            (3500, 2036),
        ] {
            let area = ShellRect { x: 48, y: 36, w, h };
            let camera = Camera::new(area, &mesh, &Navigation::REST, 0);
            let panel = card(area).unwrap();
            let Some(o) = Orbit::new(area, panel, &camera) else {
                assert!(w < 200 || h < 330);
                continue;
            };
            let cap = o.capacity();
            if w == 861 {
                assert!(cap >= 6);
            }
            for n in 1..=cap {
                for i in 0..n {
                    let m = o.moon(i, n);
                    let tag = m.label(u32::MAX);
                    assert!(tag.x >= area.x && tag.right() <= area.right());
                    assert!(tag.bottom() <= panel.y && m.y - m.r > (area.y + 65) as f32);
                    assert!(m.target(u32::MAX, tag.x + 1, tag.y + 3));
                    for j in 0..n {
                        let other = o.moon(j, n);
                        assert_eq!(i == j, other.target(u32::MAX, m.x as i32, m.y as i32));
                        assert_eq!(i == j, other.label(u32::MAX).intersects(tag));
                    }
                }
            }
        }
    }
}
