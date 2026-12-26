//! GIO's one mapped peer-port owner. No old input/GTK actor is started here.
use crate::util::sync::Mutex;
use libos_common::{gio_probe as g, gio_probe_transport as t, input_target_window as w};
struct Port {
    attempted: bool,
    mapped: bool,
    failed: bool,
    command: u64,
    output: u64,
    binding: Option<(u64, [u8; 32], [u8; 32])>,
    accepted: bool,
    record: u64,
    index: u32,
}
static PORT: Mutex<Port> = Mutex::new(Port {
    attempted: false,
    mapped: false,
    failed: false,
    command: 0,
    output: 0,
    binding: None,
    accepted: false,
    record: 1,
    index: 0,
});

#[cfg(all(target_arch = "aarch64", target_os = "none", not(test)))]
fn map(port: &mut Port) -> Result<(), &'static str> {
    use libos_common::{bootinfo::BootInfo, cap::Perm};
    if port.attempted {
        return Err("gio_port_mapping_already_attempted");
    }
    port.attempted = true;
    let boot = unsafe { BootInfo::from_ptr(libos_common::bootinfo::BOOTINFO_UVA as *const u8) }
        .filter(|b| b.is_valid_tlv())
        .ok_or("gio_port_bootinfo_invalid")?;
    let pid = kagiroi_rt::process::getpid().map_err(|_| "gio_port_pid_unavailable")?;
    if pid != libos_common::spawn_policy::DISPLAYOS_PID {
        return Err("gio_port_target_invalid");
    }
    let (grant, caps) = unsafe { boot.input_evidence_caps(pid, abi::input_evidence::DISPLAY) }
        .map_err(|_| "gio_port_grant_invalid")?
        .ok_or("gio_port_grant_missing")?;
    w::pages_digest(grant.source_owner, pid, grant.generation, caps)
        .ok_or("gio_port_page_binding_invalid")?;
    for (slot, cap) in caps.iter().enumerate() {
        kagiroi_compat_rt::exo_page_map_rootless(
            cap,
            w::BASE + slot * t::PAGE_BYTES,
            if slot == 0 {
                Perm::R | Perm::W
            } else {
                Perm::R
            },
        )
        .map_err(|_| "gio_port_map_unknown")?;
    }
    if !unsafe { t::fresh(w::BASE) } {
        return Err("gio_port_producer_not_fresh");
    }
    port.mapped = true;
    Ok(())
}

#[cfg(all(target_arch = "aarch64", target_os = "none", not(test)))]
pub(crate) fn tick() {
    let mut port = PORT.lock();
    if port.failed {
        return;
    }
    let result = (|| -> Result<(), &'static str> {
        if !port.mapped {
            map(&mut port)?;
        }
        if let Some(packet) = unsafe { t::read(w::BASE + t::PAGE_BYTES, port.command) }? {
            if packet.kind == t::SEED {
                if port.binding.is_some() || port.command != 0 {
                    return Err("gio_seed_replay");
                }
                let seed = g::SpecSeedV1::decode(&packet.payload).ok_or("gio_seed_invalid")?;
                // Do not consume or restart the immutable seed until the
                // existing Integrated listener has actually bound/listened.
                let started = crate::runtime::tasks::gio_probe_bus_ready::start_if_ready(
                    crate::runtime::tasks::gio_internal_bus_ready(),
                    seed,
                    crate::runtime::tasks::gio_probe::start_seed,
                )
                .map_err(|_| "gio_seed_start_rejected")?;
                if !started {
                    return Ok(());
                }
                // The dedicated controller validates sealed ELF/rootfs bytes
                // and its exact private factory before any child admission.
                port.binding = Some((
                    packet.export_generation,
                    packet.export_identity,
                    packet.scope,
                ));
            } else if packet.kind == t::SNAPSHOT_ACK {
                if port.binding
                    != Some((
                        packet.export_generation,
                        packet.export_identity,
                        packet.scope,
                    ))
                {
                    return Err("gio_snapshot_ack_foreign_binding");
                }
                let ack = g::SnapshotReleasedV1::decode(&packet.payload)
                    .ok_or("gio_snapshot_ack_invalid")?;
                let accepted = if ack.sequence == 0 {
                    crate::runtime::tasks::gio_probe::release_reserved(ack)
                } else {
                    crate::runtime::tasks::gio_probe::release_snapshot(ack)
                };
                if !accepted {
                    return Err("gio_snapshot_ack_rejected");
                }
            } else {
                return Err("gio_port_command_kind_invalid");
            }
            unsafe {
                t::consume(
                    w::BASE,
                    w::BASE + t::PAGE_BYTES,
                    port.command,
                    packet.sequence,
                )
            }?;
            port.command = packet.sequence;
        }
        let consumed = unsafe { t::consumed(w::BASE + t::PAGE_BYTES) }?;
        if consumed > port.output {
            return Err("gio_port_consumer_ahead");
        }
        if consumed != port.output {
            return Ok(());
        }
        let Some((generation, identity, scope)) = port.binding else {
            return Ok(());
        };
        let output = if !port.accepted {
            if let Some(accepted) = crate::runtime::tasks::gio_probe::accepted() {
                port.accepted = true;
                Some((
                    t::ACCEPTED,
                    accepted.encode().ok_or("gio_accepted_invalid")?.to_vec(),
                ))
            } else {
                None
            }
        } else {
            None
        };
        let output = match output {
            Some(v) => Some(v),
            None => {
                let meta =
                    crate::runtime::tasks::gio_probe::record_meta_for(port.record).or_else(|| {
                        if port.record == 1 && port.index == 0 {
                            crate::runtime::tasks::gio_probe::record_meta_for(2)
                        } else {
                            None
                        }
                    });
                if let Some((sequence, count, _, _)) = meta {
                    port.record = sequence;
                    if port.index >= count {
                        return Err("gio_port_chunk_cursor_invalid");
                    }
                    let chunk = crate::runtime::tasks::gio_probe::chunk(sequence, port.index)
                        .ok_or("gio_port_chunk_missing")?;
                    let bytes = chunk.encode().ok_or("gio_port_chunk_invalid")?;
                    port.index += 1;
                    if port.index == count {
                        port.record = sequence + 1;
                        port.index = 0;
                    }
                    Some((t::CHUNK, bytes))
                } else {
                    None
                }
            }
        };
        if let Some((kind, payload)) = output {
            let packet = t::Packet {
                sequence: port
                    .output
                    .checked_add(1)
                    .ok_or("gio_port_sequence_exhausted")?,
                kind,
                export_generation: generation,
                export_identity: identity,
                scope,
                payload,
            };
            unsafe { t::publish(w::BASE, w::BASE + t::PAGE_BYTES, port.output, &packet) }?;
            port.output = packet.sequence;
        }
        Ok(())
    })();
    if result.is_err() {
        port.failed = true;
    }
}
#[cfg(not(all(target_arch = "aarch64", target_os = "none", not(test))))]
pub(crate) fn tick() {}
