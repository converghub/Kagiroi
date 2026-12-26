//! The two-link retirement frontier is read only through its exact original
//! Active/anchor alias pair. A link count alone never makes it admissible.
//! Shared by the successful and failed guest owner readers.
use crate::{
    fsio, protected_data as data,
    scheduler::{Active, StateRoots},
};
use std::{
    fs::{File, OpenOptions},
    io,
    os::unix::fs::OpenOptionsExt,
    path::PathBuf,
};

fn invalid() -> io::Error {
    data::invalid("native_guest_linked_retirement_invalid_or_changed")
}

pub(super) struct Linked {
    paths: [PathBuf; 2],
    held: File,
    identity: data::Identity,
    directories: [data::Directory; 3],
    payload: Vec<u8>,
}
impl Linked {
    pub(super) fn open(active: &Active, roots: &StateRoots) -> io::Result<Self> {
        if active.nlink != 2 {
            return Err(invalid());
        }
        let directory = roots.active_retirements.join(&active.action);
        let anchor = directory.join(format!(
            "{}.{}.{}.json",
            active.epoch,
            active.nonce,
            active.digest.strip_prefix("sha256:").ok_or_else(invalid)?
        ));
        let directories = [
            data::Directory::private(&roots.base_dir)?,
            data::Directory::private(&roots.active_retirements)?,
            data::Directory::private(&directory)?,
        ];
        let held = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC)
            .open(&roots.active)?;
        let identity = data::Identity::from(&held.metadata()?);
        if identity.nlink != 2 || identity.size > crate::scheduler::MAX_ACTIVE_BYTES as u64 {
            return Err(invalid());
        }
        let linked = Self {
            paths: [roots.active.clone(), anchor],
            held,
            identity,
            directories,
            payload: active.payload.clone(),
        };
        linked.check()?;
        Ok(linked)
    }
    pub(super) fn check(&self) -> io::Result<()> {
        let metadata = || -> io::Result<()> {
            if data::Identity::from(&self.held.metadata()?) != self.identity
                || self.paths.iter().any(|p| !self.identity.unchanged(p))
                || self.directories.iter().any(|d| !d.unchanged())
            {
                return Err(invalid());
            }
            Ok(())
        };
        metadata()?;
        for path in &self.paths {
            if fsio::stable_read(path, crate::scheduler::MAX_ACTIVE_BYTES, &[2], Some(0o600))?
                != self.payload
            {
                return Err(invalid());
            }
        }
        metadata()
    }
    pub(super) fn comparison(&self) -> Vec<u8> {
        data::encode(&serde_json::json!({"paths":self.paths,"identity":self.identity}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native_guest::{owner_success::Chain, prebound};
    use std::{fs, os::unix::fs::PermissionsExt, path::Path};

    fn roots(root: &Path) -> StateRoots {
        let base = root.join("state");
        StateRoots {
            repo_root: root.into(),
            git_common_dir: root.join("git"),
            git_common_identity: "a".repeat(64),
            worktree_identity: "b".repeat(64),
            base_dir: base.clone(),
            evidence_dir: root.join("evidence"),
            shared_binding: false,
            flights: root.join("flights"),
            receipts: root.join("receipts"),
            owner_artifacts: root.join("owners"),
            artifact_writers: base.join("writers"),
            active_retirements: base.join("active-retirements-v2"),
            scheduler_lock: base.join("scheduler-v2.lock"),
            intent_lock: base.join("intent.lock"),
            active: base.join("active.json"),
            active_stage: base.join(".active.v2.stage"),
            epoch: base.join("epoch"),
        }
    }
    fn aliases(active: &Active, roots: &StateRoots) -> PathBuf {
        let directory = roots.active_retirements.join(&active.action);
        fsio::create_private_dirs(&directory).unwrap();
        fs::write(&roots.active, &active.payload).unwrap();
        fs::set_permissions(&roots.active, fs::Permissions::from_mode(0o600)).unwrap();
        let anchor = directory.join(format!(
            "{}.{}.{}.json",
            active.epoch,
            active.nonce,
            active.digest.strip_prefix("sha256:").unwrap()
        ));
        fs::hard_link(&roots.active, &anchor).unwrap();
        anchor
    }

    #[test]
    fn guest_linked_retirement_requires_the_original_exact_two_aliases() {
        prebound::writer::with_synthetic_closed_owner(|original| {
            let temp = tempfile::tempdir().unwrap();
            let roots = roots(&fs::canonicalize(temp.path()).unwrap());
            let anchor = aliases(original, &roots);
            let mut active = original.clone();
            active.nlink = 2;
            let deadline = crate::hostproc::monotonic_ms() + 10_000;
            assert!(Chain::open(&active, deadline).is_err());
            let chain = Chain::open_linked_retirement(&active, &roots, deadline).unwrap();
            chain.check(deadline).unwrap();
            assert_eq!(chain.result().json().unwrap()["status"], "done");
            fs::remove_file(&anchor).unwrap();
            assert!(chain.check(deadline).is_err());
            assert!(Chain::open_linked_retirement(&active, &roots, deadline).is_err());
        });
    }

    #[test]
    fn guest_retirement_rejects_extra_links_wrong_alias_and_replacement() {
        prebound::writer::with_synthetic_closed_owner(|original| {
            for mutation in 0..3 {
                let temp = tempfile::tempdir().unwrap();
                let roots = roots(&fs::canonicalize(temp.path()).unwrap());
                let anchor = aliases(original, &roots);
                let mut active = original.clone();
                active.nlink = 2;
                let deadline = crate::hostproc::monotonic_ms() + 10_000;
                let chain = Chain::open_linked_retirement(&active, &roots, deadline).unwrap();
                match mutation {
                    0 => fs::hard_link(&roots.active, roots.base_dir.join("unexpected-third-link"))
                        .unwrap(),
                    1 => {
                        fs::remove_file(&anchor).unwrap();
                        fs::write(&anchor, &active.payload).unwrap();
                        fs::set_permissions(&anchor, fs::Permissions::from_mode(0o600)).unwrap();
                    }
                    2 => {
                        fs::rename(&roots.active, roots.base_dir.join("held-old-active")).unwrap();
                        fs::write(&roots.active, &active.payload).unwrap();
                        fs::set_permissions(&roots.active, fs::Permissions::from_mode(0o600))
                            .unwrap();
                    }
                    _ => unreachable!(),
                }
                assert!(chain.check(deadline).is_err(), "mutation {mutation}");
                assert!(
                    Chain::open_linked_retirement(&active, &roots, deadline).is_err(),
                    "mutation {mutation}"
                );
            }
        });
    }

    #[test]
    fn failed_guest_linked_retirement_uses_the_same_exact_two_alias_guard() {
        use crate::native_guest::{failure::tests::Exit, owner_failure};
        for kind in [Exit::Nonzero, Exit::Timeout, Exit::Signal] {
            let f = owner_failure::tests::closed_as(kind);
            let temp = tempfile::tempdir().unwrap();
            let roots = roots(&fs::canonicalize(temp.path()).unwrap());
            let anchor = aliases(&f.active, &roots);
            let mut active = f.active.clone();
            active.nlink = 2;
            let deadline = crate::hostproc::monotonic_ms() + 10_000;
            // A link count alone never selects the failed chain.
            assert!(owner_failure::Chain::open(&active, deadline).is_err());
            let chain =
                owner_failure::Chain::open_linked_retirement(&active, &roots, deadline).unwrap();
            chain.check(deadline).unwrap();
            assert_eq!(chain.result().json().unwrap()["status"], "awaiting_review");
            // The success reader never accepts a failed frontier.
            assert!(Chain::open_linked_retirement(&active, &roots, deadline).is_err());
            fs::remove_file(&anchor).unwrap();
            fs::write(&anchor, &active.payload).unwrap();
            fs::set_permissions(&anchor, fs::Permissions::from_mode(0o600)).unwrap();
            assert!(chain.check(deadline).is_err());
            assert!(
                owner_failure::Chain::open_linked_retirement(&active, &roots, deadline).is_err()
            );
        }
    }
}
