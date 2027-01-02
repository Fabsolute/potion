//! Module names with `namespace` and `use`.
//!
//! A call `R.f(...)` in a file with `namespace N;` and `use U1; use U2;` may
//! mean the module `N.R` (same namespace, no `use` needed), `U1.R`, `U2.R`,
//! or `R` itself (a module without a namespace, or a full name such as
//! `System.Math`). A module of the file's own namespace wins; otherwise
//! exactly one of the others must exist, and two or more is an error that
//! lists them (write the full name instead). An extern module's name
//! (externs are global) counts as one more candidate, also against the own
//! namespace.
//!
//! [`resolve`] rewrites every `RemoteCall` to the module's full name, so the
//! type checker and code generators only see full names.

use crate::ast::*;
use crate::error::{CompileError, Span};
use std::collections::HashSet;
use std::rc::Rc;

/// The full names `reference` may mean in `module`, most specific first,
/// without duplicates.
pub fn candidates(module: &Module, reference: &str) -> Vec<String> {
    candidates_in(module, reference, None)
}

/// [`candidates`] for a name written in file `file` of a `partial`
/// declaration's parts: only that file's `use` lines count.
pub fn candidates_in(module: &Module, reference: &str, file: Option<u32>) -> Vec<String> {
    let mut out = written_candidates(module, reference, file);
    // The program's own `Date`, not the lib's.
    if !module.replaced.is_empty() {
        for c in out.iter_mut() {
            if let Some((_, own)) = module.replaced.iter().find(|(lib, _)| lib == c) {
                *c = own.clone();
            }
        }
    }
    out
}

fn written_candidates(module: &Module, reference: &str, file: Option<u32>) -> Vec<String> {
    let mut out = Vec::new();
    let mut push = |c: String| {
        if !out.contains(&c) {
            out.push(c);
        }
    };
    // The module's own structs come first.
    if module.private_structs.iter().any(|s| s == reference) {
        push(format!("{}.{reference}", module.name));
    }
    if let Some(ns) = &module.namespace {
        push(format!("{ns}.{reference}"));
    }
    // `use Shop.Web as W;`: `W.Http` is `Shop.Web.Http` (and nothing else).
    if let Some((full, _)) = module.renamed(reference, file) {
        return vec![full];
    }
    for u in module.uses.iter().filter(|u| u.function.is_none() && u.rename.is_none() && file.is_none_or(|f| u.span.file == f)) {
        push(format!("{}.{reference}", u.path));
    }
    push(reference.to_string());
    // The lib's `Field`, `Iterable`, `Template`, ...
    if let Some(full) = crate::builtin::in_core(reference) {
        push(full);
    }
    out
}

/// The names of a program's modules, and the namespaces they are in (`Shop`
/// and `Shop.Web` for `Shop.Web.Cart`).
pub struct Names<'a> {
    modules: HashSet<&'a str>,
    namespaces: HashSet<&'a str>,
}

impl<'a> Names<'a> {
    pub fn of(all: &'a [String]) -> Names<'a> {
        Names { modules: all.iter().map(|n| n.as_str()).collect(), namespaces: all.iter().flat_map(|n| n.match_indices('.').map(|(k, _)| &n[..k])).collect() }
    }
}

/// Rewrites the module of every remote call to its full name and marks the
/// `use` lines that were needed. `is_module` says whether a full name is a
/// known Potion module (the module itself counts), `is_lib` whether it is a
/// lib module (one the program does not replace), `is_extern` whether a name
/// is an extern module this file can call. `all_modules`, when the whole set
/// is known (a project), marks `use` lines that name no namespace.
/// Unknown names are left alone: the type checker reports them.
pub fn resolve(
    module: &mut Module,
    is_module: &dyn Fn(&str) -> bool,
    is_lib: &dyn Fn(&str) -> bool,
    is_extern: &dyn Fn(&str) -> bool,
    all_modules: Option<&Names>,
) -> Result<(), CompileError> {
    let me = module.clone();
    let own = me.name.clone();
    let known = |c: &str| c == own || is_module(c);
    // Extern struct names are global, as extern module names are.
    let extern_structs: Vec<String> = me.visible_extern_structs().map(|s| s.name.clone()).collect();
    let is_extern = |m: &str| is_extern(m) || extern_structs.iter().any(|s| s == m);
    // `use Shop.Web as W;`: `W` must not be a name already in reach.
    for u in &me.uses {
        let Some(alias) = &u.rename else { continue };
        let mut plain = me.clone();
        plain.uses.retain(|v| v.rename.is_none());
        let taken = candidates_in(&plain, alias, Some(u.span.file)).into_iter().find(|c| known(c)).map(|c| format!("module `{c}`")).or_else(|| is_extern(alias).then(|| format!("extern module `{alias}`")));
        if let Some(what) = taken {
            return Err(CompileError::new(format!("`use {} as {alias};`: `{alias}` is already the {what}: choose another name", u.path, ), u.span));
        }
    }
    let mut used = vec![false; module.uses.len()];
    let mut err = None;
    // Returns whether `m` names a module (or struct) or an extern module.
    let mut fix = |m: &mut String, span: Span| -> bool {
        if err.is_some() {
            return false;
        }
        let mut found: Vec<String> = candidates_in(&me, m, Some(span.file)).into_iter().filter(|c| known(c)).collect();
        // The module's own structs, then the file's own namespace, come
        // first: they are never ambiguous with a `use` or with a module
        // without a namespace.
        if me.private_structs.iter().any(|s| s == m) {
            found = vec![format!("{}.{m}", me.name)];
        } else if let Some(ns) = &me.namespace {
            let local = format!("{ns}.{m}");
            if found.contains(&local) {
                found = vec![local];
            }
        }
        // Then a module of the program wins over the lib's: with `use
        // System;`, `Math` is `System.Math` though the lib has a `Math`.
        if found.len() > 1 && found.iter().any(|c| !is_lib(c)) {
            found.retain(|c| !is_lib(c));
        }
        let ext = !m.contains('.') && is_extern(m);
        if found.len() + ext as usize > 1 {
            let mut list: Vec<String> = found.iter().map(|c| format!("module `{c}`")).collect();
            if ext {
                list.push(if extern_structs.iter().any(|s| s == m) { format!("extern struct `{m}`") } else { format!("extern module `{m}`") });
            }
            err = Some(CompileError::new(
                format!("`{m}` is ambiguous: it can mean {}; write the full name", list.join(" or ")),
                span,
            ));
            return false;
        }
        if let Some(c) = found.into_iter().next() {
            for (i, u) in me.uses.iter().enumerate() {
                if u.function.is_none() && u.rename.is_none() && c == format!("{}.{m}", u.path) && u.span.file == span.file {
                    used[i] = true;
                }
            }
            if let Some((_, i)) = me.renamed(m, Some(span.file)) {
                used[i] = true;
            }
            *m = c;
            return true;
        }
        ext
    };
    let locals: Vec<String> = me.functions.iter().map(|f| crate::arity::plain(&f.name).to_string()).collect();
    for f in &mut module.functions {
        for s in &mut f.body {
            stmt(s, &locals, &mut fix);
        }
    }
    for field in module.fields.iter_mut().flatten() {
        if let Some(d) = &mut field.default {
            expr(d, &locals, &mut fix);
        }
    }
    // Constants, parameters' defaults and annotations' arguments may name
    // other modules' constants: `Files.READ`.
    for c in module.consts.iter_mut() {
        expr(&mut c.value, &locals, &mut fix);
    }
    for f in module.functions.iter_mut().chain(module.natives.iter_mut()) {
        for p in f.params.iter_mut() {
            if let Some(d) = &mut p.default {
                expr(d, &locals, &mut fix);
            }
        }
    }
    for a in module.annotations.iter_mut() {
        for x in a.args.iter_mut() {
            expr(x, &locals, &mut fix);
        }
    }
    // A supervisor's children: `Cache();`, `Shop.Payments();`.
    for c in module.supervisor.iter_mut().flat_map(|s| s.children.iter_mut()).filter(|c| c.topic.is_none()) {
        fix(&mut c.ty, c.span);
    }
    // `@Http.get(...)`: the annotation's module by its full name.
    for a in module.annotations.iter_mut() {
        if let Some((m, f)) = a.name.rsplit_once('.') {
            let (mut m, f) = (m.to_string(), f.to_string());
            if fix(&mut m, a.span) {
                a.name = format!("{m}.{f}");
            }
        }
    }
    // `use Json.decode;`: the module by its full name (marking a namespace
    // `use` that finds it). The function is checked with the module's.
    let mut const_use: Option<CompileError> = None;
    // `use Files.READ;`: a constant is written with its module.
    for u in me.uses.iter().filter(|u| u.function.is_none() && u.rename.is_none()) {
        let Some((m, last)) = u.path.rsplit_once('.') else { continue };
        let mut m = m.to_string();
        if crate::parser::const_name(last) && fix(&mut m, u.span) {
            let short = m.rsplit('.').next().unwrap_or(&m).to_string();
            const_use = Some(CompileError::new(format!("`use {};`: `{last}` is a constant of `{short}`, written with its module: `{short}.{last}`", u.path), u.span));
            break;
        }
    }
    if let Some(e) = const_use {
        return Err(e);
    }
    let mut fn_uses: Vec<(usize, String)> = Vec::new();
    for (i, u) in me.uses.iter().enumerate() {
        let Some((function, alias)) = &u.function else { continue };
        if locals.contains(alias) {
            let what = if alias == function { format!("`use {}.{function};`", u.path) } else { format!("`use {}.{function} as {alias};`", u.path) };
            return Err(CompileError::new(format!("{what}: this file's `{}` has a function `{alias}` too: name the used one with `as`", me.name.rsplit('.').next().unwrap_or(&me.name)), u.span));
        }
        if crate::builtin::native_function(alias).is_some() {
            return Err(CompileError::new(format!("`{alias}` is a built-in function: name the used one with `as`"), u.span));
        }
        let mut path = u.path.clone();
        if !fix(&mut path, u.span) {
            if err.is_none() {
                err = Some(CompileError::new(format!("`use {}.{function};`: unknown module `{}`", u.path, u.path), u.span));
            }
            break;
        }
        fn_uses.push((i, path));
    }
    if let Some(e) = err {
        return Err(e);
    }
    for (i, path) in fn_uses {
        module.uses[i].path = path;
    }
    for (u, used) in module.uses.iter_mut().zip(used) {
        if u.function.is_some() {
            continue;
        }
        u.used = used;
        if u.rename.is_some() {
            if let Some(all) = all_modules {
                u.known = all.modules.contains(u.path.as_str()) || all.namespaces.contains(u.path.as_str()) || is_module(&u.path);
            }
            continue;
        }
        if let Some(all) = all_modules {
            u.known = all.namespaces.contains(u.path.as_str());
        }
    }
    Ok(())
}

fn stmt(s: &mut Stmt, locals: &[String], fix: &mut dyn FnMut(&mut String, Span) -> bool) {
    if let Stmt::LetPattern { pattern, span, .. } | Stmt::IfLet { pattern, span, .. } | Stmt::While { pattern: Some(pattern), span, .. } | Stmt::Assert { pattern: Some(pattern), span, .. } = s {
        pat(pattern, *span, fix);
    }
    for e in s.exprs_mut() {
        expr(e, locals, fix);
    }
    for b in s.blocks_mut() {
        b.iter_mut().for_each(|s| stmt(s, locals, fix));
    }
}

/// `App.Cart(42)`, a server a supervisor opens per key, is
/// `MethodCall(Field(Var("App"), "Cart"), KEYED, [42])`.
pub const KEYED: &str = "key@";

/// Whether `name` is written like a struct (or module) name.
pub fn upper(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_uppercase())
}

fn expr(e: &mut Expr, locals: &[String], fix: &mut dyn FnMut(&mut String, Span) -> bool) {
    let span = e.span;
    match &mut e.kind {
        // `Shop.Item(...)`: a struct construction, if `Shop.Item` names one;
        // otherwise function `Item` of `Shop`.
        ExprKind::RemoteCall(m, f, args) if upper(f) => {
            let mut name = format!("{m}.{f}");
            let mut whole = m.clone();
            if fix(&mut name, span) {
                e.kind = ExprKind::Call(name, std::mem::take(args));
            } else if upper(m) && m.contains('.') && !fix(&mut whole, span) && path_from(m, span, fix).is_some() {
                // `App.PaymentsEu.Cart(42)`: a server opened per key, by its
                // path from supervisor `App` (see `KEYED`).
                let (sup, path) = path_from(m, span, fix).unwrap();
                let target = Expr::new(ExprKind::Field(Box::new(Expr::new(ExprKind::Var(sup), span)), format!("{path}.{f}")), span);
                e.kind = ExprKind::MethodCall(Box::new(target), KEYED.into(), std::mem::take(args));
            } else {
                fix(m, span);
            }
        }
        // `App.PaymentsEu.Ledger.add(...)`: a call on a server reached by a
        // path from supervisor `App`: `Field(App, "PaymentsEu.Ledger")`.
        ExprKind::RemoteCall(m, f, args) if upper(m) && m.contains('.') && {
            let mut whole = m.clone();
            !fix(&mut whole, span)
        } && path_from(m, span, fix).is_some() =>
        {
            let (sup, path) = path_from(m, span, fix).unwrap();
            let target = Expr::new(ExprKind::Field(Box::new(Expr::new(ExprKind::Var(sup), span)), path), span);
            e.kind = ExprKind::MethodCall(Box::new(target), std::mem::take(f), std::mem::take(args));
        }
        // `App.Cache`, `App.PaymentsEu.Ledger` as values.
        ExprKind::FnRef(m, f) if upper(m) && upper(f) && {
            let mut whole = format!("{m}.{f}");
            !fix(&mut whole, span)
        } && path_from(&format!("{m}.{f}"), span, fix).is_some() =>
        {
            let (sup, path) = path_from(&format!("{m}.{f}"), span, fix).unwrap();
            e.kind = ExprKind::Field(Box::new(Expr::new(ExprKind::Var(sup), span)), path);
        }
        ExprKind::RemoteCall(m, _, _) | ExprKind::FnRef(m, _) => {
            fix(m, span);
        }
        // `User(...)`: a struct construction.
        ExprKind::Call(name, _) if upper(name) && !locals.contains(name) => {
            fix(name, span);
        }
        ExprKind::Match(_, arms) => {
            for arm in arms.iter_mut() {
                pat(&mut arm.pattern, arm.span, fix);
            }
        }
        ExprKind::For(f) => {
            for s in f.sources.iter_mut() {
                pat(&mut s.pattern, s.span, fix);
            }
        }
        // `App.cache`: a supervisor's child.
        ExprKind::Field(target, _) => {
            if let ExprKind::Var(name) = &mut target.kind {
                if upper(name) {
                    let mut full = name.clone();
                    if fix(&mut full, span) {
                        *name = full;
                    }
                }
            }
        }
        _ => {}
    }
    e.children_mut().into_iter().for_each(|a| expr(a, locals, fix));
}

/// `App.PaymentsEu.Ledger`: the longest leading part that names a module
/// (its full name) and the rest of the path, if some part does.
fn path_from(name: &str, span: Span, fix: &mut dyn FnMut(&mut String, Span) -> bool) -> Option<(String, String)> {
    let dots: Vec<usize> = name.match_indices('.').map(|(i, _)| i).collect();
    for &i in dots.iter().rev() {
        let mut head = name[..i].to_string();
        if fix(&mut head, span) {
            return Some((head, name[i + 1..].to_string()));
        }
    }
    None
}

fn pat(p: &mut Pattern, span: Span, fix: &mut dyn FnMut(&mut String, Span) -> bool) {
    if let Pattern::Struct(name, _, s) = p {
        if !fix(name, *s) {
            // `Shapes.Circle(r)`: a pattern of module `Shapes` (see
            // `crate::patterns`), by the module's full name.
            if let Some((m, last)) = name.rsplit_once('.') {
                let mut m = m.to_string();
                if upper(last) && fix(&mut m, *s) {
                    *name = format!("{m}.{last}");
                }
            }
        }
    }
    // `Files.MIN..Files.MAX`.
    if let Pattern::Range(lo, hi, _) = p {
        expr(lo, &[], fix);
        expr(hi, &[], fix);
    }
    for c in p.children_mut() {
        pat(c, span, fix);
    }
}

thread_local! {
    /// The `use` lines through which type names were found: the declaration
    /// that wrote the name, the line's namespace and its file.
    static TYPE_USES: std::cell::RefCell<Vec<(String, String, u32)>> = Default::default();
}

/// Notes that `short`, written in `from`, was found as `found`: through a
/// `use` line of `from` when `found` is that namespace's `short`.
pub(crate) fn note_use(from: &Module, found: &str, short: &str) {
    for u in from.uses.iter().filter(|u| u.function.is_none() && u.rename.is_none() && found == format!("{}.{short}", u.path)) {
        TYPE_USES.with(|t| t.borrow_mut().push((from.name.clone(), u.path.clone(), u.span.file)));
    }
    if let Some((full, i)) = from.renamed(short, None) {
        if full == found {
            let u = &from.uses[i];
            TYPE_USES.with(|t| t.borrow_mut().push((from.name.clone(), u.path.clone(), u.span.file)));
        }
    }
}

/// Replaces other modules' type names (`Shop.Price`, `Money<int>` from a
/// `use`d namespace written as `Money.Amount`) with their definitions, in the
/// module's functions, extern declarations and `type` declarations. The
/// module part follows the rules of calls (see [`candidates`]); the type must
/// be `export type`. `modules` gives a module by its full name. A `use` line
/// that a type name needed is marked used.
pub fn qualified_types(module: &mut Module, modules: &dyn Fn(&str) -> Option<Rc<Module>>) -> Result<(), CompileError> {
    TYPE_USES.with(|t| t.borrow_mut().clear());
    qualified_types_in(module, modules)?;
    let noted = TYPE_USES.with(|t| std::mem::take(&mut *t.borrow_mut()));
    for u in module.uses.iter_mut() {
        if noted.iter().any(|(m, p, f)| *m == module.name && *p == u.path && *f == u.span.file) {
            u.used = true;
        }
    }
    Ok(())
}

fn qualified_types_in(module: &mut Module, modules: &dyn Fn(&str) -> Option<Rc<Module>>) -> Result<(), CompileError> {
    supervisor_children(module, modules)?;
    // Patterns by their shapes, in values, patterns and types.
    crate::patterns::expand(module, modules)?;
    let me = module.clone();
    // The definitions of the module's recursive types name other modules' types too.
    for d in &module.types {
        let full = format!("{}.{}", module.name, d.name);
        if let Some((params, body)) = recursive_definition(&full, d.params.len()).filter(|_| d.refers_to_itself(&full)) {
            if has_qualified(&body) {
                let body = lenient(|| body.resolve(&|n, a| expand(&me, n, a, modules, &mut Vec::new()))).map_err(|m| CompileError::new(m, d.span))?;
                finish_recursive(&full, params, body).map_err(|m| CompileError::new(m, d.span))?;
            }
        }
    }
    // A `partial` declaration: a type written in one of its files sees
    // that file's `use` lines only.
    let views: Vec<Module> = (0..me.parts.len())
        .map(|k| {
            let mut v = me.clone();
            v.uses.retain(|u| u.span.file == k as u32);
            v
        })
        .collect();
    let mut fix = |t: &mut Type, span: Span, _: &[String]| -> Result<(), CompileError> {
        if has_qualified(t) {
            let me = views.get(span.file as usize).unwrap_or(&me);
            *t = t
                .resolve(&|n, a| expand(me, n, a, modules, &mut Vec::new()))
                .and_then(|t| recheck(&t))
                .map_err(|m| CompileError::new(m, span))?;
        }
        Ok(())
    };
    crate::parser::each_type(module, &mut fix)?;
    for d in module.types.iter_mut() {
        if has_qualified(&d.ty) {
            // Through `expand`, so a type that comes back to itself through
            // another module is kept by name here too.
            let own: Vec<Type> = d.params.iter().map(|p| Type::Var(p.clone())).collect();
            let full = format!("{}.{}", me.name, d.name);
            d.ty = expand(&me, &full, own, modules, &mut Vec::new()).and_then(|t| recheck(&t)).map_err(|m| CompileError::new(m, d.span))?;
        }
    }
    // A topic's type, resolved with the functions' (`child@Chat` held it).
    if let Some(sup) = &mut module.supervisor {
        for c in sup.children.iter_mut().filter(|c| c.topic.is_some()) {
            let f = format!("child@{}", c.name);
            if let Some(pos) = module.functions.iter().position(|g| g.name == f) {
                c.topic = Some(module.functions.remove(pos).ret);
            }
        }
    }
    crate::provide::fill_types(module);
    // Constants by their values.
    crate::consts::expand(module, modules)
}

/// A supervisor's children that are supervisors (`Payments();`): marks them
/// and drops their `child@` functions, which only servers need.
fn supervisor_children(module: &mut Module, modules: &dyn Fn(&str) -> Option<Rc<Module>>) -> Result<(), CompileError> {
    if module.supervisor.is_none() {
        return Ok(());
    }
    let me = module.clone();
    let Some(sup) = &mut module.supervisor else { return Ok(()) };
    for c in sup.children.iter_mut().filter(|c| c.supervisor.is_none() && c.topic.is_none()) {
        let mut found = if c.ty == module.name { None } else { modules(&c.ty) };
        // Not yet resolved (a module loaded alone, by the editor's check):
        // the names it may mean, as a whole build resolves them (its
        // namespace, then its `use`s).
        if found.is_none() && c.ty != module.name {
            for full in candidates(&me, &c.ty) {
                if full == module.name {
                    continue;
                }
                if let Some(m) = modules(&full) {
                    found = Some(m);
                    c.ty = full;
                    break;
                }
            }
        }
        if let Some(m) = found.as_ref().filter(|m| m.fields.is_none() && m.supervisor.is_none()) {
            return Err(CompileError::new(
                format!("`{}` is a {}: a child is a server, `Cache(...)`, or a supervisor, `Payments()`", c.ty, m.kind()),
                c.span,
            ));
        }
        let is_sup = c.ty == module.name || found.as_ref().is_some_and(|m| m.supervisor.is_some());
        c.extern_server = found.as_ref().is_some_and(|m| m.extern_server);
        c.database = c.extern_server
            && found.as_ref().is_some_and(|m| m.implements.iter().any(|(t, _)| matches!(t, Type::Interface(n, _) | Type::Named(n, _) if n == crate::ast::SQL_DATABASE || n == "SqlDatabase")));
        if !is_sup {
            // `Cart(user_id: _)`: the key's types are the fields' types.
            if let (false, Some(server)) = (c.keys.is_empty(), found.as_ref()) {
                let fields = server.fields.clone().unwrap_or_default();
                let f = format!("child@{}", c.name);
                let g = module.functions.iter_mut().find(|g| g.name == f).unwrap();
                for (k, p) in c.keys.iter().zip(g.params.iter_mut().skip(1)) {
                    let Some(field) = fields.iter().find(|x| x.name == *k) else {
                        let names: Vec<String> = fields.iter().map(|x| format!("`{}`", x.name)).collect();
                        return Err(CompileError::new(format!("server `{}` has no field `{k}` (it has: {})", c.ty, names.join(", ")), c.span));
                    };
                    let given = match &g.ret {
                        Type::Named(_, ts) | Type::Struct(_, ts) => ts.clone(),
                        _ => Vec::new(),
                    };
                    p.ty = field.ty.subst(&|v| server.type_params.iter().position(|q| q == v).and_then(|i| given.get(i).cloned())).unwrap_or(field.ty.clone());
                }
            }
            continue;
        }
        let f = format!("child@{}", c.name);
        if let Some(pos) = module.functions.iter().position(|g| g.name == f) {
            let g = module.functions.remove(pos);
            if let Some(Stmt::Return { value: Some(Expr { kind: ExprKind::TypeArgs(..), .. }), .. }) = g.body.first() {
                return Err(CompileError::new(format!("supervisor `{}` takes no type arguments: `{}()`", c.ty, c.ty.rsplit('.').next().unwrap_or(&c.ty)), c.span));
            }
            let given = match g.body.first() {
                Some(Stmt::Return { value: Some(e), .. }) => match &e.kind {
                    ExprKind::Call(_, args) | ExprKind::RemoteCall(_, _, args) => !args.is_empty(),
                    _ => false,
                },
                _ => false,
            };
            if given {
                return Err(CompileError::new(format!("supervisor `{}` takes no values: `{}()`", c.ty, c.ty.rsplit('.').next().unwrap_or(&c.ty)), c.span));
            }
        }
        c.supervisor = Some(c.ty.clone());
    }
    Ok(())
}

/// The structs the types written in `module` name (after [`qualified_types`]).
pub fn type_structs(module: &Module) -> Vec<String> {
    fn walk(t: &Type, out: &mut Vec<String>) {
        match t {
            Type::Struct(n, args) | Type::Interface(n, args) => {
                if !out.contains(n) {
                    out.push(n.clone());
                }
                args.iter().for_each(|a| walk(a, out));
            }
            Type::List(e) | Type::Server(e) => walk(e, out),
            Type::Map(k, v) => {
                walk(k, out);
                walk(v, out);
            }
            Type::Fn(ps, r) => {
                ps.iter().for_each(|t| walk(t, out));
                walk(r, out);
            }
            Type::Tuple(ts) | Type::Union(ts) | Type::Named(_, ts) | Type::Native(_, ts) | Type::Rec(_, ts) => ts.iter().for_each(|t| walk(t, out)),
            _ => {}
        }
    }
    let mut out = Vec::new();
    let mut copy = module.clone();
    let _ = crate::parser::each_type(&mut copy, &mut |t: &mut Type, _: Span, _: &[String]| {
        walk(t, &mut out);
        Ok(())
    });
    for d in &copy.types {
        walk(&d.ty, &mut out);
        if let Some(body) = own_definition(module, d) {
            walk(&body, &mut out);
        }
    }
    out
}

/// The definition of `d`, a recursive type of `module`, or `None`.
fn own_definition(module: &Module, d: &TypeDecl) -> Option<Type> {
    let full = format!("{}.{}", module.name, d.name);
    recursive_definition(&full, d.params.len()).filter(|_| d.refers_to_itself(&full)).map(|(_, b)| b)
}

/// The modules named by other modules' types in `module`, with a position.
pub fn type_modules(module: &Module) -> Vec<(String, Span)> {
    let mut out: Vec<(String, Span)> = Vec::new();
    let mut copy = module.clone();
    let mut add = |t: &mut Type, span: Span, _: &[String]| -> Result<(), CompileError> {
        let mut names = Vec::new();
        qualified_names(t, &mut names);
        for n in names {
            // `Shop.Price` is a type of module `Shop`, or struct `Shop.Price`.
            let mut ms = vec![n.clone()];
            if let Some((m, _)) = n.rsplit_once('.') {
                ms.push(m.to_string());
            }
            for m in ms {
                if !out.iter().any(|(o, _)| *o == m) {
                    out.push((m, span));
                }
            }
        }
        Ok(())
    };
    let _ = crate::parser::each_type(&mut copy, &mut add);
    for d in &mut copy.types {
        let _ = add(&mut d.ty, d.span, &[]);
        if let Some(mut body) = own_definition(module, d) {
            let _ = add(&mut body, d.span, &[]);
        }
    }
    out
}

pub(crate) fn qualified_names(t: &Type, out: &mut Vec<String>) {
    match t {
        // After `parser::resolve_types` every name left is another module's
        // type or a struct.
        Type::Named(n, args) => {
            out.push(n.clone());
            args.iter().for_each(|a| qualified_names(a, out));
        }
        // Another module's pattern: `Shapes.Circle(float)`.
        Type::Pattern(n, args) => {
            if n.contains('.') {
                out.push(n.clone());
            }
            args.iter().for_each(|a| qualified_names(a, out));
        }
        Type::Struct(_, args) | Type::Interface(_, args) | Type::Native(_, args) | Type::Rec(_, args) => args.iter().for_each(|a| qualified_names(a, out)),
        Type::List(e) | Type::Server(e) => qualified_names(e, out),
        Type::Fn(ps, r) => {
            ps.iter().for_each(|t| qualified_names(t, out));
            qualified_names(r, out);
        }
        Type::Map(k, v) => {
            qualified_names(k, out);
            qualified_names(v, out);
        }
        Type::Tuple(ts) | Type::Union(ts) => ts.iter().for_each(|t| qualified_names(t, out)),
        _ => {}
    }
}

fn has_qualified(t: &Type) -> bool {
    let mut names = Vec::new();
    qualified_names(t, &mut names);
    !names.is_empty()
}

/// `t`, written in module `from`, with other modules' types (and patterns)
/// replaced by their definitions.
pub(crate) fn expand_types(from: &Module, t: &Type, modules: &dyn Fn(&str) -> Option<Rc<Module>>) -> Result<Type, String> {
    let t = if crate::patterns::has_pattern(t) { crate::patterns::type_shapes(from, t, modules)? } else { t.clone() };
    t.resolve(&|n, a| expand(from, n, a, modules, &mut Vec::new())).and_then(|t| recheck(&t))
}

/// `name` (written in module `from`, with type arguments `args`) as its
/// definition.
fn expand(from: &Module, name: &str, args: Vec<Type>, modules: &dyn Fn(&str) -> Option<Rc<Module>>, stack: &mut Vec<(String, Vec<Type>)>) -> Result<Type, String> {

    // A struct: `User`, `Shop.Item`.
    let lookup = |c: &str| if c == from.name { Some(Rc::new(from.clone())) } else { modules(c) };
    let mut structs: Vec<Rc<Module>> = candidates(from, name).iter().filter_map(|c| lookup(c)).filter(|m| m.fields.is_some() || m.interface.is_some()).collect();
    // An extern struct: its name is global, as an extern module's is, so a
    // struct of a namespace that the name could mean too makes it ambiguous.
    if let Some(ext) = from.extern_struct(name) {
        if let Some(other) = structs.first() {
            return Err(format!(
                "`{name}` is ambiguous: it can mean struct `{}` or extern struct `{name}`; write the full name of the first, or rename the second",
                other.name
            ));
        }
        if !args.is_empty() {
            return Err(format!("extern struct `{name}` takes no type arguments"));
        }
        return Ok(Type::Struct(ext.name.clone(), Vec::new()));
    }
    if let Some(pos) = structs.iter().position(|m| from.private_structs.iter().any(|s| format!("{}.{s}", from.name) == m.name)) {
        structs = vec![structs.swap_remove(pos)];
    } else if let Some(ns) = &from.namespace {
        let local = format!("{ns}.{name}");
        if let Some(pos) = structs.iter().position(|m| m.name == local) {
            structs = vec![structs.swap_remove(pos)];
        }
    }
    // A struct of the program wins over the lib's (`Date` with `use Shop;`
    // and a `Shop.Date`), as for calls.
    if structs.len() > 1 && structs.iter().any(|m| !m.lib) {
        structs.retain(|m| !m.lib);
    }
    if structs.len() > 1 {
        let list: Vec<String> = structs.iter().map(|m| format!("struct `{}`", m.name)).collect();
        return Err(format!("`{name}` is ambiguous: it can mean {}; write the full name", list.join(" or ")));
    }
    if let Some(s) = structs.pop() {
        note_use(from, &s.name, name);
        if let Some(owner) = s.private_to.as_ref().filter(|o| **o != from.name && from.private_to.as_ref() != Some(*o)) {
            return Err(format!("struct `{}` is private to module `{owner}` (declare it outside the module to share it)", s.name));
        }
        let mut args = args;
        if args.len() < s.type_params.len() && s.type_defaults.get(args.len()).is_some_and(Option::is_some) {
            for i in args.len()..s.type_params.len() {
                let t = s.type_defaults[i].as_ref().expect("defaults come last").resolve(&|n, a| expand(&s, n, a, modules, &mut stack.clone()))?;
                let given = args.clone();
                args.push(t.subst(&|v| s.type_params[..i].iter().position(|p| p == v).map(|j| given[j].clone()))?);
            }
        }
        if s.type_params.len() != args.len() {
            return Err(format!("{} {}", s.kind(), crate::parser::arity_error(name, &s.type_params, &s.type_defaults)));
        }
        if s.interface.is_some() {
            return Ok(Type::Interface(s.name.clone(), args));
        }
        return Ok(Type::Struct(s.name.clone(), args));
    }
    let Some((mref, tname)) = name.rsplit_once('.') else {
        if let Some(t) = crate::ast::core_tagged(name, &args) {
            return t;
        }
        return Err(crate::parser::unknown_type(name));
    };
    let mut found: Vec<Rc<Module>> = Vec::new();
    for c in candidates(from, mref) {
        let m = if c == from.name { Some(Rc::new(from.clone())) } else { modules(&c) };
        if let Some(m) = m {
            found.push(m);
        }
    }
    if let Some(ns) = &from.namespace {
        let local = format!("{ns}.{mref}");
        if let Some(pos) = found.iter().position(|m| m.name == local) {
            found = vec![found.swap_remove(pos)];
        }
    }
    if found.len() > 1 && found.iter().any(|m| !m.lib) {
        found.retain(|m| !m.lib);
    }
    // `PlugConn.Conn`: an extern struct by its block's name.
    if found.is_empty() && from.extern_struct(tname).is_some() {
        return Err(format!("write `{tname}`: an extern struct's name is global, as an extern module's, and is written without its block's"));
    }
    let target = match found.len() {
        0 => return Err(format!("unknown module `{mref}` in type `{name}`")),
        1 => found.pop().unwrap(),
        _ => {
            let list: Vec<String> = found.iter().map(|m| format!("module `{}`", m.name)).collect();
            return Err(format!("`{mref}` in type `{name}` is ambiguous: it can mean {}; write the full name", list.join(" or ")));
        }
    };
    note_use(from, &target.name, mref);
    let full = format!("{}.{tname}", target.name);
    let Some(d) = crate::parser::type_named(&target.types, tname, args.len()) else {
        return Err(format!("module `{}` has no type `{tname}`", target.name));
    };
    if !d.export && target.name != from.name {
        return Err(format!("type `{tname}` of module `{}` is not exported (mark it `export type`)", target.name));
    }
    let mut args = args;
    if args.len() < d.params.len() && d.defaults.get(args.len()).is_some_and(Option::is_some) {
        for i in args.len()..d.params.len() {
            let t = d.defaults[i].as_ref().expect("defaults come last").resolve(&|n, a| expand(&target, n, a, modules, &mut stack.clone()))?;
            let given = args.clone();
            args.push(t.subst(&|v| d.params[..i].iter().position(|p| p == v).map(|j| given[j].clone()))?);
        }
    }
    args = d.packed(args)?;
    if d.params.len() != args.len() {
        // (Those that can be written here.)
        let forms: Vec<TypeDecl> = target.types.iter().filter(|e| e.name == d.name && (e.export || target.name == from.name)).cloned().collect();
        return Err(crate::parser::wrong_arity(&forms, name, &args));
    }
    crate::parser::check_fn_arguments(d, &args)?;
    if let Some((_, first)) = stack.iter().find(|(s, a)| *s == full && a.len() == args.len()) {
        // Types of two modules that refer to each other: kept by name.
        if *first != args {
            let first: Vec<String> = first.iter().map(|t| t.to_string()).collect();
            return Err(format!("`{name}` must refer to itself as `{name}<{}>`", first.join(", ")));
        }
        mark_recursive(&full, args.len());
        return Ok(Type::Rec(full, args));
    }
    // The definition may name types of further modules, written from its own module.
    let body = |args: &[Type], stack: &mut Vec<(String, Vec<Type>)>| -> Result<Type, String> {
        stack.push((full.clone(), args.to_vec()));
        // Its parameters first: the types it names are then reached with
        // the arguments they are given here.
        let t = lenient(|| {
            d.ty.subst(&|v| d.params.iter().position(|p| p == v).map(|i| args[i].clone()))
                .and_then(|b| if crate::patterns::has_pattern(&b) { crate::patterns::type_shapes(&target, &b, modules) } else { Ok(b) })
                .and_then(|b| b.resolve(&|n, a| expand(&target, n, a, modules, &mut stack.clone())))
        });
        stack.pop();
        t
    };
    let mut t = body(&args, stack)?;
    if args.contains(&Type::Void) {
        t = lenient(|| crate::patterns::without_void(&t))?;
    }
    if !take_mark(&full, args.len()) {
        return Ok(t);
    }
    let own: Vec<Type> = d.params.iter().map(|p| Type::Var(p.clone())).collect();
    let def = if own == args { t } else { body(&own, stack)? };
    take_mark(&full, args.len());
    finish_recursive(&full, d.params.clone(), def)?;
    Ok(Type::Rec(full, args))
}
