//! One supervisor connection, bound at launch to the job and tool names the user chose.
use alloc::{format, string::String, vec::Vec};

pub(crate) struct Session {
    job: Option<String>,
    tool: Option<String>,
    making_tool: bool,
    pub waiting: bool,
    line: Vec<u8>,
}

impl Session {
    pub fn new(kind: &str, words: &[String]) -> Result<Self, String> {
        let action = words.first().map(String::as_str).unwrap_or("");
        let make = kind == "tool" && action == "make";
        if !make && !matches!(action, "run" | "step" | "resume") {
            return Err(
                "use tool make <name> <instruction>, or (tool|service) run, step or resume".into(),
            );
        }
        let name = |index: usize, prefix: &str| -> Result<String, String> {
            let Some(key) = words.get(index) else {
                return Err("missing name".into());
            };
            if !(1..=48).contains(&key.len())
                || !key
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
            {
                return Err("names take 1 to 48 letters, digits, '_' or '-'".into());
            }
            Ok(format!("{prefix}.{key}"))
        };
        Ok(Self {
            tool: (kind == "tool").then(|| name(1, "tool")).transpose()?,
            job: (!make)
                .then(|| name(if kind == "tool" { 2 } else { 1 }, "job"))
                .transpose()?,
            making_tool: make,
            waiting: false,
            line: Vec::new(),
        })
    }

    pub fn conflicts(&self, other: &Self) -> bool {
        (self.job.is_some() && self.job == other.job)
            || ((self.making_tool || other.making_tool)
                && self.tool.is_some()
                && self.tool == other.tool)
    }

    pub fn feed(
        &mut self,
        bytes: &[u8],
        out: &mut Vec<u8>,
        mut submit: impl FnMut(&str, Option<&[u8]>) -> bool,
        mut refused: impl FnMut(),
    ) -> Result<(), &'static str> {
        for &b in bytes {
            if b != b'\n' {
                if self.line.len() == 16384 {
                    return Err("oversized service frame");
                }
                self.line.push(b);
                continue;
            }
            let row = core::mem::take(&mut self.line);
            if let Some(text) = row.strip_prefix(b"#") {
                out.extend_from_slice(text);
                out.push(b'\n');
                continue;
            }
            if self.waiting {
                return Err("service sent a second storage request before its reply");
            }
            let (slot, op) = row.split_first().ok_or("empty storage request")?;
            let name = match slot {
                b'J' => self.job.as_deref(),
                b'T' => self.tool.as_deref(),
                _ => None,
            }
            .ok_or("storage name not part of this job")?;
            let body = match op {
                b"?" => None,
                [b'=', json @ ..]
                    if (*slot == b'J' || self.making_tool)
                        && !json.is_empty()
                        && json.len() <= 4000
                        && json.is_ascii() =>
                {
                    Some(json)
                }
                _ => return Err("invalid service storage request"),
            };
            self.waiting = submit(name, body);
            if !self.waiting {
                refused();
            }
        }
        Ok(())
    }
}
