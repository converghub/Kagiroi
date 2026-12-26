#[path = "fixtures/source_order.rs"]
mod source_order;
use source_order::in_order;
mod sync {
    pub use spin::MutexGuard;
    use std::{cell::RefCell, sync::mpsc::Sender};

    thread_local! {
        pub static BUSY: RefCell<Option<Sender<()>>> = const { RefCell::new(None) };
    }
    pub struct Mutex<T>(spin::Mutex<T>);
    impl<T> Mutex<T> {
        pub const fn new(value: T) -> Self {
            Self(spin::Mutex::new(value))
        }

        pub fn try_lock(&self) -> Option<MutexGuard<'_, T>> {
            let guard = self.0.try_lock();
            if guard.is_none() {
                BUSY.with_borrow_mut(|hook| {
                    if let Some(hook) = hook.take() {
                        hook.send(()).unwrap();
                    }
                });
            }
            guard
        }
    }
}
#[path = "../src/arch/aarch64/uart_tx.rs"]
mod uart_tx;
use uart_tx::{Device, Transmit};

struct Sink<F>(F);
impl<F: FnMut(u8) -> bool> Device for Sink<F> {
    fn put(&mut self, byte: u8) -> bool {
        self.0(byte)
    }
}

#[test]
fn another_cpu_cannot_pass_a_drainer_or_its_queued_prefix() {
    use std::sync::{Barrier, Mutex, mpsc};
    use std::time::Duration;
    let tx = Transmit::<4>::new();
    let output = Mutex::new(Vec::new());
    let entered = Barrier::new(2);
    let (release, stalled) = mpsc::channel();
    let (trying, ready) = mpsc::channel();
    let record = || {
        Sink(|b| {
            output.lock().unwrap().push(b);
            true
        })
    };
    tx.defer();
    tx.write(b"abcd", record);
    std::thread::scope(|scope| {
        let tx = &tx;
        let drain_barrier = &entered;
        let output = &output;
        scope.spawn(move || {
            tx.drain(1, || {
                Sink(|b| {
                    drain_barrier.wait();
                    stalled.recv_timeout(Duration::from_secs(2)).unwrap();
                    output.lock().unwrap().push(b);
                    true
                })
            });
        });
        entered.wait();
        scope.spawn(|| {
            sync::BUSY.with_borrow_mut(|hook| *hook = Some(trying.clone()));
            tx.write(b"XY", record);
        });
        ready.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(output.lock().unwrap().is_empty());
        release.send(()).unwrap();
    });
    tx.stop(record);
    tx.write(b"Z", record);
    assert_eq!(*output.lock().unwrap(), b"abcdXYZ");
    assert_eq!(tx.pending(), 0);
}

#[test]
fn stop_while_writer_is_releasing_flushes_accepted_bytes_without_reentry_wait() {
    use std::cell::{Cell, RefCell};
    struct Reenter<'a> {
        tx: &'a Transmit<8>,
        first: &'a Cell<bool>,
        output: &'a RefCell<Vec<u8>>,
    }
    impl Device for Reenter<'_> {
        fn put(&mut self, byte: u8) -> bool {
            self.output.borrow_mut().push(byte);
            true
        }
    }
    impl Drop for Reenter<'_> {
        fn drop(&mut self) {
            if self.first.replace(false) {
                // At this point the normal writer already decided to defer,
                // still owns the FIFO, and has not published pending yet.
                self.tx.stop(|| Sink(|_| unreachable!()));
                self.tx.write(b"!", || Sink(|_| unreachable!()));
            }
        }
    }
    let tx = Transmit::<8>::new();
    let first = Cell::new(true);
    let output = RefCell::new(Vec::new());
    tx.defer();
    tx.write(b"prefix", || Reenter {
        tx: &tx,
        first: &first,
        output: &output,
    });
    assert_eq!(*output.borrow(), b"prefix");
    assert_eq!(tx.pending(), 0);
    tx.write(b"end", || {
        Sink(|b| {
            output.borrow_mut().push(b);
            true
        })
    });
    assert_eq!(*output.borrow(), b"prefixend");
    assert_eq!(tx.unaccepted(), 1);
}

#[test]
fn permanently_full_hardware_retains_the_accepted_head_for_retry() {
    let tx = Transmit::<3>::new();
    tx.defer();
    tx.write(b"ABC", || Sink(|_| unreachable!()));
    tx.write(b"D", || Sink(|_| false));
    tx.stop(|| Sink(|_| false));
    assert_eq!(tx.pending(), 3);
    let output = std::cell::RefCell::new(Vec::new());
    tx.stop(|| {
        Sink(|b| {
            output.borrow_mut().push(b);
            true
        })
    });
    assert_eq!(*output.borrow(), b"ABC");
    assert_eq!(tx.unaccepted(), 1);
    assert_eq!(tx.pending(), 0);
}

#[test]
fn aarch64_stop_publishes_before_attempting_serial_io() {
    in_order(
        "stop/mod.rs",
        "pub(crate) fn kernel_stop_with(",
        &["publish(claim,", "arch::after_publish()"],
    );
}

#[test]
fn service_lines_wrap_intact_and_fallback_never_repeats_a_prefix() {
    let tx = Transmit::<66>::new();
    let quiet = || Sink(|_| panic!("must not drain on admission"));
    assert!(!tx.try_line(b"not deferred", quiet));
    tx.defer();
    tx.write(&[b'X'; 58], quiet);
    assert_eq!(tx.drain(58, || Sink(|_| true)), 58);
    let line = [b'a'; 64];
    assert!(tx.try_line(&line, quiet));
    assert!(!tx.try_line(b"retry", quiet));
    let out = std::cell::RefCell::new(Vec::new());
    let sink = || {
        Sink(|b| {
            out.borrow_mut().push(b);
            true
        })
    };
    tx.write(b"retry\r\n", sink);
    tx.stop(sink);
    assert_eq!(*out.borrow(), [line.as_slice(), b"\r\nretry\r\n"].concat());
    assert_eq!(tx.unaccepted(), 0);
    assert_eq!(tx.pending(), 0);
}
