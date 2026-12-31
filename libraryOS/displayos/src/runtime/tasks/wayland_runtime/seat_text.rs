// Japanese for the clients' text fields: a key that is pressed while one has
// the keyboard goes to the desktop's composer first, and to the client only
// when the composer has no use for it. The client shows what is composed in
// its field; the candidates are the desktop's (`ui::client_ime`).

use crate::ui::client_ime;
use crate::ui::client_seat::text_input;
use crate::ui::ime::Composer;
use crate::ui::text_target;

const TEXT_INPUT_EVT_ENTER: u16 = 0;
const TEXT_INPUT_EVT_LEAVE: u16 = 1;
const TEXT_INPUT_EVT_PREEDIT_STRING: u16 = 2;
const TEXT_INPUT_EVT_COMMIT_STRING: u16 = 3;
const TEXT_INPUT_EVT_DONE: u16 = 5;
/// How long the candidates wait for the client to say where its caret went.
const CARET_WAIT_MS: u64 = 150;

/// A composition, by the client and the text input it is for.
#[derive(Clone, Copy)]
struct Composing {
    client: u32,
    input: u32,
    /// How often the client had committed when it began.
    since: u32,
    /// Where the part the keys act on begins, in characters: the client puts
    /// its caret there.
    begins: usize,
    /// How far the client is with saying where that is on the screen, while
    /// there are candidates.
    caret: Option<CaretWait>,
}

#[derive(Clone, Copy)]
struct CaretWait {
    begins: usize,
    step: CaretStep,
    /// The candidates are shown by then, wherever the caret was last.
    until: u64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CaretStep {
    /// It was sent what is composed, and has yet to draw it.
    Draws,
    /// It was asked when its text input had this many commits.
    Answers(u32),
    Known,
}

/// The composer of a client: each has its own, and so its own way of input.
fn client_composer(composers: &mut Vec<(u32, Composer)>, tag: u32) -> &mut Composer {
    let at = composers
        .iter()
        .position(|(client, _)| *client == tag)
        .unwrap_or_else(|| {
            composers.push((tag, Composer::new()));
            composers.len() - 1
        });
    &mut composers[at].1
}

/// Tells the client's text inputs which of its surfaces has the keyboard.
fn text_inputs_follow(client: &mut WaylandClient, surface: Option<u32>) {
    let others: Vec<u32> = client
        .text_inputs
        .iter()
        .filter(|(_, input)| input.surface() != surface)
        .map(|(id, _)| *id)
        .collect();
    for id in others {
        let Some(input) = client.text_inputs.get_mut(&id) else {
            continue;
        };
        let old = input.surface();
        input.focus(surface);
        for (opcode, surface) in [(TEXT_INPUT_EVT_LEAVE, old), (TEXT_INPUT_EVT_ENTER, surface)] {
            // A surface that is gone cannot be named any more.
            if let Some(surface) = surface.filter(|id| client.surfaces.contains_key(id)) {
                let mut body = Vec::new();
                push_u32(&mut body, surface);
                queue_event(client, id, opcode, &body);
            }
        }
    }
}

/// The part of a composition that the keys act on.
fn focused(composer: &Composer) -> core::ops::Range<usize> {
    if composer.converting() {
        composer.focused()
    } else {
        composer.caret()..composer.caret()
    }
}

fn queue_preedit(
    client: &mut WaylandClient,
    input: u32,
    text: &[char],
    focused: core::ops::Range<usize>,
) {
    let (shown, begins, ends) = text_input::preedit(text, focused);
    let mut body = Vec::new();
    push_string(&mut body, &shown);
    push_i32(&mut body, begins);
    push_i32(&mut body, ends);
    queue_event(client, input, TEXT_INPUT_EVT_PREEDIT_STRING, &body);
}

/// The strings sent since the last one hold from here on, and one that was
/// not among them is none.
fn queue_done(client: &mut WaylandClient, input: u32, commits: u32) {
    let mut body = Vec::new();
    push_u32(&mut body, commits);
    queue_event(client, input, TEXT_INPUT_EVT_DONE, &body);
}

impl WaylandRuntime {
    fn client_at(&self, tag: u32) -> Option<usize> {
        self.clients.iter().position(|c| c.tag == tag)
    }

    /// The field that has the keyboard, if it may be composed in: its client
    /// and its text input.
    fn text_field(&self) -> Option<(usize, u32)> {
        let (at, input, secret) = self.keyboard_field()?;
        (!secret).then_some((at, input))
    }

    /// The field that has the keyboard, and whether what is typed there is
    /// not to be seen.
    fn keyboard_field(&self) -> Option<(usize, u32, bool)> {
        let at = self.client_at(self.seat.keyboard?.client)?;
        let (input, field) = self.clients[at]
            .text_inputs
            .iter()
            .find_map(|(id, input)| Some((*id, input.field()?)))?;
        Some((at, input, field.secret()))
    }

    /// A client without a field for text has no use for the key that switches
    /// to Japanese: it is for the desktop's search then.
    fn switch_desk(&self, key: &KeyEvent) {
        if self.keyboard_field().is_none() {
            crate::ui::shell_palette::switch_desk_input(key);
        }
    }

    /// Gives a press to the composer of the field that has the keyboard.
    /// True when it used it and the client hears nothing of it.
    fn compose(&mut self, key: &KeyEvent, shift: bool, desktop: bool) -> bool {
        let Some((at, input)) = self.text_field() else {
            return false;
        };
        let mut text = Vec::new();
        let mut insert = |part: &[char]| text.extend_from_slice(part);
        let composer = client_composer(&mut self.seat.composers, self.clients[at].tag);
        let used = text_target::feed(composer, key, shift, &mut insert);
        if !used && !desktop {
            // The client does something with its text: what was composed is
            // part of it by then.
            text_target::finish(composer, &mut insert);
        }
        self.send_composed(at, input, &text);
        used
    }

    /// Tells the client what is composed now and the `text` that is done.
    fn send_composed(&mut self, at: usize, input: u32, text: &[char]) {
        let client = &mut self.clients[at];
        let composer = client_composer(&mut self.seat.composers, client.tag);
        let before = self.seat.composing.take();
        let composes = !composer.preedit().is_empty();
        if !composes && before.is_none() && text.is_empty() {
            return;
        }
        let Some(state) = client.text_inputs.get_mut(&input) else {
            return;
        };
        let commits = state.commits();
        if before.is_none() {
            state.take_left();
        }
        if composes {
            let part = focused(composer);
            self.seat.composing = Some(Composing {
                client: client.tag,
                input,
                since: before
                    .filter(|_| text.is_empty())
                    .map_or(commits, |b| b.since),
                begins: part.start,
                caret: before.and_then(|b| b.caret),
            });
            queue_preedit(client, input, composer.preedit(), part);
        }
        if !text.is_empty() {
            let mut body = Vec::new();
            push_string(&mut body, &text.iter().collect::<String>());
            queue_event(client, input, TEXT_INPUT_EVT_COMMIT_STRING, &body);
        }
        queue_done(client, input, commits);
    }

    /// Makes what is composed text of its field, before a press or another
    /// focus changes what that is.
    fn finish_composing(&mut self) {
        let Some(on) = self.seat.composing else {
            return;
        };
        let Some(at) = self.client_at(on.client) else {
            return;
        };
        let mut text = Vec::new();
        text_target::finish(
            client_composer(&mut self.seat.composers, on.client),
            |part| {
                text.extend_from_slice(part);
            },
        );
        self.send_composed(at, on.input, &text);
    }

    /// Looks at what the clients did to their fields since the last service.
    /// A composition goes with its field: it is never put into another one,
    /// except what was typed after the key that led there and before the
    /// client could say so.
    fn settle_composing(&mut self) {
        let clients = &self.clients;
        self.seat
            .composers
            .retain(|(tag, _)| clients.iter().any(|c| c.tag == *tag));
        let Some(on) = self.seat.composing else {
            return;
        };
        let state = self
            .client_at(on.client)
            .and_then(|at| Some((at, self.clients[at].text_inputs.get_mut(&on.input)?)));
        let Some((at, state)) = state else {
            self.seat.composing = None;
            if self.client_at(on.client).is_some() {
                client_composer(&mut self.seat.composers, on.client).reset();
            }
            return;
        };
        let left = state.take_left();
        let field = state.field();
        let open = field.is_some_and(|field| !field.secret());
        if open && left.is_none() {
            return;
        }
        if !open || left != Some(on.since) {
            client_composer(&mut self.seat.composers, on.client).reset();
        }
        if field.is_some() {
            self.send_composed(at, on.input, &[]);
        } else {
            self.seat.composing = None;
        }
    }

    /// Shows how it stands with the field that has the keyboard.
    fn show_composing(&mut self) {
        let field = self.keyboard_field();
        client_ime::say(field.map(|(at, _, secret)| {
            // What is not to be seen goes in as letters.
            !secret && client_composer(&mut self.seat.composers, self.clients[at].tag).enabled()
        }));
        crate::ui::client_seat::set_composing(self.seat.composing.is_some());
        if self.show_candidates().is_none() {
            client_ime::hide();
        }
    }

    /// Finds out where the client's caret is while there are candidates to
    /// show there. `None` without any, and until when they wait while that is
    /// not known.
    fn ask_caret(&mut self) -> Option<Option<u64>> {
        let at = self.client_at(self.seat.composing?.client)?;
        let client = &mut self.clients[at];
        let on = self.seat.composing.as_mut()?;
        let composer = client_composer(&mut self.seat.composers, on.client);
        if composer.candidates().is_none() {
            on.caret = None;
            return None;
        }
        let input = client.text_inputs.get(&on.input)?;
        let (commits, surface) = (input.commits(), input.surface()?);
        let mut caret = match on.caret.filter(|wait| wait.begins == on.begins) {
            Some(wait) => wait,
            None => {
                ping_preedit(client, surface);
                CaretWait {
                    begins: on.begins,
                    step: CaretStep::Draws,
                    until: crate::orchestrator::monotonic_ms() + CARET_WAIT_MS,
                }
            }
        };
        match caret.step {
            // GTK 4.8 says only where its caret was when it was told of
            // another string, and nothing when only the caret moved. Once it
            // has drawn it is asked with the string up to the caret, and told
            // the whole one right after that: it draws nothing in between.
            CaretStep::Draws if drew_preedit(client) => {
                let text = composer.preedit();
                queue_preedit(client, on.input, &text[..on.begins], on.begins..on.begins);
                queue_done(client, on.input, commits);
                queue_preedit(client, on.input, text, focused(composer));
                queue_done(client, on.input, commits);
                caret.step = CaretStep::Answers(commits);
            }
            CaretStep::Answers(then) if commits != then => caret.step = CaretStep::Known,
            _ => {}
        }
        on.caret = Some(caret);
        Some((caret.step != CaretStep::Known).then_some(caret.until))
    }

    /// `None` when there are none to show.
    fn show_candidates(&mut self) -> Option<()> {
        if let Some(until) = self.ask_caret()?
            && crate::orchestrator::monotonic_ms() < until
        {
            client_ime::wait(until);
            return Some(());
        }
        let on = self.seat.composing?;
        let (_, composer) = self
            .seat
            .composers
            .iter()
            .find(|(tag, _)| *tag == on.client)?;
        let list = composer.candidates()?;
        let client = &self.clients[self.client_at(on.client)?];
        let input = client.text_inputs.get(&on.input)?;
        let id = input.surface()?;
        let window = self.window_of_surface(SeatSurface {
            client: on.client,
            id,
        })?;
        let origin = crate::ui::compositor::client_buffer_origin(window)?;
        let shown = crate::ui::compositor::client_window_state(window)?.shown;
        let caret = input.field()?.caret.map(|[x, y, w, h]| {
            let r = surface_units(client, id).rect_px(Rect { x, y, w, h });
            [r.x, r.y, r.w, r.h]
        });
        let shown = [shown.x, shown.y, shown.w, shown.h];
        client_ime::show(&list, text_input::caret_on_screen(caret, origin, shown));
        Some(())
    }
}
