//! away-summary（離れていた間のまとめ）: what happened while the person
//! was away, told as the next words of the conversation: how long they
//! were away, what was measured and tried in a few sentences, and where to
//! go on from, with the way there. While the night's work still goes on it
//! says how far it is and the sentences grow as their records arrive. Read,
//! it folds into one line that can be opened again. With nothing done
//! while away it says so.
//!
//! Kept apart from the runs group's agent-recap, which lists what a piece
//! of work did, changed and checked: this one is read as words that pick
//! the conversation up again.

use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, SHOW_MS, SWAP_PX, TOUCH_MS};
use super::super::super::paint::{self, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::super::widgets::{self, ButtonLevel, Touch};
use super::super::base::spinner::{self, Spin};
use super::super::base::text_field::{eased, value_since};
use super::super::{
    Controls, PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::ai_answer::coming;

fn head_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 24)
}

fn line_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 18)
}

fn buttons_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 30)
}

// ---- the sample: the night after the busy accept4 was found ------------------------------

const AWAY: &str = "離れていた 7 時間 12 分の間に";
const UNTIL: &str = "08:12 まで";
/// The sentences, as their records came during the night.
const SENTENCES: [&str; 3] = [
    "夜の間に 3 つの指標を測り、候補を 3 件作りました。",
    "複製した VM で比べ、合格 1、再起動が要る 1、不合格 1 です。",
    "不合格の 1 件は、記録をホスト側に残しています。",
];
const ON_FROM: &str = "続きから: accept4 の空回りの候補を入れるか決める";
const SEE: &str = "確認待ち 2 件を見る";
const READ: &str = "読んだ";
const FOLDED: &str = "読みました · 夜間の候補 3 件（確認待ち 2）";
const OPENED: &str = "改善の記録を開きました · 確認待ち 2 件";
/// When each sentence's record arrives in the sample to try.
const ARRIVALS: [u64; 3] = [0, 600, 1_200];
const END_MS: u64 = 1_500;

fn width(th: &ShellThemeV1) -> i32 {
    scaled(th, 272)
}

/// The sentences as lines `w` wide, and how many.
fn lines(th: &ShellThemeV1, upto: usize, w: i32) -> ([&'static str; 8], [usize; 8], usize) {
    let style = th.text(12, th.ink);
    let mut out = [""; 8];
    let mut of = [0usize; 8];
    let mut n = 0;
    for (k, s) in SENTENCES[..upto].iter().enumerate() {
        let mut part = [""; 3];
        let m = kit::wrap(s, style, w, &mut part);
        for line in &part[..m] {
            if n < out.len() {
                out[n] = line;
                of[n] = k;
                n += 1;
            }
        }
    }
    (out, of, n)
}

fn size(th: &ShellThemeV1) -> (i32, i32) {
    let w = width(th) - scaled(th, 8);
    let (_, _, n) = lines(th, SENTENCES.len(), w);
    (
        width(th),
        head_h(th)
            + line_h(th) * n as i32
            + scaled(th, 6)
            + line_h(th)
            + scaled(th, 4)
            + buttons_h(th),
    )
}

fn buttons(th: &ShellThemeV1, r: ShellRect) -> [ShellRect; 2] {
    let h = scaled(th, 24);
    let y = r.bottom() - h - scaled(th, 2);
    let w0 = widgets::button_width(th, SEE);
    let w1 = widgets::button_width(th, READ);
    let x = r.x + scaled(th, 4);
    [
        ShellRect { x, y, w: w0, h },
        ShellRect {
            x: x + w0 + scaled(th, 6),
            y,
            w: w1,
            h,
        },
    ]
}

/// What the sample shows.
struct Summary {
    /// How many sentences have come, and since when each did.
    sentences: usize,
    since: [Option<u64>; 3],
    /// The night's work still goes on: the ring on the motion clock.
    going: Option<Option<u64>>,
    /// How far it is folded into its one line.
    folded: f32,
    lit: [f32; 2],
    held: Option<usize>,
    nothing: bool,
    /// The one line it folds into.
    folded_words: &'static str,
}

fn draw_summary(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook, s: &Summary) {
    let th = surface.th;
    let ground = look.ground;
    let x = r.x + scaled(&th, 4);
    let w = r.w - scaled(&th, 8);
    let cy = r.y + head_h(&th) / 2;
    if s.nothing {
        let _ = paint::text(
            surface,
            x,
            th.text_top(cy, 12),
            th.text(12, th.ink_soft).semibold(),
            "離れていた間に起きたことはありません",
            w,
        );
        let _ = paint::text(
            surface,
            x,
            th.text_top(cy + line_h(&th), 11),
            th.text(11, th.ink_faint),
            "夜間の作業は予定されていませんでした",
            w,
        );
        return;
    }
    // The head: how long away, or that the work still goes on; and the
    // one line it folds into, which takes its place.
    let open = 1.0 - s.folded;
    let travel = SWAP_PX * th.font_scale as f32 / 100.0 * 0.8;
    let head_clip = ShellRect {
        x,
        y: r.y,
        w,
        h: head_h(&th),
    };
    let mut hx = x;
    if let Some(clock) = s.going {
        let size = scaled(&th, 12);
        spinner::draw_ring(
            surface,
            (hx + size / 2) as f32,
            cy as f32,
            size as f32,
            Spin::Turning(clock),
        );
        hx += size + scaled(&th, 7);
    }
    let head_words = if s.going.is_some() {
        "夜間の作業がまだ続いています"
    } else {
        AWAY
    };
    let head = th.text(12, th.ink).semibold();
    let folded_style = th.text(12, th.ink_soft);
    kit::text_swap(
        surface,
        head_clip,
        hx,
        th.text_top(cy, 12),
        (s.folded > 0.0 && s.folded < 1.0).then_some((head_words, head)),
        if s.folded >= 0.5 {
            (s.folded_words, folded_style)
        } else {
            (head_words, head)
        },
        if s.folded > 0.0 && s.folded < 1.0 {
            (s.folded * 2.0).min(1.0)
        } else {
            1.0
        },
        travel,
        ground,
    );
    if s.going.is_none() && s.folded < 0.5 {
        let _ = paint::text_right(
            surface,
            r.right() - scaled(&th, 4),
            th.text_top(cy, 11),
            th.text(11, kit::faded(ground, th.ink_faint, open)),
            UNTIL,
            scaled(&th, 80),
        );
    }
    if open <= 0.0 {
        return;
    }
    // The sentences, then where to go on from, as far as it is open.
    let body = ShellRect {
        x,
        y: r.y + head_h(&th),
        w,
        h: libm::roundf((r.h - head_h(&th)) as f32 * open) as i32,
    };
    let (ls, of, n) = lines(&th, s.sentences, w);
    let style = th.text(12, th.ink_soft);
    for (k, line) in ls[..n].iter().enumerate() {
        let (dy, strength) = coming(&th, s.since[of[k]]);
        let st = th.text(12, kit::faded(ground, style.color, strength * open));
        let lcy = body.y + k as i32 * line_h(&th) + line_h(&th) / 2 + dy;
        let _ = kit::text_in(surface, body, x, th.text_top(lcy, 12), st, line);
    }
    if s.going.is_some() {
        return;
    }
    let on_cy = body.y + n as i32 * line_h(&th) + scaled(&th, 6) + line_h(&th) / 2;
    let mark = kit::intersect(
        ShellRect {
            x,
            y: on_cy - scaled(&th, 7),
            w: scaled(&th, 2),
            h: scaled(&th, 14),
        },
        body,
    );
    paint::fill_rect(surface, mark, kit::faded(ground, look.live, open));
    let _ = kit::text_in(
        surface,
        body,
        x + scaled(&th, 8),
        th.text_top(on_cy, 12),
        th.text(12, kit::faded(ground, th.ink, open)),
        ON_FROM,
    );
    if open >= 1.0 {
        for (k, (b, words)) in buttons(&th, r).iter().zip([SEE, READ]).enumerate() {
            widgets::button(
                surface,
                *b,
                words,
                if k == 0 {
                    ButtonLevel::Primary
                } else {
                    ButtonLevel::Normal
                },
                s.lit[k],
                s.held == Some(k),
            );
        }
    }
}

fn draw_state(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let moving = look.clock_ms != 0 && !look.at_rest_now();
    let t = moving.then_some(look.since_ms);
    let mut s = Summary {
        sentences: SENTENCES.len(),
        since: [None; 3],
        going: None,
        folded: 0.0,
        lit: [0.0; 2],
        held: None,
        nothing: false,
        folded_words: FOLDED,
    };
    match look.state {
        ShellPartStateV1::Hover => s.lit[0] = look.out(0, TOUCH_MS),
        ShellPartStateV1::Running => {
            s.sentences = 2;
            s.since[1] = t.filter(|t| *t < SHOW_MS);
            s.going = Some((look.clock_ms != 0).then_some(look.clock_ms));
        }
        ShellPartStateV1::Done => s.folded = look.out(0, MOVE_MS),
        ShellPartStateV1::Disabled => s.nothing = true,
        _ => {}
    }
    draw_summary(surface, r, look, &s);
}

// ---- the sample to try: the night's sentences come; read, it folds --------------------------

fn draw_try(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let moving = look.clock_ms != 0 && !look.at_rest_now();
    let t = if moving { look.since_ms } else { u64::MAX };
    let (n, _) = super::ai_answer::arrived(&ARRIVALS, t);
    let since = core::array::from_fn(|k| {
        let s = t.saturating_sub(ARRIVALS[k]);
        (moving && s < SHOW_MS).then_some(s)
    });
    let k = eased(value_since(look), 0, MOVE_MS);
    let folded = if look.value & 1 != 0 { k } else { 1.0 - k };
    let folded = if look.value == look.was && look.value & 1 == 0 {
        0.0
    } else {
        folded
    };
    let held = look
        .touch
        .and_then(|(at, touch)| (touch == Touch::Pressed).then_some(usize::from(at)));
    draw_summary(
        surface,
        r,
        look,
        &Summary {
            sentences: n.max(1),
            since,
            going: (t < END_MS).then_some(moving.then_some(look.clock_ms)),
            folded,
            lit: [look.lit(0), look.lit(1)],
            held,
            nothing: false,
            folded_words: if look.value & 2 != 0 { OPENED } else { FOLDED },
        },
    );
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    kit::inside(surface, r, |surface, r| {
        if look.trying {
            draw_try(surface, r, look);
        } else {
            draw_state(surface, r, look);
        }
    });
}

fn moving(look: &PartLook) -> bool {
    if look.trying {
        return look.within(END_MS) || look.value_within(MOVE_MS);
    }
    match look.state {
        ShellPartStateV1::Hover => look.within(TOUCH_MS),
        ShellPartStateV1::Running => look.clock_ms != 0 && !look.at_rest_now(),
        ShellPartStateV1::Done => look.within(MOVE_MS),
        _ => false,
    }
}

fn controls(th: &ShellThemeV1, r: ShellRect, look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    let ended = look.at_rest_now() || look.since_ms >= END_MS;
    if look.trying && ended {
        if look.value & 1 == 0 {
            for b in buttons(th, r) {
                out.push(b);
            }
        } else {
            // Folded, its one line opens it again.
            out.push(ShellRect { h: head_h(th), ..r });
        }
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    if now_ms.saturating_sub(tried.at_ms) < END_MS {
        return None;
    }
    let folded = tried.value & 1 != 0;
    match (folded, control) {
        // Seeing what waits opens the record of improvements (the
        // caller's), and the summary folds as read.
        (false, 0) => Some(tried.valued(3, now_ms)),
        (false, 1) => Some(tried.valued(1, now_ms)),
        (true, 0) => Some(tried.valued(0, now_ms)),
        _ => None,
    }
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "away-summary",
    group: ShellPartGroupV1::Chat,
    name: "離れていた間のまとめ",
    role: "本人が離れていた間（夜間）に起きたことを、会話の続きとして数文で伝え、どこから続けるかを示す。読むと 1 行にたたむ",
    status: ShellPartStatusV1::Done,
    states: &[
        ShellPartStateV1::Idle,
        ShellPartStateV1::Hover,
        ShellPartStateV1::Running,
        ShellPartStateV1::Done,
        ShellPartStateV1::Disabled,
    ],
    size,
    draw,
    moving,
    play_ms: END_MS + MOVE_MS,
    try_size: |th| Some(size(th)),
    controls,
    press,
    ..PartV1::BASE
};
