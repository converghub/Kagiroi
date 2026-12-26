//! Dedicated host FIDO HID transport, version 1. All multibyte fields are
//! little-endian. A report is opaque binary data from the real authenticator.
pub const PORT_NAME: &[u8] = b"tech.kagiroi.fido.v1";
pub const REPORT_BYTES: usize = 64;
pub const MAX_DESCRIPTOR: usize = 512;
pub const HEADER_BYTES: usize = 32;
pub const MAX_BODY: usize = 14 + MAX_DESCRIPTOR;
pub const HELLO: u8 = 1;
pub const REPORT_IN: u8 = 2;
pub const REPORT_OUT: u8 = 3;
pub const WRITE_RESULT: u8 = 4;
pub const REMOVE: u8 = 5;
/// Guest control/data queues are live. The host sends HELLO only after this frame.
pub const PORT_READY: u8 = 6;

#[derive(Clone, Copy)]
pub struct FidoDeviceInfo {
    pub generation: u64,
    pub port: u8,
    pub interface: u8,
    pub vendor: u16,
    pub product: u16,
    pub descriptor_len: u16,
    pub descriptor: [u8; MAX_DESCRIPTOR],
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Header {
    pub kind: u8,
    pub length: usize,
    pub generation: u64,
    pub seq: u64,
}
impl Header {
    pub fn parse(b: &[u8]) -> Option<Self> {
        let b: &[u8; HEADER_BYTES] = b.try_into().ok()?;
        if &b[0..4] != b"KDHF" || b[4] != 1 || b[6..8] != [32, 0] || b[12..16] != [0; 4] {
            return None;
        }
        let kind = b[5];
        let length = u32::from_le_bytes(b[8..12].try_into().ok()?) as usize;
        let generation = u64::from_le_bytes(b[16..24].try_into().ok()?);
        let seq = u64::from_le_bytes(b[24..32].try_into().ok()?);
        let valid = match kind {
            HELLO => (15..=MAX_BODY).contains(&length) && seq == 0,
            REPORT_IN | REPORT_OUT => length == REPORT_BYTES && seq != 0,
            WRITE_RESULT => length == 4 && seq != 0,
            REMOVE => length == 0,
            PORT_READY => length == 0 && generation == 0 && seq == 0,
            _ => false,
        };
        ((generation != 0 || kind == PORT_READY) && valid).then_some(Self {
            kind,
            length,
            generation,
            seq,
        })
    }
    pub fn encode(self, out: &mut [u8; HEADER_BYTES]) {
        out.fill(0);
        out[..4].copy_from_slice(b"KDHF");
        out[4] = 1;
        out[5] = self.kind;
        out[6] = 32;
        out[8..12].copy_from_slice(&(self.length as u32).to_le_bytes());
        out[16..24].copy_from_slice(&self.generation.to_le_bytes());
        out[24..].copy_from_slice(&self.seq.to_le_bytes());
    }
}
impl FidoDeviceInfo {
    pub fn from_hello(header: Header, body: &[u8]) -> Option<Self> {
        if header.kind != HELLO
            || header.generation == 0
            || header.seq != 0
            || body.len() != header.length
            || body.len() < 15
            || body[6..12] != [0xd0, 0xf1, 1, 0, 64, 64]
        {
            return None;
        }
        let descriptor_len = u16::from_le_bytes(body[12..14].try_into().ok()?);
        let desc = &body[14..];
        if desc.len() != descriptor_len as usize
            || desc.len() > MAX_DESCRIPTOR
            || !is_ctap_report(desc)
        {
            return None;
        }
        let mut descriptor = [0; MAX_DESCRIPTOR];
        descriptor[..desc.len()].copy_from_slice(desc);
        Some(Self {
            generation: header.generation,
            vendor: u16::from_le_bytes(body[..2].try_into().ok()?),
            product: u16::from_le_bytes(body[2..4].try_into().ok()?),
            interface: body[4],
            port: body[5],
            descriptor_len,
            descriptor,
        })
    }
}
pub fn is_ctap_report(bytes: &[u8]) -> bool {
    let (mut page, mut usage, mut size, mut count) = (0u32, None, 0u32, 0u32);
    let (mut inside, mut closed, mut input, mut output) = (false, false, false, false);
    let mut i = 0;
    while i < bytes.len() {
        let prefix = bytes[i];
        i += 1;
        if prefix == 0xfe || closed {
            return false;
        }
        let length = match prefix & 3 {
            3 => 4,
            n => n as usize,
        };
        let Some(body) = bytes.get(i..i + length) else {
            return false;
        };
        i += length;
        let value = body
            .iter()
            .enumerate()
            .fold(0u32, |n, (shift, b)| n | (u32::from(*b) << (8 * shift)));
        match prefix & 0xfc {
            0x04 => page = value,
            0x08 => {
                if value > u16::MAX as u32 || usage.is_some() {
                    return false;
                }
                usage = Some((page, value));
            }
            0x74 => size = value,
            0x94 => count = value,
            0xa0 if !inside && value == 1 && usage.take() == Some((0xf1d0, 1)) => inside = true,
            0x80 | 0x90 if inside && size == 8 && count == REPORT_BYTES as u32 && value == 2 => {
                let (flag, need) = if prefix & 0xfc == 0x80 {
                    (&mut input, 0x20)
                } else {
                    (&mut output, 0x21)
                };
                if *flag || usage.take() != Some((0xf1d0, need)) {
                    return false;
                }
                *flag = true;
            }
            0xc0 if inside && length == 0 && usage.is_none() => {
                inside = false;
                closed = true;
            }
            // Logical minimum, maximum and unit properties do not add a report.
            0x14 | 0x24 | 0x34 | 0x44 | 0x54 | 0x64 => {}
            _ => return false,
        }
    }
    closed && input && output
}
