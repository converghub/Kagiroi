//! `pkg`: the packages of this guest, read from the package store image on
//! the desktop disk (after the `/home` extent; StorageOS is its single
//! writer) or, without one, from the copy of the store that `kagiroi-pkg
//! rootfs compose` writes into the root file system (`/opt/kagiroi/pkg-store/`).
//!
//! - `pkg list`: the current generation of each profile and its packages.
//! - `pkg gens`: the generations the store holds (the copy holds only the
//!   composed ones).
//! - `pkg show <name>`: one package's manifest and the size of its tree.
//! - `pkg verify`: each record's SHA-256 is the identity that points to it,
//!   signatures with the development key, trees with manifests, generations
//!   with their manifests.
//! - `pkg status`: where the store was read, its superblock, and whether the
//!   host staged an update behind it.
//! - `pkg check <name> <path>`: read one file of a `prefix` package from the
//!   disk in windows, check its SHA-256 and say how long it took.
//! - `pkg switch <system|user> <number>`, `pkg undo [system|user]`: make
//!   another generation current (only the unused superblock slot is written).
//! - `pkg add`: the update the host staged behind the image (`kagiroi-pkg
//!   image stage --disk`), judged by the automatic-update policy
//!   (`kagiroi_pkg_format::policy`), made current.
//! - `pkg shelf`, `pkg install <name>`, `pkg remove <name>`: what lies on the
//!   disk to be chosen from, and a new generation with it or without it
//!   ([`shelf`]).
//! - `pkg run <name> [arguments]`: starts the entry of a package of the
//!   current generation: a `kex` entry is read (from the disk when the store
//!   is there) and checked against the tree ([`launch`]); an `elf` command is
//!   started the way `run <command>` starts it ([`start`]).
//!
//! When the live-swap supervisor rolls a version back after its trial, it
//! says so on its output; DisplayOS writes the rollback record and makes the
//! previous generation current ([`rollback`]). `pkg gens` and `pkg status`
//! show those records, and `pkg add` asks a person before it puts the same
//! version in again.
//!
//! For agents: `--json` makes every answer one line of JSON with a `schema`
//! field (the field names follow the host tool's). A change asks for
//! confirmation first: it answers `"state":"needs_confirmation"` with a
//! `confirm` token and changes nothing; the same line with `--confirm
//! <token>` carries it out. A token names the exact superblock to be
//! written, so it goes stale when anything else changed the store first.
//! Failures carry a `PKG_…` code and one line on what to do next.
//!
//! Pure code: the caller gives how to read a file of the image, the disk's
//! sectors and where to write. The formats are `kagiroi_pkg_format`'s
//! (no_std), the same code the host tool writes them with.

use abi::spawn::{EntryKind, RuntimeId};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;
use kagiroi_pkg_format::image::{CurrentGeneration, IMAGE_BLOCK_BYTES, Superblock};
use kagiroi_pkg_format::image_read::{
    ImageReadError, ImageReader, ReadAt, ReadLimits, check_slot_update, desktop_disk_region,
    desktop_home_header_offset,
};
use kagiroi_pkg_format::policy::{self, Autonomy, Change, Decision, GatePurpose, Judgment};
use kagiroi_pkg_format::reach;
use kagiroi_pkg_format::rollback::RollbackRecord;
use kagiroi_pkg_format::{
    Apply, Generation, GenerationPointer, Layout, Manifest, PackageKind, Profile, Runtime,
    Sha256Digest, Signature, SignedKind, Signer, Tree, TreeEntryKind,
};

/// What the supervisor's rollback does to the store (`pkg_rollback.rs`).
#[path = "pkg_rollback.rs"]
pub(crate) mod rollback;

/// The desktop's own code at the store's current generation.
#[path = "pkg_core.rs"]
pub(crate) mod core_code;

/// The running desktop at the store's current generation, and `update`.
#[path = "pkg_live.rs"]
pub(crate) mod live;

/// Packages to choose from, and the generations a choice makes.
#[path = "pkg_shelf.rs"]
mod shelf;

/// What the updates view shows of the store.
#[path = "pkg_board.rs"]
mod board;

/// Where the copy of the store is in the image.
pub(crate) const STORE: &str = "/opt/kagiroi/pkg-store";
/// Where a `prefix` package is seen (the files or, kept on the store disk,
/// the link to them).
pub(crate) const PREFIX_ROOT: &str = "/opt/kagiroi/pkg";
/// How the command is used.
pub(crate) const FORMS: &str = "<list|gens|show <名前>|verify|status|check <名前> <パス>|switch <system|user> <番号>|undo [system|user]|add|shelf|install <名前>|remove <名前>|run [--old-data] [--allow <範囲>] <名前> [引数]> [--json] [--confirm <合図>]";
use kagiroi_pkg_format::DEFAULT_TRUSTED_KEYS as TRUSTED;
/// How much of the disk image is held at once in DisplayOS.
const LIMITS: ReadLimits = ReadLimits {
    whole_bytes: 16 << 20,
    window_bytes: 64 << 10,
};
const SECTOR: u64 = 512;

/// Why a line did nothing.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Refusal {
    /// Not one of the forms.
    Misused,
    /// The store is missing or does not prove what it says.
    Failed(String),
    /// A refusal with its code and what to do next.
    Coded {
        code: &'static str,
        message: String,
        next: &'static str,
    },
}

impl Refusal {
    /// The line for the terminal.
    pub(crate) fn message(&self) -> String {
        match self {
            Self::Misused => format!("使い方: pkg {FORMS}"),
            Self::Failed(why) => why.clone(),
            Self::Coded { message, next, .. } => format!("{message}（次: {next}）"),
        }
    }

    /// The same for a card: what can be done next only when it is not
    /// something to type.
    pub(crate) fn told(&self) -> String {
        let typed = |next: &str| {
            ["pkg", "update", "ホスト"]
                .iter()
                .any(|word| next.contains(word))
        };
        match self {
            Self::Misused => "頼み方が正しくありません".to_string(),
            Self::Failed(why) => why.trim_end().to_string(),
            Self::Coded { message, next, .. } if typed(next) => message.clone(),
            Self::Coded { message, next, .. } => format!("{message}。{next}"),
        }
    }

    /// One line of JSON (`kagiroi.pkg.error.v1`).
    pub(crate) fn json(&self) -> String {
        let (code, message, next) = match self {
            Self::Misused => (
                "PKG_GUEST_USAGE",
                format!("使い方: pkg {FORMS}"),
                "pkg list --json で置き場を見る",
            ),
            Self::Failed(why) => (
                "PKG_GUEST_FAILED",
                why.clone(),
                "pkg verify で置き場を確かめる",
            ),
            Self::Coded {
                code,
                message,
                next,
            } => (*code, message.clone(), *next),
        };
        format!(
            "{{\"schema\":\"kagiroi.pkg.error.v1\",\"code\":{},\"message\":{},\"next\":{}}}\n",
            js(code),
            js(&message),
            js(next)
        )
    }
}

fn failed(what: impl Into<String>) -> Refusal {
    Refusal::Failed(what.into())
}

fn coded(code: &'static str, message: impl Into<String>, next: &'static str) -> Refusal {
    Refusal::Coded {
        code,
        message: message.into(),
        next,
    }
}

/// How a program that is not there gets there.
const NOT_IN: &str = "棚から入れるなら pkg install <名前>、届いた更新なら update apply";

/// A JSON string.
fn js(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn js_list(items: &[String]) -> String {
    format!("[{}]", items.join(","))
}

/// The desktop disk as 512-byte sectors (StorageOS's block requests).
pub(crate) trait Disk {
    fn read(&mut self, lba: u64, blocks: u32) -> Option<Vec<u8>>;
    /// A whole number of sectors at `lba`.
    fn write(&mut self, lba: u64, data: &[u8]) -> Result<(), String>;
    /// Whether the disk said that it has no sector `lba`. A disk that does not
    /// answer has not said so.
    fn ends_before(&mut self, _lba: u64) -> bool {
        false
    }
    /// The most sectors one request carries.
    fn max_blocks(&self) -> u32 {
        8
    }
    /// `sectors` sectors at `lba`, in as many requests as it takes. The
    /// guest's disk keeps several of them in flight at once.
    fn read_span(&mut self, lba: u64, sectors: u64) -> Option<Vec<u8>> {
        let max = u64::from(self.max_blocks().max(1));
        let end = lba.checked_add(sectors)?;
        let mut out = Vec::new();
        let mut at = lba;
        while at < end {
            let n = (end - at).min(max);
            let bytes = self.read(at, n as u32)?;
            if bytes.len() as u64 != n * SECTOR {
                return None;
            }
            out.extend_from_slice(&bytes);
            at += n;
        }
        Some(out)
    }
}

/// What a `pkg` line uses.
pub(crate) struct Io<'a> {
    /// A whole file of the image, by path.
    pub(crate) read: &'a mut dyn FnMut(&str) -> Option<Vec<u8>>,
    /// The desktop disk, when this guest has one.
    pub(crate) disk: Option<&'a mut dyn Disk>,
    /// Milliseconds since some start.
    pub(crate) now_ms: &'a mut dyn FnMut() -> u64,
    /// Where to print.
    pub(crate) write: &'a mut dyn FnMut(&str),
}

/// The start of a line `pkg add` writes for a machine only: the JSON answer
/// when the screen shows the person's form. `dispatch` sends it to the
/// serial log as `[PKG][JSON]` and not to the terminal.
pub const MACHINE_COPY: &str = "\u{1}pkg-json ";

/// The supervisor that runs the `live-swap` servers: the name of its job and
/// of its package. [`live`] keeps it at the store's current generation.
pub(crate) const SUPERVISOR_JOB: &str = "kagiroi-live-swap";

/// Where a handed-off package is in the store: the profile, the generation
/// `pkg add` made current with it, and its ID. The supervisor gives it back
/// when it rolls that version back ([`rollback`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct StorePlace {
    pub(crate) profile: Profile,
    pub(crate) generation: u64,
    pub(crate) id: Sha256Digest,
}

/// The line that brings the supervisor to `manifest`'s version of a service
/// (`apps/live_swap/swapd.py`, `deploy`): the canonical manifest, the
/// SHA-256 of each file and the place in the store. The supervisor reads the
/// files themselves from the mounted store (`/opt/kagiroi/pkg/<name>/`), so
/// the size of a package does not matter here. A service gives up in its own
/// process what its manifest does not ask for (`limits`), as `pkg run` has the
/// programs do; the supervisor itself is a part of the system. The request has
/// a name of its own then: a supervisor that knows no limits refuses it, where
/// it would have passed over a word it does not know and started the service.
pub(crate) fn deploy_line(
    manifest: &Manifest,
    text: &str,
    tree: &Tree,
    place: StorePlace,
) -> String {
    let files: Vec<String> = tree
        .entries()
        .iter()
        .filter_map(|entry| match &entry.kind {
            TreeEntryKind::File { sha256, .. } => {
                Some(format!("{}:{}", js(&entry.path), js(&hex(sha256))))
            }
            _ => None,
        })
        .collect();
    let (op, limits) = if manifest.service.is_some() {
        let limits = reach::Limits {
            fs: manifest.caps.fs.clone(),
            own: Some(manifest.name.clone()),
        };
        let limits = format!("\"limits\":{},", js(&limits.for_runner()));
        ("deploy-limited", limits)
    } else {
        ("deploy", String::new())
    };
    format!(
        "{{\"op\":\"{op}\",\"service\":{},\"version\":{},\"manifest_text\":{},\"files\":{{{}}},{limits}\"store\":{{\"profile\":{},\"generation\":{},\"id\":{}}}}}\n",
        js(&manifest.name),
        js(&manifest.version),
        js(text),
        files.join(","),
        js(place.profile.as_str()),
        place.generation,
        js(&place.id.to_text())
    )
}

fn hex(digest: &Sha256Digest) -> String {
    let text = digest.to_text();
    text.strip_prefix("sha256:").unwrap_or(&text).to_string()
}

/// The image on the desktop disk, as the package format reads it.
struct DiskImage<'a> {
    disk: &'a mut dyn Disk,
    base: u64,
}

impl ReadAt for DiskImage<'_> {
    fn read_exact_at(&mut self, offset: u64, out: &mut [u8]) -> Result<(), ImageReadError> {
        let start = self.base.checked_add(offset).ok_or(ImageReadError::Read)?;
        let end = start
            .checked_add(out.len() as u64)
            .ok_or(ImageReadError::Read)?;
        if out.is_empty() {
            return Ok(());
        }
        let lba = start / SECTOR;
        let sectors = end.div_ceil(SECTOR) - lba;
        let bytes = self
            .disk
            .read_span(lba, sectors)
            .ok_or(ImageReadError::Read)?;
        if bytes.len() as u64 != sectors * SECTOR {
            return Err(ImageReadError::Read);
        }
        let skip = (start - lba * SECTOR) as usize;
        out.copy_from_slice(&bytes[skip..skip + out.len()]);
        Ok(())
    }

    fn len(&self) -> u64 {
        // StorageOS refuses reads past the device; the image says how much it uses.
        u64::MAX - self.base
    }
}

fn read_refusal(what: &str, err: ImageReadError) -> Refusal {
    coded(
        err.code(),
        format!("{what}: {err}"),
        "ホストで kagiroi-pkg image verify --disk を実行する",
    )
}

/// The disk did not answer. That is not a disk without a store: a line that
/// took it for one would go on with the image's old copy.
fn no_answer() -> Refusal {
    coded(
        "PKG_GUEST_DISK_READ",
        String::from("ディスクがいま読めない"),
        "少し待って、もう一度",
    )
}

/// The store's region on the desktop disk (`None`: no `/home` header).
fn disk_region(disk: &mut dyn Disk) -> Result<Option<u64>, Refusal> {
    let sector = disk
        .read(desktop_home_header_offset() / SECTOR, 1)
        .ok_or_else(no_answer)?;
    Ok(desktop_disk_region(&sector, u64::MAX))
}

/// Whether the region holds an image (a slot that checks out). A disk made
/// without a store ends where the region would begin.
fn region_has_image(disk: &mut dyn Disk, base: u64) -> Result<bool, Refusal> {
    let mut slots = vec![0u8; 2 * IMAGE_BLOCK_BYTES as usize];
    let mut image = DiskImage { disk, base };
    if image.read_exact_at(0, &mut slots).is_err() {
        return if image.disk.ends_before(base / SECTOR) {
            Ok(false)
        } else {
            Err(no_answer())
        };
    }
    let block = IMAGE_BLOCK_BYTES as usize;
    Ok(Superblock::decode(&slots[..block]).is_ok() || Superblock::decode(&slots[block..]).is_ok())
}

/// What a line reads: the disk image or the image's copy.
trait View {
    /// `disk` or `rootfs-copy`.
    fn source(&self) -> &'static str;
    /// Whether a `prefix` package's files can be read here.
    fn prefix_files_here(&mut self) -> bool;
    fn current(&mut self, profile: Profile) -> Result<(Generation, Sha256Digest), Refusal>;
    /// The generations held (number, id).
    fn generations(&mut self, profile: Profile) -> Result<Vec<(u64, Sha256Digest)>, Refusal>;
    fn generation(&mut self, profile: Profile, number: u64) -> Result<Generation, Refusal>;
    fn manifest(&mut self, id: &Sha256Digest) -> Result<Manifest, Refusal>;
    fn signature(&mut self, id: &Sha256Digest) -> Option<Vec<u8>>;
    fn tree(&mut self, digest: &Sha256Digest) -> Result<Tree, Refusal>;
    /// The entry file `tree_path` of the `prefix` package `name` (a `kex`
    /// entry) and where it was read. Not yet checked against the tree.
    fn entry_file(
        &mut self,
        name: &str,
        tree_path: &str,
        command: Option<&str>,
    ) -> Result<(String, Vec<u8>), Refusal>;
    /// The rollback records of the store (only the disk's image has them).
    fn rollbacks(&mut self) -> Result<Vec<RollbackRecord>, Refusal> {
        Ok(Vec::new())
    }
}

/// The image's copy, read file by file.
struct Copy<'a> {
    read: &'a mut dyn FnMut(&str) -> Option<Vec<u8>>,
}

impl Copy<'_> {
    /// Whether the image has a copy of the store at all: one names the
    /// generation in use of at least one profile.
    fn is_there(&mut self) -> bool {
        Profile::ALL.into_iter().any(|profile| {
            self.bytes(&format!("profiles/{}/current", profile.as_str()))
                .is_ok()
        })
    }

    fn bytes(&mut self, rel: &str) -> Result<Vec<u8>, Refusal> {
        let path = format!("{STORE}/{rel}");
        (self.read)(&path).ok_or_else(|| failed(format!("{path} が読めない")))
    }

    /// `store-disk` when the `prefix` packages are kept on the store disk.
    fn prefix_placement(&mut self) -> String {
        let text = self
            .bytes("placement.toml")
            .ok()
            .and_then(|b| String::from_utf8(b).ok())
            .unwrap_or_default();
        text.lines()
            .find_map(|line| line.strip_prefix("prefix_placement = \""))
            .and_then(|rest| rest.strip_suffix('"'))
            .unwrap_or("rootfs")
            .to_string()
    }
}

impl View for Copy<'_> {
    fn source(&self) -> &'static str {
        "rootfs-copy"
    }

    fn prefix_files_here(&mut self) -> bool {
        self.prefix_placement() != "store-disk"
    }

    fn current(&mut self, profile: Profile) -> Result<(Generation, Sha256Digest), Refusal> {
        let name = profile.as_str();
        let pointer =
            GenerationPointer::parse_canonical(&self.bytes(&format!("profiles/{name}/current"))?)
                .map_err(|e| failed(format!("{name} の今の世代の記録: {e}")))?;
        let bytes = self.bytes(&format!(
            "profiles/{name}/generations/{}.toml",
            pointer.number
        ))?;
        let id = Sha256Digest::of(&bytes);
        if id != pointer.id {
            return Err(failed(format!(
                "{name} の世代 {} の SHA-256 が今の世代の記録と違う",
                pointer.number
            )));
        }
        let generation = Generation::parse_canonical(&bytes)
            .map_err(|e| failed(format!("{name} の世代 {}: {e}", pointer.number)))?;
        if generation.profile != profile || generation.number != pointer.number {
            return Err(failed(format!(
                "{name} の世代の記録の種類か番号が場所と違う"
            )));
        }
        Ok((generation, id))
    }

    fn generations(&mut self, profile: Profile) -> Result<Vec<(u64, Sha256Digest)>, Refusal> {
        let (generation, id) = self.current(profile)?;
        Ok(vec![(generation.number, id)])
    }

    fn generation(&mut self, profile: Profile, number: u64) -> Result<Generation, Refusal> {
        let (generation, _) = self.current(profile)?;
        if generation.number == number {
            Ok(generation)
        } else {
            Err(failed(format!(
                "システムの中の写しには {} の世代 {number} が無い",
                profile.as_str()
            )))
        }
    }

    fn manifest(&mut self, id: &Sha256Digest) -> Result<Manifest, Refusal> {
        let bytes = self.bytes(&format!("packages/{}/manifest.toml", id.to_store_name()))?;
        if Sha256Digest::of(&bytes) != *id {
            return Err(failed(format!("{id} の説明書きの SHA-256 が ID と違う")));
        }
        Manifest::parse_canonical(&bytes).map_err(|e| failed(format!("{id} の説明書き: {e}")))
    }

    fn signature(&mut self, id: &Sha256Digest) -> Option<Vec<u8>> {
        let path = format!("{STORE}/packages/{}/signature.toml", id.to_store_name());
        (self.read)(&path)
    }

    fn tree(&mut self, digest: &Sha256Digest) -> Result<Tree, Refusal> {
        let bytes = self.bytes(&format!("trees/{}", digest.to_store_name()))?;
        let tree = Tree::decode(&bytes).map_err(|e| failed(format!("木 {digest}: {e}")))?;
        if tree.digest() != *digest {
            return Err(failed(format!("木 {digest} のハッシュが合わない")));
        }
        Ok(tree)
    }

    fn entry_file(
        &mut self,
        name: &str,
        tree_path: &str,
        command: Option<&str>,
    ) -> Result<(String, Vec<u8>), Refusal> {
        if !self.prefix_files_here() {
            return Err(failed(format!(
                "{name} はディスクの置き場にあり、システムの中には中身が無い"
            )));
        }
        let path = match command {
            Some(command) => format!("/usr/local/bin/{command}"),
            None => format!("{PREFIX_ROOT}/{name}/{tree_path}"),
        };
        let image = (self.read)(&path).ok_or_else(|| failed(format!("{path} が読めない")))?;
        Ok((path, image))
    }
}

/// The image on the desktop disk.
struct DiskView<'a> {
    reader: ImageReader<DiskImage<'a>>,
}

impl View for DiskView<'_> {
    fn source(&self) -> &'static str {
        "disk"
    }

    fn rollbacks(&mut self) -> Result<Vec<RollbackRecord>, Refusal> {
        self.reader
            .rollbacks()
            .map_err(|e| read_refusal("戻した記録", e))
    }

    fn prefix_files_here(&mut self) -> bool {
        true
    }

    fn current(&mut self, profile: Profile) -> Result<(Generation, Sha256Digest), Refusal> {
        let generation = self
            .reader
            .current(profile)
            .map_err(|e| read_refusal(profile.as_str(), e))?;
        Ok((generation, self.reader.superblock().current(profile).id))
    }

    fn generations(&mut self, profile: Profile) -> Result<Vec<(u64, Sha256Digest)>, Refusal> {
        Ok(self
            .reader
            .index()
            .generations
            .iter()
            .filter(|g| g.profile == profile)
            .map(|g| (g.number, g.id))
            .collect())
    }

    fn generation(&mut self, profile: Profile, number: u64) -> Result<Generation, Refusal> {
        if self.reader.index().generation(profile, number).is_none() {
            return Err(coded(
                "PKG_GUEST_UNKNOWN_GENERATION",
                format!("{} の世代 {number} は置き場に無い", profile.as_str()),
                "pkg gens で世代を見る",
            ));
        }
        self.reader
            .generation(profile, number)
            .map_err(|e| read_refusal(profile.as_str(), e))
    }

    fn manifest(&mut self, id: &Sha256Digest) -> Result<Manifest, Refusal> {
        self.reader
            .manifest(id)
            .map_err(|e| read_refusal("説明書き", e))
    }

    fn signature(&mut self, id: &Sha256Digest) -> Option<Vec<u8>> {
        self.reader.signature(id).ok().flatten()
    }

    fn tree(&mut self, digest: &Sha256Digest) -> Result<Tree, Refusal> {
        self.reader.tree(digest).map_err(|e| read_refusal("木", e))
    }

    fn entry_file(
        &mut self,
        name: &str,
        tree_path: &str,
        _command: Option<&str>,
    ) -> Result<(String, Vec<u8>), Refusal> {
        let found = self
            .reader
            .resolve_in(name, tree_path)
            .map_err(|e| read_refusal(name, e))?;
        let image = self
            .reader
            .read_file(&found)
            .map_err(|e| read_refusal(name, e))?;
        Ok((
            format!(
                "{PREFIX_ROOT}/{name}/{}（置き場のディスク）",
                found.resolved
            ),
            image,
        ))
    }
}

fn short(id: &Sha256Digest) -> String {
    let text = id.to_text();
    text[..text.len().min(19)].to_string()
}

fn place(view: &mut dyn View, manifest: &Manifest) -> String {
    match manifest.layout {
        Layout::Fhs => "/".to_string(),
        _ if view.source() == "disk" => {
            format!("{PREFIX_ROOT}/{}（置き場のディスク）", manifest.name)
        }
        _ if !view.prefix_files_here() => format!(
            "{PREFIX_ROOT}/{}（置き場のディスクにあり、このゲストには無いので使えない）",
            manifest.name
        ),
        _ => format!("{PREFIX_ROOT}/{}", manifest.name),
    }
}

fn placement_word(view: &mut dyn View, manifest: &Manifest) -> &'static str {
    match manifest.layout {
        Layout::Fhs => "rootfs",
        _ if view.source() == "disk" => "store-disk",
        _ if !view.prefix_files_here() => "store-disk-absent",
        _ => "rootfs",
    }
}

/// The words of a line without `pkg`, `--json` and `--confirm <token>`.
struct Line {
    words: Vec<String>,
    json: bool,
    confirm: Option<String>,
}

fn parse_line(tokens: &[&[char]]) -> Result<Line, Refusal> {
    let mut words = Vec::new();
    let mut json = false;
    let mut confirm = None;
    let mut rest = tokens.iter().skip(1).map(|t| t.iter().collect::<String>());
    while let Some(word) = rest.next() {
        match word.as_str() {
            "--json" => json = true,
            "--confirm" => confirm = Some(rest.next().ok_or(Refusal::Misused)?),
            _ => words.push(word),
        }
    }
    Ok(Line {
        words,
        json,
        confirm,
    })
}

/// Whether the line asks for JSON (for the caller's error output).
pub(crate) fn wants_json(tokens: &[&[char]]) -> bool {
    tokens
        .iter()
        .any(|t| t.iter().copied().eq("--json".chars()))
}

/// Runs one `pkg` line. `tokens` begins with `pkg`.
pub(crate) fn run(tokens: &[&[char]], io: &mut Io<'_>) -> Result<(), Refusal> {
    let line = parse_line(tokens)?;
    let words: Vec<&str> = line.words.iter().map(String::as_str).collect();
    let Io {
        read,
        disk,
        now_ms,
        write,
    } = io;
    let mut copy = Copy { read: &mut **read };
    let mut disk_view = match disk.as_deref_mut() {
        Some(disk) => open_disk(disk)?,
        None => None,
    };
    // Neither the disk nor the image has a store: there is nothing to read,
    // and the line says what to do about it instead of naming a path.
    let reads = matches!(
        words.as_slice(),
        [] | ["list" | "gens" | "verify"] | ["show", _]
    );
    if reads && disk_view.is_none() && !copy.is_there() {
        return Err(no_disk());
    }
    let view: &mut dyn View = match disk_view.as_mut() {
        Some(view) => view,
        None => &mut copy,
    };
    let json = line.json;
    match words.as_slice() {
        ["list"] | [] => list(view, json, &mut **write),
        ["gens"] => gens(view, json, &mut **write),
        ["show", name] => show(view, name, json, &mut **write),
        ["verify"] => verify(view, json, &mut **write),
        ["status"] => status(disk_view.as_mut(), json, &mut **write),
        ["check", name, path] => match disk_view.as_mut() {
            Some(view) => check(view, name, path, json, &mut **now_ms, &mut **write),
            None => Err(no_disk()),
        },
        ["switch", profile, number] => {
            let profile = parse_profile(profile)?;
            let number = number.parse::<u64>().map_err(|_| Refusal::Misused)?;
            let view = disk_view.as_mut().ok_or_else(no_disk)?;
            switch(view, profile, number, "switch", &line, &mut **write)
        }
        ["undo"] | ["undo", _] => {
            let profile = match words.get(1) {
                Some(profile) => parse_profile(profile)?,
                None => Profile::User,
            };
            let view = disk_view.as_mut().ok_or_else(no_disk)?;
            let (generation, _) = view.current(profile)?;
            let previous = generation.previous.ok_or_else(|| {
                coded(
                    "PKG_GUEST_NO_PREVIOUS",
                    format!(
                        "{} の世代 {} に前の世代が無い",
                        profile.as_str(),
                        generation.number
                    ),
                    "pkg gens で世代を見て pkg switch で選ぶ",
                )
            })?;
            switch(view, profile, previous.number, "undo", &line, &mut **write)
        }
        ["add"] => {
            let view = disk_view.as_mut().ok_or_else(no_disk)?;
            add(view, &line, &mut **write)
        }
        ["shelf"] => {
            let view = disk_view.as_mut().ok_or_else(no_disk)?;
            shelf::list(view, json, &mut **write)
        }
        [verb @ ("install" | "remove" | "uninstall"), name] => {
            let view = disk_view.as_mut().ok_or_else(no_disk)?;
            let (verb, choice) = match *verb {
                "install" => ("install", shelf::put(view, name)?),
                _ => ("remove", shelf::take(view, name)?),
            };
            shelf::choose(view, &choice, verb, &line, &mut **write)
        }
        // `run` is the caller's: see `start` and `launch`.
        _ => Err(Refusal::Misused),
    }
}

fn no_disk() -> Refusal {
    coded(
        "PKG_GUEST_NO_STORE_DISK",
        "このデスクトップのディスクに、パッケージの置き場が無い",
        "ホストで python3 -I scripts/kagiroi_update.py prepare を実行し、起動し直す",
    )
}

fn parse_profile(word: &str) -> Result<Profile, Refusal> {
    match word {
        "system" => Ok(Profile::System),
        "user" => Ok(Profile::User),
        _ => Err(Refusal::Misused),
    }
}

/// The image on the disk, if the disk holds one.
fn open_disk(disk: &mut dyn Disk) -> Result<Option<DiskView<'_>>, Refusal> {
    let Some(base) = disk_region(disk)? else {
        return Ok(None);
    };
    if !region_has_image(disk, base)? {
        return Ok(None);
    }
    let reader = ImageReader::open(DiskImage { disk, base }, LIMITS)
        .map_err(|e| read_refusal("ディスクの置き場", e))?;
    Ok(Some(DiskView { reader }))
}

fn list(view: &mut dyn View, json: bool, write: &mut dyn FnMut(&str)) -> Result<(), Refusal> {
    let mut rows = Vec::new();
    for profile in Profile::ALL {
        let (generation, id) = view.current(profile)?;
        if !json {
            write(&format!(
                "{} 世代 {}（{}）パッケージ {}\n",
                profile.as_str(),
                generation.number,
                short(&id),
                generation.packages.len()
            ));
        }
        let mut packages = Vec::new();
        for package in &generation.packages {
            let manifest = view.manifest(&package.id)?;
            if json {
                packages.push(format!(
                    "{{\"name\":{},\"version\":{},\"kind\":{},\"layout\":{},\"id\":{},\"placement\":{}}}",
                    js(&package.name),
                    js(&package.version),
                    js(package.kind.as_str()),
                    js(manifest.layout.as_str()),
                    js(&package.id.to_text()),
                    js(placement_word(view, &manifest))
                ));
            } else {
                write(&format!(
                    "  {:<20} {:<28} {:<6} {}\n",
                    package.name,
                    package.version,
                    package.kind.as_str(),
                    place(view, &manifest)
                ));
            }
        }
        rows.push(format!(
            "{{\"profile\":{},\"number\":{},\"id\":{},\"current\":true,\"packages\":{}}}",
            js(profile.as_str()),
            generation.number,
            js(&id.to_text()),
            js_list(&packages)
        ));
    }
    if json {
        write(&format!(
            "{{\"schema\":\"kagiroi.pkg.list.v1\",\"source\":{},\"generation_list\":{}}}\n",
            js(view.source()),
            js_list(&rows)
        ));
    } else {
        write(&format!("（{}）\n", source_line(view.source())));
    }
    Ok(())
}

fn source_line(source: &str) -> &'static str {
    if source == "disk" {
        "ディスクの置き場から読んだ"
    } else {
        "システムの中の写しから読んだ（ディスクに置き場は無い）"
    }
}

fn gens(view: &mut dyn View, json: bool, write: &mut dyn FnMut(&str)) -> Result<(), Refusal> {
    let mut rows = Vec::new();
    for profile in Profile::ALL {
        let (current, _) = view.current(profile)?;
        for (number, id) in view.generations(profile)? {
            let generation = view.generation(profile, number)?;
            let previous = generation.previous.map(|p| p.number);
            let is_current = number == current.number;
            rows.push(format!(
                "{{\"profile\":{},\"number\":{number},\"id\":{},\"current\":{is_current},\"previous\":{},\"packages\":{}}}",
                js(profile.as_str()),
                js(&id.to_text()),
                previous.map_or("null".to_string(), |p| p.to_string()),
                generation.packages.len()
            ));
            if !json {
                write(&format!(
                    "{} 世代 {number}{} {} {} パッケージ {}\n",
                    profile.as_str(),
                    if is_current { "（今）" } else { "" },
                    short(&id),
                    previous.map_or("前の世代なし".to_string(), |p| format!(
                        "前は世代 {p}"
                    )),
                    generation.packages.len()
                ));
            }
        }
    }
    let rollbacks = view.rollbacks()?;
    if json {
        write(&format!(
            "{{\"schema\":\"kagiroi.pkg.gens.v1\",\"source\":{},\"generation_list\":{},\"rollbacks\":{}}}\n",
            js(view.source()),
            js_list(&rows),
            rollbacks_json(&rollbacks)
        ));
    } else {
        if view.source() != "disk" {
            write("システムの中にあるのは、組んだ世代の写しだけ。前の世代は置き場にある。\n");
        }
        for record in &rollbacks {
            write(&format!("{}\n", rollback_line(record)));
        }
    }
    Ok(())
}

/// One rollback record as JSON (the host tool's `image list` uses the same
/// field names).
pub(crate) fn rollback_json(record: &RollbackRecord) -> String {
    format!(
        "{{\"profile\":{},\"package\":{},\"name\":{},\"version\":{},\"back_to\":{},\"from_generation\":{},\"to_generation\":{},\"reason\":{},\"by\":{},\"session\":{},\"seq\":{},\"at_unix_ms\":{},\"sequence\":{}}}",
        js(record.profile.as_str()),
        js(&record.package.to_text()),
        js(&record.name),
        js(&record.version),
        js(&record.back_to),
        record.from_generation,
        record
            .to_generation
            .map_or("null".to_string(), |n| n.to_string()),
        js(&record.reason),
        js(&record.by),
        js(&record.session),
        record.seq,
        record
            .at_unix_ms
            .map_or("null".to_string(), |n| n.to_string()),
        record.sequence
    )
}

fn rollbacks_json(records: &[RollbackRecord]) -> String {
    js_list(&records.iter().map(rollback_json).collect::<Vec<_>>())
}

/// One rollback record for a person.
pub(crate) fn rollback_line(record: &RollbackRecord) -> String {
    let generations = match record.to_generation {
        Some(to) => format!(
            "{} 世代 {} → {}",
            record.profile.as_str(),
            record.from_generation,
            to
        ),
        None => format!(
            "{} 世代 {} のまま（世代は替えていない）",
            record.profile.as_str(),
            record.from_generation
        ),
    };
    format!(
        "戻した: {} {} → {}（{}、理由 {}、{} の記録 {}・{}、sequence {}）",
        record.name,
        record.version,
        record.back_to,
        generations,
        record.reason,
        record.by,
        record.session,
        record.seq,
        record.sequence
    )
}

/// Told wherever a package's connections are shown.
pub(crate) const NET_NOT_ENFORCED: &str =
    "接続先の絞り込みは NetworkOS にまだ無く、説明書きの接続先は今は効いていない";

fn show(
    view: &mut dyn View,
    name: &str,
    json: bool,
    write: &mut dyn FnMut(&str),
) -> Result<(), Refusal> {
    for profile in Profile::ALL {
        let (generation, _) = view.current(profile)?;
        let Some(package) = generation.packages.iter().find(|p| p.name == name) else {
            continue;
        };
        let manifest = view.manifest(&package.id)?;
        let tree = view.tree(&manifest.tree.ok_or_else(|| failed("説明書きに木が無い"))?)?;
        let stats = tree.stats();
        let signature = view.signature(&package.id);
        let signed = signature.is_some();
        // Names the key only; `pkg verify` checks the signature.
        let signer = match &signature {
            Some(bytes) => Signature::parse_canonical(SignedKind::Package, bytes)
                .map(|signature| signature.signer())
                .ok(),
            None => Some(Signer::None),
        };
        let commands: Vec<(String, String)> = manifest
            .entries
            .iter()
            .filter_map(|e| e.command.clone().map(|c| (c, e.path.clone())))
            .collect();
        if json {
            let caps = &manifest.caps;
            let fs: Vec<String> = caps
                .fs
                .iter()
                .map(|f| js(&format!("{}:{}", f.scope.as_str(), f.mode.as_str())))
                .collect();
            let net: Vec<String> = caps
                .net
                .iter()
                .map(|n| js(&format!("{}:{}", n.host, n.port)))
                .collect();
            let setuid: Vec<String> = caps.setuid.iter().map(|p| js(p)).collect();
            let service = match &manifest.service {
                Some(s) => format!(
                    "{{\"protocol\":\"kagiroi.service.v1\",\"healthy_checkpoints\":{},\"trial_secs\":{},\"progress_secs\":{},\"one_way\":{}}}",
                    s.healthy_checkpoints, s.trial_secs, s.progress_secs, s.one_way
                ),
                None => "null".to_string(),
            };
            let supervisor = match &manifest.supervisor {
                Some(s) => format!(
                    "{{\"state\":\"kagiroi.live_swap.supervisor_state.v1\",\"healthy_secs\":{}}}",
                    s.healthy_secs
                ),
                None => "null".to_string(),
            };
            let command_list: Vec<String> = commands
                .iter()
                .map(|(c, p)| format!("{{\"command\":{},\"path\":{}}}", js(c), js(p)))
                .collect();
            write(&format!(
                "{{\"schema\":\"kagiroi.pkg.show.v1\",\"source\":{},\"profile\":{},\"name\":{},\"version\":{},\"id\":{},\"kind\":{},\"runtime\":{},\"apply\":{},\"arch\":{},\"layout\":{},\"source_type\":{},\"placement\":{},\"files\":{},\"file_bytes\":{},\"commands\":{},\"caps\":{{\"display\":{},\"fs\":{},\"net\":{},\"net_enforced\":false,\"setuid\":{}}},\"service\":{service},\"supervisor\":{supervisor},\"signed\":{signed},\"signer\":{}}}\n",
                js(view.source()),
                js(profile.as_str()),
                js(&manifest.name),
                js(&manifest.version),
                js(&package.id.to_text()),
                js(manifest.kind.as_str()),
                js(manifest.runtime.as_str()),
                js(manifest.apply.as_str()),
                js(manifest.arch.as_str()),
                js(manifest.layout.as_str()),
                js(manifest.source.type_name()),
                js(placement_word(view, &manifest)),
                stats.files,
                stats.file_bytes,
                js_list(&command_list),
                caps.display,
                js_list(&fs),
                js_list(&net),
                js_list(&setuid),
                js(signer.map_or("unreadable", Signer::as_str)),
            ));
            return Ok(());
        }
        write(&format!(
            "{} {}（{}）\n",
            manifest.name, manifest.version, package.id
        ));
        write(&format!(
            "  kind {}  runtime {}  apply {}  arch {}  layout {}  出どころ {}\n",
            manifest.kind.as_str(),
            manifest.runtime.as_str(),
            manifest.apply.as_str(),
            manifest.arch.as_str(),
            manifest.layout.as_str(),
            manifest.source.type_name()
        ));
        write(&format!("  場所 {}\n", place(view, &manifest)));
        write(&format!(
            "  ファイル {}（{} バイト）フォルダー {} リンク {}\n",
            stats.files, stats.file_bytes, stats.directories, stats.symlinks
        ));
        for (command, path) in &commands {
            write(&format!("  コマンド {command} → {path}\n"));
        }
        if manifest.caps.display {
            write("  画面を使う\n");
        }
        for net in &manifest.caps.net {
            write(&format!("  接続 {}:{}\n", net.host, net.port));
        }
        if !manifest.caps.net.is_empty() {
            write(&format!("  （{NET_NOT_ENFORCED}）\n"));
        }
        for path in &manifest.caps.setuid {
            write(&format!("  setuid {path}\n"));
        }
        if let Some(service) = &manifest.service {
            write(&format!(
                "  サービス kagiroi.service.v1（試用 {} 秒のうちに確定 {} 回、確定の間 {} 秒まで{}）\n",
                service.trial_secs,
                service.healthy_checkpoints,
                service.progress_secs,
                if service.one_way { "、片道" } else { "" }
            ));
        }
        if let Some(supervisor) = &manifest.supervisor {
            write(&format!(
                "  監督そのもの（新しい版は {} 秒のうちに動いていると知らせる）\n",
                supervisor.healthy_secs
            ));
        }
        write(&format!(
            "  署名 {}\n",
            signer.map_or("読めない", Signer::label)
        ));
        return Ok(());
    }
    Err(coded(
        "PKG_GUEST_NOT_IN_GENERATION",
        format!("{name} は入っていない"),
        NOT_IN,
    ))
}

fn verify(view: &mut dyn View, json: bool, write: &mut dyn FnMut(&str)) -> Result<(), Refusal> {
    let mut packages = 0usize;
    let (mut signed, mut development) = (0usize, 0usize);
    let mut files = 0u64;
    for profile in Profile::ALL {
        let (generation, _) = view.current(profile)?;
        let mut manifests: Vec<(Sha256Digest, Manifest)> = Vec::new();
        for package in &generation.packages {
            let manifest = view.manifest(&package.id)?;
            let signer = verify_signature(view, &package.id, &manifest)
                .map_err(|e| failed(format!("{} {e}", package.name)))?;
            signed += usize::from(signer != Signer::None);
            development += usize::from(signer == Signer::Development);
            let digest = manifest.tree.ok_or_else(|| failed("説明書きに木が無い"))?;
            let tree = view.tree(&digest)?;
            manifest
                .validate_with_tree(&tree)
                .map_err(|e| failed(format!("{} の木: {e}", package.name)))?;
            files += tree.stats().files;
            manifests.push((package.id, manifest));
            packages += 1;
        }
        generation
            .check_manifests(|id| {
                manifests
                    .iter()
                    .find(|(m, _)| m == id)
                    .map(|(_, manifest)| manifest)
            })
            .map_err(|e| failed(format!("{} の世代: {e}", profile.as_str())))?;
    }
    if json {
        write(&format!(
            "{{\"schema\":\"kagiroi.pkg.verify.v1\",\"source\":{},\"status\":\"ok\",\"packages\":{packages},\"signed\":{signed},\"development_signed\":{development},\"tree_files\":{files}}}\n",
            js(view.source())
        ));
    } else {
        let contents = if view.source() == "disk" {
            "中身のファイルは pkg check か起動のときに確かめる"
        } else {
            "中身のファイルは rootfs の記録で確かめる"
        };
        write(&format!(
            "確かめた: パッケージ {packages}（署名 {signed}）、木のファイル {files}。{contents}\n"
        ));
        if development > 0 {
            write(&format!(
                "署名 {signed} のうち {development} は{}\n",
                Signer::Development.label()
            ));
        }
    }
    Ok(())
}

/// Checks a package's signature if it has one; refuses a missing one it needs.
/// Says whose key it was; anything but `Signer::None` is checked.
fn verify_signature(
    view: &mut dyn View,
    id: &Sha256Digest,
    manifest: &Manifest,
) -> Result<Signer, String> {
    match view.signature(id) {
        Some(bytes) => Signature::parse_canonical(SignedKind::Package, &bytes)
            .and_then(|s| {
                s.verify(SignedKind::Package, id, TRUSTED)
                    .map(|()| s.signer())
            })
            .map_err(|e| format!("の署名: {e}")),
        None if manifest.requires_signature() => Err(String::from("に要る署名が無い")),
        None => Ok(Signer::None),
    }
}

fn current_json(superblock: &Superblock) -> String {
    let one = |c: CurrentGeneration| {
        format!("{{\"number\":{},\"id\":{}}}", c.number, js(&c.id.to_text()))
    };
    format!(
        "{{\"system\":{},\"user\":{}}}",
        one(superblock.system),
        one(superblock.user)
    )
}

/// The update the host staged behind the image: a superblock at the first
/// unused block that is the current one's successor.
fn staged(view: &mut DiskView<'_>) -> Option<Superblock> {
    let current = *view.reader.superblock();
    let mut block = vec![0u8; IMAGE_BLOCK_BYTES as usize];
    view.reader
        .source_mut()
        .read_exact_at(current.used_blocks * IMAGE_BLOCK_BYTES, &mut block)
        .ok()?;
    check_slot_update(&current, &block).ok()
}

/// The disk as it is once `next` stands in slot `slot`.
fn as_of<'a>(
    view: &'a mut DiskView<'_>,
    slot: usize,
    next: Superblock,
) -> Result<DiskView<'a>, Refusal> {
    let image = view.reader.source_mut();
    let image = DiskImage {
        disk: &mut *image.disk,
        base: image.base,
    };
    let reader = ImageReader::open_with(image, LIMITS, slot, next)
        .map_err(|e| read_refusal("置いた更新の索引", e))?;
    Ok(DiskView { reader })
}

fn status(
    view: Option<&mut DiskView<'_>>,
    json: bool,
    write: &mut dyn FnMut(&str),
) -> Result<(), Refusal> {
    let Some(view) = view else {
        if json {
            write(
                "{\"schema\":\"kagiroi.pkg.status.v1\",\"source\":\"rootfs-copy\",\"disk\":null}\n",
            );
        } else {
            write("ディスクに置き場は無い。システムの中の写しを読む\n");
        }
        return Ok(());
    };
    let superblock = *view.reader.superblock();
    let slot = view.reader.slot();
    let base = view.reader.source_mut().base;
    let next = staged(view);
    let rollbacks = view.rollbacks()?;
    if json {
        write(&format!(
            "{{\"schema\":\"kagiroi.pkg.status.v1\",\"source\":\"disk\",\"disk\":{{\"base\":{base},\"slot\":{slot},\"sequence\":{},\"used_blocks\":{},\"image_bytes\":{},\"current\":{},\"staged\":{},\"rollbacks\":{}}}}}\n",
            superblock.sequence,
            superblock.used_blocks,
            superblock.used_blocks * IMAGE_BLOCK_BYTES,
            current_json(&superblock),
            match next {
                Some(next) => format!(
                    "{{\"sequence\":{},\"current\":{}}}",
                    next.sequence,
                    current_json(&next)
                ),
                None => "null".to_string(),
            },
            rollbacks_json(&rollbacks)
        ));
    } else {
        write(&format!(
            "ディスクの置き場（ディスクの {base} バイト目から）枠 {slot} sequence {} 使っている {} バイト\n",
            superblock.sequence,
            superblock.used_blocks * IMAGE_BLOCK_BYTES
        ));
        write(&format!(
            "  今の世代 system {} user {}\n",
            superblock.system.number, superblock.user.number
        ));
        match next {
            Some(next) => write(&format!(
                "  ホストが置いた更新がある（system {} user {}）。pkg add で見る\n",
                next.system.number, next.user.number
            )),
            None => write("  ホストが置いた更新は無い\n"),
        }
        if let Some(last) = rollbacks.iter().max_by_key(|r| r.sequence) {
            write(&format!(
                "  戻した記録 {} 件。最後: {}\n",
                rollbacks.len(),
                rollback_line(last)
            ));
        }
    }
    Ok(())
}

fn check(
    view: &mut DiskView<'_>,
    name: &str,
    path: &str,
    json: bool,
    now_ms: &mut dyn FnMut() -> u64,
    write: &mut dyn FnMut(&str),
) -> Result<(), Refusal> {
    let file = view
        .reader
        .resolve_in(name, path)
        .map_err(|e| read_refusal(&format!("{name}/{path}"), e))?;
    let start = now_ms();
    view.reader
        .verify(&file)
        .map_err(|e| read_refusal(&format!("{name}/{path}"), e))?;
    let elapsed = now_ms().saturating_sub(start);
    let rate = (file.length * 1000)
        .checked_div(elapsed.max(1))
        .unwrap_or(0);
    if json {
        write(&format!(
            "{{\"schema\":\"kagiroi.pkg.check.v1\",\"package\":{},\"resolved\":{},\"bytes\":{},\"sha256\":{},\"mode\":\"{:04o}\",\"ok\":true,\"elapsed_ms\":{elapsed},\"bytes_per_sec\":{rate}}}\n",
            js(name),
            js(&file.resolved),
            file.length,
            js(&file.sha256.to_text()),
            file.mode
        ));
    } else {
        write(&format!(
            "{name}/{}: {} バイト、SHA-256 が合う。{elapsed} ms（1 秒あたり {rate} バイト）\n",
            file.resolved, file.length
        ));
    }
    Ok(())
}

/// The token for writing `superblock`: the first 16 hex digits of its SHA-256.
fn token(bytes: &[u8]) -> String {
    Sha256Digest::of(bytes).to_hex()[..16].to_string()
}

/// Writes `bytes` (a whole superblock) into `slot`; StorageOS checks it.
fn write_slot(view: &mut DiskView<'_>, slot: usize, bytes: &[u8]) -> Result<(), Refusal> {
    let image = view.reader.source_mut();
    let lba = (image.base + slot as u64 * IMAGE_BLOCK_BYTES) / SECTOR;
    image.disk.write(lba, bytes).map_err(|why| {
        coded(
            "PKG_GUEST_WRITE_REFUSED",
            format!("見出しの枠を書けない: {why}"),
            "pkg status で今の枠を読み直してから、もう一度確認の合図を取る",
        )
    })
}

/// The superblock that makes generation `number` of `profile` the current one,
/// the number of its packages, all read and checked, and its bytes.
fn switched(
    view: &mut DiskView<'_>,
    profile: Profile,
    number: u64,
) -> Result<(Superblock, usize, Vec<u8>), Refusal> {
    let generation = view.generation(profile, number)?;
    for package in &generation.packages {
        view.manifest(&package.id)?;
    }
    let id = view
        .reader
        .index()
        .generation(profile, number)
        .map(|g| g.id)
        .ok_or_else(|| failed("世代が索引に無い"))?;
    let mut next = *view.reader.superblock();
    next.sequence += 1;
    match profile {
        Profile::System => next.system = CurrentGeneration { number, id },
        Profile::User => next.user = CurrentGeneration { number, id },
        Profile::Shelf => return Err(failed("棚に今の世代は無い")),
    }
    let bytes = next
        .encode()
        .map_err(|e| failed(format!("見出しの枠: {e}")))?;
    Ok((next, generation.packages.len(), bytes))
}

fn stale() -> Refusal {
    coded(
        "PKG_GUEST_STALE_CONFIRMATION",
        "確認の合図が今の置き場と合わない（ほかの変更があったか、別の操作の合図）",
        "--confirm を付けずにもう一度流し、新しい合図を取る",
    )
}

fn switch(
    view: &mut DiskView<'_>,
    profile: Profile,
    number: u64,
    verb: &str,
    line: &Line,
    write: &mut dyn FnMut(&str),
) -> Result<(), Refusal> {
    let from = view.reader.superblock().current(profile).number;
    let (next, count, bytes) = switched(view, profile, number)?;
    let confirm = token(&bytes);
    let slot = 1 - view.reader.slot();
    let state = match &line.confirm {
        None => "needs_confirmation",
        Some(given) if *given == confirm => {
            write_slot(view, slot, &bytes)?;
            "done"
        }
        Some(_) => {
            return Err(stale());
        }
    };
    if line.json {
        write(&format!(
            "{{\"schema\":\"kagiroi.pkg.{verb}.v1\",\"state\":{},\"profile\":{},\"from\":{from},\"to\":{number},\"sequence\":{},\"slot\":{slot},\"confirm\":{}}}\n",
            js(state),
            js(profile.as_str()),
            next.sequence,
            if state == "done" {
                "null".to_string()
            } else {
                js(&confirm)
            }
        ));
    } else if state == "done" {
        write(&format!(
            "{} の今の世代を {from} から {number} にした（枠 {slot}、sequence {}）。次に起動したプロセスから新しい世代を使う\n",
            profile.as_str(),
            next.sequence
        ));
    } else {
        write(&format!(
            "{} の今の世代を {from} から {number} にする（パッケージ {}）。進めるには: pkg {} --confirm {confirm}\n",
            profile.as_str(),
            count,
            line.words.join(" ")
        ));
    }
    Ok(())
}

/// One package the staged update brings in or changes.
struct Proposed {
    profile: Profile,
    name: String,
    seat: board::Seat,
    /// The rights it asks for that no version before it had.
    asks: Vec<String>,
    from: Option<String>,
    to: String,
    /// What is new in it, in its maker's words.
    news: Option<String>,
    /// How the version comes into use.
    apply: Apply,
    judgment: Judgment,
    /// 判定に使った関門のもとの記録の id（どの証拠で入れたか）。
    evidence: Vec<String>,
    /// 目的の確かめ（条件 4）: 関門の記録の要約があるときだけ `Some`。中は目的の結果（欄の無い古い
    /// 要約は `None`）と期待した見え方。判定は形式の crate（`policy::judge`）がしていて、ここは表示だけ。
    purpose: Option<(Option<GatePurpose>, Option<String>)>,
}

/// The staged update, judged: exactly what [`Proposal::write`] would write.
struct Proposal {
    current: Superblock,
    next: Superblock,
    bytes: Vec<u8>,
    changes: Vec<Proposed>,
    /// Name and version of what the update takes away. A person confirms it.
    /// The name, the version and what people call it, of each that goes.
    removed: Vec<(String, String, String)>,
    decision: Decision,
}

impl Proposal {
    /// Names this update, for a person's confirmation.
    fn confirm(&self) -> String {
        token(&self.bytes)
    }

    fn write(&self, view: &mut DiskView<'_>) -> Result<(), Refusal> {
        let slot = 1 - view.reader.slot();
        write_slot(view, slot, &self.bytes)
    }
}

/// 目的の確かめの結果の、機械の読む名前（無ければ `None`）。
fn purpose_word(purpose: Option<GatePurpose>) -> Option<&'static str> {
    purpose.map(GatePurpose::as_str)
}

/// 目的の確かめの、人の読む 1 行（`pkg add` の判定の理由の行に出す）。
fn purpose_line(purpose: Option<GatePurpose>, expect: Option<&str>) -> String {
    let look = expect.map_or(String::new(), |e| format!("、期待した見え方「{e}」"));
    match purpose {
        Some(GatePurpose::Pass) => format!("合格（候補には有り、基準には無い{look}）"),
        Some(GatePurpose::Fail) => format!("不合格（目的を達成していない{look}）"),
        Some(GatePurpose::Unchecked) => String::from("なし（頼みに期待する見え方が無い）"),
        Some(GatePurpose::NotRun) => format!("なし（確かめる比べが動かなかった{look}）"),
        None => String::from("なし（関門の記録の要約に目的の結果が無い）"),
    }
}

/// Reads and judges the update the host staged. Nothing is written.
fn propose(view: &mut DiskView<'_>) -> Result<Proposal, Refusal> {
    let next = staged(view).ok_or_else(|| {
        coded(
            "PKG_GUEST_NOTHING_STAGED",
            "新しく届いた更新はありません",
            "更新の画面の棚から選ぶか、Mac で scripts/kagiroi_update.py push <パッケージ> を実行する",
        )
    })?;
    let current = *view.reader.superblock();
    let slot = 1 - view.reader.slot();
    // 監督が試用で戻した版（同じものは自動では入れない）。
    let marks = view.rollbacks()?;
    let mut previous: Vec<(Profile, Generation, Sha256Digest)> = Vec::new();
    let mut old_manifests: Vec<(String, Manifest)> = Vec::new();
    for profile in Profile::ALL {
        let (generation, id) = view.current(profile)?;
        for package in &generation.packages {
            old_manifests.push((package.name.clone(), view.manifest(&package.id)?));
        }
        previous.push((profile, generation, id));
    }
    // The staged superblock's index, read through the same disk.
    let mut changes: Vec<Proposed> = Vec::new();
    let mut removed = Vec::new();
    {
        let mut staged_view = as_of(view, slot, next)?;
        for profile in Profile::ALL {
            let (generation, _) = staged_view.current(profile)?;
            let before = previous.iter().find(|(p, _, _)| *p == profile);
            // 前の世代に戻せるか（条件 5）: 提案の世代が今の世代を前の世代として指し、今の世代が
            // 提案の索引に残る。
            let rollback = match before {
                Some((_, now, now_id)) => {
                    generation
                        .previous
                        .as_ref()
                        .is_some_and(|p| p.number == now.number && p.id == *now_id)
                        && staged_view
                            .generations(profile)?
                            .iter()
                            .any(|(n, id)| *n == now.number && id == now_id)
                }
                None => false,
            };
            let before = before.map(|(_, g, _)| g);
            for old in before.iter().flat_map(|g| &g.packages) {
                if !generation.packages.iter().any(|p| p.name == old.name) {
                    let known = old_manifests.iter().find(|(name, _)| *name == old.name);
                    let called = known.map_or(old.name.clone(), |(_, m)| board::seat(m).name);
                    removed.push((old.name.clone(), old.version.clone(), called));
                }
            }
            for package in &generation.packages {
                let unchanged = before.is_some_and(|g| {
                    g.packages
                        .iter()
                        .any(|p| p.name == package.name && p.id == package.id)
                });
                if unchanged {
                    continue;
                }
                let manifest = staged_view.manifest(&package.id)?;
                let signature_ok =
                    verify_signature(&mut staged_view, &package.id, &manifest).is_ok();
                let tree_ok = match manifest.tree {
                    Some(digest) => staged_view
                        .tree(&digest)
                        .is_ok_and(|tree| manifest.validate_with_tree(&tree).is_ok()),
                    None => false,
                };
                let old = old_manifests
                    .iter()
                    .find(|(name, _)| *name == package.name)
                    .map(|(_, m)| m);
                // 関門の記録の要約（ホストが提案と一緒に置いたもの。署名を確かめる）。
                let gate = staged_view
                    .reader
                    .gate_record(&package.id, TRUSTED)
                    .map_err(|e| read_refusal("関門の記録", e))?;
                let judgment = policy::judge(
                    &Change {
                        previous: old,
                        next: &manifest,
                        next_id: package.id,
                        verified: signature_ok && tree_ok,
                        gate: gate.as_ref(),
                        rollback,
                        rolled_back: marks
                            .iter()
                            .filter(|r| r.covers(&package.id, &package.name, &manifest.version))
                            .max_by_key(|r| r.sequence),
                    },
                    Autonomy::AutoWithinScope,
                );
                changes.push(Proposed {
                    profile,
                    name: package.name.clone(),
                    seat: board::seat(&manifest),
                    asks: board::rights(&match old {
                        Some(old) => policy::wider_caps(&old.caps, &manifest.caps),
                        None => manifest.caps.clone(),
                    }),
                    from: old.map(|m| m.version.clone()),
                    to: manifest.version.clone(),
                    news: manifest.news.clone(),
                    apply: manifest.apply,
                    judgment,
                    purpose: gate.as_ref().map(|g| (g.purpose, g.expect.clone())),
                    evidence: gate.map(|g| g.evidence).unwrap_or_default(),
                });
            }
        }
    }
    let decision = if changes
        .iter()
        .any(|c| c.judgment.decision == Decision::Refuse)
    {
        Decision::Refuse
    } else if removed.is_empty()
        && changes
            .iter()
            .all(|c| c.judgment.decision == Decision::Auto)
    {
        Decision::Auto
    } else {
        Decision::Confirm
    };
    let bytes = next
        .encode()
        .map_err(|e| failed(format!("見出しの枠: {e}")))?;
    Ok(Proposal {
        current,
        next,
        bytes,
        changes,
        removed,
        decision,
    })
}

fn add(view: &mut DiskView<'_>, line: &Line, write: &mut dyn FnMut(&str)) -> Result<(), Refusal> {
    let proposal = propose(view)?;
    let confirm = proposal.confirm();
    let state = match (proposal.decision, &line.confirm) {
        (Decision::Refuse, _) => "refused",
        (Decision::Auto, _) => {
            proposal.write(view)?;
            "applied_automatically"
        }
        (Decision::Confirm, None) => "needs_confirmation",
        (Decision::Confirm, Some(given)) if *given == confirm => {
            proposal.write(view)?;
            "applied"
        }
        (Decision::Confirm, Some(_)) => {
            return Err(coded(
                "PKG_GUEST_STALE_CONFIRMATION",
                "確認の合図がホストの置いた更新と合わない",
                "--confirm を付けずにもう一度流し、新しい合図を取る",
            ));
        }
    };
    let Proposal {
        current,
        next,
        changes,
        removed,
        decision,
        ..
    } = proposal;
    let applied = matches!(state, "applied" | "applied_automatically");
    {
        let rows: Vec<String> = changes
            .iter()
            .map(|c| {
                let reasons: Vec<String> = c
                    .judgment
                    .reasons
                    .iter()
                    .map(|r| format!("{{\"code\":{},\"detail\":{}}}", js(r.code), js(&r.detail)))
                    .collect();
                let evidence: Vec<String> = c.evidence.iter().map(|id| js(id)).collect();
                let (purpose, expect) = c
                    .purpose
                    .as_ref()
                    .map_or((None, None), |(p, e)| (purpose_word(*p), e.as_deref()));
                format!(
                    "{{\"profile\":{},\"name\":{},\"from\":{},\"to\":{},\"apply\":{},\"decision\":{},\"reasons\":{},\"purpose\":{},\"expect\":{},\"evidence\":{}}}",
                    js(c.profile.as_str()),
                    js(&c.name),
                    c.from.as_deref().map_or("null".to_string(), js),
                    js(&c.to),
                    js(c.apply.as_str()),
                    js(c.judgment.decision.as_str()),
                    js_list(&reasons),
                    purpose.map_or("null".to_string(), js),
                    expect.map_or("null".to_string(), js),
                    js_list(&evidence)
                )
            })
            .collect();
        let machine = format!(
            "{{\"schema\":\"kagiroi.pkg.add.v1\",\"state\":{},\"decision\":{},\"autonomy\":{},\"current\":{},\"staged\":{},\"changes\":{},\"removed\":{},\"confirm\":{}}}\n",
            js(state),
            js(decision.as_str()),
            js(Autonomy::AutoWithinScope.as_str()),
            current_json(&current),
            current_json(&next),
            js_list(&rows),
            js_list(
                &removed
                    .iter()
                    .map(|(name, ..)| js(name))
                    .collect::<Vec<_>>()
            ),
            if state == "needs_confirmation" {
                js(&confirm)
            } else {
                "null".to_string()
            }
        );
        if line.json {
            write(&machine);
        } else {
            // A person reads the lines below; a host-side agent reads this
            // copy from the serial log (`dispatch`, `[PKG][JSON]`).
            write(&format!("{MACHINE_COPY}{machine}"));
        }
    }
    if !line.json {
        write(&format!(
            "ホストが置いた更新: system {} → {}、user {} → {}\n",
            current.system.number, next.system.number, current.user.number, next.user.number
        ));
        for c in &changes {
            write(&format!(
                "  {} {} {} → {}  判定 {}\n",
                c.profile.as_str(),
                c.name,
                c.from.as_deref().unwrap_or("（新しい）"),
                c.to,
                c.judgment.decision.as_str()
            ));
            for r in &c.judgment.reasons {
                write(&format!("    {} {}\n", r.code, r.detail));
            }
            if let Some((purpose, expect)) = &c.purpose {
                write(&format!(
                    "    目的: {}\n",
                    purpose_line(*purpose, expect.as_deref())
                ));
            }
            if !c.evidence.is_empty() {
                write(&format!("    証拠: {}\n", c.evidence.join(" ")));
            }
        }
        for (name, version, _) in &removed {
            write(&format!("  {name} {version} を外す\n"));
        }
        match state {
            "refused" => write("照合の通らないものがあるので入れない\n"),
            "needs_confirmation" => write(&format!("入れるには: pkg add --confirm {confirm}\n")),
            _ => write("入れた。次に起動したプロセスから新しい世代を使う\n"),
        }
        for c in changes
            .iter()
            .filter(|c| applied && c.apply == Apply::LiveSwap)
        {
            write(&format!(
                "  {} {} は、動いたまま監督（{SUPERVISOR_JOB}）が入れ替える\n",
                c.name, c.to
            ));
        }
    }
    if state == "refused" {
        return Err(coded(
            "PKG_GUEST_ADD_REFUSED",
            "ホストが置いた更新に、照合の通らないパッケージがある",
            "ホストで kagiroi-pkg image verify --disk を流して直す",
        ));
    }
    Ok(())
}

/// What `pkg run` does: a checked `kex` image to hand to OrchestratorOS, or
/// a `run` line for an `elf` command.
pub(crate) enum Start {
    Kex(Launch),
    Run {
        /// What the program reaches, in a person's words.
        said: String,
        /// `run --only <places> [--window] [--as <name>] <command> [arguments]`.
        line: String,
    },
}

/// `pkg run [--old-data] [--allow <places>] <name> [arguments]`: [`launch`] for a `kex`
/// package, a `run` line for an `elf` package's command. The program reaches
/// the files its manifest's `[caps] fs` names, and with `--allow` this once
/// also those (`kagiroi_pkg_format::reach`): `run --only` has it give up the
/// rest before it starts.
pub(crate) fn start(tokens: &[&[char]], io: &mut Io<'_>) -> Result<Start, Refusal> {
    let line = parse_line(tokens)?;
    let words = match line.words.as_slice() {
        [run, words @ ..] if run == "run" => words,
        _ => return Err(Refusal::Misused),
    };
    // With the data this version had when it was last used.
    let (old_data, words) = match words {
        [old, words @ ..] if old == "--old-data" => (true, words),
        _ => (false, words),
    };
    let (more, words) = match words {
        [allow, places, words @ ..] if allow == "--allow" => {
            (reach::parse(places).ok_or(Refusal::Misused)?, words)
        }
        _ => (Vec::new(), words),
    };
    let [name, args @ ..] = words else {
        return Err(Refusal::Misused);
    };
    if name.starts_with('-') {
        return Err(Refusal::Misused);
    }
    let name = name.clone();
    let Io { read, disk, .. } = io;
    let mut copy = Copy { read: &mut **read };
    let prefix_in_rootfs = copy.prefix_files_here();
    // The versions this image was composed with. The store on the disk may
    // have gone on since.
    let composed: Vec<Sha256Digest> = [Profile::User, Profile::System]
        .into_iter()
        .filter_map(|profile| copy.current(profile).ok())
        .flat_map(|(generation, _)| generation.packages)
        .map(|package| package.id)
        .collect();
    let mut disk_view = match disk.as_deref_mut() {
        Some(disk) => open_disk(disk)?,
        None => None,
    };
    // A folder of its own is on the disk, or nowhere.
    let lasts = disk_view.is_some();
    let view: &mut dyn View = match disk_view.as_mut() {
        Some(view) => view,
        None => &mut copy,
    };
    for profile in [Profile::User, Profile::System] {
        let (generation, _) = view.current(profile)?;
        let Some(package) = generation.packages.iter().find(|p| p.name == name) else {
            continue;
        };
        let manifest = view.manifest(&package.id)?;
        let in_image = composed.contains(&package.id);
        match manifest.kind {
            PackageKind::Kex => return launch_from(view, &name).map(Start::Kex),
            PackageKind::Elf => {
                let (command, path) = manifest
                    .entries
                    .iter()
                    .find_map(|e| e.command.clone().map(|c| (c, e.path.clone())))
                    .ok_or_else(|| failed(format!("{name} にコマンドの入口が無い")))?;
                // A prefix package that only the store disk has is started
                // from there (`run /opt/kagiroi/pkg/...`: LinuxCompat reads
                // it through the store window and checks it before it runs).
                let limits = reach::Limits {
                    fs: reach::with(&manifest.caps.fs, &more),
                    own: lasts.then(|| name.clone()),
                };
                let mut only = reach::text(&limits.fs);
                if manifest.caps.display {
                    only.push_str(" --window");
                }
                if lasts {
                    let old = if old_data { "<" } else { "" };
                    only.push_str(&format!(" --as {name}@{}{old}", manifest.version));
                }
                let mut text = if manifest.layout == Layout::Prefix
                    && !(prefix_in_rootfs && in_image)
                {
                    format!("run --only {only} /opt/kagiroi/pkg/{name}/{path}")
                } else if in_image {
                    format!("run --only {only} {command}")
                } else {
                    return Err(coded(
                        "PKG_GUEST_NOT_COMPOSED",
                        format!(
                            "{name} {} のファイルは / に重ねる形（layout = \"fhs\"）で、いまのイメージに入っていない",
                            manifest.version
                        ),
                        "説明書きを layout = \"prefix\" にして届け直すか、イメージを作り直す",
                    ));
                };
                for arg in args {
                    text.push(' ');
                    text.push_str(arg);
                }
                return Ok(Start::Run {
                    said: format!(
                        "{name} {} が触れるもの: {}",
                        manifest.version,
                        limits.said()
                    ),
                    line: text,
                });
            }
            other => {
                return Err(failed(format!(
                    "{name} は kind {}。pkg run は kex と elf だけ",
                    other.as_str()
                )));
            }
        }
    }
    Err(coded(
        "PKG_GUEST_NOT_IN_GENERATION",
        format!("{name} は入っていない"),
        NOT_IN,
    ))
}

/// What `pkg run` starts: the entry file of a `kex` package, checked
/// against the tree of the package.
pub(crate) struct Launch {
    pub(crate) name: String,
    /// Where it was read.
    pub(crate) path: String,
    pub(crate) image: Vec<u8>,
    pub(crate) runtime: RuntimeId,
    pub(crate) entry: EntryKind,
}

/// `pkg run <name>`: the entry of the named `kex` package of the current
/// generation (user first). From the disk image when there is one; else a
/// `prefix` package's command is in `/usr/local/bin/<command>` when it was
/// composed into the image, and without a command the file is read in
/// `/opt/kagiroi/pkg/<name>/`.
pub(crate) fn launch(tokens: &[&[char]], io: &mut Io<'_>) -> Result<Launch, Refusal> {
    let line = parse_line(tokens)?;
    let [verb, name] = line.words.as_slice() else {
        return Err(Refusal::Misused);
    };
    if verb != "run" {
        return Err(Refusal::Misused);
    }
    let Io { read, disk, .. } = io;
    let mut copy = Copy { read: &mut **read };
    let mut disk_view = match disk.as_deref_mut() {
        Some(disk) => open_disk(disk)?,
        None => None,
    };
    match disk_view.as_mut() {
        Some(view) => launch_from(view, name),
        None => launch_from(&mut copy, name),
    }
}

fn launch_from(view: &mut dyn View, name: &str) -> Result<Launch, Refusal> {
    for profile in [Profile::User, Profile::System] {
        let (generation, _) = view.current(profile)?;
        let Some(package) = generation.packages.iter().find(|p| p.name == name) else {
            continue;
        };
        let manifest = view.manifest(&package.id)?;
        if manifest.kind != PackageKind::Kex {
            return Err(failed(format!(
                "{name} は kind {}。pkg run は kex だけ（ELF は run <コマンド>）",
                manifest.kind.as_str()
            )));
        }
        // 利用者の層から起動する KEX は Linux の libOS の上のもの（システムが自分のアプリを起動する
        // 形と同じ RuntimeId::LINUX・EntryKind::LIBOS）。runtime=native で起動すると、中の Linux の
        // 呼び出しが通らずに終わらないまま残り、そのあとの Linux のプロセスの終わりが詰まる
        // （2026-12-08 にゲストで再現した）。
        if manifest.runtime != Runtime::Linux {
            return Err(coded(
                "PKG_GUEST_KEX_NOT_LINUX",
                "runtime=linux でない kex は pkg run で起動しない（native の KEX はシステムのサーバーの形）",
                "Linux の libOS の上の KEX なら、説明書きを runtime = \"linux\" にして包み直す",
            ));
        }
        let entry = manifest
            .entries
            .first()
            .ok_or_else(|| failed(format!("{name} に入口が無い")))?;
        let tree = view.tree(&manifest.tree.ok_or_else(|| failed("説明書きに木が無い"))?)?;
        let file = tree
            .resolve_file(&entry.path)
            .map_err(|e| failed(format!("{name} の入口: {e}")))?;
        let TreeEntryKind::File { size, sha256, .. } = file.kind.clone() else {
            return Err(failed(format!("{name} の入口がファイルでない")));
        };
        let (path, image) = view.entry_file(name, &file.path, entry.command.as_deref())?;
        if image.len() as u64 != size || Sha256Digest::of(&image) != sha256 {
            return Err(failed(format!("{path} の中身がパッケージの木と違う")));
        }
        let runtime = manifest
            .runtime
            .runtime_id()
            .ok_or_else(|| failed(format!("{name} は動かすものでない")))?;
        let entry_kind = manifest
            .kind
            .entry_kind()
            .ok_or_else(|| failed(format!("{name} は起動の入口でない")))?;
        return Ok(Launch {
            name: name.to_string(),
            path,
            image,
            runtime,
            entry: entry_kind,
        });
    }
    Err(coded(
        "PKG_GUEST_NOT_IN_GENERATION",
        format!("{name} は入っていない"),
        NOT_IN,
    ))
}
