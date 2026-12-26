//! The libOS's loader core (`linux_libos::loader`, exec in the libOS, stage
//! exec-L1) and this loader build the same image from the same ELFs: the
//! same pages with the same rights and bytes, the same entry, dynamic linker
//! base and stack. The core takes the random bytes and the auxiliary values
//! this loader takes from its build (0xa5, the host's AArch64 HWCAP). Pages
//! either takes from a file by reference are compared as the file's bytes.
use super::*;
use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::vec;
use alloc::vec::Vec;
use linux_libos::loader as lc;

/// A file: its first bytes, and past them each byte its offset's low byte
/// (a large file is never held whole).
#[derive(Clone)]
struct Synthetic {
    head: Vec<u8>,
    len: u64,
}

impl Synthetic {
    fn whole(bytes: Vec<u8>) -> Self {
        let len = bytes.len() as u64;
        Self { head: bytes, len }
    }
    fn byte(&self, at: u64) -> u8 {
        assert!(at < self.len);
        self.head.get(at as usize).copied().unwrap_or(at as u8)
    }
    fn page(&self, offset: u64) -> Vec<u8> {
        (offset..offset + P).map(|at| self.byte(at)).collect()
    }
}

impl lc::File for Synthetic {
    fn len(&self) -> u64 {
        self.len
    }
    fn read(&mut self, offset: u64, out: &mut [u8]) -> core::result::Result<(), lc::Errno> {
        for (i, b) in out.iter_mut().enumerate() {
            *b = self.byte(offset + i as u64);
        }
        Ok(())
    }
}

/// The windowed reader's view of the same file, in short windows.
struct Windows {
    file: Synthetic,
    window: Vec<u8>,
}

impl windowed::VerifiedFile for Windows {
    fn len(&self) -> usize {
        self.file.len as usize
    }
    fn bytes(&mut self, offset: usize) -> Result<&[u8]> {
        let end = (offset as u64 + 333).min(self.file.len);
        if offset as u64 >= end {
            return Err(Error::IOError);
        }
        self.window = (offset as u64..end).map(|at| self.file.byte(at)).collect();
        Ok(&self.window)
    }
    fn public_source(&self) -> Option<PublicFileSourceV1> {
        Some(PublicFileSourceV1 {
            archive_member: 7,
            len: self.file.len,
            digest: [1; 32],
        })
    }
}

/// A page's bytes: its own, or a page of the executable (0) or of its
/// dynamic linker (1) at a file offset.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Content {
    Own(Box<[u8]>),
    File(u8, u64),
}

/// An image: each page's rights and bytes.
#[derive(Default)]
struct Pages {
    pages: BTreeMap<u64, (u32, Content)>,
    files: Vec<Synthetic>,
}

impl Pages {
    fn map(&mut self, page: u64, perm: u32) {
        let entry = self
            .pages
            .entry(page)
            .or_insert_with(|| (0, Content::Own(vec![0; PAGE_SIZE].into())));
        entry.0 |= perm;
    }
    fn own(&mut self, page: u64) -> Option<&mut [u8]> {
        let files = &self.files;
        let entry = self.pages.get_mut(&page)?;
        if let Content::File(which, offset) = entry.1 {
            entry.1 = Content::Own(files[which as usize].page(offset).into());
        }
        match &mut entry.1 {
            Content::Own(bytes) => Some(bytes),
            Content::File(..) => None,
        }
    }
    fn write(&mut self, address: u64, bytes: &[u8]) -> bool {
        for (i, b) in bytes.iter().enumerate() {
            let at = address + i as u64;
            let Some(page) = self.own(at & !(P - 1)) else {
                return false;
            };
            page[(at & (P - 1)) as usize] = *b;
        }
        true
    }
    fn bytes(&self, page: u64) -> Vec<u8> {
        match &self.pages[&page].1 {
            Content::Own(bytes) => bytes.to_vec(),
            Content::File(which, offset) => self.files[*which as usize].page(*offset),
        }
    }
    /// The same pages, rights and bytes (a page both take by reference at
    /// the same offset is not read).
    fn assert_same(&self, other: &Pages) {
        assert_eq!(
            self.pages.keys().collect::<Vec<_>>(),
            other.pages.keys().collect::<Vec<_>>()
        );
        for (page, (perm, content)) in &self.pages {
            let (other_perm, other_content) = &other.pages[page];
            assert_eq!(perm, other_perm, "rights of {page:#x}");
            if content != other_content {
                assert!(
                    self.bytes(*page) == other.bytes(*page),
                    "bytes of {page:#x}"
                );
            }
        }
    }
    fn by_reference(&self) -> usize {
        self.pages
            .values()
            .filter(|(_, c)| matches!(c, Content::File(..)))
            .count()
    }
}

/// This loader's target.
struct Recorded {
    image: Pages,
    /// Public spans of the executable are taken by name.
    spans: bool,
}

impl LinuxElfImageTargetV1 for Recorded {
    fn map_page(&mut self, va: usize, permissions: PagePerm) -> Result<()> {
        self.image.map(va as u64, permissions.bits());
        Ok(())
    }
    fn write(&mut self, va: usize, bytes: &[u8]) -> Result<()> {
        if self.image.write(va as u64, bytes) {
            Ok(())
        } else {
            Err(Error::PermissionDenied)
        }
    }
    fn map_public_file_pages(
        &mut self,
        _file: PublicFileSourceV1,
        offset: usize,
        destination: core::ops::Range<usize>,
        permissions: PagePerm,
    ) -> Result<bool> {
        if !self.spans {
            return Ok(false);
        }
        for page in destination.clone().step_by(PAGE_SIZE) {
            let at = (offset + page - destination.start) as u64;
            self.image
                .pages
                .insert(page as u64, (permissions.bits(), Content::File(0, at)));
        }
        Ok(true)
    }
}

/// The core's target.
struct CoreImage {
    image: Pages,
    spans: bool,
}

impl lc::Image for CoreImage {
    fn map(&mut self, page: u64, perm: u32) -> core::result::Result<(), lc::Errno> {
        self.image.map(page, perm);
        Ok(())
    }
    fn write(&mut self, address: u64, bytes: &[u8]) -> core::result::Result<(), lc::Errno> {
        if self.image.write(address, bytes) {
            Ok(())
        } else {
            Err(lc::EFAULT)
        }
    }
    fn map_file(
        &mut self,
        which: lc::Which,
        offset: u64,
        pages: core::ops::Range<u64>,
        perm: u32,
    ) -> core::result::Result<bool, lc::Errno> {
        if !self.spans {
            return Ok(false);
        }
        assert!(perm == lc::PERM_R || perm == lc::PERM_R | lc::PERM_X);
        let id = u8::from(which == lc::Which::Interp);
        let mut page = pages.start;
        while page < pages.end {
            let at = offset + page - pages.start;
            assert!(at + P <= self.image.files[id as usize].len);
            self.image.pages.insert(page, (perm, Content::File(id, at)));
            page += P;
        }
        Ok(true)
    }
}

/// An ELF64 AArch64 file with these program headers
/// (type, flags, offset, vaddr, filesz, memsz) at 64 and `len` bytes.
fn elf(
    kind: u16,
    entry: u64,
    headers: &[(u32, u32, u64, u64, u64, u64)],
    len: usize,
    seed: u8,
) -> Vec<u8> {
    let mut b: Vec<u8> = (0..len)
        .map(|i| (i as u8).wrapping_mul(13).wrapping_add(seed))
        .collect();
    b[..64].fill(0);
    b[..6].copy_from_slice(b"\x7fELF\x02\x01");
    b[6] = 1;
    b[16..18].copy_from_slice(&kind.to_le_bytes());
    b[18..20].copy_from_slice(&183u16.to_le_bytes());
    b[24..32].copy_from_slice(&entry.to_le_bytes());
    b[32..40].copy_from_slice(&64u64.to_le_bytes());
    b[54..56].copy_from_slice(&56u16.to_le_bytes());
    b[56..58].copy_from_slice(&(headers.len() as u16).to_le_bytes());
    for (i, (t, f, off, va, fs, ms)) in headers.iter().enumerate() {
        let h = 64 + i * 56;
        b[h..h + 56].fill(0);
        b[h..h + 4].copy_from_slice(&t.to_le_bytes());
        b[h + 4..h + 8].copy_from_slice(&f.to_le_bytes());
        b[h + 8..h + 16].copy_from_slice(&off.to_le_bytes());
        b[h + 16..h + 24].copy_from_slice(&va.to_le_bytes());
        b[h + 32..h + 40].copy_from_slice(&fs.to_le_bytes());
        b[h + 40..h + 48].copy_from_slice(&ms.to_le_bytes());
    }
    b
}

const P: u64 = PAGE_SIZE as u64;
const INTERP: &str = "/lib/ld-linux-aarch64.so.1";

/// A position-independent executable shaped as the distribution's: its
/// dynamic linker's name, text (R X) from the start, and data (R W) 64 KiB
/// on, starting inside a page, with bss.
fn main_elf() -> Vec<u8> {
    let headers = [
        (
            PT_INTERP,
            PF_R,
            0x200,
            0x200,
            INTERP.len() as u64 + 1,
            INTERP.len() as u64 + 1,
        ),
        (PT_LOAD, PF_R | PF_X, 0, 0, 3 * P + 100, 3 * P + 100),
        (
            PT_LOAD,
            PF_R | PF_W,
            4 * P + 0x8a0,
            0x10000 + 4 * P + 0x8a0,
            0x300,
            0x2400,
        ),
    ];
    let mut b = elf(ET_DYN, 0x1040, &headers, 5 * P as usize + 7, 0x31);
    b[0x200..0x200 + INTERP.len()].copy_from_slice(INTERP.as_bytes());
    b[0x200 + INTERP.len()] = 0;
    b
}

fn interp_elf() -> Vec<u8> {
    elf(
        ET_DYN,
        0x80,
        &[
            (PT_LOAD, PF_R | PF_X, 0, 0, 2 * P + 9, 2 * P + 9),
            (
                PT_LOAD,
                PF_R | PF_W,
                2 * P + 9,
                0x10000 + 2 * P + 9,
                0x80,
                0x1000,
            ),
        ],
        3 * P as usize,
        0x77,
    )
}

const ARGV: [&str; 3] = ["app", "--type=utility", "x"];
const ENV: [&str; 2] = ["HOME=/root", "LANG=C"];
const EXECFN: &str = "/usr/lib/chromium/chromium";
const IDS: abi::linux_forward::LinuxAuxIdsV1 = abi::linux_forward::LinuxAuxIdsV1 {
    uid: 1000,
    euid: 1000,
    gid: 1001,
    egid: 1001,
};

fn stack_layout() -> LinuxStackLayout {
    LinuxStackLayout::for_target(0x7fff_eff0, abi::image_replacement::INITIAL_STACK_PAGES_V1)
        .unwrap()
}

/// The core's image of `main` (and its dynamic linker); its receipt.
fn core_image(main: &Synthetic, interp: Option<&Synthetic>, spans: bool) -> (Pages, lc::Receipt) {
    let stack = lc::Stack::new(
        lc::STACK_TOP,
        abi::image_replacement::INITIAL_STACK_PAGES_V1 as u64,
    )
    .unwrap();
    let mut main_file = main.clone();
    let mut main_elf = lc::Elf::new();
    main_elf.read(&mut main_file).unwrap();
    let mut interp_file = interp.cloned();
    let interp_elf = interp_file.as_mut().map(|file| {
        let mut elf = lc::Elf::new();
        elf.read(file).unwrap();
        elf
    });
    let args = lc::Args {
        argv: &ARGV[..],
        envp: &ENV[..],
        execfn: EXECFN.as_bytes(),
        aux: lc::Aux {
            uid: IDS.uid,
            euid: IDS.euid,
            gid: IDS.gid,
            egid: IDS.egid,
            hwcap: linux_auxv_hwcap(),
            platform: linux_auxv_platform_bytes(),
            minsigstksz: linux_auxv_minsigstksz(),
        },
        random: [0xa5; 16],
    };
    let plan = lc::plan(&main_elf, interp_elf.as_ref(), stack, None, &[], &args).unwrap();
    let mut files = vec![main.clone()];
    files.extend(interp.cloned());
    let mut image = CoreImage {
        image: Pages {
            files,
            ..Default::default()
        },
        spans,
    };
    let mut bounce = [0u8; 1000];
    lc::load_segments(
        &mut image,
        lc::Which::Main,
        &main_elf,
        &mut main_file,
        &plan.main,
        &mut bounce,
    )
    .unwrap();
    if let (Some(elf), Some(placed), Some(file)) = (&interp_elf, &plan.interp, interp_file.as_mut())
    {
        lc::load_segments(
            &mut image,
            lc::Which::Interp,
            elf,
            file,
            placed,
            &mut bounce,
        )
        .unwrap();
    }
    lc::build_stack(&mut image, &plan, &args).unwrap();
    (image.image, plan.receipt())
}

fn same(ioos: &LinuxElfLoadReceiptV1, core: &lc::Receipt) {
    assert_eq!(ioos.main_load_bias, core.main_bias);
    assert_eq!(ioos.main_entry, core.main_entry);
    assert_eq!(ioos.interpreter_load_bias, core.interp_bias);
    assert_eq!(ioos.dispatch_entry, core.entry);
    assert_eq!(ioos.entry_stack, core.sp);
}

/// This loader's image of `main` from a retained snapshot.
fn ioos_snapshot(main: &[u8], interp: Option<&[u8]>) -> (Pages, LinuxElfLoadReceiptV1) {
    let snapshot = ResolvedLinuxElfSnapshot::from_exact_parts(
        main,
        interp.map(|bytes| (INTERP.into(), bytes.to_vec())),
    )
    .unwrap();
    let mut files = vec![Synthetic::whole(main.to_vec())];
    files.extend(interp.map(|bytes| Synthetic::whole(bytes.to_vec())));
    let mut target = Recorded {
        image: Pages {
            files,
            ..Default::default()
        },
        spans: false,
    };
    let receipt = prepare_linux_elf_snapshot_image_with_ids(
        &mut target,
        &snapshot,
        stack_layout(),
        &ARGV,
        &ENV,
        EXECFN,
        IDS,
    )
    .unwrap();
    (target.image, receipt)
}

/// This loader's image of `main` read in windows, its public spans taken
/// by name; the dynamic linker retained whole.
fn ioos_windowed(main: &Synthetic, interp: &Synthetic) -> (Pages, LinuxElfLoadReceiptV1) {
    let mut file = Windows {
        file: main.clone(),
        window: Vec::new(),
    };
    let plan = windowed::Plan::read(&mut file).unwrap();
    let interp_bytes: Vec<u8> = (0..interp.len).map(|at| interp.byte(at)).collect();
    let mut target = Recorded {
        image: Pages {
            files: vec![main.clone(), interp.clone()],
            ..Default::default()
        },
        spans: true,
    };
    let receipt = plan
        .prepare(
            &mut file,
            Some(&interp_bytes),
            &mut target,
            stack_layout(),
            &ARGV,
            &ENV,
            EXECFN,
            IDS,
        )
        .unwrap();
    (target.image, receipt)
}

#[cfg(target_arch = "aarch64")]
#[test]
fn the_core_builds_the_same_dynamic_image_as_a_retained_snapshot_load() {
    let (main, interp) = (main_elf(), interp_elf());
    let (ioos, receipt) = ioos_snapshot(&main, Some(&interp));
    for spans in [false, true] {
        let (core, core_receipt) = core_image(
            &Synthetic::whole(main.clone()),
            Some(&Synthetic::whole(interp.clone())),
            spans,
        );
        same(&receipt, &core_receipt);
        core.assert_same(&ioos);
        // The text's whole pages (3 of the executable, 2 of the linker).
        assert_eq!(core.by_reference(), if spans { 5 } else { 0 });
    }
}

#[cfg(target_arch = "aarch64")]
#[test]
fn the_core_builds_the_same_image_as_a_windowed_load_and_a_fixed_executable() {
    let (main, interp) = (Synthetic::whole(main_elf()), Synthetic::whole(interp_elf()));
    let (ioos, receipt) = ioos_windowed(&main, &interp);
    let (core, core_receipt) = core_image(&main, Some(&interp), true);
    same(&receipt, &core_receipt);
    core.assert_same(&ioos);

    // A fixed (ET_EXEC) executable without a dynamic linker.
    let fixed = elf(
        ET_EXEC,
        0x400040,
        &[
            (PT_LOAD, PF_R | PF_X, 0, 0x400000, P + 64, P + 64),
            (PT_LOAD, PF_R, 2 * P, 0x402000, 100, 100),
            (PT_LOAD, PF_R | PF_W, 3 * P, 0x413000, 10, 3 * P),
        ],
        4 * P as usize,
        3,
    );
    let (ioos, receipt) = ioos_snapshot(&fixed, None);
    for spans in [false, true] {
        let (core, core_receipt) = core_image(&Synthetic::whole(fixed.clone()), None, spans);
        same(&receipt, &core_receipt);
        core.assert_same(&ioos);
    }
}

/// The program headers of the boot archive's `/usr/lib/chromium/chromium`
/// and `/lib/aarch64-linux-gnu/ld-linux-aarch64.so.1` and their lengths,
/// read from the integration lane's `dist/compat/rootfs.cpio` (12-10).
/// The browser's two writable segments are cut to a few pages (with the same
/// offsets in their first and last page), because every byte of them is copied.
const CHROMIUM: &[(u32, u32, u64, u64, u64, u64)] = &[
    (0x6, 4, 0x40, 0x40, 0x2a0, 0x2a0),
    (0x3, 4, 0x2e0, 0x2e0, 0x1b, 0x1b),
    (0x1, 4, 0x0, 0x0, 0x2d2f8a8, 0x2d2f8a8),
    (0x1, 5, 0x2d30000, 0x2d40000, 0xd3e4ca0, 0xd3e4ca0),
    (0x1, 6, 0x10114ca0, 0x10134ca0, 0x5d58, 0x6360),
    (0x1, 6, 0x10ca0000, 0x10cd0000, 0x10001, 0x1adb0),
    (0x7, 4, 0x10114ca0, 0x10134ca0, 0x100, 0x650),
    (0x2, 6, 0x10119800, 0x10139800, 0x490, 0x490),
    (0x6474e552, 4, 0x10114ca0, 0x10134ca0, 0x5d58, 0x6360),
    (0x6474e550, 4, 0x2cced44, 0x2cced44, 0xfdd4, 0xfdd4),
    (0x6474e551, 6, 0x0, 0x0, 0x0, 0x0),
    (0x4, 4, 0x2fc, 0x2fc, 0x64, 0x64),
];
const CHROMIUM_LEN: u64 = 0x10dd0ba0;
const LD: &[(u32, u32, u64, u64, u64, u64)] = &[
    (0x1, 5, 0x0, 0x0, 0x262e0, 0x262e0),
    (0x1, 6, 0x2ece8, 0x3ece8, 0x24e8, 0x2690),
    (0x2, 6, 0x2fe40, 0x3fe40, 0x180, 0x180),
    (0x4, 4, 0x1c8, 0x1c8, 0x24, 0x24),
    (0x6474e550, 4, 0x225a0, 0x225a0, 0x8fc, 0x8fc),
    (0x6474e551, 6, 0x0, 0x0, 0x0, 0x0),
    (0x6474e552, 4, 0x2ece8, 0x3ece8, 0x1318, 0x1318),
];
const LD_LEN: u64 = 0x318a0;

/// The browser's real layout: the same placement, pages and stack as this
/// loader's windowed load, and every whole page of its read-only and
/// executable segments (and of its dynamic linker's text) by reference.
#[cfg(target_arch = "aarch64")]
#[test]
fn the_core_places_the_browser_and_its_dynamic_linker_as_this_loader_does() {
    let mut head = elf(ET_DYN, 0x2d40000, CHROMIUM, PAGE_SIZE, 0);
    head[0x2e0..0x2e0 + INTERP.len()].copy_from_slice(INTERP.as_bytes());
    head[0x2e0 + INTERP.len()] = 0;
    let main = Synthetic {
        head,
        len: CHROMIUM_LEN,
    };
    let interp = Synthetic {
        head: elf(ET_DYN, 0x1ae40, LD, PAGE_SIZE, 0),
        len: LD_LEN,
    };
    let (ioos, receipt) = ioos_windowed(&main, &interp);
    let (core, core_receipt) = core_image(&main, Some(&interp), true);
    same(&receipt, &core_receipt);
    core.assert_same(&ioos);
    assert_eq!(core_receipt.main_entry, 0x3_1000_0000 + 0x2d40000);
    assert_eq!(core_receipt.entry, 0x3_0000_0000 + 0x1ae40);
    let whole = |table: &[(u32, u32, u64, u64, u64, u64)]| -> u64 {
        table
            .iter()
            .filter(|h| h.0 == PT_LOAD && h.1 & PF_W == 0)
            .map(|h| (h.4 + (h.3 & (P - 1))) / P)
            .sum()
    };
    assert_eq!(core.by_reference() as u64, whole(CHROMIUM) + whole(LD));
}
