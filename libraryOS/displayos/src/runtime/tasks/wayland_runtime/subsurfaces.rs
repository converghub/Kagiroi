//! State applied by wl_surface.commit. Positions and stacking belong to the parent.
use alloc::{collections::BTreeMap, sync::Arc, vec, vec::Vec};
use core::sync::atomic::{AtomicU8, Ordering};

#[derive(Clone, Default)]
struct Stack {
    shown: Vec<u32>,
    next: Vec<u32>,
    dirty: bool,
    // The parent may itself wait for an ancestor. Only its committed layout is visible then.
    latched: Option<Vec<(u32, (i32, i32))>>,
}

#[derive(Clone)]
struct Child {
    role: u32,
    parent: u32,
    sync: bool,
    position: (i32, i32),
    next_position: (i32, i32),
    shown: Option<Arc<Pixels>>,
    cached: Option<Option<Arc<Pixels>>>,
}

#[derive(Clone, Default)]
pub(super) struct Tree {
    children: BTreeMap<u32, Child>,
    stacks: BTreeMap<u32, Stack>,
}

pub(super) struct Pixels {
    pub width: usize,
    pub height: usize,
    data: Vec<u32>,
    // 0 is unknown, 1 has translucent pixels and 2 is entirely opaque.
    // Image bytes are immutable, including while the compositor retains an Arc.
    opacity: AtomicU8,
}

pub(super) struct Layer {
    pub x: i32,
    pub y: i32,
    pub pixels: Option<Arc<Pixels>>, // None is the mapped root buffer.
}

impl Tree {
    pub fn contains(&self, id: &u32) -> bool {
        self.children.contains_key(id)
    }
    pub fn root(&self, mut id: u32) -> u32 {
        while let Some(child) = self.children.get(&id) {
            id = child.parent;
        }
        id
    }
    pub fn surface(&self, role: u32) -> Option<u32> {
        self.children
            .iter()
            .find(|(_, c)| c.role == role)
            .map(|(&s, _)| s)
    }
    pub fn add(&mut self, role: u32, surface: u32, parent: u32) -> bool {
        if self.contains(&surface) || self.root(parent) == surface {
            return false;
        }
        self.children.insert(
            surface,
            Child {
                role,
                parent,
                sync: true,
                position: (0, 0),
                next_position: (0, 0),
                shown: None,
                cached: None,
            },
        );
        let stack = self.stacks.entry(parent).or_insert_with(|| Stack {
            shown: vec![parent],
            next: vec![parent],
            ..Default::default()
        });
        stack.next.push(surface);
        stack.dirty = true;
        true
    }
    pub fn position(&mut self, surface: u32, x: i32, y: i32) {
        if let Some(child) = self.children.get_mut(&surface) {
            if child.next_position != (x, y) {
                child.next_position = (x, y);
                if let Some(stack) = self.stacks.get_mut(&child.parent) {
                    stack.dirty = true;
                }
            }
        }
    }
    pub fn place(&mut self, surface: u32, sibling: u32, above: bool) -> bool {
        let Some(child) = self.children.get(&surface) else {
            return false;
        };
        let Some(stack) = self.stacks.get_mut(&child.parent) else {
            return false;
        };
        if sibling == surface || !stack.next.contains(&sibling) {
            return false;
        }
        stack.next.retain(|&s| s != surface);
        let index = stack.next.iter().position(|&s| s == sibling).unwrap();
        stack.next.insert(index + usize::from(above), surface);
        stack.dirty = true;
        true
    }
    fn synchronized(&self, mut id: u32) -> bool {
        while let Some(c) = self.children.get(&id) {
            if c.sync {
                return true;
            }
            id = c.parent;
        }
        false
    }
    pub fn mode(&mut self, id: u32, sync: bool) -> bool {
        let old = self.synchronized(id);
        self.children.get_mut(&id).unwrap().sync = sync;
        if old && !self.synchronized(id) {
            return self.apply(id, true);
        }
        false
    }
    pub fn commit(&mut self, id: u32, image: Option<Option<Arc<Pixels>>>) -> bool {
        if let Some(stack) = self.stacks.get_mut(&id)
            && stack.dirty
        {
            stack.latched = Some(
                stack
                    .next
                    .iter()
                    .map(|&n| (n, self.children.get(&n).map_or((0, 0), |c| c.next_position)))
                    .collect(),
            );
            stack.dirty = false;
        }
        if let Some(c) = self.children.get_mut(&id) {
            if let Some(image) = image {
                c.cached = Some(image)
            }
            if self.synchronized(id) {
                return false;
            }
        }
        self.apply(id, false)
    }
    fn apply(&mut self, root: u32, inherited: bool) -> bool {
        let mut changed = false;
        let mut todo = vec![(root, inherited)];
        while let Some((surface, inherited)) = todo.pop() {
            if let Some(c) = self.children.get_mut(&surface)
                && let Some(image) = c.cached.take()
            {
                c.shown = image;
                changed = true;
            }
            if let Some(stack) = self.stacks.get_mut(&surface) {
                if let Some(layout) = stack.latched.take() {
                    stack.shown.clear();
                    for (id, position) in layout {
                        stack.shown.push(id);
                        if id != surface
                            && let Some(c) = self.children.get_mut(&id)
                        {
                            c.position = position;
                        }
                    }
                    changed = true;
                }
                for &id in &stack.shown {
                    if id == surface {
                        continue;
                    }
                    if let Some(c) = self.children.get(&id) {
                        if inherited || c.sync {
                            todo.push((id, true));
                        }
                    }
                }
            }
        }
        changed
    }
    pub fn detach(&mut self, id: u32) {
        if let Some(c) = self.children.remove(&id)
            && let Some(stack) = self.stacks.get_mut(&c.parent)
        {
            stack.shown.retain(|&s| s != id);
            stack.next.retain(|&s| s != id);
            if let Some(layout) = &mut stack.latched {
                layout.retain(|&(s, _)| s != id);
            }
            if stack.next.len() == 1 {
                self.stacks.remove(&c.parent);
            }
        }
    }
    pub fn destroy_surface(&mut self, id: u32) {
        self.detach(id);
        if let Some(stack) = self.stacks.remove(&id) {
            // An orphan cannot follow a new surface which reuses this object id.
            for child in stack.next.into_iter().filter(|&s| s != id) {
                if let Some(c) = self.children.get_mut(&child) {
                    c.parent = 0;
                }
            }
        }
    }
    pub fn has_children(&self, root: u32) -> bool {
        self.stacks.contains_key(&root)
    }
    pub fn layers(&self, root: u32) -> Vec<Layer> {
        let mut layers = Vec::new();
        let mut todo = vec![(root, 0i32, 0i32, false)];
        while let Some((id, x, y, draw)) = todo.pop() {
            let image = self.children.get(&id).and_then(|c| c.shown.clone());
            if id != root && image.is_none() {
                continue;
            }
            if !draw && let Some(stack) = self.stacks.get(&id) {
                for &n in stack.shown.iter().rev() {
                    if n == id {
                        todo.push((id, x, y, true));
                    } else if let Some(c) = self.children.get(&n) {
                        todo.push((
                            n,
                            x.saturating_add(c.position.0),
                            y.saturating_add(c.position.1),
                            false,
                        ));
                    }
                }
            } else {
                layers.push(Layer {
                    x,
                    y,
                    pixels: image,
                });
            }
        }
        layers
    }
}

const MAX_PIXELS: usize = 4096 * 4096;

impl Pixels {
    pub fn as_slice(&self) -> &[u32] {
        &self.data
    }

    pub fn known_opaque(&self) -> bool {
        self.opacity.load(Ordering::Relaxed) == 2
    }

    fn is_opaque(&self) -> bool {
        match self.opacity.load(Ordering::Relaxed) {
            2 => true,
            1 => false,
            _ => {
                let opaque = self.data.iter().all(|pixel| *pixel >> 24 == 255);
                self.opacity
                    .store(if opaque { 2 } else { 1 }, Ordering::Relaxed);
                opaque
            }
        }
    }

    /// Compare the complete immutable images in buffer coordinates. Each row
    /// has exactly width pixels; wl_shm stride padding was removed on capture.
    /// Different dimensions request a full redraw. Identical frames have no damage.
    pub fn damage_since(&self, previous: &Self) -> Option<(usize, usize, usize, usize)> {
        let width = self.width;
        if (width, self.height) != (previous.width, previous.height) {
            return None;
        }
        if core::ptr::eq(self, previous) {
            return Some((0, 0, 0, 0));
        }
        let rows = || {
            self.data
                .chunks_exact(width)
                .zip(previous.data.chunks_exact(width))
        };
        let Some(top) = rows().position(|(a, b)| a != b) else {
            return Some((0, 0, 0, 0));
        };
        let bottom = self.height - rows().rev().position(|(a, b)| a != b).unwrap();
        let (mut left, mut right) = (width, 0);
        for (a, b) in rows().skip(top).take(bottom - top) {
            if a[..left] != b[..left] {
                left = a[..left]
                    .iter()
                    .zip(&b[..left])
                    .position(|(x, y)| x != y)
                    .unwrap();
            }
            if a[right..] != b[right..] {
                right += a[right..]
                    .iter()
                    .zip(&b[right..])
                    .rposition(|(x, y)| x != y)
                    .unwrap()
                    + 1;
            }
            if left == 0 && right == width {
                break;
            }
        }
        Some((left, top, right - left, bottom - top))
    }

    pub fn copy(
        width: usize,
        height: usize,
        stride: usize,
        rows: &[u32],
        opaque: bool,
    ) -> Option<Self> {
        let count = width.checked_mul(height)?;
        if count == 0 || count > MAX_PIXELS || stride < width {
            return None;
        }
        let mut data = Vec::new();
        data.try_reserve_exact(count).ok()?;
        for y in 0..height {
            let src = rows.get(y.checked_mul(stride)?..)?.get(..width)?;
            if opaque {
                data.extend(src.iter().map(|p| p | 0xff000000));
            } else {
                data.extend_from_slice(src);
            }
        }
        Some(Self {
            width,
            height,
            data,
            opacity: AtomicU8::new(if opaque { 2 } else { 0 }),
        })
    }
}

// Wayland ARGB8888 is premultiplied. The same operation applies to alpha and RGB.
fn over(dst: u32, src: u32) -> u32 {
    let a = src >> 24;
    if a == 255 {
        return src;
    }
    if a == 0 {
        return dst;
    }
    let mut value = 0;
    for shift in [0, 8, 16, 24] {
        let d = (dst >> shift) & 255;
        let s = (src >> shift) & 255;
        value |= (s + (d * (255 - a) + 127) / 255).min(255) << shift;
    }
    value
}

pub(super) fn compose(
    root_size: (usize, usize),
    layers: &[Layer],
    read_root: impl FnOnce() -> Option<Pixels>,
) -> Option<(Arc<Pixels>, i32, i32)> {
    let (root_width, root_height) = root_size;
    let root_area = root_width.checked_mul(root_height)?;
    if root_area == 0 || root_area > MAX_PIXELS {
        return None;
    }
    let (mut left, mut top) = (0i32, 0i32);
    let (mut right, mut bottom) = (
        i32::try_from(root_width).ok()?,
        i32::try_from(root_height).ok()?,
    );
    for layer in layers {
        if let Some(p) = &layer.pixels {
            left = left.min(layer.x);
            top = top.min(layer.y);
            right = right.max(layer.x.checked_add(i32::try_from(p.width).ok()?)?);
            bottom = bottom.max(layer.y.checked_add(i32::try_from(p.height).ok()?)?);
        }
    }
    let w = usize::try_from(right.checked_sub(left)?).ok()?;
    let h = usize::try_from(bottom.checked_sub(top)?).ok()?;
    let size = w.checked_mul(h)?;
    if size > MAX_PIXELS {
        return None;
    }
    if let Some(last) = layers.last()
        && let Some(p) = &last.pixels
        && last.x == left
        && last.y == top
        && (p.width, p.height) == (w, h)
        && p.is_opaque()
    {
        return Some((p.clone(), left, top));
    }
    // The mapped buffer is held by this client through this call. Only sample it
    // if the final output actually depends on it.
    let root = read_root()?;
    if (root.width, root.height) != root_size {
        return None;
    }
    let mut data = Vec::new();
    data.try_reserve_exact(size).ok()?;
    data.resize(size, 0);
    for layer in layers {
        let p = layer.pixels.as_deref().unwrap_or(&root);
        let x = usize::try_from(layer.x.checked_sub(left)?).ok()?;
        let y = usize::try_from(layer.y.checked_sub(top)?).ok()?;
        for (row, source) in p.data.chunks_exact(p.width).enumerate() {
            let begin = (y + row) * w + x;
            let dest = &mut data[begin..begin + p.width];
            if p.known_opaque() {
                dest.copy_from_slice(source);
            } else {
                for (dst, src) in dest.iter_mut().zip(source) {
                    *dst = over(*dst, *src);
                }
            }
        }
    }
    Some((
        Arc::new(Pixels {
            width: w,
            height: h,
            data,
            opacity: AtomicU8::new(0),
        }),
        left,
        top,
    ))
}
