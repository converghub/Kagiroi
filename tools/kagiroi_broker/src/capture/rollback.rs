//! The reversible file portion of a capture transaction. No journal or owner
//! result is published until the original canonical state has been verified.
use super::{Paths, Snapshot, invalid};
use crate::{fsio, native_resources::PreparedFile};
use std::{fs, io, path::Path};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Canonical {
    Absent,
    Original,
    Captured,
}
struct View {
    canonical: Canonical,
    anchor: bool,
    stage: bool,
    quarantine: bool,
}

fn present(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}
fn inspect(
    p: &Paths,
    old: &Option<Snapshot>,
    captured: &Snapshot,
    resource: &PreparedFile,
    fence: &mut impl FnMut() -> io::Result<()>,
    progress: &mut impl FnMut() -> io::Result<()>,
) -> io::Result<View> {
    fence()?;
    if !resource.directory.unchanged(false) {
        return Err(invalid("capture rollback parent changed"));
    }
    let anchor = present(&p.anchor)?;
    let stage = present(&p.stage)?;
    let quarantine = present(&p.quarantine)?;
    let canonical = if present(&p.canonical)? {
        let observed = Snapshot::read_with(&p.canonical, &[1, 2], progress)?;
        if old.as_ref() == Some(&observed) {
            Canonical::Original
        } else if observed == *captured {
            Canonical::Captured
        } else {
            return Err(invalid("capture rollback preserves foreign canonical"));
        }
    } else {
        Canonical::Absent
    };
    if anchor {
        let original = old
            .as_ref()
            .ok_or_else(|| invalid("capture rollback unexpected anchor"))?;
        let links = if canonical == Canonical::Original {
            2
        } else {
            1
        };
        if Snapshot::read_with(&p.anchor, &[links], progress)? != *original {
            return Err(invalid("capture rollback anchor changed"));
        }
    }
    if canonical == Canonical::Original {
        let links = if anchor { 2 } else { 1 };
        if Snapshot::read_with(&p.canonical, &[links], progress)? != *old.as_ref().unwrap() {
            return Err(invalid("capture rollback original link count changed"));
        }
    }
    if old.is_some() && canonical == Canonical::Absent {
        return Err(invalid("capture rollback missing original namespace"));
    }
    if canonical == Canonical::Captured && old.is_some() && !anchor {
        return Err(invalid("capture rollback original anchor missing"));
    }
    if stage && (quarantine || canonical == Canonical::Captured) {
        return Err(invalid("capture rollback extra captured alias"));
    }
    if !stage && !quarantine && canonical != Canonical::Captured {
        return Err(invalid("capture rollback captured inode missing"));
    }
    for (path, exists, links) in [
        (&p.stage, stage, 1),
        (
            &p.canonical,
            canonical == Canonical::Captured,
            if quarantine { 2 } else { 1 },
        ),
        (
            &p.quarantine,
            quarantine,
            if canonical == Canonical::Captured {
                2
            } else {
                1
            },
        ),
    ] {
        if exists {
            resource.identity_at(path, &[links])?;
            if Snapshot::read_with(path, &[links], progress)? != *captured {
                return Err(invalid("capture rollback captured bytes changed"));
            }
        }
    }
    fence()?;
    Ok(View {
        canonical,
        anchor,
        stage,
        quarantine,
    })
}

pub(crate) fn apply(
    p: &Paths,
    old: &Option<Snapshot>,
    captured: &Snapshot,
    resource: &PreparedFile,
    fence: &mut impl FnMut() -> io::Result<()>,
) -> io::Result<()> {
    apply_with(p, old, captured, resource, fence, &mut |_| Ok(()))
}
pub(super) fn apply_with(
    p: &Paths,
    old: &Option<Snapshot>,
    captured: &Snapshot,
    resource: &PreparedFile,
    fence: &mut impl FnMut() -> io::Result<()>,
    edge: &mut impl FnMut(&str) -> io::Result<()>,
) -> io::Result<()> {
    apply_controlled(p, old, captured, resource, fence, &mut || Ok(()), edge)
}

pub(crate) fn apply_bounded(
    p: &Paths,
    old: &Option<Snapshot>,
    captured: &Snapshot,
    resource: &PreparedFile,
    fence: &mut impl FnMut() -> io::Result<()>,
    progress: &mut impl FnMut() -> io::Result<()>,
) -> io::Result<()> {
    apply_controlled(p, old, captured, resource, fence, progress, &mut |_| Ok(()))
}

pub(crate) fn validate_frontier(
    p: &Paths,
    old: &Option<Snapshot>,
    captured: &Snapshot,
    resource: &PreparedFile,
    fence: &mut impl FnMut() -> io::Result<()>,
    progress: &mut impl FnMut() -> io::Result<()>,
    closed: bool,
) -> io::Result<()> {
    let view = inspect(p, old, captured, resource, fence, progress)?;
    if closed
        && (view.anchor
            || view.canonical
                != if old.is_some() {
                    Canonical::Original
                } else {
                    Canonical::Absent
                })
    {
        return Err(invalid("capture rollback restoration not current"));
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn apply_controlled(
    p: &Paths,
    old: &Option<Snapshot>,
    captured: &Snapshot,
    resource: &PreparedFile,
    fence: &mut impl FnMut() -> io::Result<()>,
    progress: &mut impl FnMut() -> io::Result<()>,
    edge: &mut impl FnMut(&str) -> io::Result<()>,
) -> io::Result<()> {
    let view = inspect(p, old, captured, resource, fence, progress)?;
    if view.canonical == Canonical::Captured {
        if !view.quarantine {
            fence()?;
            fs::hard_link(&p.canonical, &p.quarantine)?;
            fsio::fsync_dir(p.canonical.parent().unwrap())?;
            edge("captured_quarantined")?;
        }
        let before = inspect(p, old, captured, resource, fence, progress)?;
        if before.canonical != Canonical::Captured || !before.quarantine {
            return Err(invalid("capture rollback frontier changed"));
        }
        if old.is_some() {
            fs::rename(&p.anchor, &p.canonical)?;
        } else {
            fs::remove_file(&p.canonical)?;
        }
        fsio::fsync_dir(p.canonical.parent().unwrap())?;
        edge("canonical_restored")?;
    } else if view.canonical == Canonical::Original && view.anchor {
        fence()?;
        let before = inspect(p, old, captured, resource, fence, progress)?;
        if before.canonical != Canonical::Original || !before.anchor {
            return Err(invalid("capture rollback anchor frontier changed"));
        }
        fs::remove_file(&p.anchor)?;
        fsio::fsync_dir(p.anchor.parent().unwrap())?;
        edge("unused_anchor_retired")?;
    }
    let final_view = inspect(p, old, captured, resource, fence, progress)?;
    if final_view.anchor
        || final_view.canonical
            != if old.is_some() {
                Canonical::Original
            } else {
                Canonical::Absent
            }
        || (!final_view.stage && !final_view.quarantine)
    {
        return Err(invalid("capture rollback restoration incomplete"));
    }
    edge("restoration_verified")?;
    fence()
}
