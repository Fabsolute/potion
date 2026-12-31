//! `annotations<V, Where>(value)` and `annotations<V, Field, T>()`: the
//! annotations of a struct, read while compiling.
//!
//! The type checker makes each such call an `ExternCall` of [`of`] with the
//! value (or an `IsType` that holds `T`) and the tag of the annotations that
//! are wanted, and keeps a struct's own annotations as the function
//! `annotations@`. After the inline functions are expanded, this step
//! replaces each call by the list it gives, `[Annotated(value: ..., name:
//! ..., call: ...), ...]`, and removes the `annotations@` functions: nothing
//! about annotations is left for when the program runs.
//!
//! For that the value's struct has to be known here. It is when the value's
//! type says so, also through the parameter of an inline function
//! (`Router.of([Orders(db), Users()])`): the parameter stands for the list
//! written in the call, and a comprehension over it is written out, one
//! element after the other. Each element is still computed once, before the
//! function's body. Any other value is a compile error.

use std::cell::Cell;
use std::collections::HashMap;

use crate::ast::*;
use crate::codegen::ANNOTATIONS_MODULE;
use crate::error::{CompileError, Span};

/// The function that holds a struct's annotations until this step (see
/// `annotation_table` in the type checker).
pub const TABLE: &str = "annotations@";

/// What a variable is known to be.
#[derive(Clone)]
enum Known {
    /// Written in its place: a list of constants and of variables of this
    /// step's own, an `Annotated`.
    Value(Expr),
    /// The type of the value given for a parameter, which may say more than
    /// the parameter's own (`unknown`).
    Typed(Type),
}

type Env = HashMap<String, Known>;

/// An element of a comprehension that is written out, or a list of them.
enum Part {
    Item(Expr),
    All(Expr),
}

struct Reader {
    /// Each struct's annotations: tag, value, name, function, kind.
    tables: HashMap<String, Vec<Vec<Expr>>>,
    /// The functions of one `return`, for what an annotation gives.
    functions: HashMap<(String, String), (Vec<String>, Expr)>,
    fresh: Cell<usize>,
}

/// Puts the types a call gives an inline function's type parameters in the
/// `annotations<V, Field, T>()` of its copied body.
pub fn give_types(body: &mut [Stmt], given: &[(String, Type)]) {
    fn expr(e: &mut Expr, sub: &dyn Fn(&str) -> Option<Type>) {
        if of(e).is_some() {
            if let ExprKind::ExternCall(c) = &mut e.kind {
                if let ExprKind::IsType(_, t) = &mut c.args[0].kind {
                    *t = t.subst(sub).unwrap_or_else(|_| t.clone());
                }
            }
        }
        e.children_mut().into_iter().for_each(|c| expr(c, sub));
        e.blocks_mut().into_iter().for_each(|b| stmts(b, sub));
    }
    fn stmts(body: &mut [Stmt], sub: &dyn Fn(&str) -> Option<Type>) {
        for s in body {
            s.exprs_mut().into_iter().for_each(|e| expr(e, sub));
            s.blocks_mut().into_iter().for_each(|b| stmts(b, sub));
        }
    }
    stmts(body, &|v: &str| Some(given.iter().find(|(n, _)| n == v).map_or_else(|| Type::Var(v.into()), |(_, t)| t.clone())));
}

/// Reads the annotations in `modules` (after `inline::expand`). An error
/// comes with the index of its module.
pub fn run(mut modules: Vec<&mut Module>) -> Result<(), (usize, CompileError)> {
    let mut reader = Reader { tables: HashMap::new(), functions: HashMap::new(), fresh: Cell::new(0) };
    if modules.iter().any(|m| m.functions.iter().any(|f| reads_stmts(&f.body))) {
        for m in &modules {
            for f in &m.functions {
                let [Stmt::Return { value: Some(value), .. }] = f.body.as_slice() else { continue };
                if f.name == TABLE {
                    reader.tables.insert(m.name.clone(), rows(value, &m.name));
                } else {
                    reader.functions.insert((m.name.clone(), f.name.clone()), (f.params.iter().map(|p| p.name.clone()).collect(), value.clone()));
                }
            }
        }
    }
    for (i, m) in modules.iter_mut().enumerate() {
        m.functions.retain(|f| f.name != TABLE);
        reader.fresh.set(0);
        for f in m.functions.iter_mut().filter(|f| reads_stmts(&f.body)) {
            reader.stmts(&mut f.body, Env::new()).map_err(|e| (i, e))?;
        }
    }
    Ok(())
}

/// The entries of `module`'s `annotations@`, their calls made remote ones.
fn rows(list: &Expr, module: &str) -> Vec<Vec<Expr>> {
    let ExprKind::List(entries) = &list.kind else { return Vec::new() };
    entries
        .iter()
        .filter_map(|e| match &e.kind {
            ExprKind::Tuple(row) => Some(row.clone()),
            _ => None,
        })
        .map(|mut row| {
            if let ExprKind::Call(name, args) = &row[1].kind {
                row[1].kind = ExprKind::RemoteCall(module.to_string(), name.clone(), args.clone());
            }
            row
        })
        .collect()
}

/// `annotations<...>(value)` after type checking: the value and the tag.
fn of(e: &Expr) -> Option<(&Expr, &str)> {
    match &e.kind {
        ExprKind::ExternCall(c) if c.module == ANNOTATIONS_MODULE && c.function == "of" => match c.args.as_slice() {
            [value, Expr { kind: ExprKind::Str(tag), .. }] => Some((value, tag)),
            _ => None,
        },
        _ => None,
    }
}

/// Whether annotations are read in `e`.
fn reads(e: &Expr) -> bool {
    of(e).is_some() || e.children().into_iter().any(reads) || e.blocks().into_iter().any(reads_stmts)
}

fn reads_stmts(body: &[Stmt]) -> bool {
    body.iter().any(|s| s.exprs().into_iter().any(reads) || s.blocks().into_iter().any(reads_stmts))
}

/// Whether the list `name` is one that annotations are read from: given to
/// a function that does, or gone over by a comprehension that does.
fn feeds(name: &str, body: &[Stmt]) -> bool {
    let is = |e: &Expr| matches!(&e.kind, ExprKind::Var(n) if n == name);
    fn any(e: &Expr, name: &str, is: &dyn Fn(&Expr) -> bool) -> bool {
        (match &e.kind {
            ExprKind::Apply(f, args) => args.iter().any(is) && reads(f),
            ExprKind::For(f) => f.sources.iter().any(|s| is(&s.from)) && reads(e),
            _ => false,
        }) || e.children().into_iter().any(|c| any(c, name, is))
            || e.blocks().into_iter().any(|b| feeds(name, b))
    }
    body.iter().any(|s| s.exprs().into_iter().any(|e| any(e, name, &is)) || s.blocks().into_iter().any(|b| feeds(name, b)))
}

/// Whether variable `name` is used or assigned in `body` (one of the same
/// name counts too).
fn uses(name: &str, body: &[Stmt]) -> bool {
    fn any(e: &Expr, name: &str) -> bool {
        matches!(&e.kind, ExprKind::Var(n) | ExprKind::AsConst(n) if n == name) || e.children().into_iter().any(|c| any(c, name)) || e.blocks().into_iter().any(|b| uses(name, b))
    }
    assigns(name, body) || body.iter().any(|s| s.exprs().into_iter().any(|e| any(e, name)) || s.blocks().into_iter().any(|b| uses(name, b)))
}

fn assigns(name: &str, body: &[Stmt]) -> bool {
    body.iter().any(|s| {
        matches!(s, Stmt::Assign { name: n, .. } if n == name)
            || s.blocks().into_iter().any(|b| assigns(name, b))
            || s.exprs().into_iter().any(|e| assigned_in(name, e))
    })
}

fn assigned_in(name: &str, e: &Expr) -> bool {
    e.blocks().into_iter().any(|b| assigns(name, b)) || e.children().into_iter().any(|c| assigned_in(name, c))
}

fn typed(kind: ExprKind, span: Span, ty: Option<Type>) -> Expr {
    let mut e = Expr::new(kind, span);
    e.ty = ty;
    e
}

/// A value that can be written anywhere, any number of times.
fn constant(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Bool(_) | ExprKind::Atom(_) | ExprKind::Str(_) => true,
        ExprKind::Unary(_, x) | ExprKind::ToFloat(x) => constant(x),
        ExprKind::List(xs) | ExprKind::Tuple(xs) => xs.iter().all(constant),
        ExprKind::Map(es) => es.iter().all(|(k, v)| constant(k) && constant(v)),
        ExprKind::StructLit(_, fs) => fs.iter().all(|(_, x)| constant(x)),
        _ => false,
    }
}

/// Whether `e` can stand in place of a variable: nothing runs, and its
/// variables are this step's own (no other code can bind their names).
fn movable(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::Var(n) => n.contains('@'),
        ExprKind::Lambda(_) => true,
        ExprKind::StructLit(_, fs) => fs.iter().all(|(_, x)| movable(x)),
        ExprKind::List(xs) => xs.iter().all(movable),
        _ => constant(e),
    }
}

/// `((names) -> e)(values)`, the names bound to the values around `e`.
fn bound(names: Vec<(String, Expr)>, e: Expr) -> Expr {
    if names.is_empty() {
        return e;
    }
    let (span, ty) = (e.span, e.ty.clone());
    let (params, args): (Vec<_>, Vec<_>) = names.into_iter().map(|(n, v)| ((n, v.ty.clone(), v.span), v)).unzip();
    let lambda = Lambda { params, ret: ty.clone(), body: vec![Stmt::Return { value: Some(e), span }], expr_body: true };
    typed(ExprKind::Apply(Box::new(Expr::new(ExprKind::Lambda(Box::new(lambda)), span)), args), span, ty)
}

impl Reader {
    /// A name no program can write: `orders@1` for an `Orders`.
    fn name(&self, ty: Option<&Type>) -> String {
        let n = self.fresh.get() + 1;
        self.fresh.set(n);
        let base = match ty {
            Some(Type::Struct(s, _)) => s.rsplit('.').next().unwrap_or(s).to_lowercase(),
            _ => "value".into(),
        };
        format!("{base}@{n}")
    }

    fn stmts(&self, body: &mut Vec<Stmt>, mut env: Env) -> Result<(), CompileError> {
        let mut out = Vec::with_capacity(body.len());
        let mut rest = std::mem::take(body).into_iter();
        while let Some(mut s) = rest.next() {
            // `const list = [Orders(db), Users()];`, read below.
            if let Stmt::Let { name, value: Expr { kind: ExprKind::List(items), ty, span: at }, constant: true, span, .. } = &mut s {
                if feeds(name, rest.as_slice()) {
                    let mut vars = Vec::new();
                    for x in items.iter_mut() {
                        self.expr(x, &env)?;
                        if !constant(x) || matches!(x.kind, ExprKind::StructLit(..)) {
                            let own = self.name(x.ty.as_ref());
                            let var = typed(ExprKind::Var(own.clone()), x.span, x.ty.clone());
                            let value = std::mem::replace(x, var);
                            out.push(Stmt::Let { name: own, ty: None, value, constant: true, span: *span });
                        }
                        vars.push(x.clone());
                    }
                    env.insert(name.clone(), Known::Value(typed(ExprKind::List(vars), *at, ty.clone())));
                    out.push(s);
                    continue;
                }
            }
            for e in s.exprs_mut() {
                self.expr(e, &env)?;
            }
            let inner = match &s {
                Stmt::IfLet { pattern, .. } | Stmt::While { pattern: Some(pattern), .. } => without(&env, pattern),
                Stmt::While { init, .. } => init.iter().fold(env.clone(), |mut e, s| {
                    if let Stmt::Let { name, .. } = s {
                        e.remove(name);
                    }
                    e
                }),
                _ => env.clone(),
            };
            for b in s.blocks_mut() {
                self.stmts(b, inner.clone())?;
            }
            match &s {
                Stmt::Let { name, .. } => {
                    env.remove(name);
                }
                Stmt::LetPattern { pattern, .. } | Stmt::Assert { pattern: Some(pattern), .. } => env = without(&env, pattern),
                _ => {}
            }
            out.push(s);
        }
        // A list that every use of was written out.
        let mut i = 0;
        while i < out.len() {
            let gone = matches!(&out[i], Stmt::Let { name, .. } if matches!(env.get(name), Some(Known::Value(_))) && !uses(name, &out[i + 1..]));
            if gone {
                out.remove(i);
            } else {
                i += 1;
            }
        }
        *body = out;
        Ok(())
    }

    fn expr(&self, e: &mut Expr, env: &Env) -> Result<(), CompileError> {
        if env.is_empty() && !reads(e) {
            return Ok(());
        }
        let span = e.span;
        if let Some((value, tag)) = of(e) {
            let (mut value, tag) = (value.clone(), tag.to_string());
            self.expr(&mut value, env)?;
            *e = self.read(value, &tag, span, e.ty.clone())?;
            return Ok(());
        }
        match &mut e.kind {
            ExprKind::Var(n) => match env.get(n) {
                Some(Known::Value(v)) => *e = v.clone(),
                Some(Known::Typed(t)) => e.ty = Some(t.clone()),
                None => {}
            },
            ExprKind::Lambda(l) | ExprKind::SpawnBlock(_, l, _) => {
                let mut inner = env.clone();
                l.params.iter().for_each(|p| drop(inner.remove(&p.0)));
                self.stmts(&mut l.body, inner)?;
            }
            ExprKind::Apply(f, _) if matches!(f.kind, ExprKind::Lambda(_)) && reads(f) => self.apply(e, env)?,
            ExprKind::Match(value, arms) => {
                self.expr(value, env)?;
                for a in arms {
                    a.pattern.keys_mut().into_iter().try_for_each(|k| self.expr(k, env))?;
                    let inner = without(env, &a.pattern);
                    a.guard.iter_mut().try_for_each(|g| self.expr(g, &inner))?;
                    match &mut a.body {
                        ArmBody::Expr(x) => self.expr(x, &inner)?,
                        ArmBody::Block(b) => self.stmts(b, inner)?,
                    }
                }
            }
            ExprKind::For(_) => self.comprehension(e, env)?,
            _ => {
                for c in e.children_mut() {
                    self.expr(c, env)?;
                }
                for b in e.blocks_mut() {
                    self.stmts(b, env.clone())?;
                }
                // `r.value` of an `Annotated` written out.
                if let ExprKind::Field(target, name) = &e.kind {
                    if let ExprKind::StructLit(_, fields) = &target.kind {
                        if let Some((_, v)) = fields.iter().find(|(n, _)| n == name).filter(|_| movable(target)) {
                            *e = v.clone();
                        }
                    }
                }
            }
        }
        Ok(())
    }

    /// An inlined call of a function that reads annotations: its parameters
    /// are what the call gives.
    fn apply(&self, e: &mut Expr, env: &Env) -> Result<(), CompileError> {
        let ExprKind::Apply(f, args) = &mut e.kind else { unreachable!() };
        let ExprKind::Lambda(l) = &mut f.kind else { unreachable!() };
        let mut inner = env.clone();
        let (mut params, mut values) = (Vec::new(), Vec::new());
        for (p, mut a) in std::mem::take(&mut l.params).into_iter().zip(std::mem::take(args)) {
            self.expr(&mut a, env)?;
            inner.remove(&p.0);
            if assigns(&p.0, &l.body) {
                params.push(p);
                values.push(a);
                continue;
            }
            match a.kind {
                // Each element is computed once, before the body.
                ExprKind::List(items) => {
                    let mut known = Vec::new();
                    for x in items {
                        if movable(&x) && !matches!(x.kind, ExprKind::StructLit(..)) {
                            known.push(x);
                            continue;
                        }
                        let name = self.name(x.ty.as_ref());
                        known.push(typed(ExprKind::Var(name.clone()), x.span, x.ty.clone()));
                        params.push((name, x.ty.clone(), x.span));
                        values.push(x);
                    }
                    inner.insert(p.0, Known::Value(typed(ExprKind::List(known), a.span, a.ty)));
                }
                _ => {
                    if let Some(t) = &a.ty {
                        inner.insert(p.0.clone(), Known::Typed(t.clone()));
                    }
                    params.push(p);
                    values.push(a);
                }
            }
        }
        l.params = params;
        *args = values;
        f.ty = None;
        self.stmts(&mut l.body, inner)?;
        if args.is_empty() {
            if let [Stmt::Return { value: Some(v), .. }] = l.body.as_slice() {
                *e = v.clone();
            }
        }
        Ok(())
    }

    /// A comprehension that reads annotations is written out as far as its
    /// lists are known.
    fn comprehension(&self, e: &mut Expr, env: &Env) -> Result<(), CompileError> {
        let open = reads(e);
        let ExprKind::For(f) = &mut e.kind else { unreachable!() };
        if !open || !matches!(f.body, ForBody::List(_)) {
            return self.sources(f, env);
        }
        // `[r in annotations<...>(make()) -> ...]`: the value once, before.
        let mut before = Vec::new();
        if let ExprKind::ExternCall(c) = &mut f.sources[0].from.kind {
            if c.module == ANNOTATIONS_MODULE && !matches!(c.args[0].kind, ExprKind::IsType(..)) {
                self.expr(&mut c.args[0], env)?;
                if !movable(&c.args[0]) || matches!(c.args[0].kind, ExprKind::StructLit(..)) {
                    let name = self.name(c.args[0].ty.as_ref());
                    let var = typed(ExprKind::Var(name.clone()), c.args[0].span, c.args[0].ty.clone());
                    before.push((name, std::mem::replace(&mut c.args[0], var)));
                }
            }
        }
        let mut parts = Vec::new();
        self.write_out(f, 0, env, e.span, e.ty.as_ref(), &mut parts)?;
        let ty = e.ty.clone();
        let list = Stmt::Return { value: Some(joined(parts, e.span, ty)), span: e.span };
        before.retain(|(n, v)| !constant(v) || uses(n, std::slice::from_ref(&list)));
        let Stmt::Return { value: Some(list), .. } = list else { unreachable!() };
        *e = bound(before, list);
        Ok(())
    }

    /// Source `i` and the ones after it, with `env` for the ones before.
    fn write_out(&self, f: &For, i: usize, env: &Env, span: Span, ty: Option<&Type>, out: &mut Vec<Part>) -> Result<(), CompileError> {
        let ForBody::List(value) = &f.body else { unreachable!() };
        let list = |items| typed(ExprKind::List(items), span, ty.cloned());
        let Some(s) = f.sources.get(i) else {
            let mut value = value.clone();
            self.expr(&mut value, env)?;
            out.push(match &f.filter {
                None => Part::Item(value),
                Some(c) => {
                    let mut c = c.clone();
                    self.expr(&mut c, env)?;
                    // `if r.value.method == "GET"` of a written value.
                    match decided(&c) {
                        Some(true) => {
                            out.push(Part::Item(value));
                            return Ok(());
                        }
                        Some(false) => return Ok(()),
                        None => {}
                    }
                    Part::All(typed(ExprKind::Cond(Box::new(c), Box::new(list(vec![value])), Box::new(list(vec![]))), span, ty.cloned()))
                }
            });
            return Ok(());
        };
        if let (Pattern::Name(name, _), None) = (&s.pattern, &s.to) {
            let mut from = s.from.clone();
            self.expr(&mut from, env)?;
            if let ExprKind::List(items) = from.kind {
                for x in items {
                    let mut inner = env.clone();
                    if movable(&x) {
                        inner.insert(name.clone(), Known::Value(x));
                        self.write_out(f, i + 1, &inner, span, ty, out)?;
                        continue;
                    }
                    // Computed once: under a name around its part.
                    let own = self.name(None);
                    inner.insert(name.clone(), Known::Value(typed(ExprKind::Var(own.clone()), x.span, x.ty.clone())));
                    let mut parts = Vec::new();
                    self.write_out(f, i + 1, &inner, span, ty, &mut parts)?;
                    out.push(match parts.pop() {
                        Some(Part::Item(v)) if parts.is_empty() => Part::Item(bound(vec![(own, x)], v)),
                        last => {
                            parts.extend(last);
                            Part::All(bound(vec![(own, x)], joined(parts, span, ty.cloned())))
                        }
                    });
                }
                return Ok(());
            }
        }
        let mut left = For { label: None, binding: f.binding, sources: f.sources[i..].to_vec(), filter: f.filter.clone(), body: f.body.clone() };
        self.sources(&mut left, env)?;
        out.push(Part::All(typed(ExprKind::For(Box::new(left)), span, ty.cloned())));
        Ok(())
    }

    /// A loop that runs when the program does; each name from a list of one
    /// struct's values is one.
    fn sources(&self, f: &mut For, env: &Env) -> Result<(), CompileError> {
        let mut inner = env.clone();
        for s in &mut f.sources {
            self.expr(&mut s.from, &inner)?;
            s.to.iter_mut().try_for_each(|t| self.expr(t, &inner))?;
            s.pattern.keys_mut().into_iter().try_for_each(|k| self.expr(k, &inner))?;
            inner = without(&inner, &s.pattern);
            if let (Pattern::Name(n, _), Some(Type::List(t))) = (&s.pattern, &s.from.ty) {
                inner.insert(n.clone(), Known::Typed((**t).clone()));
            }
        }
        f.filter.iter_mut().try_for_each(|c| self.expr(c, &inner))?;
        match &mut f.body {
            ForBody::List(v) => self.expr(v, &inner),
            ForBody::Map(k, v) => self.expr(k, &inner).and_then(|_| self.expr(v, &inner)),
            ForBody::Each(b) => self.stmts(b, inner),
        }
    }

    /// The list `annotations<...>(value)` gives.
    fn read(&self, value: Expr, tag: &str, span: Span, ty: Option<Type>) -> Result<Expr, CompileError> {
        let by_type = matches!(value.kind, ExprKind::IsType(..));
        let known = if let ExprKind::IsType(_, t) = &value.kind { Some(t.clone()) } else { value.ty.clone() };
        let Some(Type::Struct(name, _)) = &known else {
            let shown = known.map_or("unknown".into(), |t| t.to_string());
            return Err(CompileError::new(
                if by_type {
                    format!("annotations are read while compiling, and `{shown}` is not a struct known here: in a function `f<T>()`, which is `inline`, `T` comes from the call, as in `f<User>()`")
                } else {
                    format!("annotations are read while compiling, and the struct of this value is not known here (it is `{shown}`): give the struct's value itself or a list written with them, as in `[Orders(db), Users()]`, to a function that is `inline`")
                },
                span,
            ));
        };
        let element = match &ty {
            Some(Type::List(t)) => Some((**t).clone()),
            _ => None,
        };
        let rows: Vec<&Vec<Expr>> = self.tables.get(name).into_iter().flatten().filter(|r| matches!(&r[0].kind, ExprKind::Str(t) if t == tag)).collect();
        let used = !by_type && rows.iter().any(|r| matches!(r[4].kind, ExprKind::Tuple(_)));
        // The value once, before the functions that call its functions.
        let (me, before) = if !used || matches!(value.kind, ExprKind::Var(_)) {
            let drops = !by_type && !constant(&value) && !movable(&value) && !matches!(value.kind, ExprKind::Var(_));
            let before = if drops { vec![(self.name(known.as_ref()), value.clone())] } else { vec![] };
            (value, before)
        } else {
            let own = self.name(known.as_ref());
            (typed(ExprKind::Var(own.clone()), value.span, known.clone()), vec![(own, value)])
        };
        let items = rows.into_iter().map(|r| self.annotated(name, &me, r, span, element.clone())).collect::<Result<Vec<_>, _>>()?;
        Ok(bound(before, typed(ExprKind::List(items), span, ty)))
    }

    /// `Annotated(value: Route("GET", "/orders"), name: "all", call: ...)`.
    fn annotated(&self, st: &str, me: &Expr, row: &[Expr], span: Span, ty: Option<Type>) -> Result<Expr, CompileError> {
        let call = match &row[4].kind {
            ExprKind::Tuple(kind) => caller(st, me, &row[3], kind, span),
            // (On a field there is nothing to call.)
            _ => typed(ExprKind::Atom("undefined".into()), span, Some(Type::Void)),
        };
        let fields = vec![("value".into(), self.given(&row[1])?), ("name".into(), row[2].clone()), ("call".into(), call)];
        Ok(typed(ExprKind::StructLit(crate::builtin::ANNOTATED.into(), fields), span, ty))
    }

    /// What an annotation gives: `Route("GET", "/orders")` for
    /// `Http.get("/orders")` when that is all the function does, else the
    /// call.
    fn given(&self, call: &Expr) -> Result<Expr, CompileError> {
        let ExprKind::RemoteCall(m, f, args) = &call.kind else { return Ok(call.clone()) };
        let Some((params, value)) = self.functions.get(&(m.clone(), f.clone())).filter(|(ps, _)| ps.len() == args.len() && args.iter().all(constant)) else {
            return Ok(call.clone());
        };
        let env: Env = params.iter().cloned().zip(args.iter().cloned().map(Known::Value)).collect();
        let mut value = value.clone();
        self.expr(&mut value, &env)?;
        Ok(if constant(&value) { value } else { call.clone() })
    }
}

/// What a comparison of two written values gives (`"GET" == "POST"`).
fn decided(c: &Expr) -> Option<bool> {
    let ExprKind::Binary(op @ (BinOp::Eq | BinOp::Ne), a, b) = &c.kind else { return None };
    let same = match (&a.kind, &b.kind) {
        (ExprKind::Int(a), ExprKind::Int(b)) if a.bytes().chain(b.bytes()).all(|c| c.is_ascii_digit()) && !(a.len() > 1 && a.starts_with('0')) && !(b.len() > 1 && b.starts_with('0')) => a == b,
        (ExprKind::Str(a), ExprKind::Str(b)) | (ExprKind::Atom(a), ExprKind::Atom(b)) => a == b,
        (ExprKind::Bool(a), ExprKind::Bool(b)) => a == b,
        _ => return None,
    };
    Some(same == (*op == BinOp::Eq))
}

/// The variables of `env` that `p` does not bind anew.
fn without(env: &Env, p: &Pattern) -> Env {
    let mut out = env.clone();
    p.names().iter().for_each(|(n, _)| drop(out.remove(*n)));
    out
}

/// `[a, b, ...c, d]` of the parts.
fn joined(parts: Vec<Part>, span: Span, ty: Option<Type>) -> Expr {
    let list = |kind| typed(kind, span, ty.clone());
    let mut items = Vec::new();
    let mut tail: Option<Expr> = None;
    let close = |items: &mut Vec<Expr>, tail: Option<Expr>| {
        let mut front = std::mem::take(items);
        front.reverse();
        match tail {
            None => list(ExprKind::List(front)),
            Some(t) if front.is_empty() => t,
            Some(t) => list(ExprKind::ListCons(front, Box::new(t))),
        }
    };
    for p in parts.into_iter().rev() {
        match p {
            Part::Item(x) => items.push(x),
            Part::All(xs) => {
                let after = if items.is_empty() && tail.is_none() { None } else { Some(close(&mut items, tail.take())) };
                tail = Some(match after {
                    None => xs,
                    Some(after) => list(ExprKind::ListConcat(Box::new(xs), Box::new(after))),
                });
            }
        }
    }
    close(&mut items, tail)
}

/// The `call` of a function's annotation. `f` of struct `st`, called on `me`:
/// with a `...` in what the annotation goes on,
/// `(params, a) -> match (<params["id"]>) { (id, "") -> (#ok, f(me, id, a)), _ -> #none }`,
/// else `(a) -> f(me, a)`. `kind` is the entry's `(#function, before,
/// holes, after, rest)`.
fn caller(st: &str, me: &Expr, f: &Expr, kind: &[Expr], span: Span) -> Expr {
    let count = |e: &Expr| if let ExprKind::Int(n) = &e.kind { n.parse::<usize>().unwrap_or(0) } else { 0 };
    let (ExprKind::Atom(f), ExprKind::List(holes)) = (&f.kind, &kind[2].kind) else { unreachable!("an entry of `annotations@`") };
    let (before, after, rest) = (count(&kind[1]), count(&kind[3]), matches!(kind[4].kind, ExprKind::Bool(true)));
    let var = |n: &str| typed(ExprKind::Var(n.into()), span, Some(Type::unknown()));
    let atom = |a: &str| Expr::new(ExprKind::Atom(a.into()), span);
    let mut args = vec![me.clone()];
    // (Not the name of `me`, nor one of the others.)
    let mut taken: Vec<String> = if let ExprKind::Var(n) = &me.kind { vec![n.clone()] } else { vec![] };
    let mut own = |name: &str| {
        let mut n = name.to_string();
        while taken.contains(&n) {
            n.push('_');
        }
        taken.push(n.clone());
        n
    };
    let mut params: Vec<String> = (0..before).map(|_| own("arg")).collect();
    args.extend(params.iter().map(|p| var(p)));
    let mut found = Vec::new();
    let texts = own("params");
    if rest {
        params.push(texts.clone());
        for h in holes {
            let ExprKind::Tuple(h) = &h.kind else { unreachable!("a parameter's name and type") };
            let (ExprKind::Str(name), ExprKind::Atom(t)) = (&h[0].kind, &h[1].kind) else { unreachable!("a parameter's name and type") };
            let value = own(name);
            args.push(var(&value));
            found.push((name.clone(), value, t == "int"));
        }
        for _ in 0..after {
            let p = own("arg");
            args.push(var(&p));
            params.push(p);
        }
    }
    let call = Expr::new(ExprKind::RemoteCall(st.into(), f.clone(), args), span);
    let mut body = if rest { Expr::new(ExprKind::Tuple(vec![atom("ok"), call]), span) } else { call };
    for (name, value, int) in found.into_iter().rev() {
        let key = Expr::new(ExprKind::Str(name), span);
        let empty = Expr::new(ExprKind::Str(String::new()), span);
        let erlang = |module: &str, function: &str, args| {
            typed(ExprKind::ExternCall(ExternCall { module: module.into(), function: function.into(), args, check: false, rust: None, quiet: None }), span, Some(Type::unknown()))
        };
        let arm = |pattern, body| MatchArm { pattern, assignable: false, guard: None, body: ArmBody::Expr(body), span };
        let value = Pattern::Name(value, span);
        // `string:to_integer/1` gives the number at the start and the text
        // after it: `{12, <<>>}`. No text (the parameter is missing) is no
        // number.
        let (get, parts) = if int {
            let text = erlang("maps", "get", vec![key, var(&texts), empty.clone()]);
            (erlang("string", "to_integer", vec![text]), vec![value, Pattern::Literal(empty)])
        } else {
            (erlang("maps", "find", vec![key, var(&texts)]), vec![Pattern::Literal(atom("ok")), value])
        };
        body = Expr::new(ExprKind::Match(Box::new(get), vec![arm(Pattern::Tuple(parts, span), body), arm(Pattern::Skip, atom("none"))]), span);
    }
    let params = params.into_iter().map(|p| (p, Some(Type::unknown()), span)).collect();
    Expr::new(ExprKind::Lambda(Box::new(Lambda { params, ret: None, body: vec![Stmt::Return { value: Some(body), span }], expr_body: true })), span)
}
