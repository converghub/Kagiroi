//! The refusals of the calls in flight and the rows not yet in the file
//! (`refusal.rs`: the row).
use crate::refusal::{LAST_REQUEST, ROW_BYTES, Refusal, Row};

/// Calls in flight that already met a refusal.
const NOTES: usize = 8;
/// Rows waiting for the file.
pub const WAITING: usize = 8;

/// The refusals of the call thread `thread` (0: free) is in.
#[derive(Clone, Copy)]
struct Note {
    thread: u64,
    refusals: u32,
    refusal: Refusal,
}

/// Who answered, as the image finds it when a failure is written.
#[derive(Clone, Copy, Debug)]
pub struct Caller {
    /// A value no earlier image of this process number had.
    pub image: u64,
    pub process: u32,
    pub thread: u32,
}

/// All zero is the empty state (an image's statics start zeroed).
pub struct Ledger {
    notes: [Note; NOTES],
    rows: [[u8; ROW_BYTES]; WAITING],
    waiting: usize,
    image: u64,
    request: u32,
}

const FREE: Note = Note {
    thread: 0,
    refusals: 0,
    refusal: Refusal {
        site: 0,
        errno: 0,
        operation: 0,
        peer: 0,
    },
};

impl Ledger {
    pub const fn new() -> Self {
        Self {
            notes: [FREE; NOTES],
            rows: [[0; ROW_BYTES]; WAITING],
            waiting: 0,
            image: 0,
            request: 0,
        }
    }

    /// The call `thread` is in met `refusal`; it may still succeed another
    /// way. What is kept is the refusal the latest errno began with: a layer
    /// that has not the name was passed, and exec states what an open inside
    /// it already stated. False: no room.
    pub fn refused(&mut self, thread: u64, refusal: Refusal) -> bool {
        let at = |thread| self.notes.iter().position(|note| note.thread == thread);
        let Some(at) = at(thread).or_else(|| at(0)) else {
            return false;
        };
        let note = &mut self.notes[at];
        note.thread = thread;
        note.refusals = note.refusals.saturating_add(1);
        if note.refusal.errno != refusal.errno {
            note.refusal = refusal;
        }
        true
    }

    fn take(&mut self, thread: u64) -> Note {
        self.notes
            .iter_mut()
            .find(|note| note.thread == thread)
            .map_or(FREE, |note| core::mem::replace(note, FREE))
    }

    /// The call returned no recorded failure: its refusals were overcome, and
    /// must not be taken for a later call's.
    pub fn overcome(&mut self, thread: u64) {
        self.take(thread);
    }

    /// The call `call` of `thread` returned `errno` to the program. False:
    /// the row is lost.
    pub fn answered(
        &mut self,
        thread: u64,
        caller: Caller,
        call: u32,
        errno: u16,
        lost: u32,
    ) -> bool {
        let note = self.take(thread);
        if self.request == LAST_REQUEST {
            return true;
        }
        if self.waiting == WAITING {
            return false;
        }
        if self.request == 0 {
            self.image = caller.image;
        }
        self.request += 1;
        self.rows[self.waiting] = Row {
            image: self.image,
            process: caller.process,
            thread: caller.thread,
            request: self.request,
            call,
            errno,
            refusal: note.refusal,
            refusals: note.refusals,
            lost,
        }
        .encode();
        self.waiting += 1;
        true
    }

    /// Whether a way out has something to do here.
    pub fn busy(&self) -> bool {
        self.waiting != 0 || self.notes.iter().any(|note| note.thread != 0)
    }

    /// The waiting rows and their number. They are the caller's now.
    pub fn drain(&mut self) -> ([[u8; ROW_BYTES]; WAITING], usize) {
        (self.rows, core::mem::take(&mut self.waiting))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::refusal::Site;

    const CALLER: Caller = Caller {
        image: 77,
        process: 0x8009,
        thread: 0x8009,
    };

    fn refusal(site: Site, errno: u16) -> Refusal {
        Refusal {
            site: site as u16,
            errno,
            operation: 1,
            peer: 41,
        }
    }

    /// The row of call `nr` of thread 1 that met `refusals` and returned
    /// `errno`.
    fn call(ledger: &mut Ledger, nr: u32, refusals: &[(Site, u16)], errno: u16) -> Option<Row> {
        for (site, errno) in refusals {
            assert!(ledger.refused(1, refusal(*site, *errno)));
        }
        assert!(ledger.answered(1, CALLER, nr, errno, 0));
        let (rows, count) = ledger.drain();
        rows[..count]
            .first()
            .map(|bytes| Row::decode(bytes).unwrap())
    }

    #[test]
    fn a_failed_call_keeps_the_refusal_its_errno_began_with() {
        let mut ledger = Ledger::new();
        // A layer without the name was passed; the next one failed, and exec
        // stated that failure as its own.
        let refusals = [
            (Site::WorkspaceAnswer, 2),
            (Site::WorkspaceTimeout, 5),
            (Site::ExecOpen, 5),
        ];
        let row = call(&mut ledger, 221, &refusals, 5).unwrap();
        assert_eq!(
            row,
            Row {
                image: 77,
                process: 0x8009,
                thread: 0x8009,
                request: 1,
                call: 221,
                errno: 5,
                refusal: refusal(Site::WorkspaceTimeout, 5),
                refusals: 3,
                lost: 0,
            }
        );
        // A refusal the call overcame, and another thread's, are not given
        // to a later call.
        ledger.refused(1, refusal(Site::ExecImage, 16));
        ledger.overcome(1);
        ledger.refused(2, refusal(Site::ExecImage, 16));
        let row = call(&mut ledger, 57, &[], 16).unwrap();
        assert_eq!((row.request, row.refusal), (2, Refusal::default()));
        assert!(ledger.busy());
    }

    #[test]
    fn a_full_ledger_refuses_and_a_looping_program_ends_at_the_last_request() {
        let mut ledger = Ledger::new();
        for thread in 1..=NOTES as u64 {
            assert!(ledger.refused(thread, refusal(Site::ExecRead, 8)));
        }
        assert!(!ledger.refused(99, refusal(Site::ExecRead, 8)));
        for _ in 0..WAITING {
            assert!(ledger.answered(1, CALLER, 63, 14, 0));
        }
        assert!(!ledger.answered(1, CALLER, 63, 14, 0));
        ledger.drain();
        let written = (0..2 * LAST_REQUEST).filter_map(|_| call(&mut ledger, 63, &[], 14));
        assert_eq!(written.last().unwrap().request, LAST_REQUEST);
    }
}
