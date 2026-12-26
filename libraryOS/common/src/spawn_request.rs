extern crate alloc;

use alloc::vec::Vec;
use core::mem::{align_of, size_of, size_of_val};

use abi::capability::CapabilityDomain;
use abi::linux_compat_ephemeral::{
    LinuxCompatEphemeralPrivateFileConsumerPermitWireV1,
    LinuxCompatEphemeralPrivateFileOwnedConsumerPermitV1,
};
use abi::namespace::NamespaceId;
use abi::spawn::{
    APP_PACKAGE_STORE_NIX, APP_PACKAGE_STORE_NONE, AbiSlice, AbiStr, AppPackageRef,
    AppRuntimeProfile, BudgetSpecV1, CapSpecV1, CapsPolicyV1, DbusPolicySpec, DomainPolicyV1,
    EntryKind, EntryPolicyV1, EventRingSpecV1, ImageKind, ImageRefV1, ImePolicySpec,
    IntegrityPolicy, IntegritySpecV1, MountKind, MountSpecV1, MountSpecV2, PortalPolicySpec,
    RootFsKind, RootFsSpecV1, RootFsSpecV2, RuntimeId, SPAWN_REQUEST_ABI_V1, SPAWN_REQUEST_ABI_V2,
    SPAWN_REQUEST_ABI_V3, SPAWN_REQUEST_FLAG_EPHEMERAL_PRIVATE_FILE_CONSUMER_V1,
    SandboxServiceKind, SandboxSpecV1, SpawnRequestV1, SpawnRequestV2, SpawnRequestV3,
    WaylandSessionSpec,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpawnBuildError {
    TooLarge,
    Unavailable,
}

fn align_up(value: usize, align: usize) -> usize {
    if align == 0 {
        return value;
    }
    (value + align - 1) & !(align - 1)
}

const STRICT_DEFAULT_INTEGRITY_POLICY: IntegrityPolicy = IntegrityPolicy::REQUIRE_HASH;
const STRICT_DEFAULT_NAMESPACE_HINT: NamespaceId = NamespaceId::unbound();
const RELAXED_DEV_DEFAULT_INTEGRITY_POLICY: IntegrityPolicy = IntegrityPolicy::ALLOW_UNSIGNED;
const RELAXED_DEV_DEFAULT_NAMESPACE_HINT: NamespaceId = NamespaceId::root();

pub struct SpawnRequestBuilder<'a> {
    buf: Vec<u8>,
    argv: Vec<AbiStr>,
    env: Vec<AbiStr>,
    mounts: Vec<MountSpecV1>,
    caps_required: Vec<CapSpecV1>,
    caps_optional: Vec<CapSpecV1>,
    event_rings: Vec<EventRingSpecV1>,
    image: Option<(&'a [u8], ImageKind)>,
    integrity_hash: Option<&'a [u8]>,
    runtime: RuntimeId,
    entry_kind: EntryKind,
    cwd: AbiStr,
    budget: BudgetSpecV1,
    rootfs: RootFsSpecV1,
    sandbox: SandboxSpecV1,
    integrity_policy: IntegrityPolicy,
    namespace_hint: NamespaceId,
    flags: u32,
}

impl<'a> SpawnRequestBuilder<'a> {
    pub fn new() -> Self {
        Self::new_strict()
    }

    pub fn new_strict() -> Self {
        let buf = alloc::vec![0; size_of::<SpawnRequestV1>()];
        Self {
            buf,
            argv: Vec::new(),
            env: Vec::new(),
            mounts: Vec::new(),
            caps_required: Vec::new(),
            caps_optional: Vec::new(),
            event_rings: Vec::new(),
            image: None,
            integrity_hash: None,
            runtime: RuntimeId::NATIVE,
            entry_kind: EntryKind::LIBOS,
            cwd: AbiStr::empty(),
            budget: BudgetSpecV1::default(),
            rootfs: RootFsSpecV1 {
                kind: RootFsKind::NONE,
                flags: 0,
                source: AbiStr::empty(),
            },
            sandbox: SandboxSpecV1 {
                flags: 0,
                service_kind: SandboxServiceKind::USER,
                reserved: 0,
            },
            integrity_policy: STRICT_DEFAULT_INTEGRITY_POLICY,
            namespace_hint: STRICT_DEFAULT_NAMESPACE_HINT,
            flags: 0,
        }
    }

    pub fn new_relaxed_dev() -> Self {
        let mut builder = Self::new_strict();
        builder.integrity_policy = RELAXED_DEV_DEFAULT_INTEGRITY_POLICY;
        builder.namespace_hint = RELAXED_DEV_DEFAULT_NAMESPACE_HINT;
        builder
    }

    pub fn set_runtime(&mut self, runtime: RuntimeId) -> &mut Self {
        self.runtime = runtime;
        self
    }

    pub fn set_entry_kind(&mut self, kind: EntryKind) -> &mut Self {
        self.entry_kind = kind;
        self
    }

    pub fn set_budget(&mut self, budget: BudgetSpecV1) -> &mut Self {
        self.budget = budget;
        self
    }

    pub fn set_cwd(&mut self, cwd: &str) -> &mut Self {
        self.cwd = self.push_str(cwd);
        self
    }

    pub fn set_rootfs_path(&mut self, path: &str) -> &mut Self {
        let source = self.push_str(path);
        self.rootfs = RootFsSpecV1 {
            kind: RootFsKind::PATH,
            flags: 0,
            source,
        };
        self
    }

    pub fn set_sandbox_service(&mut self, kind: SandboxServiceKind) -> &mut Self {
        self.sandbox.service_kind = kind;
        self
    }

    pub fn set_integrity_policy(&mut self, policy: IntegrityPolicy) -> &mut Self {
        self.integrity_policy = policy;
        self
    }

    pub fn set_integrity_hash(&mut self, hash: &'a [u8]) -> &mut Self {
        self.integrity_hash = Some(hash);
        self
    }

    pub fn set_namespace_hint(&mut self, ns: NamespaceId) -> &mut Self {
        self.namespace_hint = ns;
        self
    }

    pub fn set_image(&mut self, kind: ImageKind, bytes: &'a [u8]) -> &mut Self {
        self.image = Some((bytes, kind));
        self
    }

    pub fn add_arg(&mut self, arg: &str) -> &mut Self {
        let s = self.push_str(arg);
        self.argv.push(s);
        self
    }

    pub fn add_env(&mut self, env: &str) -> &mut Self {
        let s = self.push_str(env);
        self.env.push(s);
        self
    }

    pub fn add_mount(&mut self, mount: MountSpecV1) -> &mut Self {
        self.mounts.push(mount);
        self
    }

    pub fn add_required_cap(&mut self, res_id: u32, rights: u32, domain: CapabilityDomain) {
        self.caps_required.push(CapSpecV1 {
            res_id,
            rights,
            domain,
            flags: 0,
            reserved: 0,
        });
    }

    pub fn add_optional_cap(&mut self, res_id: u32, rights: u32, domain: CapabilityDomain) {
        self.caps_optional.push(CapSpecV1 {
            res_id,
            rights,
            domain,
            flags: 0,
            reserved: 0,
        });
    }

    pub fn add_event_ring(&mut self, ring: EventRingSpecV1) -> &mut Self {
        self.event_rings.push(ring);
        self
    }

    pub fn build(mut self) -> Result<Vec<u8>, SpawnBuildError> {
        let argv_items = core::mem::take(&mut self.argv);
        let env_items = core::mem::take(&mut self.env);
        let mount_items = core::mem::take(&mut self.mounts);
        let cap_req_items = core::mem::take(&mut self.caps_required);
        let cap_opt_items = core::mem::take(&mut self.caps_optional);
        let ring_items = core::mem::take(&mut self.event_rings);

        let argv = self.append_slice(&argv_items)?;
        let env = self.append_slice(&env_items)?;
        let mounts = self.append_slice(&mount_items)?;
        let caps_required = self.append_slice(&cap_req_items)?;
        let caps_optional = self.append_slice(&cap_opt_items)?;
        let event_rings = self.append_slice(&ring_items)?;

        let image = if let Some((bytes, kind)) = self.image.take() {
            let data = self.append_bytes(bytes)?;
            ImageRefV1 {
                kind,
                flags: 0,
                data,
            }
        } else {
            ImageRefV1 {
                kind: ImageKind::KEX,
                flags: 0,
                data: AbiSlice::empty(),
            }
        };

        let hash_slice = if let Some(hash) = self.integrity_hash {
            self.append_bytes(hash)?
        } else {
            AbiSlice::empty()
        };

        let hash_alg = if hash_slice.len == 0 { 0 } else { 1 };
        let integrity = IntegritySpecV1 {
            policy: self.integrity_policy,
            hash_alg,
            flags: 0,
            hash: hash_slice,
        };

        let total_len = self.buf.len();
        if total_len > u32::MAX as usize {
            return Err(SpawnBuildError::TooLarge);
        }

        let req = SpawnRequestV1 {
            abi_version: SPAWN_REQUEST_ABI_V1,
            flags: self.flags,
            total_len: total_len as u32,
            reserved0: 0,
            runtime: self.runtime,
            image,
            argv,
            env,
            cwd: self.cwd,
            domain: DomainPolicyV1 {
                entry: EntryPolicyV1 {
                    kind: self.entry_kind,
                    flags: 0,
                },
                event_rings,
                flags: 0,
                reserved: 0,
            },
            caps: CapsPolicyV1 {
                flags: 0,
                required: caps_required,
                optional: caps_optional,
            },
            budget: self.budget,
            rootfs: self.rootfs,
            mounts,
            integrity,
            sandbox: self.sandbox,
            namespace_hint: self.namespace_hint,
            reserved1: 0,
        };

        unsafe {
            let ptr = self.buf.as_mut_ptr() as *mut SpawnRequestV1;
            core::ptr::write_unaligned(ptr, req);
        }
        Ok(self.buf)
    }

    fn push_str(&mut self, s: &str) -> AbiStr {
        let off = self.append_bytes_raw(s.as_bytes());
        AbiStr {
            off: off as u32,
            len: s.len() as u32,
        }
    }

    fn append_slice<T: Copy>(&mut self, items: &[T]) -> Result<AbiSlice<T>, SpawnBuildError> {
        if items.is_empty() {
            return Ok(AbiSlice::empty());
        }
        self.pad_to_align(8);
        let off = self.buf.len();
        let bytes =
            unsafe { core::slice::from_raw_parts(items.as_ptr() as *const u8, size_of_val(items)) };
        self.buf.extend_from_slice(bytes);
        Ok(AbiSlice::new(off as u32, items.len() as u32))
    }

    fn append_bytes(&mut self, bytes: &[u8]) -> Result<AbiSlice<u8>, SpawnBuildError> {
        if bytes.is_empty() {
            return Ok(AbiSlice::empty());
        }
        self.pad_to_align(8);
        let off = self.buf.len();
        self.buf.extend_from_slice(bytes);
        Ok(AbiSlice::new(off as u32, bytes.len() as u32))
    }

    fn append_bytes_raw(&mut self, bytes: &[u8]) -> usize {
        self.pad_to_align(8);
        let off = self.buf.len();
        self.buf.extend_from_slice(bytes);
        off
    }

    fn pad_to_align(&mut self, align: usize) {
        let aligned = align_up(self.buf.len(), align);
        if aligned > self.buf.len() {
            self.buf.resize(aligned, 0);
        }
    }
}

impl<'a> Default for SpawnRequestBuilder<'a> {
    fn default() -> Self {
        Self::new()
    }
}

pub struct SpawnRequestBuilderV2<'a> {
    buf: Vec<u8>,
    argv: Vec<AbiStr>,
    env: Vec<AbiStr>,
    mounts: Vec<MountSpecV2>,
    caps_required: Vec<CapSpecV1>,
    caps_optional: Vec<CapSpecV1>,
    event_rings: Vec<EventRingSpecV1>,
    image: Option<(&'a [u8], ImageKind, u32)>,
    integrity_hash: Option<&'a [u8]>,
    runtime: RuntimeId,
    entry_kind: EntryKind,
    cwd: AbiStr,
    budget: BudgetSpecV1,
    rootfs: RootFsSpecV2,
    sandbox: SandboxSpecV1,
    integrity_policy: IntegrityPolicy,
    namespace_hint: NamespaceId,
    flags: u32,
    ephemeral_private_file_consumer: Option<LinuxCompatEphemeralPrivateFileOwnedConsumerPermitV1>,
    ephemeral_private_file_consumer_invalid: bool,
}

impl<'a> SpawnRequestBuilderV2<'a> {
    pub fn new() -> Self {
        Self::new_strict()
    }

    pub fn new_strict() -> Self {
        let buf = alloc::vec![0; size_of::<SpawnRequestV2>()];
        Self {
            buf,
            argv: Vec::new(),
            env: Vec::new(),
            mounts: Vec::new(),
            caps_required: Vec::new(),
            caps_optional: Vec::new(),
            event_rings: Vec::new(),
            image: None,
            integrity_hash: None,
            runtime: RuntimeId::NATIVE,
            entry_kind: EntryKind::LIBOS,
            cwd: AbiStr::empty(),
            budget: BudgetSpecV1::default(),
            rootfs: RootFsSpecV2 {
                kind: RootFsKind::NONE,
                flags: 0,
                source: AbiStr::empty(),
                options: AbiStr::empty(),
            },
            sandbox: SandboxSpecV1 {
                flags: 0,
                service_kind: SandboxServiceKind::USER,
                reserved: 0,
            },
            integrity_policy: STRICT_DEFAULT_INTEGRITY_POLICY,
            namespace_hint: STRICT_DEFAULT_NAMESPACE_HINT,
            flags: 0,
            ephemeral_private_file_consumer: None,
            ephemeral_private_file_consumer_invalid: false,
        }
    }

    pub fn new_relaxed_dev() -> Self {
        let mut builder = Self::new_strict();
        builder.integrity_policy = RELAXED_DEV_DEFAULT_INTEGRITY_POLICY;
        builder.namespace_hint = RELAXED_DEV_DEFAULT_NAMESPACE_HINT;
        builder
    }

    pub fn set_runtime(&mut self, runtime: RuntimeId) -> &mut Self {
        self.runtime = runtime;
        self
    }

    pub fn set_entry_kind(&mut self, kind: EntryKind) -> &mut Self {
        self.entry_kind = kind;
        self
    }

    pub fn set_budget(&mut self, budget: BudgetSpecV1) -> &mut Self {
        self.budget = budget;
        self
    }

    pub fn set_cwd(&mut self, cwd: &str) -> &mut Self {
        self.cwd = self.push_str(cwd);
        self
    }

    pub fn set_rootfs_path(&mut self, path: &str, options: Option<&str>) -> &mut Self {
        self.set_rootfs_path_with_flags(path, options, 0)
    }

    pub fn set_rootfs_path_with_flags(
        &mut self,
        path: &str,
        options: Option<&str>,
        flags: u32,
    ) -> &mut Self {
        let source = self.push_str(path);
        let options = options
            .map(|s| self.push_str(s))
            .unwrap_or_else(AbiStr::empty);
        self.rootfs = RootFsSpecV2 {
            kind: RootFsKind::PATH,
            flags,
            source,
            options,
        };
        self
    }

    pub fn set_rootfs_none(&mut self) -> &mut Self {
        self.rootfs = RootFsSpecV2 {
            kind: RootFsKind::NONE,
            flags: 0,
            source: AbiStr::empty(),
            options: AbiStr::empty(),
        };
        self
    }

    pub fn set_sandbox_service(&mut self, kind: SandboxServiceKind) -> &mut Self {
        self.sandbox.service_kind = kind;
        self
    }

    pub fn set_integrity_policy(&mut self, policy: IntegrityPolicy) -> &mut Self {
        self.integrity_policy = policy;
        self
    }

    pub fn set_integrity_hash(&mut self, hash: &'a [u8]) -> &mut Self {
        self.integrity_hash = Some(hash);
        self
    }

    pub fn set_namespace_hint(&mut self, ns: NamespaceId) -> &mut Self {
        self.namespace_hint = ns;
        self
    }

    pub fn set_image(&mut self, kind: ImageKind, bytes: &'a [u8]) -> &mut Self {
        self.set_image_with_flags(kind, bytes, 0)
    }

    pub fn set_image_with_flags(
        &mut self,
        kind: ImageKind,
        bytes: &'a [u8],
        flags: u32,
    ) -> &mut Self {
        self.image = Some((bytes, kind, flags));
        self
    }

    pub fn add_arg(&mut self, arg: &str) -> &mut Self {
        let s = self.push_str(arg);
        self.argv.push(s);
        self
    }

    pub fn add_env(&mut self, env: &str) -> &mut Self {
        let s = self.push_str(env);
        self.env.push(s);
        self
    }

    pub fn add_mount(
        &mut self,
        kind: MountKind,
        flags: u32,
        source: &str,
        target: &str,
        fstype: &str,
        options: Option<&str>,
    ) -> &mut Self {
        let source = self.push_str(source);
        let target = self.push_str(target);
        let fstype = self.push_str(fstype);
        let options = options
            .map(|s| self.push_str(s))
            .unwrap_or_else(AbiStr::empty);
        self.mounts.push(MountSpecV2 {
            kind,
            flags,
            source,
            target,
            fstype,
            options,
        });
        self
    }

    pub fn add_required_cap(&mut self, res_id: u32, rights: u32, domain: CapabilityDomain) {
        self.caps_required.push(CapSpecV1 {
            res_id,
            rights,
            domain,
            flags: 0,
            reserved: 0,
        });
    }

    pub fn add_optional_cap(&mut self, res_id: u32, rights: u32, domain: CapabilityDomain) {
        self.caps_optional.push(CapSpecV1 {
            res_id,
            rights,
            domain,
            flags: 0,
            reserved: 0,
        });
    }

    pub fn add_event_ring(&mut self, ring: EventRingSpecV1) -> &mut Self {
        self.event_rings.push(ring);
        self
    }

    /// Test-only fixed-layout ingress used to exercise invalid/replacement permit cases.
    /// Production callers move an owned consumer-only permit instead.
    #[cfg(test)]
    pub fn set_ephemeral_private_file_consumer(
        &mut self,
        mut capability: LinuxCompatEphemeralPrivateFileConsumerPermitWireV1,
    ) -> &mut Self {
        self.ephemeral_private_file_consumer =
            LinuxCompatEphemeralPrivateFileOwnedConsumerPermitV1::take_from_wire(&mut capability)
                .ok();
        self.ephemeral_private_file_consumer_invalid =
            self.ephemeral_private_file_consumer.is_none();
        self
    }

    /// Moves an owned consumer-only permit into the builder. Owner root
    /// authority has no spawn serializer and cannot reach this boundary.
    pub fn set_owned_ephemeral_private_file_consumer(
        &mut self,
        capability: LinuxCompatEphemeralPrivateFileOwnedConsumerPermitV1,
    ) -> &mut Self {
        self.ephemeral_private_file_consumer_invalid = !capability.is_valid();
        self.ephemeral_private_file_consumer = if capability.is_valid() {
            Some(capability)
        } else {
            None
        };
        self
    }

    pub fn build(mut self) -> Result<Vec<u8>, SpawnBuildError> {
        if self.ephemeral_private_file_consumer_invalid {
            return Err(SpawnBuildError::Unavailable);
        }
        let argv_items = core::mem::take(&mut self.argv);
        let env_items = core::mem::take(&mut self.env);
        let mount_items = core::mem::take(&mut self.mounts);
        let cap_req_items = core::mem::take(&mut self.caps_required);
        let cap_opt_items = core::mem::take(&mut self.caps_optional);
        let ring_items = core::mem::take(&mut self.event_rings);

        let argv = self.append_slice(&argv_items)?;
        let env = self.append_slice(&env_items)?;
        let mounts = self.append_slice(&mount_items)?;
        let caps_required = self.append_slice(&cap_req_items)?;
        let caps_optional = self.append_slice(&cap_opt_items)?;
        let event_rings = self.append_slice(&ring_items)?;

        let image = if let Some((bytes, kind, flags)) = self.image.take() {
            let data = self.append_bytes(bytes)?;
            ImageRefV1 { kind, flags, data }
        } else {
            ImageRefV1 {
                kind: ImageKind::KEX,
                flags: 0,
                data: AbiSlice::empty(),
            }
        };

        let hash_slice = if let Some(hash) = self.integrity_hash {
            self.append_bytes(hash)?
        } else {
            AbiSlice::empty()
        };

        let hash_alg = if hash_slice.len == 0 { 0 } else { 1 };
        let integrity = IntegritySpecV1 {
            policy: self.integrity_policy,
            hash_alg,
            flags: 0,
            hash: hash_slice,
        };

        let ephemeral_private_file_consumer_trailer =
            if let Some(capability) = self.ephemeral_private_file_consumer.take() {
                Some(self.append_ephemeral_private_file_consumer(capability)?)
            } else {
                None
            };
        if ephemeral_private_file_consumer_trailer.is_some() {
            self.flags |= SPAWN_REQUEST_FLAG_EPHEMERAL_PRIVATE_FILE_CONSUMER_V1;
        }

        let total_len = self.buf.len();
        if total_len > u32::MAX as usize {
            if let Some(start) = ephemeral_private_file_consumer_trailer {
                volatile_zeroize_bytes(&mut self.buf[start..]);
            }
            return Err(SpawnBuildError::TooLarge);
        }

        let req = SpawnRequestV2 {
            abi_version: SPAWN_REQUEST_ABI_V2,
            flags: self.flags,
            total_len: total_len as u32,
            reserved0: 0,
            runtime: self.runtime,
            image,
            argv,
            env,
            cwd: self.cwd,
            domain: DomainPolicyV1 {
                entry: EntryPolicyV1 {
                    kind: self.entry_kind,
                    flags: 0,
                },
                event_rings,
                flags: 0,
                reserved: 0,
            },
            caps: CapsPolicyV1 {
                flags: 0,
                required: caps_required,
                optional: caps_optional,
            },
            budget: self.budget,
            rootfs: self.rootfs,
            mounts,
            integrity,
            sandbox: self.sandbox,
            namespace_hint: self.namespace_hint,
            reserved1: 0,
        };

        unsafe {
            let ptr = self.buf.as_mut_ptr() as *mut SpawnRequestV2;
            core::ptr::write_unaligned(ptr, req);
        }
        Ok(self.buf)
    }

    fn push_str(&mut self, s: &str) -> AbiStr {
        if s.is_empty() {
            return AbiStr::empty();
        }
        let bytes = s.as_bytes();
        let off = self.append_bytes_raw(bytes) as u32;
        AbiStr {
            off,
            len: bytes.len() as u32,
        }
    }

    fn append_slice<T: Copy>(&mut self, items: &[T]) -> Result<AbiSlice<T>, SpawnBuildError> {
        if items.is_empty() {
            return Ok(AbiSlice::empty());
        }
        let total = size_of_val(items);
        let align = align_of::<T>();
        let pad = align_up(self.buf.len(), align) - self.buf.len();
        if self.buf.len() + pad + total > u32::MAX as usize {
            return Err(SpawnBuildError::TooLarge);
        }
        self.buf.extend(core::iter::repeat_n(0, pad));
        let off = self.buf.len();
        let raw = unsafe { core::slice::from_raw_parts(items.as_ptr() as *const u8, total) };
        self.buf.extend_from_slice(raw);
        Ok(AbiSlice::new(off as u32, items.len() as u32))
    }

    fn append_ephemeral_private_file_consumer(
        &mut self,
        capability: LinuxCompatEphemeralPrivateFileOwnedConsumerPermitV1,
    ) -> Result<usize, SpawnBuildError> {
        let align = align_of::<LinuxCompatEphemeralPrivateFileConsumerPermitWireV1>();
        let pad = align_up(self.buf.len(), align) - self.buf.len();
        let total = size_of::<LinuxCompatEphemeralPrivateFileConsumerPermitWireV1>();
        let start = self
            .buf
            .len()
            .checked_add(pad)
            .ok_or(SpawnBuildError::TooLarge)?;
        let end = start.checked_add(total).ok_or(SpawnBuildError::TooLarge)?;
        if end > u32::MAX as usize {
            return Err(SpawnBuildError::TooLarge);
        }
        self.buf.resize(start, 0);
        self.buf.resize(end, 0);
        if capability
            .serialize_once()
            .write_wire_bytes_once(&mut self.buf[start..end])
            .is_err()
        {
            volatile_zeroize_bytes(&mut self.buf[start..end]);
            self.buf.truncate(start);
            return Err(SpawnBuildError::Unavailable);
        }
        Ok(start)
    }

    fn append_bytes(&mut self, bytes: &[u8]) -> Result<AbiSlice<u8>, SpawnBuildError> {
        if bytes.is_empty() {
            return Ok(AbiSlice::empty());
        }
        let off = self.append_bytes_raw(bytes);
        Ok(AbiSlice::new(off as u32, bytes.len() as u32))
    }

    fn append_bytes_raw(&mut self, bytes: &[u8]) -> usize {
        let align = align_of::<u64>();
        let pad = align_up(self.buf.len(), align) - self.buf.len();
        self.buf.extend(core::iter::repeat_n(0, pad));
        let off = self.buf.len();
        self.buf.extend_from_slice(bytes);
        off
    }
}

fn volatile_zeroize_bytes(bytes: &mut [u8]) {
    for byte in bytes {
        unsafe { core::ptr::write_volatile(byte, 0) };
    }
    core::sync::atomic::compiler_fence(core::sync::atomic::Ordering::SeqCst);
}

impl<'a> Default for SpawnRequestBuilderV2<'a> {
    fn default() -> Self {
        Self::new()
    }
}

pub struct SpawnRequestBuilderV3<'a> {
    buf: Vec<u8>,
    argv: Vec<AbiStr>,
    env: Vec<AbiStr>,
    mounts: Vec<MountSpecV2>,
    caps_required: Vec<CapSpecV1>,
    caps_optional: Vec<CapSpecV1>,
    event_rings: Vec<EventRingSpecV1>,
    dbus_allow_services: Vec<AbiStr>,
    dbus_deny_services: Vec<AbiStr>,
    portal_allowed_interfaces: Vec<AbiStr>,
    image: Option<(&'a [u8], ImageKind)>,
    image_flags: u32,
    integrity_hash: Option<&'a [u8]>,
    runtime: RuntimeId,
    entry_kind: EntryKind,
    cwd: AbiStr,
    budget: BudgetSpecV1,
    rootfs: RootFsSpecV2,
    sandbox: SandboxSpecV1,
    integrity_policy: IntegrityPolicy,
    namespace_hint: NamespaceId,
    runtime_profile: AppRuntimeProfile,
    wayland: WaylandSessionSpec,
    dbus: DbusPolicySpec,
    portal: PortalPolicySpec,
    ime: ImePolicySpec,
    package_ref: AppPackageRef,
    flags: u32,
}

impl<'a> SpawnRequestBuilderV3<'a> {
    pub fn new() -> Self {
        Self::new_strict()
    }

    pub fn new_strict() -> Self {
        let buf = alloc::vec![0; size_of::<SpawnRequestV3>()];
        Self {
            buf,
            argv: Vec::new(),
            env: Vec::new(),
            mounts: Vec::new(),
            caps_required: Vec::new(),
            caps_optional: Vec::new(),
            event_rings: Vec::new(),
            dbus_allow_services: Vec::new(),
            dbus_deny_services: Vec::new(),
            portal_allowed_interfaces: Vec::new(),
            image: None,
            image_flags: 0,
            integrity_hash: None,
            runtime: RuntimeId::NATIVE,
            entry_kind: EntryKind::LIBOS,
            cwd: AbiStr::empty(),
            budget: BudgetSpecV1::default(),
            rootfs: RootFsSpecV2 {
                kind: RootFsKind::NONE,
                flags: 0,
                source: AbiStr::empty(),
                options: AbiStr::empty(),
            },
            sandbox: SandboxSpecV1 {
                flags: 0,
                service_kind: SandboxServiceKind::USER,
                reserved: 0,
            },
            integrity_policy: STRICT_DEFAULT_INTEGRITY_POLICY,
            namespace_hint: STRICT_DEFAULT_NAMESPACE_HINT,
            runtime_profile: AppRuntimeProfile::NONE,
            wayland: WaylandSessionSpec::default(),
            dbus: DbusPolicySpec::default(),
            portal: PortalPolicySpec::default(),
            ime: ImePolicySpec::default(),
            package_ref: AppPackageRef {
                store_kind: APP_PACKAGE_STORE_NONE,
                flags: 0,
                app_id: AbiStr::empty(),
                ref_name: AbiStr::empty(),
            },
            flags: 0,
        }
    }

    pub fn new_relaxed_dev() -> Self {
        let mut builder = Self::new_strict();
        builder.integrity_policy = RELAXED_DEV_DEFAULT_INTEGRITY_POLICY;
        builder.namespace_hint = RELAXED_DEV_DEFAULT_NAMESPACE_HINT;
        builder
    }

    pub fn set_runtime(&mut self, runtime: RuntimeId) -> &mut Self {
        self.runtime = runtime;
        self
    }

    pub fn set_entry_kind(&mut self, kind: EntryKind) -> &mut Self {
        self.entry_kind = kind;
        self
    }

    pub fn set_budget(&mut self, budget: BudgetSpecV1) -> &mut Self {
        self.budget = budget;
        self
    }

    pub fn set_cwd(&mut self, cwd: &str) -> &mut Self {
        self.cwd = self.push_str(cwd);
        self
    }

    pub fn set_rootfs_path(&mut self, path: &str, options: Option<&str>) -> &mut Self {
        self.set_rootfs_path_with_flags(path, options, 0)
    }

    pub fn set_rootfs_path_with_flags(
        &mut self,
        path: &str,
        options: Option<&str>,
        flags: u32,
    ) -> &mut Self {
        let source = self.push_str(path);
        let options = options
            .map(|s| self.push_str(s))
            .unwrap_or_else(AbiStr::empty);
        self.rootfs = RootFsSpecV2 {
            kind: RootFsKind::PATH,
            flags,
            source,
            options,
        };
        self
    }

    pub fn set_rootfs_none(&mut self) -> &mut Self {
        self.rootfs = RootFsSpecV2 {
            kind: RootFsKind::NONE,
            flags: 0,
            source: AbiStr::empty(),
            options: AbiStr::empty(),
        };
        self
    }

    pub fn set_sandbox_service(&mut self, kind: SandboxServiceKind) -> &mut Self {
        self.sandbox.service_kind = kind;
        self
    }

    pub fn set_integrity_policy(&mut self, policy: IntegrityPolicy) -> &mut Self {
        self.integrity_policy = policy;
        self
    }

    pub fn set_integrity_hash(&mut self, hash: &'a [u8]) -> &mut Self {
        self.integrity_hash = Some(hash);
        self
    }

    pub fn set_namespace_hint(&mut self, ns: NamespaceId) -> &mut Self {
        self.namespace_hint = ns;
        self
    }

    pub fn set_image(&mut self, kind: ImageKind, bytes: &'a [u8]) -> &mut Self {
        self.set_image_with_flags(kind, bytes, 0)
    }

    pub fn set_runtime_profile(&mut self, profile: AppRuntimeProfile) -> &mut Self {
        self.runtime_profile = profile;
        self
    }

    pub fn set_image_with_flags(
        &mut self,
        kind: ImageKind,
        bytes: &'a [u8],
        image_flags: u32,
    ) -> &mut Self {
        self.image = Some((bytes, kind));
        self.image_flags = image_flags;
        self
    }

    pub fn set_wayland_session(
        &mut self,
        socket_name: Option<&str>,
        app_id: Option<&str>,
        flags: u32,
    ) -> &mut Self {
        self.set_wayland_session_with_ext(socket_name, app_id, flags, 0)
    }

    pub fn set_wayland_session_with_ext(
        &mut self,
        socket_name: Option<&str>,
        app_id: Option<&str>,
        flags: u32,
        wayland_reserved0: u32,
    ) -> &mut Self {
        self.wayland = WaylandSessionSpec {
            flags,
            socket_name: socket_name
                .map(|s| self.push_str(s))
                .unwrap_or_else(AbiStr::empty),
            app_id: app_id
                .map(|s| self.push_str(s))
                .unwrap_or_else(AbiStr::empty),
            reserved0: wayland_reserved0,
        };
        self
    }

    pub fn set_dbus_flags(&mut self, flags: u32) -> &mut Self {
        self.dbus.flags = flags;
        self
    }

    pub fn add_dbus_allow_service(&mut self, service: &str) -> &mut Self {
        let s = self.push_str(service);
        self.dbus_allow_services.push(s);
        self
    }

    pub fn add_dbus_deny_service(&mut self, service: &str) -> &mut Self {
        let s = self.push_str(service);
        self.dbus_deny_services.push(s);
        self
    }

    pub fn set_portal_flags(&mut self, flags: u32) -> &mut Self {
        self.portal.flags = flags;
        self
    }

    pub fn add_portal_allowed_interface(&mut self, interface: &str) -> &mut Self {
        let s = self.push_str(interface);
        self.portal_allowed_interfaces.push(s);
        self
    }

    pub fn set_ime_method(&mut self, method: Option<&str>, flags: u32) -> &mut Self {
        self.ime = ImePolicySpec {
            flags,
            method: method
                .map(|s| self.push_str(s))
                .unwrap_or_else(AbiStr::empty),
            reserved0: 0,
        };
        self
    }

    pub fn set_package_none(&mut self) -> &mut Self {
        self.package_ref = AppPackageRef {
            store_kind: APP_PACKAGE_STORE_NONE,
            flags: 0,
            app_id: AbiStr::empty(),
            ref_name: AbiStr::empty(),
        };
        self
    }

    pub fn set_package_nix(&mut self, app_id: &str, ref_name: Option<&str>) -> &mut Self {
        self.package_ref = AppPackageRef {
            store_kind: APP_PACKAGE_STORE_NIX,
            flags: 0,
            app_id: self.push_str(app_id),
            ref_name: ref_name
                .map(|s| self.push_str(s))
                .unwrap_or_else(AbiStr::empty),
        };
        self
    }

    pub fn add_arg(&mut self, arg: &str) -> &mut Self {
        let s = self.push_str(arg);
        self.argv.push(s);
        self
    }

    pub fn add_env(&mut self, env: &str) -> &mut Self {
        let s = self.push_str(env);
        self.env.push(s);
        self
    }

    pub fn add_mount(
        &mut self,
        kind: MountKind,
        flags: u32,
        source: &str,
        target: &str,
        fstype: &str,
        options: Option<&str>,
    ) -> &mut Self {
        let source = self.push_str(source);
        let target = self.push_str(target);
        let fstype = self.push_str(fstype);
        let options = options
            .map(|s| self.push_str(s))
            .unwrap_or_else(AbiStr::empty);
        self.mounts.push(MountSpecV2 {
            kind,
            flags,
            source,
            target,
            fstype,
            options,
        });
        self
    }

    pub fn add_required_cap(&mut self, res_id: u32, rights: u32, domain: CapabilityDomain) {
        self.caps_required.push(CapSpecV1 {
            res_id,
            rights,
            domain,
            flags: 0,
            reserved: 0,
        });
    }

    pub fn add_optional_cap(&mut self, res_id: u32, rights: u32, domain: CapabilityDomain) {
        self.caps_optional.push(CapSpecV1 {
            res_id,
            rights,
            domain,
            flags: 0,
            reserved: 0,
        });
    }

    /// Experimental: one page of the Wayland channel this request hands to
    /// the creator (`WAYLAND_SESSION_FLAG_CHANNEL_V1`). Not a manifest
    /// capability of the image.
    pub fn add_wayland_channel_page(&mut self, res_id: u32, rights: u32) {
        self.caps_optional.push(CapSpecV1 {
            res_id,
            rights,
            domain: CapabilityDomain::GENERIC,
            flags: abi::spawn::CAP_SPEC_FLAG_WAYLAND_CHANNEL_PAGE_V1,
            reserved: 0,
        });
    }

    pub fn add_event_ring(&mut self, ring: EventRingSpecV1) -> &mut Self {
        self.event_rings.push(ring);
        self
    }

    pub fn build(mut self) -> Result<Vec<u8>, SpawnBuildError> {
        let argv_items = core::mem::take(&mut self.argv);
        let env_items = core::mem::take(&mut self.env);
        let mount_items = core::mem::take(&mut self.mounts);
        let cap_req_items = core::mem::take(&mut self.caps_required);
        let cap_opt_items = core::mem::take(&mut self.caps_optional);
        let ring_items = core::mem::take(&mut self.event_rings);
        let dbus_allow_items = core::mem::take(&mut self.dbus_allow_services);
        let dbus_deny_items = core::mem::take(&mut self.dbus_deny_services);
        let portal_allow_items = core::mem::take(&mut self.portal_allowed_interfaces);

        let argv = self.append_slice(&argv_items)?;
        let env = self.append_slice(&env_items)?;
        let mounts = self.append_slice(&mount_items)?;
        let caps_required = self.append_slice(&cap_req_items)?;
        let caps_optional = self.append_slice(&cap_opt_items)?;
        let event_rings = self.append_slice(&ring_items)?;
        let dbus_allow_services = self.append_slice(&dbus_allow_items)?;
        let dbus_deny_services = self.append_slice(&dbus_deny_items)?;
        let portal_allowed_interfaces = self.append_slice(&portal_allow_items)?;

        self.dbus.allow_services = dbus_allow_services;
        self.dbus.deny_services = dbus_deny_services;
        self.portal.allowed_interfaces = portal_allowed_interfaces;

        let image = if let Some((bytes, kind)) = self.image.take() {
            let data = self.append_bytes(bytes)?;
            ImageRefV1 {
                kind,
                flags: self.image_flags,
                data,
            }
        } else {
            ImageRefV1 {
                kind: ImageKind::KEX,
                flags: 0,
                data: AbiSlice::empty(),
            }
        };

        let hash_slice = if let Some(hash) = self.integrity_hash {
            self.append_bytes(hash)?
        } else {
            AbiSlice::empty()
        };

        let hash_alg = if hash_slice.len == 0 { 0 } else { 1 };
        let integrity = IntegritySpecV1 {
            policy: self.integrity_policy,
            hash_alg,
            flags: 0,
            hash: hash_slice,
        };

        let total_len = self.buf.len();
        if total_len > u32::MAX as usize {
            return Err(SpawnBuildError::TooLarge);
        }

        let req = SpawnRequestV3 {
            abi_version: SPAWN_REQUEST_ABI_V3,
            flags: self.flags,
            total_len: total_len as u32,
            reserved0: 0,
            runtime: self.runtime,
            image,
            argv,
            env,
            cwd: self.cwd,
            domain: DomainPolicyV1 {
                entry: EntryPolicyV1 {
                    kind: self.entry_kind,
                    flags: 0,
                },
                event_rings,
                flags: 0,
                reserved: 0,
            },
            caps: CapsPolicyV1 {
                flags: 0,
                required: caps_required,
                optional: caps_optional,
            },
            budget: self.budget,
            rootfs: self.rootfs,
            mounts,
            integrity,
            sandbox: self.sandbox,
            namespace_hint: self.namespace_hint,
            reserved1: 0,
            runtime_profile: self.runtime_profile,
            wayland: self.wayland,
            dbus: self.dbus,
            portal: self.portal,
            ime: self.ime,
            package_ref: self.package_ref,
        };

        unsafe {
            let ptr = self.buf.as_mut_ptr() as *mut SpawnRequestV3;
            core::ptr::write_unaligned(ptr, req);
        }
        Ok(self.buf)
    }

    fn push_str(&mut self, s: &str) -> AbiStr {
        if s.is_empty() {
            return AbiStr::empty();
        }
        let bytes = s.as_bytes();
        let off = self.append_bytes_raw(bytes) as u32;
        AbiStr {
            off,
            len: bytes.len() as u32,
        }
    }

    fn append_slice<T: Copy>(&mut self, items: &[T]) -> Result<AbiSlice<T>, SpawnBuildError> {
        if items.is_empty() {
            return Ok(AbiSlice::empty());
        }
        let total = size_of_val(items);
        let align = align_of::<T>();
        let pad = align_up(self.buf.len(), align) - self.buf.len();
        if self.buf.len() + pad + total > u32::MAX as usize {
            return Err(SpawnBuildError::TooLarge);
        }
        self.buf.extend(core::iter::repeat_n(0, pad));
        let off = self.buf.len();
        let raw = unsafe { core::slice::from_raw_parts(items.as_ptr() as *const u8, total) };
        self.buf.extend_from_slice(raw);
        Ok(AbiSlice::new(off as u32, items.len() as u32))
    }

    fn append_bytes(&mut self, bytes: &[u8]) -> Result<AbiSlice<u8>, SpawnBuildError> {
        if bytes.is_empty() {
            return Ok(AbiSlice::empty());
        }
        let off = self.append_bytes_raw(bytes);
        Ok(AbiSlice::new(off as u32, bytes.len() as u32))
    }

    fn append_bytes_raw(&mut self, bytes: &[u8]) -> usize {
        let align = align_of::<u64>();
        let pad = align_up(self.buf.len(), align) - self.buf.len();
        self.buf.extend(core::iter::repeat_n(0, pad));
        let off = self.buf.len();
        self.buf.extend_from_slice(bytes);
        off
    }
}

impl<'a> Default for SpawnRequestBuilderV3<'a> {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sealed_kernel_oci_source_flag_is_v3_only_and_oci_only() {
        let digest = [0x42; 32];
        let mut v3 = SpawnRequestBuilderV3::new();
        v3.set_image_with_flags(
            ImageKind::OCI,
            b"opaque-source-envelope",
            abi::spawn::IMAGE_REF_FLAG_SEALED_KERNEL_OCI_V1,
        )
        .set_integrity_hash(&digest);
        let payload = v3.build().unwrap();
        let request = abi::spawn::validate_spawn_request_v3(&payload).unwrap();
        assert_eq!(
            request.header.image.flags,
            abi::spawn::IMAGE_REF_FLAG_SEALED_KERNEL_OCI_V1
        );
        for kind in [ImageKind::KEX, ImageKind::ELF, ImageKind::PE] {
            let mut builder = SpawnRequestBuilderV3::new();
            builder
                .set_image_with_flags(
                    kind,
                    b"opaque",
                    abi::spawn::IMAGE_REF_FLAG_SEALED_KERNEL_OCI_V1,
                )
                .set_integrity_hash(&digest);
            assert!(matches!(
                abi::spawn::validate_spawn_request_v3(&builder.build().unwrap()),
                Err(abi::spawn::SpawnValidateError::BadImage)
            ));
        }
        let mut v2 = SpawnRequestBuilderV2::new();
        v2.set_image_with_flags(
            ImageKind::OCI,
            b"opaque",
            abi::spawn::IMAGE_REF_FLAG_SEALED_KERNEL_OCI_V1,
        )
        .set_integrity_hash(&digest);
        assert!(matches!(
            abi::spawn::validate_spawn_request_v2(&v2.build().unwrap()),
            Err(abi::spawn::SpawnValidateError::BadFlags)
        ));
    }

    #[test]
    fn sealed_kernel_oci_source_tag_cannot_mix_path_flag_or_unknown_flags() {
        for flags in [
            abi::spawn::IMAGE_REF_FLAG_SEALED_KERNEL_OCI_V1 | abi::spawn::IMAGE_REF_FLAG_PATH_REF,
            abi::spawn::IMAGE_REF_FLAG_SEALED_KERNEL_OCI_V1 | (1 << 31),
        ] {
            let mut builder = SpawnRequestBuilderV3::new();
            builder
                .set_image_with_flags(ImageKind::OCI, b"opaque", flags)
                .set_integrity_hash(&[1; 32]);
            assert!(abi::spawn::validate_spawn_request_v3(&builder.build().unwrap()).is_err());
        }
    }

    #[test]
    fn sealed_kernel_oci_selection_resets_to_unchanged_shared_path_wire() {
        let mut builder = SpawnRequestBuilderV3::new();
        builder
            .set_image_with_flags(
                ImageKind::OCI,
                b"opaque",
                abi::spawn::IMAGE_REF_FLAG_SEALED_KERNEL_OCI_V1,
            )
            .set_image(ImageKind::OCI, b"/user/old-shared.bundle")
            .set_integrity_hash(&[1; 32]);
        let payload = builder.build().unwrap();
        let request = abi::spawn::validate_spawn_request_v3(&payload).unwrap();
        assert_eq!(request.header.image.flags, 0);
        assert_eq!(request.image_bytes(), b"/user/old-shared.bundle");
    }

    fn read_header<T: Copy>(bytes: &[u8]) -> T {
        assert!(bytes.len() >= size_of::<T>());
        unsafe { core::ptr::read_unaligned(bytes.as_ptr() as *const T) }
    }

    #[test]
    fn spawn_request_builder_v1_defaults_to_strict_posture() {
        let payload = SpawnRequestBuilder::new().build().expect("build");
        let header = read_header::<SpawnRequestV1>(payload.as_slice());
        assert_eq!(header.integrity.policy, IntegrityPolicy::REQUIRE_HASH);
        assert!(header.namespace_hint.is_unbound());
    }

    #[test]
    fn spawn_request_builder_v2_defaults_to_strict_posture() {
        let payload = SpawnRequestBuilderV2::new().build().expect("build");
        let header = read_header::<SpawnRequestV2>(payload.as_slice());
        assert_eq!(header.integrity.policy, IntegrityPolicy::REQUIRE_HASH);
        assert!(header.namespace_hint.is_unbound());
    }

    #[test]
    fn spawn_request_builder_v2_can_emit_path_ref_image() {
        let digest = [0x42u8; 32];
        let mut builder = SpawnRequestBuilderV2::new();
        builder
            .set_runtime(RuntimeId::LINUX)
            .set_entry_kind(EntryKind::NATIVE)
            .set_integrity_policy(IntegrityPolicy::REQUIRE_HASH)
            .set_integrity_hash(&digest)
            .set_image_with_flags(
                ImageKind::ELF,
                b"/opt/kagiroi/codex/aarch64-unknown-linux-musl/bin/codex",
                abi::spawn::IMAGE_REF_FLAG_PATH_REF,
            );
        let payload = builder.build().expect("build");
        let header = read_header::<SpawnRequestV2>(payload.as_slice());
        assert_eq!(header.image.kind, ImageKind::ELF);
        assert_eq!(header.image.flags, abi::spawn::IMAGE_REF_FLAG_PATH_REF);
        assert!(abi::spawn::validate_spawn_request_v2(payload.as_slice()).is_ok());
    }

    #[test]
    fn spawn_request_builder_v2_overwrites_linear_consumer_authority() {
        let first =
            LinuxCompatEphemeralPrivateFileConsumerPermitWireV1::new(11, 1, [0x21; 32], [0x31; 32]);
        let second =
            LinuxCompatEphemeralPrivateFileConsumerPermitWireV1::new(12, 2, [0x32; 32], [0x42; 32]);
        let expected = LinuxCompatEphemeralPrivateFileOwnedConsumerPermitV1::new(
            12, 2, [0x32; 32], [0x42; 32],
        )
        .expect("expected permit");
        let mut builder = SpawnRequestBuilderV2::new();
        builder
            .set_sandbox_service(SandboxServiceKind::NETWORK)
            .set_ephemeral_private_file_consumer(first)
            .set_ephemeral_private_file_consumer(second);
        let mut payload = builder.build().expect("spawn payload");

        assert!(!payload.windows(32).any(|window| window == [0x31; 32]));
        let parsed = abi::spawn::validate_spawn_request_v2_owned(payload.as_mut_slice())
            .expect("valid authority trailer");
        let parsed_authority = parsed
            .take_owned_ephemeral_private_file_consumer()
            .expect("owned authority");
        assert!(parsed_authority.same_permit(&expected));
        assert!(
            parsed
                .take_owned_ephemeral_private_file_consumer()
                .is_none()
        );
    }

    #[test]
    fn spawn_request_builder_v2_moves_owned_consumer_authority_once() {
        let permit = LinuxCompatEphemeralPrivateFileOwnedConsumerPermitV1::new(
            12, 2, [0x32; 32], [0x42; 32],
        )
        .expect("valid consumer permit");
        let expected = LinuxCompatEphemeralPrivateFileOwnedConsumerPermitV1::new(
            12, 2, [0x32; 32], [0x42; 32],
        )
        .expect("expected consumer permit");
        let mut builder = SpawnRequestBuilderV2::new();
        builder
            .set_sandbox_service(SandboxServiceKind::NETWORK)
            .set_owned_ephemeral_private_file_consumer(permit);
        let mut payload = builder.build().expect("spawn payload");
        let parsed = abi::spawn::validate_spawn_request_v2_owned(payload.as_mut_slice())
            .expect("valid owned authority trailer");
        assert!(
            parsed
                .take_owned_ephemeral_private_file_consumer()
                .expect("one owned consumer")
                .same_permit(&expected)
        );
        assert!(
            parsed
                .take_owned_ephemeral_private_file_consumer()
                .is_none()
        );
    }

    #[test]
    fn spawn_request_builder_v2_rejects_invalid_consumer_authority() {
        let prior =
            LinuxCompatEphemeralPrivateFileConsumerPermitWireV1::new(7, 1, [0x21; 32], [0x31; 32]);
        let invalid =
            LinuxCompatEphemeralPrivateFileConsumerPermitWireV1::new(0, 1, [0x32; 32], [0x42; 32]);
        let mut builder = SpawnRequestBuilderV2::new();
        builder
            .set_ephemeral_private_file_consumer(prior)
            .set_ephemeral_private_file_consumer(invalid);
        assert_eq!(builder.build(), Err(SpawnBuildError::Unavailable));
    }

    #[test]
    fn spawn_request_builder_v3_defaults_to_strict_posture() {
        let payload = SpawnRequestBuilderV3::new().build().expect("build");
        let header = read_header::<SpawnRequestV3>(payload.as_slice());
        assert_eq!(header.integrity.policy, IntegrityPolicy::REQUIRE_HASH);
        assert!(header.namespace_hint.is_unbound());
    }

    #[test]
    fn spawn_request_builder_relaxed_dev_defaults_remain_available() {
        let payload = SpawnRequestBuilderV3::new_relaxed_dev()
            .build()
            .expect("build");
        let header = read_header::<SpawnRequestV3>(payload.as_slice());
        assert_eq!(header.integrity.policy, IntegrityPolicy::ALLOW_UNSIGNED);
        assert_eq!(header.namespace_hint, NamespaceId::root());
    }
}
