//! A selected musl libc is also its ELF interpreter. Enter it with the
//! original process stack so it creates its own TLS, libc and constructor
//! state. It runs only inside the same private CPU after explicit launch.
use super::dynamic::Module;
use super::*;

const BAD: &str = "invalid musl interpreter layout";

// Only a main linked to the sole explicit libc.so gets interpreter startup.
// A freestanding program selecting its own _start keeps the built-in linker.
pub(super) fn selected(modules: &[Module<'_>], libc: bool) -> Result<bool> {
    let main = &modules[0];
    if !libc
        || !matches!(main.obj.interpreter, Some(Interpreter::Musl))
        || !main
            .symbols
            .iter()
            .any(|s| s.name == "__libc_start_main" && s.value.is_none())
    {
        return Ok(false);
    }
    check(
        modules.len() == 2,
        "musl startup accepts only the selected libc.so",
    )?;
    let runtime = &modules[1];
    check(
        !main.search_path() && !runtime.search_path(),
        "musl library search paths are not supported",
    )?;
    let loader = &runtime.obj;
    runtime::check_layout(&main.obj, loader, BAD)?;
    for name in ["__libc_start_main", "__dls3", "_dl_debug_state"] {
        check(
            runtime.symbols.iter().any(|s| {
                s.exported
                    && s.kind == 2
                    && s.name == name
                    && s.value.is_some_and(|a| loader.executable(a))
            }),
            "expected a musl libc.so interpreter",
        )?;
    }

    Ok(true)
}
