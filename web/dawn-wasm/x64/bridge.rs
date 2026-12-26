//! WebAssembly boundary of the shared console. Only the Worker can see this
//! linear memory. The foreign program accesses the CPU's separate, checked
//! virtual address space. Each call consumes the previous stage.
use crate::app::{
    CTYPE_BYTES, InputFile, LIMIT, Library, MAX_ARG_BYTES, MAX_ARGS, MAX_BUNDLE, MAX_FILE_BYTES,
    MAX_FILES, MAX_IMAGE, MAX_INPUT_BYTES, MAX_LIBRARIES, MAX_NAME, Output, Selection, Session,
    Step,
};
use std::cell::RefCell;

#[derive(Default)]
enum Bridge {
    #[default]
    Empty,
    Image {
        memory: Vec<u8>,
        split: usize,
        arguments: Vec<u8>,
        inputs: Vec<(usize, Vec<u8>)>,
        input_budget: usize,
        ctype: Option<Vec<u8>>,
        libraries: Vec<(usize, Vec<u8>)>,
        remaining: usize,
    },
    Running {
        program: Session,
        unavailable: Vec<u8>,
        random: Vec<u8>,
    },
    Done {
        output: Output,
        missing: Vec<u8>,
    },
    Failed(String),
}

thread_local! {
    static BRIDGE: RefCell<Bridge> = const {RefCell::new(Bridge::Empty)};
}

// Header is the image, followed by the input and a fresh 16-byte seed.
#[unsafe(no_mangle)]
pub extern "C" fn app_allocate(length: usize, input: usize) -> *mut u8 {
    BRIDGE.with_borrow_mut(|b| {
        if !matches!(b, Bridge::Empty) || !(64..=MAX_IMAGE).contains(&length) || input > LIMIT {
            return std::ptr::null_mut();
        }
        let mut memory = vec![0; length + input + 16];
        let address = memory.as_mut_ptr();
        *b = Bridge::Image {
            memory,
            split: length,
            arguments: Vec::new(),
            inputs: Vec::new(),
            input_budget: MAX_INPUT_BYTES,
            ctype: None,
            libraries: Vec::new(),
            remaining: MAX_BUNDLE - length,
        };
        address
    })
}

// The Worker fills the ASCII name followed by the original file. Never
// retain a pointer from JS, and account for all bytes before allocating.
#[unsafe(no_mangle)]
pub extern "C" fn app_library(name: usize, length: usize) -> *mut u8 {
    BRIDGE.with_borrow_mut(|b| {
        let Bridge::Image {
            libraries,
            remaining,
            ..
        } = b
        else {
            return std::ptr::null_mut();
        };
        if !(1..=MAX_NAME).contains(&name)
            || !(64..=MAX_IMAGE).contains(&length)
            || length > *remaining
            || libraries.len() >= MAX_LIBRARIES
        {
            *b = Bridge::Failed("invalid library size or count".into());
            return std::ptr::null_mut();
        }
        let mut memory = vec![0; name + length];
        let address = memory.as_mut_ptr();
        libraries.push((name, memory));
        *remaining -= length;
        address
    })
}

// User-chosen inputs have their own namespace and budget, including
// empty files. They can never satisfy a dynamic library dependency.
#[unsafe(no_mangle)]
pub extern "C" fn app_file(name: usize, length: usize) -> *mut u8 {
    BRIDGE.with_borrow_mut(|b| {
        let Bridge::Image {
            inputs,
            input_budget,
            remaining,
            ..
        } = b
        else {
            return std::ptr::null_mut();
        };
        if !(1..=MAX_NAME).contains(&name)
            || inputs.len() >= MAX_FILES
            || length > MAX_FILE_BYTES
            || length > *input_budget
            || length > *remaining
        {
            *b = Bridge::Failed("invalid input file size or count".into());
            return std::ptr::null_mut();
        }
        let mut memory = vec![0; name + length];
        let address = memory.as_mut_ptr();
        inputs.push((name, memory));
        *input_budget -= length;
        *remaining -= length;
        address
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn app_ctype(length: usize) -> *mut u8 {
    BRIDGE.with_borrow_mut(|b| {
        let Bridge::Image {
            ctype, remaining, ..
        } = b
        else {
            return std::ptr::null_mut();
        };
        if length != CTYPE_BYTES || length > *remaining || ctype.is_some() {
            *b = Bridge::Failed("invalid LC_CTYPE size or count".into());
            return std::ptr::null_mut();
        }
        *remaining -= length;
        ctype.insert(vec![0u8; length]).as_mut_ptr()
    })
}

// NUL-terminated UTF-8 strings. No quoting, expansion or environment.
#[unsafe(no_mangle)]
pub extern "C" fn app_arguments(bytes: usize) -> *mut u8 {
    BRIDGE.with_borrow_mut(|b| {
        let Bridge::Image { arguments, .. } = b else {
            return std::ptr::null_mut();
        };
        if !(1..=MAX_ARG_BYTES).contains(&bytes) || !arguments.is_empty() {
            *b = Bridge::Failed("invalid arguments".into());
            return std::ptr::null_mut();
        }
        arguments.resize(bytes, 0);
        arguments.as_mut_ptr()
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn app_load(cached: bool) -> u32 {
    BRIDGE.with_borrow_mut(|b| {
        let Bridge::Image {
            memory,
            split,
            arguments,
            ctype,
            inputs,
            libraries,
            ..
        } = std::mem::take(b)
        else {
            return 0;
        };
        let (data, seed) = memory.split_at(memory.len() - 16);
        let (image, input) = data.split_at(split);
        let mut files = Vec::with_capacity(libraries.len());
        for (len, storage) in &libraries {
            let (key, image) = storage.split_at(*len);
            let Ok(name) = std::str::from_utf8(key) else {
                *b = Bridge::Failed("invalid library name".into());
                return 0;
            };
            files.push(Library { name, image });
        }
        let mut snapshots = Vec::with_capacity(inputs.len());
        for (len, storage) in &inputs {
            let (key, data) = storage.split_at(*len);
            let Ok(name) = std::str::from_utf8(key) else {
                *b = Bridge::Failed("invalid input file name".into());
                return 0;
            };
            snapshots.push(InputFile { name, data });
        }
        let mut args = Vec::new();
        if !arguments.is_empty() {
            let Some(values) = std::str::from_utf8(&arguments)
                .ok()
                .and_then(|s| s.strip_suffix('\0'))
            else {
                *b = Bridge::Failed("invalid UTF-8 arguments".into());
                return 0;
            };
            args.extend(values.split('\0').take(MAX_ARGS + 1));
        }
        match Session::load(
            image,
            input,
            seed.try_into().unwrap(),
            cached,
            Selection {
                libraries: &files,
                args: &args,
                files: &snapshots,
                ctype: ctype.as_deref(),
            },
        ) {
            Ok(program) => {
                let kind = if program.kind() == "ELF64" { 1 } else { 2 };
                *b = Bridge::Running {
                    unavailable: program.unsupported_imports().join("\n").into_bytes(),
                    program,
                    random: vec![],
                };
                kind
            }
            Err(e) => {
                *b = Bridge::Failed(e);
                0
            }
        }
    })
}

// 0=exit, 1=request for random bytes, -1=terminal error.
#[unsafe(no_mangle)]
pub extern "C" fn app_run() -> i32 {
    BRIDGE.with_borrow_mut(|b| {
        let Bridge::Running {
            mut program,
            mut random,
            unavailable,
        } = std::mem::take(b)
        else {
            return -1;
        };
        let result = match program.run(&random) {
            Ok(Step::Random(n)) => {
                random.resize(n, 0);
                *b = Bridge::Running {
                    program,
                    random,
                    unavailable,
                };
                return 1;
            }
            Ok(Step::Exit) => program.finish(),
            Err(e) => Err(e),
        };
        match result {
            Ok(output) => {
                let missing = output
                    .unsupported
                    .iter()
                    .flat_map(|v| v.to_le_bytes())
                    .collect();
                *b = Bridge::Done { output, missing };
                0
            }
            Err(e) => {
                *b = Bridge::Failed(e);
                -1
            }
        }
    })
}

impl Bridge {
    fn bytes(&self, which: u32) -> &[u8] {
        match (self, which) {
            (Self::Failed(why), 0) => why.as_bytes(),
            (Self::Done { output, .. }, 1) => &output.stdout,
            (Self::Done { output, .. }, 2) => &output.stderr,
            (Self::Done { missing, .. }, 3) => missing,
            (Self::Running { random, .. }, 4) => random,
            (Self::Running { unavailable, .. }, 5) => unavailable,
            _ => &[],
        }
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn app_bytes(which: u32) -> *const u8 {
    BRIDGE.with_borrow_mut(|b| match (b, which) {
        (Bridge::Running { random, .. }, 4) => random.as_mut_ptr(),
        (other, _) => other.bytes(which).as_ptr(),
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn app_length(which: u32) -> usize {
    BRIDGE.with_borrow(|b| b.bytes(which).len())
}

#[unsafe(no_mangle)]
pub extern "C" fn app_status() -> u32 {
    BRIDGE.with_borrow(|b| {
        if let Bridge::Done { output, .. } = b {
            output.status
        } else {
            u32::MAX
        }
    })
}
#[unsafe(no_mangle)]
pub extern "C" fn app_calls() -> u32 {
    BRIDGE.with_borrow(|b| {
        if let Bridge::Done { output, .. } = b {
            output.api_calls
        } else {
            0
        }
    })
}
