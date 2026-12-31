//! The shelf: packages that lie on the desktop disk to be chosen from, and
//! the generations a choice makes here, without the host.
//!
//! The files of a package on the shelf are on the disk already, so putting it
//! in, or taking one out, writes a new generation's record, an index and the
//! unused superblock slot (`kagiroi_pkg_format::compose`). StorageOS holds
//! these writes to the rules it holds the host's to. An update that arrived
//! and waits goes on waiting, on top of the new generation.
//!
//! Pure code over a [`DiskView`].

use super::{
    DiskView, Line, Refusal, SUPERVISOR_JOB, View as _, as_of, board, coded, js, js_list,
    read_refusal, rollback, staged, token, verify_signature, write_slot,
};
use crate::ui::shell::{
    ShellPictureV1, ShellShelfItemV1, ShellShelfStandV1, shell_emblem, shell_picture,
};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use kagiroi_pkg_format::compose::{self, ImageChange, Waiting};
use kagiroi_pkg_format::policy::{self, Autonomy, Change, Decision};
use kagiroi_pkg_format::{
    GenerationPackage, Layout, Manifest, Profile, Sha256Digest, TreeEntryKind,
};

/// What lies on the shelf.
pub(super) fn shelved(view: &mut DiskView<'_>) -> Result<Vec<GenerationPackage>, Refusal> {
    match view.reader.index().shelf().map(|shelf| shelf.number) {
        Some(number) => Ok(view.generation(Profile::Shelf, number)?.packages),
        None => Ok(Vec::new()),
    }
}

/// The package called `name` that is in use, and the profile it is in. The
/// person's own stands before the system's.
fn in_use(
    view: &mut DiskView<'_>,
    name: &str,
) -> Result<Option<(Profile, GenerationPackage)>, Refusal> {
    for profile in [Profile::User, Profile::System] {
        let (now, _) = view.current(profile)?;
        if let Some(package) = now.packages.into_iter().find(|p| p.name == name) {
            return Ok(Some((profile, package)));
        }
    }
    Ok(None)
}

/// The name of what a press names, on the shelf or in use.
pub(super) fn marked(
    view: &mut DiskView<'_>,
    wanted: u64,
    on_shelf: bool,
) -> Result<String, Refusal> {
    let mut among = Vec::new();
    if on_shelf {
        among = shelved(view)?;
    } else {
        for profile in Profile::ALL {
            among.extend(view.current(profile)?.0.packages);
        }
    }
    let found = among.into_iter().find(|p| mark(&p.id) == wanted);
    found.map(|p| p.name).ok_or_else(|| {
        coded(
            "PKG_GUEST_CHANGED_MEANWHILE",
            "押す間に中身が変わりました",
            "もう一度選んでください",
        )
    })
}

/// A version of a package as a number: a press carries it.
fn mark(id: &Sha256Digest) -> u64 {
    super::live::mark(&token_of(id)).unwrap_or(0)
}

fn token_of(id: &Sha256Digest) -> String {
    id.to_hex()[..16].to_string()
}

/// The pictures read so far, by package: a version's never changes.
static PICTURES: spin::Mutex<Vec<(Sha256Digest, ShellPictureV1)>> = spin::Mutex::new(Vec::new());
/// More than a shelf shows; what is no longer on it makes room.
const PICTURES_MAX: usize = 64;

/// The picture the package `id` brings, or the sign its name makes when it
/// brings none that can be read.
pub(super) fn picture(
    view: &mut DiskView<'_>,
    id: &Sha256Digest,
    manifest: &Manifest,
    name: &str,
) -> ShellPictureV1 {
    let mut kept = PICTURES.lock();
    if let Some((_, picture)) = kept.iter().find(|(known, _)| known == id) {
        return picture.clone();
    }
    let icon = manifest
        .entries
        .iter()
        .find_map(|entry| entry.icon.as_ref());
    let brought = icon.and_then(|icon| {
        let tree = view.tree(&manifest.tree?).ok()?;
        let TreeEntryKind::File { size, sha256, .. } = &tree.resolve_file(icon).ok()?.kind else {
            return None;
        };
        if *size > PICTURE_FILE_MAX {
            return None;
        }
        // The store checks what it reads against the digest.
        shell_picture(&view.reader.object(sha256, "アイコン").ok()?)
    });
    let picture = brought.unwrap_or_else(|| shell_emblem(name));
    if kept.len() >= PICTURES_MAX {
        kept.remove(0);
    }
    kept.push((*id, picture.clone()));
    picture
}

/// The largest picture file that is read.
const PICTURE_FILE_MAX: u64 = 1 << 20;

/// The sign the package brings: the text file beside its picture, with the
/// same name and the ending `.sign`. What it says is read where it is drawn
/// (`ui/shell/sign.rs`).
pub(super) fn sign(view: &mut DiskView<'_>, manifest: &Manifest) -> Option<String> {
    let icon = manifest
        .entries
        .iter()
        .find_map(|entry| entry.icon.as_ref())?;
    let path = format!("{}.sign", icon.strip_suffix(".png")?);
    let tree = view.tree(&manifest.tree?).ok()?;
    let TreeEntryKind::File { size, sha256, .. } = &tree.resolve_file(&path).ok()?.kind else {
        return None;
    };
    if *size > SIGN_FILE_MAX {
        return None;
    }
    let text = view.reader.object(sha256, "アイコン").ok()?;
    String::from_utf8(text.to_vec()).ok()
}

/// The largest sign file that is read: `ui/shell/sign.rs` takes no more.
const SIGN_FILE_MAX: u64 = 8 * 1024;

/// What the updates view shows of the shelf.
pub(super) fn offers(view: &mut DiskView<'_>) -> Result<Vec<ShellShelfItemV1>, Refusal> {
    let mut out = Vec::new();
    for package in shelved(view)? {
        let manifest = view.manifest(&package.id)?;
        let stands = match in_use(view, &package.name)? {
            None => ShellShelfStandV1::Offered,
            Some((_, old)) if old.id == package.id => ShellShelfStandV1::InUse(mark(&old.id)),
            Some((_, old)) => ShellShelfStandV1::Other {
                newer: newer(&package.version, &old.version),
                version: old.version,
                mark: mark(&old.id),
            },
        };
        let seat = board::seat(&manifest);
        out.push(ShellShelfItemV1 {
            picture: picture(view, &package.id, &manifest, &seat.name),
            name: seat.name,
            about: manifest.about.clone().unwrap_or_default(),
            news: manifest.news.clone(),
            version: package.version.clone(),
            mark: mark(&package.id),
            stands,
            reach: seat.reach,
            uses: board::rights(&manifest.caps),
            opens: seat.opens,
        });
    }
    Ok(out)
}

/// Whether version `a` comes after `b`, number by number.
fn newer(a: &str, b: &str) -> bool {
    let parts = |text: &str| -> Vec<u64> {
        text.split(|c: char| !c.is_ascii_digit())
            .filter(|part| !part.is_empty())
            .map(|part| part.parse().unwrap_or(u64::MAX))
            .collect()
    };
    parts(a) > parts(b)
}

/// A change of what is in use, read, checked and not written yet.
pub(super) struct Choice {
    /// What a person calls the package.
    pub(super) name: String,
    /// The version in use before, and after.
    pub(super) from: Option<String>,
    pub(super) to: Option<String>,
    /// What it may use, in a person's words.
    pub(super) uses: Vec<String>,
    package: String,
    profile: Profile,
    change: ImageChange,
}

impl Choice {
    /// Names this very change, for a person's confirmation.
    fn confirm(&self) -> String {
        token(&self.change.slot_bytes)
    }

    /// Such as `メモ 1.0 を入れた`.
    pub(super) fn said(&self, done: bool) -> String {
        let name = &self.name;
        match (&self.from, &self.to) {
            (Some(from), Some(to)) => {
                format!(
                    "{name} を {from} から {to} に{}",
                    if done { "した" } else { "する" }
                )
            }
            (None, Some(to)) => format!("{name} {to} を{}", if done { "入れた" } else { "入れる" }),
            (from, None) => format!(
                "{name} {} を{}",
                from.as_deref().unwrap_or_default(),
                if done { "外した" } else { "外す" }
            ),
        }
    }

    pub(super) fn write(&self, view: &mut DiskView<'_>) -> Result<(), Refusal> {
        for (offset, bytes) in &self.change.appends {
            rollback::append(view.reader.source_mut(), *offset, bytes)?;
        }
        // Read back the way the next start reads it, before it counts.
        let (slot, next) = (self.change.slot, self.change.superblock);
        let (made, _) = as_of(view, slot, next)?.current(self.profile)?;
        if made != self.change.generation {
            return Err(coded(
                "PKG_GUEST_WRITE_REFUSED",
                "書いた世代の記録を読み直すと違っている",
                "もう一度。続くときは pkg verify",
            ));
        }
        write_slot(view, slot, &self.change.slot_bytes)
    }
}

/// The change that puts the package of the shelf called `name` in use.
pub(super) fn put(view: &mut DiskView<'_>, name: &str) -> Result<Choice, Refusal> {
    let shelved = shelved(view)?;
    let Some(package) = shelved.into_iter().find(|p| p.name == name) else {
        return Err(coded(
            "PKG_GUEST_NOT_ON_SHELF",
            format!("{name} は棚に無い"),
            "pkg shelf で棚を見る",
        ));
    };
    let old = in_use(view, name)?;
    if old.as_ref().is_some_and(|(_, old)| old.id == package.id) {
        return Err(coded(
            "PKG_GUEST_NO_CHANGE",
            format!("{name} {} はもう入っている", package.version),
            "pkg list で入っているものを見る",
        ));
    }
    let manifest = view.manifest(&package.id)?;
    if manifest.layout == Layout::Fhs {
        return Err(coded(
            "PKG_GUEST_SHELF_LAYOUT",
            format!("{name} は `/` に重ねる形なので、動いているまま入れられない"),
            "ホストで kagiroi-pkg rootfs compose を実行する",
        ));
    }
    let signature_ok = verify_signature(view, &package.id, &manifest).is_ok();
    let tree_ok = match manifest.tree {
        Some(digest) => view
            .tree(&digest)
            .is_ok_and(|tree| manifest.validate_with_tree(&tree).is_ok()),
        None => false,
    };
    let before = match &old {
        Some((_, old)) => Some(view.manifest(&old.id)?),
        None => None,
    };
    let marks = view.rollbacks()?;
    let gate = view
        .reader
        .gate_record(&package.id, super::TRUSTED)
        .map_err(|e| read_refusal("関門の記録", e))?;
    // The person chose it by name, which is the confirmation the policy may
    // ask for; what it refuses stays out.
    let judgment = policy::judge(
        &Change {
            previous: before.as_ref(),
            next: &manifest,
            next_id: package.id,
            verified: signature_ok && tree_ok,
            gate: gate.as_ref(),
            rollback: true,
            rolled_back: marks
                .iter()
                .filter(|r| r.covers(&package.id, &package.name, &manifest.version))
                .max_by_key(|r| r.sequence),
        },
        Autonomy::AutoWithinScope,
    );
    if judgment.decision == Decision::Refuse {
        let why: Vec<&str> = judgment.reasons.iter().map(|r| r.detail.as_str()).collect();
        return Err(coded(
            "PKG_GUEST_ADD_REFUSED",
            format!("{name} は入れられない: {}", why.join("、")),
            "ホストで作り直して棚に置き直す",
        ));
    }
    let profile = old.map_or_else(|| Profile::home_of(manifest.kind), |(profile, _)| profile);
    let to = Some(package.version.clone());
    plan(
        view,
        profile,
        &manifest,
        compose::Change::Put(package),
        (before.map(|m| m.version), to),
    )
}

/// The change that takes the package in use called `name` out.
pub(super) fn take(view: &mut DiskView<'_>, name: &str) -> Result<Choice, Refusal> {
    let Some((profile, package)) = in_use(view, name)? else {
        return Err(coded(
            "PKG_GUEST_NOT_IN_USE",
            format!("{name} は入っていない"),
            "pkg list で入っているものを見る",
        ));
    };
    let manifest = view.manifest(&package.id)?;
    if !Profile::Shelf.admits(manifest.kind) || name == SUPERVISOR_JOB {
        return Err(coded(
            "PKG_GUEST_PART_OF_SYSTEM",
            format!("{name} はデスクトップの一部なので外せない"),
            "前の版に戻すには pkg undo system",
        ));
    }
    plan(
        view,
        profile,
        &manifest,
        compose::Change::Take(name.to_string()),
        (Some(package.version), None),
    )
}

/// What waits is kept: one that can not be read is told of, not thrown away.
fn waiting(view: &mut DiskView<'_>) -> Result<Option<Waiting>, Refusal> {
    let Some(next) = staged(view) else {
        return Ok(None);
    };
    let slot = 1 - view.reader.slot();
    let mut then = as_of(view, slot, next)?;
    Ok(Some(Waiting {
        superblock: next,
        index: then.reader.index().clone(),
        system: then.current(Profile::System)?.0,
        user: then.current(Profile::User)?.0,
    }))
}

fn plan(
    view: &mut DiskView<'_>,
    profile: Profile,
    manifest: &Manifest,
    change: compose::Change,
    (from, to): (Option<String>, Option<String>),
) -> Result<Choice, Refusal> {
    let refused = |e: kagiroi_pkg_format::Error| {
        coded(
            e.code(),
            format!("新しい世代を組めない: {e}"),
            "pkg list と pkg shelf で今の中身を見る",
        )
    };
    let waiting = waiting(view)?;
    let (now, _) = view.current(profile)?;
    let change = compose::plan(
        view.reader.slot(),
        view.reader.superblock(),
        view.reader.index(),
        &now,
        &change,
        waiting.as_ref(),
    )
    .map_err(refused)?;
    let mut manifests: Vec<(Sha256Digest, Manifest)> = Vec::new();
    for package in &change.generation.packages {
        manifests.push((package.id, view.manifest(&package.id)?));
    }
    let of = |id: &Sha256Digest| manifests.iter().find(|(known, _)| known == id);
    change
        .generation
        .check_manifests(|id| of(id).map(|(_, manifest)| manifest))
        .map_err(refused)?;
    Ok(Choice {
        name: board::seat(manifest).name,
        from,
        to,
        uses: board::rights(&manifest.caps),
        package: manifest.name.clone(),
        profile,
        change,
    })
}

/// `pkg install <name>` and `pkg remove <name>`.
pub(super) fn choose(
    view: &mut DiskView<'_>,
    choice: &Choice,
    verb: &str,
    line: &Line,
    write: &mut dyn FnMut(&str),
) -> Result<(), Refusal> {
    let confirm = choice.confirm();
    let done = match &line.confirm {
        None => false,
        Some(given) if *given == confirm => {
            choice.write(view)?;
            true
        }
        Some(_) => return Err(super::stale()),
    };
    if line.json {
        let or_null = |text: &Option<String>| text.as_deref().map_or("null".to_string(), js);
        write(&format!(
            "{{\"schema\":\"kagiroi.pkg.{verb}.v1\",\"state\":{},\"name\":{},\"profile\":{},\"from\":{},\"to\":{},\"generation\":{},\"uses\":{},\"confirm\":{}}}\n",
            js(if done { "done" } else { "needs_confirmation" }),
            js(&choice.package),
            js(choice.profile.as_str()),
            or_null(&choice.from),
            or_null(&choice.to),
            choice.change.generation.number,
            js_list(&choice.uses.iter().map(|one| js(one)).collect::<Vec<_>>()),
            if done {
                "null".to_string()
            } else {
                js(&confirm)
            }
        ));
        return Ok(());
    }
    write(&format!("{}\n", choice.said(done)));
    if choice.to.is_some() {
        write(&format!("  使う物: {}\n", used(&choice.uses)));
    }
    if done {
        write("戻すには: pkg undo\n");
    } else {
        write(&format!(
            "進めるには: pkg {} --confirm {confirm}\n",
            line.words.join(" ")
        ));
    }
    Ok(())
}

fn used(uses: &[String]) -> String {
    if uses.is_empty() {
        "専用の置き場だけ".to_string()
    } else {
        uses.join("、")
    }
}

/// `pkg shelf`: what can be chosen, and what of it is in use.
pub(super) fn list(
    view: &mut DiskView<'_>,
    json: bool,
    write: &mut dyn FnMut(&str),
) -> Result<(), Refusal> {
    let mut rows = Vec::new();
    for package in shelved(view)? {
        let manifest = view.manifest(&package.id)?;
        let old = in_use(view, &package.name)?.map(|(_, old)| old);
        let about = manifest.about.as_deref().unwrap_or_default();
        let uses = board::rights(&manifest.caps);
        if json {
            rows.push(format!(
                "{{\"name\":{},\"version\":{},\"about\":{},\"uses\":{},\"in_use\":{}}}",
                js(&package.name),
                js(&package.version),
                js(about),
                js_list(&uses.iter().map(|one| js(one)).collect::<Vec<_>>()),
                old.map_or("null".to_string(), |old| js(&old.version)),
            ));
            continue;
        }
        let stands = match &old {
            Some(old) if old.id == package.id => "入っている".to_string(),
            Some(old) => format!("{} が入っている", old.version),
            None => "入れられる".to_string(),
        };
        let name = board::seat(&manifest).name;
        write(&format!(
            "  {:<16} {:<8} {stands}  {name}: {about}\n",
            package.name, package.version
        ));
        write(&format!("  {:<16} 使う物: {}\n", "", used(&uses)));
        rows.push(String::new());
    }
    if json {
        write(&format!(
            "{{\"schema\":\"kagiroi.pkg.shelf.v1\",\"packages\":{}}}\n",
            js_list(&rows)
        ));
    } else if rows.is_empty() {
        write("棚には何も無い\n");
    } else {
        write("入れるには: pkg install <名前>    外すには: pkg remove <名前>\n");
    }
    Ok(())
}
