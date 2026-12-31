use core::mem::size_of;

use alloc::{borrow::ToOwned, format, string::String, vec::Vec};
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use abi::mapping_lease::{
    MAPPING_LEASE_INVALIDATION_OWNER_TEARDOWN, MAPPING_LEASE_PAGE_SIZE_V1, MAPPING_LEASE_PERM_READ,
    MAPPING_LEASE_PERM_WRITE, MAPPING_LEASE_VERSION_V1, MappingLeaseBindRequestV1,
    MappingLeaseRangeV1,
};

use super::*;
#[path = "bind_output_tests.rs"]
mod bind_output_harness;
#[path = "initial_image_output_tests.rs"]
mod initial_image_output_harness;
#[cfg(all(target_arch = "aarch64", target_os = "none"))]
use super::prepare_unpublished_pid_attach_exact;

fn rust_char_literal_end(bytes: &[u8], quote: usize) -> Option<usize> {
    let mut cursor = quote + 1;
    let mut escaped = false;
    while cursor < bytes.len() && cursor <= quote + 6 {
        let byte = bytes[cursor];
        if byte == b'\n' {
            return None;
        }
        if escaped {
            escaped = false;
        } else if byte == b'\\' {
            escaped = true;
        } else if byte == b'\'' {
            return (cursor > quote + 1).then_some(cursor);
        }
        cursor += 1;
    }
    None
}

fn source_without_comments(source: &str) -> String {
    let bytes = source.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    let mut in_string = false;
    let mut escaped = false;
    let mut line_comment = false;
    let mut block_depth = 0usize;
    while index < bytes.len() {
        let byte = bytes[index];
        let next = bytes.get(index + 1).copied();
        if line_comment {
            if byte == b'\n' {
                line_comment = false;
                out.push(byte);
            }
            index += 1;
            continue;
        }
        if block_depth != 0 {
            if byte == b'/' && next == Some(b'*') {
                block_depth += 1;
                index += 2;
            } else if byte == b'*' && next == Some(b'/') {
                block_depth -= 1;
                index += 2;
            } else {
                if byte == b'\n' {
                    out.push(byte);
                }
                index += 1;
            }
            continue;
        }
        if in_string {
            out.push(byte);
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == b'"' {
                in_string = false;
            }
            index += 1;
            continue;
        }
        if let Some((_content_start, _content_end, after)) = raw_string_bounds(bytes, index) {
            out.extend_from_slice(&bytes[index..after]);
            index = after;
            continue;
        }
        if byte == b'\'' {
            if let Some(closing) = rust_char_literal_end(bytes, index) {
                out.extend_from_slice(&bytes[index..=closing]);
                index = closing + 1;
                continue;
            }
        }
        if byte == b'/' && next == Some(b'/') {
            line_comment = true;
            index += 2;
        } else if byte == b'/' && next == Some(b'*') {
            block_depth = 1;
            index += 2;
        } else {
            out.push(byte);
            if byte == b'"' {
                in_string = true;
            }
            index += 1;
        }
    }
    String::from_utf8(out).expect("Rust source remains UTF-8 after comment removal")
}

fn quoted_string_end(bytes: &[u8], quote: usize) -> Option<usize> {
    let mut escaped = false;
    for (offset, byte) in bytes[quote + 1..].iter().copied().enumerate() {
        if escaped {
            escaped = false;
        } else if byte == b'\\' {
            escaped = true;
        } else if byte == b'"' {
            return Some(quote + 1 + offset);
        }
    }
    None
}

fn raw_string_bounds(bytes: &[u8], start: usize) -> Option<(usize, usize, usize)> {
    let mut cursor = start;
    if bytes.get(cursor) == Some(&b'b') {
        cursor += 1;
    }
    if bytes.get(cursor) != Some(&b'r') {
        return None;
    }
    cursor += 1;
    let hashes_start = cursor;
    while bytes.get(cursor) == Some(&b'#') {
        cursor += 1;
    }
    let hash_count = cursor - hashes_start;
    if bytes.get(cursor) != Some(&b'"') {
        return None;
    }
    let content_start = cursor + 1;
    let mut content_end = content_start;
    while content_end < bytes.len() {
        if bytes[content_end] == b'"'
            && bytes
                .get(content_end + 1..content_end + 1 + hash_count)
                .is_some_and(|suffix| suffix.iter().all(|byte| *byte == b'#'))
        {
            return Some((content_start, content_end, content_end + 1 + hash_count));
        }
        content_end += 1;
    }
    None
}

fn matching_parenthesis(source: &str, open: usize) -> usize {
    let bytes = source.as_bytes();
    let mut depth = 1usize;
    let mut cursor = open + 1;
    while cursor < bytes.len() {
        if let Some((_content_start, _content_end, after)) = raw_string_bounds(bytes, cursor) {
            cursor = after;
            continue;
        }
        match bytes[cursor] {
            b'\'' => {
                cursor = rust_char_literal_end(bytes, cursor)
                    .map(|closing| closing + 1)
                    .unwrap_or(cursor + 1);
            }
            b'"' => {
                cursor = quoted_string_end(bytes, cursor)
                    .map(|closing| closing + 1)
                    .expect("balanced Rust string in assembly macro");
            }
            b'(' => {
                depth += 1;
                cursor += 1;
            }
            b')' => {
                depth -= 1;
                if depth == 0 {
                    return cursor;
                }
                cursor += 1;
            }
            _ => cursor += 1,
        }
    }
    panic!("unbalanced Rust assembly macro")
}

fn assembly_strings_from_macro(source: &str) -> Vec<String> {
    let bytes = source.as_bytes();
    let mut strings = Vec::new();
    let mut cursor = 0;
    while cursor < bytes.len() {
        if let Some((content_start, content_end, after)) = raw_string_bounds(bytes, cursor) {
            strings.push(
                source[content_start..content_end]
                    .trim()
                    .to_ascii_lowercase(),
            );
            cursor = after;
            continue;
        }
        if bytes[cursor] == b'\'' {
            cursor = rust_char_literal_end(bytes, cursor)
                .map(|closing| closing + 1)
                .unwrap_or(cursor + 1);
        } else if bytes[cursor] == b'"' {
            let closing =
                quoted_string_end(bytes, cursor).expect("balanced Rust string in assembly macro");
            strings.push(source[cursor + 1..closing].trim().to_ascii_lowercase());
            cursor = closing + 1;
        } else {
            cursor += 1;
        }
    }
    strings
}

fn rust_assembly_macro_bodies(source: &str) -> Vec<String> {
    let source = source_without_comments(source);
    let bytes = source.as_bytes();
    let mut bodies = Vec::new();
    let mut cursor = 0;
    while cursor < bytes.len() {
        if let Some((_content_start, _content_end, after)) = raw_string_bounds(bytes, cursor) {
            cursor = after;
            continue;
        }
        if bytes[cursor] == b'\'' {
            cursor = rust_char_literal_end(bytes, cursor)
                .map(|closing| closing + 1)
                .unwrap_or(cursor + 1);
            continue;
        }
        if bytes[cursor] == b'"' {
            cursor = quoted_string_end(bytes, cursor)
                .map(|closing| closing + 1)
                .expect("balanced Rust source string");
            continue;
        }
        let macro_len = if bytes[cursor..].starts_with(b"global_asm!") {
            Some("global_asm!".len())
        } else if bytes[cursor..].starts_with(b"naked_asm!") {
            Some("naked_asm!".len())
        } else if bytes[cursor..].starts_with(b"asm!") {
            Some("asm!".len())
        } else {
            None
        };
        let Some(macro_len) = macro_len else {
            cursor += 1;
            continue;
        };
        let boundary_is_identifier = cursor != 0
            && matches!(bytes[cursor - 1], b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'_');
        if boundary_is_identifier {
            cursor += macro_len;
            continue;
        }
        let mut open = cursor + macro_len;
        while bytes
            .get(open)
            .is_some_and(|byte| byte.is_ascii_whitespace())
        {
            open += 1;
        }
        if bytes.get(open) != Some(&b'(') {
            cursor += macro_len;
            continue;
        }
        let close = matching_parenthesis(&source, open);
        bodies.push(source[open + 1..close].to_owned());
        cursor = close + 1;
    }
    bodies
}

fn top_level_assembly_arguments(body: &str) -> Vec<&str> {
    let bytes = body.as_bytes();
    let mut arguments = Vec::new();
    let mut start = 0usize;
    let mut cursor = 0usize;
    let mut paren_depth = 0usize;
    let mut bracket_depth = 0usize;
    let mut brace_depth = 0usize;
    while cursor < bytes.len() {
        if let Some((_content_start, _content_end, after)) = raw_string_bounds(bytes, cursor) {
            cursor = after;
            continue;
        }
        match bytes[cursor] {
            b'\'' => {
                cursor = rust_char_literal_end(bytes, cursor)
                    .map(|closing| closing + 1)
                    .unwrap_or(cursor + 1);
            }
            b'"' => {
                cursor = quoted_string_end(bytes, cursor)
                    .map(|closing| closing + 1)
                    .expect("balanced Rust assembly template string");
            }
            b'(' => {
                paren_depth += 1;
                cursor += 1;
            }
            b')' => {
                paren_depth = paren_depth
                    .checked_sub(1)
                    .expect("balanced assembly argument parentheses");
                cursor += 1;
            }
            b'[' => {
                bracket_depth += 1;
                cursor += 1;
            }
            b']' => {
                bracket_depth = bracket_depth
                    .checked_sub(1)
                    .expect("balanced assembly argument brackets");
                cursor += 1;
            }
            b'{' => {
                brace_depth += 1;
                cursor += 1;
            }
            b'}' => {
                brace_depth = brace_depth
                    .checked_sub(1)
                    .expect("balanced assembly argument braces");
                cursor += 1;
            }
            b',' if paren_depth == 0 && bracket_depth == 0 && brace_depth == 0 => {
                let argument = body[start..cursor].trim();
                if !argument.is_empty() {
                    arguments.push(argument);
                }
                start = cursor + 1;
                cursor += 1;
            }
            _ => cursor += 1,
        }
    }
    assert_eq!(paren_depth, 0, "balanced assembly argument parentheses");
    assert_eq!(bracket_depth, 0, "balanced assembly argument brackets");
    assert_eq!(brace_depth, 0, "balanced assembly argument braces");
    let argument = body[start..].trim();
    if !argument.is_empty() {
        arguments.push(argument);
    }
    arguments
}

fn direct_assembly_template(argument: &str) -> Option<Vec<String>> {
    let argument = argument.trim();
    let bytes = argument.as_bytes();
    if let Some((_content_start, _content_end, after)) = raw_string_bounds(bytes, 0) {
        return (after == bytes.len()).then(|| assembly_strings_from_macro(argument));
    }
    if bytes.first() == Some(&b'"') {
        let closing = quoted_string_end(bytes, 0)?;
        if closing + 1 != bytes.len() {
            return None;
        }
        assert!(
            !argument[1..closing].contains('\\'),
            "escaped assembly templates cannot be audited as literal instructions: {argument}"
        );
        return Some(assembly_strings_from_macro(argument));
    }
    let macro_len = "include_str!".len();
    if bytes.starts_with(b"include_str!") {
        let mut open = macro_len;
        while bytes
            .get(open)
            .is_some_and(|byte| byte.is_ascii_whitespace())
        {
            open += 1;
        }
        if bytes.get(open) != Some(&b'(') {
            return None;
        }
        let close = matching_parenthesis(argument, open);
        return (argument[close + 1..].trim().is_empty()
            && direct_rust_string_literal(&argument[open + 1..close]).is_some())
        .then(Vec::new);
    }
    None
}

fn is_static_assembly_operand_argument(argument: &str) -> bool {
    fn starts_operand(value: &str) -> bool {
        [
            "in(",
            "out(",
            "lateout(",
            "inout(",
            "inlateout(",
            "const ",
            "sym ",
            "label ",
            "options(",
            "clobber_abi(",
        ]
        .iter()
        .any(|prefix| value.starts_with(prefix))
    }

    let argument = argument.trim();
    if starts_operand(argument) {
        return true;
    }
    let Some((name, value)) = argument.split_once('=') else {
        return false;
    };
    let name = name.trim();
    !name.is_empty()
        && name
            .bytes()
            .all(|byte| byte == b'_' || byte.is_ascii_alphanumeric())
        && starts_operand(value.trim_start())
}

fn rust_assembly_operands(source: &str) -> Vec<String> {
    rust_assembly_macro_bodies(source)
        .iter()
        .flat_map(|body| {
            let mut templates = Vec::new();
            let mut saw_template = false;
            for argument in top_level_assembly_arguments(body) {
                if let Some(mut strings) = direct_assembly_template(argument) {
                    assert!(
                        !saw_template || !is_static_assembly_operand_argument(argument),
                        "assembly template inventory changed after operand boundary"
                    );
                    saw_template = true;
                    templates.append(&mut strings);
                    continue;
                }
                assert!(
                    saw_template && is_static_assembly_operand_argument(argument),
                    "assembly template must be a direct string literal or literal include_str!"
                );
                break;
            }
            assert!(saw_template, "assembly macro must expose a static template");
            templates
        })
        .collect()
}

fn direct_rust_string_literal(source: &str) -> Option<String> {
    let source = source.trim();
    let bytes = source.as_bytes();
    if let Some((content_start, content_end, after)) = raw_string_bounds(bytes, 0) {
        return (after == bytes.len()).then(|| source[content_start..content_end].to_owned());
    }
    if bytes.first() != Some(&b'"') {
        return None;
    }
    let closing = quoted_string_end(bytes, 0)?;
    if closing + 1 != bytes.len() || source[1..closing].contains('\\') {
        return None;
    }
    Some(source[1..closing].to_owned())
}

fn static_assembly_include_paths(source: &str, source_path: &Path) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    for body in rust_assembly_macro_bodies(source) {
        let bytes = body.as_bytes();
        let mut cursor = 0;
        while cursor < bytes.len() {
            if let Some((_content_start, _content_end, after)) = raw_string_bounds(bytes, cursor) {
                cursor = after;
                continue;
            }
            if bytes[cursor] == b'\'' {
                cursor = rust_char_literal_end(bytes, cursor)
                    .map(|closing| closing + 1)
                    .unwrap_or(cursor + 1);
                continue;
            }
            if bytes[cursor] == b'"' {
                cursor = quoted_string_end(bytes, cursor)
                    .map(|closing| closing + 1)
                    .expect("balanced Rust assembly string");
                continue;
            }
            let include = if bytes[cursor..].starts_with(b"include_str!") {
                Some(("include_str!".len(), false))
            } else if bytes[cursor..].starts_with(b"include_bytes!") {
                Some(("include_bytes!".len(), true))
            } else {
                None
            };
            let Some((macro_len, binary_include)) = include else {
                cursor += 1;
                continue;
            };
            let boundary_is_identifier = cursor != 0
                && matches!(
                    bytes[cursor - 1],
                    b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'_'
                );
            if boundary_is_identifier {
                cursor += macro_len;
                continue;
            }
            assert!(
                !binary_include,
                "assembly include_bytes! cannot be audited as native assembly source"
            );
            let mut open = cursor + macro_len;
            while bytes
                .get(open)
                .is_some_and(|byte| byte.is_ascii_whitespace())
            {
                open += 1;
            }
            assert_eq!(
                bytes.get(open),
                Some(&b'('),
                "assembly include_str! must have a direct argument list"
            );
            let close = matching_parenthesis(&body, open);
            let relative = direct_rust_string_literal(&body[open + 1..close])
                .expect("assembly include_str! path must be a statically resolvable literal");
            let parent = source_path
                .parent()
                .expect("Rust assembly source must have a parent directory");
            paths.push(parent.join(relative));
            cursor = close + 1;
        }
    }
    paths
}

fn compact_assembly(operand: &str) -> String {
    operand
        .chars()
        .filter(|character| !character.is_ascii_whitespace())
        .collect()
}

const AARCH64_EXCEPTION_RETURN_WORDS_V1: [u32; 3] = [
    0xd69f_03e0, // ERET
    0xd69f_0bff, // ERETAA
    0xd69f_0fff, // ERETAB
];

fn direct_assembly_u32_literal(value: &str) -> Option<u32> {
    let compact = value
        .trim()
        .strip_prefix('#')
        .unwrap_or(value.trim())
        .replace('_', "");
    compact
        .strip_prefix("0x")
        .or_else(|| compact.strip_prefix("0X"))
        .map_or_else(
            || compact.parse::<u32>().ok(),
            |hex| u32::from_str_radix(hex, 16).ok(),
        )
}

fn reject_raw_exception_return_directive(instruction: &str) {
    let mut tokens = instruction.split_ascii_whitespace();
    let Some(directive) = tokens.next() else {
        return;
    };
    if !matches!(
        directive.to_ascii_lowercase().as_str(),
        ".inst" | ".word" | ".long"
    ) {
        return;
    }
    let operands = instruction[directive.len()..].trim();
    assert!(
        !operands.is_empty(),
        "raw assembly directive must expose direct audited literals"
    );
    for operand in operands.split(',') {
        let word = direct_assembly_u32_literal(operand).unwrap_or_else(|| {
            panic!("raw assembly directive must expose direct audited literals")
        });
        assert!(
            !AARCH64_EXCEPTION_RETURN_WORDS_V1.contains(&word),
            "raw encoded AArch64 exception return is forbidden"
        );
    }
}

fn assembly_operand_is_exception_return(operand: &str) -> bool {
    let mut found = false;
    for statement in operand.split(';') {
        let instruction = statement
            .rsplit_once(':')
            .map_or(statement, |(_, instruction)| instruction)
            .trim();
        reject_raw_exception_return_directive(instruction);
        let mnemonic = instruction
            .split_ascii_whitespace()
            .next()
            .map(str::to_ascii_lowercase);
        found |= matches!(mnemonic.as_deref(), Some("eret" | "eretaa" | "eretab"));
    }
    found
}

fn collect_kernel_assembly_sources(root: &Path, sources: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(root).expect("kernel source directory") {
        let path = entry.expect("kernel source entry").path();
        if path.is_dir() {
            collect_kernel_assembly_sources(&path, sources);
        } else if path
            .extension()
            .and_then(|extension| extension.to_str())
            .is_some_and(|extension| matches!(extension, "rs" | "S" | "s" | "asm" | "inc"))
        {
            sources.push(
                path.canonicalize()
                    .expect("kernel assembly source must remain canonicalizable"),
            );
        }
    }
}

fn native_assembly_operands(source: &str, semicolon_is_comment: bool) -> Vec<String> {
    source
        .lines()
        .map(|line| {
            let instruction = line
                .split_once("//")
                .map_or(line, |(instruction, _)| instruction);
            let instruction = instruction
                .split_once('@')
                .map_or(instruction, |(instruction, _)| instruction);
            let instruction = if semicolon_is_comment {
                instruction
                    .split_once(';')
                    .map_or(instruction, |(instruction, _)| instruction)
            } else {
                instruction
            };
            instruction.trim().to_ascii_lowercase()
        })
        .collect()
}

fn exception_return_sites_for_path(
    path: &Path,
    operands: impl IntoIterator<Item = String>,
) -> Vec<String> {
    let path = path.to_string_lossy().replace('\\', "/");
    operands
        .into_iter()
        .filter(|operand| assembly_operand_is_exception_return(operand))
        .map(|_| path.clone())
        .collect()
}

fn unique_assembly_label(operands: &[String], label: &str) -> usize {
    let prefix = format!("{label}:");
    let matches: Vec<_> = operands
        .iter()
        .enumerate()
        .filter(|(_, operand)| operand.starts_with(&prefix))
        .collect();
    assert_eq!(
        matches.len(),
        1,
        "{label} must have one assembly definition"
    );
    matches[0].0
}

fn matching_brace(source: &str, open: usize) -> usize {
    let bytes = source.as_bytes();
    assert_eq!(bytes[open], b'{');
    let mut depth = 1usize;
    let mut cursor = open + 1;
    while cursor < bytes.len() {
        if let Some((_content_start, _content_end, after)) = raw_string_bounds(bytes, cursor) {
            cursor = after;
            continue;
        }
        match bytes[cursor] {
            b'\'' => {
                cursor = rust_char_literal_end(bytes, cursor)
                    .map(|closing| closing + 1)
                    .unwrap_or(cursor + 1);
            }
            b'"' => {
                cursor = quoted_string_end(bytes, cursor)
                    .map(|closing| closing + 1)
                    .expect("balanced Rust string in item body");
            }
            b'{' => {
                depth += 1;
                cursor += 1;
            }
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return cursor;
                }
                cursor += 1;
            }
            _ => cursor += 1,
        }
    }
    panic!("unbalanced Rust source body")
}

#[test]
fn dispatch_flushes_locally_and_scoped_restore_requires_broadcast_completion() {
    let paging = include_str!("../../arch/aarch64/paging.rs");
    let between = |start: &str, end: &str| {
        let tail = &paging[paging.find(start).expect("source start marker")..];
        &tail[..tail.find(end).expect("source end marker")]
    };
    // The flush of a switch is this CPU's alone.
    let local = between(
        "unsafe fn tlb_flush_local_v1() {",
        "unsafe fn install_ttbr0_with_full_barriers(",
    );
    assert!(local.contains("\"tlbi vmalle1\""));
    assert!(!local.contains("vmalle1is"));
    // Dispatch installs through it. An equal TTBR0 value
    // never skips the flush: a released root page can be the next root.
    let write = between(
        "unsafe fn write_ttbr0(",
        "/// Install the supplied user translation tables into TTBR0.",
    );
    assert!(write.contains("tlb_flush_local_v1();"));
    assert!(!write.contains("tlb_flush_all()"));
    let activate = between(
        "pub(super) unsafe fn activate_user_tables(",
        "pub fn alloc_user_block_2m()",
    );
    assert!(activate.contains("if l0 != 0 {\n            write_ttbr0(l0);"));
    assert!(!activate.contains("read_ttbr0()"));
    // Scoped installs and restores retain custody until broadcast completion.
    let context = include_str!("../../arch/aarch64/usermode/context.rs");
    for root in ["predecessor_raw", "installed_raw_ttbr0"] {
        assert!(context.contains(&alloc::format!("install_ttbr0_with_full_barriers({root})")));
        assert!(context.contains(&alloc::format!(
            "readback != {root} || !completion.is_complete()"
        )));
    }
    let full = between(
        "unsafe fn install_ttbr0_with_full_barriers(",
        "pub(crate) fn ttbr_base(",
    );
    assert!(full.contains("tlb_shootdown_inner_shareable_all_v1()"));
    assert_eq!(
        paging
            .matches("install_ttbr0_with_full_barriers(parked_root_phys)")
            .count(),
        2
    );
    let writer = between(
        "unsafe fn replace_leaf_in_context(",
        "pub(crate) enum DataLeafRunChange {",
    );
    assert!(
        writer
            .matches("tlb_shootdown_inner_shareable_all_v1()")
            .count()
            >= 3
    );
    assert!(!writer.contains("tlb_flush_local_v1"));
}

#[test]
fn a_demand_leaf_is_published_without_a_tlb_invalidation() {
    let paging = include_str!("../../arch/aarch64/paging.rs");
    let between = |start: &str, end: &str| {
        let tail = &paging[paging.find(start).expect("source start marker")..];
        &tail[..tail.find(end).expect("source end marker")]
    };
    // The store is completed by barriers alone and still takes its place
    // among the completed publications.
    let publish = between(
        "unsafe fn publish_demand_leaf(",
        "fn next_completed_tlbi_sequence()",
    );
    let store_barrier = publish.find("\"dsb ishst\"").unwrap();
    let synchronize = publish.find("\"isb\"").unwrap();
    let ordered = publish.find("next_completed_tlbi_sequence()").unwrap();
    assert!(store_barrier < synchronize && synchronize < ordered);
    assert!(!publish.contains("\"tlbi "));
    // Only a slot that held no descriptor qualifies: nothing was cached for
    // it, which is what makes the missing invalidation correct.
    let receipt = between(
        "ExactDescriptorShootdownV1::DemandLeaf { va, sequence } =>",
        "ExactDescriptorShootdownV1::NoChange =>",
    );
    for check in [
        "self.previous_descriptor() == 0",
        "self.replacement_descriptor() & UXN_PXN == UXN_PXN",
        "ExactUserDescriptorKindV1::Leaf4K",
    ] {
        assert!(receipt.contains(check), "missing {check}");
    }
    let writer = between(
        "unsafe fn replace_leaf_in_context(",
        "pub(crate) enum DataLeafRunChange {",
    );
    assert!(writer.contains("LeafWrite::Demand(leaf) => (None, Some(leaf), true, false)"));
    assert_eq!(writer.matches("publish_demand_leaf(va)").count(), 1);
    assert_eq!(paging.matches("publish_demand_leaf(").count(), 2);
}

#[test]
fn unpublished_installs_share_one_broadcast_after_the_last_store() {
    let paging = include_str!("../../arch/aarch64/paging.rs");
    let between = |start: &str, end: &str| {
        let tail = &paging[paging.find(start).expect("source start marker")..];
        &tail[..tail.find(end).expect("source end marker")]
    };
    let apply = between(
        "    pub(crate) fn apply(&mut self) -> Result<(), MappingLeaseKernelError> {",
        "    pub(crate) fn commit_to_closed_proc_exact(",
    );
    // Only a missing leaf takes the install without its own broadcast.
    let install = apply
        .find("install_unpublished_leaf_in_context(&self.context, va, after, &self.mutation)")
        .expect("unpublished install");
    let missing = apply[..install]
        .rfind("before: 0,")
        .expect("missing leaf arm");
    let replace = apply
        .find("replace_user_page_desc_4k_exact_guarded_in_context(")
        .expect("ordinary replacement");
    assert!(missing < install && install < replace);
    // One completed broadcast follows the loop and becomes the sequence the
    // commit requires.
    let pending = apply.rfind("if installs_await_broadcast {").unwrap();
    let broadcast = apply
        .rfind("tlb_shootdown_inner_shareable_all_v1()")
        .unwrap();
    let recorded = apply
        .rfind("self.last_shootdown_sequence = completion.sequence();")
        .unwrap();
    assert!(replace < pending && pending < broadcast && broadcast < recorded);
    assert_eq!(
        apply
            .matches("tlb_shootdown_inner_shareable_all_v1()")
            .count(),
        1
    );

    let writer = between(
        "unsafe fn replace_leaf_in_context(",
        "pub(crate) enum DataLeafRunChange {",
    );
    // The writer leaves the invalidation out only for that request.
    assert_eq!(writer.matches("LeafWrite::Unpublished(leaf)").count(), 1);
    assert_eq!(
        writer
            .matches("ExactDescriptorShootdownV1::UnpublishedInstall")
            .count(),
        1
    );
    let receipt = between(
        "ExactDescriptorShootdownV1::UnpublishedInstall => {",
        "const fn is_unpublished_install(&self) -> bool {",
    );
    for check in [
        "self.plan.byte_len == 4096",
        "ExactUserDescriptorKindV1::Leaf4K",
        "self.previous_descriptor() == 0",
        "self.replacement_descriptor() != 0",
    ] {
        assert!(receipt.contains(check), "missing {check}");
    }
    // Nothing outside the unpublished transaction can request it.
    assert_eq!(
        paging
            .matches("install_unpublished_leaf_in_context(")
            .count(),
        2
    );
    assert!(apply.contains("previous_region == Some(l2_region_base)"));
}

fn rust_function_body<'a>(source: &'a str, signature: &str) -> &'a str {
    let signature_start = source
        .find(signature)
        .unwrap_or_else(|| panic!("missing Rust function signature: {signature}"));
    let body_open = signature_start
        + source[signature_start..]
            .find('{')
            .unwrap_or_else(|| panic!("missing Rust function body: {signature}"));
    let body_close = matching_brace(source, body_open);
    &source[body_open + 1..body_close]
}

fn identity(root: u64) -> AddressSpaceIdentity {
    AddressSpaceIdentity {
        root,
        arch_context: core::array::from_fn(|index| root + (index as u64 + 1) * 4096),
    }
}

fn request(id: u64, expected_incarnation: u64) -> MappingLeaseBindRequestV1 {
    request_with_range_count(id, expected_incarnation, 1)
}

fn request_with_range_count(
    id: u64,
    expected_incarnation: u64,
    range_count: u32,
) -> MappingLeaseBindRequestV1 {
    MappingLeaseBindRequestV1 {
        version: MAPPING_LEASE_VERSION_V1,
        header_len: size_of::<MappingLeaseBindRequestV1>() as u16,
        flags: 0,
        range_count,
        reserved0: 0,
        client_request_id: id,
        expected_address_space_incarnation: expected_incarnation,
    }
}

fn range(start: u64, pages: u64) -> MappingLeaseRangeV1 {
    MappingLeaseRangeV1 {
        start_va: start,
        byte_len: pages * MAPPING_LEASE_PAGE_SIZE_V1,
        required_perms: MAPPING_LEASE_PERM_READ | MAPPING_LEASE_PERM_WRITE,
        reserved0: 0,
    }
}

fn observe(_root: u64, va: u64) -> Option<MappingLeasePageObservation> {
    Some(MappingLeasePageObservation {
        physical_base: 0x8000_0000 + (va & 0x0fff_ffff),
        actual_perms: MAPPING_LEASE_PERM_READ | MAPPING_LEASE_PERM_WRITE,
    })
}

#[test]
fn prepared_attach_drop_join_duplicate_and_zero_lease_registration_are_exact() {
    let mut registry = MappingLeaseRegistry::new();
    let leased_identity = identity(0x3900_0000);
    let incarnation = registry.attach_pid(2, leased_identity).unwrap();

    let dropped = registry
        .prepare_attach_pid_identity(3, leased_identity)
        .expect("join preflight");
    assert!(dropped.requires_empty_identity_writer());
    drop(dropped);
    assert_eq!(registry.incarnation_for_pid(3), None);

    let prepared = registry
        .prepare_attach_pid_identity(3, leased_identity)
        .expect("exact join preflight");
    let joined = registry.commit_prepared_attach_identity_infallible(prepared);
    assert!(joined.joined());
    assert_eq!(joined.incarnation(), Some(incarnation));
    assert_eq!(registry.identity_for_pid(3), Some(leased_identity));

    let duplicate = registry
        .prepare_attach_pid_identity(3, leased_identity)
        .expect("duplicate exact preflight");
    assert!(!duplicate.requires_empty_identity_writer());
    let duplicate = registry.commit_prepared_attach_identity_infallible(duplicate);
    assert!(!duplicate.joined());
    assert_eq!(duplicate.incarnation(), Some(incarnation));

    let untracked_identity = identity(0x3910_0000);
    let untracked = registry
        .prepare_attach_pid_identity(4, untracked_identity)
        .expect("zero-lease root identity registration preflight");
    assert!(untracked.requires_empty_identity_writer());
    let dropped_incarnation = untracked
        .expected_incarnation()
        .expect("registration allocates exact incarnation before commit");
    drop(untracked);
    assert_eq!(registry.identity_for_pid(4), None);
    let untracked = registry
        .prepare_attach_pid_identity(4, untracked_identity)
        .expect("repeat zero-lease registration");
    let committed_incarnation = untracked
        .expected_incarnation()
        .expect("repeat registration has exact incarnation");
    assert!(committed_incarnation > dropped_incarnation);
    let untracked = registry.commit_prepared_attach_identity_infallible(untracked);
    assert!(untracked.joined());
    assert_eq!(untracked.incarnation(), Some(committed_incarnation));
    assert_eq!(registry.identity_for_pid(4), Some(untracked_identity));
}

#[test]
fn prepared_attach_rejects_wrong_identity_retiring_reserved_and_full_membership() {
    let mut registry = MappingLeaseRegistry::new();
    let live_identity = identity(0x3920_0000);
    registry.attach_pid(10, live_identity).unwrap();
    let wrong_identity = AddressSpaceIdentity {
        root: live_identity.root,
        arch_context: core::array::from_fn(|i| (i as u64 + 1) * 0x11),
    };
    assert!(matches!(
        registry.prepare_attach_pid_identity(11, wrong_identity),
        Err(MappingLeaseKernelError::Busy)
    ));
    assert!(matches!(
        registry.prepare_attach_pid_identity(10, wrong_identity),
        Err(MappingLeaseKernelError::Busy)
    ));

    let retiring_identity = identity(0x3930_0000);
    registry.attach_pid(20, retiring_identity).unwrap();
    registry
        .detach_pid(20, MAPPING_LEASE_INVALIDATION_OWNER_TEARDOWN)
        .unwrap();
    assert!(matches!(
        registry.prepare_attach_pid_identity(21, retiring_identity),
        Err(MappingLeaseKernelError::Busy)
    ));

    let full_identity = identity(0x3950_0000);
    let full_members =
        (1000..1000 + MAPPING_LEASE_MAX_ADDRESS_SPACE_MEMBERS as u32).collect::<Vec<_>>();
    registry.attach_pids(&full_members, full_identity).unwrap();
    assert!(matches!(
        registry.prepare_attach_pid_identity(9000, full_identity),
        Err(MappingLeaseKernelError::NoMemory)
    ));
}

#[test]
fn overlap_and_same_id_drift_fail_closed() {
    let mut registry = MappingLeaseRegistry::new();
    let incarnation = registry.attach_pid(2, identity(0x4000)).unwrap();
    let base = [range(0x3000_0000, 2)];
    registry
        .bind(2, request(7, incarnation), &base, 8, observe)
        .unwrap();
    let overlap = [range(0x3000_1000, 1)];
    assert_eq!(
        registry.bind(2, request(8, incarnation), &overlap, 8, observe),
        Err(MappingLeaseKernelError::Busy)
    );
    assert_eq!(
        registry.bind(2, request(7, incarnation), &overlap, 8, observe),
        Err(MappingLeaseKernelError::Busy)
    );
}

#[test]
fn mutation_overlap_capacity_and_permission_are_rejected() {
    let mut registry = MappingLeaseRegistry::new();
    let incarnation = registry.attach_pid(2, identity(0x4000)).unwrap();
    let ranges = [range(0x3000_0000, 2)];
    assert_eq!(
        registry.bind(2, request(1, incarnation), &ranges, 0, observe),
        Err(MappingLeaseKernelError::SpanCapacity(1))
    );
    let bound = registry
        .bind(2, request(1, incarnation), &ranges, 8, observe)
        .unwrap();
    assert_eq!(bound.spans.len(), 1);
    assert!(!registry.mutation_allowed_for_pid(2, 0x3000_1000, 4096));
    assert!(registry.mutation_allowed_for_pid(2, 0x3100_0000, 4096));
    let denied = |_root: u64, va: u64| {
        Some(MappingLeasePageObservation {
            physical_base: 0x8000_0000 + (va & 0x0fff_ffff),
            actual_perms: MAPPING_LEASE_PERM_READ,
        })
    };
    assert_eq!(
        registry.bind(
            2,
            request(2, incarnation),
            &[range(0x3200_0000, 1)],
            8,
            denied
        ),
        Err(MappingLeaseKernelError::PermissionDenied)
    );
}

#[test]
fn address_space_table_is_bounded_and_reusable_without_identity_reuse() {
    let mut registry = MappingLeaseRegistry::new();
    let mut last_incarnation = 0;
    for index in 0..MAPPING_LEASE_MAX_ADDRESS_SPACES {
        let pid = u32::try_from(index + 1).unwrap();
        let root = 0x10_0000 + u64::try_from(index).unwrap() * 0x1000;
        last_incarnation = registry.attach_pid(pid, identity(root)).unwrap();
    }
    assert_eq!(
        registry.attach_pid(1000, identity(0x90_0000)),
        Err(MappingLeaseKernelError::NoMemory)
    );

    registry
        .detach_pid(1, MAPPING_LEASE_INVALIDATION_OWNER_TEARDOWN)
        .unwrap();
    let reused = registry.attach_pid(1000, identity(0x90_0000)).unwrap();
    assert!(reused > last_incarnation);
}

#[test]
fn root_bound_virtual_mutation_rejects_only_the_leased_address_space() {
    let mut registry = MappingLeaseRegistry::new();
    let incarnation = registry.attach_pid(2, identity(0x4000)).unwrap();
    let ranges = [range(0x3000_0000, 2)];
    registry
        .bind(2, request(81, incarnation), &ranges, 8, observe)
        .unwrap();

    assert!(!registry.mutation_allowed_for_root(0x4000, 0x3000_1000, 4096));
    assert!(registry.mutation_allowed_for_root(0x4000, 0x3100_0000, 4096));
    assert!(registry.mutation_allowed_for_root(0x8000, 0x3000_1000, 4096));
    assert!(!registry.mutation_allowed_for_root(0, 0x3000_1000, 4096));
    assert!(!registry.mutation_allowed_for_root(0x4000, u64::MAX - 1, 4096));
}

#[test]
fn deferred_mutation_batch_guard_is_exact_and_releases_both_global_locks() {
    let roots = [0x7ff0_1000, 0x7ff0_2000];

    assert!(matches!(
        acquire_deferred_mutation_batch_guard_for_roots_exact_v1([0, roots[1]]),
        Err(MappingLeaseKernelError::Invalid)
    ));
    assert!(matches!(
        acquire_deferred_mutation_batch_guard_for_roots_exact_v1([roots[0], 0]),
        Err(MappingLeaseKernelError::Invalid)
    ));
    assert!(matches!(
        acquire_deferred_mutation_batch_guard_for_roots_exact_v1([roots[0], roots[0]]),
        Err(MappingLeaseKernelError::Invalid)
    ));

    let guard = acquire_deferred_mutation_batch_guard_for_roots_exact_v1(roots)
        .expect("fresh distinct roots must share one exact batch guard");
    assert_eq!(guard.roots_exact(), roots);
    assert!(guard.revalidate_exact(roots));
    assert!(!guard.revalidate_exact([roots[1], roots[0]]));
    assert!(guard.permits_virtual_mutation(roots[0], 0x7100_0000, 0x1000));
    assert!(guard.permits_virtual_mutation(roots[1], 0x7200_0000, 0x1000));
    assert!(!guard.permits_virtual_mutation(0x7ff0_3000, 0x7100_0000, 0x1000));
    assert!(guard.permits_physical_reclaim(0x8100_0000, 0x1000));
    assert!(!guard.permits_physical_reclaim(0x8100_0001, 0x1000));
    assert!(!guard.permits_physical_reclaim(0x8100_0000, 0));
    assert!(
        MAPPING_LEASE_LIFECYCLE.try_lock().is_none(),
        "batch owner must retain the one lifecycle acquisition"
    );
    assert!(
        MAPPING_LEASE_REGISTRY.try_lock().is_none(),
        "batch owner must retain the one registry acquisition"
    );

    drop(guard);

    let lifecycle = MAPPING_LEASE_LIFECYCLE
        .try_lock()
        .expect("batch drop must release lifecycle custody");
    let registry = MAPPING_LEASE_REGISTRY
        .try_lock()
        .expect("batch drop must release registry custody");
    drop(registry);
    drop(lifecycle);
}

#[test]
fn retiring_root_rejects_bind_and_normal_mutation_until_completion() {
    let mut registry = MappingLeaseRegistry::new();
    let incarnation = registry.attach_pid(2, identity(0x4000)).unwrap();
    let ranges = [range(0x3000_0000, 1)];
    let bound = registry
        .bind(2, request(83, incarnation), &ranges, 8, observe)
        .unwrap();
    assert_eq!(
        registry.detach_pid(2, MAPPING_LEASE_INVALIDATION_OWNER_TEARDOWN),
        Err(MappingLeaseKernelError::Busy),
        "a live lease keeps the root of its address space"
    );
    assert!(!registry.is_root_retiring(0x4000));
    assert!(registry.rollback_new_lease(bound.receipt.lease_id));
    registry
        .detach_pid(2, MAPPING_LEASE_INVALIDATION_OWNER_TEARDOWN)
        .unwrap();

    assert!(registry.is_root_retiring(0x4000));
    assert!(!registry.mutation_allowed_for_root(0x4000, 0x3100_0000, 4096));
    assert_eq!(
        registry.attach_pid(3, identity(0x4000)),
        Err(MappingLeaseKernelError::Busy)
    );
    assert_eq!(registry.complete_retirement(0x4000), Some(incarnation));
    assert!(registry.mutation_allowed_for_root(0x4000, 0x3100_0000, 4096));
}

#[test]
fn untracked_root_retirement_is_sticky_and_retry_is_idempotent() {
    let mut registry = MappingLeaseRegistry::new();

    registry.ensure_untracked_root_retiring(0x8000).unwrap();
    registry.ensure_untracked_root_retiring(0x8000).unwrap();
    assert!(registry.is_root_retiring(0x8000));
    assert!(!registry.mutation_allowed_for_root(0x8000, 0x3000_0000, 4096));
    assert_eq!(registry.complete_retirement(0x8000), Some(0));
    assert!(registry.mutation_allowed_for_root(0x8000, 0x3000_0000, 4096));
}

#[test]
fn proc_table_last_owner_decision_must_match_registry_membership() {
    let mut registry = MappingLeaseRegistry::new();
    registry.attach_pid(2, identity(0x4000)).unwrap();
    registry.attach_pid(3, identity(0x4000)).unwrap();

    assert_eq!(
        registry.detach_pid_for_root_teardown(2, MAPPING_LEASE_INVALIDATION_OWNER_TEARDOWN, true,),
        Err(MappingLeaseKernelError::Busy)
    );
    assert_eq!(
        registry.incarnation_for_pid(2),
        registry.incarnation_for_pid(3)
    );
}

#[test]
fn physical_reclaim_rejects_every_alias_of_a_leased_span() {
    let mut registry = MappingLeaseRegistry::new();
    let incarnation = registry.attach_pid(2, identity(0x4000)).unwrap();
    let ranges = [range(0x3000_0000, 3)];
    let outcome = registry
        .bind(2, request(82, incarnation), &ranges, 8, observe)
        .unwrap();
    let physical = outcome.spans[0].physical_base;

    assert!(!registry.physical_reclaim_allowed(physical, 4096));
    assert!(!registry.physical_reclaim_allowed(physical + 4096, 4096));
    assert!(!registry.physical_reclaim_allowed(physical, 3 * 4096));
    assert!(registry.physical_reclaim_allowed(physical - 4096, 4096));
    assert!(registry.physical_reclaim_allowed(physical + 3 * 4096, 4096));
    assert!(!registry.physical_reclaim_allowed(physical + 1, 4096));
    assert!(!registry.physical_reclaim_allowed(u64::MAX - 4095, 4096));

    assert_eq!(
        registry.detach_pid(2, MAPPING_LEASE_INVALIDATION_OWNER_TEARDOWN),
        Err(MappingLeaseKernelError::Busy)
    );
    assert!(!registry.physical_reclaim_allowed(physical, 4096));
    assert!(registry.rollback_new_lease(outcome.receipt.lease_id));
    assert!(registry.physical_reclaim_allowed(physical, 4096));
}

#[test]
fn transient_output_owner_retains_ordered_pages_and_blocks_all_mapping_drift() {
    let mut registry = MappingLeaseRegistry::new();
    let pid = 0x0001_002a;
    let root = 0x4100_0000;
    let incarnation = registry.attach_pid(pid, identity(root)).unwrap();
    let start = 0x6000_0fd0;
    let pages = [
        MappingLeaseExactOutputPageV1::new(
            0,
            0x6000_0000,
            0x9000_0000,
            MAPPING_LEASE_PERM_READ | MAPPING_LEASE_PERM_WRITE,
        ),
        MappingLeaseExactOutputPageV1::new(
            1,
            0x6000_1000,
            0xa000_0000,
            MAPPING_LEASE_PERM_READ | MAPPING_LEASE_PERM_WRITE,
        ),
    ];
    let owner = registry
        .reserve_transient_output_mapping(pid, root, incarnation, 9, start, 96, &pages)
        .unwrap();
    assert_ne!(owner.lease_id(), 0);
    assert_eq!(owner.address_space_incarnation(), incarnation);
    assert_ne!(owner.mapping_epoch(), 0);
    assert_eq!(owner.mapping_generation(), 1);
    assert_eq!(owner.permission_generation(), 1);
    assert_eq!(owner.full_pid(), pid);
    assert_eq!(owner.root(), root);
    assert_eq!(owner.address_revision(), 9);
    assert_eq!(owner.exact_range(), (start, 96));
    assert_eq!(owner.ordered_pages(), pages.as_slice());
    assert_eq!(owner.ordered_pages()[0].page_index(), 0);
    assert_eq!(owner.ordered_pages()[0].virtual_page_base(), 0x6000_0000);
    assert_eq!(owner.ordered_pages()[0].physical_page_base(), 0x9000_0000);
    assert_eq!(
        owner.ordered_pages()[0].actual_perms(),
        MAPPING_LEASE_PERM_READ | MAPPING_LEASE_PERM_WRITE
    );
    assert_eq!(owner.ordered_pages()[1].page_index(), 1);
    assert_ne!(owner.canonical_digest(), [0; 32]);
    let first_digest = owner.canonical_digest();
    let first_epoch = owner.mapping_epoch();
    assert!(!registry.mutation_allowed_for_root(root, 0x6000_0000, 0x1000));
    assert!(!registry.mutation_allowed_for_root(root, 0x6000_1000, 0x1000));
    assert!(!registry.physical_reclaim_allowed(0x9000_0000, 0x1000));
    assert!(!registry.physical_reclaim_allowed(0xa000_0000, 0x1000));
    assert_eq!(
        registry.bind(
            pid,
            request(0x55, incarnation),
            &[range(0x6000_0000, 1)],
            2,
            observe,
        ),
        Err(MappingLeaseKernelError::Busy)
    );
    registry.release_transient_output_mapping(owner).unwrap();
    assert!(registry.mutation_allowed_for_root(root, 0x6000_0000, 0x2000));
    assert!(registry.physical_reclaim_allowed(0x9000_0000, 0x1000));
    let second = registry
        .reserve_transient_output_mapping(pid, root, incarnation, 9, start, 96, &pages)
        .unwrap();
    assert_ne!(second.mapping_epoch(), first_epoch);
    assert_ne!(second.canonical_digest(), first_digest);
    let mut forged = second.snapshot;
    forged.canonical_digest[0] ^= 1;
    let forged = MappingLeaseTransientOutputOwnerV1 {
        snapshot: forged,
        _not_send_sync: core::marker::PhantomData,
    };
    assert!(registry.transient_output_owner_matches(&second));
    assert!(!registry.transient_output_owner_matches(&forged));
    let (error, _) = registry
        .release_transient_output_mapping(forged)
        .expect_err("a different stored digest must keep the reservation");
    assert_eq!(error, MappingLeaseKernelError::Busy);
    registry.release_transient_output_mapping(second).unwrap();
}

#[test]
fn transient_output_rejects_reordered_pa_shape_and_permission_downgrade() {
    let mut registry = MappingLeaseRegistry::new();
    let pid = 0x0001_002b;
    let root = 0x4200_0000;
    let incarnation = registry.attach_pid(pid, identity(root)).unwrap();
    let reordered = [
        MappingLeaseExactOutputPageV1::new(
            0,
            0x6100_1000,
            0xa100_0000,
            MAPPING_LEASE_PERM_READ | MAPPING_LEASE_PERM_WRITE,
        ),
        MappingLeaseExactOutputPageV1::new(
            1,
            0x6100_0000,
            0x9100_0000,
            MAPPING_LEASE_PERM_READ | MAPPING_LEASE_PERM_WRITE,
        ),
    ];
    assert_eq!(
        registry.reserve_transient_output_mapping(
            pid,
            root,
            incarnation,
            1,
            0x6100_0fd0,
            96,
            &reordered,
        ),
        Err(MappingLeaseKernelError::PermissionDenied)
    );
    let readonly = [MappingLeaseExactOutputPageV1::new(
        0,
        0x6100_0000,
        0x9100_0000,
        MAPPING_LEASE_PERM_READ,
    )];
    assert_eq!(
        registry.reserve_transient_output_mapping(
            pid,
            root,
            incarnation,
            1,
            0x6100_0010,
            96,
            &readonly,
        ),
        Err(MappingLeaseKernelError::PermissionDenied)
    );
    let wrong_index = [MappingLeaseExactOutputPageV1::new(
        1,
        0x6100_0000,
        0x9100_0000,
        MAPPING_LEASE_PERM_READ | MAPPING_LEASE_PERM_WRITE,
    )];
    assert_eq!(
        registry.reserve_transient_output_mapping(
            pid,
            root,
            incarnation,
            1,
            0x6100_0010,
            96,
            &wrong_index,
        ),
        Err(MappingLeaseKernelError::PermissionDenied)
    );
}

#[test]
fn transient_output_owner_loss_is_sticky_typed_quarantine() {
    let mut registry = MappingLeaseRegistry::new();
    let pid = 0x0001_0032;
    let root = 0x4280_0000;
    let incarnation = registry.attach_pid(pid, identity(root)).unwrap();
    let pages = [MappingLeaseExactOutputPageV1::new(
        0,
        0x6180_0000,
        0x9180_0000,
        MAPPING_LEASE_PERM_READ | MAPPING_LEASE_PERM_WRITE,
    )];
    let owner = registry
        .reserve_transient_output_mapping(pid, root, incarnation, 5, 0x6180_0010, 96, &pages)
        .unwrap();
    assert!(registry.quarantine_transient_output_owner_loss(owner));
    assert!(!registry.mutation_allowed_for_root(root, 0x6180_0000, 0x1000));
    assert!(!registry.physical_reclaim_allowed(0x9180_0000, 0x1000));
    assert_eq!(
        registry.detach_pid(pid, MAPPING_LEASE_INVALIDATION_OWNER_TEARDOWN),
        Err(MappingLeaseKernelError::Busy)
    );
}

#[test]
fn transient_output_release_error_returns_exact_owner() {
    let mut registry = MappingLeaseRegistry::new();
    let pid = 0x0001_0033;
    let root = 0x4290_0000;
    let incarnation = registry.attach_pid(pid, identity(root)).unwrap();
    let pages = [MappingLeaseExactOutputPageV1::new(
        0,
        0x6190_0000,
        0x9190_0000,
        MAPPING_LEASE_PERM_READ | MAPPING_LEASE_PERM_WRITE,
    )];
    let owner = registry
        .reserve_transient_output_mapping(pid, root, incarnation, 6, 0x6190_0010, 96, &pages)
        .unwrap();
    let duplicate = MappingLeaseTransientOutputOwnerV1 {
        snapshot: owner.snapshot,
        _not_send_sync: core::marker::PhantomData,
    };
    // An owner whose saved view differs from the live entry releases nothing.
    let mut changed = owner.snapshot;
    changed.mapping_generation += 1;
    let (error, _) = registry
        .release_transient_output_mapping(MappingLeaseTransientOutputOwnerV1 {
            snapshot: changed,
            _not_send_sync: core::marker::PhantomData,
        })
        .unwrap_err();
    assert_eq!(error, MappingLeaseKernelError::Busy);
    registry.release_transient_output_mapping(owner).unwrap();
    let (error, returned) = registry
        .release_transient_output_mapping(duplicate)
        .expect_err("missing entry must retain caller custody");
    assert_eq!(error, MappingLeaseKernelError::Invalid);
    assert_eq!(returned.address_space_incarnation(), incarnation);
    assert_ne!(returned.canonical_digest(), [0; 32]);
}

#[test]
fn aarch64_entry_and_return_frontiers_are_host_audited() {
    let exception_production = include_str!("../../arch/aarch64/exception.rs");
    let operands = rust_assembly_operands(exception_production);

    for (label, expected) in [
        ("sync_el0_64", "sync_el0_64:bsync_el0_common"),
        ("irq_el0_64", "irq_el0_64:birq_common"),
        ("fiq_el0_64", "fiq_el0_64:movx0,#10;bvector_common"),
        ("serr_el0_64", "serr_el0_64:movx0,#11;bvector_common"),
        ("sync_el0_32", "sync_el0_32:bsync_el0_common"),
        ("irq_el0_32", "irq_el0_32:birq_common"),
        ("fiq_el0_32", "fiq_el0_32:movx0,#14;bvector_common"),
        ("serr_el0_32", "serr_el0_32:movx0,#15;bvector_common"),
    ] {
        let index = unique_assembly_label(&operands, label);
        assert_eq!(compact_assembly(&operands[index]), expected);
    }

    for (label, next_label, rust_call, origin_load, kind_load) in [
        (
            "vector_common",
            "sync_el0_common",
            "blexception_counter_tick",
            "mrsx0,spsr_el1",
            "movx1,#4",
        ),
        (
            "sync_el0_common",
            "__kagiroi_el0_eret_sync_frame_v1",
            "blsync_el0_rust",
            "mrsx0,spsr_el1",
            "movx1,#1",
        ),
        (
            "irq_common",
            "sync_el1t",
            "blirq_rust",
            "movx0,x9",
            "movx1,#0",
        ),
    ] {
        let start = unique_assembly_label(&operands, label);
        let end = unique_assembly_label(&operands, next_label);
        let body = &operands[start + 1..end];
        let hooks: Vec<_> = body
            .iter()
            .enumerate()
            .filter(|(_, operand)| compact_assembly(operand) == "blexecution_on_exception_entry")
            .collect();
        let rust_calls: Vec<_> = body
            .iter()
            .enumerate()
            .filter(|(_, operand)| compact_assembly(operand) == rust_call)
            .collect();
        assert_eq!(hooks.len(), 1, "{label} must release one entry claim");
        assert_eq!(
            rust_calls.len(),
            1,
            "{label} must have one bounded Rust entry"
        );
        let hook = hooks[0].0;
        assert!(
            hook < rust_calls[0].0,
            "{label} released after mutable Rust"
        );
        assert!(
            hook >= 2,
            "{label} must supply the complete two-argument entry ABI"
        );
        assert_eq!(
            compact_assembly(&body[hook - 2]),
            origin_load,
            "{label} must classify the immutable entry SPSR"
        );
        assert_eq!(
            compact_assembly(&body[hook - 1]),
            kind_load,
            "{label} must classify the adjacent entry kind"
        );
        assert!(
            body[..hook]
                .iter()
                .all(|operand| !compact_assembly(operand).starts_with("bl")),
            "{label} called mutable code before entry release"
        );
        if label == "irq_common" {
            let read = body
                .iter()
                .position(|operand| compact_assembly(operand) == "mrsx9,spsr_el1")
                .expect("IRQ immutable origin read");
            let save = body
                .iter()
                .position(|operand| compact_assembly(operand) == "strx9,[sp,#784]")
                .expect("IRQ immutable origin save");
            assert!(read < save && save < hook - 2);
        }
    }

    let return_indices: Vec<_> = operands
        .iter()
        .enumerate()
        .filter_map(|(index, operand)| {
            assembly_operand_is_exception_return(operand).then_some(index)
        })
        .collect();
    assert_eq!(return_indices.len(), 2, "exception vector return inventory");
    let mut previous_return = None;
    for return_index in return_indices {
        let start = previous_return.map_or(0, |index| index + 1);
        let hooks: Vec<_> = operands[start..return_index]
            .iter()
            .enumerate()
            .filter(|(_, operand)| compact_assembly(operand) == "blexecution_before_el0_eret")
            .collect();
        assert_eq!(hooks.len(), 1, "each return suffix must own one claim hook");
        let hook = start + hooks[0].0;
        assert_eq!(
            compact_assembly(&operands[hook - 1]),
            "mrsx0,spsr_el1",
            "return classification must use the live outgoing SPSR"
        );
        previous_return = Some(return_index);
    }

    let kernel_root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .canonicalize()
        .expect("kernel manifest root");
    let kernel_source_root = kernel_root.join("src");
    let mut sources = Vec::new();
    collect_kernel_assembly_sources(&kernel_source_root, &mut sources);
    sources.sort();
    sources.dedup();
    let source_set: BTreeSet<_> = sources.iter().cloned().collect();
    let mut scanned_external_includes = BTreeSet::new();
    let mut return_sites = Vec::new();
    for path in sources {
        let source = fs::read_to_string(&path).expect("read kernel assembly source");
        let extension = path.extension().and_then(|extension| extension.to_str());
        let operands = if extension == Some("rs") {
            for included in static_assembly_include_paths(&source, &path) {
                let included = included
                    .canonicalize()
                    .expect("statically included assembly must exist");
                if source_set.contains(&included)
                    || !scanned_external_includes.insert(included.clone())
                {
                    continue;
                }
                let included_source = fs::read_to_string(&included)
                    .expect("read statically included assembly source");
                let semicolon_is_comment = included
                    .extension()
                    .and_then(|extension| extension.to_str())
                    == Some("asm");
                return_sites.extend(exception_return_sites_for_path(
                    included.strip_prefix(&kernel_root).unwrap_or(&included),
                    native_assembly_operands(&included_source, semicolon_is_comment),
                ));
            }
            rust_assembly_operands(&source)
        } else {
            native_assembly_operands(&source, extension == Some("asm"))
        };
        return_sites.extend(exception_return_sites_for_path(
            path.strip_prefix(&kernel_root)
                .expect("kernel assembly source below kernel root"),
            operands,
        ));
    }
    return_sites.sort();
    assert_eq!(
        return_sites,
        [
            "src/arch/aarch64/entry.rs",
            "src/arch/aarch64/exception.rs",
            "src/arch/aarch64/exception.rs",
        ],
        "only the three audited exception-return frontiers may exist across kernel/src"
    );

    let boot = source_without_comments(include_str!("../../arch/aarch64/entry.rs"));
    let enter = boot
        .split_once("unsafe fn enter_user_mode(")
        .and_then(|(_, suffix)| suffix.split_once("unsafe fn enable_fp_simd_access"))
        .map(|(body, _)| body)
        .expect("boot EL0 return function");
    let hook = enter
        .find("exception::execution_before_el0_eret(spsr);")
        .expect("boot return claim hook");
    let assembly = enter
        .find("core::arch::asm!(")
        .expect("boot return assembly");
    assert!(hook < assembly);
    assert!(enter.contains("spsr = in(reg) spsr"));

    let selected = source_without_comments(include_str!("../../arch/aarch64/usermode/context.rs"));
    let prepare = selected
        .split_once("fn prepare_selected_dispatch(")
        .and_then(|(_, suffix)| suffix.split_once("fn commit_selected_dispatch_frontier("))
        .map(|(body, _)| body)
        .expect("selected dispatch preparation");
    let reserve = prepare
        .find("prepare_execution_user_return_claim(")
        .expect("selected return reservation");
    let final_target_check = prepare
        .find("target_context.spsr_el1 & 0xF != 0")
        .expect("selected EL0 target classification");
    assert!(reserve < final_target_check);
    let commit = selected
        .split_once("fn commit_selected_dispatch_frontier(")
        .and_then(|(_, suffix)| suffix.split_once("pub(crate) fn switch_selected_dispatch("))
        .map(|(body, _)| body)
        .expect("selected dispatch frontier");
    assert!(
        commit
            .find("publish_current_pid_exact_infallible(")
            .expect("current PID publication")
            < commit
                .find(".publish_active_infallible();")
                .expect("selected ActiveEL0 publication")
    );
}

#[test]
fn unpublished_mapping_attach_is_hidden_from_every_generic_reader_and_mutator() {
    let mut registry = MappingLeaseRegistry::new();
    let pid = (0x5au32 << abi::proc::PID_INDEX_BITS_V1) | 0x0ffe;
    let peer_pid = (0x5bu32 << abi::proc::PID_INDEX_BITS_V1) | 0x0ffd;
    let root = 0x7ffe_0000;
    let address_identity = identity(root);
    let prepared = registry
        .prepare_unpublished_pid_attach_exact(pid, root, 17, u64::from(pid), address_identity)
        .expect("fresh unpublished attach preparation");
    let expected_binding = prepared.binding();
    let binding = registry.commit_unpublished_pid_attach_hidden_infallible(prepared);
    assert_eq!(binding, expected_binding);
    assert!(registry.unpublished_pid_attach_resident_exact(binding));

    assert_eq!(registry.incarnation_for_pid(pid), None);
    assert_eq!(registry.incarnation_for_root(root), None);
    assert_eq!(registry.root_for_pid(pid), None);
    assert_eq!(registry.identity_for_pid(pid), None);
    assert_eq!(registry.live_lease_count_for_pid(pid), 0);
    assert_eq!(registry.mapping_generations_for_root(root), None);
    assert!(!registry.has_live_root(root));
    assert!(registry.root_identity_occupied_for_fresh_install(root));
    assert!(!registry.mutation_allowed_for_pid(pid, 0x6100_0000, MAPPING_LEASE_PAGE_SIZE_V1,));
    assert!(!registry.mutation_allowed_for_root(root, 0x6100_0000, MAPPING_LEASE_PAGE_SIZE_V1,));
    assert_eq!(
        registry.bind(
            pid,
            request(41, binding.address_space_incarnation),
            &[range(0x6100_0000, 1)],
            1,
            observe,
        ),
        Err(MappingLeaseKernelError::Invalid)
    );
    assert_eq!(
        registry.attach_pid(peer_pid, address_identity),
        Err(MappingLeaseKernelError::Busy),
        "a generic join cannot discover a selector-hidden generation root"
    );
    assert_eq!(
        registry.detach_pid(pid, MAPPING_LEASE_INVALIDATION_OWNER_TEARDOWN,),
        Err(MappingLeaseKernelError::Invalid)
    );
    assert_eq!(
        registry
            .detach_pid_for_root_teardown(pid, MAPPING_LEASE_INVALIDATION_OWNER_TEARDOWN, true,),
        Err(MappingLeaseKernelError::Invalid)
    );
    assert!(registry.unpublished_pid_attach_resident_exact(binding));

    assert!(registry.rollback_unpublished_pid_attach_hidden_exact(binding));
    assert!(!registry.has_live_root(root));
    assert!(registry.mutation_allowed_for_root(root, 0x6100_0000, MAPPING_LEASE_PAGE_SIZE_V1,));
}

#[test]
fn unpublished_mapping_attach_pair_reserves_distinct_future_slots_and_commits_atomically() {
    let mut registry = MappingLeaseRegistry::new();
    let pids = [
        (0x61u32 << abi::proc::PID_INDEX_BITS_V1) | 0x0ffa,
        (0x62u32 << abi::proc::PID_INDEX_BITS_V1) | 0x0ff9,
    ];
    let roots = [0x7ffa_0000, 0x7ff9_0000];
    let prepared = registry
        .prepare_unpublished_pid_attach_pair_exact([
            (
                pids[0],
                roots[0],
                21,
                u64::from(pids[0]),
                identity(roots[0]),
            ),
            (
                pids[1],
                roots[1],
                22,
                u64::from(pids[1]),
                identity(roots[1]),
            ),
        ])
        .expect("fresh unpublished pair preparation");
    let bindings = prepared.bindings();

    assert_ne!(bindings[0].binding_slot, bindings[1].binding_slot);
    assert_ne!(bindings[0].address_space_incarnation, 0);
    assert_ne!(bindings[1].address_space_incarnation, 0);
    assert_ne!(
        bindings[0].address_space_incarnation,
        bindings[1].address_space_incarnation
    );
    assert!(!registry.has_live_root(roots[0]));
    assert!(!registry.has_live_root(roots[1]));

    let committed = registry.commit_unpublished_pid_attach_pair_hidden_infallible(prepared);
    assert_eq!(committed, bindings);
    assert!(registry.unpublished_pid_attach_resident_exact(committed[0]));
    assert!(registry.unpublished_pid_attach_resident_exact(committed[1]));

    assert!(registry.rollback_unpublished_pid_attach_hidden_exact(committed[1]));
    assert!(registry.rollback_unpublished_pid_attach_hidden_exact(committed[0]));
    assert!(registry.mutation_allowed_for_root(roots[0], 0x6100_0000, 0x1000));
    assert!(registry.mutation_allowed_for_root(roots[1], 0x6200_0000, 0x1000));
}

#[test]
fn unpublished_mapping_attach_pair_rejects_duplicate_identity_mutation_zero() {
    let mut registry = MappingLeaseRegistry::new();
    let pid = (0x63u32 << abi::proc::PID_INDEX_BITS_V1) | 0x0ff8;
    let peer = (0x64u32 << abi::proc::PID_INDEX_BITS_V1) | 0x0ff7;
    let root = 0x7ff8_0000;

    assert!(matches!(
        registry.prepare_unpublished_pid_attach_pair_exact([
            (pid, root, 23, u64::from(pid), identity(root)),
            (pid, 0x7ff7_0000, 24, u64::from(pid), identity(0x7ff7_0000)),
        ]),
        Err(MappingLeaseKernelError::Invalid)
    ));
    assert!(matches!(
        registry.prepare_unpublished_pid_attach_pair_exact([
            (pid, root, 23, u64::from(pid), identity(root)),
            (peer, root, 24, u64::from(peer), identity(root)),
        ]),
        Err(MappingLeaseKernelError::Invalid)
    ));
    let prepared = registry
        .prepare_unpublished_pid_attach_exact(pid, root, 23, u64::from(pid), identity(root))
        .expect("duplicate pair rejection must not consume a registry incarnation");
    assert_eq!(prepared.binding().address_space_incarnation, 1);
}

#[test]
fn duplicate_unpublished_binding_is_ambiguous_and_fails_closed_without_cleanup() {
    let mut registry = MappingLeaseRegistry::new();
    let pid = (0x5cu32 << abi::proc::PID_INDEX_BITS_V1) | 0x0ffc;
    let root = 0x7ffc_0000;
    let prepared = registry
        .prepare_unpublished_pid_attach_exact(pid, root, 19, u64::from(pid), identity(root))
        .expect("fresh unpublished attach preparation");
    let binding = registry.commit_unpublished_pid_attach_hidden_infallible(prepared);
    assert!(registry.inject_duplicate_unpublished_pid_attach_binding_for_test(binding,));

    assert_eq!(registry.unpublished_pid_attach_binding(pid), None);
    assert!(!registry.unpublished_pid_attach_resident_exact(binding));
    assert_eq!(registry.incarnation_for_pid(pid), None);
    assert_eq!(registry.incarnation_for_root(root), None);
    assert_eq!(registry.root_for_pid(pid), None);
    assert_eq!(registry.identity_for_pid(pid), None);
    assert!(!registry.mutation_allowed_for_pid(pid, 0x6200_0000, MAPPING_LEASE_PAGE_SIZE_V1,));
    assert!(!registry.mutation_allowed_for_root(root, 0x6200_0000, MAPPING_LEASE_PAGE_SIZE_V1,));
    assert!(!registry.rollback_unpublished_pid_attach_hidden_exact(binding));
    assert!(!registry.has_live_root(root));
    assert!(registry.root_identity_occupied_for_fresh_install(root));
}

#[test]
fn image_frontier_never_acquires_mapping_lease_while_domain_writers_are_retained() {
    // Lock-order guard for the unified stop record wait-for cycle [0, 3]:
    // core 0 held MAPPING_LEASE_LIFECYCLE through user-copy custody and
    // waited for CAP_TABLES in ExactCapabilityMutationAuthorityV1::capture;
    // core 3 held the prepared CapTable and context image writers and waited
    // for the lifecycle in acquire_deferred_mutation_guard_for_root while an
    // aborted preparation destroyed its new image. The canonical order is
    // `MappingLease -> execution-address/page-table pin -> RES pins ->
    // CAP_TABLES`, so between `domains.prepare` and the writer release the
    // frontier neither destroys the new image nor (re)locks MappingLease.
    // Source/connection guard only; it does not execute AArch64 code.
    struct Window {
        domains_prepare: String,
        prepare_architecture: String,
        materialize_domains: String,
        materialize_resources: String,
        rollback_keep_writers: String,
        rollback_to: String,
        restore_inner: String,
        finish: String,
        mapping_finish_release: String,
        retired_finish: String,
    }
    fn compact(text: &str) -> String {
        text.chars()
            .filter(|c| !c.is_whitespace())
            .collect::<String>()
            .replace(",)", ")")
    }
    fn ordered(body: &str, tokens: &[&str]) -> bool {
        let mut cursor = 0;
        tokens.iter().all(|token| {
            let Some(at) = body[cursor..].find(token) else {
                return false;
            };
            cursor += at + token.len();
            true
        })
    }
    // Every blocking MappingLease entry, plus new-image destruction, which
    // reaches acquire_deferred_mutation_guard_for_root through its Drop.
    fn acquires_mapping_lease(body: &str) -> bool {
        [
            "MAPPING_LEASE_LIFECYCLE",
            "MAPPING_LEASE_REGISTRY",
            "acquire_deferred_mutation_guard_for_root(",
            "acquire_mutation_guard_for_root(",
            "reclaim_unpublished",
            "drop(stage)",
            ".finish(&retired,&terminal)",
        ]
        .iter()
        .any(|token| body.contains(token))
    }
    fn valid(w: &Window) -> bool {
        let Some((held, released)) = w.restore_inner.split_once("domains.release_writers()") else {
            return false;
        };
        let retained: [&str; 8] = [
            &w.domains_prepare,
            &w.prepare_architecture,
            &w.materialize_domains,
            &w.materialize_resources,
            &w.rollback_keep_writers,
            &w.rollback_to,
            &w.finish,
            held,
        ];
        !retained.iter().any(|body| acquires_mapping_lease(body))
            && w.rollback_to
                .contains("ImageRollbackDispositionV1::Abort=>(None,Some(stage))")
            && released.matches("drop(stage)").count() == 1
            && released.matches("drop(self.reservation)").count() == 1
            && ordered(
                released,
                &[
                    "drop(self.exclusive.take())",
                    "letSome(stage)=self.discarded_stage.take()",
                    "drop(stage)",
                    "drop(self.reservation)",
                ],
            )
            && w.finish
                .contains(".finish_retired_old_image_and_release(old_mapping,&retired,&terminal)")
            && w.mapping_finish_release.contains("self.registry.as_mut()")
            && !w.mapping_finish_release.contains(".lock()")
            && !w.mapping_finish_release.contains("MAPPING_LEASE_")
            && w.retired_finish
                .contains("registry.finish_retired_image_mapping_infallible(state)")
            && !w.retired_finish.contains(".lock()")
            && !w.retired_finish.contains("MAPPING_LEASE_")
    }

    let frontier = source_without_comments(include_str!(
        "../../proc/arch/aarch64_image_replacement_frontier.rs"
    ));
    let image =
        source_without_comments(include_str!("../../proc/arch/aarch64_image_replacement.rs"));
    let mapping = source_without_comments(include_str!("../mapping_lease.rs"));
    let paging = source_without_comments(include_str!("../../arch/aarch64/paging.rs"));
    let copy = source_without_comments(include_str!("../../arch/aarch64/usermode/copy.rs"));
    let cap_table = source_without_comments(include_str!("../../cap/table.rs"));

    // Premise: new-image destruction reaches the blocking lifecycle entry,
    // user-copy custody takes MappingLease before its Proc pin, and capability
    // capture takes CAP_TABLES only after RES pins (the other half of the cycle).
    let image_drop = compact(rust_function_body(
        image
            .split_once("impl Drop for AarchPreparedImageReplacementV1")
            .unwrap()
            .1,
        "fn drop(",
    ));
    assert!(image_drop.contains("reclaim_unpublished_user_page_tables_or_fail_stop(tables)"));
    assert!(
        compact(rust_function_body(
            &paging,
            "pub(crate) fn reclaim_unpublished(mut self)"
        ))
        .contains("acquire_deferred_mutation_guard_for_root(root)")
    );
    let user_copy = compact(rust_function_body(&copy, "fn capture_detailed("));
    assert!(
        user_copy.find("acquire_mutation_guard_for_root(").unwrap()
            < user_copy.find("pin_user_page_tables_for_pid(pid)").unwrap()
    );
    let implementation = cap_table
        .split_once("impl ExactCapabilityMutationAuthorityV1 {")
        .unwrap()
        .1;
    let wrapper = compact(rust_function_body(implementation, "pub(crate) fn capture("));
    assert!(wrapper.contains("Self::try_capture(requests).ok()"));
    let capture = compact(rust_function_body(
        implementation,
        "pub(crate) fn try_capture(",
    ));
    assert!(
        capture.find("pin_dependency_authority(").unwrap()
            < capture.find("CAP_TABLES.lock()").unwrap()
    );

    let resources = frontier
        .split_once("impl AarchImageReplacementResourcesV1 {")
        .unwrap()
        .1;
    let transfers = frontier
        .split_once("impl ImageRuntimeTransfersV1 {")
        .unwrap()
        .1;
    let current = Window {
        domains_prepare: compact(rust_function_body(transfers, "fn prepare(")),
        prepare_architecture: compact(rust_function_body(resources, "fn prepare_architecture(")),
        materialize_domains: compact(rust_function_body(transfers, "fn materialize(")),
        materialize_resources: compact(rust_function_body(resources, "fn materialize(")),
        rollback_keep_writers: compact(rust_function_body(transfers, "fn rollback_keep_writers(")),
        rollback_to: compact(rust_function_body(resources, "fn rollback_to(")),
        restore_inner: compact(rust_function_body(&frontier, "fn restore_inner(")),
        finish: compact(rust_function_body(resources, "fn finish(")),
        mapping_finish_release: compact(rust_function_body(
            &mapping,
            "pub(crate) fn finish_retired_old_image_and_release(",
        )),
        retired_finish: compact(
            mapping
                .split_once("impl RetiredImageMappingCustodyV1 {")
                .unwrap()
                .1
                .split_once("impl Drop for RetiredImageMappingCustodyV1")
                .unwrap()
                .0,
        ),
    };
    assert!(valid(&current), "image frontier lock-order guard drifted");
}

/// A GTK thread's read() into a valid, not yet populated page returned EFAULT
/// (FileReadCopyOut, stage 10) while siblings ran in EL0: the prefault took the
/// nonwaiting writer, which fails on any counted reader. The calling thread's
/// own `ExactWriter` copy now faults like its EL0 fault; every other copy keeps
/// the nonwaiting prefault. Source connection only; the generic core tests
/// execute the reader drain and the live run proves the AArch path.
#[test]
fn exact_writer_own_copy_prefault_waits_like_el0_fault_and_others_stay_nonwaiting() {
    let copy = source_without_comments(include_str!("../../arch/aarch64/usermode/copy.rs"));
    for name in [
        "fn copy_bytes_from_user_with_admission(",
        "fn copy_bytes_to_user_detailed(",
    ] {
        let body = rust_function_body(&copy, name);
        let compact: alloc::string::String = body.chars().filter(|c| !c.is_whitespace()).collect();
        assert!(compact.contains(
            "letquiescent_prefault=own_copy_prefault_is_quiescent(admission,fault_pid);"
        ));
        assert!(compact.contains("ensure_user_page_present_detailed(uva,"));
        assert!(
            compact
                .replace(",)", ")")
                .contains(",pid,quiescent_prefault)")
        );
        assert!(body.find("quiescent_prefault").unwrap() < body.find("capture_detailed(").unwrap());
    }
    let selector = rust_function_body(&copy, "fn own_copy_prefault_is_quiescent(");
    let compact: alloc::string::String = selector.chars().filter(|c| !c.is_whitespace()).collect();
    assert!(
        compact
            .contains("matches!(admission,UserCopyAdmissionV1::ExactWriter)&&fault_pid.is_none()")
    );
    assert!(!compact.contains("||"));
    let present = rust_function_body(&copy, "fn ensure_user_page_present_detailed(");
    let waiting = present
        .find("handle_user_page_fault_for_quiescent_copy(pid, uva, code)")
        .unwrap();
    let ordinary = present
        .find("handle_user_page_fault(pid, uva, code)")
        .unwrap();
    assert!(present.find("if quiescent").unwrap() < waiting && waiting < ordinary);
    let prefault = rust_function_body(&copy, "fn prefault_user_write_range_for_pid(");
    assert!(prefault.contains(
        "ensure_user_page_present_detailed(uva, true, len - offset, pid, quiescent_prefault)"
    ));
    let direct = rust_function_body(&copy, "pub(crate) fn prefault_user_write_range(");
    assert!(direct.contains("prefault_user_write_range_for_pid(pid, dst_uva, len, false)"));
    let prepared = rust_function_body(&copy, "fn prepare_user_write_with_admission(");
    assert!(prepared.contains("own_copy_prefault_is_quiescent(admission, fault_pid)"));
    let foreign = rust_function_body(
        &copy,
        "pub(crate) fn prepare_user_write_range_for_pid_diagnostic(",
    );
    assert!(foreign.contains("prepare_user_write_with_admission(Some(pid), dst_uva, len, UserCopyAdmissionV1::Nonwaiting)"));
    let own_prepared = rust_function_body(&copy, "pub(crate) fn prepare_unlocked_user_write(");
    assert!(own_prepared.contains(
        "prepare_user_write_with_admission(None, dst_uva, len, UserCopyAdmissionV1::ExactWriter)"
    ));
    let own = rust_function_body(
        &copy,
        "pub(crate) fn copy_bytes_to_user_quiescent_diagnostic(",
    );
    assert!(own.contains(
        "copy_bytes_to_user_detailed(dst, bytes, None, UserCopyAdmissionV1::ExactWriter)"
    ));
    for foreign in [
        "pub(crate) fn copy_bytes_to_fresh_process_quiescent_diagnostic(",
        "pub(crate) fn copy_bytes_to_installed_process_quiescent_diagnostic(",
    ] {
        let body = rust_function_body(&copy, foreign);
        assert!(body.contains("Some(pid)"));
        assert!(!body.contains(", None,"));
    }
    assert!(!copy.contains("handle_user_page_fault_from_el0"));
}

/// Run B (fixed GTK, 7b02554) stopped in a cycle: an IRQ-control syscall held
/// MappingLease (lifecycle + registry) for its output and waited for
/// CAP_TABLES, while an exit_group held its CAP_TABLES / USER_CONTEXTS
/// terminal guards and re-locked the registry for the selector-closure pin.
/// The exit now takes lifecycle -> slots -> cohort gate -> registry before
/// its context/capability terminal arms and the closure borrows them; the
/// image replacement finish keeps the slots until it re-takes the gate.
/// Source connection only (auxiliary); the retained-gate closure itself is
/// executed by the unpublished-generation host test and the cycle by guest
/// runs.
#[test]
fn exit_takes_mapping_and_cohort_locks_before_terminal_guards_and_borrows_them() {
    let proc = source_without_comments(include_str!("../../proc/arch/aarch64.rs"));
    let prepare = rust_function_body(
        &proc,
        "fn prepare_pid_runtime_generation_retirement_with_preclaimed_release(",
    );
    let locks = prepare
        .find("let mut exit_locks = AarchPidExitLockCustodyV1::acquire(pid);")
        .unwrap();
    assert!(
        prepare
            .find("crate::proc::pgfault::arm_group_terminal_seal(members)")
            .unwrap()
            < locks
    );
    assert!(
        locks
            < prepare
                .find("arm_context_group_terminal_seal(members)")
                .unwrap()
    );
    assert!(locks < prepare.find("cap_table.arm_terminal_commit()").unwrap());
    assert_eq!(
        prepare
            .matches("AarchPidExitLockCustodyV1::acquire(")
            .count(),
        1
    );
    // Every refusal after the acquisition releases it before any abort.
    let after = &prepare[locks..];
    assert_eq!(after.matches("drop(exit_locks);").count(), 5);
    let close = after
        .find("exit_locks.prepare_initial_generation_retirement(pid, entry.cr3_phys)")
        .unwrap();
    assert!(after.find("cap_table.arm_terminal_commit()").unwrap() < close);
    assert!(
        close
            < after
                .find("let lifecycle = exit_locks.into_lifecycle();")
                .unwrap()
    );
    assert!(after.contains("Ok((retirement, lifecycle))"));
    assert!(!prepare.contains("acquire_lifecycle_guard()"));

    let acquire = rust_function_body(&proc, "    fn acquire(pid: u32) -> Self {");
    let lifecycle = acquire.find("acquire_lifecycle_guard()").unwrap();
    let slots = acquire
        .find("AARCH_INITIAL_GENERATION_RUNTIME_CUSTODY_V1.lock()")
        .unwrap();
    let gate = acquire
        .find("acquire_generic_cohort_commit_gate_custody()")
        .unwrap();
    let registry = acquire
        .find("MappingLeaseRetirementRegistryCustodyV1::acquire(")
        .unwrap();
    assert!(lifecycle < slots && slots < gate && gate < registry);
    assert!(acquire.find("if !runtime_custody {").unwrap() < gate);

    // The retirement handle borrows the retained slots, gate and registry.
    let handle = proc
        .split_once("impl AarchInitialGenerationRuntimeRetirementV1 {")
        .unwrap()
        .1
        .split_once("struct AarchPidExitLockCustodyV1 {")
        .unwrap()
        .0;
    for forbidden in [
        "AARCH_INITIAL_GENERATION_RUNTIME_CUSTODY_V1.lock()",
        "mapping_lease::prepare_root_member_retirement(",
        "take_execution_generation_retirement_permit_set_exact(",
        "acquire_lifecycle_guard()",
        // Run C1 (b8dbba4): the receipt check re-took the retained gate.
        "publication_receipt_exact()",
        "revalidate_exact()",
        "recover_generic_cohort_commit_receipt_exact(",
    ] {
        assert!(!handle.contains(forbidden), "{forbidden}");
    }
    assert_eq!(
        handle
            .matches("publication_receipt_under_gate_exact(&gate)")
            .count(),
        2
    );
    assert!(
        handle.contains("registry\n            .prepare_root_member_retirement(full_pid, root)")
    );
    assert!(handle.contains(".retirement_pin_under(&registry)"));
    assert!(handle.contains("&gate,\n                    [&pin],"));

    // The release does not re-acquire lifecycle behind the prepared terminal guards.
    let release = rust_function_body(&proc, "fn release_transaction_with_quarantine_receipt(");
    assert!(!release.contains("acquire_lifecycle_guard()"));
    let fresh_abort = proc
        .split_once("match prepare_pid_runtime_generation_retirement_from_exact_pin(")
        .unwrap()
        .1
        .split_once(
            "release_transaction_with_prepared_generation(self.pid, false, lifecycle, generation)",
        )
        .unwrap()
        .0;
    assert!(!fresh_abort.contains("acquire_lifecycle_guard()"));

    let frontier = source_without_comments(include_str!(
        "../../proc/arch/aarch64_image_replacement_frontier.rs"
    ));
    let finish = frontier
        .split_once("    fn finish(\n        mut self,\n        receipt:")
        .unwrap()
        .1;
    let gate_retake = finish
        .find("retired.finish_after_old_image_teardown_infallible();")
        .unwrap();
    let slots_release = finish.find("drop(self.slots.take());").unwrap();
    assert!(gate_retake < slots_release);
    assert_eq!(
        finish[..gate_retake]
            .matches("drop(self.slots.take())")
            .count(),
        0
    );

    let mapping = source_without_comments(include_str!("../mapping_lease.rs"));
    let resident_in = rust_function_body(&mapping, "fn resident_exact_in(");
    assert!(resident_in.contains("registry.unpublished_pid_attach_resident_exact(self.binding)"));
    assert!(!resident_in.contains(".lock()"));
    let pin = mapping
        .split_once("for RegistryRetainedRetirementPinV1<'_>")
        .unwrap()
        .1;
    let revalidate = rust_function_body(pin, "fn revalidate_execution_generation_identity(");
    assert!(revalidate.contains("resident_exact_in(&self.registry.registry)"));
    assert!(!revalidate.contains("resident_exact()"));
}

#[test]
fn chroot_ftruncate_only_resizes_the_owned_writable_memfd_with_its_size_seals() {
    let scoped = include_str!("../../cap/credential_custody.rs");
    let file = include_str!("../../proc/descriptor_io.rs");
    let state = include_str!("../shared_object.rs");
    let route = rust_function_body(scoped, "fn route(");
    let gate = route
        .find("wire::directory_action(nr, TASKS.rooted_directory(pid), args)")
        .unwrap();
    let selected = route.find("DirectoryAction::ResizeHeld(fd, size)").unwrap();
    let apply = route
        .find("descriptor_io::truncate_owned_memfd(pid, fd, size)")
        .unwrap();
    assert!(gate < selected && selected < apply);
    assert_eq!(
        abi::linux_entry::directory_action(46, true, [3, 64, 0, 0, 0, 0]),
        abi::linux_entry::DirectoryAction::ResizeHeld(3, 64)
    );
    let resize = rust_function_body(file, "fn truncate_owned_memfd(");
    let resize: String = resize
        .split_whitespace()
        .collect::<String>()
        .replace(",)", ")");
    let capture = resize
        .find("fds.get(fd).ok_or(-abi::errno::EBADF)?")
        .unwrap();
    let grant = resize
        .find("FdKind::Shm{obj}ifwritable(entry.flags)&&obj.lock().accessible_memfd(st.creds)")
        .unwrap();
    let pinned = resize.find("Ok(entry.clone())").unwrap();
    let resize_at = resize.find("resize_captured(size,false,captured)").unwrap();
    assert!(capture < grant && grant < pinned && pinned < resize_at);
    assert!(resize.contains("FdKind::Shm{..}=>Err(-abi::errno::EBADF)"));
    assert!(resize.contains("_=>Err(-abi::errno::EACCES)"));
    let object = rust_function_body(file, "fn resize_captured(");
    let permission = object.find("if !writable(captured.flags)").unwrap();
    let lock = object.find("let mut object = obj.lock()").unwrap();
    let bound = object
        .find("if !grow_only || object.len() < length")
        .unwrap();
    let resize = object.find("object.ensure_len(length)?").unwrap();
    assert!(permission < lock && lock < bound && bound < resize);
    assert!(!object.contains("offset") && !object.contains("seek("));
    let backing = rust_function_body(state, "fn ensure_len(");
    assert!(backing.contains("new_len > self.size && (self.seals & F_SEAL_GROW) != 0"));
    assert!(backing.contains("new_len < self.size && (self.seals & F_SEAL_SHRINK) != 0"));
}

#[test]
fn bound_irq_control_reports_a_group_exit_fence_as_busy() {
    // DisplayOS stops its input for good on any answer but 0 and EBUSY. A
    // capability capture refused while another process's group exit installs
    // its fence lost no authority and changed nothing: it must not be EPERM.
    let source = include_str!("../../arch/aarch64/syscall/entry_resume_alloc_handoff.rs");
    let body = rust_function_body(source, "fn sys_exo_pci_irq_control_v1(")
        .split_whitespace()
        .collect::<String>();
    let sample = body
        .find("letfence_refusals=crate::RES_TABLE.owner_fence_refusals();")
        .unwrap();
    let capture = body
        .find("ExactCapabilityMutationAuthorityV1::capture(&[operand])")
        .unwrap();
    let answer = body
        .find("ifcrate::RES_TABLE.owner_fence_refusals()!=fence_refusals{-errno::EBUSY}else{-errno::EPERM}")
        .unwrap();
    assert!(sample < capture && capture < answer);
    // Every fence refusal of an owner operation is counted before it returns.
    let table = include_str!("../../cap/res_table.rs");
    let begin = rust_function_body(table, "fn begin_owner_operation(")
        .split_whitespace()
        .collect::<String>();
    assert_eq!(begin.matches("returnErr(());").count(), 2);
    assert_eq!(
        begin
            .matches("self.owner_fence_refusals.fetch_add(1,Ordering::AcqRel);returnErr(());")
            .count(),
        2
    );
}

#[test]
fn mremap_of_a_private_range_is_the_libos_and_a_shared_one_grows_only_over_a_free_tail() {
    assert!(matches!(
        abi::linux_operation::Request::decode(216, [0; 4]),
        Ok(Some(abi::linux_operation::Request::Mapping(
            abi::linux_memory::MappingChangeV1::Remap
        )))
    ));
    // Exercise the same ABI decoder used by the native transaction.
    assert!(abi::linux_memory::fixed_remap_v1(&[4096, 1, 1, 3, 4097, 0]).is_none());
    let movement = abi::linux_memory::fixed_remap_v1(&[4096, 1, 1, 3, 8192, 0]).unwrap();
    assert_eq!(movement.destination, Some(8192));
    assert_eq!(abi::linux_memory::unmap_len_v1(0, 4096), None);
    assert_eq!(abi::linux_memory::unmap_len_v1(4097, 4096), None);
    assert_eq!(abi::linux_memory::unmap_len_v1(4096, 4097), Some(8192));
    assert_eq!(abi::linux_memory::rounded_len_v1(4097), Some(8192));
    assert_eq!(abi::linux_memory::rounded_len_v1(u64::MAX), None);
}

#[test]
fn changed_root_and_credential_dispatch_preserve_both_closed_sets() {
    use abi::linux_entry::{
        ConfinedCall::{Local, PrivateMount, Refused},
        confined_call,
    };

    // Keep the two old, independent sets as a reference. Breaking out of
    // the jail check is not sufficient to admit a call to the local route.
    for nr in 0..abi::syscall::SYS_GET_SCANCODE {
        let passes_root = matches!(
            nr,
            19..=25 | 29 | 57 | 59 | 61..=68 | 73 | 80 | 82 | 83 | 90 | 91 | 93..=98
                | 101 | 113..=115 | 129..=139 | 143..=150 | 166 | 167 | 172..=178
                | 214..=216 | 220 | 222 | 226 | 233 | 277 | 279 | 435
        );
        let expected = match nr {
            17
            | 19..=25
            | 49
            | 73
            | 93
            | 94
            | 96
            | 132
            | 134
            | 135
            | 139
            | 143..=150
            | 167
            | 172..=178
            | 214
            | 215
            | 220
            | 226
            | 233
            | 277
            | 279
            | 435 => Local,
            33..=38
            | 45
            | 46
            | 48
            | 53
            | 56
            | 57
            | 61..=64
            | 66..=68
            | 78..=80
            | 82
            | 83
            | 222
            | 276
            | 285
            | 439 => PrivateMount,
            _ => Refused,
        };
        assert_eq!(confined_call(nr, false, 0, 0, 0), Some(expected), "{nr}");
        assert_eq!(
            confined_call(nr, true, 0, 0, 0),
            passes_root.then_some(expected),
            "{nr}"
        );
    }
    for rooted in [false, true] {
        for command in 0..=u16::MAX as u64 {
            let admitted = matches!(command, 0..=4 | 1030 | 1033 | 1034);
            let expected = if admitted { Local } else { Refused };
            assert_eq!(confined_call(25, rooted, command, 0, 0), Some(expected));
        }
        for (operation, bits, expected) in [
            (9, u32::MAX as u64, Local),
            (9, 1, Refused),
            (10, u32::MAX as u64, Refused),
            (128, 0, Local),
        ] {
            assert_eq!(
                confined_call(98, rooted, operation, 0, bits),
                Some(expected)
            );
        }
        for flags in 0..=255 {
            let expected = if flags & 0x20 != 0 && flags & 3 == 2 {
                Local
            } else {
                PrivateMount
            };
            assert_eq!(confined_call(222, rooted, 0, flags, 0), Some(expected));
        }
    }
}

#[test]
fn revoked_members_leave_at_every_exception_return() {
    let exception_production = include_str!("../../arch/aarch64/exception.rs");
    let operands = rust_assembly_operands(exception_production);
    let start = unique_assembly_label(&operands, "sync_el0_common");
    let end = unique_assembly_label(&operands, "__kagiroi_el0_eret_sync_frame_v1");
    let body: Vec<String> = operands[start + 1..end]
        .iter()
        .map(|operand| compact_assembly(operand))
        .collect();
    let safe_point = "blexecution_retirement_safe_point_v1";
    assert_eq!(body.iter().filter(|op| *op == safe_point).count(), 1);
    let dispatch = body
        .iter()
        .position(|op| op == "blsync_el0_rust")
        .expect("sync dispatch");
    let safe = body
        .iter()
        .position(|op| op == safe_point)
        .expect("sync retirement safe point");
    assert!(dispatch < safe && body[safe - 1] == "movx0,sp");
    assert_eq!(
        operands
            .iter()
            .filter(|op| compact_assembly(op) == safe_point)
            .count(),
        1
    );

    let irq = source_without_comments(include_str!("../../arch/aarch64/irq.rs"));
    let irq_rust = irq
        .split_once("pub extern \"C\" fn irq_rust")
        .map(|(_, body)| body)
        .expect("irq_rust");
    let eoi = irq_rust.find("ICC_EOIR1_EL1").expect("EOI");
    let safe = irq_rust
        .find("retirement_safe_point_before_exception_return(")
        .expect("IRQ retirement safe point");
    let receipt = irq_rust
        .find("IrqReturnReceiptV1::for_completed_intid(intid).into_raw()")
        .expect("receipt");
    assert!(eoi < safe && safe < receipt);

    let context = source_without_comments(include_str!("../../arch/aarch64/usermode/context.rs"));
    let point = context
        .split_once("pub(crate) fn retirement_safe_point_before_exception_return(")
        .and_then(|(_, body)| body.split_once("\npub(crate) fn park_core_for_revoked_current("))
        .map(|(body, _)| body)
        .expect("shared safe point");
    let member = point
        .find("published_retirement_member_exact(current)")
        .expect("revoked member test");
    let switch = point
        .find("switch_to_next_dispatch(tf)")
        .expect("successor");
    let park = point
        .find("park_core_for_revoked_current(core, current, tf)")
        .expect("park");
    let record = point
        .find("record_current_core_quiescence()")
        .expect("quiescence record");
    assert!(point.contains("spsr & 0xF == 0"));
    let exception = source_without_comments(include_str!("../../arch/aarch64/exception.rs"));
    assert!(exception.contains(".and_then(|receipt| receipt.ok_or(13))"));
    let withdraw = point
        .find("if !super::super::exception::withdraw_unexecuted_return(current)")
        .expect("cancel a counted return before clearing its identity");
    assert!(member < withdraw && withdraw < switch && switch < park && park < record);
    assert!(point[withdraw..switch].contains("continue;"));
}

#[test]
fn a_lazy_shared_fault_brings_in_later_pages_only_while_they_can_be_recorded() {
    // Stage B3: shared anonymous pages are objects of their own and sit next
    // to memfd pages in one borrowed VMA. A later page of the run that could
    // not be recorded (the same object page lent at two addresses of the run,
    // or a page with a resource of its own) once failed the whole fault, so a
    // fork child could not touch the first page at all (SIGSEGV).
    let source = include_str!("../arch/aarch64.rs");
    let body = rust_function_body(source, "fn map_lazy_shared_fault_pages(")
        .split_whitespace()
        .collect::<String>();
    let offering = body
        .split_once("whileoffered<LAZY_SHARED_FAULT_PAGES{")
        .unwrap()
        .1
        .split_once("letmuttable=PROC_MEM.lock();")
        .unwrap()
        .0;
    let ceiling = offering.find("ifnext_ceiling==ceiling").unwrap();
    let duplicate = offering
        .find(
            "&&!lent[..offered].iter().any(|page|page.physical_start()==identity.physical_start())",
        )
        .unwrap();
    let recordable = offering
        .find("&&ProcMemRecord::capture_shared_allocator_page_backing(next,identity).is_ok()")
        .unwrap();
    assert!(ceiling < duplicate && duplicate < recordable);
    assert!(offering.contains("_=>break,"));
}

#[test]
fn invalid_detach_reason_is_side_effect_free() {
    let mut registry = MappingLeaseRegistry::new();
    let incarnation = registry.attach_pid(2, identity(0x4000)).unwrap();
    let ranges = [range(0x3000_0000, 1)];
    registry
        .bind(2, request(61, incarnation), &ranges, 8, observe)
        .unwrap();

    assert_eq!(
        registry.detach_pid(2, u32::MAX),
        Err(MappingLeaseKernelError::Invalid)
    );
    assert_eq!(registry.incarnation_for_pid(2), Some(incarnation));
    assert_eq!(registry.live_lease_count_for_pid(2), 1);
}

/// A leader goes on alone in an image only once no execution outside its
/// group, such as a child that still borrows the space, is left in it.
#[test]
fn a_root_is_held_by_a_group_alone_only_without_any_other_member() {
    let mut registry = MappingLeaseRegistry::new();
    let root = 0x4251_0000;
    let (leader, thread, child) = (0x0001_0040, 0x0001_0041, 0x0001_0042);
    registry
        .attach_pids(&[leader, thread, child], identity(root))
        .unwrap();
    assert!(registry.root_held_only_by(root, &[child, thread, leader]));
    assert!(!registry.root_held_only_by(root, &[leader, thread]));
    for (gone, group) in [(child, &[leader, thread][..]), (thread, &[leader][..])] {
        registry
            .detach_pid(gone, MAPPING_LEASE_INVALIDATION_OWNER_TEARDOWN)
            .unwrap();
        assert!(registry.root_held_only_by(root, group));
    }
    assert!(!registry.root_held_only_by(root, &[]));
    assert!(!registry.root_held_only_by(root + 0x1000, &[leader]));
}

#[test]
fn shared_root_non_last_detach_rejects_matching_transient_owner() {
    let mut registry = MappingLeaseRegistry::new();
    let members = [0x0001_0030, 0x0001_0031];
    let root = 0x4250_0000;
    let incarnation = registry.attach_pids(&members, identity(root)).unwrap();
    let pages = [MappingLeaseExactOutputPageV1::new(
        0,
        0x6150_0000,
        0x9150_0000,
        MAPPING_LEASE_PERM_READ | MAPPING_LEASE_PERM_WRITE,
    )];
    let owner = registry
        .reserve_transient_output_mapping(members[1], root, incarnation, 4, 0x6150_0010, 96, &pages)
        .unwrap();
    assert_eq!(
        registry.detach_pid(members[1], MAPPING_LEASE_INVALIDATION_OWNER_TEARDOWN,),
        Err(MappingLeaseKernelError::Busy)
    );
    registry.release_transient_output_mapping(owner).unwrap();
    assert_eq!(
        registry.detach_pid(members[1], MAPPING_LEASE_INVALIDATION_OWNER_TEARDOWN,),
        Ok(())
    );
}

#[test]
fn deferred_mutation_batch_second_stale_participant_is_mutation_zero() {
    let mut registry = MappingLeaseRegistry::new();
    let first_root = 0x7fe0_1000;
    let stale_root = 0x7fe0_2000;
    let stale_pid = (0x5du32 << abi::proc::PID_INDEX_BITS_V1) | 0x0ffb;
    let prepared = registry
        .prepare_unpublished_pid_attach_exact(
            stale_pid,
            stale_root,
            23,
            u64::from(stale_pid),
            identity(stale_root),
        )
        .expect("fresh unpublished attach preparation");
    let binding = registry.commit_unpublished_pid_attach_hidden_infallible(prepared);
    let first_permit_before = registry.mutation_allowed_for_root(first_root, 0x7300_0000, 0x1000);
    let stale_permit_before = registry.mutation_allowed_for_root(stale_root, 0x7400_0000, 0x1000);

    assert!(first_permit_before);
    assert!(!stale_permit_before);
    assert!(
        !super::deferred_batch::deferred_mutation_batch_roots_are_current_exact_v1(
            &registry,
            [first_root, stale_root],
        )
    );

    assert_eq!(
        registry.unpublished_pid_attach_binding(stale_pid),
        Some(binding)
    );
    assert!(registry.unpublished_pid_attach_resident_exact(binding));
    assert_eq!(
        registry.mutation_allowed_for_root(first_root, 0x7300_0000, 0x1000),
        first_permit_before
    );
    assert_eq!(
        registry.mutation_allowed_for_root(stale_root, 0x7400_0000, 0x1000),
        stale_permit_before
    );
    assert!(
        registry.rollback_unpublished_pid_attach_hidden_exact(binding),
        "negative preflight must leave the stale participant owner intact"
    );
}
