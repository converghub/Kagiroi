//! The map is a snapshot of real public hyperlinks. Travelling around it is
//! offline. Opening a page is a separate, one-shot request to Dawn.
use super::{Navigation, World};
use libos_common::sky_pages::CATALOG;

pub(super) const PORTS: usize = 8;
pub(super) const PER_PORT: u8 = 4;

pub(super) struct Page {
    pub url: &'static str,
    pub title: &'static str,
    pub port: &'static str,
    links: u32,
}

pub(super) fn page(id: u8) -> Option<Page> {
    let mut fields = CATALOG.lines().nth(id as usize)?.split('\t');
    Some(Page {
        url: fields.next()?,
        title: fields.next()?,
        port: fields.next()?,
        links: u32::from_str_radix(fields.next()?, 16).ok()?,
    })
}

impl Page {
    pub fn links(&self) -> impl Iterator<Item = u8> {
        (0..32u8).filter(|&id| self.links & (1 << id) != 0)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Route {
    slot: u8,
    previous: [u8; 16],
    len: u8,
    requested: Option<(u8, bool)>,
    pub failed: bool,
    cursor: u8,
}

impl Route {
    pub const EMPTY: Self = Self {
        slot: 0,
        previous: [0; 16],
        len: 0,
        requested: None,
        failed: false,
        cursor: 0,
    };
    pub fn has_previous(&self) -> bool {
        self.len > 0
    }
}

impl Navigation {
    pub(crate) fn page_id(&self) -> Option<u8> {
        if self.world != World::Internet {
            return None;
        }
        Some(self.selected? * PER_PORT + self.route.slot)
    }

    pub(crate) fn adjacent_page(&self, next: bool) -> Option<u8> {
        let current = self.page_id()?;
        let n = if next { 1 } else { PER_PORT - 1 };
        Some(current / PER_PORT * PER_PORT + (current + n) % PER_PORT)
    }

    pub(crate) fn chosen_link(&self) -> Option<u8> {
        page(self.page_id()?)?.links().nth(self.link_index())
    }

    pub(super) fn link_index(&self) -> usize {
        self.route.cursor as usize
    }

    pub(super) fn choose_link(&mut self, next: bool) {
        let Some(src) = self.page_id().and_then(page) else {
            return;
        };
        let count = src.links().count() as u8;
        if count > 0 {
            self.route.cursor = (self.route.cursor + if next { 1 } else { count - 1 }) % count;
        }
    }

    pub(super) fn travel(&mut self, id: u8, remember: bool) {
        if self.world != World::Internet || id as usize >= PORTS * PER_PORT as usize {
            return;
        }
        if remember
            && let Some(old) = self.page_id()
            && old != id
        {
            if self.route.len as usize == self.route.previous.len() {
                self.route.previous.rotate_left(1);
                self.route.len -= 1;
            }
            self.route.previous[self.route.len as usize] = old;
            self.route.len += 1;
        }
        self.route.requested = None;
        self.route.failed = false;
        self.route.slot = id % PER_PORT;
        // Offer a path to another station first, retaining source order.
        self.route.cursor = page(id)
            .and_then(|src| src.links().position(|i| i / PER_PORT != id / PER_PORT))
            .unwrap_or(0) as u8;
        self.focus(Some(id / PER_PORT));
    }

    pub(super) fn retrace(&mut self) {
        if self.world == World::Internet && self.route.has_previous() {
            self.route.len -= 1;
            self.travel(self.route.previous[self.route.len as usize], false);
        }
    }

    pub(super) fn request(&mut self, id: u8, export: bool) {
        if !self.cinema && self.page_id() == Some(id) && (!export || self.pe_export) {
            self.route.requested = Some((id, export));
        }
    }

    pub(crate) fn take_page_request(&mut self) -> Option<(&'static str, bool)> {
        let (id, export) = self.route.requested.take()?;
        if self.cinema || self.page_id() != Some(id) {
            return None;
        }
        self.route.failed = false;
        Some((page(id)?.url, export))
    }

    /// Hand the current page and its outgoing links to the unmodified
    /// Markdown parser as a single argument. No shell command interpolation.
    pub(crate) fn markdown(&self) -> Option<super::super::alloc::string::String> {
        use core::fmt::Write;
        let source = page(self.page_id()?)?;
        let mut text = super::super::alloc::string::String::new();
        writeln!(&mut text, "# [{}]({})\n", source.title, source.url).ok()?;
        for id in source.links() {
            let dest = page(id)?;
            writeln!(&mut text, "- [{}]({})", dest.title, dest.url).ok()?;
        }
        Some(text)
    }
    pub(crate) fn launch_failed(&mut self) {
        self.route.failed = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_distinct_public_destinations_and_observed_edges() {
        assert_eq!(CATALOG.lines().count(), PORTS * PER_PORT as usize);
        let mut edges = 0;
        for i in 0..32 {
            let p = page(i).unwrap();
            assert!(p.url.starts_with("https://") && p.url.is_ascii());
            assert_eq!(p.port, page(i / 4 * 4).unwrap().port);
            assert!((0..i).all(|j| page(j).unwrap().url != p.url));
            for next in p.links() {
                assert_ne!(i, next);
                assert!(page(next).is_some());
                edges += 1;
            }
        }
        assert_eq!(edges, 111);
    }
}
