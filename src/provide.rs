//! `provide { TokenStore: App.MemoryTokens }`: the values that fill `=
//! provided` parameters and fields.
//!
//! The program's block is a module of its own, [`MODULE`], and one in the
//! project's `test/` folder is [`TEST_MODULE`], whose entries win there. Each
//! entry is a function named by its type (`SqlDatabase as Reports`), so a
//! value left out is a plain call that the compiler writes, and what nothing
//! provides is a compile error: no container runs.
//!
//! A package's block is a module in the package's namespace
//! (`Kargo.Provide@`, see [`module_of`]), and part of the package. A value
//! left out is, in this order, what the program provides, what the package
//! whose code leaves it out does, and what the package that declares the
//! parameter or field does ([`Entries::find`]). So a package never changes
//! what another one's own calls take, and means the same where it is compiled
//! on its own, for Erlang and Elixir.
//!
//! - [`assemble`], once every type is known, makes those functions, adds the
//!   structs and servers marked `provide`, and tells each `= provided` which
//!   function it calls.
//! - The type checker puts the call where the value is left out.
//! - [`check`], after the types are checked, looks for values that wait for
//!   each other.
//!
//! A value is built by each call of its function, `value <type>`. One that is
//! `once`, `scoped` or may be replaced by a test goes through the helpers of
//! [`HELPERS`], compiled into the block's module when used.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::OnceLock;

use crate::ast::*;
use crate::error::{CompileError, Span};
use crate::Tests;

/// The program's `provide { ... }` block, and the last part of a package's
/// (see [`module_of`]).
pub const MODULE: &str = "Provide@";

/// The block in the project's `test/` folder.
pub const TEST_MODULE: &str = "ProvideTest@";

/// How the variables start that hold what puts a value back (see
/// `Parser::provide_statement`).
pub const BACK: &str = "provided@";

/// The block of the package whose namespace is `namespace`.
pub fn module_of(namespace: &str) -> String {
    format!("{namespace}.{MODULE}")
}

pub fn is_block(name: &str) -> bool {
    name == TEST_MODULE || name.strip_suffix(MODULE).is_some_and(|ns| ns.is_empty() || ns.ends_with('.'))
}

/// Whether `m` gives or takes provided values (before they are known).
pub fn used(m: &Module) -> bool {
    let mut m = m.clone();
    let mut any = m.provide.marked.is_some() || !m.provide.entries.is_empty() || m.supervisor.iter().flat_map(|s| &s.children).any(|c| c.provided);
    fill_types(&mut m);
    defaults(&mut m, &mut |_, _, _, _| any = true);
    for f in &mut m.functions {
        each_expr(&mut f.body, &mut |e| any |= matches!(e.kind, ExprKind::Provide(..)));
    }
    any
}

/// Whether `e` takes a value of a block: a default, once it is known.
pub fn is_call(e: &Expr) -> bool {
    matches!(&e.kind, ExprKind::RemoteCall(m, f, _) if is_block(m) && f.starts_with(CALLED))
}

/// How the functions that give an entry's value start until the code is
/// written: `Settings` alone would hide the struct in the block.
const CALLED: &str = "provide ";
const VALUE: &str = "value ";

/// The name of function `f` of a block in the generated code: an entry's is
/// its type's.
pub fn written(f: &str) -> &str {
    f.strip_prefix(CALLED).unwrap_or(f)
}

/// Gives the functions of the block `module`, which is checked, the names
/// they have in the generated code.
pub fn name_entries(module: &mut Module) {
    for f in module.functions.iter_mut() {
        f.name = written(&f.name).to_string();
    }
}

/// What the entry `id` of block `module` is kept under at run time: its own
/// for each package.
fn kept_as(module: &str, id: &str) -> String {
    match module.strip_suffix(MODULE).and_then(|ns| ns.strip_suffix('.')) {
        Some(ns) => format!("{ns}/{id}"),
        None => id.to_string(),
    }
}

/// An entry as the parser reads it.
pub struct Written {
    pub ty: Type,
    pub value: Expr,
    pub what: ProvideEntry,
}

/// The function that holds entry `k` until [`assemble`].
pub fn entry(k: usize) -> String {
    format!("entry@{k}")
}

/// A function without parameters that returns `value`.
pub fn function(name: &str, ret: Type, value: Expr) -> Function {
    let span = value.span;
    Function {
        infer: false,
        found: false,
        visibility: Visibility::Private,
        pure: false,
        portable: false,
        native: false,
        inline: false,
        name: name.to_string(),
        type_params: Vec::new(),
        bounds: Vec::new(),
        params: Vec::new(),
        ret,
        receives: None,
        handler: None,
        clauses: Clauses::None,
        body: vec![Stmt::Return { value: Some(value), span }],
        span,
    }
}

/// What the block's module calls at run time. `once` keeps a value under a
/// lock of this node; `scoped` finds what this process provides, and
/// `tested` what the running test does, for as long as it runs. `scope` and
/// `set` provide a value and give what puts the one before it back.
const HELPERS: &str = r#"
extern module persistent_term as PotionProvidedKept {
    @no_side_effects
    unchecked function get as kept<T>(key: (#provided, atom), default: #none): (#some, T) | #none;
    @no_side_effects
    unchecked function put as keep<T>(key: (#provided, atom), value: (#some, T)): void;
    @no_side_effects
    unchecked function get as test_value<T>(key: (#provided_test, atom), default: #none): (#some, pid<void>, T) | #none;
    unchecked function put as set_test<T>(key: (#provided_test, atom), value: (#some, pid<void>, T) | #none): void;
}
extern module erlang as PotionProvidedHere {
    @no_side_effects
    unchecked function get as here<T>(key: (#provided, atom)): (#some, T) | #undefined;
    unchecked function put as put_here<T>(key: (#provided, atom), value: (#some, T) | #undefined): unknown;
    @no_side_effects
    unchecked function self as me(): pid<void>;
    @no_side_effects
    unchecked function is_process_alive as alive(p: pid<void>): bool;
    @no_side_effects
    unchecked function node as this_node(): atom;
}
extern module global as PotionProvidedLock {
    @no_side_effects
    unchecked function trans<T>(id: ((#provided, atom), pid<void>), work: () -> T, nodes: list<atom>): T;
}
module Helpers {
    function once<T>(key: atom, build: () -> T): T {
        if (const (#some, value) = PotionProvidedKept.kept<T>((#provided, key), #none)) { return value; }
        return PotionProvidedLock.trans<T>(((#provided, key), PotionProvidedHere.me()), () -> {
            if (const (#some, value) = PotionProvidedKept.kept<T>((#provided, key), #none)) { return value; }
            const value = build();
            PotionProvidedKept.keep<T>((#provided, key), (#some, value));
            return value;
        }, [PotionProvidedHere.this_node()]);
    }
    function scoped<T>(key: atom, build: () -> T): T {
        if (const (#some, value) = PotionProvidedHere.here<T>((#provided, key))) { return value; }
        return build();
    }
    function tested<T>(key: atom, build: () -> T): T {
        if (const (#some, test, value) = PotionProvidedKept.test_value<T>((#provided_test, key), #none)) {
            if (PotionProvidedHere.alive(test)) { return value; }
        }
        return build();
    }
    export function scope<T>(key: atom, value: T): Fn<void> {
        const before = PotionProvidedHere.here<T>((#provided, key));
        PotionProvidedHere.put_here<T>((#provided, key), (#some, value));
        return () -> { PotionProvidedHere.put_here<T>((#provided, key), before); };
    }
    export function set<T>(key: atom, value: T): Fn<void> {
        const before = PotionProvidedKept.test_value<T>((#provided_test, key), #none);
        PotionProvidedKept.set_test<T>((#provided_test, key), (#some, PotionProvidedHere.me(), value));
        return () -> { PotionProvidedKept.set_test<T>((#provided_test, key), before); };
    }
}
"#;

fn parsed() -> &'static Module {
    static PARSED: OnceLock<Module> = OnceLock::new();
    PARSED.get_or_init(|| crate::lexer::lex(HELPERS).and_then(crate::parser::parse_unresolved).unwrap_or_else(|e| panic!("provide helpers: {}", e.render("provide.rs", HELPERS))))
}

pub fn helpers() -> Vec<Function> {
    parsed().functions.clone()
}

pub fn externs() -> Vec<ExternModule> {
    parsed().externs.clone()
}

/// The type of each `= provided` parameter and field, now that its name is
/// known.
pub fn fill_types(module: &mut Module) {
    fn fill(d: &mut Option<Expr>, ty: &Type) {
        if let Some(Expr { kind: ExprKind::Provided(p), .. }) = d {
            p.ty = ty.clone();
        }
    }
    module.fields.iter_mut().flatten().for_each(|f| fill(&mut f.default, &f.ty));
    for f in module.functions.iter_mut().chain(module.natives.iter_mut()) {
        f.params.iter_mut().for_each(|p| fill(&mut p.default, &p.ty));
    }
}

/// A module of the program, for [`assemble`] and [`check`].
pub struct Part<'a> {
    pub module: &'a mut Module,
    /// 0 is the program itself.
    pub package: usize,
    pub lib: bool,
}

/// An error in the module of that index.
type At<T> = Result<T, (usize, CompileError)>;

/// A value some block or mark provides.
#[derive(Clone)]
struct Entry {
    /// The block's module, which has its functions.
    module: String,
    kind: ProvideKind,
    /// Where it is written: the module of the program, and the place.
    part: usize,
    owner: String,
    span: Span,
}

/// `SqlDatabase as Reports`: an entry's type and name, as errors show it and
/// its functions are named.
fn key(ty: &Type, name: Option<&str>) -> String {
    match name {
        Some(n) => format!("{} as {n}", ty.text()),
        None => ty.text(),
    }
}

/// The types a value can be provided by.
fn can_be_key(ty: &Type) -> bool {
    match ty {
        Type::Struct(..) | Type::Interface(..) | Type::Server(_) => true,
        t if t.is_kind("topic") => true,
        Type::List(t) => can_be_key(t),
        _ => false,
    }
}

const KEYS: &str = "a value is provided by the name of its type, so by a struct, an interface, a server, a topic or a list of those; put it in a struct of its own, as in `struct Port(number: int);`";

/// Whether the parameters or fields with `= provided` in `module`, or its
/// `provide` statements, ask for something.
fn defaults(module: &mut Module, f: &mut dyn FnMut(&mut Provided, bool, &str, Span)) {
    let Module { fields, functions, natives, .. } = module;
    for x in fields.iter_mut().flatten() {
        if let Some(Expr { kind: ExprKind::Provided(p), .. }) = &mut x.default {
            f(p, true, &x.name, x.span);
        }
    }
    for x in functions.iter_mut().chain(natives.iter_mut()).flat_map(|g| g.params.iter_mut()) {
        if let Some(Expr { kind: ExprKind::Provided(p), .. }) = &mut x.default {
            f(p, false, &x.name, x.span);
        }
    }
}

/// Calls `f` on each expression of `body`, also inside lambdas.
fn each_expr(body: &mut [Stmt], f: &mut dyn FnMut(&mut Expr)) {
    fn expr(e: &mut Expr, f: &mut dyn FnMut(&mut Expr)) {
        f(e);
        e.children_mut().into_iter().for_each(|c| expr(c, f));
        e.blocks_mut().into_iter().for_each(|b| each_expr(b, f));
    }
    for s in body {
        s.exprs_mut().into_iter().for_each(|e| expr(e, f));
        s.own_blocks_mut().into_iter().for_each(|b| each_expr(b, f));
    }
}

/// The servers of the supervisor at `k`, each with its path and child, from
/// the names of the supervisors around it.
fn servers<'a>(parts: &'a [Part], k: usize, path: &[String], seen: &mut Vec<usize>, out: &mut Vec<(Vec<String>, usize, &'a Child)>) {
    if seen.contains(&k) {
        return;
    }
    seen.push(k);
    for c in parts[k].module.supervisor.iter().flat_map(|s| &s.children) {
        let mut at = path.to_vec();
        match &c.supervisor {
            Some(s) => {
                if c.named {
                    at.push(c.name.clone());
                }
                if let Some(j) = parts.iter().position(|p| p.module.name == *s) {
                    servers(parts, j, &at, seen, out);
                }
            }
            None => {
                at.push(c.name.clone());
                out.push((at, k, c));
            }
        }
    }
    seen.pop();
}

/// A struct or server marked `provide`, as the value of `ty`.
struct Marked {
    ty: Type,
    /// As errors show it: `DiskCheck`, `App.MemoryTokens`.
    name: String,
    value: Expr,
    part: usize,
    span: Span,
}

/// Everything marked `provide` in `package` (0: the program itself). Only the
/// program's supervisors run in a program, so a package's servers count where
/// it is compiled on its own.
fn marked(parts: &[Part], package: usize) -> At<Vec<Marked>> {
    let mut out: Vec<Marked> = Vec::new();
    for (k, p) in parts.iter().enumerate().filter(|(_, p)| p.package == package && !p.lib) {
        let m = &*p.module;
        let Some(at) = m.provide.marked else { continue };
        let short = m.name.rsplit('.').next().unwrap_or(&m.name);
        let fail = |message: String, span: Span| Err((k, CompileError::new(message, span)));
        if m.tests.dir {
            return fail(format!("the `test/` folder marks nothing `provide`: put `{short}` in its `provide {{ ... }}` block, or in a test's"), at);
        }
        if !m.type_params.is_empty() {
            return fail(format!("`{short}` has type parameters, so `provide` before it does not say which one: put it in the `provide {{ ... }}` block, as in `Repo<User>: {short}<User>()`"), at);
        }
        if let Some(f) = m.fields.iter().flatten().find(|f| f.default.is_none()) {
            return fail(
                format!("a struct marked `provide` is built without values, so each of its fields has a default: `{}` has none (`= provided` takes it from the program too)", f.name),
                f.span,
            );
        }
        let me = Type::Struct(m.name.clone(), Vec::new());
        for ty in m.implements.iter().map(|(t, _)| t.clone()).chain([me]) {
            out.push(Marked { ty, name: m.name.clone(), value: Expr::new(ExprKind::Call(m.name.clone(), Vec::new()), at), part: k, span: at });
        }
    }
    if package > 0 {
        return Ok(out);
    }
    // The supervisors that no other one starts.
    let started: HashSet<&str> = parts.iter().flat_map(|p| p.module.supervisor.iter()).flat_map(|s| s.children.iter()).filter_map(|c| c.supervisor.as_deref()).collect();
    for (k, p) in parts.iter().enumerate().filter(|(_, p)| p.package == 0 && !p.lib && p.module.supervisor.is_some()) {
        if let Some(c) = p.module.supervisor.iter().flat_map(|s| &s.children).find(|c| c.provided && c.supervisor.is_some()) {
            return Err((k, CompileError::new(format!("`{}` is a supervisor: put `provide` before a server in it", c.name), c.span)));
        }
        if started.contains(p.module.name.as_str()) || p.module.tests.dir {
            continue;
        }
        let mut found = Vec::new();
        servers(parts, k, &[], &mut Vec::new(), &mut found);
        for (path, part, c) in found.into_iter().filter(|(_, _, c)| c.provided) {
            let mut value = Expr::new(ExprKind::Var(p.module.name.clone()), c.span);
            for step in &path {
                value = Expr::new(ExprKind::Field(Box::new(value), step.clone()), c.span);
            }
            let mut types = Vec::new();
            match &c.topic {
                Some(t) => types.push(t.clone()),
                None => {
                    // `Cache<string, int>()`: the types its entry gives.
                    let entry = format!("child@{}", c.name);
                    let args = match parts[part].module.functions.iter().find(|f| f.name == entry).map(|f| &f.ret) {
                        Some(Type::Struct(_, args)) => args.clone(),
                        _ => Vec::new(),
                    };
                    if let Some(s) = parts.iter().find(|p| p.module.name == c.ty) {
                        let given = |v: &str| s.module.type_params.iter().position(|p| p == v).and_then(|i| args.get(i).cloned());
                        types.extend(s.module.implements.iter().map(|(t, _)| t.subst(&given).unwrap_or_else(|_| t.clone())));
                    }
                    types.push(Type::Server(Box::new(Type::Struct(c.ty.clone(), args))));
                }
            }
            let name = format!("{}.{}", p.module.name, path.join("."));
            out.extend(types.into_iter().map(|ty| Marked { ty, name: name.clone(), value: value.clone(), part, span: c.span }));
        }
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(out)
}

/// The module of a block, and an entry's [`key`].
type Id = (String, String);

/// What is provided, for [`check`].
#[derive(Default)]
pub struct Provision {
    entries: BTreeMap<Id, Entry>,
}

/// What one block and the marks beside it provide, by [`key`].
#[derive(Default)]
struct Block {
    entries: BTreeMap<String, Entry>,
    /// Types with several marks and no entry: the names of what is marked.
    several: HashMap<String, Vec<String>>,
}

impl Block {
    fn find(&self, id: &str) -> Option<Found<'_>> {
        self.entries.get(id).map(Found::Entry).or_else(|| self.several.get(id).map(|n| Found::Several(n)))
    }
}

enum Found<'a> {
    Entry(&'a Entry),
    Several(&'a [String]),
}

/// Everything that is provided.
#[derive(Default)]
struct Entries {
    /// By the program, or by the block of a project's `test/` folder: these
    /// fill what any code leaves out.
    program: Block,
    /// By each package: number 0 is the project itself, when it is one.
    packages: BTreeMap<usize, Block>,
}

impl Entries {
    /// What `id` is in the code of package `caller`, for a parameter or field
    /// that package `owner` declares.
    fn find(&self, id: &str, caller: usize, owner: usize) -> Option<Found<'_>> {
        let package = |p: usize| self.packages.get(&p).and_then(|b| b.find(id));
        self.program.find(id).or_else(|| package(caller)).or_else(|| package(owner))
    }
}

/// Makes the functions of what is provided, and tells each `= provided` and
/// each `provide` statement which one it means. The types of `parts` are
/// known, and not checked yet. `is_package`: the project is a package, whose
/// block counts as one of a package also where it is compiled itself.
pub fn assemble(parts: &mut [Part], tests: Tests, is_package: bool) -> At<Provision> {
    // What is asked for: only that is made from the marks.
    let mut asked: BTreeMap<String, Type> = BTreeMap::new();
    for p in parts.iter_mut().filter(|p| !p.lib) {
        defaults(p.module, &mut |d, _, _, _| {
            asked.insert(key(&d.ty, d.name.as_deref()), d.ty.clone());
        });
        for f in p.module.functions.iter_mut() {
            each_expr(&mut f.body, &mut |e| {
                if let ExprKind::Provide(v, name) = &e.kind {
                    if let ExprKind::Typed(_, ty) = &v.kind {
                        asked.insert(key(ty, name.as_deref()), ty.clone());
                    }
                }
            });
        }
    }
    let mut blocks: Vec<usize> = (0..parts.len()).filter(|k| is_block(&parts[*k].module.name)).collect();
    // Those of `test/` win.
    blocks.sort_by_key(|k| parts[*k].module.name != TEST_MODULE);
    let mut found = Entries::default();
    let mut used: BTreeSet<usize> = BTreeSet::new();
    for &block in &blocks {
        let package = parts[block].package;
        let of_tests = parts[block].module.name == TEST_MODULE;
        let to = if of_tests || (package == 0 && !is_package) { &mut found.program } else { found.packages.entry(package).or_default() };
        block_entries(parts, block, to, tests)?;
        if !of_tests {
            used.extend(marked_entries(parts, block, &asked, to, tests)?);
        }
    }
    // Which one each `= provided` gets, in its own package and in the others.
    let callers: BTreeSet<usize> = parts.iter().filter(|p| !p.lib).map(|p| p.package).collect();
    for k in 0..parts.len() {
        if parts[k].lib {
            continue;
        }
        let owner = parts[k].module.name.rsplit('.').next().unwrap_or_default().to_string();
        let package = parts[k].package;
        let mut problem: Option<(usize, CompileError)> = None;
        defaults(parts[k].module, &mut |d, field, name, span| {
            let id = key(&d.ty, d.name.as_deref());
            let ty = d.ty.clone();
            let from = |caller: usize| match found.find(&id, caller, package) {
                Some(Found::Entry(e)) => ProvidedFrom::Entry(e.module.clone(), format!("{CALLED}{id}")),
                Some(Found::Several(names)) => ProvidedFrom::Several(names.to_vec()),
                None => ProvidedFrom::Missing(caller == 0 && is_package),
            };
            d.from = from(package);
            d.elsewhere = callers.iter().filter(|c| **c != package).map(|c| (*c, from(*c))).filter(|(_, f)| *f != d.from).collect();
            // A field that would keep a value which changes.
            for caller in [package, 0] {
                let Some(Found::Entry(e)) = found.find(&id, caller, package) else { continue };
                if !field || e.kind != ProvideKind::Scoped || problem.is_some() {
                    continue;
                }
                let start = format!("`{id}` is `scoped`: it changes while the program runs, and field `{name}` ");
                problem = Some(if package == 0 {
                    (
                        k,
                        CompileError::new(
                            format!("{start}would keep the one from when `{owner}` was built. Take it as a function's parameter (`{name}: {ty} = provided`)"),
                            span,
                        ),
                    )
                } else {
                    (e.part, CompileError::new(format!("{start}of `{owner}`, in a package, would keep the one from when it was built: provide it without `scoped`"), e.span))
                });
            }
            if !can_be_key(&ty) && problem.is_none() {
                problem = Some((k, CompileError::new(format!("a `{ty}` cannot be `provided`: {KEYS}"), span)));
            }
        });
        if let Some(problem) = problem {
            return Err(problem);
        }
    }
    // (An error in a struct that only its mark builds is shown there.)
    for k in used {
        let owner = parts[k].module.name.rsplit('.').next().unwrap_or_default().to_string();
        if parts[k].module.provide.marked.is_none() {
            continue;
        }
        let mut problem = None;
        defaults(parts[k].module, &mut |d, field, name, span| {
            if field && d.otherwise.is_none() && !matches!(d.from, ProvidedFrom::Entry(..)) {
                problem = problem.take().or(Some(CompileError::new(format!("{}, which field `{name}` of `{owner}` needs", missing(d).unwrap_or_default()), span)));
            }
        });
        if let Some(problem) = problem {
            return Err((k, problem));
        }
    }
    statements(parts, &found, is_package)?;
    // Only the helpers in use are compiled.
    for k in blocks {
        let name = parts[k].module.name.clone();
        let mut called: HashSet<String> = HashSet::new();
        for p in parts.iter_mut().filter(|p| !p.lib) {
            let here = p.module.name == name;
            for f in p.module.functions.iter_mut() {
                each_expr(&mut f.body, &mut |e| match &e.kind {
                    ExprKind::RemoteCall(m, f, _) if *m == name => drop(called.insert(f.clone())),
                    ExprKind::Call(f, _) if here => drop(called.insert(f.clone())),
                    _ => {}
                });
            }
        }
        let m = &mut *parts[k].module;
        m.functions.retain(|f| f.name.contains(' ') || called.contains(&f.name));
        let mut externs: HashSet<(String, String)> = HashSet::new();
        for f in m.functions.iter_mut() {
            each_expr(&mut f.body, &mut |e| {
                let mut e = &*e;
                if let ExprKind::TypeArgs(inner, _) = &e.kind {
                    e = inner;
                }
                if let ExprKind::RemoteCall(m, f, _) = &e.kind {
                    externs.insert((m.clone(), f.clone()));
                }
            });
        }
        for x in m.externs.iter_mut().filter(|x| x.name.starts_with("PotionProvided")) {
            x.functions.retain(|f| externs.contains(&(x.name.clone(), f.name.clone())));
        }
    }
    let blocks = std::iter::once(found.program).chain(found.packages.into_values());
    Ok(Provision { entries: blocks.flat_map(|b| b.entries).map(|(id, e)| ((e.module.clone(), id), e)).collect() })
}

/// Makes the functions of the entries written in the block at `block`.
fn block_entries(parts: &mut [Part], block: usize, to: &mut Block, tests: Tests) -> At<()> {
    // (Only the program's supervisors run: a package's servers are not there.)
    let supervisors: HashSet<String> = if parts[block].package > 0 {
        parts.iter().filter(|p| p.module.supervisor.is_some()).map(|p| p.module.name.clone()).collect()
    } else {
        HashSet::new()
    };
    let m = &mut *parts[block].module;
    let name = m.name.clone();
    let mut mine: HashMap<String, Span> = HashMap::new();
    for (k, e) in m.provide.entries.clone().into_iter().enumerate() {
        let Some(at) = m.functions.iter().position(|f| f.name == entry(k)) else { continue };
        let mut f = m.functions.remove(at);
        if !can_be_key(&f.ret) {
            return Err((block, CompileError::new(format!("`{}` cannot be provided: {KEYS}", f.ret), e.span)));
        }
        let id = key(&f.ret, e.name.as_deref());
        if let Some(first) = mine.insert(id.clone(), e.span) {
            let other = if e.name.is_some() { "take one out".to_string() } else { format!("name one, as in `{id} as Other: ...`, for `= provided Other`") };
            return Err((block, CompileError::new(format!("`{id}` is provided twice (first on line {}): {other}", first.line), e.span)));
        }
        let mut server = false;
        each_expr(&mut f.body, &mut |e| server |= matches!(&e.kind, ExprKind::Var(n) if supervisors.contains(n)));
        if server {
            continue;
        }
        f.span = e.span;
        add(m, &id, f, e.kind, tests);
        to.entries.entry(id).or_insert(Entry { module: name.clone(), kind: e.kind, part: block, owner: name.clone(), span: e.span });
    }
    Ok(())
}

/// Adds what is marked `provide` in the package of the block at `block` and
/// is asked for; gives the modules whose marks are used.
fn marked_entries(parts: &mut [Part], block: usize, asked: &BTreeMap<String, Type>, to: &mut Block, tests: Tests) -> At<BTreeSet<usize>> {
    let marks = marked(parts, parts[block].package)?;
    let mut used = BTreeSet::new();
    let span = parts[block].module.span;
    let name = parts[block].module.name.clone();
    for (id, ty) in asked {
        if to.entries.contains_key(id) || *id != ty.text() {
            continue;
        }
        let of = |t: &Type| marks.iter().filter(|m| m.ty == *t).collect::<Vec<_>>();
        let single = of(ty);
        let (value, from) = match (&single[..], ty) {
            ([], Type::List(item)) => {
                let all = of(item);
                if all.is_empty() {
                    continue;
                }
                (ExprKind::List(all.iter().map(|m| m.value.clone()).collect()), all)
            }
            ([], _) => continue,
            ([one], _) => (one.value.kind.clone(), single),
            _ => {
                to.several.insert(id.clone(), single.iter().map(|m| m.name.clone()).collect());
                continue;
            }
        };
        used.extend(from.iter().map(|m| m.part));
        let mut value = Expr::new(value, span);
        respan(&mut value, span);
        add(parts[block].module, id, function(VALUE, ty.clone(), value), ProvideKind::Each, tests);
        to.entries.insert(id.clone(), Entry { module: name.clone(), kind: ProvideKind::Each, part: from[0].part, owner: parts[from[0].part].module.name.clone(), span: from[0].span });
    }
    Ok(used)
}

/// The defaults of `sig`, a function or struct of another package, as package
/// `caller` gets them.
pub fn seen_from(sig: &mut crate::typecheck::Sig, caller: usize) {
    let fields = sig.fields.iter_mut().flatten().map(|f| &mut f.default);
    for d in sig.defaults.iter_mut().chain(fields).flatten() {
        if let ExprKind::Provided(p) = &mut d.kind {
            if let Some((_, from)) = p.elsewhere.iter().find(|(c, _)| *c == caller) {
                p.from = from.clone();
            }
        }
    }
}

/// `nothing provides `Mail`...`, for a value that is left out; `None` when
/// it is there.
pub fn missing(d: &Provided) -> Option<String> {
    let id = key(&d.ty, d.name.as_deref());
    match &d.from {
        ProvidedFrom::Unknown | ProvidedFrom::Entry(..) => None,
        ProvidedFrom::Missing(package) => {
            let whose = if *package { "package" } else { "program" };
            Some(format!("nothing provides `{id}`: give it here, or add `{id}: ...` to the {whose}'s `provide {{ ... }}` block"))
        }
        ProvidedFrom::Several(names) => {
            let names: Vec<String> = names.iter().map(|n| format!("`{n}`")).collect();
            Some(format!("{} are all marked `provide` as the `{id}`: say which one it is in the program's `provide {{ ... }}` block", names.join(" and ")))
        }
    }
}

fn respan(e: &mut Expr, span: Span) {
    e.span = span;
    e.children_mut().into_iter().for_each(|c| respan(c, span));
}

/// Puts the functions of entry `id`, whose value `value` returns, in the
/// block's module: `provide <id>`, which goes through the helpers it needs.
fn add(m: &mut Module, id: &str, mut value: Function, kind: ProvideKind, tests: Tests) {
    let mut helpers: Vec<&str> = Vec::new();
    if kind == ProvideKind::Scoped {
        helpers.push("scoped");
    }
    if tests == Tests::Run {
        helpers.push("tested");
    }
    if kind == ProvideKind::Once {
        helpers.push("once");
    }
    let kept = kept_as(&m.name, id);
    let names: Vec<String> = (0..helpers.len()).map(|i| if i == 0 { format!("{CALLED}{id}") } else { format!("{} {id}", helpers[i]) }).chain([format!("{VALUE}{id}")]).collect();
    let span = value.span;
    let at = |k| Expr::new(k, span);
    for (i, helper) in helpers.iter().enumerate() {
        let call = ExprKind::Call(helper.to_string(), vec![at(ExprKind::Atom(kept.clone())), at(ExprKind::Var(names[i + 1].clone()))]);
        let mut f = function(&names[i], value.ret.clone(), at(call));
        if i == 0 {
            f.visibility = Visibility::Export;
        }
        m.functions.push(f);
    }
    value.name = names.last().expect("one").clone();
    if helpers.is_empty() {
        value.name = format!("{CALLED}{id}");
        value.visibility = Visibility::Export;
    }
    m.functions.push(value);
}

/// `provide { Tenant: Shop(id) }` in functions: a call of the block's `scope`,
/// or `set` in a test.
fn statements(parts: &mut [Part], entries: &Entries, is_package: bool) -> At<()> {
    for (k, p) in parts.iter_mut().enumerate().filter(|(_, p)| !p.lib) {
        let mut problem: Option<(usize, CompileError)> = None;
        let package = p.package;
        let whose = if package > 0 || is_package { "package" } else { "program" };
        let owner = p.module.name.clone();
        let tests = p.module.tests.clone();
        for f in p.module.functions.iter_mut() {
            let test = tests.allowed_in(f.span.file);
            each_expr(&mut f.body, &mut |e| {
                let span = e.span;
                let ExprKind::Provide(v, name) = &mut e.kind else { return };
                let ExprKind::Typed(_, ty) = &v.kind else { return };
                let id = key(ty, name.as_deref());
                let found = match entries.find(&id, package, package) {
                    Some(Found::Entry(e)) => Some(e),
                    _ => None,
                };
                let message = match found {
                    _ if !can_be_key(ty) => format!("`{ty}` cannot be provided: {KEYS}"),
                    None if test => format!("the {whose} provides no `{id}`, so nothing asks for this one: add `{id}: ...` to the {whose}'s `provide` block, or to one in the `test/` folder"),
                    None => format!("the {whose}'s `provide` block has no `{id}`: add `{id}: scoped ...`, with the value where nothing else is provided"),
                    // (The program's entry, over a package's `scoped` one.)
                    Some(e) if !test && e.kind != ProvideKind::Scoped && package > 0 => {
                        let message = format!("package code (`{owner}`) changes `{id}` while the program runs, so mark it here: `{id}: scoped ...`");
                        problem = problem.take().or(Some((e.part, CompileError::new(message, e.span))));
                        return;
                    }
                    Some(e) if !test && e.kind != ProvideKind::Scoped => {
                        format!("`{id}` is one value for the whole {whose}: to change it here, mark it in the {whose}'s `provide` block, `{id}: scoped ...`")
                    }
                    Some(e_) => {
                        let value = std::mem::replace(&mut **v, Expr::new(ExprKind::Bool(false), span));
                        let args = vec![Expr::new(ExprKind::Atom(kept_as(&e_.module, &id)), span), value];
                        e.kind = ExprKind::RemoteCall(e_.module.clone(), if test { "set" } else { "scope" }.into(), args);
                        return;
                    }
                };
                problem = problem.take().or(Some((k, CompileError::new(message, span))));
            });
        }
        if let Some(problem) = problem {
            return Err(problem);
        }
    }
    Ok(())
}

/// After the types are checked: no value waits for itself, none that is kept
/// takes one that changes, and the block starts no server. An error comes with
/// the name of the module it is in.
pub fn check(modules: &[&Module], provision: &Provision) -> Result<(), (String, CompileError)> {
    if provision.entries.is_empty() {
        return Ok(());
    }
    let functions: HashMap<(&str, &str), (&str, &Function)> = modules.iter().flat_map(|m| m.functions.iter().map(move |f| ((m.name.as_str(), f.name.as_str()), (m.name.as_str(), f)))).collect();
    let value = |id: &str, e: &Entry| {
        let find = |start: &str| functions.get(&(e.module.as_str(), format!("{start}{id}").as_str())).map(|(_, f)| *f);
        find(VALUE).or_else(|| find(CALLED))
    };
    // The keys each value takes: written in it, and in the functions it calls.
    let mut needs: BTreeMap<&Id, Vec<Id>> = BTreeMap::new();
    for (at, e) in &provision.entries {
        let id = &at.1;
        let Some(f) = value(id, e) else { continue };
        let mut found: Vec<Id> = Vec::new();
        let mut direct: Vec<Id> = Vec::new();
        let mut started: Option<(String, Span)> = None;
        let mut todo = vec![(e.module.as_str(), f)];
        let mut seen: HashSet<*const Function> = HashSet::new();
        while let Some((module, g)) = todo.pop() {
            let mut next: Vec<(&str, &Function)> = Vec::new();
            if !seen.insert(g) {
                continue;
            }
            let own = std::ptr::eq(g, f);
            each_call(&g.body, &mut |m, name, span| {
                let m = m.unwrap_or(module);
                if is_block(m) && name.starts_with(CALLED) {
                    let id = (m.to_string(), written(name).to_string());
                    if own {
                        direct.push(id.clone());
                    }
                    found.push(id);
                    return;
                }
                let starts = matches!(name, "start" | "start_detached") && modules.iter().any(|x| x.name == m && (x.server || x.extern_server || x.supervisor.is_some()));
                if own && e.module != TEST_MODULE && starts {
                    started.get_or_insert((m.to_string(), span));
                }
                if let Some(found) = functions.get(&(m, name)) {
                    next.push(*found);
                }
            });
            todo.extend(next);
        }
        if let Some((m, span)) = started {
            let m = m.rsplit('.').next().unwrap_or(&m).to_string();
            return Err((
                e.owner.clone(),
                CompileError::new(
                    format!("this would start another `{m}` each time a `{id}` is left out: a supervisor starts it once, `supervisor App {{ {m}(); }}`, and the block gives its name, `{id}: App.{m}`"),
                    span,
                ),
            ));
        }
        if e.kind != ProvideKind::Scoped {
            if let Some((_, s)) = direct.iter().find(|d| provision.entries.get(*d).is_some_and(|x| x.kind == ProvideKind::Scoped)) {
                let message = match e.kind {
                    ProvideKind::Once => format!("`{id}` is built `once`, and `{s}`, which it takes, is `scoped`: it would keep the first one. Build it each time (`{id}: scoped ...`)"),
                    _ => format!("`{id}` takes `{s}`, which is `scoped`, so it changes too: write `{id}: scoped ...`"),
                };
                return Err((e.owner.clone(), CompileError::new(message, e.span)));
            }
        }
        needs.insert(at, found);
    }
    // A way from a value back to itself.
    fn back<'a>(at: &Id, goal: &Id, needs: &'a BTreeMap<&Id, Vec<Id>>, seen: &mut HashSet<&'a Id>) -> Option<Vec<String>> {
        for n in needs.get(at)? {
            if n == goal {
                return Some(Vec::new());
            }
            if seen.insert(n) {
                if let Some(mut path) = back(n, goal, needs, seen) {
                    path.insert(0, n.1.clone());
                    return Some(path);
                }
            }
        }
        None
    }
    for (at, e) in &provision.entries {
        let id = &at.1;
        if let Some(path) = back(at, at, &needs, &mut HashSet::new()) {
            let mut text = format!("`{id}` waits for itself: it takes ");
            for n in &path {
                text.push_str(&format!("`{n}`, which takes "));
            }
            text.push_str(&format!("`{id}`. Give one of them a value here that does not need the others"));
            return Err((e.owner.clone(), CompileError::new(text, e.span)));
        }
    }
    Ok(())
}

/// Calls `f` for each function called when `body` runs: its module (`None`:
/// the same one), its name and the place. Lambdas run later, if at all.
fn each_call(body: &[Stmt], f: &mut dyn FnMut(Option<&str>, &str, Span)) {
    fn expr(e: &Expr, f: &mut dyn FnMut(Option<&str>, &str, Span)) {
        match &e.kind {
            ExprKind::Call(name, _) => f(None, name, e.span),
            ExprKind::RemoteCall(m, name, _) => f(Some(m), name, e.span),
            ExprKind::Lambda(_) | ExprKind::SpawnBlock(..) => return,
            _ => {}
        }
        e.children().into_iter().for_each(|c| expr(c, f));
        e.blocks().into_iter().for_each(|b| each_call(b, f));
    }
    for s in body {
        s.exprs().into_iter().for_each(|e| expr(e, f));
        s.own_blocks().into_iter().for_each(|b| each_call(b, f));
    }
}
