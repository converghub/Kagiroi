//! The book of client panels (`ui::window::panel_dock`): which app_ids are
//! docked, in the order they came, and which of them a gone client left
//! holding its last picture. Pure and allocation-free, so the rules can be
//! tested on the host; the window and the picture are the caller's `H`.

/// The app_id prefix that makes a client's toplevel a panel.
pub const PANEL_APP_ID_PREFIX: &str = "kagiroi.panel.";
/// How long a held panel waits for a new client before it closes.
pub const HOLD_LIMIT_MS: u64 = 60_000;
/// The longest app_id the book keeps.
pub const PANEL_APP_ID_MAX: usize = 48;

/// True for an app_id that marks a panel: the prefix and a name after it.
pub fn is_panel_app_id(app_id: &str) -> bool {
    app_id.len() > PANEL_APP_ID_PREFIX.len()
        && app_id.len() <= PANEL_APP_ID_MAX
        && app_id.starts_with(PANEL_APP_ID_PREFIX)
}

/// What the gone client left, and since when.
pub struct Held<H> {
    pub what: H,
    pub since_ms: u64,
}

struct Entry<T, H> {
    app_id: [u8; PANEL_APP_ID_MAX],
    app_id_len: u8,
    title: T,
    body_h: i32,
    /// The window the live client shows, once it has shown one.
    window: Option<u16>,
    held: Option<Held<H>>,
}

impl<T, H> Entry<T, H> {
    fn app_id(&self) -> &str {
        core::str::from_utf8(&self.app_id[..self.app_id_len as usize]).unwrap_or("")
    }
}

/// What a docked panel asks the shell for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Docked<T> {
    pub title: T,
    pub body_h: i32,
    pub held: bool,
}

/// How `open` answered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Opened {
    /// A new card, or a live panel's card with a new title or size.
    Card,
    /// A gone client's window holds the panel: the new client takes its place.
    Held,
    /// Not a panel, or the column is full: the window opens as any other.
    Refused,
}

/// Up to `N` docked panels, in the order they came.
pub struct PanelBook<T, H, const N: usize> {
    entries: [Option<Entry<T, H>>; N],
}

impl<T: Copy, H, const N: usize> PanelBook<T, H, N> {
    pub const fn new() -> Self {
        Self {
            entries: [const { None }; N],
        }
    }

    fn find(&self, app_id: &str) -> Option<usize> {
        self.entries
            .iter()
            .position(|e| e.as_ref().is_some_and(|e| e.app_id() == app_id))
    }

    /// Where `app_id` stands in the column (its card's index), if docked.
    pub fn index(&self, app_id: &str) -> Option<usize> {
        self.find(app_id)
    }

    /// What the gone client of `app_id` left, if anything.
    pub fn held(&self, app_id: &str) -> Option<&Held<H>> {
        self.entries[self.find(app_id)?].as_ref()?.held.as_ref()
    }

    /// A client of `app_id` shows a window titled `title` with a body
    /// `body_h` high.
    pub fn open(&mut self, app_id: &str, title: T, body_h: i32) -> Opened {
        if !is_panel_app_id(app_id) {
            return Opened::Refused;
        }
        if let Some(i) = self.find(app_id) {
            let Some(e) = self.entries[i].as_mut() else {
                return Opened::Refused;
            };
            if e.held.is_some() {
                return Opened::Held;
            }
            e.title = title;
            e.body_h = body_h;
            return Opened::Card;
        }
        let Some(free) = self.entries.iter().position(Option::is_none) else {
            return Opened::Refused;
        };
        let mut bytes = [0u8; PANEL_APP_ID_MAX];
        bytes[..app_id.len()].copy_from_slice(app_id.as_bytes());
        self.entries[free] = Some(Entry {
            app_id: bytes,
            app_id_len: app_id.len() as u8,
            title,
            body_h,
            window: None,
            held: None,
        });
        Opened::Card
    }

    /// The live client of `app_id` shows its picture in `window`.
    pub fn set_window(&mut self, app_id: &str, window: u16) {
        if let Some(e) = self.find(app_id).and_then(|i| self.entries[i].as_mut()) {
            e.window = Some(window);
        }
    }

    /// Each docked panel's card index, the live client's window and what a
    /// gone client left (which is what shows while it is there).
    pub fn placements(&self) -> impl Iterator<Item = (usize, Option<u16>, Option<&Held<H>>)> + '_ {
        self.entries
            .iter()
            .flatten()
            .enumerate()
            .map(|(i, e)| (i, e.window, e.held.as_ref()))
    }

    /// The client of a live panel is gone and left `what` showing its last
    /// picture. False (and `what` is handed back) when `app_id` is not a
    /// live docked panel.
    pub fn hold(&mut self, app_id: &str, what: H, now_ms: u64) -> Result<(), H> {
        let Some(e) = self.find(app_id).and_then(|i| self.entries[i].as_mut()) else {
            return Err(what);
        };
        if e.held.is_some() {
            return Err(what);
        }
        e.held = Some(Held {
            what,
            since_ms: now_ms,
        });
        e.window = None;
        Ok(())
    }

    /// A new client of `app_id` shows its first picture: what the gone one
    /// left is handed back to be closed. The card stays where it is.
    pub fn adopt(&mut self, app_id: &str) -> Option<Held<H>> {
        let i = self.find(app_id)?;
        self.entries[i].as_mut()?.held.take()
    }

    /// The titles of the panels `expire(now_ms)` would close.
    pub fn expiring(&self, now_ms: u64) -> impl Iterator<Item = T> + '_ {
        self.entries.iter().flatten().filter_map(move |e| {
            e.held
                .as_ref()
                .filter(|h| now_ms.saturating_sub(h.since_ms) >= HOLD_LIMIT_MS)
                .map(|_| e.title)
        })
    }

    /// Panels held `HOLD_LIMIT_MS` or longer leave the column; `gone` gets
    /// each one's app_id and what it held. Returns how many went.
    pub fn expire(&mut self, now_ms: u64, mut gone: impl FnMut(&str, Held<H>)) -> usize {
        let mut count = 0;
        for slot in self.entries.iter_mut() {
            let late = slot.as_ref().is_some_and(|e| {
                e.held
                    .as_ref()
                    .is_some_and(|h| now_ms.saturating_sub(h.since_ms) >= HOLD_LIMIT_MS)
            });
            if !late {
                continue;
            }
            if let Some(mut e) = slot.take()
                && let Some(held) = e.held.take()
            {
                gone(e.app_id(), held);
                count += 1;
            }
        }
        self.compact();
        count
    }

    /// A live panel's client left without a picture to hold, or the window
    /// did not fit: its card goes. A held panel stays. The title of the card
    /// that went, if one did.
    pub fn forget(&mut self, app_id: &str) -> Option<T> {
        let i = self.find(app_id)?;
        if self.entries[i].as_ref().is_some_and(|e| e.held.is_some()) {
            return None;
        }
        let title = self.entries[i].take().map(|e| e.title);
        self.compact();
        title
    }

    /// The docked panels in the order they came.
    pub fn docked(&self) -> impl Iterator<Item = Docked<T>> + '_ {
        self.entries.iter().flatten().map(|e| Docked {
            title: e.title,
            body_h: e.body_h,
            held: e.held.is_some(),
        })
    }

    /// Keeps the order the panels came in with no gaps, so a card below a
    /// closed one moves up and indices match the shell's cards.
    fn compact(&mut self) {
        let mut to = 0;
        for from in 0..N {
            if self.entries[from].is_some() {
                if from != to {
                    self.entries.swap(from, to);
                }
                to += 1;
            }
        }
    }
}

impl<T: Copy, H, const N: usize> Default for PanelBook<T, H, N> {
    fn default() -> Self {
        Self::new()
    }
}
