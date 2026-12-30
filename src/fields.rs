//! `fields<T>()` in an interface's default body: the fields of the struct
//! that takes the body, written out before the type checker sees them.
//!
//! `[f in fields<T>() -> show(f.name, f.of(value))]` becomes
//! `[show("name", value.name), show("age", value.age)]`, so each field is
//! checked with its own type. Nothing of it is left when the program runs.

use crate::ast::*;
use crate::error::{CompileError, Span};

type Result<T> = std::result::Result<T, CompileError>;

/// The columns of what was written out for a field: after those of any
/// source, the field's own column added. An error there is told at the field
/// (see [`field_at`]).
const COLUMNS: usize = 500_000;

/// What `f` may be used for.
const USES: &str = "`f.name`, `f.type` and `f.of(value)`";

/// The names that stand for a field in `[f in fields<T>() -> ...]`.
pub fn names(sources: &[ForSource]) -> Vec<String> {
    sources
        .iter()
        .filter(|s| type_of(&s.from).is_some())
        .filter_map(|s| match &s.pattern {
            Pattern::Name(n, _) => Some(n.clone()),
            _ => None,
        })
        .collect()
}

/// `f.type` where a type stands, until the field is known.
pub fn hole(name: &str) -> Type {
    Type::Var(format!("{name}.type"))
}

/// The `T` of a call `fields<T>()`.
fn type_of(e: &Expr) -> Option<&Type> {
    let ExprKind::TypeArgs(call, ts) = &e.kind else { return None };
    match (&call.kind, ts.as_slice()) {
        (ExprKind::Call(n, args), [t]) if n == "fields" && args.is_empty() => Some(t),
        _ => None,
    }
}

/// Checks the uses of `fields<T>()` in an interface's default body, `target`
/// its `T`: the errors that do not depend on the struct, told where they are.
pub fn check(body: &[Stmt], target: &str) -> Result<()> {
    let me = Type::Var(target.to_string());
    let one = StructField { name: "a".into(), ty: Type::unknown(), default: None, span: Span::default() };
    Writer { me: &me, target, name: target, fields: &[one], receives: &mut 0 }.body(&mut body.to_vec())
}

/// Writes out the `fields<T>()` of a default body copied into `module`, whose
/// interface calls it `target`.
pub fn write(body: &mut [Stmt], module: &Module, target: &str, receives: &mut usize) -> Result<()> {
    let me = Type::Struct(module.name.clone(), module.type_params.iter().map(|p| Type::Var(p.clone())).collect());
    Writer { me: &me, target, name: &module.name, fields: module.fields.as_deref().unwrap_or_default(), receives }.body(body)
}

fn field_span(f: &StructField) -> Span {
    Span { col: COLUMNS + f.span.col, ..f.span }
}

/// The field an error's position stands for.
pub fn field_at(fields: &Option<Vec<StructField>>, at: Span) -> Option<&StructField> {
    let col = at.col.checked_sub(COLUMNS)?;
    fields.iter().flatten().find(|f| Span { col, ..at } == f.span)
}

/// Gives what was written out the positions of its fields, once checked.
pub fn settle(body: &mut [Stmt]) {
    fn at(s: &mut Span) {
        if (COLUMNS..2 * COLUMNS).contains(&s.col) {
            s.col -= COLUMNS;
        }
    }
    fn expr(e: &mut Expr) {
        at(&mut e.span);
        e.children_mut().into_iter().for_each(expr);
        e.blocks_mut().into_iter().for_each(|b| settle(b));
    }
    for s in body {
        at(s.span_mut());
        s.exprs_mut().into_iter().for_each(expr);
        s.own_blocks_mut().into_iter().for_each(|b| settle(b));
    }
}

struct Writer<'a> {
    /// The struct, as `fields<...>()` names it.
    me: &'a Type,
    /// The interface's name for it: `T(...)` builds one.
    target: &'a str,
    /// The function that builds one.
    name: &'a str,
    fields: &'a [StructField],
    receives: &'a mut usize,
}

impl Writer<'_> {
    fn body(&mut self, body: &mut [Stmt]) -> Result<()> {
        for s in body {
            for e in s.exprs_mut() {
                self.expr(e)?;
            }
            for b in s.own_blocks_mut() {
                self.body(b)?;
            }
        }
        Ok(())
    }

    fn expr(&mut self, e: &mut Expr) -> Result<()> {
        let span = e.span;
        if let ExprKind::Call(n, args) = &mut e.kind {
            if n == self.target {
                self.build(n, args, span)?;
            }
        }
        if let ExprKind::For(f) = &e.kind {
            if f.sources.iter().any(|s| type_of(&s.from).is_some()) {
                e.kind = self.comprehension(f)?;
            }
        }
        if let Some(t) = type_of(e) {
            self.own(t, span)?;
            return Err(CompileError::new("the fields of `fields<T>()` are only there one by one: write `[f in fields<T>() -> ...]`", span));
        }
        for c in e.children_mut() {
            self.expr(c)?;
        }
        for b in e.blocks_mut() {
            self.body(b)?;
        }
        Ok(())
    }

    /// `T([f in fields<T>() -> value])`: a struct made of a value for each
    /// field, `User(value, value)`.
    fn build(&mut self, name: &mut String, args: &mut Vec<Expr>, span: Span) -> Result<()> {
        let t = self.target;
        let wrong = |at| Err(CompileError::new(format!("`{t}(...)` is made of a value for each field: `{t}([f in fields<{t}>() -> ...])`"), at));
        let [arg] = args.as_slice() else { return wrong(span) };
        let ExprKind::For(f) = &arg.kind else { return wrong(arg.span) };
        if !matches!((f.sources.as_slice(), &f.body), ([s], ForBody::List(_)) if type_of(&s.from).is_some()) {
            return wrong(arg.span);
        }
        if let Some(c) = &f.filter {
            return Err(CompileError::new(format!("`{t}(...)` needs a value for each field: this comprehension cannot leave any out with `if`"), c.span));
        }
        let ExprKind::List(values) = self.comprehension(f)? else { unreachable!("no filter") };
        *args = values;
        *name = self.name.to_string();
        Ok(())
    }

    /// `fields<T>()` is about the struct itself.
    fn own(&self, t: &Type, span: Span) -> Result<()> {
        if t == self.me {
            return Ok(());
        }
        let target = self.target;
        Err(CompileError::new(format!("`fields` gives the fields of the struct that takes this body: write `fields<{target}>()`"), span))
    }

    /// `e` for one field, at the field's position.
    fn one(&mut self, e: &Expr, var: &str, field: &StructField) -> Result<Expr> {
        let mut e = e.clone();
        put(&mut e, var, field)?;
        // (Other `fields<T>()` in it, while their errors have their place.)
        self.expr(&mut e)?;
        let at = field_span(field);
        let mut s = [Stmt::Expr { expr: e, span: at }];
        crate::inline::respan(&mut s, at, self.receives);
        let [Stmt::Expr { expr, .. }] = s else { unreachable!() };
        Ok(expr)
    }

    fn comprehension(&mut self, f: &For) -> Result<ExprKind> {
        let [source] = f.sources.as_slice() else {
            return Err(CompileError::new("`fields<T>()` is the only source of its comprehension: put the other one inside, `[f in fields<T>() -> [x in xs -> ...]]`", f.sources[0].span));
        };
        self.own(type_of(&source.from).expect("fields"), source.from.span)?;
        let Pattern::Name(var, _) = &source.pattern else {
            return Err(CompileError::new("a field of `fields<T>()` has one name: `[f in fields<T>() -> f.name]`", source.span));
        };
        if source.to.is_some() {
            return Err(CompileError::new("`fields<T>()` is no range", source.span));
        }
        let span = source.span;
        let parts: Vec<&Expr> = match &f.body {
            ForBody::List(v) => vec![v],
            ForBody::Map(k, v) => vec![k, v],
            ForBody::Each(_) => {
                return Err(CompileError::new("`fields<T>()` is read in a comprehension, not in a `for` statement: `[f in fields<T>() -> ...]`", span));
            }
        };
        // Each field's `[value]` (or `{[key]: value}`), and its condition.
        let mut out: Vec<(Option<Expr>, Vec<Expr>)> = Vec::new();
        for field in self.fields {
            let mut filter = f.filter.as_ref().map(|c| self.one(c, var, field)).transpose()?;
            // A condition on names and types only is decided here, so a field
            // it leaves out is not checked.
            match filter.as_ref().and_then(decided) {
                Some(false) => continue,
                Some(true) => filter = None,
                None => {}
            }
            out.push((filter, parts.iter().map(|e| self.one(e, var, field)).collect::<Result<_>>()?));
        }
        let list = matches!(f.body, ForBody::List(_));
        let made = |values: Vec<Expr>| {
            let mut values = values.into_iter();
            match (list, values.next(), values.next()) {
                (true, v, _) => ExprKind::List(v.into_iter().collect()),
                (false, Some(k), Some(v)) => ExprKind::Map(vec![(k, v)]),
                _ => ExprKind::Map(Vec::new()),
            }
        };
        if out.iter().all(|(c, _)| c.is_none()) {
            return Ok(if list {
                ExprKind::List(out.into_iter().flat_map(|(_, v)| v).collect())
            } else {
                ExprKind::Map(out.into_iter().map(|(_, v)| (v[0].clone(), v[1].clone())).collect())
            });
        }
        // `[...(c ? [value] : []), ...]`.
        let mut all: Option<Expr> = None;
        for (c, values) in out.into_iter().rev() {
            let at = source.span;
            let new = |k| Box::new(Expr::new(k, c.as_ref().map_or(at, |c| c.span)));
            let one = match c.clone() {
                Some(c) => new(ExprKind::Cond(Box::new(c), new(made(values)), new(made(Vec::new())))),
                None => new(made(values)),
            };
            all = Some(match all {
                None => *one,
                Some(rest) if list => *new(ExprKind::ListConcat(one, Box::new(rest))),
                Some(rest) => *new(ExprKind::MapMerge(one, Box::new(rest))),
            });
        }
        Ok(all.map_or(made(Vec::new()), |e| e.kind))
    }
}

/// The value of a condition on constants: `"id" != "id"`, `#int == #string`.
fn decided(e: &Expr) -> Option<bool> {
    fn same(a: &Expr, b: &Expr) -> Option<bool> {
        match (&a.kind, &b.kind) {
            (ExprKind::Typed(a, _), _) => same(a, b),
            (_, ExprKind::Typed(b, _)) => same(a, b),
            (ExprKind::Str(a), ExprKind::Str(b)) | (ExprKind::Atom(a), ExprKind::Atom(b)) => Some(a == b),
            (ExprKind::Tuple(a), ExprKind::Tuple(b)) | (ExprKind::List(a), ExprKind::List(b)) => {
                let all = a.iter().zip(b).map(|(a, b)| same(a, b)).collect::<Option<Vec<_>>>()?;
                Some(a.len() == b.len() && !all.contains(&false))
            }
            (ExprKind::Atom(_), ExprKind::Tuple(_)) | (ExprKind::Tuple(_), ExprKind::Atom(_)) => Some(false),
            _ => None,
        }
    }
    match &e.kind {
        ExprKind::Bool(b) => Some(*b),
        ExprKind::Unary(UnOp::Not, e) => Some(!decided(e)?),
        ExprKind::Binary(BinOp::And, a, b) => Some(decided(a)? && decided(b)?),
        ExprKind::Binary(BinOp::Or, a, b) => Some(decided(a)? || decided(b)?),
        ExprKind::Binary(BinOp::Eq, a, b) => same(a, b),
        ExprKind::Binary(BinOp::Ne, a, b) => Some(!same(a, b)?),
        _ => None,
    }
}

/// Puts `field` where `var` stands for it.
fn put(e: &mut Expr, var: &str, field: &StructField) -> Result<()> {
    let is = |r: &Expr| matches!(&r.kind, ExprKind::Var(n) if n == var);
    let span = e.span;
    // `match (f.type) { #int -> ..., _ -> ... }`, `f.type == #int`: one of
    // all types there, so that an arm for another field's type is no error.
    if let ExprKind::Match(v, _) | ExprKind::Binary(BinOp::Eq | BinOp::Ne, v, _) = &mut e.kind {
        if matches!(&v.kind, ExprKind::Field(r, n) if n == "type" && is(r)) {
            let at = v.span;
            let value = std::mem::replace(&mut v.kind, ExprKind::Bool(false));
            v.kind = ExprKind::Typed(Box::new(Expr::new(value, at)), Type::unknown());
        }
    }
    let new = match &mut e.kind {
        // (`f.of(value)` with a lowercase `f` reads as either.)
        ExprKind::MethodCall(r, n, args) if n == "of" && args.len() == 1 && is(r) => Some(ExprKind::Field(Box::new(args.remove(0)), field.name.clone())),
        ExprKind::RemoteCall(m, n, args) if n == "of" && args.len() == 1 && m == var => Some(ExprKind::Field(Box::new(args.remove(0)), field.name.clone())),
        ExprKind::Field(r, n) if n == "name" && is(r) => Some(ExprKind::Str(field.name.clone())),
        ExprKind::Field(r, n) if n == "type" && is(r) => Some(type_value(&field.ty, field_span(field))?.kind),
        ExprKind::Field(r, _) | ExprKind::MethodCall(r, ..) if is(r) => return Err(CompileError::new(format!("a field of `fields<T>()` has {}", USES.replace("f.", &format!("{var}."))), span)),
        ExprKind::RemoteCall(m, ..) if m == var => return Err(CompileError::new(format!("a field of `fields<T>()` has {}", USES.replace("f.", &format!("{var}."))), span)),
        ExprKind::Var(n) if n == var => {
            let uses = USES.replace("f.", &format!("{var}."));
            return Err(CompileError::new(format!("a field of `fields<T>()` is no value of its own: only {uses} can be used"), span));
        }
        _ => None,
    };
    if let Some(k) = new {
        e.kind = k;
    }
    let again: Vec<String> = match &e.kind {
        ExprKind::Lambda(l) => l.params.iter().map(|p| p.0.clone()).collect(),
        ExprKind::For(f) => f.sources.iter().flat_map(|s| s.pattern.names()).map(|(n, _)| n.to_string()).collect(),
        ExprKind::Match(_, arms) => arms.iter().flat_map(|a| a.pattern.names()).map(|(n, _)| n.to_string()).collect(),
        _ => Vec::new(),
    };
    if again.iter().any(|n| n == var) {
        return Err(CompileError::new(format!("`{var}` is the field here: give this another name"), span));
    }
    e.children_mut().into_iter().try_for_each(|c| put(c, var, field))?;
    fn stmts(body: &mut [Stmt], var: &str, field: &StructField) -> Result<()> {
        for s in body {
            crate::parser::statement_types(s, &mut |t, at| fill(t, at, var, field))?;
            s.exprs_mut().into_iter().try_for_each(|e| put(e, var, field))?;
            s.own_blocks_mut().into_iter().try_for_each(|b| stmts(b, var, field))?;
        }
        Ok(())
    }
    e.blocks_mut().into_iter().try_for_each(|b| stmts(b, var, field))?;
    crate::parser::own_types(e, &mut |t, at| fill(t, at, var, field))
}

/// `f.type` in a type.
fn fill(t: &mut Type, at: Span, var: &str, field: &StructField) -> Result<()> {
    let hole = hole(var);
    *t = t.subst(&|n| matches!(&hole, Type::Var(h) if h == n).then(|| field.ty.clone())).map_err(|m| CompileError::new(m, at))?;
    Ok(())
}

/// A field's type as a value: `#int`, `(#Option, #string)`, `#Address`.
fn type_value(t: &Type, span: Span) -> Result<Expr> {
    let atom = |a: &str| Expr::new(ExprKind::Atom(a.into()), span);
    let all = |ts: &[Type]| ts.iter().map(|t| type_value(t, span)).collect::<Result<Vec<_>>>();
    let with = |name: &str, ts: Vec<Expr>| Expr::new(ExprKind::Tuple(std::iter::once(atom(name)).chain(ts).collect()), span);
    let one = |name: &str, t: &Type| Ok(with(name, vec![type_value(t, span)?]));
    let list = |name: &str, ts: &[Type]| Ok(with(name, vec![Expr::new(ExprKind::List(all(ts)?), span)]));
    match t {
        Type::Var(n) => Err(CompileError::new(format!("`{n}` is a type parameter of the struct: which type it is, is not known where the struct is declared, so `f.type` has no value"), span)),
        Type::List(x) => one("list", x),
        Type::Pid(x) => one("pid", x),
        Type::Server(x) => one("server", x),
        Type::Map(k, v) => Ok(with("map", vec![type_value(k, span)?, type_value(v, span)?])),
        Type::AtomLit(a) => Ok(with("atom", vec![atom(a)])),
        Type::Tuple(ts) => list("tuple", ts),
        Type::Fn(ps, r) => Ok(with("Fn", all(ps)?.into_iter().chain([type_value(r, span)?]).collect())),
        Type::Struct(n, ts) | Type::Interface(n, ts) | Type::Rec(n, ts) if !ts.is_empty() => Ok(with(n, all(ts)?)),
        // `(#ref, (#atom, #timer))`, as `ref<#timer>` is written.
        Type::Native(..) if t.tagged_parts().is_some() => match (t.topic_parts(), t.tagged_parts()) {
            (Some((k, m)), _) => Ok(with("Topic", vec![type_value(k, span)?, type_value(m, span)?])),
            (_, Some((k, Some(tag)))) => one(k.lib.unwrap_or(k.name), tag),
            (_, Some((k, None))) => Ok(atom(k.lib.unwrap_or(k.name))),
            _ => unreachable!(),
        },
        Type::Native(n, ts) if !ts.is_empty() => Ok(with(n, all(ts)?)),
        Type::Union(ms) => {
            let tagged = |tag: &str| {
                ms.iter().find_map(|m| match m {
                    Type::AtomLit(a) if a == tag => Some(Type::Void),
                    Type::Tuple(ts) => match ts.as_slice() {
                        [Type::AtomLit(a), t] if a == tag => Some(t.clone()),
                        _ => None,
                    },
                    _ => None,
                })
            };
            match (ms.len(), tagged("ok"), tagged("error"), ms.contains(&Type::AtomLit("none".into()))) {
                (2, Some(t), None, true) => one("Option", &t),
                (2, Some(t), Some(e), _) => Ok(with("Result", all(&[t, e])?)),
                _ => list("union", ms),
            }
        }
        t => Ok(atom(&t.to_string())),
    }
}
