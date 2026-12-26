//! Non-Copy admissions remain purpose bound; no ordinary V2 posture is widened.
use super::{InitialImageEndpointRequestContextV1, SpawnStdoutSinkBinding, gio_probe};

pub(super) enum Admission {
    Gio(gio_probe::Admission),
    #[cfg(feature = "gtk-cold-search119")]
    Cold {
        v2_digest: [u8; 32],
        trace_pair: libos_common::gtk_cold_capture::TracePair,
    },
}
impl Admission {
    /// The result distinguishes GIO's load witness from the GTK stdout permit.
    pub(super) fn consume(self, req: &abi::spawn::SpawnRequestRefV2<'_>) -> Result<bool, ()> {
        match self {
            Self::Gio(v) => v.consume(req).map(|()| true),
            #[cfg(feature = "gtk-cold-search119")]
            Self::Cold { v2_digest, .. } => {
                (libos_common::gio_probe::digest(req.validated_payload()) == v2_digest)
                    .then_some(false)
                    .ok_or(())
            }
        }
    }
    #[cfg(feature = "gtk-cold-search119")]
    pub(super) fn cold_pair(&self) -> Option<libos_common::gtk_cold_capture::TracePair> {
        match self {
            Self::Cold { trace_pair, .. } => Some(*trace_pair),
            Self::Gio(_) => None,
        }
    }
}

pub(super) fn cold(
    context: &InitialImageEndpointRequestContextV1<'_>,
    owner: u32,
    sink: Option<SpawnStdoutSinkBinding>,
) -> Result<Option<(Admission, alloc::vec::Vec<u8>)>, ()> {
    #[cfg(feature = "gtk-cold-search119")]
    {
        let req = abi::spawn::validate_spawn_request_v3(context.original_validated_payload)
            .map_err(|_| ())?;
        if !req
            .env()
            .any(|e| req.str_slice(e).starts_with("KAGIROI_GTK_COLD_SEARCH_RUN="))
        {
            return Ok(None);
        }
        return admit(context, owner, sink, || {
            ioos::oci::gtk_cold_search119::prepare_admission(
                ioos::elf::read_kernel_rootfs_only_file,
                context.original_validated_payload,
            )
        })
        .map(Some);
    }
    #[cfg(not(feature = "gtk-cold-search119"))]
    {
        let _ = (context, owner, sink);
        Ok(None)
    }
}

#[cfg(feature = "gtk-cold-search119")]
fn admit(
    context: &InitialImageEndpointRequestContextV1<'_>,
    owner: u32,
    sink: Option<SpawnStdoutSinkBinding>,
    prepare: impl FnOnce() -> Option<ioos::oci::gtk_cold_search119::Recipe>,
) -> Result<(Admission, alloc::vec::Vec<u8>), ()> {
    validate_ingress(context, owner, sink)?;
    let recipe = prepare().ok_or(())?;
    // Includes padding, references, exact environment and the sealed OCI source.
    // The private factory is the sole production provider of both payloads.
    if context.original_validated_payload != recipe.v3 {
        return Err(());
    }
    Ok((
        Admission::Cold {
            v2_digest: libos_common::gio_probe::digest(&recipe.v2),
            trace_pair: libos_common::gtk_cold_capture::TracePair::new(context.trace_id)
                .ok_or(())?,
        },
        recipe.v2,
    ))
}

#[cfg(feature = "gtk-cold-search119")]
fn validate_ingress(
    context: &InitialImageEndpointRequestContextV1<'_>,
    owner: u32,
    sink: Option<SpawnStdoutSinkBinding>,
) -> Result<(), ()> {
    let sink = sink.ok_or(())?;
    if context.original_spawn_abi_version != 3
        || context.endpoint.request_sequence == 0
        || abi::proc::validate_spawn_endpoint_lease_v1(
            &context.endpoint.endpoint_lease,
            libos_common::spawn_policy::ORCHESTRATOROS_PID,
        )
        .is_err()
        || owner != abi::spawn::SPAWN_RING_OWNER_DISPLAYOS
        || !abi::spawn::spawn_trace_requires_stdout_sink_binding(context.trace_id)
        || sink.trace_id != context.trace_id
        || sink.control_seq == 0
        || !sink.capability.is_structurally_valid_strict()
        || sink.capability.owner_pid != libos_common::spawn_policy::DISPLAYOS_PID
    {
        return Err(());
    }
    Ok(())
}
