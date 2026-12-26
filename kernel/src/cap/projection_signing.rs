use super::{BOOT_SECRET, Capability, auth_core, res_table, verify_with_authority};

/// Sign a smaller token using the caller's already-pinned exact authority.
/// This private helper publishes no CapSlot and performs no RES lookup.
pub(crate) fn sign_projection_with_pinned_authority(
    source: Capability,
    rights: u32,
    authority: res_table::ResAuthoritySnapshotV1,
) -> Option<Capability> {
    if rights == 0
        || rights & !source.rights != 0
        || rights == source.rights
        || !verify_with_authority(&source, authority)
    {
        return None;
    }
    let secret = BOOT_SECRET.get()?;
    let meta = authority.meta;
    Some(Capability {
        res_id: source.res_id,
        rights,
        mac: auth_core::sign_capability_v3(
            secret,
            source.res_id,
            rights,
            meta.generation,
            meta.key_id,
            meta.expiry,
            authority.incarnation,
        ),
    })
}
