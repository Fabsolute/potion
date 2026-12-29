//! `const READ = 0b100;` in the body of a module, struct or server: a value
//! computed when compiling and copied to where it is used.
//!
//! [`expand`] runs with `resolve::qualified_types`, once names and types
//! are full and `pattern`s are their shapes. It computes the module's
//! constants, and replaces every use of a constant (its own, `READ`, or
//! another module's exported one, `Files.READ`) by its value, as a literal:
//! in code, in patterns, in the defaults of parameters and fields, and in
//! the arguments of annotations. The type checker and the code generators
//! only see literals. A constant with a type is [`ExprKind::Typed`] where
//! it is used; one without acts as if its value were written there.
//!
//! The value is computed as the program would compute it: integers without
//! a limit (an `int64` in its range), `/` of integers rounds toward zero,
//! floats as the BEAM's.
//!
//! Every constant is checked once, at its declaration, by the type checker
//! (used or not); an exported one is also a function of no parameters on
//! the BEAM, for Erlang and Elixir ([`accessors`]).
//!
//! The same code computes a `pure` function whose body is one expression, for
//! what annotations tell while compiling ([`Folder::annotations`]): the key a
//! `Json.Key` holds, and what a function marked `@validates` says.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use num_bigint::BigInt;
use num_traits::{FromPrimitive, Signed, ToPrimitive, Zero};

use crate::arity;
use crate::ast::*;
use crate::error::{CompileError, Span};
use crate::parser::const_name;
use crate::resolve::{candidates_in, upper};

/// A module by its full name (see `resolve::qualified_types`).
type Loader<'a> = &'a dyn Fn(&str) -> Option<Rc<Module>>;

type Result<T> = std::result::Result<T, CompileError>;

/// A computed constant.
#[derive(Debug, Clone)]
enum Value {
    /// With its type if a constant with a type gave one (a literal is an
    /// `int` or an `int64`, as its place asks).
    Int(BigInt, Option<Type>),
    Float(f64),
    Bool(bool),
    Atom(String),
    Str(String),
    Regex(String, String),
    /// A file's bytes (`@embed`).
    Bytes(Raw),
    List(Vec<Value>),
    Tuple(Vec<Value>),
    Map(Vec<(Value, Value)>),
    /// `Point(1, y: 2)`: the struct's name and its arguments as written.
    Struct(String, Vec<(Option<String>, Value)>),
    /// The value of a constant with a type of its own.
    Typed(Box<Value>, Type),
}

impl Value {
    /// The value without its declared type.
    fn bare(&self) -> &Value {
        match self {
            Value::Typed(v, _) => v.bare(),
            v => v,
        }
    }

    fn kind(&self) -> String {
        match self.bare() {
            Value::Int(_, Some(t)) => a_type(t),
            Value::Int(..) => "an `int`".into(),
            Value::Float(_) => "a `float`".into(),
            Value::Bool(_) => "a `bool`".into(),
            Value::Atom(a) => format!("the atom `{}`", Type::AtomLit(a.clone())),
            Value::Str(_) => "a `string`".into(),
            Value::Regex(..) => "a `regex`".into(),
            Value::Bytes(_) => "`bytes`".into(),
            Value::List(_) => "a list".into(),
            Value::Tuple(_) => "a tuple".into(),
            Value::Map(_) => "a map".into(),
            Value::Struct(n, _) => format!("a `{n}`"),
            Value::Typed(..) => unreachable!("bare"),
        }
    }

    /// The value as an expression at `span`.
    fn expr(&self, span: Span) -> Expr {
        let at = |k| Expr::new(k, span);
        let negative = |e: Expr| at(ExprKind::Unary(UnOp::Neg, Box::new(e)));
        match self {
            Value::Int(n, ty) => {
                let digits = at(ExprKind::Int(n.magnitude().to_string()));
                let e = if n.is_negative() { negative(digits) } else { digits };
                match ty {
                    Some(t @ Type::Int64) => at(ExprKind::Typed(Box::new(e), t.clone())),
                    _ => e,
                }
            }
            Value::Float(x) => {
                let digits = at(ExprKind::Float(float_text(x.abs())));
                if x.is_sign_negative() { negative(digits) } else { digits }
            }
            Value::Bool(b) => at(ExprKind::Bool(*b)),
            Value::Atom(a) => at(ExprKind::Atom(a.clone())),
            Value::Str(s) => at(ExprKind::Str(s.clone())),
            Value::Regex(p, f) => at(ExprKind::Regex(p.clone(), f.clone())),
            Value::Bytes(b) => at(ExprKind::Bytes(vec![Segment { kind: SegKind::Raw(b.clone()), value: at(ExprKind::Str(String::new())), span }])),
            Value::List(vs) => at(ExprKind::List(vs.iter().map(|v| v.expr(span)).collect())),
            Value::Tuple(vs) => at(ExprKind::Tuple(vs.iter().map(|v| v.expr(span)).collect())),
            Value::Map(vs) => at(ExprKind::Map(vs.iter().map(|(k, v)| (k.expr(span), v.expr(span))).collect())),
            Value::Struct(n, args) => at(ExprKind::Call(
                n.clone(),
                args.iter()
                    .map(|(name, v)| match name {
                        Some(name) => at(ExprKind::NamedArg(name.clone(), Box::new(v.expr(span)))),
                        None => v.expr(span),
                    })
                    .collect(),
            )),
            Value::Typed(v, t) => at(ExprKind::Typed(Box::new(v.expr(span)), t.clone())),
        }
    }

    /// The value as a pattern at `span`; the error names what cannot be one.
    fn pattern(&self, span: Span) -> std::result::Result<Pattern, &'static str> {
        let all = |vs: &[Value]| vs.iter().map(|v| v.pattern(span)).collect::<std::result::Result<Vec<_>, _>>();
        Ok(match self {
            Value::Tuple(vs) => Pattern::Tuple(all(vs)?, span),
            Value::List(vs) => Pattern::List(all(vs)?, None, span),
            Value::Map(_) => return Err("a map"),
            Value::Struct(..) => return Err("a struct"),
            Value::Regex(..) => return Err("a regex"),
            Value::Bytes(b) => {
                let none = Pattern::Literal(Expr::new(ExprKind::Str(String::new()), span));
                Pattern::Bytes(vec![Segment { kind: SegKind::Raw(b.clone()), value: none, span }], span)
            }
            Value::Typed(v, _) => v.pattern(span)?,
            // (Without the type: the pattern's place decides it.)
            Value::Int(n, _) => Pattern::Literal(Value::Int(n.clone(), None).expr(span)),
            v => Pattern::Literal(v.expr(span)),
        })
    }

    /// Whether `==` holds, or `None` for two values of types that are not
    /// compared.
    fn same(&self, other: &Value) -> Option<bool> {
        let all = |xs: &[Value], ys: &[Value]| -> Option<bool> {
            let mut same = xs.len() == ys.len();
            for (x, y) in xs.iter().zip(ys) {
                same &= x.same(y)?;
            }
            Some(same)
        };
        Some(match (self.bare(), other.bare()) {
            (Value::Int(a, _), Value::Int(b, _)) => a == b,
            (Value::Int(a, _), Value::Float(b)) | (Value::Float(b), Value::Int(a, _)) => to_float(a)? == *b,
            (Value::Float(a), Value::Float(b)) => a == b,
            (Value::Bool(a), Value::Bool(b)) => a == b,
            (Value::Atom(a), Value::Atom(b)) => a == b,
            (Value::Str(a), Value::Str(b)) => a == b,
            (Value::Bytes(a), Value::Bytes(b)) => a == b,
            (Value::List(a), Value::List(b)) => all(a, b)?,
            (Value::Tuple(a), Value::Tuple(b)) if a.len() == b.len() => all(a, b)?,
            (Value::Map(a), Value::Map(b)) => {
                let mut same = a.len() == b.len();
                for (k, v) in a {
                    match b.iter().find(|(l, _)| l.same(k) == Some(true)) {
                        Some((_, w)) => same &= v.same(w)?,
                        None => same = false,
                    }
                }
                same
            }
            _ => return None,
        })
    }
}

/// `` an `int` ``, `` a `string` ``.
fn a_type(t: &Type) -> String {
    let t = t.to_string();
    format!("{} `{t}`", if t.starts_with(['a', 'e', 'i', 'o']) { "an" } else { "a" })
}

/// The nearest float (`None` when it is too large for one).
fn to_float(n: &BigInt) -> Option<f64> {
    n.to_string().parse::<f64>().ok().filter(|x| x.is_finite())
}

/// A float's text as Erlang's `float_to_binary(X, [short])` writes it: what
/// `"${x}"` gives, and valid Erlang source.
fn float_text(x: f64) -> String {
    if x == 0.0 {
        return if x.is_sign_negative() { "-0.0" } else { "0.0" }.to_string();
    }
    let sci = format!("{:e}", x.abs());
    let (m, e) = sci.split_once('e').unwrap_or((&sci, "0"));
    let e: i64 = e.parse().unwrap_or(0);
    let mut ds: String = m.chars().filter(|c| *c != '.').collect();
    // Exactly between two shortest texts, the BEAM takes the even one (as
    // `erl_float_slow` of `crate::rustgen` does, with a longer comment).
    let digits_at = |prec: usize| {
        let t = format!("{:.*e}", prec, x.abs());
        let (m, e) = t.split_once('e').unwrap_or((&t, "0"));
        (m.chars().filter(|c| *c != '.').collect::<String>(), e.parse::<i64>().unwrap_or(0))
    };
    let len = ds.len();
    let (exact, pe) = digits_at(800);
    if pe == e && exact.as_bytes()[len] == b'5' && exact.as_bytes()[len + 1..].iter().all(|c| *c == b'0') {
        let lower = &exact[..len];
        let back = |d: &str| format!("{}.{}e{e}", &d[..1], &d[1..]).parse::<f64>().ok() == Some(x.abs());
        let even = |d: &str| (d.as_bytes()[d.len() - 1] - b'0') % 2 == 0;
        let upper = lower.parse::<u128>().map(|n| (n + 1).to_string()).ok().filter(|u| u.len() == len);
        if even(lower) && back(lower) {
            ds = lower.to_string();
        } else if let Some(u) = upper.filter(|u| even(u) && back(u)) {
            ds = u;
        }
        ds = ds.trim_end_matches('0').to_string();
        if ds.is_empty() {
            ds = "0".to_string();
        }
    }
    let n = ds.len() as i64;
    let point = e + 1;
    let sci = format!("{}.{}e{e}", &ds[..1], if n > 1 { &ds[1..] } else { "0" });
    let dec = if point <= 0 {
        format!("0.{}{ds}", "0".repeat((-point) as usize))
    } else if point >= n {
        format!("{ds}{}.0", "0".repeat((point - n) as usize))
    } else {
        format!("{}.{}", &ds[..point as usize], &ds[point as usize..])
    };
    let text = if dec.len() <= sci.len() && x.abs() < 9007199254740992.0 { dec } else { sci };
    if x < 0.0 { format!("-{text}") } else { text }
}

/// `v` as a value of type `t` (an integer for a `float` converted), or why
/// it is none. What only the type checker can tell passes.
fn fit(v: Value, t: &Type) -> std::result::Result<Value, String> {
    let bad = |v: &Value| Err(format!("is {}, not {}", v.kind(), a_type(t)));
    let v = match v {
        Value::Typed(inner, _) => return fit(*inner, t),
        v => v,
    };
    Ok(match (t, v) {
        (Type::Float, Value::Int(n, _)) => match to_float(&n) {
            Some(x) => Value::Float(x),
            None => return Err("is too large for a `float`".into()),
        },
        (Type::Int, Value::Int(n, _)) => Value::Int(n, Some(Type::Int)),
        (Type::Int64, Value::Int(n, _)) => match n.to_i64() {
            Some(_) => Value::Int(n, Some(Type::Int64)),
            None => return Err("does not fit in an `int64`".into()),
        },
        (Type::List(e), Value::List(vs)) => Value::List(vs.into_iter().map(|v| fit(v, e)).collect::<std::result::Result<_, _>>()?),
        (Type::Tuple(ts), Value::Tuple(vs)) => {
            if ts.len() != vs.len() {
                return Err(format!("is a tuple of {}, not {}", vs.len(), a_type(t)));
            }
            Value::Tuple(vs.into_iter().zip(ts).map(|(v, t)| fit(v, t)).collect::<std::result::Result<_, _>>()?)
        }
        (Type::Map(k, e), Value::Map(vs)) => {
            Value::Map(vs.into_iter().map(|(a, b)| Ok((fit(a, k)?, fit(b, e)?))).collect::<std::result::Result<_, String>>()?)
        }
        // (An integer for `int | float` stays one.)
        (Type::Union(ms), v) => match ms.iter().filter(|m| is(&v, m)).chain(ms).find_map(|m| fit(v.clone(), m).ok()) {
            Some(v) => v,
            None => return bad(&v),
        },
        (Type::Rec(..), v) => match t.unfold_known() {
            Some(u) if !matches!(u, Type::Rec(..)) => fit(v, &u).map_err(|_| "is not a value of its type".to_string())?,
            _ => v,
        },
        (Type::AtomLit(a), v @ Value::Atom(_)) => match &v {
            Value::Atom(b) if a == b => v,
            _ => return bad(&v),
        },
        (Type::Float, v @ Value::Float(_)) | (Type::Bool, v @ Value::Bool(_)) | (Type::Atom, v @ Value::Atom(_)) | (Type::String, v @ Value::Str(_)) | (Type::Bytes, v @ Value::Bytes(_)) => v,
        (
            Type::Float | Type::Int | Type::Int64 | Type::Bool | Type::Atom | Type::AtomLit(_) | Type::String | Type::Bytes | Type::List(_) | Type::Tuple(_) | Type::Map(..),
            v,
        ) => return bad(&v),
        (_, v) => v,
    })
}

/// Whether `v` is a value of type `t` as it is.
fn is(v: &Value, t: &Type) -> bool {
    match (t, v.bare()) {
        (Type::Union(ts), _) => ts.iter().any(|t| is(v, t)),
        (Type::Int | Type::Int64, Value::Int(..)) | (Type::Float, Value::Float(_)) | (Type::Bool, Value::Bool(_)) | (Type::Atom, Value::Atom(_)) | (Type::String, Value::Str(_)) | (Type::Bytes, Value::Bytes(_)) => true,
        (Type::AtomLit(a), Value::Atom(b)) => a == b,
        (Type::List(t), Value::List(vs)) => vs.iter().all(|v| is(v, t)),
        (Type::Tuple(ts), Value::Tuple(vs)) => ts.len() == vs.len() && vs.iter().zip(ts).all(|(v, t)| is(v, t)),
        (Type::Struct(n, _), Value::Struct(m, _)) => n == m,
        _ => false,
    }
}

/// Whether `t` is `Json.Key`, what an annotation gives that names a field's
/// JSON key.
pub fn is_key(t: &Type) -> bool {
    matches!(t, Type::Struct(n, _) if n == crate::builtin::JSON_KEY)
}

/// Said of a pattern that [`Folder::matches`] does not know.
const UNKNOWN_PATTERN: &str = "this pattern is not one that is computed when compiling";

/// Why an expression has no value here.
struct Fail {
    error: CompileError,
    /// The expression is one a constant can have, and computing it fails
    /// (`1 / 0`); otherwise it is not a constant's.
    computing: bool,
}

type Eval<T> = std::result::Result<T, Fail>;

fn not_constant<T>(message: impl Into<String>, span: Span) -> Eval<T> {
    Err(Fail { error: CompileError::new(message, span), computing: false })
}

fn failed<T>(message: impl Into<String>, span: Span) -> Eval<T> {
    Err(Fail { error: CompileError::new(message, span), computing: true })
}

struct Folder<'a> {
    me: Rc<Module>,
    loader: Loader<'a>,
    /// Other modules that have constants, their constants ready to compute
    /// (`None`: no such module).
    homes: RefCell<HashMap<String, Option<Rc<Module>>>>,
    done: RefCell<HashMap<(String, String), Value>>,
    /// The constants being computed (module, name), to find cycles.
    stack: RefCell<Vec<(String, String)>>,
    /// The module's own constants its code uses, and those each of its
    /// constants uses.
    used: RefCell<HashSet<String>>,
    uses: RefCell<HashMap<String, HashSet<String>>>,
    /// The names in capitals the function being walked declares.
    locals: RefCell<Vec<String>>,
    /// The variables of the functions being computed, the innermost last;
    /// `None` for a constant's value, which has none and calls none.
    vars: RefCell<Vec<Option<HashMap<String, Value>>>>,
    /// How many more calls the function being computed may make.
    calls: Cell<usize>,
    /// The last computation was given up: it made too many.
    many: Cell<bool>,
}

/// The most calls one computation makes, and the most inside each other: a
/// function that never ends is an error.
const MOST_CALLS: usize = 10_000;
const DEEPEST_CALL: usize = 100;

/// Computes the module's constants and replaces every use of a constant in
/// it by the constant's value.
pub fn expand(module: &mut Module, loader: Loader) -> Result<()> {
    check_names(module)?;
    let folder = Folder {
        me: Rc::new(module.clone()),
        loader,
        homes: Default::default(),
        done: Default::default(),
        stack: Default::default(),
        used: Default::default(),
        uses: Default::default(),
        locals: Default::default(),
        vars: Default::default(),
        calls: Cell::new(0),
        many: Cell::new(false),
    };
    for c in module.consts.iter_mut() {
        let v = folder.constant(&folder.me, &c.name).map_err(|f| f.error)?;
        c.value = v.expr(c.value.span);
    }
    for f in module.functions.iter_mut().chain(module.natives.iter_mut()) {
        folder.function(f)?;
    }
    for f in module.externs.iter_mut().flat_map(|e| e.functions.iter_mut()) {
        if let Some(body) = &mut f.body {
            *folder.locals.borrow_mut() = capitals(body);
            folder.stmts(body)?;
        }
    }
    folder.locals.borrow_mut().clear();
    for d in module.fields.iter_mut().flatten().filter_map(|f| f.default.as_mut()) {
        folder.default(d)?;
    }
    // `${id}` in an annotation's argument: the function's parameter `id`.
    for a in module.annotations.iter_mut() {
        let AnnotationTarget::Function(name) = &a.target else { continue };
        // (`@validates(min, max)` names annotations.)
        if validates(&folder.me, a) {
            continue;
        }
        let Some(f) = module.functions.iter().chain(&module.natives).find(|f| f.name == *name) else { continue };
        let named = Named { function: arity::plain(name), params: f.params.iter().map(|p| p.shown()).collect() };
        for x in a.args.iter_mut() {
            folder.parameters(x, &named)?;
        }
    }
    let me = folder.me.clone();
    for x in module.annotations.iter_mut().filter(|a| !validates(&me, a)).flat_map(|a| a.args.iter_mut()) {
        folder.default(match &mut x.kind {
            ExprKind::NamedArg(_, v) => v,
            _ => x,
        })?;
    }
    folder.annotations(&mut module.annotations);
    // Used: by code, or by a constant that is exported or used.
    let uses = folder.uses.borrow();
    let mut stack: Vec<String> = folder.used.borrow().iter().cloned().collect();
    stack.extend(module.consts.iter().filter(|c| c.export).map(|c| c.name.clone()));
    let mut used: HashSet<String> = HashSet::new();
    while let Some(n) = stack.pop() {
        if used.insert(n.clone()) {
            stack.extend(uses.get(&n).into_iter().flatten().cloned());
        }
    }
    for c in module.consts.iter_mut() {
        c.used = used.contains(&c.name);
    }
    Ok(())
}

/// Whether `a`, written in `module`, is Core's `@validates(...)`.
pub fn validates(module: &Module, a: &Annotation) -> bool {
    a.name == "Core.validates" || (a.name == "validates" && !module.uses.iter().any(|u| u.function.as_ref().is_some_and(|(_, n)| *n == a.name)))
}

/// Whether `f`, of `home`, is lib's `String.split`: the one function that is
/// computed here without its body, as what checks a path needs it.
fn is_split(home: &Module, f: &Function) -> bool {
    home.lib && crate::own::shown(&home.name) == "String" && arity::plain(&f.name) == "split"
}

/// The value of a function whose body is one expression.
fn only_value(f: &Function) -> Option<&Expr> {
    match f.body.as_slice() {
        [Stmt::Return { value: Some(v), .. }] => Some(v),
        _ => None,
    }
}

/// Two constants, or a constant and another item of the module, with one name.
fn check_names(module: &Module) -> Result<()> {
    for (i, c) in module.consts.iter().enumerate() {
        if module.consts[..i].iter().any(|p| p.name == c.name) {
            return Err(CompileError::new(format!("constant `{}` is declared twice", c.name), c.span));
        }
        let other = if module.functions.iter().chain(&module.natives).any(|f| arity::plain(&f.name) == c.name) {
            "a function"
        } else if module.patterns.iter().any(|p| p.name == c.name) {
            "a pattern"
        } else if module.private_structs.contains(&c.name) {
            "a struct"
        } else {
            continue;
        };
        return Err(CompileError::new(format!("`{}` is both a constant and {other} of this {}: give one of them another name", c.name, module.kind()), c.span));
    }
    Ok(())
}

/// The names in capitals that `let` and `const` in `body` declare.
fn capitals(body: &[Stmt]) -> Vec<String> {
    let mut out = Vec::new();
    for s in body {
        if let Stmt::Let { name, .. } = s {
            if const_name(name) {
                out.push(name.clone());
            }
        }
        s.blocks().into_iter().for_each(|b| out.extend(capitals(b)));
    }
    out
}

/// The function an annotation is on, for the names in its arguments.
struct Named<'a> {
    function: &'a str,
    params: Vec<&'a str>,
}

impl Named<'_> {
    fn unknown(&self, name: &str, span: Span) -> CompileError {
        let own: Vec<String> = self.params.iter().map(|p| format!("`{p}`")).collect();
        let own = if own.is_empty() { "it has none".to_string() } else { format!("it has {}", own.join(", ")) };
        CompileError::new(format!("`{}` has no parameter `{name}` ({own}): a name in an annotation is a parameter of the function under it, or a constant", self.function), span)
    }

    /// Where `e` uses a parameter.
    fn inside(&self, e: &Expr) -> Option<Span> {
        match &e.kind {
            ExprKind::Var(n) if self.params.contains(&n.as_str()) => Some(e.span),
            _ => e.children().into_iter().find_map(|c| self.inside(c)),
        }
    }
}

impl Folder<'_> {
    /// The part of a `partial` declaration a position of `from` is in.
    fn file(&self, from: &Module, span: Span) -> Option<u32> {
        (!from.parts.is_empty()).then_some(span.file)
    }

    /// Module `name` (a full name) with its constants ready to compute.
    fn home(&self, name: &str) -> Option<Rc<Module>> {
        if name == self.me.name {
            return Some(self.me.clone());
        }
        if let Some(m) = self.homes.borrow().get(name) {
            return m.clone();
        }
        let m = (self.loader)(name).map(|mut m| {
            // Errors in its patterns are given where it is compiled.
            if !m.consts.is_empty() {
                let _ = crate::patterns::expand_consts(Rc::make_mut(&mut m), self.loader);
            }
            m
        });
        self.homes.borrow_mut().insert(name.to_string(), m.clone());
        m
    }

    /// The module that `reference`, written in `from`, names: found as a
    /// call finds it.
    fn module(&self, from: &Rc<Module>, reference: &str, span: Span) -> Result<Option<Rc<Module>>> {
        let mut found: Vec<Rc<Module>> = Vec::new();
        for c in candidates_in(from, reference, self.file(from, span)) {
            if let Some(m) = self.home(&c).filter(|m| !found.iter().any(|f| f.name == m.name)) {
                found.push(m);
            }
        }
        if let Some(ns) = &from.namespace {
            let local = format!("{ns}.{reference}");
            if let Some(pos) = found.iter().position(|m| m.name == local) {
                return Ok(Some(found.swap_remove(pos)));
            }
        }
        if found.len() > 1 && found.iter().any(|m| !m.lib) {
            found.retain(|m| !m.lib);
        }
        if found.len() > 1 {
            let list: Vec<String> = found.iter().map(|m| format!("module `{}`", m.name)).collect();
            return Err(CompileError::new(format!("`{reference}` is ambiguous: it can mean {}; write the full name", list.join(" or ")), span));
        }
        Ok(found.pop())
    }

    /// The value of the constant `reference.name` written in `from`; `None`
    /// when that is no constant.
    fn remote(&self, from: &Rc<Module>, reference: &str, name: &str, span: Span) -> Eval<Option<Value>> {
        if !const_name(name) || !upper(reference) {
            return Ok(None);
        }
        let home = self.module(from, reference, span).map_err(|error| Fail { error, computing: true })?;
        let Some(home) = home else { return Ok(None) };
        let short = home.short_name().to_string();
        let Some(c) = home.consts.iter().find(|c| c.name == name) else {
            // (Of anything else, `App.DB` may be a supervisor's child.)
            if home.is_module() && !home.functions.iter().any(|f| arity::plain(&f.name) == name) && !home.patterns.iter().any(|p| p.name == name) && !home.private_structs.iter().any(|s| s == name) {
                return failed(format!("module `{short}` has no constant `{name}`{}", known(&home, home.name != from.name)), span);
            }
            return Ok(None);
        };
        if home.name == from.name {
            return self.own(from, name).map(Some);
        }
        if !c.export {
            return failed(format!("constant `{name}` of `{short}` is not exported (mark it `export const`)"), span);
        }
        match self.constant(&home, name) {
            Ok(v) => Ok(Some(v)),
            // Its place is in another file: told here.
            Err(f) => {
                let error = &f.error;
                let message = if error.message.starts_with(CYCLE) { error.message.clone() } else { format!("constant `{short}.{name}`, line {}: {}", error.span.line, error.message) };
                Err(Fail { error: CompileError::new(message, span), computing: true })
            }
        }
    }

    /// The value of the constant `name` of `from`, used in it.
    fn own(&self, from: &Rc<Module>, name: &str) -> Eval<Value> {
        if from.name == self.me.name {
            match self.stack.borrow().last() {
                Some((m, user)) if *m == self.me.name => {
                    self.uses.borrow_mut().entry(user.clone()).or_default().insert(name.to_string());
                }
                _ => {
                    self.used.borrow_mut().insert(name.to_string());
                }
            }
        }
        self.constant(from, name)
    }

    /// The value of the constant `name` that `home` declares.
    fn constant(&self, home: &Rc<Module>, name: &str) -> Eval<Value> {
        let key = (home.name.clone(), name.to_string());
        if let Some(v) = self.done.borrow().get(&key) {
            return Ok(v.clone());
        }
        let c = home.consts.iter().find(|c| c.name == name).expect("a constant of the module");
        if let Some(at) = self.stack.borrow().iter().position(|k| *k == key) {
            let stack = self.stack.borrow();
            let round: Vec<&(String, String)> = stack[at..].iter().chain(std::iter::once(&key)).collect();
            let one = round.iter().all(|(m, _)| *m == home.name);
            let path: Vec<String> = round
                .iter()
                .map(|(m, n)| if one { format!("`{n}`") } else { format!("`{}.{n}`", m.rsplit('.').next().unwrap_or(m)) })
                .collect();
            return failed(format!("{CYCLE}{}", path.join(" -> ")), c.span);
        }
        self.stack.borrow_mut().push(key.clone());
        self.vars.borrow_mut().push(None);
        let v = self.declared(home, c);
        self.vars.borrow_mut().pop();
        self.stack.borrow_mut().pop();
        let v = v?;
        self.done.borrow_mut().insert(key, v.clone());
        Ok(v)
    }

    fn declared(&self, home: &Rc<Module>, c: &ConstDecl) -> Eval<Value> {
        if let Some(e) = c.embed.as_ref().filter(|e| e.json.is_some()) {
            return match &e.problem {
                Some(why) => Err(Fail { error: why.clone(), computing: true }),
                None => failed(format!("the value of `{}` is not read from `{}` yet", c.name, e.path), e.span),
            };
        }
        let v = self.eval(home, &c.value)?;
        let Some(t) = &c.ty else { return Ok(v) };
        let t = if home.name == self.me.name { t.clone() } else { crate::resolve::expand_types(home, t, self.loader).or_else(|m| failed(m, c.span))? };
        match fit(v, &t) {
            Ok(v @ Value::Int(..)) if matches!(t, Type::Int | Type::Int64) => Ok(v),
            Ok(v) => Ok(Value::Typed(Box::new(v), t)),
            Err(why) => failed(format!("the value of constant `{}` {why}", c.name), c.value.span),
        }
    }

    fn eval(&self, from: &Rc<Module>, e: &Expr) -> Eval<Value> {
        let span = e.span;
        let all = |es: &[Expr]| es.iter().map(|x| self.eval(from, x)).collect::<Eval<Vec<Value>>>();
        let call = |name: &str| {
            not_constant(
                format!("a constant's value is computed when compiling, so it cannot call `{name}`: write a function that gives the value"),
                span,
            )
        };
        Ok(match &e.kind {
            ExprKind::Int(n) => match n.parse::<BigInt>() {
                Ok(n) => Value::Int(n, None),
                Err(_) => return failed(format!("`{n}` is not a number"), span),
            },
            ExprKind::Float(x) => match x.parse::<f64>() {
                Ok(x) if x.is_finite() => Value::Float(x),
                _ => return failed(format!("`{x}` is too large for a `float`"), span),
            },
            ExprKind::Bool(b) => Value::Bool(*b),
            ExprKind::Atom(a) => Value::Atom(a.clone()),
            ExprKind::Str(s) => Value::Str(s.clone()),
            ExprKind::Regex(p, f) => Value::Regex(p.clone(), f.clone()),
            ExprKind::Bytes(segs) if matches!(segs.as_slice(), [Segment { kind: SegKind::Raw(_), .. }]) => match &segs[0].kind {
                SegKind::Raw(b) => Value::Bytes(b.clone()),
                _ => unreachable!("matched"),
            },
            ExprKind::List(items) => Value::List(all(items)?),
            ExprKind::Tuple(items) => Value::Tuple(all(items)?),
            ExprKind::ListCons(heads, tail) => {
                let mut out = all(heads)?;
                out.extend(self.list(from, tail)?);
                Value::List(out)
            }
            ExprKind::ListConcat(a, b) => {
                let mut out = self.list(from, a)?;
                out.extend(self.list(from, b)?);
                Value::List(out)
            }
            ExprKind::Map(entries) => {
                let mut out = Vec::new();
                self.entries(from, entries, &mut out)?;
                Value::Map(out)
            }
            ExprKind::MapUpdate(base, entries) => {
                let mut out = self.map(from, base)?;
                self.entries(from, entries, &mut out)?;
                Value::Map(out)
            }
            ExprKind::MapMerge(a, b) => {
                let mut out = self.map(from, a)?;
                for (k, v) in self.map(from, b)? {
                    put(&mut out, k, v);
                }
                Value::Map(out)
            }
            ExprKind::Typed(inner, t) => {
                let v = fit(self.eval(from, inner)?, t).or_else(|why| failed(format!("this value {why}"), inner.span))?;
                Value::Typed(Box::new(v), t.clone())
            }
            ExprKind::Unary(op, x) => self.unary(*op, self.eval(from, x)?, span)?,
            ExprKind::Binary(op @ (BinOp::And | BinOp::Or), a, b) => {
                // The right side counts only when it runs, but it is a
                // constant's either way.
                let truth = |v: &Value| match v.bare() {
                    Value::Bool(b) => Ok(*b),
                    v => failed(format!("`{op}` takes `bool`s, and this is {}", v.kind()), span),
                };
                let a = truth(&self.eval(from, a)?)?;
                let runs = a == (*op == BinOp::And);
                // (In a function, what does not run may never end.)
                if !runs && self.in_function() {
                    return Ok(Value::Bool(a));
                }
                match self.eval(from, b) {
                    Err(f) if runs || !f.computing => return Err(f),
                    Err(_) => Value::Bool(a),
                    Ok(b) => {
                        let b = truth(&b)?;
                        Value::Bool(if runs { b } else { a })
                    }
                }
            }
            ExprKind::Binary(op, a, b) => self.binary(*op, self.eval(from, a)?, self.eval(from, b)?, span)?,
            ExprKind::Cond(c, a, b) => {
                let Value::Bool(c) = self.eval(from, c)?.bare().clone() else { return failed("the condition of `c ? a : b` is a `bool`", c.span) };
                let (taken, other) = if c { (a, b) } else { (b, a) };
                if self.in_function() {
                    return self.eval(from, taken);
                }
                if let Err(f) = self.eval(from, other) {
                    if !f.computing {
                        return Err(f);
                    }
                }
                self.eval(from, taken)?
            }
            ExprKind::Cast(t @ (Type::Int | Type::Int64 | Type::Float), x) => {
                let v = self.eval(from, x)?;
                let v = match (v.bare(), t) {
                    (Value::Float(x), Type::Int | Type::Int64) => Value::Int(BigInt::from_f64(x.trunc()).expect("finite"), None),
                    (v @ (Value::Int(..) | Value::Float(_)), _) => v.clone(),
                    (v, _) => return failed(format!("cannot cast {} to `{t}`", v.kind()), span),
                };
                fit(v, t).or_else(|why| failed(format!("this value {why}"), span))?
            }
            ExprKind::Template(pieces) => {
                let mut out = String::new();
                for p in pieces {
                    match p {
                        TemplatePiece::Text(t) => out.push_str(t),
                        TemplatePiece::Value(e) => match self.eval(from, e)?.bare() {
                            Value::Str(s) | Value::Atom(s) => out.push_str(s),
                            Value::Int(n, _) => out.push_str(&n.to_string()),
                            Value::Float(x) => out.push_str(&float_text(*x)),
                            Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
                            v => return failed(format!("`${{...}}` cannot put {} into a string", v.kind()), e.span),
                        },
                    }
                }
                Value::Str(out)
            }
            ExprKind::Var(n) if self.variable(n).is_some() => self.variable(n).expect("just found"),
            ExprKind::Var(n) if from.consts.iter().any(|c| c.name == *n) => self.own(from, n)?,
            ExprKind::Var(n) => {
                let what = if const_name(n) { format!("no constant `{n}` here{}", known(from, false)) } else { format!("`{n}` is not a constant: a constant's value is made of literals and other constants") };
                return failed(what, span);
            }
            ExprKind::Field(..) | ExprKind::FnRef(..) | ExprKind::Index(..) => match self.named(from, e, span)? {
                Some(v) => v,
                None => match &e.kind {
                    ExprKind::Field(target, n) if self.in_function() => {
                        let v = self.eval(from, target)?;
                        self.part(&v, None, Some(n), span)?
                    }
                    ExprKind::FnRef(m, n) if const_name(n) => return failed(format!("unknown module `{m}` in `{m}.{n}`"), span),
                    _ => return not_constant("a constant's value cannot read a part of a value: give the part a constant of its own", span),
                },
            },
            ExprKind::Call(name, args) if upper(name.rsplit('.').next().unwrap_or(name)) && !from.functions.iter().any(|f| arity::plain(&f.name) == name) => self.structure(from, name, args)?,
            ExprKind::RemoteCall(m, f, args) if upper(f) => self.structure(from, &format!("{m}.{f}"), args)?,
            ExprKind::Call(_, args) | ExprKind::RemoteCall(_, _, args) if self.in_function() => {
                let (home, f) = self.callee(from, e)?;
                let vals = self.arguments(from, &home, &f, args, span)?;
                self.run(&home, &f, vals, span)?
            }
            ExprKind::Match(value, arms) if self.in_function() => {
                let v = self.eval(from, value)?;
                self.choose(from, &v, arms, span)?
            }
            ExprKind::Call(name, _) => return call(name),
            ExprKind::RemoteCall(m, f, _) => return call(&format!("{m}.{f}")),
            ExprKind::MethodCall(_, f, _) => return call(f),
            ExprKind::Default(..) => return not_constant("a constant's value cannot use `??`: when it is computed, it is known whether there is a value", span),
            ExprKind::Lambda(_) => return not_constant("a constant cannot hold a function: write a function", span),
            ExprKind::Pipe(..) => return not_constant("a constant's value is computed when compiling, so it cannot call a function: write a function that gives the value", span),
            _ => {
                return not_constant(
                    "a constant's value is a number, string, atom, `true`/`false`, regex, list, tuple, map or struct, or is computed from those and other constants with operators",
                    span,
                )
            }
        })
    }

    /// The value of the variable `name` of the function being computed.
    fn variable(&self, name: &str) -> Option<Value> {
        self.vars.borrow().last()?.as_ref()?.get(name).cloned()
    }

    fn in_function(&self) -> bool {
        matches!(self.vars.borrow().last(), Some(Some(_)))
    }

    /// The function that the call `e`, written in `from`, calls, ready to
    /// compute, with its module.
    fn callee(&self, from: &Rc<Module>, e: &Expr) -> Eval<(Rc<Module>, Function)> {
        let (home, name, shown, args) = match &e.kind {
            ExprKind::Call(name, args) => match from.uses.iter().find_map(|u| u.function.as_ref().filter(|(_, n)| n == name).map(|(f, _)| (&u.path, f))) {
                Some((path, f)) => (self.module(from, path, e.span), f, name.clone(), args),
                None => (Ok(Some(from.clone())), name, name.clone(), args),
            },
            ExprKind::RemoteCall(m, f, args) => (self.module(from, m, e.span), f, format!("{m}.{f}"), args),
            _ => unreachable!("a call"),
        };
        let home = home.map_err(|error| Fail { error, computing: false })?;
        match home.and_then(|h| self.function_of(&h, name, args.len()).map(|f| (h, f))) {
            Some((h, f)) if f.pure || f.portable => Ok((h, f)),
            Some(_) => not_constant(format!("`{shown}` is not a `pure` function, and only those are computed when compiling"), e.span),
            None => not_constant(format!("`{shown}` cannot be computed when compiling"), e.span),
        }
    }

    /// The function `name` of `home` that takes `given` arguments.
    fn function_of(&self, home: &Rc<Module>, name: &str, given: usize) -> Option<Function> {
        let takes = |f: &Function| given <= f.params.len() && given >= f.params.iter().filter(|p| p.default.is_none()).count();
        let mut f = home.functions.iter().find(|f| (f.name == name || arity::plain(&f.name) == name) && takes(f))?.clone();
        // (The module's own are expanded already.)
        if home.name != self.me.name {
            crate::patterns::expand_function(home, &mut f, self.loader).ok()?;
        }
        Some(f)
    }

    /// A type written in `home`, in full; `None` for one with a type
    /// parameter, or that is an error (told where it is compiled).
    fn full_type(&self, home: &Rc<Module>, t: &Type) -> Option<Type> {
        let t = if home.name == self.me.name { t.clone() } else { crate::resolve::expand_types(home, t, self.loader).ok()? };
        let mut vars = Vec::new();
        t.vars(&mut vars);
        vars.is_empty().then_some(t)
    }

    /// `v` as a value of the type `t` that `home` writes.
    fn as_type(&self, home: &Rc<Module>, v: Value, t: &Type, span: Span) -> Eval<Value> {
        match self.full_type(home, t) {
            Some(t) => fit(v, &t).or_else(|why| failed(format!("this value {why}"), span)),
            None => Ok(v),
        }
    }

    /// The values of `args`, written in `from`, for each parameter of `f`.
    fn arguments(&self, from: &Rc<Module>, home: &Rc<Module>, f: &Function, args: &[Expr], span: Span) -> Eval<Vec<Value>> {
        let mut out: Vec<Option<Value>> = vec![None; f.params.len()];
        for (i, a) in args.iter().enumerate() {
            let (i, x) = match &a.kind {
                ExprKind::NamedArg(n, x) => (f.params.iter().position(|p| p.shown() == n), &**x),
                _ => (Some(i), a),
            };
            let Some(p) = i.and_then(|i| f.params.get(i)) else { return failed(format!("`{}` has no such parameter", arity::plain(&f.name)), a.span) };
            let v = match self.eval(from, x)? {
                // `"/orders"` for a `Template` (an annotation's argument) is one.
                v if matches!(v.bare(), Value::Str(_)) && self.full_type(home, &p.ty).is_some_and(|t| matches!(&t, Type::Struct(n, _) if n == crate::builtin::TEMPLATE)) => {
                    let parts = if matches!(v.bare(), Value::Str(s) if s.is_empty()) { Vec::new() } else { vec![v] };
                    Value::Struct(crate::builtin::TEMPLATE.into(), vec![(None, Value::List(parts))])
                }
                v => v,
            };
            out[i.expect("found")] = Some(self.as_type(home, v, &p.ty, x.span)?);
        }
        for (v, p) in out.iter_mut().zip(&f.params) {
            if let (None, Some(d)) = (&v, &p.default) {
                self.vars.borrow_mut().push(None);
                let d = self.eval(home, d);
                self.vars.borrow_mut().pop();
                *v = Some(self.as_type(home, d?, &p.ty, span)?);
            }
        }
        match out.into_iter().collect() {
            Some(vals) => Ok(vals),
            None => failed(format!("`{}` needs more arguments", arity::plain(&f.name)), span),
        }
    }

    /// The result of `f`, a function of `home`, for the values `args`.
    fn run(&self, home: &Rc<Module>, f: &Function, args: Vec<Value>, span: Span) -> Eval<Value> {
        let name = arity::plain(&f.name);
        if is_split(home, f) {
            if let [s, separator] = args.as_slice() {
                if let (Value::Str(s), Value::Str(separator)) = (s.bare(), separator.bare()) {
                    let part = |s: &str| Value::Str(s.to_string());
                    return Ok(Value::List(if separator.is_empty() { vec![part(s)] } else { s.split(separator.as_str()).map(part).collect() }));
                }
            }
        }
        let Some(body) = only_value(f) else {
            return not_constant(format!("`{name}` is not computed when compiling: its body is more than one expression"), span);
        };
        if self.calls.get() == 0 || self.vars.borrow().len() > DEEPEST_CALL {
            self.many.set(true);
            return failed(format!("computing `{name}` takes too many calls"), span);
        }
        self.calls.set(self.calls.get() - 1);
        self.vars.borrow_mut().push(Some(f.params.iter().map(|p| p.name.clone()).zip(args).collect()));
        let v = self.eval(home, body);
        self.vars.borrow_mut().pop();
        self.as_type(home, v?, &f.ret, span)
    }

    /// `match (v) { ... }` in a function that is computed.
    fn choose(&self, from: &Rc<Module>, v: &Value, arms: &[MatchArm], span: Span) -> Eval<Value> {
        for arm in arms {
            let mut names = self.vars.borrow().last().cloned().flatten().unwrap_or_default();
            if !self.matches(from, v, &arm.pattern, &mut names, arm.span)? {
                continue;
            }
            self.vars.borrow_mut().push(Some(names));
            let taken = match &arm.guard {
                Some(g) => self.eval(from, g).map(|g| matches!(g.bare(), Value::Bool(true))),
                None => Ok(true),
            };
            let result = match (taken, &arm.body) {
                (Err(f), _) => Some(Err(f)),
                (Ok(false), _) => None,
                (Ok(true), ArmBody::Expr(e)) => Some(self.eval(from, e)),
                (Ok(true), _) => Some(not_constant("a block is not computed when compiling: write `-> value`", arm.span)),
            };
            self.vars.borrow_mut().pop();
            if let Some(result) = result {
                return result;
            }
        }
        failed("no case matches this value", span)
    }

    fn matches(&self, from: &Rc<Module>, v: &Value, p: &Pattern, names: &mut HashMap<String, Value>, span: Span) -> Eval<bool> {
        let mut all = |vs: &[Value], ps: &[Pattern]| -> Eval<bool> {
            for (v, p) in vs.iter().zip(ps) {
                if !self.matches(from, v, p, names, span)? {
                    return Ok(false);
                }
            }
            Ok(true)
        };
        Ok(match (p, v.bare()) {
            (Pattern::Skip, _) => true,
            // (`READ ->` is a constant.)
            (Pattern::Name(n, at), _) if const_name(n) => v.same(&self.own_constant(from, n, *at)?) == Some(true),
            (Pattern::Name(n, _), _) => {
                names.insert(n.clone(), v.clone());
                true
            }
            (Pattern::As(p, n, _), _) => {
                let fits = self.matches(from, v, p, names, span)?;
                names.insert(n.clone(), v.clone());
                fits
            }
            (Pattern::Tuple(ps, _), Value::Tuple(vs)) => vs.len() == ps.len() && all(vs, ps)?,
            (Pattern::List(ps, None, _), Value::List(vs)) => vs.len() == ps.len() && all(vs, ps)?,
            (Pattern::List(ps, Some(rest), _), Value::List(vs)) => {
                vs.len() >= ps.len() && all(vs, ps)? && self.matches(from, &Value::List(vs[ps.len()..].to_vec()), rest, names, span)?
            }
            (Pattern::Struct(n, ps, _), Value::Struct(m, _)) => {
                if self.full_name(from, n) != *m {
                    return Ok(false);
                }
                for (i, (name, p)) in ps.iter().enumerate() {
                    let part = self.part(v, name.is_none().then_some(i), name.as_deref(), span)?;
                    if !self.matches(from, &part, p, names, span)? {
                        return Ok(false);
                    }
                }
                true
            }
            (Pattern::Prefix(start, p, _), Value::Str(s)) => match s.strip_prefix(start.as_str()) {
                Some(rest) => self.matches(from, &Value::Str(rest.to_string()), p, names, span)?,
                None => false,
            },
            (Pattern::Tuple(..) | Pattern::List(..) | Pattern::Struct(..) | Pattern::Prefix(..), _) => false,
            (Pattern::Literal(e), _) => v.same(&self.eval(from, e)?) == Some(true),
            (Pattern::Typed(p, t, _), _) => {
                let Some(t) = self.full_type(from, t) else { return not_constant("this type is not known when compiling", span) };
                is(v, &t) && self.matches(from, v, p, names, span)?
            }
            (Pattern::Or(ps, _), _) => {
                for p in ps {
                    if self.matches(from, v, p, names, span)? {
                        return Ok(true);
                    }
                }
                false
            }
            _ => return not_constant(UNKNOWN_PATTERN, span),
        })
    }

    fn own_constant(&self, from: &Rc<Module>, name: &str, span: Span) -> Eval<Value> {
        if from.consts.iter().any(|c| c.name == name) { self.own(from, name) } else { failed(format!("no constant `{name}` here"), span) }
    }

    /// Why the function `f` of `home` cannot be computed, whatever its
    /// arguments are (`seen`: the functions looked at).
    fn computable(&self, home: &Rc<Module>, f: &Function, seen: &mut HashSet<(String, String)>) -> std::result::Result<(), CompileError> {
        if !seen.insert((home.name.clone(), f.name.clone())) {
            return Ok(());
        }
        match only_value(f) {
            _ if is_split(home, f) => Ok(()),
            Some(v) => self.computable_value(home, v, seen),
            None => Err(CompileError::new("its body is more than one expression", f.span)),
        }
    }

    fn computable_value(&self, home: &Rc<Module>, e: &Expr, seen: &mut HashSet<(String, String)>) -> std::result::Result<(), CompileError> {
        fn pattern(p: &Pattern, span: Span) -> std::result::Result<(), CompileError> {
            match p {
                Pattern::Skip | Pattern::Name(..) | Pattern::As(..) | Pattern::Tuple(..) | Pattern::List(..) | Pattern::Struct(..) | Pattern::Prefix(..) | Pattern::Literal(_) | Pattern::Typed(..) | Pattern::Or(..) => {
                    p.children().into_iter().try_for_each(|c| pattern(c, span))
                }
                _ => Err(CompileError::new(UNKNOWN_PATTERN, span)),
            }
        }
        let is_struct = |name: &str| upper(name.rsplit('.').next().unwrap_or(name));
        match &e.kind {
            ExprKind::Call(name, _) | ExprKind::RemoteCall(_, name, _) if is_struct(name) => {}
            ExprKind::Call(..) | ExprKind::RemoteCall(..) => {
                let (m, f) = self.callee(home, e).map_err(|f| f.error)?;
                self.computable(&m, &f, seen).map_err(|why| CompileError::new(format!("it calls `{}`, and {}", arity::plain(&f.name), why.message), e.span))?;
            }
            ExprKind::Match(_, arms) => {
                for a in arms {
                    pattern(&a.pattern, a.span)?;
                    if !matches!(a.body, ArmBody::Expr(_)) {
                        return Err(CompileError::new("a block is not computed when compiling: write `-> value`", a.span));
                    }
                }
            }
            ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Bool(_) | ExprKind::Atom(_) | ExprKind::Str(_) | ExprKind::Regex(..) | ExprKind::List(_) | ExprKind::Tuple(_)
            | ExprKind::ListCons(..) | ExprKind::ListConcat(..) | ExprKind::Map(_) | ExprKind::MapUpdate(..) | ExprKind::MapMerge(..) | ExprKind::Typed(..) | ExprKind::Unary(..)
            | ExprKind::Binary(..) | ExprKind::Cond(..) | ExprKind::Template(_) | ExprKind::Var(_) | ExprKind::NamedArg(..) => {}
            ExprKind::Cast(Type::Int | Type::Int64 | Type::Float, _) => {}
            ExprKind::Field(..) | ExprKind::FnRef(..) if self.named(home, e, e.span).map_err(|f| f.error)?.is_some() => return Ok(()),
            // (Whether it is a struct's shows when it is computed.)
            ExprKind::Field(..) => {}
            _ => return Err(CompileError::new("this is not computed when compiling: only operators, `c ? a : b`, `match`, and calls of `pure` functions made of these are", e.span)),
        }
        e.children().into_iter().try_for_each(|c| self.computable_value(home, c, seen))
    }

    /// Computes what the module's annotations tell while compiling: the JSON
    /// keys, and what the functions marked `@validates` say of those that are
    /// on one field or function together. What is wrong is left in
    /// [`Annotation::problem`] for the type checker, which first says what is
    /// wrong with the types.
    fn annotations(&self, annotations: &mut [Annotation]) {
        let me = &self.me;
        let problem = |a: &mut Annotation, message: String, span: Span| {
            a.problem.get_or_insert_with(|| CompileError::new(message, span));
        };
        // (The annotation's module, function and arguments.)
        type Known = (Rc<Module>, Function, Vec<Value>);
        let mut known: Vec<Option<Known>> = Vec::new();
        for a in annotations.iter_mut() {
            (a.key, a.problem) = (None, None);
            a.asks.clear();
            known.push(None);
            let core = validates(me, a);
            if core || a.name == "annotation" {
                // The functions whose result is needed here can be computed.
                // (What one with `@validates` says may come later.)
                let AnnotationTarget::Function(name) = &a.target else { continue };
                let Some(f) = me.functions.iter().find(|f| f.name == *name) else { continue };
                if !core && is_key(&f.ret) {
                    if let Err(why) = self.computable(me, f, &mut HashSet::new()) {
                        problem(a, format!("an annotation that gives a `Json.Key` is computed when compiling, and `{}` cannot be: {}", arity::plain(name), why.message), why.span);
                    }
                }
                continue;
            }
            let Some((home, f)) = self.annotation_function(a) else { continue };
            self.calls.set(MOST_CALLS);
            let Ok(args) = self.arguments(me, &home, &f, &a.args, a.span) else { continue };
            if matches!(a.target, AnnotationTarget::Field(_)) && self.full_type(&home, &f.ret).is_some_and(|t| is_key(&t)) {
                match self.run(&home, &f, args.clone(), a.span) {
                    Ok(Value::Struct(_, vs)) => {
                        if let [(_, v)] = vs.as_slice() {
                            if let Value::Str(key) = v.bare() {
                                a.key = Some(key.clone());
                            }
                        }
                    }
                    Ok(_) => {}
                    Err(why) => problem(a, format!("the JSON key of `@{}` cannot be computed: {}", a.name, why.error.message), a.span),
                }
            }
            *known.last_mut().expect("pushed") = Some((home, f, args));
        }
        for i in 0..annotations.len() {
            // Once for each field or function, from its first annotation.
            if annotations[..i].iter().any(|a| a.target == annotations[i].target) {
                continue;
            }
            let here: Vec<usize> = (i..annotations.len()).filter(|&j| annotations[j].target == annotations[i].target && known[j].is_some()).collect();
            let mut homes: Vec<Rc<Module>> = Vec::new();
            for (home, ..) in here.iter().filter_map(|&j| known[j].as_ref()) {
                if !homes.iter().any(|h| h.name == home.name) {
                    homes.push(home.clone());
                }
            }
            for home in homes {
                for v in home.annotations.iter().filter(|v| validates(&home, v)) {
                    let AnnotationTarget::Function(name) = &v.target else { continue };
                    // Each way to pick one use of every annotation it names.
                    let mut picks: Vec<Vec<usize>> = vec![Vec::new()];
                    for x in &v.args {
                        let ExprKind::Var(n) = &x.kind else { continue };
                        let uses: Vec<usize> = here.iter().copied().filter(|&j| known[j].as_ref().is_some_and(|(h, f, _)| h.name == home.name && arity::plain(&f.name) == n)).collect();
                        picks = picks.iter().flat_map(|p| uses.iter().map(|&j| p.iter().copied().chain([j]).collect())).collect();
                    }
                    for pick in picks.into_iter().filter(|p| !p.is_empty()) {
                        let args: Vec<Value> = pick.iter().flat_map(|&j| known[j].as_ref().expect("known").2.clone()).collect();
                        let last = *pick.iter().max().expect("not empty");
                        let Some(f) = self.function_of(&home, name, args.len()) else { continue };
                        self.calls.set(MOST_CALLS);
                        self.many.set(false);
                        let a = &mut annotations[last];
                        let span = a.span;
                        let mut ask = || a.asks.push(Ask { module: home.name.clone(), function: name.clone(), args: args.iter().map(|v| v.expr(f.span)).collect() });
                        if self.computable(&home, &f, &mut HashSet::new()).is_err() {
                            ask();
                            continue;
                        }
                        match self.run(&home, &f, args.clone(), span) {
                            Err(why) if self.many.get() || !why.computing => ask(),
                            // `Error(text)`: `(#error, text)`.
                            Ok(Value::Tuple(vs)) => {
                                if let [_, v] = vs.as_slice() {
                                    if let Value::Str(message) = v.bare() {
                                        problem(a, message.clone(), span);
                                    }
                                }
                            }
                            Ok(_) => {}
                            Err(why) => problem(a, format!("`{}` of `{}`, which validates `@{}`, cannot be computed: {}", arity::plain(name), home.short_name(), a.name, why.error.message), span),
                        }
                    }
                }
            }
        }
    }

    /// The function that annotation `a` of the module calls.
    fn annotation_function(&self, a: &Annotation) -> Option<(Rc<Module>, Function)> {
        let (m, f) = match a.name.rsplit_once('.') {
            Some((m, f)) => (Some(m), f),
            None => match self.me.uses.iter().find_map(|u| u.function.as_ref().filter(|(_, n)| *n == a.name).map(|(f, _)| (&u.path, f))) {
                Some((path, f)) => (Some(path.as_str()), f.as_str()),
                None => (None, a.name.as_str()),
            },
        };
        let home = match m {
            Some(m) => self.module(&self.me, m, a.span).ok()??,
            None => self.me.clone(),
        };
        let f = self.function_of(&home, f, a.args.len())?;
        Some((home, f))
    }

    /// The constant that `e` (`Files.READ`, not a plain name) means.
    fn named(&self, from: &Rc<Module>, e: &Expr, span: Span) -> Eval<Option<Value>> {
        match &e.kind {
            ExprKind::Var(n) if from.consts.iter().any(|c| c.name == *n) => self.own(from, n).map(Some),
            ExprKind::FnRef(m, n) => self.remote(from, m, n, span),
            ExprKind::Field(target, n) => match &target.kind {
                ExprKind::Var(m) => self.remote(from, m, n, span),
                _ => Ok(None),
            },
            _ => Ok(None),
        }
    }

    fn list(&self, from: &Rc<Module>, e: &Expr) -> Eval<Vec<Value>> {
        match self.eval(from, e)?.bare() {
            Value::List(vs) => Ok(vs.clone()),
            v => failed(format!("`...` in a list takes a list, and this is {}", v.kind()), e.span),
        }
    }

    fn map(&self, from: &Rc<Module>, e: &Expr) -> Eval<Vec<(Value, Value)>> {
        match self.eval(from, e)?.bare() {
            Value::Map(vs) => Ok(vs.clone()),
            Value::Struct(..) => not_constant("a constant's value cannot change a struct: build it with all its fields", e.span),
            v => failed(format!("`...` in a map takes a map, and this is {}", v.kind()), e.span),
        }
    }

    fn entries(&self, from: &Rc<Module>, entries: &[(Expr, Expr)], out: &mut Vec<(Value, Value)>) -> Eval<()> {
        for (k, v) in entries {
            let (k, v) = (self.eval(from, k)?, self.eval(from, v)?);
            put(out, k, v);
        }
        Ok(())
    }

    /// The full name of the struct that `from` calls `name`.
    fn full_name(&self, from: &Rc<Module>, name: &str) -> String {
        candidates_in(from, name, None).into_iter().find(|c| self.home(c).is_some()).unwrap_or_else(|| name.to_string())
    }

    /// The field of the struct `v` at a place, or of a name.
    fn part(&self, v: &Value, at: Option<usize>, name: Option<&str>, span: Span) -> Eval<Value> {
        let unknown = || not_constant("this part of a value is not known when compiling", span);
        let Value::Struct(n, args) = v.bare() else { return unknown() };
        let Some(home) = self.home(n) else { return unknown() };
        let fields = home.fields.as_deref().unwrap_or_default();
        let Some(at) = at.or_else(|| fields.iter().position(|f| Some(f.name.as_str()) == name)) else { return unknown() };
        let Some(field) = fields.get(at) else { return unknown() };
        let given = args.iter().enumerate().find(|(i, (n, _))| n.as_ref().map_or(*i == at, |n| *n == field.name));
        match given {
            Some((_, (_, v))) => Ok(v.clone()),
            None => unknown(),
        }
    }

    /// `Point(1, y: 2)`, by the struct's full name.
    fn structure(&self, from: &Rc<Module>, name: &str, args: &[Expr]) -> Eval<Value> {
        let full = self.full_name(from, name);
        let mut out = Vec::new();
        for a in args {
            out.push(match &a.kind {
                ExprKind::NamedArg(n, v) => (Some(n.clone()), self.eval(from, v)?),
                _ => (None, self.eval(from, a)?),
            });
        }
        Ok(Value::Struct(full, out))
    }

    fn unary(&self, op: UnOp, v: Value, span: Span) -> Eval<Value> {
        Ok(match (op, v.bare()) {
            (UnOp::Neg, Value::Int(n, t)) => in_range(-n, t.clone(), span)?,
            (UnOp::Neg, Value::Float(x)) => Value::Float(-x),
            (UnOp::Not, Value::Bool(b)) => Value::Bool(!b),
            (UnOp::BitNot, Value::Int(n, t)) => Value::Int(!n, t.clone()),
            (UnOp::Neg, v) => return failed(format!("cannot negate {}", v.kind()), span),
            (UnOp::Not, v) => return failed(format!("`!` takes a `bool`, and this is {}", v.kind()), span),
            (UnOp::BitNot, v) => return failed(format!("`~` takes an integer, and this is {}", v.kind()), span),
        })
    }

    fn binary(&self, op: BinOp, a: Value, b: Value, span: Span) -> Eval<Value> {
        use BinOp::*;
        let mismatch = || failed(format!("operator `{op}` cannot be applied to {} and {}", a.kind(), b.kind()), span);
        if matches!(op, Eq | Ne) {
            return match a.same(&b) {
                Some(same) => Ok(Value::Bool(same == (op == Eq))),
                None => mismatch(),
            };
        }
        // Mixed arithmetic and comparisons work in float.
        let (x, y) = match (a.bare(), b.bare()) {
            (Value::Int(x, t), Value::Int(y, u)) => return self.integers(op, x, y, (t, u), span),
            (Value::Float(x), Value::Float(y)) => (*x, *y),
            (Value::Int(x, _), Value::Float(y)) => (to_float(x).map_or_else(|| failed("this number is too large for a `float`", span), Ok)?, *y),
            (Value::Float(x), Value::Int(y, _)) => (*x, to_float(y).map_or_else(|| failed("this number is too large for a `float`", span), Ok)?),
            _ => return mismatch(),
        };
        let r = match op {
            Add => x + y,
            Sub => x - y,
            Mul => x * y,
            Div if y == 0.0 => return failed("this divides by zero", span),
            Div => x / y,
            Lt => return Ok(Value::Bool(x < y)),
            Le => return Ok(Value::Bool(x <= y)),
            Gt => return Ok(Value::Bool(x > y)),
            Ge => return Ok(Value::Bool(x >= y)),
            _ => return mismatch(),
        };
        if r.is_finite() { Ok(Value::Float(r)) } else { failed("the result is too large for a `float`", span) }
    }

    fn integers(&self, op: BinOp, x: &BigInt, y: &BigInt, types: (&Option<Type>, &Option<Type>), span: Span) -> Eval<Value> {
        use BinOp::*;
        // A literal takes the other side's type; an `int64` widens to `int`.
        let t = match types {
            (None, t) | (t, None) => t.clone(),
            (Some(Type::Int64), Some(Type::Int64)) => Some(Type::Int64),
            _ => Some(Type::Int),
        };
        let r = match op {
            Add => x + y,
            Sub => x - y,
            Mul => x * y,
            Div | Rem if y.is_zero() => return failed("this divides by zero", span),
            Div => x / y,
            Rem => x % y,
            BitAnd => x & y,
            BitOr => x | y,
            BitXor => x ^ y,
            // A shift has the type of its left side.
            Shl | Shr => {
                if y.is_negative() {
                    return failed("a shift count is not negative", span);
                }
                let r = match (op, y.to_u32().filter(|n| *n <= 1 << 20)) {
                    (Shl, Some(n)) => x << n,
                    (Shl, None) if x.is_zero() => BigInt::zero(),
                    (Shl, None) => return failed("this shift gives a number of more than a million bits", span),
                    (_, Some(n)) => x >> n,
                    (_, None) => BigInt::from(if x.is_negative() { -1 } else { 0 }),
                };
                return in_range(r, types.0.clone(), span);
            }
            Lt => return Ok(Value::Bool(x < y)),
            Le => return Ok(Value::Bool(x <= y)),
            Gt => return Ok(Value::Bool(x > y)),
            Ge => return Ok(Value::Bool(x >= y)),
            Eq | Ne | And | Or => unreachable!("done before"),
        };
        in_range(r, t, span)
    }

    // The module's code.

    fn function(&self, f: &mut Function) -> Result<()> {
        *self.locals.borrow_mut() = capitals(&f.body);
        for p in f.params.iter_mut() {
            self.binds(&p.name, p.span)?;
            if const_name(&p.name) {
                self.locals.borrow_mut().push(p.name.clone());
            }
            if let Some(d) = &mut p.default {
                self.default(d)?;
            }
        }
        self.stmts(&mut f.body)
    }

    /// The parameters that an annotation's argument names: `${id}` in a text
    /// makes the text a `Template`, and `id` by itself is a `Param`.
    fn parameters(&self, x: &mut Expr, f: &Named) -> Result<()> {
        let span = x.span;
        let build = |full: &str, arg: Expr| Expr::new(ExprKind::Call(full.into(), vec![arg]), span);
        match &mut x.kind {
            ExprKind::Var(n) if f.params.contains(&n.as_str()) => {
                let name = Expr::new(ExprKind::Str(n.clone()), span);
                *x = build(crate::builtin::PARAM, name);
            }
            // (A name in capitals is a constant, and those have their own error.)
            ExprKind::Var(n) if !const_name(n) && !upper(n) => return Err(f.unknown(n, span)),
            ExprKind::Template(pieces) => {
                let mut parts: Vec<Expr> = Vec::new();
                let mut named = false;
                for p in pieces.iter_mut() {
                    let part = match p {
                        TemplatePiece::Value(v) if matches!(v.kind, ExprKind::Var(_)) => {
                            self.parameters(v, f)?;
                            if matches!(v.kind, ExprKind::Call(..)) {
                                named = true;
                                parts.push(v.clone());
                                continue;
                            }
                            p.clone()
                        }
                        TemplatePiece::Value(v) => match f.inside(v) {
                            Some(at) => return Err(CompileError::new("`${...}` in an annotation holds a parameter's name or a constant, not a computation with a parameter", at)),
                            None => p.clone(),
                        },
                        p => p.clone(),
                    };
                    // A text, or a constant in it.
                    let text = self.eval(&self.me, &Expr::new(ExprKind::Template(vec![part]), span)).map_err(|f| f.error)?.expr(span);
                    match (parts.last_mut().map(|l| &mut l.kind), &text.kind) {
                        (_, ExprKind::Str(t)) if t.is_empty() => {}
                        (Some(ExprKind::Str(a)), ExprKind::Str(b)) => a.push_str(b),
                        _ => parts.push(text),
                    }
                }
                // (Constants only: a text, see `default`.)
                if named {
                    *x = build(crate::builtin::TEMPLATE, Expr::new(ExprKind::List(parts), span));
                }
            }
            ExprKind::Lambda(_) => {}
            _ => {
                for c in x.children_mut() {
                    self.parameters(c, f)?;
                }
            }
        }
        Ok(())
    }

    /// The default of a parameter or field, or an annotation's argument: a
    /// constant, which may be computed.
    fn default(&self, d: &mut Expr) -> Result<()> {
        if crate::typecheck::constant(d) {
            return Ok(());
        }
        match self.eval(&self.me, d) {
            Ok(v) => *d = v.expr(d.span),
            Err(f) if f.computing => return Err(f.error),
            // (The type checker says what a default is.)
            Err(_) => {}
        }
        Ok(())
    }

    fn stmts(&self, body: &mut [Stmt]) -> Result<()> {
        body.iter_mut().try_for_each(|s| self.stmt(s))
    }

    fn stmt(&self, s: &mut Stmt) -> Result<()> {
        match s {
            Stmt::Let { name, span, .. } => self.binds(name, *span)?,
            Stmt::Assign { name, span, .. } if self.me.consts.iter().any(|c| c.name == *name) => {
                return Err(CompileError::new(format!("`{name}` is a constant of this {}: it has one value", self.me.kind()), *span));
            }
            Stmt::LetPattern { pattern, .. } | Stmt::IfLet { pattern, .. } | Stmt::While { pattern: Some(pattern), .. } | Stmt::Assert { pattern: Some(pattern), .. } => {
                self.pat(pattern)?;
            }
            _ => {}
        }
        for e in s.exprs_mut() {
            self.expr(e)?;
        }
        // (The blocks inside its expressions too.)
        for b in s.blocks_mut() {
            self.stmts(b)?;
        }
        Ok(())
    }

    /// A variable called as a constant of the module would hide it.
    fn binds(&self, name: &str, span: Span) -> Result<()> {
        match self.me.consts.iter().find(|c| c.name == name) {
            Some(c) => Err(CompileError::new(format!("`{name}` is a constant of this {} (line {}): give the variable another name", self.me.kind(), c.span.line), span)),
            None => Ok(()),
        }
    }

    /// An expression (not the blocks in it: see [`Folder::stmt`]).
    fn expr(&self, e: &mut Expr) -> Result<()> {
        let span = e.span;
        let err = |f: Fail| f.error;
        let me = &self.me;
        match &mut e.kind {
            ExprKind::Match(_, arms) => {
                for arm in arms.iter_mut() {
                    self.pat(&mut arm.pattern)?;
                }
            }
            ExprKind::For(f) => {
                for s in f.sources.iter_mut() {
                    self.pat(&mut s.pattern)?;
                }
            }
            ExprKind::Lambda(l) => {
                for (name, _, at) in &l.params {
                    self.binds(name, *at)?;
                }
            }
            ExprKind::Var(..) | ExprKind::Field(..) => {
                if let Some(v) = self.named(me, e, span).map_err(err)? {
                    *e = v.expr(span);
                    return Ok(());
                }
            }
            ExprKind::FnRef(m, f) => {
                if let Some(v) = self.remote(me, m, f, span).map_err(err)? {
                    *e = v.expr(span);
                    return Ok(());
                }
                // `ORIGIN.x`, `Shop.ORIGIN.x`: a part of a constant.
                if let Some(v) = self.path(m, span)? {
                    e.kind = ExprKind::Field(Box::new(v), std::mem::take(f));
                    return Ok(());
                }
            }
            ExprKind::RemoteCall(m, f, args) => {
                if self.remote(me, m, f, span).map_err(err)?.is_some() {
                    return Err(no_call(&format!("{m}.{f}"), span));
                }
                // `ORIGIN.moved(1)`: a function of the constant's struct.
                if let Some(v) = self.path(m, span)? {
                    e.kind = ExprKind::MethodCall(Box::new(v), std::mem::take(f), std::mem::take(args));
                }
            }
            ExprKind::Call(name, _) if me.consts.iter().any(|c| c.name == *name) => return Err(no_call(name, span)),
            ExprKind::MethodCall(target, f, _) if f == crate::resolve::KEYED => {
                if self.named(me, target, span).map_err(err)?.is_some() {
                    return Err(CompileError::new("a constant is a value, not a function: write it without `(...)`", span));
                }
            }
            _ => {}
        }
        for c in e.children_mut() {
            self.expr(c)?;
        }
        Ok(())
    }

    /// The constant that a dotted name before another `.` means: `ORIGIN`,
    /// `Shop.ORIGIN`.
    fn path(&self, name: &str, span: Span) -> Result<Option<Expr>> {
        let v = match name.rsplit_once('.') {
            Some((m, n)) => {
                // (`Acme.API` is a module: `Acme` need not be one.)
                if !const_name(n) || self.module(&self.me, name, span)?.is_some() {
                    return Ok(None);
                }
                match self.module(&self.me, m, span)? {
                    Some(home) if home.consts.iter().any(|c| c.name == n) => self.remote(&self.me, m, n, span),
                    _ => return Ok(None),
                }
            }
            None if self.me.consts.iter().any(|c| c.name == name) => self.own(&self.me, name).map(Some),
            None => return Ok(None),
        };
        Ok(v.map_err(|f| f.error)?.map(|v| v.expr(span)))
    }

    fn pat(&self, p: &mut Pattern) -> Result<()> {
        for c in p.children_mut() {
            self.pat(c)?;
        }
        let me = &self.me;
        let used = |v: Value, name: String, span: Span| {
            v.pattern(span).map_err(|what| {
                let instead = match what {
                    "a map" => format!("compare it in a guard (`x if x == {name}`)"),
                    "a struct" => format!("compare it with `if (x == {name}) {{ ... }}`"),
                    _ => format!("test the text with `Regex.matches(text, {name})`"),
                };
                CompileError::new(format!("`{name}` is or holds {what}, which cannot be a pattern: {instead}"), span)
            })
        };
        match p {
            Pattern::Name(n, span) if const_name(n) => {
                if !me.consts.iter().any(|c| c.name == *n) {
                    return Err(self.no_constant(n, *span));
                }
                let v = self.own(me, n).map_err(|f| f.error)?;
                *p = used(v, n.clone(), *span)?;
            }
            Pattern::As(_, n, span) if const_name(n) => {
                return Err(CompileError::new(format!("`{n}`, in capitals, is a constant's name: a variable starts with a small letter"), *span));
            }
            Pattern::Equal(e) => {
                let span = e.span;
                let name = match &e.kind {
                    ExprKind::Var(n) => n.clone(),
                    ExprKind::Field(m, n) => match &m.kind {
                        ExprKind::Var(m) => format!("{m}.{n}"),
                        _ => return Ok(()),
                    },
                    _ => return Ok(()),
                };
                match self.named(me, e, span).map_err(|f| f.error)? {
                    Some(v) => *p = used(v, name, span)?,
                    // `==id`, or what only a constant can be.
                    None => match name.rsplit_once('.') {
                        Some((m, n)) if upper(m) => {
                            let what = match self.module(me, m, span)? {
                                Some(home) => format!("{} `{m}` has no constant `{n}`{}", home.kind(), known(&home, home.name != me.name)),
                                None => format!("unknown module `{m}` in `{name}`"),
                            };
                            return Err(CompileError::new(what, span));
                        }
                        _ => {}
                    },
                }
            }
            Pattern::Range(lo, hi, _) => {
                for e in [lo, hi] {
                    let span = e.span;
                    if !matches!(e.kind, ExprKind::Var(_) | ExprKind::Field(..)) {
                        continue;
                    }
                    let v = match self.named(me, e, span).map_err(|f| f.error)? {
                        Some(v) => v,
                        None => match &e.kind {
                            ExprKind::Var(n) => return Err(self.no_constant(n, span)),
                            _ => return Err(CompileError::new("the ends of a range pattern are numbers, or constants that are numbers", span)),
                        },
                    };
                    match v.bare() {
                        Value::Int(n, _) => *e = Value::Int(n.clone(), None).expr(span),
                        v @ Value::Float(_) => *e = v.expr(span),
                        v => return Err(CompileError::new(format!("the ends of a range are numbers, and this constant is {}", v.kind()), span)),
                    }
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// A name in capitals in a pattern that is no constant of the module.
    fn no_constant(&self, name: &str, span: Span) -> CompileError {
        if self.locals.borrow().iter().any(|l| l == name) {
            return CompileError::new(
                format!("`{name}`, in capitals, is a constant of the module in a pattern, and here it is a variable of the function: write `=={name}` to compare with it"),
                span,
            );
        }
        CompileError::new(
            format!("no constant `{name}` here{}: a name in capitals in a pattern is a constant, and a variable starts with a small letter", known(&self.me, false)),
            span,
        )
    }
}

/// The start of the error for constants that need each other.
const CYCLE: &str = "a constant needs its own value: ";

/// The constants of `home`, for errors.
fn known(home: &Module, exported: bool) -> String {
    let names: Vec<String> = home.consts.iter().filter(|c| c.export || !exported).map(|c| format!("`{}`", c.name)).collect();
    if names.is_empty() { String::new() } else { format!(" (it has: {})", names.join(", ")) }
}

fn no_call(name: &str, span: Span) -> CompileError {
    CompileError::new(format!("`{name}` is a constant, not a function: write it without `(...)`"), span)
}

/// Adds or replaces a key.
fn put(entries: &mut Vec<(Value, Value)>, k: Value, v: Value) {
    match entries.iter_mut().find(|(l, _)| l.same(&k) == Some(true)) {
        Some(e) => e.1 = v,
        None => entries.push((k, v)),
    }
}

/// `n`, unless it is an `int64` out of its range.
fn in_range(n: BigInt, t: Option<Type>, span: Span) -> Eval<Value> {
    if t == Some(Type::Int64) && n.to_i64().is_none() {
        return failed(format!("the result, {n}, does not fit in an `int64`"), span);
    }
    Ok(Value::Int(n, t))
}

/// The functions `READ/0` that give Erlang and Elixir the exported
/// constants of a checked module.
pub fn accessors(module: &Module) -> Vec<Function> {
    module
        .consts
        .iter()
        .filter(|c| c.export)
        .map(|c| Function {
            infer: false,
            found: false,
            bounds: Vec::new(),
            visibility: Visibility::Export,
            pure: false,
            portable: false,
            native: false,
            inline: false,
            name: c.name.clone(),
            type_params: Vec::new(),
            params: Vec::new(),
            ret: c.ty.clone().expect("checked"),
            receives: None,
            handler: None,
            clauses: Clauses::None,
            body: vec![Stmt::Return { value: Some(c.value.clone()), span: c.span }],
            span: c.span,
        })
        .collect()
}

/// The names in capitals that the functions of a parsed `module` use: maybe
/// constants of another part of it.
pub fn named_in(module: &Module, out: &mut Vec<String>) {
    fn pat(p: &Pattern, out: &mut Vec<String>) {
        out.extend(p.names().into_iter().filter(|(n, _)| const_name(n)).map(|(n, _)| n.to_string()));
        if let Pattern::Range(lo, hi, _) = p {
            expr(lo, out);
            expr(hi, out);
        }
        p.children().into_iter().for_each(|c| pat(c, out));
    }
    fn expr(e: &Expr, out: &mut Vec<String>) {
        match &e.kind {
            ExprKind::Var(n) | ExprKind::FnRef(_, n) | ExprKind::Field(_, n) if const_name(n) => out.push(n.clone()),
            ExprKind::Match(_, arms) => arms.iter().for_each(|a| pat(&a.pattern, out)),
            ExprKind::For(f) => f.sources.iter().for_each(|s| pat(&s.pattern, out)),
            _ => {}
        }
        e.children().into_iter().for_each(|c| expr(c, out));
    }
    fn stmt(s: &Stmt, out: &mut Vec<String>) {
        if let Stmt::LetPattern { pattern, .. } | Stmt::IfLet { pattern, .. } | Stmt::While { pattern: Some(pattern), .. } | Stmt::Assert { pattern: Some(pattern), .. } = s {
            pat(pattern, out);
        }
        s.exprs().into_iter().for_each(|e| expr(e, out));
        s.blocks().into_iter().flatten().for_each(|s| stmt(s, out));
    }
    module.functions.iter().flat_map(|f| &f.body).for_each(|s| stmt(s, out));
}
