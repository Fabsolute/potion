//! What a function may do besides computing a value: `migrate` blocks may
//! not reach any of it. They run on copies of real states before an update
//! (`--check` too), and again when it is made, while servers are suspended.
//!
//! [`Summary::of`] notes, for each function of a checked module, what it
//! calls; [`check`] follows the calls from the blocks, through every module.
//! An `extern` function counts as one with side effects unless it is marked
//! `@no_side_effects`.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::rc::Rc;

use crate::arity::plain;
use crate::ast::*;
use crate::codegen;
use crate::error::{CompileError, Result, Span};

/// The annotation, of Core.
pub const ANNOTATION: &str = "no_side_effects";

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
enum To {
    /// A function: its module and its name.
    Function(String, String),
    /// An interface's function: that of any struct or server.
    Interface(String),
    /// What the compiler knows to have effects, as an error names it.
    Effect(String),
    /// An unmarked extern function: `lists.sum`.
    Extern(String),
}

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
struct Calls {
    /// A `call` or `cast`: other modules reach it by a message.
    handler: bool,
    to: Vec<(To, Span)>,
}

/// What the functions of a module call.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct Summary {
    functions: HashMap<String, Calls>,
    interface: bool,
    implements: bool,
}

impl Summary {
    /// Of a module after the type check.
    pub fn of(m: &Module) -> Summary {
        let functions = m
            .functions
            .iter()
            .map(|f| {
                let mut to = Vec::new();
                stmts(&f.body, &m.name, &mut to);
                (f.name.clone(), Calls { handler: f.handler.is_some(), to })
            })
            .collect();
        Summary { functions, interface: m.interface.is_some(), implements: !m.implements.is_empty() }
    }
}

fn stmts(body: &[Stmt], me: &str, out: &mut Vec<(To, Span)>) {
    for s in body {
        s.exprs().into_iter().for_each(|e| expr(e, me, out));
        s.own_blocks().into_iter().for_each(|b| stmts(b, me, out));
    }
}

fn expr(e: &Expr, me: &str, out: &mut Vec<(To, Span)>) {
    let mut add = |to: To| {
        if !out.iter().any(|(t, _)| *t == to) {
            out.push((to, e.span));
        }
    };
    match &e.kind {
        ExprKind::Call(f, _) => add(To::Function(me.to_string(), f.clone())),
        ExprKind::RemoteCall(m, f, _) | ExprKind::FnRef(m, f) => add(To::Function(m.clone(), f.clone())),
        ExprKind::ServerCall(_, server, f, ..) => add(To::Effect(format!("the server function `{server}.{}`", plain(f)))),
        ExprKind::Spawn(_, linked) | ExprKind::SpawnBlock(_, _, linked) => add(To::Effect(if *linked { "`spawn_link`" } else { "`spawn`" }.into())),
        ExprKind::Receive(_) => add(To::Effect("`receive`".into())),
        ExprKind::ExternCall(c) if c.rust.is_some() || c.quiet == Some(true) => {}
        ExprKind::ExternCall(c) if c.quiet == Some(false) => {
            let module = c.module.strip_prefix("Elixir.").unwrap_or(&c.module);
            add(To::Extern(format!("{module}.{}", c.function)));
        }
        ExprKind::ExternCall(c) => compilers_own(c).into_iter().for_each(add),
        _ => {}
    }
    e.children().into_iter().for_each(|c| expr(c, me, out));
    e.blocks().into_iter().for_each(|b| stmts(b, me, out));
}

/// What a call that the compiler wrote does.
fn compilers_own(c: &ExternCall) -> Vec<To> {
    let f = c.function.as_str();
    let effect = |what: String| vec![To::Effect(what)];
    let called = |names: &[&str]| names.iter().map(|n| To::Interface(n.to_string())).collect();
    match c.module.as_str() {
        "erlang" if matches!(f, "send" | "cancel_timer") => effect(format!("`{f}`")),
        "timer" => effect(format!("`{f}`")),
        codegen::ERLANG_HELPER_MODULE if f == "send_after" => effect(format!("`{f}`")),
        "erlang" if f == "send_after" => effect(format!("`{f}`")),
        codegen::MONITOR_MODULE => effect(format!("`{f}`")),
        codegen::TOPIC_MODULE => effect(format!("a topic's `{f}`")),
        codegen::KEYED_MODULE => effect("a server".into()),
        crate::typecheck::DB_MODULE => effect(format!("a database's `{f}`")),
        codegen::IFACE_MODULE if f == "iterate" => called(&["iterate"]),
        codegen::IFACE_MODULE => match c.args.get(1).map(|a| &a.kind) {
            Some(ExprKind::Atom(name)) => called(&[name]),
            _ => effect("a function that is found when the program runs".into()),
        },
        // They call the functions of structs that say how they are written.
        codegen::JSON_MODULE => called(&["to_json", "from_json"]),
        "Potion.html@" => called(&["render"]),
        _ => Vec::new(),
    }
}

/// The modules by name, as far as they are known; and all of them, for the
/// calls through an interface.
pub struct Program<'a> {
    pub find: &'a dyn Fn(&str) -> Option<Rc<Summary>>,
    pub all: &'a [(String, Rc<Summary>)],
    pub lib: &'a dyn Fn(&str) -> bool,
}

/// Looks for side effects in all that the `migrate` blocks of `module`,
/// which is type-checked, reach.
pub fn check(module: &Module, program: &Program) -> Result<()> {
    let blocks = module.migrations.iter().flat_map(|m| m.upgrades.iter().chain(&m.downgrades));
    for (_, function) in blocks {
        if let Some(found) = search(&module.name, function, program) {
            return Err(CompileError::new(message(&found), found.span));
        }
    }
    Ok(())
}

/// [`check`] for a file checked alone, in an editor: the lib's functions are
/// known, and the modules that `read` can give, checked. (Of an
/// interface's functions only those of `module` itself.)
pub fn check_alone(module: &Module, read: &dyn Fn(&str) -> Option<Module>) -> Result<()> {
    let me = [(module.name.clone(), Rc::new(Summary::of(module)))];
    let others: RefCell<HashMap<String, Option<Rc<Summary>>>> = Default::default();
    let lib = |n: &str| crate::builtin::source_of(n).is_some();
    let find = |n: &str| {
        if n == module.name {
            return Some(me[0].1.clone());
        }
        if let Some(known) = others.borrow().get(n) {
            return known.clone();
        }
        let s = read(n).map(|m| Rc::new(Summary::of(&m))).or_else(|| of_lib(n));
        others.borrow_mut().insert(n.to_string(), s.clone());
        s
    };
    check(module, &Program { find: &find, all: &me, lib: &lib })
}

/// Of the lib's module `name`, read once.
fn of_lib(name: &str) -> Option<Rc<Summary>> {
    thread_local! {
        static READ: RefCell<HashMap<String, Option<Rc<Summary>>>> = Default::default();
    }
    if let Some(known) = READ.with(|r| r.borrow().get(name).cloned()) {
        return known;
    }
    // (A file of the lib may have more modules, for when a program runs.)
    let s = crate::builtin::source_of(name).and_then(|(_, text)| crate::check_lib_file(text).ok()).map(|m| Rc::new(Summary::of(&m)));
    READ.with(|r| r.borrow_mut().insert(name.to_string(), s.clone()));
    s
}

/// The nearest effect that `function` of `module` reaches.
fn search(module: &str, function: &str, program: &Program) -> Option<Found> {
    let calls = (program.find)(module)?.functions.get(function)?.clone();
    let mut seen: HashSet<(String, String)> = HashSet::new();
    let mut todo: VecDeque<Reached> = calls.to.into_iter().map(|(to, span)| Reached { to, first: None, by: None, lib: None, span }).collect();
    while let Some(r) = todo.pop_front() {
        let found = |what: String, unmarked: bool, r: Reached| {
            // (What a lib function calls is its own matter: it is the one named.)
            let unmarked = unmarked && r.lib.is_none();
            Some(Found { what: r.lib.unwrap_or(what), unmarked, first: r.first, by: r.by, span: r.span })
        };
        let (m, f) = match &r.to {
            To::Effect(what) => return found(what.clone(), false, r),
            To::Extern(what) => return found(format!("`{what}`"), true, r),
            To::Interface(f) => {
                for (m, s) in program.all.iter().filter(|(_, s)| s.implements) {
                    let mut names: Vec<&String> = s.functions.keys().filter(|n| plain(n) == f).collect();
                    names.sort();
                    todo.extend(names.into_iter().map(|n| Reached { to: To::Function(m.clone(), n.clone()), ..r.clone() }));
                }
                continue;
            }
            To::Function(m, f) => (m.clone(), f.clone()),
        };
        if !seen.insert((m.clone(), f.clone())) {
            continue;
        }
        let Some(s) = (program.find)(&m) else { continue };
        if s.interface {
            todo.push_front(Reached { to: To::Interface(plain(&f).to_string()), ..r });
            continue;
        }
        let named = shown(&m, &f);
        let calls = match s.functions.get(&f) {
            Some(c) if !(c.handler && m != module) => c,
            // `Audit.start()`, `App.start()`: made by the compiler, as what
            // puts a provided value back.
            _ => return found(named, false, r),
        };
        let lib = r.lib.clone().or_else(|| (program.lib)(&m).then(|| named.clone()));
        let by = if lib.is_some() { r.by.clone() } else { Some(named.clone()) };
        let first = r.first.clone().or(Some(named));
        todo.extend(calls.to.iter().map(|(to, _)| Reached { to: to.clone(), first: first.clone(), by: by.clone(), lib: lib.clone(), span: r.span }));
    }
    None
}

#[derive(Clone)]
struct Reached {
    to: To,
    /// The function that the block itself calls for it, by the call at `span`.
    first: Option<String>,
    /// The last function of the program (or of a package) on the way.
    by: Option<String>,
    /// The function of the lib that it calls.
    lib: Option<String>,
    span: Span,
}

struct Found {
    what: String,
    /// An extern function without the annotation, not the lib's.
    unmarked: bool,
    first: Option<String>,
    by: Option<String>,
    span: Span,
}

/// `Money.convert`, for an error.
fn shown(module: &str, function: &str) -> String {
    if crate::provide::is_block(module) {
        return "a provided value".to_string();
    }
    format!("`{}.{}`", crate::builtin::short(module), plain(function))
}

const WHY: &str = "the block only computes the new values, and also runs on copies of the states, to try the update";

fn message(found: &Found) -> String {
    let what = if found.unmarked { format!("the extern function {}", found.what) } else { found.what.clone() };
    let way = match (&found.first, &found.by) {
        (Some(first), Some(by)) if first == by => format!("{first}, which calls {what}"),
        (Some(first), Some(by)) => format!("{first}, which leads to {by}, which calls {what}"),
        _ => what,
    };
    let mark = if found.unmarked { format!(". If {} has no side effects, write `@{ANNOTATION}` above it in its `extern` block", found.what) } else { String::new() };
    format!("a `migrate` block cannot call {way}: {WHY}{mark}")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The lib's functions that a `migrate` block cannot call. A new function
    /// that is here by mistake calls an extern function that lacks
    /// `@no_side_effects`.
    #[test]
    fn functions_of_the_lib_with_effects() {
        let lib = |n: &str| crate::builtin::source_of(n).is_some();
        let program = Program { find: &of_lib, all: &[], lib: &lib };
        let mut found: Vec<String> = Vec::new();
        for m in crate::builtin::modules().iter().filter(|m| !m.native && m.interface.is_none()) {
            let quiet = |f: &&Function| f.visibility == Visibility::Export && search(&m.name, &f.name, &program).is_some();
            let names: Vec<&str> = m.functions.iter().filter(quiet).map(|f| plain(&f.name)).collect();
            if !names.is_empty() {
                found.push(format!("{}: {}", m.name, names.join(" ")));
            }
        }
        assert_eq!(
            found.join("\n"),
            "Core.Caller: reply\n\
             Command: run\n\
             Command.Program: run\n\
             Folder: temporary delete\n\
             Application: get priv\n\
             Env: get require\n\
             File: read read_bytes write write_bytes append append_bytes lines chunks write_lines write_chunks delete make_dir copy rename exists is_directory list\n\
             Inet: port set_options\n\
             IO: print println print_error read_line inspect\n\
             Log: debug info warning error context\n\
             Node: self list name connect\n\
             Path: absolute\n\
             Process: pid stop\n\
             Task: start await await_within done_within stop map map_limit\n\
             Tcp: connect listen\n\
             Tcp.Listener: accept port close\n\
             Tcp.Server: port\n\
             Tcp.Socket: write write_text read read_exactly read_line close\n\
             Udp: open\n\
             Udp.Socket: send receive port close\n\
             Unix: connect listen"
        );
    }

    /// An editor checks one file: what its blocks call in others is read.
    #[test]
    fn one_file_alone() {
        let dir = std::env::temp_dir().join(format!("potion-effects-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("Money.potion"), "module Money { export function half(n: int): int -> n / 2; export function said(n: int): int { IO.println(\"x\"); return n; } }").unwrap();
        let check = |call: &str| {
            let source = format!("server Till(euros: int = 0) {{ migrate 0.1 to 0.2 {{ upgrade euros(cents: int): int {{ return {call}; }} }} export call get(t: Till): int -> t.euros; }}");
            crate::check_file(&dir.join("Till.potion"), &source, &[]).map(|_| ()).map_err(|e| e.message)
        };
        assert_eq!(check("Money.half(List.length([cents]))"), Ok(()));
        assert!(check("Money.said(cents)").unwrap_err().starts_with("a `migrate` block cannot call `Money.said`, which calls `IO.println`:"));
        assert!(check("cents + File.read(\"x\").unwrap_or(\"\").length()").is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
