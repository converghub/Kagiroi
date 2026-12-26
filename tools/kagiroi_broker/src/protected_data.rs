//! Stable bounded artifact reads, without FIFO open races or duplicate keys.

use crate::fsio;
use serde::{
    Deserialize, Deserializer,
    de::{self, MapAccess, SeqAccess, Visitor},
};
use serde_json::{Map, Number, Value};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::{
    fmt,
    fs::{self, OpenOptions},
    io::{self, Read},
    path::{Component, Path, PathBuf},
};

pub const INPUT_MAX_BYTES: usize = 64 << 20;
pub fn invalid(reason: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, reason)
}
pub fn hex64(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
pub fn digest(value: &Value) -> bool {
    value
        .as_str()
        .and_then(|s| s.strip_prefix("sha256:"))
        .is_some_and(hex64)
}
pub fn keys(value: &Value, expected: &[&str]) -> bool {
    value
        .as_object()
        .is_some_and(|v| v.len() == expected.len() && expected.iter().all(|k| v.contains_key(*k)))
}
pub fn encode(value: &Value) -> Vec<u8> {
    format!("{}\n", fsio::canonical_json(value)).into_bytes()
}
pub fn normalized(path: &Path) -> io::Result<PathBuf> {
    let mut result = PathBuf::new();
    for part in path.components() {
        match part {
            Component::RootDir | Component::Normal(_) => result.push(part.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                if matches!(result.components().next_back(), Some(Component::Normal(_))) {
                    result.pop();
                } else if !result.is_absolute() {
                    result.push("..");
                }
            }
            Component::Prefix(_) => return Err(invalid("unsupported_development_path_prefix")),
        }
    }
    Ok(result)
}
pub fn absolute(root: &Path, path: &Path) -> io::Result<PathBuf> {
    let joined = if path.is_absolute() {
        path.to_path_buf()
    } else {
        root.join(path)
    };
    let result = normalized(&joined)?;
    if !result.is_absolute() {
        return Err(invalid("development_path_is_not_absolute"));
    }
    Ok(result)
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Identity {
    pub device: u64,
    pub inode: u64,
    pub size: u64,
    pub nlink: u64,
    pub mode: u32,
    pub uid: u32,
    pub mtime: (i64, i64),
    pub ctime: (i64, i64),
}
impl Identity {
    pub fn from(metadata: &fs::Metadata) -> Self {
        Self {
            device: metadata.dev(),
            inode: metadata.ino(),
            size: metadata.size(),
            nlink: metadata.nlink(),
            mode: metadata.mode(),
            uid: metadata.uid(),
            mtime: (metadata.mtime(), metadata.mtime_nsec()),
            ctime: (metadata.ctime(), metadata.ctime_nsec()),
        }
    }
    pub fn at(path: &Path) -> io::Result<Self> {
        Ok(Self::from(&fs::symlink_metadata(path)?))
    }
    pub fn unchanged(&self, path: &Path) -> bool {
        Self::at(path).is_ok_and(|value| value == *self)
    }
}

/// A directory's namespace identity excludes timestamps: creating a child is
/// allowed, replacing the directory or changing its protection is not.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Directory {
    pub path: PathBuf,
    identity: (u64, u64, u32, u32),
}
impl Directory {
    fn read(path: &Path) -> io::Result<Self> {
        let metadata = fs::symlink_metadata(path)?;
        if !metadata.is_dir() || metadata.file_type().is_symlink() {
            return Err(invalid("artifact_ancestor_not_a_real_directory"));
        }
        Ok(Self {
            path: path.into(),
            identity: (
                metadata.dev(),
                metadata.ino(),
                metadata.mode(),
                metadata.uid(),
            ),
        })
    }
    pub fn protected(path: &Path) -> io::Result<Self> {
        if !path.is_absolute() || normalized(path)? != path || fs::canonicalize(path)? != path {
            return Err(invalid("artifact_directory_not_canonical"));
        }
        let directory = Self::read(path)?;
        if directory.identity.3 != unsafe { libc::geteuid() } || directory.identity.2 & 0o022 != 0 {
            return Err(invalid("artifact_directory_not_protected"));
        }
        Ok(directory)
    }
    pub fn private(path: &Path) -> io::Result<Self> {
        let directory = Self::protected(path)?;
        if directory.identity.2 & 0o7777 != 0o700 {
            return Err(invalid("artifact_directory_not_private"));
        }
        Ok(directory)
    }
    pub fn unchanged(&self) -> bool {
        Self::read(&self.path).is_ok_and(|current| current == *self)
    }
}

#[derive(Clone, Debug)]
pub struct Blob {
    pub path: PathBuf,
    pub identity: Identity,
    pub bytes: Vec<u8>,
    pub digest: String,
}
impl Blob {
    pub fn read(path: &Path, maximum: usize, exact_mode: Option<u32>) -> io::Result<Self> {
        Self::read_with(path, maximum, exact_mode, || Ok(()))
    }
    fn read_with(
        path: &Path,
        maximum: usize,
        exact_mode: Option<u32>,
        before_open: impl FnOnce() -> io::Result<()>,
    ) -> io::Result<Self> {
        let (identity, bytes) = Self::read_unhashed(path, maximum, exact_mode, before_open)?;
        Ok(Self {
            path: path.into(),
            identity,
            digest: fsio::sha256_label(&bytes),
            bytes,
        })
    }
    /// Every check of `read`; the digest, a function of the bytes, is left
    /// to the caller.
    fn read_unhashed(
        path: &Path,
        maximum: usize,
        exact_mode: Option<u32>,
        before_open: impl FnOnce() -> io::Result<()>,
    ) -> io::Result<(Identity, Vec<u8>)> {
        if !path.is_absolute()
            || absolute(Path::new("/"), path)?.as_os_str() != path.as_os_str()
            || fs::canonicalize(path)?.as_os_str() != path.as_os_str()
        {
            return Err(invalid("development_artifact_path_not_canonical"));
        }
        let ancestors = path
            .ancestors()
            .skip(1)
            .map(Directory::read)
            .collect::<io::Result<Vec<_>>>()?;
        let metadata = fs::symlink_metadata(path)?;
        let identity = Identity::from(&metadata);
        if !metadata.is_file()
            || metadata.file_type().is_symlink()
            || metadata.uid() != unsafe { libc::geteuid() }
            || metadata.nlink() != 1
            || metadata.mode() & 0o022 != 0
            || exact_mode.is_some_and(|mode| metadata.mode() & 0o7777 != mode)
            || metadata.size() > maximum as u64
        {
            return Err(invalid("development_artifact_not_bounded_protected_data"));
        }
        before_open()?;
        let mut file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC)
            .open(path)?;
        if Identity::from(&file.metadata()?) != identity {
            return Err(invalid("development_artifact_changed_before_open"));
        }
        let mut bytes = Vec::new();
        file.by_ref()
            .take(maximum as u64 + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() as u64 != identity.size
            || bytes.len() > maximum
            || Identity::from(&file.metadata()?) != identity
            || !identity.unchanged(path)
            || ancestors.iter().any(|directory| !directory.unchanged())
        {
            return Err(invalid("development_artifact_changed_during_read"));
        }
        Ok((identity, bytes))
    }
    pub fn json(&self) -> io::Result<Value> {
        unique_json(&self.bytes)
    }
    /// The same read and checks as `read`, deciding on the identity and the
    /// full bytes; the digest of equal bytes is equal, so it is not computed.
    pub fn unchanged(&self) -> bool {
        Self::read_unhashed(&self.path, self.bytes.len(), None, || Ok(()))
            .is_ok_and(|(identity, bytes)| identity == self.identity && bytes == self.bytes)
    }
}

/// A `Blob` whose file stays open (`O_NOFOLLOW | O_CLOEXEC`) after its read.
/// `unchanged` makes the same decision as `Blob::unchanged` (canonical real
/// ancestors, the same single-link inode with the same identity, and the
/// exact bytes) without resolving the path from `/` or hashing again: the
/// digest is a function of the bytes, which are compared in full.
pub struct HeldBlob {
    pub blob: Blob,
    file: fs::File,
    ancestors: Vec<Directory>,
}
impl Blob {
    pub fn hold(&self) -> io::Result<HeldBlob> {
        let ancestors = self
            .path
            .ancestors()
            .skip(1)
            .map(Directory::read)
            .collect::<io::Result<Vec<_>>>()?;
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC)
            .open(&self.path)?;
        let held = HeldBlob {
            blob: self.clone(),
            file,
            ancestors,
        };
        if !held.unchanged() {
            return Err(invalid("development_artifact_changed_before_hold"));
        }
        Ok(held)
    }
}
impl HeldBlob {
    pub fn unchanged(&self) -> bool {
        self.ancestors.iter().all(Directory::unchanged)
            && self.object_unchanged()
            && self.ancestors.iter().all(Directory::unchanged)
    }
    /// Final identity sweep after a caller has read a whole held-source batch.
    /// Callers must still perform `unchanged` for the original bytes first.
    pub fn metadata_unchanged(&self) -> bool {
        self.ancestors.iter().all(Directory::unchanged)
            && self
                .file
                .metadata()
                .is_ok_and(|m| Identity::from(&m) == self.blob.identity)
            && self.blob.identity.unchanged(&self.blob.path)
            && self.ancestors.iter().all(Directory::unchanged)
    }
    /// The object checks alone, for a caller that has just checked the shared
    /// ancestors of several blobs (`ancestors()`).
    ///
    /// The held descriptor reads the held inode by construction, so the
    /// identities are observed once, after the read: any write, truncation,
    /// replacement or rename changes the descriptor's or the name's
    /// identity (inode, length, mtime, ctime) and is seen there, and a store
    /// that leaves the metadata unchanged is seen by the full byte compare.
    pub fn object_unchanged(&self) -> bool {
        use std::os::unix::fs::FileExt;
        let identity = &self.blob.identity;
        // One byte more than the retained length shows growth. A short read
        // of a regular file is its end; the identity after the read (length
        // included) is compared below, so stopping there cannot accept a
        // different file.
        let mut current = vec![0u8; self.blob.bytes.len() + 1];
        let mut offset = 0usize;
        while offset < current.len() {
            match self.file.read_at(&mut current[offset..], offset as u64) {
                Ok(0) => break,
                Ok(n) => {
                    offset += n;
                    if offset < current.len() {
                        break;
                    }
                }
                Err(_) => return false,
            }
        }
        offset == self.blob.bytes.len()
            && current[..offset] == self.blob.bytes[..]
            && self
                .file
                .metadata()
                .is_ok_and(|m| Identity::from(&m) == *identity)
            && identity.unchanged(&self.blob.path)
    }
    pub fn ancestors(&self) -> &[Directory] {
        &self.ancestors
    }
}

pub fn write_json(path: &Path, value: &Value) -> io::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| invalid("development_artifact_parent_missing"))?;
    if fs::canonicalize(parent)? != parent || !fsio::protected_dir(parent) {
        return Err(invalid("development_artifact_parent_changed"));
    }
    fsio::atomic_write(path, &encode(value), ".development-cycle.")?;
    fsio::fsync_dir(parent)
}

struct Unique(Value);
impl<'de> Deserialize<'de> for Unique {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = Unique;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("JSON with unique object keys")
            }
            fn visit_bool<E: de::Error>(self, v: bool) -> Result<Unique, E> {
                Ok(Unique(Value::Bool(v)))
            }
            fn visit_i64<E: de::Error>(self, v: i64) -> Result<Unique, E> {
                Ok(Unique(Value::Number(v.into())))
            }
            fn visit_u64<E: de::Error>(self, v: u64) -> Result<Unique, E> {
                Ok(Unique(Value::Number(v.into())))
            }
            fn visit_f64<E: de::Error>(self, v: f64) -> Result<Unique, E> {
                Number::from_f64(v)
                    .map(|n| Unique(Value::Number(n)))
                    .ok_or_else(|| E::custom("nonfinite JSON number"))
            }
            fn visit_str<E: de::Error>(self, v: &str) -> Result<Unique, E> {
                Ok(Unique(Value::String(v.into())))
            }
            fn visit_string<E: de::Error>(self, v: String) -> Result<Unique, E> {
                Ok(Unique(Value::String(v)))
            }
            fn visit_unit<E: de::Error>(self) -> Result<Unique, E> {
                Ok(Unique(Value::Null))
            }
            fn visit_none<E: de::Error>(self) -> Result<Unique, E> {
                Ok(Unique(Value::Null))
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Unique, A::Error> {
                let mut items = Vec::new();
                while let Some(item) = seq.next_element::<Unique>()? {
                    items.push(item.0);
                }
                Ok(Unique(Value::Array(items)))
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Unique, A::Error> {
                let mut items = Map::new();
                while let Some(key) = map.next_key::<String>()? {
                    if items.contains_key(&key) {
                        return Err(de::Error::custom("duplicate development artifact JSON key"));
                    }
                    items.insert(key, map.next_value::<Unique>()?.0);
                }
                Ok(Unique(Value::Object(items)))
            }
        }
        deserializer.deserialize_any(V)
    }
}
pub fn unique_json(bytes: &[u8]) -> io::Result<Value> {
    serde_json::from_slice::<Unique>(bytes)
        .map(|v| v.0)
        .map_err(|e| invalid(&format!("development_artifact_json_invalid: {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    #[test]
    fn duplicate_nested_keys_and_non_json_are_rejected() {
        assert!(unique_json(br#"{"nested":{"x":1,"x":2}}"#).is_err());
        assert!(unique_json(b"{bad").is_err());
        assert_eq!(
            unique_json(br#"{"nested":[1,true,null,"ok"]}"#).unwrap()["nested"][3],
            "ok"
        );
    }
    #[test]
    fn protected_reader_enforces_limits_permissions_and_fifo_race() {
        let dir = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(dir.path()).unwrap();
        let p = root.join("input.json");
        fs::write(&p, b"{}\n").unwrap();
        fs::set_permissions(&p, fs::Permissions::from_mode(0o640)).unwrap();
        assert_eq!(
            Blob::read(&p, 3, None).unwrap().json().unwrap(),
            serde_json::json!({})
        );
        assert!(Blob::read(&p, 2, None).is_err());
        fs::set_permissions(&p, fs::Permissions::from_mode(0o660)).unwrap();
        assert!(Blob::read(&p, 3, None).is_err());
        fs::set_permissions(&p, fs::Permissions::from_mode(0o600)).unwrap();
        let started = std::time::Instant::now();
        let result = Blob::read_with(&p, 3, None, || {
            fs::remove_file(&p)?;
            use std::os::unix::ffi::OsStrExt;
            let c = std::ffi::CString::new(p.as_os_str().as_bytes()).unwrap();
            if unsafe { libc::mkfifo(c.as_ptr(), 0o600) } != 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
        assert!(result.is_err());
        assert!(started.elapsed() < std::time::Duration::from_secs(1));
    }
}
