//! Project-wide view: the extern/module index and the project's files.
//!
//! With a `potion.toml` above the file, the project is its source dirs and
//! modules are found by content. Without one, the project is the file's
//! folder (recursively) and Potion modules are found as `<Name>.potion`.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

use potion::externs::{project_roots, ExternIndex, Shared};
use potion::project::Project;

thread_local! {
    /// One scan per project (keyed by its root or root dirs); dropped when
    /// a `.potion` file is saved or a `potion.toml` changes.
    static INDEXES: RefCell<HashMap<Vec<PathBuf>, ExternIndex>> = RefCell::new(HashMap::new());
    /// Module names of folders without a `potion.toml`, keyed by their roots.
    static PLAIN_MODULES: RefCell<HashMap<Vec<PathBuf>, Vec<(String, PathBuf)>>> = RefCell::new(HashMap::new());
}

/// The `potion.toml` project of `path`, if any. `Err` = the file is invalid.
pub fn toml_project(path: &Path) -> Option<Result<Project, String>> {
    // A new, unsaved file: look from its folder.
    let start = if path.exists() { path } else { path.parent()? };
    Project::find(start)
}

fn plain_roots(path: &Path) -> Vec<PathBuf> {
    let roots = project_roots(&[path], &[]);
    // The compiler gives files that are not on disk no project; in the
    // editor a new, unsaved file still belongs to its folder's project.
    match path.parent() {
        Some(dir) if roots.is_empty() && dir.is_dir() => vec![dir.to_path_buf()],
        _ => roots,
    }
}

/// The index for the file at `path` (as on disk). `Err` carries a readable
/// message when `potion.toml` is invalid.
pub fn index(path: &Path) -> Result<ExternIndex, String> {
    let (key, build): (Vec<PathBuf>, Box<dyn FnOnce() -> ExternIndex>) = match toml_project(path) {
        Some(Err(e)) => return Err(format!("invalid potion.toml: {e}")),
        Some(Ok(p)) => (vec![p.root.clone()], Box::new(move || ExternIndex::scan_project(&p))),
        None => {
            let roots = plain_roots(path);
            (roots.clone(), Box::new(move || ExternIndex::scan(&roots)))
        }
    };
    if let Some(i) = INDEXES.with(|c| c.borrow().get(&key).cloned()) {
        return Ok(i);
    }
    // A dependency that is not a package (`path = "../nope"`), as `potion build` says.
    if let Some(Ok(p)) = toml_project(path) {
        p.packages().map_err(|e| format!("invalid potion.toml: {e}"))?;
    }
    let i = build();
    INDEXES.with(|c| c.borrow_mut().insert(key, i.clone()));
    Ok(i)
}

/// Shared externs as seen from `path`, with `text` standing in for its file.
pub fn shared(path: &Path, text: &str) -> Shared {
    let Ok(index) = index(path) else { return Shared::default() };
    match potion::lexer::lex(text).and_then(potion::parser::parse) {
        Ok(module) => index.with_file(path, &module).shared(),
        Err(_) => index.shared(),
    }
}

/// Every Potion module of the project of `path`: (full name, file). In a
/// `potion.toml` project from the compiler's scan; otherwise from the
/// `namespace` and `module` lines of the folder's files.
pub fn modules(path: &Path) -> Vec<(String, PathBuf)> {
    match index(path) {
        Ok(i) if i.by_content => i.modules.clone(),
        _ => {
            let key = plain_roots(path);
            if let Some(m) = PLAIN_MODULES.with(|c| c.borrow().get(&key).cloned()) {
                return m;
            }
            let m: Vec<(String, PathBuf)> = files(path)
                .into_iter()
                .filter_map(|f| {
                    let text = std::fs::read_to_string(&f).ok()?;
                    let r = crate::resolve::resolve(&text)?;
                    // The module, and the structs at the top of the file.
                    let mut out: Vec<(String, PathBuf)> = r.module.iter().map(|(n, _)| (n.clone(), f.clone())).collect();
                    for (short, sd) in &r.structs {
                        if sd.top {
                            out.push((r.struct_full(short)?, f.clone()));
                        }
                    }
                    Some(out)
                })
                .flatten()
                .collect();
            PLAIN_MODULES.with(|c| c.borrow_mut().insert(key, m.clone()));
            m
        }
    }
}

/// The file defining Potion module `full` (such as `System.Math`).
pub fn module_file(path: &Path, full: &str) -> Option<PathBuf> {
    match index(path) {
        Ok(i) if i.by_content => i.module_files(full).first().map(|p| p.to_path_buf()),
        _ => modules(path).into_iter().find(|(n, _)| n == full).map(|(_, p)| p),
    }
}

/// Whether modules are found by content (a `potion.toml` project).
pub fn by_content(path: &Path) -> bool {
    index(path).is_ok_and(|i| i.by_content)
}

pub fn invalidate() {
    INDEXES.with(|c| c.borrow_mut().clear());
    PLAIN_MODULES.with(|c| c.borrow_mut().clear());
}

/// Every `.potion` file of the project of `path`.
pub fn files(path: &Path) -> Vec<PathBuf> {
    if let Some(Ok(p)) = toml_project(path) {
        return p.files();
    }
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else { return };
        for e in entries.flatten() {
            let p = e.path();
            let name = e.file_name().to_string_lossy().to_string();
            if p.is_dir() {
                if !(name.starts_with('.') || name == "_build" || name == "target") {
                    walk(&p, out);
                }
            } else if name.ends_with(".potion") {
                out.push(p);
            }
        }
    }
    let mut out = Vec::new();
    for r in plain_roots(path) {
        walk(&r, &mut out);
    }
    let mut seen = std::collections::HashSet::new();
    out.retain(|p| seen.insert(p.canonicalize().unwrap_or_else(|_| p.clone())));
    out.sort();
    out
}
