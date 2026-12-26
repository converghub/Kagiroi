//! Exercise the same stream ABI in independent address spaces. Each endpoint
//! opens its peer's cursor file read-only. The consumer also maps data read-only.
#![cfg(unix)]
use abi::net::stream::{Consumer, CursorPage, PAGE_BYTES, Producer};
use memmap2::{MmapOptions, MmapRaw};
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::process::Command;
use std::sync::atomic::AtomicU8;
use std::time::{Duration, Instant};

const CAP: usize = 64 * 1024;
const TOTAL: usize = 4 * CAP;
const EPOCH: u64 = 19;
const CHILD_DIR: &str = "KAGIROI_TEST_STREAM_CONSUMER_DIR";

fn create(path: &Path, name: &str, size: usize) {
    let f = File::create_new(path.join(name)).unwrap();
    f.set_len(size as u64).unwrap();
    if size == PAGE_BYTES {
        let page = MmapRaw::map_raw(&f).unwrap();
        unsafe {
            page.as_mut_ptr()
                .cast::<CursorPage>()
                .write(CursorPage::new(EPOCH, CAP).unwrap());
        }
    }
}

fn writable(dir: &Path, name: &str) -> MmapRaw {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .open(dir.join(name))
        .unwrap();
    MmapRaw::map_raw(&file).unwrap()
}

fn readonly(dir: &Path, name: &str) -> MmapRaw {
    let file = File::open(dir.join(name)).unwrap();
    MmapOptions::new().map_raw_read_only(&file).unwrap()
}

fn page(bytes: &MmapRaw) -> &CursorPage {
    assert_eq!(bytes.len(), PAGE_BYTES);
    assert!(bytes.as_ptr().cast::<CursorPage>().is_aligned());
    unsafe { &*bytes.as_ptr().cast() }
}

fn data(mapping: &MmapRaw) -> &[AtomicU8] {
    unsafe { std::slice::from_raw_parts(mapping.as_ptr().cast(), mapping.len()) }
}

fn expected(i: usize) -> u8 {
    ((i * 131 + i / 251) % 251) as u8
}

fn signal(bell: &mut UnixStream) {
    bell.write_all(&[1]).unwrap();
}

fn wait(bell: &mut UnixStream) {
    bell.read_exact(&mut [0; 1]).unwrap();
}

fn configure(bell: &UnixStream) {
    bell.set_nonblocking(false).unwrap();
    bell.set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    bell.set_write_timeout(Some(Duration::from_secs(10)))
        .unwrap();
}

fn consume(dir: &Path) {
    let producer = readonly(dir, "producer");
    let consumer = writable(dir, "consumer");
    let bytes = readonly(dir, "bytes");
    let mut rx =
        unsafe { Consumer::bind(page(&producer), page(&consumer), data(&bytes), EPOCH).unwrap() };
    let mut bell = UnixStream::connect(dir.join("event")).unwrap();
    configure(&bell);
    let mut done = 0;
    let mut reads = 0;
    let mut largest_read = 0;
    let mut waits = 0;
    let mut buf = vec![0; 16 * 1024];
    loop {
        let (ready, eof) = rx.readable().unwrap();
        if eof {
            break;
        }
        if ready == 0 {
            if rx.arm_data().unwrap() {
                wait(&mut bell);
                waits += 1;
            }
            rx.disarm();
            continue;
        }
        let res = rx.read(&mut buf, false).unwrap();
        if res.notify {
            signal(&mut bell);
        }
        assert!(
            buf[..res.bytes]
                .iter()
                .enumerate()
                .all(|(i, b)| *b == expected(done + i))
        );
        done += res.bytes;
        reads += 1;
        largest_read = largest_read.max(res.bytes);
    }
    assert_eq!(done, TOTAL);
    assert_eq!(largest_read, buf.len());
    println!("stream consumer received {done} bytes in {reads} reads and {waits} waits");
}

#[test]
fn two_process_socket_stream() {
    if let Some(dir) = std::env::var_os(CHILD_DIR) {
        consume(Path::new(&dir));
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let listener = UnixListener::bind(dir.join("event")).unwrap();
    for (name, size) in [
        ("producer", PAGE_BYTES),
        ("consumer", PAGE_BYTES),
        ("bytes", CAP),
    ] {
        create(dir, name, size);
    }
    let producer = writable(dir, "producer");
    let consumer = readonly(dir, "consumer");
    let bytes = writable(dir, "bytes");
    let mut tx =
        unsafe { Producer::bind(page(&producer), page(&consumer), data(&bytes), EPOCH).unwrap() };
    let input: Vec<_> = (0..TOTAL).map(expected).collect();
    // The child starts with a full ring, making backpressure and a large
    // first read reproducible regardless of scheduling on the host.
    assert_eq!(tx.write(&input).unwrap().bytes, CAP);
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "two_process_socket_stream", "--nocapture"])
        .env(CHILD_DIR, dir)
        // Only the parent is a Cargo test target. Keep the nested harness
        // visible without counting its summary as a second target.
        .stdout(std::io::stderr())
        .spawn()
        .unwrap();
    listener.set_nonblocking(true).unwrap();
    let started = Instant::now();
    let mut bell = loop {
        match listener.accept() {
            Ok((socket, _)) => break socket,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                assert!(
                    child.try_wait().unwrap().is_none(),
                    "child exited before attaching"
                );
                assert!(
                    started.elapsed() < Duration::from_secs(10),
                    "child did not attach"
                );
                std::thread::sleep(Duration::from_millis(1));
            }
            Err(e) => panic!("accept failed: {e}"),
        }
    };
    configure(&bell);
    let mut sent = CAP;
    while sent < TOTAL {
        let end = (sent + 1460).min(TOTAL);
        let res = tx.write(&input[sent..end]).unwrap();
        sent += res.bytes;
        if res.notify {
            signal(&mut bell);
        }
        if res.bytes == 0 {
            if tx.arm_space().unwrap() {
                wait(&mut bell);
            }
            tx.disarm();
        }
    }
    if tx.close() {
        signal(&mut bell);
    }
    assert!(child.wait().unwrap().success());
}
