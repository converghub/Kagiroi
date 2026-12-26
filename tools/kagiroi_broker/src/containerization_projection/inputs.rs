use super::{Command, command::*};
use crate::{
    fsio, hostproc,
    protected_assets::{Asset, Reader},
    protected_data as data,
};
use serde_json::{Value, json};
use std::{
    fs::{self, File, OpenOptions},
    io,
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
};

// The same ceilings as the Swift producer. No guest disk is read.
const EXECUTABLE_MAX: u64 = 512 << 20;
const RECORD_MAX: u64 = 64 << 20;
const RECORD_MODE: u32 = 0o600;

fn invalid() -> io::Error {
    data::invalid("containerization_projection_input_changed_or_invalid")
}
fn before(deadline: u64) -> io::Result<()> {
    if hostproc::monotonic_ms() >= deadline {
        Err(data::invalid("containerization_projection_input_deadline"))
    } else {
        Ok(())
    }
}
fn exact(actual: &Path, expected: &Path) -> io::Result<()> {
    if actual.as_os_str() != expected.as_os_str() {
        return Err(invalid());
    }
    Ok(())
}

struct Directory {
    path: PathBuf,
    file: File,
    identity: (u64, u64, u32, u32),
}
fn directory_identity(meta: &fs::Metadata) -> Option<(u64, u64, u32, u32)> {
    (meta.is_dir() && !meta.file_type().is_symlink())
        .then(|| (meta.dev(), meta.ino(), meta.mode(), meta.uid()))
}
impl Directory {
    fn read(path: &Path, private: bool) -> io::Result<Self> {
        if !path.is_absolute()
            || path.components().collect::<PathBuf>().as_os_str() != path.as_os_str()
            || fs::canonicalize(path)?.as_os_str() != path.as_os_str()
        {
            return Err(invalid());
        }
        let identity = directory_identity(&fs::symlink_metadata(path)?).ok_or_else(invalid)?;
        if identity.3 != unsafe { libc::geteuid() }
            || identity.2 & 0o022 != 0
            || (private && identity.2 & 0o7777 != 0o700)
        {
            return Err(invalid());
        }
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK | libc::O_DIRECTORY)
            .open(path)?;
        let directory = Self {
            path: path.into(),
            file,
            identity,
        };
        directory.check()?;
        Ok(directory)
    }
    fn check(&self) -> io::Result<()> {
        if directory_identity(&self.file.metadata()?) != Some(self.identity)
            || directory_identity(&fs::symlink_metadata(&self.path)?) != Some(self.identity)
        {
            return Err(invalid());
        }
        Ok(())
    }
}

struct Held {
    reader: Reader,
    assets: Vec<Asset>,
    directories: Vec<Directory>,
}
impl Held {
    fn directory(&mut self, path: &Path, private: bool, deadline: u64) -> io::Result<()> {
        before(deadline)?;
        self.directories.push(Directory::read(path, private)?);
        before(deadline)
    }
    fn asset(
        &mut self,
        path: &Path,
        expected: Option<&str>,
        maximum: u64,
        mode: Option<u32>,
        executable: bool,
        deadline: u64,
    ) -> io::Result<usize> {
        before(deadline)?;
        let asset = self.reader.read(path, maximum, false, deadline)?;
        let binding = asset.binding();
        let actual_mode = binding["identity"]["mode"].as_u64().ok_or_else(invalid)? as u32;
        if mode.is_some_and(|m| actual_mode & 0o7777 != m)
            || (executable && actual_mode & 0o111 == 0)
            || expected.is_some_and(|v| asset.digest() != v)
        {
            return Err(invalid());
        }
        before(deadline)?;
        self.assets.push(asset);
        Ok(self.assets.len() - 1)
    }
    fn json(
        &self,
        index: usize,
        deadline: u64,
        between_reads: impl FnOnce() -> io::Result<()>,
    ) -> io::Result<Value> {
        before(deadline)?;
        let asset = &self.assets[index];
        if !asset.metadata_unchanged() {
            return Err(invalid());
        }
        between_reads()?;
        before(deadline)?;
        // Asset retains the FIRST descriptor/identity. Blob is only a bounded
        // parse of those exact bytes, never a replacement observation baseline.
        let blob = data::Blob::read(asset.path(), RECORD_MAX as usize, Some(RECORD_MODE))?;
        before(deadline)?;
        let identity = &asset.binding()["identity"];
        let original = json!({"dev":blob.identity.device,"ino":blob.identity.inode,
            "mode":blob.identity.mode,"uid":blob.identity.uid,"size":blob.identity.size,
            "mtime":blob.identity.mtime.0,"mtime_nsec":blob.identity.mtime.1,
            "ctime":blob.identity.ctime.0,"ctime_nsec":blob.identity.ctime.1});
        if blob.digest != asset.digest()
            || blob.identity.nlink != 1
            || !original
                .as_object()
                .unwrap()
                .iter()
                .all(|(k, v)| identity[k] == *v)
            || !asset.metadata_unchanged()
        {
            return Err(invalid());
        }
        let value = blob.json()?; // unique keys, including nested objects
        before(deadline)?;
        if !asset.metadata_unchanged() {
            return Err(invalid());
        }
        Ok(value)
    }
    fn reference(&self, index: usize) -> Value {
        let asset = &self.assets[index];
        json!({"path":asset.path(),"digest":asset.digest()})
    }
    fn input(
        &mut self,
        input: &Input,
        expected: &Path,
        leaf: &str,
        deadline: u64,
    ) -> io::Result<(Value, Value)> {
        exact(&input.root, expected)?;
        self.directory(expected, true, deadline)?;
        let path = expected.join(leaf);
        let index = self.asset(
            &path,
            Some(&input.digest),
            RECORD_MAX,
            Some(RECORD_MODE),
            false,
            deadline,
        )?;
        let value = self.json(index, deadline, || Ok(()))?;
        if !value.is_object() {
            return Err(invalid());
        }
        Ok((
            value,
            json!({"root":expected,"record_path":path,"record_digest":input.digest}),
        ))
    }
    fn tail(&self, deadline: u64) -> io::Result<()> {
        before(deadline)?;
        for directory in &self.directories {
            directory.check()?;
            before(deadline)?;
        }
        for asset in &self.assets {
            if !asset.metadata_unchanged() {
                return Err(invalid());
            }
            before(deadline)?;
        }
        for directory in &self.directories {
            directory.check()?;
            before(deadline)?;
        }
        Ok(())
    }
}

/// Holds the launcher, the unsigned runner and the two input records. It
/// authenticates no producer and grants no execution; see `session`.
pub struct ObservedInputs {
    held: Held,
    boot: Value,
    builder: Value,
    evidence: PathBuf,
    evidence_present: bool,
    launched: std::cell::Cell<bool>,
    references: Value,
}
impl ObservedInputs {
    pub fn read(
        repo: &Path,
        expected_source: &str,
        command: &Command,
        deadline: u64,
    ) -> io::Result<Self> {
        if !data::hex64(expected_source) {
            return Err(invalid());
        }
        let mut held = Held {
            reader: Reader::default(),
            assets: vec![],
            directories: vec![],
        };
        held.directory(repo, false, deadline)?;
        exact(&command.runner, &repo.join(RUNNER))?;
        // `<source>`, or `<source>-<attempt>` for a run the broker named.
        let mut evidence_name = format!("{EVIDENCE_PREFIX}{expected_source}");
        if let Some(attempt) = command
            .evidence
            .file_name()
            .and_then(|name| name.to_str())
            .and_then(|name| name.strip_prefix(&evidence_name))
            .and_then(|suffix| suffix.strip_prefix('-'))
            .filter(|attempt| data::hex64(attempt))
        {
            evidence_name.push('-');
            evidence_name.push_str(attempt);
        }
        exact(&command.evidence, &repo.join("out/run").join(evidence_name))?;
        let launcher = held.asset(
            &repo.join(LAUNCHER),
            None,
            EXECUTABLE_MAX,
            None,
            true,
            deadline,
        )?;
        let runner = held.asset(
            &command.runner,
            Some(&command.runner_digest),
            EXECUTABLE_MAX,
            None,
            true,
            deadline,
        )?;
        let (boot, boot_input) = held.input(
            &command.boot,
            &repo.join(BOOT),
            "materialization.json",
            deadline,
        )?;
        let (builder, builder_input) = held.input(
            &command.builder,
            &repo.join(BUILDER),
            BUILDER_RECORD,
            deadline,
        )?;
        held.directory(
            command.evidence.parent().ok_or_else(invalid)?,
            true,
            deadline,
        )?;
        let evidence_present = fsio::lexists(&command.evidence);
        if evidence_present {
            held.directory(&command.evidence, true, deadline)?;
        }
        let inputs = Self {
            references: json!({"launcher":held.reference(launcher),
                "unsigned_runner":held.reference(runner),
                "boot_input":boot_input,"builder_input":builder_input}),
            held,
            boot,
            builder,
            evidence: command.evidence.clone(),
            evidence_present,
            launched: std::cell::Cell::new(false),
        };
        inputs.tail(deadline)?;
        Ok(inputs)
    }
    /// Path and digest of the launcher, the runner and the two input records.
    pub fn references(&self) -> &Value {
        &self.references
    }
    /// The parsed first bytes of the boot and builder input records. The
    /// caller checks what they say.
    pub fn boot(&self) -> &Value {
        &self.boot
    }
    pub fn builder(&self) -> &Value {
        &self.builder
    }
    /// Metadata-only tail of every held directory and file, without hashing.
    pub fn metadata_unchanged(&self, deadline: u64) -> io::Result<()> {
        self.tail(deadline)
    }
    /// Rereads the held inputs only; the session also rechecks the source and
    /// the producers.
    pub fn recheck_inputs(&self, deadline: u64) -> io::Result<()> {
        self.recheck_with(deadline, |_| Ok(()))
    }
    /// One-way: the signed launch was published and the launcher may now
    /// create the fresh evidence root. Never reset; a present candidate
    /// root must still exist.
    pub fn mark_launched(&self) {
        self.launched.set(true);
    }
    fn tail(&self, deadline: u64) -> io::Result<()> {
        self.held.tail(deadline)?;
        let exists = fsio::lexists(&self.evidence);
        let consistent = if self.evidence_present {
            exists
        } else {
            !exists || self.launched.get()
        };
        if !consistent {
            return Err(invalid());
        }
        before(deadline)
    }
    fn recheck_with(
        &self,
        deadline: u64,
        mut after_read: impl FnMut(usize) -> io::Result<()>,
    ) -> io::Result<()> {
        self.tail(deadline)?;
        for (i, asset) in self.held.assets.iter().enumerate() {
            asset.unchanged(deadline)?;
            after_read(i)?;
        }
        self.tail(deadline)
    }
}

#[cfg(test)]
pub(super) fn mutate_after_last_read(
    inputs: &ObservedInputs,
    deadline: u64,
    mutate: impl FnOnce(),
) -> io::Result<()> {
    let mut mutate = Some(mutate);
    inputs.recheck_with(deadline, |i| {
        if i + 1 == inputs.held.assets.len() {
            mutate.take().unwrap()();
        }
        Ok(())
    })
}

#[cfg(test)]
pub(super) fn mutate_between_json_reads(
    path: &Path,
    deadline: u64,
    mutate: impl FnOnce(),
) -> io::Result<Value> {
    let mut held = Held {
        reader: Reader::default(),
        assets: vec![],
        directories: vec![],
    };
    let index = held.asset(path, None, RECORD_MAX, Some(RECORD_MODE), false, deadline)?;
    held.json(index, deadline, || {
        mutate();
        Ok(())
    })
}
