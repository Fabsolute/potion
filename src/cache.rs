//! What a module's checks and generated code gave, kept for the next compile
//! ([`crate::Options::cache`]).
//!
//! A module is found again when it, everything it reaches (with the other
//! declarations of its file) and the options are the same. Its `typed` form
//! then says to others what it exports, and `checked` has the bodies that
//! are copied into other modules (inline functions) or go into their Rust
//! code; the other functions' bodies are left out of both. What it reaches is
//! compared as a whole, with the bodies.

use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;
use std::rc::Rc;

use serde::{Deserialize, Serialize};

use crate::ast::{self, Module, Type};
use crate::error::Warning;
use crate::CompileOutput;

/// Where results are kept.
#[derive(Debug, Clone)]
pub struct Setup {
    pub file: PathBuf,
    pub mode: Mode,
    /// What else they depend on, such as Erlang's version.
    pub also: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// The file gets what is new, and loses what this compile did not use: a
    /// project's builds.
    Last,
    /// The file gets what is new: one file for several programs.
    All,
    /// The file stays as it is.
    Fixed,
}

/// Its name in the output directory of a build.
pub const FILE: &str = ".modules";

pub type Key = u128;

/// (By a name of its own, serde does not take it for a part of the file.)
pub type Kind = &'static str;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Entry {
    /// Its types known by name, before the check.
    pub typed: Module,
    /// After the check, as the code generator gets it.
    pub checked: Module,
    /// The definitions of its recursive types.
    pub recursive: Vec<(String, Vec<String>, Type)>,
    /// The modules and structs it names.
    pub names: Vec<String>,
    pub warnings: Vec<Warning>,
    pub outputs: Vec<CompileOutput>,
    pub bodies: Vec<String>,
    /// What its functions call.
    pub calls: crate::effects::Summary,
}

pub fn kind<'de, D: serde::Deserializer<'de>>(d: D) -> Result<&'static str, D::Error> {
    let s = String::deserialize(d)?;
    Ok(["module", "struct", "server", "supervisor", "interface", "native", "runtime"].into_iter().find(|k| *k == s).unwrap_or_else(|| s.leak()))
}

struct Hasher(std::hash::DefaultHasher, std::hash::DefaultHasher);

impl std::io::Write for Hasher {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        use std::hash::Hasher as _;
        self.0.write(b);
        self.1.write(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

pub fn hash<T: Serialize + ?Sized>(x: &T) -> Key {
    use std::hash::Hasher as _;
    let mut h = Hasher(Default::default(), Default::default());
    h.1.write_u8(1);
    let mut w = std::io::BufWriter::with_capacity(1 << 14, &mut h);
    postcard::to_io(x, &mut w).expect("it can be written");
    drop(w);
    (h.0.finish() as u128) << 64 | h.1.finish() as u128
}

/// One module, for [`keys`].
pub struct Part {
    pub name: String,
    /// The declarations of a group (a file, or a `partial` one's) go together.
    pub group: usize,
    pub hash: Key,
    pub names: Vec<String>,
    /// Never found again: what it gives depends on more.
    pub never: bool,
}

/// The key of each part: of all that it reaches.
pub fn keys(parts: &[Part], common: Key) -> Vec<Option<Key>> {
    let at: HashMap<&str, usize> = parts.iter().enumerate().map(|(k, p)| (p.name.as_str(), k)).rev().collect();
    let mut groups: HashMap<usize, Vec<usize>> = HashMap::new();
    parts.iter().enumerate().for_each(|(k, p)| groups.entry(p.group).or_default().push(k));
    let next: Vec<Vec<usize>> = parts
        .iter()
        .map(|p| p.names.iter().filter_map(|n| at.get(n.as_str()).copied()).chain(groups[&p.group].iter().copied()).collect::<BTreeSet<_>>().into_iter().collect())
        .collect();
    (0..parts.len())
        .map(|k| {
            let mut seen = vec![false; parts.len()];
            seen[k] = true;
            let mut todo = vec![k];
            while let Some(i) = todo.pop() {
                if parts[i].never {
                    return None;
                }
                for &j in &next[i] {
                    if !seen[j] {
                        seen[j] = true;
                        todo.push(j);
                    }
                }
            }
            let mut all: Vec<(&str, Key)> = (0..parts.len()).filter(|i| seen[*i]).map(|i| (parts[i].name.as_str(), parts[i].hash)).collect();
            all.sort();
            Some(hash(&(common, &parts[k].name, all)))
        })
        .collect()
}

/// `m` without the bodies that only its own code needs.
pub fn slim(m: &Module) -> Module {
    let mut m = m.clone();
    if m.interface.is_some() {
        return m;
    }
    let annotated = !m.annotations.is_empty();
    for f in &mut m.functions {
        let read = annotated && f.body.len() == 1;
        if !(f.inline || f.pure || f.portable || read || f.name.starts_with(ast::EXTERN_BODY_PREFIX) || f.name == crate::comptime::TABLE) {
            f.body = Vec::new();
        }
    }
    m
}

/// The definitions of `m`'s recursive types.
pub fn recursive(m: &Module) -> Vec<(String, Vec<String>, Type)> {
    m.types
        .iter()
        .filter_map(|d| {
            let full = format!("{}.{}", m.name, d.name);
            ast::recursive_definition(&full, d.params.len()).map(|(p, t)| (full, p, t))
        })
        .collect()
}

/// The entries of a file: all of them behind an index, read one at a time.
pub struct Cache {
    path: PathBuf,
    mode: Mode,
    pub also: String,
    data: Vec<u8>,
    index: HashMap<Key, (usize, usize)>,
    new: Vec<(Key, Vec<u8>)>,
    used: BTreeSet<Key>,
}

impl Cache {
    /// A file that is missing, or is no such file, has nothing.
    pub fn open(setup: &Setup) -> Cache {
        let data = std::fs::read(&setup.file).unwrap_or_default();
        let mut index = HashMap::new();
        if let Some((head, rest)) = data.split_first_chunk::<8>() {
            let n = u64::from_le_bytes(*head) as usize;
            if let Some(Ok(all)) = rest.get(..n).map(postcard::from_bytes::<Vec<(Key, usize, usize)>>) {
                index = all.into_iter().map(|(k, at, len)| (k, ((8 + n).saturating_add(at), len))).collect();
            }
        }
        Cache { path: setup.file.clone(), mode: setup.mode, also: setup.also.clone(), data, index, new: Vec::new(), used: BTreeSet::new() }
    }

    pub fn is_fixed(&self) -> bool {
        self.mode == Mode::Fixed
    }

    pub fn get(&mut self, key: Key) -> Option<Rc<Entry>> {
        let (at, len) = *self.index.get(&key)?;
        let entry = postcard::from_bytes(self.data.get(at..at.checked_add(len)?)?).ok()?;
        self.used.insert(key);
        Some(Rc::new(entry))
    }

    pub fn put(&mut self, key: Key, entry: &Entry) {
        self.new.push((key, postcard::to_stdvec(entry).expect("it can be written")));
    }

    /// Writes the entries for the next compile. (It works the same without
    /// them, so an error is no one's to fix.)
    pub fn write(self) {
        if self.new.is_empty() {
            return;
        }
        let (mut index, mut out) = (Vec::new(), Vec::new());
        let kept = self.index.iter().filter(|(k, _)| self.mode == Mode::All || self.used.contains(k)).map(|(k, (a, l))| (*k, &self.data[*a..a + l]));
        for (k, b) in kept.chain(self.new.iter().map(|(k, b)| (*k, b.as_slice()))) {
            index.push((k, out.len(), b.len()));
            out.extend_from_slice(b);
        }
        let index = postcard::to_stdvec(&index).expect("it can be written");
        let mut all = (index.len() as u64).to_le_bytes().to_vec();
        all.extend(index);
        all.extend(out);
        // Renamed into place: another compile never reads half of it.
        let mut new = self.path.clone().into_os_string();
        new.push(format!("-{}", std::process::id()));
        let new = PathBuf::from(new);
        // (The first build has no output directory yet.)
        let _ = std::fs::create_dir_all(self.path.parent().unwrap_or(&self.path));
        if std::fs::write(&new, all).and_then(|_| std::fs::rename(&new, &self.path)).is_err() {
            let _ = std::fs::remove_file(&new);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{compile_sources_with, CompileOutput, FileError, Options};

    fn compile(source: &str, file: Option<(&std::path::Path, Mode)>) -> Result<Vec<CompileOutput>, FileError> {
        let cache = file.map(|(f, mode)| Setup { file: f.to_path_buf(), mode, also: String::new() });
        let sources = [("main.potion", source), ("Tea.potion", TEA), ("Teas.potion", TEAS)].map(|(f, t)| (PathBuf::from(f), t.to_string())).to_vec();
        compile_sources_with(sources, &[], &Options { beam_fallback: true, cache, ..Default::default() })
    }

    fn shown(result: Result<Vec<CompileOutput>, FileError>) -> String {
        match result {
            Ok(all) => all.iter().map(|o| format!("{} {} {:?} {:?}\n", o.module, o.forms, o.rust, o.render_warnings())).collect(),
            Err(e) => e.render(),
        }
    }

    const TEA: &str = "struct Tea(name: string, price: int) {
            export inline function twice(t: Tea): int -> t.price * 2;
            export pure function cost(t: Tea, n: int): int -> t.price * n;
        }";
    const TEAS: &str = "module Teas {
            export function all(): list<Tea> -> [Tea(\"Sencha\", 3)];
            export function read(text: string): Result<Tea, string> -> Json.decode<Tea>(text);
        }";
    const MAIN: &str = "module Main { export function main(): int { const unused = 1; return List.sum([t in Teas.all() -> t.twice() + t.cost(2)]); } }";

    /// Whatever the cache has seen, the compiler gives what it gives without.
    #[test]
    fn changes_no_result() {
        let dir = std::env::temp_dir().join(format!("potion-cache-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join(FILE);
        let same = |source: &str, mode| assert_eq!(shown(compile(source, Some((&file, mode)))), shown(compile(source, None)));
        compile(MAIN, None).unwrap_or_else(|e| panic!("{}", e.render()));
        same(MAIN, Mode::Last);
        let first = std::fs::read(&file).unwrap();
        same(MAIN, Mode::Last);
        assert!(std::fs::read(&file).unwrap() == first);
        // One module of the program is new, and another version of it wrong.
        same(&MAIN.replace("cost(2)", "cost(3)"), Mode::Fixed);
        same(&MAIN.replace("cost(2)", "cost(#two)"), Mode::Last);
        assert!(std::fs::read(&file).unwrap() == first);
        // `All` keeps what this program has no use for, `Last` does not.
        let entries = || Cache::open(&Setup { file: file.clone(), mode: Mode::Fixed, also: String::new() }).index.len();
        let n = entries();
        same(&MAIN.replace("cost(2)", "cost(3)"), Mode::All);
        assert_eq!(entries(), n + 1);
        same(&MAIN.replace("cost(2)", "cost(4)"), Mode::Last);
        assert_eq!(entries(), n);
        // A file that something broke.
        for broken in [&b""[..], &[255; 40], &first[..first.len() / 2], &first[..9]] {
            std::fs::write(&file, broken).unwrap();
            same(MAIN, Mode::Last);
            same(MAIN, Mode::Last);
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// One file for several programs: the second needs more declarations of a
    /// lib file than the first, and the others come without their bodies.
    #[test]
    fn gives_no_false_warnings_of_the_lib() {
        let dir = std::env::temp_dir().join(format!("potion-cache-lib-{}", std::process::id()));
        let compile = |source: &str, cached: bool| {
            let cache = cached.then(|| Setup { file: dir.join(FILE), mode: Mode::All, also: String::new() });
            shown(compile_sources_with(vec![(PathBuf::from("main.potion"), source.to_string())], &[], &Options { cache, ..Default::default() }))
        };
        for source in [
            "module Main { export function main(): Option<Date> -> Date.parse(\"2024-02-29\"); }",
            "module Main { export function main(): Result<DateTime, string> -> Json.decode<DateTime>(\"1\"); }",
        ] {
            assert!(compile(source, true) == compile(source, false), "{source}");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
