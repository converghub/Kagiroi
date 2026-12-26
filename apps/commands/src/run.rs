//! What a command is given, and how it says that something went wrong.
use crate::show::Screen;
use std::ffi::OsStr;
use std::io::{self, BufRead, Write};
use std::path::Path;

pub struct Run<'a> {
    pub name: String,
    pub input: Box<dyn BufRead + 'a>,
    pub out: &'a mut dyn Write,
    pub err: &'a mut dyn Write,
    /// A person looks at the output, on this screen.
    pub shown: Option<Screen>,
    pub status: i32,
    /// The status of something that went wrong: 2 where 1 says "none found".
    pub trouble: i32,
}

pub enum Fault {
    /// Nobody reads the output any more.
    Closed,
    Said(String),
    Misused(String),
}

pub type Done<T = ()> = Result<T, Fault>;

/// An error of the output: every other one is said with its file's name.
impl From<io::Error> for Fault {
    fn from(error: io::Error) -> Self {
        if error.kind() == io::ErrorKind::BrokenPipe {
            Self::Closed
        } else {
            Self::Said(format!("出力できません: {}", why(&error)))
        }
    }
}

impl From<String> for Fault {
    fn from(what: String) -> Self {
        Self::Said(what)
    }
}

/// An error in words.
pub fn why(error: &io::Error) -> String {
    use io::ErrorKind as Kind;
    match error.kind() {
        Kind::NotFound => "見つかりません",
        Kind::PermissionDenied => "許されていません",
        Kind::AlreadyExists => "もうあります",
        Kind::NotADirectory => "フォルダーではありません",
        Kind::IsADirectory => "フォルダーです",
        Kind::DirectoryNotEmpty => "空ではありません",
        Kind::ReadOnlyFilesystem => "書き込めない場所です",
        Kind::StorageFull => "空きがありません",
        Kind::InvalidData => "文字として読めません",
        _ => return error.to_string(),
    }
    .into()
}

/// A name in a message.
pub fn named(path: &(impl AsRef<OsStr> + ?Sized)) -> String {
    crate::show::name(path.as_ref())
}

/// The same with what went wrong.
pub fn about(path: &Path, error: &io::Error) -> String {
    format!("{}: {}", named(path), why(error))
}

impl Run<'_> {
    /// Says what went wrong with one of several and goes on with the others.
    pub fn complain(&mut self, what: &str) {
        self.status = self.status.max(self.trouble);
        // What was written before it stands before it.
        let _ = self.out.flush();
        let _ = writeln!(self.err, "{}: {what}", self.name);
    }

    /// Goes on after a fault that is about one of several.
    pub fn each(&mut self, done: Done) -> Done {
        match done {
            Err(Fault::Said(what)) => {
                self.complain(&what);
                Ok(())
            }
            other => other,
        }
    }
}
