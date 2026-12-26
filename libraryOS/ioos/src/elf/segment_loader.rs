fn elf_load_bounds(
    elf_bytes: &[u8],
    e_phoff: usize,
    e_phentsize: usize,
    e_phnum: usize,
) -> Result<(usize, usize)> {
    elf_load_bounds_for_file(elf_bytes, e_phoff, e_phentsize, e_phnum, elf_bytes.len())
}

fn elf_load_bounds_for_file(
    elf_bytes: &[u8],
    e_phoff: usize,
    e_phentsize: usize,
    e_phnum: usize,
    file_len: usize,
) -> Result<(usize, usize)> {
    if e_phentsize < 56
        || e_phnum == 0
        || e_phoff
            .checked_add(
                e_phentsize
                    .checked_mul(e_phnum)
                    .ok_or(Error::InvalidArgument)?,
            )
            .is_none_or(|end| end > elf_bytes.len())
    {
        return Err(Error::InvalidArgument);
    }
    let mut min_vaddr = usize::MAX;
    let mut max_vaddr = 0usize;
    for i in 0..e_phnum {
        let phdr_offset = e_phoff + i * e_phentsize;
        if phdr_offset + 56 > elf_bytes.len() {
            continue;
        }
        let p_type = read_u32_le(elf_bytes, phdr_offset)?;
        if p_type != PT_LOAD {
            continue;
        }
        let p_vaddr = read_u64_le(elf_bytes, phdr_offset + 16)? as usize;
        let p_memsz = read_u64_le(elf_bytes, phdr_offset + 40)? as usize;
        let p_offset = read_u64_le(elf_bytes, phdr_offset + 8)? as usize;
        let p_filesz = read_u64_le(elf_bytes, phdr_offset + 32)? as usize;
        if p_filesz > p_memsz
            || p_offset
                .checked_add(p_filesz)
                .is_none_or(|end| end > file_len)
        {
            return Err(Error::InvalidArgument);
        }
        if p_vaddr < min_vaddr {
            min_vaddr = p_vaddr;
        }
        let end = p_vaddr.checked_add(p_memsz).ok_or(Error::InvalidArgument)?;
        if end > max_vaddr {
            max_vaddr = end;
        }
    }
    if min_vaddr == usize::MAX {
        min_vaddr = 0;
    }
    Ok((min_vaddr, max_vaddr))
}

// ELF p_align describes file/virtual alignment, not the Kernel's map granule.
// Rounding every segment to 64 KiB remaps adjacent 4 KiB text/rodata pages.
fn elf_segment_mapping(
    vaddr: usize,
    file_offset: usize,
    mem_size: usize,
) -> Result<core::ops::Range<usize>> {
    let mask = PAGE_SIZE - 1;
    if vaddr & mask != file_offset & mask {
        return Err(Error::InvalidArgument);
    }
    let start = vaddr & !mask;
    if mem_size == 0 {
        return Ok(start..start);
    }
    let end = vaddr
        .checked_add(mem_size)
        .and_then(|end| end.checked_add(mask))
        .ok_or(Error::InvalidArgument)?
        & !mask;
    Ok(start..end)
}

fn immutable_file_page_runs(
    pages: core::ops::Range<usize>,
    bytes: usize,
    entry: usize,
) -> [core::ops::Range<usize>; 2] {
    let lo = pages.start.saturating_add(PAGE_SIZE);
    let hi = pages
        .end
        .saturating_sub(PAGE_SIZE)
        .min(pages.start.saturating_add(bytes / PAGE_SIZE * PAGE_SIZE));
    if lo >= hi {
        return [pages.start..pages.start, pages.start..pages.start];
    }
    let entry_page = entry & !(PAGE_SIZE - 1);
    if (lo..hi).contains(&entry_page) {
        return [lo..entry_page, entry_page + PAGE_SIZE..hi];
    }
    [lo..hi, hi..hi]
}

fn load_elf_segments_to_target<T: LinuxElfImageTargetV1 + ?Sized>(
    target: &mut T,
    elf_bytes: &[u8],
    load_bias: usize,
    apply_reloc: bool,
    context: LinuxElfLoadContextV1,
) -> Result<ElfLoadInfo> {
    let mut pump_tick: usize = 0;
    // ---- 1) ELF ヘッダ検証 ----
    context.trace_bytes(b"[ioos] elf parsing\n");
    context.print_hex("elf_bytes_len=", elf_bytes.len() as u64);
    let (_e_type, e_entry, e_phoff, e_phentsize, e_phnum) = parse_elf_header(elf_bytes)?;
    elf_load_bounds(elf_bytes, e_phoff, e_phentsize, e_phnum)?;

    context.trace_bytes(b"[ioos] elf header OK\n");

    // ---- 2) プログラムヘッダを処理してセグメントをマップ ----
    context.print_hex("e_phnum=", e_phnum as u64);
    context.print_hex("e_phoff=", e_phoff as u64);
    context.print_hex("e_phentsize=", e_phentsize as u64);
    let mut exec_mapped = false;
    // 動的セクション情報（PIE/RELRO対応の最小セット）
    let mut dyn_rela_vaddr: usize = 0;
    let mut dyn_relasz: usize = 0;
    let mut dyn_relaent: usize = 0;
    let mut found_dynamic = false;
    let mut interp_path: Option<String> = None;
    let mut base_vaddr: usize = usize::MAX;
    let entry_addr = (e_entry as usize)
        .checked_add(load_bias)
        .ok_or(Error::InvalidArgument)?;
    for i in 0..e_phnum {
        let phdr_offset = e_phoff + i * e_phentsize;
        if phdr_offset + 56 > elf_bytes.len() {
            continue;
        }

        let p_type = read_u32_le(elf_bytes, phdr_offset)?;

        // 全PHDRの診断
        context.print_hex("PHDR_i=", i as u64);
        context.print_hex("phdr_offset=", phdr_offset as u64);
        context.print_hex("p_type=", p_type as u64);

        if p_type == PT_INTERP {
            let p_offset = read_u64_le(elf_bytes, phdr_offset + 8)? as usize;
            let p_filesz = read_u64_le(elf_bytes, phdr_offset + 32)? as usize;
            if p_offset + p_filesz <= elf_bytes.len() && p_filesz != 0 {
                let bytes = &elf_bytes[p_offset..p_offset + p_filesz];
                let nul = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
                if let Ok(s) = core::str::from_utf8(&bytes[..nul]) {
                    interp_path = Some(s.to_string());
                }
            }
        }

        if p_type == PT_DYNAMIC {
            // PT_DYNAMIC
            // 動的セクション（DYNAMIC）はファイル内オブジェクトなので、テーブル本体は
            // いずれかのPT_LOAD内に載る。ここではDYNAMIC自体をパースし、RELAのVA/サイズを取得する。
            found_dynamic = true;
            let p_offset = read_u64_le(elf_bytes, phdr_offset + 8)? as usize;
            let p_filesz = read_u64_le(elf_bytes, phdr_offset + 32)? as usize;
            if p_offset + p_filesz <= elf_bytes.len() {
                // DYNAMIC テーブルは (tag,val) の配列（8+8バイト）
                let mut off = p_offset;
                while off + 16 <= p_offset + p_filesz {
                    let d_tag = read_u64_le(elf_bytes, off)?;
                    off += 8;
                    let d_val = read_u64_le(elf_bytes, off)?;
                    off += 8;
                    match d_tag {
                        7 => dyn_rela_vaddr = d_val as usize, // DT_RELA
                        8 => dyn_relasz = d_val as usize,     // DT_RELASZ
                        9 => dyn_relaent = d_val as usize,    // DT_RELAENT
                        0 => break,                           // DT_NULL
                        _ => {}
                    }
                }
            }
        }
        if p_type != PT_LOAD {
            continue;
        } // PT_LOAD のみ処理

        context.print_hex("PT_LOAD_i=", i as u64);

        // ELF64 Program Header の正しい構造
        let p_flags = read_u32_le(elf_bytes, phdr_offset + 4)?; // ELF64では4番目の位置
        let p_offset = read_u64_le(elf_bytes, phdr_offset + 8)? as usize;
        let p_vaddr = read_u64_le(elf_bytes, phdr_offset + 16)? as usize;
        let _p_paddr = read_u64_le(elf_bytes, phdr_offset + 24)? as usize; // 使用しないが構造確認用
        let p_filesz = read_u64_le(elf_bytes, phdr_offset + 32)? as usize;
        let p_memsz = read_u64_le(elf_bytes, phdr_offset + 40)? as usize;
        let seg_vaddr = p_vaddr
            .checked_add(load_bias)
            .ok_or(Error::InvalidArgument)?;
        if p_vaddr < base_vaddr {
            base_vaddr = p_vaddr;
        }

        // 権限計算（ELF p_flags: PF_X=1, PF_W=2, PF_R=4）
        let readable = (p_flags & PF_R) != 0;
        let writable = (p_flags & PF_W) != 0;
        let executable = (p_flags & PF_X) != 0;

        // Kernel Perm: R=0x1, W=0x2, X=0x4 に対応
        let mut page_perm = PagePerm::empty();
        if readable {
            page_perm |= PagePerm::R;
        }
        if writable {
            page_perm |= PagePerm::W;
        }
        if executable {
            page_perm |= PagePerm::X;
        }
        // 実行セグメントでRが立っていない場合はRを補完（実運用上ほぼ R|X）
        if executable && !readable {
            page_perm |= PagePerm::R;
        }

        // デバッグログ
        context.print_hex("p_flags=", p_flags as u64);
        context.print_hex("page_perm=", page_perm.bits() as u64);
        if context.pid().unwrap_or(0) == 3 {
            context.print_hex("[ELFDBG] pid=3 p_vaddr=", p_vaddr as u64);
            context.print_hex("[ELFDBG] pid=3 seg_vaddr=", seg_vaddr as u64);
            context.print_hex("[ELFDBG] pid=3 p_filesz=", p_filesz as u64);
            context.print_hex("[ELFDBG] pid=3 p_memsz=", p_memsz as u64);
        }

        let pages = elf_segment_mapping(seg_vaddr, p_offset, p_memsz)?;
        let start_page = pages.start;
        let end_page = pages.end;
        let seg_page_off = seg_vaddr - start_page;
        let page_mask = PAGE_SIZE - 1;

        // ファイルデータをコピー
        // 先頭ページの未整列領域（seg_page_off）も含めてコピーし、
        // 前セグメントと重なる領域を正しいファイル内容で上書きする。
        let copy_len = p_filesz
            .checked_add(seg_page_off)
            .ok_or(Error::InvalidArgument)?;
        let src_start = if copy_len == 0 {
            p_offset
        } else {
            p_offset
                .checked_sub(seg_page_off)
                .ok_or(Error::InvalidArgument)?
        };
        let source = if copy_len == 0 {
            &[][..]
        } else {
            let end = src_start
                .checked_add(copy_len)
                .ok_or(Error::InvalidArgument)?;
            elf_bytes
                .get(src_start..end)
                .ok_or(Error::InvalidArgument)?
        };
        let interleave = matches!(context, LinuxElfLoadContextV1::StagedImage { .. })
            && target.accepts_interleaved_prefixes();
        let mut lazy = [start_page..start_page, end_page..end_page];
        if !apply_reloc
            && !writable
            && (readable || executable)
            && target.has_immutable_file(elf_bytes)
            && (linux_image_load_span(start_page, end_page)
                || (target.supports_low_immutable_initial_image()
                    && abi::rootfs::low_initial_image_span(start_page as u64, end_page as u64)))
        {
            let wanted = immutable_file_page_runs(start_page..end_page, source.len(), entry_addr);
            for (slot, run) in lazy.iter_mut().zip(wanted) {
                if run.is_empty() {
                    continue;
                }
                // Some valid ELFs have overlapping PT_LOAD pages. A later
                // short write must preserve the other mapping's original bytes.
                let mut overlaps = false;
                for other in 0..e_phnum {
                    let h = e_phoff + other * e_phentsize;
                    if i == other || read_u32_le(elf_bytes, h)? != PT_LOAD {
                        continue;
                    }
                    let addr = (read_u64_le(elf_bytes, h + 16)? as usize)
                        .checked_add(load_bias)
                        .ok_or(Error::InvalidArgument)?;
                    let mapped = elf_segment_mapping(
                        addr,
                        read_u64_le(elf_bytes, h + 8)? as usize,
                        read_u64_le(elf_bytes, h + 40)? as usize,
                    )?;
                    if !mapped.is_empty() && image_extents_overlap(&run, &mapped) {
                        overlaps = true;
                        break;
                    }
                }
                if !overlaps
                    && target.map_file_pages(
                        elf_bytes,
                        src_start + (run.start - start_page),
                        run.clone(),
                        page_perm,
                    )?
                {
                    *slot = run;
                }
            }
        }
        // Only the complement gets newly allocated and initialized.
        let gap = lazy[0].end.max(start_page);
        let eager = [
            start_page..lazy[0].start,
            gap..lazy[1].start.max(gap),
            lazy[1].end.max(gap)..end_page,
        ];
        for page_addr in eager
            .iter()
            .flat_map(|range| range.clone().step_by(PAGE_SIZE))
        {
            // エントリがこのセグメント内に含まれ、かつこのページがエントリページなら、確実に実行許可を付与
            let mut p = page_perm;
            if entry_addr >= seg_vaddr
                && entry_addr < (seg_vaddr + p_memsz)
                && page_addr == (entry_addr & !page_mask)
            {
                p |= PagePerm::R | PagePerm::X;
            }
            // Only the established initial-Proc adapter adds temporary W for
            // PT_LOAD. Staged targets retain the desired final permissions.
            let p = context.load_page_permissions(p);
            if let Err(err) = target.map_page(page_addr, p) {
                context.diag_hex("[ELFSEG] map_pid=", context.pid().unwrap_or(0) as u64);
                context.diag_hex("[ELFSEG] map_page=", page_addr as u64);
                context.diag_hex("[ELFSEG] map_perm=", p.bits() as u64);
                context.diag_err("[ELFSEG] map err=", err);
                return Err(err);
            }
            if interleave
                && let Some(rest) = source.get(page_addr - start_page..)
                && !rest.is_empty()
            {
                target.write(page_addr, &rest[..rest.len().min(PAGE_SIZE)])?;
            }
            pump_tick = pump_tick.wrapping_add(1);
            if (pump_tick & 0x0f) == 0 {
                context.pump();
            }
        }

        if !interleave && matches!(context, LinuxElfLoadContextV1::StagedImage { .. }) {
            if !source.is_empty() {
                target.write(start_page, source)?;
            }
        } else if !interleave {
            // Each call rechecks every destination page against the kernel's
            // live capability and backing records. Use the same bounded span
            // as native initial images instead of scanning once per page.
            let chunk_size = crate::INITIAL_IMAGE_COPY_CHUNK_BYTES;
            for span in eager {
                let source_end = span.end.min(start_page + source.len());
                if span.start >= source_end {
                    continue;
                }
                for (index, bytes) in source[span.start - start_page..source_end - start_page]
                    .chunks(chunk_size)
                    .enumerate()
                {
                    let dst_addr = span.start + index * chunk_size;
                    if let Err(err) = target.write(dst_addr, bytes) {
                        context.diag_hex("[ELFSEG] memcpy_pid=", context.pid().unwrap_or(0) as u64);
                        context.diag_hex("[ELFSEG] memcpy_dst=", dst_addr as u64);
                        context.diag_hex(
                            "[ELFSEG] memcpy_src_off=",
                            (src_start + dst_addr - start_page) as u64,
                        );
                        context.diag_hex("[ELFSEG] memcpy_size=", bytes.len() as u64);
                        context.diag_err("[ELFSEG] memcpy err=", err);
                        return Err(err);
                    }
                    context.pump();
                }
            }
        }

        // BSS セクションをゼロで初期化
        if p_memsz > p_filesz {
            if let Err(err) =
                write_linux_image_zeroes(target, seg_vaddr + p_filesz, p_memsz - p_filesz)
            {
                context.diag_hex("[ELFSEG] zero_pid=", context.pid().unwrap_or(0) as u64);
                context.diag_hex("[ELFSEG] zero_start=", (seg_vaddr + p_filesz) as u64);
                context.diag_hex("[ELFSEG] zero_len=", (p_memsz - p_filesz) as u64);
                context.diag_err("[ELFSEG] zero err=", err);
                return Err(err);
            }
        }

        if executable {
            exec_mapped = true;
        }
        if context.pid().unwrap_or(0) == 3 {
            context.print_hex("[ELFDBG] pid=3 load_copy_done i=", i as u64);
        }
    }

    // フォールバック: 実行可能PHDRが無い場合、セクションヘッダから .text/.rodata/.data/.bss を直接ロード
    if !exec_mapped {
        // 64-bit ELF section header offsets
        let e_shoff = read_u64_le(elf_bytes, 40)? as usize;
        let e_shentsize = read_u16_le(elf_bytes, 58)? as usize;
        let e_shnum = read_u16_le(elf_bytes, 60)? as usize;
        let e_shstrndx = read_u16_le(elf_bytes, 62)? as usize;

        // 取得: shstrtab
        if e_shoff == 0 || e_shentsize == 0 || e_shnum == 0 {
            return Err(Error::InvalidArgument);
        }
        let shstr_hdr_off = e_shoff + e_shstrndx * e_shentsize;
        let shstr_off = read_u64_le(elf_bytes, shstr_hdr_off + 24)? as usize; // sh_offset
        let shstr_size = read_u64_le(elf_bytes, shstr_hdr_off + 32)? as usize; // sh_size
        if shstr_off + shstr_size > elf_bytes.len() {
            return Err(Error::InvalidArgument);
        }
        let shstr = &elf_bytes[shstr_off..shstr_off + shstr_size];

        // ヘルパ: 名前解決（shstr上のNUL終端文字列）
        fn read_name(shstr: &[u8], off: usize) -> &str {
            if off >= shstr.len() {
                return "";
            }
            let mut end = off;
            while end < shstr.len() && shstr[end] != 0 {
                end += 1;
            }
            core::str::from_utf8(&shstr[off..end]).unwrap_or("")
        }

        for i in 0..e_shnum {
            let sh = e_shoff + i * e_shentsize;
            if sh + 40 > elf_bytes.len() {
                break;
            }
            let sh_name = read_u32_le(elf_bytes, sh).unwrap_or(0) as usize;
            let sh_type = read_u32_le(elf_bytes, sh + 4).unwrap_or(0);
            let sh_flags = read_u64_le(elf_bytes, sh + 8).unwrap_or(0);
            let sh_addr = read_u64_le(elf_bytes, sh + 16).unwrap_or(0) as usize;
            let sh_offset = read_u64_le(elf_bytes, sh + 24).unwrap_or(0) as usize;
            let sh_size = read_u64_le(elf_bytes, sh + 32).unwrap_or(0) as usize;

            if sh_offset + sh_size > elf_bytes.len() && sh_type != 8
            /* SHT_NOBITS */
            {
                continue;
            }
            let name = if sh_name < shstr.len() {
                read_name(shstr, sh_name)
            } else {
                ""
            };

            // セクション種別
            let is_progbits = sh_type == 1; // SHT_PROGBITS
            let is_nobits = sh_type == 8; // SHT_NOBITS
            if !is_progbits && !is_nobits {
                continue;
            }
            if sh_addr == 0 || sh_size == 0 {
                continue;
            }
            let seg_addr = sh_addr.saturating_add(load_bias);

            // 権限推定
            let mut perm = PagePerm::R;
            if name == ".text" {
                perm |= PagePerm::X;
            }
            if name == ".data" || name == ".bss" {
                perm |= PagePerm::W;
            }
            // flagsのW/Xも見る（保険）
            if (sh_flags & 0x1) != 0 {
                perm |= PagePerm::W;
            } // SHF_WRITE
            if (sh_flags & 0x4) != 0 {
                perm |= PagePerm::X;
            } // SHF_EXECINSTR

            // ページ割付とコピー/ゼロ
            let page_mask = PAGE_SIZE - 1;
            let start_page = seg_addr & !page_mask;
            let end_page = (seg_addr + sh_size + page_mask) & !page_mask;
            for page_addr in (start_page..end_page).step_by(PAGE_SIZE) {
                target.map_page(page_addr, perm)?;
                pump_tick = pump_tick.wrapping_add(1);
                if (pump_tick & 0x0f) == 0 {
                    context.pump();
                }
            }
            if is_progbits {
                // コピー
                let src = &elf_bytes[sh_offset..sh_offset + sh_size];
                let mut copied = 0usize;
                while copied < sh_size {
                    let dst_addr = seg_addr + copied;
                    let chunk =
                        core::cmp::min(PAGE_SIZE - (dst_addr & (PAGE_SIZE - 1)), sh_size - copied);
                    let mut bounce = [0u8; PAGE_SIZE];
                    let n = core::cmp::min(chunk, bounce.len());
                    bounce[..n].copy_from_slice(&src[copied..copied + n]);
                    target.write(dst_addr, &bounce[..n])?;
                    copied += n;
                    pump_tick = pump_tick.wrapping_add(1);
                    if (pump_tick & 0x0f) == 0 {
                        context.pump();
                    }
                }
            } else {
                // NOBITS はゼロ初期化
                write_linux_image_zeroes(target, seg_addr, sh_size)?;
            }
        }
    }

    // PIE relative relocations use the same B + A operation on both targets.
    // The browser does not apply native relocations.
    let relative_type = if cfg!(target_arch = "x86_64") {
        Some(8u32) // R_X86_64_RELATIVE
    } else if cfg!(target_arch = "aarch64") {
        Some(1027u32) // R_AARCH64_RELATIVE
    } else {
        None
    };
    if let Some(relative_type) = relative_type
        && apply_reloc
        && found_dynamic
        && dyn_rela_vaddr != 0
        && dyn_relasz != 0
        && dyn_relaent != 0
    {
        // vaddr -> file offset 変換ヘルパ
        let vaddr_to_file = |vaddr: usize| -> Option<usize> {
            for i in 0..e_phnum {
                let phoff = e_phoff + i * e_phentsize;
                if phoff + 56 > elf_bytes.len() {
                    break;
                }
                let p_type = read_u32_le(elf_bytes, phoff).ok()?;
                if p_type != 1 {
                    continue;
                } // PT_LOADのみ
                let p_offset = read_u64_le(elf_bytes, phoff + 8).ok()? as usize;
                let p_vaddr = read_u64_le(elf_bytes, phoff + 16).ok()? as usize;
                let p_filesz = read_u64_le(elf_bytes, phoff + 32).ok()? as usize;
                if vaddr >= p_vaddr && vaddr < p_vaddr + p_filesz {
                    return Some(p_offset + (vaddr - p_vaddr));
                }
            }
            None
        };
        if let Some(rela_off) = vaddr_to_file(dyn_rela_vaddr) {
            let count = dyn_relasz / dyn_relaent;
            for i in 0..count {
                let ent = rela_off + i * dyn_relaent;
                if ent + 24 > elf_bytes.len() {
                    break;
                }
                let r_type = read_u64_le(elf_bytes, ent + 8).unwrap_or(0) as u32;
                if r_type != relative_type {
                    continue;
                }
                let offset = read_u64_le(elf_bytes, ent).unwrap_or(0) as usize;
                let addend = read_u64_le(elf_bytes, ent + 16).unwrap_or(0);
                let value = (load_bias as u64).wrapping_add(addend);
                target.write(offset.saturating_add(load_bias), &value.to_le_bytes())?;
            }
        }
    }

    if base_vaddr == usize::MAX {
        base_vaddr = 0;
    }
    let entry = (e_entry as usize)
        .checked_add(load_bias)
        .ok_or(Error::InvalidArgument)?;
    let phdr_addr = base_vaddr
        .checked_add(load_bias)
        .and_then(|base| base.checked_add(e_phoff))
        .ok_or(Error::InvalidArgument)?;
    context.trace_bytes(b"[ioos] elf segments loaded\n");
    if context.pid().unwrap_or(0) == 3 {
        context.print_hex("[ELFDBG] pid=3 load_elf segments entry=", entry as u64);
    }
    Ok(ElfLoadInfo {
        entry,
        phdr_addr,
        phentsize: e_phentsize,
        phnum: e_phnum,
        load_bias,
        interp_path,
    })
}

fn map_linux_stack_to_target<T: LinuxElfImageTargetV1 + ?Sized>(
    target: &mut T,
    stack: LinuxStackLayout,
    context: LinuxElfLoadContextV1,
) -> Result<()> {
    let mut mapped = 0usize;
    stack
        .map_with(|page| {
            target.map_initial_stack_page(page)?;
            mapped += 1;
            if mapped.is_multiple_of(16) {
                context.pump();
            }
            Ok(())
        })
        .map_err(|(page, err)| {
            context.diag_hex("[ELFSTACK] map_pid=", context.pid().unwrap_or(0) as u64);
            context.diag_hex("[ELFSTACK] map_start=", stack.start() as u64);
            context.diag_hex("[ELFSTACK] map_end=", stack.end() as u64);
            context.diag_hex("[ELFSTACK] map_page=", page as u64);
            context.diag_hex("[ELFSTACK] map_index=", mapped as u64);
            context.diag_err("[ELFSTACK] map err=", err);
            err
        })
}
