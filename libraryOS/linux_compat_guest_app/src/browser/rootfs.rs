// Browser boot files and LinuxCompat endpoint.
use kagiroi_rt::ipc;
mod cap {
    pub type Capability = abi::capability::CapToken;
}
mod task {
    pub type WaitSet = abi::waitset::WaitSetFlags;
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    InvalidArgument,
    IOError,
}
pub type Result<T> = std::result::Result<T, Error>;
mod channels;
mod events;
use linux_compat::server::private_workspace;
mod workspace;
use channels::eventtx;
#[allow(dead_code)]
#[path = "../../../common/src/ipc/shm_ring.rs"]
mod shm_ring;
use std::cell::RefCell;
use std::collections::{BTreeSet, VecDeque};
use std::sync::OnceLock;

use abi::{
    boot_archive::{self as boot_archive_wire, Catalog, Record},
    boot_view as boot_view_wire, linux_rootfs_defaults as boot_defaults,
};
#[path = "../../../../kernel/src/cap/resource_authority_core.rs"]
mod authority;
#[allow(dead_code)]
#[path = "../../../linux_compat/build_support/boot_archive.rs"]
mod boot_archive;
#[allow(dead_code)]
#[path = "../../../linux_compat/build_support/boot_index.rs"]
mod boot_index;
#[path = "../../../ioos/src/elf/header.rs"]
mod header;
#[allow(dead_code)]
#[path = "../../../ioos/src/elf/stack_layout.rs"]
mod stack_layout;

struct BootRoot {
    archive: &'static [u8],
    names: Catalog<'static>,
}

impl BootRoot {
    fn data(&self, entry: &Record<'static>) -> Option<&'static [u8]> {
        if entry.archived {
            let start = usize::try_from(entry.offset).ok()?;
            let len = usize::try_from(entry.len).ok()?;
            self.archive.get(start..start.checked_add(len)?)
        } else {
            Some(entry.builtin.unwrap_or_default())
        }
    }
}

static GRANTS: std::sync::Mutex<BTreeSet<u32>> = std::sync::Mutex::new(BTreeSet::new());
static BOOT_BYTES: OnceLock<(Vec<u8>, Vec<u8>)> = OnceLock::new();
static ROOT: OnceLock<BootRoot> = OnceLock::new();
thread_local! {
    static UPLOAD: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
    static PATH: RefCell<[u8; 4096]> = const { RefCell::new([0; 4096]) };
    static ELF: RefCell<[u64; 5]> = const { RefCell::new([0; 5]) };
    static RESULT: RefCell<[u32; 3]> = const { RefCell::new([0; 3]) };
}

#[unsafe(no_mangle)]
pub extern "C" fn reserve_archive(bytes: usize) -> *mut u8 {
    if ROOT.get().is_some() || !(512..=512 * 1024 * 1024).contains(&bytes) {
        return std::ptr::null_mut();
    }
    UPLOAD.with_borrow_mut(|v| {
        if !v.is_empty() || v.try_reserve_exact(bytes).is_err() {
            return std::ptr::null_mut();
        }
        v.resize(bytes, 0);
        v.as_mut_ptr()
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn mount_archive() -> usize {
    let bytes = UPLOAD.take();
    if !bytes.starts_with(b"070701") {
        return 0;
    }
    let Ok(index) = boot_archive::compile(&mut std::io::Cursor::new(&bytes), 0) else {
        return 0;
    };
    if BOOT_BYTES.set((bytes, index)).is_err() {
        return 0;
    }
    let Some((archive, index)) = BOOT_BYTES.get() else {
        return 0;
    };
    let Some(names) = Catalog::new(index, archive.len()) else {
        return 0;
    };
    let count = names.records().count();
    ROOT.set(BootRoot { archive, names }).map_or(0, |()| count)
}

// Return the native IOOS app profile through the existing service scratch page.
#[unsafe(no_mangle)]
pub extern "C" fn gtk_launch_profile() -> usize {
    let config = ioos::oci::build_oci_user_config(abi::spawn::AppRuntimeProfile::GTK4_STRICT, None);
    PATH.with_borrow_mut(|page| {
        let Some(dst) = page.get_mut(..config.len()) else {
            return 0;
        };
        dst.copy_from_slice(config.as_bytes());
        dst.len()
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn path_buffer() -> *mut u8 {
    PATH.with_borrow_mut(|p| p.as_mut_ptr())
}

// The adapter owns the table. A child receives the read grant only from a
// live parent. The process CPU has no reference to this Wasm instance.
const ARCHIVE_RESOURCE: u32 = 1;
fn can_read(grants: &BTreeSet<u32>, pid: u32) -> bool {
    let owner = grants.get(&pid).copied().unwrap_or(0);
    let capability = grants
        .contains(&pid)
        .then_some(authority::ResourceCapabilityViewV1 {
            res_id: ARCHIVE_RESOURCE,
            rights: 1,
        });
    authority::resource_read_authorized(
        owner,
        pid,
        ROOT.get().is_some(),
        capability,
        ARCHIVE_RESOURCE,
        1,
    )
}
#[unsafe(no_mangle)]
pub extern "C" fn grant(parent: u32, child: u32) -> u32 {
    let mut grants = GRANTS.lock().unwrap();
    let admitted = if parent == 0 {
        child == workspace::SHELL_PID
            && grants.is_empty()
            && ROOT.get().is_some()
            && workspace::start(channels::generation())
    } else {
        abi::proc::is_dynamic_pid_v1(child) && can_read(&grants, parent)
    };
    u32::from(admitted && grants.insert(child))
}
#[unsafe(no_mangle)]
pub extern "C" fn release(pid: u32) {
    let mut g = GRANTS.lock().unwrap();
    g.remove(&pid);
    if g.is_empty() {
        workspace::finish();
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn elf_header(pid: u32, ptr: usize, len: usize) -> *const u64 {
    if !can_read(&GRANTS.lock().unwrap(), pid) {
        return std::ptr::null();
    }
    let Some(root) = ROOT.get() else {
        return std::ptr::null();
    };
    let data = root.archive;
    let Some(start) = ptr.checked_sub(data.as_ptr() as usize) else {
        return std::ptr::null();
    };
    let Some(bytes) = data.get(start..start.saturating_add(len)) else {
        return std::ptr::null();
    };
    let Some((kind, entry, off, sz, n)) = header::parse(bytes, Some(183)) else {
        return std::ptr::null();
    };
    ELF.with_borrow_mut(|v| {
        *v = [kind as u64, entry, off as u64, sz as u64, n as u64];
        v.as_ptr()
    })
}

const DIRECTORY_MODE: u32 = 0o040000;
const SYMLINK_MODE: u32 = 0o120000;

fn resolved_entry(root: &BootRoot, path: &str, follow: bool) -> Option<Record<'static>> {
    if !path.starts_with('/') || path.contains('\0') {
        return None;
    }
    let parts = |s: &str| {
        s.split('/')
            .filter(|v| !v.is_empty() && *v != ".")
            .map(str::to_owned)
            .collect::<VecDeque<_>>()
    };
    let mut todo = parts(path);
    let mut current = Vec::new();
    let mut links = 0;
    while let Some(part) = todo.pop_front() {
        if part == ".." {
            current.pop();
            continue;
        }
        current.push(part);
        let node = root.names.get(&format!("/{}", current.join("/")))?;
        if node.file_type() == SYMLINK_MODE && (follow || !todo.is_empty()) {
            links += 1;
            if links > 40 {
                return None;
            }
            let target = std::str::from_utf8(root.data(&node)?).ok()?;
            if target.is_empty() {
                return None;
            }
            current.pop();
            if target.starts_with('/') {
                current.clear();
            }
            let mut next = parts(target);
            next.append(&mut todo);
            todo = next;
        } else if !todo.is_empty() && node.file_type() != DIRECTORY_MODE {
            return None;
        }
    }
    root.names.get(&format!("/{}", current.join("/")))
}

// The mount is read-only. Resolve links component by component, including
// relative links and '..' after a link, against the guest root only.
#[unsafe(no_mangle)]
pub extern "C" fn lookup(pid: u32, length: usize, follow: u32) -> *const u32 {
    if !can_read(&GRANTS.lock().unwrap(), pid) {
        return std::ptr::null();
    }
    let result = PATH.with_borrow(|path| {
        let root = ROOT.get()?;
        let path = std::str::from_utf8(path.get(..length)?).ok()?;
        let node = resolved_entry(root, path, follow != 0)?;
        let data = root.data(&node)?;
        Some([
            node.mode | node.file_type(),
            data.as_ptr() as u32,
            data.len() as u32,
        ])
    });
    result.map_or(std::ptr::null(), |fields| {
        RESULT.with_borrow_mut(|v| {
            *v = fields;
            v.as_ptr()
        })
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn stack_layout(top: usize, pages: usize) -> *const u32 {
    stack_layout::LinuxStackLayout::for_target(top, pages).map_or(std::ptr::null(), |s| {
        RESULT.with_borrow_mut(|v| {
            *v = [s.start() as u32, s.end() as u32, s.top() as u32];
            v.as_ptr()
        })
    })
}

// Linux arm64 dirent64 records for this immutable directory.
thread_local! { static DIRECTORY: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) }; }
#[unsafe(no_mangle)]
pub extern "C" fn directory(pid: u32, length: usize) -> *const u32 {
    if !can_read(&GRANTS.lock().unwrap(), pid) {
        return std::ptr::null();
    }
    PATH.with_borrow(|raw| {
        let Some(root) = ROOT.get() else {
            return std::ptr::null();
        };
        let Some(path) = raw.get(..length).and_then(|b| std::str::from_utf8(b).ok()) else {
            return std::ptr::null();
        };
        let Some(dir) = resolved_entry(root, path, true) else {
            return std::ptr::null();
        };
        if dir.file_type() != DIRECTORY_MODE {
            return std::ptr::null();
        }
        let prefix = if dir.path == "/" {
            "/".into()
        } else {
            format!("{}/", dir.path)
        };
        DIRECTORY.with_borrow_mut(|buf| {
            buf.clear();
            let mut emit = |name: &str, kind: u8| {
                let start = buf.len();
                let len = (19 + name.len() + 1).next_multiple_of(8);
                buf.resize(start + len, 0);
                buf[start..start + 8].copy_from_slice(&((start + 1) as u64).to_le_bytes());
                buf[start + 8..start + 16].copy_from_slice(&((start + len) as u64).to_le_bytes());
                buf[start + 16..start + 18].copy_from_slice(&(len as u16).to_le_bytes());
                buf[start + 18] = kind;
                buf[start + 19..start + 19 + name.len()].copy_from_slice(name.as_bytes());
            };
            emit(".", 4);
            emit("..", 4);
            for node in root.names.from_path(&prefix) {
                let Some(child) = node.path.strip_prefix(&prefix) else {
                    break;
                };
                if child.is_empty() || child.contains('/') {
                    continue;
                }
                emit(child, (node.file_type() >> 12) as u8);
            }
            RESULT.with_borrow_mut(|v| {
                *v = [0, buf.as_ptr() as u32, buf.len() as u32];
                v.as_ptr()
            })
        })
    })
}
