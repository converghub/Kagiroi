use crate::shell_utils::contains_chars;
use heapless::Vec;

pub fn hist_find_rev<'a>(
    history: &'a Vec<Vec<char, 256>, { crate::HIST_MAX }>,
    query: &Vec<char, 64>,
) -> Option<&'a Vec<char, 256>> {
    if query.is_empty() {
        return history.last();
    }
    history.iter().rev().find(|ent| contains_chars(ent, query))
}

/// The match `back` places before the newest one.
pub fn hist_find_back<'a>(
    history: &'a Vec<Vec<char, 256>, { crate::HIST_MAX }>,
    query: &Vec<char, 64>,
    back: usize,
) -> Option<&'a Vec<char, 256>> {
    history
        .iter()
        .rev()
        .filter(|ent| contains_chars(ent, query))
        .nth(back)
}
