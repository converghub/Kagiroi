//! ファイルのどこに触れてよいか。説明書きの `[caps] fs`、`run --only`、`pkg run --allow` が同じ書き方
//! （`home:ro,tmp:rw`）を使い、起動するときにここで [`abi::withheld`] の語へ変える。
//!
//! 書いていない範囲は見ることもできない。システムのファイルは、何を書いても読めるだけで変えられない。
//! パッケージのプログラムには、ほかに専用の置き場（`/home/.apps/<名前>`、[`Limits::own`]）がある。
use crate::manifest::{FsCap, FsMode, FsScope};
use abi::withheld;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// どこにも触れないことを表す書き方。
pub const NOWHERE: &str = "none";

impl FsScope {
    /// 人の読む名前。
    pub fn said(self) -> &'static str {
        match self {
            Self::Home => "自分のファイル",
            Self::Work => "作業フォルダー",
            Self::Tmp => "一時ファイル",
        }
    }

    /// 触れさせないときに立てるビット（見ることもできない、変えられない）。
    const fn bits(self) -> (u32, u32) {
        match self {
            Self::Home => (withheld::HOME, withheld::HOME_WRITE),
            Self::Work => (withheld::WORK, withheld::WORK_WRITE),
            Self::Tmp => (withheld::TMP, withheld::TMP_WRITE),
        }
    }
}

impl FsMode {
    pub fn said(self) -> &'static str {
        match self {
            Self::Ro => "読むだけ",
            Self::Rw => "読み書き",
        }
    }
}

impl FsCap {
    /// `home:ro` の形から。
    pub fn parse(text: &str) -> Option<Self> {
        let (scope, mode) = text.split_once(':')?;
        Some(Self {
            scope: FsScope::parse(scope)?,
            mode: FsMode::parse(mode)?,
        })
    }
}

/// `home:ro,tmp:rw` か [`NOWHERE`] から。同じ範囲を 2 度書いたものは受けない。
pub fn parse(text: &str) -> Option<Vec<FsCap>> {
    let mut out: Vec<FsCap> = Vec::new();
    if text != NOWHERE {
        for part in text.split(',') {
            let cap = FsCap::parse(part)?;
            if out.iter().any(|seen| seen.scope == cap.scope) {
                return None;
            }
            out.push(cap);
        }
    }
    out.sort();
    Some(out)
}

/// [`parse`] が読む形。
pub fn text(fs: &[FsCap]) -> String {
    if fs.is_empty() {
        return NOWHERE.into();
    }
    let parts: Vec<String> = fs
        .iter()
        .map(|cap| format!("{}:{}", cap.scope.as_str(), cap.mode.as_str()))
        .collect();
    parts.join(",")
}

/// 人の読む形: 「自分のファイル（読むだけ）・一時ファイル（読み書き）」。
pub fn said(fs: &[FsCap]) -> String {
    if fs.is_empty() {
        return "どのファイルにも触れない".into();
    }
    let parts: Vec<String> = fs
        .iter()
        .map(|cap| format!("{}（{}）", cap.scope.said(), cap.mode.said()))
        .collect();
    parts.join("・")
}

/// `fs` に `more` を足したもの。
pub fn with(fs: &[FsCap], more: &[FsCap]) -> Vec<FsCap> {
    let mut out: Vec<FsCap> = fs.to_vec();
    for cap in more {
        match out.iter_mut().find(|have| have.scope == cap.scope) {
            Some(have) => have.mode = have.mode.max(cap.mode),
            None => out.push(*cap),
        }
    }
    out.sort();
    out
}

/// 起動するプログラムが触れてよいもの。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Limits {
    pub fs: Vec<FsCap>,
    /// 専用の置き場の名前（パッケージの名前）。そのプログラムの `HOME` になる。`memo@1.0` のように
    /// 版も書くと、起動役は版が変わるたびに中身の控えを取る。`memo@1.0<` なら、その版が前に
    /// 使っていたときの中身で始める。
    pub own: Option<String>,
}

impl Limits {
    /// 人の読む形: 「専用の置き場・一時ファイル（読み書き）」。
    pub fn said(&self) -> String {
        match &self.own {
            None => said(&self.fs),
            Some(_) if self.fs.is_empty() => "専用の置き場だけ".into(),
            Some(_) => format!("専用の置き場・{}", said(&self.fs)),
        }
    }

    /// 起動役（`run_job_wrapper.py`）へ渡す形: 手放すビットと、専用の置き場の名前。置き場がどれかは
    /// ディスクの上の番号で決まるので、[`withheld::OWN`] は起動役が置き場を用意してから足す。
    pub fn for_runner(&self) -> String {
        let bits = withheld(&self.fs);
        match &self.own {
            None => format!("{bits}"),
            Some(name) => format!("{}/{name}", bits & !withheld::OWN),
        }
    }
}

/// `fs` だけに触れてよいプログラムが起動の前に手放すもの。専用の置き場は無い。
fn withheld(fs: &[FsCap]) -> u32 {
    let mut word = withheld::SYSTEM_WRITE | withheld::OWN;
    for scope in [FsScope::Home, FsScope::Work, FsScope::Tmp] {
        let (all, write) = scope.bits();
        word |= match fs.iter().find(|cap| cap.scope == scope) {
            None => all | write,
            Some(cap) if cap.mode == FsMode::Ro => write,
            Some(_) => 0,
        };
    }
    word
}

#[cfg(test)]
mod tests {
    use super::*;
    use abi::withheld::Place;

    #[test]
    fn a_program_reaches_what_was_written_and_nothing_else() {
        let fs = parse("tmp:rw,home:ro").unwrap();
        assert_eq!(text(&fs), "home:ro,tmp:rw");
        assert_eq!(
            said(&fs),
            "自分のファイル（読むだけ）・一時ファイル（読み書き）"
        );
        let word = withheld(&fs);
        assert_eq!(Place::Home.admits(word, false), Ok(()));
        assert!(Place::Home.admits(word, true).is_err());
        assert_eq!(Place::Tmp.admits(word, true), Ok(()));
        assert!(Place::Work.admits(word, false).is_err());
        assert_eq!(Place::System.admits(word, false), Ok(()));
        assert!(Place::System.admits(word, true).is_err());
        assert_eq!(withheld(&[]), withheld::ALL);
        assert_eq!(withheld::own_of(word), None);
        assert_eq!(parse(NOWHERE), Some(Vec::new()));
        assert_eq!(text(&[]), NOWHERE);
    }

    #[test]
    fn only_known_places_are_read_each_once() {
        for text in [
            "",
            "home",
            "home:",
            "home:wr",
            "etc:ro",
            "home:ro,home:rw",
            "home:ro,",
            "home:ro tmp:rw",
        ] {
            assert_eq!(parse(text), None, "{text}");
        }
    }
}
