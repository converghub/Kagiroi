//! Replies to the volatile reader control on a StorageChannel. A successful
//! reply is not file data. It conveys no write or durability authority.
use crate::storage_channel::StorageFileRejectionV1;
use core::fmt;
pub mod page;
pub mod selection;

/// A syntactically valid generation precondition did not hold.
pub const STALE_GENERATION: u32 = 605;
pub const INVALID_PROGRAM: u32 = 606;
pub const MAX_MODULE_BYTES: usize = 101;

/// Bind both parts of the module-control request, even on rejection.
pub fn module_command_digest(namespace: u32, name: &[u8], module: &[u8]) -> [u8; 32] {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update(b"kagiroi.storage.reader_module.v1\0");
    h.update(namespace.to_le_bytes());
    h.update((name.len() as u64).to_le_bytes());
    h.update(name);
    h.update((module.len() as u64).to_le_bytes());
    h.update(module);
    h.finalize().into()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ResidentTurnV1 {
    /// PID and instruction range of the service processing this control,
    /// before any newly selected version may take its first request.
    pub pid: u32,
    pub image: u32,
    pub request_seq: u64,
    pub dispatched: [u64; 2],
    pub text_digest: [u8; 32],
}

impl ResidentTurnV1 {
    fn decode(bytes: &[u8]) -> Option<Self> {
        let b: &[u8; 64] = bytes.try_into().ok()?;
        let value = Self {
            pid: u32::from_le_bytes(b[..4].try_into().ok()?),
            image: u32::from_le_bytes(b[4..8].try_into().ok()?),
            request_seq: u64::from_le_bytes(b[8..16].try_into().ok()?),
            dispatched: [
                u64::from_le_bytes(b[16..24].try_into().ok()?),
                u64::from_le_bytes(b[24..32].try_into().ok()?),
            ],
            text_digest: b[32..].try_into().ok()?,
        };
        (value.pid > 0
            && matches!(value.image, 1 | 2)
            && (1..u64::MAX).contains(&value.request_seq)
            && value.dispatched[(value.image - 1) as usize] != 0
            && value.dispatched[0]
                .checked_add(value.dispatched[1])
                .is_some()
            && value.text_digest != [0; 32])
            .then_some(value)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ReaderStateV1 {
    pub generation: u64,
    pub original_reads: u64,
    pub candidate_reads: u64,
    pub faults: u64,
    /// Successful device reads of the candidate, excluding setup comparisons.
    pub candidate_transfers: u64,
    /// Zero-padded widths. A module cannot also select a static schedule.
    pub widths: [u8; 8],
    /// SHA-256 of the exact loaded bytes. Zero for static schedules and the original.
    pub module_digest: [u8; 32],
    pub resident: Option<ResidentTurnV1>,
    pub page: Option<page::PageTurn>,
    /// Exact predecessor retired by a direct native-to-native switch.
    /// Persists on status replies until the next successful change.
    pub previous_page: Option<page::PageTurn>,
}

impl ReaderStateV1 {
    pub const WIRE_BYTES: usize = 56;

    pub const MODULE_BYTES: usize = Self::WIRE_BYTES + 32;
    pub const RESIDENT_BYTES: usize = Self::MODULE_BYTES + 64;
    pub const PAGE_BYTES: usize = Self::RESIDENT_BYTES + 8;
    pub const MAX_BYTES: usize = Self::PAGE_BYTES + 8;

    pub const fn wire_length(n: usize) -> bool {
        matches!(
            n,
            Self::WIRE_BYTES
                | Self::MODULE_BYTES
                | Self::RESIDENT_BYTES
                | Self::PAGE_BYTES
                | Self::MAX_BYTES
        )
    }

    pub fn encode(self, b: &mut [u8; Self::MAX_BYTES]) -> &[u8] {
        let module = self.module_digest != [0; 32];
        b[..4].copy_from_slice(if module { b"SR02" } else { b"SR01" });
        b[4..8].fill(0);
        b[8..16].copy_from_slice(&self.generation.to_le_bytes());
        b[16..24].copy_from_slice(&self.original_reads.to_le_bytes());
        b[24..32].copy_from_slice(&self.candidate_reads.to_le_bytes());
        b[32..40].copy_from_slice(&self.faults.to_le_bytes());
        b[40..48].copy_from_slice(&self.candidate_transfers.to_le_bytes());
        b[48..56].copy_from_slice(&self.widths);
        if self.previous_page.is_some() && self.page.is_none() {
            b.fill(0);
            return b;
        }
        if let Some(turn) = self.resident {
            b[..4].copy_from_slice(b"SR03");
            b[56..88].copy_from_slice(&self.module_digest);
            b[88..92].copy_from_slice(&turn.pid.to_le_bytes());
            b[92..96].copy_from_slice(&turn.image.to_le_bytes());
            b[96..104].copy_from_slice(&turn.request_seq.to_le_bytes());
            b[104..112].copy_from_slice(&turn.dispatched[0].to_le_bytes());
            b[112..120].copy_from_slice(&turn.dispatched[1].to_le_bytes());
            b[120..Self::RESIDENT_BYTES].copy_from_slice(&turn.text_digest);
            if let Some(page) = self.page {
                b[Self::RESIDENT_BYTES..Self::PAGE_BYTES].copy_from_slice(&page.encode());
                if let Some(old) = self.previous_page {
                    b[..4].copy_from_slice(b"SR05");
                    b[Self::PAGE_BYTES..].copy_from_slice(&old.encode());
                    b
                } else {
                    b[..4].copy_from_slice(b"SR04");
                    &b[..Self::PAGE_BYTES]
                }
            } else {
                &b[..Self::RESIDENT_BYTES]
            }
        } else if self.page.is_some() {
            // Never silently downgrade a malformed extended receipt.
            b.fill(0);
            b
        } else if module {
            b[56..88].copy_from_slice(&self.module_digest);
            &b[..Self::MODULE_BYTES]
        } else {
            &b[..56]
        }
    }

    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let b = bytes.get(..Self::WIRE_BYTES)?;
        let (module_digest, resident) = match (&b[..4], bytes.len()) {
            (b"SR01", Self::WIRE_BYTES) => ([0; 32], None),
            (b"SR02", Self::MODULE_BYTES) if bytes[56..] != [0; 32] => {
                (bytes[56..].try_into().ok()?, None)
            }
            (b"SR03", Self::RESIDENT_BYTES)
            | (b"SR04", Self::PAGE_BYTES)
            | (b"SR05", Self::MAX_BYTES) => (
                bytes[56..88].try_into().ok()?,
                Some(ResidentTurnV1::decode(&bytes[88..Self::RESIDENT_BYTES])?),
            ),
            _ => return None,
        };
        if b[4..8] != [0; 4] {
            return None;
        }
        let num = |start: usize| u64::from_le_bytes(b[start..start + 8].try_into().unwrap());
        let state = Self {
            generation: num(8),
            original_reads: num(16),
            candidate_reads: num(24),
            faults: num(32),
            candidate_transfers: num(40),
            widths: b[48..].try_into().ok()?,
            module_digest,
            resident,
            page: if bytes.len() >= Self::PAGE_BYTES {
                Some(page::PageTurn::decode(
                    &bytes[Self::RESIDENT_BYTES..Self::PAGE_BYTES],
                    num(8),
                    module_digest,
                )?)
            } else {
                None
            },
            previous_page: if bytes.len() == Self::MAX_BYTES {
                let epoch = num(8);
                if epoch < 3 || epoch % 2 == 0 || resident?.image != 2 {
                    return None;
                }
                let old = page::PageTurn::decode(&bytes[Self::PAGE_BYTES..], epoch - 1, [0; 32])?;
                if old.width.digest() == module_digest {
                    return None;
                }
                Some(old)
            } else {
                None
            },
        };
        let n = state
            .widths
            .iter()
            .take_while(|&&w| (1..=8).contains(&w))
            .count();
        (state.widths[n..].iter().all(|w| *w == 0)
            && (n == 0 || module_digest == [0; 32])
            && (state.generation % 2 == 1) == (n != 0 || module_digest != [0; 32])
            && state.generation != u64::MAX
            && state.faults <= state.generation / 2)
            .then_some(state)
    }
}

impl fmt::Display for ReaderStateV1 {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(out, "reader g={} code=", self.generation)?;
        if let Some(p) = self.page.filter(|p| !p.retired) {
            write!(out, "native-{}", p.width as u8)?;
        } else if self.module_digest != [0; 32] {
            out.write_str("wasm-")?;
            for byte in &self.module_digest[..8] {
                write!(out, "{byte:02x}")?;
            }
        } else if self.widths[0] == 0 {
            out.write_str("original")?;
        } else {
            for width in self.widths.iter().take_while(|&&width| width != 0) {
                write!(out, "{width}")?;
            }
        }
        write!(
            out,
            " reads={}/{} faults={} transfers={}",
            self.original_reads, self.candidate_reads, self.faults, self.candidate_transfers
        )?;
        if let Some(v) = self.resident {
            write!(
                out,
                " served-by={}/{} calls={}/{}",
                v.pid, v.image, v.dispatched[0], v.dispatched[1]
            )?;
        }
        Ok(())
    }
}

/// Only these channel error pairs describe an expected negative trial.
/// A timeout, a malformed request, and device loss never count as one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReaderOutcomeV1 {
    State(ReaderStateV1),
    Stale,
    Missing,
    InvalidProgram,
    NotReady,
}

impl ReaderOutcomeV1 {
    pub fn rejection(error: u32, reason: u32) -> Option<Self> {
        use crate::storage_channel::STORAGE_CHANNEL_COMPLETION_NOT_FOUND_V1;
        if error == 1 && reason == STALE_GENERATION {
            Some(Self::Stale)
        } else if error == 1 && reason == INVALID_PROGRAM {
            Some(Self::InvalidProgram)
        } else if error == 1 && reason == selection::NOT_READY {
            Some(Self::NotReady)
        } else if error == u32::from(STORAGE_CHANNEL_COMPLETION_NOT_FOUND_V1)
            && reason == StorageFileRejectionV1::FileNotFound as u32
        {
            Some(Self::Missing)
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resident_reply_is_never_a_legacy_reply_and_requires_a_measured_image() {
        let mut b = [0; ReaderStateV1::MAX_BYTES];
        let state = ReaderStateV1 {
            generation: 1,
            module_digest: [2; 32],
            resident: Some(ResidentTurnV1 {
                pid: 3,
                image: 1,
                request_seq: 123,
                dispatched: [123, 0],
                text_digest: [17; 32],
            }),
            ..Default::default()
        };
        assert_eq!(ReaderStateV1::decode(state.encode(&mut b)), Some(state));
        for n in 0..ReaderStateV1::RESIDENT_BYTES {
            assert!(ReaderStateV1::decode(&b[..n]).is_none());
        }
        for (i, n) in [(88, 4), (92, 4), (96, 8), (104, 8), (120, 32)] {
            let mut bad = b;
            bad[i..i + n].fill(0);
            assert!(ReaderStateV1::decode(&bad[..ReaderStateV1::RESIDENT_BYTES]).is_none());
        }
        b[92] = 2;
        assert!(ReaderStateV1::decode(&b[..ReaderStateV1::RESIDENT_BYTES]).is_none());
        let width = page::Width::Rest;
        let extended = ReaderStateV1 {
            module_digest: width.digest(),
            page: Some(page::PageTurn {
                width,
                retired: false,
                calls: 37,
            }),
            ..state
        };
        assert_eq!(
            ReaderStateV1::decode(extended.encode(&mut b)),
            Some(extended)
        );
        for n in 0..ReaderStateV1::PAGE_BYTES {
            assert!(ReaderStateV1::decode(&b[..n]).is_none());
        }
        b[152] ^= 1;
        assert!(ReaderStateV1::decode(&b[..ReaderStateV1::PAGE_BYTES]).is_none());
        let old = page::PageTurn {
            width: page::Width::Lead,
            retired: true,
            calls: 63,
        };
        let peer = ResidentTurnV1 {
            image: 2,
            dispatched: [100, 23],
            ..state.resident.unwrap()
        };
        let direct = ReaderStateV1 {
            generation: 3,
            resident: Some(peer),
            previous_page: Some(old),
            ..extended
        };
        assert_eq!(ReaderStateV1::decode(direct.encode(&mut b)), Some(direct));
        for n in 0..b.len() {
            assert!(ReaderStateV1::decode(&b[..n]).is_none());
        }
        for invalid in [
            ReaderStateV1 {
                generation: 1,
                ..direct
            },
            ReaderStateV1 {
                generation: 2,
                ..direct
            },
            ReaderStateV1 {
                page: None,
                ..direct
            },
            ReaderStateV1 {
                resident: None,
                ..direct
            },
            ReaderStateV1 {
                resident: state.resident,
                ..direct
            },
            ReaderStateV1 {
                previous_page: Some(page::PageTurn { width, ..old }),
                ..direct
            },
            ReaderStateV1 {
                previous_page: Some(page::PageTurn {
                    retired: false,
                    ..old
                }),
                ..direct
            },
            ReaderStateV1 {
                previous_page: Some(page::PageTurn { calls: 36, ..old }),
                ..direct
            },
        ] {
            assert!(ReaderStateV1::decode(invalid.encode(&mut b)).is_none());
        }
    }

    #[test]
    fn reader_state_rejects_noncanonical_and_impossible_programs() {
        let active = ReaderStateV1 {
            generation: 1,
            module_digest: [0; 32],
            widths: [2, 1, 0, 0, 0, 0, 0, 0],
            original_reads: 2,
            candidate_reads: 3,
            candidate_transfers: 9,
            resident: None,
            page: None,
            previous_page: None,
            faults: 0,
        };
        for state in [
            ReaderStateV1::default(),
            active,
            ReaderStateV1 {
                widths: [0; 8],
                module_digest: [4; 32],
                ..active
            },
            ReaderStateV1 {
                generation: 2,
                faults: 1,
                widths: [0; 8],
                ..active
            },
        ] {
            let mut buffer = [7; ReaderStateV1::MAX_BYTES];
            let wire = state.encode(&mut buffer);
            assert_eq!(ReaderStateV1::decode(wire), Some(state));
            assert!(ReaderStateV1::decode(&wire[1..]).is_none());
        }
        let module = ReaderStateV1 {
            widths: [0; 8],
            module_digest: [1; 32],
            ..active
        };
        let mut buffer = [0; ReaderStateV1::MAX_BYTES];
        module.encode(&mut buffer);
        assert!(ReaderStateV1::decode(&buffer[..56]).is_none());
        buffer[48] = 1;
        assert!(ReaderStateV1::decode(&buffer[..ReaderStateV1::MODULE_BYTES]).is_none());
        buffer[48..].fill(0);
        assert!(ReaderStateV1::decode(&buffer[..ReaderStateV1::MODULE_BYTES]).is_none());
        for (index, value) in [(0, 0), (4, 1), (8, 0), (32, 1), (48, 0), (49, 9), (55, 2)] {
            let mut wire = [0; ReaderStateV1::MAX_BYTES];
            active.encode(&mut wire);
            wire[index] = value;
            assert!(
                ReaderStateV1::decode(&wire[..ReaderStateV1::WIRE_BYTES]).is_none(),
                "{index}"
            );
        }
        assert_eq!(
            ReaderOutcomeV1::rejection(1, STALE_GENERATION),
            Some(ReaderOutcomeV1::Stale)
        );
        assert_eq!(
            ReaderOutcomeV1::rejection(3, 602),
            Some(ReaderOutcomeV1::Missing)
        );
        for pair in [(1, 502), (3, STALE_GENERATION), (1, 602), (3, 403), (0, 0)] {
            assert_eq!(ReaderOutcomeV1::rejection(pair.0, pair.1), None);
        }
    }
}
