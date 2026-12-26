use spin::Once;

mod active_resource_observation_core;
pub mod arch;
// The per-call derivation is the reference the prepared keys are tested
// against, and the wasm32 adapter signs with it directly.
#[allow(
    dead_code,
    reason = "this target signs through token_key; auth_core supplies the domains and the tested reference"
)]
mod auth_core;
#[cfg(all(target_arch = "aarch64", kagiroi_linux_personality_active))]
pub(crate) mod call_filter;
#[cfg(all(target_arch = "aarch64", kagiroi_linux_personality_active))]
pub(crate) mod call_filter_proof;
#[cfg(kagiroi_linux_personality_active)]
pub(crate) mod credential_custody;
#[cfg(kagiroi_linux_personality_active)]
pub(crate) mod credentials;
#[cfg(all(target_arch = "aarch64", kagiroi_linux_personality_active))]
mod domain_objects;
#[cfg(kagiroi_linux_personality_active)]
pub(crate) mod image_grant;
#[cfg(target_arch = "aarch64")]
pub(crate) mod initial_image_readonly;
pub mod lease;
#[cfg(all(target_arch = "aarch64", kagiroi_linux_personality_active))]
pub(crate) mod protected_input;
pub mod res_table;
pub mod resid;
#[cfg(kagiroi_linux_personality_active)]
pub(crate) mod secret_bytes;
pub(crate) mod sha256_accel;
#[cfg(kagiroi_linux_personality_active)]
pub(crate) mod shared_page_identity;
pub mod table;
mod token_key;
#[cfg(all(target_arch = "aarch64", kagiroi_linux_personality_active))]
pub(crate) mod user_domain;
#[cfg(all(target_arch = "aarch64", kagiroi_linux_personality_active))]
pub(crate) mod user_id_map;

pub use res_table::RES_TABLE;

use crate::cap::resid::ResId;

static BOOT_SECRET: Once<[u8; 32]> = Once::new();

/// Token key of each key id, prepared from the boot secret on first use.
static TOKEN_KEYS: [Once<token_key::CapabilityTokenKeyV3>; 256] = [const { Once::new() }; 256];
/// The one context that may publish a slot. Every other context reads a
/// published key or derives its own, so none waits on a publication.
static TOKEN_KEY_CLAIMED: [core::sync::atomic::AtomicBool; 256] =
    [const { core::sync::atomic::AtomicBool::new(false) }; 256];

fn with_boot_token_key<R>(
    secret: &[u8; 32],
    key_id: u8,
    f: impl FnOnce(&token_key::CapabilityTokenKeyV3) -> R,
) -> R {
    let slot = &TOKEN_KEYS[usize::from(key_id)];
    if let Some(key) = slot.get() {
        return f(key);
    }
    let key = token_key::CapabilityTokenKeyV3::derive(secret, key_id);
    if TOKEN_KEY_CLAIMED[usize::from(key_id)]
        .compare_exchange(
            false,
            true,
            core::sync::atomic::Ordering::AcqRel,
            core::sync::atomic::Ordering::Acquire,
        )
        .is_ok()
    {
        slot.call_once(|| key.clone());
    }
    f(&key)
}

pub type Capability = abi::capability::CapToken;
pub use abi::capability::Rights;

pub fn init_secret(seed: &[u8; 32]) {
    BOOT_SECRET.call_once(|| *seed);
}

pub fn make_mac(res_id: u32, rights: u32) -> u64 {
    let secret = BOOT_SECRET.get().unwrap_or_else(|| {
        crate::serial_println!(
            "[CAP][ERROR] make_mac: secret not initialized res=0x{:08x}",
            res_id
        );
        panic!("[CAP] make_mac: secret not initialized");
    });
    let res = ResId::new(res_id);
    let authority = crate::RES_TABLE
        .authentication_snapshot_of(res)
        .unwrap_or_else(|| {
            crate::serial_println!(
                "[CAP][ERROR] make_mac: missing res meta res=0x{:08x}",
                res_id
            );
            panic!("[CAP] make_mac: missing res meta");
        });
    let meta = authority.meta;
    if meta.generation == 0 {
        crate::serial_println!(
            "[CAP][ERROR] make_mac: invalid generation=0 res=0x{:08x}",
            res_id
        );
        panic!("[CAP] make_mac: invalid generation");
    }
    with_boot_token_key(secret, meta.key_id, |key| {
        key.sign(
            res_id,
            rights,
            meta.generation,
            meta.expiry,
            authority.incarnation,
        )
    })
}

pub fn verify(cap: &Capability) -> bool {
    let Some(secret) = BOOT_SECRET.get() else {
        return false;
    };
    let res_id = cap.res_id;
    let rights = cap.rights;
    let Some(authority) = crate::RES_TABLE.authentication_snapshot_of(ResId::new(res_id)) else {
        return false;
    };
    let meta = authority.meta;
    if meta.generation == 0 {
        return false;
    }
    if meta.expiry != 0 {
        let now = crate::cap::lease::now_tick();
        if now > meta.expiry as u64 {
            return false;
        }
    }

    with_boot_token_key(secret, meta.key_id, |key| {
        key.verify(
            res_id,
            rights,
            meta.generation,
            meta.expiry,
            authority.incarnation,
            cap.mac,
        )
    })
}

pub(crate) fn verify_with_authority(
    cap: &Capability,
    authority: crate::cap::res_table::ResAuthoritySnapshotV1,
) -> bool {
    let Some(secret) = BOOT_SECRET.get() else {
        return false;
    };
    let meta = authority.meta;
    if meta.generation == 0 {
        return false;
    }
    if meta.expiry != 0 && crate::cap::lease::now_tick() > meta.expiry as u64 {
        return false;
    }
    with_boot_token_key(secret, meta.key_id, |key| {
        key.verify(
            cap.res_id,
            cap.rights,
            meta.generation,
            meta.expiry,
            authority.incarnation,
            cap.mac,
        )
    })
}

#[cfg(target_arch = "aarch64")]
#[path = "projection_signing.rs"]
mod projection_signing;
#[cfg(target_arch = "aarch64")]
pub(crate) use projection_signing::sign_projection_with_pinned_authority;
