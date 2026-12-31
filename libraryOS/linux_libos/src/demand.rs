//! Bounded hints for offline adaptation. Only an eligible absolute name
//! or an unsupported operation number, never argument vectors or data.
//! A hint confers no authority and cannot attest a program's success.

use core::sync::atomic::{AtomicU8, Ordering};

pub const ROW: usize = 264;
pub const DATA: u8 = 1;
pub const TOOL: u8 = 2;
pub const NO_SYS: u8 = 3;
pub const NOT_SUPPORTED: u8 = 4;
const SHARE: &[u8] = b"/usr/share/";
const TOOLS: &[u8] = b"/opt/kagiroi/pkg/trial/tools/";
const EXECVE: u64 = 221;
const EXECVEAT: u64 = 281;
const OPENAT: u64 = 56;
const FACCESSAT: u64 = 48;
const FACCESSAT2: u64 = 439;
const NEWFSTATAT: u64 = 79;
const STATX: u64 = 291;

pub fn lookup(nr: u64, a: u64, b: u64, flags: u64) -> Option<u64> {
    match nr {
        EXECVE => Some(a),
        EXECVEAT | NEWFSTATAT | STATX => Some(b),
        FACCESSAT | FACCESSAT2 if flags & 2 == 0 => Some(b),
        // Neither create nor truncate. Exclude O_TMPFILE as well.
        OPENAT if flags & (3 | 0o100 | 0o1000 | 0o20000000) == 0 => Some(b),
        _ => None,
    }
}

fn component(s: &[u8]) -> bool {
    !s.is_empty()
        && !s.starts_with(b".")
        && s.iter()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'.' | b'+' | b'-'))
}

pub fn row(nr: u64, ret: i64, path: &[u8]) -> Option<[u8; ROW]> {
    let (kind, name) = match ret {
        -38 => (NO_SYS, &[][..]),
        -95 => (NOT_SUPPORTED, &[][..]),
        -2 if lookup(nr, 0, 0, 0).is_some() => {
            if let Some(data) = path.strip_prefix(SHARE) {
                if matches!(nr, EXECVE | EXECVEAT)
                    || data.len() > 224
                    || !data.split(|c| *c == b'/').all(component)
                {
                    return None;
                }
                (DATA, data)
            } else {
                let tool = path.strip_prefix(TOOLS)?;
                if nr == OPENAT || tool.starts_with(b"-") || !component(tool) {
                    return None;
                }
                (TOOL, tool)
            }
        }
        _ => return None,
    };
    let mut out = [0u8; ROW];
    out[0..4].copy_from_slice(b"KDM\x01");
    out[4..6].copy_from_slice(&u16::try_from(nr).ok()?.to_le_bytes());
    out[6] = kind;
    out[7] = u8::try_from(name.len()).ok()?;
    out[8..8 + name.len()].copy_from_slice(name);
    Some(out)
}

/// A vfork child borrows a private slot until its parent resumes. It
/// cannot open the parent's log using a child's descriptor table. Publish
/// whole rows here, then consume them only after child release. A reader
/// must reject an overflow instead of certifying a spurious fixed point.
pub struct Deferred {
    count: AtomicU8,
    rows: [[AtomicU8; ROW]; 4],
}

impl Deferred {
    pub const EMPTY: Self = Self {
        count: AtomicU8::new(0),
        rows: [const { [const { AtomicU8::new(0) }; ROW] }; 4],
    };

    /// The sole task owning a live slot is its child.
    pub fn push(&self, raw: &[u8; ROW]) {
        let n = self.count.load(Ordering::Relaxed);
        if let Some(slot) = self.rows.get(n as usize) {
            for (to, byte) in slot.iter().zip(raw) {
                to.store(*byte, Ordering::Relaxed);
            }
        }
        self.count.store(n.saturating_add(1), Ordering::Release);
    }

    /// Invoked on the parent's stack before returning the slot to the pool.
    pub fn drain(&self, mut emit: impl FnMut(&[u8; ROW])) {
        let n = self.count.swap(0, Ordering::AcqRel) as usize;
        if n > self.rows.len() {
            let mut lost = [0; ROW];
            lost[..4].copy_from_slice(b"KDM\x01");
            lost[6] = 5;
            emit(&lost);
            return;
        }
        for slot in &self.rows[..n] {
            let raw = core::array::from_fn(|i| slot[i].load(Ordering::Relaxed));
            emit(&raw);
        }
    }

    pub fn clear(&self) {
        self.count.store(0, Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_is_relative_canonical_and_padded() {
        let raw = row(OPENAT, -2, b"/usr/share/scene/levels-2.txt").unwrap();
        assert_eq!(&raw[..8], b"KDM\x018\0\x01\x12");
        assert_eq!(&raw[8..26], b"scene/levels-2.txt");
        assert!(raw[26..].iter().all(|b| *b == 0));
        assert_eq!(lookup(EXECVE, 4, 9, 0), Some(4));
        assert_eq!(lookup(EXECVEAT, 4, 9, 0), Some(9));
        for nr in [NEWFSTATAT, FACCESSAT, FACCESSAT2, STATX, EXECVE, EXECVEAT] {
            let raw = row(nr, -2, b"/opt/kagiroi/pkg/trial/tools/run-1").unwrap();
            assert_eq!(raw[6], TOOL);
            assert_eq!(&raw[8..13], b"run-1");
        }
    }

    #[test]
    fn unrelated_names_writes_and_non_lookup_failures_are_excluded() {
        for path in [
            b"/etc/input".as_slice(),
            b"/usr/share",
            b"/usr/share/",
            b"./usr/share/1",
            b"/usr/share/../x",
            b"/usr/share/x//a",
            b"/usr/share/x/.a",
            b"/usr/share/\xff",
            b"/usr/share/x/../a",
            b"/opt/kagiroi/pkg/trial/tools/1/2",
        ] {
            assert_eq!(row(NEWFSTATAT, -2, path), None);
        }
        assert_eq!(row(EXECVE, -2, b"/usr/share/a/b"), None);
        assert_eq!(row(OPENAT, -2, b"/opt/kagiroi/pkg/trial/tools/a"), None);
        for ret in [0, 3, -1, -13, -110] {
            assert_eq!(row(OPENAT, ret, b"/usr/share/scene/input.dat"), None);
        }
        for flags in [1, 2, 3, 0o100, 0o1000, 0o20000000] {
            assert_eq!(lookup(OPENAT, 0, 1, flags), None);
        }
        assert_eq!(lookup(FACCESSAT2, 0, 1, 2), None);
        assert_eq!(lookup(35, 0, 1, 0), None);
        assert_eq!(row(35, -2, b"/usr/share/a/b"), None);
    }

    #[test]
    fn child_exec_misses_are_delivered_once_and_do_not_cross_a_fork() {
        let q = Deferred::EMPTY;
        let r = row(EXECVE, -2, b"/opt/kagiroi/pkg/trial/tools/read1").unwrap();
        let s = row(EXECVEAT, -2, b"/opt/kagiroi/pkg/trial/tools/read2").unwrap();
        assert!(row(EXECVE, -2, b"/opt/kagiroi/pkg/trial/tools/-skip").is_none());
        q.push(&r);
        q.push(&s);
        let mut count = 0;
        q.drain(|record| {
            assert_eq!(record, if count == 0 { &r } else { &s });
            count += 1;
        });
        assert_eq!(count, 2);
        q.drain(|_| panic!("duplicate"));
        q.push(&r);
        q.clear();
        q.drain(|_| panic!("crossed fork"));
        for _ in 0..257 {
            q.push(&s);
        }
        q.drain(|lost| {
            assert_eq!(&lost[..8], b"KDM\x01\0\0\x05\0");
            count += 1;
        });
        assert_eq!(count, 3);
        q.drain(|_| panic!("duplicate overflow"));
    }

    #[test]
    fn missing_operations_have_no_argument_payload() {
        for (errno, kind) in [(-38, NO_SYS), (-95, NOT_SUPPORTED)] {
            let r = row(450, errno, b"/usr/share/a/b").unwrap();
            assert_eq!(r[6], kind);
            assert!(r[7..].iter().all(|b| *b == 0));
            assert_eq!(row(65536, errno, b""), None);
        }
    }
}
