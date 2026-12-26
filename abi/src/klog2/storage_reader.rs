//! A control observation binds a request and its exact attached channel
//! to a successful state or an expected refusal. No command text is logged.
use crate::storage::reader::{ReaderOutcomeV1, ReaderStateV1, STALE_GENERATION};
use crate::storage_channel::StorageFileRejectionV1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KlogStorageReaderObservedV1 {
    pub request_seq: u64,
    pub channel_generation: u64,
    pub attach_receipt_digest: [u8; 32],
    /// The channel's domain-separated name digest of the control request.
    pub command_digest: [u8; 32],
    pub outcome: ReaderOutcomeV1,
}

impl KlogStorageReaderObservedV1 {
    pub const WIRE_BYTES: usize = 88 + ReaderStateV1::WIRE_BYTES;

    pub const MAX_BYTES: usize = 88 + ReaderStateV1::MAX_BYTES;

    pub fn encode(self, b: &mut [u8; Self::MAX_BYTES]) -> &[u8] {
        b.fill(0);
        let mut size = Self::WIRE_BYTES;
        b[..8].copy_from_slice(&self.request_seq.to_le_bytes());
        b[8..16].copy_from_slice(&self.channel_generation.to_le_bytes());
        b[16..48].copy_from_slice(&self.attach_receipt_digest);
        b[48..80].copy_from_slice(&self.command_digest);
        let reason = match self.outcome {
            ReaderOutcomeV1::State(state) => {
                let mut buffer = [0; ReaderStateV1::MAX_BYTES];
                let bytes = state.encode(&mut buffer);
                size = 88 + bytes.len();
                b[88..size].copy_from_slice(bytes);
                0
            }
            ReaderOutcomeV1::Stale => STALE_GENERATION,
            ReaderOutcomeV1::InvalidProgram => crate::storage::reader::INVALID_PROGRAM,
            ReaderOutcomeV1::NotReady => crate::storage::reader::selection::NOT_READY,
            ReaderOutcomeV1::Missing => StorageFileRejectionV1::FileNotFound as u32,
        };
        b[80..84].copy_from_slice(&reason.to_le_bytes());
        &b[..size]
    }

    pub fn decode(b: &[u8]) -> Option<Self> {
        if !ReaderStateV1::wire_length(b.len().checked_sub(88)?) {
            return None;
        }
        let reason = u32::from_le_bytes(b[80..84].try_into().ok()?);
        let outcome = if reason == 0 {
            ReaderOutcomeV1::State(ReaderStateV1::decode(&b[88..])?)
        } else if b.len() != Self::WIRE_BYTES || b[88..].iter().any(|&x| x != 0) {
            return None;
        } else if reason == STALE_GENERATION {
            ReaderOutcomeV1::Stale
        } else if reason == crate::storage::reader::INVALID_PROGRAM {
            ReaderOutcomeV1::InvalidProgram
        } else if reason == crate::storage::reader::selection::NOT_READY {
            ReaderOutcomeV1::NotReady
        } else if reason == StorageFileRejectionV1::FileNotFound as u32 {
            ReaderOutcomeV1::Missing
        } else {
            return None;
        };
        let entry = Self {
            request_seq: u64::from_le_bytes(b[..8].try_into().ok()?),
            channel_generation: u64::from_le_bytes(b[8..16].try_into().ok()?),
            attach_receipt_digest: b[16..48].try_into().ok()?,
            command_digest: b[48..80].try_into().ok()?,
            outcome,
        };
        ((1..u64::MAX).contains(&entry.request_seq)
            && !matches!(entry.outcome,ReaderOutcomeV1::State(state)
                if state.resident.is_some_and(|turn|turn.request_seq!=entry.request_seq))
            && entry.channel_generation > 0
            && entry.attach_receipt_digest != [0; 32]
            && entry.command_digest != [0; 32]
            && b[84..88] == [0; 4])
            .then_some(entry)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reader_observations_refuse_truncation_missing_attribution_and_mixed_outcomes() {
        for outcome in [
            ReaderOutcomeV1::State(ReaderStateV1::default()),
            ReaderOutcomeV1::State(ReaderStateV1 {
                generation: 1,
                module_digest: [42; 32],
                ..ReaderStateV1::default()
            }),
            ReaderOutcomeV1::Stale,
            ReaderOutcomeV1::Missing,
            ReaderOutcomeV1::InvalidProgram,
            ReaderOutcomeV1::NotReady,
        ] {
            let row = KlogStorageReaderObservedV1 {
                request_seq: 123,
                channel_generation: 1,
                attach_receipt_digest: [3; 32],
                command_digest: [4; 32],
                outcome,
            };
            let mut buf = [6; KlogStorageReaderObservedV1::MAX_BYTES];
            let b = row.encode(&mut buf);
            let decode = KlogStorageReaderObservedV1::decode;
            assert_eq!(decode(b), Some(row));
            assert_eq!(decode(&b[..b.len() - 1]), None);
            for range in [0..8, 8..16, 16..48, 48..80] {
                let mut malformed = [0; KlogStorageReaderObservedV1::MAX_BYTES];
                malformed[..b.len()].copy_from_slice(b);
                malformed[range].fill(0);
                assert_eq!(decode(&malformed[..b.len()]), None);
            }
            for index in [83, 84, 88] {
                let mut malformed = [0; KlogStorageReaderObservedV1::MAX_BYTES];
                malformed[..b.len()].copy_from_slice(b);
                malformed[index] ^= 1;
                assert_eq!(decode(&malformed[..b.len()]), None);
            }
        }
    }
}
