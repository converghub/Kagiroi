#[path = "commands/command_hash.rs"]
mod command_hash;
#[path = "commands/note_commands.rs"]
mod note_commands;
use crate::shell::withheld_line::{
    GUEST_CODEX_AUTH_ARM_COMMAND_V1, OFFICIAL_CODEX_COLLABORATION_REDACTED,
    guest_codex_auth_arm_command, official_codex_collaboration_command, shell_presentation_line,
    withheld_text,
};
pub(crate) use note_commands::{NoteLine, note_line, note_result};

include!("commands/spawn_proc_control.rs");
include!("commands/builtins_autoscript.rs");
include!("commands/dispatch.rs");
include!("commands/reverse_isearch_surface.rs");
