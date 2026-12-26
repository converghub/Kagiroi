//! What the system image has to start, as a list: the pure part.
//!
//! There is no call that lists a directory of the image. What there is, is
//! the image's record of its regular files (one line each: digest, size,
//! path), made when it was built, and the `.desktop` files among them. The
//! list is read from those.

use alloc::string::String;
use alloc::vec::Vec;

/// Where programs are looked for by name, in this order.
pub const BIN_DIRS: [&str; 5] = [
    "/usr/local/bin/",
    "/usr/bin/",
    "/bin/",
    "/usr/sbin/",
    "/sbin/",
];
pub use libos_common::spawn_policy::DAWN_BROWSER_ELF_PATH as CHROMIUM_ELF;
const DESKTOP_DIR: &str = "/usr/share/applications/";
const DESKTOP_END: &str = ".desktop";
/// The settings that programs declare, in the form GLib reads. An image that
/// has only their sources (`*.gschema.xml`) is without it.
const SETTINGS: &str = "/usr/share/glib-2.0/schemas/gschemas.compiled";
/// Applications that end before they show a window when `SETTINGS` is not
/// there.
const NEED_SETTINGS: [&str; 1] = ["org.gtk.WidgetFactory4"];
/// Programs and `.desktop` files kept at most: far more than an image has.
pub const PROGRAMS_MAX: usize = 1024;
pub const APPS_MAX: usize = 24;

/// A regular file of one of `BIN_DIRS`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Program {
    pub path: String,
    pub digest: [u8; 32],
    pub size: usize,
}

impl Program {
    pub fn name(&self) -> &str {
        base_name(&self.path)
    }
}

/// An application with a window, from its `.desktop` file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct App {
    /// The name of its `.desktop` file, which is its application id.
    pub id: String,
    pub title: String,
    /// The program's path in the image.
    pub path: String,
}

/// The last part of a path.
pub fn base_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// Reads the image's record as it comes in, in pieces of any size, and
/// keeps the programs and where the `.desktop` files are.
pub struct Record {
    part: Vec<u8>,
    pub programs: Vec<Program>,
    pub desktop: Vec<String>,
    /// Whether the image has `SETTINGS`.
    settings: bool,
}

impl Record {
    pub const fn new() -> Self {
        Self {
            part: Vec::new(),
            programs: Vec::new(),
            desktop: Vec::new(),
            settings: false,
        }
    }

    pub fn take(&mut self, bytes: &[u8]) {
        let mut rest = bytes;
        while let Some(end) = rest.iter().position(|b| *b == b'\n') {
            self.part.extend_from_slice(&rest[..end]);
            rest = &rest[end + 1..];
            self.line();
        }
        self.part.extend_from_slice(rest);
    }

    /// The record is at its end.
    pub fn end(&mut self) {
        self.line();
    }

    fn line(&mut self) {
        let line = core::mem::take(&mut self.part);
        let Some((digest, size, path)) = parse_line(&line) else {
            return;
        };
        if path == SETTINGS {
            self.settings = true;
        } else if path.starts_with(DESKTOP_DIR)
            && path.ends_with(DESKTOP_END)
            && self.desktop.len() < APPS_MAX
        {
            self.desktop.push(String::from(path));
        } else if (libos_common::spawn_policy::is_chromium_browser_elf(path)
            || path == libos_common::spawn_policy::DAWN_FIREFOX_ESR_ELF
            || path == libos_common::spawn_policy::OFFICIAL_CODEX_AARCH64_PATH
            || BIN_DIRS.iter().any(|dir| {
                path.strip_prefix(dir)
                    .is_some_and(|name| !name.contains('/'))
            }))
            && self.programs.len() < PROGRAMS_MAX
        {
            self.programs.push(Program {
                path: String::from(path),
                digest,
                size,
            });
        }
    }

    /// The program called `name`: a path as it stands, a bare name in the
    /// first of `BIN_DIRS` that has it.
    pub fn find(&self, name: &str) -> Option<&Program> {
        self.find_as_named(name).or_else(|| {
            // The image has these as links, which its record leaves out.
            let target = match base_name(name) {
                "python" | "python3" => "python3.11",
                "sh" => "bash",
                "awk" => "gawk",
                "g++" | "c++" | "g++-12"
                    if name.strip_prefix("/usr/bin/").unwrap_or(name) == base_name(name) =>
                {
                    "/usr/bin/aarch64-linux-gnu-g++-12"
                }
                _ => return None,
            };
            self.find_as_named(target)
        })
    }

    fn find_as_named(&self, name: &str) -> Option<&Program> {
        if name.starts_with('/') {
            return self.programs.iter().find(|program| program.path == name);
        }
        BIN_DIRS.iter().find_map(|dir| {
            self.programs
                .iter()
                .find(|program| program.path.strip_prefix(dir) == Some(name))
        })
    }
}

impl Default for Record {
    fn default() -> Self {
        Self::new()
    }
}

fn parse_line(line: &[u8]) -> Option<([u8; 32], usize, &str)> {
    let line = core::str::from_utf8(line).ok()?.trim();
    let mut parts = line.splitn(3, ' ');
    let (hex, size, path) = (parts.next()?, parts.next()?, parts.next()?);
    if hex.len() != 64 || !hex.is_ascii() || !path.starts_with('/') {
        return None;
    }
    let mut digest = [0; 32];
    for (at, byte) in digest.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&hex[at * 2..at * 2 + 2], 16).ok()?;
    }
    Some((digest, size.parse().ok()?, path))
}

/// The application of a `.desktop` file at `path`: what it is called and
/// which program starts it. `None` when it is not meant to be listed, or
/// its program or what that needs is not in the image.
pub fn parse_desktop(path: &str, text: &str, record: &Record) -> Option<App> {
    let id = base_name(path).strip_suffix(DESKTOP_END)?;
    if NEED_SETTINGS.contains(&id) && !record.settings {
        return None;
    }
    let (mut title, mut exec, mut listed, mut own) = (None, None, true, false);
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') {
            own = line == "[Desktop Entry]";
            continue;
        }
        let Some((key, value)) = line.split_once('=').filter(|_| own) else {
            continue;
        };
        match key.trim() {
            "Name" => title = Some(value.trim()),
            "Exec" => exec = value.split_whitespace().next(),
            "Type" => listed &= value.trim() == "Application",
            "NoDisplay" | "Hidden" | "Terminal" => listed &= value.trim() != "true",
            _ => {}
        }
    }
    let exec = exec?;
    // Debian's desktop launcher is a shell script. A Dawn graphical launch
    // verifies and starts an ELF directly; keep the package's desktop id.
    let program = if id == "chromium" && matches!(exec, "chromium" | "/usr/bin/chromium") {
        record.find(CHROMIUM_ELF)
    } else if id == "google-chrome" && exec == "/usr/bin/google-chrome-stable" {
        record.find(libos_common::spawn_policy::GOOGLE_CHROME_STABLE_ELF)
    } else {
        record.find(exec)
    }
    .filter(|_| listed)?;
    Some(App {
        id: String::from(id),
        title: String::from(title?),
        path: program.path.clone(),
    })
}

/// The installed browser to receive a private CLI sign-in link. Match both
/// parts of the identity admitted by OrchestratorOS. Display names and other
/// applications pointing at the same executable do not select the recipient.
pub(crate) fn codex_login_browser(apps: &[App]) -> Option<&App> {
    use libos_common::spawn_policy::{
        DAWN_BROWSER_ELF_PATH, DAWN_FIREFOX_ESR_ELF, GOOGLE_CHROME_STABLE_ELF,
    };
    [
        ("firefox-esr", DAWN_FIREFOX_ESR_ELF),
        ("google-chrome", GOOGLE_CHROME_STABLE_ELF),
        ("chromium", DAWN_BROWSER_ELF_PATH),
    ]
    .into_iter()
    .find_map(|(id, path)| apps.iter().find(|app| app.id == id && app.path == path))
}

/// The application a person means by `name`: its title or the name of its
/// program or its id, case aside.
pub fn find_app<'a>(apps: &'a [App], name: &str) -> Option<&'a App> {
    let same = |text: &str| text.eq_ignore_ascii_case(name);
    apps.iter()
        .find(|app| same(&app.title) || same(base_name(&app.path)) || same(&app.id))
}

/// The line that opens an installed package: `rest` is what follows `open`, a
/// package's title or its name and then what is for the program. `installed`
/// holds each title with its line, which ends in the package's name.
pub fn installed_line<'a>(
    installed: impl IntoIterator<Item = (&'a str, &'a str)>,
    rest: &str,
) -> Option<String> {
    let rest = rest.trim();
    installed.into_iter().find_map(|(title, line)| {
        [title, line.rsplit(' ').next()?]
            .into_iter()
            .find_map(|known| {
                let args = rest.get(known.len()..)?;
                (rest[..known.len()].eq_ignore_ascii_case(known)
                    && (args.is_empty() || args.starts_with([' ', '\t'])))
                .then(|| alloc::format!("{line}{args}"))
            })
    })
}

/// Programs for a terminal that are offered by name: what they are called
/// and the line that runs them. Listed when the image has them.
pub const TERMINAL_PROGRAMS: [(&str, &str, &str); 5] = [
    ("wsk", "Windows アプリ", "wsk"),
    ("kapp", "EXE・ELF 一覧", "run kapp --list"),
    ("python3.11", "Python", "run python3.11 -q"),
    ("bash", "Bash", "run bash --noediting --norc --noprofile"),
    ("git", "Git version", "run git --version"),
];
