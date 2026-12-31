use super::*;
use std::collections::BTreeMap;
use std::vec;
use std::vec::Vec;

/// An image in memory: each page's rights, bytes and how it was made.
#[derive(Default)]
pub(crate) struct Memory {
    pub pages: BTreeMap<u64, (u32, Vec<u8>)>,
    /// Pages taken by reference: (which, file offset of the page).
    pub by_reference: BTreeMap<u64, (Which, u64)>,
    pub files: Vec<(Which, Vec<u8>)>,
    pub take_files: bool,
    pub written: Vec<u64>,
    take_zeroes: bool,
    zero_spans: Vec<Range<u64>>,
    page_budget: Option<usize>,
}

impl Image for Memory {
    fn map(&mut self, page: u64, perm: u32) -> Result<(), Errno> {
        assert_eq!(page % PAGE, 0);
        assert!(self.zero_spans.iter().all(|span| !span.contains(&page)));
        let entry = self
            .pages
            .entry(page)
            .or_insert_with(|| (0, vec![0; PAGE as usize]));
        entry.0 |= perm;
        if let Some(limit) = self.page_budget {
            assert!(self.pages.len() <= limit, "unexpected eager allocation");
        }
        Ok(())
    }
    fn map_zero(&mut self, pages: Range<u64>) -> Result<bool, Errno> {
        if !self.take_zeroes {
            return Ok(false);
        }
        assert!(abi::image_replacement::own_zero_range_v1(
            pages.start,
            pages.end - pages.start
        ));
        assert!(self.pages.range(pages.clone()).next().is_none());
        assert!(self.zero_spans.iter().all(|span| !overlap(span, &pages)));
        self.zero_spans.push(pages);
        Ok(true)
    }
    fn write(&mut self, address: u64, bytes: &[u8]) -> Result<(), Errno> {
        for (i, b) in bytes.iter().enumerate() {
            let va = address + i as u64;
            let page = self.pages.get_mut(&(va & !(PAGE - 1))).ok_or(EFAULT)?;
            page.1[(va & (PAGE - 1)) as usize] = *b;
            self.written.push(va & !(PAGE - 1));
        }
        Ok(())
    }
    fn map_file(
        &mut self,
        which: Which,
        offset: u64,
        pages: Range<u64>,
        perm: u32,
    ) -> Result<bool, Errno> {
        if !self.take_files {
            return Ok(false);
        }
        assert!(perm == PERM_R || perm == PERM_R | PERM_X);
        assert_eq!(offset % PAGE, 0);
        let file = &self.files.iter().find(|(w, _)| *w == which).unwrap().1;
        let mut page = pages.start;
        while page < pages.end {
            let at = (offset + page - pages.start) as usize;
            assert!(at + PAGE as usize <= file.len(), "a span within the file");
            self.pages
                .insert(page, (perm, file[at..at + PAGE as usize].to_vec()));
            self.by_reference.insert(page, (which, at as u64));
            page += PAGE;
        }
        Ok(true)
    }
}

impl Memory {
    pub fn bytes(&self, address: u64, len: usize) -> Vec<u8> {
        (address..address + len as u64)
            .map(|va| self.pages[&(va & !(PAGE - 1))].1[(va & (PAGE - 1)) as usize])
            .collect()
    }
    pub fn word(&self, address: u64) -> u64 {
        u64::from_le_bytes(self.bytes(address, 8).try_into().unwrap())
    }
    pub fn cstr(&self, address: u64) -> Vec<u8> {
        (address..)
            .map(|va| self.bytes(va, 1)[0])
            .take_while(|b| *b != 0)
            .collect()
    }
}

pub(crate) struct Bytes(pub Vec<u8>);
impl File for Bytes {
    fn len(&self) -> u64 {
        self.0.len() as u64
    }
    fn read(&mut self, offset: u64, out: &mut [u8]) -> Result<(), Errno> {
        let at = offset as usize;
        out.copy_from_slice(self.0.get(at..at + out.len()).ok_or(EIO)?);
        Ok(())
    }
}

/// An ELF64 AArch64 file: `kind`, `entry`, and program headers
/// (type, flags, offset, vaddr, filesz, memsz) at 64; `len` bytes, each
/// byte past the headers its offset's low byte plus `seed`.
pub(crate) fn elf(
    kind: u16,
    entry: u64,
    headers: &[(u32, u32, u64, u64, u64, u64)],
    len: usize,
    seed: u8,
) -> Vec<u8> {
    let mut b: Vec<u8> = (0..len).map(|i| (i as u8).wrapping_add(seed)).collect();
    b[..64].fill(0);
    b[..6].copy_from_slice(b"\x7fELF\x02\x01");
    b[6] = 1;
    b[16..18].copy_from_slice(&kind.to_le_bytes());
    b[18..20].copy_from_slice(&EM_AARCH64.to_le_bytes());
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

fn parsed(bytes: &[u8]) -> Result<Elf, Errno> {
    let mut e = Elf::new();
    e.read(&mut Bytes(bytes.to_vec()))?;
    Ok(e)
}

fn stack() -> Stack {
    Stack::new(STACK_TOP, 256).unwrap()
}

#[test]
fn production_stack_has_two_mebibytes_below_startup_data_and_a_separate_guard() {
    let pages = abi::image_replacement::INITIAL_STACK_PAGES_V1 as u64;
    let stack = Stack::new(STACK_TOP, pages).unwrap();
    let vdso = vdso_placement(&stack, &(0..PAGE), None).unwrap();
    assert_eq!(vdso + 2 * PAGE, stack.start);
    // Budget the full argument allowance and another page for auxv, random
    // bytes and alignment. The top page is not available to the program.
    let usable = stack.top - stack.start - startup_room(stack.bytes()) - PAGE;
    assert!(usable >= 2 * 1024 * 1024);
}

fn aux() -> Aux<'static> {
    Aux {
        uid: 1000,
        euid: 1000,
        gid: 1000,
        egid: 1000,
        hwcap: 3,
        platform: Some(b"aarch64"),
        minsigstksz: Some(0x1400),
    }
}

/// A position-independent executable: text (R X, 3 pages and 100 bytes),
/// data (R W with bss).
fn pie() -> Vec<u8> {
    let len = 5 * PAGE as usize;
    elf(
        ET_DYN,
        0x1040,
        &[
            (PT_LOAD, PF_R | PF_X, 0, 0, 3 * PAGE + 100, 3 * PAGE + 100),
            (PT_LOAD, PF_R | PF_W, 4 * PAGE, 4 * PAGE, 200, 3 * PAGE),
        ],
        len,
        7,
    )
}

#[test]
fn the_room_for_strings_is_a_quarter_of_the_stack_as_linux_counts_it() {
    let main = parsed(&pie()).unwrap();
    let s = stack();
    let room = startup_room(s.bytes());
    assert_eq!(room, 256 * 1024);
    let execfn = b"/bin/a";
    // argv[0] and one string that fills the rest exactly.
    let pointers = 2 * 8;
    let fill = room - pointers - (execfn.len() as u64 + 1) - 2 - 1;
    let big = vec![b'x'; fill as usize];
    let argv: [&[u8]; 2] = [b"a", &big];
    let make = |argv: &[&[u8]]| {
        let args = Args {
            argv,
            envp: &[][..] as &[&[u8]],
            execfn,
            aux: aux(),
            random: [0; 16],
        };
        plan(&main, None, s, None, &[], &args).map(|_| ())
    };
    // One string longer than Linux's MAX_ARG_STRLEN is E2BIG on its own.
    assert_eq!(fill as usize >= MAX_ARG_STRLEN, true);
    assert_eq!(make(&argv), Err(E2BIG));
    // Within MAX_ARG_STRLEN each, the room is the bound.
    let half = vec![b'y'; MAX_ARG_STRLEN - 1];
    let rest = (room - 3 * 8 - (execfn.len() as u64 + 1) - 2 - MAX_ARG_STRLEN as u64 - 1) as usize;
    let last = vec![b'z'; rest];
    let fits: [&[u8]; 3] = [b"a", &half, &last];
    assert_eq!(make(&fits), Ok(()));
    let one_more = vec![b'z'; rest + 1];
    let over: [&[u8]; 3] = [b"a", &half, &one_more];
    assert_eq!(make(&over), Err(E2BIG));
    // Far past the old bounds (128 strings, 8 KiB): 1000 arguments.
    let many: Vec<&[u8]> = (0..1000).map(|_| &b"--switch=value"[..]).collect();
    assert_eq!(make(&many), Ok(()));
}

#[test]
fn an_empty_argv_starts_with_one_empty_string_as_linux_does() {
    let bytes = pie();
    let main = parsed(&bytes).unwrap();
    let args = Args {
        argv: &[][..] as &[&str],
        envp: &["A=1"][..],
        execfn: b"/bin/a",
        aux: aux(),
        random: [9; 16],
    };
    let plan = plan(&main, None, stack(), None, &[], &args).unwrap();
    let mut image = Memory::default();
    build_stack(&mut image, &plan, &args).unwrap();
    assert_eq!(image.word(plan.sp), 1);
    assert_eq!(image.cstr(image.word(plan.sp + 8)), b"");
    assert_eq!(image.word(plan.sp + 16), 0);
    assert_eq!(image.cstr(image.word(plan.sp + 24)), b"A=1");
}

#[test]
fn the_startup_stack_holds_the_strings_pointers_and_auxiliary_vector() {
    let bytes = pie();
    let main = parsed(&bytes).unwrap();
    let argv = ["app", "--flag", ""];
    let envp = ["HOME=/root", "LANG=C"];
    let args = Args {
        argv: &argv[..],
        envp: &envp[..],
        execfn: b"/usr/bin/app",
        aux: aux(),
        random: [0x5a; 16],
    };
    let vdso = vdso_placement(&stack(), &(LOAD_BASE..LOAD_BASE + 8 * PAGE), None);
    let plan = plan(&main, None, stack(), vdso, &[], &args).unwrap();
    assert_eq!(plan.vdso, vdso);
    let mut image = Memory::default();
    build_stack(&mut image, &plan, &args).unwrap();
    let sp = plan.sp;
    assert_eq!(sp % 16, 0);
    assert_eq!(image.word(sp), 3);
    for (i, a) in argv.iter().enumerate() {
        assert_eq!(image.cstr(image.word(sp + 8 + 8 * i as u64)), a.as_bytes());
    }
    let env_at = sp + 8 * 5;
    for (i, e) in envp.iter().enumerate() {
        assert_eq!(image.cstr(image.word(env_at + 8 * i as u64)), e.as_bytes());
    }
    let mut at = env_at + 8 * 3;
    let mut auxv = BTreeMap::new();
    loop {
        let (k, v) = (image.word(at), image.word(at + 8));
        auxv.insert(k, v);
        at += 16;
        if k == AT_NULL {
            break;
        }
    }
    assert_eq!(auxv[&AT_PHDR], LOAD_BASE + 64);
    assert_eq!(auxv[&AT_ENTRY], LOAD_BASE + 0x1040);
    assert_eq!(auxv[&AT_PHNUM], 2);
    assert_eq!(auxv[&AT_SYSINFO_EHDR], vdso.unwrap());
    assert_eq!(image.cstr(auxv[&AT_EXECFN]), b"/usr/bin/app");
    assert_eq!(image.cstr(auxv[&AT_PLATFORM]), b"aarch64");
    assert_eq!(image.bytes(auxv[&AT_RANDOM], 16), vec![0x5a; 16]);
    assert!(!auxv.contains_key(&AT_BASE));
    assert_eq!(auxv[&AT_SECURE], 0);
    // Every stack page is mapped read-write, and only the stack's.
    assert_eq!(image.pages.len() as u64, stack().bytes() / PAGE);
}

#[test]
fn whole_read_only_or_executable_pages_are_the_files_and_the_image_is_the_same() {
    let bytes = pie();
    let main = parsed(&bytes).unwrap();
    let args = Args {
        argv: &["a"][..],
        envp: &[][..] as &[&str],
        execfn: b"/a",
        aux: aux(),
        random: [0; 16],
    };
    let plan = plan(&main, None, stack(), None, &[], &args).unwrap();
    let mut taken = Memory {
        take_files: true,
        files: vec![(Which::Main, bytes.clone())],
        ..Default::default()
    };
    let mut bounce = [0u8; 300];
    let mut file = Bytes(bytes.clone());
    load_segments(
        &mut taken,
        Which::Main,
        &main,
        &mut file,
        &plan.main,
        &mut bounce,
    )
    .unwrap();
    // The text's three whole pages are the file's; its last, partly
    // filled page, the data and its bss are not.
    let base = LOAD_BASE;
    let by_reference: Vec<u64> = [0, 1, 2].iter().map(|i| base + i * PAGE).collect();
    assert_eq!(
        taken.by_reference.keys().copied().collect::<Vec<_>>(),
        by_reference
    );
    assert!(
        by_reference
            .iter()
            .all(|page| !taken.written.contains(page))
    );
    assert_eq!(taken.pages[&base].0, PERM_R | PERM_X);
    assert_eq!(taken.pages[&(base + 3 * PAGE)].0, PERM_R | PERM_X);
    assert_eq!(taken.pages[&(base + 4 * PAGE)].0, PERM_R | PERM_W);
    assert_eq!(taken.pages[&(base + 6 * PAGE)].0, PERM_R | PERM_W);
    assert_eq!(
        taken.bytes(base + 4 * PAGE, 200),
        bytes[4 * PAGE as usize..][..200]
    );
    assert_eq!(taken.bytes(base + 4 * PAGE + 200, 100), vec![0; 100]);
    // Declined: every page written instead, with the same rights and bytes.
    let mut written = Memory::default();
    load_segments(
        &mut written,
        Which::Main,
        &main,
        &mut file,
        &plan.main,
        &mut bounce,
    )
    .unwrap();
    assert!(written.by_reference.is_empty());
    assert_eq!(written.pages, taken.pages);
    let text_len = (3 * PAGE + 100) as usize;
    assert_eq!(written.bytes(base, text_len), bytes[..text_len]);
    assert_eq!(written.bytes(base + text_len as u64, 100), vec![0; 100]);
}

#[test]
fn a_page_two_segments_share_is_written_and_whole_pages_are_by_reference() {
    // Text ends inside page 2, where read-only data starts (one shared
    // page); the read-only data has a zero-filled tail.
    let bytes = elf(
        ET_DYN,
        0x100,
        &[
            (PT_LOAD, PF_R | PF_X, 0, 0, 2 * PAGE + 50, 2 * PAGE + 50),
            (
                PT_LOAD,
                PF_R,
                2 * PAGE + 50,
                2 * PAGE + 50,
                PAGE,
                PAGE + 500,
            ),
        ],
        4 * PAGE as usize,
        3,
    );
    let main = parsed(&bytes).unwrap();
    let placed = Placed::at(&main, LOAD_BASE).unwrap();
    let mut image = Memory {
        take_files: true,
        files: vec![(Which::Main, bytes.clone())],
        ..Default::default()
    };
    let mut file = Bytes(bytes.clone());
    load_segments(
        &mut image,
        Which::Main,
        &main,
        &mut file,
        &placed,
        &mut [0; 4096],
    )
    .unwrap();
    let base = LOAD_BASE;
    assert_eq!(
        image.by_reference.keys().copied().collect::<Vec<_>>(),
        [base, base + PAGE]
    );
    assert!(image.written.iter().all(|page| *page >= base + 2 * PAGE));
    // The shared page holds both segments' bytes; past the data's file
    // part, zeros.
    let shared = image.bytes(base + 2 * PAGE, PAGE as usize + 50);
    assert_eq!(shared, bytes[2 * PAGE as usize..][..PAGE as usize + 50]);
    assert_eq!(image.bytes(base + 3 * PAGE + 50, 500), vec![0; 500]);
    assert_eq!(image.pages[&(base + 2 * PAGE)].0, PERM_R | PERM_X);
    let mut written = Memory::default();
    load_segments(
        &mut written,
        Which::Main,
        &main,
        &mut file,
        &placed,
        &mut [0; 7],
    )
    .unwrap();
    assert_eq!(written.pages, image.pages);
}

#[test]
fn a_shared_page_past_a_segments_file_bytes_is_zeroed_over_the_other_segment() {
    // The data's bss runs into the page where the next segment starts:
    // Linux and IOOS zero it there.
    let bytes = elf(
        ET_EXEC,
        0x400100,
        &[
            (PT_LOAD, PF_R | PF_X, 0, 0x400000, PAGE, PAGE),
            (PT_LOAD, PF_R | PF_W, PAGE, 0x401000, 100, 300),
            (PT_LOAD, PF_R, PAGE + 200, 0x401000 + 200, 50, 50),
        ],
        3 * PAGE as usize,
        5,
    );
    let main = parsed(&bytes).unwrap();
    let placed = Placed::at(&main, 0).unwrap();
    let mut image = Memory::default();
    load_segments(
        &mut image,
        Which::Main,
        &main,
        &mut Bytes(bytes.clone()),
        &placed,
        &mut [0; 64],
    )
    .unwrap();
    // The data's bss [100, 300) is zeroed when the data is loaded; the
    // read-only segment after it then writes its page from the page's start
    // ([0, 250), its part before the segment the file's, as IOOS does).
    let page = image.bytes(0x401000, 300);
    assert_eq!(page[..250], bytes[PAGE as usize..][..250]);
    assert!(page[250..300].iter().all(|b| *b == 0));
}

#[test]
fn malformed_or_misplaced_images_are_enoexec_before_any_effect() {
    let good = pie();
    let mut wrong_machine = good.clone();
    wrong_machine[18] = 62;
    let mut no_magic = good.clone();
    no_magic[1] = b'X';
    let mut bad_filesz = good.clone();
    bad_filesz[64 + 32..64 + 40].copy_from_slice(&(100 * PAGE).to_le_bytes());
    let mut too_many = good.clone();
    too_many[56..58].copy_from_slice(&74u16.to_le_bytes());
    for bytes in [
        &wrong_machine,
        &no_magic,
        &bad_filesz,
        &too_many,
        &good[..63].to_vec(),
    ] {
        assert_eq!(parsed(bytes).err(), Some(ENOEXEC));
    }
    // An entry outside every executable segment.
    let mut entry_in_data = good.clone();
    entry_in_data[24..32].copy_from_slice(&(4 * PAGE + 8).to_le_bytes());
    let main = parsed(&entry_in_data).unwrap();
    let args = Args {
        argv: &["a"][..],
        envp: &[][..] as &[&str],
        execfn: b"/a",
        aux: aux(),
        random: [0; 16],
    };
    assert_eq!(
        plan(&main, None, stack(), None, &[], &args).err(),
        Some(ENOEXEC)
    );
    // A carried range the executable covers.
    let main = parsed(&good).unwrap();
    let carried = [LOAD_BASE + PAGE..LOAD_BASE + 2 * PAGE];
    assert_eq!(
        plan(&main, None, stack(), None, &carried, &args).err(),
        Some(ENOEXEC)
    );
    let clear = [0x3_31F0_0000..0x3_3200_0000];
    assert!(plan(&main, None, stack(), None, &clear, &args).is_ok());
}

#[test]
fn the_interpreter_name_is_read_plain_and_absolute() {
    let with = |name: &[u8]| {
        let mut bytes = elf(
            ET_DYN,
            0x40,
            &[
                (
                    PT_INTERP,
                    PF_R,
                    512,
                    0,
                    name.len() as u64,
                    name.len() as u64,
                ),
                (PT_LOAD, PF_R | PF_X, 0, 0, PAGE, PAGE),
            ],
            PAGE as usize,
            0,
        );
        bytes[512..512 + name.len()].copy_from_slice(name);
        bytes
    };
    let mut out = [0u8; INTERP_PATH_MAX];
    let bytes = with(b"/lib/ld-linux-aarch64.so.1\0");
    let e = parsed(&bytes).unwrap();
    assert_eq!(
        e.interpreter(&mut Bytes(bytes.clone()), &mut out).unwrap(),
        Some(&b"/lib/ld-linux-aarch64.so.1"[..])
    );
    for bad in [
        &b"lib/ld\0"[..],
        b"/lib//ld\0",
        b"/lib/./ld\0",
        b"/lib/../ld\0",
        b"/lib/ld/\0",
        b"/lib/ld \0",
        b"/lib/l\0d\0",
        b"/lib/ld!",
    ] {
        let bytes = with(bad);
        let e = parsed(&bytes).unwrap();
        assert_eq!(
            e.interpreter(&mut Bytes(bytes.clone()), &mut out).err(),
            Some(ENOEXEC),
            "{bad:?}"
        );
    }
    // A dynamic executable needs its interpreter placed, and one without
    // PT_INTERP takes none.
    let bytes = with(b"/lib/ld\0");
    let main = parsed(&bytes).unwrap();
    let args = Args {
        argv: &["a"][..],
        envp: &[][..] as &[&str],
        execfn: b"/a",
        aux: aux(),
        random: [0; 16],
    };
    assert_eq!(
        plan(&main, None, stack(), None, &[], &args).err(),
        Some(ENOEXEC)
    );
    let interp = parsed(&pie()).unwrap();
    let placed = plan(&main, Some(&interp), stack(), None, &[], &args).unwrap();
    assert_eq!(placed.receipt().interp_bias, INTERP_BASE);
    assert_eq!(placed.receipt().entry, INTERP_BASE + 0x1040);
    assert_eq!(placed.receipt().main_entry, LOAD_BASE + 0x40);
}

/// The file is only two pages. The size and alignment of its last PT_LOAD
/// determine the layout and the amount of zero memory it needs.
fn zero_pie(end: u64, alignment: u64, interp: bool) -> Vec<u8> {
    let mut headers = vec![
        (PT_LOAD, PF_R | PF_X, 0, 0, PAGE, PAGE),
        (PT_LOAD, PF_R | PF_W, PAGE, PAGE, 73, end - PAGE),
    ];
    if interp {
        headers.push((PT_INTERP, PF_R, 512, 0, 4, 4));
    }
    let mut bytes = elf(ET_DYN, 0x100, &headers, 2 * PAGE as usize, 37);
    bytes[64 + PHDR + 48..64 + 2 * PHDR].copy_from_slice(&alignment.to_le_bytes());
    if interp {
        bytes[512..516].copy_from_slice(b"/ld\0");
    }
    bytes
}

fn zero_plan(main: &Elf, carried: &[Range<u64>]) -> Result<Plan, Errno> {
    let args = Args {
        argv: &["a"][..],
        envp: &[][..] as &[&str],
        execfn: b"/a",
        aux: aux(),
        random: [0; 16],
    };
    let interp = main.interp.map(|_| parsed(&pie()).unwrap());
    let vdso = vdso_placement(&stack(), &(0..0), None);
    plan(main, interp.as_ref(), stack(), vdso, carried, &args)
}

#[test]
fn an_oversized_pie_fits_only_above_the_actual_linker_and_below_the_break() {
    let normal = LOAD_LIMIT - LOAD_BASE;
    let window = LOAD_LIMIT - INTERP_BASE;
    let base = |end, align, interp| {
        let main = parsed(&zero_pie(end, align, interp)).unwrap();
        zero_plan(&main, &[]).map(|p| p.main.bias)
    };
    assert_eq!(base(normal - 1, PAGE, false), Ok(LOAD_BASE));
    assert_eq!(base(normal, PAGE, false), Ok(LOAD_BASE - PAGE));
    assert_eq!(base(normal + 1, 65536, false), Ok(LOAD_BASE - 65536));
    assert_eq!(base(window - 1, 0, false), Ok(INTERP_BASE));
    assert_eq!(base(window, 1, false), Err(ENOEXEC));
    assert_eq!(base(u64::MAX, PAGE, false), Err(ENOEXEC));
    assert_eq!(base(normal, 3 * PAGE, false), Err(ENOEXEC));
    assert_eq!(base(normal, 1 << 63, false), Err(ENOEXEC));
    // The dynamic linker occupies seven pages after rounding.
    let linker = 7 * PAGE;
    assert_eq!(
        base(window - linker - 1, PAGE, true),
        Ok(INTERP_BASE + linker)
    );
    assert_eq!(base(window - linker, PAGE, true), Err(ENOEXEC));
    let main = parsed(&zero_pie(normal, PAGE, true)).unwrap();
    assert_eq!(
        zero_plan(&main, &[LOAD_BASE - PAGE..LOAD_BASE]),
        Err(ENOEXEC)
    );
    // Still page aligned, but not congruent modulo p_align.
    let mut bytes = zero_pie(normal, 65536, false);
    bytes[64 + PHDR + 16..64 + PHDR + 24].copy_from_slice(&(2 * PAGE).to_le_bytes());
    assert_eq!(zero_plan(&parsed(&bytes).unwrap(), &[]), Err(ENOEXEC));
}

#[test]
fn an_aligned_pie_reserves_its_large_zero_area_and_keeps_both_partial_pages() {
    let extent = 640 << 20;
    let mut file = Bytes(zero_pie(extent + 271, 65536, true));
    let main = parsed(&file.0).unwrap();
    let plan = zero_plan(&main, &[LOAD_LIMIT..LOAD_LIMIT + PAGE]).unwrap();
    let small = zero_plan(&parsed(&zero_pie(4 * PAGE, 65536, true)).unwrap(), &[]).unwrap();
    let base = LOAD_LIMIT - extent - 65536;
    assert_eq!(plan.main.extent, base..base + extent + PAGE);
    assert_eq!(plan.main.phdr, base + 64);
    assert_eq!(plan.receipt().main_entry, base + 0x100);
    assert_eq!(plan.receipt().entry, INTERP_BASE + 0x1040);
    assert_eq!(plan.sp, small.sp);
    assert_eq!(plan.vdso, small.vdso);
    let mut image = Memory {
        take_files: true,
        files: vec![(Which::Main, file.0.clone())],
        take_zeroes: true,
        page_budget: Some(3),
        ..Default::default()
    };
    load_segments(
        &mut image,
        Which::Main,
        &main,
        &mut file,
        &plan.main,
        &mut [0; 512],
    )
    .unwrap();
    assert_eq!(image.zero_spans, [base + 2 * PAGE..base + extent]);
    assert_eq!(image.by_reference[&base], (Which::Main, 0));
    assert_eq!(image.pages.len(), 3);
    assert_eq!(image.bytes(base + PAGE, 73), file.0[PAGE as usize..][..73]);
    assert_eq!(image.bytes(base + PAGE + 73, 80), vec![0; 80]);
    assert_eq!(image.bytes(base + extent, 271), vec![0; 271]);
    let mut declined = Memory {
        page_budget: Some(2),
        ..Default::default()
    };
    assert_eq!(
        load_segments(
            &mut declined,
            Which::Main,
            &main,
            &mut file,
            &plan.main,
            &mut [0; 512],
        ),
        Err(ENOEXEC)
    );
}

#[test]
fn a_shifted_read_only_zero_area_cannot_turn_into_bulk_eager_allocations() {
    let mut file = Bytes(zero_pie(640 << 20, PAGE, false));
    file.0[64 + PHDR + 4..64 + PHDR + 8].copy_from_slice(&PF_R.to_le_bytes());
    let main = parsed(&file.0).unwrap();
    let plan = zero_plan(&main, &[]).unwrap();
    let mut image = Memory {
        take_zeroes: true,
        page_budget: Some(1),
        ..Default::default()
    };
    assert_eq!(
        load_segments(
            &mut image,
            Which::Main,
            &main,
            &mut file,
            &plan.main,
            &mut [0; 512],
        ),
        Err(ENOEXEC)
    );
    assert!(image.zero_spans.is_empty());
}

#[test]
fn a_shared_page_splits_zero_reservations_and_preserves_the_eager_image() {
    let middle = PAGE + MIN_ZERO_SPAN;
    let headers = [
        (PT_LOAD, PF_R | PF_X, 0, 0, PAGE, PAGE),
        (PT_LOAD, PF_R | PF_W, PAGE + 23, middle + 23, 11, 11),
        (
            PT_LOAD,
            PF_R | PF_W,
            PAGE,
            PAGE,
            0,
            2 * MIN_ZERO_SPAN + PAGE,
        ),
    ];
    let mut file = Bytes(elf(ET_DYN, 0x100, &headers, 2 * PAGE as usize, 7));
    let main = parsed(&file.0).unwrap();
    let plan = zero_plan(&main, &[]).unwrap();
    let mut lazy = Memory {
        take_zeroes: true,
        ..Default::default()
    };
    let mut eager = Memory::default();
    for image in [&mut lazy, &mut eager] {
        load_segments(
            image,
            Which::Main,
            &main,
            &mut file,
            &plan.main,
            &mut [0; 256],
        )
        .unwrap();
    }
    let shared = LOAD_BASE + middle;
    assert_eq!(
        lazy.zero_spans,
        [
            LOAD_BASE + PAGE..shared,
            shared + PAGE..shared + PAGE + MIN_ZERO_SPAN
        ]
    );
    assert_eq!(lazy.pages.len(), 2);
    assert_eq!(lazy.bytes(shared, 34), vec![0; 34]);
    for span in core::mem::take(&mut lazy.zero_spans) {
        for page in span.step_by(PAGE as usize) {
            lazy.map(page, PERM_R | PERM_W).unwrap();
        }
    }
    assert_eq!(lazy.pages, eager.pages);
}

#[test]
fn small_runs_and_pages_with_different_rights_are_never_anon_rw_spans() {
    for (rights, len) in [
        (PF_R | PF_W, MIN_ZERO_SPAN - PAGE),
        (PF_R, MIN_ZERO_SPAN),
        (PF_W, MIN_ZERO_SPAN),
        (PF_R | PF_X, MIN_ZERO_SPAN),
        (PF_R | PF_W | PF_X, MIN_ZERO_SPAN),
    ] {
        let headers = [
            (PT_LOAD, PF_R | PF_X, 0, 0, PAGE, PAGE),
            (PT_LOAD, rights, PAGE, PAGE, 0, len),
        ];
        let mut file = Bytes(elf(ET_DYN, 0x100, &headers, PAGE as usize, 42));
        let main = parsed(&file.0).unwrap();
        let plan = zero_plan(&main, &[]).unwrap();
        let mut image = Memory {
            take_zeroes: true,
            ..Default::default()
        };
        load_segments(
            &mut image,
            Which::Main,
            &main,
            &mut file,
            &plan.main,
            &mut [0; 512],
        )
        .unwrap();
        assert_eq!(plan.main.bias, LOAD_BASE);
        assert!(image.zero_spans.is_empty());
        assert_eq!(image.pages[&(LOAD_BASE + PAGE)].0, segment_perm(rights));
    }
}
