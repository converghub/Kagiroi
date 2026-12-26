//! 決めた範囲の入れ替えを、本人に聞かずに自動で進めてよいかの判定。ゲストの中の Claude Code の
//! 申告ではなく、説明書きと関門の記録から機械的に決める。pkgd と DisplayOS の `pkg` が同じ関数を使う。
//!
//! 判定は 3 つ: 自動で入れる（[`Decision::Auto`]）、確認待ち（[`Decision::Confirm`]）、断る
//! （[`Decision::Refuse`]）。確認待ちと断るには、当たらなかった条件を符号つきで全部付ける。
//!
//! 条件（全部を満たせば自動）:
//! 1. カーネルの外: `kind = "kernel"` と `apply = "reboot"` は範囲の外（確認待ち）。
//! 2. 権限を広げない: 今の世代の同じ名前のパッケージと比べ、`[caps]`（画面、ファイルの範囲と
//!    その書き込み、接続先、setuid・setgid）と `[setup]` の準備（利用者、グループ、フォルダーの許可、
//!    空のファイル、生成）が 1 つでも増えれば確認待ち。読み取り専用の宣言は狭める向きなので見ない。
//!    比べる相手の無い新しいパッケージは、権限も準備も何も求めないものだけが範囲の中。
//! 3. 出どころと中身: 署名とハッシュの照合が通っていること（通らなければ断る）。
//! 4. 関門の記録: ホストの検査と、複製した VM での比較に合格した記録があり、記録の署名が通り、
//!    このパッケージの ID を指すこと（無い・合わないは確認待ち）。比較は、記録の方法が複製した VM での
//!    比較（[`VM_COMPARE_METHODS`]）のものだけを数える。ホストでプロセスを起動して比べたものや、方法の
//!    書いていない記録は `PKG_POLICY_COMPARE_NOT_VM` で確認待ち。その比較で、壊していない（regression）に
//!    加えて目的を達成した（purpose が pass: 頼みの期待する見え方が、候補には有り、基準には無い）ことも
//!    求める。目的の確かめが無いもの（purpose が none・not_run、欄の無い古い要約）は
//!    `PKG_POLICY_PURPOSE_MISSING`、目的を達成していないものは `PKG_POLICY_PURPOSE_FAILED` で
//!    確認待ち。
//! 5. だめなら戻る: `[service]`・`[supervisor]` の監督の下で試用として入るか、`next-launch` で前の
//!    世代に戻せること（ネイティブのサービスの `live-swap` は確認待ち）。加えて、新しい世代が今の世代を
//!    前の世代として指し、今の世代が置き場に残ること（[`Change::rollback`]。無ければ確認待ち）。
//! 6. 記録が残る: 関門の記録の要約が、もとの記録の id（どの証拠で入れたか）を挙げていること
//!    （[`GateRecord::evidence`]。無ければ確認待ち）。要約は置き場の索引に残り、StorageOS が消させない
//!    （索引の更新の決まり）。判定と結果を記録に書くのは呼ぶ側（ここでは判定の中身を返す）。
//!
//! 加えて、監督が試用で前の版に戻したパッケージ（置き場の戻した記録、[`crate::rollback`]）と同じもの
//! （ID か、名前と版）は、ほかの条件を満たしても自動では入れず確認を求める（`PKG_POLICY_ROLLED_BACK`。
//! 一度だめだった版が、次の提案で勝手にもう一度入らないため）。
//!
//! 3 だけは、欠ければ断る（確認待ちにしない）。署名かハッシュが合わない中身は、本人が確かめても
//! 入れられない（`pkg run` も木で確かめて断る）。
//!
//! 本人の設定（[`Autonomy::ConfirmAlways`]）があれば、範囲の中でも確認待ちにする。
use crate::digest::Sha256Digest;
pub use crate::gate::GatePurpose;
use crate::manifest::{Apply, Caps, FsMode, Manifest, PackageKind};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// 複製した VM での基準との比較の方法の名前（関門の記録の `inputs.method`）。ユーザーの決めた条件 4
/// の「複製した VM での基準との比較」に当たるのはこれだけ。名前は担当 agent-kit の `kagiroi-host` の
/// `compare`（基準と候補の rootfs をそれぞれ VM で起動して同じ確かめを流す）と合わせる。
/// `host_process_start_compare`（ホストでプロセスを起動して比べる）は当たらない。
pub const VM_COMPARE_METHODS: &[&str] = &["clone_vm_probe_compare"];

/// 本人の設定: 範囲の中を自動で進めるか、毎回確認に戻すか。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Autonomy {
    AutoWithinScope,
    ConfirmAlways,
}

impl Autonomy {
    /// 設定のファイル（無ければ `None`）から。
    pub fn of_file(content: Option<&str>) -> Self {
        content.map_or(Self::AutoWithinScope, Self::parse)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::AutoWithinScope => "auto-within-scope",
            Self::ConfirmAlways => "confirm-always",
        }
    }

    /// 設定のファイル `pkg.autonomy` の中身（前後の空白は見ない）。知らない値は、安全な側（毎回確認）
    /// にする。ファイルが無いときは [`Autonomy::AutoWithinScope`]（[`Autonomy::of_file`]）。
    pub fn parse(text: &str) -> Self {
        match text.trim() {
            "auto-within-scope" => Self::AutoWithinScope,
            _ => Self::ConfirmAlways,
        }
    }
}

/// 判定。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    Auto,
    Confirm,
    Refuse,
}

impl Decision {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Confirm => "confirm",
            Self::Refuse => "refuse",
        }
    }
}

/// 当たらなかった条件。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reason {
    /// `PKG_POLICY_…`。
    pub code: &'static str,
    pub detail: String,
}

/// 判定の結果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Judgment {
    pub decision: Decision,
    pub reasons: Vec<Reason>,
}

/// 関門の記録の中身。置き場と像では要約 `kagiroi-pkg-gate-v1`（[`crate::gate::GateAttestation`]）
/// として持ち、[`crate::gate::GateAttestation::to_policy`] でこの形にする。もとの記録は担当 agent-kit の
/// `kagiroi.agent.gate_record.v1`。要約の署名は呼ぶ側が確かめ、結果を `signature_ok` に入れる。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GateRecord {
    /// 要約の形の名前（`kagiroi-pkg-gate-v1`）。
    pub schema: String,
    /// 合格としたパッケージの ID（説明書きの SHA-256）。
    pub package: Sha256Digest,
    /// ホスト側の検査に合格したか。
    pub host_checks_passed: bool,
    /// 複製した VM での基準との比較に合格したか。
    pub vm_compare_passed: bool,
    /// 記録の署名が通ったか（呼ぶ側が確かめた結果）。
    pub signature_ok: bool,
    /// 判定に使ったもとの記録の id（`gr-…`）。どの証拠で入れたかを記録に残すため（条件 6）。
    pub evidence: Vec<String>,
    /// 比較の記録の方法（`inputs.method`）。[`VM_COMPARE_METHODS`] のものだけが条件 4 の比較に当たる。
    pub compare_method: Option<String>,
    /// 目的の確かめの結果（`inputs.purpose`。欄の無い古い要約は `None`）。`Pass` だけが条件 4 に当たる。
    pub purpose: Option<GatePurpose>,
    /// 期待した見え方（`inputs.expect`。無ければ `None`）。判定には使わず、理由の文と表示に使う。
    pub expect: Option<String>,
}

/// 判定の入力。
pub struct Change<'a> {
    /// 今の世代の同じ名前のパッケージ（新しく入るものは `None`）。
    pub previous: Option<&'a Manifest>,
    /// 入れるパッケージ。
    pub next: &'a Manifest,
    /// `next` の ID（説明書きの SHA-256）。
    pub next_id: Sha256Digest,
    /// 署名とハッシュの照合が通ったか。
    pub verified: bool,
    /// 関門の記録（無ければ `None`）。
    pub gate: Option<&'a GateRecord>,
    /// 前の世代に戻せるか: 新しい世代が今の世代を前の世代として指し、今の世代が置き場に残る
    /// （呼ぶ側が提案の世代と索引から確かめた結果。条件 5）。
    pub rollback: bool,
    /// 監督がこの版を試用で戻した記録（置き場の今の索引にあるもの。無ければ `None`）。
    pub rolled_back: Option<&'a crate::rollback::RollbackRecord>,
}

fn reason(code: &'static str, detail: String) -> Reason {
    Reason { code, detail }
}

/// `next` の権限のうち、`previous` が許していないもの。
pub fn wider_caps(previous: &Caps, next: &Caps) -> Caps {
    let mut out = next.clone();
    out.display &= !previous.display;
    out.fs.retain(|fs| {
        !previous
            .fs
            .iter()
            .any(|p| p.scope == fs.scope && (p.mode == FsMode::Rw || fs.mode == FsMode::Ro))
    });
    out.net.retain(|net| {
        !previous
            .net
            .iter()
            .any(|p| (p.host == net.host || p.host == "*") && p.port == net.port)
    });
    out.setuid.retain(|path| !previous.setuid.contains(path));
    out.setgid.retain(|path| !previous.setgid.contains(path));
    out
}

/// `next` が `previous` より広く求めるもの（無ければ空）。
pub fn widened(previous: &Manifest, next: &Manifest) -> Vec<String> {
    let mut out = Vec::new();
    let caps = wider_caps(&previous.caps, &next.caps);
    if caps.display {
        out.push(String::from("画面"));
    }
    for fs in &caps.fs {
        out.push(crate::reach::said(core::slice::from_ref(fs)));
    }
    for net in &caps.net {
        out.push(format!("接続 {}:{}", net.host, net.port));
    }
    for path in &caps.setuid {
        out.push(format!("setuid {path}"));
    }
    for path in &caps.setgid {
        out.push(format!("setgid {path}"));
    }
    let setup = (&previous.setup, &next.setup);
    for user in &setup.1.users {
        if !setup.0.users.contains(user) {
            out.push(format!("利用者 {}", user.name));
        }
    }
    for group in &setup.1.groups {
        if !setup.0.groups.contains(group) {
            out.push(format!("グループ {}", group.name));
        }
    }
    for dir in &setup.1.dirs {
        if !setup.0.dirs.contains(dir) {
            out.push(format!("フォルダーの許可 {}", dir.path));
        }
    }
    for file in &setup.1.empty_files {
        if !setup.0.empty_files.contains(file) {
            out.push(format!("空のファイル {}", file.path));
        }
    }
    for generator in &setup.1.generate {
        if !setup.0.generate.contains(generator) {
            out.push(format!("生成 {}", generator.as_str()));
        }
    }
    out
}

/// 目的の確かめが合格でない比較の理由（条件 4）。合格なら `None`。
fn purpose_reason(gate: &GateRecord) -> Option<Reason> {
    let expect = gate.expect.as_deref();
    Some(match gate.purpose {
        Some(GatePurpose::Pass) => return None,
        Some(GatePurpose::Fail) => reason(
            "PKG_POLICY_PURPOSE_FAILED",
            match expect {
                Some(e) => format!(
                    "目的を達成していない（期待した見え方「{e}」が、候補に出ていないか、基準にも出ている）"
                ),
                None => String::from("目的を達成していない（比較の記録の目的の確かめが不合格）"),
            },
        ),
        Some(GatePurpose::NotRun) => reason(
            "PKG_POLICY_PURPOSE_MISSING",
            match expect {
                Some(e) => format!(
                    "目的の確かめが無い（期待した見え方「{e}」を確かめる比べが動かなかった）"
                ),
                None => String::from("目的の確かめが無い（目的を確かめる比べが動かなかった）"),
            },
        ),
        Some(GatePurpose::Unchecked) => reason(
            "PKG_POLICY_PURPOSE_MISSING",
            String::from(
                "目的の確かめが無い（頼みに期待する見え方が無い。頼むときに --expect を付ける）",
            ),
        ),
        // 欄の無い要約（2026-12-09 より前の形）、または比較の記録に目的の欄が無い。
        None => reason(
            "PKG_POLICY_PURPOSE_MISSING",
            String::from("目的の確かめが無い（関門の記録の要約に目的の結果が無い）"),
        ),
    })
}

/// 判定する。
pub fn judge(change: &Change<'_>, autonomy: Autonomy) -> Judgment {
    let next = change.next;
    let mut reasons = Vec::new();
    if !change.verified {
        reasons.push(reason(
            "PKG_POLICY_UNVERIFIED",
            String::from("署名かハッシュの照合が通っていない"),
        ));
        return Judgment {
            decision: Decision::Refuse,
            reasons,
        };
    }
    if next.kind == PackageKind::Kernel || next.apply == Apply::Reboot {
        reasons.push(reason(
            "PKG_POLICY_OUTSIDE_USER_LAYER",
            String::from(match next.kind {
                PackageKind::Kernel => "カーネルを替える変更",
                _ => "再起動が要る変更",
            }),
        ));
    }
    match change.previous {
        Some(previous) => {
            let wider = widened(previous, next);
            if !wider.is_empty() {
                reasons.push(reason("PKG_POLICY_CAPS_WIDENED", wider.join("、")));
            }
        }
        None => {
            if !next.caps.is_empty() || next.setup.has_install_steps() {
                reasons.push(reason(
                    "PKG_POLICY_NEW_PACKAGE_WITH_CAPS",
                    String::from("新しく入るパッケージが権限か入れるときの準備を求める"),
                ));
            }
        }
    }
    match change.gate {
        None => reasons.push(reason(
            "PKG_POLICY_GATE_MISSING",
            String::from("関門の記録が無い"),
        )),
        Some(gate) => {
            if gate.package != change.next_id {
                reasons.push(reason(
                    "PKG_POLICY_GATE_OTHER_PACKAGE",
                    String::from("関門の記録が別のパッケージを指す"),
                ));
            } else if !gate.signature_ok {
                reasons.push(reason(
                    "PKG_POLICY_GATE_UNSIGNED",
                    String::from("関門の記録の署名が通らない"),
                ));
            } else if !gate.host_checks_passed || !gate.vm_compare_passed {
                let mut failed = Vec::new();
                if !gate.host_checks_passed {
                    failed.push("ホストの検査");
                }
                if !gate.vm_compare_passed {
                    failed.push("複製した VM での比較");
                }
                reasons.push(reason(
                    "PKG_POLICY_GATE_FAILED",
                    format!("{}に合格していない", failed.join("と")),
                ));
            } else if !gate
                .compare_method
                .as_deref()
                .is_some_and(|m| VM_COMPARE_METHODS.contains(&m))
            {
                reasons.push(reason(
                    "PKG_POLICY_COMPARE_NOT_VM",
                    match &gate.compare_method {
                        None => String::from(
                            "比較の記録に方法が無い（複製した VM での基準との比較と確かめられない）",
                        ),
                        Some(method) => {
                            format!("比較の方法 {method} は、複製した VM での基準との比較でない")
                        }
                    },
                ));
            } else if let Some(why) = purpose_reason(gate) {
                reasons.push(why);
            } else if gate.evidence.is_empty() {
                reasons.push(reason(
                    "PKG_POLICY_NO_EVIDENCE",
                    String::from("関門の記録の要約が、もとの記録の id を挙げていない（どの証拠で入れたかが残らない）"),
                ));
            }
        }
    }
    // The desktop itself tries a new version of a libos or of the Kernel, and
    // does not try one again that failed.
    let supervised = next.service.is_some()
        || next.supervisor.is_some()
        || matches!(next.kind, PackageKind::Libos | PackageKind::Kernel);
    if next.apply == Apply::LiveSwap && !supervised {
        reasons.push(reason(
            "PKG_POLICY_NO_TRIAL",
            String::from("監督の下の試用が無い live-swap（だめなときに自動で戻らない）"),
        ));
    }
    if !change.rollback {
        reasons.push(reason(
            "PKG_POLICY_NO_ROLLBACK",
            String::from("新しい世代が今の世代を前の世代として指していない（前の世代に戻せない）"),
        ));
    }
    if let Some(record) = change.rolled_back {
        reasons.push(reason(
            "PKG_POLICY_ROLLED_BACK",
            format!(
                "{} {} は前に監督が試用で {} に戻した（{} 世代 {}、理由 {}）",
                record.name,
                record.version,
                record.back_to,
                record.profile.as_str(),
                record.from_generation,
                record.reason
            ),
        ));
    }
    if reasons.is_empty() && autonomy == Autonomy::ConfirmAlways {
        reasons.push(reason(
            "PKG_POLICY_CONFIRM_ALWAYS",
            String::from("本人の設定で毎回確認する"),
        ));
    }
    Judgment {
        decision: if reasons.is_empty() {
            Decision::Auto
        } else {
            Decision::Confirm
        },
        reasons,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::Manifest;
    use std::string::ToString;
    use std::vec;

    fn parse(text: &str) -> Manifest {
        Manifest::parse_authoring(text).unwrap()
    }

    fn app(extra: &str) -> Manifest {
        parse(&format!(
            "format = \"kagiroi-package-v1\"\nname = \"hello\"\nversion = \"1\"\nkind = \"elf\"\n\
             arch = \"aarch64\"\nruntime = \"linux\"\napply = \"next-launch\"\n\n[source]\ntype = \"local-dev\"\n\n\
             {extra}\n[[entry]]\npath = \"bin/hello\"\ncommand = \"hello\"\n"
        ))
    }

    fn server(kind: &str, apply: &str, extra: &str) -> Manifest {
        parse(&format!(
            "format = \"kagiroi-package-v1\"\nname = \"displayos\"\nversion = \"1\"\nkind = \"{kind}\"\n\
             arch = \"aarch64\"\nruntime = \"native\"\napply = \"{apply}\"\n\n[source]\ntype = \"local-dev\"\n\n\
             {extra}\n[[entry]]\npath = \"displayos.kex\"\n"
        ))
    }

    /// 試験では木を持たない説明書きを使うので、ID の代わりに中身のハッシュを使う。
    fn fake_id(manifest: &Manifest) -> Sha256Digest {
        Sha256Digest::of(format!("{manifest:?}").as_bytes())
    }

    fn gate(id: Sha256Digest) -> GateRecord {
        GateRecord {
            schema: crate::gate::GATE_FORMAT_V1.to_string(),
            package: id,
            host_checks_passed: true,
            vm_compare_passed: true,
            signature_ok: true,
            evidence: vec!["gr-0123456789ab".to_string()],
            compare_method: Some(VM_COMPARE_METHODS[0].to_string()),
            purpose: Some(GatePurpose::Pass),
            expect: Some("3 乗".to_string()),
        }
    }

    fn codes(judgment: &Judgment) -> Vec<&'static str> {
        judgment.reasons.iter().map(|r| r.code).collect()
    }

    /// 1 件の変更: 前の版、次の版、関門の記録、照合、戻せるか。既定は 6 つの条件を全部満たす。
    struct Case {
        previous: Option<Manifest>,
        next: Manifest,
        gate: Option<GateRecord>,
        verified: bool,
        rollback: bool,
        rolled_back: Option<crate::rollback::RollbackRecord>,
    }

    impl Case {
        fn passing(previous: Option<Manifest>, next: Manifest) -> Self {
            let gate = Some(gate(fake_id(&next)));
            Self {
                previous,
                next,
                gate,
                verified: true,
                rollback: true,
                rolled_back: None,
            }
        }

        fn judge(&self, autonomy: Autonomy) -> Judgment {
            judge(
                &Change {
                    previous: self.previous.as_ref(),
                    next: &self.next,
                    next_id: fake_id(&self.next),
                    verified: self.verified,
                    gate: self.gate.as_ref(),
                    rollback: self.rollback,
                    rolled_back: self.rolled_back.as_ref(),
                },
                autonomy,
            )
        }
    }

    fn same() -> Case {
        Case::passing(
            Some(app("[caps]\nfs = [\"work:ro\"]\n")),
            app("[caps]\nfs = [\"work:ro\"]\n"),
        )
    }

    #[test]
    fn a_change_that_meets_all_six_conditions_goes_in_automatically() {
        // 同じか狭い権限（接続先を外し、書き込みを読むだけに）。
        let narrower = Case::passing(
            Some(app(
                "[caps]\nnet = [\"api.example.com:443\"]\nfs = [\"work:rw\"]\n",
            )),
            app("[caps]\nfs = [\"work:ro\"]\n"),
        );
        let judgment = narrower.judge(Autonomy::AutoWithinScope);
        assert_eq!(judgment.decision, Decision::Auto, "{judgment:?}");
        assert!(judgment.reasons.is_empty());
        // 何も求めない新しいパッケージ、監督の下の live-swap も範囲の中。
        assert_eq!(
            Case::passing(None, app(""))
                .judge(Autonomy::AutoWithinScope)
                .decision,
            Decision::Auto
        );
        let supervised = parse(
            "format = \"kagiroi-package-v1\"\nname = \"counter\"\nversion = \"1\"\nkind = \"server\"\n\
             arch = \"aarch64\"\nruntime = \"linux\"\napply = \"live-swap\"\n\n[source]\ntype = \"local-dev\"\n\n\
             [[entry]]\npath = \"bin/counter.py\"\n\n[service]\nprotocol = \"kagiroi.service.v1\"\n\
             healthy_checkpoints = 2\ntrial_secs = 20\nprogress_secs = 20\n",
        );
        let judgment =
            Case::passing(Some(supervised.clone()), supervised).judge(Autonomy::AutoWithinScope);
        assert_eq!(judgment.decision, Decision::Auto, "{judgment:?}");
        // 本人が毎回確認に戻していれば確認待ち。
        let judgment = narrower.judge(Autonomy::ConfirmAlways);
        assert_eq!(judgment.decision, Decision::Confirm);
        assert_eq!(codes(&judgment), ["PKG_POLICY_CONFIRM_ALWAYS"]);
        assert_eq!(
            Autonomy::parse(" auto-within-scope\n"),
            Autonomy::AutoWithinScope
        );
        assert_eq!(Autonomy::parse("maybe"), Autonomy::ConfirmAlways);
        assert_eq!(Autonomy::of_file(None), Autonomy::AutoWithinScope);
        assert_eq!(
            Autonomy::of_file(Some("confirm-always")),
            Autonomy::ConfirmAlways
        );
    }

    /// 条件ごとに 1 件: その条件だけを欠いた変更は確認待ちになり、その条件の符号だけが付く。
    #[test]
    fn each_condition_when_missing_alone_makes_the_change_wait_with_its_code() {
        let mut cases: Vec<(&str, Case, &str)> = Vec::new();
        // 1. カーネルの外: kind = "kernel"、apply = "reboot"。
        let kernel = server("kernel", "reboot", "");
        cases.push((
            "1 kernel",
            Case::passing(Some(kernel.clone()), kernel),
            "PKG_POLICY_OUTSIDE_USER_LAYER",
        ));
        let kernel = server("kernel", "live-swap", "");
        cases.push((
            "1 kernel in place",
            Case::passing(Some(kernel.clone()), kernel),
            "PKG_POLICY_OUTSIDE_USER_LAYER",
        ));
        let reboot = server("server", "reboot", "");
        cases.push((
            "1 reboot",
            Case::passing(Some(reboot.clone()), reboot),
            "PKG_POLICY_OUTSIDE_USER_LAYER",
        ));
        // 2. 権限を広げない: 画面、ファイル、接続先、setuid、準備。新しいパッケージが権限を求める。
        for wider in [
            "[caps]\nfs = [\"work:ro\"]\ndisplay = true\n",
            "[caps]\nfs = [\"work:rw\"]\n",
            "[caps]\nfs = [\"work:ro\", \"home:ro\"]\n",
            "[caps]\nfs = [\"work:ro\"]\nnet = [\"api.example.com:443\"]\n",
            "[caps]\nfs = [\"work:ro\"]\nsetuid = [\"bin/hello\"]\n",
        ] {
            cases.push((
                "2 widened",
                Case::passing(Some(app("[caps]\nfs = [\"work:ro\"]\n")), app(wider)),
                "PKG_POLICY_CAPS_WIDENED",
            ));
        }
        cases.push((
            "2 new with caps",
            Case::passing(None, app("[caps]\nnet = [\"example.com:443\"]\n")),
            "PKG_POLICY_NEW_PACKAGE_WITH_CAPS",
        ));
        // 4. 関門: 無い、別のパッケージ、署名が通らない、ホストの検査・VM の比較の不合格。
        let mut case = same();
        case.gate = None;
        cases.push(("4 missing", case, "PKG_POLICY_GATE_MISSING"));
        let mut case = same();
        case.gate.as_mut().unwrap().package = Sha256Digest::of(b"other");
        cases.push(("4 other package", case, "PKG_POLICY_GATE_OTHER_PACKAGE"));
        let mut case = same();
        case.gate.as_mut().unwrap().signature_ok = false;
        cases.push(("4 unsigned", case, "PKG_POLICY_GATE_UNSIGNED"));
        let mut case = same();
        case.gate.as_mut().unwrap().host_checks_passed = false;
        cases.push(("4 host check", case, "PKG_POLICY_GATE_FAILED"));
        let mut case = same();
        case.gate.as_mut().unwrap().vm_compare_passed = false;
        cases.push(("4 vm compare", case, "PKG_POLICY_GATE_FAILED"));
        // 4. 比較の方法: ホストでプロセスを起動して比べたもの、方法の書いていない記録（古い要約）。
        let mut case = same();
        case.gate.as_mut().unwrap().compare_method = Some("host_process_start_compare".to_string());
        cases.push(("4 host process compare", case, "PKG_POLICY_COMPARE_NOT_VM"));
        let mut case = same();
        case.gate.as_mut().unwrap().compare_method = None;
        cases.push(("4 no compare method", case, "PKG_POLICY_COMPARE_NOT_VM"));
        // 4. 目的: 達成していない、確かめが無い（頼みに期待する見え方が無い・比べが動かなかった・欄の無い
        // 古い要約）。壊していない（vm_compare）は合格のまま。
        let mut case = same();
        case.gate.as_mut().unwrap().purpose = Some(GatePurpose::Fail);
        cases.push(("4 purpose failed", case, "PKG_POLICY_PURPOSE_FAILED"));
        for purpose in [
            Some(GatePurpose::Unchecked),
            Some(GatePurpose::NotRun),
            None,
        ] {
            let mut case = same();
            let gate = case.gate.as_mut().unwrap();
            gate.purpose = purpose;
            gate.expect = None;
            cases.push(("4 purpose missing", case, "PKG_POLICY_PURPOSE_MISSING"));
        }
        // 5. だめなら戻る: 監督の無い live-swap、前の世代を指さない世代。
        let swapped = server("server", "live-swap", "");
        cases.push((
            "5 no trial",
            Case::passing(Some(swapped.clone()), swapped),
            "PKG_POLICY_NO_TRIAL",
        ));
        let mut case = same();
        case.rollback = false;
        cases.push(("5 no rollback", case, "PKG_POLICY_NO_ROLLBACK"));
        // 5. 監督が試用で戻した版と同じもの。
        let mut case = same();
        case.rolled_back = Some(crate::rollback::RollbackRecord {
            profile: crate::generation::Profile::System,
            package: fake_id(&case.next),
            name: case.next.name.clone(),
            version: case.next.version.clone(),
            back_to: "0.9.0".to_string(),
            from_generation: 5,
            to_generation: Some(4),
            reason: "no_health_within_20.0s".to_string(),
            by: "kagiroi-live-swap".to_string(),
            session: "ab12cd34".to_string(),
            seq: 9,
            at_unix_ms: None,
            sequence: 7,
        });
        cases.push(("5 rolled back before", case, "PKG_POLICY_ROLLED_BACK"));
        // 6. 記録が残る: 要約がもとの記録の id を挙げていない。
        let mut case = same();
        case.gate.as_mut().unwrap().evidence.clear();
        cases.push(("6 no evidence", case, "PKG_POLICY_NO_EVIDENCE"));
        for (what, case, code) in &cases {
            let judgment = case.judge(Autonomy::AutoWithinScope);
            assert_eq!(judgment.decision, Decision::Confirm, "{what}: {judgment:?}");
            assert_eq!(codes(&judgment), [*code], "{what}");
        }
        // 3. 出どころと中身: 照合が通らなければ断る（確認待ちにもしない）。
        let mut case = same();
        case.verified = false;
        let judgment = case.judge(Autonomy::AutoWithinScope);
        assert_eq!(judgment.decision, Decision::Refuse);
        assert_eq!(codes(&judgment), ["PKG_POLICY_UNVERIFIED"]);
    }
}
