//! A TLS 1.3 HelloRetryRequest is an unauthenticated group hint only.
//! Never use it as a channel, a peer identity or authority for an operation.
extern crate alloc;
use self::alloc::vec::Vec;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Group {
    Hybrid,
    MlKem1024,
}

pub(crate) fn client_hello(host: &str, nonce: [u8; 32], limit: usize) -> Option<Vec<u8>> {
    if host.is_empty() || host.len() > 255 {
        return None;
    }
    let host_bytes = host.as_bytes();
    let mut exts: Vec<u8> = Vec::new();

    let sni_list_len = 1usize + 2 + host_bytes.len();
    let sni_ext_len = 2usize + sni_list_len;
    exts.extend_from_slice(&0x0000u16.to_be_bytes());
    exts.extend_from_slice(&(sni_ext_len as u16).to_be_bytes());
    exts.extend_from_slice(&(sni_list_len as u16).to_be_bytes());
    exts.push(0x00);
    exts.extend_from_slice(&(host_bytes.len() as u16).to_be_bytes());
    exts.extend_from_slice(host_bytes);

    // TLS 1.3 groups X25519MLKEM768 (0x11ec) and MLKEM1024 (0x0202), CertificateVerify ML-DSA-87 (0x0906).
    // RFC 8446 §4.2.8 permits an empty client_shares vector to request HRR.
    // This probe sends no secret and ends before establishing a session.
    exts.extend_from_slice(&[0, 10, 0, 6, 0, 4, 0x11, 0xec, 2, 2]);
    exts.extend_from_slice(&[0, 13, 0, 4, 0, 2, 9, 6]);
    exts.extend_from_slice(&[0, 43, 0, 3, 2, 3, 4]);
    exts.extend_from_slice(&[0, 51, 0, 2, 0, 0]);

    let mut hello: Vec<u8> = Vec::new();
    hello.extend_from_slice(&[0x03, 0x03]); // ClientHello legacy_version
    hello.extend_from_slice(&nonce);
    hello.push(0x00); // session id len
    hello.extend_from_slice(&[0x00, 0x02, 0x13, 0x02]); // cipher suites
    hello.extend_from_slice(&[0x01, 0x00]); // compression methods
    hello.extend_from_slice(&(exts.len() as u16).to_be_bytes());
    hello.extend_from_slice(&exts);

    let mut handshake: Vec<u8> = Vec::new();
    handshake.push(0x01); // ClientHello
    let hs_len = hello.len() as u32;
    handshake.push(((hs_len >> 16) & 0xFF) as u8);
    handshake.push(((hs_len >> 8) & 0xFF) as u8);
    handshake.push((hs_len & 0xFF) as u8);
    handshake.extend_from_slice(&hello);

    let mut record: Vec<u8> = Vec::new();
    record.push(0x16); // handshake
    record.extend_from_slice(&[0x03, 0x01]); // TLS1.0 record layer
    record.extend_from_slice(&(handshake.len() as u16).to_be_bytes());
    record.extend_from_slice(&handshake);
    if record.len() > limit {
        None
    } else {
        Some(record)
    }
}

// Match a complete HelloRetryRequest with the group we offered. A partial
// record, ordinary ServerHello or alert supplies no group observation.
pub(crate) fn requested_group(input: &[u8]) -> Option<Group> {
    const HRR_RANDOM: [u8; 32] = [
        0xcf, 0x21, 0xad, 0x74, 0xe5, 0x9a, 0x61, 0x11, 0xbe, 0x1d, 0x8c, 0x02, 0x1e, 0x65, 0xb8,
        0x91, 0xc2, 0xa2, 0x11, 0x16, 0x7a, 0xbb, 0x8c, 0x5e, 0x07, 0x9e, 0x09, 0xe2, 0xc8, 0xa8,
        0x33, 0x9c,
    ];
    if input.len() < 49 || input[..3] != [22, 3, 3] {
        return None;
    }
    let end = 5 + usize::from(u16::from_be_bytes([input[3], input[4]]));
    if end > input.len()
        || end < 49
        || input[5..7] != [2, 0]
        || 9 + usize::from(u16::from_be_bytes([input[7], input[8]])) != end
        || input[9..11] != [3, 3]
        || input[11..43] != HRR_RANDOM
        || input[43..47] != [0, 0x13, 2, 0]
        || 49 + usize::from(u16::from_be_bytes([input[47], input[48]])) != end
    {
        return None;
    }
    let mut extensions = &input[49..end];
    let (mut version, mut group, mut cookie) = (false, None, false);
    while !extensions.is_empty() {
        if extensions.len() < 4 {
            return None;
        }
        let kind = u16::from_be_bytes([extensions[0], extensions[1]]);
        let len = usize::from(u16::from_be_bytes([extensions[2], extensions[3]]));
        let Some(body) = extensions.get(4..4 + len) else {
            return None;
        };
        match kind {
            43 if !version && body == [3, 4] => version = true,
            51 if group.is_none() && body == [2, 2] => group = Some(Group::MlKem1024),
            51 if group.is_none() && body == [0x11, 0xec] => group = Some(Group::Hybrid),
            44 if !cookie
                && len > 2
                && usize::from(u16::from_be_bytes([body[0], body[1]])) == len - 2 =>
            {
                cookie = true
            }
            _ => return None,
        }
        extensions = &extensions[4 + len..];
    }
    if version { group } else { None }
}
