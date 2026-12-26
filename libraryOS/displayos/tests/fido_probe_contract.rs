#[path = "../src/runtime/fido_probe_core.rs"]
mod ctap;

#[test]
fn accepts_only_matching_init_with_a_cbor_channel() {
    let nonce = [7; 8];
    let mut p = ctap::init(&nonce);
    assert_eq!(p[..7], [255, 255, 255, 255, 0x86, 0, 8]);
    p[6] = 17;
    p[15..19].copy_from_slice(&123u32.to_be_bytes());
    p[19] = 2;
    p[23] = 4;
    assert_eq!(ctap::init_reply(&p, &nonce), Some(123));
    assert_eq!(ctap::init_reply(&p, &[0; 8]), None);
    p[23] = 0;
    assert_eq!(ctap::init_reply(&p, &nonce), None);
    p[23] = 4;
    p[15..19].fill(255);
    assert_eq!(ctap::init_reply(&p, &nonce), None);
}
#[test]
fn success_needs_status_map_and_all_ordered_reports() {
    use ctap::Input::{Complete, First, More};
    let mut p = ctap::get_info(123);
    assert_eq!(&p[4..8], &[0x90, 0, 1, 4]);
    p[6] = 170;
    p[7] = 0;
    p[8] = 0xa2;
    let a = First.consume(123, &p).unwrap();
    assert_eq!(
        a,
        More {
            remaining: 113,
            index: 0
        }
    );
    assert_eq!(First.consume(1, &p), None);
    p[7] = 1;
    assert_eq!(First.consume(123, &p), None);
    p[7] = 0;
    p[8] = 0;
    assert_eq!(First.consume(123, &p), None);
    p[4] = 1;
    assert_eq!(a.consume(123, &p), None);
    p[4] = 0;
    let b = a.consume(123, &p).unwrap();
    assert_eq!(
        b,
        More {
            remaining: 54,
            index: 1
        }
    );
    p[4] = 1;
    assert_eq!(b.consume(123, &p), Some(Complete));
}
