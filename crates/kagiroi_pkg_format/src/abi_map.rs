//! 説明書きの値と ABI の今の値の対応。
//!
//! ABI は読むだけで変えない。ABI に無いもの（Wasm のイメージの番号、この置き場を指す
//! `AppPackageRef` の種類）は `None` で返し、形式の文書の「足りない点」に書いた。
use crate::error::Error;
use crate::manifest::{Arch, PackageKind, Runtime};
use abi::kex_wire::{KEX_MAGIC, KEX_VERSION_V2, KexArch};
use abi::spawn::{EntryKind, ImageKind, IntegrityPolicy, RuntimeId};
use abi::version::{EXO_ABI_ARCH_AARCH64, EXO_ABI_ARCH_WASM32, EXO_ABI_ARCH_X86_64};
use alloc::string::ToString;

/// 入口のファイルの先頭を何バイト見るか。
pub const ENTRY_HEAD_BYTES: usize = 64;

const ELF_MACHINE_X86_64: u16 = 62;
const ELF_MACHINE_AARCH64: u16 = 183;

impl PackageKind {
    /// 入口のファイルの形を決める kind。`runtime = "linux"` の `server`（監督の下で動く協調サービス。
    /// [`crate::service`]）の入口は、`elf` と同じく ELF か `#!` のスクリプト。
    pub fn entry_format(self, runtime: Runtime) -> Self {
        if self == Self::Server && runtime == Runtime::Linux {
            Self::Elf
        } else {
            self
        }
    }

    /// `SpawnRequest` の `ImageKind`。`wasm` は ABI に番号が無い。`kernel` はスポーンするイメージでない。
    pub fn image_kind(self) -> Option<ImageKind> {
        match self {
            Self::Kex | Self::Libos | Self::Server => Some(ImageKind::KEX),
            Self::Elf => Some(ImageKind::ELF),
            Self::Pe => Some(ImageKind::PE),
            Self::Oci => Some(ImageKind::OCI),
            Self::Wasm | Self::Kernel | Self::Data => None,
        }
    }

    /// `DomainPolicyV1.entry.kind`。
    ///
    /// 今の OrchestratorOS は KEX のイメージに `LIBOS` だけを受け付ける（`request_v2_inner.rs`）ので、
    /// `kex` も `LIBOS`。`server` は ABI の `SERVER` に当てるが、今これを受け付ける起動の経路は
    /// 無い。`libos` と `kernel` はスポーンの入口でない（P3 / P6 で決める）。
    pub fn entry_kind(self) -> Option<EntryKind> {
        match self {
            Self::Kex | Self::Elf | Self::Pe | Self::Wasm | Self::Oci => Some(EntryKind::LIBOS),
            Self::Server => Some(EntryKind::SERVER),
            Self::Libos | Self::Kernel | Self::Data => None,
        }
    }

    /// 求める照合の決まり。システムの一部は署名まで要る。
    pub fn integrity_policy(self) -> IntegrityPolicy {
        if self.is_system() {
            IntegrityPolicy::REQUIRE_HASH_AND_SIG
        } else {
            IntegrityPolicy::REQUIRE_HASH
        }
    }

    /// 署名が要るか。
    pub fn requires_signature(self) -> bool {
        self.integrity_policy() == IntegrityPolicy::REQUIRE_HASH_AND_SIG
    }
}

impl Runtime {
    /// `SpawnRequest` の `RuntimeId`。`none`（`data`）は動かさないので無い。
    pub fn runtime_id(self) -> Option<RuntimeId> {
        match self {
            Self::Native => Some(RuntimeId::NATIVE),
            Self::Linux => Some(RuntimeId::LINUX),
            Self::Windows => Some(RuntimeId::WINDOWS),
            Self::Wasi => Some(RuntimeId::WASI),
            Self::Custom => Some(RuntimeId::CUSTOM),
            Self::NoRuntime => None,
        }
    }
}

impl Arch {
    /// ABI の arch の番号（`EXO_ABI_ARCH_*`）。`any`（`data`）は無い。
    pub fn abi_arch_id(self) -> Option<u8> {
        match self {
            Self::X86_64 => Some(EXO_ABI_ARCH_X86_64),
            Self::Aarch64 => Some(EXO_ABI_ARCH_AARCH64),
            Self::Wasm32 => Some(EXO_ABI_ARCH_WASM32),
            Self::Any => None,
        }
    }
}

fn u16_le(head: &[u8], offset: usize) -> Option<u16> {
    Some(u16::from_le_bytes([
        *head.get(offset)?,
        *head.get(offset + 1)?,
    ]))
}

fn u32_le(head: &[u8], offset: usize) -> Option<u32> {
    Some(u32::from_le_bytes([
        *head.get(offset)?,
        *head.get(offset + 1)?,
        *head.get(offset + 2)?,
        *head.get(offset + 3)?,
    ]))
}

/// 入口のファイルの先頭（[`ENTRY_HEAD_BYTES`] まで）が kind・runtime・arch と合うかを見る。
///
/// - `kex`（native・linux）、`libos`、`server`（native）: KEX1、版 2、KEX の arch が合う
/// - `libos` は、動いているデスクトップ本体に入れるコード（[`crate::live_code`]、aarch64）でもよい
/// - `elf` と `server`（linux）: 64 ビット・リトルエンディアンの ELF で e_machine が合う。`#!` で始まるスクリプトも受け付ける
/// - `pe`: `MZ`
/// - `wasm`: `\0asm` 版 1
/// - `oci`（config.json）と `kernel`: 見ない
pub fn check_entry_head(
    kind: PackageKind,
    runtime: Runtime,
    arch: Arch,
    path: &str,
    head: &[u8],
) -> Result<(), Error> {
    let fail = |reason| Error::EntryMagic {
        path: path.to_string(),
        reason,
    };
    if kind == PackageKind::Libos && head.starts_with(&crate::live_code::MAGIC) {
        return if arch == Arch::Aarch64 {
            Ok(())
        } else {
            Err(fail(
                "動いているデスクトップ本体に入れるコードは aarch64 だけ",
            ))
        };
    }
    match kind.entry_format(runtime) {
        PackageKind::Kex | PackageKind::Libos | PackageKind::Server => {
            if u32_le(head, 0) != Some(KEX_MAGIC) {
                return Err(fail("KEX1 で始まらない"));
            }
            if u16_le(head, 4) != Some(KEX_VERSION_V2) {
                return Err(fail("KEX の版が 2 でない"));
            }
            let expected = match arch {
                Arch::Aarch64 => KexArch::AARCH64,
                Arch::X86_64 => KexArch::X86_64,
                Arch::Wasm32 | Arch::Any => return Err(fail("KEX に wasm32・any は無い")),
            };
            if u16_le(head, 6) != Some(expected.0) {
                return Err(fail("KEX の arch が説明書きと違う"));
            }
        }
        PackageKind::Elf => {
            if head.starts_with(b"#!") {
                return Ok(());
            }
            if !head.starts_with(b"\x7fELF") {
                return Err(fail("ELF でも #! で始まるスクリプトでもない"));
            }
            if head.get(4) != Some(&2) || head.get(5) != Some(&1) {
                return Err(fail("64 ビット・リトルエンディアンの ELF でない"));
            }
            let expected = match arch {
                Arch::Aarch64 => ELF_MACHINE_AARCH64,
                Arch::X86_64 => ELF_MACHINE_X86_64,
                Arch::Wasm32 | Arch::Any => return Err(fail("ELF に wasm32・any は無い")),
            };
            if u16_le(head, 18) != Some(expected) {
                return Err(fail("ELF の e_machine が説明書きの arch と違う"));
            }
        }
        PackageKind::Pe => {
            if !head.starts_with(b"MZ") {
                return Err(fail("MZ で始まらない"));
            }
        }
        PackageKind::Wasm => {
            if !head.starts_with(b"\0asm") || u32_le(head, 4) != Some(1) {
                return Err(fail("Wasm の版 1 の module でない"));
            }
        }
        PackageKind::Oci | PackageKind::Kernel | PackageKind::Data => {}
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entry_heads_are_checked_against_kind_and_arch() {
        let mut elf = [0u8; 64];
        elf[..6].copy_from_slice(b"\x7fELF\x02\x01");
        elf[18..20].copy_from_slice(&183u16.to_le_bytes());
        check_entry_head(PackageKind::Elf, Runtime::Linux, Arch::Aarch64, "a", &elf).unwrap();
        assert_eq!(
            check_entry_head(PackageKind::Elf, Runtime::Linux, Arch::X86_64, "a", &elf)
                .unwrap_err()
                .code(),
            "PKG_ENTRY_MAGIC"
        );
        check_entry_head(
            PackageKind::Elf,
            Runtime::Linux,
            Arch::X86_64,
            "a",
            b"#!/bin/sh\n",
        )
        .unwrap();
        let mut kex = [0u8; 64];
        kex[..4].copy_from_slice(b"KEX1");
        kex[4..6].copy_from_slice(&1u16.to_le_bytes());
        kex[6..8].copy_from_slice(&2u16.to_le_bytes());
        assert!(
            check_entry_head(PackageKind::Kex, Runtime::Native, Arch::Aarch64, "k", &kex).is_err()
        );
        kex[4..6].copy_from_slice(&KEX_VERSION_V2.to_le_bytes());
        check_entry_head(PackageKind::Kex, Runtime::Native, Arch::Aarch64, "k", &kex).unwrap();
        assert!(
            check_entry_head(PackageKind::Kex, Runtime::Native, Arch::X86_64, "k", &kex).is_err()
        );
        assert!(
            check_entry_head(PackageKind::Kex, Runtime::Native, Arch::Aarch64, "k", &elf).is_err()
        );
        check_entry_head(
            PackageKind::Wasm,
            Runtime::Wasi,
            Arch::Wasm32,
            "w",
            b"\0asm\x01\0\0\0",
        )
        .unwrap();
        assert!(
            check_entry_head(
                PackageKind::Pe,
                Runtime::Windows,
                Arch::Aarch64,
                "p",
                b"\x7fELF"
            )
            .is_err()
        );
        // runtime=linux の server（監督の下の協調サービス）の入口は elf と同じ形。native の server は KEX。
        check_entry_head(
            PackageKind::Server,
            Runtime::Linux,
            Arch::Aarch64,
            "s",
            b"#!/usr/bin/python3.11\n",
        )
        .unwrap();
        check_entry_head(
            PackageKind::Server,
            Runtime::Linux,
            Arch::Aarch64,
            "s",
            &elf,
        )
        .unwrap();
        assert!(
            check_entry_head(
                PackageKind::Server,
                Runtime::Linux,
                Arch::Aarch64,
                "s",
                &kex
            )
            .is_err()
        );
        check_entry_head(
            PackageKind::Server,
            Runtime::Native,
            Arch::Aarch64,
            "s",
            &kex,
        )
        .unwrap();
        assert!(
            check_entry_head(
                PackageKind::Server,
                Runtime::Native,
                Arch::Aarch64,
                "s",
                b"#!/bin/sh\n"
            )
            .is_err()
        );
    }
}
