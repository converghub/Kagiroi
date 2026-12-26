//! One request of a program over the connection of `run`, on bytes.
//!
//! The desktop speaks first, once it knows who is at the other end: `G`. The
//! program then says what it asks in seven bytes: `g` (how a panel is made),
//! `s` (what one can show), `r` (how its last one did) or `t` (show one),
//! how long its words are and how long its calculation file is. For `t` the
//! desktop says `G` again when it will take them, and they follow:
//! `<id>\n<definition>`, then the file. The desktop's answer is `A`, how it
//! went, the length and the text. A refusal may stand where any `G` would.
//! Nothing is read of a program that is not allowed to ask, and no length it
//! names is believed beyond what a request may take.

use alloc::string::String;
use alloc::vec::Vec;

/// How a request went, as its answer says it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Went {
    Done = b'0',
    Refused = b'1',
    /// The same request may go through later.
    Wait = b'2',
    /// This program may not ask.
    Stranger = b'3',
}

/// What the program sent so far, when that is something to act on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Heard {
    /// What it asks, by its letter.
    Asks(u8),
    /// The words and the file of a panel are here.
    Whole,
}

const HEAD: usize = 7;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Stage {
    /// Who it is is not known yet.
    Unknown,
    Head,
    /// It said what it asks, and waits to hear whether to go on.
    Asked,
    Body,
    Answered,
}

pub struct Talk {
    stage: Stage,
    got: Vec<u8>,
    words: usize,
    file: usize,
    /// The most each of them may take.
    most: (usize, usize),
    out: Vec<u8>,
    sent: usize,
}

impl Talk {
    pub fn new(most: (usize, usize)) -> Self {
        Self {
            stage: Stage::Unknown,
            got: Vec::new(),
            words: 0,
            file: 0,
            most,
            out: Vec::new(),
            sent: 0,
        }
    }

    /// The program may go on: with what it asks, or with the panel.
    pub fn go_on(&mut self) {
        self.stage = match self.stage {
            Stage::Unknown => Stage::Head,
            Stage::Asked => Stage::Body,
            other => return self.stage = other,
        };
        self.out.push(b'G');
    }

    /// Ends the request with an answer.
    pub fn answer(&mut self, went: Went, text: &str) {
        if self.stage == Stage::Answered {
            return;
        }
        self.stage = Stage::Answered;
        self.got = Vec::new();
        self.out.extend([b'A', went as u8]);
        self.out.extend((text.len() as u32).to_be_bytes());
        self.out.extend_from_slice(text.as_bytes());
    }

    /// The request is answered and the answer is on its way.
    pub fn is_over(&self) -> bool {
        self.stage == Stage::Answered && self.sent == self.out.len()
    }

    pub fn is_answered(&self) -> bool {
        self.stage == Stage::Answered
    }

    /// How much more may be read now.
    pub fn wants(&self) -> usize {
        match self.stage {
            Stage::Head => HEAD - self.got.len(),
            Stage::Body => self.words + self.file - self.got.len(),
            _ => 0,
        }
    }

    /// Takes what was read, at most `wants` bytes. Err says why the request
    /// cannot be taken.
    pub fn feed(&mut self, bytes: &[u8]) -> Result<Option<Heard>, &'static str> {
        let bytes = &bytes[..bytes.len().min(self.wants())];
        if self.got.try_reserve(bytes.len()).is_err() {
            return Err("いまは受け取れるメモリーがありません");
        }
        self.got.extend_from_slice(bytes);
        if self.wants() != 0 {
            return Ok(None);
        }
        match self.stage {
            Stage::Head => {
                let [kind, w1, w0, f3, f2, f1, f0] = self.got[..] else {
                    return Ok(None);
                };
                self.words = usize::from(u16::from_be_bytes([w1, w0]));
                self.file = u32::from_be_bytes([f3, f2, f1, f0]) as usize;
                self.got.clear();
                let bare = (self.words, self.file) == (0, 0);
                match kind {
                    b'g' | b's' | b'r' if bare => {}
                    b't' if self.words > self.most.0 => return Err("定義が長すぎます"),
                    b't' if self.file > self.most.1 => {
                        return Err("計算ファイルは 64 KiB までです");
                    }
                    b't' if self.words > 0 => {}
                    _ => return Err("頼めるのは guide、sources、try、result だけです"),
                }
                self.stage = Stage::Asked;
                Ok(Some(Heard::Asks(kind)))
            }
            Stage::Body => Ok(Some(Heard::Whole)),
            _ => Ok(None),
        }
    }

    /// The id, the definition and the file of a whole request.
    pub fn panel(&self) -> Option<(&str, &str, &[u8])> {
        let (words, file) = self.got.split_at_checked(self.words)?;
        let (id, definition) = core::str::from_utf8(words).ok()?.split_once('\n')?;
        Some((id, definition, file))
    }

    /// Sends as much as `send` takes. False when the other end is gone.
    pub fn flush<E>(&mut self, mut send: impl FnMut(&[u8]) -> Result<usize, E>) -> bool {
        while self.sent < self.out.len() {
            match send(&self.out[self.sent..]) {
                Ok(0) => break,
                Ok(n) => self.sent += n,
                Err(_) => return false,
            }
        }
        true
    }
}

/// What the person calls the program that `words` run: the script, when they
/// name the interpreter it is run with.
pub fn asker<'a>(name: &'a str, words: &'a [String]) -> &'a str {
    let base = |path: &'a str| path.rsplit('/').next().unwrap_or(path);
    let name = base(name);
    let runs_scripts = ["python", "bash", "sh", "dash", "node", "perl"]
        .iter()
        .filter_map(|by| name.strip_prefix(by))
        .any(|version| version.bytes().all(|b| b.is_ascii_digit() || b == b'.'));
    // Behind options that take nothing; after any other one it is not known
    // which word is the script.
    let plain = |word: &&String| {
        word.starts_with('-') && word[1..].bytes().all(|b| b"ISBEusv".contains(&b))
    };
    match words.iter().skip(1).find(|word| !plain(word)) {
        Some(script) if runs_scripts && !script.starts_with('-') => base(script),
        _ => name,
    }
}
