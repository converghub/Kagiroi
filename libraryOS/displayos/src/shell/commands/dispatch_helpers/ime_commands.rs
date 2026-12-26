/// `ime ...`: what Japanese input has and remembers, and a conversion
/// without a composition: what letters would become, or how a written word
/// is read.
fn ime_command(tokens: &[&[char]]) {
    use crate::ui::ime::{self, Composer, ImeKey};
    const USAGE: &str =
        "[learn <on|off>|forget|convert <letters...>|read <text>]\nime learn <on|off>\nime forget\nime convert <letters...>\nime read <text>";
    let word = |at: usize| -> alloc::string::String {
        tokens.get(at).map_or_else(Default::default, |tok| tok.iter().collect())
    };
    let sub = word(1);
    match (sub.as_str(), tokens.len()) {
        ("", _) => {
            match ime::dictionary_facts() {
                Some((size, readings, words)) => framebuffer::write_str(&alloc::format!(
                    "辞書  {words} 語、読み {readings}、{} KiB\n",
                    size / 1024
                )),
                None => fail("ime", "辞書が壊れています。かなだけを出します"),
            }
            let (kept, room) = ime::remembered();
            framebuffer::write_str(&alloc::format!(
                "学習  {}、次の起動まで {room} 語のうち {kept} 語\n",
                if ime::learning() { "入" } else { "切" }
            ));
        }
        ("learn", 3) if matches!(word(2).as_str(), "on" | "off") => {
            let on = word(2) == "on";
            ime::set_learning(on);
            framebuffer::write_str(if on {
                "選んだ語を次の起動まで覚えます。\n"
            } else {
                "何も覚えません。覚えていた語も消しました。\n"
            });
        }
        ("forget", 2) => {
            ime::forget();
            framebuffer::write_str("選んだ語を忘れました。\n");
        }
        ("convert", 3..) => {
            for letters in &tokens[2..] {
                let mut composer = Composer::new();
                composer.set_enabled(true);
                for &ch in letters.iter() {
                    composer.key(ImeKey::Char(ch));
                }
                let started = crate::orchestrator::monotonic_ms();
                composer.key(ImeKey::Convert);
                let took = crate::orchestrator::monotonic_ms().saturating_sub(started);
                write_ime_phrases(&mut composer);
                framebuffer::write_str(&alloc::format!("  {took} ms\n"));
            }
        }
        ("read", 3) => {
            let mut composer = Composer::new();
            composer.set_enabled(true);
            if composer.reconvert(tokens[2]) == 0 {
                fail("ime", "終わりに辞書の語がありません");
            } else {
                write_ime_phrases(&mut composer);
            }
        }
        _ => misused("ime", USAGE),
    }
}

/// The preedit, then a line for each phrase with the candidates of its
/// first page.
fn write_ime_phrases(composer: &mut crate::ui::ime::Composer) {
    let mut out: alloc::string::String = composer.preedit().iter().collect();
    out.push('\n');
    while composer.converting() {
        out.push_str("  ");
        if let Some(view) = composer.candidates() {
            for candidate in view.items {
                out.extend(candidate.text());
                out.push(' ');
            }
            if view.total > view.items.len() {
                out.push_str(&alloc::format!("（ほか {}）", view.total - view.items.len()));
            }
        }
        out.push('\n');
        let last = composer.focused().end >= composer.preedit().len();
        composer.key(crate::ui::ime::ImeKey::Right);
        if last {
            break;
        }
    }
    framebuffer::write_str(&out);
}
