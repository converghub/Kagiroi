use alloc::string::{String, ToString};
use alloc::vec::Vec;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CapabilityKind {
    DisplaySurfaceCreate,
    DisplayWindowToplevel,
    WaylandAdapter,
    DbusActivation,
    DbusActions,
    NetworkMode,
    /// The app may tell the parent that launched it to look at their shared
    /// state again. It carries no data and no right to any other receiver.
    IpcNotifyParent,
}

impl CapabilityKind {
    pub const fn name(self) -> &'static str {
        match self {
            Self::DisplaySurfaceCreate => "display.surface.create",
            Self::DisplayWindowToplevel => "display.window.toplevel",
            Self::WaylandAdapter => "display.adapter.wayland",
            Self::DbusActivation => "dbus.activation",
            Self::DbusActions => "dbus.actions",
            Self::NetworkMode => "network.mode",
            Self::IpcNotifyParent => "ipc.notify.parent",
        }
    }

    pub const fn provider(self) -> &'static str {
        match self {
            Self::DisplaySurfaceCreate | Self::DisplayWindowToplevel => "displayos",
            Self::WaylandAdapter => "wayland_adapter",
            Self::DbusActivation | Self::DbusActions => "dbus_adapter",
            Self::NetworkMode => "networkos",
            Self::IpcNotifyParent => "orchestratoros",
        }
    }

    pub const fn is_display(self) -> bool {
        matches!(
            self,
            Self::DisplaySurfaceCreate | Self::DisplayWindowToplevel | Self::WaylandAdapter
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CapabilityDenialReason {
    UnrequestedDisplay,
    UnrequestedDbus,
}

impl CapabilityDenialReason {
    pub const fn label(self) -> &'static str {
        match self {
            Self::UnrequestedDisplay => "unrequested_display",
            Self::UnrequestedDbus => "unrequested_dbus",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CapabilityGrant {
    pub capability: CapabilityKind,
    pub provider: &'static str,
    pub consumer: String,
    pub required: bool,
}

impl CapabilityGrant {
    pub fn required(capability: CapabilityKind, consumer: &str) -> Self {
        Self {
            capability,
            provider: capability.provider(),
            consumer: consumer.to_string(),
            required: true,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CapabilityDenial {
    pub capability: CapabilityKind,
    pub consumer: String,
    pub reason: CapabilityDenialReason,
}

impl CapabilityDenial {
    pub fn new(capability: CapabilityKind, consumer: &str, reason: CapabilityDenialReason) -> Self {
        Self {
            capability,
            consumer: consumer.to_string(),
            reason,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CapabilityGrantSet {
    grants: Vec<CapabilityGrant>,
    denials: Vec<CapabilityDenial>,
}

impl CapabilityGrantSet {
    pub const fn new() -> Self {
        Self {
            grants: Vec::new(),
            denials: Vec::new(),
        }
    }

    pub fn grants(&self) -> &[CapabilityGrant] {
        &self.grants
    }

    pub fn denials(&self) -> &[CapabilityDenial] {
        &self.denials
    }

    pub fn grant_required(&mut self, capability: CapabilityKind, consumer: &str) {
        if !self.contains_grant(capability, consumer) {
            self.grants
                .push(CapabilityGrant::required(capability, consumer));
        }
    }

    pub fn deny(
        &mut self,
        capability: CapabilityKind,
        consumer: &str,
        reason: CapabilityDenialReason,
    ) {
        if !self.contains_denial(capability, consumer) {
            self.denials
                .push(CapabilityDenial::new(capability, consumer, reason));
        }
    }

    pub fn contains_grant(&self, capability: CapabilityKind, consumer: &str) -> bool {
        self.grants
            .iter()
            .any(|grant| grant.capability == capability && grant.consumer == consumer)
    }

    pub fn contains_denial(&self, capability: CapabilityKind, consumer: &str) -> bool {
        self.denials
            .iter()
            .any(|denial| denial.capability == capability && denial.consumer == consumer)
    }

    pub fn enforce(
        &self,
        capability: CapabilityKind,
        consumer: &str,
    ) -> Result<&CapabilityGrant, CapabilityEnforcementError> {
        if let Some(grant) = self
            .grants
            .iter()
            .find(|grant| grant.capability == capability && grant.consumer == consumer)
        {
            return Ok(grant);
        }
        if let Some(denial) = self
            .denials
            .iter()
            .find(|denial| denial.capability == capability && denial.consumer == consumer)
        {
            return Err(CapabilityEnforcementError::Denied {
                capability,
                consumer: consumer.to_string(),
                reason: denial.reason,
            });
        }
        Err(CapabilityEnforcementError::MissingGrant {
            capability,
            consumer: consumer.to_string(),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CapabilityEnforcementError {
    Denied {
        capability: CapabilityKind,
        consumer: String,
        reason: CapabilityDenialReason,
    },
    MissingGrant {
        capability: CapabilityKind,
        consumer: String,
    },
}
