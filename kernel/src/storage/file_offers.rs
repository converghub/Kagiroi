//! Exact one-shot file offers and their return to the owning service.
use crate::sync::Mutex;
use abi::compat_connection::FILES_ISSUED_MAX_V1;
use abi::errno::{EEXIST, ENOENT, ENOMEM, ENOSPC};
use alloc::{sync::Arc, vec::Vec};

#[derive(Clone, Copy)]
pub(crate) struct FileOffer {
    pub(crate) connection: u64,
    pub(crate) reference: u64,
    pub(crate) token: u64,
    pub(crate) inode: u64,
    pub(crate) flags: u32,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum OfferDomain {
    Files,
    Workspace,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    Offered,
    Claimed,
    Returned,
}

struct Row {
    offer: FileOffer,
    domain: OfferDomain,
    generation: u64,
    state: State,
}

pub(crate) struct FileOffers(Vec<Row>);

#[cfg(not(test))]
pub(crate) static FILE_OFFERS: Mutex<FileOffers> = Mutex::new(FileOffers::new());

impl FileOffers {
    pub(crate) const fn new() -> Self {
        Self(Vec::new())
    }

    pub(crate) fn issue(
        &mut self,
        offer: FileOffer,
        domain: OfferDomain,
        generation: u64,
        establish: impl FnOnce() -> Result<(), isize>,
    ) -> Result<(), isize> {
        if self.0.iter().any(|row| row.offer.token == offer.token) {
            return Err(-EEXIST);
        }
        let pending = self
            .0
            .iter()
            .filter(|row| row.offer.connection == offer.connection);
        if pending.count() >= FILES_ISSUED_MAX_V1 {
            return Err(-ENOSPC);
        }
        self.0.try_reserve(1).map_err(|_| -ENOMEM)?;
        establish()?;
        self.0.push(Row {
            offer,
            domain,
            generation,
            state: State::Offered,
        });
        Ok(())
    }

    pub(crate) fn claim(
        offers: &Mutex<Self>,
        connection: u64,
        reference: u64,
        generation: u64,
        admit: impl FnOnce() -> Result<(), isize>,
    ) -> Result<Claim<'_>, isize> {
        let mut custody = offers.lock();
        admit()?;
        let row = custody
            .0
            .iter_mut()
            .find(|row| {
                row.offer.connection == connection
                    && row.offer.reference == reference
                    && row.generation == generation
                    && row.state == State::Offered
            })
            .ok_or(-ENOENT)?;
        row.state = State::Claimed;
        Ok(Claim {
            owner: offers,
            offer: row.offer,
            retained: false,
        })
    }

    pub(crate) fn end_connection(&mut self, connection: u64) {
        for row in &mut self.0 {
            if row.offer.connection == connection && row.state == State::Offered {
                row.state = State::Returned;
            }
        }
    }

    /// Return only offers belonging to this service generation. A detached
    /// generation's abandoned offers are no longer live.
    pub(crate) fn take_returned(&mut self, domain: OfferDomain, generation: u64) -> Option<u64> {
        self.0.retain(|row| {
            row.state != State::Returned || row.domain != domain || row.generation >= generation
        });
        let index = self.0.iter().rposition(|row| {
            row.state == State::Returned && row.domain == domain && row.generation == generation
        })?;
        Some(self.0.swap_remove(index).offer.token)
    }
}

pub(crate) struct Claim<'a> {
    owner: &'a Mutex<FileOffers>,
    offer: FileOffer,
    retained: bool,
}

impl Claim<'_> {
    pub(crate) fn offer(&self) -> FileOffer {
        self.offer
    }

    /// Install the weak owner before retiring the offer. A failed allocation
    /// or registry insert leaves the token to be collected by the server.
    pub(crate) fn retain<T>(
        self,
        make: impl FnOnce(FileOffer) -> Result<Arc<T>, isize>,
        record: impl FnOnce(&Arc<T>) -> bool,
    ) -> Result<(FileOffer, Arc<T>), isize> {
        let issued = self.offer();
        let file = make(issued)?;
        if !record(&file) {
            return Err(-ENOMEM);
        }
        self.retained();
        Ok((issued, file))
    }

    /// Transfer responsibility to the descriptor's retirement registry.
    pub(crate) fn retained(mut self) {
        self.retained = true;
    }
}

impl Drop for Claim<'_> {
    fn drop(&mut self) {
        let mut custody = self.owner.lock();
        let index = custody
            .0
            .iter()
            .position(|row| row.offer.token == self.offer.token)
            .expect("live offer claim");
        assert!(custody.0[index].state == State::Claimed);
        if self.retained {
            custody.0.swap_remove(index);
        } else {
            custody.0[index].state = State::Returned;
        }
    }
}
