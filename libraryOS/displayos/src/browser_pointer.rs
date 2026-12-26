//! Browser pointer input uses the same Wayland v1 packet encoder as the native seat.
// The native module also reexports the keyboard keymap. This seat exposes a pointer.
#[allow(dead_code, unused_imports)]
#[path = "runtime/tasks/wayland_runtime/seat_input.rs"]
mod wire;

use std::collections::BTreeMap;

#[derive(Clone, Default)]
pub(super) struct Region(Vec<(bool, [i32; 4])>);

impl Region {
    pub fn change(&mut self, add: bool, rect: [i32; 4]) -> Option<()> {
        if rect[2] <= 0 || rect[3] <= 0 || self.0.len() >= 256 {
            return None;
        }
        self.0.push((add, rect));
        Some(())
    }
    fn contains(&self, x: i32, y: i32) -> bool {
        self.0
            .iter()
            .rev()
            .find_map(|(add, [a, b, w, h])| {
                (x >= *a
                    && y >= *b
                    && i64::from(x) < i64::from(*a) + i64::from(*w)
                    && i64::from(y) < i64::from(*b) + i64::from(*h))
                .then_some(*add)
            })
            .unwrap_or(false)
    }
}

#[derive(Default)]
pub(super) struct PointerSeat {
    pub regions: BTreeMap<u32, Region>,
    pub pending: BTreeMap<u32, Option<Region>>,
    current: BTreeMap<u32, Region>,
    focused: Option<u32>,
    pub resource: Option<u32>,
    pub window: Option<(u32, u32, u32)>,
    pressed: u8,
    serial: u32,
}

impl PointerSeat {
    pub fn commit(&mut self, surface: u32) {
        match self.pending.remove(&surface) {
            Some(Some(area)) => {
                self.current.insert(surface, area);
            }
            Some(None) => {
                self.current.remove(&surface);
            }
            None => {}
        }
    }
    fn serial(&mut self) -> Option<u32> {
        self.serial = self.serial.checked_add(1)?;
        Some(self.serial)
    }
    pub fn input(&mut self, op: u32, x: i32, y: i32, button: u32, now: u32) -> Option<Vec<u8>> {
        let (window, width, height) = self.window?;
        let target = if self.pressed != 0 {
            self.focused?
        } else {
            window
        };
        let resource = wire::Resource {
            object: self.resource?,
            version: 1,
            device: wire::Device::Pointer,
        };
        let inside = op != 3
            && window == target
            && x >= 0
            && y >= 0
            && (x as u32) < width
            && (y as u32) < height
            && self.current.get(&target).is_none_or(|r| r.contains(x, y));
        let deliver = inside || self.pressed != 0;
        let mut out = Vec::new();
        let mut send = |event| {
            out.extend(wire::encode(resource, event).ok()?.bytes());
            Some(())
        };
        if let Some(previous) = self.focused.filter(|s| !deliver || *s != target) {
            send(wire::Event::PointerLeave {
                serial: self.serial()?,
                surface: previous,
            })?;
            self.focused = None;
        }
        if deliver {
            let x = wire::Fixed::raw(x.checked_mul(256)?);
            let y = wire::Fixed::raw(y.checked_mul(256)?);
            if self.focused.is_none() {
                send(wire::Event::PointerEnter {
                    serial: self.serial()?,
                    surface: target,
                    x,
                    y,
                })?;
                self.focused = Some(target);
            }
            match op {
                0 => send(wire::Event::Motion { time_ms: now, x, y })?,
                1 | 2 if (0x110..=0x112).contains(&button) => {
                    let bit = 1 << (button - 0x110);
                    if op == 1 {
                        self.pressed |= bit;
                    } else if self.pressed & bit != 0 {
                        self.pressed &= !bit;
                    } else {
                        return Some(out);
                    }
                    send(wire::Event::Button {
                        serial: self.serial()?,
                        time_ms: now,
                        evdev: button,
                        pressed: op == 1,
                    })?;
                    if !inside && self.pressed == 0 {
                        send(wire::Event::PointerLeave {
                            serial: self.serial()?,
                            surface: target,
                        })?;
                        self.focused = None;
                    }
                }
                3 => {}
                _ => return None,
            }
        }
        Some(out)
    }
}
