#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MacAddr(pub [u8; 6]);

impl MacAddr {
    pub const BROADCAST: Self = Self([0xFF; 6]);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Ipv4Addr(pub [u8; 4]);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Ipv6Addr(pub [u8; 16]);

impl Ipv6Addr {
    pub const UNSPECIFIED: Self = Self([0; 16]);
    pub const LINK_LOCAL_PREFIX: [u8; 8] = [0xfe, 0x80, 0, 0, 0, 0, 0, 0];

    pub fn is_unspecified(&self) -> bool {
        self.0 == [0; 16]
    }

    pub fn is_link_local(&self) -> bool {
        self.0[0] == 0xfe && (self.0[1] & 0xc0) == 0x80
    }

    pub fn is_multicast(&self) -> bool {
        self.0[0] == 0xff
    }

    pub fn is_all_nodes_multicast(&self) -> bool {
        self.0 == [0xff, 0x02, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1]
    }

    pub fn from_eui64(mac: MacAddr) -> Self {
        let mut addr = [0u8; 16];
        addr[..8].copy_from_slice(&Self::LINK_LOCAL_PREFIX);
        addr[8] = mac.0[0] ^ 0x02;
        addr[9] = mac.0[1];
        addr[10] = mac.0[2];
        addr[11] = 0xff;
        addr[12] = 0xfe;
        addr[13] = mac.0[3];
        addr[14] = mac.0[4];
        addr[15] = mac.0[5];
        Self(addr)
    }
}
