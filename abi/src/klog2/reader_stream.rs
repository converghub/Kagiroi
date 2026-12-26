//! DisplayOS observed the fixed child on the peer-bound terminal channel.
//! The first event reports a pending frame. Each subsequent event binds
//! the returned bytes to a reader transition. Generation four additionally
//! requires a clean child exit. No addresses or file content are recorded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KlogReaderStreamV1 {
    pub generation: u32,
    pub job: u64,
    pub request_seq: u64,
    pub nonce: [u8; 16],
    pub pid: u32,
    pub send_fd: u32,
    pub receive_fd: u32,
    pub file_fd: u32,
    pub position: u32,
    pub source_port: u16,
    pub listener_port: u16,
    pub received_hash: [u8; 32],
}

impl KlogReaderStreamV1 {
    pub const SIZE: usize = 96;
    pub fn encode(&self) -> [u8; Self::SIZE] {
        let mut data = [0; Self::SIZE];
        data[..4].copy_from_slice(b"KS01");
        data[4..8].copy_from_slice(&self.generation.to_le_bytes());
        data[8..16].copy_from_slice(&self.job.to_le_bytes());
        data[16..24].copy_from_slice(&self.request_seq.to_le_bytes());
        data[24..40].copy_from_slice(&self.nonce);
        for (word, value) in data[40..60].chunks_exact_mut(4).zip([
            self.pid,
            self.send_fd,
            self.receive_fd,
            self.file_fd,
            self.position,
        ]) {
            word.copy_from_slice(&value.to_le_bytes());
        }
        data[60..62].copy_from_slice(&self.source_port.to_le_bytes());
        data[62..64].copy_from_slice(&self.listener_port.to_le_bytes());
        data[64..].copy_from_slice(&self.received_hash);
        data
    }

    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let b: &[u8; Self::SIZE] = bytes.try_into().ok()?;
        if &b[..4] != b"KS01" {
            return None;
        }
        let u32_at = |n: usize| u32::from_le_bytes(b[n..n + 4].try_into().unwrap());
        let row = Self {
            generation: u32_at(4),
            job: u64::from_le_bytes(b[8..16].try_into().ok()?),
            request_seq: u64::from_le_bytes(b[16..24].try_into().ok()?),
            nonce: b[24..40].try_into().ok()?,
            pid: u32_at(40),
            send_fd: u32_at(44),
            receive_fd: u32_at(48),
            file_fd: u32_at(52),
            position: u32_at(56),
            source_port: u16::from_le_bytes(b[60..62].try_into().ok()?),
            listener_port: u16::from_le_bytes(b[62..64].try_into().ok()?),
            received_hash: b[64..96].try_into().ok()?,
        };
        let initial = row.generation == 0;
        let fds = [row.send_fd, row.receive_fd, row.file_fd];
        (row.generation <= 4
            && row.job != 0
            && row.pid > 0
            && row
                .nonce
                .iter()
                .all(|c| matches!(c,b'0'..=b'9'|b'a'..=b'f'))
            && (row.request_seq == 0) == initial
            && row.request_seq != u64::MAX
            && (row.received_hash == [0; 32]) == initial
            && row.position == 3
            && row.source_port != 0
            && row.listener_port != 0
            && row.source_port != row.listener_port
            && fds
                .iter()
                .enumerate()
                .all(|(i, fd)| *fd >= 3 && *fd < i32::MAX as u32 && !fds[..i].contains(fd)))
        .then_some(row)
    }

    pub fn same_connection(&self, other: &Self) -> bool {
        Self {
            generation: other.generation,
            request_seq: other.request_seq,
            received_hash: other.received_hash,
            ..*self
        } == *other
    }
}

#[test]
fn stream_witness_requires_unique_handles_and_the_receiving_transition() {
    let row = KlogReaderStreamV1 {
        generation: 0,
        job: 17,
        request_seq: 0,
        nonce: *b"90abcdef78901234",
        pid: 333,
        send_fd: 5,
        receive_fd: 6,
        file_fd: 3,
        position: 3,
        source_port: 49153,
        listener_port: 49152,
        received_hash: [0; 32],
    };
    let decode = KlogReaderStreamV1::decode;
    assert_eq!(decode(&row.encode()), Some(row));
    let next = KlogReaderStreamV1 {
        generation: 1,
        request_seq: 11,
        received_hash: [3; 32],
        ..row
    };
    assert_eq!(decode(&next.encode()), Some(next));
    assert!(row.same_connection(&next));
    assert!(!row.same_connection(&KlogReaderStreamV1 { file_fd: 8, ..next }));
    for bad in [
        KlogReaderStreamV1 {
            generation: 5,
            ..next
        },
        KlogReaderStreamV1 {
            position: 4,
            ..next
        },
        KlogReaderStreamV1 {
            source_port: 49152,
            ..next
        },
        KlogReaderStreamV1 { file_fd: 6, ..row },
        KlogReaderStreamV1 {
            received_hash: [3; 32],
            ..row
        },
        KlogReaderStreamV1 {
            request_seq: 0,
            ..next
        },
        KlogReaderStreamV1 { job: 0, ..next },
    ] {
        assert_eq!(decode(&bad.encode()), None);
    }
}
