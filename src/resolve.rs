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
    match s {
        Stmt::Let { value: e, .. } | Stmt::Expr { expr: e, .. } | Stmt::Return { value: Some(e), .. } => expr(e, fix),
        Stmt::Return { value: None, .. } => {}
        Stmt::If { cond, then_body, else_body, .. } => {
            expr(cond, fix);
            then_body.iter_mut().chain(else_body.iter_mut().flatten()).for_each(|s| stmt(s, fix));
        }
    }
}

fn expr(e: &mut Expr, fix: &mut dyn FnMut(&mut String, Span)) {
    let span = e.span;
    match &mut e.kind {
        ExprKind::Unary(_, a) | ExprKind::ToFloat(a) | ExprKind::Cast(_, a) => expr(a, fix),
        ExprKind::Binary(_, a, b) => {
            expr(a, fix);
            expr(b, fix);
        }
        ExprKind::Call(_, args) | ExprKind::List(args) => args.iter_mut().for_each(|a| expr(a, fix)),
        ExprKind::ExternCall(c) => c.args.iter_mut().for_each(|a| expr(a, fix)),
        ExprKind::RemoteCall(m, _, args) => {
            fix(m, span);
            args.iter_mut().for_each(|a| expr(a, fix));
        }
        _ => {}
    }
}
