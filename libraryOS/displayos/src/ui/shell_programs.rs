//! Runs the programs behind custom panels.
//!
//! A custom panel may name a program file (`program: ratio.hex`). Once per
//! sample each such program is given the system's values and asked for the
//! outputs its panel shows; the results go into the snapshot, where the
//! renderer reads them like any other value.
//!
//! The file is read when a panel that names it takes effect, and what it
//! held then stays the panel's program (`ui::shell::programs`). It is loaded
//! anew with every composition put into effect. One that cannot be loaded,
//! traps or runs out of fuel stays stopped and its panel says why; `shell
//! reload` reads the files again.
//! The runtime bounds what a program can cost (`kwasmrt::wasmi_panel`): it
//! can read the values it is given and return numbers, nothing else.

use crate::ui::shell::{
    SHELL_CUSTOM_PANELS, ShellConfigV1, ShellProgramStateV1, ShellProgramV1, ShellSnapshotV1,
};
use alloc::{format, string::String, vec::Vec};

/// A program's file as the shell's file system holds it.
pub fn read(file: &str) -> Option<Vec<u8>> {
    let bytes = libos_common::fs::global_fs().read_all(file).ok()?;
    Some(bytes.as_slice().to_vec())
}

/// Writes a program that came back from the disk as its file again, in the
/// form that can be read and typed. A file that is there stays.
pub fn put_back(file: &str, module: &[u8]) {
    use core::fmt::Write as _;
    let fs = libos_common::fs::global_fs();
    if fs.read_all(file).is_ok() {
        return;
    }
    let mut hex = String::new();
    for byte in module {
        let _ = write!(hex, "{byte:02x}");
    }
    let _ = fs.write_all(file, hex.as_bytes());
}

/// Whether `file` holds a program a panel can run; why not, when it does
/// not. A build without the runtime can only say whether it is a module.
pub fn check(file: &str) -> Result<(), String> {
    let bytes = read(file).ok_or_else(|| {
        format!("{file} がありません。fs write か run <コマンド> > {file} で置いてください")
    })?;
    let module =
        crate::ui::shell::shell_program_module(&bytes).ok_or_else(|| not_a_module(file))?;
    check_module(file, &module)
}

fn not_a_module(file: &str) -> String {
    format!("{file} は WebAssembly でも、その 16 進表記でもありません")
}

/// `check` for what the file called `file` would hold.
pub fn check_module(file: &str, module: &[u8]) -> Result<(), String> {
    if !module.starts_with(b"\0asm") {
        return Err(not_a_module(file));
    }
    #[cfg(feature = "shell-wasm-panels")]
    if let Err(error) = kwasmrt::wasmi_panel::PanelProgram::load(module) {
        use kwasmrt::wasmi_panel::PanelProgramError as E;
        return Err(match error {
            E::TooLarge => format!("{file} は 64 KiB を超えています"),
            E::MissingExport => {
                format!("{file} に panel_value: (i32) -> i64 の export がありません")
            }
            _ => format!(
                "{file} は動かせません。import は shell.value だけ、memory は 1 page（64 KiB）までです"
            ),
        });
    }
    Ok(())
}

/// Samples the program of every custom panel that has one.
#[cfg(not(feature = "shell-wasm-panels"))]
pub fn sample(
    cfg: &ShellConfigV1,
    _snap: &ShellSnapshotV1,
) -> [ShellProgramV1; SHELL_CUSTOM_PANELS] {
    core::array::from_fn(|slot| {
        let mut out = ShellProgramV1::OFF;
        if !cfg.custom[slot].program.is_empty() {
            out.state = ShellProgramStateV1::Unavailable;
        }
        out
    })
}

#[cfg(feature = "shell-wasm-panels")]
pub use runtime::sample;

#[cfg(feature = "shell-wasm-panels")]
mod runtime {
    use super::*;
    use crate::ui::shell::{ShellCodeV1, ShellValueSourceV1};

    // What `shell sources --json` says is what the runtime does.
    const _: () = {
        use crate::ui::shell::{
            SHELL_PROGRAM_FUEL, SHELL_PROGRAM_MEMORY_MAX, SHELL_PROGRAM_MODULE_MAX,
        };
        use kwasmrt::wasmi_panel as runtime;
        assert!(SHELL_PROGRAM_MODULE_MAX == runtime::PANEL_MODULE_MAX_BYTES);
        assert!(SHELL_PROGRAM_MEMORY_MAX == runtime::PANEL_MEMORY_MAX_BYTES);
        assert!(SHELL_PROGRAM_FUEL == runtime::PANEL_FUEL_PER_SAMPLE);
    };
    use kwasmrt::wasmi_panel::{PANEL_INPUTS_MAX, PanelProgram};

    const _: () = assert!(ShellValueSourceV1::ALL.len() <= PANEL_INPUTS_MAX);
    const _: () =
        assert!(crate::ui::shell::SHELL_PROGRAM_OUTPUTS == kwasmrt::wasmi_panel::PANEL_OUTPUTS);

    struct Slot {
        /// The program and composition generation this slot was loaded for.
        code: ShellCodeV1,
        generation: u64,
        program: Option<PanelProgram>,
        state: ShellProgramStateV1,
    }

    impl Slot {
        const EMPTY: Self = Self {
            code: ShellCodeV1::NONE,
            generation: 0,
            program: None,
            state: ShellProgramStateV1::Off,
        };
    }

    static SLOTS: crate::util::sync::Mutex<[Slot; SHELL_CUSTOM_PANELS]> =
        crate::util::sync::Mutex::new([Slot::EMPTY, Slot::EMPTY, Slot::EMPTY]);

    fn load(file: &str, code: ShellCodeV1) -> (Option<PanelProgram>, ShellProgramStateV1) {
        if code.is_none() {
            return (None, ShellProgramStateV1::Missing);
        }
        let Some(module) = crate::ui::shell::shell_program(code) else {
            // Still on its way from the disk (`ui::shell_store`).
            return (None, ShellProgramStateV1::Off);
        };
        match PanelProgram::load(&module) {
            Ok(program) => (Some(program), ShellProgramStateV1::Ok),
            Err(error) => {
                crate::serial_println!("[SHELL][PROGRAM] refused file={} reason={:?}", file, error);
                (None, ShellProgramStateV1::Refused)
            }
        }
    }

    pub fn sample(
        cfg: &ShellConfigV1,
        snap: &ShellSnapshotV1,
    ) -> [ShellProgramV1; SHELL_CUSTOM_PANELS] {
        let generation = crate::ui::shell::shell_config_generation();
        let inputs = ShellValueSourceV1::ALL.map(|source| source.raw(snap));
        let mut slots = SLOTS.lock();
        core::array::from_fn(|at| {
            let (slot, panel) = (&mut slots[at], &cfg.custom[at]);
            if panel.program.is_empty() {
                *slot = Slot::EMPTY;
                return ShellProgramV1::OFF;
            }
            if slot.code != panel.code
                || slot.generation != generation
                || slot.state == ShellProgramStateV1::Off
            {
                let (program, state) = load(panel.program.as_str(), panel.code);
                *slot = Slot {
                    code: panel.code,
                    generation,
                    program,
                    state,
                };
            }
            let mut out = ShellProgramV1::OFF;
            if let Some(program) = slot.program.as_mut() {
                match program.sample(&inputs, panel.wanted_outputs()) {
                    Ok(values) => out.values = values,
                    Err(error) => {
                        crate::serial_println!(
                            "[SHELL][PROGRAM] stopped file={} reason={:?}",
                            panel.program.as_str(),
                            error
                        );
                        slot.program = None;
                        slot.state = ShellProgramStateV1::Failed;
                    }
                }
            }
            out.state = slot.state;
            out
        })
    }
}
