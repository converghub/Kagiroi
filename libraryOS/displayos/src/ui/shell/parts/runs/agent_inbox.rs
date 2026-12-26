//! agent-inbox（エージェントの受け箱）: what the agents and Kagiroi left
//! for the person — what went in by itself, what was taken back by itself,
//! what is outside the range and waits (with the reason), what was refused
//! — with who and when. Unread ones carry a dot and stand out; the count of
//! them rolls when it changes. A message that comes in rises into the top
//! and the others move down; opened, a row unfolds what it says and is
//! read, so that what went in by itself can be read afterwards.

use super::super::super::format;
use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, TICKER_MS, TOUCH_MS, ease_out};
use super::super::super::paint::{self, Rgb, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::{
    Controls, PartLook, PartV1, REST, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::run_controls::{Decided, Who, coming, dot, row_wash, text_fit, touch};

/// What kind a message is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in super::super) enum Kind {
    /// How a change was decided: put in by itself, taken back by itself,
    /// waiting, outside the range (with the reason in its body), refused.
    Decided(Decided),
    /// Says what was done.
    Report,
}

impl Kind {
    const fn word(self) -> &'static str {
        match self {
            Self::Decided(d) => d.words(),
            Self::Report => "報告",
        }
    }

    const fn color(self, th: &ShellThemeV1) -> Rgb {
        match self {
            Self::Decided(Decided::Auto) => th.ok,
            Self::Decided(Decided::Waiting | Decided::Outside) => th.attention,
            Self::Decided(Decided::RolledBack | Decided::Refused) => th.ink_soft,
            Self::Report => th.ink_faint,
        }
    }
}

/// One message.
#[derive(Clone, Copy, Debug)]
pub(in super::super) struct Message<'a> {
    pub kind: Kind,
    pub who: Who,
    pub title: &'a str,
    pub body: &'a str,
    pub at: &'a str,
    pub unread: bool,
}

const fn m(
    kind: Kind,
    who: Who,
    title: &'static str,
    body: &'static str,
    at: &'static str,
    unread: bool,
) -> Message<'static> {
    Message {
        kind,
        who,
        title,
        body,
        at,
        unread,
    }
}

/// The message that comes in while the part runs.
const NEW: Message<'static> = m(
    Kind::Decided(Decided::Outside),
    Who::Guest,
    "ripgrep を入れてよいか",
    "範囲の外: 新しい出どころからの取得（pkg add ripgrep · pkgd の判定）",
    "7:52.4",
    true,
);

/// The messages, newest first. Times are the guest's clock; the swaps' are
/// the live-swap supervisor's record (`seq` 11 and 15).
const MESSAGES: [Message<'static>; 4] = [
    m(
        Kind::Decided(Decided::Outside),
        Who::Host,
        "fork のページの複製で比較を省く",
        "範囲の外: カーネルの変更で再起動が要る。複製した VM では合格",
        "7:51.0",
        true,
    ),
    m(
        Kind::Decided(Decided::Refused),
        Who::System,
        "署名の合わない取得を断った",
        "pkgd の判定: 署名の照合に失敗。使っている Kagiroi は変えていない",
        "5:12.6",
        true,
    ),
    m(
        Kind::Decided(Decided::RolledBack),
        Who::System,
        "パネル 3.0.0 を戻した",
        "no_health_within_20.0s · 20272 ms で 2.0.0 に戻した（seq 15）",
        "3:37.4",
        false,
    ),
    m(
        Kind::Decided(Decided::Auto),
        Who::System,
        "パネル 1.0.0 → 2.0.0 を入れた",
        "6 つの条件を満たした · 止まった 194 ms（seq 11）· 戻せる",
        "2:47.8",
        false,
    ),
];

/// In the sample's value: the row open (0: none), then which were read.
const OPEN: u16 = 0x7;
const READ_SHIFT: u16 = 4;

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (
        scaled(th, 460),
        scaled(th, 40) + row_h(th) * MESSAGES.len() as i32 + open_h(th) + scaled(th, 4),
    )
}

fn row_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 34)
}

fn open_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 24)
}

/// The messages in `look`, newest first, whether each is unread, and
/// whether the newest is coming in.
fn messages(look: &PartLook) -> ([(Message<'static>, bool); 5], usize, bool) {
    let new = !look.trying && look.state == ShellPartStateV1::Running;
    let mut out = [(NEW, true); 5];
    let mut n = 0;
    if new {
        out[0] = (NEW, true);
        n = 1;
    }
    for (at, msg) in MESSAGES.iter().enumerate() {
        let read = if look.trying {
            look.value >> READ_SHIFT & (1 << at) != 0
        } else {
            look.state == ShellPartStateV1::Done
        };
        out[n] = (*msg, msg.unread && !read);
        n += 1;
    }
    (out, n, new && look.moves())
}

/// How far row `at` is open.
fn open_of(look: &PartLook, at: usize) -> f32 {
    if !look.trying {
        return if look.state == ShellPartStateV1::Pressed && at == 0 {
            look.out(0, MOVE_MS)
        } else {
            0.0
        };
    }
    let now = usize::from(look.value & OPEN) == at + 1;
    let was = usize::from(look.was & OPEN) == at + 1;
    let t = look.value_out(MOVE_MS);
    match (now, was) {
        (true, false) => t,
        (false, true) => 1.0 - t,
        (true, true) => 1.0,
        _ => 0.0,
    }
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    kit::inside(surface, r, |surface, r| draw_in(surface, r, look));
}

fn draw_in(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let pad = scaled(&th, 12);
    let (list, n, arriving) = messages(look);
    let unread = list[..n].iter().filter(|(_, u)| *u).count();
    // The head and the count of unread ones.
    let head_cy = r.y + pad + scaled(&th, 5);
    let _ = paint::text(
        surface,
        r.x + pad,
        th.text_top(head_cy, 13),
        th.text(13, th.ink).semibold(),
        "エージェントからの受け箱",
        r.w / 2,
    );
    let was_unread = if look.trying {
        let mut l = *look;
        l.value = look.was;
        let (old, on, _) = messages(&l);
        old[..on].iter().filter(|(_, u)| *u).count()
    } else {
        match look.state {
            ShellPartStateV1::Running => unread - 1,
            ShellPartStateV1::Done => 2,
            _ => unread,
        }
    };
    let rolling = if look.trying {
        look.value_since_ms
    } else if look.moves() {
        look.since_ms
    } else {
        REST
    };
    let rolling =
        (rolling != REST && was_unread != unread && look.clock_ms != 0).then_some(rolling);
    let style = kit::digits(th.text(12, if unread > 0 { th.ink } else { th.ink_faint }));
    let (old, new) = (
        format::text(format_args!("{was_unread}")),
        format::text(format_args!("{unread}")),
    );
    kit::ticker(
        surface,
        r.right() - pad,
        th.text_top(head_cy, 12),
        style,
        old.as_str(),
        new.as_str(),
        2,
        rolling,
        TICKER_MS,
    );
    let _ = paint::text_right(
        surface,
        r.right() - pad - kit::ticker_width(style, 2) - scaled(&th, 3),
        th.text_top(head_cy, 11),
        th.text(11, th.ink_faint),
        "未読",
        scaled(&th, 40),
    );
    // The rows.
    let rh = row_h(&th);
    let oh = open_h(&th);
    let top = r.y + scaled(&th, 40);
    let push = if arriving {
        1.0 - ease_out(super::super::motion::progress(look.since_ms, MOVE_MS))
    } else {
        0.0
    };
    let mut y = top;
    for (row, (msg, is_unread)) in list[..n].iter().enumerate() {
        let fresh = arriving && row == 0;
        let (dy, strength) = if fresh {
            coming(&th, look, look.since_ms.saturating_sub(MOVE_MS / 2), 0)
        } else {
            (-libm::roundf(rh as f32 * push) as i32, 1.0)
        };
        let control = if arriving {
            row.checked_sub(1)
        } else {
            Some(row)
        };
        let open = control.map_or(0.0, |c| open_of(look, c));
        let h = rh + libm::roundf(oh as f32 * open) as i32;
        let box_r = ShellRect {
            x: r.x + pad / 2,
            y: y + dy,
            w: r.w - pad,
            h: h - 2,
        };
        let (lit, held) = control.map_or((0.0, false), |c| touch(look, c as u8));
        row_wash(surface, box_r, lit.max(open * 0.6), held);
        let cy = y + dy + rh / 2;
        let fade = |c| kit::faded(look.ground, c, strength);
        if *is_unread {
            dot(
                surface,
                (r.x + pad) as f32,
                cy as f32,
                3.0,
                look.live,
                strength,
            );
        }
        // Its kind, in a small outlined tag.
        let kind_style = th.text(11, fade(msg.kind.color(&th)));
        let kind_x = r.x + pad + scaled(&th, 10);
        let kind_w = paint::measure("自動で入れた", kind_style) + scaled(&th, 10);
        let tag = ShellRect {
            x: kind_x,
            y: cy - scaled(&th, 9),
            w: kind_w,
            h: scaled(&th, 18),
        };
        paint::stroke_round_rect(
            surface,
            tag,
            scaled(&th, 4),
            msg.kind.color(&th),
            (110.0 * strength) as u8,
        );
        let w = paint::measure(msg.kind.word(), kind_style);
        let _ = paint::text(
            surface,
            tag.x + (tag.w - w) / 2,
            th.text_top(cy, 11),
            kind_style,
            msg.kind.word(),
            w + 1,
        );
        // Who, the title, and when.
        let time_w = paint::text_right(
            surface,
            r.right() - pad,
            th.text_top(cy, 11),
            kit::digits(th.text(11, fade(th.ink_faint))),
            msg.at,
            scaled(&th, 50),
        );
        let who_x = tag.right() + scaled(&th, 8);
        dot(
            surface,
            who_x as f32 + 3.0,
            cy as f32,
            2.5,
            msg.who.color(&th),
            strength,
        );
        let who_w = paint::text(
            surface,
            who_x + scaled(&th, 9),
            th.text_top(cy, 11),
            th.text(11, fade(th.ink_faint)),
            msg.who.short(),
            scaled(&th, 50),
        );
        let title_x = who_x + scaled(&th, 9) + who_w + scaled(&th, 8);
        let title = th.text(12, fade(if *is_unread { th.ink } else { th.ink_soft }));
        let title = if *is_unread { title.semibold() } else { title };
        let _ = text_fit(
            surface,
            title_x,
            th.text_top(cy, 12),
            title,
            msg.title,
            r.right() - pad - time_w - scaled(&th, 10) - title_x,
        );
        if open > 0.0 {
            let clip = ShellRect {
                x: kind_x,
                y: y + dy + rh - scaled(&th, 6),
                w: r.right() - pad - kind_x,
                h: libm::roundf(oh as f32 * open) as i32,
            };
            let _ = kit::text_in(
                surface,
                clip,
                kind_x,
                clip.y,
                th.text(11, kit::faded(look.ground, th.ink_soft, open)),
                msg.body,
            );
        }
        y += h;
    }
    if unread == 0 && !look.trying {
        let _ = paint::text(
            surface,
            r.x + pad,
            r.bottom() - pad - scaled(&th, 8),
            th.text(11, th.ink_faint),
            "未読はありません。範囲の外のものは「判断待ち」に並びます",
            r.w - pad * 2,
        );
    }
}

fn moving(look: &PartLook) -> bool {
    if look.clock_ms == 0 || look.at_rest_now() {
        return false;
    }
    if look.trying {
        return look.value_within(MOVE_MS.max(TICKER_MS + 45));
    }
    match look.state {
        ShellPartStateV1::Hover => look.within(TOUCH_MS),
        ShellPartStateV1::Pressed => look.within(MOVE_MS),
        ShellPartStateV1::Running | ShellPartStateV1::Done => {
            look.within(MOVE_MS.max(TICKER_MS + 45) + 300)
        }
        _ => false,
    }
}

fn controls(th: &ShellThemeV1, r: ShellRect, look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    let rh = row_h(th);
    let oh = open_h(th);
    let mut y = r.y + scaled(th, 40);
    for at in 0..MESSAGES.len() {
        let h = rh + libm::roundf(oh as f32 * open_of(look, at)) as i32;
        out.push(ShellRect {
            x: r.x + scaled(th, 6),
            y,
            w: r.w - scaled(th, 12),
            h: h - 2,
        });
        y += h;
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    let at = usize::from(control);
    if at >= MESSAGES.len() {
        return None;
    }
    let open = (at + 1) as u16;
    let now_open = if tried.value & OPEN == open { 0 } else { open };
    // Opened, a message is read.
    let read = (tried.value >> READ_SHIFT) | (1 << at);
    Some(tried.valued(now_open | read << READ_SHIFT, now_ms))
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "agent-inbox",
    group: ShellPartGroupV1::Runs,
    name: "エージェントの受け箱",
    role: "エージェントと Kagiroi からの知らせを、自動で入れた・自動で戻した・範囲の外（理由つき）・断ったに分けて集める。未読には印があり件数が回る。新しいものは上に入り、開くと中身が出て既読になる",
    status: ShellPartStatusV1::Done,
    states: &[
        ShellPartStateV1::Idle,
        ShellPartStateV1::Hover,
        ShellPartStateV1::Pressed,
        ShellPartStateV1::Running,
        ShellPartStateV1::Done,
    ],
    size,
    draw,
    moving,
    play_ms: 1_400,
    try_size: |th| Some(size(th)),
    controls,
    press,
    ..PartV1::BASE
};
