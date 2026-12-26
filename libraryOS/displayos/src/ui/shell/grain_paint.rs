//! Keep particle math and raster time separately, without reading a clock for every dot.
use super::{dots, paint::Surface};

#[derive(Default, Clone, Copy)]
pub struct GrainTiming {
    pub compute_ticks: u64,
    pub paint_ticks: u64,
    pub spots: u64,
}

#[derive(Clone, Copy)]
enum Shape {
    Dot,
    Glow,
}

#[derive(Clone, Copy)]
struct Spot {
    shape: Shape,
    x: f32,
    y: f32,
    radius: f32,
    color: [u8; 3],
    alpha: f32,
}

pub(super) struct GrainBatch<'a, 'b, F> {
    surface: &'a mut Surface<'b>,
    clock: F,
    start: u64,
    paint_ticks: u64,
    painted: u64,
    spots: heapless::Vec<Spot, 32>,
}

impl<'a, 'b, F: Fn() -> u64> GrainBatch<'a, 'b, F> {
    pub fn new(surface: &'a mut Surface<'b>, clock: F) -> Self {
        Self {
            surface,
            start: clock(),
            clock,
            paint_ticks: 0,
            painted: 0,
            spots: heapless::Vec::new(),
        }
    }

    fn push(&mut self, spot: Spot) {
        if self.spots.is_full() {
            self.flush();
        }
        let _ = self.spots.push(spot);
    }

    pub fn dot(&mut self, x: f32, y: f32, radius: f32, color: [u8; 3], alpha: f32) {
        self.push(Spot {
            shape: Shape::Dot,
            x,
            y,
            radius,
            color,
            alpha,
        });
    }

    pub fn glow(&mut self, x: f32, y: f32, radius: f32, color: [u8; 3], alpha: f32) {
        self.push(Spot {
            shape: Shape::Glow,
            x,
            y,
            radius,
            color,
            alpha,
        });
    }

    fn flush(&mut self) {
        let start = (self.clock)();
        let clip = dots::everywhere(self.surface);
        for &Spot {
            shape,
            x,
            y,
            radius,
            color,
            alpha,
        } in &self.spots
        {
            match shape {
                Shape::Dot => dots::dot(self.surface, x, y, radius, color, alpha),
                Shape::Glow => dots::glow(self.surface, clip, x, y, radius, color, alpha),
            }
        }
        self.painted += self.spots.len() as u64;
        self.spots.clear();
        self.paint_ticks += (self.clock)().saturating_sub(start);
    }

    pub fn finish(mut self) -> GrainTiming {
        if !self.spots.is_empty() {
            self.flush();
        }
        GrainTiming {
            compute_ticks: (self.clock)()
                .saturating_sub(self.start)
                .saturating_sub(self.paint_ticks),
            paint_ticks: self.paint_ticks,
            spots: self.painted,
        }
    }
}
