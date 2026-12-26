//! Record framing for socket-owned receive queues. The producer publishes a
//! header and the entire datagram in one release operation, including empty UDP
//! payloads. A consumer advances over a whole record after its copy succeeds.
use super::{Consumer, Error, Producer, Progress};

pub const OPEN: u16 = 0x5544;
pub const OFFER: usize = 8;
pub const HEADER_BYTES: usize = 24;
pub const BANKS: usize =
    crate::net::NET_SOCK_STATE_MAX_SOCKETS * crate::net::NET_XCHAN_V1_SLOT_COUNT;
pub const ALL_BANKS: usize = crate::net::NETOS_VIRTIO_TCP_MAX_SOCKETS + BANKS;

pub fn bank(channel: usize, socket: u32) -> Option<usize> {
    let index = socket.checked_sub(1)? as usize;
    if channel >= crate::net::NET_XCHAN_V1_SLOT_COUNT
        || index >= crate::net::NET_SOCK_STATE_MAX_SOCKETS
    {
        return None;
    }
    Some(
        crate::net::NETOS_VIRTIO_TCP_MAX_SOCKETS
            + channel * crate::net::NET_SOCK_STATE_MAX_SOCKETS
            + index,
    )
}
pub fn socket_at(channel: usize, number: usize) -> Option<u32> {
    let first = bank(channel, 1)?;
    let id = u32::try_from(number.checked_sub(first)?)
        .ok()?
        .checked_add(1)?;
    (bank(channel, id)? == number).then_some(id)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Peer {
    pub v6: bool,
    pub address: [u8; 16],
    pub port: u16,
}
impl Peer {
    pub fn v4(address: [u8; 4], port: u16) -> Self {
        let mut addr = [0; 16];
        addr[..4].copy_from_slice(&address);
        Self {
            v6: false,
            address: addr,
            port,
        }
    }
    pub fn v6(address: [u8; 16], port: u16) -> Self {
        Self {
            v6: true,
            address,
            port,
        }
    }
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Head {
    pub peer: Peer,
    pub len: usize,
}
impl Head {
    pub fn span(self) -> usize {
        HEADER_BYTES + self.len
    }
    fn encode(self) -> Option<[u8; HEADER_BYTES]> {
        let mut bytes = [0; HEADER_BYTES];
        bytes[0] = if self.peer.v6 { 6 } else { 4 };
        bytes[2..4].copy_from_slice(&u16::try_from(self.len).ok()?.to_le_bytes());
        bytes[4..6].copy_from_slice(&self.peer.port.to_be_bytes());
        bytes[8..].copy_from_slice(&self.peer.address);
        Some(bytes)
    }
    fn decode(bytes: [u8; HEADER_BYTES]) -> Result<Self, Error> {
        let v6 = match bytes[0] {
            4 => false,
            6 => true,
            _ => return Err(Error::Binding),
        };
        if bytes[1] != 0 || bytes[6..8] != [0; 2] || (!v6 && bytes[12..] != [0; 12]) {
            return Err(Error::Binding);
        }
        Ok(Self {
            len: u16::from_le_bytes(bytes[2..4].try_into().unwrap()) as usize,
            peer: Peer {
                v6,
                address: bytes[8..].try_into().unwrap(),
                port: u16::from_be_bytes(bytes[4..6].try_into().unwrap()),
            },
        })
    }
}

pub fn publish(
    writer: &mut Producer<'_>,
    peer: Peer,
    bytes: &[u8],
) -> Result<Option<Progress>, Error> {
    let header = Head {
        peer,
        len: bytes.len(),
    };
    if header.span() > writer.space()? {
        return Ok(None);
    }
    writer.stage_at(0, &header.encode().ok_or(Error::Binding)?)?;
    writer.stage_at(HEADER_BYTES, bytes)?;
    writer.publish_staged(header.span()).map(Some)
}
pub fn next(reader: &Consumer<'_>) -> Result<Option<Head>, Error> {
    let available = reader.readable()?.0;
    if available == 0 {
        return Ok(None);
    }
    let mut bytes = [0; HEADER_BYTES];
    if reader.peek_at(0, &mut bytes)? != HEADER_BYTES {
        return Err(Error::Cursor);
    }
    let head = Head::decode(bytes)?;
    if available < head.span() {
        return Err(Error::Cursor);
    }
    Ok(Some(head))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::net::stream::{CursorPage, PAGE_BYTES};
    use core::sync::atomic::AtomicU8;
    #[test]
    fn empty_wrap_and_full_queues_publish_only_whole_datagrams() {
        let p = CursorPage::new(41, PAGE_BYTES).unwrap();
        let c = CursorPage::new(41, PAGE_BYTES).unwrap();
        let bytes: [AtomicU8; PAGE_BYTES] = core::array::from_fn(|_| AtomicU8::new(0));
        let mut tx = unsafe { Producer::bind(&p, &c, &bytes, 41).unwrap() };
        let mut rx = unsafe { Consumer::bind(&p, &c, &bytes, 41).unwrap() };
        let a = Peer::v4([127, 0, 0, 1], 53);
        let b = Peer::v6([42; 16], 8080);
        assert!(rx.arm_data().unwrap());
        assert!(publish(&mut tx, a, &[9; 4000]).unwrap().unwrap().notify);
        assert!(!publish(&mut tx, b, &[]).unwrap().unwrap().notify);
        assert!(publish(&mut tx, a, &[1; 100]).unwrap().is_none());
        assert_eq!(next(&rx).unwrap(), Some(Head { peer: a, len: 4000 }));
        let mut prefix = [0; 4];
        assert_eq!(rx.peek_at(HEADER_BYTES, &mut prefix), Ok(4));
        assert_eq!(prefix, [9; 4]);
        assert_eq!(next(&rx).unwrap(), Some(Head { peer: a, len: 4000 }));
        rx.consume(HEADER_BYTES + 4000).unwrap();
        assert_eq!(next(&rx).unwrap(), Some(Head { peer: b, len: 0 }));
        publish(&mut tx, a, &[5; 1200]).unwrap().unwrap();
        rx.consume(HEADER_BYTES).unwrap();
        assert_eq!(next(&rx).unwrap(), Some(Head { peer: a, len: 1200 }));
        let mut full = [0; 1200];
        assert_eq!(rx.peek_at(HEADER_BYTES, &mut full), Ok(1200));
        assert_eq!(full, [5; 1200]);
        rx.consume(HEADER_BYTES + 1200).unwrap();
        assert_eq!(next(&rx).unwrap(), None);
    }
    #[test]
    fn bank_identity_requires_the_same_channel_and_udp_slot() {
        for channel in 0..crate::net::NET_XCHAN_V1_SLOT_COUNT {
            for id in 1..=crate::net::NET_SOCK_STATE_MAX_SOCKETS as u32 {
                let n = bank(channel, id).unwrap();
                assert!(n >= crate::net::NETOS_VIRTIO_TCP_MAX_SOCKETS && n < ALL_BANKS);
                assert_eq!(socket_at(channel, n), Some(id));
                assert_eq!(
                    socket_at((channel + 1) % crate::net::NET_XCHAN_V1_SLOT_COUNT, n),
                    None
                );
            }
        }
        assert_eq!(bank(0, 0), None);
        assert_eq!(socket_at(0, 0), None);
    }
}
