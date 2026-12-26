/// The selected immutable archive member and its content identity.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PublicFileSourceV1 {
    pub archive_member: u32,
    pub len: u64,
    pub digest: [u8; 32],
}

/// Mapping and byte-copy effects required to prepare a Linux image.
///
/// The caller retains the target's exact mapping authority and owns rollback
/// of a partially prepared image. These operations must not publish an entry,
/// enroll a process, or replace the currently executing image. Success is
/// loader data only; it grants no process or commit authority.
pub trait LinuxElfImageTargetV1 {
    fn supports_low_immutable_initial_image(&self) -> bool {
        false
    }

    /// Retain the desired final mapping permissions. Staged writes initialize
    /// caller-owned unpublished backing and do not require a writable live VA.
    fn map_page(&mut self, virtual_address: usize, permissions: PagePerm) -> Result<()>;
    fn has_immutable_file(&self, _image: &[u8]) -> bool {
        false
    }
    /// Install an immutable page-aligned span from this exact input. A target
    /// without a bound file preserves the ordinary private-page contract.
    fn map_file_pages(
        &mut self,
        _image: &[u8],
        _source_offset: usize,
        _destination: core::ops::Range<usize>,
        _permissions: PagePerm,
    ) -> Result<bool> {
        Ok(false)
    }

    /// Install an immutable page-aligned span of the public boot file
    /// `file`, whose windows the caller reads verified. A target that cannot
    /// bind the file by name answers false and receives the bytes instead.
    fn map_public_file_pages(
        &mut self,
        _file: PublicFileSourceV1,
        _source_offset: usize,
        _destination: core::ops::Range<usize>,
        _permissions: PagePerm,
    ) -> Result<bool> {
        Ok(false)
    }

    /// Created only while mapping the complete loader-selected startup stack.
    fn map_initial_stack_page(&mut self, virtual_address: usize) -> Result<()> {
        self.map_page(virtual_address, PagePerm::R | PagePerm::W)
    }
    fn write(&mut self, virtual_address: usize, bytes: &[u8]) -> Result<()>;
    /// True only for bytes already covered by this target's zero-initialized
    /// mapping operations that no intervening write could have modified.
    /// A private staging journal can accept one page's prefix before the next
    /// page is mapped. Other targets keep the map-before-write contract.
    fn accepts_interleaved_prefixes(&self) -> bool {
        false
    }

    fn known_zero(&self, _range: core::ops::Range<usize>) -> bool {
        false
    }
}

struct ProcLinuxElfImageTargetV1<'a> {
    proc: &'a ProcCap,
    file: Option<(&'a [u8], PublicFileSourceV1)>,
}

impl LinuxElfImageTargetV1 for ProcLinuxElfImageTargetV1<'_> {
    fn supports_low_immutable_initial_image(&self) -> bool {
        cfg!(target_arch = "aarch64")
    }
    fn has_immutable_file(&self, image: &[u8]) -> bool {
        self.file
            .is_some_and(|(main, _source)| core::ptr::eq(main, image))
    }
    fn map_file_pages(
        &mut self,
        image: &[u8],
        source_offset: usize,
        destination: core::ops::Range<usize>,
        permissions: PagePerm,
    ) -> Result<bool> {
        let Some((main, file)) = self.file else {
            return Ok(false);
        };
        // The interpreter has a separate resolution and a different byte owner.
        if !core::ptr::eq(main, image) {
            return Ok(false);
        }
        self.map_public_file_pages(file, source_offset, destination, permissions)
    }
    fn map_public_file_pages(
        &mut self,
        file: PublicFileSourceV1,
        source_offset: usize,
        destination: core::ops::Range<usize>,
        permissions: PagePerm,
    ) -> Result<bool> {
        let request = abi::rootfs::InitialImageFileRangeV1 {
            file_len: file.len,
            digest: file.digest,
            target: destination.start as u64,
            len: destination.len() as u64,
            file_offset: source_offset as u64,
            permissions: permissions.bits() as u64,
        };
        lc_linux_loader::map_initial_image_file_range(
            self.proc.root_authority(),
            file.archive_member,
            &request,
        )?;
        Ok(true)
    }
    fn map_page(&mut self, virtual_address: usize, permissions: PagePerm) -> Result<()> {
        exo_get_page(self.proc, virtual_address, permissions).map(|_| ())
    }

    fn write(&mut self, virtual_address: usize, bytes: &[u8]) -> Result<()> {
        let copied = lc_linux_loader::exo_memcpy(
            self.proc.root_authority(),
            virtual_address,
            bytes.as_ptr() as usize,
            bytes.len(),
        )?;
        if copied != bytes.len() {
            return Err(Error::IOError);
        }
        Ok(())
    }
}

// The initial-Proc adapter retains its established temporary PT_LOAD write
// permissions, diagnostics and input pump. Staged preparation has its own
// explicit contract: desired final permissions and no ambient context.
#[derive(Clone, Copy)]
enum LinuxElfLoadContextV1 {
    ProcInitialImage {
        pid: u32,
        user: Option<abi::linux_forward::InitialUserV1>,
    },
    StagedImage {
        ids: abi::linux_forward::LinuxAuxIdsV1,
    },
}

impl LinuxElfLoadContextV1 {
    fn aux_ids(self) -> abi::linux_forward::LinuxAuxIdsV1 {
        match self {
            Self::ProcInitialImage { user, .. } => user.map(|user| user.auxv()).unwrap_or_default(),
            Self::StagedImage { ids } => ids,
        }
    }

    fn pid(self) -> Option<u32> {
        match self {
            Self::ProcInitialImage { pid, .. } => Some(pid),
            Self::StagedImage { .. } => None,
        }
    }

    fn load_page_permissions(self, desired: PagePerm) -> PagePerm {
        match self {
            Self::ProcInitialImage { .. } => desired | PagePerm::W,
            Self::StagedImage { .. } => desired,
        }
    }

    fn pump(self) {
        if self.pid().is_some() {
            maybe_pump_hook();
        }
    }

    fn diag_hex(self, prefix: &str, value: u64) {
        if self.pid().is_some() {
            diag_hex(prefix, value);
        }
    }

    fn diag_err(self, prefix: &str, error: Error) {
        if self.pid().is_some() {
            diag_err(prefix, error);
        }
    }

    fn diag_strln(self, prefix: &str, value: &str) {
        if self.pid().is_some() {
            diag_strln(prefix, value);
        }
    }

    fn print_hex(self, prefix: &str, value: u64) {
        if self.pid().is_some() {
            print_hex(prefix, value);
        }
    }

    fn trace_bytes(self, bytes: &[u8]) {
        if self.pid().is_some() {
            trace_bytes(bytes);
        }
    }
}

pub(super) fn write_linux_image_zeroes<T: LinuxElfImageTargetV1 + ?Sized>(
    target: &mut T,
    start: usize,
    bytes: usize,
) -> Result<()> {
    let end = start.checked_add(bytes).ok_or(Error::InvalidArgument)?;
    if target.known_zero(start..end) {
        return Ok(());
    }
    let zeroes = [0u8; PAGE_SIZE];
    let mut offset = 0;
    while offset < bytes {
        let count = core::cmp::min(bytes - offset, zeroes.len());
        target.write(start + offset, &zeroes[..count])?;
        offset += count;
    }
    Ok(())
}
