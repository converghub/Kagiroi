//! A client's text field as its `zwp_text_input_v3` says it: whether there is
//! one, what goes into it, and where its caret is. What a client asks for
//! holds from its next `commit` on, and every `commit` is counted: `done`
//! names that number, by which the client knows whether the answer is to what
//! it said last. Pure, so host tests include it by path.

const HINT_HIDDEN_TEXT: u32 = 0x40;
const HINT_SENSITIVE_DATA: u32 = 0x80;
const PURPOSE_PASSWORD: u32 = 8;
const PURPOSE_PIN: u32 = 9;

/// No screen is this large: a caret that is said to be farther off is taken
/// for this far.
const FAR: i32 = 1 << 20;

/// A rectangle as x, y, width and height.
pub type Area = [i32; 4];

/// What a client says of the field that takes the text.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Field {
    hint: u32,
    purpose: u32,
    /// The caret on the client's surface, once it was told.
    pub caret: Option<Area>,
}

impl Field {
    /// Nothing is composed here, so that no list shows what is typed and no
    /// choice is remembered.
    pub fn secret(&self) -> bool {
        self.hint & (HINT_HIDDEN_TEXT | HINT_SENSITIVE_DATA) != 0
            || matches!(self.purpose, PURPOSE_PASSWORD | PURPOSE_PIN)
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct TextInput {
    /// The surface it was told has the keyboard.
    surface: Option<u32>,
    commits: u32,
    field: Option<Field>,
    /// What the next commit makes of `field`.
    pending: Option<Field>,
    /// `enable` or `disable` came since the last commit.
    switched: bool,
    /// The commits there were when the field became another one or none.
    left_at: Option<u32>,
}

impl TextInput {
    pub fn surface(&self) -> Option<u32> {
        self.surface
    }

    pub fn field(&self) -> Option<Field> {
        self.field
    }

    pub fn commits(&self) -> u32 {
        self.commits
    }

    /// The keyboard goes to `surface`, or away from the client. The field and
    /// all that was said of it are gone with that; the count stays.
    pub fn focus(&mut self, surface: Option<u32>) {
        *self = Self {
            surface,
            commits: self.commits,
            ..Self::default()
        };
    }

    /// `enable` and `disable`: either forgets what was said of the field.
    pub fn enable(&mut self, on: bool) {
        self.pending = (on && self.surface.is_some()).then(Field::default);
        self.switched = true;
    }

    pub fn content_type(&mut self, hint: u32, purpose: u32) {
        if let Some(field) = self.pending.as_mut() {
            (field.hint, field.purpose) = (hint, purpose);
        }
    }

    pub fn caret(&mut self, [x, y, w, h]: Area) {
        if let Some(field) = self.pending.as_mut() {
            field.caret = Some([
                x.clamp(-FAR, FAR),
                y.clamp(-FAR, FAR),
                w.clamp(0, FAR),
                h.clamp(0, FAR),
            ]);
        }
    }

    /// `other`: another text input of the client has a field, and there is
    /// only one at a time.
    pub fn commit(&mut self, other: bool) {
        if core::mem::take(&mut self.switched) {
            self.left_at.get_or_insert(self.commits);
            if other {
                self.pending = None;
            }
        }
        self.field = self.pending;
        self.commits = self.commits.wrapping_add(1);
    }

    /// Whether the field is another one than when this was asked last, and
    /// how many commits there were by then.
    pub fn take_left(&mut self) -> Option<u32> {
        self.left_at.take()
    }
}

/// The caret on the screen, for a surface that begins at `origin`: within
/// what is `shown` of its window wherever the client says it is, and at the
/// bottom left of that when it says nothing.
pub fn caret_on_screen(caret: Option<Area>, origin: (i32, i32), shown: Area) -> Area {
    let [left, top, w, h] = shown;
    let (right, bottom) = (left.saturating_add(w.max(0)), top.saturating_add(h.max(0)));
    let Some([x, y, w, h]) = caret else {
        return [left, bottom, 0, 0];
    };
    let (x, y) = (origin.0.saturating_add(x), origin.1.saturating_add(y));
    let (x0, x1) = (x.clamp(left, right), x.saturating_add(w).clamp(left, right));
    let (y0, y1) = (y.clamp(top, bottom), y.saturating_add(h).clamp(top, bottom));
    [x0, y0, x1 - x0, y1 - y0]
}

/// How a composition is sent: the string, and which part of it the keys act
/// on, in bytes. `focused` counts characters.
pub fn preedit(
    text: &[char],
    focused: core::ops::Range<usize>,
) -> (alloc::string::String, i32, i32) {
    let bytes = |to: usize| text.iter().take(to).map(|ch| ch.len_utf8()).sum::<usize>() as i32;
    (
        text.iter().collect(),
        bytes(focused.start),
        bytes(focused.end),
    )
}
