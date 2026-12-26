//! Kernel custody for one service's generation-bound resource attachment.
use super::retained_tokens::RetainedTokens;
use super::workspace_lease::{Grant, Lease};
use abi::errno::{EBUSY, ESTALE};
use abi::linux_workspace::{self as wire, WorkspaceIdentity, WorkspaceOperation};

pub(crate) struct WorkspaceBinding<F> {
    pub(crate) lease: Lease,
    pub(crate) files: RetainedTokens<F>,
    region_offer: Option<wire::RegionOffer>,
    write_window: usize,
    read_window: usize,
    directory_window: usize,
}

impl<F> WorkspaceBinding<F> {
    pub(crate) const fn new() -> Self {
        Self {
            lease: Lease::new(),
            region_offer: None,
            write_window: wire::IO_CHUNK,
            read_window: wire::IO_CHUNK,
            directory_window: wire::IO_CHUNK,
            files: RetainedTokens::new(),
        }
    }

    pub(crate) fn clear(&mut self, invalidate: impl FnOnce()) {
        self.lease.clear();
        invalidate();
        self.files.clear();
        self.region_offer = None;
        self.write_window = wire::IO_CHUNK;
        self.read_window = wire::IO_CHUNK;
        self.directory_window = wire::IO_CHUNK;
    }

    pub(crate) fn replace(
        &mut self,
        expected: Option<Grant>,
        grant: Grant,
        invalidate: impl FnOnce(),
    ) -> Result<(), isize> {
        if self.lease.grant != expected {
            return Err(-EBUSY);
        }
        self.clear(invalidate);
        self.lease.grant = Some(grant);
        Ok(())
    }

    fn attached(&self, root: u64, generation: u64) -> Result<Grant, isize> {
        self.lease
            .attached()
            .filter(|grant| {
                u64::from(grant.identity.root_pid) == root
                    && grant.identity.generation == generation
            })
            .ok_or(-ESTALE)
    }

    pub(crate) fn offer_region(
        &mut self,
        server: u32,
        root: u64,
        generation: u64,
        payload: [u8; wire::REGION_PAYLOAD_BYTES],
    ) -> Result<(), isize> {
        let grant = self.attached(root, generation)?;
        if payload == [0; wire::REGION_PAYLOAD_BYTES]
            || grant.byte_limit != wire::DISK_WORKSPACE_BYTES
        {
            return Err(-ESTALE);
        }
        let offer = wire::RegionOffer {
            workspace: grant.identity,
            server,
            payload,
        };
        if self.region_offer.is_some_and(|current| current != offer) {
            return Err(-EBUSY);
        }
        self.region_offer = Some(offer);
        Ok(())
    }

    pub(crate) fn region_offer(&self, server: u32, now: u64) -> Option<wire::RegionOffer> {
        self.region_offer.filter(|offer| {
            server == offer.server
                && self
                    .lease
                    .attached()
                    .is_some_and(|grant| grant.identity == offer.workspace && grant.is_live(now))
        })
    }

    /// The service may narrow or advertise its admitted window sizes for
    /// a matching disk-backed attachment. No selector names another grant.
    pub(crate) fn set_windows(
        &mut self,
        root: u64,
        generation: u64,
        write: usize,
        read: usize,
        directory: bool,
    ) -> Result<usize, isize> {
        let grant = self.attached(root, generation)?;
        if grant.byte_limit == wire::DISK_WORKSPACE_BYTES {
            if write != 0 {
                self.write_window = write;
            }
            if read != 0 {
                self.read_window = read;
            }
            if directory {
                self.directory_window = wire::DIRECTORY_READ_WINDOW;
            }
        }
        Ok(grant.byte_limit)
    }

    pub(crate) fn file_window(
        &self,
        scope: WorkspaceIdentity,
        operation: WorkspaceOperation,
    ) -> usize {
        if !self
            .lease
            .attached()
            .is_some_and(|grant| grant.identity == scope)
        {
            return wire::IO_CHUNK;
        }
        match operation {
            WorkspaceOperation::Read => self.read_window,
            WorkspaceOperation::List => self.directory_window,
            WorkspaceOperation::Write => self.write_window,
            _ => wire::IO_CHUNK,
        }
    }
}
