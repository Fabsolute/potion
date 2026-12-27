//! `provide { TokenStore: App.MemoryTokens }`: the values that fill `=
//! provided` parameters and fields.
//!
//! The program's block is a module of its own, [`MODULE`], and one in the
//! project's `test/` folder is [`TEST_MODULE`], whose entries win there. Each
//! entry is a function `provide <type>` (`provide SqlDatabase as Reports`),
//! so a value left out is a plain call that the compiler writes, and what
//! nothing provides is a compile error: no container runs.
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

/// The program's `provide { ... }` block.
pub const MODULE: &str = "Provide@";

/// The block in the project's `test/` folder.
pub const TEST_MODULE: &str = "ProvideTest@";

/// How the variables start that hold what puts a value back (see
/// `Parser::provide_statement`).
pub const BACK: &str = "provided@";

pub fn is_block(name: &str) -> bool {
    name == MODULE || name == TEST_MODULE
}

/// Whether `e` takes a value of a block: a default, once it is known.
pub fn is_call(e: &Expr) -> bool {
    matches!(&e.kind, ExprKind::RemoteCall(m, f, _) if is_block(m) && f.starts_with(CALLED))
}

const CALLED: &str = "provide ";
const VALUE: &str = "value ";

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
    unchecked function get as kept<T>(key: (#provided, atom), default: #none): (#some, T) | #none;
    unchecked function put as keep<T>(key: (#provided, atom), value: (#some, T)): void;
    unchecked function get as test_value<T>(key: (#provided_test, atom), default: #none): (#some, pid<void>, T) | #none;
    unchecked function put as set_test<T>(key: (#provided_test, atom), value: (#some, pid<void>, T) | #none): void;
}
extern module erlang as PotionProvidedHere {
    unchecked function get as here<T>(key: (#provided, atom)): (#some, T) | #undefined;
    unchecked function put as put_here<T>(key: (#provided, atom), value: (#some, T) | #undefined): unknown;
    unchecked function self as me(): pid<void>;
    unchecked function is_process_alive as alive(p: pid<void>): bool;
    unchecked function node as this_node(): atom;
}
extern module global as PotionProvidedLock {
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
        Some(n) => format!("{ty} as {n}"),
        None => ty.to_string(),
    }
}

/// The types a value can be provided by.
fn can_be_key(ty: &Type) -> bool {
    match ty {
        Type::Struct(..) | Type::Interface(..) | Type::Server(_) => true,
        Type::Native(n, _) => n == "Topic",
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

/// Everything marked `provide` in the program itself.
fn marked(parts: &[Part]) -> At<Vec<Marked>> {
    let mut out: Vec<Marked> = Vec::new();
    for (k, p) in parts.iter().enumerate().filter(|(_, p)| p.package == 0 && !p.lib) {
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
                    if let Some(s) = parts.iter().find(|p| p.module.name == c.ty) {
                        types.extend(s.module.implements.iter().map(|(t, _)| t.clone()));
                    }
                    types.push(Type::Server(Box::new(Type::Struct(c.ty.clone(), Vec::new()))));
                }
            }
            let name = format!("{}.{}", p.module.name, path.join("."));
            out.extend(types.into_iter().map(|ty| Marked { ty, name: name.clone(), value: value.clone(), part, span: c.span }));
        }
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(out)
}

/// What the program provides, for [`check`].
#[derive(Default)]
pub struct Provision {
    entries: BTreeMap<String, Entry>,
}

/// Makes the functions of what is provided, and tells each `= provided` and
/// each `provide` statement which one it means. The types of `parts` are
/// known, and not checked yet.
pub fn assemble(parts: &mut [Part], tests: Tests) -> At<Provision> {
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
    let blocks: Vec<usize> = (0..parts.len()).filter(|k| is_block(&parts[*k].module.name)).collect();
    let mut entries: BTreeMap<String, Entry> = BTreeMap::new();
    // The blocks' entries. Those of `test/` win.
    for name in [TEST_MODULE, MODULE] {
        let Some(&part) = blocks.iter().find(|k| parts[**k].module.name == name) else { continue };
        let m = &mut *parts[part].module;
        let mut mine: HashMap<String, Span> = HashMap::new();
        for (k, e) in m.provide.entries.clone().into_iter().enumerate() {
            let Some(at) = m.functions.iter().position(|f| f.name == entry(k)) else { continue };
            let mut f = m.functions.remove(at);
            if !can_be_key(&f.ret) {
                return Err((part, CompileError::new(format!("`{}` cannot be provided: {KEYS}", f.ret), e.span)));
            }
            let id = key(&f.ret, e.name.as_deref());
            if let Some(first) = mine.insert(id.clone(), e.span) {
                let other = if e.name.is_some() { "take one out".to_string() } else { format!("name one, as in `{id} as Other: ...`, for `= provided Other`") };
                return Err((part, CompileError::new(format!("`{id}` is provided twice (first on line {}): {other}", first.line), e.span)));
            }
            f.span = e.span;
            add(m, &id, f, e.kind, tests);
            entries.entry(id).or_insert(Entry { module: name.to_string(), kind: e.kind, part, owner: name.to_string(), span: e.span });
        }
    }
    // What the marks add to them.
    let marks = marked(parts)?;
    let mut several: HashMap<String, Vec<String>> = HashMap::new();
    let mut used: BTreeSet<usize> = BTreeSet::new();
    if let Some(&block) = blocks.iter().find(|k| parts[**k].module.name == MODULE) {
        let span = parts[block].module.span;
        for (id, ty) in &asked {
            if entries.contains_key(id) || *id != ty.to_string() {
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
                    several.insert(id.clone(), single.iter().map(|m| m.name.clone()).collect());
                    continue;
                }
            };
            used.extend(from.iter().map(|m| m.part));
            let mut value = Expr::new(value, span);
            respan(&mut value, span);
            add(parts[block].module, id, function(VALUE, ty.clone(), value), ProvideKind::Each, tests);
            entries.insert(id.clone(), Entry { module: MODULE.into(), kind: ProvideKind::Each, part: from[0].part, owner: parts[from[0].part].module.name.clone(), span: from[0].span });
        }
    }
    // Which one each `= provided` gets.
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
            d.from = match entries.get(&id) {
                Some(e) => {
                    if field && e.kind == ProvideKind::Scoped && problem.is_none() {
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
                    ProvidedFrom::Entry(e.module.clone(), format!("{CALLED}{id}"))
                }
                None => match several.get(&id) {
                    Some(names) => ProvidedFrom::Several(names.clone()),
                    None => ProvidedFrom::Missing,
                },
            };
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
    statements(parts, &entries)?;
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
    Ok(Provision { entries })
}

/// `nothing provides `Mail`...`, for a value that is left out; `None` when
/// it is there.
pub fn missing(d: &Provided) -> Option<String> {
    let id = key(&d.ty, d.name.as_deref());
    match &d.from {
        ProvidedFrom::Unknown | ProvidedFrom::Entry(..) => None,
        ProvidedFrom::Missing => Some(format!("nothing provides `{id}`: give it here, or add `{id}: ...` to the program's `provide {{ ... }}` block")),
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
    let names: Vec<String> = (0..helpers.len()).map(|i| if i == 0 { format!("{CALLED}{id}") } else { format!("{} {id}", helpers[i]) }).chain([format!("{VALUE}{id}")]).collect();
    let span = value.span;
    let at = |k| Expr::new(k, span);
    for (i, helper) in helpers.iter().enumerate() {
        let call = ExprKind::Call(helper.to_string(), vec![at(ExprKind::Atom(id.to_string())), at(ExprKind::Var(names[i + 1].clone()))]);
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
fn statements(parts: &mut [Part], entries: &BTreeMap<String, Entry>) -> At<()> {
    for (k, p) in parts.iter_mut().enumerate().filter(|(_, p)| !p.lib) {
        let mut problem: Option<CompileError> = None;
        let tests = p.module.tests.clone();
        for f in p.module.functions.iter_mut() {
            let test = tests.allowed_in(f.span.file);
            each_expr(&mut f.body, &mut |e| {
                let span = e.span;
                let ExprKind::Provide(v, name) = &mut e.kind else { return };
                let ExprKind::Typed(_, ty) = &v.kind else { return };
                let id = key(ty, name.as_deref());
                let found = entries.get(&id);
                let message = match found {
                    _ if !can_be_key(ty) => format!("`{ty}` cannot be provided: {KEYS}"),
                    None if test => format!("the program provides no `{id}`, so nothing asks for this one: add `{id}: ...` to the program's `provide` block, or to one in the `test/` folder"),
                    None => format!("the program's `provide` block has no `{id}`: add `{id}: scoped ...`, with the value where nothing else is provided"),
                    Some(e) if !test && e.kind != ProvideKind::Scoped => {
                        format!("`{id}` is one value for the whole program: to change it here, mark it in the program's `provide` block, `{id}: scoped ...`")
                    }
                    Some(e_) => {
                        let value = std::mem::replace(&mut **v, Expr::new(ExprKind::Bool(false), span));
                        let args = vec![Expr::new(ExprKind::Atom(id), span), value];
                        e.kind = ExprKind::RemoteCall(e_.module.clone(), if test { "set" } else { "scope" }.into(), args);
                        return;
                    }
                };
                problem = problem.take().or(Some(CompileError::new(message, span)));
            });
        }
        if let Some(problem) = problem {
            return Err((k, problem));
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
    let mut needs: BTreeMap<&str, Vec<String>> = BTreeMap::new();
    for (id, e) in &provision.entries {
        let Some(f) = value(id, e) else { continue };
        let mut found: Vec<String> = Vec::new();
        let mut direct: Vec<String> = Vec::new();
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
                    let id = name[CALLED.len()..].to_string();
                    if own {
                        direct.push(id.clone());
                    }
                    found.push(id);
                    return;
                }
                let starts = matches!(name, "start" | "start_detached") && modules.iter().any(|x| x.name == m && (x.server || x.extern_server || x.supervisor.is_some()));
                if own && e.module == MODULE && starts {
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
            if let Some(s) = direct.iter().find(|d| provision.entries.get(*d).is_some_and(|x| x.kind == ProvideKind::Scoped)) {
                let message = match e.kind {
                    ProvideKind::Once => format!("`{id}` is built `once`, and `{s}`, which it takes, is `scoped`: it would keep the first one. Build it each time (`{id}: scoped ...`)"),
                    _ => format!("`{id}` takes `{s}`, which is `scoped`, so it changes too: write `{id}: scoped ...`"),
                };
                return Err((e.owner.clone(), CompileError::new(message, e.span)));
            }
        }
        needs.insert(id, found);
    }
    // A way from a value back to itself.
    fn back<'a>(at: &str, goal: &str, needs: &'a BTreeMap<&str, Vec<String>>, seen: &mut HashSet<&'a str>) -> Option<Vec<String>> {
        for n in needs.get(at)? {
            if n == goal {
                return Some(Vec::new());
            }
            if seen.insert(n) {
                if let Some(mut path) = back(n, goal, needs, seen) {
                    path.insert(0, n.clone());
                    return Some(path);
                }
            }
        }
        None
    }
    for (id, e) in &provision.entries {
        if let Some(path) = back(id, id, &needs, &mut HashSet::new()) {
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
