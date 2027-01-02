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
///
/// Parts that reach each other (a loop) have one digest: of themselves and of
/// the digests of what they reach outside the loop. Each is made once, however
/// many parts reach it.
pub fn keys(parts: &[Part], common: Key) -> Vec<Option<Key>> {
    let at: HashMap<&str, usize> = parts.iter().enumerate().map(|(k, p)| (p.name.as_str(), k)).rev().collect();
    let mut next: Vec<Vec<usize>> = parts.iter().map(|p| p.names.iter().filter_map(|n| at.get(n.as_str()).copied()).collect()).collect();
    // A group's parts reach each other: each the next one, the last the first.
    let mut groups: HashMap<usize, Vec<usize>> = HashMap::new();
    parts.iter().enumerate().for_each(|(k, p)| groups.entry(p.group).or_default().push(k));
    for g in groups.values() {
        g.iter().zip(g.iter().cycle().skip(1)).for_each(|(&a, &b)| next[a].push(b));
    }
    let loops = loops(&next);
    let mut of = vec![0; parts.len()];
    loops.iter().enumerate().for_each(|(l, all)| all.iter().for_each(|&k| of[k] = l));
    // (`None`: a part that is never found again is among what they reach.)
    let mut digests: Vec<Option<Key>> = Vec::with_capacity(loops.len());
    for (l, all) in loops.iter().enumerate() {
        let out: BTreeSet<usize> = all.iter().flat_map(|&k| &next[k]).map(|&j| of[j]).filter(|&o| o != l).collect();
        let below: Option<Vec<Key>> = out.into_iter().map(|o| digests[o]).collect();
        digests.push(below.filter(|_| !all.iter().any(|&k| parts[k].never)).map(|mut below| {
            below.sort();
            let mut own: Vec<(&str, Key)> = all.iter().map(|&k| (parts[k].name.as_str(), parts[k].hash)).collect();
            own.sort();
            hash(&(own, below))
        }));
    }
    parts.iter().zip(of).map(|(p, l)| digests[l].map(|d| hash(&(common, &p.name, d)))).collect()
}

/// The parts that reach each other, together; each after all that it reaches
/// (Tarjan's strongly connected components, without recursion: a chain of
/// modules may be long).
fn loops(next: &[Vec<usize>]) -> Vec<Vec<usize>> {
    const NEW: usize = usize::MAX;
    let (mut order, mut low, mut open) = (vec![NEW; next.len()], vec![0; next.len()], vec![false; next.len()]);
    let (mut out, mut stack, mut seen) = (Vec::new(), Vec::new(), 0);
    for start in 0..next.len() {
        if order[start] != NEW {
            continue;
        }
        // Each part on the way, and how many of its `next` are done.
        let mut way = vec![(start, 0)];
        while let Some((k, done)) = way.last_mut() {
            let k = *k;
            if *done == 0 && order[k] == NEW {
                (order[k], low[k], open[k]) = (seen, seen, true);
                seen += 1;
                stack.push(k);
            }
            if let Some(&j) = next[k].get(*done) {
                *done += 1;
                if order[j] == NEW {
                    way.push((j, 0));
                } else if open[j] {
                    low[k] = low[k].min(order[j]);
                }
                continue;
            }
            way.pop();
            if let Some((above, _)) = way.last() {
                low[*above] = low[*above].min(low[k]);
            }
            if low[k] == order[k] {
                let from = stack.iter().rposition(|&j| j == k).expect("it is open");
                let all = stack.split_off(from);
                all.iter().for_each(|&j| open[j] = false);
                out.push(all);
            }
        }
    }
    out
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
            Ok(all) => all.iter().map(|o| format!("{} {} {:?} {:?}\n", o.module, o.forms, o.rust, if o.lib { Vec::new() } else { o.render_warnings() })).collect(),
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

    /// Each kind of change in one module, seen by the modules that use it,
    /// with a cache that goes from build to build as without one.
    #[test]
    fn a_change_reaches_who_uses_it() {
        let dir = std::env::temp_dir().join(format!("potion-cache-changes-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join(FILE);
        let first = [
            ("main.potion", "module Main { export function main(): string -> \"${Shop.total(Item(\"a\", 2))} ${Shop.even(4)} ${Alone.one()}\"; }"),
            // `Shop` and `Rules` call each other.
            ("Shop.potion", "module Shop {
                export function total(i: Item): int -> Rules.twice(i.price) + Rules.LEAST + Rules.fee(i.price);
                export function even(n: int): bool -> n == 0 ? true : Rules.odd(n - 1);
                export function sum(n: int) -> n + 1;
            }"),
            ("Rules.potion", "module Rules {
                export const LEAST = 3;
                export inline function twice(n: int): int -> n * 2;
                export pure function fee(n: int): int -> part(n);
                pure function part(n: int): int -> n + 10;
                export function odd(n: int): bool -> n == 0 ? false : Shop.even(n - 1);
                @annotation<Field>
                export function hours(from: int, to: int): Hours -> Hours(from, to);
                @validates(hours)
                pure function in_order(from: int, to: int): Result<void, string> -> late(from, to) ? Error(\"wrong order\") : Ok();
                pure function late(from: int, to: int): bool -> from > to;
            }"),
            ("Hours.potion", "struct Hours(from: int, to: int);"),
            ("Item.potion", "struct Item(name: string, @Rules.hours(1, 5) price: int);"),
            ("Alone.potion", "module Alone { export function one(): int -> 1; }"),
        ];
        let build = |sources: &[(&str, String)], cached: bool| {
            let cache = cached.then(|| Setup { file: file.clone(), mode: Mode::Last, also: String::new() });
            let sources = sources.iter().map(|(f, t)| (PathBuf::from(f), t.clone())).collect();
            compile_sources_with(sources, &[], &Options { beam_fallback: true, cache, ..Default::default() })
        };
        let sources = first.map(|(f, t)| (f, t.to_string()));
        build(&sources, false).unwrap_or_else(|e| panic!("{}", e.render()));
        for (from, to, fails) in [
            ("n * 2;", "n * 20;", false),
            ("LEAST = 3", "LEAST = 30", false),
            ("n + 10;", "n + 11;", false),
            ("from > to;", "from < to;", true),
            ("sum(n: int) -> n + 1", "sum(n: int) -> \"${n}\"", false),
            ("odd(n: int): bool", "odd(n: int | string): bool", true),
            ("twice(n: int): int -> n * 2", "twice(n: int): string -> \"${n}\"", true),
            ("(from: int, to: int);", "(from: int, to: int, step: int = 1);", false),
            ("price: int);", "price: int, old: int = 0);", false),
            ("one(): int -> 1", "one(): string -> \"1\"", false),
        ] {
            let changed = sources.clone().map(|(f, t)| (f, t.replacen(from, to, 1)));
            assert!(changed != sources, "{from}");
            for now in [&sources, &changed, &sources] {
                let clean = build(now, false);
                assert_eq!(clean.is_err(), fails && now == &changed, "{from}: {}", shown(clean));
                assert_eq!(shown(build(now, true)), shown(build(now, false)), "{from}");
            }
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    fn parts(all: &[(&str, usize, Key, &[&str], bool)]) -> Vec<Part> {
        all.iter().map(|(name, group, hash, names, never)| Part { name: name.to_string(), group: *group, hash: *hash, names: names.iter().map(|n| n.to_string()).collect(), never: *never }).collect()
    }

    /// A change is in the keys of the parts that reach it, and of no others.
    #[test]
    fn keys_follow_what_is_reached() {
        // A and B call each other, C and D are in one file, X depends on more.
        let all: Vec<(&str, usize, Key, &[&str], bool)> = vec![
            ("Top", 0, 1, &["A", "Gone"], false),
            ("A", 1, 2, &["B"], false),
            ("B", 2, 3, &["A", "C"], false),
            ("C", 3, 4, &[], false),
            ("D", 3, 5, &["E"], false),
            ("E", 4, 6, &[], false),
            ("Alone", 5, 7, &[], false),
            ("X", 6, 8, &["E"], true),
            ("AboveX", 7, 9, &["X", "A"], false),
        ];
        let first = keys(&parts(&all), 0);
        let none: Vec<&str> = all.iter().zip(&first).filter(|(_, k)| k.is_none()).map(|(p, _)| p.0).collect();
        assert_eq!(none, ["X", "AboveX"]);
        let found: BTreeSet<Key> = first.iter().flatten().copied().collect();
        assert_eq!(found.len(), 7);
        for (changed, reach) in [(0, "Top"), (1, "Top A B"), (2, "Top A B"), (3, "Top A B C D"), (4, "Top A B C D"), (5, "Top A B C D E"), (6, "Alone"), (7, "")] {
            let mut new = all.clone();
            new[changed].2 = 100;
            let other: Vec<&str> = all.iter().zip(first.iter().zip(keys(&parts(&new), 0))).filter(|(_, (a, b))| *a != b).map(|(p, _)| p.0).collect();
            assert_eq!(other.join(" "), reach);
        }
        // A name that is found now.
        let mut new = all.clone();
        new.push(("Gone", 8, 10, &[], false));
        let second = keys(&parts(&new), 0);
        assert!(first[0] != second[0] && first[1..] == second[1..all.len()]);
        // The order of the files says nothing.
        let mut back = all.clone();
        back.reverse();
        let mut again = keys(&parts(&back), 0);
        again.reverse();
        assert_eq!(first, again);
        assert!(keys(&parts(&all), 1).iter().zip(&first).all(|(a, b)| a.is_none() || a != b));
    }

    /// Nothing here goes as deep as the chain is long.
    #[test]
    fn keys_of_a_long_chain() {
        let names: Vec<String> = (0..100_000).map(|k| format!("M{k}")).collect();
        let chain = |first: Key| -> Vec<Part> { (0..names.len()).map(|k| Part { name: names[k].clone(), group: k, hash: if k == 0 { first } else { k as Key }, names: k.checked_sub(1).map(|j| names[j].clone()).into_iter().collect(), never: false }).collect() };
        let (a, b) = (keys(&chain(0), 0), keys(&chain(7), 0));
        assert!(a.iter().zip(&b).all(|(a, b)| a.is_some() && a != b));
    }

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
}
