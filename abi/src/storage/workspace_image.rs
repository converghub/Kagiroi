//! On-media rootfs input and immutable candidate emitted by one private build
//! workspace. The boot supervisor independently hashes the retained pages.
use super::{
    build_volume::{BuildVolume, EXTENT_BYTES, HEADER_LBA, SECTOR},
    workspace_pages::{DATA_LBA, PAGE},
};
use sha2::{Digest, Sha256};

pub const IMAGE_SLOTS: u32 =
    ((crate::linux_workspace::DISK_WORKSPACE_BYTES as u64 + (256 << 20)) / PAGE as u64) as u32;
pub const ARTIFACT_MAX: u64 = EXTENT_BYTES;
pub const MAP_LBA: u64 = DATA_LBA + IMAGE_SLOTS as u64 * (PAGE / SECTOR) as u64;
pub const MAP_ENTRIES: usize = PAGE / 8;
pub const INPUT_LBA: u64 = MAP_LBA + ARTIFACT_MAX / PAGE as u64 * 8 / SECTOR as u64;
pub const DISK_BYTES: u64 = INPUT_LBA * SECTOR as u64 + EXTENT_BYTES;
pub const INPUT_HEADER_LBA: u64 = HEADER_LBA + 1;
pub const COMMIT_LBA: u64 = HEADER_LBA + 2;
pub const HOLE: u32 = u32::MAX;
/// The low bits index the immutable input of this exact build volume.
pub const INPUT_PAGE: u32 = 1 << 31;
const _: () = assert!(IMAGE_SLOTS < INPUT_PAGE && EXTENT_BYTES / (PAGE as u64) < INPUT_PAGE as u64);

pub const BEGIN: u32 = super::workspace_pages::Operation::BeginImage as u32;
pub const MAP: u32 = super::workspace_pages::Operation::MapImage as u32;
pub const SEAL: u32 = super::workspace_pages::Operation::SealImage as u32;
pub const READ_INPUT: u32 = super::workspace_pages::Operation::ReadInput as u32;
pub const READ_PARENT: u32 = super::workspace_pages::Operation::ReadParent as u32;
pub const PARENT_LBA: u64 = HEADER_LBA + 3;
pub const PARENT_NAME: &[u8] = b".kagiroi-boot-parent";

/// Host-observed running kernel and the name of this single build input.
/// It identifies a possible parent. It grants no selection or promotion right.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct BootParent {
    pub kernel_elf_sha256: [u8; 32],
    pub build_name: [u8; 32],
    pub source: BuildSource,
}

/// Bounded local build experiments. No selector authorizes a boot or promotion.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum BuildSource {
    Original = 0,
    OneProcess = 1,
    TwoProcesses = 2,
    CompileProbe = 3,
    CodegenDiagnostic = 4,
    /// Build the original base group, then edit only DiagnosticsOS in place.
    EditOneProcess = 5,
    /// Stop at the edited DiagnosticsOS pair. No kernel or boot proposal.
    EditService = 6,
    /// Carry the guest-generated updater in the next self-host launcher.
    EvolveUpdater = 16,
    /// Generate a new capability for the guest updater.
    EvolveFeatures = 32,
    /// Rebuild the parent's feature program without adding a capability.
    ReplayFeatures = 33,
    /// Extend a complete data repair program to handle lost repair fragments too.
    ExtendRecovery = 48,
    /// Test a supervisor handoff and rollback on a fresh private volume.
    SwapSupervisor = 64,
    /// Synthesize and exercise a fixed-width KEX serializer in this build.
    EvolvePacker = 80,
    /// Reconstruct the parent's packer without changing its source.
    ReplayPacker = 81,
}
impl BuildSource {
    pub fn decode_parent(magic: &[u8], tag: u8) -> Option<Self> {
        match (magic, tag) {
            (b"KGBP0001", _) => Some(Self::Original),
            (b"KGBP0002", 1) => Some(Self::OneProcess),
            (b"KGBP0002", 2) => Some(Self::TwoProcesses),
            (b"KGBP0002", 3) => Some(Self::CompileProbe),
            (b"KGBP0002", 4) => Some(Self::CodegenDiagnostic),
            (b"KGBP0002", 5) => Some(Self::EditOneProcess),
            (b"KGBP0002", 6) => Some(Self::EditService),
            (b"KGBP0002", 16) => Some(Self::EvolveUpdater),
            (b"KGBP0002", 32) => Some(Self::EvolveFeatures),
            (b"KGBP0002", 33) => Some(Self::ReplayFeatures),
            (b"KGBP0002", 48) => Some(Self::ExtendRecovery),
            (b"KGBP0002", 64) => Some(Self::SwapSupervisor),
            (b"KGBP0002", 80) => Some(Self::EvolvePacker),
            (b"KGBP0002", 81) => Some(Self::ReplayPacker),
            _ => None,
        }
    }
}
impl BootParent {
    pub fn encode(self, input: BuildVolume) -> [u8; SECTOR] {
        let mut raw = [0; SECTOR];
        let original = self.source == BuildSource::Original;
        raw[..8].copy_from_slice(if original { b"KGBP0001" } else { b"KGBP0002" });
        raw[8..40].copy_from_slice(&self.kernel_elf_sha256);
        raw[40..72].copy_from_slice(&self.build_name);
        let end = if original {
            72
        } else {
            raw[72] = self.source as u8;
            73
        };
        raw[end..end + 32].copy_from_slice(&Sha256::digest(input.encode()));
        let hash = Sha256::digest(&raw[..end + 32]);
        raw[end + 32..end + 64].copy_from_slice(&hash);
        raw
    }
    pub fn decode(raw: &[u8], input: BuildVolume) -> Option<Self> {
        let value = Self {
            kernel_elf_sha256: raw.get(8..40)?.try_into().ok()?,
            build_name: input.name,
            source: BuildSource::decode_parent(raw.get(..8)?, *raw.get(72)?)?,
        };
        (value.kernel_elf_sha256 != [0; 32] && value.encode(input).as_slice() == raw)
            .then_some(value)
    }
}
pub const OUTPUT_NAME: &[u8] = b".kagiroi-candidate";
pub const INPUT_NAME: &[u8] = b".kagiroi-rootfs.cpio";

pub fn header() -> [u8; SECTOR] {
    let mut h = [0; SECTOR];
    h[..8].copy_from_slice(b"KGWSI001");
    h[8..16].copy_from_slice(&DISK_BYTES.to_le_bytes());
    h[16..24].copy_from_slice(&INPUT_LBA.to_le_bytes());
    h
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Entry {
    pub slot: u32,
    pub valid: u16,
}
impl Entry {
    pub fn encode(self) -> [u8; 8] {
        let mut b = [0; 8];
        b[..4].copy_from_slice(&self.slot.to_le_bytes());
        b[4..6].copy_from_slice(&self.valid.to_le_bytes());
        b
    }
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        Self::decode_for_input(bytes, 0)
    }
    pub fn decode_for_input(bytes: &[u8], input_bytes: u64) -> Option<Self> {
        let e = Self {
            slot: u32::from_le_bytes(bytes.get(..4)?.try_into().ok()?),
            valid: u16::from_le_bytes(bytes.get(4..6)?.try_into().ok()?),
        };
        (((e.slot == HOLE && e.valid == 0)
            || (e.slot < IMAGE_SLOTS && usize::from(e.valid) <= PAGE)
            || (e.slot & INPUT_PAGE != 0
                && e.slot != HOLE
                && (1..=PAGE).contains(&usize::from(e.valid))
                && u64::from(e.slot ^ INPUT_PAGE) * PAGE as u64 + u64::from(e.valid)
                    <= input_bytes.min(EXTENT_BYTES)))
            && bytes == e.encode())
        .then_some(e)
    }
}

/// Physical pages that can be fetched together. Only complete, consecutive
/// slots coalesce. A short page or hole supplies its own logical zero suffix.
pub struct PageRun {
    pub slot: u32,
    pub pages: usize,
    pub logical_bytes: usize,
    pub valid_bytes: usize,
}

impl PageRun {
    /// Only map entries validated against the mounted input may reach a read.
    pub fn first_lba(&self) -> Option<u64> {
        if self.slot == HOLE {
            return None;
        }
        let (base, slot) = if self.slot & INPUT_PAGE == 0 {
            (DATA_LBA, self.slot)
        } else {
            (INPUT_LBA, self.slot ^ INPUT_PAGE)
        };
        Some(base + u64::from(slot) * (PAGE / SECTOR) as u64)
    }
}

/// Consume the first run of the unprocessed part of a map block. Both the
/// producer and the independent reader decode every entry they consume.
pub fn first_page_run(entries: &[u8], remaining: usize, limit: usize) -> Option<PageRun> {
    first_page_run_for_input(entries, remaining, limit, 0)
}

pub fn first_page_run_for_input(
    entries: &[u8],
    remaining: usize,
    limit: usize,
    input_bytes: u64,
) -> Option<PageRun> {
    if remaining == 0 || limit == 0 {
        return None;
    }
    let first = Entry::decode_for_input(entries.get(..8)?, input_bytes)?;
    let mut pages = 1;
    if usize::from(first.valid) == PAGE {
        let count = remaining.div_ceil(PAGE).min(limit);
        for raw in entries[8..].chunks_exact(8).take(count - 1) {
            let next = Entry::decode_for_input(raw, input_bytes)?;
            if first.slot.checked_add(pages as u32) != Some(next.slot)
                || usize::from(next.valid) != PAGE
            {
                break;
            }
            pages += 1;
        }
    }
    let logical_bytes = remaining.min(pages * PAGE);
    let valid_bytes = if pages == 1 {
        logical_bytes.min(usize::from(first.valid))
    } else {
        logical_bytes
    };
    Some(PageRun {
        slot: first.slot,
        pages,
        logical_bytes,
        valid_bytes,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Commit {
    pub input: BuildVolume,
    pub workspace: crate::linux_workspace::WorkspaceIdentity,
    pub bytes: u64,
    pub artifact_sha256: [u8; 32],
    pub map_sha256: [u8; 32],
}
impl Commit {
    pub fn encode(self) -> [u8; SECTOR] {
        let mut h = [0; SECTOR];
        h[..8].copy_from_slice(b"KGWSC001");
        h[8..40].copy_from_slice(&Sha256::digest(self.input.encode()));
        h[40..44].copy_from_slice(&self.workspace.root_pid.to_le_bytes());
        h[44..48].copy_from_slice(&self.workspace.fs_namespace.to_le_bytes());
        h[48..56].copy_from_slice(&self.workspace.generation.to_le_bytes());
        h[56..64].copy_from_slice(&self.bytes.to_le_bytes());
        h[64..96].copy_from_slice(&self.artifact_sha256);
        h[96..128].copy_from_slice(&self.map_sha256);
        let checksum = Sha256::digest(&h[..128]);
        h[128..160].copy_from_slice(&checksum);
        h
    }
    pub fn decode(h: &[u8], input: BuildVolume) -> Option<Self> {
        let h: &[u8; SECTOR] = h.try_into().ok()?;
        let out = Self {
            input,
            workspace: crate::linux_workspace::WorkspaceIdentity {
                root_pid: u32::from_le_bytes(h[40..44].try_into().ok()?),
                fs_namespace: u32::from_le_bytes(h[44..48].try_into().ok()?),
                generation: u64::from_le_bytes(h[48..56].try_into().ok()?),
            },
            bytes: u64::from_le_bytes(h[56..64].try_into().ok()?),
            artifact_sha256: h[64..96].try_into().ok()?,
            map_sha256: h[96..128].try_into().ok()?,
        };
        (out.workspace.valid() && (1..=ARTIFACT_MAX).contains(&out.bytes) && *h == out.encode())
            .then_some(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn referenced_input_is_bounded_by_the_exact_volume_and_never_joins_writer_slots() {
        let make = |index, valid| {
            Entry {
                slot: INPUT_PAGE | index,
                valid,
            }
            .encode()
        };
        let pages = [make(0, PAGE as u16), make(1, PAGE as u16)].concat();
        let size = (2 * PAGE) as u64;
        let run = first_page_run_for_input(&pages, 2 * PAGE, 8, size).unwrap();
        assert_eq!((run.pages, run.first_lba()), (2, Some(INPUT_LBA)));
        assert!(first_page_run_for_input(&pages, 2 * PAGE, 8, size - 1).is_none());
        assert!(Entry::decode_for_input(&make(1, 1), PAGE as u64).is_none());
        assert!(Entry::decode_for_input(&make(1, 1), PAGE as u64 + 1).is_some());
        assert!(Entry::decode_for_input(&make(0, 0), size).is_none());
        assert!(Entry::decode_for_input(&make(0, 1), 0).is_none());
    }
    #[test]
    fn parent_binds_the_outer_kernel_and_exact_disposable_build() {
        let input = BuildVolume {
            name: [b'a'; 32],
            bytes: 512,
            digest: [2; 32],
        };
        let parent = BootParent {
            kernel_elf_sha256: [3; 32],
            build_name: input.name,
            source: BuildSource::Original,
        };
        let original = parent.encode(input);
        assert_eq!(BootParent::decode(&original, input), Some(parent));
        for source in [
            BuildSource::OneProcess,
            BuildSource::TwoProcesses,
            BuildSource::CompileProbe,
            BuildSource::CodegenDiagnostic,
            BuildSource::EditOneProcess,
            BuildSource::EditService,
            BuildSource::EvolveUpdater,
            BuildSource::EvolveFeatures,
            BuildSource::ReplayFeatures,
            BuildSource::ExtendRecovery,
            BuildSource::SwapSupervisor,
            BuildSource::EvolvePacker,
            BuildSource::ReplayPacker,
        ] {
            let selected = BootParent { source, ..parent };
            let mut bytes = selected.encode(input);
            assert_eq!(BootParent::decode(&bytes, input), Some(selected));
            bytes[72] ^= 1;
            assert!(BootParent::decode(&bytes, input).is_none());
        }
        for tag in [7, 17, 31, 34, 79, 82, u8::MAX] {
            assert_eq!(BuildSource::decode_parent(b"KGBP0002", tag), None);
        }
        let mut modified = original;
        modified[16] ^= 1;
        assert!(BootParent::decode(&modified, input).is_none());
        assert!(
            BootParent::decode(
                &original,
                BuildVolume {
                    name: [b'b'; 32],
                    ..input
                }
            )
            .is_none()
        );
        assert!(
            BootParent::decode(
                &original,
                BuildVolume {
                    digest: [7; 32],
                    ..input
                }
            )
            .is_none()
        );
    }
}
