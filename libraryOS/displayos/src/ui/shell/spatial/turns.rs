// The last drained Memo observations. These numbers never authorize a
// write, a restore or a layout. No text, key, digest or editor reference
// enters the shell, even while the desktop is obscured.

pub(crate) const CAPACITY: usize = 32;
const TRAVEL_MS: u64 = 560;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Browse {
    Toggle,
    Older,
    Newer,
    Latest,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct Row {
    pub turn: u64,
    pub owners: u16,
    pub width: [u32; 4],
    pub sent: u64,
    pub local: u64,
    pub confirmed: u64,
    pub generation: u64,
    pub dropped: u64,
    pub has_page: bool,
    pub bytes: u64,
    // Offsets are counts of Rust char values. The document insertion
    // point excludes the composition shown by the IME.
    pub caret: u64,
    pub preedit: u64,
}

impl Row {
    // The widths in the plan precede the key. The document observations
    // follow it. A storage reply can change a row without advancing turn.
    pub(crate) fn from_words(w: &[u64; 34]) -> Self {
        Self {
            turn: w[2],
            owners: w[3] as u16,
            width: core::array::from_fn(|i| w[12 + i] as u32),
            sent: w[7],
            local: w[8],
            confirmed: w[21],
            generation: w[22],
            dropped: w[26],
            has_page: w[28] != 0, // Buffer revisions begin at one.
            bytes: w[27],
            caret: w[29],
            preedit: w[19],
        }
    }
    pub fn owner(self, i: usize) -> usize {
        usize::from((self.owners >> (4 * i)) & 15)
    }
}

pub(crate) struct Reading {
    #[cfg(test)]
    pub serial: u64,
    pub row: Row,
    pub before: Option<Row>,
    pub index: usize,
    pub count: usize,
    // Low bit is newest. Changes and confirmed writes can coincide.
    pub changes: u32,
    pub writes: u32,
}

impl Reading {
    /// Animate a delivery only for a complete step on all three edges.
    /// Re-observation, eviction or a counter gap conveys no such evidence.
    pub(crate) fn deliveries(&self) -> Option<(u64, u64)> {
        let prev = self.before?;
        let row = self.row;
        let local = row.local.checked_sub(prev.local)?;
        let sent = row.sent.checked_sub(prev.sent)?;
        if row.turn.checked_sub(prev.turn) != Some(1)
            || local.checked_add(sent) != Some(3)
            || local != (0..3).filter(|&i| row.owner(i) == row.owner(i + 1)).count() as u64
        {
            return None;
        }
        Some((local, sent))
    }
}

struct History {
    rows: [Option<Row>; CAPACITY],
    last: u64,
    changes: u32,
    writes: u32,
}

impl History {
    const EMPTY: Self = Self {
        rows: [None; CAPACITY],
        last: 0,
        changes: 0,
        writes: 0,
    };
    fn first(&self) -> u64 {
        self.last.saturating_sub(CAPACITY as u64 - 1).max(1)
    }
    fn get(&self, serial: u64) -> Option<Row> {
        if !(self.first()..=self.last).contains(&serial) {
            return None;
        }
        self.rows[serial as usize % CAPACITY]
    }
    fn append(&mut self, row: Row) {
        let before = self.get(self.last);
        if before == Some(row) || self.last == u64::MAX {
            return;
        }
        self.last += 1;
        self.changes =
            (self.changes << 1) | u32::from(before.is_some_and(|p| p.owners != row.owners));
        self.writes =
            (self.writes << 1) | u32::from(before.is_some_and(|p| p.confirmed < row.confirmed));
        self.rows[self.last as usize % CAPACITY] = Some(row);
    }
    fn read(&self, serial: u64) -> Option<Reading> {
        let row = self.get(serial)?;
        Some(Reading {
            #[cfg(test)]
            serial,
            row,
            before: self.get(serial - 1),
            index: (serial - self.first()) as usize,
            count: (self.last - self.first()) as usize + 1,
            changes: self.changes,
            writes: self.writes,
        })
    }
}

// Held only for a bounded copy or index calculation. Neither renderer nor
// editor is called with this lock held. The Memo writer has released LAST.
static HISTORY: spin::Mutex<History> = spin::Mutex::new(History::EMPTY);
pub(crate) fn record(row: Row) {
    HISTORY.lock().append(row);
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Cursor {
    // None closes the instrument, Some(0) opened it before the first sample.
    // Never follow a recycled slot or switch silently to the newest sample.
    serial: Option<u64>,
    since: u64,
}
impl Cursor {
    pub const CLOSED: Self = Self {
        serial: None,
        since: 0,
    };
    pub fn open(self) -> bool {
        self.serial.is_some()
    }
    pub fn empty(self) -> bool {
        self.serial == Some(0)
    }
    pub fn read(self) -> Option<Reading> {
        let serial = self.serial?;
        HISTORY.lock().read(serial)
    }
    pub fn browse(&mut self, action: Browse) {
        self.choose(action, &HISTORY.lock());
    }
    fn choose(&mut self, action: Browse, book: &History) {
        self.serial = match (self.serial, action) {
            (None, Browse::Toggle) | (Some(_), Browse::Latest) => Some(book.last),
            (Some(_), Browse::Toggle) | (None, _) => None,
            (Some(at), Browse::Older) if at > book.first() => Some(at - 1),
            (Some(at), Browse::Newer) if at < book.last => Some((at + 1).max(book.first())),
            (at, _) => at,
        };
        if !self.open() {
            self.since = 0;
        }
    }
    pub fn begin(&mut self, old: Self, now: u64, motion: bool) {
        if self.serial != old.serial || !motion {
            self.since = if motion && self.open() && !self.empty() {
                now
            } else {
                0
            };
        }
    }
    pub fn phase(self, now: u64) -> f32 {
        if self.since == 0 {
            return 1.;
        }
        now.saturating_sub(self.since).min(TRAVEL_MS) as f32 / TRAVEL_MS as f32
    }
}
