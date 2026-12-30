//! `inline function`: every call gets the function's body, and the function
//! itself is not compiled.
//!
//! After type checking, each call `f(a, b)` of an inline function becomes the
//! body applied on the spot: a call of a lambda, `((x, y) -> { body })(a, b)`.
//! That keeps the meaning of an ordinary call: the arguments are evaluated
//! once and in order, names in the body cannot clash with names at the call
//! site, and `return` and `?` leave only the inlined body. The code generator
//! writes the body in place of such a call (`FnGen::in_place`), with no fun.
//!
//! The body gets the position of the call: it may come from another file, and
//! a stack trace names the function that made the call.

use std::collections::{HashMap, HashSet};

use crate::ast::*;
use crate::error::{CompileError, Span};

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

    let mut ex = Expander { inline: &inline, done: HashMap::new(), stack: Vec::new(), receives: 0, generic: 0 };
    for key in &keys {
        let i = inline[*key].0;
        ex.body(key).map_err(|e| (i, e))?;
    }
    for (i, m) in modules.iter_mut().enumerate() {
        let name = m.name.clone();
        // (The numbers of a module's code are its own.)
        ex.receives = 0;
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
fn local_calls(s: &Stmt, module: &str, out: &mut Vec<(String, Span)>) {
    fn expr(e: &Expr, module: &str, out: &mut Vec<(String, Span)>) {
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
    /// How many `receive`s with `after` were copied (see `respan`).
    receives: usize,
    /// How many bodies of generic functions were copied.
    generic: usize,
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
            let instead = if f.params.iter().any(Param::takes_rest) { "take a list in place of the `...`" } else { "remove `inline`" };
            return Err(CompileError::new(
                format!(
                    "inline function `{}` calls itself{how}: its body is copied into every call, so it cannot be recursive; {instead}",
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
        let inner = match &mut e.kind {
            ExprKind::TypeArgs(call, _) => call.children_mut(),
            _ => e.children_mut(),
        };
        for c in inner {
            self.expr(c, module)?;
        }
        for b in e.blocks_mut() {
            self.stmts(b, module)?;
        }
        // `f<User>()`: kept by the type checker where nothing else says `T`.
        let mut types = Vec::new();
        if let ExprKind::TypeArgs(call, ts) = &mut e.kind {
            types = std::mem::take(ts);
            let ty = e.ty.take();
            *e = std::mem::replace(&mut **call, Expr::new(ExprKind::Bool(false), e.span));
            e.ty = ty;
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
        // `...args: A`: the body for the number of arguments this call has.
        // In the body of another such function that number may not be known
        // yet: its calls are expanded in each copy of it.
        // (Not always the last: hidden parameters of constraints follow it.)
        let rest = self.inline[&key].1.params.iter().position(Param::takes_rest);
        if let Some(at) = rest {
            if let Some(Expr { kind: ExprKind::Tuple(given), .. }) = e.children().get(at) {
                if given.iter().any(is_spread) {
                    return Ok(());
                }
            }
        }
        if key.0 != module {
            qualify(&mut body, &key.0);
        }
        // What `T` is in this call, for `annotations<V, Field, T>()`.
        let mut f = self.inline[&key].1.clone();
        if !f.type_params.is_empty() {
            let mut given: Vec<(String, Type)> = f.type_params.iter().cloned().zip(types).collect();
            let args = e.children();
            if given.is_empty() {
                f.params.iter().zip(args).for_each(|(p, a)| a.ty.iter().for_each(|t| crate::rustgen::unify(&p.ty, t, &mut given)));
            }
            crate::comptime::give_types(&mut body, &given);
        }
        respan(&mut body, e.span, &mut self.receives);
        // In Rust each copy of a generic body has types of its own: its `T`
        // is not the `T` of the function around the call.
        if f.portable && !f.type_params.is_empty() {
            self.generic += 1;
            let own = |v: &str| Some(Type::Var(if f.type_params.iter().any(|p| p == v) { format!("{v}@{}", self.generic) } else { v.to_string() }));
            let rename = |t: &Type| t.subst(&own).unwrap_or_else(|_| t.clone());
            crate::rustgen::subst_stmts(&mut body, &rename);
            let (params, ret) = (f.params.iter().map(|p| rename(&p.ty)).collect::<Vec<_>>(), rename(&f.ret));
            f.params.iter_mut().zip(params).for_each(|(p, t)| p.ty = t);
            f.ret = ret;
        }
        let mut args = match &mut e.kind {
            ExprKind::Call(_, args) | ExprKind::RemoteCall(_, _, args) => std::mem::take(args),
            _ => unreachable!(),
        };
        if let Some(at) = rest {
            let ExprKind::Tuple(given) = args.remove(at).kind else { unreachable!("made by the type checker") };
            let all = f.params.remove(at);
            let mut own = Vec::new();
            for (i, a) in given.iter().enumerate() {
                let name = format!("{}@{}", all.name, i + 1);
                let mut value = Expr::new(ExprKind::Var(name.clone()), e.span);
                value.ty = a.ty.clone();
                own.push(value);
                f.params.insert(at + i, Param { name, ty: a.ty.clone().unwrap_or_else(Type::unknown), ..all.clone() });
            }
            args.splice(at..at, given);
            pass_on(&mut body, &own);
            self.stmts(&mut body, module)?;
        }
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

/// `...args` as an argument.
fn is_spread(e: &Expr) -> bool {
    matches!(&e.kind, ExprKind::NamedArg(n, _) if n == SPREAD)
}

/// Puts `values` in place of every `...args` in the body of a function with
/// that parameter (it has one, and is used only so).
fn pass_on(body: &mut [Stmt], values: &[Expr]) {
    fn expr(e: &mut Expr, values: &[Expr]) {
        if let ExprKind::Apply(_, args) | ExprKind::Tuple(args) = &mut e.kind {
            if args.iter().any(is_spread) {
                *args = std::mem::take(args).into_iter().flat_map(|a| if is_spread(&a) { values.to_vec() } else { vec![a] }).collect();
            }
        }
        e.children_mut().into_iter().for_each(|c| expr(c, values));
        e.blocks_mut().into_iter().for_each(|b| pass_on(b, values));
    }
    for s in body.iter_mut() {
        s.exprs_mut().into_iter().for_each(|e| expr(e, values));
        s.blocks_mut().into_iter().for_each(|b| pass_on(b, values));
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

/// Gives a copied body the position `at` of its call. The `after` arm of a
/// `receive` finds its time by its position, so each copy gets one of its own
/// (a column no source has).
pub(crate) fn respan(body: &mut [Stmt], at: Span, receives: &mut usize) {
    fn pattern(p: &mut Pattern, at: Span, after: Span) {
        match p {
            Pattern::After(s) => *s = after,
            Pattern::Name(_, s)
            | Pattern::Tuple(_, s)
            | Pattern::Map(_, _, s)
            | Pattern::List(_, _, s)
            | Pattern::Typed(_, _, s)
            | Pattern::Range(_, _, s)
            | Pattern::Prefix(_, _, s)
            | Pattern::Bytes(_, s)
            | Pattern::As(_, _, s)
            | Pattern::Or(_, s)
            | Pattern::Struct(_, _, s) => *s = at,
            Pattern::Literal(e) => e.span = at,
            Pattern::Equal(_) | Pattern::Skip => {}
        }
        p.children_mut().into_iter().for_each(|p| pattern(p, at, after));
    }
    fn expr(e: &mut Expr, at: Span, receives: &mut usize) {
        e.span = at;
        let mut after = at;
        match &mut e.kind {
            ExprKind::Match(value, arms) => {
                if matches!(value.kind, ExprKind::Receive(Some(_))) {
                    *receives += 1;
                    after.col = 1_000_000 + *receives;
                }
                arms.iter_mut().for_each(|a| pattern(&mut a.pattern, at, after));
            }
            ExprKind::For(f) => {
                for s in &mut f.sources {
                    s.span = at;
                    pattern(&mut s.pattern, at, at);
                }
            }
            _ => {}
        }
        e.children_mut().into_iter().for_each(|c| expr(c, at, receives));
        e.blocks_mut().into_iter().for_each(|b| stmts(b, at, receives));
        if let ExprKind::Match(value, _) = &mut e.kind {
            if let ExprKind::Receive(Some(time)) = &mut value.kind {
                time.span = after;
            }
        }
    }
    fn stmts(body: &mut [Stmt], at: Span, receives: &mut usize) {
        for s in body {
            match s {
                Stmt::LetPattern { pattern: p, .. }
                | Stmt::IfLet { pattern: p, .. }
                | Stmt::Assert { pattern: Some(p), .. }
                | Stmt::While { pattern: Some(p), .. } => pattern(p, at, at),
                _ => {}
            }
            *s.span_mut() = at;
            s.exprs_mut().into_iter().for_each(|e| expr(e, at, receives));
            s.own_blocks_mut().into_iter().for_each(|b| stmts(b, at, receives));
        }
    }
    stmts(body, at, receives);
}
