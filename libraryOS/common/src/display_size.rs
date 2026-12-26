//! The one definition of the default display size and of the geometry that
//! evidence producers and their host verifiers derive from a display size.
//!
//! A size is chosen when an image is built (`KAGIROI_FB_MIN_W/H`) and when
//! its display device is created (`xres`/`yres`). Everything that samples or
//! bounds pixels takes the size from here, so guest and host cannot disagree.
//! Sources that cannot depend on this crate (the Kernel entry, the boot
//! script, the broker and the Python tools) repeat `DEFAULT` as a literal;
//! xtask's `default_display_size_mirrors` test keeps every copy equal.

/// Width and height of one display in pixels. Both are non-zero.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct DisplaySize {
    pub width: u32,
    pub height: u32,
}

/// Bytes a P6 header may occupy ahead of the RGB rows of a screen dump.
pub const PPM_HEADER_ALLOWANCE: u64 = 8192;

/// Columns of the exposed backdrop margin, counted from the outer edge.
pub const DAWN_MARGIN_FIRST_OFFSET: usize = 2;
pub const DAWN_MARGIN_LAST_OFFSET: usize = 8;

impl DisplaySize {
    /// Used when neither the build nor the caller names a size.
    pub const DEFAULT: Self = Self {
        width: 1280,
        height: 720,
    };

    pub const fn new(width: u32, height: u32) -> Option<Self> {
        if width == 0 || height == 0 {
            None
        } else {
            Some(Self { width, height })
        }
    }

    /// Parse `<width>x<height>` with plain decimal fields.
    pub fn parse(text: &str) -> Option<Self> {
        let (width, height) = text.split_once('x')?;
        let field = |v: &str| {
            (!v.is_empty() && v.len() <= 5 && v.bytes().all(|b| b.is_ascii_digit()))
                .then(|| v.parse::<u32>().ok())
                .flatten()
        };
        Self::new(field(width)?, field(height)?)
    }

    pub const fn pixels(self) -> u64 {
        self.width as u64 * self.height as u64
    }

    /// Bytes of the packed 24-bit rows of a screen dump.
    pub const fn rgb_bytes(self) -> u64 {
        self.pixels() * 3
    }

    /// Bytes of the 32-bit framebuffer.
    pub const fn bgra_bytes(self) -> u64 {
        self.pixels() * 4
    }

    /// Read limit for one P6 screen dump of this display.
    pub const fn ppm_bytes_limit(self) -> u64 {
        self.rgb_bytes() + PPM_HEADER_ALLOWANCE
    }

    pub const fn contains(self, x: u32, y: u32) -> bool {
        x < self.width && y < self.height
    }

    /// Whether a buffer of the given size fits on this display.
    pub const fn admits(self, width: u32, height: u32) -> bool {
        width != 0 && width <= self.width && height != 0 && height <= self.height
    }

    /// The absolute-pointer value (0..=32767) of pixel `x`, or `None` outside.
    pub const fn pointer_x(self, x: u32) -> Option<u32> {
        Self::pointer_axis(x, self.width)
    }

    pub const fn pointer_y(self, y: u32) -> Option<u32> {
        Self::pointer_axis(y, self.height)
    }

    const fn pointer_axis(value: u32, extent: u32) -> Option<u32> {
        if value >= extent {
            None
        } else if extent == 1 {
            Some(0)
        } else {
            Some((value as u64 * 32767 / (extent as u64 - 1)) as u32)
        }
    }

    /// Whether a QEMU display device argument asks for exactly this size:
    /// one `xres=<width>` and one `yres=<height>` property, in decimal.
    /// Usable in a constant assertion next to a device written as a literal.
    pub const fn is_named_by(self, device: &str) -> bool {
        matches!(property(device.as_bytes(), b"xres="), Some(v) if v == self.width as u64)
            && matches!(property(device.as_bytes(), b"yres="), Some(v) if v == self.height as u64)
    }

    /// First and last row of the exposed backdrop margin: the middle 40% of
    /// the height, where no panel or text of the shell covers the backdrop.
    pub const fn dawn_margin_rows(self) -> (usize, usize) {
        let height = self.height as usize;
        (height * 3 / 10, height * 7 / 10)
    }

    /// Whether the margin columns exist on this display.
    pub const fn has_dawn_margin(self) -> bool {
        self.width as usize > DAWN_MARGIN_LAST_OFFSET
    }

    /// Number of pixels the margin digest covers.
    pub const fn dawn_margin_pixels(self) -> usize {
        let (first, last) = self.dawn_margin_rows();
        (last - first + 1) * (DAWN_MARGIN_LAST_OFFSET - DAWN_MARGIN_FIRST_OFFSET + 1)
    }

    /// The margin's columns, counted from the right edge. None without a margin.
    const fn dawn_margin_columns(self) -> core::ops::Range<usize> {
        if self.has_dawn_margin() {
            DAWN_MARGIN_FIRST_OFFSET..DAWN_MARGIN_LAST_OFFSET + 1
        } else {
            0..0
        }
    }

    /// Byte offsets of the margin pixels in an image of this display with
    /// `pitch` bytes per row and `pixel` bytes per pixel, row by row and from
    /// the outer column inward. Guest readback and host scanout both hash in
    /// this order. Empty when the display has no margin.
    pub fn dawn_margin_offsets(self, pitch: usize, pixel: usize) -> impl Iterator<Item = usize> {
        let width = self.width as usize;
        let (first, last) = self.dawn_margin_rows();
        let columns = self.dawn_margin_columns();
        (first..=last).flat_map(move |y| {
            columns
                .clone()
                .map(move |offset| y * pitch + (width - offset) * pixel)
        })
    }

    /// Byte offsets, in a `side`-square 4-byte texture stretched over this
    /// display, of the texels behind the same margin pixels in the same
    /// order. `mirror` selects the left edge when the side panel is there.
    pub fn dawn_margin_texels(self, side: usize, mirror: bool) -> impl Iterator<Item = usize> {
        let (width, height) = (self.width as usize, self.height as usize);
        let (first, last) = self.dawn_margin_rows();
        let columns = self.dawn_margin_columns();
        (first..=last).flat_map(move |y| {
            columns.clone().map(move |offset| {
                let x = if mirror { offset - 1 } else { width - offset };
                ((y * side / height) * side + x * side / width) * 4
            })
        })
    }
}

/// The decimal value of the one `name` property of a comma-separated device
/// argument, or `None` when it is absent, repeated, empty or not decimal.
const fn property(device: &[u8], name: &[u8]) -> Option<u64> {
    let mut found = None;
    let mut start = 0;
    while start <= device.len() {
        let mut end = start;
        while end < device.len() && device[end] != b',' {
            end += 1;
        }
        let mut matches = end - start > name.len();
        let mut i = 0;
        while matches && i < name.len() {
            matches = device[start + i] == name[i];
            i += 1;
        }
        if matches {
            if found.is_some() {
                return None;
            }
            let mut value = 0u64;
            let mut at = start + name.len();
            if end - at > 9 {
                return None;
            }
            while at < end {
                if !device[at].is_ascii_digit() {
                    return None;
                }
                value = value * 10 + (device[at] - b'0') as u64;
                at += 1;
            }
            found = Some(value);
        }
        start = end + 1;
    }
    found
}

impl Default for DisplaySize {
    fn default() -> Self {
        Self::DEFAULT
    }
}

impl core::fmt::Display for DisplaySize {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "{}x{}", self.width, self.height)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_default_keeps_every_value_the_fixed_code_used() {
        let size = DisplaySize::DEFAULT;
        assert_eq!((size.width, size.height), (1280, 720));
        assert_eq!(size.pixels(), 921_600);
        assert_eq!(size.rgb_bytes(), 1280 * 720 * 3);
        assert_eq!(size.ppm_bytes_limit(), 1280 * 720 * 3 + 8192);
        assert_eq!(size.dawn_margin_rows(), (216, 504));
        assert_eq!(size.dawn_margin_pixels(), 289 * 7);
        assert_eq!((DAWN_MARGIN_FIRST_OFFSET, DAWN_MARGIN_LAST_OFFSET), (2, 8));
        for (x, y) in [(0, 0), (1, 1), (640, 360), (1279, 719), (37, 501)] {
            assert_eq!(size.pointer_x(x), Some(x * 32767 / 1279));
            assert_eq!(size.pointer_y(y), Some(y * 32767 / 719));
        }
        assert_eq!(size.pointer_x(1280), None);
        assert_eq!(size.pointer_y(720), None);
        assert_eq!(size.to_string(), "1280x720");
    }

    #[test]
    fn the_default_margin_visits_the_fixed_positions_in_the_fixed_order() {
        let size = DisplaySize::DEFAULT;
        let mut scanout = Vec::new();
        let mut framebuffer = Vec::new();
        let mut texels = [Vec::new(), Vec::new()];
        for y in 216..=504usize {
            for offset in 2..=8usize {
                scanout.push((y * 1280 + 1280 - offset) * 3);
                framebuffer.push(y * 5120 + (1280 - offset) * 4);
                for (mirror, out) in texels.iter_mut().enumerate() {
                    let x = if mirror == 1 {
                        offset - 1
                    } else {
                        1280 - offset
                    };
                    out.push(((y * 128 / 720) * 128 + x * 128 / 1280) * 4);
                }
            }
        }
        assert_eq!(
            size.dawn_margin_offsets(1280 * 3, 3).collect::<Vec<_>>(),
            scanout
        );
        assert_eq!(
            size.dawn_margin_offsets(5120, 4).collect::<Vec<_>>(),
            framebuffer
        );
        assert_eq!(
            size.dawn_margin_texels(128, false).collect::<Vec<_>>(),
            texels[0]
        );
        assert_eq!(
            size.dawn_margin_texels(128, true).collect::<Vec<_>>(),
            texels[1]
        );
    }

    #[test]
    fn every_margin_position_stays_inside_the_image_at_any_size() {
        for (width, height) in [(9, 1), (640, 480), (1920, 1080), (1928, 1080), (2560, 1440)] {
            let size = DisplaySize::new(width, height).unwrap();
            let (w, h) = (width as usize, height as usize);
            assert_eq!(
                size.dawn_margin_offsets(w * 4, 4).count(),
                size.dawn_margin_pixels()
            );
            assert!(
                size.dawn_margin_offsets(w * 4, 4)
                    .all(|i| i + 4 <= w * h * 4)
            );
            for mirror in [false, true] {
                assert!(
                    size.dawn_margin_texels(128, mirror)
                        .all(|i| i + 4 <= 128 * 128 * 4)
                );
            }
        }
        let narrow = DisplaySize::new(8, 100).unwrap();
        assert_eq!(narrow.dawn_margin_offsets(32, 4).count(), 0);
        assert_eq!(narrow.dawn_margin_texels(128, false).count(), 0);
    }

    #[test]
    fn other_sizes_scale_positions_and_limits() {
        let size = DisplaySize::parse("1920x1080").unwrap();
        assert_eq!(size.dawn_margin_rows(), (324, 756));
        assert_eq!(size.pointer_x(1919), Some(32767));
        assert_eq!(size.pointer_y(1079), Some(32767));
        assert_eq!(size.ppm_bytes_limit(), 1920 * 1080 * 3 + 8192);
        assert!(size.admits(1920, 1080) && !size.admits(1921, 1));
        assert!(size.contains(1919, 1079) && !size.contains(1920, 0));
        assert!(!DisplaySize::new(8, 8).unwrap().has_dawn_margin());
        assert_eq!(DisplaySize::new(1, 1).unwrap().pointer_x(0), Some(0));
    }

    #[test]
    fn a_device_names_a_size_with_one_decimal_pair_of_properties() {
        const DEVICE: &str = "virtio-gpu-pci,id=video0,edid=off,xres=1280,yres=720";
        const _: () = assert!(DisplaySize::DEFAULT.is_named_by(DEVICE));
        let large = DisplaySize::new(1920, 1080).unwrap();
        assert!(!large.is_named_by(DEVICE));
        assert!(large.is_named_by("xres=1920,yres=1080,kagiroi-observation-mode=interaction12"));
        assert!(large.is_named_by("virtio-gpu-device,yres=1080,bus=virtio-mmio-bus.2,xres=1920"));
        for device in [
            "",
            "virtio-gpu-pci",
            "xres=1920",
            "xres=1920,yres=1080,xres=1920",
            "xres=,yres=1080",
            "xres=1920x,yres=1080",
            "axres=1920,yres=1080",
            "xres=19200,yres=1080",
            "xres=0001920000,yres=1080",
        ] {
            assert!(!large.is_named_by(device), "{device}");
        }
    }

    #[test]
    fn only_plain_decimal_pairs_parse() {
        for text in [
            "", "1280", "1280x", "x720", "0x720", "1280x0", "+1x1", "1 x1", "1x1x1", "123456x1",
            "1280X720",
        ] {
            assert_eq!(DisplaySize::parse(text), None, "{text}");
        }
        assert_eq!(DisplaySize::parse("1280x720"), Some(DisplaySize::DEFAULT));
    }
}
