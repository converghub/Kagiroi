//! A signed producer that never published its plan has no resumable success.
//! Keep the private plan bytes, empty receipt inode and any workload assets
//! untouched. This observation supplies no right to replay or delete them.
use super::{Binding, publication::PLAN, seal};
use crate::{fsio, protected_data as data};
use serde_json::{Value, json};
use std::{io, path::Path};

pub(crate) struct Unplanned {
    binding: Binding,
    owner: data::Directory,
    private_plan: data::Blob,
}

impl Unplanned {
    /// The caller authenticates `binding` from the original NativeLaunchV1
    /// and validates the failure/cleanup chain. A reservation alone cannot
    /// establish either of those facts.
    pub(crate) fn observe(binding: &Binding, owner: &Path) -> io::Result<Self> {
        binding.validate(owner)?;
        let directory = data::Directory::private(owner)?;
        require_unplanned(binding, owner)?;
        let private_plan = data::Blob::read(
            &binding.publication_plan.path,
            fsio::MAX_RECEIPT_BYTES,
            Some(0o600),
        )?;
        binding
            .publication_plan
            .identity_at(&private_plan.path, &[1])?;
        let preserved = Self {
            binding: binding.clone(),
            owner: directory,
            private_plan,
        };
        preserved.verify()?;
        Ok(preserved)
    }

    pub(crate) fn verify(&self) -> io::Result<()> {
        require_unplanned(&self.binding, &self.owner.path)?;
        if !self.owner.unchanged() || !self.private_plan.unchanged() {
            return Err(data::invalid("containerization_unplanned_inputs_changed"));
        }
        Ok(())
    }

    pub(crate) fn reference(&self) -> Value {
        json!({"contract":"NativeContainerizationUnplannedResourcesV1",
            "producer":self.binding,
            "private_plan":{"path":self.private_plan.path,"digest":self.private_plan.digest,
                "identity":self.private_plan.identity},
            "plan_publication_present":false,"producer_receipt_present":false,
            "disposition":"retain_original_private_bytes_and_unexposed_assets",
            "success_authorized":false,"workload_replayed":false,
            "acceptance_eligible":false,"release_proof":false,"direct_merge":false})
    }
}

fn require_unplanned(binding: &Binding, owner: &Path) -> io::Result<()> {
    binding.validate(owner)?;
    // The producer has no stage/write aliases. Unknown aliases are never
    // treated as an absent plan or silently removed by failure closure.
    if [
        owner.join(PLAN),
        owner.join(format!(".{PLAN}.stage")),
        owner.join(format!(".{PLAN}.write")),
    ]
    .iter()
    .any(|path| fsio::lexists(path))
    {
        return Err(data::invalid("containerization_unplanned_public_frontier"));
    }
    seal::verify_empty(&binding.reservation)?;
    // The private plan may contain no bytes, a prefix, or a complete JSON.
    // None is interpreted as a success decision before its public link.
    if !binding.publication_plan.directory.unchanged(true) {
        return Err(data::invalid(
            "containerization_unplanned_directory_changed",
        ));
    }
    for entry in std::fs::read_dir(&binding.publication_plan.directory.path)? {
        if entry?.path() != binding.publication_plan.path {
            return Err(data::invalid("containerization_unplanned_unknown_entry"));
        }
    }
    binding
        .publication_plan
        .identity_at(&binding.publication_plan.path, &[1])?;
    if let Some(previous) = &binding.previous {
        previous.verify_before_exec()?;
    } else if fsio::lexists(&binding.destination) {
        return Err(data::invalid("containerization_unplanned_receipt_exists"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::containerization_producer::Kind;
    use std::{
        fs,
        os::unix::fs::{MetadataExt, PermissionsExt},
        path::PathBuf,
    };

    struct Fixture {
        _temporary: tempfile::TempDir,
        owner: PathBuf,
        binding: Binding,
    }
    fn fixture(kind: Kind) -> Fixture {
        let temporary = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(temporary.path()).unwrap();
        let source = "a".repeat(64);
        let action = "b".repeat(64);
        let nonce = "c".repeat(64);
        let owner = root
            .join("out/run/build-broker/owner-artifacts-v2")
            .join(&action)
            .join(format!("1.{nonce}"));
        fsio::create_private_dirs(&owner).unwrap();
        let destination = kind.destination(&root, &source).unwrap();
        fsio::create_private_dirs(destination.parent().unwrap()).unwrap();
        if kind == Kind::SwiftRunner {
            fs::write(&destination, b"{\"previous\":true}\n").unwrap();
            fs::set_permissions(&destination, fs::Permissions::from_mode(0o600)).unwrap();
        }
        let binding = Binding::prepare(
            kind,
            &root,
            &source,
            &action,
            1,
            &nonce,
            &owner,
            super::super::plan_auth::Signer::new()
                .unwrap()
                .verification_key(),
            &mut |value| {
                if *value != json!({"previous":true}) {
                    return Err(data::invalid("test_previous_invalid"));
                }
                Ok(())
            },
        )
        .unwrap();
        Fixture {
            _temporary: temporary,
            owner,
            binding,
        }
    }

    #[test]
    fn unpublished_plan_bytes_and_partial_assets_remain_failure_only_and_untouched() {
        for kind in [Kind::SwiftRunner, Kind::BoundaryPolicyWorkload] {
            for bytes in [&b""[..], b"{\"par", b"{\"status\":\"done\"}\n"] {
                let f = fixture(kind);
                let plan = &f.binding.publication_plan.path;
                fs::write(plan, bytes).unwrap();
                let plan_identity = data::Identity::at(plan).unwrap();
                let asset = f
                    .binding
                    .destination
                    .parent()
                    .unwrap()
                    .join("partial-asset.bin");
                fs::write(&asset, b"unexposed workload asset").unwrap();
                let asset_identity = data::Identity::at(&asset).unwrap();
                let previous = f.binding.destination.exists().then(|| {
                    (
                        fs::read(&f.binding.destination).unwrap(),
                        data::Identity::at(&f.binding.destination).unwrap(),
                    )
                });
                let observed = Unplanned::observe(&f.binding, &f.owner).unwrap();
                observed.verify().unwrap();
                assert_eq!(observed.reference()["success_authorized"], false);
                assert_eq!(
                    observed.reference()["private_plan"]["digest"],
                    fsio::sha256_label(bytes)
                );
                assert_eq!(fs::read(plan).unwrap(), bytes);
                assert!(plan_identity.unchanged(plan));
                assert!(asset_identity.unchanged(&asset));
                assert_eq!(fs::read(&asset).unwrap(), b"unexposed workload asset");
                if let Some((bytes, identity)) = previous {
                    assert_eq!(fs::read(&f.binding.destination).unwrap(), bytes);
                    assert!(identity.unchanged(&f.binding.destination));
                }
            }
        }
    }

    #[test]
    fn an_unplanned_failure_rejects_public_or_foreign_plan_frontiers_without_repair() {
        for slot in [
            PLAN.to_string(),
            format!(".{PLAN}.stage"),
            format!(".{PLAN}.write"),
        ] {
            let f = fixture(Kind::BoundaryPolicyWorkload);
            let path = f.owner.join(slot);
            fs::write(&path, b"foreign frontier").unwrap();
            let inode = fs::metadata(&path).unwrap().ino();
            assert!(Unplanned::observe(&f.binding, &f.owner).is_err());
            assert_eq!(fs::read(&path).unwrap(), b"foreign frontier");
            assert_eq!(fs::metadata(&path).unwrap().ino(), inode);
        }
    }

    #[test]
    fn a_receipt_write_or_rebound_plan_cannot_close_as_unplanned() {
        let f = fixture(Kind::BoundaryPolicyWorkload);
        let observed = Unplanned::observe(&f.binding, &f.owner).unwrap();
        let plan = &f.binding.publication_plan.path;
        let retained = plan.with_extension("retained");
        fs::rename(plan, &retained).unwrap();
        fs::write(plan, b"").unwrap();
        fs::set_permissions(plan, fs::Permissions::from_mode(0o600)).unwrap();
        assert!(observed.verify().is_err());
        assert!(Unplanned::observe(&f.binding, &f.owner).is_err());
        assert!(retained.exists());

        let f = fixture(Kind::BoundaryPolicyWorkload);
        fs::write(&f.binding.reservation.path, b"partial producer receipt").unwrap();
        assert!(Unplanned::observe(&f.binding, &f.owner).is_err());
        assert_eq!(
            fs::read(&f.binding.reservation.path).unwrap(),
            b"partial producer receipt"
        );
    }

    #[test]
    fn private_plan_mutation_or_unexpected_link_invalidates_the_observation() {
        let f = fixture(Kind::BoundaryPolicyWorkload);
        let observed = Unplanned::observe(&f.binding, &f.owner).unwrap();
        fs::write(&f.binding.publication_plan.path, b"changed").unwrap();
        assert!(observed.verify().is_err());

        let f = fixture(Kind::BoundaryPolicyWorkload);
        let other = f.owner.join("other-plan-link");
        fs::hard_link(&f.binding.publication_plan.path, &other).unwrap();
        assert!(Unplanned::observe(&f.binding, &f.owner).is_err());
        assert_eq!(fs::metadata(&other).unwrap().nlink(), 2);
    }
}
