//! `Json.decode<T>(text)` and `Json.encode(value)` in pure functions: the
//! Rust copy of the JSON runtime (`Potion.json@` in lib/Json.potion, on Erlang's `json`
//! module), with the same results.
//!
//! The type checker turns each call into a call of the runtime with a
//! description of the concrete type (see `json_spec` there). Here that
//! description and the type give the Rust code: a parser that takes the
//! same texts and gives the same errors as Erlang's `json:decode/3`, then
//! the reading of the type with the same error texts
//! (`[2].age: expected int, found string`), and the writing of a value as
//! `json:encode/2` writes it.
//!
//! What native code leaves to the BEAM copy of the function (it computes
//! again, `Fb::Overflow`): a number past 64 bits read as `int`, an integer
//! past 2^53 read as `float`, very long numbers, text nested past the
//! native limits, a union member the runtime cannot tell the kind of, and
//! writing a string that is not UTF-8 (the BEAM raises).

use std::cell::RefCell;
use std::collections::HashSet;
use std::fmt::Write;

use crate::ast::{Expr, ExprKind, Type};
use crate::rusttypes::{conv, members, rust_type, unfold};

#[derive(Default)]
struct Reg {
    used: bool,
    done: HashSet<String>,
    fns: String,
}

thread_local! {
    static REG: RefCell<Reg> = RefCell::new(Reg::default());
}

/// The runtime and the reading and writing functions the code used (and a
/// fresh start for the next crate).
pub fn take() -> String {
    REG.with(|r| {
        let r = std::mem::take(&mut *r.borrow_mut());
        if r.used {
            format!("{RUNTIME}{}", r.fns)
        } else {
            String::new()
        }
    })
}

/// The description of a type, as the type checker writes it.
#[derive(Debug, Clone)]
enum Spec {
    Int,
    Int64,
    Float,
    Bool,
    Str,
    Null,
    List(Box<Spec>),
    Option(Box<Spec>),
    Atoms(Vec<String>),
    Struct(Vec<Field>),
    /// Several structs, told apart by the text at a key: each one's text
    /// and description, in the order of the union's members.
    Tagged(String, Vec<(String, Spec)>),
    Union(Vec<Spec>),
    Rec(String, Box<Spec>),
    /// A field with annotations: what they check, after reading.
    Check(Box<Spec>, Vec<Rule>),
    /// A use of the recursive type being defined: its id, and (once
    /// `resolve` ran) the kinds and the expected text of its description.
    Ref(String, Vec<u8>, String),
}

/// `@Json.min(18)`: the comparison a value must pass and what an error says was
/// expected.
#[derive(Debug, Clone)]
struct Rule {
    /// Of the length, not the value.
    length: bool,
    /// `>=` or `<=`.
    op: &'static str,
    /// The bound, as Rust code.
    bound: String,
    text: String,
    /// The call that gives a `Json.Check<T>`.
    own: Option<Expr>,
}

#[derive(Debug, Clone)]
struct Field {
    key: String,
    /// The field's name; for the tag of a `Json.Tagged<#say>` struct, which
    /// is no field, the tag.
    name: String,
    tag: bool,
    spec: Spec,
    default: Option<Expr>,
}

fn atom_of(e: &Expr) -> Option<&str> {
    match &e.kind {
        ExprKind::Atom(a) => Some(a),
        _ => None,
    }
}

fn text_of(e: &Expr) -> Option<&str> {
    match &e.kind {
        ExprKind::Str(s) => Some(s),
        _ => None,
    }
}

/// The description, with each `ref` given what the runtime looks up.
fn spec_of(e: &Expr) -> Result<Spec, String> {
    let mut s = spec(e)?;
    resolve(&mut s, &mut Vec::new());
    Ok(s)
}

fn resolve(s: &mut Spec, env: &mut Vec<(String, Vec<u8>, String)>) {
    match s {
        Spec::List(d) | Spec::Option(d) | Spec::Check(d, _) => resolve(d, env),
        Spec::Struct(fields) => fields.iter_mut().for_each(|f| resolve(&mut f.spec, env)),
        Spec::Tagged(_, ds) => ds.iter_mut().for_each(|(_, d)| resolve(d, env)),
        Spec::Union(ds) => ds.iter_mut().for_each(|d| resolve(d, env)),
        Spec::Rec(id, d) => {
            // (A union cannot hold the type it defines with nothing in
            // between, so the body's kinds need no refs.)
            env.push((id.clone(), kinds(d), expected(d)));
            resolve(d, env);
            env.pop();
        }
        Spec::Ref(id, k, e) => {
            if let Some((_, k2, e2)) = env.iter().rev().find(|(i, _, _)| i == id) {
                *k = k2.clone();
                *e = e2.clone();
            }
        }
        _ => {}
    }
}

fn spec(e: &Expr) -> Result<Spec, String> {
    let bad = || Err(format!("cannot read this JSON description natively: {:?}", e.kind));
    if let Some(a) = atom_of(e) {
        return Ok(match a {
            "int" => Spec::Int,
            "int64" => Spec::Int64,
            "float" => Spec::Float,
            "bool" => Spec::Bool,
            "string" => Spec::Str,
            "null" => Spec::Null,
            "json" => return Err("cannot use the type `Json` in a pure function yet".into()),
            "date" => return Err("cannot use `Date` in JSON in a pure function yet".into()),
            "datetime" => return Err("cannot use `DateTime` in JSON in a pure function yet".into()),
            _ => return bad(),
        });
    }
    let ExprKind::Tuple(items) = &e.kind else { return bad() };
    let tag = items.first().and_then(atom_of).unwrap_or_default();
    Ok(match (tag, items.len()) {
        ("list", 2) => Spec::List(Box::new(spec(&items[1])?)),
        ("option", 2) => Spec::Option(Box::new(spec(&items[1])?)),
        ("atoms", 2) => {
            let ExprKind::List(pairs) = &items[1].kind else { return bad() };
            let mut names = Vec::new();
            for p in pairs {
                let ExprKind::Tuple(pv) = &p.kind else { return bad() };
                names.push(atom_of(&pv[1]).ok_or("an atom")?.to_string());
            }
            Spec::Atoms(names)
        }
        ("struct", 3) => {
            let ExprKind::List(fs) = &items[2].kind else { return bad() };
            let mut fields = Vec::new();
            for f in fs {
                let ExprKind::Tuple(fv) = &f.kind else { return bad() };
                let default = match &fv[3].kind {
                    ExprKind::Tuple(d) => Some(d[1].clone()),
                    _ => None,
                };
                let (name, tag) = match &fv[1].kind {
                    ExprKind::Tuple(t) => (&t[1], true),
                    _ => (&fv[1], false),
                };
                fields.push(Field {
                    key: text_of(&fv[0]).ok_or("a key")?.to_string(),
                    name: atom_of(name).ok_or("a field")?.to_string(),
                    tag,
                    spec: spec(&fv[2])?,
                    default,
                });
            }
            Spec::Struct(fields)
        }
        ("tagged", 3) => {
            let ExprKind::List(ms) = &items[2].kind else { return bad() };
            let mut out = Vec::new();
            for m in ms {
                let ExprKind::Tuple(mv) = &m.kind else { return bad() };
                out.push((text_of(&mv[0]).ok_or("a tag")?.to_string(), spec(&mv[1])?));
            }
            Spec::Tagged(text_of(&items[1]).ok_or("a key")?.to_string(), out)
        }
        ("union", 2) => {
            let ExprKind::List(ds) = &items[1].kind else { return bad() };
            Spec::Union(ds.iter().map(spec).collect::<Result<_, _>>()?)
        }
        ("rec", 3) => Spec::Rec(format!("{:?}", items[1].kind), Box::new(spec(&items[2])?)),
        ("check", 3) => {
            let ExprKind::List(rs) = &items[2].kind else { return bad() };
            let mut rules = Vec::new();
            for r in rs {
                let ExprKind::Tuple(rv) = &r.kind else { return bad() };
                let rule = atom_of(&rv[0]).ok_or("a rule")?;
                if rule == "test" {
                    rules.push(Rule { length: false, op: "", bound: String::new(), text: String::new(), own: Some(rv[1].clone()) });
                    continue;
                }
                let (sign, digits) = match &rv[1].kind {
                    ExprKind::Unary(_, inner) => ("-", &inner.kind),
                    k => ("", k),
                };
                let bound = match digits {
                    ExprKind::Int(n) => format!("({sign}{}i64)", n.replace('_', "")),
                    ExprKind::Float(n) => format!("({sign}{}f64)", n.replace('_', "")),
                    _ => return bad(),
                };
                rules.push(Rule {
                    length: rule.ends_with("_length"),
                    op: if rule.starts_with("min") { ">=" } else { "<=" },
                    bound,
                    text: text_of(&rv[2]).ok_or("a text")?.to_string(),
                    own: None,
                });
            }
            Spec::Check(Box::new(spec(&items[1])?), rules)
        }
        ("ref", 2) => Spec::Ref(format!("{:?}", items[1].kind), Vec::new(), String::new()),
        ("map", 2) => return Err("cannot use a `map` in a pure function yet".into()),
        _ => return bad(),
    })
}

/// Whether native code can read and write a type of this description:
/// the message of the compile error if not.
pub fn check(spec_expr: &Expr) -> Result<(), String> {
    spec_of(spec_expr).map(|_| ())
}

/// A Rust byte string literal.
fn lit(b: &[u8]) -> String {
    let mut s = String::from("b\"");
    for &c in b {
        match c {
            b'"' => s.push_str("\\\""),
            b'\\' => s.push_str("\\\\"),
            32..=126 => s.push(c as char),
            _ => write!(s, "\\x{c:02x}").unwrap(),
        }
    }
    s.push('"');
    s
}

/// `text` as `json:encode` writes a string.
fn escaped(text: &[u8]) -> Vec<u8> {
    let mut o = vec![b'"'];
    for &c in text {
        match c {
            b'"' => o.extend_from_slice(b"\\\""),
            b'\\' => o.extend_from_slice(b"\\\\"),
            8 => o.extend_from_slice(b"\\b"),
            9 => o.extend_from_slice(b"\\t"),
            10 => o.extend_from_slice(b"\\n"),
            12 => o.extend_from_slice(b"\\f"),
            13 => o.extend_from_slice(b"\\r"),
            0..=31 => o.extend_from_slice(format!("\\u{c:04X}").as_bytes()),
            _ => o.push(c),
        }
    }
    o.push(b'"');
    o
}

/// What the runtime's `expected/1` says for a description.
fn expected(s: &Spec) -> String {
    match s {
        Spec::Int => "int".into(),
        Spec::Int64 => "int64".into(),
        Spec::Float => "float".into(),
        Spec::Bool => "bool".into(),
        Spec::Str => "string".into(),
        Spec::Null => "null".into(),
        Spec::List(_) => "array".into(),
        Spec::Struct(_) | Spec::Tagged(..) => "object".into(),
        Spec::Option(d) => format!("{} or null", expected(d)),
        Spec::Atoms(names) => names.iter().map(|n| String::from_utf8_lossy(&escaped(n.as_bytes())).into_owned()).collect::<Vec<_>>().join(" or "),
        Spec::Union(ds) => ds.iter().map(expected).collect::<Vec<_>>().join(" or "),
        Spec::Rec(_, d) | Spec::Check(d, _) => expected(d),
        Spec::Ref(_, _, e) => e.clone(),
    }
}

/// The runtime's `kinds/1`: 0 null, 1 bool, 2 integer, 3 float, 4 string,
/// 5 array, 6 object.
fn kinds(s: &Spec) -> Vec<u8> {
    match s {
        Spec::Int | Spec::Int64 => vec![2],
        Spec::Float => vec![3, 2],
        Spec::Bool => vec![1],
        Spec::Str | Spec::Atoms(_) => vec![4],
        Spec::Null => vec![0],
        Spec::List(_) => vec![5],
        Spec::Struct(_) | Spec::Tagged(..) => vec![6],
        Spec::Option(d) => {
            let mut k = kinds(d);
            k.push(0);
            k
        }
        Spec::Union(ds) => ds.iter().flat_map(kinds).collect(),
        Spec::Rec(_, d) | Spec::Check(d, _) => kinds(d),
        Spec::Ref(_, k, _) => k.clone(),
    }
}

/// The structs among a union type's members (with their places), which a
/// `Spec::Tagged` describes in this order.
fn struct_members(t: &Type) -> Vec<(usize, Type)> {
    members(t).into_iter().enumerate().filter(|(_, m)| matches!(m, Type::Struct(..))).collect()
}

/// The members of a union type, paired with its description's: atom
/// literals (but `#null`) are one member, and so are several structs; the
/// others follow in order.
fn union_members(ds: &[Spec], t: &Type) -> Vec<(Spec, Type)> {
    let ms = members(t);
    let tagged = ds.iter().any(|d| matches!(d, Spec::Tagged(..)));
    let others: Vec<Type> = ms.iter().filter(|m| !matches!(m, Type::AtomLit(a) if a != "null") && !(tagged && matches!(m, Type::Struct(..)))).cloned().collect();
    let mut k = 0;
    ds.iter()
        .map(|d| match d {
            Spec::Atoms(_) | Spec::Tagged(..) => (d.clone(), t.clone()),
            _ => {
                let m = others[k].clone();
                k += 1;
                (d.clone(), m)
            }
        })
        .collect()
}

/// The ok member of an `Option` type.
fn option_inner(t: &Type) -> Type {
    members(t)
        .into_iter()
        .find_map(|m| match m {
            Type::Tuple(ts) if ts.len() == 2 && ts[0] == Type::AtomLit("ok".into()) => Some(ts[1].clone()),
            _ => None,
        })
        .expect("an Option")
}

fn some(code: &str, inner: &Type, t: &Type) -> String {
    let tt = Type::Tuple(vec![Type::AtomLit("ok".into()), inner.clone()]);
    conv(&format!("{}({}, {code})", rust_type(&tt), rust_type(&Type::AtomLit("ok".into()))), &tt, t)
}

fn none(t: &Type) -> String {
    let n = Type::AtomLit("none".into());
    conv(&rust_type(&n), &n, t)
}

/// Is a field of this type an `Option` (missing is `#none`)?
fn is_option(t: &Type) -> bool {
    let t = if matches!(t, Type::Rec(..)) { unfold(t) } else { t.clone() };
    let ms = members(&t);
    ms.len() == 2 && ms.contains(&Type::AtomLit("none".into())) && ms.iter().any(|m| matches!(m, Type::Tuple(ts) if ts.len() == 2 && ts[0] == Type::AtomLit("ok".into())))
}

fn fresh() -> usize {
    crate::rusttypes::fresh()
}

/// How the code being written makes the value of a field default.
pub type Gen<'a> = &'a dyn Fn(&Expr) -> String;

/// Code of type `Result<T, Box<JErr>>` (with `?` for `Fb`) reading `j` (a
/// `&J`) as a `t` described by `s`; `path` is in scope.
fn read(s: &Spec, t: &Type, j: &str, gen: Gen) -> Result<String, String> {
    let fail = |exp: &str| format!("jfail(path, {}, {j})", lit(exp.as_bytes()));
    Ok(match s {
        Spec::Int => format!("match {j} {{ J::Int(i) => Ok(*i), J::Big(_) => return Err(Fb::Overflow), _ => {} }}", fail("int")),
        Spec::Int64 => format!(
            "match {j} {{ J::Int(i) => Ok(*i), J::Big(_) => Err(jerr(path, b\"int64\", b\"a number out of its range\".to_vec())), _ => {} }}",
            fail("int64")
        ),
        Spec::Float => format!(
            "match {j} {{ J::Float(x) => Ok(*x), J::Int(i) if i.unsigned_abs() <= 1 << 53 => Ok(*i as f64), J::Int(_) | J::Big(_) => return Err(Fb::Overflow), _ => {} }}",
            fail("float")
        ),
        Spec::Bool => format!("match {j} {{ J::Bool(b) => Ok(*b), _ => {} }}", fail("bool")),
        Spec::Str => format!("match {j} {{ J::Str(x) => Ok(x.clone()), _ => {} }}", fail("string")),
        Spec::Null => format!("match {j} {{ J::Null => Ok({}), _ => {} }}", conv(&rust_type(&Type::AtomLit("null".into())), &Type::AtomLit("null".into()), t), fail("null")),
        Spec::List(d) => {
            let et = match t {
                Type::List(e) => (**e).clone(),
                _ => return Err(format!("a list for {t}")),
            };
            let (l, x, v) = (format!("'n{}", fresh()), format!("x{}", fresh()), format!("v{}", fresh()));
            format!(
                "match {j} {{ J::Arr(xs) => {l}: {{ let mut {v}: Vec<{}> = Vec::with_capacity(xs.len()); for (k, {x}) in xs.iter().enumerate() {{ path.push(Seg::I(k)); let r = {}; path.pop(); match r {{ Ok(y) => {v}.push(y), Err(e) => break {l} Err(e) }} }} Ok(<{}>::from_vec({v})) }}, _ => {} }}",
                rust_type(&et),
                read(d, &et, &x, gen)?,
                rust_type(t),
                fail("array")
            )
        }
        Spec::Option(d) => {
            let inner = option_inner(t);
            format!(
                "match {j} {{ J::Null => Ok({}), _ => match {} {{ Ok(x) => Ok({}), Err(mut e) => {{ if e.path.len() == path.len() && !e.broken {{ e.expected = &{}[..]; }} Err(e) }} }} }}",
                none(t),
                read(d, &inner, j, gen)?,
                some("x", &inner, t),
                lit(expected(s).as_bytes())
            )
        }
        // The rules hold for the value in an `Option`, where there is one.
        Spec::Check(d, rules) => match &**d {
            Spec::Option(inner) => {
                let checked = Spec::Option(Box::new(Spec::Check(inner.clone(), rules.clone())));
                read(&checked, t, j, gen)?
            }
            _ => {
                let (l, x) = (format!("'n{}", fresh()), format!("x{}", fresh()));
                let mut code = format!("{l}: {{ let {x} = match {} {{ Ok(y) => y, Err(e) => break {l} Err(e) }}; ", read(d, t, j, gen)?);
                for r in rules {
                    if let Some(call) = &r.own {
                        write!(code, "{{ let c = {}; cx.tick(depth)?; if !(c.0.0)(cx, depth + 1, {x}.clone())? {{ break {l} Err(jbroken(path, b\"\", c.1.bytes().to_vec())); }} }} ", gen(call)).unwrap();
                        continue;
                    }
                    let (value, found) = match &**d {
                        Spec::Str if r.length => (format!("jlength({x}.bytes())?"), "n.to_string()"),
                        _ if r.length => (format!("{x}.len() as i64"), "n.to_string()"),
                        Spec::Float => (x.clone(), "erl_float(n)"),
                        _ => (x.clone(), "n.to_string()"),
                    };
                    // Most strings need no counting (`jcounts`).
                    let when = match &**d {
                        Spec::Str if r.length => format!("if jcounts({x}.bytes(), {}, {}) ", r.op == ">=", r.bound),
                        _ => String::new(),
                    };
                    write!(code, "{when}{{ let n = {value}; if !(n {} {}) {{ break {l} Err(jbroken(path, {}, {found}.into_bytes())); }} }} ", r.op, r.bound, lit(r.text.as_bytes())).unwrap();
                }
                write!(code, "Ok({x}) }}").unwrap();
                code
            }
        },
        Spec::Atoms(names) => {
            let mut arms = String::new();
            for n in names {
                let a = Type::AtomLit(n.clone());
                write!(arms, "{} => Ok({}), ", lit(n.as_bytes()), conv(&rust_type(&a), &a, t)).unwrap();
            }
            format!(
                "match {j} {{ J::Str(x) => match x.bytes() {{ {arms}b => Err(jerr(path, {}, [&b\"\\\"\"[..], b, &b\"\\\"\"[..]].concat())) }}, _ => {} }}",
                lit(expected(s).as_bytes()),
                fail(&expected(s))
            )
        }
        Spec::Struct(fields) => {
            let fs = crate::rusttypes::fields(t);
            let l = format!("'n{}", fresh());
            let mut code = format!("match {j} {{ J::Obj(kv) => {l}: {{ cx.charge(kv.len() * {})?; ", fields.len().max(1));
            let mut names = Vec::new();
            for f in fields {
                if f.tag {
                    let x = format!("x{}", fresh());
                    write!(
                        code,
                        "match jfind(kv, {key}) {{ Some({x}) => {{ path.push(Seg::K(Str::lit({key}))); let r = {}; path.pop(); if let Err(e) = r {{ break {l} Err(e) }} }} None => {{ path.push(Seg::K(Str::lit({key}))); let e = jerr(path, {}, b\"nothing (the field is missing)\".to_vec()); path.pop(); break {l} Err(e) }} }} ",
                        read(&f.spec, &Type::AtomLit(f.name.clone()), &x, gen)?,
                        lit(expected(&f.spec).as_bytes()),
                        key = lit(f.key.as_bytes()),
                    )
                    .unwrap();
                    continue;
                }
                let ft = fs.iter().find(|(n, _)| *n == f.name).map(|(_, t)| t.clone()).ok_or(format!("a field `{}`", f.name))?;
                let x = format!("x{}", fresh());
                let key = format!("Seg::K(Str::lit({}))", lit(f.key.as_bytes()));
                let missing = match &f.default {
                    Some(d) => conv(&gen(d), d.ty.as_ref().expect("typed"), &ft),
                    None if is_option(&ft) => none(&ft),
                    None => format!(
                        "{{ path.push({key}); let e = jerr(path, {}, b\"nothing (the field is missing)\".to_vec()); path.pop(); break {l} Err(e) }}",
                        lit(expected(&f.spec).as_bytes())
                    ),
                };
                write!(
                    code,
                    "let f_{} = match jfind(kv, {}) {{ Some({x}) => {{ path.push({key}); let r = {}; path.pop(); match r {{ Ok(y) => y, Err(e) => break {l} Err(e) }} }} None => {missing} }}; ",
                    f.name,
                    lit(f.key.as_bytes()),
                    read(&f.spec, &ft, &x, gen)?
                )
                .unwrap();
                names.push(format!("f_{}", f.name));
            }
            write!(code, "Ok({} {{ {} }}) }}, _ => {} }}", rust_type(t), names.join(", "), fail("object")).unwrap();
            code
        }
        Spec::Tagged(key, ds) => {
            let key = lit(key.as_bytes());
            let wanted = lit(ds.iter().map(|(tag, _)| String::from_utf8_lossy(&escaped(tag.as_bytes())).into_owned()).collect::<Vec<_>>().join(" or ").as_bytes());
            let mut arms = String::new();
            for ((tag, d), (_, m)) in ds.iter().zip(struct_members(t)) {
                write!(arms, "{} => match {} {{ Ok(x) => Ok({}), Err(e) => Err(e) }}, ", lit(tag.as_bytes()), read(d, &m, j, gen)?, conv("x", &m, t)).unwrap();
            }
            let wrong = |found: &str| format!("{{ path.push(Seg::K(Str::lit({key}))); let e = jerr(path, {wanted}, {found}); path.pop(); Err(e) }}");
            format!(
                "match {j} {{ J::Obj(kv) => match jfind(kv, {key}) {{ Some(J::Str(x)) => match x.bytes() {{ {arms}b => {} }}, Some(y) => {}, None => {} }}, _ => {} }}",
                wrong("[&b\"\\\"\"[..], b, &b\"\\\"\"[..]].concat()"),
                wrong("y.found().to_vec()"),
                wrong("b\"nothing (the field is missing)\".to_vec()"),
                fail("object")
            )
        }
        Spec::Union(ds) => {
            let pairs = union_members(ds, t);
            let mut arms = String::new();
            for kind in 0u8..7 {
                let pick = pairs.iter().position(|(d, _)| kinds(d).first() == Some(&kind)).or_else(|| pairs.iter().position(|(d, _)| kinds(d).contains(&kind)));
                if let Some(k) = pick {
                    let (d, m) = &pairs[k];
                    let value = if matches!(d, Spec::Atoms(_) | Spec::Tagged(..)) { "x".to_string() } else { conv("x", m, t) };
                    write!(arms, "{kind} => match {} {{ Ok(x) => Ok({value}), Err(e) => Err(e) }}, ", read(d, m, j, gen)?).unwrap();
                }
            }
            format!("match ({j}).kind() {{ {arms}_ => {} }}", fail(&expected(s)))
        }
        Spec::Rec(_, d) => {
            let name = rust_type(t);
            let f = format!("jr_{name}");
            if REG.with(|r| r.borrow_mut().done.insert(f.clone())) {
                let (inner, body) = match t {
                    Type::Rec(..) => {
                        let u = unfold(t);
                        let body = read(d, &u, "j", gen)?;
                        (u, body)
                    }
                    _ => (t.clone(), read(d, t, "j", gen)?),
                };
                let value = if matches!(t, Type::Rec(..)) { conv("x", &inner, t) } else { "x".into() };
                let code = format!(
                    "\nfn {f}(cx: &mut Cx, depth: u32, j: &J, path: &mut Vec<Seg>) -> R<Result<{name}, Box<JErr>>> {{\n    jdepth(cx, depth)?;\n    Ok(match {body} {{ Ok(x) => Ok({value}), Err(e) => Err(e) }})\n}}\n"
                );
                REG.with(|r| r.borrow_mut().fns.push_str(&code));
            }
            format!("{f}(cx, depth + 1, {j}, path)?")
        }
        Spec::Ref(..) => {
            // The function of the type this refers to (written, or being
            // written, by its `rec`).
            format!("jr_{}(cx, depth + 1, {j}, path)?", rust_type(t))
        }
    })
}

/// Code (statements) writing `v` (an expression of type `&T`) of type `t`
/// described by `s` to `o` (a `Vec<u8>`).
fn write(s: &Spec, t: &Type, v: &str) -> Result<String, String> {
    Ok(match s {
        Spec::Int | Spec::Int64 => format!("o.extend_from_slice(({v}).to_string().as_bytes());"),
        Spec::Float => format!("erl_float_to(o, *{v});"),
        Spec::Bool => format!("o.extend_from_slice(if *{v} {{ b\"true\" }} else {{ b\"false\" }});"),
        Spec::Str => format!("jstr(cx, o, ({v}).bytes())?;"),
        Spec::Null => "o.extend_from_slice(b\"null\");".into(),
        Spec::Check(d, _) => write(d, t, v)?,
        Spec::List(d) => {
            let et = match t {
                Type::List(e) => (**e).clone(),
                _ => return Err(format!("a list for {t}")),
            };
            let x = format!("x{}", fresh());
            format!(
                "{{ let xs = {v}; cx.charge(xs.len() * 8)?; o.push(b'['); for (k, {x}) in xs.iter().enumerate() {{ if k > 0 {{ o.push(b','); }} {} }} o.push(b']'); }}",
                write(d, &et, &x)?
            )
        }
        Spec::Option(d) => {
            let inner = option_inner(t);
            let ms = members(t);
            let mut arms = String::new();
            for (i, m) in ms.iter().enumerate() {
                if *m == Type::AtomLit("none".into()) {
                    write!(arms, "{}(_) => o.extend_from_slice(b\"null\"), ", crate::rusttypes::variant(t, i)).unwrap();
                } else {
                    write!(arms, "{}(x) => {{ {} }} ", crate::rusttypes::variant(t, i), write(d, &inner, "&x.1")?).unwrap();
                }
            }
            format!("match {v} {{ {arms}}}")
        }
        Spec::Atoms(_) => match t {
            Type::AtomLit(a) => format!("o.extend_from_slice({});", lit(&escaped(a.as_bytes()))),
            _ => {
                let mut arms = String::new();
                for (i, m) in members(t).iter().enumerate() {
                    if let Type::AtomLit(a) = m {
                        write!(arms, "{}(_) => o.extend_from_slice({}), ", crate::rusttypes::variant(t, i), lit(&escaped(a.as_bytes()))).unwrap();
                    }
                }
                format!("match {v} {{ {arms}}}")
            }
        },
        Spec::Struct(fields) => {
            let fs = crate::rusttypes::fields(t);
            let mut code = format!("{{ let s = {v}; ");
            if fields.is_empty() {
                code.push_str("let _ = s; o.extend_from_slice(b\"{}\"); }");
                return Ok(code);
            }
            for (k, f) in fields.iter().enumerate() {
                if f.tag {
                    let mut head = b"{".to_vec();
                    head.extend(escaped(f.key.as_bytes()));
                    head.push(b':');
                    head.extend(escaped(f.name.as_bytes()));
                    write!(code, "let _ = s; o.extend_from_slice({}); ", lit(&head)).unwrap();
                    continue;
                }
                let ft = fs.iter().find(|(n, _)| *n == f.name).map(|(_, t)| t.clone()).ok_or(format!("a field `{}`", f.name))?;
                let mut head = if k == 0 { b"{".to_vec() } else { b",".to_vec() };
                head.extend(escaped(f.key.as_bytes()));
                head.push(b':');
                write!(code, "o.extend_from_slice({}); {} ", lit(&head), write(&f.spec, &ft, &format!("&s.f_{}", f.name))?).unwrap();
            }
            code.push_str("o.push(b'}'); }");
            code
        }
        Spec::Tagged(_, ds) => {
            let mut arms = String::new();
            for ((_, d), (i, m)) in ds.iter().zip(struct_members(t)) {
                write!(arms, "{}(x) => {{ {} }} ", crate::rusttypes::variant(t, i), write(d, &m, "x")?).unwrap();
            }
            format!("match {v} {{ {arms}}}")
        }
        Spec::Union(ds) => {
            let pairs = union_members(ds, t);
            let ms = members(t);
            let tagged = ds.iter().find_map(|d| if let Spec::Tagged(_, ds) = d { Some(ds) } else { None });
            let others: Vec<usize> = (0..ms.len()).filter(|&i| !matches!(&ms[i], Type::AtomLit(a) if a != "null") && !(tagged.is_some() && matches!(ms[i], Type::Struct(..)))).collect();
            let mut arms = String::new();
            for (i, m) in ms.iter().enumerate() {
                let body = match m {
                    Type::AtomLit(a) if a != "null" => format!("o.extend_from_slice({});", lit(&escaped(a.as_bytes()))),
                    Type::Struct(..) if tagged.is_some() => {
                        let k = struct_members(t).iter().position(|(at, _)| *at == i).expect("a struct");
                        write(&tagged.expect("structs")[k].1, m, "x")?
                    }
                    _ => {
                        let k = others.iter().position(|&o| o == i).expect("a member");
                        let (d, mt) = pairs.iter().filter(|(d, _)| !matches!(d, Spec::Atoms(_) | Spec::Tagged(..))).nth(k).expect("a member").clone();
                        write(&d, &mt, "x")?
                    }
                };
                write!(arms, "{}(x) => {{ let _ = &x; {body} }} ", crate::rusttypes::variant(t, i)).unwrap();
            }
            format!("match {v} {{ {arms}}}")
        }
        Spec::Rec(_, d) => {
            let name = rust_type(t);
            let f = format!("jw_{name}");
            if REG.with(|r| r.borrow_mut().done.insert(f.clone())) {
                let body = match t {
                    Type::Rec(..) => write(d, &unfold(t), "&*v.0")?,
                    _ => write(d, t, "v")?,
                };
                let code = format!("\nfn {f}(cx: &mut Cx, depth: u32, v: &{name}, o: &mut Vec<u8>) -> R<()> {{\n    jdepth(cx, depth)?;\n    {body}\n    Ok(())\n}}\n");
                REG.with(|r| r.borrow_mut().fns.push_str(&code));
            }
            format!("jw_{name}(cx, depth + 1, {v}, o)?;")
        }
        Spec::Ref(..) => format!("jw_{}(cx, depth + 1, {v}, o)?;", rust_type(t)),
    })
}

/// `Json.decode<T>(text)`: `text` is the code of the text, `ret` the type
/// of the call (`Result<T, string>`).
pub fn decode(text: &str, spec_expr: &Expr, ret: &Type, gen: Gen) -> Result<String, String> {
    REG.with(|r| r.borrow_mut().used = true);
    let s = spec_of(spec_expr)?;
    let target = members(ret)
        .into_iter()
        .find_map(|m| match m {
            Type::Tuple(ts) if ts.len() == 2 && ts[0] == Type::AtomLit("ok".into()) => Some(ts[1].clone()),
            _ => None,
        })
        .ok_or("a Result")?;
    let ok_t = Type::Tuple(vec![Type::AtomLit("ok".into()), target.clone()]);
    let err_t = Type::Tuple(vec![Type::AtomLit("error".into()), Type::String]);
    let ok = conv(&format!("{}({}, x)", rust_type(&ok_t), rust_type(&Type::AtomLit("ok".into()))), &ok_t, ret);
    let bad = conv(&format!("{}({}, Str::from_vec(m))", rust_type(&err_t), rust_type(&Type::AtomLit("error".into()))), &err_t, ret);
    let body = read(&s, &target, "&j", gen)?;
    Ok(format!(
        "{{ let text = {text}; match jparse(cx, &text)? {{ Err(m) => {bad}, Ok(j) => {{ let path: &mut Vec<Seg> = &mut Vec::new(); match {body} {{ Ok(x) => {ok}, Err(e) => {{ let m = jmessage(&e); {bad} }} }} }} }} }}"
    ))
}

/// `Json.encode(value)`: `value` is the code of the value, of type `t`.
pub fn encode(value: &str, spec_expr: &Expr, t: &Type) -> Result<String, String> {
    REG.with(|r| r.borrow_mut().used = true);
    let s = spec_of(spec_expr)?;
    let body = write(&s, t, "&v")?;
    Ok(format!("{{ let v = {value}; let o: &mut Vec<u8> = &mut Vec::new(); {body} cx.charge(o.len())?; Str::from_vec(std::mem::take(o)) }}"))
}

/// The Rust copy of the JSON runtime: the parser, the errors and how
/// strings are written.
const RUNTIME: &str = r#"
/// A JSON value. `Big`: an integer past 64 bits (its digits).
enum J {
    Null,
    Bool(bool),
    Int(i64),
    Big(usize),
    Float(f64),
    Str(Str),
    Arr(Vec<J>),
    /// The keys in order, a key given twice too (the last one counts).
    Obj(Vec<(Str, J)>),
}

impl J {
    /// As the runtime's `kind/1`.
    fn kind(&self) -> u8 {
        match self {
            J::Null => 0,
            J::Bool(_) => 1,
            J::Int(_) | J::Big(_) => 2,
            J::Float(_) => 3,
            J::Str(_) => 4,
            J::Arr(_) => 5,
            J::Obj(_) => 6,
        }
    }
    /// As the runtime's `found/1`.
    fn found(&self) -> &'static [u8] {
        match self {
            J::Null => b"null",
            J::Bool(_) => b"bool",
            J::Int(_) | J::Big(_) => b"int",
            J::Float(_) => b"float",
            J::Str(_) => b"string",
            J::Arr(_) => b"array",
            J::Obj(_) => b"object",
        }
    }
}

/// A reading or writing function's call: past the depth a value of a
/// recursive type can have in native code, the BEAM copy computes (on a
/// normal scheduler, a dirty one tries first).
fn jdepth(cx: &mut Cx, depth: u32) -> R<()> {
    if depth > 4 * REC_DEPTH {
        return Err(if cx.stop.is_none() { Fb::Limit } else { Fb::Overflow });
    }
    cx.tick(depth)
}

/// A step of the place of an error: a key or an index.
#[derive(Clone)]
enum Seg {
    K(Str),
    I(usize),
}

struct JErr {
    path: Vec<Seg>,
    expected: &'static [u8],
    found: Vec<u8>,
    /// The type is right, but a rule of the field's annotations is broken.
    /// With nothing expected, `found` is the message of a `Json.Check`.
    broken: bool,
}

fn jerr(path: &[Seg], expected: &'static [u8], found: Vec<u8>) -> Box<JErr> {
    Box::new(JErr { path: path.to_vec(), expected, found, broken: false })
}

fn jbroken(path: &[Seg], expected: &'static [u8], found: Vec<u8>) -> Box<JErr> {
    Box::new(JErr { path: path.to_vec(), expected, found, broken: true })
}

/// Whether a length check must count graphemes. A text has at most one for
/// each byte, and one that is not empty has at least one, so a text of at
/// most `bound` bytes is short enough, and any but `""` long enough for 1.
fn jcounts(b: &[u8], min: bool, bound: i64) -> bool {
    if min {
        bound > 1 || (bound == 1 && b.is_empty())
    } else {
        b.len() as i64 > bound
    }
}

/// `String.length`: graphemes, one for each byte of ASCII text (but `\r\n`);
/// the BEAM copy counts those of other texts.
fn jlength(b: &[u8]) -> R<i64> {
    if b.is_ascii() && !b.contains(&b'\r') {
        Ok(b.len() as i64)
    } else {
        Err(Fb::Overflow)
    }
}

fn jfail<T>(path: &[Seg], expected: &'static [u8], j: &J) -> Result<T, Box<JErr>> {
    Err(jerr(path, expected, j.found().to_vec()))
}

/// The value of a key (the last one, as a map from the keys keeps).
fn jfind<'a>(kv: &'a [(Str, J)], key: &[u8]) -> Option<&'a J> {
    kv.iter().rev().find(|(k, _)| k.bytes() == key).map(|(_, v)| v)
}

/// A key as the runtime's `place/1` writes it: a name as it is (the
/// pattern's `$` also takes a last newline), others as JSON text.
fn jname(b: &[u8]) -> bool {
    let b = b.strip_suffix(b"\n").unwrap_or(b);
    !b.is_empty() && (b[0].is_ascii_alphabetic() || b[0] == b'_') && b.iter().all(|c| c.is_ascii_alphanumeric() || *c == b'_')
}

/// `[2].age: expected int, found string`.
fn jmessage(e: &JErr) -> Vec<u8> {
    let mut o = Vec::new();
    for (k, s) in e.path.iter().enumerate() {
        match s {
            Seg::I(i) => {
                o.push(b'[');
                o.extend_from_slice(i.to_string().as_bytes());
                o.push(b']');
            }
            Seg::K(key) if jname(key.bytes()) => {
                if k > 0 {
                    o.push(b'.');
                }
                o.extend_from_slice(key.bytes());
            }
            Seg::K(key) => {
                o.push(b'[');
                jescape(&mut o, key.bytes());
                o.push(b']');
            }
        }
    }
    if !e.path.is_empty() {
        o.extend_from_slice(b": ");
    }
    if e.broken && e.expected.is_empty() {
        o.extend_from_slice(&e.found);
        return o;
    }
    o.extend_from_slice(b"expected ");
    o.extend_from_slice(e.expected);
    o.extend_from_slice(b", found ");
    o.extend_from_slice(&e.found);
    o
}

/// A string as `json:encode` writes it (valid UTF-8).
fn jescape(o: &mut Vec<u8>, b: &[u8]) {
    o.push(b'"');
    for &c in b {
        match c {
            b'"' => o.extend_from_slice(b"\\\""),
            b'\\' => o.extend_from_slice(b"\\\\"),
            8 => o.extend_from_slice(b"\\b"),
            9 => o.extend_from_slice(b"\\t"),
            10 => o.extend_from_slice(b"\\n"),
            12 => o.extend_from_slice(b"\\f"),
            13 => o.extend_from_slice(b"\\r"),
            0..=31 => {
                o.extend_from_slice(b"\\u00");
                o.push(b"0123456789ABCDEF"[(c >> 4) as usize]);
                o.push(b"0123456789ABCDEF"[(c & 15) as usize]);
            }
            _ => o.push(c),
        }
    }
    o.push(b'"');
}

/// Writes a string; one that is not UTF-8 makes the BEAM raise (it computes).
fn jstr(cx: &mut Cx, o: &mut Vec<u8>, b: &[u8]) -> R<()> {
    cx.charge(b.len() * 2)?;
    if std::str::from_utf8(b).is_err() {
        return Err(Fb::Overflow);
    }
    jescape(o, b);
    Ok(())
}

/// How a text is not JSON (`json:decode/3`'s errors).
enum JBad {
    End,
    Byte(u8),
    Seq(Vec<u8>),
    /// Not only blanks after the value.
    After,
}

fn jbad_text(e: JBad) -> Vec<u8> {
    let mut o = b"invalid JSON: ".to_vec();
    match e {
        JBad::End => o.extend_from_slice(b"the text ends before the value does"),
        JBad::Byte(c) if (32..127).contains(&c) => {
            o.extend_from_slice(b"unexpected `");
            o.push(c);
            o.push(b'`');
        }
        JBad::Byte(c) => o.extend_from_slice(format!("unexpected byte {c}").as_bytes()),
        JBad::Seq(s) => {
            o.extend_from_slice(b"unexpected `");
            o.extend_from_slice(&s);
            o.push(b'`');
        }
        JBad::After => o.extend_from_slice(b"text after the value"),
    }
    o
}

fn jws(c: u8) -> bool {
    c == b' ' || c == b'\t' || c == b'\n' || c == b'\r'
}

fn jhex(b: &[u8]) -> Option<u32> {
    let mut n = 0u32;
    for &c in b {
        let d = match c {
            b'0'..=b'9' => c - b'0',
            b'a'..=b'f' => c - b'a' + 10,
            b'A'..=b'F' => c - b'A' + 10,
            _ => return None,
        };
        n = n * 16 + d as u32;
    }
    Some(n)
}

fn jutf8(v: &mut Vec<u8>, cp: u32) {
    let mut buf = [0u8; 4];
    v.extend_from_slice(char::from_u32(cp).expect("a character").encode_utf8(&mut buf).as_bytes());
}

/// A float as `binary_to_float` reads one (an infinite one it does not).
fn jfloat(t: &[u8]) -> Option<f64> {
    let x: f64 = std::str::from_utf8(t).ok()?.parse().ok()?;
    if x.is_finite() { Some(x) } else { None }
}

enum JFrame {
    Arr(Vec<J>),
    Obj(Vec<(Str, J)>, Option<Str>),
}

/// `json:unexpected/8`: the text ends inside what it needs, or the byte at
/// `at` is wrong.
fn junexpected(b: &[u8], at: usize, more: usize) -> JBad {
    if b.len() <= at + more { JBad::End } else { JBad::Byte(b[at]) }
}

/// A string from `start` (after its `"`): the string and where it ends.
fn jstring(text: &Str, start: usize) -> Result<(Str, usize), JBad> {
    let b = text.bytes();
    let n = b.len();
    let mut p = start;
    let mut seg = start;
    let mut acc: Option<Vec<u8>> = None;
    loop {
        let Some(&c) = b.get(p) else { return Err(JBad::End) };
        match c {
            b'"' => {
                let s = match acc {
                    None => Str(text.bin().part(start, p - start)),
                    Some(mut v) => {
                        v.extend_from_slice(&b[seg..p]);
                        Str::from_vec(v)
                    }
                };
                return Ok((s, p + 1));
            }
            b'\\' => {
                let v = acc.get_or_insert_with(Vec::new);
                v.extend_from_slice(&b[seg..p]);
                let Some(&e) = b.get(p + 1) else { return Err(JBad::End) };
                let plain = match e {
                    b'b' => Some(8),
                    b'f' => Some(12),
                    b'n' => Some(10),
                    b'r' => Some(13),
                    b't' => Some(9),
                    b'"' | b'\\' | b'/' => Some(e),
                    b'u' => None,
                    _ => return Err(JBad::Byte(e)),
                };
                if let Some(x) = plain {
                    v.push(x);
                    p += 2;
                } else {
                    if n < p + 6 {
                        return Err(JBad::End);
                    }
                    let Some(cp) = jhex(&b[p + 2..p + 6]) else { return Err(JBad::Seq(b[p..p + 6].to_vec())) };
                    if (0xD800..=0xDBFF).contains(&cp) {
                        if !(n >= p + 12 && b[p + 6] == b'\\' && b[p + 7] == b'u') {
                            return Err(junexpected(b, p + 6, 5));
                        }
                        match jhex(&b[p + 8..p + 12]) {
                            Some(lo) if (0xDC00..=0xDFFF).contains(&lo) => {
                                jutf8(v, 0x10000 + ((cp & 0x3FF) << 10) + (lo & 0x3FF));
                                p += 12;
                            }
                            _ => return Err(JBad::Seq(b[p..p + 12].to_vec())),
                        }
                    } else if (0xDC00..=0xDFFF).contains(&cp) {
                        return Err(JBad::Seq(b[p..p + 6].to_vec()));
                    } else {
                        jutf8(v, cp);
                        p += 6;
                    }
                }
                seg = p;
            }
            32..=127 => p += 1,
            0..=31 => return Err(JBad::Byte(c)),
            _ => {
                // UTF-8: the byte where it stops being UTF-8.
                let (len, lo, hi) = match c {
                    0xC2..=0xDF => (2, 0x80, 0xBF),
                    0xE0 => (3, 0xA0, 0xBF),
                    0xE1..=0xEC | 0xEE..=0xEF => (3, 0x80, 0xBF),
                    0xED => (3, 0x80, 0x9F),
                    0xF0 => (4, 0x90, 0xBF),
                    0xF1..=0xF3 => (4, 0x80, 0xBF),
                    0xF4 => (4, 0x80, 0x8F),
                    _ => return Err(JBad::Byte(c)),
                };
                for k in 1..len {
                    let Some(&x) = b.get(p + k) else { return Err(JBad::End) };
                    let (l, h) = if k == 1 { (lo, hi) } else { (0x80, 0xBF) };
                    if x < l || x > h {
                        return Err(JBad::Byte(x));
                    }
                }
                p += len;
            }
        }
    }
}

/// `json:decode/3` with the runtime's checks: the value, or the text of the
/// error. Charges for the text; nesting past the native limits leaves the
/// text to a dirty scheduler or to the BEAM copy.
fn jparse(cx: &mut Cx, text: &Str) -> R<Result<J, Vec<u8>>> {
    cx.charge(text.len() * 4)?;
    let limit = if cx.stop.is_none() { 256 } else { 100_000 };
    Ok(jparse_in(text, limit)?.map_err(jbad_text))
}

fn jparse_in(text: &Str, limit: usize) -> R<Result<J, JBad>> {
    let b = text.bytes();
    let n = b.len();
    let mut st: Vec<JFrame> = Vec::new();
    let mut i = 0usize;
    macro_rules! bad {
        ($e:expr) => {
            return Ok(Err($e))
        };
    }
    // A number that reaches the end of the text: the whole text at the top,
    // a missing end inside an array or object.
    macro_rules! at_end {
        ($v:expr) => {{
            if st.is_empty() {
                return Ok(Ok($v));
            }
            bad!(JBad::End)
        }};
    }
    'value: loop {
        // A value at `i`.
        while i < n && jws(b[i]) {
            i += 1;
        }
        let mut v: J = match b.get(i) {
            None => bad!(JBad::End),
            Some(b'0' | b'1'..=b'9' | b'-') => {
                let s = i;
                let (zero, mut len) = match (b[i], b.get(i + 1)) {
                    (b'0', _) => (true, 1),
                    (b'-', Some(b'0')) => (true, 2),
                    (b'-', Some(b'1'..=b'9')) => (false, 2),
                    (b'-', _) => bad!(junexpected(b, s + 1, 0)),
                    _ => (false, 1),
                };
                if !zero {
                    while matches!(b.get(s + len), Some(b'0'..=b'9')) {
                        len += 1;
                    }
                }
                let int = |len: usize| -> J {
                    if zero {
                        return J::Int(0);
                    }
                    if len > 1000 {
                        return J::Big(len);
                    }
                    match std::str::from_utf8(&b[s..s + len]).unwrap().parse::<i64>() {
                        Ok(x) => J::Int(x),
                        Err(_) => J::Big(len),
                    }
                };
                // The float's text, as the parser hands it to `binary_to_float`.
                let token: Vec<u8>;
                match b.get(s + len) {
                    Some(b'.') => {
                        len += 1;
                        if !matches!(b.get(s + len), Some(b'0'..=b'9')) {
                            bad!(junexpected(b, s + len, 0));
                        }
                        while matches!(b.get(s + len), Some(b'0'..=b'9')) {
                            len += 1;
                        }
                        if matches!(b.get(s + len), Some(b'e' | b'E')) {
                            len += 1;
                            if matches!(b.get(s + len), Some(b'+' | b'-')) {
                                len += 1;
                            }
                            if !matches!(b.get(s + len), Some(b'0'..=b'9')) {
                                bad!(junexpected(b, s + len, 0));
                            }
                            while matches!(b.get(s + len), Some(b'0'..=b'9')) {
                                len += 1;
                            }
                        }
                        token = b[s..s + len].to_vec();
                    }
                    Some(b'e' | b'E') => {
                        let prefix: &[u8] = if zero { b"0" } else { &b[s..s + len] };
                        len += 1;
                        let mut el = 0;
                        if matches!(b.get(s + len), Some(b'+' | b'-')) {
                            el = 1;
                            if !matches!(b.get(s + len + el), Some(b'0'..=b'9')) {
                                bad!(junexpected(b, s + len + el, 0));
                            }
                        } else if !matches!(b.get(s + len), Some(b'0'..=b'9')) {
                            bad!(junexpected(b, s + len, 0));
                        }
                        while matches!(b.get(s + len + el), Some(b'0'..=b'9')) {
                            el += 1;
                        }
                        let mut t = prefix.to_vec();
                        t.extend_from_slice(b".0e");
                        t.extend_from_slice(&b[s + len..s + len + el]);
                        token = t;
                        len += el;
                    }
                    None => at_end!(int(len)),
                    Some(_) => {
                        i = s + len;
                        token = Vec::new();
                    }
                }
                if token.is_empty() {
                    int(len)
                } else {
                    let x = if token.len() > 1000 { return Err(Fb::Overflow) } else { jfloat(&token) };
                    match x {
                        None => bad!(JBad::Seq(token)),
                        Some(x) if s + len == n => at_end!(J::Float(x)),
                        Some(x) => {
                            i = s + len;
                            J::Float(x)
                        }
                    }
                }
            }
            Some(b't') => {
                if b[i + 1..].starts_with(b"rue") {
                    i += 4;
                    J::Bool(true)
                } else {
                    bad!(junexpected(b, i + 1, 3))
                }
            }
            Some(b'f') => {
                if b[i + 1..].starts_with(b"alse") {
                    i += 5;
                    J::Bool(false)
                } else {
                    bad!(junexpected(b, i + 1, 4))
                }
            }
            Some(b'n') => {
                if b[i + 1..].starts_with(b"ull") {
                    i += 4;
                    J::Null
                } else {
                    bad!(junexpected(b, i + 1, 3))
                }
            }
            Some(b'"') => match jstring(text, i + 1) {
                Ok((s, end)) => {
                    i = end;
                    J::Str(s)
                }
                Err(e) => bad!(e),
            },
            Some(b'[') => {
                let mut len = 1;
                while i + len < n && jws(b[i + len]) {
                    len += 1;
                }
                match b.get(i + len) {
                    Some(b']') => {
                        i += len + 1;
                        J::Arr(Vec::new())
                    }
                    None => bad!(JBad::End),
                    Some(_) => {
                        if st.len() >= limit {
                            return Err(if limit == 256 { Fb::Limit } else { Fb::Overflow });
                        }
                        st.push(JFrame::Arr(Vec::new()));
                        i += len;
                        continue 'value;
                    }
                }
            }
            Some(b'{') => {
                let mut len = 1;
                while i + len < n && jws(b[i + len]) {
                    len += 1;
                }
                match b.get(i + len) {
                    Some(b'}') => {
                        i += len + 1;
                        J::Obj(Vec::new())
                    }
                    Some(b'"') => {
                        if st.len() >= limit {
                            return Err(if limit == 256 { Fb::Limit } else { Fb::Overflow });
                        }
                        let (key, end) = match jstring(text, i + len + 1) {
                            Ok(k) => k,
                            Err(e) => bad!(e),
                        };
                        i = end;
                        while i < n && jws(b[i]) {
                            i += 1;
                        }
                        match b.get(i) {
                            Some(b':') => i += 1,
                            None => bad!(JBad::End),
                            Some(&c) => bad!(JBad::Byte(c)),
                        }
                        st.push(JFrame::Obj(Vec::new(), Some(key)));
                        continue 'value;
                    }
                    None => bad!(JBad::End),
                    Some(&c) => bad!(JBad::Byte(c)),
                }
            }
            Some(&c) => bad!(JBad::Byte(c)),
        };
        // After a value: the array or object around it goes on or ends.
        loop {
            while i < n && jws(b[i]) {
                i += 1;
            }
            match st.last_mut() {
                None => {
                    if i == n {
                        return Ok(Ok(v));
                    }
                    bad!(JBad::After)
                }
                Some(JFrame::Arr(items)) => match b.get(i) {
                    Some(b']') => {
                        items.push(v);
                        let Some(JFrame::Arr(items)) = st.pop() else { unreachable!() };
                        v = J::Arr(items);
                        i += 1;
                    }
                    Some(b',') => {
                        items.push(v);
                        i += 1;
                        continue 'value;
                    }
                    None => bad!(JBad::End),
                    Some(&c) => bad!(JBad::Byte(c)),
                },
                Some(JFrame::Obj(entries, key)) => match b.get(i) {
                    Some(b'}') => {
                        entries.push((key.take().expect("a key"), v));
                        let Some(JFrame::Obj(entries, _)) = st.pop() else { unreachable!() };
                        v = J::Obj(entries);
                        i += 1;
                    }
                    Some(b',') => {
                        entries.push((key.take().expect("a key"), v));
                        i += 1;
                        while i < n && jws(b[i]) {
                            i += 1;
                        }
                        match b.get(i) {
                            Some(b'"') => {}
                            None => bad!(JBad::End),
                            Some(&c) => bad!(JBad::Byte(c)),
                        }
                        let (k, end) = match jstring(text, i + 1) {
                            Ok(k) => k,
                            Err(e) => bad!(e),
                        };
                        i = end;
                        while i < n && jws(b[i]) {
                            i += 1;
                        }
                        match b.get(i) {
                            Some(b':') => i += 1,
                            None => bad!(JBad::End),
                            Some(&c) => bad!(JBad::Byte(c)),
                        }
                        *key = Some(k);
                        continue 'value;
                    }
                    None => bad!(JBad::End),
                    Some(&c) => bad!(JBad::Byte(c)),
                },
            }
        }
    }
}
"#;
