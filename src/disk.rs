//! What the compiler asks the disk again and again, kept while one program is
//! compiled: where a path leads, and what a file declares. Each file is
//! compared with every other one, and each name a module uses may be in
//! several files.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;

#[derive(Default)]
struct Seen {
    /// How many [`Keep`]s there are: nothing is kept without one.
    keeping: usize,
    real: HashMap<PathBuf, Option<Rc<PathBuf>>>,
    declared: HashMap<PathBuf, Option<Rc<Vec<String>>>>,
    /// What the files being compiled declare, by where they really are.
    given: HashMap<PathBuf, Rc<Vec<String>>>,
}

thread_local! {
    static SEEN: RefCell<Seen> = Default::default();
}

/// While it lives, this thread asks the disk each thing once.
pub struct Keep(());

pub fn keep() -> Keep {
    SEEN.with(|s| s.borrow_mut().keeping += 1);
    Keep(())
}

impl Drop for Keep {
    fn drop(&mut self) {
        SEEN.with(|s| {
            let mut s = s.borrow_mut();
            s.keeping -= 1;
            if s.keeping == 0 {
                *s = Seen::default();
            }
        });
    }
}

fn once<T: Clone>(path: &Path, map: fn(&mut Seen) -> &mut HashMap<PathBuf, T>, ask: fn(&Path) -> T) -> T {
    if let Some(known) = SEEN.with(|s| map(&mut s.borrow_mut()).get(path).cloned()) {
        return known;
    }
    let answer = ask(path);
    SEEN.with(|s| {
        let mut s = s.borrow_mut();
        if s.keeping > 0 {
            map(&mut s).insert(path.to_path_buf(), answer.clone());
        }
    });
    answer
}

/// The path without links, `.` and `..`; `None` if nothing is there.
pub fn real(path: &Path) -> Option<Rc<PathBuf>> {
    once(path, |s| &mut s.real, |p| p.canonicalize().ok().map(Rc::new))
}

/// Whether both paths lead to one file or folder.
pub fn same(a: &Path, b: &Path) -> bool {
    a == b || matches!((real(a), real(b)), (Some(x), Some(y)) if x == y)
}

/// The full names of the module and structs that the file at `path` declares;
/// `None` if there is no file of exactly that name, or it cannot be parsed.
pub fn declared(path: &Path) -> Option<Rc<Vec<String>>> {
    once(path, |s| &mut s.declared, |p| {
        if !exact_file(p) {
            return None;
        }
        if let Some(known) = real(p).and_then(|r| SEEN.with(|s| s.borrow().given.get(&*r).cloned())) {
            return Some(known);
        }
        let module = crate::lexer::lex(&std::fs::read_to_string(p).ok()?).and_then(crate::parser::parse).ok()?;
        Some(Rc::new(std::iter::once(module.name).chain(module.structs.into_iter().map(|s| s.name)).collect()))
    })
}

/// The file at `path`, which was parsed, declares `names`; if `text` is what
/// the disk has (an editor's text may not be saved yet).
pub fn declares(path: &Path, text: &str, names: Vec<String>) {
    let Some(at) = real(path).filter(|_| std::fs::read_to_string(path).is_ok_and(|t| t == text)) else { return };
    SEEN.with(|s| {
        let mut s = s.borrow_mut();
        if s.keeping > 0 {
            s.given.insert(at.to_path_buf(), Rc::new(names));
        }
    });
}

/// `path` is a file whose name has exactly this spelling.
pub fn exact_file(path: &Path) -> bool {
    if !path.is_file() {
        return false;
    }
    let (Some(dir), Some(name)) = (path.parent(), path.file_name()) else { return false };
    let dir = if dir.as_os_str().is_empty() { Path::new(".") } else { dir };
    std::fs::read_dir(dir).is_ok_and(|entries| entries.flatten().any(|e| e.file_name() == name))
}
