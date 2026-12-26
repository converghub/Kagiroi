//! Kana as numbers, and the other ways of writing the same reading:
//! katakana, half-width katakana, wide letters.

extern crate alloc;

use alloc::vec::Vec;

/// What is not a kana inside a reading.
pub(super) const NO_CODE: u8 = 0xFF;
const LONG: u8 = 0x56;

/// The dictionary's number for a kana: hiragana and katakana count the
/// same, and the long mark follows ゖ. `NO_CODE` for anything else.
pub(super) fn code(ch: char) -> u8 {
    match ch {
        'ぁ'..='\u{3096}' => (ch as u32 - 0x3041) as u8,
        'ァ'..='\u{30F6}' => (ch as u32 - 0x30A1) as u8,
        'ー' => LONG,
        _ => NO_CODE,
    }
}

/// The hiragana with this number. ゔ has no cell in the terminal grid, so
/// that one stays katakana, as do the small ゕ and ゖ.
pub(super) fn hiragana_of(code: u8) -> char {
    match code {
        LONG => 'ー',
        0x53..=0x55 => char::from_u32(0x30A1 + u32::from(code)).unwrap_or('？'),
        _ => char::from_u32(0x3041 + u32::from(code)).unwrap_or('？'),
    }
}

pub(super) fn to_hiragana(ch: char) -> char {
    match code(ch) {
        NO_CODE => ch,
        code => hiragana_of(code),
    }
}

pub(super) fn to_katakana(ch: char) -> char {
    match code(ch) {
        NO_CODE | LONG => ch,
        code => char::from_u32(0x30A1 + u32::from(code)).unwrap_or(ch),
    }
}

/// U+30A1.. in half width; a voiced kana takes a second cell for its mark.
const HALF: &str =
    "ｧｱｨｲｩｳｪｴｫｵｶｶﾞｷｷﾞｸｸﾞｹｹﾞｺｺﾞｻｻﾞｼｼﾞｽｽﾞｾｾﾞｿｿﾞﾀﾀﾞﾁﾁﾞｯﾂﾂﾞﾃﾃﾞﾄﾄﾞﾅﾆﾇﾈﾉﾊﾊﾞﾊﾟﾋﾋﾞﾋﾟﾌﾌﾞﾌﾟﾍﾍﾞﾍﾟﾎﾎﾞﾎﾟﾏﾐﾑﾒﾓｬﾔｭﾕｮﾖﾗﾘﾙﾚﾛﾜﾜｲｴｦﾝｳﾞｶｹ";

/// Appends `ch` in half width (kana, marks) or unchanged.
pub(super) fn push_half(out: &mut Vec<char>, ch: char) {
    let code = code(ch);
    if code == NO_CODE {
        out.push(match ch {
            '。' => '｡',
            '、' => '､',
            '「' => '｢',
            '」' => '｣',
            '・' => '･',
            _ => ch,
        });
        return;
    }
    if code == LONG {
        out.push('ｰ');
        return;
    }
    let mut at = 0;
    let mut chars = HALF.chars().peekable();
    while let Some(half) = chars.next() {
        let voiced = chars.next_if(|mark| matches!(mark, 'ﾞ' | 'ﾟ'));
        if at == code {
            out.push(half);
            out.extend(voiced);
            return;
        }
        at += 1;
    }
}

/// A letter, digit or sign in full width; anything else unchanged. The
/// grid has the wide signs of JIS X 0208 only, so the rest stays narrow.
pub(super) fn to_wide(ch: char) -> char {
    match ch {
        ' ' => '　',
        '"' | '\'' | '-' => ch,
        '\\' => '＼',
        '~' => '〜',
        '!'..='}' => char::from_u32(ch as u32 + 0xFEE0).unwrap_or(ch),
        _ => ch,
    }
}
