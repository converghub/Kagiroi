use object::elf;
const SYMBOLS: [&str; 3] = [
    "KAGIROI_INITIAL_IMAGE_EXPORT_ANCHOR_V1",
    "KAGIROI_EXECUTION_ADDRESS_IDENTITIES_V1",
    "KAGIROI_EXECUTION_RETIREMENT_V1",
];
pub const BASE: u64 = 0x4008_0000;
pub const PH: usize = 64;
pub const SYM: usize = 0x720;
pub const STR: usize = 0x800;
pub const SH: usize = 0xa00;

pub fn u16_at(bytes: &mut [u8], at: usize, value: u16) {
    bytes[at..at + 2].copy_from_slice(&value.to_le_bytes());
}
pub fn u32_at(bytes: &mut [u8], at: usize, value: u32) {
    bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
}
pub fn u64_at(bytes: &mut [u8], at: usize, value: u64) {
    bytes[at..at + 8].copy_from_slice(&value.to_le_bytes());
}

pub fn fixture() -> Vec<u8> {
    let mut bytes = vec![0; SH + 4 * 64];
    bytes[..7].copy_from_slice(b"\x7fELF\x02\x01\x01");
    u16_at(&mut bytes, 16, elf::ET_EXEC);
    u16_at(&mut bytes, 18, elf::EM_AARCH64);
    u32_at(&mut bytes, 20, 1);
    u64_at(&mut bytes, 32, PH as u64);
    u64_at(&mut bytes, 40, SH as u64);
    u16_at(&mut bytes, 52, 64);
    u16_at(&mut bytes, 54, 56);
    u16_at(&mut bytes, 56, 1);
    u16_at(&mut bytes, 58, 64);
    u16_at(&mut bytes, 60, 4);
    u16_at(&mut bytes, 62, 3);
    u32_at(&mut bytes, PH, elf::PT_LOAD);
    u32_at(&mut bytes, PH + 4, elf::PF_R | elf::PF_W);
    u64_at(&mut bytes, PH + 8, 0x200);
    u64_at(&mut bytes, PH + 16, BASE);
    u64_at(&mut bytes, PH + 24, BASE);
    u64_at(&mut bytes, PH + 32, 0x500);
    u64_at(&mut bytes, PH + 40, 0x600);
    u64_at(&mut bytes, PH + 48, 8);
    // Unnamed sections use index zero in the required string table.
    // Sharing that table with the symbol names is valid for this fixture.
    u32_at(&mut bytes, SH + 64 + 4, elf::SHT_PROGBITS);
    u64_at(
        &mut bytes,
        SH + 64 + 8,
        u64::from(elf::SHF_ALLOC | elf::SHF_WRITE),
    );
    u64_at(&mut bytes, SH + 64 + 16, BASE);
    u64_at(&mut bytes, SH + 64 + 24, 0x200);
    u64_at(&mut bytes, SH + 64 + 32, 0x500);
    u64_at(&mut bytes, SH + 64 + 48, 8);
    u32_at(&mut bytes, SH + 128 + 4, elf::SHT_SYMTAB);
    u64_at(&mut bytes, SH + 128 + 24, SYM as u64);
    u64_at(&mut bytes, SH + 128 + 32, 4 * 24);
    u32_at(&mut bytes, SH + 128 + 40, 3);
    u32_at(&mut bytes, SH + 128 + 44, 1);
    u64_at(&mut bytes, SH + 128 + 48, 8);
    u64_at(&mut bytes, SH + 128 + 56, 24);
    u32_at(&mut bytes, SH + 192 + 4, elf::SHT_STRTAB);
    u64_at(&mut bytes, SH + 192 + 24, STR as u64);
    let mut name_offset = 1usize;
    for (index, name) in SYMBOLS.iter().enumerate() {
        bytes[STR + name_offset..STR + name_offset + name.len()].copy_from_slice(name.as_bytes());
        let symbol = SYM + (index + 1) * 24;
        u32_at(&mut bytes, symbol, name_offset as u32);
        bytes[symbol + 4] = (elf::STB_GLOBAL << 4) | elf::STT_OBJECT;
        u16_at(&mut bytes, symbol + 6, 1);
        u64_at(&mut bytes, symbol + 8, BASE + index as u64 * 0x100);
        u64_at(&mut bytes, symbol + 16, if index == 0 { 128 } else { 256 });
        name_offset += name.len() + 1;
    }
    u64_at(&mut bytes, SH + 192 + 32, name_offset as u64);
    u64_at(&mut bytes, SH + 192 + 48, 1);
    bytes
}

pub const STOP_DATA: usize = 0x1200;
pub const STOP_SYM: usize = 0x2000;
pub const STOP_STR: usize = 0x2100;
pub const STOP_SH: usize = 0x2400;
pub const STOP_VA: u64 = BASE + 0x1000;

/// The fixture plus the initialized unified stop record. Its symbol,
/// string and section tables move past a dedicated file-backed section.
pub fn fixture_with_stop_record() -> Vec<u8> {
    use abi::stop_record as w;
    let mut bytes = fixture();
    let old_len =
        u64::from_le_bytes(bytes[SH + 192 + 32..SH + 192 + 40].try_into().unwrap()) as usize;
    let symbols = bytes[SYM..SYM + 4 * 24].to_vec();
    let strings = bytes[STR..STR + old_len].to_vec();
    let sections = bytes[SH..SH + 4 * 64].to_vec();
    bytes.resize(STOP_SH + 5 * 64, 0);
    bytes[STOP_SYM..STOP_SYM + symbols.len()].copy_from_slice(&symbols);
    bytes[STOP_STR..STOP_STR + strings.len()].copy_from_slice(&strings);
    bytes[STOP_SH..STOP_SH + sections.len()].copy_from_slice(&sections);
    u64_at(&mut bytes, 40, STOP_SH as u64);
    u16_at(&mut bytes, 60, 5);
    let name = w::SYMBOL;
    bytes[STOP_STR + old_len..STOP_STR + old_len + name.len()].copy_from_slice(name.as_bytes());
    u64_at(&mut bytes, STOP_SH + 128 + 24, STOP_SYM as u64);
    u64_at(&mut bytes, STOP_SH + 128 + 32, 5 * 24);
    u64_at(&mut bytes, STOP_SH + 192 + 24, STOP_STR as u64);
    u64_at(
        &mut bytes,
        STOP_SH + 192 + 32,
        (old_len + name.len() + 1) as u64,
    );
    let at = STOP_SYM + 4 * 24;
    u32_at(&mut bytes, at, old_len as u32);
    bytes[at + 4] = (elf::STB_GLOBAL << 4) | elf::STT_OBJECT;
    u16_at(&mut bytes, at + 6, 4);
    u64_at(&mut bytes, at + 8, STOP_VA);
    u64_at(&mut bytes, at + 16, w::BYTES as u64);
    let section = STOP_SH + 4 * 64;
    u32_at(&mut bytes, section + 4, elf::SHT_PROGBITS);
    u64_at(
        &mut bytes,
        section + 8,
        u64::from(elf::SHF_ALLOC | elf::SHF_WRITE),
    );
    u64_at(&mut bytes, section + 16, STOP_VA);
    u64_at(&mut bytes, section + 24, STOP_DATA as u64);
    u64_at(&mut bytes, section + 32, w::BYTES as u64);
    u64_at(&mut bytes, section + 48, w::ALIGN as u64);
    let span = (STOP_VA - BASE) + w::BYTES as u64;
    u64_at(&mut bytes, PH + 32, span);
    u64_at(&mut bytes, PH + 40, span);
    for (index, word) in w::initial_header(w::build_flag::FRAME_POINTERS)
        .iter()
        .enumerate()
    {
        u64_at(&mut bytes, STOP_DATA + index * 8, *word);
    }
    bytes
}
