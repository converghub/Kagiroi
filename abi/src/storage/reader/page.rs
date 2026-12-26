//! Pins for the two freestanding AArch64 width functions. Their images
//! are NOT part of this module. Updating a pin needs a new signed service.
//! KLog2 carries counts and a small identifier, never a virtual address.
use sha2::{Digest, Sha256};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum Width {
    Lead = 1,
    Rest = 2,
}

impl Width {
    pub const ALL: [Self; 2] = [Self::Lead, Self::Rest];
    pub const fn bytes(self) -> usize {
        match self {
            Self::Lead => 24,
            Self::Rest => 16,
        }
    }

    pub const fn digest(self) -> [u8; 32] {
        match self {
            Self::Lead => [
                193, 247, 18, 212, 29, 78, 104, 213, 159, 41, 162, 187, 171, 145, 175, 232, 141, 3,
                157, 20, 62, 156, 198, 31, 126, 21, 118, 126, 32, 0, 207, 227,
            ],
            Self::Rest => [
                207, 1, 251, 19, 168, 208, 71, 35, 100, 131, 154, 149, 138, 3, 96, 176, 53, 115,
                116, 19, 44, 188, 184, 93, 63, 255, 224, 239, 153, 37, 5, 167,
            ],
        }
    }

    pub fn identify(bytes: &[u8]) -> Option<Self> {
        let hash: [u8; 32] = Sha256::digest(bytes).into();
        Self::ALL
            .into_iter()
            .find(|id| id.bytes() == bytes.len() && id.digest() == hash)
    }

    pub const fn expected(self, offset: u32, remaining: u32) -> u32 {
        match self {
            Self::Lead if offset == 0 => 2,
            Self::Lead => 1,
            Self::Rest => remaining,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PageTurn {
    pub width: Width,
    /// Set only after the RX page was unmapped and its slot was confirmed free.
    pub retired: bool,
    /// Includes the initial check of all 36 inputs and the canary execution.
    pub calls: u32,
}

impl PageTurn {
    pub fn encode(self) -> [u8; 8] {
        let mut out = [0; 8];
        out[..4].copy_from_slice(&[
            self.width as u8,
            u8::from(!self.retired),
            36,
            u8::from(self.retired),
        ]);
        out[4..].copy_from_slice(&self.calls.to_le_bytes());
        out
    }

    pub(super) fn decode(raw: &[u8], epoch: u64, module: [u8; 32]) -> Option<Self> {
        let input: &[u8; 8] = raw.try_into().ok()?;
        let width = match input[0] {
            1 => Width::Lead,
            2 => Width::Rest,
            _ => return None,
        };
        let retired = epoch % 2 == 0;
        let calls = u32::from_le_bytes(input[4..].try_into().unwrap());
        let value = Self {
            width,
            retired,
            calls,
        };
        (epoch != 0
            && calls > 36
            && input == &value.encode()
            && module == if retired { [0; 32] } else { width.digest() })
        .then_some(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_fixed_functions_with_complete_install_and_retirement_receipts() {
        assert_eq!(Width::identify(&[]), None);
        assert_ne!(Width::Lead.digest(), Width::Rest.digest());
        for width in Width::ALL {
            assert!(Width::identify(&[0; 24][..width.bytes()]).is_none());
            for retired in [false, true] {
                let t = PageTurn {
                    width,
                    retired,
                    calls: 37,
                };
                let raw = t.encode();
                let epoch = if retired { 2 } else { 1 };
                let wanted = if retired { [0; 32] } else { width.digest() };
                assert_eq!(PageTurn::decode(&raw, epoch, wanted), Some(t));
                for n in 0..raw.len() {
                    assert!(PageTurn::decode(&raw[..n], epoch, wanted).is_none());
                }
                for i in 0..5 {
                    let mut bad = raw;
                    bad[i] ^= 1;
                    assert!(PageTurn::decode(&bad, epoch, wanted).is_none());
                }
                assert!(PageTurn::decode(&raw, epoch + 1, wanted).is_none());
                assert!(PageTurn::decode(&raw, epoch, [99; 32]).is_none());
            }
        }
    }
}
