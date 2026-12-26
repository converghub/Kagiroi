//! The two unsolicited-information commands used by the diagnostic boot.
pub(super) type Report = [u8; 64];
const BROADCAST: u32 = u32::MAX;
fn request(channel: u32, command: u8, payload: &[u8]) -> Report {
    let mut packet = [0u8; 64];
    packet[..4].copy_from_slice(&channel.to_be_bytes());
    packet[4] = command;
    packet[5..7].copy_from_slice(&(payload.len() as u16).to_be_bytes());
    packet[7..7 + payload.len()].copy_from_slice(payload);
    packet
}
pub(super) fn init(nonce: &[u8; 8]) -> Report {
    request(BROADCAST, 0x86, nonce)
}
pub(super) fn init_reply(packet: &Report, nonce: &[u8; 8]) -> Option<u32> {
    if packet[..7] != [255, 255, 255, 255, 0x86, 0, 17]
        || packet[7..15] != *nonce
        || packet[19] != 2
        || packet[23] & 4 == 0
    {
        return None;
    }
    let cid = u32::from_be_bytes(packet[15..19].try_into().ok()?);
    (cid != 0 && cid != BROADCAST).then_some(cid)
}
pub(super) fn get_info(cid: u32) -> Report {
    request(cid, 0x90, &[4])
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Input {
    First,
    More { remaining: u16, index: u8 },
    Complete,
}
impl Input {
    pub(super) fn consume(self, cid: u32, packet: &Report) -> Option<Self> {
        if packet[..4] != cid.to_be_bytes() {
            return None;
        }
        if self == Self::First && packet[4..7] == [0xbb, 0, 1] && matches!(packet[7], 1 | 2) {
            return Some(self);
        }
        match self {
            Self::First => {
                let n = u16::from_be_bytes(packet[5..7].try_into().ok()?);
                if packet[4] != 0x90
                    || !(2..=7609).contains(&n)
                    || packet[7] != 0
                    || packet[8] >> 5 != 5
                {
                    return None;
                }
                if n <= 57 {
                    Some(Self::Complete)
                } else {
                    Some(Self::More {
                        remaining: n - 57,
                        index: 0,
                    })
                }
            }
            Self::More { remaining, index } if packet[4] == index => {
                if remaining <= 59 {
                    Some(Self::Complete)
                } else {
                    Some(Self::More {
                        remaining: remaining - 59,
                        index: index.checked_add(1)?,
                    })
                }
            }
            _ => None,
        }
    }
}
