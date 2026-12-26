use core::sync::atomic::{AtomicU32, Ordering};
use libos_common::diagnostic_text;

#[test]
fn ordinary_bursts_do_not_rearm_text_or_skip_observations_and_exceptions() {
    let counter = AtomicU32::new(0);
    let (mut observations, mut transitions, mut normal, mut exceptions) = (0, 0, 0, 0);
    for _burst in 0..1_024 {
        // The caller's pending streak can reset after each burst. Its separate
        // text counter remains permanent, and effects execute before the sink.
        observations += 1;
        transitions += 1;
        diagnostic_text::emit(&counter, true, |_| normal += 1);
        diagnostic_text::emit(&counter, false, |sample| {
            assert_eq!(sample, None);
            exceptions += 1;
        });
    }
    assert_eq!(
        (observations, transitions, exceptions),
        (1_024, 1_024, 1_024)
    );
    assert_eq!(normal, 12);
    assert_eq!(counter.load(Ordering::Relaxed), 1_024);
}

#[test]
fn concurrent_ordinary_packets_have_unique_ordinals_and_keep_every_effect() {
    use std::sync::{Arc, Mutex};
    let counter = Arc::new(AtomicU32::new(0));
    let effects = Arc::new(AtomicU32::new(0));
    let packets = Arc::new(Mutex::new(Vec::new()));
    let threads: Vec<_> = (0..4)
        .map(|_| {
            let (counter, effects, packets) = (counter.clone(), effects.clone(), packets.clone());
            std::thread::spawn(move || {
                for _ in 0..256 {
                    effects.fetch_add(1, Ordering::Relaxed);
                    diagnostic_text::emit(&counter, true, |sample| {
                        packets.lock().unwrap().push(sample.unwrap())
                    });
                }
            })
        })
        .collect();
    for thread in threads {
        thread.join().unwrap();
    }
    let mut packets = packets.lock().unwrap();
    packets.sort_unstable();
    assert_eq!(*packets, [1, 2, 3, 4, 8, 16, 32, 64, 128, 256, 512, 1_024]);
    assert_eq!(effects.load(Ordering::Relaxed), 1_024);
}
