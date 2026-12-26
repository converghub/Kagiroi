use super::*;
use std::cell::Cell;
use std::collections::BTreeSet;

/// A process whose thread count, environment and handoff descriptors are a
/// fixture.
struct Fixture {
    threads: Vec<usize>,
    observed: Cell<usize>,
    env: BTreeSet<String>,
    retired: bool,
}

impl Fixture {
    fn new(threads: &[usize], env: &[&str]) -> Self {
        Self {
            threads: threads.to_vec(),
            observed: Cell::new(0),
            env: env.iter().map(|name| name.to_string()).collect(),
            retired: false,
        }
    }
}

impl Process for Fixture {
    type Descriptor = ();
    fn take_descriptor(&mut self) -> Result<(), SourceContextError> {
        assert!(self.retired);
        Ok(())
    }

    fn threads(&self) -> Result<usize, SourceContextError> {
        assert!(self.retired, "threads observed before 197/196 were retired");
        let index = self.observed.get();
        self.observed.set(index + 1);
        Ok(self.threads[index.min(self.threads.len() - 1)])
    }
    fn var(&self, name: &str) -> Option<OsString> {
        self.env
            .contains(name)
            .then(|| OsString::from(format!("fd:197,sha256:{}", "a".repeat(64))))
    }
    fn remove(&mut self, name: &str) {
        let last = (self.observed.get() - 1).min(self.threads.len() - 1);
        assert_eq!(
            self.threads[last], 1,
            "removed {name} without observing one thread"
        );
        self.env.remove(name);
    }
    fn retire_handoff_descriptors(&mut self) {
        self.retired = true;
    }
}

/// No handoff: nothing to verify or remove; the caller resolves its own
/// declaration. The descriptors are still retired.
#[test]
fn no_handoff_is_not_a_refusal() {
    let mut process = Fixture::new(&[2], &["OTHER"]);
    let entry = resolve_with(&mut process, |_, _| -> Result<(), _> {
        panic!("no descriptor to resolve")
    })
    .unwrap();
    assert!(matches!(entry, Entry::NoHandoff));
    assert!(process.retired);
    assert_eq!(process.observed.get(), 0);
}

/// More than one thread, before or after the resolution, with a descriptor:
/// nothing is removed and the entry refuses with its own code (before: the
/// resolution does not run). 197/196 are retired first in every case.
#[test]
fn another_thread_refuses_the_entry_without_touching_the_environment() {
    for threads in [&[2][..], &[1, 2][..]] {
        let mut process = Fixture::new(threads, &[DESCRIPTOR_ENV]);
        let mut ran = false;
        let error = resolve_with(&mut process, |_, _| {
            ran = true;
            Ok(())
        })
        .unwrap_err();
        assert_eq!(error.code(), ErrorCode::EntryNotSingleThreaded, "{error}");
        assert_eq!(
            error.code().as_str(),
            "source_context_entry_not_single_threaded"
        );
        assert_eq!(ran, threads.len() > 1);
        assert_eq!(process.env.len(), 1);
        assert!(process.retired);
    }
}
