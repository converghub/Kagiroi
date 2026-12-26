//! Actual mapped controlq completion data. No permission or rendering proof.
pub const BYTE_LEN: usize = 160;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CompletionV1 {
    pub pid: u32,
    pub trace: u64,
    pub seq: u64,
    pub image: [u8; 32],
    pub nonce: u64,
    pub projection: u64,
    pub mapping_generation: u64,
    pub fence: u64,
    pub used_index: u16,
    pub used_id: u32,
    pub used_len: u32,
    pub response_digest: [u8; 32],
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mapped_completion_exact_wire_rejects_missing_identity_flags_and_reserved() {
        let v = CompletionV1 {
            pid: 0x1007,
            trace: (1 << 63) | 7,
            seq: 8,
            image: [3; 32],
            nonce: 1,
            projection: 2,
            mapping_generation: 3,
            fence: 8,
            used_index: 1,
            used_id: 0,
            used_len: 408,
            response_digest: [4; 32],
        };
        assert_eq!(CompletionV1::decode(&v.encode()), Some(v));
        assert!(CompletionV1::decode(&v.encode()[..159]).is_none());
        for offset in [
            0, 4, 6, 8, 12, 23, 24, 32, 40, 48, 56, 64, 66, 68, 72, 76, 80, 112, 144, 159,
        ] {
            let mut b = v.encode();
            match offset {
                12 => b[12..16].fill(0),
                23 => b[23] &= 0x7f,
                24 | 32 | 40 | 48 | 56 => b[offset..offset + 8].fill(0),
                80 | 112 => b[offset..offset + 32].fill(0),
                _ => b[offset] ^= 1,
            }
            assert!(CompletionV1::decode(&b).is_none(), "wire offset {offset}");
        }
    }
}
impl CompletionV1 {
    pub fn canonical(&self) -> bool {
        abi::proc::is_dynamic_pid_v1(self.pid)
            && abi::spawn::spawn_trace_requires_stdout_sink_binding(self.trace)
            && self.seq != 0
            && self.image != [0; 32]
            && self.nonce != 0
            && self.projection != 0
            && self.mapping_generation != 0
            && self.fence != 0
            && self.used_index == 1
            && self.used_id == 0
            && self.used_len == 408
            && self.response_digest != [0; 32]
    }
    pub fn encode(&self) -> [u8; BYTE_LEN] {
        let mut b = [0; BYTE_LEN];
        b[..4].copy_from_slice(&0x3144_5047u32.to_le_bytes());
        b[4..8].copy_from_slice(&[1, 0, 160, 0]);
        b[8..12].copy_from_slice(&7u32.to_le_bytes());
        b[12..16].copy_from_slice(&self.pid.to_le_bytes());
        for (o, v) in [
            (16, self.trace),
            (24, self.seq),
            (32, self.nonce),
            (40, self.projection),
            (48, self.mapping_generation),
            (56, self.fence),
        ] {
            b[o..o + 8].copy_from_slice(&v.to_le_bytes());
        }
        b[64..66].copy_from_slice(&self.used_index.to_le_bytes());
        b[68..72].copy_from_slice(&self.used_id.to_le_bytes());
        b[72..76].copy_from_slice(&self.used_len.to_le_bytes());
        b[80..112].copy_from_slice(&self.response_digest);
        b[112..144].copy_from_slice(&self.image);
        b
    }
    pub fn decode(b: &[u8]) -> Option<Self> {
        if b.len() != BYTE_LEN
            || b[..4] != 0x3144_5047u32.to_le_bytes()
            || b[4..8] != [1, 0, 160, 0]
            || b[8..12] != 7u32.to_le_bytes()
            || b[66..68]
                .iter()
                .chain(b[76..80].iter())
                .chain(b[144..].iter())
                .any(|v| *v != 0)
        {
            return None;
        }
        let u64_at = |o| u64::from_le_bytes(b[o..o + 8].try_into().unwrap());
        let v = Self {
            pid: u32::from_le_bytes(b[12..16].try_into().ok()?),
            trace: u64_at(16),
            seq: u64_at(24),
            image: b[112..144].try_into().ok()?,
            nonce: u64_at(32),
            projection: u64_at(40),
            mapping_generation: u64_at(48),
            fence: u64_at(56),
            used_index: u16::from_le_bytes(b[64..66].try_into().ok()?),
            used_id: u32::from_le_bytes(b[68..72].try_into().ok()?),
            used_len: u32::from_le_bytes(b[72..76].try_into().ok()?),
            response_digest: b[80..112].try_into().ok()?,
        };
        v.canonical().then_some(v)
    }
}
