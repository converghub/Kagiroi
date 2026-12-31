//! Moving and sizing a window from the keyboard: what each key does to the
//! frame while a window is being arranged. Pure, so host tests include it
//! by path; `ui::window_keys` carries the steps out.

use super::geometry::{FrameEdges, Rect, carried_origin, resized_frame};

/// How far one press of an arrow key moves a window or its edge.
pub const STEP: i32 = 16;

/// A key as arranging a window understands it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArrangeKey {
    Left,
    Right,
    Up,
    Down,
    /// Changes between moving and sizing.
    Tab,
    Enter,
    Esc,
    Char(char),
}

/// What the arrow keys do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Move,
    Size,
}

/// A side of the work area a tile goes to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Left,
    Right,
    Top,
    Bottom,
}

/// What a key asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// Show the window at this rectangle.
    Show(Rect),
    /// The tile goes to this side of the work area.
    Put(Side),
    /// The boundary beside the tile moves by this share, in thousandths.
    Share(Side, i16),
    Switched(Mode),
    Tile,
    Minimize,
    Close,
    /// Keep the window as it is shown.
    Keep,
    /// Put the window back where it was.
    Back,
    /// The key means nothing here.
    Nothing,
}

/// One window being arranged.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Arranging {
    pub window: u16,
    pub mode: Mode,
    /// Where the window was when arranging began.
    pub start: Rect,
    /// Where it is shown now.
    pub now: Rect,
}

impl Arranging {
    pub const fn new(window: u16, at: Rect) -> Self {
        Self {
            window,
            mode: Mode::Move,
            start: at,
            now: at,
        }
    }

    /// The outline to show until confirmation. Moving it, or switching
    /// between sizing and moving, does not ask for a new client buffer.
    pub fn client_preview(&self) -> Option<Rect> {
        (self.now.w != self.start.w || self.now.h != self.start.h).then_some(self.now)
    }

    /// What `key` asks for. `tile` says the window is a tile of the work
    /// area now, whose place the panes decide; `bounds` is where a floating
    /// window stays.
    pub fn key(&mut self, key: ArrangeKey, tile: bool, bounds: Rect) -> Step {
        let side = match key {
            ArrangeKey::Left => Some((Side::Left, -STEP, 0)),
            ArrangeKey::Right => Some((Side::Right, STEP, 0)),
            ArrangeKey::Up => Some((Side::Top, 0, -STEP)),
            ArrangeKey::Down => Some((Side::Bottom, 0, STEP)),
            _ => None,
        };
        if let Some((side, dx, dy)) = side {
            return match (tile, self.mode) {
                (true, Mode::Move) => Step::Put(side),
                (true, Mode::Size) => Step::Share(
                    side,
                    if matches!(side, Side::Left | Side::Top) {
                        -50
                    } else {
                        50
                    },
                ),
                (false, Mode::Move) => {
                    let (x, y) = carried_origin(
                        self.now.x + dx,
                        self.now.y + dy,
                        self.now.w,
                        self.now.h,
                        bounds,
                    );
                    self.shown(Rect { x, y, ..self.now })
                }
                (false, Mode::Size) => self.shown(resized_frame(
                    self.now,
                    FrameEdges {
                        right: dx != 0,
                        bottom: dy != 0,
                        ..FrameEdges::default()
                    },
                    dx,
                    dy,
                    bounds,
                )),
            };
        }
        match key {
            ArrangeKey::Tab => {
                self.mode = match self.mode {
                    Mode::Move => Mode::Size,
                    Mode::Size => Mode::Move,
                };
                Step::Switched(self.mode)
            }
            ArrangeKey::Enter => Step::Keep,
            ArrangeKey::Esc => Step::Back,
            ArrangeKey::Char('t' | 'T') => Step::Tile,
            ArrangeKey::Char('m' | 'M') => Step::Minimize,
            ArrangeKey::Char('x' | 'X') => Step::Close,
            _ => Step::Nothing,
        }
    }

    fn shown(&mut self, rect: Rect) -> Step {
        if rect == self.now {
            return Step::Nothing;
        }
        self.now = rect;
        Step::Show(rect)
    }
}
