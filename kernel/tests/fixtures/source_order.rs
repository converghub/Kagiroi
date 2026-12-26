//! Order of the steps in a Kernel function the host cannot run.

/// Each of `steps` occurs, and they first occur in this order, in the body of
/// `signature` in `kernel/src/<file>`. Layout (white space, a trailing comma)
/// does not count.
pub fn in_order(file: &str, signature: &str, steps: &[&str]) {
    let path = format!("{}/src/{file}", env!("CARGO_MANIFEST_DIR"));
    let source = std::fs::read_to_string(&path).unwrap_or_else(|error| panic!("{path}: {error}"));
    let (before, after) = source
        .split_once(signature)
        .unwrap_or_else(|| panic!("{file}: {signature}"));
    let line = before.rsplit('\n').next().unwrap();
    let indent = &line[..line.len() - line.trim_start().len()];
    let body = after.split_once(&format!("\n{indent}}}\n")).unwrap().0;
    let flat = |text: &str| {
        let text: String = text.split_whitespace().collect();
        text.replace(",)", ")")
    };
    let body = flat(body);
    let mut last = 0;
    for step in steps {
        let at = body
            .find(&flat(step))
            .unwrap_or_else(|| panic!("{file}: {signature}: no {step}"));
        assert!(last <= at, "{file}: {signature}: {step} comes too early");
        last = at;
    }
}
