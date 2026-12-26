//! Letters to kana. One key at a time: what is typed stays in `Pending`
//! until it is a whole syllable, and a sequence that can no longer become
//! one gives its letters back unchanged rather than swallowing them.
//!
//! The table takes Hepburn and Kunrei spellings side by side. Everything it
//! can give is drawable by the terminal grid (`ui/text/japanese.rs`), so the
//! wave dash is U+301C and the `v` row is katakana: U+FF5E and U+3094 are
//! blank cells there.

/// Letters a syllable takes at most (`xtsu`).
pub(super) const SPELLING: usize = 4;

/// One kana or mark, and the letters that gave it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) struct Unit {
    pub ch: char,
    letters: [u8; SPELLING],
    len: u8,
    follows: bool,
}

impl Unit {
    /// A character that was not typed in letters.
    pub const fn of(ch: char) -> Self {
        Self {
            ch,
            letters: [0; SPELLING],
            len: 0,
            follows: false,
        }
    }

    /// The small kana of a syllable: the unit before it has the letters.
    pub const fn following(ch: char) -> Self {
        Self {
            follows: true,
            ..Self::of(ch)
        }
    }

    pub fn spelled(ch: char, letters: &str) -> Self {
        let mut unit = Self::of(ch);
        for (slot, byte) in unit.letters.iter_mut().zip(letters.bytes()) {
            *slot = byte;
            unit.len += 1;
        }
        unit
    }

    pub const fn follows(&self) -> bool {
        self.follows
    }

    pub const fn was_spelled(&self) -> bool {
        self.follows || self.len > 0
    }

    /// The letters typed for it.
    pub fn letters(&self) -> &str {
        core::str::from_utf8(&self.letters[..usize::from(self.len)]).unwrap_or("")
    }
}

/// Spelling and kana. No row is the start of another one except through
/// `n`, which `Pending` settles itself.
static ROWS: &[(&str, &str)] = &[
    ("a", "あ"),
    ("i", "い"),
    ("u", "う"),
    ("e", "え"),
    ("o", "お"),
    ("ka", "か"),
    ("ki", "き"),
    ("ku", "く"),
    ("ke", "け"),
    ("ko", "こ"),
    ("ca", "か"),
    ("cu", "く"),
    ("co", "こ"),
    ("ci", "し"),
    ("ce", "せ"),
    ("sa", "さ"),
    ("si", "し"),
    ("su", "す"),
    ("se", "せ"),
    ("so", "そ"),
    ("ta", "た"),
    ("ti", "ち"),
    ("tu", "つ"),
    ("te", "て"),
    ("to", "と"),
    ("na", "な"),
    ("ni", "に"),
    ("nu", "ぬ"),
    ("ne", "ね"),
    ("no", "の"),
    ("ha", "は"),
    ("hi", "ひ"),
    ("hu", "ふ"),
    ("he", "へ"),
    ("ho", "ほ"),
    ("ma", "ま"),
    ("mi", "み"),
    ("mu", "む"),
    ("me", "め"),
    ("mo", "も"),
    ("ya", "や"),
    ("yi", "い"),
    ("yu", "ゆ"),
    ("ye", "いぇ"),
    ("yo", "よ"),
    ("ra", "ら"),
    ("ri", "り"),
    ("ru", "る"),
    ("re", "れ"),
    ("ro", "ろ"),
    ("wa", "わ"),
    ("wi", "うぃ"),
    ("wu", "う"),
    ("we", "うぇ"),
    ("wo", "を"),
    ("wha", "うぁ"),
    ("whi", "うぃ"),
    ("whu", "う"),
    ("whe", "うぇ"),
    ("who", "うぉ"),
    ("wyi", "ゐ"),
    ("wye", "ゑ"),
    ("ga", "が"),
    ("gi", "ぎ"),
    ("gu", "ぐ"),
    ("ge", "げ"),
    ("go", "ご"),
    ("za", "ざ"),
    ("zi", "じ"),
    ("zu", "ず"),
    ("ze", "ぜ"),
    ("zo", "ぞ"),
    ("ja", "じゃ"),
    ("ji", "じ"),
    ("ju", "じゅ"),
    ("je", "じぇ"),
    ("jo", "じょ"),
    ("da", "だ"),
    ("di", "ぢ"),
    ("du", "づ"),
    ("de", "で"),
    ("do", "ど"),
    ("ba", "ば"),
    ("bi", "び"),
    ("bu", "ぶ"),
    ("be", "べ"),
    ("bo", "ぼ"),
    ("pa", "ぱ"),
    ("pi", "ぴ"),
    ("pu", "ぷ"),
    ("pe", "ぺ"),
    ("po", "ぽ"),
    ("fa", "ふぁ"),
    ("fi", "ふぃ"),
    ("fu", "ふ"),
    ("fe", "ふぇ"),
    ("fo", "ふぉ"),
    ("va", "ヴァ"),
    ("vi", "ヴィ"),
    ("vu", "ヴ"),
    ("ve", "ヴェ"),
    ("vo", "ヴォ"),
    ("qa", "くぁ"),
    ("qi", "くぃ"),
    ("qu", "く"),
    ("qe", "くぇ"),
    ("qo", "くぉ"),
    ("kya", "きゃ"),
    ("kyi", "きぃ"),
    ("kyu", "きゅ"),
    ("kye", "きぇ"),
    ("kyo", "きょ"),
    ("kwa", "くぁ"),
    ("kwi", "くぃ"),
    ("kwe", "くぇ"),
    ("kwo", "くぉ"),
    ("sya", "しゃ"),
    ("syi", "しぃ"),
    ("syu", "しゅ"),
    ("sye", "しぇ"),
    ("syo", "しょ"),
    ("sha", "しゃ"),
    ("shi", "し"),
    ("shu", "しゅ"),
    ("she", "しぇ"),
    ("sho", "しょ"),
    ("swa", "すぁ"),
    ("swi", "すぃ"),
    ("swe", "すぇ"),
    ("swo", "すぉ"),
    ("tya", "ちゃ"),
    ("tyi", "ちぃ"),
    ("tyu", "ちゅ"),
    ("tye", "ちぇ"),
    ("tyo", "ちょ"),
    ("cha", "ちゃ"),
    ("chi", "ち"),
    ("chu", "ちゅ"),
    ("che", "ちぇ"),
    ("cho", "ちょ"),
    ("cya", "ちゃ"),
    ("cyi", "ちぃ"),
    ("cyu", "ちゅ"),
    ("cye", "ちぇ"),
    ("cyo", "ちょ"),
    ("tsa", "つぁ"),
    ("tsi", "つぃ"),
    ("tsu", "つ"),
    ("tse", "つぇ"),
    ("tso", "つぉ"),
    ("tha", "てゃ"),
    ("thi", "てぃ"),
    ("thu", "てゅ"),
    ("the", "てぇ"),
    ("tho", "てょ"),
    ("twa", "とぁ"),
    ("twi", "とぃ"),
    ("twu", "とぅ"),
    ("twe", "とぇ"),
    ("two", "とぉ"),
    ("nya", "にゃ"),
    ("nyi", "にぃ"),
    ("nyu", "にゅ"),
    ("nye", "にぇ"),
    ("nyo", "にょ"),
    ("hya", "ひゃ"),
    ("hyi", "ひぃ"),
    ("hyu", "ひゅ"),
    ("hye", "ひぇ"),
    ("hyo", "ひょ"),
    ("fya", "ふゃ"),
    ("fyi", "ふぃ"),
    ("fyu", "ふゅ"),
    ("fye", "ふぇ"),
    ("fyo", "ふょ"),
    ("mya", "みゃ"),
    ("myi", "みぃ"),
    ("myu", "みゅ"),
    ("mye", "みぇ"),
    ("myo", "みょ"),
    ("rya", "りゃ"),
    ("ryi", "りぃ"),
    ("ryu", "りゅ"),
    ("rye", "りぇ"),
    ("ryo", "りょ"),
    ("gya", "ぎゃ"),
    ("gyi", "ぎぃ"),
    ("gyu", "ぎゅ"),
    ("gye", "ぎぇ"),
    ("gyo", "ぎょ"),
    ("gwa", "ぐぁ"),
    ("gwi", "ぐぃ"),
    ("gwu", "ぐぅ"),
    ("gwe", "ぐぇ"),
    ("gwo", "ぐぉ"),
    ("zya", "じゃ"),
    ("zyi", "じぃ"),
    ("zyu", "じゅ"),
    ("zye", "じぇ"),
    ("zyo", "じょ"),
    ("jya", "じゃ"),
    ("jyi", "じぃ"),
    ("jyu", "じゅ"),
    ("jye", "じぇ"),
    ("jyo", "じょ"),
    ("dya", "ぢゃ"),
    ("dyi", "ぢぃ"),
    ("dyu", "ぢゅ"),
    ("dye", "ぢぇ"),
    ("dyo", "ぢょ"),
    ("dha", "でゃ"),
    ("dhi", "でぃ"),
    ("dhu", "でゅ"),
    ("dhe", "でぇ"),
    ("dho", "でょ"),
    ("dwa", "どぁ"),
    ("dwi", "どぃ"),
    ("dwu", "どぅ"),
    ("dwe", "どぇ"),
    ("dwo", "どぉ"),
    ("bya", "びゃ"),
    ("byi", "びぃ"),
    ("byu", "びゅ"),
    ("bye", "びぇ"),
    ("byo", "びょ"),
    ("pya", "ぴゃ"),
    ("pyi", "ぴぃ"),
    ("pyu", "ぴゅ"),
    ("pye", "ぴぇ"),
    ("pyo", "ぴょ"),
    ("vya", "ヴャ"),
    ("vyu", "ヴュ"),
    ("vyo", "ヴョ"),
    ("xa", "ぁ"),
    ("xi", "ぃ"),
    ("xu", "ぅ"),
    ("xe", "ぇ"),
    ("xo", "ぉ"),
    ("la", "ぁ"),
    ("li", "ぃ"),
    ("lu", "ぅ"),
    ("le", "ぇ"),
    ("lo", "ぉ"),
    ("xya", "ゃ"),
    ("xyi", "ぃ"),
    ("xyu", "ゅ"),
    ("xye", "ぇ"),
    ("xyo", "ょ"),
    ("lya", "ゃ"),
    ("lyi", "ぃ"),
    ("lyu", "ゅ"),
    ("lye", "ぇ"),
    ("lyo", "ょ"),
    ("xwa", "ゎ"),
    ("lwa", "ゎ"),
    ("xka", "ヵ"),
    ("lka", "ヵ"),
    ("xke", "ヶ"),
    ("lke", "ヶ"),
    ("xtu", "っ"),
    ("ltu", "っ"),
    ("xtsu", "っ"),
    ("ltsu", "っ"),
    ("nn", "ん"),
    ("n'", "ん"),
    ("xn", "ん"),
    ("z[", "『"),
    ("z]", "』"),
    ("z/", "・"),
    ("z-", "〜"),
    ("z,", "〃"),
    ("z.", "々"),
];

/// What a mark typed outside a syllable becomes. Marks not listed, and all
/// of them right after a letter or digit, stay as they were typed.
fn mark(ch: char) -> Option<char> {
    Some(match ch {
        ',' => '、',
        '.' => '。',
        '[' => '「',
        ']' => '」',
        '/' => '・',
        '-' => 'ー',
        '~' => '〜',
        '!' => '！',
        '?' => '？',
        '(' => '（',
        ')' => '）',
        ':' => '：',
        ';' => '；',
        _ => return None,
    })
}

/// The letters of a syllable that is not whole yet.
#[derive(Clone, Copy, Debug, Hash)]
pub(super) struct Pending {
    letters: [u8; SPELLING],
    len: u8,
}

/// A key gives at most four units (a doubled consonant that then turns out
/// to be no syllable gives its letters back).
pub(super) type Given = heapless::Vec<Unit, 8>;

impl Pending {
    pub const NONE: Self = Self {
        letters: [0; SPELLING],
        len: 0,
    };

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.letters[..usize::from(self.len)]).unwrap_or("")
    }

    fn drop_first(&mut self) -> u8 {
        let first = self.letters[0];
        self.letters.copy_within(1.., 0);
        self.len -= 1;
        first
    }

    /// Takes back the letter typed last; false when there is none.
    pub fn erase(&mut self) -> bool {
        let had = self.len > 0;
        self.len = self.len.saturating_sub(1);
        had
    }

    /// Takes one key. `before` is the character left of the caret.
    pub fn take(&mut self, ch: char, before: Option<char>) -> Given {
        let mut out = Given::new();
        let lower = ch.is_ascii_lowercase();
        let in_row = !self.is_empty() && self.starts_a_row_with(ch);
        if !lower && !in_row {
            self.finish_into(&mut out);
            let before = out.last().map(|unit| unit.ch).or(before);
            let after_word = before.is_some_and(|c| c.is_ascii_alphanumeric());
            let mut letters = [0u8; 4];
            let typed = ch.encode_utf8(&mut letters);
            // A number or a word in letters keeps its marks: 3-4, 10:30,
            // e-mail. The full stop and the comma after a digit are settled
            // by the next key (`settle_decimal`).
            let keeps = after_word && matches!(ch, '-' | ':' | '/' | '~');
            let given = if keeps { ch } else { mark(ch).unwrap_or(ch) };
            let unit = if ch.is_ascii() {
                Unit::spelled(given, typed)
            } else {
                Unit::of(given)
            };
            let _ = out.push(unit);
            return out;
        }
        if usize::from(self.len) == SPELLING {
            self.finish_into(&mut out);
        }
        self.letters[usize::from(self.len)] = ch as u8;
        self.len += 1;
        loop {
            let typed = self.as_str();
            if let Some(&(letters, kana)) = ROWS.iter().find(|row| row.0 == typed) {
                push_row(&mut out, letters, kana);
                self.len = 0;
                return out;
            }
            if ROWS.iter().any(|row| row.0.starts_with(typed)) || self.len == 0 {
                return out;
            }
            let (first, second) = (self.letters[0], self.letters[1]);
            let single = match (first, second) {
                (b'n', _) => Some('ん'),
                // Older Hepburn writes shimbun, sampo.
                (b'm', b'b' | b'p') => Some('ん'),
                (b't', b'c') => Some('っ'),
                (a, b) if a == b && a.is_ascii_lowercase() && self.len >= 2 => Some('っ'),
                _ => None,
            };
            let letter = self.drop_first();
            let mut bytes = [0u8; 4];
            let letter = (letter as char).encode_utf8(&mut bytes);
            let ch = single.unwrap_or_else(|| letter.chars().next().unwrap_or(' '));
            let _ = out.push(Unit::spelled(ch, letter));
        }
    }

    fn starts_a_row_with(&self, ch: char) -> bool {
        let typed = self.as_str();
        ch.is_ascii()
            && ROWS.iter().any(|row| {
                row.0
                    .strip_prefix(typed)
                    .is_some_and(|rest| rest.starts_with(ch))
            })
    }

    /// Ends the syllable: a lone `n` is ん, other letters stay letters.
    pub fn finish(&mut self) -> Given {
        let mut out = Given::new();
        self.finish_into(&mut out);
        out
    }

    fn finish_into(&mut self, out: &mut Given) {
        if self.as_str() == "n" {
            let _ = out.push(Unit::spelled('ん', "n"));
        } else {
            for byte in self.as_str().bytes() {
                let mut bytes = [0u8; 4];
                let letter = (byte as char).encode_utf8(&mut bytes);
                let _ = out.push(Unit::spelled(byte as char, letter));
            }
        }
        self.len = 0;
    }
}

fn push_row(out: &mut Given, letters: &str, kana: &str) {
    for (at, ch) in kana.chars().enumerate() {
        let _ = out.push(if at == 0 {
            Unit::spelled(ch, letters)
        } else {
            Unit::following(ch)
        });
    }
}

/// A full stop or comma between two digits is the one of the number:
/// `3` `.` `5` is 3.5 although the `.` was shown as 。 until the 5 came.
pub(super) fn settle_decimal(units: &mut [Unit], at: usize) {
    if at < 2 || at >= units.len() {
        return;
    }
    let digits = units[at].ch.is_ascii_digit() && units[at - 2].ch.is_ascii_digit();
    let mark = match units[at - 1].ch {
        '。' => '.',
        '、' => ',',
        _ => return,
    };
    if digits {
        let letters = if mark == '.' { "." } else { "," };
        units[at - 1] = Unit::spelled(mark, letters);
    }
}

/// The spelling of one syllable starting at `kana[0]`, longest first, and
/// how many kana it takes. `None` for a character the table does not give.
pub(super) fn spell(kana: &[char]) -> Option<(&'static str, usize)> {
    for take in [2, 1] {
        let Some(part) = kana.get(..take) else {
            continue;
        };
        // Hepburn, as people read it, wins over the other spellings.
        let mut found: Option<&'static str> = None;
        for row in ROWS {
            if row.0.len() <= 3 && row.1.chars().eq(part.iter().copied()) {
                let better = match found {
                    None => true,
                    Some(old) => hepburn(row.0) && !hepburn(old),
                };
                if better {
                    found = Some(row.0);
                }
            }
        }
        if let Some(letters) = found {
            return Some((letters, take));
        }
    }
    None
}

fn hepburn(letters: &str) -> bool {
    matches!(
        letters,
        "shi"
            | "chi"
            | "tsu"
            | "fu"
            | "ji"
            | "sha"
            | "shu"
            | "sho"
            | "cha"
            | "chu"
            | "cho"
            | "ja"
            | "ju"
            | "jo"
    )
}

/// Every row, for the tests that hold the table to what can be drawn.
#[cfg(test)]
pub(super) fn rows() -> &'static [(&'static str, &'static str)] {
    ROWS
}
