//! KEX1 wire layout shared by the runtime and standalone image tools.
use crate::arch_ids::{EXO_ABI_ARCH_AARCH64, EXO_ABI_ARCH_X86_64};

pub const KEX_MAGIC: u32 = u32::from_le_bytes(*b"KEX1");
/// Unsigned, local projections only. A version 1 signature is never accepted.
pub const KEX_VERSION_V1: u16 = 1;
/// Signed v2 images use the same header layout and an ML-DSA-87 trailer.
pub const KEX_VERSION_V2: u16 = 2;

#[repr(transparent)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KexArch(pub u16);

impl KexArch {
    pub const X86_64: KexArch = KexArch(EXO_ABI_ARCH_X86_64 as u16);
    pub const AARCH64: KexArch = KexArch(EXO_ABI_ARCH_AARCH64 as u16);
}

impl Default for KexArch {
    fn default() -> Self {
        KexArch::X86_64
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct KexTlsDesc {
    pub tdata_vaddr: u64,
    pub tdata_filesz: u32,
    pub tdata_memsz: u32,
    pub tdata_align: u32,
    pub reserved: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KexHeaderV1 {
    pub magic: u32,
    pub version: u16,
    pub arch: KexArch,
    pub flags: u32,
    pub header_len: u32,
    pub entry_vaddr: u64,
    pub initial_stack_size: u32,
    pub reserved0: u32,
    pub tls_desc: KexTlsDesc,
    pub seg_table_off: u32,
    pub seg_count: u16,
    pub reserved1: u16,
    pub import_table_off: u32,
    pub import_count: u16,
    pub reserved2: u16,
    pub cap_manifest_off: u32,
    pub cap_count: u16,
    pub reserved3: u16,
    pub str_table_off: u32,
    pub str_table_len: u32,
    pub hash_desc_off: u32,
    pub sig_off: u32,
    pub sig_len: u32,
}

pub const KEX_SEG_PERM_R: u8 = 1 << 0;
pub const KEX_SEG_PERM_W: u8 = 1 << 1;
pub const KEX_SEG_PERM_X: u8 = 1 << 2;

pub const KEX_SEG_KIND_CODE: u8 = 1;
pub const KEX_SEG_KIND_RODATA: u8 = 2;
pub const KEX_SEG_KIND_DATA: u8 = 3;
pub const KEX_SEG_KIND_BSS: u8 = 4;
pub const KEX_SEG_KIND_TLS: u8 = 5;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct KexSegmentDesc {
    pub vaddr: u64,
    pub memsz: u64,
    pub filesz: u64,
    pub fileoff: u64,
    pub perm: u8,
    pub kind: u8,
    pub align_log2: u8,
    pub flags: u8,
    pub reserved: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct KexCapManifestEntry {
    pub name_off: u32,
    pub type_tag: u32,
    pub rights: u64,
    pub bind: u16,
    pub policy: u16,
    pub flags: u16,
    pub reserved: u32,
}

pub const KEX_CAP_BIND_REQUIRED: u16 = 0;
pub const KEX_CAP_BIND_OPTIONAL: u16 = 1;

pub const KEX_CAP_POLICY_STRICT: u16 = 0;
pub const KEX_SIG_LEN_ML_DSA_87: u32 = 4627;
pub const KEX_DEV_SIGNING_PUBLIC_KEY_ML_DSA_87: &[u8; 2592] =
    include_bytes!("kex_dev_ml_dsa_87.pub");

/// A production build receives only the public RFC 9881 SubjectPublicKeyInfo.
/// The empty file selects the distributed development profile.
const EXTERNAL_SPKI: &[u8] = include_bytes!("kex_release_ml_dsa_87.spki");
const ML_DSA_87_SPKI_PREFIX: &[u8] = &[
    0x30, 0x82, 0x0a, 0x32, 0x30, 0x0b, 0x06, 0x09, 0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x03,
    0x13, 0x03, 0x82, 0x0a, 0x21, 0x00,
];
pub const fn kex_external_signing() -> bool {
    !EXTERNAL_SPKI.is_empty()
}

const _: () = {
    if kex_external_signing() {
        let offset = ML_DSA_87_SPKI_PREFIX.len();
        assert!(
            EXTERNAL_SPKI.len() == offset + 2592,
            "invalid ML-DSA-87 SPKI width"
        );
        let mut i = 0;
        while i < offset {
            assert!(
                EXTERNAL_SPKI[i] == ML_DSA_87_SPKI_PREFIX[i],
                "invalid ML-DSA-87 SPKI header"
            );
            i += 1;
        }
        let mut j = 0;
        while j < 2592 && EXTERNAL_SPKI[offset + j] == KEX_DEV_SIGNING_PUBLIC_KEY_ML_DSA_87[j] {
            j += 1;
        }
        assert!(
            j != 2592,
            "external root must differ from the public development key"
        );
    }
};

pub const fn kex_verification_key() -> &'static [u8] {
    if kex_external_signing() {
        EXTERNAL_SPKI.split_at(ML_DSA_87_SPKI_PREFIX.len()).1
    } else {
        KEX_DEV_SIGNING_PUBLIC_KEY_ML_DSA_87
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct KexHashDescV1 {
    pub alg: u16,
    pub flags: u16,
    pub digest_off: u32,
    pub digest_len: u32,
}
