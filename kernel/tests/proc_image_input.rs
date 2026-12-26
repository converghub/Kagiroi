extern crate alloc;

#[path = "../src/memory/bounded_user_text.rs"]
mod bounded_user_text;

use abi::linux_initial_stack;
use bounded_user_text::read_cstr_with;

fn executable_path_with(
    stack: u64,
    read: &mut impl FnMut(u64, &mut [u8]) -> Result<(), ()>,
) -> Option<Vec<u8>> {
    let address = linux_initial_stack::execfn(stack, read)?;
    let (bytes, terminated) = bounded_user_text::read_cstr_prefix_with(
        address,
        linux_initial_stack::EXECFN_MAX,
        |at, out, _| read(at, out),
    )?;
    (terminated && bytes.first() == Some(&b'/')).then_some(bytes)
}
use std::collections::BTreeMap;

#[derive(Default)]
struct Memory(BTreeMap<u64, u8>);
impl Memory {
    fn put(&mut self, va: u64, bytes: &[u8]) {
        for (index, byte) in bytes.iter().enumerate() {
            self.0.insert(va + index as u64, *byte);
        }
    }
    fn word(&mut self, va: u64, value: u64) {
        self.put(va, &value.to_le_bytes());
    }
    fn read(&self, va: u64, out: &mut [u8]) -> Result<(), ()> {
        if (0..out.len()).any(|i| {
            va.checked_add(i as u64)
                .and_then(|p| self.0.get(&p))
                .is_none()
        }) {
            return Err(());
        }
        for (i, byte) in out.iter_mut().enumerate() {
            *byte = *self.0.get(&(va + i as u64)).unwrap();
        }
        Ok(())
    }
}

#[test]
fn same_borrowed_reader_handles_short_page_edge_without_fault_fallback() {
    let mut m = Memory::default();
    m.put(0x2ffc, b"gtk\0");
    let mut calls = Vec::new();
    let s = read_cstr_with(
        &mut |va, out| {
            calls.push((va, out.len()));
            m.read(va, out)
        },
        0x2ffc,
        4096,
    )
    .unwrap();
    assert_eq!(s, b"gtk");
    assert_eq!(calls, vec![(0x2ffc, 4)]);
}

#[test]
fn pathname_reads_distinguish_unterminated_input_from_an_inaccessible_byte() {
    let mut memory = Memory::default();
    memory.put(0x1ffe, b"ab");
    let read = |va, out: &mut [u8], _| memory.read(va, out);
    assert_eq!(
        bounded_user_text::read_cstr_prefix_with(0x1ffe, 2, read),
        Some((b"ab".to_vec(), false))
    );
    let mut final_failure = None;
    assert_eq!(
        bounded_user_text::read_cstr_prefix_with(0x1ffe, 4, |va, out, final_probe| {
            let result = memory.read(va, out);
            if result.is_err() && final_probe {
                final_failure = Some(va);
            }
            result
        }),
        None
    );
    assert_eq!(final_failure, Some(0x2000));
}

#[test]
fn rejected_memory_reads_no_further_and_names_no_executable() {
    let mut calls = 0;
    assert_eq!(
        executable_path_with(u64::MAX, &mut |_, _| {
            calls += 1;
            Err(())
        }),
        None
    );
    assert_eq!(calls, 1);
    assert_eq!(
        read_cstr_with(&mut |_, _| panic!("invalid string read"), 0, 4096),
        None
    );
}

#[test]
fn executable_path_is_only_a_terminated_absolute_execfn_of_a_complete_aux_vector() {
    let capture = |aux: &[u64], path: &[u8]| {
        let mut memory = Memory::default();
        for (i, value) in [1, 0x2000, 0, 0].iter().chain(aux).enumerate() {
            memory.word(0x1000 + i as u64 * 8, *value);
        }
        memory.put(0x2000, b"argv-name\0");
        memory.put(0x3000, path);
        executable_path_with(0x1000, &mut |va, out| memory.read(va, out))
    };
    let execfn = [31, 0x3000, 0, 0];
    assert_eq!(
        capture(&execfn, b"/app/bin/real\0"),
        Some(b"/app/bin/real".to_vec())
    );
    // argv[0] never stands in for AT_EXECFN.
    assert_eq!(capture(&[0, 0], b"/app/bin/real\0"), None);
    assert_eq!(capture(&execfn, b"bin/real\0"), None);
    assert_eq!(capture(&execfn, b"/app/bin/unterminated"), None);
    assert_eq!(capture(&[31, 0x3000], b"/app/bin/real\0"), None);
    assert_eq!(capture(&[31, 0x3000, 5, 1], b"/app/bin/real\0"), None);
    // Environment pointers come before the auxiliary vector.
    let mut memory = Memory::default();
    for (i, value) in [0, 0, 0x2000, 0x2010, 0, 31, 0x3000, 0, 0]
        .into_iter()
        .enumerate()
    {
        memory.word(0x1000 + i as u64 * 8, value);
    }
    memory.put(0x3000, b"/bin/real\0");
    assert_eq!(
        executable_path_with(0x1000, &mut |va, out| memory.read(va, out)),
        Some(b"/bin/real".to_vec())
    );
}

#[test]
fn initial_user_cannot_encode_root_sentinels_or_truncated_ids() {
    use abi::linux_forward::InitialUserV1;
    let max = u64::from(u32::MAX);
    for invalid in [0, max, max + 1, u64::MAX] {
        assert!(InitialUserV1::new(invalid, 1).is_none());
        assert!(InitialUserV1::new(1, invalid).is_none());
    }
    let user = InitialUserV1::new(max - 1, 1)
        .unwrap()
        .with_browser_network(true)
        .with_fido_hid(true);
    assert_eq!((user.uid(), user.gid()), (u32::MAX - 1, 1));
}

#[test]
fn fresh_user_ids_require_complete_unique_auxv_and_the_matching_launcher_values() {
    let check = |pairs: &[(u64, u64)], uid, gid| {
        let mut memory = Memory::default();
        for (i, word) in [1, 0x2400, 0, 0x2600, 0]
            .into_iter()
            .chain(pairs.iter().flat_map(|&(key, val)| [key, val]))
            .enumerate()
        {
            memory.word(0x1000 + 8 * i as u64, word);
        }
        linux_initial_stack::initial_user_stack_matches(0x1000, uid, gid, &mut |a, b| {
            memory.read(a, b)
        })
    };
    let ok = [
        (11, 1000),
        (12, 1000),
        (13, 2000),
        (14, 2000),
        (23, 0),
        (0, 0),
    ];
    assert!(check(&ok, 1000, 2000));
    assert!(!check(&ok, 1001, 2000));
    assert!(!check(&ok, 1000, 2001));
    for i in 0..ok.len() {
        let mut missing = ok.to_vec();
        missing.remove(i);
        assert!(!check(&missing, 1000, 2000));
        if i != ok.len() - 1 {
            let mut repeated = ok.to_vec();
            repeated.insert(i, ok[i]);
            assert!(!check(&repeated, 1000, 2000));
        }
    }
}
