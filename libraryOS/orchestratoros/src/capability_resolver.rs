use alloc::string::String;

use crate::capability_grant::{
    CapabilityDenialReason, CapabilityEnforcementError, CapabilityGrant, CapabilityGrantSet,
    CapabilityKind,
};
use crate::capability_manifest::{AppPersonality, CapabilityManifest};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CapabilityResolution {
    app_id: String,
    personality: AppPersonality,
    grants: CapabilityGrantSet,
}

impl CapabilityResolution {
    pub fn app_id(&self) -> &str {
        &self.app_id
    }

    pub const fn personality(&self) -> AppPersonality {
        self.personality
    }

    pub fn grants(&self) -> &CapabilityGrantSet {
        &self.grants
    }

    pub fn enforce(
        &self,
        capability: CapabilityKind,
    ) -> Result<&CapabilityGrant, CapabilityEnforcementError> {
        self.grants.enforce(capability, &self.app_id)
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct CapabilityResolver;

impl CapabilityResolver {
    pub fn resolve(
        manifest: &CapabilityManifest,
    ) -> Result<CapabilityResolution, CapabilityResolveError> {
        let mut grants = CapabilityGrantSet::new();
        Self::resolve_display(manifest, &mut grants)?;
        Self::resolve_dbus(manifest, &mut grants);
        Self::resolve_network(manifest, &mut grants);
        Self::resolve_ipc(manifest, &mut grants);
        Ok(CapabilityResolution {
            app_id: manifest.app_id.clone(),
            personality: manifest.personality,
            grants,
        })
    }

    fn resolve_display(
        manifest: &CapabilityManifest,
        grants: &mut CapabilityGrantSet,
    ) -> Result<(), CapabilityResolveError> {
        let Some(display) = &manifest.display else {
            Self::deny_display(manifest, grants);
            return Ok(());
        };
        if !display.requests_any() {
            Self::deny_display(manifest, grants);
            return Ok(());
        }
        if display.requests_wayland_adapter() {
            if manifest.personality != AppPersonality::LinuxWayland {
                return Err(CapabilityResolveError::WaylandAdapterRequiresLinuxWayland {
                    app_id: manifest.app_id.clone(),
                    personality: manifest.personality,
                });
            }
            grants.grant_required(CapabilityKind::WaylandAdapter, &manifest.app_id);
        }
        if display.requests_surface_create() {
            grants.grant_required(CapabilityKind::DisplaySurfaceCreate, &manifest.app_id);
        }
        if display.requests_window_toplevel() {
            grants.grant_required(CapabilityKind::DisplayWindowToplevel, &manifest.app_id);
        }
        Ok(())
    }

    fn resolve_dbus(manifest: &CapabilityManifest, grants: &mut CapabilityGrantSet) {
        let Some(dbus) = &manifest.dbus else {
            Self::deny_dbus(manifest, grants);
            return;
        };
        if !dbus.requests_any() {
            Self::deny_dbus(manifest, grants);
            return;
        }
        if dbus.activation.is_some() {
            grants.grant_required(CapabilityKind::DbusActivation, &manifest.app_id);
        }
        if dbus.actions {
            grants.grant_required(CapabilityKind::DbusActions, &manifest.app_id);
        }
    }

    fn resolve_network(manifest: &CapabilityManifest, grants: &mut CapabilityGrantSet) {
        if manifest
            .network
            .as_ref()
            .is_some_and(|network| network.requests_any())
        {
            grants.grant_required(CapabilityKind::NetworkMode, &manifest.app_id);
        }
    }

    fn resolve_ipc(manifest: &CapabilityManifest, grants: &mut CapabilityGrantSet) {
        if manifest
            .ipc
            .as_ref()
            .is_some_and(|ipc| ipc.requests_notify_parent())
        {
            grants.grant_required(CapabilityKind::IpcNotifyParent, &manifest.app_id);
        }
    }

    fn deny_display(manifest: &CapabilityManifest, grants: &mut CapabilityGrantSet) {
        for capability in [
            CapabilityKind::DisplaySurfaceCreate,
            CapabilityKind::DisplayWindowToplevel,
            CapabilityKind::WaylandAdapter,
        ] {
            grants.deny(
                capability,
                &manifest.app_id,
                CapabilityDenialReason::UnrequestedDisplay,
            );
        }
    }

    fn deny_dbus(manifest: &CapabilityManifest, grants: &mut CapabilityGrantSet) {
        for capability in [CapabilityKind::DbusActivation, CapabilityKind::DbusActions] {
            grants.deny(
                capability,
                &manifest.app_id,
                CapabilityDenialReason::UnrequestedDbus,
            );
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CapabilityResolveError {
    WaylandAdapterRequiresLinuxWayland {
        app_id: String,
        personality: AppPersonality,
    },
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capability_grant::{CapabilityDenialReason, CapabilityEnforcementError};
    use alloc::string::ToString;

    #[test]
    fn resolver_denies_unrequested_display_and_dbus() {
        let manifest = CapabilityManifest::parse(
            r#"
[app]
id = "org.kagiroi.headless"
personality = "kagiroi-native"
"#,
        )
        .unwrap();
        let resolution = CapabilityResolver::resolve(&manifest).unwrap();

        assert_eq!(
            resolution.enforce(CapabilityKind::DisplaySurfaceCreate),
            Err(CapabilityEnforcementError::Denied {
                capability: CapabilityKind::DisplaySurfaceCreate,
                consumer: "org.kagiroi.headless".to_string(),
                reason: CapabilityDenialReason::UnrequestedDisplay,
            })
        );
        assert_eq!(
            resolution.enforce(CapabilityKind::DbusActivation),
            Err(CapabilityEnforcementError::Denied {
                capability: CapabilityKind::DbusActivation,
                consumer: "org.kagiroi.headless".to_string(),
                reason: CapabilityDenialReason::UnrequestedDbus,
            })
        );
    }

    #[test]
    fn resolver_allows_wayland_adapter_only_for_linux_wayland() {
        let manifest = CapabilityManifest::parse(
            r#"
[app]
id = "org.kagiroi.bad_wayland"
personality = "kagiroi-native"

[requires.display]
protocol = "wayland"
"#,
        )
        .unwrap();

        assert_eq!(
            CapabilityResolver::resolve(&manifest),
            Err(CapabilityResolveError::WaylandAdapterRequiresLinuxWayland {
                app_id: "org.kagiroi.bad_wayland".to_string(),
                personality: AppPersonality::KagiroiNative,
            })
        );
    }
}
