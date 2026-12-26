//! `kagiroi-panel guide`: how a program that may ask (`requests.rs`) makes a
//! panel, short enough for an AI to read before it starts.
//!
//! Someone tells an AI in their own words what they want to see. What it
//! then needs to know is here: how a definition is written, what can be
//! shown, how it hears what the person thinks of it, and what to do about a
//! refusal. Names, limits, states and refusals are those the shell itself
//! goes by, so the guide cannot promise something else.

extern crate alloc;

use alloc::string::String;
use core::fmt::{self, Write as _};

use super::custom::{
    ID_MAX, LABEL_MAX, NO_PROGRAM, NO_SUCH_SERIES, NO_SUCH_VALUE, NO_TOTAL, PER_SECOND,
    SHELL_CUSTOM_PANELS, SHELL_CUSTOM_VALUES, ShellSeriesSourceV1, ShellValueSourceV1, TITLE_MAX,
};
use super::describe::{EXAMPLES, VALUES, unit_gap};
use super::programs::{
    SHELL_PROGRAM_FUEL, SHELL_PROGRAM_MEMORY_MAX, SHELL_PROGRAM_MODULE_MAX, SHELL_PROGRAM_SAVED_MAX,
};
use super::requests::{
    DROPPED, NO_ROOM, ON_TRIAL, OTHERS_TRIAL, SHELL_ASKS_MAX, SHELL_TRY_DROPPED_MS,
    SHELL_TRY_EVERY_MS, TITLE_TAKEN, TOO_OFTEN,
};
use super::snapshot::{ShellProgramV1, ShellSnapshotV1};

/// How the panel a program showed last stands, as its answers name it.
pub(super) mod state {
    pub const NONE: &str = "none";
    pub const ON_TRIAL: &str = "on_trial";
    pub const FIX: &str = "fix";
    pub const KEPT: &str = "kept";
    pub const DROPPED: &str = "dropped";
    pub const CHANGED: &str = "changed_by_person";
}

const STATES: [(&str, &str); 5] = [
    (
        state::ON_TRIAL,
        "まだ決めていない（終了コード 75）。もう一度待つ",
    ),
    (
        state::FIX,
        "直してほしい。\"word\" がその人の一言（空のこともある）。そのとおりに直し、同じ id で 1 から",
    ),
    (state::KEPT, "残した。終わり"),
    (
        state::DROPPED,
        "捨てた。終わり。もう一度出すのは、人に頼まれたときだけ",
    ),
    (state::CHANGED, "人が自分の定義に替えた。終わり"),
];

/// The refusals whose words leave open what to do, and what that is.
const REFUSED: [(&str, &str); 10] = [
    (NO_SUCH_VALUE, "下の「値」にある名前に直す"),
    (NO_TOTAL, "/s を外すか、（/s 可）の値に替える"),
    (NO_SUCH_SERIES, "下の「履歴」にある名前に直す"),
    (
        NO_PROGRAM,
        "計算を使わないなら、out0 などを「値」の名前に替える",
    ),
    (TITLE_TAKEN, "題名を変える"),
    (ON_TRIAL, "その id で出し直す。別のパネルは、人が決めた後で"),
    (OTHERS_TRIAL, "少し待って、もう一度"),
    (DROPPED, "人に頼まれるまで出し直さない"),
    (TOO_OFTEN, "書いてある秒数だけ待つ"),
    (NO_ROOM, "値か chart を減らす"),
];

/// How to make a panel, with what the values read in `snap`.
pub fn shell_panel_guide(snap: &ShellSnapshotV1) -> String {
    let mut out = String::new();
    let _ = write_guide(snap, cfg!(feature = "shell-wasm-panels"), &mut out);
    out
}

fn write_guide(snap: &ShellSnapshotV1, programs: bool, out: &mut String) -> fmt::Result {
    out.push_str(
        "パネルの作り方\n\n\
         デスクトップの側列に、このシステムの値を出すパネルを試しに出せます。残すか捨てるかは、\n\
         画面の前の人が決めます。残す・捨てる・保存・ほかの設定の変更は頼めません。\n\n\
         進め方\n  \
         1. kagiroi-panel try <id> '<定義>'\n     \
         試しに出します。出せたら、約 2 秒後の表示を JSON で返すので、頼まれたとおりか確かめます。\n     \
         -- は、まだ測れていない値です。\n     \
         断られたら（終了コード 1）、理由が指す項目だけを直し、同じ id で出し直します。\n  \
         2. kagiroi-panel result --wait 100\n     \
         人が決めるまで、書いた秒数だけ待ちます。答えは JSON の \"state\" です。\n",
    );
    for (state, about) in STATES {
        writeln!(out, "       {state:<18}{about}")?;
    }
    write!(
        out,
        "\n定義（1 行で書く）\n  \
         <題名> | <項目> | <項目> ...\n  項目は次のどれかです。\n    \
         <ラベル>: <値>      {SHELL_CUSTOM_VALUES} つまで\n    \
         <ラベル>: <値>{PER_SECOND}    1 秒あたりの増え方。（{PER_SECOND} 可）の値だけ\n    \
         chart: <履歴>       点の柱。1 つまで\n    \
         tag: <値> <文言>    見出しの右端。1 つまで。文言は省ける\n  \
         題名は {TITLE_MAX} バイト（日本語なら {} 文字）まで、ラベルと文言は {LABEL_MAX} バイト（{} 文字）まで。| : # は使えません。\n  \
         id は英小文字で始まる {ID_MAX} 文字までで、英小文字・数字・_ が使えます。自作のパネルは全部で {SHELL_CUSTOM_PANELS} つまでです。\n  \
         例: kagiroi-panel try mem '{}'\n\n値（右は今の値）\n",
        TITLE_MAX / 3,
        LABEL_MAX / 3,
        EXAMPLES[0],
    )?;
    let values = ShellValueSourceV1::ALL.into_iter().zip(VALUES);
    for (source, (_, about)) in values.filter(|(source, _)| source.is_measured()) {
        let (now, unit) = source.read(snap, &ShellProgramV1::OFF);
        let rate = match source.total() {
            Some(_) => "（/s 可）",
            None => "",
        };
        writeln!(
            out,
            "  {:<18}{about}{rate}: {}{}{unit}",
            source.name(),
            now.as_str(),
            unit_gap(unit),
        )?;
    }
    out.push_str("履歴:");
    for series in ShellSeriesSourceV1::ALL {
        let name = series.name();
        if ShellValueSourceV1::from_name(name).is_some_and(|source| source.is_measured()) {
            write!(out, " {name}")?;
        }
    }
    out.push_str("\n\n計算\n");
    if programs {
        write!(
            out,
            "  値から計算した数も出せます。WebAssembly のファイルを --program <ファイル> で一緒に渡し、\n  \
             定義には program: <名前> と out0〜out7 を書きます。\n  \
             例: kagiroi-panel try load '{}' --program ratio.hex\n  \
             import は shell.value: (i32) -> i64 だけ、export は panel_value: (i32) -> i64 です。panel_value(n) が out<n> になります。\n  \
             shell.value に渡す番号と単位は、kagiroi-panel sources の input と input_unit です。\n  \
             {SHELL_PROGRAM_MODULE_MAX} バイトまで（保存できるのは {SHELL_PROGRAM_SAVED_MAX} バイトまで）、memory は {SHELL_PROGRAM_MEMORY_MAX} バイト、1 回に fuel {SHELL_PROGRAM_FUEL} までです。\n",
            EXAMPLES[1],
        )?;
    } else {
        out.push_str("  このデスクトップでは使えません（program: と out0〜out7）。\n");
    }
    out.push_str("\n断られたとき\n");
    for (why, todo) in REFUSED {
        let why = why.split('。').next().unwrap_or(why).trim();
        writeln!(out, "  「{why}」 → {todo}")?;
    }
    writeln!(
        out,
        "  ほかの理由は、その文のとおりに直します。\n  \
         終了コード: 0 できた、1 直せば通る、2 打ち方が違う、75 待てば通る、77 許されていない\n  \
         出し直しは {} 秒に 1 回、捨てられた後は {} 秒あけます。頼めるのは 1 回の実行で {SHELL_ASKS_MAX} 回までです（result は数えない）。",
        SHELL_TRY_EVERY_MS / 1000,
        SHELL_TRY_DROPPED_MS / 1000,
    )
}
