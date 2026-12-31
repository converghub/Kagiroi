//! What the window shows: the things of `desk` put in their places, and what
//! lies where for the pointer.

use super::album::{Album, LONG_HEAD, Use};
use super::art::{self, Band, Folder, Rgb, Shown, Side};
use super::desk::{BAND_H, Deed, Desk, FLIGHT_MS, GROWS, PITCH, Slot, Where, Zone};
use super::field::Field;
use super::kinds::{self, File, Kind};
use super::look::Look;
use super::paint::{Area, Scene, Shape, fitted};
use super::signs::{Ink, Sign};
use crate::ui::shell::{Place, mix};
use crate::ui::text::vector::{self, VectorTextStyle};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec::Vec;

/// Where the letters of the line that is written lie, for the pointer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Written {
    pub x: i32,
    /// The first letter that is seen.
    pub first: usize,
    pub style: VectorTextStyle,
}

const HEAD: u8 = 1;
const RAIL: u8 = 2;
const PANE: u8 = 3;
const CARD: u8 = 4;
const SIDE: u8 = 5;
const LARGE: u8 = 6;
const CARRY: u8 = 7;
const TOAST: u8 = 8;
const MENU: u8 = 9;
const ASKED: u8 = 10;
const LINE: u8 = 11;

const fn id(group: u8, one: u32, part: u8) -> u64 {
    (group as u64) << 40 | (one as u64) << 8 | part as u64
}

/// What shows that something cannot be taken back.
const RED: Rgb = [0xD8, 0x44, 0x3C];
/// A message has the same colors in every look.
const NOTE: Rgb = [0x1F, 0x1F, 0x22];
const NOTE_INK: Rgb = [0xED, 0xED, 0xEF];

/// How much of a band is whole before it comes apart into dots.
const WHOLE: f32 = 0.46;
/// No band at the right is higher.
const BAND_MOST: f32 = 104.0;
/// The folder at the right of the window: how high it is, how much more than
/// usual there may be for it, and how much of that it takes.
const LEAD_HIGH: f32 = 132.0;
const LEAD_MORE: f32 = 72.0;
const LEAD_GROWS: f32 = 0.6;
/// Several picked files lie there: how much of its width the largest takes,
/// and how high that is for its own width.
const LEAF_WIDE: f32 = 0.8;
const LEAF_TALL: f32 = 1.15;

fn part(v: f32) -> f32 {
    v.clamp(0.0, 1.0)
}

/// Fast at first, slow at its end.
fn eased(v: f32) -> f32 {
    let left = 1.0 - part(v);
    1.0 - left * left * left
}

fn between(a: Place, b: Place, v: f32) -> Place {
    let way = |a: f32, b: f32| a + (b - a) * v;
    Place::new(way(a.x, b.x), way(a.y, b.y), way(a.w, b.w), way(a.h, b.h))
}

/// The sign of a folder that is called so.
fn sign_of(name: &str) -> Sign {
    match name.to_lowercase().as_str() {
        "写真" | "画像" | "ピクチャ" | "pictures" | "photos" | "images" => Sign::Picture,
        "動画" | "映像" | "ムービー" | "videos" | "movies" => Sign::Film,
        "文書" | "書類" | "ドキュメント" | "documents" => Sign::Paper,
        "音楽" | "ミュージック" | "music" => Sign::Music,
        "開発" | "コード" | "projects" | "src" | "code" | "dev" => Sign::Code,
        "ダウンロード" | "downloads" => Sign::Down,
        _ => Sign::Folder,
    }
}

pub const fn sign_of_kind(kind: Kind) -> Sign {
    match kind {
        Kind::Folder => Sign::Folder,
        Kind::Photo => Sign::Picture,
        Kind::Film => Sign::Film,
        Kind::Music => Sign::Music,
        Kind::Text | Kind::Paper | Kind::Other => Sign::Paper,
        Kind::Table => Sign::Table,
        Kind::Code | Kind::Program => Sign::Code,
        Kind::Pack => Sign::Pack,
        Kind::Link => Sign::Link,
    }
}

struct View<'a> {
    desk: &'a Desk,
    look: Look,
    album: Album,
    scene: Scene,
    zones: Vec<(Area, Zone)>,
    deeds: Vec<Deed>,
    written: Option<Written>,
    /// So much more than usual the picture of the place is to be high.
    lead: Option<f32>,
}

/// The window as it is now. What lies where is told to `desk`.
pub fn show(desk: &mut Desk) -> Scene {
    let look = desk.look;
    let none = Album::new(look.stuff(), look.px(1.0));
    let mut album = core::mem::replace(&mut desk.album, none);
    album.begin();
    desk.unfold(&mut album);
    let mut view = View {
        scene: Scene::new(desk.size, desk.frame().pane),
        desk,
        look,
        album,
        zones: Vec::new(),
        deeds: Vec::new(),
        written: None,
        lead: None,
    };
    view.all();
    let View {
        album,
        scene,
        zones,
        deeds,
        written,
        lead,
        ..
    } = view;
    desk.album = album;
    desk.zones = zones;
    desk.deeds = deeds;
    desk.written = written;
    if let Some(lead) = lead
        && lead != desk.lead_to
    {
        desk.lead_to = lead;
        desk.moving = true;
    }
    scene
}

impl View<'_> {
    fn all(&mut self) {
        let frame = self.desk.frame();
        let (w, h) = self.desk.size;
        let whole = Place::new(0.0, 0.0, w as f32, h as f32);
        self.scene
            .fill(id(HEAD, 0, 0), whole, 0.0, self.look.ground, 1.0);
        self.head();
        let hidden = self
            .desk
            .large
            .as_ref()
            .is_some_and(|large| large.v >= 1.0 && !large.closing);
        if !hidden {
            if self.desk.has_rail() {
                self.rail(frame.rail);
            }
            self.pane(frame.pane);
            if self.desk.has_side() {
                self.side(frame.side);
            }
        }
        self.large();
        self.carry();
        self.toast();
        self.menu();
        self.question();
        self.candidates();
    }

    fn u(&self, v: f32) -> f32 {
        self.look.px(v)
    }

    /// What a press there means. A card that is partly scrolled away is
    /// pressed where it can be seen.
    fn zone(&mut self, at: Place, zone: Zone) {
        let mut area = Area::of(at);
        if self.scene.inside {
            area = area.within(self.desk.frame().pane);
        }
        if !area.is_empty() {
            self.zones.push((area, zone));
        }
    }

    /// How far the light of a button under the pointer has come up.
    fn warm(&self, zone: Zone) -> f32 {
        if self.desk.hover != zone || self.desk.carry.is_some() {
            return 0.0;
        }
        match self.desk.since(zone) {
            Some(ms) => eased(ms as f32 / 130.0),
            None => 1.0,
        }
    }

    fn text(&self, em: f32, color: Rgb) -> VectorTextStyle {
        self.look.text(em, color)
    }

    /// A color that is only partly there, on what lies below it.
    fn faint(&self, color: Rgb, under: Rgb, strength: f32) -> Rgb {
        mix(under, color, part(strength))
    }

    /// A sign with its middle there.
    fn sign(&mut self, id: u64, sign: Sign, (cx, cy): (f32, f32), size: f32, ink: Ink, zone: Zone) {
        let size = libm::roundf(size);
        let at = Place::new(
            libm::roundf(cx - size / 2.0),
            libm::roundf(cy - size / 2.0),
            size,
            size,
        );
        let moved_ms = self.desk.moved(zone, sign);
        self.scene.add(
            id,
            Shape::Sign {
                sign,
                at,
                ink,
                moved_ms,
            },
        );
    }

    fn ink(&self, line: Rgb, strength: f32) -> Ink {
        Ink {
            line,
            strength,
            tone: self.look.tone,
            lit: strength,
        }
    }

    /// A button with nothing but a sign on it.
    fn button(&mut self, one: u32, at: Place, zone: Zone, sign: Sign, rest: f32, live: bool) {
        let look = self.look;
        let warm = if live { self.warm(zone) } else { 0.0 };
        let strength = rest + (0.15 - rest) * warm;
        self.scene
            .fill(id(HEAD, one, 0), at, look.px(8.0), look.ink, strength);
        let color = mix(look.soft, look.ink, if rest > 0.0 { 1.0 } else { warm });
        let ink = self.ink(color, if live { 1.0 } else { 0.34 });
        let middle = (at.x + at.w / 2.0, at.y + at.h / 2.0);
        self.sign(id(HEAD, one, 1), sign, middle, look.px(19.0), ink, zone);
        if live {
            self.zone(at, zone);
        }
    }

    // ---- The header.

    fn head(&mut self) {
        let look = self.look;
        let desk = self.desk;
        let head = desk.frame().head.place();
        self.zone(head, Zone::Head);
        let middle = look.whole(22.0);
        let size = look.whole(32.0);
        let y = middle - size / 2.0;
        let gap = look.whole(8.0);
        let wide = head.w / look.px(1.0);

        let mut right = head.w - look.whole(6.0);
        let grows = if desk.grown { Sign::Restore } else { Sign::Max };
        for (one, zone, sign) in [
            (1, Zone::Close, Sign::Close),
            (2, Zone::Grow, grows),
            (3, Zone::Shrink, Sign::Min),
        ] {
            right -= size;
            let at = Place::new(right, y, size, size);
            let warm = self.warm(zone);
            let closes = zone == Zone::Close;
            let (color, strength) = if closes { (RED, 1.0) } else { (look.ink, 0.12) };
            self.scene
                .fill(id(HEAD, one, 0), at, look.px(8.0), color, strength * warm);
            let lit = if closes { [255; 3] } else { look.ink };
            let line = mix(look.soft, lit, warm);
            let place = (right + size / 2.0, middle);
            let ink = self.ink(line, 1.0);
            self.sign(id(HEAD, one, 1), sign, place, look.px(18.0), ink, zone);
            self.zone(at, zone);
            right -= look.whole(2.0);
        }
        right -= look.whole(6.0);

        right = self.segment(right, y, size) - gap;
        if wide > 560.0 {
            right = self.sorting(right, y, size, wide > 820.0) - look.whole(4.0);
        }
        if matches!(desk.at, Where::Folder(_)) && wide > 640.0 {
            right -= size;
            let at = Place::new(right, y, size, size);
            self.button(6, at, Zone::NewFolder, Sign::NewFolder, 0.0, true);
            right -= gap;
        }
        right = self.search(right, y, size, wide) - gap;

        let mut left = look.whole(8.0);
        let live = desk.can_go_up() || desk.large.is_some();
        let at = Place::new(left, y, size, size);
        self.button(5, at, Zone::Back, Sign::Back, 0.06, live);
        left += size + look.whole(6.0);
        self.crumbs(left, right, y, size);
    }

    /// Cards or rows: which of the two is on slides along with the change.
    fn segment(&mut self, right: f32, y: f32, size: f32) -> f32 {
        let look = self.look;
        let (pad, wide) = (look.whole(2.0), look.whole(40.0));
        let all = Place::new(
            right - 2.0 * wide - 3.0 * pad,
            y,
            2.0 * wide + 3.0 * pad,
            size,
        );
        self.scene
            .fill(id(HEAD, 8, 0), all, look.px(9.0), look.ink, 0.04);
        let k = self.desk.k;
        let on = Place::new(
            all.x + pad + (wide + pad) * k,
            y + pad,
            wide,
            size - 2.0 * pad,
        );
        self.scene
            .fill(id(HEAD, 8, 1), on, look.px(7.0), look.ink, 0.11);
        self.scene.add(
            id(HEAD, 8, 2),
            Shape::TopLight {
                at: on,
                radius: look.px(7.0),
                thick: look.hair(),
                strength: if look.light { 0.0 } else { 0.10 },
            },
        );
        for (one, zone, sign) in [(0, Zone::Grid, Sign::Grid), (1, Zone::List, Sign::List)] {
            let at = Place::new(all.x + pad + (wide + pad) * one as f32, y, wide, size);
            let chosen = if one == 1 { k } else { 1.0 - k };
            let warm = self.warm(zone).max(chosen);
            let ink = self.ink(mix(look.soft, look.ink, warm), 1.0);
            let place = (at.x + wide / 2.0, y + size / 2.0);
            let part = 3 + one as u8;
            self.sign(id(HEAD, 8, part), sign, place, look.px(18.0), ink, zone);
            self.zone(at, zone);
        }
        all.x
    }

    fn sorting(&mut self, right: f32, y: f32, size: f32, said: bool) -> f32 {
        let look = self.look;
        let zone = Zone::Sort;
        let open = self.desk.menu.as_ref().is_some_and(|menu| {
            matches!(menu.rows.first().map(|row| row.deed), Some(Deed::Sort(_)))
        });
        let warm = if open { 1.0 } else { self.warm(zone) };
        let color = mix(look.soft, look.ink, warm);
        let style = self.text(14.0, self.faint(color, look.ground, 1.0));
        let text = self.desk.order.said();
        let long = if said {
            vector::measure(text, style) as f32 + look.px(7.0)
        } else {
            0.0
        };
        let pad = look.px(10.0);
        let sign = look.px(18.0);
        let wide = libm::roundf(2.0 * pad + sign + long);
        let at = Place::new(right - wide, y, wide, size);
        self.scene
            .fill(id(HEAD, 7, 0), at, look.px(8.0), look.ink, 0.10 * warm);
        let middle = y + size / 2.0;
        let ink = self.ink(color, 1.0);
        self.sign(
            id(HEAD, 7, 1),
            Sign::Sort,
            (at.x + pad + sign / 2.0, middle),
            sign,
            ink,
            zone,
        );
        if said {
            let x = at.x + pad + sign + look.px(7.0);
            self.scene
                .words(id(HEAD, 7, 2), (x, middle), wide, style, text);
        }
        self.zone(at, zone);
        at.x
    }

    fn search(&mut self, right: f32, y: f32, size: f32, window: f32) -> f32 {
        let look = self.look;
        let desk = self.desk;
        let zone = Zone::Search;
        let most = if window > 900.0 {
            (200.0, 280.0)
        } else if window > 700.0 {
            (150.0, 220.0)
        } else {
            (110.0, 180.0)
        };
        let wide = look.whole(most.0 + (most.1 - most.0) * desk.wide);
        let at = Place::new(right - wide, y, wide, size);
        let warm = self.warm(zone);
        let on = desk.searching;
        let strength = if on { 0.08 } else { 0.035 + 0.045 * warm };
        self.scene
            .fill(id(HEAD, 9, 0), at, look.px(8.0), look.ink, strength);
        if on {
            self.scene.add(
                id(HEAD, 9, 1),
                Shape::Ring {
                    at,
                    radius: look.px(8.0),
                    thick: look.px(1.5).max(1.0),
                    color: look.ink,
                    strength: 0.34,
                },
            );
        }
        let middle = y + size / 2.0;
        let color = mix(look.soft, look.ink, warm.max(f32::from(u8::from(on))));
        let ink = self.ink(color, 1.0);
        self.sign(
            id(HEAD, 9, 2),
            Sign::Search,
            (at.x + look.px(19.0), middle),
            look.px(18.0),
            ink,
            zone,
        );
        self.zone(at, zone);
        let clears = !desk.search.is_empty();
        let x = at.x + look.whole(34.0);
        let end = at.x + at.w - look.whole(if clears { 34.0 } else { 10.0 });
        let line = Place::new(x, y, end - x, size);
        let under = mix(look.ground, look.ink, strength);
        if desk.search.is_empty() && !on {
            let style = self.text(14.0, mix(under, look.soft, 0.92));
            let text = fitted("名前か中身でさがす", style, line.w as i32, 0);
            self.scene
                .words(id(HEAD, 9, 3), (x, middle), line.w, style, &text);
        } else {
            let style = self.text(14.0, look.ink);
            self.line(1, &desk.search, line, style, on);
        }
        if clears {
            let own = look.whole(24.0);
            let cross = Place::new(
                at.x + at.w - own - look.whole(5.0),
                middle - own / 2.0,
                own,
                own,
            );
            let warm = self.warm(Zone::Clear);
            self.scene
                .fill(id(HEAD, 9, 4), cross, own / 2.0, look.ink, 0.12 * warm);
            let ink = self.ink(mix(look.soft, look.ink, warm), 1.0);
            let place = (cross.x + own / 2.0, middle);
            self.sign(
                id(HEAD, 9, 5),
                Sign::Cross,
                place,
                look.px(15.0),
                ink,
                Zone::Clear,
            );
            self.zone(cross, Zone::Clear);
        }
        at.x
    }

    fn crumbs(&mut self, left: f32, right: f32, y: f32, size: f32) {
        let look = self.look;
        let mut names: Vec<(Option<u8>, String)> = match &self.desk.at {
            Where::Bin => alloc::vec![(None, String::from("ゴミ箱"))],
            Where::Found(words) => alloc::vec![
                (Some(0), String::from("ホーム")),
                (None, format!("「{words}」で見つかった物")),
            ],
            Where::Folder(_) => self
                .desk
                .crumbs()
                .into_iter()
                .enumerate()
                .map(|(at, (_, name))| (Some(at as u8), name))
                .collect(),
        };
        let pad = look.whole(8.0);
        let step = look.whole(16.0);
        let style = self.text(15.0, look.soft);
        let last = look.strong(style);
        let room = right - left;
        let long = |names: &[(Option<u8>, String)]| -> f32 {
            names
                .iter()
                .enumerate()
                .map(|(at, (_, name))| {
                    let style = if at + 1 == names.len() { last } else { style };
                    vector::measure(name, style) as f32 + 2.0 * pad + step
                })
                .sum::<f32>()
                - step
        };
        // What lies between the first and the last gives way.
        while names.len() > 2 && long(&names) > room {
            if names[1].1 == "…" {
                names.remove(2);
                if names.len() == 3 && long(&names) > room {
                    names.remove(0);
                    break;
                }
            } else {
                names[1] = (None, String::from("…"));
            }
        }
        if names.len() == 2 && long(&names) > room {
            names.remove(0);
        }
        let middle = y + size / 2.0;
        let mut x = left;
        let many = names.len();
        for (at, (crumb, name)) in names.iter().enumerate() {
            let here = at + 1 == many;
            let zone = crumb.map(Zone::Crumb).filter(|_| !here);
            let warm = zone.map_or(0.0, |zone| self.warm(zone));
            let drop = zone.is_some_and(|zone| self.drops(zone));
            let color = if here {
                look.ink
            } else {
                mix(look.soft, look.ink, warm.max(f32::from(u8::from(drop))))
            };
            let style = if here { last } else { style };
            let style = VectorTextStyle { color, ..style };
            let free = (right - x - 2.0 * pad).max(0.0);
            let wide = (vector::measure(name, style) as f32).min(free);
            let own = Place::new(x, y, wide + 2.0 * pad, size);
            let one = 20 + at as u32;
            if drop {
                self.target(id(HEAD, one, 0), own, look.px(8.0));
            } else {
                self.scene
                    .fill(id(HEAD, one, 0), own, look.px(8.0), look.ink, 0.07 * warm);
            }
            self.scene
                .words(id(HEAD, one, 2), (x + pad, middle), free, style, name);
            if let Some(zone) = zone {
                self.zone(own, zone);
            }
            x += own.w;
            if !here {
                let ink = self.ink(look.soft, 0.7);
                self.sign(
                    id(HEAD, one, 3),
                    Sign::Next,
                    (x + step / 2.0, middle),
                    look.px(14.0),
                    ink,
                    Zone::Nothing,
                );
                x += step;
            }
        }
    }

    /// Whether what is carried goes in there when it is let go.
    fn drops(&self, zone: Zone) -> bool {
        self.desk
            .carry
            .as_ref()
            .and_then(|carry| carry.drop.as_ref())
            .is_some_and(|drop| drop.0 == zone)
    }

    fn target(&mut self, id: u64, at: Place, radius: f32) {
        let look = self.look;
        self.scene.fill(id, at, radius, look.tone, 0.26);
        self.scene.add(
            id + 1,
            Shape::Ring {
                at,
                radius,
                thick: look.px(1.5).max(1.0),
                color: look.tone,
                strength: 1.0,
            },
        );
    }

    // ---- The places at the left.

    fn row(&mut self, one: u32, at: Place, zone: Zone, on: bool) -> f32 {
        let look = self.look;
        if self.drops(zone) {
            self.target(id(RAIL, one, 0), at, look.px(8.0));
            return 1.0;
        }
        let warm = self.warm(zone);
        let strength = if on { 0.08 + 0.03 * warm } else { 0.05 * warm };
        self.scene
            .fill(id(RAIL, one, 0), at, look.px(8.0), look.ink, strength);
        warm.max(f32::from(u8::from(on)))
    }

    fn rail(&mut self, rail: Area) {
        let look = self.look;
        let desk = self.desk;
        let pad = look.whole(5.0);
        let (x, wide) = (rail.x0 as f32 + pad, rail.w() as f32 - 2.0 * pad);
        let edge = look.whole(10.0);
        let sign_x = x + look.px(20.0);
        let text_x = x + look.whole(41.0);
        let end = x + wide - edge;
        let mut y = rail.y0 as f32;
        let here = |path: &[u8]| matches!(&desk.at, Where::Folder(at) if at == path);

        let high = look.whole(46.0);
        let at = Place::new(x, y, wide, high);
        let top_on = here(&desk.top);
        let warm = self.row(0, at, Zone::Home, top_on);
        let ink = self.ink(mix(look.soft, look.ink, warm.max(0.75)), 1.0);
        self.sign(
            id(RAIL, 0, 2),
            Sign::Home,
            (sign_x, y + high / 2.0),
            look.px(20.0),
            ink,
            Zone::Home,
        );
        let name = look.strong(self.text(14.0, look.ink));
        self.scene.words(
            id(RAIL, 0, 3),
            (text_x, y + look.px(15.0)),
            end - text_x,
            name,
            "ホーム",
        );
        if let Some((all, free)) = desk.room {
            let style = self.text(13.0, look.soft);
            let middle = y + look.px(32.0);
            let said = format!("空き {}", kinds::size_said(free));
            let long =
                self.scene
                    .words(id(RAIL, 0, 4), (text_x, middle), end - text_x, style, &said);
            let from = text_x + long + look.px(10.0);
            let thick = look.whole(2.0).max(2.0);
            if end - from > look.px(24.0) {
                let track = Place::new(from, libm::roundf(middle), end - from, thick);
                self.scene
                    .fill(id(RAIL, 0, 5), track, thick / 2.0, look.ink, 0.13);
                let used = 1.0 - free as f32 / all.max(1) as f32;
                let part = Place {
                    w: (track.w * used).max(thick),
                    ..track
                };
                self.scene
                    .fill(id(RAIL, 0, 6), part, thick / 2.0, look.ink, 0.66);
            }
        }
        self.zone(at, Zone::Home);
        y += high + look.whole(1.0);

        let high = look.whole(32.0);
        let at = Place::new(x, y, wide, high);
        let many = (desk.binned > 0).then(|| desk.binned.to_string());
        let on = desk.at == Where::Bin;
        self.place(1, at, Zone::Bin, Sign::Bin, "ゴミ箱", many.as_deref(), on);
        y += high;

        let style = self.text(13.0, look.soft);
        self.scene.words(
            id(RAIL, 2, 0),
            (x + edge, y + look.px(20.0)),
            wide,
            style,
            if desk.rail.is_empty() {
                ""
            } else {
                "フォルダー"
            },
        );
        y += look.whole(32.0);

        let high = look.whole(32.0);
        let gap = look.whole(1.0);
        let room = rail.y1 as f32 - pad - y;
        let fits = (libm::floorf((room + gap) / (high + gap)) as usize).max(1);
        let all = desk.rail.len();
        // More than fit are found in the place they lie in.
        let shown = if all > fits { fits - 1 } else { all };
        for (one, file) in desk.rail.iter().take(shown).enumerate() {
            let at = Place::new(x, y, wide, high);
            let many = (file.count > 0).then(|| file.count.to_string());
            let on = matches!(&desk.at, Where::Folder(at) if kinds::lies_in(at, &file.path));
            self.place(
                10 + one as u32,
                at,
                Zone::Rail(one as u16),
                sign_of(&file.said),
                &file.said,
                many.as_deref(),
                on,
            );
            y += high + gap;
        }
        if all > shown {
            let style = self.text(13.0, look.soft);
            let said = format!("ほかに{}個", all - shown);
            self.scene.words(
                id(RAIL, 3, 0),
                (text_x, y + high / 2.0),
                end - text_x,
                style,
                &said,
            );
        }
    }

    /// A place of one line: its sign, its name and how much it holds.
    #[allow(clippy::too_many_arguments)]
    fn place(
        &mut self,
        one: u32,
        at: Place,
        zone: Zone,
        sign: Sign,
        name: &str,
        many: Option<&str>,
        on: bool,
    ) {
        let look = self.look;
        let warm = self.row(one, at, zone, on);
        let middle = at.y + at.h / 2.0;
        let ink = self.ink(mix(look.soft, look.ink, warm), 1.0);
        let place = (at.x + look.px(20.0), middle);
        self.sign(id(RAIL, one, 2), sign, place, look.px(20.0), ink, zone);
        let end = at.x + at.w - look.whole(10.0);
        let mut left = end;
        if let Some(many) = many {
            let style = self.text(13.0, look.soft);
            let long = vector::measure(many, style) as f32;
            left = end - long;
            self.scene
                .words(id(RAIL, one, 4), (left, middle), long, style, many);
            left -= look.px(8.0);
        }
        let x = at.x + look.whole(41.0);
        let style = self.text(14.0, look.ink);
        let style = if on { look.strong(style) } else { style };
        self.scene
            .words(id(RAIL, one, 3), (x, middle), left - x, style, name);
        self.zone(at, zone);
    }

    // ---- The files.

    fn pane(&mut self, pane: Area) {
        let look = self.look;
        let desk = self.desk;
        let at = pane.place();
        self.scene.add(
            id(PANE, 0, 0),
            Shape::Sheet {
                at,
                radius: look.px(10.0),
                color: look.pane,
            },
        );
        if look.plain {
            let at = Place {
                h: at.h + look.px(20.0),
                ..at
            };
            self.scene.inside = true;
            self.scene.add(
                id(PANE, 0, 1),
                Shape::Ring {
                    at,
                    radius: look.px(10.0),
                    thick: look.hair(),
                    color: look.line,
                    strength: look.line_strength,
                },
            );
        }
        self.zone(at, Zone::Pane);
        self.scene.inside = true;
        for slot in &desk.slots {
            self.slot(slot, pane);
        }
        if desk.files.is_empty() && !desk.slots.iter().any(|slot| slot.stays) {
            self.nothing(at);
        }
        if desk.more > 0 {
            self.rest(pane);
        }
        if let Some(rubber) = desk.rubber {
            let at = rubber.moved(at.x, at.y - desk.scroll);
            self.scene
                .fill(id(PANE, 1, 0), at, look.px(4.0), look.tone, 0.14);
            self.scene.add(
                id(PANE, 1, 1),
                Shape::Ring {
                    at,
                    radius: look.px(4.0),
                    thick: look.hair(),
                    color: look.tone,
                    strength: 0.7,
                },
            );
        }
        self.scroll_bar(pane);
        self.scene.inside = false;
    }

    /// Says why no file is seen.
    fn nothing(&mut self, at: Place) {
        let look = self.look;
        let desk = self.desk;
        let (sign, said, more) = if desk.waiting {
            return;
        } else if let Some(why) = &desk.why {
            (Sign::Cross, "ここは開けません", why.as_str())
        } else {
            match &desk.at {
                Where::Folder(_) => (
                    Sign::Folder,
                    "まだ何も入っていません",
                    "ほかのフォルダーから、ここへコピーできます",
                ),
                Where::Bin => (Sign::Bin, "ゴミ箱は空です", ""),
                Where::Found(_) => (
                    Sign::Search,
                    "見つかりませんでした",
                    "名前の一部や、文書の中の言葉でさがせます",
                ),
            }
        };
        let (cx, cy) = (at.x + at.w / 2.0, at.y + at.h * 0.42);
        let ink = self.ink(look.soft, 0.8);
        self.sign(
            id(PANE, 2, 0),
            sign,
            (cx, cy - look.px(34.0)),
            look.px(56.0),
            ink,
            Zone::Nothing,
        );
        for (part, text, em, color, y) in [
            (1, said, 17.0, look.ink, 22.0),
            (2, more, 14.0, look.soft, 48.0),
        ] {
            let style = self.text(em, color);
            let long = vector::measure(text, style) as f32;
            let x = (cx - long / 2.0).max(at.x + look.px(8.0));
            self.scene.words(
                id(PANE, 2, part),
                (x, cy + look.px(y)),
                at.w - look.px(16.0),
                style,
                text,
            );
        }
    }

    /// Not all of the files could be shown.
    fn rest(&mut self, pane: Area) {
        let look = self.look;
        let desk = self.desk;
        if desk.scroll + (pane.h() as f32) < desk.high - look.px(4.0) {
            return;
        }
        let said = format!("ほかに{}個あります", desk.more);
        let style = self.text(13.0, look.soft);
        self.scene.words(
            id(PANE, 3, 0),
            (
                pane.x0 as f32 + look.px(12.0),
                pane.y1 as f32 - look.px(14.0),
            ),
            pane.w() as f32,
            style,
            &said,
        );
    }

    fn scroll_bar(&mut self, pane: Area) {
        let look = self.look;
        let desk = self.desk;
        if desk.deep() <= 0.0 {
            return;
        }
        let (at, high) = desk.thumb();
        let hold = Place::new(
            pane.x1 as f32 - look.px(9.0),
            pane.y0 as f32,
            look.px(9.0),
            pane.h() as f32,
        );
        let warm = self.warm(Zone::Bar);
        let wide = look.whole(3.0 + 3.0 * warm);
        let edge = look.px(3.0);
        let thumb = Place::new(
            pane.x1 as f32 - wide - look.px(2.0),
            pane.y0 as f32 + at + edge,
            wide,
            (high - 2.0 * edge).max(wide),
        );
        self.scene.fill(
            id(PANE, 4, 0),
            thumb,
            wide / 2.0,
            look.ink,
            0.42 * desk.bar.max(warm),
        );
        self.zone(hold, Zone::Bar);
    }

    /// How wide the picture of a row is at rest and under the lens.
    fn band_wide(&self, pane: Area) -> (f32, f32) {
        let u = self.look.px(1.0);
        let rest = (pane.w() as f32 / u * 0.31).clamp(112.0, 340.0);
        (
            libm::roundf(rest * u),
            libm::roundf((rest * 1.2).max(214.0) * u),
        )
    }

    fn slot(&mut self, slot: &Slot, pane: Area) {
        let look = self.look;
        let desk = self.desk;
        let u = look.px(1.0);
        let k = desk.k;
        if slot.seen <= 0.0 {
            return self.ahead(slot, pane);
        }
        let (mut y, mut h, mut m) = (slot.at.y, slot.at.h, 0.0);
        if k > 0.0 && desk.lens.m > 0.0 {
            let top = desk.bent(y / u) * u;
            let foot = desk.bent(y / u + PITCH) * u - (PITCH - BAND_H) * u;
            y += (top - y) * k;
            h += (foot - top - h) * k;
            m = part((h / u / BAND_H - 1.0) / (GROWS - 1.0)) * k;
        }
        let at = Place::new(
            pane.x0 as f32 + slot.at.x,
            pane.y0 as f32 + y - desk.scroll,
            slot.at.w,
            h,
        );
        let more = look.px(12.0);
        if at.y + at.h < pane.y0 as f32 - more || at.y > pane.y1 as f32 + more {
            return;
        }
        if slot.stays {
            self.zone(at, Zone::Card(slot.id));
        }
        let grid = part(2.2 - 2.2 * k) * slot.seen;
        if grid > 0.0 {
            self.card(slot, at, grid, part(1.0 - 1.8 * k) * slot.seen);
        }
        let row = part(2.4 * k - 1.0) * slot.seen;
        if row > 0.0 {
            self.file_row(slot, at, pane, m, row, part(2.2 * k - 1.2) * slot.seen);
        }
    }

    /// What a card will show is asked for before it is its turn to come up.
    fn ahead(&mut self, slot: &Slot, pane: Area) {
        let file = &slot.file;
        let y = slot.to.y - self.desk.scroll;
        if !slot.stays || y + slot.to.h < 0.0 || y > pane.h() as f32 {
            return;
        }
        let card = (slot.card.0 as u32, slot.card.1 as u32);
        let strip = self.strip(pane);
        match (self.desk.list, file.is_folder()) {
            (true, true) => {
                self.album.several(file, strip, Use::Strip, self.look.pane);
            }
            (true, false) => {
                self.album.face(file, Side::Row, strip);
            }
            (false, true) => {
                self.album.shelf(file, card, card, Use::Paper);
            }
            (false, false) => {
                self.album.face(file, Side::Card, card);
            }
        }
    }

    /// The size the pictures of the rows are made in: as under the lens.
    fn strip(&self, pane: Area) -> (u32, u32) {
        let high = self.look.px(BAND_H * GROWS);
        (self.band_wide(pane).1 as u32, high as u32)
    }

    /// A file as a card: what it shows, its name, and a line about it.
    fn card(&mut self, slot: &Slot, at: Place, strength: f32, names: f32) {
        let look = self.look;
        let desk = self.desk;
        let one = slot.id;
        let file = &slot.file;
        let k = desk.k;
        let wide = if k == 0.0 {
            slot.at.w
        } else {
            let row = self.band_wide(desk.frame().pane).0;
            slot.card.0 + (row - slot.card.0) * k
        };
        let art = Place::new(
            libm::roundf(at.x),
            libm::roundf(at.y),
            libm::roundf(wide),
            libm::roundf(slot.at.art),
        );
        let size = (slot.card.0 as u32, slot.card.1 as u32);
        let radius = look.px(9.0);
        if file.is_folder() {
            let part = id(CARD, one, 0);
            let made = (size, size, Use::Paper);
            self.folder(part, file, art, made, slot.over, strength);
        } else {
            self.photo(id(CARD, one, 0), file, art, size, slot.over, strength);
        }
        if self.desk.carry.is_some() && self.takes(slot) {
            self.target(id(CARD, one, 20), art, radius);
        }
        if slot.picked > 0.0 {
            let near = look.whole(2.0);
            for (part, out, color) in [(22, near, look.pane), (23, 2.0 * near, look.tone)] {
                self.scene.add(
                    id(CARD, one, part),
                    Shape::Ring {
                        at: art.grown(out),
                        radius: radius + out,
                        thick: near,
                        color,
                        strength: slot.picked * strength,
                    },
                );
            }
        }
        let hovers = matches!(desk.hover, Zone::Card(at) | Zone::Check(at) | Zone::Name(at) if at == one)
            && desk.quiet()
            && !desk.by_key;
        if (hovers || slot.picked > 0.0) && k == 0.0 && slot.stays {
            let shows = slot.picked.max(slot.over);
            self.check(slot, (art.x, art.y), shows * strength);
        }
        if names <= 0.0 {
            return;
        }
        let under = look.pane;
        let edge = look.whole(5.0);
        let (x, room) = (art.x + edge, art.w - 2.0 * edge);
        let foot = art.y + art.h;
        let middle = foot + look.px(14.5);
        self.name(
            slot,
            Place::new(x, foot + look.px(4.0), room, look.px(21.0)),
            names,
        );
        let style = self.text(13.0, self.faint(look.soft, under, names));
        let middle = middle + look.px(19.0);
        let count = if file.is_folder() {
            format!("{}個", file.count)
        } else {
            kinds::size_said(file.bytes)
        };
        let long = vector::measure(&count, style) as f32;
        let right = x + room - long;
        self.scene
            .words(id(CARD, one, 32), (right, middle), long, style, &count);
        let said = self.about(file, false);
        self.scene.words(
            id(CARD, one, 31),
            (x, middle),
            right - x - look.px(6.0),
            style,
            &said,
        );
    }

    /// Whether carried files go into this folder when they are let go.
    fn takes(&self, slot: &Slot) -> bool {
        self.desk
            .carry
            .as_ref()
            .and_then(|carry| carry.drop.as_ref())
            .is_some_and(|drop| {
                matches!(drop.0, Zone::Card(one) | Zone::Check(one) | Zone::Name(one) if one == slot.id)
            })
    }

    /// The name of a file on its card or in its row, or the line it is
    /// written anew in.
    fn name(&mut self, slot: &Slot, at: Place, strength: f32) {
        let look = self.look;
        let desk = self.desk;
        let one = slot.id;
        let middle = at.y + at.h / 2.0;
        if let Some(rename) = &desk.rename
            && rename.path == slot.file.path
        {
            let own = Place::new(
                at.x - look.whole(5.0),
                at.y - look.whole(2.0),
                at.w + look.whole(10.0),
                at.h + look.whole(4.0),
            );
            let under = mix(look.pane, look.ink, 0.10);
            self.scene
                .fill(id(CARD, one, 33), own, look.px(6.0), under, 1.0);
            self.scene.add(
                id(CARD, one, 34),
                Shape::Ring {
                    at: own,
                    radius: look.px(6.0),
                    thick: look.px(1.5).max(1.0),
                    color: look.tone,
                    strength: 1.0,
                },
            );
            let style = self.text(14.0, look.ink);
            self.line(2, &rename.field, at, style, true);
            self.zone(own, Zone::Name(one));
            return;
        }
        let style = self.text(14.0, self.faint(look.ink, look.pane, strength));
        let keep = kinds::ending(&slot.file.said).chars().count() + 2;
        let text = fitted(&slot.file.said, style, at.w as i32, keep);
        self.scene
            .words(id(CARD, one, 30), (at.x, middle), at.w, style, &text);
    }

    /// The line below a file's name.
    fn about(&self, file: &File, kind: bool) -> String {
        let now = self.desk.now as i64 + self.desk.ahead_ms;
        let place = |path: &[u8]| self.called(path);
        match &self.desk.at {
            Where::Bin => {
                let when = kinds::moment(&file.note).map(|at| kinds::day(at, now));
                match when {
                    Some(when) if kind => {
                        format!("{}から・{when}に捨てました", place(&file.place))
                    }
                    Some(when) => when,
                    None => format!("{}から", place(&file.place)),
                }
            }
            Where::Found(_) if !file.note.is_empty() => file.note.to_string(),
            Where::Found(_) => {
                if kind {
                    format!("{}・{}", file.kind.said(), place(&file.place))
                } else {
                    place(&file.place)
                }
            }
            Where::Folder(_) => {
                let day = kinds::day(file.when_ms + self.desk.zone_ms, now);
                if kind {
                    format!("{}・{day}", file.kind.said())
                } else {
                    day
                }
            }
        }
    }

    /// The round mark that picks a file and leaves the others picked.
    fn check(&mut self, slot: &Slot, (x, y): (f32, f32), strength: f32) {
        let look = self.look;
        let one = slot.id;
        let (inset, size) = (look.whole(7.0), look.whole(24.0));
        let at = Place::new(x + inset, y + inset, size, size);
        let zone = Zone::Check(one);
        let warm = self.warm(zone);
        let on = slot.picked;
        self.scene.fill(
            id(CARD, one, 24),
            at,
            size / 2.0,
            [0; 3],
            0.6 * strength * (1.0 - on),
        );
        self.scene
            .fill(id(CARD, one, 25), at, size / 2.0, look.tone, on * strength);
        self.scene.add(
            id(CARD, one, 26),
            Shape::Ring {
                at,
                radius: size / 2.0,
                thick: look.px(1.5).max(1.0),
                color: [255; 3],
                strength: strength * (0.75 + 0.25 * warm) * (1.0 - on),
            },
        );
        if on > 0.0 || warm > 0.0 {
            let line = mix([255; 3], [0x0B, 0x14, 0x30], on);
            let seen = on.max(warm * 0.7) * strength;
            let ink = Ink {
                line,
                strength: seen,
                tone: line,
                lit: seen,
            };
            let place = (at.x + size / 2.0, at.y + size / 2.0);
            self.sign(
                id(CARD, one, 27),
                Sign::Check,
                place,
                look.px(17.0),
                ink,
                zone,
            );
        }
        self.zone(at.grown(look.px(4.0)), zone);
    }

    fn photo(
        &mut self,
        id: u64,
        file: &File,
        at: Place,
        size: (u32, u32),
        over: f32,
        strength: f32,
    ) {
        let look = self.look;
        let radius = look.px(9.0);
        let Some(face) = self.album.face(file, Side::Card, size) else {
            self.scene.fill(id, at, radius, look.ink, 0.05 * strength);
            return;
        };
        if look.light {
            self.scene.add(
                id,
                Shape::Shadow {
                    at,
                    radius,
                    fall: look.px(1.0),
                    soft: look.px(4.0),
                    strength: 0.22 * strength,
                },
            );
        }
        let shown = Shown {
            radius,
            focus: face.focus,
            lit: 1.0,
            strength,
        };
        self.scene.add(
            id + 1,
            Shape::Picture {
                face,
                at,
                shown,
                turn: 0.0,
            },
        );
        self.scene.add(
            id + 2,
            Shape::Ring {
                at,
                radius,
                thick: look.hair(),
                color: if look.light { [0; 3] } else { [255; 3] },
                strength: 0.08 * strength,
            },
        );
        self.scene
            .fill(id + 3, at, radius, [255; 3], 0.09 * over * strength);
    }

    fn folder(
        &mut self,
        id: u64,
        file: &File,
        at: Place,
        (size, most, used): ((u32, u32), (u32, u32), Use),
        open: f32,
        strength: f32,
    ) {
        let look = self.look;
        if size.0 < 8 || size.1 < 8 {
            return;
        }
        let shelf = self.album.shelf(file, size, most, used);
        let folder = Folder::new(at);
        self.scene.add(
            id,
            Shape::Plate {
                image: shelf.back,
                at: folder.back(),
                strength,
            },
        );
        for (which, face) in shelf.papers.into_iter().enumerate().rev() {
            let (place, turn, lit) = folder.paper(which, open);
            let part = id + 1 + 2 * which as u64;
            let radius = 3.0 * folder.q;
            self.scene.add(
                part,
                Shape::Shadow {
                    at: place,
                    radius,
                    fall: -look.px(1.0),
                    soft: look.px(5.0),
                    strength: 0.3 * strength,
                },
            );
            let face = match face {
                Some(face) => face,
                None => self.album.sheet(),
            };
            let shown = Shown {
                radius,
                focus: face.focus,
                lit,
                strength,
            };
            self.scene.add(
                part + 1,
                Shape::Picture {
                    face,
                    at: place,
                    shown,
                    turn,
                },
            );
        }
        self.scene.add(
            id + 8,
            Shape::Front {
                plate: shelf.front,
                folder,
                unit: look.px(1.0),
                open,
                strength,
            },
        );
    }

    /// A file as a row: a band of what it shows, its name and its size.
    fn file_row(&mut self, slot: &Slot, at: Place, pane: Area, m: f32, strength: f32, texts: f32) {
        let look = self.look;
        let desk = self.desk;
        let one = slot.id;
        let file = &slot.file;
        let (rest, grown) = self.band_wide(pane);
        let wide = rest + (grown - rest) * m;
        let mut under = look.pane;
        if slot.picked > 0.0 {
            let on = Place::new(
                at.x - look.px(3.0),
                at.y - look.px(1.0),
                at.w + look.px(6.0),
                at.h + look.px(2.0),
            );
            let share = if look.light { 0.24 } else { 0.2 };
            self.scene.fill(
                id(CARD, one, 40),
                on,
                look.px(10.0),
                look.tone,
                share * slot.picked * strength,
            );
            under = mix(under, look.tone, share * slot.picked);
        }
        if self.takes(slot) {
            self.target(id(CARD, one, 41), at, look.px(10.0));
            under = mix(look.pane, look.tone, 0.26);
        }
        let size = self.strip(pane);
        let face = if file.is_folder() {
            Some(self.album.several(file, size, Use::Strip, look.pane))
        } else {
            self.album.face(file, Side::Row, size)
        };
        let band = Place::new(at.x, at.y, wide, at.h);
        if let Some(face) = face {
            let shown = Shown {
                radius: look.px(9.0 + 3.0 * m),
                focus: face.focus,
                lit: 1.0,
                strength,
            };
            self.scene.add(
                id(CARD, one, 43),
                Shape::Band {
                    face,
                    at: band,
                    band: Band {
                        shown,
                        whole: WHOLE,
                        down: false,
                        spill: look.px(40.0 + 18.0 * m),
                        dot: look.px(4.2 + 0.5 * m),
                    },
                },
            );
        }
        if texts <= 0.0 {
            return;
        }
        let right = at.x + at.w;
        let sizes = right - look.px(98.0);
        let mut x = libm::roundf(at.x + wide + look.px(46.0));
        let middle = at.y + at.h / 2.0;
        let line = look.px(9.6 + 2.6 * m);
        let room = sizes - x - look.px(12.0);
        let ink = self.faint(look.ink, under, texts);
        let soft = self.faint(look.soft, under, texts);
        let written = desk
            .rename
            .as_ref()
            .is_some_and(|rename| rename.path == file.path);
        if file.is_folder() && !written {
            let size = look.px(18.0 + 5.0 * m);
            let ink = self.ink(look.tone, texts);
            self.sign(
                id(CARD, one, 44),
                Sign::Folder,
                (x + size / 2.0, middle - line),
                size,
                ink,
                Zone::Card(one),
            );
            x += size + look.px(7.0);
        }
        if written {
            self.name(
                slot,
                Place::new(x, middle - line - look.px(10.5), room, look.px(21.0)),
                texts,
            );
        } else {
            let style = look.strong(self.text(15.0 + 6.0 * m, ink));
            let keep = kinds::ending(&file.said).chars().count() + 2;
            let room = sizes - x - look.px(12.0);
            let text = fitted(&file.said, style, room as i32, keep);
            self.scene
                .words(id(CARD, one, 45), (x, middle - line), room, style, &text);
        }
        let style = self.text(13.0 + m, soft);
        let x = libm::roundf(at.x + wide + look.px(46.0));
        let said = self.about(file, true);
        self.scene
            .words(id(CARD, one, 46), (x, middle + line), room, style, &said);
        self.weight(one, file, (right, middle), m, texts, (ink, soft));
    }

    /// How large a file is, as a number and as strokes.
    fn weight(
        &mut self,
        one: u32,
        file: &File,
        (right, middle): (f32, f32),
        m: f32,
        strength: f32,
        (ink, soft): (Rgb, Rgb),
    ) {
        let look = self.look;
        let (number, unit) = if file.is_folder() {
            (file.count.to_string(), "個")
        } else {
            kinds::size(file.bytes)
        };
        let small = self.text(13.0, soft);
        let large = self.text(16.0 + 7.0 * m, ink);
        let end = right - look.px(8.0);
        let wide = vector::measure(unit, small) as f32;
        let gap = look.px(4.0);
        let long = vector::measure(&number, large) as f32;
        let up = middle - look.px(5.0 + 2.0 * m);
        self.scene
            .words(id(CARD, one, 47), (end - wide, up), wide + 2.0, small, unit);
        self.scene.words(
            id(CARD, one, 48),
            (end - wide - gap - long, up),
            long + 2.0,
            large,
            &number,
        );
        let share = if file.is_folder() {
            0.0
        } else {
            (libm::log10f(file.bytes.max(1) as f32) - 2.6) / 7.2
        };
        if !file.is_folder() {
            let pitch = look.px(3.9);
            let at = Place::new(
                libm::roundf(end - 16.0 * pitch + pitch - look.px(1.5)),
                libm::roundf(middle + look.px(10.0 + 6.0 * m)),
                0.0,
                look.px(4.0 + 3.0 * m),
            );
            self.scene.add(
                id(CARD, one, 49),
                Shape::Ticks {
                    at,
                    pitch,
                    thick: look.px(1.5),
                    many: 16,
                    lit: libm::roundf(part(share) * 16.0) as u8,
                    color: look.ink,
                    strength,
                },
            );
        }
    }

    // ---- What is said about them at the right.

    fn side(&mut self, side: Area) {
        let look = self.look;
        let pad = look.whole(6.0);
        let at = Place::new(
            side.x0 as f32 + pad,
            side.y0 as f32,
            side.w() as f32 - 2.0 * pad,
            side.h() as f32 - pad,
        );
        self.zone(side.place(), Zone::Side);
        self.deeds = self.desk.picked_deeds();
        let picked = self.desk.picked_files();
        match &picked[..] {
            [] => self.of_place(at),
            [file] => self.of_one(at, file),
            many => self.of_many(at, many),
        }
    }

    /// The deeds as buttons, the last one at the foot. Gives where they
    /// begin.
    fn buttons(&mut self, at: Place) -> f32 {
        let look = self.look;
        let high = look.whole(36.0);
        let gap = look.whole(4.0);
        let deeds = self.deeds.clone();
        let mut y = at.y + at.h;
        for (one, deed) in deeds.iter().enumerate().rev() {
            y -= high;
            let zone = Zone::Deed(one as u8);
            let own = Place::new(at.x, y, at.w, high);
            let warm = self.warm(zone);
            let bad = matches!(deed, Deed::Destroy | Deed::Empty);
            let one = 40 + one as u32;
            let color = if bad { RED } else { look.ink };
            self.scene.fill(
                id(SIDE, one, 0),
                own,
                look.px(8.0),
                color,
                if bad {
                    0.16 + 0.5 * warm
                } else {
                    0.06 + 0.07 * warm
                },
            );
            let middle = y + high / 2.0;
            let line = if bad && warm > 0.0 {
                mix(look.ink, [255; 3], warm)
            } else {
                look.ink
            };
            let ink = self.ink(line, 1.0);
            self.sign(
                id(SIDE, one, 1),
                deed.sign(),
                (at.x + look.px(22.0), middle),
                look.px(19.0),
                ink,
                zone,
            );
            let style = self.text(14.0, line);
            let x = at.x + look.whole(42.0);
            self.scene
                .words(id(SIDE, one, 2), (x, middle), at.w, style, deed.said());
            let style = self.text(12.0, look.soft);
            let key = deed.key();
            let long = vector::measure(key, style) as f32;
            let left = at.x + at.w - long - look.px(11.0);
            self.scene
                .words(id(SIDE, one, 3), (left, middle), long + 2.0, style, key);
            self.zone(own, zone);
            y -= gap;
        }
        y
    }

    /// The place itself: what it holds, kind by kind.
    fn of_place(&mut self, at: Place) {
        let look = self.look;
        let desk = self.desk;
        let folder = Arc::new(self.folder_itself());
        let foot = self.buttons(at);
        let texts = look.px(68.0);
        // What the list below and the kinds leave goes to the picture.
        let below = foot - at.y - look.whole(164.0) - texts;
        let left = below - self.kinds_most() - self.newest_most();
        let more = if desk.waiting {
            // It stays as it is until it is known what lies there.
            desk.lead_to
        } else {
            libm::floorf(left.clamp(0.0, look.px(LEAD_MORE)))
        };
        self.lead = Some(more);
        let sized = |more: f32| {
            let tall = libm::roundf(look.px(LEAD_HIGH) + more * LEAD_GROWS);
            (libm::roundf((tall * 1.5).min(at.w)), tall)
        };
        let stage = Place::new(
            at.x,
            at.y,
            at.w,
            look.whole(164.0) + libm::roundf(desk.lead),
        );
        let (wide, tall) = sized(desk.lead);
        let art = Place::new(
            libm::roundf(stage.x + (stage.w - wide) / 2.0),
            libm::roundf(stage.y + (stage.h - tall) / 2.0),
            wide,
            tall,
        );
        let sign = match desk.at {
            Where::Bin => Some(Sign::Bin),
            Where::Found(_) => Some(Sign::Search),
            Where::Folder(_) => None,
        };
        let shows = !folder.held.is_empty() || sign.is_none();
        if shows {
            let (wide, tall) = sized(more);
            let size = (wide as u32, tall as u32);
            let made = (size, self.lead_most(at.w), Use::Lead);
            self.folder(id(SIDE, 0, 0), &folder, art, made, 0.0, 1.0);
        }
        if let Some(sign) = sign {
            // On the front of the glass, or alone.
            let (down, side, strength) = if shows {
                (art.y + art.h * 0.68, 40.0, 1.0)
            } else {
                (stage.y + stage.h / 2.0, 64.0, 0.85)
            };
            let ink = self.ink(look.ink, strength);
            let middle = (stage.x + stage.w / 2.0, down);
            let side = look.px(side);
            self.sign(id(SIDE, 0, 12), sign, middle, side, ink, Zone::Nothing);
        }
        let x = at.x + look.whole(8.0);
        let room = at.w - look.px(16.0);
        let mut y = stage.y + stage.h + look.px(12.0);
        let style = look.strong(self.text(15.0, look.ink));
        self.scene
            .words(id(SIDE, 0, 20), (x, y), room, style, &folder.said);
        y += look.px(30.0);
        if desk.waiting && desk.files.is_empty() {
            return;
        }
        let style = self.text(28.0, look.ink);
        let many = desk.files.len() + desk.more;
        let long = self
            .scene
            .words(id(SIDE, 0, 21), (x, y), room, style, &many.to_string());
        let style = self.text(14.0, look.soft);
        let bytes: u64 = desk.files.iter().map(|file| file.bytes).sum();
        let said = if bytes > 0 {
            format!("個　{}", kinds::size_said(bytes))
        } else {
            String::from("個")
        };
        self.scene.words(
            id(SIDE, 0, 22),
            (x + long + look.px(6.0), y + look.px(3.0)),
            room - long,
            style,
            &said,
        );
        y += look.px(26.0);
        let y = self.kinds_of(Place::new(at.x, y, at.w, foot - y));
        self.newest(Place::new(at.x, y, at.w, foot - y));
    }

    /// The largest the folder at the right of the window gets.
    fn lead_most(&self, room: f32) -> (u32, u32) {
        let tall = self.look.px(LEAD_HIGH + LEAD_MORE * LEAD_GROWS);
        ((tall * 1.5).min(room) as u32, tall as u32)
    }

    /// As high as the list of the newest files would be, if it has a place.
    fn newest_most(&self) -> f32 {
        let many = self.desk.newest_many();
        if many < 2 {
            return 0.0;
        }
        self.look.whole(34.0) + many as f32 * self.look.whole(48.0)
    }

    /// How many kinds of files are on show.
    fn kinds(&self) -> usize {
        let mut seen: Vec<Kind> = Vec::new();
        for file in &self.desk.files {
            if !seen.contains(&file.kind) {
                seen.push(file.kind);
            }
        }
        seen.len().min(6)
    }

    /// As high as their bands may be.
    fn kinds_most(&self) -> f32 {
        self.kinds() as f32 * self.look.px(BAND_MOST + 4.0)
    }

    /// The files here and below that were written last.
    fn newest(&mut self, at: Place) {
        let look = self.look;
        let desk = self.desk;
        let row = look.whole(48.0);
        let caption = look.whole(34.0);
        let fits = ((at.h - caption) / row).max(0.0) as usize;
        if desk.recent.is_empty() || fits < 2 {
            return;
        }
        let style = self.text(13.0, look.soft);
        self.scene.words(
            id(SIDE, 8, 0),
            (at.x + look.whole(4.0), at.y + look.px(20.0)),
            at.w,
            style,
            if desk.at == Where::Bin {
                "最近捨てた物"
            } else {
                "新しい物"
            },
        );
        let now = desk.now as i64 + desk.ahead_ms;
        for (one, file) in desk.recent.iter().take(fits).enumerate() {
            let own = Place::new(at.x, at.y + caption + one as f32 * row, at.w, row);
            let day = match kinds::moment(&file.note) {
                Some(thrown) if desk.at == Where::Bin => kinds::day(thrown, now),
                _ => kinds::day(file.when_ms + desk.zone_ms, now),
            };
            let said = if desk.at == Where::Bin {
                format!("{day}・{}から", self.called(&file.place))
            } else if file.place == *desk.folder() {
                day
            } else {
                format!("{day}・{}", self.called(&file.place))
            };
            self.listed(80 + one as u32, own, file, &said, Zone::Recent(one as u8));
        }
    }

    /// A file in a list at the right: small, with its name and a line below
    /// it.
    fn listed(&mut self, one: u32, own: Place, file: &File, said: &str, zone: Zone) {
        let look = self.look;
        let warm = self.warm(zone);
        let (wide, tall) = (look.whole(63.0), look.whole(42.0));
        self.scene
            .fill(id(SIDE, one, 0), own, look.px(9.0), look.ink, 0.06 * warm);
        let art = Place::new(own.x + look.whole(3.0), own.y + look.whole(3.0), wide, tall);
        let size = (wide as u32, tall as u32);
        let radius = look.px(6.0);
        let face = if file.is_folder() {
            Some(self.album.several(file, size, Use::NewPaper, look.ground))
        } else {
            self.album.leaf_of(file, size)
        };
        match face {
            Some(face) => {
                let shown = Shown {
                    radius,
                    focus: face.focus,
                    lit: 1.0,
                    strength: 1.0,
                };
                self.scene.add(
                    id(SIDE, one, 1),
                    Shape::Picture {
                        face,
                        at: art,
                        shown,
                        turn: 0.0,
                    },
                );
            }
            None => self
                .scene
                .fill(id(SIDE, one, 1), art, radius, look.ink, 0.05),
        }
        // A picked one can be left out of them.
        let mut end = own.x + own.w - look.px(4.0);
        if matches!(zone, Zone::Picked(_)) && warm > 0.0 {
            let size = look.px(16.0);
            end -= size + look.px(8.0);
            let ink = self.ink(look.ink, warm);
            let middle = (end + look.px(12.0), own.y + own.h / 2.0);
            self.sign(id(SIDE, one, 4), Sign::Cross, middle, size, ink, zone);
        }
        let x = art.x + wide + look.px(10.0);
        let room = end - x;
        let middle = own.y + own.h / 2.0;
        let style = self.text(14.0, look.ink);
        let keep = kinds::ending(&file.said).chars().count() + 1;
        let name = fitted(&file.said, style, room as i32, keep);
        self.scene.words(
            id(SIDE, one, 2),
            (x, middle - look.px(9.5)),
            room,
            style,
            &name,
        );
        let style = self.text(13.0, look.soft);
        self.scene.words(
            id(SIDE, one, 3),
            (x, middle + look.px(9.5)),
            room,
            style,
            said,
        );
        self.zone(own, zone);
    }

    /// The name of a folder, for the person.
    fn called(&self, path: &[u8]) -> String {
        if path == &self.desk.top[..] {
            String::from("ホーム")
        } else {
            kinds::shown(kinds::last(path))
        }
    }

    /// The folder on show as a file, with the pictures that lie in it.
    fn folder_itself(&self) -> File {
        let desk = self.desk;
        let (path, said) = match &desk.at {
            Where::Folder(path) if *path == desk.top => (path.clone(), String::from("ホーム")),
            Where::Folder(path) => (path.clone(), kinds::shown(kinds::last(path))),
            Where::Bin => (
                desk.files
                    .first()
                    .map_or(Vec::new(), |file| kinds::parent(&file.path).to_vec()),
                String::from("ゴミ箱"),
            ),
            Where::Found(_) => (Vec::new(), String::from("見つかった物")),
        };
        let mut photos: Vec<&Arc<File>> = desk
            .files
            .iter()
            .filter(|file| file.kind == Kind::Photo)
            .collect();
        photos.sort_by_key(|file| core::cmp::Reverse(file.when_ms));
        let mut held: Vec<_> = photos
            .iter()
            .take(3)
            .map(|file| file.name().to_vec())
            .collect();
        // Without own pictures it shows what the folders in it do, and then
        // its own files.
        let folders = desk.files.iter().filter(|file| file.is_folder());
        let theirs = folders.filter_map(|file| {
            let first = file.held.first()?;
            Some(kinds::joined(file.name(), first))
        });
        let others = desk
            .files
            .iter()
            .filter(|file| !file.is_folder() && file.kind != Kind::Photo)
            .map(|file| file.name().to_vec());
        for name in theirs.chain(others) {
            if held.len() >= 3 {
                break;
            }
            held.push(name);
        }
        if path.is_empty() {
            // They lie in many places.
            held.clear();
        }
        File {
            path,
            said: Arc::from(said.as_str()),
            kind: Kind::Folder,
            bytes: 0,
            when_ms: photos.first().map_or(0, |file| file.when_ms),
            count: desk.files.len() as u32,
            place: Vec::new(),
            note: Arc::from(""),
            held,
        }
    }

    /// One row for each kind of file: a press picks all of them. Gives where
    /// they end.
    fn kinds_of(&mut self, at: Place) -> f32 {
        let look = self.look;
        let desk = self.desk;
        let mut kinds: Vec<(Kind, u32, u64, Arc<File>)> = Vec::new();
        for file in &desk.files {
            match kinds.iter_mut().find(|one| one.0 == file.kind) {
                Some(one) => {
                    one.1 += 1;
                    one.2 += file.bytes;
                }
                None => kinds.push((file.kind, 1, file.bytes, file.clone())),
            }
        }
        kinds.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        let gap = look.whole(4.0);
        let least = look.px(44.0);
        let fits = (((at.h + gap) / (least + gap)) as usize).min(6);
        kinds.truncate(fits);
        if kinds.is_empty() {
            return at.y;
        }
        let many = kinds.len() as f32;
        // Many kinds leave some room to what is new, and that leaves them
        // what it does not need.
        let usual = if kinds.len() > 3 { 50.0 } else { 62.0 };
        let mut high = ((at.h + gap) / many - gap).min(look.px(usual));
        let rest = at.h - many * (high + gap);
        let row = look.whole(48.0);
        let caption = look.whole(34.0);
        let fits = ((rest - caption) / row).max(0.0) as usize;
        let taken = match desk.newest_many().min(fits) {
            0 | 1 => 0.0,
            many => caption + many as f32 * row,
        };
        high += ((rest - taken) / many).clamp(0.0, look.px(BAND_MOST - usual));
        let high = libm::floorf(high);
        let (wide, spill) = (look.whole(94.0), look.px(26.0));
        let mut y = at.y;
        for (kind, count, bytes, first) in kinds {
            let zone = Zone::Kind(kind);
            let own = Place::new(at.x, y, at.w, high);
            let one = 60 + kind as u32;
            let warm = self.warm(zone);
            self.scene
                .fill(id(SIDE, one, 0), own, look.px(9.0), look.ink, 0.05 * warm);
            // Of two sizes only: they are not read again for a little more.
            let tall = if high > look.px(62.0) {
                BAND_MOST
            } else {
                62.0
            };
            let size = (wide as u32, look.px(tall) as u32);
            let face = if kind == Kind::Folder {
                Some(
                    self.album
                        .several(&first, size, Use::SmallPaper, look.ground),
                )
            } else {
                self.album.small(&first, size)
            };
            if let Some(face) = face {
                let shown = Shown {
                    radius: look.px(9.0),
                    focus: face.focus,
                    lit: 1.0 + 0.12 * warm,
                    strength: 1.0,
                };
                self.scene.add(
                    id(SIDE, one, 1),
                    Shape::Band {
                        face,
                        at: Place::new(at.x, y, wide, high),
                        band: Band {
                            shown,
                            whole: WHOLE,
                            down: false,
                            spill,
                            dot: look.px(4.2),
                        },
                    },
                );
            }
            let x = at.x + wide + spill + look.px(8.0);
            let middle = y + high / 2.0;
            let color = mix(look.soft, look.ink, warm);
            let ink = self.ink(color, 1.0);
            self.sign(
                id(SIDE, one, 2),
                sign_of_kind(kind),
                (x + look.px(8.0), middle - look.px(10.0)),
                look.px(17.0),
                ink,
                zone,
            );
            let style = self.text(13.0, color);
            let end = at.x + at.w;
            let left = x + look.px(23.0);
            self.scene.words(
                id(SIDE, one, 3),
                (left, middle - look.px(10.0)),
                end - left,
                style,
                kind.said(),
            );
            let style = self.text(17.0, look.ink);
            let long = self.scene.words(
                id(SIDE, one, 4),
                (x, middle + look.px(11.0)),
                end - x,
                style,
                &count.to_string(),
            );
            let style = self.text(13.0, look.soft);
            let said = if bytes > 0 {
                format!("個　{}", kinds::size_said(bytes))
            } else {
                String::from("個")
            };
            let left = x + long + look.px(3.0);
            self.scene.words(
                id(SIDE, one, 5),
                (left, middle + look.px(12.0)),
                end - left,
                style,
                &said,
            );
            self.zone(own, zone);
            y += high + gap;
        }
        y
    }

    /// One file: what it shows takes all the room above its name, and a
    /// folder shows what was put into it last.
    fn of_one(&mut self, at: Place, file: &Arc<File>) {
        let look = self.look;
        let foot = self.buttons(at) - look.px(10.0);
        let row = look.whole(48.0);
        let held = if file.is_folder() { file.held.len() } else { 0 };
        let rows = held as f32 * row + if held > 0 { look.px(10.0) } else { 0.0 };
        let texts = look.px(72.0);
        // In a low window the rows go first.
        let least = look.px(96.0);
        let rows = if foot - at.y - texts - rows < least {
            0.0
        } else {
            rows
        };
        let high = libm::roundf((foot - at.y - texts - rows).max(least));
        let stage = Place::new(at.x, at.y, at.w, high);
        if file.is_folder() {
            let tall = libm::roundf((at.w * 0.62).min(stage.h * 0.86));
            let wide = libm::roundf(tall * 1.5).min(at.w);
            let art = Place::new(
                libm::roundf(at.x + (at.w - wide) / 2.0),
                libm::roundf(at.y + (stage.h - tall) / 2.0),
                wide,
                tall,
            );
            let size = (wide as u32, tall as u32);
            let made = (size, self.lead_most(at.w), Use::Lead);
            self.folder(id(SIDE, 1, 0), file, art, made, 0.0, 1.0);
        } else {
            let size = (stage.w as u32, stage.h as u32);
            let face = self.album.stage(file, size);
            match face.or_else(|| self.album.any(&file.path)) {
                Some(face) => {
                    let shown = Shown {
                        radius: look.px(10.0),
                        focus: face.focus,
                        lit: 1.0,
                        strength: 1.0,
                    };
                    let band = Band {
                        shown,
                        whole: 0.7,
                        down: true,
                        spill: look.px(4.0),
                        dot: look.px(4.6),
                    };
                    self.scene.add(
                        id(SIDE, 1, 1),
                        Shape::Band {
                            face,
                            at: stage,
                            band,
                        },
                    );
                }
                None => self
                    .scene
                    .fill(id(SIDE, 1, 0), stage, look.px(10.0), look.ink, 0.03),
            }
        }
        let x = at.x + look.whole(6.0);
        let room = at.w - look.px(12.0);
        let y = stage.y + stage.h + look.px(18.0);
        let style = look.strong(self.text(15.0, look.ink));
        let keep = kinds::ending(&file.said).chars().count() + 4;
        let name = fitted(&file.said, style, room as i32, keep);
        self.scene
            .words(id(SIDE, 1, 20), (x, y), room, style, &name);
        let style = self.text(13.0, look.soft);
        let weighs = if file.is_folder() {
            format!("{}個", file.count)
        } else {
            kinds::size_said(file.bytes)
        };
        let mut said = format!("{}・{weighs}", file.kind.said());
        if let Some((w, h)) = self.album.own_size(&file.path) {
            said.push_str(&format!("・{w}×{h}"));
        }
        self.scene
            .words(id(SIDE, 1, 21), (x, y + look.px(22.0)), room, style, &said);
        let now = self.desk.now as i64 + self.desk.ahead_ms;
        let said = match self.desk.at {
            Where::Folder(_) => kinds::day(file.when_ms + self.desk.zone_ms, now),
            _ => self.about(file, true),
        };
        self.scene
            .words(id(SIDE, 1, 22), (x, y + look.px(41.0)), room, style, &said);
        if rows > 0.0 {
            for one in 0..held as u8 {
                let Some(inner) = file.holds(one) else {
                    continue;
                };
                let top = foot - (held - usize::from(one)) as f32 * row;
                let own = Place::new(at.x, top, at.w, row);
                let kind = inner.kind.said();
                self.listed(100 + u32::from(one), own, &inner, kind, Zone::Held(one));
            }
        }
    }

    /// The size the picture of a file has on its card.
    fn card_of(&self, file: &File) -> (u32, u32) {
        self.desk
            .slots
            .iter()
            .find(|slot| slot.stays && slot.file.path == file.path)
            .map_or((0, 0), |slot| (slot.card.0 as u32, slot.card.1 as u32))
    }

    /// Several files: a few of them on top of each other, and their names.
    fn of_many(&mut self, at: Place, files: &[Arc<File>]) {
        let look = self.look;
        let foot = self.buttons(at) - look.px(10.0);
        let row = look.whole(48.0);
        let texts = look.px(46.0);
        let room = foot - at.y - texts;
        let least = (at.w * 0.7).min(room.max(look.px(80.0)));
        // What does not fit is counted in the last row.
        let fits = ((room - least) / row).max(0.0) as usize;
        let seen = if files.len() <= fits {
            files.len()
        } else {
            fits.saturating_sub(1)
        };
        let rows = files.len().min(fits) as f32 * row;
        let high = (room - rows).max(least);
        let (cx, cy) = (at.x + at.w / 2.0, at.y + high / 2.0);
        // On top of each other, or down the room there is, the first in
        // front. Few of them are larger.
        let (small, large) = (at.w * 0.62, at.w * LEAF_WIDE);
        let free = high - small / 1.5 * 1.4;
        let leaves = files
            .len()
            .min(3 + (free / (small * 0.4)).max(0.0) as usize)
            .min(5);
        let spaces = (leaves - 1).max(1) as f32;
        let each = high * 0.92 / (1.0 + 0.62 * spaces);
        let wide = libm::roundf((each * 1.1).clamp(small, large));
        let tall = libm::roundf(each.clamp(wide / 1.5, wide * LEAF_TALL));
        let step = ((high * 0.92 - tall) / spaces).min(tall * 0.78);
        let falls = step > tall * 0.2;
        // The larger they are, the straighter they lie.
        let loose = (at.w - wide) / (at.w - small);
        let most = (large as u32, (large * LEAF_TALL) as u32);
        for (which, file) in files.iter().take(leaves).enumerate().rev() {
            const LIES: [(f32, f32, f32); 5] = [
                (4.0, 0.06, 0.06),
                (-7.0, -0.09, -0.05),
                (10.0, 0.12, -0.12),
                (-5.0, -0.1, 0.0),
                (6.0, 0.08, 0.0),
            ];
            let (turn, dx, dy) = LIES[which];
            let down = if falls {
                (which as f32 - (leaves - 1) as f32 / 2.0) * step
            } else {
                dy * tall
            };
            let turn = turn * (0.5 + 0.5 * loose);
            let own = Place::new(
                cx - wide / 2.0 + dx * loose * wide,
                cy - tall / 2.0 + down,
                wide,
                tall,
            );
            let part = id(SIDE, 10 + which as u32, 0);
            self.leaf(part, file, own, Some(most), turn, 1.0);
        }
        let x = at.x + look.whole(6.0);
        let y = at.y + high + look.px(16.0);
        let style = self.text(28.0, look.ink);
        let room = at.w - look.px(12.0);
        let many = files.len().to_string();
        let long = self
            .scene
            .words(id(SIDE, 5, 20), (x, y), room, style, &many);
        let style = self.text(14.0, look.soft);
        let bytes: u64 = files.iter().map(|file| file.bytes).sum();
        let said = if bytes > 0 {
            format!("個を選択中　{}", kinds::size_said(bytes))
        } else {
            String::from("個を選択中")
        };
        self.scene.words(
            id(SIDE, 5, 21),
            (x + long + look.px(6.0), y + look.px(3.0)),
            room - long,
            style,
            &said,
        );
        let top = at.y + high + texts;
        for (one, file) in files.iter().take(seen).enumerate() {
            let own = Place::new(at.x, top + one as f32 * row, at.w, row);
            let said = self.about(file, true);
            self.listed(100 + one as u32, own, file, &said, Zone::Picked(one as u8));
        }
        if seen < files.len() && fits > 0 {
            let y = top + seen as f32 * row + row / 2.0;
            let said = format!("ほか{}個", files.len() - seen);
            self.scene
                .words(id(SIDE, 5, 22), (x, y), room, style, &said);
        }
    }

    /// What a file shows, as something that lies loose: as its card does, or
    /// made for the size `most`.
    fn leaf(
        &mut self,
        id: u64,
        file: &File,
        at: Place,
        most: Option<(u32, u32)>,
        turn: f32,
        strength: f32,
    ) {
        let look = self.look;
        let size = self.card_of(file);
        if file.is_folder() {
            let high = at.h.min(libm::roundf(at.w / 1.4));
            let at = Place::new(at.x, at.y + (at.h - high) / 2.0, at.w, high);
            return self.folder(id, file, at, (size, size, Use::Paper), 0.0, strength);
        }
        let radius = look.px(8.0);
        self.scene.add(
            id,
            Shape::Shadow {
                at,
                radius,
                fall: look.px(4.0),
                soft: look.px(14.0),
                strength: 0.5 * strength,
            },
        );
        let face = if let Some(most) = most {
            self.album.loose(file, most)
        } else if self.desk.list || size.0 == 0 {
            self.album
                .small(file, (look.whole(94.0) as u32, look.px(62.0) as u32))
        } else {
            self.album.face(file, Side::Card, size)
        };
        match face {
            Some(face) => {
                let shown = Shown {
                    radius,
                    focus: face.focus,
                    lit: 1.0,
                    strength,
                };
                self.scene.add(
                    id + 1,
                    Shape::Picture {
                        face,
                        at,
                        shown,
                        turn,
                    },
                );
            }
            None => self
                .scene
                .fill(id + 1, at, radius, mix(look.pane, look.ink, 0.12), strength),
        }
    }

    // ---- One file alone.

    fn large(&mut self) {
        let look = self.look;
        let desk = self.desk;
        let Some(large) = &desk.large else {
            return;
        };
        let head = desk.frame().head;
        let (w, h) = (desk.size.0 as f32, desk.size.1 as f32);
        let all = Place::new(0.0, head.y1 as f32, w, h - head.y1 as f32);
        let v = eased(large.v);
        self.scene
            .fill(id(LARGE, 0, 0), all, 0.0, look.ground, part(v * 1.02));
        self.zone(all, Zone::Veil);
        let side = look.whole(70.0);
        let foot = look.whole(54.0);
        let free = Place::new(
            side,
            all.y + look.whole(8.0),
            (w - 2.0 * side).max(40.0),
            (all.h - foot - look.whole(8.0)).max(40.0),
        );
        let file = &large.file;
        let mut said = format!("{}・{}", file.kind.said(), kinds::size_said(file.bytes));
        if file.kind == Kind::Photo {
            self.large_photo(free, v);
            if let Some((w, h)) = self.album.own_size(&file.path) {
                said.push_str(&format!("・{w}×{h}"));
            }
        } else if file.kind.is_text() {
            self.large_text(free, v);
            if file.bytes > LONG_HEAD as u64 {
                let most = kinds::size_said(LONG_HEAD as u64);
                said.push_str(&format!("・はじめの {most} を表示"));
            }
        } else {
            self.large_other(free, v);
        }
        let now = desk.now as i64 + desk.ahead_ms;
        said.push_str(&format!(
            "・{}",
            kinds::day(file.when_ms + desk.zone_ms, now)
        ));
        let under = look.ground;
        let middle = h - foot / 2.0;
        let name = look.strong(self.text(15.0, self.faint(look.ink, under, v)));
        let small = self.text(13.0, self.faint(look.soft, under, v));
        let keep = kinds::ending(&file.said).chars().count() + 2;
        let text = fitted(&file.said, name, (free.w * 0.6) as i32, keep);
        let gap = look.px(14.0);
        let long = vector::measure(&text, name) as f32 + gap + vector::measure(&said, small) as f32;
        let x = (w - long) / 2.0;
        let own = self
            .scene
            .words(id(LARGE, 0, 1), (x, middle), free.w, name, &text);
        self.scene.words(
            id(LARGE, 0, 2),
            (x + own + gap, middle),
            free.w,
            small,
            &said,
        );
        let size = look.whole(44.0);
        let y = libm::roundf(free.y + (free.h - size) / 2.0);
        let edge = look.whole(14.0);
        for (one, zone, sign, x) in [
            (1, Zone::LargeBack, Sign::Back, edge),
            (2, Zone::LargeNext, Sign::Next, w - edge - size),
        ] {
            let at = Place::new(x, y, size, size);
            let warm = self.warm(zone);
            self.scene.fill(
                id(LARGE, one, 0),
                at,
                size / 2.0,
                look.ink,
                (0.07 + 0.09 * warm) * v,
            );
            let ink = self.ink(look.ink, v);
            let place = (x + size / 2.0, y + size / 2.0);
            self.sign(id(LARGE, one, 1), sign, place, look.px(22.0), ink, zone);
            self.zone(at, zone);
        }
        let size = look.whole(32.0);
        let at = Place::new(
            w - look.whole(20.0) - size,
            all.y + look.whole(6.0),
            size,
            size,
        );
        let warm = self.warm(Zone::LargeClose);
        self.scene.fill(
            id(LARGE, 3, 0),
            at,
            size / 2.0,
            look.ink,
            (0.07 + 0.09 * warm) * v,
        );
        let ink = self.ink(look.ink, v);
        let place = (at.x + size / 2.0, at.y + size / 2.0);
        self.sign(
            id(LARGE, 3, 1),
            Sign::Cross,
            place,
            look.px(18.0),
            ink,
            Zone::LargeClose,
        );
        self.zone(at, Zone::LargeClose);
    }

    /// From where the file lies in the pane to `to`.
    fn grown(&self, to: Place, v: f32) -> Place {
        let Some(large) = &self.desk.large else {
            return to;
        };
        let from = large.from.unwrap_or_else(|| {
            let (w, h) = (to.w * 0.94, to.h * 0.94);
            Place::new(to.x + (to.w - w) / 2.0, to.y + (to.h - h) / 2.0, w, h)
        });
        between(from, to, v)
    }

    fn large_photo(&mut self, free: Place, v: f32) {
        let look = self.look;
        let Some(large) = &self.desk.large else {
            return;
        };
        let file = large.file.clone();
        let size = (free.w as u32, free.h as u32);
        let own = self.album.own_size(&file.path);
        let found = self.album.large(&file, size);
        if let Some(Err(why)) = &found {
            return self.refused(free, v, why);
        }
        let (own_w, own_h) = own
            .or_else(|| {
                let face = found.as_ref()?.as_ref().ok()?;
                Some((face.image.w as u32, face.image.h as u32))
            })
            .unwrap_or((3, 2));
        // No larger than it is, and no smaller than it can be seen.
        let share = (free.w / own_w as f32)
            .min(free.h / own_h as f32)
            .min(if own.is_some() { 1.0 } else { f32::MAX });
        let (w, h) = (
            libm::roundf(own_w as f32 * share),
            libm::roundf(own_h as f32 * share),
        );
        let to = Place::new(
            libm::roundf(free.x + (free.w - w) / 2.0),
            libm::roundf(free.y + (free.h - h) / 2.0),
            w,
            h,
        );
        let at = self.grown(to, v);
        let face = match found {
            Some(Ok(face)) => Some(face),
            _ => self.album.face(&file, Side::Card, self.card_of(&file)),
        };
        let radius = look.px(9.0 + 3.0 * v).min(w.min(h) / 4.0);
        self.scene.add(
            id(LARGE, 4, 0),
            Shape::Shadow {
                at,
                radius,
                fall: look.px(6.0),
                soft: look.px(22.0),
                strength: 0.42 * v,
            },
        );
        match face {
            Some(face) => {
                let shown = Shown {
                    radius,
                    focus: face.focus,
                    lit: 1.0,
                    strength: 1.0,
                };
                self.scene.add(
                    id(LARGE, 4, 1),
                    Shape::Picture {
                        face,
                        at,
                        shown,
                        turn: 0.0,
                    },
                );
            }
            None => self.scene.fill(id(LARGE, 4, 1), at, radius, look.ink, 0.06),
        }
        self.zone(at, Zone::Nothing);
    }

    /// Why a file is not shown, on its card.
    fn refused(&mut self, free: Place, v: f32, why: &str) {
        let look = self.look;
        let Some(large) = &self.desk.large else {
            return;
        };
        let file = large.file.clone();
        let (w, h) = (
            look.whole(300.0).min(free.w),
            look.whole(200.0).min(free.h * 0.7),
        );
        let to = Place::new(
            libm::roundf(free.x + (free.w - w) / 2.0),
            libm::roundf(free.y + free.h * 0.44 - h / 2.0),
            w,
            h,
        );
        let at = self.grown(to, v);
        let size = (w as u32, h as u32);
        let face = self.album.plain(&file, size);
        let shown = Shown {
            radius: look.px(12.0),
            focus: face.focus,
            lit: 1.0,
            strength: 1.0,
        };
        self.scene.add(
            id(LARGE, 4, 1),
            Shape::Picture {
                face,
                at,
                shown,
                turn: 0.0,
            },
        );
        let style = self.text(14.0, self.faint(look.soft, look.ground, v));
        let long = vector::measure(why, style) as f32;
        let x = (free.x + (free.w - long) / 2.0).max(free.x);
        self.scene.words(
            id(LARGE, 4, 2),
            (x, to.y + to.h + look.px(28.0)),
            free.w,
            style,
            why,
        );
        self.zone(at, Zone::Nothing);
    }

    fn large_other(&mut self, free: Place, v: f32) {
        self.refused(free, v, "この種類のファイルは、ここではまだ開けません");
    }

    fn large_text(&mut self, free: Place, v: f32) {
        let look = self.look;
        let desk = self.desk;
        let Some(large) = &desk.large else {
            return;
        };
        let file = &large.file;
        if let Some(why) = &large.why {
            return self.refused(free, v, why);
        }
        let to = desk.sheet();
        let at = self.grown(to, v);
        let (paper, ink) = sheet_colors(file.kind);
        let radius = look.px(12.0);
        self.scene.add(
            id(LARGE, 5, 0),
            Shape::Shadow {
                at,
                radius,
                fall: look.px(6.0),
                soft: look.px(22.0),
                strength: 0.42 * v,
            },
        );
        self.scene.fill(id(LARGE, 5, 1), at, radius, paper, 1.0);
        self.zone(at, Zone::Nothing);
        if v < 0.6 {
            return;
        }
        let (style, pitch, pad) = sheet_text(&look, file.kind);
        let style = VectorTextStyle {
            color: mix(paper, ink, part((v - 0.6) / 0.4)),
            ..style
        };
        let first = libm::floorf(large.scroll / pitch) as usize;
        let shown = ((at.h - 2.0 * pad) / pitch) as usize + 1;
        if file.kind == Kind::Table {
            self.large_table(at, radius, style, pitch);
        }
        for (row, line) in large.lines.iter().enumerate().skip(first).take(shown) {
            let y = at.y + pad + (row as f32 + 0.5) * pitch - large.scroll;
            if y < at.y + pad * 0.6 || y > at.y + at.h - pad * 0.6 {
                continue;
            }
            let row = 100 + row as u32;
            if file.kind != Kind::Code {
                let from = (at.x + pad, y);
                self.scene.words(id(LARGE, row, 0), from, at.w, style, line);
                continue;
            }
            let (mut x, end) = (at.x + pad, at.x + at.w - pad * 0.5);
            for (piece, (text, color)) in art::colored(line).into_iter().take(250).enumerate() {
                if x >= end {
                    break;
                }
                let color = mix(paper, color, part((v - 0.6) / 0.4));
                let style = VectorTextStyle { color, ..style };
                let one = id(LARGE, row, piece as u8);
                x += self.scene.words(one, (x, y), end - x, style, &text);
            }
        }
        let deep = desk.sheet_deep();
        if deep > 0.0 {
            let high = at.h - look.px(16.0);
            let long = (high * at.h / (at.h + deep)).max(look.px(36.0));
            let thumb = Place::new(
                at.x + at.w - look.px(8.0),
                at.y + look.px(8.0) + (high - long) * part(large.scroll / deep),
                look.whole(4.0),
                long,
            );
            self.scene
                .fill(id(LARGE, 5, 2), thumb, look.px(2.0), ink, 0.35);
        }
    }

    /// A table on its paper. Its first row stays while the others move.
    fn large_table(&mut self, at: Place, radius: f32, style: VectorTextStyle, pitch: f32) {
        let look = self.look;
        let Some(large) = &self.desk.large else {
            return;
        };
        let (cell, line) = (look.whole(12.0), look.whole(1.0));
        let head = Place::new(at.x, at.y, at.w, pitch);
        let first = libm::floorf(large.scroll / pitch) as usize + 1;
        let shown = (at.h / pitch) as usize;
        let rows = large.rows.iter().enumerate();
        for (row, cells) in
            rows.filter(|&(row, _)| row == 0 || (first..first + shown).contains(&row))
        {
            let top = if row == 0 {
                at.y
            } else {
                at.y + row as f32 * pitch - large.scroll
            };
            if row > 0 && (top < at.y + pitch * 0.5 || top + pitch > at.y + at.h) {
                continue;
            }
            let one = 100 + row as u32;
            if row > 0 {
                let under = Place::new(at.x, libm::roundf(top + pitch), at.w, line);
                self.scene
                    .fill(id(LARGE, one, 0), under, 0.0, style.color, 0.12);
            }
            let style = if row == 0 { look.strong(style) } else { style };
            let mut x = at.x;
            for (column, (text, wide)) in cells.iter().zip(&large.columns).take(250).enumerate() {
                let room = wide - 2.0 * cell;
                let text = fitted(text, style, room as i32, 0);
                let one = id(LARGE, one, 1 + column as u8);
                let from = (x + cell, top + pitch / 2.0);
                self.scene.words(one, from, room + 2.0, style, &text);
                x += wide;
            }
        }
        self.scene
            .fill(id(LARGE, 6, 0), head, radius, [0x3F, 0x78, 0xD8], 0.14);
        let mut x = at.x;
        for (column, wide) in large.columns.iter().take(250).enumerate() {
            x = libm::roundf(x + wide);
            if x >= at.x + at.w - radius {
                break;
            }
            let along = Place::new(x, at.y, line, at.h);
            let one = id(LARGE, 7, column as u8);
            self.scene.fill(one, along, 0.0, style.color, 0.12);
        }
    }

    // ---- What lies above everything.

    fn carry(&mut self) {
        let look = self.look;
        let desk = self.desk;
        let Some(carry) = &desk.carry else {
            return;
        };
        let (mut x, mut y) = carry.at;
        let mut share = 1.0 - 0.3 * carry.near;
        let mut strength = 0.96;
        if let Some((since, to)) = carry.ends {
            let v = part((desk.now.saturating_sub(since)) as f32 / FLIGHT_MS as f32);
            let way = eased(v);
            x += (to.0 - x) * way;
            y += (to.1 - y) * way;
            share *= 1.0 - 0.6 * way;
            strength *= 1.0 - way * way;
        }
        let (w, h) = (look.px(132.0) * share, look.px(88.0) * share);
        let many = carry.files.len();
        for (which, file) in carry.files.iter().enumerate() {
            let below = many - 1 - which;
            let (turn, dx, dy) =
                [(0.0, 0.0, 0.0), (-7.0, -7.0, 2.0), (-13.0, -14.0, 5.0)][below.min(2)];
            // Below the pointer, so that what they go into is seen.
            let at = Place::new(x - w * 0.16 + look.px(dx), y + look.px(12.0 + dy), w, h);
            self.leaf(id(CARRY, which as u32, 0), file, at, None, turn, strength);
        }
        let size = look.whole(26.0);
        if carry.many > 1 || carry.copies {
            let said = if carry.copies {
                format!("+{}", carry.many)
            } else {
                carry.many.to_string()
            };
            let style = look.strong(self.text(14.0, [0x11; 3]));
            let long = vector::measure(&said, style) as f32;
            let wide = size.max(long + look.px(14.0));
            let at = Place::new(
                libm::roundf(x + w * 0.84 - wide * 0.6),
                libm::roundf(y + look.px(12.0) - size * 0.4),
                wide,
                size,
            );
            if carry.ends.is_none() {
                self.scene
                    .fill(id(CARRY, 9, 0), at, size / 2.0, [0xF4; 3], 1.0);
                let left = at.x + (wide - long) / 2.0;
                self.scene.words(
                    id(CARRY, 9, 1),
                    (left, at.y + size / 2.0),
                    long + 2.0,
                    style,
                    &said,
                );
            }
        }
    }

    /// A surface that lies above the others.
    fn raised(&mut self, one: u64, at: Place, radius: f32, color: Rgb) {
        let look = self.look;
        self.scene.add(
            one,
            Shape::Shadow {
                at,
                radius,
                fall: look.px(8.0),
                soft: look.px(22.0),
                strength: if look.light { 0.26 } else { 0.55 },
            },
        );
        self.scene.fill(one + 1, at, radius, color, 1.0);
        let line = if look.plain { look.line_strength } else { 0.11 };
        self.scene.add(
            one + 2,
            Shape::Ring {
                at,
                radius,
                thick: look.hair(),
                color: if look.light && color != NOTE {
                    [0; 3]
                } else {
                    [255; 3]
                },
                strength: line,
            },
        );
    }

    fn toast(&mut self) {
        let look = self.look;
        let desk = self.desk;
        let Some(toast) = &desk.toast else {
            return;
        };
        let mut up = eased(desk.now.saturating_sub(toast.since) as f32 / 240.0);
        if toast.until != 0 && desk.now > toast.until {
            up = 1.0 - eased((desk.now - toast.until) as f32 / 200.0);
        }
        if desk.still {
            up = 1.0;
        }
        let (w, h) = (desk.size.0 as f32, desk.size.1 as f32);
        let style = self.text(14.0, NOTE_INK);
        let button = match (toast.share, toast.undo) {
            (Some(_), _) => ("止める", Sign::Cross),
            (None, true) => ("元に戻す", Sign::Undo),
            _ => ("閉じる", Sign::Cross),
        };
        let own = vector::measure(button.0, style) as f32 + look.px(47.0);
        let edge = look.px(16.0);
        let gap = look.px(14.0);
        let most = w - look.px(40.0);
        let mark = if toast.bad { look.px(24.0) } else { 0.0 };
        let room = most - own - edge - gap - mark - look.px(6.0);
        let text = fitted(&toast.text, style, room as i32, 0);
        let long = vector::measure(&text, style) as f32;
        let wide = libm::roundf(edge + mark + long + gap + own + look.px(6.0));
        let high = look.whole(46.0);
        // Above the name of what is looked at alone.
        let foot = if desk.large.is_some() { 60.0 } else { 18.0 };
        let at = Place::new(
            libm::roundf((w - wide) / 2.0),
            libm::roundf(h - (high + look.px(foot)) * up),
            wide,
            high,
        );
        self.raised(id(TOAST, 0, 0), at, look.px(13.0), NOTE);
        self.zone(at, Zone::Nothing);
        let middle = at.y + high / 2.0;
        let mut x = at.x + edge;
        if toast.bad {
            let ink = Ink {
                line: [0xFF, 0x9A, 0x90],
                strength: 1.0,
                tone: [0xFF, 0x9A, 0x90],
                lit: 1.0,
            };
            self.sign(
                id(TOAST, 0, 3),
                Sign::Cross,
                (x + look.px(7.0), middle),
                look.px(18.0),
                ink,
                Zone::Nothing,
            );
            x += mark;
        }
        self.scene
            .words(id(TOAST, 0, 4), (x, middle), long + 2.0, style, &text);
        let tall = look.whole(34.0);
        let own = Place::new(
            at.x + wide - own - look.whole(6.0),
            middle - tall / 2.0,
            own,
            tall,
        );
        let warm = self.warm(Zone::Toast);
        self.scene.fill(
            id(TOAST, 0, 5),
            own,
            look.px(9.0),
            [255; 3],
            0.10 + 0.09 * warm,
        );
        let ink = Ink {
            line: NOTE_INK,
            strength: 1.0,
            tone: look.tone,
            lit: 1.0,
        };
        self.sign(
            id(TOAST, 0, 6),
            button.1,
            (own.x + look.px(20.0), middle),
            look.px(17.0),
            ink,
            Zone::Toast,
        );
        self.scene.words(
            id(TOAST, 0, 7),
            (own.x + look.px(34.0), middle),
            own.w,
            style,
            button.0,
        );
        self.zone(own, Zone::Toast);
        if let Some((share, _)) = toast.share {
            let thick = look.whole(3.0);
            let track = Place::new(
                at.x + look.px(13.0),
                at.y + high - thick - look.hair(),
                at.w - look.px(26.0),
                thick,
            );
            self.scene
                .fill(id(TOAST, 0, 8), track, thick / 2.0, [255; 3], 0.10);
            let done = Place {
                w: (track.w * part(share)).max(thick),
                ..track
            };
            self.scene
                .fill(id(TOAST, 0, 9), done, thick / 2.0, look.tone, 1.0);
        }
    }

    fn menu(&mut self) {
        let look = self.look;
        let desk = self.desk;
        let Some(menu) = &desk.menu else {
            return;
        };
        let e = if desk.still {
            1.0
        } else {
            eased(desk.now.saturating_sub(menu.since) as f32 / 150.0)
        };
        let row = look.whole(36.0);
        let pad = look.whole(6.0);
        let apart = look.whole(9.0);
        let words = self.text(14.0, look.ink);
        let keys = self.text(13.0, look.soft);
        let wide = menu
            .rows
            .iter()
            .map(|row| {
                let key = vector::measure(row.deed.key(), keys) as f32;
                let key = if key > 0.0 { key + look.px(26.0) } else { 0.0 };
                vector::measure(row.deed.said(), words) as f32 + key
            })
            .fold(0.0, f32::max)
            + look.px(70.0);
        let wide = libm::roundf(wide.max(look.px(230.0)));
        let gaps = menu.rows.iter().skip(1).filter(|row| row.apart).count() as f32;
        let high = menu.rows.len() as f32 * row + gaps * apart + 2.0 * pad;
        let (w, h) = (desk.size.0 as f32, desk.size.1 as f32);
        let edge = look.px(8.0);
        let x = (menu.at.0 as f32).min(w - wide - edge).max(edge);
        let y = if menu.at.1 as f32 + high + edge > h {
            (menu.at.1 as f32 - high).max(edge)
        } else {
            menu.at.1 as f32
        };
        let color = look.raised;
        let at = Place::new(x, y, wide, libm::roundf(high * (0.72 + 0.28 * e)));
        self.raised(id(MENU, 0, 0), at, look.px(12.0), color);
        self.zone(at, Zone::Nothing);
        let mut top = y + pad;
        for (one, item) in menu.rows.iter().enumerate() {
            if item.apart && one > 0 {
                let line = Place::new(
                    x + look.px(12.0),
                    libm::roundf(top + apart / 2.0),
                    wide - look.px(24.0),
                    look.hair(),
                );
                if line.y < at.y + at.h - pad {
                    self.scene
                        .fill(id(MENU, 1 + one as u32, 5), line, 0.0, look.ink, 0.10 * e);
                }
                top += apart;
            }
            let own = Place::new(x + pad, top, wide - 2.0 * pad, row);
            top += row;
            if own.y + own.h > at.y + at.h {
                break;
            }
            let zone = Zone::Menu(one as u8);
            let over = menu.over == Some(one);
            let one = 1 + one as u32;
            if over {
                self.scene
                    .fill(id(MENU, one, 0), own, look.px(8.0), look.ink, 0.12);
            }
            let there = if item.live { 1.0 } else { 0.42 } * part(e * 1.4 - 0.4);
            let middle = own.y + row / 2.0;
            let ink = self.ink(look.ink, there);
            self.sign(
                id(MENU, one, 1),
                item.deed.sign(),
                (own.x + look.px(21.0), middle),
                look.px(19.0),
                ink,
                zone,
            );
            let style = self.text(14.0, self.faint(look.ink, color, there));
            self.scene.words(
                id(MENU, one, 2),
                (own.x + look.whole(41.0), middle),
                wide,
                style,
                item.deed.said(),
            );
            let end = own.x + own.w - look.px(12.0);
            if item.on {
                let ink = self.ink(look.ink, there);
                self.sign(
                    id(MENU, one, 3),
                    Sign::Check,
                    (end - look.px(8.0), middle),
                    look.px(18.0),
                    ink,
                    Zone::Nothing,
                );
            }
            let key = item.deed.key();
            let style = self.text(13.0, self.faint(look.soft, color, there));
            let long = vector::measure(key, style) as f32;
            self.scene.words(
                id(MENU, one, 4),
                (end - long, middle),
                long + 2.0,
                style,
                key,
            );
            self.zone(own, zone);
        }
    }

    fn question(&mut self) {
        let look = self.look;
        let desk = self.desk;
        let Some(asked) = &desk.question else {
            return;
        };
        let e = if desk.still {
            1.0
        } else {
            eased(desk.now.saturating_sub(asked.since) as f32 / 180.0)
        };
        let (w, h) = (desk.size.0 as f32, desk.size.1 as f32);
        let all = Place::new(0.0, 0.0, w, h);
        self.scene.fill(id(ASKED, 0, 0), all, 0.0, [0; 3], 0.5 * e);
        self.zones.clear();
        let wide = look.whole(380.0).min(w - look.px(24.0));
        let high = look.whole(158.0);
        let at = Place::new(
            libm::roundf((w - wide) / 2.0),
            libm::roundf(h * 0.42 - high / 2.0 + look.px(14.0) * (1.0 - e)),
            wide,
            high,
        );
        self.raised(id(ASKED, 1, 0), at, look.px(14.0), look.raised);
        let pad = look.whole(20.0);
        let style = look.strong(self.text(17.0, look.ink));
        let room = wide - 2.0 * pad;
        self.scene.words(
            id(ASKED, 1, 4),
            (at.x + pad, at.y + look.px(32.0)),
            room,
            style,
            &asked.text,
        );
        let style = self.text(14.0, look.soft);
        self.scene.words(
            id(ASKED, 1, 5),
            (at.x + pad, at.y + look.px(62.0)),
            room,
            style,
            "消した物は元に戻せません",
        );
        let tall = look.whole(38.0);
        let gap = look.whole(8.0);
        let own = libm::floorf((room - gap) / 2.0);
        let y = at.y + high - pad - tall + look.px(4.0);
        for (one, said) in [(0u8, "やめる"), (1, "完全に消す")] {
            let zone = Zone::Answer(one);
            let place = Place::new(at.x + pad + f32::from(one) * (own + gap), y, own, tall);
            let warm = self.warm(zone);
            let (color, strength, ink) = if one == 1 {
                (mix(RED, [255; 3], 0.14 * warm), 1.0, [255; 3])
            } else {
                (look.ink, 0.09 + 0.08 * warm, look.ink)
            };
            let part = 10 + one * 2;
            self.scene
                .fill(id(ASKED, 1, part), place, look.px(9.0), color, strength);
            let style = self.text(15.0, ink);
            let long = vector::measure(said, style) as f32;
            self.scene.words(
                id(ASKED, 1, part + 1),
                (place.x + (own - long) / 2.0, y + tall / 2.0),
                own,
                style,
                said,
            );
            self.zone(place, zone);
        }
    }

    // ---- The line that is written.

    fn line(&mut self, one: u32, field: &Field, at: Place, style: VectorTextStyle, on: bool) {
        let look = self.look;
        let seen = field.seen();
        let middle = at.y + at.h / 2.0;
        let width = |chars: &[char]| -> f32 {
            let text: String = chars.iter().collect();
            vector::measure(&text, style) as f32
        };
        let room = at.w - look.px(3.0);
        let mut first = 0;
        while on && first < seen.caret && width(&seen.text[first..seen.caret]) > room {
            first += 1;
        }
        let x_of = |letter: usize| at.x + width(&seen.text[first..letter.max(first)]);
        let tall = look.px(20.0);
        let within = |from: f32, to: f32, y: f32, h: f32| {
            let to = to.min(at.x + at.w);
            Place::new(from, y, (to - from).max(0.0), h)
        };
        if on && !seen.picked.is_empty() {
            let place = within(
                x_of(seen.picked.start),
                x_of(seen.picked.end),
                middle - tall / 2.0,
                tall,
            );
            self.scene
                .fill(id(LINE, one, 0), place, look.px(3.0), look.tone, 0.4);
        }
        if !seen.composed.is_empty() {
            let foot = middle + look.px(10.0);
            let place = within(
                x_of(seen.composed.start),
                x_of(seen.composed.end),
                foot,
                look.hair(),
            );
            self.scene.fill(id(LINE, one, 1), place, 0.0, look.ink, 0.6);
            if !seen.phrase.is_empty() {
                let thick = 2.0 * look.hair();
                let place = within(x_of(seen.phrase.start), x_of(seen.phrase.end), foot, thick);
                self.scene
                    .fill(id(LINE, one, 2), place, 0.0, look.tone, 1.0);
            }
        }
        let text: String = seen.text[first..].iter().collect();
        self.scene
            .words(id(LINE, one, 3), (at.x, middle), at.w, style, &text);
        if on {
            let x = libm::roundf(x_of(seen.caret));
            let caret = Place::new(
                x,
                libm::roundf(middle - look.px(9.0)),
                look.px(1.6).max(1.0),
                libm::roundf(look.px(18.0)),
            );
            self.scene
                .fill(id(LINE, one, 4), caret, 0.0, look.tone, 1.0);
            self.written = Some(Written {
                x: at.x as i32,
                first,
                style,
            });
        }
    }

    /// The words the letters that are written can become.
    fn candidates(&mut self) {
        let look = self.look;
        let desk = self.desk;
        let field = match &desk.rename {
            Some(rename) => &rename.field,
            None if desk.searching => &desk.search,
            None => return,
        };
        let (Some(view), Some(written)) = (field.composer.candidates(), self.written) else {
            return;
        };
        let seen = field.seen();
        let from = seen.phrase.start.max(written.first);
        let lead: String = seen.text[written.first..from].iter().collect();
        let x = written.x as f32 + vector::measure(&lead, written.style) as f32;
        let Some(line) = self
            .zones
            .iter()
            .rev()
            .find(|one| matches!(one.1, Zone::Search | Zone::Name(_)))
            .map(|one| one.0)
        else {
            return;
        };
        let style = self.text(15.0, look.ink);
        let small = self.text(12.0, look.soft);
        let row = look.whole(30.0);
        let pad = look.whole(5.0);
        let words: Vec<String> = view
            .items
            .iter()
            .map(|item| item.text().iter().collect())
            .collect();
        let long = words
            .iter()
            .map(|text| vector::measure(text, style))
            .max()
            .unwrap_or(0) as f32;
        let wide = libm::roundf(long + look.px(48.0)).max(look.px(120.0));
        let foot = look.whole(24.0);
        let high = words.len() as f32 * row + 2.0 * pad + foot;
        let (w, h) = (desk.size.0 as f32, desk.size.1 as f32);
        let x = (x - look.px(30.0)).min(w - wide - pad).max(pad);
        let y = if line.y1 as f32 + high + pad > h {
            line.y0 as f32 - high - pad
        } else {
            line.y1 as f32 + pad
        };
        let at = Place::new(x, y, wide, high);
        self.raised(id(LINE, 50, 0), at, look.px(10.0), look.raised);
        for (one, text) in words.iter().enumerate() {
            let own = Place::new(x + pad, y + pad + one as f32 * row, wide - 2.0 * pad, row);
            let middle = own.y + row / 2.0;
            if one == view.selected {
                self.scene.fill(
                    id(LINE, 60 + one as u32, 0),
                    own,
                    look.px(7.0),
                    look.tone,
                    0.32,
                );
            }
            self.scene.words(
                id(LINE, 60 + one as u32, 1),
                (own.x + look.px(9.0), middle),
                look.px(16.0),
                small,
                &(one + 1).to_string(),
            );
            self.scene.words(
                id(LINE, 60 + one as u32, 2),
                (own.x + look.px(25.0), middle),
                own.w,
                style,
                text,
            );
        }
        let said = format!("{} / {}", view.first + view.selected + 1, view.total);
        let long = vector::measure(&said, small) as f32;
        self.scene.words(
            id(LINE, 50, 4),
            (x + wide - long - look.px(14.0), y + high - pad - foot / 2.0),
            long + 2.0,
            small,
            &said,
        );
    }
}

/// The paper a text lies on when it is read, and its ink.
pub fn sheet_colors(kind: Kind) -> (Rgb, Rgb) {
    if kind == Kind::Code {
        ([0x1C, 0x1E, 0x26], [0xCF, 0xD3, 0xDF])
    } else {
        ([0xF3, 0xF1, 0xEB], [0x26, 0x25, 0x22])
    }
}

/// How a text is written there: its letters, from line to line, and what
/// stays free around it.
pub fn sheet_text(look: &Look, kind: Kind) -> (VectorTextStyle, f32, f32) {
    use crate::ui::text::vector::VectorFace;
    let (face, em) = match kind {
        Kind::Text => (look.face, 17.0),
        _ => (VectorFace::FiraMono, 14.0),
    };
    let style = look.text_in(face, em, sheet_colors(kind).1);
    if kind == Kind::Table {
        return (style, look.whole(em * 2.0), 0.0);
    }
    (style, look.whole(em * 1.7), look.whole(26.0))
}
