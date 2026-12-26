//! `licences`: the notices of what others made and DisplayOS carries in its
//! image, the words of Japanese input and the typefaces. Their licences ask
//! for them to go with every copy; here whoever has the image can read them.
//! Pure text code: the command gives its text to whatever prints it.

/// One notice, as it is in the source tree.
pub(crate) struct Licence {
    /// What `licences` is given to print it.
    pub(crate) name: &'static str,
    /// What it is about.
    pub(crate) of: &'static str,
    pub(crate) text: &'static str,
}

/// Everything there is a notice for. The two of the dictionary are also in
/// the dictionary block itself, in this order (`ui/ime/dict.rs`). That of
/// Mozc says when its licence text is missing and the image is therefore not
/// to be given to others (`scripts/kagiroi_ime_mozc.py`).
pub(crate) const LICENCES: &[Licence] = &[
    Licence {
        name: "ime",
        of: "words of Japanese input, the project's own",
        text: include_str!("../../assets/ime/NOTICE.txt"),
    },
    Licence {
        name: "mozc",
        of: "words of Japanese input from Mozc, IPAdic and the Okinawa dictionary",
        text: include_str!("../../assets/ime/mozc/NOTICE.txt"),
    },
    Licence {
        name: "cantarell",
        of: "typeface Cantarell",
        text: include_str!("../../assets/fonts/OFL.txt"),
    },
    Licence {
        name: "inter",
        of: "typeface Inter",
        text: include_str!("../../assets/fonts/Inter-LICENSE.txt"),
    },
    Licence {
        name: "firamono",
        of: "typeface Fira Mono",
        text: include_str!("../../assets/fonts/FiraMono-LICENSE.txt"),
    },
    Licence {
        name: "notosansjp",
        of: "typeface Noto Sans JP",
        text: include_str!("../../assets/fonts/NotoSansJP-LICENSE.txt"),
    },
    Licence {
        name: "dawn-jp",
        of: "bitmap letters of the terminal",
        text: include_str!("../../assets/fonts/dawn-jp-LICENSE.txt"),
    },
];

/// `licences` lists the names, `licences <name>` prints one notice and
/// `licences all` every one, each under its name. False when the words
/// name none: what was printed then says how it is used.
pub(crate) fn print(tokens: &[&[char]], mut write: impl FnMut(&str)) -> bool {
    let is = |name: &str| {
        tokens
            .get(1)
            .is_some_and(|token| token.iter().copied().eq(name.chars()))
    };
    if tokens.len() < 2 {
        for licence in LICENCES {
            write(licence.name);
            write("  ");
            write(licence.of);
            write("\n");
        }
        write("licences <name> で 1 つ、licences all ですべてを出します。\n");
        return true;
    }
    if tokens.len() != 2 {
        write("licences: 名前は 1 つです\n使い方: licences [<name>|all]\n");
        return false;
    }
    let mut found = false;
    for licence in LICENCES {
        if is(licence.name) || is("all") {
            if is("all") {
                write("==== ");
                write(licence.name);
                write("  ");
                write(licence.of);
                write("\n");
            }
            write(licence.text);
            if !licence.text.ends_with('\n') {
                write("\n");
            }
            found = true;
        }
    }
    if !found {
        write("licences: その名前の告知はありません\n使い方: licences [<name>|all]\n");
    }
    found
}
