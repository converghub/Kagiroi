// The GNU std uses fork/exec for a PATH-selected program with an explicit
// child search path. Accept only the compiler in this guest's signed seed.
fn get_version_and_date() -> Option<(Option<String>, Option<String>)> {
    let rustc = env::var("RUSTC").unwrap_or_else(|_| "rustc".to_string());
    if rustc != "rustc" && rustc != "/opt/kagiroi/rust/bin/rustc" {
        return None;
    }
    let output = Command::new("rustc")
        .env("PATH", "/opt/kagiroi/rust/bin")
        .args(&["--verbose", "--version"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    String::from_utf8(output.stdout)
        .ok()
        .map(|s| version_and_date_from_rustc_verbose_version(&s))
}
