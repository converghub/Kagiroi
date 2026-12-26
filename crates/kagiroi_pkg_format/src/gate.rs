//! 関門の記録の要約 `kagiroi-pkg-gate-v1`（パッケージ 1 つが、入れる前の関門を通ったか）。
//!
//! もとの記録はホストの MCP サーバー（担当 agent-kit の `kagiroi-host`）が仕事ごとに 1 行ずつ書く
//! `kagiroi.agent.gate_record.v1`（`gate` は `host_build`・`host_check`・`clone_compare`・
//! `delivered_to_store`、`result` は `pass` か `fail`）。署名が無いので、ホストの道具
//! （`kagiroi-pkg gate attest`）が、パッケージの ID を指す記録を選んで、この要約にまとめ、開発用の鍵で
//! 署名する（[`crate::SignedKind::Gate`]、対象は正規の書き方の SHA-256）。要約と署名は置き場と像に
//! パッケージの ID ごとに置き（像の索引の関門の表）、ゲストの pkgd と `pkg add` が自動で進めてよいかの
//! 判定（[`crate::policy::judge`]）に使う。
//!
//! ```toml
//! format = "kagiroi-pkg-gate-v1"
//! package = "sha256:…"          # 説明書きの SHA-256（パッケージの ID）
//! name = "hello-kex"
//! delivered = "pass"            # delivered_to_store（subject.package_id がこの ID）
//! host_check = "pass"           # host_check（subject.package がこの名前の、いちばん新しいもの）
//! vm_compare = "pass"           # clone_compare（同じ名前の、いちばん新しいもの）
//! compare_method = "clone_vm_probe_compare"  # その比較の記録の inputs.method（無ければ書かない）
//! host_check_key = "version"   # host_check の記録を何で合わせたか（package_id・version。無ければ書かない）
//! compare_key = "rootfs"       # 比較の記録を何で合わせたか（package_id・version・rootfs。無ければ書かない）
//! purpose = "pass"              # 目的の確かめ（比較の記録の inputs.purpose。無ければ書かない）
//! expect = "3 乗"               # 期待した見え方（比較の記録の inputs.expect。無ければ書かない）
//! records = ["gr-…", "gr-…"]    # 使ったもとの記録の id（並べて重複なし）
//! records_sha256 = "sha256:…"   # 使ったもとの記録の行（id の順に改行でつないだもの）の SHA-256
//! ```
//!
//! `vm_compare` は「壊していない」（比較の記録の `inputs.regression`、無い古い記録は `result`）の結果、
//! `purpose` は「目的を達成した」（頼みの期待する見え方が、候補には有り、基準には無い）の結果。2 つを分けて
//! 持ち、判定（条件 4）は両方の合格を求める。
use crate::digest::Sha256Digest;
use crate::error::Error;
use crate::policy::GateRecord;
use crate::toml_subset::{self, TableReader, Writer};
use alloc::string::{String, ToString};
use alloc::vec::Vec;

/// 形の名前。
pub const GATE_FORMAT_V1: &str = "kagiroi-pkg-gate-v1";

word_enum!(
    /// 関門 1 つの結果。
    GateResult {
        Pass = "pass",
        Fail = "fail",
        Missing = "missing",
    }
);

word_enum!(
    /// 目的の確かめの結果（比較の記録の `inputs.purpose`、担当 agent-kit の `kagiroi-host`）。
    GatePurpose {
        /// 期待した見え方が、候補には有り、基準には無い（目的を達成した）。
        Pass = "pass",
        /// 期待した見え方が候補に無いか、基準にもある（目的を達成していない）。
        Fail = "fail",
        /// 頼みに期待する見え方が無い（目的の確かめが無い）。
        Unchecked = "none",
        /// 期待する見え方はあったが、比べが動かなかった（目的の確かめが無い）。
        NotRun = "not_run",
    }
);

/// 期待した見え方の文の上限（文字の数）。ホストの `loop_start` の `expect` と同じ。
pub const EXPECT_MAX_CHARS: usize = 64;

/// 期待した見え方の形: 1〜64 字、制御文字（改行を含む）なし。
fn expect_ok(expect: &str) -> bool {
    (1..=EXPECT_MAX_CHARS).contains(&expect.chars().count())
        && !expect.chars().any(char::is_control)
}

/// 関門の記録の要約。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GateAttestation {
    pub package: Sha256Digest,
    pub name: String,
    pub delivered: GateResult,
    pub host_check: GateResult,
    pub vm_compare: GateResult,
    /// 比較の記録の方法（もとの記録の `inputs.method`。無ければ `None`、正規の書き方にも書かない）。
    /// 条件 4 は、方法が複製した VM での比較（[`crate::policy::VM_COMPARE_METHODS`]）のものだけを
    /// 合格と数える。この欄より前に作った要約は `None` なので、確認待ちになる。
    pub compare_method: Option<String>,
    /// host_check の記録を何で合わせたか: `package_id`（記録がこのパッケージの ID を指す）か `version`
    /// （名前と説明書きの版が合う）。記録が無ければ `None`。名前だけでは合わせない（別の版の記録を拾うため）。
    pub host_check_key: Option<String>,
    /// 比較の記録を何で合わせたか: `package_id`・`version`、または `rootfs`（名前が合い、届けた記録と同じ
    /// rootfs を比べたもの）。記録が無ければ `None`。
    pub compare_key: Option<String>,
    /// 目的の確かめの結果（比較の記録の `inputs.purpose`）。比較の記録に欄が無いもの、この欄より前に作った
    /// 要約は `None`（正規の書き方にも書かない）。判定は `Pass` だけを条件 4 の合格に数える（ほかは確認待ち）。
    pub purpose: Option<GatePurpose>,
    /// 期待した見え方（比較の記録の `inputs.expect`。1〜64 字、制御文字なし）。無ければ `None`。
    pub expect: Option<String>,
    /// もとの記録の id（`gr-` と小文字の 16 進 12 字。並べて重複なし）。
    pub records: Vec<String>,
    pub records_sha256: Sha256Digest,
}

/// 記録を合わせた鍵の名前。
pub const KEYS: [&str; 3] = ["package_id", "version", "rootfs"];

/// 方法の名前の形: 小文字の英字・数字・`_`、1〜64 字。
fn method_ok(method: &str) -> bool {
    (1..=64).contains(&method.len())
        && method
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

fn record_id_ok(id: &str) -> bool {
    id.strip_prefix("gr-").is_some_and(|hex| {
        hex.len() == 12
            && hex
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    })
}

impl GateAttestation {
    /// 正規の書き方。
    pub fn to_canonical(&self) -> String {
        let mut w = Writer::new();
        w.str("format", GATE_FORMAT_V1);
        w.str("package", &self.package.to_text());
        w.str("name", &self.name);
        w.str("delivered", self.delivered.as_str());
        w.str("host_check", self.host_check.as_str());
        w.str("vm_compare", self.vm_compare.as_str());
        if let Some(method) = &self.compare_method {
            w.str("compare_method", method);
        }
        if let Some(key) = &self.host_check_key {
            w.str("host_check_key", key);
        }
        if let Some(key) = &self.compare_key {
            w.str("compare_key", key);
        }
        if let Some(purpose) = self.purpose {
            w.str("purpose", purpose.as_str());
        }
        if let Some(expect) = &self.expect {
            w.str("expect", expect);
        }
        let ids: Vec<&str> = self.records.iter().map(String::as_str).collect();
        w.str_array("records", &ids);
        w.str("records_sha256", &self.records_sha256.to_text());
        w.finish()
    }

    /// 要約の ID（正規の書き方の SHA-256。署名の対象）。
    pub fn id(&self) -> Sha256Digest {
        Sha256Digest::of(self.to_canonical().as_bytes())
    }

    /// 読む。正規の書き方と同じバイト列であることを確かめる。
    pub fn parse_canonical(bytes: &[u8]) -> Result<Self, Error> {
        let text = core::str::from_utf8(bytes).map_err(|_| Error::TomlSyntax {
            line: 0,
            reason: "UTF-8 でない",
        })?;
        let doc = toml_subset::parse(text)?;
        doc.expect_tables(&[], &[])?;
        let mut root = TableReader::new("", &doc.root);
        let format = root.str("format")?;
        if format != GATE_FORMAT_V1 {
            return Err(Error::UnsupportedFormat {
                expected: GATE_FORMAT_V1,
                found: format.to_string(),
            });
        }
        let digest = |reader: &mut TableReader<'_>, key: &str| -> Result<Sha256Digest, Error> {
            let text = reader.str(key)?;
            Sha256Digest::parse_text(text)
                .ok_or_else(|| reader.invalid(key, "`sha256:` と小文字の 16 進 64 文字"))
        };
        let result = |reader: &mut TableReader<'_>, key: &str| -> Result<GateResult, Error> {
            let text = reader.str(key)?;
            GateResult::parse(text).ok_or_else(|| reader.invalid(key, "pass・fail・missing"))
        };
        let package = digest(&mut root, "package")?;
        let name = root.str("name")?.to_string();
        let delivered = result(&mut root, "delivered")?;
        let host_check = result(&mut root, "host_check")?;
        let vm_compare = result(&mut root, "vm_compare")?;
        let compare_method = root.opt_str("compare_method")?.map(str::to_string);
        if compare_method.as_deref().is_some_and(|m| !method_ok(m)) {
            return Err(root.invalid("compare_method", "小文字の英字・数字・_ の 1〜64 字"));
        }
        let host_check_key = root.opt_str("host_check_key")?.map(str::to_string);
        let compare_key = root.opt_str("compare_key")?.map(str::to_string);
        if host_check_key
            .as_deref()
            .is_some_and(|k| !KEYS[..2].contains(&k))
        {
            return Err(root.invalid("host_check_key", "package_id・version"));
        }
        if compare_key.as_deref().is_some_and(|k| !KEYS.contains(&k)) {
            return Err(root.invalid("compare_key", "package_id・version・rootfs"));
        }
        let purpose = match root.opt_str("purpose")? {
            None => None,
            Some(text) => Some(
                GatePurpose::parse(text)
                    .ok_or_else(|| root.invalid("purpose", "pass・fail・none・not_run"))?,
            ),
        };
        let expect = root.opt_str("expect")?.map(str::to_string);
        if expect.as_deref().is_some_and(|e| !expect_ok(e)) {
            return Err(root.invalid("expect", "1〜64 字、制御文字なし"));
        }
        let records: Vec<String> = root
            .opt_str_array("records")?
            .unwrap_or_default()
            .into_iter()
            .map(str::to_string)
            .collect();
        if records.iter().any(|id| !record_id_ok(id)) || records.windows(2).any(|w| w[0] >= w[1]) {
            return Err(root.invalid("records", "gr- と 16 進 12 字、並べて重複なし"));
        }
        let records_sha256 = digest(&mut root, "records_sha256")?;
        root.finish()?;
        let attestation = Self {
            package,
            name,
            delivered,
            host_check,
            vm_compare,
            compare_method,
            host_check_key,
            compare_key,
            purpose,
            expect,
            records,
            records_sha256,
        };
        if attestation.to_canonical().as_bytes() != bytes {
            return Err(Error::NonCanonical {
                what: "関門の記録の要約",
            });
        }
        Ok(attestation)
    }

    /// 判定の入力（[`crate::policy::GateRecord`]）。`signature_ok` は呼ぶ側が署名を確かめた結果。
    /// ホストの検査は、置き場に届けたこと（delivered）とホストの検査（host_check）の両方が pass のとき。
    pub fn to_policy(&self, signature_ok: bool) -> GateRecord {
        GateRecord {
            schema: GATE_FORMAT_V1.to_string(),
            package: self.package,
            host_checks_passed: self.delivered == GateResult::Pass
                && self.host_check == GateResult::Pass,
            vm_compare_passed: self.vm_compare == GateResult::Pass,
            signature_ok,
            evidence: self.records.clone(),
            compare_method: self.compare_method.clone(),
            purpose: self.purpose,
            expect: self.expect.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::signature::{DEV_PUBLIC_KEY, Signature, SignedKind};
    use std::vec;

    fn sample() -> GateAttestation {
        GateAttestation {
            package: Sha256Digest::of(b"manifest"),
            name: "hello-kex".to_string(),
            delivered: GateResult::Pass,
            host_check: GateResult::Pass,
            vm_compare: GateResult::Missing,
            compare_method: Some(crate::policy::VM_COMPARE_METHODS[0].to_string()),
            host_check_key: Some("version".to_string()),
            compare_key: Some("rootfs".to_string()),
            purpose: Some(GatePurpose::Pass),
            expect: Some("3 乗 \"quoted\" \\ back".to_string()),
            records: vec!["gr-0123456789ab".to_string(), "gr-b1a996bdba35".to_string()],
            records_sha256: Sha256Digest::of(b"lines"),
        }
    }

    #[test]
    fn the_summary_round_trips_is_signed_and_maps_to_the_policy_input() {
        let gate = sample();
        let text = gate.to_canonical();
        assert!(text.starts_with("format = \"kagiroi-pkg-gate-v1\"\n"));
        crate::format_tests::same_as_reference_toml(&text);
        assert_eq!(
            GateAttestation::parse_canonical(text.as_bytes()).unwrap(),
            gate
        );
        let seed = [3u8; 32];
        let signature = Signature::sign(SignedKind::Gate, gate.id(), &seed);
        let public = signature.public_key;
        signature
            .verify(SignedKind::Gate, &gate.id(), &[public])
            .unwrap();
        assert!(
            signature
                .verify(SignedKind::Gate, &gate.id(), &[DEV_PUBLIC_KEY])
                .is_err()
        );
        assert!(
            signature
                .verify(SignedKind::Package, &gate.id(), &[public])
                .is_err()
        );
        let policy = gate.to_policy(true);
        assert!(policy.host_checks_passed && !policy.vm_compare_passed && policy.signature_ok);
        // 正規でない書き方、知らない結果、id の形は断る。
        assert!(GateAttestation::parse_canonical(text.replace('\n', "\n\n").as_bytes()).is_err());
        assert!(
            GateAttestation::parse_canonical(text.replace("\"missing\"", "\"maybe\"").as_bytes())
                .is_err()
        );
        assert!(
            GateAttestation::parse_canonical(text.replace("gr-0123456789ab", "gr-XYZ").as_bytes())
                .is_err()
        );
        // 方法は署名の対象に入る。方法の無い要約（この欄より前の形）も読める。
        let mut host = gate.clone();
        host.compare_method = Some("host_process_start_compare".to_string());
        assert_ne!(host.id(), gate.id());
        assert!(
            signature
                .verify(SignedKind::Gate, &host.id(), &[public])
                .is_err()
        );
        let mut none = gate.clone();
        none.compare_method = None;
        let old = none.to_canonical();
        assert!(!old.contains("compare_method"));
        assert_eq!(
            GateAttestation::parse_canonical(old.as_bytes())
                .unwrap()
                .compare_method,
            None
        );
        assert!(GateAttestation::parse_canonical(text.replace(VM, "Clone VM").as_bytes()).is_err());
        // 合わせた鍵は決まった名前だけ。名前だけで合わせた、は無い。
        assert!(
            GateAttestation::parse_canonical(text.replace("\"version\"", "\"name\"").as_bytes())
                .is_err()
        );
    }
    const VM: &str = "clone_vm_probe_compare";

    #[test]
    fn the_purpose_and_the_expected_look_are_signed_and_reach_the_policy_input() {
        let gate = sample();
        let text = gate.to_canonical();
        assert!(text.contains("purpose = \"pass\"\n"), "{text}");
        crate::format_tests::same_as_reference_toml(&text);
        let back = GateAttestation::parse_canonical(text.as_bytes()).unwrap();
        assert_eq!(back, gate);
        let policy = back.to_policy(true);
        assert_eq!(policy.purpose, Some(GatePurpose::Pass));
        assert_eq!(policy.expect.as_deref(), gate.expect.as_deref());
        // 目的の結果と期待した見え方は署名の対象に入る。
        let seed = [5u8; 32];
        let signature = Signature::sign(SignedKind::Gate, gate.id(), &seed);
        let public = signature.public_key;
        for changed in [
            GateAttestation {
                purpose: Some(GatePurpose::Fail),
                ..gate.clone()
            },
            GateAttestation {
                purpose: None,
                ..gate.clone()
            },
            GateAttestation {
                expect: Some("2 乗".to_string()),
                ..gate.clone()
            },
        ] {
            assert_ne!(changed.id(), gate.id());
            assert!(
                signature
                    .verify(SignedKind::Gate, &changed.id(), &[public])
                    .is_err()
            );
        }
        // 4 つの値が読み書きできる。欄の無い要約（この欄より前の形）も読め、purpose は None。
        for purpose in GatePurpose::ALL {
            let one = GateAttestation {
                purpose: Some(*purpose),
                ..gate.clone()
            };
            assert_eq!(
                GateAttestation::parse_canonical(one.to_canonical().as_bytes()).unwrap(),
                one
            );
        }
        let old = GateAttestation {
            purpose: None,
            expect: None,
            ..gate.clone()
        }
        .to_canonical();
        assert!(!old.contains("purpose") && !old.contains("expect"));
        let old = GateAttestation::parse_canonical(old.as_bytes()).unwrap();
        assert_eq!((old.purpose, old.expect.as_deref()), (None, None));
        assert_eq!(old.to_policy(true).purpose, None);
        // 知らない値、長すぎる・改行のある見え方は断る。
        assert!(
            GateAttestation::parse_canonical(
                text.replace("purpose = \"pass\"", "purpose = \"maybe\"")
                    .as_bytes()
            )
            .is_err()
        );
        let long = GateAttestation {
            expect: Some("あ".repeat(EXPECT_MAX_CHARS + 1)),
            ..gate.clone()
        };
        assert!(GateAttestation::parse_canonical(long.to_canonical().as_bytes()).is_err());
        let line = GateAttestation {
            expect: Some("a\nb".to_string()),
            ..gate.clone()
        };
        assert!(GateAttestation::parse_canonical(line.to_canonical().as_bytes()).is_err());
        let full = GateAttestation {
            expect: Some("あ".repeat(EXPECT_MAX_CHARS)),
            ..gate
        };
        assert!(GateAttestation::parse_canonical(full.to_canonical().as_bytes()).is_ok());
    }
}
