//! Move-only prefix custody. A normal poll performs one existing operation.
use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    Root,
    Query,
    Open,
    Discover,
    Domain,
    Attach,
    Project,
    Ram,
    Done,
    InFlight,
    Retained,
}

struct Prefix {
    owner: Arc<Mutex<Owner>>,
    step: Step,
    query_index: u32,
    selected: Option<(u32, u32)>,
}

impl Prefix {
    fn begin(cell: &Cell, pid: u32, target: CapToken) -> Result<Self, isize> {
        if !abi::proc::is_dynamic_pid_v1(pid)
            || target.res_id
                != abi::capability::ResId::make(abi::proc::ENV_ROOT_RESOURCE_TYPE, pid).0
            || target.rights != abi::proc::ENV_ROOT_CAPABILITY_RIGHTS_V1
            || target.mac == 0
        {
            return Err(-abi::errno::EPERM);
        }
        let owner = {
            let mut slot = cell.lock();
            if slot.is_some() {
                return Err(-abi::errno::EBUSY);
            }
            let owner = Arc::new(Mutex::new(Owner {
                phase: Phase::Preparing,
                mode: abi::gpu_arm::Mode::CpuClose,
                pid,
                target,
                root: wire::Reply::empty(),
                endpoint: wire::Reply::empty(),
                domain: wire::Reply::empty(),
                binding: wire::Reply::empty(),
                windows: None,
                ram: None,
                error: 0,
                data: None,
                probe: None,
                retirement: None,
            }));
            *slot = Some(Arc::clone(&owner));
            owner
        };
        Ok(Self {
            owner,
            step: Step::Root,
            query_index: 0,
            selected: None,
        })
    }

    fn poll_with(
        &mut self,
        control: &mut impl FnMut(&wire::Request) -> (isize, wire::Reply),
        discover: &mut impl FnMut(
            &wire::Reply,
            &wire::Reply,
        ) -> Result<
            super::super::gpu_transport::ModernWindows,
            super::super::gpu_transport::Error,
        >,
        project: &mut impl FnMut(&mmio::ProjectRequest) -> isize,
        ram: &mut impl FnMut(
            wire::Reply,
            wire::Reply,
        )
            -> Result<super::super::gpu_ram::View, super::super::gpu_ram::Error>,
    ) -> Result<Option<View>, isize> {
        // Consume the current step before any effect. No unknown step is replayed.
        let step = core::mem::replace(&mut self.step, Step::InFlight);
        let result = self.run_step(step, control, discover, project, ram);
        if let Err(status) = result {
            self.step = Step::Retained;
            return Err(retain(&self.owner, status));
        }
        result
    }

    fn run_step(
        &mut self,
        step: Step,
        control: &mut impl FnMut(&wire::Request) -> (isize, wire::Reply),
        discover: &mut impl FnMut(
            &wire::Reply,
            &wire::Reply,
        ) -> Result<
            super::super::gpu_transport::ModernWindows,
            super::super::gpu_transport::Error,
        >,
        project: &mut impl FnMut(&mmio::ProjectRequest) -> isize,
        ram: &mut impl FnMut(
            wire::Reply,
            wire::Reply,
        )
            -> Result<super::super::gpu_ram::View, super::super::gpu_ram::Error>,
    ) -> Result<Option<View>, isize> {
        match step {
            Step::Root => {
                let (status, root) = control(&wire::Request::new(wire::ACQUIRE_ROOT));
                self.owner.lock().root = root;
                if status != 0 || !cap_shape(&root, wire::KIND_ROOT) || root.endpoint_count > 128 {
                    return Err(status);
                }
                if root.endpoint_count == 0 {
                    return Err(-abi::errno::ENOENT);
                }
                self.step = Step::Query;
            }
            Step::Query => {
                let root = self.owner.lock().root;
                let mut request = wire::Request::new(wire::QUERY_ENDPOINT);
                request.root = root.capability;
                request.index = self.query_index;
                let (status, info) = control(&request);
                if status != 0 || !info.canonical() || info.kind != wire::KIND_ENDPOINT {
                    return Err(status);
                }
                if info.vendor_id == 0x1af4 && info.device_id == 0x1050 {
                    if self.selected.is_some() {
                        return Err(-abi::errno::EINVAL);
                    }
                    self.selected = Some((self.query_index, info.endpoint));
                }
                self.query_index += 1;
                self.step = if self.query_index == root.endpoint_count {
                    if self.selected.is_none() {
                        return Err(-abi::errno::ENOENT);
                    }
                    Step::Open
                } else {
                    Step::Query
                };
            }
            Step::Open => {
                let root = self.owner.lock().root;
                let (index, endpoint_id) = self.selected.ok_or(-abi::errno::ENOENT)?;
                let mut request = wire::Request::new(wire::OPEN_ENDPOINT);
                request.root = root.capability;
                request.index = index;
                let (status, endpoint) = control(&request);
                self.owner.lock().endpoint = endpoint;
                if status != 0
                    || !cap_shape(&endpoint, wire::KIND_ENDPOINT)
                    || endpoint.vendor_id != 0x1af4
                    || endpoint.device_id != 0x1050
                    || endpoint.endpoint != endpoint_id
                    || endpoint.endpoint_generation == 0
                {
                    return Err(status);
                }
                self.step = Step::Discover;
            }
            Step::Discover => {
                let (root, endpoint) = {
                    let held = self.owner.lock();
                    (held.root, held.endpoint)
                };
                let windows = discover(&root, &endpoint).map_err(|_| -abi::errno::EIO)?;
                windows.projection_plan().map_err(|_| -abi::errno::EINVAL)?;
                self.owner.lock().windows = Some(windows);
                self.step = Step::Domain;
            }
            Step::Domain => {
                let mut request = wire::Request::new(wire::CREATE_DOMAIN);
                request.root = self.owner.lock().root.capability;
                let (status, domain) = control(&request);
                self.owner.lock().domain = domain;
                if status != 0
                    || !cap_shape(&domain, wire::KIND_DOMAIN)
                    || domain.domain_generation == 0
                    || domain.hardware_domain == 0
                {
                    return Err(status);
                }
                self.step = Step::Attach;
            }
            Step::Attach => {
                let (root, endpoint, domain) = {
                    let h = self.owner.lock();
                    (h.root, h.endpoint, h.domain)
                };
                let mut request = wire::Request::new(wire::ATTACH);
                request.root = root.capability;
                request.first = endpoint.capability;
                request.second = domain.capability;
                let (status, binding) = control(&request);
                self.owner.lock().binding = binding;
                if status != 0
                    || !cap_shape(&binding, wire::KIND_BINDING)
                    || binding.endpoint != endpoint.endpoint
                    || binding.endpoint_generation != endpoint.endpoint_generation
                    || binding.hardware_domain != domain.hardware_domain
                    || binding.domain_generation != domain.domain_generation
                    || binding.binding_generation == 0
                    || binding.backend_incarnation == 0
                {
                    return Err(status);
                }
                self.step = Step::Project;
            }
            Step::Project => {
                let request = {
                    let held = self.owner.lock();
                    let plan = held
                        .windows
                        .ok_or(-abi::errno::EIO)?
                        .projection_plan()
                        .map_err(|_| -abi::errno::EINVAL)?;
                    mmio::ProjectRequest {
                        version: mmio::VERSION,
                        size: core::mem::size_of::<mmio::ProjectRequest>() as u16,
                        flags: 0,
                        iommu_root: held.root.capability,
                        endpoint: held.endpoint.capability,
                        target_root: held.target,
                        bar_index: plan.bar,
                        permissions: 3,
                        bar_offset: plan.bar_offset,
                        byte_len: plan.byte_len,
                        target_va: MMIO_BASE,
                    }
                };
                let status = project(&request);
                if status != 0 {
                    return Err(status);
                }
                self.owner.lock().phase = Phase::Projected;
                self.step = Step::Ram;
            }
            Step::Ram => {
                let (root, binding) = {
                    let h = self.owner.lock();
                    (h.root, h.binding)
                };
                let ram = ram(root, binding).map_err(|_| -abi::errno::EIO)?;
                let mut held = self.owner.lock();
                held.ram = Some(ram);
                if ram.target_pid != held.pid
                    || ram.cpu_base != RAM_BASE
                    || ram.page_count as usize != RAM_PAGES
                    || ram.mapping_generation == 0
                {
                    return Err(-abi::errno::EIO);
                }
                held.phase = Phase::Mapped;
                self.step = Step::Done;
                return Ok(Some(View {
                    pid: held.pid,
                    endpoint: held.endpoint.endpoint,
                    endpoint_resource: held.endpoint.capability.res_id,
                    endpoint_generation: held.endpoint.endpoint_generation,
                    windows: held.windows.ok_or(-abi::errno::EIO)?,
                    ram,
                }));
            }
            Step::Done | Step::InFlight | Step::Retained => return Err(-abi::errno::EBUSY),
        }
        Ok(None)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Delivery {
    Prefix,
    Config,
    Stage,
    Done,
    InFlight,
    Retained,
}

#[must_use = "GPU preparation retains actual resource custody until a known terminal"]
pub(in crate::spawn_server) struct Preparation {
    prefix: Prefix,
    admission: Admission,
    data: Option<libos_common::virtio::gpu_probe::ExecutionDataV3>,
    delivery: Delivery,
}

impl Preparation {
    pub(in crate::spawn_server) fn poll(
        &mut self,
        proc: &ioos::proc::ProcCap,
        progress: &mut super::super::gpu_progress::Publisher<'_>,
    ) -> Result<bool, isize> {
        let exact_target = proc
            .bind_exact_mapping_target(proc.pid())
            .is_ok_and(|target| {
                let held = self.prefix.owner.lock();
                target.pid() == held.pid && *target.root_authority() == held.target
            });
        if !exact_target {
            self.delivery = Delivery::Retained;
            self.prefix.step = Step::Retained;
            return Err(retain(&self.prefix.owner, -abi::errno::EPERM));
        }
        let identity = self.admission.progress_identity(proc.pid());
        let mut observe = |point| super::super::gpu_progress::emit(identity, point, progress);
        let delivery = core::mem::replace(&mut self.delivery, Delivery::InFlight);
        let result = self.poll_delivery(delivery, proc, &mut observe);
        if let Err(status) = result {
            self.delivery = Delivery::Retained;
            observe(super::super::gpu_progress::Point::returned(
                abi::gpu_progress::PREPARED,
                0,
                status,
            ));
            return Err(retain(&self.prefix.owner, status));
        }
        result
    }

    fn poll_delivery(
        &mut self,
        delivery: Delivery,
        proc: &ioos::proc::ProcCap,
        progress: &mut super::super::gpu_progress::Observer<'_>,
    ) -> Result<bool, isize> {
        use super::super::gpu_progress::Point;
        use abi::gpu_progress as gp;
        match delivery {
            Delivery::Prefix => {
                let progress = core::cell::RefCell::new(progress);
                let view = self.prefix.poll_with(
                    &mut |request| {
                        let stage = match request.operation {
                            wire::ACQUIRE_ROOT => gp::ACQUIRE_ROOT,
                            wire::QUERY_ENDPOINT => gp::QUERY_ENDPOINT,
                            wire::OPEN_ENDPOINT => gp::OPEN_ENDPOINT,
                            wire::CREATE_DOMAIN => gp::DOMAIN,
                            wire::ATTACH => gp::ATTACH,
                            _ => unreachable!(),
                        };
                        progress.borrow_mut()(Point::enter(stage, request.index));
                        let result = control(request);
                        progress.borrow_mut()(Point::returned(stage, request.index, result.0));
                        result
                    },
                    &mut |root, endpoint| {
                        progress.borrow_mut()(Point::enter(gp::DISCOVER, 0));
                        let result =
                            super::super::gpu_transport::discover_owned_endpoint(root, endpoint);
                        progress.borrow_mut()(Point::returned(
                            gp::DISCOVER,
                            0,
                            if result.is_ok() { 0 } else { -abi::errno::EIO },
                        ));
                        result
                    },
                    &mut |request| {
                        progress.borrow_mut()(Point::enter(gp::PROJECT, 0));
                        let status = kagiroi_rt::ask_again::while_closed(|| {
                            native3(
                                abi::syscall::SYS_EXO_ENDPOINT_MMIO_V1,
                                mmio::PROJECT,
                                request as *const mmio::ProjectRequest as usize,
                                0,
                            )
                        });
                        progress.borrow_mut()(Point::returned(gp::PROJECT, 0, status));
                        status
                    },
                    &mut |root, binding| {
                        super::super::gpu_ram::prepare_for_child(
                            proc,
                            RAM_PAGES,
                            RAM_BASE,
                            root,
                            binding,
                            &mut |p| progress.borrow_mut()(p),
                        )
                    },
                )?;
                if let Some(view) = view {
                    let plan = view
                        .windows
                        .projection_plan()
                        .map_err(|_| -abi::errno::EINVAL)?;
                    self.data = Some(libos_common::virtio::gpu_probe::ExecutionDataV3 {
                        mode: self.admission.mode,
                        pid: view.pid,
                        endpoint: view.endpoint,
                        endpoint_resource: view.endpoint_resource,
                        endpoint_incarnation: view.endpoint_generation,
                        mmio_len: plan.byte_len,
                        ram_iova: view.ram.iova,
                        ram_pages: view.ram.page_count,
                        common: plan.common as u32,
                        notify: plan.notify as u32,
                        notify_len: view.windows.notify.len,
                        notify_multiplier: view.windows.notify.notify_multiplier,
                        isr: plan.isr as u32,
                        device: plan.device as u32,
                        device_len: view.windows.device.len,
                        spawn_trace: self.admission.trace,
                        spawn_seq: self.admission.seq,
                        image_digest: self.admission.image,
                        ram_mapping_generation: view.ram.mapping_generation,
                    });
                    self.delivery = Delivery::Config;
                } else {
                    self.delivery = Delivery::Prefix;
                }
                Ok(false)
            }
            Delivery::Config | Delivery::Stage => {
                let data = self.data.ok_or(-abi::errno::EIO)?;
                let stage = if delivery == Delivery::Config {
                    gp::CONFIG
                } else {
                    gp::STAGE_PAGE
                };
                // One usable lane slot: reserve this poll for the actual result.
                let result = if delivery == Delivery::Config {
                    super::super::gpu_config::deliver(proc, data, progress)
                } else {
                    super::super::gpu_stage::deliver(proc, data)
                };
                progress(Point::returned(
                    stage,
                    0,
                    result.as_ref().err().copied().unwrap_or(0),
                ));
                result?;
                if delivery == Delivery::Config {
                    self.delivery = Delivery::Stage;
                    return Ok(false);
                }
                {
                    let mut held = self.prefix.owner.lock();
                    held.data = Some(data);
                    held.phase = Phase::Configured;
                }
                self.delivery = Delivery::Done;
                progress(Point::returned(gp::PREPARED, 0, 0));
                Ok(true)
            }
            Delivery::Done | Delivery::InFlight | Delivery::Retained => Err(-abi::errno::EBUSY),
        }
    }
}

impl Drop for Preparation {
    fn drop(&mut self) {
        if !matches!(self.delivery, Delivery::Done | Delivery::Retained) {
            let _ = retain(&self.prefix.owner, -abi::errno::EINTR);
        }
    }
}

impl Admission {
    pub(in crate::spawn_server) fn begin_before_publish(
        self,
        seq: u64,
        proc: &ioos::proc::ProcCap,
        progress: &mut super::super::gpu_progress::Publisher<'_>,
    ) -> Result<Preparation, isize> {
        if self.seq != seq {
            return Err(-abi::errno::EPERM);
        }
        let target = proc
            .bind_exact_mapping_target(proc.pid())
            .map_err(|_| -abi::errno::EPERM)?;
        super::super::gpu_progress::emit(
            self.progress_identity(proc.pid()),
            super::super::gpu_progress::Point::enter(abi::gpu_progress::PREPARED, 0),
            progress,
        );
        let prefix = Prefix::begin(&OWNER, target.pid(), *target.root_authority())?;
        prefix.owner.lock().mode = self.mode;
        Ok(Preparation {
            prefix,
            admission: self,
            data: None,
            delivery: Delivery::Prefix,
        })
    }
}

#[cfg(test)]
pub(super) fn prepare_with(
    cell: &Cell,
    pid: u32,
    target: CapToken,
    mut control: impl FnMut(&wire::Request) -> (isize, wire::Reply),
    discover: impl FnOnce(
        &wire::Reply,
        &wire::Reply,
    ) -> Result<
        super::super::gpu_transport::ModernWindows,
        super::super::gpu_transport::Error,
    >,
    project: impl FnOnce(&mmio::ProjectRequest) -> isize,
    ram: impl FnOnce(
        wire::Reply,
        wire::Reply,
    ) -> Result<super::super::gpu_ram::View, super::super::gpu_ram::Error>,
) -> Result<View, isize> {
    let mut prefix = Prefix::begin(cell, pid, target)?;
    let (mut discover, mut project, mut ram) = (Some(discover), Some(project), Some(ram));
    loop {
        if let Some(view) = prefix.poll_with(
            &mut control,
            &mut |r, e| discover.take().expect("discovery replay")(r, e),
            &mut |r| project.take().expect("projection replay")(r),
            &mut |r, b| ram.take().expect("RAM replay")(r, b),
        )? {
            return Ok(view);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::cell::Cell as Counter;

    const PID: u32 = 0x1007;
    fn target() -> CapToken {
        CapToken {
            res_id: abi::capability::ResId::make(abi::proc::ENV_ROOT_RESOURCE_TYPE, PID).0,
            rights: abi::proc::ENV_ROOT_CAPABILITY_RIGHTS_V1,
            mac: 7,
        }
    }
    fn root() -> wire::Reply {
        let mut r = wire::Reply::empty();
        r.kind = wire::KIND_ROOT;
        r.capability = CapToken {
            res_id: (u32::from(abi::capability::IOMMU_RESOURCE_TYPE_V2) << 28) | 1,
            rights: wire::RIGHTS,
            mac: 8,
        };
        r.endpoint_count = 3;
        r
    }

    #[test]
    fn normal_poll_performs_one_query_and_unknown_inflight_is_not_replayed() {
        let cell = Cell::new(None);
        let mut prefix = Prefix::begin(&cell, PID, target()).unwrap();
        let calls = Counter::new(0);
        let mut control = |request: &wire::Request| {
            assert!(
                cell.try_lock()
                    .unwrap()
                    .as_ref()
                    .unwrap()
                    .try_lock()
                    .is_some()
            );
            let n = calls.get();
            calls.set(n + 1);
            if n == 0 {
                assert_eq!(request.operation, wire::ACQUIRE_ROOT);
                (0, root())
            } else {
                assert_eq!(request.operation, wire::QUERY_ENDPOINT);
                assert_eq!(request.index, n - 1);
                let mut info = root();
                info.kind = wire::KIND_ENDPOINT;
                info.vendor_id = 0x1af4;
                info.device_id = 0x1052;
                (0, info)
            }
        };
        for expected in 1..=3 {
            assert_eq!(
                prefix.poll_with(
                    &mut control,
                    &mut |_, _| panic!("early discover"),
                    &mut |_| panic!("early project"),
                    &mut |_, _| panic!("early RAM")
                ),
                Ok(None)
            );
            assert_eq!(calls.get(), expected);
        }
        // Model an operation with no known result; this is never a ready step.
        prefix.step = Step::InFlight;
        for _ in 0..2 {
            assert_eq!(
                prefix.poll_with(
                    &mut |_| panic!("unknown replay"),
                    &mut |_, _| panic!("unknown discover"),
                    &mut |_| panic!("unknown project"),
                    &mut |_, _| panic!("unknown RAM")
                ),
                Err(-abi::errno::EBUSY)
            );
        }
        assert!(cell.lock().as_ref().unwrap().lock().root == root());
        assert_eq!(cell.lock().as_ref().unwrap().lock().phase, Phase::Retained);
    }

    #[test]
    fn cancelled_preparation_keeps_partial_root_authority() {
        let cell = Cell::new(None);
        let mut prefix = Prefix::begin(&cell, PID, target()).unwrap();
        prefix
            .poll_with(
                &mut |_| (0, root()),
                &mut |_, _| panic!("discover"),
                &mut |_| panic!("project"),
                &mut |_, _| panic!("RAM"),
            )
            .unwrap();
        let job = Preparation {
            prefix,
            admission: Admission {
                mode: abi::gpu_arm::Mode::CpuClose,
                seq: 9,
                trace: (1 << 63) | 9,
                image: [3; 32],
                permit_observed: true,
            },
            data: None,
            delivery: Delivery::Prefix,
        };
        drop(job);
        let slot = cell.lock();
        let held = slot.as_ref().unwrap().lock();
        assert!(held.root == root());
        assert_eq!(held.target, target());
        assert_eq!(held.phase, Phase::Retained);
        assert_eq!(held.error, -abi::errno::EINTR);
    }
}
