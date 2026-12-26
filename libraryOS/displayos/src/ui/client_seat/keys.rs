//! The keyboard as a client sees it: keys by their number, the modifiers
//! they make, and no key that the desktop keeps for itself. Pure, so host
//! tests include it by path.

pub const MOD_SHIFT: u32 = 1;
pub const MOD_LOCK: u32 = 2;
pub const MOD_CONTROL: u32 = 4;
pub const MOD_ALT: u32 = 8;
pub const MOD_NUM: u32 = 16;
pub const MOD_LOGO: u32 = 64;

const KEY_TAB: u16 = 15;
const KEY_P: u16 = 25;
const KEY_LEFTCTRL: u16 = 29;
const KEY_LEFTSHIFT: u16 = 42;
const KEY_RIGHTSHIFT: u16 = 54;
const KEY_LEFTALT: u16 = 56;
const KEY_CAPSLOCK: u16 = 58;
const KEY_F1: u16 = 59;
const KEY_F9: u16 = 67;
const KEY_F4: u16 = 62;
const KEY_NUMLOCK: u16 = 69;
const KEY_RIGHTCTRL: u16 = 97;
const KEY_RIGHTALT: u16 = 100;
const KEY_LEFTMETA: u16 = 125;
const KEY_RIGHTMETA: u16 = 126;

/// A set of key numbers below 256, the ones a keyboard has.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct KeySet([u64; 4]);

impl KeySet {
    pub const EMPTY: Self = Self([0; 4]);

    pub fn has(&self, code: u16) -> bool {
        code < 256 && self.0[usize::from(code >> 6)] & (1 << (code & 63)) != 0
    }

    fn put(&mut self, code: u16, on: bool) {
        if code < 256 {
            let word = &mut self.0[usize::from(code >> 6)];
            if on {
                *word |= 1 << (code & 63);
            } else {
                *word &= !(1 << (code & 63));
            }
        }
    }

    pub fn codes(&self) -> impl Iterator<Item = u16> + '_ {
        (0u16..256).filter(|code| self.has(*code))
    }
}

/// What one change of a key is to the client that has the keyboard.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Change {
    /// The client is told of the key.
    pub key: bool,
    /// The modifiers are others than before.
    pub modifiers: bool,
}

/// The keys of the seat.
#[derive(Clone, Copy, Debug, Default)]
pub struct Keys {
    down: KeySet,
    /// Keys the desktop took: their release is its own too.
    kept: KeySet,
    /// Keys the client that has the keyboard was told are down.
    told: KeySet,
    locked: u32,
}

impl Keys {
    pub const fn new() -> Self {
        Self {
            down: KeySet::EMPTY,
            kept: KeySet::EMPTY,
            told: KeySet::EMPTY,
            locked: 0,
        }
    }

    /// The modifiers that are held.
    pub fn depressed(&self) -> u32 {
        let any = |codes: [u16; 2], bit: u32| {
            if codes.iter().any(|code| self.down.has(*code)) {
                bit
            } else {
                0
            }
        };
        any([KEY_LEFTSHIFT, KEY_RIGHTSHIFT], MOD_SHIFT)
            | any([KEY_LEFTCTRL, KEY_RIGHTCTRL], MOD_CONTROL)
            | any([KEY_LEFTALT, KEY_RIGHTALT], MOD_ALT)
            | any([KEY_LEFTMETA, KEY_RIGHTMETA], MOD_LOGO)
    }

    /// The modifiers that are locked on.
    pub fn locked(&self) -> u32 {
        self.locked
    }

    /// Whether the desktop keeps this key, with the modifiers held now.
    pub fn desktop_key(&self, code: u16) -> bool {
        let mods = self.depressed();
        let (ctrl, alt) = (mods & MOD_CONTROL != 0, mods & MOD_ALT != 0);
        match code {
            KEY_P => ctrl && !alt,
            KEY_TAB => alt,
            2..=10 => alt,
            KEY_F4 if alt => true,
            KEY_F1..=KEY_F9 => !ctrl && !alt,
            _ => false,
        }
    }

    /// A key went down or up. `focused` says a client has the keyboard. A key
    /// that is already down (the keyboard repeats it) changes nothing: the
    /// client repeats keys itself.
    pub fn change(&mut self, code: u16, down: bool, focused: bool) -> Change {
        if code == 0 || code >= 256 || self.down.has(code) == down {
            return Change::default();
        }
        let before = (self.depressed(), self.locked);
        let keep = down && self.desktop_key(code);
        self.down.put(code, down);
        if down {
            match code {
                KEY_CAPSLOCK => self.locked ^= MOD_LOCK,
                KEY_NUMLOCK => self.locked ^= MOD_NUM,
                _ => {}
            }
        }
        let key = if down {
            self.kept.put(code, keep);
            let tell = focused && !keep;
            self.told.put(code, tell);
            tell
        } else {
            let told = self.told.has(code);
            self.kept.put(code, false);
            self.told.put(code, false);
            told && focused
        };
        Change {
            key,
            modifiers: (self.depressed(), self.locked) != before,
        }
    }

    /// Whether the client that has the keyboard was told that this is down.
    pub fn told(&self, code: u16) -> bool {
        self.told.has(code)
    }

    /// The desktop's composer used the press of this key: no client is told
    /// of it, nor of its release.
    pub fn keep(&mut self, code: u16) {
        self.down.put(code, true);
        self.kept.put(code, true);
        self.told.put(code, false);
    }

    /// Another client gets the keyboard, or none does. Returns the keys it
    /// finds held.
    pub fn enter(&mut self) -> KeySet {
        let mut held = self.down;
        for (word, kept) in held.0.iter_mut().zip(self.kept.0) {
            *word &= !kept;
        }
        self.told = held;
        held
    }

    /// The client that had the keyboard hears of no key any more.
    pub fn leave(&mut self) {
        self.told = KeySet::EMPTY;
    }

    /// Changes were lost: nothing is known to be down.
    pub fn lost(&mut self) {
        let locked = self.locked;
        *self = Self::new();
        self.locked = locked;
    }
}
