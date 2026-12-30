//! What a module's checks and generated code gave, kept for the next compile
//! ([`Options::cache`]).
//!
//! A module is found again when it, everything it reaches (with the other
//! declarations of its file) and the options are the same. Its `typed` form
//! then says to others what it exports, and `checked` has the bodies that
//! are copied into other modules (inline functions) or go into their Rust
//! code; the other functions' bodies are left out of both. What it reaches is
//! compared as a whole, with the bodies.

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use serde::{Deserialize, Serialize};

use crate::ast::{self, Module, Type};
use crate::error::Warning;
use crate::CompileOutput;

/// In the output directory of a build.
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
    bincode::serialize_into(&mut w, x).expect("it can be written");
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
    data: Vec<u8>,
    index: HashMap<Key, (usize, usize)>,
    new: Vec<(Key, Vec<u8>)>,
    used: BTreeSet<Key>,
}

impl Cache {
    pub fn open(path: &Path) -> Cache {
        let data = std::fs::read(path).unwrap_or_default();
        let mut index = HashMap::new();
        if let Some(n) = data.get(..8).map(|b| u64::from_le_bytes(b.try_into().unwrap()) as usize) {
            if let Some(Ok(all)) = data.get(8..8 + n).map(bincode::deserialize::<Vec<(Key, usize, usize)>>) {
                index = all.into_iter().map(|(k, a, l)| (k, (8 + n + a, l))).collect();
            }
        }
        Cache { path: path.to_path_buf(), data, index, new: Vec::new(), used: BTreeSet::new() }
    }

    pub fn get(&mut self, key: Key) -> Option<Rc<Entry>> {
        let (at, len) = *self.index.get(&key)?;
        let entry = bincode::deserialize(self.data.get(at..at + len)?).ok()?;
        self.used.insert(key);
        Some(Rc::new(entry))
    }

    pub fn put(&mut self, key: Key, entry: &Entry) {
        self.new.push((key, bincode::serialize(entry).expect("it can be written")));
    }

    /// Writes the entries in use and the new ones.
    pub fn write(self, keep_all: bool) {
        if self.new.is_empty() {
            return;
        }
        let (mut index, mut out) = (Vec::new(), Vec::new());
        let kept = self.index.iter().filter(|(k, _)| keep_all || self.used.contains(k)).map(|(k, (a, l))| (*k, &self.data[*a..a + l]));
        for (k, b) in kept.chain(self.new.iter().map(|(k, b)| (*k, b.as_slice()))) {
            index.push((k, out.len(), b.len()));
            out.extend_from_slice(b);
        }
        let index = bincode::serialize(&index).expect("it can be written");
        let mut all = (index.len() as u64).to_le_bytes().to_vec();
        all.extend(index);
        all.extend(out);
        let new = self.path.with_extension(format!("{}", std::process::id()));
        if std::fs::write(&new, all).and_then(|_| std::fs::rename(&new, &self.path)).is_err() {
            let _ = std::fs::remove_file(&new);
        }
    }
}
