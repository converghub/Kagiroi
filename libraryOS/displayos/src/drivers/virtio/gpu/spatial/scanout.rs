//! A diagnostic record of the device commands that actually completed.
//! An advertised mode, renderer configuration or screenshot alone cannot
//! distinguish a large scene from a replicated low-resolution desktop.
use super::{
    BGRA, BOOT_VIEW, Command, Composition, FRAME_SURFACE, FrameFacts, INK_SHADERS, Phase, SAMPLER,
    scene::{SCENE_SURFACE, SCENE_VIEW},
    world::{FAR, NEAR},
};

fn word(packet: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(
        packet.get(at..at.checked_add(4)?)?.try_into().ok()?,
    ))
}

fn scene(packet: &[u8]) -> Option<[u32; 2]> {
    // RESOURCE_CREATE_3D, texture 2D, BGRA render target, Y_0_TOP.
    if packet.len() != 72
        || word(packet, 0)? != 0x204
        || word(packet, 24)? == 0
        || word(packet, 28)? != 2
        || word(packet, 32)? != BGRA
        || word(packet, 36)? != 10
        || word(packet, 64)? != 1
    {
        return None;
    }
    Some([word(packet, 40)?, word(packet, 44)?])
}

fn draw(packet: &[u8]) -> Option<[u32; 5]> {
    let mut stream = packet.get(32..)?;
    if word(packet, 0)? != 0x207 || word(packet, 24)? as usize != stream.len() {
        return None;
    }
    let mut target = 0;
    let mut shaders = [0; 2];
    let (mut views, mut sampled) = (false, false);
    let (mut area, mut flag) = (None, None);
    let (mut drawing, mut resolved) = (false, false);
    while !stream.is_empty() {
        let header = word(stream, 0)?;
        let count = (header >> 16) as usize;
        let (payload, next) = stream.get(4..)?.split_at_checked(count * 4)?;
        let arg = |i: usize| word(payload, 4 * i);
        match header & 0xffff {
            5 => {
                if count != 3 || arg(0)? != 1 {
                    return None;
                }
                target = arg(2)?;
            }
            4 => {
                if count != 7 || arg(0)? != 0 {
                    return None;
                }
                if arg(3)? == 0.4375f32.to_bits() && arg(6)? == 0.5625f32.to_bits() {
                    if target != SCENE_SURFACE || area.is_some() {
                        return None;
                    }
                    area = Some([arg(1)?, arg(2)?, arg(4)?, arg(5)?]);
                } else if area.is_some() && !drawing {
                    return None;
                }
            }
            31 => {
                if count != 2 {
                    return None;
                }
                let stage = arg(1)? as usize;
                *shaders.get_mut(stage)? = arg(0)?;
            }
            10 | 18 => {
                let expected = if header & 0xffff == 10 {
                    [1, 0, BOOT_VIEW, SCENE_VIEW, NEAR, FAR]
                } else {
                    [1, 0, SAMPLER, SAMPLER, SAMPLER, SAMPLER]
                };
                let bound =
                    count == 6 && expected.iter().enumerate().all(|(i, &v)| arg(i) == Some(v));
                if header & 0xffff == 10 {
                    views = bound
                } else {
                    sampled = bound
                }
            }
            12 if shaders == INK_SHADERS && arg(0)? == 1 => {
                if count != 18
                    || arg(1)? != 0
                    || target != FRAME_SURFACE
                    || !drawing
                    || flag.is_some()
                {
                    return None;
                }
                flag = Some(arg(16)?);
            }
            8 => {
                if count != 12 || arg(1)? == 0 || arg(4)? == 0 {
                    return None;
                }
                drawing |= target == SCENE_SURFACE && area.is_some();
                if target == FRAME_SURFACE
                    && shaders == INK_SHADERS
                    && views
                    && sampled
                    && flag.is_some()
                    && arg(1)? == 6
                    && arg(2)? == 4
                    && arg(3)? == 0
                {
                    resolved = true;
                }
            }
            _ => {}
        }
        stream = next;
    }
    let [w, h, x, y] = area?;
    resolved.then_some([w, h, x, y, flag?])
}

// A window may be drawn inline or in a separate submit. Require the
// whole-frame copy as the final command in the final draw packet.
fn copied(packet: &[u8], source: u32, output: u32, w: u32, h: u32) -> bool {
    fn parse(packet: &[u8]) -> Option<[u32; 13]> {
        let mut stream = packet.get(32..)?;
        if word(packet, 0)? != 0x207 || word(packet, 24)? as usize != stream.len() {
            return None;
        }
        while !stream.is_empty() {
            let header = word(stream, 0)?;
            let (operation, more) = stream.split_at_checked(4 + 4 * (header >> 16) as usize)?;
            if header & 0xffff == 17 {
                if !more.is_empty() || header >> 16 != 13 {
                    return None;
                }
                let mut args = [0; 13];
                for (i, field) in args.iter_mut().enumerate() {
                    *field = word(operation, 4 + 4 * i)?
                }
                return Some(args);
            }
            stream = more;
        }
        None
    }
    source != 0
        && source != output
        && output != 0
        && w > 0
        && h > 0
        && parse(packet) == Some([output, 0, 0, 0, 0, source, 0, 0, 0, 0, w, h, 1])
}

#[derive(Default)]
pub(super) struct Commands {
    copied_at: Option<u64>,
    size: Option<[u32; 2]>,
    frame: Option<(u32, u64, [u32; 5])>,
}

impl Commands {
    // Called only after checking the generation, used index, response and fence.
    pub(super) fn completed(&mut self, c: &Command, ordinal: Option<u32>, projected: bool) {
        match c.phase {
            Phase::SceneInit(0) => {
                self.size = scene(c.bytes());
                self.frame = None;
            }
            Phase::DesktopDraw => {
                self.copied_at = None;
                self.frame = None;
                if projected
                    && let Some(n) = ordinal
                    && let Some(v) = draw(c.bytes())
                {
                    self.frame = Some((n, c.fence_id, v));
                }
            }
            Phase::SceneCleanup(_) | Phase::AuditDraw => *self = Self::default(),
            _ => {}
        }
    }

    fn resolve(&self, frame: FrameFacts, ordinal: u64, flush: u64) -> Option<([u32; 2], [u32; 5])> {
        let (n, f, v) = self.frame?;
        (n == frame.ordinal
            && u64::from(n) == ordinal
            && frame.desktop_draw?.fence_id == f
            && frame.flush?.fence_id == flush
            && (f..flush).contains(&self.copied_at?))
        .then_some((self.size?, v))
    }
}

impl Composition {
    pub(super) fn observe_terminal(&mut self, c: &Command, projected: bool) {
        self.observed
            .completed(c, self.frame.map(|f| f.ordinal), projected);
        if self.observed.frame.is_none() {
            return;
        }
        let last = match c.phase {
            Phase::DesktopDraw => self.num_windows == self.inline_windows(),
            Phase::WindowDraw(index) => self.window_batch_end(index) == self.num_windows,
            _ => false,
        };
        if last
            && self.frame_target() == FRAME_SURFACE
            && let Ok(id) = self.frame_resource()
            && copied(
                c.bytes(),
                id,
                self.config.output_resource,
                self.config.output_width,
                self.config.output_height,
            )
        {
            self.observed.copied_at = Some(c.fence_id);
        }
    }
    pub(crate) fn completed_projection(
        &self,
        ordinal: u64,
        flush: u64,
    ) -> Option<([u32; 2], [u32; 5])> {
        self.observed.resolve(self.frame?, ordinal, flush)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn present_must_copy_every_row_into_the_intended_output_at_the_end() {
        let mut p = [0u8; 88];
        for (i, w) in [
            (0, 0x207u32),
            (6, 56),
            (8, 17 | (13 << 16)),
            (9, 7),
            (14, 8),
            (19, 3840),
            (20, 2160),
            (21, 1),
        ] {
            p[4 * i..4 * i + 4].copy_from_slice(&w.to_le_bytes());
        }
        assert!(copied(&p, 8, 7, 3840, 2160));
        for i in (8..p.len() / 4).chain([0, 6]) {
            let mut bad = p;
            bad[i * 4] ^= 1;
            assert!(!copied(&bad, 8, 7, 3840, 2160));
        }
        let mut extra = p.to_vec();
        extra.extend_from_slice(&[1, 0, 0, 0]);
        extra[24] = 60;
        assert!(!copied(&extra, 8, 7, 3840, 2160));
    }
    #[test]
    fn require_one_world_viewport_then_an_ink_resolve_with_its_own_constants() {
        let mut stream = super::super::CommandStream::new();
        let [w, h, a, b] = [3840f32, 2160., 0.4375, 0.5625].map(f32::to_bits);
        let vp = [0, w, h, a, w, h, b];
        stream.push(5, &[1, 1, SCENE_SURFACE]).unwrap();
        stream.push(4, &vp).unwrap();
        let batch = [0, 6, 4, 0, 1, 0, 0, 0, 0, 0, 5, 0];
        let first = stream.len;
        stream.push(8, &batch).unwrap();
        let target = stream.len;
        stream.push(5, &[1, 0, FRAME_SURFACE]).unwrap();
        stream.push(31, &[INK_SHADERS[0], 0]).unwrap();
        stream.push(31, &[INK_SHADERS[1], 1]).unwrap();
        let mut constants = [0; 18];
        constants[0] = 1;
        constants[16] = 1f32.to_bits();
        stream.push(12, &constants).unwrap();
        let sampler = stream.len;
        stream
            .push(18, &[1, 0, SAMPLER, SAMPLER, SAMPLER, SAMPLER])
            .unwrap();
        let views = stream.len;
        stream
            .push(10, &[1, 0, BOOT_VIEW, SCENE_VIEW, NEAR, FAR])
            .unwrap();
        let packet = |s: &super::super::CommandStream| {
            let mut p = std::vec![0u8;32];
            p[..4].copy_from_slice(&0x207u32.to_le_bytes());
            p[24..28].copy_from_slice(&(s.len as u32 * 4).to_le_bytes());
            for w in &s.words[..s.len] {
                p.extend_from_slice(&w.to_le_bytes())
            }
            p
        };
        assert_eq!(draw(&packet(&stream)), None);
        let resolve = stream.len;
        stream.push(8, &batch).unwrap();
        let mut p = packet(&stream);
        assert_eq!(draw(&p), Some([w, h, w, h, 1f32.to_bits()]));
        for i in [
            first + 2,
            first + 5,
            target + 3,
            target + 5,
            sampler + 3,
            views + 4,
            resolve + 2,
            resolve + 5,
        ] {
            let mut bad = p.clone();
            bad[32 + 4 * i..36 + 4 * i].fill(0);
            assert!(draw(&bad).is_none(), "missing draw field {i}");
        }
        for len in 0..p.len() {
            assert!(draw(&p[..len]).is_none());
        }
        p[34..36].copy_from_slice(&u16::MAX.to_le_bytes());
        assert!(draw(&p).is_none());
        stream.push(5, &[1, 1, SCENE_SURFACE]).unwrap();
        stream.push(4, &vp).unwrap();
        assert!(draw(&packet(&stream)).is_none());
    }
}
