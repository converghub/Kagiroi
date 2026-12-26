#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PortWidth {
    U8,
    U16,
    U32,
}

impl PortWidth {
    #[inline(always)]
    pub const fn bytes(self) -> u8 {
        match self {
            PortWidth::U8 => 1,
            PortWidth::U16 => 2,
            PortWidth::U32 => 4,
        }
    }

    #[inline(always)]
    pub const fn from_bytes(bytes: u8) -> Option<Self> {
        match bytes {
            1 => Some(PortWidth::U8),
            2 => Some(PortWidth::U16),
            4 => Some(PortWidth::U32),
            _ => None,
        }
    }
}
