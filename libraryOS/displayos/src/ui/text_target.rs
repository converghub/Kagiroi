//! What a key does to a text that has a Japanese composer: the same at a
//! terminal's prompt, in the palette's field and in the history search. The
//! composer belongs to the text, so each keeps its own mode and composition.

use crate::drivers::keyboard::KeyEvent;
use crate::ui::ime::{Composer, ImeKey, ImeOutcome};

/// Puts what is composed into the text as it stands.
pub fn finish(composer: &mut Composer, mut insert: impl FnMut(&[char])) {
    if !composer.preedit().is_empty() && composer.key(ImeKey::Enter) == ImeOutcome::Commit {
        insert(composer.committed());
    }
}

/// Whether Japanese goes in after `key`, for a key that switches that; `kana`
/// says whether it does now.
pub fn switched(key: &KeyEvent, kana: bool, composing: bool) -> Option<bool> {
    match key {
        KeyEvent::ImeToggle => Some(!kana),
        KeyEvent::ImeOn => Some(true),
        KeyEvent::ImeOff => Some(false),
        // Without a composition to act on, the conversion keys switch like
        // Kana and Eisu: some hosts send those two as these.
        KeyEvent::ImeConvert if !composing => Some(true),
        KeyEvent::ImeNonConvert if !composing => Some(false),
        _ => None,
    }
}

/// Gives `key` to the composer of the text that has the keyboard. `insert`
/// gets what is committed, to be put in at the caret. True when the composer
/// used the key and the text does nothing more for it. `shift` is held: with
/// it the arrows move the end of the phrase that is converted.
pub fn feed(
    composer: &mut Composer,
    key: &KeyEvent,
    shift: bool,
    mut insert: impl FnMut(&[char]),
) -> bool {
    let composing = !composer.preedit().is_empty();
    if let Some(on) = switched(key, composer.enabled(), composing) {
        if !on {
            // What is composed stays: the switch takes no text back.
            finish(composer, insert);
        }
        if composer.enabled() != on {
            composer.set_enabled(on);
        }
        return true;
    }
    if !composer.enabled() {
        return false;
    }
    let choosing = composer.candidates().is_some();
    let ime = match key {
        KeyEvent::Char(' ') => ImeKey::Space,
        KeyEvent::Char(ch @ '1'..='9') if choosing => ImeKey::Digit(*ch as u8 - b'0'),
        KeyEvent::Char(ch) => ImeKey::Char(*ch),
        KeyEvent::Enter => ImeKey::Enter,
        KeyEvent::Esc => ImeKey::Escape,
        KeyEvent::Backspace => ImeKey::Backspace,
        KeyEvent::Left if choosing && shift => ImeKey::Shrink,
        KeyEvent::Right if choosing && shift => ImeKey::Extend,
        KeyEvent::Left => ImeKey::Left,
        KeyEvent::Right => ImeKey::Right,
        KeyEvent::Up => ImeKey::Up,
        KeyEvent::Down => ImeKey::Down,
        KeyEvent::Tab if choosing => ImeKey::Down,
        KeyEvent::ImeConvert => ImeKey::Convert,
        KeyEvent::ImeNonConvert => ImeKey::Katakana,
        KeyEvent::F7 if composing => ImeKey::Katakana,
        // Keys of the desktop, keys that only look around and keys without a
        // meaning leave what is composed where it is.
        KeyEvent::AltTab
        | KeyEvent::AltShiftTab
        | KeyEvent::AltDigit(_)
        | KeyEvent::AltF4
        | KeyEvent::PrintScreen { .. }
        | KeyEvent::CtrlP
        | KeyEvent::CtrlF5
        | KeyEvent::PageUp
        | KeyEvent::PageDown
        | KeyEvent::F1
        | KeyEvent::F2
        | KeyEvent::F3
        | KeyEvent::F4
        | KeyEvent::F5
        | KeyEvent::F6
        | KeyEvent::F7
        | KeyEvent::F8
        | KeyEvent::F9
        | KeyEvent::Unknown
        | KeyEvent::Chord { .. }
        | KeyEvent::FnKey(_)
        | KeyEvent::Insert => return false,
        // An editing key acts on the text with the composition in it.
        _ => {
            finish(composer, insert);
            return false;
        }
    };
    match composer.key(ime) {
        ImeOutcome::Commit => {
            insert(composer.committed());
            true
        }
        ImeOutcome::Changed => true,
        ImeOutcome::Ignored => {
            // A character the composition does not take stands behind it.
            if matches!(key, KeyEvent::Char(_)) {
                finish(composer, insert);
            }
            false
        }
    }
}
