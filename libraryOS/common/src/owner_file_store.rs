//! An atomic file spanning StorageOS channel slots. Only a fully committed
//! manifest selects a bank; interrupted writes target the inactive bank.
extern crate alloc;
use abi::storage::owner_file::{CHUNK_BYTES, MANIFEST, MAX_BYTES, NAME_BYTES, chunk_name};
use alloc::vec::Vec;
use sha2::{Digest, Sha256};

pub struct PrivateBytes(pub Vec<u8>);

impl Drop for PrivateBytes {
    fn drop(&mut self) {
        for i in 0..self.0.capacity() {
            // Lives in trusted guest memory. Do not let a dead-store pass elide the wipe.
            unsafe { self.0.as_mut_ptr().add(i).write_volatile(0) };
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Step {
    Manifest,
    Chunk,
    Recheck,
    Commit,
    Done,
}

pub enum Reply {
    Missing,
    Bytes(PrivateBytes),
    Committed,
}
/// The committed bank and content identity only. Do not log this value.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Generation([u8; 41]);

pub struct Transfer {
    expected: Option<Generation>,
    step: Step,
    writing: bool,
    fixture: bool,
    data: PrivateBytes,
    manifest: [u8; 41],
    index: usize,
}

impl Transfer {
    pub fn load() -> Self {
        Self {
            step: Step::Manifest,
            expected: None,
            writing: false,
            fixture: false,
            data: PrivateBytes(Vec::new()),
            manifest: [0; 41],
            index: 0,
        }
    }
    pub fn save(data: PrivateBytes) -> Option<Self> {
        if data.0.is_empty() || data.0.len() > MAX_BYTES {
            return None;
        }
        let mut s = Self::load();
        s.writing = true;
        s.data = data;
        Some(s)
    }
    /// Replace a verified, nonempty generation, never a missing or cleared account.
    /// The owner serializes writers. Check the selection before touching the
    /// inactive bank and once more immediately before publishing it.
    pub fn replace(data: PrivateBytes, expected: Generation) -> Option<Self> {
        let mut s = Self::save(data)?;
        s.expected = Some(expected);
        Some(s)
    }

    pub fn generation(&self) -> Option<Generation> {
        (self.step == Step::Done && self.size() != 0).then_some(Generation(self.manifest))
    }

    pub fn neutral(mut self) -> Self {
        self.fixture = true;
        self
    }
    pub fn clear() -> Self {
        let mut s = Self::load();
        s.writing = true;
        s
    }
    fn record(&self, mut name: [u8; NAME_BYTES]) -> [u8; NAME_BYTES] {
        if self.fixture {
            name[0] = 0xfe;
        }
        name
    }
    fn size(&self) -> usize {
        u32::from_le_bytes(self.manifest[5..9].try_into().unwrap()) as usize
    }
    fn part_len(&self) -> usize {
        (self.size() - self.index * CHUNK_BYTES).min(CHUNK_BYTES)
    }

    pub fn request(&self) -> Option<([u8; NAME_BYTES], Option<&[u8]>)> {
        match self.step {
            Step::Manifest | Step::Recheck => Some((self.record(MANIFEST), None)),
            Step::Chunk => {
                let name = chunk_name(self.manifest[4], self.index)?;
                let start = self.index * CHUNK_BYTES;
                Some((
                    self.record(name),
                    self.writing
                        .then(|| &self.data.0[start..start + self.part_len()]),
                ))
            }
            Step::Commit => Some((self.record(MANIFEST), Some(&self.manifest))),
            Step::Done => None,
        }
    }

    /// A missing manifest means a fresh disk. A missing chunk or malformed
    /// manifest is corruption and must never be interpreted as a fresh disk.
    pub fn complete(&mut self, reply: Reply) -> Result<(), &'static str> {
        if matches!(self.step, Step::Manifest | Step::Recheck)
            && let Some(Generation(expected)) = self.expected
            && !matches!(&reply, Reply::Bytes(data) if data.0.as_slice() == expected)
        {
            return Err("account generation changed");
        }
        match self.step {
            Step::Recheck => self.step = Step::Commit,
            Step::Manifest => {
                let bank = match reply {
                    Reply::Missing if !self.writing => {
                        self.step = Step::Done;
                        return Ok(());
                    }
                    Reply::Missing => 1,
                    Reply::Bytes(data) => {
                        self.manifest = data
                            .0
                            .as_slice()
                            .try_into()
                            .map_err(|_| "invalid manifest")?;
                        if &self.manifest[..4] != b"KCS1"
                            || self.manifest[4] > 1
                            || self.size() > MAX_BYTES
                        {
                            return Err("invalid manifest");
                        }
                        self.manifest[4]
                    }
                    Reply::Committed => return Err("unexpected save reply"),
                };
                if self.writing {
                    self.manifest[..4].copy_from_slice(b"KCS1");
                    self.manifest[4] = 1 - bank;
                    self.manifest[5..9].copy_from_slice(&(self.data.0.len() as u32).to_le_bytes());
                    self.manifest[9..].copy_from_slice(&Sha256::digest(&self.data.0));
                } else {
                    self.data
                        .0
                        .try_reserve_exact(self.size())
                        .map_err(|_| "owner file too large")?;
                }
                self.step = if self.size() == 0 {
                    if self.writing {
                        Step::Commit
                    } else if self.manifest[9..] == Sha256::digest([])[..] {
                        Step::Done
                    } else {
                        return Err("invalid tombstone");
                    }
                } else {
                    Step::Chunk
                };
            }
            Step::Chunk => {
                match (self.writing, reply) {
                    (true, Reply::Committed) => {}
                    (false, Reply::Bytes(data)) if data.0.len() == self.part_len() => {
                        self.data.0.extend_from_slice(&data.0)
                    }
                    _ => return Err("incomplete owner file chunk"),
                }
                self.index += 1;
                if self.index == self.size().div_ceil(CHUNK_BYTES) {
                    if !self.writing && Sha256::digest(&self.data.0)[..] != self.manifest[9..] {
                        return Err("owner file digest mismatch");
                    }
                    self.step = if self.expected.is_some() {
                        Step::Recheck
                    } else if self.writing {
                        Step::Commit
                    } else {
                        Step::Done
                    };
                }
            }
            Step::Commit if matches!(reply, Reply::Committed) => self.step = Step::Done,
            _ => return Err("unexpected owner file completion"),
        }
        Ok(())
    }

    pub fn finish(self) -> Option<PrivateBytes> {
        (self.step == Step::Done).then_some(self.data)
    }
}

#[cfg(test)]
mod tests {
    use super::alloc::{collections::BTreeMap, vec};
    use super::*;
    type Disk = BTreeMap<[u8; NAME_BYTES], Vec<u8>>;
    fn one(disk: &mut Disk, t: &mut Transfer) -> Result<bool, &'static str> {
        let Some((name, data)) = t.request() else {
            return Ok(false);
        };
        let reply = if let Some(bytes) = data {
            disk.insert(name, bytes.to_vec());
            Reply::Committed
        } else {
            disk.get(&name)
                .map(|b| Reply::Bytes(PrivateBytes(b.clone())))
                .unwrap_or(Reply::Missing)
        };
        t.complete(reply)?;
        Ok(true)
    }
    fn read(disk: &mut Disk) -> Result<PrivateBytes, &'static str> {
        let mut t = Transfer::load();
        while one(disk, &mut t)? {}
        t.finish().ok_or("incomplete")
    }
    #[test]
    fn every_interrupted_replacement_recovers_one_whole_generation() {
        let mut disk = Disk::new();
        assert!(read(&mut disk).unwrap().0.is_empty());
        let old = vec![0x5a; CHUNK_BYTES + 11];
        let new = vec![0x35; MAX_BYTES];
        let mut seed = Transfer::save(PrivateBytes(old.clone())).unwrap();
        while one(&mut disk, &mut seed).unwrap() {}
        let mut replace = Transfer::save(PrivateBytes(new.clone())).unwrap();
        while replace.request().is_some() {
            assert_eq!(read(&mut disk.clone()).unwrap().0, old);
            one(&mut disk, &mut replace).unwrap();
        }
        assert_eq!(read(&mut disk).unwrap().0, new);
        assert!(Transfer::save(PrivateBytes(vec![0; MAX_BYTES + 1])).is_none());
    }
    #[test]
    fn an_update_must_not_overwrite_a_new_generation_or_resurrect_a_sign_out() {
        let mut disk = Disk::new();
        let mut seed = Transfer::save(PrivateBytes(vec![3; CHUNK_BYTES + 7])).unwrap();
        while one(&mut disk, &mut seed).unwrap() {}
        let initial = seed.generation().unwrap();
        let update = || Transfer::replace(PrivateBytes(vec![7; CHUNK_BYTES + 3]), initial).unwrap();
        let mut interrupted = update();
        while interrupted.step != Step::Recheck {
            assert!(one(&mut disk, &mut interrupted).unwrap());
            assert_eq!(read(&mut disk).unwrap().0, vec![3; CHUNK_BYTES + 7]);
        }
        let mut cleared = Transfer::clear();
        while one(&mut disk, &mut cleared).unwrap() {}
        assert!(cleared.generation().is_none());
        let before = disk.clone();
        assert!(one(&mut disk, &mut interrupted).is_err());
        assert!(one(&mut disk, &mut update()).is_err());
        assert_eq!(disk, before);
        assert!(read(&mut disk).unwrap().0.is_empty());
        assert!(one(&mut Disk::new(), &mut update()).is_err());
    }

    #[test]
    fn successful_update_keeps_the_old_generation_until_the_manifest_is_committed() {
        let mut disk = Disk::new();
        let mut seed = Transfer::save(PrivateBytes(vec![2; 10])).unwrap();
        while one(&mut disk, &mut seed).unwrap() {}
        let old = seed.generation().unwrap();
        let update = || Transfer::replace(PrivateBytes(vec![8; CHUNK_BYTES + 3]), old).unwrap();
        let mut next = update();
        while next.request().is_some() {
            assert_eq!(read(&mut disk).unwrap().0, vec![2; 10]);
            assert!(one(&mut disk, &mut next).unwrap());
        }
        assert!(next.generation().is_some_and(|new| new != old));
        let before = disk.clone();
        assert!(one(&mut disk, &mut update()).is_err());
        assert_eq!(disk, before);
        assert_eq!(read(&mut disk).unwrap().0, vec![8; CHUNK_BYTES + 3]);
    }

    #[test]
    fn missing_changed_and_truncated_chunks_fail_closed() {
        let mut disk = Disk::new();
        let mut t = Transfer::save(PrivateBytes(vec![0x55; CHUNK_BYTES + 1])).unwrap();
        while one(&mut disk, &mut t).unwrap() {}
        let name = chunk_name(0, 1).unwrap();
        let old = disk.remove(&name).unwrap();
        assert!(read(&mut disk).is_err());
        disk.insert(name, vec![old[0] ^ 1]);
        assert!(read(&mut disk).is_err());
        disk.insert(name, vec![]);
        assert!(read(&mut disk).is_err());
        disk.insert(MANIFEST, vec![0; 41]);
        assert!(read(&mut disk).is_err());
    }
    #[test]
    fn diagnostic_profile_and_sign_out_do_not_select_an_older_account() {
        let mut disk = Disk::new();
        let mut user = Transfer::save(PrivateBytes(vec![3; 4097])).unwrap();
        while one(&mut disk, &mut user).unwrap() {}
        let mut fixture = Transfer::save(PrivateBytes(vec![4; 8111]))
            .unwrap()
            .neutral();
        while one(&mut disk, &mut fixture).unwrap() {}
        assert_eq!(read(&mut disk).unwrap().0, vec![3; 4097]);
        let mut clear = Transfer::clear();
        while one(&mut disk, &mut clear).unwrap() {}
        assert!(read(&mut disk).unwrap().0.is_empty());
        let mut restore_fixture = Transfer::load().neutral();
        while one(&mut disk, &mut restore_fixture).unwrap() {}
        assert_eq!(restore_fixture.finish().unwrap().0, vec![4; 8111]);
    }
}
