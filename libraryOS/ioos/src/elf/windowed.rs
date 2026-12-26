//! Prepare a large public boot executable without keeping its entire byte span.
//! The reader verifies every window before handing it to this staging adapter.
use super::*;

pub(crate) trait VerifiedFile {
    fn len(&self) -> usize;
    fn bytes(&mut self, offset: usize) -> Result<&[u8]>;
    /// The public boot file behind these windows, when a target may bind
    /// spans of it by name instead of receiving their bytes.
    fn public_source(&self) -> Option<PublicFileSourceV1> {
        None
    }
}

fn read_exact(file: &mut impl VerifiedFile, mut offset: usize, out: &mut [u8]) -> Result<()> {
    let mut rest = out;
    while !rest.is_empty() {
        let source = file.bytes(offset)?;
        let count = rest.len().min(source.len());
        if count == 0 {
            return Err(Error::IOError);
        }
        rest[..count].copy_from_slice(&source[..count]);
        rest = &mut rest[count..];
        offset = offset.checked_add(count).ok_or(Error::InvalidArgument)?;
    }
    Ok(())
}

pub(crate) struct Plan {
    table: Vec<u8>,
    info: ElfLoadInfo,
    extent: core::ops::Range<usize>,
}

impl Plan {
    pub(crate) fn read(file: &mut impl VerifiedFile) -> Result<Self> {
        let mut fixed = [0; 64];
        read_exact(file, 0, &mut fixed)?;
        let (kind, entry, off, size, count) = parse_elf_header(&fixed)?;
        if size < 56 || count == 0 {
            return Err(Error::InvalidArgument);
        }
        let table_len = size.checked_mul(count).ok_or(Error::InvalidArgument)?;
        if off
            .checked_add(table_len)
            .is_none_or(|end| end > file.len())
        {
            return Err(Error::InvalidArgument);
        }
        // Linux ELF64 uses 56-byte program headers. Only these fields affect
        // loading. Read them by the actual stride, even for a distant table.
        let mut table = Vec::new();
        table
            .try_reserve_exact(56 * count)
            .map_err(|_| Error::IOError)?;
        table.resize(56 * count, 0);
        for (i, header) in table.chunks_exact_mut(56).enumerate() {
            read_exact(file, off + i * size, header)?;
        }
        let (min, max) = elf_load_bounds_for_file(&table, 0, 56, count, file.len())?;
        let bias = linux_main_load_bias(kind, min, max)?;
        let mut path = None;
        for i in 0..count {
            let index = i * 56;
            if read_u32_le(&table, index)? != PT_INTERP {
                continue;
            }
            let offset = read_u64_le(&table, index + 8)? as usize;
            let len = read_u64_le(&table, index + 32)? as usize;
            if path.is_some()
                || !(2..=LINUX_INTERP_PATH_MAX_BYTES).contains(&len)
                || offset.checked_add(len).is_none_or(|end| end > file.len())
            {
                return Err(Error::InvalidArgument);
            }
            let mut bytes = vec![0; len];
            read_exact(file, offset, &mut bytes)?;
            path = Some(decode_interp_path(&bytes)?);
        }
        let info = linux_elf_image_preview_fields(
            &table,
            56,
            size,
            count,
            entry,
            off,
            file.len(),
            path,
            bias,
        )?;
        let start = min.checked_add(bias).ok_or(Error::InvalidArgument)? & !(PAGE_SIZE - 1);
        let end = max
            .checked_add(bias)
            .and_then(|v| v.checked_add(PAGE_SIZE - 1))
            .ok_or(Error::InvalidArgument)?
            & !(PAGE_SIZE - 1);
        Ok(Self {
            table,
            info,
            extent: start..end,
        })
    }

    pub(crate) fn interpreter(&self) -> Option<&str> {
        self.info.interp_path.as_deref()
    }

    pub(crate) fn prepare<T: LinuxElfImageTargetV1>(
        &self,
        file: &mut impl VerifiedFile,
        interp: Option<&[u8]>,
        target: &mut T,
        stack: LinuxStackLayout,
        argv: &[&str],
        env: &[&str],
        path: &str,
        ids: abi::linux_forward::LinuxAuxIdsV1,
    ) -> Result<LinuxElfLoadReceiptV1> {
        self.prepare_in(
            file,
            interp,
            target,
            stack,
            argv,
            env,
            LinuxExecfnInputV1::Exact(path),
            LinuxElfLoadContextV1::StagedImage { ids },
        )
    }

    /// The same preparation for either kind of image: one a process execs,
    /// or the first image of a process its creator is still building.
    pub(super) fn prepare_in<T: LinuxElfImageTargetV1>(
        &self,
        file: &mut impl VerifiedFile,
        interp: Option<&[u8]>,
        target: &mut T,
        stack: LinuxStackLayout,
        argv: &[&str],
        env: &[&str],
        execfn: LinuxExecfnInputV1<'_>,
        context: LinuxElfLoadContextV1,
    ) -> Result<LinuxElfLoadReceiptV1> {
        if self.interpreter().is_some() != interp.is_some() {
            return Err(Error::InvalidArgument);
        }
        prepare_linux_elf_layout(
            target,
            stack,
            argv,
            env,
            execfn,
            context,
            self.info.clone(),
            self.extent.clone(),
            interp,
            |target| self.load(file, target, context),
        )
    }

    /// True when a PT_LOAD other than `own` maps a page of `run`: a later
    /// short write there must keep the other segment's bytes.
    fn shared_with_another_segment(
        &self,
        own: &[u8],
        run: &core::ops::Range<usize>,
    ) -> Result<bool> {
        for other in self.table.chunks_exact(56) {
            if core::ptr::eq(other.as_ptr(), own.as_ptr()) || read_u32_le(other, 0)? != PT_LOAD {
                continue;
            }
            let address = (read_u64_le(other, 16)? as usize)
                .checked_add(self.info.load_bias)
                .ok_or(Error::InvalidArgument)?;
            let mapped = elf_segment_mapping(
                address,
                read_u64_le(other, 8)? as usize,
                read_u64_le(other, 40)? as usize,
            )?;
            if !mapped.is_empty() && image_extents_overlap(run, &mapped) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn load<T: LinuxElfImageTargetV1>(
        &self,
        file: &mut impl VerifiedFile,
        target: &mut T,
        context: LinuxElfLoadContextV1,
    ) -> Result<ElfLoadInfo> {
        for h in self.table.chunks_exact(56) {
            if read_u32_le(h, 0)? != PT_LOAD {
                continue;
            }
            let flags = read_u32_le(h, 4)?;
            let offset = read_u64_le(h, 8)? as usize;
            let address = (read_u64_le(h, 16)? as usize)
                .checked_add(self.info.load_bias)
                .ok_or(Error::InvalidArgument)?;
            let filesz = read_u64_le(h, 32)? as usize;
            let memsz = read_u64_le(h, 40)? as usize;
            let pages = elf_segment_mapping(address, offset, memsz)?;
            let mut permissions = PagePerm::empty();
            if flags & (PF_R | PF_X) != 0 {
                permissions |= PagePerm::R;
            }
            if flags & PF_W != 0 {
                permissions |= PagePerm::W;
            }
            if flags & PF_X != 0 {
                permissions |= PagePerm::X;
            }
            let prefix = address - pages.start;
            let src = offset.checked_sub(prefix).ok_or(Error::InvalidArgument)?;
            let bytes = filesz.checked_add(prefix).ok_or(Error::InvalidArgument)?;
            // Whole pages of a read-only or executable segment that no other
            // segment shares are bound to the file and never read here. The
            // first page, the entry page and the last page stay private, as
            // for an initial image.
            let mut lazy = [pages.start..pages.start, pages.end..pages.end];
            if flags & PF_W == 0
                && !permissions.is_empty()
                && (linux_image_load_span(pages.start, pages.end)
                    || (target.supports_low_immutable_initial_image()
                        && abi::rootfs::low_initial_image_span(
                            pages.start as u64,
                            pages.end as u64,
                        )))
                && let Some(source) = file.public_source()
            {
                let wanted = immutable_file_page_runs(pages.clone(), bytes, self.info.entry);
                for (slot, run) in lazy.iter_mut().zip(wanted) {
                    if run.is_empty() || self.shared_with_another_segment(h, &run)? {
                        continue;
                    }
                    if target.map_public_file_pages(
                        source,
                        src + (run.start - pages.start),
                        run.clone(),
                        permissions,
                    )? {
                        *slot = run;
                    }
                }
            }
            let bound = |page: usize| lazy.iter().any(|run| run.contains(&page));
            let interleave = target.accepts_interleaved_prefixes();
            if !interleave {
                // A target that maps before it is written takes every page of
                // the segment first, then each run of them in spans as wide
                // as an initial image copy, not page by page.
                let mapped = context.load_page_permissions(permissions);
                for (count, page) in pages.clone().step_by(PAGE_SIZE).enumerate() {
                    if !bound(page) {
                        target.map_page(page, mapped)?;
                        if count & 0x0f == 0 {
                            context.pump();
                        }
                    }
                }
                let mut at = pages.start;
                let file_end = pages.start + bytes;
                while at < file_end {
                    if bound(at) {
                        at += PAGE_SIZE;
                        continue;
                    }
                    // To the end of this unbound run, the file bytes of the
                    // segment, the verified window and one copy span.
                    let run_end = lazy
                        .iter()
                        .map(|run| run.start)
                        .filter(|start| *start > at)
                        .min()
                        .unwrap_or(pages.end)
                        .min(file_end);
                    let chunk = file.bytes(src + (at - pages.start))?;
                    let n = chunk
                        .len()
                        .min(run_end - at)
                        .min(crate::INITIAL_IMAGE_COPY_CHUNK_BYTES);
                    if n == 0 {
                        return Err(Error::IOError);
                    }
                    target.write(at, &chunk[..n])?;
                    context.pump();
                    at += n;
                }
            }
            for page in (pages.start..pages.end).step_by(PAGE_SIZE) {
                if bound(page) || !interleave {
                    continue;
                }
                if interleave {
                    target.map_page(page, permissions)?;
                }
                let rel = page - pages.start;
                let amount = bytes.saturating_sub(rel).min(PAGE_SIZE);
                let mut done = 0;
                while done < amount {
                    let chunk = file.bytes(src + rel + done)?;
                    let n = chunk.len().min(amount - done);
                    if n == 0 {
                        return Err(Error::IOError);
                    }
                    target.write(page + done, &chunk[..n])?;
                    done += n;
                }
            }
            if memsz > filesz {
                write_linux_image_zeroes(target, address + filesz, memsz - filesz)?;
            }
        }
        Ok(self.info.clone())
    }
}
