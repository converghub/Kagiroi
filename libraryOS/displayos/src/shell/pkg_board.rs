//! What the updates view (`ui/shell/updates.rs`) shows of the package store:
//! the update that waits, the packages in use and the generations.
//!
//! The store is read again only when it changed and the view is open
//! ([`super::live::Live::board`] keeps what was read and says how each
//! package runs).
//!
//! Pure code over a [`DiskView`].

use super::core_code::Part;
use super::live::{self, last_changed, mark};
use super::{DiskView, Proposal, Refusal, SUPERVISOR_JOB, View as _, propose, shelf};
use crate::ui::shell::{
    ShellInstalledV1, ShellMomentV1, ShellPackageStateV1, ShellPackageV1, ShellReachV1,
    ShellShelfItemV1, ShellStoreyV1, ShellUpdateChangeV1, ShellUpdateWaitingV1, ShellUpdateWayV1,
};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use kagiroi_pkg_format::policy::Decision;
use kagiroi_pkg_format::{
    Apply, Caps, FsMode, FsScope, Generation, GenerationPackage, Layout, Manifest, PackageKind,
    Profile, Runtime, Sha256Digest,
};

/// Generations of a profile that are told of: the newest.
const MOMENTS_MAX: usize = 24;

/// Where a package stands in the system, and what a person calls it.
#[derive(Clone, Debug)]
pub(super) struct Seat {
    pub(super) storey: ShellStoreyV1,
    pub(super) name: String,
    /// What `pkg run` lets it reach.
    pub(super) reach: Option<[ShellReachV1; 3]>,
    /// The line that opens it.
    pub(super) opens: Option<String>,
}

/// The line that starts a program of the store, when `pkg run` can start it
/// wherever the store is: a file of an `fhs` package is only in the image.
/// One of Linux without a window is for the terminal, and is not offered.
fn opens(manifest: &Manifest) -> Option<String> {
    let can = match manifest.kind {
        PackageKind::Kex => manifest.runtime == Runtime::Linux && !manifest.entries.is_empty(),
        PackageKind::Elf => {
            manifest.layout == Layout::Prefix
                && manifest.caps.display
                && manifest.entries.iter().any(|e| e.command.is_some())
        }
        _ => false,
    };
    can.then(|| format!("pkg run {}", manifest.name))
}

pub(super) fn seat(manifest: &Manifest) -> Seat {
    let part = Part::of(&manifest.name);
    let storey = match manifest.kind {
        PackageKind::Kernel => ShellStoreyV1::Kernel,
        PackageKind::Libos => ShellStoreyV1::Desktop,
        PackageKind::Server => ShellStoreyV1::Services,
        _ if live::is_server(manifest) => ShellStoreyV1::Services,
        _ => ShellStoreyV1::Programs,
    };
    let name = match part {
        Some(part) => part.name().to_string(),
        None if manifest.name == SUPERVISOR_JOB => "サービスの監督".to_string(),
        None => manifest
            .entries
            .iter()
            .find_map(|entry| entry.app.clone())
            .unwrap_or_else(|| manifest.name.clone()),
    };
    // `pkg run` holds the programs of Linux to what they asked for, and the
    // supervisor the services it runs.
    let held = match storey {
        ShellStoreyV1::Programs => manifest.kind == PackageKind::Elf,
        ShellStoreyV1::Services => manifest.service.is_some(),
        _ => false,
    };
    let reach = held.then(|| {
        [FsScope::Home, FsScope::Work, FsScope::Tmp].map(|scope| {
            match manifest.caps.fs.iter().find(|cap| cap.scope == scope) {
                None => ShellReachV1::Hidden,
                Some(cap) if cap.mode == FsMode::Ro => ShellReachV1::Look,
                Some(_) => ShellReachV1::Change,
            }
        })
    });
    let opens = opens(manifest).filter(|_| storey == ShellStoreyV1::Programs);
    Seat {
        storey,
        name,
        reach,
        opens,
    }
}

/// The programs of the store that can be opened. The person's own come
/// first.
pub(super) fn programs(view: &mut DiskView<'_>) -> Result<Vec<ShellInstalledV1>, Refusal> {
    let mut out: Vec<ShellInstalledV1> = Vec::new();
    for profile in [Profile::User, Profile::System] {
        let (now, _) = view.current(profile)?;
        for package in &now.packages {
            let manifest = view.manifest(&package.id)?;
            let Seat { name, opens, .. } = seat(&manifest);
            // `pkg run` takes the person's own of two with one name.
            if let Some(line) = opens
                && !out.iter().any(|known| known.line == line)
            {
                out.push(ShellInstalledV1 {
                    line,
                    sign: shelf::sign(view, &manifest),
                    picture: shelf::picture(view, &package.id, &manifest, &name),
                    title: name,
                });
            }
        }
    }
    Ok(out)
}

/// What `caps` allow, in a person's words.
pub(super) fn rights(caps: &Caps) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    if caps.display {
        out.push("画面".into());
    }
    for fs in &caps.fs {
        out.push(format!("{}（{}）", fs.scope.said(), fs.mode.said()));
    }
    for net in &caps.net {
        let to = if net.host == "*" {
            "どこへでも"
        } else {
            &net.host
        };
        out.push(format!("通信（{to}）"));
    }
    out.dedup();
    if caps.has_special_modes() {
        out.push("管理者の力で動くファイル".into());
    }
    out
}

/// The seats of the packages read so far.
#[derive(Default)]
struct Seats(Vec<(Sha256Digest, Seat)>);

impl Seats {
    fn of(
        &mut self,
        view: &mut DiskView<'_>,
        package: &GenerationPackage,
    ) -> Result<Seat, Refusal> {
        if let Some((_, seat)) = self.0.iter().find(|(id, _)| *id == package.id) {
            return Ok(seat.clone());
        }
        let seat = seat(&view.manifest(&package.id)?);
        self.0.push((package.id, seat.clone()));
        Ok(seat)
    }

    /// What changes from `now` to `then`.
    fn turns(
        &mut self,
        view: &mut DiskView<'_>,
        now: &Generation,
        then: &Generation,
    ) -> Result<Vec<String>, Refusal> {
        let mut out = Vec::new();
        for package in &now.packages {
            match then.packages.iter().find(|p| p.name == package.name) {
                Some(next) if next.id == package.id => {}
                Some(next) => out.push(format!(
                    "{} {} → {}",
                    self.of(view, next)?.name,
                    package.version,
                    next.version
                )),
                None => out.push(format!(
                    "{} {} を外す",
                    self.of(view, package)?.name,
                    package.version
                )),
            }
        }
        for package in &then.packages {
            if !now.packages.iter().any(|p| p.name == package.name) {
                let name = self.of(view, package)?.name;
                out.push(format!("{name} {} を入れる", package.version));
            }
        }
        Ok(out)
    }

    /// What a person calls everything in `generation`.
    fn names(
        &mut self,
        view: &mut DiskView<'_>,
        generation: &Generation,
    ) -> Result<Vec<String>, Refusal> {
        let packages = generation.packages.iter();
        packages
            .map(|package| Ok(self.of(view, package)?.name))
            .collect()
    }

    /// What `generation` brought that the one before it did not have.
    fn brought(
        &mut self,
        view: &mut DiskView<'_>,
        generation: &Generation,
    ) -> Result<String, Refusal> {
        // A store may no longer hold the first ones.
        let before = generation
            .previous
            .as_ref()
            .and_then(|before| view.generation(generation.profile, before.number).ok());
        let Some(before) = before else {
            return Ok(String::new());
        };
        let mut out = Vec::new();
        for package in &generation.packages {
            if !before.packages.iter().any(|p| p.id == package.id) {
                out.push(format!(
                    "{} {}",
                    self.of(view, package)?.name,
                    package.version
                ));
            }
        }
        for package in &before.packages {
            if !generation.packages.iter().any(|p| p.name == package.name) {
                out.push(format!("{} を外した", self.of(view, package)?.name));
            }
        }
        Ok(out.join("、"))
    }
}

/// What changes from `now` to `then`, a line for each package.
pub(super) fn turns(
    view: &mut DiskView<'_>,
    now: &Generation,
    then: &Generation,
) -> Result<Vec<String>, Refusal> {
    Seats::default().turns(view, now, then)
}

/// A program of the store that fell.
pub(super) struct Fell {
    /// What the person knows it as.
    pub(super) name: String,
    pub(super) version: String,
    /// The generation before the one that brought this version (true: of the
    /// person's own packages). Only when nothing else came with it, as going
    /// back takes everything of that generation back, and only to a version
    /// that did not fail itself.
    pub(super) back: Option<(bool, u64)>,
}

/// What there is to say of the program of package `name`, which fell. `None`
/// when it is not in use any more.
pub(super) fn fell(view: &mut DiskView<'_>, name: &str) -> Result<Option<Fell>, Refusal> {
    let mut seats = Seats::default();
    for profile in [Profile::User, Profile::System] {
        let (now, _) = view.current(profile)?;
        let Some(package) = now.packages.iter().find(|p| p.name == name) else {
            continue;
        };
        let before = match &now.previous {
            // The host drops generations of long ago.
            Some(before) => view.generation(profile, before.number).ok(),
            None => None,
        };
        let failed = view.rollbacks()?;
        let failed = |number| {
            failed
                .iter()
                .any(|mark| mark.profile == profile && mark.from_generation == number)
        };
        let back = match before {
            Some(before) if !failed(before.number) => {
                let same = |p: &GenerationPackage| now.packages.iter().any(|q| q.id == p.id);
                let others = before.packages.iter().filter(|p| !same(p));
                let only = now.packages.len() == before.packages.len()
                    && others.map(|p| p.name.as_str()).eq([name]);
                only.then_some((profile == Profile::User, before.number))
            }
            _ => None,
        };
        return Ok(Some(Fell {
            name: seats.of(view, package)?.name,
            version: package.version.clone(),
            back,
        }));
    }
    Ok(None)
}

/// The store's part of the view.
#[derive(Default)]
pub(super) struct Stored {
    /// What of the store can not be read.
    pub(super) trouble: Option<String>,
    pub(super) undo: bool,
    pub(super) waiting: Option<ShellUpdateWaitingV1>,
    /// The confirmation of the update that waits, when it can go in.
    pub(super) confirm: Option<String>,
    /// With the name in the store; how they run is not known here.
    pub(super) packages: Vec<(String, ShellPackageV1)>,
    pub(super) moments: Vec<ShellMomentV1>,
    pub(super) shelf: Vec<ShellShelfItemV1>,
}

pub(super) fn read(view: &mut DiskView<'_>) -> Result<Stored, Refusal> {
    let mut out = Stored::default();
    let mut seats = Seats::default();
    out.shelf = shelf::offers(view)?;
    let marks = view.rollbacks()?;
    for profile in [Profile::User, Profile::System] {
        let (now, _) = view.current(profile)?;
        for package in &now.packages {
            let Seat {
                storey,
                name,
                reach,
                opens,
            } = seats.of(view, package)?;
            let shown = ShellPackageV1 {
                storey,
                name,
                version: package.version.clone(),
                state: ShellPackageStateV1::Rests,
                reach,
                opens,
            };
            out.packages.push((package.name.clone(), shown));
        }
        let mut numbers: Vec<u64> = view
            .generations(profile)?
            .into_iter()
            .map(|(number, _)| number)
            .collect();
        numbers.sort_unstable();
        let old = numbers.len().saturating_sub(MOMENTS_MAX);
        let kept = |at: usize, number: &u64| at >= old || *number == now.number;
        for (_, number) in (0..).zip(numbers).filter(|(at, number)| kept(*at, number)) {
            let generation = view.generation(profile, number)?;
            out.moments.push(ShellMomentV1 {
                own: profile == Profile::User,
                number,
                now: number == now.number,
                failed: marks
                    .iter()
                    .any(|mark| mark.profile == profile && mark.from_generation == number),
                brought: seats.brought(view, &generation)?,
                turns: seats.turns(view, &now, &generation)?,
                holds: seats.names(view, &generation)?,
            });
        }
    }
    let changed = last_changed(view);
    let before = view.current(changed)?.0.previous;
    // The host drops generations of long ago.
    out.undo = before.is_some_and(|before| view.generation(changed, before.number).is_ok());
    match propose(view) {
        Ok(proposal) => {
            let refused = proposal.decision == Decision::Refuse;
            out.confirm = (!refused).then(|| proposal.confirm());
            out.waiting = Some(waiting(&proposal, &out));
        }
        Err(Refusal::Coded {
            code: "PKG_GUEST_NOTHING_STAGED",
            ..
        }) => {}
        Err(why) => {
            out.trouble = Some(format!(
                "届いた更新を読めません: {}",
                why.message().trim_end()
            ));
        }
    }
    Ok(out)
}

fn waiting(proposal: &Proposal, stored: &Stored) -> ShellUpdateWaitingV1 {
    let mut changes: Vec<ShellUpdateChangeV1> = proposal
        .changes
        .iter()
        .map(|change| ShellUpdateChangeV1 {
            storey: change.seat.storey,
            name: change.seat.name.clone(),
            from: change.from.clone(),
            to: Some(change.to.clone()),
            news: change.news.clone(),
            way: match (change.apply, &change.from) {
                _ if Part::of(&change.name).is_some() => ShellUpdateWayV1::InPlace,
                (Apply::LiveSwap, Some(_)) => ShellUpdateWayV1::InPlace,
                (Apply::LiveSwap, None) => ShellUpdateWayV1::AtOnce,
                (Apply::NextLaunch, _) => ShellUpdateWayV1::NextOpen,
                (Apply::Reboot, _) => ShellUpdateWayV1::Restart,
            },
        })
        .collect();
    for (name, version, _) in &proposal.removed {
        let package = stored.packages.iter().find(|(known, _)| known == name);
        changes.push(ShellUpdateChangeV1 {
            storey: package.map_or(ShellStoreyV1::Programs, |(_, p)| p.storey),
            name: package.map_or(name, |(_, p)| &p.name).clone(),
            from: Some(version.clone()),
            to: None,
            news: None,
            way: ShellUpdateWayV1::NextOpen,
        });
    }
    let mut cautions: Vec<String> = Vec::new();
    let mut untested = false;
    for change in &proposal.changes {
        for reason in &change.judgment.reasons {
            let name = &change.seat.name;
            cautions.push(match reason.code {
                "PKG_POLICY_GATE_MISSING"
                | "PKG_POLICY_COMPARE_NOT_VM"
                | "PKG_POLICY_PURPOSE_MISSING"
                | "PKG_POLICY_NO_EVIDENCE" => {
                    untested = true;
                    continue;
                }
                // The way it goes in says it already.
                "PKG_POLICY_OUTSIDE_USER_LAYER" => continue,
                "PKG_POLICY_UNVERIFIED" => {
                    format!("{name}: 署名か中身の照合が通りません。作り直して送ってください")
                }
                "PKG_POLICY_CAPS_WIDENED" | "PKG_POLICY_NEW_PACKAGE_WITH_CAPS"
                    if change.asks.is_empty() =>
                {
                    format!("{name} は、入れるときに準備が要ります")
                }
                "PKG_POLICY_CAPS_WIDENED" => {
                    format!("{name} が新しく使う物: {}", change.asks.join("、"))
                }
                "PKG_POLICY_NEW_PACKAGE_WITH_CAPS" => {
                    format!("{name} が使う物: {}", change.asks.join("、"))
                }
                "PKG_POLICY_NO_TRIAL" => {
                    format!("{name} は、だめでも自動では前の版に戻りません")
                }
                "PKG_POLICY_NO_ROLLBACK" => "入れたあと、前の状態に戻せません".to_string(),
                "PKG_POLICY_ROLLED_BACK" => {
                    format!("{name} のこの版は、前にうまく動きませんでした")
                }
                _ => format!("{name}: {}", reason.detail),
            });
        }
    }
    ShellUpdateWaitingV1 {
        mark: stored.confirm.as_deref().and_then(mark),
        changes,
        cautions,
        untested,
    }
}
