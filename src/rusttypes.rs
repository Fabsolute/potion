//! Rust types for the values of pure functions (see [`crate::rustgen`]).
//!
//! Numbers and booleans are Rust numbers and booleans. The other types get a
//! Rust type of their own, written once per crate, with an `Encoder` and a
//! `Decoder` that read and write the BEAM term:
//!
//! - `atom` is `rustler::Atom`; an atom literal type (`#ok`) is a unit struct
//!   `L<n>`;
//! - a tuple is a tuple struct `T<n>(A, B)`;
//! - a union is an enum `U<n>` with a variant `V<i>` per member, in the
//!   order of [`Type::Union`];
//! - a struct is `S<n>` with a field `f_<name>` per field; the NIF reads
//!   and writes it as a tuple of its fields, in the order of the struct's
//!   definition (the Erlang wrapper converts, see [`holds_struct`]);
//! - a list is a `List<T>` of shared cells (the crate's header), so a copy
//!   and the rest of a list cost nothing;
//! - a recursive type is `R<n>(Arc<..>)` around its definition;
//! - a function type is `F<dyn Fn(&mut Cx, u32, A) -> R<B>>`: a shared
//!   closure, called with the depth of the call. It never crosses to the
//!   BEAM (see [`holds_fn`]);
//! - a `stream<T>` is such a closure without parameters, which gives its next
//!   element and the stream of the rest (see [`stream_step`]).
//!
//! Each has `Same` (`=:=`, with its hash) and `View` (the BEAM's term order,
//! for sorting).
//!
//! A value converts between types that fit each other with [`conv`] (`#ok`
//! into `atom`, a member into its union, a union into a larger one, and back
//! where the code has checked the member).

use std::cell::RefCell;
use std::collections::HashMap;
use std::fmt::Write;

use crate::ast::{Function, Module, StructField, Type};

#[derive(Default)]
struct Reg {
    names: HashMap<String, String>,
    defs: String,
    atoms: Vec<String>,
    atom_ids: HashMap<String, usize>,
    structs: HashMap<String, (Vec<String>, Vec<StructField>)>,
    fns: HashMap<(String, String), Function>,
    mono: Vec<(String, String, Vec<(String, Type)>)>,
    mono_ids: HashMap<String, usize>,
    counter: usize,
}

thread_local! {
    static REG: RefCell<Reg> = RefCell::new(Reg::default());
}

/// Starts a crate: the structs and functions of the program, for their types.
pub fn reset(program: &[&Module]) {
    REG.with(|r| {
        let mut r = r.borrow_mut();
        *r = Reg::default();
        for m in program {
            if let Some(fields) = &m.fields {
                r.structs.insert(m.name.clone(), (m.type_params.clone(), fields.clone()));
            }
            for f in &m.functions {
                r.fns.insert((m.name.clone(), f.name.clone()), f.clone());
            }
        }
    });
}

/// A function of the program.
pub fn function(module: &str, name: &str) -> Option<Function> {
    REG.with(|r| r.borrow().fns.get(&(module.to_string(), name.to_string())).cloned())
}

/// The definitions written so far (types and their encoders).
pub fn take_defs() -> String {
    REG.with(|r| std::mem::take(&mut r.borrow_mut().defs))
}

/// `a0 = "ok", a1 = "error", ...` for `rustler::atoms!`.
pub fn atom_list() -> String {
    REG.with(|r| r.borrow().atoms.iter().enumerate().map(|(i, a)| format!(", a{i} = {a:?}")).collect())
}

/// A fresh number, for names in generated code.
pub fn fresh() -> usize {
    REG.with(|r| {
        let mut r = r.borrow_mut();
        r.counter += 1;
        r.counter
    })
}

/// The Rust expression of the atom `name`.
pub fn atom(name: &str) -> String {
    REG.with(|r| {
        let mut r = r.borrow_mut();
        let n = r.atoms.len();
        let id = *r.atom_ids.entry(name.to_string()).or_insert(n);
        if id == n {
            r.atoms.push(name.to_string());
        }
        format!("atoms::a{id}()")
    })
}

/// The instance of a generic function for the type arguments `subst`: its
/// number (the Rust function is `<name>__m<n>`) and whether it is new.
pub fn mono(module: &str, name: &str, subst: Vec<(String, Type)>) -> usize {
    let key = format!("{module}.{name}{subst:?}");
    REG.with(|r| {
        let mut r = r.borrow_mut();
        if let Some(n) = r.mono_ids.get(&key) {
            return *n;
        }
        let n = r.mono.len();
        r.mono.push((module.to_string(), name.to_string(), subst));
        r.mono_ids.insert(key, n);
        n
    })
}

/// Instance `n` of a generic function, if there is one.
pub fn mono_at(n: usize) -> Option<(String, String, Vec<(String, Type)>)> {
    REG.with(|r| r.borrow().mono.get(n).cloned())
}

/// `int64` and `int` are both `i64`.
fn norm(t: &Type) -> Type {
    match t {
        Type::Int64 => Type::Int,
        Type::Tuple(ts) => Type::Tuple(ts.iter().map(norm).collect()),
        Type::Union(ts) => Type::Union(ts.iter().map(norm).collect()),
        Type::Struct(n, ts) => Type::Struct(n.clone(), ts.iter().map(norm).collect()),
        Type::Rec(n, ts) => Type::Rec(n.clone(), ts.iter().map(norm).collect()),
        Type::List(e) => Type::list(norm(e)),
        Type::Fn(ps, r) => Type::Fn(ps.iter().map(norm).collect(), Box::new(norm(r))),
        Type::Native(n, ts) => Type::Native(n.clone(), ts.iter().map(norm).collect()),
        t => t.clone(),
    }
}

/// What a `stream<T>` gives when asked for its next element, `Step<T>` of
/// lib/Stream.potion: `#done | (T, stream<T>)`. `None` for other types.
pub fn stream_step(t: &Type) -> Option<Type> {
    let e = stream_element(t)?;
    Some(Type::union(vec![Type::AtomLit("done".into()), Type::Tuple(vec![e.clone(), t.clone()])]).expect("an atom and a tuple"))
}

/// The `T` of a `stream<T>`.
pub fn stream_element(t: &Type) -> Option<&Type> {
    match t {
        Type::Native(n, ts) if n == "stream" => ts.first(),
        _ => None,
    }
}

/// Same Rust type.
pub fn same(a: &Type, b: &Type) -> bool {
    norm(a) == norm(b)
}

/// The fields of a struct type, with its type arguments in place.
pub fn fields(t: &Type) -> Vec<(String, Type)> {
    let Type::Struct(name, args) = t else { return Vec::new() };
    let (params, fields) = REG.with(|r| r.borrow().structs.get(name).cloned()).expect("a known struct");
    fields
        .iter()
        .map(|f| {
            let ty = f.ty.subst(&|v| params.iter().position(|p| p == v).and_then(|i| args.get(i).cloned())).unwrap_or_else(|_| f.ty.clone());
            (f.name.clone(), ty)
        })
        .collect()
}

/// Rust copies values of this type without `.clone()`.
pub fn is_copy(t: &Type) -> bool {
    match t {
        Type::Int | Type::Int64 | Type::Float | Type::Bool | Type::Void | Type::Atom | Type::AtomLit(_) => true,
        Type::Tuple(ts) | Type::Union(ts) => ts.iter().all(is_copy),
        Type::Struct(..) => fields(t).iter().all(|(_, t)| is_copy(t)),
        _ => false,
    }
}

/// Does the type hold a recursive type (`seen`: structs on the way)?
fn has_rec(t: &Type, seen: &mut Vec<String>) -> bool {
    match t {
        Type::Rec(..) => true,
        Type::Tuple(ts) | Type::Union(ts) => ts.iter().any(|m| has_rec(m, seen)),
        Type::List(e) => has_rec(e, seen),
        Type::Struct(n, _) => {
            if seen.contains(n) {
                return true;
            }
            seen.push(n.clone());
            let r = fields(t).iter().any(|(_, ft)| has_rec(ft, seen));
            seen.pop();
            r
        }
        _ => false,
    }
}

/// Does the type hold values that count how deep they nest: of a recursive
/// type, or functions?
pub fn holds_depth(t: &Type) -> bool {
    has_rec(t, &mut Vec::new()) || holds_fn(t)
}

/// A recursive type's definition (one level).
pub fn unfold(t: &Type) -> Type {
    t.unfold()
}

/// Does a value of type `t` hold a struct? Then the NIF does not read and
/// write it as BEAM code holds it: its structs are tuples of their fields
/// (see [`fields`] for the order), and each of its unions says which
/// member a value is, `{I, V}` (I from 0, in the order of
/// [`Type::Union`]), as a struct's tuple may look like another member. The
/// Erlang wrapper of a pure function converts its arguments, results and
/// a loop's round (`codegen`'s `nif_convert`); a value of any other type
/// goes as it is.
pub fn holds_struct(t: &Type) -> bool {
    fn go(t: &Type, seen: &mut Vec<Type>) -> bool {
        match t {
            Type::Struct(..) => true,
            Type::Tuple(ts) | Type::Union(ts) => ts.iter().any(|m| go(m, seen)),
            Type::List(e) => go(e, seen),
            Type::Rec(..) => {
                if seen.contains(t) {
                    return false;
                }
                seen.push(t.clone());
                let r = go(&t.unfold(), seen);
                seen.pop();
                r
            }
            _ => false,
        }
    }
    go(t, &mut Vec::new())
}

/// Does a value of type `t` hold a function (in a struct's field, a list,
/// ...)? Then it stays in Rust: a pure function with such a type in its
/// signature has no NIF, and runs as BEAM code when the BEAM calls it.
pub fn holds_fn(t: &Type) -> bool {
    holds(t, &|t| matches!(t, Type::Fn(..)) || stream_element(t).is_some())
}

/// Does a value of type `t` hold one of a type that `is` says yes to?
pub fn holds(t: &Type, is: &dyn Fn(&Type) -> bool) -> bool {
    fn go(t: &Type, is: &dyn Fn(&Type) -> bool, seen: &mut Vec<Type>) -> bool {
        if is(t) {
            return true;
        }
        match t {
            Type::Tuple(ts) | Type::Union(ts) => ts.iter().any(|m| go(m, is, seen)),
            Type::List(e) => go(e, is, seen),
            Type::Native(_, ts) => ts.iter().any(|m| go(m, is, seen)),
            Type::Struct(..) | Type::Rec(..) => {
                if seen.contains(t) {
                    return false;
                }
                seen.push(t.clone());
                match t {
                    Type::Rec(..) => go(&t.unfold(), is, seen),
                    _ => fields(t).iter().any(|(_, f)| go(f, is, seen)),
                }
            }
            _ => false,
        }
    }
    go(t, is, &mut Vec::new())
}

/// `dyn Fn(&mut Cx, u32, A, B) -> R<C> + Send + Sync`.
pub fn dyn_fn(params: &[Type], ret: &Type) -> String {
    let ps: String = params.iter().map(|p| format!(", {}", rust_type(p))).collect();
    format!("dyn Fn(&mut Cx, u32{ps}) -> R<{}> + Send + Sync", rust_type(ret))
}

/// The Rust type of values of type `t`.
pub fn rust_type(t: &Type) -> String {
    match t {
        Type::Int | Type::Int64 => return "i64".into(),
        Type::Float => return "f64".into(),
        Type::Bool => return "bool".into(),
        Type::Void => return "()".into(),
        Type::Atom => return "rustler::Atom".into(),
        Type::String => return "Str".into(),
        Type::Bytes => return "Byt".into(),
        Type::List(e) => return format!("List<{}>", rust_type(e)),
        Type::Fn(ps, r) => return format!("F<{}>", dyn_fn(ps, r)),
        Type::Native(..) => return format!("F<{}>", dyn_fn(&[], &stream_step(t).expect("the type checker keeps other native types out"))),
        _ => {}
    }
    let key = format!("{:?}", norm(t));
    if let Some(n) = REG.with(|r| r.borrow().names.get(&key).cloned()) {
        return n;
    }
    let n = REG.with(|r| r.borrow().names.len());
    let name = match t {
        Type::AtomLit(_) => format!("L{n}"),
        Type::Tuple(_) => format!("T{n}"),
        Type::Union(_) => format!("U{n}"),
        Type::Struct(..) => format!("S{n}"),
        Type::Rec(..) => format!("R{n}"),
        _ => unreachable!("the type checker keeps `{t}` out of pure functions"),
    };
    // Named before its parts, so a type that contains itself would end.
    REG.with(|r| r.borrow_mut().names.insert(key, name.clone()));
    // (`==` is written by hand: a float in it compares by its bits.)
    let derive = if is_copy(t) { "#[derive(Clone, Copy)]" } else { "#[derive(Clone)]" };
    let mut d = String::new();
    let (hash, view) = match t {
        Type::AtomLit(a) => (String::new(), format!("V::A({a:?})")),
        Type::Tuple(ts) => (
            (0..ts.len()).map(|i| format!("self.{i}.hash_to(h); ")).collect(),
            format!("V::T(vec![{}])", (0..ts.len()).map(|i| format!("self.{i}.view()")).collect::<Vec<_>>().join(", ")),
        ),
        Type::Union(ms) => (
            format!("match self {{ {}}}", (0..ms.len()).map(|i| format!("{name}::V{i}(x) => {{ {i}u8.hash(h); x.hash_to(h) }} ")).collect::<String>()),
            format!("match self {{ {}}}", (0..ms.len()).map(|i| format!("{name}::V{i}(x) => x.view(), ")).collect::<String>()),
        ),
        Type::Struct(s, _) => {
            let fs = fields(t);
            // A record: its module, its name, then its fields in the order
            // of the definition.
            let module = crate::codegen::struct_atom(s);
            let name = s.rsplit('.').next().unwrap_or(s);
            (
                fs.iter().map(|(f, _)| format!("self.f_{f}.hash_to(h); ")).collect(),
                format!("V::R({module:?}, {name:?}, vec![{}])", fs.iter().map(|(f, _)| format!("self.f_{f}.view()")).collect::<Vec<_>>().join(", ")),
            )
        }
        Type::Rec(..) => ("self.0.hash_to(h);".to_string(), "self.0.view()".to_string()),
        _ => unreachable!(),
    };
    let same = match t {
        Type::Rec(..) => "std::sync::Arc::ptr_eq(&self.0, &o.0) || self.0.same(&o.0)".to_string(),
        Type::AtomLit(_) => "true".to_string(),
        Type::Tuple(ts) => {
            let parts: Vec<String> = (0..ts.len()).map(|i| format!("self.{i}.same(&o.{i})")).collect();
            if parts.is_empty() { "true".to_string() } else { parts.join(" && ") }
        }
        Type::Union(ms) => {
            let arms: String = (0..ms.len()).map(|i| format!("({name}::V{i}(a), {name}::V{i}(b)) => a.same(b), ")).collect();
            format!("match (self, o) {{ {arms}_ => false }}")
        }
        Type::Struct(..) => {
            let parts: Vec<String> = fields(t).iter().map(|(f, _)| format!("self.f_{f}.same(&o.f_{f})")).collect();
            if parts.is_empty() { "true".to_string() } else { parts.join(" && ") }
        }
        _ => unreachable!(),
    };
    writeln!(d, "impl Same for {name} {{\n    fn same(&self, o: &Self) -> bool {{ {same} }}\n    fn hash_to(&self, h: &mut std::collections::hash_map::DefaultHasher) {{ {hash} }}\n}}").unwrap();
    writeln!(d, "impl View for {name} {{\n    fn view(&self) -> V {{ {view} }}\n}}").unwrap();
    let depth = match t {
        Type::AtomLit(_) => "0".to_string(),
        Type::Tuple(ts) => (0..ts.len()).map(|i| format!("self.{i}.rdepth()")).fold("0".to_string(), |a, b| format!("{a}.max({b})")),
        Type::Union(ms) => format!("match self {{ {}}}", (0..ms.len()).map(|i| format!("{name}::V{i}(x) => x.rdepth(), ")).collect::<String>()),
        Type::Struct(..) => fields(t).iter().map(|(f, _)| format!("self.f_{f}.rdepth()")).fold("0".to_string(), |a, b| format!("{a}.max({b})")),
        Type::Rec(..) => "self.1".to_string(),
        _ => unreachable!(),
    };
    writeln!(d, "impl Depth for {name} {{\n    fn rdepth(&self) -> u32 {{ {depth} }}\n}}").unwrap();
    // The quick look: a tuple's arity and its elements that are atoms or
    // numbers (not its nested values). (A value that holds a struct is not
    // looked at this way: its unions say their member.)
    let tuple_of = |n: usize| format!("rustler::types::tuple::get_tuple(t).is_ok_and(|ts| ts.len() == {n})");
    let shape = match t {
        Type::AtomLit(a) => format!("t.decode::<rustler::Atom>().is_ok_and(|x| x == {})", atom(a)),
        Type::Tuple(ts) => {
            let mut checks = vec![format!("let Ok(ts) = rustler::types::tuple::get_tuple(t) else {{ return false }}; ts.len() == {}", ts.len())];
            for (i, et) in ts.iter().enumerate() {
                // (Nested values too, when looking cannot recurse: a union of
                // `(E, (#a, X)) | (E, (#b, X))` reads `E` once.)
                if !has_rec(et, &mut Vec::new()) {
                    checks.push(format!("<{}>::shape(ts[{i}])", rust_type(et)));
                }
            }
            format!("{{ {} }}", checks.join(" && "))
        }
        Type::Union(_) if holds_struct(t) => tuple_of(2),
        Type::Union(ms) => ms.iter().map(|m| format!("<{}>::shape(t)", rust_type(m))).collect::<Vec<_>>().join(" || "),
        Type::Struct(..) => tuple_of(fields(t).len()),
        Type::Rec(..) => format!("<{}>::shape(t)", rust_type(&unfold(t))),
        _ => unreachable!(),
    };
    writeln!(d, "impl Shape for {name} {{\n    fn shape(t: Term) -> bool {{ {shape} }}\n}}").unwrap();
    writeln!(d, "impl PartialEq for {name} {{\n    fn eq(&self, o: &Self) -> bool {{ self.same(o) }}\n}}").unwrap();
    match t {
        Type::AtomLit(a) => {
            let atom = atom(a);
            writeln!(d, "{derive}\nstruct {name};").unwrap();
            writeln!(d, "impl Encoder for {name} {{\n    fn encode<'a>(&self, env: Env<'a>) -> Term<'a> {{ {atom}.encode(env) }}\n}}").unwrap();
            writeln!(
                d,
                "impl<'a> rustler::Decoder<'a> for {name} {{\n    fn decode(t: Term<'a>) -> NifResult<Self> {{ if t.decode::<rustler::Atom>()? == {atom} {{ Ok({name}) }} else {{ Err(rustler::Error::BadArg) }} }}\n}}"
            )
            .unwrap();
        }
        Type::Tuple(ts) => {
            let items: Vec<String> = ts.iter().map(rust_type).collect();
            writeln!(d, "{derive}\nstruct {name}({});", items.join(", ")).unwrap();
            let enc: Vec<String> = (0..ts.len()).map(|i| format!("self.{i}.encode(env)")).collect();
            writeln!(d, "impl Encoder for {name} {{\n    fn encode<'a>(&self, env: Env<'a>) -> Term<'a> {{ rustler::types::tuple::make_tuple(env, &[{}]) }}\n}}", enc.join(", ")).unwrap();
            let dec: Vec<String> = (0..ts.len()).map(|i| format!("ts[{i}].decode()?")).collect();
            writeln!(
                d,
                "impl<'a> rustler::Decoder<'a> for {name} {{\n    fn decode(t: Term<'a>) -> NifResult<Self> {{\n        spend()?;\n        let ts = rustler::types::tuple::get_tuple(t)?;\n        if ts.len() != {} {{ return Err(rustler::Error::BadArg); }}\n        Ok({name}({}))\n    }}\n}}",
                ts.len(),
                dec.join(", ")
            )
            .unwrap();
        }
        // `{I, V}`: member I.
        Type::Union(ms) if holds_struct(t) => {
            let variants: Vec<String> = ms.iter().enumerate().map(|(i, m)| format!("V{i}({})", rust_type(m))).collect();
            writeln!(d, "{derive}\nenum {name} {{ {} }}", variants.join(", ")).unwrap();
            let enc: String =
                (0..ms.len()).map(|i| format!("{name}::V{i}(x) => rustler::types::tuple::make_tuple(env, &[{i}i64.encode(env), x.encode(env)]), ")).collect();
            writeln!(d, "impl Encoder for {name} {{\n    fn encode<'a>(&self, env: Env<'a>) -> Term<'a> {{ match self {{ {enc}}} }}\n}}").unwrap();
            let dec: String = (0..ms.len()).map(|i| format!("{i} => Ok({name}::V{i}(ts[1].decode()?)), ")).collect();
            writeln!(
                d,
                "impl<'a> rustler::Decoder<'a> for {name} {{\n    fn decode(t: Term<'a>) -> NifResult<Self> {{\n        spend()?;\n        let ts = rustler::types::tuple::get_tuple(t)?;\n        if ts.len() != 2 {{ return Err(rustler::Error::BadArg); }}\n        match ts[0].decode::<i64>()? {{ {dec}_ => Err(rustler::Error::BadArg) }}\n    }}\n}}"
            )
            .unwrap();
        }
        Type::Union(ms) => {
            let variants: Vec<String> = ms.iter().enumerate().map(|(i, m)| format!("V{i}({})", rust_type(m))).collect();
            writeln!(d, "{derive}\nenum {name} {{ {} }}", variants.join(", ")).unwrap();
            let enc: String = (0..ms.len()).map(|i| format!("{name}::V{i}(x) => x.encode(env), ")).collect();
            writeln!(d, "impl Encoder for {name} {{\n    fn encode<'a>(&self, env: Env<'a>) -> Term<'a> {{ match self {{ {enc}}} }}\n}}").unwrap();
            let dec: String = ms
                .iter()
                .enumerate()
                .map(|(i, m)| format!("        if <{0}>::shape(t) {{ if let Ok(x) = t.decode::<{0}>() {{ return Ok({name}::V{i}(x)); }} }}\n", rust_type(m)))
                .collect();
            writeln!(d, "impl<'a> rustler::Decoder<'a> for {name} {{\n    fn decode(t: Term<'a>) -> NifResult<Self> {{\n        spend()?;\n{dec}        Err(rustler::Error::BadArg)\n    }}\n}}").unwrap();
        }
        // A tuple of the fields.
        Type::Struct(..) => {
            let fs = fields(t);
            let items: Vec<String> = fs.iter().map(|(f, ty)| format!("f_{f}: {}", rust_type(ty))).collect();
            writeln!(d, "{derive}\nstruct {name} {{ {} }}", items.join(", ")).unwrap();
            let enc: Vec<String> = fs.iter().map(|(f, _)| format!("self.f_{f}.encode(env)")).collect();
            writeln!(d, "impl Encoder for {name} {{\n    fn encode<'a>(&self, env: Env<'a>) -> Term<'a> {{ rustler::types::tuple::make_tuple(env, &[{}]) }}\n}}", enc.join(", ")).unwrap();
            let dec: Vec<String> = fs.iter().enumerate().map(|(i, (f, _))| format!("f_{f}: ts[{i}].decode()?")).collect();
            writeln!(
                d,
                "impl<'a> rustler::Decoder<'a> for {name} {{\n    fn decode(t: Term<'a>) -> NifResult<Self> {{\n        spend()?;\n        let ts = rustler::types::tuple::get_tuple(t)?;\n        if ts.len() != {} {{ return Err(rustler::Error::BadArg); }}\n        Ok({name} {{ {} }})\n    }}\n}}",
                fs.len(),
                dec.join(", ")
            )
            .unwrap();
        }
        Type::Rec(..) => {
            let inner = rust_type(&unfold(t));
            // The definition, and how deep the value nests.
            writeln!(d, "#[derive(Clone)]\nstruct {name}(std::sync::Arc<{inner}>, u32);").unwrap();
            writeln!(
                d,
                "impl {name} {{\n    fn new(x: {inner}) -> R<Self> {{\n        let depth = x.rdepth() + 1;\n        if depth > REC_DEPTH {{ return Err(Fb::Overflow); }}\n        Ok({name}(std::sync::Arc::new(x), depth))\n    }}\n}}"
            )
            .unwrap();
            writeln!(d, "impl Encoder for {name} {{\n    fn encode<'a>(&self, env: Env<'a>) -> Term<'a> {{ self.0.encode(env) }}\n}}").unwrap();
            writeln!(
                d,
                "impl<'a> rustler::Decoder<'a> for {name} {{\n    fn decode(t: Term<'a>) -> NifResult<Self> {{\n        let level = DECODING.with(|d| d.get()) + 1;\n        if level > REC_DEPTH {{ return Err(rustler::Error::BadArg); }}\n        // The outermost one sets how much reading the value may take.\n        if level == 1 {{ BUDGET.with(|b| b.set(16 * term_size(t) + 10_000)); }}\n        DECODING.with(|d| d.set(level));\n        let x = t.decode();\n        DECODING.with(|d| d.set(level - 1));\n        if level == 1 {{ BUDGET.with(|b| b.set(u64::MAX)); }}\n        {name}::new(x?).map_err(|_| rustler::Error::BadArg)\n    }}\n}}"
            )
            .unwrap();
        }
        _ => unreachable!(),
    }
    REG.with(|r| {
        let mut r = r.borrow_mut();
        r.defs.push('\n');
        r.defs.push_str(&d);
    });
    name
}

/// The members of a type (a union's, or the type itself).
pub fn members(t: &Type) -> Vec<Type> {
    match t {
        Type::Union(ms) => ms.clone(),
        Type::Rec(..) => members(&unfold(t)),
        t => vec![t.clone()],
    }
}

/// `U3::V1`: the variant of member `i` of the union `t`.
pub fn variant(t: &Type, i: usize) -> String {
    format!("{}::V{i}", rust_type(t))
}

/// Is every value of type `from` one of type `to` (where [`fits`] asks for
/// some value)?
pub fn within(from: &Type, to: &Type) -> bool {
    if norm(from) == norm(to) {
        return true;
    }
    match (from, to) {
        (Type::Void, _) => true,
        (Type::Union(fs), _) => fs.iter().all(|f| within(f, to)),
        (_, Type::Union(ts)) => ts.iter().any(|t| within(from, t)),
        (Type::AtomLit(_), Type::Atom) => true,
        (Type::Tuple(a), Type::Tuple(b)) => a.len() == b.len() && a.iter().zip(b).all(|(x, y)| within(x, y)),
        (Type::List(a), Type::List(b)) => within(a, b),
        (Type::Native(a, xs), Type::Native(b, ys)) => a == b && xs.iter().zip(ys).all(|(x, y)| within(x, y)),
        (Type::Struct(a, xs), Type::Struct(b, ys)) => a == b && xs.iter().zip(ys).all(|(x, y)| within(x, y)),
        (Type::Rec(..), Type::Rec(..)) => false,
        (_, Type::Rec(..)) => within(from, &unfold(to)),
        (Type::Rec(..), _) => within(&unfold(from), to),
        _ => false,
    }
}

/// A value of type `from` can become one of type `to` (for a union to a
/// type, if the value is the right member).
pub fn fits(from: &Type, to: &Type) -> bool {
    if same(from, to) || *from == Type::Void {
        return true;
    }
    match (from, to) {
        (Type::AtomLit(_), Type::Atom) => true,
        (Type::Tuple(a), Type::Tuple(b)) => a.len() == b.len() && a.iter().zip(b).all(|(x, y)| fits(x, y)),
        (Type::List(a), Type::List(b)) => **a == Type::Void || **b == Type::Void || fits(a, b),
        (Type::Native(a, xs), Type::Native(b, ys)) => a == b && xs.iter().zip(ys).all(|(x, y)| fits(x, y)),
        (Type::Fn(ps, r), Type::Fn(qs, s)) => ps.len() == qs.len() && qs.iter().zip(ps).all(|(q, p)| fits(q, p)) && (fits(r, s) || **s == Type::Void),
        // (`Page<int>` as a `Page<int | string>`.)
        (Type::Struct(a, _), Type::Struct(b, _)) => a == b && fields(from).iter().zip(fields(to)).all(|((_, x), (_, y))| fits(x, &y)),
        (Type::Rec(..), _) => fits(&unfold(from), to),
        (_, Type::Rec(..)) => fits(from, &unfold(to)),
        (Type::Union(fs), _) => fs.iter().any(|f| fits(f, to)),
        (_, Type::Union(ms)) => ms.iter().any(|m| fits(from, m)),
        _ => false,
    }
}

/// The member of `to` a value of type `from` (not a union) becomes.
fn member_for(from: &Type, ms: &[Type]) -> Option<usize> {
    ms.iter().position(|m| same(from, m)).or_else(|| ms.iter().position(|m| within(from, m))).or_else(|| ms.iter().position(|m| fits(from, m)))
}

/// `code`, a value of type `from`, as a value of type `to`.
pub fn conv(code: &str, from: &Type, to: &Type) -> String {
    if same(from, to) || *from == Type::Void {
        return code.to_string();
    }
    match (from, to) {
        (Type::Rec(..), _) => conv(&format!("(*({code}).0).clone()"), &unfold(from), to),
        (_, Type::Rec(..)) => format!("{}::new({})?", rust_type(to), conv(code, from, &unfold(to))),
        // A `list<?>` is empty.
        (Type::List(a), Type::List(b)) if **a == Type::Void || **b == Type::Void => format!("{{ let _ = {code}; <{}>::nil() }}", rust_type(to)),
        (Type::List(a), Type::List(b)) => {
            let x = format!("x{}", fresh());
            format!("({code}).try_map(|{x}: &{}| Ok({}))?", rust_type(a), conv(&format!("{x}.clone()"), a, b))
        }
        (Type::Native(..), Type::Native(..)) => format!("{}({code})?", stream_conv(from, to)),
        // A function that takes and gives the other types, around it.
        (Type::Fn(ps, r), Type::Fn(qs, q)) => {
            let f = format!("f{}", fresh());
            let params: String = qs.iter().enumerate().map(|(i, t)| format!(", {f}_{i}: {}", rust_type(t))).collect();
            let args: String = qs.iter().zip(ps).enumerate().map(|(i, (from, to))| format!(", {}", conv(&format!("{f}_{i}"), from, to))).collect();
            let call = format!("({f}.0)(cx, depth{args})?");
            let value = if **q == Type::Void && **r != Type::Void { format!("{{ let _ = {call}; }}") } else { conv(&call, r, q) };
            format!(
                "{{ let {f} = {code}; F::<{}>(std::sync::Arc::new(move |cx: &mut Cx, depth: u32{params}| -> R<{}> {{ Ok({value}) }}), closed(&[{f}.1])?) }}",
                dyn_fn(qs, q),
                rust_type(q)
            )
        }
        (Type::AtomLit(_), Type::Atom) => format!("{{ let _ = {code}; {} }}", atom(match from {
            Type::AtomLit(a) => a,
            _ => unreachable!(),
        })),
        (Type::Union(fs), _) => {
            let x = format!("x{}", fresh());
            let mut arms = String::new();
            for (i, f) in fs.iter().enumerate() {
                if fits(f, to) {
                    write!(arms, "{}({x}) => {}, ", variant(from, i), conv(&x, f, to)).unwrap();
                }
            }
            if arms.matches("=>").count() < fs.len() {
                arms.push_str("_ => unreachable!(), ");
            }
            format!("(match {code} {{ {arms}}})")
        }
        (_, Type::Union(ms)) => {
            let i = member_for(from, ms).unwrap_or_else(|| panic!("`{from}` does not fit `{to}`"));
            format!("{}({})", variant(to, i), conv(code, from, &ms[i]))
        }
        (Type::Tuple(a), Type::Tuple(b)) => {
            let x = format!("x{}", fresh());
            let items: Vec<String> = a.iter().zip(b).enumerate().map(|(i, (f, t))| conv(&format!("{x}.{i}"), f, t)).collect();
            format!("{{ let {x} = {code}; {}({}) }}", rust_type(to), items.join(", "))
        }
        (Type::Struct(a, _), Type::Struct(b, _)) if a == b => {
            let x = format!("x{}", fresh());
            let items: Vec<String> = fields(from).iter().zip(fields(to)).map(|((n, f), (_, t))| format!("f_{n}: {}", conv(&format!("{x}.f_{n}"), f, &t))).collect();
            format!("{{ let {x} = {code}; {} {{ {} }} }}", rust_type(to), items.join(", "))
        }
        _ => panic!("`{from}` does not fit `{to}`"),
    }
}

/// The Rust function that makes a stream of type `to` of one of type `from`:
/// each element is converted when it is asked for.
fn stream_conv(from: &Type, to: &Type) -> String {
    let key = format!("{:?} -> {:?}", norm(from), norm(to));
    let known = REG.with(|r| {
        let mut r = r.borrow_mut();
        let name = format!("stream_conv{}", r.names.len());
        let known = r.names.get(&key).cloned();
        if known.is_none() {
            r.names.insert(key.clone(), name.clone());
        }
        known.ok_or(name)
    });
    let name = match known {
        Ok(name) => return name,
        Err(name) => name,
    };
    let (a, b) = (stream_step(from).expect("a stream"), stream_step(to).expect("a stream"));
    // (The tuple's second element is a stream again: this function.)
    let step = conv("step", &a, &b);
    let (x, y) = (rust_type(from), rust_type(to));
    let def = format!(
        "fn {name}(s: {x}) -> R<{y}> {{\n    let d = closed(&[s.1])?;\n    Ok(F(std::sync::Arc::new(move |cx: &mut Cx, depth: u32| -> R<{}> {{\n        let step = (s.0)(cx, depth + 1)?;\n        Ok({step})\n    }}), d))\n}}\n",
        rust_type(&b)
    );
    REG.with(|r| {
        let mut r = r.borrow_mut();
        r.defs.push('\n');
        r.defs.push_str(&def);
    });
    name
}

/// A type both `a` and `b` fit (for `==`).
pub fn common(a: &Type, b: &Type) -> Type {
    if within(b, a) {
        a.clone()
    } else if within(a, b) {
        b.clone()
    } else if fits(b, a) && !matches!(b, Type::Union(_)) || same(a, b) {
        a.clone()
    } else if fits(a, b) && !matches!(a, Type::Union(_)) {
        b.clone()
    } else {
        Type::union(vec![a.clone(), b.clone()]).unwrap_or_else(|_| a.clone())
    }
}
