#![allow(dead_code)]

use crate::arch::x86_64::paging::{
    SimpleFrameAllocator, UnpublishedFrameClassV1, UnpublishedPageTableRootV1,
};
use crate::serial_println;
// Verbose prints in this file go through a tracer that expands to nothing.
macro_rules! trace_elf {
    ($($arg:tt)*) => {};
}
use alloc::format;
use alloc::vec::Vec;
use core::mem::size_of;
use core::ptr::read_unaligned;
use x86_64::{
    VirtAddr,
    structures::paging::{
        Mapper, Page, PageTableFlags, Size4KiB, Translate, mapper::TranslateResult,
    },
};

/// ELFヘッダ (ELF64) の先頭固定部分
#[repr(C)]
#[derive(Copy, Clone)]
pub struct Elf64Ehdr {
    pub e_ident: [u8; 16],
    pub e_type: u16,
    pub e_machine: u16,
    pub e_version: u32,
    pub e_entry: u64,
    pub e_phoff: u64,
    pub e_shoff: u64,
    pub e_flags: u32,
    pub e_ehsize: u16,
    pub e_phentsize: u16,
    pub e_phnum: u16,
    pub e_shentsize: u16,
    pub e_shnum: u16,
    pub e_shstrndx: u16,
}

/// プログラムヘッダ (ELF64)
#[repr(C)]
#[derive(Copy, Clone)]
pub struct Elf64Phdr {
    pub p_type: u32,
    pub p_flags: u32,
    pub p_offset: u64,
    pub p_vaddr: u64,
    pub p_paddr: u64,
    pub p_filesz: u64,
    pub p_memsz: u64,
    pub p_align: u64,
}

// p_flags ビット
const PF_X: u32 = 1 << 0; // Execute
const PF_W: u32 = 1 << 1; // Write
// Read

// p_type
const PT_LOAD: u32 = 1;
const PT_DYNAMIC: u32 = 2;
const PT_GNU_RELRO: u32 = 0x6474e552; // GNU_RELRO セグメント

// 動的リンク関連の定数
const DT_NULL: u64 = 0;
const DT_RELA: u64 = 7;
const DT_RELASZ: u64 = 8;
const DT_RELAENT: u64 = 9;
const DT_RELRSZ: u64 = 35; // size of RELR table in bytes
const DT_RELR: u64 = 36; // address (VA) of RELR table
const DT_RELRENT: u64 = 37; // size of each RELR entry (usually 8)

// x86_64 relocation types (subset)
const R_X86_64_NONE: u32 = 0;
const R_X86_64_64: u32 = 1;
const R_X86_64_RELATIVE: u32 = 8;

#[repr(C)]
struct Elf64_Dyn {
    d_tag: u64,
    d_val: u64,
}

/// ELFファイルを解析し、ヘッダやPT_LOADのリストを返す
pub fn parse_elf64_headers(elf_data: &[u8]) -> Result<(Elf64Ehdr, Vec<Elf64Phdr>), &'static str> {
    // サイズチェック
    if elf_data.len() < size_of::<Elf64Ehdr>() {
        return Err("ELF data too small for header");
    }

    // ELFヘッダをバイト配列から安全に読み込む (read_unaligned)
    let ehdr = unsafe { read_unaligned(elf_data.as_ptr() as *const Elf64Ehdr) };

    trace_elf!("[DEBUG] ELF Header Info:");
    trace_elf!(
        "  phoff = 0x{:x}, phnum = {}, phentsize = {}",
        ehdr.e_phoff,
        ehdr.e_phnum,
        ehdr.e_phentsize
    );
    trace_elf!(
        "  ELF data ptr = {:p}, size = 0x{:x}",
        elf_data.as_ptr(),
        elf_data.len()
    );
    trace_elf!("  EI_DATA = 0x{:x} (1=little, 2=big)", ehdr.e_ident[5]);
    trace_elf!("  e_machine = 0x{:x}", ehdr.e_machine);

    // マジックナンバーチェック
    if &ehdr.e_ident[0..4] != b"\x7FELF" {
        return Err("Invalid ELF magic number");
    }
    // x86_64チェック (e_machine = 0x3E)
    if ehdr.e_machine != 0x3E {
        return Err("Not an x86_64 ELF");
    }

    // プログラムヘッダテーブル位置とサイズを取得
    let phoff = ehdr.e_phoff as usize;
    let phnum = ehdr.e_phnum as usize;
    let phentsize = ehdr.e_phentsize as usize;

    trace_elf!("[DEBUG] Program header details:");
    trace_elf!("  Expected size: {}", core::mem::size_of::<Elf64Phdr>());
    trace_elf!("  Actual phentsize: {}", phentsize);
    trace_elf!(
        "  Difference: {}",
        core::mem::size_of::<Elf64Phdr>() as i32 - phentsize as i32
    );

    // オーバーフローチェック
    let total_ph_size = phnum
        .checked_mul(phentsize)
        .ok_or("Program header size overflow")?;

    // 範囲チェック
    if phoff
        .checked_add(total_ph_size)
        .ok_or("Program header range overflow")?
        > elf_data.len()
    {
        return Err("Program headers out of range");
    }

    // アライメントチェックのデバッグ情報
    trace_elf!("[DEBUG] Program Headers Table:");
    trace_elf!("  Location: {:p} (offset: 0x{:x})", ph_ptr, phoff);
    trace_elf!(
        "  Alignment: required = {}, actual = 0x{:x}",
        core::mem::align_of::<Elf64Phdr>(),
        (ph_ptr as usize) % core::mem::align_of::<Elf64Phdr>()
    );

    // 1つずつ read_unaligned で読み込み Vec に格納
    let mut phdrs = Vec::with_capacity(phnum);
    for i in 0..phnum {
        let offset = phoff + i * phentsize;
        // 個々のヘッダがファイル範囲内か確認
        if offset + size_of::<Elf64Phdr>() > elf_data.len() {
            return Err("Program header out of range (broken ELF)");
        }

        trace_elf!("\n[DEBUG] Reading program header {}", i);
        trace_elf!("  Offset in file: 0x{:x}", offset);

        // バイト配列にコピーしてから安全に構造体に変換
        let mut phdr_bytes = [0u8; size_of::<Elf64Phdr>()];
        let len = core::cmp::min(phentsize, size_of::<Elf64Phdr>());
        phdr_bytes[..len].copy_from_slice(&elf_data[offset..offset + len]);

        // ローカル配列から安全に構造体に変換（transmute_copyを使用）
        let phdr: Elf64Phdr = unsafe { core::mem::transmute_copy(&phdr_bytes) };

        // デバッグ出力
        trace_elf!("  Raw header bytes:");
        for (_j, chunk) in phdr_bytes.chunks(16).enumerate() {
            let _hex = chunk
                .iter()
                .map(|b| format!("{:02x}", b))
                .collect::<Vec<_>>()
                .join(" ");
            trace_elf!("    {:04x}: {}", j * 16, hex);
        }

        trace_elf!(
            "  [{}] type=0x{:x}, flags=0x{:x}, align=0x{:x}",
            i,
            phdr.p_type,
            phdr.p_flags,
            phdr.p_align
        );
        phdrs.push(phdr);
    }

    // Vec<Elf64Phdr>として直接返す
    Ok((ehdr, phdrs))
}

/// RELROセグメントの情報を保持する構造体
#[derive(Debug, Clone, Copy)]
struct RelroInfo {
    start: u64,
    size: u64,
}

/// ELFをロードし、エントリーポイントの仮想アドレスを返す。
///
/// - `elf_data`: ELFファイルの実体 (バイナリ)
/// - `base_virt_addr`: ロードする仮想アドレスの「オフセット」を適宜指定
/// - `physical_memory_offset`: カーネルの物理メモリオフセット
///
/// 戻り値: エントリポイント(VirtAddr)
pub unsafe fn load_elf(
    elf_data: &[u8],
    base_virt_addr: u64,
    physical_memory_offset: VirtAddr,
    mutation_authority: &crate::arch::x86_64::paging::PageTableMutationAuthorityV1,
    mapper_root: u64,
    mapper: &mut (impl Mapper<Size4KiB> + Translate),
    unpublished_root: &mut UnpublishedPageTableRootV1,
    frame_allocator: &mut SimpleFrameAllocator,
) -> Result<VirtAddr, &'static str> {
    unsafe {
        // 以降は入力スライスを直接参照（大きなヒープ確保を避ける）
        let kernel_buffer: &[u8] = elf_data;
        let (ehdr, phdrs) = parse_elf64_headers(kernel_buffer)?;

        // ELFファイルタイプの確認を追加
        trace_elf!("\n[DEBUG] ELF file type: 0x{:x}", ehdr.e_type);

        // PT_LOADセグメントの詳細をログ出力

        // エントリーポイントの計算
        let entry_point = ehdr.e_entry.wrapping_add(base_virt_addr);
        trace_elf!("\n[DEBUG] Entry point details:");
        trace_elf!("  Original: 0x{:x}", ehdr.e_entry);
        trace_elf!("  Base addr: 0x{:x}", base_virt_addr);
        trace_elf!("  Final: 0x{:x}", entry_point);

        // エントリーポイントを含むセグメントを探す

        // エントリーポイントの範囲チェック
        if entry_point >= 0xC000_0000 {
            serial_println!("[ERROR] Entry point 0x{:x} is too high", entry_point);
            return Err("Entry point out of allowed range");
        }

        // RELRO情報を保持
        let mut relro: Option<RelroInfo> = None;

        // RELROセグメントを探す
        for ph in phdrs.iter() {
            if ph.p_type == PT_GNU_RELRO {
                relro = Some(RelroInfo {
                    start: ph.p_vaddr.wrapping_add(base_virt_addr),
                    size: ph.p_memsz,
                });
                trace_elf!(
                    "[DEBUG] Found RELRO segment: start=0x{:x}, size=0x{:x}",
                    ph.p_vaddr.wrapping_add(base_virt_addr),
                    ph.p_memsz
                );
                break;
            }
        }

        // 動的セグメントの処理（unaligned 安全化: read_unaligned で読み込む）
        let mut dynamic_entries: Option<alloc::vec::Vec<Elf64_Dyn>> = None;
        for ph in phdrs.iter() {
            if ph.p_type == PT_DYNAMIC {
                let dyn_offset = ph.p_offset as usize;
                let dyn_size = ph.p_filesz as usize;
                let dyn_count = dyn_size / core::mem::size_of::<Elf64_Dyn>();

                // 範囲チェック（必要分がファイル内に収まっていること）
                if dyn_offset.checked_add(dyn_size).unwrap_or(usize::MAX) > kernel_buffer.len() {
                    serial_println!("[ERROR] Dynamic section extends beyond file bounds");
                    return Err("Dynamic section out of bounds");
                }

                // read_unaligned で 1 エントリずつ安全に読み込む
                let mut vec = alloc::vec::Vec::with_capacity(dyn_count);
                let mut off = dyn_offset;
                for _ in 0..dyn_count {
                    let p = kernel_buffer.as_ptr().add(off) as *const Elf64_Dyn;
                    let ent = core::ptr::read_unaligned(p);
                    vec.push(ent);
                    off += core::mem::size_of::<Elf64_Dyn>();
                }
                dynamic_entries = Some(vec);
                break;
            }
        }

        // PT_LOAD セグメントについてロード
        for (i, ph) in phdrs.iter().enumerate() {
            if ph.p_type != PT_LOAD {
                continue;
            }

            // ファイル範囲チェック
            if ph.p_offset as usize + ph.p_filesz as usize > kernel_buffer.len() {
                serial_println!(
                    "[ERROR] Segment {} data out of ELF file range: offset=0x{:x}, size=0x{:x}, file_size=0x{:x}",
                    i,
                    ph.p_offset,
                    ph.p_filesz,
                    kernel_buffer.len()
                );
                return Err("Segment data out of ELF file range");
            }

            // アライメントは最低でも4KiBにする
            let _segment_align = core::cmp::max(ph.p_align, 0x1000);

            // セグメントの仮想アドレス範囲を計算
            let seg_vaddr = ph.p_vaddr.wrapping_add(base_virt_addr);
            let start_page = VirtAddr::new_truncate(seg_vaddr).align_down(Page::<Size4KiB>::SIZE);
            let end_page =
                VirtAddr::new_truncate(seg_vaddr + ph.p_memsz).align_up(Page::<Size4KiB>::SIZE);

            trace_elf!("[DEBUG] Segment {} mapping details:", i);
            trace_elf!(
                "  Virtual range: 0x{:x}..0x{:x} (size: 0x{:x})",
                start_page.as_u64(),
                end_page.as_u64(),
                end_page.as_u64() - start_page.as_u64()
            );
            trace_elf!(
                "  Segment vaddr: 0x{:x}, offset: 0x{:x}",
                seg_vaddr,
                ph.p_offset
            );
            trace_elf!(
                "  File size: 0x{:x}, Memory size: 0x{:x}",
                ph.p_filesz,
                ph.p_memsz
            );

            // ページフラグの設定
            let mut page_flags = PageTableFlags::PRESENT | PageTableFlags::USER_ACCESSIBLE;

            // RELROセグメント内なら一時的に書き込み可能に
            let virt_addr = ph.p_vaddr.wrapping_add(base_virt_addr);
            if let Some(relro_info) = relro {
                if virt_addr >= relro_info.start
                    && virt_addr < relro_info.start.wrapping_add(relro_info.size)
                {
                    page_flags |= PageTableFlags::WRITABLE;
                    trace_elf!("  RELRO segment: temporarily RW at 0x{:x}", virt_addr);
                }
            }

            // 通常のフラグ設定
            if ph.p_flags & PF_W != 0 {
                page_flags |= PageTableFlags::WRITABLE;
            }
            if ph.p_flags & PF_X == 0 {
                page_flags |= PageTableFlags::NO_EXECUTE;
            }

            trace_elf!(
                "  Page flags: {:?} (PF_X={}, PF_W={}, PF_R={})",
                page_flags,
                (ph.p_flags & PF_X) != 0,
                (ph.p_flags & PF_W) != 0,
                (ph.p_flags & PF_R) != 0
            );

            for page in Page::range_inclusive(
                Page::containing_address(start_page),
                Page::containing_address(end_page - 1u64),
            ) {
                // 必ず新規フレームを割り当て、既存マッピングがあっても強制上書き
                let (frame, _receipt) = unpublished_root
                    .map_construction_data_page_v1(
                        frame_allocator,
                        UnpublishedFrameClassV1::UserData,
                        mutation_authority,
                        mapper_root,
                        page,
                        page_flags,
                        mapper,
                    )
                    .map_err(|error| {
                        serial_println!(
                            "[ELF] initial segment {} page {:#x} mapping failed: {:?}",
                            i,
                            page.start_address().as_u64(),
                            error
                        );
                        "Failed to map page"
                    })?;

                let page_addr = page.start_address().as_u64();

                // このページ内でのセグメントの開始位置を計算
                let segment_offset_in_page = if page_addr < seg_vaddr {
                    seg_vaddr - page_addr
                } else {
                    0
                };

                // ファイル内の対応する位置を計算
                let file_offset = if page_addr >= seg_vaddr {
                    ph.p_offset + (page_addr - seg_vaddr)
                } else {
                    ph.p_offset
                };

                // このページ内でコピーすべきファイルデータのサイズを計算
                let page_end = page_addr + Page::<Size4KiB>::SIZE;
                let segment_end = seg_vaddr + ph.p_filesz;
                let copy_end = core::cmp::min(page_end, segment_end);
                let bytes_to_copy = if page_addr >= copy_end {
                    0
                } else {
                    (copy_end - core::cmp::max(page_addr, seg_vaddr)) as usize
                };

                trace_elf!(
                    "  Copying data: page=0x{:x}, segment_offset=0x{:x}, file_offset=0x{:x}, size={} bytes",
                    page_addr,
                    segment_offset_in_page,
                    file_offset,
                    bytes_to_copy
                );

                // コピー前のkernel_bufferの内容を確認（境界チェック付き）

                // 新規フレームを完全にゼロクリア（.bss対策）
                let dst_virt = crate::arch::x86_64::paging::phys_to_virt(
                    physical_memory_offset,
                    frame.start_address().as_u64(),
                )
                .as_mut_ptr::<u8>();
                core::ptr::write_bytes(dst_virt, 0, Page::<Size4KiB>::SIZE as usize);

                // ページ内オフセットを考慮してファイルデータをコピー
                if bytes_to_copy > 0 && file_offset < kernel_buffer.len() as u64 {
                    let src_ptr = kernel_buffer.as_ptr().add(file_offset as usize);
                    let dst_ptr = dst_virt.add(segment_offset_in_page as usize);

                    core::ptr::copy_nonoverlapping(src_ptr, dst_ptr, bytes_to_copy);
                }

                // コピー直後の物理フレーム全体をダンプ（重いので trace-elf 時のみ）

                // デバッグ: コピー後の物理フレーム内容をダンプ（trace-elf 時のみ）

                // ページ全体をゼロクリア済みなので、追加のゼロ埋めは不要
            }

            trace_elf!(
                "[DEBUG] Finished loading segment {}: mapped {} pages",
                i,
                end_page.as_u64().saturating_sub(start_page.as_u64()) / 4096 + 1
            );
        }

        // RELRO領域を読み取り専用に変更
        if let Some(relro_info) = relro {
            trace_elf!(
                "[DEBUG] Protecting RELRO segment: 0x{:x}-0x{:x}",
                relro_info.start,
                relro_info.start.wrapping_add(relro_info.size)
            );

            let start_page = Page::containing_address(VirtAddr::new_truncate(relro_info.start));
            let end_page = Page::containing_address(VirtAddr::new_truncate(
                relro_info.start.wrapping_add(relro_info.size - 1),
            ));

            let mut _pages_protected = 0;
            for page in Page::range_inclusive(start_page, end_page) {
                if let Ok(_frame) = mapper.translate_page(page) {
                    let new_flags = PageTableFlags::PRESENT
                        | PageTableFlags::USER_ACCESSIBLE
                        | PageTableFlags::NO_EXECUTE;
                    let receipt = crate::arch::x86_64::paging::update_leaf_flags_guarded(
                        mutation_authority,
                        page.start_address(),
                        new_flags,
                        physical_memory_offset,
                    )
                    .ok_or("Failed to update RELRO page flags")?;
                    if receipt.root() != mapper_root
                        || receipt.page_count() != 1
                        || receipt.first_sequence() == 0
                        || receipt.first_sequence() != receipt.last_sequence()
                    {
                        return Err("Invalid RELRO TLB shootdown receipt");
                    }
                    _pages_protected += 1;
                }
            }
            trace_elf!("  Protected {} pages", _pages_protected);
        }

        // 動的セクションの処理
        if let Some(dynamic) = dynamic_entries.as_ref() {
            trace_elf!("\n[DEBUG] Memory content before relocation:");

            // リロケーション処理
            let mut rela_offset = 0;
            let mut rela_size = 0;
            let mut rela_ent = 0;
            let mut relr_offset = 0;
            let mut relr_size = 0;
            let mut relr_ent = 0;

            // 動的セクションから再配置情報を取得
            for dyn_entry in dynamic.iter() {
                match dyn_entry.d_tag {
                    DT_RELA => rela_offset = dyn_entry.d_val,
                    DT_RELASZ => rela_size = dyn_entry.d_val,
                    DT_RELAENT => rela_ent = dyn_entry.d_val,
                    DT_RELR => relr_offset = dyn_entry.d_val,
                    DT_RELRSZ => relr_size = dyn_entry.d_val,
                    DT_RELRENT => relr_ent = dyn_entry.d_val,
                    DT_NULL => break,
                    _ => continue,
                }
            }

            // 再配置エントリを処理
            if rela_offset != 0 && rela_size != 0 && rela_ent != 0 {
                let rela_count = rela_size / rela_ent;

                // DT_RELA は "仮想アドレス" を指す（PIE/ET_DYN）。ベース加算してから仮想→物理で読む
                let rela_va = base_virt_addr.wrapping_add(rela_offset);

                // 小さなユーティリティ: ユーザ像の任意VAからu8/u64/i64を読む
                let read_u8_at = |va: u64| -> Result<u8, &'static str> {
                    match mapper.translate(VirtAddr::new_truncate(va)) {
                        TranslateResult::Mapped { frame, offset, .. } => {
                            let phys = frame.start_address().as_u64().wrapping_add(offset);
                            let kptr = crate::arch::x86_64::paging::phys_to_virt(
                                physical_memory_offset,
                                phys,
                            )
                            .as_ptr::<u8>();
                            Ok(*kptr)
                        }
                        _ => Err("Relocation table address unmapped"),
                    }
                };
                let read_u64_at = |va: u64| -> Result<u64, &'static str> {
                    let mut v: u64 = 0;
                    for i in 0..8u64 {
                        let b = read_u8_at(va.wrapping_add(i))? as u64;
                        v |= b << (8 * i);
                    }
                    Ok(v)
                };
                let read_i64_at =
                    |va: u64| -> Result<i64, &'static str> { Ok(read_u64_at(va)? as i64) };

                trace_elf!("[DEBUG] Processing {} relocation entries", rela_count);

                for i in 0..rela_count {
                    let ent_va = rela_va.wrapping_add((i * rela_ent) as u64);

                    let r_offset = read_u64_at(ent_va)?;
                    let r_info = read_u64_at(ent_va.wrapping_add(8))?;
                    let r_addend = read_i64_at(ent_va.wrapping_add(16))?;

                    let target_virt = r_offset.wrapping_add(base_virt_addr);
                    let r_type = (r_info & 0xFFFF_FFFF) as u32;
                    let addend = r_addend as i64;

                    // まず仮想→物理を解決し、カーネルの直接マップで書き込む
                    match mapper.translate(VirtAddr::new_truncate(target_virt)) {
                        TranslateResult::Mapped { frame, offset, .. } => {
                            let phys = frame.start_address().as_u64().wrapping_add(offset);
                            let kptr = crate::arch::x86_64::paging::phys_to_virt(
                                physical_memory_offset,
                                phys,
                            )
                            .as_mut_ptr::<u8>();
                            let target_ptr = kptr as *mut u64;

                            match r_type {
                                R_X86_64_RELATIVE => {
                                    // S + A （S はベース仮想アドレス）
                                    let value = (base_virt_addr as i64).wrapping_add(addend) as u64;
                                    *target_ptr = value;
                                }
                                R_X86_64_64 => {
                                    serial_println!(
                                        "[ERROR] Unsupported relocation type R_X86_64_64 at 0x{:x}",
                                        target_virt
                                    );
                                    return Err("Unsupported relocation type (R_X86_64_64)");
                                }
                                R_X86_64_NONE => {}
                                other => {
                                    serial_println!(
                                        "[ERROR] Unsupported relocation type {} at 0x{:x}",
                                        other,
                                        target_virt
                                    );
                                    return Err("Unsupported relocation type");
                                }
                            }
                        }
                        _ => {
                            serial_println!(
                                "[ERROR] Failed to translate relocation target virt=0x{:x}",
                                target_virt
                            );
                            return Err("Relocation target unmapped");
                        }
                    }
                }
            }

            // === DT_RELR (packed relative relocations) ===
            if relr_offset != 0 && relr_size != 0 {
                let relr_va = base_virt_addr.wrapping_add(relr_offset);
                let _relr_count = if relr_ent != 0 {
                    relr_size / relr_ent
                } else {
                    relr_size / 8
                };

                trace_elf!(
                    "[DEBUG] Processing RELR entries: count={}, size=0x{:x}",
                    _relr_count,
                    relr_size
                );

                // ヘルパ: 表からu64を読む
                let read_u64_at = |va: u64| -> Result<u64, &'static str> {
                    match mapper.translate(VirtAddr::new_truncate(va)) {
                        TranslateResult::Mapped { frame, offset, .. } => {
                            let phys = frame.start_address().as_u64().wrapping_add(offset);
                            let p = crate::arch::x86_64::paging::phys_to_virt(
                                physical_memory_offset,
                                phys,
                            )
                            .as_ptr::<u64>();
                            Ok(core::ptr::read_unaligned(p))
                        }
                        _ => Err("RELR table unmapped"),
                    }
                };

                // ヘルパ: 任意VA上のu64を読み書き
                let read_ptr_u64 = |va: u64| -> Result<u64, &'static str> {
                    match mapper.translate(VirtAddr::new_truncate(va)) {
                        TranslateResult::Mapped { frame, offset, .. } => {
                            let phys = frame.start_address().as_u64().wrapping_add(offset);
                            let p = crate::arch::x86_64::paging::phys_to_virt(
                                physical_memory_offset,
                                phys,
                            )
                            .as_ptr::<u64>();
                            Ok(core::ptr::read_unaligned(p))
                        }
                        _ => Err("RELR target unmapped"),
                    }
                };
                let write_ptr_u64 = |va: u64, value: u64| -> Result<(), &'static str> {
                    match mapper.translate(VirtAddr::new_truncate(va)) {
                        TranslateResult::Mapped { frame, offset, .. } => {
                            let phys = frame.start_address().as_u64().wrapping_add(offset);
                            let p = crate::arch::x86_64::paging::phys_to_virt(
                                physical_memory_offset,
                                phys,
                            )
                            .as_mut_ptr::<u64>();
                            core::ptr::write_unaligned(p, value);
                            Ok(())
                        }
                        _ => Err("RELR target unmapped"),
                    }
                };

                let mut cursor = relr_va;
                let end = relr_va.wrapping_add(relr_size);
                let mut current = 0u64; // 次のbitmap適用の開始アドレス（VA）

                while cursor < end {
                    let entry = read_u64_at(cursor)?;
                    cursor = cursor.wrapping_add(8);

                    if (entry & 1) == 0 {
                        // 直接アドレス
                        let addr = base_virt_addr.wrapping_add(entry);
                        let old = read_ptr_u64(addr)?;
                        let new = old.wrapping_add(base_virt_addr);
                        write_ptr_u64(addr, new)?;
                        current = addr.wrapping_add(8);
                    } else {
                        // ビットマップ
                        let mut bits = entry >> 1; // 下位1bitを除去
                        let mut addr = current;
                        let mut idx = 0u32;
                        while bits != 0 {
                            if (bits & 1) != 0 {
                                let old = read_ptr_u64(addr)?;
                                let new = old.wrapping_add(base_virt_addr);
                                write_ptr_u64(addr, new)?;
                            }
                            bits >>= 1;
                            addr = addr.wrapping_add(8);
                            idx = idx.wrapping_add(1);
                        }
                        current = addr;
                    }
                }
            }

            trace_elf!("\n[DEBUG] Memory content after relocation:");
        }

        // 以前の暫定措置（カーネルヒープ領域のポインタ値を 0 に潰す）は
        // 正常な関数ポインタや vtable まで破壊する可能性があるため停止。
        // 必要になった場合のみ feature で有効化する。

        // すべての PT_LOAD セグメントを処理してから、最後にエントリポイントを返す

        // 危険なフレーム共有の検出（親の0x400000と子の0x400000が同一物理かのチェック）
        #[cfg(debug_assertions)]
        {
            use x86_64::registers::control::Cr3;
            let (current_cr3, _) = Cr3::read();

            // 親のCR3（現在のCR3）で0x400000を翻訳
            let parent_pml4 = crate::arch::x86_64::paging::phys_to_virt(
                physical_memory_offset,
                current_cr3.start_address().as_u64(),
            )
            .as_ptr::<x86_64::structures::paging::PageTable>();
            let parent_mapper = x86_64::structures::paging::OffsetPageTable::new(
                &mut *(parent_pml4 as *mut _),
                physical_memory_offset,
            );

            if let Ok(parent_frame) = parent_mapper.translate_page(
                Page::<Size4KiB>::containing_address(VirtAddr::new_truncate(0x400000)),
            ) {
                if let Ok(child_frame) = mapper.translate_page(
                    Page::<Size4KiB>::containing_address(VirtAddr::new_truncate(0x400000)),
                ) {
                    // 注意: 現状のロード経路では同一のCR3（同一PML4）にロードしているため、
                    // ここで親と子が一致することは自然に起こりうる。アドレス空間分離が導入されるまでは
                    // パニックせず警告に留める（将来: 子 PML4 が別の場合のみエラーとする）。
                    if parent_frame.start_address() == child_frame.start_address() {
                        serial_println!(
                            "[WARN] text@0x400000 is aliased with parent (same CR3). parent=0x{:x} child=0x{:x}",
                            parent_frame.start_address().as_u64(),
                            child_frame.start_address().as_u64()
                        );
                    } else {
                        serial_println!(
                            "[GUARD] Frame separation verified: parent=0x{:x} child=0x{:x}",
                            parent_frame.start_address().as_u64(),
                            child_frame.start_address().as_u64()
                        );
                    }
                }
            }
        }

        Ok(VirtAddr::new_truncate(entry_point))
    }
}
