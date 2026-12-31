//! Dawn's parts that move: what an agent's work is shown with (a loader, a
//! tool's call, a card that asks to approve, a number that changes, the
//! steps of a task...), one part to a file, in the groups of the checklist.
//!
//! Read `CONTRACT.md` in this folder before writing a part, and `PARTS.md`
//! for what is made, what is left and what is not taken in.
//!
//! - `motion/`: the motions as plain arithmetic (spring, one after another,
//!   a label swap, rolling digits, a passing light, a mark drawn stroke by
//!   stroke, a spinner). Host tests include it by path.
//! - `field.rs`: a field to type in, as every group draws it (its box,
//!   the words with the caret and what is composed, the input's tag, what
//!   shows while it is empty, the mark of what came of it).
//! - `float.rs`: what surfaces that float over the shell share (where a
//!   surface goes beside its anchor, how far it is open on its spring, its
//!   sheet with the arrow, a layer at a strength, the keys of a sample).
//! - `kit.rs`: drawing that several parts share, on top of `paint` and
//!   `widgets`: a part drawn inside its rectangle and nowhere else, words in
//!   a box, a label swap, rolling digits, the light over words, rays, a ring
//!   and a mark drawn stroke by stroke.
//! - one folder a group (`base/` ... `effects/`): each lists its parts in
//!   its own `PARTS`; a group's files are written by that group alone.
//! - `checklist.rs`: the 186 names of the checklist, by group.
//! - `gallery.rs`: the parts view, which shows every registered part in
//!   every state with its sample data.
//!
//! A part draws; it does not decide. It is given a rectangle and how it
//! looks at one moment (`PartLook`) and draws inside the rectangle only. It
//! says which states it has, where its controls are and, for the parts
//! view, how its sample answers a press; where it sits, what it shows of the
//! system and what a press means is its caller's, as with `widgets.rs`.

extern crate alloc;

use super::layout::ShellRect;
use super::paint::{Rgb, Surface};
use super::theme::ShellThemeV1;
use super::widgets::Touch;

pub mod motion;

mod checklist;
mod comparison;
pub use comparison::shell_draw_comparison;
mod field;
mod float;
mod gallery;
mod kit;

// The groups, one folder each, in the checklist's order.
mod base;
mod charts;
mod chat;
mod decisions;
mod effects;
mod graphs;
mod overlay;
mod runs;

pub use gallery::{
    ShellPartsKeyV1, ShellPartsPendingV1, ShellPartsTextV1, ShellPartsTryV1, ShellPartsV1,
    shell_parts_composed, shell_parts_key, shell_parts_opened, shell_parts_pointer,
    shell_parts_stamped, shell_parts_typing, shell_parts_wheel,
};
pub(super) use gallery::{draw, hit, is_own, moving_at, redraw_moving, released, without_pointer};
// For the host tests: what the parts view shows where.
#[cfg(test)]
pub(super) use gallery::replay_rect;
#[allow(unused_imports)]
pub(super) use gallery::{shown_cells, try_cell};

/// The groups the checklist sorts the parts into, and the motions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellPartGroupV1 {
    Base,
    Overlay,
    Charts,
    Chat,
    Runs,
    Graphs,
    Decisions,
    Effects,
}

impl ShellPartGroupV1 {
    pub const ALL: [Self; 8] = [
        Self::Base,
        Self::Overlay,
        Self::Charts,
        Self::Chat,
        Self::Runs,
        Self::Graphs,
        Self::Decisions,
        Self::Effects,
    ];

    /// The group's name in the checklist and its folder's name.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Base => "base",
            Self::Overlay => "overlay",
            Self::Charts => "charts",
            Self::Chat => "chat",
            Self::Runs => "runs",
            Self::Graphs => "graphs",
            Self::Decisions => "decisions",
            Self::Effects => "effects",
        }
    }

    /// What the parts view calls the group.
    pub const fn title(self) -> &'static str {
        match self {
            Self::Base => "基本",
            Self::Overlay => "重ねる",
            Self::Charts => "図表",
            Self::Chat => "会話",
            Self::Runs => "実行",
            Self::Graphs => "図",
            Self::Decisions => "判断",
            Self::Effects => "動き",
        }
    }

    pub const fn index(self) -> usize {
        self as usize
    }
}

/// A state a part can be in. A part has the ones it needs, in this order.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ShellPartStateV1 {
    /// Waiting: shown, nothing touches it, nothing runs.
    #[default]
    Idle,
    /// The pointer is on it (on its first control).
    Hover,
    /// It is held down (its first control).
    Pressed,
    /// Its work is going on.
    Running,
    /// Its work ended well.
    Done,
    /// Its work ended without doing what was asked.
    Failed,
    /// It cannot be used now.
    Disabled,
}

impl ShellPartStateV1 {
    pub const ALL: [Self; 7] = [
        Self::Idle,
        Self::Hover,
        Self::Pressed,
        Self::Running,
        Self::Done,
        Self::Failed,
        Self::Disabled,
    ];

    /// What the parts view writes under a part in this state.
    pub const fn title(self) -> &'static str {
        match self {
            Self::Idle => "待機",
            Self::Hover => "触れている",
            Self::Pressed => "押している",
            Self::Running => "動作中",
            Self::Done => "完了",
            Self::Failed => "失敗",
            Self::Disabled => "使えない",
        }
    }

    /// The state a part usually comes into this one from: what the parts
    /// view plays the change from when it shows the state again.
    pub const fn before(self) -> Option<Self> {
        match self {
            Self::Idle => None,
            Self::Hover | Self::Disabled => Some(Self::Idle),
            Self::Pressed => Some(Self::Hover),
            Self::Running => Some(Self::Pressed),
            Self::Done | Self::Failed => Some(Self::Running),
        }
    }
}

/// How far a part is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellPartStatusV1 {
    /// Registered and drawn, still being made: not yet at the level of the
    /// design's samples in every state.
    Making,
    /// At the level of the design's samples in every state (`CONTRACT.md`).
    Done,
}

/// `since_ms` of a part at rest: every change it went through has ended.
pub(super) const REST: u64 = u64::MAX;

/// How a part looks at one moment: all its drawing may read besides its
/// rectangle and the look of the surface.
#[derive(Clone, Copy, Debug)]
pub(super) struct PartLook {
    pub state: ShellPartStateV1,
    /// The state it came from, while the change may still run.
    pub from: Option<ShellPartStateV1>,
    /// How long ago it came into `state`, on the motion clock; `REST` when
    /// motion is off or the change is long over: the final look, at once.
    pub since_ms: u64,
    /// The motion clock, for what moves by itself while it lasts (a
    /// spinner, the light over words); 0 when nothing moves.
    pub clock_ms: u64,
    /// The part's own control the pointer is on, and how.
    pub touch: Option<(u8, Touch)>,
    /// A value of the part's own: which sample it shows, a chosen row, a
    /// number. Its meaning is the part's.
    pub value: u16,
    /// The value before it changed to `value`, for a part that moves from
    /// one to the other, and how long ago it changed (`REST`: long ago).
    pub was: u16,
    pub value_since_ms: u64,
    /// A spring of the part's own, in the part's units.
    pub spring: motion::spring::Spring,
    /// The part is the one to try in the parts view: it shows its whole
    /// sample, which answers presses.
    pub trying: bool,
    /// The color behind the part, which its words fade into.
    pub ground: Rgb,
    /// The accent of the light.
    pub live: Rgb,
    /// The part's own control the keyboard is on: in the parts view, a
    /// control of the chosen sample to try (Tab steps, Enter presses). A
    /// part that draws where the keyboard is itself says so in its
    /// `Controls` (`draws_focus`); otherwise the view draws a ring.
    pub focus: Option<u8>,
    /// What was typed into the sample to try (`Controls::push_text`), where
    /// the caret stands in it (in characters), what is being composed at
    /// the caret and not typed yet, and whether Japanese is composed.
    pub text: ShellPartsTextV1,
    pub caret: u8,
    pub preedit: ShellPartsTextV1,
    pub kana: bool,
    /// The keyboard types into the control `focus` names.
    pub typing: bool,
    /// Where the pointer is, from the part's top left, while it is over
    /// the sample to try or holds a press that went down on it; and where
    /// and when (`grab_ms`, on the motion clock) that press went down,
    /// while it is held. With these a part follows a drag as it goes; what
    /// it comes to is the press's (`ShellPartsTryV1::pointer_up`).
    pub pointer: Option<(i32, i32)>,
    pub grab: Option<(i32, i32)>,
    pub grab_ms: u64,
}

impl PartLook {
    /// `state` at rest, on `ground`, nothing touched.
    pub const fn at_rest(state: ShellPartStateV1, ground: Rgb, live: Rgb) -> Self {
        Self {
            state,
            from: None,
            since_ms: REST,
            clock_ms: 0,
            touch: None,
            value: 0,
            was: 0,
            value_since_ms: REST,
            spring: motion::spring::Spring::at_rest(0.0),
            trying: false,
            ground,
            live,
            focus: None,
            text: ShellPartsTextV1::EMPTY,
            caret: 0,
            preedit: ShellPartsTextV1::EMPTY,
            kana: false,
            typing: false,
            pointer: None,
            grab: None,
            grab_ms: 0,
        }
    }

    /// True while changes play: the motion clock runs.
    pub const fn moves(&self) -> bool {
        self.clock_ms != 0 && self.since_ms != REST
    }

    /// True when every change has ended and nothing moves.
    pub const fn at_rest_now(&self) -> bool {
        self.since_ms == REST
    }

    /// How far a change of `length_ms` that starts `delay_ms` after the
    /// state began is, 0.0 to 1.0; 1.0 at rest.
    pub fn progress(&self, delay_ms: u64, length_ms: u64) -> f32 {
        if self.since_ms == REST {
            return 1.0;
        }
        match self.since_ms.checked_sub(delay_ms) {
            Some(t) => motion::progress(t, length_ms),
            None => 0.0,
        }
    }

    /// `progress` along `ease_out`.
    pub fn out(&self, delay_ms: u64, length_ms: u64) -> f32 {
        super::motion::ease_out(self.progress(delay_ms, length_ms))
    }

    /// `progress` along `ease_spring`: past the end a little, then back.
    pub fn springy(&self, delay_ms: u64, length_ms: u64) -> f32 {
        super::motion::ease_spring(self.progress(delay_ms, length_ms))
    }

    /// True while a change of `length_ms` from `delay_ms` on still runs.
    pub fn within(&self, until_ms: u64) -> bool {
        self.since_ms != REST && self.clock_ms != 0 && self.since_ms < until_ms
    }

    /// How the pointer touches control `control`.
    pub fn touch_of(&self, control: u8) -> Touch {
        match self.touch {
            Some((at, touch)) if at == control => touch,
            _ => Touch::Rest,
        }
    }

    /// How far a change of `value` of `length_ms` is, 0.0 to 1.0, along
    /// `ease_out`; 1.0 at rest.
    pub fn value_out(&self, length_ms: u64) -> f32 {
        if self.value_since_ms == REST || self.clock_ms == 0 {
            return 1.0;
        }
        super::motion::ease_out(motion::progress(self.value_since_ms, length_ms))
    }

    /// True while a change of `value` of `length_ms` still runs.
    pub fn value_within(&self, length_ms: u64) -> bool {
        self.value_since_ms != REST && self.clock_ms != 0 && self.value_since_ms < length_ms
    }

    /// How long ago `value` changed, while that is shown moving; `None`
    /// long ago and with motion off.
    pub fn value_since(&self) -> Option<u64> {
        (self.value_since_ms != REST && self.clock_ms != 0).then_some(self.value_since_ms)
    }

    /// `ease_out` of a change of `length_ms` that starts `delay_ms` after
    /// `value` changed: 0.0 before it starts, 1.0 when it is over or long
    /// ago (`kit::eased`).
    pub fn value_eased(&self, delay_ms: u64, length_ms: u64) -> f32 {
        kit::eased(self.value_since(), delay_ms, length_ms)
    }

    /// How far a mark that lands when `value` changed is drawn
    /// (`kit::landed`, as `kit::mark_drawn` for the state).
    pub fn value_landed(&self) -> f32 {
        kit::landed(self.value_since())
    }

    /// Where the part's spring stands now, and whether it rests: once it
    /// rests it stands exactly where it went (`Spring::settled`), as with
    /// motion off. `unit_px` is how many pixels a unit of the spring is
    /// drawn as at the look's normal text size: the spring rests by pixels.
    pub fn spring_settled(&self, unit_px: f32) -> (f32, bool) {
        if self.clock_ms == 0 {
            return (self.spring.to, true);
        }
        kit::spring_settled(&self.spring, self.clock_ms, unit_px)
    }

    /// True while the keyboard is on control `control`.
    pub fn focused(&self, control: u8) -> bool {
        self.focus == Some(control)
    }

    /// How far the touch of control `control` has come, 0.0 to 1.0.
    pub fn lit(&self, control: u8) -> f32 {
        match self.touch_of(control) {
            Touch::Rest => 0.0,
            _ => 1.0,
        }
    }
}

/// Most controls a part has: enough for a menu's rows or a month's days in
/// a week or two. One past it is left out (`Controls::push`).
pub(super) const CONTROLS: usize = 32;

/// Where a part's controls are, in the order the keyboard steps through
/// them. A control is known by its place in the list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Controls {
    pub rects: [ShellRect; CONTROLS],
    pub count: u8,
    /// The controls that take what is typed, a bit each by place.
    pub text: u32,
    /// The part draws where the keyboard is itself (`PartLook::focus`):
    /// the parts view draws no ring of its own.
    pub own_focus: bool,
}

impl Controls {
    pub const NONE: Self = Self {
        rects: [ShellRect::EMPTY; CONTROLS],
        count: 0,
        text: 0,
        own_focus: false,
    };

    /// Adds a control that takes what is typed: in the parts view, Enter
    /// or a press on it starts typing, and the keys, Japanese and a paste
    /// go into the sample's text (`PartLook::text`) by the shell's rule of a
    /// line, until Esc, Tab or an arrow up or down.
    pub fn push_text(&mut self, r: ShellRect) {
        if (self.count as usize) < CONTROLS {
            self.text |= 1 << self.count;
        }
        self.push(r);
    }

    /// True for a control that takes what is typed.
    pub fn takes_text(&self, control: u8) -> bool {
        usize::from(control) < CONTROLS && self.text & (1 << control) != 0
    }

    /// The part draws where the keyboard is itself.
    pub fn draws_focus(&mut self) {
        self.own_focus = true;
    }

    /// Adds a control; one past `CONTROLS` is left out.
    pub fn push(&mut self, r: ShellRect) {
        if (self.count as usize) < CONTROLS {
            self.rects[self.count as usize] = r;
            self.count += 1;
        }
    }

    pub fn iter(&self) -> impl Iterator<Item = (u8, ShellRect)> + '_ {
        self.rects[..self.count as usize]
            .iter()
            .enumerate()
            .map(|(at, r)| (at as u8, *r))
    }

    pub fn at(&self, x: i32, y: i32) -> Option<u8> {
        self.iter()
            .find(|(_, r)| r.contains(x, y))
            .map(|(at, _)| at)
    }
}

/// One part as the parts view and the checks know it. Each part file has
/// one, `PART`, and its group's `PARTS` lists it.
pub(super) struct PartV1 {
    /// The name in the checklist (`checklist.rs`), as is.
    pub id: &'static str,
    pub group: ShellPartGroupV1,
    /// What it is called in Japanese, as in `PARTS.md`.
    pub name: &'static str,
    /// What it does on Dawn, in one line, as in `PARTS.md`.
    pub role: &'static str,
    pub status: ShellPartStatusV1,
    /// The states it has, in `ShellPartStateV1::ALL`'s order.
    pub states: &'static [ShellPartStateV1],
    /// How large it is drawn in the look `th`: width and height, from the
    /// look's text sizes, never from the size of the screen.
    pub size: fn(&ShellThemeV1) -> (i32, i32),
    /// Draws the part with its sample data inside `r`, and nowhere else.
    pub draw: fn(&mut Surface<'_>, ShellRect, &PartLook),
    /// True while it looks different from one frame to the next: the parts
    /// view draws it again every frame only while this holds.
    pub moving: fn(&PartLook) -> bool,
    /// How long its sample plays after it is shown again before it rests:
    /// the parts view stops it then, unless it is the chosen one.
    pub play_ms: u64,
    /// The sample to try: how large it is (`None`: no such sample), how it
    /// starts, how it looks at a time and what a press of a control does.
    pub try_size: fn(&ShellThemeV1) -> Option<(i32, i32)>,
    pub try_look: fn(&ShellPartsTryV1, u64) -> PartLook,
    pub controls: fn(&ShellThemeV1, ShellRect, &PartLook) -> Controls,
    pub press: fn(&ShellPartsTryV1, u8, u64) -> Option<ShellPartsTryV1>,
}

impl PartV1 {
    /// What a part has unless it says otherwise: no sample to try, no
    /// controls, and still unless a change of `CHANGE_MS` plays.
    pub const BASE: Self = Self {
        id: "",
        group: ShellPartGroupV1::Base,
        name: "",
        role: "",
        status: ShellPartStatusV1::Making,
        states: &[ShellPartStateV1::Idle],
        size: |_| (120, 40),
        draw: |_, _, _| {},
        moving: |look| look.within(CHANGE_MS),
        play_ms: CHANGE_MS,
        try_size: |_| None,
        try_look: default_try_look,
        controls: |_, _, _| Controls::NONE,
        press: |_, _, _| None,
    };

    /// True for a part with a sample to try.
    pub fn tries(&self, th: &ShellThemeV1) -> bool {
        (self.try_size)(th).is_some()
    }
}

/// The spring the parts move on: the design's (`motion::SPRING_*`).
pub const SPRING: motion::spring::SpringParams = motion::spring::SpringParams {
    stiffness: super::motion::SPRING_STIFFNESS,
    damping: super::motion::SPRING_DAMPING,
};

/// The longest a spring is looked at for its rest (`PartLook::spring_settled`).
pub(super) const SPRING_REST_LIMIT_MS: u64 = motion::spring::REST_LIMIT_MS;

/// How long the changes of a part without a length of its own take: as
/// long as anything shows up (`motion::SHOW_MS`).
pub(super) const CHANGE_MS: u64 = super::motion::SHOW_MS;

/// The look of a sample to try that only has a state, a value and a spring.
pub(super) fn default_try_look(tried: &ShellPartsTryV1, now_ms: u64) -> PartLook {
    let mut look = PartLook::at_rest(tried.state, [0; 3], [0; 3]);
    look.from = tried.from;
    look.since_ms = since(tried.at_ms, now_ms);
    look.clock_ms = now_ms;
    look.value = tried.value;
    look.was = tried.was;
    look.text = tried.text;
    look.caret = tried.caret;
    look.value_since_ms = if tried.changed_ms == 0 {
        REST
    } else {
        since(tried.changed_ms, now_ms)
    };
    look.spring = tried.spring();
    look.trying = true;
    look
}

/// How long ago `at_ms` was at `now_ms`; `REST` with motion off (`now_ms`
/// zero).
pub(super) const fn since(at_ms: u64, now_ms: u64) -> u64 {
    if now_ms == 0 {
        REST
    } else {
        now_ms.saturating_sub(at_ms)
    }
}

/// Size `px` drawn at the look's text scale (`font_scale`): what a part's
/// lengths are written in.
pub(super) const fn scaled(th: &ShellThemeV1, px: i32) -> i32 {
    (px * th.font_scale as i32 + 50) / 100
}

/// Every registered part, group after group.
pub(super) fn all() -> impl Iterator<Item = &'static PartV1> {
    GROUPS.iter().flat_map(|(_, parts)| parts.iter().copied())
}

/// The registered parts of one group.
pub(super) fn of(group: ShellPartGroupV1) -> &'static [&'static PartV1] {
    GROUPS[group.index()].1
}

/// How many parts are registered.
pub(super) fn count() -> usize {
    GROUPS.iter().map(|(_, parts)| parts.len()).sum()
}

/// The part registered at `index` in `all()`'s order.
pub(super) fn nth(index: usize) -> Option<&'static PartV1> {
    all().nth(index)
}

/// Every group with its parts. A group adds a part in its own `PARTS`; this
/// list does not change.
const GROUPS: [(ShellPartGroupV1, &[&PartV1]); 8] = [
    (ShellPartGroupV1::Base, base::PARTS),
    (ShellPartGroupV1::Overlay, overlay::PARTS),
    (ShellPartGroupV1::Charts, charts::PARTS),
    (ShellPartGroupV1::Chat, chat::PARTS),
    (ShellPartGroupV1::Runs, runs::PARTS),
    (ShellPartGroupV1::Graphs, graphs::PARTS),
    (ShellPartGroupV1::Decisions, decisions::PARTS),
    (ShellPartGroupV1::Effects, effects::PARTS),
];

/// The face and the switch the settings are changed with, too.
pub(super) use base::{segmented_control as segments, switch};
/// The checklist's names by group and the parts made of them, for checks.
pub(super) use checklist::CHECKLIST;

// ---- for the checks ---------------------------------------------------------------
//
// The host tests reach the parts through these: every part, drawn alone in
// any state at any moment, its controls and what a press does.

/// A registered part as the checks see it.
#[derive(Clone, Copy, Debug)]
pub struct ShellPartInfoV1 {
    pub id: &'static str,
    pub group: ShellPartGroupV1,
    pub name: &'static str,
    pub role: &'static str,
    pub status: ShellPartStatusV1,
    pub states: &'static [ShellPartStateV1],
    pub play_ms: u64,
}

/// Every registered part, in `all()`'s order.
pub fn shell_parts_registered() -> alloc::vec::Vec<ShellPartInfoV1> {
    all()
        .map(|part| ShellPartInfoV1 {
            id: part.id,
            group: part.group,
            name: part.name,
            role: part.role,
            status: part.status,
            states: part.states,
            play_ms: part.play_ms,
        })
        .collect()
}

/// Every name of the checklist with its group.
pub fn shell_parts_checklist() -> &'static [(&'static str, ShellPartGroupV1)] {
    &CHECKLIST
}

/// How a check asks a part to look: a state `since_ms` into it on the
/// motion clock `clock_ms` (0: still, the final look), or the sample to
/// try as `tried` left it, at `clock_ms`.
#[derive(Clone, Copy, Debug)]
pub struct ShellPartProbeV1 {
    pub state: ShellPartStateV1,
    pub since_ms: u64,
    pub clock_ms: u64,
    pub tried: Option<ShellPartsTryV1>,
}

fn probe_look(part: &PartV1, probe: &ShellPartProbeV1, ground: Rgb, live: Rgb) -> PartLook {
    let mut look = match probe.tried {
        Some(tried) => (part.try_look)(&tried, probe.clock_ms),
        None => {
            let mut look = PartLook::at_rest(probe.state, ground, live);
            look.from = probe.state.before();
            if probe.clock_ms != 0 {
                look.since_ms = probe.since_ms;
                look.clock_ms = probe.clock_ms;
            }
            look
        }
    };
    if probe.clock_ms == 0 {
        look.since_ms = REST;
        look.clock_ms = 0;
    }
    look.ground = ground;
    look.live = live;
    look
}

/// How large part `index` is in the look `th`: its sample to try when
/// `trying`, `None` when it has none.
pub fn shell_part_size(th: &ShellThemeV1, index: usize, trying: bool) -> Option<(i32, i32)> {
    let part = nth(index)?;
    if trying {
        (part.try_size)(th)
    } else {
        Some((part.size)(th))
    }
}

/// Draws part `index` as `probe` asks into `r` of a `w` x `h` surface in
/// `buf`, on `ground`, straight: not cut to `r`, so a check sees anything
/// drawn outside it.
pub fn shell_part_draw(
    buf: &mut [u32],
    w: usize,
    h: usize,
    th: ShellThemeV1,
    index: usize,
    r: ShellRect,
    probe: &ShellPartProbeV1,
    ground: Rgb,
) {
    let Some(part) = nth(index) else {
        return;
    };
    let look = probe_look(part, probe, ground, th.brand);
    let mut surface = Surface {
        buf,
        w,
        h,
        th,
        scene: None,
        dots: None,
        map: None,
        clip: None,
    };
    (part.draw)(&mut surface, r, &look);
}

/// True when part `index` moves at `probe`.
pub fn shell_part_moving(index: usize, probe: &ShellPartProbeV1) -> bool {
    nth(index).is_some_and(|part| (part.moving)(&probe_look(part, probe, [0; 3], [0; 3])))
}

/// The controls of part `index` in `r` at `probe`.
pub fn shell_part_controls(
    th: &ShellThemeV1,
    index: usize,
    r: ShellRect,
    probe: &ShellPartProbeV1,
) -> alloc::vec::Vec<ShellRect> {
    nth(index).map_or_else(alloc::vec::Vec::new, |part| {
        let controls = (part.controls)(th, r, &probe_look(part, probe, [0; 3], [0; 3]));
        controls.iter().map(|(_, r)| r).collect()
    })
}

/// What pressing `control` of part `index`'s sample to try at `now_ms`
/// does to it.
pub fn shell_part_press(
    index: usize,
    tried: &ShellPartsTryV1,
    control: u8,
    now_ms: u64,
) -> Option<ShellPartsTryV1> {
    nth(index).and_then(|part| (part.press)(tried, control, now_ms))
}

/// The state part `index`'s sample to try shows at `now_ms`.
pub fn shell_part_try_state(
    index: usize,
    tried: &ShellPartsTryV1,
    now_ms: u64,
) -> Option<ShellPartStateV1> {
    nth(index).map(|part| (part.try_look)(tried, now_ms).state)
}
