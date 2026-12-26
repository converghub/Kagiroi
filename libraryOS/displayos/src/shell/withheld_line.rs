//! Lines that hold something which must never be kept or shown: the prompt
//! a Codex start carries, and the one-time words that arm its sign-in.
//!
//! What such a line is, what the logs say in its place, and how it looks
//! while it is typed. This file asks nothing of the rest of the desktop, so
//! its tests run on the host (`tests/shell_input_batch_contract_tests.rs`).

extern crate alloc;

pub(crate) const OFFICIAL_CODEX_COLLABORATION_REDACTED: &str =
    "[codex-collaboration-envelope redacted]";
pub(crate) const GUEST_CODEX_AUTH_ARM_COMMAND_V1: &str =
    abi::guest_codex_auth::GUEST_CODEX_AUTH_ARM_COMMAND_V1;
pub(crate) const GUEST_CODEX_AUTH_ARM_REDACTED: &str = "[codex-auth-projection-arm-v1 redacted]";
pub(crate) const COLLABORATION_RENDER_FALLBACK: [char; 10] =
    ['[', 'r', 'e', 'd', 'a', 'c', 't', 'e', 'd', ']'];

pub(crate) enum ShellPresentationLine<'a> {
    Original(&'a [char]),
    Masked(alloc::vec::Vec<char>),
    Redacted,
}

impl<'a> ShellPresentationLine<'a> {
    pub(crate) fn as_slice(&self) -> &[char] {
        match self {
            Self::Original(line) => line,
            Self::Masked(line) => line.as_slice(),
            Self::Redacted => &COLLABORATION_RENDER_FALLBACK,
        }
    }
}

#[inline]
pub(crate) fn official_codex_collaboration_command(raw: &[char]) -> bool {
    libos_common::spawn_policy::official_codex_collaboration_envelope_chars(raw)
}

#[inline]
pub(crate) fn guest_codex_auth_arm_command(raw: &[char]) -> bool {
    let start = raw
        .iter()
        .position(|ch| !matches!(ch, ' ' | '\t'))
        .unwrap_or(raw.len());
    let end = raw[start..]
        .iter()
        .position(|ch| matches!(ch, ' ' | '\t'))
        .map(|offset| start + offset)
        .unwrap_or(raw.len());
    let token = &raw[start..end];
    token.len() >= GUEST_CODEX_AUTH_ARM_COMMAND_V1.len()
        && token
            .iter()
            .take(GUEST_CODEX_AUTH_ARM_COMMAND_V1.len())
            .zip(GUEST_CODEX_AUTH_ARM_COMMAND_V1.chars())
            .all(|(actual, expected)| actual.to_ascii_lowercase() == expected)
}

/// What the logs say in place of a line that is one of these.
pub(crate) fn withheld_text(raw: &[char]) -> Option<&'static str> {
    if guest_codex_auth_arm_command(raw) {
        Some(GUEST_CODEX_AUTH_ARM_REDACTED)
    } else {
        official_codex_collaboration_command(raw).then_some(OFFICIAL_CODEX_COLLABORATION_REDACTED)
    }
}

fn token_starts_with(token: &[char], prefix: &str) -> bool {
    token.len() >= prefix.len() && token.iter().take(prefix.len()).copied().eq(prefix.chars())
}

fn append_collaboration_presentation(raw: &[char], masked: &mut alloc::vec::Vec<char>) {
    let mut cursor = 0usize;
    let mut token_index = 0usize;
    while cursor < raw.len() {
        while cursor < raw.len() && matches!(raw[cursor], ' ' | '\t') {
            masked.push(raw[cursor]);
            cursor += 1;
        }
        if cursor == raw.len() {
            break;
        }
        let start = cursor;
        while cursor < raw.len() && !matches!(raw[cursor], ' ' | '\t') {
            cursor += 1;
        }
        let end = cursor;
        let token = &raw[start..end];
        if token_index > 0 && token_starts_with(token, "codex_prompt_chunk_") {
            if let Some(equal_offset) = token.iter().position(|ch| *ch == '=') {
                masked.extend_from_slice(&token[..=equal_offset]);
                for _ in equal_offset + 1..token.len() {
                    masked.push('*');
                }
            } else {
                let prefix_len = "codex_prompt_chunk_".len();
                masked.extend_from_slice(&token[..prefix_len]);
                for _ in prefix_len..token.len() {
                    masked.push('*');
                }
            }
        } else {
            masked.extend_from_slice(token);
        }
        token_index += 1;
    }
}

fn shell_presentation_line_with_reserve<'a>(
    line: &'a [char],
    reserve: impl FnOnce(&mut alloc::vec::Vec<char>, usize) -> Result<(), ()>,
) -> ShellPresentationLine<'a> {
    if guest_codex_auth_arm_command(line) {
        return ShellPresentationLine::Redacted;
    }
    if !official_codex_collaboration_command(line) {
        return ShellPresentationLine::Original(line);
    }

    let mut masked = alloc::vec::Vec::new();
    if reserve(&mut masked, line.len()).is_err() {
        return ShellPresentationLine::Redacted;
    }
    append_collaboration_presentation(line, &mut masked);
    ShellPresentationLine::Masked(masked)
}

pub(crate) fn shell_presentation_line(line: &[char]) -> ShellPresentationLine<'_> {
    shell_presentation_line_with_reserve(line, |masked, len| {
        masked.try_reserve_exact(len).map_err(|_| ())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chars(s: &str) -> alloc::vec::Vec<char> {
        s.chars().collect()
    }

    #[test]
    fn collaboration_prompt_chunks_are_excluded_from_shell_history() {
        let secret_hex = "66616d696c792d736563726574";
        let command = chars(&alloc::format!(
            "spawn-elf-path /opt/kagiroi/codex/aarch64-unknown-linux-musl/bin/codex codex_turn=1 codex_prompt_chunks=1 codex_prompt_digest=sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa codex_prompt_chunk_0={secret_hex}"
        ));

        assert!(official_codex_collaboration_command(command.as_slice()));
        let log_text =
            withheld_text(command.as_slice()).expect("collaboration logs must use fixed redaction");
        assert_eq!(log_text, OFFICIAL_CODEX_COLLABORATION_REDACTED);
        assert!(!log_text.contains(secret_hex));
    }

    #[test]
    fn ordinary_shell_commands_remain_history_eligible() {
        let command = chars("echo family-safe");
        assert!(!official_codex_collaboration_command(command.as_slice()));
        assert_eq!(withheld_text(command.as_slice()), None);
    }

    #[test]
    fn guest_codex_auth_arm_is_fixed_redacted_before_logs_history_and_surface() {
        let distinctive_binding = "ab".repeat(32);
        let command = chars(&alloc::format!(
            "{} {} {} {} {} {} {} {} {} {}",
            GUEST_CODEX_AUTH_ARM_COMMAND_V1,
            "11".repeat(16),
            "22".repeat(32),
            distinctive_binding,
            "44".repeat(16),
            "55".repeat(16),
            "66".repeat(32),
            "77".repeat(32),
            "88".repeat(16),
            "99".repeat(32),
        ));

        assert!(guest_codex_auth_arm_command(command.as_slice()));
        assert_eq!(
            withheld_text(command.as_slice()),
            Some(GUEST_CODEX_AUTH_ARM_REDACTED)
        );
        assert!(!GUEST_CODEX_AUTH_ARM_REDACTED.contains(distinctive_binding.as_str()));
        let presentation = shell_presentation_line_with_reserve(command.as_slice(), |_, _| {
            panic!("arm presentation must not allocate or expose bindings")
        });
        let rendered: alloc::string::String = presentation.as_slice().iter().collect();
        assert!(!rendered.contains(distinctive_binding.as_str()));

        let uppercase = chars(&alloc::format!(
            "CODEX-AUTH-PROJECTION-ARM-V1 {distinctive_binding}"
        ));
        assert!(guest_codex_auth_arm_command(uppercase.as_slice()));
        assert_eq!(
            withheld_text(uppercase.as_slice()),
            Some(GUEST_CODEX_AUTH_ARM_REDACTED)
        );
    }

    #[test]
    fn malformed_collaboration_prompt_chunk_is_still_redacted() {
        let secret_hex = "7061727469616c2d736563726574";
        let command = chars(&alloc::format!(
            "spawn-elf-path /opt/kagiroi/codex/aarch64-unknown-linux-musl/bin/codex codex_prompt_chunk_7={secret_hex}"
        ));

        assert_eq!(
            withheld_text(command.as_slice()),
            Some(OFFICIAL_CODEX_COLLABORATION_REDACTED)
        );
        assert!(!OFFICIAL_CODEX_COLLABORATION_REDACTED.contains(secret_hex));
    }

    #[test]
    fn collaboration_prompt_chunk_value_is_masked_on_the_surface() {
        let secret_hex = "7365637265742d76616c7565";
        let command = chars(&alloc::format!(
            "spawn-elf-path /opt/kagiroi/codex/aarch64-unknown-linux-musl/bin/codex codex_prompt_chunk_0={secret_hex} codex_prompt_chunk_1=616263"
        ));

        let presentation =
            shell_presentation_line_with_reserve(command.as_slice(), |masked, len| {
                masked.try_reserve_exact(len).map_err(|_| ())
            });
        let rendered = presentation.as_slice();
        let rendered_text: alloc::string::String = rendered.iter().collect();
        let chunk_zero = rendered_text
            .split_whitespace()
            .find(|token| token.starts_with("codex_prompt_chunk_0="))
            .expect("masked chunk zero");
        let chunk_zero_value = chunk_zero
            .split_once('=')
            .map(|(_, value)| value)
            .expect("chunk zero value");
        let chunk_one = rendered_text
            .split_whitespace()
            .find(|token| token.starts_with("codex_prompt_chunk_1="))
            .expect("masked chunk one");
        let chunk_one_value = chunk_one
            .split_once('=')
            .map(|(_, value)| value)
            .expect("chunk one value");

        assert_eq!(rendered.len(), command.len());
        assert!(!rendered_text.contains(secret_hex));
        assert_eq!(chunk_zero_value.len(), secret_hex.len());
        assert!(chunk_zero_value.chars().all(|ch| ch == '*'));
        assert_eq!(chunk_one_value, "******");
    }

    #[test]
    fn first_prompt_value_char_is_masked_as_soon_as_it_is_present() {
        let command = chars("spawn-elf-path x codex_prompt_chunk_0=7");
        let presentation =
            shell_presentation_line_with_reserve(command.as_slice(), |masked, len| {
                masked.try_reserve_exact(len).map_err(|_| ())
            });

        assert_eq!(presentation.as_slice().len(), command.len());
        assert_eq!(presentation.as_slice().last(), Some(&'*'));
        assert_ne!(presentation.as_slice().last(), Some(&'7'));
    }

    #[test]
    fn malformed_prompt_chunk_without_equals_masks_its_suffix() {
        let distinctive_suffix = "736563726574";
        let command = chars(&alloc::format!(
            "spawn-elf-path x codex_prompt_chunk_{distinctive_suffix}"
        ));
        let presentation =
            shell_presentation_line_with_reserve(command.as_slice(), |masked, len| {
                masked.try_reserve_exact(len).map_err(|_| ())
            });
        let rendered: alloc::string::String = presentation.as_slice().iter().collect();

        assert_eq!(presentation.as_slice().len(), command.len());
        assert!(!rendered.contains(distinctive_suffix));
        assert!(rendered.ends_with("codex_prompt_chunk_************"));
    }

    #[test]
    fn ordinary_surface_line_is_unchanged_without_mask_allocation() {
        let command = chars("echo ordinary");
        let presentation = shell_presentation_line_with_reserve(command.as_slice(), |_, _| {
            panic!("ordinary command must not allocate a presentation mask")
        });

        assert_eq!(presentation.as_slice(), command.as_slice());
    }

    #[test]
    fn collaboration_surface_mask_allocation_failure_is_fail_closed() {
        let secret_hex = "736563726574";
        let command = chars(&alloc::format!(
            "spawn-elf-path x codex_prompt_chunk_0={secret_hex}"
        ));
        let presentation = shell_presentation_line_with_reserve(command.as_slice(), |_, _| Err(()));

        assert_eq!(presentation.as_slice(), &COLLABORATION_RENDER_FALLBACK);
        assert!(
            !presentation
                .as_slice()
                .iter()
                .collect::<alloc::string::String>()
                .contains(secret_hex)
        );
    }
}
