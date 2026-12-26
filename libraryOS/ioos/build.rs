//! With the `linux-libos` feature, copy the libOS image (the `linux_libos`
//! binary, a Cargo artifact build-dependency built for aarch64-unknown-none)
//! into OUT_DIR, where `src/elf/linux_libos_image.rs` embeds it. Without the
//! feature the file is empty and nothing embeds it.
use std::path::PathBuf;

/// The configuration (`linux_libos::LibosConfigV1`) the loader writes at the
/// start of the image's data segment.
const CONFIG_BYTES: usize = 64;

/// The image's data segment holds no byte but its configuration: an exec in
/// the libOS builds the new image's data segment from zeros and the
/// configuration alone (`linux_libos/src/image/mod.rs`, `start_tables`), so
/// a static with other initial bytes would start the next image wrong.
fn check_data_segment(elf: &[u8]) -> Result<(), String> {
    if elf.len() < 64 || &elf[..4] != b"\x7fELF" {
        return Err("not an ELF".into());
    }
    let u16_at = |at: usize| u16::from_le_bytes([elf[at], elf[at + 1]]) as usize;
    let u32_at = |at: usize| u32::from_le_bytes(elf[at..at + 4].try_into().unwrap());
    let u64_at = |at: usize| u64::from_le_bytes(elf[at..at + 8].try_into().unwrap()) as usize;
    let (phoff, phnum) = (u64_at(0x20), u16_at(0x38));
    for i in 0..phnum {
        let h = phoff + i * 56;
        if u32_at(h) == 1 && u32_at(h + 4) == 6 {
            let (offset, filesz) = (u64_at(h + 8), u64_at(h + 32));
            let bytes = elf
                .get(offset..offset + filesz)
                .ok_or("data past the file")?;
            return match bytes.iter().skip(CONFIG_BYTES).position(|b| *b != 0) {
                None => Ok(()),
                Some(at) => Err(format!(
                    "the data segment has a nonzero byte at {:#x}: give the static a zero \
                     initial value and set it in `start_tables`",
                    u64_at(h + 16) + CONFIG_BYTES + at
                )),
            };
        }
    }
    Err("no data segment".into())
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    let out = PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR")).join("linux_libos.bin");
    match std::env::var_os("CARGO_BIN_FILE_LINUX_LIBOS_linux_libos") {
        Some(image) => {
            let image = PathBuf::from(image);
            println!("cargo:rerun-if-changed={}", image.display());
            let bytes = std::fs::read(&image).expect("read the linux_libos image");
            if let Err(error) = check_data_segment(&bytes) {
                panic!("linux_libos image {}: {error}", image.display());
            }
            std::fs::write(&out, &bytes).expect("copy the linux_libos image into OUT_DIR");
        }
        None => std::fs::write(&out, []).expect("write an empty linux_libos image"),
    }
}
