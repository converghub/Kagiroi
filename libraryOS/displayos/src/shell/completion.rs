//! The shell's commands, as one table: what `help` lists, what Tab completes
//! and what the dispatcher lets through a pipe. Pure text code.
//!
//! A command is in the table exactly when the dispatcher has a branch for it
//! (a host test compares the two), so `help` and Tab offer nothing that does
//! not run and leave nothing out that does.

use alloc::string::String;
use alloc::vec::Vec;

use kagiroi_pkg_format::reach;

/// What a `|` behind a command means.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Pipe {
    /// The command prints what it has to say before it returns: its output
    /// can be given to `less` or `grep`.
    Output,
    /// The command answers later, from another program, or acts on the
    /// screen: there is nothing to give on yet when it returns.
    Refused,
    /// What stands behind the command is text of its own, `|` included.
    Text,
}

pub(crate) struct Command {
    pub(crate) name: &'static str,
    pub(crate) aliases: &'static [&'static str],
    /// Words that can stand behind it.
    pub(crate) subs: &'static [&'static str],
    pub(crate) group: Group,
    /// What a `|` means behind it, and behind the words it differs for.
    pipe: Pipe,
    pipe_except: &'static [(&'static str, Pipe)],
    /// What stands behind the name, and what the command does.
    pub(crate) usage: &'static str,
    pub(crate) about: &'static str,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Group {
    Shell,
    Files,
    /// Of the files on the disk; the system's shell runs them
    /// (`shell::shell_line`).
    Basics,
    Programs,
    System,
    Network,
    Diagnostics,
}

impl Group {
    const ALL: [(Self, &'static str); 7] = [
        (Self::Shell, "シェル"),
        (Self::Files, "ファイル"),
        (Self::Basics, "基本の命令"),
        (Self::Programs, "プログラム"),
        (Self::System, "システム"),
        (Self::Network, "ネットワーク"),
        (Self::Diagnostics, "診断"),
    ];
}

const fn command(
    group: Group,
    pipe: Pipe,
    name: &'static str,
    subs: &'static [&'static str],
    usage: &'static str,
    about: &'static str,
) -> Command {
    Command {
        name,
        aliases: &[],
        subs,
        group,
        pipe,
        pipe_except: &[],
        usage,
        about,
    }
}

impl Command {
    const fn or(mut self, aliases: &'static [&'static str]) -> Self {
        self.aliases = aliases;
        self
    }

    const fn except(mut self, words: &'static [(&'static str, Pipe)]) -> Self {
        self.pipe_except = words;
        self
    }

    /// What a `|` means in a line of this command whose second word is
    /// `sub`.
    pub(crate) fn pipe(&self, sub: &[char]) -> Pipe {
        self.pipe_except
            .iter()
            .find(|(word, _)| word_is(sub, word))
            .map_or(self.pipe, |(_, pipe)| *pipe)
    }

    /// Every word that runs it.
    pub(crate) fn names(&self) -> impl Iterator<Item = &'static str> {
        core::iter::once(self.name).chain(self.aliases.iter().copied())
    }
}

use Group::{Basics, Diagnostics, Files, Network, Programs, Shell, System};
use Pipe::{Output, Refused, Text};

const ON_OFF: &[&str] = &["on", "off", "toggle", "status"];

#[rustfmt::skip]
pub(crate) const COMMANDS: &[Command] = &[
    command(Shell, Output, "help", &[], "[command]", "コマンドの一覧、または 1 つの使い方"),
    command(Shell, Refused, "clear", &[], "", "端末を空にする（Ctrl+L なら打った行を残す）"),
    command(Shell, Output, "echo", &[], "<text...>", "文字をそのまま出す"),
    command(Shell, Refused, "less", &[], "<text...>", "文字を 1 ページずつ見せる。<command> | less で出力を見る"),
    command(Shell, Output, "alias", &[], "[<name>=<command...>]", "行の最初の語に自分の別名を付ける。語なしなら一覧"),
    command(Shell, Output, "unalias", &[], "<name>", "alias を外す"),
    command(Shell, Output, "shell", &["show", "frame", "side", "light", "theme", "themes", "motion", "mark", "keyboard", "edit", "tool", "palette", "app", "fps", "boot", "view", "rail", "panel", "custom", "sources", "clock", "prompt", "history", "save", "load", "undo", "redo", "changes", "reset", "reload"], "<what> ...", "デスクトップの構成。語なしなら語の一覧、show で今の構成").except(&[("custom", Text), ("app", Text), ("prompt", Text), ("boot", Refused), ("palette", Refused)]),
    command(Shell, Output, "theme", &["dark", "light", "modern"], "<dark|light|modern>", "デスクトップの見た目"),
    command(Shell, Output, "licences", &["all", "ime", "mozc", "cantarell", "inter", "firamono", "notosansjp", "dawn-jp"], "[name|all]", "辞書と字体の告知を並べ、出す"),
    command(Shell, Refused, "task", &[], "", "作業台のタスクを開き、進捗や差分、検証結果を見る"),
    command(Shell, Output, "ai", &["open", "hide", "show"], "[open|hide|show]", "Mac の作業台の様子を見せる"),
    command(Shell, Output, "ime", &["learn", "forget", "convert", "read"], "[learn <on|off>|forget|convert <letters...>|read <text>]", "日本語入力の辞書と覚えた語"),
    command(Shell, Text, "notify", &["info", "ok", "warn", "list", "clear"], "[info|ok|warn] <text...> | list | clear", "下のバーに通知を出す"),
    command(Shell, Refused, "win", &["list", "open", "focus", "raise", "close", "minimize", "tile", "float", "arrange", "move", "resize", "next"], "<list|open|focus|raise|close|minimize|tile|float|arrange|move|resize|next> ...", "窓を操作する").except(&[("list", Output)]),
    command(Shell, Refused, "term", &["new", "nerd"], "new | nerd <on|off|toggle|status>", "端末を増やす。字体の絵文字を切り替える"),
    command(Shell, Output, "ansi", &["--clear", "check", "vt", "skipped"], "[--clear|check|vt|skipped]", "端末の色の見本。vt は画面を使う表示の確認、skipped は読み飛ばした制御シーケンス"),
    command(Shell, Refused, "scene3d", &["status", "off", "stack", "carousel", "cyberspace", "toggle", "reset"], "<status|off|stack|carousel|cyberspace|toggle|reset>", "窓を奥行きで並べる").or(&["space"]),
    command(Shell, Output, "hud", &["on", "off", "toggle", "status", "dev", "phase"], "[dev|phase] <on|off|toggle|status>", "画面に数字を重ねる"),
    command(Files, Output, "fs", &["ls", "write", "import", "cat", "rm", "clear", "acltest"], "<ls|cat|write|rm|import|clear|acltest> ...; cat [-n] <name>[:<from>-<to>]", "メモリ上のファイル（次の起動で消える）。-n か範囲で行に番号").except(&[("write", Text)]),
    command(Files, Text, "note", &["list", "add", "show", "rename", "rm", "restore", "purge"], "<list|add|show|rename|rm|restore|purge> ...", "ディスクに名前で残す文。版とゴミ箱つき"),
    command(Files, Text, "memo", &[], "[name]", "ノートの窓を開く"),
    command(Files, Refused, "files", &[], "[folder]", "ファイルの窓を開く"),
    command(Files, Refused, "shot", &["window"], "[window] [秒]", "画面を写して「画面の写し」に残す。window でこの窓だけ、秒で少し後に"),
    command(Files, Refused, "storage", &["persist-write", "persist-read", "reader", "bootstrap", "mount", "unmount", "swaptest", "waitguard", "backlog", "enter-bypass", "acltest", "build-copy", "build-verify"], "<persist-write|persist-read|reader|mount|unmount> ...", "ディスクに残す文と、ディスクそのもの").except(&[("persist-write", Text), ("waitguard", Output), ("backlog", Output)]),
    command(Programs, Refused, "spawn", &["posix", "win", "storage", "network", "diag", "both", "codex", "observe", "ipc"], "[posix|win|storage|network|diag|both]", "サービスを起動する").or(&["s"]),
    command(Programs, Refused, "spawn-elf", &[], "<path> [args...]", "名前でプログラムを起動する").or(&["spawn-pe"]),
    command(Programs, Refused, "spawn-elf-path", &[], "<path> [args...]", "ルートのファイルシステムのプログラムを起動する"),
    command(Programs, Refused, "codex-cli-preflight", &[], "<path>", "起動の前に Codex のプログラムを確かめる"),
    command(Programs, Refused, "import", &["oci", "elf", "pe"], "<oci|elf|pe> <path> ...", "外から持ち込んだ束やプログラムを起動する"),
    command(Programs, Output, "apps", &[], "", "このシステムのプログラムを並べる"),
    command(Programs, Refused, "open", &[], "<application>", "並んだアプリケーションを開く"),
    command(Programs, Text, "codex", &[], "[arguments...]", "このゲストで公式の Codex CLI を使う"),
    command(Programs, Text, "run", &["--only", "--panels"], "[--only <範囲>] [--panels] <program> [arguments...]", "この端末で実行する。Ctrl+D で入力を終え、Ctrl+C で止める"),
    command(Programs, Text, "wsk", &["list", "check", "run"], "[list | check [--json] | <名前> [--lib DLL] [--file ファイル名] [--text 入力] [-- 引数]]", "Windows アプリを一覧表示する。名前で実行し、check で対応状況を調べる"),
    command(Programs, Refused, "hello_world", &[], "[name]", "選んだ挨拶プログラムをこの端末で起動する"),
    command(Programs, Text, "tool", &["make","run","step","resume"], "<操作> <ツール名> ...", "処理を名前で保存し、仕事を確定した地点から続ける"),
    command(Programs, Text, "service", &["run","step","resume"], "<操作> <仕事名> ...", "サービスの仕事をディスクに残して引き継ぐ"),
    command(Programs, Output, "pkg", &["shelf", "install", "remove", "uninstall", "list", "gens", "show", "verify", "run", "add"], "shelf | <install|remove|show> <名前> [--user] [--json] | list [--user] | gens | verify | add | run <名前> [引数]", "棚のプログラムを名前で入れたり外したりする。入っているものと世代も見られる").except(&[("install", Refused), ("uninstall", Refused)]),
    command(Programs, Output, "update", &["status", "apply", "undo", "auto"], "[status | status --json | status --name <名前> | status --name <名前> --json | apply | undo | auto <on|off>]", "届いた更新を見て、動かしたまま入れる。うまくいかなければ一つ前に戻す"),
    command(Programs, Output, "ps", &[], "", "プロセスを並べる"),
    command(Programs, Output, "kill", &[], "<pid>", "プロセスを止める"),
    command(System, Output, "messages", &["show"], "[count] [words...] | show", "起動してからの知らせ").except(&[("show", Refused)]),
    command(System, Output, "date", &[], "", "デスクトップの時計の日付と時刻"),
    command(System, Refused, "shutdown", &["now"], "[now]", "保存を確かめてから電源を切る"),
    command(System, Refused, "restart", &["now"], "[now]", "保存を確かめてから再起動する"),
    command(System, Refused, "poweroff", &[], "", "システムを止める"),
    command(System, Refused, "power", &["suspend", "resume", "status", "off"], "<suspend|resume|status|off>", "電源").except(&[("status", Output)]),
    command(System, Output, "governor", &["status", "cap", "gate", "doorbell"], "<status|cap|gate|doorbell> ...", "プログラムに許すもの").or(&["gov"]),
    command(System, Output, "orch", &["epochs", "leases"], "<epochs|leases>", "オーケストレータが持つもの"),
    command(System, Output, "namespace", &["list"], "[list|<pid>]", "プロセスの名前空間と権限").or(&["ns"]),
    command(System, Output, "sched", &["rr", "wrr", "clear", "wasm"], "<rr|wrr|clear|wasm>", "スケジューラの方針"),
    command(System, Output, "res", &["snapshot"], "snapshot [pid]", "プロセスの資源"),
    command(System, Output, "surf", &["list", "focus", "compose"], "<list|focus|compose>", "プログラムが描く面"),
    command(System, Output, "acpi", &["list"], "list", "ファームウェアの表"),
    command(Network, Refused, "net", &["status", "dhcp", "resolve", "resolve6", "dns-override", "tcp", "tcp6", "tcp-host", "tcp-host6", "http", "http6", "tls", "tls6"], "<status|dhcp|resolve|tcp|http|tls> ...", "ネットワーク").except(&[("status", Output)]),
    command(Network, Refused, "udp", &["demo"], "demo [port]", "データグラムに答える"),
    command(Diagnostics, Output, "log", &["stats", "tail", "stream"], "<stats|tail [max]|stream [loops]>", "プログラムの出力").except(&[("stream", Refused)]),
    command(Diagnostics, Output, "dmesg", &[], "", "カーネルの記録"),
    command(Diagnostics, Output, "route", &[], "<0|1>", "このプログラムの記録の行き先（シリアルかリング）"),
    command(Diagnostics, Output, "perf", &["fps", "tsc"], "fps <hz|status|default> | tsc <mhz>", "目標のフレームレートと時計の速さ"),
    command(Diagnostics, Output, "diag", &["snapshot"], "snapshot [max_entries]", "診断のリング"),
    command(Diagnostics, Output, "procstats", &["on", "off"], "[on|off]", "プロセスの数字をシリアルに出す"),
    command(Diagnostics, Output, "pf", &["info", "stats", "swapout", "reset", "touch"], "<info|stats|touch|swapout|reset>", "わざとページフォールトを起こす"),
    command(Diagnostics, Output, "keytrace", &[], "<count>", "次のキーの種類をシリアルに出す"),
    command(Diagnostics, Output, "ringstat", &[], "", "出力のリング"),
    command(Diagnostics, Refused, "rebind_stdout", &[], "", "出力のリングをつなぎ直す"),
    command(Diagnostics, Refused, "wayland", &["probe"], "probe xdg-toplevel", "確かめ用の窓を開く"),
];

/// The words that start a line of the system's shell: `cd`, `pwd` and what
/// `apps/commands` brings (a host test keeps these to its `names.txt`). Where
/// the desktop has a command of the same name, that one is meant.
#[rustfmt::skip]
pub(crate) const BASICS: &[Command] = &[
    command(Basics, Text, "cd", &[], "[場所]", "端末のいるフォルダーを移る"),
    command(Basics, Text, "pwd", &[], "", "いまいるフォルダーを出す"),
    command(Basics, Text, "ls", &[], "[-a] [-l] [-h] [-t] [-S] [-r] [-R] [-1] [-d] [場所...]", "フォルダーの中を並べる"),
    command(Basics, Text, "tree", &[], "[-a] [-d] [-L 深さ] [場所...]", "フォルダーの中を枝の形で見せる"),
    command(Basics, Text, "cat", &[], "[-n] [ファイル...]", "ファイルの中身を出す"),
    command(Basics, Text, "head", &[], "[-n 行数] [-c バイト数] [ファイル...]", "最初の数行を出す"),
    command(Basics, Text, "tail", &[], "[-n 行数] [-c バイト数] [ファイル...]", "最後の数行を出す"),
    command(Basics, Text, "cp", &[], "[-r] [-p] [-a] [-n] [-v] 元... 先", "写す"),
    command(Basics, Text, "mv", &[], "[-n] [-v] 元... 先", "移す、名前を変える"),
    command(Basics, Text, "rm", &[], "[-r] [-f] [-v] もの...", "消す（元に戻せない）"),
    command(Basics, Text, "mkdir", &[], "[-p] [-v] 名前...", "フォルダーを作る"),
    command(Basics, Text, "rmdir", &[], "[-p] 名前...", "空のフォルダーを消す"),
    command(Basics, Text, "touch", &[], "[-c] ファイル...", "空のファイルを作る。あれば日時をいまにする"),
    command(Basics, Text, "ln", &[], "[-s] [-f] 元 名前", "別の名前を付ける"),
    command(Basics, Text, "chmod", &[], "[-R] 許し もの...", "読む・書く・実行の許しを変える"),
    command(Basics, Text, "stat", &[], "もの...", "大きさや日時を詳しく見る"),
    command(Basics, Text, "du", &[], "[-s] [-h] [-d 深さ] [場所...]", "場所を取っているものを見る"),
    command(Basics, Text, "df", &[], "[-h] [場所...]", "ディスクの空きを見る"),
    command(Basics, Text, "find", &[], "[場所...] [-name 形] [-iname 形] [-type f|d|l] [-maxdepth 深さ] [-size [+-]大きさ] [-mtime [+-]日数] [-empty] [-delete] [-exec 命令 {} ;]", "名前や種類で探す"),
    command(Basics, Text, "grep", &[], "[-i] [-v] [-n] [-r] [-l] [-c] [-o] [-w] [-E] [-F] [-A 行数] [-B 行数] [-C 行数] 言葉 [ファイル...]", "中に書かれた言葉を探す"),
    command(Basics, Text, "sed", &[], "[-n] [-E] [-i] 書き方 [ファイル...]", "行を書き換えて出す"),
    command(Basics, Text, "sort", &[], "[-r] [-n] [-u] [-f] [-k 列] [-t 区切り] [ファイル...]", "行を並べ替える"),
    command(Basics, Text, "uniq", &[], "[-c] [-d] [-u] [ファイル]", "続けて同じ行を 1 つにする"),
    command(Basics, Text, "cut", &[], "(-f 列 [-d 区切り] | -c 文字) [ファイル...]", "行の一部を出す"),
    command(Basics, Text, "tr", &[], "[-d] [-s] [-c] 文字 [文字]", "文字を置き換える"),
    command(Basics, Text, "wc", &[], "[-l] [-w] [-c] [-m] [ファイル...]", "行・語・バイトを数える"),
    command(Basics, Text, "diff", &[], "[-q] 前 後", "2 つのファイルの違いを見せる"),
    command(Basics, Text, "cmp", &[], "[-s] 前 後", "2 つのファイルが同じか確かめる"),
    command(Basics, Text, "tee", &[], "[-a] ファイル...", "出しながらファイルにも書く"),
    command(Basics, Text, "seq", &[], "[初め [刻み]] 終わり", "続いた数を出す"),
    command(Basics, Text, "xargs", &[], "[-0] [-n 個数] 命令 [言葉...]", "受けた言葉を付けて命令を動かす"),
    command(Basics, Text, "sleep", &[], "秒", "待つ"),
    command(Basics, Text, "which", &[], "名前...", "命令がどこにあるか"),
    command(Basics, Text, "env", &[], "[名前=値...] [命令 [言葉...]]", "環境の言葉を並べる、付けて動かす"),
    command(Basics, Text, "basename", &[], "場所 [終わり]", "場所の最後の名前"),
    command(Basics, Text, "dirname", &[], "場所", "場所のフォルダー"),
    command(Basics, Text, "realpath", &[], "場所...", "本当の場所"),
    command(Basics, Text, "readlink", &[], "[-f] 名前", "別の名前が指す先"),
    command(Basics, Text, "uname", &[], "[-a] [-s] [-r] [-m]", "このシステムの名前"),
];

/// Every command there is, the desktop's own first.
fn all() -> impl Iterator<Item = &'static Command> {
    COMMANDS.iter().chain(BASICS)
}

/// True when `word` is `text`, character by character. Compared as bytes, a
/// hiragana is the Latin letter whose code its low byte is, and a Japanese
/// word would run a command.
pub(crate) fn word_is(word: &[char], text: &str) -> bool {
    word.iter().copied().eq(text.chars())
}

/// `word_is` with the case of ASCII letters aside.
pub(crate) fn word_is_ascii_ci(word: &[char], text: &str) -> bool {
    word.iter()
        .map(|ch| ch.to_ascii_lowercase())
        .eq(text.chars())
}

fn starts(text: &str, word: &[char]) -> bool {
    let mut rest = text.chars();
    word.iter().all(|ch| rest.next() == Some(*ch))
}

/// The command a word names.
pub(crate) fn named(word: &[char]) -> Option<&'static Command> {
    all().find(|command| command.names().any(|name| word_is(word, name)))
}

const fn is_blank(ch: char) -> bool {
    matches!(ch, ' ' | '\t')
}

/// The words of a line, as the ranges they take of it.
fn words(line: &[char]) -> impl Iterator<Item = (usize, usize)> + '_ {
    let mut at = 0;
    core::iter::from_fn(move || {
        at += line[at..].iter().take_while(|ch| is_blank(**ch)).count();
        let start = at;
        at += line[at..].iter().take_while(|ch| !is_blank(**ch)).count();
        (at > start).then_some((start, at))
    })
}

/// What Tab does at a place of a line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Completion {
    /// Nothing there to complete.
    Nothing,
    /// These characters are missing at the caret.
    Insert(Vec<char>),
    /// Several words start like this and nothing more is common to them.
    Choose(Vec<String>),
}

/// One word Tab can put in place of the word at the caret, and what it
/// does (empty when the table says nothing of it).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Choice {
    pub(crate) word: String,
    pub(crate) about: String,
}

/// The words the word at the caret can become: where that word starts in
/// the line, and the words, in the table's order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Offer {
    pub(crate) from: usize,
    pub(crate) choices: Vec<Choice>,
}

/// What Tab can name besides the table's words: what the shell holds at
/// once and need not ask anyone for. `note` names come from the index the
/// store last confirmed and `fs` names from the memory's file system, so
/// a name the store has not reported yet is not offered.
#[derive(Clone, Copy)]
pub(crate) struct Names<'a> {
    /// Documents that are not in the trash.
    pub(crate) notes: &'a [String],
    /// Documents in the trash.
    pub(crate) trashed: &'a [String],
    /// Files of `fs`.
    pub(crate) files: &'a [String],
    /// What lies in the folder the terminal is in, and in the folders of
    /// that one as `folder/name`; a folder ends with `/`.
    pub(crate) here: &'a [String],
    /// What a word behind a command does (`shell theme`), empty when
    /// nothing is said of it.
    pub(crate) sub_about: fn(&str, &str) -> &'static str,
    /// The user's aliases: each name and what it stands for. Offered as a
    /// first word after the commands, told apart from them by what is said
    /// of them.
    pub(crate) aliases: &'a [(String, String)],
}

const fn nothing_said(_: &str, _: &str) -> &'static str {
    ""
}

impl Names<'static> {
    /// The table's words alone.
    pub(crate) const NONE: Self = Self {
        notes: &[],
        trashed: &[],
        files: &[],
        here: &[],
        sub_about: nothing_said,
        aliases: &[],
    };
}

/// Words that can stand behind a command and the words before them (the
/// command's name left out): `shell motion` takes `on` or `off`.
#[rustfmt::skip]
const AFTER: &[(&str, &[&str], &[&str])] = &[
    ("shell", &["frame"], &["auto", "desk", "bench"]),
    ("shell", &["side"], &["left", "right", "hidden"]),
    ("shell", &["light"], &["dawn", "aurora", "ember", "off", "custom", "low", "outer", "high", "accent"]),
    ("shell", &["theme"], &["midnight", "graphite", "paper", "contrast", "font", "font_scale"]),
    ("shell", &["theme", "font"], &["cantarell", "inter", "mono"]),
    ("shell", &["motion"], &["on", "off"]),
    ("shell", &["mark"], &["horizon", "shimmer", "rise"]),
    ("shell", &["keyboard"], &["us", "jis"]),
    ("shell", &["edit"], &["on", "off"]),
    ("shell", &["history"], &["on", "off", "clear"]),
    ("shell", &["tool"], &["light", "side", "edit", "motion", "theme", "palette"]),
    ("shell", &["view"], &["terminal", "windows", "system", "processes", "settings", "parts"]),
    ("shell", &["rail"], &["on", "off"]),
    ("shell", &["clock"], &["utc", "jst"]),
    ("shell", &["sources"], &["--json"]),
    ("shell", &["prompt"], &["name", "arrow", "status", "time", "reset"]),
    ("shell", &["prompt", "status"], &["on", "off"]),
    ("shell", &["prompt", "time"], &["on", "off"]),
    ("shell", &["panel"], &["start-here", "key-list", "windows", "services", "frame", "counters", "leases", "startup"]),
    ("hud", &["dev"], ON_OFF),
    ("hud", &["phase"], ON_OFF),
    ("term", &["nerd"], ON_OFF),
    ("ime", &["learn"], &["on", "off"]),
    ("perf", &["fps"], &["status", "default"]),
    ("pkg", &["run"], &["--allow", "--old-data"]),
];

/// The places a program can be held to (`run --only`, `pkg run --allow`).
const PLACES: &[&str] = &["home:ro", "home:rw", "work:ro", "work:rw", "tmp:rw", "none"];

/// The places that can end the word `typed`, a list with commas: each one
/// with what the whole word then allows.
fn places(typed: &[char]) -> Vec<Choice> {
    let typed: String = typed.iter().collect();
    let named = typed.rfind(',').map_or("", |comma| &typed[..=comma]);
    PLACES
        .iter()
        .filter_map(|place| {
            let word = alloc::format!("{named}{place}");
            let about = reach::said(&reach::parse(&word)?);
            Some(Choice { word, about })
        })
        .collect()
}

/// The words behind `shell tool <part>` and `shell panel <name>`.
const TOOL_SWITCH: &[&str] = &["on", "off"];
const PANEL_MOVES: &[&str] = &["on", "off", "up", "down"];

/// Where in the line the word at `caret` starts, when Tab can act there:
/// the caret stands at that word's end.
fn word_at(line: &[char], caret: usize) -> Option<usize> {
    if line.get(caret).is_some_and(|ch| !is_blank(*ch)) {
        return None;
    }
    Some(
        caret
            - line[..caret]
                .iter()
                .rev()
                .take_while(|ch| !is_blank(**ch))
                .count(),
    )
}

/// A name as it is typed: in quotes when it has a blank.
fn typed_name(name: &str) -> String {
    if name.chars().any(is_blank) {
        alloc::format!("\"{name}\"")
    } else {
        String::from(name)
    }
}

/// A name as the system's shell takes it: a `\\` before what means something
/// there.
fn shell_name(name: &str) -> String {
    let mut out = String::new();
    for ch in name.chars() {
        if " \t!\"#$&'()*;<>?[\\]^`{|}~".contains(ch) {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

/// [`offer`] in a line of the system's shell, whose command ends at `after`:
/// what lies in the folder the terminal is in, only folders for `cd`, and
/// behind a sign that joins commands their names.
fn offer_of_the_shell(line: &[char], after: usize, caret: usize, here: &[String]) -> Option<Offer> {
    const SIGNS: &str = "|;&<>";
    const MOST: usize = 200;
    if line.get(caret).is_some_and(|ch| !is_blank(*ch)) {
        return None;
    }
    let mut from = caret;
    while from > after {
        let ends = is_blank(line[from - 1]) && line[from.saturating_sub(2)] != '\\';
        if ends || SIGNS.contains(line[from - 1]) {
            break;
        }
        from -= 1;
    }
    let typed = &line[from..caret];
    let before = line[..from].iter().rev().find(|ch| !is_blank(**ch));
    let choices: Vec<Choice> = if before.is_some_and(|ch| "|;&".contains(*ch)) {
        BASICS
            .iter()
            .filter(|command| !typed.is_empty() && starts(command.name, typed))
            .map(|command| Choice {
                word: String::from(command.name),
                about: String::from(command.about),
            })
            .collect()
    } else {
        let folders = line[..after].ends_with(&['c', 'd']);
        // Names with a dot in front are offered to who types the dot.
        let own = typed.rsplit(|ch| *ch == '/').next().unwrap_or(typed);
        let hidden = own.starts_with(&['.']);
        here.iter()
            .filter(|name| !folders || name.ends_with('/'))
            .map(|name| shell_name(name))
            .filter(|word| starts(word, typed))
            .filter(|word| {
                let rest: String = word.chars().skip(typed.len() - own.len()).collect();
                rest != ""
                    && !rest.trim_end_matches('/').contains('/')
                    && rest.starts_with('.') == hidden
            })
            .take(MOST)
            .map(|word| Choice {
                about: String::from(if word.ends_with('/') {
                    "フォルダー"
                } else {
                    ""
                }),
                word,
            })
            .collect()
    };
    (!choices.is_empty()).then_some(Offer { from, choices })
}

/// The words the word at the caret can become, with what each does: the
/// first word of a line, the words behind a command and the ones behind
/// those that the table names, and the names `names` holds. `None` when
/// there are none, or the caret is inside a word.
pub(crate) fn offer(line: &[char], caret: usize, names: &Names<'_>) -> Option<Offer> {
    let caret = caret.min(line.len());
    // Behind a `;`, `&&` or `||` a command starts again.
    let piece = super::chain::piece_start(&line[..caret]);
    if let Some((start, end)) = words(&line[piece..caret]).next()
        && piece + end < caret
        && named(&line[piece + start..piece + end])
            .is_some_and(|command| command.group == Group::Basics)
    {
        return offer_of_the_shell(line, piece + end, caret, names.here);
    }
    let from = word_at(line, caret)?.max(piece);
    let typed = &line[from..caret];
    let before: Vec<(usize, usize)> = words(&line[piece..from])
        .map(|(start, end)| (piece + start, piece + end))
        .collect();
    let table = || -> Vec<Choice> {
        all()
            .map(|command| Choice {
                word: String::from(command.name),
                about: String::from(command.about),
            })
            .collect()
    };
    let commands = || -> Vec<Choice> {
        let mut all = table();
        all.extend(names.aliases.iter().map(|(name, command)| Choice {
            word: name.clone(),
            about: alias_about(command),
        }));
        all
    };
    let words_of = |list: &[&str], about: &dyn Fn(&str) -> &'static str| -> Vec<Choice> {
        list.iter()
            .map(|word| Choice {
                word: String::from(*word),
                about: String::from(about(word)),
            })
            .collect()
    };
    let named_list = |list: &[String]| -> Vec<Choice> {
        list.iter()
            .map(|name| Choice {
                word: typed_name(name),
                about: String::new(),
            })
            .collect()
    };
    let choices: Vec<Choice> = match before.split_first() {
        None if typed.is_empty() => return None,
        None => commands(),
        Some((&(start, end), rest)) => {
            let command = named(&line[start..end])?;
            let path: Vec<&[char]> = rest.iter().map(|&(s, e)| &line[s..e]).collect();
            let at = |i: usize, word: &str| path.get(i).is_some_and(|got| word_is(got, word));
            match (command.name, path.len()) {
                ("help", 0) => table(),
                (name, 0) if name == "memo" => named_list(names.notes),
                (name, 0) => {
                    let about = names.sub_about;
                    words_of(command.subs, &|sub| about(name, sub))
                }
                ("note", 1) if at(0, "show") || at(0, "rename") || at(0, "rm") => {
                    named_list(names.notes)
                }
                ("note", 1) if at(0, "restore") => named_list(names.trashed),
                ("fs", 1) if at(0, "cat") || at(0, "rm") => named_list(names.files),
                ("run", 1) if at(0, "--only") => places(typed),
                ("pkg", 2) if at(0, "run") && at(1, "--allow") => places(typed),
                ("shell", 2) if at(0, "tool") => words_of(TOOL_SWITCH, &|_| ""),
                ("shell", 2) if at(0, "panel") => words_of(PANEL_MOVES, &|_| ""),
                (name, _) => {
                    let (_, _, list) = AFTER.iter().find(|(command, after, _)| {
                        *command == name
                            && after.len() == path.len()
                            && after
                                .iter()
                                .zip(&path)
                                .all(|(word, got)| word_is(got, word))
                    })?;
                    words_of(list, &|_| "")
                }
            }
        }
    };
    let choices: Vec<Choice> = choices
        .into_iter()
        .filter(|choice| starts(&choice.word, typed))
        .collect();
    (!choices.is_empty()).then_some(Offer { from, choices })
}

/// What the list says of an alias: what it stands for, after a sign the
/// table's own words never have.
pub(crate) fn alias_about(command: &str) -> String {
    alloc::format!("alias → {command}")
}

/// Completes the word at the caret from the table alone (`complete_with`).
pub(crate) fn complete(line: &[char], caret: usize) -> Completion {
    complete_with(line, caret, &Names::NONE)
}

/// What Tab does at the caret: the characters all the words the word can
/// become have in common, the word and a blank when only one is left, or
/// those words when nothing more is common to them. Only with the caret at
/// that word's end: what stands behind the caret stays, and so does
/// everything the user typed.
pub(crate) fn complete_with(line: &[char], caret: usize, names: &Names<'_>) -> Completion {
    let caret = caret.min(line.len());
    let Some(offer) = offer(line, caret, names) else {
        return Completion::Nothing;
    };
    let typed = caret - offer.from;
    let options: Vec<String> = offer
        .choices
        .into_iter()
        .map(|choice| choice.word)
        .collect();
    let mut missing = common_after(&options, typed);
    if options.len() == 1 && caret == line.len() && !options[0].ends_with('/') {
        // The word is whole: what follows it is the next one.
        missing.push(' ');
    }
    if missing.is_empty() {
        return Completion::Choose(options);
    }
    Completion::Insert(missing)
}

/// What all of `words` have in common after their first `typed`
/// characters.
pub(crate) fn common_after(words: &[String], typed: usize) -> Vec<char> {
    let Some(first) = words.first() else {
        return Vec::new();
    };
    let common = words.iter().fold(first.chars().count(), |common, name| {
        first
            .chars()
            .zip(name.chars())
            .take(common)
            .take_while(|(a, b)| a == b)
            .count()
    });
    first.chars().take(common).skip(typed).collect()
}

/// The commands a word could become.
pub(crate) fn commands_like(prefix: &[char]) -> Vec<&'static str> {
    all()
        .map(|command| command.name)
        .filter(|name| starts(name, prefix))
        .collect()
}

/// The command name nearest to a word that names none, for "もしかして":
/// at most two edits away (a swap of two neighbors is one), one for a
/// word of three letters or fewer, so that a short word does not reach
/// every short name. Of names as near, a command's own name before an
/// alias, then one as long as the word, then the table's order. `None`
/// when nothing is that near, or the word is not ASCII.
pub(crate) fn near_name(word: &[char]) -> Option<&'static str> {
    if word.is_empty() || word.len() > 32 || !word.iter().all(|ch| ch.is_ascii_graphic()) {
        return None;
    }
    let mut letters = [0u8; 32];
    for (slot, ch) in letters.iter_mut().zip(word) {
        *slot = ch.to_ascii_lowercase() as u8;
    }
    let word = &letters[..word.len()];
    let limit = if word.len() <= 3 { 1 } else { 2 };
    let mut best: Option<((usize, bool, bool), &'static str)> = None;
    for command in all() {
        for (at, name) in command.names().enumerate() {
            if word.len().abs_diff(name.len()) > limit {
                continue;
            }
            let distance = edits(word, name.as_bytes(), limit);
            if distance == 0 || distance > limit {
                continue;
            }
            // Smaller is nearer: the distance, an alias, a length unlike
            // the word's.
            let rank = (distance, at > 0, name.len() != word.len());
            if best.is_none_or(|(was, _)| rank < was) {
                best = Some((rank, name));
            }
        }
    }
    best.map(|(_, name)| name)
}

/// Edits from `a` to `b`: a character put in, taken out or changed, or
/// two neighbors swapped, each one.
fn edits(word: &[u8], name: &[u8], limit: usize) -> usize {
    // One diagonal band, plus the preceding two rows for a transposition.
    // word is at most 32 ASCII bytes and callers only distinguish distances <= limit.
    let far = (limit + 1) as u8;
    let mut older = [far; 33];
    let mut prev = [far; 33];
    let mut row = [far; 33];
    for (i, cell) in prev.iter_mut().enumerate().take(limit + 1) {
        *cell = i as u8;
    }
    for (at, &b) in name.iter().enumerate() {
        let j = at + 1;
        let lo = j.saturating_sub(limit).max(1);
        let hi = (j + limit).min(word.len());
        row[lo - 1] = if lo == 1 { (j as u8).min(far) } else { far };
        for i in lo..=hi {
            let mut best = (prev[i] + 1)
                .min(row[i - 1] + 1)
                .min(prev[i - 1] + u8::from(word[i - 1] != b));
            if i > 1 && j > 1 && word[i - 1] == name[j - 2] && word[i - 2] == b {
                best = best.min(older[i - 2] + 1);
            }
            row[i] = best.min(far);
        }
        if hi < word.len() {
            row[hi + 1] = far;
        }
        core::mem::swap(&mut older, &mut prev);
        core::mem::swap(&mut prev, &mut row);
    }
    usize::from(prev[word.len()])
}

/// What `help` prints: every command by group, or how one is used.
pub(crate) fn help(word: Option<&[char]>) -> String {
    help_with_words(word, None)
}

/// `help`, with `words` in place of the line that lists the words that
/// can stand behind the command (`help shell` shows them by group).
pub(crate) fn help_with_words(word: Option<&[char]>, words: Option<&str>) -> String {
    use core::fmt::Write as _;
    let mut out = String::new();
    if let Some(word) = word {
        match named(word) {
            Some(command) => {
                let usage = command.usage.trim();
                if usage.is_empty() {
                    let _ = writeln!(out, "使い方: {}", command.name);
                } else {
                    let _ = writeln!(out, "使い方: {} {usage}", command.name);
                }
                let _ = writeln!(out, "  {}", command.about);
                if !command.aliases.is_empty() {
                    let _ = writeln!(out, "  別名: {}", command.aliases.join(" "));
                }
                match words {
                    Some(words) => out.push_str(words),
                    None if !command.subs.is_empty() => {
                        let _ = writeln!(out, "  続く語: {}", command.subs.join(" "));
                    }
                    None => {}
                }
            }
            None => {
                let word: String = word.iter().collect();
                let _ = writeln!(out, "help: {word} というコマンドはありません");
            }
        }
        return out;
    }
    for (group, title) in Group::ALL {
        let _ = write!(out, "{title}:");
        for command in all().filter(|command| command.group == group) {
            let _ = write!(out, " {}", command.name);
        }
        out.push('\n');
    }
    out.push_str(
        "help <command> で 1 つの使い方を出します。Tab で補完、Ctrl+R で打った行を探します。\n\
         <command> | less で 1 ページずつ、<command> | grep [-i] [-v] <text> で行を絞ります。\n\
         ls や cp など基本の命令で始まる行はシェルが実行し、* や | や > もそのまま使えます。\n\
         | の先は head [-n N]、tail [-n N]、wc [-l]、sort、uniq も使え、2 段までつなげます。\n\
         <command> > <name> で出力をメモリ上のファイルに書き、>> <name> で足します。\n\
         <a> ; <b> で続けて、<a> && <b> は成功したら、<a> || <b> は失敗したら次を実行します。\n\
         Ctrl+P でコマンドパレット、Alt+I で日本語入力、? でキーの一覧を開きます。\n\
         窓: Alt+Tab 次、Alt+1…9 n 番目のタブ、Alt+F4 閉じる、F6 動かす・大きさ。\n\
         右ボタンでメニュー、中ボタンで貼り付け。\n",
    );
    out
}

#[cfg(test)]
mod typo_distance_tests {
    use super::edits;

    #[test]
    fn banded_distance_preserves_insert_delete_replace_and_neighbor_swaps() {
        fn reference(a: &[u8], b: &[u8]) -> usize {
            let mut table = [[0; 7]; 7];
            for i in 0..=a.len() {
                for j in 0..=b.len() {
                    table[i][j] = match (i, j) {
                        (0, j) => j,
                        (i, 0) => i,
                        _ => {
                            let d = (table[i - 1][j] + 1)
                                .min(table[i][j - 1] + 1)
                                .min(table[i - 1][j - 1] + usize::from(a[i - 1] != b[j - 1]));
                            if i > 1 && j > 1 && a[i - 2] == b[j - 1] && a[i - 1] == b[j - 2] {
                                d.min(table[i - 2][j - 2] + 1)
                            } else {
                                d
                            }
                        }
                    }
                }
            }
            table[a.len()][b.len()]
        }
        let words: Vec<Vec<u8>> = (1u32..128)
            .map(|bits| {
                (0..bits.ilog2())
                    .map(|i| if bits & (1 << i) == 0 { b'a' } else { b'b' })
                    .collect()
            })
            .collect();
        for a in &words {
            for b in &words {
                for limit in [1, 2] {
                    if a.len().abs_diff(b.len()) <= limit {
                        assert_eq!(
                            edits(a, b, limit),
                            reference(a, b).min(limit + 1),
                            "{a:?} {b:?}"
                        );
                    }
                }
            }
        }
    }
}
