//! The first words of a line in a browser session: the desktop's own, and the
//! basic commands. Those run in the Linux terminal that a bundle can bring,
//! as `linux ls` does, and `names.txt` is the list the program itself has.

/// The desktop's own words by themselves. For a basic command its name, what
/// it does, how it is used, and why a browser cannot do it. The first two of
/// those are the Linux shell's own, as the native terminal has them.
const WORDS: &str = concat!(
    "help\nclear\necho\nspawn\napps\nrun\nlinux\nnote\nshell\ntheme\n",
    "cd\t端末のいるフォルダーを移る\t[場所]\npwd\tいまいるフォルダーを出す\t\n",
    include_str!("../../../apps/commands/names.txt")
);

/// The names that start like `word`: the desktop's own, basic ones, or both.
fn offered(word: &str, own: bool, basic: bool) -> Vec<&'static str> {
    let mut names = Vec::new();
    for line in WORDS.lines().filter(|line| line.starts_with(word)) {
        let row: Vec<_> = line.split('\t').collect();
        if own && row.len() == 1 || basic && row.len() == 3 {
            names.push(row[0]);
        }
    }
    names
}

fn row(name: &str) -> Option<Vec<&'static str>> {
    let mut rows = WORDS.lines().map(|line| line.split('\t').collect());
    rows.find(|row: &Vec<_>| row[0] == name && row.len() > 1)
}

/// Whether a line whose first word is `word` is for the Linux shell. A sign of
/// that shell can follow at once (`ls;pwd`).
pub(super) fn is_basic(word: &str) -> bool {
    let end = word.bytes().position(|c| b"|;&<>".contains(&c));
    row(&word[..end.unwrap_or(word.len())]).is_some()
}

pub(super) fn help(word: Option<&str>, linux: bool) -> String {
    if let Some(word) = word {
        let Some(row) = row(word) else {
            return [word, " の説明はありません"].concat();
        };
        let why = row.get(3).unwrap_or(&"");
        return ["使い方: ", word, " ", row[2], "\n  ", row[1], "\n", why].concat();
    }
    let names = offered("", false, true).join(" ");
    let (names, more) = if linux {
        (
            &*names,
            "\n  help ls のように打つと使い方が出ます。* や | や > も使えます。\n\
             linux <命令> で Python など、ほかの Linux のプログラムを動かします。",
        )
    } else {
        ("ls や cat などは、Linux 端末つきの版で使えます。", "")
    };
    [
        "シェル: help clear echo shell theme\n\
         プログラム: apps run <app> spawn [hello|ipc|win] note linux\n基本の命令: ",
        names,
        more,
        "\nshell show で今の構成、shell themes で見た目の一覧を出します。\n\
         Tab で補完、↑ ↓ で打った行、Ctrl+P でコマンドパレット、F2 でツールを開きます。",
    ]
    .concat()
}

/// What Tab does behind `line`, the text in front of the caret: the names that
/// fit, and what all of them have after what is there.
pub(super) fn complete(line: &str, linux: bool) -> (Vec<&'static str>, &'static str) {
    let word = line.bytes().rev().take_while(u8::is_ascii_alphanumeric);
    let (before, word) = line.split_at(line.len() - word.count());
    let before = before.trim();
    // Where a command stands in the Linux shell's line, or is asked about.
    let there = before == "linux" || before == "help";
    let after = before.bytes().last();
    if word.is_empty() || !there && after.is_some_and(|c| !b"|;&(".contains(&c)) {
        return (Vec::new(), "");
    }
    let found = offered(word, before.is_empty(), linux);
    let mut rest = found.first().map_or("", |name| &name[word.len()..]);
    for name in &found {
        while !name[word.len()..].starts_with(rest) {
            rest = &rest[..rest.len() - 1];
        }
    }
    (found, rest)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_basic_command_is_known_explained_and_completed_from_the_one_list() {
        assert!(is_basic("ls") && is_basic("cd") && is_basic("df") && is_basic("ls;pwd"));
        assert!(
            ["lsx", "", "python3", "help"]
                .iter()
                .all(|word| !is_basic(word))
        );
        assert!(help(None, true).contains("基本の命令: cd pwd ls tree cat "));
        assert!(!help(None, true).contains(" df ") && !help(None, false).contains("tree"));
        assert!(help(Some("ls"), true).starts_with("使い方: ls [-a]"));
        assert!(help(Some("df"), true).contains("ディスクがない"));
        for (line, count, rest) in [
            ("gr", 1, "ep"),
            ("cat あ.txt | so", 1, "rt"),
            ("linux base", 1, "name"),
            ("re", 2, "a"),
            ("", 0, ""),
            ("あ", 0, ""),
            ("cat gr", 0, ""),
            ("ls ", 0, ""),
        ] {
            let (found, tail) = complete(line, true);
            assert_eq!((found.len(), tail), (count, rest), "{line}");
        }
        assert_eq!(complete("s", true).0[..3], ["spawn", "shell", "stat"]);
        assert_eq!(complete("gr", false), (vec![], ""));
        assert_eq!(complete("he", false), (vec!["help"], "lp"));
    }
}
