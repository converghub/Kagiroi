//! Inspect fixed Chrome module names in an extracted Windows distribution.
//! cargo run -p windows_compat --example chrome_image -- arm64 <exe-dir> [<dll-dir>] [--summary]
//! Prints tab-separated diagnostics. No code in any of the files is executed.
use std::cell::Cell;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;
use windows_compat::pe_image::{Error, Image, ImportKind, Machine, PAGE_SIZE, Snapshot, Symbol};

struct Module {
    file: File,
    size: u64,
    bytes: Cell<u64>,
}

impl Snapshot for Module {
    fn byte_len(&self) -> u64 {
        self.size
    }
    fn read_exact_at(&self, offset: u64, out: &mut [u8]) -> Result<(), Error> {
        let mut file = &self.file;
        file.seek(SeekFrom::Start(offset))
            .and_then(|_| file.read_exact(out))
            .map_err(|_| Error::Read)?;
        self.bytes.set(self.bytes.get() + out.len() as u64);
        Ok(())
    }
}

fn main() -> io::Result<()> {
    let mut args = std::env::args_os().skip(1).collect::<Vec<_>>();
    let summary = args.last().is_some_and(|s| s == "--summary");
    if summary {
        args.pop();
    }
    if !(2..=3).contains(&args.len()) {
        return Err(io::Error::other("expected arm64|x64 EXE_DIR [DLL_DIR]"));
    }
    let machine = match args[0].to_str() {
        Some("arm64") => Machine::Arm64,
        Some("x64") => Machine::Amd64,
        _ => return Err(io::Error::other("expected arm64 or x64")),
    };
    let mut rows = Vec::new();
    for (name, dll) in [
        ("chrome.exe", false),
        ("chrome_elf.dll", true),
        ("chrome.dll", true),
    ] {
        let directory = if dll && args.len() == 3 {
            &args[2]
        } else {
            &args[1]
        };
        let file = File::open(Path::new(directory).join(name))?;
        let metadata = file.metadata()?;
        if !metadata.is_file() {
            return Err(io::Error::other("expected a regular file"));
        }
        let size = metadata.len();
        let fail = |e| io::Error::other(format!("{name}: {e:?}"));
        let image = Image::open(
            Module {
                file,
                size,
                bytes: Cell::new(0),
            },
            machine,
        )
        .map_err(fail)?;
        if image.is_dll() != dll || (!dll && image.subsystem() != 2) {
            return Err(fail(Error::Format));
        }
        let headers = image.source().bytes.get();
        if image.entry_rva() != 0 {
            let page = image.entry_rva() & !(PAGE_SIZE as u32 - 1);
            image.read_page(page, &mut [0u8; PAGE_SIZE]).map_err(fail)?;
        }
        let mut counts = [0; 2];
        let mut load_bytes = 0;
        for kind in [ImportKind::Load, ImportKind::Delay] {
            image
                .visit_imports(kind, |import| {
                    counts[usize::from(import.kind == ImportKind::Delay)] += 1;
                    if summary {
                        return;
                    }
                    let symbol = match import.symbol {
                        Symbol::Name(s) => s.to_string(),
                        Symbol::Ordinal(i) => format!("#{i}"),
                    };
                    rows.push(format!(
                        "import\t{name}\t{:?}\t{}\t{symbol}",
                        import.kind, import.library
                    ));
                })
                .map_err(fail)?;
            if kind == ImportKind::Load {
                load_bytes = image.source().bytes.get();
            }
        }
        let after = image.source().file.metadata()?;
        if after.len() != size || after.modified()? != metadata.modified()? {
            return Err(io::Error::other("module changed during read"));
        }
        if summary {
            rows.push(format!(
                "{name}  {machine:?}  {size} bytes  load {}  delay {}  read {} bytes",
                counts[0],
                counts[1],
                image.source().bytes.get()
            ));
            continue;
        }
        rows.push(format!(
            "module\t{name}\t{machine:?}\t{size}\t{}\t{headers}\t{}\t{}\t{}\t{load_bytes}",
            image.image_size(),
            image.source().bytes.get(),
            counts[0],
            counts[1]
        ));
    }
    println!("diagnostic\tbrowser_started=false\tacceptance_eligible=false\trelease_proof=false");
    for line in rows {
        println!("{line}");
    }
    Ok(())
}
