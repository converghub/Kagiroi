//! Values of a real program, made by one version and rebuilt for the other,
//! in this process. The program is `testdata/live_sample.rs`.

use super::desktop::{Checked, linked_at};
use super::elf::{Elf, number};
use kagiroi_pkg_format::live_data::{Memory, Order, Plan, Shapes, carry};
use std::alloc::{GlobalAlloc as _, Layout, System};
use std::collections::HashMap;
use std::ffi::{CString, c_char, c_int, c_void};
use std::path::{Path, PathBuf};
use std::process::Command;

const HELD: &str = "live_sample::Held";
const SLOT: u64 = 0x1000_0000;
type Turn = unsafe extern "C" fn(u32, u64, *mut u8, usize) -> usize;

unsafe extern "C" {
    fn dlopen(path: *const c_char, how: c_int) -> *mut c_void;
    fn dlsym(library: *mut c_void, name: *const c_char) -> *mut c_void;
}

struct Making {
    folder: tempfile::TempDir,
}

impl Making {
    fn new() -> Self {
        let making = Self {
            folder: tempfile::tempdir().unwrap(),
        };
        let source = making.path("format.rs");
        let start = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../crates/kagiroi_pkg_format/src/live_data/start.rs");
        std::fs::write(
            &source,
            format!(
                "#![no_std]\npub mod live_data {{ #[path = {start:?}] pub mod start; pub use start::LiveStart; }}\n"
            ),
        )
        .unwrap();
        std::thread::scope(|scope| {
            for bare in [false, true] {
                let (making, source) = (&making, &source);
                scope.spawn(move || {
                    let mut command = making.compiler(bare);
                    command
                        .args(["--crate-name", "kagiroi_pkg_format", "--crate-type", "rlib"])
                        .arg("-o")
                        .arg(making.library(bare))
                        .arg(source);
                    run(command);
                });
            }
        });
        making
    }

    fn path(&self, name: &str) -> PathBuf {
        self.folder.path().join(name)
    }

    fn library(&self, bare: bool) -> PathBuf {
        let folder = self.path(if bare { "bare" } else { "here" });
        std::fs::create_dir_all(&folder).unwrap();
        folder.join("libkagiroi_pkg_format.rlib")
    }

    fn compiler(&self, bare: bool) -> Command {
        let mut command = Command::new("rustc");
        command
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .args([
                "--edition",
                "2024",
                "-C",
                "opt-level=1",
                "-C",
                "debuginfo=2",
            ])
            .args(["-C", "codegen-units=1", "-C", "symbol-mangling-version=v0"])
            .args(["-C", "panic=abort", "--check-cfg", "cfg(after)"]);
        if bare {
            command.args(["--target", "aarch64-unknown-none"]);
        }
        // A direct rustc invocation does not inherit Cargo's linker choice.
        // Keep the cross linker for bare images. Use the same selected clang
        // as the host tests instead of asking the system cc shim to find it.
        #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
        if !bare && let Some(linker) = std::env::var_os("CARGO_TARGET_AARCH64_APPLE_DARWIN_LINKER")
        {
            let mut flag = std::ffi::OsString::from("linker=");
            flag.push(linker);
            command.arg("-C").arg(flag);
        }
        command
    }

    /// The sample as `name`; `script` makes it the ELF.
    fn sample(&self, name: &str, after: bool, script: Option<&str>) -> PathBuf {
        let out = self.path(name);
        let mut command = self.compiler(script.is_some());
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/live_sample.rs");
        command
            .args(["--crate-name", "live_sample", "--extern"])
            .arg(format!(
                "kagiroi_pkg_format={}",
                self.library(script.is_some()).display()
            ))
            .args([
                "--crate-type",
                if script.is_some() { "bin" } else { "cdylib" },
            ])
            .arg("-o")
            .arg(&out)
            .arg(source);
        if after {
            command.args(["--cfg", "after"]);
        }
        if let Some(script) = script {
            let path = self.path(&format!("{name}.ld"));
            std::fs::write(&path, script).unwrap();
            command
                .arg("-C")
                .arg(format!("link-arg=-T{}", path.display()));
        }
        run(command);
        out
    }

    fn started(&self) -> Elf {
        let script = "ENTRY(live_turn_v1)
SECTIONS {
  . = 0x200000;
  .text : { *(.text .text.*) }
  .rodata ALIGN(4096) : { *(.rodata .rodata.*) }
  .data ALIGN(4096) : { *(.data .data.*) }
  .bss : { *(.bss .bss.*) *(COMMON) }
  /DISCARD/ : { *(.eh_frame*) *(.note*) *(.comment) }
}";
        Elf::read(&self.sample("before.elf", false, Some(script))).unwrap()
    }
}

fn run(mut command: Command) {
    let done = command.output().unwrap();
    assert!(
        done.status.success(),
        "{command:?}\n{}",
        String::from_utf8_lossy(&done.stderr)
    );
}

/// A version of the sample in this process, and its table with the addresses
/// it has here.
struct Version {
    turn: Turn,
    shapes: Shapes,
    /// Where its constants with addresses are here.
    fixed: std::ops::Range<u64>,
}

impl Version {
    fn new(library: &Path, elf: &Elf, mut shapes: Shapes) -> Self {
        let path = CString::new(library.to_str().unwrap()).unwrap();
        // SAFETY: the library was just made by this test, and is never closed.
        let (turn, map, at) = unsafe {
            // RTLD_NOW; two versions must not see each other's names.
            let library = dlopen(path.as_ptr(), 2);
            assert!(!library.is_null());
            let find = |name: &std::ffi::CStr| {
                let found = dlsym(library, name.as_ptr());
                assert!(!found.is_null());
                found
            };
            let turn = std::mem::transmute::<*mut c_void, Turn>(find(c"live_turn_v1"));
            let map = find(c"MAP").cast::<[u64; 9]>();
            (turn, map.read(), map as u64)
        };
        let there = elf
            .symbols
            .iter()
            .find(|symbol| symbol.name == "MAP")
            .and_then(|symbol| elf.at(symbol.address, 72))
            .unwrap();
        let places: HashMap<u64, u64> = (0..9)
            .map(|at| (number(there, at * 8, 8).unwrap(), map[at]))
            .collect();
        shapes.roots.retain_mut(|root| match places.get(&root.at) {
            Some(&at) => {
                root.at = at;
                true
            }
            None => false,
        });
        shapes.code.retain_mut(|code| match places.get(&code.at) {
            Some(&at) => {
                code.at = at;
                true
            }
            None => false,
        });
        shapes.code.sort_by_key(|code| (code.at, code.name));
        Self {
            turn,
            shapes,
            // Those of a few hundred bytes lie together.
            fixed: at.saturating_sub(1024)..at + 1024,
        }
    }

    fn make(&self) -> u64 {
        // SAFETY: the task takes nothing.
        unsafe { (self.turn)(0, 0, std::ptr::null_mut(), 0) as u64 }
    }

    fn tell(&self, held: u64) -> Vec<(String, String)> {
        let mut out = vec![0; 1 << 20];
        // SAFETY: `held` has the shape of this version.
        let length = unsafe { (self.turn)(1, held, out.as_mut_ptr(), out.len()) };
        String::from_utf8(out[..length].to_vec())
            .unwrap()
            .lines()
            .map(|line| line.split_once(' ').unwrap())
            .map(|(name, text)| (name.to_owned(), text.to_owned()))
            .collect()
    }

    fn work(&self, held: u64) {
        // SAFETY: as above.
        unsafe { (self.turn)(2, held, std::ptr::null_mut(), 0) };
    }

    fn drop(&self, held: u64) {
        // SAFETY: as above, and no one uses it afterwards.
        unsafe { (self.turn)(3, held, std::ptr::null_mut(), 0) };
    }
}

/// The memory of this process, with the constants of both versions.
struct Here<'a>([&'a Version; 2]);

impl Memory for Here<'_> {
    fn read(&self, at: u64, into: &mut [u8]) {
        // SAFETY: the tables tell where the values of the sample are.
        unsafe { std::ptr::copy_nonoverlapping(at as *const u8, into.as_mut_ptr(), into.len()) };
    }
    fn write(&mut self, at: u64, bytes: &[u8]) {
        // SAFETY: as above.
        unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), at as *mut u8, bytes.len()) };
    }
    fn copy(&mut self, from: u64, to: u64, length: u64) {
        // SAFETY: as above.
        unsafe { std::ptr::copy(from as *const u8, to as *mut u8, length as usize) };
    }
    fn clear(&mut self, at: u64, length: u64) {
        // SAFETY: as above.
        unsafe { std::ptr::write_bytes(at as *mut u8, 0, length as usize) };
    }
    fn fixed(&self, at: u64) -> bool {
        self.0.iter().any(|version| version.fixed.contains(&at))
    }
    fn allocate(&mut self, size: u64, align: u64) -> Option<u64> {
        if size == 0 {
            return Some(align);
        }
        let layout = Layout::from_size_align(size as usize, align as usize).ok()?;
        // SAFETY: the size is not zero.
        let at = unsafe { System.alloc_zeroed(layout) };
        (!at.is_null()).then_some(at as u64)
    }
}

/// The lines of [`Version::tell`] by name.
fn line<'a>(told: &'a [(String, String)], name: &str) -> &'a str {
    &told.iter().find(|(other, _)| other == name).unwrap().1
}

#[test]
fn a_program_goes_on_with_its_values_in_another_shape_and_back() {
    let making = Making::new();
    let (base, before, after) = std::thread::scope(|scope| {
        let base = scope.spawn(|| making.started());
        let before = scope.spawn(|| making.sample("before", false, None));
        let after = making.sample("after", true, None);
        (base.join().unwrap(), before.join().unwrap(), after)
    });
    let link = |name: &str, moved: &[String]| {
        let script = linked_at(&base, SLOT, moved).unwrap();
        Elf::read(&making.sample(name, true, Some(&script))).unwrap()
    };
    // Statics that change their own shape need a place in the new code.
    let first = link("first.elf", &[]);
    let Err(moved) = Checked::new(&base, &first, HELD).unwrap() else {
        panic!("they cannot stay");
    };
    let readable: Vec<String> = moved.iter().map(|one| super::readable(one)).collect();
    assert_eq!(readable, ["live_sample::DESK", "live_sample::SAME"]);
    // So does one that the compiler wants on a rounder address.
    let count = base.symbols.iter().find(|one| one.name.ends_with("5COUNT"));
    let place = format!(". = MAX(., {:#x});", count.unwrap().address);
    let script = linked_at(&base, SLOT, &moved).unwrap();
    assert!(script.contains(&place));
    let script = script.replace(&place, &format!("{place} . = . + 8;"));
    let aligned = Elf::read(&making.sample("aligned.elf", true, Some(&script))).unwrap();
    let Err(more) = Checked::new(&base, &aligned, HELD).unwrap() else {
        panic!("it is not where it was");
    };
    assert_eq!(super::readable(&more[0]), "live_sample::COUNT");
    let live = link("live.elf", &moved);
    let Ok(checked) = Checked::new(&base, &live, HELD).unwrap() else {
        panic!("they have a place");
    };
    assert_eq!((checked.report.kept, checked.report.new), (1, 3));
    assert_eq!(
        checked.report.news,
        [
            "Desk に欄 colour が増えます（ソースに書いた値 から始まります）",
            "Walker に欄 far が増えます（0 から始まります）",
            "Window に欄 look が増えます（決めた値 から始まります）",
            "Window に欄 notes が増えます（空 から始まります）",
            "Window に欄 pace が増えます（決めた値 から始まります）",
            "Window の欄 old がなくなります",
        ]
    );

    let was = Version::new(&before, &base, checked.was);
    let now = Version::new(&after, &live, checked.now);
    let held = was.make();
    let old = was.tell(held);
    let mut there = Plan::new(&was.shapes, &now.shapes);
    assert_eq!(there.troubles(), Vec::<String>::new());
    let order = Order {
        state: Some(held),
        ..Order::default()
    };
    let done = carry(&there, &mut Here([&was, &now]), &order).unwrap();
    // What the main loop holds lies behind pointers and stays where it was.
    assert_eq!(done.state, Some(held));
    assert!(done.changed && done.restarted.is_empty(), "{done:?}");
    let new = now.tell(held);
    assert_eq!(new.len(), old.len() + 1);
    for (name, old) in &old {
        // Every window told the field that went, and tells those that came.
        let expected = match name.as_str() {
            "call" => "600".to_owned(),
            "rule" => "twice 800".to_owned(),
            _ => old.replace("(77)", "(1.5 New [])"),
        };
        assert_eq!(line(&new, name), expected, "{name}");
    }
    assert_eq!(line(&new, "colour"), "abcdef [0, 8, 0]");
    for name in ["one", "circle", "first"] {
        assert_eq!(line(&new, name), "true", "{name}");
    }

    // The newer version uses and frees what was made for it.
    now.work(held);
    let old = now.tell(held);
    let back = Plan::new(&now.shapes, &was.shapes);
    let strict = carry(&back, &mut Here([&was, &now]), &order).unwrap_err();
    assert!(strict.0.contains("新しい版にない選択肢 Loud"), "{strict:?}");
    assert_eq!(now.tell(held), old, "a refusal changes nothing");
    let order = Order {
        lenient: true,
        ..order
    };
    let done = carry(&back, &mut Here([&was, &now]), &order).unwrap();
    assert_eq!(
        done.restarted,
        [
            "主ループ > windows > mode: 新しい版にない選択肢 Loud です",
            "主ループ > windows > width: 値 1099511627776 が新しい幅に入りません",
        ]
    );
    let new = was.tell(held);
    for (name, new) in &new {
        let mut expected = line(&old, name).to_owned();
        for one in ["(1.5 New [])", "(2.5 Bright [1, 2, 3])"] {
            expected = expected.replace(one, "(0)");
        }
        // The first choice without a value, and zero.
        let expected = match name.as_str() {
            "call" => "6".to_owned(),
            "rule" => "twice 8".to_owned(),
            "windows" => expected
                .replace("w1:1:loud3", "w1:1:quiet")
                .replace("w3:1099511627776", "w3:0"),
            _ => expected,
        };
        assert_eq!(*new, expected, "{name}");
    }
    was.work(held);
    was.drop(held);
}
