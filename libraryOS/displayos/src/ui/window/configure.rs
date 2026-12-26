//! Server-requested logical client size; the committed client buffer still
//! determines the renderer's backing dimensions.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ConfigureSize {
    width: i32,
    height: i32,
}

impl ConfigureSize {
    pub(crate) const fn new(width: i32, height: i32) -> Option<Self> {
        if width <= 0 || height <= 0 {
            None
        } else {
            Some(Self { width, height })
        }
    }

    /// The width and height asked for.
    pub(crate) const fn extent(self) -> (i32, i32) {
        (self.width, self.height)
    }

    pub(crate) fn fits(self, width: usize, height: usize) -> bool {
        self.width as usize <= width && self.height as usize <= height
    }

    pub(crate) fn payload(self) -> [u8; 12] {
        let mut payload = [0; 12];
        payload[..4].copy_from_slice(&self.width.to_le_bytes());
        payload[4..8].copy_from_slice(&self.height.to_le_bytes());
        // The final u32 is the byte length of the empty states array.
        payload
    }
}

/// What an `xdg_toplevel.configure` tells the client about its window, beside
/// the size.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ConfigureStates {
    /// It has the keyboard.
    pub(crate) activated: bool,
    /// It fills the work area, or a pane of it.
    pub(crate) maximized: bool,
    /// An edge of it is being dragged.
    pub(crate) resizing: bool,
}

const STATE_MAXIMIZED: u32 = 1;
const STATE_RESIZING: u32 = 3;
const STATE_ACTIVATED: u32 = 4;

impl ConfigureStates {
    /// The wire of the configure event: the size, zero by zero when the
    /// client decides it, and the states as an array.
    pub(crate) fn payload(self, size: Option<ConfigureSize>) -> heapless::Vec<u8, 24> {
        let mut out = heapless::Vec::new();
        let (w, h) = size.map_or((0, 0), |size| (size.width, size.height));
        let states = [
            (self.maximized, STATE_MAXIMIZED),
            (self.resizing, STATE_RESIZING),
            (self.activated, STATE_ACTIVATED),
        ];
        let count = states.iter().filter(|(on, _)| *on).count();
        let _ = out.extend_from_slice(&w.to_le_bytes());
        let _ = out.extend_from_slice(&h.to_le_bytes());
        let _ = out.extend_from_slice(&(count as u32 * 4).to_le_bytes());
        for (_, code) in states.iter().filter(|(on, _)| *on) {
            let _ = out.extend_from_slice(&code.to_le_bytes());
        }
        out
    }
}

/// Whether an acknowledged serial is one of the surface's earlier configures.
/// Serials of a client only grow.
pub(crate) fn ack_is_outdated(serial: u32, first: u32, configured: u32) -> bool {
    first != 0 && serial >= first && serial < configured
}

pub(crate) fn resize_is_idle(mapped: bool, configured_serial: u32, acked_serial: u32) -> bool {
    mapped && configured_serial != 0 && acked_serial == configured_serial
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_dimensions_encode_the_actual_configure_wire() {
        let size = ConfigureSize::new(900, 420).unwrap();
        assert_eq!(size.payload(), [132, 3, 0, 0, 164, 1, 0, 0, 0, 0, 0, 0]);
        assert!(size.fits(900, 420));
        assert!(!size.fits(899, 420));
        assert!(!size.fits(900, 419));
    }

    #[test]
    fn invalid_sizes_cannot_become_an_explicit_resize() {
        for (w, h) in [(0, 1), (1, 0), (-1, 1), (1, -1), (i32::MIN, i32::MAX)] {
            assert!(ConfigureSize::new(w, h).is_none());
        }
        assert!(!ConfigureSize::new(i32::MAX, 1).unwrap().fits(1280, 720));
    }

    #[test]
    fn resize_admission_requires_the_last_ack_and_a_committed_window() {
        assert!(resize_is_idle(true, 17, 17));
        for (mapped, configured, acked) in [
            (false, 17, 17),
            (true, 0, 0),
            (true, 17, 0),
            (true, 17, 16),
            (true, 17, 18),
        ] {
            assert!(!resize_is_idle(mapped, configured, acked));
        }
    }
}
