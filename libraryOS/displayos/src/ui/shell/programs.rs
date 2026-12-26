//! The programs behind custom panels, told apart by what they hold.
//!
//! A panel names a program by its file, and a file can be written over. So a
//! panel that took a program remembers which content it took
//! (`ShellCodeV1`), and the content stays in memory (`ShellModulesV1`) for as
//! long as something in effect, on trial, in the record of changes or among
//! the definitions that worked still names it. Going back to a definition
//! goes back to its computation, whatever the file holds now.
//!
//! On the disk each program is a named file of its own, because one file
//! takes less than 4 KiB, and the saved composition (`shell.json`) names
//! them. A save writes the new programs into files the composition on the
//! disk does not name, and then the composition once (`shell_save_plan`):
//! until that last write is confirmed, the disk holds the composition saved
//! before with all its programs. What a start finds incomplete after all is
//! replaced by the definition that worked before it (`shell_saved_whole`).

extern crate alloc;

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use super::config::ShellConfigV1;
use super::custom::{SHELL_CUSTOM_PANELS, ShellCustomPanelV1, ShellNameV1};

/// Which content of its program file a panel runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShellCodeV1(u64);

impl ShellCodeV1 {
    /// Nothing was read yet, or there was nothing to read.
    pub const NONE: Self = Self(0);

    /// The code of a module: FNV-1a over its bytes. It tells the user's own
    /// programs apart; StorageOS checks each file against its own digest.
    pub fn of(module: &[u8]) -> Self {
        let sum = module.iter().fold(0xCBF2_9CE4_8422_2325u64, |sum, byte| {
            (sum ^ u64::from(*byte)).wrapping_mul(0x0000_0100_0000_01B3)
        });
        Self(sum.max(1))
    }

    pub const fn is_none(self) -> bool {
        self.0 == 0
    }
}

/// The modules in memory, by their codes.
pub struct ShellModulesV1 {
    kept: Vec<(ShellCodeV1, Arc<[u8]>)>,
}

impl ShellModulesV1 {
    pub const EMPTY: Self = Self { kept: Vec::new() };

    pub fn get(&self, code: ShellCodeV1) -> Option<Arc<[u8]>> {
        self.kept
            .iter()
            .find(|(kept, _)| *kept == code)
            .map(|(_, module)| Arc::clone(module))
    }

    /// Keeps `module` and gives its code; `NONE` without memory for it.
    pub fn put(&mut self, module: &[u8]) -> ShellCodeV1 {
        let code = ShellCodeV1::of(module);
        if self.get(code).is_none() {
            if self.kept.try_reserve(1).is_err() {
                return ShellCodeV1::NONE;
            }
            self.kept.push((code, Arc::from(module)));
        }
        code
    }

    /// Forgets every module `used` does not ask for.
    pub fn retain(&mut self, used: impl Fn(ShellCodeV1) -> bool) {
        self.kept.retain(|(code, _)| used(*code));
    }
}

/// What a program may take: its module, its memory, and the fuel of one
/// sample. The runtime keeps to the same (`ui::shell_programs`).
pub const SHELL_PROGRAM_MODULE_MAX: usize = 64 * 1024;
pub const SHELL_PROGRAM_MEMORY_MAX: usize = 64 * 1024;
pub const SHELL_PROGRAM_FUEL: u64 = 20_000;

// ---- on the disk ------------------------------------------------------------------

/// Files there are for programs: those of a composition with three panels
/// and what each goes back to, twice over, so that a save always finds files
/// the composition on the disk does not name, and as many again for one
/// whose outcome is not known.
pub const SHELL_PROGRAM_FILES: u8 = 6 * 3;
/// The most a saved program may hold: one named-file request without the
/// name.
pub const SHELL_PROGRAM_SAVED_MAX: usize = 4096 - 2 - "shell.program.00".len();
/// The most the saved composition may hold, by the same rule.
const SETTINGS_MAX: usize = 4096 - 2 - super::config::SHELL_SETTINGS_FILE.len();

/// The name of program file `file` on the disk.
pub fn shell_program_file(file: u8) -> String {
    alloc::format!("shell.program.{file:02}")
}

/// A program as the saved composition names it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShellStoredV1 {
    pub file: u8,
    pub bytes: u32,
    pub code: ShellCodeV1,
}

impl ShellStoredV1 {
    /// Whether `module` is the content this names.
    pub fn holds(&self, module: &[u8]) -> bool {
        module.len() == self.bytes as usize && ShellCodeV1::of(module) == self.code
    }

    /// The file did not give what this names. It stays the composition's on
    /// the disk, and its content is written anew by the next save.
    pub fn lost(&mut self) {
        self.bytes = 0;
    }

    /// `<file> <bytes> <code>`, as the settings file has it.
    pub(super) fn parse(text: &str) -> Option<Self> {
        let mut words = text.split(' ');
        let stored = Self {
            file: words.next()?.parse().ok()?,
            bytes: words.next()?.parse().ok()?,
            code: ShellCodeV1(u64::from_str_radix(words.next()?, 16).ok()?),
        };
        let fits = stored.file < SHELL_PROGRAM_FILES
            && stored.bytes as usize <= SHELL_PROGRAM_SAVED_MAX
            && !stored.code.is_none();
        (fits && words.next().is_none()).then_some(stored)
    }

    pub(super) fn text(&self) -> String {
        alloc::format!("{} {} {:016x}", self.file, self.bytes, self.code.0)
    }
}

/// What is saved: the composition, for each of its panels with a program the
/// definition that worked before it, and where the programs of both lie.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShellSavedV1 {
    pub config: ShellConfigV1,
    pub before: [ShellCustomPanelV1; SHELL_CUSTOM_PANELS],
    pub stored: Vec<ShellStoredV1>,
}

impl ShellSavedV1 {
    /// A composition without anything beside it.
    pub const fn of(config: ShellConfigV1) -> Self {
        Self {
            config,
            before: [ShellCustomPanelV1::EMPTY; SHELL_CUSTOM_PANELS],
            stored: Vec::new(),
        }
    }

    pub(super) fn stored_as(&self, code: ShellCodeV1) -> Option<&ShellStoredV1> {
        self.stored.iter().find(|stored| stored.code == code)
    }
}

/// Why a composition is not saved.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellSaveRefusedV1 {
    /// A program is larger than a file of the disk takes.
    ProgramTooLarge,
    /// No text, or no file, for it.
    NoRoom,
}

/// The writes of one save, in their order: the programs that are not on the
/// disk yet, and then the composition that names them.
pub struct ShellSavePlanV1 {
    pub programs: Vec<(u8, Arc<[u8]>)>,
    pub text: String,
    pub stored: Vec<ShellStoredV1>,
}

/// What a save of `config` writes to a disk whose composition names
/// `on_disk`. `before` gives the definition that worked before a panel.
pub fn shell_save_plan(
    config: &ShellConfigV1,
    before: impl Fn(&ShellCustomPanelV1) -> Option<ShellCustomPanelV1>,
    module: impl Fn(ShellCodeV1) -> Option<Arc<[u8]>>,
    on_disk: &[ShellStoredV1],
) -> Result<ShellSavePlanV1, ShellSaveRefusedV1> {
    use ShellSaveRefusedV1::{NoRoom, ProgramTooLarge};
    // A trial and what it stands for is not part of what is saved.
    let mut saved = ShellSavedV1::of(config.settled());
    let mut programs: Vec<(u8, Arc<[u8]>)> = Vec::new();
    let mut store = |saved: &mut ShellSavedV1, code: ShellCodeV1| {
        // A panel whose file was never there is saved without its program.
        let Some(module) = module(code).filter(|_| saved.stored_as(code).is_none()) else {
            return Ok(());
        };
        if module.len() > SHELL_PROGRAM_SAVED_MAX {
            return Err(ProgramTooLarge);
        }
        let file = match on_disk.iter().find(|stored| stored.holds(&module)) {
            Some(stored) => stored.file,
            None => {
                let file = (0..SHELL_PROGRAM_FILES)
                    .find(|file| {
                        on_disk.iter().all(|stored| stored.file != *file)
                            && programs.iter().all(|(taken, _)| taken != file)
                    })
                    .ok_or(NoRoom)?;
                programs.push((file, Arc::clone(&module)));
                file
            }
        };
        saved.stored.push(ShellStoredV1 {
            file,
            bytes: module.len() as u32,
            code,
        });
        Ok(())
    };
    for panel in saved.config.custom {
        store(&mut saved, panel.code)?;
    }
    let mut text = String::new();
    super::settings_file::write_shell_saved_json(&saved, &mut text).map_err(|_| NoRoom)?;
    if text.len() > SETTINGS_MAX {
        return Err(NoRoom);
    }
    // What the panels go back to comes along where there is room for it.
    let whole = saved.clone();
    for (slot, panel) in whole.config.custom.iter().enumerate() {
        let Some(old) = before(panel).filter(|_| !panel.program.is_empty()) else {
            continue;
        };
        if store(&mut saved, old.code).is_ok() {
            saved.before[slot] = old;
        }
    }
    let mut longer = String::new();
    if super::settings_file::write_shell_saved_json(&saved, &mut longer).is_ok()
        && longer.len() <= SETTINGS_MAX
    {
        text = longer;
    } else {
        saved = whole;
    }
    programs.retain(|(file, _)| saved.stored.iter().any(|stored| stored.file == *file));
    Ok(ShellSavePlanV1 {
        programs,
        text,
        stored: saved.stored,
    })
}

/// A panel of the saved composition whose program did not come with it, and
/// whether the definition before it stands in its place.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShellUnpairedV1 {
    pub id: ShellNameV1,
    pub replaced: bool,
}

/// The saved composition with every panel whole: one whose program is
/// missing or is not what was saved gives its place to the definition that
/// worked before it, or stays and says that its program is not there.
pub fn shell_saved_whole(
    saved: &ShellSavedV1,
    has: impl Fn(ShellCodeV1) -> bool,
) -> (ShellConfigV1, Vec<ShellUnpairedV1>) {
    let mut config = saved.config;
    let mut unpaired = Vec::new();
    let whole = |panel: &ShellCustomPanelV1| {
        panel.program.is_empty() || (!panel.code.is_none() && has(panel.code))
    };
    for (panel, before) in config.custom.iter_mut().zip(&saved.before) {
        if !panel.is_defined() || whole(panel) {
            continue;
        }
        let replaced = before.id == panel.id && whole(before);
        unpaired.push(ShellUnpairedV1 {
            id: panel.id,
            replaced,
        });
        if replaced {
            *panel = *before;
        } else {
            panel.code = ShellCodeV1::NONE;
        }
    }
    (config, unpaired)
}
