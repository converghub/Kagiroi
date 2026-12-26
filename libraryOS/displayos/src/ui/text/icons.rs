#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProofIconKind {
    StructuredReceipt,
    ScreenshotRejected,
    DiagnosticFallback,
    ReleaseParked,
    Accepted,
    Blocked,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProofIconV1 {
    pub kind: ProofIconKind,
    pub label: &'static str,
    pub bitmap_8x8: [u8; 8],
    pub acceptance_eligible: bool,
    pub screenshot_is_proof: bool,
    pub release_proof: bool,
}

pub const PROOF_ICON_COUNT: u8 = 6;

pub const fn proof_icon(kind: ProofIconKind) -> ProofIconV1 {
    match kind {
        ProofIconKind::StructuredReceipt => ProofIconV1 {
            kind,
            label: "receipt",
            bitmap_8x8: [
                0b0011_1100,
                0b0100_0010,
                0b0101_1010,
                0b0100_0010,
                0b0101_1010,
                0b0100_0010,
                0b0011_1100,
                0b0000_0000,
            ],
            acceptance_eligible: false,
            screenshot_is_proof: false,
            release_proof: false,
        },
        ProofIconKind::ScreenshotRejected => ProofIconV1 {
            kind,
            label: "not_proof",
            bitmap_8x8: [
                0b1000_0001,
                0b0100_0010,
                0b0010_0100,
                0b0001_1000,
                0b0001_1000,
                0b0010_0100,
                0b0100_0010,
                0b1000_0001,
            ],
            acceptance_eligible: false,
            screenshot_is_proof: false,
            release_proof: false,
        },
        ProofIconKind::DiagnosticFallback => ProofIconV1 {
            kind,
            label: "diagnostic",
            bitmap_8x8: [
                0b0001_1000,
                0b0011_1100,
                0b0111_1110,
                0b0001_1000,
                0b0001_1000,
                0b0000_0000,
                0b0001_1000,
                0b0000_0000,
            ],
            acceptance_eligible: false,
            screenshot_is_proof: false,
            release_proof: false,
        },
        ProofIconKind::ReleaseParked => ProofIconV1 {
            kind,
            label: "release_false",
            bitmap_8x8: [
                0b0111_1110,
                0b0100_0010,
                0b0100_0010,
                0b0111_1110,
                0b0101_1010,
                0b0100_0010,
                0b0111_1110,
                0b0000_0000,
            ],
            acceptance_eligible: false,
            screenshot_is_proof: false,
            release_proof: false,
        },
        ProofIconKind::Accepted => ProofIconV1 {
            kind,
            label: "accepted",
            bitmap_8x8: [
                0b0000_0001,
                0b0000_0010,
                0b0000_0100,
                0b1000_1000,
                0b0101_0000,
                0b0010_0000,
                0b0000_0000,
                0b0000_0000,
            ],
            acceptance_eligible: false,
            screenshot_is_proof: false,
            release_proof: false,
        },
        ProofIconKind::Blocked => ProofIconV1 {
            kind,
            label: "blocked",
            bitmap_8x8: [
                0b0011_1100,
                0b0100_0010,
                0b1010_0101,
                0b1001_1001,
                0b1001_1001,
                0b1010_0101,
                0b0100_0010,
                0b0011_1100,
            ],
            acceptance_eligible: false,
            screenshot_is_proof: false,
            release_proof: false,
        },
    }
}
