//! ANSI escape sequences in the terminal's output. SGR picks the colors of
//! what follows: the sixteen ANSI colors, one of xterm's 256 (`38;5;n`) or a
//! color of its own (24-bit, `38;2;r;g;b`), each also written with colons.
//! Every other escape sequence is taken out of the text, as the terminal
//! does not act on them. Colors are fitted to the terminal's ground and ink,
//! so they stay readable on a light ground too. Pure, so host tests include
//! it by path.

/// The colors a cell was written in. Each of the foreground and the ground
/// is the terminal's own (`None`) or one of xterm's 256 colors: 0..=7 the
/// standard ANSI colors, 8..=15 the bright ones, 16..=231 a 6x6x6 cube and
/// 232..=255 grays. A color of its own is kept as the nearest of the cube
/// and the grays (`nearest`): a cell has room for an index, not for 24 bits
/// (`lines::Cell`). Bold shows as a stronger ink, and turns a standard color
/// into its bright one.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct Pen {
    /// `BOLD`, and `FG` or `BG` for a color that is not the terminal's own.
    flags: u8,
    /// The foreground's color while `FG` is set, else 0.
    fg: u8,
    /// The ground's color while `BG` is set, else 0.
    bg: u8,
}

const BOLD: u8 = 0x01;
const FG: u8 = 0x02;
const BG: u8 = 0x04;
/// SGR 4: a line of the ink under the text.
const UNDERLINE: u8 = 0x08;
/// SGR 7: ink and ground change places.
const REVERSE: u8 = 0x10;
/// SGR 9: a line of the ink through the middle.
const STRIKE: u8 = 0x20;
/// SGR 2: a fainter ink.
const DIM: u8 = 0x40;

impl Pen {
    pub const PLAIN: Self = Self {
        flags: 0,
        fg: 0,
        bg: 0,
    };
    /// The bits of the first byte of `to_bytes` the pen uses; a cell keeps
    /// what is its own in the others.
    pub const FLAGS: u8 = BOLD | FG | BG | UNDERLINE | REVERSE | STRIKE | DIM;

    /// The foreground's color; `None` is the terminal's ink.
    pub const fn fg(self) -> Option<u8> {
        if self.flags & FG != 0 {
            Some(self.fg)
        } else {
            None
        }
    }

    /// The ground's color; `None` is the terminal's ground.
    pub const fn bg(self) -> Option<u8> {
        if self.flags & BG != 0 {
            Some(self.bg)
        } else {
            None
        }
    }

    pub const fn bold(self) -> bool {
        self.flags & BOLD != 0
    }

    pub const fn underline(self) -> bool {
        self.flags & UNDERLINE != 0
    }

    pub const fn reverse(self) -> bool {
        self.flags & REVERSE != 0
    }

    pub const fn strike(self) -> bool {
        self.flags & STRIKE != 0
    }

    pub const fn dim(self) -> bool {
        self.flags & DIM != 0
    }

    /// The pen a cell erased in this one takes: its ground only, as xterm
    /// erases (background color erase).
    pub const fn ground_only(self) -> Self {
        Self::PLAIN.with_bg(self.bg())
    }

    /// Flags, foreground and ground: the pen as a cell keeps it.
    pub const fn to_bytes(self) -> [u8; 3] {
        [self.flags, self.fg, self.bg]
    }

    /// The pen `to_bytes` gave; flag bits outside `FLAGS` are not the pen's.
    pub const fn from_bytes([flags, fg, bg]: [u8; 3]) -> Self {
        let pen = Self::PLAIN
            .with_fg(if flags & FG != 0 { Some(fg) } else { None })
            .with_bg(if flags & BG != 0 { Some(bg) } else { None });
        Self {
            flags: pen.flags | (flags & (BOLD | UNDERLINE | REVERSE | STRIKE | DIM)),
            ..pen
        }
    }

    const fn with_flag(self, flag: u8, on: bool) -> Self {
        Self {
            flags: if on {
                self.flags | flag
            } else {
                self.flags & !flag
            },
            ..self
        }
    }

    const fn with_fg(self, color: Option<u8>) -> Self {
        match color {
            Some(color) => Self {
                flags: self.flags | FG,
                fg: color,
                ..self
            },
            None => Self {
                flags: self.flags & !FG,
                fg: 0,
                ..self
            },
        }
    }

    const fn with_bg(self, color: Option<u8>) -> Self {
        match color {
            Some(color) => Self {
                flags: self.flags | BG,
                bg: color,
                ..self
            },
            None => Self {
                flags: self.flags & !BG,
                bg: 0,
                ..self
            },
        }
    }

    const fn with_bold(self, bold: bool) -> Self {
        Self {
            flags: if bold {
                self.flags | BOLD
            } else {
                self.flags & !BOLD
            },
            ..self
        }
    }
}

/// As the colors it picks, so that `ansi check` names them.
impl core::fmt::Debug for Pen {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Pen")
            .field("fg", &self.fg())
            .field("bg", &self.bg())
            .field("bold", &self.bold())
            .field("underline", &self.underline())
            .field("reverse", &self.reverse())
            .field("strike", &self.strike())
            .field("dim", &self.dim())
            .finish()
    }
}

/// Parameters kept of one sequence; more are dropped.
const MAX_PARAMS: usize = 16;
const _: () = assert!(MAX_PARAMS <= u16::BITS as usize);
/// Bytes of an operating system command (a window title, say) taken out
/// before the terminal gives up on its end and shows text again.
const MAX_OSC: usize = 512;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Text,
    /// After ESC.
    Escape,
    /// After ESC and an intermediate byte, before the final one.
    EscapeIntermediate,
    /// After ESC [.
    Csi,
    /// After ESC ], until BEL or ESC \.
    Osc(usize),
    /// ESC inside an operating system command.
    OscEscape,
}

/// Reads escape sequences out of output, byte by byte, across writes.
pub struct Sgr {
    state: State,
    params: [u16; MAX_PARAMS],
    /// Bit `i`: parameter `i` came after a colon, a part of the parameter
    /// before it (`38:2::r:g:b`) and not a code of its own.
    parts: u16,
    /// Index of the parameter being read; `MAX_PARAMS` once they overflow.
    param: usize,
    /// A private marker or an intermediate byte: not an SGR sequence.
    other: bool,
    /// The colors output writes in now.
    pub pen: Pen,
    /// A move or erase within the cursor's row that the lines act on
    /// (`take_action`): its final byte and first parameter.
    action: Option<(u8, u16)>,
}

impl Sgr {
    pub const fn new() -> Self {
        Self {
            state: State::Text,
            params: [0; MAX_PARAMS],
            parts: 0,
            param: 0,
            other: false,
            pen: Pen::PLAIN,
            action: None,
        }
    }

    /// The move or erase within the cursor's row the sequence just read
    /// asks for, once: CHA (`G`, also `` ` ``), CUF (`C`), CUB (`D`), EL
    /// (`K`) or ECH (`X`), with its first parameter (0 when not given).
    /// The lines act on these and leave every other sequence out.
    pub fn take_action(&mut self) -> Option<(u8, u16)> {
        self.action.take()
    }

    /// Takes `byte` when it belongs to an escape sequence and returns true.
    /// False means the byte is text, or a control the terminal acts on; a
    /// control or a non-ASCII byte also ends a sequence left unfinished.
    pub fn take(&mut self, byte: u8) -> bool {
        match self.state {
            State::Text => {
                if byte == 0x1B {
                    self.state = State::Escape;
                    return true;
                }
                false
            }
            State::Escape => match byte {
                b'[' => {
                    self.state = State::Csi;
                    self.params = [0; MAX_PARAMS];
                    self.parts = 0;
                    self.param = 0;
                    self.other = false;
                    true
                }
                b']' => {
                    self.state = State::Osc(0);
                    true
                }
                0x1B => true,
                0x20..=0x2F => {
                    self.state = State::EscapeIntermediate;
                    true
                }
                0x30..=0x7E => {
                    self.state = State::Text;
                    true
                }
                _ => {
                    self.state = State::Text;
                    false
                }
            },
            State::EscapeIntermediate => match byte {
                0x20..=0x2F => true,
                0x30..=0x7E => {
                    self.state = State::Text;
                    true
                }
                _ => {
                    self.state = State::Text;
                    false
                }
            },
            State::Csi => match byte {
                b'0'..=b'9' => {
                    if let Some(value) = self.params.get_mut(self.param) {
                        *value = value
                            .saturating_mul(10)
                            .saturating_add(u16::from(byte - b'0'));
                    }
                    true
                }
                b';' | b':' => {
                    self.param = (self.param + 1).min(MAX_PARAMS);
                    if byte == b':' && self.param < MAX_PARAMS {
                        self.parts |= 1 << self.param;
                    }
                    true
                }
                0x3C..=0x3F | 0x20..=0x2F => {
                    self.other = true;
                    true
                }
                0x40..=0x7E => {
                    if byte == b'm' && !self.other {
                        self.apply();
                    } else if !self.other && matches!(byte, b'G' | b'`' | b'C' | b'D' | b'K' | b'X')
                    {
                        self.action = Some((byte, self.params[0]));
                    }
                    self.state = State::Text;
                    true
                }
                0x1B => {
                    self.state = State::Escape;
                    true
                }
                _ => {
                    self.state = State::Text;
                    false
                }
            },
            State::Osc(len) => match byte {
                0x07 => {
                    self.state = State::Text;
                    true
                }
                0x1B => {
                    self.state = State::OscEscape;
                    true
                }
                b'\n' => {
                    self.state = State::Text;
                    false
                }
                _ if len >= MAX_OSC => {
                    self.state = State::Text;
                    false
                }
                _ => {
                    self.state = State::Osc(len + 1);
                    true
                }
            },
            State::OscEscape => {
                if byte == b'\\' {
                    self.state = State::Text;
                    true
                } else {
                    // A new sequence starts here.
                    self.state = State::Escape;
                    self.take(byte)
                }
            }
        }
    }

    fn apply(&mut self) {
        let count = (self.param + 1).min(MAX_PARAMS);
        self.pen = sgr(self.pen, Faces::NONE, &self.params[..count], self.parts).0;
    }
}

/// What SGR sets besides the pen: faces a cell of the lines has no room
/// for, which the screen of a program that draws keeps (`screen`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Faces(u8);

impl Faces {
    pub const NONE: Self = Self(0);
    /// SGR 3: slanted. Kept and not drawn: the faces have no slanted one.
    pub const ITALIC: u8 = 0x01;
    /// SGR 5 and 6: blinking. Kept and drawn steady.
    pub const BLINK: u8 = 0x02;
    /// SGR 8: hidden, drawn in the ground's color.
    pub const CONCEAL: u8 = 0x04;

    pub const fn has(self, face: u8) -> bool {
        self.0 & face != 0
    }

    pub const fn bits(self) -> u8 {
        self.0
    }

    pub const fn from_bits(bits: u8) -> Self {
        Self(bits & (Self::ITALIC | Self::BLINK | Self::CONCEAL))
    }

    const fn with(self, face: u8, on: bool) -> Self {
        Self(if on { self.0 | face } else { self.0 & !face })
    }
}

/// The pen and faces after SGR with `params` (an empty list resets, as
/// `ESC[m` does); bit `i` of `parts` marks a parameter that follows a
/// colon, a part of the code before it.
pub fn sgr(pen: Pen, faces: Faces, params: &[u16], parts: u16) -> (Pen, Faces) {
    if params.is_empty() {
        return (Pen::PLAIN, Faces::NONE);
    }
    let count = params.len().min(u16::BITS as usize);
    let mut pen = pen;
    let mut faces = faces;
    let mut i = 0;
    while i < count {
        // The parts after a code's colons are its own.
        let mut next = i + 1;
        while next < count && parts & (1 << next) != 0 {
            next += 1;
        }
        match params[i] {
            0 => {
                pen = Pen::PLAIN;
                faces = Faces::NONE;
            }
            3 => faces = faces.with(Faces::ITALIC, true),
            23 => faces = faces.with(Faces::ITALIC, false),
            5 | 6 => faces = faces.with(Faces::BLINK, true),
            25 => faces = faces.with(Faces::BLINK, false),
            8 => faces = faces.with(Faces::CONCEAL, true),
            28 => faces = faces.with(Faces::CONCEAL, false),
            _ => {}
        }
        match params[i] {
            0 => pen = Pen::PLAIN,
            1 => pen = pen.with_bold(true),
            2 => pen = pen.with_flag(DIM, true),
            22 => pen = pen.with_bold(false).with_flag(DIM, false),
            // `4:0` is no underline; every other kind (double, curly …)
            // is drawn as the one line.
            4 => {
                let kind = (next > i + 1).then(|| params[i + 1]).unwrap_or(1);
                pen = pen.with_flag(UNDERLINE, kind != 0);
            }
            21 => pen = pen.with_flag(UNDERLINE, true),
            24 => pen = pen.with_flag(UNDERLINE, false),
            7 => pen = pen.with_flag(REVERSE, true),
            27 => pen = pen.with_flag(REVERSE, false),
            9 => pen = pen.with_flag(STRIKE, true),
            29 => pen = pen.with_flag(STRIKE, false),
            // Italic (3, 23), blinking (5, 6, 25) and hidden (8, 28)
            // have no bit left in a cell of 8 bytes: they are the
            // faces (`Faces`).
            p @ 30..=37 => pen = pen.with_fg(Some((p - 30) as u8)),
            39 => pen = pen.with_fg(None),
            p @ 40..=47 => pen = pen.with_bg(Some((p - 40) as u8)),
            49 => pen = pen.with_bg(None),
            p @ 90..=97 => pen = pen.with_fg(Some((p - 82) as u8)),
            p @ 100..=107 => pen = pen.with_bg(Some((p - 92) as u8)),
            // A color of the 256 or of its own, for the ink, the ground
            // or the underline (not drawn, but its values are not codes
            // either). One that cannot be read leaves the color as it is.
            p @ (38 | 48 | 58) => {
                let color = if next > i + 1 {
                    extended(&params[i + 1..next], true).0
                } else {
                    let (color, taken) = extended(&params[i + 1..], false);
                    next += taken;
                    color
                };
                match (p, color) {
                    (38, Some(color)) => pen = pen.with_fg(Some(color)),
                    (48, Some(color)) => pen = pen.with_bg(Some(color)),
                    _ => {}
                }
            }
            _ => {}
        }
        i = next;
    }
    (pen, faces)
}

impl Default for Sgr {
    fn default() -> Self {
        Self::new()
    }
}

/// The color `38`, `48` or `58` picks from the parameters after it: `5;n`,
/// one of the 256, or `2;r;g;b`, a color of its own, kept as the nearest of
/// the cube and the grays. With colons (`parts`) they are the code's own,
/// and `2` may have a color space first (`2::r:g:b` or `2:id:r:g:b`, as
/// ITU T.416 writes it) or not (`2:r:g:b`). Returns the color, `None` for a
/// value missing or past 255, and how many parameters the color takes.
fn extended(rest: &[u16], parts: bool) -> (Option<u8>, usize) {
    let value = |at: usize| rest.get(at).and_then(|v| u8::try_from(*v).ok());
    match rest.first() {
        Some(5) => (value(1), 2),
        Some(2) => {
            let from = if parts && rest.len() >= 5 { 2 } else { 1 };
            let color = match (value(from), value(from + 1), value(from + 2)) {
                (Some(r), Some(g), Some(b)) => Some(nearest([r, g, b])),
                _ => None,
            };
            (color, 4)
        }
        _ => (None, 0),
    }
}

/// The sixteen colors before they are fitted to a ground.
const ANSI: [[u8; 3]; 16] = [
    [0x00, 0x00, 0x00],
    [0xCD, 0x31, 0x31],
    [0x0D, 0xBC, 0x79],
    [0xE5, 0xE5, 0x10],
    [0x24, 0x72, 0xC8],
    [0xBC, 0x3F, 0xBC],
    [0x11, 0xA8, 0xCD],
    [0xE5, 0xE5, 0xE5],
    [0x66, 0x66, 0x66],
    [0xF1, 0x4C, 0x4C],
    [0x23, 0xD1, 0x8B],
    [0xF5, 0xF5, 0x43],
    [0x3B, 0x8E, 0xEA],
    [0xD6, 0x70, 0xD6],
    [0x29, 0xB8, 0xDB],
    [0xFF, 0xFF, 0xFF],
];

/// The six levels of each of red, green and blue in xterm's cube.
const CUBE: [u8; 6] = [0x00, 0x5F, 0x87, 0xAF, 0xD7, 0xFF];

/// The color xterm gives `n` of its 256 before the terminal fits it: the
/// sixteen, then the cube (`16 + 36 r + 6 g + b`), then 24 grays from 8 to
/// 238.
pub fn xterm(n: u8) -> [u8; 3] {
    match n {
        0..=15 => ANSI[usize::from(n)],
        16..=231 => {
            let i = n - 16;
            [
                CUBE[usize::from(i / 36)],
                CUBE[usize::from(i / 6 % 6)],
                CUBE[usize::from(i % 6)],
            ]
        }
        _ => [8 + 10 * (n - 232); 3],
    }
}

/// The nearest of the cube and the grays (16..=255) to a color of its own,
/// matched as tmux does: the nearest cube level of each of red, green and
/// blue, or the gray nearest their mean, whichever is closer. The sixteen
/// are left out, as the terminal fits them to its ground: they would not
/// show the color asked for.
pub fn nearest(rgb: [u8; 3]) -> u8 {
    // Levels 0 and 95 are 95 apart, the rest 40.
    let level = |v: u8| match v {
        0..=47 => 0,
        48..=114 => 1,
        v => (v - 35) / 40,
    };
    let [r, g, b] = rgb.map(level);
    let cube = 16 + 36 * r + 6 * g + b;
    let mean = rgb.iter().map(|v| u16::from(*v)).sum::<u16>() / 3;
    let step = if mean > 238 {
        23
    } else {
        (mean.saturating_sub(3) / 10) as u8
    };
    let gray = 232 + step;
    if distance(xterm(gray), rgb) < distance(xterm(cube), rgb) {
        gray
    } else {
        cube
    }
}

/// Squared distance between two colors.
fn distance(a: [u8; 3], b: [u8; 3]) -> u32 {
    (0..3).map(|i| u32::from(a[i].abs_diff(b[i])).pow(2)).sum()
}

/// How far apart in lightness (0..=255) a color and the ground it is drawn
/// on must be to read.
pub const MIN_CONTRAST: u8 = 80;

/// Lightness, 0..=255, from the usual weights of red, green and blue.
pub fn lightness([r, g, b]: [u8; 3]) -> u8 {
    ((54 * u32::from(r) + 183 * u32::from(g) + 19 * u32::from(b)) >> 8) as u8
}

fn contrast(a: [u8; 3], b: [u8; 3]) -> u8 {
    lightness(a).abs_diff(lightness(b))
}

/// `from` moved by `num / 8` of the way to `to`.
fn toward(from: [u8; 3], to: [u8; 3], num: i32) -> [u8; 3] {
    core::array::from_fn(|i| {
        let (a, b) = (i32::from(from[i]), i32::from(to[i]));
        (a + (b - a) * num / 8) as u8
    })
}

/// `color` moved toward `to`, a quarter of the way at a time, until it
/// keeps `MIN_CONTRAST` to `ground` (at most eight times).
fn reading(mut color: [u8; 3], ground: [u8; 3], to: [u8; 3]) -> [u8; 3] {
    for _ in 0..8 {
        if contrast(color, ground) >= MIN_CONTRAST {
            break;
        }
        color = toward(color, to, 2);
    }
    color
}

/// Black or white, whichever is further from `ground`: at least half the
/// range of lightness away, so an ink moved toward it always reads there.
fn extreme(ground: [u8; 3]) -> [u8; 3] {
    if lightness(ground) >= 128 {
        [0; 3]
    } else {
        [255; 3]
    }
}

/// Colors fitted to a terminal's ground and ink, so that what is written
/// reads on every theme.
///
/// The sixteen are the theme's to show: as ink they keep `MIN_CONTRAST` to
/// the ground, moving toward the ink as far as that takes; as ground they
/// are tints of the ground the ink reads on. The cube, the grays and the
/// colors of their own are what a program asked for: as ink on the
/// terminal's ground they are moved toward the ink as the sixteen are, and
/// as ground they stay as they are. An ink on a ground of its own is moved
/// toward black or white, whichever is further from that ground, until it
/// reads there, unless both are what the program asked for: it chose them
/// together, as the halves of a block that draw a picture do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Palette {
    /// The terminal's ink and ground.
    ink: [u8; 3],
    ground: [u8; 3],
    /// The terminal's ink in bold: further from the ground.
    strong: [u8; 3],
    /// The sixteen as ink on the terminal's ground.
    inks: [[u8; 3]; 16],
    /// The sixteen as grounds the terminal's ink reads on.
    grounds: [[u8; 3]; 16],
}

impl Palette {
    pub fn new(ground: [u8; 3], ink: [u8; 3]) -> Self {
        let inks = ANSI.map(|color| reading(color, ground, ink));
        let grounds = ANSI.map(|color| {
            let mut tint = toward(color, ground, 4);
            for _ in 0..8 {
                if contrast(ink, tint) >= MIN_CONTRAST {
                    break;
                }
                tint = toward(tint, ground, 3);
            }
            tint
        });
        let strong = core::array::from_fn(|i| {
            let (g, k) = (i32::from(ground[i]), i32::from(ink[i]));
            (k + (k - g) / 4).clamp(0, 255) as u8
        });
        Self {
            ink,
            ground,
            strong,
            inks,
            grounds,
        }
    }

    /// Ink and ground of a cell written with `pen`.
    pub fn colors(&self, pen: Pen) -> ([u8; 3], [u8; 3]) {
        // The cube, the grays and colors of their own: as the program asked.
        let asked = |color: Option<u8>| color.is_some_and(|n| n >= 16);
        let ground = match pen.bg() {
            None => self.ground,
            Some(n @ 0..=15) => self.grounds[usize::from(n)],
            Some(n) => xterm(n),
        };
        let ink = match (pen.fg(), pen.bold()) {
            (None, false) => self.ink,
            (None, true) => self.strong,
            (Some(n @ 0..=7), true) => self.inks[usize::from(n) + 8],
            (Some(n @ 0..=15), _) => self.inks[usize::from(n)],
            (Some(n), _) => xterm(n),
        };
        let ink = match pen.bg() {
            None if asked(pen.fg()) => reading(ink, ground, self.ink),
            // The theme's colors read on the theme's ground already.
            None => ink,
            Some(_) if asked(pen.fg()) && asked(pen.bg()) => ink,
            Some(_) => reading(ink, ground, extreme(ground)),
        };
        // Faint: halfway to the ground it stands on.
        let ink = if pen.dim() {
            [0, 1, 2].map(|at| ((u16::from(ink[at]) + u16::from(ground[at])) / 2) as u8)
        } else {
            ink
        };
        if pen.reverse() {
            (ground, ink)
        } else {
            (ink, ground)
        }
    }
}
