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
            (roots.clone(), Box::new(move || ExternIndex::scan(&roots, &[])))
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
    potion::forget_answers();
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
                // (not another project's folder: its modules are its own)
                if !(name.starts_with('.') || name == "_build" || name == "target" || p.join("potion.toml").is_file()) {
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

/// The warnings that the potion.toml of `path`'s project turns off.
pub fn warnings_off(path: &Path) -> Vec<potion::allow::Kind> {
    match toml_project(path) {
        Some(Ok(p)) => p.allowed,
        _ => Vec::new(),
    }
}

/// What the `sql"..."` queries of the file at `path` (with `text`, and the
/// `open` files as typed) are checked against, as `potion build` checks
/// them: the schema of its project's `[sql]` with every `extern sql` block
/// of the project declared in it; `Missing` in a project without `[sql]`.
/// A file with no query and no `extern sql` block is not checked against
/// anything (so that a broken schema file is not an error everywhere).
/// An error in a schema file or in another file's block is said at the
/// top of this file.
pub fn sql_schema(path: &Path, text: &str, open: &[(PathBuf, String)]) -> Result<potion::sql::Schema, potion::CompileError> {
    use potion::sql::Schema;
    let uses = text.contains("sql\"") || text.split("extern").skip(1).any(|rest| rest.trim_start().starts_with("sql"));
    let Some(Ok(project)) = toml_project(path).filter(|_| uses) else { return Ok(Schema::Unknown) };
    let top = |message: String, file: &Path, line: usize, col: usize| {
        let shown = file.strip_prefix(&project.root).unwrap_or(file).display().to_string();
        potion::CompileError::new(format!("{message} (in {shown}:{line}:{col})"), potion::error::Span { line: 1, col: 1, file: 0 })
    };
    let setup = project.sql_setup().map_err(|e| potion::CompileError::new(e, potion::error::Span { line: 1, col: 1, file: 0 }))?;
    // The project's `extern sql` blocks: this file's as typed.
    let same = |a: &Path, b: &Path| a == b || a.canonicalize().ok().is_some_and(|a| Some(a) == b.canonicalize().ok());
    let mut files: Vec<(PathBuf, String)> = project
        .files()
        .into_iter()
        .filter(|f| !same(f, path))
        .filter_map(|f| {
            let s = match open.iter().find(|(o, _)| same(o, &f)) {
                Some((_, s)) => s.clone(),
                None => std::fs::read_to_string(&f).ok()?,
            };
            // (only files that may have one are parsed)
            s.contains("extern").then_some((f, s))
        })
        .collect();
    files.insert(0, (path.to_path_buf(), text.to_string()));
    let mut blocks: Vec<(PathBuf, potion::ast::ExternSql)> = Vec::new();
    for (f, s) in &files {
        if let Ok(module) = potion::lexer::lex(s).and_then(potion::parser::parse) {
            blocks.extend(module.sql_externs.into_iter().map(|b| (f.clone(), b)));
        }
    }
    let Some(setup) = setup else {
        return match blocks.first() {
            Some((f, b)) if same(f, path) => Err(potion::sql::missing_extern_error(b.span)),
            _ => Ok(Schema::Missing),
        };
    };
    let mut known = potion::sql::Known::read(setup).map_err(|(file, _, e)| top(e.message, &file, e.span.line, e.span.col))?;
    // The blocks as a build reads them: each file checked, so that the
    // structs of their types are named as the file means them, with those
    // structs' interfaces (`Raw` of their `SqlValue<Raw>`). If a file does
    // not check, the structs as written (its own error is said there).
    let result = match resolved_blocks(path, &files, &blocks, open) {
        Some((resolved, structs)) => {
            let given: Vec<(&Path, &potion::ast::ExternSql)> = resolved.iter().map(|(f, b)| (f.as_path(), b)).collect();
            let sql_raw = |t: &potion::ast::Type| -> Option<potion::ast::Type> {
                let potion::ast::Type::Struct(name, args) = t else { return None };
                let sig = structs.get(name)?.get(potion::typecheck::STRUCT)?;
                sig.iface.as_ref()?.implements.iter().find_map(|(i, _)| match i {
                    potion::ast::Type::Interface(n, a) if n == potion::ast::SQL_VALUE => a.first().map(|raw| {
                        raw.subst(&|v| sig.type_params.iter().position(|p| p == v).and_then(|k| args.get(k).cloned())).unwrap_or_else(|_| raw.clone())
                    }),
                    _ => None,
                })
            };
            let types = potion::sql::Types { is_json: &potion::typecheck::is_json, sql_raw: &sql_raw };
            potion::sql::declare::declare_checked(&mut known.catalog, &given, &types).map_err(|(k, e)| (resolved[k].0.clone(), e))
        }
        None => {
            let given: Vec<(&Path, &potion::ast::ExternSql)> = blocks.iter().map(|(f, b)| (f.as_path(), b)).collect();
            potion::sql::declare::declare(&mut known.catalog, &given).map_err(|(k, e)| (blocks[k].0.clone(), e))
        }
    };
    if let Err((file, e)) = result {
        return Err(if same(&file, path) { e } else { top(e.message, &file, e.span.line, e.span.col) });
    }
    Ok(Schema::Given(std::rc::Rc::new(known)))
}

/// The `extern sql` blocks of `files` (those that have one) as the compiler
/// resolves them, and the interfaces of the modules and structs those files
/// and the blocks' structs declare; `None` when one of them does not check.
fn resolved_blocks(
    path: &Path,
    files: &[(PathBuf, String)],
    blocks: &[(PathBuf, potion::ast::ExternSql)],
    open: &[(PathBuf, String)],
) -> Option<(Vec<(PathBuf, potion::ast::ExternSql)>, potion::typecheck::Interfaces)> {
    let index = index(path).ok()?;
    let mut structs = potion::typecheck::Interfaces::new();
    let check = |f: &Path, text: &str, structs: &mut potion::typecheck::Interfaces, checked_files: &mut Vec<PathBuf>| -> Option<potion::ast::Module> {
        let others: Vec<(PathBuf, String)> = open.iter().filter(|(p, _)| p != f && potion::partial::same_group(p, f)).cloned().collect();
        let m = potion::sql::with_schema(potion::sql::Schema::Unknown, || potion::check_file_open(f, text, &others, &[], &index)).ok()?;
        for d in std::iter::once(&m).chain(&m.structs) {
            structs.extend(potion::typecheck::interfaces_of(d));
        }
        checked_files.push(f.to_path_buf());
        Some(m)
    };
    let mut checked_files: Vec<PathBuf> = Vec::new();
    let mut resolved = Vec::new();
    for (f, text) in files.iter().filter(|(f, _)| blocks.iter().any(|(b, _)| b == f)) {
        let m = check(f, text, &mut structs, &mut checked_files)?;
        for d in std::iter::once(&m).chain(&m.structs) {
            resolved.extend(d.sql_externs.iter().map(|b| (f.clone(), b.clone())));
        }
    }
    // The structs the blocks name, from their files.
    for (_, b) in &resolved {
        for t in &b.types {
            let potion::ast::Type::Struct(name, _) = &t.potion else { continue };
            if structs.contains_key(name) {
                continue;
            }
            for file in index.module_files(name) {
                if checked_files.iter().any(|c| c == file) {
                    continue;
                }
                let text = match open.iter().find(|(o, _)| o == file) {
                    Some((_, s)) => s.clone(),
                    None => std::fs::read_to_string(file).ok()?,
                };
                check(file, &text, &mut structs, &mut checked_files)?;
            }
        }
    }
    Some((resolved, structs))
}
