//! `inline function`: every call gets the function's body, and the function
//! itself is not compiled.
//!
//! After type checking, each call `f(a, b)` of an inline function becomes the
//! body applied on the spot, `(fun(X, Y) -> Body end)(A, B)`. That keeps the
//! meaning of an ordinary call: the arguments are evaluated once and in order,
//! names in the body cannot clash with names at the call site, and `return`
//! and `?` leave only the inlined body. The Erlang compiler turns such an
//! applied fun into plain code, so no fun is built at run time.

use std::collections::{HashMap, HashSet};

use crate::ast::*;
use crate::error::CompileError;

type Key = (String, String);

/// Expands every call of an inline function in `modules`, then removes the
/// inline functions. An error comes with the index of its module.
pub fn expand(mut modules: Vec<&mut Module>) -> Result<(), (usize, CompileError)> {
    let mut inline: HashMap<Key, (usize, Function)> = HashMap::new();
    for (i, m) in modules.iter().enumerate() {
        for f in m.functions.iter().filter(|f| f.inline) {
            inline.insert((m.name.clone(), f.name.clone()), (i, f.clone()));
        }
    }
    if inline.is_empty() {
        return Ok(());
    }
    let exported: HashSet<Key> = modules
        .iter()
        .flat_map(|m| {
            m.functions.iter().filter(|f| f.visibility == Visibility::Export).map(|f| (m.name.clone(), f.name.clone()))
        })
        .collect();

    let mut keys: Vec<&Key> = inline.keys().collect();
    keys.sort();
    for key in &keys {
        let (i, f) = &inline[*key];
        if f.visibility == Visibility::Export {
            check_reachable(key, f, &inline, &exported).map_err(|e| (*i, e))?;
        }
    }

    let mut ex = Expander { inline: &inline, done: HashMap::new(), stack: Vec::new() };
    for key in &keys {
        let i = inline[*key].0;
        ex.body(key).map_err(|e| (i, e))?;
    }
    for (i, m) in modules.iter_mut().enumerate() {
        let name = m.name.clone();
        for f in m.functions.iter_mut().filter(|f| !f.inline) {
            ex.stmts(&mut f.body, &name).map_err(|e| (i, e))?;
        }
        m.functions.retain(|f| !f.inline);
    }
    Ok(())
}

/// The local calls of an exported inline function (through the inline
/// functions it calls) must reach exported functions: the body is copied
/// into other modules.
fn check_reachable(
    key: &Key,
    f: &Function,
    inline: &HashMap<Key, (usize, Function)>,
    exported: &HashSet<Key>,
) -> Result<(), CompileError> {
    let module = &key.0;
    let mut seen = HashSet::new();
    let mut stack = vec![f];
    while let Some(g) = stack.pop() {
        if !seen.insert(g.name.clone()) {
            continue;
        }
        let mut calls = Vec::new();
        g.body.iter().for_each(|s| local_calls(s, module, &mut calls));
        for (callee, span) in calls {
            let ck = (module.clone(), callee.clone());
            if let Some((_, h)) = inline.get(&ck) {
                stack.push(h);
            } else if !exported.contains(&ck) {
                return Err(CompileError::new(
                    format!(
                        "exported inline function `{}` calls `{callee}`, which is not exported: the body is copied into the modules that call `{}`, and they cannot reach `{callee}`; export it",
                        f.name, f.name
                    ),
                    span,
                ));
            }
        }
    }
    Ok(())
}

/// Calls of functions of `module` in a statement, with their positions.
fn local_calls(s: &Stmt, module: &str, out: &mut Vec<(String, crate::error::Span)>) {
    fn expr(e: &Expr, module: &str, out: &mut Vec<(String, crate::error::Span)>) {
        match &e.kind {
            ExprKind::Call(name, _) => out.push((name.clone(), e.span)),
            ExprKind::RemoteCall(m, name, _) if m == module => out.push((name.clone(), e.span)),
            _ => {}
        }
        e.children().into_iter().for_each(|c| expr(c, module, out));
        e.blocks().into_iter().flatten().for_each(|s| local_calls(s, module, out));
    }
    s.exprs().into_iter().for_each(|e| expr(e, module, out));
    s.blocks().into_iter().flatten().for_each(|s| local_calls(s, module, out));
}

struct Expander<'a> {
    inline: &'a HashMap<Key, (usize, Function)>,
    /// Bodies with their own inline calls expanded.
    done: HashMap<Key, Vec<Stmt>>,
    /// The inline functions being expanded, to find recursion.
    stack: Vec<Key>,
}

impl Expander<'_> {
    /// The body of an inline function, its own inline calls expanded.
    fn body(&mut self, key: &Key) -> Result<Vec<Stmt>, CompileError> {
        if let Some(b) = self.done.get(key) {
            return Ok(b.clone());
        }
        let (_, f) = &self.inline[key];
        if let Some(at) = self.stack.iter().position(|k| k == key) {
            let through: Vec<String> = self.stack[at + 1..].iter().map(|k| format!("`{}`", k.1)).collect();
            let how = if through.is_empty() { String::new() } else { format!(" (through {})", through.join(", ")) };
            return Err(CompileError::new(
                format!(
                    "inline function `{}` calls itself{how}: its body is copied into every call, so it cannot be recursive; remove `inline`",
                    f.name
                ),
                f.span,
            ));
        }
        self.stack.push(key.clone());
        let mut body = f.body.clone();
        self.stmts(&mut body, &key.0)?;
        self.stack.pop();
        self.done.insert(key.clone(), body.clone());
        Ok(body)
    }

    fn stmts(&mut self, body: &mut [Stmt], module: &str) -> Result<(), CompileError> {
        for s in body.iter_mut() {
            for e in s.exprs_mut() {
                self.expr(e, module)?;
            }
            for b in s.blocks_mut() {
                self.stmts(b, module)?;
            }
        }
        Ok(())
    }

    fn expr(&mut self, e: &mut Expr, module: &str) -> Result<(), CompileError> {
        for c in e.children_mut() {
            self.expr(c, module)?;
        }
        for b in e.blocks_mut() {
            self.stmts(b, module)?;
        }
        let key = match &e.kind {
            ExprKind::Call(name, _) => (module.to_string(), name.clone()),
            ExprKind::RemoteCall(m, name, _) => (m.clone(), name.clone()),
            _ => return Ok(()),
        };
        if !self.inline.contains_key(&key) {
            return Ok(());
        }
        let mut body = self.body(&key)?;
        if key.0 != module {
            qualify(&mut body, &key.0);
        }
        let f = &self.inline[&key].1;
        let args = match &mut e.kind {
            ExprKind::Call(_, args) | ExprKind::RemoteCall(_, _, args) => std::mem::take(args),
            _ => unreachable!(),
        };
        let lambda = Lambda {
            params: f.params.iter().map(|p| (p.name.clone(), Some(p.ty.clone()), p.span)).collect(),
            ret: Some(f.ret.clone()),
            body,
            expr_body: false,
        };
        let fn_type = Type::Fn(f.params.iter().map(|p| p.ty.clone()).collect(), Box::new(f.ret.clone()));
        let mut fun = Expr::new(ExprKind::Lambda(Box::new(lambda)), e.span);
        fun.ty = Some(fn_type);
        e.kind = ExprKind::Apply(Box::new(fun), args);
        Ok(())
    }
}

/// Local calls in a body moved out of `module` call it by name.
fn qualify(body: &mut [Stmt], module: &str) {
    fn expr(e: &mut Expr, module: &str) {
        if let ExprKind::Call(name, args) = &mut e.kind {
            e.kind = ExprKind::RemoteCall(module.to_string(), std::mem::take(name), std::mem::take(args));
        }
        e.children_mut().into_iter().for_each(|c| expr(c, module));
        e.blocks_mut().into_iter().for_each(|b| qualify(b, module));
    }
    for s in body.iter_mut() {
        s.exprs_mut().into_iter().for_each(|e| expr(e, module));
        s.blocks_mut().into_iter().for_each(|b| qualify(b, module));
    }
}
