//! Actual ownership and routing of Memo keys. The four stages and their
//! code are trusted. Their grouping is not. No process or channel grant
//! moves. A turn holds the Memo lock, returns owned effects and then drops
//! the lock before any effect can synchronously re-enter the editor.

use super::{Composer, Composing, Editor, Effect, KeyEvent, Pressed, composing, key_of};
use alloc::{boxed::Box, collections::VecDeque, string::String, vec::Vec};
use core::mem::size_of;
use orchestratoros::client::synthesis::{Pipeline, Problem, Stage as Policy};

const N: usize = 4;
enum Stage {
    Route,
    Convert(Box<Composer>),
    Edit(Box<Editor>),
    Release(u64),
}

enum Frame {
    Press(Pressed),
    Routed(Pressed, bool),
    Plain(Pressed),
    Input(Pressed, Option<Conversion>),
    Produced(Vec<Effect>),
    Released(Vec<Effect>),
}

struct Conversion {
    used: bool,
    committed: Option<String>,
    shown: Composing,
    enabled: bool,
}

type Chain = Pipeline<Stage, Frame>;
const KEY: u32 = size_of::<Pressed>() as u32;
const TAGGED: u64 = KEY as u64 + 1;
const EFFECTS: u64 = size_of::<Vec<Effect>>() as u64;

// Exactly three assignments satisfy these rights. Joining Route to
// Convert saves KEY+1 bytes and raises the peak by at most KEY, so it
// beats four separate stages. Joining Convert to Edit instead has a
// strictly larger peak since Edit is wider than Route. No two winners
// can tie on both price and peak, preserving the old canonical owners.
const _: () = assert!(KEY < 24);

fn width(stage: &Stage) -> u32 {
    match stage {
        Stage::Route => KEY,
        Stage::Convert(ime) => 25 + core::mem::size_of_val(ime.preedit()) as u32,
        Stage::Edit(editor) => 24 + editor.active_bytes() as u32,
        Stage::Release(_) => 8,
    }
}

fn forecast(conversion_bytes: u32) -> [u64; N - 1] {
    [TAGGED, TAGGED + u64::from(conversion_bytes), EFFECTS]
}

/// Charge the same logical bytes on local edges and mailbox handoffs.
fn volume(frame: &Frame) -> u64 {
    match frame {
        Frame::Routed(..) | Frame::Plain(_) | Frame::Input(_, None) => TAGGED,
        Frame::Input(_, Some(value)) => {
            let extra = size_of::<Composing>()
                + core::mem::size_of_val(value.shown.preedit.as_slice())
                + value
                    .shown
                    .candidates
                    .iter()
                    .map(String::len)
                    .sum::<usize>()
                + value.committed.as_ref().map_or(0, String::len);
            TAGGED + extra as u64
        }
        Frame::Produced(_) => EFFECTS,
        Frame::Press(_) | Frame::Released(_) => unreachable!(),
    }
}

fn open_chain(ime: Composer, editor: Editor, turns: u64) -> Option<Chain> {
    let states = [
        Stage::Route,
        Stage::Convert(Box::new(ime)),
        Stage::Edit(Box::new(editor)),
        Stage::Release(turns),
    ];
    let stages: [Policy; N] = core::array::from_fn(|i| Policy {
        bytes: width(&states[i]),
        needs: 1 << i,
        ceiling: [3, 7, 6, 8][i],
    });
    let problem = Problem {
        epoch: 1,
        stages: &stages,
        separate: &[(0, 3), (1, 3), (2, 3)],
        traffic: &forecast(0),
    };
    let mut values = Vec::new();
    values.try_reserve_exact(N).ok()?;
    values.extend(states);
    Chain::new(problem, values).ok()
}

fn owners(chain: &Chain) -> [u8; N] {
    let mut ids = [0; N];
    for b in chain.layout().blocks() {
        ids[b.start..b.end].fill(b.start as u8);
    }
    ids
}

fn converter(chain: &Chain) -> &Composer {
    let Some(Stage::Convert(c)) = chain.state(1) else {
        unreachable!()
    };
    c
}
fn page(chain: &Chain) -> &Editor {
    let Some(Stage::Edit(e)) = chain.state(2) else {
        unreachable!()
    };
    e
}
fn page_mut(chain: &mut Chain) -> &mut Editor {
    let Some(Stage::Edit(e)) = chain.state_mut(2) else {
        unreachable!()
    };
    e
}

fn bypass(key: KeyEvent) -> bool {
    matches!(
        key,
        KeyEvent::CtrlL
            | KeyEvent::CtrlD
            | KeyEvent::Chord {
                ch: 'g' | 'b',
                ctrl: true,
                alt: false
            }
    )
}

fn transition(stage: &mut Stage, input: Frame, now: u64, takes_text: bool) -> Frame {
    match (stage, input) {
        (Stage::Route, Frame::Press(p)) => Frame::Routed(p, takes_text && !bypass(p.0)),
        (Stage::Convert(c), Frame::Routed(p, feed)) => {
            // The disabled IME has no pending composition. Its ordinary
            // keys carry only a tag and the press. Mode-changing keys
            // must still use the full conversion path.
            if feed
                && !c.enabled()
                && !matches!(
                    p.0,
                    KeyEvent::ImeToggle
                        | KeyEvent::ImeOn
                        | KeyEvent::ImeOff
                        | KeyEvent::ImeConvert
                        | KeyEvent::ImeNonConvert
                )
            {
                return Frame::Plain(p);
            }
            let conversion = feed.then(|| {
                let mut committed = None;
                let used = crate::ui::text_target::feed(c, &p.0, p.1, |chars| {
                    committed = Some(chars.iter().collect());
                });
                Conversion {
                    used,
                    committed,
                    shown: composing(c),
                    enabled: c.enabled(),
                }
            });
            Frame::Input(p, conversion)
        }
        (Stage::Edit(e), Frame::Plain(p)) => {
            e.set_composing(Composing::default(), false, now);
            if let Some(key) = key_of(p) {
                e.key(key, p.1, now);
            }
            Frame::Produced(e.take_effects())
        }
        (Stage::Edit(e), Frame::Input(p, conversion)) => {
            #[cfg(feature = "live-sentence-trial")]
            crate::runtime::live_trial::comes_to(crate::runtime::live_trial::Place::Converted);
            let mut used = false;
            if let Some(conversion) = conversion {
                if let Some(text) = conversion.committed {
                    e.commit(&text, now);
                }
                e.set_composing(conversion.shown, conversion.enabled, now);
                used = conversion.used;
            }
            if !used && let Some(key) = key_of(p) {
                e.key(key, p.1, now);
            }
            Frame::Produced(e.take_effects())
        }
        (Stage::Release(count), Frame::Produced(effects)) => {
            *count = count.saturating_add(1);
            Frame::Released(effects)
        }
        // Only the fixed program above supplies frames, in this order.
        _ => unreachable!(),
    }
}

pub(super) struct Workspace {
    chain: Option<Chain>,
    stats: Stats,
    /// What the key under way found, while a version is on trial.
    before: Option<Box<Before>>,
    /// What the editor asked for and nobody has yet, and what is being
    /// handed over while a version is on trial.
    asked: VecDeque<Effect>,
    handing: Option<Effect>,
}

/// A key, and all it can change, from before anything was done with it.
struct Before {
    key: Pressed,
    ime: Composer,
    editor: Editor,
}

impl Workspace {
    pub(super) const fn new() -> Self {
        Self {
            chain: None,
            stats: Stats::new(),
            before: None,
            asked: VecDeque::new(),
            handing: None,
        }
    }

    /// `key` is the next one, and the version that does it may fall. Until
    /// [`Self::done`] it can be taken back as a whole.
    pub(super) fn hold(&mut self, key: Pressed) {
        self.before = self.chain.as_ref().map(|chain| {
            Box::new(Before {
                key,
                ime: converter(chain).clone(),
                editor: page(chain).clone(),
            })
        });
    }

    /// The key did all it does here; `effects` are what it asked for.
    pub(super) fn done(&mut self, effects: Vec<Effect>) {
        self.asked.extend(effects);
        self.before = None;
    }

    /// The next thing to hand over. When a version falls with it, it comes
    /// once more.
    pub(super) fn next_effect(&mut self, on_trial: bool) -> Option<Effect> {
        let new = self.as_mut().map(Editor::take_effects).unwrap_or_default();
        self.asked.extend(new);
        let effect = self.asked.pop_front();
        self.handing = on_trial.then(|| effect.clone()).flatten();
        effect
    }

    /// The key a version fell with. The page and the conversion are again as
    /// that key found them, so it can simply be done.
    pub(super) fn take_back(&mut self) -> Option<Pressed> {
        if let Some(effect) = self.handing.take() {
            self.asked.push_front(effect);
        }
        let Before { key, ime, editor } = *self.before.take()?;
        let turns = match self.chain.as_ref().and_then(|chain| chain.state(3)) {
            Some(Stage::Release(turns)) => *turns,
            _ => 0,
        };
        let chain = open_chain(ime, editor, turns)?;
        // It was left in the middle of something: nothing runs on it again,
        // not even to free it.
        core::mem::forget(self.chain.replace(chain));
        self.observe();
        Some(key)
    }
    pub(super) fn as_ref(&self) -> Option<&Editor> {
        self.chain.as_ref().map(page)
    }
    #[cfg(feature = "live-sentence-trial")]
    pub(super) fn composer(&self) -> Option<&Composer> {
        self.chain.as_ref().map(converter)
    }
    pub(super) fn as_mut(&mut self) -> Option<&mut Editor> {
        self.chain.as_mut().map(page_mut)
    }
    pub(super) fn open(&mut self, init: impl FnOnce() -> Editor) -> Option<&mut Editor> {
        if self.chain.is_none() {
            self.chain = Some(open_chain(Composer::new(), init(), 0)?);
        }
        self.observe();
        self.as_mut()
    }
    pub(super) fn enabled(&self) -> bool {
        self.chain.as_ref().is_some_and(|c| converter(c).enabled())
    }

    pub(super) fn finish(&mut self) {
        let Some(chain) = self.chain.as_mut() else {
            return;
        };
        let Some(Stage::Convert(ime)) = chain.state_mut(1) else {
            unreachable!()
        };
        if ime.preedit().is_empty() {
            return;
        }
        let mut text = None;
        crate::ui::text_target::finish(ime, |chars| {
            text = Some(chars.iter().collect::<String>());
        });
        let shown = composing(ime);
        let enabled = ime.enabled();
        let editor = page_mut(chain);
        if let Some(text) = text {
            editor.commit(&text, super::now_ms());
        }
        editor.set_composing(shown, enabled, super::now_ms());
        self.observe();
    }

    pub(super) fn press(&mut self, p: Pressed, now: u64) -> Vec<Effect> {
        let Some(chain) = self.chain.as_mut() else {
            return Vec::new();
        };
        let old = owners(chain);
        let takes_text = page(chain).takes_text();
        let round = chain.run_forecast(
            Frame::Press(p),
            |stage, frame| transition(stage, frame, now, takes_text),
            volume,
            width,
            &forecast(self.stats.conversion_bytes),
        );
        // Input is still serviced by the last checked layout on refusal.
        if round.replan.is_err() {
            self.stats.denied += 1;
        }
        let extra = (chain.traffic()[1] - TAGGED) as u32;
        // Half-life one turn. This can keep a recently busy conversion
        // service next to the page after the input mode has changed.
        self.stats.conversion_bytes = (self.stats.conversion_bytes + extra) / 2;
        let Frame::Released(effects) = round.output else {
            unreachable!()
        };
        self.stats
            .record(old, owners(chain), round.sends, round.local);
        self.observe();
        effects
    }
    pub(super) fn observe(&self) {
        let Some(chain) = self.chain.as_ref() else {
            return;
        };
        super::PREEDIT.store(
            !converter(chain).preedit().is_empty(),
            core::sync::atomic::Ordering::Release,
        );
        self.stats.publish(chain);
    }
}

struct Stats {
    conversion_bytes: u32,
    changes: u64,
    splits: u64,
    merges: u64,
    sent: u64,
    local: u64,
    denied: u64,
}
impl Stats {
    const fn new() -> Self {
        Self {
            conversion_bytes: 0,
            changes: 0,
            splits: 0,
            merges: 0,
            sent: 0,
            local: 0,
            denied: 0,
        }
    }
    fn record(&mut self, before: [u8; N], after: [u8; N], sent: usize, local: usize) {
        self.sent += sent as u64;
        self.local += local as u64;
        if before == after {
            return;
        }
        self.changes += 1;
        for i in 1..N {
            for j in 0..i {
                let was = before[i] == before[j];
                let is = after[i] == after[j];
                self.splits += u64::from(was && !is);
                self.merges += u64::from(!was && is);
            }
        }
    }

    // Content-free, read-only observation for the native memory sampler.
    // One aligned record, no log strings, authority, pointers or user keys.
    fn publish(&self, chain: &Chain) {
        let plan = chain.layout();
        let input = chain.problem();
        let Some(Stage::Release(turns)) = chain.state(3) else {
            unreachable!()
        };
        let mut data = LAST.lock();
        let w = &mut data.0;
        w[0] = u64::from_le_bytes(*b"KGSYN002");
        w[1] = input.epoch;
        w[2] = *turns;
        w[3] = owners(chain)
            .into_iter()
            .enumerate()
            .fold(0, |a, (i, v)| a | (u64::from(v) << (4 * i)));
        w[4..12].copy_from_slice(&[
            self.changes,
            self.splits,
            self.merges,
            self.sent,
            self.local,
            self.denied,
            plan.peak(),
            plan.crossing() as u64,
        ]);
        for i in 0..N {
            w[12 + i] = u64::from(input.stages[i].bytes);
        }
        w[16..19].copy_from_slice(input.traffic);
        w[19] = converter(chain).preedit().len() as u64;
        w[20] = u64::from(converter(chain).enabled());
        let saved = crate::storage::documents::engine::write_observation();
        w[21..26].copy_from_slice(&saved[..5]);
        w[31..33].copy_from_slice(&saved[5..]);
        w[26] = super::DROPPED.load(core::sync::atomic::Ordering::Relaxed);
        w[27] = page(chain).active_bytes() as u64;
        (w[28], w[29]) = page(chain).active_position();
        w[30] = u64::from(self.conversion_bytes);
        w[33] = w[..33].iter().fold(0u64, |sum, v| sum.rotate_left(7) ^ v);
        #[cfg(not(target_arch = "wasm32"))]
        let row = crate::ui::shell::spatial::turns::Row::from_words(w);
        core::hint::black_box(w);
        drop(data);
        #[cfg(not(target_arch = "wasm32"))]
        crate::ui::shell::spatial::turns::record(row);
    }
}
#[repr(align(512))]
struct Observation([u64; 34]);
static LAST: spin::Mutex<Observation> = spin::Mutex::new(Observation([0; 34]));

#[cfg(test)]
pub(super) fn last_observation() -> [u64; 34] {
    LAST.lock().0
}
