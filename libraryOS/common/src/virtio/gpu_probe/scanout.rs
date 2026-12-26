//! Fixed 2D scanout observations. Pixels/composition are guest CPU work.
use abi::gpu_arm::Mode;
pub const BYTE_LEN: usize = 256;
pub const WIDTH: u32 = 320;
pub const HEIGHT: u32 = 240;
pub const FRAME_CYCLE_COUNT: u16 = 12;
pub const FRAME_INTERVAL_MS: u64 = 100;
pub const fn frame_count(mode: Mode) -> u16 {
    if matches!(mode, Mode::FrameCycleClose) {
        FRAME_CYCLE_COUNT
    } else {
        2
    }
}
pub const fn command_count(mode: Mode) -> u16 {
    // GET + CREATE/ATTACH/SCANOUT + TRANSFER/FLUSH per frame + cursor control5 + retirement3.
    12 + 2 * frame_count(mode)
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScanoutV3 {
    pub mode: Mode,
    pub pid: u32,
    pub trace: u64,
    pub seq: u64,
    pub nonce: u64,
    pub projection: u64,
    pub mapping: u64,
    pub used: u16,
    pub cursor_used: u16,
    pub cursor_digest: [u8; 32],
    pub first_frame: [u8; 32],
    pub second_frame: [u8; 32],
    pub responses: [u8; 32],
    pub frame_count: u16,
    pub first_present_ms: u64,
    pub last_present_ms: u64,
    pub frames: [u8; 32],
}
impl ScanoutV3 {
    pub fn canonical(&self) -> bool {
        self.mode.has_scanout()
            && abi::proc::is_dynamic_pid_v1(self.pid)
            && abi::spawn::spawn_trace_requires_stdout_sink_binding(self.trace)
            && self.seq != 0
            && self.nonce != 0
            && self.projection != 0
            && self.mapping != 0
            && self.used == command_count(self.mode)
            && self.frame_count == frame_count(self.mode)
            && self.cursor_used == 3
            && self.cursor_digest != [0; 32]
            && self.first_frame != [0; 32]
            && self.second_frame != [0; 32]
            && self.first_frame != self.second_frame
            && self.responses != [0; 32]
            && self.frames != [0; 32]
            && self
                .last_present_ms
                .checked_sub(self.first_present_ms)
                .is_some_and(|delta| {
                    self.mode != Mode::FrameCycleClose
                        || delta >= u64::from(FRAME_CYCLE_COUNT - 1) * FRAME_INTERVAL_MS
                })
    }
    pub fn encode(&self) -> [u8; BYTE_LEN] {
        let mut b = [0; BYTE_LEN];
        b[..4].copy_from_slice(&0x3153_4347u32.to_le_bytes());
        b[4..6].copy_from_slice(&3u16.to_le_bytes());
        b[6..8].copy_from_slice(&(BYTE_LEN as u16).to_le_bytes());
        b[8..12].copy_from_slice(&7u32.to_le_bytes());
        b[12..16].copy_from_slice(&self.pid.to_le_bytes());
        for (o, v) in [
            (16, self.trace),
            (24, self.seq),
            (32, self.nonce),
            (40, self.projection),
            (48, self.mapping),
            (208, self.first_present_ms),
            (216, self.last_present_ms),
        ] {
            b[o..o + 8].copy_from_slice(&v.to_le_bytes());
        }
        for (o, v) in [
            (56, WIDTH as u16),
            (58, HEIGHT as u16),
            (60, command_count(self.mode)),
            (62, self.used),
            (192, self.cursor_used),
            (194, 3),
            (200, self.frame_count),
        ] {
            b[o..o + 2].copy_from_slice(&v.to_le_bytes());
        }
        for (o, v) in [
            (64, &self.first_frame),
            (96, &self.second_frame),
            (128, &self.responses),
            (160, &self.cursor_digest),
            (224, &self.frames),
        ] {
            b[o..o + 32].copy_from_slice(v);
        }
        b[196..200].copy_from_slice(&(self.mode as u32).to_le_bytes());
        b
    }
    pub fn decode(b: &[u8]) -> Option<Self> {
        if b.len() != BYTE_LEN
            || b[..4] != 0x3153_4347u32.to_le_bytes()
            || b[4..6] != 3u16.to_le_bytes()
            || b[6..8] != (BYTE_LEN as u16).to_le_bytes()
            || b[8..12] != 7u32.to_le_bytes()
            || b[56..58] != (WIDTH as u16).to_le_bytes()
            || b[58..60] != (HEIGHT as u16).to_le_bytes()
            || b[194..196] != 3u16.to_le_bytes()
            || b[202..208].iter().any(|v| *v != 0)
        {
            return None;
        }
        let mode = Mode::from_code(u32::from_le_bytes(b[196..200].try_into().ok()?))?;
        if b[60..62] != command_count(mode).to_le_bytes() {
            return None;
        }
        let n = |o| u64::from_le_bytes(b[o..o + 8].try_into().unwrap());
        let v = Self {
            mode,
            pid: u32::from_le_bytes(b[12..16].try_into().ok()?),
            trace: n(16),
            seq: n(24),
            nonce: n(32),
            projection: n(40),
            mapping: n(48),
            used: u16::from_le_bytes(b[62..64].try_into().ok()?),
            cursor_used: u16::from_le_bytes(b[192..194].try_into().ok()?),
            cursor_digest: b[160..192].try_into().ok()?,
            first_frame: b[64..96].try_into().ok()?,
            second_frame: b[96..128].try_into().ok()?,
            responses: b[128..160].try_into().ok()?,
            frame_count: u16::from_le_bytes(b[200..202].try_into().ok()?),
            first_present_ms: n(208),
            last_present_ms: n(216),
            frames: b[224..256].try_into().ok()?,
        };
        v.canonical().then_some(v)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn scanout_wire_rejects_partial_cycle_mode_mix_short_duration_and_legacy() {
        for mode in [Mode::ScanoutClose, Mode::FrameCycleClose] {
            let v = ScanoutV3 {
                mode,
                pid: 0x1007,
                trace: (1 << 63) | 7,
                seq: 7,
                nonce: 1,
                projection: 1,
                mapping: 9,
                used: command_count(mode),
                cursor_used: 3,
                cursor_digest: [4; 32],
                first_frame: [1; 32],
                second_frame: [2; 32],
                responses: [3; 32],
                frame_count: frame_count(mode),
                first_present_ms: 100,
                last_present_ms: 1200,
                frames: [5; 32],
            };
            assert_eq!(ScanoutV3::decode(&v.encode()), Some(v));
            for b in [v.encode()[..200].to_vec(), v.encode()[..255].to_vec()] {
                assert!(ScanoutV3::decode(&b).is_none());
            }
            for offset in [0, 4, 6, 8, 56, 58, 60, 62, 192, 194, 196, 200, 202, 207] {
                let mut b = v.encode();
                b[offset] ^= 1;
                assert!(ScanoutV3::decode(&b).is_none(), "{offset}");
            }
            for offset in [12, 16, 24, 32, 40, 48, 64, 96, 128, 160, 224] {
                let mut b = v.encode();
                let len = if offset == 12 {
                    4
                } else if offset < 56 {
                    8
                } else {
                    32
                };
                b[offset..offset + len].fill(0);
                assert!(ScanoutV3::decode(&b).is_none(), "{offset}");
            }
            assert!(
                !ScanoutV3 {
                    second_frame: v.first_frame,
                    ..v
                }
                .canonical()
            );
            assert!(
                !ScanoutV3 {
                    last_present_ms: 99,
                    ..v
                }
                .canonical()
            );
            if mode == Mode::FrameCycleClose {
                assert!(
                    !ScanoutV3 {
                        last_present_ms: 1199,
                        ..v
                    }
                    .canonical()
                );
                assert!(
                    !ScanoutV3 {
                        frame_count: 2,
                        ..v
                    }
                    .canonical()
                );
                assert!(!ScanoutV3 { used: 16, ..v }.canonical());
            }
            let mut b = v.encode();
            b[4..8].copy_from_slice(&[2, 0, 200, 0]);
            assert!(ScanoutV3::decode(&b).is_none());
        }
    }
}
