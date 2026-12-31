//! What the signs of the bar tell on their cards.
//!
//! A card is laid out, drawn and hit in one pass (`Pen`): without a surface
//! the pass only measures and lists what can be pressed. Everything a card
//! says comes from the snapshot; what is not known is said to be so.

use super::super::alloc::vec::Vec;
use super::super::almanac::{self, Month, Moon};
use super::super::config::ShellKeyboardV1;
use super::super::format::{self, ShellText};
use super::super::glass::{Glass, Look, Stand, Step};
use super::super::home::{self, Air};
use super::super::layout::{ShellLayoutV1, ShellRect, TOP_H};
use super::super::notices::{self, ShellNoticeOpenV1};
use super::super::paint::{self, Rgb, Surface};
use super::super::panels;
use super::super::pen::{self, TILE_R};
use super::super::pixels::Image;
use super::super::pointer::{ShellViewV1, Touch};
use super::super::processes;
use super::super::scale::to_px;
use super::super::settings::ShellSettingsSectionV1;
use super::super::settings::world;
use super::super::snapshot::{ShellNetV1, ShellSnapshotV1};
use super::super::system;
use super::super::widgets::{self, ButtonLevel, Icon};
use super::super::{dots, toasts, updates};
use super::ShellBarSignV1;

pub use super::super::glass::Step as ShellBarStepV1;

/// How wide most cards are, and the room inside their edge.
const W: i32 = 344;
const PAD: i32 = 18;
/// The line that leads on from a card, at its foot.
const FOOT_H: i32 = 36;
/// From the edge of the screen, and from the bar.
const EDGE: i32 = 10;
const BELOW: i32 = 6;

/// What can be done on a card.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellBarDoV1 {
    /// So many months on, or back to this one.
    Month(i8),
    /// Tells of the day at this place of the calendar.
    Day(u8),
    Settings(ShellSettingsSectionV1),
    View(ShellViewV1),
    /// What the notice at this place leads to.
    Notice(u8),
    /// All messages since the start.
    Messages,
    /// No message is shown any more.
    Clear,
    /// The update of this mark goes in.
    Apply(u64),
    /// Japanese (true), or letters.
    Kana(bool),
    Power {
        restart: bool,
    },
}

/// What a card is drawn from.
#[derive(Clone, Copy)]
pub struct ShellBarCardV1<'a> {
    pub sign: ShellBarSignV1,
    pub layout: &'a ShellLayoutV1,
    pub snap: &'a ShellSnapshotV1,
    pub keyboard: ShellKeyboardV1,
    /// The color of what is live.
    pub accent: Rgb,
    /// Which month the calendar shows, counted from this one.
    pub month: i16,
    /// Messages after this are new to the person, on the clock of
    /// `ShellSnapshotV1::uptime_ms`.
    pub seen_ms: u64,
    pub hover: Option<ShellBarDoV1>,
    pub pressed: bool,
}

/// How large a card is, in units, and what can be pressed on it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ShellBarPlanV1 {
    pub w: i32,
    pub h: i32,
    pub parts: Vec<(ShellBarDoV1, ShellRect)>,
}

impl ShellBarPlanV1 {
    /// What lies under a point of the card.
    pub fn at(&self, x: i32, y: i32) -> Option<ShellBarDoV1> {
        self.parts
            .iter()
            .find(|(_, r)| r.contains(x, y))
            .map(|(does, _)| *does)
    }
}

// ---- what is shown elsewhere too --------------------------------------------------

/// How much of the memory is taken, in thousandths.
pub(super) fn memory_permille(snap: &ShellSnapshotV1) -> Option<u32> {
    let work = &snap.work;
    let used = work.memory_mib.saturating_sub(work.free_mib);
    (work.memory_mib > 0)
        .then(|| (u64::from(used) * 1000 / u64::from(work.memory_mib.max(1))) as u32)
}

/// How much of the time a picture has at sixty a second the last one took,
/// in thousandths.
pub(super) fn drawing_permille(snap: &ShellSnapshotV1) -> u32 {
    if !snap.live {
        return 0;
    }
    (u64::from(snap.frame_us) * 1000 / 16_667).min(1000) as u32
}

// ---- the pass --------------------------------------------------------------------

/// The pen of a card.
type Pen<'p, 's> = super::super::pen::Pen<'p, 's, ShellBarDoV1>;

impl Pen<'_, '_> {
    /// The name of the card.
    fn title(&mut self, name: &str) -> i32 {
        let cy = self.y + 25;
        let ink = self.th.ink;
        self.words((PAD, cy), (14, ink, true), name, self.w - PAD * 2);
        self.y += 44;
        cy
    }

    /// The line at the foot: where more is, or where it is changed.
    fn foot(&mut self, name: &str, beside: &str, does: ShellBarDoV1) {
        let r = ShellRect {
            x: PAD - 10,
            y: self.y,
            w: self.w - (PAD - 10) * 2,
            h: FOOT_H,
        };
        let touch = self.part(does, r);
        if touch != Touch::Rest {
            self.tile(r, touch.wash());
        }
        let (cy, th) = (r.y + r.h / 2, self.th);
        let ink = if touch == Touch::Rest {
            th.ink_soft
        } else {
            th.ink
        };
        let w = self.words((PAD, cy), (12, ink, false), name, self.w - PAD * 2 - 24);
        self.icon(Icon::After, (r.right() - 14, cy), ink);
        self.at_right(
            (r.right() - 26, cy),
            (12, th.ink_faint),
            beside,
            r.w - w - 56,
        );
        self.y = r.bottom() + 8;
    }
}

/// Lays `card` out, and draws it on `surface` when there is one.
fn pass(card: &ShellBarCardV1<'_>, surface: Option<&mut Surface<'_>>) -> ShellBarPlanV1 {
    let th = pen::on_sheet(&card.layout.theme);
    let mut pen = Pen {
        surface,
        th,
        look: Look::of(&th),
        live: card.accent,
        w: W,
        y: 0,
        hover: card.hover,
        pressed: card.pressed,
        parts: Vec::new(),
    };
    match card.sign {
        ShellBarSignV1::Machine => machine(&mut pen, card),
        ShellBarSignV1::Input => input(&mut pen, card),
        ShellBarSignV1::Updates => waiting(&mut pen),
        ShellBarSignV1::Messages => messages(&mut pen, card),
        ShellBarSignV1::Net => net(&mut pen, card),
        ShellBarSignV1::Work => work(&mut pen, card),
        ShellBarSignV1::Search => search(&mut pen),
        ShellBarSignV1::Clock => clock(&mut pen, card),
    }
    ShellBarPlanV1 {
        w: pen.w,
        h: pen.y,
        parts: pen.parts,
    }
}

/// How large a card is and what can be pressed on it.
pub fn shell_bar_plan(card: &ShellBarCardV1<'_>) -> ShellBarPlanV1 {
    pass(card, None)
}

/// Draws a card in `out`, at the scale of the display.
pub fn shell_bar_content(card: &ShellBarCardV1<'_>, out: &mut Image) -> ShellBarPlanV1 {
    let plan = pass(card, None);
    let th = pen::on_sheet(&card.layout.theme);
    let (w, h) = (to_px(plan.w).max(1) as usize, to_px(plan.h).max(1) as usize);
    out.w = w;
    out.h = h;
    out.px.clear();
    out.px.resize(w * h, pen::solid(th.card));
    match Surface::sized(&mut out.px, (plan.w, plan.h), (w, h), th) {
        Some(mut surface) => pass(card, Some(&mut surface)),
        None => plan,
    }
}

/// The upper left corner of a card of `sign`, `w` wide: under its sign, and
/// not past an edge of the screen.
pub fn shell_bar_place(
    layout: &ShellLayoutV1,
    snap: &ShellSnapshotV1,
    sign: ShellBarSignV1,
    w: i32,
) -> Option<(i32, i32)> {
    let own = layout.in_units();
    let seat = super::seat_of(&own, snap, sign)?;
    let middle = seat.x + (seat.w - w) / 2;
    Some((middle.min(own.w - EDGE - w).max(EDGE), TOP_H + BELOW))
}

/// Draws the sheet of `step` in `out`. Says how far its shadow reaches to
/// the left of it and above it, in pixels.
pub fn shell_bar_sheet(
    layout: &ShellLayoutV1,
    glass: &mut Option<Glass>,
    stage: &mut Image,
    step: &Step<'_>,
    out: &mut Image,
) -> Option<(i32, i32)> {
    let look = Look::of(&layout.theme);
    if !glass
        .as_ref()
        .is_some_and(|glass| glass.suits(look, Stand::NEAR))
    {
        *glass = Some(Glass::new(look, Stand::NEAR));
    }
    let glass = glass.as_ref()?;
    super::super::glass::laid(glass, look, stage, step, out);
    let (side, above, _) = glass.room();
    Some((side, above))
}

// ---- the time --------------------------------------------------------------------

const SKY_H: i32 = 118;
/// A day of the calendar; six weeks are always shown, so that the arrows
/// stay where they are.
const DAY_H: i32 = 28;
const WEEKS: i32 = 6;

fn clock(pen: &mut Pen<'_, '_>, card: &ShellBarCardV1<'_>) {
    let wall = card.snap.wall_clock_s;
    let offset = card.layout.utc_offset_min;
    if wall == 0 {
        pen.title("時計");
        let ink = pen.th.ink_soft;
        let rows = pen.lines(
            (PAD, pen.y),
            (13, ink, false),
            "時刻がまだ分かりません。この機械の時計から読めなかったようです。",
            (pen.w - PAD * 2, 20, 3),
        );
        pen.y += rows * 20 + 14;
        return;
    }
    let local = format::local_seconds(wall, offset);
    let today = local / 86_400;
    sky(pen, card, local);
    let shown = Month::of(today).later(card.month);
    month_line(pen, card, shown);
    days(pen, shown, today, offset == 540);
    moon_and_place(pen, card, offset);
    pen.y += PAD - 2;
}

/// The sky over the sea as it is now, with the time and the date.
fn sky(pen: &mut Pen<'_, '_>, card: &ShellBarCardV1<'_>, local: u64) {
    let hour = (local % 86_400) as f32 / 3600.0;
    let air = Air::of(card.layout);
    let r = ShellRect {
        x: 0,
        y: 0,
        w: pen.w,
        h: SKY_H,
    };
    let time = format::clock_hm(local);
    pen.draw(|surface| {
        home::draw_small(surface, r, hour, air);
        home::small_time(
            surface,
            (PAD as f32 - 2.0, 24.0),
            44.0,
            time.as_str(),
            (hour, air),
        );
    });
    let over = home::over_sky(&pen.th);
    pen.words(
        (PAD, 90),
        (13, over.ink, true),
        home::date_line(local).as_str(),
        pen.w - PAD * 2,
    );
    pen.y = SKY_H;
}

fn month_line(pen: &mut Pen<'_, '_>, card: &ShellBarCardV1<'_>, shown: Month) {
    const ROUND: i32 = 26;
    let cy = pen.y + 26;
    let th = pen.th;
    let name = format::text(format_args!("{}年 {}月", shown.year, shown.month));
    pen.words((PAD, cy), (14, th.ink, true), name.as_str(), 160);
    let mut right = pen.w - PAD + 4;
    for (by, icon) in [(1, Icon::After), (-1, Icon::Before)] {
        let r = ShellRect {
            x: right - ROUND,
            y: cy - ROUND / 2,
            w: ROUND,
            h: ROUND,
        };
        let touch = pen.part(ShellBarDoV1::Month(by), r);
        pen.draw(|surface| {
            let ink = widgets::round_button(surface, r, touch);
            widgets::icon(surface, icon, r.x + r.w / 2, r.y + r.h / 2, ink);
        });
        right = r.x - 6;
    }
    if card.month != 0 {
        pen.button(
            (right, cy),
            "今日",
            ButtonLevel::Quiet,
            ShellBarDoV1::Month(0),
        );
    }
    pen.y = cy + 20;
}

fn days(pen: &mut Pen<'_, '_>, shown: Month, today: u64, japan: bool) {
    let th = pen.th;
    let off_ink = pen.look.grave;
    let each = (pen.w - (PAD - 6) * 2) / 7;
    let left = (pen.w - each * 7) / 2;
    for (at, name) in ["日", "月", "火", "水", "木", "金", "土"]
        .into_iter()
        .enumerate()
    {
        let ink = if at == 0 { off_ink } else { th.ink_faint };
        let cx = left + each * at as i32 + each / 2;
        pen.in_middle((cx, pen.y + 8), (11, ink, false), name, each);
    }
    let top = pen.y + 20;
    let (from, _) = shown.rows();
    let off = |day: u64| {
        if japan { almanac::day_off(day) } else { None }
    };
    let mut told = None;
    for at in 0..WEEKS * 7 {
        let day = from + at as u64;
        let r = ShellRect {
            x: left + at % 7 * each,
            y: top + at / 7 * DAY_H,
            w: each,
            h: DAY_H,
        };
        let touch = pen.part(ShellBarDoV1::Day(at as u8), r);
        let (cx, cy) = (r.x + r.w / 2, r.y + r.h / 2);
        let (_, month, number) = format::civil(day);
        let own = month == shown.month;
        let free = off(day).is_some();
        if touch != Touch::Rest {
            told = Some(day);
        }
        let live = pen.live;
        let (ink, strong) = if day == today {
            pen.draw(|surface| {
                paint::fill_circle(surface, cx as f32, cy as f32, 12.5, live, 255);
            });
            (th.card, true)
        } else {
            if touch != Touch::Rest {
                pen.draw(|surface| {
                    paint::fill_circle(
                        surface,
                        cx as f32,
                        cy as f32,
                        12.5,
                        th.line,
                        touch.wash() + 12,
                    );
                });
            }
            let ink = match (own, free || at % 7 == 0) {
                (true, true) => off_ink,
                (true, false) => th.ink,
                (false, true) => paint::mix(th.card, off_ink, 0.45),
                (false, false) => paint::mix(th.card, th.ink_faint, 0.62),
            };
            (ink, false)
        };
        let number = format::text(format_args!("{number}"));
        pen.in_middle((cx, cy), (13, ink, strong), number.as_str(), each);
        if free && own && day != today {
            pen.draw(|surface| {
                paint::fill_circle(surface, cx as f32, (cy + 11) as f32, 1.4, off_ink, 230);
            });
        }
    }
    let cy = top + WEEKS * DAY_H + 16;
    let words = match told {
        Some(day) => of_day(day, today, off(day)),
        None => of_today(today, japan),
    };
    pen.in_middle(
        (pen.w / 2, cy),
        (12, th.ink_soft, false),
        words.as_str(),
        pen.w - PAD * 2,
    );
    pen.y = cy + 20;
}

/// How far a day is from today.
fn away(day: u64, today: u64) -> ShellText {
    match day as i64 - today as i64 {
        0 => format::plain("今日"),
        1 => format::plain("明日"),
        -1 => format::plain("昨日"),
        far if far > 0 => format::text(format_args!("あと{far}日")),
        far => format::text(format_args!("{}日前", -far)),
    }
}

/// "5月3日 日曜日・憲法記念日・あと124日".
fn of_day(day: u64, today: u64, off: Option<&str>) -> ShellText {
    let date = home::date_line(day * 86_400);
    let (date, away) = (date.as_str(), away(day, today));
    match off {
        Some(name) => format::text(format_args!("{date}・{name}・{}", away.as_str())),
        None => format::text(format_args!("{date}・{}", away.as_str())),
    }
}

/// What there is to say of today: that nobody works, or when that is next.
fn of_today(today: u64, japan: bool) -> ShellText {
    if japan {
        if let Some(name) = almanac::day_off(today) {
            return format::text(format_args!("今日は{name}です"));
        }
        if let Some((day, name)) = almanac::next_day_off(today) {
            let (_, month, number) = format::civil(day);
            return format::text(format_args!(
                "次の休日は {month}月{number}日 {name}（{}）",
                away(day, today).as_str()
            ));
        }
    }
    let (year, ..) = format::civil(today);
    let gone = today - format::day_of(year, 1, 1) + 1;
    let whole = format::day_of(year + 1, 1, 1) - format::day_of(year, 1, 1);
    format::text(format_args!(
        "{year}年の {gone}日目・残り {}日",
        whole - gone
    ))
}

/// The moon as it is, and the place whose time the clock tells.
fn moon_and_place(pen: &mut Pen<'_, '_>, card: &ShellBarCardV1<'_>, offset: i16) {
    const H: i32 = 58;
    let th = pen.th;
    let whole = pen.w - (PAD - 4) * 2;
    let sky = ShellRect {
        x: PAD - 4,
        y: pen.y,
        w: whole * 60 / 100,
        h: H,
    };
    pen.tile(sky, 13);
    let moon = Moon::at(card.snap.wall_clock_s);
    pen.draw(|surface| {
        moon.draw(surface, ((sky.x + 30) as f32, (sky.y + H / 2) as f32), 18.0);
    });
    let x = sky.x + 60;
    let room = sky.right() - 8 - x;
    pen.words((x, sky.y + 21), (13, th.ink, false), moon.name(), room);
    let (_, month, day) = format::civil(format::local_seconds(moon.next_s, offset) / 86_400);
    let next = format::text(format_args!(
        "{}は {month}月{day}日",
        if moon.fills { "満月" } else { "新月" }
    ));
    pen.words(
        (x, sky.y + 39),
        (11, th.ink_faint, false),
        next.as_str(),
        room,
    );

    let place = ShellRect {
        x: sky.right() + 8,
        w: whole - sky.w - 8,
        ..sky
    };
    let touch = pen.part(ShellBarDoV1::Settings(ShellSettingsSectionV1::Clock), place);
    pen.tile(place, 13 + touch.wash());
    let known = world::of(offset);
    let name = match known {
        Some(at) => world::PLACES[at].label(),
        None => format::offset(offset),
    };
    // Its first city: the tile is narrow.
    let name = name.as_str().split('・').next().unwrap_or("");
    let x = place.x + 14;
    let room = place.right() - 10 - x;
    pen.words((x, place.y + 21), (13, th.ink, false), name, room);
    pen.words(
        (x, place.y + 39),
        (11, th.ink_faint, false),
        "時計の場所",
        room,
    );
    pen.y = sky.bottom();
}

// ---- what arrived -----------------------------------------------------------------

fn messages(pen: &mut Pen<'_, '_>, card: &ShellBarCardV1<'_>) {
    let snap = card.snap;
    let th = pen.th;
    let cy = pen.title("お知らせ");
    let kept = snap.notices.as_slice();
    if kept.is_empty() {
        let (cx, cy) = (pen.w / 2, pen.y + 40);
        pen.draw(|surface| {
            paint::fill_circle(surface, cx as f32, cy as f32, 25.0, th.line, 16);
        });
        pen.icon(Icon::Bell, (cx, cy), th.ink_faint);
        pen.in_middle(
            (cx, cy + 46),
            (13, th.ink_soft, false),
            "新しいお知らせはありません",
            pen.w - PAD * 2,
        );
        pen.y = cy + 70;
    } else {
        pen.button(
            (pen.w - PAD + 8, cy),
            "消す",
            ButtonLevel::Quiet,
            ShellBarDoV1::Clear,
        );
        for (at, notice) in kept.iter().enumerate() {
            row_of(pen, card, at, notice);
        }
        pen.y += 4;
    }
    if snap.messages > 0 {
        let count = format::text(format_args!("{} 件", snap.messages));
        pen.foot(
            "起動してからのお知らせ",
            count.as_str(),
            ShellBarDoV1::Messages,
        );
    } else {
        pen.y += 8;
    }
}

/// One message: what it tells, when it came, and where it leads.
fn row_of(
    pen: &mut Pen<'_, '_>,
    card: &ShellBarCardV1<'_>,
    at: usize,
    notice: &notices::ShellNoticeV1,
) {
    const STEP: i32 = 19;
    const MORE: i32 = 18;
    let th = pen.th;
    let new = notice.at_ms > card.seen_ms;
    let (x, top) = (PAD + 18, pen.y);
    let room = pen.w - PAD - x;
    let (first, more) = notices::told(notice.text.as_str());
    let age = notices::age(card.snap.uptime_ms.saturating_sub(notice.at_ms));
    let does = match notice.open {
        ShellNoticeOpenV1::Nothing => None,
        ShellNoticeOpenV1::UpdateApply(_) => Some("入れる"),
        ShellNoticeOpenV1::Again { .. } | ShellNoticeOpenV1::Reopen => Some("もう一度開く"),
        ShellNoticeOpenV1::OldData(_) => Some("データも戻す"),
        ShellNoticeOpenV1::Picture => Some("見る"),
        _ => Some("開く"),
    };
    // The words first: how many lines they take is how high the row is. The
    // age stands beside the first of them, what it leads to beside the last.
    let small = |words: &str| paint::measure(words, th.text(11, [0; 3]));
    let first_w = room - small(age.as_str()) - 12;
    let more_w = room - does.map_or(0, |does| small(does) + 14);
    let count = |px: u16, words: &str, w: i32| toasts::wrapped(&th, px, words, w).1 as i32;
    let firsts = count(13, first, first_w);
    let mores = more
        .map_or(0, |more| count(12, more, more_w))
        .max(i32::from(does.is_some()));
    let r = ShellRect {
        x: PAD - 10,
        y: top,
        w: pen.w - (PAD - 10) * 2,
        h: firsts * STEP + mores * MORE + 16,
    };
    if does.is_some() {
        let touch = pen.part(ShellBarDoV1::Notice(at as u8), r);
        if touch != Touch::Rest {
            pen.tile(r, touch.wash());
        }
    }
    let ink = if new { th.ink } else { th.ink_soft };
    pen.lines((x, top + 8), (13, ink, false), first, (first_w, STEP, 2));
    pen.at_right(
        (pen.w - PAD, top + 8 + STEP / 2),
        (11, th.ink_faint),
        age.as_str(),
        120,
    );
    if let Some(more) = more {
        let ink = if new { th.ink_soft } else { th.ink_faint };
        let y = top + 8 + firsts * STEP;
        pen.lines((x, y), (12, ink, false), more, (more_w, MORE, 2));
    }
    let color = notice.kind.color(&th, pen.live);
    pen.draw(|surface| {
        let (cx, cy) = ((PAD + 4) as f32, (top + 8 + STEP / 2) as f32);
        let (radius, alpha) = if new { (3.6, 255) } else { (3.0, 120) };
        if new {
            paint::radial_glow(surface, r, cx, cy, 11.0, color, 70, (0.0, 0.0));
        }
        paint::fill_circle(surface, cx, cy, radius, color, alpha);
    });
    if let Some(does) = does {
        pen.at_right(
            (pen.w - PAD, r.bottom() - 8 - MORE / 2),
            (11, paint::mix(th.ink_faint, pen.live, 0.75)),
            does,
            120,
        );
    }
    pen.y = r.bottom() + 2;
}

fn waiting(pen: &mut Pen<'_, '_>) {
    let th = pen.th;
    let headline =
        updates::with_board(|board| board.waiting.as_ref().map(updates::waiting_headline));
    let Some(headline) = headline else {
        pen.title("更新");
        pen.words(
            (PAD, pen.y + 10),
            (13, th.ink_soft, false),
            "届いた更新を調べています",
            pen.w - PAD * 2,
        );
        pen.y += 36;
        return;
    };
    // The parcel on a tile of the live color, its title beside it.
    const TILE: i32 = 40;
    let tile = ShellRect {
        x: PAD,
        y: PAD,
        w: TILE,
        h: TILE,
    };
    let live = pen.live;
    pen.draw(|surface| {
        paint::fill_round_rect(surface, tile, TILE_R, live, 44);
        widgets::icon(
            surface,
            Icon::Parcel,
            tile.x + TILE / 2,
            tile.y + TILE / 2,
            live,
        );
    });
    let x = tile.right() + 14;
    let room = pen.w - PAD - x;
    let rows = pen.lines(
        (x, PAD - 1),
        (14, th.ink, true),
        &headline.title,
        (room, 20, 2),
    );
    let mut y = PAD - 1 + rows * 20 + 3;
    if let Some((from, to)) = &headline.versions {
        let cy = y + 9;
        let w = pen.words((x, cy), (12, th.ink_faint, false), from, room / 2);
        pen.icon(Icon::After, (x + w + 12, cy), th.ink_faint);
        pen.words(
            (x + w + 24, cy),
            (12, th.ink_soft, false),
            to,
            room - w - 24,
        );
        y += 20;
    }
    y = y.max(tile.bottom()) + 12;
    let wide = pen.w - PAD * 2;
    for news in &headline.news {
        pen.draw(|surface| {
            paint::fill_circle(surface, (PAD + 4) as f32, (y + 10) as f32, 2.2, live, 230);
        });
        y += pen.lines((PAD + 16, y), (13, th.ink, false), news, (wide - 16, 20, 2)) * 20 + 2;
    }
    for line in headline.lines.iter().filter(|line| !line.is_empty()) {
        y += pen.lines((PAD, y), (12, th.ink_faint, false), line, (wide, 18, 2)) * 18 + 2;
    }
    for caution in &headline.cautions {
        pen.draw(|surface| {
            paint::fill_circle(
                surface,
                (PAD + 4) as f32,
                (y + 9) as f32,
                2.6,
                th.attention,
                255,
            );
        });
        y += pen.lines(
            (PAD + 16, y),
            (12, th.attention, false),
            caution,
            (wide - 16, 18, 2),
        ) * 18
            + 2;
    }
    let cy = y + 24;
    // What needs a second thought is not done from here.
    let apply = headline.buttons.iter().find_map(|(press, ..)| match press {
        updates::ShellUpdatesPressV1::Apply(mark) if headline.cautions.is_empty() => Some(*mark),
        _ => None,
    });
    let mut right = pen.w - PAD;
    if let Some(mark) = apply {
        right = pen.button(
            (right, cy),
            "入れる",
            ButtonLevel::Primary,
            ShellBarDoV1::Apply(mark),
        ) - 8;
    }
    pen.button(
        (right, cy),
        "くわしく見る",
        ButtonLevel::Normal,
        ShellBarDoV1::View(ShellViewV1::Updates),
    );
    pen.y = cy + 14 + PAD;
}

// ---- the network --------------------------------------------------------------------

fn net(pen: &mut Pen<'_, '_>, card: &ShellBarCardV1<'_>) {
    const BALL: i32 = 72;
    let th = pen.th;
    pen.title("ネットワーク");
    let there = matches!(
        card.snap.net,
        ShellNetV1::Running | ShellNetV1::RunningCardUnknown
    );
    let (cx, cy) = (pen.w / 2, pen.y + BALL + 8);
    let live = there.then_some(pen.live);
    let when = (card.snap.wall_clock_s, card.layout.utc_offset_min);
    pen.draw(|surface| {
        world::draw_ball(surface, (cx as f32, cy as f32), BALL as f32, when, live);
    });
    let (words, note) = match card.snap.net {
        ShellNetV1::Running => ("使える状態です", "通信の部品も、動かすプログラムも正常です"),
        ShellNetV1::RunningCardUnknown => (
            "動いています",
            "通信の部品のようすは、ここからは分かりません",
        ),
        ShellNetV1::Stopped => (
            "止まっています",
            "部品はありますが、動かすプログラムが止まっています",
        ),
        ShellNetV1::NoCard => (
            "つながっていません",
            "このパソコンには、通信の部品がありません",
        ),
        ShellNetV1::Unknown => ("まだ分かりません", "通信のプログラムの返事を待っています"),
    };
    let line = cy + BALL + 28;
    pen.in_middle((cx, line), (15, th.ink, true), words, pen.w - PAD * 2);
    pen.in_middle(
        (cx, line + 22),
        (12, th.ink_faint, false),
        note,
        pen.w - PAD * 2,
    );
    pen.y = line + 44;
    pen.foot(
        "システムのようす",
        "",
        ShellBarDoV1::View(ShellViewV1::System),
    );
}

// ---- how busy it is -----------------------------------------------------------------

fn work(pen: &mut Pen<'_, '_>, card: &ShellBarCardV1<'_>) {
    const RING: i32 = 37;
    let th = pen.th;
    let snap = card.snap;
    pen.title("いまの忙しさ");
    let busy = snap.work.busy().map(u32::from);
    let memory = memory_permille(snap);
    let used = snap.work.memory_mib.saturating_sub(snap.work.free_mib);
    let (used, used_unit) = system::memory(used);
    let (cost, cost_unit) = panels::frame_cost(snap);
    let rings = [
        (
            "CPU",
            busy,
            busy.map_or(format::plain("--"), |busy| {
                format::text(format_args!("{}", (busy.min(1000) + 5) / 10))
            }),
            "%",
        ),
        (
            "メモリ",
            memory,
            if memory.is_some() {
                used
            } else {
                format::plain("--")
            },
            used_unit,
        ),
        (
            "1枚を描く時間",
            Some(drawing_permille(snap)),
            cost,
            cost_unit,
        ),
    ];
    let each = (pen.w - PAD * 2) / 3;
    let cy = pen.y + RING + 6;
    for (at, (name, share, value, unit)) in rings.into_iter().enumerate() {
        let cx = PAD + each * at as i32 + each / 2;
        let share = share.unwrap_or(0);
        let color = if share >= 900 { th.attention } else { pen.live };
        pen.draw(|surface| {
            ring(surface, (cx as f32, cy as f32), RING as f32, share, color);
        });
        pen.in_middle(
            (cx, cy - 5),
            (18, th.ink, true),
            value.as_str(),
            RING * 2 - 12,
        );
        pen.in_middle(
            (cx, cy + 13),
            (11, th.ink_faint, false),
            unit,
            RING * 2 - 12,
        );
        pen.in_middle((cx, cy + RING + 17), (12, th.ink_soft, false), name, each);
    }
    let top = cy + RING + 38;
    let past = snap.work.last();
    let most = past.iter().copied().max().unwrap_or(0);
    let caption = top + 7;
    let seconds = format::text(format_args!("CPU の直前 {} 秒", past.len()));
    pen.words(
        (PAD, caption),
        (11, th.ink_faint, false),
        seconds.as_str(),
        180,
    );
    let peak = format::text(format_args!("いちばん高いとき {}%", (most + 5) / 10));
    if !past.is_empty() {
        pen.at_right(
            (pen.w - PAD, caption),
            (11, th.ink_faint),
            peak.as_str(),
            180,
        );
    }
    let live = pen.live;
    let chart = ShellRect {
        x: PAD,
        y: top + 20,
        w: pen.w - PAD * 2,
        h: 38,
    };
    pen.draw(|surface| {
        // A desk at rest is a flat line at the bottom, not hills of nothing.
        let scale = u32::from(most).max(250) * 11 / 10;
        paint::sparkline(surface, chart, past, scale, live, None, None);
    });
    pen.y = chart.bottom() + 14;
    // Room for all of them, also while there is less to say: the card keeps
    // its size.
    const ROWS: usize = 3;
    const ROW_H: i32 = 28;
    let rows = pen.y;
    let top = processes::with_processes(|list| system::busiest(list));
    let mut some = false;
    for row in top.iter().flatten().take(ROWS) {
        some = true;
        let cy = pen.y + ROW_H / 2;
        let (name, icon) = system::program_name(row);
        let ink = paint::mix(th.card, th.ink, 0.8);
        pen.icon(icon, (PAD + 8, cy), ink);
        let share = row.cpu_permille.unwrap_or(0);
        let bars = ShellRect {
            x: pen.w - PAD - 48 - 69,
            y: cy - 5,
            w: 69,
            h: 10,
        };
        pen.words(
            (PAD + 28, cy),
            (13, th.ink, false),
            name,
            bars.x - 12 - PAD - 28,
        );
        pen.draw(|surface| {
            system::meter(surface, bars, u32::from(share), live, 1.0);
        });
        pen.at_right(
            (pen.w - PAD, cy),
            (12, th.ink_soft),
            system::share(share).as_str(),
            44,
        );
        pen.y += ROW_H;
    }
    let height = ROWS as i32 * ROW_H;
    if !some {
        let words = if snap.process_list == 0 || busy.is_none() {
            "プログラムごとの忙しさを調べています"
        } else {
            "いまは、どのプログラムも休んでいます"
        };
        pen.in_middle(
            (pen.w / 2, rows + height / 2),
            (12, th.ink_faint, false),
            words,
            pen.w - PAD * 2,
        );
    }
    pen.y = rows + height + 4;
    pen.foot(
        "システムを開く",
        "",
        ShellBarDoV1::View(ShellViewV1::System),
    );
}

/// A ring of grains, `permille` of them lit from the top on.
fn ring(surface: &mut Surface<'_>, (cx, cy): (f32, f32), radius: f32, permille: u32, color: Rgb) {
    const GRAINS: u32 = 40;
    let th = surface.th;
    let hot = th.hot();
    // Something is never nothing.
    let lit = (permille.min(1000) * GRAINS).div_ceil(1000);
    for at in 0..GRAINS {
        let turn =
            at as f32 / GRAINS as f32 * core::f32::consts::TAU - core::f32::consts::FRAC_PI_2;
        let (x, y) = (
            cx + libm::cosf(turn) * radius,
            cy + libm::sinf(turn) * radius,
        );
        if at >= lit {
            dots::grain(surface, x, y, 1.2, th.ink_faint, 0.42);
            continue;
        }
        // Brighter towards its end, which is what is read.
        let along = (at + 1) as f32 / lit as f32;
        dots::grain(
            surface,
            x,
            y,
            1.6 + 0.7 * along,
            paint::mix(color, hot, along * along * along * 0.45),
            0.55 + 0.45 * along,
        );
    }
}

// ---- how the keys are read ------------------------------------------------------------

fn input(pen: &mut Pen<'_, '_>, card: &ShellBarCardV1<'_>) {
    const H: i32 = 76;
    pen.w = 304;
    let th = pen.th;
    pen.title("文字の入力");
    let kana = card.snap.input.kana;
    let each = (pen.w - PAD * 2 - 8) / 2;
    let live = pen.live;
    for (at, (letter, name, own)) in [("A", "英数", false), ("\u{3042}", "日本語", true)]
        .into_iter()
        .enumerate()
    {
        let r = ShellRect {
            x: PAD + (each + 8) * at as i32,
            y: pen.y,
            w: each,
            h: H,
        };
        let touch = pen.part(ShellBarDoV1::Kana(own), r);
        let chosen = own == kana;
        if chosen {
            pen.draw(|surface| {
                paint::fill_round_rect(surface, r, TILE_R, live, 40 + touch.wash() / 2);
                if th.outlined() {
                    paint::stroke_round_rect(surface, r, TILE_R, live, 255);
                }
            });
        } else {
            pen.tile(r, 13 + touch.wash());
        }
        let ink = if chosen { live } else { th.ink_soft };
        let cx = r.x + r.w / 2;
        pen.in_middle((cx, r.y + 30), (26, ink, true), letter, r.w);
        let ink = if chosen { th.ink } else { th.ink_faint };
        pen.in_middle((cx, r.y + 59), (12, ink, false), name, r.w);
    }
    pen.y += H + 14;
    let cy = pen.y + 10;
    let w = pen.words((PAD, cy), (12, th.ink_faint, false), "キーでも", 100);
    let mut x = PAD + w + 10;
    for key in ["Alt+I", "全角/半角"] {
        let wide = widgets::key_cap_width_in(&th, key);
        pen.draw(|surface| {
            let _ = widgets::key_cap(surface, x + wide, cy, key);
        });
        x += wide + 6;
    }
    pen.y = cy + 20;
    pen.foot(
        "キーボード",
        card.keyboard.said(),
        ShellBarDoV1::Settings(ShellSettingsSectionV1::Keyboard),
    );
}

// ---- the search -----------------------------------------------------------------------

fn search(pen: &mut Pen<'_, '_>) {
    const KEY: &str = "Ctrl+P";
    const NOTE: &str = "アプリ、窓、設定、できること";
    let th = pen.th;
    let key = widgets::key_cap_width_in(&th, KEY);
    let name_w = paint::measure("探す", th.text(14, th.ink).semibold());
    let note_w = paint::measure(NOTE, th.text(12, th.ink));
    pen.w = PAD * 2 + (name_w + 14 + key).max(note_w);
    pen.words((PAD, 25), (14, th.ink, true), "探す", name_w + 2);
    let right = pen.w - PAD;
    pen.draw(|surface| {
        let _ = widgets::key_cap(surface, right, 25, KEY);
    });
    pen.words((PAD, 48), (12, th.ink_faint, false), NOTE, note_w + 2);
    pen.y = 66;
}

// ---- the machine ------------------------------------------------------------------------

fn machine(pen: &mut Pen<'_, '_>, card: &ShellBarCardV1<'_>) {
    const TILE: i32 = 54;
    pen.w = 328;
    let th = pen.th;
    let (snap, live) = (card.snap, pen.live);
    let tile = ShellRect {
        x: PAD,
        y: PAD,
        w: TILE,
        h: TILE,
    };
    let kind = card.layout.mark;
    let night = home::over_sky(&th);
    pen.draw(|surface| {
        paint::fill_round_rect(surface, tile, 14, night.bar, 255);
        let own = surface.th;
        surface.th = night;
        dots::mark_large(
            surface,
            ((tile.x + TILE / 2) as f32, (tile.y + TILE / 2) as f32),
            8.0,
            kind,
        );
        surface.th = own;
    });
    let x = tile.right() + 15;
    let room = pen.w - PAD - x;
    pen.words((x, tile.y + 17), (18, th.ink, true), "Kagiroi", room);
    let (class, words) = system::sentence(snap);
    let dot = class.dot(&th, live);
    pen.draw(|surface| {
        paint::fill_circle(surface, (x + 4) as f32, (tile.y + 41) as f32, 3.4, dot, 255);
    });
    pen.words(
        (x + 14, tile.y + 41),
        (12, th.ink_soft, false),
        words.as_str(),
        room - 14,
    );
    pen.y = tile.bottom() + 16;

    let map = card.layout.pixels();
    let used = snap.work.memory_mib.saturating_sub(snap.work.free_mib);
    let ((used, used_unit), (all, all_unit)) =
        (system::memory(used), system::memory(snap.work.memory_mib));
    let facts = [
        ("動いている時間", system::lasting(snap.since_boot_ms())),
        (
            "メモリ",
            if snap.work.memory_mib == 0 {
                format::plain("--")
            } else {
                format::text(format_args!(
                    "{} {all_unit} のうち {} {used_unit}",
                    all.as_str(),
                    used.as_str()
                ))
            },
        ),
        ("ディスク", format::plain(disk(snap.storage_label))),
        (
            "画面",
            format::text(format_args!("{} \u{d7} {}", map.px.0, map.px.1)),
        ),
        (
            "描画",
            format::plain(if snap.gpu_active { "GPU" } else { "CPU" }),
        ),
    ];
    for (name, value) in facts {
        let cy = pen.y + 12;
        let w = pen.words((PAD, cy), (12, th.ink_faint, false), name, 140);
        pen.at_right(
            (pen.w - PAD, cy),
            (12, th.ink),
            value.as_str(),
            pen.w - PAD * 2 - w - 12,
        );
        pen.y += 24;
    }
    pen.y += 12;

    const H: i32 = 62;
    let doing = [
        (
            Icon::Gear,
            "設定",
            ShellBarDoV1::View(ShellViewV1::Settings),
        ),
        (
            Icon::Pulse,
            "システム",
            ShellBarDoV1::View(ShellViewV1::System),
        ),
        (Icon::Back, "再起動", ShellBarDoV1::Power { restart: true }),
        (Icon::Power, "電源", ShellBarDoV1::Power { restart: false }),
    ];
    let each = (pen.w - (PAD - 4) * 2 - 6 * 3) / 4;
    for (at, (icon, name, does)) in doing.into_iter().enumerate() {
        let r = ShellRect {
            x: PAD - 4 + (each + 6) * at as i32,
            y: pen.y,
            w: each,
            h: H,
        };
        let touch = pen.part(does, r);
        pen.tile(r, 13 + touch.wash());
        let grave = matches!(does, ShellBarDoV1::Power { .. });
        let ink = match (touch, grave) {
            (Touch::Rest, _) => th.ink_soft,
            (_, true) => pen.look.grave,
            (_, false) => th.ink,
        };
        let cx = r.x + r.w / 2;
        let down = i32::from(touch == Touch::Pressed);
        pen.icon(icon, (cx, r.y + 23 + down), ink);
        pen.in_middle((cx, r.y + 46 + down), (12, ink, false), name, r.w - 4);
    }
    pen.y += H + PAD - 4;
}

/// Whether things are kept, in words.
fn disk(label: &str) -> &'static str {
    match label {
        "mounted" => "使えます",
        "full" => "いっぱいです",
        "error" => "読み書きできません",
        "no disk" => "ありません",
        _ => "準備しています",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_day_is_told_with_its_name_and_how_far_it_is() {
        let today = format::day_of(2026, 12, 30);
        let new_year = format::day_of(2027, 1, 1);
        assert_eq!(
            of_day(new_year, today, almanac::day_off(new_year)).as_str(),
            "1月1日 金曜日・元日・あと2日"
        );
        assert_eq!(
            of_day(today + 1, today, None).as_str(),
            "12月31日 木曜日・明日"
        );
        assert_eq!(
            of_day(today - 5, today, None).as_str(),
            "12月25日 金曜日・5日前"
        );
        assert_eq!(
            of_today(today, true).as_str(),
            "次の休日は 1月1日 元日（あと2日）"
        );
        assert_eq!(of_today(new_year, true).as_str(), "今日は元日です");
        assert_eq!(
            of_today(today, false).as_str(),
            "2026年の 364日目・残り 1日"
        );
    }
}
