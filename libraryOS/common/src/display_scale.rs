//! The one definition of the display's scale: how many device pixels one
//! unit of the desktop takes, in quarters (1 to 2 in quarter steps, then 3 or 4).
//!
//! The scale is chosen when an image is built (`KAGIROI_UI_SCALE_QUARTERS`,
//! from `run --scale`) and stays the same until the guest ends. The desktop
//! is laid out in units and drawn in device pixels; Wayland clients hear the
//! scale through `wp_fractional_scale_v1` and size their buffers with it.
//! Everything that converts between the two takes the arithmetic from here,
//! so the shell, the window manager, the Wayland server and the host tools
//! round the same way.

/// Device pixels per four units of the desktop. 4–8 for the desktop, 12 or 16 for a large display.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct DisplayScale {
    quarters: u8,
}

/// The build environment variable that carries the scale to DisplayOS, as
/// the decimal number of quarters. Absent means 1x.
pub const BUILD_ENV: &str = "KAGIROI_UI_SCALE_QUARTERS";

/// The terminal's text cell at 1x.
pub const BASE_CELL: (u32, u32) = (9, 16);

/// The smallest display the desktop is laid out on, in units. A display
/// holds a scale when it has at least this many units each way.
pub const MIN_UNITS: (u32, u32) = (640, 400);

/// `wp_fractional_scale_v1.preferred_scale` counts in 120ths.
const WAYLAND_DENOMINATOR: u32 = 120;

/// The scale an image is built with, read from the build environment of the
/// crate that expands this. A value that is not a supported number of
/// quarters stops the build.
#[macro_export]
macro_rules! build_display_scale {
    () => {
        match $crate::display_scale::DisplayScale::from_build_env(option_env!(
            "KAGIROI_UI_SCALE_QUARTERS"
        )) {
            Some(scale) => scale,
            None => panic!("KAGIROI_UI_SCALE_QUARTERS must be 4, 5, 6, 7, 8, 12 or 16"),
        }
    };
}

/// The device pixel a position falls on when four units take `quarters`
/// pixels: half a pixel rounds up. A Wayland surface counts its own way (a
/// whole `buffer_scale`, or the display's scale), so the arithmetic is also
/// here by itself.
pub const fn px_at(quarters: i32, units: i32) -> i32 {
    ((units as i64 * quarters as i64 + 2).div_euclid(4)) as i32
}

/// The units nearest to a device extent at `quarters` pixels to four units.
pub const fn units_nearest_at(quarters: i32, px: i32) -> i32 {
    ((px as i64 * 4 + quarters as i64 / 2).div_euclid(quarters as i64)) as i32
}

/// The most units whose pixels (`px_at`) fit a device extent.
pub const fn units_within_at(quarters: i32, px: i32) -> i32 {
    let nearest = units_nearest_at(quarters, px);
    if px_at(quarters, nearest) > px {
        nearest - 1
    } else {
        nearest
    }
}

/// A device pixel offset as a 24.8 fixed-point coordinate in units.
pub const fn surface_fixed_at(quarters: i32, px: i32) -> i32 {
    let fixed = (px as i64 * 256 * 4).div_euclid(quarters as i64);
    if fixed > i32::MAX as i64 {
        i32::MAX
    } else if fixed < i32::MIN as i64 {
        i32::MIN
    } else {
        fixed as i32
    }
}

/// The device pixels that cover a run of units: its start rounds down and
/// its end up, so nothing that changed is left out.
pub const fn px_cover_at(quarters: i32, at: i32, len: i32) -> (i32, i32) {
    let start = (at as i64 * quarters as i64).div_euclid(4);
    let end = ((at as i64 + len as i64) * quarters as i64 + 3).div_euclid(4);
    (start as i32, (end - start) as i32)
}

impl DisplayScale {
    pub const ONE: Self = Self { quarters: 4 };
    pub const MIN_QUARTERS: u32 = 4;
    pub const MAX_QUARTERS: u32 = 16;

    pub const fn from_quarters(quarters: u32) -> Option<Self> {
        if matches!(quarters, Self::MIN_QUARTERS..=8 | 12 | Self::MAX_QUARTERS) {
            Some(Self {
                quarters: quarters as u8,
            })
        } else {
            None
        }
    }

    pub const fn quarters(self) -> u32 {
        self.quarters as u32
    }

    pub const fn is_one(self) -> bool {
        self.quarters == 4
    }

    /// Accept quarter steps from 1 to 2, plus 3 and 4 for large displays.
    /// At most two decimal places are allowed, including trailing zeroes.
    pub fn parse(text: &str) -> Option<Self> {
        let (whole, fraction) = match text.split_once('.') {
            Some((whole, fraction)) => (whole, fraction),
            None => (text, ""),
        };
        let digits = |v: &str| v.bytes().all(|b| b.is_ascii_digit());
        if whole.len() != 1 || !digits(whole) || fraction.len() > 2 || !digits(fraction) {
            return None;
        }
        if text.contains('.') && fraction.is_empty() {
            return None;
        }
        let whole = u32::from(whole.as_bytes()[0] - b'0');
        let hundredths = match fraction.len() {
            0 => 0,
            1 => u32::from(fraction.as_bytes()[0] - b'0') * 10,
            _ => {
                u32::from(fraction.as_bytes()[0] - b'0') * 10
                    + u32::from(fraction.as_bytes()[1] - b'0')
            }
        };
        if hundredths % 25 != 0 {
            return None;
        }
        Self::from_quarters(whole * 4 + hundredths / 25)
    }

    /// The scale an image is built with: the value of `BUILD_ENV` as the
    /// compiler saw it (`option_env!`). Absent is 1x; a value that is not a
    /// supported number of quarters is `None`, which the caller turns into a
    /// build error.
    pub const fn from_build_env(value: Option<&str>) -> Option<Self> {
        let Some(value) = value else {
            return Some(Self::ONE);
        };
        // The build emits the canonical decimal spelling, never a leading zero.
        let quarters = match value.as_bytes() {
            [digit @ b'1'..=b'9'] => (*digit - b'0') as u32,
            [b'1', ones @ b'0'..=b'9'] => 10 + (*ones - b'0') as u32,
            _ => return None,
        };
        Self::from_quarters(quarters)
    }

    /// The device pixel a position in units falls on: half a pixel rounds up,
    /// so neighbours that share an edge in units share it in pixels.
    pub const fn px(self, units: i32) -> i32 {
        px_at(self.quarters as i32, units)
    }

    /// The device pixels of a thickness: what `px` gives, and at least one
    /// pixel for anything that is there at all. A hairline stays a hairline
    /// of the same weight wherever it stands.
    pub const fn px_len(self, units: i32) -> i32 {
        if units <= 0 {
            0
        } else {
            let px = self.px(units);
            if px < 1 { 1 } else { px }
        }
    }

    /// Where a run of `len` units that starts at `at` lies in device pixels,
    /// as `(start, length)`. A long run ends where its far edge falls, so
    /// runs that touch in units touch in pixels. A thin one (three units or
    /// less: lines, dots, gaps) keeps its thickness instead.
    pub const fn px_span(self, at: i32, len: i32) -> (i32, i32) {
        let start = self.px(at);
        if len <= 0 {
            (start, 0)
        } else if len <= 3 {
            (start, self.px_len(len))
        } else {
            (start, self.px(at + len) - start)
        }
    }

    /// The unit a device pixel lies in.
    pub const fn units(self, px: i32) -> i32 {
        (px * 4).div_euclid(self.quarters as i32)
    }

    /// The whole units a device extent holds.
    pub const fn units_in(self, px: u32) -> u32 {
        (px as u64 * 4 / self.quarters as u64) as u32
    }

    /// The units nearest to a device extent: the size a Wayland client is
    /// asked for when the window manager wants `px` pixels.
    pub const fn units_nearest(self, px: i32) -> i32 {
        units_nearest_at(self.quarters as i32, px)
    }

    /// The device pixels of a client's buffer for a surface of `units`:
    /// `wp_fractional_scale_v1` has clients round half away from zero.
    pub const fn buffer_px(self, units: i32) -> i32 {
        if units >= 0 {
            (units * self.quarters as i32 + 2) / 4
        } else {
            -((-units * self.quarters as i32 + 2) / 4)
        }
    }

    /// A device pixel offset as the 24.8 fixed-point surface coordinate a
    /// Wayland client hears for it.
    pub const fn surface_fixed(self, px: i32) -> i32 {
        surface_fixed_at(self.quarters as i32, px)
    }

    /// The terminal's text cell in device pixels: 16 units tall is always a
    /// whole number of pixels, and the width rounds like any position.
    pub const fn cell(self) -> (usize, usize) {
        (
            self.px(BASE_CELL.0 as i32) as usize,
            (BASE_CELL.1 * self.quarters as u32 / 4) as usize,
        )
    }

    /// `wp_fractional_scale_v1.preferred_scale`.
    pub const fn wayland_preferred_scale(self) -> u32 {
        self.quarters as u32 * WAYLAND_DENOMINATOR / 4
    }

    /// `wl_output.scale`: the whole scale a client without fractional scaling
    /// draws at, which is never less than the real one.
    pub const fn wayland_output_scale(self) -> i32 {
        (self.quarters as i32 + 3) / 4
    }

    /// Whether a display of `width`x`height` device pixels has room for the
    /// desktop at this scale (`MIN_UNITS`).
    pub const fn fits(self, width: u32, height: u32) -> bool {
        self.units_in(width) >= MIN_UNITS.0 && self.units_in(height) >= MIN_UNITS.1
    }

    /// The smallest display in device pixels that `fits`.
    pub const fn min_display(self) -> (u32, u32) {
        let q = self.quarters as u32;
        ((MIN_UNITS.0 * q).div_ceil(4), (MIN_UNITS.1 * q).div_ceil(4))
    }
}

impl Default for DisplayScale {
    fn default() -> Self {
        Self::ONE
    }
}

impl core::fmt::Display for DisplayScale {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let whole = self.quarters / 4;
        match self.quarters % 4 {
            0 => write!(f, "{whole}"),
            1 => write!(f, "{whole}.25"),
            2 => write!(f, "{whole}.5"),
            _ => write!(f, "{whole}.75"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn desktop_steps() -> impl Iterator<Item = DisplayScale> {
        (4..=8).map(|q| DisplayScale::from_quarters(q).unwrap())
    }

    #[test]
    fn fractional_steps_end_at_two_and_larger_scales_are_integral() {
        for (text, quarters) in [
            ("1", 4),
            ("1.0", 4),
            ("1.00", 4),
            ("1.25", 5),
            ("1.5", 6),
            ("1.50", 6),
            ("1.75", 7),
            ("2", 8),
            ("2.0", 8),
            ("3", 12),
            ("3.0", 12),
            ("4", 16),
            ("4.00", 16),
        ] {
            let scale = DisplayScale::parse(text).unwrap_or_else(|| panic!("{text}"));
            assert_eq!(scale.quarters(), quarters, "{text}");
        }
        for text in [
            "", "0", "0.75", "1.1", "1.2", "1.3", "1.33", "1.251", "1.", ".5", "2.25", "2.5",
            "2.75", "3.25", "3.5", "3.75", "4.25", "5", "10", "1,5", "1.5x", "x1.5", " 1.5",
            "1.5 ", "+1.5", "-1", "1e0", "auto", "１",
        ] {
            assert_eq!(DisplayScale::parse(text), None, "{text:?}");
        }
        for quarters in [0, 1, 3, 9, 10, 11, 13, 14, 15, 17, 20, u32::MAX] {
            assert_eq!(DisplayScale::from_quarters(quarters), None);
        }
        for scale in desktop_steps() {
            assert_eq!(DisplayScale::parse(&scale.to_string()), Some(scale));
        }
        assert_eq!(DisplayScale::default(), DisplayScale::ONE);
        assert!(DisplayScale::ONE.is_one());
    }

    #[test]
    fn the_build_environment_names_quarters_and_nothing_else() {
        assert_eq!(DisplayScale::from_build_env(None), Some(DisplayScale::ONE));
        for q in (4..=8u32).chain([12, 16]) {
            let text = q.to_string();
            assert_eq!(
                DisplayScale::from_build_env(Some(&text)),
                DisplayScale::from_quarters(q)
            );
        }
        for text in [
            "", "0", "3", "9", "04", "4 ", "1.5", "six", "11", "15", "17", "012", "016",
        ] {
            assert_eq!(DisplayScale::from_build_env(Some(text)), None, "{text:?}");
        }
    }

    #[test]
    fn large_displays_round_trip_whole_units_and_their_boundary_pixels() {
        for (m, cell, extent) in [(3, (27, 48), (1280, 720)), (4, (36, 64), (960, 540))] {
            let s = DisplayScale::from_quarters(m * 4).unwrap();
            assert_eq!(DisplayScale::parse(&s.to_string()), Some(s));
            assert_eq!(s.cell(), cell);
            assert_eq!(s.wayland_preferred_scale(), m * 120);
            assert_eq!(s.wayland_output_scale(), m as i32);
            assert_eq!((s.units_in(3840), s.units_in(2160)), extent);
            let (w, h) = (640 * m, 400 * m);
            assert_eq!(s.min_display(), (w, h));
            assert!(s.fits(w, h));
            assert!(!s.fits(w - 1, h) && !s.fits(w, h - 1));
            for unit in -64..=1280 {
                let n = m as i32;
                let x = unit * n;
                assert_eq!(s.px_span(unit, 1), (x, n));
                assert_eq!(s.px_span(unit, 7), (x, 7 * n));
                assert_eq!(s.px(unit + 1) - s.px(unit), n);
                assert_eq!(s.buffer_px(unit), x);
                assert_eq!(s.surface_fixed(x), unit * 256);
                for offset in 0..n {
                    assert_eq!(s.units(x + offset), unit);
                    assert_eq!(s.units_nearest(x + offset), unit + (offset + n / 2) / n);
                    assert_eq!(s.surface_fixed(x + offset), unit * 256 + offset * 256 / n);
                }
            }
        }
    }

    #[test]
    fn one_changes_nothing() {
        let one = DisplayScale::ONE;
        for v in [-1280, -17, -1, 0, 1, 2, 3, 9, 16, 719, 1280, 3840] {
            assert_eq!(one.px(v), v);
            assert_eq!(one.units(v), v);
            assert_eq!(one.units_nearest(v), v);
            assert_eq!(one.buffer_px(v), v);
            assert_eq!(one.surface_fixed(v), v * 256);
            for len in [0, 1, 2, 3, 4, 40, 380] {
                assert_eq!(one.px_span(v, len), (v, len));
            }
        }
        assert_eq!(one.px_len(0), 0);
        assert_eq!(one.px_len(-3), 0);
        assert_eq!(one.cell(), (9, 16));
        assert_eq!(one.wayland_preferred_scale(), 120);
        assert_eq!(one.wayland_output_scale(), 1);
        assert_eq!(one.min_display(), (640, 400));
    }

    #[test]
    fn positions_round_half_up_and_edges_stay_shared() {
        let at = |q: u32| DisplayScale::from_quarters(q).unwrap();
        assert_eq!(
            [1, 2, 3, 4, 22, 40].map(|v| at(5).px(v)),
            [1, 3, 4, 5, 28, 50]
        );
        assert_eq!(
            [1, 2, 3, 4, 22, 40].map(|v| at(6).px(v)),
            [2, 3, 5, 6, 33, 60]
        );
        assert_eq!(
            [1, 2, 3, 4, 22, 40].map(|v| at(7).px(v)),
            [2, 4, 5, 7, 39, 70]
        );
        assert_eq!([1, 22, 40].map(|v| at(8).px(v)), [2, 44, 80]);
        assert_eq!(at(6).px(-1), -1);
        assert_eq!(at(6).px(-2), -3);
        for scale in desktop_steps() {
            let mut edge = scale.px(-64);
            for v in -64..2000 {
                // Long runs that touch in units touch in pixels.
                let (start, len) = scale.px_span(v, 7);
                assert_eq!(start, scale.px(v));
                assert_eq!(start + len, scale.px(v + 7));
                // Positions never go backwards or skip more than two pixels.
                let next = scale.px(v + 1);
                assert!(next > edge - 1 && next - scale.px(v) <= 2, "{scale} {v}");
                edge = next;
                // A pixel lies in the unit it was drawn for, within one unit.
                let back = scale.units(scale.px(v));
                assert!((back - v).abs() <= 1, "{scale} {v} {back}");
                assert_eq!(scale.units_nearest(scale.buffer_px(v)), v, "{scale} {v}");
            }
        }
    }

    #[test]
    fn thin_runs_keep_one_thickness_wherever_they_stand() {
        let thickness = |q: u32, len: i32| {
            let scale = DisplayScale::from_quarters(q).unwrap();
            let first = scale.px_span(0, len).1;
            for at in -50..500 {
                assert_eq!(scale.px_span(at, len), (scale.px(at), first), "{q} {at}");
            }
            assert_eq!(first, scale.px_len(len));
            first
        };
        assert_eq!([1, 2, 3].map(|len| thickness(5, len)), [1, 3, 4]);
        assert_eq!([1, 2, 3].map(|len| thickness(6, len)), [2, 3, 5]);
        assert_eq!([1, 2, 3].map(|len| thickness(7, len)), [2, 4, 5]);
        assert_eq!([1, 2, 3].map(|len| thickness(8, len)), [2, 4, 6]);
        for scale in desktop_steps() {
            assert_eq!(scale.px_span(12, 0), (scale.px(12), 0));
            assert_eq!(scale.px_span(12, -5), (scale.px(12), 0));
        }
    }

    #[test]
    fn the_terminal_cell_is_a_whole_number_of_pixels() {
        let cells: Vec<_> = desktop_steps().map(DisplayScale::cell).collect();
        assert_eq!(cells, [(9, 16), (11, 20), (14, 24), (16, 28), (18, 32)]);
        for scale in desktop_steps() {
            // A grid whose top is on a cell row in units is on one in pixels.
            let (_, cell_h) = scale.cell();
            for row in 0..200 {
                assert_eq!(scale.px(row * 16), row * cell_h as i32);
            }
        }
    }

    #[test]
    fn wayland_hears_the_real_scale() {
        let heard: Vec<_> = desktop_steps()
            .map(|s| (s.wayland_preferred_scale(), s.wayland_output_scale()))
            .collect();
        assert_eq!(heard, [(120, 1), (150, 2), (180, 2), (210, 2), (240, 2)]);
        for scale in desktop_steps() {
            // What the client is asked for comes back as the buffer the
            // window manager then shows, and a pixel inside it is a
            // coordinate inside the surface.
            for px in [1, 2, 37, 640, 913, 996, 1280, 1920, 2160, 3840] {
                let units = scale.units_nearest(px);
                let buffer = scale.buffer_px(units);
                assert!((buffer - px).abs() <= 1, "{scale} {px} {units} {buffer}");
                assert_eq!(scale.units_nearest(buffer), units);
                let last = scale.surface_fixed(buffer - 1);
                assert!(last >= 0 && last < units * 256, "{scale} {px} {last}");
            }
            assert_eq!(scale.surface_fixed(0), 0);
        }
        let half = DisplayScale::from_quarters(6).unwrap();
        assert_eq!(half.surface_fixed(3), 2 * 256);
        assert_eq!(half.surface_fixed(1), 170);
        assert_eq!(half.buffer_px(3), 5);
        assert_eq!(half.buffer_px(-3), -5);
    }

    #[test]
    fn a_surface_with_a_whole_buffer_scale_uses_the_same_arithmetic() {
        // `buffer_scale` 2 and 3 are 8 and 12 quarters.
        for (quarters, n) in [(4, 1), (8, 2), (12, 3)] {
            for v in [-7, -1, 0, 1, 5, 24, 913] {
                assert_eq!(px_at(quarters, v), v * n);
                assert_eq!(units_nearest_at(quarters, v * n), v);
                assert_eq!(units_within_at(quarters, v * n), v);
                assert_eq!(surface_fixed_at(quarters, v * n), v * 256);
                assert_eq!(px_cover_at(quarters, v, 3), (v * n, 3 * n));
            }
        }
        // What changed is covered whole, and a tile is never overfilled.
        assert_eq!(px_cover_at(6, 1, 1), (1, 2));
        assert_eq!(px_cover_at(5, 3, 2), (3, 4));
        assert_eq!(px_cover_at(7, -1, 2), (-2, 4));
        for quarters in 4..=8 {
            for px in 1..2200 {
                let units = units_within_at(quarters, px);
                assert!(px_at(quarters, units) <= px, "{quarters} {px}");
                assert!(px_at(quarters, units + 1) > px, "{quarters} {px}");
                let (start, len) = px_cover_at(quarters, px, 5);
                assert!(start <= px_at(quarters, px) && start + len >= px_at(quarters, px + 5));
            }
        }
        assert_eq!(surface_fixed_at(4, i32::MAX), i32::MAX);
        assert_eq!(surface_fixed_at(8, i32::MIN), i32::MIN);
    }

    #[test]
    fn the_build_macro_reads_the_default_build_as_one() {
        // This crate is built without the variable: the default build.
        const BUILT: DisplayScale = crate::build_display_scale!();
        if option_env!("KAGIROI_UI_SCALE_QUARTERS").is_none() {
            assert_eq!(BUILT, DisplayScale::ONE);
        }
    }

    #[test]
    fn a_display_must_hold_the_smallest_desktop() {
        let at = |q: u32| DisplayScale::from_quarters(q).unwrap();
        assert!(at(4).fits(640, 400));
        assert!(!at(4).fits(639, 400));
        assert!(at(5).fits(1280, 720));
        assert!(at(6).fits(1280, 720));
        assert!(at(7).fits(1280, 720));
        assert!(!at(8).fits(1280, 720));
        assert!(at(8).fits(1280, 800));
        assert!(at(8).fits(1920, 1080));
        assert_eq!(at(6).units_in(1280), 853);
        assert_eq!(at(6).units_in(1920), 1280);
        assert_eq!(at(5).units_in(1080), 864);
        for scale in desktop_steps() {
            let (w, h) = scale.min_display();
            assert!(scale.fits(w, h), "{scale}");
            assert!(!scale.fits(w - 1, h) && !scale.fits(w, h - 1), "{scale}");
        }
        assert_eq!(at(8).min_display(), (1280, 800));
        assert_eq!(at(5).min_display(), (800, 500));
    }
}
