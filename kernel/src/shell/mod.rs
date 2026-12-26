mod arch;

use crate::drivers::console::{CombinedConsole, Console};
use crate::drivers::log::Color;
use crate::info;

pub fn run_shell() -> ! {
    info!("Shell started");

    let mut console = CombinedConsole::new();
    let _white = Color {
        r: 255,
        g: 255,
        b: 255,
    };

    console.write_str_colored("Kagiroi kernel diagnostic shell", _white, None);
    let _ = console.new_line();
    console.write_str_colored(
        "Interactive input decoding is handled by DisplayOS/libOS.",
        _white,
        None,
    );
    let _ = console.new_line();
    console.write_str_colored(
        "Kernel delivers raw input bytes and diagnostics only.",
        _white,
        None,
    );
    let _ = console.new_line();
    console.hide_cursor();

    loop {
        arch::halt_cpu();
    }
}
