//! `partial` declarations: one `module`, `struct` or `server` split over the
//! files of a group, merged into one declaration (one BEAM module, one NIF).
//!
//! A group is a main file `User.potion` and the files `User.<part>.potion`
//! next to it. The part in the main file is the main part: for a struct or
//! server it has the parentheses (the fields) and the type parameters; every
//! other part only adds functions. Every part says `partial`, has the same
//! kind and the same namespace, and a file holds at most one part of a
//! declaration.
//!
//! Each file is lexed with its index in the group (`Span::file`), so errors
//! and line information name the part's own file. `use` lines and `extern`
//! blocks count only for their own file: `resolve` and
//! [`check_extern_calls`] look at the file of each call. The declaration's
//! `type`s, private functions and structs are visible in every part.

use crate::allow::Kind as Lint;
use std::path::{Path, PathBuf};

use crate::arity;
use crate::ast::*;
use crate::error::{CompileError, Result, Span, Warning};

/// The file name without `.potion`.
fn stem(path: &Path) -> String {
    let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    name.strip_suffix(".potion").unwrap_or(&name).to_string()
}

/// Whether `path` is a test file: `Bank.test.potion` (the test part of the
/// declaration in `Bank.potion`, or in a project's `test/` folder a module
/// of tests).
pub fn is_test_file(path: &Path) -> bool {
    let s = stem(path);
    s.split('.').count() == 2 && s.ends_with(".test")
}

/// The main file's stem of a file of a group: `User` for `User.text.potion`.
fn main_stem(path: &Path) -> String {
    stem(path).split('.').next().unwrap_or_default().to_string()
}

/// The main file of `path`'s group: `User.potion` for `User.text.potion`.
pub fn main_file(path: &Path) -> PathBuf {
    path.with_file_name(format!("{}.potion", main_stem(path)))
}

/// Whether two paths are in the same group (same folder, same main stem).
pub fn same_group(a: &Path, b: &Path) -> bool {
    group_of(a) == group_of(b)
}

/// What the files of `path`'s group have in common: their main stem and
/// folder.
pub fn group_of(path: &Path) -> (String, PathBuf) {
    let d = path.parent().filter(|d| !d.as_os_str().is_empty()).unwrap_or(Path::new("."));
    (main_stem(path), crate::disk::real(d).map_or_else(|| d.to_path_buf(), |d| d.to_path_buf()))
}

/// The declarations of `path`'s group on disk, parts merged: what another
/// file sees of the declarations `path` has. `None` if it does not compile.
pub fn read_group(path: &Path, prelude: &[TypeDecl]) -> Option<Vec<Module>> {
    // A test part adds only private functions: other files do not see it.
    let mut files: Vec<(PathBuf, String)> = group_on_disk(path)
        .into_iter()
        .filter(|p| !is_test_file(p) || p == path)
        .filter_map(|p| Some((p.clone(), std::fs::read_to_string(&p).ok()?)))
        .collect();
    order_group(&mut files);
    parse_group(&files, prelude).ok().map(|(decls, _)| decls)
}

/// The files of `path`'s group on disk: its main file (if it exists), then
/// the other `User.*.potion` files next to it, by name.
pub fn group_on_disk(path: &Path) -> Vec<PathBuf> {
    let main = main_file(path);
    let dir = match path.parent() {
        Some(d) if !d.as_os_str().is_empty() => d.to_path_buf(),
        _ => PathBuf::from("."),
    };
    let prefix = format!("{}.", main_stem(path));
    let mut others: Vec<PathBuf> = std::fs::read_dir(&dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().to_string())
        .filter(|n| n.starts_with(&prefix) && n.ends_with(".potion") && n.len() > prefix.len() + ".potion".len())
        .map(|n| path.with_file_name(n))
        .collect();
    others.sort();
    let mut out = Vec::new();
    if main.is_file() {
        out.push(main);
    }
    out.extend(others);
    if out.is_empty() {
        out.push(path.to_path_buf());
    }
    out
}

/// Sorts a group's files: the main file first, then by name.
pub fn order_group(files: &mut [(PathBuf, String)]) {
    files.sort_by_key(|(p, _)| (stem(p).contains('.'), p.clone()));
}

fn name_of(files: &[(PathBuf, String)], k: u32) -> String {
    files.get(k as usize).and_then(|(p, _)| p.file_name()).map(|n| n.to_string_lossy().to_string()).unwrap_or_default()
}

/// Where something is: `user.text.potion:3`.
fn place(files: &[(PathBuf, String)], span: Span) -> String {
    format!("{}:{}", name_of(files, span.file), span.line)
}

/// Parses the files of one group (in the order of [`order_group`]) and
/// merges their `partial` declarations. Returns every declaration of the
/// group, types resolved, and warnings. Errors carry the file in their span.
pub fn parse_group(files: &[(PathBuf, String)], prelude: &[TypeDecl]) -> Result<(Vec<Module>, Vec<Warning>)> {
    parse_group_in(files, prelude, false)
}

/// [`parse_group`], for files in a project's `test/` folder if `in_test_dir`.
pub fn parse_group_in(files: &[(PathBuf, String)], prelude: &[TypeDecl], in_test_dir: bool) -> Result<(Vec<Module>, Vec<Warning>)> {
    let mut per_file: Vec<Vec<Module>> = Vec::new();
    for (k, (path, source)) in files.iter().enumerate() {
        let tokens = crate::lexer::lex_in(source, k as u32)?;
        let mut decls = crate::parser::parse_unresolved(tokens)?.split();
        for d in &mut decls {
            crate::embed::read(d, path)?;
        }
        per_file.push(decls);
    }
    let main_name = files.first().map(|(p, _)| main_stem(p)).unwrap_or_default();
    let has_main = files.first().is_some_and(|(p, _)| !stem(p).contains('.'));
    let mut warnings = Vec::new();

    // Where each part may be.
    for (k, decls) in per_file.iter().enumerate() {
        let file = stem(&files[k].0);
        for d in decls.iter().filter(|d| d.partial) {
            if file.matches('.').count() > 1 {
                return Err(CompileError::new(
                    format!(
                        "a part of `partial {} {}` goes in `{main_name}.potion` or in `{main_name}.<part>.potion` (one word after the dot), not in `{file}.potion`",
                        d.kind(),
                        short(&d.name)
                    ),
                    d.span,
                ));
            }
        }
    }

    // Test files hold tests and private functions; tests are only there.
    for (k, decls) in per_file.iter().enumerate() {
        let file = name_of(files, k as u32);
        let test_file = is_test_file(&files[k].0);
        for d in decls {
            if !test_file {
                if let Some(t) = d.tests.blocks.first() {
                    let message = if in_test_dir {
                        format!("in `test/`, tests go in `.test.potion` files (`{}.test.potion`): `{file}` holds helpers for them", main_stem(&files[k].0))
                    } else {
                        format!(
                            "`test` blocks go in the test file `{}.test.potion`, next to `{file}`: `partial {} {} {{ test \"...\" {{ ... }} }}`",
                            main_stem(&files[k].0),
                            d.kind(),
                            short(&d.name)
                        )
                    };
                    return Err(CompileError::new(message, t.span));
                }
                continue;
            }
            let home = if in_test_dir { "a helper file of `test/`".to_string() } else { format!("`{main_name}.potion`") };
            if d.interface.is_some() || d.supervisor.is_some() || d.private_to.is_some() {
                return Err(CompileError::new(format!("a test file holds tests and private functions: this {} goes in {home}", d.kind()), d.span));
            }
            if !in_test_dir && !d.partial {
                return Err(CompileError::new(
                    format!(
                        "`{file}` holds the tests of `{main_name}.potion`: `partial {} {} {{ ... }}` (tests of several modules go in a project's `test/` folder)",
                        d.kind(),
                        short(&d.name)
                    ),
                    d.span,
                ));
            }
            if d.pure {
                return Err(CompileError::new(
                    format!("tests are ordinary code: write `{}{} {}`, without `pure`", if d.partial { "partial " } else { "" }, d.kind(), short(&d.name)),
                    d.span,
                ));
            }
            if let Some(t) = d.types.first() {
                return Err(CompileError::new(format!("a test file holds tests and private functions: type `{}` goes in {home}", t.name), t.span));
            }
            if let Some(p) = d.patterns.first() {
                return Err(CompileError::new(format!("a test file holds tests and private functions: pattern `{}` goes in {home}", p.name), p.span));
            }
            if let Some(m) = d.migrations.first() {
                return Err(CompileError::new(format!("a test file holds tests and private functions: this `migrate` block goes in {home}"), m.span));
            }
            for f in &d.functions {
                if f.visibility == Visibility::Export {
                    return Err(CompileError::new(format!("a test file holds tests and private functions: `{}` cannot be exported", f.name), f.span));
                }
                if f.handler.is_some() {
                    return Err(CompileError::new(format!("a test file holds tests and private functions: this handler goes in {home}"), f.span));
                }
            }
        }
    }

    // The partial declarations, by full name.
    let mut names: Vec<String> = Vec::new();
    for d in per_file.iter().flatten().filter(|d| d.partial) {
        if !names.contains(&d.name) {
            names.push(d.name.clone());
        }
    }
    for name in names {
        let at: Vec<(usize, usize)> = per_file
            .iter()
            .enumerate()
            .flat_map(|(k, ds)| ds.iter().enumerate().filter(|(_, d)| d.partial && d.name == name).map(move |(i, _)| (k, i)))
            .collect();
        // A test part's main part need not say `partial`.
        let main_at = at.iter().find(|(k, _)| *k == 0 && has_main).copied().or_else(|| {
            if !has_main || !at.iter().all(|&(k, _)| is_test_file(&files[k].0)) {
                return None;
            }
            per_file[0].iter().position(|m| !m.partial && m.name == name).map(|i| (0, i))
        });
        let Some((mk, mi)) = main_at else {
            let (k, i) = at[0];
            let d = &per_file[k][i];
            // The same name in another namespace, maybe.
            let other = per_file.first().filter(|_| has_main).and_then(|ds| ds.iter().find(|m| m.partial && short(&m.name) == short(&d.name)));
            let why = match other {
                Some(o) => format!(
                    "; `{main_name}.potion` has `partial {} {}`, in namespace `{}`: the parts have the same namespace",
                    o.kind(),
                    o.name,
                    o.namespace.clone().unwrap_or_default()
                ),
                None => String::new(),
            };
            return Err(CompileError::new(
                format!(
                    "`partial {} {}` in `{}` has no matching part in `{main_name}.potion`, next to it{why}",
                    d.kind(),
                    short(&d.name),
                    name_of(files, k as u32)
                ),
                d.span,
            ));
        };
        let mut main = per_file[mk][mi].clone();
        let others = at.iter().filter(|&&(k, i)| (k, i) != (mk, mi) && !is_test_file(&files[k].0)).count();
        if main.partial && others == 0 {
            warnings.push(Warning::new(Lint::LonePartial,
                format!(
                    "`partial {} {}` has no other part: the other parts go in `{main_name}.<part>.potion` files next to `{main_name}.potion`",
                    main.kind(),
                    short(&main.name)
                ),
                main.span,
            ));
        }
        let structure = main.fields.is_some() && main.supervisor.is_none();
        if structure && !main.parens {
            let kind = main.kind();
            return Err(CompileError::new(
                format!(
                    "the part of `partial {kind} {}` in `{main_name}.potion` has the parentheses, with the fields: `partial {kind} {}(name: string) {{ ... }}`{}",
                    short(&main.name),
                    short(&main.name),
                    if main.server { " (`()` for a server without state)" } else { "" }
                ),
                main.span,
            ));
        }
        let mut all_pure = main.pure;
        for &(k, i) in at.iter().filter(|&&p| p != (mk, mi)) {
            let part = per_file[k][i].clone();
            if part.kind() != main.kind() {
                return Err(CompileError::new(
                    format!(
                        "this part of `{}` is a {}, but the part in {} is a {}: every part has the same kind",
                        short(&part.name),
                        part.kind(),
                        place(files, main.span),
                        main.kind()
                    ),
                    part.span,
                ));
            }
            if part.parens {
                return Err(CompileError::new(
                    format!(
                        "only the part in `{main_name}.potion` has the parentheses (the fields): write `partial {} {} {{ ... }}` here",
                        part.kind(),
                        short(&part.name)
                    ),
                    part.span,
                ));
            }
            if !part.type_params.is_empty() {
                return Err(CompileError::new(
                    format!("only the part in `{main_name}.potion` has the type parameters: write `partial {} {} {{ ... }}` here", part.kind(), short(&part.name)),
                    part.span,
                ));
            }
            if is_test_file(&files[k].0) {
                main.tests.part = Some(k as u32);
                main.tests.blocks.extend(part.tests.blocks);
            } else {
                all_pure &= part.pure;
            }
            // The documentation of each part: the part's own goes to the
            // declaration (not a test part's).
            for (span, text) in part.docs.items {
                if span != part.span {
                    main.docs.items.push((span, text));
                } else if !is_test_file(&files[k].0) {
                    main.docs.items.push((main.span, text));
                }
            }
            main.docs.stray.extend(part.docs.stray);
            main.docs.deep.extend(part.docs.deep);
            for m in part.migrations {
                if let Some(prev) = main.migrations.iter().find(|p| p.from == m.from && p.to == m.to) {
                    return Err(CompileError::new(format!("`migrate {} to {}` is also in {}: a pair of versions has one block", m.from, m.to, place(files, prev.span)), m.span));
                }
                main.migrations.push(m);
            }
            for f in part.functions {
                if let Some(prev) = main.functions.iter().find(|g| g.name == f.name && arity::overlap(arity::range(g), arity::range(&f)).is_some()) {
                    return Err(CompileError::new(
                        format!("function `{}` is also defined in {}: a function is defined once in all parts", f.name, place(files, prev.span)),
                        f.span,
                    ));
                }
                main.functions.push(f);
            }
            for t in part.types {
                if let Some(prev) = main.types.iter().find(|u| u.clash(&t).is_some()) {
                    let what = match t.clash(prev) {
                        Some(n @ 1..) => format!(" with {n} type argument{}", if n == 1 { "" } else { "s" }),
                        _ => String::new(),
                    };
                    return Err(CompileError::new(format!("type `{}`{what} is also defined in {}", t.name, place(files, prev.span)), t.span));
                }
                main.types.push(t);
            }
            for p in part.patterns {
                if let Some(prev) = main.patterns.iter().find(|q| q.name == p.name && q.params.len() == p.params.len()) {
                    return Err(CompileError::new(format!("pattern `{}` is also declared in {}", p.name, place(files, prev.span)), p.span));
                }
                main.patterns.push(p);
            }
            main.private_structs.extend(part.private_structs);
            main.uses.extend(part.uses);
            main.annotations.extend(part.annotations);
            main.allows.extend(part.allows);
            main.consts.extend(part.consts);
            for e in part.externs {
                if let Some(prev) = main.externs.iter().find(|x| x.name == e.name) {
                    if prev.beam_name() != e.beam_name() {
                        return Err(CompileError::new(
                            format!("extern module `{}` is `{}` here, but `{}` in {}", e.name, e.beam_name(), prev.beam_name(), place(files, prev.span)),
                            e.span,
                        ));
                    }
                    for f in &e.functions {
                        let other = main.externs.iter().filter(|x| x.name == e.name).flat_map(|x| &x.functions).find(|g| g.name == f.name && g.params.len() == f.params.len());
                        if let Some(g) = other {
                            let sig = |x: &ExternFunction| (x.params.iter().map(|p| p.ty.clone()).collect::<Vec<_>>(), x.ret.clone(), x.target.clone());
                            if sig(g) != sig(f) {
                                return Err(CompileError::new(
                                    format!("extern function `{}.{}` is declared differently in {}", e.name, f.name, place(files, g.span)),
                                    f.span,
                                ));
                            }
                        }
                    }
                }
                main.externs.push(e);
            }
            main.sql_externs.extend(part.sql_externs);
            per_file[k].remove(i);
        }
        main.pure = all_pure;
        per_file[mk][mi] = main;
    }

    let parts: Vec<PathBuf> = if files.len() > 1 { files.iter().map(|(p, _)| p.clone()).collect() } else { Vec::new() };
    let mut out = Vec::new();
    for mut d in per_file.into_iter().flatten() {
        crate::parser::resolve_types(&mut d, prelude)?;
        d.parts = parts.clone();
        d.tests.dir = in_test_dir;
        out.push(d);
    }
    Ok((out, warnings))
}

/// The test file of the declarations in `path`: `Bank.test.potion` for `Bank.potion`.
pub fn test_file_of(path: &Path) -> PathBuf {
    path.with_file_name(format!("{}.test.potion", main_stem(path)))
}

/// The functions of `module` that the test file next to `path` calls, as
/// well as it can be read (when the test files are left out of a build: an
/// error in it is no error of the build).
pub fn test_file_calls(path: &Path, module: &str) -> Vec<String> {
    let file = test_file_of(path);
    let Ok(source) = std::fs::read_to_string(&file) else {
        return Vec::new();
    };
    let Ok(parsed) = crate::lexer::lex(&source).and_then(crate::parser::parse_unresolved) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for d in parsed.split().into_iter().filter(|d| d.name == module || short(&d.name) == short(module)) {
        for f in &d.functions {
            f.body.iter().for_each(|s| crate::typecheck::local_calls_stmt(s, &d.name, &mut out));
        }
        crate::consts::named_in(&d, &mut out);
    }
    out.sort();
    out.dedup();
    out
}

/// The functions of a test part (its tests and private functions) are only
/// for its tests: the other parts cannot call them.
pub fn check_test_calls(module: &Module) -> Result<()> {
    let Some(part) = module.tests.part else {
        return Ok(());
    };
    // (A name the other parts have too, with other arguments, may be theirs.)
    let has = |name: &str, tests: bool| module.functions.iter().any(|g| (g.span.file == part) == tests && arity::plain(&g.name) == name);
    let file = module.parts.get(part as usize).and_then(|p| p.file_name()).map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    for f in module.functions.iter().filter(|f| f.span.file != part) {
        for s in &f.body {
            let mut calls = Vec::new();
            crate::typecheck::local_calls_stmt(s, &module.name, &mut calls);
            if let Some(name) = calls.iter().find(|c| has(c, true) && !has(c, false)) {
                return Err(CompileError::new(format!("`{name}` is a function of the test file `{file}`: only its tests can use it"), s.span()));
            }
        }
    }
    Ok(())
}

fn short(name: &str) -> &str {
    name.rsplit('.').next().unwrap_or(name)
}

/// In a merged declaration, a call of an extern module needs a declaration
/// of that function in the call's own file (or a shared one): extern blocks
/// count only for their own file. `shared` says whether a shared extern
/// module has the function. Run after `resolve` (Potion modules then have
/// full names).
pub fn check_extern_calls(module: &Module, shared: &dyn Fn(&str, &str) -> bool) -> Result<()> {
    if module.parts.is_empty() || !module.externs.iter().any(|e| e.span.file != 0) && module.functions.iter().all(|f| f.span.file == 0) {
        return Ok(());
    }
    let declared = |m: &str, f: &str, file: u32| module.externs.iter().any(|e| e.name == m && e.span.file == file && e.functions.iter().any(|g| g.name == f));
    let somewhere = |m: &str, f: &str| module.externs.iter().find(|e| e.name == m && e.functions.iter().any(|g| g.name == f)).map(|e| e.span);
    let mut err = None;
    let mut check = |m: &str, f: &str, span: Span| {
        if err.is_some() || m.contains('.') {
            return;
        }
        if let Some(at) = somewhere(m, f) {
            if !declared(m, f, span.file) && !shared(m, f) {
                let file = module.parts.get(at.file as usize).and_then(|p| p.file_name()).map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
                err = Some(CompileError::new(
                    format!("`{m}.{f}` is declared in the extern block of {file}:{}, which counts only for that file: declare it in this file too", at.line),
                    span,
                ));
            }
        }
    };
    fn walk_expr(e: &Expr, check: &mut dyn FnMut(&str, &str, Span)) {
        if let ExprKind::RemoteCall(m, f, _) | ExprKind::FnRef(m, f) = &e.kind {
            check(m, f, e.span);
        }
        e.children().into_iter().for_each(|c| walk_expr(c, check));
    }
    fn walk(s: &Stmt, check: &mut dyn FnMut(&str, &str, Span)) {
        s.exprs().into_iter().for_each(|e| walk_expr(e, check));
        s.blocks().into_iter().flatten().for_each(|s| walk(s, check));
    }
    for f in &module.functions {
        f.body.iter().for_each(|s| walk(s, &mut check));
    }
    match err {
        Some(e) => Err(e),
        None => Ok(()),
    }
}
