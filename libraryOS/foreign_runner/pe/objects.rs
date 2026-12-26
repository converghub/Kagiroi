//! Win32 dispatcher objects in one PE process. The interpreter has one thread.
//! A wait may acquire immediately or poll. A wait that would block cannot be
//! fulfilled by another thread here, so it reports ERROR_NOT_SUPPORTED.
use super::*;

pub(super) const NAMES: &[&str] = &[
    "CreateEventA",
    "CreateEventW",
    "OpenEventA",
    "OpenEventW",
    "SetEvent",
    "ResetEvent",
    "CreateMutexA",
    "CreateMutexW",
    "OpenMutexA",
    "OpenMutexW",
    "ReleaseMutex",
    "CreateSemaphoreA",
    "CreateSemaphoreW",
    "OpenSemaphoreA",
    "OpenSemaphoreW",
    "ReleaseSemaphore",
    "WaitForSingleObject",
    "WaitForSingleObjectEx",
    "WaitForMultipleObjects",
    "WaitForMultipleObjectsEx",
    "DuplicateHandle",
    "CloseHandle",
];

type Win<T> = std::result::Result<T, u32>;
const NOT_FOUND: u32 = 2;
const ACCESS_DENIED: u32 = 5;
const INVALID_HANDLE: u32 = 6;
const NO_MEMORY: u32 = 8;
const NOT_SUPPORTED: u32 = 50;
const INVALID_PARAMETER: u32 = 87;
const INVALID_NAME: u32 = 123;
const NOT_OWNER: u32 = 288;
const TOO_MANY_POSTS: u32 = 298;
const NO_ACCESS: u32 = 998;
const ALREADY_EXISTS: u32 = 183;

const WAIT_TIMEOUT: u64 = 258;
const WAIT_FAILED: u64 = u32::MAX as u64;
const SYNCHRONIZE: u32 = 0x10_0000;
const MODIFY: u32 = 2;
const SAME_ACCESS: u32 = 2;
const CLOSE_SOURCE: u32 = 1;
const MAX_HANDLES: usize = 4096;
const MAX_WAIT: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Event,
    Mutex,
    Semaphore,
}

impl Kind {
    fn all(self) -> u32 {
        if self == Self::Mutex {
            0x1f0001
        } else {
            0x1f0003
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Event { manual: bool, set: bool },
    // A non-zero depth is owned by the only thread in this process.
    Mutex(u32),
    Semaphore { count: i32, max: i32 },
}

impl State {
    fn kind(self) -> Kind {
        match self {
            Self::Event { .. } => Kind::Event,
            Self::Mutex(_) => Kind::Mutex,
            Self::Semaphore { .. } => Kind::Semaphore,
        }
    }

    /// Compute the state *after* acquiring, without consuming a signal yet.
    fn acquired(self) -> Option<Self> {
        match self {
            Self::Event { manual, set: true } => Some(Self::Event {
                manual,
                set: manual,
            }),
            Self::Mutex(depth) => depth.checked_add(1).map(Self::Mutex),
            Self::Semaphore { count, max } if count > 0 => Some(Self::Semaphore {
                count: count - 1,
                max,
            }),
            _ => None,
        }
    }
}

struct Object {
    generation: u64,
    name: Option<String>,
    state: Cell<State>,
}

struct Handle {
    object: Rc<Object>,
    access: u32,
}

#[derive(Default)]
pub(super) struct Table {
    // Every issued value carries a unique generation, including after close.
    // Never wrap or alias the file and standard-stream handle ranges.
    issued: u64,
    entries: BTreeMap<u64, Handle>,
    names: BTreeMap<String, Rc<Object>>,
}

impl Table {
    fn issue(&mut self, object: Rc<Object>, access: u32) -> Win<u64> {
        if self.entries.len() >= MAX_HANDLES || self.issued >= 0x40000 {
            return Err(NO_MEMORY);
        }
        let value = 0x10_0000 + self.issued * 4;
        self.issued += 1;
        self.entries.insert(value, Handle { object, access });
        Ok(value)
    }

    pub(super) fn kind_name(&self, value: u64) -> Option<&'static str> {
        Some(match self.entries.get(&value)?.object.state.get().kind() {
            Kind::Event => "Event",
            Kind::Semaphore => "Semaphore",
            Kind::Mutex => "Mutant",
        })
    }
    pub(super) fn close(&mut self, value: u64) -> Win<()> {
        let handle = self.entries.remove(&value).ok_or(INVALID_HANDLE)?;
        // Outside insertion the name index and the handles are the only
        // owners. Last close removes the name before it can be opened again.
        if let Some(name) = &handle.object.name
            && Rc::strong_count(&handle.object) == 2
        {
            self.names.remove(name);
        }
        Ok(())
    }

    fn create(&mut self, name: Option<String>, initial: State) -> Win<(u64, u32)> {
        let kind = initial.kind();
        if let Some(key) = &name
            && self.names.contains_key(key)
        {
            return Ok((self.open(key, kind, kind.all())?, ALREADY_EXISTS));
        }
        if let State::Semaphore { count, max } = initial
            && (count < 0 || max <= 0 || count > max)
        {
            return Err(INVALID_PARAMETER);
        }
        let object = Rc::new(Object {
            generation: self.issued,
            name,
            state: Cell::new(initial),
        });
        let handle = self.issue(Rc::clone(&object), kind.all())?;
        if let Some(name) = &object.name {
            self.names.insert(name.clone(), object);
        }
        Ok((handle, 0))
    }

    fn open(&mut self, name: &str, kind: Kind, access: u32) -> Win<u64> {
        let object = self.names.get(name).ok_or(NOT_FOUND)?;
        if object.state.get().kind() != kind {
            return Err(INVALID_HANDLE);
        }
        if access & !kind.all() != 0 {
            return Err(ACCESS_DENIED);
        }
        self.issue(Rc::clone(object), access)
    }

    fn handle(&self, value: u64, kind: Option<Kind>, access: u32) -> Win<&Object> {
        let handle = self.entries.get(&value).ok_or(INVALID_HANDLE)?;
        if kind.is_some_and(|expected| handle.object.state.get().kind() != expected) {
            return Err(INVALID_HANDLE);
        }
        if access & !handle.access != 0 {
            return Err(ACCESS_DENIED);
        }
        Ok(&handle.object)
    }

    fn duplicate(
        &mut self,
        source: u64,
        desired: u32,
        options: u32,
        local_target: bool,
    ) -> Win<u64> {
        let handle = self.entries.get(&source).ok_or(INVALID_HANDLE)?;
        let access = if options & SAME_ACCESS == 0 {
            desired
        } else {
            handle.access
        };
        let result = if options & !(CLOSE_SOURCE | SAME_ACCESS) != 0 {
            Err(INVALID_PARAMETER)
        } else if !local_target {
            Err(NOT_SUPPORTED)
        } else if access & !handle.access != 0 {
            Err(ACCESS_DENIED)
        } else {
            self.issue(Rc::clone(&handle.object), access)
        };
        // DUPLICATE_CLOSE_SOURCE also closes on failure.
        if options & CLOSE_SOURCE != 0 {
            self.close(source)?;
        }
        result
    }

    pub(super) fn native_event(&self, h: u64, set: bool, output: u64) -> Win<()> {
        let state = &self.handle(h, Some(Kind::Event), MODIFY)?.state;
        let State::Event { manual, set: old } = state.get() else {
            return Err(INVALID_HANDLE);
        };
        if output != 0 {
            nt::put(output, &u32::from(old).to_le_bytes()).map_err(|_| NO_ACCESS)?;
        }
        state.set(State::Event { manual, set });
        Ok(())
    }
    fn event(&self, handle: u64, set: bool) -> Win<()> {
        self.native_event(handle, set, 0)
    }

    pub(super) fn release_mutex(&self, handle: u64) -> Win<()> {
        let state = &self.handle(handle, Some(Kind::Mutex), 0)?.state;
        let State::Mutex(depth) = state.get() else {
            return Err(INVALID_HANDLE);
        };
        state.set(State::Mutex(depth.checked_sub(1).ok_or(NOT_OWNER)?));
        Ok(())
    }

    pub(super) fn release_semaphore(
        &self,
        handle: u64,
        add: i32,
        output: impl FnOnce(i32) -> Win<()>,
    ) -> Win<()> {
        let state = &self.handle(handle, Some(Kind::Semaphore), MODIFY)?.state;
        let State::Semaphore { count, max } = state.get() else {
            return Err(INVALID_HANDLE);
        };
        if add <= 0 {
            return Err(INVALID_PARAMETER);
        }
        if add > max - count {
            return Err(TOO_MANY_POSTS);
        }
        output(count)?;
        state.set(State::Semaphore {
            count: count + add,
            max,
        });
        Ok(())
    }

    pub(super) fn wait(&self, handles: &[u64], all: bool, timeout: u32) -> Win<u64> {
        match self.try_wait(handles, all)? {
            Some(index) => Ok(index),
            None if timeout == 0 => Ok(WAIT_TIMEOUT),
            None => Err(NOT_SUPPORTED),
        }
    }

    fn try_wait(&self, handles: &[u64], all: bool) -> Win<Option<u64>> {
        if !(1..=MAX_WAIT).contains(&handles.len()) {
            return Err(INVALID_PARAMETER);
        }
        // Polling one object is common. No temporary heap allocations here.
        if let [value] = handles {
            let state = &self.handle(*value, None, SYNCHRONIZE)?.state;
            return Ok(state.get().acquired().map(|next| {
                state.set(next);
                0
            }));
        }
        // Validate the whole list even when the first object is signaled.
        // WaitAll rejects duplicate objects as well as duplicate handles.
        let mut seen = BTreeSet::new();
        let mut pending = Vec::with_capacity(handles.len());
        for &value in handles {
            let object = self.handle(value, None, SYNCHRONIZE)?;
            let key = if all { object.generation } else { value };
            if !seen.insert(key) {
                return Err(INVALID_PARAMETER);
            }
            pending.push((&object.state, object.state.get().acquired()));
        }
        if all && pending.iter().all(|(_, next)| next.is_some()) {
            for (state, next) in pending {
                if let Some(next) = next {
                    state.set(next);
                }
            }
            return Ok(Some(0));
        }
        if !all {
            for (index, (state, next)) in pending.into_iter().enumerate() {
                if let Some(next) = next {
                    state.set(next);
                    return Ok(Some(index as u64));
                }
            }
        }
        Ok(None)
    }
}

// Local names use the default namespace. Global names are distinct but still
// confined to this PE instance. Both A and W use the runner's Unicode policy.
fn object_name(address: u64, wide: bool) -> Win<Option<String>> {
    if address == 0 {
        return Ok(None);
    }
    let width = if wide { 2 } else { 1 };
    let mut bytes = Vec::new();
    for i in 0..260 {
        let mut unit = [0u8; 2];
        let ptr = address.checked_add((i * width) as u64).ok_or(NO_ACCESS)?;
        read(ptr, &mut unit[..width]).map_err(|_| NO_ACCESS)?;
        if unit != [0; 2] {
            bytes.extend_from_slice(&unit[..width]);
            continue;
        }
        let text = if wide {
            let units: Vec<_> = bytes
                .chunks_exact(2)
                .map(|x| u16::from_le_bytes([x[0], x[1]]))
                .collect();
            String::from_utf16(&units).map_err(|_| INVALID_NAME)?
        } else {
            String::from_utf8(bytes).map_err(|_| INVALID_NAME)?
        };
        let local = text.strip_prefix("Local\\");
        let body = local
            .or_else(|| text.strip_prefix("Global\\"))
            .unwrap_or(&text);
        if body.is_empty() || body.contains('\\') {
            return Err(INVALID_NAME);
        }
        return Ok(Some(local.unwrap_or(&text).to_owned()));
    }
    Err(INVALID_NAME)
}

impl Windows {
    pub(super) fn object_call(&mut self, sp: u64, name: &str) -> Result<Action> {
        let value = match self.dispatch_object(sp, name) {
            Ok(value) => value,
            Err(code) => {
                self.error = code;
                if name.starts_with("Wait") {
                    WAIT_FAILED
                } else {
                    0
                }
            }
        };
        self.complete(sp, value)
    }

    fn dispatch_object(&mut self, sp: u64, name: &str) -> Win<u64> {
        let (a, b, c, d) = (cpu::reg(1), cpu::reg(2), cpu::reg(8), cpu::reg(9));
        let wide = name.ends_with('W');
        let stack =
            |offset: u64| qword(sp.checked_add(offset).ok_or(NO_ACCESS)?).map_err(|_| NO_ACCESS);
        match name {
            "CreateEventA" | "CreateEventW" | "CreateMutexA" | "CreateMutexW"
            | "CreateSemaphoreA" | "CreateSemaphoreW" => {
                // Custom security attributes and inheritance need a process model.
                if a != 0 {
                    return Err(NOT_SUPPORTED);
                }
                let (addr, initial) = match name {
                    "CreateEventA" | "CreateEventW" => (
                        d,
                        State::Event {
                            manual: b as u32 != 0,
                            set: c as u32 != 0,
                        },
                    ),
                    "CreateMutexA" | "CreateMutexW" => (c, State::Mutex(u32::from(b as u32 != 0))),
                    _ => (
                        d,
                        State::Semaphore {
                            count: b as i32,
                            max: c as i32,
                        },
                    ),
                };
                let (handle, status) = self
                    .desktop
                    .objects
                    .create(object_name(addr, wide)?, initial)?;
                self.error = status;
                return Ok(handle);
            }
            "OpenEventA" | "OpenEventW" | "OpenMutexA" | "OpenMutexW" | "OpenSemaphoreA"
            | "OpenSemaphoreW" => {
                if b as u32 != 0 {
                    return Err(NOT_SUPPORTED);
                }
                let key = object_name(c, wide)?.ok_or(INVALID_PARAMETER)?;
                let kind = match name {
                    "OpenEventA" | "OpenEventW" => Kind::Event,
                    "OpenMutexA" | "OpenMutexW" => Kind::Mutex,
                    _ => Kind::Semaphore,
                };
                return self.desktop.objects.open(&key, kind, a as u32);
            }
            "SetEvent" | "ResetEvent" => self.desktop.objects.event(a, name == "SetEvent")?,
            "ReleaseMutex" => self.desktop.objects.release_mutex(a)?,
            "ReleaseSemaphore" => {
                self.desktop
                    .objects
                    .release_semaphore(a, b as i32, |previous| {
                        if c != 0 {
                            nt::put(c, &previous.to_le_bytes()).map_err(|_| NO_ACCESS)?;
                        }
                        Ok(())
                    })?
            }
            "CloseHandle" => self.desktop.objects.close(a)?,
            "DuplicateHandle" => {
                if a != u64::MAX {
                    return Err(NOT_SUPPORTED);
                }
                let local = c == u64::MAX && stack(48)? as u32 == 0;
                if winfile::is_file_handle(b) {
                    let handle = self.desktop.winfiles.duplicate(
                        b,
                        stack(40)? as u32,
                        stack(56)? as u32,
                        local,
                    )?;
                    if nt::put64(d, handle).is_err() {
                        self.desktop.winfiles.close(handle)?;
                        return Err(NO_ACCESS);
                    }
                    return Ok(1);
                }
                let handle = self.desktop.objects.duplicate(
                    b,
                    stack(40)? as u32,
                    stack(56)? as u32,
                    local,
                )?;
                if nt::put64(d, handle).is_err() {
                    self.desktop.objects.close(handle)?;
                    return Err(NO_ACCESS);
                }
            }
            // There is no APC producer in this single-thread runner.
            "WaitForSingleObject" | "WaitForSingleObjectEx" => {
                return self.desktop.objects.wait(&[a], false, b as u32);
            }
            "WaitForMultipleObjects" | "WaitForMultipleObjectsEx" => {
                let count = a as u32 as usize;
                if !(1..=MAX_WAIT).contains(&count) {
                    return Err(INVALID_PARAMETER);
                }
                let mut handles = [0; MAX_WAIT];
                for (index, value) in handles[..count].iter_mut().enumerate() {
                    let ptr = b.checked_add(index as u64 * 8).ok_or(NO_ACCESS)?;
                    *value = qword(ptr).map_err(|_| NO_ACCESS)?;
                }
                return self
                    .desktop
                    .objects
                    .wait(&handles[..count], c as u32 != 0, d as u32);
            }
            _ => return Err(NOT_SUPPORTED),
        }
        Ok(1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const AUTO: State = State::Event {
        manual: false,
        set: true,
    };
    const MANUAL: State = State::Event {
        manual: true,
        set: false,
    };

    #[test]
    fn named_objects_have_process_scope_and_last_close_lifetime() {
        let mut table = Table::default();
        let mut other = Table::default();
        let (first, code) = table.create(Some("Ready".into()), AUTO).unwrap();
        assert_eq!(code, 0);
        assert_eq!(other.open("Ready", Kind::Event, MODIFY), Err(NOT_FOUND));
        assert_eq!(table.open("ready", Kind::Event, MODIFY), Err(NOT_FOUND));
        assert_eq!(
            table.create(Some("Ready".into()), State::Mutex(0)),
            Err(INVALID_HANDLE)
        );
        let (alias, code) = table.create(Some("Ready".into()), MANUAL).unwrap();
        assert_eq!(code, ALREADY_EXISTS);
        assert_ne!(first, alias);
        table.close(first).unwrap();
        let setter = table.open("Ready", Kind::Event, MODIFY).unwrap();
        // The second creation's manual reset and initial state were ignored.
        assert_eq!(table.wait(&[alias], false, 0), Ok(0));
        assert_eq!(table.wait(&[alias], false, 0), Ok(WAIT_TIMEOUT));
        assert_eq!(table.wait(&[setter], false, 0), Err(ACCESS_DENIED));
        table.event(setter, true).unwrap();
        table.close(setter).unwrap();
        table.close(alias).unwrap();
        assert_eq!(table.open("Ready", Kind::Event, MODIFY), Err(NOT_FOUND));
        let (new, code) = table.create(Some("Ready".into()), MANUAL).unwrap();
        assert_eq!(code, 0);
        assert_ne!(new, first);
        assert_eq!(table.close(first), Err(INVALID_HANDLE));
        assert_eq!(table.wait(&[alias], false, 0), Err(INVALID_HANDLE));
        assert_eq!(table.wait(&[new], false, 0), Ok(WAIT_TIMEOUT));
    }

    #[test]
    fn wait_all_commits_once_and_only_when_every_object_is_ready() {
        let mut table = Table::default();
        let a = table.create(None, AUTO).unwrap().0;
        let m = table.create(None, State::Mutex(0)).unwrap().0;
        let s = table
            .create(None, State::Semaphore { count: 1, max: 2 })
            .unwrap()
            .0;
        let b = table.create(None, MANUAL).unwrap().0;
        let group = [a, m, s, b];
        assert_eq!(table.wait(&group, true, 0), Ok(WAIT_TIMEOUT));
        assert_eq!(table.wait(&group, true, 100), Err(NOT_SUPPORTED));
        assert_eq!(table.wait(&group, true, u32::MAX), Err(NOT_SUPPORTED));
        assert_eq!(table.release_mutex(m), Err(NOT_OWNER));
        table.event(b, true).unwrap();
        assert_eq!(table.wait(&group, true, u32::MAX), Ok(0));
        table.release_mutex(m).unwrap();
        assert_eq!(table.release_mutex(m), Err(NOT_OWNER));
        assert_eq!(table.wait(&[s, a], false, 0), Ok(WAIT_TIMEOUT));
        assert_eq!(table.wait(&[b], false, 0), Ok(0));
        assert_eq!(table.wait(&[b], false, 0), Ok(0));
        table.event(b, false).unwrap();
        assert_eq!(table.wait(&[b], false, 0), Ok(WAIT_TIMEOUT));
    }

    #[test]
    fn wait_any_validates_before_selecting_lowest_index() {
        let mut table = Table::default();
        let idle = table.create(None, MANUAL).unwrap().0;
        let a = table.create(None, AUTO).unwrap().0;
        let b = table.create(None, AUTO).unwrap().0;
        let alias = table.duplicate(a, 0, SAME_ACCESS, true).unwrap();
        assert_eq!(table.wait(&[], false, 0), Err(INVALID_PARAMETER));
        assert_eq!(
            table.wait(&[a; MAX_WAIT + 1], false, 0),
            Err(INVALID_PARAMETER)
        );
        assert_eq!(table.wait(&[a, 0x20_0000], false, 0), Err(INVALID_HANDLE));
        assert_eq!(table.wait(&[a, a], false, 0), Err(INVALID_PARAMETER));
        assert_eq!(table.wait(&[a, alias], true, 0), Err(INVALID_PARAMETER));
        let group = [idle, a, b];
        assert_eq!(table.wait(&group, false, 0), Ok(1));
        assert_eq!(table.wait(&group, false, 500), Ok(2));
        assert_eq!(table.wait(&group, false, 0), Ok(WAIT_TIMEOUT));
    }

    #[test]
    fn semaphore_checks_limits_and_commits_after_previous_count_write() {
        let mut table = Table::default();
        for (count, max) in [(-1, 3), (0, 0), (2, 1)] {
            assert_eq!(
                table.create(None, State::Semaphore { count, max }),
                Err(INVALID_PARAMETER)
            );
        }
        let s = table
            .create(None, State::Semaphore { count: 1, max: 2 })
            .unwrap()
            .0;
        assert_eq!(
            table.release_semaphore(s, 0, |_| unreachable!()),
            Err(INVALID_PARAMETER)
        );
        assert_eq!(
            table.release_semaphore(s, i32::MAX, |_| unreachable!()),
            Err(TOO_MANY_POSTS)
        );
        assert_eq!(
            table.release_semaphore(s, 1, |_| Err(NO_ACCESS)),
            Err(NO_ACCESS)
        );
        table
            .release_semaphore(s, 1, |previous| {
                assert_eq!(previous, 1);
                Ok(())
            })
            .unwrap();
        assert_eq!(table.wait(&[s], false, 0), Ok(0));
        assert_eq!(table.wait(&[s], false, 0), Ok(0));
        assert_eq!(table.wait(&[s], false, 0), Ok(WAIT_TIMEOUT));
    }

    #[test]
    fn recursive_mutex_belongs_to_thread_across_aliases() {
        let mut table = Table::default();
        let m = table.create(None, State::Mutex(1)).unwrap().0;
        assert_eq!(table.event(m, true), Err(INVALID_HANDLE));
        assert_eq!(table.wait(&[m], false, 0), Ok(0));
        let alias = table
            .duplicate(m, 0, SAME_ACCESS | CLOSE_SOURCE, true)
            .unwrap();
        assert_eq!(table.release_mutex(m), Err(INVALID_HANDLE));
        table.release_mutex(alias).unwrap();
        table.release_mutex(alias).unwrap();
        assert_eq!(table.release_mutex(alias), Err(NOT_OWNER));
    }

    #[test]
    fn duplicate_is_limited_and_close_source_applies_to_failures() {
        let mut table = Table::default();
        let h = table.create(Some("key".into()), AUTO).unwrap().0;
        let read_only = table.duplicate(h, SYNCHRONIZE, 0, true).unwrap();
        assert_eq!(table.event(read_only, false), Err(ACCESS_DENIED));
        assert_eq!(
            table.duplicate(read_only, MODIFY, CLOSE_SOURCE, true),
            Err(ACCESS_DENIED)
        );
        assert_eq!(table.close(read_only), Err(INVALID_HANDLE));
        assert_eq!(
            table.duplicate(h, 0, CLOSE_SOURCE, false),
            Err(NOT_SUPPORTED)
        );
        assert_eq!(table.open("key", Kind::Event, MODIFY), Err(NOT_FOUND));
    }

    #[test]
    fn exhausted_generations_never_wrap_or_publish_a_name() {
        let mut table = Table {
            issued: 0x3ffff,
            ..Table::default()
        };
        let (last, _) = table.create(None, AUTO).unwrap();
        assert_eq!(last, 0x1f_fffc);
        table.close(last).unwrap();
        assert_eq!(table.create(Some("final".into()), AUTO), Err(NO_MEMORY));
        assert_eq!(table.open("final", Kind::Event, MODIFY), Err(NOT_FOUND));
    }
}
