//! A C1 owner snapshot may observe the scheduler's exact two-link retirement
//! frontier. No other multi-link artifact or historical reader is widened.
use crate::{fsio, protected_data as data, scheduler::Active};
use std::{
    fs::{self, File, OpenOptions},
    io,
    os::unix::fs::{FileExt, MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    time::SystemTime,
};

struct Parent {
    path: PathBuf,
    identity: (u64, u64, u32, u32),
    birth: SystemTime,
}
impl Parent {
    fn read(path: &Path) -> io::Result<Self> {
        let metadata = fs::symlink_metadata(path)?;
        if !metadata.is_dir() || metadata.file_type().is_symlink() {
            return Err(data::invalid("containerization_active_parent_invalid"));
        }
        Ok(Self {
            path: path.into(),
            identity: (
                metadata.dev(),
                metadata.ino(),
                metadata.uid(),
                metadata.mode(),
            ),
            birth: metadata.created()?,
        })
    }
    fn unchanged(&self) -> bool {
        Self::read(&self.path)
            .is_ok_and(|other| other.identity == self.identity && other.birth == self.birth)
    }
}

pub(super) struct Observation {
    pub(super) digest: String,
    bytes: Vec<u8>,
    names: Vec<PathBuf>,
    identity: data::Identity,
    birth: SystemTime,
    descriptor: File,
    parents: Vec<Parent>,
}
impl Observation {
    pub(super) fn current(path: &Path, active: &Active) -> io::Result<Self> {
        if path.file_name().and_then(|v| v.to_str()) != Some("active.json")
            || !matches!(active.nlink, 1 | 2)
        {
            return Err(data::invalid("containerization_active_shape_invalid"));
        }
        let root = path
            .parent()
            .ok_or_else(|| data::invalid("containerization_active_root_missing"))?;
        let anchor = root
            .join("active-retirements-v2")
            .join(&active.action)
            .join(format!(
                "{}.{}.{}.json",
                active.epoch,
                active.nonce,
                active.digest.trim_start_matches("sha256:")
            ));
        let mut names = vec![path.into()];
        if active.nlink == 2 {
            data::Directory::private(anchor.parent().unwrap())?;
            names.push(anchor);
        } else if fsio::lexists(&anchor) {
            return Err(data::invalid("containerization_active_unknown_anchor"));
        }
        Self::read(names, &active.payload, &active.digest)
    }

    pub(super) fn historical(anchor: &data::Blob) -> io::Result<Self> {
        if !anchor.unchanged() {
            return Err(data::invalid("containerization_retired_anchor_changed"));
        }
        Self::read(vec![anchor.path.clone()], &anchor.bytes, &anchor.digest)
    }

    fn read(names: Vec<PathBuf>, expected: &[u8], digest: &str) -> io::Result<Self> {
        if !(1..=2).contains(&names.len())
            || expected.is_empty()
            || expected.len() > 1 << 20
            || fsio::sha256_label(expected) != digest
        {
            return Err(data::invalid("containerization_active_input_invalid"));
        }
        let before = fs::symlink_metadata(&names[0])?;
        if !before.is_file()
            || before.file_type().is_symlink()
            || before.uid() != unsafe { libc::geteuid() }
            || before.mode() & 0o7777 != 0o600
            || before.nlink() != names.len() as u64
        {
            return Err(data::invalid("containerization_active_identity_invalid"));
        }
        let parents = names
            .iter()
            .flat_map(|path| path.ancestors().skip(1))
            .map(Parent::read)
            .collect::<io::Result<Vec<_>>>()?;
        let descriptor = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC)
            .open(&names[0])?;
        let observation = Self {
            digest: digest.into(),
            bytes: expected.into(),
            names,
            identity: data::Identity::from(&before),
            birth: before.created()?,
            descriptor,
            parents,
        };
        observation.verify()?;
        Ok(observation)
    }

    fn verify(&self) -> io::Result<()> {
        if self.parents.iter().any(|parent| !parent.unchanged()) {
            return Err(data::invalid("containerization_active_parent_changed"));
        }
        let opened = self.descriptor.metadata()?;
        if data::Identity::from(&opened) != self.identity || opened.created()? != self.birth {
            return Err(data::invalid("containerization_active_descriptor_changed"));
        }
        for path in &self.names {
            let metadata = fs::symlink_metadata(path)?;
            if !path.is_absolute()
                || data::normalized(path)? != *path
                || fs::canonicalize(path)? != *path
                || metadata.file_type().is_symlink()
                || data::Identity::from(&metadata) != self.identity
                || metadata.created()? != self.birth
            {
                return Err(data::invalid("containerization_active_name_changed"));
            }
        }
        let mut bytes = vec![0u8; self.bytes.len() + 1];
        let mut offset = 0;
        while offset < bytes.len() {
            let n = self
                .descriptor
                .read_at(&mut bytes[offset..], offset as u64)?;
            if n == 0 {
                break;
            }
            offset += n;
        }
        bytes.truncate(offset);
        if bytes != self.bytes
            || data::Identity::from(&self.descriptor.metadata()?) != self.identity
            || self.names.iter().any(|path| !self.identity.unchanged(path))
            || self.parents.iter().any(|parent| !parent.unchanged())
        {
            return Err(data::invalid("containerization_active_bytes_changed"));
        }
        Ok(())
    }

    pub(super) fn unchanged(&self) -> bool {
        self.verify().is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn original(root: &Path) -> PathBuf {
        let path = root.join("active.json");
        fs::write(&path, b"original Active payload").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        path
    }
    #[test]
    fn exactly_two_expected_names_keep_the_same_held_object_version() {
        let temp = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(temp.path()).unwrap();
        let path = original(&root);
        let anchor = root.join("retirement.json");
        fs::hard_link(&path, &anchor).unwrap();
        let bytes = fs::read(&path).unwrap();
        let observation = Observation::read(
            vec![path.clone(), anchor.clone()],
            &bytes,
            &fsio::sha256_label(&bytes),
        )
        .unwrap();
        assert!(observation.unchanged());
        assert!(data::Blob::read(&path, 1 << 20, Some(0o600)).is_err());
        fs::remove_file(&path).unwrap();
        assert!(!observation.unchanged());
        let retired = data::Blob::read(&anchor, 1 << 20, Some(0o600)).unwrap();
        assert!(Observation::historical(&retired).unwrap().unchanged());
    }
    #[test]
    fn extra_links_wrong_anchor_and_same_bytes_other_inode_are_rejected() {
        for mutation in ["extra-link", "wrong-anchor", "replacement", "in-place"] {
            let temp = tempfile::tempdir().unwrap();
            let root = fs::canonicalize(temp.path()).unwrap();
            let path = original(&root);
            let anchor = root.join("retirement.json");
            fs::hard_link(&path, &anchor).unwrap();
            let bytes = fs::read(&path).unwrap();
            let observation = Observation::read(
                vec![path.clone(), anchor.clone()],
                &bytes,
                &fsio::sha256_label(&bytes),
            )
            .unwrap();
            crate::test_files::next_file_time();
            match mutation {
                "extra-link" => fs::hard_link(&path, root.join("unknown")).unwrap(),
                "wrong-anchor" => {
                    fs::remove_file(&anchor).unwrap();
                    fs::write(&anchor, &bytes).unwrap();
                }
                "replacement" => {
                    fs::rename(&path, root.join("original-retained")).unwrap();
                    fs::write(&path, &bytes).unwrap();
                }
                "in-place" => fs::write(&path, &bytes).unwrap(),
                _ => unreachable!(),
            }
            assert!(!observation.unchanged(), "{mutation}");
            assert!(
                Observation::read(vec![path, anchor], &bytes, &fsio::sha256_label(&bytes)).is_err()
                    || mutation == "in-place"
            );
        }
    }
}
