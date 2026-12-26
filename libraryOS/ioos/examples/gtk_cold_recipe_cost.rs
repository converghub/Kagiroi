//! Bounded actual-recipe allocation observation, never a guest timing claim.
use std::alloc::{GlobalAlloc, Layout, System};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use ioos::oci::gtk_cold_search119 as cold;
use sha2::{Digest, Sha256};

struct Meter;
static LIVE: AtomicUsize = AtomicUsize::new(0);
static ACTIVE: AtomicBool = AtomicBool::new(false);
static PEAK: AtomicUsize = AtomicUsize::new(0);
static LARGEST: AtomicUsize = AtomicUsize::new(0);
static REQUESTS: AtomicUsize = AtomicUsize::new(0);
unsafe impl GlobalAlloc for Meter {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let pointer = unsafe { System.alloc(layout) };
        if !pointer.is_null() {
            let live = LIVE.fetch_add(layout.size(), Ordering::Relaxed) + layout.size();
            if ACTIVE.load(Ordering::Relaxed) {
                PEAK.fetch_max(live, Ordering::Relaxed);
                LARGEST.fetch_max(layout.size(), Ordering::Relaxed);
                REQUESTS.fetch_add(1, Ordering::Relaxed);
            }
        }
        pointer
    }
    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        LIVE.fetch_sub(layout.size(), Ordering::Relaxed);
        unsafe { System.dealloc(pointer, layout) };
    }
    // The default realloc allocates, copies and then frees, as the native
    // service heap does. System::realloc could hide the transient old buffer.
}
#[global_allocator]
static ALLOCATOR: Meter = Meter;

struct Cost {
    peak: usize,
    retained: usize,
    largest: usize,
    requests: usize,
}
fn measure<T>(run: impl FnOnce() -> T) -> (T, Cost) {
    let before = LIVE.load(Ordering::Relaxed);
    PEAK.store(before, Ordering::Relaxed);
    LARGEST.store(0, Ordering::Relaxed);
    REQUESTS.store(0, Ordering::Relaxed);
    ACTIVE.store(true, Ordering::Relaxed);
    let result = run();
    ACTIVE.store(false, Ordering::Relaxed);
    let cost = Cost {
        peak: PEAK.load(Ordering::Relaxed) - before,
        retained: LIVE.load(Ordering::Relaxed) - before,
        largest: LARGEST.load(Ordering::Relaxed),
        requests: REQUESTS.load(Ordering::Relaxed),
    };
    (result, cost)
}
fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    use std::fmt::Write;
    for byte in bytes {
        write!(&mut out, "{byte:02x}").unwrap();
    }
    out
}
fn digest(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}
fn main() {
    let args: Vec<_> = std::env::args_os().collect();
    assert_eq!(args.len(), 2, "one explicit rootfs path required");
    let mut file = File::open(&args[1]).unwrap();
    assert!(file.metadata().unwrap().len() <= 512 * 1024 * 1024);
    let mut hasher = Sha256::new();
    let mut buffer = [0; 65536];
    loop {
        let count = file.read(&mut buffer).unwrap();
        if count == 0 {
            break;
        }
        hasher.update(&buffer[..count]);
    }
    let rootfs_sha = hex(&hasher.finalize());
    assert_eq!(
        rootfs_sha,
        "bf04d6748956e706cf93cd43371c1920d7a3025cb339b0c469c7960263f584a8"
    );
    let required = [
        libos_common::gtk_cold_capture::RUN_PATH,
        cold::DSO_PATH,
        ioos::oci::sealed_kernel_config::GTK_ENTRY_PATH,
    ];
    let mut files: [Option<Vec<u8>>; 3] = [None, None, None];
    let mut offset = 0u64;
    for _ in 0..16384 {
        file.seek(SeekFrom::Start(offset)).unwrap();
        let mut header = [0; 110];
        file.read_exact(&mut header).unwrap();
        assert_eq!(&header[..6], b"070701");
        let field = |at| {
            usize::from_str_radix(std::str::from_utf8(&header[at..at + 8]).unwrap(), 16).unwrap()
        };
        let (length, name_length) = (field(54), field(94));
        assert!((1..=4096).contains(&name_length));
        let mut name = vec![0; name_length];
        file.read_exact(&mut name).unwrap();
        assert_eq!(name.pop(), Some(0));
        let name = std::str::from_utf8(&name).unwrap();
        let body = (offset + 110 + name_length as u64).div_ceil(4) * 4;
        if name == "TRAILER!!!" {
            break;
        }
        for (index, wanted) in required.iter().enumerate() {
            if name.trim_start_matches("./") == wanted.trim_start_matches('/') {
                assert!(files[index].is_none() && length <= 16 * 1024 * 1024);
                file.seek(SeekFrom::Start(body)).unwrap();
                let mut bytes = vec![0; length];
                file.read_exact(&mut bytes).unwrap();
                files[index] = Some(bytes);
            }
        }
        offset = (body + length as u64).div_ceil(4) * 4;
    }
    let files = files.map(Option::unwrap);
    let read = |path: &str| {
        let index = required.iter().position(|wanted| *wanted == path)?;
        let mut bytes = Vec::new();
        // Same 4KiB Vec growth as the production kernel-rootfs reader.
        for part in files[index].chunks(4096) {
            bytes.extend_from_slice(part);
        }
        Some(bytes)
    };
    let fixture_bytes: usize = files.iter().map(Vec::len).sum();
    let before = LIVE.load(Ordering::Relaxed);
    let (launch, launch_cost) = measure(|| cold::prepare_launch(read).unwrap());
    // A large V2 allocated and then discarded would violate these bounds even
    // if the caller eventually returned only the small V3.
    assert!(launch_cost.retained <= 4096);
    assert!(launch_cost.largest <= 8 * 1024 * 1024);
    assert!(launch_cost.peak < 28836068);
    let (recipe, cost) = measure(|| cold::prepare_admission(read, &launch.v3).unwrap());
    assert_eq!(recipe.v3, launch.v3);
    assert_eq!(recipe.launch_digest, launch.launch_digest);
    assert_eq!(recipe.run, launch.run);
    assert_eq!(
        digest(&recipe.v3),
        "65c4828c6e5c6aaf903074308de972fcf0a6cca39ec51c3386e8c2703e6ab983"
    );
    assert_eq!(
        digest(&recipe.v2),
        "80074b159f8ddda468f4f7c96a9f8c40f0b09a8478ed52c2eb5a2692c39492e4"
    );
    let v2 = abi::spawn::validate_spawn_request_v2(&recipe.v2).unwrap();
    assert_eq!(v2.image_bytes(), files[2]);
    let mut wrong = launch.v3.clone();
    wrong[0] ^= 1;
    let (rejected, rejected_cost) = measure(|| cold::prepare_admission(read, &wrong));
    assert!(rejected.is_none() && rejected_cost.retained == 0);
    assert!(rejected_cost.largest <= 8 * 1024 * 1024);
    for missing in required {
        assert!(
            cold::prepare_launch(|path| if path == missing { None } else { read(path) }).is_none()
        );
    }
    println!(
        "{{\"schema\":\"kagiroi.gtk119.recipe_cost.v1\",\"mode\":\"after_split\",\"rootfs_sha256\":\"{}\",\"entry_bytes\":{},\"v3_sha256\":\"{}\",\"v2_sha256\":\"{}\",\"v3_bytes\":{},\"v2_bytes\":{},\"peak_requested_live_bytes_above_inputs\":{},\"retained_requested_bytes\":{},\"largest_allocation_request\":{},\"allocation_requests\":{},\"fixture_payload_bytes\":{},\"before_requested_live_bytes\":{},\"display_peak_requested_bytes\":{},\"display_retained_requested_bytes\":{},\"display_largest_request\":{},\"display_allocation_requests\":{},\"foreign_V3_largest_request\":{},\"display_V2_not_materialized\":true,\"same_V3_and_admission_V2_bytes_as_before\":true,\"realloc_shape\":\"default_GlobalAlloc_allocate_copy_free\",\"guest_failure_allocation_identity_proven\":false,\"guest_timing_proven\":false,\"acceptance_eligible\":false,\"release_proof\":false,\"direct_merge\":false}}",
        rootfs_sha,
        files[2].len(),
        digest(&recipe.v3),
        digest(&recipe.v2),
        recipe.v3.len(),
        recipe.v2.len(),
        cost.peak,
        cost.retained,
        cost.largest,
        cost.requests,
        fixture_bytes,
        before,
        launch_cost.peak,
        launch_cost.retained,
        launch_cost.largest,
        launch_cost.requests,
        rejected_cost.largest
    );
}
