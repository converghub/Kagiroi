//! Compile the LinuxCompat name and metadata tables from a sealed boot input.
use std::{
    fs,
    io::{BufReader, Cursor, Read, Seek},
    path::Path,
};

pub fn compile_catalogs(input: Option<&Path>, out: &Path) {
    match input {
        Some(path) => {
            let file = fs::File::open(path).expect("read bound LinuxCompat boot archive");
            compile(&mut BufReader::new(file), out);
        }
        None => compile(&mut Cursor::new([]), out),
    }
}

fn compile(archive: &mut (impl Read + Seek), out: &Path) {
    let catalog = super::boot_archive::compile(archive, 0).expect("compile boot catalog");
    let (index, catalog_slots) =
        super::boot_archive::compile_index(archive, 0, &catalog).expect("compile boot index");
    fs::write(out.join("boot-archive-catalog.bin"), catalog).expect("write boot catalog");
    fs::write(out.join("boot-archive-index.bin"), index).expect("write boot index");
    fs::write(out.join("boot-archive-slots.bin"), catalog_slots).expect("write boot catalog slots");
}
