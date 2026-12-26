//! Read boot executable windows from a server claim or an initial-image source.
use super::*;
use crate::elf::windowed::{Plan, VerifiedFile};
use abi::rootfs::MetadataValuesV2;
use kagiroi_compat_rt::workspace_client::{BootArchiveMember, ClaimedBootName, ImageBuildInput};

const WINDOW: usize = abi::rootfs::MAX_IMAGE_READ_BYTES;
type Hash = [u8; 32];
/// Read a catalog member after checking its exact immutable content.
type BoundRead = fn(u32, &Hash, usize, &mut [u8]) -> MechanismResult<usize>;

pub(super) struct PublicImage(Backing);
enum Backing {
    #[cfg(test)]
    Retained(ResolvedLinuxElfSnapshot),
    Windowed {
        file: File,
        plan: Plan,
        interp: Option<Interpreter>,
    },
}

impl PublicImage {
    #[cfg(test)]
    pub(super) fn retained(snapshot: ResolvedLinuxElfSnapshot) -> Self {
        Self(Backing::Retained(snapshot))
    }

    /// Identity of the main bytes that preparation will use.
    pub(super) fn main_content_digest(&self) -> abi::proof::Digest256 {
        let digest = match &self.0 {
            #[cfg(test)]
            Backing::Retained(snapshot) => {
                use sha2::Digest;
                sha2::Sha256::digest(snapshot.main_bytes()).into()
            }
            Backing::Windowed { file, .. } => file.digest,
        };
        abi::proof::Digest256::from_bytes(digest)
    }

    pub(super) fn prepare<T: LinuxElfImageTargetV1>(
        mut self,
        target: &mut T,
        stack: LinuxStackLayout,
        argv: &[&str],
        env: &[&str],
        path: &str,
        ids: abi::linux_forward::LinuxAuxIdsV1,
    ) -> Result<elf::LinuxElfLoadReceiptV1> {
        match &mut self.0 {
            #[cfg(test)]
            Backing::Retained(snapshot) => elf::prepare_linux_elf_snapshot_image_with_ids(
                target, snapshot, stack, argv, env, path, ids,
            ),
            Backing::Windowed { file, plan, interp } => {
                let check = |file: &File| {
                    (file.check_main_name().map_err(error_from_errno)?
                        && interpreter_matches(plan, interp.as_ref(), boot_facts))
                    .then_some(())
                    .ok_or(Error::PermissionDenied)
                };
                check(file)?;
                let receipt = plan.prepare(
                    file,
                    interp.as_ref().map(Interpreter::bytes),
                    target,
                    stack,
                    argv,
                    env,
                    path,
                    ids,
                )?;
                check(file)?;
                Ok(receipt)
            }
        }
    }
}

/// A boot archive file opened for the first image of a process: read in
/// windows the kernel binds to the file's digest, never whole.
pub struct BootImage {
    file: File,
    facts: MetadataValuesV2,
    plan: Plan,
    interp: Option<Interpreter>,
    facts_of: fn(&str) -> MechanismResult<MetadataValuesV2>,
}

impl BootImage {
    /// `None` where the file cannot be read bound to its digest (it is not
    /// an archive file, or the kernel has no such read): the caller then
    /// keeps and checks the whole file as before.
    pub fn open(path: &str, limit: usize) -> Option<Self> {
        let observation = Collector::new(None, replacement_timing_counter);
        let (facts, facts_of): (_, fn(&str) -> MechanismResult<MetadataValuesV2>) =
            match boot_facts(path) {
                Ok(facts) => (facts, boot_facts),
                Err(_) => (kernel_view_file_facts(path).ok()?, kernel_view_file_facts),
            };
        if usize::try_from(facts.byte_len).ok()? > limit {
            return None;
        }
        let mut file = File::new(
            path,
            facts.byte_len,
            facts.content_digest,
            Reader::Named {
                member: facts.archive_member,
                read: read_bound,
            },
        )
        .ok()?;
        let plan = Plan::read(&mut file).ok()?;
        let interp = open_interpreter(&plan, None, &observation).ok()?;
        Some(Self {
            file,
            facts,
            plan,
            interp,
            facts_of,
        })
    }
    pub fn len(&self) -> usize {
        self.file.len()
    }
    /// The kernel's digest of the file: every window read was matched to it.
    pub fn content_digest(&self) -> [u8; 32] {
        self.facts.content_digest
    }
    pub fn snapshot_digest(&self) -> abi::proof::Digest256 {
        elf::linux_elf_snapshot_content_digest_v2(
            self.facts.byte_len,
            &self.facts.content_digest,
            self.plan.interpreter(),
            self.interp.as_ref().map(Interpreter::bytes),
        )
    }
    /// Load as the first image of `proc`. The file must still be the one
    /// opened: same path asked for, same digest expected, same facts now.
    pub fn load_initial(
        &mut self,
        proc: &crate::proc::ProcCap,
        stack: LinuxStackLayout,
        argv: &[&str],
        env: &[&str],
        initial_cwd: Option<&str>,
        path: Option<&str>,
        user: Option<abi::linux_forward::InitialUserV1>,
        expected: Option<[u8; 32]>,
    ) -> Result<elf::LinuxElfLoadReceiptV1> {
        let facts_of = self.facts_of;
        let plan = &self.plan;
        let interp = self.interp.as_ref();
        let current = |file: &File| {
            facts_of(&file.path).ok() == Some(self.facts)
                && interpreter_matches(plan, interp, boot_facts)
        };
        if path != Some(self.file.path.as_str())
            || expected != Some(self.facts.content_digest)
            || !current(&self.file)
        {
            return Err(Error::InvalidArgument);
        }
        let receipt = elf::load_windowed_linux_elf(
            proc,
            &self.plan,
            &mut self.file,
            self.interp.as_ref().map(Interpreter::bytes),
            stack,
            argv,
            env,
            initial_cwd,
            path,
            user,
        )?;
        if !current(&self.file) {
            return Err(Error::PermissionDenied);
        }
        Ok(receipt)
    }
}

pub(super) fn open_claim(
    build: &ImageBuildInput<'_>,
    observation: &Collector<'_>,
) -> MechanismResult<PublicImage> {
    // The service authenticates the invocation's public path against the
    // grant. A grant for a different ELF cannot claim this name or role.
    let name = ClaimedBootName::for_claim(&build.claim).ok_or(abi::errno::ESTALE as i32)?;
    let archive = name
        .archived_member(build.path, &build.claim)
        .ok_or(abi::errno::EACCES as i32)?;
    let mut file = File::new(
        build.path,
        build.claim.boot_len,
        *build.claim.boot_digest.as_bytes(),
        Reader::Claimed { name, archive },
    )?;
    let plan = Plan::read(&mut file).map_err(|_| abi::errno::ENOEXEC as i32)?;
    let interp = open_interpreter(&plan, Some(name), observation)?;
    Ok(PublicImage(Backing::Windowed { file, plan, interp }))
}

fn matches_claim(len: u64, digest: &Hash, facts: MetadataValuesV2) -> bool {
    facts.byte_len == len && &facts.content_digest == digest
}

/// The interpreter comes from the public boot archive even if the native
/// loader selected the kernel's broader view for the main executable.
struct Interpreter {
    bytes: Vec<u8>,
    digest: Hash,
    name: Option<ClaimedBootName>,
}

impl Interpreter {
    fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    fn matches(&self, fact: MetadataValuesV2) -> bool {
        fact.byte_len == self.bytes.len() as u64 && fact.content_digest == self.digest
    }
}

fn open_interpreter(
    plan: &Plan,
    index: Option<ClaimedBootName>,
    observation: &Collector<'_>,
) -> MechanismResult<Option<Interpreter>> {
    plan.interpreter()
        .map(|path| {
            if let Some(index) = index {
                let file = index
                    .archived_related(path)
                    .ok_or(abi::errno::EACCES as i32)?;
                let (bytes, digest) = read_image_bytes(
                    file.size,
                    image_budget::WHOLE_BYTES,
                    observation,
                    |offset, out| {
                        let read = file.member.read_exact_at(offset, out);
                        (read.map(|()| out.len()).map_err(errno_from_error), None)
                    },
                )?;
                if digest != file.digest || !file.name.confirms(path) {
                    return Err(abi::errno::ESTALE as i32);
                }
                return Ok(Interpreter {
                    bytes,
                    digest,
                    name: Some(file.name),
                });
            }
            let (bytes, digest) =
                read_public_boot_image_with_digest(path, image_budget::WHOLE_BYTES, observation)?;
            Ok(Interpreter {
                bytes,
                digest,
                name: None,
            })
        })
        .transpose()
}

fn interpreter_matches(
    plan: &Plan,
    interp: Option<&Interpreter>,
    facts: impl FnOnce(&str) -> MechanismResult<MetadataValuesV2>,
) -> bool {
    match (plan.interpreter(), interp) {
        (None, None) => true,
        (Some(name), Some(image)) => match image.name {
            Some(file) => file.confirms(name),
            None => facts(name).is_ok_and(|fact| image.matches(fact)),
        },
        _ => false,
    }
}

pub(crate) use super::public_boot_path::boot_facts;

fn read_bound(member: u32, digest: &Hash, offset: usize, out: &mut [u8]) -> MechanismResult<usize> {
    kagiroi_compat_rt::linux_fs::rootfs_read_archive_member_bound(member, digest, offset, out)
        .map_err(errno_from_error)
}

pub(crate) fn read_bound_at(
    facts: MetadataValuesV2,
    offset: usize,
    out: &mut [u8],
) -> MechanismResult<()> {
    fill_bound(
        facts.archive_member,
        &facts.content_digest,
        offset,
        out,
        read_bound,
    )
}

enum Reader {
    Named {
        member: u32,
        read: BoundRead,
    },
    Claimed {
        name: ClaimedBootName,
        archive: BootArchiveMember,
    },
}

impl Reader {
    fn check_main_name(&self, path: &str, len: u64, digest: &Hash) -> MechanismResult<bool> {
        match self {
            Self::Claimed { name, .. } => Ok(name.confirms(path)),
            Self::Named { member, .. } => {
                let facts = boot_facts(path)?;
                Ok(facts.archive_member == *member && matches_claim(len, digest, facts))
            }
        }
    }

    fn fill(&self, digest: &Hash, offset: usize, dst: &mut [u8]) -> MechanismResult<()> {
        match self {
            Self::Named { member, read } => fill_bound(*member, digest, offset, dst, *read),
            Self::Claimed { archive, .. } => {
                archive.read_exact_at(offset, dst).map_err(errno_from_error)
            }
        }
    }
}

struct File {
    path: String,
    len: usize,
    digest: Hash,
    buffer: Vec<u8>,
    loaded: Option<usize>,
    reader: Reader,
}

impl File {
    fn check_main_name(&self) -> MechanismResult<bool> {
        self.reader
            .check_main_name(&self.path, self.len as u64, &self.digest)
    }

    fn new(path: &str, len: u64, digest: Hash, reader: Reader) -> MechanismResult<Self> {
        let len = usize::try_from(len).map_err(|_| abi::errno::E2BIG as i32)?;
        if len == 0 {
            return Err(abi::errno::ENOEXEC as i32);
        }
        let first = WINDOW.min(len);
        let mut buffer = Vec::new();
        buffer
            .try_reserve_exact(first)
            .map_err(|_| abi::errno::ENOMEM as i32)?;
        buffer.resize(first, 0);
        reader
            .fill(&digest, 0, &mut buffer)
            .map_err(|_| abi::errno::EIO as i32)?;
        Ok(Self {
            path: String::from(path),
            len,
            digest,
            buffer,
            loaded: Some(0),
            reader,
        })
    }
}

fn fill_bound(
    member: u32,
    digest: &Hash,
    mut offset: usize,
    mut dst: &mut [u8],
    read: BoundRead,
) -> MechanismResult<()> {
    while !dst.is_empty() {
        let n = read(member, digest, offset, dst)?;
        if n == 0 || n > dst.len() {
            return Err(abi::errno::EIO as i32);
        }
        offset += n;
        dst = &mut dst[n..];
    }
    Ok(())
}

impl VerifiedFile for File {
    fn len(&self) -> usize {
        self.len
    }
    fn public_source(&self) -> Option<elf::PublicFileSourceV1> {
        Some(elf::PublicFileSourceV1 {
            archive_member: match &self.reader {
                Reader::Named { member, .. } => *member,
                Reader::Claimed { archive, .. } => archive.number(),
            },
            len: self.len as u64,
            digest: self.digest,
        })
    }
    fn bytes(&mut self, offset: usize) -> Result<&[u8]> {
        if offset >= self.len() {
            return Err(Error::InvalidArgument);
        }
        let index = offset / WINDOW;
        let begin = index * WINDOW;
        let n = (self.len() - begin).min(WINDOW);
        if self.loaded != Some(index) {
            self.loaded = None;
            self.reader
                .fill(&self.digest, begin, &mut self.buffer[..n])
                .map_err(|_| Error::IOError)?;
            self.loaded = Some(index);
        }
        Ok(&self.buffer[offset - begin..n])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::cell::Cell;

    std::thread_local! {
        static STALE: Cell<bool> = const { Cell::new(false) };
    }

    fn facts() -> MetadataValuesV2 {
        MetadataValuesV2 {
            view: abi::rootfs::PUBLIC_EXEC_VIEW_V1,
            kind: abi::rootfs::KIND_FILE_V1,
            mode: 0o100755,
            archive_member: 5,
            byte_len: (WINDOW + 113) as u64,
            content_digest: [7; 32],
        }
    }

    fn read_test(
        member: u32,
        digest: &Hash,
        offset: usize,
        out: &mut [u8],
    ) -> MechanismResult<usize> {
        assert_eq!(member, facts().archive_member);
        if *digest != facts().content_digest || offset == WINDOW && STALE.get() {
            return Err(abi::errno::ESTALE as i32);
        }
        let most = if offset >= WINDOW { 100 } else { 40_000 };
        let n = out.len().min(facts().byte_len as usize - offset).min(most);
        for (index, byte) in out[..n].iter_mut().enumerate() {
            *byte = ((offset + index) % 251) as u8;
        }
        Ok(n)
    }

    #[test]
    fn interpreter_revalidation_requires_the_original_length_and_content_digest() {
        let image = Interpreter {
            bytes: alloc::vec![1, 2, 3],
            digest: [7; 32],
            name: None,
        };
        let admitted = MetadataValuesV2 {
            byte_len: 3,
            ..facts()
        };
        assert!(image.matches(admitted));
        assert!(!image.matches(MetadataValuesV2 {
            byte_len: 4,
            ..admitted
        }));
        assert!(!image.matches(MetadataValuesV2 {
            content_digest: [8; 32],
            ..admitted
        }));
    }

    #[test]
    fn each_window_uses_the_exact_digest_and_failed_reads_invalidate_the_buffer() {
        STALE.set(false);
        let facts = facts();
        let mut file = File::new(
            "/file",
            facts.byte_len,
            facts.content_digest,
            Reader::Named {
                member: facts.archive_member,
                read: read_test,
            },
        )
        .unwrap();
        assert_eq!(file.bytes(37).unwrap()[0], 37);
        STALE.set(true);
        assert_eq!(file.bytes(WINDOW + 12).unwrap_err(), Error::IOError);
        assert!(file.loaded.is_none());
        STALE.set(false);
        let tail = file.bytes(WINDOW + 12).unwrap();
        assert_eq!(tail.len(), 101);
        assert_eq!(tail[100], ((WINDOW + 112) % 251) as u8);
        assert_eq!(file.bytes(file.len()).unwrap_err(), Error::InvalidArgument);

        let mut wrong = facts;
        wrong.content_digest[0] ^= 1;
        assert!(matches!(
            File::new("/file", wrong.byte_len, wrong.content_digest, Reader::Named { member: facts.archive_member, read: read_test }),
            Err(e) if e == abi::errno::EIO as i32
        ));
    }

    #[test]
    fn unsupported_and_incomplete_bound_reads_are_refused() {
        let reads: [BoundRead; 3] = [
            |_, _, _, _| Err(abi::errno::EINVAL as i32),
            |_, _, _, _| Ok(0),
            |_, _, _, out| Ok(out.len() + 1),
        ];
        for read in reads {
            for byte_len in [13, facts().byte_len] {
                let facts = MetadataValuesV2 {
                    byte_len,
                    ..facts()
                };
                assert!(matches!(
                    File::new("/file", facts.byte_len, facts.content_digest, Reader::Named { member: facts.archive_member, read }),
                    Err(e) if e == abi::errno::EIO as i32
                ));
            }
        }
    }
}
