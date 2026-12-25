//! A program in the editor can stand for several files, and for several
//! versions of them, with these comments on lines of their own:
//!
//!     // file: Till.test.potion
//!     // version 0.2
//!
//! The page shows each of them in a tab (web/app.js splits them the same way).
//! What comes first is main.potion. A version starts with its own
//! main.potion, and keeps the files of the version before that it does not
//! write; an empty main.potion is not written either.

use crate::program::Finding;
use std::collections::HashMap;
use std::path::PathBuf;

pub const MAIN: &str = "main.potion";
const MOST_FILES: usize = 20;
const MOST_VERSIONS: usize = 5;

#[derive(Debug, Default, PartialEq)]
pub struct Version {
    /// As potion.toml's `version`; none in a program without versions.
    pub name: Option<String>,
    pub files: Vec<(PathBuf, String)>,
    /// The version that wrote each file, by its place in the list.
    pub from: HashMap<PathBuf, usize>,
}

/// One file as it stands in the editor, for a page that lists them.
pub struct Piece<'a> {
    /// `Till.potion`, with its version if it has one.
    pub title: String,
    pub text: &'a str,
}

/// The files in order; nothing special in a program of only main.potion.
pub fn pieces<'a>(source: &'a str) -> Vec<Piece<'a>> {
    let versions = split(source).unwrap_or_default();
    let mut version = versions.first().and_then(|v| v.name.as_deref());
    let (mut out, mut file, mut start, mut at) = (Vec::new(), MAIN, 0, 0);
    let mut add = |file: &str, version: Option<&str>, text: &'a str| {
        if file != MAIN || !is_empty(text) {
            out.push(Piece { title: version.map_or(file.to_string(), |v| format!("{file} ({v})")), text: text.trim_matches('\n') });
        }
    };
    for line in source.split_inclusive('\n') {
        let marker = marker(line.trim_end_matches(['\r', '\n']));
        if marker.is_some() {
            add(file, version, &source[start..at]);
        }
        at += line.len();
        match marker {
            Some(Marker::File(name)) => (file, start) = (name, at),
            Some(Marker::Version(name)) => (file, version, start) = (MAIN, Some(name), at),
            None => {}
        }
    }
    add(file, version, &source[start..]);
    out
}

enum Marker<'a> {
    File(&'a str),
    Version(&'a str),
}

fn marker(line: &str) -> Option<Marker<'_>> {
    if let Some(name) = line.strip_prefix("// file: ") {
        return Some(Marker::File(name.trim()));
    }
    line.strip_prefix("// version ").map(str::trim).filter(|v| is_version(v)).map(Marker::Version)
}

/// The versions, or what is wrong and where.
pub fn split(source: &str) -> Result<Vec<Version>, Finding> {
    let mut versions = vec![Version::default()];
    let (mut file, mut start) = (MAIN.to_string(), 0);
    let lines: Vec<&str> = source.lines().collect();
    let text = |start: usize, end: usize| format!("{}\n", lines[start..end].join("\n"));
    let mut all = 0;
    for (n, line) in lines.iter().enumerate() {
        // (In the file above the line.)
        let place = (file.clone(), versions.last().unwrap().name.clone(), n + 1 - start);
        let wrong = |message: &str| Err(Finding { message: message.to_string(), file: place.0, version: place.1, line: place.2, col: 1 });
        match marker(line) {
        Some(Marker::File(name)) => {
            if !is_file_name(name) {
                return wrong("a file here is named like `Shop/Till.potion` or `schema.sql`");
            }
            put(&mut versions, &file, text(start, n));
            (file, start) = (name.to_string(), n + 1);
            all += 1;
            if all > MOST_FILES {
                return wrong("that is too many files for the tour");
            }
        }
        Some(Marker::Version(name)) => {
            put(&mut versions, &file, text(start, n));
            (file, start) = (MAIN.to_string(), n + 1);
            let last = versions.last_mut().unwrap();
            if last.files.is_empty() {
                last.name = Some(name.to_string());
                continue;
            }
            last.name.get_or_insert_with(|| "0.1".to_string());
            let (files, from) = (last.files.clone(), last.from.clone());
            versions.push(Version { name: Some(name.to_string()), files, from });
            if versions.len() > MOST_VERSIONS {
                return wrong("that is too many versions for the tour");
            }
        }
        None => {}
        }
    }
    put(&mut versions, &file, text(start, lines.len()));
    Ok(versions)
}

fn put(versions: &mut [Version], file: &str, text: String) {
    if file == MAIN && is_empty(&text) {
        return;
    }
    let version = versions.len() - 1;
    let Version { files, from, .. } = &mut versions[version];
    from.insert(file.into(), version);
    match files.iter_mut().find(|(f, _)| f.as_os_str() == file) {
        Some(f) => f.1 = text,
        None => files.push((file.into(), text)),
    }
}

/// Comments alone are no main.potion.
fn is_empty(text: &str) -> bool {
    text.lines().all(|l| l.trim().is_empty() || l.trim_start().starts_with("//"))
}

fn is_file_name(name: &str) -> bool {
    name.len() <= 80
        && (name.ends_with(".potion") || name.ends_with(".sql"))
        && name.split('/').all(|p| p.starts_with(|c: char| c.is_ascii_alphanumeric()) && p.chars().all(|c| c.is_ascii_alphanumeric() || "._-".contains(c)))
}

fn is_version(v: &str) -> bool {
    v.len() <= 20 && v.split('.').count() >= 2 && v.split('.').all(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shown(source: &str) -> Vec<(Option<String>, Vec<(String, String)>)> {
        let files = |v: Version| v.files.into_iter().map(|(p, t)| (p.display().to_string(), t)).collect();
        split(source).unwrap().into_iter().map(|v| (v.name.clone(), files(v))).collect()
    }
    fn file(name: &str, text: &str) -> (String, String) {
        (name.into(), text.into())
    }

    #[test]
    fn splits() {
        assert_eq!(shown("a\nb"), [(None, vec![file(MAIN, "a\nb\n")])]);
        assert_eq!(shown("a\n// file: B.potion\nb\n"), [(None, vec![file(MAIN, "a\n"), file("B.potion", "b\n")])]);
        assert_eq!(
            shown("a\n// file: B.potion\nb\n// version 0.2\n// file: B.potion\nc"),
            [
                (Some("0.1".into()), vec![file(MAIN, "a\n"), file("B.potion", "b\n")]),
                (Some("0.2".into()), vec![file(MAIN, "a\n"), file("B.potion", "c\n")]),
            ]
        );
        assert_eq!(shown("// version 1.0\na\n// version 1.1\nb").iter().map(|v| v.0.clone().unwrap()).collect::<Vec<_>>(), ["1.0", "1.1"]);
        let of = |source: &'static str| pieces(source).into_iter().map(|p| (p.title, p.text)).collect::<Vec<_>>();
        assert_eq!(of("a\n\n// file: B.potion\nb\n"), [(MAIN.to_string(), "a"), ("B.potion".to_string(), "b")]);
        assert_eq!(of("a\n// version 0.2\n// file: B.potion\nb"), [("main.potion (0.1)".to_string(), "a"), ("B.potion (0.2)".to_string(), "b")]);
        // Ordinary comments.
        assert_eq!(shown("// version two\n  // file: x\na").len(), 1);
        for bad in ["../a.potion", "/a.potion", "a.erl", "a//b.potion", ".a.potion"] {
            assert_eq!(split(&format!("x\n// file: {bad}\n")).unwrap_err().line, 2);
        }
    }
}
