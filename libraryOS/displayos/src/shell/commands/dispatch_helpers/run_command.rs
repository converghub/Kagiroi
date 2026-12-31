/// The rest of the line after the command word `name`, when the line is
/// that command. `run` and `open` read their line themselves: the shared
/// word splitting knows no quotes.
fn command_rest(line: &[char], name: &str) -> Option<String> {
    let text: String = line.iter().collect();
    let text = text.trim_matches([' ', '\t']);
    let rest = text.strip_prefix(name)?;
    (rest.is_empty() || rest.starts_with([' ', '\t'])).then(|| rest.trim().into())
}

/// `run` and `open`: a program of the system image, its output in this
/// terminal or in a window of its own. False for any other line.
fn dispatch_program_command(line: &[char]) -> bool {
    if let Some(rest) = command_rest(line, "pkg")
        && dispatch_source_package(&rest)
    {
        return true;
    }

    if let Some(rest) = command_rest(line, "codex") {
        if matches!(
            rest.as_str(),
            "" | "--guest-hello"
                | "--guest-index"
                | "--guest-index-probe"
                | "--guest-index-offline"
                | "--guest-update"
                | "--guest-update-probe"
                | "--guest-update-offline"
        ) {
            match crate::runtime::run_job::start_interactive_codex(&rest) {
                Ok(()) => goes_on(),
                Err(why) => fail("codex", &why),
            }
            return true;
        }
        let path = libos_common::spawn_policy::OFFICIAL_CODEX_AARCH64_PATH;
        let words = match crate::runtime::run_job_core::split_words(&rest) {
            Ok(words) => words,
            Err(why) => {
                misused_because("codex", why, "[arguments...]");
                return true;
            }
        };
        let args: Vec<_> = words.iter().map(String::as_str).collect();
        #[cfg(feature = "dawn-owner-store-neutral")]
        if let ["account-store-probe", mode @ ("save" | "restore")] = args.as_slice() {
            if let Err(why) = crate::runtime::codex_login::probe(*mode == "save") {
                fail("codex", &why);
            }
            return true;
        }
        if let Some(method) = libos_common::codex_device_login::LoginMethod::from_args(&args) {
            if let Err(why) = crate::runtime::codex_login::start(method) {
                fail("codex", &why);
            }
        } else {
            match run_program(&format!("{path} {rest}")) {
                Ok(_) => goes_on(),
                Err(Refusal::Misused(why)) => misused_because("codex", &why, "[arguments...]"),
                Err(Refusal::Failed(why)) => fail("codex", &why),
            }
        }
        return true;
    }
    if let Some(rest) = command_rest(line, "tool") {
        service_command(
            "tool",
            &rest,
            "make <名前> <処理> | run|step|resume <ツール名> <仕事名> [入力]",
        );
        return true;
    }
    if let Some(rest) = command_rest(line, "service") {
        service_command(
            "service",
            &rest,
            "run|step|resume <仕事名> [入力] -- <プログラム> [引数]",
        );
        return true;
    }
    // A direct WSK command uses the same installed-program lookup, argument
    // parser, output redirection and exit reporting as an explicit run.
    if let Some(rest) = command_rest(line, "run")
        .or_else(|| command_rest(line, "wsk").map(|args| format!("wsk {args}")))
    {
        // `run <program> > <name>`: what it prints is kept until it ends,
        // then written to the file.
        let (rest, into) = match crate::shell::pipe::redirect_of(&rest) {
            Ok(read) => read,
            Err(why) => {
                framebuffer::write_str(&why);
                note_outcome(Outcome::Misused);
                return true;
            }
        };
        // A program that draws draws on the terminal, not into a file.
        if into.is_some() && matches!(rest.split_whitespace().next(), Some("--tty" | "-t")) {
            misused_because("run", "--tty の出力はファイルに書けません", RUN_FORM);
            return true;
        }
        match run_program(&rest) {
            Ok(Began::Window) if into.is_some() => misused_because(
                "run",
                "窓のプログラムの出力はファイルに書けません",
                RUN_FORM,
            ),
            Ok(Began::Window) => {}
            // The program's end is the line's status.
            Ok(Began::Here) => {
                if let Some(target) = into {
                    crate::runtime::run_job::collect_into(target);
                }
                goes_on()
            }
            Err(Refusal::Misused(what)) => misused_because("run", &what, RUN_FORM),
            Err(Refusal::Failed(what)) => fail("run", &what),
        }
        return true;
    }
    if command_rest(line, "apps").is_some() {
        list_programs();
        return true;
    }
    if let Some(rest) = command_rest(line, "open") {
        // A package of the shelf is opened the way the start panel does it.
        if let Some(line) = installed_line(&rest) {
            let words: Vec<Vec<char>> = line
                .split_whitespace()
                .map(|word| word.chars().collect())
                .collect();
            let words: Vec<&[char]> = words.iter().map(Vec::as_slice).collect();
            pkg_command(&words);
            return true;
        }
        match open_app(&rest) {
            Ok(()) => {}
            Err(Refusal::Misused(what)) => {
                misused_because("open", &what, "<application>   （apps が並べる）")
            }
            Err(Refusal::Failed(what)) => fail("open", &what),
        }
        return true;
    }
    false
}

/// Use the same argv as the standalone pkg CLI for both lifecycle operations.
fn dispatch_source_package(rest: &str) -> bool {
    let (verb, tail) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
    let tail = tail.trim_start();
    if verb == "run" {
        let (name, _) = tail.split_once(char::is_whitespace).unwrap_or((tail, ""));
        if !libos_common::pkg_source::windows_package(name)
            || crate::shell::program_catalog::find_app("winrun").is_none()
            || crate::shell::program_catalog::digest("/usr/bin/kagiroi-pkg").is_none()
        {
            return false;
        }
        match open_app(&format!("winrun --installed {tail}")) {
            Ok(()) => {}
            Err(Refusal::Failed(why) | Refusal::Misused(why)) => fail("pkg", &why),
        }
        return true;
    }
    let fields: Vec<_> = tail.split_whitespace().collect();
    // Preserve the image store's show/list/gens/verify/add/run commands.
    // A catalogued Windows name keeps its existing user-profile default.
    let user = fields.contains(&"--user");
    if verb == "show"
        && !user
        && !fields.first().is_some_and(|name| {
            libos_common::pkg_source::windows_package(name)
                && crate::shell::program_catalog::find_app("winrun").is_some()
        })
    {
        return false;
    }
    // Any other name is one of the shelf (`shell::pkg`).
    if matches!(verb, "install" | "uninstall")
        && !fields
            .iter()
            .any(|name| libos_common::pkg_source::catalogued(name))
    {
        return false;
    }
    if !matches!(verb, "install" | "uninstall" | "show" | "--help" | "-h")
        && !(verb == "list" && fields.first() == Some(&"--user"))
    {
        return false;
    }
    let args: Vec<_> = core::iter::once(verb)
        .chain(fields.iter().copied())
        .collect();
    if !libos_common::pkg_source::valid_cli_args(&args) {
        misused_because(
            "pkg",
            "パッケージ名とオプションを確認してください",
            "install|uninstall|show <名前> [--user] [--json] | list --user [--json]",
        );
        return true;
    }
    if crate::shell::program_catalog::digest("/usr/bin/kagiroi-pkg").is_none()
        || crate::shell::program_catalog::digest(libos_common::pkg_source::WORKER).is_none()
    {
        if verb == "show" && !user {
            return false;
        }
        fail(
            "pkg",
            "このシステムの像にはパッケージ管理コマンドがありません",
        );
        return true;
    }
    let mut words = alloc::vec![
        String::from(libos_common::pkg_source::WORKER),
        String::from(verb)
    ];
    words.extend(fields.into_iter().map(String::from));
    match crate::runtime::run_job::start_session("pkg", &words, None, None) {
        Ok(()) => goes_on(),
        Err(why) => fail("pkg", &why),
    }
    true
}

fn service_command(kind: &str, rest: &str, form: &str) {
    let start = || -> Result<(), Refusal> {
        let args = crate::runtime::run_job_core::split_words(rest)
            .map_err(|e| Refusal::Misused(e.into()))?;
        let storage =
            crate::runtime::service_storage::Session::new(kind, &args).map_err(Refusal::Misused)?;
        let mut words: Vec<String> = [
            "/usr/bin/python3.11",
            "-I",
            "-S",
            "-B",
            "/usr/bin/kagiroi-service",
            "--storage-session",
            kind,
        ]
        .into_iter()
        .map(String::from)
        .collect();
        words.extend(args);
        Ok(crate::runtime::run_job::start_session(
            kind,
            &words,
            None,
            Some(storage),
        )?)
    };
    match start() {
        Ok(()) => goes_on(),
        Err(Refusal::Misused(why)) => misused_because(kind, &why, form),
        Err(Refusal::Failed(why)) => fail(kind, &why),
    }
}

/// `run --emit`: the host tool learns of a refusal as well.
fn emit_refusal(tag: Option<&str>, refusal: &Refusal) {
    let Some(tag) = tag else {
        return;
    };
    let (misused, why) = match refusal {
        Refusal::Misused(why) => (true, why),
        Refusal::Failed(why) => (false, why),
    };
    if let Some(line) = crate::runtime::run_job_core::emit_refused(tag, misused, why) {
        crate::runtime::run_job::emit_line(&line);
    }
}

/// Where what `run` started goes on.
enum Began {
    /// In this terminal, until it ends.
    Here,
    /// In a window of its own: the terminal is free.
    Window,
}

/// Why `run` or `open` started nothing.
enum Refusal {
    Misused(String),
    Failed(String),
}

impl From<String> for Refusal {
    fn from(what: String) -> Self {
        Self::Failed(what)
    }
}

/// How `run` is used.
const RUN_FORM: &str =
    "[--save-output <保存名>] [--emit <印>] [--tty] [--only <範囲>] [--panels] [--window] <program> [arguments...]   （例: run git --version）
引用符で空白をまとめます。打った行はプログラムに届き、Ctrl+D で入力を終え、Ctrl+C で止めます。
行頭に ! を付けた行はシェルのコマンドです。プログラムに自分の端末はなく、見えない入力はできません。
--tty（-t）を付けると、画面を使うプログラム（top、エディタなど）の表示をそのまま映し、
キーを一つずつ送ります。貼り付けは Ctrl+V です。窓のあるプログラムは apps が並べます。
--only を付けると、書いた範囲のファイルだけを見せます。範囲は home（自分のファイル）、
work（作業フォルダー）、tmp（一時ファイル）に :ro（読むだけ）か :rw（読み書き）を付けて
コンマでつなぎます。none ならどれも見せません（例: run --only home:ro,tmp:rw git status）。
--as <パッケージの名前> も付けると、そのパッケージ専用の置き場（/home/.apps/<名前>）を使えます。
--panels を付けると、そのプログラムが動いている間だけ、計測パネルを試しに出す頼みを受けます
（プログラムは kagiroi-panel で頼みます）。残すか、捨てるか、一言を添えて直してもらうかは、
あなたが決めます。AI に頼むときは「kagiroi-panel guide を読んで、…のパネルを作って」と書きます。
--window を付けると、自分の窓を開くプログラムとして始め、端末はすぐ次に使えます。";

/// Names like the one that was not found.
fn similar_names(name: &str) -> String {
    let stem: String = name.chars().take(3).collect();
    let near = crate::shell::program_catalog::names(&stem);
    if near.is_empty() || stem.is_empty() {
        return String::new();
    }
    format!(
        "（似た名前: {}）",
        near.iter().take(6).cloned().collect::<Vec<_>>().join(", ")
    )
}

/// Where the prefix packages of the package store image are seen.
const PKG_PREFIX: &str = "/opt/kagiroi/pkg/";

/// Starts the program of a `run` line. With `--emit <tag>`, a refusal is
/// also written to the serial log for the host tool (`emit_refusal`).
fn run_program(rest: &str) -> Result<Began, Refusal> {
    run_with_window_args(rest, &[])
}

fn run_with_window_args(rest: &str, args: &[&str]) -> Result<Began, Refusal> {
    let mut tag = None;
    let started = start_program(rest, &mut tag, args);
    if let Err(refusal) = &started {
        emit_refusal(tag.as_deref(), refusal);
    }
    started
}

/// `tag` receives the `--emit` tag as soon as it is read.
fn start_program(
    rest: &str,
    tag: &mut Option<String>,
    window_args: &[&str],
) -> Result<Began, Refusal> {
    use crate::shell::program_catalog::{self, Kind};
    let mut words = crate::runtime::run_job_core::split_words(rest)
        .map_err(|why| Refusal::Misused(why.into()))?;
    let mut output = None;
    let mut emit = None;
    let mut tty = false;
    let mut only = None;
    let mut own = None;
    let mut window = false;
    let mut panels = false;
    loop {
        match words.first().map(String::as_str) {
            Some("--save-output") if output.is_none() => {
                if words.len() < 3 {
                    return Err(Refusal::Misused(
                        "保存するファイル名とプログラムが必要です".into(),
                    ));
                }
                let name = words.remove(1);
                words.remove(0);
                output = Some(
                    crate::runtime::run_job_core::OutputFile::new(name)
                        .map_err(Refusal::Misused)?,
                );
            }
            // A copy of the output and the end for a host tool, in the
            // serial log (`run_job_core::Emit`).
            Some("--emit") if emit.is_none() => {
                if words.len() < 3 {
                    return Err(Refusal::Misused("印とプログラムが必要です".into()));
                }
                let name = words.remove(1);
                words.remove(0);
                *tag = Some(name.clone());
                emit =
                    Some(crate::runtime::run_job_core::Emit::new(&name).map_err(Refusal::Misused)?);
            }
            // `--tty`: the program draws on the terminal, which shows its
            // screen and sends it every key.
            Some("--tty" | "-t") if !tty => {
                words.remove(0);
                tty = true;
            }
            Some("--only") if only.is_none() => {
                if words.len() < 3 {
                    return Err(Refusal::Misused("範囲とプログラムが必要です".into()));
                }
                let places = words.remove(1);
                words.remove(0);
                only = Some(kagiroi_pkg_format::reach::parse(&places).ok_or_else(|| {
                    Refusal::Misused(format!("{places} は範囲の書き方ではありません"))
                })?);
            }
            // It opens a window of its own and leaves the terminal alone.
            Some("--window") if !window => {
                words.remove(0);
                window = true;
            }
            // It may ask the desktop for custom panels (`panel_asks`).
            Some("--panels") if !panels => {
                words.remove(0);
                panels = true;
            }
            // The program of this package: with a folder of its own.
            Some("--as") if own.is_none() => {
                if words.len() < 3 {
                    return Err(Refusal::Misused(
                        "パッケージの名前とプログラムが必要です".into(),
                    ));
                }
                let name = words.remove(1);
                words.remove(0);
                use kagiroi_pkg_format::names::{package_name_ok, version_ok};
                let (package, version) = name.split_once('@').unwrap_or((&name, "0"));
                if !package_name_ok(package)
                    || !version_ok(version.strip_suffix('<').unwrap_or(version))
                {
                    return Err(Refusal::Misused(format!(
                        "{name} はパッケージの名前ではありません"
                    )));
                }
                own = Some(name);
            }
            _ => break,
        }
    }
    // What a card of a window that fell gives the terminal to open it again:
    // a package by its name, as another version of it may be in use by then.
    let again = match &own {
        Some(name) => {
            let plain = |word: &String| {
                word.chars()
                    .all(|ch| ch.is_ascii_alphanumeric() || "-_./:=,+@%".contains(ch))
            };
            let package = name.split('@').next().unwrap_or(name);
            let mut line = format!("pkg run {package}");
            for word in words.iter().skip(1).take_while(|word| plain(word)) {
                line.push(' ');
                line.push_str(word);
            }
            line
        }
        None => format!("run {}", rest.trim()),
    };
    let only = match (only, own) {
        (None, Some(_)) => {
            return Err(Refusal::Misused("--as は --only と一緒に使います".into()));
        }
        (None, None) => None,
        (Some(fs), own) => Some(kagiroi_pkg_format::reach::Limits { fs, own }),
    };
    if tty && output.is_some() {
        return Err(Refusal::Misused(
            "--tty と --save-output は一緒に使えません".into(),
        ));
    }
    if window && (tty || output.is_some() || emit.is_some()) {
        return Err(Refusal::Misused(
            "--window は --tty・--save-output・--emit と一緒に使えません".into(),
        ));
    }
    if window && panels {
        return Err(Refusal::Misused(
            "--window と --panels は一緒に使えません".into(),
        ));
    }
    let Some(name) = words.first().cloned() else {
        return Err(Refusal::Misused("プログラムの名前がありません".into()));
    };
    // Add the desktop's literal arguments only after parsing the launch
    // options and recording how to reopen the app. Search text never
    // becomes a command, a package option or part of the reopen line.
    if !window_args.is_empty() {
        if !window {
            return Err(Refusal::Failed("窓のあるプログラムが必要です".into()));
        }
        words.extend(window_args.iter().copied().map(String::from));
    }
    let asker = String::from(crate::runtime::panel_ask_core::asker(&name, &words));
    let asks = panels.then_some(asker.as_str());
    if !window {
        use crate::runtime::launch_report::{PROGRAM_PAGES, room_for};
        room_for(launch_label(&name), PROGRAM_PAGES)?;
    }
    // A prefix package's program in the package store image: the system
    // starts programs of the boot archive only, so the shell starts it and
    // LinuxCompat reads it from the store (checked before it runs).
    if name.starts_with(PKG_PREFIX) {
        let Some(shell) = program_catalog::find_program("bash") else {
            return Err(Refusal::Failed(format!(
                "{name} を起動するシェル（bash）がこのシステムにありません"
            )));
        };
        let mut started = Vec::with_capacity(words.len() + 3);
        started.push(shell.path);
        started.push(String::from("-c"));
        started.push(String::from("exec \"$0\" \"$@\""));
        started.extend(words.iter().cloned());
        if window {
            return start_window(launch_label(&name), &started, only.as_ref(), &again);
        }
        crate::runtime::run_job::start_within(
            name.rsplit('/').next().unwrap_or(&name),
            &started,
            output,
            tty,
            only.as_ref(),
            asks,
        )?;
        may_ask(asks, tty);
        if let Some(emit) = emit
            && !crate::runtime::run_job::emit_into(emit)
        {
            return Err(Refusal::Failed(
                "--emit の写しを仕事に付けられませんでした".into(),
            ));
        }
        return Ok(Began::Here);
    }
    let Some(program) = program_catalog::find_program(&name) else {
        return Err(Refusal::Failed(format!(
            "{name} はこのシステムのプログラムではありません{}",
            similar_names(name.rsplit('/').next().unwrap_or(&name))
        )));
    };
    if program.path == libos_common::dawn_build::COMMAND {
        if window {
            return Err(Refusal::Failed("dawn-build は窓を持ちません".into()));
        }
        if only.is_some() {
            return Err(Refusal::Failed(
                "dawn-build は --only に対応していません".into(),
            ));
        }
        if emit.is_some() {
            return Err(Refusal::Failed(
                "dawn-build は --emit に対応していません".into(),
            ));
        }
        if panels {
            return Err(Refusal::Failed(
                "dawn-build は --panels に対応していません".into(),
            ));
        }
        let args: Vec<&str> = words[1..].iter().map(String::as_str).collect();
        if args == ["--live"] {
            if tty || output.is_some() {
                return Err(Refusal::Misused(
                    "対話更新は通常の端末で実行してください".into(),
                ));
            }
            words[0] = program.path.clone();
            crate::runtime::run_job::start("hello-live", &words, None, false)?;
            return Ok(Began::Here);
        }
        crate::runtime::dawn_build::start(&args)?;
        return Ok(Began::Here);
    }
    if let Some(app) = program_catalog::app_of(&program.path) {
        return Err(Refusal::Failed(format!(
            "{} は自分の窓を持つプログラムです。open {} で開きます",
            app.title,
            program.name()
        )));
    }
    match program_catalog::kind(&program.path) {
        _ if program.path == libos_common::pkg_source::WORKER => {
            let args: Vec<_> = words[1..].iter().map(String::as_str).collect();
            if !libos_common::pkg_source::valid_cli_args(&args) {
                return Err(Refusal::Misused("pkg install|uninstall|show <名前> [--user] [--json] | pkg list --user [--json]".into()));
            }
            words[0] = program.path.clone();
        }
        Some(Kind::Elf) => words[0] = program.path.clone(),
        Some(Kind::Script(by)) => {
            // The system starts programs, not scripts: name the interpreter.
            let mut by = by.split_whitespace();
            let mut interpreter = by.next().unwrap_or("");
            if interpreter.ends_with("/env") {
                interpreter = by.next().unwrap_or("");
            }
            let interpreter = match interpreter {
                "/bin/sh" | "/usr/bin/sh" | "sh" => "bash",
                other => other,
            };
            let Some(found) = program_catalog::find_program(interpreter)
                .or_else(|| program_catalog::find_program(interpreter.rsplit('/').next()?))
            else {
                return Err(Refusal::Failed(format!(
                    "{name} は {interpreter} の台本ですが、このシステムに {interpreter} はありません"
                )));
            };
            words[0] = program.path.clone();
            words.insert(0, found.path);
        }
        Some(Kind::Other) => {
            return Err(Refusal::Failed(format!(
                "{name} はここで動く形のプログラムではありません"
            )));
        }
        None => return Err(Refusal::Failed(format!("{name} を読めません"))),
    }
    if window {
        return start_window(program.name(), &words, only.as_ref(), &again);
    }
    match only.as_ref() {
        only if only.is_some() || panels => {
            crate::runtime::run_job::start_within(program.name(), &words, output, tty, only, asks)?
        }
        _ => crate::runtime::run_job::start_command(
            program.name(),
            &words,
            output,
            tty,
            emit.is_some(),
        )?,
    }
    may_ask(asks, tty);
    if let Some(emit) = emit
        && !crate::runtime::run_job::emit_into(emit)
    {
        return Err(Refusal::Failed(
            "--emit の写しを仕事に付けられませんでした".into(),
        ));
    }
    Ok(Began::Here)
}

/// Says what `--panels` allowed, unless the program draws on the terminal.
fn may_ask(asks: Option<&str>, tty: bool) {
    if let Some(name) = asks.filter(|_| !tty) {
        framebuffer::write_str(&format!(
            "{name} は、終わるまで計測パネルを試しに出せます。残すか、捨てるか、直してもらうかは画面で決めてください。\n"
        ));
    }
}

/// Starts `words` as a program with a window of its own, which is known to
/// the desktop as `name`. What becomes of it is said in this terminal, as for
/// `open`; the line `again` opens it anew.
fn start_window(
    name: &str,
    words: &[String],
    only: Option<&kagiroi_pkg_format::reach::Limits>,
    again: &str,
) -> Result<Began, Refusal> {
    use crate::runtime::launch_report::{WINDOW_PAGES, room_for};
    room_for(name, WINDOW_PAGES)?;
    let mut env = build_spawn_runtime_env(AppRuntimeProfile::GTK4_RELAXED, Some(name));
    env.push(String::from("LANG=C.UTF-8"));
    // A calendar has to turn its page when the desktop's clock does.
    env.push(crate::runtime::run_job_core::zone_env(
        crate::ui::shell::shell_config().utc_offset_min,
    ));
    let payload = crate::runtime::run_job::window_request(words, &env, only)?;
    let trace = crate::runtime::launch_report::enqueue(
        payload,
        "shell_open",
        name,
        crate::runtime::launch_report::Voice::Lines,
    )
    .ok_or_else(|| {
        Refusal::Failed("起動を待つものが多すぎます。少し待ってからもう一度どうぞ".into())
    })?;
    crate::runtime::launch_report::opens_with(trace, again);
    notify_spawn_expected_app_id(RuntimeId::LINUX, Some(name));
    Ok(Began::Window)
}

/// The line that opens `rest` when it names an installed package and no
/// application of the image.
fn installed_line(rest: &str) -> Option<String> {
    use crate::shell::{program_catalog, program_list};
    let first = rest.split_whitespace().next()?;
    if program_catalog::find_app(rest).is_some() || program_catalog::find_app(first).is_some() {
        return None;
    }
    let installed = program_catalog::installed();
    program_list::installed_line(
        installed
            .iter()
            .map(|offer| (offer.title.as_str(), offer.command.as_str())),
        rest,
    )
}

fn quiet_refusal(refusal: Refusal) {
    let (Refusal::Misused(why) | Refusal::Failed(why)) = refusal;
    crate::ui::shell_feed::notify(crate::ui::shell::ShellNoticeKindV1::Attention, &why);
}

/// Opens the program with a window that `line` names (`open …`, `pkg run …`)
/// without the terminal: nothing is typed or printed there, and what stands
/// in the way is said on a card. False when the line is another one, or its
/// program belongs in a terminal: the terminal has to run it.
pub(crate) fn open_quietly(line: &crate::ui::shell::ShellCommandV1) -> bool {
    if !line.opens_window() {
        return false;
    }
    let text = line.as_str();
    let named = text.strip_prefix("open ").map(str::trim);
    let text = match named {
        Some(rest) => match installed_line(rest) {
            Some(line) => line,
            None => {
                if let Err(why) = crate::runtime::launch_report::quietly(|| open_named(rest)) {
                    quiet_refusal(why);
                }
                return true;
            }
        },
        None => String::from(text),
    };
    let tail = text.strip_prefix("pkg run ").unwrap_or("").trim();
    let name = tail.split_whitespace().next().unwrap_or("");
    if libos_common::pkg_source::windows_package(name)
        && crate::shell::program_catalog::find_app("winrun").is_some()
    {
        let rest = format!("winrun --installed {tail}");
        if let Err(why) = crate::runtime::launch_report::quietly(|| open_named(&rest)) {
            quiet_refusal(why);
        }
        return true;
    }
    open_package_quietly(&text, &[])
}

/// A search always needs a Files window. A missing or changed package must
/// never hand the request on to the terminal.
pub(crate) fn find_files(search: crate::ui::shell::ShellFileSearchV1) {
    if !open_package_quietly(crate::ui::shell::ShellFileSearchV1::PROGRAM, &search.args()) {
        crate::ui::shell_feed::notify(
            crate::ui::shell::ShellNoticeKindV1::Attention,
            "ファイルの窓を開けませんでした",
        );
    }
}

fn open_package_quietly(text: &str, window_args: &[&str]) -> bool {
    use crate::shell::pkg::{Io, Start, start};
    let words: Vec<Vec<char>> = text
        .split_whitespace()
        .map(|word| word.chars().collect())
        .collect();
    let words: Vec<&[char]> = words.iter().map(Vec::as_slice).collect();
    let mut disk = PkgDisk;
    let mut now = crate::orchestrator::monotonic_ms;
    let mut write = |_: &str| {};
    let mut io = Io {
        read: &mut pkg_read_image_file,
        disk: crate::storage::persistence::channel_mapped()
            .then_some(&mut disk as &mut dyn crate::shell::pkg::Disk),
        now_ms: &mut now,
        write: &mut write,
    };
    match start(&words, &mut io) {
        Ok(Start::Run { said, line }) => {
            let Some(rest) = line
                .strip_prefix("run ")
                .filter(|rest| rest.split_whitespace().any(|word| word == "--window"))
            else {
                return false;
            };
            crate::serial_println!("[SHELL] {said}");
            if let Err(why) =
                crate::runtime::launch_report::quietly(|| run_with_window_args(rest, window_args))
            {
                quiet_refusal(why);
            }
            true
        }
        // A program that is one file prints what it does.
        Ok(Start::Kex(_)) => false,
        Err(why) => {
            crate::ui::shell_feed::notify(
                crate::ui::shell::ShellNoticeKindV1::Attention,
                &why.message(),
            );
            true
        }
    }
}

fn open_app(rest: &str) -> Result<(), Refusal> {
    let title = open_named(rest)?;
    framebuffer::write_str(&format!("{title} を開いています…\n"));
    Ok(())
}

/// Opens the application of the image that `rest` names, and gives its title.
fn open_named(rest: &str) -> Result<String, Refusal> {
    use crate::shell::program_catalog;
    let words = crate::runtime::run_job_core::split_words(rest)
        .map_err(|why| Refusal::Misused(why.into()))?;
    if words.is_empty() {
        return Err(Refusal::Misused(
            "アプリケーションの名前がありません".into(),
        ));
    }
    // A title may be more than one word; what follows the name is for the
    // application.
    let (app, args) = match program_catalog::find_app(rest.trim()) {
        Some(app) => (app, &[][..]),
        None => match program_catalog::find_app(&words[0]) {
            Some(app) => (app, &words[1..]),
            None => {
                return Err(Refusal::Failed(format!(
                    "{} というアプリケーションはありません。apps が並べます",
                    words[0]
                )));
            }
        },
    };
    let trace = launch_window_app(
        &app,
        args.iter().map(String::as_str),
        crate::runtime::launch_report::origin(),
    )?;
    crate::runtime::launch_report::opens_with(trace, &format!("open {}", rest.trim()));
    Ok(app.title)
}

/// Queue exactly the selected initial page. Keep the default browser profile
/// separate from the private CLI login, even on the same installed executable.
pub(crate) fn open_sky_page(url: &str) -> Result<(), String> {
    use crate::shell::program_catalog;
    if !libos_common::sky_pages::is_dawn_sky_page(url) {
        return Err(String::from("航路に登録されていないページです。"));
    }
    let app = program_catalog::codex_login_browser()
        .or_else(|| {
            program_catalog::app_of("/usr/bin/netsurf-gtk").filter(|app| app.id == "netsurf-gtk")
        })
        .ok_or("ブラウザがありません。ブラウザを含む Dawn で開いてください。")?;
    launch_window_app(&app, [url], crate::runtime::launch_report::origin()).map(|_| ())
}

pub(crate) fn open_codex_login_link(
    url: &str,
    origin: crate::runtime::launch_report_core::Origin,
) -> Result<u64, String> {
    let app = crate::shell::program_catalog::codex_login_browser().ok_or(
        "Codex のログインには、ゲストに Firefox、Google Chrome、または Chromium が必要です。",
    )?;
    if app.path == libos_common::spawn_policy::DAWN_BROWSER_ELF_PATH {
        return launch_window_app(
            &app,
            [
                libos_common::spawn_policy::DAWN_CHROMIUM_LOGIN_PROFILE,
                libos_common::spawn_policy::DAWN_CHROMIUM_LOGIN_TRANSPORT,
                url,
            ],
            origin,
        );
    }
    launch_window_app(&app, [url], origin)
}

fn launch_window_app<'a>(
    app: &crate::shell::program_list::App,
    args: impl IntoIterator<Item = &'a str>,
    origin: crate::runtime::launch_report_core::Origin,
) -> Result<u64, String> {
    use crate::shell::program_catalog;
    let args: Vec<&str> = args.into_iter().collect();
    let package =
        app.path == libos_common::pkg_source::RUNNER && args.first() == Some(&"--installed");
    let source = if package {
        if !args
            .get(1)
            .is_some_and(|name| libos_common::pkg_source::windows_package(name))
        {
            return Err(String::from("登録されていない Windows アプリです"));
        }
        crate::runtime::launch_report::pkg_workspace::SOURCE
    } else {
        "shell_open"
    };
    let (hash, _) = program_catalog::digest(&app.path)
        .ok_or_else(|| format!("{} はシステムの像にありません", app.path))?;
    crate::runtime::launch_report::room_for(
        &app.title,
        crate::runtime::launch_report::WINDOW_PAGES,
    )?;
    let profile = AppRuntimeProfile::GTK4_RELAXED;
    let mut builder = libos_common::spawn_request::SpawnRequestBuilderV2::new();
    builder
        .set_runtime(RuntimeId::LINUX)
        .set_entry_kind(EntryKind::NATIVE)
        .set_sandbox_service(SandboxServiceKind::USER)
        .set_integrity_policy(IntegrityPolicy::REQUIRE_HASH)
        .set_integrity_hash(&hash)
        .set_namespace_hint(abi::namespace::NamespaceId::unbound())
        .set_cwd("/")
        .set_image_with_flags(ImageKind::ELF, app.path.as_bytes(), IMAGE_REF_FLAG_PATH_REF);
    builder.add_arg(crate::shell::program_list::base_name(&app.path));
    if libos_common::spawn_policy::is_chromium_browser_elf(&app.path) {
        builder.add_arg("--ozone-platform=wayland");
    }
    if app.path == libos_common::spawn_policy::DAWN_BROWSER_ELF_PATH {
        builder.add_arg(libos_common::spawn_policy::DAWN_CHROMIUM_NO_FIRST_RUN);
        builder.add_arg(libos_common::spawn_policy::DAWN_CHROMIUM_SOFTWARE_RENDERING);
        builder.add_arg(libos_common::spawn_policy::DAWN_CHROMIUM_NO_SHADER_DISK_CACHE);
    }
    for arg in &args {
        builder.add_arg(arg);
    }
    let mut env = build_spawn_runtime_env(profile, Some(&app.id));
    if app.path == libos_common::spawn_policy::DAWN_BROWSER_ELF_PATH {
        libos_common::spawn_policy::set_dawn_desktop_user_env(&mut env);
    }
    for entry in &env {
        builder.add_env(entry.as_str());
    }
    let payload = if package {
        libos_common::pkg_source::run_request(&hash, &args[1..])
    } else {
        builder.build()
    }
    .map_err(|_| String::from("コマンドの行が長すぎます"))?;
    let trace = crate::runtime::launch_report::enqueue_for(
        payload,
        source,
        &app.title,
        crate::runtime::launch_report::Voice::Lines,
        origin,
    )
    .ok_or_else(|| String::from("起動を待つものが多すぎます。少し待ってからもう一度どうぞ"))?;
    notify_spawn_expected_app_id(RuntimeId::LINUX, Some(&app.id));
    Ok(trace)
}

/// One line of `apps`: a Japanese title takes two columns a character.
fn program_row(title: &str, line: &str) {
    let columns: usize = title
        .chars()
        .map(|ch| crate::ui::terminal::char_display_width(ch, false))
        .sum();
    let gap = 18usize.saturating_sub(columns);
    framebuffer::write_str(&format!("  {title}{:gap$} {line}\n", ""));
}

/// `apps`: what there is to open and run.
fn list_programs() {
    let apps = crate::shell::program_catalog::apps();
    let installed = crate::shell::program_catalog::installed();
    if apps.is_empty() && installed.is_empty() {
        framebuffer::write_str("システムの像に窓のあるアプリケーションはありません。\n");
    } else {
        framebuffer::write_str("窓のあるアプリケーション（open <name>）:\n");
    }
    for app in apps {
        let name = crate::shell::program_list::base_name(&app.path);
        program_row(&app.title, &format!("open {name}"));
    }
    for offer in installed {
        let line = offer.command.as_str();
        let name = line.rsplit(' ').next().unwrap_or(line);
        program_row(offer.title.as_str(), &format!("open {name}"));
    }
    framebuffer::write_str("端末のプログラム（run <program>）の例:\n");
    for (program, title, line) in crate::shell::program_list::TERMINAL_PROGRAMS {
        if crate::shell::program_catalog::find_program(program).is_some() {
            program_row(title, line);
        }
    }
    framebuffer::write_str("Ctrl+P でこれらと自分の起動項目（shell app）を選べます。\n");
}

/// The last part of a program's path, as what a launch is called.
fn launch_label(path: &str) -> &str {
    crate::shell::program_list::base_name(path)
}
