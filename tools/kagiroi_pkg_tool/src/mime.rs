//! `generate = ["mime-database"]`: shared-mime-info の XML（`usr/share/mime/packages/*.xml`）から、
//! GLib・GTK・Chromium の xdgmime が読む索引のテキストのファイルを作る（`update-mime-database` の
//! 代わり。ホストに `update-mime-database` が無いので道具の中で作る）。
//!
//! 作るもの（`usr/share/mime/` の下）: `types`、`globs2`、`globs`、`magic`、`aliases`、`subclasses`、
//! `icons`、`generic-icons`、`XMLnamespaces`、`treemagic`。
//!
//! まだ作らないもの: `mime.cache`（xdgmime は無ければテキストのファイルを読む）、型ごとの説明の XML
//! （`<media>/<subtype>.xml`。GIO の `g_content_type_get_description` が読む）、`version`。
//!
//! 行の並び: `update-mime-database` は `aliases` などを GLib のハッシュ表の順に書くので、バイト単位では
//! 同じにならない。この道具は決まった順（型の名前の順。`globs2` は重みの大きい順、同じ重みは型と
//! パターンの順。`magic` と `treemagic` は優先度の大きい順、同じ優先度は型の順）で書く。読み手は
//! `globs2` の重みと `magic` の優先度で選ぶので、並びの違いで結果は変わらない。
use crate::error::ToolError;
use crate::fsx;
use anyhow::{Context, Result, bail};
use quick_xml::XmlVersion;
use quick_xml::events::{BytesStart, Event};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

/// まだ作らないもの（報告用）。
pub const NOT_GENERATED: &[&str] = &["mime.cache", "<media>/<subtype>.xml", "version"];

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Glob {
    weight: u32,
    pattern: String,
    case_sensitive: bool,
}

#[derive(Debug, Clone, Default)]
struct Match {
    offset_start: u32,
    offset_end: u32,
    value: Vec<u8>,
    mask: Option<Vec<u8>>,
    word_size: u32,
    children: Vec<Match>,
}

#[derive(Debug, Clone, Default)]
struct TreeMatch {
    path: String,
    kind: Option<String>,
    match_case: bool,
    executable: bool,
    non_empty: bool,
    mimetype: Option<String>,
    children: Vec<TreeMatch>,
}

#[derive(Debug, Default)]
struct TypeInfo {
    globs: Vec<Glob>,
    magic: Vec<(u32, Vec<Match>)>,
    treemagic: Vec<(u32, Vec<TreeMatch>)>,
    aliases: BTreeSet<String>,
    parents: BTreeSet<String>,
    icon: Option<String>,
    generic_icon: Option<String>,
    root_xml: BTreeSet<(String, String)>,
}

fn format_error(reason: impl Into<String>) -> anyhow::Error {
    ToolError::GeneratorFailed {
        name: "mime-database".into(),
        reason: reason.into(),
    }
    .into()
}

fn attr(e: &BytesStart<'_>, key: &str) -> Result<Option<String>> {
    for a in e.attributes() {
        let a = a.map_err(|err| format_error(format!("XML の属性: {err}")))?;
        if a.key.as_ref() == key.as_bytes() {
            return Ok(Some(
                a.normalized_value(XmlVersion::Implicit1_0)
                    .map_err(|err| format_error(format!("XML の属性: {err}")))?
                    .into_owned(),
            ));
        }
    }
    Ok(None)
}

fn parse_number(text: &str) -> Option<u64> {
    let text = text.trim();
    if let Some(hex) = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        u64::from_str_radix(hex, 16).ok()
    } else if text.len() > 1 && text.starts_with('0') {
        u64::from_str_radix(&text[1..], 8).ok()
    } else {
        text.parse().ok()
    }
}

/// `string` の値の書き方（`\x41`、`\n`、`\101` などの逃がし）を解く。
fn parse_string_value(text: &str) -> Vec<u8> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'\\' || i + 1 == bytes.len() {
            out.push(bytes[i]);
            i += 1;
            continue;
        }
        i += 1;
        match bytes[i] {
            b'x' => {
                let mut value = 0u32;
                let mut n = 0;
                while n < 2 && i + 1 < bytes.len() && bytes[i + 1].is_ascii_hexdigit() {
                    value = value * 16 + (bytes[i + 1] as char).to_digit(16).unwrap();
                    i += 1;
                    n += 1;
                }
                out.push(value as u8);
                i += 1;
            }
            b'0'..=b'7' => {
                let mut value = 0u32;
                let mut n = 0;
                while n < 3 && i < bytes.len() && (b'0'..=b'7').contains(&bytes[i]) {
                    value = value * 8 + u32::from(bytes[i] - b'0');
                    i += 1;
                    n += 1;
                }
                out.push(value as u8);
            }
            b'n' => {
                out.push(b'\n');
                i += 1;
            }
            b'r' => {
                out.push(b'\r');
                i += 1;
            }
            b't' => {
                out.push(b'\t');
                i += 1;
            }
            other => {
                out.push(other);
                i += 1;
            }
        }
    }
    out
}

/// 数の値を、型の幅と並びでバイトにする。
fn number_bytes(kind: &str, value: u64) -> Option<(Vec<u8>, u32)> {
    Some(match kind {
        "byte" => (vec![value as u8], 1),
        "big16" => ((value as u16).to_be_bytes().to_vec(), 1),
        "big32" => ((value as u32).to_be_bytes().to_vec(), 1),
        "little16" => ((value as u16).to_le_bytes().to_vec(), 1),
        "little32" => ((value as u32).to_le_bytes().to_vec(), 1),
        // host の型は、update-mime-database と同じく大きい方から書き、語の大きさ（`~2`・`~4`）を
        // 付ける。読み手が自分の CPU の並びに直す。
        "host16" => ((value as u16).to_be_bytes().to_vec(), 2),
        "host32" => ((value as u32).to_be_bytes().to_vec(), 4),
        _ => return None,
    })
}

fn parse_match(e: &BytesStart<'_>) -> Result<Match> {
    let kind = attr(e, "type")?.ok_or_else(|| format_error("match に type が無い"))?;
    let offset = attr(e, "offset")?.ok_or_else(|| format_error("match に offset が無い"))?;
    let value = attr(e, "value")?.ok_or_else(|| format_error("match に value が無い"))?;
    let (start, end) = match offset.split_once(':') {
        Some((a, b)) => (a, b),
        None => (offset.as_str(), offset.as_str()),
    };
    let offset_start = parse_number(start)
        .ok_or_else(|| format_error(format!("offset が読めない: {offset}")))?
        as u32;
    let offset_end = parse_number(end)
        .ok_or_else(|| format_error(format!("offset が読めない: {offset}")))?
        as u32;
    let (bytes, word_size) = if kind == "string" {
        (parse_string_value(&value), 1)
    } else {
        let number = parse_number(&value)
            .ok_or_else(|| format_error(format!("value が読めない: {value}")))?;
        number_bytes(&kind, number)
            .ok_or_else(|| format_error(format!("知らない match の type: {kind}")))?
    };
    let mask = match attr(e, "mask")? {
        None => None,
        Some(mask) if kind == "string" => {
            let hex = mask.trim_start_matches("0x").trim_start_matches("0X");
            let mut out = Vec::new();
            let digits: Vec<u32> = hex.chars().filter_map(|c| c.to_digit(16)).collect();
            let digits = if digits.len() % 2 == 1 {
                let mut padded = vec![0];
                padded.extend(digits);
                padded
            } else {
                digits
            };
            for pair in digits.chunks(2) {
                out.push((pair[0] * 16 + pair[1]) as u8);
            }
            out.resize(bytes.len(), 0);
            Some(out)
        }
        Some(mask) => {
            let number = parse_number(&mask)
                .ok_or_else(|| format_error(format!("mask が読めない: {mask}")))?;
            Some(number_bytes(&kind, number).unwrap().0)
        }
    };
    Ok(Match {
        offset_start,
        offset_end,
        value: bytes,
        mask,
        word_size,
        children: Vec::new(),
    })
}

fn parse_treematch(e: &BytesStart<'_>) -> Result<TreeMatch> {
    let flag = |name: &str| -> Result<bool> { Ok(attr(e, name)?.as_deref() == Some("true")) };
    Ok(TreeMatch {
        path: attr(e, "path")?.ok_or_else(|| format_error("treematch に path が無い"))?,
        kind: attr(e, "type")?,
        match_case: flag("match-case")?,
        executable: flag("executable")?,
        non_empty: flag("non-empty")?,
        mimetype: attr(e, "mimetype")?,
        children: Vec::new(),
    })
}

/// 1 つの XML を読んで、型ごとの情報に足す。
fn parse_package(text: &str, db: &mut BTreeMap<String, TypeInfo>) -> Result<()> {
    let mut reader = quick_xml::Reader::from_str(text);
    let mut current: Option<String> = None;
    let mut magic: Option<(u32, Vec<Match>)> = None;
    let mut match_stack: Vec<Match> = Vec::new();
    let mut tree: Option<(u32, Vec<TreeMatch>)> = None;
    let mut tree_stack: Vec<TreeMatch> = Vec::new();
    loop {
        let event = reader
            .read_event()
            .map_err(|err| format_error(format!("XML: {err}")))?;
        let (start, empty) = match &event {
            Event::Start(e) => (Some(e.clone()), false),
            Event::Empty(e) => (Some(e.clone()), true),
            _ => (None, false),
        };
        if let Some(e) = start {
            let name = String::from_utf8_lossy(e.local_name().as_ref()).into_owned();
            match name.as_str() {
                "mime-type" => {
                    let ty = attr(&e, "type")?
                        .ok_or_else(|| format_error("mime-type に type が無い"))?;
                    db.entry(ty.clone()).or_default();
                    current = if empty { None } else { Some(ty) };
                }
                _ if current.is_none() => {}
                "glob" => {
                    let info = db.get_mut(current.as_ref().unwrap()).unwrap();
                    let weight = attr(&e, "weight")?
                        .and_then(|w| w.parse().ok())
                        .unwrap_or(50);
                    let pattern = attr(&e, "pattern")?
                        .ok_or_else(|| format_error("glob に pattern が無い"))?;
                    let case_sensitive = attr(&e, "case-sensitive")?.as_deref() == Some("true");
                    // update-mime-database（shared-mime-info 2.x）と同じく、大文字と小文字を区別しない
                    // パターンは小文字にする。区別するパターンは `:cs` の行と、もとの綴りのままの区別しない
                    // 行の 2 つを書く。同じ行が重なっても 1 つにしない（どちらも 2.x の出力に合わせる）。
                    if case_sensitive {
                        info.globs.push(Glob {
                            weight,
                            pattern: pattern.clone(),
                            case_sensitive: true,
                        });
                        info.globs.push(Glob {
                            weight,
                            pattern,
                            case_sensitive: false,
                        });
                    } else {
                        info.globs.push(Glob {
                            weight,
                            pattern: pattern.to_lowercase(),
                            case_sensitive: false,
                        });
                    }
                }
                "glob-deleteall" => db.get_mut(current.as_ref().unwrap()).unwrap().globs.clear(),
                "magic-deleteall" => db.get_mut(current.as_ref().unwrap()).unwrap().magic.clear(),
                "magic" => {
                    let priority = attr(&e, "priority")?
                        .and_then(|p| p.parse().ok())
                        .unwrap_or(50);
                    if empty {
                        db.get_mut(current.as_ref().unwrap())
                            .unwrap()
                            .magic
                            .push((priority, Vec::new()));
                    } else {
                        magic = Some((priority, Vec::new()));
                    }
                }
                "match" if magic.is_some() => {
                    let m = parse_match(&e)?;
                    if empty {
                        match match_stack.last_mut() {
                            Some(parent) => parent.children.push(m),
                            None => magic.as_mut().unwrap().1.push(m),
                        }
                    } else {
                        match_stack.push(m);
                    }
                }
                "treemagic" => {
                    let priority = attr(&e, "priority")?
                        .and_then(|p| p.parse().ok())
                        .unwrap_or(50);
                    if empty {
                        db.get_mut(current.as_ref().unwrap())
                            .unwrap()
                            .treemagic
                            .push((priority, Vec::new()));
                    } else {
                        tree = Some((priority, Vec::new()));
                    }
                }
                "treematch" if tree.is_some() => {
                    let m = parse_treematch(&e)?;
                    if empty {
                        match tree_stack.last_mut() {
                            Some(parent) => parent.children.push(m),
                            None => tree.as_mut().unwrap().1.push(m),
                        }
                    } else {
                        tree_stack.push(m);
                    }
                }
                "alias" => {
                    if let Some(ty) = attr(&e, "type")? {
                        db.get_mut(current.as_ref().unwrap())
                            .unwrap()
                            .aliases
                            .insert(ty);
                    }
                }
                "sub-class-of" => {
                    if let Some(ty) = attr(&e, "type")? {
                        db.get_mut(current.as_ref().unwrap())
                            .unwrap()
                            .parents
                            .insert(ty);
                    }
                }
                "icon" => db.get_mut(current.as_ref().unwrap()).unwrap().icon = attr(&e, "name")?,
                "generic-icon" => {
                    db.get_mut(current.as_ref().unwrap()).unwrap().generic_icon = attr(&e, "name")?
                }
                "root-XML" => {
                    if let (Some(ns), Some(local)) =
                        (attr(&e, "namespaceURI")?, attr(&e, "localName")?)
                    {
                        db.get_mut(current.as_ref().unwrap())
                            .unwrap()
                            .root_xml
                            .insert((ns, local));
                    }
                }
                _ => {}
            }
        }
        match event {
            Event::End(e) => {
                let name = String::from_utf8_lossy(e.local_name().as_ref()).into_owned();
                match name.as_str() {
                    "mime-type" => current = None,
                    "match" => {
                        if let Some(m) = match_stack.pop() {
                            match match_stack.last_mut() {
                                Some(parent) => parent.children.push(m),
                                None => magic.as_mut().unwrap().1.push(m),
                            }
                        }
                    }
                    "magic" => {
                        if let (Some(m), Some(ty)) = (magic.take(), current.as_ref()) {
                            db.get_mut(ty).unwrap().magic.push(m);
                        }
                    }
                    "treematch" => {
                        if let Some(m) = tree_stack.pop() {
                            match tree_stack.last_mut() {
                                Some(parent) => parent.children.push(m),
                                None => tree.as_mut().unwrap().1.push(m),
                            }
                        }
                    }
                    "treemagic" => {
                        if let (Some(t), Some(ty)) = (tree.take(), current.as_ref()) {
                            db.get_mut(ty).unwrap().treemagic.push(t);
                        }
                    }
                    _ => {}
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    Ok(())
}

fn header() -> String {
    "# This file was automatically generated by the\n# kagiroi-pkg mime-database generator. DO NOT EDIT!\n"
        .to_string()
}

fn write_match(out: &mut Vec<u8>, m: &Match, indent: u32) {
    if indent > 0 {
        out.extend_from_slice(indent.to_string().as_bytes());
    }
    out.push(b'>');
    out.extend_from_slice(m.offset_start.to_string().as_bytes());
    out.push(b'=');
    out.extend_from_slice(&(m.value.len() as u16).to_be_bytes());
    out.extend_from_slice(&m.value);
    if let Some(mask) = &m.mask {
        out.push(b'&');
        out.extend_from_slice(mask);
    }
    if m.word_size > 1 {
        out.push(b'~');
        out.extend_from_slice(m.word_size.to_string().as_bytes());
    }
    if m.offset_end > m.offset_start {
        out.push(b'+');
        out.extend_from_slice((m.offset_end - m.offset_start + 1).to_string().as_bytes());
    }
    out.push(b'\n');
    for child in &m.children {
        write_match(out, child, indent + 1);
    }
}

fn write_treematch(out: &mut String, m: &TreeMatch, indent: u32) {
    if indent > 0 {
        out.push_str(&indent.to_string());
    }
    out.push_str(&format!(
        ">\"{}\"={}",
        m.path,
        m.kind.as_deref().unwrap_or("any")
    ));
    if m.executable {
        out.push_str(",executable");
    }
    if m.match_case {
        out.push_str(",match-case");
    }
    if m.non_empty {
        out.push_str(",non-empty");
    }
    if let Some(mimetype) = &m.mimetype {
        out.push_str(&format!(",{mimetype}"));
    }
    out.push('\n');
    for child in &m.children {
        write_treematch(out, child, indent + 1);
    }
}

/// XML（パスと中身、パスの順で重ねる）から索引のファイルを作る。返すのは `usr/share/mime/` からの
/// 相対の名前と中身。
pub fn generate(packages: &[(String, Vec<u8>)]) -> Result<BTreeMap<String, Vec<u8>>> {
    if packages.is_empty() {
        bail!(format_error("usr/share/mime/packages の下に XML が無い"));
    }
    let mut db: BTreeMap<String, TypeInfo> = BTreeMap::new();
    for (path, bytes) in packages {
        let text = std::str::from_utf8(bytes)
            .map_err(|_| format_error(format!("{path} が UTF-8 でない")))?;
        parse_package(text, &mut db)?;
    }
    let mut out = BTreeMap::new();
    let mut types = String::new();
    for ty in db.keys() {
        types.push_str(ty);
        types.push('\n');
    }
    out.insert("types".to_string(), types.into_bytes());

    let mut globs: Vec<(u32, String, String, bool)> = Vec::new();
    for (ty, info) in &db {
        for g in &info.globs {
            globs.push((g.weight, ty.clone(), g.pattern.clone(), g.case_sensitive));
        }
    }
    globs.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2)));
    let mut globs2 = header();
    let mut legacy = header();
    for (weight, ty, pattern, cs) in &globs {
        globs2.push_str(&format!(
            "{weight}:{ty}:{pattern}{}\n",
            if *cs { ":cs" } else { "" }
        ));
        // 古い形の globs は印を書けないので、区別するパターンの行は書かない（2.x と同じ）。
        if !cs {
            legacy.push_str(&format!("{ty}:{pattern}\n"));
        }
    }
    out.insert("globs2".to_string(), globs2.into_bytes());
    out.insert("globs".to_string(), legacy.into_bytes());

    let mut magic: Vec<(u32, &String, &Vec<Match>)> = Vec::new();
    for (ty, info) in &db {
        for (priority, matches) in &info.magic {
            magic.push((*priority, ty, matches));
        }
    }
    magic.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(b.1)));
    let mut magic_bytes = b"MIME-Magic\0\n".to_vec();
    for (priority, ty, matches) in magic {
        magic_bytes.extend_from_slice(format!("[{priority}:{ty}]\n").as_bytes());
        for m in matches {
            write_match(&mut magic_bytes, m, 0);
        }
    }
    out.insert("magic".to_string(), magic_bytes);

    let mut tree: Vec<(u32, &String, &Vec<TreeMatch>)> = Vec::new();
    for (ty, info) in &db {
        for (priority, matches) in &info.treemagic {
            tree.push((*priority, ty, matches));
        }
    }
    tree.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(b.1)));
    let mut treemagic = String::from("MIME-TreeMagic\0\n");
    for (priority, ty, matches) in tree {
        treemagic.push_str(&format!("[{priority}:{ty}]\n"));
        for m in matches {
            write_treematch(&mut treemagic, m, 0);
        }
    }
    out.insert("treemagic".to_string(), treemagic.into_bytes());

    let mut aliases = String::new();
    let mut subclasses = String::new();
    let mut icons = String::new();
    let mut generic = String::new();
    let mut namespaces: BTreeSet<(String, String, String)> = BTreeSet::new();
    for (ty, info) in &db {
        for alias in &info.aliases {
            aliases.push_str(&format!("{alias} {ty}\n"));
        }
        for parent in &info.parents {
            subclasses.push_str(&format!("{ty} {parent}\n"));
        }
        if let Some(icon) = &info.icon {
            icons.push_str(&format!("{ty}:{icon}\n"));
        }
        if let Some(icon) = &info.generic_icon {
            generic.push_str(&format!("{ty}:{icon}\n"));
        }
        for (ns, local) in &info.root_xml {
            namespaces.insert((ns.clone(), local.clone(), ty.clone()));
        }
    }
    out.insert("aliases".to_string(), aliases.into_bytes());
    out.insert("subclasses".to_string(), subclasses.into_bytes());
    out.insert("icons".to_string(), icons.into_bytes());
    out.insert("generic-icons".to_string(), generic.into_bytes());
    let mut xmlns = String::new();
    for (ns, local, ty) in namespaces {
        xmlns.push_str(&format!("{ns} {local} {ty}\n"));
    }
    out.insert("XMLnamespaces".to_string(), xmlns.into_bytes());
    Ok(out)
}

/// XML の読み込みと全ファイルの書き出しが成功してから索引を公開する。
pub fn generate_directory(packages: &Path, out: &Path) -> Result<BTreeMap<String, usize>> {
    fsx::ensure_absent(out)?;
    let mut names = Vec::new();
    for entry in fs::read_dir(packages)? {
        let path = entry?.path();
        if path.extension().is_some_and(|ext| ext == "xml") {
            names.push(path);
        }
    }
    names.sort();
    let mut sources = Vec::with_capacity(names.len());
    for path in names {
        let bytes = fs::read(&path).with_context(|| format!("read {}", path.display()))?;
        sources.push((path.display().to_string(), bytes));
    }
    let files = generate(&sources)?;
    let stage = fsx::TempDir::new_in(fsx::output_parent(out), "mime")?;
    let mut sizes = BTreeMap::new();
    for (name, bytes) in files {
        fsx::write_new_file(&stage.path().join(&name), &bytes, 0o644)?;
        sizes.insert(name, bytes.len());
    }
    fsx::sync_dir(stage.path())?;
    fsx::publish_dir(stage.path(), out)?;
    Ok(sizes)
}

#[cfg(test)]
mod tests {
    use super::*;

    const XML: &str = r#"<?xml version="1.0"?>
<mime-info xmlns="http://www.freedesktop.org/standards/shared-mime-info">
  <mime-type type="application/pdf">
    <comment>PDF document</comment>
    <alias type="application/x-pdf"/>
    <generic-icon name="x-office-document"/>
    <magic priority="50">
      <match type="string" value="%PDF-" offset="0:1024"/>
    </magic>
    <glob pattern="*.pdf"/>
    <glob pattern="*.PDF" case-sensitive="true" weight="60"/>
  </mime-type>
  <mime-type type="image/png">
    <sub-class-of type="application/octet-stream"/>
    <magic priority="90">
      <match type="big32" value="0x89504e47" offset="0">
        <match type="host16" value="0x0d0a" mask="0xffff" offset="4"/>
      </match>
    </magic>
    <glob pattern="*.png"/>
    <root-XML namespaceURI="http://example.org/png" localName="png"/>
  </mime-type>
  <mime-type type="x-content/audio-dvd">
    <treemagic>
      <treematch path="AUDIO_TS/AUDIO_TS.IFO" type="file" match-case="true"/>
    </treemagic>
  </mime-type>
</mime-info>"#;

    #[test]
    fn attributes_follow_the_xml_rules() {
        // 値の中の改行とタブは空白 1 つになり、文字参照で書いたものは残る（XML 1.0 の 3.3.3）。
        let xml = "<mime-info><mime-type type=\"text/x-a\">\
                   <glob pattern=\"a\n\t&amp;&#10;&#x5b;*\"/></mime-type></mime-info>";
        let mut db = BTreeMap::new();
        parse_package(xml, &mut db).unwrap();
        assert_eq!(db["text/x-a"].globs[0].pattern, "a  &\n[*");
        // 同じ名前の属性が重なっているタグは断る。
        let twice = "<mime-info><mime-type x=\"\" x=\"\" type=\"text/x-a\"/></mime-info>";
        assert!(parse_package(twice, &mut db).is_err());
    }

    #[test]
    fn directory_generation_is_all_or_nothing() {
        let temp = tempfile::tempdir().unwrap();
        let packages = temp.path().join("packages");
        let out = temp.path().join("mime");
        fs::create_dir(&packages).unwrap();
        fs::write(packages.join("a.xml"), XML).unwrap();
        let unreadable = packages.join("b.xml");
        fs::create_dir(&unreadable).unwrap();
        assert!(generate_directory(&packages, &out).is_err());
        assert!(!out.exists());
        fs::remove_dir(&unreadable).unwrap();
        let sizes = generate_directory(&packages, &out).unwrap();
        let expected = generate(&[("a.xml".into(), XML.as_bytes().to_vec())]).unwrap();
        assert_eq!(sizes.len(), expected.len());
        for (name, bytes) in &expected {
            assert_eq!(sizes[name], bytes.len());
            assert_eq!(&fs::read(out.join(name)).unwrap(), bytes);
        }
        let err = generate_directory(&packages, &out).unwrap_err();
        assert_eq!(
            crate::error::error_code(&err),
            Some("PKG_TOOL_OUTPUT_EXISTS")
        );
        assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 2);
    }
}
