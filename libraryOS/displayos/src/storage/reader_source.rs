//! Small development language for a proposed sector count. Tokens are
//! postfix, e.g. 2:1:OFFSET:EQZ:SELECT or REMAIN. A source string cannot
//! name a resource or encode a storage command. Only the resulting bytes
//! enter the normal, separately validated volatile Wasm control path.
use super::{Error, MAX_MODULE_BYTES, STORAGE_CHANNEL_FILE_NAME_MAX_V1};
use abi::storage_channel::STORAGE_CHANNEL_MAX_BLOCKS_V1 as LIMIT;
use alloc::string::String;
use libos_common::wasm_scalar::Function;

pub(super) fn compile<'a>(
    input: &str,
    out: &'a mut [u8; MAX_MODULE_BYTES],
) -> Result<(String, &'a [u8]), Error> {
    let mut words = input.split(' ');
    let epoch = words.next().ok_or(Error::InvalidInput)?;
    let file = words.next().ok_or(Error::InvalidInput)?;
    let source = words.next().ok_or(Error::InvalidInput)?;
    if words.next().is_some()
        || epoch.parse::<u64>().is_err()
        || !epoch.bytes().all(|b| b.is_ascii_digit())
        || (epoch.len() > 1 && epoch.starts_with('0'))
        || file.is_empty()
        || !file
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
        || source.is_empty()
        || source.len() > 96
    {
        return Err(Error::InvalidInput);
    }
    let control = alloc::format!("wasm {epoch} {file}");
    if control.len() > STORAGE_CHANNEL_FILE_NAME_MAX_V1 {
        return Err(Error::InvalidInput);
    }
    let mut body = [0; 64];
    let mut used = 0;
    for word in source.split(':') {
        let constant;
        let instruction: &[u8] = match word.as_bytes() {
            b"REMAIN" => &[0x20, 1],
            b"OFFSET" => &[0x20, 0],
            b"EQZ" => &[0x45],
            b"GT" => &[0x4b],
            b"SELECT" => &[0x1b],
            [n @ b'1'..=b'8'] => {
                constant = [0x41, n - b'0'];
                &constant
            }
            _ => return Err(Error::InvalidInput),
        };
        let end = used + instruction.len();
        body.get_mut(used..end)
            .ok_or(Error::InvalidInput)?
            .copy_from_slice(instruction);
        used = end;
    }
    let (function, module) = Function::assemble(&body[..used], out).ok_or(Error::InvalidInput)?;
    for offset in 0..LIMIT {
        for remaining in 1..=LIMIT - offset {
            if !function
                .call(offset, remaining)
                .is_some_and(|n| (1..=LIMIT).contains(&n))
            {
                return Err(Error::InvalidInput);
            }
        }
    }
    Ok((control, module))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generated_programs_match_the_guest_compiler_and_channel_bytes() {
        let mut buf = [0; MAX_MODULE_BYTES];
        for (expr, expected) in [
            ("REMAIN", &[0x20, 1][..]),
            (
                "2:1:OFFSET:EQZ:SELECT",
                &[0x41, 2, 0x41, 1, 0x20, 0, 0x45, 0x1b],
            ),
            (
                "3:1:REMAIN:2:GT:SELECT",
                &[0x41, 3, 0x41, 1, 0x20, 1, 0x41, 2, 0x4b, 0x1b],
            ),
        ] {
            let (name, bytes) = compile(&alloc::format!("2 sample-1 {expr}"), &mut buf).unwrap();
            assert_eq!(name, "wasm 2 sample-1");
            let mut wire = [0; MAX_MODULE_BYTES];
            let (_, reference) = Function::assemble(expected, &mut wire).unwrap();
            assert_eq!(bytes, reference);
            if expr == "REMAIN" {
                assert_eq!(bytes, abi::storage::reader::selection::MODULE);
            }
            let function = Function::load(bytes).unwrap();
            for offset in 0..LIMIT {
                for remaining in 1..=LIMIT - offset {
                    let width = match expr {
                        "REMAIN" => remaining,
                        "2:1:OFFSET:EQZ:SELECT" => {
                            if offset == 0 {
                                2
                            } else {
                                1
                            }
                        }
                        _ => {
                            if remaining > 2 {
                                3
                            } else {
                                1
                            }
                        }
                    };
                    assert_eq!(function.call(offset, remaining), Some(width));
                }
            }
        }
    }

    #[test]
    fn a_four_sector_sample_does_not_justify_unchecked_other_inputs() {
        let mut buf = [0; MAX_MODULE_BYTES];
        // The first expression returns 1 at remaining=4 and 0 at remaining=1.
        for text in [
            "0 a REMAIN:1:GT",
            "0 a OFFSET",
            "0 a 1:1",
            "0 a GT",
            "0 a 9",
            "2 a REMAIN:",
            "2 a",
            "2 a REMAIN x",
            "2  REMAIN",
            "2 a REMAIN\n",
            "00 a 1",
            "2 ../a 1",
            "2 a Ａ",
            "2 a 1;exit",
            "+2 a 1",
            "2 a 1:1:1:1:1:1:1:1:1:SELECT",
            "2 a 1:1:1:1:1:1:1:1:1:1:1:1:1:1:1:1:1:1:1:1:1:1:1:1:1:1:1:1:1:1:1:1:1:1",
        ] {
            assert_eq!(compile(text, &mut buf), Err(Error::InvalidInput), "{text}");
        }
    }
}
