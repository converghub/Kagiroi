//! Retain byte ownership from the rootfs read through spawn registration and
//! loading. A pathname or a caller-supplied digest cannot construct a binding.
use super::*;
use crate::process_image_replacement::{
    kernel_view_file_facts, public_boot_facts, read_verified_rootfs_image,
};
use abi::rootfs::MetadataValuesV2;
use alloc::borrow::Cow;

struct BootFile {
    path: String,
    facts: MetadataValuesV2,
}

/// The facts of the boot file at `path`: as a public executable where it is
/// one, otherwise as the kernel's global view reports it to this native
/// loader. Either way the digest is the kernel's own.
fn boot_file_facts(path: &str) -> Option<MetadataValuesV2> {
    public_boot_facts(path)
        .or_else(|_| kernel_view_file_facts(path))
        .ok()
}

pub struct SpawnElfInput<'a> {
    bytes: Cow<'a, [u8]>,
    boot_file: Option<BootFile>,
    /// A boot file read in windows bound to its digest. `bytes` is then
    /// empty: the file is never held whole.
    windowed: Option<crate::process_image_replacement::BootImage>,
}

impl<'a> SpawnElfInput<'a> {
    pub fn from_bytes(bytes: Cow<'a, [u8]>) -> Self {
        Self {
            bytes,
            boot_file: None,
            windowed: None,
        }
    }

    /// The bytes held whole; empty for a boot file read in windows.
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// Length of the image, held whole or not.
    pub fn len(&self) -> usize {
        self.windowed
            .as_ref()
            .map_or(self.bytes.len(), |image| image.len())
    }

    pub fn resolve(self, view: Option<&LinuxInterpLoadView<'_>>) -> Result<SpawnElfSnapshot> {
        if let Some(image) = self.windowed {
            // Its interpreter was read from the kernel's boot archive. A
            // namespace that selects another interpreter is not this image.
            if !view.is_none_or(|v| v.source == LinuxInterpSource::KernelOnly) {
                return Err(Error::InvalidArgument);
            }
            return Ok(SpawnElfSnapshot {
                snapshot: None,
                binding: None,
                windowed: Some(spin::Mutex::new(image)),
            });
        }
        let snapshot = resolve_linux_elf_snapshot_backing(self.bytes, view)?;
        Ok(SpawnElfSnapshot::bind(
            snapshot,
            self.boot_file,
            view,
            |name| public_boot_facts(name).ok(),
        ))
    }
}

impl SpawnElfInput<'static> {
    /// The boot file at `path` for a first image, without reading it whole:
    /// its digest is the kernel's, and each window read is matched to it.
    /// `None` where that is not available; `read_boot` then holds the file.
    pub fn open_boot(path: &str, limit: usize) -> Option<(Self, [u8; 32])> {
        let image = crate::process_image_replacement::BootImage::open(path, limit)?;
        let digest = image.content_digest();
        Some((
            Self {
                bytes: Cow::Borrowed(&[]),
                boot_file: None,
                windowed: Some(image),
            },
            digest,
        ))
    }

    pub fn read_boot(path: &str, limit: usize) -> core::result::Result<(Self, [u8; 32]), i32> {
        // A public boot file is read bound to the digest the kernel holds
        // for it, so these bytes need no digest of their own.
        if let Some((bytes, facts)) = read_bound_public_boot(path, limit) {
            let digest = facts.content_digest;
            let mut owned_path = String::new();
            if owned_path.try_reserve_exact(path.len()).is_ok() {
                owned_path.push_str(path);
                return Ok((
                    Self {
                        bytes: Cow::Owned(bytes),
                        boot_file: Some(BootFile {
                            path: owned_path,
                            facts,
                        }),
                        windowed: None,
                    },
                    digest,
                ));
            }
        }
        let (bytes, digest) = read_verified_rootfs_image(path, limit)?;
        let boot_file = boot_file_facts(path)
            .filter(|facts| facts.byte_len == bytes.len() as u64 && facts.content_digest == digest)
            .and_then(|facts| {
                let mut owned_path = String::new();
                owned_path.try_reserve_exact(path.len()).ok()?;
                owned_path.push_str(path);
                Some(BootFile {
                    path: owned_path,
                    facts,
                })
            });
        Ok((
            Self {
                bytes: Cow::Owned(bytes),
                boot_file,
                windowed: None,
            },
            digest,
        ))
    }
}

/// The whole of the public boot file at `path`, each read answered by the
/// kernel only from the content its own digest names. `None` where the file
/// is not such a file, is too long, or the kernel has no bound read: the
/// caller then reads and checks the bytes itself.
fn read_bound_public_boot(path: &str, limit: usize) -> Option<(Vec<u8>, MetadataValuesV2)> {
    #[cfg(all(target_arch = "aarch64", target_os = "none"))]
    {
        let facts = boot_file_facts(path)?;
        let len = usize::try_from(facts.byte_len).ok()?;
        if len == 0 || len > limit {
            return None;
        }
        let mut bytes = Vec::new();
        bytes.try_reserve_exact(len).ok()?;
        bytes.resize(len, 0);
        crate::process_image_replacement::read_bound_at(facts, 0, &mut bytes).ok()?;
        Some((bytes, facts))
    }
    #[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
    {
        let _ = (path, limit);
        None
    }
}

/// The composite hash was computed over these owned main and interpreter
/// bytes. Only a shared reference leaves this module; their buffers can never
/// be replaced using the public API, including through the ordinary loader.
pub struct SpawnElfSnapshot {
    /// The image held whole; `None` for a boot file read in windows.
    snapshot: Option<ResolvedLinuxElfSnapshot>,
    binding: Option<(BootFile, Option<MetadataValuesV2>)>,
    /// Loading reads windows, so the one loader of this snapshot holds it.
    windowed: Option<spin::Mutex<crate::process_image_replacement::BootImage>>,
}

impl SpawnElfSnapshot {
    fn bind(
        snapshot: ResolvedLinuxElfSnapshot,
        boot_file: Option<BootFile>,
        view: Option<&LinuxInterpLoadView<'_>>,
        mut current: impl FnMut(&str) -> Option<MetadataValuesV2>,
    ) -> Self {
        // A mutable or namespace-specific interpreter keeps the ordinary
        // loader validation. The public boot file has only one kernel view.
        let public_view = view.is_none_or(|v| v.source == LinuxInterpSource::KernelOnly);
        let binding = boot_file.filter(|_| public_view).and_then(|main| {
            let interp = match (snapshot.interp_path(), snapshot.interp_bytes()) {
                (Some(path), Some(bytes)) => {
                    let facts = current(path)?;
                    if facts.byte_len != bytes.len() as u64
                        || image_sha256::digest_parts(&[bytes]) != facts.content_digest
                    {
                        return None;
                    }
                    Some(facts)
                }
                (None, None) => None,
                _ => return None,
            };
            Some((main, interp))
        });
        Self {
            snapshot: Some(snapshot),
            binding,
            windowed: None,
        }
    }

    /// The image held whole, where it is.
    pub fn retained(&self) -> Option<&ResolvedLinuxElfSnapshot> {
        self.snapshot.as_ref()
    }

    /// The identity of main image and interpreter together.
    pub fn digest(&self) -> abi::proof::Digest256 {
        match (&self.snapshot, &self.binding, &self.windowed) {
            (Some(snapshot), Some((main, _)), _) => linux_elf_snapshot_content_digest_v2(
                main.facts.byte_len,
                &main.facts.content_digest,
                snapshot.interp_path(),
                snapshot.interp_bytes(),
            ),
            (Some(snapshot), None, _) => snapshot.digest(),
            (None, _, Some(image)) => image.lock().snapshot_digest(),
            (None, _, None) => abi::proof::Digest256::from_bytes([0; 32]),
        }
    }

    /// The main image bytes held whole; empty for a windowed boot file.
    pub fn main_bytes(&self) -> &[u8] {
        self.snapshot
            .as_ref()
            .map_or(&[], ResolvedLinuxElfSnapshot::main_bytes)
    }

    pub fn main_len(&self) -> usize {
        match (&self.snapshot, &self.windowed) {
            (Some(snapshot), _) => snapshot.main_bytes().len(),
            (None, Some(image)) => image.lock().len(),
            (None, None) => 0,
        }
    }

    fn checked_public_file<'a>(
        &'a self,
        path: Option<&str>,
        expected: [u8; 32],
        mut current: impl FnMut(&str) -> Option<MetadataValuesV2>,
    ) -> Result<Option<(&'a [u8], PublicFileSourceV1)>> {
        let Some((main, interp)) = &self.binding else {
            return Ok(None);
        };
        if path != Some(main.path.as_str())
            || expected != main.facts.content_digest
            || current(&main.path) != Some(main.facts)
        {
            return Err(Error::InvalidArgument);
        }
        let snapshot = self.snapshot.as_ref().ok_or(Error::InvalidArgument)?;
        match (snapshot.interp_path(), interp) {
            (Some(path), Some(facts)) if current(path) == Some(*facts) => {}
            (None, None) => {}
            _ => return Err(Error::InvalidArgument),
        }
        Ok((main.facts.archive_member != 0).then_some((
            snapshot.main_bytes(),
            PublicFileSourceV1 {
                archive_member: main.facts.archive_member,
                len: main.facts.byte_len,
                digest: expected,
            },
        )))
    }

    pub fn load_as(
        &self,
        proc: &ProcCap,
        stack: LinuxStackLayout,
        argv: &[&str],
        env: &[&str],
        initial_cwd: Option<&str>,
        path: Option<&str>,
        user: Option<abi::linux_forward::InitialUserV1>,
        expected: Option<[u8; 32]>,
    ) -> Result<LinuxElfLoadReceiptV1> {
        if let Some(image) = &self.windowed {
            diag_write(b"[ELFLOAD] boot file loaded in windows bound to its digest\n");
            return image.lock().load_initial(
                proc,
                stack,
                argv,
                env,
                initial_cwd,
                path,
                user,
                expected,
            );
        }
        let snapshot = self.snapshot.as_ref().ok_or(Error::InvalidArgument)?;
        if let Some(digest) = expected
            && let Some(file) = self.checked_public_file(path, digest, boot_file_facts)?
        {
            diag_write(b"[ELFLOAD] verified public main and interpreter digests reused\n");
            return load_validated_linux_elf(
                proc,
                snapshot,
                stack,
                argv,
                env,
                initial_cwd,
                path,
                user,
                Some(file),
            );
        }
        load_linux_elf_snapshot_file_as(
            proc,
            snapshot,
            stack,
            argv,
            env,
            initial_cwd,
            path,
            user,
            expected,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{create_elf_with_interp, create_minimal_elf};
    use super::*;
    const MAIN: &str = "/usr/lib/chromium/chromium";
    const INTERP: &str = "/lib/ld-linux-aarch64.so.1";

    fn public_facts(bytes: &[u8]) -> MetadataValuesV2 {
        MetadataValuesV2 {
            kind: abi::rootfs::KIND_FILE_V1,
            mode: 0o100755,
            archive_member: 3,
            byte_len: bytes.len() as u64,
            view: abi::rootfs::PUBLIC_EXEC_VIEW_V1,
            content_digest: image_sha256::digest_parts(&[bytes]),
        }
    }

    #[test]
    fn boot_snapshot_requires_same_path_expected_main_and_live_main_and_interpreter() {
        let main = create_elf_with_interp(INTERP);
        let interp = create_minimal_elf();
        let main_facts = public_facts(&main);
        let interp_facts = public_facts(&interp);
        let pointer = main.as_ptr();
        let ordinary = ResolvedLinuxElfSnapshot::from_exact_owned_parts(
            main,
            Some((String::from(INTERP), interp)),
        )
        .unwrap();
        let expected_composite = linux_elf_snapshot_content_digest_v2(
            main_facts.byte_len,
            &main_facts.content_digest,
            ordinary.interp_path(),
            ordinary.interp_bytes(),
        );
        assert_ne!(ordinary.digest(), expected_composite);
        let image = SpawnElfSnapshot::bind(
            ordinary,
            Some(BootFile {
                path: MAIN.into(),
                facts: main_facts,
            }),
            None,
            |path| (path == INTERP).then_some(interp_facts),
        );
        assert_eq!(image.digest(), expected_composite);
        let current = |path: &str| match path {
            MAIN => Some(main_facts),
            INTERP => Some(interp_facts),
            _ => None,
        };
        let (bytes, source) = image
            .checked_public_file(Some(MAIN), main_facts.content_digest, current)
            .unwrap()
            .unwrap();
        assert_eq!(bytes.as_ptr(), pointer);
        let expected = source.digest;
        assert_eq!(source.archive_member, main_facts.archive_member);
        assert_eq!(expected, main_facts.content_digest);
        assert!(
            image
                .checked_public_file(Some("/elsewhere"), expected, current)
                .is_err()
        );
        assert!(
            image
                .checked_public_file(Some(MAIN), [0; 32], current)
                .is_err()
        );
        for change_main in [true, false] {
            let initial = if change_main {
                main_facts
            } else {
                interp_facts
            };
            for changed in [
                None,
                Some(MetadataValuesV2 {
                    content_digest: [0; 32],
                    ..initial
                }),
                Some(MetadataValuesV2 {
                    byte_len: initial.byte_len + 1,
                    ..initial
                }),
                Some(MetadataValuesV2 {
                    view: abi::rootfs::GLOBAL_VIEW_V1,
                    ..initial
                }),
                Some(MetadataValuesV2 {
                    mode: 0o100644,
                    ..initial
                }),
            ] {
                assert!(
                    image
                        .checked_public_file(Some(MAIN), expected, |p| {
                            if (p == MAIN) == change_main {
                                changed
                            } else {
                                current(p)
                            }
                        })
                        .is_err()
                );
            }
        }
    }

    #[test]
    fn copied_bytes_or_another_interpreter_view_cannot_reuse_a_public_binding() {
        let main = create_minimal_elf();
        let facts = public_facts(&main);
        let borrowed = SpawnElfInput::from_bytes(Cow::Borrowed(&main))
            .resolve(None)
            .unwrap();
        assert!(
            borrowed
                .checked_public_file(Some(MAIN), facts.content_digest, |_| unreachable!())
                .unwrap()
                .is_none()
        );
        let ordinary = ResolvedLinuxElfSnapshot::from_exact_owned_parts(main, None).unwrap();
        let view = LinuxInterpLoadView {
            namespace: abi::namespace::NamespaceId::new(7),
            rootfs_path: "/bundle",
            mounts: &[],
            source: LinuxInterpSource::SharedView,
        };
        let image = SpawnElfSnapshot::bind(
            ordinary,
            Some(BootFile {
                path: MAIN.into(),
                facts,
            }),
            Some(&view),
            |_| unreachable!(),
        );
        assert!(
            image
                .checked_public_file(Some(MAIN), facts.content_digest, |_| unreachable!())
                .unwrap()
                .is_none()
        );
    }
}
