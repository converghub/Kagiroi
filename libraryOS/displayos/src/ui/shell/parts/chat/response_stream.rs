//! response-stream（届く答え）: an answer as its pieces arrive from Claude
//! Code's stream: the words so far, the piece that came last fading in
//! where it lands, and at the head how many characters came in how long.
//! Nothing is written ahead of what arrived: no letter shows before its
//! piece has, and the words do not come out letter by letter on a timer.
//! The view follows the end of the words; what scrolled above fades at the
//! top. While pieces come a ring turns at the foot, beside the button that
//! stops the answer; when none came for a while the ring is only its track
//! and the foot says it waits. Stopped or cut off, the words stay, with a
//! mark where they end.

use super::super::super::format;
use super::super::super::layout::ShellRect;
use super::super::super::motion::SHOW_MS;
use super::super::super::paint::{self, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::super::widgets::{self, ButtonLevel, Touch};
use super::super::base::text_field::{eased, landed};
use super::super::{
    Controls, PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::ai_answer::{
    self, PX, QUIET_MS, RichLine, Who, arrived, draw_rich_from, line_h, secs, wrap_rich,
};

/// How a stream ends, or that it has not.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in super::super) enum StreamEnd {
    /// Nothing has arrived yet.
    Waiting,
    /// Pieces come; the last this long ago.
    Open { quiet_ms: u64 },
    /// All of it came.
    Done,
    /// The person stopped it.
    Stopped,
    /// The connection was lost on the way.
    Cut,
}

/// A stream as its caller has it at one moment.
#[derive(Clone, Copy, Debug)]
pub(in super::super) struct Stream<'a> {
    /// The words that have arrived, code between backquotes.
    pub text: &'a str,
    /// Where the piece that came last starts in `text`, and how long ago it
    /// came (`None`: long ago).
    pub last: Option<(usize, u64)>,
    /// How long it has taken from its first piece to its last.
    pub taken_ms: u64,
    pub end: StreamEnd,
    /// How long ago it ended, while its mark lands.
    pub ended_ms: Option<u64>,
}

/// Most lines the stream's words are cut into.
const MAX_LINES: usize = 16;

fn chars_of(text: &str) -> usize {
    text.chars().filter(|ch| *ch != '`').count()
}

fn head_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 26)
}

fn foot_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 30)
}

/// The stop button's rectangle in a stream drawn in `r`.
pub(in super::super) fn stop_rect(th: &ShellThemeV1, r: ShellRect, words: &str) -> ShellRect {
    let w = widgets::button_width(th, words);
    let h = scaled(th, 22);
    ShellRect {
        x: r.right() - scaled(th, 8) - w,
        y: r.bottom() - foot_h(th) / 2 - h / 2 - scaled(th, 1),
        w,
        h,
    }
}

/// The stream in `r`: its card, the head with its count, the words with the
/// newest piece fading in, and the foot with the button `button` (its words,
/// how lit, held) when it has one.
pub(in super::super) fn draw_stream(
    surface: &mut Surface<'_>,
    r: ShellRect,
    stream: &Stream<'_>,
    look: &PartLook,
    button: Option<(&str, f32, bool)>,
) {
    let th = surface.th;
    let ground = th.card;
    paint::fill_round_rect(surface, r, th.radius(), th.card, 255);
    paint::stroke_round_rect(surface, r, th.radius(), th.line, th.line_alpha.max(24));
    let pad = scaled(&th, 10);
    let head_cy = r.y + head_h(&th) / 2 + scaled(&th, 2);
    // The count of what came and how long it took, as of the last piece.
    let count = format::text(format_args!(
        "{} 字 · {}",
        chars_of(stream.text),
        secs(stream.taken_ms).as_str()
    ));
    let count_style = kit::digits(th.text(11, th.ink_faint));
    let count_w = if stream.end == StreamEnd::Waiting {
        0
    } else {
        paint::text_right(
            surface,
            r.right() - pad,
            th.text_top(head_cy, 11),
            count_style,
            count.as_str(),
            r.w / 2,
        )
    };
    let _ = ai_answer::draw_who(
        surface,
        r.x + pad,
        head_cy,
        r.right() - pad - count_w - scaled(&th, 8),
        Who::Guest,
        "",
        look.live,
        ground,
        1.0,
    );
    let body = ShellRect {
        x: r.x + pad,
        y: r.y + head_h(&th) + scaled(&th, 2),
        w: r.w - pad * 2,
        h: r.h - head_h(&th) - foot_h(&th) - scaled(&th, 2),
    };
    let style = th.text(PX, th.ink);
    let lh = line_h(&th);
    if stream.text.is_empty() {
        let _ = paint::text(
            surface,
            body.x,
            th.text_top(body.y + lh / 2, 12),
            th.text(12, th.ink_faint),
            "まだ何も届いていません",
            body.w,
        );
    } else {
        let mut lines = [RichLine::EMPTY; MAX_LINES];
        let n = wrap_rich(stream.text, style, body.w, &mut lines);
        let room = (body.h / lh).max(1) as usize;
        let first = n.saturating_sub(room);
        let (last_at, fade_in) = match stream.last {
            Some((at, since)) => (at, eased(Some(since), 0, SHOW_MS)),
            None => (usize::MAX, 1.0),
        };
        let later = kit::faded(ground, th.ink, fade_in);
        let mut end = (body.x, body.y + lh / 2);
        for (k, line) in lines[first..n].iter().enumerate() {
            let offset =
                (line.text.as_ptr() as usize).saturating_sub(stream.text.as_ptr() as usize);
            let cy = body.y + k as i32 * lh + lh / 2;
            let x = draw_rich_from(
                surface,
                body,
                body.x,
                cy,
                *line,
                style,
                ground,
                last_at.saturating_sub(offset),
                later,
            );
            end = (x, cy);
        }
        // What scrolled above fades out at the top.
        if first > 0 {
            let fade = scaled(&th, 10);
            for k in 0..fade {
                paint::blend_rect(
                    surface,
                    ShellRect {
                        x: body.x,
                        y: body.y + k,
                        w: body.w,
                        h: 1,
                    },
                    ground,
                    (255 - 255 * k / fade) as u8,
                );
            }
        }
        // Where words that stopped short end.
        if matches!(stream.end, StreamEnd::Stopped | StreamEnd::Cut) {
            let h = kit::line_h(style);
            let mark = kit::intersect(
                ShellRect {
                    x: end.0 + scaled(&th, 3),
                    y: end.1 - h / 2,
                    w: scaled(&th, 2),
                    h,
                },
                body,
            );
            paint::fill_rect(surface, mark, th.attention);
        }
    }
    // The foot: what goes on, and the button.
    let foot_cy = r.bottom() - foot_h(&th) / 2 - scaled(&th, 1);
    let note = th.text(11, th.ink_faint);
    let right = match button {
        Some((words, lit, pressed)) => {
            let b = stop_rect(&th, r, words);
            widgets::button(surface, b, words, ButtonLevel::Normal, lit, pressed);
            b.x - scaled(&th, 8)
        }
        None => r.right() - pad,
    };
    let room = (right - body.x).max(0);
    match stream.end {
        StreamEnd::Waiting => {
            let _ = paint::text(
                surface,
                body.x,
                th.text_top(foot_cy, 11),
                note,
                "頼みを送りました",
                room,
            );
        }
        StreamEnd::Open { quiet_ms } => {
            let ring = scaled(&th, 12);
            ai_answer::draw_live(surface, body.x + ring / 2, foot_cy, look, quiet_ms);
            let words = if quiet_ms < QUIET_MS {
                "受け取っています"
            } else {
                "次の記録を待っています"
            };
            let _ = paint::text(
                surface,
                body.x + ring + scaled(&th, 7),
                th.text_top(foot_cy, 11),
                note,
                words,
                room - ring - scaled(&th, 7),
            );
        }
        StreamEnd::Done | StreamEnd::Stopped | StreamEnd::Cut => {
            let (mark, color, words, ink) = match stream.end {
                StreamEnd::Done => (
                    kit::Mark::Check,
                    th.ok,
                    "受け取り終わりました",
                    th.ink_faint,
                ),
                StreamEnd::Stopped => (
                    kit::Mark::Cross,
                    th.ink_soft,
                    "止めました。届いた分は残っています",
                    th.ink_soft,
                ),
                _ => (
                    kit::Mark::Cross,
                    th.attention,
                    "接続が切れました。ここまで届いています",
                    th.attention,
                ),
            };
            let size = scaled(&th, 11) as f32;
            kit::mark(
                surface,
                body.x as f32,
                foot_cy as f32 - size / 2.0,
                size,
                mark,
                landed(stream.ended_ms),
                color,
            );
            let _ = paint::text(
                surface,
                body.x + scaled(&th, 16),
                th.text_top(foot_cy, 11),
                th.text(
                    11,
                    kit::faded(ground, ink, eased(stream.ended_ms, 0, SHOW_MS)),
                ),
                words,
                room - scaled(&th, 16),
            );
        }
    }
}

// ---- the sample: the cause, as it arrives ----------------------------------------------

/// The words of the sample's answer and where each of its pieces ends, with
/// when it arrived from the start of the stream: a record of how they came.
const TEXT: &str = "待機中の CPU の原因は、displayos の `accept4` が待たずに呼ばれ続けていたことです。直した版では毎秒 0 回になり、CPU は 0.9 コアから 0.01 コアに下がりました。";
const PIECES: [(&str, u64); 7] = [
    ("待機中の CPU の原因は、", 0),
    ("displayos の `accept4` が", 160),
    ("待たずに呼ばれ続けて", 300),
    ("いたことです。", 420),
    ("直した版では毎秒 0 回になり、", 1_250),
    ("CPU は 0.9 コアから", 1_420),
    (" 0.01 コアに下がりました。", 1_560),
];
/// When the stream of the sample ends.
const END_MS: u64 = 1_900;
/// The pieces the running state on its own has, and the cut one.
const RUNNING_PIECES: usize = 4;
const CUT_PIECES: usize = 5;

/// Where the first `n` pieces end in `TEXT`.
fn end_of(n: usize) -> usize {
    PIECES[..n].iter().map(|(s, _)| s.len()).sum()
}

/// The arrival times of the pieces.
fn times() -> [u64; 7] {
    core::array::from_fn(|k| PIECES[k].1)
}

/// The sample's stream `t` after it began, of its first `upto` pieces.
fn stream_at(t: Option<u64>, upto: usize) -> Stream<'static> {
    let times = times();
    let (n, quiet) = match t {
        Some(t) => arrived(&times[..upto], t),
        None => (upto, u64::MAX),
    };
    let last = (n > 0).then(|| {
        let at = end_of(n - 1);
        (at, quiet)
    });
    Stream {
        text: &TEXT[..end_of(n)],
        last: last.filter(|(_, since)| t.is_some() && *since < SHOW_MS),
        taken_ms: n.checked_sub(1).map_or(0, |k| times[k]),
        end: if n == 0 {
            StreamEnd::Waiting
        } else {
            StreamEnd::Open { quiet_ms: quiet }
        },
        ended_ms: None,
    }
}

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (
        scaled(th, 272),
        head_h(th) + 4 * line_h(th) + foot_h(th) + scaled(th, 8),
    )
}

fn draw_state(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let moving = look.clock_ms != 0 && !look.at_rest_now();
    let since = moving.then_some(look.since_ms);
    let landing = since.filter(|t| *t < kit::MARK_MS + SHOW_MS);
    let (stream, button) = match look.state {
        ShellPartStateV1::Idle => (stream_at(Some(0), 0), None),
        ShellPartStateV1::Running => {
            let stream = stream_at(Some(since.unwrap_or(u64::MAX)), RUNNING_PIECES);
            (stream, Some(("止める", 0.0, false)))
        }
        ShellPartStateV1::Done => {
            // The pieces the running state had not yet come as it ends.
            let mut stream = stream_at(
                Some(since.map_or(u64::MAX, |t| PIECES[RUNNING_PIECES].1 + t)),
                PIECES.len(),
            );
            stream.end = StreamEnd::Done;
            stream.taken_ms = END_MS;
            stream.ended_ms = since.and_then(|t| {
                let after = (END_MS - PIECES[RUNNING_PIECES].1).min(t);
                (t - after < kit::MARK_MS + SHOW_MS).then_some(t - after)
            });
            (stream, None)
        }
        _ => {
            let mut stream = stream_at(None, CUT_PIECES);
            stream.end = StreamEnd::Cut;
            stream.ended_ms = landing;
            (stream, None)
        }
    };
    draw_stream(surface, r, &stream, look, button);
}

/// How long the done state on its own takes to rest.
fn done_ms() -> u64 {
    END_MS - PIECES[RUNNING_PIECES].1 + kit::MARK_MS + SHOW_MS
}

// ---- the sample to try: stop it, and start it again -------------------------------------

/// The sample to try at `look`: streaming from its start, ended, or stopped
/// with `look.value` pieces.
fn draw_try(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let moving = look.clock_ms != 0 && !look.at_rest_now();
    let touch = look.touch_of(0);
    let lit = widgets::touch_amount(touch, None, false);
    let pressed = touch == Touch::Pressed;
    if look.state == ShellPartStateV1::Failed {
        let mut stream = stream_at(None, usize::from(look.value).min(PIECES.len()));
        stream.end = StreamEnd::Stopped;
        stream.ended_ms = moving
            .then_some(look.since_ms)
            .filter(|t| *t < kit::MARK_MS + SHOW_MS);
        draw_stream(surface, r, &stream, look, Some(("もう一度", lit, pressed)));
        return;
    }
    let t = if moving { look.since_ms } else { u64::MAX };
    if t < END_MS {
        let stream = stream_at(Some(t), PIECES.len());
        draw_stream(surface, r, &stream, look, Some(("止める", lit, pressed)));
    } else {
        let mut stream = stream_at(None, PIECES.len());
        stream.end = StreamEnd::Done;
        stream.taken_ms = END_MS;
        stream.ended_ms = (moving && t - END_MS < kit::MARK_MS + SHOW_MS).then(|| t - END_MS);
        draw_stream(surface, r, &stream, look, Some(("もう一度", lit, pressed)));
    }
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
        return match look.state {
            ShellPartStateV1::Failed => look.within(kit::MARK_MS + SHOW_MS),
            _ => look.within(END_MS + kit::MARK_MS + SHOW_MS),
        };
    }
    match look.state {
        ShellPartStateV1::Running => look.within(PIECES[RUNNING_PIECES - 1].1 + QUIET_MS),
        ShellPartStateV1::Done => look.within(done_ms()),
        ShellPartStateV1::Failed => look.within(kit::MARK_MS + SHOW_MS),
        _ => false,
    }
}

fn controls(th: &ShellThemeV1, r: ShellRect, look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    if look.trying {
        let running =
            look.state != ShellPartStateV1::Failed && !look.at_rest_now() && look.since_ms < END_MS;
        out.push(stop_rect(
            th,
            r,
            if running { "止める" } else { "もう一度" },
        ));
    }
    out
}

fn try_look(tried: &ShellPartsTryV1, now_ms: u64) -> PartLook {
    let mut look = super::super::default_try_look(tried, now_ms);
    if tried.state != ShellPartStateV1::Failed {
        look.state = if !look.at_rest_now() && look.since_ms < END_MS {
            ShellPartStateV1::Running
        } else {
            ShellPartStateV1::Done
        };
    }
    look
}

fn press(tried: &ShellPartsTryV1, _control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    let look = try_look(tried, now_ms);
    Some(match look.state {
        ShellPartStateV1::Running => {
            // Stopped: what arrived stays.
            let (n, _) = arrived(&times(), look.since_ms);
            ShellPartsTryV1 {
                value: n as u16,
                ..tried.going(ShellPartStateV1::Failed, now_ms)
            }
        }
        _ => ShellPartsTryV1::start(tried.part, now_ms),
    })
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "response-stream",
    group: ShellPartGroupV1::Chat,
    name: "届く答え",
    role: "Claude の答えが届いた分だけ出る。最後に届いた分が現れ、届いていない文字は出さない。止められる",
    status: ShellPartStatusV1::Done,
    states: &[
        ShellPartStateV1::Idle,
        ShellPartStateV1::Running,
        ShellPartStateV1::Done,
        ShellPartStateV1::Failed,
    ],
    size,
    draw,
    moving,
    play_ms: END_MS + kit::MARK_MS + SHOW_MS,
    try_size: |th| Some(size(th)),
    try_look,
    controls,
    press,
};
