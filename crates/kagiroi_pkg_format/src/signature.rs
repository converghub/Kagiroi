//! 署名。パッケージ（`kagiroi-package-signature-v2`）と、Debian のパッケージの固定した一覧
//! （`kagiroi-deb-list-signature-v2`）と関門の記録（`kagiroi-pkg-gate-signature-v2`）を扱う。
//!
//! 署名の対象は、種類ごとに決まったバイト列のあとに、対象の ID（正規の書き方の SHA-256、
//! 32 バイト）を並べたもの。
//!
//! - パッケージ: `"kagiroi-pkg-signature-v2\0"` + パッケージの ID。ID は木のハッシュを含むので、
//!   署名は説明書きと中身の木の両方を守る。
//! - 一覧: `"kagiroi-deb-list-signature-v2\0"` + 一覧の ID。
//! - 関門: `"kagiroi-pkg-gate-signature-v2\0"` + 関門の記録の ID。
//!
//! 署名は ID とは別のファイルに置き、署名し直しても ID は変わらない。先頭のバイト列は、
//! KEX の署名（イメージのバイト列そのもの、先頭は `KEX1`）や、ほかの種類の署名と取り違え
//! ないためのもの。パッケージ署名には KEX と別の開発用の鍵を使う。
use crate::digest::{Sha256Digest, decode_hex_lower, hex_lower};
use crate::error::Error;
use crate::toml_subset::{self, TableReader, Writer};
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use kagiroi_pqc::{Keypair as _, Signer as _, SigningKey};

/// ML-DSA-87 の公開鍵。パッケージの識別子は従来どおり SHA-256。
pub type PackagePublicKey = [u8; kagiroi_pqc::PUBLIC_KEY_BYTES];

/// 公開済みのパッケージ開発用テスト値に対応する ML-DSA-87 の公開鍵。
pub const DEV_PUBLIC_KEY: PackagePublicKey = *include_bytes!("pkg_dev_ml_dsa_87.pub");

/// An external KEX signer has no implicit package publishing authority.
/// A release needs a separately provisioned package trust policy.
pub const DEFAULT_TRUSTED_KEYS: &[PackagePublicKey] = if abi::kex_wire::kex_external_signing() {
    &[]
} else {
    &[DEV_PUBLIC_KEY]
};

/// 署名する対象の種類。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignedKind {
    Package,
    DebList,
    /// 関門の記録（`kagiroi-pkg-gate-v1`。[`crate::gate`]）。
    Gate,
}

impl SignedKind {
    /// 署名の対象の先頭に付けるバイト列。
    pub fn domain(self) -> &'static [u8] {
        match self {
            Self::Package => b"kagiroi-pkg-signature-v2\0",
            Self::DebList => b"kagiroi-deb-list-signature-v2\0",
            Self::Gate => b"kagiroi-pkg-gate-signature-v2\0",
        }
    }

    /// 署名の記録の `format`。
    pub fn format(self) -> &'static str {
        match self {
            Self::Package => "kagiroi-package-signature-v2",
            Self::DebList => "kagiroi-deb-list-signature-v2",
            Self::Gate => "kagiroi-pkg-gate-signature-v2",
        }
    }

    /// 署名の記録で対象の ID を書く項目の名前。
    fn object_key(self) -> &'static str {
        match self {
            Self::Package => "package",
            Self::DebList => "list",
            Self::Gate => "gate",
        }
    }
}

/// 署名から分かること。開発用の鍵は署名用の値も公開していて、誰でも同じ署名を作れる。
/// 画面や出力では、開発用の鍵の署名を、配布用の鍵の署名と同じ書き方にしない。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Signer {
    None,
    Development,
    Trusted,
}

impl Signer {
    /// JSON に書く名前。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Development => "development",
            Self::Trusted => "trusted",
        }
    }

    /// 画面に書く言葉。
    pub fn label(self) -> &'static str {
        match self {
            Self::None => "なし",
            Self::Development => {
                "開発用の公開鍵（壊れていないことの確認だけ。作った人の証明ではない）"
            }
            Self::Trusted => "あり",
        }
    }
}

/// 署名の記録。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Signature {
    pub kind: SignedKind,
    pub object: Sha256Digest,
    pub public_key: PackagePublicKey,
    pub signature: [u8; kagiroi_pqc::SIGNATURE_BYTES],
}

fn message(kind: SignedKind, object: &Sha256Digest) -> Vec<u8> {
    let mut out = Vec::with_capacity(kind.domain().len() + 32);
    out.extend_from_slice(kind.domain());
    out.extend_from_slice(&object.0);
    out
}

impl Signature {
    /// 鍵の元になる 32 バイトの値（シード）で署名する。シードをどこから得るかは呼ぶ側が決める。
    pub fn sign(kind: SignedKind, object: Sha256Digest, seed: &[u8; 32]) -> Self {
        let key = SigningKey::from_seed(seed.into());
        let signature = key.sign(&message(kind, &object));
        Self {
            kind,
            object,
            public_key: key.verifying_key().encode().into(),
            signature: signature.encode().into(),
        }
    }

    /// `object` への `kind` の署名で、鍵が `trusted` にあり、値が合うことを確かめる。
    pub fn verify(
        &self,
        kind: SignedKind,
        object: &Sha256Digest,
        trusted: &[PackagePublicKey],
    ) -> Result<(), Error> {
        if self.kind != kind || &self.object != object {
            return Err(Error::SignaturePackageMismatch);
        }
        if !trusted.contains(&self.public_key) {
            return Err(Error::SignatureKeyNotTrusted);
        }
        kagiroi_pqc::verify(&self.public_key, &message(kind, object), &self.signature)
            .map_err(|_| Error::SignatureInvalid)
    }

    /// だれの鍵か。鍵の値だけを見る（署名が合うかは [`Self::verify`] で確かめる）。
    pub fn signer(&self) -> Signer {
        if self.public_key == DEV_PUBLIC_KEY {
            Signer::Development
        } else {
            Signer::Trusted
        }
    }

    /// 正規の書き方。
    pub fn to_canonical(&self) -> String {
        let mut w = Writer::new();
        w.str("format", self.kind.format());
        w.str(self.kind.object_key(), &self.object.to_text());
        w.str("algorithm", kagiroi_pqc::ALGORITHM);
        w.str("public_key", &hex_lower(&self.public_key));
        w.str("signature", &hex_lower(&self.signature));
        w.finish()
    }

    /// 署名の記録を読む。正規の書き方と同じバイト列であることを確かめる。
    pub fn parse_canonical(kind: SignedKind, bytes: &[u8]) -> Result<Self, Error> {
        let text = core::str::from_utf8(bytes).map_err(|_| Error::TomlSyntax {
            line: 0,
            reason: "UTF-8 でない",
        })?;
        let doc = toml_subset::parse(text)?;
        doc.expect_tables(&[], &[])?;
        let mut root = TableReader::new("", &doc.root);
        let format = root.str("format")?;
        if format != kind.format() {
            return Err(Error::UnsupportedFormat {
                expected: kind.format(),
                found: format.to_string(),
            });
        }
        let object = Sha256Digest::parse_text(root.str(kind.object_key())?)
            .ok_or_else(|| root.invalid(kind.object_key(), "`sha256:` と小文字の 16 進 64 文字"))?;
        if root.str("algorithm")? != kagiroi_pqc::ALGORITHM {
            return Err(root.invalid("algorithm", "ML-DSA-87 だけ"));
        }
        let mut public_key = [0u8; kagiroi_pqc::PUBLIC_KEY_BYTES];
        if !decode_hex_lower(root.str("public_key")?, &mut public_key) {
            return Err(root.invalid("public_key", "小文字の 16 進 5184 文字"));
        }
        let mut signature = [0u8; kagiroi_pqc::SIGNATURE_BYTES];
        if !decode_hex_lower(root.str("signature")?, &mut signature) {
            return Err(root.invalid("signature", "小文字の 16 進 9254 文字"));
        }
        root.finish()?;
        let record = Self {
            kind,
            object,
            public_key,
            signature,
        };
        if record.to_canonical().as_bytes() != bytes {
            return Err(Error::NonCanonical {
                what: "署名の記録"
            });
        }
        Ok(record)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // パッケージ用の開発鍵を再現する公開テスト値。tools/kagiroi_pkg_tool の dev_key と同じ。
    const DEV_SEED: [u8; 32] = [
        0xa1, 0xf1, 0xde, 0x54, 0x1b, 0x8a, 0x1f, 0xd9, 0x5d, 0xd8, 0x65, 0x79, 0xed, 0x78, 0x1d,
        0x94, 0x8d, 0xf8, 0x0d, 0xbe, 0x5d, 0x02, 0x5e, 0xfb, 0xcd, 0x78, 0x97, 0xde, 0x71, 0x10,
        0x9d, 0x01,
    ];

    #[test]
    fn sign_verify_and_reject_each_mismatch() {
        let package = Sha256Digest::of(b"manifest");
        let record = Signature::sign(SignedKind::Package, package, &DEV_SEED);
        assert_eq!(record.public_key, DEV_PUBLIC_KEY);
        assert_eq!(record.signer(), Signer::Development);
        assert_eq!(
            Signature::sign(SignedKind::Package, package, &[7u8; 32]).signer(),
            Signer::Trusted
        );
        let kex_key = abi::kex_wire::KEX_DEV_SIGNING_PUBLIC_KEY_ML_DSA_87;
        assert_ne!(&DEV_PUBLIC_KEY, kex_key);
        assert_eq!(
            record.verify(SignedKind::Package, &package, &[*kex_key]),
            Err(Error::SignatureKeyNotTrusted)
        );
        let mut relabelled = record.clone();
        relabelled.public_key = *kex_key;
        assert_eq!(
            relabelled.verify(SignedKind::Package, &package, &[*kex_key]),
            Err(Error::SignatureInvalid)
        );
        record
            .verify(SignedKind::Package, &package, &[DEV_PUBLIC_KEY])
            .unwrap();

        let other = Sha256Digest::of(b"other");
        assert_eq!(
            record
                .verify(SignedKind::Package, &other, &[DEV_PUBLIC_KEY])
                .unwrap_err(),
            Error::SignaturePackageMismatch
        );
        assert_eq!(
            record
                .verify(
                    SignedKind::Package,
                    &package,
                    &[[7u8; kagiroi_pqc::PUBLIC_KEY_BYTES]]
                )
                .unwrap_err(),
            Error::SignatureKeyNotTrusted
        );
        let mut forged = record.clone();
        forged.signature[0] ^= 1;
        assert_eq!(
            forged
                .verify(SignedKind::Package, &package, &[DEV_PUBLIC_KEY])
                .unwrap_err(),
            Error::SignatureInvalid
        );
        // 別のパッケージの ID にすげ替えても、署名の値が合わない。
        let mut swapped = record.clone();
        swapped.object = other;
        assert_eq!(
            swapped
                .verify(SignedKind::Package, &other, &[DEV_PUBLIC_KEY])
                .unwrap_err(),
            Error::SignatureInvalid
        );
        // パッケージの署名を一覧の署名として使い回せない。
        let mut as_list = record.clone();
        as_list.kind = SignedKind::DebList;
        assert_eq!(
            as_list
                .verify(SignedKind::DebList, &package, &[DEV_PUBLIC_KEY])
                .unwrap_err(),
            Error::SignatureInvalid
        );
    }

    #[test]
    fn canonical_record_round_trips_and_rejects_other_spellings() {
        for kind in [SignedKind::Package, SignedKind::DebList, SignedKind::Gate] {
            let record = Signature::sign(kind, Sha256Digest::of(b"m"), &DEV_SEED);
            let text = record.to_canonical();
            assert_eq!(
                Signature::parse_canonical(kind, text.as_bytes()).unwrap(),
                record
            );
            for invalid in [
                text.replace("signature-v2", "signature-v1"),
                text.replace("ML-DSA-87", "ed25519"),
                text.replace(&hex_lower(&record.public_key), &"00".repeat(32)),
                text.replace(&hex_lower(&record.signature), &"00".repeat(64)),
            ] {
                assert_ne!(invalid, text);
                assert!(Signature::parse_canonical(kind, invalid.as_bytes()).is_err());
            }
            let spaced = text.replace("format = ", "format =  ");
            assert_eq!(
                Signature::parse_canonical(kind, spaced.as_bytes())
                    .unwrap_err()
                    .code(),
                "PKG_NON_CANONICAL"
            );
            let extra = alloc::format!("{text}note = \"x\"\n");
            assert_eq!(
                Signature::parse_canonical(kind, extra.as_bytes())
                    .unwrap_err()
                    .code(),
                "PKG_UNKNOWN_KEY"
            );
        }
        let package = Signature::sign(SignedKind::Package, Sha256Digest::of(b"m"), &DEV_SEED);
        assert_eq!(
            Signature::parse_canonical(SignedKind::DebList, package.to_canonical().as_bytes())
                .unwrap_err()
                .code(),
            "PKG_UNSUPPORTED_FORMAT"
        );
    }
}
