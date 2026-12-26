//! Launch contracts of the apps a supervisor starts by name.
//!
//! What an app may do is written here, as its capability manifest, and
//! resolved with the same resolver as every other app. Issuing the rights,
//! binding them to the execution domain and refusing them once the domain
//! has ended is the kernel's mechanism; the host that creates the worker
//! chooses none of it.
use crate::capability_grant::CapabilityKind;
use crate::capability_manifest::CapabilityManifest;
use crate::capability_resolver::CapabilityResolver;

/// `proc_ipc_demo` answers one request of its parent and notifies it.
const PROC_IPC_DEMO: &str = r#"
[app]
id = "org.kagiroi.demo.proc_ipc"
personality = "kagiroi-native"

[requires.ipc]
notify = "parent"

[spawn]
isolation = "strict"
restart = "none"
"#;

/// `net_socket_v1_demo` binds one datagram socket and answers what it receives.
const NET_SOCKET_DEMO: &str = r#"
[app]
id = "org.kagiroi.demo.net_socket"
personality = "kagiroi-native"

[requires.network]
mode = "socket"

[spawn]
isolation = "strict"
restart = "none"
"#;

/// `codex_app_server` serves its health and requests on one datagram socket.
const CODEX_APP_SERVER: &str = r#"
[app]
id = "org.kagiroi.codex.app_server"
personality = "kagiroi-native"

[requires.network]
mode = "socket"

[spawn]
isolation = "strict"
restart = "none"
"#;

/// What a launch contract resolves to, for the mechanisms that enforce it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AppLaunchGrantsV1 {
    /// The app gets a capability to notify the parent that launched it.
    pub notify_parent: bool,
    /// The app may use the network service.
    pub network: bool,
}

fn contract(name: &str) -> Option<&'static str> {
    match name {
        "proc_ipc_demo" => Some(PROC_IPC_DEMO),
        "net_socket_v1_demo" => Some(NET_SOCKET_DEMO),
        "codex_app_server" => Some(CODEX_APP_SERVER),
        _ => None,
    }
}

/// The grants the launch contract of `name` resolves to. `None` when this
/// policy holds no contract for the name, or the contract cannot be resolved:
/// the caller then grants nothing through it.
pub fn app_launch_grants(name: &str) -> Option<AppLaunchGrantsV1> {
    let manifest = CapabilityManifest::parse_strict(contract(name)?).ok()?;
    let resolution = CapabilityResolver::resolve(&manifest).ok()?;
    Some(AppLaunchGrantsV1 {
        notify_parent: resolution.enforce(CapabilityKind::IpcNotifyParent).is_ok(),
        network: resolution.enforce(CapabilityKind::NetworkMode).is_ok(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_ipc_demo_is_granted_the_notification_of_its_parent_and_nothing_else() {
        let manifest = CapabilityManifest::parse_strict(PROC_IPC_DEMO).unwrap();
        let resolution = CapabilityResolver::resolve(&manifest).unwrap();
        let granted: alloc::vec::Vec<_> = resolution
            .grants()
            .grants()
            .iter()
            .map(|grant| grant.capability)
            .collect();
        assert_eq!(granted, [CapabilityKind::IpcNotifyParent]);
        assert_eq!(
            app_launch_grants("proc_ipc_demo"),
            Some(AppLaunchGrantsV1 {
                notify_parent: true,
                network: false
            })
        );
    }

    #[test]
    fn the_network_clients_are_granted_the_network_and_no_notification() {
        for name in ["net_socket_v1_demo", "codex_app_server"] {
            assert_eq!(
                app_launch_grants(name),
                Some(AppLaunchGrantsV1 {
                    notify_parent: false,
                    network: true
                }),
                "{name}"
            );
        }
        let none = NET_SOCKET_DEMO.replace("mode = \"socket\"", "mode = \"none\"");
        let resolution =
            CapabilityResolver::resolve(&CapabilityManifest::parse_strict(&none).unwrap()).unwrap();
        assert!(resolution.enforce(CapabilityKind::NetworkMode).is_err());
    }

    #[test]
    fn a_name_without_a_contract_is_granted_nothing_here() {
        assert_eq!(app_launch_grants("hello_world"), None);
        assert_eq!(app_launch_grants(""), None);
        assert_eq!(app_launch_grants("proc_ipc_demo "), None);
    }

    #[test]
    fn a_manifest_cannot_name_another_receiver() {
        let other = PROC_IPC_DEMO.replace("notify = \"parent\"", "notify = \"displayos\"");
        assert!(CapabilityManifest::parse_strict(&other).is_err());
        assert!(CapabilityManifest::parse(&other).is_err());
        let none = PROC_IPC_DEMO.replace("notify = \"parent\"", "notify = \"none\"");
        let resolution =
            CapabilityResolver::resolve(&CapabilityManifest::parse_strict(&none).unwrap()).unwrap();
        assert!(resolution.enforce(CapabilityKind::IpcNotifyParent).is_err());
    }
}
