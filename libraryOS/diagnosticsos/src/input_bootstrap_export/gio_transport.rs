//! Dedicated relay: peer credit follows actual KLog host ACK consumption.
use super::*;
use libos_common::gio_probe_transport as t;
pub(super) struct GioPort {
    peer_base: usize,
    host_command: u64,
    peer_command: u64,
    peer_record: u64,
    frame_published: bool,
    pending_peer: Option<u64>,
    scope: Option<[u8; 32]>,
}
impl GioPort {
    pub(super) fn new() -> Self {
        Self {
            peer_base: target::BASE,
            host_command: 0,
            peer_command: 0,
            peer_record: 0,
            frame_published: false,
            pending_peer: None,
            scope: None,
        }
    }
}

fn validate_command(
    packet: &t::Packet,
    grant: &Grant,
    scope: Option<[u8; 32]>,
) -> Result<(), &'static str> {
    if !packet.valid()
        || packet.export_generation != grant.export_generation
        || packet.export_identity != grant.export_identity_digest.0
    {
        return Err("gio_diag_command_export_invalid");
    }
    match packet.kind {
        t::SEED if scope.is_none() && packet.sequence == 1 => Ok(()),
        t::SNAPSHOT_ACK if scope == Some(packet.scope) && packet.sequence == 2 => Ok(()),
        _ => Err("gio_diag_command_replay_or_scope_invalid"),
    }
}
impl Producer<'_> {
    pub(super) fn service_gio(&mut self) -> Result<(), &'static str> {
        if self.pending.is_some() {
            if !self
                .gio
                .as_ref()
                .ok_or("gio_diag_owner_missing")?
                .frame_published
            {
                let published = self.publish_pending_frame_with(Self::push)?;
                self.gio.as_mut().unwrap().frame_published = published;
                return Ok(());
            }
            if self.acknowledge()? {
                let p = self.gio.as_mut().ok_or("gio_diag_owner_missing")?;
                let sequence = p
                    .pending_peer
                    .take()
                    .ok_or("gio_diag_pending_peer_missing")?;
                unsafe { t::consume(p.peer_base + PAGE, p.peer_base, p.peer_record, sequence) }?;
                p.peer_record = sequence;
                p.frame_published = false;
            }
            return Ok(());
        }
        let host_binding = self.binding(a::ArtifactStreamSplitRingKindV2::Records);
        let p = self.gio.as_mut().ok_or("gio_diag_owner_missing")?;
        let peer_consumed = unsafe { t::consumed(p.peer_base) }?;
        if peer_consumed > p.peer_command {
            return Err("gio_diag_command_consumer_ahead");
        }
        if peer_consumed == p.peer_command {
            let view = match unsafe {
                t::read_host_record_consumer(
                    self.grant.regions[t::HOST_CONTROL_REGION].start_va as usize,
                    host_binding,
                )
            } {
                Ok(value) => value,
                Err(a::ArtifactStreamSplitRingErrorV2::NotReady) => return Ok(()),
                Err(_) => return Err("gio_diag_host_sidecar_invalid"),
            };
            if let Some(packet) = view.command_after(p.host_command)? {
                validate_command(packet, &self.grant, p.scope)?;
                if packet.kind == t::SEED {
                    p.scope = Some(packet.scope);
                }
                unsafe { t::publish(p.peer_base + PAGE, p.peer_base, p.peer_command, packet) }?;
                p.host_command = packet.sequence;
                p.peer_command = packet.sequence;
            }
        }
        let Some(scope) = p.scope else {
            return Ok(());
        };
        let Some(packet) = unsafe { t::read(p.peer_base, p.peer_record) }? else {
            return Ok(());
        };
        if packet.scope != scope
            || packet.export_generation != self.grant.export_generation
            || packet.export_identity != self.grant.export_identity_digest.0
            || !matches!(packet.kind, t::ACCEPTED | t::CHUNK)
        {
            return Err("gio_diag_peer_binding_invalid");
        }
        let bytes = packet.encode().ok_or("gio_diag_peer_packet_invalid")?;
        unsafe {
            self.ring.emit_raw(KlogRawEventInput {
                event_id: t::EVENT_ID,
                meta: 0,
                actor_id: k::ActorId::DiagnosticsOS as u32,
                entity_id: 0,
                correlation_id: 0,
                aux: packet.sequence,
                payload_ptr: bytes.as_ptr(),
                payload_len: bytes.len() as u16,
            })
        }
        .map_err(|_| "gio_diag_emit_failed")?;
        let frozen = self
            .ring
            .freeze_current_chunk_for_artifact_snapshot()
            .ok_or("gio_diag_freeze_failed")?;
        self.pending = self.ring.artifact_publish_frame(
            self.descriptor.stream_id,
            wire::TARGET_PID,
            frozen.chunk_seq,
        );
        if self.pending.is_none() {
            return Err("gio_diag_frame_missing");
        }
        p.pending_peer = Some(packet.sequence);
        let published = self.publish_pending_frame_with(Self::push)?;
        self.gio.as_mut().unwrap().frame_published = published;
        Ok(())
    }
}
