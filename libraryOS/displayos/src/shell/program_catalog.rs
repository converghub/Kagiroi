//! What the system image has to start, read once and kept (`program_list`).
//!
//! The image's record is 1.4 MB and is read through a call that gives 4 KiB
//! at a time. It is read a little per shell step once the desktop is up, so
//! that nobody waits for it; a command that needs it before it is whole has
//! the rest read there and then.

use super::program_list::{self, App, Program, Record};
use crate::ui::shell::{ShellCommandV1, ShellInstalledV1, ShellOfferV1};
use crate::util::sync::Mutex;
use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// The image's record of its regular files.
const RECORD: &str = "/opt/kagiroi/rootfs-file-digests-v1.txt";
const CHUNK: usize = 4096;
/// Reads in one shell step.
const STEP_READS: usize = 8;
const DESKTOP_MAX: usize = 16 * 1024;

enum Progress {
    Reading { offset: usize },
    Done,
}

struct Catalog {
    progress: Progress,
    record: Record,
    apps: Vec<App>,
    /// What the image has, and what the package store has beside it.
    image: Vec<ShellOfferV1>,
    installed: Vec<ShellOfferV1>,
    /// Both, as the command palette offers them. A new list is made when one
    /// of them changes; an open palette may still show the old one.
    offered: &'static [ShellOfferV1],
}

static CATALOG: Mutex<Catalog> = Mutex::new(Catalog {
    progress: Progress::Reading { offset: 0 },
    record: Record::new(),
    apps: Vec::new(),
    image: Vec::new(),
    installed: Vec::new(),
    offered: &[],
});

impl Catalog {
    /// Reads on, `reads` pieces at most.
    fn read(&mut self, reads: usize) {
        let mut buf = [0u8; CHUNK];
        for _ in 0..reads {
            let Progress::Reading { offset } = &mut self.progress else {
                return;
            };
            match ioos::elf::read_rootfs_at_kernel_first(RECORD, *offset, &mut buf) {
                Ok(n) if n > 0 => {
                    *offset += n;
                    self.record.take(&buf[..n.min(CHUNK)]);
                }
                _ => self.finish(),
            }
        }
    }

    fn finish(&mut self) {
        self.progress = Progress::Done;
        self.record.end();
        for path in core::mem::take(&mut self.record.desktop) {
            let app = read_text(&path)
                .and_then(|text| program_list::parse_desktop(&path, &text, &self.record));
            self.apps.extend(app);
        }
        self.apps.sort_by(|a, b| a.title.cmp(&b.title));
        let mut offered = Vec::new();
        for app in &self.apps {
            let line = format!("open {}", program_list::base_name(&app.path));
            offered.extend(offer(&app.title, &line));
        }
        for (program, title, line) in program_list::TERMINAL_PROGRAMS {
            if self.record.find(program).is_some() {
                offered.extend(offer(title, line));
            }
        }
        self.image = offered;
        self.offer();
        crate::serial_println!(
            "[SHELL] program list read programs={} apps={}",
            self.record.programs.len(),
            self.apps.len()
        );
    }

    fn offer(&mut self) {
        let all: Vec<ShellOfferV1> = self.installed.iter().chain(&self.image).copied().collect();
        self.offered = Box::leak(all.into_boxed_slice());
    }

    /// With the whole record read.
    fn whole(&mut self) -> &mut Self {
        while matches!(self.progress, Progress::Reading { .. }) {
            self.read(STEP_READS);
        }
        self
    }
}

fn offer(title: &str, line: &str) -> Option<ShellOfferV1> {
    ShellOfferV1::new(title, ShellCommandV1::new(line)?)
}

fn read_text(path: &str) -> Option<String> {
    let mut bytes = Vec::new();
    let mut buf = [0u8; CHUNK];
    while bytes.len() < DESKTOP_MAX {
        match ioos::elf::read_rootfs_at_kernel_first(path, bytes.len(), &mut buf) {
            Ok(0) => break,
            Ok(n) => bytes.extend_from_slice(&buf[..n.min(CHUNK)]),
            Err(_) if bytes.is_empty() => return None,
            Err(_) => break,
        }
    }
    String::from_utf8(bytes).ok()
}

/// Once per shell step while nothing presses.
pub(crate) fn tick() {
    if let Some(mut catalog) = CATALOG.try_lock() {
        catalog.read(STEP_READS);
    }
}

/// Whether the list is still being read.
pub(crate) fn reading() -> bool {
    CATALOG
        .try_lock()
        .is_some_and(|catalog| matches!(catalog.progress, Progress::Reading { .. }))
}

/// What the command palette offers besides the person's own entries.
pub(crate) fn offered() -> &'static [ShellOfferV1] {
    CATALOG.lock().offered
}

/// The programs of the package store: what each is called, and the line that
/// opens it. One whose name can not be shown goes by its line's last word.
pub(crate) fn set_installed(programs: &[ShellInstalledV1]) {
    let installed: Vec<ShellOfferV1> = programs
        .iter()
        .filter_map(|ShellInstalledV1 { title, line, .. }| {
            offer(title, line).or_else(|| offer(line.rsplit(' ').next()?, line))
        })
        .collect();
    let mut catalog = CATALOG.lock();
    if catalog.installed != installed {
        catalog.installed = installed;
        catalog.offer();
    }
}

pub(crate) fn installed() -> Vec<ShellOfferV1> {
    CATALOG.lock().installed.clone()
}

/// The digest the image records for a program, and its size.
pub(crate) fn digest(path: &str) -> Option<([u8; 32], usize)> {
    let mut catalog = CATALOG.lock();
    catalog
        .whole()
        .record
        .find(path)
        .map(|program| (program.digest, program.size))
}

pub(crate) fn find_program(name: &str) -> Option<Program> {
    CATALOG.lock().whole().record.find(name).cloned()
}

pub(crate) fn find_app(name: &str) -> Option<App> {
    program_list::find_app(&CATALOG.lock().whole().apps, name).cloned()
}

pub(crate) fn codex_login_browser() -> Option<App> {
    program_list::codex_login_browser(&CATALOG.lock().whole().apps).cloned()
}

/// Whether a program of the image is one of the applications with a window.
pub(crate) fn app_of(path: &str) -> Option<App> {
    CATALOG
        .lock()
        .whole()
        .apps
        .iter()
        .find(|app| app.path == path)
        .cloned()
}

pub(crate) fn apps() -> Vec<App> {
    CATALOG.lock().whole().apps.clone()
}

/// The names of the programs that start with `prefix`, each once.
pub(crate) fn names(prefix: &str) -> Vec<String> {
    let mut names: Vec<String> = CATALOG
        .lock()
        .whole()
        .record
        .programs
        .iter()
        .map(Program::name)
        .filter(|name| name.starts_with(prefix))
        .map(String::from)
        .collect();
    names.sort();
    names.dedup();
    names
}

/// How a program starts: whether it is one this system can start itself.
pub(crate) enum Kind {
    Elf,
    /// A script, and the line that names its interpreter.
    Script(String),
    Other,
}

pub(crate) fn kind(path: &str) -> Option<Kind> {
    let mut head = [0u8; 128];
    let n = ioos::elf::read_rootfs_at_kernel_first(path, 0, &mut head).ok()?;
    let head = &head[..n.min(128)];
    Some(if head.starts_with(b"\x7fELF") {
        Kind::Elf
    } else if let Some(line) = head.strip_prefix(b"#!") {
        let end = line.iter().position(|b| *b == b'\n').unwrap_or(line.len());
        Kind::Script(String::from_utf8_lossy(&line[..end]).trim().into())
    } else {
        Kind::Other
    })
}
