//! dropzone（置き場）: read for Kagiroi, the place a package handed over
//! from the host (`kagiroi-pkg send`) is taken in at. There is no file
//! dragged from a browser here: the host offers a package, and the place
//! shows it hovering over its seat, lit, with what it is and whether it is
//! signed. Taken, the package comes down into the seat and is
//! read in, then checked against its sha256 and signature; checked, it can
//! be put into a generation. A package whose signature does not match is
//! kept out, and the place says so.

use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, SHOW_MS, TOUCH_MS, ease_out};
use super::super::super::paint::{self, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::super::widgets::{self, ButtonLevel};
use super::super::motion::{progress, spring::Spring};
use super::super::{
    Controls, PartLook, PartV1, REST, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::popover;

/// What the host offers: the package's file, its size in tenths of a MiB,
/// and whether its signature matches.
struct Offer {
    file: &'static str,
    name: &'static str,
    tenths: u32,
    signed: bool,
}

const OFFERS: [Offer; 2] = [
    Offer {
        file: "ripgrep-14.1.1.kpkg",
        name: "ripgrep 14.1.1",
        tenths: 21,
        signed: true,
    },
    Offer {
        file: "fd-9.0.0.kpkg",
        name: "fd 9.0.0",
        tenths: 9,
        signed: false,
    },
];

/// How long reading in takes, and checking.
const READ_MS: u64 = 1_200;
const CHECK_MS: u64 = 600;
const WORK_MS: u64 = READ_MS + CHECK_MS;

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 360), scaled(th, 236))
}

/// The seat the package is taken into.
fn seat(th: &ShellThemeV1, r: ShellRect) -> ShellRect {
    ShellRect {
        x: r.x + scaled(th, 4),
        y: r.y + scaled(th, 70),
        w: r.w - scaled(th, 8),
        h: scaled(th, 116),
    }
}

/// The package's card: over the seat while offered, in it once taken.
fn card_at(th: &ShellThemeV1, r: ShellRect, down: f32) -> ShellRect {
    let s = seat(th, r);
    let w = scaled(th, 232);
    let h = scaled(th, 44);
    let above = r.y + scaled(th, 12);
    let inside = s.y + scaled(th, 14);
    ShellRect {
        x: s.x + (s.w - w) / 2,
        y: above + libm::roundf((inside - above) as f32 * down) as i32,
        w,
        h,
    }
}

/// The buttons under the seat, from the left.
fn buttons(th: &ShellThemeV1, r: ShellRect, labels: &[&str]) -> [ShellRect; 2] {
    let s = seat(th, r);
    let h = scaled(th, 26);
    let y = s.bottom() + scaled(th, 12);
    let mut x = r.x + scaled(th, 4);
    let mut out = [ShellRect::EMPTY; 2];
    for (at, label) in labels.iter().enumerate().take(2) {
        let w = widgets::button_width(th, label);
        out[at] = ShellRect { x, y, w, h };
        x += w + scaled(th, 8);
    }
    out
}

/// Where the sample is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    /// Nothing offered.
    Waiting,
    /// The host offers a package.
    Offered,
    /// It is being read in and checked, this far into the work.
    Working(u64),
    /// It was checked: it can go in.
    Checked,
    /// Its signature did not match.
    Refused,
    /// It went into a generation.
    In,
    /// Taking in is turned off.
    Off,
}

struct Shown {
    phase: Phase,
    offer: usize,
    /// How far the card has come down into the seat.
    down: f32,
    /// How long ago the phase began.
    since: u64,
}

/// The spring field of a sample keeps when the package was taken; its
/// card comes down into the seat over `SHOW_MS` from then, eased out, and
/// stays: it lands without going past.
fn falling(at_ms: u64) -> Spring {
    Spring {
        from: 0.0,
        speed: 0.0,
        to: 1.0,
        at_ms,
    }
}

/// How far down the card is `since_ms` after it was taken.
fn landed(since_ms: u64) -> f32 {
    if since_ms == REST {
        1.0
    } else {
        ease_out(progress(since_ms, SHOW_MS))
    }
}

fn shown(look: &PartLook) -> Shown {
    let clock = look.clock_ms;
    let since = if clock == 0 { REST } else { look.since_ms };
    if look.trying {
        let offer = usize::from(look.value >> 8) % OFFERS.len();
        let phase = match (look.state, look.value & 0xFF) {
            (ShellPartStateV1::Hover, _) => Phase::Offered,
            (ShellPartStateV1::Running, _) => {
                Phase::Working(if since == REST { WORK_MS } else { since })
            }
            (ShellPartStateV1::Done, 1) => Phase::In,
            (ShellPartStateV1::Done, _) => Phase::Checked,
            (ShellPartStateV1::Failed, _) => Phase::Refused,
            _ => Phase::Waiting,
        };
        let down = match phase {
            Phase::Offered | Phase::Waiting => 0.0,
            Phase::Working(_) if clock == 0 => 1.0,
            Phase::Working(_) => landed(clock.saturating_sub(look.spring.at_ms)),
            _ => 1.0,
        };
        return Shown {
            phase,
            offer,
            down,
            since,
        };
    }
    let base = Shown {
        phase: Phase::Waiting,
        offer: 0,
        down: 0.0,
        since,
    };
    match look.state {
        ShellPartStateV1::Hover => Shown {
            phase: Phase::Offered,
            ..base
        },
        // Taken: it comes down into the seat as it begins to be read.
        ShellPartStateV1::Pressed => Shown {
            phase: Phase::Working(0),
            down: landed(since),
            ..base
        },
        ShellPartStateV1::Running => Shown {
            phase: Phase::Working(if since == REST { WORK_MS } else { since }),
            down: 1.0,
            ..base
        },
        ShellPartStateV1::Done => Shown {
            phase: Phase::Checked,
            down: 1.0,
            ..base
        },
        ShellPartStateV1::Failed => Shown {
            phase: Phase::Refused,
            offer: 1,
            down: 1.0,
            ..base
        },
        ShellPartStateV1::Disabled => Shown {
            phase: Phase::Off,
            ..base
        },
        _ => base,
    }
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    kit::inside(surface, r, |surface, r| draw_inside(surface, r, look));
}

fn draw_inside(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let s = shown(look);
    let offer = &OFFERS[s.offer];
    // The head: where packages come from.
    let _ = paint::text(
        surface,
        r.x + scaled(&th, 4),
        th.text_top(r.y + scaled(&th, 12), 12),
        th.text(12, th.ink).semibold(),
        "ホストから受け取る",
        r.w / 2,
    );
    let seat_r = seat(&th, r);
    // The seat: its dots lit while a package hovers over it.
    let lit = match s.phase {
        Phase::Offered => {
            if s.since == REST {
                1.0
            } else {
                ease_out(progress(s.since, TOUCH_MS))
            }
        }
        Phase::Working(_) => 1.0 - s.down.clamp(0.0, 1.0) * 0.5,
        _ => 0.0,
    };
    let off = s.phase == Phase::Off;
    if lit > 0.0 {
        paint::fill_round_rect(surface, seat_r, th.radius(), look.live, (22.0 * lit) as u8);
    }
    let dots = if off {
        kit::faded(look.ground, th.ink_dim, 0.6)
    } else {
        paint::mix(th.ink_faint, look.live, lit)
    };
    widgets::seat(surface, seat_r, dots);
    let mid = seat_r.y + seat_r.h / 2;
    let empty = matches!(s.phase, Phase::Waiting | Phase::Off);
    if empty {
        // A tray with an arrow into it, and how packages come.
        let (cx, cy) = (
            (seat_r.x + seat_r.w / 2) as f32,
            (mid - scaled(&th, 14)) as f32,
        );
        let ink = if off { th.ink_dim } else { th.ink_soft };
        let u = scaled(&th, 6) as f32;
        paint::line(
            surface,
            (cx, cy - u * 1.6),
            (cx, cy + u * 0.4),
            1.6,
            ink,
            255,
        );
        paint::line(
            surface,
            (cx - u * 0.8, cy - u * 0.4),
            (cx, cy + u * 0.4),
            1.6,
            ink,
            255,
        );
        paint::line(
            surface,
            (cx + u * 0.8, cy - u * 0.4),
            (cx, cy + u * 0.4),
            1.6,
            ink,
            255,
        );
        paint::line(
            surface,
            (cx - u * 1.6, cy + u * 0.6),
            (cx - u * 1.6, cy + u * 1.4),
            1.6,
            ink,
            255,
        );
        paint::line(
            surface,
            (cx - u * 1.6, cy + u * 1.4),
            (cx + u * 1.6, cy + u * 1.4),
            1.6,
            ink,
            255,
        );
        paint::line(
            surface,
            (cx + u * 1.6, cy + u * 1.4),
            (cx + u * 1.6, cy + u * 0.6),
            1.6,
            ink,
            255,
        );
        let words = if off {
            "受け取りは止めてあります（pkg.receive = off）"
        } else {
            "kagiroi-pkg send で渡すと、ここに届きます"
        };
        let style = th.text(12, if off { th.ink_faint } else { th.ink_soft });
        let w = paint::measure(words, style);
        let _ = paint::text(
            surface,
            seat_r.x + (seat_r.w - w).max(0) / 2,
            th.text_top(mid + scaled(&th, 20), 12),
            style,
            words,
            seat_r.w,
        );
    } else {
        draw_card(surface, card_at(&th, r, s.down), offer, &s, look);
        if s.phase == Phase::Offered {
            let words = "置くと受け取ります";
            let style = th.text(11, th.ink_soft);
            let w = paint::measure(words, style);
            let _ = paint::text(
                surface,
                seat_r.x + (seat_r.w - w) / 2,
                th.text_top(seat_r.bottom() - scaled(&th, 18), 11),
                style,
                words,
                w + 1,
            );
        }
        draw_progress(surface, seat_r, offer, &s, look);
    }
    // The buttons the sample is worked with.
    if look.trying {
        let labels: &[&str] = match s.phase {
            Phase::Waiting => &["渡す（ホストの見本）"],
            Phase::Offered => &["受け取る", "断る"],
            Phase::Checked => &["世代に入れる", "もう一度"],
            Phase::Refused | Phase::In => &["もう一度"],
            _ => &[],
        };
        let rects = buttons(&th, r, labels);
        for (at, label) in labels.iter().enumerate() {
            let (lit, pressed) = popover::touched(look, at as u8);
            popover::small_button(
                surface,
                rects[at],
                label,
                if at == 0 {
                    ButtonLevel::Primary
                } else {
                    ButtonLevel::Normal
                },
                lit,
                pressed,
                true,
            );
        }
    }
}

/// The package's card: what it is, its size and whether it is signed.
fn draw_card(surface: &mut Surface<'_>, c: ShellRect, offer: &Offer, s: &Shown, _look: &PartLook) {
    let th = surface.th;
    widgets::sheet(surface, c);
    let pad = scaled(&th, 10);
    let ico = ShellRect {
        x: c.x + pad,
        y: c.y + (c.h - scaled(&th, 26)) / 2,
        w: scaled(&th, 26),
        h: scaled(&th, 26),
    };
    paint::fill_round_rect(surface, ico, scaled(&th, 6), th.line, 22);
    let style = kit::digits(th.text(11, th.ink));
    let w = paint::measure("pkg", style);
    let _ = paint::text(
        surface,
        ico.x + (ico.w - w) / 2,
        th.text_top(ico.y + ico.h / 2, 11),
        style,
        "pkg",
        w + 1,
    );
    let x = ico.right() + scaled(&th, 10);
    let _ = paint::text(
        surface,
        x,
        th.text_top(c.y + scaled(&th, 15), 12),
        kit::digits(th.text(12, th.ink)),
        offer.file,
        c.right() - pad - x,
    );
    let sub = super::super::super::format::text(format_args!(
        "{}.{} MiB ・ {}",
        offer.tenths / 10,
        offer.tenths % 10,
        if offer.signed || !matches!(s.phase, Phase::Refused) {
            "署名あり"
        } else {
            "署名が合わない"
        }
    ));
    let _ = paint::text(
        surface,
        x,
        th.text_top(c.y + scaled(&th, 31), 11),
        th.text(
            11,
            if matches!(s.phase, Phase::Refused) {
                th.attention
            } else {
                th.ink_faint
            },
        ),
        sub.as_str(),
        c.right() - pad - x,
    );
}

/// Under the card: the reading in and the check, then what came of them.
fn draw_progress(
    surface: &mut Surface<'_>,
    seat_r: ShellRect,
    offer: &Offer,
    s: &Shown,
    look: &PartLook,
) {
    let th = surface.th;
    let x = seat_r.x + scaled(&th, 16);
    let w = seat_r.w - scaled(&th, 32);
    let bar_y = seat_r.y + scaled(&th, 72);
    let line_cy = bar_y + scaled(&th, 20);
    match s.phase {
        Phase::Working(t) => {
            let read = progress(t, READ_MS);
            let bar = ShellRect {
                x,
                y: bar_y,
                w,
                h: scaled(&th, 3),
            };
            paint::fill_round_rect(surface, bar, 2, th.line, 22);
            let fw = libm::roundf(w as f32 * read) as i32;
            if fw > 0 {
                paint::fill_round_rect(surface, ShellRect { w: fw, ..bar }, 2, th.brand, 255);
            }
            let words = if read < 1.0 {
                let got = (offer.tenths as f32 * read) as u32;
                super::super::super::format::text(format_args!(
                    "受け取っています　{}.{} / {}.{} MiB",
                    got / 10,
                    got % 10,
                    offer.tenths / 10,
                    offer.tenths % 10
                ))
            } else {
                super::super::super::format::plain("sha256 と署名を照合しています")
            };
            let _ = paint::text(
                surface,
                x,
                th.text_top(line_cy, 11),
                th.text(11, th.ink_soft),
                words.as_str(),
                w,
            );
        }
        Phase::Checked | Phase::Refused | Phase::In => {
            let ok = s.phase != Phase::Refused;
            let words = match s.phase {
                Phase::Checked => "受け取りました。照合済みです",
                Phase::In => "世代 44 に入れました。再起動はしていません",
                _ => "署名が合いません。置き場には入れていません",
            };
            let mut moment = *look;
            moment.since_ms = s.since;
            let drawn = if s.since == REST {
                1.0
            } else {
                kit::mark_drawn(&moment)
            };
            popover::result_line(
                surface,
                ShellRect {
                    x,
                    y: bar_y,
                    w,
                    h: scaled(&th, 30),
                },
                x,
                bar_y + scaled(&th, 10),
                (words, if ok { th.ink_soft } else { th.attention }),
                None,
                Some((
                    if ok {
                        kit::Mark::Check
                    } else {
                        kit::Mark::Cross
                    },
                    drawn,
                )),
                s.since,
                th.tile,
            );
        }
        _ => {}
    }
}

fn moving(look: &PartLook) -> bool {
    let s = shown(look);
    let since = s.since;
    let done = kit::MARK_MS.max(MOVE_MS);
    let running = |t: u64| since != REST && t < WORK_MS;
    match s.phase {
        Phase::Offered => since != REST && since < TOUCH_MS,
        Phase::Working(t) => {
            if look.trying {
                look.clock_ms.saturating_sub(look.spring.at_ms) < SHOW_MS || running(t)
            } else if look.state == ShellPartStateV1::Pressed {
                since != REST && since < SHOW_MS
            } else {
                look.within(WORK_MS)
            }
        }
        Phase::Checked | Phase::Refused | Phase::In => since != REST && since < done,
        _ => false,
    }
}

fn try_look(tried: &ShellPartsTryV1, now_ms: u64) -> PartLook {
    let mut look = super::super::default_try_look(tried, now_ms);
    // The work ends by itself: checked, or refused.
    if tried.state == ShellPartStateV1::Running && now_ms != 0 && look.since_ms >= WORK_MS {
        let offer = usize::from(tried.value >> 8) % OFFERS.len();
        look.state = if OFFERS[offer].signed {
            ShellPartStateV1::Done
        } else {
            ShellPartStateV1::Failed
        };
        look.from = Some(ShellPartStateV1::Running);
        look.since_ms -= WORK_MS;
    } else if tried.state == ShellPartStateV1::Running && now_ms == 0 {
        let offer = usize::from(tried.value >> 8) % OFFERS.len();
        look.state = if OFFERS[offer].signed {
            ShellPartStateV1::Done
        } else {
            ShellPartStateV1::Failed
        };
    }
    look
}

fn controls(th: &ShellThemeV1, r: ShellRect, look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    if !look.trying {
        return out;
    }
    let s = shown(look);
    let labels: &[&str] = match s.phase {
        Phase::Waiting => &["渡す（ホストの見本）"],
        Phase::Offered => &["受け取る", "断る"],
        Phase::Checked => &["世代に入れる", "もう一度"],
        Phase::Refused | Phase::In => &["もう一度"],
        _ => &[],
    };
    let rects = buttons(th, r, labels);
    for b in &rects[..labels.len()] {
        out.push(*b);
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    let look = try_look(tried, now_ms);
    let offers = tried.value >> 8;
    let next_offer = |t: ShellPartsTryV1| ShellPartsTryV1 {
        value: (offers + 1) << 8,
        ..t
    };
    match (look.state, control) {
        // The host offers the next package.
        (ShellPartStateV1::Idle, 0) => Some(ShellPartsTryV1 {
            value: offers << 8,
            ..tried.going(ShellPartStateV1::Hover, now_ms)
        }),
        // Taken: it comes down into the seat and the work begins.
        (ShellPartStateV1::Hover, 0) => Some(
            tried
                .going(ShellPartStateV1::Running, now_ms)
                .with_spring(falling(now_ms)),
        ),
        (ShellPartStateV1::Hover, 1) => {
            Some(next_offer(tried.going(ShellPartStateV1::Idle, now_ms)))
        }
        (ShellPartStateV1::Done, 0) if tried.value & 0xFF == 0 => Some(ShellPartsTryV1 {
            value: tried.value | 1,
            state: ShellPartStateV1::Done,
            from: Some(ShellPartStateV1::Done),
            at_ms: now_ms,
            ..*tried
        }),
        (ShellPartStateV1::Done, _) | (ShellPartStateV1::Failed, _) => Some(next_offer(
            ShellPartsTryV1 {
                state: ShellPartStateV1::Idle,
                from: None,
                at_ms: now_ms,
                ..*tried
            }
            .with_spring(Spring::at_rest(0.0)),
        )),
        _ => None,
    }
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "dropzone",
    group: ShellPartGroupV1::Overlay,
    name: "置き場",
    role: "ホストから渡されたパッケージを受け取る場所。渡されると席が光ってパッケージが上に浮かび、受け取ると席に降りて収まり、読み込みと照合（sha256、署名）が進む。照合が済めば世代に入れられ、署名が合わないものは入れない",
    status: ShellPartStatusV1::Done,
    states: &[
        ShellPartStateV1::Idle,
        ShellPartStateV1::Hover,
        ShellPartStateV1::Pressed,
        ShellPartStateV1::Running,
        ShellPartStateV1::Done,
        ShellPartStateV1::Failed,
        ShellPartStateV1::Disabled,
    ],
    size,
    draw,
    moving,
    play_ms: 1_200,
    try_size: |th| Some(size(th)),
    try_look,
    controls,
    press,
};
