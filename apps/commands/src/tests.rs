use crate::pattern::{Kind, Pattern, glob};
use crate::run::Run;
use crate::show::Screen;
use crate::{call, command, files, other, rows, show, text};
use std::ffi::OsString;
use std::fs;
use std::os::unix::fs::{MetadataExt, symlink};
use std::path::{Path, PathBuf};

/// A new folder of a test's own.
struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Self {
        let since = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap();
        let path =
            std::env::temp_dir().join(format!("kagiroi-commands-{name}-{}", since.as_nanos()));
        fs::create_dir(&path).unwrap();
        Self(path.canonicalize().unwrap())
    }

    fn put(&self, name: &str, text: &str) -> String {
        let path = self.0.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, text).unwrap();
        self.at(name)
    }

    fn at(&self, name: &str) -> String {
        self.0.join(name).to_str().unwrap().into()
    }

    fn read(&self, name: &str) -> String {
        fs::read_to_string(self.0.join(name)).unwrap()
    }
}

/// Runs a command with `input`: its status, output and errors.
fn ran(shown: Option<Screen>, words: &[&str], input: &str) -> (i32, String, String) {
    let args: Vec<OsString> = words[1..].iter().map(OsString::from).collect();
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let mut run = Run {
        name: words[0].into(),
        input: Box::new(input.as_bytes()),
        out: &mut out,
        err: &mut err,
        shown,
        status: 0,
        trouble: 1,
    };
    let status = call(&mut run, &args);
    drop(run);
    (
        status,
        String::from_utf8(out).unwrap(),
        String::from_utf8(err).unwrap(),
    )
}

/// What a command that goes well writes for another program.
fn out(words: &[&str], input: &str) -> String {
    let (status, out, err) = ran(None, words, input);
    assert_eq!((status, err.as_str()), (0, ""), "{words:?}");
    out
}

#[test]
fn every_name_is_a_command_and_says_how_it_is_used() {
    for (name, about, usage) in rows() {
        assert!(command(name).is_some(), "{name}");
        assert!(!about.is_empty() && !usage.is_empty(), "{name}");
        let (status, said, _) = ran(None, &[name, "--help"], "");
        assert!(status == 0 && said.contains(about), "{name}: {said}");
    }
    let (status, _, said) = ran(None, &["ls", "-Z"], "");
    assert_eq!(status, 2);
    assert!(
        said.contains("-Z は使えません") && said.contains("使い方: ls"),
        "{said}"
    );
}

#[test]
fn ls_lays_names_out_for_a_person_and_one_to_a_line_for_a_program() {
    let folder = Folder::new("ls");
    for name in ["b.txt", "画像.png", ".hidden", "a.txt"] {
        folder.put(name, "12345");
    }
    fs::create_dir(folder.0.join("sub")).unwrap();
    let top = folder.at("");
    assert_eq!(out(&["ls", &top], ""), "a.txt\nb.txt\nsub\n画像.png\n");
    assert_eq!(
        out(&["ls", "-A", "-r", &top], ""),
        "画像.png\nsub\nb.txt\na.txt\n.hidden\n"
    );
    let person = |cols, words: &[&str]| ran(Some(Screen { cols }), words, "").1;
    let row = "a.txt  b.txt  \x1b[1;34msub/\x1b[0m  画像.png\n";
    // Just wide enough: a wide letter takes two columns.
    assert_eq!(person(28, &["ls", &top]), row);
    assert_eq!(person(27, &["ls", &top]).lines().count(), 2);
    let long = person(80, &["ls", "-l", &top]);
    assert!(long.contains("5\x1b") || long.contains("5  "), "{long}");
    let empty = folder.at("sub");
    assert!(person(80, &["ls", &empty]).contains("空です"));
    assert_eq!(out(&["ls", &empty], ""), "");
    let (status, said, err) = ran(None, &["ls", &folder.at("none"), &folder.at("a.txt")], "");
    assert_eq!((status, said), (2, folder.at("a.txt") + "\n"));
    assert!(err.contains("見つかりません"), "{err}");
}

#[test]
fn copies_are_whole_and_never_of_a_thing_into_itself() {
    let folder = Folder::new("cp");
    let one = folder.put("from/one", "1");
    folder.put("from/deep/two", "2");
    symlink("one", folder.0.join("from/link")).unwrap();
    fs::set_permissions(&one, std::os::unix::fs::PermissionsExt::from_mode(0o754)).unwrap();
    let (from, to) = (folder.at("from"), folder.at("to"));
    assert_eq!(ran(None, &["cp", &from, &to], "").0, 1, "a folder needs -r");
    out(&["touch", "-r", "/", &one], "");
    out(&["cp", "-a", &from, &to], "");
    assert_eq!(
        (folder.read("to/one"), folder.read("to/deep/two")),
        ("1".into(), "2".into())
    );
    assert_eq!(
        fs::read_link(folder.0.join("to/link")).unwrap(),
        Path::new("one")
    );
    let (was, is) = (
        fs::metadata(&one).unwrap(),
        fs::metadata(folder.0.join("to/one")).unwrap(),
    );
    assert_eq!((is.mode() & 0o777, is.mtime()), (0o754, was.mtime()));
    // There already: it goes into it.
    out(&["cp", "-r", &from, &to], "");
    assert_eq!(folder.read("to/from/one"), "1");
    for (a, b) in [
        (&from, folder.at("from/deep/in")),
        (&one, one.clone()),
        (&one, folder.at("from/link")),
    ] {
        let (status, _, err) = ran(None, &["cp", "-r", a, &b], "");
        assert_eq!(status, 1, "{a} {b}: {err}");
    }
    assert_eq!(folder.read("from/one"), "1", "nothing was emptied");
    // Two to a name that is no folder would leave only the last.
    let two = folder.at("from/deep/two");
    assert_eq!(ran(None, &["cp", &one, &two, &folder.at("new")], "").0, 1);
    assert_eq!(ran(None, &["mv", &one, &two, &folder.at("new")], "").0, 1);
    out(&["cp", "-n", &two, &one], "");
    assert_eq!(folder.read("from/one"), "1");
    out(&["mv", &two, &one], "");
    assert_eq!(folder.read("from/one"), "2");
    assert!(!Path::new(&two).exists());
}

#[test]
fn rm_takes_a_folder_only_when_told_and_not_what_a_link_in_it_leads_to() {
    let folder = Folder::new("rm");
    folder.put("full/deep/file", "");
    folder.put("beside/file", "kept");
    symlink(folder.0.join("beside"), folder.0.join("full/link")).unwrap();
    let full = folder.at("full");
    assert_eq!(ran(None, &["rm", &full], "").0, 1);
    assert!(Path::new(&full).exists());
    out(&["rm", "-r", &full], "");
    assert!(!Path::new(&full).exists());
    assert_eq!(folder.read("beside/file"), "kept");
    out(&["rm", "-f", &full], "");
    assert_eq!(ran(None, &["rmdir", &folder.at("beside")], "").0, 1);
    out(&["mkdir", "-p", &folder.at("x/y/z")], "");
    assert_eq!(ran(None, &["mkdir", &folder.at("x")], "").0, 1);
}

/// Only the answer is asked for here: nothing is taken away.
#[test]
fn the_place_one_is_in_and_those_above_it_are_held() {
    let here = std::env::current_dir().unwrap();
    for place in here
        .ancestors()
        .chain([Path::new("."), Path::new("/tmp/..")])
    {
        assert!(files::held(place), "{place:?}");
    }
    assert!(!files::held(&Folder::new("held").0));
}

#[test]
fn chmod_changes_only_the_bits_that_are_named() {
    for (change, mode, wanted) in [
        ("755", 0o644, Some(0o755)),
        ("u+x", 0o644, Some(0o744)),
        ("+x", 0o644, Some(0o755)),
        ("go-rw", 0o666, Some(0o600)),
        ("a=r,u+w", 0o777, Some(0o644)),
        ("a+X", 0o644, Some(0o644)),
        ("u+q", 0o644, None),
        ("99999", 0o644, None),
    ] {
        assert_eq!(files::bits(change, mode, false), wanted, "{change}");
    }
}

#[test]
fn patterns_are_read_as_grep_and_sed_read_them() {
    let at = |text: &str, kind, line: &str| {
        Pattern::new(text, kind, false)
            .unwrap()
            .find(line, 0)
            .map(|found| found[0].unwrap())
    };
    for (basic, extended, line, wanted) in [
        ("a.c", "a.c", "xabc", Some((1, 4))),
        ("^b", "^b", "ab", None),
        (r"\(ab\)\+$", "(ab)+$", "xabab", Some((1, 5))),
        (r"x\{2,3\}", "x{2,3}", "axxxx", Some((1, 4))),
        (r"cat\|dog", "cat|dog", "a dog", Some((2, 5))),
        (
            r"[^a-c[:digit:]]\?z",
            "[^a-c[:digit:]]?z",
            "1z",
            Some((1, 2)),
        ),
        (r"\bend\b", r"\bend\b", "bend end", Some((5, 8))),
        ("[]x]*あ", "[]x]*あ", "]xあ", Some((0, 5))),
    ] {
        assert_eq!(at(basic, Kind::Basic, line), wanted, "{basic}");
        assert_eq!(at(extended, Kind::Extended, line), wanted, "{extended}");
    }
    assert_eq!(at("a+b", Kind::Basic, "aab a+b"), Some((4, 7)));
    assert_eq!(at("a.*", Kind::Fixed, "ab a.*"), Some((3, 6)));
    // Ways that would double with each letter are walked once.
    assert_eq!(at("(a*)*b", Kind::Extended, &"a".repeat(2_000)), None);
    for wrong in ["(a", "a)", "[a", "+a", "a{2", r"\1"] {
        assert!(
            Pattern::new(wrong, Kind::Extended, false).is_err(),
            "{wrong}"
        );
    }
    assert!(Pattern::new("((a{900}){900}){900}", Kind::Extended, false).is_err());
    for (form, name, wanted) in [
        ("*.txt", "a.txt", true),
        ("*.txt", "a.txt2", false),
        ("a*b*c", "aXbYbc", true),
        ("[!a-c]?", "db", true),
        ("[!a-c]?", "bb", false),
        ("*", "", true),
        ("メモ*", "メモ.md", true),
    ] {
        assert_eq!(glob(form, name, false), wanted, "{form} {name}");
    }
}

#[test]
fn grep_finds_lines_and_says_when_there_are_none() {
    let folder = Folder::new("grep");
    let a = folder.put("a.txt", "one\nTwo two\nthree\nfour\n");
    folder.put("in/b.rs", "two\n");
    folder.put(".hidden", "two\n");
    let input = "one\nTwo two\nthree\n";
    assert_eq!(out(&["grep", "two"], input), "Two two\n");
    assert_eq!(out(&["grep", "-in", "TWO", &a], ""), "2:Two two\n");
    assert_eq!(
        out(&["grep", "-v", "-e", "one", "-e", "two"], input),
        "three\n"
    );
    assert_eq!(out(&["grep", "-io", "two"], input), "Two\ntwo\n");
    assert_eq!(out(&["grep", "-w", "tw"], "two tw\ntwo\n"), "two tw\n");
    assert_eq!(
        out(&["grep", "-A1", "-n", "Two", &a], ""),
        "2:Two two\n3-three\n"
    );
    assert_eq!(out(&["grep", "-c", "e", &a], ""), "2\n");
    let top = folder.at("");
    let found = out(&["grep", "-rl", "two", &top], "");
    assert_eq!(found.lines().count(), 3, "{found}");
    assert_eq!(
        out(&["grep", "-r", "--include=*.rs", "two", &top], ""),
        format!("{}:two\n", folder.at("in/b.rs"))
    );
    assert_eq!(ran(None, &["grep", "none", &a], "").0, 1);
    assert_eq!(ran(None, &["grep", "one", &folder.at("no")], "").0, 2);
    assert_eq!(ran(None, &["grep", "-E", "("], "").0, 2);
    let person = ran(Some(Screen { cols: 80 }), &["grep", "two"], "a two b\n").1;
    assert_eq!(person, "a \x1b[1;31mtwo\x1b[0m b\n");
}

#[test]
fn sed_changes_lines_and_leaves_a_file_whole() {
    let input = "one two two\nthree\nfour\n";
    for (words, wanted) in [
        (&["sed", "s/two/2/"][..], "one 2 two\nthree\nfour\n"),
        (&["sed", "s/two/2/g;s/r/R/"], "one 2 2\nthRee\nfouR\n"),
        (
            &["sed", "-E", r"s/(\w+) (\w+)/\2 \1 [&]/"],
            "two one [one two] two\nthree\nfour\n",
        ),
        (&["sed", "-n", "2,3p"], "three\nfour\n"),
        (&["sed", "2d"], "one two two\nfour\n"),
        (&["sed", "/three/,$d"], "one two two\n"),
        (&["sed", "$!d"], "four\n"),
        (&["sed", "-e", "1q"], "one two two\n"),
        (&["sed", r"s|e*$|/|"], "one two two/\nthr/\nfour/\n"),
        (&["sed", "-n", "s/two/2/2p"], "one two 2\n"),
        (&["sed", "2i before"], "one two two\nbefore\nthree\nfour\n"),
        (&["sed", "y/ot/01/"], "0ne 1w0 1w0\n1hree\nf0ur\n"),
    ] {
        assert_eq!(out(words, input), wanted, "{words:?}");
    }
    let folder = Folder::new("sed");
    let file = folder.put("file", "a\nb");
    out(&["sed", "-i", "s/b/c/", &file], "");
    assert_eq!(folder.read("file"), "a\nc");
    assert_eq!(ran(None, &["sed", "-i", "s/a/", &file], "").0, 2);
    assert_eq!(
        (
            folder.read("file").as_str(),
            fs::read_dir(&folder.0).unwrap().count()
        ),
        ("a\nc", 1)
    );
}

#[test]
fn text_goes_through_as_other_systems_have_it() {
    let input = "b 10\na 9\nb 10\nc 100\n";
    for (words, wanted) in [
        (&["sort"][..], "a 9\nb 10\nb 10\nc 100\n"),
        (&["sort", "-u", "-r"], "c 100\nb 10\na 9\n"),
        (&["sort", "-k2", "-n"], "a 9\nb 10\nb 10\nc 100\n"),
        (&["sort", "-k", "2nr"], "c 100\nb 10\nb 10\na 9\n"),
        (&["head", "-2"], "b 10\na 9\n"),
        (&["head", "-n", "-3"], "b 10\n"),
        (&["tail", "-n1"], "c 100\n"),
        (&["tail", "-n", "+4"], "c 100\n"),
        (&["cut", "-d", " ", "-f2"], "10\n9\n10\n100\n"),
        (&["cut", "-c", "3-"], "10\n9\n10\n100\n"),
        (&["tr", "a-c", "A-C"], "B 10\nA 9\nB 10\nC 100\n"),
        (&["tr", "-d", "[:digit:]\\n"], "b a b c "),
        (&["tr", "-s", "0"], "b 10\na 9\nb 10\nc 10\n"),
        (&["wc", "-l"], "4\n"),
        (&["cat"], input),
    ] {
        assert_eq!(out(words, input), wanted, "{words:?}");
    }
    assert_eq!(out(&["uniq", "-c"], "a\na\nb\n"), "      2 a\n      1 b\n");
    assert_eq!(out(&["wc"], "あ い\n"), "1 2 8\n");
    assert_eq!(out(&["seq", "3", "-1", "1"], ""), "3\n2\n1\n");
    assert_eq!(
        out(&["xargs", "-n2", "echo", "x"], "1 '2 3'\n4"),
        "x 1 2 3\nx 4\n"
    );
    assert_eq!(
        out(&["xargs", "-I{}", "echo", "<{}>"], "a b\nc\n"),
        "<a b>\n<c>\n"
    );
    assert_eq!(out(&["basename", "/a/b.txt", ".txt"], ""), "b\n");
    assert_eq!(out(&["dirname", "b.txt", "/a/b", "/"], ""), ".\n/a\n/\n");
}

#[test]
fn a_difference_is_the_fewest_lines_and_can_be_put_in_again() {
    let folder = Folder::new("diff");
    let a = folder.put("a", "1\n2\n3\n4\n5\n6\n7\n8\n9\n");
    let b = folder.put("b", "1\n2\n3\n4\nfive\n6\n7\n8\n9\n10");
    let (status, said, _) = ran(None, &["diff", "-u", &a, &b], "");
    assert_eq!(status, 1);
    let body: Vec<&str> = said.lines().skip(2).collect();
    assert_eq!(
        body,
        [
            "@@ -2,8 +2,9 @@",
            " 2",
            " 3",
            " 4",
            "-5",
            "+five",
            " 6",
            " 7",
            " 8",
            " 9",
            "+10",
            "\\ No newline at end of file"
        ]
    );
    assert_eq!(ran(None, &["diff", &a, &a], "").0, 0);
    let steps = text::steps(&[1, 2, 3, 4], &[2, 3, 9, 4]);
    assert_eq!(steps.iter().map(|step| step.0).collect::<String>(), "-  + ");
    let (status, said, _) = ran(None, &["cmp", &a, &b], "");
    assert!(status == 1 && said.contains("9 バイト目、5 行目"), "{said}");
}

#[test]
fn find_tells_things_by_name_kind_and_size() {
    let folder = Folder::new("find");
    folder.put("a.txt", "12");
    folder.put("in/b.TXT", "");
    folder.put("in/deep/c.rs", &"x".repeat(3000));
    let top = folder.at("");
    let top = top.trim_end_matches('/');
    let found = |words: &[&str]| -> Vec<String> {
        let words: Vec<&str> = ["find", top]
            .into_iter()
            .chain(words.iter().copied())
            .collect();
        out(&words, "")
            .lines()
            .map(|line| line[top.len()..].trim_start_matches('/').to_string())
            .collect()
    };
    assert_eq!(
        found(&["-type", "f"]),
        ["a.txt", "in/b.TXT", "in/deep/c.rs"]
    );
    assert_eq!(found(&["-iname", "*.txt", "-not", "-empty"]), ["a.txt"]);
    assert_eq!(found(&["-type", "f", "-size", "+2k"]), ["in/deep/c.rs"]);
    assert_eq!(
        found(&["-mindepth", "1", "-maxdepth", "1"]),
        ["a.txt", "in"]
    );
    let (status, _, said) = ran(None, &["find", top, "-name"], "");
    assert!(status == 2 && said.contains("値がありません"), "{said}");
    // A word that is not known is not passed over: another may delete.
    assert_eq!(ran(None, &["find", top, "-newname", "x"], "").0, 2);
    assert!(found(&["-name", "b.TXT", "-delete"]).is_empty());
    assert_eq!(found(&["-type", "f"]), ["a.txt", "in/deep/c.rs"]);
}

#[test]
fn times_are_those_of_the_clock_on_the_wall() {
    for (zone, wanted) in [
        ("<+09>-09", 32_400),
        ("JST-9", 32_400),
        ("<-0330>+03:30", -12_600),
        ("UTC0", 0),
    ] {
        assert_eq!(show::offset(zone), Some(wanted), "{zone}");
    }
    assert_eq!(show::offset("Asia/Tokyo"), None);
    // The test's own zone is not changed: it is one for all the threads.
    let ahead = show::moment(0).ahead;
    let at = |local: i64| other::dated("%F %T %a", local - ahead).ok().unwrap();
    assert_eq!(at(951_782_399), "2000-02-28 23:59:59 月");
    assert_eq!(at(951_868_800), "2000-03-01 00:00:00 水");
    assert_eq!(at(-1), "1969-12-31 23:59:59 水");
    for (size, wanted) in [
        (812, "812"),
        (1229, "1.2K"),
        (34 << 20, "34M"),
        (10_189, "10K"),
    ] {
        assert_eq!(show::human(size), wanted);
    }
}

#[test]
fn what_does_not_lie_on_the_disk_is_said_to_be_gone_after_a_restart() {
    let folder = Folder::new("df");
    let place = folder.at("");
    let (status, out, _) = ran(Some(Screen { cols: 80 }), &["df", &place], "");
    assert!(status == 0 && out.contains("起動し直すと消える"), "{out}");
    // A program is not told a number that would be wrong.
    let (status, out, err) = ran(None, &["df", &place], "");
    assert!(status == 1 && out.lines().count() == 1 && err.contains("ディスクの上にない"));
}
