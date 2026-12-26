use alloc::string::{String, ToString};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AppPersonality {
    KagiroiNative,
    LinuxWayland,
}

impl AppPersonality {
    pub const fn label(self) -> &'static str {
        match self {
            Self::KagiroiNative => "kagiroi-native",
            Self::LinuxWayland => "linux-wayland",
        }
    }

    fn parse(value: &str) -> Result<Self, CapabilityManifestError> {
        match value {
            "kagiroi-native" => Ok(Self::KagiroiNative),
            "linux-wayland" => Ok(Self::LinuxWayland),
            other => Err(CapabilityManifestError::UnsupportedPersonality {
                value: other.to_string(),
            }),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DisplayProtocol {
    Native,
    Wayland,
}

impl DisplayProtocol {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Native => "native",
            Self::Wayland => "wayland",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DisplaySurfaceRequirement {
    Create,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DisplayWindowRequirement {
    Toplevel,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DisplayRequirement {
    pub surface: Option<DisplaySurfaceRequirement>,
    pub window: Option<DisplayWindowRequirement>,
    pub input: Option<String>,
    pub protocol: Option<DisplayProtocol>,
    pub xdg_shell: bool,
    pub shm: bool,
}

impl DisplayRequirement {
    pub const fn requests_surface_create(&self) -> bool {
        matches!(self.surface, Some(DisplaySurfaceRequirement::Create))
            || matches!(self.protocol, Some(DisplayProtocol::Wayland))
    }

    pub const fn requests_window_toplevel(&self) -> bool {
        matches!(self.window, Some(DisplayWindowRequirement::Toplevel)) || self.xdg_shell
    }

    pub const fn requests_wayland_adapter(&self) -> bool {
        matches!(self.protocol, Some(DisplayProtocol::Wayland))
    }

    pub fn requests_any(&self) -> bool {
        self.requests_surface_create()
            || self.requests_window_toplevel()
            || self.requests_wayland_adapter()
            || self.shm
            || self.input.as_deref().is_some_and(|input| input != "none")
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DbusRequirement {
    pub mode: Option<String>,
    pub activation: Option<String>,
    pub actions: bool,
}

impl DbusRequirement {
    pub fn requests_any(&self) -> bool {
        self.activation.is_some()
            || self.actions
            || self.mode.as_deref().is_some_and(|mode| mode != "none")
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NetworkRequirement {
    pub mode: Option<String>,
}

impl NetworkRequirement {
    pub fn requests_any(&self) -> bool {
        self.mode.as_deref().is_some_and(|mode| mode != "none")
    }
}

/// What the app asks of process IPC. `notify = "parent"` asks for the right
/// to notify the parent that launched it; `"none"` (or no section) asks for
/// nothing.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct IpcRequirement {
    pub notify: Option<String>,
}

impl IpcRequirement {
    pub fn requests_notify_parent(&self) -> bool {
        self.notify.as_deref() == Some("parent")
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpawnRequirement {
    pub isolation: String,
    pub restart: String,
}

impl Default for SpawnRequirement {
    fn default() -> Self {
        Self {
            isolation: "strict".to_string(),
            restart: "none".to_string(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CapabilityManifest {
    pub app_id: String,
    pub personality: AppPersonality,
    pub display: Option<DisplayRequirement>,
    pub dbus: Option<DbusRequirement>,
    pub network: Option<NetworkRequirement>,
    pub ipc: Option<IpcRequirement>,
    pub spawn: SpawnRequirement,
}

impl CapabilityManifest {
    pub fn parse(input: &str) -> Result<Self, CapabilityManifestError> {
        ManifestBuilder::parse(input, ManifestParseMode::Lenient)
    }

    pub fn parse_strict(input: &str) -> Result<Self, CapabilityManifestError> {
        ManifestBuilder::parse(input, ManifestParseMode::Strict)
    }

    pub fn dbus_requests_any(&self) -> bool {
        self.dbus
            .as_ref()
            .is_some_and(DbusRequirement::requests_any)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CapabilityManifestError {
    MissingApp,
    MissingAppId,
    MissingPersonality,
    UnsupportedPersonality {
        value: String,
    },
    InvalidLine {
        line: usize,
    },
    InvalidBool {
        line: usize,
        key: String,
        value: String,
    },
    InvalidValue {
        line: usize,
        key: String,
        value: String,
    },
    UnknownSection {
        line: usize,
        section: String,
    },
    UnknownKey {
        line: usize,
        section: &'static str,
        key: String,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ManifestSection {
    None,
    App,
    RequiresDisplay,
    RequiresDbus,
    RequiresNetwork,
    RequiresIpc,
    Spawn,
    Ignored,
}

impl ManifestSection {
    pub const fn label(self) -> &'static str {
        match self {
            Self::None => "root",
            Self::App => "app",
            Self::RequiresDisplay => "requires.display",
            Self::RequiresDbus => "requires.dbus",
            Self::RequiresNetwork => "requires.network",
            Self::RequiresIpc => "requires.ipc",
            Self::Spawn => "spawn",
            Self::Ignored => "ignored",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ManifestParseMode {
    Lenient,
    Strict,
}

impl ManifestParseMode {
    const fn is_strict(self) -> bool {
        matches!(self, Self::Strict)
    }
}

struct ManifestBuilder {
    mode: ManifestParseMode,
    saw_app: bool,
    app_id: Option<String>,
    personality: Option<AppPersonality>,
    display: Option<DisplayRequirement>,
    dbus: Option<DbusRequirement>,
    network: Option<NetworkRequirement>,
    ipc: Option<IpcRequirement>,
    spawn: Option<SpawnRequirement>,
}

impl ManifestBuilder {
    fn parse(
        input: &str,
        mode: ManifestParseMode,
    ) -> Result<CapabilityManifest, CapabilityManifestError> {
        let mut builder = Self {
            mode,
            saw_app: false,
            app_id: None,
            personality: None,
            display: None,
            dbus: None,
            network: None,
            ipc: None,
            spawn: None,
        };
        let mut section = ManifestSection::None;
        for (idx, raw_line) in input.lines().enumerate() {
            let line_no = idx.saturating_add(1);
            let line = strip_comment(raw_line).trim();
            if line.is_empty() {
                continue;
            }
            if let Some(next) = parse_section(line, line_no, mode)? {
                section = next;
                if matches!(section, ManifestSection::App) {
                    builder.saw_app = true;
                }
                continue;
            }
            let Some((key, value)) = line.split_once('=') else {
                return Err(CapabilityManifestError::InvalidLine { line: line_no });
            };
            let key = key.trim();
            let value = value.trim();
            match section {
                ManifestSection::App => builder.parse_app_key(line_no, key, value)?,
                ManifestSection::RequiresDisplay => {
                    builder.parse_display_key(line_no, key, value)?
                }
                ManifestSection::RequiresDbus => builder.parse_dbus_key(line_no, key, value)?,
                ManifestSection::RequiresNetwork => {
                    builder.parse_network_key(line_no, key, value)?
                }
                ManifestSection::RequiresIpc => builder.parse_ipc_key(line_no, key, value)?,
                ManifestSection::Spawn => builder.parse_spawn_key(line_no, key, value)?,
                ManifestSection::Ignored => {}
                ManifestSection::None => parse_unknown_key(mode, line_no, section, key)?,
            }
        }
        builder.finish()
    }

    fn parse_app_key(
        &mut self,
        line: usize,
        key: &str,
        value: &str,
    ) -> Result<(), CapabilityManifestError> {
        match key {
            "id" => {
                let app_id = parse_string(line, key, value)?;
                if self.mode.is_strict() && !is_valid_app_id(&app_id) {
                    return invalid_value(line, key, &app_id);
                }
                self.app_id = Some(app_id);
            }
            "personality" => {
                let value = parse_string(line, key, value)?;
                self.personality = Some(AppPersonality::parse(&value)?);
            }
            _ => parse_unknown_key(self.mode, line, ManifestSection::App, key)?,
        }
        Ok(())
    }

    fn parse_display_key(
        &mut self,
        line: usize,
        key: &str,
        value: &str,
    ) -> Result<(), CapabilityManifestError> {
        let display = self.display.get_or_insert_with(DisplayRequirement::default);
        match key {
            "surface" => match parse_string(line, key, value)?.as_str() {
                "create" => display.surface = Some(DisplaySurfaceRequirement::Create),
                "none" => display.surface = None,
                other => return invalid_value(line, key, other),
            },
            "window" => match parse_string(line, key, value)?.as_str() {
                "toplevel" => display.window = Some(DisplayWindowRequirement::Toplevel),
                "none" => display.window = None,
                other => return invalid_value(line, key, other),
            },
            "input" => display.input = Some(parse_string(line, key, value)?),
            "protocol" => match parse_string(line, key, value)?.as_str() {
                "native" => display.protocol = Some(DisplayProtocol::Native),
                "wayland" => display.protocol = Some(DisplayProtocol::Wayland),
                "none" => display.protocol = None,
                other => return invalid_value(line, key, other),
            },
            "xdg_shell" => display.xdg_shell = parse_bool(line, key, value)?,
            "shm" => display.shm = parse_bool(line, key, value)?,
            _ => parse_unknown_key(self.mode, line, ManifestSection::RequiresDisplay, key)?,
        }
        Ok(())
    }

    fn parse_dbus_key(
        &mut self,
        line: usize,
        key: &str,
        value: &str,
    ) -> Result<(), CapabilityManifestError> {
        let dbus = self.dbus.get_or_insert_with(DbusRequirement::default);
        match key {
            "mode" => dbus.mode = Some(parse_string(line, key, value)?),
            "activation" => dbus.activation = Some(parse_string(line, key, value)?),
            "actions" => dbus.actions = parse_bool(line, key, value)?,
            _ => parse_unknown_key(self.mode, line, ManifestSection::RequiresDbus, key)?,
        }
        Ok(())
    }

    fn parse_network_key(
        &mut self,
        line: usize,
        key: &str,
        value: &str,
    ) -> Result<(), CapabilityManifestError> {
        let network = self.network.get_or_insert_with(NetworkRequirement::default);
        if key == "mode" {
            network.mode = Some(parse_string(line, key, value)?);
        } else {
            parse_unknown_key(self.mode, line, ManifestSection::RequiresNetwork, key)?;
        }
        Ok(())
    }

    fn parse_ipc_key(
        &mut self,
        line: usize,
        key: &str,
        value: &str,
    ) -> Result<(), CapabilityManifestError> {
        let ipc = self.ipc.get_or_insert_with(IpcRequirement::default);
        if key == "notify" {
            // Only the launching parent can be named: a manifest never picks
            // another receiver, in either parse mode.
            match parse_string(line, key, value)?.as_str() {
                "parent" => ipc.notify = Some("parent".to_string()),
                "none" => ipc.notify = Some("none".to_string()),
                other => return invalid_value(line, key, other),
            }
        } else {
            parse_unknown_key(self.mode, line, ManifestSection::RequiresIpc, key)?;
        }
        Ok(())
    }

    fn parse_spawn_key(
        &mut self,
        line: usize,
        key: &str,
        value: &str,
    ) -> Result<(), CapabilityManifestError> {
        let spawn = self.spawn.get_or_insert_with(SpawnRequirement::default);
        match key {
            "isolation" => {
                let isolation = parse_string(line, key, value)?;
                if self.mode.is_strict() && isolation != "strict" {
                    return invalid_value(line, key, &isolation);
                }
                spawn.isolation = isolation;
            }
            "restart" => {
                let restart = parse_string(line, key, value)?;
                if self.mode.is_strict() && !is_valid_restart_policy(&restart) {
                    return invalid_value(line, key, &restart);
                }
                spawn.restart = restart;
            }
            _ => parse_unknown_key(self.mode, line, ManifestSection::Spawn, key)?,
        }
        Ok(())
    }

    fn finish(self) -> Result<CapabilityManifest, CapabilityManifestError> {
        if !self.saw_app {
            return Err(CapabilityManifestError::MissingApp);
        }
        let app_id = self.app_id.ok_or(CapabilityManifestError::MissingAppId)?;
        let personality = self
            .personality
            .ok_or(CapabilityManifestError::MissingPersonality)?;
        Ok(CapabilityManifest {
            app_id,
            personality,
            display: self.display,
            dbus: self.dbus,
            network: self.network,
            ipc: self.ipc,
            spawn: self.spawn.unwrap_or_default(),
        })
    }
}

fn parse_unknown_key(
    mode: ManifestParseMode,
    line: usize,
    section: ManifestSection,
    key: &str,
) -> Result<(), CapabilityManifestError> {
    if mode.is_strict() {
        Err(CapabilityManifestError::UnknownKey {
            line,
            section: section.label(),
            key: key.to_string(),
        })
    } else {
        Ok(())
    }
}

fn parse_section(
    line: &str,
    line_no: usize,
    mode: ManifestParseMode,
) -> Result<Option<ManifestSection>, CapabilityManifestError> {
    let Some(stripped) = line.strip_prefix('[') else {
        return Ok(None);
    };
    let Some(inner) = stripped.strip_suffix(']') else {
        return Err(CapabilityManifestError::InvalidLine { line: line_no });
    };
    let inner = inner.trim();
    let section = match inner {
        "app" => ManifestSection::App,
        "requires.display" => ManifestSection::RequiresDisplay,
        "requires.dbus" => ManifestSection::RequiresDbus,
        "requires.network" => ManifestSection::RequiresNetwork,
        "requires.ipc" => ManifestSection::RequiresIpc,
        "spawn" => ManifestSection::Spawn,
        _ if mode.is_strict() => {
            return Err(CapabilityManifestError::UnknownSection {
                line: line_no,
                section: inner.to_string(),
            });
        }
        _ => ManifestSection::Ignored,
    };
    Ok(Some(section))
}

fn parse_string(line: usize, key: &str, value: &str) -> Result<String, CapabilityManifestError> {
    if value.len() >= 2 && value.starts_with('"') && value.ends_with('"') {
        Ok(value[1..value.len() - 1].to_string())
    } else {
        Err(CapabilityManifestError::InvalidValue {
            line,
            key: key.to_string(),
            value: value.to_string(),
        })
    }
}

fn parse_bool(line: usize, key: &str, value: &str) -> Result<bool, CapabilityManifestError> {
    match value {
        "true" => Ok(true),
        "false" => Ok(false),
        other => Err(CapabilityManifestError::InvalidBool {
            line,
            key: key.to_string(),
            value: other.to_string(),
        }),
    }
}

fn invalid_value<T>(line: usize, key: &str, value: &str) -> Result<T, CapabilityManifestError> {
    Err(CapabilityManifestError::InvalidValue {
        line,
        key: key.to_string(),
        value: value.to_string(),
    })
}

fn is_valid_app_id(value: &str) -> bool {
    if value.is_empty() || value.starts_with('.') || value.ends_with('.') || !value.contains('.') {
        return false;
    }
    let mut previous_dot = false;
    for ch in value.chars() {
        match ch {
            '.' if previous_dot => return false,
            '.' => previous_dot = true,
            'A'..='Z' | 'a'..='z' | '0'..='9' | '_' | '-' => previous_dot = false,
            _ => return false,
        }
    }
    true
}

fn is_valid_restart_policy(value: &str) -> bool {
    matches!(value, "none" | "on-failure")
}

fn strip_comment(line: &str) -> &str {
    let mut in_quote = false;
    for (idx, ch) in line.char_indices() {
        match ch {
            '"' => in_quote = !in_quote,
            '#' if !in_quote => return &line[..idx],
            _ => {}
        }
    }
    line
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_native_manifest_subset() {
        let manifest = CapabilityManifest::parse(
            r#"
[app]
id = "org.kagiroi.demo.counter"
personality = "kagiroi-native"

[requires.display]
surface = "create"
window = "toplevel"
input = "none"

[requires.network]
mode = "none"

[requires.dbus]
mode = "none"
"#,
        )
        .unwrap();

        assert_eq!(manifest.app_id, "org.kagiroi.demo.counter");
        assert_eq!(manifest.personality, AppPersonality::KagiroiNative);
        assert!(manifest.display.as_ref().unwrap().requests_surface_create());
        assert!(!manifest.dbus_requests_any());
    }

    #[test]
    fn parses_linux_wayland_manifest_subset() {
        let manifest = CapabilityManifest::parse(
            r#"
[app]
id = "org.gtk.Demo4"
personality = "linux-wayland"

[requires.display]
protocol = "wayland"
xdg_shell = true
shm = true

[requires.dbus]
activation = "org.freedesktop.Application"
actions = true
"#,
        )
        .unwrap();

        assert_eq!(manifest.personality, AppPersonality::LinuxWayland);
        let display = manifest.display.as_ref().unwrap();
        assert!(display.requests_wayland_adapter());
        assert!(display.requests_window_toplevel());
        assert!(manifest.dbus_requests_any());
    }

    #[test]
    fn strict_rejects_unknown_section_and_key() {
        let unknown_section = CapabilityManifest::parse_strict(
            r#"
[app]
id = "org.kagiroi.demo.counter"
personality = "kagiroi-native"

[requires.storage]
read = []
"#,
        )
        .unwrap_err();
        assert_eq!(
            unknown_section,
            CapabilityManifestError::UnknownSection {
                line: 6,
                section: "requires.storage".to_string()
            }
        );

        let unknown_key = CapabilityManifest::parse_strict(
            r#"
[app]
id = "org.kagiroi.demo.counter"
personality = "kagiroi-native"
unexpected = "yes"
"#,
        )
        .unwrap_err();
        assert_eq!(
            unknown_key,
            CapabilityManifestError::UnknownKey {
                line: 5,
                section: "app",
                key: "unexpected".to_string()
            }
        );
    }

    #[test]
    fn lenient_keeps_existing_unknown_section_behavior() {
        let manifest = CapabilityManifest::parse(
            r#"
[app]
id = "org.kagiroi.demo.counter"
personality = "kagiroi-native"

[requires.storage]
read = []
"#,
        )
        .unwrap();

        assert_eq!(manifest.app_id, "org.kagiroi.demo.counter");
        assert_eq!(manifest.personality, AppPersonality::KagiroiNative);
    }

    #[test]
    fn strict_validates_app_id_personality_and_restart_policy() {
        let invalid_app_id = CapabilityManifest::parse_strict(
            r#"
[app]
id = "demo"
personality = "kagiroi-native"
"#,
        )
        .unwrap_err();
        assert_eq!(
            invalid_app_id,
            CapabilityManifestError::InvalidValue {
                line: 3,
                key: "id".to_string(),
                value: "demo".to_string()
            }
        );

        let invalid_personality = CapabilityManifest::parse_strict(
            r#"
[app]
id = "org.kagiroi.demo.counter"
personality = "gtk4"
"#,
        )
        .unwrap_err();
        assert_eq!(
            invalid_personality,
            CapabilityManifestError::UnsupportedPersonality {
                value: "gtk4".to_string()
            }
        );

        let invalid_restart = CapabilityManifest::parse_strict(
            r#"
[app]
id = "org.kagiroi.demo.counter"
personality = "kagiroi-native"

[spawn]
restart = "sometimes"
"#,
        )
        .unwrap_err();
        assert_eq!(
            invalid_restart,
            CapabilityManifestError::InvalidValue {
                line: 7,
                key: "restart".to_string(),
                value: "sometimes".to_string()
            }
        );
    }
}
