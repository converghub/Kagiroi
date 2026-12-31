//! The world as grains of light, for the setting of the clock: where it is
//! day right now, and which part of it has the time that is chosen.
//!
//! The land is a coarse mask of grains two and a half degrees apart, drawn
//! from outlines written down by hand for this desktop. It is a picture to
//! find a place by, not a map to measure on.

use super::super::dots;
use super::super::format::ShellText;
use super::super::layout::ShellRect;
use super::super::paint::{self, Rgb, Surface};

const COLS: usize = 144;
const ROWS: usize = 62;
/// Degrees between two grains of a row. Rows stand closer by `ROW`, so that
/// every grain has six neighbors.
const STEP: f32 = 2.5;
const ROW: f32 = 0.866;
/// The latitude of the upper edge.
const NORTH: f32 = 78.0;

/// Where there is land, a bit for each grain, the west first.
static LAND: [[u8; COLS / 8]; ROWS] = [
    *b"\x00\x00\x00\x7f\xff\x0f\xff\xff\x00\x03\x00\x00\x00\x00\xe0\x00\x00\x00",
    *b"\x00\x00\x00\x00\x38\x00\xff\xff\x00\x00\x00\x01\x80\x3f\xf0\x00\x00\x00",
    *b"\x00\x00\x03\x1e\x07\xc0\x3f\xff\x00\x00\x00\x06\x01\xff\xff\xe0\x00\x00",
    *b"\x01\xfc\x00\xfc\x67\xe0\x3f\xfc\x00\x00\xf0\x00\x1f\xff\xff\xff\xfc\x00",
    *b"\x83\xff\xff\xfc\x7e\x3c\x1f\xf0\x00\x03\xfe\x3f\xff\xff\xff\xff\xff\xff",
    *b"\xe7\xff\xff\xff\xfc\x3c\x3f\x83\x80\x07\xfc\x7f\xff\xff\xff\xff\xff\xff",
    *b"\x03\xff\xff\xff\xf8\x1c\x0f\x01\xc0\x0f\x7f\xff\xff\xff\xff\xff\xff\xff",
    *b"\x07\xff\xff\xff\xe0\xc0\x0e\x00\x00\x3e\xff\xff\xff\xff\xff\xff\xff\xfc",
    *b"\x01\xf0\xff\xff\xc0\x74\x00\x00\x00\x3e\x7f\xff\xff\xff\xff\xff\xf8\x60",
    *b"\x00\x80\x3f\xff\xe0\x7e\x00\x00\x06\x0c\x7f\xff\xff\xff\xff\xff\x01\x80",
    *b"\x00\x00\x0f\xff\xfe\x7f\x00\x00\x03\x10\xff\xff\xff\xff\xff\xff\x03\x80",
    *b"\x00\x00\x0f\xff\xfe\xff\x80\x00\x1f\x3f\xff\xff\xff\xff\xff\xff\x02\x00",
    *b"\x00\x00\x07\xff\xff\xff\xc0\x00\x03\xff\xff\xff\xff\xff\xff\xff\xc0\x00",
    *b"\x00\x00\x03\xff\xff\xf8\xc0\x00\x03\xff\xff\xff\xff\xff\xff\xff\x80\x00",
    *b"\x00\x00\x03\xff\xf3\xfe\x00\x00\x01\xff\xff\xff\xff\xff\xff\xfe\x00\x00",
    *b"\x00\x00\x03\xff\xf5\xfc\x00\x00\x01\xff\xe1\xef\xff\xff\xff\xfc\x80\x00",
    *b"\x00\x00\x03\xff\xff\xf0\x00\x00\x0f\x85\xf0\xf7\xff\xff\xff\xf0\xc0\x00",
    *b"\x00\x00\x03\xff\xff\xc0\x00\x00\x0f\x07\xbf\xe7\xff\xff\xff\x61\x00\x00",
    *b"\x00\x00\x01\xff\xff\xc0\x00\x00\x07\x00\xdf\xf7\xff\xff\xff\x21\x80\x00",
    *b"\x00\x00\x01\xff\xff\x80\x00\x00\x05\xf0\x03\xff\xff\xff\xff\x27\x00\x00",
    *b"\x00\x00\x00\xff\xff\x80\x00\x00\x07\xf8\x03\xff\xff\xff\xff\x0e\x00\x00",
    *b"\x00\x00\x00\x7f\xfe\x00\x00\x00\x0f\xfe\xe7\xff\xff\xff\xff\x00\x00\x00",
    *b"\x00\x00\x00\x3f\xfb\x00\x00\x00\x0f\xff\xfb\xff\xff\xff\xff\x80\x00\x00",
    *b"\x00\x00\x00\x3f\x80\x00\x00\x00\x3f\xff\xfb\xf3\xff\xff\xff\x00\x00\x00",
    *b"\x00\x00\x00\x07\x80\x00\x00\x00\x3f\xff\xfd\xfe\x7f\xff\xfe\x00\x00\x00",
    *b"\x00\x00\x00\x07\x81\x00\x00\x00\x7f\xff\xfd\xfe\x1f\xff\xf9\x00\x00\x00",
    *b"\x00\x00\x00\x03\x88\xc0\x00\x00\x3f\xff\xfe\xfe\x0f\xe7\xe0\x00\x00\x00",
    *b"\x00\x00\x00\x03\xf0\x30\x00\x00\x7f\xff\xfe\xfc\x07\x87\xd0\x00\x00\x00",
    *b"\x00\x00\x00\x00\x78\x00\x00\x00\x7f\xff\xff\x78\x03\x81\xe0\x80\x00\x00",
    *b"\x00\x00\x00\x00\x1c\x00\x00\x00\x7f\xff\xff\x40\x07\x01\xe0\x80\x00\x00",
    *b"\x00\x00\x00\x00\x06\x10\x00\x00\x3f\xff\xff\x80\x03\x01\x70\x40\x00\x00",
    *b"\x00\x00\x00\x00\x06\x7e\x00\x00\x3f\xff\xff\xf0\x02\x00\x40\xc0\x00\x00",
    *b"\x00\x00\x00\x00\x01\xff\x00\x00\x1f\xff\xff\xf0\x00\x80\x00\x60\x00\x00",
    *b"\x00\x00\x00\x00\x00\xff\xc0\x00\x0e\x7f\xff\xe0\x00\x00\x82\x00\x00\x00",
    *b"\x00\x00\x00\x00\x00\x7f\xf0\x00\x00\x0f\xff\xe0\x00\x01\x07\x00\x00\x00",
    *b"\x00\x00\x00\x00\x00\xff\xe0\x00\x00\x1f\xff\x80\x00\x01\x1e\x00\x00\x00",
    *b"\x00\x00\x00\x00\x00\xff\xf8\x00\x00\x0f\xff\x80\x00\x00\xce\x84\x00\x00",
    *b"\x00\x00\x00\x00\x01\xff\xfe\x00\x00\x0f\xff\x00\x00\x00\xcd\x0f\x80\x00",
    *b"\x00\x00\x00\x00\x00\xff\xff\xc0\x00\x07\xff\x00\x00\x00\x00\x81\xe0\x00",
    *b"\x00\x00\x00\x00\x00\xff\xff\xc0\x00\x0f\xfe\x00\x00\x00\x38\x01\xe0\x00",
    *b"\x00\x00\x00\x00\x00\x7f\xff\xc0\x00\x07\xff\x00\x00\x00\x01\xc0\x30\x00",
    *b"\x00\x00\x00\x00\x00\x7f\xff\x80\x00\x07\xff\x00\x00\x00\x00\x0c\x80\x00",
    *b"\x00\x00\x00\x00\x00\x3f\xff\x00\x00\x07\xff\x10\x00\x00\x00\x0e\x40\x00",
    *b"\x00\x00\x00\x00\x00\x3f\xff\x00\x00\x0f\xfe\x30\x00\x00\x00\x7e\xc0\x00",
    *b"\x00\x00\x00\x00\x00\x1f\xff\x00\x00\x07\xfe\x30\x00\x00\x00\x7f\xe0\x00",
    *b"\x00\x00\x00\x00\x00\x1f\xfe\x00\x00\x07\xfc\x60\x00\x00\x03\xff\xe0\x40",
    *b"\x00\x00\x00\x00\x00\x0f\xfe\x00\x00\x03\xfc\x60\x00\x00\x07\xff\xf0\x00",
    *b"\x00\x00\x00\x00\x00\x1f\xf8\x00\x00\x03\xf8\x40\x00\x00\x07\xff\xf8\x00",
    *b"\x00\x00\x00\x00\x00\x1f\xf8\x00\x00\x03\xf8\x00\x00\x00\x03\xff\xf8\x00",
    *b"\x00\x00\x00\x00\x00\x1f\xf0\x00\x00\x03\xf0\x00\x00\x00\x07\xff\xf8\x00",
    *b"\x00\x00\x00\x00\x00\x1f\xf0\x00\x00\x01\xf0\x00\x00\x00\x03\xff\xf8\x00",
    *b"\x00\x00\x00\x00\x00\x1f\xc0\x00\x00\x01\xc0\x00\x00\x00\x03\x87\xf0\x00",
    *b"\x00\x00\x00\x00\x00\x1f\x80\x00\x00\x00\x00\x00\x00\x00\x00\x01\xf0\x00",
    *b"\x00\x00\x00\x00\x00\x3f\x80\x00\x00\x00\x00\x00\x00\x00\x00\x00\xe0\x06",
    *b"\x00\x00\x00\x00\x00\x1e\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x02",
    *b"\x00\x00\x00\x00\x00\x3c\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x60\x08",
    *b"\x00\x00\x00\x00\x00\x3c\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x18",
    *b"\x00\x00\x00\x00\x00\x78\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x20",
    *b"\x00\x00\x00\x00\x00\x38\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00",
    *b"\x00\x00\x00\x00\x00\x30\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00",
    *b"\x00\x00\x00\x00\x00\x18\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00",
    *b"\x00\x00\x00\x00\x00\x10\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00",
];

/// A part of the world with one time, and the cities a person finds it by:
/// the name, how it is typed, and where it lies (degrees east and north).
pub(in super::super) struct Place {
    pub(in super::super) minutes: i16,
    cities: &'static [(&'static str, &'static str, i16, i16)],
}

const fn place(minutes: i16, cities: &'static [(&'static str, &'static str, i16, i16)]) -> Place {
    Place { minutes, cities }
}

/// From the west to the east, one for each time that is in use somewhere.
/// Where the clocks are put forward in summer, the time here is winter's.
pub(in super::super) static PLACES: [Place; 33] = [
    place(-660, &[("ミッドウェー", "midway", -177, 28)]),
    place(-600, &[("ホノルル", "honolulu", -158, 21)]),
    place(-540, &[("アンカレッジ", "anchorage", -150, 61)]),
    place(
        -480,
        &[(
            "ロサンゼルス",
            "los angeles san francisco seattle",
            -118,
            34,
        )],
    ),
    place(-420, &[("デンバー", "denver", -105, 40)]),
    place(
        -360,
        &[
            ("シカゴ", "chicago", -88, 42),
            ("メキシコシティ", "mexico city", -99, 19),
        ],
    ),
    place(
        -300,
        &[(
            "ニューヨーク",
            "new york boston washington toronto",
            -74,
            41,
        )],
    ),
    place(-240, &[("サンティアゴ", "santiago", -71, -33)]),
    place(-210, &[("セントジョンズ", "st. john's", -53, 48)]),
    place(
        -180,
        &[
            ("サンパウロ", "sao paulo", -47, -24),
            ("ブエノスアイレス", "buenos aires", -58, -35),
        ],
    ),
    place(-120, &[("南ジョージア", "south georgia", -37, -54)]),
    place(-60, &[("アゾレス", "azores", -26, 38)]),
    place(0, &[("ロンドン", "london utc gmt lisbon", 0, 51)]),
    place(
        60,
        &[
            ("パリ", "paris madrid rome", 2, 49),
            ("ベルリン", "berlin amsterdam vienna", 13, 52),
        ],
    ),
    place(
        120,
        &[
            ("カイロ", "cairo", 31, 30),
            ("ヘルシンキ", "helsinki", 25, 60),
        ],
    ),
    place(
        180,
        &[
            ("モスクワ", "moscow", 38, 56),
            ("イスタンブール", "istanbul", 29, 41),
        ],
    ),
    place(210, &[("テヘラン", "tehran", 51, 36)]),
    place(240, &[("ドバイ", "dubai", 55, 25)]),
    place(270, &[("カブール", "kabul", 69, 35)]),
    place(300, &[("カラチ", "karachi", 67, 25)]),
    place(330, &[("デリー", "delhi india mumbai", 77, 29)]),
    place(345, &[("カトマンズ", "kathmandu", 85, 28)]),
    place(360, &[("ダッカ", "dhaka", 90, 24)]),
    place(390, &[("ヤンゴン", "yangon", 96, 17)]),
    place(
        420,
        &[
            ("バンコク", "bangkok", 101, 14),
            ("ジャカルタ", "jakarta", 107, -6),
        ],
    ),
    place(
        480,
        &[
            ("北京", "beijing shanghai china", 116, 40),
            ("シンガポール", "singapore manila", 104, 1),
            ("台北", "taipei taiwan hong kong", 122, 25),
        ],
    ),
    place(
        540,
        &[
            (
                "東京",
                "tokyo japan jst 日本 osaka kyoto nagoya sapporo fukuoka",
                140,
                36,
            ),
            ("ソウル", "seoul korea", 127, 38),
        ],
    ),
    place(570, &[("ダーウィン", "darwin", 131, -12)]),
    place(600, &[("シドニー", "sydney melbourne", 151, -34)]),
    place(660, &[("ヌメア", "noumea", 166, -22)]),
    place(720, &[("オークランド", "auckland", 175, -37)]),
    place(780, &[("トンガ", "tonga", -175, -21)]),
    place(840, &[("キリティマティ", "kiritimati", -157, 2)]),
];

/// The place whose time is `minutes` from UTC.
pub(in super::super) fn of(minutes: i16) -> Option<usize> {
    PLACES.iter().position(|place| place.minutes == minutes)
}

/// The place whose time is closest to `minutes`.
pub(in super::super) fn nearest(minutes: i16) -> usize {
    let far = |place: &Place| (i32::from(place.minutes) - i32::from(minutes)).abs();
    let mut best = 0;
    for (at, place) in PLACES.iter().enumerate() {
        if far(place) < far(&PLACES[best]) {
            best = at;
        }
    }
    best
}

/// The place `query` (in small letters) names, by one of its cities.
pub(super) fn named(query: &str) -> Option<usize> {
    found(query).map(|(place, _)| place)
}

/// The place and the city of it that `query` (in small letters) names: one
/// with a word that begins with it before one that has it somewhere.
pub(in super::super) fn found(query: &str) -> Option<(usize, usize)> {
    let by = |fits: &dyn Fn(&str) -> bool| {
        PLACES.iter().enumerate().find_map(|(at, place)| {
            let named = |(name, typed, ..): &(&str, &str, i16, i16)| fits(name) || fits(typed);
            place.cities.iter().position(named).map(|city| (at, city))
        })
    };
    let begins =
        |name: &str| name.starts_with(query) || name.split(' ').any(|word| word.starts_with(query));
    by(&begins).or_else(|| by(&|name| name.contains(query)))
}

impl Place {
    /// Its cities, as it is told: "東京・ソウル".
    pub(in super::super) fn label(&self) -> ShellText {
        use core::fmt::Write as _;
        let mut out = ShellText::EMPTY;
        for (at, (name, ..)) in self.cities.iter().enumerate() {
            let _ = write!(out, "{}{name}", if at == 0 { "" } else { "・" });
        }
        out
    }

    /// The name of one of its cities; of the first when it has not so many.
    pub(in super::super) fn city(&self, at: usize) -> &'static str {
        let one = self.cities.get(at).or(self.cities.first());
        one.map_or("", |(name, ..)| *name)
    }

    /// Where one of its cities stands in the picture of the world in `r`.
    pub(in super::super) fn spot(&self, r: ShellRect, at: usize) -> Option<(f32, f32)> {
        let (.., east, north) = self.cities.get(at)?;
        Some(spot(r, f32::from(*east), f32::from(*north)))
    }
}

/// How high the picture is at a width of `w`.
pub(in super::super) fn height(w: i32) -> i32 {
    libm::ceilf(w as f32 / COLS as f32 * ROW * ROWS as f32) as i32
}

/// Where a place of the world stands in the picture in `r`.
fn spot(r: ShellRect, east: f32, north: f32) -> (f32, f32) {
    let pitch = r.w as f32 / COLS as f32;
    (
        r.x as f32 + (east + 180.0) / 360.0 * r.w as f32,
        r.y as f32 + (NORTH - north) / STEP * pitch,
    )
}

/// The place a press at (`x`, `y`) means: that of the city closest to it.
pub(super) fn at(r: ShellRect, x: i32, y: i32) -> Option<usize> {
    city_at(r, x, y).map(|(place, _)| place)
}

/// The place and the city of it that a press at (`x`, `y`) means.
pub(in super::super) fn city_at(r: ShellRect, x: i32, y: i32) -> Option<(usize, usize)> {
    if !r.contains(x, y) {
        return None;
    }
    let mut best: Option<(f32, (usize, usize))> = None;
    for (at, place) in PLACES.iter().enumerate() {
        for (city, (.., east, north)) in place.cities.iter().enumerate() {
            let (cx, cy) = spot(r, f32::from(*east), f32::from(*north));
            // Which time it is goes by how far east; so does the press.
            let (dx, dy) = (cx - x as f32, (cy - y as f32) * 0.55);
            let far = dx * dx + dy * dy;
            if best.is_none_or(|(least, _)| far < least) {
                best = Some((far, (at, city)));
            }
        }
    }
    best.map(|(_, at)| at)
}

/// Where the sun stands straight above at `wall_s`: degrees east and north.
fn sun(wall_s: u64) -> (f32, f32) {
    let day = (wall_s / 86_400 % 1461) as f32 % 365.25;
    let hour = (wall_s % 86_400) as f32 / 3600.0;
    let turn = 2.0 * core::f32::consts::PI * (day + 10.0) / 365.25;
    let mut east = 180.0 - 15.0 * hour;
    if east < -180.0 {
        east += 360.0;
    }
    (east, -23.44 * libm::cosf(turn))
}

/// Whether there is land, by how much of the ground around a place it is.
fn land(east: f32, north: f32) -> f32 {
    let mut found = 0.0;
    for (dx, dy) in [(-0.7, -0.6), (0.7, -0.6), (-0.7, 0.6), (0.7, 0.6)] {
        let row = libm::floorf((NORTH - north - dy) / (STEP * ROW));
        if !(0.0..ROWS as f32).contains(&row) {
            continue;
        }
        let row = row as usize;
        let along = (east + dx + 180.0) / STEP - (row % 2) as f32 * 0.5;
        let col = (libm::floorf(along) as i32).rem_euclid(COLS as i32) as usize;
        if LAND[row][col / 8] & (0x80 >> (col % 8)) != 0 {
            found += 0.25;
        }
    }
    found
}

/// The world as a ball of grains around (`cx`, `cy`), `radius` large, the
/// place whose time is `minutes` in front: its first city wears a ring in
/// `live`, `None` without one.
pub(in super::super) fn draw_ball(
    surface: &mut Surface<'_>,
    (cx, cy): (f32, f32),
    radius: f32,
    (wall_s, minutes): (u64, i16),
    live: Option<Rgb>,
) {
    let th = surface.th;
    let place = &PLACES[nearest(minutes)];
    let (home_east, home_north) = place
        .cities
        .first()
        .map_or((0.0, 0.0), |city| (f32::from(city.2), f32::from(city.3)));
    // Seen from a little nearer to the equator, so that the place is not in
    // the very middle.
    let (east, north) = (home_east + 8.0, home_north * 0.55);
    let (sn, cn) = (libm::sinf(rad(north)), libm::cosf(rad(north)));
    let (sun_east, sun_north) = sun(wall_s);
    let (sd, cd) = (libm::sinf(rad(sun_north)), libm::cosf(rad(sun_north)));
    let (night, day) = if th.dark() {
        ([86, 96, 132], [226, 230, 240])
    } else {
        ([146, 154, 180], [62, 68, 92])
    };
    // The air around it, and the ball under its grains.
    paint::radial_glow(
        surface,
        ShellRect {
            x: (cx - radius * 1.6) as i32,
            y: (cy - radius * 1.6) as i32,
            w: (radius * 3.2) as i32,
            h: (radius * 3.2) as i32,
        },
        cx,
        cy,
        radius * 1.5,
        live.unwrap_or(night),
        if th.dark() { 40 } else { 26 },
        (0.0, 0.0),
    );
    paint::fill_circle(surface, cx, cy, radius + 1.0, th.tile, 255);
    let pitch = (radius / 14.0).max(1.8);
    let rows = (radius / (pitch * ROW)) as i32;
    for row in -rows..=rows {
        let up = -(row as f32) * pitch * ROW / radius;
        let half = libm::sqrtf((1.0 - up * up).max(0.0));
        let cols = (half * radius / pitch) as i32 + 1;
        for col in -cols..=cols {
            let x = (col as f32 + if row % 2 == 0 { 0.0 } else { 0.5 }) * pitch / radius;
            let near = 1.0 - x * x - up * up;
            if near <= 0.0 {
                continue;
            }
            let near = libm::sqrtf(near);
            // Back from the picture to the place it shows.
            let sin_north = (up * cn + near * sn).clamp(-1.0, 1.0);
            let at_north = libm::asinf(sin_north);
            let at_east = rad(east) + libm::atan2f(x, near * cn - up * sn);
            let ground = land(
                at_east * 180.0 / core::f32::consts::PI,
                at_north * 180.0 / core::f32::consts::PI,
            );
            let lit = if wall_s == 0 {
                0.75
            } else {
                let high = sin_north * sd
                    + libm::cosf(at_north) * cd * libm::cosf(at_east - rad(sun_east));
                dots::clamp01((high + 0.12) / 0.3)
            };
            // Towards its edge the ground is seen from the side.
            let turned = 0.35 + 0.65 * near;
            dots::grain(
                surface,
                cx + x * radius,
                cy - up * radius,
                pitch * (0.13 + 0.27 * ground * (0.75 + 0.25 * lit)) * (0.8 + 0.2 * near),
                paint::mix(night, day, lit * (0.35 + 0.65 * ground)),
                turned * (0.22 + 0.74 * ground),
            );
        }
    }
    let Some(live) = live else {
        return;
    };
    let (dn, de) = (rad(home_north), rad(home_east - east));
    let x = libm::cosf(dn) * libm::sinf(de);
    let up = libm::sinf(dn) * cn - libm::cosf(dn) * libm::cosf(de) * sn;
    let (x, y) = (cx + x * radius, cy - up * radius);
    paint::fill_circle(surface, x, y, 2.6, th.tile, 255);
    paint::fill_circle(surface, x, y, 1.8, th.ink, 255);
    paint::ring(surface, x, y, 4.6, 1.3, live, 240);
}

fn rad(degrees: f32) -> f32 {
    degrees * core::f32::consts::PI / 180.0
}

/// What the picture shows besides the land.
pub(in super::super) struct World {
    /// The time now, 0 while it is not known: then no part of it is night.
    pub(in super::super) wall_s: u64,
    /// The time that is chosen, in minutes from UTC, and what it was before
    /// with how far the light has gone over from there.
    pub(in super::super) minutes: i16,
    pub(in super::super) before: i16,
    pub(in super::super) gone: f32,
    /// The place under the pointer.
    pub(in super::super) under: Option<usize>,
    /// Which city of the chosen place is meant, when it is one of them: the
    /// others are only points.
    pub(in super::super) city: Option<usize>,
    pub(in super::super) live: Rgb,
}

/// Draws the world in `r`.
pub(in super::super) fn draw(surface: &mut Surface<'_>, r: ShellRect, world: &World) {
    let th = surface.th;
    let pitch = r.w as f32 / COLS as f32;
    let (night, day) = if th.dark() {
        ([74, 80, 104], [214, 218, 228])
    } else {
        ([152, 158, 178], [70, 74, 92])
    };
    let (sun_east, sun_north) = sun(world.wall_s);
    let (sd, cd) = (libm::sinf(rad(sun_north)), libm::cosf(rad(sun_north)));
    // The column of the chosen time: a band fifteen degrees wide that slides
    // over from the one before.
    let zone = |minutes: i16| f32::from(minutes) / 4.0;
    let middle = dots::lerp(
        zone(world.before),
        zone(world.minutes),
        dots::clamp01(world.gone),
    );
    let band = |east: f32| {
        // Around the date line the band goes on at the other side.
        let mut far = libm::fabsf(east - middle);
        if far > 180.0 {
            far = 360.0 - far;
        }
        dots::clamp01((9.0 - far) / 3.0)
    };
    for (row, line) in LAND.iter().enumerate() {
        let north = NORTH - (row as f32 + 0.5) * STEP * ROW;
        let (sp, cp) = (libm::sinf(rad(north)), libm::cosf(rad(north)));
        let y = r.y as f32 + (row as f32 + 0.5) * pitch * ROW;
        for col in 0..COLS {
            let east = -180.0 + (col as f32 + 0.5 + (row % 2) as f32 * 0.5) * STEP;
            let x = r.x as f32 + (east + 180.0) / 360.0 * r.w as f32;
            let chosen = band(east);
            if line[col / 8] & (0x80 >> (col % 8)) == 0 {
                if chosen > 0.0 {
                    dots::grain(surface, x, y, pitch * 0.12, world.live, 0.55 * chosen);
                }
                continue;
            }
            let lit = if world.wall_s == 0 {
                0.75
            } else {
                let high = sp * sd + cp * cd * libm::cosf(rad(east - sun_east));
                dots::clamp01((high + 0.12) / 0.3)
            };
            let color = paint::mix(
                paint::mix(night, day, lit),
                world.live,
                chosen * (0.6 + 0.25 * lit),
            );
            dots::grain(surface, x, y, pitch * (0.27 + 0.13 * lit), color, 0.96);
        }
    }
    // The cities of the chosen time, and the one under the pointer.
    let shown = of(world.minutes);
    for (at, place) in PLACES.iter().enumerate() {
        let strength = if shown == Some(at) {
            dots::clamp01(world.gone)
        } else if world.under == Some(at) {
            0.7
        } else {
            continue;
        };
        for (nth, (.., east, north)) in place.cities.iter().enumerate() {
            let (x, y) = spot(r, f32::from(*east), f32::from(*north));
            if shown == Some(at) && world.city.is_some_and(|city| city != nth) {
                paint::fill_circle(surface, x, y, 2.0, th.card, (255.0 * strength) as u8);
                paint::fill_circle(surface, x, y, 1.4, th.ink, (190.0 * strength) as u8);
                continue;
            }
            paint::fill_circle(surface, x, y, 2.6, th.card, (255.0 * strength) as u8);
            paint::fill_circle(surface, x, y, 1.9, th.ink, (255.0 * strength) as u8);
            paint::ring(
                surface,
                x,
                y,
                4.2 + 2.4 * (1.0 - strength),
                1.2,
                world.live,
                (235.0 * strength) as u8,
            );
        }
    }
}
