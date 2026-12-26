//! The editable composition lives in the session filesystem as JSON
//! (`shell.json`). Durable saves and cold restores go through StorageOS's
//! acknowledged named-file channel. A disk that has only the text form saved
//! before (`shell.conf`) is read once at boot; the next save writes JSON.
//!
//! The programs of the user's panels are files of their own, written before
//! the composition that names them and read after it
//! (`ui::shell::programs`). One request is under way at a time.

use alloc::format;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};

use crate::storage::persistence::{self, Completion, Error};
use crate::ui::shell::{
    self, ShellConfigV1, ShellNoticeKindV1, ShellNoticeOpenV1, ShellSavePlanV1, ShellSaveRefusedV1,
    ShellSavedV1, ShellStoredV1,
};
use abi::storage_channel::StorageFileRejectionV1;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Media {
    Unknown,
    Ready,
    SessionOnly,
    Failed,
}

/// What StorageOS was asked for and has not answered yet.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Asked {
    Load,
    LoadProgram(ShellStoredV1),
    SaveProgram,
    Save,
}

/// A save under way: the programs up to `at` are on the disk.
struct Writing {
    plan: ShellSavePlanV1,
    at: usize,
}

/// The composition the boot brought, whose programs are being read.
struct Coming {
    saved: ShellSavedV1,
    /// The composition's generation when it was put into effect.
    generation: u64,
    at: usize,
    programs: Vec<Vec<u8>>,
}

struct Store {
    media: Media,
    asked: Option<Asked>,
    /// The composition on the disk was asked for and the answer is known:
    /// `on_disk` are the program files it names.
    read: bool,
    on_disk: Vec<ShellStoredV1>,
    coming: Option<Coming>,
    pending_save: Option<ShellConfigV1>,
    writing: Option<Writing>,
    first_sample: bool,
    unmounted: bool,
    /// The boot's read asks for the text form saved before JSON: the disk
    /// had no JSON file.
    legacy: bool,
}

impl Store {
    fn saving(&self) -> bool {
        self.pending_save.is_some() || self.writing.is_some()
    }

    fn give_up_save(&mut self) -> bool {
        let saving = self.saving();
        self.pending_save = None;
        self.writing = None;
        saving
    }
}

static STORE: crate::util::sync::Mutex<Store> = crate::util::sync::Mutex::new(Store {
    media: Media::Unknown,
    asked: None,
    read: false,
    on_disk: Vec::new(),
    coming: None,
    pending_save: None,
    writing: None,
    first_sample: true,
    unmounted: false,
    legacy: false,
});
static REDRAW: AtomicBool = AtomicBool::new(false);

/// The shell's mount controls also suspend and resume explicitly queued
/// composition writes. StorageOS still validates every request.
pub fn set_unmounted(unmounted: bool) {
    let mut store = STORE.lock();
    store.unmounted = unmounted;
    if !unmounted && store.media == Media::SessionOnly {
        store.media = Media::Unknown;
        store.read = false;
    }
    drop(store);
    crate::ui::shell_feed::request_refresh();
}

/// Whether the composition is to be saved and not with StorageOS yet: what
/// is less urgent lets it go first.
pub(crate) fn save_waits() -> bool {
    let store = STORE.lock();
    store.saving() && !store.unmounted && matches!(store.media, Media::Unknown | Media::Ready)
}

pub enum Kept {
    Queued,
    SessionOnly,
}

/// What is written of a composition: how the terminals stand now is saved
/// with it. Whatever writes one that is in effect writes this.
fn config_to_save(cfg: ShellConfigV1) -> ShellConfigV1 {
    ShellConfigV1 {
        arrangement: shell::shell_arrangement_to_save(crate::shell::terminal_sessions::arrangement),
        ..cfg
    }
}

/// Queues `cfg` for the disk. Refused, it leaves the save before as it is.
pub fn save(cfg: &ShellConfigV1) -> Result<Kept, ShellSaveRefusedV1> {
    let cfg = config_to_save(*cfg);
    let mut store = STORE.lock();
    let plan = shell::shell_save_plan_now(&cfg, &store.on_disk)?;
    libos_common::fs::global_fs()
        .write_all(shell::SHELL_SETTINGS_FILE, plan.text.as_bytes())
        .map_err(|_| ShellSaveRefusedV1::NoRoom)?;
    shell::note_saved_programs(&plan.stored);
    if store.media == Media::SessionOnly {
        return Ok(Kept::SessionOnly);
    }
    if store.media == Media::Failed {
        // Only a new, explicit save retries a failed or ambiguous operation.
        store.media = Media::Unknown;
    }
    // A save under way that has not reached the composition gives way.
    if store.asked != Some(Asked::Save) {
        store.writing = None;
    }
    store.pending_save = Some(cfg);
    drop(store);
    crate::ui::shell_feed::request_refresh();
    Ok(Kept::Queued)
}

pub fn save_report(saved: Result<Kept, ShellSaveRefusedV1>) -> &'static str {
    match saved {
        Ok(Kept::Queued) => "構成を保存に回しました。ディスクの確認を待っています。\n",
        Ok(Kept::SessionOnly) => "構成はこの起動の間だけ保ちます。ディスクが使えません。\n",
        Err(ShellSaveRefusedV1::ProgramTooLarge) => {
            "shell: 計算プログラムが大きすぎるので保存していません（1 つ 4078 バイトまで）\n"
        }
        Err(ShellSaveRefusedV1::NoRoom) => "shell: 保存できませんでした\n",
    }
}

/// Whether a saved composition still has to reach the disk, and whether the
/// last storage operation ended without a confirmation.
pub(crate) fn save_state() -> (bool, bool) {
    let store = STORE.lock();
    (store.saving(), store.media == Media::Failed)
}

/// A saved composition in either form: JSON, or the text form before it.
fn parse(bytes: &[u8]) -> Option<ShellSavedV1> {
    shell::parse_shell_saved(core::str::from_utf8(bytes).ok()?).ok()
}

/// The name the boot's read asks StorageOS for.
fn read_name(store: &Store) -> &'static str {
    if store.legacy {
        shell::SHELL_CONFIG_FILE
    } else {
        shell::SHELL_SETTINGS_FILE
    }
}

/// What the bar says of an answer.
type Said = (ShellNoticeKindV1, &'static str);

/// Called after the channel has checked the request sequence, attachment,
/// file-name digest, payload digest and the StorageOS completion receipt.
pub(crate) fn completed(generation: u64, result: Result<Completion, Error>) {
    use ShellNoticeKindV1::{Attention, Ok as Success};
    let mut store = STORE.lock();
    let Some(asked) = store.asked.take() else {
        return;
    };
    let rejection = match &result {
        Ok(Completion::Rejected { reason, .. }) => StorageFileRejectionV1::from_code(*reason),
        _ => None,
    };
    store.media = Media::Ready;
    store.read |= asked == Asked::Load;
    let notice = match (asked, result) {
        (_, _) if rejection == Some(StorageFileRejectionV1::DeviceUnavailable) => {
            store.media = Media::SessionOnly;
            // Nor do the programs that were still to be read come.
            if let Some(coming) = store.coming.as_mut() {
                coming.at = coming.saved.stored.len();
            }
            store.give_up_save().then_some((
                Attention,
                "ディスクがないので、構成はこの起動の間だけ保ちます",
            ))
        }
        (
            Asked::SaveProgram,
            Ok(Completion::File {
                content: None,
                receipt,
            }),
        ) => {
            crate::trace::klog2::emit_storage_file_completed(&receipt);
            if let Some(writing) = store.writing.as_mut() {
                writing.at += 1;
            }
            None
        }
        (
            Asked::Save,
            Ok(Completion::File {
                content: None,
                receipt,
            }),
        ) => {
            crate::trace::klog2::emit_storage_file_completed(&receipt);
            if let Some(writing) = store.writing.take() {
                store.on_disk = writing.plan.stored;
            }
            store.legacy = false;
            Some((Success, "構成をディスクに保存しました"))
        }
        (
            Asked::Load,
            Ok(Completion::File {
                content: Some(bytes),
                receipt,
            }),
        ) => loaded(&mut store, generation, &bytes, &receipt),
        // No JSON file: the text form saved before it is asked for next.
        (Asked::Load, _) if rejection == Some(StorageFileRejectionV1::FileNotFound) => {
            store.on_disk.clear();
            if !store.legacy {
                store.legacy = true;
                store.read = false;
            }
            None
        }
        // A program that does not come, or is not what was saved, is
        // missing to its panel (`whole`), which says so.
        (Asked::LoadProgram(stored), result) => {
            let module = match result {
                Ok(Completion::File {
                    content: Some(bytes),
                    receipt,
                }) if stored.holds(&bytes) => {
                    crate::trace::klog2::emit_storage_file_completed(&receipt);
                    Some(bytes)
                }
                _ => None,
            };
            if module.is_none() {
                let named = store.on_disk.iter_mut().find(|other| **other == stored);
                named.into_iter().for_each(ShellStoredV1::lost);
            }
            if let Some(coming) = store.coming.as_mut() {
                coming.at += 1;
                coming.programs.extend(module);
            }
            None
        }
        (asked, _) => {
            store.media = Media::Failed;
            let saving = store.give_up_save();
            // Which of the two compositions the disk holds is not known: the
            // next save asks before it writes over a program of either.
            store.read = false;
            store.legacy = false;
            Some((
                Attention,
                match asked {
                    Asked::SaveProgram => {
                        "計算プログラムを保存できませんでした。前の保存はそのままです"
                    }
                    Asked::Load if saving => "ディスクの構成を読めないので、保存していません",
                    Asked::Load => "保存した構成を読み込めませんでした",
                    _ => "構成を保存できたか確かめられませんでした",
                },
            ))
        }
    };
    drop(store);
    if let Some((kind, message)) = notice {
        crate::ui::shell_feed::notify_opening(kind, message, ShellNoticeOpenV1::Settings);
    }
    crate::ui::shell_feed::request_refresh();
}

/// The boot's read of the composition arrived.
fn loaded(
    store: &mut Store,
    generation: u64,
    bytes: &[u8],
    receipt: &abi::klog2::KlogStorageFileCompletedV1,
) -> Option<Said> {
    use ShellNoticeKindV1::{Attention, Ok as Success};
    let saved = parse(bytes);
    if let Some(saved) = &saved {
        store.on_disk = saved.stored.clone();
    }
    if store.unmounted {
        store.media = Media::Unknown;
        store.read = false;
        return None;
    }
    // A late boot read cannot roll back an edit or an explicit save.
    if generation != 0 || shell::shell_config_generation() != generation || store.saving() {
        return None;
    }
    let Some(saved) = saved else {
        return Some((Attention, "保存した構成を読み取れません"));
    };
    let copied = libos_common::fs::global_fs()
        .write_all(read_name(store), bytes)
        .is_ok();
    shell::note_saved_programs(&saved.stored);
    if !copied || !shell::set_shell_config_baseline(saved.config) {
        return Some((Attention, "保存した構成を元に戻せませんでした"));
    }
    // Bind the durable read receipt to the configuration actually
    // applied. A skipped, invalid or superseded load has no such event.
    crate::trace::klog2::emit_storage_file_completed(receipt);
    REDRAW.store(true, Ordering::Release);
    store.coming = Some(Coming {
        saved,
        generation: shell::shell_config_generation(),
        at: 0,
        programs: Vec::new(),
    });
    Some((Success, "保存した構成を読み込みました"))
}

/// The programs of the composition the boot brought are here, as far as
/// they come: a panel without its own shows the definition before it.
fn whole(coming: Coming) {
    let Coming {
        saved,
        generation,
        programs,
        ..
    } = coming;
    shell::take_saved_programs(&programs, &saved.before);
    let here = |code| shell::shell_program(code).is_some();
    let stored: Vec<_> = saved
        .stored
        .iter()
        .copied()
        .filter(|s| here(s.code))
        .collect();
    shell::note_saved_programs(&stored);
    let (config, unpaired) = shell::shell_saved_whole(&saved, here);
    let now = shell::shell_config();
    let mut next = now;
    for (slot, panel) in next.custom.iter_mut().enumerate() {
        // What was changed since stays as it was changed.
        if *panel == saved.config.custom[slot] {
            *panel = config.custom[slot];
        }
        // The file is there to be read and written over, as before the
        // restart.
        if let Some(module) = shell::shell_program(panel.code) {
            crate::ui::shell_programs::put_back(panel.program.as_str(), &module);
        }
    }
    if next != now {
        if shell::shell_config_generation() == generation {
            shell::set_shell_config_baseline(next);
        } else {
            shell::set_shell_config(next);
        }
        REDRAW.store(true, Ordering::Release);
    }
    for panel in unpaired {
        let id = panel.id.as_str();
        crate::ui::shell_feed::notify(
            ShellNoticeKindV1::Attention,
            &if panel.replaced {
                format!("{id} の計算プログラムを読めないので、前に動いていた版を出しています")
            } else {
                format!("{id} の計算プログラムを読めません。置き直して shell reload で戻ります")
            },
        );
    }
}

/// At most one request is outstanding. Keep the newest explicitly saved
/// version while another command holds the channel or its server is starting.
pub fn settle() -> bool {
    let mut store = STORE.lock();
    if store.first_sample {
        store.first_sample = false;
        shell::set_shell_program_reader(crate::ui::shell_programs::read);
        let fs = libos_common::fs::global_fs();
        if shell::shell_config_generation() == 0
            && !store.saving()
            && let Some(bytes) = [shell::SHELL_SETTINGS_FILE, shell::SHELL_CONFIG_FILE]
                .into_iter()
                .find_map(|name| fs.read_all(name).ok())
            && let Some(saved) = parse(&bytes)
            && shell::set_shell_config_baseline(saved.config)
        {
            REDRAW.store(true, Ordering::Release);
        }
    }
    if let Some(coming) = store
        .coming
        .take_if(|coming| coming.at >= coming.saved.stored.len())
    {
        drop(store);
        whole(coming);
        store = STORE.lock();
    }
    let notice = ask(&mut store);
    drop(store);
    if let Some((kind, message)) = notice {
        crate::ui::shell_feed::notify_opening(kind, message, ShellNoticeOpenV1::Settings);
    }
    REDRAW.swap(false, Ordering::AcqRel)
}

/// Gives StorageOS the next request, when there is one and it can take it.
fn ask(store: &mut Store) -> Option<Said> {
    if store.unmounted
        || store.asked.is_some()
        || !matches!(store.media, Media::Unknown | Media::Ready)
    {
        return None;
    }
    use ShellNoticeKindV1::Attention;
    let generation = shell::shell_config_generation();
    // The composition on the disk is known before anything is written: its
    // programs stay until another one is in its place.
    let (asked, answer) = if !store.read {
        let name = read_name(store);
        let asked = persistence::submit_composition(name, None, generation);
        (Asked::Load, asked)
    } else if let Some(coming) = &store.coming {
        let stored = coming.saved.stored[coming.at];
        let name = shell::shell_program_file(stored.file);
        let asked = persistence::submit_composition(&name, None, generation);
        (Asked::LoadProgram(stored), asked)
    } else {
        if store.writing.is_none() {
            let cfg = store.pending_save.take()?;
            match shell::shell_save_plan_now(&cfg, &store.on_disk) {
                Ok(plan) => store.writing = Some(Writing { plan, at: 0 }),
                Err(_) => return Some((Attention, "構成を保存に回せませんでした")),
            }
        }
        let Writing { plan, at } = store.writing.as_ref()?;
        match plan.programs.get(*at) {
            Some((file, module)) => {
                let name = shell::shell_program_file(*file);
                let asked = persistence::submit_composition(&name, Some(module), generation);
                (Asked::SaveProgram, asked)
            }
            None => {
                let (name, text) = (shell::SHELL_SETTINGS_FILE, plan.text.as_bytes());
                let asked = persistence::submit_composition(name, Some(text), generation);
                (Asked::Save, asked)
            }
        }
    };
    match answer {
        Ok(()) => {
            store.asked = Some(asked);
            None
        }
        Err(Error::Busy | Error::NotAttached) => None,
        Err(Error::NotMapped) => {
            store.media = Media::SessionOnly;
            store
                .give_up_save()
                .then_some((Attention, "保存先がないので、この起動の間だけ保ちます"))
        }
        Err(_) => {
            store.media = Media::Failed;
            store.give_up_save();
            Some((Attention, "構成を保存に回せませんでした"))
        }
    }
}
