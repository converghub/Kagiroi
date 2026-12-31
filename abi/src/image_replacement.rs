//! Wire formats for a caller-owned unpublished process image.
//!
//! The libOS selects the image and interprets Linux exec arguments. The
//! kernel checks the staged mappings, binds any delegated builder to an
//! exact ticket, and exchanges the roots only after its commit checks.

use sha2::{Digest, Sha256};

pub const MAX_ARGV_BYTES_V2: usize = 8192;
pub const MAX_ENV_BYTES_V1: usize = 8192;
pub const MAX_PATH_BYTES_V1: usize = 4096;
pub const DELIVERY_BYTES_V2: usize = 192;
pub const COMMIT_RECEIPT_BYTES_V1: usize = 256;
pub const OP_BEGIN_V1: u64 = 3;
pub const OP_FINISH_IMAGE_V1: u64 = 6;
/// Operation number found in pre-transition diagnostic snapshots.
pub const OP_COMMIT_V1: u64 = 7;
pub const OP_ABORT_V1: u64 = 8;
pub const OP_APPLY_IMAGE_BATCH_V1: u64 = 9;
pub const MAX_IMAGE_BATCH_BYTES_V1: usize = 65_536;
pub const MAX_IMAGE_BATCH_MUTATIONS_V1: usize = 16;
pub const MAX_IMAGE_BATCH_WRITE_BYTES_V1: usize = 4096;
const IMAGE_BATCH_HEADER_BYTES_V1: usize = 16;
const IMAGE_BATCH_DESCRIPTOR_BYTES_V1: usize = 24;
pub const IMAGE_BATCH_PREFIX_BYTES_V1: usize =
    IMAGE_BATCH_HEADER_BYTES_V1 + MAX_IMAGE_BATCH_MUTATIONS_V1 * IMAGE_BATCH_DESCRIPTOR_BYTES_V1;
/// Fixed global KernelFs view exported by SYS_EXO_ROOTFS_READ_AT. This is a
/// comparison identifier, never a namespace or filesystem capability.
pub const ROOTFS_VIEW_KERNEL_GLOBAL_V1: u64 = 1;
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RequestBindingV1 {
    pub full_pid: u32,
    pub consumer_pid: u32,
    pub consumer_lease: u64,
    pub request_seq: u64,
    pub delivery_seq: u64,
    pub request_digest: [u8; 32],
    pub delivery_digest: [u8; 32],
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum InputErrorV1 {
    Shape,
    Identity,
    TooLong,
    Digest,
}

fn put16(bytes: &mut [u8], offset: usize, value: usize) -> Result<(), InputErrorV1> {
    let value = u16::try_from(value).map_err(|_| InputErrorV1::TooLong)?;
    bytes[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
    Ok(())
}
fn put32(bytes: &mut [u8], offset: usize, value: u32) {
    bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}
fn put64(bytes: &mut [u8], offset: usize, value: u64) {
    bytes[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
}
fn get16(bytes: &[u8], offset: usize) -> usize {
    usize::from(u16::from_le_bytes(
        bytes[offset..offset + 2].try_into().unwrap(),
    ))
}
fn get32(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
}
fn get64(bytes: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes(bytes[offset..offset + 8].try_into().unwrap())
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ImageBatchErrorV1 {
    Shape,
    Mutation,
    Full,
}

/// A Map descriptor with this value allocates one initial stack page (RW).
/// Only the retained image builder interprets this value; it is not an EL0 permission.
pub const INITIAL_STACK_MAP_RW_V1: u32 = 0x100 | 3;
/// Leave at least 2 MiB for the program below the startup vectors, strings
/// and alignment. The initial stack is allocated eagerly in 4 KiB pages.
pub const INITIAL_STACK_PAGES_V1: usize = 768;

/// Ordered bytes for a retained unpublished image; never image authority.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ImageMutationV1<'a> {
    Map {
        address: u64,
        permissions: u32,
    },
    Write {
        address: u64,
        bytes: &'a [u8],
    },
    /// Server form only. Read-only (1) or read-execute (5) pages of the main
    /// executable already pinned by the candidate grant.
    MapBoot {
        address: u64,
        permissions: u32,
        file_offset: u64,
        len: u64,
    },
    /// The caller's own form only (`own_operation_v1`): read-only (1) or
    /// read-execute (5) pages whose bytes are `len` bytes at `file_offset`
    /// of the public boot file the caller holds open as descriptor `fd`,
    /// made present when first touched. The Kernel checks the descriptor's
    /// object and the span; it resolves no name.
    MapFd {
        address: u64,
        permissions: u32,
        fd: i32,
        file_offset: u64,
        len: u64,
    },
    /// The caller's own form only. Private read-write pages backed by zeros
    /// on first touch. This is an exclusive reservation, not a write target.
    MapZero {
        address: u64,
        len: u64,
    },
}

/// Wire bytes of a MapFd payload: fd (i32), zero (u32), offset, length.
const IMAGE_MAP_FD_BYTES_V1: usize = 24;
const IMAGE_MAP_BOOT_BYTES_V1: usize = 16;
const IMAGE_MAP_ZERO_BYTES_V1: usize = 8;

impl ImageMutationV1<'_> {
    pub fn range(self) -> (u64, usize) {
        match self {
            Self::Map { address, .. } => (address, 4096),
            Self::Write { address, bytes } => (address, bytes.len()),
            Self::MapBoot { address, len, .. }
            | Self::MapFd { address, len, .. }
            | Self::MapZero { address, len } => {
                (address, usize::try_from(len).unwrap_or(usize::MAX))
            }
        }
    }
    /// The caller's own form (652 with x1 = x5 = 0) takes Map, Write,
    /// MapFd and MapZero. Only the server can ask for a grant's executable.
    pub const fn in_own_form_v1(&self) -> bool {
        !matches!(self, Self::MapBoot { .. })
    }
    /// The server form (`server_target_v1`) takes Map, Write and MapBoot.
    pub const fn in_server_form_v1(&self) -> bool {
        !matches!(self, Self::MapFd { .. } | Self::MapZero { .. })
    }
    fn validate(self) -> Result<(), ImageBatchErrorV1> {
        let (address, len) = self.range();
        let valid = match self {
            Self::Map { permissions, .. } => {
                address & 4095 == 0
                    && (permissions == INITIAL_STACK_MAP_RW_V1
                        || permissions != 0 && permissions & !7 == 0)
            }
            Self::Write { .. } => {
                len != 0
                    && len <= MAX_IMAGE_BATCH_WRITE_BYTES_V1
                    && (address & 4095) as usize + len <= 4096
            }
            Self::MapZero { address, len } => own_zero_range_v1(address, len),
            Self::MapBoot {
                permissions,
                file_offset,
                ..
            }
            | Self::MapFd {
                permissions,
                file_offset,
                ..
            } => {
                address != 0
                    && address & 4095 == 0
                    && matches!(permissions, 1 | 5)
                    && !matches!(self, Self::MapFd { fd, .. } if fd < 0)
                    && len != 0
                    && len != usize::MAX
                    && len & 4095 == 0
                    && file_offset & 4095 == 0
                    && file_offset.checked_add(len as u64).is_some()
            }
        };
        if !valid || address.checked_add(len as u64).is_none() {
            return Err(ImageBatchErrorV1::Mutation);
        }
        Ok(())
    }
}

fn map_fd_from_payload(address: u64, permissions: u32, at: &[u8]) -> ImageMutationV1<'static> {
    ImageMutationV1::MapFd {
        address,
        permissions,
        fd: get32(at, 0) as i32,
        file_offset: get64(at, 8),
        len: get64(at, 16),
    }
}

fn map_boot_from_payload(address: u64, permissions: u32, at: &[u8]) -> ImageMutationV1<'static> {
    ImageMutationV1::MapBoot {
        address,
        permissions,
        file_offset: get64(at, 0),
        len: get64(at, 8),
    }
}

#[derive(Clone, Copy, Debug)]
pub struct ImageBatchViewV1<'a> {
    bytes: &'a [u8],
}
impl<'a> ImageBatchViewV1<'a> {
    /// Validate every descriptor and all payload bytes before any mutation.
    pub fn decode(bytes: &'a [u8]) -> Result<Self, ImageBatchErrorV1> {
        if bytes.len() < IMAGE_BATCH_PREFIX_BYTES_V1
            || bytes.len() > MAX_IMAGE_BATCH_BYTES_V1
            || &bytes[..8] != b"KIMGBAT1"
            || get32(bytes, 8) as usize != bytes.len()
            || get16(bytes, 14) != 1
            || !(1..=MAX_IMAGE_BATCH_MUTATIONS_V1).contains(&get16(bytes, 12))
        {
            return Err(ImageBatchErrorV1::Shape);
        }
        let value = Self { bytes };
        let mut payload = IMAGE_BATCH_PREFIX_BYTES_V1;
        for index in 0..MAX_IMAGE_BATCH_MUTATIONS_V1 {
            let at = IMAGE_BATCH_HEADER_BYTES_V1 + index * IMAGE_BATCH_DESCRIPTOR_BYTES_V1;
            if index >= value.len() {
                if bytes[at..at + IMAGE_BATCH_DESCRIPTOR_BYTES_V1]
                    .iter()
                    .any(|&b| b != 0)
                {
                    return Err(ImageBatchErrorV1::Shape);
                }
                continue;
            }
            let address = get64(bytes, at + 8);
            let permissions = get32(bytes, at + 4);
            let offset = get32(bytes, at + 16) as usize;
            let len = get32(bytes, at + 20) as usize;
            match get32(bytes, at) {
                1 if offset == 0 && len == 0 => ImageMutationV1::Map {
                    address,
                    permissions,
                }
                .validate()?,
                2 if permissions == 0 && offset == payload => {
                    let end = offset
                        .checked_add(len)
                        .filter(|&n| n <= bytes.len())
                        .ok_or(ImageBatchErrorV1::Shape)?;
                    ImageMutationV1::Write {
                        address,
                        bytes: &bytes[offset..end],
                    }
                    .validate()?;
                    payload = end;
                }
                4 if offset == payload && len == IMAGE_MAP_FD_BYTES_V1 => {
                    let at = bytes
                        .get(offset..offset + len)
                        .ok_or(ImageBatchErrorV1::Shape)?;
                    if get32(at, 4) != 0 {
                        return Err(ImageBatchErrorV1::Shape);
                    }
                    map_fd_from_payload(address, permissions, at).validate()?;
                    payload = offset + len;
                }
                // Tag 3, the public path operand, is retired.
                5 if offset == payload && len == IMAGE_MAP_BOOT_BYTES_V1 => {
                    let at = bytes
                        .get(offset..offset + len)
                        .ok_or(ImageBatchErrorV1::Shape)?;
                    map_boot_from_payload(address, permissions, at).validate()?;
                    payload = offset + len;
                }
                6 if permissions == 3 && offset == payload && len == IMAGE_MAP_ZERO_BYTES_V1 => {
                    let at = bytes
                        .get(offset..offset + len)
                        .ok_or(ImageBatchErrorV1::Shape)?;
                    ImageMutationV1::MapZero {
                        address,
                        len: get64(at, 0),
                    }
                    .validate()?;
                    payload = offset + len;
                }
                _ => return Err(ImageBatchErrorV1::Shape),
            }
        }
        if payload != bytes.len() {
            return Err(ImageBatchErrorV1::Shape);
        }
        Ok(value)
    }
    pub fn len(self) -> usize {
        get16(self.bytes, 12)
    }
    pub fn is_empty(self) -> bool {
        self.len() == 0
    }
    pub fn mutations(self) -> impl ExactSizeIterator<Item = ImageMutationV1<'a>> {
        (0..self.len()).map(move |index| {
            let at = IMAGE_BATCH_HEADER_BYTES_V1 + index * IMAGE_BATCH_DESCRIPTOR_BYTES_V1;
            let address = get64(self.bytes, at + 8);
            let permissions = get32(self.bytes, at + 4);
            let offset = get32(self.bytes, at + 16) as usize;
            let len = get32(self.bytes, at + 20) as usize;
            match get32(self.bytes, at) {
                1 => ImageMutationV1::Map {
                    address,
                    permissions,
                },
                4 => map_fd_from_payload(address, permissions, &self.bytes[offset..offset + len]),
                5 => map_boot_from_payload(address, permissions, &self.bytes[offset..offset + len]),
                6 => ImageMutationV1::MapZero {
                    address,
                    len: get64(self.bytes, offset),
                },
                _ => ImageMutationV1::Write {
                    address,
                    bytes: &self.bytes[offset..offset + len],
                },
            }
        })
    }
}

/// Small cursor over the caller's owned heap buffer. It cannot flush on Drop.
pub struct ImageBatchEncoderV1 {
    count: usize,
    used: usize,
}
impl ImageBatchEncoderV1 {
    pub fn new(bytes: &mut [u8]) -> Result<Self, ImageBatchErrorV1> {
        if bytes.len() != MAX_IMAGE_BATCH_BYTES_V1 {
            return Err(ImageBatchErrorV1::Shape);
        }
        bytes[..IMAGE_BATCH_PREFIX_BYTES_V1].fill(0);
        bytes[..8].copy_from_slice(b"KIMGBAT1");
        put32(bytes, 8, IMAGE_BATCH_PREFIX_BYTES_V1 as u32);
        put16(bytes, 14, 1).unwrap();
        Ok(Self {
            count: 0,
            used: IMAGE_BATCH_PREFIX_BYTES_V1,
        })
    }
    pub fn is_empty(&self) -> bool {
        self.count == 0
    }
    pub fn bytes<'a>(&self, bytes: &'a [u8]) -> Result<&'a [u8], ImageBatchErrorV1> {
        if bytes.len() != MAX_IMAGE_BATCH_BYTES_V1 {
            return Err(ImageBatchErrorV1::Shape);
        }
        let wire = &bytes[..self.used];
        ImageBatchViewV1::decode(wire)?;
        Ok(wire)
    }
    /// Failure leaves both cursor and bytes unchanged, including Full.
    pub fn push(
        &mut self,
        bytes: &mut [u8],
        mutation: ImageMutationV1<'_>,
    ) -> Result<(), ImageBatchErrorV1> {
        if bytes.len() != MAX_IMAGE_BATCH_BYTES_V1 {
            return Err(ImageBatchErrorV1::Shape);
        }
        mutation.validate()?;
        let payload = match mutation {
            ImageMutationV1::Write { bytes, .. } => bytes.len(),
            ImageMutationV1::MapBoot { .. } => IMAGE_MAP_BOOT_BYTES_V1,
            ImageMutationV1::Map { .. } => 0,
            ImageMutationV1::MapFd { .. } => IMAGE_MAP_FD_BYTES_V1,
            ImageMutationV1::MapZero { .. } => IMAGE_MAP_ZERO_BYTES_V1,
        };
        if self.count == MAX_IMAGE_BATCH_MUTATIONS_V1 || self.used + payload > bytes.len() {
            return Err(ImageBatchErrorV1::Full);
        }
        let at = IMAGE_BATCH_HEADER_BYTES_V1 + self.count * IMAGE_BATCH_DESCRIPTOR_BYTES_V1;
        let (address, _) = mutation.range();
        put64(bytes, at + 8, address);
        match mutation {
            ImageMutationV1::Map { permissions, .. } => {
                put32(bytes, at, 1);
                put32(bytes, at + 4, permissions);
            }
            ImageMutationV1::Write { bytes: data, .. } => {
                put32(bytes, at, 2);
                put32(bytes, at + 16, self.used as u32);
                put32(bytes, at + 20, data.len() as u32);
                bytes[self.used..self.used + data.len()].copy_from_slice(data);
            }
            ImageMutationV1::MapBoot {
                permissions,
                file_offset,
                len,
                ..
            } => {
                put32(bytes, at, 5);
                put32(bytes, at + 4, permissions);
                put32(bytes, at + 16, self.used as u32);
                put32(bytes, at + 20, payload as u32);
                put64(bytes, self.used, file_offset);
                put64(bytes, self.used + 8, len);
            }
            ImageMutationV1::MapFd {
                permissions,
                fd,
                file_offset,
                len,
                ..
            } => {
                put32(bytes, at, 4);
                put32(bytes, at + 4, permissions);
                put32(bytes, at + 16, self.used as u32);
                put32(bytes, at + 20, payload as u32);
                let out = &mut bytes[self.used..self.used + payload];
                put32(out, 0, fd as u32);
                put32(out, 4, 0);
                put64(out, 8, file_offset);
                put64(out, 16, len);
            }
            ImageMutationV1::MapZero { len, .. } => {
                put32(bytes, at, 6);
                put32(bytes, at + 4, 3);
                put32(bytes, at + 16, self.used as u32);
                put32(bytes, at + 20, payload as u32);
                put64(bytes, self.used, len);
            }
        }
        self.count += 1;
        self.used += payload;
        put16(bytes, 12, self.count).unwrap();
        put32(bytes, 8, self.used as u32);
        Ok(())
    }
}
/// Decode the delivery identity in a previously recorded kernel diagnostic.
#[derive(Clone, Copy)]
pub struct RawInputDeliveryV2 {
    bytes: [u8; DELIVERY_BYTES_V2],
}

impl RawInputDeliveryV2 {
    pub fn build(
        full_pid: u32,
        request_seq: u64,
        delivery_seq: u64,
        consumer_pid: u32,
        consumer_lease: u64,
        input_digest: [u8; 32],
    ) -> Result<Self, InputErrorV1> {
        let mut result = Self {
            bytes: [0; DELIVERY_BYTES_V2],
        };
        let b = &mut result.bytes;
        b[..8].copy_from_slice(b"KXRAWDL2");
        put16(b, 8, 2)?;
        put16(b, 10, DELIVERY_BYTES_V2)?;
        put32(b, 16, full_pid);
        put32(b, 20, consumer_pid);
        put64(b, 24, request_seq);
        put64(b, 32, delivery_seq);
        put64(b, 40, consumer_lease);
        b[48..80].copy_from_slice(&input_digest);
        let mut hash = Sha256::new();
        hash.update(b"kagiroi.process-image-request.v2");
        hash.update(&b[16..20]);
        hash.update(&b[24..32]);
        hash.update(input_digest);
        b[80..112].copy_from_slice(&hash.finalize());
        let mut hash = Sha256::new();
        hash.update(b"kagiroi.process-image-delivery.v2");
        hash.update(&b[..112]);
        b[112..144].copy_from_slice(&hash.finalize());
        Self::decode(b)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, InputErrorV1> {
        if bytes.len() != DELIVERY_BYTES_V2
            || &bytes[..8] != b"KXRAWDL2"
            || get16(bytes, 8) != 2
            || get16(bytes, 10) != DELIVERY_BYTES_V2
            || bytes[12..16]
                .iter()
                .chain(bytes[144..].iter())
                .any(|b| *b != 0)
        {
            return Err(InputErrorV1::Shape);
        }
        let binding = RequestBindingV1 {
            full_pid: get32(bytes, 16),
            consumer_pid: get32(bytes, 20),
            consumer_lease: get64(bytes, 40),
            request_seq: get64(bytes, 24),
            delivery_seq: get64(bytes, 32),
            request_digest: bytes[80..112].try_into().unwrap(),
            delivery_digest: bytes[112..144].try_into().unwrap(),
        };
        if !request_binding_valid(binding) || bytes[48..80] == [0; 32] {
            return Err(InputErrorV1::Identity);
        }
        let mut hash = Sha256::new();
        hash.update(b"kagiroi.process-image-request.v2");
        hash.update(&bytes[16..20]);
        hash.update(&bytes[24..32]);
        hash.update(&bytes[48..80]);
        if bytes[80..112] != hash.finalize()[..] {
            return Err(InputErrorV1::Digest);
        }
        let mut hash = Sha256::new();
        hash.update(b"kagiroi.process-image-delivery.v2");
        hash.update(&bytes[..112]);
        if bytes[112..144] != hash.finalize()[..] {
            return Err(InputErrorV1::Digest);
        }
        Ok(Self {
            bytes: bytes.try_into().unwrap(),
        })
    }
    pub fn bytes(&self) -> &[u8; DELIVERY_BYTES_V2] {
        &self.bytes
    }
    pub fn binding(&self) -> RequestBindingV1 {
        RequestBindingV1 {
            full_pid: get32(&self.bytes, 16),
            consumer_pid: get32(&self.bytes, 20),
            consumer_lease: get64(&self.bytes, 40),
            request_seq: get64(&self.bytes, 24),
            delivery_seq: get64(&self.bytes, 32),
            request_digest: self.bytes[80..112].try_into().unwrap(),
            delivery_digest: self.bytes[112..144].try_into().unwrap(),
        }
    }
    pub fn input_digest(&self) -> [u8; 32] {
        self.bytes[48..80].try_into().unwrap()
    }
}

fn request_binding_valid(id: RequestBindingV1) -> bool {
    crate::proc::exact_pid_identity_is_valid_v1(id.full_pid)
        && crate::proc::exact_pid_identity_is_valid_v1(id.consumer_pid)
        && id.full_pid != id.consumer_pid
        && id.consumer_lease != 0
        && id.request_seq != 0
        && id.delivery_seq != 0
        && id.request_digest != [0; 32]
        && id.delivery_digest != [0; 32]
}

/// Root-exchange comparison record embedded in previously captured diagnostics.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CommitReceiptValuesV1 {
    pub binding: RequestBindingV1,
    pub input_digest: [u8; 32],
    pub old_root: u64,
    pub new_root: u64,
    pub old_root_generation: u64,
    pub new_root_generation: u64,
    pub old_incarnation: u64,
    pub new_incarnation: u64,
    pub old_address_revision: u64,
    pub new_address_revision: u64,
    pub old_context_revision: u64,
    pub new_context_revision: u64,
}

pub struct CommitReceiptV1 {
    bytes: [u8; COMMIT_RECEIPT_BYTES_V1],
}
fn commit_receipt_digest(bytes: &[u8]) -> [u8; 32] {
    let mut hash = Sha256::new();
    hash.update(b"kagiroi.process-image-commit-receipt.v1");
    hash.update(&bytes[..224]);
    hash.finalize().into()
}
impl CommitReceiptV1 {
    pub fn build(value: CommitReceiptValuesV1) -> Result<Self, InputErrorV1> {
        let mut result = Self {
            bytes: [0; COMMIT_RECEIPT_BYTES_V1],
        };
        let b = &mut result.bytes;
        b[..8].copy_from_slice(b"KXRECEIP");
        put16(b, 8, 1)?;
        put16(b, 10, COMMIT_RECEIPT_BYTES_V1)?;
        put32(b, 16, value.binding.full_pid);
        put32(b, 20, value.binding.consumer_pid);
        for (offset, word) in [
            (24, value.binding.request_seq),
            (32, value.binding.delivery_seq),
            (40, value.binding.consumer_lease),
            (48, value.old_root),
            (56, value.new_root),
            (64, value.old_root_generation),
            (72, value.new_root_generation),
            (80, value.old_incarnation),
            (88, value.new_incarnation),
            (96, value.old_address_revision),
            (104, value.new_address_revision),
            (112, value.old_context_revision),
            (120, value.new_context_revision),
        ] {
            put64(b, offset, word);
        }
        b[128..160].copy_from_slice(&value.binding.request_digest);
        b[160..192].copy_from_slice(&value.binding.delivery_digest);
        b[192..224].copy_from_slice(&value.input_digest);
        let hash = commit_receipt_digest(b);
        b[224..].copy_from_slice(&hash);
        Self::decode(b)
    }
    pub fn decode(bytes: &[u8]) -> Result<Self, InputErrorV1> {
        if bytes.len() != COMMIT_RECEIPT_BYTES_V1
            || &bytes[..8] != b"KXRECEIP"
            || get16(bytes, 8) != 1
            || get16(bytes, 10) != COMMIT_RECEIPT_BYTES_V1
            || bytes[12..16].iter().any(|b| *b != 0)
        {
            return Err(InputErrorV1::Shape);
        }
        let result = Self {
            bytes: bytes.try_into().unwrap(),
        };
        let value = result.values();
        if !request_binding_valid(value.binding)
            || value.input_digest == [0; 32]
            || value.old_root == 0
            || value.new_root == 0
            || value.old_root == value.new_root
            || value.old_root & 4095 != 0
            || value.new_root & 4095 != 0
            || (64..128).step_by(8).any(|offset| get64(bytes, offset) == 0)
            || value.new_address_revision <= value.old_address_revision
            || value.new_context_revision <= value.old_context_revision
        {
            return Err(InputErrorV1::Identity);
        }
        if bytes[224..] != commit_receipt_digest(bytes) {
            return Err(InputErrorV1::Digest);
        }
        Ok(result)
    }
    pub fn bytes(&self) -> &[u8; COMMIT_RECEIPT_BYTES_V1] {
        &self.bytes
    }
    pub fn values(&self) -> CommitReceiptValuesV1 {
        let b = &self.bytes;
        CommitReceiptValuesV1 {
            binding: RequestBindingV1 {
                full_pid: get32(b, 16),
                consumer_pid: get32(b, 20),
                consumer_lease: get64(b, 40),
                request_seq: get64(b, 24),
                delivery_seq: get64(b, 32),
                request_digest: b[128..160].try_into().unwrap(),
                delivery_digest: b[160..192].try_into().unwrap(),
            },
            input_digest: b[192..224].try_into().unwrap(),
            old_root: get64(b, 48),
            new_root: get64(b, 56),
            old_root_generation: get64(b, 64),
            new_root_generation: get64(b, 72),
            old_incarnation: get64(b, 80),
            new_incarnation: get64(b, 88),
            old_address_revision: get64(b, 96),
            new_address_revision: get64(b, 104),
            old_context_revision: get64(b, 112),
            new_context_revision: get64(b, 120),
        }
    }
}
// The caller's own image (exec in the libOS, DESIGN-EXEC-1210). A Linux
// process has its next image built in an unpublished image the Kernel
// keeps, and the Kernel swaps it in. A thread group holds at most one,
// owned by the thread that began it. Either the owner builds it itself
// (the own form, 652 with x1 = 0 and x5 = 0), or, for an exec that may gain
// the network Delegate, the bound LinuxCompat server builds it (the server
// form, 652 with x1 = 0 and x5 = the owner's full PID).
//
// - BEGIN (3), by the owner: x2 = 0 (it builds) or `BEGIN_SERVER_BUILT_V1`
//   (only while a LinuxCompat server is bound), x3..x5 = 0. EBUSY: the
//   group already has one. Returns zero for an owner build or a positive
//   ticket for a server build. The ticket identifies this BEGIN only.
// - APPLY_IMAGE_BATCH (9): x2 = the batch, x3 = its length. x4 and x5 are
//   zero for an owner build. After CLAIM_SERVER_BUILD, the server sets x4
//   to the ticket and x5 to the kernel-confirmed owner. The owner sends
//   Map, Write, MapFd and MapZero (`ImageMutationV1::in_own_form_v1`).
//   The server sends Map, Write and
//   MapBoot (`in_server_form_v1`). A failure leaves the image unpublished
//   but partly changed: abort it.
// - FINISH_IMAGE (6): x2 = the entry (in an executable page), x3 = the
//   stack pointer (inside the initial stack), x4 and x5 as for APPLY. No
//   APPLY after it.
// - ABORT (8), by the owner: x2..x5 = 0. The image is gone; the running one
//   is untouched. The owner's exit discards it as well.
//
// On a server-built image the owner may only ABORT and swap (APPLY and
// FINISH are EPERM), and nobody but the bound server changes it; on an own
// image the server can do nothing. Nobody executes an unpublished image.
//
// The swap is Linux execve (221) in one fixed form (`is_swap_form_v1`), so
// a syscall filter judges it as execve. On success it does not return: the
// new image starts at the FINISH entry with sp the FINISH stack and every
// other register (x0 too), TPIDR_EL0 and the FP state zero. Otherwise
// nothing changed and it returns
// - `SWAP_RETRY_V1`: a lock or quiescence was not available; the finished
//   image stays; issue the same 221 again;
// - -EBUSY: a conflicting thread or image identity prevented the swap.
//   The running image is unchanged; the caller must abort the staging
//   image if it still exists before beginning again;
// - -ENOENT: the caller is in a jail (chroot), as before;
// - -EINVAL: no finished image;
// - -EPERM: a filtered caller without the ticket (F1) of its 221.
//
// The swap decides what changes from the Kernel's own facts: entries with
// the exec mark leave the table; signal handlers are cleared (the ignored
// set, the mask and pending signals stay); the saved IDs follow the
// effective ones; the SVC redirect, the compatibility connection, the
// declaration, the initial unix-service and FIDO grants end. The network
// Delegate needs the server's endorsement of a server-built image
// (`OP_ENDORSE_IMAGE_V3`); an image its owner built never gets it.

/// x1 of the own and server forms.
pub const OWN_FORM_V1: u64 = 0;
/// BEGIN's x2: the bound LinuxCompat server builds the image.
pub const BEGIN_SERVER_BUILT_V1: u64 = 1;

/// Whether 652 with `op` and `x1` is the own or the server form.
pub const fn own_operation_v1(op: u64, x1: u64) -> bool {
    x1 == OWN_FORM_V1
        && matches!(
            op,
            OP_BEGIN_V1 | OP_APPLY_IMAGE_BATCH_V1 | OP_FINISH_IMAGE_V1 | OP_ABORT_V1
        )
}

/// The registers x2 and x3 of APPLY and FINISH, in either form.
const fn build_arguments_v1(op: u64, x2: u64, x3: u64) -> bool {
    match op {
        OP_APPLY_IMAGE_BATCH_V1 => {
            x2 != 0
                && x3 >= IMAGE_BATCH_PREFIX_BYTES_V1 as u64
                && x3 <= MAX_IMAGE_BATCH_BYTES_V1 as u64
        }
        OP_FINISH_IMAGE_V1 => x2 != 0 && x2 & 3 == 0 && x3 != 0 && x3 & 15 == 0,
        _ => false,
    }
}

/// Whether x0..x5 are a well-formed call of the owner (the own form): the
/// unused registers zero, BEGIN's x2 one of its two values, a batch length
/// within its bounds, an aligned entry and stack.
pub const fn own_arguments_v1(args: &[u64; 6]) -> bool {
    if !own_operation_v1(args[0], args[1]) || args[4] != 0 || args[5] != 0 {
        return false;
    }
    match args[0] {
        OP_BEGIN_V1 => matches!(args[2], 0 | BEGIN_SERVER_BUILT_V1) && args[3] == 0,
        OP_ABORT_V1 => args[2] == 0 && args[3] == 0,
        op => build_arguments_v1(op, args[2], args[3]),
    }
}

/// The owner and its build ticket for server-form APPLY or FINISH.
pub const fn server_target_v1(args: &[u64; 6]) -> Option<(u32, u64)> {
    if args[1] != OWN_FORM_V1
        || args[4] == 0
        || args[4] > i64::MAX as u64
        || args[5] == 0
        || args[5] > u32::MAX as u64
        || !matches!(args[0], OP_APPLY_IMAGE_BATCH_V1 | OP_FINISH_IMAGE_V1)
        || !build_arguments_v1(args[0], args[2], args[3])
        || !crate::proc::exact_pid_identity_is_valid_v1(args[5] as u32)
    {
        return None;
    }
    Some((args[5] as u32, args[4]))
}

/// A MapFd span placed inside this window (High12 and High13) stays a
/// reference to the file: no page is made until one is touched, whatever
/// its length, subject to the shared span limit.
pub const OWN_MAP_FD_LAZY_START_V1: u64 = 0x3_0000_0000;
pub const OWN_MAP_FD_LAZY_END_V1: u64 = 0x3_8000_0000;
/// A single budget for file references and private zero ranges. MapZero
/// has no eager fallback in the Kernel.
pub const MAX_OWN_LAZY_SPANS_V1: usize = 32;
/// A MapFd span outside the window, or past those references, is copied
/// into pages now; it is at most this long (EINVAL beyond: split it).
pub const MAX_OWN_MAP_FD_COPY_BYTES_V1: u64 = 1 << 20;

/// MapZero (tag 6, permissions 3, one little-endian u64 byte length) is
/// confined to the image window below the break, libOS and stack.
pub const fn own_zero_range_v1(address: u64, len: u64) -> bool {
    address >= OWN_MAP_FD_LAZY_START_V1
        && address < crate::linux_memory::BREAK_BASE_V1
        && len != 0
        && (address | len) & 4095 == 0
        && len <= crate::linux_memory::BREAK_BASE_V1 - address
}

/// Linux execve.
pub const NR_EXECVE_V1: u64 = 221;
/// Linux execveat.
pub const NR_EXECVEAT_V1: u64 = 281;
/// Linux calls that record a judgment for own-form 652 and the fixed swap.
/// The kernel keeps the original call and applies its own-builder
/// admission before committing to either operation.
pub const JUDGED_EXEC_CALLS_V1: [u32; 2] = [NR_EXECVE_V1 as u32, NR_EXECVEAT_V1 as u32];
/// x2 of the swap form: "KGSWAP" and version 1, little-endian.
pub const SWAP_FORM_V1: u64 = u64::from_le_bytes(*b"KGSWAP\x01\0");
/// The swap returns this when it could not take a lock or reach
/// quiescence: nothing changed, and the same 221 may be issued again.
pub const SWAP_RETRY_V1: i64 = -(crate::errno::EAGAIN as i64);

/// Whether execve's registers x0..x5 are the swap form: x0 = x1 = 0, x2 =
/// `SWAP_FORM_V1`, x3..x5 = 0. The flat form of the broker path (x0 = the
/// buffer, x2 = 0) is never this form.
pub const fn is_swap_form_v1(args: &[u64; 6]) -> bool {
    args[0] == 0
        && args[1] == 0
        && args[2] == SWAP_FORM_V1
        && args[3] == 0
        && args[4] == 0
        && args[5] == 0
}

/// x2 of the succession form: "KGALONE" and version 1, little-endian.
pub const SUCCESSION_FORM_V1: u64 = u64::from_le_bytes(*b"KGALONE\x01");

/// Whether execve's registers x0..x5 are the succession form: x2 =
/// `SUCCESSION_FORM_V1` and every other register zero. The owner of a
/// finished image whose swap answered EBUSY asks to go on alone. Zero: no
/// other thread of its group runs again, and the caller goes on with its own
/// registers, stack and signal mask as the group's leader, whose image the
/// finished one now is. EBUSY: nothing changed (the leader is gone or ending,
/// an execution outside the group uses the address space, a call filter is
/// installed, or the leader's authority or tables are not the caller's).
/// EINVAL: the caller has no finished image.
pub const fn is_succession_form_v1(args: &[u64; 6]) -> bool {
    args[0] == 0
        && args[1] == 0
        && args[2] == SUCCESSION_FORM_V1
        && args[3] == 0
        && args[4] == 0
        && args[5] == 0
}

/// Bound LinuxCompat server only. x1 = connection, x2 = slot, x3 = build
/// ticket, x4 = ClaimRecordV5 output, x5 = CLAIM_RECORD_BYTES_V5.
/// Claims the waiting owner's ticket once and returns its full PID.
/// Older claim forms and the per-ticket read at 16 are retired.
pub const OP_CLAIM_SERVER_BUILD_V5: u64 = 19;
pub const CLAIM_RECORD_BYTES_V5: usize = 64;

/// The kernel-bound main executable of a claimed server build. The boot
/// archive custodian reads the identified extent. MapBoot still uses the
/// kernel's protected extent and never takes an address from this record.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ClaimRecordV5 {
    pub ids: crate::linux_forward::LinuxAuxIdsV1,
    pub boot_len: u64,
    pub boot_digest: crate::proof::Digest256,
    /// Nonzero published boot-view entry of the pinned extent.
    pub boot_entry: u32,
    /// One-based catalog member. The custodian selects its own backing range.
    pub boot_member: u32,
}

impl ClaimRecordV5 {
    pub fn to_bytes(self) -> [u8; CLAIM_RECORD_BYTES_V5] {
        let mut out = [0; CLAIM_RECORD_BYTES_V5];
        for (chunk, id) in out[..16].chunks_exact_mut(4).zip([
            self.ids.uid,
            self.ids.euid,
            self.ids.gid,
            self.ids.egid,
        ]) {
            chunk.copy_from_slice(&id.to_le_bytes());
        }
        out[16..24].copy_from_slice(&self.boot_len.to_le_bytes());
        out[24..56].copy_from_slice(self.boot_digest.as_bytes());
        out[56..60].copy_from_slice(&self.boot_entry.to_le_bytes());
        out[60..64].copy_from_slice(&self.boot_member.to_le_bytes());
        out
    }

    pub fn from_bytes(bytes: &[u8; CLAIM_RECORD_BYTES_V5]) -> Option<Self> {
        let [uid, euid, gid, egid] = core::array::from_fn(|i| {
            u32::from_le_bytes(bytes[i * 4..i * 4 + 4].try_into().unwrap())
        });
        let boot_len = u64::from_le_bytes(bytes[16..24].try_into().ok()?);
        let boot_entry = u32::from_le_bytes(bytes[56..60].try_into().ok()?);
        let boot_member = u32::from_le_bytes(bytes[60..64].try_into().ok()?);
        (boot_len != 0 && boot_entry != 0 && boot_member != 0).then_some(Self {
            ids: crate::linux_forward::LinuxAuxIdsV1 {
                uid,
                euid,
                gid,
                egid,
            },
            boot_len,
            boot_digest: crate::proof::Digest256::from_bytes(bytes[24..56].try_into().ok()?),
            boot_entry,
            boot_member,
        })
    }
}

/// Bound LinuxCompat server only. x1 = the confirmed owner, x2 = pointer
/// to SHA-256 of the actual main executable loaded by the server, x3 = exactly
/// `IMAGE_ENDORSEMENT_DIGEST_BYTES_V3`, x4 = build ticket, x5 = role.
/// The finished build must belong to the exact candidate grant whose boot
/// digest matches. ABORT or the owner's exit discards the endorsement.
/// The pathname protocols at 11 and 13 are retired.
pub const OP_ENDORSE_IMAGE_V3: u64 = 14;
pub const IMAGE_ENDORSEMENT_DIGEST_BYTES_V3: usize = 32;
/// Bound LinuxCompat server only. x1 = 0, x2 = the output, x3 =
/// `IMAGE_SWAPPED_RECORD_BYTES_V2`, x4 = x5 = 0. Returns 1 with the oldest
/// record of a completed swap (`ImageSwappedRecordV2`), 0 when there is
/// none. A new record signals `waitset::WAITSET_EXECUTION_LIFECYCLE` to the
/// server. A swap that would find the records full returns `SWAP_RETRY_V1`.
pub const OP_TAKE_SWAPPED_V2: u64 = 12;
/// Bound on the completed FIFO. A replacement publishes its record
/// before entering the new image, so a later offer can have at most
/// this many older records in front of it.
pub const SWAPPED_CAPACITY_V2: usize = 64;
/// The network-service endorsement: with it, a browser candidate (the
/// leader's direct child, unchanged credentials, the initial user
/// namespace, no jail, a live grant) becomes the network Delegate at the
/// swap.
pub const ROLE_NETWORK_SERVICE_V1: u64 = 1;

pub const IMAGE_SWAPPED_RECORD_BYTES_V2: usize = 96;
/// The swapped thread was a vfork child; the swap released its parent.
pub const SWAPPED_SHARED_V1: u32 = 1;

/// A network delegation committed with this image. These are observations
/// of the swap, without a capability to use or transfer the delegation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct NetworkDelegateAtSwapV2 {
    pub leader: u32,
    pub boot_entry: u32,
    pub image_digest: crate::proof::Digest256,
}

/// One completed swap, for the LinuxCompat lifecycle (the vfork fence and
/// the leader's execution domain). The PID stays the same.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ImageSwappedRecordV2 {
    pub pid: u32,
    pub flags: u32,
    pub old_root: u64,
    pub old_incarnation: u64,
    pub new_root: u64,
    pub new_incarnation: u64,
    /// Nonzero, one more for each record.
    pub sequence: u64,
    pub network_delegate: Option<NetworkDelegateAtSwapV2>,
}

impl ImageSwappedRecordV2 {
    fn valid(&self) -> bool {
        crate::proc::exact_pid_identity_is_valid_v1(self.pid)
            && self.flags & !SWAPPED_SHARED_V1 == 0
            && self.old_root != 0
            && self.old_root & 4095 == 0
            && self.new_root != 0
            && self.new_root & 4095 == 0
            && self.old_root != self.new_root
            && self.old_incarnation != 0
            && self.new_incarnation != 0
            && self.sequence != 0
            && self.network_delegate.is_none_or(|delegate| {
                crate::proc::is_dynamic_pid_v1(delegate.leader)
                    && delegate.leader != self.pid
                    && delegate.boot_entry != 0
                    && !delegate.image_digest.is_zero()
            })
    }

    pub fn encode(&self) -> Result<[u8; IMAGE_SWAPPED_RECORD_BYTES_V2], InputErrorV1> {
        if !self.valid() {
            return Err(InputErrorV1::Identity);
        }
        let mut b = [0u8; IMAGE_SWAPPED_RECORD_BYTES_V2];
        b[..8].copy_from_slice(b"KIMGSWP2");
        put32(&mut b, 8, self.pid);
        put32(&mut b, 12, self.flags);
        for (offset, word) in [
            (16, self.old_root),
            (24, self.old_incarnation),
            (32, self.new_root),
            (40, self.new_incarnation),
            (48, self.sequence),
        ] {
            put64(&mut b, offset, word);
        }
        if let Some(delegate) = self.network_delegate {
            put32(&mut b, 56, delegate.leader);
            put32(&mut b, 60, delegate.boot_entry);
            b[64..96].copy_from_slice(delegate.image_digest.as_bytes());
        }
        Ok(b)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, InputErrorV1> {
        if bytes.len() != IMAGE_SWAPPED_RECORD_BYTES_V2 || &bytes[..8] != b"KIMGSWP2" {
            return Err(InputErrorV1::Shape);
        }
        let network_delegate =
            bytes[56..96]
                .iter()
                .any(|&byte| byte != 0)
                .then(|| NetworkDelegateAtSwapV2 {
                    leader: get32(bytes, 56),
                    boot_entry: get32(bytes, 60),
                    image_digest: crate::proof::Digest256::from_bytes(
                        bytes[64..96].try_into().unwrap(),
                    ),
                });
        let record = Self {
            pid: get32(bytes, 8),
            flags: get32(bytes, 12),
            old_root: get64(bytes, 16),
            old_incarnation: get64(bytes, 24),
            new_root: get64(bytes, 32),
            new_incarnation: get64(bytes, 40),
            sequence: get64(bytes, 48),
            network_delegate,
        };
        if !record.valid() {
            return Err(InputErrorV1::Identity);
        }
        Ok(record)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    extern crate std;

    /// Neither fixed form is the other, nor an execve of a name.
    #[test]
    fn the_two_fixed_forms_of_execve_are_exact_and_distinct() {
        type Form = fn(&[u64; 6]) -> bool;
        let forms: [(u64, Form, Form); 2] = [
            (SWAP_FORM_V1, is_swap_form_v1, is_succession_form_v1),
            (SUCCESSION_FORM_V1, is_succession_form_v1, is_swap_form_v1),
        ];
        for (word, is, other) in forms {
            let form = [0, 0, word, 0, 0, 0];
            assert!(is(&form) && !other(&form));
            for register in 0..6 {
                let mut near = form;
                near[register] ^= 1;
                assert!(!is(&near) && !other(&near), "x{register}");
            }
        }
        assert!(!is_succession_form_v1(&[0; 6]) && !is_swap_form_v1(&[0; 6]));
    }

    #[test]
    fn image_batch_strict_decode_checks_late_descriptor_reserved_and_full_wire() {
        let mut bytes = std::vec![0; MAX_IMAGE_BATCH_BYTES_V1];
        let mut encoder = ImageBatchEncoderV1::new(&mut bytes).unwrap();
        encoder
            .push(
                &mut bytes,
                ImageMutationV1::Map {
                    address: 0x400000,
                    permissions: 5,
                },
            )
            .unwrap();
        encoder
            .push(
                &mut bytes,
                ImageMutationV1::Write {
                    address: 0x400003,
                    bytes: &[7; 8],
                },
            )
            .unwrap();
        let original = encoder.bytes(&bytes).unwrap().to_vec();
        for (offset, value) in [
            (0, b'X'),
            (8, 0),
            (12, 0),
            (12, 17),
            (14, 2),
            (15, 1),
            (16, 9),
            (20, 0),
            (20, 8),
            (24, 1),
            (32, 1),
            (36, 1),
            (40, 9),
            (44, 1),
            (56, 0),
            (60, 0),
            (64, 1),
        ] {
            let mut invalid = original.clone();
            assert_ne!(invalid[offset], value, "negative must mutate wire");
            invalid[offset] = value;
            assert!(
                ImageBatchViewV1::decode(&invalid).is_err(),
                "offset {offset}"
            );
        }
        let mut hole = original.clone();
        put32(&mut hole, 56, (IMAGE_BATCH_PREFIX_BYTES_V1 + 1) as u32);
        assert!(ImageBatchViewV1::decode(&hole).is_err());
        let mut crossing = original.clone();
        put64(&mut crossing, 48, 0x400fff);
        assert!(ImageBatchViewV1::decode(&crossing).is_err());
        let mut overflow = original.clone();
        put64(&mut overflow, 48, u64::MAX - 3);
        assert!(ImageBatchViewV1::decode(&overflow).is_err());
        let mut trailing = original.clone();
        trailing.push(0);
        let len = trailing.len();
        put32(&mut trailing, 8, len as u32);
        assert!(ImageBatchViewV1::decode(&trailing).is_err());
        assert!(ImageBatchViewV1::decode(&original[..original.len() - 1]).is_err());
        assert!(ImageBatchViewV1::decode(&bytes[..MAX_IMAGE_BATCH_BYTES_V1]).is_err());
    }

    #[test]
    fn a_batch_holds_at_most_sixteen_changes_and_its_fixed_length() {
        let map = |page: u64| ImageMutationV1::Map {
            address: 0x400000 + page * 4096,
            permissions: 5,
        };
        let mut bytes = std::vec![0; MAX_IMAGE_BATCH_BYTES_V1];
        let mut encoder = ImageBatchEncoderV1::new(&mut bytes).unwrap();
        for page in 0..16 {
            encoder.push(&mut bytes, map(page)).unwrap();
        }
        assert_eq!(
            encoder.push(&mut bytes, map(16)),
            Err(ImageBatchErrorV1::Full)
        );
        let mut wire = encoder.bytes(&bytes).unwrap().to_vec();
        assert_eq!(ImageBatchViewV1::decode(&wire).unwrap().len(), 16);
        wire[12] = 17;
        assert!(ImageBatchViewV1::decode(&wire).is_err());

        let page = [7; MAX_IMAGE_BATCH_WRITE_BYTES_V1];
        let write = |index: u64| ImageMutationV1::Write {
            address: 0x400000 + index * 4096,
            bytes: &page,
        };
        let mut encoder = ImageBatchEncoderV1::new(&mut bytes).unwrap();
        for index in 0..15 {
            encoder.push(&mut bytes, write(index)).unwrap();
        }
        assert_eq!(
            encoder.push(&mut bytes, write(15)),
            Err(ImageBatchErrorV1::Full)
        );
    }

    /// A full PID the proc ABI admits: slot 0x41, the first valid generation.
    fn own_pid() -> u32 {
        (0..=crate::proc::PID_GENERATION_MASK_V1)
            .map(|generation| (generation << crate::proc::PID_INDEX_BITS_V1) | 0x41)
            .find(|pid| crate::proc::exact_pid_identity_is_valid_v1(*pid))
            .unwrap()
    }

    #[test]
    fn own_form_batches_carry_descriptor_spans_but_no_path() {
        let fd_span = ImageMutationV1::MapFd {
            address: 0x40_0000,
            permissions: 5,
            fd: 7,
            file_offset: 0x2000,
            len: 0x3000,
        };
        let page = ImageMutationV1::Map {
            address: 0x7f_0000,
            permissions: 3,
        };
        let store = ImageMutationV1::Write {
            address: 0x7f_0010,
            bytes: &[1, 2, 3],
        };
        let all = [fd_span, page, store];
        let mut bytes = std::vec![0; MAX_IMAGE_BATCH_BYTES_V1];
        let mut encoder = ImageBatchEncoderV1::new(&mut bytes).unwrap();
        for mutation in all {
            assert!(mutation.in_own_form_v1());
            encoder.push(&mut bytes, mutation).unwrap();
        }
        let wire = encoder.bytes(&bytes).unwrap();
        assert_eq!(wire.len(), IMAGE_BATCH_PREFIX_BYTES_V1 + 24 + 3);
        let view = ImageBatchViewV1::decode(wire).unwrap();
        assert!(view.mutations().eq(all));
        assert_eq!(fd_span.range(), (0x40_0000, 0x3000));
        assert!(!fd_span.in_server_form_v1());
        let span = ImageMutationV1::MapBoot {
            address: 0x40_0000,
            permissions: 5,
            file_offset: 0,
            len: 0x1000,
        };
        assert!(!span.in_own_form_v1() && span.in_server_form_v1());
        // The payload's reserved word stays zero.
        let mut torn = wire.to_vec();
        torn[IMAGE_BATCH_PREFIX_BYTES_V1 + 4] = 1;
        assert_eq!(
            ImageBatchViewV1::decode(&torn).unwrap_err(),
            ImageBatchErrorV1::Shape
        );
        // A descriptor span is never writable.
        let mut widened = wire.to_vec();
        widened[IMAGE_BATCH_HEADER_BYTES_V1 + 4] = 3;
        assert_eq!(
            ImageBatchViewV1::decode(&widened).unwrap_err(),
            ImageBatchErrorV1::Mutation
        );
        // The descriptor payload cannot be reinterpreted as a boot span.
        let mut unknown = wire.to_vec();
        unknown[IMAGE_BATCH_HEADER_BYTES_V1] = 5;
        assert_eq!(
            ImageBatchViewV1::decode(&unknown).unwrap_err(),
            ImageBatchErrorV1::Shape
        );
    }

    #[test]
    fn zero_range_is_one_owner_only_fixed_read_write_reservation() {
        let start = OWN_MAP_FD_LAZY_START_V1;
        let end = crate::linux_memory::BREAK_BASE_V1;
        let span = |address, len| ImageMutationV1::MapZero { address, len };
        let whole = span(start, end - start);
        assert!(whole.in_own_form_v1());
        assert!(!whole.in_server_form_v1());
        assert_eq!(whole.range(), (start, (end - start) as usize));

        let mut bytes = std::vec![0xcc; MAX_IMAGE_BATCH_BYTES_V1];
        let mut encoder = ImageBatchEncoderV1::new(&mut bytes).unwrap();
        encoder.push(&mut bytes, whole).unwrap();
        let wire = encoder.bytes(&bytes).unwrap().to_vec();
        let at = IMAGE_BATCH_HEADER_BYTES_V1;
        assert_eq!(wire.len(), IMAGE_BATCH_PREFIX_BYTES_V1 + 8);
        assert_eq!(get32(&wire, at), 6);
        assert_eq!(get32(&wire, at + 4), 3);
        assert_eq!(get64(&wire, IMAGE_BATCH_PREFIX_BYTES_V1), end - start);
        assert!(
            ImageBatchViewV1::decode(&wire)
                .unwrap()
                .mutations()
                .eq([whole])
        );

        for (field, value) in [
            (0, 3),
            (0, 5),
            (0, 7),
            (4, 0),
            (4, 1),
            (4, 5),
            (4, 7),
            (4, INITIAL_STACK_MAP_RW_V1),
            (16, IMAGE_BATCH_PREFIX_BYTES_V1 as u32 + 1),
            (20, 0),
            (20, 16),
        ] {
            let mut bad = wire.clone();
            put32(&mut bad, at + field, value);
            assert!(ImageBatchViewV1::decode(&bad).is_err());
        }
        for (address, len) in [
            (0, 4096),
            (start - 4096, 4096),
            (start + 1, 4096),
            (start, 0),
            (start, 4097),
            (start, u64::MAX & !4095),
            (end - 4096, 8192),
            (end, 4096),
            (u64::MAX & !4095, 4096),
            (start | (1 << 56), 4096),
        ] {
            let mut bad = wire.clone();
            put64(&mut bad, at + 8, address);
            put64(&mut bad, IMAGE_BATCH_PREFIX_BYTES_V1, len);
            assert_eq!(
                ImageBatchViewV1::decode(&bad).unwrap_err(),
                ImageBatchErrorV1::Mutation
            );
            assert_eq!(
                encoder.push(&mut bytes, span(address, len)),
                Err(ImageBatchErrorV1::Mutation)
            );
        }
        assert_eq!(encoder.bytes(&bytes).unwrap(), wire.as_slice());
    }

    #[test]
    fn own_form_spans_refuse_bad_geometry() {
        let span = |address, permissions, fd, file_offset, len| ImageMutationV1::MapFd {
            address,
            permissions,
            fd,
            file_offset,
            len,
        };
        let bad = [
            span(0, 1, 0, 0, 0x1000),
            span(0x40_0800, 1, 0, 0, 0x1000),
            span(0x40_0000, 3, 0, 0, 0x1000),
            span(0x40_0000, 7, 0, 0, 0x1000),
            span(0x40_0000, 4, 0, 0, 0x1000),
            span(0x40_0000, 5, -1, 0, 0x1000),
            span(0x40_0000, 5, 3, 0x800, 0x1000),
            span(0x40_0000, 5, 3, 0, 0x1001),
            span(0x40_0000, 5, 3, 0, 0),
            span(0x40_0000, 5, 3, u64::MAX & !4095, 0x2000),
            span(u64::MAX & !4095, 5, 3, 0, 0x2000),
        ];
        let mut bytes = std::vec![0; MAX_IMAGE_BATCH_BYTES_V1];
        let mut encoder = ImageBatchEncoderV1::new(&mut bytes).unwrap();
        encoder
            .push(&mut bytes, span(0x40_0000, 1, 0, 0, 0x1000))
            .unwrap();
        for mutation in bad {
            assert_eq!(
                encoder.push(&mut bytes, mutation),
                Err(ImageBatchErrorV1::Mutation),
                "{mutation:?}"
            );
        }
    }

    #[test]
    fn own_and_server_forms_are_told_apart_by_x1_and_x5() {
        for op in [
            OP_BEGIN_V1,
            OP_APPLY_IMAGE_BATCH_V1,
            OP_FINISH_IMAGE_V1,
            OP_ABORT_V1,
        ] {
            assert!(own_operation_v1(op, 0));
            assert!(
                !own_operation_v1(op, 0x1000),
                "the retired queued form names a delivery"
            );
        }
        for op in [
            1, // retired queued receive
            2, // retired input snapshot
            OP_COMMIT_V1,
            4,
            5,
            10, // retired credentials-only claim
            OP_CLAIM_SERVER_BUILD_V5,
            16, // retired per-ticket archive read
            17, // retired entry-only claim
            18, // retired archive-offset claim
            11, // retired path-only endorsement
            13, // retired digest plus pathname endorsement
            OP_ENDORSE_IMAGE_V3,
            OP_TAKE_SWAPPED_V2,
        ] {
            assert!(!own_operation_v1(op, 0), "{op}");
        }
        let prefix = IMAGE_BATCH_PREFIX_BYTES_V1 as u64;
        let max = MAX_IMAGE_BATCH_BYTES_V1 as u64;
        let pid = own_pid() as u64;
        for (args, ok) in [
            ([OP_BEGIN_V1, 0, 0, 0, 0, 0], true),
            ([OP_BEGIN_V1, 0, BEGIN_SERVER_BUILT_V1, 0, 0, 0], true),
            ([OP_BEGIN_V1, 0, 2, 0, 0, 0], false),
            ([OP_BEGIN_V1, 0, 0, 0, 0, pid], false),
            ([OP_ABORT_V1, 0, 0, 0, 0, 0], true),
            ([OP_ABORT_V1, 0, 0, 0, 0, 9], false),
            ([OP_APPLY_IMAGE_BATCH_V1, 0, 0x1000, prefix, 0, 0], true),
            ([OP_APPLY_IMAGE_BATCH_V1, 0, 0x1000, max, 0, 0], true),
            ([OP_APPLY_IMAGE_BATCH_V1, 0, 0x1000, max + 1, 0, 0], false),
            (
                [OP_APPLY_IMAGE_BATCH_V1, 0, 0x1000, prefix - 1, 0, 0],
                false,
            ),
            ([OP_APPLY_IMAGE_BATCH_V1, 0, 0, prefix, 0, 0], false),
            ([OP_FINISH_IMAGE_V1, 0, 0x40_1000, 0x7fff_fff0, 0, 0], true),
            ([OP_FINISH_IMAGE_V1, 0, 0x40_1002, 0x7fff_fff0, 0, 0], false),
            ([OP_FINISH_IMAGE_V1, 0, 0x40_1000, 0x7fff_fff8, 0, 0], false),
            ([OP_FINISH_IMAGE_V1, 0, 0x40_1000, 0x7fff_fff0, 1, 0], false),
            (
                [OP_FINISH_IMAGE_V1, 0x10, 0x40_1000, 0x7fff_fff0, 0, 0],
                false,
            ),
        ] {
            assert_eq!(own_arguments_v1(&args), ok, "{args:?}");
        }
        // Server APPLY and FINISH both require the claimed ticket and owner.
        assert_eq!(
            server_target_v1(&[OP_APPLY_IMAGE_BATCH_V1, 0, 0x1000, prefix, 9, pid]),
            Some((pid as u32, 9))
        );
        assert_eq!(
            server_target_v1(&[OP_FINISH_IMAGE_V1, 0, 0x40_1000, 0x7fff_fff0, 9, pid]),
            Some((pid as u32, 9))
        );
        for args in [
            [OP_APPLY_IMAGE_BATCH_V1, 0, 0x1000, prefix, 0, 0],
            [OP_APPLY_IMAGE_BATCH_V1, 0x1000, 0x1000, prefix, 0, pid],
            [OP_APPLY_IMAGE_BATCH_V1, 0, 0x1000, prefix, 0, pid],
            [OP_APPLY_IMAGE_BATCH_V1, 0, 0x1000, prefix, 1 << 63, pid],
            [OP_APPLY_IMAGE_BATCH_V1, 0, 0x1000, prefix - 1, 0, pid],
            [OP_APPLY_IMAGE_BATCH_V1, 0, 0x1000, prefix, 0, 1 << 40],
            [OP_FINISH_IMAGE_V1, 0, 0x40_1002, 0x7fff_fff0, 0, pid],
            [OP_BEGIN_V1, 0, 0, 0, 0, pid],
            [OP_ABORT_V1, 0, 0, 0, 0, pid],
        ] {
            assert_eq!(server_target_v1(&args), None, "{args:?}");
        }
    }

    #[test]
    fn swapped_records_round_trip_and_refuse_a_record_of_no_swap() {
        let value = ImageSwappedRecordV2 {
            pid: own_pid(),
            flags: SWAPPED_SHARED_V1,
            old_root: 0x8000_0000,
            old_incarnation: 3,
            new_root: 0x8010_0000,
            new_incarnation: 4,
            sequence: 1,
            network_delegate: None,
        };
        let bytes = value.encode().unwrap();
        assert_eq!(bytes.len(), IMAGE_SWAPPED_RECORD_BYTES_V2);
        assert_eq!(ImageSwappedRecordV2::decode(&bytes).unwrap(), value);
        let delegated = ImageSwappedRecordV2 {
            network_delegate: Some(NetworkDelegateAtSwapV2 {
                leader: own_pid() + 1,
                boot_entry: 2,
                image_digest: crate::proof::Digest256::from_bytes([0x23; 32]),
            }),
            ..value
        };
        let mut delegated_bytes = delegated.encode().unwrap();
        assert_eq!(
            ImageSwappedRecordV2::decode(&delegated_bytes).unwrap(),
            delegated
        );
        delegated_bytes[60..64].fill(0);
        assert!(ImageSwappedRecordV2::decode(&delegated_bytes).is_err());
        for bad in [
            ImageSwappedRecordV2 {
                new_root: value.old_root,
                ..value
            },
            ImageSwappedRecordV2 {
                old_root: 0x8000_0800,
                ..value
            },
            ImageSwappedRecordV2 { flags: 2, ..value },
            ImageSwappedRecordV2 {
                sequence: 0,
                ..value
            },
            ImageSwappedRecordV2 {
                new_incarnation: 0,
                ..value
            },
            ImageSwappedRecordV2 { pid: 0, ..value },
        ] {
            assert!(bad.encode().is_err(), "{bad:?}");
        }
        let mut torn = bytes;
        torn[0] = b'X';
        assert!(ImageSwappedRecordV2::decode(&torn).is_err());
        assert!(ImageSwappedRecordV2::decode(&bytes[..56]).is_err());
    }
}
