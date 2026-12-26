//! The shell from one frame to the next, for a display that draws every
//! frame whole.
//!
//! Such a display keeps no pixels between frames, so motion is a matter of
//! what a frame is made of: the layout on its way to a new one, values on
//! their way from the ones shown before, a window that gathers or comes
//! apart, and the motion clock for what moves by itself. The stage keeps
//! that state and says, for each frame asked for, what to draw
//! (`ShellStageFrameV1`, which `shell_draw_stage_frame` records as brushes)
//! and how long the display may wait before it asks again.
//!
//! The steps and their durations are the shell's own: `shell_layout_between`
//! over `SHELL_SLIDE_MS`, a change of values over `SHELL_MOTION_MS`, a
//! window's effect for as long as `ShellFxV1::duration_ms`. A display with
//! a compositor that keeps pixels paces the same steps itself.

use super::draw_list::ShellFrameMotion;
use super::fx::ShellFxV1;
use super::layout::{ShellLayoutV1, shell_layout_between, shell_layout_slides};
use super::panels;
use super::snapshot::ShellSnapshotV1;

/// How often changing numbers are taken up, like the native shell's samples.
pub const SHELL_STAGE_SAMPLE_MS: u64 = 1_000;
/// How long a frame stands while nothing but the motion clock moves: the
/// dots breathe slowly.
pub const SHELL_STAGE_AMBIENT_MS: u64 = 96;

/// Values on their way from `prev`, in `regions`.
#[derive(Clone, Copy)]
struct Motion {
    prev: ShellSnapshotV1,
    started_ms: u64,
    regions: [bool; panels::REGION_COUNT],
}

/// The parts of the shell on their way from `from` to the layout shown.
#[derive(Clone, Copy)]
struct Slide {
    from: ShellLayoutV1,
    started_ms: u64,
}

/// What a display asks a frame with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShellStageAskV1 {
    /// The motion clock, on the clock of `ShellSnapshotV1::uptime_ms`.
    pub now_ms: u64,
    /// Take up the changing numbers now, not at the next sample: something
    /// the user did changed them.
    pub sample: bool,
    /// Things move: the composition's motion is on and whoever looks did
    /// not ask for less.
    pub lively: bool,
}

/// What one frame is made of.
#[derive(Clone, Copy)]
pub struct ShellStageFrameV1 {
    /// Where the parts of the shell stand in this frame: the layout asked
    /// for, or a step on the way to it.
    pub layout: ShellLayoutV1,
    /// What the shell shows, on this frame's motion clock.
    pub snapshot: ShellSnapshotV1,
    /// The snapshot `regions` are on their way from, `permille` along.
    pub previous: Option<ShellSnapshotV1>,
    pub regions: [bool; panels::REGION_COUNT],
    pub permille: u32,
    /// A window that gathers or comes apart in this frame.
    pub fx: Option<ShellFxV1>,
    pub now_ms: u64,
    /// How long the display may wait before it asks for the next frame,
    /// unless something else calls for one: nothing while a part is on its
    /// way.
    pub wait_ms: u64,
    /// The layout, values or a window are still on their way.
    pub moving: bool,
}

impl ShellStageFrameV1 {
    /// The step between two snapshots this frame shows.
    pub fn motion(&self) -> ShellFrameMotion<'_> {
        ShellFrameMotion {
            previous: self.previous.as_ref(),
            regions: &self.regions,
            permille: self.permille,
        }
    }
}

/// The state between frames.
pub struct ShellStageV1 {
    /// The numbers last taken up; frames until the next sample show them.
    held: Option<ShellSnapshotV1>,
    sampled_ms: u64,
    /// What the frame before showed, at rest.
    last: Option<ShellSnapshotV1>,
    /// The layout the shell is in, or on its way to.
    shown: Option<ShellLayoutV1>,
    /// The layout the frame before was drawn in.
    painted: Option<ShellLayoutV1>,
    slide: Option<Slide>,
    motion: Option<Motion>,
    fx: Option<ShellFxV1>,
}

impl Default for ShellStageV1 {
    fn default() -> Self {
        Self::new()
    }
}

impl ShellStageV1 {
    pub const fn new() -> Self {
        Self {
            held: None,
            sampled_ms: 0,
            last: None,
            shown: None,
            painted: None,
            slide: None,
            motion: None,
            fx: None,
        }
    }

    /// The surface changed size or density, or the display lost what it
    /// showed: nothing drawn before can move on.
    pub fn forget(&mut self) {
        *self = Self {
            held: self.held,
            sampled_ms: self.sampled_ms,
            ..Self::new()
        };
    }

    /// True while the layout, values or a window are on their way.
    pub fn moving(&self) -> bool {
        self.slide.is_some() || self.motion.is_some() || self.fx.is_some()
    }

    /// The window that is arriving: it is shown when its effect has ended,
    /// and what was in its place is shown until then.
    pub fn arriving(&self) -> Option<u16> {
        self.fx
            .filter(|fx| matches!(fx.kind, super::fx::ShellFxKindV1::Enter))
            .map(|fx| fx.window)
    }

    /// Starts the arrival or the leaving `fx` describes; while things do
    /// not move (`lively` false) it is a plain fade without grains.
    /// Nothing starts, and false is returned, while the layout is on its
    /// way, the palette is open, another such effect runs or the window
    /// has no size.
    pub fn begin_fx(&mut self, mut fx: ShellFxV1, lively: bool, palette_open: bool) -> bool {
        if palette_open || self.slide.is_some() || self.fx.is_some() || fx.rect.is_empty() {
            return false;
        }
        // Values on their way end where they are going: the effect owns
        // its part of the surface until it is over.
        self.motion = None;
        // Without motion the window only fades in or out.
        fx.grains &= lively;
        self.fx = Some(fx);
        true
    }

    /// What the frame for `ask` is made of: `layout` is where the shell is
    /// to stand and `fresh` what the display's values make of its snapshot
    /// right now.
    pub fn advance(
        &mut self,
        ask: ShellStageAskV1,
        layout: ShellLayoutV1,
        fresh: ShellSnapshotV1,
    ) -> ShellStageFrameV1 {
        let now = ask.now_ms;
        // Numbers that change all the time are shown as of the last
        // sample, so that they move once a second and not in every frame.
        let mut snap = fresh;
        let due = now.saturating_sub(self.sampled_ms) >= SHELL_STAGE_SAMPLE_MS;
        match self.held {
            Some(held) if !ask.sample && !due => {
                snap.uptime_ms = held.uptime_ms;
                snap.boot_ms = held.boot_ms;
                snap.wall_clock_s = held.wall_clock_s;
                snap.frame_us = held.frame_us;
                snap.fps = held.fps;
                snap.process_count = held.process_count;
                snap.input_devices = held.input_devices;
            }
            _ => {
                self.held = Some(fresh);
                self.sampled_ms = now;
            }
        }
        snap.anim_ms = if ask.lively { now.max(1) } else { 0 };

        // A new layout: its parts move there from where they were drawn.
        if let Some(old) = self.shown
            && old != layout
        {
            let from = self.painted.unwrap_or(old);
            self.slide = (ask.lively && shell_layout_slides(&from, &layout)).then_some(Slide {
                from,
                started_ms: now,
            });
            // Its values are shown where they are, as after a full render,
            // and a window's effect has lost the place it was drawn for.
            self.motion = None;
            self.last = None;
            self.fx = None;
        }
        self.shown = Some(layout);
        let mut at = layout;
        if let Some(slide) = self.slide {
            let elapsed = now.saturating_sub(slide.started_ms);
            if elapsed >= super::SHELL_SLIDE_MS {
                self.slide = None;
            } else {
                let permille = (elapsed * 1000 / super::SHELL_SLIDE_MS) as u32;
                at = shell_layout_between(
                    &slide.from,
                    &layout,
                    super::shell_slide_progress(permille),
                );
            }
        }

        if self.fx.is_some_and(|fx| fx.done(now)) {
            self.fx = None;
        }

        // Values that changed since the frame before move to their new
        // state. Neither what the pointer touches nor the motion clock is a
        // value on its way.
        if let Some(last) = self.last {
            let mut rest = snap;
            rest.ui = last.ui;
            rest.anim_ms = last.anim_ms;
            let changed = panels::region_changes(&layout, &last, &rest);
            let regions: [bool; panels::REGION_COUNT] =
                core::array::from_fn(|region| changed[region] && panels::region_animates(region));
            if ask.lively
                && self.slide.is_none()
                && self.fx.is_none()
                && regions.iter().any(|moves| *moves)
            {
                self.motion = Some(Motion {
                    prev: last,
                    started_ms: now,
                    regions,
                });
            }
        }
        self.last = Some(snap);
        let mut step = (None, [false; panels::REGION_COUNT], 1000);
        if let Some(motion) = self.motion {
            let elapsed = now.saturating_sub(motion.started_ms);
            if elapsed >= super::SHELL_MOTION_MS {
                self.motion = None;
            } else {
                step = (
                    Some(motion.prev),
                    motion.regions,
                    (elapsed * 1000 / super::SHELL_MOTION_MS) as u32,
                );
            }
        }
        self.painted = Some(at);

        let until_sample = SHELL_STAGE_SAMPLE_MS
            .saturating_sub(now.saturating_sub(self.sampled_ms))
            .max(1);
        let moving = self.moving();
        let wait_ms = if moving {
            0
        } else if !ask.lively {
            until_sample
        } else {
            let arriving = snap.notices.newest().is_some_and(|notice| {
                now.saturating_sub(notice.at_ms) < super::SHELL_NOTICE_ARRIVE_MS + 200
            });
            let wave = snap.ui.ripple.is_some_and(|press| {
                now.saturating_sub(press.at_ms) < super::SHELL_RIPPLE_MS + 100
            });
            let grip = super::pointer::shell_grip_moving(&snap.ui, now);
            // The parts view's samples move every frame while they play.
            let parts = super::parts::moving_at(&at, &snap);
            if arriving || wave || grip || parts {
                0
            } else {
                SHELL_STAGE_AMBIENT_MS.min(until_sample)
            }
        };
        ShellStageFrameV1 {
            layout: at,
            snapshot: snap,
            previous: step.0,
            regions: step.1,
            permille: step.2,
            fx: self.fx,
            now_ms: now,
            wait_ms,
            moving,
        }
    }
}
