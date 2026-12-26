//! Whose the pointer is among the clients' surfaces: enter before anything
//! else, the surface a button went down on until the last one is released,
//! and leave when it goes elsewhere. Pure, so host tests include it by path.

/// The buttons of a mouse, as the input device numbers them.
pub const BTN_LEFT: u16 = 0x110;
pub const BTN_RIGHT: u16 = 0x111;
pub const BTN_MIDDLE: u16 = 0x112;

/// A surface of a client.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Surface {
    pub client: u32,
    pub id: u32,
}

/// What the pointer is told to its surface.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    Enter(Surface, i32, i32),
    Leave(Surface),
    Motion(Surface, i32, i32),
    Button(Surface, u16, bool),
    /// Notches of the wheel, up is positive.
    Wheel(Surface, i32),
}

const fn bit(button: u16) -> u8 {
    match button {
        BTN_LEFT => 1,
        BTN_RIGHT => 2,
        BTN_MIDDLE => 4,
        _ => 0,
    }
}

/// The pointer of the seat.
#[derive(Clone, Copy, Debug, Default)]
pub struct Pointer {
    focus: Option<Surface>,
    at: (i32, i32),
    held: u8,
}

impl Pointer {
    pub const fn new() -> Self {
        Self {
            focus: None,
            at: (0, 0),
            held: 0,
        }
    }

    /// The surface the pointer is on, or is held by.
    pub fn focus(&self) -> Option<Surface> {
        self.focus
    }

    /// True while a button that went down on the focus is down.
    pub fn held(&self) -> bool {
        self.held != 0
    }

    fn go(&mut self, to: Option<(Surface, i32, i32)>, emit: &mut impl FnMut(Event)) {
        if self.focus != to.map(|t| t.0) {
            if let Some(old) = self.focus.take() {
                emit(Event::Leave(old));
            }
            if let Some((surface, x, y)) = to {
                emit(Event::Enter(surface, x, y));
                self.focus = Some(surface);
                self.at = (x, y);
            }
        } else if let Some((surface, x, y)) = to
            && self.at != (x, y)
        {
            emit(Event::Motion(surface, x, y));
            self.at = (x, y);
        }
    }

    /// The pointer lies on `under` now. While a button is held it belongs to
    /// the surface it was pressed on, and `own` says where it is there.
    pub fn moved(
        &mut self,
        under: Option<(Surface, i32, i32)>,
        own: Option<(i32, i32)>,
        emit: &mut impl FnMut(Event),
    ) {
        let to = match (self.held(), self.focus, own) {
            (true, Some(focus), Some((x, y))) => Some((focus, x, y)),
            (true, Some(focus), None) => Some((focus, self.at.0, self.at.1)),
            _ => under,
        };
        self.go(to, emit);
    }

    /// A button went down or up while the pointer was on `under`. Returns the
    /// surface it was told to.
    pub fn button(
        &mut self,
        button: u16,
        down: bool,
        under: Option<(Surface, i32, i32)>,
        own: Option<(i32, i32)>,
        emit: &mut impl FnMut(Event),
    ) -> Option<Surface> {
        let mask = bit(button);
        if mask == 0 {
            return None;
        }
        self.moved(under, own, emit);
        let focus = self.focus?;
        if down {
            if self.held & mask != 0 {
                return None;
            }
            self.held |= mask;
            emit(Event::Button(focus, button, true));
            return Some(focus);
        }
        if self.held & mask == 0 {
            // It went down where no client saw it.
            return None;
        }
        self.held &= !mask;
        emit(Event::Button(focus, button, false));
        if self.held == 0 {
            // The hold ended: the pointer is where it is.
            self.go(under, emit);
        }
        Some(focus)
    }

    pub fn wheel(
        &mut self,
        ticks: i32,
        under: Option<(Surface, i32, i32)>,
        own: Option<(i32, i32)>,
        emit: &mut impl FnMut(Event),
    ) {
        self.moved(under, own, emit);
        if let Some(focus) = self.focus
            && ticks != 0
        {
            emit(Event::Wheel(focus, ticks));
        }
    }

    /// The window manager takes the pointer over (it carries the window): the
    /// client hears that it left, and no release.
    pub fn taken(&mut self, emit: &mut impl FnMut(Event)) {
        self.held = 0;
        self.go(None, emit);
    }

    /// Edges were lost: every button held is released where it was pressed,
    /// so that no client is left dragging.
    pub fn lost(&mut self, emit: &mut impl FnMut(Event)) {
        let held = core::mem::take(&mut self.held);
        if let Some(focus) = self.focus {
            for button in [BTN_LEFT, BTN_RIGHT, BTN_MIDDLE] {
                if held & bit(button) != 0 {
                    emit(Event::Button(focus, button, false));
                }
            }
        }
    }

    /// Surfaces that are gone are told nothing any more.
    pub fn retain(&mut self, alive: impl Fn(Surface) -> bool) {
        if self.focus.is_some_and(|f| !alive(f)) {
            self.focus = None;
            self.held = 0;
        }
    }
}
