//! Optional startup observation for a signed native guest. Only the loader can
//! fill the initial value before the process's first instruction. The ordinary
//! load path maps and copies every segment before this observation is published.
use super::*;

const TAG: [u8; 16] = *b"KEXLOADv1-RECORD";

#[repr(C, align(8))]
#[derive(Clone, Copy)]
pub struct LoadReceipt {
    tag: [u8; 16],
    pub signed_digest: [u8; 32],
    pub pid: u64,
    pub spawn_seq: u64,
    pub base: u64,
    pub file_bytes: u64,
    pub memory_bytes: u64,
    pub perm: u64,
}

impl LoadReceipt {
    pub const EMPTY: Self = Self {
        tag: TAG,
        signed_digest: [0; 32],
        pid: 0,
        spawn_seq: 0,
        base: 0,
        file_bytes: 0,
        memory_bytes: 0,
        perm: 0,
    };
    pub fn covers(&self, pid: u32, entry: u64, bytes: u64) -> bool {
        self.tag == TAG
            && self.pid == u64::from(pid)
            && self.spawn_seq != 0
            && self.perm == u64::from(KEX_SEG_PERM_R | KEX_SEG_PERM_X)
            && self.memory_bytes >= self.file_bytes
            && self.signed_digest != [0; 32]
            && entry >= self.base
            && bytes > 0
            && entry
                .checked_sub(self.base)
                .and_then(|offset| offset.checked_add(bytes))
                .is_some_and(|end| end <= self.file_bytes)
    }
    fn bytes(&self) -> &[u8] {
        // Layout contains only byte arrays and aligned u64s, with no padding.
        const {
            assert!(core::mem::size_of::<LoadReceipt>() == 96);
        }
        unsafe { core::slice::from_raw_parts(core::ptr::from_ref(self).cast(), 96) }
    }
}

// A v1 record covers exactly one range. A distinct, explicit v2 marker
// authorizes the loader to write two separate ranges into one signed slot.
// Never represent the gap (rodata or unmapped pages) as executable.
const PAIR_TAG: [u8; 16] = *b"KEXLOADv2-RECORD";

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Range {
    base: u64,
    file_bytes: u64,
    memory_bytes: u64,
    perm: u64,
}

impl Range {
    const EMPTY: Self = Self {
        base: 0,
        file_bytes: 0,
        memory_bytes: 0,
        perm: 0,
    };
    fn rx(self) -> bool {
        self.base.is_multiple_of(PAGE_SIZE as u64)
            && self.file_bytes > PAGE_SIZE as u64
            && self.file_bytes == self.memory_bytes
            && self
                .base
                .checked_add(self.memory_bytes)
                .is_some_and(|n| n <= CANONICAL_LOW_END)
            && self.perm == u64::from(KEX_SEG_PERM_R | KEX_SEG_PERM_X)
    }
}

#[repr(C, align(8))]
#[derive(Clone, Copy)]
pub struct PairedLoadReceipt {
    tag: [u8; 16],
    digest: [u8; 32],
    pid: u64,
    sequence: u64,
    ranges: [Range; 2],
}
impl PairedLoadReceipt {
    pub const EMPTY: Self = Self {
        tag: PAIR_TAG,
        digest: [0; 32],
        pid: 0,
        sequence: 0,
        ranges: [Range::EMPTY; 2],
    };
    fn bytes(&self) -> &[u8] {
        const {
            assert!(core::mem::size_of::<Self>() == 128);
        }
        // SAFETY: repr(C), only initialized byte arrays and aligned u64s.
        unsafe { core::slice::from_raw_parts(core::ptr::from_ref(self).cast(), 128) }
    }
    fn valid(&self) -> bool {
        let [first, second] = self.ranges;
        self.tag == PAIR_TAG
            && self.digest != [0; 32]
            && self.pid != 0
            && self.sequence != 0
            && first.rx()
            && second.rx()
            && first.memory_bytes == second.memory_bytes
            && first.base + first.memory_bytes <= second.base
    }
    /// Project a v1 observation for a single call in one of the two loads.
    pub fn covering(&self, pid: u32, entry: u64, len: u64) -> Option<LoadReceipt> {
        if !self.valid() {
            return None;
        }
        self.ranges.iter().find_map(|r| {
            let one = LoadReceipt {
                signed_digest: self.digest,
                pid: self.pid,
                spawn_seq: self.sequence,
                base: r.base,
                file_bytes: r.file_bytes,
                memory_bytes: r.memory_bytes,
                perm: r.perm,
                ..LoadReceipt::EMPTY
            };
            one.covers(pid, entry, len).then_some(one)
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Slot {
    Single(usize),
    Pair(usize),
}

fn find_slot(slot: &mut Option<Slot>, base: u64, file: &[u8]) -> Result<()> {
    let first = (base.wrapping_neg() & 7) as usize;
    for (i, word) in file
        .get(first..)
        .unwrap_or_default()
        .chunks_exact(8)
        .enumerate()
    {
        if word != &TAG[..8] {
            continue;
        }
        let offset = first + i * 8;
        let address = (base as usize)
            .checked_add(offset)
            .ok_or(Error::InvalidArgument)?;
        let rest = &file[offset..];
        let found = if rest.starts_with(LoadReceipt::EMPTY.bytes()) {
            Slot::Single(address)
        } else if rest.starts_with(PairedLoadReceipt::EMPTY.bytes()) {
            Slot::Pair(address)
        } else if rest.starts_with(&PAIR_TAG) {
            return Err(Error::InvalidArgument);
        } else {
            continue;
        };
        if slot.replace(found).is_some() {
            return Err(Error::InvalidArgument);
        }
    }
    Ok(())
}

fn receipt_slot(view: &KexView<'_>) -> Result<Option<Slot>> {
    let mut slot = None;
    for seg in view
        .segments()
        .filter(|s| s.kind == KEX_SEG_KIND_DATA && s.perm == KEX_SEG_PERM_R | KEX_SEG_PERM_W)
    {
        let file = &view.bytes[seg.fileoff as usize..][..seg.filesz as usize];
        find_slot(&mut slot, seg.vaddr, file)?;
    }
    Ok(slot)
}

enum Observation {
    Single(LoadReceipt),
    Pair(PairedLoadReceipt),
}

fn observe(
    slot: Slot,
    segments: impl Iterator<Item = KexSegmentDesc>,
    entry: u64,
    pid: u32,
    seq: u64,
    digest: [u8; 32],
) -> Result<Observation> {
    let mut rx = segments.filter(|seg| seg.perm & KEX_SEG_PERM_X != 0);
    let first = rx.next().ok_or(Error::InvalidArgument)?;
    if first.kind != KEX_SEG_KIND_CODE
        || first.perm != KEX_SEG_PERM_R | KEX_SEG_PERM_X
        || seq == 0
        || pid == 0
        || digest == [0; 32]
    {
        return Err(Error::InvalidArgument);
    }
    match slot {
        Slot::Single(_) => {
            if rx.next().is_some() {
                return Err(Error::InvalidArgument);
            }
            Ok(Observation::Single(LoadReceipt {
                signed_digest: digest,
                pid: u64::from(pid),
                spawn_seq: seq,
                base: first.vaddr,
                file_bytes: first.filesz,
                memory_bytes: first.memsz,
                perm: u64::from(first.perm),
                ..LoadReceipt::EMPTY
            }))
        }
        Slot::Pair(_) => {
            let second = rx.next().ok_or(Error::InvalidArgument)?;
            if !cfg!(debug_assertions)
                || entry != first.vaddr
                || second.kind != KEX_SEG_KIND_CODE
                || rx.next().is_some()
            {
                return Err(Error::InvalidArgument);
            }
            let ranges = [first, second].map(|s| Range {
                base: s.vaddr,
                file_bytes: s.filesz,
                memory_bytes: s.memsz,
                perm: u64::from(s.perm),
            });
            let pair = PairedLoadReceipt {
                digest,
                pid: u64::from(pid),
                sequence: seq,
                ranges,
                ..PairedLoadReceipt::EMPTY
            };
            if !pair.valid() {
                return Err(Error::InvalidArgument);
            }
            Ok(Observation::Pair(pair))
        }
    }
}

/// Published before the reserved process's first instruction, after all
/// image copies. Write only to the one explicit slot in signed initial data.
pub fn publish_loaded_rx(proc: &ProcCap, view: &KexView<'_>, seq: u64) -> Result<()> {
    let Some(slot) = receipt_slot(view)? else {
        return Ok(());
    };
    verify_integrity(view, IntegrityPolicy::REQUIRE_HASH_AND_SIG, None)
        .map_err(|_| Error::InvalidArgument)?;
    let hash = view.hash_desc.ok_or(Error::InvalidArgument)?.digest_off as usize;
    let digest = view.bytes[hash..hash + 32]
        .try_into()
        .map_err(|_| Error::InvalidArgument)?;
    let observation = observe(
        slot,
        view.segments(),
        view.header.entry_vaddr,
        proc.pid(),
        seq,
        digest,
    )?;
    let address = match slot {
        Slot::Single(a) | Slot::Pair(a) => a,
    };
    let bytes = match &observation {
        Observation::Single(s) => s.bytes(),
        Observation::Pair(p) => p.bytes(),
    };
    let copied = lc_kex::exo_memcpy(
        proc.root_authority(),
        address,
        bytes.as_ptr() as usize,
        bytes.len(),
    )?;
    if copied != bytes.len() {
        return Err(Error::IOError);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn rx(base: u64) -> KexSegmentDesc {
        KexSegmentDesc {
            vaddr: base,
            memsz: 0x2200,
            filesz: 0x2200,
            fileoff: 0,
            perm: KEX_SEG_PERM_R | KEX_SEG_PERM_X,
            kind: KEX_SEG_KIND_CODE,
            align_log2: 12,
            flags: 0,
            reserved: 0,
        }
    }
    #[test]
    fn signed_load_slot_is_unique_aligned_and_complete() {
        let mut slot = None;
        let bytes = PairedLoadReceipt::EMPTY;
        find_slot(&mut slot, 16, bytes.bytes()).unwrap();
        assert_eq!(slot, Some(Slot::Pair(16)));
        assert!(find_slot(&mut slot, 144, LoadReceipt::EMPTY.bytes()).is_err());
        assert!(find_slot(&mut None, 16, &bytes.bytes()[..127]).is_err());
        let mut dirty = bytes;
        dirty.pid = 2;
        assert!(find_slot(&mut None, 16, dirty.bytes()).is_err());
        let mut a = None;
        find_slot(&mut a, 9, bytes.bytes()).unwrap();
        assert_eq!(a, None);
        find_slot(&mut a, 16, LoadReceipt::EMPTY.bytes()).unwrap();
        assert_eq!(a, Some(Slot::Single(16)));
        assert!(find_slot(&mut a, 16, LoadReceipt::EMPTY.bytes()).is_err());
    }
    #[test]
    fn two_rx_loads_still_fail_v1_and_v2_never_covers_the_gap() {
        let (a, b) = (rx(0x3000000), rx(0x5000000));
        let check = |slot: Slot, rows: &[KexSegmentDesc]| {
            observe(slot, rows.iter().copied(), a.vaddr, 2, 3, [1; 32])
        };
        let single = Slot::Single(8);
        let pair = Slot::Pair(8);
        assert!(check(single, &[a]).is_ok());
        assert!(check(single, &[a, b]).is_err());
        for bad in [
            &[a][..],
            &[a, a],
            &[b, a],
            &[a, b, b],
            &[a, rx(a.vaddr + 4096)],
        ] {
            assert!(check(pair, bad).is_err());
        }
        for bad in [
            KexSegmentDesc {
                perm: b.perm | KEX_SEG_PERM_W,
                ..b
            },
            KexSegmentDesc {
                kind: KEX_SEG_KIND_DATA,
                ..b
            },
            KexSegmentDesc {
                filesz: b.filesz - 1,
                ..b
            },
            KexSegmentDesc {
                memsz: b.memsz + 1,
                ..b
            },
        ] {
            assert!(check(pair, &[a, bad]).is_err());
        }
        if !cfg!(debug_assertions) {
            assert!(check(pair, &[a, b]).is_err());
            return;
        }
        let Observation::Pair(receipt) = check(pair, &[a, b]).unwrap() else {
            panic!("missing pair")
        };
        for base in [a.vaddr, b.vaddr] {
            let r = receipt.covering(2, base, 0x2200).unwrap();
            assert_eq!((r.signed_digest, r.spawn_seq, r.base), ([1; 32], 3, base));
            assert!(receipt.covering(2, base + 0x21ff, 2).is_none());
            assert!(receipt.covering(2, base + 1, 0).is_none());
            assert!(receipt.covering(1, base, 4).is_none());
        }
        assert!(receipt.covering(2, 0x4000000, 4).is_none());
        assert!(
            receipt
                .covering(2, a.vaddr, b.vaddr - a.vaddr + 1)
                .is_none()
        );
        assert!(receipt.covering(2, u64::MAX, 2).is_none());
    }
}
