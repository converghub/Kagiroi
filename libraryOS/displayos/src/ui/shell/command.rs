//! The Dawn composition command shared by the guest console and direct Wasm.
use super::ShellConfigV1;
use super::ShellMarkV1;
use super::alloc;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use heapless::String as HString;

pub trait CompositionIo {
    fn write(&mut self, text: &str);
    fn decimal(&mut self, value: u32) {
        self.write(&value.to_string());
    }
    /// Says which shown panels the change from `before` to `after` left
    /// without room in the column (`shell_newly_unplaced_panels`).
    fn unplaced(&mut self, before: &ShellConfigV1, after: &ShellConfigV1);
    fn refresh(&mut self);
    fn save(&mut self, config: &ShellConfigV1) -> &'static str;
    /// Commands that act on the running compositor rather than saved settings.
    fn screen_command(&mut self, _sub: &str, _a: Option<&str>, _b: Option<&str>) -> bool {
        false
    }
    fn load(&mut self) -> Result<Vec<u8>, ()>;
    /// Whether that file holds a program a panel can run; why not, when it
    /// does not.
    fn program(&self, _file: &str) -> Result<(), alloc::string::String> {
        Ok(())
    }
    /// The sample the panels show.
    fn snapshot(&self) -> super::ShellSnapshotV1 {
        super::ShellSnapshotV1::EMPTY
    }
    /// Tells the program whose panel is on trial what to make better: what is
    /// said of that, or why it was not told.
    fn fix(&mut self, _config: &ShellConfigV1, _word: &str) -> Result<String, String> {
        Err("プログラムが試しに出したパネルはありません".into())
    }
    /// The clock of `ShellSnapshotV1::uptime_ms`: when a change is recorded.
    fn now_ms(&self) -> u64 {
        0
    }
    /// The command ended without doing what was asked: it was used the
    /// wrong way (`misused`) or could not. The guest console gives the
    /// line its exit status from this.
    fn refused(&mut self, _misused: bool) {}
    /// `shell: <what>`, the shape of every error of the shell.
    fn fail(&mut self, what: &str) {
        self.write("shell: ");
        self.write(what);
        self.write("\n");
        self.refused(false);
    }
    /// What was wrong with the command, and how it is used.
    fn misuse(&mut self, what: &str) {
        self.write("shell: ");
        self.write(what);
        self.write("\n");
        let mut forms = SHELL_COMMAND_FORMS.lines();
        self.write("使い方: shell ");
        self.write(forms.next().unwrap_or(""));
        self.write("\n");
        for form in forms {
            self.write("        ");
            self.write(form);
            self.write("\n");
        }
        self.refused(true);
    }
}

/// A command word as lower-case ASCII, or `None` when it is too long or not
/// ASCII.
pub(crate) fn shell_word<'a>(tok: &[char], buf: &'a mut [u8]) -> Option<&'a str> {
    if tok.len() > buf.len() {
        return None;
    }
    for (slot, ch) in buf.iter_mut().zip(tok) {
        if !ch.is_ascii() {
            return None;
        }
        *slot = (*ch as u8).to_ascii_lowercase();
    }
    core::str::from_utf8(&buf[..tok.len()]).ok()
}

/// The legacy console theme command when the Dawn desktop owns the colors.
pub fn console_theme_alias(name: &[char]) -> Option<&'static str> {
    match shell_word(name, &mut [0; 24])? {
        "dark" => Some("midnight"),
        "light" => Some("paper"),
        "modern" => Some("graphite"),
        _ => None,
    }
}

/// What a `shell` line used the wrong way is told first.
const MISUSED: &str = "書き方が違います";

/// How `shell` is used: what stands behind its name, one form a line.
pub(crate) const SHELL_COMMAND_FORMS: &str = "[show]
shell frame <auto|desk|bench>   （ホームとドックか、端末とパネルか。auto ならディスクがあるときホーム）
shell side <left|right|hidden>
shell light <dawn|aurora|ember|off|custom>
shell light <low|outer|high|accent> <color>   （自分で決める光）
shell theme [<midnight|graphite|paper|contrast>]
shell theme <token> <value>   （語は shell themes が並べる）
shell theme font <cantarell|inter|mono>, shell theme font_scale <85..120>
shell motion <on|off>
shell mark <horizon|shimmer|rise>   （上のバーの印）
shell keyboard <us|jis>   （キーに書かれた配列）
shell edit <on|off>
shell tool <light|side|edit|motion|theme|palette> <on|off>   （上のバーのボタン）
shell palette   （コマンドパレット。Ctrl+P でも開く）
shell app <id> <title> | <command...>   （パレットの起動項目）
shell app <id> remove
shell fps   （出したフレームと、最後の動きの速さ）
shell boot   （測った時間で起動をもう一度見せる）
shell view <terminal|windows|system|processes|settings|parts|city>   （city は記憶を編む街。左の列の立方体か F4 で往復。アプリを使っている間は立方体）
shell rail <on|off>
shell clock <utc|jst|+HH:MM|-HH:MM>   （デスクトップの時計。棚のアプリとシェルも、次に開くと合う）
shell prompt   （端末のプロンプトの中身）
shell prompt name <text|off>, shell prompt arrow <text|off>
shell prompt <status|time> <on|off>, shell prompt reset
shell history [on|off|clear]   （入力の履歴。off なら次の起動に残さない）
shell undo | redo | changes   （構成だけ。窓・ペイン・ファイルは戻らない）
shell panel <name> <on|off|up|down>
shell custom <id> <Title> | <Label>: <source> | chart: <series> | tag: <source> <text>
                  （| program: <file> で out0 .. out7 を読む。page_faults/s は 1 秒あたりの増え方）
shell custom try <id> <Title> | ...   （試しに出す。今あるパネルは残り、保存にも入らない）
shell custom <keep|drop>   （試しているパネルを残す・捨てる。run --panels のプログラムが出したものも）
shell custom fix [<一言>]   （そのプログラムに、直してほしいことを伝える）
shell custom <id> back   （その前に動いていた版に、計算ごと戻す）
shell custom <id> remove
shell sources [--json]   （読める値。--json は書き方と制限、今のパネルも。プログラムが読む形）
shell save | load | reset | reload
パネルの名前: start-here key-list windows services frame counters leases startup、自作パネルの id";

/// The groups the words of `shell` stand in: those of the settings view.
pub const SHELL_WORD_GROUPS: [&str; 7] = [
    "見た目",
    "光と動き",
    "端末",
    "配置",
    "パネル",
    "入力と時計",
    "保存",
];

/// Every word that can stand behind `shell`, the group it stands in
/// (`SHELL_WORD_GROUPS`) and what it does, in the order they are listed.
#[rustfmt::skip]
pub const SHELL_WORDS: [(&str, usize, &str); 30] = [
    ("theme", 0, "テーマ、色の値、書体と文字の大きさ"),
    ("themes", 0, "テーマと、色の語と値を並べる"),
    ("light", 1, "画面の下から差す光"),
    ("motion", 1, "動きを入・切"),
    ("mark", 1, "上のバーの印"),
    ("fps", 1, "出したフレームと、最後の動きの速さ"),
    ("boot", 1, "測った時間で起動をもう一度見せる"),
    ("prompt", 2, "プロンプトの名前・矢印・結果・時間"),
    ("history", 2, "入力の履歴を残す・残さない・消す"),
    ("frame", 3, "ホームとドックか、端末とパネルか"),
    ("side", 3, "側列の置き場所"),
    ("rail", 3, "レールを入・切"),
    ("tool", 3, "上のバーのボタン"),
    ("view", 3, "作業域に出すもの"),
    ("edit", 3, "パネルの編集を入・切"),
    ("palette", 3, "コマンドパレットを開く"),
    ("app", 3, "パレットの起動項目を足す・外す"),
    ("panel", 4, "側列のパネルを出す・しまう・動かす"),
    ("custom", 4, "自作パネルを足す・試す・外す"),
    ("sources", 4, "自作パネルが読める値"),
    ("keyboard", 5, "キーに書かれた配列"),
    ("clock", 5, "デスクトップの時計"),
    ("show", 6, "今の構成を出す"),
    ("save", 6, "構成を保存する（shell.json）"),
    ("load", 6, "保存した構成を読む"),
    ("reload", 6, "計算プログラムを読み直し、今の構成をもう一度効かせる"),
    ("reset", 6, "初めの構成に戻す"),
    ("undo", 6, "構成の変更を取り消す"),
    ("redo", 6, "取り消した変更をやり直す"),
    ("changes", 6, "構成の変更の記録"),
];

/// What a word behind `shell` does; empty for a word it does not take.
pub fn shell_word_about(word: &str) -> &'static str {
    SHELL_WORDS
        .iter()
        .find(|(name, _, _)| *name == word)
        .map_or("", |(_, _, about)| about)
}

/// The words of `shell` by group, each with what it does: what `shell`
/// alone and `help shell` show.
pub fn shell_overview() -> alloc::string::String {
    let mut out = alloc::string::String::new();
    let width = SHELL_WORDS
        .iter()
        .map(|(word, _, _)| word.len())
        .max()
        .unwrap_or(0);
    for (group, title) in SHELL_WORD_GROUPS.iter().enumerate() {
        out.push_str(title);
        out.push('\n');
        for (word, _, about) in SHELL_WORDS.iter().filter(|(_, g, _)| *g == group) {
            out.push_str("  ");
            out.push_str(word);
            for _ in word.len()..width + 2 {
                out.push(' ');
            }
            out.push_str(about);
            out.push('\n');
        }
    }
    out.push_str("shell <語> で変えます。書き方は help shell、今の構成は shell show。\n");
    out
}

/// Reads `id` and the definition from the words from `from` on, in any
/// script. Why not, when there is none, it cannot be read, or its program
/// cannot run.
fn typed_panel(
    io: &impl CompositionIo,
    id: &str,
    tokens: &[&[char]],
    from: usize,
) -> Result<super::ShellCustomPanelV1, alloc::string::String> {
    let definition = shell_text_of_line(tokens, from).unwrap_or_default();
    let panel = super::parse_shell_custom_panel(id, &definition)
        .map_err(|reason| alloc::format!("定義を受け付けません: {reason}"))?;
    if !panel.program.is_empty() {
        io.program(panel.program.as_str())?;
    }
    Ok(panel)
}

/// The definition of a panel as its line in the composition's text.
fn panel_line(panel: &super::ShellCustomPanelV1) -> alloc::string::String {
    let mut out = alloc::format!("custom.{} = ", panel.id.as_str());
    let _ = super::write_shell_custom_panel(panel, &mut out);
    out
}

/// `shell custom try|keep|drop` and `shell custom <id> back`: the
/// composition after it and what is said about it, or why it cannot be.
/// `None` for any other line.
fn trial_command(
    io: &mut impl CompositionIo,
    current: &ShellConfigV1,
    tokens: &[&[char]],
    (word, next): (&str, Option<&str>),
) -> Option<Result<(ShellConfigV1, alloc::string::String), alloc::string::String>> {
    use alloc::format;
    const NO_TRIAL: &str = "試しているパネルはありません";
    let tried = || current.tried().map_or("", |panel| panel.id.as_str());
    let ours = |id| current.custom.iter().any(|panel| panel.id.as_str() == id);
    let told = shell_text_of_line(tokens, 3).unwrap_or_default();
    Some(match (word, next, tokens.len()) {
        ("try", Some(id), 5..) => typed_panel(io, id, tokens, 4).and_then(|panel| {
            let shown = current.with_trial(panel)?;
            let said = format!(
                "{}\n{id} を試しています。保存には入りません。\n\
                 残すなら shell custom keep、捨てるなら shell custom drop\
                 （パネルのボタンか Ctrl+P からも）。\n",
                panel_line(&panel)
            );
            Ok((shown, said))
        }),
        ("keep", None, 3) if current.keeps_unseen(&current.with_trial_ended(true), io.now_ms()) => {
            Err(super::SHELL_TRIAL_UNSEEN.into())
        }
        ("keep", None, 3) => current
            .with_trial_kept()
            .ok_or(NO_TRIAL.into())
            .map(|kept| {
                let said = format!(
                    "{} を残しました。次の起動でも使うなら shell save。\n",
                    tried()
                );
                (kept, said)
            }),
        // A definition has its `|`: that is a panel whose id is `fix`.
        ("fix", ..) if !ours("fix") && !told.contains('|') => {
            io.fix(current, &told).map(|said| (*current, said + "\n"))
        }
        ("drop", None, 3) if current.trial.is_none() => Err(NO_TRIAL.into()),
        ("drop", None, 3) => Ok((
            current.settled(),
            format!("{} を捨てて、試す前の表示に戻しました。\n", tried()),
        )),
        (id, Some("back"), 4) => {
            let Some(now) = current.custom.iter().find(|p| p.id.as_str() == id) else {
                return Some(Err("その id の自作パネルはありません".into()));
            };
            super::shell_custom_before(now)
                .and_then(|before| Some((current.with_custom_back(before)?, before)))
                .map(|(back, before)| {
                    let mut line = panel_line(&before);
                    if !before.program.is_empty() {
                        let file = before.program.as_str();
                        line += "\n計算もそのときのものです。";
                        line += file;
                        line += " の中身は変えていません。";
                    }
                    let said = if current.is_tried(id) && back.trial.is_none() {
                        format!("{line}\n{id} を捨てて、試す前の表示に戻しました。\n")
                    } else {
                        format!("{line}\n{id} を、その前に動いていた版に戻しました。\n")
                    };
                    (back, said)
                })
                .ok_or("その前に動いていた版がありません".into())
        }
        // The panel being tried is settled before anything else is done to
        // it: neither it nor what it stands in for is lost by the way.
        (id, _, 4..) if current.is_tried(id) => Err(format!(
            "{id} は試している最中です。先に shell custom keep か drop で決めてください"
        )),
        _ => return None,
    })
}

/// The words of a command from `from` on, joined by single spaces, as the
/// user typed them. `None` when they are not ASCII or do not fit.
fn shell_rest_of_line(tokens: &[&[char]], from: usize) -> Option<HString<192>> {
    let mut out = HString::<192>::new();
    for (i, tok) in tokens.iter().enumerate().skip(from) {
        if i > from {
            out.push(' ').ok()?;
        }
        for ch in tok.iter() {
            if !ch.is_ascii() {
                return None;
            }
            out.push(*ch).ok()?;
        }
    }
    Some(out)
}

/// The words of a command from `from` on, joined by single spaces, as the
/// user typed them in any script. `None` when there are none.
fn shell_text_of_line(tokens: &[&[char]], from: usize) -> Option<alloc::string::String> {
    let words = tokens.get(from..).filter(|words| !words.is_empty())?;
    let mut out = alloc::string::String::new();
    for (i, word) in words.iter().enumerate() {
        if i > 0 {
            out.push(' ');
        }
        out.extend(word.iter());
    }
    Some(out)
}

/// `shell prompt name|arrow <text|off>`: the prompt with that part changed,
/// or why it cannot be.
fn prompt_part(
    current: &super::ShellConfigV1,
    part: &str,
    tokens: &[&[char]],
) -> Result<super::ShellConfigV1, &'static str> {
    let text = shell_text_of_line(tokens, 3).ok_or("文字か off を続けてください")?;
    let text = if text.eq_ignore_ascii_case("off") {
        ""
    } else {
        text.as_str()
    };
    let mut prompt = current.prompt;
    if part == "name" {
        prompt.name = super::ShellPromptTextV1::new(text)
            .ok_or("プロンプトの名前は 32 バイトまでで、# と制御文字は使えません")?;
    } else {
        prompt.arrow = super::ShellPromptTextV1::new(text)
            .ok_or("プロンプトの矢印は 8 バイトまでで、# と制御文字は使えません")?;
    }
    current
        .with_prompt(prompt)
        .ok_or("プロンプトには名前か矢印のどちらかが要ります")
}

/// How long ago `at_ms` is, in words for a list: "12 秒前".
fn write_age(io: &mut impl CompositionIo, now_ms: u64, at_ms: u64) {
    io.decimal((now_ms.saturating_sub(at_ms) / 1000).min(u64::from(u32::MAX)) as u32);
    io.write(" 秒前");
}

/// `shell changes`: the last changes of the composition, oldest first, and
/// what can be taken back.
fn write_changes(io: &mut impl CompositionIo) {
    let now = io.now_ms();
    let (rows, undo, redo) = super::with_shell_changes(|changes| {
        let label = |label: Option<&str>| label.map(alloc::string::String::from);
        (
            changes.rows().to_vec(),
            label(changes.undo_label()),
            label(changes.redo_label()),
        )
    });
    if rows.is_empty() {
        io.write("起動してから構成は変わっていません。\n");
        return;
    }
    for row in &rows {
        io.decimal(row.seq);
        io.write("  ");
        write_age(io, now, row.at_ms);
        io.write("  ");
        io.write(row.source.name());
        io.write(": ");
        io.write(row.what());
        io.write("\n");
    }
    for (verb, label) in [("undo", undo), ("redo", redo)] {
        if let Some(label) = label {
            io.write("shell ");
            io.write(verb);
            io.write(" で変わるもの: ");
            io.write(&label);
            io.write("\n");
        }
    }
    io.write("一覧はこの起動の間だけ、構成のことだけを残します。\n");
}

/// `shell undo` and `shell redo`.
fn step_composition(io: &mut impl CompositionIo, undo: bool) {
    let now = io.now_ms();
    match super::step_shell_config(undo, now) {
        Ok(step) => {
            io.refresh();
            io.write(if undo {
                "取り消しました: "
            } else {
                "やり直しました: "
            });
            io.write(step.what());
            io.write("\n窓・ペイン・ファイルと、もう実行したコマンドはそのままです。\n");
            io.unplaced(&step.before, &step.after);
        }
        Err(refused) => io.fail(refused.text(undo)),
    }
}

/// `shell ...`: shows or changes the composition of the product surface.
pub fn shell_composition_command(
    io: &mut impl CompositionIo,
    token_buf: &[&[char]],
    token_count: usize,
) {
    use super::{
        ShellConfigV1, ShellLightPartV1, ShellLightV1, ShellSeriesSourceV1, ShellSideV1,
        ShellThemePresetV1, ShellThemeTokenV1, ShellValueSourceV1,
    };
    let (mut b1, mut b2, mut b3) = ([0u8; 24], [0u8; 24], [0u8; 64]);
    let tokens = &token_buf[..token_count.min(token_buf.len())];
    let sub = tokens.get(1).and_then(|tok| shell_word(tok, &mut b1));
    let a = tokens.get(2).and_then(|tok| shell_word(tok, &mut b2));
    let limit = if (sub, a) == (Some("tune"), Some("self-improve")) {
        64
    } else {
        24
    };
    let b = tokens
        .get(3)
        .and_then(|tok| shell_word(tok, &mut b3[..limit]));
    // A prompt's name and arrow are text in any script, read from the
    // tokens themselves.
    let typed_text = sub == Some("prompt") && matches!(a, Some("name" | "arrow"));
    if sub != Some("custom")
        && sub != Some("app")
        && !typed_text
        && (tokens.len() > 4
            || tokens.len() > 1 && sub.is_none()
            || tokens.len() > 2 && a.is_none()
            || tokens.len() > 3 && b.is_none())
    {
        io.misuse(MISUSED);
        return;
    }
    if let Some(word) = sub
        && io.screen_command(word, a, b)
    {
        return;
    }
    let current = super::shell_config();
    let text = |config: &ShellConfigV1| {
        let mut out = alloc::string::String::new();
        let _ = super::write_shell_config(config, &mut out);
        out
    };
    let mut loaded = false;
    // What is said instead of the composition, when that is not the answer.
    let mut said = None;
    let trial = a
        .filter(|_| sub == Some("custom"))
        .and_then(|word| trial_command(io, &current, tokens, (word, b)));
    let next = match (sub, a, b) {
        // The words alone, by group: what can be changed and how.
        (None, None, None) => {
            io.write(shell_overview().as_str());
            return;
        }
        (Some("show"), None, None) => {
            io.write(text(&current).as_str());
            if let Some(panel) = current.tried() {
                io.write("# 試しているパネル（");
                if let Some(by) = current.trial.and_then(|trial| trial.by()) {
                    io.write(by.name.as_str());
                    io.write(" が頼んだもの。");
                }
                io.write("保存には入らない）\n# ");
                io.write(&panel_line(panel));
                io.write("\n");
            }
            return;
        }
        (Some("sources"), Some("--json"), None) => {
            io.write(&super::describe::shell_sources_json(
                &current,
                &io.snapshot(),
            ));
            return;
        }
        (Some("sources"), None, None) => {
            // The number is the id a panel program reads the value by.
            io.write("値:");
            for (id, source) in ShellValueSourceV1::ALL.into_iter().enumerate() {
                io.write(" ");
                io.write(source.name());
                io.write("=");
                io.decimal(id as u32);
            }
            io.write("\n1 秒あたりの増え方:");
            for source in ShellValueSourceV1::TOTALS {
                io.write(" ");
                io.write(source.name());
                io.write(super::custom::PER_SECOND);
            }
            io.write("\nプログラムの出力: out0 .. out7");
            io.write("\nグラフ:");
            for source in ShellSeriesSourceV1::ALL {
                io.write(" ");
                io.write(source.name());
            }
            io.write("\n");
            return;
        }
        (Some("undo"), None, None) => {
            step_composition(io, true);
            return;
        }
        (Some("redo"), None, None) => {
            step_composition(io, false);
            return;
        }
        (Some("changes"), None, None) => {
            write_changes(io);
            return;
        }
        (Some("clock"), Some(offset), None) => {
            let moved = super::parse_shell_utc_offset(offset)
                .and_then(|minutes| current.with_utc_offset(minutes));
            if moved.is_none() {
                io.fail("時計は utc、jst、または 15 分刻みの +HH:MM か -HH:MM（-12:00 から +14:00）です");
                return;
            }
            moved
        }
        (Some("prompt"), None, None) => {
            let mut out = alloc::string::String::new();
            let _ = super::config::write_shell_prompt(&current.prompt, true, &mut out);
            io.write(out.as_str());
            return;
        }
        (Some("prompt"), Some(part @ ("name" | "arrow")), _) => {
            match prompt_part(&current, part, tokens) {
                Ok(next) => Some(next),
                Err(why) => {
                    io.fail(why);
                    return;
                }
            }
        }
        (Some("prompt"), Some(part @ ("status" | "time")), Some(state @ ("on" | "off")))
            if tokens.len() == 4 =>
        {
            let mut prompt = current.prompt;
            if part == "status" {
                prompt.status = state == "on";
            } else {
                prompt.time = state == "on";
            }
            current.with_prompt(prompt)
        }
        (Some("prompt"), Some("reset"), None) => current.with_prompt(super::ShellPromptV1::DEFAULT),
        // The screen's own console says how many lines it keeps and clears
        // them (`screen_command`); here only whether they are kept.
        (Some("history"), None, None) => {
            io.write(if current.history {
                "history = on（入力の履歴を次の起動にも残します）\n"
            } else {
                "history = off（入力の履歴はこの起動の間だけです）\n"
            });
            return;
        }
        (Some("history"), Some("clear"), None) => {
            io.fail("ここには消す履歴がありません");
            return;
        }
        (Some("history"), Some(state @ ("on" | "off")), None) => {
            Some(current.with_history(state == "on"))
        }
        (Some("rail"), Some("on"), None) => Some(current.with_rail(true)),
        (Some("rail"), Some("off"), None) => Some(current.with_rail(false)),
        (Some("tool"), Some(name), Some(state @ ("on" | "off"))) => {
            let Some(tool) = super::ShellToolV1::from_name(name) else {
                io.fail("ボタンは light、side、edit、motion、theme、palette です");
                return;
            };
            let changed = current.with_tool(tool, state == "on");
            if changed.is_none() {
                io.fail("上のバーのボタンは 6 つまでです");
                return;
            }
            changed
        }
        (Some("frame"), Some(name), None) => {
            super::ShellFrameV1::from_name(name).map(|frame| current.with_frame(frame))
        }
        (Some("side"), Some(name), None) => {
            ShellSideV1::from_name(name).map(|side| current.with_side(side))
        }
        (Some("light"), Some(name), None) => {
            ShellLightV1::from_name(name).map(|light| current.with_light(light))
        }
        (Some("light"), Some(part), Some(color)) => {
            let Some(part) = ShellLightPartV1::from_name(part) else {
                io.fail("光の部分は low、outer、high、accent です");
                return;
            };
            let Some(color) = super::parse_shell_color(color) else {
                io.fail("色は 16 進の 6 桁です");
                return;
            };
            Some(current.with_light_part(part, color))
        }
        (Some("themes"), None, None) => {
            use core::fmt::Write as _;
            let mut out = alloc::string::String::new();
            out.push_str("テーマ:");
            for preset in ShellThemePresetV1::ALL {
                let _ = write!(out, " {}", preset.name());
            }
            out.push_str("\n語（shell.conf では theme.<語>）:\n");
            for token in ShellThemeTokenV1::ALL {
                let _ = writeln!(out, "  {} = {}", token.name(), token.get(&current.theme));
            }
            io.write(out.as_str());
            return;
        }
        (Some("theme"), None, None) => {
            use core::fmt::Write as _;
            let mut out = alloc::string::String::new();
            let _ = writeln!(out, "theme = {}", current.theme.preset.name());
            for (token, value) in current.theme.overrides() {
                let _ = writeln!(out, "theme.{} = {value}", token.name());
            }
            io.write(out.as_str());
            return;
        }
        (Some("theme"), Some(name), None) => {
            ShellThemePresetV1::from_name(name).map(|preset| current.with_theme(preset))
        }
        (Some("theme"), Some(name), Some(value)) => {
            let Some(token) = ShellThemeTokenV1::from_name(name) else {
                io.fail("その語はテーマにありません。shell themes が並べます");
                return;
            };
            let Some(value) = token.parse(value) else {
                io.fail(token.expects());
                return;
            };
            current.with_theme_token(token, value)
        }
        (Some("motion"), Some("on"), None) => Some(current.with_motion(true)),
        (Some("motion"), Some("off"), None) => Some(current.with_motion(false)),
        (Some("mark"), Some(name), None) => {
            let Some(mark) = ShellMarkV1::from_name(name) else {
                io.fail("印は horizon、shimmer、rise です");
                return;
            };
            Some(current.with_mark(mark))
        }
        (Some("keyboard"), Some(name), None) => {
            let Some(keyboard) = super::ShellKeyboardV1::from_name(name) else {
                io.fail("配列は us か jis です");
                return;
            };
            Some(current.with_keyboard(keyboard))
        }
        (Some("panel"), Some(name), Some(change)) => {
            current.panel_by_name(name).and_then(|kind| match change {
                "on" => Some(current.with_panel_enabled(kind, true)),
                "off" => Some(current.with_panel_enabled(kind, false)),
                "up" => Some(current.with_panel_moved(kind, -1)),
                "down" => Some(current.with_panel_moved(kind, 1)),
                _ => None,
            })
        }
        (Some("custom"), Some(_), _) if trial.is_some() => match trial {
            Some(Ok((next, words))) => {
                said = Some(words);
                Some(next)
            }
            Some(Err(why)) => {
                io.fail(&why);
                return;
            }
            None => None,
        },
        (Some("custom"), Some(id), Some("remove")) if tokens.len() == 4 => {
            let removed = current.without_custom(id);
            if removed.is_none() {
                io.fail("その id の自作パネルはありません");
                return;
            }
            removed
        }
        (Some("custom"), Some(id), _) if tokens.len() >= 4 && id != "try" => {
            match typed_panel(io, id, tokens, 3) {
                Ok(panel) => {
                    let defined = current.with_custom(panel);
                    if defined.is_none() {
                        io.fail("その id は組み込みのパネルか、自作パネル 3 つが埋まっています");
                        return;
                    }
                    defined
                }
                Err(why) => {
                    io.fail(&why);
                    return;
                }
            }
        }
        (Some("app"), Some(id), Some("remove")) if tokens.len() == 4 => {
            let removed = current.without_app(id);
            if removed.is_none() {
                io.fail("その id の起動項目はありません");
                return;
            }
            removed
        }
        (Some("app"), Some(id), _) if tokens.len() >= 4 => {
            let Some(definition) = shell_rest_of_line(tokens, 3) else {
                io.fail("定義が長すぎるか、ASCII でない文字があります");
                return;
            };
            match super::parse_shell_app(id, definition.as_str()) {
                Ok(app) => {
                    let defined = current.with_app(app);
                    if defined.is_none() {
                        io.fail("起動項目 8 つが埋まっています");
                        return;
                    }
                    defined
                }
                Err(reason) => {
                    io.fail(&alloc::format!("定義を受け付けません: {reason}"));
                    return;
                }
            }
        }
        (Some("reset"), None, None) => Some(ShellConfigV1::DEFAULT),
        // Puts the composition into effect again, with the panel programs
        // as their files hold them now. One whose file is not a program any
        // more goes on with what it computes.
        (Some("reload"), None, None) => {
            let mut next = current;
            let mut told = alloc::string::String::new();
            let programs = next.custom.iter_mut().filter(|p| !p.program.is_empty());
            for panel in programs {
                told += "# ";
                told += panel.id.as_str();
                match io.program(panel.program.as_str()) {
                    Ok(()) => {
                        panel.code = super::ShellCodeV1::NONE;
                        told += " の計算プログラムを読み直しました\n";
                    }
                    Err(why) => {
                        told += " は今の計算のままです: ";
                        told += &why;
                        told += "\n";
                    }
                }
            }
            said = (!told.is_empty()).then(|| text(&next) + &told);
            Some(next)
        }
        (Some("save"), None, None) => {
            let report = io.save(&current);
            io.write(report);
            if let Some(panel) = current.tried() {
                io.write(panel.id.as_str());
                io.write(" は試している最中なので、保存に入れていません。\n");
            }
            return;
        }
        (Some("load"), None, None) => {
            let Ok(bytes) = io.load() else {
                io.fail("保存した構成がありません");
                return;
            };
            match core::str::from_utf8(bytes.as_slice())
                .ok()
                .map(super::parse_shell_settings)
            {
                Some(Ok(config)) => {
                    loaded = true;
                    Some(config)
                }
                Some(Err(error)) => {
                    io.fail(&alloc::format!(
                        "保存した構成を受け付けません（{} 行目: {}）",
                        error.line,
                        error.reason
                    ));
                    return;
                }
                None => {
                    io.fail("保存した構成が文字ではありません");
                    return;
                }
            }
        }
        _ => None,
    };
    let Some(next) = next else {
        io.misuse(MISUSED);
        return;
    };
    let typed = super::ShellChangeSourceV1::Typed;
    let taken = if loaded {
        super::load_shell_config(next, typed, io.now_ms())
    } else {
        super::apply_shell_config(next, typed, io.now_ms())
    };
    if !taken {
        io.fail("構成を受け付けません");
        return;
    }
    io.refresh();
    let ended = said.is_none() && next.trial.is_none();
    io.write(said.unwrap_or_else(|| text(&next)).as_str());
    if let Some(panel) = current.tried().filter(|_| ended) {
        io.write("試していた ");
        io.write(panel.id.as_str());
        io.write(" は外れました。shell undo で戻せます。\n");
    }
    if sub == Some("reset") && next != current {
        io.write("初めの構成に戻しました。shell undo で取り消せます。\n");
    }
    io.unplaced(&current, &next);
}
