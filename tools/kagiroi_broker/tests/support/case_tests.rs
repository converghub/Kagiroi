//! One `#[test]` per case of a former single-test case loop, so libtest runs
//! independent cases on its own threads instead of one after another.
//!
//! `case_tests!(module, runner, [a, b, c])` declares `mod module` (named after
//! the former test, so its name stays a libtest filter for every case) with one
//! `#[test]` per case that calls `runner("a")` in the invoking module, and
//! `module::CASES`, the declared case names in declaration order. A case name
//! is an identifier, so a duplicate is a compile error and each declared case
//! runs exactly once per test-binary run. Each case prints
//! `CASE <module>::<case> elapsed_ms=<n>` (a host diagnostic, captured by
//! libtest unless `--nocapture`).

macro_rules! case_tests {
    ($module:ident, $runner:ident, [$($case:ident),+ $(,)?]) => {
        mod $module {
            #[allow(dead_code)]
            pub(super) const CASES: &[&str] = &[$(stringify!($case)),+];
            $(
                #[test]
                fn $case() {
                    $crate::case_tests::timed(stringify!($module), stringify!($case), || {
                        super::$runner(stringify!($case))
                    });
                }
            )+
        }
    };
}

pub fn timed(module: &str, case: &str, run: impl FnOnce()) {
    let started = std::time::Instant::now();
    run();
    println!(
        "CASE {module}::{case} elapsed_ms={}",
        started.elapsed().as_millis()
    );
}
