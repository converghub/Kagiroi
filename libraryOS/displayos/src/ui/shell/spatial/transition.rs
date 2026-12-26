//! A reversible journey between a retained 2D desktop and the actual 3D
//! camera. Keep the playhead in milliseconds; reverse from the frame seen.
use super::Navigation;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Passage {
    at_ms: u64,
    start: u16,
    position: u16,
    entering: bool,
}

impl Passage {
    const DURATION: u16 = 480;
    pub fn new(entering: bool, now: u64, previous: Option<Self>) -> Self {
        let start = previous.map_or(if entering { 0 } else { Self::DURATION }, |p| p.position);
        Self {
            at_ms: now,
            start,
            position: start,
            entering,
        }
    }
    /// An initial GPU upload may take longer than the passage itself.
    /// Start the clock on the first frame the viewer can actually see.
    pub fn resume(&mut self, now: u64) {
        self.at_ms = now;
        self.start = self.position;
    }
    pub fn step(&mut self, now: u64) -> bool {
        let t = now
            .saturating_sub(self.at_ms)
            .min(u64::from(Self::DURATION)) as u16;
        self.position = if self.entering {
            (self.start + t).min(Self::DURATION)
        } else {
            self.start.saturating_sub(t)
        };
        self.position == if self.entering { Self::DURATION } else { 0 }
    }
    fn eased(self) -> f32 {
        let f = f32::from(self.position) / f32::from(Self::DURATION);
        f * f * (3. - 2. * f)
    }
    pub fn strength(self) -> u32 {
        (self.eased() * 256.) as u32
    }
    pub fn apply(self, nav: &mut Navigation) -> u32 {
        nav.approach = ((1. - self.eased()) * 1000.) as u16;
        self.strength()
    }
    /// Draw the city over the already composed desktop. A fixed pair of
    /// spans works for partial rows and wide displays, with no full-screen
    /// allocation. Keep the camera immutable for repaints and reversals.
    pub fn over_desktop(
        self,
        source: &[u32],
        stride: usize,
        [x, y, w, h]: [i32; 4],
        [right, bottom]: [i32; 2],
        mut read: impl FnMut(i32, i32, &mut [u32]) -> bool,
        mut write: impl FnMut(i32, i32, &[u32]),
    ) {
        const SPAN: usize = 256;
        let q = self.strength();
        if q == 0 || stride == 0 || w <= 0 || h <= 0 {
            return;
        }
        let x1 = x.saturating_add(w.min(stride as i32)).min(right);
        let y1 = y
            .saturating_add(h.min((source.len() / stride) as i32))
            .min(bottom);
        let mut under = [0; SPAN];
        let mut pixels = [0; SPAN];
        for dy in y.max(0)..y1 {
            let row = (dy - y) as usize * stride;
            for dx in (x.max(0)..x1).step_by(SPAN) {
                let n = SPAN.min((x1 - dx) as usize);
                let offset = row + (dx - x) as usize;
                let src = &source[offset..offset + n];
                if q == 256 {
                    write(dx, dy, src);
                } else if read(dx, dy, &mut under[..n]) {
                    pixels[..n].copy_from_slice(src);
                    Self::blend(&mut pixels[..n], &under[..n], q);
                    write(dx, dy, &pixels[..n]);
                }
            }
        }
    }

    /// Both layers have the same pixel layout. Blend pairs of channels
    /// without borrowing a carry from a neighbour or dropping the X byte.
    pub fn blend(city: &mut [u32], desktop: &[u32], strength: u32) {
        let q = strength.min(256);
        let p = 256 - q;
        for (to, &from) in city.iter_mut().zip(desktop) {
            let rb = ((*to & 0xff00ff) * q + (from & 0xff00ff) * p) >> 8;
            let g = ((*to & 0xff00) * q + (from & 0xff00) * p) >> 8;
            *to = 0xff00_0000 | (rb & 0xff00ff) | (g & 0xff00);
        }
    }
}
