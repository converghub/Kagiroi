//! exec whose image the server builds (DESIGN-EXEC-1210 10 節): the IOOS
//! loader in LinuxCompat builds the unpublished image a candidate began for
//! the bound server, on that owner's image in 652's server form (APPLY and
//! FINISH with x1 = 0 and x5 = the owner's full PID; Map, Write and MapBoot
//! of the main executable's grant), and LinuxCompat endorses it (`linux_compat::server::
//! image_build`). LinuxCompat installs this builder
//! (`workspace_client::install_image_builder`).
//!
//! It loads what the driver loads for a caller with changed credentials: a
//! public executable held by the claimed archive grant, read in bounded
//! windows; its interpreter; the startup strings the driver admits; the same
//! stack, auxiliary values and libOS. The canonical path serves as AT_EXECFN.
use super::*;
use kagiroi_compat_rt::workspace_client::ImageBuildInput;

/// Builds and finishes `input`'s image: the errno it stopped with, after
/// which the owner discards the image.
pub fn build_server_image(input: &ImageBuildInput<'_>) -> MechanismResult<abi::proof::Digest256> {
    admit_path(input.path)?;
    elf::validate_linux_startup_strings(input.argv, input.env)?;
    let observation = Collector::new(None, replacement_timing_counter);
    let image = public_image::open_claim(input, &observation)?;
    let digest = image.main_content_digest();
    let receipt = build_into(image, input, |bytes| {
        server_operation(
            wire::OP_APPLY_IMAGE_BATCH_V1,
            [0, bytes.as_ptr() as u64, bytes.len() as u64],
            input.owner,
            input.ticket,
        )
    })?;
    server_operation(
        wire::OP_FINISH_IMAGE_V1,
        [0, receipt.dispatch_entry, receipt.entry_stack],
        input.owner,
        input.ticket,
    )?;
    Ok(digest)
}

/// Only an exact public path can be endorsed.
fn admit_path(path: &str) -> MechanismResult<()> {
    if resolve_exec_path(path, "/")? != path || path == "/tmp" || path.starts_with("/tmp/") {
        return Err(abi::errno::EACCES as i32);
    }
    Ok(())
}

/// Operate on the image of the full PID recorded by the ticket claim.
pub(super) fn server_operation(
    op: u64,
    [x1, x2, x3]: [u64; 3],
    owner: u32,
    ticket: u64,
) -> MechanismResult<()> {
    native_result(kagiroi_rt::sys::syscall6_with_trace(
        kagiroi_rt::Syscall6Args::new(
            abi::syscall::SYS_EXO_IMAGE_REPLACEMENT_V1,
            op as usize,
            x1 as usize,
            x2 as usize,
            x3 as usize,
            ticket as usize,
            owner as usize,
        ),
        kagiroi_rt::trace::next_trace_id(),
    ))
}

/// Loads `image` for `input` through `apply` (one batch at a time); the
/// loader's entry and stack once every batch was applied.
fn build_into(
    image: PublicImage,
    input: &ImageBuildInput<'_>,
    apply: impl FnMut(&[u8]) -> MechanismResult<()>,
) -> MechanismResult<elf::LinuxElfLoadReceiptV1> {
    let stack = LinuxStackLayout::for_target(0x7fff_eff0, wire::INITIAL_STACK_PAGES_V1)
        .expect("fixed Linux stack layout");
    let digest = image.main_content_digest();
    let mut target = ServerTarget {
        apply,
        digest,
        pending: PendingImageBatchV1::new()?,
        zero_tail: 0..0,
        last_errno: None,
    };
    let receipt = image
        .prepare(
            &mut target,
            stack,
            input.argv,
            input.env,
            input.path,
            input.claim.ids,
        )
        .and_then(|receipt| target.flush().map(|()| receipt));
    receipt.map_err(|error| target.last_errno.unwrap_or_else(|| errno_from_error(error)))
}

/// The staging target on the server form.
struct ServerTarget<F> {
    apply: F,
    digest: abi::proof::Digest256,
    pending: PendingImageBatchV1,
    /// The contiguous, still unwritten end of the mapped pages: only there
    /// can a fresh page stand in for a BSS store.
    zero_tail: core::ops::Range<usize>,
    last_errno: Option<i32>,
}

impl<F: FnMut(&[u8]) -> MechanismResult<()>> ServerTarget<F> {
    fn flush(&mut self) -> Result<()> {
        if self.pending.encoder.is_empty() {
            return Ok(());
        }
        let bytes = self
            .pending
            .encoder
            .bytes(&self.pending.bytes)
            .map_err(|_| Error::InvalidArgument)?;
        (self.apply)(bytes).map_err(|errno| {
            self.last_errno = Some(errno);
            error_from_errno(errno)
        })?;
        self.pending.encoder = wire::ImageBatchEncoderV1::new(&mut self.pending.bytes)
            .map_err(|_| Error::InvalidArgument)?;
        Ok(())
    }

    fn enqueue(&mut self, mutation: wire::ImageMutationV1<'_>) -> Result<()> {
        match self.pending.encoder.push(&mut self.pending.bytes, mutation) {
            Ok(()) => return Ok(()),
            Err(wire::ImageBatchErrorV1::Full) => self.flush()?,
            Err(_) => return Err(Error::InvalidArgument),
        }
        self.pending
            .encoder
            .push(&mut self.pending.bytes, mutation)
            .map_err(|_| Error::InvalidArgument)
    }

    fn enqueue_page(&mut self, va: usize, permissions: u32) -> Result<()> {
        let end = va.checked_add(4096).ok_or(Error::InvalidArgument)?;
        self.enqueue(wire::ImageMutationV1::Map {
            address: va as u64,
            permissions,
        })?;
        if va >= self.zero_tail.end {
            if va > self.zero_tail.end {
                self.zero_tail.start = va;
            }
            self.zero_tail.end = end;
        }
        Ok(())
    }
}

impl<F: FnMut(&[u8]) -> MechanismResult<()>> LinuxElfImageTargetV1 for ServerTarget<F> {
    fn map_page(&mut self, va: usize, permissions: PagePerm) -> Result<()> {
        self.enqueue_page(va, permissions.bits())
    }
    fn map_initial_stack_page(&mut self, va: usize) -> Result<()> {
        self.enqueue_page(va, wire::INITIAL_STACK_MAP_RW_V1)
    }
    fn write(&mut self, va: usize, bytes: &[u8]) -> Result<()> {
        let end = va.checked_add(bytes.len()).ok_or(Error::InvalidArgument)?;
        if !bytes.is_empty() && va < self.zero_tail.end && end > self.zero_tail.start {
            self.zero_tail.start = end.min(self.zero_tail.end);
        }
        let mut offset = 0;
        while offset < bytes.len() {
            let count = (bytes.len() - offset)
                .min(wire::MAX_IMAGE_BATCH_WRITE_BYTES_V1)
                .min(4096 - ((va + offset) & 4095));
            self.enqueue(wire::ImageMutationV1::Write {
                address: (va + offset) as u64,
                bytes: &bytes[offset..offset + count],
            })?;
            offset += count;
        }
        Ok(())
    }
    fn map_public_file_pages(
        &mut self,
        file: elf::PublicFileSourceV1,
        source_offset: usize,
        destination: core::ops::Range<usize>,
        permissions: PagePerm,
    ) -> Result<bool> {
        // Only the main file uses a mapped grant extent. A different file
        // is written through the staging target's ordinary page operations.
        if !cfg!(target_arch = "aarch64") || &file.digest != self.digest.as_bytes() {
            return Ok(false);
        }
        // Read-only and read-execute spans; an execute-only segment is
        // mapped readable, as its pages are.
        let permissions = match (permissions & (PagePerm::R | PagePerm::X)).bits() {
            1 => 1,
            4 | 5 => 5,
            _ => return Ok(false),
        };
        self.enqueue(wire::ImageMutationV1::MapBoot {
            address: destination.start as u64,
            permissions,
            file_offset: source_offset as u64,
            len: destination.len() as u64,
        })?;
        Ok(true)
    }
    fn accepts_interleaved_prefixes(&self) -> bool {
        true
    }
    fn known_zero(&self, range: core::ops::Range<usize>) -> bool {
        // The AArch64 builder clears every first map of a page.
        cfg!(target_arch = "aarch64")
            && self.zero_tail.start <= range.start
            && range.end <= self.zero_tail.end
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input<'a>(path: &'a str, argv: &'a [&'a str], env: &'a [&'a str]) -> ImageBuildInput<'a> {
        ImageBuildInput {
            owner: 4114,
            ticket: 7,
            path,
            argv,
            env,
            claim: wire::ClaimRecordV5 {
                ids: abi::linux_forward::LinuxAuxIdsV1 {
                    uid: 1000,
                    euid: 1000,
                    gid: 1000,
                    egid: 1000,
                },
                boot_len: 8192,
                boot_digest: abi::proof::Digest256::from_bytes([7; 32]),
                boot_entry: 1,
                boot_member: 7,
            },
        }
    }

    #[test]
    fn only_an_exact_absolute_name_outside_tmp_is_built() {
        assert_eq!(admit_path("/usr/lib/chromium/chromium"), Ok(()));
        for refused in ["/usr/lib/./chromium", "/usr//lib", "/tmp", "/tmp/x"] {
            assert_eq!(
                admit_path(refused),
                Err(abi::errno::EACCES as i32),
                "{refused}"
            );
        }
        for invalid in ["chromium", "../x", "/usr/../x", "/usr/lib/"] {
            assert!(admit_path(invalid).is_err(), "{invalid}");
        }
    }

    #[cfg(target_arch = "aarch64")]
    #[test]
    fn only_the_main_executable_uses_the_grants_boot_span() {
        let mut submitted = false;
        let digest = abi::proof::Digest256::from_bytes([4; 32]);
        let expected = wire::ImageMutationV1::MapBoot {
            address: 0x3_1000_1000,
            permissions: 5,
            file_offset: 0x1000,
            len: 0x2000,
        };
        let mut target = ServerTarget {
            apply: |bytes: &[u8]| {
                let batch = wire::ImageBatchViewV1::decode(bytes).unwrap();
                assert!(batch.mutations().eq([expected]));
                submitted = true;
                Ok(())
            },
            digest,
            pending: PendingImageBatchV1::new().unwrap(),
            zero_tail: 0..0,
            last_errno: None,
        };
        let pages = 0x3_1000_1000..0x3_1000_3000;
        let permissions = PagePerm::R | PagePerm::X;
        let file = |digest| elf::PublicFileSourceV1 {
            digest,
            len: 0x3000,
            archive_member: 7,
        };
        assert!(
            !target
                .map_public_file_pages(file([5; 32]), 0x1000, pages.clone(), permissions)
                .unwrap()
        );
        assert!(
            target
                .map_public_file_pages(file(*digest.as_bytes()), 0x1000, pages, permissions)
                .unwrap()
        );
        target.flush().unwrap();
        assert!(submitted);
    }

    #[test]
    fn the_image_reaches_the_owner_in_batches_and_finishes_at_the_loaders_entry() {
        let bytes = super::super::tests::elf_bytes();
        let snapshot = ResolvedLinuxElfSnapshot::from_exact_parts(&bytes, None).unwrap();
        let mut batches = Vec::new();
        let receipt = build_into(
            PublicImage::retained(snapshot),
            &input("/usr/bin/app", &["app", "x"], &["HOME=/"]),
            |bytes| {
                let view = wire::ImageBatchViewV1::decode(bytes).map_err(|_| -1)?;
                // Map, Write and MapBoot only: never a caller's descriptor.
                assert!(view.mutations().all(|m| matches!(
                    m,
                    wire::ImageMutationV1::Map { .. }
                        | wire::ImageMutationV1::Write { .. }
                        | wire::ImageMutationV1::MapBoot { .. }
                )));
                batches.push(view.len());
                Ok(())
            },
        )
        .unwrap();
        assert!(!batches.is_empty() && batches.iter().all(|n| *n != 0));
        assert_ne!(receipt.dispatch_entry, 0);
        assert!(receipt.entry_stack != 0 && receipt.entry_stack & 15 == 0);
        // A refused batch is the build's errno, and nothing after it is sent.
        let snapshot = ResolvedLinuxElfSnapshot::from_exact_parts(&bytes, None).unwrap();
        let mut sent = 0;
        let refused = build_into(
            PublicImage::retained(snapshot),
            &input("/usr/bin/app", &["app"], &[]),
            |_| {
                sent += 1;
                Err(abi::errno::ENOMEM as i32)
            },
        );
        assert_eq!(refused.err(), Some(abi::errno::ENOMEM as i32));
        assert_eq!(sent, 1);
    }
}
