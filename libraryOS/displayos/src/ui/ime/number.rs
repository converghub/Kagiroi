//! Numbers spelled in kana (さんじゅうご) and the ways of writing one.

extern crate alloc;

use alloc::vec::Vec;

use super::kana;

#[derive(Clone, Copy)]
enum Word {
    Digit(u64),
    /// 十, 百, 千: multiplies the digit before it.
    Unit(u64),
    /// 万, 億: multiplies everything before it.
    Myriad(u64),
}

/// A word, and whether it is the short form a counter has to follow (いっ).
static WORDS: &[(&str, Word, bool)] = &[
    ("きゅう", Word::Digit(9), false),
    ("ひゃく", Word::Unit(100), false),
    ("びゃく", Word::Unit(100), false),
    ("ぴゃく", Word::Unit(100), false),
    ("ひゃっ", Word::Unit(100), true),
    ("びゃっ", Word::Unit(100), true),
    ("ぴゃっ", Word::Unit(100), true),
    ("じゅう", Word::Unit(10), false),
    ("じゅっ", Word::Unit(10), true),
    ("じっ", Word::Unit(10), true),
    ("いち", Word::Digit(1), false),
    ("いっ", Word::Digit(1), true),
    ("さん", Word::Digit(3), false),
    ("よん", Word::Digit(4), false),
    ("ろく", Word::Digit(6), false),
    ("ろっ", Word::Digit(6), true),
    ("なな", Word::Digit(7), false),
    ("しち", Word::Digit(7), false),
    ("はち", Word::Digit(8), false),
    ("はっ", Word::Digit(8), true),
    ("ぜろ", Word::Digit(0), false),
    ("れい", Word::Digit(0), false),
    ("せん", Word::Unit(1000), false),
    ("ぜん", Word::Unit(1000), false),
    ("まん", Word::Myriad(10_000), false),
    ("おく", Word::Myriad(100_000_000), false),
    ("ご", Word::Digit(5), false),
    ("に", Word::Digit(2), false),
    ("し", Word::Digit(4), false),
    ("よ", Word::Digit(4), true),
    ("く", Word::Digit(9), false),
];

/// A number read from the start of a reading.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Spoken {
    /// Kana it takes.
    pub len: usize,
    pub value: u64,
    /// Words it is made of.
    pub words: usize,
    /// Only the start of a number with a counter (いっ, よ).
    pub short: bool,
}

/// Every number `codes` starts with, shortest first.
pub(super) fn spoken(codes: &[u8], mut each: impl FnMut(Spoken)) {
    let (mut at, mut words) = (0usize, 0usize);
    let (mut whole, mut section, mut digit) = (0u64, 0u64, None::<u64>);
    let (mut unit_below, mut myriad_below) = (u64::MAX, u64::MAX);
    while let Some((len, word, short)) = word_at(&codes[at..]) {
        match word {
            Word::Digit(value) => {
                // Two digits in a row are no number; 0 stands alone.
                if digit.is_some() || (words > 0 && value == 0) {
                    return;
                }
                digit = Some(value);
            }
            Word::Unit(value) => {
                if value >= unit_below || digit == Some(0) {
                    return;
                }
                section += digit.take().unwrap_or(1) * value;
                unit_below = value;
            }
            Word::Myriad(value) => {
                section += digit.take().unwrap_or(0);
                if section == 0 || value >= myriad_below {
                    return;
                }
                whole += section * value;
                section = 0;
                unit_below = u64::MAX;
                myriad_below = value;
            }
        }
        at += len;
        words += 1;
        each(Spoken {
            len: at,
            value: whole + section + digit.unwrap_or(0),
            words,
            short,
        });
        if short {
            return;
        }
    }
}

fn word_at(codes: &[u8]) -> Option<(usize, Word, bool)> {
    WORDS.iter().find_map(|&(kana, word, short)| {
        let mut len = 0;
        for ch in kana.chars() {
            if codes.get(len) != Some(&kana::code(ch)) {
                return None;
            }
            len += 1;
        }
        Some((len, word, short))
    })
}

/// Appends `value` in ASCII digits.
pub(super) fn push_digits(out: &mut Vec<char>, value: u64) {
    let start = out.len();
    let mut rest = value;
    loop {
        out.push((b'0' + (rest % 10) as u8) as char);
        rest /= 10;
        if rest == 0 {
            break;
        }
    }
    out[start..].reverse();
}

/// Appends `value` as people write an amount: digits, and 万 or 億 where
/// the rest is zeroes (3万, 25億).
pub(super) fn push_amount(out: &mut Vec<char>, value: u64) {
    for (size, name) in [(100_000_000, '億'), (10_000, '万')] {
        if value > 0 && value.is_multiple_of(size) {
            push_digits(out, value / size);
            out.push(name);
            return;
        }
    }
    push_digits(out, value);
}

/// Appends `value` in kanji, with its units (三百五).
pub(super) fn push_kanji(out: &mut Vec<char>, value: u64) {
    const DIGITS: [char; 10] = ['〇', '一', '二', '三', '四', '五', '六', '七', '八', '九'];
    if value == 0 {
        out.push(DIGITS[0]);
        return;
    }
    for (size, name) in [
        (1_000_000_000_000u64, '兆'),
        (100_000_000, '億'),
        (10_000, '万'),
        (1, '\0'),
    ] {
        let mut section = value / size % 10_000;
        if section == 0 {
            continue;
        }
        for (unit, name) in [(1000, '千'), (100, '百'), (10, '十')] {
            match section / unit {
                0 => {}
                1 => out.push(name),
                count => out.extend([DIGITS[count as usize % 10], name]),
            }
            section %= unit;
        }
        if section > 0 {
            out.push(DIGITS[section as usize % 10]);
        }
        if name != '\0' {
            out.push(name);
        }
    }
}
