//! Only reviewed, deterministic line processors belong here. A new
//! response grammar or an external effect needs its own recovery proof.
use libos_common::app_net_grant::dawn_run::PYTHON;

// Match the interpreter in the reviewed rootfs as well as the whole argv.
pub(super) const PYTHON_IMAGE: &str =
    "304aa87a76ebb13fd22d253ac157f14980ff2cdb23e6274f3b045571405e07dc";

/// Match the *whole* resolved ordinary command and pinned interpreter.
/// Failing this check leaves the existing launcher in charge.
pub(super) fn automatic(
    words: &[alloc::string::String],
    image: &str,
    tty: bool,
    emit: bool,
) -> bool {
    if tty || emit || image != PYTHON_IMAGE {
        return false;
    }
    let args = words
        .iter()
        .map(alloc::string::String::as_str)
        .collect::<alloc::vec::Vec<_>>();
    let command = [
        PYTHON,
        "-I",
        "-S",
        "-B",
        "-u",
        "-m",
        "json.tool",
        "--json-lines",
        "--compact",
    ];
    matches!(args.strip_prefix(&command), Some([] | ["--sort-keys"]))
        && libos_common::app_net_grant::row_for_run_words(&args).is_none()
}

pub(super) const AUTOMATIC: &str = include_str!("automatic.py");
pub(super) const AUTOMATIC_BOOTSTRAP: &str = concat!(
    include_str!("automatic_connect.py"),
    "\n",
    include_str!("bootstrap.py")
);
