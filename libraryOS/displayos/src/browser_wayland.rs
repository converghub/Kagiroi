//! One bounded Wayland connection per client domain. The browser supplies
//! shared buffer handles. DisplayOS owns objects, configure serials and commits.
use crate::display_session_adapter::*;
use crate::session::DisplaySession;
use std::cell::RefCell;
use std::collections::BTreeMap;
include!("runtime/tasks/wayland_runtime/wire_cursor.rs");

#[path = "browser_pointer.rs"]
mod pointer;

const LIMIT: usize = 65536;
const MAX_FRAME: usize = 4 * 1024 * 1024;
// This separate compatibility output advertises the mode a wl_shm client
// can actually submit within MAX_FRAME, independent of Dawn's canvas.
const CLIENT_MODE: [i32; 2] = [1280, 720];
const _: () = assert!(CLIENT_MODE[0] as usize * CLIENT_MODE[1] as usize * 4 <= MAX_FRAME);
include!("runtime/tasks/wayland_runtime/output_events.rs");
const GLOBALS: [(&str, u32); 6] = [
    ("wl_compositor", 1),
    ("wl_shm", 1),
    ("xdg_wm_base", 1),
    ("wl_output", 2),
    ("wl_seat", 1),
    ("wl_data_device_manager", 1),
];
#[derive(Clone, Copy)]
enum Object {
    Display,
    Registry,
    Seat,
    Pointer,
    DataManager,
    DataDevice,
    DataSource,
    Output,
    Compositor,
    Region,
    Shm,
    Shell,
    Surface {
        buffer: u32,
        xdg: u32,
        configured: bool,
    },
    Pool {
        handle: u32,
        size: u32,
    },
    Buffer([u32; 6]),
    Xdg(u32),
    Toplevel(u32),
    Callback(u32),
}
struct Connection {
    tag: u32,
    session: DisplaySession,
    objects: BTreeMap<u32, Object>,
    reply: Vec<u8>,
    frame: [u32; 6],
    serial: u32,
    sequence: u64,
    // The host displays the title of the last committed toplevel.
    titles: BTreeMap<u32, String>,
    last_title: String,
    pointer: pointer::PointerSeat,
}
impl Connection {
    fn new(tag: u32) -> Self {
        Self {
            tag,
            session: DisplaySession::new(wayland_display_session_id(tag)),
            objects: BTreeMap::from([(1, Object::Display)]),
            reply: Vec::new(),
            frame: [0; 6],
            serial: 0,
            sequence: 0,
            titles: BTreeMap::new(),
            last_title: String::new(),
            pointer: pointer::PointerSeat::default(),
        }
    }
    fn insert(&mut self, id: u32, obj: Object) -> Option<()> {
        if id == 0
            || id >= 0xff000000
            || self.objects.len() >= 256
            || self.objects.contains_key(&id)
        {
            return None;
        }
        self.objects.insert(id, obj);
        Some(())
    }
    fn event(&mut self, id: u32, op: u32, body: &[u8]) -> Option<()> {
        let size = 8 + body.len();
        if size + self.reply.len() > LIMIT {
            return None;
        }
        self.reply.extend(id.to_le_bytes());
        self.reply.extend(((size as u32) << 16 | op).to_le_bytes());
        self.reply.extend(body);
        Some(())
    }
    fn dispatch(
        &mut self,
        id: u32,
        op: u16,
        body: &[u8],
        handle: &mut u32,
        handle_size: u32,
        now_ms: u32,
    ) -> Option<()> {
        let mut cur = ParseCursor::new(body);
        match (*self.objects.get(&id)?, op) {
            (Object::Display, 0) => {
                let callback = cur.read_u32()?;
                self.insert(callback, Object::Callback(0))?;
                self.event(callback, 0, &self.serial.to_le_bytes())?;
                self.objects.remove(&callback);
                self.event(1, 1, &callback.to_le_bytes())?;
            }
            (Object::Display, 1) => {
                let reg = cur.read_u32()?;
                self.insert(reg, Object::Registry)?;
                for (i, (name, version)) in GLOBALS.iter().enumerate() {
                    let mut payload = ((i + 1) as u32).to_le_bytes().to_vec();
                    payload.extend((name.len() as u32 + 1).to_le_bytes());
                    payload.extend(name.as_bytes());
                    payload.resize(8 + align4(name.len() + 1), 0);
                    payload.extend(version.to_le_bytes());
                    self.event(reg, 0, &payload)?;
                }
            }
            (Object::Registry, 0) => {
                let index = cur.read_u32()?.checked_sub(1)? as usize;
                let name = cur.read_string()?;
                let version = cur.read_u32()?;
                let (expected, max) = GLOBALS.get(index)?;
                if name != *expected || version == 0 || version > *max {
                    return None;
                }
                let object = cur.read_u32()?;
                self.insert(
                    object,
                    [
                        Object::Compositor,
                        Object::Shm,
                        Object::Shell,
                        Object::Output,
                        Object::Seat,
                        Object::DataManager,
                    ][index],
                )?;
                if index == 4 {
                    self.event(object, 0, &1u32.to_le_bytes())?;
                }
                if index == 3 {
                    for (op, body) in output_events(CLIENT_MODE, [0, 0], 0, version, 1) {
                        self.event(object, u32::from(op), &body)?;
                    }
                }
                if index == 1 {
                    self.event(object, 0, &0u32.to_le_bytes())?;
                    self.event(object, 0, &1u32.to_le_bytes())?;
                }
            }
            (Object::Compositor, 0) => {
                let surface = cur.read_u32()?;
                self.insert(
                    surface,
                    Object::Surface {
                        buffer: 0,
                        xdg: 0,
                        configured: false,
                    },
                )?;
                wayland_note_wl_surface_created(
                    &mut self.session,
                    WaylandSurfaceRef::new(self.tag, surface),
                )
                .ok()?;
            }
            (Object::DataManager, 1) => {
                let device = cur.read_u32()?;
                let seat = cur.read_u32()?;
                if !matches!(self.objects.get(&seat), Some(Object::Seat)) {
                    return None;
                }
                self.insert(device, Object::DataDevice)?;
            }
            (Object::DataManager, 0) => self.insert(cur.read_u32()?, Object::DataSource)?,
            (Object::DataSource, 0) => {
                let _mime_type = cur.read_string()?;
            }
            (Object::DataSource, 1) => {
                self.objects.remove(&id)?;
                self.event(1, 1, &id.to_le_bytes())?;
            }
            (Object::DataDevice, 1) => {
                let source = cur.read_u32()?;
                let _serial = cur.read_u32()?;
                if source != 0 {
                    if !matches!(self.objects.get(&source), Some(Object::DataSource)) {
                        return None;
                    }
                    // There is no selection bridge between private connections.
                    self.event(source, 2, &[])?;
                }
                self.event(id, 5, &0u32.to_le_bytes())?;
            }
            (Object::Seat, 0) => {
                let ptr = cur.read_u32()?;
                if self.pointer.resource.is_some() {
                    return None;
                }
                self.insert(ptr, Object::Pointer)?;
                self.pointer.resource = Some(ptr);
            }
            (Object::Pointer, 0) => {
                let _serial = cur.read_u32()?;
                let surface = cur.read_u32()?;
                if surface != 0
                    && !matches!(self.objects.get(&surface), Some(Object::Surface { .. }))
                {
                    return None;
                }
                // The site supplies the system cursor and hotspot.
                let _hotspot = (cur.read_i32()?, cur.read_i32()?);
            }
            (Object::Compositor, 1) => {
                let region = cur.read_u32()?;
                self.insert(region, Object::Region)?;
                self.pointer
                    .regions
                    .insert(region, pointer::Region::default());
            }
            (Object::Region, 1 | 2) => {
                let rect = [
                    cur.read_i32()?,
                    cur.read_i32()?,
                    cur.read_i32()?,
                    cur.read_i32()?,
                ];
                self.pointer.regions.get_mut(&id)?.change(op == 1, rect)?;
            }
            (Object::Surface { .. }, 2 | 9) | (Object::Xdg(_), 3) => {
                let _origin = (cur.read_i32()?, cur.read_i32()?);
                if cur.read_i32()? <= 0 || cur.read_i32()? <= 0 {
                    return None;
                }
            }
            (Object::Surface { .. }, 3) => {
                self.insert(cur.read_u32()?, Object::Callback(id))?;
            }
            (Object::Surface { .. }, 7) => {
                // The scanout is in the output's normal transform.
                if cur.read_u32()? != 0 {
                    return None;
                }
            }
            (Object::Surface { .. }, 8) => {
                // wl_output advertises unit scale and the host blits one
                // buffer pixel per output pixel.
                if cur.read_i32()? != 1 {
                    return None;
                }
            }
            (Object::Surface { .. }, 4) => {
                let region = cur.read_u32()?;
                if region != 0 && !matches!(self.objects.get(&region), Some(Object::Region)) {
                    return None;
                }
            }
            (Object::Surface { .. }, 5) => {
                let region = cur.read_u32()?;
                let copy = if region == 0 {
                    None
                } else {
                    Some(self.pointer.regions.get(&region)?.clone())
                };
                self.pointer.pending.insert(id, copy);
            }
            (Object::Toplevel(_), 1) => {
                if cur.read_u32()? != 0 {
                    return None;
                }
            }
            (Object::Toplevel(_), 2 | 3) => {
                let text = cur.read_string()?;
                if text.len() > 4096 {
                    return None;
                }
                if op == 2 {
                    self.titles.insert(id, text);
                }
            }
            // This output configures every toplevel with an empty state
            // array. Both unset requests keep the existing windowed state.
            (Object::Toplevel(_), 10 | 12) => {}
            (Object::Toplevel(_), 7 | 8) => {
                // Width/height zero leave sizing to the client. The configure
                // below always offers zero, allowing its requested constraints.
                if cur.read_i32()? < 0 || cur.read_i32()? < 0 {
                    return None;
                }
            }
            (Object::Region, 0) | (Object::Pool { .. }, 1) => {
                self.objects.remove(&id)?;
                self.pointer.regions.remove(&id);
                self.event(1, 1, &id.to_le_bytes())?;
            }
            (Object::Shm, 0) => {
                let pool = cur.read_u32()?;
                let size = cur.read_u32()?;
                if *handle == 0 || size == 0 || size > handle_size || size as usize > MAX_FRAME {
                    return None;
                }
                self.insert(
                    pool,
                    Object::Pool {
                        handle: *handle,
                        size,
                    },
                )?;
                *handle = 0;
            }
            (Object::Pool { handle, size }, 2) => {
                let next = cur.read_u32()?;
                if next < size || next > handle_size || next as usize > MAX_FRAME {
                    return None;
                }
                self.objects.insert(id, Object::Pool { handle, size: next });
            }
            (Object::Pool { handle, size }, 0) => {
                let buf = cur.read_u32()?;
                let offset = cur.read_u32()?;
                let w = cur.read_u32()?;
                let h = cur.read_u32()?;
                let stride = cur.read_u32()?;
                let format = cur.read_u32()?;
                if format > 1
                    || w == 0
                    || h == 0
                    || w > 1024
                    || h > 1024
                    || stride < w.checked_mul(4)?
                    || offset
                        .checked_add((h - 1).checked_mul(stride)?)?
                        .checked_add(w * 4)?
                        > size
                {
                    return None;
                }
                self.insert(buf, Object::Buffer([handle, offset, w, h, stride, format]))?;
            }
            (Object::Shell, 2) => {
                let xdg = cur.read_u32()?;
                let surface = cur.read_u32()?;
                let Object::Surface { xdg: prev, .. } = self.objects.get_mut(&surface)? else {
                    return None;
                };
                if *prev != 0 {
                    return None;
                }
                *prev = xdg;
                self.insert(xdg, Object::Xdg(surface))?;
                wayland_note_xdg_surface_created(
                    &mut self.session,
                    WaylandSurfaceRef::new(self.tag, surface),
                )
                .ok()?;
            }
            (Object::Xdg(surface), 1) => {
                self.insert(cur.read_u32()?, Object::Toplevel(surface))?;
                wayland_note_xdg_toplevel_role(
                    &mut self.session,
                    WaylandSurfaceRef::new(self.tag, surface),
                )
                .ok()?;
            }
            (Object::Xdg(surface), 4) => {
                wayland_note_xdg_ack_configure(
                    &mut self.session,
                    WaylandSurfaceRef::new(self.tag, surface),
                    cur.read_u32()?,
                )
                .ok()?;
            }
            (Object::Surface { .. }, 1) => {
                let buf = cur.read_u32()?;
                if buf != 0 && !matches!(self.objects.get(&buf), Some(Object::Buffer(_))) {
                    return None;
                }
                if cur.read_i32()? != 0 || cur.read_i32()? != 0 {
                    return None;
                }
                let Object::Surface { buffer, .. } = self.objects.get_mut(&id)? else {
                    return None;
                };
                *buffer = buf;
            }
            (
                Object::Surface {
                    buffer,
                    xdg,
                    configured,
                },
                6,
            ) => {
                let surface = WaylandSurfaceRef::new(self.tag, id);
                if xdg != 0 && !configured {
                    if buffer != 0 {
                        return None;
                    }
                    self.serial = self.serial.checked_add(1)?;
                    wayland_note_xdg_configure(&mut self.session, surface, self.serial).ok()?;
                    let toplevel = *self
                        .objects
                        .iter()
                        .find(|(_, obj)| matches!(obj,Object::Toplevel(s) if *s==id))?
                        .0;
                    self.event(toplevel, 0, &[0; 12])?;
                    self.event(xdg, 0, &self.serial.to_le_bytes())?;
                    self.objects.insert(
                        id,
                        Object::Surface {
                            buffer,
                            xdg,
                            configured: true,
                        },
                    );
                }
                self.pointer.commit(id);
                self.sequence += 1;
                let projection = wayland_note_wl_surface_commit(
                    &mut self.session,
                    surface,
                    self.sequence,
                    buffer != 0,
                )
                .ok()?;
                if projection.window_ready && buffer != 0 {
                    let Object::Buffer(frame) = *self.objects.get(&buffer)? else {
                        return None;
                    };
                    self.last_title = self
                        .objects
                        .iter()
                        .find_map(|(role, obj)| match obj {
                            Object::Toplevel(surface_id) if *surface_id == id => {
                                self.titles.get(role).cloned()
                            }
                            _ => None,
                        })
                        .unwrap_or_default();
                    self.pointer.window = Some((id, frame[2], frame[3]));
                    self.frame = frame;
                    self.event(buffer, 0, &[])?;
                }
                let callbacks: Vec<_> = self
                    .objects
                    .iter()
                    .filter_map(|(&key, obj)| {
                        matches!(obj, Object::Callback(owner) if *owner == id).then_some(key)
                    })
                    .collect();
                for callback in callbacks {
                    self.event(callback, 0, &now_ms.to_le_bytes())?;
                    self.objects.remove(&callback);
                    self.event(1, 1, &callback.to_le_bytes())?;
                }
            }
            _ => return None,
        }
        (cur.off == body.len()).then_some(())
    }
}
thread_local! {
    static INPUT: RefCell<[u8;LIMIT]>=const {RefCell::new([0;LIMIT])};
    static CONN: RefCell<Option<Connection>>=const {RefCell::new(None)};
}
#[unsafe(no_mangle)]
pub extern "C" fn wl_open(pid: u32) -> bool {
    CONN.with_borrow_mut(|slot| {
        if slot.is_some() || pid == 0 {
            return false;
        }
        *slot = Some(Connection::new(pid));
        true
    })
}
#[unsafe(no_mangle)]
pub extern "C" fn wl_input() -> *mut u8 {
    INPUT.with_borrow_mut(|b| b.as_mut_ptr())
}
#[unsafe(no_mangle)]
pub extern "C" fn wl_request(length: usize, mut handle: u32, size: u32, now_ms: u32) -> u32 {
    let offered = handle;
    CONN.with_borrow_mut(|slot| {
        let result = slot
            .as_mut()
            .and_then(|c| {
                INPUT.with_borrow(|b| {
                    let data = b.get(..length)?;
                    let id = read_u32_at(data, 0)?;
                    let header = read_u32_at(data, 4)?;
                    if (header >> 16) as usize != data.len() || length % 4 != 0 {
                        return None;
                    }
                    c.dispatch(id, header as u16, &data[8..], &mut handle, size, now_ms)?;
                    Some(if offered != 0 && handle == 0 { 2 } else { 1 })
                })
            })
            .unwrap_or(0);
        if result == 0 {
            *slot = None;
        }
        result
    })
}
#[unsafe(no_mangle)]
pub extern "C" fn wl_recv(length: usize) -> usize {
    CONN.with_borrow_mut(|slot| {
        let Some(c) = slot.as_mut() else {
            return 0;
        };
        let n = length.min(LIMIT).min(c.reply.len());
        INPUT.with_borrow_mut(|b| b[..n].copy_from_slice(&c.reply[..n]));
        c.reply.drain(..n);
        n
    })
}
#[unsafe(no_mangle)]
pub extern "C" fn wl_pending() -> usize {
    CONN.with_borrow(|c| c.as_ref().map_or(0, |c| c.reply.len()))
}
#[unsafe(no_mangle)]
pub extern "C" fn wl_take_frame() -> bool {
    CONN.with_borrow_mut(|slot| {
        let Some(c) = slot.as_mut() else {
            return false;
        };
        if c.frame[0] == 0 {
            return false;
        }
        INPUT.with_borrow_mut(|b| {
            for (dst, word) in b.chunks_exact_mut(4).zip(c.frame) {
                dst.copy_from_slice(&word.to_le_bytes());
            }
        });
        c.frame = [0; 6];
        true
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn wl_frame_title() -> usize {
    CONN.with_borrow(|slot| {
        let Some(c) = slot else { return 0 };
        let bytes = c.last_title.as_bytes();
        INPUT.with_borrow_mut(|buf| buf[..bytes.len()].copy_from_slice(bytes));
        bytes.len()
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn wl_pointer_input(op: u32, x: i32, y: i32, button: u32, now: u32) -> bool {
    CONN.with_borrow_mut(|slot| {
        let Some(c) = slot else { return false };
        // No partial enter/button batch on a full receiver.
        if c.reply.len() > LIMIT - 128 {
            return false;
        }
        let Some(events) = c.pointer.input(op, x, y, button, now) else {
            return false;
        };
        c.reply.extend(events);
        true
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn wl_pool_handle(object: u32) -> u32 {
    CONN.with_borrow(
        |slot| match slot.as_ref().and_then(|c| c.objects.get(&object)) {
            Some(Object::Pool { handle, .. }) => *handle,
            _ => 0,
        },
    )
}
