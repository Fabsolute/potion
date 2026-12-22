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

/// The full names `reference` may mean in `module`, most specific first,
/// without duplicates.
pub fn candidates(module: &Module, reference: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut push = |c: String| {
        if !out.contains(&c) {
            out.push(c);
        }
    };
    if let Some(ns) = &module.namespace {
        push(format!("{ns}.{reference}"));
    }
    for u in &module.uses {
        push(format!("{}.{reference}", u.path));
    }
    push(reference.to_string());
    out
}

/// Rewrites the module of every remote call to its full name and marks the
/// `use` lines that were needed. `is_module` says whether a full name is a
/// known Potion module (the module itself counts), `is_extern` whether a name
/// is an extern module this file can call. `all_modules`, when the whole set
/// is known (a project), marks `use` lines that name no namespace.
/// Unknown names are left alone: the type checker reports them.
pub fn resolve(
    module: &mut Module,
    is_module: &dyn Fn(&str) -> bool,
    is_extern: &dyn Fn(&str) -> bool,
    all_modules: Option<&[String]>,
) -> Result<(), CompileError> {
    let me = module.clone();
    let own = me.name.clone();
    let known = |c: &str| c == own || is_module(c);
    let mut used = vec![false; module.uses.len()];
    let mut err = None;
    let mut fix = |m: &mut String, span: Span| {
        if err.is_some() {
            return;
        }
        let mut found: Vec<String> = candidates(&me, m).into_iter().filter(|c| known(c)).collect();
        // The file's own namespace comes first: it is never ambiguous with a
        // `use` or with a module without a namespace.
        if let Some(ns) = &me.namespace {
            let local = format!("{ns}.{m}");
            if found.contains(&local) {
                found = vec![local];
            }
        }
        let ext = !m.contains('.') && is_extern(m);
        if found.len() + ext as usize > 1 {
            let mut list: Vec<String> = found.iter().map(|c| format!("module `{c}`")).collect();
            if ext {
                list.push(format!("extern module `{m}`"));
            }
            err = Some(CompileError::new(
                format!("`{m}` is ambiguous: it can mean {}; write the full name", list.join(" or ")),
                span,
            ));
            return;
        }
        if let Some(c) = found.into_iter().next() {
            for (i, u) in me.uses.iter().enumerate() {
                if c == format!("{}.{m}", u.path) {
                    used[i] = true;
                }
            }
            *m = c;
        }
    };
    for f in &mut module.functions {
        for s in &mut f.body {
            stmt(s, &mut fix);
        }
    }
    if let Some(e) = err {
        return Err(e);
    }
    for (u, used) in module.uses.iter_mut().zip(used) {
        u.used = used;
        if let Some(all) = all_modules {
            let prefix = format!("{}.", u.path);
            u.known = all.iter().any(|m| m.starts_with(&prefix));
        }
    }
    Ok(())
}

fn stmt(s: &mut Stmt, fix: &mut dyn FnMut(&mut String, Span)) {
    for e in s.exprs_mut() {
        expr(e, fix);
    }
    for b in s.blocks_mut() {
        b.iter_mut().for_each(|s| stmt(s, fix));
    }
}

fn expr(e: &mut Expr, fix: &mut dyn FnMut(&mut String, Span)) {
    let span = e.span;
    if let ExprKind::RemoteCall(m, _, _) | ExprKind::FnRef(m, _) = &mut e.kind {
        fix(m, span);
    }
    e.children_mut().into_iter().for_each(|a| expr(a, fix));
}

/// Replaces other modules' type names (`Shop.Price`, `Money<int>` from a
/// `use`d namespace written as `Money.Amount`) with their definitions, in the
/// module's functions, extern declarations and `type` declarations. The
/// module part follows the rules of calls (see [`candidates`]); the type must
/// be `export type`. `modules` gives a module by its full name.
pub fn qualified_types(module: &mut Module, modules: &dyn Fn(&str) -> Option<Module>) -> Result<(), CompileError> {
    let me = module.clone();
    let mut fix = |t: &mut Type, span: Span, _: &[String]| -> Result<(), CompileError> {
        if has_qualified(t) {
            *t = t.resolve(&|n, a| expand(&me, n, a, modules, &mut Vec::new())).map_err(|m| CompileError::new(m, span))?;
        }
        Ok(())
    };
    crate::parser::each_type(module, &mut fix)?;
    for d in module.types.iter_mut() {
        if has_qualified(&d.ty) {
            d.ty = d.ty.resolve(&|n, a| expand(&me, n, a, modules, &mut Vec::new())).map_err(|m| CompileError::new(m, d.span))?;
        }
    }
    Ok(())
}

/// The modules named by other modules' types in `module`, with a position.
pub fn type_modules(module: &Module) -> Vec<(String, Span)> {
    let mut out: Vec<(String, Span)> = Vec::new();
    let mut copy = module.clone();
    let mut add = |t: &mut Type, span: Span, _: &[String]| -> Result<(), CompileError> {
        let mut names = Vec::new();
        qualified_names(t, &mut names);
        for n in names {
            let m = n.rsplit_once('.').map(|(m, _)| m.to_string()).unwrap_or_default();
            if !out.iter().any(|(o, _)| *o == m) {
                out.push((m, span));
            }
        }
        Ok(())
    };
    let _ = crate::parser::each_type(&mut copy, &mut add);
    for d in &mut copy.types {
        let _ = add(&mut d.ty, d.span, &[]);
    }
    out
}

fn qualified_names(t: &Type, out: &mut Vec<String>) {
    match t {
        Type::Named(n, args) => {
            if n.contains('.') {
                out.push(n.clone());
            }
            args.iter().for_each(|a| qualified_names(a, out));
        }
        Type::List(e) => qualified_names(e, out),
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

/// `name` (written in module `from`, with type arguments `args`) as its
/// definition.
fn expand(from: &Module, name: &str, args: Vec<Type>, modules: &dyn Fn(&str) -> Option<Module>, stack: &mut Vec<String>) -> Result<Type, String> {
    let Some((mref, tname)) = name.rsplit_once('.') else {
        return Ok(Type::Named(name.to_string(), args));
    };
    let mut found: Vec<Module> = Vec::new();
    for c in candidates(from, mref) {
        let m = if c == from.name { Some(from.clone()) } else { modules(&c) };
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
    let target = match found.len() {
        0 => return Err(format!("unknown module `{mref}` in type `{name}`")),
        1 => found.pop().unwrap(),
        _ => {
            let list: Vec<String> = found.iter().map(|m| format!("module `{}`", m.name)).collect();
            return Err(format!("`{mref}` in type `{name}` is ambiguous: it can mean {}; write the full name", list.join(" or ")));
        }
    };
    let full = format!("{}.{tname}", target.name);
    let Some(d) = target.types.iter().find(|d| d.name == tname) else {
        return Err(format!("module `{}` has no type `{tname}`", target.name));
    };
    if !d.export && target.name != from.name {
        return Err(format!("type `{tname}` of module `{}` is not exported (mark it `export type`)", target.name));
    }
    if d.params.len() != args.len() {
        return Err(if d.params.is_empty() {
            format!("`{full}` takes no type arguments")
        } else {
            format!("`{full}` takes {} type argument(s): `{name}<{}>`", d.params.len(), d.params.join(", "))
        });
    }
    if stack.contains(&full) {
        return Err(format!("type `{full}` refers to itself; recursive types are not supported yet"));
    }
    stack.push(full);
    // The definition may name types of further modules, written from its own module.
    let body = d.ty.resolve(&|n, a| expand(&target, n, a, modules, &mut stack.clone()))?;
    stack.pop();
    body.subst(&|v| d.params.iter().position(|p| p == v).map(|i| args[i].clone()))
}
