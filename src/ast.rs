//! Abstract syntax tree for Potion source files.

use crate::error::{CompileError, Span};

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Type {
    /// Arbitrary-precision integer (a BEAM integer). Not allowed in pure functions.
    Int,
    /// 64-bit signed integer. Leaving the range raises `int_overflow`.
    Int64,
    Float,
    Bool,
    /// No value. On the BEAM a void function returns the atom `ok`.
    Void,
    /// An Erlang atom: `#ok`, `#"hello world"`.
    Atom,
    /// UTF-8 text, an Erlang binary (an Elixir string): `"hello"`.
    String,
    /// Binary data, an Erlang binary: `bytes[u8(1), ...rest]`. It cannot
    /// form a union with `string` (both are binaries).
    Bytes,
    /// A list of values of one type: `[1, 2, 3]`.
    List(Box<Type>),
    /// A tuple: `(atom, int)`, value `(#ok, 5)`; `{ok, 5}` on the BEAM.
    Tuple(Vec<Type>),
    /// A map from keys of one type to values of one type: `map<string, int>`,
    /// value `{"tea": 3}`.
    Map(Box<Type>, Box<Type>),
    /// An atom literal type: `#ok` accepts only the atom `ok`.
    AtomLit(String),
    /// `int | #none`: one of the members, which can be told apart at run time.
    /// Always built by [`Type::union`]: flat, sorted, without duplicates.
    Union(Vec<Type>),
    /// A `type` name with its type arguments (`Result<int, string>`); the
    /// parser replaces it with its definition.
    Named(String, Vec<Type>),
    /// A type parameter of a generic function (`T` in `function first<T>`).
    /// Its values can be stored, passed, returned and compared with `==`.
    Var(String),
    /// `server<Cache>`: a running `server`, by the type of its state (a
    /// `Type::Struct`). On the BEAM a pid, or the name a supervisor
    /// registered it under (an atom).
    Server(Box<Type>),
    /// `Fn<int, string, bool>`, `(int, string) -> bool`: a function value (a lambda or a named function).
    Fn(Vec<Type>, Box<Type>),
    /// `...` among the parameters of a function type (`(..., Request) ->
    /// Reply`): any number of parameters of any type, also none. Only
    /// there, at most once; such a function cannot be called from Potion.
    Rest,
    /// A pattern written as a type, `Ok(User)`, with the types that stand
    /// for its parameters: replaced by the pattern's shape once the pattern
    /// is known (see [`crate::patterns`]).
    Pattern(String, Vec<Type>),
    /// A type that lib/Core.potion declares `native` with a capitalised
    /// name, known by it, with its type arguments: `ref<#monitor>` (an Erlang
    /// reference), `atom<#node>` (an atom), `Topic<K, M>` (the atom it is registered under).
    Native(NativeName, Vec<Type>),
    /// A `struct` by its full name, with its type arguments (`Page<int>`).
    /// On the BEAM a native record of the struct's module,
    /// `#'Potion.<Name>':'<Name>'{...}` (an extern struct: Elixir's map with
    /// its `__struct__`).
    Struct(String, Vec<Type>),
    /// An `interface` by its full name, with its type arguments
    /// (`Container<int>`): any struct that implements it. On the BEAM the
    /// struct's own value; a call finds the struct's function from the
    /// module of its record.
    Interface(String, Vec<Type>),
    /// A `type` that refers to itself (through any number of other types),
    /// by its full name (`Json.Value`) and type arguments. Kept by name, like
    /// a struct; [`Type::unfold`] gives its definition one level deep.
    Rec(String, Vec<Type>),
}

thread_local! {
    /// The definitions of the recursive `type`s seen so far: type parameters
    /// and the body, by full name and number of type arguments (several
    /// `type`s may share a name).
    static RECURSIVE: std::cell::RefCell<std::collections::HashMap<(String, usize), (Vec<String>, Type)>> = Default::default();
}

/// Records the definition of a recursive `type` (its body refers to itself
/// as `Type::Rec`).
pub fn define_recursive(name: &str, params: Vec<String>, body: Type) {
    RECURSIVE.with(|r| r.borrow_mut().insert((name.to_string(), params.len()), (params, body)));
}

/// The name of a [`Type::Native`], and the `type` it was written as.
#[derive(Debug, Clone, Eq, serde::Serialize, serde::Deserialize)]
pub struct NativeName {
    name: String,
    /// `node`, written in module `Shop` (its own `type` or Core's), for an
    /// `atom<#node>` written so: only for messages, the types are the same.
    written: Option<(String, String)>,
}

impl PartialEq for NativeName {
    fn eq(&self, other: &NativeName) -> bool {
        self.name == other.name
    }
}

impl PartialEq<str> for NativeName {
    fn eq(&self, other: &str) -> bool {
        self.name == other
    }
}

impl PartialEq<&str> for NativeName {
    fn eq(&self, other: &&str) -> bool {
        self.name == *other
    }
}

impl<T: Into<String>> From<T> for NativeName {
    fn from(name: T) -> NativeName {
        NativeName { name: name.into(), written: None }
    }
}

impl std::ops::Deref for NativeName {
    type Target = str;
    fn deref(&self) -> &str {
        &self.name
    }
}

impl std::fmt::Display for NativeName {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.name)
    }
}

/// `tagged<#ref, #timer>`: the type of the lib's `ref<T>` and `atom<T>`, and of
/// a program's own handles. The first argument is one of [`KINDS`], what the
/// value is at run time; the second, if any, is only known to the compiler.
pub const TAGGED: &str = "tagged";

/// What a tagged value is at run time. What differs from one kind to another
/// is here, but for what only one of them can do (`"${...}"` with an atom,
/// `send` to a pid, a topic's `publish`).
pub struct Kind {
    /// As it is written, `#ref`.
    pub name: &'static str,
    /// Its type in lib/Core.potion, which is how messages write it: `ref<T>`
    /// for `tagged<#ref, T>`. A port has none.
    pub lib: Option<&'static str>,
    /// Erlang's name of the type, `reference()`, checked with `is_reference`.
    pub erlang: &'static str,
    /// For a tuple of Potion's own: its first element and its size.
    pub record: Option<(&'static str, usize)>,
    pub tag: Tag,
    /// What a run-time check cannot see: "the messages it takes".
    pub about: &'static str,
    /// See [`tag`].
    shape: u8,
}

/// What a tag says, and so where a tagged type with another one goes.
#[derive(Clone, Copy, PartialEq)]
pub enum Tag {
    /// What made the value: only the same tag will do.
    Mark,
    /// The messages a process takes: what goes in, so a tag that converts
    /// both ways (recursive types of one shape).
    Takes,
    /// What the value gives later: a `task<int64>` is a `task<int>`.
    Gives,
}

pub const KINDS: [Kind; 9] = [
    Kind { name: "atom", lib: Some("atom"), erlang: "atom", record: None, tag: Tag::Mark, about: "what made it", shape: 2 },
    Kind { name: "html", lib: Some("Html"), erlang: "tuple", record: Some((crate::codegen::HTML_TAG, 3)), tag: Tag::Mark, about: "what made it", shape: 11 },
    Kind { name: "pid", lib: Some("pid"), erlang: "pid", record: None, tag: Tag::Takes, about: "the messages it takes", shape: 9 },
    Kind { name: "port", lib: None, erlang: "port", record: None, tag: Tag::Mark, about: "what made it", shape: 12 },
    Kind { name: "ref", lib: Some("ref"), erlang: "reference", record: None, tag: Tag::Mark, about: "what made it", shape: 11 },
    Kind { name: "regex", lib: Some("regex"), erlang: "tuple", record: Some((crate::codegen::REGEX_TAG, 4)), tag: Tag::Mark, about: "what made it", shape: 11 },
    Kind { name: "sql", lib: Some("Sql"), erlang: "tuple", record: Some((crate::codegen::SQL_TAG, 2)), tag: Tag::Mark, about: "what made it", shape: 11 },
    // The pid of the process that holds the result.
    Kind { name: "task", lib: Some("task"), erlang: "pid", record: None, tag: Tag::Gives, about: "its result", shape: 9 },
    // The name it is registered under.
    Kind { name: "topic", lib: Some("Topic"), erlang: "atom", record: None, tag: Tag::Mark, about: "the topic's types", shape: 2 },
];

impl Kind {
    /// `ref`, or `tagged<#port>`.
    pub fn shown(&self) -> String {
        self.lib.map_or_else(|| format!("{TAGGED}<#{}>", self.name), str::to_string)
    }
}

/// `Topic<K, M>`, `Sql` or `Html` of lib/Core.potion with `args`, if `name` is
/// one. A program's struct of that name comes first, so these are looked up
/// after the structs (see `resolve::qualified_types`).
pub fn core_tagged(name: &str, args: &[Type]) -> Option<std::result::Result<Type, String>> {
    if !later_tagged(name) {
        return None;
    }
    let d = crate::builtin::prelude().iter().find(|d| d.name == name)?;
    if d.params.len() != args.len() {
        return Some(Err(format!("`{name}` takes {} type argument(s)", d.params.len())));
    }
    Some(d.ty.resolve(&|n, a| match d.params.iter().position(|p| p == n) {
        Some(i) => Ok(args[i].clone()),
        None => Ok(Type::Named(n.into(), a)),
    }))
}

/// Whether [`core_tagged`] knows `name`.
pub fn later_tagged(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_uppercase()) && KINDS.iter().any(|k| k.lib == Some(name))
}

impl Type {
    /// `ref<#timer>`, `atom<#node>`: `tagged<#ref, #timer>`.
    pub fn tagged(kind: &str, tag: &str) -> Type {
        Type::Native(TAGGED.into(), vec![Type::AtomLit(kind.into()), Type::AtomLit(tag.into())])
    }

    /// `Sql`, `tagged<#sql>`.
    pub fn untagged(kind: &str) -> Type {
        Type::Native(TAGGED.into(), vec![Type::AtomLit(kind.into())])
    }

    /// `pid<T>`, `tagged<#pid, T>`: a process that takes `T`s.
    pub fn pid(takes: Type) -> Type {
        Type::Native(TAGGED.into(), vec![Type::AtomLit("pid".into()), takes])
    }

    /// `T` of a `tagged<#kind, T>`: of a `pid<T>`, a `task<T>`.
    pub fn about(&self, kind: &str) -> Option<&Type> {
        self.tagged_parts().filter(|(k, _)| k.name == kind).and_then(|(_, tag)| tag)
    }

    /// `K` and `M` of a `Topic<K, M>`, `tagged<#topic, (K, M)>`.
    pub fn topic_parts(&self) -> Option<(&Type, &Type)> {
        match self.tagged_parts() {
            Some((k, Some(Type::Tuple(ts)))) if k.name == "topic" && ts.len() == 2 => Some((&ts[0], &ts[1])),
            _ => None,
        }
    }

    /// The kind and the tag of a tagged type.
    pub fn tagged_parts(&self) -> Option<(&'static Kind, Option<&Type>)> {
        match self {
            Type::Native(n, args) if n == TAGGED => match args.first() {
                Some(Type::AtomLit(k)) => KINDS.iter().find(|kind| kind.name == k).map(|kind| (kind, args.get(1))),
                _ => None,
            },
            _ => None,
        }
    }

    /// Whether the type is `tagged<#kind, ...>`.
    pub fn is_kind(&self, kind: &str) -> bool {
        self.tagged_parts().is_some_and(|(k, _)| k.name == kind)
    }
}

/// A `type` that names a tagged type, `type Table = atom<#table>;`.
struct TagName {
    module: String,
    name: String,
    params: Vec<String>,
    ty: Type,
}

#[derive(Default)]
struct TagNames {
    all: Vec<TagName>,
    /// The module being worked on, whose types are shown without it.
    here: String,
    /// Types are written without these names (see `union_order`).
    off: bool,
}

thread_local! {
    /// The names of the tagged types seen so far. A tag makes a type of its
    /// own, so messages show it by its name.
    static TAG_NAMES: std::cell::RefCell<TagNames> = Default::default();
}

/// Whether `t` is `atom<#table>`, `ref`, `ref<#timer>` or the like (not
/// `atom<T>`, nor a `pid<int>`: that says more than a name for it).
fn is_tagged(t: &Type) -> bool {
    t.tagged_parts().is_some_and(|(k, tag)| k.tag == Tag::Mark && !matches!(tag, Some(Type::Var(_))))
}

/// Whether messages show `t` by the name of a `type`: a tagged type, a union,
/// or a tuple that starts with an atom of its own (`(#down, K, ExitReason)`).
fn has_name(t: &Type) -> bool {
    match t {
        Type::Union(_) => true,
        // A recursive type in first place is not looked into: that would
        // come back here while its own union is put in order.
        Type::Tuple(ts) => match ts.first() {
            Some(Type::Union(tags)) => tags.iter().all(|t| matches!(t, Type::AtomLit(_))),
            tag => matches!(tag, Some(Type::AtomLit(_))),
        },
        t => is_tagged(t),
    }
}

/// The names of `module`'s tagged types, in place of those it had.
pub fn name_tagged_types<'a>(module: &str, decls: impl Iterator<Item = &'a TypeDecl>) {
    TAG_NAMES.with(|n| {
        let all = &mut n.borrow_mut().all;
        all.retain(|t| t.module != module);
        all.extend(decls.filter(|d| has_name(&d.ty)).map(|d| TagName { module: module.into(), name: d.name.clone(), params: d.params.clone(), ty: d.ty.clone() }));
    });
}

pub fn forget_type_names() {
    TAG_NAMES.with(|n| n.borrow_mut().all.clear());
}

/// Types are shown as `module` names them from here on.
pub fn show_types_in(module: &str) {
    TAG_NAMES.with(|n| n.borrow_mut().here = module.into());
}

/// `t`, shown as the `type` it was written as if it is a tagged type.
pub fn written_as(mut t: Type, module: &str, name: &str) -> Type {
    if is_tagged(&t) {
        if let Type::Native(n, _) = &mut t {
            n.written = Some((module.into(), name.into()));
        }
    }
    t
}

/// `Table` for `atom<#table>`: the name it was written with, else this
/// module's name for it, else the only one there is (`Prices.Table`;
/// `node`, of Core).
fn tag_name(t: &Type) -> Option<String> {
    fn fits(p: &Type, t: &Type, params: &[String], args: &mut [Option<Type>]) -> bool {
        match (p, t) {
            (Type::Var(v), t) if params.contains(v) => {
                let arg = &mut args[params.iter().position(|p| p == v).unwrap()];
                arg.get_or_insert_with(|| t.clone()) == t
            }
            // `Result<void, E>`: `#ok` where `(#ok, T)` is.
            (Type::Tuple(xs), Type::AtomLit(_)) => match &xs[..] {
                [tag, arg] => tag == t && fits(arg, &Type::Void, params, args),
                _ => false,
            },
            // The members are in the order of their texts, which the
            // arguments change.
            (Type::Union(xs), Type::Union(ys)) => {
                let mut left: Vec<&Type> = ys.iter().collect();
                xs.len() == ys.len()
                    && xs.iter().all(|x| {
                        let found = left.iter().position(|y| {
                            let mut trial = args.to_vec();
                            let fit = fits(x, y, params, &mut trial);
                            if fit {
                                args.clone_from_slice(&trial);
                            }
                            fit
                        });
                        found.map(|i| left.remove(i)).is_some()
                    })
            }
            (Type::List(x), Type::List(y)) | (Type::Server(x), Type::Server(y)) => fits(x, y, params, args),
            (Type::Map(k, v), Type::Map(l, w)) => fits(k, l, params, args) && fits(v, w, params, args),
            (Type::Fn(xs, r), Type::Fn(ys, s)) => xs.len() == ys.len() && xs.iter().zip(ys).all(|(x, y)| fits(x, y, params, args)) && fits(r, s, params, args),
            (Type::Tuple(xs), Type::Tuple(ys)) => xs.len() == ys.len() && xs.iter().zip(ys).all(|(x, y)| fits(x, y, params, args)),
            (Type::Native(a, xs), Type::Native(b, ys)) => a == b && xs.len() == ys.len() && xs.iter().zip(ys).all(|(x, y)| fits(x, y, params, args)),
            (Type::Struct(a, xs), Type::Struct(b, ys)) | (Type::Interface(a, xs), Type::Interface(b, ys)) | (Type::Rec(a, xs), Type::Rec(b, ys)) => {
                a == b && xs.len() == ys.len() && xs.iter().zip(ys).all(|(x, y)| fits(x, y, params, args))
            }
            _ => p == t,
        }
    }
    let written = match t {
        Type::Native(n, _) => &n.written,
        _ => &None,
    };
    if TAG_NAMES.with(|n| n.borrow().off) || !has_name(t) {
        return None;
    }
    let (mut exact, mut core, mut own, mut other) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    TAG_NAMES.with(|n| {
        let names = n.borrow();
        for d in names.all.iter() {
            let mut args = vec![None; d.params.len()];
            // Another module's union may only look the same.
            if !is_tagged(t) && d.module != "Core" && d.module != names.here {
                continue;
            }
            if fits(&d.ty, t, &d.params, &mut args) {
                if let Some(args) = args.into_iter().collect::<Option<Vec<Type>>>() {
                    let bare = d.module == "Core" || d.module == names.here;
                    let name = if bare { d.name.clone() } else { format!("{}.{}", d.module, d.name) };
                    let to = match written {
                        Some((m, n)) if *m == d.module && *n == d.name => &mut exact,
                        Some((_, n)) if d.module == "Core" && *n == d.name => &mut core,
                        None if d.module == "Core" => &mut core,
                        _ if d.module == names.here => &mut own,
                        _ => &mut other,
                    };
                    to.push((name, args));
                }
            }
        }
    });
    let (name, args) = match [exact, core, own, other].into_iter().find(|found| !found.is_empty()) {
        Some(mut found) if found.len() == 1 => found.remove(0),
        _ => return None,
    };
    let args: Vec<String> = args.iter().map(|t| t.to_string()).collect();
    Some(if args.is_empty() { name } else { format!("{name}<{}>", args.join(", ")) })
}

thread_local! {
    /// While above zero, [`Type::union`] does not check that its members can
    /// be told apart: a recursive type's definition is being built and may
    /// name types not defined yet. The result is checked again afterwards.
    static LENIENT: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
    /// The `type`s found to refer back to themselves while being expanded.
    static MARKED: std::cell::RefCell<std::collections::HashSet<(String, usize)>> = Default::default();
}

/// Runs `f` with union checks put off (see `LENIENT`).
pub fn lenient<R>(f: impl FnOnce() -> R) -> R {
    LENIENT.with(|c| c.set(c.get() + 1));
    let r = f();
    LENIENT.with(|c| c.set(c.get() - 1));
    r
}

/// Notes that `type` `name` of `args` type arguments was reached again while
/// being expanded.
pub fn mark_recursive(name: &str, args: usize) {
    MARKED.with(|m| m.borrow_mut().insert((name.to_string(), args)));
}

/// Whether the type was marked by [`mark_recursive`] (clears the mark).
pub fn take_mark(name: &str, args: usize) -> bool {
    MARKED.with(|m| m.borrow_mut().remove(&(name.to_string(), args)))
}

/// A type with every union rebuilt and checked again.
pub fn recheck(t: &Type) -> std::result::Result<Type, String> {
    t.subst(&|_| None)
}

/// Rule checks on the definition `body` of recursive `type` `name` (types
/// that refer to themselves, rules 6), then records it.
pub fn finish_recursive(name: &str, params: Vec<String>, body: Type) -> std::result::Result<(), String> {
    // Only unions and other names between it and itself: no value can
    // ever be built by taking one apart.
    fn bare(t: &Type, me: (&str, usize), seen: &mut Vec<(String, usize)>) -> bool {
        match t {
            Type::Rec(n, args) if (n.as_str(), args.len()) == me => true,
            Type::Rec(n, args) if !seen.contains(&(n.clone(), args.len())) => {
                seen.push((n.clone(), args.len()));
                match recursive_definition(n, args.len()) {
                    Some((ps, b)) => b
                        .subst(&|v| ps.iter().position(|p| p == v).map(|i| args[i].clone()))
                        .is_ok_and(|b| bare(&b, me, seen)),
                    None => false,
                }
            }
            Type::Union(ms) => ms.iter().any(|m| bare(m, me, seen)),
            _ => false,
        }
    }
    if bare(&body, (name, params.len()), &mut Vec::new()) {
        let short = name.rsplit('.').next().unwrap_or(name);
        return Err(format!(
            "type `{short}` refers to itself with nothing in between: \
             put it inside a tuple, list, map or similar (`list<{short}>`, `({short}, int)`)"
        ));
    }
    define_recursive(name, params.clone(), body.clone());
    let body = recheck(&body)?;
    define_recursive(name, params, body);
    Ok(())
}

/// The full names of the recursive `type`s defined so far, with their
/// numbers of type parameters.
pub fn recursive_names() -> Vec<(String, usize)> {
    RECURSIVE.with(|r| r.borrow().keys().cloned().collect())
}

/// The definition of the recursive `type` `name` of `args` type arguments, if
/// known.
pub fn recursive_definition(name: &str, args: usize) -> Option<(Vec<String>, Type)> {
    RECURSIVE.with(|r| r.borrow().get(&(name.to_string(), args)).cloned())
}

/// How many times shallow run-time tests look into a recursive type (both
/// [`Type::disjoint`] and the code generator's guards use it).
pub const RECURSION_DEPTH: u32 = 2;

/// What a shallow run-time test (`is_integer`, `is_list`, ...) sees of a value.
fn tag(t: &Type) -> u8 {
    match t {
        Type::Int | Type::Int64 => 0,
        Type::Float => 1,
        // A server may be a registered name, an atom (or a pid or a tuple:
        // see `disjoint_at`). `atom<#node>` is an atom.
        t if t.tagged_parts().is_some() => t.tagged_parts().map_or(11, |(k, _)| k.shape),
        Type::Bool | Type::Atom | Type::AtomLit(_) | Type::Void | Type::Server(_) => 2,
        Type::String | Type::Bytes => 3,
        Type::List(_) => 4,
        Type::Tuple(_) => 5,
        // (A struct's record is not a map, but the type checker does not
        // tell them apart yet.)
        Type::Map(..) | Type::Struct(..) | Type::Interface(..) => 6,
        Type::Union(_) | Type::Named(..) | Type::Pattern(..) => 7,
        Type::Var(_) => 8,
        // A stream is a fun at run time.
        Type::Fn(..) => 10,
        // (Only among a function type's parameters.)
        Type::Rest => 11,
        Type::Native(n, _) if n == "stream" => 10,
        Type::Native(..) => 11,
        Type::Rec(..) => 7,
    }
}

impl Type {
    /// Whether no value has both types, as told by shallow run-time tests:
    /// the kind of term, a tuple's size, and atom names. Two lists (or maps) are
    /// never disjoint: the empty one belongs to both.
    /// `unknown`: any value, which only `match` and `Unknown.to` look into.
    pub fn unknown() -> Type {
        Type::Native(UNKNOWN.into(), Vec::new())
    }

    pub fn is_unknown(&self) -> bool {
        matches!(self, Type::Native(n, _) if n == UNKNOWN)
    }

    /// Whether `unknown` occurs in the type (not looking into recursive
    /// types or structs).
    pub fn has_unknown(&self) -> bool {
        match self {
            t if t.is_unknown() => true,
            Type::List(e) | Type::Server(e) => e.has_unknown(),
            Type::Map(k, v) => k.has_unknown() || v.has_unknown(),
            Type::Tuple(ts) | Type::Union(ts) | Type::Native(_, ts) | Type::Struct(_, ts) | Type::Interface(_, ts) | Type::Named(_, ts) | Type::Rec(_, ts) => ts.iter().any(Type::has_unknown),
            Type::Fn(ps, r) => ps.iter().any(Type::has_unknown) || r.has_unknown(),
            _ => false,
        }
    }

    pub fn disjoint(a: &Type, b: &Type) -> bool {
        Type::disjoint_at(a, b, 0)
    }

    /// [`Type::disjoint`] without looking into recursive types: one may
    /// overlap anything.
    pub fn disjoint_without_unfolding(a: &Type, b: &Type) -> bool {
        Type::disjoint_at(a, b, RECURSION_DEPTH)
    }

    fn disjoint_at(a: &Type, b: &Type, depth: u32) -> bool {
        let disjoint = |x: &Type, y: &Type| Type::disjoint_at(x, y, depth);
        match (a, b) {
            // A type parameter may stand for any type, and an `unknown` is one.
            (Type::Var(_), _) | (_, Type::Var(_)) => false,
            (u, _) | (_, u) if u.is_unknown() => false,
            // A recursive type is looked into a few levels deep; past that
            // (or before its definition is known) it may overlap anything.
            (Type::Rec(..), _) | (_, Type::Rec(..)) => {
                if a == b || depth >= RECURSION_DEPTH {
                    return false;
                }
                match (a.unfold_known(), b.unfold_known()) {
                    (Some(x), Some(y)) => Type::disjoint_at(&x, &y, depth + 1),
                    _ => false,
                }
            }
            (Type::Union(xs), _) => xs.iter().all(|x| disjoint(x, b)),
            (_, Type::Union(ys)) => ys.iter().all(|y| disjoint(a, y)),
            (Type::AtomLit(x), Type::AtomLit(y)) => x != y,
            (Type::AtomLit(x), Type::Bool) | (Type::Bool, Type::AtomLit(x)) => x != "true" && x != "false",
            (Type::AtomLit(x), Type::Void) | (Type::Void, Type::AtomLit(x)) => x != "ok",
            (Type::Tuple(xs), Type::Tuple(ys)) => xs.len() != ys.len() || xs.iter().zip(ys).any(|(x, y)| disjoint(x, y)),
            // Two structs differ in their record; the same struct with other
            // type arguments does not.
            (Type::Struct(x, _), Type::Struct(y, _)) => x != y,
            // Any struct may implement an interface.
            // (A server may implement one too.)
            (Type::Interface(..), Type::Struct(..) | Type::Interface(..) | Type::Map(..) | Type::Server(_))
            | (Type::Struct(..) | Type::Map(..) | Type::Server(_), Type::Interface(..)) => false,
            (Type::Interface(..), t) | (t, Type::Interface(..)) if t.is_kind("pid") => false,
            // An `Iterable` may also be a list or a stream (a fun).
            (Type::Interface(i, _), Type::List(_) | Type::Fn(..)) | (Type::List(_) | Type::Fn(..), Type::Interface(i, _)) if i == ITERABLE => false,
            (Type::Interface(i, _), Type::Native(n, _)) | (Type::Native(n, _), Type::Interface(i, _)) if i == ITERABLE && n == "stream" => false,
            // A server may be a pid.
            (Type::Server(_), t) | (t, Type::Server(_)) if t.is_kind("pid") => false,
            // A server opened per key is `{via, Module, {Pool, Key, Node}}`, a
            // supervisor's child `{Name, Node}`, two atoms.
            (Type::Server(_), Type::Tuple(ts)) | (Type::Tuple(ts), Type::Server(_)) => match ts.len() {
                3 => false,
                2 => ts.iter().any(|t| disjoint(t, &Type::Atom)),
                _ => true,
            },
            _ => tag(a) != tag(b),
        }
    }

    /// The union of `members`: nested unions are flattened, duplicates dropped,
    /// atom literals absorbed by `atom`. Members must be disjoint (see
    /// [`Type::disjoint`]); one member is the type itself.
    pub fn union(members: Vec<Type>) -> std::result::Result<Type, String> {
        let mut flat: Vec<Type> = Vec::new();
        for m in members {
            match m {
                Type::Union(inner) => flat.extend(inner),
                Type::Void => return Err("`void` cannot be part of a union".into()),
                m => flat.push(m),
            }
        }
        if let Some(other) = flat.iter().find(|t| !t.is_unknown()).filter(|_| flat.iter().any(Type::is_unknown)) {
            return Err(format!("`unknown` is already any value, so it cannot form a union (`unknown | {other}`): write `unknown`"));
        }
        if flat.contains(&Type::Atom) {
            flat.retain(|t| !matches!(t, Type::AtomLit(_)));
        }
        if LENIENT.with(|c| c.get()) > 0 {
            let mut out: Vec<Type> = Vec::new();
            for m in flat {
                if !out.contains(&m) {
                    out.push(m);
                }
            }
            out.sort_by_key(union_order);
            return Ok(if out.len() == 1 { out.pop().unwrap() } else { Type::Union(out) });
        }
        let mut out: Vec<Type> = Vec::new();
        for m in flat {
            if !out.contains(&m) {
                out.push(m);
            }
        }
        // Another module's type name, or a pattern, is checked once it is
        // replaced.
        let named = out.iter().any(|t| matches!(t, Type::Named(..) | Type::Pattern(..)));
        for (i, a) in out.iter().enumerate().filter(|_| !named) {
            for b in &out[i + 1..] {
                if !Type::disjoint(a, b) {
                    if let Some(v) = [a, b].into_iter().find(|t| matches!(t, Type::Var(_))) {
                        let other = if v == a { b } else { a };
                        let hint = if matches!(other, Type::Var(_)) {
                            String::new()
                        } else {
                            format!(" (for \"a value or nothing\" use `Option<{v}>`, which is `(#ok, {v}) | #none`)")
                        };
                        return Err(format!(
                            "type parameter `{v}` may stand for any type, `{other}` too, so they cannot form a union{hint}"
                        ));
                    }
                    return Err(format!("`{a}` and `{b}` cannot be told apart at run time, so they cannot form a union"));
                }
            }
        }
        out.sort_by_key(union_order);
        Ok(if out.len() == 1 { out.pop().unwrap() } else { Type::Union(out) })
    }

    /// The members of a union, or the type itself (a recursive type is
    /// looked into first).
    pub fn members(&self) -> Vec<Type> {
        match self {
            Type::Union(ms) => ms.iter().flat_map(|m| m.members()).collect(),
            Type::Rec(..) => match self.unfold_known() {
                Some(t) => t.members(),
                None => vec![self.clone()],
            },
            t => vec![t.clone()],
        }
    }

    /// A recursive type's definition, one level deep, with its arguments in
    /// place; any other type as it is.
    pub fn unfold(&self) -> Type {
        self.unfold_known().unwrap_or_else(|| self.clone())
    }

    /// [`Type::unfold`], or `None` for a recursive type not defined yet.
    pub fn unfold_known(&self) -> Option<Type> {
        let mut t = self.clone();
        // A recursive type unfolds to something else than itself (a union
        // of recursive types counts as one level).
        for _ in 0..64 {
            let Type::Rec(name, args) = &t else { return Some(t) };
            let (params, body) = recursive_definition(name, args.len())?;
            // The definition was checked when it was made.
            t = lenient(|| body.subst(&|v| params.iter().position(|p| p == v).map(|i| args[i].clone()))).ok()?;
        }
        None
    }

    /// The type with atom literal types widened to `atom` (`(#ok, int)` is
    /// `(atom, int)`). A union whose widened members would overlap stays.
    pub fn widen(&self) -> Type {
        match self {
            Type::AtomLit(_) => Type::Atom,
            Type::List(e) => Type::list(e.widen()),
            Type::Server(m) => Type::Server(Box::new(m.widen())),
            Type::Fn(ps, r) => Type::Fn(ps.iter().map(Type::widen).collect(), Box::new(r.widen())),
            Type::Map(k, v) => Type::map(k.widen(), v.widen()),
            Type::Tuple(items) => Type::Tuple(items.iter().map(Type::widen).collect()),
            Type::Union(ms) => Type::union(ms.iter().map(Type::widen).collect()).unwrap_or_else(|_| self.clone()),
            Type::Struct(n, args) => Type::Struct(n.clone(), args.iter().map(Type::widen).collect()),
            Type::Interface(n, args) => Type::Interface(n.clone(), args.iter().map(Type::widen).collect()),
            // A tag stays: `atom<#node>` is no `atom<#table>`.
            Type::Native(n, args) if n == TAGGED => match self.tagged_parts() {
                Some((k, Some(tag))) if k.tag != Tag::Mark => Type::Native(n.clone(), vec![args[0].clone(), tag.widen()]),
                _ => self.clone(),
            },
            Type::Native(n, args) => Type::Native(n.clone(), args.iter().map(Type::widen).collect()),
            Type::Rec(n, args) => Type::Rec(n.clone(), args.iter().map(Type::widen).collect()),
            t => t.clone(),
        }
    }

    /// Replaces `type` names with `lookup`'s answer and rebuilds unions (which
    /// checks them).
    pub fn resolve(&self, lookup: &dyn Fn(&str, Vec<Type>) -> std::result::Result<Type, String>) -> std::result::Result<Type, String> {
        Ok(match self {
            Type::Named(n, args) => lookup(n, args.iter().map(|a| a.resolve(lookup)).collect::<std::result::Result<_, _>>()?)?,
            Type::List(e) => Type::list(e.resolve(lookup)?),
            Type::Server(m) => Type::Server(Box::new(m.resolve(lookup)?)),
            Type::Fn(ps, r) => Type::Fn(
                splice(ps, ps.iter().map(|t| t.resolve(lookup)).collect::<std::result::Result<_, _>>()?),
                Box::new(r.resolve(lookup)?),
            ),
            Type::Map(k, v) => Type::map(k.resolve(lookup)?, v.resolve(lookup)?),
            Type::Tuple(items) => Type::Tuple(items.iter().map(|t| t.resolve(lookup)).collect::<std::result::Result<_, _>>()?),
            Type::Union(ms) => Type::union(ms.iter().map(|t| t.resolve(lookup)).collect::<std::result::Result<_, _>>()?)?,
            Type::Struct(n, args) => Type::Struct(n.clone(), args.iter().map(|a| a.resolve(lookup)).collect::<std::result::Result<_, _>>()?),
            Type::Interface(n, args) => Type::Interface(n.clone(), args.iter().map(|a| a.resolve(lookup)).collect::<std::result::Result<_, _>>()?),
            Type::Native(n, args) => {
                let t = Type::Native(n.clone(), args.iter().map(|a| a.resolve(lookup)).collect::<std::result::Result<_, _>>()?);
                if let Some((k, Some(Type::Void))) = t.tagged_parts().filter(|(k, _)| k.tag == Tag::Mark) {
                    return Err(format!("the tag of a `{}` says what made it, as in `{TAGGED}<#{}, #mine>`: it cannot be `void`", k.name, k.name));
                }
                t
            }
            Type::Rec(n, args) => Type::Rec(n.clone(), args.iter().map(|a| a.resolve(lookup)).collect::<std::result::Result<_, _>>()?),
            Type::Pattern(n, args) => Type::Pattern(n.clone(), args.iter().map(|a| a.resolve(lookup)).collect::<std::result::Result<_, _>>()?),
            t => t.clone(),
        })
    }

    /// Replaces type parameters with `f`'s answer (those it leaves stay), and
    /// rebuilds unions.
    pub fn subst(&self, f: &dyn Fn(&str) -> Option<Type>) -> std::result::Result<Type, String> {
        Ok(match self {
            Type::Var(n) => match keyed(n) {
                Some((e, k)) => {
                    let part = |n: &str| match n.strip_prefix('#') {
                        Some(a) => Type::AtomLit(a.into()),
                        None if n == "atom" => Type::Atom,
                        None => f(n).unwrap_or_else(|| Type::Var(n.into())),
                    };
                    value_of(&part(e), &part(k))?
                }
                None => f(n).unwrap_or_else(|| self.clone()),
            },
            Type::List(e) => Type::list(e.subst(f)?),
            Type::Server(m) => Type::Server(Box::new(m.subst(f)?)),
            Type::Fn(ps, r) => Type::Fn(splice(ps, ps.iter().map(|t| t.subst(f)).collect::<std::result::Result<_, _>>()?), Box::new(r.subst(f)?)),
            Type::Map(k, v) => Type::map(k.subst(f)?, v.subst(f)?),
            Type::Tuple(items) => Type::Tuple(items.iter().map(|t| t.subst(f)).collect::<std::result::Result<_, _>>()?),
            Type::Union(ms) => Type::union(ms.iter().map(|t| t.subst(f)).collect::<std::result::Result<_, _>>()?)?,
            Type::Struct(n, args) => Type::Struct(n.clone(), args.iter().map(|t| t.subst(f)).collect::<std::result::Result<_, _>>()?),
            Type::Interface(n, args) => Type::Interface(n.clone(), args.iter().map(|t| t.subst(f)).collect::<std::result::Result<_, _>>()?),
            Type::Native(n, args) => Type::Native(n.clone(), args.iter().map(|t| t.subst(f)).collect::<std::result::Result<_, _>>()?),
            Type::Rec(n, args) => Type::Rec(n.clone(), args.iter().map(|t| t.subst(f)).collect::<std::result::Result<_, _>>()?),
            Type::Named(n, args) => Type::Named(n.clone(), args.iter().map(|t| t.subst(f)).collect::<std::result::Result<_, _>>()?),
            Type::Pattern(n, args) => Type::Pattern(n.clone(), args.iter().map(|t| t.subst(f)).collect::<std::result::Result<_, _>>()?),
            t => t.clone(),
        })
    }

    /// The type parameters in the type, each once, in order.
    pub fn vars(&self, out: &mut Vec<String>) {
        let mut add = |n: &str| {
            if !out.iter().any(|o| o == n) {
                out.push(n.to_string());
            }
        };
        self.each_var(&mut |n| match keyed(n) {
            Some((e, k)) => [e, k].into_iter().filter(|p| !p.starts_with('#') && *p != "atom").for_each(&mut add),
            None => add(n),
        });
    }

    /// Each type parameter where it stands, `E[K]` as one.
    pub fn each_var(&self, f: &mut dyn FnMut(&str)) {
        match self {
            Type::Var(n) => f(n),
            Type::List(e) | Type::Server(e) => e.each_var(f),
            Type::Fn(ps, r) => {
                ps.iter().for_each(|t| t.each_var(f));
                r.each_var(f);
            }
            Type::Map(k, v) => {
                k.each_var(f);
                v.each_var(f);
            }
            Type::Tuple(ts) | Type::Union(ts) | Type::Named(_, ts) | Type::Struct(_, ts) | Type::Interface(_, ts) | Type::Native(_, ts) | Type::Rec(_, ts) | Type::Pattern(_, ts) => {
                ts.iter().for_each(|t| t.each_var(f))
            }
            _ => {}
        }
    }

    pub fn list(elem: Type) -> Type {
        Type::List(Box::new(elem))
    }

    pub fn map(key: Type, value: Type) -> Type {
        Type::Map(Box::new(key), Box::new(value))
    }
}

impl std::fmt::Display for Type {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if let Some(name) = tag_name(self) {
            return f.write_str(&name);
        }
        if let Some((k, m)) = self.topic_parts() {
            return write!(f, "Topic<{k}, {m}>");
        }
        match self.tagged_parts() {
            Some((k, Some(tag))) if ["atom", "pid", "ref", "task"].contains(&k.name) => return write!(f, "{}<{tag}>", k.name),
            Some((Kind { lib: Some(name), .. }, None)) if !["atom", "pid", "task", "Topic"].contains(name) => return f.write_str(name),
            _ => {}
        }
        let s = match self {
            Type::Int => "int",
            Type::Int64 => "int64",
            Type::Float => "float",
            Type::Bool => "bool",
            Type::Void => "void",
            Type::Atom => "atom",
            Type::String => "string",
            Type::Bytes => "bytes",
            // The element type of an empty list literal is only known from context.
            Type::List(elem) if **elem == Type::Void => return f.write_str("list<?>"),
            Type::List(elem) => return write!(f, "list<{elem}>"),
            Type::Server(m) => return write!(f, "server<{m}>"),
            Type::Fn(ps, r) => {
                let items: Vec<String> = ps.iter().chain([&**r]).map(|t| t.to_string()).collect();
                return write!(f, "Fn<{}>", items.join(", "));
            }
            Type::Rest => "...",
            // `int | float` (lib/Core.potion).
            Type::Union(ms) if **ms == [Type::Float, Type::Int] => "number",
            Type::Map(k, _) if **k == Type::Void => return f.write_str("map<?, ?>"),
            Type::Map(k, v) => return write!(f, "map<{k}, {v}>"),
            Type::AtomLit(a) => return write!(f, "#{}", atom_text(a)),
            Type::Named(n, args) | Type::Struct(n, args) | Type::Interface(n, args) | Type::Rec(n, args) if args.is_empty() => return f.write_str(n),
            Type::Named(n, args) | Type::Struct(n, args) | Type::Interface(n, args) | Type::Rec(n, args) => {
                let args: Vec<String> = args.iter().map(|t| t.to_string()).collect();
                return write!(f, "{n}<{}>", args.join(", "));
            }
            Type::Var(n) => return f.write_str(n),
            Type::Pattern(n, args) => {
                let args: Vec<String> = args.iter().map(|t| t.to_string()).collect();
                return write!(f, "{n}({})", args.join(", "));
            }
            Type::Native(n, args) if args.is_empty() => return f.write_str(n),
            Type::Native(n, args) => {
                let args: Vec<String> = args.iter().map(|t| t.to_string()).collect();
                return write!(f, "{n}<{}>", args.join(", "));
            }
            Type::Union(ms) => {
                let ms: Vec<String> = ms.iter().map(|t| t.to_string()).collect();
                return f.write_str(&ms.join(" | "));
            }
            Type::Tuple(items) if items.len() == 1 => return write!(f, "({},)", items[0]),
            Type::Tuple(items) => {
                let items: Vec<String> = items.iter().map(|t| t.to_string()).collect();
                return write!(f, "({})", items.join(", "));
            }
        };
        f.write_str(s)
    }
}

/// The name of a `NamedArg` that is `...args`.
pub const SPREAD: &str = "...";

/// `E[K]`, the type of what stands beside key `K` in an `E`, is a type
/// parameter of that name until `E` is known: the names of `E` and `K`
/// (or `#port`, `atom`).
pub fn keyed(name: &str) -> Option<(&str, &str)> {
    name.strip_suffix(']')?.split_once('[')
}

/// `E[K]` for these types: on `(#port, int) | (#name, string)`, `#port`
/// gives `int`. An `atom` may be any of the keys.
pub fn value_of(e: &Type, k: &Type) -> std::result::Result<Type, String> {
    let unknown = |t: &Type| *t == Type::Void || matches!(t, Type::Var(n) if n == "?");
    if let Some(t) = [e, k].into_iter().find(|t| unknown(t)) {
        return Ok(t.clone());
    }
    let key = match k {
        Type::AtomLit(a) => format!("#{a}"),
        Type::Var(n) => n.clone(),
        k if k.members().iter().all(|m| matches!(m, Type::Atom | Type::AtomLit(_))) => "atom".into(),
        k => return Err(format!("a key is an atom, not a `{k}`")),
    };
    if let Type::Var(n) = e {
        return Ok(Type::Var(format!("{n}[{key}]")));
    }
    if e.is_unknown() {
        return Ok(e.clone());
    }
    // (A type parameter is any atom here.)
    let any = Type::Atom;
    let k = if matches!(k, Type::Var(_)) { &any } else { k };
    let mut values: Vec<Type> = Vec::new();
    let mut keys: Vec<String> = Vec::new();
    let mut bare = false;
    for m in e.members() {
        match &m {
            Type::Tuple(ts) if ts.len() == 2 => {
                if !Type::disjoint(&ts[0], k) && !values.contains(&ts[1]) {
                    values.push(ts[1].clone());
                }
                for t in ts[0].members() {
                    let shown = match t {
                        Type::AtomLit(a) => format!("`#{}`", atom_text(&a)),
                        Type::String => "string keys".into(),
                        t => format!("`{t}` keys"),
                    };
                    if !keys.contains(&shown) {
                        keys.push(shown);
                    }
                }
            }
            m => bare |= matches!(k, Type::AtomLit(_)) && m == k,
        }
    }
    if values.is_empty() {
        let has = if keys.is_empty() { "it has no keys".to_string() } else { format!("it has {}", keys.join(", ")) };
        let hint = if bare { format!(" (`{k}` is there as an atom, without a value)") } else { String::new() };
        let a = if e.to_string().starts_with(['a', 'e', 'i', 'o', 'u', 'A', 'E', 'I', 'O', 'U']) { "an" } else { "a" };
        return Err(format!("{a} `{e}` has no key `{k}`: {has}{hint}"));
    }
    let shown: Vec<String> = values.iter().map(|t| format!("`{t}`")).collect();
    Type::union(values).map_err(|_| {
        format!("key `{k}` may be beside {} in a `{e}`, and those form no type: write the type with its keys, as in `[port: int]`", shown.join(" or "))
    })
}

/// Whether a type parameter stands for any number of types: `...A`.
pub fn many(name: &str) -> bool {
    name.starts_with("...")
}

/// The types a `...A` stands for, as one: a tuple, or another `...B`.
pub fn pack(ts: &[Type]) -> Type {
    match ts {
        [Type::Var(n)] if many(n) => ts[0].clone(),
        _ => Type::Tuple(ts.to_vec()),
    }
}

/// `...A` among types, once `A` is known, by the types of its tuple.
fn splice(before: &[Type], after: Vec<Type>) -> Vec<Type> {
    before.iter().zip(after).flat_map(|(b, a)| match (b, a) {
        (Type::Var(n) | Type::Named(n, _), Type::Tuple(ts)) if many(n) => ts,
        (_, a) => vec![a],
    }).collect()
}

impl Type {
    /// A function type as `(int, string) -> bool`.
    pub fn arrow_text(&self) -> String {
        match self {
            Type::Fn(ps, r) => format!("({}) -> {r}", ps.iter().map(|t| t.to_string()).collect::<Vec<_>>().join(", ")),
            t => t.to_string(),
        }
    }
}

impl Type {
    /// `` `Status` (`#on | #off`) ``: a union's or a tuple's name does not say
    /// what it takes, unless it is one everyone knows (`Option<int>`).
    pub fn explained(&self) -> String {
        match self {
            Type::Union(_) | Type::Tuple(_) if tag_name(self).is_some_and(|n| !n.ends_with('>') && n != "number") => format!("`{self}` (`{}`)", self.text()),
            t => format!("`{t}`"),
        }
    }

    /// The type written out, the same in every module: for what is compared
    /// or kept, where the text of messages may name a tagged type.
    pub fn text(&self) -> String {
        let before = TAG_NAMES.with(|n| std::mem::replace(&mut n.borrow_mut().off, true));
        let text = self.to_string();
        TAG_NAMES.with(|n| n.borrow_mut().off = before);
        text
    }
}

/// The order of a union's members: by how they are written, with atoms
/// after tuples as when they were written `:ok`, so that `Option<T>` reads
/// `(#ok, T) | #none`. (The text itself settles any tie.) The names of
/// tagged types do not count: which are known changes while compiling.
fn union_order(t: &Type) -> (String, String) {
    let text = t.text();
    (text.replace('#', ":"), text)
}

/// How an atom is written after `#`: `ok`, or `"hello world"` quoted.
pub fn atom_text(a: &str) -> String {
    let plain = a.chars().next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && a.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    if plain { a.to_string() } else { format!("{a:?}") }
}

/// `type Result = (#ok, int) | (#error, string);` inside a module.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct TypeDecl {
    pub name: String,
    /// `type Result<T, E> = ...`: the type parameters, empty for a plain name.
    pub params: Vec<String>,
    /// `type Response<T, E = string>`: the default of each parameter (empty,
    /// or one per parameter; defaults come last and may name earlier ones).
    pub defaults: Vec<Option<Type>>,
    /// `native type server<T>: pid<T.receive>;` (lib/Core.potion only): the
    /// type its values convert to, as written. `T.receive` is the message
    /// type of server `T`'s `receive`.
    pub converts_to: Option<Type>,
    /// `export type`: other modules may name it (`Shop.Price`); exported
    /// types of `lib` modules are usable everywhere by their bare name.
    pub export: bool,
    /// `native type int;` in lib/Core.potion: a type the compiler implements
    /// (`ty` is it, with `Var`s for its parameters).
    pub native: bool,
    pub ty: Type,
    pub span: Span,
}

impl TypeDecl {
    /// The numbers of type arguments a use of this declaration may have:
    /// `type Response<T, E = string>` takes 1 or 2. Declarations of one name
    /// are told apart by it.
    pub fn takes(&self) -> std::ops::RangeInclusive<usize> {
        if self.params.iter().any(|p| many(p)) {
            return self.params.len() - 1..=255;
        }
        self.defaults.iter().position(Option::is_some).unwrap_or(self.params.len())..=self.params.len()
    }

    /// Whether this declaration, `full` by its full name, was found to refer
    /// to itself (not only to another one of its name).
    pub fn refers_to_itself(&self, full: &str) -> bool {
        matches!(&self.ty, Type::Rec(n, args) if n == full && args.len() == self.params.len())
    }

    /// `args`, with those for a `...In` as one.
    pub fn packed(&self, args: Vec<Type>) -> std::result::Result<Vec<Type>, String> {
        let at = self.params.iter().position(|p| many(p));
        let after = at.map_or(0, |at| self.params.len() - at - 1);
        let under = match at {
            Some(at) if args.len() >= at + after => at..args.len() - after,
            _ => 0..0,
        };
        if let Some((_, t)) = args.iter().enumerate().find(|(i, t)| !under.contains(i) && matches!(t, Type::Var(n) if many(n))) {
            return Err(format!("`{t}` is any number of types, and `{}` takes one there", self.name));
        }
        if at.is_none() || args.len() < self.params.len() - 1 {
            return Ok(args);
        }
        Ok([&args[..under.start], &[pack(&args[under.clone()])], &args[under.end..]].concat())
    }

    /// The first number of type arguments both this and `other`, of the same
    /// name, take.
    pub fn clash(&self, other: &TypeDecl) -> Option<usize> {
        self.takes().find(|n| self.name == other.name && other.takes().contains(n))
    }
}

/// `export native sigil r: regex;`: a sigil the compiler implements
/// (`r"\d+"`), declared in lib/Core.potion so that it has a place in the
/// source. Nothing reads it to write, check or compile the literals.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct SigilDecl {
    /// The letter before the quote: `r`.
    pub name: String,
    /// The type of its literals.
    pub ty: Type,
    pub export: bool,
    pub span: Span,
}

/// `pattern Circle(r: float) -> (#circle, r);`: another spelling of a shape,
/// usable as a value, in patterns and in types. Every use is replaced by the
/// shape (see [`crate::patterns`]); the pattern itself is not compiled.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct PatternDecl {
    pub name: String,
    /// `pattern Ok<T>(value: T)`: the type parameters.
    pub type_params: Vec<String>,
    /// The parameters (no defaults): each is used once in the shape.
    pub params: Vec<Param>,
    /// The shape: tuples, lists, maps, structs, constants, the parameters
    /// and other patterns.
    pub body: Expr,
    /// `export pattern`: other modules may use it (`Shapes.Circle(2.0)`);
    /// those of `Core` are known everywhere by their name.
    pub export: bool,
    pub span: Span,
}

/// What an annotation is written on.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum AnnotationTarget {
    /// A function of the declaration, by name.
    Function(String),
    /// A struct's field, by name.
    Field(String),
}

/// `export const READ = 0b100;`, `const TIMEOUT: float = 5;` in the body of
/// a module, struct or server. After [`crate::consts`] `value` is the
/// computed value (a literal); after the type checker `ty` is its type.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ConstDecl {
    pub name: String,
    /// The type written, if any.
    pub ty: Option<Type>,
    pub value: Expr,
    pub export: bool,
    /// Used by code, or by a constant that is (set by [`crate::consts`]).
    pub used: bool,
    /// `@embed("welcome.txt")` before it, which gives its value.
    pub embed: Option<crate::embed::Embed>,
    pub span: Span,
}

/// `@Http.get("/orders/${id}")` above a function, `@Json.name("created_at")`
/// before a struct's field, `@annotation<Field>` above a function that is
/// an annotation.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Annotation {
    pub target: AnnotationTarget,
    /// The function as written (`Http.get`, `get`), its module by its full
    /// name after `resolve`.
    pub name: String,
    pub type_args: Vec<Type>,
    pub args: Vec<Expr>,
    pub span: Span,
    /// Where the function or field it goes on is.
    pub on: Span,
    /// The JSON key it gives a field: its function gives a `Json.Key`
    /// (computed by [`crate::consts`]).
    pub key: Option<String>,
    /// What [`crate::consts`] found wrong with it by computing: told once the
    /// type checker is content with it.
    pub problem: Option<CompileError>,
    /// The functions marked `@validates` that validate it (with those before
    /// it) and that [`crate::consts`] cannot compute: they are run once the
    /// program is checked (see [`crate::runner`]).
    pub asks: Vec<Ask>,
}

/// A call to run while compiling.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Ask {
    /// The module of the function and its name.
    pub module: String,
    pub function: String,
    /// Constants.
    pub args: Vec<Expr>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Module {
    /// The full name: `System.Math` for `namespace System; module Math`.
    pub name: String,
    /// `namespace System.Text;` at the top of the file.
    pub namespace: Option<String>,
    /// `use System;` lines, in order.
    pub uses: Vec<Use>,
    /// `pure module`: every function in it is pure.
    pub pure: bool,
    pub functions: Vec<Function>,
    /// `native function`s (lib/Core.potion only): declarations, kept out of
    /// `functions` so that nothing checks or compiles them.
    pub natives: Vec<Function>,
    pub span: Span,
    /// `extern module` declarations in the same file.
    pub externs: Vec<ExternModule>,
    /// The file's `extern sql` blocks (only on its first declaration, the
    /// one that holds the file's extern blocks).
    pub sql_externs: Vec<ExternSql>,
    /// `type` declarations (already substituted into every type of the file).
    pub types: Vec<TypeDecl>,
    /// `pattern` declarations (replaced by their shapes wherever they are
    /// used, see [`crate::patterns`]).
    pub patterns: Vec<PatternDecl>,
    /// `native sigil r: regex;` (lib/Core.potion only): declarations of the
    /// compiler's own sigils, a place in the source for them.
    pub sigils: Vec<SigilDecl>,
    /// `native struct Field(...) { ... }` (lib/Core/Field.potion only): the
    /// compiler gives what it has, and there are no values of it. (Its
    /// functions, without a body, are in `natives`.)
    pub native: bool,
    /// `struct User { name: string, ... }`: the file declares a struct, a
    /// module whose name is also a type. `None` for a `module`.
    pub fields: Option<Vec<StructField>>,
    /// `struct Page<T>`: the struct's type parameters.
    pub type_params: Vec<String>,
    /// `struct Page<T, E = string>`: the default of each type parameter
    /// (empty, or one per parameter; defaults come last).
    pub type_defaults: Vec<Option<Type>>,
    /// Extern structs declared in other files (see [`ExternStruct`]): before
    /// type checking, the shared ones (`export struct`), which this
    /// declaration can name; the type checker adds the others it meets in
    /// other declarations' types, for the code generator.
    pub extern_structs: Vec<ExternStruct>,
    /// The generic structs of the program this declaration can see, for the
    /// code generator (see [`CheckedStruct`]); set by the type checker.
    pub checked_structs: Vec<CheckedStruct>,
    /// The file's other declarations (its `struct`s), on the declaration
    /// [`crate::parser::parse`] returns: the file's `module`, or its first
    /// struct. [`Module::split`] separates them.
    pub structs: Vec<Module>,
    /// A struct declared inside a module: that module's full name (only it
    /// may use the struct).
    pub private_to: Option<String>,
    /// A module's own structs, by their short names (`Item` for `Shop.Item`).
    pub private_structs: Vec<String>,
    /// `server Cache(...) { ... }`: a struct (its fields are the state) that
    /// also runs as a `gen_server`.
    pub server: bool,
    /// `supervisor App(strategy: #one_for_one) { child ...; }`.
    pub supervisor: Option<Supervisor>,
    /// `extern server Database(url: string) { function start(...) ...; }`:
    /// a library's process, started by `start` and reached by the name it
    /// is registered under. Its fields are `start`'s arguments; it is not a
    /// `server` (no state of its own, no `call` or `cast`).
    pub extern_server: bool,
    /// `partial module Shop`: one part of a declaration split over files
    /// (see `crate::partial`). After merging, the merged declaration.
    pub partial: bool,
    /// A struct or server written with its parentheses (its fields); a
    /// part of a `partial` one without them has `fields: Some(vec![])`.
    pub parens: bool,
    /// The files of the declaration's group (`User.potion`, then the
    /// `User.<part>.potion` files): `Span::file` indexes this. Empty when
    /// there is only one file.
    pub parts: Vec<std::path::PathBuf>,
    /// `migrate 0.1 to 0.2 { ... }` blocks of a server or struct.
    pub migrations: Vec<Migration>,
    /// Warnings found while checking it that the module's code alone does
    /// not show (a Rust module that is not found).
    pub notes: Vec<crate::error::Warning>,
    /// Warnings of the type checker (a `let` that is never reassigned),
    /// replaced by each check.
    pub lints: Vec<crate::error::Warning>,
    /// `interface Money for T { ... }`: the declaration is an interface; its
    /// functions are in `natives` (without a body) and `functions` (with a
    /// default body).
    pub interface: Option<InterfaceDecl>,
    /// `struct Euro(cents: int): Money, Node`: the interfaces it implements
    /// (names until `resolve::qualified_types` makes them
    /// `Type::Interface`), with where each is written.
    pub implements: Vec<(Type, crate::error::Span)>,
    /// `provide struct DiskCheck(): Check`, and the entries of a `provide {
    /// ... }` block (see [`crate::provide`]).
    pub provide: Provides,
    /// Tests: the `test` blocks, and where test code may be (see [`Tests`]).
    pub tests: Tests,
    /// The `///` documentation of the declaration and its items.
    pub docs: Docs,
    /// The annotations of its functions and fields, in written order.
    pub annotations: Vec<Annotation>,
    /// A file's `@Allow.<name>` lines, on its first declaration.
    pub allows: Vec<crate::allow::Allow>,
    /// The calls of functions marked `@Allow.unused_result(in_callers: true)`,
    /// found by the type checker.
    pub quiet: Vec<Span>,
    /// `export const READ = 0b100;`: its constants, computed when compiling
    /// and copied to where they are used (see [`crate::consts`]).
    pub consts: Vec<ConstDecl>,
    /// Declared in the lib (lib/*.potion). Where a short name could mean it
    /// or a module of the program (`Math` with `use System;` and a
    /// `System.Math`), the program's wins.
    pub lib: bool,
    /// In a program with modules named like lib modules: those names, each
    /// with the one the program's module has (see [`crate::own`]).
    pub replaced: Vec<(String, String)>,
}

/// What a declaration gives to `= provided` parameters and fields.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct Provides {
    /// `provide struct DiskCheck(): Check { ... }`: where `provide` is.
    pub marked: Option<Span>,
    /// The entries of a `provide { ... }` block; entry `k` is the function
    /// `entry@k` of the block's module, whose return type is the entry's.
    pub entries: Vec<ProvideEntry>,
}

/// `SqlDatabase as Reports: App.ReportsDb` in a `provide { ... }` block.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ProvideEntry {
    /// The name after `as`.
    pub name: Option<String>,
    pub kind: ProvideKind,
    pub span: Span,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum ProvideKind {
    /// Built each time a value is left out.
    Each,
    /// `once Main.load()`: built at the first use and kept.
    Once,
    /// `scoped NoTenant()`: a function's own `provide { ... }` may change it.
    Scoped,
}

/// `= provided`, `= provided Reports ?? NoDb()`: the default of a parameter
/// or field that the program's `provide { ... }` fills.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Provided {
    /// The type of the parameter or field (set once the types are known).
    pub ty: Type,
    pub name: Option<String>,
    /// The constant after `??`, for a program that provides nothing.
    pub otherwise: Option<Expr>,
    pub from: ProvidedFrom,
    /// In the code of other packages, by their number, where it differs.
    pub elsewhere: Vec<(usize, ProvidedFrom)>,
}

/// Where a `provided` value comes from; set by [`crate::provide::assemble`].
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum ProvidedFrom {
    /// Only this file is known (the editor's check of one file).
    Unknown,
    /// A function of a `provide` block's module.
    Entry(String, String),
    /// Nothing provides it, in the code of a program or (`true`) of a project
    /// that is a package.
    Missing(bool),
    /// Several structs are marked `provide`: their names.
    Several(Vec<String>),
}

/// `///` lines: the documentation of the declaration right below them.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct Docs {
    /// By the span of what they document: the declaration (its `span`; one
    /// entry for each part of a `partial` one), a function or a `type`.
    pub items: Vec<(crate::error::Span, String)>,
    /// `///` lines above nothing that can be documented.
    pub stray: Vec<crate::error::Span>,
    /// What the file nests deeply enough for a warning.
    pub deep: Vec<(crate::nesting::Kind, crate::error::Span)>,
}

impl Module {
    /// The documentation of the declaration (`span` its own) or of one of its
    /// items, the texts of several parts joined.
    pub fn doc(&self, span: crate::error::Span) -> Option<String> {
        let texts: Vec<&str> = self.docs.items.iter().filter(|(s, _)| *s == span).map(|(_, t)| t.as_str()).collect();
        (!texts.is_empty()).then(|| texts.join("\n\n"))
    }
}

/// What a declaration has to do with tests: its `test` blocks (each a
/// private function of no parameters, named `test@...`), the file of its
/// test part (`Bank.test.potion`, as an index into `parts`), whether it is
/// in a project's `test/` folder, and, when the test files are left out
/// (`potion build`), the names of its functions they call.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct Tests {
    pub blocks: Vec<TestBlock>,
    pub part: Option<u32>,
    pub dir: bool,
    pub used: Vec<String>,
}

impl Tests {
    /// Whether test code (`assert`, `test`) may be in file `file` of the declaration.
    pub fn allowed_in(&self, file: u32) -> bool {
        self.dir || self.part == Some(file)
    }
}

/// `test "takes the fee too" { ... }`: its name, and the function that runs it.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct TestBlock {
    pub name: String,
    pub function: String,
    pub span: crate::error::Span,
}

/// The lib's interface that gives a struct its tag in JSON (`struct
/// Say(text: string): Json.Tagged<#say>;`).
pub const JSON_TAGGED: &str = "Json.Tagged";

/// The interface of the structs that `html"..."` writes with their `render`.
pub const HTML_RENDERABLE: &str = "Html.Renderable";

/// What an `interface` declares besides its functions.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct InterfaceDecl {
    /// `for T`: the name of the implementing type inside the interface.
    pub target: String,
    /// `for server`: only servers implement it.
    pub server: bool,
}

/// `migrate 0.1 to 0.2 { upgrade total(total: int): int { ... } }`: how
/// the state (a server's) or a value (a struct's) of version `from` becomes
/// that of version `to`, and back. Each `upgrade`/`downgrade` is a private
/// function of the module, named by [`Migration::function_name`].
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Migration {
    /// The versions as written, and normalized (`0.1` is `0.1.0`).
    pub from: String,
    pub to: String,
    /// `upgrade f(...)`: the newer version's field and its function.
    pub upgrades: Vec<(String, String)>,
    /// `downgrade f(...)`: the older version's field and its function.
    pub downgrades: Vec<(String, String)>,
    pub span: Span,
}

impl Migration {
    pub fn function_name(from: &str, to: &str, up: bool, field: &str) -> String {
        format!("migrate@{from}@{to}@{}@{field}", if up { "up" } else { "down" })
    }
}

/// A `supervisor` declaration's options and children.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Supervisor {
    /// `one_for_one`, `one_for_all` or `rest_for_one`.
    pub strategy: String,
    /// At most `max_restarts` restarts in `max_seconds`, or the supervisor
    /// stops too (OTP's intensity and period).
    pub max_restarts: i64,
    pub max_seconds: i64,
    pub children: Vec<Child>,
}

/// A supervisor's child: `Cache(...);` (a server, whose initial state the
/// module's function `child@Cache` builds) or `Payments();` (a supervisor),
/// maybe named with `as`: `Cache() as Sessions;`.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Child {
    /// The name in paths (`App.Sessions`): the `as` name, or the last part
    /// of the type's name.
    pub name: String,
    /// The server or supervisor, as written (full name after `resolve`).
    pub ty: String,
    /// Named with `as`. An unnamed supervisor child adds nothing to paths:
    /// its children are its parent's (`App.Ledger`).
    pub named: bool,
    /// `Cart(user_id: _)`: the fields given at run time, in the order
    /// written. A server per key, reached as `App.Cart(42)`; empty for an
    /// ordinary child.
    pub keys: Vec<String>,
    /// `manual Room(number: _)`: opened only by `App.Room.start(3)`, not on
    /// first use.
    pub manual: bool,
    /// `Cart(user_id: _) idle_timeout 600_000;`: a key's server closes after
    /// receiving nothing for this many milliseconds.
    pub idle_timeout: Option<i64>,
    /// `Topic<string, ChatMsg>()`: a topic, of type `Topic<K, M>` (resolved
    /// in `resolve::qualified_types`; `ty` is then `Topic`).
    pub topic: Option<Type>,
    /// `Topic<string, ChatMsg>(all_nodes: true)`: a topic whose `publish`
    /// reaches the members on every connected node.
    pub all_nodes: bool,
    /// For a supervisor child, its full name (set by
    /// `resolve::qualified_types`, which also drops its `child@` function);
    /// `None` for a server, whose type is the return type of `child@<name>`.
    pub supervisor: Option<String>,
    /// `provide MemoryTokens();`: it is the `provided` value of its type
    /// and of the interfaces it implements (see [`crate::provide`]).
    pub provided: bool,
    /// The child is an extern server (set by `resolve::qualified_types`):
    /// its `start` starts the library's process, a child of the supervisor.
    pub extern_server: bool,
    /// The extern server is a database (it implements `SqlDatabase`).
    pub database: bool,
    pub span: Span,
}

/// What a function of a `server` is for.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum Handler {
    /// `call get(state: Cache, ...): Reply` (or `(Reply, Cache)`, which
    /// also gives the new state; see [`Function::call_reply`]), with its
    /// `timeout` in milliseconds. A `Caller<Reply>` after the state is given
    /// by the server, and with it the result may be only the state.
    Call { timeout: i64 },
    /// `cast put(state: Cache, ...): Cache`.
    Cast,
    /// `receive(state: Cache, message: Msg): Cache`.
    Receive,
}

/// A field of a `struct`: `active: bool = true`.
/// A generic struct of the program, as a run-time check of a value from
/// outside sees it (an extern function's result, a message): `Box<int>` of
/// `struct Box<T>(value: T)` is its tag and a `value` that is an `int`. Only
/// the fields whose types use the type parameters are listed: the tag
/// vouches for the others, as for a struct without type parameters.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct CheckedStruct {
    pub name: String,
    pub type_params: Vec<String>,
    /// Each field's name and type, with the struct's type parameters.
    pub fields: Vec<(String, Type)>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct StructField {
    pub name: String,
    pub ty: Type,
    /// A constant expression, used when a construction leaves the field out.
    pub default: Option<Expr>,
    pub span: Span,
}

impl Module {
    /// The extern structs this declaration can name: its file's own (in its
    /// extern blocks) and the shared ones of other files.
    pub fn visible_extern_structs(&self) -> impl Iterator<Item = &ExternStruct> {
        self.externs.iter().filter_map(|e| e.structure.as_ref()).chain(self.extern_structs.iter().filter(|s| s.export))
    }

    /// The extern struct `name` this declaration can name.
    pub fn extern_struct(&self, name: &str) -> Option<&ExternStruct> {
        self.visible_extern_structs().find(|s| s.name == name)
    }

    /// Every extern struct this declaration knows: those it can name and
    /// those the type checker found in other declarations' types.
    pub fn known_extern_structs(&self) -> impl Iterator<Item = &ExternStruct> {
        self.externs.iter().filter_map(|e| e.structure.as_ref()).chain(self.extern_structs.iter())
    }

    /// Every declaration of the file: this one, then its structs.
    pub fn split(mut self) -> Vec<Module> {
        let rest = std::mem::take(&mut self.structs);
        std::iter::once(self).chain(rest).collect()
    }

    /// `struct`, `server`, `extern server`, `supervisor` or `module`, for
    /// messages.
    /// What `reference` means through `use` lines that rename a namespace
    /// or module (`use Shop.Web as W;`: `W.Http` is `Shop.Web.Http`),
    /// with the line, or `None`.
    pub fn renamed(&self, reference: &str, file: Option<u32>) -> Option<(String, usize)> {
        self.uses.iter().enumerate().filter(|(_, u)| file.is_none_or(|f| u.span.file == f)).find_map(|(i, u)| {
            let alias = u.rename.as_deref()?;
            if reference == alias {
                Some((u.path.clone(), i))
            } else {
                reference.strip_prefix(alias).and_then(|rest| rest.strip_prefix('.')).map(|rest| (format!("{}.{rest}", u.path), i))
            }
        })
    }

    pub fn kind(&self) -> &'static str {
        if self.server {
            "server"
        } else if self.extern_server {
            "extern server"
        } else if self.supervisor.is_some() {
            "supervisor"
        } else if self.fields.is_some() {
            "struct"
        } else if self.interface.is_some() {
            "interface"
        } else if self.name.ends_with('@') {
            "runtime"
        } else {
            "module"
        }
    }

    /// A `module` (not a struct, server, supervisor or interface).
    pub fn is_module(&self) -> bool {
        self.fields.is_none() && self.supervisor.is_none() && self.interface.is_none()
    }

    /// A module of the lib's run time (`module "Potion.num@"`), named
    /// `num@`: generated code calls it, and no program can name it.
    pub fn is_hidden(&self) -> bool {
        self.is_module() && self.name.ends_with('@')
    }

    /// The interface's own type, `Container<Item>` with its parameters.
    pub fn interface_type(&self) -> Option<Type> {
        self.interface.as_ref().map(|_| Type::Interface(self.name.clone(), self.type_params.iter().map(|p| Type::Var(p.clone())).collect()))
    }

    /// The struct's own type, `Page<T>` with its parameters.
    pub fn struct_type(&self) -> Option<Type> {
        self.fields.as_ref().map(|_| Type::Struct(self.name.clone(), self.type_params.iter().map(|p| Type::Var(p.clone())).collect()))
    }
}

/// A `use System;` line. `used` and `known` are filled in by name resolution
/// (see `resolve`), for the unused / unknown `use` warnings.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Use {
    /// The namespace (`use Shop;`), or for a function the module's path
    /// (`use Json.decode;` has `Json`; its full name after `resolve`).
    pub path: String,
    /// `use Json.decode;`, `use Json.name as json;`: a function, as
    /// (function, the name it is called by in the file).
    pub function: Option<(String, String)>,
    /// `use Shop.Web as W;`, `use Shop.Web.Http as H;`: names that start
    /// with `W` (`W.Http.text`) or are `H` start with `path` instead.
    pub rename: Option<String>,
    pub span: Span,
    pub used: bool,
    /// Some module is known to live in this namespace (always true when the
    /// set of modules is not known, outside a project).
    pub known: bool,
}

impl Module {
    /// The name without the namespace (`Math` for `System.Math`).
    pub fn short_name(&self) -> &str {
        self.name.rsplit('.').next().unwrap_or(&self.name)
    }

    /// A file with only `extern module` declarations and no Potion module: it
    /// shares its exported extern functions with other files and compiles to
    /// nothing. Its `name` is empty.
    pub fn is_extern_only(&self) -> bool {
        self.name.is_empty()
    }
}

/// `extern module math { function sqrt(x: float): float; }`: an Erlang (or, with
/// `extern elixir module`, Elixir) module whose functions Potion code may call.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ExternModule {
    /// The name used in Potion code: the module's own name, or its `as` alias
    /// (`extern module math as Math` is called as `Math.sqrt(...)`).
    pub name: String,
    /// The Erlang or Elixir module's own name (`math`, `String`).
    pub target: String,
    pub elixir: bool,
    /// `extern rust module libm`: Rust functions, callable from pure
    /// functions only (`target` is the Rust path, `std::cmp`).
    pub rust: bool,
    pub functions: Vec<ExternFunction>,
    /// `struct Conn(method: string, ...)`: the struct of an `extern elixir
    /// module` (at most one).
    pub structure: Option<ExternStruct>,
    pub span: Span,
}

/// `struct Conn(method: string, status: int | #nil);` in `extern elixir
/// module Plug.Conn`: the struct of an Elixir module, its values maps with
/// `'__struct__' => 'Elixir.Plug.Conn'`. Only the fields Potion code uses
/// are listed; it cannot be built in Potion (the others would be missing)
/// and has no functions of its own. Its name is global, like an extern
/// module's: written as is in every file that sees it.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ExternStruct {
    pub name: String,
    /// The `__struct__` atom: `Elixir.Plug.Conn`.
    pub tag: String,
    pub fields: Vec<StructField>,
    /// `export struct`: other files of the program can use it too.
    pub export: bool,
    pub span: Span,
}

/// The lib's interface that `for` goes over (lib/Core/Iterable.potion), which
/// lists, maps and streams implement too (lib/Core.potion).
pub const ITERABLE: &str = "Core.Iterable";

/// The lib's interface of the structs a query takes as values
/// (lib/Core/SqlValue.potion): `interface SqlValue<Raw> for T`.
pub const SQL_VALUE: &str = "Core.SqlValue";

/// The lib's interface of the structs that give their own JSON.
pub const JSON_VALUE: &str = "Core.JsonValue";

/// The lib's interface of a database, which a package's extern server
/// implements (lib/Core/SqlDatabase.potion), and what its `query` gives
/// (lib/Core/SqlRows.potion).
pub const SQL_DATABASE: &str = "Core.SqlDatabase";
pub const SQL_ROWS: &str = "Core.SqlRows";

/// The name of the type of any value (lib/Core.potion).
pub const UNKNOWN: &str = "unknown";

/// The prefix that marks a Rust path where a BEAM module name is expected
/// (`ExternModule::beam_name`, shared extern modules).
pub const RUST_PREFIX: &str = "rust:";

impl ExternModule {
    /// The BEAM module atom: `math`, or `Elixir.String` for Elixir modules;
    /// `rust:libm` for a Rust module.
    pub fn beam_name(&self) -> String {
        if self.rust {
            format!("{RUST_PREFIX}{}", self.target)
        } else if self.elixir {
            format!("Elixir.{}", self.target)
        } else {
            self.target.clone()
        }
    }
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ExternFunction {
    /// The name Potion code calls it by: the real name, or its `as` alias.
    pub name: String,
    /// The Erlang/Elixir function's real name (`encode!` in
    /// `function encode! as encode(...)`).
    pub target: String,
    /// `function reverse<T>(...)`: the type parameters, empty if not generic.
    pub type_params: Vec<String>,
    pub params: Vec<Param>,
    pub ret: Type,
    /// `unchecked function`: the return value is trusted, not checked at run time.
    pub unchecked: bool,
    /// `@no_side_effects`: the function only computes its result.
    pub quiet: bool,
    /// `export function`: callable from other files, which find the declaration
    /// as `<name>.potion` (an extern-only file).
    pub export: bool,
    /// A Potion body (only in `extern rust` blocks): what runs when the Rust
    /// function cannot be used. Calls of the block's own functions are
    /// already written `Block.f(...)` here.
    pub body: Option<Vec<Stmt>>,
    pub span: Span,
}

/// `extern sql { function similarity(a: string, b: string): float; type
/// geometry; }`: SQL functions and types that `sql"..."` queries use and
/// the schema's files do not make (an extension's, or Postgres's own that
/// Potion does not know). The blocks of every file of a project (or of a
/// package) are for all its queries.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ExternSql {
    pub functions: Vec<SqlFunctionDecl>,
    pub types: Vec<SqlTypeDecl>,
    pub span: Span,
}

/// `function similarity(a: string, b: string): float;` in `extern sql`:
/// its arguments' and its result's types, Potion types or SQL types of the
/// schema (or of `type ...;`). A result written `T` is NULL only when an
/// argument is; `Option<T>` can be NULL in any case.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct SqlFunctionDecl {
    /// As written (Postgres folds it to lower case).
    pub name: String,
    pub params: Vec<Param>,
    /// `Type::Void` without one.
    pub ret: Type,
    pub span: Span,
}

/// `type geometry;` in `extern sql`: a SQL type, read and sent as `bytes`
/// (its binary form), or with `as string` as its text.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct SqlTypeDecl {
    pub name: String,
    /// `type geometry(Point, 4326) as Point;`: `Point` and `4326`, as
    /// written (a struct for the columns of these modifiers).
    pub modifiers: Vec<String>,
    /// `bytes` without `as`; a struct that implements `SqlValue` with
    /// `as Point`.
    pub potion: Type,
    pub span: Span,
}

impl SqlTypeDecl {
    /// The SQL type as written: `geometry(Point, 4326)`.
    pub fn shown(&self) -> String {
        if self.modifiers.is_empty() {
            self.name.to_lowercase()
        } else {
            format!("{}({})", self.name.to_lowercase(), self.modifiers.join(", "))
        }
    }
}

/// The private pure function that holds the Potion body of `extern rust`
/// function `function` (with `params` parameters) of block `block` in each
/// module that calls it.
pub fn extern_body_name(block: &str, function: &str, params: usize) -> String {
    crate::arity::named(&format!("{EXTERN_BODY_PREFIX}{block}__{function}"), params)
}

pub const EXTERN_BODY_PREFIX: &str = "rust_body__";

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Visibility {
    /// `export function ...`: listed in the BEAM module's exports.
    Export,
    /// Default: callable only inside the module.
    Private,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Param {
    pub name: String,
    pub ty: Type,
    pub span: Span,
    /// `greeting: string = "Hello"`: a constant, used when a call leaves
    /// the parameter out.
    pub default: Option<Expr>,
    /// The name a signature gives the parameter of a function written as
    /// clauses (its own name is then hidden, `arg@1`): named arguments and
    /// hover use it, and the clauses do not see it.
    pub label: Option<String>,
}

impl Param {
    /// `...args: A`: the arguments of a call from there on.
    pub fn takes_rest(&self) -> bool {
        matches!(&self.ty, Type::Var(n) | Type::Named(n, _) if many(n))
    }

    /// The name callers use (in named arguments).
    pub fn shown(&self) -> &str {
        self.label.as_deref().unwrap_or(&self.name)
    }
}

/// How a function's body was written.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Clauses {
    /// A body (`{ ... }` or `-> value;`).
    None,
    /// A signature ending in `;` and clauses under it: the body is a
    /// `match` of the (hidden) parameters, one arm per clause.
    Signature,
    /// Typed clauses without a signature (`function label(n: int)` and
    /// `function label(s: string)`): the parameters' types are the unions
    /// of the clauses', the body a `match` with one arm per clause, and a
    /// call's arguments must fit one clause as a whole.
    Typed,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Function {
    pub visibility: Visibility,
    /// `pure function`, or any function of a `pure module`. Pure functions may only
    /// call pure functions and are additionally compiled to a Rust NIF.
    pub pure: bool,
    /// `export portable function` (lib only): BEAM code for ordinary callers,
    /// compiled into the Rust code of a pure function that calls it.
    pub portable: bool,
    /// `native function send<T>(...): void;` in lib/Core.potion: a function
    /// the compiler implements (no body); see `parser::NATIVE_FUNCTIONS`.
    pub native: bool,
    /// `inline function`: every call gets the body, and the function itself is
    /// not compiled (see `inline::expand`).
    pub inline: bool,
    pub name: String,
    /// `function first<T>(...)`: the type parameters, empty if not generic.
    pub type_params: Vec<String>,
    /// `<T: Money & Node, N: number>`: what the type parameters must be.
    pub bounds: Vec<Bound>,
    pub params: Vec<Param>,
    pub ret: Type,
    /// No return type is written and the body returns a value: the type
    /// checker finds it (`ret` is `void` until then, see `typecheck::settle`).
    pub infer: bool,
    /// `ret` was found, not written (an editor shows it).
    pub found: bool,
    /// `receives T`: the messages the function's process takes; it may use
    /// `receive` and `self()`.
    pub receives: Option<Type>,
    /// A `call`, `cast` or `receive` of a `server`.
    pub handler: Option<Handler>,
    pub clauses: Clauses,
    pub body: Vec<Stmt>,
    pub span: Span,
}

/// A constraint on a function's type parameter: `T: number`, `T: json`,
/// or `T: Money & Node` (interfaces, resolved to [`Type::Interface`]).
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Bound {
    pub param: String,
    pub number: bool,
    /// `K: atom`: an atom, the one a call writes (`#port`) if it writes one.
    pub atom: bool,
    /// `T: json`: a type with a JSON form; the call passes how to read and
    /// write it (see [`json_param`]).
    pub json: bool,
    /// `T: json | Binary`: structs without a JSON form that a `T` may also
    /// be, alone or in its union.
    pub direct: Vec<Type>,
    pub interfaces: Vec<Type>,
    pub span: Span,
}

impl Bound {
    /// The constraint as written after `T: `.
    pub fn shown(&self) -> String {
        let number = self.number.then(|| "number".to_string()).or_else(|| self.atom.then(|| "atom".to_string()));
        let json = self.json.then(|| std::iter::once("json".to_string()).chain(self.direct.iter().map(|t| t.to_string())).collect::<Vec<_>>().join(" | "));
        number.into_iter().chain(json).chain(self.interfaces.iter().map(|t| t.to_string())).collect::<Vec<_>>().join(" & ")
    }
}

/// The name of the parameter that carries what type parameter `t` is (an
/// argument the compiler adds, last).
pub fn hidden_param(t: &str) -> String {
    format!("type@{t}")
}

/// The name of the parameter that carries how a `t` of `<t: json>` is read
/// and written: the description the JSON runtime takes (an argument the
/// compiler adds, last, after [`hidden_param`]'s if there is one).
pub fn json_param(t: &str) -> String {
    format!("type@{t}@json")
}

impl Function {
    /// How many parameters the compiler added at the end (see [`hidden_param`]).
    pub fn hidden_count(&self) -> usize {
        self.params.iter().rev().take_while(|p| p.name.starts_with("type@")).count()
    }

    /// A `call`'s reply type, and what it returns.
    pub fn call_reply(&self, state: &str) -> (Type, Gives) {
        call_reply(&self.ret, self.caller(), state)
    }

    /// The `T` of the `Caller<T>` that a `call` takes right after its state:
    /// a parameter that those who call it do not give.
    pub fn caller(&self) -> Option<&Type> {
        self.params.get(1).filter(|_| matches!(self.handler, Some(Handler::Call { .. }))).and_then(|p| waits_for(&p.ty))
    }
}

/// What a server's `call` returns, as told by its declared type.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum Gives {
    /// `Reply`: the state stays.
    Reply,
    /// `(Reply, State)`.
    Both,
    /// `State`, from a `call` with a `Caller<T>`: it, or something later,
    /// calls `caller.reply(...)`.
    State,
    /// `void`, from a `call` with a `Caller<T>`: as `State`, and the state
    /// stays.
    Later,
}

/// The `T` of a `Caller<T>`.
pub fn waits_for(ty: &Type) -> Option<&Type> {
    match ty {
        Type::Struct(n, args) if n == crate::builtin::CALLER => args.first(),
        _ => None,
    }
}

/// See [`Function::call_reply`]: of a `call` that returns `ret` and takes a
/// `Caller<caller>`.
pub fn call_reply(ret: &Type, caller: Option<&Type>, state: &str) -> (Type, Gives) {
    let is_state = |t: &Type| matches!(t, Type::Struct(n, _) if n == state);
    match (ret, caller) {
        (Type::Tuple(ts), _) if ts.len() == 2 && is_state(&ts[1]) => (ts[0].clone(), Gives::Both),
        (t, Some(reply)) if is_state(t) => (reply.clone(), Gives::State),
        (Type::Void, Some(reply)) => (reply.clone(), Gives::Later),
        (t, _) => (t.clone(), Gives::Reply),
    }
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub enum Stmt {
    /// `let x = ...;` (may be assigned later) or `const x = ...;` (`constant`).
    Let {
        name: String,
        ty: Option<Type>,
        value: Expr,
        constant: bool,
        span: Span,
    },
    /// `total = total + n;`: a new value for a `let` variable (or a
    /// parameter), also from inside an `if`, `match` or `for` block.
    Assign {
        name: String,
        value: Expr,
        span: Span,
        /// Written as an assignment to a part of the variable (`user.age =
        /// 37;`, `prices["tea"] += 1;`): `value` is the changed copy.
        path: bool,
    },
    /// `break;`, `break outer;`: leaves the innermost `for` statement, or
    /// the one with that label.
    Break {
        label: Option<String>,
        span: Span,
    },
    /// `continue;`, `continue outer;`: the next element of that loop.
    Continue {
        label: Option<String>,
        span: Span,
    },
    Return {
        /// `None` for a bare `return;` in a void function.
        value: Option<Expr>,
        span: Span,
    },
    /// `let (status, _, value) = expr;`, `let {tea, coffee: c} = m;`: takes a
    /// value apart. With `else { ... }` (which must leave the function) the
    /// pattern may fail to match.
    LetPattern {
        pattern: Pattern,
        value: Expr,
        else_body: Option<Vec<Stmt>>,
        constant: bool,
        span: Span,
    },
    /// `assert value;` (a bool; for a comparison the failure shows both
    /// sides), or `assert const pattern = value;` (`let` unless
    /// `constant`): the names it binds live on after it. Only in test code.
    Assert {
        pattern: Option<Pattern>,
        value: Expr,
        constant: bool,
        /// `assert a < b;` of structs, after the type checker: the two sides,
        /// which `value` reads as [`ASSERT_LEFT`] and [`ASSERT_RIGHT`].
        sides: Option<Box<(BinOp, Expr, Expr)>>,
        span: Span,
    },
    If {
        cond: Expr,
        then_body: Vec<Stmt>,
        else_body: Option<Vec<Stmt>>,
        /// Written `port ??= 80;`: `cond` is `port == #none`, and
        /// `then_body` assigns.
        fill: bool,
        span: Span,
    },
    /// `if (const (#ok, x) = value) { ... } else { ... }`: the first block
    /// runs (with the pattern's names) if the value matches, else the `else`
    /// block, if any; the function goes on after it either way. With `let`
    /// the names may be assigned. The type checker turns it into a `match`
    /// statement.
    IfLet {
        binding: Binding,
        pattern: Pattern,
        value: Expr,
        then_body: Vec<Stmt>,
        else_body: Option<Vec<Stmt>>,
        span: Span,
    },
    /// `while (cond) { ... }`, or `while (const pattern = value) { ... }`
    /// (with `pattern`; `let` makes its names assignable for the round) which
    /// ends when the value does not match; `label` names it for `break` and
    /// `continue` (`outer: while ...`). `for (let i = 0; i < n; i++)` is one
    /// too: `init` holds its `let` (seen only by the loop), `step` its
    /// assignment, which runs after each round (also on `continue`).
    While {
        label: Option<String>,
        binding: Binding,
        pattern: Option<Pattern>,
        cond: Expr,
        body: Vec<Stmt>,
        init: Vec<Stmt>,
        step: Vec<Stmt>,
        span: Span,
    },
    Expr {
        expr: Expr,
        span: Span,
    },
    /// `defer close(file);` or `defer { ... }`: `body` runs when the block
    /// around it ends, however it is left (the end, `return`, `?`,
    /// `break`/`continue`, an error); several run in reverse order.
    Defer {
        body: Vec<Stmt>,
        span: Span,
    },
}

impl Stmt {
    pub fn span(&self) -> Span {
        match self {
            Stmt::Let { span, .. }
            | Stmt::LetPattern { span, .. }
            | Stmt::Assert { span, .. }
            | Stmt::Return { span, .. }
            | Stmt::If { span, .. }
            | Stmt::IfLet { span, .. }
            | Stmt::Assign { span, .. }
            | Stmt::Defer { span, .. }
            | Stmt::Break { span, .. }
            | Stmt::Continue { span, .. }
            | Stmt::While { span, .. }
            | Stmt::Expr { span, .. } => *span,
        }
    }

    pub fn span_mut(&mut self) -> &mut Span {
        match self {
            Stmt::Let { span, .. }
            | Stmt::LetPattern { span, .. }
            | Stmt::Assert { span, .. }
            | Stmt::Return { span, .. }
            | Stmt::If { span, .. }
            | Stmt::IfLet { span, .. }
            | Stmt::Assign { span, .. }
            | Stmt::Defer { span, .. }
            | Stmt::Break { span, .. }
            | Stmt::Continue { span, .. }
            | Stmt::While { span, .. }
            | Stmt::Expr { span, .. } => span,
        }
    }
}

/// How the names of a pattern in `if (...)`, `while (...)` or `for (...)`
/// are declared.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum Binding {
    /// `const`: they cannot be assigned.
    Const,
    /// `let`: they can, for that block (in a loop: for that round).
    Let,
    /// No keyword (`[x in xs -> ...]`, `match` arms): they cannot.
    Pattern,
}

/// A pattern in `let (a, _, (b, c)) = ...;` or `let {tea, "x": y} = ...;`.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub enum Pattern {
    Name(String, Span),
    /// `_`: the element is not bound.
    Skip,
    Tuple(Vec<Pattern>, Span),
    /// `{tea, coffee: c, "x": y, [key]: z}`: each key (an expression, like in a
    /// map literal) and the pattern its value must match. Other keys may exist;
    /// a missing key raises `{badkey, Key}`. `...rest` (last) binds a map of
    /// the other keys.
    Map(Vec<(Expr, Pattern)>, Option<Box<Pattern>>, Span),
    /// `[a, b]` (exactly two elements) or `[first, ...rest]`; a list of
    /// another length raises `{badmatch, List}`.
    List(Vec<Pattern>, Option<Box<Pattern>>, Span),
    /// `0`, `-1.5`, `"tea"`, `#ok`, `true`.
    Literal(Expr),
    /// `n: int`, `_: string`: a value of that type (the inner pattern is a
    /// name or `_`).
    Typed(Box<Pattern>, Type, Span),
    /// `1..9`: a number between the two literals, both included.
    Range(Expr, Expr, Span),
    /// `"user:" + id`: a string starting with the prefix; the rest is matched
    /// by the inner pattern (a name or `_`).
    Prefix(String, Box<Pattern>, Span),
    /// `bytes[u8(version), u16(size), bytes(body, size), ...rest]`: binary
    /// data, segment by segment.
    Bytes(Vec<Segment<Pattern>>, Span),
    /// `(#ok, n) as result`: the inner pattern, and the whole value bound to
    /// the name (the span is the name's).
    As(Box<Pattern>, String, Span),
    /// `==id`: a value equal (as `==`) to the variable, a `Var` expression
    /// that sees the names from before the pattern.
    Equal(Expr),
    /// The `after <time> -> ...` arm of a `receive`: taken when no message
    /// came in time.
    After(Span),
    /// `#sat | #sun`: any of the alternatives (two or more), which bind the
    /// same names.
    Or(Vec<Pattern>, Span),
    /// `User(name, active: true)`: a value of that struct whose fields match;
    /// positional patterns first (in field order), then named ones. The type
    /// checker fills in the full name and the field names.
    Struct(String, Vec<(Option<String>, Pattern)>, Span),
}

/// A part of a `"...${...}..."` string.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub enum TemplatePiece {
    Text(String),
    Value(Expr),
}

/// `sql"select name from users where id = ${id}"`: a query or a part of one
/// (see [`crate::sql`]).
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct SqlLit {
    pub pieces: Vec<SqlPiece>,
    /// `unchecked sql"..."`: not checked against the schema (its
    /// parameters stay parameters; rows are checked when they are read).
    pub unchecked: bool,
    /// Set by the type checker: nothing compiles a literal it has not seen.
    pub checked: bool,
    /// Set by the type checker for a whole query checked against the
    /// schema: the columns it gives (name, SQL type, whether it can be
    /// NULL).
    pub columns: Option<Vec<crate::sql::check::Output>>,
}

/// A part of a [`SqlLit`].
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub enum SqlPiece {
    /// Text, and where each of its characters is in the source.
    Text(String, Vec<Span>),
    /// `${value}`, `at` the `${`: a parameter, or (`merge`, set by the type
    /// checker) a `Sql` whose text and parameters go in here. `conv`, set
    /// by the type checker for a parameter: how its value is sent (a
    /// struct's `SqlValue` is known there only).
    Value { value: Expr, at: Span, merge: bool, conv: Option<crate::sql::Conv> },
}

/// `html"<b>${name}</b>"` (see [`crate::html`]).
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct HtmlLit {
    pub pieces: Vec<HtmlPiece>,
    /// Set by [`crate::html::check`]: then a text comes before, between and
    /// after the values, maybe an empty one.
    pub checked: bool,
}

/// A part of a [`HtmlLit`].
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub enum HtmlPiece {
    /// Text, and where each of its characters is in the source.
    Text(String, Vec<Span>),
    /// `${value}`, `at` the `${`. `place` is set by [`crate::html::check`];
    /// the type checker makes `value` a call that writes it there.
    Value { value: Expr, at: Span, place: Option<crate::html::Place> },
}

/// A part of `bytes[...]`, as an expression (`T = Expr`) or a pattern.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Segment<T> {
    pub kind: SegKind,
    /// The number, the bytes, the literal (`0x89`, `"PNG"`), or `rest`.
    pub value: T,
    pub span: Span,
}

/// What a segment of `bytes[...]` holds.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub enum SegKind {
    /// `u16(x)`, `i32le(x)`: an integer of `bits` bits.
    Int { signed: bool, bits: u32, little: bool },
    /// `f32(x)`, `f64le(x)`.
    Float { bits: u32, little: bool },
    /// `bytes(x, n)`: `n` bytes (an `int` expression; in a pattern one a
    /// guard allows, which may read earlier segments); `bytes(x)` when
    /// building: all of `x`.
    Bytes(Option<Expr>),
    /// `0x89`: one byte.
    Byte,
    /// `"PNG"`: the string's UTF-8 bytes.
    Text,
    /// `...rest`: the bytes left (the last segment of a pattern).
    Rest,
    /// The bytes of a file (`@embed`); the value is an empty text.
    Raw(Raw),
}

/// See [`SegKind::Raw`].
#[derive(Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Raw(pub std::sync::Arc<[u8]>);

impl std::fmt::Debug for Raw {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "Raw({} bytes)", self.0.len())
    }
}

impl SegKind {
    /// The bits it takes when known (`None` for bytes of unknown length).
    pub fn bits(&self, value_len: usize) -> Option<u32> {
        match self {
            SegKind::Int { bits, .. } | SegKind::Float { bits, .. } => Some(*bits),
            SegKind::Byte => Some(8),
            SegKind::Text => Some(8 * value_len as u32),
            SegKind::Raw(b) => Some(8 * b.0.len() as u32),
            SegKind::Bytes(_) | SegKind::Rest => None,
        }
    }
}

impl Pattern {
    /// The bound names, in order.
    pub fn names(&self) -> Vec<(&str, Span)> {
        match self {
            Pattern::Name(n, s) => vec![(n.as_str(), *s)],
            Pattern::Skip => vec![],
            Pattern::Tuple(items, _) => items.iter().flat_map(|p| p.names()).collect(),
            Pattern::Map(entries, rest, _) => entries.iter().map(|(_, p)| p).chain(rest.as_deref()).flat_map(|p| p.names()).collect(),
            Pattern::List(items, rest, _) => items.iter().chain(rest.as_deref()).flat_map(|p| p.names()).collect(),
            Pattern::Typed(p, _, _) | Pattern::Prefix(_, p, _) => p.names(),
            Pattern::Bytes(segs, _) => segs.iter().flat_map(|s| s.value.names()).collect(),
            Pattern::As(p, n, s) => p.names().into_iter().chain(std::iter::once((n.as_str(), *s))).collect(),
            Pattern::Literal(_) | Pattern::Range(..) | Pattern::Equal(_) | Pattern::After(_) => vec![],
            // The alternatives bind the same names (the type checker checks).
            Pattern::Or(alts, _) => alts[0].names(),
            Pattern::Struct(_, fields, _) => fields.iter().flat_map(|(_, p)| p.names()).collect(),
        }
    }

    /// Whether `|` appears anywhere in the pattern.
    pub fn has_or(&self) -> bool {
        match self {
            Pattern::Or(..) => true,
            Pattern::Tuple(items, _) => items.iter().any(Pattern::has_or),
            Pattern::List(items, rest, _) => items.iter().chain(rest.as_deref()).any(Pattern::has_or),
            Pattern::Map(entries, rest, _) => entries.iter().map(|(_, p)| p).chain(rest.as_deref()).any(Pattern::has_or),
            Pattern::Struct(_, fields, _) => fields.iter().any(|(_, p)| p.has_or()),
            Pattern::Typed(p, _, _) | Pattern::Prefix(_, p, _) | Pattern::As(p, _, _) => p.has_or(),
            _ => false,
        }
    }

    /// The patterns without `|` that together match what this one matches:
    /// `(#a | #b, x)` is `(#a, x)` and `(#b, x)`.
    pub fn alternatives(&self) -> Vec<Pattern> {
        fn product(parts: Vec<Vec<Pattern>>) -> Vec<Vec<Pattern>> {
            parts.into_iter().fold(vec![vec![]], |acc, alts| {
                acc.iter().flat_map(|prefix| alts.iter().map(move |a| [prefix.clone(), vec![a.clone()]].concat())).collect()
            })
        }
        if !self.has_or() {
            return vec![self.clone()];
        }
        match self {
            Pattern::Or(alts, _) => alts.iter().flat_map(Pattern::alternatives).collect(),
            Pattern::Tuple(items, s) => {
                product(items.iter().map(Pattern::alternatives).collect()).into_iter().map(|items| Pattern::Tuple(items, *s)).collect()
            }
            Pattern::List(items, rest, s) => {
                let mut parts: Vec<Vec<Pattern>> = items.iter().map(Pattern::alternatives).collect();
                parts.extend(rest.as_deref().map(Pattern::alternatives));
                let n = items.len();
                product(parts)
                    .into_iter()
                    .map(|mut ps| {
                        let rest = (ps.len() > n).then(|| Box::new(ps.pop().unwrap()));
                        Pattern::List(ps, rest, *s)
                    })
                    .collect()
            }
            Pattern::Map(entries, rest, s) => {
                let mut parts: Vec<Vec<Pattern>> = entries.iter().map(|(_, p)| p.alternatives()).collect();
                parts.extend(rest.as_deref().map(Pattern::alternatives));
                let n = entries.len();
                product(parts)
                    .into_iter()
                    .map(|mut ps| {
                        let rest = (ps.len() > n).then(|| Box::new(ps.pop().unwrap()));
                        let entries = entries.iter().map(|(k, _)| k.clone()).zip(ps).collect();
                        Pattern::Map(entries, rest, *s)
                    })
                    .collect()
            }
            Pattern::Struct(name, fields, s) => product(fields.iter().map(|(_, p)| p.alternatives()).collect())
                .into_iter()
                .map(|ps| Pattern::Struct(name.clone(), fields.iter().map(|(n, _)| n.clone()).zip(ps).collect(), *s))
                .collect(),
            Pattern::Typed(p, t, s) => p.alternatives().into_iter().map(|p| Pattern::Typed(Box::new(p), t.clone(), *s)).collect(),
            Pattern::Prefix(x, p, s) => p.alternatives().into_iter().map(|p| Pattern::Prefix(x.clone(), Box::new(p), *s)).collect(),
            Pattern::As(p, n, s) => p.alternatives().into_iter().map(|p| Pattern::As(Box::new(p), n.clone(), *s)).collect(),
            _ => vec![self.clone()],
        }
    }

    /// The patterns directly inside this one.
    pub fn children_mut(&mut self) -> Vec<&mut Pattern> {
        match self {
            Pattern::Tuple(items, _) | Pattern::Or(items, _) => items.iter_mut().collect(),
            Pattern::List(items, rest, _) => items.iter_mut().chain(rest.as_deref_mut()).collect(),
            Pattern::Map(entries, rest, _) => entries.iter_mut().map(|(_, p)| p).chain(rest.as_deref_mut()).collect(),
            Pattern::Struct(_, fields, _) => fields.iter_mut().map(|(_, p)| p).collect(),
            Pattern::Bytes(segs, _) => segs.iter_mut().map(|s| &mut s.value).collect(),
            Pattern::Typed(p, _, _) | Pattern::Prefix(_, p, _) | Pattern::As(p, _, _) => vec![&mut **p],
            _ => vec![],
        }
    }

    /// The patterns directly inside this one.
    pub fn children(&self) -> Vec<&Pattern> {
        match self {
            Pattern::Tuple(items, _) | Pattern::Or(items, _) => items.iter().collect(),
            Pattern::List(items, rest, _) => items.iter().chain(rest.as_deref()).collect(),
            Pattern::Map(entries, rest, _) => entries.iter().map(|(_, p)| p).chain(rest.as_deref()).collect(),
            Pattern::Struct(_, fields, _) => fields.iter().map(|(_, p)| p).collect(),
            Pattern::Bytes(segs, _) => segs.iter().map(|s| &s.value).collect(),
            Pattern::Typed(p, _, _) | Pattern::Prefix(_, p, _) | Pattern::As(p, _, _) => vec![&**p],
            _ => vec![],
        }
    }

    /// The types written in the pattern (`n: int`), for `type` name resolution.
    pub fn types_mut(&mut self) -> Vec<&mut Type> {
        match self {
            Pattern::Typed(p, t, _) => std::iter::once(t).chain(p.types_mut()).collect(),
            Pattern::Tuple(items, _) => items.iter_mut().flat_map(|p| p.types_mut()).collect(),
            Pattern::List(items, rest, _) => items.iter_mut().chain(rest.as_deref_mut()).flat_map(|p| p.types_mut()).collect(),
            Pattern::Map(entries, _, _) => entries.iter_mut().flat_map(|(_, p)| p.types_mut()).collect(),
            Pattern::Struct(_, fields, _) => fields.iter_mut().flat_map(|(_, p)| p.types_mut()).collect(),
            Pattern::Prefix(_, p, _) | Pattern::As(p, _, _) => p.types_mut(),
            Pattern::Or(alts, _) => alts.iter_mut().flat_map(|p| p.types_mut()).collect(),
            _ => vec![],
        }
    }

    pub fn span(&self) -> Option<Span> {
        match self {
            Pattern::Name(_, s) | Pattern::Tuple(_, s) | Pattern::Map(_, _, s) | Pattern::List(_, _, s) => Some(*s),
            Pattern::Typed(_, _, s) | Pattern::Range(_, _, s) | Pattern::Prefix(_, _, s) | Pattern::Bytes(_, s) => Some(*s),
            Pattern::As(p, _, s) => p.span().or(Some(*s)),
            Pattern::Literal(e) | Pattern::Equal(e) => Some(e.span),
            Pattern::After(s) | Pattern::Or(_, s) | Pattern::Struct(_, _, s) => Some(*s),
            Pattern::Skip => None,
        }
    }

    /// The key expressions of map patterns, in order.
    pub fn keys(&self) -> Vec<&Expr> {
        match self {
            Pattern::Name(..) | Pattern::Skip => vec![],
            Pattern::Tuple(items, _) => items.iter().flat_map(|p| p.keys()).collect(),
            Pattern::Map(entries, _, _) => entries.iter().flat_map(|(k, p)| std::iter::once(k).chain(p.keys())).collect(),
            Pattern::Struct(_, fields, _) => fields.iter().flat_map(|(_, p)| p.keys()).collect(),
            Pattern::List(items, rest, _) => items.iter().chain(rest.as_deref()).flat_map(|p| p.keys()).collect(),
            Pattern::Typed(p, _, _) | Pattern::Prefix(_, p, _) | Pattern::As(p, _, _) => p.keys(),
            Pattern::Or(alts, _) => alts.iter().flat_map(|p| p.keys()).collect(),
            Pattern::Equal(e) => vec![e],
            // The sizes of `bytes(x, n)`.
            Pattern::Bytes(segs, _) => segs
                .iter()
                .filter_map(|s| match &s.kind {
                    SegKind::Bytes(Some(n)) => Some(n),
                    _ => None,
                })
                .collect(),
            Pattern::Literal(_) | Pattern::Range(..) | Pattern::After(_) => vec![],
        }
    }

    pub fn keys_mut(&mut self) -> Vec<&mut Expr> {
        match self {
            Pattern::Name(..) | Pattern::Skip => vec![],
            Pattern::Tuple(items, _) => items.iter_mut().flat_map(|p| p.keys_mut()).collect(),
            Pattern::Map(entries, _, _) => {
                entries.iter_mut().flat_map(|(k, p)| std::iter::once(k).chain(p.keys_mut())).collect()
            }
            Pattern::List(items, rest, _) => items.iter_mut().chain(rest.as_deref_mut()).flat_map(|p| p.keys_mut()).collect(),
            Pattern::Struct(_, fields, _) => fields.iter_mut().flat_map(|(_, p)| p.keys_mut()).collect(),
            Pattern::Typed(p, _, _) | Pattern::Prefix(_, p, _) | Pattern::As(p, _, _) => p.keys_mut(),
            Pattern::Or(alts, _) => alts.iter_mut().flat_map(|p| p.keys_mut()).collect(),
            Pattern::Equal(e) => vec![e],
            Pattern::Bytes(segs, _) => segs
                .iter_mut()
                .filter_map(|s| match &mut s.kind {
                    SegKind::Bytes(Some(n)) => Some(n),
                    _ => None,
                })
                .collect(),
            Pattern::Literal(_) | Pattern::Range(..) | Pattern::After(_) => vec![],
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    And,
    Or,
    /// `&`, `|`, `^`: bit and, or, xor of integers.
    BitAnd,
    BitOr,
    BitXor,
    /// `<<`, `>>`: shifts (`>>` keeps the sign).
    Shl,
    Shr,
}

impl BinOp {
    /// `& | ^ << >>`.
    pub fn bitwise(self) -> bool {
        matches!(self, BinOp::BitAnd | BinOp::BitOr | BinOp::BitXor | BinOp::Shl | BinOp::Shr)
    }
}

impl std::fmt::Display for BinOp {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let s = match self {
            BinOp::Add => "+",
            BinOp::Sub => "-",
            BinOp::Mul => "*",
            BinOp::Div => "/",
            BinOp::Rem => "%",
            BinOp::Eq => "==",
            BinOp::Ne => "!=",
            BinOp::Lt => "<",
            BinOp::Le => "<=",
            BinOp::Gt => ">",
            BinOp::Ge => ">=",
            BinOp::And => "&&",
            BinOp::Or => "||",
            BinOp::BitAnd => "&",
            BinOp::BitOr => "|",
            BinOp::BitXor => "^",
            BinOp::Shl => "<<",
            BinOp::Shr => ">>",
        };
        f.write_str(s)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum UnOp {
    Neg,
    Not,
    /// `~`: the bits of an integer flipped (`~5` is -6).
    BitNot,
}

/// A lambda: `(x: int, y) -> x + y`.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Lambda {
    /// Each parameter's name, type (if written) and position.
    pub params: Vec<(String, Option<Type>, Span)>,
    /// `(x: int): string -> ...`: the return type, if written; otherwise
    /// inferred.
    pub ret: Option<Type>,
    /// An expression body `-> x + 1` is `[return x + 1;]` (`expr_body` set).
    pub body: Vec<Stmt>,
    pub expr_body: bool,
}

/// The names of the sides of `assert a < b;` (see [`Stmt::Assert`]).
pub const ASSERT_LEFT: &str = "assert@left";
pub const ASSERT_RIGHT: &str = "assert@right";

/// The name the value of `a` has in the `match` that `a ?? b` becomes.
pub const DEFAULT_VALUE: &str = "value@";

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub enum ExprKind {
    Int(String),
    Float(String),
    Bool(bool),
    Var(String),
    Unary(UnOp, Box<Expr>),
    Binary(BinOp, Box<Expr>, Box<Expr>),
    Call(String, Vec<Expr>),
    /// `Module.function(args)`: a call into another Potion module.
    RemoteCall(String, String, Vec<Expr>),
    /// A call to a function of an `extern module`; the type checker turns a
    /// `RemoteCall` naming an extern module into this.
    ExternCall(ExternCall),
    /// `#ok`, `#"hello world"`
    Atom(String),
    /// `"text"` (escapes already resolved)
    Str(String),
    /// `r"\d+"i`: a regular expression of type `regex`, its pattern as
    /// written and its flags (`i`, `m`, `s`).
    Regex(String, String),
    /// `sql"..."`: a value of type `Sql`.
    Sql(SqlLit),
    /// `html"..."`: a value of type `Html`.
    Html(HtmlLit),
    /// `[a, b, c]`
    List(Vec<Expr>),
    /// `[a, b, ...tail]`: cons cells in front of `tail`, which is not copied.
    ListCons(Vec<Expr>, Box<Expr>),
    /// `[...a, ...b]`: `a ++ b` (copies `a`).
    ListConcat(Box<Expr>, Box<Expr>),
    /// `(a, b)`, `(a,)`
    Tuple(Vec<Expr>),
    /// `{"tea": 3, "coffee": 5}`, `{}`
    Map(Vec<(Expr, Expr)>),
    /// `{...prices, "tea": 4}`: `prices` with keys added or replaced.
    MapUpdate(Box<Expr>, Vec<(Expr, Expr)>),
    /// `{...a, ...b}`: the keys of both, `b`'s values win (maps:merge/2).
    MapMerge(Box<Expr>, Box<Expr>),
    /// `prices["tea"]`: raises `{badkey, Key}` if the key is missing.
    Index(Box<Expr>, Box<Expr>),
    /// `prices.tea`: the same as `prices[#tea]`.
    Field(Box<Expr>, String),
    /// `unchecked m[key]`, `unchecked m.a["b"]`: map reads (all of the
    /// path) that need no check that the key is there. In `let {tea} =
    /// unchecked m;` it is about the pattern. The type checker replaces it
    /// by what it holds. `true`: it is an error if there is no map read in
    /// it (`false` for a part of the path of `unchecked user.cups[k] += 1;`).
    Unchecked(Box<Expr>, bool),
    /// Implicit `int` -> `float` conversion, inserted by the type checker where a
    /// `float` is expected and an `int` is given (`Geometry.area(3, 4)`).
    /// Integer literals are converted in place instead (`3` becomes `3.0`).
    ToFloat(Box<Expr>),
    /// `first<int>(xs)`: a call (`Call`, `RemoteCall` or `MethodCall`) with
    /// its type arguments given by hand. The type checker replaces it by
    /// the call.
    TypeArgs(Box<Expr>, Vec<Type>),
    /// `Unknown.to<T>(value)`, made by the type checker: `Ok(value)` if the
    /// value is a `T` (checked deeply when the program runs), else an
    /// `Error` that says what it is not.
    IsType(Box<Expr>, Type),
    /// Explicit cast `(int) e` / `(int64) e` / `(float) e`. Casting a float to an
    /// integer type truncates toward zero; `(int64)` raises `int_overflow` when
    /// the value does not fit in 64 bits.
    Cast(Type, Box<Expr>),
    /// `match (value) { pattern if guard -> result, ... }`
    Match(Box<Expr>, Vec<MatchArm>),
    /// `c ? a : b`: `a` when `c` is true, otherwise `b`.
    Cond(Box<Expr>, Box<Expr>, Box<Expr>),
    /// `a ?? b`: the value of `a`, or `b` when `a` has none (`#none`, an
    /// error). The type checker makes it a `match`.
    Default(Box<Expr>, Box<Expr>),
    /// `value?`: the `T` of `(#ok, T)` (or `ok` for `#ok`); any other value is
    /// returned from the function.
    Try(Box<Expr>),
    /// `try f(x)`: `(#ok, value)`, or `(#error, Failure)` (the lib's struct) when it raised
    /// (`#ok` for a `void` call).
    TryCatch(Box<Expr>),
    /// `"Hello ${name}"`: text with values in it, in order.
    Template(Vec<TemplatePiece>),
    /// `bytes[u8(1), u16(n), ...body]`: binary data built segment by segment.
    Bytes(Vec<Segment<Expr>>),
    /// `raise "text"`: an Erlang error whose reason is the string.
    Raise(Box<Expr>),
    /// The message a `receive` takes: the value of the `match` that
    /// `receive { ... }` is parsed into, with the `after` time if any (the
    /// `after` arm has the pattern [`Pattern::After`]).
    Receive(Option<Box<Expr>>),
    /// `spawn f(args)`: the call (`Call` or `RemoteCall`) runs in a new
    /// process; linked to this one for `spawn_link` (true).
    Spawn(Box<Expr>, bool),
    /// `spawn { ... }`, `spawn receives Msg { ... }`: the block runs in a new
    /// process (a `Lambda` of no parameters returning `void`); the type is
    /// what `self()` is in it, `void` without `receives`.
    /// Linked for `spawn_link { ... }` (true).
    SpawnBlock(Option<Type>, Box<Lambda>, bool),
    /// `(x: int) -> x * 2`, `x -> { ... }`. The type checker also turns a
    /// named function used as a value into one.
    Lambda(Box<Lambda>),
    /// `Shop.price` without `(`: another module's function as a value (the
    /// parser's guess for `Upper.name`; a variable of that name makes it a
    /// map read). The type checker turns it into a `Lambda`.
    FnRef(String, String),
    /// `age: 36` among the arguments of a struct construction `User("Ada", age: 36)`.
    NamedArg(String, Box<Expr>),
    /// `value.f(args)` on an expression that is not a plain name: a function of
    /// the value's struct (the type checker makes it a call with the value first).
    MethodCall(Box<Expr>, String, Vec<Expr>),
    /// A struct value, after type checking: full name and every field in
    /// declaration order (defaults filled in).
    StructLit(String, Vec<(String, Expr)>),
    /// `cache.get("tea")` on a `server<Cache>`, after type checking: the
    /// server, the server's full name, the `call` or `cast`, its arguments
    /// (without the state), and a `call`'s timeout (`None` for a `cast`).
    ServerCall(Box<Expr>, String, String, Vec<Expr>, Option<i64>),
    /// `x |> f(a)`: the value on the left goes in as the first argument of
    /// the call on the right, or where `_` is (`x |> f(a, _)`). The right side
    /// is a call, or a call with `?` after it. Kept for the formatter; the
    /// type checker turns it into the call, or keeps it (the call then holds
    /// a `Placeholder` and the left side is evaluated first).
    Pipe(Box<Expr>, Box<Expr>),
    /// `_` as an argument of the call on the right of `|>`.
    Placeholder,
    /// A call of a function value: `f(x)` where `f` is a variable (the type
    /// checker turns such a `Call` into this).
    Apply(Box<Expr>, Vec<Expr>),
    /// `[n in xs -> n * 2]`, `{... -> [k]: v}`, or a `for` statement.
    For(Box<For>),
    /// `n as const` in a lambda: the value the variable `n` has when the
    /// lambda is made (`n` is assigned later). Compiled as `n`.
    AsConst(String),
    /// A value that must be of the type: an argument of a pattern used as a
    /// value, for a parameter with a type of its own (`Circle(2)` with
    /// `r: float`). The type checker checks it and puts the value in its
    /// place.
    Typed(Box<Expr>, Type),
    /// `= provided`: only the default of a parameter or field.
    Provided(Box<Provided>),
    /// An entry of a `provide { Tenant: Shop(id) }` statement: the value (a
    /// `Typed` one) and the entry's name. It gives the function that puts
    /// the value before it back, which a `defer` calls (see
    /// [`crate::provide`]).
    Provide(Box<Expr>, Option<String>),
}

/// `for x in xs, y in 1..n if x != y`: the sources (each runs for every
/// element of the ones before), an optional filter, and what is made.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct For {
    /// `outer: for ...`: the name `break outer;` and `continue outer;` use.
    pub label: Option<String>,
    /// `for (const ...)` or `for (let ...)`; `Pattern` in `[x in xs -> ...]`.
    pub binding: Binding,
    pub sources: Vec<ForSource>,
    pub filter: Option<Expr>,
    pub body: ForBody,
}

/// `pattern in from` or `pattern in from..to` (a range of numbers, both ends
/// included). Elements that do not match the pattern are skipped. The type
/// checker turns a map into its `(key, value)` list.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ForSource {
    pub pattern: Pattern,
    pub from: Expr,
    pub to: Option<Expr>,
    pub span: Span,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub enum ForBody {
    /// `[x in xs -> value]`: a list.
    List(Expr),
    /// `{x in xs -> [key]: value}`: a map.
    Map(Expr, Expr),
    /// `for (const x in xs) { statements }`: a statement.
    Each(Vec<Stmt>),
}

impl For {
    fn exprs(&self) -> Vec<&Expr> {
        let mut out: Vec<&Expr> = Vec::new();
        for s in &self.sources {
            out.push(&s.from);
            out.extend(s.to.iter());
            out.extend(s.pattern.keys());
        }
        out.extend(self.filter.iter());
        match &self.body {
            ForBody::List(e) => out.push(e),
            ForBody::Map(k, v) => out.extend([k, v]),
            ForBody::Each(_) => {}
        }
        out
    }

    fn exprs_mut(&mut self) -> Vec<&mut Expr> {
        let mut out: Vec<&mut Expr> = Vec::new();
        for s in &mut self.sources {
            out.push(&mut s.from);
            out.extend(s.to.iter_mut());
            out.extend(s.pattern.keys_mut());
        }
        out.extend(self.filter.iter_mut());
        match &mut self.body {
            ForBody::List(e) => out.push(e),
            ForBody::Map(k, v) => {
                out.push(k);
                out.push(v);
            }
            ForBody::Each(_) => {}
        }
        out
    }
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct MatchArm {
    pub pattern: Pattern,
    /// The pattern's names can be assigned (from `if (let ...)`).
    pub assignable: bool,
    pub guard: Option<Expr>,
    pub body: ArmBody,
    pub span: Span,
}

/// The hidden name of an argument that is taken before its call (or before
/// the shape of a named pattern), so that arguments run in the order written.
pub fn taken_argument(at: Span, k: usize) -> String {
    format!("taken@{}@{}@{k}", at.line, at.col)
}

impl MatchArm {
    /// The name, in the one arm of a `match` that only takes such an argument
    /// (`taken_argument`): the arm always runs, like the call it stands for.
    pub fn takes_argument(&self) -> Option<&str> {
        let mut p = &self.pattern;
        while let Pattern::Typed(inner, ..) = p {
            p = inner;
        }
        match p {
            Pattern::Name(n, _) if n.starts_with("taken@") => Some(n),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub enum ArmBody {
    /// `-> value`
    Expr(Expr),
    /// `-> { statements }`: gives no value; when the `match` is used as a value
    /// it must leave the function with `return`.
    Block(Vec<Stmt>),
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ExternCall {
    /// The BEAM module atom (`math`, `Elixir.String`).
    pub module: String,
    pub function: String,
    pub args: Vec<Expr>,
    /// Check at run time that the result has the declared type (not `unchecked`).
    pub check: bool,
    /// A Rust function (`module` is its Rust path): only in pure functions,
    /// compiled into the NIF. (Boxed: every expression has room for one.)
    pub rust: Option<Box<RustDecl>>,
    /// Whether the declaration says `@no_side_effects`; `None` for a call
    /// that the compiler wrote (see [`crate::effects`]).
    pub quiet: Option<bool>,
}

/// Where an `extern rust` function is declared, for errors from rustc.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct RustDecl {
    /// The file, if not the calling module's own.
    pub path: Option<std::path::PathBuf>,
    pub span: Span,
    /// The declared parameter and result types.
    pub params: Vec<Type>,
    pub ret: Type,
    /// The function that holds its Potion body (see [`extern_body_name`]),
    /// if it has one.
    pub body: Option<String>,
    /// The package whose Rust code it is: 0 the program, `k` the `k`-th
    /// package. Set when the whole program is known.
    pub package: usize,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Expr {
    pub kind: ExprKind,
    pub span: Span,
    /// Filled in by the type checker.
    pub ty: Option<Type>,
}

impl Lambda {
    /// The variables around the lambda that its body reads, in the order of
    /// their first use.
    pub fn free(&self) -> Vec<String> {
        #[derive(Default)]
        struct Free {
            bound: Vec<String>,
            out: Vec<String>,
        }
        impl Free {
            fn read(&mut self, name: &str) {
                if !self.bound.iter().chain(&self.out).any(|b| b == name) {
                    self.out.push(name.to_string());
                }
            }
            fn bind(&mut self, p: &Pattern) {
                p.keys().into_iter().for_each(|k| self.expr(k));
                self.bound.extend(p.names().into_iter().map(|(n, _)| n.to_string()));
            }
            /// What `f` binds is forgotten after it.
            fn scope(&mut self, f: impl FnOnce(&mut Self)) {
                let n = self.bound.len();
                f(self);
                self.bound.truncate(n);
            }
            fn lambda(&mut self, l: &Lambda) {
                self.scope(|s| {
                    s.bound.extend(l.params.iter().map(|(n, _, _)| n.clone()));
                    s.stmts(&l.body);
                });
            }
            fn block(&mut self, body: &[Stmt]) {
                self.scope(|s| s.stmts(body));
            }
            fn stmts(&mut self, body: &[Stmt]) {
                for st in body {
                    match st {
                        Stmt::Let { name, value, .. } => {
                            self.expr(value);
                            self.bound.push(name.clone());
                        }
                        Stmt::LetPattern { pattern, value, else_body, .. } => {
                            self.expr(value);
                            else_body.iter().for_each(|b| self.block(b));
                            self.bind(pattern);
                        }
                        Stmt::IfLet { pattern, value, then_body, else_body, .. } => {
                            self.expr(value);
                            self.scope(|s| {
                                s.bind(pattern);
                                s.stmts(then_body);
                            });
                            else_body.iter().for_each(|b| self.block(b));
                        }
                        Stmt::While { pattern, cond, body, init, step, .. } => self.scope(|s| {
                            s.stmts(init);
                            s.expr(cond);
                            s.block(step);
                            pattern.iter().for_each(|p| s.bind(p));
                            s.stmts(body);
                        }),
                        Stmt::If { cond, then_body, else_body, .. } => {
                            self.expr(cond);
                            self.block(then_body);
                            else_body.iter().for_each(|b| self.block(b));
                        }
                        Stmt::Assign { name, value, .. } => {
                            self.expr(value);
                            self.read(name);
                        }
                        st => {
                            st.exprs().into_iter().for_each(|e| self.expr(e));
                            if let Stmt::Defer { body, .. } = st {
                                self.block(body);
                            }
                        }
                    }
                }
            }
            fn expr(&mut self, e: &Expr) {
                match &e.kind {
                    ExprKind::Var(n) | ExprKind::AsConst(n) => self.read(n),
                    ExprKind::Lambda(l) => self.lambda(l),
                    ExprKind::Match(value, arms) => {
                        self.expr(value);
                        for a in arms {
                            self.scope(|s| {
                                s.bind(&a.pattern);
                                a.guard.iter().for_each(|g| s.expr(g));
                                match &a.body {
                                    ArmBody::Expr(e) => s.expr(e),
                                    ArmBody::Block(b) => s.stmts(b),
                                }
                            });
                        }
                    }
                    ExprKind::For(f) => self.scope(|s| {
                        for src in &f.sources {
                            s.expr(&src.from);
                            src.to.iter().for_each(|t| s.expr(t));
                            s.bind(&src.pattern);
                        }
                        f.filter.iter().for_each(|c| s.expr(c));
                        match &f.body {
                            ForBody::Each(b) => s.stmts(b),
                            ForBody::List(v) => s.expr(v),
                            ForBody::Map(k, v) => {
                                s.expr(k);
                                s.expr(v);
                            }
                        }
                    }),
                    _ => {
                        e.children().into_iter().for_each(|c| self.expr(c));
                        e.blocks().into_iter().for_each(|b| self.block(b));
                    }
                }
            }
        }
        let mut free = Free::default();
        free.lambda(self);
        free.out
    }
}

impl Expr {
    pub fn new(kind: ExprKind, span: Span) -> Self {
        Expr { kind, span, ty: None }
    }

    /// The direct subexpressions, in evaluation order.
    pub fn children(&self) -> Vec<&Expr> {
        match &self.kind {
            ExprKind::Unary(_, a) | ExprKind::ToFloat(a) | ExprKind::Cast(_, a) | ExprKind::TypeArgs(a, _) | ExprKind::IsType(a, _) | ExprKind::Field(a, _) | ExprKind::Try(a) | ExprKind::TryCatch(a) | ExprKind::Unchecked(a, _) | ExprKind::Raise(a) | ExprKind::Spawn(a, _) | ExprKind::Typed(a, _) | ExprKind::Provide(a, _) => vec![a],
            ExprKind::Provided(p) => p.otherwise.iter().collect(),
            ExprKind::Receive(after) => after.iter().map(|a| &**a).collect(),
            ExprKind::Template(pieces) => pieces
                .iter()
                .filter_map(|p| match p {
                    TemplatePiece::Value(e) => Some(e),
                    TemplatePiece::Text(_) => None,
                })
                .collect(),
            ExprKind::Sql(lit) => lit
                .pieces
                .iter()
                .filter_map(|p| match p {
                    SqlPiece::Value { value, .. } => Some(value),
                    SqlPiece::Text(..) => None,
                })
                .collect(),
            ExprKind::Html(lit) => lit
                .pieces
                .iter()
                .filter_map(|p| match p {
                    HtmlPiece::Value { value, .. } => Some(value),
                    HtmlPiece::Text(..) => None,
                })
                .collect(),
            ExprKind::Bytes(segs) => segs
                .iter()
                .flat_map(|s| std::iter::once(&s.value).chain(match &s.kind {
                    SegKind::Bytes(Some(n)) => Some(n),
                    _ => None,
                }))
                .collect(),
            ExprKind::Apply(f, args) => std::iter::once(&**f).chain(args.iter()).collect(),
            ExprKind::Pipe(a, b) => vec![a, b],
            ExprKind::Cond(c, a, b) => vec![c, a, b],
            ExprKind::Default(a, b) => vec![a, b],
            ExprKind::Placeholder => vec![],
            ExprKind::Lambda(_) | ExprKind::SpawnBlock(..) | ExprKind::FnRef(..) => vec![],
            ExprKind::For(f) => f.exprs(),
            ExprKind::NamedArg(_, a) => vec![a],
            ExprKind::MethodCall(recv, _, args) => std::iter::once(&**recv).chain(args.iter()).collect(),
            ExprKind::StructLit(_, fields) => fields.iter().map(|(_, e)| e).collect(),
            ExprKind::ServerCall(recv, _, _, args, _) => std::iter::once(&**recv).chain(args.iter()).collect(),
            ExprKind::Match(value, arms) => std::iter::once(&**value)
                .chain(arms.iter().flat_map(|arm| {
                    let body = match &arm.body {
                        ArmBody::Expr(e) => Some(e),
                        ArmBody::Block(_) => None,
                    };
                    arm.pattern.keys().into_iter().chain(arm.guard.as_ref()).chain(body)
                }))
                .collect(),
            ExprKind::Binary(_, a, b) | ExprKind::Index(a, b) | ExprKind::MapMerge(a, b) | ExprKind::ListConcat(a, b) => vec![a, b],
            ExprKind::ListCons(heads, tail) => heads.iter().chain(std::iter::once(&**tail)).collect(),
            ExprKind::Call(_, args) | ExprKind::RemoteCall(_, _, args) | ExprKind::List(args) | ExprKind::Tuple(args) => {
                args.iter().collect()
            }
            ExprKind::ExternCall(c) => c.args.iter().collect(),
            ExprKind::Map(entries) => entries.iter().flat_map(|(k, v)| [k, v]).collect(),
            ExprKind::MapUpdate(base, entries) => {
                std::iter::once(&**base).chain(entries.iter().flat_map(|(k, v)| [k, v])).collect()
            }
            ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Bool(_) | ExprKind::Var(_) | ExprKind::AsConst(_) | ExprKind::Atom(_) | ExprKind::Str(_) | ExprKind::Regex(..) => {
                vec![]
            }
        }
    }

    /// The statement blocks directly in this expression (`match` arms).
    pub fn blocks(&self) -> Vec<&[Stmt]> {
        match &self.kind {
            ExprKind::Match(_, arms) => arms
                .iter()
                .filter_map(|a| match &a.body {
                    ArmBody::Block(b) => Some(b.as_slice()),
                    ArmBody::Expr(_) => None,
                })
                .collect(),
            ExprKind::Lambda(l) | ExprKind::SpawnBlock(_, l, _) => vec![l.body.as_slice()],
            ExprKind::For(f) => match &f.body {
                ForBody::Each(b) => vec![b.as_slice()],
                _ => vec![],
            },
            _ => vec![],
        }
    }

    pub fn blocks_mut(&mut self) -> Vec<&mut Vec<Stmt>> {
        match &mut self.kind {
            ExprKind::Match(_, arms) => arms
                .iter_mut()
                .filter_map(|a| match &mut a.body {
                    ArmBody::Block(b) => Some(b),
                    ArmBody::Expr(_) => None,
                })
                .collect(),
            ExprKind::Lambda(l) | ExprKind::SpawnBlock(_, l, _) => vec![&mut l.body],
            ExprKind::For(f) => match &mut f.body {
                ForBody::Each(b) => vec![b],
                _ => vec![],
            },
            _ => vec![],
        }
    }

    /// Whether it is `raise "..."`, which gives no value.
    pub fn raises(&self) -> bool {
        matches!(self.kind, ExprKind::Raise(_))
    }

    /// The code of a short expression as the program has it, to show in an
    /// error message.
    pub fn written(&self) -> Option<String> {
        let list = |es: &[Expr]| es.iter().map(Expr::written).collect::<Option<Vec<_>>>().map(|es| es.join(", "));
        Some(match &self.kind {
            ExprKind::Var(n) | ExprKind::Int(n) | ExprKind::Float(n) => n.clone(),
            ExprKind::Bool(b) => b.to_string(),
            ExprKind::Str(s) if !s.contains(['"', '\\', '\n']) => format!("\"{s}\""),
            ExprKind::Atom(a) => format!("#{a}"),
            ExprKind::Unary(UnOp::Neg, e) => format!("-{}", e.written()?),
            ExprKind::List(es) => format!("[{}]", list(es)?),
            ExprKind::Field(e, f) => format!("{}.{f}", e.written()?),
            ExprKind::Unchecked(e, _) => format!("unchecked {}", e.written()?),
            ExprKind::Index(e, k) => format!("{}[{}]", e.written()?, k.written()?),
            ExprKind::Call(f, args) => format!("{f}({})", list(args)?),
            ExprKind::RemoteCall(m, f, args) => format!("{m}.{f}({})", list(args)?),
            _ => return None,
        })
    }

    /// The direct subexpressions, mutable.
    pub fn children_mut(&mut self) -> Vec<&mut Expr> {
        match &mut self.kind {
            ExprKind::Unary(_, a) | ExprKind::ToFloat(a) | ExprKind::Cast(_, a) | ExprKind::TypeArgs(a, _) | ExprKind::IsType(a, _) | ExprKind::Field(a, _) | ExprKind::Try(a) | ExprKind::TryCatch(a) | ExprKind::Unchecked(a, _) | ExprKind::Raise(a) | ExprKind::Spawn(a, _) | ExprKind::Typed(a, _) | ExprKind::Provide(a, _) => vec![a],
            ExprKind::Provided(p) => p.otherwise.iter_mut().collect(),
            ExprKind::Receive(after) => after.iter_mut().map(|a| &mut **a).collect(),
            ExprKind::Template(pieces) => pieces
                .iter_mut()
                .filter_map(|p| match p {
                    TemplatePiece::Value(e) => Some(e),
                    TemplatePiece::Text(_) => None,
                })
                .collect(),
            ExprKind::Sql(lit) => lit
                .pieces
                .iter_mut()
                .filter_map(|p| match p {
                    SqlPiece::Value { value, .. } => Some(value),
                    SqlPiece::Text(..) => None,
                })
                .collect(),
            ExprKind::Html(lit) => lit
                .pieces
                .iter_mut()
                .filter_map(|p| match p {
                    HtmlPiece::Value { value, .. } => Some(value),
                    HtmlPiece::Text(..) => None,
                })
                .collect(),
            ExprKind::Bytes(segs) => segs
                .iter_mut()
                .flat_map(|s| {
                    let n = match &mut s.kind {
                        SegKind::Bytes(Some(n)) => Some(n),
                        _ => None,
                    };
                    std::iter::once(&mut s.value).chain(n)
                })
                .collect(),
            ExprKind::Apply(f, args) => std::iter::once(&mut **f).chain(args.iter_mut()).collect(),
            ExprKind::Pipe(a, b) => vec![a, b],
            ExprKind::Cond(c, a, b) => vec![c, a, b],
            ExprKind::Default(a, b) => vec![a, b],
            ExprKind::Placeholder => vec![],
            ExprKind::Lambda(_) | ExprKind::SpawnBlock(..) | ExprKind::FnRef(..) => vec![],
            ExprKind::For(f) => f.exprs_mut(),
            ExprKind::NamedArg(_, a) => vec![a],
            ExprKind::MethodCall(recv, _, args) => std::iter::once(&mut **recv).chain(args.iter_mut()).collect(),
            ExprKind::StructLit(_, fields) => fields.iter_mut().map(|(_, e)| e).collect(),
            ExprKind::ServerCall(recv, _, _, args, _) => std::iter::once(&mut **recv).chain(args.iter_mut()).collect(),
            ExprKind::Match(value, arms) => std::iter::once(&mut **value)
                .chain(arms.iter_mut().flat_map(|arm| {
                    let body = match &mut arm.body {
                        ArmBody::Expr(e) => Some(e),
                        ArmBody::Block(_) => None,
                    };
                    arm.pattern.keys_mut().into_iter().chain(arm.guard.as_mut()).chain(body)
                }))
                .collect(),
            ExprKind::Binary(_, a, b) | ExprKind::Index(a, b) | ExprKind::MapMerge(a, b) | ExprKind::ListConcat(a, b) => vec![a, b],
            ExprKind::ListCons(heads, tail) => heads.iter_mut().chain(std::iter::once(&mut **tail)).collect(),
            ExprKind::Call(_, args) | ExprKind::RemoteCall(_, _, args) | ExprKind::List(args) | ExprKind::Tuple(args) => {
                args.iter_mut().collect()
            }
            ExprKind::ExternCall(c) => c.args.iter_mut().collect(),
            ExprKind::Map(entries) => entries.iter_mut().flat_map(|(k, v)| [k, v]).collect(),
            ExprKind::MapUpdate(base, entries) => {
                std::iter::once(&mut **base).chain(entries.iter_mut().flat_map(|(k, v)| [k, v])).collect()
            }
            ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Bool(_) | ExprKind::Var(_) | ExprKind::AsConst(_) | ExprKind::Atom(_) | ExprKind::Str(_) | ExprKind::Regex(..) => {
                vec![]
            }
        }
    }
}

impl Stmt {
    /// The expressions directly in this statement (not in nested blocks).
    pub fn exprs(&self) -> Vec<&Expr> {
        match self {
            Stmt::LetPattern { pattern, value, .. } | Stmt::IfLet { pattern, value, .. } => {
                std::iter::once(value).chain(pattern.keys()).collect()
            }
            Stmt::Assert { pattern, value, sides, .. } => {
                sides.iter().flat_map(|s| [&s.1, &s.2]).chain(std::iter::once(value)).chain(pattern.iter().flat_map(|p| p.keys())).collect()
            }
            Stmt::While { pattern, cond, .. } => std::iter::once(cond).chain(pattern.iter().flat_map(|p| p.keys())).collect(),
            Stmt::Let { value: e, .. } | Stmt::Assign { value: e, .. } | Stmt::Expr { expr: e, .. } | Stmt::Return { value: Some(e), .. } => vec![e],
            Stmt::If { cond, .. } => vec![cond],
            Stmt::Return { value: None, .. } | Stmt::Break { .. } | Stmt::Continue { .. } | Stmt::Defer { .. } => vec![],
        }
    }

    /// The nested blocks of the statement itself, without those in its
    /// expressions.
    pub fn own_blocks(&self) -> Vec<&[Stmt]> {
        match self {
            Stmt::If { then_body, else_body, .. } | Stmt::IfLet { then_body, else_body, .. } => {
                std::iter::once(then_body.as_slice()).chain(else_body.as_deref()).collect()
            }
            Stmt::LetPattern { else_body: Some(b), .. } => vec![b.as_slice()],
            Stmt::While { body, init, step, .. } => vec![init.as_slice(), body.as_slice(), step.as_slice()],
            Stmt::Defer { body, .. } => vec![body.as_slice()],
            _ => vec![],
        }
    }

    /// The nested blocks of an `if` or a `let ... else`, and of `match` arms
    /// in the statement's expressions.
    pub fn blocks(&self) -> Vec<&[Stmt]> {
        let mut out = self.own_blocks();
        for e in self.exprs() {
            expr_blocks(e, &mut out);
        }
        out
    }

    pub fn exprs_mut(&mut self) -> Vec<&mut Expr> {
        match self {
            Stmt::LetPattern { pattern, value, .. } | Stmt::IfLet { pattern, value, .. } => {
                std::iter::once(value).chain(pattern.keys_mut()).collect()
            }
            Stmt::Assert { pattern, value, sides, .. } => {
                let sides = sides.iter_mut().flat_map(|s| {
                    let (_, a, b) = &mut **s;
                    [a, b]
                });
                sides.chain(std::iter::once(value)).chain(pattern.iter_mut().flat_map(|p| p.keys_mut())).collect()
            }
            Stmt::While { pattern, cond, .. } => std::iter::once(cond).chain(pattern.iter_mut().flat_map(|p| p.keys_mut())).collect(),
            Stmt::Let { value: e, .. } | Stmt::Assign { value: e, .. } | Stmt::Expr { expr: e, .. } | Stmt::Return { value: Some(e), .. } => vec![e],
            Stmt::If { cond, .. } => vec![cond],
            Stmt::Return { value: None, .. } | Stmt::Break { .. } | Stmt::Continue { .. } | Stmt::Defer { .. } => vec![],
        }
    }

    /// The nested blocks of the statement itself, without those in its
    /// expressions.
    pub fn own_blocks_mut(&mut self) -> Vec<&mut Vec<Stmt>> {
        match self {
            Stmt::If { then_body, else_body, .. } | Stmt::IfLet { then_body, else_body, .. } => std::iter::once(then_body).chain(else_body).collect(),
            Stmt::LetPattern { else_body: Some(b), .. } => vec![b],
            Stmt::While { body, init, step, .. } => vec![init, body, step],
            Stmt::Defer { body, .. } => vec![body],
            _ => vec![],
        }
    }

    /// Mutable statement blocks: `if`, `let ... else`, and `match` arms anywhere
    /// in the statement's expressions.
    pub fn blocks_mut(&mut self) -> Vec<&mut Vec<Stmt>> {
        let mut out: Vec<&mut Vec<Stmt>> = Vec::new();
        match self {
            Stmt::If { cond, then_body, else_body, .. } => {
                expr_blocks_mut(cond, &mut out);
                out.push(then_body);
                if let Some(b) = else_body {
                    out.push(b);
                }
            }
            Stmt::LetPattern { pattern, value, else_body, .. } => {
                expr_blocks_mut(value, &mut out);
                for k in pattern.keys_mut() {
                    expr_blocks_mut(k, &mut out);
                }
                if let Some(b) = else_body {
                    out.push(b);
                }
            }
            Stmt::While { pattern, cond, body, init, step, .. } => {
                expr_blocks_mut(cond, &mut out);
                for p in pattern.iter_mut() {
                    for k in p.keys_mut() {
                        expr_blocks_mut(k, &mut out);
                    }
                }
                out.push(init);
                out.push(body);
                out.push(step);
            }
            Stmt::IfLet { pattern, value, then_body, else_body, .. } => {
                expr_blocks_mut(value, &mut out);
                for k in pattern.keys_mut() {
                    expr_blocks_mut(k, &mut out);
                }
                out.push(then_body);
                if let Some(b) = else_body {
                    out.push(b);
                }
            }
            Stmt::Assert { pattern, value, sides, .. } => {
                if let Some(s) = sides {
                    let (_, a, b) = &mut **s;
                    expr_blocks_mut(a, &mut out);
                    expr_blocks_mut(b, &mut out);
                }
                expr_blocks_mut(value, &mut out);
                for k in pattern.iter_mut().flat_map(|p| p.keys_mut()) {
                    expr_blocks_mut(k, &mut out);
                }
            }
            Stmt::Let { value: e, .. } | Stmt::Assign { value: e, .. } | Stmt::Expr { expr: e, .. } | Stmt::Return { value: Some(e), .. } => {
                expr_blocks_mut(e, &mut out)
            }
            Stmt::Return { value: None, .. } | Stmt::Break { .. } | Stmt::Continue { .. } => {}
            Stmt::Defer { body, .. } => out.push(body),
        }
        out
    }
}

/// The `match` arm blocks anywhere inside `e` (not inside those blocks).
fn expr_blocks<'a>(e: &'a Expr, out: &mut Vec<&'a [Stmt]>) {
    out.extend(e.blocks());
    for c in e.children() {
        expr_blocks(c, out);
    }
}

fn expr_blocks_mut<'a>(e: &'a mut Expr, out: &mut Vec<&'a mut Vec<Stmt>>) {
    if !matches!(e.kind, ExprKind::Lambda(_) | ExprKind::SpawnBlock(..) | ExprKind::For(_) | ExprKind::Match(..)) {
        for c in e.children_mut() {
            expr_blocks_mut(c, out);
        }
        return;
    }
    match &mut e.kind {
        ExprKind::Lambda(l) | ExprKind::SpawnBlock(_, l, _) => out.push(&mut l.body),
        ExprKind::For(f) => {
            let For { sources, filter, body, .. } = &mut **f;
            for s in sources.iter_mut() {
                expr_blocks_mut(&mut s.from, out);
                if let Some(t) = &mut s.to {
                    expr_blocks_mut(t, out);
                }
                for k in s.pattern.keys_mut() {
                    expr_blocks_mut(k, out);
                }
            }
            if let Some(g) = filter {
                expr_blocks_mut(g, out);
            }
            match body {
                ForBody::List(x) => expr_blocks_mut(x, out),
                ForBody::Map(k, v) => {
                    expr_blocks_mut(k, out);
                    expr_blocks_mut(v, out);
                }
                ForBody::Each(b) => out.push(b),
            }
        }
        ExprKind::Match(value, arms) => {
            expr_blocks_mut(value, out);
            for arm in arms {
                for k in arm.pattern.keys_mut() {
                    expr_blocks_mut(k, out);
                }
                if let Some(g) = &mut arm.guard {
                    expr_blocks_mut(g, out);
                }
                match &mut arm.body {
                    ArmBody::Block(b) => out.push(b),
                    ArmBody::Expr(x) => expr_blocks_mut(x, out),
                }
            }
        }
        _ => unreachable!(),
    }
}
