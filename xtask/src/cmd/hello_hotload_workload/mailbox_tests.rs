use super::mailbox_address;
use libos_common::hello_hotload::MAILBOX_UVA;
use object::{LittleEndian as Le, elf, pod};
use std::fs::File;
use std::os::unix::fs::FileExt;

// A sparse gap stands in for DisplayOS's DWARF. Both tables are beyond
// the read budget, but the headers, entries and actual data fit easily.
const SYMTAB: u64 = 128 * 1024 * 1024 + 4096;
const RODATA: u64 = 0x400000;

fn display_elf(copies: usize, width: u64, address: u64) -> File {
    type Header = elf::FileHeader64<Le>;
    type Section = elf::SectionHeader64<Le>;
    type Symbol = elf::Sym64<Le>;
    let names = b"\0.rodata\0.symtab\0.strtab\0KAGIROI_HELLO_HOTLOAD_MAILBOX_V1\0";
    let mut bytes = vec![0; size_of::<Header>() + 4 * size_of::<Section>()];
    let (hdr, rest) = pod::from_bytes_mut::<Header>(&mut bytes).unwrap();
    hdr.e_ident.magic = elf::ELFMAG;
    hdr.e_ident.class = elf::ELFCLASS64;
    hdr.e_ident.data = elf::ELFDATA2LSB;
    hdr.e_ident.version = elf::EV_CURRENT;
    hdr.e_machine.set(Le, elf::EM_AARCH64);
    hdr.e_type.set(Le, elf::ET_EXEC);
    hdr.e_version.set(Le, elf::EV_CURRENT.into());
    hdr.e_ehsize.set(Le, size_of::<Header>() as u16);
    hdr.e_shoff.set(Le, size_of::<Header>() as u64);
    hdr.e_shentsize.set(Le, size_of::<Section>() as u16);
    hdr.e_shnum.set(Le, 4);
    hdr.e_shstrndx.set(Le, 3);
    let sections = pod::slice_from_all_bytes_mut::<Section>(rest).unwrap();
    sections[1].sh_name.set(Le, 1);
    sections[1].sh_type.set(Le, elf::SHT_PROGBITS);
    sections[1].sh_flags.set(Le, elf::SHF_ALLOC.into());
    sections[1].sh_addr.set(Le, RODATA);
    sections[1].sh_offset.set(Le, 512);
    sections[1].sh_size.set(Le, 8);
    let mut symbols = vec![Symbol::default(); copies + 1];
    for sym in &mut symbols[1..] {
        sym.st_name.set(Le, 25);
        sym.set_st_info(elf::STB_GLOBAL, elf::STT_OBJECT);
        sym.st_shndx.set(Le, 1);
        sym.st_value.set(Le, address);
        sym.st_size.set(Le, width);
    }
    let table = pod::bytes_of_slice(&symbols);
    sections[2].sh_name.set(Le, 9);
    sections[2].sh_type.set(Le, elf::SHT_SYMTAB);
    sections[2].sh_offset.set(Le, SYMTAB);
    sections[2].sh_size.set(Le, table.len() as u64);
    sections[2].sh_link.set(Le, 3);
    sections[2].sh_info.set(Le, 1);
    sections[2].sh_entsize.set(Le, size_of::<Symbol>() as u64);
    sections[3].sh_name.set(Le, 17);
    sections[3].sh_type.set(Le, elf::SHT_STRTAB);
    sections[3].sh_offset.set(Le, SYMTAB + 1024);
    sections[3].sh_size.set(Le, names.len() as u64);
    let file = tempfile::tempfile().unwrap();
    file.write_all_at(&bytes, 0).unwrap();
    file.write_all_at(&MAILBOX_UVA.to_le_bytes(), 512).unwrap();
    file.write_all_at(table, SYMTAB).unwrap();
    file.write_all_at(names, SYMTAB + 1024).unwrap();
    file
}

#[test]
fn mailbox_uses_only_the_unique_in_range_word_even_after_large_debug_sections() {
    let file = display_elf(1, 8, RODATA);
    assert_eq!(mailbox_address(&file).unwrap(), MAILBOX_UVA);
    file.set_len(SYMTAB + 24).unwrap();
    assert!(mailbox_address(&file).is_err());
    assert!(mailbox_address(&display_elf(0, 8, RODATA)).is_err());
    assert!(mailbox_address(&display_elf(2, 8, RODATA)).is_err());
    assert!(mailbox_address(&display_elf(1, 4, RODATA)).is_err());
    assert!(mailbox_address(&display_elf(1, 8, RODATA + 1)).is_err());
}
