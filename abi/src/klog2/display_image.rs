//! Development-only observation of an unfinished, fixed prompt fragment.
//! Never export the editor, clipboard, process address or arbitrary keystrokes.
use sha2::{Digest, Sha256};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KlogDisplayImageV1 {
    pub generation: u8,
    pub incoming: bool,
    pub image: u8,
    pub session: u8,
    pub job: u64,
    pub request_seq: u64,
    pub step: u64,
    pub nonce: [u8; 16],
    pub pid: u32,
    pub child: u32,
    pub terminal_generation: u32,
    pub window: u16,
    pub focus: u16,
    pub rect: [i32; 4],
    pub length: u16,
    pub cursor: u16,
    pub undo: u32,
    pub draft: [u8; 32],
    pub code: [u8; 32],
    pub signed_digest: [u8; 32],
    pub spawn_seq: u64,
}

impl KlogDisplayImageV1 {
    pub const SIZE: usize = 192;
    pub const DRAFT: &'static [u8; 8] = b"storage ";
    pub fn marker(self) -> u64 {
        2 * u64::from(self.generation) + u64::from(self.incoming)
    }

    pub fn valid(&self) -> bool {
        (1..=4).contains(&self.generation)
            && self.image == 1 + ((self.generation - 1 + u8::from(self.incoming)) % 2)
            && self.session == 0
            && self.terminal_generation != 0
            && self.job > 0
            && self.request_seq > 0
            && self.step > 0
            && self
                .nonce
                .iter()
                .all(|c| matches!(c,b'0'..=b'9'|b'a'..=b'f'))
            && self.pid != 0
            && self.child != 0
            && self.child != self.pid
            && matches!(self.window, 1 | 6)
            && self.focus == self.window
            && self.rect[2] > 0
            && self.rect[3] > 0
            && self.length == Self::DRAFT.len() as u16
            && self.cursor == self.length
            && self.undo != 0
            && self.draft == <[u8; 32]>::from(Sha256::digest(Self::DRAFT))
            && self.code != [0; 32]
            && self.signed_digest != [0; 32]
            && self.spawn_seq != 0
    }

    /// Only the image, step and phase may change within a single transfer.
    pub fn resumes(self, old: Self) -> bool {
        old.valid()
            && self.valid()
            && !old.incoming
            && self.incoming
            && old.step.checked_add(1) == Some(self.step)
            && old.code != self.code
            && self
                == Self {
                    incoming: true,
                    step: self.step,
                    code: self.code,
                    image: self.image,
                    ..old
                }
    }

    pub fn encode(self) -> [u8; Self::SIZE] {
        let mut b = [0; Self::SIZE];
        b[..4].copy_from_slice(b"DX01");
        b[4..8].copy_from_slice(&[
            self.generation,
            self.incoming as u8,
            self.image,
            self.session,
        ]);
        b[8..16].copy_from_slice(&self.job.to_le_bytes());
        b[16..24].copy_from_slice(&self.request_seq.to_le_bytes());
        b[24..32].copy_from_slice(&self.step.to_le_bytes());
        b[32..48].copy_from_slice(&self.nonce);
        b[48..52].copy_from_slice(&self.pid.to_le_bytes());
        b[52..56].copy_from_slice(&self.child.to_le_bytes());
        b[56..60].copy_from_slice(&self.terminal_generation.to_le_bytes());
        b[60..62].copy_from_slice(&self.window.to_le_bytes());
        b[62..64].copy_from_slice(&self.focus.to_le_bytes());
        for (word, value) in b[64..80].chunks_exact_mut(4).zip(self.rect) {
            word.copy_from_slice(&value.to_le_bytes());
        }
        b[80..82].copy_from_slice(&self.length.to_le_bytes());
        b[82..84].copy_from_slice(&self.cursor.to_le_bytes());
        b[84..88].copy_from_slice(&self.undo.to_le_bytes());
        b[88..120].copy_from_slice(&self.draft);
        b[120..152].copy_from_slice(&self.code);
        b[152..184].copy_from_slice(&self.signed_digest);
        b[184..].copy_from_slice(&self.spawn_seq.to_le_bytes());
        b
    }

    pub fn decode(b: &[u8]) -> Option<Self> {
        if b.len() != Self::SIZE || &b[..4] != b"DX01" || b[5] > 1 {
            return None;
        }
        let mut rect = [0; 4];
        for (v, bytes) in rect.iter_mut().zip(b[64..80].chunks_exact(4)) {
            *v = i32::from_le_bytes(bytes.try_into().ok()?);
        }
        let row = Self {
            generation: b[4],
            incoming: b[5] == 1,
            image: b[6],
            session: b[7],
            job: u64::from_le_bytes(b[8..16].try_into().ok()?),
            request_seq: u64::from_le_bytes(b[16..24].try_into().ok()?),
            step: u64::from_le_bytes(b[24..32].try_into().ok()?),
            nonce: b[32..48].try_into().ok()?,
            pid: u32::from_le_bytes(b[48..52].try_into().ok()?),
            child: u32::from_le_bytes(b[52..56].try_into().ok()?),
            terminal_generation: u32::from_le_bytes(b[56..60].try_into().ok()?),
            window: u16::from_le_bytes(b[60..62].try_into().ok()?),
            focus: u16::from_le_bytes(b[62..64].try_into().ok()?),
            rect,
            length: u16::from_le_bytes(b[80..82].try_into().ok()?),
            cursor: u16::from_le_bytes(b[82..84].try_into().ok()?),
            undo: u32::from_le_bytes(b[84..88].try_into().ok()?),
            draft: b[88..120].try_into().ok()?,
            code: b[120..152].try_into().ok()?,
            signed_digest: b[152..184].try_into().ok()?,
            spawn_seq: u64::from_le_bytes(b[184..].try_into().ok()?),
        };
        row.valid().then_some(row)
    }
}

#[test]
fn display_resume_requires_exactly_one_new_step_and_an_unchanged_visible_draft() {
    type Row = KlogDisplayImageV1;
    let old = Row {
        generation: 1,
        incoming: false,
        image: 1,
        session: 0,
        job: 10,
        request_seq: 4,
        step: 18,
        nonce: *b"0123456789abcdef",
        pid: 2,
        child: 4104,
        terminal_generation: 1,
        window: 6,
        focus: 6,
        rect: [0, 0, 1280, 720],
        length: 8,
        cursor: 8,
        undo: 1,
        draft: Sha256::digest(Row::DRAFT).into(),
        code: [9; 32],
        signed_digest: [27; 32],
        spawn_seq: 3,
    };
    let next = Row {
        step: 19,
        incoming: true,
        image: 2,
        code: [8; 32],
        ..old
    };
    assert_eq!(Row::decode(&old.encode()), Some(old));
    assert!(Row::decode(&next.encode()).unwrap().resumes(old));
    assert!(!old.resumes(next));
    assert!(
        !Row {
            code: old.code,
            ..next
        }
        .resumes(old)
    );
    assert!(!Row { step: 1, ..next }.resumes(Row {
        step: u64::MAX,
        ..old
    }));
    for i in 0..Row::SIZE {
        let mut changed = next.encode();
        assert!(Row::decode(&changed[..i]).is_none());
        changed[i] ^= 1;
        if let Some(row) = Row::decode(&changed) {
            assert!(!(row.resumes(old) && row.code == next.code), "byte {i}");
        }
    }
}
