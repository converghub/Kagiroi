//! The `note` and `memo` commands: what a line asks for, and what is
//! printed when it is done. Pure; `dispatch` hands the job to the document
//! store. What follows these words is a person's own text, so the line is
//! kept out of the history, the serial log and the queue of lines that wait
//! (`shell_command_redaction_text`).

use crate::storage::documents::{Index, Job, News, Which};
use alloc::format;
use alloc::string::String;

/// How `note` is used: what stands behind its name, one form a line.
pub(crate) const NOTE_FORMS: &str = "list | note add <name> <text...> | note show <name>
note rename <name> <new name> | note rm <name> | note restore <name>
note purge [yes]   （空白のある名前は \"引用符\" で囲む）
memo [name]        （ノートの窓を開く）";

/// What one line asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum NoteLine {
    Do(Job),
    /// Open the Memo window, with this document.
    Open(Option<String>),
    /// Say how many are in the trash and how they go for good.
    AskPurge,
    Usage,
}

fn blank(ch: char) -> bool {
    matches!(ch, ' ' | '\t')
}

fn word(line: &[char]) -> (&[char], &[char]) {
    let start = line.iter().take_while(|ch| blank(**ch)).count();
    let line = &line[start..];
    let end = line.iter().position(|ch| blank(*ch)).unwrap_or(line.len());
    line.split_at(end)
}

/// A name: one word, or what stands between two quotes.
fn name(line: &[char]) -> (String, &[char]) {
    let start = line.iter().take_while(|ch| blank(**ch)).count();
    let line = &line[start..];
    if let Some((&'"', rest)) = line.split_first()
        && let Some(end) = rest.iter().position(|ch| *ch == '"')
    {
        return (rest[..end].iter().collect(), &rest[end + 1..]);
    }
    let (word, rest) = word(line);
    (word.iter().collect(), rest)
}

fn rest_of(line: &[char]) -> String {
    let text: String = line.iter().collect();
    String::from(text.trim_matches(|ch| blank(ch)))
}

/// What `line` asks for, when it is a `note` or a `memo` command.
pub(crate) fn note_line(line: &[char]) -> Option<NoteLine> {
    let (root, rest) = word(line);
    if root.iter().copied().eq("memo".chars()) {
        let title = match rest_of(rest).as_str() {
            "" => None,
            _ => Some(name(rest).0),
        };
        return Some(NoteLine::Open(title));
    }
    if !root.iter().copied().eq("note".chars()) {
        return None;
    }
    let (verb, rest) = word(rest);
    let verb: String = verb.iter().collect();
    // Where only a name follows, it needs no quotes.
    let whole = || -> Option<Which> {
        let (quoted, after) = name(rest);
        let title = if rest_of(after).is_empty() {
            quoted
        } else {
            rest_of(rest)
        };
        (!title.is_empty()).then_some(Which::Titled(title))
    };
    let job = match verb.as_str() {
        "list" | "ls" => Some(Job::List),
        "show" | "cat" => whole().map(|doc| Job::Read { doc, draft: false }),
        "rm" => whole().map(|doc| Job::Trash { doc }),
        "restore" => whole().map(|doc| Job::Restore { doc }),
        "add" => {
            let (title, rest) = name(rest);
            let line = rest_of(rest);
            (!title.is_empty() && !line.is_empty()).then_some(Job::Add { title, line })
        }
        "rename" => {
            let (from, rest) = name(rest);
            let (to, after) = name(rest);
            let to = if rest_of(after).is_empty() {
                to
            } else {
                rest_of(rest)
            };
            (!from.is_empty() && !to.is_empty()).then_some(Job::Rename {
                doc: Which::Titled(from),
                title: to,
            })
        }
        "purge" if rest_of(rest) == "yes" => Some(Job::Remove { id: None }),
        "purge" if rest_of(rest).is_empty() => return Some(NoteLine::AskPurge),
        _ => None,
    };
    Some(job.map_or(NoteLine::Usage, NoteLine::Do))
}

/// The most of a text that is printed: the terminal takes no more at once.
const SHOWN_BYTES: usize = 6000;

/// The part of `text` the terminal prints. Control characters of a
/// document are not orders to the terminal.
fn printable(text: &str) -> (String, usize) {
    let mut end = text.len().min(SHOWN_BYTES);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    let shown = text[..end]
        .chars()
        .map(|ch| {
            if ch.is_control() && ch != '\n' && ch != '\t' {
                '\u{fffd}'
            } else {
                ch
            }
        })
        .collect();
    (shown, text.len() - end)
}

/// What is printed for what became of a command.
pub(crate) fn note_result(news: &News, index: Option<&Index>) -> String {
    match news {
        News::Listed { .. } => index.map_or(String::from("ノートはありません。\n"), listing),
        News::Text {
            title,
            version,
            text,
            ..
        } => {
            if *version == 0 {
                return format!("{title}: まだ保存していません。文はノートの窓にあります。\n");
            }
            let (mut out, hidden) = printable(text);
            if !out.ends_with('\n') {
                out.push('\n');
            }
            if hidden > 0 {
                out.push_str(&format!(
                    "…あと {hidden} バイト。memo \"{title}\" で全部を見られます。\n"
                ));
            }
            out
        }
        News::Saved {
            title,
            version,
            bytes,
            ..
        } => format!("{title} を保存しました（v{version}、{bytes} bytes）。\n"),
        News::Renamed { title, .. } => format!("名前を {title} にしました。\n"),
        News::Trashed { title, .. } => {
            format!("{title} をゴミ箱に移しました。note restore {title} で戻せます。\n")
        }
        News::Restored { title, .. } => format!("{title} を戻しました。\n"),
        News::Removed { count, .. } => format!("{count} 件を完全に消しました。\n"),
        News::Kept { .. } | News::Deferred { .. } | News::Forgotten { .. } => {
            String::from("済みました。\n")
        }
        News::Failed { job, why, .. } => {
            let subject = match job {
                Job::Add { title, .. }
                | Job::Write {
                    doc: Which::Titled(title) | Which::New(title),
                    ..
                }
                | Job::Read {
                    doc: Which::Titled(title),
                    ..
                }
                | Job::Trash {
                    doc: Which::Titled(title),
                }
                | Job::Restore {
                    doc: Which::Titled(title),
                }
                | Job::Rename {
                    doc: Which::Titled(title),
                    ..
                } => format!(" {title}"),
                _ => String::new(),
            };
            let saving = if matches!(job, Job::Add { .. } | Job::Write { .. }) {
                "保存していません: "
            } else {
                ""
            };
            format!("note{subject}: {saving}{}\n", why.words())
        }
    }
}

fn listing(index: &Index) -> String {
    let mut out = String::new();
    for entry in index.live() {
        let version = match entry.version {
            0 => String::from("未保存"),
            n => format!(
                "v{n}、{} bytes",
                entry.saved.as_ref().map_or(0, |kept| kept.bytes)
            ),
        };
        let draft = if entry.draft.is_some() && entry.version > 0 {
            "、保存していない文あり"
        } else {
            ""
        };
        out.push_str(&format!("{}  ({version}{draft})\n", entry.title));
    }
    if out.is_empty() {
        out.push_str("ノートはまだありません。note add <name> <text...> で作ります。\n");
    }
    let trashed = index.trash().count();
    if trashed > 0 {
        out.push_str(&format!("ゴミ箱: {trashed} 件\n"));
        for entry in index.trash() {
            out.push_str(&format!("  {}\n", entry.title));
        }
    }
    out
}

/// The answer to `note purge` without `yes`.
pub(crate) fn note_purge_question(index: Option<&Index>) -> String {
    match index.map(|index| index.trash().count()) {
        Some(0) => String::from("ゴミ箱は空です。\n"),
        Some(count) => format!(
            "ゴミ箱に {count} 件あります。note purge yes で完全に消します。もう戻せません。\n"
        ),
        None => String::from("先に note list を実行してから note purge を使ってください。\n"),
    }
}
