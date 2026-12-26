use super::*;
use core::cell::Cell;

const OPT: usize = 0x80 + 24;
const TEXT: usize = OPT + 240;
const DATA: usize = TEXT + 40;
const IMPORT: usize = OPT + 120;
const DELAY: usize = OPT + 112 + 13 * 8;
const RAW: usize = 0x400;
const RVA: u32 = 0x2000;

struct Source {
    buf: Vec<u8>,
    bytes: Cell<usize>,
}

impl Snapshot for Source {
    fn byte_len(&self) -> u64 {
        self.buf.len() as u64
    }
    fn read_exact_at(&self, offset: u64, out: &mut [u8]) -> Result<(), Error> {
        let bytes = self
            .buf
            .get(offset as usize..)
            .and_then(|b| b.get(..out.len()))
            .ok_or(Error::Read)?;
        out.copy_from_slice(bytes);
        self.bytes.set(self.bytes.get() + out.len());
        Ok(())
    }
}

fn put(bytes: &mut [u8], at: usize, n: u32) {
    bytes[at..at + 4].copy_from_slice(&n.to_le_bytes());
}

fn fixture() -> Source {
    let mut b = vec![0; RAW + 0x2000];
    b[0..2].copy_from_slice(b"MZ");
    put(&mut b, 60, 0x80);
    put(&mut b, 0x80, 0x4550);
    put(&mut b, 0x84, 2 << 16 | 0xaa64);
    put(&mut b, 0x94, 2 << 16 | 240);
    put(&mut b, OPT, 0x20b);
    put(&mut b, OPT + 16, 0x1000);
    put(&mut b, OPT + 32, 4096);
    put(&mut b, OPT + 36, 512);
    put(&mut b, OPT + 56, 0x5000);
    put(&mut b, OPT + 60, 0x200);
    put(&mut b, OPT + 68, 2);
    put(&mut b, OPT + 108, 16);
    for (p, size, rva, raw, off, access) in [
        (TEXT, 3, 0x1000, 0x200, 0x200, READ | EXECUTE),
        (DATA, 0x2800, RVA, 0x2000, RAW as u32, READ | WRITE),
    ] {
        put(&mut b, p + 8, size);
        put(&mut b, p + 12, rva);
        put(&mut b, p + 16, raw);
        put(&mut b, p + 20, off);
        put(&mut b, p + 36, access);
    }
    b[0x200..RAW].fill(0xab);
    b[RAW + 0x1fff] = 0xcd;
    Source {
        buf: b,
        bytes: Cell::new(0),
    }
}

fn dependencies() -> Source {
    let mut s = fixture();
    let b = &mut s.buf;
    put(b, IMPORT, RVA);
    put(b, IMPORT + 4, 40);
    put(b, RAW + 12, RVA + 0x100);
    put(b, RAW + 16, RVA + 0x200); // no separate lookup table
    put(b, RAW + 0x200, RVA + 0xffc);
    b[RAW + 0xffe..RAW + 0x1004].copy_from_slice(b"Print\0");
    b[RAW + 0x100..RAW + 0x106].copy_from_slice(b"X.dll\0");
    put(b, DELAY, RVA + 0x40);
    put(b, DELAY + 4, 64);
    put(b, RAW + 0x40, 1);
    put(b, RAW + 0x44, RVA + 0x100);
    put(b, RAW + 0x4c, RVA + 0x300);
    put(b, RAW + 0x50, RVA + 0x400);
    put(b, RAW + 0x400, 42);
    put(b, RAW + 0x404, 1 << 31);
    s
}

#[test]
fn virtual_size_does_not_drive_allocation_or_read_volume() {
    let mut s = fixture();
    put(&mut s.buf, DATA + 8, 0x1800_0000);
    put(&mut s.buf, OPT + 56, 0x1800_2000);
    let image = Image::open(s, Machine::Arm64).unwrap();
    assert_eq!(image.machine(), Machine::Arm64);
    assert_eq!(image.image_size(), 0x1800_2000);
    assert_eq!(image.entry_rva(), 4096);
    assert!(image.source.bytes.get() <= 512);
    let mut page = [255; PAGE_SIZE];
    let before = image.source.bytes.get();
    image.read_page(0x1800_1000, &mut page).unwrap();
    assert_eq!(page, [0; PAGE_SIZE]);
    assert_eq!(image.source.bytes.get(), before);
    image.read_page(0x3000, &mut page).unwrap();
    assert_eq!(page[4095], 0xcd);
    assert_eq!(image.source.bytes.get(), before + PAGE_SIZE);
}

#[test]
fn page_boundaries_hide_file_padding_and_reject_holes() {
    let mut s = fixture();
    put(&mut s.buf, OPT + 56, 0x9000);
    let image = Image::open(s, Machine::Arm64).unwrap();
    let mut page = [255; PAGE_SIZE];
    image.read_page(0, &mut page).unwrap();
    assert_eq!(&page[..2], b"MZ");
    assert!(page[512..].iter().all(|b| *b == 0));
    image.read_page(4096, &mut page).unwrap();
    assert_eq!(page[..3], [0xab; 3]);
    assert!(page[3..].iter().all(|b| *b == 0));
    for rva in [1, 4097, 0x5000, 0x9000, 0xffff_f000] {
        assert_eq!(image.read_page(rva, &mut page), Err(Error::Unmapped));
    }
}

#[test]
fn machine_and_dll_roles_are_explicit() {
    assert!(matches!(
        Image::open(fixture(), Machine::Amd64),
        Err(Error::Machine)
    ));
    let mut s = fixture();
    put(&mut s.buf, 0x84, 2 << 16 | 0x8664);
    put(&mut s.buf, 0x94, 0x2002 << 16 | 240);
    put(&mut s.buf, OPT + 16, 0);
    put(&mut s.buf, OPT + 68, 3);
    let image = Image::open(s, Machine::Amd64).unwrap();
    assert!(image.is_dll());
    assert_eq!(image.subsystem(), 3);
}

#[test]
fn truncated_and_overlapping_sections_and_write_execute_are_rejected() {
    for (offset, bad) in [
        (60, u32::MAX),
        (OPT, 0x10b),
        (OPT + 16, 0x1003),
        (OPT + 16, 0),
        (OPT + 32, 0),
        (OPT + 36, 0),
        (OPT + 60, 0),
        (OPT + 108, 17),
        (DATA + 12, 0x1000),
        (DATA + 20, 0x200),
        (DATA + 20, 0xffff_fe00),
        (TEXT + 36, EXECUTE | READ | WRITE),
        (DATA + 8, u32::MAX),
        (DATA + 16, 0x2200),
        (OPT + 56, 0x4000),
        (IMPORT, 0xffff_ffff),
    ] {
        let mut s = fixture();
        put(&mut s.buf, offset, bad);
        assert!(Image::open(s, Machine::Arm64).is_err(), "{offset} {bad}");
    }
    for n in [0, 63, 140, 512, 513, RAW + 8191] {
        let mut s = fixture();
        s.buf.truncate(n);
        assert!(Image::open(s, Machine::Arm64).is_err());
    }
}

#[test]
fn named_and_ordinal_imports_are_classified_across_page_boundaries() {
    let image = Image::open(dependencies(), Machine::Arm64).unwrap();
    let mut seen = 0;
    for kind in [ImportKind::Load, ImportKind::Delay] {
        image
            .visit_imports(kind, |i| {
                assert_eq!(i.library, "X.dll");
                match i.kind {
                    ImportKind::Load => assert_eq!(i.symbol, Symbol::Name("Print")),
                    ImportKind::Delay => assert_eq!(i.symbol, Symbol::Ordinal(42)),
                }
                seen += 1;
            })
            .unwrap();
    }
    assert_eq!(seen, 2);
}

#[test]
fn fail_on_missing_terminators_invalid_ordinals_or_virtual_only_import_data() {
    for (at, value) in [
        (IMPORT + 4, 20),
        (RAW + 12, RVA + 0x1fff),
        (RAW + 12, u32::MAX),
        (RAW + 16, RVA + 0x2000),
        (RAW + 0x40, 0),
        (RAW + 0x44, 0),
        (RAW + 0x404, 0x8000_0001),
        (RAW + 0x200, u32::MAX),
        (RAW + 0x4c, u32::MAX),
    ] {
        let mut s = dependencies();
        put(&mut s.buf, at, value);
        let image = Image::open(s, Machine::Arm64).unwrap();
        assert!(
            [ImportKind::Load, ImportKind::Delay]
                .into_iter()
                .any(|kind| image.visit_imports(kind, |_| {}).is_err()),
            "{at} {value}"
        );
    }
}

#[test]
fn loading_does_not_read_delayed_thunks_or_mask_later_errors() {
    let mut s = dependencies();
    put(&mut s.buf, RAW + 0x50, 0x4000); // no initialized bytes here
    let image = Image::open(s, Machine::Arm64).unwrap();
    let mut seen = 0;
    image
        .visit_imports(ImportKind::Load, |i| {
            assert_eq!(i.symbol, Symbol::Name("Print"));
            seen += 1;
        })
        .unwrap();
    assert_eq!(seen, 1);
    assert_eq!(
        image.visit_imports(ImportKind::Delay, |_| panic!()),
        Err(Error::Imports)
    );
}
