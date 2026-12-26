//! The libOS side of the mount table: which backend each mount number names,
//! and the path-prefix routes handed to the Kernel for one process tree.
use crate::{
    backend::Backend,
    caps::{BackendCaps, BackendInfo},
    error::{Error, Result},
};
use abi::vfs_mount::{MountRoute, MountRoutes, ROUTE_READ_ONLY, RouteError};
use alloc::{boxed::Box, vec::Vec};

struct Mounted<'a> {
    route: MountRoute,
    backend: Box<dyn Backend + 'a>,
}

#[derive(Default)]
pub struct MountTable<'a> {
    mounts: Vec<Mounted<'a>>,
    routes: MountRoutes,
}

impl<'a> MountTable<'a> {
    pub fn new() -> Self {
        Self::default()
    }

    /// The route is read-only exactly when the backend says it is, so the
    /// Kernel refuses a change before any backend sees it.
    pub fn mount(
        &mut self,
        prefix: &str,
        number: u16,
        backend: Box<dyn Backend + 'a>,
    ) -> Result<()> {
        let flags = if backend.info().caps.contains(BackendCaps::READ_ONLY) {
            ROUTE_READ_ONLY
        } else {
            0
        };
        let route = MountRoute::new(prefix, number, flags).map_err(route_error)?;
        self.mounts.try_reserve(1).map_err(|_| Error::NoMemory)?;
        self.routes.push(route).map_err(route_error)?;
        self.mounts.push(Mounted { route, backend });
        Ok(())
    }

    pub fn routes(&self) -> MountRoutes {
        self.routes
    }

    pub fn backend(&mut self, number: u16) -> Option<&mut (dyn Backend + 'a)> {
        self.mounts
            .iter_mut()
            .find(|mounted| mounted.route.mount() == number)
            .map(|mounted| &mut *mounted.backend)
    }

    pub fn info(&self, number: u16) -> Option<BackendInfo> {
        self.mounts
            .iter()
            .find(|mounted| mounted.route.mount() == number)
            .map(|mounted| mounted.backend.info())
    }
}

fn route_error(error: RouteError) -> Error {
    match error {
        RouteError::Prefix | RouteError::Flags => Error::InvalidArgument,
        RouteError::Duplicate => Error::Exists,
        RouteError::Full => Error::NoSpace,
    }
}
