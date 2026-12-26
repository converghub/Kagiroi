extern crate alloc;

#[allow(dead_code)]
#[path = "../src/runtime/lifecycle.rs"]
mod lifecycle;

#[path = "../src/runtime/replay/profiles.rs"]
mod profiles;
#[allow(dead_code)]
#[path = "../src/runtime/run_job_core.rs"]
mod run_job_core;

#[test]
fn empty_and_multi_line_outputs_do_not_shift_the_following_frame() {
    use run_job_core::{Frame, Frames};
    let mut reader = Frames::new();
    let mut output = Vec::new();
    let mut ended = false;
    for byte in b"O\0\0O\0\x04a\nb\nO\0\0X\0\x030 0".chunks(1) {
        reader
            .feed(byte, |frame| {
                assert!(!ended);
                match frame {
                    Frame::Output(part) => output.extend_from_slice(part),
                    Frame::Ended {
                        code: 0,
                        held: false,
                    } => ended = true,
                    _ => panic!("unexpected frame {frame:?}"),
                }
            })
            .unwrap();
    }
    assert!(ended);
    assert_eq!(output, b"a\nb\n");
}

#[test]
fn prelude_and_keyboard_have_independent_limits() {
    use run_job_core::{TYPED_MAX, Typed};
    assert_eq!(TYPED_MAX, 16_384);
    static SOURCE: [u8; TYPED_MAX] = [b'a'; TYPED_MAX];
    static TOO_LONG: [u8; TYPED_MAX + 1] = [b'b'; TYPED_MAX + 1];
    let full = core::str::from_utf8(&SOURCE).unwrap();
    for invalid in ["", "a\0b", core::str::from_utf8(&TOO_LONG).unwrap()] {
        assert!(Typed::source(invalid).is_none());
    }
    let mut queue = Typed::source(full).unwrap();
    // Sixteen input frames with exactly enough room for their headers.
    let input = [b'x'; TYPED_MAX - 16 * 3];
    assert!(!queue.input(&[b'x'; TYPED_MAX - 16 * 3 + 1]));
    assert!(queue.input(&input));
    assert!(!queue.input(b"y"));
    let mut actual = Vec::new();
    queue
        .flush::<()>(|bytes| {
            let n = bytes.len().min(37);
            actual.extend_from_slice(&bytes[..n]);
            Ok(n)
        })
        .unwrap();
    let mut rest = actual.as_slice();
    for data in [full.as_bytes(), input.as_slice()] {
        for block in data.chunks(1024) {
            assert_eq!(rest[0], b'I');
            assert_eq!(u16::from_be_bytes([rest[1], rest[2]]) as usize, block.len());
            assert_eq!(&rest[3..3 + block.len()], block);
            rest = &rest[3 + block.len()..];
        }
    }
    assert!(rest.is_empty());
    assert!(queue.input(&input));
}

#[test]
fn prelude_preserves_reply_distance_and_early_signals_across_stalls() {
    let mut queue = run_job_core::Typed::source("abc").unwrap();
    assert!(queue.input(b"x\n"));
    queue.answer(b"ok");
    let through_reply = b"I\0\x03abcI\0\x02x\nI\0\x02ok";
    let tail = b"I\0\x01!S\0\x0215D\0\0";
    for (i, byte) in through_reply.iter().chain(tail).enumerate() {
        if i == 1 {
            // Even a partially sent header must precede all of these.
            assert!(queue.input(b"!"));
            queue.signal(15);
            assert!(queue.end());
            assert!(!queue.end());
            assert!(!queue.input(b"late"));
        }
        assert_eq!(queue.reply_pending(), i < through_reply.len());
        // A raw flush that accepted nothing must leave the cursor intact.
        assert_eq!(queue.flush(|_| Err(())), Err(()));
        let mut sent = None;
        queue
            .flush::<()>(|bytes| {
                if sent.is_some() {
                    return Ok(0);
                }
                sent = Some(bytes[0]);
                Ok(1)
            })
            .unwrap();
        assert_eq!(sent, Some(*byte));
        assert_eq!(queue.reply_pending(), i + 1 < through_reply.len());
    }
    queue.flush::<()>(|_| panic!("extra bytes")).unwrap();
}

#[test]
fn a_broken_application_stream_cannot_retry_a_partial_prelude() {
    let mut queue = run_job_core::Typed::source("abc").unwrap();
    assert!(queue.input(b"request\n"));
    let mut first = true;
    assert!(!queue.flush_application(|bytes| {
        if core::mem::take(&mut first) {
            assert_eq!(bytes[0], b'I');
            Ok(1)
        } else {
            Err(())
        }
    }));
    assert!(!first);
    assert!(!queue.input(b"more"));
    assert!(!queue.flush_application::<()>(|_| panic!("broken stream resumed")));
}

#[test]
fn supervised_tick_distinguishes_backpressure_from_a_broken_header() {
    use libos_common::Error;
    use run_job_core::{RunPeer, Typed};
    let mut peer = RunPeer::new(true);
    peer.connected(4103);
    for zero in [true, false] {
        let mut q = Typed::source("abc").unwrap();
        assert!(q.input(b"next\n"));
        let mut first = true;
        assert!(q.send_tick(peer, false, |bytes| {
            if core::mem::take(&mut first) {
                assert_eq!(bytes, b"I\0\x03");
                Ok(1)
            } else {
                assert_eq!(bytes, b"\0\x03");
                Err(Error::WouldBlock)
            }
        }));
        assert!(!q.send_tick(peer, false, |bytes| {
            assert_eq!(bytes, b"\0\x03");
            if zero {
                Ok(0)
            } else {
                Err(Error::InvalidArgument)
            }
        }));
        assert!(!q.input(b"later"));
        assert!(!q.send_tick(peer, false, |_| panic!("broken stream resumed")));
    }
}

#[test]
fn ordinary_commands_must_match_the_complete_recovery_contract() {
    use libos_common::app_net_grant::dawn_run::{SOCKET, digest_hex};
    use sha2::{Digest, Sha256};
    let image = profiles::PYTHON_IMAGE;
    for sorted in [false, true] {
        let mut words = [
            "/usr/bin/python3.11",
            "-I",
            "-S",
            "-B",
            "-u",
            "-m",
            "json.tool",
            "--json-lines",
            "--compact",
        ]
        .map(String::from)
        .to_vec();
        if sorted {
            words.push("--sort-keys".into());
        }
        assert!(profiles::automatic(&words, image, false, false));
        assert!(!profiles::automatic(&words, image, true, false));
        assert!(!profiles::automatic(&words, image, false, true));
        assert!(!profiles::automatic(&words, &"0".repeat(64), false, false));
        for i in 0..words.len() {
            let mut bad = words.clone();
            bad[i].push('x');
            assert!(!profiles::automatic(&bad, image, false, false));
            bad.remove(i);
            if sorted && i == words.len() - 1 {
                assert!(profiles::automatic(&bad, image, false, false));
            } else {
                assert!(!profiles::automatic(&bad, image, false, false));
            }
        }
        for extra in [
            "",
            "file",
            "-o",
            "--indent",
            "--json-lines",
            "--outfile",
            "--sort-keys=",
        ] {
            let mut bad = words.clone();
            bad.push(extra.to_string());
            assert!(!profiles::automatic(&bad, image, false, false));
        }
        let code = profiles::AUTOMATIC;
        let mut typed = run_job_core::Typed::source(code).unwrap();
        assert!(typed.input(&[42; 512]));
        assert!(typed.input(&[42; 8192]));
        let mut args = vec![
            code.len().to_string(),
            digest_hex(Sha256::digest(code).into()),
            image.to_string(),
        ];
        args.extend(words);
        let launch =
            run_job_core::runner_args(profiles::AUTOMATIC_BOOTSTRAP, SOCKET, &args, None, None)
                .unwrap();
        assert!(
            launch.iter().map(|s| s.len() + 1).sum::<usize>() + 64
                <= abi::image_replacement::MAX_ARGV_BYTES_V2
        );
    }
}

#[test]
fn one_supervisor_prelude_keeps_the_entire_input_capacity() {
    use run_job_core::{RunPeer, TYPED_MAX, Typed};
    assert!(Typed::source("").is_none());
    assert!(Typed::source("a\0b").is_none());
    let full = "x".repeat(TYPED_MAX);
    let mut typed = Typed::source(full.leak()).unwrap();
    let mut plain = Typed::new();
    let mut peer = RunPeer::new(true);
    peer.connected(4103);
    let mut frames = Vec::new();
    for i in 0..20 {
        let data = [i; 1024];
        let want = plain.input(&data);
        assert_eq!(typed.input(&data), want);
        if want {
            frames.extend_from_slice(b"I\x04\0");
            frames.extend_from_slice(&data);
        }
    }
    let mut received = Vec::new();
    assert!(typed.send_tick(peer, false, |bytes| {
        let n = bytes.len().min(19);
        received.extend_from_slice(&bytes[..n]);
        Ok(n)
    }));
    let mut input = Vec::new();
    for _ in 0..TYPED_MAX / 1024 {
        input.extend_from_slice(b"I\x04\0");
        input.extend_from_slice(&[b'x'; 1024]);
    }
    input.extend_from_slice(&frames);
    assert_eq!(received, input);
}
