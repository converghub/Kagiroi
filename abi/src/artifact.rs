#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ArtifactRefV1 {
    pub kind: u16,
    pub format: u16,
    pub flags: u32,
    pub id_lo: u64,
    pub id_hi: u64,
}
