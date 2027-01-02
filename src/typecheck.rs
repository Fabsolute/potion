//! Static type checking. Annotates every expression with its type.

use crate::allow::Kind as Lint;
use std::collections::{HashMap, HashSet};
use std::cell::OnceCell;
use std::rc::Rc;

use crate::ast::*;
use crate::resolve::KEYED;
use crate::error::{CompileError, Result, Span, Warning};

/// A function's type signature as seen by callers.
#[derive(Debug, Clone)]
pub struct Sig {
    /// `function first<T>(...)`: inferred at each call.
    pub type_params: Vec<String>,
    /// Those of them that are its struct's (`T` in `struct Page<T>`): type
    /// arguments given by hand may leave them to the arguments.
    pub header_params: Vec<String>,
    pub params: Vec<Type>,
    pub ret: Type,
    pub pure: bool,
    pub exported: bool,
    /// For a function of an `extern module`: the BEAM module atom and whether
    /// the result is checked at run time.
    pub external: Option<External>,
    /// A function of a `lib` module (see [`mark_lib`]): some may be called in
    /// guards.
    pub lib: bool,
    /// `receives T`: the function runs `receive` in its caller's process, so
    /// only a function with the same `T` (or `spawn`) may call it.
    pub receives: Option<Type>,
    /// `inline function`: there is no BEAM function to `spawn`.
    pub inline: bool,
    /// The entry [`STRUCT`] of a struct's interface: its fields (`params`
    /// holds their types, `ret` the struct's type).
    pub fields: Option<Vec<StructField>>,
    /// A server's `call`, `cast` or `receive`.
    pub handler: Option<Handler>,
    /// The parameters' names, for named arguments (empty where there are
    /// none to name).
    pub names: Vec<String>,
    /// The parameters' defaults (`greeting: string = "Hello"`), parsed and
    /// not yet checked; empty when none has one.
    pub defaults: Vec<Option<Expr>>,
    /// For typed clauses: each definition's parameter types and return type
    /// (a call takes the one its arguments fit).
    pub overloads: Vec<(Vec<Type>, Type)>,
    /// On the [`INTERFACE`] entry of an interface, and on the [`STRUCT`]
    /// entry of a struct that implements interfaces.
    pub iface: Option<IfaceSig>,
    /// `<T: number>`, `<T: Money>`: what each call's type arguments must be.
    pub bounds: Vec<Bound>,
    /// `@annotation<Where>`: the function is an annotation, written with
    /// `@` on what `Where` says.
    pub annotation: Option<Type>,
    /// `@annotation<Where>(unique: true)`: at most once on one field or
    /// function.
    pub unique: bool,
    /// `@deprecated("...")`: each call warns with this text.
    pub deprecated: Option<String>,
    /// `@Allow.unused_result(in_callers: true)`: a call's result may be left
    /// unused.
    pub quiet: bool,
    /// `@Operator.multiply(commutative: true)`: the operators that a struct's
    /// function is, each with whether it also takes its sides the other way
    /// around (see `struct_operator`).
    pub operators: Vec<(String, bool)>,
    /// On a struct's [`STRUCT`] entry: the fields that an annotation, as
    /// `@Json.name("...")`, gives another JSON key, with that key.
    pub json_keys: Vec<(String, String)>,
    /// On the same entry: the fields' annotations, some of them checks
    /// (`@Json.min(18)`).
    pub json_rules: Vec<JsonRule>,
    /// On the entry of a name that several functions have: for each, its own
    /// name (another entry) and the fewest and most arguments it takes, the
    /// server's state among them. (The rest of the entry is the first one's.)
    pub arities: Vec<(String, (usize, usize))>,
}

/// What callers need of an interface ([`INTERFACE`] entry), or of the
/// interfaces a struct implements ([`STRUCT`] entry).
#[derive(Debug, Clone, Default)]
pub struct IfaceSig {
    /// `for T`: the implementing type's name in the functions' types.
    pub target: String,
    /// The functions without a default body.
    pub required: Vec<String>,
    /// The functions with one (copied into each struct that does not write
    /// its own).
    pub defaults: Vec<Function>,
    /// A struct's interfaces, `Container<A>` with the struct's parameters.
    pub implements: Vec<(Type, Span)>,
    /// `interface Store for server`: only servers implement it.
    pub server: bool,
}

/// The key of an interface's own entry in its interface.
pub const INTERFACE: &str = " interface";

/// The key of a struct's own entry in its interface (no function has a
/// name with a space).
pub const STRUCT: &str = " struct";

/// The key marking a server's interface (a copy of its [`STRUCT`] entry).
pub const SERVER: &str = " server";

/// The key of a supervisor's own entry: `fields` holds its server children
/// (by name, typed `server<Cache>`).
pub const SUPERVISOR: &str = " supervisor";

/// The key marking an extern server's interface (a copy of its [`STRUCT`]
/// entry): a `server<Database>` is the name its library process is
/// registered under.
pub const EXTERN_SERVER: &str = " extern server";

/// The functions the compiler writes for a server or supervisor: a
/// function of the program may not have these names.
const SERVER_NAMES: [&str; 9] = ["start", "start_detached", "start_link", "start_link_idle", "child_spec", "handle_call", "handle_cast", "handle_info", "code_change"];

/// The name a supervisor registers its child `child` under (an atom).
pub fn child_name(supervisor: &str, child: &str) -> String {
    format!("Potion.{supervisor}.{child}")
}

/// A supervisor's child as a value: a server is `{Name, Node}` (this node
/// unless `node` is given), so that sent to another node it still means
/// this one's; an extern server (the name its library registered) and a
/// topic stay the atom.
fn server_handle(name: String, ty: &Type, node: Option<Expr>, span: Span) -> ExprKind {
    if !matches!(ty, Type::Server(_)) || extern_server_of(ty).is_some() {
        return ExprKind::Atom(name);
    }
    let mut atom = Expr::new(ExprKind::Atom(name), span);
    atom.ty = Some(Type::Atom);
    let node = node.unwrap_or_else(|| {
        let mut here = Expr::new(ExprKind::ExternCall(ExternCall { module: "erlang".into(), function: "node".into(), args: Vec::new(), check: false, rust: None, quiet: None }), span);
        here.ty = Some(Type::Atom);
        here
    });
    ExprKind::Tuple(vec![atom, node])
}

/// A fresh name for a value the type checker introduces.
fn fresh(what: &str) -> String {
    static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    format!("{what}@{}", N.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
}

/// The `lib` functions a guard may call, as the BEAM guard functions that
/// give the same result: (module, function, guard function, arguments swapped).
pub const GUARD_FUNCTIONS: [(&str, &str, &str, bool); 8] = [
    ("List", "length", "length", false),
    ("Map", "size", "map_size", false),
    ("Map", "has_key", "is_map_key", true),
    ("Int", "abs", "abs", false),
    ("Int", "min", "min", false),
    ("Int", "max", "max", false),
    ("Float", "abs", "abs", false),
    ("Bytes", "size", "byte_size", false),
];

/// Marks the functions of a `lib` module's interface.
pub fn mark_lib(iface: &mut Interface) {
    iface.values_mut().for_each(|s| s.lib = true);
}

#[derive(Debug, Clone)]
pub struct External {
    pub module: String,
    /// The real function name (differs from the Potion name with `as`).
    pub function: String,
    pub unchecked: bool,
    /// Marked `@no_side_effects`.
    pub quiet: bool,
    /// An `extern rust` function (`module` is the Rust path).
    pub rust: Option<Box<RustDecl>>,
}

impl External {
    /// From a module name as `ExternModule::beam_name` gives it.
    pub fn new(beam: &str, function: &str, unchecked: bool, quiet: bool, decl: RustDecl) -> External {
        match beam.strip_prefix(RUST_PREFIX) {
            Some(path) => External { module: path.to_string(), function: function.to_string(), unchecked: true, quiet, rust: Some(Box::new(decl)) },
            None => External { module: beam.to_string(), function: function.to_string(), unchecked, quiet, rust: None },
        }
    }
}

/// The functions of one module, by name.
pub type Interface = HashMap<String, Sig>;

/// Interfaces of the other modules a module may call, by module name.
/// Every module is checked with a copy of its own, in which few of them
/// change: copies share the map, and each has what changed in it apart.
#[derive(Debug, Clone, Default)]
pub struct Interfaces {
    shared: Rc<SharedInterfaces>,
    /// Instead of the shared ones of these names.
    own: HashMap<String, Rc<Interface>>,
}

#[derive(Debug, Default)]
struct SharedInterfaces {
    all: HashMap<String, Rc<Interface>>,
    /// The names of the [`special`] ones, looked for once for all copies.
    specials: OnceCell<Vec<String>>,
    /// Whether one is [`open`].
    open: OnceCell<bool>,
}

/// Whether an interface has more than functions to call and a struct's fields:
/// a server, an interface, an operator or a cast, a struct with type
/// parameters, of an `extern` block or that implements something. Most have
/// not, and what each module's check goes over are only these.
fn special(i: &Interface) -> bool {
    i.iter().any(|(name, sig)| match name.as_str() {
        STRUCT => !sig.type_params.is_empty() || sig.external.is_some() || sig.iface.as_ref().is_some_and(|i| !i.implements.is_empty()),
        _ => name.starts_with(' ') || !sig.operators.is_empty(),
    })
}

/// Whether a function of it has a result type that is not known yet.
fn open(i: &Interface) -> bool {
    i.values().any(|s| pending_in(&s.ret).is_some())
}

impl Interfaces {
    pub fn new() -> Interfaces {
        Interfaces::default()
    }

    pub fn get(&self, module: &str) -> Option<&Interface> {
        self.own.get(module).or_else(|| self.shared.all.get(module)).map(|i| &**i)
    }

    /// The map that has `module`, or is to have it, for a change: the shared
    /// one while nobody shares it.
    fn place(&mut self, module: &str) -> &mut HashMap<String, Rc<Interface>> {
        if self.own.contains_key(module) || Rc::get_mut(&mut self.shared).is_none() {
            if let (None, Some(i)) = (self.own.get(module), self.shared.all.get(module)) {
                self.own.insert(module.to_string(), i.clone());
            }
            return &mut self.own;
        }
        let shared = Rc::get_mut(&mut self.shared).expect("nobody shares it");
        (shared.specials, shared.open) = Default::default();
        &mut shared.all
    }

    pub fn get_mut(&mut self, module: &str) -> Option<&mut Interface> {
        self.place(module).get_mut(module).map(Rc::make_mut)
    }

    /// The interface of `module`, an empty one if it has none yet.
    pub fn at(&mut self, module: &str) -> &mut Interface {
        Rc::make_mut(self.place(module).entry(module.to_string()).or_default())
    }

    pub fn contains_key(&self, module: &str) -> bool {
        self.get(module).is_some()
    }

    pub fn insert(&mut self, module: String, interface: Interface) {
        self.place(&module).insert(module, Rc::new(interface));
    }

    pub fn iter(&self) -> impl Iterator<Item = (&String, &Interface)> {
        self.shared.all.iter().filter(|(m, _)| self.own.is_empty() || !self.own.contains_key(*m)).chain(&self.own).map(|(m, i)| (m, &**i))
    }

    /// What changed is shared too from here on, for the copies to come.
    pub fn settle(&mut self) {
        if self.own.is_empty() {
            return;
        }
        let mut all = match Rc::get_mut(&mut self.shared) {
            Some(shared) => std::mem::take(&mut shared.all),
            None => self.shared.all.clone(),
        };
        all.extend(self.own.drain());
        self.shared = Rc::new(SharedInterfaces { all, ..Default::default() });
    }

    /// The [`special`] ones.
    fn specials(&self) -> impl Iterator<Item = (&String, &Interface)> {
        let all = self.shared.specials.get_or_init(|| self.shared.all.iter().filter(|(_, i)| special(i)).map(|(m, _)| m.clone()).collect());
        let shared = all.iter().filter(|m| !self.own.contains_key(*m)).map(|m| (m, &*self.shared.all[m]));
        shared.chain(self.own.iter().map(|(m, i)| (m, &**i)).filter(|(_, i)| special(i)))
    }

    /// Whether the result type of a function in one of them is not known yet.
    fn any_open(&self) -> bool {
        if !self.own.is_empty() {
            return self.values().any(open);
        }
        *self.shared.open.get_or_init(|| self.shared.all.values().any(|i| open(i)))
    }

    pub fn keys(&self) -> impl Iterator<Item = &String> {
        self.iter().map(|(m, _)| m)
    }

    pub fn values(&self) -> impl Iterator<Item = &Interface> {
        self.iter().map(|(_, i)| i)
    }
}

impl Extend<(String, Interface)> for Interfaces {
    fn extend<I: IntoIterator<Item = (String, Interface)>>(&mut self, all: I) {
        all.into_iter().for_each(|(m, i)| self.insert(m, i));
    }
}

impl FromIterator<(String, Interface)> for Interfaces {
    fn from_iter<I: IntoIterator<Item = (String, Interface)>>(all: I) -> Interfaces {
        let all = all.into_iter().map(|(m, i)| (m, Rc::new(i))).collect();
        Interfaces { shared: Rc::new(SharedInterfaces { all, ..Default::default() }), own: HashMap::new() }
    }
}

/// Signatures of every function of a parsed (not necessarily checked) module,
/// and for a struct its fields (under [`STRUCT`]).
/// Function `name`'s `@annotation<...>` or `@deprecated(...)` (Core's:
/// `which` without a module).
/// A struct's annotations, as the function `annotations@` that
/// `crate::comptime` reads and removes: for each, `(tag, value, name, #name,
/// kind)`, the kind `#field` or `(#function, before, [(hole, #int | #string)],
/// after, rest)`: how many parameters come before the `...`, the names the
/// annotation fills, how many come after, and whether there is a `...`.
fn annotation_table(module: &Module, entries: Vec<Expr>) -> Function {
    let span = module.span;
    Function {
        infer: false,
        found: false,
        bounds: Vec::new(),
        visibility: Visibility::Export,
        pure: false,
        portable: false,
        native: false,
        inline: false,
        name: crate::comptime::TABLE.into(),
        type_params: Vec::new(),
        params: Vec::new(),
        ret: Type::List(Box::new(Type::unknown())),
        receives: None,
        handler: None,
        clauses: Clauses::None,
        body: vec![Stmt::Return { value: Some(Expr::new(ExprKind::List(entries), span)), span }],
        span,
    }
}

/// What `call` of an `Annotated` is for an annotation that goes on `place`:
/// `void` for `Field`; a function type with `...` with a `map<string, string>` in its
/// place and an `Option` of its result; another function type as it is.
fn annotated_call(place: &Type) -> Option<Type> {
    match place {
        Type::Struct(n, _) if n == crate::builtin::FIELD => Some(Type::Void),
        Type::Fn(ps, r) => match ps.iter().position(|p| *p == Type::Rest) {
            Some(at) => {
                let mut ps = ps.clone();
                ps[at] = Type::Map(Box::new(Type::String), Box::new(Type::String));
                Some(Type::Fn(ps, Box::new(Type::union(vec![Type::Tuple(vec![Type::AtomLit("ok".into()), (**r).clone()]), Type::AtomLit("none".into())]).ok()?)))
            }
            None => Some(place.clone()),
        },
        _ => None,
    }
}

/// How an entry of a struct's annotation table is found: the annotation
/// function's result type and what it goes on, in full.
fn annotation_tag(value: &Type, place: &Type) -> String {
    format!("{} @ {}", value.text(), place.text())
}

/// Two fields of a struct with one JSON key are an error, and so is a field
/// with two keys.
fn check_json_keys(module: &Module) -> Result<()> {
    let Some(fields) = &module.fields else { return Ok(()) };
    let keyed: Vec<&Annotation> = module.annotations.iter().filter(|a| a.key.is_some()).collect();
    for (i, a) in keyed.iter().enumerate() {
        if let (AnnotationTarget::Field(f), Some(b)) = (&a.target, keyed[..i].iter().find(|b| b.target == a.target)) {
            return Err(CompileError::new(format!("field `{f}` has one JSON key, and both `@{}` and `@{}` give it one", b.name, a.name), a.span));
        }
    }
    let keys = json_keys(module);
    let key = |f: &str| keys.iter().find(|(n, _)| n == f).map_or(f.to_string(), |(_, k)| k.clone());
    for (i, f) in fields.iter().enumerate() {
        let k = key(&f.name);
        if let Some(g) = fields[..i].iter().find(|g| key(&g.name) == k) {
            return Err(CompileError::new(format!("fields `{}` and `{}` both have JSON key `{k}`: give one another `@Json.name(...)`", g.name, f.name), f.span));
        }
    }
    Ok(())
}

/// The operators function `name` is marked as (`@Operator.multiply`), and
/// whether each also takes its sides the other way around.
fn operators_of(module: &Module, name: &str) -> Vec<(String, bool)> {
    let on = |a: &&Annotation| a.target == AnnotationTarget::Function(name.to_string());
    module.annotations.iter().filter(on).filter_map(|a| {
        let f = match a.name.strip_prefix("Operator.") {
            Some(f) => f,
            None => module.uses.iter().find_map(|u| u.function.as_ref().filter(|(_, n)| u.path == "Operator" && *n == a.name)).map(|(f, _)| f.as_str())?,
        };
        let x = a.args.first().map(|x| if let ExprKind::NamedArg(_, v) = &x.kind { v } else { x });
        let x = x.map(|x| if let ExprKind::Typed(v, _) = &x.kind { v } else { x });
        Some((f.to_string(), f == "compare" || matches!(x.map(|x| &x.kind), Some(ExprKind::Bool(true)))))
    }).collect()
}

/// The `unique` of an `@annotation<Where>(...)`: false when it is left out,
/// `None` when the arguments are others.
fn is_unique(a: &Annotation) -> Option<bool> {
    let x = match a.args.as_slice() {
        [] => return Some(false),
        [Expr { kind: ExprKind::NamedArg(n, v), .. }] if n == "unique" => v,
        [x] => x,
        _ => return None,
    };
    match &x.kind {
        ExprKind::Bool(b) => Some(*b),
        ExprKind::Typed(v, _) => if let ExprKind::Bool(b) = v.kind { Some(b) } else { None },
        _ => None,
    }
}

/// `@Json.min(18)` or `@Checks.even` on a struct's field, which checks it if
/// the function gives a `Json.Check<T>`.
#[derive(Debug, Clone)]
pub struct JsonRule {
    pub field: String,
    pub module: String,
    pub function: String,
    /// Constants.
    pub args: Vec<Expr>,
}

/// Whether `e` is a tuple with a lambda that leaves out a parameter's type.
fn has_bare_lambda(e: &Expr) -> bool {
    matches!(&e.kind, ExprKind::Tuple(items) if items.iter().any(|i| matches!(&i.kind, ExprKind::Lambda(l) if l.params.iter().any(|p| p.1.is_none()))))
}

/// `Json.Check<T>`, `(Fn<T, bool>, string)`: its `T`.
fn check_of(ret: &Type) -> Option<&Type> {
    match ret {
        Type::Tuple(ts) => match ts.as_slice() {
            [Type::Fn(ps, b), Type::String] if ps.len() == 1 && **b == Type::Bool => Some(&ps[0]),
            _ => None,
        },
        _ => None,
    }
}

/// The annotations of a struct's fields that may be checks, in written order.
fn json_rules(module: &Module) -> Vec<JsonRule> {
    module
        .annotations
        .iter()
        .filter_map(|a| {
            let AnnotationTarget::Field(field) = &a.target else { return None };
            let (m, f) = match a.name.rsplit_once('.') {
                Some((m, f)) => (m.to_string(), f.to_string()),
                None => module
                    .uses
                    .iter()
                    .find_map(|u| u.function.as_ref().filter(|(_, n)| *n == a.name).map(|(f, _)| (u.path.clone(), f.clone())))
                    .unwrap_or((module.name.clone(), a.name.clone())),
            };
            Some(JsonRule { field: field.clone(), module: m, function: f, args: a.args.clone() })
        })
        .collect()
}

/// Does the type hold a type parameter?
fn has_var(t: &Type) -> bool {
    let mut vars = Vec::new();
    t.vars(&mut vars);
    !vars.is_empty()
}

fn wrong_check(shown: &str, t: &Type, field: &str, ft: &Type) -> String {
    format!("`@{shown}` checks {} `{t}`, and field `{field}` is {} `{ft}`", a_or_an(&t.to_string()), a_or_an(&ft.to_string()))
}

/// The call of the annotation function `m.f` on a field of type `ft`. Type
/// parameters that only its result has come from the field: the `T` of
/// `Json.min_length<T>(length: int): Json.Check<string | list<T>>`.
fn annotation_call(own: bool, m: &str, f: &str, sig: &Sig, args: &[Expr], ft: Option<&Type>, span: Span) -> Expr {
    fn find(p: &Type, t: &Type, v: &str) -> Option<Type> {
        match (p, t) {
            (Type::Var(n), _) if n == v => Some(t.clone()),
            (Type::List(a), Type::List(b)) => find(a, b, v),
            (Type::Map(a, b), Type::Map(c, d)) => find(a, c, v).or_else(|| find(b, d, v)),
            (Type::Union(ps), t) => ps.iter().filter(|p| !matches!(p, Type::Var(_))).find_map(|p| find(p, t, v)),
            _ => None,
        }
    }
    let call = Expr::new(if own { ExprKind::Call(f.to_string(), args.to_vec()) } else { ExprKind::RemoteCall(m.to_string(), f.to_string(), args.to_vec()) }, span);
    let (Some(p), Some(ft)) = (check_of(&sig.ret), ft) else { return call };
    if sig.type_params.is_empty() || sig.params.iter().any(has_var) {
        return call;
    }
    let ft = crate::sql::option_of(ft).unwrap_or(ft);
    // (`int` for one that the field does not have: a `string` has no `T`.)
    let types = sig.type_params.iter().map(|v| find(p, ft, v).filter(|t| !has_var(t)).unwrap_or(Type::Int)).collect();
    Expr::new(ExprKind::TypeArgs(Box::new(call), types), span)
}

/// The fields of a struct that an annotation gives another JSON key (it
/// gives a `Json.Key`, as `@Json.name("key")` does), with that key.
fn json_keys(module: &Module) -> Vec<(String, String)> {
    let key = |a: &Annotation| match (&a.target, &a.key) {
        (AnnotationTarget::Field(field), Some(key)) => Some((field.clone(), key.clone())),
        _ => None,
    };
    module.annotations.iter().filter_map(key).collect()
}

/// `Json.Tagged<#say>`, `Json.Tagged<#say, #kind>` among the interfaces a
/// struct implements: the tag and its key.
fn json_tag(implements: &[(Type, Span)]) -> Option<(&str, &str)> {
    implements.iter().find_map(|(t, _)| match t {
        Type::Interface(n, args) if n == crate::ast::JSON_TAGGED => match args.as_slice() {
            [Type::AtomLit(tag), Type::AtomLit(key)] => Some((tag.as_str(), key.as_str())),
            _ => None,
        },
        _ => None,
    })
}

/// A struct's `Json.Tagged<...>`, written at `span`: a tag and a key that
/// are atom literals, and no field with that key.
fn check_json_tag(module: &Module, args: &[Type], span: Span) -> Result<()> {
    let mine = module.name.rsplit('.').next().unwrap_or(&module.name);
    if module.server {
        return Err(CompileError::new(format!("a server cannot implement `Json.Tagged`: it has no JSON form, and `{mine}`'s state is in its process"), span));
    }
    for (i, what) in [(0, "tag"), (1, "key")] {
        if !matches!(&args[i], Type::AtomLit(_)) {
            let example = if i == 0 { format!("Json.Tagged<#{}>", mine.to_lowercase()) } else { format!("Json.Tagged<#{}, #kind>", mine.to_lowercase()) };
            return Err(CompileError::new(format!("the {what} in `Json.Tagged` is one atom literal, as in `{example}`, not `{}`", args[i]), span));
        }
    }
    let Type::AtomLit(key) = &args[1] else { unreachable!() };
    let keys = json_keys(module);
    if let Some(f) = module.fields.iter().flatten().find(|f| keys.iter().find(|(n, _)| *n == f.name).map_or(&f.name, |(_, k)| k) == key) {
        return Err(CompileError::new(
            format!("field `{}` has the JSON key `{key}`, and so has the tag of `Json.Tagged`: give the field another with `@Json.name(...)`, or the tag, as in `Json.Tagged<{}, #kind>`", f.name, args[0]),
            f.span,
        ));
    }
    Ok(())
}

fn marked<'a>(module: &'a Module, name: &str, which: &str) -> Option<&'a Annotation> {
    module.annotations.iter().find(|a| a.name == which && a.target == AnnotationTarget::Function(name.to_string()))
}

impl Sig {
    /// Whether its last parameter is `...args: A`.
    fn takes_rest(&self) -> bool {
        matches!(self.params.last(), Some(Type::Var(n)) if many(n))
    }

    /// The fewest and the most arguments it takes.
    fn takes(&self) -> (usize, usize) {
        (self.params.len() - self.defaults.iter().filter(|d| d.is_some()).count(), self.params.len())
    }
}

/// The name of the function `f` of `iface` that takes `given` arguments, when
/// it has several `f`s. `shown` is what the call says; `hidden` arguments are
/// the compiler's (a server's state), so messages do not count them.
fn pick(iface: &Interface, f: &str, shown: &str, given: usize, hidden: usize, outside: bool, span: Span) -> Result<Option<String>> {
    let Some(sig) = iface.get(f).filter(|s| !s.arities.is_empty()) else { return Ok(None) };
    if let Some((name, _)) = sig.arities.iter().find(|(_, (least, most))| (*least..=*most).contains(&given)) {
        return Ok(Some(name.clone()));
    }
    let open: Vec<(usize, usize)> = sig.arities.iter().filter(|(n, _)| !outside || !sig.exported || iface[n].exported).map(|(_, r)| (r.0.saturating_sub(hidden), r.1.saturating_sub(hidden))).collect();
    let word = if open.iter().all(|r| *r == (1, 1)) { "argument" } else { "arguments" };
    Err(CompileError::new(format!("`{shown}` takes {} {word}, not {}", crate::arity::numbers(open), given - hidden), span))
}

/// As [`pick`], for `f` as a value where a function type with `wanted`
/// parameters is expected (`None`: none is). The first `hidden` arguments
/// are given already.
fn pick_value(iface: &Interface, f: &str, shown: &str, wanted: Option<usize>, hidden: usize, outside: bool, span: Span) -> Result<Option<String>> {
    let Some(sig) = iface.get(f).filter(|s| !s.arities.is_empty()) else { return Ok(None) };
    if sig.arities.len() == 1 {
        return Ok(Some(sig.arities[0].0.clone()));
    }
    let Some(wanted) = wanted else {
        let ranges = sig.arities.iter().map(|(_, r)| (r.0.saturating_sub(hidden), r.1.saturating_sub(hidden)));
        let example: Vec<&str> = ["a", "b", "c", "d"].into_iter().take(ranges.clone().map(|r| r.1).find(|n| *n > 0).unwrap_or(0)).collect();
        let call = if hidden > 0 { format!("value.{f}") } else { shown.to_string() };
        return Err(CompileError::new(
            format!(
                "there are several `{shown}`, with {} parameters: use it where the function type is known, or write a lambda, as in `({}) -> {call}({})`",
                crate::arity::numbers(ranges),
                example.join(", "),
                example.join(", ")
            ),
            span,
        ));
    };
    pick(iface, f, shown, wanted + hidden, hidden, outside, span)
}

/// Adds a function to an interface. When it is not the only one of its name,
/// each has an entry under its own name and the plain name's entry lists
/// them (see [`Sig::arities`]); a later one replaces those that take the same
/// numbers of arguments.
pub fn add_function(out: &mut Interface, name: &str, sig: Sig) {
    use crate::arity::{is_named, named, overlap, plain};
    let mine = sig.takes();
    let plain = plain(name).to_string();
    let mut all: Vec<(String, (usize, usize))> = match out.get(&plain) {
        Some(old) if old.arities.is_empty() => {
            let r = old.takes();
            let own = named(&plain, r.1);
            if overlap(r, mine).is_none() {
                out.insert(own.clone(), old.clone());
            }
            vec![(own, r)]
        }
        Some(old) => old.arities.clone(),
        None => Vec::new(),
    };
    all.retain(|(_, r)| overlap(*r, mine).is_none());
    if all.is_empty() && !is_named(name) {
        out.insert(plain, sig);
        return;
    }
    let own = named(&plain, mine.1);
    out.insert(own.clone(), sig);
    all.push((own, mine));
    all.sort_by_key(|(_, r)| *r);
    let mut whole = out[&all[0].0].clone();
    whole.exported = all.iter().any(|(n, _)| out[n].exported);
    whole.arities = all;
    out.insert(plain, whole);
}

/// The functions of an interface by the names a program calls them by.
pub fn function_names(iface: &Interface) -> impl Iterator<Item = (&String, &Sig)> {
    iface.iter().filter(|(n, _)| !n.starts_with(' ') && !crate::arity::is_named(n))
}

pub fn interface(module: &Module) -> Interface {
    // An interface's functions: those with a default body and the others.
    let own: Vec<&Function> = if module.interface.is_some() { module.functions.iter().chain(&module.natives).collect() } else { module.functions.iter().collect() };
    let mut out = Interface::new();
    for f in own {
        let shown = &f.params[..f.params.len() - f.hidden_count()];
        let sig = Sig {
            type_params: f.type_params.clone(),
            header_params: if module.fields.is_some() { f.type_params.iter().filter(|p| module.type_params.contains(p)).cloned().collect() } else { Vec::new() },
            params: shown.iter().map(|p| p.ty.clone()).collect(),
            ret: seen_return(module, f),
            // A portable lib function can be called from a pure function.
            pure: f.pure || f.portable,
            exported: f.visibility == Visibility::Export,
            external: None,
            lib: false,
            receives: f.receives.clone(),
            inline: f.inline,
            fields: None,
            handler: f.handler.clone(),
            // Each typed clause names its parameters its own way.
            names: if f.clauses == Clauses::Typed { Vec::new() } else { shown.iter().map(|p| p.shown().to_string()).collect() },
            defaults: defaults_of(shown),
            overloads: if f.clauses == Clauses::Typed {
                (1..)
                    .map_while(|i| module.functions.iter().find(|g| g.name == crate::arity::typed_clause(&f.name, f.params.len(), i)))
                    .map(|g| (g.params.iter().map(|p| p.ty.clone()).collect(), seen_return(module, g)))
                    .collect()
            } else {
                Vec::new()
            },
            iface: None,
            bounds: f.bounds.clone(),
            annotation: marked(module, &f.name, "annotation").and_then(|a| a.type_args.first().cloned()),
            operators: operators_of(module, &f.name),
            quiet: marked(module, &f.name, crate::allow::IN_CALLERS).is_some(),
            deprecated: marked(module, &f.name, "deprecated").map(|a| match a.args.first().map(|x| &x.kind) {
                Some(ExprKind::Str(text)) => text.clone(),
                _ => String::new(),
            }),
            unique: marked(module, &f.name, "annotation").is_some_and(|a| is_unique(a) == Some(true)),
            json_keys: Vec::new(),
            json_rules: Vec::new(),
            arities: Vec::new(),
        };
        add_function(&mut out, &f.name, sig);
    }
    if let (Some(fields), Some(ty)) = (&module.fields, module.struct_type()) {
        let sig = Sig {
            type_params: module.type_params.clone(),
            header_params: Vec::new(),
            params: fields.iter().map(|f| f.ty.clone()).collect(),
            ret: ty,
            pure: false,
            // A struct declared inside a module is private to it.
            exported: module.private_to.is_none(),
            external: None,
            lib: false,
            receives: None,
            inline: false,
            fields: Some(fields.clone()),
            handler: None,
            names: Vec::new(),
            defaults: Vec::new(),
            overloads: Vec::new(),
            iface: (!module.implements.is_empty()).then(|| IfaceSig { implements: module.implements.clone(), ..Default::default() }),
            bounds: Vec::new(),
            annotation: None,
            deprecated: None,
            quiet: false,
            operators: Vec::new(),
            unique: false,
            json_keys: json_keys(module),
            json_rules: json_rules(module),
            arities: Vec::new(),
        };
        if module.server {
            out.insert(SERVER.to_string(), sig.clone());
            // `Cache.start(...)` takes the fields as a construction does; the
            // type checker builds the state and passes it.
            let state = sig.ret.clone();
            let starter = Sig { params: vec![state.clone()], ret: Type::Server(Box::new(state)), fields: None, type_params: Vec::new(), ..sig.clone() };
            out.insert("start".to_string(), starter.clone());
            out.insert("start_detached".to_string(), starter);
        }
        if module.extern_server {
            out.insert(EXTERN_SERVER.to_string(), sig.clone());
            // `Database.start(url: ...)`, as for a server; its own `start`
            // function is the compiler's to call.
            let state = sig.ret.clone();
            out.insert("start".to_string(), Sig { params: vec![state.clone()], ret: Type::Server(Box::new(state)), fields: None, type_params: Vec::new(), ..sig.clone() });
        }
        out.insert(STRUCT.to_string(), sig);
    }
    if let (Some(decl), Some(ty)) = (&module.interface, module.interface_type()) {
        let sig = Sig {
            type_params: module.type_params.clone(),
            header_params: Vec::new(),
            params: Vec::new(),
            ret: ty,
            pure: false,
            exported: true,
            external: None,
            lib: false,
            receives: None,
            inline: false,
            fields: None,
            handler: None,
            names: Vec::new(),
            defaults: Vec::new(),
            overloads: Vec::new(),
            iface: Some(IfaceSig {
                target: decl.target.clone(),
                // (Once checked, the compiler keeps the defaults in `natives` too.)
                required: module.natives.iter().filter(|f| f.body.is_empty()).map(|f| f.name.clone()).collect(),
                defaults: module.functions.iter().chain(&module.natives).filter(|f| !f.body.is_empty()).cloned().collect(),
                implements: module.implements.clone(),
                server: decl.server,
            }),
            bounds: Vec::new(),
            annotation: None,
            deprecated: None,
            quiet: false,
            operators: Vec::new(),
                unique: false,
                json_keys: Vec::new(),
                json_rules: Vec::new(),
                arities: Vec::new(),
        };
        out.insert(INTERFACE.to_string(), sig);
    }
    if let Some(sup) = &module.supervisor {
        // Its children in order: a server as `server<S>` under its name, a
        // supervisor as `Struct(Sup)` under its `as` name, or `""` unnamed.
        let children: Vec<StructField> = sup
            .children
            .iter()
            .filter_map(|c| match &c.supervisor {
                Some(s) => Some(StructField {
                    name: if c.named { c.name.clone() } else { String::new() },
                    ty: Type::Struct(s.clone(), Vec::new()),
                    default: None,
                    span: c.span,
                }),
                None if c.topic.is_some() => Some(StructField { name: c.name.clone(), ty: c.topic.clone().unwrap(), default: None, span: c.span }),
                None => {
                    let f = module.functions.iter().find(|f| f.name == format!("child@{}", c.name))?;
                    let server = Type::Server(Box::new(f.ret.clone()));
                    // `Cart(user_id: _)`: a server per key, `fn(key types) -> server<Cart>`.
                    let ty = if c.keys.is_empty() { server } else { Type::Fn(f.params[1..].iter().map(|p| p.ty.clone()).collect(), Box::new(server)) };
                    Some(StructField { name: c.name.clone(), ty, default: None, span: c.span })
                }
            })
            .collect();
        let base = Sig {
            type_params: Vec::new(),
            header_params: Vec::new(),
            params: Vec::new(),
            ret: Type::Void,
            pure: false,
            exported: true,
            external: None,
            lib: false,
            receives: None,
            inline: false,
            fields: None,
            handler: None,
            names: Vec::new(),
            defaults: Vec::new(),
            overloads: Vec::new(),
            iface: None,
            bounds: Vec::new(),
            annotation: None,
            deprecated: None,
            quiet: false,
            operators: Vec::new(),
                unique: false,
                json_keys: Vec::new(),
                json_rules: Vec::new(),
                arities: Vec::new(),
        };
        out.insert("start".to_string(), base.clone());
        out.insert(SUPERVISOR.to_string(), Sig { fields: Some(children), ..base });
    }
    out
}

/// The defaults of a function's parameters, or nothing when none has one.
fn defaults_of(params: &[Param]) -> Vec<Option<Expr>> {
    if params.iter().any(|p| p.default.is_some()) {
        params.iter().map(|p| p.default.clone()).collect()
    } else {
        Vec::new()
    }
}

/// What a parsed file offers other files as a Potion module (nothing for a
/// file of only extern declarations: shared externs come from
/// [`crate::externs::ExternIndex`]).
pub fn interfaces_of(module: &Module) -> Vec<(String, Interface)> {
    if module.is_extern_only() {
        Vec::new()
    } else {
        vec![(module.name.clone(), interface(module))]
    }
}

/// The `STRUCT` entry of an extern struct: its listed fields, and its
/// `__struct__` atom as the `external` module (see [`extern_tag`]).
pub fn extern_struct_sig(s: &ExternStruct) -> Sig {
    Sig {
        type_params: Vec::new(),
        header_params: Vec::new(),
        params: s.fields.iter().map(|f| f.ty.clone()).collect(),
        ret: Type::Struct(s.name.clone(), Vec::new()),
        pure: false,
        exported: true,
        external: Some(External { module: s.tag.clone(), function: String::new(), unchecked: false, quiet: false, rust: None }),
        lib: false,
        receives: None,
        inline: false,
        fields: Some(s.fields.clone()),
        handler: None,
        names: Vec::new(),
        defaults: Vec::new(),
        overloads: Vec::new(),
        iface: None,
        bounds: Vec::new(),
        annotation: None,
        deprecated: None,
        quiet: false,
        operators: Vec::new(),
                unique: false,
                json_keys: Vec::new(),
                json_rules: Vec::new(),
                arities: Vec::new(),
    }
}

/// The `__struct__` atom of an extern struct's `STRUCT` entry, `None` for
/// a Potion struct.
fn extern_tag(sig: &Sig) -> Option<&str> {
    sig.fields.as_ref().and(sig.external.as_ref()).map(|e| e.module.as_str())
}

/// Adds the extern structs of `module`'s file to `ifaces`: their values
/// may reach other declarations, through its functions.
pub fn add_extern_structs(ifaces: &mut Interfaces, module: &Module) {
    for s in module.externs.iter().filter_map(|e| e.structure.as_ref()) {
        ifaces.at(&s.name).insert(STRUCT.to_string(), extern_struct_sig(s));
    }
}

/// The extern structs `module` knows (its file's own and those given to
/// it, then those of `others`), by name: their `__struct__` atoms and
/// listed fields.
fn known_extern_structs(module: &Module, others: &Interfaces) -> HashMap<String, (String, Vec<StructField>)> {
    let mut out: HashMap<String, (String, Vec<StructField>)> = HashMap::new();
    for (name, sig) in others.specials().filter_map(|(n, i)| i.get(STRUCT).map(|s| (n, s))) {
        if let Some(tag) = extern_tag(sig) {
            out.insert(name.clone(), (tag.to_string(), sig.fields.clone().unwrap_or_default()));
        }
    }
    for s in module.known_extern_structs() {
        out.insert(s.name.clone(), (s.tag.clone(), s.fields.clone()));
    }
    out
}

/// Whether an interface is a shared `extern module` (not a Potion module).
fn is_extern_interface(iface: &Interface) -> bool {
    iface.values().any(|s| s.external.is_some())
}

/// Whether an interface is a lib module's.
fn is_lib_interface(iface: &Interface) -> bool {
    !iface.is_empty() && iface.values().all(|s| s.lib)
}

/// Signatures of the functions an `extern module` declares, as other files see
/// them (only `export` functions are exported).
pub fn extern_interface(ext: &ExternModule) -> Interface {
    let mut out = Interface::new();
    for f in &ext.functions {
        let sig = Sig {
            type_params: f.type_params.clone(),
            header_params: Vec::new(),
            params: f.params.iter().map(|p| p.ty.clone()).collect(),
            ret: f.ret.clone(),
            pure: ext.rust,
            exported: f.export,
            external: Some(External::new(&ext.beam_name(), &f.target, f.unchecked, f.quiet, RustDecl {
                path: None,
                span: f.span,
                params: f.params.iter().map(|p| p.ty.clone()).collect(),
                ret: f.ret.clone(),
                body: f.body.is_some().then(|| extern_body_name(&ext.name, &f.name, f.params.len())),
                package: 0,
            })),
            lib: false,
            receives: None,
            inline: false,
            fields: None,
            handler: None,
            names: f.params.iter().map(|p| p.shown().to_string()).collect(),
            defaults: Vec::new(),
            overloads: Vec::new(),
            iface: None,
            bounds: Vec::new(),
            annotation: None,
            deprecated: None,
            quiet: false,
            operators: Vec::new(),
            unique: false,
            json_keys: Vec::new(),
            json_rules: Vec::new(),
            arities: Vec::new(),
        };
        add_function(&mut out, &f.name, sig);
    }
    out
}

/// Checks the `extern module` declarations of a module and adds them to `others`.
fn add_externs(module: &Module, others: &Interfaces) -> Result<Interfaces> {
    let mut all = others.clone();
    // A lib module of a block's name is hidden in this file: calls mean the
    // block's functions. Its struct stays, for the values the lib's other
    // functions give (`DateTime.now().date()` beside `extern elixir module
    // Date`).
    for ext in &module.externs {
        if others.get(&ext.name).is_some_and(is_lib_interface) {
            if let Some(i) = all.get_mut(&ext.name) {
                i.retain(|key, _| key.starts_with(' '));
            }
        }
    }
    for ext in &module.externs {
        if ext.name == module.name {
            return Err(CompileError::new(
                format!("extern module `{}` has the same name as this module", ext.name),
                ext.span,
            ));
        }
        // A local block adds to a shared extern of the same name (its own
        // declarations win in this file); a Potion module cannot be extended.
        if others.get(&ext.name).is_some_and(|i| !is_extern_interface(i) && !is_lib_interface(i)) {
            return Err(CompileError::new(
                format!("extern module `{}` has the same name as a Potion module", ext.name),
                ext.span,
            ));
        }
        // Parts of a `partial` declaration may each declare it (in their own file).
        if module.externs.iter().filter(|e| e.name == ext.name && e.span.file == ext.span.file).count() > 1 {
            return Err(CompileError::new(format!("extern module `{}` is declared twice", ext.name), ext.span));
        }
        let mut seen = std::collections::HashSet::new();
        for f in &ext.functions {
            if !seen.insert((f.name.as_str(), f.params.len())) {
                return Err(CompileError::new(format!("function `{}` with {} is declared twice", f.name, crate::arity::arguments(f.params.len())), f.span));
            }
            for p in &f.params {
                if p.ty == Type::Void {
                    return Err(CompileError::new(format!("parameter `{}` cannot have type `void`", p.name), p.span));
                }
            }
            generic_signature(&f.type_params, &f.params, &f.ret, &f.name, f.span)?;
            // How a stream or a task works at run time is the lib's own
            // business yet (a hidden module, `module "Potion.task@"`, is lib's).
            let lib = module.is_hidden() || crate::builtin::FILES.iter().any(|(file, _)| file.strip_suffix(".potion") == Some(module.name.as_str()));
            if let Some(held) = f.params.iter().map(|p| &p.ty).chain(std::iter::once(&f.ret)).find_map(crate::parser::held_lib_type).filter(|_| !lib) {
                let a = if held == "Iterable" { "an" } else { "a" };
                return Err(CompileError::new(format!("cannot use {a} `{held}` in an `extern` declaration yet (`{}`)", f.name), f.span));
            }
        }
        // In its own file every declared function is callable.
        let mut local = extern_interface(ext);
        local.values_mut().for_each(|s| s.exported = true);
        let shared = all.at(&ext.name);
        for (name, sig) in local {
            if sig.arities.is_empty() {
                add_function(shared, &name, sig);
            }
        }
    }
    // The extern structs it can name, with their fields as it sees them.
    for st in module.visible_extern_structs() {
        all.at(&st.name).insert(STRUCT.to_string(), extern_struct_sig(st));
    }
    Ok(all)
}

/// `call`, `cast` or `receive`, for messages.
fn handler_word(h: &Handler) -> &'static str {
    match h {
        Handler::Call { .. } => "`call`",
        Handler::Cast => "`cast`",
        Handler::Receive => "`receive`",
    }
}

/// The rules for a server's functions. Gives the type `self()` has in the
/// server: its `receive`'s message type (`void` without one).
/// `Result<pid<T>, E>`, what an extern server's `start` gives.
fn start_result(t: &Type) -> bool {
    let tagged = |m: &Type, tag: &str| matches!(m, Type::Tuple(ts) if ts.len() == 2 && ts[0] == Type::AtomLit(tag.into()));
    match t {
        Type::Union(ms) => {
            ms.len() == 2
                && ms.iter().any(|m| tagged(m, "ok") && matches!(m, Type::Tuple(ts) if ts[1].is_kind("pid")))
                && ms.iter().any(|m| tagged(m, "error"))
        }
        _ => false,
    }
}

/// An extern server: its `start`, and functions that take first the name
/// its process is registered under.
fn check_extern_server(module: &Module) -> Result<()> {
    if !module.extern_server {
        return Ok(());
    }
    let state = module.struct_type().unwrap();
    let short = module.short_name();
    let form = format!("`function start(state: {short}, name: atom): Result<pid<void>, string>`");
    let Some(start) = module.functions.iter().find(|f| f.name == "start") else {
        return Err(CompileError::new(
            format!("an extern server has a `start` function, which starts the library's process linked to the caller and gives its pid: {form}"),
            module.span,
        ));
    };
    if start.visibility == Visibility::Export {
        return Err(CompileError::new(format!("`start` is not exported: the compiler calls it, for `{short}.start(...)` and for supervisors"), start.span));
    }
    let takes = match start.params.as_slice() {
        [s] => s.ty == state,
        [s, n] => s.ty == state && n.ty == Type::Atom,
        _ => false,
    };
    if !takes || !start.type_params.is_empty() || start.pure || start.receives.is_some() || !start_result(&start.ret) {
        return Err(CompileError::new(
            format!(
                "`start` takes the arguments (and the name to register the process under, for a library that takes one) and gives the library's process, linked to the caller: {form}"
            ),
            start.span,
        ));
    }
    for f in &module.functions {
        if f.name == "init" || f.name == "terminate" {
            return Err(CompileError::new(
                format!("an extern server's process is the library's: no `{}` of its own runs (do the work in `start`)", f.name),
                f.span,
            ));
        }
        if f.visibility == Visibility::Export && f.name != "start" && !f.params.first().is_some_and(|p| p.ty == Type::Atom || p.ty == Type::unknown()) {
            return Err(CompileError::new(
                format!(
                    "an extern server's exported function takes first the name its process is registered under, as in `export function {}(db: atom, ...)`: `App.Db.{}(...)` and `db.{}(...)` give it",
                    f.name, f.name, f.name
                ),
                f.span,
            ));
        }
        // A database's server gives these calls itself.
        if f.visibility == Visibility::Export && DB_CALLS.contains(&crate::arity::plain(&f.name)) && crate::arity::plain(&f.name) != "transaction" && implements_database(module) {
            return Err(CompileError::new(
                format!("`{short}` implements `SqlDatabase`, which gives it `{}` (`App.Db.{}(...)`): give this function another name", f.name, f.name),
                f.span,
            ));
        }
    }
    Ok(())
}

/// The calls `SqlDatabase` gives the extern servers that implement it.
const DB_CALLS: [&str; 4] = ["all", "one", "run", "transaction"];

/// The module the database calls' run time is (`module "Potion.db@"` in
/// lib/Sql.potion).
pub(crate) const DB_MODULE: &str = "Potion.db@";

/// Whether a module implements the lib's `SqlDatabase`.
fn implements_database(module: &Module) -> bool {
    module.implements.iter().any(|(t, _)| matches!(t, Type::Interface(n, _) if n == crate::ast::SQL_DATABASE))
}

/// The `Caller<T>` of the `call` `f` (with typed clauses, of each of `defs`):
/// the others of its name are told apart without it, and what `f` returns is
/// what the caller waits for.
fn check_caller(f: &Function, defs: &[&Function], module: &Module, state: &Type) -> Result<()> {
    if let Some(g) = defs.iter().find(|g| g.params.get(1).and_then(|p| crate::ast::waits_for(&p.ty)) != f.caller()) {
        return Err(CompileError::new(format!("the definitions of `{}` all take the same `Caller<T>` after the state, or none does", f.name), g.span));
    }
    if let Some(p) = f.params.iter().skip(2).find(|p| crate::ast::waits_for(&p.ty).is_some()) {
        return Err(CompileError::new(format!("the `{}` of a `call` comes right after the state: those who call `{}` do not give it", p.ty, crate::arity::plain(&f.name)), p.span));
    }
    let Some(waits) = f.caller() else { return Ok(()) };
    if let Some(p) = f.params.get(1).filter(|p| p.default.is_some()) {
        return Err(CompileError::new("the server gives the `Caller<T>` after the state: it has no default", p.span));
    }
    let (reply, _) = f.call_reply(&module.name);
    if reply != *waits {
        return Err(CompileError::new(
            format!("the caller of `{}` waits for `{waits}`: return a `{waits}` or `({waits}, {state})`, or answer with `reply` and return the new `{state}` or nothing; here it is `{}`", crate::arity::plain(&f.name), f.ret),
            f.span,
        ));
    }
    let same = |g: &&Function| g.span != f.span && g.handler.is_some() && !g.name.contains("@handler") && crate::arity::plain(&g.name) == crate::arity::plain(&f.name);
    if module.functions.iter().filter(same).any(|g| crate::arity::overlap(crate::arity::given(f), crate::arity::given(g)).is_some()) {
        return Err(CompileError::new(format!("`{}` is defined twice for those who call it: they do not give the `Caller<{waits}>`", crate::arity::plain(&f.name)), f.span));
    }
    Ok(())
}

fn check_server(module: &Module) -> Result<Option<Type>> {
    if !module.server && module.supervisor.is_none() {
        return Ok(None);
    }
    for f in &module.functions {
        if SERVER_NAMES.contains(&crate::arity::plain(&f.name)) {
            return Err(CompileError::new(format!("`{}` is a name the compiler gives to a {}'s own functions", f.name, module.kind()), f.span));
        }
    }
    if !module.server {
        return Ok(None);
    }
    let state = module.struct_type().unwrap();
    let mut message = Type::Void;
    for f in &module.functions {
        // A test runs in a process of its own.
        if f.receives.is_some() && !module.tests.blocks.iter().any(|t| t.function == f.name) {
            return Err(CompileError::new(
                "a server takes messages with `receive(state: S, message: T): S`, not `receives`",
                f.span,
            ));
        }
        if f.handler.is_some() && (f.name == "init" || f.name == "terminate") {
            return Err(CompileError::new(format!("`{}` is a function the server runs itself: name the `call` or `cast` otherwise", f.name), f.span));
        }
        let takes_state = f.params.first().is_some_and(|p| p.ty == state);
        // Typed clauses: the definition that does not fit has the error.
        let defs: Vec<&Function> = match f.clauses {
            Clauses::Typed => (1..).map_while(|i| module.functions.iter().find(|g| g.name == crate::arity::typed_clause(&f.name, f.params.len(), i))).collect(),
            _ => Vec::new(),
        };
        let wrong = match &f.handler {
            Some(Handler::Cast | Handler::Receive) if takes_state => defs.iter().find(|g| g.ret != state).map(|g| g.span),
            _ => None,
        };
        let shape = |what: &str| Err(CompileError::new(what.replace("S", &state.to_string()), wrong.unwrap_or(f.span)));
        match &f.handler {
            None if f.name == "init" => {
                if f.params.len() != 1 || !takes_state || f.ret != state || f.visibility == Visibility::Export {
                    return shape("`init` takes the first state and gives the state the server starts with: `function init(state: S): S` (not exported)");
                }
            }
            None if f.name == "terminate" => {
                let reason_ok = f.params.get(1).is_some_and(|p| {
                    let mut got: Vec<String> = p.ty.members().iter().map(|m| m.to_string()).collect();
                    got.sort();
                    got == ["#normal", "#noproc", "#shutdown", "(#crash, string)"].iter().map(|s| s.to_string()).collect::<std::collections::BTreeSet<_>>().into_iter().collect::<Vec<_>>()
                });
                if f.params.len() != 2 || !takes_state || !reason_ok || f.ret != Type::Void || f.visibility == Visibility::Export {
                    return shape("`terminate` runs when the server ends, with its last state and why: `function terminate(state: S, reason: ExitReason)` (not exported, no return value)");
                }
            }
            None => {}
            Some(Handler::Call { timeout }) => {
                if !takes_state {
                    return shape("a `call` takes the state first: `call get(state: S, ...): Reply`");
                }
                // Several definitions told apart by type: `call_reply` of the
                // whole is the one of each.
                let gives = f.call_reply(&module.name).1;
                if let Some(g) = defs.iter().find(|g| crate::ast::call_reply(&g.ret, f.caller(), &module.name).1 != gives) {
                    return Err(CompileError::new(
                        format!("either every definition of `{}` returns the new state too (`(Reply, {state})`), or none does", f.name),
                        g.span,
                    ));
                }
                check_caller(f, &defs, module, &state)?;
                if f.call_reply(&module.name).0 == Type::Void {
                    return Err(CompileError::new(
                        format!(
                            "the caller of `{0}` waits for an answer, and it gives none: return one, or take a `Caller<T>` after the state and answer with `reply`. A `cast` is for what nobody waits for: `cast {0}({1}: {state}, ...): {state}`",
                            crate::arity::plain(&f.name),
                            f.params[0].name
                        ),
                        f.span,
                    ));
                }
                if *timeout <= 0 {
                    return shape("a `timeout` is a number of milliseconds above 0");
                }
            }
            Some(Handler::Cast) => {
                if !takes_state || f.ret != state || wrong.is_some() {
                    return shape("a `cast` takes the state first and gives the new state: `cast put(state: S, ...): S`");
                }
            }
            Some(Handler::Receive) => {
                if f.params.len() != 2 || !takes_state || f.ret != state || wrong.is_some() {
                    return shape("`receive` takes the state and a message and gives the new state: `receive(state: S, message: T): S`");
                }
                message = f.params[1].ty.clone();
                if message == Type::Void {
                    return shape("a server cannot take `void` messages");
                }
            }
        }
    }
    Ok(Some(message))
}

/// Checks a module on its own: calls to other modules are errors.
pub fn check(module: &mut Module) -> Result<()> {
    check_with(module, &Interfaces::new())
}

thread_local! {
    /// The message type of each server's `receive` (servers without one are
    /// left out), for `T.receive` in the conversions of [`converted`].
    static RECEIVES: std::cell::RefCell<HashMap<String, Type>> = std::cell::RefCell::new(HashMap::new());
    /// The extern servers the module being checked can see.
    static EXTERN_SERVERS: std::cell::RefCell<HashSet<String>> = std::cell::RefCell::new(HashSet::new());
    /// The functions of other modules the module being checked uses (`use
    /// Json.decode;`): (file, name in the file, module, function), and
    /// whether each was used.
    static FN_USES: std::cell::RefCell<Vec<(u32, String, String, String, bool)>> = const { std::cell::RefCell::new(Vec::new()) };
    /// The calls whose result may stay unused, in the module being checked.
    static QUIET_CALLS: std::cell::RefCell<Vec<Span>> = const { std::cell::RefCell::new(Vec::new()) };
    /// Warnings found while checking the module's expressions: calls of
    /// `@deprecated` functions, arms that can never run.
    static FOUND: std::cell::RefCell<Vec<Warning>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// The function `name`, written in file `file`, stands for through a `use`
/// line: (module, function). Marks the line used.
fn used_function(file: u32, name: &str) -> Option<(String, String)> {
    FN_USES.with(|u| {
        let mut u = u.borrow_mut();
        let found = u.iter_mut().find(|(f, alias, ..)| *f == file && alias == name)?;
        found.4 = true;
        Some((found.2.clone(), found.3.clone()))
    })
}

/// The error of calling a value of a function type with `...`.
fn rest_call(name: &str, t: &Type, span: Span) -> CompileError {
    CompileError::new(format!("`{name}` is a `{t}`: a function type with `...` does not say what to pass, so it cannot be called from Potion (it can be stored, passed on, and given to Erlang or Elixir)"), span)
}

/// Whether `name` in file `file` is a used function (`use Json.decode;`).
fn is_used_function(file: u32, name: &str) -> bool {
    FN_USES.with(|u| u.borrow().iter().any(|(f, alias, ..)| *f == file && alias == name))
}

/// Checks the `use` lines of functions: each names an exported function of
/// a Potion module.
fn check_function_uses(module: &Module, others: &Interfaces) -> Result<()> {
    for u in &module.uses {
        let Some((function, _)) = &u.function else { continue };
        // (`resolve` found the module: one that is no Potion module is an
        // extern module.)
        if u.path == module.name {
            return Err(CompileError::new(format!("`use {}.{function};`: `{}` is this file's own module: call `{function}` as it is", u.path, u.path), u.span));
        }
        let Some(iface) = others.get(u.path.as_str()) else {
            return Err(CompileError::new(format!("`use {}.{function};`: `use` takes functions of Potion modules, not yet of extern modules: call it as `{}.{function}(...)`", u.path, u.path), u.span));
        };
        let Some(sig) = iface.get(function.as_str()).filter(|s| s.handler.is_none() && !function.contains('@')) else {
            return Err(no_function(&u.path, function, iface, u.span));
        };
        if !sig.exported {
            return Err(CompileError::new(format!("`use {}.{function};`: `{function}` is not exported by module `{}` (mark it `export`)", u.path, u.path), u.span));
        }
    }
    Ok(())
}

/// The error for `App.Db.query(...)`.
fn raw_query(span: Span) -> CompileError {
    CompileError::new("`query` is what the database's package gives the calls that run queries: run a `sql\"...\"` with `all<T>`, `one<T>` or `run`", span)
}

/// Whether `name` is an extern server (see [`EXTERN_SERVERS`]).
fn is_extern_server(name: &str) -> bool {
    EXTERN_SERVERS.with(|e| e.borrow().contains(name))
}

/// The error for `send`, `monitor`, `link` or `unlink` on an extern
/// server's process.
fn extern_process(what: &str, server: &str, span: Span) -> CompileError {
    let short = server.rsplit('.').next().unwrap_or(server);
    CompileError::new(
        format!("`{what}` cannot take a `server<{short}>`: an extern server's process is the library's, used only through `{short}`'s functions"),
        span,
    )
}

/// `server<Database>` of an extern server: the name of a library's process,
/// which takes no messages from Potion code.
fn extern_server_of(t: &Type) -> Option<&str> {
    match t {
        Type::Server(s) => match &**s {
            Type::Struct(n, _) if is_extern_server(n) => Some(n),
            _ => None,
        },
        _ => None,
    }
}

/// The message type of server `name`'s `receive`: `void` without one.
fn receive_of(name: &str, args: &[Type]) -> Type {
    let t = RECEIVES.with(|r| r.borrow().get(name).cloned()).unwrap_or(Type::Void);
    if args.is_empty() {
        return t;
    }
    let params = SEEN.with(|s| s.borrow().get(name).map(|(ps, _)| ps.clone())).unwrap_or_default();
    t.subst(&|v| params.iter().position(|p| p == v).and_then(|i| args.get(i).cloned())).unwrap_or(t)
}

/// What a value of type `t` converts to, as lib/Core.potion declares it
/// (`native type server<T>: pid<T.receive>;`), or `None`.
fn converted(t: &Type) -> Option<Type> {
    if extern_server_of(t).is_some() {
        return None;
    }
    let (name, args) = match t {
        Type::Server(s) => ("server", vec![(**s).clone()]),
        _ => return None,
    };
    let core = crate::builtin::modules().iter().find(|m| m.name == "Core")?;
    let decl = core.types.iter().find(|d| d.native && d.name == name)?;
    let to = decl.converts_to.as_ref()?;
    let param = |n: &str| decl.params.iter().position(|p| p == n).map(|i| args[i].clone());
    to.resolve(&|n, mut args| {
        if n == "pid" && args.len() == 1 {
            return Ok(Type::pid(args.remove(0)));
        }
        if let Some(p) = n.strip_suffix(".receive") {
            return match param(p) {
                Some(Type::Struct(s, xs)) => Ok(receive_of(&s, &xs)),
                _ => Err(format!("`{n}`: `{p}` is not a server")),
            };
        }
        param(n).ok_or_else(|| format!("unknown type `{n}`"))
    })
    .ok()
}

/// The elements of a list, a map or a stream as an `Iterable`, as
/// lib/Core.potion declares them (`native type map<K, V>: Iterable<(K, V)>;`):
/// `(K, V)` for a map, `void` for an empty list or map. `None` for any
/// other type.
fn native_iterable(t: &Type) -> Option<Type> {
    let (name, args) = match t {
        Type::List(e) => ("list", vec![(**e).clone()]),
        Type::Map(k, _) if **k == Type::Void => return Some(Type::Void),
        Type::Map(k, v) => ("map", vec![(**k).clone(), (**v).clone()]),
        Type::Native(n, a) if n == "stream" => ("stream", a.clone()),
        _ => return None,
    };
    let core = crate::builtin::modules().iter().find(|m| m.name == "Core")?;
    let decl = core.types.iter().find(|d| d.native && d.name == name)?;
    let Some(Type::Named(i, items)) = &decl.converts_to else { return None };
    if crate::builtin::in_core(i).as_deref() != Some(ITERABLE) || items.len() != 1 || args.len() != decl.params.len() {
        return None;
    }
    items[0].resolve(&|n, _| decl.params.iter().position(|p| p == n).map(|k| args[k].clone()).ok_or_else(|| format!("unknown type `{n}`"))).ok()
}

/// What a `for` over a value of type `t` goes over when `t` is an
/// `Iterable` but not a list, a map or a stream: the element type, and the
/// BEAM module whose `iterate` gives the stream. That is the struct's own
/// module for a struct that implements `Iterable`, and the interface
/// runtime, which finds it from the value, for an `Iterable` value and a
/// `T: Iterable<...>`.
fn iterable_of(t: &Type) -> Option<(Type, String)> {
    let item = |ts: &[Type]| match ts {
        [Type::Interface(i, args)] | [Type::Interface(i, args), ..] if i == ITERABLE && args.len() == 1 => Some(args[0].clone()),
        _ => None,
    };
    match t {
        Type::Struct(s, args) => implemented(s, args, ITERABLE).and_then(|zs| zs.into_iter().next()).map(|z| (z, crate::codegen::beam_module(s))),
        Type::Interface(i, args) => {
            let made = implemented(i, args, ITERABLE).and_then(|zs| zs.into_iter().next());
            item(std::slice::from_ref(t)).or(made).map(|z| (z, crate::codegen::IFACE_MODULE.to_string()))
        }
        Type::Var(v) => {
            let bound = bound_of(v)?;
            bound.interfaces.iter().find_map(|w| item(std::slice::from_ref(w))).map(|z| (z, crate::codegen::IFACE_MODULE.to_string()))
        }
        _ => None,
    }
}

/// A value of type `t` for an example in a message.
fn example_of(t: &Type) -> &'static str {
    match t {
        Type::Int | Type::Int64 => "42",
        Type::Float => "1.5",
        Type::String => "\"ada\"",
        Type::Bool => "true",
        Type::Atom | Type::AtomLit(_) => "#a",
        _ => "...",
    }
}

fn resolve_upper(name: &str) -> bool {
    crate::resolve::upper(name)
}

/// The paths a supervisor child brings into its parent, with the server
/// type at each (`Type::Void` for a named supervisor's own path): a server
/// gives its name; a supervisor gives its children's paths, under its `as`
/// name if it has one. `lookup` gives a supervisor's children; `stack` the
/// supervisors around it (to find one that contains itself).
fn entry_paths(entry: &StructField, lookup: &dyn Fn(&str) -> Option<Vec<StructField>>, stack: &mut Vec<String>) -> std::result::Result<Vec<(String, Type)>, String> {
    let Type::Struct(sup, _) = &entry.ty else {
        return Ok(vec![(entry.name.clone(), entry.ty.clone())]);
    };
    if let Some(pos) = stack.iter().position(|s| s == sup) {
        let mut chain = stack[pos..].to_vec();
        chain.push(sup.clone());
        return Err(format!("supervisor `{sup}` contains itself: {}", chain.join(" → ")));
    }
    let Some(children) = lookup(sup) else {
        return Err(format!("`{sup}` is not a supervisor (a child is a server, `Cache(...)`, or a supervisor, `Payments()`)"));
    };
    stack.push(sup.clone());
    let mut out = Vec::new();
    if !entry.name.is_empty() {
        out.push((entry.name.clone(), Type::Void));
    }
    for c in &children {
        for (p, t) in entry_paths(c, lookup, stack)? {
            out.push((if entry.name.is_empty() { p } else { format!("{}.{p}", entry.name) }, t));
        }
    }
    stack.pop();
    Ok(out)
}

/// `function add<U>(a: Euro, b: U): Euro`, for messages.
fn shown_signature(name: &str, type_params: &[String], params: &[(String, Type)], ret: &Type) -> String {
    let tps = if type_params.is_empty() { String::new() } else { format!("<{}>", type_params.join(", ")) };
    let ps: Vec<String> = params.iter().map(|(n, t)| format!("{n}: {t}")).collect();
    let ret = if *ret == Type::Void { String::new() } else { format!(": {ret}") };
    format!("function {name}{tps}({}){ret}", ps.join(", "))
}

/// An interface on its own: its functions' signatures (the default bodies
/// are checked in each struct that takes them).
fn check_interface(module: &mut Module, others: &Interfaces) -> Result<()> {
    let decl = module.interface.clone().expect("an interface");
    check_parents(module, others)?;
    let n = module.type_params.len() + 1;
    for f in module.functions.iter().chain(&module.natives) {
        let own = &f.type_params[n..];
        let mut vars = Vec::new();
        for p in &f.params {
            p.ty.vars(&mut vars);
        }
        f.ret.vars(&mut vars);
        if let Some(v) = own.iter().find(|v| !vars.contains(v)) {
            return Err(CompileError::new(format!("type parameter `{v}` of `{}` is not used by its parameters or its result", f.name), f.span));
        }
        for p in &f.params {
            if p.ty == Type::Void {
                return Err(CompileError::new(format!("parameter `{}` cannot have type `void`", p.name), p.span));
            }
        }
        if (f.handler.is_some() && !decl.server) || f.receives.is_some() || f.inline || f.pure {
            return Err(CompileError::new(format!("`{}`: an interface's functions are plain functions", f.name), f.span));
        }
        if let Some(b) = f.bounds.first() {
            return Err(CompileError::new(format!("`{}`: a function of an interface has no constraints yet (`<{}: ...>`)", f.name, b.param), b.span));
        }
    }
    for f in module.functions.iter().chain(&module.natives) {
        crate::fields::check(&f.body, &decl.target)?;
    }
    module.lints.clear();
    Ok(())
}

/// An error in the default body of `iface.name`, copied into the struct
/// `module`: told at the struct's `: Money` (`span`), or at the field it is
/// about.
fn default_body_error(module: &str, fields: &Option<Vec<StructField>>, iface: &str, name: &str, e: &CompileError, span: Span) -> CompileError {
    let me = module.rsplit('.').next().unwrap_or(module);
    match crate::fields::field_at(fields, e.span) {
        Some(f) => CompileError::new(format!("field `{}` of `{me}` does not fit `{iface}.{name}`: {}", f.name, e.message), f.span),
        None => CompileError::new(format!("the default body of `{iface}.{name}` does not fit `{me}`: {}", e.message), span),
    }
}

/// A struct's `: Money, Node`: checks that it writes each function of
/// each interface with the right signature, and copies in the default
/// bodies it does not write. Returns the names of the copies.
fn implement(module: &mut Module, others: &Interfaces) -> Result<Vec<(String, String, Span)>> {
    module.implements = with_parents(&module.implements, others);
    let mut copied = Vec::new();
    let mut receives = 0;
    let mut seen: Vec<String> = Vec::new();
    for (t, span) in &module.implements {
        if let Type::Interface(n, _) = t {
            if seen.contains(n) {
                return Err(CompileError::new(format!("`{}` is listed twice: a struct implements an interface once", n.rsplit('.').next().unwrap_or(n)), *span));
            }
            seen.push(n.clone());
        }
    }
    let me = module.struct_type();
    for (t, span) in module.implements.clone() {
        let span = span;
        let Type::Interface(iname, args) = &t else {
            return Err(CompileError::new(format!("`{t}` is not an interface: after `:` come the interfaces it implements"), span));
        };
        let short = iname.rsplit('.').next().unwrap_or(iname);
        let Some(iface) = others.get(iname.as_str()) else {
            return Err(CompileError::new(format!("unknown interface `{short}`"), span));
        };
        let head = &iface[INTERFACE];
        let info = head.iface.as_ref().expect("an interface entry");
        let kind = if module.server { "server" } else { "struct" };
        let mine = module.name.rsplit('.').next().unwrap_or(&module.name).to_string();
        if module.server && iname == ITERABLE {
            return Err(CompileError::new(
                format!("a server cannot implement `Iterable`: a `for` goes over a value, and `{mine}`'s state is in its process. Give it a `call` that gives what to go over"),
                span,
            ));
        }
        if iname == crate::ast::JSON_TAGGED && head.lib {
            check_json_tag(module, args, span)?;
        }
        if iname == crate::ast::SQL_DATABASE && !module.extern_server {
            return Err(CompileError::new(
                format!("`SqlDatabase` is implemented by an extern server, a package's pool of connections, and `{mine}` is a {kind}"),
                span,
            ));
        }
        if module.server && iname == crate::ast::SQL_VALUE {
            return Err(CompileError::new(
                format!("a server cannot implement `SqlValue`: a column holds a value, and `{mine}`'s state is in its process. Give a struct the state to store"),
                span,
            ));
        }
        if iname == crate::ast::JSON_VALUE {
            if module.server {
                return Err(CompileError::new(
                    format!("a server cannot implement `JsonValue`: JSON holds a value, and `{mine}`'s state is in its process. Give a struct the state to write"),
                    span,
                ));
            }
            if module.implements.iter().any(|(t, _)| matches!(t, Type::Interface(n, _) if n == crate::ast::JSON_TAGGED)) {
                return Err(CompileError::new(
                    format!("`{mine}` cannot be both a `JsonValue`, which gives its whole JSON, and a `Json.Tagged`, an object of its fields: leave one out"),
                    span,
                ));
            }
        }
        if info.server && !module.server {
            return Err(CompileError::new(format!("`{short}` is an interface `for server`: only a server implements it, and `{mine}` is a {kind}"), span));
        }
        // A server implements an ordinary interface with `call`s: each
        // function takes the `T` first, and only there.
        if module.server && !info.server {
            let target = Type::Var(info.target.clone());
            for (n, sig) in iface_functions(iname, others) {
                let mentions = |t: &Type| {
                    let mut vs = Vec::new();
                    t.vars(&mut vs);
                    vs.contains(&info.target)
                };
                if sig.params.first() != Some(&target) || sig.params[1..].iter().any(mentions) || mentions(&sig.ret) {
                    return Err(CompileError::new(
                        format!(
                            "a server implements `{short}` only if each of its functions takes the `{}` first and only there (not in other parameters or the result): `{n}` does not",
                            info.target
                        ),
                        span,
                    ));
                }
            }
        }
        let me = me.clone().expect("a struct");
        let iparams = head.type_params.clone();
        let subst_of = |own: &[String], theirs: &[String]| {
            let me = me.clone();
            let args = args.clone();
            let iparams = iparams.clone();
            let target = info.target.clone();
            let (own, theirs) = (own.to_vec(), theirs.to_vec());
            move |v: &str| -> Option<Type> {
                if v == target {
                    return Some(me.clone());
                }
                if let Some(i) = iparams.iter().position(|p| p == v) {
                    return Some(args[i].clone());
                }
                theirs.iter().position(|p| p == v).map(|i| Type::Var(own.get(i).cloned().unwrap_or_else(|| v.to_string())))
            }
        };
        let mut names: Vec<&String> = info.required.iter().chain(info.defaults.iter().map(|f| &f.name)).collect();
        names.sort();
        for key in names {
            let sig = &iface[key.as_str()];
            let name = crate::arity::plain(key);
            let takes = sig.takes();
            let theirs: Vec<String> = sig.type_params[iparams.len() + 1..].to_vec();
            // Without a return type: the interface's.
            let at = module.functions.iter().position(|f| crate::arity::plain(&f.name) == name && crate::arity::overlap(crate::arity::given(f), takes).is_some());
            if let Some(k) = at.filter(|k| module.functions[*k].infer && !module.server) {
                let own = module.functions[k].type_params[module.functions[k].type_params.len().saturating_sub(theirs.len())..].to_vec();
                let ret = sig.ret.subst(&subst_of(&own, &theirs)).map_err(|m| CompileError::new(m, span))?;
                settle(&mut module.functions[k], ret);
            }
            let written = at.map(|k| &module.functions[k]);
            // A struct's function also names the struct's type parameters
            // (`items<A>(p: Page<A>)`): the interface function's own come last.
            let own: Vec<String> = written
                .map(|f| f.type_params[f.type_params.len().saturating_sub(theirs.len())..].to_vec())
                .unwrap_or_else(|| theirs.clone());
            let f = subst_of(&own, &theirs);
            let want: Vec<Type> = sig.params.iter().map(|p| p.subst(&f)).collect::<std::result::Result<_, _>>().map_err(|m| CompileError::new(m, span))?;
            let want_ret = sig.ret.subst(&f).map_err(|m| CompileError::new(m, span))?;
            let names: Vec<String> = if sig.names.is_empty() { (1..=want.len()).map(|i| format!("arg{i}")).collect() } else { sig.names.clone() };
            let expected = shown_signature(name, &own, &names.iter().cloned().zip(want.iter().cloned()).collect::<Vec<_>>(), &want_ret);
            // A server's: `call get(state: S, key: string): R` (or `(R, S)`),
            // `cast put(state: S, ...): S`.
            if module.server {
                // An ordinary interface's function that gives nothing is a
                // `cast`: a `call` has an answer.
                let handler = sig.handler.clone().unwrap_or(if sig.ret == Type::Void { Handler::Cast } else { Handler::Call { timeout: 5000 } });
                if handler != Handler::Cast && want_ret == Type::Void {
                    return Err(CompileError::new(format!("a server cannot implement `{short}` here: its `{name}` would give `void`, and a server's `call` gives an answer"), span));
                }
                let state = me.clone();
                let shown_params = |ps: &[(String, Type)]| ps.iter().map(|(n, t)| format!("{n}: {t}")).collect::<Vec<_>>().join(", ");
                let mut wanted: Vec<(String, Type)> = vec![("state".into(), state.clone())];
                wanted.extend(names.iter().cloned().zip(want.iter().cloned()).skip(1));
                let expected = match handler {
                    Handler::Cast => format!("export cast {name}({}): {mine}", shown_params(&wanted)),
                    _ => format!("export call {name}({}): {want_ret}", shown_params(&wanted)),
                };
                let Some(w) = written else {
                    return Err(CompileError::new(format!("`{mine}` implements `{short}`, so it writes `{expected}`"), span));
                };
                let mut got: Vec<Type> = w.params.iter().map(|p| p.ty.clone()).collect();
                if w.caller().is_some() {
                    got.remove(1);
                }
                let fits = match (&w.handler, &handler) {
                    (Some(Handler::Call { .. }), Handler::Call { .. }) => w.call_reply(&module.name).0 == want_ret,
                    (Some(Handler::Cast), Handler::Cast) => w.ret == state,
                    _ => false,
                };
                if !fits || got != want {
                    return Err(CompileError::new(format!("`{name}` implements `{short}`, so it is `{expected}`"), w.span));
                }
                if w.visibility != Visibility::Export {
                    return Err(CompileError::new(format!("`{name}` implements `{short}`, so it is exported: mark it `export`"), w.span));
                }
                continue;
            }
            match written {
                Some(w) => {
                    let got: Vec<Type> = w.params.iter().map(|p| p.ty.clone()).collect();
                    if w.handler.is_some() || w.clauses == Clauses::Typed || got != want || w.ret != want_ret || w.type_params.len() < theirs.len() {
                        let shown = shown_signature(name, &w.type_params, &w.params.iter().map(|p| (p.shown().to_string(), p.ty.clone())).collect::<Vec<_>>(), &w.ret);
                        return Err(CompileError::new(
                            format!("`{name}` implements `{short}`, so its signature is `{expected}`, and here it is `{shown}`"),
                            w.span,
                        ));
                    }
                    if w.visibility != Visibility::Export {
                        return Err(CompileError::new(format!("`{name}` implements `{short}`, so it is exported: mark it `export`"), w.span));
                    }
                    // A call through the interface calls the struct's module.
                    if w.inline {
                        return Err(CompileError::new(
                            format!("`{name}` implements `{short}`, so it is called through the struct's module when the program runs: it cannot be `inline`, which leaves no function there"),
                            w.span,
                        ));
                    }
                    // A call through the interface checks no constraint, and
                    // passes none of the arguments some of them take.
                    if let Some(b) = w.bounds.first() {
                        return Err(CompileError::new(
                            format!(
                                "`{name}` implements `{short}`, whose `{name}` has no constraints: a call through `{short}` checks none, so `{}` cannot have one here (`<{}: {}>`)",
                                b.param,
                                b.param,
                                b.shown()
                            ),
                            b.span,
                        ));
                    }
                    // A call through the interface takes the interface's defaults.
                    for (k, p) in w.params.iter().enumerate() {
                        let theirs = sig.defaults.get(k).cloned().flatten();
                        let same = match (&p.default, &theirs) {
                            (None, None) => true,
                            (Some(a), Some(b)) => same_constant(a, b),
                            _ => false,
                        };
                        if !same {
                            let shown = |d: &Option<Expr>| if d.is_some() { "the same default" } else { "no default" };
                            return Err(CompileError::new(
                                format!("parameter `{}` of `{name}` must have {} as in `{short}`: a call through `{short}` uses the interface's", p.shown(), shown(&theirs)),
                                p.span,
                            ));
                        }
                    }
                }
                None if info.required.contains(key) => {
                    return Err(CompileError::new(
                        format!("`{}` implements `{short}`, so it writes `export {expected}`", module.name.rsplit('.').next().unwrap_or(&module.name)),
                        span,
                    ));
                }
                None => {
                    if module.fields.as_ref().is_some_and(|fs| fs.iter().any(|x| x.name == *name)) {
                        return Err(CompileError::new(format!("`{name}` is both a field of `{}` and a function of `{short}`", module.name), span));
                    }
                    // The default body, with `T` and the interface's
                    // parameters replaced.
                    let mut copy = info.defaults.iter().find(|d| d.name == *key).cloned().expect("a default");
                    copy.type_params = theirs.clone();
                    let mut tmp = Module { functions: vec![copy], natives: Vec::new(), fields: None, implements: Vec::new(), types: Vec::new(), supervisor: None, interface: None, ..module.clone() };
                    tmp.externs.clear();
                    tmp.type_defaults.clear();
                    let g = subst_of(&theirs, &theirs);
                    crate::parser::each_type(&mut tmp, &mut |t: &mut Type, sp: Span, _: &[String]| {
                        *t = t.subst(&g).map_err(|m| CompileError::new(m, sp))?;
                        Ok(())
                    })?;
                    let mut copy = tmp.functions.pop().expect("the copy");
                    // `T.empty()`: the struct's own function.
                    fn own_calls(e: &mut Expr, hidden: &str) {
                        if let ExprKind::MethodCall(recv, f, args) = &mut e.kind {
                            if matches!(&recv.kind, ExprKind::Var(n) if n == hidden) {
                                e.kind = ExprKind::Call(std::mem::take(f), std::mem::take(args));
                            }
                        }
                        e.children_mut().into_iter().for_each(|c| own_calls(c, hidden));
                    }
                    fn in_stmts(body: &mut [Stmt], hidden: &str) {
                        for s in body.iter_mut() {
                            s.exprs_mut().into_iter().for_each(|e| own_calls(e, hidden));
                            s.blocks_mut().into_iter().for_each(|b| in_stmts(b, hidden));
                        }
                    }
                    in_stmts(&mut copy.body, &hidden_param(&info.target));
                    // `fields<T>()`: the struct's fields, one by one.
                    crate::fields::write(&mut copy.body, module, &info.target, &mut receives)
                        .map_err(|e| default_body_error(&module.name, &module.fields, short, crate::arity::plain(name), &e, span))?;
                    // The struct's type parameters it uses come first, as a
                    // struct's own functions name them.
                    let mut used = Vec::new();
                    copy.params.iter().for_each(|p| p.ty.vars(&mut used));
                    copy.ret.vars(&mut used);
                    let mut tps: Vec<String> = module.type_params.iter().filter(|p| used.contains(p)).cloned().collect();
                    tps.extend(theirs.iter().cloned());
                    copy.type_params = tps;
                    copied.push((copy.name.clone(), short.to_string(), span));
                    module.functions.push(copy);
                }
            }
        }
    }
    // (Copies next to the struct's own functions of the same name.)
    if !copied.is_empty() {
        crate::arity::separate(module)?;
    }
    Ok(copied)
}

/// The functions a struct gets from the default bodies of its interfaces,
/// in its interface (as [`implement`] copies them in). Editors may call it
/// on the interfaces they gathered.
pub fn default_sigs(all: &mut Interfaces) {
    // A struct of `interface Live for T: Html.Renderable` implements both.
    let more: Vec<(String, Vec<(Type, Span)>)> = all
        .specials()
        .filter_map(|(n, i)| {
            let written = &i.get(STRUCT)?.iface.as_ref()?.implements;
            let with = with_parents(written, all);
            (with.len() != written.len()).then(|| (n.clone(), with))
        })
        .collect();
    for (n, implements) in more {
        if let Some(info) = all.get_mut(&n).and_then(|i| i.get_mut(STRUCT)).and_then(|s| s.iface.as_mut()) {
            info.implements = implements;
        }
    }
    let mut add: Vec<(String, String, Sig)> = Vec::new();
    for (sname, iface) in all.specials() {
        let Some(info) = iface.get(STRUCT).and_then(|s| s.iface.as_ref().map(|i| (s, i))) else { continue };
        let (ssig, info) = info;
        let me = Type::Struct(sname.clone(), ssig.type_params.iter().map(|p| Type::Var(p.clone())).collect());
        for (t, _) in &info.implements {
            let Type::Interface(i, args) = t else { continue };
            let Some(their) = all.get(i.as_str()) else { continue };
            let Some(head) = their.get(INTERFACE) else { continue };
            let Some(hinfo) = &head.iface else { continue };
            for d in &hinfo.defaults {
                let Some(raw) = their.get(&d.name) else { continue };
                let same = |name: &str, sig: &Sig| crate::arity::plain(name) == crate::arity::plain(&d.name) && crate::arity::overlap(sig.takes(), raw.takes()).is_some();
                if iface.iter().any(|(n, s)| s.arities.is_empty() && same(n, s)) || add.iter().any(|(s, n, sig)| s == sname && same(n, sig)) {
                    continue;
                }
                let f = |v: &str| -> Option<Type> {
                    if v == hinfo.target {
                        return Some(me.clone());
                    }
                    head.type_params.iter().position(|p| p == v).map(|k| args[k].clone())
                };
                let (Ok(params), Ok(ret)) = (raw.params.iter().map(|p| p.subst(&f)).collect::<std::result::Result<Vec<_>, _>>(), raw.ret.subst(&f)) else { continue };
                let mut used = Vec::new();
                params.iter().for_each(|p| p.vars(&mut used));
                ret.vars(&mut used);
                let mut type_params: Vec<String> = ssig.type_params.iter().filter(|p| used.contains(p)).cloned().collect();
                type_params.extend(raw.type_params[head.type_params.len() + 1..].iter().cloned());
                add.push((sname.clone(), d.name.clone(), Sig { type_params, params, ret, exported: true, lib: ssig.lib, ..raw.clone() }));
            }
        }
    }
    for (s, n, sig) in add {
        if let Some(i) = all.get_mut(&s) {
            add_function(i, &n, sig);
        }
    }
}

/// Checks a module that may call the modules in `others`.
pub fn check_with(module: &mut Module, others: &Interfaces) -> Result<()> {
    crate::ast::show_types_in(&module.name);
    if module.supervisor.is_some() {
        // `Cache<string>()` of a `server Cache<K, V = int>`: with the default.
        for f in module.functions.iter_mut().filter(|f| f.name.starts_with("child@")) {
            if let (Type::Struct(_, args), Some(Stmt::Return { value: Some(Expr { kind: ExprKind::TypeArgs(_, given), .. }), .. })) = (&f.ret, f.body.first_mut()) {
                given.clone_from(args);
            }
        }
    }
    let mut receives = HashMap::new();
    for (name, iface) in others.specials().filter(|(_, i)| i.contains_key(SERVER)) {
        // (A malformed `receive` is reported when its server is checked.)
        if let Some(t) = iface.get("receive").filter(|s| s.handler == Some(Handler::Receive)).and_then(|s| s.params.get(1)) {
            receives.insert(name.to_string(), t.clone());
        }
    }
    if module.server {
        if let Some(f) = module.functions.iter().find(|f| f.handler == Some(Handler::Receive)) {
            if let Some(p) = f.params.get(1) {
                receives.insert(module.name.clone(), p.ty.clone());
            }
        }
    }
    let externs: HashSet<String> = others
        .specials()
        .filter(|(_, i)| i.contains_key(EXTERN_SERVER))
        .map(|(n, _)| n.to_string())
        .chain(module.extern_server.then(|| module.name.clone()))
        .collect();
    check_function_uses(module, others)?;
    let fn_uses: Vec<(u32, String, String, String, bool)> =
        module.uses.iter().filter_map(|u| u.function.as_ref().map(|(f, alias)| (u.span.file, alias.clone(), u.path.clone(), f.clone(), false))).collect();
    let outer_uses = FN_USES.with(|u| u.replace(fn_uses));
    let outer = RECEIVES.with(|r| r.replace(receives));
    let outer_externs = EXTERN_SERVERS.with(|e| e.replace(externs));
    let known = known_extern_structs(module, others);
    let outer_unknown = UNKNOWN_RETURNS.with(|u| u.replace(module.functions.iter().any(|f| f.infer) || others.any_open()));
    let result = crate::codegen::with_extern_structs(known.clone(), || check_module(module, others));
    UNKNOWN_RETURNS.with(|u| u.set(outer_unknown));
    let fn_uses = FN_USES.with(|u| u.replace(outer_uses));
    for u in module.uses.iter_mut() {
        if let Some((_, alias)) = &u.function {
            u.used |= fn_uses.iter().any(|(f, a, _, _, used)| *used && *f == u.span.file && a == alias);
        }
    }
    module.checked_structs = checked_structs(module, others);
    RECEIVES.with(|r| r.replace(outer));
    EXTERN_SERVERS.with(|e| e.replace(outer_externs));
    // The extern structs other declarations' types bring: the code
    // generator needs their `__struct__` atoms too.
    let mut names: Vec<&String> = known.keys().collect();
    names.sort();
    for name in names {
        if !module.known_extern_structs().any(|s| s.name == *name) {
            let (tag, fields) = known[name].clone();
            module.extern_structs.push(ExternStruct { name: name.clone(), tag, fields, export: false, span: Span::default() });
        }
    }
    result
}

/// The generic structs `module` can see, with the fields their type
/// parameters choose, for the code generator's run-time checks (see
/// [`CheckedStruct`]).
fn checked_structs(module: &Module, others: &Interfaces) -> Vec<CheckedStruct> {
    let own = interface(module);
    let mut out: Vec<CheckedStruct> = others
        .specials()
        .filter_map(|(n, i)| i.get(STRUCT).map(|s| (n.as_str(), s)))
        .chain(own.get(STRUCT).map(|s| (module.name.as_str(), s)))
        .filter(|(_, sig)| !sig.type_params.is_empty())
        .filter_map(|(name, sig)| {
            let fields: Vec<(String, Type)> =
                sig.fields.as_ref()?.iter().filter(|f| uses_params(&f.ty, &sig.type_params)).map(|f| (f.name.clone(), f.ty.clone())).collect();
            (!fields.is_empty()).then(|| CheckedStruct { name: name.to_string(), type_params: sig.type_params.clone(), fields })
        })
        .collect();
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out.dedup_by(|a, b| a.name == b.name);
    out
}

/// A module's own structs stay inside it: not in an exported signature.
fn private_struct_leaks(module: &Module) -> Result<()> {
    if module.fields.is_some() {
        return Ok(());
    }
    let private = |t: &Type| {
        let mut names = Vec::new();
        struct_names(t, &mut names);
        names.into_iter().find(|n| module.private_structs.iter().any(|s| format!("{}.{s}", module.name) == *n))
    };
    let err = |n: String, what: &str, span: Span| {
        let short = n.rsplit('.').next().unwrap_or(&n).to_string();
        Err(CompileError::new(
            format!("struct `{short}` is private to module `{}`, so {what} cannot use it (declare the struct outside the module to share it)", module.name),
            span,
        ))
    };
    // (`computed@0` runs while compiling, and nothing else is in that program.)
    let compiling = |f: &Function| f.name.starts_with("computed@") || f.name.starts_with("stand_in@");
    for f in module.functions.iter().filter(|f| f.visibility == Visibility::Export && !compiling(f)) {
        for t in f.params.iter().map(|p| &p.ty).chain(std::iter::once(&f.ret)).chain(f.receives.iter()) {
            if let Some(n) = private(t) {
                return err(n, &format!("exported function `{}`", f.name), f.span);
            }
        }
    }
    for d in module.types.iter().filter(|d| d.export) {
        if let Some(n) = private(&d.ty) {
            return err(n, &format!("exported type `{}`", d.name), d.span);
        }
    }
    Ok(())
}

fn check_module(module: &mut Module, others: &Interfaces) -> Result<()> {
    FOUND.with(|d| d.borrow_mut().clear());
    QUIET_CALLS.with(|q| q.borrow_mut().clear());
    let mut seen = std::collections::HashSet::new();
    for f in &module.functions {
        if crate::arity::plain(&f.name) == "module_info" {
            return Err(CompileError::new("`module_info` is reserved by the BEAM", f.span));
        }
        if !seen.insert(f.name.as_str()) {
            return Err(CompileError::new(format!("function `{}` is defined twice", f.name), f.span));
        }
    }
    // A type name nothing resolved (no `type`, no struct).
    crate::parser::each_type(&mut module.clone(), &mut |t: &mut Type, span: Span, _: &[String]| {
        let mut names = Vec::new();
        named_in(t, &mut names);
        match names.first() {
            Some(n) => Err(CompileError::new(crate::parser::unknown_type(n), span)),
            None => Ok(()),
        }
    })?;
    if let Some(fields) = &module.fields {
        // Only a function `value.f` can name (first parameter the struct) clashes.
        // A server's handlers are called on the running server, not on the state.
        let dot = |f: &Function| f.handler.is_none() && matches!(f.params.first().map(|p| &p.ty), Some(Type::Struct(n, _)) if *n == module.name);
        for f in module.functions.iter().filter(|f| dot(f)) {
            if let Some(field) = fields.iter().find(|x| x.name == crate::arity::plain(&f.name)) {
                return Err(CompileError::new(
                    format!("`{0}` is both a field and a function of struct `{1}`: `value.{0}` could not tell them apart", field.name, module.name),
                    field.span,
                ));
            }
        }
    }
    private_struct_leaks(module)?;
    if module.interface.is_some() {
        return check_interface(module, others);
    }
    let copied = implement(module, others)?;
    let server_self = check_server(module)?;
    check_extern_server(module)?;
    let mut sigs = interface(module);
    let mut all = add_externs(module, others)?;
    default_sigs(&mut all);
    let others = &all;
    // `server<T>` names a server.
    let is_server = |s: &str| {
        (s == module.name && (module.server || module.extern_server)) || others.get(s).is_some_and(|i| i.contains_key(SERVER) || i.contains_key(EXTERN_SERVER))
    };
    crate::parser::each_type(&mut module.clone(), &mut |t: &mut Type, span: Span, _: &[String]| {
        fn find(t: &Type, ok: &dyn Fn(&str) -> bool) -> Option<Type> {
            match t {
                Type::Server(inner) => match &**inner {
                    Type::Struct(s, _) if ok(s) => None,
                    // `native type server<T>;` in lib/Core.potion.
                    Type::Var(_) => None,
                    other => Some(other.clone()),
                },
                Type::List(e) => find(e, ok),
                Type::Map(k, v) => find(k, ok).or_else(|| find(v, ok)),
                Type::Fn(ps, r) => ps.iter().find_map(|p| find(p, ok)).or_else(|| find(r, ok)),
                Type::Tuple(ts) | Type::Union(ts) | Type::Struct(_, ts) | Type::Interface(_, ts) | Type::Named(_, ts) | Type::Native(_, ts) => ts.iter().find_map(|t| find(t, ok)),
                _ => None,
            }
        }
        match find(t, &is_server) {
            Some(bad) => Err(CompileError::new(format!("`server<{bad}>`: `{bad}` is not a server (declared with `server {bad}(...) {{ ... }}`)"), span)),
            None => Ok(()),
        }
    })?;
    if let Some(sup) = &module.supervisor {
        let own = sigs.get(SUPERVISOR).and_then(|s| s.fields.clone());
        let lookup = |n: &str| if n == module.name { own.clone() } else { others.get(n).and_then(|i| i.get(SUPERVISOR)).and_then(|s| s.fields.clone()) };
        // Every path from this supervisor, with the child that brings it.
        let mut seen: Vec<(String, String)> = Vec::new();
        for c in &sup.children {
            match &c.supervisor {
                Some(name) => {
                    if name == &module.name {
                        return Err(CompileError::new(format!("supervisor `{name}` cannot contain itself"), c.span));
                    }
                    let entry = StructField { name: if c.named { c.name.clone() } else { String::new() }, ty: Type::Struct(name.clone(), Vec::new()), default: None, span: c.span };
                    let paths = entry_paths(&entry, &lookup, &mut vec![module.name.clone()]).map_err(|m| CompileError::new(m, c.span))?;
                    let short = name.rsplit('.').next().unwrap_or(name);
                    let written = if c.named { format!("{short}() as {}", c.name) } else { format!("{short}()") };
                    for (p, _) in paths {
                        if let Some((_, other)) = seen.iter().find(|(q, _)| *q == p) {
                            return Err(CompileError::new(
                                format!("`{}.{p}` comes from both `{other}` and `{written}`: name one with `as`, as in `{short}() as {short}2;`", module.name),
                                c.span,
                            ));
                        }
                        seen.push((p, written.clone()));
                    }
                }
                None => {
                    let written = format!("{}()", c.ty.rsplit('.').next().unwrap_or(&c.ty));
                    if let Some((_, other)) = seen.iter().find(|(q, _)| *q == c.name) {
                        return Err(CompileError::new(
                            format!("`{}.{}` comes from both `{other}` and `{written}`: name one with `as`, as in `{written} as Other{};`", module.name, c.name, c.name),
                            c.span,
                        ));
                    }
                    seen.push((c.name.clone(), written));
                    if let Some(t) = &c.topic {
                        if !t.is_kind("topic") {
                            return Err(CompileError::new(format!("`{t}` is not a topic"), c.span));
                        }
                        continue;
                    }
                    let f = module.functions.iter().find(|f| f.name == format!("child@{}", c.name)).unwrap();
                    let Type::Struct(s, _) = &f.ret else { unreachable!() };
                    let extern_server = others.get(s).is_some_and(|i| i.contains_key(EXTERN_SERVER));
                    if !others.get(s).is_some_and(|i| i.contains_key(SERVER)) && !extern_server {
                        return Err(CompileError::new(format!("child `{}` must be a server or a supervisor, and `{s}` is a struct", c.name), c.span));
                    }
                    if extern_server && !c.keys.is_empty() {
                        let short = s.rsplit('.').next().unwrap_or(s);
                        return Err(CompileError::new(
                            format!("an extern server is not opened per key yet: give `{short}`'s fields their values, as in `{short}(...)`"),
                            c.span,
                        ));
                    }
                }
            }
        }
    }
    SEEN.with(|s| *s.borrow_mut() = Seen { others: others.clone(), own: sigs.get(STRUCT).map(|sig| (module.name.clone(), sig.clone())) });
    let mut implicit = Vec::new();
    let own = interface(module);
    for (m, iface) in others.specials().map(|(m, i)| (m.to_string(), i)).filter(|(m, _)| *m != module.name).chain([(module.name.clone(), &own)]) {
        for (f, sig) in iface.iter() {
            if sig.params.len() == 1 && sig.operators.iter().any(|o| o.0 == "cast" && o.1) {
                implicit.push(ImplicitCast { takes: sig.params[0].clone(), gives: sig.ret.clone(), module: m.clone(), function: f.to_string() });
            }
        }
    }
    implicit.sort_by(|a, b| (&a.module, &a.function).cmp(&(&b.module, &b.function)));
    IMPLICIT.with(|c| *c.borrow_mut() = implicit);
    WIDENING.with(|w| *w.borrow_mut() = SEEN.with(|s| widening(&s.borrow().generic())));
    buildable(module)?;
    untestable_results(module)?;
    // Field and parameter defaults: constants of their types.
    let mut defaults: Vec<(&mut Expr, Type, String)> = Vec::new();
    if let Some(fields) = &mut module.fields {
        for field in fields.iter_mut() {
            let Some(d) = &mut field.default else { continue };
            if let ExprKind::Provided(_) = &d.kind {
                let mut vars = Vec::new();
                field.ty.vars(&mut vars);
                if let Some(v) = vars.first() {
                    return Err(CompileError::new(format!("field `{}` has a type with type parameter `{v}`, which each value decides, so it cannot be `provided`", field.name), d.span));
                }
            }
            if !constant(d) {
                return Err(CompileError::new(
                    format!("a field's default is a constant ({CONSTANT_KINDS})"),
                    d.span,
                ));
            }
            defaults.push((d, field.ty.clone(), field.name.clone()));
        }
    }
    for f in module.functions.iter_mut() {
        let type_params = f.type_params.clone();
        for p in f.params.iter_mut() {
            let Some(d) = &mut p.default else { continue };
            if !constant(d) {
                return Err(CompileError::new(
                    format!("a parameter's default is a constant ({CONSTANT_KINDS})"),
                    d.span,
                ));
            }
            let mut vars = Vec::new();
            p.ty.vars(&mut vars);
            if let Some(v) = vars.iter().find(|v| type_params.contains(v)) {
                return Err(CompileError::new(
                    format!("parameter `{}` has the type of type parameter `{v}`, which each call decides, so it cannot have a default", p.name),
                    d.span,
                ));
            }
            if let (true, ExprKind::Provided(_)) = (f.pure, &d.kind) {
                return Err(CompileError::new(format!("parameter `{}` of a pure function cannot be `provided`: what a pure function gives depends only on its arguments", p.name), d.span));
            }
            defaults.push((d, p.ty.clone(), p.name.clone()));
        }
    }
    {
        for (d, ty, name) in defaults {
            let ctx = FnCtx {
                sigs: &sigs,
                others,
                module: &module.name,
                ret: Type::Void,
                name: &name,
                pure: false,
                portable: false,
                try_ok: std::cell::Cell::new(true),
                unchecked: Default::default(),
                receives: None,
                server_self: None,
                spawning: std::cell::Cell::new(false),
                in_lambda: false,
                spawned: false,
                test_code: false,
                in_defer: std::cell::Cell::new(false),
                in_for: std::cell::Cell::new(0),
                loops: Default::default(),
                infer: None,
                pipe: Default::default(),
                want: Default::default(),
                clauses: None,
                explicit: Default::default(),
            };
            if let ExprKind::Provided(p) = &mut d.kind {
                // What nothing provides is an error where it is left out.
                if let Some(o) = &mut p.otherwise {
                    let t = ctx.expr(o, &Scopes::new())?;
                    coerce(&ty, o, &t)?;
                    if !constant(&without_casts(o)) {
                        return Err(CompileError::new(format!("what comes after `provided ??` is a constant ({CONSTANT_KINDS})"), o.span));
                    }
                }
                if p.otherwise.is_none() && !matches!(p.from, ProvidedFrom::Entry(..)) {
                    continue;
                }
            }
            let t = ctx.expr(d, &Scopes::new())?;
            coerce(&ty, d, &t)?;
            // (`N(1)` may be a function whose name is in capitals.)
            if !constant(&without_casts(d)) || matches!(d.kind, ExprKind::Call(..)) {
                return Err(CompileError::new(format!("a default is a constant ({CONSTANT_KINDS})"), d.span));
            }
        }
    }
    if infer_returns(module, &mut sigs, others, &server_self)? {
        private_struct_leaks(module)?;
    }
    if INFER_ONLY.with(|o| o.get()) {
        return Ok(());
    }
    check_consts(module, &sigs, others)?;
    let table = check_annotations(module, &sigs, others)?;
    if !table.is_empty() {
        module.functions.push(annotation_table(module, table));
    }

    let module = &mut *module;
    let tests = module.tests.clone();
    if let Some(t) = tests.blocks.iter().find(|t| !tests.allowed_in(t.span.file)) {
        return Err(CompileError::new("`test` blocks go in a test file: `Bank.test.potion`, next to `Bank.potion`, or a project's `test/` folder", t.span));
    }
    let mut lints = Vec::new();
    let module_name = module.name.clone();
    let struct_fields = |n: &str| (if n == module_name { Some(&sigs) } else { others.get(n) }).and_then(|i| i.get(STRUCT)).and_then(|s| s.fields.clone());
    for f in module.externs.iter().flat_map(|e| &e.functions) {
        for t in f.params.iter().map(|p| &p.ty).chain([&f.ret]) {
            check_keyed(t, &[], f.span)?;
        }
    }
    for f in module.fields.iter().flatten() {
        check_keyed(&f.ty, &[], f.span)?;
    }
    for f in &mut module.functions {
        // (`T` of an inline function may be only in its body, in
        // `annotations<V, Field, T>()`: each call gives it.)
        if !f.inline {
            generic_signature(&f.type_params, &f.params, &f.ret, &f.name, f.span)?;
        }
        check_bounds(f)?;
        if let Some(b) = f.bounds.first().filter(|_| f.pure) {
            return Err(CompileError::new(
                format!("`{}`: a pure function cannot have constraints on its type parameters yet (`{}` has one); without them it can be generic", f.name, b.param),
                b.span,
            ));
        }
        BOUNDS.with(|b| *b.borrow_mut() = bounds_with_parents(&f.bounds, others));
        let mut scopes = Scopes::new();
        for p in &f.params {
            if scopes.stack[0].contains_key(&p.name) {
                return Err(CompileError::new(format!("duplicate parameter `{}`", p.name), p.span));
            }
            if p.ty == Type::Void {
                return Err(CompileError::new(format!("parameter `{}` cannot have type `void`", p.name), p.span));
            }
            if f.pure || f.portable {
                pure_type(&f.name, &p.ty, p.span, &struct_fields)?;
            }
            scopes.stack[0].insert(p.name.clone(), p.ty.clone());
            scopes.kinds[0].insert(p.name.clone(), Kind::Var(next_binding()));
            if !p.name.contains('@') {
                record(&p.name, p.span, &p.ty);
            }
        }
        if f.pure || f.portable {
            pure_type(&f.name, &f.ret, f.span, &struct_fields)?;
        }
        if let Some(t) = &f.receives {
            if f.pure || f.portable {
                return Err(CompileError::new("`receives` can never be used in a pure function: it has side effects".to_string(), f.span));
            }
            let mut vars = Vec::new();
            t.vars(&mut vars);
            if let Some(v) = vars.first() {
                return Err(CompileError::new(
                    format!("`receives` needs a concrete type, not the type parameter `{v}`: a process takes one kind of message"),
                    f.span,
                ));
            }
        }
        let ctx = FnCtx {
            sigs: &sigs,
            others,
            module: &module.name,
            ret: f.ret.clone(),
            name: &f.name,
            pure: native_body(&module.name, f),
            portable: f.portable,
            try_ok: std::cell::Cell::new(true),
            unchecked: Default::default(),
            receives: f.receives.clone(),
            // In a server, its handlers and private functions run in its process.
            server_self: server_self.clone().filter(|_| (f.visibility != Visibility::Export || f.handler.is_some()) && tests.part != Some(f.span.file) && !tests.blocks.iter().any(|t| t.function == f.name)),
            spawning: std::cell::Cell::new(false),
            in_lambda: false,
            spawned: false,
            test_code: tests.allowed_in(f.span.file),
                in_defer: std::cell::Cell::new(false),
            in_for: std::cell::Cell::new(0),
            loops: Default::default(),
            infer: None,
            pipe: Default::default(),
            want: Default::default(),
            clauses: (f.clauses != Clauses::None).then_some((f.span, f.clauses)),
            explicit: Default::default(),
        };
        // The body shares the parameters' scope: `let n` cannot redeclare one.
        LETS.with(|l| l.borrow_mut().clear());
        SELVES.with(|l| l.borrow_mut().clear());
        DB_READS.with(|r| r.borrow_mut().clear());
        let returns = ctx.stmts(&mut f.body, &mut scopes).map_err(|e| match copied.iter().find(|(n, _, _)| *n == f.name) {
            // A default body copied in.
            Some((n, iface, span)) => default_body_error(&module.name, &module.fields, iface, n, &e, *span),
            None => e,
        });
        let selves = SELVES.with(|l| std::mem::take(&mut *l.borrow_mut()));
        // A test is told by its name.
        let test = tests.blocks.iter().find(|t| t.function == f.name);
        let by_test = |message: String| match test {
            Some(t) => message
                    .replace(&format!("after the return type of `{}`", f.name), &format!("after the test's name: `test \"{}\" receives T {{ ... }}`", t.name))
                    .replace(&format!("`{}`", f.name), &format!("test \"{}\"", t.name)),
            None => message,
        };
        let returns = returns.map_err(|mut e| {
            if !selves.is_empty() && e.message.ends_with("found `pid<void>`") {
                e.message += &format!(" (`self()` is one in a function without `receives`: write `receives T` after the return type of `{}`)", f.name);
            }
            e.message = by_test(e.message);
            e
        })?;
        // (A server's exported function runs in the caller, and has no `receives`.)
        let takes = if server_self.is_some() { String::new() } else { format!("write `receives T` after the return type of `{}` for the messages it takes, or, ", f.name) };
        for span in selves {
            let message = format!("`self()` is a `pid<void>` here, which nothing can be sent to: {takes}to use the process only, write `const me: pid<void> = self();`");
            lints.push(Warning::new(Lint::VoidSelf, by_test(message), span));
        }
        let lets = LETS.with(|l| std::mem::take(&mut *l.borrow_mut()));
        let reads = DB_READS.with(|r| std::mem::take(&mut *r.borrow_mut()));
        if !f.name.starts_with(EXTERN_BODY_PREFIX) {
            let assigned = ASSIGNED.with(|a| a.borrow().clone());
            for (_, names, span) in lets.into_iter().filter(|(ids, _, _)| !ids.iter().any(|i| assigned.contains(i))) {
                let message = match names.as_slice() {
                    [one] => format!("`{one}` is never reassigned, use `const`"),
                    many => format!("none of {} is ever reassigned, use `const`", many.iter().map(|n| format!("`{n}`")).collect::<Vec<_>>().join(", ")),
                };
                // (A lambda's body may be checked more than once.)
                if !lints.iter().any(|w: &Warning| w.span == span && w.message == message) {
                    lints.push(Warning::new(Lint::PreferConst, message, span));
                }
            }
        }
        ctx.lambda_reads_ok()?;
        drop(ctx);
        if copied.iter().any(|(n, _, _)| *n == f.name) {
            crate::fields::settle(&mut f.body);
        }
        // Its whole `sql"..."` queries, against the schema.
        if let crate::sql::Schema::Given(known) = crate::sql::schema() {
            let params: Vec<&str> = f.params.iter().map(|p| p.name.as_str()).collect();
            // The columns of a query a call runs may have no Potion type,
            // unless the call reads them.
            let lenient: std::collections::HashSet<Span> = reads.iter().map(|(at, _)| *at).collect();
            let columns = crate::sql::check_function(&params, &mut f.body, &known, &sql_types(), &lenient)?;
            for (at, target) in &reads {
                if let (Some(cols), Some(target)) = (columns.get(at), target) {
                    crate::sql::read::check(&known.catalog, cols, target, &sql_types()).map_err(|m| CompileError::new(m, *at))?;
                }
            }
        }
        if !returns && f.ret != Type::Void {
            return Err(CompileError::new(
                format!("function `{}` must return a value of type `{}` on every path", f.name, f.ret),
                f.span,
            ));
        }
        // What the constrained type parameters are, as arguments last.
        if f.hidden_count() == 0 {
            for b in f.bounds.clone() {
                if needs_hidden(&b, others) {
                    f.params.push(Param { name: hidden_param(&b.param), ty: Type::Var(b.param.clone()), span: b.span, default: None, label: None });
                }
                // How a `T: json` is read and written (any term on the BEAM).
                if b.json {
                    f.params.push(Param { name: json_param(&b.param), ty: Type::Var("_".into()), span: b.span, default: None, label: None });
                }
            }
        }
        BOUNDS.with(|b| b.borrow_mut().clear());
    }
    lints.extend(FOUND.with(|d| std::mem::take(&mut *d.borrow_mut())));
    module.lints = lints;
    module.quiet = QUIET_CALLS.with(|q| std::mem::take(&mut *q.borrow_mut()));
    Ok(())
}

/// `E[K]` in type `t`: `K` is an atom.
fn check_keyed(t: &Type, bounds: &[Bound], at: Span) -> Result<()> {
    let mut wrong = None;
    t.each_var(&mut |n| {
        if let Some((e, k)) = crate::ast::keyed(n).filter(|(_, k)| !bounds.iter().any(|b| b.param == *k && b.atom)) {
            wrong = Some((e.to_string(), k.to_string()));
        }
    });
    match wrong {
        Some((e, k)) => Err(CompileError::new(format!("the key in `{e}[{k}]` is an atom: a function says so with `<{e}, {k}: atom>`"), at)),
        None => Ok(()),
    }
}

/// Checks a function's constraints: each names one of its type parameters,
/// once, and is `number` or interfaces.
fn check_bounds(f: &Function) -> Result<()> {
    for (t, at) in f.params.iter().map(|p| (&p.ty, p.span)).chain([(&f.ret, f.span)]) {
        check_keyed(t, &f.bounds, at)?;
    }
    let mut seen: Vec<&str> = Vec::new();
    for b in &f.bounds {
        if !f.type_params.contains(&b.param) {
            return Err(CompileError::new(format!("`{}` is not a type parameter of `{}`", b.param, f.name), b.span));
        }
        if seen.contains(&b.param.as_str()) {
            return Err(CompileError::new(format!("type parameter `{}` has its constraints twice: write them once, joined by `&`", b.param), b.span));
        }
        seen.push(&b.param);
        for (k, t) in b.direct.iter().enumerate() {
            if !matches!(t, Type::Struct(_, args) if args.is_empty()) {
                return Err(CompileError::new(
                    format!("`{t}` cannot stand after `json |`: only a struct that is not generic can, given as it is and not as JSON, as in `<{}: json | Binary>`", b.param),
                    b.span,
                ));
            }
            if b.direct[..k].contains(t) {
                return Err(CompileError::new(format!("`{t}` is listed twice in the constraints of `{}`", b.param), b.span));
            }
        }
        for (k, t) in b.interfaces.iter().enumerate() {
            if !matches!(t, Type::Interface(..)) {
                return Err(CompileError::new(
                    format!("`{t}` is not an interface: a constraint is `number`, `json` or interfaces, as in `<{}: Shape & Named>`", b.param),
                    b.span,
                ));
            }
            if b.interfaces[..k].contains(t) {
                return Err(CompileError::new(format!("`{t}` is listed twice in the constraints of `{}`", b.param), b.span));
            }
        }
    }
    Ok(())
}

/// The structs a type names.
fn struct_names(t: &Type, out: &mut Vec<String>) {
    match t {
        Type::Struct(n, args) => {
            out.push(n.clone());
            args.iter().for_each(|t| struct_names(t, out));
        }
        Type::Interface(_, args) => args.iter().for_each(|t| struct_names(t, out)),
        Type::List(e) | Type::Server(e) => struct_names(e, out),
        Type::Map(k, v) => {
            struct_names(k, out);
            struct_names(v, out);
        }
        Type::Fn(ps, r) => {
            ps.iter().for_each(|t| struct_names(t, out));
            struct_names(r, out);
        }
        Type::Tuple(ts) | Type::Union(ts) | Type::Named(_, ts) | Type::Native(_, ts) => ts.iter().for_each(|t| struct_names(t, out)),
        _ => {}
    }
}

/// The `type` names left in a type (not resolved to anything).
fn named_in(t: &Type, out: &mut Vec<String>) {
    match t {
        Type::Named(n, _) => out.push(n.clone()),
        Type::List(e) | Type::Server(e) => named_in(e, out),
        Type::Map(k, v) => {
            named_in(k, out);
            named_in(v, out);
        }
        Type::Fn(ps, r) => {
            ps.iter().for_each(|t| named_in(t, out));
            named_in(r, out);
        }
        Type::Tuple(ts) | Type::Union(ts) | Type::Struct(_, ts) | Type::Interface(_, ts) | Type::Native(_, ts) => ts.iter().for_each(|t| named_in(t, out)),
        _ => {}
    }
}

/// A checked default without the implicit casts that made it a value of its
/// type (`price: Decimal = 5`).
fn without_casts(e: &Expr) -> Expr {
    fn strip(e: &mut Expr) {
        if let ExprKind::RemoteCall(m, f, args) = &mut e.kind {
            if IMPLICIT.with(|c| c.borrow().iter().any(|c| c.module == *m && c.function == *f)) {
                if let Some(x) = args.pop() {
                    *e = x;
                }
            }
        }
        e.children_mut().into_iter().for_each(strip);
    }
    let mut e = e.clone();
    strip(&mut e);
    e
}

/// A constant: a literal, or a list, tuple, map or struct of constants.
pub(crate) fn constant(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Str(_) | ExprKind::Atom(_) | ExprKind::Bool(_) | ExprKind::Regex(..) => true,
        ExprKind::Unary(UnOp::Neg, inner) => matches!(inner.kind, ExprKind::Int(_) | ExprKind::Float(_)),
        ExprKind::List(items) | ExprKind::Tuple(items) => items.iter().all(constant),
        ExprKind::Map(entries) => entries.iter().all(|(k, v)| constant(k) && constant(v)),
        // An argument of a pattern (see `crate::patterns`).
        ExprKind::Typed(inner, _) | ExprKind::NamedArg(_, inner) | ExprKind::ToFloat(inner) => constant(inner),
        // A struct, before and after the type checker.
        ExprKind::Call(name, args) => name.rsplit('.').next().is_some_and(crate::resolve::upper) && args.iter().all(constant),
        ExprKind::StructLit(_, fields) => fields.iter().all(|(_, v)| constant(v)),
        // What the program provides; see `crate::provide`.
        ExprKind::Provided(p) => p.otherwise.as_ref().is_none_or(constant),
        ExprKind::RemoteCall(..) => crate::provide::is_call(e),
        _ => false,
    }
}

/// What a default or an annotation's argument is, for errors.
const CONSTANT_KINDS: &str = "a number, string, atom, `true`/`false`, a list, tuple, map or struct of those, or a value computed from those and constants such as `Files.READ`";

/// The function an annotation calls, by module and name, with its
/// signature (Core's `annotation` and `deprecated` by module `Core`).
fn annotation_function(a: &Annotation, module: &Module, sigs: &Interface, others: &Interfaces) -> Result<(String, String, Sig)> {
    let (m, f) = match a.name.rsplit_once('.') {
        Some((m, f)) => (m.to_string(), f.to_string()),
        None => match used_function(a.span.file, &a.name) {
            Some(found) => found,
            None if crate::builtin::annotation_function(&a.name).is_some() => ("Core".to_string(), a.name.clone()),
            None => (module.name.clone(), a.name.clone()),
        },
    };
    if m == "Core" {
        if let Some(native) = crate::builtin::annotation_function(&f) {
            let sig = Sig {
                type_params: native.type_params.clone(),
                header_params: Vec::new(),
                params: native.params.iter().map(|p| p.ty.clone()).collect(),
                ret: native.ret.clone(),
                pure: false,
                exported: true,
                external: None,
                lib: true,
                receives: None,
                inline: false,
                fields: None,
                handler: None,
                names: native.params.iter().map(|p| p.name.clone()).collect(),
                defaults: Vec::new(),
                overloads: Vec::new(),
                iface: None,
                bounds: Vec::new(),
                annotation: Some(Type::Fn(vec![Type::Rest], Box::new(Type::unknown()))),
                deprecated: None,
                quiet: false,
                operators: Vec::new(),
                unique: false,
                json_keys: Vec::new(),
                json_rules: Vec::new(),
                arities: Vec::new(),
            };
            return Ok((m, f, sig));
        }
    }
    let iface = if m == module.name { Some(sigs) } else { others.get(m.as_str()) };
    let Some(iface) = iface else {
        return Err(CompileError::new(format!("`@{}`: unknown module `{m}`", a.name), a.span));
    };
    let f = pick(iface, &f, &f, a.args.len(), 0, m != module.name, a.span)?.unwrap_or(f);
    let sig = iface.get(f.as_str()).filter(|s| s.handler.is_none()).ok_or_else(|| {
        if m == module.name {
            CompileError::new(format!("`@{f}`: no function `{f}` here (a function of another module is used with `use`, as in `use Json.name;`, or written with its module: `@Json.name(...)`)"), a.span)
        } else {
            no_function(&m, &f, iface, a.span)
        }
    })?;
    if m != module.name && !sig.exported {
        return Err(CompileError::new(format!("`@{}`: `{f}` is not exported by module `{m}` (mark it `export`)", a.name), a.span));
    }
    Ok((m, f, sig.clone()))
}

/// The parameters an annotation's argument names (`Param("id")`, which
/// `${id}` and `id` became, see [`crate::consts`]).
fn named_params(x: &Expr, out: &mut Vec<(String, Span)>) {
    match &x.kind {
        ExprKind::Call(n, args) if n == crate::builtin::PARAM => {
            let name = args.first().map(|a| if let ExprKind::NamedArg(_, v) = &a.kind { v } else { a });
            if let Some(Expr { kind: ExprKind::Str(t), .. }) = name {
                out.push((t.clone(), x.span));
            }
        }
        _ => x.children().into_iter().for_each(|c| named_params(c, out)),
    }
}

/// An annotation's arguments for the parameters of `sig`: a text given to a
/// `Template` becomes one, and a text that names a parameter needs one.
fn template_arguments(a: &Annotation, sig: &Sig) -> Result<Vec<Expr>> {
    let is_template = |t: &Type| matches!(t, Type::Struct(n, _) if n == crate::builtin::TEMPLATE);
    let mut args = a.args.clone();
    for (i, x) in args.iter_mut().enumerate() {
        let (i, x) = match &mut x.kind {
            ExprKind::NamedArg(n, v) => (sig.names.iter().position(|m| m == n), &mut **v),
            _ => (Some(i), x),
        };
        let Some(t) = i.and_then(|i| sig.params.get(i)) else { continue };
        let text = match &x.kind {
            ExprKind::Str(s) => Some(s.is_empty()),
            ExprKind::Typed(v, _) => if let ExprKind::Str(s) = &v.kind { Some(s.is_empty()) } else { None },
            _ => None,
        };
        if let Some(empty) = text.filter(|_| is_template(t)) {
            let parts = Expr::new(ExprKind::List(if empty { Vec::new() } else { vec![x.clone()] }), x.span);
            *x = Expr::new(ExprKind::Call(crate::builtin::TEMPLATE.into(), vec![parts]), x.span);
        }
        let mut named = Vec::new();
        named_params(x, &mut named);
        if let (Type::String, Some((n, at))) = (t, named.first()) {
            return Err(CompileError::new(format!("`@{}` takes a plain text here (a `string`, not a `Template`), so it cannot name parameter `{n}`", a.name), *at));
        }
    }
    Ok(args)
}

/// Checks the module's annotations: each calls a function marked
/// `@annotation<Where>`, with constants, on what `Where` says.
/// Gives the entries of the struct's annotation table (see
/// [`annotation_table`]).
fn check_annotations(module: &Module, sigs: &Interface, others: &Interfaces) -> Result<Vec<Expr>> {
    let mut table = Vec::new();
    let mut once: Vec<(&AnnotationTarget, String, String)> = Vec::new();
    // The functions and fields of a plain struct are in its table.
    let tabled = module.fields.is_some() && !module.server && !module.extern_server;
    for a in &module.annotations {
        // (The parser read its argument.)
        if a.name == crate::allow::IN_CALLERS {
            if let AnnotationTarget::Field(_) = &a.target {
                return Err(CompileError::new("`@Allow.unused_result(in_callers: true)` goes on a function: it is about the calls of it", a.span));
            }
            continue;
        }
        let (m, f, sig) = annotation_function(a, module, sigs, others)?;
        if sig.unique {
            let this = (&a.target, m.clone(), f.clone());
            if once.contains(&this) {
                let on = match &a.target {
                    AnnotationTarget::Field(n) => format!("field `{n}`"),
                    AnnotationTarget::Function(n) => format!("function `{}`", crate::arity::plain(n)),
                };
                return Err(CompileError::new(format!("`@{}` is on {on} twice, and it goes there once (it is declared `unique: true`)", a.name), a.span));
            }
            once.push(this);
        }
        let a = &Annotation { args: template_arguments(a, &sig)?, ..a.clone() };
        let shown = &a.name;
        let Some(place) = sig.annotation.clone() else {
            return Err(CompileError::new(
                format!("`{f}` is not an annotation: an annotation is an exported function marked `@annotation<...>`, as in `@annotation<Field> export function name(text: string): string -> text;`"),
                a.span,
            ));
        };
        if m == crate::allow::MODULE {
            return Err(CompileError::new(format!("write `@Allow.{f}`: warnings are allowed by that name, or by one of `use Allow.{f} as ...;`"), a.span));
        }
        let core = m == "Core";
        // (The compiler reads these itself, see `struct_operator`.)
        let operator = m == "Operator";
        if core && f == "annotation" {
            if a.type_args.len() != 1 || is_unique(a).is_none() {
                return Err(CompileError::new("`@annotation` takes what it goes on, `@annotation<Field>` or a function type such as `@annotation<Fn<..., Request, Reply>>`, and whether it goes there only once: `@annotation<Field>(unique: true)`", a.span));
            }
            let ok = matches!(&a.type_args[0], Type::Fn(..)) || matches!(&a.type_args[0], Type::Struct(n, _) if n == crate::builtin::FIELD);
            if !ok {
                return Err(CompileError::new(format!("`@annotation<{}>`: an annotation goes on a struct's field (`Field`) or on a function (a function type)", a.type_args[0]), a.span));
            }
            // (Keys are computed before return types are found.)
            if let AnnotationTarget::Function(name) = &a.target {
                if let Some(g) = module.functions.iter().find(|g| g.name == *name && g.found && crate::consts::is_key(&g.ret)) {
                    return Err(CompileError::new(format!("an annotation that gives a `Json.Key` says so: write `: Json.Key` after the parameters of `{}`", written_name(g)), g.span));
                }
            }
        } else if !a.type_args.is_empty() {
            return Err(CompileError::new(format!("`@{shown}` takes no type arguments"), a.span));
        }
        if core && f == crate::effects::ANNOTATION {
            return Err(CompileError::new("`@no_side_effects` goes on a function of an `extern module` block: what a function written in Potion does, the compiler sees itself", a.span));
        }
        if core && f == "embed" {
            return Err(CompileError::new("`@embed` goes on a constant without a value: `@embed(\"welcome.txt\") const WELCOME: string;`", a.span));
        }
        if core && f == "validates" {
            check_validates(module, a, sigs)?;
            continue;
        }
        if let Some(bad) = a.args.iter().map(|x| if let ExprKind::NamedArg(_, v) = &x.kind { v } else { x }).find(|x| !constant(x)) {
            return Err(CompileError::new(
                format!("an annotation's arguments are constants ({CONSTANT_KINDS})"),
                bad.span,
            ));
        }
        // The call, checked as any call; and what it gives.
        let on = match &a.target {
            AnnotationTarget::Field(name) => module.fields.iter().flatten().find(|x| x.name == *name).map(|x| &x.ty),
            _ => None,
        };
        let call = annotation_call(m == module.name, &m, &f, &sig, &a.args, on, a.span);
        let mut given = sig.ret.clone();
        if core {
            if f == "deprecated" && !matches!(a.args.as_slice(), [x] if matches!(x.kind, ExprKind::Str(_))) {
                return Err(CompileError::new("`@deprecated` takes the text each call warns with: `@deprecated(\"use f2\")`", a.span));
            }
        } else {
            let ctx = FnCtx {
                sigs,
                others,
                module: &module.name,
                ret: Type::Void,
                name: &f,
                pure: false,
                portable: false,
                try_ok: std::cell::Cell::new(true),
                unchecked: Default::default(),
                receives: None,
                server_self: None,
                spawning: std::cell::Cell::new(false),
                in_lambda: false,
                spawned: false,
                test_code: false,
                in_defer: std::cell::Cell::new(false),
                in_for: std::cell::Cell::new(0),
                loops: Default::default(),
                infer: None,
                pipe: Default::default(),
                want: Default::default(),
                clauses: None,
                explicit: Default::default(),
            };
            given = ctx.expr(&mut call.clone(), &Scopes::new())?;
        }
        let entry = |target: &str, kind: Expr| {
            let target = crate::arity::plain(target);
            let at = |k| Expr::new(k, a.span);
            at(ExprKind::Tuple(vec![at(ExprKind::Str(annotation_tag(&sig.ret, &place))), call.clone(), at(ExprKind::Str(target.to_string())), at(ExprKind::Atom(target.to_string())), kind]))
        };
        // What it goes on.
        let field = matches!(place, Type::Struct(ref n, _) if n == crate::builtin::FIELD);
        match &a.target {
            AnnotationTarget::Field(name) => {
                if !field {
                    return Err(CompileError::new(format!("`@{shown}` goes on a function (`{place}`), not on field `{name}`"), a.span));
                }
                // (What is in a generic struct's `list<T>` is known where it
                // is read, see `json_spec`.)
                if let (Some(t), Some(ft)) = (check_of(&given), on) {
                    let inner = crate::sql::option_of(ft).unwrap_or(ft);
                    if !fits_type(t, inner, true) && (!has_var(inner) || matches!(inner, Type::Var(_))) {
                        return Err(CompileError::new(wrong_check(shown, t, name, ft), a.span));
                    }
                }
                if tabled && !core {
                    table.push(entry(name, Expr::new(ExprKind::Atom("field".into()), a.span)));
                }
            }
            AnnotationTarget::Function(name) => {
                if field {
                    return Err(CompileError::new(format!("`@{shown}` goes on a struct's field, not on function `{name}`"), a.span));
                }
                let Some(func) = module.functions.iter().chain(&module.natives).find(|g| g.name == *name) else { continue };
                let name = crate::arity::plain(name);
                if operator && f == "cast" {
                    let own = |t: &Type| matches!(t, Type::Struct(n, _) if *n == module.name);
                    let fails = matches!(&func.ret, Type::Struct(n, _) if n == "Option" || n == "Result") || func.ret.to_string().starts_with("Option<") || func.ret.to_string().starts_with("Result<");
                    if fails {
                        return Err(CompileError::new(format!("a cast gives the type itself, not a `{}`: leave `@{shown}` out and call `{name}`", func.ret), a.span));
                    }
                    let implicit = operators_of(module, &func.name).iter().any(|o| o.0 == "cast" && o.1);
                    if implicit && func.inline {
                        return Err(CompileError::new(format!("an implicit cast cannot be `inline`: defaults such as `price: Decimal = 5` call `{name}` when the program runs"), a.span));
                    }
                    if implicit && !func.type_params.is_empty() {
                        return Err(CompileError::new(format!("a function with type parameters is not cast implicitly: write `@{shown}`, and `(T) x` where it is used"), a.span));
                    }
                    if module.fields.is_none() || func.handler.is_some() || func.params.len() != 1 || own(&func.params[0].ty) == own(&func.ret) {
                        return Err(CompileError::new(format!("`@{shown}` goes on a struct's function with one parameter that takes the struct or gives it"), a.span));
                    }
                    if func.visibility != Visibility::Export {
                        return Err(CompileError::new(format!("a function with annotations is exported: `export function {name}`"), a.span));
                    }
                    continue;
                }
                if operator {
                    let own = |p: &crate::ast::Param| matches!(&p.ty, Type::Struct(n, _) if *n == module.name);
                    let one = matches!(f.as_str(), "negate" | "bit_not");
                    if module.fields.is_none() || func.handler.is_some() || func.params.len() != if one { 1 } else { 2 } || !func.params.iter().any(own) {
                        let takes = if one { "one parameter, the struct" } else { "two parameters, one of them the struct" };
                        return Err(CompileError::new(format!("`@{shown}` goes on a struct's function with {takes}"), a.span));
                    }
                    if func.visibility != Visibility::Export {
                        return Err(CompileError::new(format!("a function with annotations is exported: `export function {name}`"), a.span));
                    }
                    if f == "compare" && !list_widens(&Type::union(["less", "equal", "greater"].map(|x| Type::AtomLit(x.into())).into()).expect("atoms"), &func.ret) {
                        return Err(CompileError::new(format!("`@{shown}` goes on a function that gives an `Ordering`, and `{name}` gives a `{}`", func.ret), a.span));
                    }
                    continue;
                }
                if !core && (func.handler.is_some() || func.inline || !func.type_params.is_empty() || func.native) {
                    let what = if func.handler.is_some() {
                        "a server's `call`, `cast` or `receive`"
                    } else if func.inline {
                        "an `inline` function"
                    } else if func.native {
                        "a native function"
                    } else {
                        "a generic function"
                    };
                    return Err(CompileError::new(format!("`@{shown}` goes on a plain function, not on {what}: `{name}`"), a.span));
                }
                if func.visibility != Visibility::Export && !(core && f == "deprecated") {
                    return Err(CompileError::new(format!("a function with annotations is exported: `export function {name}`"), a.span));
                }
                // A struct's function: without the struct, its first parameter.
                let own = module.fields.is_some() && matches!(func.params.first().map(|p| &p.ty), Some(Type::Struct(n, _)) if *n == module.name);
                let mut end = func.params.len() - func.hidden_count();
                // The program provides these at each call.
                while let Some(ExprKind::Provided(p)) = end.checked_sub(1).and_then(|k| func.params[k].default.as_ref()).map(|d| &d.kind) {
                    if let Some(message) = crate::provide::missing(p).filter(|_| p.otherwise.is_none()) {
                        return Err(CompileError::new(format!("{message}, which parameter `{}` of `{name}` needs", func.params[end - 1].shown()), func.params[end - 1].span));
                    }
                    end -= 1;
                }
                let params = &func.params[usize::from(own)..end];
                let ty = Type::Fn(params.iter().map(|p| p.ty.clone()).collect(), Box::new(func.ret.clone()));
                if place != ty && !list_widens(&place, &ty) {
                    let what = if own { format!("`{name}` without its struct is a `{ty}`") } else { format!("`{name}` is a `{ty}`") };
                    return Err(CompileError::new(format!("`@{shown}` goes on a function of type `{place}`, but {what}"), a.span));
                }
                // `Fn<..., Request, Reply>`: the parameters under `...` are
                // those the annotation's arguments name.
                // (Core's `annotation` and `deprecated` go on any function.)
                let Type::Fn(ps, _) = &place else { continue };
                let rest_at = ps.iter().position(|p| *p == Type::Rest);
                if tabled && own && !core {
                    let at = |k| Expr::new(k, a.span);
                    let (before, holes, after) = match rest_at {
                        Some(i) => {
                            let after = ps.len() - i - 1;
                            let under = &params[i..params.len() - after];
                            let holes = under.iter().map(|p| at(ExprKind::Tuple(vec![at(ExprKind::Str(p.shown().to_string())), at(ExprKind::Atom(if p.ty == Type::Int { "int" } else { "string" }.into()))]))).collect();
                            (i, holes, after)
                        }
                        None => (params.len(), Vec::new(), 0),
                    };
                    let kind = at(ExprKind::Tuple(vec![
                        at(ExprKind::Atom("function".into())),
                        at(ExprKind::Int(before.to_string())),
                        at(ExprKind::List(holes)),
                        at(ExprKind::Int(after.to_string())),
                        at(ExprKind::Bool(rest_at.is_some())),
                    ]));
                    table.push(entry(name, kind));
                }
                if core {
                    continue;
                }
                let mut named: Vec<(String, Span)> = Vec::new();
                a.args.iter().for_each(|x| named_params(x, &mut named));
                let Some(at) = rest_at else {
                    let Some((n, span)) = named.first() else { continue };
                    return Err(CompileError::new(format!("`@{shown}` cannot name parameter `{n}`: it goes on a `{place}`, and only parameters under a `...` there come from the annotation"), *span));
                };
                let under = &params[at..params.len() - (ps.len() - at - 1)];
                for (i, (n, span)) in named.iter().enumerate() {
                    if !under.iter().any(|p| p.shown() == n) {
                        return Err(CompileError::new(format!("`@{shown}` cannot name `{n}`: only the parameters under the `...` of `{place}` come from the annotation"), *span));
                    }
                    if named[..i].iter().any(|(m, _)| m == n) {
                        return Err(CompileError::new(format!("`@{shown}` names parameter `{n}` twice: its value comes from one place"), *span));
                    }
                }
                for p in under {
                    let pname = p.shown();
                    if !named.iter().any(|(n, _)| n == pname) {
                        return Err(CompileError::new(
                            format!("parameter `{pname}` of `{name}` is not in `@{shown}`: write `${{{pname}}}` in its text, where the value comes from"),
                            a.span,
                        ));
                    }
                    if !matches!(p.ty, Type::String | Type::Int) {
                        return Err(CompileError::new(
                            format!("parameter `{pname}` of `{name}` comes from the text of `@{shown}`, so it is a `string` or an `int`, not a `{}`", p.ty),
                            p.span,
                        ));
                    }
                }
            }
        }
    }
    // The types are right: what computing the annotations showed.
    if let Some(problem) = module.annotations.iter().find_map(|a| a.problem.clone()) {
        return Err(problem);
    }
    check_json_keys(module)?;
    Ok(table)
}

/// `@validates(min, max)`: on a `pure` function that takes what those
/// annotations of the module take, and gives a `Result<void, string>`.
fn check_validates(module: &Module, a: &Annotation, sigs: &Interface) -> Result<()> {
    let AnnotationTarget::Function(name) = &a.target else {
        return Err(CompileError::new("`@validates` goes on a function, not on a field", a.span));
    };
    let Some(func) = module.functions.iter().find(|g| g.name == *name) else { return Ok(()) };
    let name = crate::arity::plain(name);
    if a.args.is_empty() {
        return Err(CompileError::new("`@validates` names the annotations whose arguments the function gets: `@validates(min, max)`", a.span));
    }
    let mut params: Vec<Type> = Vec::new();
    let mut names: Vec<&str> = Vec::new();
    for x in &a.args {
        let ExprKind::Var(n) = &x.kind else {
            return Err(CompileError::new("`@validates` takes the names of annotations of this module: `@validates(min, max)`", x.span));
        };
        let Some(sig) = sigs.get(n.as_str()).filter(|s| s.annotation.is_some()) else {
            return Err(CompileError::new(format!("`{n}` is not an annotation of this module: `@validates` takes the names of its functions marked `@annotation<...>`"), x.span));
        };
        if !sig.arities.is_empty() {
            return Err(CompileError::new(format!("this module has several functions `{n}`, so `@validates` cannot name one"), x.span));
        }
        if names.contains(&n.as_str()) {
            return Err(CompileError::new(format!("`@validates` names `{n}` twice"), x.span));
        }
        names.push(n);
        params.extend(sig.params.iter().cloned());
    }
    let wrong = |what: String| Err(CompileError::new(format!("`{name}` validates annotations when compiling, so it {what}"), a.span));
    if !func.pure && !func.portable {
        return wrong(format!("is `pure`: `pure function {name}`"));
    }
    if !func.type_params.is_empty() {
        return wrong("has no type parameters".into());
    }
    let own: Vec<Type> = func.params.iter().map(|p| p.ty.clone()).collect();
    let shown = |ts: &[Type]| ts.iter().map(|t| format!("`{t}`")).collect::<Vec<_>>().join(", ");
    if own != params {
        let theirs = if params.is_empty() { "nothing".to_string() } else { shown(&params) };
        return wrong(format!("takes the arguments of {}: {theirs}", names.iter().map(|n| format!("`@{n}`")).collect::<Vec<_>>().join(" and ")));
    }
    let result = |ts: &[Type]| ts.len() == 2 && ts.contains(&Type::AtomLit("ok".into())) && ts.contains(&Type::Tuple(vec![Type::AtomLit("error".into()), Type::String]));
    if !matches!(&func.ret, Type::Union(ts) if result(ts)) {
        return wrong(format!("gives `Ok()`, or an `Error` with what is wrong: `Result<void, string>`, not `{}`", func.ret));
    }
    Ok(())
}

/// Checks the module's constants, used or not, and gives each its type.
fn check_consts(module: &mut Module, sigs: &Interface, others: &Interfaces) -> Result<()> {
    let mut consts = std::mem::take(&mut module.consts);
    for c in consts.iter_mut() {
        let ctx = FnCtx {
            sigs,
            others,
            module: &module.name,
            ret: Type::Void,
            name: &c.name,
            pure: false,
            portable: false,
            try_ok: std::cell::Cell::new(true),
            unchecked: Default::default(),
            receives: None,
            server_self: None,
            spawning: std::cell::Cell::new(false),
            in_lambda: false,
            spawned: false,
            test_code: false,
            in_defer: std::cell::Cell::new(false),
            in_for: std::cell::Cell::new(0),
            loops: Default::default(),
            infer: None,
            pipe: Default::default(),
            want: Default::default(),
            clauses: None,
            explicit: Default::default(),
        };
        let t = ctx.expr(&mut c.value, &Scopes::new())?;
        if c.export {
            let mut names = Vec::new();
            struct_names(&t, &mut names);
            if let Some(n) = names.iter().find(|n| module.private_structs.iter().any(|s| format!("{}.{s}", module.name) == **n)) {
                let short = n.rsplit('.').next().unwrap_or(n);
                return Err(CompileError::new(
                    format!("struct `{short}` is private to module `{}`, so exported constant `{}` cannot use it (declare the struct outside the module to share it)", module.name, c.name),
                    c.span,
                ));
            }
        }
        record(&c.name, c.span, &t);
        c.ty = Some(t);
    }
    module.consts = consts;
    Ok(())
}

/// Whether two constants (parameter defaults) are written the same.
fn same_constant(a: &Expr, b: &Expr) -> bool {
    match (&a.kind, &b.kind) {
        (ExprKind::Typed(x, _), _) => same_constant(x, b),
        (_, ExprKind::Typed(y, _)) => same_constant(a, y),
        (ExprKind::Int(x), ExprKind::Int(y)) | (ExprKind::Float(x), ExprKind::Float(y)) | (ExprKind::Str(x), ExprKind::Str(y)) | (ExprKind::Atom(x), ExprKind::Atom(y)) => {
            x.replace('_', "") == y.replace('_', "")
        }
        (ExprKind::Bool(x), ExprKind::Bool(y)) => x == y,
        (ExprKind::Provided(x), ExprKind::Provided(y)) => {
            x.name == y.name
                && match (&x.otherwise, &y.otherwise) {
                    (None, None) => true,
                    (Some(x), Some(y)) => same_constant(x, y),
                    _ => false,
                }
        }
        (ExprKind::Unary(UnOp::Neg, x), ExprKind::Unary(UnOp::Neg, y)) => same_constant(x, y),
        (ExprKind::List(xs), ExprKind::List(ys)) | (ExprKind::Tuple(xs), ExprKind::Tuple(ys)) => xs.len() == ys.len() && xs.iter().zip(ys).all(|(x, y)| same_constant(x, y)),
        (ExprKind::Map(xs), ExprKind::Map(ys)) => xs.len() == ys.len() && xs.iter().zip(ys).all(|((a, b), (c, d))| same_constant(a, c) && same_constant(b, d)),
        _ => false,
    }
}

/// Functions that no exported function can reach: not exported, and only
/// called (if at all) by other such functions. The compiler leaves them out of
/// the output.
pub fn unused_functions(module: &Module) -> Vec<&Function> {
    let mut by_name: HashMap<&str, Vec<&Function>> = HashMap::new();
    for f in &module.functions {
        by_name.entry(f.name.as_str()).or_default().push(f);
        // Before the types are checked a call says only the plain name.
        if crate::arity::is_named(&f.name) {
            by_name.entry(crate::arity::plain(&f.name)).or_default().push(f);
        }
    }
    let mut reached: std::collections::HashSet<&str> = std::collections::HashSet::new();
    // A server's handlers and `init`, an extern server's `start`, and a
    // supervisor's children, run without a call in the file.
    let mut stack: Vec<&Function> = module
        .functions
        .iter()
        .filter(|f| {
            f.visibility == Visibility::Export
                || f.handler.is_some()
                || (module.server && (f.name == "init" || f.name == "terminate"))
                || (module.extern_server && f.name == "start")
                || f.name.starts_with("child@")
                || f.name.starts_with("migrate@")
                || module.tests.blocks.iter().any(|t| t.function == f.name)
        })
        .collect();
    while let Some(f) = stack.pop() {
        if !reached.insert(f.name.as_str()) {
            continue;
        }
        let mut calls = Vec::new();
        f.body.iter().for_each(|s| local_calls_stmt(s, &module.name, &mut calls));
        for name in calls {
            stack.extend(by_name.get(name.as_str()).into_iter().flatten());
        }
    }
    module.functions.iter().filter(|f| !reached.contains(f.name.as_str())).collect()
}

/// The functions `names` call, themselves included, as far as they go.
fn reached_from(module: &Module, names: &[String]) -> std::collections::HashSet<String> {
    let mut reached = std::collections::HashSet::new();
    let mut stack: Vec<String> = names.to_vec();
    while let Some(name) = stack.pop() {
        if !crate::arity::is_named(&name) {
            stack.extend(module.functions.iter().filter(|f| crate::arity::is_named(&f.name) && crate::arity::plain(&f.name) == name).map(|f| f.name.clone()));
        }
        let Some(f) = module.functions.iter().find(|f| f.name == name) else { continue };
        if !reached.insert(name) {
            continue;
        }
        let mut calls = Vec::new();
        f.body.iter().for_each(|s| local_calls_stmt(s, &module.name, &mut calls));
        stack.extend(calls);
    }
    reached
}

/// Warnings for a (parsed or checked) file, given by its first declaration
/// (as [`crate::check_file`] returns it, with the others in `structs`):
/// unused functions, unused `use` lines, and declared extern functions that
/// are neither exported nor called in the file.
pub fn warnings(module: &Module) -> Vec<Warning> {
    warnings_without(module, &[])
}

/// [`warnings`] in a project whose potion.toml turns `off` some of them.
pub fn warnings_without(module: &Module, off: &[Lint]) -> Vec<Warning> {
    let siblings: Vec<&Module> = module.structs.iter().collect();
    let mut out = file_warnings(module, &siblings);
    out.extend(module.notes.iter().cloned());
    for s in &module.structs {
        out.extend(declaration_warnings(s));
    }
    let allows: Vec<crate::allow::Allow> = std::iter::once(module).chain(&module.structs).flat_map(|m| m.allows.clone()).collect();
    crate::allow::apply(&mut [&mut out], &allows, off, false);
    out
}

/// [`warnings`] for a file's first declaration, with the file's other
/// declarations (whose calls count for the file's extern declarations).
pub fn file_warnings(module: &Module, siblings: &[&Module]) -> Vec<Warning> {
    let mut out = declaration_warnings(module);
    file_level_warnings(module, siblings, &mut out);
    out
}

/// A topic whose crash can stop its supervisor: under `#one_for_one` (also
/// the default), or under `#rest_for_one` after other children, the
/// members end with the topic and each one counts as a restart.
fn topic_warnings(module: &Module, out: &mut Vec<Warning>) {
    let Some(sup) = &module.supervisor else { return };
    for (i, c) in sup.children.iter().enumerate().filter(|(_, c)| c.topic.is_some()) {
        let alone = sup.children.len() == 1;
        let risky = match sup.strategy.as_str() {
            "one_for_one" => !alone,
            "rest_for_one" => i > 0,
            _ => false,
        };
        if !risky {
            continue;
        }
        let why = if sup.strategy == "one_for_one" {
            "restarts its children one by one (`#one_for_one`, also the default)".to_string()
        } else {
            "lists children before it, which `#rest_for_one` restarts one by one".to_string()
        };
        out.push(Warning::new(Lint::TopicOrder,
            format!(
                "topic `{}`: supervisor `{}` {why}. When the topic ends, its members end too, and each one counts as a restart: more than {} stop `{}`. List the topic first and write `supervisor {}(strategy: #rest_for_one)`",
                c.name, module.name, sup.max_restarts, module.name, module.name
            ),
            c.span,
        ));
    }
}

/// Whether a value of the type says that something failed: `(#error, ...)` or
/// `#error`, alone or as a member of a union, as in `Result<T, E>`.
fn can_be_error(ty: &Type) -> bool {
    let error = |t: &Type| matches!(t, Type::AtomLit(a) if a == "error");
    ty.members().iter().any(|m| error(m) || matches!(m, Type::Tuple(ts) if ts.first().is_some_and(error)))
}

/// The warnings of one declaration: unused functions and unused struct results.
pub fn declaration_warnings(module: &Module) -> Vec<Warning> {
    let mut out: Vec<Warning> = module.lints.clone();
    for &span in &module.docs.stray {
        out.push(Warning::new(Lint::StrayDoc,
            "`///` documents the module, struct, server, supervisor, interface, function, `type`, `pattern` or constant right below it, and there is none here: write `//` for a comment",
            span,
        ));
    }
    out.extend(module.docs.deep.iter().map(|&(kind, span)| crate::nesting::warning(kind, span)));
    topic_warnings(module, &mut out);
    for a in module.annotations.iter().filter(|a| a.name == crate::allow::IN_CALLERS) {
        let AnnotationTarget::Function(name) = &a.target else { continue };
        if module.functions.iter().any(|f| f.name == *name && f.ret == Type::Void) {
            out.push(Warning::new(Lint::UnusedAllow, format!("`{}` returns nothing its callers could leave unused: leave this `@Allow` out", crate::arity::plain(name)), a.span));
        }
    }
    // Functions only the (left out) test files call.
    let for_tests = reached_from(module, &module.tests.used);
    // And those the compiler calls, to validate annotations.
    let validators: Vec<String> = module
        .annotations
        .iter()
        .filter(|a| crate::consts::validates(module, a))
        .filter_map(|a| if let AnnotationTarget::Function(n) = &a.target { Some(n.clone()) } else { None })
        .collect();
    let for_compiler = reached_from(module, &validators);
    out.extend(unused_functions(module)
        .into_iter()
        // The Potion body of an `extern rust` function is there when needed,
        // and an entry of a `provide` block for what is left out elsewhere.
        .filter(|f| !crate::provide::is_block(&module.name) && !f.name.starts_with(EXTERN_BODY_PREFIX) && !for_tests.contains(&f.name) && !for_compiler.contains(&f.name))
        .map(|f| {
            Warning::new(Lint::UnusedFunction,
                format!("function `{}` is never used (it is not exported and no exported function calls it); it is left out of the output", f.name),
                f.span,
            )
        }));
    for c in module.consts.iter().filter(|c| !c.used && !module.tests.used.contains(&c.name)) {
        out.push(Warning::new(Lint::UnusedConst, format!("constant `{}` is never used (it is not exported)", c.name), c.span));
    }
    // An expression whose value is left where it is (`cleanup`: by a `defer`).
    fn unused_result(expr: &Expr, span: Span, cleanup: bool, quiet: &[Span], out: &mut Vec<Warning>) {
        // A `match` as a statement leaves its arms' values.
        if let ExprKind::Match(_, arms) = &expr.kind {
            for a in arms {
                if let ArmBody::Expr(e) = &a.body {
                    unused_result(e, e.span, cleanup, quiet, out);
                }
            }
            return;
        }
        let Some(ty) = expr.ty.as_ref().filter(|_| !quiet.contains(&expr.span)) else { return };
        let message = if let Type::Struct(name, _) = ty {
            format!("this `{name}` is not used: a call does not change a struct, it gives a new one (write `let x = ...;`)")
        } else if ty.is_kind("task") {
            "the result of this task is never asked for: to run work without waiting for it, use `spawn { ... }`".into()
        } else if matches!(ty, Type::Native(n, _) if n == "stream") {
            "this stream is thrown away, so nothing runs: a stream only makes its elements when it is run (`Stream.each`, `Stream.to_list`, `for`)".into()
        } else if can_be_error(ty) && !cleanup {
            "this can be an error, and nothing looks at it: handle it (`match`, `?`), or write `const _ = ...;` if it does not matter".into()
        } else {
            return;
        };
        out.push(Warning::new(Lint::UnusedResult, message, span));
    }
    fn unused_results(stmts: &[Stmt], quiet: &[Span], out: &mut Vec<Warning>) {
        for s in stmts {
            match s {
                Stmt::Expr { expr, span } => unused_result(expr, *span, false, quiet, out),
                // `defer close(f);` has nowhere to give an error to.
                Stmt::Defer { body, .. } => {
                    if let [Stmt::Expr { expr, span }] = body.as_slice() {
                        unused_result(expr, *span, true, quiet, out);
                        for b in body[0].blocks() {
                            unused_results(b, quiet, out);
                        }
                        continue;
                    }
                }
                _ => {}
            }
            for b in s.blocks() {
                unused_results(b, quiet, out);
            }
        }
    }
    for f in &module.functions {
        unused_results(&f.body, &module.quiet, &mut out);
        loop_warnings(&f.body, &mut out);
        growing_lists(&f.body, &mut out);
        // A `call` that returns only its reply keeps the state it got.
        let mut skip = None;
        if let (Some(crate::ast::Handler::Call { .. }), Some(state)) = (&f.handler, f.params.first()) {
            let (reply, gives) = f.call_reply(&module.name);
            if gives == crate::ast::Gives::Later {
                if let Some(span) = assigns(&f.body, &state.name) {
                    let short = module.name.rsplit('.').next().unwrap_or(&module.name);
                    let st = &state.name;
                    out.push(Warning::new(Lint::LostChange,
                        format!("`{}` returns nothing, so assigning `{st}` does not change the server's state: return the new state, with the type `{short}` and `return {st};`", crate::arity::plain(&f.name)),
                        span,
                    ));
                    skip = Some(st.as_str());
                }
            }
            if gives == crate::ast::Gives::Reply {
                if let Some(span) = assigns(&f.body, &state.name) {
                    let short = module.name.rsplit('.').next().unwrap_or(&module.name);
                    let st = &state.name;
                    out.push(Warning::new(Lint::LostChange,
                        format!(
                            "`{}` returns only its reply, so assigning `{st}` does not change the server's state: return the new state too, with the type `({reply}, {short})` and `return (..., {st});`",
                            f.name
                        ),
                        span,
                    ));
                    skip = Some(st.as_str());
                }
            }
        }
        let names: Vec<(String, bool)> = f.params.iter().filter(|p| Some(p.name.as_str()) != skip).map(|p| (p.name.clone(), true)).collect();
        lost_changes(&f.body, names, &mut out);
        defer_at_end(&f.body, &mut out);
    }
    // A server waiting on a `call` to a server of its own type: if it is
    // itself, it never answers.
    fn own_calls(e: &Expr, me: &str, out: &mut Vec<Warning>) {
        if let ExprKind::ServerCall(_, s, f, _, Some(_)) = &e.kind {
            if s == me {
                out.push(Warning::new(Lint::CallToSelf,
                    format!("`{f}` is a `call` of this server's own type: if this is the same server, it waits for itself and the call times out (use a `cast`, or call the function directly)"),
                    e.span,
                ));
            }
        }
        e.children().into_iter().for_each(|c| own_calls(c, me, out));
    }
    fn own_calls_stmt(s: &Stmt, me: &str, out: &mut Vec<Warning>) {
        s.exprs().into_iter().for_each(|e| own_calls(e, me, out));
        s.blocks().into_iter().flatten().for_each(|s| own_calls_stmt(s, me, out));
    }
    if module.server {
        // (The test part runs in the tests' processes.)
        for f in module.functions.iter().filter(|f| (f.handler.is_some() || f.visibility != Visibility::Export) && module.tests.part != Some(f.span.file)) {
            f.body.iter().for_each(|s| own_calls_stmt(s, &module.name, &mut out));
        }
    }
    out
}

fn file_level_warnings(module: &Module, siblings: &[&Module], out: &mut Vec<Warning>) {
    for u in &module.uses {
        if let (Some(alias), false) = (&u.rename, u.used) {
            if u.known {
                out.push(Warning::new(Lint::UnusedUse, format!("`use {} as {alias}` is never used", u.path), u.span));
            } else {
                out.push(Warning::new(Lint::UnknownUse, format!("`use {} as {alias}`: no module in the project is `{}` or in it", u.path, u.path), u.span));
            }
        } else if u.rename.is_some() {
        } else if let Some((function, alias)) = &u.function {
            if !u.used {
                let line = if function == alias { format!("{}.{function}", u.path) } else { format!("{}.{function} as {alias}", u.path) };
                out.push(Warning::new(Lint::UnusedUse, format!("`use {line}` is never used"), u.span));
            }
        } else if !u.known {
            out.push(Warning::new(Lint::UnknownUse, format!("`use {}`: no module in the project is in namespace `{}`", u.path, u.path), u.span));
        } else if !u.used {
            out.push(Warning::new(Lint::UnusedUse, format!("`use {}` is never used", u.path), u.span));
        }
    }
    let mut called: Vec<(String, String)> = Vec::new();
    for f in std::iter::once(module).chain(siblings.iter().copied()).flat_map(|m| &m.functions) {
        f.body.iter().for_each(|s| extern_calls_stmt(s, &mut called));
    }
    for ext in &module.externs {
        // A Rust call keeps the Rust path as its module.
        let beam = if ext.rust { ext.target.clone() } else { ext.beam_name() };
        for f in ext.functions.iter().filter(|f| !f.export) {
            let used = called.iter().any(|(m, g)| (m == &ext.name && g == &f.name) || (m == &beam && g == &f.target));
            if !used {
                out.push(Warning::new(Lint::UnusedExtern,
                    format!("extern function `{}.{}` is declared but never called in this file", ext.name, f.name),
                    f.span,
                ));
            }
        }
    }
}

/// Every `Module.function` call (Potion name before type checking, BEAM module
/// name after), for the unused-extern warning.
fn extern_calls_stmt(s: &Stmt, out: &mut Vec<(String, String)>) {
    s.exprs().into_iter().for_each(|e| extern_calls_expr(e, out));
    s.blocks().into_iter().flatten().for_each(|s| extern_calls_stmt(s, out));
}

fn extern_calls_expr(e: &Expr, out: &mut Vec<(String, String)>) {
    match &e.kind {
        ExprKind::RemoteCall(m, f, _) | ExprKind::FnRef(m, f) => out.push((m.clone(), f.clone())),
        ExprKind::ExternCall(c) => out.push((c.module.clone(), c.function.clone())),
        _ => {}
    }
    e.children().into_iter().for_each(|a| extern_calls_expr(a, out));
}

pub fn local_calls_stmt(s: &Stmt, module: &str, out: &mut Vec<String>) {
    s.exprs().into_iter().for_each(|e| local_calls_expr(e, module, out));
    s.blocks().into_iter().flatten().for_each(|s| local_calls_stmt(s, module, out));
}

fn local_calls_expr(e: &Expr, module: &str, out: &mut Vec<String>) {
    match &e.kind {
        ExprKind::Call(name, _) => out.push(name.clone()),
        // A Rust function whose Potion body may run.
        ExprKind::ExternCall(ExternCall { rust: Some(decl), .. }) => out.extend(decl.body.clone()),
        // `Self.f()` before type checking rewrites it to a local call.
        ExprKind::RemoteCall(m, name, _) if m == module => out.push(name.clone()),
        _ => {}
    }
    e.children().into_iter().for_each(|a| local_calls_expr(a, module, out));
}

#[derive(Clone)]
struct Scopes {
    stack: Vec<HashMap<String, Type>>,
    /// For each level of `stack`: how its `let`s, `const`s and parameters
    /// were declared. A name bound by a pattern (`match`, `for`) has none:
    /// it cannot be assigned.
    kinds: Vec<HashMap<String, Kind>>,
    /// Levels below this one are outside the lambda being checked.
    floor: usize,
    /// What is known here about variables, and fields and keys of them,
    /// beyond the type they were declared with (see [`Fact`]). Statements
    /// change nothing else in the scopes around them.
    facts: Facts,
}

/// What is known at one point of the code.
#[derive(Clone, Default)]
struct Facts {
    /// The narrowed places: one without an entry has its declared type.
    places: HashMap<Place, Fact>,
    /// Keys known to be in their map: `m["tea"]` can be read.
    keys: HashSet<Place>,
    /// Pairs of keys known to differ (`a != b`), each in both orders: what
    /// is put at one leaves the value at the other as it is.
    apart: HashSet<(Step, Step)>,
    /// Keys known to be there until the map around them may have been
    /// replaced, as the two keys may be the same: only for the error.
    lost: HashMap<Place, (Step, Step)>,
    /// A check above can never go this way (`port != #none` right after
    /// `port = #none;`): this point says nothing about the code after it.
    never: bool,
}

/// A variable (`port`), or a part of one reached by field names and keys
/// (`user.email`, `m["tea"]`, `m[key]`).
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
struct Place {
    /// The level that declares the variable.
    level: usize,
    name: String,
    steps: Vec<Step>,
}

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
enum Step {
    /// A field, or a key written as a literal (its text).
    Key(String),
    /// The value of a variable: its level and name.
    Var(usize, String),
    /// Some key (only in what an assignment changes).
    Any,
}

impl Step {
    /// Whether the two are never the same key.
    fn apart(&self, other: &Step) -> bool {
        matches!((self, other), (Step::Key(a), Step::Key(b)) if a != b)
    }

    fn is_var(&self, level: usize, name: &str) -> bool {
        matches!(self, Step::Var(l, n) if *l == level && n == name)
    }

    /// The key as it is written, `"tea"` or `name`.
    fn written(&self) -> &str {
        match self {
            Step::Key(k) => k,
            Step::Var(_, n) => n,
            Step::Any => "...",
        }
    }
}

/// The first keys of two paths that are written differently: the paths lead
/// to one place only if these are the same.
fn first_unlike(a: &[Step], b: &[Step]) -> Option<(Step, Step)> {
    let (x, y) = a.iter().zip(b).find(|(x, y)| x != y)?;
    (*x != Step::Any && *y != Step::Any).then(|| (x.clone(), y.clone()))
}

/// What a check or an assignment told about a place of a union type: `now`
/// holds the members it can still be. It can be given any `declared` value.
#[derive(Clone, PartialEq, Debug)]
struct Fact {
    now: Type,
    declared: Type,
}

/// `facts` where two ways through the code meet: a place is what it is on
/// one of them.
fn join_facts(facts: &mut Facts, other: &Facts) {
    if other.never {
        return;
    }
    if facts.never {
        *facts = other.clone();
        return;
    }
    facts.keys.retain(|k| other.keys.contains(k));
    facts.apart.retain(|k| other.apart.contains(k));
    facts.lost.extend(other.lost.iter().map(|(p, k)| (p.clone(), k.clone())));
    facts.places.retain(|place, fact| {
        let Some(o) = other.places.get(place) else { return false };
        match Type::union(vec![fact.now.clone(), o.now.clone()]) {
            Ok(t) if t.members().len() < fact.declared.members().len() => {
                fact.now = t;
                true
            }
            _ => false,
        }
    });
}

/// The members of union `t` that `keep` takes, as a type; `None` when that
/// is all of them, or none (code that never runs keeps the type), or `t` is
/// no union.
fn only_members(t: &Type, keep: &dyn Fn(&Type) -> bool) -> Option<Type> {
    let Type::Union(parts) = t.unfold() else { return None };
    let mut left = Vec::new();
    let mut dropped = false;
    for part in parts {
        let members = part.members();
        let kept: Vec<Type> = members.iter().filter(|m| keep(m)).cloned().collect();
        if kept.len() == members.len() {
            // (A recursive type stays under its name.)
            left.push(part);
        } else {
            dropped = true;
            left.extend(kept);
        }
    }
    if !dropped || left.is_empty() {
        return None;
    }
    Type::union(left).ok()
}

/// The text of a key that is a literal, or `None`.
fn key_text(k: &Expr) -> Option<String> {
    match &k.kind {
        ExprKind::Atom(a) => Some(format!("#{a}")),
        ExprKind::Bool(b) => Some(format!("#{b}")),
        ExprKind::Str(t) => Some(format!("{t:?}")),
        ExprKind::Int(n) => Some(n.trim_start_matches('0').to_string()),
        ExprKind::Tuple(xs) => Some(format!("({})", xs.iter().map(key_text).collect::<Option<Vec<_>>>()?.join(", "))),
        _ => None,
    }
}

/// For the value of `user.address.city = "Lund";` (`{...user, address:
/// {...user.address, city: "Lund"}}`): the keys from variable `name` to the
/// part assigned, that part as it is read, and its new value.
fn assigned_part<'e>(name: &str, value: &'e Expr) -> (Vec<&'e Expr>, Expr, &'e Expr) {
    let same_key = |a: &Expr, b: &Expr| match (&a.kind, &b.kind) {
        (ExprKind::Var(x), ExprKind::Var(y)) => x == y,
        _ => key_text(a).is_some() && key_text(a) == key_text(b),
    };
    fn same(a: &Expr, b: &Expr, same_key: &dyn Fn(&Expr, &Expr) -> bool) -> bool {
        match (&a.kind, &b.kind) {
            (ExprKind::Unchecked(x, _), _) => same(x, b, same_key),
            (ExprKind::Var(x), ExprKind::Var(y)) => x == y,
            (ExprKind::Field(x, f), ExprKind::Field(y, g)) => f == g && same(x, y, same_key),
            (ExprKind::Index(x, k), ExprKind::Index(y, l)) => same_key(k, l) && same(x, y, same_key),
            _ => false,
        }
    }
    let mut read = Expr::new(ExprKind::Var(name.to_string()), value.span);
    let mut keys = Vec::new();
    let mut e = value;
    loop {
        match &e.kind {
            // `m[next()] = 1`: the key is named first.
            ExprKind::Match(_, arms) if arms.len() == 1 && matches!(&arms[0].pattern, Pattern::Name(n, _) if n.starts_with("key@")) => match &arms[0].body {
                ArmBody::Expr(b) => e = b,
                ArmBody::Block(_) => break,
            },
            ExprKind::MapUpdate(base, entries) if entries.len() == 1 && same(base, &read, &same_key) => {
                let (k, v) = &entries[0];
                keys.push(k);
                let step = match &k.kind {
                    ExprKind::Atom(f) => ExprKind::Field(Box::new(read), f.clone()),
                    _ => ExprKind::Index(Box::new(read), Box::new(k.clone())),
                };
                read = Expr::new(step, k.span);
                e = v;
            }
            _ => break,
        }
    }
    (keys, read, e)
}

/// The type of a checked value before it was widened to the type expected
/// where it is: for a `match` or `c ? a : b`, what its arms give.
fn given_type(e: &Expr) -> Option<Type> {
    let parts: Vec<&Expr> = match &e.kind {
        ExprKind::Match(_, arms) => arms.iter().filter_map(|a| if let ArmBody::Expr(b) = &a.body { Some(b) } else { None }).collect(),
        ExprKind::Cond(_, a, b) => vec![a, b],
        _ => return e.ty.clone(),
    };
    let types: Option<Vec<Type>> = parts.into_iter().filter(|p| !p.raises()).map(given_type).collect();
    match types {
        Some(ts) if !ts.is_empty() => Type::union(ts).ok(),
        _ => e.ty.clone(),
    }
}

/// Whether condition `c` may tell something about a variable: it compares
/// with an atom, compares two keys, asks for a key, or reads one with
/// `unchecked`.
fn compares_atom(c: &Expr) -> bool {
    match &c.kind {
        _ if key_asked(c).is_some() => true,
        ExprKind::Unary(UnOp::Not, x) => compares_atom(x),
        ExprKind::Binary(BinOp::And | BinOp::Or, a, b) => compares_atom(a) || compares_atom(b),
        ExprKind::Binary(BinOp::Eq | BinOp::Ne, a, b) if matches!(a.kind, ExprKind::Atom(_)) != matches!(b.kind, ExprKind::Atom(_)) => true,
        ExprKind::Binary(BinOp::Eq | BinOp::Ne, a, b) if is_key(a) && is_key(b) => true,
        _ => has_unchecked(c),
    }
}

/// Whether `e` can be a key that is followed: a variable or a literal.
fn is_key(e: &Expr) -> bool {
    matches!(e.kind, ExprKind::Var(_) | ExprKind::AsConst(_)) || key_text(e).is_some()
}

/// The map and the key of `Map.has_key(m, key)`, also `m |>
/// Map.has_key(key)` and, by a `use` line, `has_key(m, key)`.
fn key_asked(c: &Expr) -> Option<(&Expr, &Expr)> {
    let (call, piped) = match &c.kind {
        ExprKind::Pipe(m, call) => (&**call, Some(&**m)),
        _ => (c, None),
    };
    let args = match &call.kind {
        ExprKind::RemoteCall(m, f, args) if m == "Map" && f == "has_key" => args,
        ExprKind::Call(f, args) if f == "has_key" => args,
        _ => return None,
    };
    match (args.as_slice(), piped) {
        ([m, k], None) => Some((m, k)),
        ([k], Some(m)) => Some((m, k)),
        _ => None,
    }
}

/// Moves the `unchecked` of `unchecked m[key].total()` to the read whose
/// function is called; `false` if there is no read.
fn mark_receiver(e: &mut Expr) -> bool {
    match &mut e.kind {
        ExprKind::MethodCall(t, ..) | ExprKind::TypeArgs(t, _) => mark_receiver(t),
        ExprKind::Field(..) | ExprKind::Index(..) => {
            let read = std::mem::replace(e, Expr::new(ExprKind::Bool(false), e.span));
            *e = Expr::new(ExprKind::Unchecked(Box::new(read), true), e.span);
            true
        }
        _ => false,
    }
}

/// Element `i` of a tuple, in a path of keys (no key is written so).
fn element(i: usize) -> Step {
    Step::Key(format!("@{i}"))
}

fn has_map_pattern(p: &Pattern) -> bool {
    matches!(p, Pattern::Map(..)) || p.children().into_iter().any(has_map_pattern)
}

fn has_unchecked(e: &Expr) -> bool {
    matches!(e.kind, ExprKind::Unchecked(..)) || (!matches!(e.kind, ExprKind::Lambda(_) | ExprKind::SpawnBlock(..)) && e.children().into_iter().any(has_unchecked))
}

/// How the error of a key that may be missing starts.
const UNKNOWN_KEY: &str = "nothing here says that the map has this key";

/// The key reads marked `unchecked` that `e` surely does when it is
/// evaluated.
fn unchecked_reads<'e>(e: &'e Expr, out: &mut Vec<&'e Expr>) {
    match &e.kind {
        ExprKind::Unchecked(inner, _) => {
            let mut at = &**inner;
            while let ExprKind::MethodCall(t, ..) | ExprKind::TypeArgs(t, _) = &at.kind {
                at = t;
            }
            while let ExprKind::Field(t, _) | ExprKind::Index(t, _) = &at.kind {
                out.push(at);
                at = t;
            }
            unchecked_reads(at, out);
        }
        ExprKind::Binary(BinOp::And | BinOp::Or, a, _) | ExprKind::Default(a, _) | ExprKind::Cond(a, _, _) | ExprKind::Match(a, _) => unchecked_reads(a, out),
        ExprKind::Lambda(_) | ExprKind::SpawnBlock(..) | ExprKind::For(_) | ExprKind::TryCatch(_) => {}
        _ => e.children().into_iter().for_each(|c| unchecked_reads(c, out)),
    }
}

/// The assignments in `stmts`, also in the blocks in them: the variable,
/// and the value where only a part of it changes.
fn assignments<'e>(stmts: &'e [Stmt], out: &mut Vec<(&'e str, Option<&'e Expr>)>) {
    fn in_expr<'e>(e: &'e Expr, out: &mut Vec<(&'e str, Option<&'e Expr>)>) {
        e.blocks().into_iter().for_each(|b| assignments(b, out));
        e.children().into_iter().for_each(|c| in_expr(c, out));
    }
    for s in stmts {
        if let Stmt::Assign { name, value, path, .. } = s {
            out.push((name, path.then_some(value)));
        }
        s.blocks().into_iter().for_each(|b| assignments(b, out));
        s.exprs().into_iter().for_each(|e| in_expr(e, out));
    }
}

/// How a variable was declared.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Kind {
    /// `let`, or a parameter: may be assigned. The binding's id.
    Var(u32),
    Const,
}

thread_local! {
    /// How many union members the pattern being checked is inside: there a
    /// part that fits no member drops that member, instead of an error.
    static IN_MEMBER: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

thread_local! {
    static BINDING_IDS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

fn next_binding() -> u32 {
    BINDING_IDS.with(|c| {
        c.set(c.get() + 1);
        c.get()
    })
}

/// The type a name was bound with: a parameter, a `let`, or a name in a
/// `let` or `match` pattern (with the type narrowed by the pattern). For a
/// plain `let x = ...;` the span is the statement's (its `let`); otherwise
/// it is the name's.
#[derive(Debug, Clone)]
pub struct BindingType {
    pub name: String,
    pub span: Span,
    pub ty: Type,
}

thread_local! {
    static BINDINGS: std::cell::RefCell<Option<Vec<BindingType>>> = const { std::cell::RefCell::new(None) };
    static PICKS: std::cell::RefCell<Option<Vec<ClausePick>>> = const { std::cell::RefCell::new(None) };
}

/// Which definitions of typed clauses a call took (see
/// [`with_clause_picks`]).
#[derive(Debug, Clone)]
pub struct ClausePick {
    /// The call, or the function used as a value (`List.map(xs, double)`).
    pub span: Span,
    /// The function as called: `double`, `Shapes.double`.
    pub function: String,
    /// The definitions taken, counted from 0 in the order they are written:
    /// one, or several for a union argument they cover together.
    pub clauses: Vec<usize>,
    /// The type the call gives.
    pub ty: Type,
}

/// Runs `f` (which type-checks) and also returns, for editors, which
/// definition of typed clauses each call took.
pub fn with_clause_picks<R>(f: impl FnOnce() -> R) -> (R, Vec<ClausePick>) {
    let outer = PICKS.with(|b| b.replace(Some(Vec::new())));
    let r = f();
    let got = PICKS.with(|b| b.replace(outer)).unwrap_or_default();
    (r, got)
}

fn record_pick(function: &str, span: Span, clauses: Vec<usize>, ty: &Type) {
    PICKS.with(|b| {
        if let Some(v) = b.borrow_mut().as_mut() {
            // A function value's lambda calls it again at the same place.
            if v.iter().any(|p| p.span == span && p.function == function) {
                return;
            }
            v.push(ClausePick { span, function: function.to_string(), clauses, ty: ty.clone() });
        }
    });
}

thread_local! {
    /// The structs the module being checked can see.
    static SEEN: std::cell::RefCell<Seen> = Default::default();
    /// For each struct with type parameters the module being checked can see,
    /// whether each of its type arguments may widen (see [`widening`]).
    static WIDENING: std::cell::RefCell<HashMap<String, Vec<bool>>> = Default::default();
}

/// What the module being checked sees of the others, and its own struct.
#[derive(Default)]
struct Seen {
    others: Interfaces,
    own: Option<(String, Sig)>,
}

impl Seen {
    fn sig(&self, name: &str) -> Option<&Sig> {
        match &self.own {
            Some((n, sig)) if n == name => Some(sig),
            _ => self.others.get(name)?.get(STRUCT),
        }
    }

    /// A struct's type parameters and field types.
    fn get(&self, name: &str) -> Option<(&Vec<String>, &Vec<Type>)> {
        self.sig(name).map(|s| (&s.type_params, &s.params))
    }

    /// The structs with type parameters, as [`Seen::get`] gives them.
    fn generic(&self) -> HashMap<String, (Vec<String>, Vec<Type>)> {
        let others = self.others.specials().filter_map(|(n, i)| i.get(STRUCT).map(|s| (n, s))).filter(|(n, _)| self.own.as_ref().is_none_or(|(o, _)| o != *n));
        others.chain(self.own.iter().map(|(n, s)| (n, s))).filter(|(_, s)| !s.type_params.is_empty()).map(|(n, s)| (n.clone(), (s.type_params.clone(), s.params.clone()))).collect()
    }

    /// The interfaces a struct implements (`Container<A>`, with its type
    /// parameters). For `interface Live for T: Html.Renderable` too: a `Live`
    /// is one.
    fn implements(&self, name: &str) -> Option<(Vec<String>, Vec<Type>)> {
        if let Some(head) = self.others.get(name).and_then(|i| i.get(INTERFACE)) {
            if let Some(info) = head.iface.as_ref().filter(|i| !i.implements.is_empty()) {
                return Some((head.type_params.clone(), with_parents(&info.implements, &self.others).into_iter().map(|(t, _)| t).collect()));
            }
        }
        let sig = self.sig(name)?;
        Some((sig.type_params.clone(), sig.iface.as_ref()?.implements.iter().map(|(t, _)| t.clone()).collect()))
    }
}

/// Whether each type parameter of each struct of `structs` (and of each
/// recursive type, keyed `type Name`) may widen: `Box<int>` is a
/// `Box<int | string>` when `Box` holds its `T` only where values are read
/// (a field, a list, a tuple, a map, a union, a stream or a task, or a
/// struct's type argument that may widen itself). Where its values also go
/// in, in a function type, a `pid`, a `server`, an interface or another
/// type that takes exactly its type arguments, it may not: an
/// `H<int>` holding an `Fn<int, int>` is not an `H<int | string>`, whose
/// function takes strings. Every parameter may widen until a use says
/// otherwise, again until nothing changes (types hold each other). One that
/// no field has says what the value is for, and it may not: a `Caller<int>`
/// takes no string as its answer.
fn widening(structs: &HashMap<String, (Vec<String>, Vec<Type>)>) -> HashMap<String, Vec<bool>> {
    let mut types: Vec<(String, Vec<String>, Vec<Type>)> = structs.iter().map(|(n, (ps, fs))| (n.clone(), ps.clone(), fs.clone())).collect();
    for (name, args) in crate::ast::recursive_names() {
        if let Some((params, body)) = crate::ast::recursive_definition(&name, args) {
            types.push((rec_key(&name, args), params, vec![body]));
        }
    }
    let mut out: HashMap<String, Vec<bool>> = types
        .iter()
        .map(|(n, ps, fields)| {
            let used = |p: &String| fields.iter().any(|f| f.subst(&|v: &str| (v == p).then_some(Type::Void)).map_or(true, |t| t != *f));
            (n.clone(), ps.iter().map(used).collect())
        })
        .collect();
    loop {
        let mut changed = false;
        for (name, params, fields) in &types {
            for (i, p) in params.iter().enumerate() {
                if out[name][i] && !fields.iter().all(|f| widens_through(f, p, true, &out)) {
                    out.get_mut(name).expect("listed")[i] = false;
                    changed = true;
                }
            }
        }
        if !changed {
            return out;
        }
    }
}

/// Whether every use of type parameter `p` in `t` lets it widen, `t` itself
/// standing where a type may widen (`free`) or not (see [`widening`]).
fn widens_through(t: &Type, p: &str, free: bool, known: &HashMap<String, Vec<bool>>) -> bool {
    let may = |key: &str, i: usize| known.get(key).is_none_or(|w| w.get(i).copied().unwrap_or(true));
    match t {
        Type::Var(v) => v != p || free,
        Type::List(e) => widens_through(e, p, free, known),
        Type::Map(k, v) => widens_through(k, p, free, known) && widens_through(v, p, free, known),
        Type::Tuple(ts) | Type::Union(ts) => ts.iter().all(|t| widens_through(t, p, free, known)),
        Type::Native(n, ts) if n == "stream" || gives(t) => ts.iter().all(|t| widens_through(t, p, free, known)),
        Type::Struct(s, args) => args.iter().enumerate().all(|(i, a)| widens_through(a, p, free && may(s, i), known)),
        Type::Rec(r, args) => args.iter().enumerate().all(|(i, a)| widens_through(a, p, free && may(&rec_key(r, args.len()), i), known)),
        Type::Fn(ps, r) => ps.iter().chain(std::iter::once(&**r)).all(|t| widens_through(t, p, false, known)),
        Type::Server(t) => widens_through(t, p, false, known),
        Type::Interface(_, ts) | Type::Native(_, ts) | Type::Named(_, ts) | Type::Pattern(_, ts) => ts.iter().all(|t| widens_through(t, p, false, known)),
        _ => true,
    }
}

/// Whether `t` only gives values of its type argument, a `task<T>`.
fn gives(t: &Type) -> bool {
    t.tagged_parts().is_some_and(|(k, _)| k.tag == crate::ast::Tag::Gives)
}

/// Whether type argument `i` of struct `s` may widen (see [`widening`]).
fn arg_widens(s: &str, i: usize) -> bool {
    WIDENING.with(|w| w.borrow().get(s).is_none_or(|v| v.get(i).copied().unwrap_or(true)))
}

thread_local! {
    /// The constraints of the type parameters of the function being checked.
    static BOUNDS: std::cell::RefCell<Vec<Bound>> = Default::default();
}

/// The constraint on type parameter `v` of the function being checked.
fn bound_of(v: &str) -> Option<Bound> {
    BOUNDS.with(|b| b.borrow().iter().find(|b| b.param == v).cloned())
}

/// Whether a type is an atom, for `K: atom`.
fn is_atom(t: &Type) -> bool {
    t.members().iter().all(|m| match m {
        Type::Atom | Type::AtomLit(_) => true,
        Type::Var(v) => bound_of(v).is_some_and(|b| b.atom),
        _ => false,
    })
}

/// `T` of `<T: number>` in the function being checked.
fn number_var(t: &Type) -> Option<String> {
    match t {
        Type::Var(v) if bound_of(v).is_some_and(|b| b.number) => Some(v.clone()),
        _ => None,
    }
}

/// Whether a page writes a `t` by calling its `render`: a struct (or a
/// server) that is a `Html.Renderable`, that interface, or a `T` of it.
fn renderable(t: &Type) -> bool {
    let wanted = crate::ast::HTML_RENDERABLE;
    match t {
        Type::Struct(s, args) => implemented(s, args, wanted).is_some(),
        Type::Server(st) => renderable(st),
        Type::Interface(i, args) => i == wanted || implemented(i, args, wanted).is_some(),
        Type::Var(v) => bound_of(v).is_some_and(|b| b.interfaces.iter().any(renderable)),
        _ => false,
    }
}

/// [`renderable`], or a list or a union with one in it.
fn has_renderable(t: &Type) -> bool {
    renderable(t) || match t {
        Type::List(elem) => has_renderable(elem),
        Type::Union(ms) => ms.iter().any(has_renderable),
        _ => false,
    }
}

/// Variable `name`, a `t`, with what is [`renderable`] as a `Html`:
/// `kept(x)`, `[y in x -> kept(y)]`, `match (x) { #none -> #none, y -> kept(y) }`.
/// `Potion.html@.kept` (in lib/Html.potion) leaves a struct as it is: its
/// `render` is called when the page is written.
fn render_expr(name: &str, t: &Type, span: Span) -> Expr {
    let var = |n: &str| Expr::new(ExprKind::Var(n.to_string()), span);
    if renderable(t) {
        let kept = ExternCall { module: "Potion.html@".into(), function: "kept".into(), args: vec![var(name)], check: false, rust: None, quiet: None };
        return Expr::new(ExprKind::ExternCall(kept), span);
    }
    match t {
        Type::List(elem) if has_renderable(elem) => {
            let item = fresh("item");
            Expr::new(
                ExprKind::For(Box::new(For {
                    label: None,
                    binding: Binding::Pattern,
                    sources: vec![ForSource { pattern: Pattern::Name(item.clone(), span), from: var(name), to: None, span }],
                    filter: None,
                    body: ForBody::List(render_expr(&item, elem, span)),
                })),
                span,
            )
        }
        Type::Union(ms) if has_renderable(t) => {
            // The one that no pattern can name goes last: the rest.
            let mut ms = ms.clone();
            ms.sort_by_key(|m| matches!(m, Type::Interface(..) | Type::Var(_) | Type::Server(_)) || *m == crate::html::html_type());
            let last = ms.len() - 1;
            let arms = ms
                .iter()
                .enumerate()
                .map(|(i, m)| {
                    let case = fresh("case");
                    let body = ArmBody::Expr(render_expr(&case, m, span));
                    let bound = Pattern::Name(case, span);
                    let pattern = if i == last { bound } else { Pattern::Typed(Box::new(bound), m.clone(), span) };
                    MatchArm { pattern, assignable: false, guard: None, body, span }
                })
                .collect();
            Expr::new(ExprKind::Match(Box::new(var(name)), arms), span)
        }
        _ => var(name),
    }
}

/// The functions of interface `i` (not its [`INTERFACE`] entry).
fn iface_functions<'a>(i: &str, others: &'a Interfaces) -> Vec<(&'a String, &'a Sig)> {
    let mut out: Vec<(&String, &Sig)> = others.get(i).into_iter().flatten().filter(|(k, s)| !k.starts_with(' ') && s.arities.is_empty()).collect();
    out.sort_by(|a, b| a.0.cmp(b.0));
    out
}

/// The `T` of interface `i` (`for T`).
fn iface_target(i: &str, others: &Interfaces) -> String {
    others.get(i).and_then(|f| f.get(INTERFACE)).and_then(|s| s.iface.as_ref()).map(|i| i.target.clone()).unwrap_or_default()
}

/// Whether each function of interface `i` can be called on an `i` value:
/// its first parameter is the `T`, and no other one is.
fn on_values(i: &str, others: &Interfaces) -> bool {
    let target = iface_target(i, others);
    let t = Type::Var(target.clone());
    iface_functions(i, others).iter().all(|(_, sig)| {
        sig.params.first() == Some(&t)
            && sig.params[1..].iter().all(|p| {
                let mut vs = Vec::new();
                p.vars(&mut vs);
                !vs.contains(&target)
            })
    })
}

/// Whether a function with constraint `b` takes what its type parameter is
/// as an argument the compiler adds: for `number`, and for an interface with
/// a function whose first parameter is not the `T` (`empty(): T`).
pub fn needs_hidden(b: &Bound, others: &Interfaces) -> bool {
    b.number
        || b.interfaces.iter().any(|t| match t {
            Type::Interface(i, _) => {
                let target = Type::Var(iface_target(i, others));
                iface_functions(i, others).iter().any(|(_, sig)| sig.params.first() != Some(&target))
            }
            _ => false,
        })
}

/// The argument that says what `T` is: `0`, `0.0`, `#int64` or `#number` for a
/// number,
/// the module of a struct.
fn hidden_value(e: ExprKind, span: Span) -> Expr {
    let mut e = Expr::new(e, span);
    e.ty = Some(Type::Native(HIDDEN.into(), Vec::new()));
    e
}

/// A call of the number runtime for a `T` of `<T: number>`, with what `T`
/// is first: `'Potion.num@':add(T, A, B)`.
fn num_call(f: &str, v: &str, args: Vec<Expr>, span: Span) -> ExternCall {
    let hidden = Expr { ty: Some(Type::Var(v.to_string())), ..Expr::new(ExprKind::Var(hidden_param(v)), span) };
    let mut all = vec![hidden];
    all.extend(args);
    ExternCall { module: crate::codegen::NUM_MODULE.into(), function: f.into(), args: all, check: false, rust: None, quiet: None }
}

/// The function of the number runtime for an arithmetic operator.
fn num_op(op: BinOp) -> Option<&'static str> {
    match op {
        BinOp::Add => Some("add"),
        BinOp::Sub => Some("sub"),
        BinOp::Mul => Some("mul"),
        BinOp::Div => Some("divide"),
        _ => None,
    }
}

/// The type of the arguments [`hidden_value`] makes (so a call checked
/// again leaves them out first).
const HIDDEN: &str = "hidden@";

/// The type arguments of interface `iface` for struct `s<args>`, if `s`
/// implements it: `Container<int>` for `Page<int>`.
fn implemented(s: &str, args: &[Type], iface: &str) -> Option<Vec<Type>> {
    SEEN.with(|m| {
        let (params, ifaces) = m.borrow().implements(s)?;
        ifaces.iter().find_map(|t| match t {
            Type::Interface(n, iargs) if n == iface => Some(
                iargs
                    .iter()
                    .map(|a| a.subst(&|v| params.iter().position(|p| p == v).and_then(|i| args.get(i).cloned())).unwrap_or_else(|_| a.clone()))
                    .collect(),
            ),
            _ => None,
        })
    })
}

/// A recursive `type` among the structs, by name: several of one name differ
/// in their number of type arguments.
fn rec_key(name: &str, args: usize) -> String {
    format!("type {name}/{args}")
}

/// Recursive types and structs need a value that can be built without
/// another one of them inside (`| #none`, a list): an error for `module` (a
/// struct) or one of its `type`s that has none.
fn buildable(module: &Module) -> Result<()> {
    use std::collections::HashSet;
    // Only what a value of the module's own types may have inside.
    let mut structs: Vec<(String, Vec<Type>)> = Vec::new();
    let mut recs: Vec<(String, Type)> = Vec::new();
    let mut found: HashSet<String> = HashSet::new();
    let own = module.types.iter().map(|d| (format!("{}.{}", module.name, d.name), d)).filter(|(full, d)| d.refers_to_itself(full));
    let mut todo: Vec<Type> = own.map(|(full, d)| Type::Rec(full, d.params.iter().map(|p| Type::Var(p.clone())).collect())).collect();
    if module.fields.is_some() {
        todo.push(Type::Struct(module.name.clone(), Vec::new()));
    }
    while let Some(t) = todo.pop() {
        match t {
            Type::Tuple(ts) | Type::Union(ts) => todo.extend(ts),
            Type::Struct(n, _) if !found.contains(&n) => {
                if let Some(ts) = SEEN.with(|s| s.borrow().get(&n).map(|(_, ts)| ts.clone())) {
                    todo.extend(ts.iter().cloned());
                    structs.push((n.clone(), ts));
                }
                found.insert(n);
            }
            Type::Rec(n, args) if !found.contains(&rec_key(&n, args.len())) => {
                let key = rec_key(&n, args.len());
                if let Some((_, b)) = crate::ast::recursive_definition(&n, args.len()) {
                    todo.push(b.clone());
                    recs.push((key.clone(), b));
                }
                found.insert(key);
            }
            _ => {}
        }
    }
    // (What others have inside was found after them.)
    structs.reverse();
    recs.reverse();
    let known: HashSet<&str> = structs.iter().map(|(n, _)| n.as_str()).collect();
    let mut ok: HashSet<String> = HashSet::new();
    fn can(t: &Type, ok: &HashSet<String>, known: &HashSet<&str>) -> bool {
        match t {
            Type::Tuple(ts) => ts.iter().all(|t| can(t, ok, known)),
            Type::Union(ms) => ms.iter().any(|m| can(m, ok, known)),
            Type::Struct(n, _) => ok.contains(n) || !known.contains(n.as_str()),
            Type::Rec(n, args) => ok.contains(&rec_key(n, args.len())),
            // An empty list or map, a function, a process.
            _ => true,
        }
    }
    loop {
        let before = ok.len();
        for (n, ts) in &structs {
            if !ok.contains(n) && ts.iter().all(|t| can(t, &ok, &known)) {
                ok.insert(n.clone());
            }
        }
        for (n, b) in &recs {
            if !ok.contains(n) && can(b, &ok, &known) {
                ok.insert(n.clone());
            }
        }
        if ok.len() == before {
            break;
        }
    }
    if module.fields.is_some() && known.contains(module.name.as_str()) && !ok.contains(&module.name) {
        let short = module.name.rsplit('.').next().unwrap_or(&module.name);
        return Err(CompileError::new(
            format!(
                "struct `{short}` can never be built: every value would need another `{short}` inside; \
                 let a field also be something else (`next: {short} | #none = #none`) or hold a list (`list<{short}>`)"
            ),
            module.span,
        ));
    }
    for d in &module.types {
        let full = format!("{}.{}", module.name, d.name);
        if d.refers_to_itself(&full) && !ok.contains(&rec_key(&full, d.params.len())) {
            return Err(CompileError::new(
                format!(
                    "type `{}` has no values: every value would need another one inside; \
                     add a case without it (`| #none`) or hold a list (`list<{}>`)",
                    d.name, d.name
                ),
                d.span,
            ));
        }
    }
    Ok(())
}

/// Whether a recursive type appears in `t`.
fn holds_recursive(t: &Type) -> bool {
    match t {
        Type::Rec(..) => true,
        Type::List(e) | Type::Server(e) => holds_recursive(e),
        Type::Map(k, v) => holds_recursive(k) || holds_recursive(v),
        Type::Fn(ps, r) => ps.iter().any(holds_recursive) || holds_recursive(r),
        Type::Tuple(ts) | Type::Union(ts) | Type::Struct(_, ts) | Type::Interface(_, ts) | Type::Native(_, ts) | Type::Named(_, ts) => ts.iter().any(holds_recursive),
        _ => false,
    }
}

/// The field types of a value of type `S<args>`.
fn struct_fields(s: &str, args: &[Type]) -> Vec<Type> {
    SEEN.with(|m| {
        m.borrow()
            .get(s)
            .map(|(ps, ts)| {
                ts.iter()
                    .map(|t| t.subst(&|n| ps.iter().position(|p| p == n).and_then(|i| args.get(i).cloned())).unwrap_or_else(|_| t.clone()))
                    .collect()
            })
            .unwrap_or_default()
    })
}

fn record(name: &str, span: Span, ty: &Type) {
    BINDINGS.with(|b| {
        if let Some(v) = b.borrow_mut().as_mut() {
            v.push(BindingType { name: name.to_string(), span, ty: ty.clone() });
        }
    });
}

thread_local! {
    static NARROWED: std::cell::RefCell<Option<Vec<BindingType>>> = const { std::cell::RefCell::new(None) };
}

/// `e` reads a narrowed variable, field or key: a `t` here.
#[inline(never)]
fn note_narrowed(e: &Expr, t: &Type, scopes: &Scopes) {
    NARROWED.with(|n| {
        if let (Some(v), Some(_)) = (n.borrow_mut().as_mut(), scopes.fact(e)) {
            // (Some code is checked more than once: the last time counts.)
            let name = e.written().unwrap_or_default();
            v.retain(|b| b.span != e.span || b.name != name);
            v.push(BindingType { name, span: e.span, ty: t.clone() });
        }
    });
}

/// Runs `f` (which type-checks) and also returns, for editors, the reads of
/// variables, fields and keys that are narrower there than declared: what is
/// read as written (`port`, `user.email`), where it starts, and its type
/// there.
pub fn with_narrowed_types<R>(f: impl FnOnce() -> R) -> (R, Vec<BindingType>) {
    let outer = NARROWED.with(|b| b.replace(Some(Vec::new())));
    let r = f();
    let got = NARROWED.with(|b| b.replace(outer)).unwrap_or_default();
    (r, got)
}

/// Runs `f` (which type-checks) and also returns the types of the names
/// bound while checking, for editors. A check that fails still returns the
/// bindings seen before the error.
pub fn with_binding_types<R>(f: impl FnOnce() -> R) -> (R, Vec<BindingType>) {
    let outer = BINDINGS.with(|b| b.replace(Some(Vec::new())));
    let r = f();
    let got = BINDINGS.with(|b| b.replace(outer)).unwrap_or_default();
    (r, got)
}

impl Scopes {
    fn new() -> Scopes {
        Scopes { stack: vec![HashMap::new()], kinds: vec![HashMap::new()], floor: 0, facts: Facts::default() }
    }

    fn push(&mut self, level: HashMap<String, Type>) {
        self.stack.push(level);
        self.kinds.push(HashMap::new());
    }

    fn pop(&mut self) {
        self.stack.pop();
        self.kinds.pop();
        let n = self.stack.len();
        let lives = |p: &Place| p.level < n && !p.steps.iter().any(|s| matches!(s, Step::Var(l, _) if *l >= n));
        self.facts.places.retain(|p, _| lives(p));
        self.facts.keys.retain(lives);
        self.facts.lost.retain(|p, _| lives(p));
        let gone = |s: &Step| matches!(s, Step::Var(l, _) if *l >= n);
        self.facts.apart.retain(|(a, b)| !gone(a) && !gone(b));
    }

    /// The type of variable `name` here: the declared one, or what is left
    /// of it (see [`Fact`]).
    fn lookup(&self, name: &str) -> Option<Type> {
        let level = self.level(name)?;
        if !self.facts.places.is_empty() {
            if let Some(f) = self.facts.places.get(&Place { level, name: name.to_string(), steps: Vec::new() }) {
                return Some(f.now.clone());
            }
        }
        self.stack[level].get(name).cloned()
    }

    fn level(&self, name: &str) -> Option<usize> {
        (0..self.stack.len()).rev().find(|&i| self.stack[i].contains_key(name))
    }

    fn step(&self, key: &Expr) -> Step {
        match &key.kind {
            ExprKind::Var(n) | ExprKind::AsConst(n) => self.level(n).map_or(Step::Any, |l| Step::Var(l, n.clone())),
            _ => key_text(key).map_or(Step::Any, Step::Key),
        }
    }

    /// The place `e` reads, if it is one.
    fn place(&self, e: &Expr) -> Option<Place> {
        let (target, step) = match &e.kind {
            ExprKind::Var(n) | ExprKind::AsConst(n) => return Some(Place { level: self.level(n)?, name: n.clone(), steps: Vec::new() }),
            ExprKind::Field(t, f) => (t, Step::Key(format!("#{f}"))),
            ExprKind::Index(t, k) => (t, self.step(k)),
            ExprKind::Unchecked(x, _) => return self.place(x),
            _ => return None,
        };
        if step == Step::Any {
            return None;
        }
        let mut place = self.place(target)?;
        place.steps.push(step);
        Some(place)
    }

    /// The place `e` reads, if it is narrowed here.
    fn fact(&self, e: &Expr) -> Option<(Place, &Fact)> {
        if self.facts.places.is_empty() {
            return None;
        }
        let place = self.place(e)?;
        self.facts.places.get(&place).map(|f| (place, f))
    }

    /// These scopes with `places` as they were declared.
    fn without(&self, places: &[Place]) -> Scopes {
        let mut wide = self.clone();
        places.iter().for_each(|p| {
            wide.facts.places.remove(p);
        });
        wide
    }

    /// From here on `place`, declared as `declared`, is a `now`.
    fn learn(&mut self, place: Place, now: Type, declared: &Type) {
        if now.members().len() < declared.members().len() {
            self.facts.places.insert(place, Fact { now, declared: declared.clone() });
        } else {
            self.facts.places.remove(&place);
        }
    }

    /// Whether keys `a` and `b` are never the same here.
    fn apart(&self, a: &Step, b: &Step) -> bool {
        a.apart(b) || (!self.facts.apart.is_empty() && self.facts.apart.contains(&(a.clone(), b.clone())))
    }

    /// Variable `name` gets a new value (its parts at `keys` do, when it
    /// has some), a map with the keys `known`: what was known about it is
    /// gone.
    fn forget(&mut self, name: &str, keys: &[&Expr], known: &[Vec<Step>]) {
        let Some(level) = self.level(name) else { return };
        let steps: Vec<Step> = keys.iter().map(|k| self.step(k)).collect();
        // (A key that is the variable itself has another value now.)
        self.facts.apart.retain(|(a, b)| !a.is_var(level, name) && !b.is_var(level, name));
        if self.facts.places.is_empty() && self.facts.keys.is_empty() && self.facts.lost.is_empty() {
            return;
        }
        let mut places = std::mem::take(&mut self.facts.places);
        let mut there = std::mem::take(&mut self.facts.keys);
        let mut lost = std::mem::take(&mut self.facts.lost);
        let by_name = |p: &Place| p.steps.iter().any(|s| s.is_var(level, name));
        let elsewhere = |p: &Place| (p.level, p.name.as_str()) != (level, name) || p.steps.iter().zip(&steps).any(|(a, b)| self.apart(a, b));
        // A part around the one assigned stays what it is.
        places.retain(|p, _| !by_name(p) && (elsewhere(p) || p.steps.len() < steps.len()));
        lost.retain(|p, _| !by_name(p) && elsewhere(p));
        there.retain(|p| {
            if by_name(p) {
                return false;
            }
            // `m[other] = x` takes no key away, but the map in `m[other]`
            // is another one: it has the keys of `x`.
            if elsewhere(p) || (!steps.is_empty() && (p.steps.len() <= steps.len() || known.iter().any(|k| *k == p.steps[steps.len()..]))) {
                return true;
            }
            if let Some(unlike) = first_unlike(&p.steps, &steps) {
                lost.insert(p.clone(), unlike);
            }
            false
        });
        (self.facts.places, self.facts.keys, self.facts.lost) = (places, there, lost);
    }

    /// Keys known to be in the map that `value` gives, as paths into it: of
    /// a literal, and of a variable (or a part of one).
    fn known_keys(&self, value: &Expr) -> Vec<Vec<Step>> {
        self.keys_of(value, &mut Vec::new())
    }

    /// [`Scopes::known_keys`]; `lost` gets the ones that a later entry may
    /// have replaced, and the two keys that may be the same.
    fn keys_of(&self, value: &Expr, lost: &mut Vec<(Vec<Step>, (Step, Step))>) -> Vec<Vec<Step>> {
        let mut out = Vec::new();
        let entries = match &value.kind {
            ExprKind::Map(entries) => entries,
            // For `let (n, {tea}) = (1, {tea: 2});`.
            ExprKind::Tuple(xs) => {
                for (i, x) in xs.iter().enumerate() {
                    out.extend(self.known_keys(x).into_iter().map(|rest| [vec![element(i)], rest].concat()));
                }
                return out;
            }
            ExprKind::MapUpdate(base, entries) => {
                out = self.keys_of(base, lost);
                entries
            }
            _ => {
                if let Some(place) = self.place(value).filter(|_| !self.facts.keys.is_empty()) {
                    let n = place.steps.len();
                    for p in &self.facts.keys {
                        if (p.level, &p.name) == (place.level, &place.name) && p.steps.len() > n && p.steps[..n] == place.steps[..] {
                            out.push(p.steps[n..].to_vec());
                        }
                    }
                }
                return out;
            }
        };
        for (k, v) in entries {
            let step = self.step(k);
            let mut inner_lost = Vec::new();
            let inner = self.keys_of(v, &mut inner_lost);
            // This entry replaces one before it with the same key: then the
            // value there has the keys of this one.
            lost.retain(|(path, _)| self.apart(&path[0], &step));
            out.retain(|path| {
                let stays = path.len() == 1 || self.apart(&path[0], &step) || inner.iter().any(|k| *k == path[1..]);
                if !stays {
                    if let Some(unlike) = first_unlike(&path[..1], std::slice::from_ref(&step)) {
                        lost.push((path.clone(), unlike));
                    }
                }
                stays
            });
            if step != Step::Any {
                lost.extend(inner_lost.into_iter().map(|(rest, unlike)| ([vec![step.clone()], rest].concat(), unlike)));
                out.extend(inner.into_iter().map(|rest| [vec![step.clone()], rest].concat()));
                out.push(vec![step]);
            }
        }
        out
    }

    /// The map read `e` is known to find its key.
    fn learn_key(&mut self, e: &Expr) {
        if let Some(p) = self.place(e).filter(|p| !p.steps.is_empty()) {
            self.facts.keys.insert(p);
        }
    }

    /// The `unchecked` reads of `e`, which was just evaluated.
    fn learn_reads(&mut self, e: &Expr) {
        let mut reads = Vec::new();
        unchecked_reads(e, &mut reads);
        reads.into_iter().for_each(|r| self.learn_key(r));
    }

    /// `place` just got the value of an expression with these known keys.
    fn learn_keys(&mut self, place: Place, keys: Vec<Vec<Step>>) {
        for path in keys {
            let mut p = place.clone();
            p.steps.extend(path);
            self.facts.keys.insert(p);
        }
    }

    /// `place` just got a value whose keys these may be no more.
    fn learn_lost(&mut self, place: &Place, lost: Vec<(Vec<Step>, (Step, Step))>) {
        for (path, unlike) in lost {
            let mut p = place.clone();
            p.steps.extend(path);
            self.facts.lost.insert(p, unlike);
        }
    }

    /// A value taken apart by `pattern`: a map pattern's keys were there.
    fn learn_pattern(&mut self, place: &Place, pattern: &Pattern) {
        match pattern {
            Pattern::As(p, _, _) => self.learn_pattern(place, p),
            Pattern::Map(entries, _, _) => {
                for (k, _) in entries {
                    let step = self.step(k);
                    if step != Step::Any {
                        self.learn_keys(place.clone(), vec![vec![step]]);
                    }
                }
            }
            _ => {}
        }
    }

    /// Before a loop whose rounds run `bodies`: what they assign may have
    /// any value at the start of a round, and after the loop.
    fn before_loop(&mut self, bodies: &[&[Stmt]]) {
        if self.facts.places.is_empty() && self.facts.keys.is_empty() && self.facts.apart.is_empty() {
            return;
        }
        let mut all = Vec::new();
        bodies.iter().for_each(|b| assignments(b, &mut all));
        for (name, value) in all {
            self.forget(name, &value.map(|v| assigned_part(name, v).0).unwrap_or_default(), &[]);
        }
    }

    /// The level that declares `name`, and how.
    fn declared(&self, name: &str) -> Option<(usize, Option<Kind>)> {
        let level = (0..self.stack.len()).rev().find(|&i| self.stack[i].contains_key(name))?;
        Some((level, self.kinds[level].get(name).copied()))
    }

    /// Declares `name` in the innermost level, which must not have it yet
    /// (`const _ = f();` names nothing, and may come again).
    fn declare(&mut self, name: &str, ty: Type, kind: Kind, span: Span) -> Result<()> {
        if name != "_" && !name.contains('@') && self.stack.last().unwrap().contains_key(name) {
            return Err(CompileError::new(
                format!("`{name}` is already declared here: to give it a new value, write `{name} = ...;` (a block inside may declare its own `{name}`)"),
                span,
            ));
        }
        self.stack.last_mut().unwrap().insert(name.to_string(), ty);
        self.kinds.last_mut().unwrap().insert(name.to_string(), kind);
        Ok(())
    }
}

struct FnCtx<'a> {
    sigs: &'a Interface,
    others: &'a Interfaces,
    module: &'a str,
    ret: Type,
    name: &'a str,
    pure: bool,
    /// A `portable` lib function: it may call the Erlang functions that
    /// native code has a copy of ([`NATIVE_BUILTINS`]).
    portable: bool,
    /// False while checking a place where `?` cannot be compiled (the right
    /// side of `&&`/`||`, a guard, a `match` arm's value).
    try_ok: std::cell::Cell<bool>,
    /// Checking the read in `unchecked m[key]` (until the read takes it),
    /// and whether there was a map to read.
    unchecked: std::cell::Cell<(bool, bool)>,
    /// `receives T` of the function being checked.
    receives: Option<Type>,
    /// In a server's handler or private function: the server's message type
    /// (its `receive`'s, `void` without one), for `self()`.
    server_self: Option<Type>,
    /// True while checking the call of `spawn f(...)`.
    spawning: std::cell::Cell<bool>,
    /// In a lambda.
    in_lambda: bool,
    /// In the block of `spawn { ... }` (not in a lambda in it).
    spawned: bool,
    /// In test code (a test file, or a project's `test/` folder): `assert` works.
    test_code: bool,
    /// In the body of a `defer`.
    in_defer: std::cell::Cell<bool>,
    /// The labels of the `for` statements around (innermost last), for
    /// `break` and `continue`.
    loops: std::cell::RefCell<Vec<Option<String>>>,
    /// Inside a `for` head, or the value of `[for ...]` or `{for ...}`
    /// (how deep), where `?` cannot be.
    in_for: std::cell::Cell<u32>,
    /// While finding a lambda's or a function's return type: the types its
    /// `return`s give.
    infer: Option<std::cell::RefCell<Vec<Type>>>,
    /// The types of the values piped into the calls being checked (`_`).
    pipe: std::cell::RefCell<Vec<Type>>,
    /// The function type expected where a named function is used as a value
    /// (gives a generic function's type parameters).
    want: std::cell::RefCell<Option<Type>>,
    /// The span of the `match` a function written as clauses has for its
    /// body, and how it was written.
    clauses: Option<(Span, Clauses)>,
    /// `first<int>(xs)`: the place of the call and its type arguments,
    /// until the call takes them.
    explicit: std::cell::RefCell<Option<(Span, Vec<Type>)>>,
}

/// The start of the name of the type that stands for a return type not
/// known yet, and of the (internal) error for a value of it: the function's
/// name follows, with its module for another module's.
const PENDING: &str = "\u{1}pending ";

/// More looks at functions that call themselves than this change nothing
/// but the size of the type.
const MAX_ROUNDS: u32 = 5;

thread_local! {
    /// Some function's return type is not known in the check that runs.
    static UNKNOWN_RETURNS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Only return types are looked for ([`find_returns`]).
    static INFER_ONLY: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// In [`body_type`].
    static INFERRING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// The functions of unknown return type the body looked at calls.
    static PENDING_HIT: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// The type that stands for `name`'s return type while it is not known.
fn pending_type(name: &str) -> Type {
    Type::Named(format!("{PENDING}{name}"), Vec::new())
}

/// The function whose unknown return type `t` holds, if any.
fn pending_in(t: &Type) -> Option<String> {
    let mut names = Vec::new();
    named_in(t, &mut names);
    names.into_iter().find_map(|n| n.strip_prefix(PENDING).map(str::to_string))
}

/// `f`'s return type as its callers see it: a stand-in until it is known.
fn seen_return(module: &Module, f: &Function) -> Type {
    if f.infer {
        pending_type(&format!("{}.{}", module.name, f.name))
    } else {
        f.ret.clone()
    }
}

/// Runs `f`, a check that is not the real one: what it would tell editors
/// and warn about is dropped.
fn quietly<R>(f: impl FnOnce() -> R) -> R {
    let bindings = BINDINGS.with(|b| b.take());
    let picks = PICKS.with(|p| p.take());
    let narrowed = NARROWED.with(|n| n.take());
    let deprecated = FOUND.with(|d| d.borrow().clone());
    let r = f();
    BINDINGS.with(|b| b.replace(bindings));
    PICKS.with(|p| p.replace(picks));
    NARROWED.with(|n| n.replace(narrowed));
    FOUND.with(|d| d.replace(deprecated));
    r
}

/// `return c ? a : b;` and `return match ...;` as statements, so that each
/// side tells its type on its own.
fn split_returns(body: &mut [Stmt]) {
    fn in_expr(e: &mut Expr) {
        if !matches!(e.kind, ExprKind::Lambda(_) | ExprKind::SpawnBlock(..)) {
            e.blocks_mut().into_iter().for_each(|b| split_returns(b));
            e.children_mut().into_iter().for_each(in_expr);
        }
    }
    let give = |e: &Expr| vec![Stmt::Return { value: Some(e.clone()), span: e.span }];
    for s in body.iter_mut() {
        if let Stmt::Return { value: Some(v), span } = s {
            let span = *span;
            let split = match &mut v.kind {
                ExprKind::Raise(_) => Some(Stmt::Expr { expr: v.clone(), span }),
                ExprKind::Cond(c, a, b) => Some(Stmt::If { cond: (**c).clone(), then_body: give(a), else_body: Some(give(b)), fill: false, span }),
                ExprKind::Match(_, arms) => {
                    for arm in arms.iter_mut() {
                        if let ArmBody::Expr(e) = &arm.body {
                            arm.body = ArmBody::Block(give(e));
                        }
                    }
                    Some(Stmt::Expr { expr: v.clone(), span })
                }
                _ => None,
            };
            if let Some(split) = split {
                *s = split;
            }
        }
        s.exprs_mut().into_iter().for_each(in_expr);
        s.own_blocks_mut().into_iter().for_each(|b| split_returns(b));
    }
}

/// `-> log(x);` turned out to give nothing: a statement, not a `return`.
fn unreturn(body: &mut [Stmt]) {
    let Some(s) = body.last_mut() else { return };
    if let Stmt::Return { value: Some(v), span } = s {
        if let ExprKind::Match(_, arms) = &mut v.kind {
            for a in arms.iter_mut() {
                if let ArmBody::Block(b) = &mut a.body {
                    unreturn(b);
                }
            }
        }
        *s = Stmt::Expr { expr: v.clone(), span: *span };
    }
}

/// `f` returns `t`, found from its body (or the interface it implements).
fn settle(f: &mut Function, t: Type) {
    if t == Type::Void {
        unreturn(&mut f.body);
    }
    f.ret = t;
    f.infer = false;
    f.found = true;
}

/// Finds the return types of `module` that are not written and that can be
/// told from what is known of the other modules; whether it found any. (A
/// type that needs another module's function is found once that one's is.)
pub fn find_returns(module: &mut Module, others: &Interfaces) -> Result<bool> {
    let mut copy = module.clone();
    let outer = INFER_ONLY.with(|o| o.replace(true));
    let result = quietly(|| check_with(&mut copy, others));
    INFER_ONLY.with(|o| o.set(outer));
    result?;
    let mut any = false;
    for f in module.functions.iter_mut().filter(|f| f.infer) {
        if let Some(g) = copy.functions.iter().find(|g| g.name == f.name && !g.infer) {
            settle(f, g.ret.clone());
            any = true;
        }
    }
    Ok(any)
}

/// Whether another module may need a return type of `module` that is not
/// written.
pub fn has_open_returns(module: &Module) -> bool {
    module.functions.iter().any(|f| f.infer && f.visibility == Visibility::Export)
}

/// The name of `f` as written: of a typed definition, without its number.
fn written_name(f: &Function) -> &str {
    crate::arity::plain(&f.name).split('@').next().unwrap_or_default()
}

/// Sets what callers see `f` return, in the module's own signatures.
fn set_return(sigs: &mut Interface, f: &Function, t: &Type) {
    if let Some(s) = sigs.get_mut(&f.name) {
        s.ret = t.clone();
    }
    // One of several typed definitions: also on the function they make.
    for (name, s) in sigs.iter_mut() {
        let params = s.params.len();
        for (i, o) in s.overloads.iter_mut().enumerate() {
            if crate::arity::typed_clause(name, params, i + 1) == f.name {
                o.1 = t.clone();
            }
        }
    }
}

/// What one look at a function's body tells.
struct Look {
    /// The type its `return`s give, `None` if none is known yet.
    ty: Option<Type>,
    /// The functions of unknown return type it calls.
    waits: Vec<String>,
}

/// The type the `return`s in `f`'s body give, and the functions it has to
/// wait for. `open`: an empty list alone is no error (another look comes).
fn body_type(f: &Function, module: &Module, sigs: &Interface, others: &Interfaces, server_self: &Option<Type>, open: bool) -> Result<Look> {
    let bounds = BOUNDS.with(|b| b.replace(bounds_with_parents(&f.bounds, others)));
    let mut scopes = Scopes::new();
    for p in &f.params {
        scopes.stack[0].insert(p.name.clone(), p.ty.clone());
        scopes.kinds[0].insert(p.name.clone(), Kind::Var(next_binding()));
    }
    let ctx = FnCtx {
        sigs,
        others,
        module: &module.name,
        ret: Type::Void,
        name: &f.name,
        pure: native_body(&module.name, f),
        portable: f.portable,
        try_ok: std::cell::Cell::new(true),
        unchecked: Default::default(),
        receives: f.receives.clone(),
        server_self: server_self.clone().filter(|_| f.visibility != Visibility::Export && module.tests.part != Some(f.span.file)),
        spawning: std::cell::Cell::new(false),
        in_lambda: false,
        spawned: false,
        test_code: module.tests.allowed_in(f.span.file),
        in_defer: std::cell::Cell::new(false),
        in_for: std::cell::Cell::new(0),
        loops: Default::default(),
        infer: Some(Default::default()),
        pipe: Default::default(),
        want: Default::default(),
        clauses: (f.clauses != Clauses::None).then_some((f.span, f.clauses)),
        explicit: Default::default(),
    };
    let mut body = f.body.clone();
    split_returns(&mut body);
    let outer = INFERRING.with(|i| i.replace(true));
    PENDING_HIT.with(|p| p.borrow_mut().clear());
    let returns = quietly(|| ctx.stmts(&mut body, &mut scopes));
    let waits = PENDING_HIT.with(|p| p.take());
    INFERRING.with(|i| i.set(outer));
    BOUNDS.with(|b| b.replace(bounds));
    let returns = returns?;
    let mut given = ctx.infer.unwrap().into_inner();
    let name = written_name(f);
    if given.is_empty() {
        return Ok(Look { ty: waits.is_empty().then_some(Type::Void), waits });
    }
    let mut types: Vec<Type> = Vec::new();
    if f.clauses == Clauses::Typed && waits.is_empty() {
        // Typed definitions: each keeps its own type, numbers too.
        for (_, t) in &sigs[&f.name].overloads {
            if !types.contains(t) {
                types.push(t.clone());
            }
        }
        let ty = if types.len() == 1 { types.pop().unwrap() } else { Type::Union(types) };
        return Ok(Look { ty: Some(ty), waits });
    }
    if !returns {
        given.push(Type::Void);
    }
    for t in given {
        if !types.contains(&t) {
            types.push(t);
        }
    }
    if types.contains(&Type::Void) {
        let Some(t) = types.iter().find(|t| **t != Type::Void) else { return Ok(Look { ty: Some(Type::Void), waits }) };
        return Err(CompileError::new(
            format!("`{name}` returns a value (`{t}`) on some paths only: return one on every path, or write `: void` if it gives none"),
            f.span,
        ));
    }
    let ty = returned_type(&types).ok_or_else(|| {
        let ts: Vec<String> = types.iter().map(|t| format!("`{t}`")).collect();
        CompileError::new(format!("`{name}` returns values of types that cannot be told apart at run time: {}", ts.join(", ")), f.span)
    })?;
    if waits.is_empty() && !open && (!unknown_ok(&ty) || is_open(&ty)) {
        return Err(CompileError::new(format!("cannot tell what `{name}` returns (`{ty}`): write its return type"), f.span));
    }
    Ok(Look { ty: Some(ty), waits })
}

/// Finds the return types that are not written ([`Function::infer`]), before
/// the bodies are checked; whether there were any.
fn infer_returns(module: &mut Module, sigs: &mut Interface, others: &Interfaces, server_self: &Option<Type>) -> Result<bool> {
    let mut left: Vec<usize> = (0..module.functions.len()).filter(|i| module.functions[*i].infer).collect();
    if left.is_empty() {
        return Ok(false);
    }
    for i in &left {
        let f = &module.functions[*i];
        set_return(sigs, f, &pending_type(&f.name));
    }
    while !left.is_empty() {
        let mut looks: Vec<(usize, Look)> = Vec::new();
        for i in &left {
            let f = &module.functions[*i];
            let look = body_type(f, module, sigs, others, server_self, false)?;
            if look.waits.is_empty() {
                let t = look.ty.unwrap_or(Type::Void);
                set_return(sigs, f, &t);
                settle(&mut module.functions[*i], t);
            } else {
                looks.push((*i, look));
            }
        }
        if looks.len() == left.len() {
            // Left are functions that call themselves or each other, and
            // those that wait for one of them or for another module's.
            let found = infer_recursive(module, sigs, others, server_self, looks)?;
            if found.is_empty() {
                return Ok(true);
            }
            for (i, t) in found {
                set_return(sigs, &module.functions[i], &t);
                settle(&mut module.functions[i], t);
            }
        }
        left.retain(|i| module.functions[*i].infer);
    }
    Ok(true)
}

/// The return types of functions that call themselves or each other: the
/// paths without such calls tell a first type, which the other paths then
/// see, until the types stay the same. None if each of them waits for
/// another module's function, while only return types are looked for.
fn infer_recursive(
    module: &Module,
    sigs: &mut Interface,
    others: &Interfaces,
    server_self: &Option<Type>,
    looks: Vec<(usize, Look)>,
) -> Result<Vec<(usize, Type)>> {
    let first: Vec<(usize, Option<Type>)> = looks.into_iter().map(|(i, l)| (i, l.ty)).collect();
    let forget = |sigs: &mut Interface| {
        for (i, _) in &first {
            let f = &module.functions[*i];
            set_return(sigs, f, &pending_type(&f.name));
        }
    };
    let mut known = first.clone();
    let mut round = 0;
    loop {
        for (i, t) in &known {
            if let Some(t) = t {
                set_return(sigs, &module.functions[*i], t);
            }
        }
        let mut next = Vec::new();
        let mut waiting: Vec<(usize, Vec<String>)> = Vec::new();
        for (i, t) in &known {
            let f = &module.functions[*i];
            let look = body_type(f, module, sigs, others, server_self, true).map_err(|e| match t {
                Some(t) => CompileError::new(
                    format!("{} (`{1}` calls itself, and its other paths return `{t}`; if it returns another type, write it)", e.message, written_name(f)),
                    e.span,
                ),
                None => e,
            })?;
            if !look.waits.is_empty() {
                waiting.push((*i, look.waits));
            }
            next.push((*i, look.ty));
        }
        if next == known {
            if waiting.is_empty() {
                break;
            }
            if waiting.len() == known.len() {
                forget(sigs);
                if INFER_ONLY.with(|o| o.get()) {
                    return Ok(Vec::new());
                }
                return Err(untold(module, &waiting));
            }
            // Those that still wait come later.
            forget(sigs);
            known = first.iter().filter(|(i, _)| known.iter().any(|(k, _)| k == i) && !waiting.iter().any(|(w, _)| w == i)).cloned().collect();
            round = 0;
            continue;
        }
        if round == MAX_ROUNDS {
            let i = next.iter().zip(&known).find(|(a, b)| a != b).map_or(known[0].0, |(a, _)| a.0);
            let f = &module.functions[i];
            return Err(CompileError::new(
                format!("cannot tell what `{}` returns: the type grows with each call of itself; write its return type", written_name(f)),
                f.span,
            ));
        }
        known = next;
        round += 1;
    }
    let mut found = Vec::new();
    for (i, t) in known {
        let f = &module.functions[i];
        let t = t.unwrap_or(Type::Void);
        if !unknown_ok(&t) || is_open(&t) {
            return Err(CompileError::new(format!("cannot tell what `{}` returns (`{t}`): write its return type", written_name(f)), f.span));
        }
        found.push((i, t));
    }
    forget(sigs);
    Ok(found)
}

/// The error for functions whose return types cannot be told: each waits
/// for the functions listed with it.
fn untold(module: &Module, waiting: &[(usize, Vec<String>)]) -> CompileError {
    // One that waits for another module's function, else one that calls itself.
    let foreign = waiting.iter().find_map(|(i, names)| names.iter().find(|n| n.contains('.')).map(|n| (*i, n)));
    if let Some((i, name)) = foreign {
        let f = &module.functions[i];
        return CompileError::new(
            format!(
                "cannot tell what `{}` returns: it calls `{name}`, whose return type is not written and could not be found (two modules that call each other?); write one of the two",
                written_name(f)
            ),
            f.span,
        );
    }
    let (i, names) = waiting.iter().find(|(i, names)| names.contains(&module.functions[*i].name)).unwrap_or(&waiting[0]);
    let f = &module.functions[*i];
    let name = written_name(f);
    let what = if names.contains(&f.name) { "itself".to_string() } else { format!("`{}`, which calls it", names[0]) };
    CompileError::new(format!("cannot tell what `{name}` returns: every path calls {what}; write its return type, as in `function {name}(...): int`"), f.span)
}

/// Whether `t` holds an empty list's or map's type, which nothing tells.
fn is_open(t: &Type) -> bool {
    match t {
        Type::List(x) => **x == Type::Void || is_open(x),
        Type::Map(k, v) => **k == Type::Void || is_open(v),
        Type::Tuple(ts) | Type::Union(ts) => ts.iter().any(is_open),
        _ => false,
    }
}

/// The type of a function whose `return`s give `ts`: as in a list literal,
/// but atoms stay what they are (`#zero | #plus`, not `atom`).
fn returned_type(ts: &[Type]) -> Option<Type> {
    let float = ts.contains(&Type::Float);
    let mut ms: Vec<Type> = Vec::new();
    for t in ts {
        let t = if float && matches!(t, Type::Int | Type::Int64) { Type::Float } else { t.clone() };
        if !ms.contains(&t) {
            ms.push(t);
        }
    }
    // `(#tea, 2.5)` and `(#tea, 0)`: the same tuple, with a float.
    let number = |t: &Type| matches!(t, Type::Int | Type::Int64 | Type::Float);
    let mut k = 0;
    while k < ms.len() {
        for j in (k + 1..ms.len()).rev() {
            let (Type::Tuple(a), Type::Tuple(b)) = (&ms[k], &ms[j]) else { continue };
            if a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x == y || (number(x) && number(y))) {
                ms[k] = Type::Tuple(a.iter().zip(b).map(|(x, y)| if x == y { x.clone() } else { Type::Float }).collect());
                ms.remove(j);
            }
        }
        k += 1;
    }
    if ms.len() == 1 {
        return ms.pop();
    }
    if ms.contains(&Type::Atom) {
        return infer_var(&ms);
    }
    Type::union(ms).ok().or_else(|| infer_var(ts))
}

/// Whether `e` holds a `_` other than as a direct argument of a `|>` call
/// (the right side of a nested `|>` has its own).
fn stray_placeholder(e: &Expr) -> Option<Span> {
    match &e.kind {
        ExprKind::Placeholder => Some(e.span),
        ExprKind::Pipe(lhs, _) => stray_placeholder(lhs),
        _ => e.children().into_iter().find_map(stray_placeholder),
    }
}

/// A value whose evaluation has no effects that another argument could
/// see (it calls nothing, sends nothing).
pub(crate) fn effect_free(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::Var(_)
        | ExprKind::Int(_)
        | ExprKind::Float(_)
        | ExprKind::Bool(_)
        | ExprKind::Str(_)
        | ExprKind::Atom(_)
        | ExprKind::Lambda(_)
        | ExprKind::FnRef(..)
        | ExprKind::Placeholder
        | ExprKind::AsConst(_) => true,
        ExprKind::List(_)
        | ExprKind::Tuple(_)
        | ExprKind::Map(_)
        | ExprKind::Field(..)
        | ExprKind::Unary(..)
        | ExprKind::Binary(..)
        | ExprKind::Template(_)
        | ExprKind::ListCons(..)
        | ExprKind::ListConcat(..)
        | ExprKind::MapUpdate(..)
        | ExprKind::MapMerge(..)
        | ExprKind::Index(..)
        | ExprKind::Cast(..)
        | ExprKind::Typed(..)
        | ExprKind::NamedArg(..) => e.children().into_iter().all(effect_free),
        _ => false,
    }
}

/// A call with two or more named arguments that do something (`f(b: g(),
/// a: h())`): their values would be taken in the parameters' order, so
/// every argument that does something is taken first, in the order
/// written, each by a one-arm `match` around the call. `None` when the
/// order cannot be seen, or a `_` of `|>` is among the arguments.
fn in_written_order(e: &Expr) -> Option<Expr> {
    let args = match &e.kind {
        ExprKind::Call(_, args) | ExprKind::RemoteCall(_, _, args) | ExprKind::MethodCall(_, _, args) => args,
        _ => return None,
    };
    let named = args.iter().filter(|a| matches!(&a.kind, ExprKind::NamedArg(_, v) if !effect_free(v))).count();
    if named < 2 || args.iter().any(|a| matches!(&a.kind, ExprKind::Placeholder) || matches!(&a.kind, ExprKind::NamedArg(_, v) if matches!(v.kind, ExprKind::Placeholder))) {
        return None;
    }
    let mut call = e.clone();
    let mut taken: Vec<(String, Expr)> = Vec::new();
    let mut take = |v: &mut Expr| {
        if !effect_free(v) {
            let tmp = crate::ast::taken_argument(v.span, taken.len());
            let value = std::mem::replace(v, Expr::new(ExprKind::Var(tmp.clone()), v.span));
            taken.push((tmp, value));
        }
    };
    if let ExprKind::MethodCall(recv, _, _) = &mut call.kind {
        take(recv);
    }
    let (ExprKind::Call(_, args) | ExprKind::RemoteCall(_, _, args) | ExprKind::MethodCall(_, _, args)) = &mut call.kind else { unreachable!() };
    for a in args.iter_mut() {
        match &mut a.kind {
            ExprKind::NamedArg(_, v) => take(v),
            _ => take(a),
        }
    }
    let mut out = call;
    for (tmp, value) in taken.into_iter().rev() {
        let at = value.span;
        let arm = MatchArm { pattern: Pattern::Name(tmp, at), assignable: false, guard: None, body: ArmBody::Expr(out), span: at };
        out = Expr::new(ExprKind::Match(Box::new(value), vec![arm]), at);
    }
    Some(out)
}

/// A value whose evaluation has no effects: it may go into a piped call's
/// argument list as it is.
fn simple(e: &Expr) -> bool {
    matches!(
        e.kind,
        ExprKind::Var(_) | ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Bool(_) | ExprKind::Str(_) | ExprKind::Atom(_)
    )
}

/// In an expected function type, a type parameter of the called function
/// that the other arguments did not determine yet.
fn unknown_var() -> Type {
    Type::Var("?".into())
}

fn has_unknown_var(t: &Type) -> bool {
    let mut v = Vec::new();
    t.vars(&mut v);
    v.iter().any(|n| n == "?")
}

/// Where a `match` is: a statement, the whole value of `let`/`return` (with the
/// expected type, if written), or inside an expression.
enum Mode {
    Stmt,
    Value(Option<Type>),
    Nested,
}

impl FnCtx<'_> {
    /// Checks a block in a fresh scope. Returns true if it returns on every path.
    fn block(&self, stmts: &mut [Stmt], scopes: &mut Scopes) -> Result<bool> {
        scopes.push(HashMap::new());
        let r = self.stmts(stmts, scopes);
        scopes.pop();
        r
    }

    fn stmts(&self, stmts: &mut [Stmt], scopes: &mut Scopes) -> Result<bool> {
        let mut returned = false;
        for k in 0..stmts.len() {
            if returned {
                // (After a value of unknown type the block was given up.)
                if !PENDING_HIT.with(|p| p.borrow().is_empty()) {
                    return Ok(true);
                }
                let message = match &stmts[k - 1] {
                    Stmt::Return { .. } => "unreachable code after `return`",
                    Stmt::Expr { expr, .. } if matches!(expr.kind, ExprKind::Raise(_)) => "unreachable code after `raise`",
                    Stmt::Break { .. } => "unreachable code after `break`",
                    Stmt::Continue { .. } => "unreachable code after `continue`",
                    _ => "unreachable code: the statement above never goes on to the next one",
                };
                return Err(CompileError::new(message, stmts[k].span()));
            }
            returned = match self.stmt(&mut stmts[k], scopes) {
                // Finding a function's return type: what follows needs that
                // of a function not known yet, so other paths tell it.
                Err(e) if self.infer.is_some() && !self.in_lambda && e.message.starts_with(PENDING) => {
                    PENDING_HIT.with(|p| p.borrow_mut().push(e.message[PENDING.len()..].to_string()));
                    if matches!(stmts[k], Stmt::Expr { .. }) { false } else { return Ok(true) }
                }
                r => r?,
            };
        }
        Ok(returned)
    }

    /// `let pattern = value (else { ... });`, or `assert const pattern = value;`
    /// (`assert`: the pattern must be able to fail).
    #[allow(clippy::too_many_arguments)]
    fn let_pattern(&self, pattern: &mut Pattern, value: &mut Expr, else_body: Option<&mut Vec<Stmt>>, constant: bool, span: Span, assert: bool, scopes: &mut Scopes) -> Result<bool> {
        if pattern.has_or() {
            return Err(CompileError::new(
                "`|` alternatives can be used in `match`, `receive` and `if (const ...)`, not in `let` or `const`",
                pattern.span().unwrap_or(span),
            ));
        }
        // `let {tea} = unchecked m;`
        let mut unchecked = false;
        let taken = has_map_pattern(pattern);
        if let (ExprKind::Unchecked(inner, _), true) = (&mut value.kind, taken) {
            let inner = std::mem::replace(&mut **inner, Expr::new(ExprKind::Bool(false), span));
            let read = matches!(inner.kind, ExprKind::Field(..) | ExprKind::Index(..));
            if !read && (else_body.is_some() || assert) {
                return Err(CompileError::new("this pattern may fail to match, as when a key is missing: leave out `unchecked`", value.span));
            }
            *value = inner;
            self.unchecked.set((read, false));
            unchecked = true;
        }
        let place = scopes.place(value);
        // (Told after what is wrong with the types.)
        let mut keys = Ok(());
        if taken && !unchecked && else_body.is_none() && !assert {
            keys = self.pattern_keys(pattern, &mut Vec::new(), &scopes.known_keys(value), value, scopes);
        }
        let vt = self.value_expr(value, scopes, Mode::Value(None));
        self.unchecked.set((false, false));
        let mut vt = vt?;
        let mut seen: Vec<&str> = Vec::new();
        for (name, span) in pattern.names() {
            if seen.contains(&name) {
                return Err(CompileError::new(format!("`{name}` appears twice in this pattern"), span));
            }
            seen.push(name);
        }
        // A narrowed variable: whether the pattern can fail, and can match
        // at all, goes by the declared type.
        let mut declared = vt.clone();
        if let Some((_, fact)) = scopes.fact(value) {
            declared = fact.declared.clone();
            if !matches!(self.bind_pat(&mut pattern.clone(), &vt, scopes), Ok(Some(_))) {
                vt = self.subject(value, scopes)?.1;
            }
        }
        let bound = match self.bind_pat(pattern, &vt, scopes)? {
            Some(bound) => bound,
            None => {
                // Says what is wrong (a tuple pattern on a map, ...).
                let mut b = Vec::new();
                self.bind(pattern, &vt, value.span, scopes, &mut b).map_err(|err| match &value.kind {
                    ExprKind::Map(entries) => shorthand_hint(err, entries),
                    _ => err,
                })?;
                return Err(never_matches(pattern, &vt, span));
            }
        };
        match else_body {
            _ if assert => {
                if useful(&[vec![to_p(pattern)]], &[P::Any], &[declared.clone()]).is_none() {
                    return Err(CompileError::new(
                        format!("this pattern matches every `{vt}`, so this `assert` can never fail: write `{} ... = ...;` without `assert`", if constant { "const" } else { "let" }),
                        span,
                    ));
                }
            }
            None if !covers_let(pattern, &vt) => {
                return Err(CompileError::new(
                    format!("this pattern does not match every `{vt}`: add `else {{ ... }}` (`let pattern = value else {{ return ...; }};`) or use `match`"),
                    span,
                ));
            }
            None => {}
            Some(body) => {
                if useful(&[vec![to_p(pattern)]], &[P::Any], &[declared.clone()]).is_none() {
                    return Err(CompileError::new("this pattern always matches, so the `else` block never runs: remove it", span));
                }
                if !self.block(body, scopes)? {
                    return Err(CompileError::new(
                        "the `else` block of `let ... else` must leave the function with `return` on every path",
                        span,
                    ));
                }
            }
        }
        let spans: Vec<(String, Span)> = pattern.names().into_iter().map(|(n, s)| (n.to_string(), s)).collect();
        // A parameter's pattern (`f((a, b): ...)`) is no `let`.
        let parameter = matches!(&value.kind, ExprKind::Var(v) if v.contains('@'));
        let (mut ids, mut names) = (Vec::new(), Vec::new());
        for (name, t) in bound {
            let at = spans.iter().find(|(n, _)| *n == name).map(|(_, s)| *s);
            if let Some(s) = at {
                record(&name, s, &t);
            }
            let kind = if constant { Kind::Const } else { Kind::Var(next_binding()) };
            if let Kind::Var(id) = kind {
                ids.push(id);
                names.push(name.clone());
            }
            scopes.declare(&name, t, kind, at.unwrap_or(span))?;
        }
        if !parameter && !ids.is_empty() {
            note_let(ids, names, span);
        }
        keys?;
        if let Some(place) = place {
            scopes.learn_pattern(&place, pattern);
        }
        Ok(false)
    }

    /// `let {tea} = m;` reads keys as `m.tea` does: those of `pattern`, at
    /// `path` in `value`, must be among the `known` ones.
    fn pattern_keys(&self, pattern: &Pattern, path: &mut Vec<Step>, known: &[Vec<Step>], value: &Expr, scopes: &Scopes) -> Result<()> {
        match pattern {
            Pattern::As(p, _, _) | Pattern::Typed(p, _, _) => self.pattern_keys(p, path, known, value, scopes),
            Pattern::Map(entries, _, _) => {
                for (k, p) in entries {
                    path.push(scopes.step(k));
                    if !known.contains(path) {
                        let v = value.written().filter(|v| !v.contains('@'));
                        let shown = match &k.kind {
                            ExprKind::Atom(a) => format!("{{{a}}}"),
                            _ => "{...}".to_string(),
                        };
                        let fix = match &v {
                            Some(v) => format!("write `let {shown} = unchecked {v};` if you are sure, or add `else {{ ... }}`"),
                            None if matches!(&value.kind, ExprKind::Var(_)) => format!("take it apart in the body, `let {shown} = unchecked stock;` if you are sure, or with `else {{ ... }}`"),
                            None => "write `= unchecked ...;` if you are sure, or add `else { ... }`".to_string(),
                        };
                        return Err(CompileError::new(format!("{UNKNOWN_KEY}, and this pattern raises `badkey` without it: {fix}"), k.span));
                    }
                    self.pattern_keys(p, path, known, value, scopes)?;
                    path.pop();
                }
                Ok(())
            }
            _ => {
                let mut fields: Vec<(Step, &Pattern)> = Vec::new();
                if let Pattern::Struct(_, fs, _) = pattern {
                    fields = fs.iter().map(|(f, p)| (f.as_ref().map_or(Step::Any, |f| Step::Key(format!("#{f}"))), p)).collect();
                } else if let Pattern::Tuple(ps, _) = pattern {
                    fields = ps.iter().enumerate().map(|(i, p)| (element(i), p)).collect();
                } else {
                    fields.extend(pattern.children().into_iter().map(|p| (Step::Any, p)));
                }
                for (step, p) in fields {
                    path.push(step);
                    self.pattern_keys(p, path, known, value, scopes)?;
                    path.pop();
                }
                Ok(())
            }
        }
    }

    fn stmt(&self, stmt: &mut Stmt, scopes: &mut Scopes) -> Result<bool> {
        match stmt {
            Stmt::Let { name, ty, value, constant, span } => {
                let let_span = *span;
                let mut lost = Vec::new();
                let keys = scopes.keys_of(value, &mut lost);
                let own_pid = matches!(&value.kind, ExprKind::Call(f, args) if f == "self" && args.is_empty());
                let vt = self.value_expr(value, scopes, Mode::Value(ty.clone()))?;
                // `const me: pid<void> = self();` says that it is meant.
                if own_pid && *ty == Some(Type::pid(Type::Void)) {
                    SELVES.with(|l| l.borrow_mut().retain(|s| *s != value.span));
                }
                if vt == Type::Void || *ty == Some(Type::Void) {
                    return Err(CompileError::new(
                        format!("`{name}` cannot hold a `void` value"),
                        value.span,
                    ));
                }
                let vt = match ty {
                    Some(declared) => {
                        coerce(declared, value, &vt)?;
                        declared.clone()
                    }
                    // `let copy = port;`: declared as `port` is, and known to
                    // be what `port` is known to be.
                    None if scopes.fact(value).is_some() => {
                        let declared = scopes.fact(value).unwrap().1.declared.clone();
                        *ty = Some(declared.clone());
                        declared
                    }
                    None if has_unknown(&vt) => {
                        return Err(CompileError::new(
                            format!("cannot infer the type of this empty list or map: write the type, as in `let {name}: list<int> = [];` or `let {name}: map<string, int> = {{}};`"),
                            value.span,
                        ))
                    }
                    None => vt,
                };
                record(name, let_span, &vt);
                let kind = if *constant { Kind::Const } else { Kind::Var(next_binding()) };
                if let Kind::Var(id) = kind {
                    if !name.contains('@') {
                        note_let(vec![id], vec![name.clone()], let_span);
                    }
                }
                let given = given_type(value);
                scopes.declare(name, vt, kind, let_span)?;
                self.assigned(name, given, scopes);
                let place = Place { level: scopes.stack.len() - 1, name: name.clone(), steps: Vec::new() };
                scopes.learn_lost(&place, lost);
                scopes.learn_keys(place, keys);
                Ok(false)
            }
            Stmt::IfLet { .. } => {
                // `match value { pattern -> then, _ -> else }`, as a statement.
                let Stmt::IfLet { binding, pattern, value, then_body, else_body, span } =
                    std::mem::replace(stmt, Stmt::Return { value: None, span: Span::new(0, 0) })
                else {
                    unreachable!()
                };
                let first = pattern.span().unwrap_or(span);
                let arms = vec![
                    MatchArm { pattern, assignable: binding == Binding::Let, guard: None, body: ArmBody::Block(then_body), span: first },
                    MatchArm { pattern: Pattern::Skip, assignable: false, guard: None, body: ArmBody::Block(else_body.unwrap_or_default()), span },
                ];
                let vspan = value.span;
                *stmt = Stmt::Expr { expr: Expr::new(ExprKind::Match(Box::new(value), arms), vspan), span };
                self.stmt(stmt, scopes).map_err(|e| {
                    if e.span == span && e.message.contains("can never run") {
                        CompileError::new("this pattern matches every value, so the block always runs: take the value apart with `const` (or `let`) instead", first)
                    } else {
                        e
                    }
                })
            }
            Stmt::LetPattern { pattern, value, else_body, constant, span } => self.let_pattern(pattern, value, else_body.as_mut(), *constant, *span, false, scopes),
            Stmt::Assert { pattern, value, constant, sides, span } => {
                if self.pure {
                    return Err(CompileError::new("`assert` can never be used in a pure function: it has side effects", *span));
                }
                if !self.test_code {
                    return Err(CompileError::new(
                        "`assert` is for tests: it works in a test file (`Bank.test.potion`, next to `Bank.potion`) and in a project's `test/` folder",
                        *span,
                    ));
                }
                match pattern {
                    Some(pattern) => self.let_pattern(pattern, value, None, *constant, *span, true, scopes),
                    None => {
                        let test = compares_atom(value).then(|| value.clone());
                        if let Some((op, l, r)) = self.compared_structs(value, scopes)? {
                            let (left, right) = (crate::ast::ASSERT_LEFT, crate::ast::ASSERT_RIGHT);
                            let mut inner = scopes.clone();
                            inner.push([(left, &l), (right, &r)].map(|(n, e)| (n.to_string(), e.ty.clone().expect("checked"))).into());
                            let var = |n: &str, at| Box::new(Expr::new(ExprKind::Var(n.into()), at));
                            value.kind = ExprKind::Binary(op, var(left, l.span), var(right, r.span));
                            self.expr(value, &inner)?;
                            *sides = Some(Box::new((op, l, r)));
                            return Ok(false);
                        }
                        let t = self.expr(value, scopes)?;
                        if t != Type::Bool {
                            return Err(CompileError::new(
                                format!("`assert` takes a bool, as in `assert total == 31;` (or a pattern: `assert const (#ok, n) = value;`); found `{t}`"),
                                value.span,
                            ));
                        }
                        if let Some(test) = test {
                            self.assume(&test, true, scopes);
                        }
                        Ok(false)
                    }
                }
            }
            Stmt::Assign { name, value, span, path } => {
                let span = *span;
                let Some((level, kind)) = scopes.declared(name) else {
                    return Err(CompileError::new(format!("unknown variable `{name}`: declare it first, as in `let {name} = ...;`"), span));
                };
                if level < scopes.floor {
                    let what = if self.in_defer.get() {
                        "`defer`"
                    } else if self.spawned {
                        "`spawn` block"
                    } else {
                        "lambda"
                    };
                    return Err(CompileError::new(format!("a {what} cannot assign `{name}`, a variable from outside it"), span));
                }
                let id = match kind {
                    Some(Kind::Var(id)) => id,
                    Some(Kind::Const) => {
                        return Err(CompileError::new(format!("`{name}` is a `const` and cannot be assigned: declare it with `let` to change it"), span))
                    }
                    None => {
                        return Err(CompileError::new(
                            format!("`{name}` is bound by a pattern and cannot be assigned: copy it into a variable first, as in `let my_{name} = {name};`"),
                            span,
                        ))
                    }
                };
                let want = scopes.stack[level][name.as_str()].clone();
                let mut lost = Vec::new();
                let known = scopes.keys_of(if *path { assigned_part(name, value).2 } else { value }, &mut lost);
                let vt = self.value_expr(value, scopes, Mode::Value(Some(want.clone())))?;
                coerce(&want, value, &vt).map_err(|e| {
                    let mut lits = Vec::new();
                    atom_lits(&want, &mut lits);
                    if lits.is_empty() {
                        CompileError::new(format!("`{name}` holds `{want}` values, and this is a `{vt}`: a variable keeps the type it was declared with"), e.span)
                    } else {
                        let both = format!("{want} | {vt}");
                        CompileError::new(
                            format!("`{name}` holds `{want}` (the type of its first value), and this is a `{vt}`: write the type when declaring it, as in `let {name}: {both} = ...;`"),
                            e.span,
                        )
                    }
                })?;
                ASSIGNED.with(|a| a.borrow_mut().insert(id));
                if *path {
                    let (keys, read, part) = assigned_part(name, value);
                    scopes.forget(name, &keys, &known);
                    // The keys on the way were read, the last one is set.
                    let mut at = &read;
                    while let ExprKind::Field(t, _) | ExprKind::Index(t, _) = &at.kind {
                        scopes.learn_key(at);
                        at = t;
                    }
                    self.assigned_part(&read, given_type(part), scopes);
                    if let Some(place) = scopes.place(&read) {
                        scopes.learn_lost(&place, lost);
                        scopes.learn_keys(place, known);
                    }
                } else {
                    scopes.forget(name, &[], &[]);
                    self.assigned(name, given_type(value), scopes);
                    // (A key that is the variable itself was another value.)
                    let known = known.into_iter().filter(|p| !p.iter().any(|s| matches!(s, Step::Var(l, n) if *l == level && n == name))).collect();
                    let place = Place { level, name: name.clone(), steps: Vec::new() };
                    scopes.learn_lost(&place, lost);
                    scopes.learn_keys(place, known);
                }
                Ok(false)
            }
            Stmt::While { label, binding, pattern, cond, body, init, step, span } => {
                let span = *span;
                if let Some(l) = label {
                    if self.loops.borrow().iter().any(|x| x.as_deref() == Some(l.as_str())) {
                        return Err(CompileError::new(format!("a loop around this one is already labelled `{l}`: choose another name"), span));
                    }
                }
                // `for (let i = 0; ...)`: `i` is seen only by the loop.
                scopes.push(HashMap::new());
                let mut test = None;
                let r = (|| -> Result<()> {
                    for s in init.iter_mut() {
                        self.no_try(|| self.stmt(s, scopes))?;
                        if let Stmt::Let { name, .. } = s {
                            if let Some((_, Some(Kind::Var(id)))) = scopes.declared(name) {
                                COUNTERS.with(|c| c.borrow_mut().insert(id));
                            }
                        }
                    }
                    // The condition is part of each round: a `break` in it
                    // leaves this loop.
                    self.loops.borrow_mut().push(label.clone());
                    scopes.before_loop(&[body, step]);
                    if pattern.is_none() && compares_atom(cond) && !breaks_out(body, label.as_deref(), 0) {
                        test = Some(cond.clone());
                    }
                    let r = self.while_inner(*binding, pattern.as_mut(), cond, body, scopes, span);
                    self.loops.borrow_mut().pop();
                    r?;
                    for s in step.iter_mut() {
                        self.no_try(|| self.stmt(s, scopes))?;
                    }
                    Ok(())
                })();
                // It ends when the condition does not hold.
                if let (Ok(()), Some(test)) = (&r, &test) {
                    self.assume(test, false, scopes);
                }
                scopes.pop();
                r?;
                // `while true { ... }` that nothing leaves: the code after it
                // never runs.
                Ok(pattern.is_none() && matches!(cond.kind, ExprKind::Bool(true)) && !breaks_out(body, label.as_deref(), 0))
            }
            Stmt::Break { label, span } => self.leave_loop("break", label.as_deref(), *span),
            Stmt::Continue { label, span } => self.leave_loop("continue", label.as_deref(), *span),
            Stmt::Return { span, .. } if self.in_defer.get() => Err(CompileError::new(
                "`return` cannot be used in `defer`: the block's value is already decided when it runs",
                *span,
            )),
            Stmt::Defer { body, span } => {
                let span = *span;
                if self.pure {
                    return Err(CompileError::new("cannot use `defer` in a pure function yet", span));
                }
                // Like a lambda, it reads the variables around it and does
                // not assign them; unlike one, it runs in this process.
                let mut inner = scopes.clone();
                inner.floor = inner.stack.len();
                inner.push(HashMap::new());
                let loops = self.loops.replace(Vec::new());
                let was = self.in_defer.replace(true);
                let r = self.stmts(body, &mut inner);
                self.in_defer.set(was);
                *self.loops.borrow_mut() = loops;
                r?;
                Ok(false)
            }
            Stmt::Return { value: None, .. } if self.infer.is_some() => {
                self.infer.as_ref().unwrap().borrow_mut().push(Type::Void);
                Ok(true)
            }
            Stmt::Return { value: Some(value), .. } if self.infer.is_some() => {
                let vt = self.value_expr(value, scopes, Mode::Value(None))?;
                self.infer.as_ref().unwrap().borrow_mut().push(vt);
                Ok(true)
            }
            Stmt::Return { value: None, span } => {
                if self.ret != Type::Void {
                    return Err(CompileError::new(
                        format!("missing return value: this function returns `{}`", self.ret),
                        *span,
                    ));
                }
                Ok(true)
            }
            Stmt::Return { value: Some(value), .. } => {
                let expected = if self.ret == Type::Void { None } else { Some(self.ret.clone()) };
                let vt = self.value_expr(value, scopes, Mode::Value(expected))?;
                if self.ret == Type::Void && self.spawned {
                    return Err(CompileError::new("a `spawn` block gives no value: `return;` ends its process", value.span));
                }
                if self.ret == Type::Void {
                    return Err(CompileError::new(
                        "a `void` function cannot return a value (use `return;`)",
                        value.span,
                    ));
                }
                coerce(&self.ret, value, &vt)?;
                Ok(true)
            }
            Stmt::If { cond, then_body, else_body, fill, .. } => {
                if *fill {
                    self.check_fill(cond, scopes)?;
                }
                let test = compares_atom(cond).then(|| cond.clone());
                let ct = self.expr(cond, scopes)?;
                expect_type(&Type::Bool, &ct, cond.span)?;
                let start = scopes.facts.clone();
                if let Some(test) = &test {
                    self.assume(test, true, scopes);
                }
                let t = self.block(then_body, scopes)?;
                let then = std::mem::replace(&mut scopes.facts, start);
                if let Some(test) = &test {
                    self.assume(test, false, scopes);
                }
                let e = match else_body {
                    Some(body) => self.block(body, scopes)?,
                    None => false,
                };
                // After it: what holds at the end of each block that goes on.
                if e {
                    scopes.facts = then;
                } else if !t {
                    join_facts(&mut scopes.facts, &then);
                }
                Ok(t && e)
            }
            Stmt::Expr { expr, .. } if matches!(expr.kind, ExprKind::Match(..)) => {
                let (_, returns) = self.match_expr(expr, scopes, Mode::Stmt)?;
                Ok(returns)
            }
            // `raise "text";` ends the function.
            Stmt::Expr { expr, .. } if matches!(expr.kind, ExprKind::Raise(_)) => {
                self.raise(expr, scopes)?;
                Ok(true)
            }
            Stmt::Expr { expr, .. } => {
                if let ExprKind::For(f) = &expr.kind {
                    if let ForBody::Each(body) = &f.body {
                        scopes.before_loop(&[body]);
                    }
                }
                let expr_as_written = has_unchecked(expr).then(|| expr.clone());
                self.expr(expr, scopes)?;
                if let Some(e) = expr_as_written {
                    scopes.learn_reads(&e);
                }
                Ok(false)
            }
        }
    }

    /// `port ??= 80;`: the type `port` is declared with has a `#none` to
    /// fill, and no `Ok(value)` that would keep its wrapping.
    #[inline(never)]
    fn check_fill(&self, cond: &Expr, scopes: &Scopes) -> Result<()> {
        let ExprKind::Binary(_, read, _) = &cond.kind else { unreachable!("`x == #none`") };
        let places: Vec<Place> = scopes.place(read).into_iter().collect();
        let t = self.expr(&mut (**read).clone(), &scopes.without(&places))?;
        let x = read.written().filter(|w| !w.contains('@')).unwrap_or_else(|| "this".into());
        let members = t.members();
        let is_ok = |m: &Type| matches!(m, Type::Tuple(ts) if ts.len() == 2 && ts[0] == Type::AtomLit("ok".into()));
        if members.iter().any(is_ok) {
            return Err(CompileError::new(
                format!("`??=` gives a value to what is `#none`, and `{t}` keeps its value in `Ok(...)`: take it out with `??`, as in `const value = {x} ?? ...;`"),
                read.span,
            ));
        }
        if !members.contains(&Type::AtomLit("none".into())) {
            let hint = match &read.kind {
                ExprKind::Index(..) => ". A missing key raises `badkey`; to add it, write `if (!Map.has_key(...)) { ... }`",
                _ => "",
            };
            return Err(CompileError::new(format!("this `??=` can never run: `{x}` is a `{t}`, which has no `#none`{hint}"), read.span));
        }
        Ok(())
    }

    /// Variable `name` was just given a value of type `given`: until the
    /// next assignment it is one of the members that takes it.
    fn assigned(&self, name: &str, given: Option<Type>, scopes: &mut Scopes) {
        let Some(level) = scopes.level(name) else { return };
        let declared = scopes.stack[level][name].clone();
        if let Some(now) = given.and_then(|t| landing(&declared, &t)) {
            scopes.learn(Place { level, name: name.to_string(), steps: Vec::new() }, now, &declared);
        }
    }

    /// [`FnCtx::assigned`] for a field or key: `read` reads it.
    #[inline(never)]
    fn assigned_part(&self, read: &Expr, given: Option<Type>, scopes: &mut Scopes) {
        let Some(place) = scopes.place(read).filter(|p| !p.steps.is_empty()) else { return };
        let Ok(declared) = self.expr(&mut read.clone(), scopes) else { return };
        if let Some(now) = given.and_then(|t| landing(&declared, &t)) {
            scopes.learn(place, now, &declared);
        }
    }

    /// Narrows `scopes` to where condition `c` is `truth`: `==` and `!=`
    /// with an atom, on a variable, field or key of a union type, and two
    /// keys that differ.
    #[inline(never)]
    fn assume(&self, c: &Expr, truth: bool, scopes: &mut Scopes) {
        if !matches!(c.kind, ExprKind::Unary(UnOp::Not, _) | ExprKind::Binary(BinOp::And | BinOp::Or, ..)) {
            scopes.learn_reads(c);
        }
        if let Some((m, k)) = key_asked(c).filter(|_| truth) {
            // (Not a function of the program's own.)
            let lib = self.others.get("Map").and_then(|i| i.get("has_key")).is_some_and(|s| s.lib);
            let own = matches!(c.kind, ExprKind::Call(..)) && (scopes.level("has_key").is_some() || self.sigs.contains_key("has_key"));
            if lib && !own {
                scopes.learn_key(&Expr::new(ExprKind::Index(Box::new(m.clone()), Box::new(k.clone())), c.span));
            }
        }
        match &c.kind {
            ExprKind::Unary(UnOp::Not, x) => self.assume(x, !truth, scopes),
            ExprKind::Binary(op @ (BinOp::And | BinOp::Or), a, b) if compares_atom(c) => {
                if (*op == BinOp::And) == truth {
                    self.assume(a, truth, scopes);
                    self.assume(b, truth, scopes);
                } else {
                    // One of them decided: the left one, or the right one
                    // after the left did not.
                    let start = scopes.facts.clone();
                    self.assume(a, truth, scopes);
                    let first = std::mem::replace(&mut scopes.facts, start);
                    self.assume(a, !truth, scopes);
                    self.assume(b, truth, scopes);
                    join_facts(&mut scopes.facts, &first);
                }
            }
            ExprKind::Binary(op @ (BinOp::Eq | BinOp::Ne), a, b) => {
                let equal = (*op == BinOp::Eq) == truth;
                if !equal && is_key(a) && is_key(b) {
                    let (x, y) = (scopes.step(a), scopes.step(b));
                    if x != Step::Any && y != Step::Any && x != y {
                        scopes.facts.apart.insert((x.clone(), y.clone()));
                        scopes.facts.apart.insert((y, x));
                    }
                }
                let (x, atom) = match (&a.kind, &b.kind) {
                    (_, ExprKind::Atom(at)) => (a, at),
                    (ExprKind::Atom(at), _) => (b, at),
                    _ => return,
                };
                let Some(place) = scopes.place(x) else { return };
                let Ok(now) = self.expr(&mut (**x).clone(), scopes) else { return };
                let atom = Type::AtomLit(atom.clone());
                let keep = |m: &Type| if equal { !Type::disjoint(m, &atom) } else { *m != atom };
                if !now.members().iter().any(keep) {
                    scopes.facts.never = true;
                } else if let Some(left) = only_members(&now, &keep) {
                    let declared = scopes.facts.places.get(&place).map_or(now, |f| f.declared.clone());
                    scopes.learn(place, left, &declared);
                }
            }
            _ => {}
        }
    }

    /// Checks the value a `match` (or a pattern) takes apart: its type, and
    /// the type it is declared with, when it is narrowed here. The value is
    /// then typed as declared: a pattern may be for a member it cannot be
    /// here.
    fn subject(&self, value: &mut Expr, scopes: &Scopes) -> Result<(Type, Type)> {
        match scopes.fact(value) {
            Some((place, fact)) => Ok((fact.now.clone(), self.expr(value, &scopes.without(&[place]))?)),
            None => {
                let t = self.expr(value, scopes)?;
                Ok((t.clone(), t))
            }
        }
    }

    /// `raise text`: the text is a `string`, or a `Failure` of `try`, which
    /// is raised again as it was.
    fn raise(&self, e: &mut Expr, scopes: &Scopes) -> Result<()> {
        let ExprKind::Raise(text) = &mut e.kind else { unreachable!() };
        let t = self.expr(text, scopes)?;
        let failure = matches!(&t, Type::Struct(n, _) if n == crate::builtin::FAILURE);
        if t != Type::String && !failure {
            return Err(CompileError::new(format!("`raise` takes a `string`, the error's text, or a `Failure` that `try` gave; found `{t}`"), text.span));
        }
        e.ty = Some(Type::Void);
        Ok(())
    }

    /// The value of `let` or `return`: a `match` there may have block arms.
    fn value_expr(&self, e: &mut Expr, scopes: &mut Scopes, mode: Mode) -> Result<Type> {
        let written = has_unchecked(e).then(|| e.clone());
        let t = self.value_expr_here(e, scopes, mode)?;
        if let Some(e) = written {
            scopes.learn_reads(&e);
        }
        Ok(t)
    }

    fn value_expr_here(&self, e: &mut Expr, scopes: &mut Scopes, mode: Mode) -> Result<Type> {
        if let (ExprKind::Lambda(_) | ExprKind::Var(_) | ExprKind::FnRef(..) | ExprKind::List(_) | ExprKind::ListCons(..) | ExprKind::ListConcat(..) | ExprKind::Map(_), Mode::Value(expected)) = (&e.kind, &mode) {
            return self.expr_expecting(e, expected.as_ref(), scopes);
        }
        if let (true, Mode::Value(expected)) = (has_bare_lambda(e), &mode) {
            return self.expr_expecting(e, expected.as_ref(), scopes);
        }
        // `let add: (Money) -> Money = price.add;`
        if let (ExprKind::Field(..) | ExprKind::MethodCall(..) | ExprKind::RemoteCall(..), Mode::Value(Some(expected @ Type::Fn(..)))) = (&e.kind, &mode) {
            return self.expr_expecting(e, Some(expected), scopes);
        }
        if let (true, Mode::Value(expected)) = (self.is_generic_start(e), &mode) {
            return self.expr_expecting(e, expected.as_ref(), scopes);
        }
        if matches!(e.kind, ExprKind::Match(..)) {
            Ok(self.match_expr(e, scopes, mode)?.0)
        } else if let (ExprKind::Cond(..), Mode::Value(expected)) = (&e.kind, &mode) {
            self.cond_expr(e, expected.as_ref(), scopes)
        } else if let (ExprKind::Default(..), Mode::Value(expected)) = (&e.kind, &mode) {
            self.default_expr(e, expected.as_ref(), scopes)
        } else {
            self.expr(e, scopes)
        }
    }

    fn expr(&self, e: &mut Expr, scopes: &Scopes) -> Result<Type> {
        let span = e.span;
        let t = self.expr_known(e, scopes)?;
        if UNKNOWN_RETURNS.with(|u| u.get()) {
            if let Some(n) = pending_in(&t) {
                return Err(self.pending(&n, span));
            }
        }
        Ok(t)
    }

    /// The error for a value whose type is the return type of `name`, not
    /// known (yet): while finding return types, one `stmts` takes back.
    fn pending(&self, name: &str, span: Span) -> CompileError {
        if INFERRING.with(|i| i.get()) {
            return CompileError { message: format!("{PENDING}{name}"), span };
        }
        CompileError::new(format!("the return type of `{name}` is not written, and could not be found: write it there, or see the errors in its module"), span)
    }

    fn expr_known(&self, e: &mut Expr, scopes: &Scopes) -> Result<Type> {
        if scopes.facts.places.is_empty() || matches!(e.kind, ExprKind::Match(..) | ExprKind::Field(..) | ExprKind::Index(..) | ExprKind::Unchecked(..) | ExprKind::Lambda(_) | ExprKind::SpawnBlock(..) | ExprKind::For(_)) {
            return self.expr_here(e, scopes);
        }
        self.expr_narrowed(e, scopes)
    }

    /// Checks `e`, whose operands may be narrowed. What the narrower type
    /// does not allow is checked with the declared one: `port == #none` where
    /// `port` is known to be an `int`, or a generic call that takes its
    /// types from an `Option` known to be `#none`.
    #[inline(never)]
    fn expr_narrowed(&self, e: &mut Expr, scopes: &Scopes) -> Result<Type> {
        fn operand(e: &Expr) -> &Expr {
            match &e.kind {
                ExprKind::NamedArg(_, x) | ExprKind::Typed(x, _) => operand(x),
                _ => e,
            }
        }
        let places: Vec<Place> = e.children().into_iter().filter_map(|c| scopes.fact(operand(c)).map(|(p, _)| p)).collect();
        if places.is_empty() {
            return self.expr_here(e, scopes);
        }
        let mut copy = e.clone();
        let (want, explicit, pipe) = (self.want.borrow().clone(), self.explicit.borrow().clone(), self.pipe.borrow().clone());
        let (try_ok, spawning) = (self.try_ok.get(), self.spawning.get());
        let err = match self.expr_here(e, scopes) {
            Ok(t) => return Ok(t),
            Err(err) => err,
        };
        *self.want.borrow_mut() = want;
        *self.explicit.borrow_mut() = explicit;
        *self.pipe.borrow_mut() = pipe;
        self.try_ok.set(try_ok);
        self.spawning.set(spawning);
        let t = self.expr_here(&mut copy, &scopes.without(&places)).map_err(|_| err)?;
        *e = copy;
        Ok(t)
    }

    fn expr_here(&self, e: &mut Expr, scopes: &Scopes) -> Result<Type> {
        let span = e.span;
        if !self.spawning.get() {
            if let Some(ordered) = in_written_order(e) {
                *e = ordered;
            }
        }
        if matches!(e.kind, ExprKind::Match(..)) {
            let mut inner = scopes.clone();
            return Ok(self.match_expr(e, &mut inner, Mode::Nested)?.0);
        }
        if matches!(e.kind, ExprKind::Cond(..)) {
            return self.cond_expr(e, None, scopes);
        }
        if matches!(e.kind, ExprKind::Default(..)) {
            return self.default_expr(e, None, scopes);
        }
        // `decode(text)`, `decode` as a value: a function of another
        // module, by a `use` line, unless a variable or this module's
        // function has the name.
        self.used_functions(e, scopes);
        self.pick_function(e, scopes)?;
        // `App.on(node).Counter`.
        if matches!(e.kind, ExprKind::Field(..)) {
            if let Some((sup, path)) = self.on_node_path(e, scopes) {
                return self.on_node(e, &sup, &path, scopes);
            }
        }
        let ty = match &mut e.kind {
            ExprKind::Match(..) | ExprKind::Cond(..) | ExprKind::Default(..) => unreachable!(),
            ExprKind::Unchecked(..) => return self.unchecked_read(e, scopes),
            // An argument of a pattern used as a value (see `crate::patterns`):
            // checked against its parameter's type, then the value itself.
            ExprKind::Typed(..) => {
                let ExprKind::Typed(mut inner, want) = std::mem::replace(&mut e.kind, ExprKind::Bool(false)) else { unreachable!() };
                let t = self.expr_expecting(&mut inner, Some(&want), scopes)?;
                coerce(&want, &mut inner, &t)?;
                // A `float` for good, also where a `number` is expected (see
                // [`as_number`]).
                inner.kind = match inner.kind {
                    ExprKind::ToFloat(x) if want == Type::Float => match x.kind {
                        ExprKind::Int(n) => ExprKind::Float(format!("{n}.0")),
                        _ => ExprKind::Cast(Type::Float, x),
                    },
                    k => k,
                };
                *e = *inner;
                want
            }
            // (Checked again, in a lambda's body.)
            ExprKind::IsType(inner, t) => {
                let t = t.clone();
                self.expr(inner, scopes)?;
                result_of(t)
            }
            ExprKind::TypeArgs(..) => {
                let ExprKind::TypeArgs(mut inner, types) = std::mem::replace(&mut e.kind, ExprKind::Bool(false)) else { unreachable!() };
                *self.explicit.borrow_mut() = Some((inner.span, types.clone()));
                let t = self.expr(&mut inner, scopes);
                let left = self.explicit.borrow_mut().take();
                let t = t?;
                if left.is_some() {
                    return Err(CompileError::new(
                        "type arguments `<...>` go only after the name of a generic function in a call, as in `List.first<int>(xs)`",
                        span,
                    ));
                }
                let inline = match &inner.kind {
                    ExprKind::Call(f, _) => self.sigs.get(f),
                    ExprKind::RemoteCall(m, f, _) => self.others.get(m).and_then(|i| i.get(f)),
                    _ => None,
                }
                .is_some_and(|s| s.inline);
                e.kind = if inline { ExprKind::TypeArgs(inner, types) } else { inner.kind };
                t
            }
            ExprKind::For(f) => self.for_expr(f, scopes, span)?,
            ExprKind::Bytes(segs) => {
                if self.pure {
                    if let Some(seg) = segs.iter().find(|s| matches!(s.kind, SegKind::Int { bits, .. } if bits % 8 != 0)) {
                        return Err(CompileError::new("cannot use an integer segment of a part of a byte (`u4(x)`) in a pure function yet", seg.span));
                    }
                }
                self.bytes_expr(segs, span, scopes)?
            }
            ExprKind::Template(pieces) => {
                for piece in pieces.iter_mut() {
                    if let TemplatePiece::Value(v) = piece {
                        let mut t = self.expr(v, scopes)?;
                        if matches!(t, Type::Struct(..)) && implicit_cast(&Type::String, v, &t)? {
                            t = Type::String;
                        }
                        printable(&t, v.span)?;
                        // Native code knows an atom's text only from its type.
                        if self.pure && t.members().contains(&Type::Atom) {
                            return Err(CompileError::new(
                                format!("cannot put an `atom` into a string in a pure function yet (`${{...}}` takes atom literals such as `#ok`, and unions of them); found `{t}`"),
                                v.span,
                            ));
                        }
                    }
                }
                Type::String
            }
            ExprKind::Sql(lit) => {
                if matches!(crate::sql::schema(), crate::sql::Schema::Missing) {
                    return Err(crate::sql::missing_error(span));
                }
                if self.pure {
                    return Err(CompileError::new("cannot use `sql\"...\"` in a pure function", span));
                }
                for piece in lit.pieces.iter_mut() {
                    if let SqlPiece::Value { value, merge, conv, .. } = piece {
                        let mut t = self.expr(value, scopes)?;
                        // How a value goes in depends on the type it is
                        // declared with (`#none` is NULL, and a `Json`'s
                        // `#null` is not); only that it is not NULL counts.
                        if let Some((_, fact)) = scopes.fact(value) {
                            let none = Type::AtomLit("none".into());
                            let there = if fact.now.members().contains(&none) { None } else { only_members(&fact.declared, &|m| *m != none) };
                            t = there.filter(|t| crate::sql::param_conv(t, &sql_types()).is_ok()).unwrap_or_else(|| fact.declared.clone());
                        }
                        if t == sql_type() {
                            *merge = true;
                        } else {
                            *conv = Some(crate::sql::param_conv(&t, &sql_types()).map_err(|m| CompileError::new(m, value.span))?);
                        }
                        // What the query is checked with (`crate::sql::check_function`).
                        value.ty = Some(t);
                    }
                }
                crate::sql::check_text(lit, span)?;
                lit.checked = true;
                sql_type()
            }
            ExprKind::Html(lit) => {
                if self.pure {
                    return Err(CompileError::new("cannot use `html\"...\"` in a pure function", span));
                }
                crate::html::check(lit, span)?;
                for piece in lit.pieces.iter_mut() {
                    if let HtmlPiece::Value { value, place, .. } = piece {
                        // (A literal may be checked more than once.)
                        if matches!(&value.kind, ExprKind::ExternCall(c) if c.module == "Potion.html@") {
                            continue;
                        }
                        let place = place.as_ref().expect("checked");
                        let mut t = self.expr(value, scopes)?;
                        if *place == crate::html::Place::Text && has_renderable(&t) {
                            t = self.render(value, &t, scopes)?;
                        }
                        if matches!(t, Type::Struct(..)) && implicit_cast(&Type::String, value, &t)? {
                            t = Type::String;
                        }
                        crate::html::writable(&t, place, value.span)?;
                        let content = |m: &Type| *m == crate::html::html_type() || matches!(m, Type::List(_)) || *m == Type::AtomLit("none".into());
                        if *place == crate::html::Place::Text && t.members().iter().all(content) {
                            continue;
                        }
                        // `Potion.html@` writes the rest (in lib/Html.potion).
                        let text = matches!(place, crate::html::Place::Text | crate::html::Place::Plain) && t == Type::String;
                        let function = if text { "escape" } else { place.function() };
                        let mut args = Vec::new();
                        if let crate::html::Place::Attribute(name, _) = place {
                            args.push(Expr { ty: Some(Type::String), ..Expr::new(ExprKind::Str(name.clone()), value.span) });
                        }
                        let at = value.span;
                        args.push(std::mem::replace(value, Expr::new(ExprKind::Bool(true), at)));
                        value.kind = ExprKind::ExternCall(ExternCall { module: "Potion.html@".into(), function: function.into(), args, check: false, rust: None, quiet: None });
                        value.ty = Some(Type::unknown());
                    }
                }
                crate::html::html_type()
            }
            ExprKind::Raise(_) => {
                return Err(CompileError::new(
                    "`raise` is a statement (`raise \"text\";`) or the value of a `match` arm (`_ -> raise \"text\"`)",
                    span,
                ))
            }
            ExprKind::TryCatch(inner) => {
                if self.pure {
                    return Err(CompileError::new("cannot use `try` in a pure function yet", span));
                }
                fn has_question(e: &Expr) -> Option<Span> {
                    match &e.kind {
                        ExprKind::Try(_) => Some(e.span),
                        ExprKind::Lambda(_) | ExprKind::SpawnBlock(..) => None,
                        _ => e.children().into_iter().find_map(has_question),
                    }
                }
                if let Some(at) = has_question(inner) {
                    return Err(CompileError::new(
                        "`?` cannot be used inside `try`, which gives errors as a value: put it after, as in `try f(x)?`",
                        at,
                    ));
                }
                let t = self.expr(inner, scopes)?;
                let failure = Type::Struct(crate::builtin::FAILURE.into(), Vec::new());
                let failed = Type::Tuple(vec![Type::AtomLit("error".into()), failure]);
                let ok = if t == Type::Void { Type::AtomLit("ok".into()) } else { Type::Tuple(vec![Type::AtomLit("ok".into()), t]) };
                Type::union(vec![ok, failed]).map_err(|m| CompileError::new(m, span))?
            }
            ExprKind::NamedArg(name, _) if name == SPREAD => {
                return Err(misplaced_spread(span));
            }
            ExprKind::NamedArg(name, _) => {
                return Err(CompileError::new(
                    format!("`{name}: ...` names a parameter, and only a function called by its name has them: a function value takes its arguments by position"),
                    span,
                ))
            }
            ExprKind::StructLit(..) => return Ok(e.ty.clone().expect("made typed by the type checker")),
            ExprKind::MethodCall(..) => return self.method_call(e, scopes),
            // `App.on(node)` alone.
            ExprKind::RemoteCall(m, f, _) if f == "on" && scopes.lookup(m).is_none() && self.is_supervisor(m) => {
                return Err(CompileError::new(format!("`{m}.on(node)` reaches the servers of that node: name one, as in `{m}.on(node).Cache`"), span));
            }
            // `App.Cart(42)`: a server supervisor `App` opens per key.
            ExprKind::RemoteCall(m, f, _) if resolve_upper(f) && scopes.lookup(m).is_none() && self.is_supervisor(m) => {
                let ExprKind::RemoteCall(m, f, args) = std::mem::replace(&mut e.kind, ExprKind::Bool(false)) else { unreachable!() };
                let target = Expr::new(ExprKind::Field(Box::new(Expr::new(ExprKind::Var(m), span)), f), span);
                e.kind = ExprKind::MethodCall(Box::new(target), KEYED.into(), args);
                return self.method_call(e, scopes);
            }
            // `ada.birthday()`, `order.user.birthday()`: the parser's guess was
            // a module; a variable of a struct type wins.
            ExprKind::RemoteCall(m, _, _) if self.struct_receiver(m, scopes, span).is_some() => {
                let ExprKind::RemoteCall(m, f, args) = std::mem::replace(&mut e.kind, ExprKind::Bool(false)) else { unreachable!() };
                let recv = self.struct_receiver(&m, scopes, span).unwrap();
                e.kind = ExprKind::MethodCall(Box::new(recv), f, args);
                return self.method_call(e, scopes);
            }
            // `User("Ada", age: 36)`: a struct construction.
            ExprKind::Call(name, _) if !self.sigs.contains_key(name.as_str()) && scopes.lookup(name).is_none() && self.struct_sig(name).is_some() => {
                return self.construct(e, scopes);
            }
            ExprKind::Receive(after) => {
                if self.pure {
                    return Err(CompileError::new("`receive` can never be used in a pure function: it has side effects", span));
                }
                if self.in_lambda {
                    return Err(CompileError::new("`receive` cannot be used inside a lambda", span));
                }
                let Some(t) = self.receives.clone() else {
                    if self.spawned {
                        return Err(CompileError::new("`receive` needs the type of the messages: write `spawn receives T { ... }`", span));
                    }
                    return Err(CompileError::new(
                        format!("`receive` needs the type of the messages: write `receives T` after the return type of `{}`", self.name),
                        span,
                    ));
                };
                if let Some(time) = after {
                    let tt = self.expr(time, scopes)?;
                    if !matches!(tt, Type::Int | Type::Int64) {
                        return Err(CompileError::new(format!("the time of `after` is an `int` (milliseconds), found `{tt}`"), time.span));
                    }
                }
                t
            }
            ExprKind::Spawn(call, linked) => {
                let word = if *linked { "spawn_link" } else { "spawn" };
                if self.pure {
                    return Err(CompileError::new(format!("`{word}` can never be used in a pure function: it has side effects"), span));
                }
                let before = self.spawning.replace(true);
                let result = self.expr(call, scopes);
                self.spawning.set(before);
                result?;
                let sig = match &call.kind {
                    ExprKind::Call(name, _) => self.sigs.get(name.as_str()),
                    ExprKind::RemoteCall(m, f, _) => self.others.get(m.as_str()).and_then(|i| i.get(f.as_str())),
                    _ => None,
                };
                let Some(sig) = sig else {
                    return Err(CompileError::new(format!("`{word}` starts a Potion function, not an extern one"), call.span));
                };
                if sig.inline {
                    return Err(CompileError::new(
                        format!("`{word}` cannot start an `inline` function, which has no BEAM function of its own: start a function that calls it"),
                        call.span,
                    ));
                }
                Type::pid(sig.receives.clone().unwrap_or(Type::Void))
            }
            // The built-in functions (`native function` in lib/Core.potion), unless
            // the module has its own function of that name.
            ExprKind::Call(name, args) if !self.sigs.contains_key(name.as_str()) && scopes.lookup(name).is_none() && crate::builtin::native_function(name).is_some() => {
                if name == "fields" {
                    return Err(CompileError::new("`fields<T>()` works in a default body of an interface, where `T` is the struct that implements it: `interface Table for T { function columns(): list<string> -> [f in fields<T>() -> f.name]; }`", span));
                }
                if self.pure {
                    return Err(CompileError::new(format!("`{name}` can never be used in a pure function: it has side effects"), span));
                }
                if name == "self" {
                    if self.in_lambda {
                        return Err(CompileError::new("`self()` cannot be used inside a lambda: take it before, as in `let me = self();`", span));
                    }
                    if !args.is_empty() {
                        return Err(CompileError::new("`self()` takes no arguments", span));
                    }
                    let t = self.receives.clone().or_else(|| self.server_self.clone()).unwrap_or(Type::Void);
                    if t == Type::Void && self.server_self.is_none() && !self.spawned {
                        note_self(span);
                    }
                    e.kind = ExprKind::ExternCall(ExternCall { module: "erlang".into(), function: "self".into(), args: vec![], check: false, rust: None, quiet: None });
                    Type::pid(t)
                } else if name == "monitor" {
                    if args.len() != 2 {
                        return Err(CompileError::new("`monitor` takes a process and a key: `monitor(client, name)`", span));
                    }
                    if self.in_lambda {
                        return Err(CompileError::new("`monitor` cannot be used inside a lambda: its message comes to the process that calls it", span));
                    }
                    // A server as it is (a pid, a registered name, a key):
                    // the run time watches the process there now, or sends
                    // `#noproc` at once.
                    let pt = self.expr(&mut args[0], scopes)?;
                    if !(pt.is_kind("pid") || matches!(pt, Type::Server(_))) {
                        return Err(CompileError::new(format!("`monitor` watches a process, a `pid<T>` or a server; found `{pt}`"), args[0].span));
                    }
                    if let Some(s) = extern_server_of(&pt) {
                        return Err(extern_process("monitor", s, args[0].span));
                    }
                    let kt = self.expr(&mut args[1], scopes)?;
                    // This process gets `Down<K>`: it must take it.
                    let Some(own) = self.receives.clone().or_else(|| self.server_self.clone()) else {
                        return Err(CompileError::new(
                            format!(
                                "`monitor` sends `Down<{kt}>` to this process when the other one ends, and `{}` takes no messages: write `receives Down<{kt}>` after its return type (or take it in a server's `receive`)",
                                self.name
                            ),
                            span,
                        ));
                    };
                    let members = match &own {
                        Type::Union(ms) => ms.clone(),
                        t => vec![t.clone()],
                    };
                    let fits = members.iter().find_map(|m| match m {
                        Type::Tuple(ts) if ts.len() == 3 && ts[0] == Type::AtomLit("down".into()) && {
                            // Its reason takes every `ExitReason`.
                            let reason = Type::union(vec![
                                Type::AtomLit("normal".into()),
                                Type::AtomLit("shutdown".into()),
                                Type::AtomLit("noproc".into()),
                                Type::Tuple(vec![Type::AtomLit("crash".into()), Type::String]),
                            ])
                            .unwrap();
                            let mut probe = Expr::new(ExprKind::Var("reason@".into()), span);
                            probe.ty = Some(reason.clone());
                            coerce(&ts[2], &mut probe, &reason).is_ok()
                        } => {
                            let mut trial = args[1].clone();
                            coerce(&ts[1], &mut trial, &kt).ok().map(|_| trial)
                        }
                        _ => None,
                    });
                    let Some(key) = fits else {
                        return Err(CompileError::new(
                            format!("`monitor` sends `Down<{kt}>` to this process when the other one ends, and it takes `{own}`: add `| Down<{kt}>` to the messages it takes"),
                            args[1].span,
                        ));
                    };
                    args[1] = key;
                    let args = std::mem::take(args);
                    e.kind = ExprKind::ExternCall(ExternCall { module: crate::codegen::MONITOR_MODULE.into(), function: "monitor".into(), args, check: false, rust: None, quiet: None });
                    tagged_ref("monitor")
                } else if name == "link" || name == "unlink" {
                    if args.len() != 1 {
                        return Err(CompileError::new(format!("`{name}` takes a process: `{name}(worker)`"), span));
                    }
                    let pt = self.expr(&mut args[0], scopes)?;
                    if !(pt.is_kind("pid") || matches!(pt, Type::Server(_))) {
                        return Err(CompileError::new(format!("`{name}` takes a process, a `pid<T>` or a server; found `{pt}`"), args[0].span));
                    }
                    if let Some(s) = extern_server_of(&pt) {
                        return Err(extern_process(name, s, args[0].span));
                    }
                    let args = std::mem::take(args);
                    e.kind = ExprKind::ExternCall(ExternCall { module: crate::codegen::MONITOR_MODULE.into(), function: name.clone(), args, check: false, rust: None, quiet: None });
                    Type::Void
                } else if name == "demonitor" {
                    if args.len() != 1 {
                        return Err(CompileError::new("`demonitor` takes the `ref<#monitor>` that `monitor` gave", span));
                    }
                    let t = self.expr(&mut args[0], scopes)?;
                    coerce(&tagged_ref("monitor"), &mut args[0], &t)?;
                    let args = std::mem::take(args);
                    e.kind = ExprKind::ExternCall(ExternCall { module: crate::codegen::MONITOR_MODULE.into(), function: "demonitor".into(), args, check: false, rust: None, quiet: None });
                    Type::Void
                } else if name == "sleep" {
                    if args.len() != 1 {
                        return Err(CompileError::new("`sleep` takes the time to wait, in milliseconds: `sleep(100)`", span));
                    }
                    let t = self.expr(&mut args[0], scopes)?;
                    coerce(&Type::Int, &mut args[0], &t)?;
                    e.kind = ExprKind::ExternCall(ExternCall { module: "timer".into(), function: "sleep".into(), args: std::mem::take(args), check: false, rust: None, quiet: None });
                    Type::Void
                } else if name == "annotations" {
                    let given = {
                        let mut cell = self.explicit.borrow_mut();
                        if cell.as_ref().is_some_and(|(at, _)| *at == span) { cell.take().map(|(_, ts)| ts) } else { None }
                    };
                    // `annotations<Label, Field, T>()`: of a type. (The value is
                    // an `IsType` that holds it, see `crate::comptime`.)
                    let (types, of) = match given {
                        Some(mut ts) if ts.len() == 3 => {
                            let of = ts.pop();
                            (Some(ts), of)
                        }
                        ts => (ts, None),
                    };
                    let Some([v, place]) = types.map(<[Type; 2]>::try_from).and_then(|r| r.ok()) else {
                        return Err(CompileError::new(
                            "`annotations` takes two type arguments, what the annotation gives and what it goes on: `annotations<Route, Fn<..., Request, Reply>>(value)`, or a third, the struct, and no value: `annotations<string, Field, User>()`",
                            span,
                        ));
                    };
                    if let Some(t) = of {
                        if !args.is_empty() {
                            return Err(CompileError::new(format!("`annotations<{v}, {place}, {t}>()` is about a struct's type and takes no value: leave out the value, or the third type argument"), span));
                        }
                        if !matches!(&place, Type::Struct(n, _) if n == crate::builtin::FIELD) {
                            return Err(CompileError::new(format!("`annotations<{v}, {place}, {t}>()` has no value to call the functions on: write `annotations<{v}, {place}>(value)`; the struct as third type argument is for `Field`"), span));
                        }
                        if !matches!(t, Type::Struct(..) | Type::Var(_)) {
                            return Err(CompileError::new(format!("only a struct's fields have annotations, and `{t}` is not a struct"), span));
                        }
                        args.push(Expr::new(ExprKind::IsType(Box::new(Expr::new(ExprKind::Atom("type".into()), span)), t), span));
                    }
                    if args.len() != 1 {
                        return Err(CompileError::new("`annotations` takes the value whose struct has the annotations: `annotations<Route, Fn<..., Request, Reply>>(orders)`", span));
                    }
                    if { let mut vs = Vec::new(); v.vars(&mut vs); place.vars(&mut vs); !vs.is_empty() } {
                        return Err(CompileError::new("the type arguments of `annotations` are concrete types, not type parameters", span));
                    }
                    let call = annotated_call(&place).ok_or_else(|| {
                        CompileError::new(format!("`annotations<{v}, {place}>`: an annotation goes on a struct's field (`Field`) or on a function (a function type)"), span)
                    })?;
                    self.expr(&mut args[0], scopes)?;
                    let tag = Expr::new(ExprKind::Str(annotation_tag(&v, &place)), span);
                    let value = args.pop().expect("one argument");
                    e.kind = ExprKind::ExternCall(ExternCall { module: crate::codegen::ANNOTATIONS_MODULE.into(), function: "of".into(), args: vec![value, tag], check: false, rust: None, quiet: None });
                    Type::List(Box::new(Type::Struct(crate::builtin::ANNOTATED.into(), vec![v, call])))
                } else if name == "cancel_timer" {
                    if args.len() != 1 {
                        return Err(CompileError::new("`cancel_timer` takes the `ref<#timer>` that `send_after` gave", span));
                    }
                    let t = self.expr(&mut args[0], scopes)?;
                    coerce(&tagged_ref("timer"), &mut args[0], &t)?;
                    // `erlang:cancel_timer/1` gives the milliseconds left, or
                    // `false` when the timer already fired (or was cancelled).
                    let mut inner = Expr::new(
                        ExprKind::ExternCall(ExternCall { module: "erlang".into(), function: "cancel_timer".into(), args: std::mem::take(args), check: false, rust: None, quiet: None }),
                        span,
                    );
                    inner.ty = Some(Type::Var("left@".into()));
                    e.kind = ExprKind::ExternCall(ExternCall { module: "erlang".into(), function: "is_integer".into(), args: vec![inner], check: false, rust: None, quiet: None });
                    Type::Bool
                } else {
                    let after = name == "send_after";
                    if !after && args.len() != 2 {
                        return Err(CompileError::new("`send` takes a process and a message: `send(pid, message)`", span));
                    }
                    if after && args.len() != 3 {
                        return Err(CompileError::new("`send_after` takes a process, a message and milliseconds: `send_after(pid, message, 1000)`", span));
                    }
                    let mut pt = self.expr(&mut args[0], scopes)?;
                    if let Some(s) = extern_server_of(&pt) {
                        return Err(extern_process(name, s, args[0].span));
                    }
                    let to_server = matches!(pt, Type::Server(_));
                    // A server takes the messages of its `receive`.
                    // (A server is sent to by its pid or its registered name, as is;
                    // one opened per key by its pid now: `'Potion.S':'dest@'/1`.)
                    if let Type::Server(state) = &pt {
                        if let Type::Struct(s, _) = &**state {
                            let inner = std::mem::replace(&mut args[0], Expr::new(ExprKind::Bool(false), span));
                            let at = inner.span;
                            let mut wrapped = Expr::new(
                                ExprKind::ExternCall(ExternCall { module: crate::codegen::beam_module(s), function: crate::codegen::DEST_OF_SERVER.into(), args: vec![inner], check: false, rust: None, quiet: None }),
                                at,
                            );
                            wrapped.ty = Some(pt.clone());
                            args[0] = wrapped;
                        }
                    }
                    if let Some(to) = converted(&pt) {
                        pt = to;
                    }
                    let Some(m) = pt.about("pid") else {
                        return Err(CompileError::new(format!("`{name}` needs a `pid<T>` or a server, found `{pt}`"), args[0].span));
                    };
                    if *m == Type::Void && self.spawned && matches!(&args[0].kind, ExprKind::ExternCall(c) if c.module == "erlang" && c.function == "self") {
                        return Err(CompileError::new(
                            "`self()` in a `spawn` block is the new process, which takes no messages: to send to the process that runs the `spawn`, take its pid before it, as in `const me = self();`",
                            args[0].span,
                        ));
                    }
                    if *m == Type::Void {
                        return Err(CompileError::new(
                            "this process takes no messages (`pid<void>`: its function has no `receives`, or its server no `receive`)",
                            args[0].span,
                        ));
                    }
                    let m = m.clone();
                    let mt = self.expr(&mut args[1], scopes)?;
                    coerce(&m, &mut args[1], &mt)
                        .map_err(|e| CompileError::new(format!("this process takes `{m}` messages: {}", e.message), e.span))?;
                    let mut args = std::mem::take(args);
                    if after {
                        let mt = self.expr(&mut args[2], scopes)?;
                        coerce(&Type::Int, &mut args[2], &mt)?;
                        // `erlang:send_after(Time, Dest, Msg)`; a server may be on
                        // another node, which that does not take.
                        args.rotate_right(1);
                        let module = if to_server { crate::codegen::ERLANG_HELPER_MODULE } else { "erlang" };
                        e.kind = ExprKind::ExternCall(ExternCall { module: module.into(), function: "send_after".into(), args, check: false, rust: None, quiet: None });
                        tagged_ref("timer")
                    } else {
                        e.kind = ExprKind::ExternCall(ExternCall { module: "erlang".into(), function: "send".into(), args, check: false, rust: None, quiet: None });
                        Type::Void
                    }
                }
            }
            ExprKind::Try(inner) => self.try_expr(inner, scopes, span)?,
            ExprKind::Pipe(..) => return self.pipe(e, scopes),
            ExprKind::Placeholder => match self.pipe.borrow().last() {
                Some(t) => t.clone(),
                None => {
                    return Err(CompileError::new(
                        "`_` stands for the value piped in: it can only be an argument of the call on the right of `|>`, as in `x |> f(a, _)`",
                        span,
                    ))
                }
            },
            // Integer literals are `int` (where an `int64` is expected, they
            // become one).
            ExprKind::Int(_) => Type::Int,
            ExprKind::ToFloat(inner) => {
                self.expr(inner, scopes)?;
                Type::Float
            }
            ExprKind::Cast(target, inner) => {
                let from = self.expr(inner, scopes)?;
                if matches!(from, Type::Struct(..)) || matches!(target, Type::Struct(..)) {
                    let target = target.clone();
                    if from != target {
                        e.kind = self.struct_cast(inner, &from, &target, span, scopes)?;
                    }
                    e.ty = Some(target.clone());
                    return Ok(target);
                }
                if !numeric(target) || !(numeric(&from) || number_union(&from)) {
                    let hint = match target {
                        Type::String if printable(&from, span).is_ok() => ": write `\"${x}\"`",
                        _ => "",
                    };
                    return Err(CompileError::new(format!("cannot cast `{from}` to `{target}`{hint}"), span));
                }
                let target = target.clone();
                // A cast from or to a `T` of `<T: number>`: what `T` is decides.
                if from != target && (number_var(&from).is_some() || number_var(&target).is_some()) {
                    let x = std::mem::replace(&mut **inner, Expr::new(ExprKind::Bool(false), span));
                    let call = match (&from, &target) {
                        (_, Type::Var(v)) => num_call("from", v, vec![x], span),
                        (_, Type::Float) => ExternCall { module: "erlang".into(), function: "float".into(), args: vec![x], check: false, rust: None, quiet: None },
                        (_, Type::Int64) => ExternCall { module: crate::codegen::NUM_MODULE.into(), function: "to_int64".into(), args: vec![x], check: false, rust: None, quiet: None },
                        _ => ExternCall { module: crate::codegen::NUM_MODULE.into(), function: "to_int".into(), args: vec![x], check: false, rust: None, quiet: None },
                    };
                    e.kind = ExprKind::ExternCall(call);
                }
                target
            }
            ExprKind::Float(_) => Type::Float,
            ExprKind::Bool(_) => Type::Bool,
            ExprKind::Atom(a) => Type::AtomLit(a.clone()),
            ExprKind::Str(_) => Type::String,
            ExprKind::Regex(..) => {
                if self.pure {
                    return Err(CompileError::new("cannot use a regex in a pure function yet", span));
                }
                Type::untagged("regex")
            }
            ExprKind::List(items) => {
                let elem = self.unify(items.iter_mut().collect(), scopes, "a list")?;
                Type::list(elem)
            }
            ExprKind::Tuple(items) => {
                let mut types = Vec::new();
                // (`...args` among the arguments of a call, see `call`.)
                let mut spread = false;
                for item in items.iter_mut() {
                    if matches!(&item.kind, ExprKind::NamedArg(n, _) if n == SPREAD) {
                        types.extend(spread_type(item, scopes)?);
                        spread = true;
                        continue;
                    }
                    let t = self.expr(item, scopes)?;
                    if t == Type::Void {
                        return Err(CompileError::new("a tuple cannot hold a `void` value", item.span));
                    }
                    types.push(t);
                }
                if spread { pack(&types) } else { Type::Tuple(types) }
            }
            ExprKind::Map(entries) => {
                let (keys, values): (Vec<&mut Expr>, Vec<&mut Expr>) = entries.iter_mut().map(|(k, v)| (k, v)).unzip();
                let k = self.map_keys(keys, scopes)?;
                let v = self.unify(values, scopes, "a map").map_err(|err| shorthand_hint(err, entries))?;
                Type::map(k, v)
            }
            ExprKind::MapUpdate(base, entries) => {
                let bt = self.expr(base, scopes)?;
                if let Type::Struct(s, args) = &bt {
                    // `{...user, age: 37}`: the same struct, some fields replaced.
                    let sig = self.struct_sig(s).cloned().ok_or_else(|| unknown_struct(s, base.span))?;
                    let fields = sig.fields.as_ref().unwrap();
                    let mut seen: Vec<String> = Vec::new();
                    for (k, v) in entries.iter_mut() {
                        let ExprKind::Atom(name) = &k.kind else {
                            return Err(CompileError::new(format!("`{{...value}}` of a struct `{bt}` replaces fields by name: `{{...value, age: 37}}`"), k.span));
                        };
                        let Some(field) = fields.iter().find(|f| f.name == *name) else {
                            return Err(CompileError::new(no_field(s, name, fields), k.span));
                        };
                        if seen.contains(name) {
                            return Err(CompileError::new(format!("field `{name}` is given twice"), k.span));
                        }
                        seen.push(name.clone());
                        k.ty = Some(Type::AtomLit(name.clone()));
                        let want = field_type(&sig, field, args, span)?;
                        let t = self.expr_expecting(v, Some(&want), scopes)?;
                        coerce(&want, v, &t)?;
                    }
                    bt.clone()
                } else {
                let Type::Map(kt, vt) = &bt else {
                    let message = match &bt {
                        Type::List(_) => format!(
                            "`{{...m}}` and `m[key] = value` need a map, found `{bt}`: a list is not changed at a position (build a new one, as with `List.map`)"
                        ),
                        Type::Union(ts) if ts.iter().any(|t| matches!(t, Type::Struct(..))) => format!(
                            "`{{...value}}` and `value.field = x` need one struct or a map, found `{bt}`: take the value apart with `match` first"
                        ),
                        _ => format!("`{{...m}}` needs a map, found `{bt}`"),
                    };
                    return Err(CompileError::new(message, base.span));
                };
                if has_unknown(&bt) {
                    return Err(CompileError::new("cannot update an empty map literal; write the new map instead", base.span));
                }
                let vt = (**vt).clone();
                for (k, v) in entries.iter_mut() {
                    let t = self.key(k, scopes)?;
                    coerce(kt, k, &t)?;
                    let t = self.expr_expecting(v, Some(&vt), scopes)?;
                    coerce(&vt, v, &t)?;
                }
                bt.clone()
                }
            }
            ExprKind::Field(target, field) => {
                let unchecked = self.unchecked.get().0;
                self.unchecked_target(target);
                if let ExprKind::Var(name) = &target.kind {
                    // `App.cache`: a supervisor's child, by its registered name.
                    if scopes.lookup(name).is_none() && self.is_supervisor(name) {
                        // `App.Cache`, `App.PaymentsEu.Ledger`: a server by its path
                        // from supervisor `App`, as the name it is registered under.
                        let ty = self.supervisor_path(name, field, span)?;
                        if let Type::Fn(keys, _) = &ty {
                            let example: Vec<&str> = keys.iter().map(|k| example_of(k)).collect();
                            return Err(CompileError::new(
                                format!("`{name}.{field}` is opened per key: give the key, as in `{name}.{field}({})`", example.join(", ")),
                                span,
                            ));
                        }
                        e.kind = server_handle(child_name(name, field), &ty, None, span);
                        e.ty = Some(ty.clone());
                        return Ok(ty);
                    }
                    if scopes.lookup(name).is_none() {
                        return Err(CompileError::new(
                            format!("unknown variable `{name}` (to call a function of module `{name}`, write `{name}.{field}()`)"),
                            target.span,
                        ));
                    }
                }
                // The expected type is for `ada.with_title`, not for `ada`.
                let want = self.want.borrow_mut().take();
                let tt = self.expr(target, scopes)?;
                *self.want.borrow_mut() = want;
                if matches!(&tt, Type::Map(kt, _) if **kt == Type::Atom || list_widens(&Type::Atom, kt)) {
                    let key = Expr::new(ExprKind::Atom(field.clone()), span);
                    self.key_there(unchecked, target, &key, &format!(".{field}"), scopes, span)?;
                }
                match &tt {
                    Type::Struct(s, args) => {
                        let sig = self.struct_sig(s).cloned().ok_or_else(|| unknown_struct(s, span))?;
                        let fields = sig.fields.as_ref().unwrap();
                        match fields.iter().find(|f| f.name == *field) {
                            Some(_) if sig.lib && s == crate::builtin::ANNOTATED && field == "call" && args.last() == Some(&Type::Void) => {
                                return Err(CompileError::new("an annotation of a field has no `call`, which is for those of functions: it has `value` and `name`", span));
                            }
                            Some(f) => field_type(&sig, f, args, span)?,
                            // `ada.with_value`: the function with `ada` filled in.
                            None => return self.method_value(e, scopes),
                        }
                    }
                    // `money.label`: the function with `money` filled in.
                    Type::Interface(..) => return self.method_value(e, scopes),
                    Type::Map(kt, vt) if !has_unknown(&tt) && (**kt == Type::Atom || list_widens(&Type::Atom, kt)) => (**vt).clone(),
                    Type::Map(kt, _) if !has_unknown(&tt) => {
                        return Err(CompileError::new(
                            format!("`.{field}` reads the atom key `#{field}`, but this map has `{kt}` keys: write `[\"{field}\"]` for a string key"),
                            span,
                        ))
                    }
                    _ => {
                        return Err(CompileError::new(
                            format!("`.{field}` reads a map with atom keys, found `{tt}`"),
                            target.span,
                        ))
                    }
                }
            }
            ExprKind::ListCons(heads, tail) => {
                let tt = self.expr(tail, scopes)?;
                let Type::List(tail_elem) = &tt else {
                    return Err(CompileError::new(format!("`...` in a list needs a list, found `{tt}`"), tail.span));
                };
                let mut types = Vec::new();
                for h in heads.iter_mut() {
                    let t = self.expr(h, scopes)?;
                    if t == Type::Void {
                        return Err(CompileError::new("a list cannot hold a `void` value", h.span));
                    }
                    types.push(t);
                }
                if **tail_elem != Type::Void {
                    types.push((**tail_elem).clone());
                }
                // Onto a list whose type takes the new elements: that type
                // (`[reason, ...reasons]` stays a `list<ExitReason>`).
                let fits = **tail_elem != Type::Void
                    && heads.iter().all(|h| h.ty.as_ref().is_some_and(|t| t == &**tail_elem || list_widens(tail_elem, t)));
                let elem = if fits { (**tail_elem).clone() } else { common_type(&types.iter().map(Type::widen).collect::<Vec<_>>()) };
                for h in heads.iter_mut() {
                    let t = h.ty.clone().expect("typed");
                    coerce(&elem, h, &t)?;
                }
                coerce(&Type::list(elem.clone()), tail, &tt)?;
                Type::list(elem)
            }
            ExprKind::ListConcat(a, b) => {
                let mut at = self.expr(a, scopes)?;
                let mut bt = self.expr(b, scopes)?;
                for (t, e) in [(&at, &**a), (&bt, &**b)] {
                    if !matches!(t, Type::List(_)) {
                        return Err(CompileError::new(format!("`...` in a list needs a list, found `{t}`"), e.span));
                    }
                }
                if at != bt {
                    if coerce(&at, b, &bt).is_ok() {
                        bt = at.clone();
                    } else if coerce(&bt, a, &at).is_ok() {
                        at = bt.clone();
                    }
                }
                if at != bt && !list_widens(&at, &bt) && !list_widens(&bt, &at) {
                    return Err(CompileError::new(format!("cannot join a `{at}` and a `{bt}`"), span));
                }
                if list_widens(&at, &bt) { at } else { bt }
            }
            ExprKind::MapMerge(a, b) => {
                let mut at = self.expr(a, scopes)?;
                let mut bt = self.expr(b, scopes)?;
                for (t, e) in [(&at, &**a), (&bt, &**b)] {
                    if !matches!(t, Type::Map(..)) {
                        return Err(CompileError::new(format!("`{{...m}}` needs a map, found `{t}`"), e.span));
                    }
                }
                if at != bt {
                    if coerce(&at, b, &bt).is_ok() {
                        bt = at.clone();
                    } else if coerce(&bt, a, &at).is_ok() {
                        at = bt.clone();
                    }
                }
                if at != bt && !list_widens(&at, &bt) && !list_widens(&bt, &at) {
                    return Err(CompileError::new(format!("cannot merge a `{at}` and a `{bt}`"), span));
                }
                if list_widens(&at, &bt) { at } else { bt }
            }
            ExprKind::Index(target, key) => {
                let unchecked = self.unchecked.get().0;
                self.unchecked_target(target);
                let written = (**key).clone();
                let tt = self.expr(target, scopes)?;
                let Type::Map(kt, vt) = &tt else {
                    let hint = if matches!(tt, Type::List(_)) {
                        " (take a list apart with `let [first, ...rest] = xs;`, or call `lists:nth/2` through `extern`)"
                    } else {
                        ""
                    };
                    return Err(CompileError::new(format!("only maps can be indexed with `[...]`, found `{tt}`{hint}"), target.span));
                };
                if has_unknown(&tt) {
                    return Err(CompileError::new("an empty map literal has no keys to read", target.span));
                }
                let t = self.expr(key, scopes)?;
                coerce(kt, key, &t)?;
                let shown = format!("[{}]", written.written().unwrap_or_else(|| "...".into()));
                self.key_there(unchecked, target, &written, &shown, scopes, span)?;
                (**vt).clone()
            }
            ExprKind::AsConst(name) => {
                if !self.in_lambda && !self.in_defer.get() && !self.spawned {
                    return Err(CompileError::new(format!("`{name} as const` is only for a lambda, a `defer` or a `spawn` block reading a variable from outside it"), span));
                }
                match scopes.lookup(name) {
                    Some(t) => t,
                    None => return Err(CompileError::new(format!("unknown variable `{name}`"), span)),
                }
            }
            ExprKind::Var(name) if matches!(scopes.lookup(name), Some(Type::Var(n)) if many(&n)) => {
                return Err(CompileError::new(format!("`{name}` is any number of values: it can only be passed on, as in `f(...{name})`"), span));
            }
            ExprKind::Var(name) => match scopes.lookup(name) {
                Some(t) => {
                    if !scopes.facts.places.is_empty() {
                        note_narrowed(&Expr::new(ExprKind::Var(name.clone()), span), &t, scopes);
                    }
                    if let Some((level, Some(Kind::Var(id)))) = scopes.declared(name) {
                        if level < scopes.floor {
                            let kind = if self.in_defer.get() {
                                1
                            } else if self.spawned {
                                2
                            } else {
                                0
                            };
                            LAMBDA_READS.with(|r| r.borrow_mut().push((id, name.clone(), span, kind)));
                        }
                    }
                    t
                }
                // A function of this module as a value.
                None if self.sigs.contains_key(name.as_str()) => {
                    let name = name.clone();
                    let sig = self.sigs[name.as_str()].clone();
                    return self.function_value(e, None, &name, &sig, scopes);
                }
                None if crate::builtin::native_function(name).is_some() => {
                    return Err(CompileError::new(
                        format!("built-in `{name}` cannot be used as a value yet: wrap it in a lambda, as in `(p, m) -> {name}(p, m)`"),
                        span,
                    ))
                }
                // `Gateway(ledger: Ledger)` in a supervisor: the `Ledger` of the same copy.
                None if self.name.starts_with("child@") && self.sigs.contains_key(SUPERVISOR) && resolve_upper(name) => {
                    let children = self.sigs[SUPERVISOR].fields.clone().unwrap_or_default();
                    let me = self.name.trim_start_matches("child@");
                    let at = children.iter().position(|c| c.name == me).unwrap_or(children.len());
                    if children.iter().any(|c| c.name == *name && matches!(c.ty, Type::Fn(..))) {
                        return Err(CompileError::new(format!("`{name}` is opened per key, so it is no single server to pass: pass the key, and reach it from the root, as in `App.{name}(42)`"), span));
                    }
                    let Some(pos) = children.iter().position(|c| c.name == *name && matches!(&c.ty, Type::Server(_) | Type::Native(..))) else {
                        return Err(CompileError::new(format!("unknown variable `{name}` (a server of this supervisor is named by its child: `Cache()` is `Cache`, `Cache() as Sessions` is `Sessions`)"), span));
                    };
                    if pos > at {
                        return Err(CompileError::new(format!("`{name}` is listed after `{me}`: list it first, so it runs when `{me}` starts"), span));
                    }
                    let ty = children[pos].ty.clone();
                    let typed = |kind: ExprKind, t: Type| {
                        let mut x = Expr::new(kind, span);
                        x.ty = Some(t);
                        x
                    };
                    // binary_to_atom(iolist_to_binary([Prefix, <<".Ledger">>]))
                    let parts = typed(
                        ExprKind::List(vec![typed(ExprKind::Var("prefix@".into()), Type::String), typed(ExprKind::Str(format!(".{name}")), Type::String)]),
                        Type::list(Type::String),
                    );
                    let call = |f: &str, arg: Expr, t: Type| {
                        typed(ExprKind::ExternCall(ExternCall { module: "erlang".into(), function: f.into(), args: vec![arg], check: false, rust: None, quiet: None }), t)
                    };
                    let named = call("binary_to_atom", call("iolist_to_binary", parts, Type::String), Type::Atom);
                    // A server, as any child's value, with its node.
                    let kind = match server_handle(String::new(), &ty, None, span) {
                        ExprKind::Tuple(mut items) => {
                            items[0] = named;
                            ExprKind::Tuple(items)
                        }
                        _ => named.kind,
                    };
                    *e = typed(kind, ty.clone());
                    return Ok(ty);
                }
                None => return Err(CompileError::new(format!("unknown variable `{name}`"), span)),
            },
            ExprKind::Lambda(_) => return self.lambda(e, None, scopes),
            ExprKind::SpawnBlock(..) => return self.spawn_block(e, scopes),
            ExprKind::FnRef(m, f)
                if scopes.lookup(m).is_none()
                    && (if *m == self.module { self.sigs.contains_key(SUPERVISOR) } else { self.others.get(m.as_str()).is_some_and(|i| i.contains_key(SUPERVISOR)) }) =>
            {
                // `App.cache`: a supervisor's child.
                let (m, f) = (std::mem::take(m), std::mem::take(f));
                e.kind = ExprKind::Field(Box::new(Expr::new(ExprKind::Var(m), span)), f);
                return self.expr(e, scopes);
            }
            ExprKind::FnRef(m, f) => {
                let (m, f) = (m.clone(), f.clone());
                let first = m.split('.').next().unwrap_or_default().to_string();
                if scopes.lookup(&first).is_some() {
                    // `Config.port` where `Config` is a variable: map reads.
                    let mut inner = Expr::new(ExprKind::Var(first), span);
                    for seg in m.split('.').skip(1).chain(std::iter::once(f.as_str())) {
                        inner = Expr::new(ExprKind::Field(Box::new(inner), seg.to_string()), span);
                    }
                    *e = inner;
                    return self.expr(e, scopes);
                }
                if m == self.module {
                    let sig = self.sigs.get(f.as_str()).cloned().ok_or_else(|| CompileError::new(format!("unknown function `{f}`"), span))?;
                    return self.function_value(e, None, &f, &sig, scopes);
                }
                if self.is_interface(&m) {
                    let sig = self.iface_fn_sig(&m, &f, None, span)?;
                    return self.function_value(e, Some(&m), &f, &sig, scopes);
                }
                self.check_private(&m, span)?;
                let iface = self.others.get(m.as_str()).ok_or_else(|| {
                    let message = match crate::parser::const_name(&f) {
                        true => format!("unknown module `{m}` in `{m}.{f}` (no `{m}.potion` found)"),
                        false => format!("unknown variable or module `{m}` (no `{m}.potion` found; to call a function of module `{m}`, write `{m}.{f}()`)"),
                    };
                    CompileError::new(message, span)
                })?;
                let sig = iface.get(f.as_str()).cloned().ok_or_else(|| no_function(&m, &f, iface, span))?;
                if !sig.exported {
                    return Err(CompileError::new(format!("function `{f}` is not exported by module `{m}` (mark it `export`)"), span));
                }
                return self.function_value(e, Some(&m), &f, &sig, scopes);
            }
            ExprKind::Apply(..) => unreachable!("made by the type checker"),
            // `f(x)` where `f` is a variable: a function value.
            ExprKind::Call(name, args) if scopes.lookup(name).is_some() => {
                let t = scopes.lookup(name).unwrap();
                let Type::Fn(ps, ret) = &t else {
                    return Err(CompileError::new(format!("`{name}` is a `{t}`, not a function"), span));
                };
                if ps.contains(&Type::Rest) {
                    return Err(rest_call(name, &t, span));
                }
                if ps.len() != args.len() {
                    return Err(CompileError::new(
                        format!("`{name}` takes {} argument(s) but {} were given", ps.len(), args.len()),
                        span,
                    ));
                }
                self.value_args(name, ps, args, scopes)?;
                let ret = (**ret).clone();
                let mut f = Expr::new(ExprKind::Var(name.clone()), span);
                f.ty = Some(t.clone());
                let args = std::mem::take(args);
                e.kind = ExprKind::Apply(Box::new(f), args);
                ret
            }
            ExprKind::Unary(op, inner) => {
                let t = self.expr(inner, scopes)?;
                if let Some(t) = self.struct_unary(*op, inner, &t, span, scopes)? {
                    e.kind = std::mem::replace(&mut inner.kind, ExprKind::Bool(false));
                    e.ty = Some(t.clone());
                    return Ok(t);
                }
                if let (UnOp::Neg, Some(v)) = (*op, number_var(&t)) {
                    let inner = std::mem::replace(&mut **inner, Expr::new(ExprKind::Bool(false), span));
                    e.kind = ExprKind::ExternCall(num_call("neg", &v, vec![inner], span));
                    e.ty = Some(t.clone());
                    return Ok(t);
                }
                match op {
                    UnOp::Neg if numeric(&t) || number_union(&t) => t,
                    UnOp::Not if t == Type::Bool => t,
                    UnOp::BitNot if matches!(t, Type::Int | Type::Int64) => t,
                    UnOp::Neg => return Err(CompileError::new(format!("cannot negate a `{t}`"), span)),
                    UnOp::Not => {
                        return Err(CompileError::new(format!("`!` expects `bool`, found `{t}`"), span))
                    }
                    UnOp::BitNot if t == Type::Bool => {
                        return Err(CompileError::new("`~` flips the bits of an integer: for a `bool`, write `!`", span))
                    }
                    UnOp::BitNot => return Err(CompileError::new(bits_only("~", &t), span)),
                }
            }
            ExprKind::Binary(op, l, r) => {
                let op = *op;
                let (mut lt, mut rt) = if matches!(op, BinOp::And | BinOp::Or) {
                    self.both_sides(op == BinOp::And, l, r, scopes)?
                } else {
                    (self.expr(l, scopes)?, self.expr(r, scopes)?)
                };
                if let Some(t) = self.struct_operator(op, l, r, &lt, &rt, span, scopes)? {
                    e.kind = std::mem::replace(&mut l.kind, ExprKind::Bool(false));
                    e.ty = Some(t.clone());
                    return Ok(t);
                }
                let integer = |t: &Type| matches!(t, Type::Int | Type::Int64);
                // Mixed integer/float arithmetic and comparisons work in float.
                let numeric_op = !matches!(op, BinOp::Rem | BinOp::And | BinOp::Or) && !op.bitwise();
                if numeric_op && (integer(&lt) || number_union(&lt)) && rt == Type::Float {
                    to_float(l);
                    lt = Type::Float;
                } else if numeric_op && lt == Type::Float && (integer(&rt) || number_union(&rt)) {
                    to_float(r);
                    rt = Type::Float;
                } else if number_union(&lt) || number_union(&rt) {
                    if let Some(t) = number_operator(op, l, r, &lt, &rt, span)? {
                        e.ty = Some(t.clone());
                        return Ok(t);
                    }
                }
                // A shift has the type of its left side, whatever the count's.
                if matches!(op, BinOp::Shl | BinOp::Shr) {
                    let t = shift_type(op, l, r, &lt, &rt, span)?;
                    e.ty = Some(t.clone());
                    return Ok(t);
                }
                let int_op = !matches!(op, BinOp::And | BinOp::Or);
                if int_op && lt == Type::Int && rt == Type::Int64 {
                    // A literal takes the other side's type (`n - 1` stays int64);
                    // otherwise int64 widens to int (same BEAM integer, no work).
                    lt = if literal_to_int64(l)? { Type::Int64 } else { Type::Int };
                    rt = lt.clone();
                } else if int_op && lt == Type::Int64 && rt == Type::Int {
                    rt = if literal_to_int64(r)? { Type::Int64 } else { Type::Int };
                    lt = rt.clone();
                }
                // `xs == []`, `t == (#a, 1)`: a literal list, tuple or map takes
                // the other side's type (an empty one, or numbers that convert).
                let literal = |e: &Expr| matches!(e.kind, ExprKind::List(_) | ExprKind::Tuple(_) | ExprKind::Map(_));
                if matches!(op, BinOp::Eq | BinOp::Ne) && lt != rt {
                    if literal(r) && coerce(&lt, r, &rt).is_ok() {
                        rt = lt.clone();
                    } else if literal(l) && coerce(&rt, l, &lt).is_ok() {
                        lt = rt.clone();
                    }
                }
                // `n + 1` where `n` is a `T` of `<T: number>`: the literal is a `T`.
                // (`<` and the like compare an integer and a float as numbers:
                // the literal stays, and works in guards too.)
                let ordering = matches!(op, BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge);
                let int_literal = |e: &Expr| match &e.kind {
                    ExprKind::Int(_) => true,
                    ExprKind::Unary(UnOp::Neg, inner) => matches!(inner.kind, ExprKind::Int(_)),
                    _ => false,
                };
                if lt != rt && number_var(&lt).is_some() && rt == Type::Int && ordering && int_literal(r) {
                    rt = lt.clone();
                } else if lt != rt && number_var(&rt).is_some() && lt == Type::Int && ordering && int_literal(l) {
                    lt = rt.clone();
                } else if lt != rt && number_var(&lt).is_some() && rt == Type::Int && coerce(&lt, r, &rt).is_ok() {
                    rt = lt.clone();
                } else if lt != rt && number_var(&rt).is_some() && lt == Type::Int && coerce(&rt, l, &lt).is_ok() {
                    lt = rt.clone();
                }
                if op == BinOp::Rem && number_var(&lt).is_some() {
                    return Err(CompileError::new(format!("`%` is for integers, and `{lt}` may be a `float`"), span));
                }
                let t = binary_type(op, &lt, &rt, span)?;
                if matches!(op, BinOp::Eq | BinOp::Ne) {
                    self.native_equality(&lt, span)?;
                    // A `T: number` may be a `number`, compared by its value:
                    // the code generator goes by the side's type.
                    if number_var(&lt).is_some() {
                        l.ty = Some(Type::union(vec![Type::Int, Type::Float]).expect("numbers"));
                    }
                }
                if let (Some(v), Some(f)) = (number_var(&lt), num_op(op)) {
                    let (a, b) = (std::mem::replace(&mut **l, Expr::new(ExprKind::Bool(false), span)), std::mem::replace(&mut **r, Expr::new(ExprKind::Bool(false), span)));
                    e.kind = ExprKind::ExternCall(num_call(f, &v, vec![a, b], span));
                }
                t
            }
            // `Cache.start(items: ...)`: the fields, as in a construction.
            ExprKind::RemoteCall(m, func, _) if func == "start_detached" && self.is_extern(m) => {
                return Err(CompileError::new(format!("an extern server's process is linked to the one that starts it: `{m}.start(...)`"), span));
            }
            // `Database.query(...)` from outside: called on a running one.
            ExprKind::RemoteCall(m, func, _) if func != "start" && *m != self.module && self.is_extern(m) && self.others.get(m.as_str()).is_some_and(|i| i.get(func.as_str()).is_some_and(|s| s.exported)) => {
                let short = m.rsplit('.').next().unwrap_or(m);
                return Err(CompileError::new(
                    format!("`{func}` of extern server `{short}` is called on a running one, which gives the name of its process: `db.{func}(...)`, or a supervisor's `App.{short}.{func}(...)`"),
                    span,
                ));
            }
            ExprKind::RemoteCall(m, func, args) if (func == "start" || func == "start_detached") && (self.is_server(m) || self.is_extern(m)) => {
                let want = self.want.borrow_mut().take();
                let by_hand = self.explicit.borrow().as_ref().is_some_and(|(s, _)| *s == span);
                // `const c: server<Cache<string, int>> = Cache.start();`
                let expected = match want {
                    Some(Type::Server(st)) => match *st {
                        Type::Struct(n, xs) if n == *m && !xs.is_empty() && !xs.iter().any(has_unknown_var) => Some(xs),
                        _ => None,
                    },
                    _ => None,
                };
                let told = by_hand || expected.is_some();
                if let (false, Some(xs)) = (by_hand, expected) {
                    *self.explicit.borrow_mut() = Some((span, xs));
                }
                let mut state = Expr::new(ExprKind::Call(m.clone(), std::mem::take(args)), span);
                let st = self.construct(&mut state, scopes)?;
                // A running server's type stays as it is, so an empty list
                // cannot leave it open.
                if let (false, Type::Struct(_, xs)) = (told, &st) {
                    let params = self.struct_sig(m).map(|s| s.type_params.clone()).unwrap_or_default();
                    if let Some((p, _)) = params.iter().zip(xs).find(|(_, x)| **x == Type::Void || !unknown_ok(x) || empty_part(x)) {
                        let short = m.rsplit('.').next().unwrap_or(m);
                        return Err(CompileError::new(
                            format!("cannot tell what `{p}` of server `{short}<{}>` is: no value given here says it. Give the types by hand, `{short}.{func}<...>(...)` with one for each", params.join(", ")),
                            span,
                        ));
                    }
                }
                *args = vec![state];
                Type::Server(Box::new(st))
            }
            ExprKind::ServerCall(..) => unreachable!("only the type checker creates server calls"),
            ExprKind::RemoteCall(m, func, args) if m == self.module => {
                // `Self.f()` inside module `Self` is just a local call.
                e.kind = ExprKind::Call(std::mem::take(func), std::mem::take(args));
                return self.expr(e, scopes);
            }
            ExprKind::Call(name, _) if name == "start" && self.is_extern(self.module) => {
                let short = self.module.rsplit('.').next().unwrap_or(self.module);
                return Err(CompileError::new(
                    format!("an extern server's `start` is called by the compiler: start one with `{short}.start(...)`"),
                    span,
                ));
            }
            ExprKind::Call(name, args) => {
                let sig = self
                    .sigs
                    .get(name.as_str())
                    .ok_or_else(|| CompileError::new(format!("unknown function `{name}`"), span))?;
                self.call(name, sig, args, scopes, span)?
            }
            ExprKind::RemoteCall(m, func, args) if self.is_interface(m) => {
                let sig = self.iface_fn_sig(m, func, None, span)?;
                self.call(&format!("{m}.{func}"), &sig, args, scopes, span)?
            }
            // `area.with(2)`: on a function of this module.
            ExprKind::RemoteCall(m, f, _) if self.is_own_function(m, f, scopes) => {
                let ExprKind::RemoteCall(m, f, args) = std::mem::replace(&mut e.kind, ExprKind::Bool(false)) else { unreachable!() };
                e.kind = ExprKind::MethodCall(Box::new(Expr::new(ExprKind::Var(m), span)), f, args);
                return self.method_call(e, scopes);
            }
            // `s.area()` where `s` is a variable but not a struct (a union,
            // say), and no module has that name: a call on the value, whose
            // type the error then names.
            ExprKind::RemoteCall(m, _, _) if self.others.get(m.as_str()).is_none() && scopes.lookup(m.split('.').next().unwrap_or(m)).is_some() => {
                let ExprKind::RemoteCall(m, f, args) = std::mem::replace(&mut e.kind, ExprKind::Bool(false)) else { unreachable!() };
                let mut parts = m.split('.');
                let mut recv = Expr::new(ExprKind::Var(parts.next().unwrap_or_default().to_string()), span);
                for p in parts {
                    recv = Expr::new(ExprKind::Field(Box::new(recv), p.to_string()), span);
                }
                e.kind = ExprKind::MethodCall(Box::new(recv), f, args);
                return self.method_call(e, scopes);
            }
            ExprKind::RemoteCall(m, func, args) => {
                self.check_private(m, span)?;
                let iface = self.others.get(m.as_str()).ok_or_else(|| {
                    CompileError::new(format!("unknown module `{m}` (no `{m}.potion` found)"), span)
                })?;
                let sig = iface.get(func.as_str()).ok_or_else(|| no_function(m, func, iface, span))?;
                if !sig.exported {
                    return Err(CompileError::new(
                        format!("function `{func}` is not exported by module `{m}` (mark it `export`)"),
                        span,
                    ));
                }
                if let Some(h) = &sig.handler {
                    return Err(CompileError::new(
                        format!("`{func}` is a {} of server `{m}`: call it on a running server, as in `let s = {m}.start(); s.{func}(...)`", handler_word(h)),
                        span,
                    ));
                }
                let ty = self.call(&format!("{m}.{func}"), sig, args, scopes, span)?;
                if let Some(ext) = &sig.external {
                    e.kind = ExprKind::ExternCall(ExternCall {
                        module: ext.module.clone(),
                        function: ext.function.clone(),
                        args: std::mem::take(args),
                        check: !ext.unchecked,
                        rust: ext.rust.clone(),
                        quiet: Some(ext.quiet),
                    });
                }
                ty
            }
            // (Of [`render_expr`].)
            ExprKind::ExternCall(c) if c.module == "Potion.html@" && c.function == "kept" => {
                self.expr(&mut c.args[0], scopes)?;
                crate::html::html_type()
            }
            ExprKind::ExternCall(_) => unreachable!("only the type checker creates extern calls"),
            // A default that is left out here.
            ExprKind::Provided(p) => {
                let ty = p.ty.clone();
                if self.pure {
                    return Err(CompileError::new(format!("a pure function gives the `{ty}` itself: what the program provides may change between two calls"), span));
                }
                match (&p.from, &mut p.otherwise) {
                    (ProvidedFrom::Entry(m, f), _) => e.kind = ExprKind::RemoteCall(m.clone(), f.clone(), Vec::new()),
                    (ProvidedFrom::Unknown, _) => {}
                    (_, Some(other)) => {
                        *e = std::mem::replace(other, Expr::new(ExprKind::Bool(false), span));
                        e.span = span;
                        return self.expr(e, scopes);
                    }
                    (_, None) => return Err(CompileError::new(crate::provide::missing(p).unwrap_or_default(), span)),
                }
                ty
            }
            // (Only one file is checked: see `provide::assemble`.)
            ExprKind::Provide(value, _) => {
                if self.pure {
                    return Err(CompileError::new("a pure function provides nothing: it only gives a result", span));
                }
                self.expr(value, scopes)?;
                Type::Fn(Vec::new(), Box::new(Type::Void))
            }
        };
        // `Unknown.to<T>(value)` of the lib: a check of the value against
        // the concrete type (and not a function value, which has no type).
        if let ExprKind::FnRef(m, f) = &e.kind {
            if m == "Unknown" && f == "to" && self.others.get(m.as_str()).and_then(|i| i.get(f.as_str())).is_some_and(|s| s.lib) {
                return Err(CompileError::new("`Unknown.to` checks against the type of each call, so it is called, not used as a value: write `(v) -> Unknown.to<int>(v)`", span));
            }
        }
        if let ExprKind::RemoteCall(m, f, args) = &mut e.kind {
            let lib = self.others.get(m.as_str()).and_then(|i| i.get(f.as_str())).is_some_and(|s| s.lib);
            if lib && m == "Unknown" && f == "to" && args.len() == 1 {
                let target = ty.members().into_iter().find_map(|t| match t {
                    Type::Tuple(ts) if ts.len() == 2 && ts[0] == Type::AtomLit("ok".into()) => Some(ts[1].clone()),
                    _ => None,
                });
                let target = target.ok_or_else(|| CompileError::new("cannot tell the type of this `Unknown.to`: give it, as in `Unknown.to<int>(value)`", span))?;
                // A `T: json`: the call passed what a `T` is.
                if matches!(&target, Type::Var(v) if bound_of(v).is_some_and(|b| b.json)) {
                    let spec = self.json_spec_whole(&target, "Unknown.to", span)?;
                    let value = args.pop().expect("one argument");
                    e.kind = ExprKind::ExternCall(ExternCall { module: crate::codegen::JSON_MODULE.into(), function: "to".into(), args: vec![value, spec], check: false, rust: None, quiet: None });
                    return Ok(ty);
                }
                if let Some(why) = not_checkable(&target, &mut Vec::new()) {
                    return Err(CompileError::new(format!("`Unknown.to` cannot check a `{target}`: {why}"), span));
                }
                let value = args.pop().expect("one argument");
                e.kind = ExprKind::IsType(Box::new(value), target);
            }
        }
        // `Json.decode<T>(text)` and `Json.encode(value)` of the lib: a call
        // of the JSON runtime with a description of the concrete type.
        if let ExprKind::RemoteCall(m, f, args) = &mut e.kind {
            let lib = self.others.get(m.as_str()).and_then(|i| i.get(f.as_str())).is_some_and(|s| s.lib);
            if lib && m == "Json" && matches!(f.as_str(), "decode" | "decode_texts" | "encode") {
                let target = if f != "encode" {
                    ty.members().into_iter().find_map(|t| match t {
                        Type::Tuple(ts) if ts.len() == 2 && ts[0] == Type::AtomLit("ok".into()) => Some(ts[1].clone()),
                        _ => None,
                    })
                } else {
                    args.first().and_then(|a| a.ty.clone())
                };
                let target = target.ok_or_else(|| CompileError::new(format!("cannot tell the type of this `Json.{f}`"), span))?;
                let what = format!("Json.{f}");
                let spec = if f == "decode_texts" { self.json_spec(&target, &mut Vec::new(), &what, span)? } else { self.json_spec_whole(&target, &what, span)? };
                if f == "decode_texts" {
                    self.only_texts(&target, span)?;
                }
                if self.pure {
                    if let Err(m) = crate::rustjson::check(&spec) {
                        let m = if mentions_rec(&target, "Json.Json", &mut Vec::new()) { "cannot use the type `Json` in a pure function yet".to_string() } else { m };
                        return Err(CompileError::new(m, span));
                    }
                }
                let mut args = std::mem::take(args);
                args.push(spec);
                e.kind = ExprKind::ExternCall(ExternCall {
                    module: crate::codegen::JSON_MODULE.into(),
                    function: f.clone(),
                    args,
                    check: false,
                    rust: None,
                    quiet: None,
                });
            }
        }
        if self.pure {
            pure_type(self.name, &ty, span, &|n| self.struct_sig(n).and_then(|s| s.fields.clone()))?;
        }
        let ty = match e.kind {
            ExprKind::Field(..) | ExprKind::Index(..) if !scopes.facts.places.is_empty() => self.narrowed_part(e, ty, scopes),
            _ => ty,
        };
        // A recursive type that is a list, tuple, ... is used as one (a
        // union stays: `match` opens it).
        let ty = match ty.unfold() {
            u @ (Type::List(_) | Type::Tuple(_) | Type::Map(..)) if matches!(ty, Type::Rec(..)) => u,
            _ => ty,
        };
        e.ty = Some(ty.clone());
        Ok(ty)
    }

    /// The types of the two sides of `l && r` (`and`) or `l || r`: the right
    /// one runs only when the left one is true, or false.
    #[inline(never)]
    fn both_sides(&self, and: bool, l: &mut Expr, r: &mut Expr, scopes: &Scopes) -> Result<(Type, Type)> {
        let test = compares_atom(l).then(|| l.clone());
        let lt = self.expr(l, scopes)?;
        let before = self.try_ok.replace(false);
        let rt = match test {
            Some(test) => {
                let mut right = scopes.clone();
                self.assume(&test, and, &mut right);
                self.expr(r, &right)
            }
            None => self.expr(r, scopes),
        };
        self.try_ok.set(before);
        Ok((lt, rt?))
    }

    /// `unchecked m[key]`: the read, which may find no key.
    #[inline(never)]
    fn unchecked_read(&self, e: &mut Expr, scopes: &Scopes) -> Result<Type> {
        let ExprKind::Unchecked(inner, strict) = std::mem::replace(&mut e.kind, ExprKind::Bool(false)) else { unreachable!() };
        let span = e.span;
        *e = *inner;
        // `unchecked m[key].total()` calls a function of the value read.
        if matches!(e.kind, ExprKind::MethodCall(..) | ExprKind::TypeArgs(..)) && mark_receiver(e) {
            return self.expr(e, scopes);
        }
        let read = matches!(e.kind, ExprKind::Field(..) | ExprKind::Index(..) | ExprKind::FnRef(..));
        self.unchecked.set((read, false));
        let t = self.expr(e, scopes);
        let (_, map) = self.unchecked.replace((false, false));
        let t = t?;
        if strict && (!read || !map) {
            return Err(CompileError::new(
                "`unchecked` goes before a map read, `unchecked m[key]`, whose key is then not known to be there (or a `sql\"...\"` query, or an extern function)",
                span,
            ));
        }
        Ok(t)
    }

    /// `unchecked` is for the whole path of a read, `unchecked m[a][b]`, and
    /// for nothing else in it.
    fn unchecked_target(&self, target: &Expr) {
        let (on, map) = self.unchecked.get();
        self.unchecked.set((on && matches!(target.kind, ExprKind::Field(..) | ExprKind::Index(..)), map));
    }

    /// Reads key `key` of map `target`: it must be known to be there, or
    /// marked `unchecked`. `shown`: the key as read, `[key]` or `.tea`.
    #[inline(never)]
    fn key_there(&self, unchecked: bool, target: &Expr, key: &Expr, shown: &str, scopes: &Scopes, span: Span) -> Result<()> {
        if unchecked {
            self.unchecked.set((false, true));
            return Ok(());
        }
        let step = scopes.step(key);
        let known = step != Step::Any
            && (scopes.place(target).is_some_and(|mut p| {
                p.steps.push(step.clone());
                scopes.facts.keys.contains(&p)
            }) || scopes.known_keys(target).contains(&vec![step.clone()]));
        if known {
            return Ok(());
        }
        let m = target.written().filter(|m| !m.contains('@')).unwrap_or_else(|| "m".into());
        let k = key.written().filter(|k| !k.contains('@')).unwrap_or_else(|| "key".into());
        let shown = if shown.contains('@') { "[...]" } else { shown };
        let place = scopes.place(target).map(|mut p| {
            p.steps.push(step);
            p
        });
        let maybe_same = match place.and_then(|p| scopes.facts.lost.get(&p)) {
            Some((a, b)) if !a.written().contains('@') && !b.written().contains('@') => {
                let (a, b) = (a.written(), b.written());
                format!("; it was there until a value was put at key `{b}`, which may be the same key as `{a}`: a check `{a} != {b}` before that keeps it known")
            }
            _ => String::new(),
        };
        Err(CompileError::new(
            format!("{UNKNOWN_KEY}, and `{m}{shown}` raises `badkey` without it: check with `Map.has_key({m}, {k})`, use a default, `Map.get({m}, {k}) ?? ...`, or write `unchecked {m}{shown}` if you are sure{maybe_same}"),
            span,
        ))
    }

    /// The type of `e`, a field or key read of declared type `ty`, here.
    #[inline(never)]
    fn narrowed_part(&self, e: &Expr, ty: Type, scopes: &Scopes) -> Type {
        let Some((_, fact)) = scopes.fact(e) else { return ty };
        note_narrowed(e, &fact.now, scopes);
        fact.now.clone()
    }

    /// Whether this module may use struct (or struct module) `s`: a struct
    /// declared inside a module is private to that module and its structs.
    fn check_private(&self, s: &str, span: Span) -> Result<()> {
        let Some(sig) = self.struct_sig(s) else { return Ok(()) };
        if sig.exported {
            return Ok(());
        }
        let owner = s.rsplit_once('.').map(|(o, _)| o).unwrap_or_default();
        let mine = self.module.rsplit_once('.').map(|(o, _)| o).unwrap_or_default();
        if self.module == owner || self.module == s || (mine == owner && self.struct_sig(self.module).is_some()) {
            return Ok(());
        }
        Err(CompileError::new(format!("struct `{s}` is private to module `{owner}` (declare it outside the module to share it)"), span))
    }

    /// Whether `name` is a server (its full name).
    fn is_server(&self, name: &str) -> bool {
        let iface = if name == self.module { Some(self.sigs) } else { self.others.get(name) };
        iface.is_some_and(|i| i.contains_key(SERVER))
    }

    /// An extern server (see [`EXTERN_SERVER`]).
    /// Rewrites a call or a value of a used function (`use Json.decode;`)
    /// in `e` (also as the callee of `decode<User>(...)` and the right side
    /// of `|>`) to the module's function.
    fn used_functions(&self, e: &mut Expr, scopes: &Scopes) {
        let free = |name: &str| scopes.lookup(name).is_none() && !self.sigs.contains_key(name);
        let file = e.span.file;
        match &mut e.kind {
            ExprKind::Call(name, args) if free(name) => {
                if let Some((m, f)) = used_function(file, name) {
                    e.kind = ExprKind::RemoteCall(m, f, std::mem::take(args));
                }
            }
            ExprKind::Var(name) if free(name) => {
                if let Some((m, f)) = used_function(file, name) {
                    e.kind = ExprKind::FnRef(m, f);
                }
            }
            ExprKind::TypeArgs(inner, _) => self.used_functions(inner, scopes),
            ExprKind::Pipe(_, rhs) if !matches!(rhs.kind, ExprKind::Var(_)) => self.used_functions(rhs, scopes),
            _ => {}
        }
    }

    /// The functions of module `name`, this one or another.
    fn functions_of(&self, name: &str) -> Option<&Interface> {
        if name == self.module {
            Some(self.sigs)
        } else {
            self.others.get(name)
        }
    }

    /// How many parameters the function type expected here has.
    fn wanted(&self) -> Option<usize> {
        match self.want.borrow().as_ref() {
            Some(Type::Fn(ps, _)) if !ps.contains(&Type::Rest) => Some(ps.len()),
            _ => None,
        }
    }

    /// Where several functions have the name a call or a value says, gives
    /// it the name of the one that takes these arguments.
    fn pick_function(&self, e: &mut Expr, scopes: &Scopes) -> Result<()> {
        let span = e.span;
        let free = |m: &str| scopes.lookup(m.split('.').next().unwrap_or(m)).is_none();
        let (name, new) = match &mut e.kind {
            ExprKind::Call(f, args) if free(f) => {
                let new = pick(self.sigs, f, f, args.len(), 0, false, span)?;
                (f, new)
            }
            ExprKind::Var(f) if free(f) => {
                let new = pick_value(self.sigs, f, f, self.wanted(), 0, false, span)?;
                (f, new)
            }
            ExprKind::RemoteCall(m, f, args) if free(m) => {
                let Some(iface) = self.functions_of(m) else { return Ok(()) };
                let new = pick(iface, f, &format!("{m}.{f}"), args.len(), 0, m != self.module, span)?;
                (f, new)
            }
            ExprKind::FnRef(m, f) if free(m) => {
                let Some(iface) = self.functions_of(m) else { return Ok(()) };
                let new = pick_value(iface, f, &format!("{m}.{f}"), self.wanted(), 0, m != self.module, span)?;
                (f, new)
            }
            _ => return Ok(()),
        };
        if let Some(new) = new {
            *name = new;
        }
        Ok(())
    }

    /// The module whose function `value.f(...)` calls on a value of type `t`.
    fn method_owner(&self, t: &Type, f: &str) -> Option<String> {
        match t {
            Type::Struct(s, _) => Some(s.clone()),
            Type::Interface(i, _) => Some(i.clone()),
            Type::Var(v) => bound_of(v)?.interfaces.iter().find_map(|t| match t {
                Type::Interface(i, _) if self.others.get(i).is_some_and(|m| m.contains_key(f)) => Some(i.clone()),
                _ => None,
            }),
            _ => None,
        }
    }

    /// The interface that declares `f`, for a call on a value of one that is
    /// made from it: a `Live` is a `Html.Renderable` where `render` is called.
    fn declaring(&self, t: Type, f: &str) -> Type {
        let has = |i: &str| self.others.get(i).is_some_and(|m| function_names(m).any(|(n, _)| crate::arity::plain(n) == f));
        match &t {
            Type::Interface(i, args) if !has(i) => SEEN
                .with(|m| m.borrow().implements(i).map(|(_, ps)| ps).unwrap_or_default())
                .into_iter()
                .find_map(|p| match p {
                    Type::Interface(p, _) if has(&p) => implemented(i, args, &p).map(|zs| Type::Interface(p, zs)),
                    _ => None,
                })
                .unwrap_or(t),
            _ => t,
        }
    }

    /// The name of the `f` that `value.f(...)` calls with `given` arguments,
    /// the value among them.
    fn pick_method(&self, t: &Type, f: String, given: usize, span: Span) -> Result<String> {
        let Some(owner) = self.method_owner(t, &f) else { return Ok(f) };
        let Some(iface) = self.functions_of(&owner) else { return Ok(f) };
        let shown = format!("{}.{f}", if let Type::Var(v) = t { v } else { &owner });
        Ok(pick(iface, &f, &shown, given, 0, owner != self.module, span)?.unwrap_or(f))
    }

    fn is_extern(&self, name: &str) -> bool {
        let iface = if name == self.module { Some(self.sigs) } else { self.others.get(name) };
        iface.is_some_and(|i| i.contains_key(EXTERN_SERVER))
    }

    /// `db.query(sql)` on a `server<Database>` of an extern server: its
    /// function, given the name of the process first, run here.
    fn extern_call(&self, e: &mut Expr, recv: Expr, s: &str, f: String, mut args: Vec<Expr>, scopes: &Scopes) -> Result<Type> {
        let span = e.span;
        let short = s.rsplit('.').next().unwrap_or(s);
        let iface = if s == self.module { Some(self.sigs) } else { self.others.get(s) };
        if implemented(s, &[], crate::ast::SQL_DATABASE).is_some() {
            if DB_CALLS.contains(&f.as_str()) {
                return self.db_call(e, recv, s, &f, args, scopes);
            }
            // Its text would go past `sql"..."` and the check, and outside
            // a transaction the call is in.
            if f == "query" {
                return Err(raw_query(span));
            }
        }
        let f = match iface {
            Some(i) => pick(i, &f, &format!("{short}.{f}"), args.len() + 1, 1, s != self.module, span)?.unwrap_or(f),
            None => f,
        };
        let callable = |n: &str, sig: &Sig| {
            sig.handler.is_none() && n != "start" && !n.starts_with(' ') && sig.params.first().is_some_and(|t| *t == Type::Atom || *t == Type::unknown()) && (sig.exported || s == self.module)
        };
        let Some(sig) = iface.and_then(|i| i.get(&f)).filter(|sig| callable(&f, sig)).cloned() else {
            let mut names: Vec<String> = iface.into_iter().flat_map(function_names).filter(|(n, sig)| callable(n, sig)).map(|(n, _)| format!("`{n}`")).collect();
            names.sort();
            return Err(CompileError::new(format!("extern server `{short}` has no exported function `{f}` (it has: {})", names.join(", ")), span));
        };
        let client = Sig {
            params: sig.params[1..].to_vec(),
            names: sig.names.get(1..).unwrap_or_default().to_vec(),
            defaults: sig.defaults.get(1..).unwrap_or_default().to_vec(),
            ..sig.clone()
        };
        let ty = self.call(&format!("{s}.{f}"), &client, &mut args, scopes, span)?;
        let all: Vec<Expr> = std::iter::once(recv).chain(args).collect();
        e.kind = if s == self.module { ExprKind::Call(f, all) } else { ExprKind::RemoteCall(s.to_string(), f, all) };
        e.ty = Some(ty.clone());
        Ok(ty)
    }

    /// `db.all<User>(query)`, `db.one<T>(query)`, `db.run(query)` and
    /// `db.transaction(work)` on an extern server that implements the lib's
    /// `SqlDatabase`: calls of the run time (`Potion.db@`) with the server's
    /// module, its value and, to read rows, a description of the row type.
    fn db_call(&self, e: &mut Expr, recv: Expr, s: &str, f: &str, mut args: Vec<Expr>, scopes: &Scopes) -> Result<Type> {
        let span = e.span;
        let server = recv.ty.clone().unwrap_or_else(|| Type::Server(Box::new(Type::Struct(s.to_string(), Vec::new()))));
        fn shown(e: &Expr) -> Option<String> {
            match &e.kind {
                ExprKind::Var(v) => Some(v.clone()),
                ExprKind::Field(r, f) => shown(r).map(|r| format!("{r}.{f}")),
                _ => None,
            }
        }
        let shown_recv = shown(&recv).unwrap_or_else(|| "App.Db".to_string());
        let error = sql_error_type();
        let result = |ok: Type, err: Type| Type::union(vec![Type::Tuple(vec![Type::AtomLit("ok".into()), ok]), Type::Tuple(vec![Type::AtomLit("error".into()), err])]).map_err(|m| CompileError::new(m, span));
        let module = Expr::new(ExprKind::Atom(crate::codegen::beam_module(s)), span);
        if f == "transaction" {
            let t = Type::Var("T".into());
            let err = Type::Var("E".into());
            let sig = Sig {
                type_params: vec!["T".into(), "E".into()],
                header_params: Vec::new(),
                params: vec![Type::Fn(vec![server.clone()], Box::new(result(t.clone(), err.clone())?))],
                ret: result(t, err)?,
                pure: false,
                exported: true,
                external: None,
                lib: true,
                receives: None,
                inline: false,
                fields: None,
                handler: None,
                names: vec!["work".into()],
                defaults: Vec::new(),
                overloads: Vec::new(),
                iface: None,
                bounds: Vec::new(),
                annotation: None,
                deprecated: None,
                quiet: false,
                operators: Vec::new(),
                unique: false,
                json_keys: Vec::new(),
                json_rules: Vec::new(),
                arities: Vec::new(),
            };
            if args.len() != 1 {
                return Err(CompileError::new(
                    format!("`transaction` takes one function, which runs in the transaction and gives a `Result`: `{shown_recv}.transaction((tx) -> {{ ... return Ok(...); }})`"),
                    span,
                ));
            }
            let given = self.call(&format!("{shown_recv}.transaction"), &sig, &mut args, scopes, span)?;
            // A commit can fail on a constraint too: `Result<T, E | SqlError>`.
            let part = |tag: &str| {
                given.members().into_iter().find_map(|m| match m {
                    Type::Tuple(ts) if ts.len() == 2 && ts[0] == Type::AtomLit(tag.into()) => Some(ts[1].clone()),
                    _ => None,
                })
            };
            let (ok, err) = (part("ok").unwrap_or(Type::Void), part("error").unwrap_or(Type::Void));
            let err = Type::union(vec![err, error]).map_err(|m| CompileError::new(format!("the error of this transaction's work cannot be one with a `SqlError`, which a commit may give: {m}"), span))?;
            let ty = result(ok, err)?;
            let all: Vec<Expr> = [module, recv].into_iter().chain(args).collect();
            e.kind = ExprKind::ExternCall(ExternCall { module: DB_MODULE.into(), function: "transaction".into(), args: all, check: false, rust: None, quiet: None });
            e.ty = Some(ty.clone());
            return Ok(ty);
        }
        // The row type, for `all` and `one`.
        let given = {
            let mut cell = self.explicit.borrow_mut();
            if cell.as_ref().is_some_and(|(at, _)| *at == span) { cell.take().map(|(_, ts)| ts) } else { None }
        };
        let target = match (f, given) {
            ("run", None) => None,
            ("run", Some(_)) => {
                return Err(CompileError::new(format!("`run` takes no type arguments: it gives how many rows the statement read or wrote (use `all<T>` to read them)"), span));
            }
            (_, Some(mut ts)) if ts.len() == 1 => Some(ts.pop().expect("one")),
            (_, Some(ts)) => return Err(CompileError::new(format!("`{f}` takes one type argument, the type of a row, and {} were given", ts.len()), span)),
            (_, None) => {
                return Err(CompileError::new(
                    format!(
                        "give the type of a row: `{shown_recv}.{f}<User>(sql\"...\")` reads each row as a `User`, its fields from the columns of their names, and `{shown_recv}.{f}<int>(sql\"...\")` the value of the one column"
                    ),
                    span,
                ))
            }
        };
        if args.len() != 1 {
            return Err(CompileError::new(format!("`{f}` takes one query, a `sql\"...\"`"), span));
        }
        let query_t = self.expr_expecting(&mut args[0], Some(&sql_type()), scopes)?;
        coerce(&sql_type(), &mut args[0], &query_t)?;
        let literal = match &args[0].kind {
            ExprKind::Sql(lit) if !lit.unchecked => Some(args[0].span),
            _ => None,
        };
        let (ty, mut extra) = match &target {
            None => (result(Type::Int, error)?, Vec::new()),
            Some(t) => {
                let (spec, read) = self.row_spec(t, span)?;
                if let Some(at) = literal {
                    DB_READS.with(|r| {
                        let mut r = r.borrow_mut();
                        if !r.iter().any(|(s, _)| *s == at) {
                            r.push((at, Some(read)));
                        }
                    });
                }
                let ok = if f == "all" { Type::List(Box::new(t.clone())) } else { Type::union(vec![Type::Tuple(vec![Type::AtomLit("ok".into()), t.clone()]), Type::AtomLit("none".into())]).map_err(|m| CompileError::new(m, span))? };
                (result(ok, error)?, vec![spec])
            }
        };
        if target.is_none() {
            if let Some(at) = literal {
                DB_READS.with(|r| {
                    let mut r = r.borrow_mut();
                    if !r.iter().any(|(s, _)| *s == at) {
                        r.push((at, None));
                    }
                });
            }
        }
        let mut all: Vec<Expr> = vec![module, recv];
        all.append(&mut args);
        all.append(&mut extra);
        e.kind = ExprKind::ExternCall(ExternCall { module: DB_MODULE.into(), function: f.to_string(), args: all, check: false, rust: None, quiet: None });
        e.ty = Some(ty.clone());
        Ok(ty)
    }

    /// How the run time reads each row as a `t` (see `Potion.db@` in
    /// lib/Sql.potion), and what the query's columns are checked against.
    fn row_spec(&self, t: &Type, span: Span) -> Result<(Expr, crate::sql::read::Target)> {
        let atom = |a: &str| Expr::new(ExprKind::Atom(a.to_string()), span);
        let text = |a: &str| Expr::new(ExprKind::Str(a.to_string()), span);
        let tuple = |items: Vec<Expr>| Expr::new(ExprKind::Tuple(items), span);
        let list = |items: Vec<Expr>| Expr::new(ExprKind::List(items), span);
        if let Type::Var(v) = t {
            return Err(CompileError::new(format!("a row cannot be read as a `{v}`, which may be any type: the type of a row is known where the query runs"), span));
        }
        if let Type::Struct(name, args) = t {
            let iface = if name == self.module { Some(self.sigs) } else { self.others.get(name.as_str()) };
            let sig = iface.and_then(|i| i.get(STRUCT)).ok_or_else(|| CompileError::new(format!("unknown struct `{name}`"), span))?;
            let value = (sig.lib && (name == "Date" || name == "DateTime")) || sql_raw(t).is_some();
            if !value {
                let short = name.rsplit('.').next().unwrap_or(name).to_string();
                if extern_tag(sig).is_some() {
                    return Err(CompileError::new(format!("a row cannot be read as `{short}`, an extern struct: read it as a Potion struct"), span));
                }
                let bind = |ft: &Type| ft.subst(&|v| sig.type_params.iter().position(|p| p == v).map(|i| args[i].clone())).map_err(|m| CompileError::new(m, span));
                let mut specs = Vec::new();
                let mut fields = Vec::new();
                for f in sig.fields.as_deref().unwrap_or_default() {
                    let ft = bind(&f.ty)?;
                    let inner = self.column_spec(&ft, span).map_err(|m| CompileError::new(format!("the field `{}` of `{short}` cannot be read from a column: {m}", f.name), span))?;
                    let default = match &f.default {
                        Some(d) => {
                            let mut d = d.clone();
                            let dt = self.expr(&mut d, &Scopes::new())?;
                            coerce(&ft, &mut d, &dt)?;
                            tuple(vec![atom("default"), d])
                        }
                        None => atom("required"),
                    };
                    specs.push(tuple(vec![text(&f.name), inner, default]));
                    fields.push((f.name.clone(), ft, f.default.is_some()));
                }
                let spec = tuple(vec![atom("row"), atom(&crate::codegen::struct_atom(name)), list(specs)]);
                return Ok((spec, crate::sql::read::Target::Row(short, fields)));
            }
        }
        let inner = self.column_spec(t, span).map_err(|m| CompileError::new(format!("a row cannot be read as a `{t}`: {m}"), span))?;
        Ok((tuple(vec![atom("value"), inner]), crate::sql::read::Target::Value(t.clone())))
    }

    /// How the run time reads a column's value as a `t`; the error is the
    /// end of a sentence.
    fn column_spec(&self, t: &Type, span: Span) -> std::result::Result<Expr, String> {
        let atom = |a: &str| Expr::new(ExprKind::Atom(a.to_string()), span);
        let text = |a: &str| Expr::new(ExprKind::Str(a.to_string()), span);
        let tuple = |items: Vec<Expr>| Expr::new(ExprKind::Tuple(items), span);
        let list = |items: Vec<Expr>| Expr::new(ExprKind::List(items), span);
        let kinds = "a column is read as an `int`, `float`, `string`, `bytes`, `bool`, `Date`, `DateTime` or `Json`, atom literals (an enum), a struct that implements `SqlValue` (read by its `from_sql`), a `list` of those (an array), or an `Option` of those (NULL is `#none`)";
        Ok(match t {
            Type::Int | Type::Int64 => atom("int"),
            Type::Float => atom("float"),
            Type::String => atom("string"),
            Type::Bytes => atom("bytes"),
            Type::Bool => atom("bool"),
            Type::Rec(..) if is_json(t) => atom("json"),
            Type::AtomLit(a) => tuple(vec![atom("atoms"), list(vec![tuple(vec![text(a), atom(a)])])]),
            Type::Union(members) if members.iter().all(|m| matches!(m, Type::AtomLit(_))) => {
                tuple(vec![atom("atoms"), list(members.iter().filter_map(|m| if let Type::AtomLit(a) = m { Some(tuple(vec![text(a), atom(a)])) } else { None }).collect())])
            }
            Type::List(item) => tuple(vec![atom("list"), self.column_spec(item, span)?]),
            Type::Struct(name, _) if (name == "Date" || name == "DateTime") && self.struct_sig(name).is_some_and(|s| s.lib) => tuple(vec![atom("record"), atom(&crate::codegen::struct_atom(name))]),
            Type::Struct(name, _) if sql_raw(t).is_some() => {
                let raw = sql_raw(t).expect("a SqlValue");
                if crate::sql::option_of(&raw).is_some() {
                    return Err(format!("its `from_sql` takes `{raw}`, and a `SqlValue`'s `Raw` cannot be an `Option` (NULL is `#none` of an `Option<{t}>`)"));
                }
                let stored = self.column_spec(&raw, span).map_err(|_| format!("its `from_sql` takes `{raw}`, and {kinds}"))?;
                tuple(vec![atom("from_sql"), atom(&crate::codegen::beam_module(name)), stored])
            }
            Type::Interface(i, _) if i == crate::ast::SQL_VALUE => return Err(format!("a `{t}` may be any struct: read the struct the column holds")),
            _ if crate::sql::option_of(t).is_some() => {
                let inner = crate::sql::option_of(t).expect("an option");
                if crate::sql::option_of(inner).is_some() {
                    return Err(format!("an `Option` of an `Option` has two ways to be NULL"));
                }
                tuple(vec![atom("option"), self.column_spec(inner, span)?])
            }
            Type::Atom => return Err("an `atom` could be any name: give its values as atom literals, as in `#free | #pro`".into()),
            _ => return Err(format!("{kinds}, and this is a `{t}`")),
        })
    }

    /// `cache.get("tea")` on a `server<Cache>`: a `call` (waits for the
    /// reply) or `cast` (gives `void`) of the server, without the state.
    fn server_call(&self, e: &mut Expr, recv: Expr, s: &str, targs: &[Type], f: String, mut args: Vec<Expr>, scopes: &Scopes) -> Result<Type> {
        if is_extern_server(s) {
            return self.extern_call(e, recv, s, f, args, scopes);
        }
        let span = e.span;
        let iface = if s == self.module { Some(self.sigs) } else { self.others.get(s) };
        // The state, and the `Caller<T>` of a `call` that takes one.
        let caller = |sig: &Sig| sig.params.get(1).filter(|_| matches!(sig.handler, Some(Handler::Call { .. }))).and_then(crate::ast::waits_for).cloned();
        let hidden = |sig: &Sig| 1 + usize::from(caller(sig).is_some());
        let f = match iface {
            Some(i) => match i.get(&f).and_then(|sig| sig.arities.iter().find(|(n, (least, most))| (*least..=*most).contains(&(args.len() + hidden(&i[n]))))) {
                Some((name, _)) => name.clone(),
                None => pick(i, &f, &format!("{s}.{f}"), args.len() + 1, 1, s != self.module, span)?.unwrap_or(f),
            },
            None => f,
        };
        let sig = iface.and_then(|i| i.get(&f)).filter(|sig| matches!(sig.handler, Some(Handler::Call { .. } | Handler::Cast)));
        let Some(sig) = sig.cloned() else {
            let names: Vec<String> = iface
                .into_iter()
                .flat_map(function_names)
                .filter(|(_, sig)| matches!(sig.handler, Some(Handler::Call { .. } | Handler::Cast)) && (sig.exported || s == self.module))
                .map(|(n, _)| format!("`{n}`"))
                .collect();
            let mut names = names;
            names.sort();
            return Err(CompileError::new(format!("server `{s}` has no `call` or `cast` named `{f}` (it has: {})", names.join(", ")), span));
        };
        if !sig.exported && s != self.module {
            return Err(CompileError::new(format!("`{f}` is not exported by server `{s}` (mark it `export`)"), span));
        }
        let hidden = hidden(&sig);
        let reply_of = |t: &Type| match &sig.handler {
            Some(Handler::Cast) => Type::Void,
            _ => crate::ast::call_reply(t, caller(&sig).as_ref(), s).0,
        };
        let (ret, timeout) = match &sig.handler {
            Some(Handler::Call { timeout }) => (reply_of(&sig.ret), Some(*timeout)),
            _ => (Type::Void, None),
        };
        let client = Sig {
            params: sig.params[hidden..].to_vec(),
            ret: ret.clone(),
            overloads: sig.overloads.iter().map(|(ps, r)| (ps[hidden..].to_vec(), reply_of(r))).collect(),
            handler: None,
            names: sig.names.get(hidden..).unwrap_or_default().to_vec(),
            defaults: sig.defaults.get(hidden..).unwrap_or_default().to_vec(),
            ..sig.clone()
        };
        // A `server<Cache<string, int>>`: `K` and `V` are what it says.
        let client = match self.struct_sig(s).map(|d| d.type_params.clone()) {
            Some(ps) if !targs.is_empty() => {
                let sub = |t: &Type| t.subst(&|v| ps.iter().position(|p| p == v).and_then(|i| targs.get(i).cloned())).map_err(|m| CompileError::new(m, span));
                Sig {
                    type_params: Vec::new(),
                    params: client.params.iter().map(sub).collect::<Result<_>>()?,
                    ret: sub(&client.ret)?,
                    overloads: client.overloads.iter().map(|(ts, r)| Ok((ts.iter().map(sub).collect::<Result<_>>()?, sub(r)?))).collect::<Result<_>>()?,
                    ..client
                }
            }
            _ => client,
        };
        let ty = self.call(&format!("{s}.{f}"), &client, &mut args, scopes, span)?;
        e.kind = ExprKind::ServerCall(Box::new(recv), s.to_string(), f, args, timeout);
        e.ty = Some(ty.clone());
        Ok(ty)
    }

    /// The entry of struct `name` (a full name) in its interface.
    fn struct_sig(&self, name: &str) -> Option<&Sig> {
        let iface = if name == self.module { Some(self.sigs) } else { self.others.get(name) };
        iface.and_then(|i| i.get(STRUCT))
    }

    /// For `RemoteCall` module text `m` (`ada`, `order.user`): the value it
    /// reads, if its first name is a variable and the value is a struct.
    fn struct_receiver(&self, m: &str, scopes: &Scopes, span: Span) -> Option<Expr> {
        let mut parts = m.split('.');
        let first = parts.next()?;
        scopes.lookup(first)?;
        let mut recv = Expr::new(ExprKind::Var(first.to_string()), span);
        for p in parts {
            recv = Expr::new(ExprKind::Field(Box::new(recv), p.to_string()), span);
        }
        match self.expr(&mut recv.clone(), scopes) {
            Ok(Type::Struct(..) | Type::Interface(..) | Type::Server(_) | Type::Native(..)) => Some(recv),
            // A `T` of `<T: Money>`.
            Ok(Type::Var(v)) if bound_of(&v).is_some_and(|b| !b.interfaces.is_empty()) => Some(recv),
            _ => None,
        }
    }

    /// `User("Ada", age: 36)`: positional fields in order, then named ones;
    /// left-out fields take their defaults. Becomes a `StructLit`.
    fn construct(&self, e: &mut Expr, scopes: &Scopes) -> Result<Type> {
        let span = e.span;
        let ExprKind::Call(name, args) = &mut e.kind else { unreachable!() };
        let name = name.clone();
        self.check_private(&name, span)?;
        let sig = self.struct_sig(&name).cloned().unwrap();
        if sig.lib && crate::builtin::native_struct(&name) {
            return Err(CompileError::new(format!("`{name}` is a `native struct`, which has no values: the compiler gives what it has, as for `f` in `[f in fields<T>() -> ...]`"), span));
        }
        if let Some(tag) = extern_tag(&sig) {
            let elixir = tag.strip_prefix("Elixir.").unwrap_or(tag);
            return Err(CompileError::new(
                format!(
                    "`{name}` is Elixir's `{elixir}` struct, which Potion cannot build: the fields it does not list would be missing. \
                     Get one from a function of its module, and change it with `{{...value, field: x}}`"
                ),
                span,
            ));
        }
        let fields = sig.fields.clone().unwrap();
        let mut slots: Vec<Option<Expr>> = vec![None; fields.len()];
        let mut named = false;
        for (i, a) in std::mem::take(args).into_iter().enumerate() {
            match a.kind {
                ExprKind::NamedArg(f, v) => {
                    let Some(k) = fields.iter().position(|x| x.name == f) else {
                        return Err(CompileError::new(no_field(&name, &f, &fields), a.span));
                    };
                    if slots[k].is_some() {
                        return Err(CompileError::new(format!("field `{f}` is given twice"), a.span));
                    }
                    slots[k] = Some(*v);
                    named = true;
                }
                _ => {
                    if named {
                        return Err(CompileError::new("positional fields come before named ones: `User(\"Ada\", age: 36)`", a.span));
                    }
                    if i >= fields.len() {
                        return Err(CompileError::new(format!("struct `{name}` has {} field(s), but more values were given", fields.len()), a.span));
                    }
                    slots[i] = Some(a);
                }
            }
        }
        let missing: Vec<String> =
            fields.iter().zip(&slots).filter(|(f, s)| s.is_none() && f.default.is_none()).map(|(f, _)| format!("`{}`", f.name)).collect();
        if !missing.is_empty() {
            return Err(CompileError::new(
                format!("struct `{name}` needs a value for field(s) {} (they have no default)", missing.join(", ")),
                span,
            ));
        }
        let (mut path, mut done) = (Vec::new(), HashSet::new());
        for (f, _) in fields.iter().zip(&slots).filter(|(_, s)| s.is_none()) {
            if let Some(f) = self.endless_default(&name, f, &mut path, &mut done) {
                return Err(CompileError::new(format!("the default of field {f} builds another one, whose default builds another, without an end: give the field a value here, or another default"), span));
            }
        }
        let mut values: Vec<Expr> = slots
            .into_iter()
            .zip(&fields)
            .map(|(s, f)| s.unwrap_or_else(|| {
                let mut d = f.default.clone().unwrap();
                d.span = span;
                d
            }))
            .collect();
        // (Building a struct value has no side effects.)
        let ctor = Sig { fields: None, pure: true, ..sig.clone() };
        let ty = self.call(&name, &ctor, &mut values, scopes, span)?;
        e.kind = ExprKind::StructLit(name, fields.iter().map(|f| f.name.clone()).zip(values).collect());
        e.ty = Some(ty.clone());
        Ok(ty)
    }

    /// The field, as `` `next` of `Node` ``, whose default builds a struct
    /// that takes the same default again (`struct Node(next: Node | #none =
    /// Node())`), from field `f` of `name` on. `path` is the defaults being
    /// looked at, `done` those that end.
    fn endless_default(&self, name: &str, f: &StructField, path: &mut Vec<(String, String)>, done: &mut HashSet<(String, String)>) -> Option<String> {
        let key = (name.to_string(), f.name.clone());
        if path.contains(&key) {
            return Some(format!("`{}` of `{}`", f.name, name.rsplit('.').next().unwrap_or(name)));
        }
        if f.default.is_none() || done.contains(&key) {
            return None;
        }
        path.push(key.clone());
        let mut todo: Vec<&Expr> = f.default.iter().collect();
        while let Some(e) = todo.pop() {
            todo.extend(e.children());
            let ExprKind::Call(s, args) = &e.kind else { continue };
            let Some(fields) = self.struct_sig(s).and_then(|s| s.fields.as_ref()) else { continue };
            let given = |i: usize, n: &str| args.iter().enumerate().any(|(k, a)| match &a.kind {
                ExprKind::NamedArg(x, _) => x == n,
                _ => k == i,
            });
            for (_, g) in fields.iter().enumerate().filter(|(i, g)| !given(*i, &g.name)) {
                if let Some(found) = self.endless_default(s, g, path, done) {
                    return Some(found);
                }
            }
        }
        path.pop();
        done.insert(key);
        None
    }

    /// Function `f` of interface `i`, as called on a value of the interface:
    /// `T` is the interface, and its type parameters are `args` (`None`:
    /// inferred at the call). Only a function whose first parameter is the
    /// `T`, and no other one, can be called so.
    fn iface_fn_sig(&self, i: &str, f: &str, args: Option<&[Type]>, span: Span) -> Result<Sig> {
        let iface = self.others.get(i).ok_or_else(|| CompileError::new(format!("unknown interface `{i}`"), span))?;
        let head = &iface[INTERFACE];
        let info = head.iface.as_ref().expect("an interface entry");
        let short = i.rsplit('.').next().unwrap_or(i);
        let Some(sig) = iface.get(f).filter(|_| !f.starts_with(' ')) else {
            let parent = with_parents(&info.implements, self.others).into_iter().find(|(p, _)| matches!(p, Type::Interface(p, _) if self.others.get(p.as_str()).is_some_and(|m| m.contains_key(f))));
            let hint = parent.map(|(p, _)| format!(": it is declared in `{p}`, so write `{p}.{f}`")).unwrap_or_default();
            return Err(CompileError::new(format!("interface `{short}` has no function `{f}`{hint}"), span));
        };
        let target = &info.target;
        let iparams = &head.type_params;
        let mentions = |t: &Type| {
            let mut vs = Vec::new();
            t.vars(&mut vs);
            vs.contains(target)
        };
        let param = |k: usize| sig.names.get(k).cloned().unwrap_or_else(|| format!("#{}", k + 1));
        if sig.params.first() != Some(&Type::Var(target.clone())) {
            return Err(CompileError::new(
                format!(
                    "`{short}.{f}` cannot be called on a `{short}` value: its first parameter is not the `{target}`, so it needs to know which struct; \
                     call it on a struct that implements `{short}`"
                ),
                span,
            ));
        }
        if let Some(k) = sig.params.iter().skip(1).position(mentions) {
            return Err(CompileError::new(
                format!(
                    "`{short}.{f}` cannot be called on a `{short}` value: its parameter `{}` is a `{target}` too, which must be the same struct as the first; \
                     call it on the struct itself",
                    param(k + 1)
                ),
                span,
            ));
        }
        let me = Type::Interface(i.to_string(), match args {
            Some(a) => a.to_vec(),
            None => iparams.iter().map(|p| Type::Var(p.clone())).collect(),
        });
        let sub = |t: &Type| {
            t.subst(&|v| {
                if v == target {
                    return Some(me.clone());
                }
                let k = iparams.iter().position(|p| p == v)?;
                args.map(|a| a[k].clone())
            })
            .map_err(|m| CompileError::new(m, span))
        };
        let own = &sig.type_params[iparams.len() + 1..];
        let type_params = match args {
            Some(_) => own.to_vec(),
            None => iparams.iter().chain(own).cloned().collect(),
        };
        Ok(Sig { type_params, params: sig.params.iter().map(sub).collect::<Result<_>>()?, ret: sub(&sig.ret)?, exported: true, handler: None, ..sig.clone() })
    }

    /// Function `f` of the interfaces type parameter `v` is constrained to,
    /// with the `T` being `v`; and the interface's name.
    fn bound_fn_sig(&self, v: &str, f: &str, span: Span) -> Result<(Sig, String)> {
        let b = bound_of(v).ok_or_else(|| CompileError::new(format!("`{v}` has no constraint, so it has no functions: write one, as in `<{v}: Shape>`"), span))?;
        if b.number {
            return Err(CompileError::new(format!("`{v}` is a number (`int`, `int64` or `float`): it has no functions `{v}.{f}`"), span));
        }
        if b.interfaces.is_empty() {
            return Err(CompileError::new(
                format!("`{v}: json` says only that a `{v}` has a JSON form, so it has no functions: add an interface, as in `<{v}: json & Shape>`"),
                span,
            ));
        }
        for t in &b.interfaces {
            let Type::Interface(i, args) = t else { continue };
            let Some(iface) = self.others.get(i.as_str()) else { continue };
            let Some(sig) = iface.get(f).filter(|_| !f.starts_with(' ')) else { continue };
            let head = &iface[INTERFACE];
            let target = iface_target(i, self.others);
            let iparams = &head.type_params;
            let sub = |t: &Type| {
                t.subst(&|n| {
                    if n == target {
                        return Some(Type::Var(v.to_string()));
                    }
                    iparams.iter().position(|p| p == n).map(|k| args[k].clone())
                })
                .map_err(|m| CompileError::new(m, span))
            };
            let own = sig.type_params[iparams.len() + 1..].to_vec();
            let params = sig.params.iter().map(sub).collect::<Result<_>>()?;
            return Ok((Sig { type_params: own, params, ret: sub(&sig.ret)?, exported: true, ..sig.clone() }, i.clone()));
        }
        let shown: Vec<String> = b.interfaces.iter().map(|t| t.to_string()).collect();
        Err(CompileError::new(format!("`{v}` has no function `{f}`: its constraints are `{}`", shown.join(" & ")), span))
    }

    /// `T.empty()`, `T.add(a, b)` where `T` is a constrained type parameter:
    /// the function of the struct `T` is, found when the program runs.
    fn type_call(&self, e: &mut Expr, v: &str, f: String, mut args: Vec<Expr>, scopes: &Scopes) -> Result<Type> {
        let span = e.span;
        let f = self.pick_method(&Type::Var(v.to_string()), f, args.len(), span)?;
        let (sig, i) = self.bound_fn_sig(v, &f, span)?;
        let short = i.rsplit('.').next().unwrap_or(&i).to_string();
        let ty = self.call(&format!("{v}.{f}"), &sig, &mut args, scopes, span)?;
        let b = bound_of(v).expect("constrained");
        let atom = crate::arity::plain(&f).to_string();
                let name = Expr { ty: Some(Type::AtomLit(atom.clone())), ..Expr::new(ExprKind::Atom(atom), span) };
        let call = if needs_hidden(&b, self.others) {
            let list = Expr::new(ExprKind::List(args), span);
            let hidden = Expr { ty: Some(Type::Var(v.to_string())), ..Expr::new(ExprKind::Var(hidden_param(v)), span) };
            ExternCall { module: crate::codegen::IFACE_MODULE.into(), function: "apply".into(), args: vec![hidden, name, list], check: false, rust: None, quiet: None }
        } else {
            // Every function of the interface takes a `T` first.
            let first = args.remove(0);
            let _ = short;
            let list = Expr::new(ExprKind::List(args), span);
            ExternCall { module: crate::codegen::IFACE_MODULE.into(), function: crate::codegen::iface_send(&sig.ret).into(), args: vec![first, name, list], check: false, rust: None, quiet: None }
        };
        e.kind = ExprKind::ExternCall(call);
        e.ty = Some(ty.clone());
        Ok(ty)
    }

    /// Whether `m` names an interface.
    fn is_interface(&self, m: &str) -> bool {
        self.others.get(m).is_some_and(|i| i.contains_key(INTERFACE))
    }

    /// The function `f` of struct `s` that `value.f` may name: its first
    /// parameter is the struct, and it is exported (or called inside `s`).
    fn method_sig(&self, s: &str, f: &str, span: Span) -> Result<Sig> {
        self.check_private(s, span)?;
        let iface = if s == self.module { Some(self.sigs) } else { self.others.get(s) };
        let Some(sig) = iface.and_then(|i| i.get(f)).filter(|sig| sig.arities.is_empty()) else {
            let fields = self.struct_sig(s).and_then(|x| x.fields.clone()).unwrap_or_default();
            return Err(CompileError::new(no_field(s, f, &fields), span));
        };
        if let Some(h) = &sig.handler {
            return Err(CompileError::new(format!("`{f}` is a {} of server `{s}`: it runs on a running server (`server<{s}>`), not on its state", handler_word(h)), span));
        }
        if !matches!(sig.params.first(), Some(Type::Struct(n, _)) if n == s) {
            return Err(CompileError::new(
                format!("`value.{f}(...)` passes the value as the first argument, but the first parameter of `{s}.{f}` is not a `{s}`: call it as `{s}.{f}(...)`"),
                span,
            ));
        }
        if !sig.exported && s != self.module {
            return Err(CompileError::new(format!("function `{f}` is not exported by struct `{s}` (mark it `export`)"), span));
        }
        Ok(sig.clone())
    }

    /// Whether `name` is a supervisor (this module or another).
    /// `App.on(node).Counter`, `App.on(node).Payments.Ledger`: the
    /// supervisor and the path, when `e` is such a field.
    fn on_node_path(&self, e: &Expr, scopes: &Scopes) -> Option<(String, String)> {
        let mut path = Vec::new();
        let mut at = e;
        while let ExprKind::Field(target, field) = &at.kind {
            path.push(field.clone());
            at = target;
        }
        match &at.kind {
            ExprKind::RemoteCall(sup, f, _) if f == "on" && scopes.lookup(sup).is_none() && self.is_supervisor(sup) => {
                path.reverse();
                Some((sup.clone(), path.join(".")))
            }
            _ => None,
        }
    }

    /// `App.on(node).Counter`: the server `App.Counter` of another node, a
    /// `server<Counter>` as `App.Counter` is (`{Name, Node}`).
    fn on_node(&self, e: &mut Expr, sup: &str, path: &str, scopes: &Scopes) -> Result<Type> {
        let span = e.span;
        let node = self.on_node_arg(e, sup, path, scopes)?;
        let ty = self.supervisor_path(sup, path, span)?;
        let whole = format!("{sup}.on(...).{path}");
        match &ty {
            Type::Fn(keys, _) => {
                let example: Vec<&str> = keys.iter().map(|k| example_of(k)).collect();
                return Err(CompileError::new(format!("`{whole}` is opened per key: give the key, as in `{whole}({})`, or use its `find`, `keys`, `start` and `stop`", example.join(", ")), span));
            }
            t if t.is_kind("topic") => return Err(CompileError::new(format!("`{whole}`: a topic is not reached through another node; to publish to the members of every node, list it as `Topic<...>(all_nodes: true)` and use `{sup}.{path}`"), span)),
            _ if extern_server_of(&ty).is_some() => {
                return Err(CompileError::new(format!("`{whole}`: an extern server is the library's process, used on its own node only"), span));
            }
            _ => {}
        }
        e.kind = server_handle(child_name(sup, path), &ty, Some(node), span);
        e.ty = Some(ty.clone());
        Ok(ty)
    }

    /// The node of `App.on(node)...` (`e` or what it is a path of), checked.
    fn on_node_arg(&self, e: &mut Expr, sup: &str, path: &str, scopes: &Scopes) -> Result<Expr> {
        let span = e.span;
        fn take(e: &mut Expr) -> Option<Vec<Expr>> {
            match &mut e.kind {
                ExprKind::Field(target, _) => take(target),
                ExprKind::RemoteCall(_, _, args) => Some(std::mem::take(args)),
                _ => None,
            }
        }
        let mut args = take(e).unwrap_or_default();
        if args.len() != 1 {
            return Err(CompileError::new(format!("`{sup}.on` takes the node, as in `{sup}.on(node).{path}`"), span));
        }
        let mut node = args.pop().unwrap();
        let nt = self.expr(&mut node, scopes)?;
        let want = Type::tagged("atom", "node");
        coerce(&want, &mut node, &nt).map_err(|err| CompileError::new(format!("`{sup}.on` takes a `node` (`Node.connect(...)`, `Node.list()`): {}", err.message), err.span))?;
        Ok(node)
    }

    fn is_supervisor(&self, name: &str) -> bool {
        if name == self.module {
            self.sigs.contains_key(SUPERVISOR)
        } else {
            self.others.get(name).is_some_and(|i| i.contains_key(SUPERVISOR))
        }
    }

    /// The type of path `path` from supervisor `name` (`App.PaymentsEu.Ledger`):
    /// `server<S>`, or `fn(keys) -> server<S>` for a server opened per key.
    fn supervisor_path(&self, name: &str, path: &str, span: Span) -> Result<Type> {
        let lookup = |n: &str| {
            let i = if n == self.module { Some(self.sigs) } else { self.others.get(n) };
            i.and_then(|i| i.get(SUPERVISOR)).and_then(|s| s.fields.clone())
        };
        let root = StructField { name: String::new(), ty: Type::Struct(name.to_string(), Vec::new()), default: None, span };
        let paths = entry_paths(&root, &lookup, &mut Vec::new()).map_err(|m| CompileError::new(m, span))?;
        match paths.iter().find(|(p, _)| p == path) {
            Some((_, Type::Void)) => Err(CompileError::new(
                format!(
                    "`{name}.{path}` is a supervisor: reach its servers through it, as in `{name}.{path}.{}`",
                    paths.iter().find_map(|(p, t)| (*t != Type::Void).then(|| p.strip_prefix(&format!("{path}.")).map(str::to_string)).flatten()).unwrap_or_else(|| "Cache".into())
                ),
                span,
            )),
            Some((_, t)) => Ok(t.clone()),
            None => {
                let names: Vec<String> = paths.iter().filter(|(_, t)| *t != Type::Void).map(|(p, _)| format!("`{name}.{p}`")).collect();
                Err(CompileError::new(format!("supervisor `{name}` has no server `{name}.{path}` (it has: {})", names.join(", ")), span))
            }
        }
    }

    /// `App.Cart(42)` (`KEYED`), `App.Cart.find(42)`, `.keys()`, `.start(42)`,
    /// `.stop(42)`: a server supervisor `App` opens per key, through the
    /// run-time module (`codegen::KEYED_MODULE`).
    /// `App.on(node).Cart(42)` and the others give `node` (the functions
    /// `"get_on@"`, ...).
    #[allow(clippy::too_many_arguments)]
    fn keyed_call(&self, e: &mut Expr, sup: &str, path: &str, keys: &[Type], server: &Type, f: &str, mut args: Vec<Expr>, node: Option<Expr>, scopes: &Scopes) -> Result<Type> {
        let span = e.span;
        let whole = if node.is_some() { format!("{sup}.on(...).{path}") } else { format!("{sup}.{path}") };
        if self.pure {
            return Err(CompileError::new(format!("a server (`{whole}`) can never be used in a pure function: it has side effects"), span));
        }
        let typed = |kind: ExprKind, t: Type| {
            let mut x = Expr::new(kind, span);
            x.ty = Some(t);
            x
        };
        let key_ty = if keys.len() == 1 { keys[0].clone() } else { Type::Tuple(keys.to_vec()) };
        let takes_key = matches!(f, KEYED | "find" | "start" | "stop");
        if !takes_key && f != "keys" {
            return Err(CompileError::new(
                format!("`{whole}` is opened per key: call a server as `{whole}(...).{f}(...)`; `{whole}` itself has `find`, `keys`, `start` and `stop`"),
                span,
            ));
        }
        let wanted = if takes_key { keys.len() } else { 0 };
        let shown = if f == KEYED { whole.clone() } else { format!("{whole}.{f}") };
        if args.len() != wanted {
            let example: Vec<&str> = keys.iter().map(|k| example_of(k)).collect();
            let hint = if takes_key { format!(", as in `{shown}({})`", example.join(", ")) } else { String::new() };
            return Err(CompileError::new(format!("`{shown}` takes {wanted} argument{} (the key){hint}, found {}", if wanted == 1 { "" } else { "s" }, args.len()), span));
        }
        for (a, k) in args.iter_mut().zip(keys) {
            let t = self.expr(a, scopes)?;
            coerce(k, a, &t).map_err(|err| CompileError::new(format!("the key of `{whole}` is `{k}`: {}", err.message), err.span))?;
        }
        let key = if !takes_key {
            None
        } else if args.len() == 1 {
            args.pop()
        } else {
            Some(typed(ExprKind::Tuple(args), key_ty.clone()))
        };
        let ok = |t: Type| Type::Tuple(vec![Type::AtomLit("ok".into()), t]);
        let (function, ret) = match f {
            KEYED => ("get@", server.clone()),
            "find" => ("find@", Type::union(vec![ok(server.clone()), Type::AtomLit("none".into())]).unwrap()),
            "start" => ("start@", Type::union(vec![ok(server.clone()), Type::Tuple(vec![Type::AtomLit("error".into()), Type::AtomLit("already_started".into())])]).unwrap()),
            "stop" => ("stop@", Type::Void),
            _ => ("keys@", Type::list(key_ty)),
        };
        let pool = typed(ExprKind::Atom(child_name(sup, path)), Type::Atom);
        let function = match &node {
            Some(_) => format!("{}_on@", function.trim_end_matches('@')),
            None => function.to_string(),
        };
        let args: Vec<Expr> = std::iter::once(pool).chain(key).chain(node).collect();
        e.kind = ExprKind::ExternCall(ExternCall { module: crate::codegen::KEYED_MODULE.into(), function, args, check: false, rust: None, quiet: None });
        e.ty = Some(ret.clone());
        Ok(ret)
    }

    /// `topic.join(key, pid)`, `.leave(key, pid)`, `.publish(key, message)`,
    /// `.members(key)` on a `Topic<K, M>`, through the run-time module
    /// (`codegen::TOPIC_MODULE`).
    fn topic_call(&self, e: &mut Expr, recv: Expr, k: &Type, m: &Type, f: &str, mut args: Vec<Expr>, scopes: &Scopes) -> Result<Type> {
        let span = e.span;
        if self.pure {
            return Err(CompileError::new("a topic can never be used in a pure function: it has side effects", span));
        }
        let wanted = match f {
            "join" | "leave" | "publish" => 2,
            "members" => 1,
            _ => {
                return Err(CompileError::new(
                    format!("a topic has `join(key, pid)`, `leave(key, pid)`, `publish(key, message)` and `members(key)`, not `{f}`"),
                    span,
                ))
            }
        };
        if args.len() != wanted {
            let shape = match f {
                "join" | "leave" => "(key, pid)",
                "publish" => "(key, message)",
                _ => "(key)",
            };
            return Err(CompileError::new(format!("`{f}` takes {wanted} argument(s): `{f}{shape}`, found {}", args.len()), span));
        }
        let t = self.expr(&mut args[0], scopes)?;
        coerce(k, &mut args[0], &t).map_err(|err| CompileError::new(format!("the topic's keys are `{k}`: {}", err.message), err.span))?;
        let ret = match f {
            "join" | "leave" => {
                // A server joins as the process running now.
                let pt = self.expr(&mut args[1], scopes)?;
                let pt = match converted(&pt) {
                    Some(to) => {
                        coerce(&to, &mut args[1], &pt)?;
                        to
                    }
                    None => pt,
                };
                let Some(takes) = pt.about("pid") else {
                    return Err(CompileError::new(format!("`{f}` takes a process, a `pid<T>` or a server; found `{pt}`"), args[1].span));
                };
                if f == "join" {
                    let mut probe = Expr::new(ExprKind::Var("message@".into()), span);
                    probe.ty = Some(m.clone());
                    if coerce(takes, &mut probe, m).is_err() {
                        return Err(CompileError::new(
                            format!("the topic sends `{m}` messages, and this process takes `{takes}`: it cannot join"),
                            args[1].span,
                        ));
                    }
                }
                Type::Void
            }
            "publish" => {
                let mt = self.expr(&mut args[1], scopes)?;
                coerce(m, &mut args[1], &mt).map_err(|err| CompileError::new(format!("the topic sends `{m}` messages: {}", err.message), err.span))?;
                Type::Void
            }
            _ => Type::list(Type::pid(m.clone())),
        };
        let args: Vec<Expr> = std::iter::once(recv).chain(args).collect();
        e.kind = ExprKind::ExternCall(ExternCall { module: crate::codegen::TOPIC_MODULE.into(), function: f.into(), args, check: false, rust: None, quiet: None });
        e.ty = Some(ret.clone());
        Ok(ret)
    }

    /// `-a` of a struct with a function marked `@Operator.negate`, `~a` with
    /// `@Operator.bit_not`: its call, left in `x`, which is checked already.
    fn struct_unary(&self, op: UnOp, x: &mut Expr, t: &Type, span: Span, scopes: &Scopes) -> Result<Option<Type>> {
        let sign = match op {
            UnOp::Neg => "negate",
            UnOp::BitNot => "bit_not",
            UnOp::Not => return Ok(None),
        };
        let Type::Struct(s, _) = t else { return Ok(None) };
        let iface = if *s == self.module { Some(self.sigs) } else { self.others.get(s.as_str()) };
        let mut named: Vec<&String> = iface.into_iter().flatten().filter(|(_, sig)| sig.operators.iter().any(|o| o.0 == sign)).map(|(f, _)| f).collect();
        named.sort();
        if let [f, g, ..] = named.as_slice() {
            return Err(CompileError::new(format!("`{}{t}` may be `{s}.{f}` or `{s}.{g}`: call the one you mean", if op == UnOp::Neg { "-" } else { "~" }), span));
        }
        let Some(f) = named.pop().cloned() else { return Ok(None) };
        // The checked value stands in as a variable while the call is checked.
        let name = fresh("operand");
        let mut inner = scopes.clone();
        inner.push(HashMap::from([(name.clone(), t.clone())]));
        let mut args = vec![Expr::new(ExprKind::Var(name), x.span)];
        let sig = self.method_sig(s, &f, span)?;
        let ty = self.call(&format!("{s}.{f}"), &sig, &mut args, &inner, span)?;
        args[0] = std::mem::replace(x, Expr::new(ExprKind::Bool(false), span));
        *x = Expr::new(if *s == self.module { ExprKind::Call(f, args) } else { ExprKind::RemoteCall(s.clone(), f, args) }, span);
        Ok(Some(ty))
    }

    /// `a < b` where a side is a struct: the operator and the sides, checked.
    fn compared_structs(&self, e: &Expr, scopes: &Scopes) -> Result<Option<(BinOp, Expr, Expr)>> {
        let ExprKind::Binary(op @ (BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge), l, r) = &e.kind else { return Ok(None) };
        let (mut l, mut r) = ((**l).clone(), (**r).clone());
        let sides = [self.expr(&mut l, scopes)?, self.expr(&mut r, scopes)?];
        Ok(sides.iter().any(|t| matches!(t, Type::Struct(..))).then_some((*op, l, r)))
    }

    /// `a + b` where a side is a struct with a function marked
    /// `@Operator.add` that takes both: its call, left in `l`. Both sides are
    /// checked already.
    #[allow(clippy::too_many_arguments)]
    fn struct_operator(&self, op: BinOp, l: &mut Expr, r: &mut Expr, lt: &Type, rt: &Type, span: Span, scopes: &Scopes) -> Result<Option<Type>> {
        let compares = matches!(op, BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge);
        let sign = match op {
            BinOp::Add => "add",
            BinOp::Sub => "subtract",
            BinOp::Mul => "multiply",
            BinOp::Div => "divide",
            BinOp::Rem => "remainder",
            BinOp::BitAnd => "bit_and",
            BinOp::BitOr => "bit_or",
            BinOp::BitXor => "bit_xor",
            BinOp::Shl => "shift_left",
            BinOp::Shr => "shift_right",
            _ if compares => "compare",
            _ => return Ok(None),
        };
        let mut structs: Vec<&str> = Vec::new();
        for t in [lt, rt] {
            if let Type::Struct(s, _) = t {
                if !structs.contains(&s.as_str()) {
                    structs.push(s);
                }
            }
        }
        // The checked sides stand in as variables while the calls are checked.
        let (a, b) = (fresh("left"), fresh("right"));
        let mut inner = scopes.clone();
        inner.push(HashMap::from([(a.clone(), lt.clone()), (b.clone(), rt.clone())]));
        let var = |n: &str, at: Span| Expr::new(ExprKind::Var(n.into()), at);
        let mut fits: Vec<(bool, String, Expr, Type, Expr)> = Vec::new();
        let mut takes = Vec::new();
        let mut swapped = false;
        let mut wrong = None;
        // As written first, then the other way around.
        for swap in [false, true] {
            if !fits.is_empty() {
                break;
            }
            swapped = swap;
            for s in &structs {
                let iface = if *s == self.module { Some(self.sigs) } else { self.others.get(*s) };
                let mut named: Vec<_> = iface.into_iter().flatten().filter(|(_, sig)| sig.operators.iter().any(|o| o.0 == sign && (o.1 || !swap)) && sig.params.len() == 2).collect();
                named.sort_by_key(|(n, _)| n.to_string());
                for (f, sig) in named {
                    let mut args = vec![var(&a, l.span), var(&b, r.span)];
                    let mut types = [lt, rt];
                    if swap {
                        args.reverse();
                        types.reverse();
                    } else {
                        let side = |t: &Type| if t.members().len() > 1 { format!("({t})") } else { t.to_string() };
                        takes.push(format!("`{} {op} {}`", side(&sig.params[0]), side(&sig.params[1])));
                    }
                    let made = |args: Vec<Expr>| Expr::new(if *s == self.module { ExprKind::Call(f.clone(), args) } else { ExprKind::RemoteCall(s.to_string(), f.clone(), args) }, span);
                    let written = made(args.clone());
                    match self.call(&format!("{s}.{f}"), sig, &mut args, &inner, span).map(|t| (made(args), t)) {
                        Ok((call, t)) => fits.push((sig.params[0] == *types[0] && sig.params[1] == *types[1], format!("{s}.{f}"), call, t, written)),
                        // The sides fit, so it is something else: a function
                        // that is not `pure` in one that is.
                        Err(e) if sig.type_params.is_empty() && sig.params.iter().zip(types).all(|(p, t)| fits_type(p, t, true)) => wrong = Some(e),
                        Err(_) => {}
                    }
                }
            }
        }
        if fits.len() > 1 && fits.iter().any(|f| f.0) {
            fits.retain(|f| f.0);
        }
        if fits.len() > 1 {
            return Err(CompileError::new(format!("`{lt} {op} {rt}` may be `{}` or `{}`: call the one you mean", fits[0].1, fits[1].1), span));
        }
        let Some((_, _, mut call, mut t, written)) = fits.pop() else {
            if let Some(e) = wrong {
                return Err(e);
            }
            if takes.is_empty() {
                return Ok(None);
            }
            return Err(CompileError::new(format!("operator `{op}` cannot be applied to `{lt}` and `{rt}` (there is {})", takes.join(", ")), span));
        };
        fn put(e: &mut Expr, name: &str, value: &mut Option<Expr>) {
            if matches!(&e.kind, ExprKind::Var(n) if n == name) {
                if let Some(v) = value.take() {
                    *e = v;
                }
                return;
            }
            e.children_mut().into_iter().for_each(|c| put(c, name, value));
        }
        // The left side is evaluated first, also as the second argument.
        let plain = |e: &Expr| matches!(e.kind, ExprKind::Var(_) | ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Str(_));
        if swapped && !plain(l) && !plain(r) {
            let mut both = Expr::new(
                ExprKind::Lambda(Box::new(Lambda {
                    params: vec![(a.clone(), Some(lt.clone()), l.span), (b.clone(), Some(rt.clone()), r.span)],
                    ret: Some(t.clone()),
                    body: vec![Stmt::Return { value: Some(written), span }],
                    expr_body: true,
                })),
                span,
            );
            self.lambda(&mut both, None, scopes)?;
            let sides = [&mut *l, &mut *r].map(|x| std::mem::replace(x, Expr::new(ExprKind::Bool(false), span)));
            call = Expr::new(ExprKind::Apply(Box::new(both), sides.into()), span);
        }
        for (name, side) in [(&a, &mut *l), (&b, &mut *r)] {
            let mut value = Some(std::mem::replace(side, Expr::new(ExprKind::Bool(false), span)));
            put(&mut call, name, &mut value);
        }
        if compares {
            let op = match op {
                BinOp::Lt if swapped => BinOp::Gt,
                BinOp::Gt if swapped => BinOp::Lt,
                BinOp::Le if swapped => BinOp::Ge,
                BinOp::Ge if swapped => BinOp::Le,
                op => op,
            };
            let (eq, atom) = match op {
                BinOp::Lt => (BinOp::Eq, "less"),
                BinOp::Gt => (BinOp::Eq, "greater"),
                BinOp::Le => (BinOp::Ne, "greater"),
                _ => (BinOp::Ne, "less"),
            };
            let atom = Expr { ty: Some(Type::AtomLit(atom.into())), ..Expr::new(ExprKind::Atom(atom.into()), span) };
            call = Expr::new(ExprKind::Binary(eq, Box::new(call), Box::new(atom)), span);
            t = Type::Bool;
        }
        call.ty = Some(t.clone());
        *l = call;
        Ok(Some(t))
    }

    /// `(Decimal) x`, `(float) price`: the call of the `@Operator.cast`
    /// function, of the struct on either side, that takes one and gives the other.
    fn struct_cast(&self, x: &mut Expr, from: &Type, target: &Type, span: Span, scopes: &Scopes) -> Result<ExprKind> {
        let mut structs: Vec<&str> = Vec::new();
        for t in [from, target] {
            if let Type::Struct(s, _) = t {
                if !structs.contains(&s.as_str()) {
                    structs.push(s);
                }
            }
        }
        let name = fresh("operand");
        let mut inner = scopes.clone();
        inner.push(HashMap::from([(name.clone(), from.clone())]));
        let mut fits: Vec<(bool, String, Expr)> = Vec::new();
        let mut casts = Vec::new();
        for s in &structs {
            let iface = if *s == self.module { Some(self.sigs) } else { self.others.get(*s) };
            let mut named: Vec<_> = iface.into_iter().flatten().filter(|(_, sig)| sig.operators.iter().any(|o| o.0 == "cast") && sig.params.len() == 1).collect();
            named.sort_by_key(|(n, _)| n.to_string());
            for (f, sig) in named {
                casts.push(format!("`{}` to `{}`", sig.params[0], sig.ret));
                let args = vec![Expr::new(ExprKind::Var(name.clone()), x.span)];
                let mut call = Expr::new(if *s == self.module { ExprKind::Call(f.clone(), args) } else { ExprKind::RemoteCall(s.to_string(), f.clone(), args) }, span);
                if matches!(self.expr(&mut call, &inner), Ok(t) if t == *target) {
                    fits.push((sig.params[0] == *from, format!("{s}.{f}"), call));
                }
            }
        }
        if fits.len() > 1 && fits.iter().any(|f| f.0) {
            fits.retain(|f| f.0);
        }
        if fits.len() > 1 {
            return Err(CompileError::new(format!("`({target})` of a `{from}` may be `{}` or `{}`: call the one you mean", fits[0].1, fits[1].1), span));
        }
        let Some((_, _, mut call)) = fits.pop() else {
            let there = if casts.is_empty() { String::new() } else { format!(" (there are casts of {})", casts.join(", ")) };
            return Err(CompileError::new(format!("cannot cast `{from}` to `{target}`{there}"), span));
        };
        fn put(e: &mut Expr, name: &str, value: &mut Option<Expr>) {
            if matches!(&e.kind, ExprKind::Var(n) if n == name) {
                if let Some(v) = value.take() {
                    *e = v;
                }
                return;
            }
            e.children_mut().into_iter().for_each(|c| put(c, name, value));
        }
        let mut value = Some(std::mem::replace(x, Expr::new(ExprKind::Bool(false), span)));
        put(&mut call, &name, &mut value);
        Ok(call.kind)
    }

    /// `value.f(args)`: `S.f(value, args)`, the value evaluated first.
    fn method_call(&self, e: &mut Expr, scopes: &Scopes) -> Result<Type> {
        let span = e.span;
        let ExprKind::MethodCall(recv, f, args) = std::mem::replace(&mut e.kind, ExprKind::Bool(false)) else { unreachable!() };
        let mut recv = *recv;
        if let ExprKind::Var(n) = &recv.kind {
            if let Some(v) = n.strip_prefix("type@") {
                let v = v.to_string();
                return self.type_call(e, &v, f, args, scopes);
            }
        }
        // A path from a supervisor: `App.Cart(42)`, `App.Cart.keys()`.
        if let ExprKind::Field(target, path) = &recv.kind {
            if let ExprKind::Var(sup) = &target.kind {
                if scopes.lookup(sup).is_none() && self.is_supervisor(sup) {
                    let ty = self.supervisor_path(sup, path, recv.span)?;
                    if let Type::Fn(keys, server) = &ty {
                        return self.keyed_call(e, &sup.clone(), &path.clone(), keys, server, &f, args, None, scopes);
                    }
                    if f == KEYED {
                        return Err(CompileError::new(format!("`{sup}.{path}` is one server, not one per key: call it as `{sup}.{path}.f(...)`"), span));
                    }
                }
            }
        }
        // `App.on(node).Cart(42)`, `App.on(node).Cart.find(42)`: a key's
        // server of another node.
        if let Some((sup, path)) = self.on_node_path(&recv, scopes) {
            if resolve_upper(&f) {
                let full = if path.is_empty() { f.clone() } else { format!("{path}.{f}") };
                let ty = self.supervisor_path(&sup, &full, span)?;
                let Type::Fn(keys, server) = &ty else {
                    return Err(CompileError::new(format!("`{sup}.on(...).{full}` is one server, not one per key: call it as `{sup}.on(node).{full}.f(...)`"), span));
                };
                let node = self.on_node_arg(&mut recv, &sup, &full, scopes)?;
                return self.keyed_call(e, &sup, &full, keys, server, KEYED, args, Some(node), scopes);
            }
            if !path.is_empty() {
                if let Type::Fn(keys, server) = &self.supervisor_path(&sup, &path, span)? {
                    let node = self.on_node_arg(&mut recv, &sup, &path, scopes)?;
                    return self.keyed_call(e, &sup, &path, keys, server, &f, args, Some(node), scopes);
                }
            }
        }
        // `App.Counter.add(1)`: called by its name on this node.
        let direct = match &recv.kind {
            ExprKind::Field(target, path) => match &target.kind {
                ExprKind::Var(sup) if scopes.lookup(sup).is_none() && self.is_supervisor(sup) => Some(child_name(sup, path)),
                _ => None,
            },
            _ => None,
        };
        // Type arguments given to this call are not for a call in the value,
        // which may start at the same place: `Names(db).read<int>()`.
        let explicit = self.explicit.borrow_mut().take();
        // `List.take.with(2)`: which function it is, and what its type
        // parameters are, comes from the values given to it and from the
        // type expected of the function without them.
        if f == "with" && self.takes_expected(&recv, scopes) {
            let expected = self.want.borrow_mut().take();
            let (first, ret) = match expected {
                Some(Type::Fn(mut ps, ret)) if ps.len() == 1 => (ps.remove(0), *ret),
                _ => (unknown_var(), unknown_var()),
            };
            let given = args.iter().map(|a| self.expr(&mut a.clone(), scopes).unwrap_or_else(|_| unknown_var()));
            let params = std::iter::once(first).chain(given).collect();
            *self.want.borrow_mut() = Some(Type::Fn(params, Box::new(ret)));
        }
        let rt = self.expr(&mut recv, scopes);
        if f == "with" {
            self.want.borrow_mut().take();
        }
        let rt = self.declaring(rt?, &f);
        *self.explicit.borrow_mut() = explicit;
        if let (Some(name), ExprKind::Tuple(_)) = (direct, &recv.kind) {
            recv.kind = ExprKind::Atom(name);
        }
        if let Some((k, m)) = rt.topic_parts() {
            return self.topic_call(e, recv, k, m, &f, args, scopes);
        }
        if let Type::Server(state) = &rt {
            let Type::Struct(s, xs) = &**state else { unreachable!() };
            return self.server_call(e, recv, s, xs, f, args, scopes);
        }
        if f == "with" && matches!(rt, Type::Fn(..)) {
            return self.with_call(e, recv, &rt, args, scopes);
        }
        // (A field that holds a function may have the name too.)
        let fields = if let Type::Struct(s, _) = &rt { self.struct_sig(s).and_then(|sig| sig.fields.as_ref()) } else { None };
        let f = match self.pick_method(&rt, f.clone(), args.len() + 1, span) {
            Err(_) if fields.is_some_and(|fs| fs.iter().any(|x| x.name == f)) => f,
            picked => picked?,
        };
        // `a.add(b)` where `a` is a `T` of `<T: Money>`: the function of its struct.
        if let Type::Var(v) = &rt {
            if bound_of(v).is_some_and(|b| !b.interfaces.is_empty()) {
                let (sig, _) = self.bound_fn_sig(v, &f, span)?;
                if sig.params.first() != Some(&rt) {
                    return Err(CompileError::new(format!("the first parameter of `{f}` is not a `{v}`: call it as `{v}.{f}(...)`"), span));
                }
                let tmp = fresh("recv");
                let mut inner = scopes.clone();
                inner.push(HashMap::from([(tmp.clone(), rt.clone())]));
                let mut all = vec![Expr::new(ExprKind::Var(tmp.clone()), recv.span)];
                all.extend(args);
                let ty = self.call(&format!("{v}.{f}"), &sig, &mut all, &inner, span)?;
                all.remove(0);
                let atom = crate::arity::plain(&f).to_string();
                let name = Expr { ty: Some(Type::AtomLit(atom.clone())), ..Expr::new(ExprKind::Atom(atom), span) };
                let list = Expr::new(ExprKind::List(all), span);
                e.kind = ExprKind::ExternCall(ExternCall { module: crate::codegen::IFACE_MODULE.into(), function: crate::codegen::iface_send(&sig.ret).into(), args: vec![recv, name, list], check: false, rust: None, quiet: None });
                e.ty = Some(ty.clone());
                return Ok(ty);
            }
        }
        if let Type::Struct(s, _) = &rt {
            if let Some(tag) = self.struct_sig(s).and_then(extern_tag) {
                let elixir = tag.strip_prefix("Elixir.").unwrap_or(tag);
                return Err(CompileError::new(
                    format!("`{s}` is an extern struct, with no functions of its own: call a function of `{elixir}` declared in an extern block, as in `Module.{f}(value)`"),
                    span,
                ));
            }
        }
        // `route.call(params, req)`: a field that holds a function, where
        // the struct has no function of that name.
        if let Type::Struct(s, _) = &rt {
            if self.method_sig(s, &f, span).is_err() && self.struct_sig(s).and_then(|sig| sig.fields.as_ref()).is_some_and(|fs| fs.iter().any(|x| x.name == crate::arity::plain(&f))) {
                let f = crate::arity::plain(&f).to_string();
                // (the checked value stands in as a variable)
                let tmp = fresh("recv");
                let mut inner = scopes.clone();
                inner.push(HashMap::from([(tmp.clone(), rt.clone())]));
                let mut field = Expr::new(ExprKind::Field(Box::new(Expr::new(ExprKind::Var(tmp), recv.span)), f.clone()), span);
                let t = self.expr(&mut field, &inner)?;
                if let ExprKind::Field(r, _) = &mut field.kind {
                    **r = recv;
                }
                let Type::Fn(ps, ret) = &t else {
                    return Err(CompileError::new(format!("field `{f}` is a `{t}`, not a function"), span));
                };
                if ps.contains(&Type::Rest) {
                    return Err(rest_call(&f, &t, span));
                }
                if ps.len() != args.len() {
                    return Err(CompileError::new(format!("`{f}` takes {} argument(s) but {} were given", ps.len(), args.len()), span));
                }
                let mut args = args;
                self.value_args(&f, ps, &mut args, scopes)?;
                let ret = (**ret).clone();
                e.kind = ExprKind::Apply(Box::new(field), args);
                e.ty = Some(ret.clone());
                return Ok(ret);
            }
        }
        // A database of any package: its value is the server's, and the run
        // time finds the package's functions by it.
        if matches!(&rt, Type::Interface(i, _) if i == crate::ast::SQL_DATABASE) {
            if DB_CALLS.contains(&f.as_str()) {
                return self.db_call(e, recv, crate::ast::SQL_DATABASE, &f, args, scopes);
            }
            if f == "query" {
                return Err(raw_query(span));
            }
            return Err(CompileError::new(format!("a `SqlDatabase` has no function `{f}` for a program (it has: `all`, `one`, `run`, `transaction`)"), span));
        }
        let (s, sig) = match &rt {
            Type::Struct(s, _) => (s, self.method_sig(s, &f, span)?),
            Type::Interface(i, iargs) => (i, self.iface_fn_sig(i, &f, Some(iargs), span)?),
            _ => {
                // A union with a member that has the function: a typed
                // pattern picks it (a name in a pattern has the type of the
                // whole value, without the members other arms took).
                let has = |m: &Type| self.pick_method(m, f.clone(), args.len() + 1, span).is_ok_and(|f| match m {
                    Type::Struct(s, _) => self.struct_sig(s).is_some_and(|sig| extern_tag(sig).is_none()) && self.method_sig(s, &f, span).is_ok(),
                    Type::Interface(i, iargs) => self.iface_fn_sig(i, &f, Some(iargs), span).is_ok(),
                    _ => false,
                });
                let hint = match (&rt, &recv.kind) {
                    (Type::Union(ms), ExprKind::Var(n)) => ms.iter().find(|m| has(m)).map(|m| format!(": pick the `{m}` with a typed pattern first, as in `{n}: {m} -> {n}.{f}(...)`")),
                    (Type::Union(ms), _) => ms.iter().find(|m| has(m)).map(|m| format!(": pick the `{m}` with a typed pattern first, as in `x: {m} -> x.{f}(...)`")),
                    _ => None,
                };
                return Err(CompileError::new(format!("`.{f}(...)` calls a function of a struct, and `{rt}` is not one{}", hint.unwrap_or_default()), recv.span));
            }
        };
        // The checked value stands in as a variable while the call is checked.
        let tmp = fresh("recv");
        let mut inner = scopes.clone();
        inner.push(HashMap::from([(tmp.clone(), rt.clone())]));
        let mut all = vec![Expr::new(ExprKind::Var(tmp.clone()), recv.span)];
        all.extend(args);
        let ty = self.call(&format!("{s}.{f}"), &sig, &mut all, &inner, span)?;
        all[0] = recv;
        // Inside the struct the call is local (even where a variable has the
        // function's name).
        e.kind = if *s == self.module { ExprKind::Call(f, all) } else { ExprKind::RemoteCall(s.clone(), f, all) };
        e.ty = Some(ty.clone());
        Ok(ty)
    }

    /// `${euro}` in `html"..."`, where `value` (checked, a `t`) is or holds a
    /// `Html.Renderable`: the same as a `Html` (see [`render_expr`]).
    fn render(&self, value: &mut Expr, t: &Type, scopes: &Scopes) -> Result<Type> {
        // The checked value stands in as a variable while the rest is checked.
        let tmp = fresh("shown");
        let mut inner = scopes.clone();
        inner.push(HashMap::from([(tmp.clone(), t.clone())]));
        let mut rendered = render_expr(&tmp, t, value.span);
        let ty = self.expr(&mut rendered, &inner)?;
        fn put(e: &mut Expr, name: &str, value: &mut Option<Expr>) {
            if matches!(&e.kind, ExprKind::Var(n) if n == name) {
                if let Some(v) = value.take() {
                    *e = v;
                }
                return;
            }
            e.children_mut().into_iter().for_each(|c| put(c, name, value));
        }
        let mut checked = Some(std::mem::replace(value, Expr::new(ExprKind::Bool(true), value.span)));
        put(&mut rendered, &tmp, &mut checked);
        *value = rendered;
        Ok(ty)
    }

    /// `ada.with_value` (no parentheses): the function with `ada` as its first
    /// argument, `ada` evaluated once:
    /// `((recv@) -> (arg@1, ...) -> S.f(recv@, arg@1, ...))(ada)`.
    fn method_value(&self, e: &mut Expr, scopes: &Scopes) -> Result<Type> {
        let span = e.span;
        let ExprKind::Field(recv, f) = std::mem::replace(&mut e.kind, ExprKind::Bool(false)) else { unreachable!() };
        let recv = *recv;
        let rt = self.declaring(recv.ty.clone().expect("typed"), &f);
        if let Type::Struct(s, _) = &rt {
            if let Some(sig) = self.struct_sig(s).filter(|sig| extern_tag(sig).is_some()) {
                return Err(CompileError::new(no_field(s, &f, sig.fields.as_deref().unwrap_or_default()), span));
            }
        }
        let f = match self.method_owner(&rt, &f).and_then(|m| Some((self.functions_of(&m)?, m))) {
            Some((iface, m)) => pick_value(iface, &f, &format!("{m}.{f}"), self.wanted(), 1, m != self.module, span)?.unwrap_or(f),
            None => f,
        };
        let (s, sig) = match &rt {
            Type::Struct(s, _) => (s, self.method_sig(s, &f, span)?),
            Type::Interface(i, iargs) => (i, self.iface_fn_sig(i, &f, Some(iargs), span)?),
            _ => unreachable!(),
        };
        if let Some(t) = &sig.receives {
            return Err(CompileError::new(format!("`{s}.{f}` takes messages (`receives {t}`), so it cannot be used as a value"), span));
        }
        // The type parameters from the value, then from the expected type.
        let mut found: Found = HashMap::new();
        collect_vars(&sig.params[0], &rt, &sig.type_params, &mut found);
        let want = self.want.borrow_mut().take();
        if let Some(Type::Fn(ps, r)) = &want {
            if ps.len() + 1 == sig.params.len() {
                for (p, a) in sig.params[1..].iter().zip(ps).chain(std::iter::once((&sig.ret, &**r))) {
                    if !has_unknown_var(a) {
                        collect_vars(p, a, &sig.type_params, &mut found);
                    }
                }
            }
        }
        let mut bound = HashMap::new();
        for v in &sig.type_params {
            let Some(t) = found.get(v).and_then(infer_given) else {
                return Err(CompileError::new(
                    format!("cannot tell what type parameter `{v}` of `{s}.{f}` is here: use it where a function type is expected, or wrap it in a lambda"),
                    span,
                ));
            };
            bound.insert(v.clone(), t);
        }
        let subst = |t: &Type| t.subst(&|n| bound.get(n).cloned()).map_err(|m| CompileError::new(m, span));
        let params: Vec<Type> = sig.params[1..].iter().map(subst).collect::<Result<_>>()?;
        let ret = subst(&sig.ret)?;
        let me = fresh("recv");
        let names: Vec<String> = (1..=params.len()).map(|i| format!("arg@{i}")).collect();
        let mut call_args = vec![Expr::new(ExprKind::Var(me.clone()), span)];
        call_args.extend(names.iter().map(|n| Expr::new(ExprKind::Var(n.clone()), span)));
        let call = if *s == self.module { ExprKind::Call(f.clone(), call_args) } else { ExprKind::RemoteCall(s.clone(), f.clone(), call_args) };
        let fn_type = Type::Fn(params.clone(), Box::new(ret.clone()));
        let inner = Lambda {
            params: names.into_iter().zip(&params).map(|(n, t)| (n, Some(t.clone()), span)).collect(),
            ret: Some(ret),
            body: vec![Stmt::Return { value: Some(Expr::new(call, span)), span }],
            expr_body: true,
        };
        let outer = Lambda {
            params: vec![(me, Some(rt.clone()), span)],
            ret: Some(fn_type.clone()),
            body: vec![Stmt::Return { value: Some(Expr::new(ExprKind::Lambda(Box::new(inner)), span)), span }],
            expr_body: true,
        };
        let mut outer = Expr::new(ExprKind::Lambda(Box::new(outer)), span);
        self.lambda(&mut outer, None, scopes)?;
        e.kind = ExprKind::Apply(Box::new(outer), vec![recv]);
        e.ty = Some(fn_type.clone());
        Ok(fn_type)
    }

    /// The common type of the items of a list or of a map's keys or values:
    /// the first known one, except that mixed numbers become float (and int64
    /// next to int becomes int). Converts the items to it. `Void` if there are
    /// no items (the empty literal takes its type from context).
    fn unify(&self, items: Vec<&mut Expr>, scopes: &Scopes, what: &str) -> Result<Type> {
        let mut types = Vec::new();
        let mut items = items;
        for item in items.iter_mut() {
            let t = self.expr(item, scopes)?;
            if t == Type::Void {
                return Err(CompileError::new(format!("{what} cannot hold a `void` value"), item.span));
            }
            types.push(t);
        }
        join(&mut items, &types, true)
    }

    /// Binds the names of `pattern` against a value of type `t` (`span` is
    /// the value's, for errors).
    fn bind(&self, pattern: &mut Pattern, t: &Type, span: Span, scopes: &Scopes, out: &mut Vec<(String, Type)>) -> Result<()> {
        match pattern {
            Pattern::Skip => Ok(()),
            Pattern::Or(alts, _) => self.bind(&mut alts[0], t, span, scopes, out),
            Pattern::As(inner, name, s) => {
                self.bind(inner, t, span, scopes, out)?;
                self.bind(&mut Pattern::Name(name.clone(), *s), t, span, scopes, out)
            }
            Pattern::Name(name, s) => {
                if has_unknown(t) {
                    return Err(CompileError::new(format!("cannot infer the type of `{name}` (an empty list or map)"), *s));
                }
                out.push((name.clone(), t.clone()));
                Ok(())
            }
            Pattern::Tuple(items, s) => {
                let Type::Tuple(types) = t else {
                    return Err(CompileError::new(format!("a tuple pattern `(...)` needs a tuple, found `{t}`"), span));
                };
                if types.len() != items.len() {
                    return Err(CompileError::new(
                        format!("this pattern has {} element(s) but the value is a `{t}` with {}", items.len(), types.len()),
                        *s,
                    ));
                }
                for (p, t) in items.iter_mut().zip(types) {
                    self.bind(p, t, span, scopes, out)?;
                }
                Ok(())
            }
            Pattern::List(items, rest, s) => {
                let Type::List(elem) = t else {
                    return Err(CompileError::new(format!("a list pattern `[...]` needs a list, found `{t}`"), *s));
                };
                for p in items.iter_mut() {
                    self.bind(p, elem, span, scopes, out)?;
                }
                if let Some(r) = rest {
                    self.bind(r, t, span, scopes, out)?;
                }
                Ok(())
            }
            Pattern::Bytes(segs, s) => {
                if self.pure {
                    return Err(CompileError::new("cannot take `bytes[...]` apart in a pure function yet", *s));
                }
                if *t != Type::Bytes {
                    return Err(CompileError::new(format!("a `bytes[...]` pattern needs `bytes`, found `{t}`"), *s));
                }
                self.bind_bytes(segs, *s, scopes, out)
            }
            Pattern::Literal(_) | Pattern::Typed(..) | Pattern::Range(..) | Pattern::Prefix(..) | Pattern::Equal(_) | Pattern::After(_) => {
                Err(CompileError::new(format!("this pattern can never match a `{t}`"), pattern.span().unwrap_or(span)))
            }
            Pattern::Struct(name, fields, s) => {
                self.normalize_struct(name, fields, *s)?;
                let Type::Struct(n, args) = t else {
                    return Err(CompileError::new(format!("a `{name}(...)` pattern needs a `{name}`, found `{t}`"), *s));
                };
                if n != name {
                    return Err(CompileError::new(format!("a `{name}(...)` pattern needs a `{name}`, found `{t}`"), *s));
                }
                for ((_, p), ft) in fields.iter_mut().zip(struct_fields(n, args)) {
                    self.bind(p, &ft, span, scopes, out)?;
                }
                Ok(())
            }
            Pattern::Map(entries, _, s) => {
                let Type::Map(kt, vt) = t else {
                    let hint = match t {
                        Type::Tuple(_) => "; to take a tuple apart write `let (a, b) = ...;`",
                        _ => "",
                    };
                    return Err(CompileError::new(format!("a map pattern `{{...}}` needs a map, found `{t}`{hint}"), *s));
                };
                if has_unknown(t) {
                    return Err(CompileError::new("an empty map literal has no keys to take apart", span));
                }
                for (k, p) in entries.iter_mut() {
                    let found = self.key(k, scopes)?;
                    coerce(kt, k, &found)?;
                    self.bind(p, vt, span, scopes, out)?;
                }
                Ok(())
            }
        }
    }

    /// The names a `bytes[...]` pattern binds, segment by segment.
    fn bind_bytes(&self, segs: &mut [Segment<Pattern>], span: Span, scopes: &Scopes, out: &mut Vec<(String, Type)>) -> Result<()> {
        let mut bits: u64 = 0;
        let count = segs.len();
        // A size names a variable from before the pattern, or one bound by an
        // earlier segment of this `bytes[...]`.
        let first = out.len();
        for (i, seg) in segs.iter_mut().enumerate() {
            let sspan = seg.span;
            if let SegKind::Bytes(Some(n)) = &mut seg.kind {
                // The size sees earlier segments, then the names before the pattern.
                let mut inner = scopes.clone();
                inner.push(out[first..].iter().cloned().collect());
                if let Err(e) = self.size(n, &inner, true) {
                    // Name the segments for an unknown name.
                    return Err(match &n.kind {
                        ExprKind::Var(name) if e.message.contains("unknown") => CompileError::new(
                            format!("unknown variable `{name}`: the number of bytes comes from an earlier segment or a variable"),
                            sspan,
                        ),
                        _ => e,
                    });
                }
            }
            let (want, what) = match &seg.kind {
                SegKind::Int { signed, bits: n, .. } => {
                    if let Pattern::Literal(e) = &seg.value {
                        let v = lit_int(e).ok_or_else(|| CompileError::new("an integer segment matches an integer", sspan))?;
                        fits(v, *signed, *n, sspan)?;
                    }
                    (Type::Int, "a name, `_` or an integer")
                }
                SegKind::Float { .. } => (Type::Float, "a name or `_`"),
                SegKind::Bytes(_) => (Type::Bytes, "a name or `_`"),
                SegKind::Byte => {
                    let Pattern::Literal(e) = &seg.value else { unreachable!() };
                    let v = lit_int(e).unwrap_or(-1);
                    if !(0..=255).contains(&v) {
                        return Err(CompileError::new("a byte is a number from 0 to 255 (`0x00` to `0xFF`); write `u16(...)` and such for others", sspan));
                    }
                    bits += 8;
                    continue;
                }
                SegKind::Text => {
                    let Pattern::Literal(Expr { kind: ExprKind::Str(text), .. }) = &seg.value else { unreachable!() };
                    bits += 8 * text.len() as u64;
                    continue;
                }
                SegKind::Raw(b) => {
                    bits += 8 * b.0.len() as u64;
                    continue;
                }
                SegKind::Rest => {
                    if i + 1 != count {
                        return Err(CompileError::new("`...rest` stands at the end of a `bytes[...]` pattern", sspan));
                    }
                    if bits % 8 != 0 {
                        return Err(CompileError::new("`...rest` starts on a whole byte: the segments before it make a number of bits that is no multiple of 8", sspan));
                    }
                    (Type::Bytes, "a name or `_`")
                }
            };
            bits += u64::from(seg.kind.bits(0).unwrap_or(0));
            match &mut seg.value {
                Pattern::Name(name, _) => out.push((name.clone(), want)),
                Pattern::Skip => {}
                Pattern::Literal(_) if matches!(seg.kind, SegKind::Int { .. }) => {}
                Pattern::Literal(e) if matches!(seg.kind, SegKind::Float { .. }) && matches!(lit_key(e).get(..2), Some("f:") | Some("i:")) => {}
                _ => return Err(CompileError::new(format!("a segment of a `bytes[...]` pattern holds {what}"), sspan)),
            }
        }
        if bits % 8 != 0 {
            return Err(CompileError::new(format!("`bytes[...]` holds whole bytes, and these segments make {bits} bits"), span));
        }
        Ok(())
    }

    /// The `n` of `bytes(x, n)`: an `int`, not a negative literal; in a
    /// pattern, an expression a guard allows.
    fn size(&self, n: &mut Expr, scopes: &Scopes, pattern: bool) -> Result<()> {
        let before = self.try_ok.replace(false);
        let t = self.expr(n, scopes);
        self.try_ok.set(before);
        let t = t?;
        if !matches!(t, Type::Int | Type::Int64) {
            return Err(CompileError::new(format!("the number of bytes is an `int`, found `{t}`"), n.span));
        }
        if lit_int(n).is_some_and(|v| v < 0) {
            return Err(CompileError::new("the number of bytes cannot be negative", n.span));
        }
        if pattern {
            self.guard_calls(n);
            guard_safe(n).map_err(|e| {
                let m = e.message.replacen("a guard cannot use", "the number of bytes in a pattern is computed like a guard, which cannot use", 1);
                CompileError::new(m.replacen("a guard can only call", "the number of bytes in a pattern is computed like a guard, which can only call", 1), e.span)
            })?;
        }
        Ok(())
    }

    /// `bytes[...]` built from its segments.
    fn bytes_expr(&self, segs: &mut [Segment<Expr>], span: Span, scopes: &Scopes) -> Result<Type> {
        let mut bits: u64 = 0;
        for seg in segs.iter_mut() {
            let sspan = seg.span;
            match &mut seg.kind {
                SegKind::Int { signed, bits: n, .. } => {
                    let t = self.expr(&mut seg.value, scopes)?;
                    if !matches!(t, Type::Int | Type::Int64) {
                        return Err(CompileError::new(format!("an integer segment takes an `int`, found `{t}`"), seg.value.span));
                    }
                    if let Some(v) = lit_int(&seg.value) {
                        fits(v, *signed, *n, seg.value.span)?;
                    }
                    bits += u64::from(*n);
                }
                SegKind::Float { bits: n, .. } => {
                    let t = self.expr(&mut seg.value, scopes)?;
                    coerce(&Type::Float, &mut seg.value, &t)?;
                    bits += u64::from(*n);
                }
                SegKind::Bytes(n) => {
                    let t = self.expr(&mut seg.value, scopes)?;
                    expect_type(&Type::Bytes, &t, seg.value.span)?;
                    if let Some(n) = n {
                        self.size(n, scopes, false)?;
                    }
                }
                SegKind::Byte => {
                    if !(0..=255).contains(&lit_int(&seg.value).unwrap_or(-1)) {
                        return Err(CompileError::new("a byte is a number from 0 to 255 (`0x00` to `0xFF`); write `u16(...)` and such for others", sspan));
                    }
                    seg.value.ty = Some(Type::Int);
                    bits += 8;
                }
                SegKind::Text => {
                    let ExprKind::Str(text) = &seg.value.kind else { unreachable!() };
                    bits += 8 * text.len() as u64;
                    seg.value.ty = Some(Type::String);
                }
                SegKind::Raw(b) => {
                    bits += 8 * b.0.len() as u64;
                    seg.value.ty = Some(Type::String);
                }
                SegKind::Rest => {
                    if bits % 8 != 0 {
                        return Err(CompileError::new("`...` adds whole bytes: the segments before it make a number of bits that is no multiple of 8", sspan));
                    }
                    let t = self.expr(&mut seg.value, scopes)?;
                    expect_type(&Type::Bytes, &t, seg.value.span)?;
                }
            }
        }
        if bits % 8 != 0 {
            return Err(CompileError::new(format!("`bytes[...]` holds whole bytes, and these segments make {bits} bits"), span));
        }
        Ok(Type::Bytes)
    }

    /// A struct pattern with every field named, in declaration order (left-out
    /// fields as `_`).
    fn normalize_struct(&self, name: &str, fields: &mut Vec<(Option<String>, Pattern)>, span: Span) -> Result<()> {
        self.check_private(name, span)?;
        let Some(sig) = self.struct_sig(name) else {
            return Err(CompileError::new(format!("unknown struct `{name}`"), span));
        };
        let decl = sig.fields.clone().unwrap();
        let mut slots: Vec<Option<Pattern>> = vec![None; decl.len()];
        for (i, (n, p)) in std::mem::take(fields).into_iter().enumerate() {
            let k = match n {
                Some(n) => decl.iter().position(|f| f.name == n).ok_or_else(|| CompileError::new(no_field(name, &n, &decl), p.span().unwrap_or(span)))?,
                None if i < decl.len() => i,
                None => return Err(CompileError::new(format!("struct `{name}` has {} field(s), but the pattern has more", decl.len()), span)),
            };
            if slots[k].is_some() {
                return Err(CompileError::new(format!("field `{}` appears twice in this pattern", decl[k].name), span));
            }
            slots[k] = Some(p);
        }
        *fields = decl.iter().zip(slots).map(|(f, p)| (Some(f.name.clone()), p.unwrap_or(Pattern::Skip))).collect();
        Ok(())
    }

    /// Binds the names of `pattern` against an `unknown`: what it takes
    /// apart is `unknown`, and a typed pattern names a type that a guard
    /// checks whole.
    fn bind_unknown(&self, pattern: &mut Pattern, scopes: &Scopes) -> Result<Option<Vec<(String, Type)>>> {
        let any = Type::unknown();
        match pattern {
            Pattern::Skip | Pattern::After(_) => Ok(Some(vec![])),
            Pattern::Name(name, _) => Ok(Some(vec![(name.clone(), any)])),
            Pattern::Literal(e) | Pattern::Equal(e) => {
                let lt = self.expr(e, scopes)?;
                if lt == Type::Void {
                    return Err(CompileError::new("a `void` value cannot be matched", e.span));
                }
                Ok(Some(vec![]))
            }
            Pattern::Range(lo, hi, _) => {
                for e in [lo, hi] {
                    let _ = self.expr(e, scopes)?;
                }
                Ok(Some(vec![]))
            }
            Pattern::Prefix(_, _, s) => Err(string_of_unknown(*s)),
            Pattern::Bytes(..) => self.bind_pat(pattern, &Type::Bytes, scopes),
            Pattern::Typed(inner, want, s) => {
                if holds_string(want) {
                    return Err(string_of_unknown(*s));
                }
                if let Some(bad) = unchecked_whole(want) {
                    return Err(CompileError::new(
                        format!(
                            "a typed pattern on an `unknown` names a type that can be checked whole when the program runs, and `{want}` cannot ({bad}): match `int`, `float`, `bool`, `atom`, `bytes`, a struct, `list<unknown>`, `map<unknown, unknown>` or `pid<void>`, or check it with `Unknown.to<{want}>(value)`"
                        ),
                        *s,
                    ));
                }
                let want = want.clone();
                self.bind_pat(inner, &want, scopes)
            }
            Pattern::Tuple(items, _) => {
                let mut out = Vec::new();
                for p in items.iter_mut() {
                    match self.bind_unknown(p, scopes)? {
                        Some(b) => out.extend(b),
                        None => return Ok(None),
                    }
                }
                Ok(Some(out))
            }
            Pattern::List(..) => self.bind_pat(pattern, &Type::list(any), scopes),
            Pattern::Map(..) => self.bind_pat(pattern, &Type::map(any.clone(), any), scopes),
            Pattern::Struct(name, fields, s) => {
                self.normalize_struct(name, fields, *s)?;
                let generic = self.struct_sig(name).is_some_and(|sig| !sig.type_params.is_empty());
                if generic {
                    let short = name.rsplit('.').next().unwrap_or(name).to_string();
                    return Err(CompileError::new(
                        format!("`{short}` is generic, and what its fields hold cannot be checked from an `unknown`: check it with `Unknown.to<{short}<...>>(value)`"),
                        *s,
                    ));
                }
                let t = Type::Struct(name.clone(), Vec::new());
                self.bind_pat(pattern, &t, scopes)
            }
            Pattern::Or(..) | Pattern::As(..) => {
                // Each alternative, or the inner pattern, as on any value.
                match pattern {
                    Pattern::Or(alts, _) => {
                        let mut first = None;
                        for alt in alts.iter_mut() {
                            let b = self.bind_unknown(alt, scopes)?;
                            first = first.or(b);
                        }
                        Ok(first)
                    }
                    Pattern::As(inner, name, _) => {
                        let Some(mut out) = self.bind_unknown(inner, scopes)? else { return Ok(None) };
                        out.push((name.clone(), any));
                        Ok(Some(out))
                    }
                    _ => unreachable!(),
                }
            }
        }
    }

    /// Map literal keys: like `unify`.
    fn map_keys(&self, keys: Vec<&mut Expr>, scopes: &Scopes) -> Result<Type> {
        let mut keys = keys;
        for k in keys.iter_mut() {
            self.key(k, scopes)?;
        }
        let types: Vec<Type> = keys.iter().map(|k| k.ty.clone().expect("typed")).collect();
        join(&mut keys, &types, true)
    }

    /// Types a map key.
    fn key(&self, k: &mut Expr, scopes: &Scopes) -> Result<Type> {
        let t = self.expr(k, scopes)?;
        if t == Type::Void {
            return Err(CompileError::new("a map key cannot be `void`", k.span));
        }
        Ok(t)
    }

    /// `value?`: the `T` of an `(#ok, T)` member (`void` for `#ok`); the other
    /// members are returned from the function, so its return type must take them.
    fn try_expr(&self, inner: &mut Expr, scopes: &Scopes, span: Span) -> Result<Type> {
        if self.infer.is_some() && self.in_lambda {
            return Err(CompileError::new(
                "`?` in a lambda needs the lambda's return type: write it, as in `(s: string): Result<int, string> -> ...`",
                span,
            ));
        }
        if self.spawned && !self.in_defer.get() {
            return Err(CompileError::new(
                "`?` cannot be used in a `spawn` block: nothing would get the error; handle it with `match` (an error raised ends only that process, and is logged)",
                span,
            ));
        }
        if self.in_defer.get() {
            return Err(CompileError::new("`?` cannot be used in `defer`: handle the error with `match`, or ignore it with `defer try ...;`", span));
        }
        if self.in_for.get() > 0 {
            return Err(CompileError::new(
                "`?` cannot be used in the head of a `for` or `while`, or in a comprehension (`[x in xs -> ...]`): handle the error with `match`, or use `?` in the body of a loop",
                span,
            ));
        }
        if !self.try_ok.get() {
            return Err(CompileError::new(
                "`?` cannot be used here (on the right of `&&`, `||` or `??`, in a guard, in a `match` arm's value or in a side of `c ? a : b`): compute it in a `let` first",
                span,
            ));
        }
        let t = self.expr(inner, scopes)?;
        let (ok, errors) = try_split(&t);
        if ok.is_empty() {
            return Err(CompileError::new(
                format!("`?` needs a value with an `(#ok, value)` or `#ok` member, found `{t}`"),
                inner.span,
            ));
        }
        let atom_ok = ok.iter().any(|t| *t == Type::Void);
        if atom_ok && ok.len() > 1 {
            return Err(CompileError::new(format!("`?` cannot take apart `{t}`: it has both `#ok` and `(#ok, value)`; use `match`"), span));
        }
        if let Some(types) = &self.infer {
            types.borrow_mut().extend(errors);
            if atom_ok {
                return Ok(Type::Void);
            }
            return Type::union(ok).map_err(|m| CompileError::new(format!("`?` on `{t}`: {m}"), span));
        }
        if self.ret == Type::Void && !errors.is_empty() {
            return Err(CompileError::new(
                format!("`?` returns `{}` from `{}`, which returns nothing (`void`): handle it with `match`", Type::union(errors.clone()).unwrap_or(Type::Void), self.name),
                span,
            ));
        }
        for err in &errors {
            if self.ret != *err && !list_widens(&self.ret, err) {
                return Err(CompileError::new(
                    format!("`?` returns `{err}` from `{}`, but `{}` returns `{}`", self.name, self.name, self.ret),
                    span,
                ));
            }
        }
        if atom_ok {
            return Ok(Type::Void);
        }
        Type::union(ok).map_err(|m| CompileError::new(format!("`?` on `{t}`: {m}"), span))
    }

    /// Binds the names of `pattern` against a value of type `t` and returns
    /// them, or `None` if the pattern can match no value of `t`. Typed names
    /// and literals narrow a union to the members they match.
    fn bind_pat(&self, pattern: &mut Pattern, t: &Type, scopes: &Scopes) -> Result<Option<Vec<(String, Type)>>> {
        if t.is_unknown() {
            return self.bind_unknown(pattern, scopes);
        }
        // `(==key, value)` on an `E`, `key` a `K` of `<K: atom>`: `value` is
        // an `E[K]`.
        if let (Type::Var(e), Pattern::Tuple(items, _)) = (t, &mut *pattern) {
            if let [Pattern::Equal(k), value] = &mut items[..] {
                if let Type::Var(k) = self.expr(k, scopes)? {
                    if bound_of(&k).is_some_and(|b| b.atom) {
                        return self.bind_pat(value, &Type::Var(format!("{e}[{k}]")), scopes);
                    }
                }
            }
        }
        match pattern {
            Pattern::Skip | Pattern::After(_) => Ok(Some(vec![])),
            Pattern::Or(alts, s) => {
                let names = |p: &Pattern| {
                    let mut n: Vec<String> = p.names().into_iter().map(|(n, _)| n.to_string()).collect();
                    n.sort();
                    n.dedup();
                    n
                };
                let first = names(&alts[0]);
                for alt in alts.iter().skip(1) {
                    let these = names(alt);
                    if these != first {
                        let missing = first.iter().find(|n| !these.contains(n)).map(|n| (n, "this alternative"))
                            .or_else(|| these.iter().find(|n| !first.contains(n)).map(|n| (n, "the first alternative")));
                        let (name, place) = missing.unwrap();
                        return Err(CompileError::new(
                            format!("every alternative of `|` must bind the same names, but `{name}` is not bound in {place}"),
                            alt.span().unwrap_or(*s),
                        ));
                    }
                }
                // A name has the union of its types in the alternatives that
                // can match.
                let order: Vec<String> = alts[0].names().into_iter().map(|(n, _)| n.to_string()).collect();
                let mut matched: Vec<Vec<(String, Type)>> = Vec::new();
                for alt in alts.iter_mut() {
                    if let Some(b) = self.bind_pat(alt, t, scopes)? {
                        matched.push(b);
                    }
                }
                if matched.is_empty() {
                    return Ok(None);
                }
                let mut out = Vec::new();
                for name in order {
                    let types: Vec<Type> =
                        matched.iter().filter_map(|b| b.iter().find(|(n, _)| *n == name).map(|(_, t)| t.clone())).collect();
                    let u = Type::union(types).map_err(|m| {
                        CompileError::new(format!("`{name}` would have a type that is not allowed: {m}"), *s)
                    })?;
                    out.push((name, u));
                }
                Ok(Some(out))
            }
            Pattern::As(inner, name, s) => {
                // The name has the members of `t` the inner pattern can match.
                let mut matched = Vec::new();
                for m in &t.members() {
                    if self.bind_pat(&mut (**inner).clone(), m, scopes)?.is_some() {
                        matched.push(m.clone());
                    }
                }
                let Some(mut out) = self.bind_pat(inner, t, scopes)? else { return Ok(None) };
                if matched.is_empty() {
                    return Ok(None);
                }
                let narrowed = Type::union(matched).map_err(|m| CompileError::new(m, *s))?;
                out.extend(self.bind_pat(&mut Pattern::Name(name.clone(), *s), &narrowed, scopes)?.unwrap_or_default());
                Ok(Some(out))
            }
            Pattern::Name(name, s) => {
                if has_unknown(t) {
                    return Err(CompileError::new(format!("cannot infer the type of `{name}` (an empty list or map)"), *s));
                }
                Ok(Some(vec![(name.clone(), t.clone())]))
            }
            Pattern::Literal(e) => {
                let lt = self.expr(e, scopes)?;
                let members = t.members();
                let integer = |m: &Type| matches!(m, Type::Int | Type::Int64);
                let fits = match &lt {
                    Type::Int if members.iter().any(integer) => {
                        if !members.contains(&Type::Int) {
                            literal_to_int64(e)?;
                        }
                        true
                    }
                    Type::Int if members.contains(&Type::Float) => {
                        to_float(e);
                        true
                    }
                    Type::AtomLit(a) => members.iter().any(|m| match m {
                        Type::Atom => true,
                        Type::AtomLit(b) => a == b,
                        _ => false,
                    }),
                    lt => members.iter().any(|m| m == lt),
                };
                Ok(fits.then(Vec::new))
            }
            Pattern::Equal(e) => {
                let vt = self.expr(e, scopes)?;
                self.native_equality(&vt, e.span)?;
                let fits = t.members().iter().any(|m| comparable(m, &vt));
                if !fits && t.members().len() == 1 && IN_MEMBER.get() == 0 {
                    return Err(CompileError::new(format!("`{}` is a `{vt}`: it can never equal a value of type `{t}`", var_name(e)), e.span));
                }
                Ok(fits.then(Vec::new))
            }
            Pattern::Range(lo, hi, s) => {
                let value = |e: &Expr| -> Option<f64> {
                    match &e.kind {
                        ExprKind::Int(n) | ExprKind::Float(n) => n.parse().ok(),
                        ExprKind::Unary(UnOp::Neg, inner) => match &inner.kind {
                            ExprKind::Int(n) | ExprKind::Float(n) => n.parse::<f64>().ok().map(|v| -v),
                            _ => None,
                        },
                        _ => None,
                    }
                };
                let (a, b) = (value(lo).unwrap_or(0.0), value(hi).unwrap_or(0.0));
                if a > b {
                    return Err(CompileError::new("this range is empty: the first number must not be larger than the second", *s));
                }
                for e in [lo, hi] {
                    let _ = self.expr(e, scopes)?;
                }
                let numeric_members = t.members().iter().any(numeric);
                Ok(numeric_members.then(Vec::new))
            }
            Pattern::Prefix(_, rest, _) => {
                if !t.members().contains(&Type::String) {
                    return Ok(None);
                }
                self.bind_pat(rest, &Type::String, scopes)
            }
            Pattern::Bytes(segs, s) => {
                if self.pure {
                    return Err(CompileError::new("cannot take `bytes[...]` apart in a pure function yet", *s));
                }
                if !t.members().contains(&Type::Bytes) {
                    return Ok(None);
                }
                let mut out = Vec::new();
                self.bind_bytes(segs, *s, scopes, &mut out)?;
                Ok(Some(out))
            }
            Pattern::Typed(inner, want, s) => {
                let mut matched: Vec<Type> = t.members().into_iter().filter(|m| !Type::disjoint(m, want)).collect();
                // `e: Euro` on a `Money`: picks the values of that struct.
                for m in matched.iter_mut() {
                    if matches!(m, Type::Interface(..)) && (matches!(want, Type::Server(_)) || want.is_kind("pid")) {
                        return Err(CompileError::new(format!("a `match` cannot tell servers apart: a `{m}` that is a server has no struct to look at"), *s));
                    }
                    if let (Type::Interface(i, iargs), Type::Struct(n, wargs)) = (&*m, &*want) {
                        match implemented(n, wargs, i) {
                            Some(zs) if zs == *iargs => *m = want.clone(),
                            _ => {
                                let short = i.rsplit('.').next().unwrap_or(i);
                                return Err(CompileError::new(format!("`{want}` does not implement `{short}`, so no `{m}` is one"), *s));
                            }
                        }
                    }
                }
                if matched.is_empty() {
                    return Ok(None);
                }
                for m in &matched {
                    if m != want && !list_widens(want, m) {
                        return Err(CompileError::new(
                            format!("`{want}` cannot be checked against `{m}` at run time: a typed pattern picks whole members of the value's type"),
                            *s,
                        ));
                    }
                }
                let narrowed = Type::union(matched).map_err(|m| CompileError::new(m, *s))?;
                self.bind_pat(inner, &narrowed, scopes)
            }
            Pattern::Struct(..) | Pattern::Tuple(..) | Pattern::List(..) | Pattern::Map(..) => {
                if let Pattern::Struct(name, fields, s) = pattern {
                    self.normalize_struct(name, fields, *s)?;
                }
                let mut per_member: Vec<Vec<(String, Type)>> = Vec::new();
                let members = t.members();
                let several = members.len() > 1;
                for m in &members {
                    if several {
                        IN_MEMBER.set(IN_MEMBER.get() + 1);
                    }
                    let b = self.bind_member(pattern, m, scopes);
                    if several {
                        IN_MEMBER.set(IN_MEMBER.get() - 1);
                    }
                    if let Some(b) = b? {
                        per_member.push(b);
                    }
                }
                if per_member.is_empty() {
                    return Ok(None);
                }
                // A name bound in several members has the union of their types.
                let mut out: Vec<(String, Type)> = Vec::new();
                for (i, (name, _)) in per_member[0].iter().enumerate() {
                    let types: Vec<Type> = per_member.iter().map(|b| b[i].1.clone()).collect();
                    let u = Type::union(types).map_err(|m| {
                        let span = pattern.span().unwrap_or(Span::new(0, 0));
                        CompileError::new(format!("`{name}` would have a type that is not allowed: {m}; match more of the value"), span)
                    })?;
                    out.push((name.clone(), u));
                }
                Ok(Some(out))
            }
        }
    }

    /// `bind_pat` for a tuple, list or map pattern against one (non-union) type.
    fn bind_member(&self, pattern: &mut Pattern, m: &Type, scopes: &Scopes) -> Result<Option<Vec<(String, Type)>>> {
        let mut out = Vec::new();
        let sub = |p: &mut Pattern, t: &Type, out: &mut Vec<(String, Type)>| -> Result<bool> {
            Ok(match self.bind_pat(p, t, scopes)? {
                Some(b) => {
                    out.extend(b);
                    true
                }
                None => false,
            })
        };
        match (pattern, m) {
            (Pattern::Tuple(items, _), Type::Tuple(types)) if items.len() == types.len() => {
                for (p, t) in items.iter_mut().zip(types) {
                    if !sub(p, t, &mut out)? {
                        return Ok(None);
                    }
                }
            }
            (Pattern::Struct(name, fields, _), Type::Struct(n, args)) if name == n => {
                for ((_, p), ft) in fields.iter_mut().zip(struct_fields(n, args)) {
                    if !sub(p, &ft, &mut out)? {
                        return Ok(None);
                    }
                }
            }
            // `Euro(cents)` on a `Money`: the struct's type arguments come
            // from the interface's.
            (Pattern::Struct(name, fields, s), Type::Interface(i, iargs)) => {
                let params = SEEN.with(|m| m.borrow().get(name.as_str()).map(|(ps, _)| ps.clone())).unwrap_or_default();
                let own: Vec<Type> = params.iter().map(|p| Type::Var(p.clone())).collect();
                let short = i.rsplit('.').next().unwrap_or(i);
                let Some(zs) = implemented(name, &own, i) else {
                    return Err(CompileError::new(format!("`{}` does not implement `{short}`, so no `{m}` is one", name.rsplit('.').next().unwrap_or(name)), *s));
                };
                let mut found: Found = HashMap::new();
                for (z, a) in zs.iter().zip(iargs) {
                    collect_vars(z, a, &params, &mut found);
                }
                let args: Vec<Type> = params.iter().map(|p| found.get(p).and_then(infer_given).unwrap_or(Type::Void)).collect();
                if args.contains(&Type::Void) {
                    return Err(CompileError::new(format!("cannot tell the type arguments of `{name}` from `{m}`: use a typed pattern"), *s));
                }
                for ((_, p), ft) in fields.iter_mut().zip(struct_fields(name, &args)) {
                    if !sub(p, &ft, &mut out)? {
                        return Ok(None);
                    }
                }
            }
            (Pattern::List(items, rest, _), Type::List(elem)) => {
                for p in items.iter_mut() {
                    if !sub(p, elem, &mut out)? {
                        return Ok(None);
                    }
                }
                if let Some(r) = rest {
                    if !sub(r, m, &mut out)? {
                        return Ok(None);
                    }
                }
            }
            (Pattern::Map(entries, rest, _), Type::Map(kt, vt)) => {
                if has_unknown(m) {
                    return Err(CompileError::new("an empty map literal has no keys to take apart", Span::new(0, 0)));
                }
                for (k, p) in entries.iter_mut() {
                    let found = self.key(k, scopes)?;
                    coerce(kt, k, &found)?;
                    if !sub(p, vt, &mut out)? {
                        return Ok(None);
                    }
                }
                if let Some(r) = rest {
                    if !sub(r, m, &mut out)? {
                        return Ok(None);
                    }
                }
            }
            _ => return Ok(None),
        }
        Ok(Some(out))
    }

    /// Checks a `match`. Returns its type and whether every arm leaves the
    /// function (only for a statement).
    /// A `while`'s condition (or `while let` pattern) and body.
    fn while_inner(&self, binding: Binding, pattern: Option<&mut Pattern>, cond: &mut Expr, body: &mut Vec<Stmt>, scopes: &Scopes, span: Span) -> Result<()> {
        let mut inner = scopes.clone();
        match pattern {
            None => {
                let test = compares_atom(cond).then(|| cond.clone());
                let t = self.no_try(|| self.expr(cond, &inner))?;
                expect_type(&Type::Bool, &t, cond.span)?;
                if let Some(test) = test {
                    self.assume(&test, true, &mut inner);
                }
            }
            Some(p) => {
                if p.has_or() {
                    return Err(CompileError::new("`|` alternatives cannot be used in `while (const ...)`: write two loops, or a `match` in the body", p.span().unwrap_or(span)));
                }
                let (_, vt) = self.no_try(|| self.subject(cond, &inner))?;
                let mut seen: Vec<&str> = Vec::new();
                for (name, s) in p.names() {
                    if seen.contains(&name) {
                        return Err(CompileError::new(format!("`{name}` appears twice in this pattern"), s));
                    }
                    seen.push(name);
                }
                let Some(bound) = self.bind_pat(p, &vt, &inner)? else {
                    return Err(never_matches(p, &vt, p.span().unwrap_or(span)));
                };
                for (name, t) in &bound {
                    if let Some((_, at)) = p.names().into_iter().find(|(n, _)| n == name) {
                        record(name, at, t);
                    }
                }
                let names: Vec<String> = bound.iter().map(|(n, _)| n.clone()).collect();
                inner.push(bound.into_iter().collect());
                declare_kinds(&mut inner, binding, &names, p.span().unwrap_or(span));
            }
        }
        self.block(body, &mut inner)?;
        Ok(())
    }

    /// `break` or `continue`: needs a loop around (with that label).
    fn leave_loop(&self, word: &str, label: Option<&str>, span: Span) -> Result<bool> {
        let loops = self.loops.borrow();
        if loops.is_empty() {
            let msg = if self.in_defer.get() {
                format!("`{word}` cannot leave a `defer` for a loop around it")
            } else if self.spawned {
                format!("`{word}` cannot leave a `spawn` block for a loop around it: the block runs in another process")
            } else if self.in_lambda {
                format!("`{word}` cannot leave a loop from inside a lambda")
            } else {
                format!("`{word}` is only for a `for` statement, and there is none around it")
            };
            return Err(CompileError::new(msg, span));
        }
        if let Some(l) = label {
            if !loops.iter().any(|x| x.as_deref() == Some(l)) {
                return Err(CompileError::new(format!("no loop around this `{word}` is labelled `{l}`"), span));
            }
        }
        Ok(true)
    }

    /// After a function's body: a lambda that reads an outer variable which
    /// is assigned must say `n as const`.
    fn lambda_reads_ok(&self) -> Result<()> {
        let reads = LAMBDA_READS.with(|r| std::mem::take(&mut *r.borrow_mut()));
        let assigned = ASSIGNED.with(|a| std::mem::take(&mut *a.borrow_mut()));
        let counters = COUNTERS.with(|c| std::mem::take(&mut *c.borrow_mut()));
        let mut bad: Vec<&(u32, String, Span, u8)> = reads.iter().filter(|(id, _, _, _)| assigned.contains(id) && !counters.contains(id)).collect();
        bad.sort_by_key(|(_, _, s, _)| (s.line, s.col));
        if let Some((_, name, span, 2)) = bad.first() {
            return Err(CompileError::new(
                format!("`{name}` is assigned, so this `spawn` block must say which value it reads: `{name} as const` takes the value `{name}` has at the `spawn`"),
                *span,
            ));
        }
        if let Some((_, name, span, 1)) = bad.first() {
            return Err(CompileError::new(
                format!("`{name}` is assigned, so this `defer` must say which value it uses: `{name} as const` takes the value `{name}` has at the `defer`"),
                *span,
            ));
        }
        if let Some((_, name, span, _)) = bad.first() {
            return Err(CompileError::new(
                format!("`{name}` is assigned, so this lambda must say which value it reads: `{name} as const` takes the value `{name}` has when the lambda is made"),
                *span,
            ));
        }
        Ok(())
    }

    /// `[for ... -> value]` (a list), `{for ... -> [k]: v}` (a map), or a
    /// `for` statement (`void`). The body runs in this function: not a lambda.
    fn for_expr(&self, f: &mut For, scopes: &Scopes, span: Span) -> Result<Type> {
        if self.pure && matches!(f.body, ForBody::Map(..)) {
            return Err(CompileError::new("cannot use `{x in xs -> [key]: value}` in a pure function yet (maps)", span));
        }
        if let ForBody::Each(_) = f.body {
            if let Some(l) = &f.label {
                if self.loops.borrow().iter().any(|x| x.as_deref() == Some(l.as_str())) {
                    return Err(CompileError::new(format!("a loop around this one is already labelled `{l}`: choose another name"), span));
                }
            }
        } else if f.label.is_some() {
            return Err(CompileError::new("only a `for` statement takes a label", span));
        }
        self.for_inner(f, scopes)
    }

    /// Runs `check` with `?` refused (a `for` head, `[for ...]`).
    fn no_try<T>(&self, check: impl FnOnce() -> Result<T>) -> Result<T> {
        self.in_for.set(self.in_for.get() + 1);
        let r = check();
        self.in_for.set(self.in_for.get() - 1);
        r
    }

    fn for_inner(&self, f: &mut For, scopes: &Scopes) -> Result<Type> {
        let mut inner = scopes.clone();
        self.no_try(|| self.for_head(f, &mut inner))?;
        Ok(match &mut f.body {
            ForBody::List(e) => {
                let t = self.no_try(|| self.expr(e, &inner))?;
                if t == Type::Void {
                    return Err(CompileError::new("a list cannot hold `void`: this value is not a value", e.span));
                }
                Type::list(t)
            }
            ForBody::Map(k, v) => {
                let kt = self.no_try(|| self.expr(k, &inner))?;
                let vt = self.no_try(|| self.expr(v, &inner))?;
                if kt == Type::Void || vt == Type::Void {
                    return Err(CompileError::new("a map cannot hold `void`", k.span));
                }
                Type::map(kt, vt)
            }
            ForBody::Each(body) => {
                self.loops.borrow_mut().push(f.label.clone());
                let r = self.block(body, &mut inner);
                self.loops.borrow_mut().pop();
                r?;
                Type::Void
            }
        })
    }

    fn for_head(&self, f: &mut For, inner: &mut Scopes) -> Result<()> {
        let mut names: Vec<String> = Vec::new();
        for src in f.sources.iter_mut() {
            let et = match &mut src.to {
                Some(to) => {
                    for e in [&mut src.from, to] {
                        let t = self.expr(e, inner)?;
                        coerce(&Type::Int, e, &t).map_err(|_| CompileError::new(format!("a range goes over numbers (`int`), found `{t}`"), e.span))?;
                    }
                    Type::Int
                }
                None => match self.expr(&mut src.from, inner)? {
                    Type::List(e) => *e,
                    Type::Native(n, mut args) if n == "stream" => args.remove(0),
                    Type::Map(k, v) => {
                        // Its `(key, value)` elements.
                        let at = src.from.span;
                        let m = std::mem::replace(&mut src.from, Expr::new(ExprKind::Bool(false), at));
                        let t = Type::list(Type::Tuple(vec![(*k).clone(), (*v).clone()]));
                        src.from = Expr::new(ExprKind::ExternCall(ExternCall { module: "maps".into(), function: "to_list".into(), args: vec![m], check: false, rust: None, quiet: None }), at);
                        src.from.ty = Some(t);
                        Type::Tuple(vec![*k, *v])
                    }
                    t => {
                        let Some((item, module)) = iterable_of(&t) else {
                            // A struct that implements an `Iterable` of the program's own.
                            let other = match &t {
                                Type::Struct(s, _) => SEEN.with(|m| {
                                    m.borrow().implements(s).and_then(|(_, ifaces)| {
                                        ifaces.iter().find_map(|i| match i {
                                            Type::Interface(n, _) if n.rsplit('.').next() == Some(crate::builtin::short(ITERABLE)) => Some(format!(": it implements `{n}`, not the lib's `Iterable`")),
                                            _ => None,
                                        })
                                    })
                                }),
                                _ => None,
                            };
                            return Err(CompileError::new(
                                format!(
                                    "a `for` goes over a list, a map, a stream, a range of numbers (`1..10`) or an `Iterable` (a struct that implements it), not `{t}`{}",
                                    other.unwrap_or_default()
                                ),
                                src.from.span,
                            ));
                        };
                        if self.pure {
                            // Rust has to know the function: the struct's own `iterate`.
                            let at = src.from.span;
                            let Type::Struct(s, _) = &t else {
                                return Err(CompileError::new(format!("cannot go over a `{t}` in a pure function yet: its `iterate` is found when the program runs"), at));
                            };
                            let value = std::mem::replace(&mut src.from, Expr::new(ExprKind::Bool(false), at));
                            let call = if *s == self.module { ExprKind::Call("iterate".into(), vec![value]) } else { ExprKind::RemoteCall(s.clone(), "iterate".into(), vec![value]) };
                            src.from = Expr::new(call, at);
                            self.expr(&mut src.from, inner)?;
                            item
                        } else {
                        // The stream its `iterate` gives, once.
                        let at = src.from.span;
                        let value = std::mem::replace(&mut src.from, Expr::new(ExprKind::Bool(false), at));
                        src.from = Expr::new(ExprKind::ExternCall(ExternCall { module, function: "iterate".into(), args: vec![value], check: false, rust: None, quiet: None }), at);
                        src.from.ty = Some(Type::Native("stream".into(), vec![item.clone()]));
                        item
                        }
                    }
                },
            };
            fn has_or(p: &Pattern) -> bool {
                matches!(p, Pattern::Or(..)) || p.children().into_iter().any(has_or)
            }
            if has_or(&src.pattern) {
                return Err(CompileError::new("a `for` pattern cannot use `|` yet: filter with `if` instead", src.span));
            }
            let mut seen: Vec<&str> = Vec::new();
            for (name, s) in src.pattern.names() {
                if seen.contains(&name) {
                    return Err(CompileError::new(format!("`{name}` appears twice in this pattern"), s));
                }
                seen.push(name);
            }
            let bound = self.bind_pat(&mut src.pattern, &et, inner)?.ok_or_else(|| never_matches(&src.pattern, &et, src.span))?;
            for (name, s) in src.pattern.names() {
                if let Some((_, t)) = bound.iter().find(|(n, _)| n == name) {
                    record(name, s, t);
                }
            }
            names.extend(bound.iter().map(|(n, _)| n.clone()));
            inner.push(bound.into_iter().collect());
            if f.binding != Binding::Let {
                declare_kinds(inner, f.binding, &bound_names(&names, inner), src.span);
            }
        }
        // One `let` covers all the sources.
        if f.binding == Binding::Let {
            let at = f.sources.first().map(|s| s.span).unwrap_or(Span::new(0, 0));
            declare_kinds_across(inner, &names, at);
        }
        if let Some(g) = &mut f.filter {
            let test = compares_atom(g).then(|| g.clone());
            let gt = self.expr(g, inner)?;
            expect_type(&Type::Bool, &gt, g.span)?;
            if let Some(test) = test {
                self.assume(&test, true, inner);
            }
        }
        Ok(())
    }

    /// `c ? a : b`: `c` is a `bool`; the value is the expected type, or the
    /// type both sides fit in (as for `match` arms). `?` only in `c`; a side
    /// may be `raise "..."`.
    fn cond_expr(&self, e: &mut Expr, expected: Option<&Type>, scopes: &Scopes) -> Result<Type> {
        let span = e.span;
        let ExprKind::Cond(c, a, b) = &mut e.kind else { unreachable!() };
        let test = compares_atom(c).then(|| c.clone());
        let ct = self.expr(c, scopes)?;
        if ct != Type::Bool {
            return Err(CompileError::new(format!("the condition of `c ? a : b` must be a `bool`, found `{ct}`"), c.span));
        }
        let mut types: Vec<(usize, Type)> = Vec::new();
        // `c ? #big :small`, written as atoms were, reads `small` as a variable.
        let atom_then = matches!(a.kind, ExprKind::Atom(_));
        for (i, side) in [&mut **a, &mut **b].into_iter().enumerate() {
            let narrowed = test.as_ref().map(|test| {
                let mut s = scopes.clone();
                self.assume(test, i == 0, &mut s);
                s
            });
            let scopes = narrowed.as_ref().unwrap_or(scopes);
            if matches!(side.kind, ExprKind::Raise(_)) {
                self.raise(side, scopes)?;
                continue;
            }
            let before = self.try_ok.replace(false);
            let t = self.expr_expecting(side, expected, scopes);
            self.try_ok.set(before);
            let t = t.map_err(|mut err| {
                if let (true, 1, ExprKind::Var(name)) = (atom_then, i, &side.kind) {
                    if err.message.starts_with("unknown variable") {
                        err.message = format!("unknown variable `{name}` (for the atom, write `#{name}`)");
                    }
                }
                err
            })?;
            if t == Type::Void {
                return Err(CompileError::new(
                    "this side of `c ? a : b` gives no value (`void`): for statements, write `if (c) { ... } else { ... }`",
                    side.span,
                ));
            }
            types.push((i, t));
        }
        let ty = match expected {
            Some(want) => {
                for (i, t) in &types {
                    let side = if *i == 0 { &mut **a } else { &mut **b };
                    coerce(want, side, t)?;
                }
                want.clone()
            }
            None if types.is_empty() => Type::Void,
            None => {
                let only: Vec<Type> = types.iter().map(|(_, t)| t.clone()).collect();
                let mut sides: Vec<&mut Expr> = Vec::new();
                let (a_typed, b_typed) = (types.iter().any(|(i, _)| *i == 0), types.iter().any(|(i, _)| *i == 1));
                if a_typed {
                    sides.push(&mut **a);
                }
                if b_typed {
                    sides.push(&mut **b);
                }
                join(&mut sides, &only, false).map_err(|_| {
                    let list: Vec<String> = only.iter().map(|t| format!("`{t}`")).collect();
                    CompileError::new(
                        format!("the two sides of this `c ? a : b` give values of types that cannot be told apart at run time: {}", list.join(", ")),
                        span,
                    )
                })?
            }
        };
        e.ty = Some(ty.clone());
        Ok(ty)
    }

    /// `a ?? b`: a `match` on `a`. With an `Ok(T)` member its value is the
    /// `T`, and all else is no value; without one, `#none` is. When `b` may
    /// be an `Ok(..)` itself, `a` stays as it is: the first one found.
    fn default_expr(&self, e: &mut Expr, expected: Option<&Type>, scopes: &Scopes) -> Result<Type> {
        let span = e.span;
        let ExprKind::Default(mut a, mut b) = std::mem::replace(&mut e.kind, ExprKind::Bool(false)) else { unreachable!() };
        // `m["tea"] ?? 0`: a missing key raises.
        let read = match &a.kind {
            ExprKind::Index(m, k) => Some((m.clone(), k.written())),
            ExprKind::Field(m, k) => Some((m.clone(), Some(format!("#{k}")))),
            _ => None,
        };
        let mut t = self.expr(&mut a, scopes).map_err(|err| match &read {
            Some((m, key)) if err.message.starts_with(UNKNOWN_KEY) => {
                let (map, key) = (m.written().unwrap_or_else(|| "m".into()), key.clone().unwrap_or_else(|| "key".into()));
                let or = b.written().unwrap_or_else(|| "...".into());
                CompileError::new(format!("a missing key raises `badkey`, also on the left of `??`: write `Map.get({map}, {key}) ?? {or}`"), a.span)
            }
            _ => err,
        })?;
        let is_ok = |m: &Type| matches!(m, Type::Tuple(ts) if ts.len() == 2 && ts[0] == Type::AtomLit("ok".into()));
        let none = Type::AtomLit("none".into());
        // A variable known to have a value here, or none: `??` goes by the
        // type it is declared with.
        if let Some((place, _)) = scopes.fact(&a) {
            let ms = t.members();
            let ok = ms.iter().filter(|m| is_ok(m)).count();
            let there = if ok > 0 { ok } else { ms.iter().filter(|m| **m != none).count() };
            if there == 0 || there == ms.len() {
                t = self.expr(&mut a, &scopes.without(&[place]))?;
            }
        }
        let members: Vec<Type> = t.members();
        let wraps = members.iter().any(is_ok);
        let gone = |m: &Type| if wraps { !is_ok(m) } else { *m == none };
        let there: Vec<Type> = members.iter().filter(|m| !gone(m)).cloned().collect();
        if there.len() == members.len() {
            let mut hint = String::new();
            if let Some((m, key)) = read {
                if matches!(self.expr(&mut m.clone(), scopes), Ok(Type::Map(..))) {
                    let (map, key) = (m.written().unwrap_or_else(|| "m".into()), key.unwrap_or_else(|| "key".into()));
                    let or = b.written().unwrap_or_else(|| "...".into());
                    hint = format!(". A missing key raises `badkey`; write `Map.get({map}, {key}) ?? {or}`");
                }
            }
            let message = if wraps { format!("`{t}` always has a value") } else { format!("`{t}` has no `#none` or `Ok(...)` member, so it always is a value") };
            return Err(CompileError::new(format!("the right side of this `??` can never run: {message}{hint}"), a.span));
        }
        if there.is_empty() {
            return Err(CompileError::new(format!("the left side of this `??` never has a value: it is `{t}`"), a.span));
        }
        let union = |ts: Vec<Type>| Type::union(ts).map_err(|m| CompileError::new(format!("`??` on `{t}`: {m}"), span));
        let values = |ms: &[Type]| ms.iter().map(|m| match m { Type::Tuple(ts) if wraps => ts[1].clone(), m => m.clone() }).collect::<Vec<_>>();
        let value = union(values(&there))?;
        let other = if b.raises() {
            self.raise(&mut b, scopes)?;
            None
        } else {
            let before = self.try_ok.replace(false);
            // A literal or a function takes its type from the left side, if
            // it can.
            let literal = matches!(b.kind, ExprKind::List(_) | ExprKind::ListCons(..) | ExprKind::ListConcat(..) | ExprKind::Map(_) | ExprKind::Tuple(_) | ExprKind::Lambda(_))
                || self.takes_expected(&b, scopes);
            let hinted = if expected.is_none() && literal {
                let mut probe = b.clone();
                let r = self.expr_expecting(&mut probe, Some(&value), scopes);
                r.ok().map(|t| {
                    b = probe;
                    t
                })
            } else {
                None
            };
            let r = match hinted {
                Some(t) => Ok(t),
                None => self.expr_expecting(&mut b, expected, scopes),
            };
            self.try_ok.set(before);
            let r = r?;
            if r == Type::Void {
                return Err(CompileError::new("the right side of this `??` gives no value (`void`)", b.span));
            }
            Some(r)
        };
        let keep = wraps && other.as_ref().is_some_and(|t| t.unfold().members().iter().any(is_ok));
        // The value of `a`, under a name no program can write.
        let name = crate::ast::DEFAULT_VALUE.to_string();
        let bound = if keep { union(there)? } else { value };
        let whole = Pattern::Name(name.clone(), span);
        let ok = |p: Pattern| Pattern::Tuple(vec![Pattern::Literal(Expr::new(ExprKind::Atom("ok".into()), span)), p], span);
        let (mut first, mut rest) = match (wraps, keep) {
            (true, true) => (Pattern::As(Box::new(ok(Pattern::Skip)), name.clone(), span), Pattern::Skip),
            (true, false) => (ok(whole), Pattern::Skip),
            (false, _) => (Pattern::Typed(Box::new(whole), bound.clone(), span), Pattern::Literal(Expr::new(ExprKind::Atom("none".into()), b.span))),
        };
        for p in [&mut first, &mut rest] {
            self.bind_pat(p, &t, scopes)?;
        }
        let mut found = Expr::new(ExprKind::Var(name), span);
        found.ty = Some(bound.clone());
        let ty = match (expected, &other) {
            (Some(want), _) => {
                coerce(want, &mut found, &bound)?;
                if let Some(t) = &other {
                    coerce(want, &mut b, t)?;
                }
                want.clone()
            }
            (None, None) => bound,
            (None, Some(other)) => join(&mut [&mut found, &mut *b], &[bound.clone(), other.clone()], false).map_err(|_| {
                CompileError::new(format!("the two sides of this `??` give values of types that cannot be told apart at run time: `{bound}`, `{other}`"), span)
            })?,
        };
        let arm = |pattern, body, span| MatchArm { pattern, assignable: false, guard: None, body: ArmBody::Expr(body), span };
        let other_span = b.span;
        let mut arms = vec![arm(first, found, span), arm(rest, *b, other_span)];
        if !wraps {
            arms.reverse();
        }
        e.kind = ExprKind::Match(a, arms);
        e.ty = Some(ty.clone());
        Ok(ty)
    }

    fn match_expr(&self, e: &mut Expr, scopes: &mut Scopes, mode: Mode) -> Result<(Type, bool)> {
        let span = e.span;
        let ExprKind::Match(value, arms) = &mut e.kind else { unreachable!() };
        let kw = if matches!(value.kind, ExprKind::Receive(_)) { "receive" } else { "match" };
        // Patterns go by the declared type, missing arms by what is left.
        let place = scopes.place(value);
        let (now, vt) = self.subject(value, scopes)?;
        let mut left = MembersLeft::new(&now, &vt, place.is_some() || arms.iter().any(|a| matches!(a.pattern, Pattern::Name(..))));
        let start = scopes.facts.clone();
        // What holds at the end of the arms so far that go on.
        let mut end: Option<Facts> = None;
        let mut arm_types: Vec<(usize, Type)> = Vec::new();
        let mut all_return = true;
        for (i, arm) in arms.iter_mut().enumerate() {
            let mut seen: Vec<&str> = Vec::new();
            for (name, s) in arm.pattern.names() {
                if seen.contains(&name) {
                    return Err(CompileError::new(format!("`{name}` appears twice in this pattern"), s));
                }
                seen.push(name);
            }
            scopes.facts = start.clone();
            let takes = left.arm(self, arm, scopes);
            scopes.facts.never |= takes == Some(Type::Void);
            let takes = takes.filter(|t| *t != Type::Void);
            // A plain name after `#none -> ...` is never `#none`.
            let rest = takes.as_ref().filter(|_| matches!(arm.pattern, Pattern::Name(..)));
            let bound = self.bind_pat(&mut arm.pattern, rest.unwrap_or(&vt), scopes)?.ok_or_else(|| never_matches(&arm.pattern, &vt, arm.span))?;
            if let (Some(rest), true) = (rest, self.pure) {
                // Native code converts the value.
                let name = std::mem::replace(&mut arm.pattern, Pattern::Skip);
                arm.pattern = Pattern::Typed(Box::new(name), rest.clone(), arm.span);
            }
            if let Some(place) = &place {
                if let Some(t) = takes {
                    scopes.learn(place.clone(), t, &vt);
                }
                scopes.learn_pattern(place, &arm.pattern);
            }
            for (name, s) in arm.pattern.names() {
                if let Some((_, t)) = bound.iter().find(|(n, _)| n == name) {
                    record(name, s, t);
                }
            }
            let names: Vec<String> = bound.iter().map(|(n, _)| n.clone()).collect();
            scopes.push(bound.into_iter().collect());
            if arm.assignable {
                declare_kinds(scopes, Binding::Let, &names, arm.span);
                // A clause's names are like parameters: assignable, without
                // a hint to use `const`.
                if self.clauses.is_some_and(|(s, _)| s == span) && !names.is_empty() {
                    LETS.with(|l| l.borrow_mut().pop());
                }
            }
            let mut goes_on = true;
            let always = arm.takes_argument().is_some();
            let result = (|| -> Result<()> {
                if let Some(g) = &mut arm.guard {
                    let test = compares_atom(g).then(|| g.clone());
                    let before = self.try_ok.replace(false);
                    let gt = self.expr(g, scopes);
                    self.try_ok.set(before);
                    expect_type(&Type::Bool, &gt?, g.span)?;
                    self.guard_calls(g);
                    guard_safe(g)?;
                    if let Some(test) = test {
                        self.assume(&test, true, scopes);
                    }
                }
                match &mut arm.body {
                    // `_ -> raise "text"` fits any type.
                    ArmBody::Expr(body) if matches!(body.kind, ExprKind::Raise(_)) => {
                        self.raise(body, scopes)?;
                        goes_on = false;
                    }
                    ArmBody::Expr(body) => {
                        let before = self.try_ok.replace(always && self.try_ok.get());
                        let t = self.expr(body, scopes);
                        self.try_ok.set(before);
                        arm_types.push((i, t?));
                        all_return = false;
                    }
                    ArmBody::Block(body) => {
                        if matches!(mode, Mode::Nested) {
                            return Err(CompileError::new(
                                "a block arm `-> { ... }` is only allowed when the `match` is a statement or the whole value of `let` or `return`",
                                arm.span,
                            ));
                        }
                        let returns = self.block(body, scopes)?;
                        if !returns && matches!(mode, Mode::Value(_)) {
                            return Err(CompileError::new(
                                "this arm gives no value: when a `match` is used as a value, a block arm must leave the function with `return` (or write the value after `->`)",
                                arm.span,
                            ));
                        }
                        all_return &= returns;
                        goes_on = !returns;
                    }
                }
                Ok(())
            })();
            scopes.pop();
            result?;
            if goes_on {
                match &mut end {
                    Some(end) => join_facts(end, &scopes.facts),
                    None => end = Some(scopes.facts.clone()),
                }
            }
        }
        scopes.facts = end.unwrap_or(start);
        // Arms that can never run, and values no arm matches.
        let clauses = self.clauses.filter(|(s, _)| *s == span).map(|(_, c)| c);
        let mut rows: Vec<Vec<P>> = Vec::new();
        // The `after` arm of a `receive` takes no message.
        for arm in arms.iter().filter(|a| !matches!(a.pattern, Pattern::After(_))) {
            let p = to_p(&arm.pattern);
            if useful(&rows, std::slice::from_ref(&p), std::slice::from_ref(&vt)).is_none() {
                let message = match clauses {
                    Some(Clauses::Typed) => format!(
                        "this definition of `{}` can never run: the ones before it take every argument it takes (two definitions with the same types, or types that cannot be told apart at run time)",
                        self.name
                    ),
                    Some(_) => format!("this clause of `{}` can never run: the clauses before it match every value it matches", self.name),
                    None => "this arm can never run: the arms before it match every value it matches".to_string(),
                };
                return Err(CompileError::new(message, arm.span));
            }
            if never_useful(&rows, &p, &vt) {
                let message = match clauses {
                    Some(_) => format!("this clause of `{}` can never run: the clauses before it match every value it matches (put it above them, or leave it out)", self.name),
                    None => "this arm can never run: the arms before it match every value it matches (put it above them, or leave it out)".to_string(),
                };
                FOUND.with(|f| {
                    let mut f = f.borrow_mut();
                    // (A lambda's body may be checked more than once.)
                    if !f.iter().any(|w| w.span == arm.span && w.kind == Lint::UnreachableArm) {
                        f.push(Warning::new(Lint::UnreachableArm, message, arm.span));
                    }
                });
            }
            if arm.guard.is_none() {
                rows.push(vec![p]);
            }
        }
        // A call to typed clauses has arguments that fit one of them.
        let open = if clauses == Some(Clauses::Typed) {
            None
        } else if now == vt {
            useful(&rows, &[P::Any], std::slice::from_ref(&vt))
        } else {
            left.missing()
        };
        if let Some(w) = open {
            let missing = w[0].to_string();
            if clauses.is_some() {
                let shown = missing.strip_prefix('(').and_then(|m| m.strip_suffix(')')).filter(|_| matches!(vt, Type::Tuple(_))).unwrap_or(&missing);
                return Err(CompileError::new(
                    format!("the clauses of `{}` do not cover `{}({shown})`: add a clause for it, or one with `_`", self.name, crate::arity::plain(self.name)),
                    span,
                ));
            }
            let msg = if missing == "_" {
                format!("this `{kw}` does not cover every `{now}`: add a `_ -> ...` arm")
            } else {
                format!("this `{kw}` does not cover `{missing}`: add an arm for it, or `_ -> ...`")
            };
            return Err(CompileError::new(msg, span));
        }
        let ty = match mode {
            Mode::Stmt => Type::Void,
            Mode::Value(Some(expected)) => {
                for (i, t) in &arm_types {
                    if let ArmBody::Expr(body) = &mut arms[*i].body {
                        coerce(&expected, body, t)?;
                    }
                }
                expected
            }
            Mode::Value(None) | Mode::Nested => {
                let types: Vec<Type> = arm_types.iter().map(|(_, t)| t.clone()).collect();
                if types.is_empty() {
                    Type::Void
                } else if types.contains(&Type::Void) {
                    return Err(CompileError::new("an arm of this `match` gives no value (`void`), so the `match` has no value", span));
                } else {
                    let mut bodies: Vec<&mut Expr> = arms
                        .iter_mut()
                        .filter_map(|a| match &mut a.body {
                            ArmBody::Expr(b) => Some(b),
                            ArmBody::Block(_) => None,
                        })
                        .collect();
                    join(&mut bodies, &types, false).map_err(|_| {
                        let list: Vec<String> = types.iter().map(|t| format!("`{t}`")).collect();
                        CompileError::new(
                            format!("the arms of this `match` give values of types that cannot be told apart at run time: {}", list.join(", ")),
                            span,
                        )
                    })?
                }
            }
        };
        let raises = |a: &MatchArm| matches!(&a.body, ArmBody::Expr(b) if matches!(b.kind, ExprKind::Raise(_)));
        let returns = all_return && arms.iter().all(|a| matches!(a.body, ArmBody::Block(_)) || raises(a));
        e.ty = Some(ty.clone());
        Ok((ty, returns))
    }

    /// In a guard, calls of the `lib` functions in [`GUARD_FUNCTIONS`] become
    /// calls of the BEAM guard functions.
    fn guard_calls(&self, e: &mut Expr) {
        // A guard has no effects, so a kept `|>` can become the plain call
        // (a guard cannot hold `begin ... end`).
        if let ExprKind::Pipe(lhs, call) = &mut e.kind {
            fn fill(e: &mut Expr, value: &mut Option<Expr>) {
                if matches!(e.kind, ExprKind::Placeholder) {
                    if let Some(v) = value.take() {
                        *e = v;
                    }
                    return;
                }
                if !matches!(e.kind, ExprKind::Pipe(..)) {
                    e.children_mut().into_iter().for_each(|c| fill(c, value));
                }
            }
            let mut value = Some(std::mem::replace(&mut **lhs, Expr::new(ExprKind::Placeholder, e.span)));
            let mut call = std::mem::replace(&mut **call, Expr::new(ExprKind::Placeholder, e.span));
            fill(&mut call, &mut value);
            *e = call;
        }
        if let ExprKind::RemoteCall(m, f, args) = &mut e.kind {
            let lib = self.others.get(m.as_str()).and_then(|i| i.get(f.as_str())).is_some_and(|s| s.lib);
            if let Some((_, _, bif, swap)) = GUARD_FUNCTIONS.iter().find(|(gm, gf, _, _)| lib && gm == m && gf == f) {
                let mut args = std::mem::take(args);
                if *swap {
                    args.reverse();
                }
                e.kind = ExprKind::ExternCall(ExternCall { module: "erlang".into(), function: bif.to_string(), args, check: false, rust: None, quiet: None });
            }
        }
        e.children_mut().into_iter().for_each(|c| self.guard_calls(c));
    }

    /// Puts named arguments (`greet("Ada", another: "Hi")`) in their
    /// parameters' places and fills in the defaults of the ones left out.
    fn arrange(&self, name: &str, sig: &Sig, args: &mut Vec<Expr>, span: Span) -> Result<()> {
        let named = args.iter().any(|a| matches!(a.kind, ExprKind::NamedArg(..)));
        let n = sig.params.len();
        if !named && (args.len() >= n || sig.defaults.is_empty()) {
            return Ok(());
        }
        if let Some(a) = args.iter().find(|a| matches!(&a.kind, ExprKind::NamedArg(n, _) if n == SPREAD)) {
            return Err(misplaced_spread(a.span));
        }
        let short = name.rsplit('.').next().unwrap_or(name);
        if named && sig.names.is_empty() {
            let at = args.iter().find(|a| matches!(a.kind, ExprKind::NamedArg(..))).map_or(span, |a| a.span);
            return Err(CompileError::new(format!("`{name}` takes no named arguments"), at));
        }
        let shown: Vec<String> = sig.names.iter().filter(|p| !p.contains('@')).map(|p| format!("`{p}`")).collect();
        let mut slots: Vec<Option<Expr>> = vec![None; n];
        let mut positional = 0;
        let mut seen_named = false;
        for a in std::mem::take(args) {
            match a.kind {
                ExprKind::NamedArg(p, v) => {
                    let Some(k) = sig.names.iter().position(|x| *x == p) else {
                        let has = if shown.is_empty() { "no parameter that can be named".to_string() } else { format!("the parameters {}", shown.join(", ")) };
                        // `List.map(xs, x: int -> x + 1)`
                        let hint = match &v.kind {
                            ExprKind::Lambda(l) if l.params.len() == 1 && l.params[0].1.is_none() => {
                                let t = &l.params[0].0;
                                format!(" (a lambda's parameter with a type is in parentheses: `({p}: {t}) -> ...`)")
                            }
                            _ => String::new(),
                        };
                        return Err(CompileError::new(format!("`{short}` has no parameter `{p}`: it has {has}{hint}"), a.span));
                    };
                    if slots[k].is_some() {
                        let how = if k < positional { " (by position and by name)" } else { "" };
                        return Err(CompileError::new(format!("parameter `{p}` of `{short}` is given twice{how}"), a.span));
                    }
                    slots[k] = Some(*v);
                    seen_named = true;
                }
                _ => {
                    if seen_named {
                        return Err(CompileError::new(format!("arguments by position come before named ones, as in `{short}(x, name: y)`"), a.span));
                    }
                    if positional >= n {
                        return Err(CompileError::new(format!("`{name}` takes {n} argument(s) but more were given"), a.span));
                    }
                    slots[positional] = Some(a);
                    positional += 1;
                }
            }
        }
        let missing: Vec<String> = slots
            .iter()
            .enumerate()
            .filter(|(k, s)| s.is_none() && sig.defaults.get(*k).is_none_or(Option::is_none))
            .map(|(k, _)| format!("`{}`", sig.names.get(k).cloned().unwrap_or_else(|| format!("#{}", k + 1))))
            .collect();
        if !missing.is_empty() {
            return Err(CompileError::new(format!("`{name}` needs a value for {} (no default)", missing.join(", ")), span));
        }
        *args = slots
            .into_iter()
            .enumerate()
            .map(|(k, s)| {
                s.unwrap_or_else(|| {
                    let mut d = sig.defaults[k].clone().unwrap();
                    d.span = span;
                    d
                })
            })
            .collect();
        Ok(())
    }

    fn call(&self, name: &str, sig: &Sig, args: &mut Vec<Expr>, scopes: &Scopes, span: Span) -> Result<Type> {
        if sig.quiet {
            QUIET_CALLS.with(|q| q.borrow_mut().push(span));
        }
        if let Some(text) = &sig.deprecated {
            let message = if text.is_empty() { format!("`{name}` is deprecated") } else { format!("`{name}` is deprecated: {text}") };
            FOUND.with(|d| {
                let mut d = d.borrow_mut();
                if !d.iter().any(|w| w.span == span && w.kind == Lint::Deprecated) {
                    d.push(Warning::new(Lint::Deprecated, message, span));
                }
            });
        }
        // Checked again: the arguments the last check added come again.
        while args.last().is_some_and(|a| matches!(&a.ty, Some(Type::Native(n, _)) if n == HIDDEN)) {
            args.pop();
        }
        // `...args: A`: the arguments from there on become one tuple, which
        // has the position of the call (they may be one from an earlier check).
        if sig.takes_rest() {
            let at = sig.params.len() - 1;
            if self.explicit.borrow().as_ref().is_some_and(|(s, _)| *s == span) {
                return Err(CompileError::new(format!("`{name}` takes any number of arguments, whose types come from the call: it takes no type arguments `<...>`"), span));
            }
            if args.len() < at {
                return Err(CompileError::new(format!("`{name}` takes at least {} but {} given", crate::arity::arguments(at), if args.len() == 1 { "1 was".into() } else { format!("{} were", args.len()) }), span));
            }
            if let Some(a) = args[at..].iter().find(|a| matches!(&a.kind, ExprKind::NamedArg(n, _) if n != SPREAD)) {
                return Err(CompileError::new(format!("the arguments for `...` of `{name}` have no names"), a.span));
            }
            if !(args.len() == at + 1 && args[at].span == span && matches!(args[at].kind, ExprKind::Tuple(_))) {
                let rest = args.split_off(at);
                args.push(Expr::new(ExprKind::Tuple(rest), span));
            }
        }
        self.arrange(name, sig, args, span)?;
        // A Rust function from code on the BEAM goes through a generated pure
        // function (see `rust_wrappers`).
        let rust = sig.external.as_ref().is_some_and(|e| e.rust.is_some());
        if self.pure && sig.external.is_some() && !rust && !(self.portable && NATIVE_BUILTINS.contains(&name)) {
            return Err(CompileError::new(
                format!("the extern function `{name}` can never be used in a pure function: it may have side effects (a Rust function, from `extern rust module`, can be)"),
                span,
            ));
        }
        if self.pure && !sig.pure && !(self.portable && NATIVE_BUILTINS.contains(&name)) {
            let effects = ["File.", "Env.", "IO."].iter().any(|m| name.starts_with(m)) || name == "DateTime.now" || name == "Date.today";
            let message = if sig.lib && effects {
                format!("`{name}` can never be used in a pure function: it has side effects")
            } else if sig.lib {
                format!("cannot use `{name}` in a pure function yet")
            } else {
                format!("cannot call `{name}` in a pure function: it is not pure (mark it `pure function` if it has no side effects)")
            };
            return Err(CompileError::new(message, span));
        }
        if sig.params.len() != args.len() {
            return Err(CompileError::new(
                format!("`{name}` takes {} argument(s) but {} were given", sig.params.len(), args.len()),
                span,
            ));
        }
        if let Some(t) = &sig.receives {
            if !self.spawning.get() && self.receives.as_ref() != Some(t) {
                if self.spawned {
                    return Err(CompileError::new(
                        format!("`{name}` takes messages (`receives {t}`): call it from `spawn receives {t} {{ ... }}`, or start it with `spawn {name}(...)`"),
                        span,
                    ));
                }
                return Err(CompileError::new(
                    format!(
                        "`{name}` takes messages (`receives {t}`), so it runs as a process: start it with `spawn {name}(...)`, \
                         or call it from a function that also `receives {t}`"
                    ),
                    span,
                ));
            }
        }
        let explicit = {
            let mut cell = self.explicit.borrow_mut();
            if cell.as_ref().is_some_and(|(s, _)| *s == span) { cell.take().map(|(_, ts)| ts) } else { None }
        };
        if let Some(types) = &explicit {
            if sig.type_params.is_empty() {
                return Err(CompileError::new(format!("`{name}` is not generic: it takes no type arguments `<...>`"), span));
            }
            let own = sig.type_params.len() - sig.header_params.len();
            if types.len() != sig.type_params.len() && (own == 0 || types.len() != own) {
                let mine: Vec<&str> = sig.type_params.iter().filter(|p| !sig.header_params.contains(p)).map(|p| p.as_str()).collect();
                let part = if own == 0 || mine.len() == sig.type_params.len() { String::new() } else { format!(", its own (`<{}>`)", mine.join(", ")) };
                return Err(CompileError::new(
                    format!(
                        "`{name}` takes {} type argument(s), `<{}>`, and {} were given: give all of them{part} or none",
                        sig.type_params.len(),
                        sig.type_params.join(", "),
                        types.len()
                    ),
                    span,
                ));
            }
        }
        // Typed clauses in a generic struct: what its type parameters are,
        // from the arguments, then the definition they fit.
        if !sig.overloads.is_empty() && !sig.type_params.is_empty() {
            let mut found: Found = HashMap::new();
            for (arg, pt) in args.iter().zip(&sig.params) {
                let at = self.expr(&mut arg.clone(), scopes)?;
                collect_vars(pt, &at, &sig.type_params, &mut found);
            }
            let given: HashMap<String, Type> = match explicit {
                Some(types) => sig.type_params.iter().cloned().zip(types).collect(),
                None => sig.type_params.iter().filter_map(|v| Some((v.clone(), found.get(v).and_then(infer_given).unwrap_or(Type::Void)))).collect(),
            };
            let sub = |t: &Type| t.subst(&|v| given.get(v).cloned()).map_err(|m| CompileError::new(m, span));
            let plain = Sig {
                type_params: Vec::new(),
                header_params: Vec::new(),
                overloads: sig.overloads.iter().map(|(ts, r)| Ok((ts.iter().map(sub).collect::<Result<_>>()?, sub(r)?))).collect::<Result<_>>()?,
                // (Each definition's, which may not form a union here.)
                params: sig.params.iter().map(|t| crate::ast::lenient(|| sub(t))).collect::<Result<_>>()?,
                ret: crate::ast::lenient(|| sub(&sig.ret))?,
                ..sig.clone()
            };
            return self.call(name, &plain, args, scopes, span);
        }
        if !sig.type_params.is_empty() {
            let ret = self.generic_call(name, sig, args, scopes, span, explicit)?;
            if self.pure {
                self.native_order(name, args, span)?;
            }
            return Ok(ret);
        }
        if !sig.overloads.is_empty() {
            let mut ats = Vec::new();
            for (arg, pt) in args.iter_mut().zip(&sig.params) {
                ats.push(self.expr_expecting(arg, Some(pt), scopes)?);
            }
            let (k, ret) = pick_overload(name, &sig.overloads, &ats, span)?;
            // A definition taken after converting (`int` to `float`): the
            // arguments are converted, so the right clause runs.
            if let Some(k) = k {
                for ((arg, at), pt) in args.iter_mut().zip(&ats).zip(&sig.overloads[k].0) {
                    coerce(pt, arg, at)?;
                }
            }
            return Ok(ret);
        }
        for (arg, pt) in args.iter_mut().zip(&sig.params) {
            let at = self.expr_expecting(arg, Some(pt), scopes)?;
            coerce(pt, arg, &at)?;
        }
        Ok(sig.ret.clone())
    }

    /// `==` in a pure function: native code has no equality of functions that
    /// is the BEAM's.
    fn native_equality(&self, t: &Type, span: Span) -> Result<()> {
        let fields = |n: &str| self.struct_sig(n).and_then(|s| s.fields.clone());
        if self.pure && holds(t, &holds_code, &fields, &mut Vec::new()) {
            return Err(CompileError::new(format!("cannot compare `{t}` values in a pure function: they hold functions"), span));
        }
        Ok(())
    }

    /// What native code cannot sort and compare, for a call of lib function
    /// `name`: it sorts in the BEAM's term order, which for atoms is their
    /// text (not at hand there), and a function has no order or equality
    /// that is the BEAM's.
    fn native_order(&self, name: &str, args: &[Expr], span: Span) -> Result<()> {
        let what = match name {
            "List.sort" | "List.sort_by" => "sort",
            "List.min" | "List.max" => "compare the elements of",
            "List.contains" | "List.unique" => "look for equal elements in",
            _ => return Ok(()),
        };
        let fields = |n: &str| self.struct_sig(n).and_then(|s| s.fields.clone());
        let list = args.first().and_then(|a| a.ty.as_ref());
        // What is compared: the elements, or their keys.
        let (by, shown) = match (list, args.get(1).and_then(|a| a.ty.as_ref())) {
            (_, Some(Type::Fn(_, key))) if name == "List.sort_by" => (&**key, format!("a list by `{key}` keys")),
            (Some(Type::List(e)), _) => (&**e, format!("a `list<{e}>`")),
            _ => return Ok(()),
        };
        let held = if holds(by, &holds_code, &fields, &mut Vec::new()) {
            "functions"
        } else if !matches!(name, "List.contains" | "List.unique") && holds(by, &|t| *t == Type::Atom, &fields, &mut Vec::new()) {
            "`atom` values"
        } else {
            return Ok(());
        };
        let whose = if name == "List.sort_by" { "they hold" } else { "its elements hold" };
        let yet = if held == "functions" { "" } else { " yet" };
        Err(CompileError::new(format!("cannot {what} {shown} in a pure function{yet}: {whose} {held}"), span))
    }

    /// `x |> f(a)`: becomes `f(x, a)` (`f(a, x)` for `f(a, _)`) when the
    /// order of evaluation cannot be seen; otherwise the `Pipe` stays, its
    /// call holding a `Placeholder`, and the left side is evaluated first.
    fn pipe(&self, e: &mut Expr, scopes: &Scopes) -> Result<Type> {
        let span = e.span;
        let ExprKind::Pipe(lhs, rhs) = &mut e.kind else { unreachable!() };
        // `x |> f()?` is `(x |> f())?`.
        if let ExprKind::Try(inner) = &mut rhs.kind {
            let inner = std::mem::replace(&mut **inner, Expr::new(ExprKind::Placeholder, span));
            let lhs = std::mem::replace(&mut **lhs, Expr::new(ExprKind::Placeholder, span));
            let rspan = rhs.span;
            let pipe = Expr::new(ExprKind::Pipe(Box::new(lhs), Box::new(inner)), span);
            *e = Expr::new(ExprKind::Try(Box::new(pipe)), rspan);
            return self.expr(e, scopes);
        }
        let rspan = rhs.span;
        // `x |> (v) -> body`: `v` is the value; it is `((v) -> body)(x)`.
        if let ExprKind::Lambda(lam) = &rhs.kind {
            if lam.params.len() != 1 {
                return Err(CompileError::new(
                    format!(
                        "a lambda on the right of `|>` takes the piped value as its one parameter, but this one has {}",
                        lam.params.len()
                    ),
                    rspan,
                ));
            }
            let lt = self.expr(lhs, scopes)?;
            if lt == Type::Void {
                return Err(CompileError::new("a `void` value cannot be piped", lhs.span));
            }
            let ft = self.lambda(rhs, Some(&Type::Fn(vec![lt.clone()], Box::new(unknown_var()))), scopes)?;
            let Type::Fn(ps, ret) = ft else { unreachable!() };
            coerce(&ps[0], lhs, &lt)?;
            let lhs = std::mem::replace(&mut **lhs, Expr::new(ExprKind::Placeholder, span));
            let f = std::mem::replace(&mut **rhs, Expr::new(ExprKind::Placeholder, span));
            e.kind = ExprKind::Apply(Box::new(f), vec![lhs]);
            e.ty = Some((*ret).clone());
            return Ok(*ret);
        }
        // `text |> Json.decode<User>()`: the call inside its type arguments.
        let call = match &mut rhs.kind {
            ExprKind::TypeArgs(inner, _) if matches!(inner.kind, ExprKind::Call(..) | ExprKind::RemoteCall(..) | ExprKind::MethodCall(..)) => &mut **inner,
            _ => &mut **rhs,
        };
        let args = match &mut call.kind {
            ExprKind::Call(_, args) | ExprKind::RemoteCall(_, _, args) | ExprKind::MethodCall(_, _, args) => args,
            ExprKind::FnRef(m, f) => {
                return Err(CompileError::new(
                    format!("the right side of `|>` must be a call or a lambda: write `{m}.{f}()`"),
                    rspan,
                ))
            }
            ExprKind::Var(name) => {
                return Err(CompileError::new(
                    format!("the right side of `|>` must be a call or a lambda: write `{name}()`"),
                    rspan,
                ))
            }
            _ => {
                return Err(CompileError::new(
                    "the right side of `|>` must be a function call or a lambda, as in `x |> List.reverse()`, `x |> f(a, _)` or `x |> (v) -> v * v`",
                    rspan,
                ))
            }
        };
        let mut direct = Vec::new();
        for (i, arg) in args.iter().enumerate() {
            // `x |> f(a, b: _)`: `x` goes in `b`.
            let named_slot = matches!(&arg.kind, ExprKind::NamedArg(_, v) if matches!(v.kind, ExprKind::Placeholder));
            if matches!(arg.kind, ExprKind::Placeholder) || named_slot {
                direct.push(i);
            } else if let Some(at) = stray_placeholder(arg) {
                return Err(CompileError::new(
                    "`_` can only be a whole argument of the piped call: `f(_ + 1)` is not allowed; compute the value with a lambda or a `let`",
                    at,
                ));
            }
        }
        if direct.len() > 1 {
            return Err(CompileError::new("`_` can appear only once in a piped call", args[direct[1]].span));
        }
        let at = match direct.first() {
            Some(&i) => i,
            None => {
                args.insert(0, Expr::new(ExprKind::Placeholder, lhs.span));
                0
            }
        };
        let others_simple = args.iter().enumerate().all(|(i, a)| i == at || simple(a));
        if self.pure || simple(lhs) || others_simple {
            let value = std::mem::replace(&mut **lhs, Expr::new(ExprKind::Placeholder, span));
            match &mut args[at].kind {
                ExprKind::NamedArg(_, v) => **v = value,
                _ => args[at] = value,
            }
            let call = std::mem::replace(&mut **rhs, Expr::new(ExprKind::Placeholder, span));
            *e = call;
            return self.expr(e, scopes);
        }
        let lt = self.expr(lhs, scopes)?;
        if lt == Type::Void {
            return Err(CompileError::new("a `void` value cannot be piped", lhs.span));
        }
        self.pipe.borrow_mut().push(lt);
        let result = self.expr(rhs, scopes);
        self.pipe.borrow_mut().pop();
        let t = result?;
        e.ty = Some(t.clone());
        Ok(t)
    }

    /// `Cache.start(...)` of a server with type parameters, which the expected
    /// type may tell.
    fn is_generic_start(&self, e: &Expr) -> bool {
        matches!(&e.kind, ExprKind::RemoteCall(m, f, _) if (f == "start" || f == "start_detached") && self.is_server(m) && self.struct_sig(m).is_some_and(|s| !s.type_params.is_empty()))
    }

    /// `expr`, with the expected type passed to a lambda (its parameter
    /// types may then be left out).
    fn expr_expecting(&self, e: &mut Expr, expected: Option<&Type>, scopes: &Scopes) -> Result<Type> {
        match e.kind {
            ExprKind::Cond(..) => self.cond_expr(e, expected, scopes),
            ExprKind::Default(..) => self.default_expr(e, expected, scopes),
            ExprKind::Lambda(_) => {
                let t = self.lambda(e, expected, scopes)?;
                e.ty = Some(t.clone());
                Ok(t)
            }
            // A named function as a value takes its type parameters from
            // the expected type.
            ExprKind::Var(_) | ExprKind::FnRef(..) | ExprKind::Field(..) | ExprKind::MethodCall(..) | ExprKind::RemoteCall(..)
                if !matches!(e.kind, ExprKind::MethodCall(..) | ExprKind::RemoteCall(..)) || self.is_with(e, scopes) || self.is_generic_start(e) =>
            {
                *self.want.borrow_mut() = expected.cloned();
                let t = self.expr(e, scopes);
                self.want.borrow_mut().take();
                t
            }
            // `[Note("hi"), store]` where a `list<Describe>` is expected: each
            // value converts on its own (servers form no union); and `[area]`
            // where a `list<Fn<int, int>>` is, whose type picks the function.
            ExprKind::List(_) if matches!(expected, Some(Type::List(elem)) if matches!(**elem, Type::Interface(..) | Type::Fn(..))) => {
                let Some(Type::List(elem)) = expected else { unreachable!() };
                let ExprKind::List(items) = &mut e.kind else { unreachable!() };
                for item in items.iter_mut() {
                    let t = self.expr_expecting(item, Some(elem), scopes)?;
                    coerce(elem, item, &t)?;
                }
                let t = Type::List(elem.clone());
                e.ty = Some(t.clone());
                Ok(t)
            }
            // `(n -> n > 0, "text")` where `(Fn<int, bool>, string)` is
            // expected: the lambda takes its parameter's type from there.
            ExprKind::Tuple(ref items) if has_bare_lambda(e) && matches!(expected, Some(t @ Type::Tuple(ts)) if ts.len() == items.len() && !has_unknown_var(t)) => {
                let Some(Type::Tuple(ts)) = expected else { unreachable!() };
                let ExprKind::Tuple(items) = &mut e.kind else { unreachable!() };
                for (item, t) in items.iter_mut().zip(ts) {
                    let got = self.expr_expecting(item, Some(t), scopes)?;
                    coerce(t, item, &got)?;
                }
                let t = Type::Tuple(ts.clone());
                e.ty = Some(t.clone());
                Ok(t)
            }
            ExprKind::Map(_) if matches!(expected, Some(Type::Map(_, value)) if matches!(**value, Type::Fn(..))) => {
                let Some(t @ Type::Map(key, value)) = expected else { unreachable!() };
                let ExprKind::Map(entries) = &mut e.kind else { unreachable!() };
                for (k, v) in entries.iter_mut() {
                    let kt = self.expr(k, scopes)?;
                    coerce(key, k, &kt)?;
                    let vt = self.expr_expecting(v, Some(value), scopes)?;
                    coerce(value, v, &vt)?;
                }
                e.ty = Some(t.clone());
                Ok(t.clone())
            }
            // A literal where `unknown` is expected in it (`list<unknown>`,
            // or `unknown` itself): each value converts on its own, so
            // values of other types form no union.
            ExprKind::List(_) | ExprKind::Map(_) | ExprKind::Tuple(_) if expected.is_some_and(Type::has_unknown) => {
                let want = expected.unwrap();
                let any = Type::unknown();
                let t = match &mut e.kind {
                    ExprKind::List(items) => {
                        let elem = match want {
                            Type::List(elem) => (**elem).clone(),
                            _ => any.clone(),
                        };
                        if !elem.has_unknown() {
                            return self.expr(e, scopes);
                        }
                        for item in items.iter_mut() {
                            let t = self.expr_expecting(item, Some(&elem), scopes)?;
                            if t == Type::Void {
                                return Err(CompileError::new("a list cannot hold a `void` value", item.span));
                            }
                            coerce(&elem, item, &t)?;
                        }
                        Type::list(elem)
                    }
                    ExprKind::Map(entries) => {
                        let (kt, vt) = match want {
                            Type::Map(k, v) => ((**k).clone(), (**v).clone()),
                            _ => (any.clone(), any.clone()),
                        };
                        if !kt.has_unknown() && !vt.has_unknown() {
                            return self.expr(e, scopes);
                        }
                        for (k, v) in entries.iter_mut() {
                            let t = self.expr_expecting(k, Some(&kt), scopes)?;
                            coerce(&kt, k, &t)?;
                            let t = self.expr_expecting(v, Some(&vt), scopes)?;
                            if t == Type::Void {
                                return Err(CompileError::new("a map cannot hold a `void` value", v.span));
                            }
                            coerce(&vt, v, &t)?;
                        }
                        Type::map(kt, vt)
                    }
                    ExprKind::Tuple(items) => {
                        let wants: Vec<Type> = match want {
                            Type::Tuple(ws) if ws.len() == items.len() => ws.clone(),
                            Type::Tuple(_) => return self.expr(e, scopes),
                            _ => vec![any.clone(); items.len()],
                        };
                        let mut types = Vec::new();
                        for (item, w) in items.iter_mut().zip(&wants) {
                            let t = self.expr_expecting(item, Some(w), scopes)?;
                            if t == Type::Void {
                                return Err(CompileError::new("a tuple cannot hold a `void` value", item.span));
                            }
                            types.push(t);
                        }
                        Type::Tuple(types)
                    }
                    _ => unreachable!(),
                };
                e.ty = Some(t.clone());
                Ok(t)
            }
            // `[#inet, ...(on ? [port: 1] : [])]` where a list type is
            // expected: the spread parts and the values are checked against
            // it.
            ExprKind::ListCons(..) | ExprKind::ListConcat(..) if matches!(expected, Some(Type::List(elem)) if !has_unknown(elem)) => {
                let Some(list @ Type::List(elem)) = expected else { unreachable!() };
                match &mut e.kind {
                    ExprKind::ListCons(heads, tail) => {
                        for h in heads.iter_mut() {
                            let t = self.expr_expecting(h, Some(elem), scopes)?;
                            coerce(elem, h, &t)?;
                        }
                        let t = self.expr_expecting(tail, Some(list), scopes)?;
                        coerce(list, tail, &t)?;
                    }
                    ExprKind::ListConcat(a, b) => {
                        for part in [a, b] {
                            let t = self.expr_expecting(part, Some(list), scopes)?;
                            coerce(list, part, &t)?;
                        }
                    }
                    _ => unreachable!(),
                }
                e.ty = Some(list.clone());
                Ok(list.clone())
            }
            // A list or map literal where a recursive type is expected: its
            // values are checked against what it holds (`[[1], ["a"]]` is a
            // `Json`, not a list of two kinds of lists).
            ExprKind::List(_) | ExprKind::Map(_) if expected.is_some_and(holds_recursive) => {
                let want = expected.unwrap().unfold();
                let members = want.members();
                let lists: Vec<&Type> = members.iter().filter(|m| matches!(m, Type::List(_))).collect();
                let maps: Vec<&Type> = members.iter().filter(|m| matches!(m, Type::Map(..))).collect();
                let t = match (&mut e.kind, lists.as_slice(), maps.as_slice()) {
                    (ExprKind::List(items), [Type::List(elem)], _) => {
                        for item in items.iter_mut() {
                            let t = self.expr_expecting(item, Some(elem), scopes)?;
                            coerce(elem, item, &t)?;
                        }
                        Type::List(elem.clone())
                    }
                    (ExprKind::Map(entries), _, [Type::Map(kt, vt)]) => {
                        for (k, v) in entries.iter_mut() {
                            let t = self.expr_expecting(k, Some(kt), scopes)?;
                            coerce(kt, k, &t)?;
                            let t = self.expr_expecting(v, Some(vt), scopes)?;
                            coerce(vt, v, &t)?;
                        }
                        Type::Map(kt.clone(), vt.clone())
                    }
                    _ => return self.expr(e, scopes),
                };
                e.ty = Some(t.clone());
                Ok(t)
            }
            _ => self.expr(e, scopes),
        }
    }

    /// Whether an argument's type may depend on the expected type: a lambda
    /// or a named function as a value (checked after the other arguments of
    /// a generic call).
    fn takes_expected(&self, e: &Expr, scopes: &Scopes) -> bool {
        match &e.kind {
            ExprKind::Lambda(_) | ExprKind::FnRef(..) => true,
            ExprKind::Var(name) => scopes.lookup(name).is_none() && (self.sigs.contains_key(name.as_str()) || is_used_function(e.span.file, name)),
            // `ada.with_title`: maybe a struct's function as a value.
            ExprKind::Field(target, _) => matches!(self.expr(&mut (**target).clone(), scopes), Ok(Type::Struct(..))),
            _ => self.is_with(e, scopes),
        }
    }

    /// `Counter.add.with(15)`: `with` on a named function.
    fn is_with(&self, e: &Expr, scopes: &Scopes) -> bool {
        match &e.kind {
            ExprKind::MethodCall(function, f, _) => f == "with" && self.takes_expected(function, scopes),
            ExprKind::RemoteCall(m, f, _) => self.is_own_function(m, f, scopes),
            _ => false,
        }
    }

    /// Whether `m.f(...)`, which reads as a call of module `m`, is `with` on
    /// this module's function `m`.
    fn is_own_function(&self, m: &str, f: &str, scopes: &Scopes) -> bool {
        f == "with" && scopes.lookup(m).is_none() && !self.others.contains_key(m) && self.sigs.contains_key(m)
    }

    /// The arguments of a call of `name`, a value that is a function of
    /// parameters `ps`. For a `...A` there it is given `...args`.
    fn value_args(&self, name: &str, ps: &[Type], args: &mut [Expr], scopes: &Scopes) -> Result<()> {
        for (arg, pt) in args.iter_mut().zip(ps) {
            if !matches!(pt, Type::Var(n) if many(n)) {
                let at = self.expr_expecting(arg, Some(pt), scopes)?;
                coerce(pt, arg, &at)?;
                continue;
            }
            match spread_type(arg, scopes)? {
                Some(t) if t == *pt => arg.ty = Some(t),
                Some(t) => return Err(CompileError::new(format!("type mismatch: expected `{pt}`, found `{t}`"), arg.span)),
                None => return Err(CompileError::new(format!("`{name}` takes `{pt}` here, any number of arguments: pass on a parameter of that type, as in `{name}(...args)`"), arg.span)),
            }
        }
        Ok(())
    }

    /// `Counter.add.with(15)` is `Fn.with(Counter.add, 15)`, in lib/Fn.potion:
    /// `function`, whose type is `t`, with its parameters but the first.
    fn with_call(&self, e: &mut Expr, function: Expr, t: &Type, args: Vec<Expr>, scopes: &Scopes) -> Result<Type> {
        let Type::Fn(params, _) = t else { unreachable!("asked by `method_call`") };
        let wrong = |message: String| Err(CompileError::new(message, e.span));
        let wanted = params.len().saturating_sub(1);
        if self.pure {
            return wrong("cannot use `with` in a pure function yet: write a lambda, as in `x -> add(x, 15)`".into());
        }
        if params.iter().any(|p| *p == Type::Rest || matches!(p, Type::Var(n) if many(n))) {
            return wrong(format!("`with` needs to know a function's parameters, and a `{t}` may have any: write a lambda"));
        }
        if let Some(a) = args.iter().find(|a| matches!(&a.kind, ExprKind::NamedArg(n, _) if n == SPREAD)) {
            return Err(CompileError::new("`with` takes each value by itself, not `...args`: write a lambda, as in `x -> f(x, ...args)`", a.span));
        }
        if let Some(named) = args.iter().find(|a| matches!(a.kind, ExprKind::NamedArg(..))) {
            return Err(CompileError::new("`with` takes no named arguments", named.span));
        }
        if wanted == 0 {
            return wrong(format!("`with` gives a function its parameters after the first, and a `{t}` has none"));
        }
        if args.len() != wanted {
            return wrong(format!("`with` gives a function all its parameters but the first: a `{t}` needs {wanted}, not {}", args.len()));
        }
        e.kind = ExprKind::RemoteCall("Fn".into(), "with".into(), std::iter::once(function).chain(args).collect());
        self.expr(e, scopes)
    }

    /// A named function used as a value: `(arg@1, ...) -> f(arg@1, ...)`
    /// (`module` for another module's function, or an extern one, whose
    /// result is then checked as in a call).
    fn function_value(&self, e: &mut Expr, module: Option<&str>, name: &str, sig: &Sig, scopes: &Scopes) -> Result<Type> {
        let span = e.span;
        let shown = module.map(|m| format!("{m}.{name}")).unwrap_or_else(|| name.to_string());
        if sig.takes_rest() {
            return Err(CompileError::new(format!("`{shown}` takes any number of arguments, so it is no value: write a lambda that calls it"), span));
        }
        let want = self.want.borrow_mut().take();
        // With defaults, the expected function type says how many
        // parameters the value takes (`List.map(names, greet)`).
        let required = sig.params.len() - sig.defaults.iter().filter(|d| d.is_some()).count();
        let take = match &want {
            Some(Type::Fn(ps, _)) if ps.len() >= required && ps.len() < sig.params.len() => ps.len(),
            _ => sig.params.len(),
        };
        let (params, ret) = if !sig.overloads.is_empty() {
            // Typed clauses: the definition comes from the expected type.
            match &want {
                Some(Type::Fn(ps, _)) if ps.len() == sig.params.len() && !ps.iter().any(has_unknown_var) => {
                    let (k, _) = pick_overload(&shown, &sig.overloads, ps, span)?;
                    let k = k.unwrap_or_else(|| {
                        let fits = |(params, _): &&(Vec<Type>, Type)| params.iter().zip(ps).all(|(p, a)| fits_type(p, a, true));
                        sig.overloads.iter().position(|o| fits(&o)).unwrap_or(0)
                    });
                    // One definition only: a union argument covered by several
                    // definitions needs a lambda.
                    if !sig.overloads[k].0.iter().zip(ps).all(|(p, a)| fits_type(p, a, false)) {
                        return Err(CompileError::new(
                            format!("no single definition of `{shown}` takes `({})`: write a lambda that calls it", ps.iter().map(|t| t.to_string()).collect::<Vec<_>>().join(", ")),
                            span,
                        ));
                    }
                    sig.overloads[k].clone()
                }
                _ => {
                    return Err(CompileError::new(
                        format!(
                            "`{shown}` has several definitions, told apart by their parameter types: use it where the function type is known, as in `List.map([1, 2], {shown})`, or write a lambda"
                        ),
                        span,
                    ))
                }
            }
        } else if sig.type_params.is_empty() {
            (sig.params.clone(), sig.ret.clone())
        } else {
            // The type parameters come from the expected function type.
            let mut found: Found = HashMap::new();
            if let Some(Type::Fn(ps, r)) = &want {
                if ps.len() == take {
                    for (p, a) in sig.params.iter().zip(ps).chain(std::iter::once((&sig.ret, &**r))) {
                        if !has_unknown_var(a) {
                            collect_vars(p, a, &sig.type_params, &mut found);
                        }
                    }
                }
            }
            let mut bound = HashMap::new();
            for v in &sig.type_params {
                match found.get(v).and_then(infer_given) {
                    Some(t) => {
                        bound.insert(v.clone(), t);
                    }
                    None => {
                        return Err(CompileError::new(
                            format!(
                                "cannot tell what type parameter `{v}` of `{shown}` is here: use it where a function type is expected, as in `List.map(xs, {shown})`, or wrap it in a lambda that writes the parameter types"
                            ),
                            span,
                        ))
                    }
                }
            }
            let subst = |t: &Type| t.subst(&|n| bound.get(n).cloned()).map_err(|m| CompileError::new(m, span));
            (sig.params.iter().map(subst).collect::<Result<Vec<_>>>()?, subst(&sig.ret)?)
        };
        if let Some(t) = &sig.receives {
            return Err(CompileError::new(
                format!("`{shown}` takes messages (`receives {t}`), so it cannot be used as a value: start it with `spawn`"),
                span,
            ));
        }
        // Outside its server a handler is only called on a running server.
        if let (Some(h), Some(_)) = (&sig.handler, shown.rsplit_once('.')) {
            return Err(CompileError::new(
                format!("`{shown}` is a {} of a server: it runs on a running server, so wrap it in a lambda, as in `(x) -> cache.get(x)`", handler_word(h)),
                span,
            ));
        }
        let names: Vec<String> = (1..=take).map(|i| format!("arg@{i}")).collect();
        let args: Vec<Expr> = names.iter().map(|n| Expr::new(ExprKind::Var(n.clone()), span)).collect();
        let call = match module {
            Some(m) => ExprKind::RemoteCall(m.to_string(), name.to_string(), args),
            None => ExprKind::Call(name.to_string(), args),
        };
        let lambda = Lambda {
            params: names.into_iter().zip(&params).map(|(n, t)| (n, Some(t.clone()), span)).collect(),
            ret: Some(ret),
            body: vec![Stmt::Return { value: Some(Expr::new(call, span)), span }],
            expr_body: true,
        };
        e.kind = ExprKind::Lambda(Box::new(lambda));
        self.lambda(e, None, scopes)
    }

    /// Checks a lambda; `expected` is the function type the place wants, if
    /// known (then parameter and return types may be left out).
    fn lambda(&self, e: &mut Expr, expected: Option<&Type>, scopes: &Scopes) -> Result<Type> {
        let span = e.span;
        let ExprKind::Lambda(lam) = &mut e.kind else { unreachable!() };
        // A lambda given for `Fn<..., Request, Reply>` writes its
        // parameters' types.
        let rest = expected.filter(|t| matches!(t, Type::Fn(ps, _) if ps.contains(&Type::Rest)));
        let (exp_params, exp_ret) = match expected {
            Some(Type::Fn(ps, r)) if ps.contains(&Type::Rest) => (None, Some((**r).clone()).filter(|r| !r.is_unknown())),
            Some(Type::Fn(ps, r)) if ps.len() == lam.params.len() => (Some(ps.clone()), Some((**r).clone())),
            _ => (None, None),
        };
        let mut params = Vec::new();
        let mut scope = HashMap::new();
        for (i, (name, ty, pspan)) in lam.params.iter_mut().enumerate() {
            let t = match ty {
                Some(t) => t.clone(),
                None => match exp_params.as_ref().map(|ps| ps[i].clone()) {
                    Some(t) if !has_unknown_var(&t) => {
                        *ty = Some(t.clone());
                        t
                    }
                    _ if rest.is_some() => {
                        return Err(CompileError::new(
                            format!("a lambda given for `{}` writes the types of its parameters: `({name}: int) -> ...`", rest.unwrap()),
                            *pspan,
                        ))
                    }
                    _ => {
                        return Err(CompileError::new(
                            format!("cannot tell the type of parameter `{name}`: write it, as in `({name}: int) -> ...`"),
                            *pspan,
                        ))
                    }
                },
            };
            if !name.contains('@') {
                record(name, *pspan, &t);
            }
            scope.insert(name.clone(), t.clone());
            params.push(t);
        }
        let mut inner = scopes.clone();
        // What is below is outside the lambda: read-only in it.
        inner.floor = inner.stack.len();
        inner.push(scope);
        let ctx = |ret: Type, infer: bool| FnCtx {
            sigs: self.sigs,
            others: self.others,
            module: self.module,
            ret,
            name: self.name,
            // (A lambda written in a pure function may run in Rust.)
            pure: self.pure,
            portable: self.portable,
            try_ok: std::cell::Cell::new(true),
            unchecked: Default::default(),
            receives: None,
            server_self: None,
            spawning: std::cell::Cell::new(false),
            in_lambda: true,
            spawned: false,
            test_code: self.test_code,
            in_defer: std::cell::Cell::new(false),
            in_for: std::cell::Cell::new(0),
            loops: Default::default(),
            infer: infer.then(|| std::cell::RefCell::new(Vec::new())),
            pipe: Default::default(),
            want: Default::default(),
            clauses: None,
            explicit: Default::default(),
        };
        let known = lam.ret.clone().or(exp_ret.filter(|t| !has_unknown_var(t)));
        let ret = match known {
            Some(t) => t,
            None => {
                // Inferred from what the `return`s give, on a copy (the real
                // check below then converts numbers).
                let c = ctx(Type::Void, true);
                let mut body = lam.body.clone();
                let returns = c.stmts(&mut body, &mut inner.clone())?;
                let mut types = c.infer.unwrap().into_inner();
                if !returns {
                    types.push(Type::Void);
                }
                if types.iter().all(|t| *t == Type::Void) {
                    Type::Void
                } else if types.contains(&Type::Void) {
                    return Err(CompileError::new("this lambda gives a value on some paths only", span));
                } else {
                    infer_var(&types).ok_or_else(|| {
                        let ts: Vec<String> = types.iter().map(|t| format!("`{t}`")).collect();
                        CompileError::new(
                            format!("this lambda returns values of types that cannot be told apart at run time: {}", ts.join(", ")),
                            span,
                        )
                    })?
                }
            }
        };
        if ret == Type::Void && lam.expr_body {
            // `(x) -> send(p, x)`: the value is the call's, not returned.
            if let Some(Stmt::Return { value: Some(v), span }) = lam.body.pop() {
                lam.body.push(Stmt::Expr { expr: v, span });
            }
        }
        let c = ctx(ret.clone(), false);
        let returns = c.stmts(&mut lam.body, &mut inner)?;
        if !returns && ret != Type::Void {
            return Err(CompileError::new(format!("this lambda must return a `{ret}` on every path"), span));
        }
        let t = Type::Fn(params, Box::new(ret));
        e.ty = Some(t.clone());
        Ok(t)
    }

    /// `spawn { ... }` / `spawn receives Msg { ... }`: the block is checked
    /// like a `void` function's body in a process of its own, reading the
    /// variables around it (not assigning them); its type is the new
    /// process's pid.
    fn spawn_block(&self, e: &mut Expr, scopes: &Scopes) -> Result<Type> {
        let span = e.span;
        if self.pure {
            return Err(CompileError::new(format!("`{}` can never be used in a pure function: it has side effects", if matches!(e.kind, ExprKind::SpawnBlock(_, _, true)) { "spawn_link" } else { "spawn" }), span));
        }
        let ExprKind::SpawnBlock(receives, lam, linked) = &mut e.kind else { unreachable!() };
        let word = if *linked { "spawn_link" } else { "spawn" };
        if let Some(t) = receives {
            let mut vars = Vec::new();
            t.vars(&mut vars);
            if let Some(v) = vars.first() {
                return Err(CompileError::new(
                    format!("`receives` needs a concrete type, not the type parameter `{v}`: a process takes one kind of message"),
                    span,
                ));
            }
            if *t == Type::Void {
                return Err(CompileError::new(format!("a `{word}` block that takes no messages has no `receives`: `{word} {{ ... }}`"), span));
            }
        }
        let mut inner = scopes.clone();
        inner.floor = inner.stack.len();
        inner.push(HashMap::new());
        let c = FnCtx {
            sigs: self.sigs,
            others: self.others,
            module: self.module,
            ret: Type::Void,
            name: self.name,
            pure: false,
            portable: false,
            try_ok: std::cell::Cell::new(true),
            unchecked: Default::default(),
            receives: receives.clone(),
            server_self: None,
            spawning: std::cell::Cell::new(false),
            in_lambda: false,
            spawned: true,
            test_code: self.test_code,
            in_defer: std::cell::Cell::new(false),
            in_for: std::cell::Cell::new(0),
            loops: Default::default(),
            infer: None,
            pipe: Default::default(),
            want: Default::default(),
            clauses: None,
            explicit: Default::default(),
        };
        c.stmts(&mut lam.body, &mut inner)?;
        let t = Type::pid(receives.clone().unwrap_or(Type::Void));
        e.ty = Some(t.clone());
        Ok(t)
    }

    /// `Json.decode_texts<T>` takes a struct whose fields a text can give (a
    /// `T: json` is checked when the call runs).
    fn only_texts(&self, t: &Type, span: Span) -> Result<()> {
        let name = match t {
            Type::Var(_) => return Ok(()),
            Type::Struct(name, _) if !matches!(name.as_str(), "Date" | "DateTime") => name,
            _ => return Err(CompileError::new(format!("`Json.decode_texts` gives a struct, with a field for each name, not {} `{t}`", a_or_an(&t.to_string())), span)),
        };
        let iface = if name == self.module { Some(self.sigs) } else { self.others.get(name.as_str()) };
        let Some(sig) = iface.and_then(|i| i.get(STRUCT)) else { return Ok(()) };
        for f in sig.fields.as_deref().unwrap_or_default() {
            let some = f.ty.members().into_iter().find_map(|m| match m {
                Type::Tuple(ts) if ts.len() == 2 && ts[0] == Type::AtomLit("ok".into()) => Some(ts[1].clone()),
                _ => None,
            });
            let fits = match (&f.ty, some) {
                (Type::List(e), _) => one_text(e),
                (_, Some(inner)) => one_text(&inner),
                (t, None) => one_text(t),
            };
            if !fits {
                return Err(CompileError::new(
                    format!("`Json.decode_texts` cannot read the field `{}` of `{name}`, a `{}`: a text gives a `string`, a number, a `bool`, a `Date`, a `DateTime`, an atom literal or a struct that is a `JsonValue`, or an `Option` or a list of one", f.name, f.ty),
                    span,
                ));
            }
        }
        Ok(())
    }

    /// [`Self::json_spec`] of a type that stands alone: also a `T` of
    /// `<T: json | Binary>`.
    fn json_spec_whole(&self, t: &Type, what: &str, span: Span) -> Result<Expr> {
        match t {
            Type::Var(v) if bound_of(v).is_some_and(|b| !b.direct.is_empty()) => Ok(spec_term(ExprKind::Var(json_param(v)), span)),
            _ => self.json_spec(t, &mut Vec::new(), what, span),
        }
    }

    /// What a call passes for a `p: json | Binary` (`direct` the structs)
    /// that is a `t`: `{direct, [Module], Description}`, with the members of
    /// `t` that are such structs, and `none` where it has no others.
    fn direct_spec(&self, t: &Type, direct: &[Type], what: &str, span: Span) -> Result<Expr> {
        if let Type::Var(v) = t {
            if bound_of(v).is_some_and(|b| b.direct.iter().all(|d| direct.contains(d))) {
                return self.json_spec_whole(t, what, span);
            }
        }
        let (own, rest): (Vec<Type>, Vec<Type>) = t.members().into_iter().partition(|m| direct.contains(m));
        if own.is_empty() {
            return self.json_spec(t, &mut Vec::new(), what, span);
        }
        let atom = |a: String| Expr::new(ExprKind::Atom(a), span);
        let modules = own.iter().filter_map(|m| if let Type::Struct(n, _) = m { Some(atom(crate::codegen::struct_atom(n))) } else { None }).collect();
        let spec = match rest.len() {
            0 => atom("none".into()),
            1 => self.json_spec(&rest[0], &mut Vec::new(), what, span)?,
            _ => self.json_spec(&Type::Union(rest), &mut Vec::new(), what, span)?,
        };
        Ok(Expr::new(ExprKind::Tuple(vec![atom("direct".into()), Expr::new(ExprKind::List(modules), span), spec]), span))
    }

    /// The description of type `t` the JSON runtime reads and writes by
    /// (see `Potion.json@` in lib/Json.potion), or an error for a type with no JSON
    /// form. `stack` holds the recursive types and structs being described.
    fn json_spec(&self, t: &Type, stack: &mut Vec<String>, what: &str, span: Span) -> Result<Expr> {
        let atom = |a: &str| Expr::new(ExprKind::Atom(a.to_string()), span);
        let text = |a: &str| Expr::new(ExprKind::Str(a.to_string()), span);
        let tuple = |items: Vec<Expr>| Expr::new(ExprKind::Tuple(items), span);
        let list = |items: Vec<Expr>| Expr::new(ExprKind::List(items), span);
        let none = |why: &str| -> Result<Expr> {
            let why = if why.is_empty() { String::new() } else { format!(" ({why})") };
            Err(CompileError::new(format!("`{what}` cannot read or write {} `{t}`: it has no JSON form{why}", a_or_an(&t.to_string())), span))
        };
        Ok(match t {
            Type::Int => atom("int"),
            Type::Int64 => atom("int64"),
            Type::Float => atom("float"),
            Type::Bool => atom("bool"),
            Type::String => atom("string"),
            Type::AtomLit(a) if a == "null" => atom("null"),
            Type::AtomLit(a) => tuple(vec![atom("atoms"), list(vec![tuple(vec![text(a), atom(a)])])]),
            Type::List(item) => tuple(vec![atom("list"), self.json_spec(item, stack, what, span)?]),
            Type::Map(k, v) if **k == Type::String => tuple(vec![atom("map"), self.json_spec(v, stack, what, span)?]),
            Type::Map(..) => return none("a JSON object's keys are strings: use `map<string, ...>`"),
            Type::Rec(name, args) => {
                if name == "Json.Json" && self.others.get("Json").is_some_and(|i| i.values().any(|s| s.lib)) {
                    return Ok(atom("json"));
                }
                let id = t.text();
                if stack.contains(&id) {
                    return Ok(tuple(vec![atom("ref"), text(&id)]));
                }
                let _ = args;
                stack.push(id.clone());
                let body = self.json_spec(&t.unfold(), stack, what, span);
                stack.pop();
                tuple(vec![atom("rec"), text(&id), body?])
            }
            Type::Struct(name, args) => {
                let iface = if name == self.module { Some(self.sigs) } else { self.others.get(name.as_str()) };
                let sig = iface.and_then(|i| i.get(STRUCT)).ok_or_else(|| CompileError::new(format!("`{what}`: unknown struct `{name}`"), span))?;
                if extern_tag(sig).is_some() {
                    return none("an extern struct lists only some of its fields: build a Potion struct or a map from the ones you need");
                }
                if sig.lib && (name == "Date" || name == "DateTime") {
                    return Ok(atom(if name == "Date" { "date" } else { "datetime" }));
                }
                if sig.lib && name == "Duration" {
                    return none("write its milliseconds, `d.to_ms()`, instead");
                }
                let id = t.text();
                if stack.contains(&id) {
                    return Ok(tuple(vec![atom("ref"), text(&id)]));
                }
                // A struct that gives its own JSON.
                if let Some(raw) = json_raw(t) {
                    if json_endless(t) {
                        return none(&format!("its `to_json` gives a `{raw}`, whose own JSON is a `{t}` again"));
                    }
                    let short = name.rsplit('.').next().unwrap_or(name);
                    stack.push(id.clone());
                    let inner = self.json_spec(&raw, stack, what, span);
                    stack.pop();
                    let inner = inner.map_err(|e| CompileError::new(format!("{} (what the `to_json` of `{short}` gives)", e.message), e.span))?;
                    let own = tuple(vec![atom("as"), atom(&crate::codegen::struct_atom(name)), inner]);
                    return Ok(tuple(vec![atom("rec"), text(&id), own]));
                }
                stack.push(id.clone());
                let mut fields = Vec::new();
                // The tag comes first, under a name that no field has.
                if let Some((tag, key)) = sig.iface.as_ref().and_then(|i| json_tag(&i.implements)) {
                    let d = tuple(vec![atom("atoms"), list(vec![tuple(vec![text(tag), atom(tag)])])]);
                    fields.push(tuple(vec![text(key), tuple(vec![atom("tag"), atom(tag)]), d, atom("required")]));
                }
                let bind = |ft: &Type| ft.subst(&|v| sig.type_params.iter().position(|p| p == v).map(|i| args[i].clone())).map_err(|m| CompileError::new(m, span));
                for f in sig.fields.as_deref().unwrap_or_default() {
                    let ft = bind(&f.ty)?;
                    let inner = self.json_spec(&ft, stack, what, span).map_err(|e| {
                        let short = name.rsplit('.').next().unwrap_or(name);
                        CompileError::new(format!("{} (in field `{}` of `{short}`)", e.message, f.name), e.span)
                    });
                    let inner = match inner {
                        Ok(i) => i,
                        Err(e) => {
                            stack.pop();
                            return Err(e);
                        }
                    };
                    let default = match &f.default {
                        Some(d) => {
                            let mut d = d.clone();
                            let dt = self.expr(&mut d, &Scopes::new())?;
                            coerce(&ft, &mut d, &dt)?;
                            tuple(vec![atom("default"), d])
                        }
                        None => atom("required"),
                    };
                    let key = sig.json_keys.iter().find(|(n, _)| *n == f.name).map_or(f.name.as_str(), |(_, k)| k.as_str());
                    // The calls that give the field's checks.
                    let mut rules: Vec<Expr> = Vec::new();
                    for r in sig.json_rules.iter().filter(|r| r.field == f.name) {
                        let (m, g) = (&r.module, &r.function);
                        let its = if m == self.module { Some(self.sigs) } else { self.others.get(m.as_str()) };
                        let Some(its) = its.and_then(|i| i.get(g.as_str())).filter(|s| check_of(&s.ret).is_some()) else { continue };
                        let mut call = annotation_call(m == self.module, m, g, its, &r.args, Some(&ft), span);
                        let given = self.expr(&mut call, &Scopes::new()).map_err(|e| {
                            let short = name.rsplit('.').next().unwrap_or(name);
                            CompileError::new(format!("{} (`{m}.{g}` checks field `{}` of `{short}`)", e.message, f.name), e.span)
                        })?;
                        let t = check_of(&given).expect("a check");
                        if !fits_type(t, crate::sql::option_of(&ft).unwrap_or(&ft), true) {
                            return Err(CompileError::new(wrong_check(&format!("{m}.{g}"), t, &f.name, &ft), span));
                        }
                        rules.push(call);
                    }
                    let inner = if rules.is_empty() { inner } else { tuple(vec![atom("check"), inner, list(rules)]) };
                    fields.push(tuple(vec![text(key), atom(&f.name), inner, default]));
                }
                stack.pop();
                let body = tuple(vec![atom("struct"), atom(&crate::codegen::struct_atom(name)), list(fields)]);
                tuple(vec![atom("rec"), text(&id), body])
            }
            Type::Union(members) => {
                // `Option<T>`: the value or `null`.
                let is_ok = |m: &Type| matches!(m, Type::Tuple(ts) if ts.len() == 2 && ts[0] == Type::AtomLit("ok".into()));
                if members.len() == 2 && members.iter().any(is_ok) && members.contains(&Type::AtomLit("none".into())) {
                    let Some(Type::Tuple(ts)) = members.iter().find(|m| is_ok(m)) else { unreachable!() };
                    let inner = self.json_spec(&ts[1], stack, what, span)?;
                    // Whether a `T: json` may be `null` is known when the
                    // call runs: the JSON runtime checks it there.
                    if json_open(&ts[1], &mut Vec::new()).is_some() {
                        return Ok(spec_term(ExprKind::ExternCall(ExternCall { module: crate::codegen::JSON_MODULE.into(), function: "option".into(), args: vec![inner], check: false, rust: None, quiet: None }), span));
                    }
                    if json_kinds(&ts[1]).contains(&"null") {
                        return none("`null` would mean two things: an `Option` of a type that is already `null`");
                    }
                    return Ok(tuple(vec![atom("option"), inner]));
                }
                // A member whose JSON kinds a `T: json` decides could look
                // like the others.
                if let Some(v) = members.iter().find_map(|m| json_open(m, &mut Vec::new())) {
                    return none(&format!("what `{v}` is decides whether its members look alike in JSON: write an `Option<{v}>`, or a struct with a field of type `{v}`"));
                }
                // (Said by its own message, before its kinds are asked for.)
                if let Some(m) = members.iter().find(|m| json_endless(m)) {
                    return self.json_spec(m, stack, what, span);
                }
                let mut atoms = Vec::new();
                let mut others = Vec::new();
                for m in members {
                    match m {
                        Type::AtomLit(a) if a != "null" => atoms.push(tuple(vec![text(a), atom(a)])),
                        m => others.push(m.clone()),
                    }
                }
                // Several structs: their tags tell them apart.
                let is_object = |m: &Type| matches!(m, Type::Struct(n, _) if n != "Date" && n != "DateTime" && n != "Duration") && json_raw(m).is_none();
                let structs: Vec<Type> = others.iter().filter(|m| is_object(m)).cloned().collect();
                let mut tagged: Option<(String, Vec<(String, Type)>)> = None;
                if structs.len() > 1 {
                    others.retain(|m| !is_object(m));
                    for m in structs {
                        let Type::Struct(name, _) = &m else { unreachable!() };
                        let sig = self.struct_sig(name).ok_or_else(|| unknown_struct(name, span))?;
                        let Some((tag, key)) = sig.iface.as_ref().and_then(|i| json_tag(&i.implements)) else {
                            let short = name.rsplit('.').next().unwrap_or(name);
                            return none(&format!(
                                "its structs look alike in JSON, and `{m}` has no tag: give each one its own, as in `struct {short}(...): Json.Tagged<#{}>`",
                                short.to_lowercase()
                            ));
                        };
                        let (the_key, taken) = tagged.get_or_insert_with(|| (key.to_string(), Vec::new()));
                        if the_key != key {
                            return none(&format!("the tag of `{}` has the key `{the_key}`, and that of `{m}` the key `{key}`: give them one key", taken[0].1));
                        }
                        if let Some((_, other)) = taken.iter().find(|(t, _)| t == tag) {
                            return none(&format!("`{other}` and `{m}` have the same tag, `#{tag}`"));
                        }
                        taken.push((tag.to_string(), m));
                    }
                }
                // Members of the same JSON kind could not be told apart.
                let mut seen: Vec<(&str, String)> = Vec::new();
                if !atoms.is_empty() {
                    seen.push(("string", "atom literals".to_string()));
                }
                if let Some((_, structs)) = &tagged {
                    seen.push(("object", format!("`{}`", structs[0].1)));
                }
                for m in &others {
                    for k in json_kinds(m) {
                        if let Some((_, other)) = seen.iter().find(|(s, _)| *s == k) {
                            return none(&format!("`{m}` and {other} look alike in JSON (both {})", kind_name(k)));
                        }
                    }
                    for k in json_kinds(m) {
                        seen.push((k, format!("`{m}`")));
                    }
                }
                let mut specs = Vec::new();
                if !atoms.is_empty() {
                    specs.push(tuple(vec![atom("atoms"), list(atoms)]));
                }
                for m in &others {
                    specs.push(self.json_spec(m, stack, what, span)?);
                }
                if let Some((key, structs)) = tagged {
                    let mut members = Vec::new();
                    for (tag, m) in structs {
                        members.push(tuple(vec![text(&tag), self.json_spec(&m, stack, what, span)?]));
                    }
                    specs.push(tuple(vec![atom("tagged"), text(&key), list(members)]));
                }
                if specs.len() == 1 {
                    specs.pop().unwrap()
                } else {
                    tuple(vec![atom("union"), list(specs)])
                }
            }
            Type::Var(v) if bound_of(v).is_some_and(|b| !b.direct.is_empty()) => {
                let direct = bound_of(v).map(|b| b.direct).unwrap_or_default().iter().map(|d| format!("`{d}`")).collect::<Vec<_>>().join(" or ");
                return Err(CompileError::new(format!("`{what}` cannot take a `{v}` here: it may be a {direct}, which is never JSON"), span));
            }
            // `T: json`: what the call passed.
            Type::Var(v) if bound_of(v).is_some_and(|b| b.json) => spec_term(ExprKind::Var(json_param(v)), span),
            // `T: number`: what it is, as the JSON runtime describes it.
            Type::Var(v) if bound_of(v).is_some_and(|b| b.number) => {
                let what_t = spec_term(ExprKind::Var(hidden_param(v)), span);
                spec_term(ExprKind::ExternCall(ExternCall { module: crate::codegen::JSON_MODULE.into(), function: "number".into(), args: vec![what_t], check: false, rust: None, quiet: None }), span)
            }
            Type::Var(v) => {
                return Err(CompileError::new(
                    format!("`{what}` cannot read or write a `{v}`, which may be any type: write `<{v}: json>`, so that the call gives how to read and write it"),
                    span,
                ))
            }
            Type::Atom => return none("reading one would create atoms: use atom literals, as in `#open | #closed`"),
            Type::Tuple(_) => return none("use a struct, whose fields have names"),
            Type::Interface(i, xs) if i == ITERABLE && xs.len() == 1 => {
                return Err(CompileError::new(
                    format!("`{what}` cannot read or write an `{t}`: it may be a stream, which holds how to make its elements, not the elements (read or write a `list<{}>`)", xs[0]),
                    span,
                ))
            }
            Type::Interface(..) => return none("its structs differ, and reading it could not tell which one: read or write a struct"),
            u if u.is_unknown() => return none("its type is not known: check it first, as in `Unknown.to<Json>(value)`"),
            _ => return none(""),
        })
    }

    /// A call of a generic function: each type parameter is inferred from the
    /// arguments, like the element type of a list literal of the values it
    /// stands for (numbers mix to float, distinct types form a union).
    fn generic_call(&self, name: &str, sig: &Sig, args: &mut Vec<Expr>, scopes: &Scopes, span: Span, explicit: Option<Vec<Type>>) -> Result<Type> {
        // Type arguments given by hand: they decide, the arguments must fit.
        // Only the function's own, `page.map<string>(f)`: its struct's come from
        // the arguments.
        let whole = sig;
        let mut given: HashMap<String, Type> = HashMap::new();
        let rest_of;
        let (sig, explicit) = match explicit {
            Some(types) if types.len() < sig.type_params.len() => {
                given = sig.type_params.iter().filter(|p| !sig.header_params.contains(p)).cloned().zip(types).collect();
                let sub = |t: &Type| t.subst(&|n| given.get(n).cloned()).map_err(|m| CompileError::new(m, span));
                rest_of = Sig { type_params: sig.header_params.clone(), params: sig.params.iter().map(sub).collect::<Result<_>>()?, ret: sub(&sig.ret)?, ..sig.clone() };
                (&rest_of, None)
            }
            explicit => (sig, explicit),
        };
        if let Some(types) = explicit {
            let bound: HashMap<String, Type> = sig.type_params.iter().cloned().zip(types).collect();
            let subst = |t: &Type| t.subst(&|n| bound.get(n).cloned()).map_err(|m| CompileError::new(m, span));
            for (arg, pt) in args.iter_mut().zip(&sig.params) {
                let want = subst(pt)?;
                let at = self.expr_expecting(arg, Some(&want), scopes)?;
                coerce(&want, arg, &at)?;
            }
            let hidden = self.constrain(name, sig, &bound, span)?;
            args.extend(hidden);
            return subst(&sig.ret);
        }
        let mut found: Found = HashMap::new();
        let mut arg_types = vec![Type::Void; args.len()];
        // Lambdas last: their parameter types come from the other arguments.
        let rest = sig.takes_rest().then(|| sig.params.len() - 1);
        let later: Vec<bool> = args
            .iter()
            .enumerate()
            .map(|(i, a)| match &a.kind {
                // (The arguments for `...args`.)
                ExprKind::Tuple(items) if Some(i) == rest => items.iter().any(|x| self.takes_expected(x, scopes)),
                _ => self.takes_expected(a, scopes),
            })
            .collect();
        for (i, (arg, pt)) in args.iter_mut().zip(&sig.params).enumerate() {
            if !later[i] {
                let at = self.expr(arg, scopes)?;
                collect_vars(pt, &at, &sig.type_params, &mut found);
                arg_types[i] = at;
            }
        }
        for (i, (arg, pt)) in args.iter_mut().zip(&sig.params).enumerate() {
            if later[i] {
                let known: HashMap<String, Type> =
                    found.iter().filter_map(|(v, g)| infer_given(g).map(|t| (v.clone(), t))).collect();
                let expected = pt
                    .subst(&|n| sig.type_params.iter().any(|p| p == n).then(|| known.get(n).cloned().unwrap_or_else(unknown_var)))
                    .map_err(|m| CompileError::new(m, span))?;
                let at = self.expr_expecting(arg, Some(&expected), scopes)?;
                collect_vars(pt, &at, &sig.type_params, &mut found);
                arg_types[i] = at;
            }
        }
        // `<T: Container<A>, A>`: `A` from what `T` implements.
        for b in &sig.bounds {
            let Some(Type::Struct(st, sargs)) = found.get(&b.param).and_then(infer_given) else { continue };
            for t in &b.interfaces {
                if let Type::Interface(i, iargs) = t {
                    if let Some(zs) = implemented(&st, &sargs, i) {
                        iargs.iter().zip(&zs).for_each(|(p, a)| collect_vars(p, a, &sig.type_params, &mut found));
                    }
                }
            }
        }
        let mut bound: HashMap<String, Type> = HashMap::new();
        for v in &sig.type_params {
            if let Some(g) = found.get(v) {
                let t = infer_given(g).ok_or_else(|| {
                    let ts: Vec<String> = g.types.iter().map(|t| format!("`{t}`")).collect();
                    CompileError::new(
                        format!("`{name}`: type parameter `{v}` cannot be both {}", ts.join(" and ")),
                        span,
                    )
                })?;
                bound.insert(v.clone(), t);
            }
        }
        // `K: atom` before `E[K]` is looked up.
        for b in sig.bounds.iter().filter(|b| b.atom) {
            if let Some(t) = bound.get(&b.param).filter(|t| !is_atom(t)) {
                return Err(CompileError::new(format!("`{name}` needs `{}` to be an atom, and here it is `{t}`", b.param), span));
            }
        }
        // A parameter the arguments do not determine is unknown (`?`), which
        // is only allowed where an empty list's element type could be.
        let subst = |t: &Type| {
            t.subst(&|n| sig.type_params.iter().any(|p| p == n).then(|| bound.get(n).cloned().unwrap_or(Type::Void)))
                .map_err(|m| CompileError::new(m, span))
        };
        for ((arg, pt), at) in args.iter_mut().zip(&sig.params).zip(&arg_types) {
            let want = subst(pt)?;
            // `...args`, and another number of them than the function takes.
            if let (Type::Var(n), Type::Tuple(ws), Type::Tuple(gs)) = (pt, &want, at) {
                if many(n) && ws.len() != gs.len() {
                    let list: Vec<String> = ws.iter().map(|t| format!("`{t}`")).collect();
                    let needs = if ws.is_empty() { "no arguments".to_string() } else { format!("{} ({})", crate::arity::arguments(ws.len()), list.join(", ")) };
                    return Err(CompileError::new(format!("`{name}` needs {needs} for its `...` here, not {}", gs.len()), span));
                }
            }
            coerce(&want, arg, at)?;
        }
        let ret = subst(&sig.ret)?;
        let mut shown = Vec::new();
        sig.params.iter().chain([&sig.ret]).for_each(|t| t.vars(&mut shown));
        if let Some(p) = sig.type_params.iter().find(|p| !shown.contains(p)) {
            return Err(CompileError::new(format!("`{name}` needs to know what `{p}` is: give it by hand, as in `{name}<...>(...)`"), span));
        }
        if sig.ret != Type::Void && !unknown_ok(&ret) && !(ret == Type::Void && sig.type_params.iter().all(|p| bound.contains_key(p))) {
            let missing: Vec<&String> = sig.type_params.iter().filter(|p| !bound.contains_key(*p)).collect();
            // `Option<T>` of a `task<void>`.
            if let Some(v) = sig.type_params.iter().find(|p| bound.get(*p) == Some(&Type::Void)).filter(|_| missing.is_empty()) {
                return Err(CompileError::new(format!("`{name}` gives `{}`, and `{v}` is `void` here: there is no value to give", sig.ret), span));
            }
            let what = missing.first().map(|p| format!("`{p}`")).unwrap_or_else(|| "a type parameter".into());
            return Err(CompileError::new(
                format!("cannot tell what {what} is in this call of `{name}`: no argument gives it a type; give it by hand, as in `{name}<...>(...)`"),
                span,
            ));
        }
        bound.extend(given);
        let hidden = self.constrain(name, whole, &bound, span)?;
        args.extend(hidden);
        Ok(ret)
    }

    /// Checks a call's type arguments against the callee's constraints, and
    /// gives the arguments that say what they are (see [`needs_hidden`]).
    fn constrain(&self, name: &str, sig: &Sig, bound: &HashMap<String, Type>, span: Span) -> Result<Vec<Expr>> {
        let mut hidden = Vec::new();
        for b in &sig.bounds {
            if let Some(Type::Interface(i, _)) = b.interfaces.iter().find(|t| matches!(t, Type::Interface(i, _) if !self.others.contains_key(i.as_str()))) {
                return Err(CompileError::new(format!("`{name}` needs `{}` to implement `{i}`, which was not found", b.param), span));
            }
            let need = needs_hidden(b, self.others);
            let Some(t) = bound.get(&b.param).filter(|t| **t != Type::Void) else {
                if need || b.number || b.json {
                    return Err(CompileError::new(
                        format!("cannot tell what `{}` is in this call of `{name}`: give it by hand, as in `{name}<...>(...)`", b.param),
                        span,
                    ));
                }
                continue;
            };
            let p = &b.param;
            if b.atom && !is_atom(t) {
                return Err(CompileError::new(format!("`{name}` needs `{p}` to be an atom, and here it is `{t}`"), span));
            }
            // (`None`: nothing to pass for what `T` is.)
            let value: Option<ExprKind> = 'value: {
                if b.interfaces.is_empty() && !b.number {
                    break 'value None;
                }
                Some(if b.number {
                    match t {
                        Type::Int => ExprKind::Int("0".into()),
                        Type::Float => ExprKind::Float("0.0".into()),
                        Type::Int64 => ExprKind::Atom("int64".into()),
                        t if number_union(t) && !has_int64(t) => ExprKind::Atom("number".into()),
                        Type::Var(v) if bound_of(v).is_some_and(|c| c.number) => ExprKind::Var(hidden_param(v)),
                        Type::Var(v) => {
                            return Err(CompileError::new(format!("`{name}` needs `{p}` to be a number, and `{v}` may be any type: write `<{v}: number>`"), span));
                        }
                        _ => return Err(CompileError::new(format!("`{name}` needs `{p}` to be a number (`int`, `int64`, `float` or `number`), and here it is `{t}`"), span)),
                    }
                } else {
                    let wants: Vec<Type> = b
                        .interfaces
                        .iter()
                        .map(|i| i.subst(&|n| bound.get(n).cloned()).map_err(|m| CompileError::new(m, span)))
                        .collect::<Result<_>>()?;
                    let shown = |w: &Type| w.to_string();
                    match t {
                        Type::Struct(st, sargs) => {
                            for w in &wants {
                                let Type::Interface(i, iargs) = w else { continue };
                                let ok = implemented(st, sargs, i).is_some_and(|zs| zs.iter().zip(iargs).all(|(z, a)| *a == Type::Void || z == a || widens(a, z, &mut Vec::new())));
                                if !ok {
                                    let short = st.rsplit('.').next().unwrap_or(st);
                                    return Err(CompileError::new(format!("`{name}` needs `{p}` to implement `{}`, and `{short}` does not", shown(w)), span));
                                }
                            }
                            ExprKind::Atom(crate::codegen::struct_atom(st))
                        }
                        Type::Interface(i, _) => {
                            let short = i.rsplit('.').next().unwrap_or(i);
                            if wants.len() != 1 || !widens(&wants[0], t, &mut Vec::new()) {
                                return Err(CompileError::new(
                                    format!("`{name}` needs `{p}` to implement {}, and a `{t}` value may be any struct that implements `{short}`", wants.iter().map(|w| format!("`{w}`")).collect::<Vec<_>>().join(" and ")),
                                    span,
                                ));
                            }
                            // (`t` or one that it is made from.)
                            let Type::Interface(i, _) = &wants[0] else { unreachable!() };
                            if !on_values(i, self.others) {
                                return Err(CompileError::new(
                                    format!(
                                        "`{p}` of `{name}` cannot be `{t}` itself: not every function of `{short}` can be called on a `{short}` value (one has no `{short}` first, or a second one), so a struct is needed"
                                    ),
                                    span,
                                ));
                            }
                            break 'value None;
                        }
                        // A server that implements them: its functions all take
                        // the `T` first, so nothing more is passed.
                        Type::Server(st) if matches!(&**st, Type::Struct(..)) => {
                            let Type::Struct(sn, sargs) = &**st else { unreachable!() };
                            let short = sn.rsplit('.').next().unwrap_or(sn);
                            for w in &wants {
                                let Type::Interface(i, iargs) = w else { continue };
                                if !implemented(sn, sargs, i).is_some_and(|zs| zs == *iargs) {
                                    return Err(CompileError::new(format!("`{name}` needs `{p}` to implement `{}`, and server `{short}` does not", shown(w)), span));
                                }
                            }
                            if need {
                                return Err(CompileError::new(format!("`{p}` of `{name}` cannot be a server: a function of its interfaces takes no `{p}` first"), span));
                            }
                            break 'value None;
                        }
                        Type::Var(v) => {
                            let have = bound_of(v).map(|c| c.interfaces).unwrap_or_default();
                            if let Some(w) = wants.iter().find(|w| !have.contains(w)) {
                                return Err(CompileError::new(format!("`{name}` needs `{p}` to implement `{w}`: write `<{v}: {w}>`"), span));
                            }
                            ExprKind::Var(hidden_param(v))
                        }
                        // A list, a map or a stream: an `Iterable` of its
                        // elements, and nothing else.
                        t if native_iterable(t).is_some() => {
                            let z = native_iterable(t).unwrap_or(Type::Void);
                            for w in &wants {
                                match w {
                                    Type::Interface(i, iargs) if i == ITERABLE && iargs.len() == 1 => {
                                        let a = &iargs[0];
                                        if !(z == Type::Void || *a == Type::Void || *a == z || widens(a, &z, &mut Vec::new())) {
                                            return Err(CompileError::new(format!("`{name}` needs `{p}` to implement `{}`, and a `{t}` is an `Iterable<{z}>`", shown(w)), span));
                                        }
                                    }
                                    _ => {
                                        return Err(CompileError::new(
                                            format!("`{name}` needs `{p}` to implement `{}`, and `{t}` does not: a list, a map or a stream implements only `Iterable`", shown(w)),
                                            span,
                                        ));
                                    }
                                }
                            }
                            break 'value None;
                        }
                        _ => {
                            let w = wants.first().map(shown).unwrap_or_default();
                            return Err(CompileError::new(format!("`{name}` needs `{p}` to implement `{w}`, and `{t}` is not a struct"), span));
                        }
                    }
                })
            };
            if let Some(value) = value.filter(|_| need) {
                hidden.push(hidden_value(value, span));
            }
            // How `T` is read and written as JSON.
            if b.json {
                // `[]`: the elements' type is not known.
                if has_unknown(t) {
                    return Err(CompileError::new(
                        format!("cannot tell what `{p}` is in this call of `{name}`: it is `{t}`, and the elements of an empty list have no type; give it by hand, as in `{name}<...>(...)`"),
                        span,
                    ));
                }
                let mut spec = self.direct_spec(t, &b.direct, name, span).map_err(|e| {
                    let short = name.rsplit('.').next().unwrap_or(name);
                    CompileError::new(format!("{} (`{short}` takes a `{p}: {}`)", e.message, b.shown()), e.span)
                })?;
                spec.ty = Some(Type::Native(HIDDEN.into(), Vec::new()));
                hidden.push(spec);
            }
        }
        Ok(hidden)
    }
}

/// Checks a generic function's type parameters: each appears in the
/// signature, and pure functions have none.
fn generic_signature(tparams: &[String], params: &[Param], ret: &Type, name: &str, span: Span) -> Result<()> {
    if tparams.is_empty() {
        return Ok(());
    }
    let mut used = Vec::new();
    params.iter().for_each(|p| p.ty.vars(&mut used));
    ret.vars(&mut used);
    for t in tparams {
        if !used.contains(t) {
            return Err(CompileError::new(
                format!("type parameter `{t}` of `{name}` is not used in its parameters or return type"),
                span,
            ));
        }
    }
    Ok(())
}

/// Records, for each type parameter (of `vars`) in a parameter type `p`, the
/// part of the argument type `a` it lines up with.
fn collect_vars(p: &Type, a: &Type, vars: &[String], out: &mut Found) {
    collect_at(p, a, vars, out, false);
}

/// [`collect_vars`]; `exact`: `p` stands where a type may not widen (see
/// [`Given`]).
fn collect_at(p: &Type, a: &Type, vars: &[String], out: &mut Found, exact: bool) {
    let collect_vars = |p: &Type, a: &Type, vars: &[String], out: &mut Found| collect_at(p, a, vars, out, exact);
    // Where values go in, as well as out: the type must be the same.
    let collect_exact = |p: &Type, a: &Type, vars: &[String], out: &mut Found| collect_at(p, a, vars, out, true);
    match (p, a) {
        (Type::Var(n), a) if vars.contains(n) => {
            // The unknown element type of `[]` says nothing.
            if *a != Type::Void {
                let given = out.entry(n.clone()).or_default();
                given.types.push(a.clone());
                // (Not a lambda's parameter that waits for this one.)
                if exact && !has_unknown_var(a) {
                    given.exact.push(a.clone());
                }
            }
        }
        (Type::Rec(pn, ps), Type::Rec(an, az)) if pn == an && ps.len() == az.len() => {
            let key = rec_key(pn, ps.len());
            ps.iter().zip(az).enumerate().for_each(|(i, (p, a))| collect_at(p, a, vars, out, exact || !arg_widens(&key, i)));
        }
        // Two different recursive types: nothing (opening both may never end).
        (Type::Rec(..), Type::Rec(..)) => {}
        (Type::Rec(..), a) => collect_vars(&p.unfold(), a, vars, out),
        (p, Type::Rec(..)) if !matches!(p, Type::Var(_)) => collect_vars(p, &a.unfold(), vars, out),
        (Type::List(pe), Type::List(ae)) => collect_vars(pe, ae, vars, out),
        (Type::Server(pe), Type::Server(ae)) => collect_exact(pe, ae, vars, out),
        // A `task<void>` is a real one: its `T` is `void`.
        (p, a) if matches!(p.about("task"), Some(Type::Var(n)) if vars.contains(n)) && a.about("task") == Some(&Type::Void) => {
            let Some(Type::Var(n)) = p.about("task") else { unreachable!() };
            out.entry(n.clone()).or_default().types.push(Type::Void);
        }
        // A stream or a task only gives its values; `pid<T>` (`Ch(p)` of
        // `struct Ch<T>(p: pid<T>)`), `ref<T>` and others take exactly their
        // type arguments.
        (Type::Native(pn, ps), Type::Native(an, az)) if pn == an && ps.len() == az.len() => {
            let given = pn == "stream" || gives(p);
            ps.iter().zip(az).for_each(|(p, a)| collect_at(p, a, vars, out, exact || !given));
        }
        (Type::Map(pk, pv), Type::Map(ak, av)) => {
            collect_vars(pk, ak, vars, out);
            collect_vars(pv, av, vars, out);
        }
        (Type::Tuple(ps), Type::Tuple(az)) if ps.len() == az.len() => {
            ps.iter().zip(az).for_each(|(p, a)| collect_vars(p, a, vars, out));
        }
        (Type::Struct(pn, ps), Type::Struct(an, az)) if pn == an && ps.len() == az.len() => {
            ps.iter().zip(az).enumerate().for_each(|(i, (p, a))| collect_at(p, a, vars, out, exact || !arg_widens(pn, i)));
        }
        (Type::Interface(pn, ps), Type::Interface(an, az)) if pn == an && ps.len() == az.len() => {
            ps.iter().zip(az).for_each(|(p, a)| collect_exact(p, a, vars, out));
        }
        // A struct given for an interface: the interface's arguments it implements.
        (Type::Interface(pn, ps), Type::Struct(an, az)) => {
            if let Some(zs) = implemented(an, az, pn) {
                ps.iter().zip(&zs).for_each(|(p, a)| collect_exact(p, a, vars, out));
            }
        }
        // A list, a map or a stream given for an `Iterable`: its elements.
        (Type::Interface(pn, ps), a) if pn == ITERABLE && ps.len() == 1 && native_iterable(a).is_some() => {
            collect_exact(&ps[0], &native_iterable(a).unwrap_or(Type::Void), vars, out);
        }
        (Type::Fn(ps, pr), Type::Fn(az, ar)) if ps.iter().any(|p| matches!(p, Type::Var(n) if many(n) && vars.contains(n))) => {
            let at = ps.iter().position(|p| matches!(p, Type::Var(n) if many(n))).unwrap();
            let after = ps.len() - at - 1;
            if az.len() >= at + after && !az.contains(&Type::Rest) {
                let end = az.len() - after;
                ps[..at].iter().zip(az).for_each(|(p, a)| collect_exact(p, a, vars, out));
                ps[at + 1..].iter().zip(&az[end..]).for_each(|(p, a)| collect_exact(p, a, vars, out));
                collect_exact(&ps[at], &pack(&az[at..end]), vars, out);
            }
            collect_exact(pr, ar, vars, out);
        }
        (Type::Fn(ps, pr), Type::Fn(az, ar)) if ps.len() == az.len() => {
            ps.iter().zip(az).for_each(|(p, a)| collect_exact(p, a, vars, out));
            collect_exact(pr, ar, vars, out);
        }
        // `Option<T>` against `(#ok, int)`: each member of the argument lines
        // up with the parameter member it can belong to.
        (Type::Union(pm), a) => {
            // An argument that fits no member (an error, reported later)
            // still gives the types it can, from the member of its shape, so
            // the message names them.
            let near = |m: &Type, a: &Type| match (m, a) {
                (Type::Tuple(xs), Type::Tuple(ys)) => {
                    xs.len() == ys.len()
                        && xs.iter().zip(ys).all(|(x, y)| match (x, y) {
                            (Type::AtomLit(x), Type::AtomLit(y)) => x == y,
                            _ => true,
                        })
                }
                (Type::Struct(x, _), Type::Struct(y, _)) => x == y,
                (Type::List(_), Type::List(_)) | (Type::Map(..), Type::Map(..)) => true,
                _ => false,
            };
            for am in &a.members() {
                if let Some(m) = pm.iter().find(|m| !Type::disjoint(m, am)).or_else(|| pm.iter().find(|m| near(m, am))) {
                    collect_vars(m, am, vars, out);
                }
            }
        }
        _ => {}
    }
}

/// The error for `...args` given to a function of so many parameters.
fn misplaced_spread(span: Span) -> CompileError {
    CompileError::new("`...` passes on a function's `...` parameter, to a function that takes any number of arguments there (`Fn<...A, R>`, or `...args: A`)", span)
}

/// The type of `...args` as an argument: `...A`, of the parameter `args` of
/// the function around it. `None` for any other argument.
fn spread_type(arg: &Expr, scopes: &Scopes) -> Result<Option<Type>> {
    let ExprKind::NamedArg(n, inner) = &arg.kind else { return Ok(None) };
    if n != SPREAD {
        return Ok(None);
    }
    if let ExprKind::Var(name) = &inner.kind {
        if let Some(t @ Type::Var(_)) = scopes.lookup(name) {
            if matches!(&t, Type::Var(n) if many(n)) {
                return Ok(Some(t));
            }
        }
    }
    Err(CompileError::new("`...` before an argument passes on a function's `...` parameter, as in `inline function call<...A, R>(f: Fn<...A, R>, ...args: A): R -> f(...args);`", arg.span))
}

/// What the arguments of a call say of each of its type parameters.
type Found = HashMap<String, Given>;

/// The types a type parameter lines up with (`types`), and those of them
/// that stand where a type may not widen (`exact`): a function's parameter
/// or result, a pid's message, an interface's type argument, a struct's
/// type argument that stands there (see [`widening`]).
#[derive(Debug, Default, Clone)]
struct Given {
    types: Vec<Type>,
    exact: Vec<Type>,
}

/// The type a type parameter stands for (see [`Given`]): one that may not
/// widen decides (`apply(go, #go)` of `apply<T>(f: Fn<T, int>, x: T)` and
/// `go(m: #go | #stop)`: `T` is `#go | #stop`, not `atom`; an argument that
/// does not fit it is the error), else as [`infer_var`].
fn infer_given(g: &Given) -> Option<Type> {
    match g.exact.first() {
        Some(x) if g.exact.iter().all(|e| e == x) => Some(x.clone()),
        _ => infer_var(&g.types),
    }
}

/// The type a type parameter stands for, from the types it lines up with:
/// the type itself if they agree, else as for a list literal of such values.
fn infer_var(ts: &[Type]) -> Option<Type> {
    if ts.iter().all(|t| *t == ts[0]) {
        return Some(ts[0].clone());
    }
    let widened: Vec<Type> = ts.iter().map(Type::widen).collect();
    let mut candidates = vec![common_type(&widened)];
    candidates.extend(Type::union(widened.clone()));
    candidates.extend(Type::union(ts.to_vec()));
    let fits = |c: &Type, t: &Type| c == t || list_widens(c, t) || (*c == Type::Float && matches!(t, Type::Int | Type::Int64));
    candidates.into_iter().find(|c| ts.iter().all(|t| fits(c, t)))
}

/// An extern function's result is checked when the program runs (see
/// [`untestable_where`]): an error for one whose type holds what the check
/// cannot see, unless the function is `unchecked`. Run once the structs the
/// module sees are known ([`SEEN`]): a struct's type arguments choose the
/// types of some of its fields.
fn untestable_results(module: &Module) -> Result<()> {
    for ext in module.externs.iter().filter(|e| !e.rust) {
        for f in ext.functions.iter().filter(|f| !f.unchecked) {
            let Some((r, within)) = untestable_where(&f.ret, &mut Vec::new()) else { continue };
            let why = match &r {
                r if r.tagged_parts().is_some() => r.tagged_parts().map_or(String::new(), |(k, _)| {
                    let what = if k.erlang == "pid" { "process" } else { k.erlang };
                    format!("only \"is {} {what}\" can be checked, not {}", article(what), k.about)
                }),
                Type::Struct(n, _) => format!("only \"is a `{n}`\" can be checked for that one, as it sits inside a `{n}` with other type arguments"),
                _ => "only \"is a process\" can be checked, not the messages it takes".to_string(),
            };
            // Found in a struct's fields, not written in the type itself.
            let gives = match within {
                Some(s) => format!("{} `{s}`, which holds a `{r}`", article(&s.to_string())),
                None => format!("{} `{r}`", article(&r.to_string())),
            };
            return Err(CompileError::new(
                format!("`{}` gives {gives}: at run time {why}. Declare it `unchecked function {}(...)` to trust it", f.name, f.name),
                f.span,
            ));
        }
    }
    Ok(())
}

/// "a" or "an", for a name written in backquotes.
pub(crate) fn article(name: &str) -> &'static str {
    match name.chars().next() {
        Some(c) if "AEIOUaeiou".contains(c) => "an",
        _ => "a",
    }
}

/// The types of the fields of struct `s` that use its type parameters,
/// with `args` in their place (see [`CheckedStruct`]).
fn chosen_fields(s: &str, args: &[Type]) -> Vec<Type> {
    SEEN.with(|m| {
        let m = m.borrow();
        let Some((ps, ts)) = m.get(s) else { return Vec::new() };
        ts.iter()
            .filter(|t| uses_params(t, ps))
            .map(|t| t.subst(&|n| ps.iter().position(|p| p == n).and_then(|i| args.get(i).cloned())).unwrap_or_else(|_| (*t).clone()))
            .collect()
    })
}

/// Whether type `t` uses one of type parameters `params`.
fn uses_params(t: &Type, params: &[String]) -> bool {
    let mut vars = Vec::new();
    t.vars(&mut vars);
    vars.iter().any(|v| params.contains(v))
}

/// The first type in `t` whose type arguments a run-time check cannot see
/// (`ref<T>`, `atom<T>`, `pid<T>`, `server<T>`, `Topic<K, M>`), wherever it sits: a
/// union, tuple, list, map, a recursive type, a struct's type arguments, the
/// fields of an extern struct, the fields of a struct of the program that
/// its type arguments choose (`Inbox<int>` of `struct Inbox<T>(to: pid<T>)`
/// holds a `pid<int>`); with the struct or recursive type whose definition
/// holds it, when it is not written in `t` itself. A struct inside itself
/// with other type arguments (`Nest<list<T>>` in `struct Nest<T>(value: T,
/// inner: Option<Nest<list<T>>>)`) counts too: its check stops at its tag
/// (see `inside_itself` in codegen). An extern function that gives one must
/// be `unchecked`. `path`: the structs and recursive types being looked into.
fn untestable_where(t: &Type, path: &mut Vec<Type>) -> Option<(Type, Option<Type>)> {
    let within = |found: Option<(Type, Option<Type>)>| found.map(|(r, w)| (r, w.or_else(|| Some(t.clone()))));
    // Looks into the definition of `t` (a struct or a recursive type) once.
    let look = |path: &mut Vec<Type>, inner: &dyn Fn(&mut Vec<Type>) -> Option<(Type, Option<Type>)>| {
        if path.contains(t) {
            return None;
        }
        path.push(t.clone());
        let found = within(inner(path));
        path.pop();
        found
    };
    match t {
        // Any value is an `unknown`: nothing to check.
        u if u.is_unknown() => None,
        // Without a tag there is only the kind, which can be checked.
        t if t.tagged_parts().is_some_and(|(_, tag)| tag.is_none()) => None,
        Type::Native(..) | Type::Server(_) => Some((t.clone(), None)),
        Type::Struct(n, _) if crate::codegen::extern_struct(n).is_some() => {
            let (_, fields) = crate::codegen::extern_struct(n).unwrap();
            look(path, &|path| fields.iter().find_map(|f| untestable_where(&f.ty, path)))
        }
        // A struct of the program: its type arguments, and the fields they
        // choose.
        Type::Struct(n, args) if !args.is_empty() => args.iter().find_map(|a| untestable_where(a, path)).or_else(|| {
            if path.iter().any(|p| matches!(p, Type::Struct(m, a) if m == n && a != args)) {
                return Some((t.clone(), None));
            }
            look(path, &|path| chosen_fields(n, args).iter().find_map(|f| untestable_where(f, path)))
        }),
        Type::Rec(..) => look(path, &|path| t.unfold_known().and_then(|d| untestable_where(&d, path))),
        Type::Tuple(ts) | Type::Union(ts) | Type::Struct(_, ts) | Type::Interface(_, ts) | Type::Named(_, ts) => ts.iter().find_map(|t| untestable_where(t, path)),
        Type::List(e) => untestable_where(e, path),
        Type::Map(k, v) => untestable_where(k, path).or_else(|| untestable_where(v, path)),
        Type::Fn(ps, r) => ps.iter().find_map(|t| untestable_where(t, path)).or_else(|| untestable_where(r, path)),
        _ => None,
    }
}

/// Sets how `names`, just pushed in the innermost level, were declared:
/// `let` names may be assigned (and are watched for "never reassigned").
fn declare_kinds(scopes: &mut Scopes, binding: Binding, names: &[String], span: Span) {
    let (mut ids, mut shown) = (Vec::new(), Vec::new());
    for n in names {
        let kind = match binding {
            Binding::Pattern => continue,
            Binding::Const => Kind::Const,
            Binding::Let => {
                let id = next_binding();
                ids.push(id);
                shown.push(n.clone());
                Kind::Var(id)
            }
        };
        scopes.kinds.last_mut().unwrap().insert(n.clone(), kind);
    }
    if !ids.is_empty() {
        note_let(ids, shown, span);
    }
}

/// The names of `names` (a `for` head's so far) declared in the innermost
/// level.
fn bound_names(names: &[String], scopes: &Scopes) -> Vec<String> {
    names.iter().filter(|n| scopes.stack.last().unwrap().contains_key(n.as_str())).cloned().collect()
}

/// `for (let x in xs, y in ys)`: each source's names are in their own level.
fn declare_kinds_across(scopes: &mut Scopes, names: &[String], span: Span) {
    let (mut ids, mut shown) = (Vec::new(), Vec::new());
    for n in names {
        if let Some(level) = (0..scopes.stack.len()).rev().find(|&i| scopes.stack[i].contains_key(n.as_str())) {
            let id = next_binding();
            scopes.kinds[level].insert(n.clone(), Kind::Var(id));
            ids.push(id);
            shown.push(n.clone());
        }
    }
    if !ids.is_empty() {
        note_let(ids, shown, span);
    }
}

/// A `let` (or `let` pattern) to warn about if none of its names is ever
/// assigned.
fn note_let(ids: Vec<u32>, names: Vec<String>, span: Span) {
    LETS.with(|l| l.borrow_mut().push((ids, names, span)));
}

/// A `self()` in a function without `receives`, to warn about. (An
/// expression can be checked more than once.)
fn note_self(span: Span) {
    SELVES.with(|l| {
        let mut l = l.borrow_mut();
        if !l.contains(&span) {
            l.push(span);
        }
    });
}

thread_local! {
    /// The `self()`s of the function being checked that are a `pid<void>`
    /// without the program saying so.
    static SELVES: std::cell::RefCell<Vec<Span>> = Default::default();
    /// The `let`s of the function being checked: their bindings' ids, names
    /// and where they are.
    static LETS: std::cell::RefCell<Vec<(Vec<u32>, Vec<String>, Span)>> = Default::default();
    /// The `sql"..."` literals of the function being checked that a call
    /// runs (`App.Db.all<User>(sql"...")`), and what it reads each row as
    /// (none for `run`): checked against the query's columns once those
    /// are known.
    static DB_READS: std::cell::RefCell<Vec<(Span, Option<crate::sql::read::Target>)>> = Default::default();
    /// The counters of `for (let i = 0; ...)`: a lambda reads the round's value.
    static COUNTERS: std::cell::RefCell<std::collections::HashSet<u32>> = Default::default();
    /// The bindings (`Kind::Var` ids) assigned in the function being checked.
    static ASSIGNED: std::cell::RefCell<std::collections::HashSet<u32>> = Default::default();
    /// Reads of an outer `let` in a lambda, without `as const`: an error if
    /// the variable is assigned anywhere (see `FnCtx::lambda_reads_ok`).
    static LAMBDA_READS: std::cell::RefCell<Vec<(u32, String, Span, u8)>> = Default::default();
}

/// The members of union `declared` that values of type `given` are held as,
/// if that can be told. A recursive type counts as one member: a `Json`
/// given a `5` stays a `Json`.
fn landing(declared: &Type, given: &Type) -> Option<Type> {
    let Type::Union(parts) = declared else { return None };
    let given = given.members();
    let holds = |m: &Type, g: &Type| m == g || list_widens(m, g);
    if !given.iter().all(|g| parts.iter().any(|m| holds(m, g))) {
        return None;
    }
    let taken: Vec<Type> = parts.iter().filter(|m| given.iter().any(|g| holds(m, g))).cloned().collect();
    if taken.len() == parts.len() { None } else { Type::union(taken).ok() }
}

/// The members of a `match`'s value that its arms so far leave.
struct MembersLeft {
    /// Each member, and the unguarded arms that may match it.
    members: Vec<(Type, Vec<Vec<P>>)>,
    declared: Type,
    /// False for a value of no union, or when nothing asks.
    wanted: bool,
}

impl MembersLeft {
    /// For a value of type `now`, declared as `declared`; `wanted`: whether
    /// anything asks.
    fn new(now: &Type, declared: &Type, wanted: bool) -> MembersLeft {
        let wanted = wanted && matches!(declared.unfold(), Type::Union(_));
        MembersLeft { wanted, members: if wanted { now.members().into_iter().map(|m| (m, Vec::new())).collect() } else { Vec::new() }, declared: declared.clone() }
    }

    /// What the value is in `arm`, the next one: the members left that its
    /// pattern may match. `None` when that says nothing new, `void` when
    /// there are none.
    fn arm(&mut self, ctx: &FnCtx, arm: &MatchArm, scopes: &Scopes) -> Option<Type> {
        if !self.wanted || matches!(arm.pattern, Pattern::After(_)) {
            return None;
        }
        let mut fits = Vec::new();
        for (m, rows) in &mut self.members {
            let mut pattern = arm.pattern.clone();
            if matches!(ctx.bind_pat(&mut pattern, m, scopes), Ok(Some(_))) {
                fits.push(m.clone());
                if arm.guard.is_none() {
                    rows.push(vec![to_p(&pattern)]);
                }
            }
        }
        if arm.guard.is_none() {
            self.members.retain(|(m, rows)| rows.is_empty() || useful(rows, &[P::Any], std::slice::from_ref(m)).is_some());
        }
        if fits.is_empty() {
            return Some(Type::Void);
        }
        only_members(&self.declared, &|m| fits.contains(m))
    }

    /// A value no arm matches.
    fn missing(&self) -> Option<Vec<W>> {
        self.members.iter().find_map(|(m, rows)| useful(rows, &[P::Any], std::slice::from_ref(m)))
    }
}

/// Whether a `break` in `body` leaves the loop whose body it is (labelled
/// `label`); `depth` counts the loops in between.
fn breaks_out(body: &[Stmt], label: Option<&str>, depth: u32) -> bool {
    body.iter().any(|s| match s {
        Stmt::Break { label: None, .. } => depth == 0,
        Stmt::Break { label: Some(l), .. } => label == Some(l.as_str()),
        Stmt::While { body, .. } => breaks_out(body, label, depth + 1),
        Stmt::Expr { expr: Expr { kind: ExprKind::For(f), .. }, .. } if matches!(f.body, ForBody::Each(_)) => {
            let ForBody::Each(b) = &f.body else { unreachable!() };
            breaks_out(b, label, depth + 1)
        }
        _ => s.blocks().iter().any(|b| breaks_out(b, label, depth)),
    })
}

/// A `while` whose condition reads only variables (no call, no `receive`)
/// that its body does not assign, and that nothing leaves: it never ends.
fn loop_warnings(stmts: &[Stmt], out: &mut Vec<Warning>) {
    fn plain(e: &Expr, vars: &mut Vec<String>) -> bool {
        match &e.kind {
            ExprKind::Var(n) => {
                vars.push(n.clone());
                true
            }
            ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Bool(_) | ExprKind::Atom(_) | ExprKind::Str(_) => true,
            ExprKind::Unary(..)
            | ExprKind::Binary(..)
            | ExprKind::Field(..)
            | ExprKind::Index(..)
            | ExprKind::Tuple(_)
            | ExprKind::List(_)
            | ExprKind::Map(_)
            | ExprKind::ToFloat(_) => e.children().into_iter().all(|c| plain(c, vars)),
            _ => false,
        }
    }
    fn leaves(stmts: &[Stmt]) -> bool {
        fn has_try(e: &Expr) -> bool {
            matches!(e.kind, ExprKind::Try(_)) || e.children().into_iter().any(has_try)
        }
        stmts.iter().any(|s| matches!(s, Stmt::Return { .. }) || s.exprs().into_iter().any(has_try) || s.blocks().iter().any(|b| leaves(b)))
    }
    fn assigned(stmts: &[Stmt], out: &mut Vec<String>) {
        for s in stmts {
            if let Stmt::Assign { name, .. } = s {
                out.push(name.clone());
            }
            s.blocks().iter().for_each(|b| assigned(b, out));
        }
    }
    // Whether `break label` or `continue label` occurs in `body` (stopping at
    // an inner loop that takes the same label).
    fn uses(body: &[Stmt], label: &str) -> bool {
        body.iter().any(|s| match s {
            Stmt::Break { label: Some(l), .. } | Stmt::Continue { label: Some(l), .. } => l == label,
            Stmt::While { label: Some(l), .. } if l == label => false,
            Stmt::Expr { expr: Expr { kind: ExprKind::For(f), .. }, .. } if f.label.as_deref() == Some(label) => false,
            _ => s.blocks().iter().any(|b| uses(b, label)),
        })
    }
    let unused = |label: &str, body: &[Stmt], span: Span, out: &mut Vec<Warning>| {
        if !uses(body, label) {
            out.push(Warning::new(Lint::UnusedLabel, format!("label `{label}` is never used (no `break {label}` or `continue {label}` in this loop)"), span));
        }
    };
    for s in stmts {
        match s {
            Stmt::While { label: Some(l), body, span, .. } => unused(l, body, *span, out),
            Stmt::Expr { expr: Expr { kind: ExprKind::For(f), .. }, span } => {
                if let (Some(l), ForBody::Each(body)) = (&f.label, &f.body) {
                    unused(l, body, *span, out);
                }
            }
            _ => {}
        }
        if let Stmt::While { label, cond, body, step, span, .. } = s {
            let mut vars = Vec::new();
            if !matches!(cond.kind, ExprKind::Bool(true)) && plain(cond, &mut vars) {
                let mut changed = Vec::new();
                assigned(body, &mut changed);
                assigned(step, &mut changed);
                if !vars.iter().any(|v| changed.contains(v)) && !breaks_out(body, label.as_deref(), 0) && !leaves(body) {
                    let what = if vars.is_empty() {
                        "its condition reads no variable".to_string()
                    } else {
                        vars.dedup();
                        format!("its condition reads only {}, which the body does not change", vars.iter().map(|v| format!("`{v}`")).collect::<Vec<_>>().join(", "))
                    };
                    out.push(Warning::new(Lint::EndlessLoop, format!("this loop may never end: {what}, and nothing leaves it (`break`, `return`)"), *span));
                }
            }
        }
        for b in s.blocks() {
            loop_warnings(b, out);
        }
    }
}

/// `xs = [...xs, x]` in a loop, for a list from before the loop: each round
/// copies the whole list. Not where the block then leaves the loop, nor in
/// a `for` over a list written out in the source, which is short.
fn growing_lists(body: &[Stmt], out: &mut Vec<Warning>) {
    fn grown(e: &Expr) -> Option<&str> {
        match &e.kind {
            ExprKind::ListConcat(front, _) => match &front.kind {
                ExprKind::Var(n) => Some(n),
                _ => grown(front),
            },
            _ => None,
        }
    }
    fn names(p: &Pattern) -> impl Iterator<Item = String> + '_ {
        p.names().into_iter().map(|(n, _)| n.to_string())
    }
    // `round`: in a loop, the names declared in it so far (new every round).
    fn walk(stmts: &[Stmt], mut round: Option<Vec<String>>, out: &mut Vec<Warning>) {
        let leaves = matches!(stmts.last(), Some(Stmt::Return { .. } | Stmt::Break { .. }));
        for s in stmts {
            s.exprs().into_iter().for_each(|e| expr(e, &round, out));
            let with = |more: Vec<String>| round.as_ref().map(|r| r.iter().cloned().chain(more).collect());
            match s {
                Stmt::Assign { name, value, span, .. } if !leaves && round.as_ref().is_some_and(|r| !r.contains(name)) && grown(value) == Some(name) => {
                    out.push(Warning::new(Lint::GrowingList,
                        format!(
                            "`{name} = [...{name}, ...]` in a loop copies the whole list every round: twice as many elements take four times as long. Put new elements in front, `{name} = [x, ...{name}]`, and turn the list around once after the loop with `List.reverse({name})`; or make the list with `[x in xs -> ...]`"
                        ),
                        *span,
                    ));
                }
                Stmt::If { then_body, else_body, .. } => {
                    walk(then_body, round.clone(), out);
                    else_body.iter().for_each(|b| walk(b, round.clone(), out));
                }
                Stmt::IfLet { pattern, then_body, else_body, .. } => {
                    walk(then_body, with(names(pattern).collect()), out);
                    else_body.iter().for_each(|b| walk(b, round.clone(), out));
                }
                Stmt::LetPattern { else_body: Some(b), .. } => walk(b, round.clone(), out),
                Stmt::Defer { body, .. } => walk(body, round.clone(), out),
                Stmt::While { pattern, body, step, .. } => {
                    let own: Vec<String> = pattern.iter().flat_map(names).collect();
                    walk(body, Some(own.clone()), out);
                    walk(step, Some(own), out);
                }
                _ => {}
            }
            if let Some(r) = &mut round {
                match s {
                    Stmt::Let { name, .. } => r.push(name.clone()),
                    Stmt::LetPattern { pattern, .. } | Stmt::Assert { pattern: Some(pattern), .. } => r.extend(names(pattern)),
                    _ => {}
                }
            }
        }
    }
    fn expr(e: &Expr, round: &Option<Vec<String>>, out: &mut Vec<Warning>) {
        match &e.kind {
            ExprKind::Lambda(l) | ExprKind::SpawnBlock(_, l, _) => return walk(&l.body, None, out),
            ExprKind::Match(_, arms) => {
                for arm in arms {
                    if let ArmBody::Block(b) = &arm.body {
                        walk(b, round.as_ref().map(|r| r.iter().cloned().chain(names(&arm.pattern)).collect()), out);
                    }
                }
            }
            ExprKind::For(f) => {
                if let ForBody::Each(b) = &f.body {
                    let short = f.sources.iter().all(|s| s.to.is_none() && matches!(s.from.kind, ExprKind::List(_)));
                    let own = f.sources.iter().flat_map(|s| names(&s.pattern)).collect();
                    walk(b, if short { round.clone() } else { Some(own) }, out);
                }
            }
            _ => {}
        }
        e.children().into_iter().for_each(|c| expr(c, round, out));
    }
    walk(body, None, out);
}

/// A `defer` as the last statement of its block runs at once.
fn defer_at_end(stmts: &[Stmt], out: &mut Vec<Warning>) {
    // `provide { ... }`, which puts back with a `defer`.
    let provides = |s: &Stmt| matches!(s, Stmt::Let { name, .. } if name.starts_with(crate::provide::BACK));
    if stmts.len() > 1 && provides(&stmts[stmts.len() - 2]) {
        out.push(Warning::new(Lint::UselessLast, "this `provide` is the last statement of its block, so nothing runs with its values: they hold until their block ends", stmts[stmts.len() - 2].span()));
    } else if let Some(Stmt::Defer { span, .. }) = stmts.last() {
        out.push(Warning::new(Lint::UselessLast,
            "this `defer` is the last statement of its block, so it runs at once: a `defer` runs when its block ends, so put it before the code it cleans up after",
            *span,
        ));
    }
    for s in stmts {
        for b in s.blocks() {
            defer_at_end(b, out);
        }
    }
}

/// The first assignment to `name` in `stmts` (not in lambdas, which cannot
/// assign it).
fn assigns(stmts: &[Stmt], name: &str) -> Option<Span> {
    fn in_expr(e: &Expr, name: &str) -> Option<Span> {
        if let ExprKind::Lambda(_) | ExprKind::SpawnBlock(..) = e.kind {
            return None;
        }
        e.blocks().into_iter().find_map(|b| assigns(b, name)).or_else(|| e.children().into_iter().find_map(|c| in_expr(c, name)))
    }
    stmts.iter().find_map(|s| match s {
        Stmt::Assign { name: n, span, .. } if n == name => Some(*span),
        Stmt::If { then_body, else_body, .. } | Stmt::IfLet { then_body, else_body, .. } => {
            assigns(then_body, name).or_else(|| else_body.as_deref().and_then(|b| assigns(b, name)))
        }
        Stmt::LetPattern { else_body: Some(b), .. } => assigns(b, name),
        Stmt::While { body, init, step, .. } => assigns(init, name).or_else(|| assigns(body, name)).or_else(|| assigns(step, name)),
        _ => s.exprs().into_iter().find_map(|e| in_expr(e, name)),
    })
}

/// Whether `name` is read anywhere in `s` (lambdas included).
fn reads_var(s: &Stmt, name: &str) -> bool {
    fn in_expr(e: &Expr, name: &str) -> bool {
        match &e.kind {
            ExprKind::Var(n) | ExprKind::AsConst(n) if n == name => return true,
            _ => {}
        }
        e.children().into_iter().any(|c| in_expr(c, name)) || e.blocks().into_iter().flatten().any(|s| reads_var(s, name))
    }
    s.exprs().into_iter().any(|e| in_expr(e, name)) || s.blocks().into_iter().flatten().any(|s| reads_var(s, name))
}

/// `u.age += 1;` with nothing reading `u` after it, as in `for (let u in
/// users) { u.age += 1; }`: the changed copy is lost. Warned only when that
/// is certain: no loop between the assignment and the block that declares
/// the variable comes around to it again (a loop's own names are new each
/// round), and the assignment is not inside an expression whose rest may
/// read the variable. `names` are the block's own names, beyond its `let`s:
/// `true` for a variable, `false` for one that hides others but is not
/// looked at (the counter of `for (let i = 0; ...)`).
fn lost_changes(body: &[Stmt], names: Vec<(String, bool)>, out: &mut Vec<Warning>) {
    struct Frame<'a> {
        stmts: &'a [Stmt],
        at: usize,
        names: Vec<(String, bool)>,
        // A loop's body (or step): it comes around.
        round: bool,
        // A block inside an expression (a `match` arm, ...): the rest of
        // the expression may read the variable.
        in_expr: bool,
    }
    fn check(name: &str, span: Span, stack: &[Frame], out: &mut Vec<Warning>) {
        let Some(d) = stack.iter().rposition(|f| f.names.iter().any(|(n, _)| n == name)) else { return };
        if !stack[d].names.iter().rev().find(|(n, _)| n == name).is_some_and(|(_, ok)| *ok) {
            return;
        }
        if stack[d + 1..].iter().any(|f| f.round || f.in_expr) {
            return;
        }
        if stack[d..].iter().any(|f| f.stmts[f.at + 1..].iter().any(|s| reads_var(s, name))) {
            return;
        }
        out.push(Warning::new(Lint::LostChange, format!("`{name}` is a copy and nothing reads it after this, so the change is lost"), span));
    }
    fn exprs<'a>(e: &'a Expr, top: bool, stack: &mut Vec<Frame<'a>>, out: &mut Vec<Warning>) {
        match &e.kind {
            ExprKind::Lambda(l) | ExprKind::SpawnBlock(_, l, _) => {
                let names = l.params.iter().map(|(n, _, _)| (n.clone(), true)).collect();
                walk(&l.body, names, false, false, &mut Vec::new(), out);
                return;
            }
            ExprKind::Match(_, arms) => {
                for arm in arms {
                    if let ArmBody::Block(b) = &arm.body {
                        let names = arm.pattern.names().into_iter().map(|(n, _)| (n.to_string(), true)).collect();
                        walk(b, names, false, !top, stack, out);
                    }
                }
            }
            ExprKind::For(f) => {
                if let ForBody::Each(b) = &f.body {
                    let names = f.sources.iter().flat_map(|s| s.pattern.names()).map(|(n, _)| (n.to_string(), true)).collect();
                    walk(b, names, true, !top, stack, out);
                }
            }
            _ => {}
        }
        for c in e.children() {
            exprs(c, false, stack, out);
        }
    }
    fn walk<'a>(stmts: &'a [Stmt], mut names: Vec<(String, bool)>, round: bool, in_expr: bool, stack: &mut Vec<Frame<'a>>, out: &mut Vec<Warning>) {
        for s in stmts {
            match s {
                Stmt::Let { name, .. } => names.push((name.clone(), true)),
                Stmt::LetPattern { pattern, .. } | Stmt::Assert { pattern: Some(pattern), .. } => names.extend(pattern.names().into_iter().map(|(n, _)| (n.to_string(), true))),
                _ => {}
            }
        }
        stack.push(Frame { stmts, at: 0, names, round, in_expr });
        for (i, s) in stmts.iter().enumerate() {
            stack.last_mut().unwrap().at = i;
            match s {
                Stmt::Assign { name, span, path: true, .. } => check(name, *span, stack, out),
                Stmt::If { then_body, else_body, .. } => {
                    walk(then_body, vec![], false, false, stack, out);
                    if let Some(b) = else_body {
                        walk(b, vec![], false, false, stack, out);
                    }
                }
                Stmt::IfLet { pattern, then_body, else_body, .. } => {
                    walk(then_body, pattern.names().into_iter().map(|(n, _)| (n.to_string(), true)).collect(), false, false, stack, out);
                    if let Some(b) = else_body {
                        walk(b, vec![], false, false, stack, out);
                    }
                }
                Stmt::LetPattern { else_body: Some(b), .. } => walk(b, vec![], false, false, stack, out),
                Stmt::While { pattern, init, body, step, .. } => {
                    let mut counters: Vec<(String, bool)> = init
                        .iter()
                        .filter_map(|s| match s {
                            Stmt::Let { name, .. } => Some((name.clone(), false)),
                            _ => None,
                        })
                        .collect();
                    let mut own = counters.clone();
                    own.extend(pattern.iter().flat_map(|p| p.names()).map(|(n, _)| (n.to_string(), true)));
                    walk(body, own, true, false, stack, out);
                    counters.shrink_to_fit();
                    walk(step, counters, true, false, stack, out);
                }
                _ => {}
            }
            let top = matches!(s, Stmt::Expr { .. });
            for e in s.exprs() {
                exprs(e, top, stack, out);
            }
        }
        stack.pop();
    }
    walk(body, names, false, false, &mut Vec::new(), out);
}

/// Whether a value of type `t` can go into a string with `${...}`.
fn printable(t: &Type, span: Span) -> Result<()> {
    let atomic = |m: &Type| matches!(m, Type::Atom | Type::AtomLit(_) | Type::Bool);
    match t {
        Type::String | Type::Int | Type::Int64 | Type::Float | Type::Bool | Type::Atom | Type::AtomLit(_) => Ok(()),
        t if t.is_kind("atom") => Ok(()),
        t if is_atom(t) => Ok(()),
        Type::Union(ms) if ms.iter().all(atomic) => Ok(()),
        t if number_union(t) => Ok(()),
        Type::Union(ms) => {
            let option = ms.contains(&Type::AtomLit("none".into()))
                && ms.iter().any(|m| matches!(m, Type::Tuple(ts) if ts.len() == 2 && ts[0] == Type::AtomLit("ok".into())));
            let hint = if option {
                "take the value out first, as in `${Option.unwrap_or(x, 0)}`, or use `match`"
            } else {
                "use `match` to pick a text for each case"
            };
            Err(CompileError::new(format!("`${{...}}` cannot put a `{t}` into a string: {hint}"), span))
        }
        Type::Struct(n, _) if crate::codegen::extern_struct(n).is_some() => Err(CompileError::new(
            format!("`${{...}}` cannot put a `{t}` into a string: put in its fields (`${{value.field}}`), or the text a function of its module gives"),
            span,
        )),
        Type::Struct(..) => Err(CompileError::new(
            format!("`${{...}}` cannot put a `{t}` into a string: it calls no function by itself; write `${{value.to_string()}}` (with a `to_string` of your own, which goes in without a call if it is an `@Operator.cast(implicit: true)`)"),
            span,
        )),
        t if *t == crate::html::html_type() => Err(CompileError::new(
            "`${...}` cannot put a `Html` into a string, only into another `html\"...\"`; `Html.to_string` gives its text",
            span,
        )),
        _ => Err(CompileError::new(
            format!("`${{...}}` cannot put a `{t}` into a string: it takes `string`, `int`, `int64`, `float`, `bool` and atoms"),
            span,
        )),
    }
}

/// The value of an integer literal (`5`, `-5`).
pub fn literal_value(e: &Expr) -> Option<i128> {
    lit_int(e)
}

fn lit_int(e: &Expr) -> Option<i128> {
    match &e.kind {
        ExprKind::Int(n) => n.parse().ok(),
        ExprKind::Unary(UnOp::Neg, inner) => lit_int(inner).map(|v| -v),
        _ => None,
    }
}

/// Whether `v` fits an integer segment of `bits` bits.
fn fits(v: i128, signed: bool, bits: u32, span: Span) -> Result<()> {
    let (lo, hi) = if bits >= 127 {
        // Larger literals than an i128 are checked at run time.
        (if signed { i128::MIN } else { 0 }, i128::MAX)
    } else if signed {
        (-(1i128 << (bits - 1)), (1i128 << (bits - 1)) - 1)
    } else {
        (0, (1i128 << bits) - 1)
    };
    if v < lo || v > hi {
        let name = format!("{}{bits}", if signed { "i" } else { "u" });
        return Err(CompileError::new(format!("{v} does not fit in `{name}`, which holds {lo} to {hi}"), span));
    }
    Ok(())
}

/// The atom literal types in `t`.
fn atom_lits(t: &Type, out: &mut Vec<String>) {
    match t {
        Type::AtomLit(a) => out.push(a.clone()),
        Type::Union(ms) => ms.iter().for_each(|m| atom_lits(m, out)),
        _ => {}
    }
}

/// `ref<#tag>`: the reference that `monitor` (`#monitor`) or `send_after`
/// (`#timer`) gives.
fn tagged_ref(tag: &str) -> Type {
    Type::tagged("ref", tag)
}

/// Whether the elements of a list or map in `t` are unknown (`[]`).
fn empty_part(t: &Type) -> bool {
    match t {
        Type::List(e) => **e == Type::Void || empty_part(e),
        Type::Map(k, v) => **k == Type::Void || **v == Type::Void || empty_part(k) || empty_part(v),
        Type::Tuple(ts) | Type::Union(ts) => ts.iter().any(empty_part),
        _ => false,
    }
}

/// Whether the unknown type `?` (from a type parameter no argument
/// determines) appears only as a list's element type or a map's key or value
/// type, as for an empty literal.
fn unknown_ok(t: &Type) -> bool {
    match t {
        Type::Void => false,
        Type::List(e) => **e == Type::Void || unknown_ok(e),
        Type::Map(k, v) => (**k == Type::Void || unknown_ok(k)) && (**v == Type::Void || unknown_ok(v)),
        Type::Tuple(ts) | Type::Union(ts) => ts.iter().all(unknown_ok),
        _ => true,
    }
}

/// `{a, b}` is the map `{a: a, b: b}`: an error about it may mean a tuple
/// `(a, b)` was meant. (The parser gives a shorthand key the span of its value.)
fn shorthand_hint(mut err: CompileError, entries: &[(Expr, Expr)]) -> CompileError {
    let names: Vec<&str> = entries
        .iter()
        .filter_map(|(k, v)| match (&k.kind, &v.kind) {
            (ExprKind::Atom(_), ExprKind::Var(n)) if k.span == v.span => Some(n.as_str()),
            _ => None,
        })
        .collect();
    if !names.is_empty() && names.len() == entries.len() {
        let list = names.join(", ");
        let tuple = if names.len() == 1 { format!("({list},)") } else { format!("({list})") };
        err.message = format!("{} (`{{{list}}}` is a map with atom keys; for a tuple write `{tuple}`)", err.message);
    }
    err
}

/// Converts `items` (of types `types`) to one common type and returns it:
/// their common type (numbers mix to float), else the union of their types if
/// it is allowed. With `widen_first`, atom literal types count as `atom` first
/// (`[#a, #b]` is a `list<atom>`).
/// The kinds of JSON value a type is written as, for telling the members
/// of a union apart (`int` and `float` count as different).
fn json_kinds(t: &Type) -> Vec<&'static str> {
    match t {
        Type::Int | Type::Int64 => vec!["integer"],
        Type::Float => vec!["float"],
        Type::Bool => vec!["bool"],
        Type::String | Type::AtomLit(_) if *t != Type::AtomLit("null".into()) => vec!["string"],
        Type::AtomLit(_) => vec!["null"],
        Type::List(_) => vec!["array"],
        Type::Map(..) => vec!["object"],
        Type::Struct(n, _) if n == "Date" || n == "DateTime" => vec!["string"],
        Type::Struct(..) => json_raw(t).map_or(vec!["object"], |raw| json_kinds(&raw)),
        Type::Rec(n, _) if n == "Json.Json" => vec!["null", "bool", "integer", "float", "string", "array", "object"],
        Type::Rec(..) => json_kinds(&t.unfold()),
        Type::Var(v) if bound_of(v).is_some_and(|b| b.number) => vec!["integer", "float"],
        Type::Union(ms) => {
            let mut out: Vec<&str> = Vec::new();
            for m in ms {
                match m {
                    Type::AtomLit(a) if a == "none" => out.push("null"),
                    Type::Tuple(ts) if ts.len() == 2 && ts[0] == Type::AtomLit("ok".into()) => out.extend(json_kinds(&ts[1])),
                    m => out.extend(json_kinds(m)),
                }
            }
            out
        }
        _ => Vec::new(),
    }
}

/// `an` before a word that starts with a vowel (`an atom`), otherwise `a`.
fn a_or_an(word: &str) -> &'static str {
    // (Not `u`: `a User`, `a UUID`.)
    if word.starts_with(['a', 'e', 'i', 'o', 'A', 'E', 'I', 'O']) {
        "an"
    } else {
        "a"
    }
}

/// A part of a JSON description made when the code runs (in a function
/// with `<T: json>` or `<T: number>`): any term.
fn spec_term(kind: ExprKind, span: Span) -> Expr {
    Expr { ty: Some(Type::Var("_".into())), ..Expr::new(kind, span) }
}

/// The type parameter of `<T: json>` that decides which JSON kinds a value
/// of type `t` has, if one does: `T` itself, `Option<T>`, or a recursive
/// type or union that is one of them.
fn json_open(t: &Type, seen: &mut Vec<Type>) -> Option<String> {
    match t {
        Type::Var(v) if bound_of(v).is_some_and(|b| b.number) => None,
        Type::Var(v) => Some(v.clone()),
        Type::Union(ms) => ms.iter().find_map(|m| match m {
            Type::Tuple(ts) if ts.len() == 2 && ts[0] == Type::AtomLit("ok".into()) => json_open(&ts[1], seen),
            m => json_open(m, seen),
        }),
        Type::Rec(n, _) if n == "Json.Json" => None,
        Type::Rec(..) if seen.contains(t) => None,
        Type::Rec(..) => {
            seen.push(t.clone());
            json_open(&t.unfold(), seen)
        }
        Type::Struct(..) if !json_endless(t) => json_open(&json_raw(t)?, seen),
        _ => None,
    }
}

fn kind_name(kind: &str) -> &'static str {
    match kind {
        "integer" => "whole numbers",
        "float" => "numbers with a fraction",
        "bool" => "booleans",
        "string" => "strings",
        "null" => "`null`",
        "array" => "arrays",
        _ => "objects",
    }
}

/// Whether a value of type `got` fits a parameter of type `want`; with
/// `loose`, also after a conversion (`int` to `float`).
/// What the SQL check needs to know about the types of the module being
/// checked.
fn sql_types() -> crate::sql::Types<'static> {
    crate::sql::Types { is_json: &is_json, sql_raw: &sql_raw }
}

/// `Raw` of a struct (that the module being checked can see) that
/// implements the lib's `SqlValue<Raw>`, or of a `SqlValue<Raw>` value.
fn sql_raw(t: &Type) -> Option<Type> {
    match t {
        Type::Struct(s, args) => implemented(s, args, crate::ast::SQL_VALUE).and_then(|a| a.into_iter().next()),
        Type::Interface(i, args) if i == crate::ast::SQL_VALUE => args.first().cloned(),
        _ => None,
    }
}

/// The `Raw` of a struct that implements `JsonValue<Raw>`.
fn json_raw(t: &Type) -> Option<Type> {
    match t {
        Type::Struct(s, args) => implemented(s, args, crate::ast::JSON_VALUE).and_then(|a| a.into_iter().next()),
        _ => None,
    }
}

/// Whether `Json.decode_texts` reads a `t` from one text.
fn one_text(t: &Type) -> bool {
    match t {
        Type::Int | Type::Int64 | Type::Float | Type::Bool | Type::String | Type::AtomLit(_) | Type::Var(_) => true,
        Type::Struct(n, _) if n == "Date" || n == "DateTime" => true,
        // A `JsonValue` whose JSON is made from one text, or may be a string.
        Type::Struct(..) if !json_endless(t) => json_raw(t).is_some_and(|raw| one_text(&raw) || raw.members().contains(&&Type::String)),
        Type::Union(ms) => ms.iter().all(|m| matches!(m, Type::AtomLit(_))),
        _ => false,
    }
}

/// Whether the JSON of such a struct is a value of its own type again
/// (`struct A(): JsonValue<A>`), directly or through others: it never ends.
fn json_endless(t: &Type) -> bool {
    fn go(t: &Type, on_the_way: &mut Vec<Type>) -> bool {
        match t {
            Type::Union(ms) => ms.iter().any(|m| go(m, on_the_way)),
            Type::Tuple(ts) if ts.len() == 2 && ts[0] == Type::AtomLit("ok".into()) => go(&ts[1], on_the_way),
            _ => {
                let Some(raw) = json_raw(t) else { return false };
                // (A generic one may grow each time: `JsonValue<A<list<T>>>`.)
                if on_the_way.contains(t) || on_the_way.len() > 20 {
                    return true;
                }
                on_the_way.push(t.clone());
                let endless = go(&raw, on_the_way);
                on_the_way.pop();
                endless
            }
        }
    }
    go(t, &mut Vec::new())
}

/// Whether `t` is the lib's `Json` (each module has its own copy of the
/// type, as `Shop.Json`) or a type of the same shape.
pub fn is_json(t: &Type) -> bool {
    let json = Type::Rec("Json.Json".into(), Vec::new());
    matches!(t, Type::Rec(..)) && fits_type(&json, t, false) && fits_type(t, &json, false)
}

fn fits_type(want: &Type, got: &Type, loose: bool) -> bool {
    let mut probe = Expr::new(ExprKind::Var("probe@".into()), Span::default());
    probe.ty = Some(got.clone());
    coerce(want, &mut probe, got).is_ok() && (loose || matches!(probe.kind, ExprKind::Var(_)))
}

/// The definition of typed clauses a call with arguments of types `args`
/// takes, for each combination of the members of union arguments: one
/// whose types fit exactly, or else one that fits after converting `int`
/// to `float`. Gives the result type (the union of the definitions'
/// return types) and, when the arguments must be converted, the one
/// definition they convert to.
fn pick_overload(name: &str, overloads: &[(Vec<Type>, Type)], args: &[Type], span: Span) -> Result<(Option<usize>, Type)> {
    let (converted, ret, chosen) = pick_overloads(name, overloads, args, span)?;
    record_pick(name, span, chosen, &ret);
    Ok((converted, ret))
}

/// [`pick_overload`], also giving the definitions taken.
fn pick_overloads(name: &str, overloads: &[(Vec<Type>, Type)], args: &[Type], span: Span) -> Result<(Option<usize>, Type, Vec<usize>)> {
    let mut combos: Vec<Vec<Type>> = vec![Vec::new()];
    for a in args {
        let members = a.members();
        combos = combos.iter().flat_map(|c| members.iter().map(move |m| [c.clone(), vec![m.clone()]].concat())).collect();
        if combos.len() > 256 {
            return Err(CompileError::new(format!("the arguments of this call of `{name}` have too many combinations of types to check: give them narrower types"), span));
        }
    }
    let shown = |ts: &[Type]| ts.iter().map(|t| t.to_string()).collect::<Vec<_>>().join(", ");
    let mut rets: Vec<Type> = Vec::new();
    let mut chosen: Vec<usize> = Vec::new();
    let mut converted = None;
    for combo in &combos {
        let fit = |loose: bool| overloads.iter().position(|(ps, _)| ps.iter().zip(combo).all(|(p, c)| fits_type(p, c, loose)));
        let k = match fit(false) {
            Some(k) => k,
            None => match fit(true) {
                Some(k) if combos.len() == 1 => {
                    converted = Some(k);
                    k
                }
                _ => {
                    let takes: Vec<String> = overloads.iter().map(|(ps, _)| format!("`({})`", shown(ps))).collect();
                    let whole = if combos.len() > 1 { format!(" (for the `({})` among its arguments' types)", shown(combo)) } else { String::new() };
                    return Err(CompileError::new(
                        format!("no definition of `{name}` takes `({})`{whole}: its definitions take {}", shown(combo), takes.join(", ")),
                        span,
                    ));
                }
            },
        };
        if !chosen.contains(&k) {
            chosen.push(k);
        }
        if !rets.contains(&overloads[k].1) {
            rets.push(overloads[k].1.clone());
        }
    }
    chosen.sort();
    let ret = if rets.len() == 1 {
        rets.pop().unwrap()
    } else {
        Type::union(rets.clone()).map_err(|_| {
            CompileError::new(
                format!(
                    "the definitions of `{name}` this call can take return types that cannot be told apart at run time: {}",
                    rets.iter().map(|t| format!("`{t}`")).collect::<Vec<_>>().join(", ")
                ),
                span,
            )
        })?
    };
    Ok((converted, ret, chosen))
}

fn join(items: &mut [&mut Expr], types: &[Type], widen_first: bool) -> Result<Type> {
    if items.is_empty() {
        return Ok(Type::Void);
    }
    let base: Vec<Type> = if widen_first { types.iter().map(Type::widen).collect() } else { types.to_vec() };
    let mut candidates = vec![common_type(&base)];
    // A value of any type among them: `unknown` (it forms no union).
    if types.iter().any(Type::is_unknown) {
        candidates.insert(0, Type::unknown());
    }
    // An interface next to structs that implement it: the interface.
    for t in types.iter().filter(|t| matches!(t, Type::Interface(..))) {
        if !candidates.contains(t) {
            candidates.push(t.clone());
        }
    }
    if let Ok(u) = Type::union(base.clone()) {
        candidates.push(u);
    }
    if widen_first {
        if let Ok(u) = Type::union(types.to_vec()) {
            candidates.push(u);
        }
    }
    let mut first_err = None;
    for c in candidates {
        let mut probes: Vec<Expr> = items.iter().map(|e| (**e).clone()).collect();
        match probes.iter_mut().zip(types).try_for_each(|(p, t)| coerce(&c, p, t)) {
            Ok(()) => {
                for (item, p) in items.iter_mut().zip(probes) {
                    **item = p;
                }
                return Ok(c);
            }
            Err(e) => {
                first_err.get_or_insert(e);
            }
        }
    }
    Err(first_err.unwrap())
}

/// For `value?` on type `t`: the types `?` gives (`void` for `#ok`) and the
/// members it returns.
fn try_split(t: &Type) -> (Vec<Type>, Vec<Type>) {
    let mut ok = Vec::new();
    let mut errors = Vec::new();
    for m in t.members() {
        match m {
            Type::Tuple(items) if items.len() == 2 && items[0] == Type::AtomLit("ok".into()) => ok.push(items[1].clone()),
            Type::AtomLit(a) if a == "ok" => ok.push(Type::Void),
            m => errors.push(m.clone()),
        }
    }
    (ok, errors)
}

/// Whether a `let` pattern takes apart every value of type `t`. A list of the
/// wrong length and a missing map key are run-time errors, not checked here.
fn covers_let(p: &Pattern, t: &Type) -> bool {
    if let Type::Rec(..) = t {
        return covers_let(p, &t.unfold());
    }
    if let Type::Union(ms) = t {
        if !matches!(p, Pattern::Skip | Pattern::Name(..) | Pattern::Typed(..) | Pattern::As(..)) {
            return ms.iter().all(|m| covers_let(p, m));
        }
    }
    match p {
        Pattern::Skip | Pattern::Name(..) => true,
        Pattern::As(p, _, _) => covers_let(p, t),
        Pattern::Or(alts, _) => alts.iter().any(|p| covers_let(p, t)),
        Pattern::Typed(_, want, _) => t == want || list_widens(want, t),
        Pattern::Literal(e) => matches!((&e.kind, t), (ExprKind::Atom(a), Type::AtomLit(b)) if a == b),
        // Binary data may not match: `let bytes[...] = data else { ... };`.
        Pattern::Range(..) | Pattern::Prefix(..) | Pattern::Equal(_) | Pattern::After(_) | Pattern::Bytes(..) => false,
        Pattern::Tuple(items, _) => match t {
            Type::Tuple(ts) => items.len() == ts.len() && items.iter().zip(ts).all(|(p, t)| covers_let(p, t)),
            _ => false,
        },
        Pattern::List(items, rest, _) => match t {
            Type::List(e) => items.iter().all(|p| covers_let(p, e)) && rest.as_deref().is_none_or(|r| covers_let(r, t)),
            _ => false,
        },
        Pattern::Map(entries, rest, _) => match t {
            Type::Map(_, v) => entries.iter().all(|(_, p)| covers_let(p, v)) && rest.as_deref().is_none_or(|r| covers_let(r, t)),
            _ => false,
        },
        Pattern::Struct(name, fields, _) => match t {
            Type::Struct(n, args) if n == name => fields.iter().zip(struct_fields(n, args)).all(|((_, p), ft)| covers_let(p, &ft)),
            _ => false,
        },
    }
}

/// Guards run on the BEAM as guard expressions, which cannot call functions.
fn guard_safe(e: &Expr) -> Result<()> {
    let bad = |what: &str| {
        Err(CompileError::new(
            format!("a guard cannot use {what}: guards may only compare, compute and read map keys; compute the value before the `match`, or test it inside the arm"),
            e.span,
        ))
    };
    match &e.kind {
        ExprKind::ExternCall(c) if c.module == "erlang" && GUARD_FUNCTIONS.iter().any(|g| g.2 == c.function) => {}
        ExprKind::ExternCall(c) if c.module == crate::codegen::NUM_MODULE => {
            return bad("arithmetic on a `T` of `<T: number>`, or `==` with a literal (they depend on what `T` is when the program runs); `<`, `>` and the like are fine");
        }
        // Those the BEAM has no one operator for.
        ExprKind::Binary(BinOp::Div, ..) if e.ty.as_ref().is_some_and(number_union) => return bad("`/` of an `int | float`"),
        ExprKind::Binary(BinOp::Add | BinOp::Sub | BinOp::Mul, ..) | ExprKind::Unary(UnOp::Neg, _) if e.ty.as_ref().is_some_and(|t| number_union(t) && has_int64(t)) => {
            return bad("arithmetic on an `int64 | float`")
        }
        ExprKind::Cast(Type::Int, x) if x.ty.as_ref().is_some_and(number_union) => return bad("a cast of an `int | float` to `int`"),
        ExprKind::Call(..) | ExprKind::RemoteCall(..) | ExprKind::ExternCall(_) => {
            return Err(CompileError::new(
                "a guard can only call the built-in functions the BEAM allows in guards: List.length, Map.size, \
                 Map.has_key, Int.abs, Int.min, Int.max, Float.abs and Bytes.size; compute other values before the `match`, \
                 or test them inside the arm",
                e.span,
            ))
        }
        ExprKind::ListConcat(..) => return bad("`[...a, ...b]`"),
        ExprKind::MapUpdate(..) | ExprKind::MapMerge(..) => return bad("`{...m}`"),
        // (`a ?? b` is a `match` by now.)
        ExprKind::Match(_, arms) if arms.iter().any(|a| a.pattern.names().iter().any(|(n, _)| *n == crate::ast::DEFAULT_VALUE)) => return bad("`??`"),
        ExprKind::Match(..) => return bad("`match` or `receive`"),
        ExprKind::Cond(..) => return bad("`c ? a : b`"),
        ExprKind::Default(..) => return bad("`??`"),
        ExprKind::Spawn(..) | ExprKind::SpawnBlock(..) => return bad("`spawn`"),
        ExprKind::Apply(..) | ExprKind::Lambda(_) => return bad("function values"),
        ExprKind::Try(_) => return bad("`?`"),
        ExprKind::TryCatch(_) | ExprKind::Raise(_) => return bad("`try` or `raise`"),
        ExprKind::Template(_) => return bad("`${...}` in a string"),
        ExprKind::StructLit(..) => return bad("a new struct"),
        ExprKind::Cast(Type::Int64, _) => return bad("a cast to `int64`"),
        // A number is checked against its segment's size, which a guard cannot do.
        ExprKind::Bytes(segs) if segs.iter().any(|s| matches!(s.kind, SegKind::Int { .. }) && lit_int(&s.value).is_none()) => {
            return bad("an integer segment of `bytes[...]` that is not a literal")
        }
        _ => {}
    }
    e.children().into_iter().try_for_each(guard_safe)
}

/// A pattern as the coverage check sees it.
#[derive(Debug, Clone, PartialEq)]
enum P {
    Any,
    Typed(Type),
    /// A literal: `i:5`, `f:1.5`, `s:tea`, `a:ok` (`a:true` for `true`).
    Lit(String),
    Tuple(Vec<P>),
    Nil,
    Cons(Box<P>, Box<P>),
    /// A map, range or string prefix pattern: matches some values of the kind
    /// (by `tag`: 0 number, 3 string, 6 map, 9 any, 12 bytes), never all of
    /// them. Which ones only matters to [`never_useful`].
    Some(u8, Part),
    /// `p1 | p2`.
    Or(Vec<P>),
    /// `User(...)`: the struct's full name and a pattern for each field.
    Struct(String, Vec<P>),
}

/// The values a [`P::Some`] matches, as far as they are compared.
#[derive(Debug, Clone, PartialEq)]
enum Part {
    /// Not known: covers nothing, and only `_` covers it.
    Other,
    /// `1..9`, both ends included.
    Range(Num, Num),
    /// `"user:" + id`
    Prefix(String),
    /// `{tea: 1, [key]: _}`: the keys, each different, and their patterns.
    Map(Vec<(String, P)>),
    /// `bytes[...]`: each segment.
    Bytes(Vec<BytesPart>),
    /// `==id`: the variable's name.
    Equal(String),
}

/// A number written in a pattern.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Num {
    Int(i128),
    Float(f64),
}

impl Num {
    /// Of the text after `i:` or `f:` in a [`lit_key`].
    fn read(text: &str) -> Option<Num> {
        text.parse().map(Num::Int).ok().or_else(|| text.parse().ok().filter(|n: &f64| n.is_finite()).map(Num::Float))
    }

    /// As a float, unless that would be another number.
    fn float(self) -> Option<f64> {
        match self {
            Num::Int(n) => (n.unsigned_abs() <= 1 << 53).then_some(n as f64),
            Num::Float(n) => Some(n),
        }
    }
}

/// A segment of a `bytes[...]` pattern: its kind and size, and the value it
/// must have (`None`: any).
#[derive(Debug, Clone, PartialEq)]
enum BytesPart {
    Rest,
    One(String, Option<i128>),
}

/// The segments of a `bytes[...]` pattern, texts byte by byte; `None` if one
/// cannot be compared.
fn bytes_parts(segs: &[Segment<Pattern>]) -> Option<Vec<BytesPart>> {
    let byte = |b: i128| BytesPart::One(format!("{:?}", SegKind::Int { signed: false, bits: 8, little: false }), Some(b));
    let mut out = Vec::new();
    // The names bound so far, for sizes: the same name may stand elsewhere in
    // another pattern.
    let mut names: Vec<(&str, usize)> = Vec::new();
    for seg in segs {
        let value = match (&seg.kind, &seg.value) {
            (SegKind::Text, Pattern::Literal(Expr { kind: ExprKind::Str(text), .. })) => {
                out.extend(text.bytes().map(|b| byte(b.into())));
                continue;
            }
            (SegKind::Byte | SegKind::Int { .. }, Pattern::Literal(e)) => Some(lit_int(e)?),
            (_, Pattern::Name(n, _)) => {
                names.push((n, out.len()));
                None
            }
            (_, Pattern::Skip) => None,
            _ => return None,
        };
        out.push(match &seg.kind {
            SegKind::Byte => byte(value?),
            SegKind::Rest => BytesPart::Rest,
            SegKind::Int { .. } | SegKind::Float { .. } => BytesPart::One(format!("{:?}", seg.kind), value),
            SegKind::Bytes(Some(size)) => {
                let size = match &size.kind {
                    // (Not the name this segment binds itself.)
                    ExprKind::Var(n) => match names.iter().rev().find(|(m, at)| m == n && *at < out.len()) {
                        Some((_, at)) => format!("segment {at}"),
                        None => format!("variable {n}"),
                    },
                    _ => lit_int(size)?.to_string(),
                };
                BytesPart::One(format!("bytes of {size}"), None)
            }
            SegKind::Bytes(None) | SegKind::Text | SegKind::Raw(_) => return None,
        });
    }
    Some(out)
}

/// What a pattern that matches some values of a kind matches.
fn part_of(p: &Pattern) -> Part {
    let part = match p {
        Pattern::Range(lo, hi, _) => {
            let num = |e: &Expr| Num::read(lit_key(e).get(2..)?);
            num(lo).zip(num(hi)).map(|(lo, hi)| Part::Range(lo, hi))
        }
        Pattern::Prefix(text, rest, _) => (to_p(rest) == P::Any).then(|| Part::Prefix(text.clone())),
        Pattern::Map(entries, rest, _) => {
            let mut keys: Vec<(String, P)> = Vec::new();
            for (k, p) in entries {
                let key = match &k.kind {
                    ExprKind::Var(n) => format!("v:{n}"),
                    _ => lit_key(k),
                };
                if key == "?" || keys.iter().any(|(k, _)| *k == key) {
                    return Part::Other;
                }
                keys.push((key, to_p(p)));
            }
            rest.as_ref().is_none_or(|r| to_p(r) == P::Any).then_some(Part::Map(keys))
        }
        Pattern::Bytes(segs, _) => bytes_parts(segs).map(Part::Bytes),
        Pattern::Equal(Expr { kind: ExprKind::Var(n), .. }) => Some(Part::Equal(n.clone())),
        _ => None,
    };
    part.unwrap_or(Part::Other)
}

fn to_p(p: &Pattern) -> P {
    match p {
        Pattern::Skip | Pattern::Name(..) => P::Any,
        Pattern::As(p, _, _) => to_p(p),
        Pattern::Typed(_, t, _) => P::Typed(t.clone()),
        Pattern::Literal(e) => P::Lit(lit_key(e)),
        Pattern::Tuple(items, _) => P::Tuple(items.iter().map(to_p).collect()),
        Pattern::List(items, rest, _) => {
            let tail = rest.as_deref().map(to_p).unwrap_or(P::Nil);
            items.iter().rev().fold(tail, |t, h| P::Cons(Box::new(to_p(h)), Box::new(t)))
        }
        Pattern::Map(..) => P::Some(6, part_of(p)),
        Pattern::Range(..) => P::Some(0, part_of(p)),
        Pattern::Prefix(..) => P::Some(3, part_of(p)),
        Pattern::Bytes(..) => P::Some(12, part_of(p)),
        Pattern::Equal(_) | Pattern::After(_) => P::Some(9, part_of(p)),
        Pattern::Or(alts, _) => P::Or(alts.iter().map(to_p).collect()),
        Pattern::Struct(name, fields, _) => P::Struct(name.clone(), fields.iter().map(|(_, p)| to_p(p)).collect()),
    }
}

fn lit_key(e: &Expr) -> String {
    match &e.kind {
        ExprKind::Int(n) => format!("i:{n}"),
        ExprKind::Float(n) => format!("f:{n}"),
        ExprKind::Str(s) => format!("s:{s}"),
        ExprKind::Atom(a) => format!("a:{a}"),
        ExprKind::Bool(b) => format!("a:{b}"),
        ExprKind::Unary(UnOp::Neg, inner) => {
            let k = lit_key(inner);
            format!("{}-{}", &k[..2], &k[2..])
        }
        // `1` where a `float` is matched.
        ExprKind::ToFloat(inner) => lit_key(inner).replacen("i:", "f:", 1),
        _ => "?".into(),
    }
}

/// Whether pattern `p` can match a value of the (non-union) type `m`.
fn compatible(p: &P, m: &Type) -> bool {
    if let Type::Rec(..) = m {
        return compatible(p, &m.unfold());
    }
    match p {
        P::Any => true,
        P::Typed(t) => !Type::disjoint(t, m),
        P::Lit(k) => match &k[..2] {
            "i:" => matches!(m, Type::Int | Type::Int64),
            "f:" => *m == Type::Float,
            "s:" => *m == Type::String,
            _ => {
                let a = &k[2..];
                match m {
                    Type::Atom => true,
                    Type::AtomLit(b) => a == b,
                    Type::Bool => a == "true" || a == "false",
                    _ => false,
                }
            }
        },
        P::Tuple(items) => matches!(m, Type::Tuple(ts) if ts.len() == items.len()),
        P::Struct(n, _) => matches!(m, Type::Struct(s, _) if s == n),
        P::Nil | P::Cons(..) => matches!(m, Type::List(_)),
        P::Some(0, _) => matches!(m, Type::Int | Type::Int64 | Type::Float),
        P::Some(3, _) => *m == Type::String,
        P::Some(12, _) => *m == Type::Bytes,
        P::Some(9, _) => true,
        P::Some(..) => matches!(m, Type::Map(..)),
        P::Or(alts) => alts.iter().any(|p| compatible(p, m)),
    }
}

/// A value no arm matches, for error messages.
#[derive(Debug, Clone)]
enum W {
    Any,
    TypeAny(Type),
    Lit(String),
    Tuple(Vec<W>),
    Nil,
    Cons(Box<W>, Box<W>),
    Struct(String, Vec<W>),
}

impl std::fmt::Display for W {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            W::Any => f.write_str("_"),
            W::TypeAny(t) => write!(f, "_: {t}"),
            W::Lit(k) => match &k[..2] {
                "s:" => write!(f, "{:?}", &k[2..]),
                "a:" if &k[2..] == "true" || &k[2..] == "false" => f.write_str(&k[2..]),
                "a:" => write!(f, "#{}", atom_text(&k[2..])),
                _ => f.write_str(&k[2..]),
            },
            W::Tuple(items) if items.len() == 1 => write!(f, "({},)", items[0]),
            W::Tuple(items) => {
                let items: Vec<String> = items.iter().map(|w| w.to_string()).collect();
                write!(f, "({})", items.join(", "))
            }
            W::Struct(n, items) => {
                let items: Vec<String> = items.iter().map(|w| w.to_string()).collect();
                write!(f, "{n}({})", items.join(", "))
            }
            W::Nil => f.write_str("[]"),
            W::Cons(..) => {
                let mut items = Vec::new();
                let mut w = self;
                while let W::Cons(h, t) = w {
                    items.push(h.to_string());
                    w = t;
                }
                if !matches!(w, W::Nil) {
                    items.push(format!("...{w}"));
                }
                write!(f, "[{}]", items.join(", "))
            }
        }
    }
}

/// Maranget's usefulness check: a vector of values (one per column, of types
/// `tys`) that `q` matches and no row matches, or `None`. With `q` all `_` it
/// finds a value no arm covers; with an arm's pattern it tells whether the arm
/// can ever run.
///
/// Ranges, prefixes, maps, `bytes[...]` and `==id` cover nothing here, so that
/// a `match` needs a `_` next to them; see [`never_useful`].
fn useful(rows: &[Vec<P>], q: &[P], tys: &[Type]) -> Option<Vec<W>> {
    search(false, rows, q, tys)
}

/// Whether an arm that [`useful`] lets pass can never run after all, once
/// ranges, prefixes, maps, `bytes[...]` and `==id` are compared too (a
/// warning, not an error). When in doubt, it can run.
fn never_useful(rows: &[Vec<P>], p: &P, t: &Type) -> bool {
    search(true, rows, std::slice::from_ref(p), std::slice::from_ref(t)).is_none()
}

/// The kinds of values of an `unknown` that `p` matches some of; none if
/// that cannot be told.
fn kinds_of_unknown(p: &P) -> Vec<Type> {
    let any = Type::unknown;
    match p {
        P::Typed(t) => t.members(),
        P::Lit(k) => vec![match &k[..2] {
            "i:" => Type::Int,
            "f:" => Type::Float,
            "s:" => Type::String,
            _ => Type::AtomLit(k[2..].to_string()),
        }],
        P::Tuple(items) => vec![Type::Tuple(vec![any(); items.len()])],
        P::Nil | P::Cons(..) => vec![Type::List(Box::new(any()))],
        P::Struct(n, _) => vec![Type::Struct(n.clone(), Vec::new())],
        P::Some(0, _) => vec![Type::Int, Type::Float],
        P::Some(6, _) => vec![Type::map(any(), any())],
        P::Some(12, _) => vec![Type::Bytes],
        P::Any | P::Some(..) | P::Or(_) => Vec::new(),
    }
}

/// An arm's pattern `p` for an `unknown`, for the values of kind `t` only.
fn of_kind(p: &P, t: &Type) -> Option<P> {
    match p {
        P::Typed(want) => {
            let whole = want.members().iter().any(|w| match (w, t) {
                (Type::Atom, Type::AtomLit(_) | Type::Bool) => true,
                (Type::Bool, Type::AtomLit(a)) => a == "true" || a == "false",
                _ => w == t,
            });
            whole.then_some(P::Any)
        }
        p => compatible(p, t).then(|| p.clone()),
    }
}

/// The numbers to try for the range `lo..hi` of type `t` (`int`, `int64` or
/// `float`): one between any two places where a row's pattern starts or
/// ends, so that the rows cover the range if they match each of these.
fn samples(lo: Num, hi: Num, rows: &[Vec<P>], t: &Type) -> Option<Vec<Num>> {
    let ends = rows.iter().filter_map(|r| match &r[0] {
        P::Some(0, Part::Range(a, b)) => Some((*a, *b)),
        P::Lit(k) => Num::read(&k[2..]).map(|n| (n, n)),
        _ => None,
    });
    if *t == Type::Float {
        let (lo, hi) = (lo.float()?, hi.float()?);
        let mut at = vec![lo, hi];
        for (a, b) in ends {
            at.extend([a.float()?, b.float()?].into_iter().filter(|n| lo < *n && *n < hi));
        }
        at.sort_by(f64::total_cmp);
        at.dedup();
        let between: Vec<f64> = at.windows(2).map(|w| w[0] + (w[1] - w[0]) / 2.0).collect();
        return Some(at.into_iter().chain(between).map(Num::Float).collect());
    }
    let whole = |n: Num, up: bool| match n {
        Num::Int(n) => Some(n),
        Num::Float(n) => (n.abs() < 1e30).then(|| if up { n.ceil() } else { n.floor() } as i128),
    };
    let (lo, hi) = (whole(lo, true)?, whole(hi, false)?);
    let mut at = vec![lo];
    for (a, b) in ends {
        at.extend([whole(a, true)?, whole(b, false)?.checked_add(1)?].into_iter().filter(|n| lo < *n && *n <= hi));
    }
    at.sort();
    at.dedup();
    (lo <= hi).then(|| at.into_iter().map(Num::Int).collect())
}

/// Whether `p` matches the number `n`.
fn has_number(p: &P, n: Num) -> bool {
    let order = |a: Num, b: Num| match (a, b) {
        (Num::Int(a), Num::Int(b)) => Some(a.cmp(&b)),
        _ => a.float()?.partial_cmp(&b.float()?),
    };
    match p {
        P::Any => true,
        P::Some(0, Part::Range(lo, hi)) => order(*lo, n).is_some_and(|o| o.is_le()) && order(n, *hi).is_some_and(|o| o.is_le()),
        // (`0.0` and `-0.0` are two values that compare as equal.)
        P::Lit(k) => Num::read(&k[2..]).is_some_and(|m| order(m, n).is_some_and(|o| o.is_eq()) && n != Num::Float(0.0)),
        _ => false,
    }
}

/// Whether the `bytes[...]` pattern `row` matches all that `q` matches.
fn covers_bytes(row: &[BytesPart], q: &[BytesPart]) -> bool {
    for (i, r) in row.iter().enumerate() {
        match (r, q.get(i)) {
            (BytesPart::Rest, _) => return true,
            (BytesPart::One(k, want), Some(BytesPart::One(l, value))) if k == l && (want.is_none() || want == value) => {}
            _ => return false,
        }
    }
    row.len() == q.len()
}

/// [`search`] for a `q` that starts with a literal, range, prefix, map,
/// `bytes[...]` or `==id`, comparing it with the rows. The outer `None`: this
/// says nothing about it.
fn search_part(rows: &[Vec<P>], q: &[P], tys: &[Type]) -> Option<Option<Vec<W>>> {
    let any = |p: &P| matches!(p, P::Any | P::Typed(_));
    let rows: Vec<Vec<P>> = rows
        .iter()
        .map(|r| {
            let mut r = r.clone();
            if any(&r[0]) {
                r[0] = P::Any;
            }
            r
        })
        .collect();
    // The rows whose first pattern matches what `q`'s first one stands for.
    let with = |covers: &dyn Fn(&P) -> bool| {
        let rows2: Vec<Vec<P>> = rows.iter().filter(|r| covers(&r[0])).map(|r| r[1..].to_vec()).collect();
        let w = search(true, &rows2, &q[1..], &tys[1..])?;
        Some(std::iter::once(W::Any).chain(w).collect::<Vec<W>>())
    };
    let t = &tys[0];
    Some(match &q[0] {
        P::Lit(k) if matches!(t, Type::Int | Type::Int64 | Type::Float) => {
            let n = Num::read(&k[2..])?;
            with(&|p| *p == q[0] || has_number(p, n))
        }
        P::Lit(k) if *t == Type::String => with(&|p| match p {
            P::Some(3, Part::Prefix(start)) => k[2..].starts_with(start.as_str()),
            p => *p == P::Any || *p == q[0],
        }),
        P::Some(_, part) => match part {
            Part::Other => return None,
            Part::Range(lo, hi) => samples(*lo, *hi, &rows, t)?.into_iter().find_map(|n| with(&|p| has_number(p, n))),
            Part::Prefix(text) => with(&|p| match p {
                P::Some(3, Part::Prefix(start)) => text.starts_with(start.as_str()),
                p => *p == P::Any,
            }),
            Part::Bytes(segs) => with(&|p| match p {
                P::Some(12, Part::Bytes(row)) => covers_bytes(row, segs),
                p => *p == P::Any,
            }),
            Part::Equal(_) => with(&|p| *p == P::Any || *p == q[0]),
            // A map with only the keys of `q`: a column for each.
            Part::Map(keys) => {
                let Type::Map(_, value) = t else { return None };
                let rows2: Vec<Vec<P>> = rows
                    .iter()
                    .filter_map(|r| {
                        let mut row = match &r[0] {
                            P::Any => vec![P::Any; keys.len()],
                            P::Some(6, Part::Map(has)) if has.iter().all(|(k, _)| keys.iter().any(|(l, _)| k == l)) => {
                                keys.iter().map(|(k, _)| has.iter().find(|(l, _)| k == l).map_or(P::Any, |(_, p)| p.clone())).collect()
                            }
                            _ => return None,
                        };
                        row.extend_from_slice(&r[1..]);
                        Some(row)
                    })
                    .collect();
                let q2: Vec<P> = keys.iter().map(|(_, p)| p.clone()).chain(q[1..].iter().cloned()).collect();
                let tys2: Vec<Type> = keys.iter().map(|_| (**value).clone()).chain(tys[1..].iter().cloned()).collect();
                search(true, &rows2, &q2, &tys2).map(|w| std::iter::once(W::Any).chain(w.into_iter().skip(keys.len())).collect())
            }
        },
        _ => return None,
    })
}

/// [`useful`]; `fine`: for [`never_useful`].
fn search(fine: bool, rows: &[Vec<P>], q: &[P], tys: &[Type]) -> Option<Vec<W>> {
    if q.is_empty() {
        return rows.is_empty().then(Vec::new);
    }
    // `p1 | p2` in the first column: a row for each alternative; a `q` that
    // is useful if any alternative is.
    if rows.iter().any(|r| matches!(r[0], P::Or(_))) {
        let rows2: Vec<Vec<P>> = rows
            .iter()
            .flat_map(|r| match &r[0] {
                P::Or(alts) => alts.iter().map(|a| [vec![a.clone()], r[1..].to_vec()].concat()).collect(),
                _ => vec![r.clone()],
            })
            .collect();
        return search(fine, &rows2, q, tys);
    }
    if let P::Or(alts) = &q[0] {
        return alts.iter().find_map(|a| search(fine, rows, &[vec![a.clone()], q[1..].to_vec()].concat(), tys));
    }
    if let Type::Rec(..) = &tys[0] {
        // Nothing looks inside: no need to open it (which never ends).
        if q[0] == P::Any && rows.iter().all(|r| r[0] == P::Any) {
            let rows2: Vec<Vec<P>> = rows.iter().map(|r| r[1..].to_vec()).collect();
            let w = search(fine, &rows2, &q[1..], &tys[1..])?;
            return Some(std::iter::once(W::Any).chain(w).collect());
        }
        let mut tys2 = tys.to_vec();
        tys2[0] = tys[0].unfold();
        return search(fine, rows, q, &tys2);
    }
    let t = &tys[0];
    if let Type::Union(_) = t {
        // A recursive member opens into its own members.
        for m in &t.members() {
            if !compatible(&q[0], m) {
                continue;
            }
            let rows2: Vec<Vec<P>> = rows.iter().filter(|r| compatible(&r[0], m)).cloned().collect();
            let mut tys2 = tys.to_vec();
            tys2[0] = m.clone();
            if let Some(mut w) = search(fine, &rows2, q, &tys2) {
                if matches!(w[0], W::Any) {
                    w[0] = W::TypeAny(m.clone());
                }
                return Some(w);
            }
        }
        return None;
    }
    let rest_of = |r: &[P]| r[1..].to_vec();
    // An `unknown`: only `_` (or a name) covers every value; another
    // pattern matches some, and is covered by the same pattern before it
    // (two map, range, prefix or `bytes[...]` patterns are not compared).
    if t.is_unknown() {
        let kinds = if fine { kinds_of_unknown(&q[0]) } else { Vec::new() };
        if !kinds.is_empty() {
            return kinds.iter().find_map(|kind| {
                let rows2: Vec<Vec<P>> = rows.iter().filter_map(|r| Some([vec![of_kind(&r[0], kind)?], r[1..].to_vec()].concat())).collect();
                let mut tys2 = tys.to_vec();
                tys2[0] = kind.clone();
                search(fine, &rows2, q, &tys2)
            });
        }
        let rows2: Vec<Vec<P>> = rows.iter().filter(|r| r[0] == P::Any || (r[0] == q[0] && !matches!(q[0], P::Some(..)))).map(|r| rest_of(r)).collect();
        let w = search(fine, &rows2, &q[1..], &tys[1..])?;
        return Some(std::iter::once(W::Any).chain(w).collect());
    }
    // An interface: the structs that implement it are not all known, so
    // only `_` covers the ones no row names.
    if let Type::Interface(..) = t {
        let pick = |p: &P| -> Option<(String, Type)> {
            match p {
                P::Typed(st @ Type::Struct(n, _)) => Some((n.clone(), st.clone())),
                P::Struct(n, _) => Some((n.clone(), Type::Struct(n.clone(), Vec::new()))),
                _ => None,
            }
        };
        // `other: Money` on a `Money` is `_`.
        let whole = |p: &P| *p == P::Any || matches!(p, P::Typed(Type::Interface(..)));
        let any_first = |r: &Vec<P>| {
            let mut r = r.clone();
            if whole(&r[0]) {
                r[0] = P::Any;
            }
            r
        };
        let rows: Vec<Vec<P>> = rows.iter().map(any_first).collect();
        let rows = &rows[..];
        let q = &any_first(&q.to_vec())[..];
        return match pick(&q[0]) {
            Some((n, st)) => {
                let rows2: Vec<Vec<P>> = rows.iter().filter(|r| r[0] == P::Any || pick(&r[0]).is_some_and(|(m, _)| m == n)).cloned().collect();
                let mut tys2 = tys.to_vec();
                tys2[0] = st;
                search(fine, &rows2, q, &tys2)
            }
            None => {
                let rows2: Vec<Vec<P>> = rows.iter().filter(|r| r[0] == P::Any).map(|r| rest_of(r)).collect();
                let w = search(fine, &rows2, &q[1..], &tys[1..])?;
                Some(std::iter::once(W::TypeAny(t.clone())).chain(w).collect())
            }
        };
    }
    let norm = |p: &P| match p {
        P::Typed(_) => P::Any,
        p => p.clone(),
    };
    // Rows whose first pattern is `_` (or covers the whole column type), without it.
    let defaults = |rows: &[Vec<P>]| -> Vec<Vec<P>> { rows.iter().filter(|r| norm(&r[0]) == P::Any).map(|r| rest_of(r)).collect() };
    let head = norm(&q[0]);
    if fine {
        if let Some(found) = search_part(rows, q, tys) {
            return found;
        }
    }
    // `[k]` (equal to a value) matches some values of any type, never all:
    // like `_` for the arm itself, and covering nothing for the arms after.
    if let P::Some(..) = head {
        let w = search(fine, &defaults(rows), &q[1..], &tys[1..])?;
        return Some(std::iter::once(W::Any).chain(w).collect());
    }
    match t {
        Type::Tuple(ts) => {
            let n = ts.len();
            if head == P::Any && rows.iter().all(|r| norm(&r[0]) == P::Any) {
                let w = search(fine, &defaults(rows), &q[1..], &tys[1..])?;
                return Some(std::iter::once(W::Tuple(vec![W::Any; n])).chain(w).collect());
            }
            let spec = |p: &P| match norm(p) {
                P::Any => Some(vec![P::Any; n]),
                P::Tuple(items) => Some(items),
                _ => None,
            };
            let rows2: Vec<Vec<P>> = rows
                .iter()
                .filter_map(|r| {
                    spec(&r[0]).map(|mut v| {
                        v.extend_from_slice(&r[1..]);
                        v
                    })
                })
                .collect();
            let mut q2 = spec(&q[0])?;
            q2.extend_from_slice(&q[1..]);
            let mut tys2 = ts.clone();
            tys2.extend_from_slice(&tys[1..]);
            let w = search(fine, &rows2, &q2, &tys2)?;
            let (items, rest) = w.split_at(n);
            Some(std::iter::once(W::Tuple(items.to_vec())).chain(rest.iter().cloned()).collect())
        }
        Type::Struct(n, args) => {
            let ts = struct_fields(n, args);
            let k = ts.len();
            let short = n.rsplit('.').next().unwrap_or(n).to_string();
            // Nothing looks inside: the fields need no expanding (which would
            // never end for a struct that holds itself).
            if head == P::Any && rows.iter().all(|r| norm(&r[0]) == P::Any) {
                let w = search(fine, &defaults(rows), &q[1..], &tys[1..])?;
                return Some(std::iter::once(W::Struct(short, vec![W::Any; k])).chain(w).collect());
            }
            let spec = |p: &P| match norm(p) {
                P::Any => Some(vec![P::Any; k]),
                P::Struct(_, items) => Some(items),
                _ => None,
            };
            let rows2: Vec<Vec<P>> = rows
                .iter()
                .filter_map(|r| {
                    spec(&r[0]).map(|mut v| {
                        v.extend_from_slice(&r[1..]);
                        v
                    })
                })
                .collect();
            let mut q2 = spec(&q[0])?;
            q2.extend_from_slice(&q[1..]);
            let mut tys2 = ts.clone();
            tys2.extend_from_slice(&tys[1..]);
            let w = search(fine, &rows2, &q2, &tys2)?;
            let (items, rest) = w.split_at(k);
            Some(std::iter::once(W::Struct(short, items.to_vec())).chain(rest.iter().cloned()).collect())
        }
        Type::List(elem) => {
            let try_nil = || {
                let rows2: Vec<Vec<P>> = rows.iter().filter(|r| matches!(norm(&r[0]), P::Any | P::Nil)).map(|r| rest_of(r)).collect();
                let w = search(fine, &rows2, &q[1..], &tys[1..])?;
                Some(std::iter::once(W::Nil).chain(w).collect::<Vec<W>>())
            };
            let try_cons = |qh: P, qt: P| {
                let spec = |p: &P| match norm(p) {
                    P::Any => Some(vec![P::Any, P::Any]),
                    P::Cons(h, t) => Some(vec![*h, *t]),
                    _ => None,
                };
                let rows2: Vec<Vec<P>> = rows
                    .iter()
                    .filter_map(|r| {
                        spec(&r[0]).map(|mut v| {
                            v.extend_from_slice(&r[1..]);
                            v
                        })
                    })
                    .collect();
                let mut q2 = vec![qh, qt];
                q2.extend_from_slice(&q[1..]);
                let mut tys2 = vec![(**elem).clone(), t.clone()];
                tys2.extend_from_slice(&tys[1..]);
                let w = search(fine, &rows2, &q2, &tys2)?;
                let cons = W::Cons(Box::new(w[0].clone()), Box::new(w[1].clone()));
                Some(std::iter::once(cons).chain(w[2..].iter().cloned()).collect::<Vec<W>>())
            };
            match head {
                P::Nil => try_nil(),
                P::Cons(h, tl) => try_cons(*h, *tl),
                _ => {
                    // Split on `[]` and `[_, ...]` only if the rows use both;
                    // otherwise the rows that match any list decide (this
                    // also keeps the recursion on the tail finite).
                    let has = |want_nil: bool| {
                        rows.iter().any(|r| match norm(&r[0]) {
                            P::Nil => want_nil,
                            P::Cons(..) => !want_nil,
                            _ => false,
                        })
                    };
                    if has(true) && has(false) {
                        try_nil().or_else(|| try_cons(P::Any, P::Any))
                    } else {
                        let w = search(fine, &defaults(rows), &q[1..], &tys[1..])?;
                        let missing = if has(true) { W::Cons(Box::new(W::Any), Box::new(W::Any)) } else if has(false) { W::Nil } else { W::Any };
                        Some(std::iter::once(missing).chain(w).collect())
                    }
                }
            }
        }
        Type::Bool | Type::AtomLit(_) => {
            let ctors: Vec<String> = match t {
                Type::Bool => vec!["a:false".into(), "a:true".into()],
                Type::AtomLit(a) => vec![format!("a:{a}")],
                _ => unreachable!(),
            };
            for c in ctors {
                if !matches!(&head, P::Any) && head != P::Lit(c.clone()) {
                    continue;
                }
                let rows2: Vec<Vec<P>> = rows
                    .iter()
                    .filter(|r| matches!(norm(&r[0]), P::Any) || norm(&r[0]) == P::Lit(c.clone()))
                    .map(|r| rest_of(r))
                    .collect();
                if let Some(w) = search(fine, &rows2, &q[1..], &tys[1..]) {
                    return Some(std::iter::once(W::Lit(c)).chain(w).collect());
                }
            }
            None
        }
        // Numbers, strings, atoms and maps: no list of literals covers them all.
        _ => match head {
            P::Lit(k) => {
                let rows2: Vec<Vec<P>> = rows
                    .iter()
                    .filter(|r| matches!(norm(&r[0]), P::Any) || norm(&r[0]) == P::Lit(k.clone()))
                    .map(|r| rest_of(r))
                    .collect();
                let w = search(fine, &rows2, &q[1..], &tys[1..])?;
                Some(std::iter::once(W::Lit(k)).chain(w).collect())
            }
            _ => {
                let w = search(fine, &defaults(rows), &q[1..], &tys[1..])?;
                Some(std::iter::once(W::Any).chain(w).collect())
            }
        },
    }
}

/// "module `m` has no function `f`"; an extern struct `m` has none.
fn no_function(m: &str, f: &str, iface: &Interface, span: Span) -> CompileError {
    if let Some(tag) = iface.get(STRUCT).and_then(extern_tag).filter(|_| !iface.keys().any(|k| k != STRUCT)) {
        let elixir = tag.strip_prefix("Elixir.").unwrap_or(tag);
        return CompileError::new(
            format!("`{m}` is an extern struct, with no functions of its own: declare `{f}` in the extern block of `{elixir}` and call it by the block's name"),
            span,
        );
    }
    if m == "Math" && f == "pi" {
        return CompileError::new("module `Math` has no function `pi`: it is a constant, `Math.PI`", span);
    }
    CompileError::new(format!("module `{m}` has no function `{f}`"), span)
}

/// A struct value whose declaration this module does not see (a struct
/// its file alone names, reached through other declarations).
fn unknown_struct(s: &str, span: Span) -> CompileError {
    CompileError::new(format!("the fields of struct `{s}` are not known here: its declaration is not visible from this file"), span)
}

/// "struct `User` has no field `x`", with the fields it has.
fn no_field(s: &str, f: &str, fields: &[StructField]) -> String {
    let names: Vec<String> = fields.iter().map(|f| format!("`{}`", f.name)).collect();
    if crate::codegen::extern_struct(s).is_some() {
        let listed = if names.is_empty() { "none".to_string() } else { names.join(", ") };
        return format!("extern struct `{s}` lists no field `{f}` (it lists: {listed}): add `{f}: <type>` to its declaration in the extern block to use it");
    }
    format!("struct `{s}` has no field or function `{f}` (its fields: {})", names.join(", "))
}

/// A field's type in a struct value of type arguments `args`.
fn field_type(sig: &Sig, field: &StructField, args: &[Type], span: Span) -> Result<Type> {
    field
        .ty
        .subst(&|n| sig.type_params.iter().position(|p| p == n).and_then(|i| args.get(i).cloned()))
        .map_err(|m| CompileError::new(m, span))
}

/// See `FnCtx::unify`.
fn common_type(types: &[Type]) -> Type {
    let known: Vec<&Type> = types.iter().filter(|t| !has_unknown(t)).collect();
    if known.is_empty() {
        types.first().cloned().unwrap_or(Type::Void)
    } else if known.iter().all(|t| numeric(t)) && known.iter().any(|t| **t == Type::Float) {
        Type::Float
    } else if known.iter().all(|t| matches!(t, Type::Int | Type::Int64)) && known.iter().any(|t| **t == Type::Int) {
        Type::Int
    } else if known.iter().any(|t| *t != known[0])
        && known.iter().any(|t| t.is_kind("atom"))
        && known.iter().all(|t| **t == Type::Atom || list_widens(&Type::Atom, t))
    {
        // An `atom<#node>` next to an `atom` or an `atom<#table>`.
        Type::Atom
    } else {
        known[0].clone()
    }
}

fn numeric(t: &Type) -> bool {
    matches!(t, Type::Int | Type::Int64 | Type::Float) || number_var(t).is_some()
}

/// `int | float`, `int64 | float`: a union of number types.
pub fn number_union(t: &Type) -> bool {
    matches!(t, Type::Union(ms) if ms.iter().all(|m| matches!(m, Type::Int | Type::Int64 | Type::Float)))
}

/// Whether integers of the number type `t` are `int64`s.
pub fn has_int64(t: &Type) -> bool {
    t.members().contains(&Type::Int64)
}

/// The type `l op r` gives where one side is an `int | float` and none is a
/// `float` alone (that one makes both sides floats): each pair of members
/// gives what it gives by itself, integers an integer and a float with any
/// number a float. `None`: not an operator of numbers, or no numbers.
fn number_operator(op: BinOp, l: &mut Expr, r: &mut Expr, lt: &Type, rt: &Type, span: Span) -> Result<Option<Type>> {
    let number = |t: &Type| number_union(t) || matches!(t, Type::Int | Type::Int64);
    if !number(lt) || !number(rt) {
        return Ok(None);
    }
    if op == BinOp::Rem {
        let t = if number_union(lt) { lt } else { rt };
        return Err(CompileError::new(format!("`%` is for integers, and a `{t}` may be a `float`: use `match` to take the integer"), span));
    }
    // (`==` too says whether they are the same number: `1` is `1.0`.)
    if matches!(op, BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge | BinOp::Eq | BinOp::Ne) {
        return Ok(Some(Type::Bool));
    }
    if !matches!(op, BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div) {
        return Ok(None);
    }
    // (A literal next to an `int64 | float` is an `int64`.)
    let wide = |t: &Type| t.members().contains(&Type::Int);
    let l64 = !wide(lt) || (*lt == Type::Int && !wide(rt) && literal_to_int64(l)?);
    let r64 = !wide(rt) || (*rt == Type::Int && !wide(lt) && literal_to_int64(r)?);
    let integer = if l64 && r64 { Type::Int64 } else { Type::Int };
    Ok(Some(Type::union(vec![Type::Float, integer]).expect("numbers")))
}

/// Whether `t` contains the unknown element type of an empty list literal.
fn has_unknown(t: &Type) -> bool {
    match t {
        Type::List(elem) => **elem == Type::Void || has_unknown(elem),
        Type::Map(k, v) => **k == Type::Void || has_unknown(k) || has_unknown(v),
        Type::Tuple(items) | Type::Union(items) => items.iter().any(has_unknown),
        _ => false,
    }
}

/// Values of type `t` can hold one of a type that `is` says yes to.
fn holds(t: &Type, is: &dyn Fn(&Type) -> bool, fields: &dyn Fn(&str) -> Option<Vec<StructField>>, seen: &mut Vec<Type>) -> bool {
    if is(t) {
        return true;
    }
    match t {
        Type::Tuple(ts) | Type::Union(ts) => ts.iter().any(|t| holds(t, is, fields, seen)),
        Type::Struct(n, ts) => {
            ts.iter().any(|t| holds(t, is, fields, seen)) || fields(n).unwrap_or_default().iter().any(|f| holds(&f.ty, is, fields, seen))
        }
        Type::List(e) => holds(e, is, fields, seen),
        Type::Rec(..) if seen.contains(t) => false,
        Type::Rec(..) => {
            seen.push(t.clone());
            holds(&t.unfold(), is, fields, seen)
        }
        _ => false,
    }
}

/// The `portable` lib functions, as `(module, function)`, whose body is only
/// for the BEAM: any code may be in it, and `crate::rustgen` writes their
/// native copies itself.
pub const NATIVE_COPIES: &[(&str, &str)] = &[("Int", "parse")];

/// Whether the body of `f` of `module` is native code too.
fn native_body(module: &str, f: &Function) -> bool {
    f.pure || (f.portable && !NATIVE_COPIES.contains(&(module, f.name.as_str())))
}

/// The Erlang functions a `portable` lib function can call: native code has
/// a copy of each with the same results.
pub const NATIVE_BUILTINS: &[&str] = &[
    "erlang.length",
    "erlang.error",
    // A stream as its function, and back (lib/Stream.potion).
    "Wrap.element",
    "Unwrap.element",
    "lists.reverse",
    "lists.member",
    "lists.sort",
    "lists.uniq",
    "lists.join",
    "lists.map",
    "lists.filter",
    "lists.foreach",
    "lists.foldl",
    "lists.any",
    "lists.all",
    "lists.flatmap",
    "lists.keysort",
    "erlang.byte_size",
    "string.length",
    "erlang.binary_part",
    "erlang.iolist_to_binary",
    "erlang.integer_to_binary",
    "erlang.float_to_binary",
    "erlang.round",
    "erlang.floor",
    "erlang.ceil",
    "lists.min",
    "lists.max",
    "math.pi",
    "math.sqrt",
    "math.pow",
    "math.exp",
    "math.log",
    "math.log2",
    "math.log10",
    "math.sin",
    "math.cos",
    "math.tan",
    "math.asin",
    "math.acos",
    "math.atan",
    "math.atan2",
    "binary.split",
    "binary.encode_hex",
    "binary.decode_hex",
    "binary.bin_to_list",
    "string.to_integer",
    "string.to_float",
    "unicode.characters_to_binary",
];

/// A function, or a stream, which holds how to make its elements.
fn holds_code(t: &Type) -> bool {
    matches!(t, Type::Fn(..)) || matches!(t, Type::Native(n, _) if n == "stream")
}

/// Does `t` hold the recursive type `name` (`seen`: the ones looked into)?
fn mentions_rec(t: &Type, name: &str, seen: &mut Vec<Type>) -> bool {
    match t {
        // (The lib's recursive types are defined again in each module.)
        Type::Rec(n, _) if n == name || n.rsplit('.').next() == name.rsplit('.').next() => true,
        Type::Rec(..) if seen.contains(t) => false,
        Type::Rec(..) => {
            seen.push(t.clone());
            mentions_rec(&t.unfold(), name, seen)
        }
        Type::Tuple(ts) | Type::Union(ts) => ts.iter().any(|m| mentions_rec(m, name, seen)),
        Type::List(e) => mentions_rec(e, name, seen),
        Type::Map(k, v) => mentions_rec(k, name, seen) || mentions_rec(v, name, seen),
        Type::Struct(_, args) => args.iter().any(|a| mentions_rec(a, name, seen)),
        _ => false,
    }
}

/// Whether pure functions can use values of type `t`. `fields` gives a
/// struct's fields. (A type parameter of a generic function stands for types
/// that a pure caller can use.)
fn pure_type(name: &str, t: &Type, span: Span, fields: &dyn Fn(&str) -> Option<Vec<StructField>>) -> Result<()> {
    // (A return type not known yet is checked once it is.)
    if INFERRING.with(|i| i.get()) && pending_in(t).is_some() {
        return Ok(());
    }
    pure_type_in(name, t, span, fields, &mut Vec::new())
}

/// [`pure_type`]; `seen`: the recursive types looked into already.
fn pure_type_in(name: &str, t: &Type, span: Span, fields: &dyn Fn(&str) -> Option<Vec<StructField>>, seen: &mut Vec<Type>) -> Result<()> {
    let pure_type = |name: &str, t: &Type, span: Span, fields: &dyn Fn(&str) -> Option<Vec<StructField>>| pure_type_in(name, t, span, fields, &mut seen.clone());
    let never = |t: &Type| Err(CompileError::new(format!("`{t}` can never be used in a pure function: it has side effects"), span));
    let not_yet = |t: &Type| {
        Err(CompileError::new(
            format!("cannot use `{t}` in a pure function yet (in `{name}`; see \"What works in pure functions\" in docs/pure-functions.md)"),
            span,
        ))
    };
    match t {
        Type::Server(_) => never(t),
        t if t.is_kind("sql") || t.is_kind("html") => Err(CompileError::new(format!("cannot use `{t}` in a pure function (in `{name}`)"), span)),
        u if u.is_unknown() => Err(CompileError::new(format!("cannot use `unknown` in a pure function: native code holds values of known types (in `{name}`)"), span)),
        t if t.is_kind("atom") || t.is_kind("regex") => not_yet(t),
        Type::Native(n, ts) if n == "stream" => ts.iter().try_for_each(|e| pure_type(name, e, span, fields)),
        Type::Native(..) => never(t),
        Type::Int | Type::Int64 | Type::Float | Type::Bool | Type::Void | Type::Atom | Type::AtomLit(_) | Type::Var(_) => Ok(()),
        Type::Tuple(ts) | Type::Union(ts) => ts.iter().try_for_each(|m| pure_type(name, m, span, fields)),
        Type::List(e) => pure_type(name, e, span, fields),
        Type::Rec(..) if seen.contains(t) => Ok(()),
        // (A struct inside a recursive type inside the struct is fine: the
        // recursive type is the box.)
        Type::Rec(..) => {
            seen.retain(|s| matches!(s, Type::Rec(..)));
            seen.push(t.clone());
            pure_type_in(name, &t.unfold(), span, fields, seen)
        }
        // (Rust would need a box for a struct inside itself.)
        Type::Struct(..) if seen.contains(t) => Err(CompileError::new(
            format!("cannot use the struct `{t}` in a pure function yet: it holds itself (a recursive type, `type T = ...;`, can be used) (in `{name}`)"),
            span,
        )),
        Type::Struct(s, _) if crate::codegen::extern_struct(s).is_some() => Err(CompileError::new(
            format!("cannot use the extern struct `{t}` in a pure function: native code would keep only the fields it lists (in `{name}`)"),
            span,
        )),
        Type::Struct(s, args) => {
            args.iter().try_for_each(|a| pure_type(name, a, span, fields))?;
            seen.push(t.clone());
            let pure_type = |name: &str, t: &Type, span: Span, fields: &dyn Fn(&str) -> Option<Vec<StructField>>| pure_type_in(name, t, span, fields, &mut seen.clone());
            for f in fields(s).unwrap_or_default() {
                if let Err(e) = pure_type(name, &f.ty, span, fields) {
                    return Err(CompileError::new(format!("{} (the field `{}` of `{t}`)", e.message, f.name), span));
                }
            }
            Ok(())
        }
        Type::String | Type::Bytes => Ok(()),
        Type::Fn(ps, _) if ps.contains(&Type::Rest) => {
            Err(CompileError::new(format!("a function type with `...` (`{t}`) cannot be used in a pure function: it is not called from Potion (in `{name}`)"), span))
        }
        Type::Fn(ps, r) => ps.iter().chain(std::iter::once(&**r)).try_for_each(|m| pure_type(name, m, span, fields)),
        Type::Map(..) | Type::Interface(..) | Type::Named(..) | Type::Pattern(..) | Type::Rest => not_yet(t),
    }
}

/// If `e` is an integer literal (or one after `-` or `~`), types it `int64`
/// and returns true; an integer literal that does not fit is an error.
/// Returns false for anything else.
fn literal_to_int64(e: &mut Expr) -> Result<bool> {
    let text = match &e.kind {
        ExprKind::Int(t) => t.clone(),
        // `-1`, and `~1` (as in `flags &= ~0b001`).
        ExprKind::Unary(UnOp::Neg | UnOp::BitNot, inner) => match &inner.kind {
            ExprKind::Int(t) => t.clone(),
            _ => return Ok(false),
        },
        _ => return Ok(false),
    };
    if text.parse::<i64>().is_err() {
        return Err(CompileError::new(format!("integer literal `{text}` does not fit in `int64`"), e.span));
    }
    e.ty = Some(Type::Int64);
    if let ExprKind::Unary(_, inner) = &mut e.kind {
        inner.ty = Some(Type::Int64);
    }
    Ok(true)
}

/// Checks that `e` (of type `found`) fits `expected`: integers convert to
/// `float`, `int64` widens to `int`, and an integer literal fits `int64`. A list
/// literal converts element by element (`[1, 2]` fits `list<float>`, `[]` fits
/// any list); other lists must match, except that `list<int64>` is a `list<int>`.
fn coerce(expected: &Type, e: &mut Expr, found: &Type) -> Result<()> {
    let span = e.span;
    // A keyword entry, `[port: 1]`: a tuple that starts where its key does.
    // (With its value there too, it was copied in, as by `fields<T>()`: any
    // tuple.)
    let entry = matches!(&e.kind, ExprKind::Tuple(items) if matches!(items.as_slice(), [k, v] if k.span == span && v.span != span));
    coerce_value(expected, e, found).map_err(|err| if entry && err.span == span { keyword_error(expected, found, span).unwrap_or(err) } else { err })
}

/// An `@Operator.cast(implicit: true)` function that the module being
/// checked can see.
#[derive(Clone)]
struct ImplicitCast {
    takes: Type,
    gives: Type,
    module: String,
    function: String,
}

thread_local! {
    /// The implicit casts the module being checked can see.
    static IMPLICIT: std::cell::RefCell<Vec<ImplicitCast>> = Default::default();
}

/// Turns `e` into the call of the `@Operator.cast(implicit: true)` function
/// that makes an `expected` of it, if there is one. One cast at most: what
/// the function takes has to fit without another.
///
/// Its place among the ways of [`coerce`] is the last: what fits without it
/// is left as it is.
fn implicit_cast(expected: &Type, e: &mut Expr, found: &Type) -> Result<bool> {
    if !matches!(expected, Type::Struct(..)) && !matches!(found, Type::Struct(..)) {
        return Ok(false);
    }
    let casts = IMPLICIT.with(|c| std::mem::take(&mut *c.borrow_mut()));
    let mut fits: Vec<(bool, Expr, ImplicitCast)> = Vec::new();
    for c in casts.iter().filter(|c| c.gives == *expected) {
        let mut x = e.clone();
        x.ty = Some(found.clone());
        if coerce(&c.takes, &mut x, found).is_ok() {
            fits.push((c.takes == *found, x, c.clone()));
        }
    }
    IMPLICIT.with(|c| *c.borrow_mut() = casts);
    if fits.iter().any(|f| f.0) {
        fits.retain(|f| f.0);
    }
    if let [(_, _, a), (_, _, b), ..] = fits.as_slice() {
        return Err(CompileError::new(format!("a `{found}` becomes a `{expected}` through `{}.{}` or `{}.{}`: call the one you mean", a.module, a.function, b.module, b.function), e.span));
    }
    let Some((_, x, c)) = fits.pop() else { return Ok(false) };
    let span = e.span;
    // (With its module also in the struct's own: a default is copied to others.)
    *e = Expr::new(ExprKind::RemoteCall(c.module, c.function, vec![x]), span);
    e.ty = Some(expected.clone());
    Ok(true)
}

fn coerce_value(expected: &Type, e: &mut Expr, found: &Type) -> Result<()> {
    if expected == found {
        return Ok(());
    }
    // An integer literal is a `T` of `<T: number>` (`0.0` for a `float`).
    if let (Some(v), Type::Int) = (number_var(expected), found) {
        let literal = match &e.kind {
            ExprKind::Int(_) => true,
            ExprKind::Unary(UnOp::Neg, inner) => matches!(inner.kind, ExprKind::Int(_)),
            _ => false,
        };
        if literal {
            let span = e.span;
            let x = std::mem::replace(e, Expr::new(ExprKind::Bool(false), span));
            *e = Expr::new(ExprKind::ExternCall(num_call("from", &v, vec![x], span)), span);
            e.ty = Some(expected.clone());
            return Ok(());
        }
    }
    // A `T` of `<T: number>` is a `number`, whatever number it is.
    if number_union(expected) && !has_int64(expected) && number_var(found).is_some() {
        return Ok(());
    }
    if as_number(expected, e, found) {
        return Ok(());
    }
    if *expected == Type::Float && matches!(found, Type::Int | Type::Int64) {
        to_float(e);
        Ok(())
    } else if *expected == Type::Int && *found == Type::Int64 {
        Ok(())
    } else if *expected == Type::Int64 && *found == Type::Int {
        if literal_to_int64(e)? {
            return Ok(());
        }
        Err(CompileError::new(
            "type mismatch: expected `int64`, found `int` (use `(int64)` to convert; it fails if the value does not fit in 64 bits)",
            e.span,
        ))
    } else if list_widens(expected, found) {
        Ok(())
    } else if let Type::Rec(..) = expected {
        // A literal for a recursive type: checked against its definition.
        coerce(&expected.unfold(), e, found).map_err(|_| expect_type(expected, found, e.span).unwrap_err())?;
        e.ty = Some(expected.clone());
        Ok(())
    } else if let (Type::List(want), Type::List(_), ExprKind::List(items)) = (expected, found, &mut e.kind) {
        // A literal converts element by element.
        for item in items.iter_mut() {
            let t = item.ty.clone().expect("typed");
            coerce(want, item, &t)?;
        }
        e.ty = Some(expected.clone());
        Ok(())
    } else if let (Type::Tuple(want), Type::Tuple(got), ExprKind::Tuple(items)) = (expected, found, &mut e.kind) {
        if want.len() != got.len() {
            return expect_type(expected, found, e.span);
        }
        for (item, w) in items.iter_mut().zip(want) {
            let t = item.ty.clone().expect("typed");
            coerce(w, item, &t)?;
        }
        e.ty = Some(expected.clone());
        Ok(())
    } else if let (Type::Tuple(_), ExprKind::Map(entries)) = (expected, &e.kind) {
        Err(shorthand_hint(expect_type(expected, found, e.span).unwrap_err(), entries))
    } else if let Type::Union(members) = expected {
        // A value that needs converting to fit a member (`(#ok, 1)` where a
        // member is `(#ok, float)`): the first member it fits.
        for m in members {
            let mut probe = e.clone();
            if coerce(m, &mut probe, found).is_ok() {
                *e = probe;
                return Ok(());
            }
        }
        expect_type(expected, found, e.span)
    } else if let (Type::Map(wk, wv), Type::Map(..), ExprKind::Map(entries)) = (expected, found, &mut e.kind) {
        for (k, v) in entries.iter_mut() {
            let t = k.ty.clone().expect("typed");
            coerce(wk, k, &t)?;
            let t = v.ty.clone().expect("typed");
            coerce(wv, v, &t)?;
        }
        e.ty = Some(expected.clone());
        Ok(())
    } else if let (Some(to), Type::Server(state)) = (converted(found).filter(|to| to == expected || *expected == Type::untagged("pid")), found) {
        // `server<Cache>` where a `pid<Cache.receive>` is expected, or any
        // process, `tagged<#pid>`.
        let Type::Struct(server, _) = &**state else { unreachable!("a server type names a server") };
        let span = e.span;
        let value = std::mem::replace(e, Expr::new(ExprKind::Bool(false), span));
        *e = Expr::new(
            ExprKind::ExternCall(ExternCall {
                module: crate::codegen::beam_module(server),
                function: crate::codegen::PID_OF_SERVER.into(),
                args: vec![value],
                check: false,
                rust: None,
                quiet: None,
            }),
            span,
        );
        e.ty = Some(to);
        Ok(())
    } else if let Some(to) = converted(found) {
        Err(CompileError::new(
            format!("type mismatch: expected `{expected}`, found `{found}` (a `{found}` converts only to `{to}`)"),
            e.span,
        ))
    } else if let Some(s) = extern_server_of(found).filter(|_| expected.is_kind("pid")) {
        let short = s.rsplit('.').next().unwrap_or(s);
        Err(CompileError::new(
            format!("type mismatch: expected `{expected}`, found `{found}`: an extern server's `server<{short}>` is the name of the library's process, and does not convert to a `pid`"),
            e.span,
        ))
    } else if implicit_cast(expected, e, found)? {
        Ok(())
    } else {
        expect_type(expected, found, e.span)
    }
}

/// An entry of a keyword list (`[prot: 4000]`) whose key the expected
/// keyword list type does not have: the error names the keys it has.
fn keyword_error(expected: &Type, found: &Type, span: Span) -> Option<CompileError> {
    let Type::Tuple(items) = found else { return None };
    let [Type::AtomLit(key), _] = items.as_slice() else { return None };
    let members = expected.members();
    let mut keys = Vec::new();
    let mut atoms = Vec::new();
    for m in &members {
        match m {
            Type::Tuple(ts) if ts.len() == 2 => match &ts[0] {
                Type::AtomLit(k) => keys.push(format!("`{k}`")),
                Type::String => keys.push("string keys".to_string()),
                _ => return None,
            },
            Type::AtomLit(a) => atoms.push(format!("`#{a}`")),
            _ => return None,
        }
    }
    if keys.is_empty() || keys.iter().any(|k| *k == format!("`{key}`")) {
        return None;
    }
    let atoms = match atoms.len() {
        0 => String::new(),
        1 => format!(", and the atom {}", atoms[0]),
        _ => format!(", and the atoms {}", atoms.join(", ")),
    };
    Some(CompileError::new(format!("`{key}` is not a key of this keyword list: its keys are {}{atoms}", keys.join(", ")), span))
}

/// `int64` values are `int` values (same BEAM integers), also inside lists,
/// tuples and maps: `list<int64>` is a `list<int>`.
fn list_widens(expected: &Type, found: &Type) -> bool {
    widens(expected, found, &mut Vec::new())
}

/// [`list_widens`]. Two recursive types are compared by what they are made
/// of: a pair already being compared counts as fitting (`seen`), so two
/// recursive types of the same shape fit each other.
fn widens(expected: &Type, found: &Type, seen: &mut Vec<(Type, Type)>) -> bool {
    if matches!(expected, Type::Rec(..)) || matches!(found, Type::Rec(..)) {
        if expected == found {
            return true;
        }
        let pair = (expected.clone(), found.clone());
        if seen.contains(&pair) {
            return true;
        }
        seen.push(pair);
        let (e, f) = (expected.unfold(), found.unfold());
        let fits = e == f || widens(&e, &f, seen);
        seen.pop();
        return fits;
    }
    let mut fits = |a: &Type, b: &Type| a == b || widens(a, b, seen);
    match (expected, found) {
        // Any value but `void` is an `unknown`.
        (u, f) if u.is_unknown() => *f != Type::Void,
        (Type::Int, Type::Int64) => true,
        (Type::Atom, Type::AtomLit(_)) => true,
        // The tag is only for the compiler: `atom<#node>` is an atom, and a
        // `ref<#timer>` is a `ref`.
        (Type::Atom, f) if f.is_kind("atom") => true,
        (e, f) if e.tagged_parts().zip(f.tagged_parts()).is_some_and(|((a, tag), (b, _))| a.name == b.name && tag.is_none()) => true,
        // An interface made from the other.
        (Type::Interface(i, args), Type::Interface(j, jargs)) if i != j && implemented(j, jargs, i).is_some_and(|zs| zs == *args) => true,
        // A server that implements the interface.
        (Type::Interface(i, args), Type::Server(st)) if matches!(&**st, Type::Struct(s, sargs) if implemented(s, sargs, i).is_some_and(|zs| zs == *args)) => true,
        // A `T` of `<T: Money>` is a `Money`.
        (Type::Interface(..), Type::Var(v)) if bound_of(v).is_some_and(|b| b.interfaces.contains(expected)) => true,
        // A list, a map or a stream is an `Iterable` of its elements.
        (Type::Interface(i, xs), f) if i == ITERABLE && xs.len() == 1 && native_iterable(f).is_some() => {
            let z = native_iterable(f).unwrap_or(Type::Void);
            z == Type::Void || (fits(&xs[0], &z) && fits(&z, &xs[0]))
        }
        // A `K` of `<K: atom>`.
        (Type::Atom, Type::Var(v)) if bound_of(v).is_some_and(|b| b.atom) => true,
        (_, Type::Union(fs)) => fs.iter().all(|f| fits(expected, f)),
        (Type::Union(ms), f) => ms.iter().any(|m| fits(m, f)),
        // Message, parameter and result types must be the same (up to
        // recursive types of the same shape).
        (Type::Server(a), Type::Server(b)) => fits(a, b) && fits(b, a),
        (e, f) if e.about("pid").is_some() && f.about("pid").is_some() => {
            let (a, b) = (e.about("pid").unwrap_or(e), f.about("pid").unwrap_or(f));
            fits(a, b) && fits(b, a)
        }
        // `Fn<..., Request, Reply>`: a function whose parameters before and
        // after the `...` take those types and whose result fits (any
        // result, `void` too, where `unknown` is expected). One with a
        // `...` fits only another with one.
        (Type::Fn(ps, r), Type::Fn(qs, s)) if ps.contains(&Type::Rest) => {
            let at = ps.iter().position(|p| *p == Type::Rest).unwrap_or(0);
            let (before, after) = (&ps[..at], &ps[at + 1..]);
            // (A `...` of the other function stays inside this one's.)
            let shape = match qs.iter().position(|q| *q == Type::Rest) {
                Some(k) => k >= before.len() && qs.len() - k - 1 >= after.len(),
                None => qs.len() >= before.len() + after.len(),
            };
            shape
                && before.iter().zip(qs).all(|(p, q)| fits(q, p))
                && after.iter().rev().zip(qs.iter().rev()).all(|(p, q)| fits(q, p))
                && (r.is_unknown() || fits(r, s))
        }
        (Type::Fn(ps, r), Type::Fn(qs, s)) => {
            !qs.contains(&Type::Rest) && ps.len() == qs.len() && ps.iter().zip(qs).all(|(p, q)| fits(q, p) && fits(p, q)) && fits(r, s) && fits(s, r)
        }
        // An empty list (or one from a generic call that fixes no element type).
        (Type::List(_), Type::List(b)) if **b == Type::Void => true,
        (Type::Map(..), Type::Map(bk, _)) if **bk == Type::Void => true,
        (Type::List(a), Type::List(b)) => fits(a, b),
        // A stream only gives its elements.
        (Type::Native(a, xs), Type::Native(b, ys)) if a == b && a == "stream" => fits(&xs[0], &ys[0]),
        (e, f) if e.about("task").is_some() && f.about("task").is_some() => fits(e.about("task").unwrap_or(e), f.about("task").unwrap_or(f)),
        (Type::Tuple(a), Type::Tuple(b)) => a.len() == b.len() && a.iter().zip(b).all(|(a, b)| fits(a, b)),
        (Type::Map(ak, av), Type::Map(bk, bv)) => fits(ak, bk) && fits(av, bv),
        // A type argument used where values go in (a function's parameter)
        // must be the same (see `widening`).
        (Type::Struct(a, xs), Type::Struct(b, ys)) => {
            a == b && xs.len() == ys.len() && xs.iter().zip(ys).enumerate().all(|(i, (x, y))| fits(x, y) && (arg_widens(a, i) || fits(y, x)))
        }
        (Type::Interface(a, xs), Type::Interface(b, ys)) => a == b && xs.len() == ys.len() && xs.iter().zip(ys).all(|(x, y)| fits(x, y) && fits(y, x)),
        // A struct is a value of each interface it implements.
        (Type::Interface(i, xs), Type::Struct(s, ys)) => {
            implemented(s, ys, i).is_some_and(|zs| zs.len() == xs.len() && xs.iter().zip(&zs).all(|(x, z)| fits(x, z) && fits(z, x)))
        }
        _ => false,
    }
}

/// The lib's `SqlError`, `(#unique | ... | #read, string)` (lib/Sql.potion).
fn sql_error_type() -> Type {
    let kinds = ["check", "exclusion", "foreign_key", "not_null", "read", "unique"].into_iter().map(|k| Type::AtomLit(k.into())).collect();
    Type::Tuple(vec![Type::union(kinds).expect("atoms"), Type::String])
}

/// `Result<T, string>`.
fn result_of(t: Type) -> Type {
    Type::Union(vec![Type::Tuple(vec![Type::AtomLit("error".into()), Type::String]), Type::Tuple(vec![Type::AtomLit("ok".into()), t])])
}

/// Why `Unknown.to` cannot check that a value is a `t`, if it cannot:
/// what a process takes or a function does is not in its value, and a type
/// parameter is not known when the program runs.
fn not_checkable(t: &Type, seen: &mut Vec<Type>) -> Option<String> {
    let mut inner = |t: &Type| not_checkable(t, seen);
    match t {
        Type::Fn(..) => Some("what a function takes and gives cannot be checked".into()),
        Type::Server(_) => Some("what a process takes cannot be checked".into()),
        t if t.about("pid").is_some() => Some("what a process takes cannot be checked".into()),
        t if t.tagged_parts().is_some() => t.tagged_parts().and_then(|(k, tag)| tag.map(|_| format!("what {} `{}` is about cannot be checked", article(&k.shown()), k.shown()))),
        Type::Native(n, _) if n == "stream" => Some("what a `stream` is about cannot be checked".into()),
        Type::Var(v) => Some(format!("the type parameter `{v}` is not known when the program runs: call `Unknown.to` where the type is, or check a `{v}` itself in a function with `<{v}: json>`")),
        Type::Interface(..) => Some("which structs implement an interface is not checked: check a struct".into()),
        Type::List(e) => inner(e),
        Type::Map(k, v) => inner(k).or_else(|| inner(v)),
        Type::Tuple(ts) | Type::Union(ts) => ts.iter().find_map(inner),
        Type::Struct(_, args) => args.iter().find_map(inner),
        Type::Rec(..) if seen.contains(t) => None,
        Type::Rec(..) => {
            seen.push(t.clone());
            not_checkable(&t.unfold(), seen)
        }
        _ => None,
    }
}

/// Whether a typed pattern for `t` would take a value for a `string`.
fn holds_string(t: &Type) -> bool {
    match t {
        Type::String => true,
        Type::Union(ms) => ms.iter().any(holds_string),
        _ => false,
    }
}

/// The error of a pattern that takes an `unknown` for a `string`: a guard
/// sees a binary, not whether it is valid UTF-8.
fn string_of_unknown(span: Span) -> CompileError {
    CompileError::new(
        "a `match` on an `unknown` cannot tell a `string` from other `bytes`: match `b: bytes` and get the text with `Bytes.to_string(b)`, which is `#none` when it is not valid UTF-8",
        span,
    )
}

/// Why a value of type `t` cannot be told from an `unknown` by a guard,
/// if it cannot: only numbers, `bool`, atoms, `string`, `bytes`, structs
/// that are not generic, `list<unknown>`, `map<unknown, unknown>` and
/// `pid<void>` (or unions of them) can.
fn unchecked_whole(t: &Type) -> Option<String> {
    match t {
        Type::Int | Type::Float | Type::Bool | Type::Atom | Type::AtomLit(_) | Type::Bytes => None,
        Type::String => Some("a guard cannot tell it from other `bytes`".into()),
        Type::Int64 => Some("a guard does not check its range: match `int`".into()),
        Type::Union(ms) => ms.iter().find_map(unchecked_whole),
        Type::List(e) if e.is_unknown() => None,
        Type::Map(k, v) if k.is_unknown() && v.is_unknown() => None,
        t if t.about("pid") == Some(&Type::Void) => None,
        Type::Struct(n, args) if args.is_empty() && crate::codegen::extern_struct(n).is_none() => None,
        Type::Struct(..) => Some("its fields are not checked".into()),
        Type::List(_) | Type::Map(..) | Type::Tuple(_) | Type::Rec(..) => Some("what it holds is not checked".into()),
        t if t.is_kind("pid") => Some("the messages a process takes cannot be checked".into()),
        t if t.is_unknown() => Some("it is `unknown` already: bind a name".into()),
        _ => Some("its values cannot be told from others".into()),
    }
}

/// "this pattern can never match a `t`", saying when a struct of the program
/// in `p` hides a pattern of `Core` that would (`Crash(why)` with a
/// `struct Crash(...)` of the program, on an `ExitReason`).
fn never_matches(p: &Pattern, t: &Type, span: Span) -> CompileError {
    let hint = hidden_core_pattern(p, t).map(|n| hides_core(&n)).unwrap_or_default();
    CompileError::new(format!("this pattern can never match a `{t}`{hint}"), span)
}

/// The words for struct `name` of the program hiding `Core`'s pattern of
/// that name.
fn hides_core(name: &str) -> String {
    format!(" (`{name}(...)` here is the struct `{name}`, which hides `Core`'s pattern `{name}`: write `Core.{name}(...)` for it)")
}

/// Whether struct `name` (its full name) has the name of a pattern of
/// `Core` whose shape (`(#crash, ...)`) `t` has.
fn hides_core_in(name: &str, t: &Type) -> bool {
    let short = name.rsplit('.').next().unwrap_or(name);
    let core = crate::builtin::core_unresolved().patterns.iter().find(|d| d.name == short);
    let tag = core.and_then(|d| match &d.body.kind {
        ExprKind::Tuple(items) => match items.first().map(|e| &e.kind) {
            Some(ExprKind::Atom(a)) => Some(a.clone()),
            _ => None,
        },
        _ => None,
    });
    tag.is_some_and(|tag| has_tag(t, &tag))
}

/// The name of a struct pattern in `p` that hides a pattern of `Core` on a
/// `t` (see [`never_matches`]).
fn hidden_core_pattern(p: &Pattern, t: &Type) -> Option<String> {
    let found = |p: &Pattern| hidden_core_pattern(p, t);
    match p {
        Pattern::Struct(name, fields, _) => {
            if hides_core_in(name, t) {
                return Some(name.rsplit('.').next().unwrap_or(name).to_string());
            }
            fields.iter().find_map(|(_, p)| found(p))
        }
        Pattern::Tuple(items, _) | Pattern::Or(items, _) => items.iter().find_map(found),
        Pattern::List(items, rest, _) => items.iter().chain(rest.as_deref()).find_map(found),
        Pattern::Map(entries, rest, _) => entries.iter().map(|(_, p)| p).chain(rest.as_deref()).find_map(found),
        Pattern::Typed(p, _, _) | Pattern::Prefix(_, p, _) | Pattern::As(p, _, _) => found(p),
        _ => None,
    }
}

/// Whether `t` has a tuple whose first element is the atom `tag`, anywhere.
fn has_tag(t: &Type, tag: &str) -> bool {
    match t {
        Type::Tuple(ts) => matches!(ts.first(), Some(Type::AtomLit(a)) if a == tag) || ts.iter().any(|t| has_tag(t, tag)),
        Type::Union(ts) | Type::Struct(_, ts) | Type::Native(_, ts) => ts.iter().any(|t| has_tag(t, tag)),
        Type::List(e) => has_tag(e, tag),
        Type::Map(k, v) => has_tag(k, tag) || has_tag(v, tag),
        _ => false,
    }
}

/// Wraps an `int` expression so it evaluates to a `float`.
fn to_float(e: &mut Expr) {
    let span = e.span;
    let inner = std::mem::replace(e, Expr::new(ExprKind::Bool(false), span));
    *e = Expr::new(ExprKind::ToFloat(Box::new(inner)), span);
    e.ty = Some(Type::Float);
}

/// Integers next to floats became floats (`[1, 2.5]` is a `list<float>`):
/// where a `number` is expected each value stays what it is written as, in
/// a list, map or tuple literal, `c ? a : b` and `match`. Whether `e` (of
/// type `found`) fits `expected` so.
fn as_number(expected: &Type, e: &mut Expr, found: &Type) -> bool {
    let both = |t: &Type| t.members().contains(&Type::Int) && t.members().contains(&Type::Float);
    fn holds(t: &Type, both: &dyn Fn(&Type) -> bool) -> bool {
        both(t)
            || match t {
                Type::List(e) => holds(e, both),
                Type::Map(k, v) => holds(k, both) || holds(v, both),
                Type::Tuple(ts) | Type::Union(ts) => ts.iter().any(|t| holds(t, both)),
                _ => false,
            }
    }
    if !holds(expected, &both) {
        return false;
    }
    if both(expected) && *found == Type::Float {
        if let ExprKind::ToFloat(x) = &mut e.kind {
            *e = std::mem::replace(&mut **x, Expr::new(ExprKind::Bool(false), e.span));
            return true;
        }
    }
    let fit = |want: &Type, x: &mut Expr| x.ty.clone().is_some_and(|t| coerce(want, x, &t).is_ok());
    let mut probe = e.clone();
    let fits = match (expected, &mut probe.kind) {
        (_, ExprKind::Cond(_, a, b)) => fit(expected, a) && fit(expected, b),
        (_, ExprKind::Match(_, arms)) => arms.iter_mut().all(|a| match &mut a.body {
            // (A value that never comes has no type.)
            ArmBody::Expr(x) => matches!(x.kind, ExprKind::Raise(_)) || fit(expected, x),
            ArmBody::Block(_) => true,
        }),
        (Type::List(want), ExprKind::List(items)) => items.iter_mut().all(|x| fit(want, x)),
        (Type::Tuple(want), ExprKind::Tuple(items)) => want.len() == items.len() && items.iter_mut().zip(want).all(|(x, w)| fit(w, x)),
        (Type::Map(wk, wv), ExprKind::Map(entries)) => entries.iter_mut().all(|(k, v)| fit(wk, k) && fit(wv, v)),
        // `Ok([1, 2.5])` as an `Option<list<number>>`.
        (Type::Union(ms), ExprKind::List(_) | ExprKind::Tuple(_) | ExprKind::Map(_)) => {
            return ms.iter().any(|m| as_number(m, e, found));
        }
        _ => false,
    };
    if fits {
        probe.ty = Some(expected.clone());
        *e = probe;
    }
    fits
}

fn expect_type(expected: &Type, found: &Type, span: Span) -> Result<()> {
    if expected == found {
        Ok(())
    } else {
        // `{items: {}}` is a map, not a struct.
        let hint = match (expected, found) {
            (Type::Struct(n, _), Type::Map(..)) => {
                let short = n.rsplit('.').next().unwrap_or(n);
                format!(" (a map is not a struct: build one with `{short}(...)`, or copy one with `{{...value, field: ...}}`)")
            }
            // `Crash("x")` with a `struct Crash(...)` of the program.
            (_, Type::Struct(n, _)) if hides_core_in(n, expected) => hides_core(n.rsplit('.').next().unwrap_or(n)),
            // A type argument that would widen, but may not.
            (Type::Struct(a, xs), Type::Struct(b, ys)) if a == b && xs.len() == ys.len() => {
                let short = a.rsplit('.').next().unwrap_or(a);
                let param = |i: usize| SEEN.with(|m| m.borrow().get(a).and_then(|(ps, _)| ps.get(i).cloned())).unwrap_or_else(|| "T".into());
                match (0..xs.len()).find(|&i| !arg_widens(a, i) && xs[i] != ys[i] && list_widens(&xs[i], &ys[i])) {
                    Some(i) => format!(
                        " (`{short}`'s `{}` stands where values go in, as a function's parameter or a pid's message: its type argument must be the same, `{}` here)",
                        param(i),
                        xs[i]
                    ),
                    None => String::new(),
                }
            }
            _ => String::new(),
        };
        Err(CompileError::new(format!("type mismatch: expected {}, found `{found}`{hint}", expected.explained()), span))
    }
}

fn var_name(e: &Expr) -> &str {
    match &e.kind {
        ExprKind::Var(n) => n,
        _ => "?",
    }
}

/// `==` needs types that share values: one fits the other, possibly after
/// atom literal types count as `atom` (`status == #error`).
fn comparable(lt: &Type, rt: &Type) -> bool {
    let fits = |a: &Type, b: &Type| a == b || list_widens(a, b);
    fits(lt, rt) || fits(rt, lt) || fits(&lt.widen(), &rt.widen()) || fits(&rt.widen(), &lt.widen())
}

/// Why bit operator `op` does not take a `t`.
fn bits_only(op: &str, t: &Type) -> String {
    match number_var(t) {
        Some(v) => format!("`{op}` is for `int` and `int64`, and `{v}` may be a `float`"),
        None => format!("`{op}` is for `int` and `int64`, and this is a `{t}`"),
    }
}

/// `x << n`, `x >> n`: the type of `x`; `n` is an integer that is not a
/// negative literal.
fn shift_type(op: BinOp, l: &Expr, r: &Expr, lt: &Type, rt: &Type, span: Span) -> Result<Type> {
    for t in [lt, rt] {
        if !matches!(t, Type::Int | Type::Int64) {
            return Err(CompileError::new(bits_only(&op.to_string(), t), span));
        }
    }
    if let ExprKind::Unary(UnOp::Neg, n) = &r.kind {
        if let ExprKind::Int(n) = &n.kind {
            let other = if op == BinOp::Shl { ">>" } else { "<<" };
            let x = match &l.kind {
                ExprKind::Var(x) => x.as_str(),
                _ => "x",
            };
            return Err(CompileError::new(format!("a shift count is not negative: write `{x} {other} {n}`"), r.span));
        }
    }
    Ok(lt.clone())
}

fn binary_type(op: BinOp, lt: &Type, rt: &Type, span: Span) -> Result<Type> {
    use BinOp::*;
    let mismatch = || {
        CompileError::new(format!("operator `{op}` cannot be applied to `{lt}` and `{rt}`"), span)
    };
    let integer = |t: &Type| matches!(t, Type::Int | Type::Int64);
    match op {
        BitAnd | BitOr | BitXor if lt == rt && integer(lt) => Ok(lt.clone()),
        BitAnd | BitOr | BitXor if *lt == Type::Bool && *rt == Type::Bool => {
            let instead = match op {
                BitAnd => "`&&`",
                BitOr => "`||`",
                _ => "`!=`",
            };
            Err(CompileError::new(format!("`{op}` works on the bits of integers: for `bool` values, write {instead}"), span))
        }
        BitAnd | BitOr | BitXor => {
            let t = if integer(lt) { rt } else { lt };
            Err(CompileError::new(bits_only(&op.to_string(), t), span))
        }
        Add | Sub | Mul | Div if lt == rt && numeric(lt) => Ok(lt.clone()),
        Rem if lt == rt && integer(lt) => Ok(lt.clone()),
        Lt | Le | Gt | Ge if lt == rt && numeric(lt) => Ok(Type::Bool),
        Eq | Ne if matches!(lt, Type::Fn(..)) || matches!(rt, Type::Fn(..)) => {
            Err(CompileError::new(format!("functions cannot be compared with `{op}`"), span))
        }
        Eq | Ne if [lt, rt].iter().any(|t| matches!(t, Type::Native(n, _) if n == "stream")) => Err(CompileError::new(
            format!("streams cannot be compared with `{op}`: a stream holds how to make its elements, not the elements"),
            span,
        )),
        Eq | Ne if [lt, rt].iter().any(|t| matches!(t, Type::Interface(i, _) if i == ITERABLE)) => Err(CompileError::new(
            format!("`Iterable` values cannot be compared with `{op}`: one may be a stream, which holds how to make its elements, not the elements"),
            span,
        )),
        Eq | Ne if [lt, rt].iter().any(|t| t.is_kind("regex")) => Err(CompileError::new(
            format!("regexes cannot be compared with `{op}`: two regexes that match the same texts can be written differently"),
            span,
        )),
        Eq | Ne if comparable(lt, rt) && *lt != Type::Void => Ok(Type::Bool),
        And | Or if *lt == Type::Bool && *rt == Type::Bool => Ok(Type::Bool),
        _ => Err(mismatch()),
    }
}

#[cfg(test)]
mod tests {
    use crate::{lexer::lex, parser::parse};

    fn check_src(src: &str) -> Result<(), String> {
        let mut m = parse(lex(src).unwrap()).unwrap();
        super::check(&mut m).map_err(|e| e.message)
    }

    #[test]
    fn accepts_example() {
        check_src("module Sample { export function add(x:int, y:int):int{ return x + y; } }").unwrap();
    }

    #[test]
    fn rejects_wrong_return_type() {
        let err = check_src("module M { function f(x: int): bool { return x + 1; } }").unwrap_err();
        assert!(err.contains("expected `bool`, found `int`"), "{err}");
    }

    #[test]
    fn rejects_mixed_arithmetic() {
        // int + float is float, so returning it as int is an error...
        let err = check_src("module M { function f(x: int, y: float): int { return x + y; } }").unwrap_err();
        assert!(err.contains("expected `int`, found `float`"), "{err}");
        // ...but float -> int never happens implicitly, and `%` stays int-only.
        let err = check_src("module M { function f(x: int, y: float): float { return x % y; } }").unwrap_err();
        assert!(err.contains("cannot be applied to `int` and `float`"), "{err}");
    }

    #[test]
    fn requires_return_on_all_paths() {
        let err = check_src("module M { function f(x: int): int { if (x > 0) { return 1; } } }").unwrap_err();
        assert!(err.contains("every path"), "{err}");
    }

    #[test]
    fn block_scoping() {
        let err = check_src(
            "module M { function f(x: int): int { if (x > 0) { let y = 1; } return y; } }",
        )
        .unwrap_err();
        assert!(err.contains("unknown variable `y`"), "{err}");
    }

    #[test]
    fn checks_call_arguments() {
        let err = check_src(
            "module M { function g(a: int): int { return a; } function f(): int { return g(true); } }",
        )
        .unwrap_err();
        assert!(err.contains("expected `int`, found `bool`"), "{err}");
    }

    #[test]
    fn void_functions() {
        check_src(
            "module M { function log(x: int) { if (x > 0) { return; } g(x); } function g(x: int): int { return x; } \
             export function main() { log(1); } }",
        )
        .unwrap();
    }

    #[test]
    fn void_misuse_is_rejected() {
        let cases = [
            ("module M { function f(): void { return 1; } }", "cannot return a value"),
            ("module M { function f(): int { return; } }", "missing return value"),
            ("module M { function f() { } function g(): int { let x = f(); return 1; } }", "cannot hold a `void`"),
            ("module M { function f() { } function g(): bool { return f() == f(); } }", "cannot be applied"),
            ("module M { function f(x: void) { } }", "cannot have type `void`"),
            ("module M { function f() { } function g(): int { return f(); } }", "expected `int`, found `void`"),
        ];
        for (src, want) in cases {
            let err = check_src(src).unwrap_err();
            assert!(err.contains(want), "{src}: {err}");
        }
    }

    #[test]
    fn purity() {
        check_src("module M { pure function a(): int64 { return b(); } pure function b(): int64 { return 1; } function c(): int { return a(); } }").unwrap();
        check_src("pure module M { function a(): int64 { return b(); } function b(): int64 { return 1; } }").unwrap();
        let err = check_src("module M { pure function a(): int64 { return c(); } function c(): int64 { return 1; } }").unwrap_err();
        assert!(err.contains("cannot call `c` in a pure function: it is not pure"), "{err}");
    }

    fn check_two(geometry: &str, main: &str) -> Result<(), String> {
        let g = parse(lex(geometry).unwrap()).unwrap();
        let mut others = super::Interfaces::new();
        others.insert(g.name.clone(), super::interface(&g));
        let mut m = parse(lex(main).unwrap()).unwrap();
        super::check_with(&mut m, &others).map_err(|e| e.message)
    }

    const GEOMETRY: &str = "module Geometry { export pure function area(w: float, h: float): float { return w * h; } \
        export function log(x: float) { } function secret(): int { return 1; } }";

    #[test]
    fn remote_calls() {
        check_two(GEOMETRY, "module Main { export function f(): float { return Geometry.area(3.0, 4.0); } }").unwrap();
        check_two(GEOMETRY, "module Main { export pure function f(): float { return Geometry.area(3.0, 4.0); } }").unwrap();
        check_two(GEOMETRY, "module Main { function f(): int { return Main.g(); } function g(): int { return 1; } }").unwrap();
        let cases = [
            ("module Main { function f(): float { return Geometry.area(3.0); } }", "takes 2 argument(s) but 1"),
            ("module Main { function f(): int { return Geometry.secret(); } }", "not exported by module `Geometry`"),
            ("module Main { function f(): int { return Geometry.nope(); } }", "has no function `nope`"),
            ("module Main { function f(): int { return Shapes.area(); } }", "unknown module `Shapes`"),
            ("module Main { pure function f() { Geometry.log(1.0); } }", "cannot call `Geometry.log` in a pure function"),
        ];
        for (src, want) in cases {
            let err = check_two(GEOMETRY, src).unwrap_err();
            assert!(err.contains(want), "{src}: {err}");
        }
    }

    #[test]
    fn int_to_float_conversion() {
        check_two(GEOMETRY, "module Main { export function f(x: int): float { return Geometry.area(3, x); } }").unwrap();
        check_src("module M { function f(x: int): float { let y: float = x; return y + 1; } }").unwrap();
        check_src("module M { function f(x: int, y: float): bool { return x < y && x * 2 == y; } }").unwrap();
        check_src("module M { function f(x: int): float { return x; } }").unwrap();
        let err = check_src("module M { function f(x: float): int { return x; } }").unwrap_err();
        assert!(err.contains("expected `int`, found `float`"), "{err}");
        let err = check_src("module M { function g(x: int): int { return x; } function f(): int { return g(1.5); } }").unwrap_err();
        assert!(err.contains("expected `int`, found `float`"), "{err}");
    }

    #[test]
    fn casts() {
        check_src("module M { function f(x: float): int { return (int) x + (int) 2.5; } }").unwrap();
        check_src("module M { function f(x: int): float { return (float) x / 2; } }").unwrap();
        check_src("module M { function f(x: int): int { return (int) x; } }").unwrap();
        let err = check_src("module M { function f(x: bool): int { return (int) x; } }").unwrap_err();
        assert!(err.contains("cannot cast `bool` to `int`"), "{err}");
        let err = check_src("module M { function f(x: int): bool { return (bool) x; } }").unwrap_err();
        assert!(err.contains("cannot cast `int` to `bool`"), "{err}");
    }

    #[test]
    fn int_and_int64_rules() {
        check_src("module M { function f(x: int64, y: int): int { return x * y + 1; } }").unwrap();
        check_src("module M { function f(x: int64): int { let b: int = x; return b % 7; } }").unwrap();
        check_src("module M { function f(): int { return 123456789012345678901234567890; } }").unwrap();
        check_src("module M { function f(b: int): int64 { return (int64) b; } }").unwrap();
        check_src("module M { function f(b: int64): float { return b + 1.5; } }").unwrap();
        check_src("module M { function f(x: float): int64 { return (int64) x; } }").unwrap();
        // literals adapt to int64
        check_src("module M { function f(x: int64): int64 { if (x < 2) { return -1; } return x - 1; } }").unwrap();
        check_src("pure module M { function f(x: int64): int64 { let y: int64 = 3; return x * y; } }").unwrap();
        // In a pure function `int` is unbounded too, and `let y = 3;` is an `int`.
        check_src("module M { pure function f(b: int): int { let y = 3; return b * y; } }").unwrap();
        check_src("module M { pure function f(x: int64): int { return (int) x * 2; } }").unwrap();
        let cases = [
            ("module M { function f(b: int): int64 { return b; } }", "use `(int64)` to convert"),
            ("module M { function f(): int64 { return 123456789012345678901234567890; } }", "does not fit in `int64`"),
            ("pure module M { function f(x: int64): int64 { let y = 3; return x * y; } }", "expected `int64`, found `int`"),
            ("pure module M { function f(): int64 { return 99999999999999999999; } }", "does not fit in `int64`"),
        ];
        for (src, want) in cases {
            let err = check_src(src).unwrap_err();
            assert!(err.contains(want), "{src}: {err}");
        }
    }

    #[test]
    fn atoms_strings_lists() {
        check_src(r#"module M { function f(): atom { return #ok; } function g(): string { return "hi"; }
            function h(): list<int> { return [1, 2, 3]; } function e(): list<string> { return []; }
            function n(): list<list<float>> { return [[1, 2.5], []]; }
            function c(xs: list<int>, a: atom): bool { return xs == [] && a != #error && "a" == "b"; }
            function w(xs: list<int64>): list<int> { return xs; } }"#)
        .unwrap();
        let cases = [
            ("module M { function f(): list<int> { return [1, #a]; } }", "expected `int`, found `#a`"),
            ("module M { function f() { let x = []; } }", "cannot infer the type of this empty list or map"),
            ("module M { function f(): atom { return \"ok\"; } }", "expected `atom`, found `string`"),
            ("module M { function f(x: list<int>): list<float> { return x; } }", "expected `list<float>`, found `list<int>`"),
            ("module M { function f(): bool { return #a < #b; } }", "cannot be applied"),
            ("module M { pure function f(s: map<string, int>) { } }", "cannot use `map<string, int>` in a pure function yet"),
            ("module M { pure function f(a: atom): string { return \"${a}\"; } }", "cannot put an `atom` into a string in a pure function yet"),
            ("module M { pure function f(b: bytes): int { return match (b) { bytes[u8(x), ...r] -> x, _ -> 0 }; } }", "cannot take `bytes[...]` apart in a pure function yet"),
            ("module M { pure function f(x: int): bytes { return bytes[u4(x), u4(1)]; } }", "cannot use an integer segment of a part of a byte"),
            ("module M { pure function f(): int64 { let x = {1: 1}; return 1; } }", "cannot use `map<int, int>` in a pure function yet"),
        ];
        for (src, want) in cases {
            let err = check_src(src).unwrap_err();
            assert!(err.contains(want), "{src}: {err}");
        }
    }

    #[test]
    fn extern_modules() {
        let ext = "extern module math { function sqrt(x: float): float; unchecked function pi(): float; }
                   extern elixir module String { function upcase(s: string): string; }";
        check_src(&format!("{ext} module M {{ function f(x: int): float {{ return math.sqrt(x) + math.pi(); }}
            function g(): string {{ return String.upcase(\"a\"); }} }}")).unwrap();
        let mut m = parse(lex(&format!("module M {{ function f(): float {{ return math.pi(); }} }} {ext}")).unwrap()).unwrap();
        super::check(&mut m).unwrap();
        let crate::ast::Stmt::Return { value: Some(e), .. } = &m.functions[0].body[0] else { panic!() };
        let crate::ast::ExprKind::ExternCall(c) = &e.kind else { panic!("{e:?}") };
        assert_eq!((c.module.as_str(), c.function.as_str(), c.check), ("math", "pi", false));
        let cases = [
            ("module M { function f(): float { return math.sqrt(true); } }", "expected `float`, found `bool`"),
            ("module M { function f(): float { return math.cos(1.0); } }", "has no function `cos`"),
            ("module M { pure function f(): float { return math.pi(); } }", "the extern function `math.pi` can never be used in a pure function"),
            ("module math { function f() { } }", "same name as this module"),
            ("extern module math { function a(); } module M { }", "declared twice"),
        ];
        for (src, want) in cases {
            let err = check_src(&format!("{ext} {src}")).unwrap_err();
            assert!(err.contains(want), "{src}: {err}");
        }
    }

    #[test]
    fn extern_aliases() {
        let src = "extern module math as Math { function sqrt(x: float): float; }
                   module M { function f(): float { return Math.sqrt(4.0); } }";
        let mut m = parse(lex(src).unwrap()).unwrap();
        super::check(&mut m).unwrap();
        let crate::ast::Stmt::Return { value: Some(e), .. } = &m.functions[0].body[0] else { panic!() };
        let crate::ast::ExprKind::ExternCall(c) = &e.kind else { panic!("{e:?}") };
        assert_eq!(c.module, "math");
        // Only the alias is usable.
        let err = check_src("extern module math as Math { function sqrt(x: float): float; }
                   module M { function f(): float { return math.sqrt(4.0); } }").unwrap_err();
        assert!(err.contains("unknown module `math`"), "{err}");
        // An alias avoids a clash with a Potion module of the same name.
        let g = parse(lex("module Geometry { export function a(): int { return 1; } }").unwrap()).unwrap();
        let mut others = super::Interfaces::new();
        others.insert(g.name.clone(), super::interface(&g));
        let mut m = parse(lex("extern module Geometry as ErlGeometry { function a(): int; } module M { }").unwrap()).unwrap();
        super::check_with(&mut m, &others).unwrap();
        let mut m = parse(lex("extern module Geometry { function a(): int; } module M { }").unwrap()).unwrap();
        assert!(super::check_with(&mut m, &others).unwrap_err().message.contains("same name as a Potion module"));
    }

    #[test]
    fn unused_functions_are_reported() {
        let src = "module M { export function f(): int { return a() + M.b(); } function a(): int { return 1; }
            function b(): int { return 2; } function lonely(): int { return 3; }
            function ping(): int { return pong(); } function pong(): int { return ping(); }
            pure function selfish(n: int64): int64 { return selfish(n); } }";
        let m = parse(lex(src).unwrap()).unwrap();
        let names: Vec<&str> = super::unused_functions(&m).iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, ["lonely", "ping", "pong", "selfish"]);
        let w = super::warnings(&m);
        assert!(w[0].message.contains("`lonely` is never used"), "{}", w[0].message);
        assert_eq!(w[0].span.line, 2);
    }

    #[test]
    fn extern_rust() {
        let check = |src: &str| crate::compile_to_forms(src).map(|_| ()).map_err(|e| e.message);
        let ok = "extern rust module std::cmp as Cmp { pure function max(a: int64, b: int64): int64; }\n\
                  module M { export pure function f(a: int64): int64 { return Cmp.max(a, 0); } }";
        check(ok).unwrap();
        // From code on the BEAM, as a call or a value: through a generated
        // pure function, one per Rust function.
        let src = "extern rust module f64 as F64 { pure function sqrt(x: float): float; }\n\
             module M { export function f(xs: list<float>): (float, list<float>) { return (F64.sqrt(2.0), List.map(xs, F64.sqrt)); } }";
        let out = crate::compile_to_forms(src).unwrap();
        let rust = out.rust.unwrap();
        assert_eq!(rust.matches("fn p_M__rust__f64__sqrt(").count(), 1, "{rust}");
        assert!(out.forms.contains("rust__f64__sqrt"), "{}", out.forms);
        // int to int64 needs a cast, as for any pure function.
        let err = check(
            "extern rust module std::cmp as Cmp { pure function max(a: int64, b: int64): int64; }\n\
             module M { export function f(n: int): int { return Cmp.max(n, 0); } }",
        )
        .unwrap_err();
        assert!(err.contains("int64"), "{err}");
        for (src, want) in [
            ("extern rust module m { pure function f(x: atom): float; } module M {}", "parameter `x` of a Rust function must be `int64`, `float`, `bool`, `string`, `bytes` or a list of these"),
            ("extern rust module m { pure function f(x: float): list<int>; } module M {}", "a Rust function must return `int64`, `float`, `bool`, `string`, `bytes` or a list of these"),
            ("extern rust module m { pure function f(x: float): (float, float); } module M {}", "a Rust function must return `int64`, `float`, `bool`, `string`, `bytes` or a list of these"),
            ("extern rust module m { unchecked pure function f(x: float): float; } module M {}", "leave out `unchecked`"),
            ("extern rust module m { function f(x: float): float; } module M {}", "so they are declared `pure`: write `pure function f(...)`"),
            ("extern rust module m { export function f(x: float): float; } module M {}", "write `export pure function f(...)`"),
            ("extern rust module m { pure export function f(x: float): float; } module M {}", "write `export pure function`"),
            ("extern module m { pure function f(x: float): float; } module M {}", "`pure` is only for functions of an `extern rust module`"),
            ("extern elixir module M2 { export pure function f(x: float): float; } module M {}", "`pure` is only for functions of an `extern rust module`"),
            ("extern rust module m { pure function f<T>(x: float): float; } module M {}", "cannot have type parameters"),
            ("extern rust module std.cmp { pure function f(x: float): float; } module M {}", "a Rust path is written with `::`"),
        ] {
            let err = check(src).unwrap_err();
            assert!(err.contains(want), "{src}: {err}");
        }
        // A Rust call in a pure function is not an unused declaration.
        assert!(crate::compile_to_forms(ok).unwrap().warnings.is_empty());
    }

    #[test]
    fn shared_externs() {
        let shared_src = parse(lex("extern module lists { export function sum(xs: list<int>): int; function hidden(): int; }").unwrap()).unwrap();
        let index = crate::externs::ExternIndex::default().with_file(std::path::Path::new("lists.potion"), &shared_src);
        let others = index.shared().interfaces();
        let check = |src: &str| {
            let mut m = parse(lex(src).unwrap()).unwrap();
            super::check_with(&mut m, &others).map_err(|e| e.message)
        };
        check("module M { function f(): int { return lists.sum([1, 2]); } }").unwrap();
        let err = check("module M { function f(): int { return lists.hidden(); } }").unwrap_err();
        assert!(err.contains("has no function `hidden`"), "{err}");
        // A local block adds to the shared one in its file.
        check("extern module lists { function len(xs: list<int>): int; } module M { function f(): int { return lists.len([]) + lists.sum([]); } }").unwrap();
        // `export` is fine next to a Potion module.
        check("extern module m { export function a(); } module M { export function f() { m.a(); } }").unwrap();
        // Unused extern functions are reported, exported ones are not.
        let m = parse(lex("extern module x { function a(); function b(); } module M { export function f() { x.a(); } }").unwrap()).unwrap();
        let w: Vec<String> = super::warnings(&m).into_iter().map(|w| w.message).collect();
        assert_eq!(w, ["extern function `x.b` is declared but never called in this file"]);
        assert!(super::warnings(&shared_src).iter().any(|w| w.message.contains("`lists.hidden`")));
    }

    #[test]
    fn shared_extern_collisions() {
        use std::path::Path;
        let a = parse(lex("extern module math as Math { export function sqrt(x: float): float; }").unwrap()).unwrap();
        let b = parse(lex("extern module math as Math { export function sqrt(x: float): float; export function pi(): float; }").unwrap()).unwrap();
        let c = parse(lex("extern module my_math as Math { export function cbrt(x: float): float; }").unwrap()).unwrap();
        let d = parse(lex("extern module math as Math { export function pi(): float; }").unwrap()).unwrap();
        let ix = crate::externs::ExternIndex::default().with_file(Path::new("a.potion"), &a);
        let ok = ix.with_file(Path::new("d.potion"), &d).shared();
        assert!(ok.collisions.is_empty());
        assert_eq!(ok.modules["Math"].functions.len(), 2);
        let twice = ix.with_file(Path::new("b.potion"), &b).shared();
        assert_eq!(twice.collisions.len(), 1);
        assert!(twice.collisions[0].message.contains("`Math.sqrt` is exported twice: here and in a.potion:1:"), "{}", twice.collisions[0].message);
        let alias = ix.with_file(Path::new("c.potion"), &c).shared();
        assert!(alias.collisions[0].message.contains("shared as `my_math` here, but as `math` in a.potion:1"), "{}", alias.collisions[0].message);
        // A private block for a shared name must point at the same module.
        let local = parse(lex("extern module other as Math { function f(); } module M { }").unwrap()).unwrap();
        assert!(ok.check_local(&local).unwrap_err().message.contains("is `other` here, but the shared declaration"));
    }

    #[test]
    fn tuples_and_maps() {
        let ok = |body: &str| {
            let src = format!("module M {{ {body} }}");
            check_src(&src).unwrap_or_else(|e| panic!("{src}: {e}"));
        };
        let err = |body: &str, want: &str| {
            let src = format!("module M {{ {body} }}");
            let e = check_src(&src).expect_err(&src);
            assert!(e.contains(want), "{src}: {e}");
        };
        ok("export function f(): (atom, int) { return (#ok, 5); }");
        ok("export function f(): (float, list<int>) { return (1, []); }");
        ok("export function f(): int { let (a, _, (b, c)) = (1, #x, (2, 3)); return a + b + c; }");
        ok("export function f(): map<string, float> { return {\"a\": 1, \"b\": 2.5}; }");
        ok("export function f(): map<float, int> { let m: map<float, int> = {1: 1}; return {...m, 2: 2}; }");
        ok("export function f(): map<atom, float> { let a = {x: 1.5}; let b = {y: 2.5}; return {z: 1, ...a, w: 0, ...b}; }");
        err("export function f(): map<atom, int> { let a = {x: 1}; return {...a, ...{\"y\": 2}}; }", "cannot merge");
        err("export function f(): map<atom, int> { return {...5, a: 1}; }", "needs a map");
        ok("export function f(): float { let m: map<float, float> = {1: 1}; return m[1]; }");
        ok("export function f(): int { let m = {tea: 1}; return m.tea + m[#tea]; }");
        ok("export function f(): bool { return {} == {a: 1} && (1, 2) != (2, 1); }");
        ok("export function f(): bool { let t = (#tea, 2.5); return t == (#tea, 2) && [] == [1.5] && {a: 1.5} != {a: 1}; }");
        ok("export function f(): int { let m = {module: 1, if: 2}; return m.module + m[#if]; }");
        ok("export function f(): map<atom, int> { let a = 1; return {a, b: 2}; }");
        ok("export function f(x: int64): (int,) { return (x,); }");
        ok("export function f(): map<(int, int), list<int>> { return {[(1, 2)]: [3], [(0, 0)]: []}; }");
        err("export function f(): int { let m = {\"tea\": 1}; return m.tea; }", "write `[\"tea\"]`");
        err("export function f(): int { let t = (1, 2); return t[0]; }", "only maps can be indexed");
        err("export function f(): int { let (a, b) = (1, 2, 3); return a; }", "has 2 element(s)");
        err("export function f(): int { let m = {}; return 1; }", "cannot infer the type");
        // Values of different types that can be told apart give a union.
        ok("export function f(): int | string { let m = {a: 1, b: \"x\"}; return m.a; }");
        err("export function f(): int { let m = {a: [1], b: [\"x\"]}; return 1; }", "expected `int`, found `string`");
        err("export function f(): (int, int) { let a = 1; let b = 2; return {a, b}; }", "for a tuple write `(a, b)`");
        err("export function f(): int { let a = 1; let b = 2; let (x, y) = {a, b}; return x; }", "for a tuple write `(a, b)`");
        ok("export function f(): int { let m = {tea: 1, cake: 2}; let {tea} = m; let {cake: c, tea: t} = m; return tea + c + t; }");
        ok("export function f(): float { let m: map<float, (int, float)> = {1: (2, 3)}; let {1: (a, b)} = m; return b + a; }");
        ok("export function f(k: string): int { let m = {\"x\": {y: 1}}; let {[k]: {y}} = unchecked m; return y; }");
        ok("export function f(): int { let ((a, {b}), _) = ((1, {b: 2}), 3); return a + b; }");
        err("export function f(): int { let {a, b} = (1, 2); return a; }", "write `let (a, b) = ...;`");
        ok("export function f(xs: list<int>): int { if (xs == []) { return 0; } let [first, ...rest] = xs; return first + f(rest); }");
        ok("export function f(xs: list<float>): list<float> { return [0, ...xs]; }");
        err("export function f(xs: list<int>): list<float> { return [0.5, ...xs]; }", "expected `list<float>`, found `list<int>`");
        ok("export function f(xs: list<int64>): list<int> { return [...xs, 4, ...[5]]; }");
        ok("export function f(): int { let [(a, {b}), _, ...[(c, _), ..._]] = unchecked [(1, {b: 2}), (3, {b: 4}), (5, {b: 6})]; return a + b + c; }");
        err("export function f(xs: list<int>): int { return xs[0]; }", "let [first, ...rest] = xs;");
        err("export function f(xs: list<int>): list<int> { return [...xs, \"a\"]; }", "type mismatch: expected `int`, found `string`");
        err("export function f(): int { let [a] = (1,); return a; }", "needs a list");
        err("export function f(): int { let m = {\"tea\": 1}; let {tea} = m; return tea; }", "expected `string`, found `#tea`");
        err("export function f(): int { let {a} = 5; return a; }", "needs a map, found `int`");
        ok("export pure function f(): int64 { let t = (1, 2); return 1; }");
        err("export function f(): int { return Math.pi; }", "write `Math.pi()`");
    }

    #[test]
    fn unions_and_match() {
        let run = |body: &str| -> Result<(), String> {
            let src = format!("module M {{ type R = (#ok, int) | (#error, string); {body} }}");
            let mut m = parse(lex(&src).map_err(|e| e.message)?).map_err(|e| e.message)?;
            super::check(&mut m).map_err(|e| e.message)
        };
        let ok = |body: &str| run(body).unwrap_or_else(|e| panic!("{body}: {e}"));
        let err = |body: &str, want: &str| {
            let e = run(body).expect_err(body);
            assert!(e.contains(want), "{body}: {e}");
        };
        // Unions and atom literal types.
        ok("function f(b: bool): R { if (b) { return (#error, \"no\"); } return (#ok, 1); }");
        err("function f(): R { return (#okk, 1); }", "expected `Result<int, string>`, found `(#okk, int)`");
        ok("function f(): R { let r = (#ok, 5); return r; }");
        ok("function f(x: int): int | #none { if (x > 0) { return x; } return #none; }");
        ok("function f(): (#ok, float) | #none { return (#ok, 1); }");
        err("function f(x: int | int64) { }", "cannot be told apart");
        err("function f(x: list<int> | list<string>) { }", "cannot be told apart");
        err("function f(x: bool | atom) { }", "cannot be told apart");
        err("function f(x: int | string): int { return x + 1; }", "cannot be applied to `int | string`");
        ok("type T = list<T>; function f(x: T) { }");
        err("type T = T | int; function f(x: T) { }", "refers to itself with nothing in between");
        err("function f(x: Unknown) { }", "unknown type `Unknown`");
        ok("pure function f(x: int64 | #none): int64 { return 1; }");
        err("pure function f(x: map<string, int>): int64 { return 1; }", "cannot use `map<string, int>` in a pure function yet");
        ok("pure function f(x: string, b: bytes): string { return \"${x}!\"; }");
        ok("function f(s: atom): bool { return s == #error; }");
        // match: exhaustiveness and unreachable arms.
        ok("function f(r: R): string { return match (r) { (#ok, 0) -> \"zero\", (#ok, n) if n > 100 -> \"big\", (#ok, _) -> \"small\", (#error, reason) -> reason, }; }");
        err("function f(r: R): string { return match (r) { (#ok, _) -> \"ok\" }; }", "does not cover `(#error, _)`");
        err("function f(r: R): string { return match (r) { (#ok, n) if n > 0 -> \"pos\", (#error, _) -> \"e\" }; }", "does not cover `(#ok, _)`");
        err("function f(x: int): int { return match (x) { 0 -> 1, 1 -> 2 }; }", "does not cover every `int`");
        err("function f(xs: list<int>): int { return match (xs) { [x, ..._] -> x }; }", "does not cover `[]`");
        err("function f(b: bool): int { return match (b) { true -> 1 }; }", "does not cover `false`");
        ok("function f(b: bool): int { return match (b) { true -> 1, false -> 0 }; }");
        err("function f(x: int): int { return match (x) { _ -> 1, 0 -> 2 }; }", "can never run");
        err("function f(r: R): int { return match (r) { (#ok, n) -> n, (#error, _) -> 0, (#ok, 5) -> 1 }; }", "can never run");
        err("function f(x: int | #none): int { return match (x) { s: string -> 1, _ -> 0 }; }", "can never match");
        err("function f(x: int | #none): int { return match (x) { n: int -> n }; }", "does not cover `#none`");
        err("function f(x: int | string): int { return match (x) { n: int -> n }; }", "does not cover `_: string`");
        err("function f(x: int): int { return match (x) { n: int64 -> 1 }; }", "cannot be checked against `int`");
        err("function f(m: map<atom, int>): int { return match (m) { {tea: int} -> 1, _ -> 0 }; }", "is a type, not a name");
        ok("function f(m: map<atom, int>): int { return match (m) { {tea: (t: int)} -> t, {coffee: 3} -> 3, _ -> 0 }; }");
        // Arms' types.
        ok("function f(x: int): #zero | #many { return match (x) { 0 -> #zero, _ -> #many }; }");
        ok("function f(x: int): atom { let s = match (x) { 0 -> #zero, _ -> #many }; return s; }");
        ok("function f(x: int): float { return match (x) { 0 -> 1, _ -> 2.5 }; }");
        err("function f(x: int): int { let y = match (x) { 0 -> [1], _ -> [\"a\"] }; return 1; }", "cannot be told apart");
        // Guards and block arms.
        err("function g(): bool { return true; } function f(x: int): int { return match (x) { n if g() -> n, _ -> 0 }; }", "a guard can only call the built-in functions");
        ok("function f(m: map<atom, int>): int { return match (m) { _ if unchecked m.tea > 1 -> 1, _ -> 0 }; }");
        err("function f(x: int): int { return 1 + match (x) { 0 -> { return 0; }, _ -> 1 }; }", "only allowed when the `match` is a statement");
        err("function f(x: int): int { let y = match (x) { 0 -> { let z = 1; }, _ -> 1 }; return y; }", "this arm gives no value");
        ok("function f(x: int): int { match (x) { 0 -> { return 1; } _ -> { return 2; } } }");
        ok("function g(x: int) { } function f(x: int) { match (x) { 0 -> g(1), _ -> { g(2); } } g(3); }");
        ok("pure function f(x: int64): int64 { return match (x) { _ -> 1 }; }");
        err("function f(x: int): int { return match (x) { 9..1 -> 1, _ -> 0 }; }", "range is empty");
        // let: patterns must fit the whole type, unless there is an `else`.
        err("function f(r: R): int { let (#ok, n) = r; return n; }", "add `else");
        ok("function f(r: R): int { let (#ok, n) = r else { return 0; }; return n; }");
        err("function f(r: R): int { let (s, n) = r else { return 0; }; return 1; }", "always matches");
        err("function f(r: R): int { let (#ok, n) = r else { let x = 1; }; return n; }", "must leave the function");
        err("function f(x: int): int { let y = x else { return 0; }; return y; }", "needs a pattern");
        ok("function f((a, (b, _)): (int, (int, string))): int { return a + b; }");
        err("function f((#ok, n): R): int { return n; }", "add `else");
        // `?`
        ok("function g(): R { return (#ok, 1); } function f(): R { let x = g()?; return (#ok, x + 1); }");
        ok("function g(): #ok | (#error, string) { return #ok; } function f(): R { g()?; return (#ok, 1); }");
        err("function g(): R { return (#ok, 1); } function f() { let x = g()?; }", "returns nothing (`void`)");
        err("function g(): R { return (#ok, 1); } function f(): (#ok, int) | #none { let x = g()?; return #none; }", "but `f` returns");
        err("function f(x: int): R { let y = x?; return (#ok, y); }", "needs a value with an `(#ok, value)`");
        err("function g(): R { return (#ok, 1); } function f(b: bool): R { let x = b && g()? == 1; return (#ok, 1); }", "cannot be used here");
        err("function g(): R { return (#ok, 1); } function f(x: int): R { return match (x) { _ -> (#ok, g()?) }; }", "cannot be used here");
    }

    #[test]
    fn keyword_patterns() {
        let run = |body: &str| -> Result<(), String> {
            let src = format!("module M {{ {body} }}");
            let mut m = parse(lex(&src).map_err(|e| e.message)?).map_err(|e| e.message)?;
            super::check(&mut m).map_err(|e| e.message)
        };
        // `[k]: m` on a list that also has string keys.
        run("function f(xs: [a: int, b: int, \"y\": int]): int { const k = #b; return match (xs) { [a: n, [k]: m, \"y\": z, ...rest] -> n + m + z, _ -> 0 }; }").unwrap();
        // `[k]` matches some values: the `_` after it can run, and without it `[]` is missing.
        run("function f(xs: [a: int, b: int]): int { const k = #b; return match (xs) { [a: n, [k]: m, ...rest] -> n + m, _ -> 0 }; }").unwrap();
        let e = run("function f(xs: [a: int, b: int]): int { const k = #b; return match (xs) { [a: n, [k]: m, ...rest] -> n + m }; }").unwrap_err();
        assert!(e.contains("does not cover `[]`"), "{e}");
        let e = run("function f(xs: (int, int)): int { const k = (1, 2); return match (xs) { ==k -> 1 }; }").unwrap_err();
        assert!(e.contains("does not cover"), "{e}");
        run("function f(xs: (int, int)): int { const k = (1, 2); return match (xs) { ==k -> 1, _ -> 0 }; }").unwrap();
        // A value that fits no member is still an error.
        let e = run("function f(x: string): int { const k = #b; return match (x) { ==k -> 1, _ -> 0 }; }").unwrap_err();
        assert!(e.contains("it can never equal a value of type `string`"), "{e}");
    }

    #[test]
    fn generics() {
        let run = |src: &str| -> Result<(), String> {
            let mut m = parse(lex(src).map_err(|e| e.message)?).map_err(|e| e.message)?;
            super::check(&mut m).map_err(|e| e.message)
        };
        let ok = |body: &str| {
            let src = format!("module M {{ {body} }}");
            run(&src).unwrap_or_else(|e| panic!("{src}: {e}"));
        };
        let err = |body: &str, want: &str| {
            let src = if body.starts_with("extern") { body.to_string() } else { format!("module M {{ {body} }}") };
            let e = run(&src).expect_err(&src);
            assert!(e.contains(want), "{src}: {e}");
        };
        let first = "function first<T>(xs: list<T>): Option<T> { return match (xs) { [] -> #none, [x, ..._] -> (#ok, x) }; }";
        ok(first);
        ok(&format!("{first} function f(): Option<int> {{ return first([1]); }}"));
        ok(&format!("{first} function f(): (#ok, float) | #none {{ return first([1, 2.5]); }}"));
        err(&format!("{first} function f(): Option<string> {{ return first([1]); }}"), "expected `Option<string>`, found `Option<int>`");
        err(&format!("{first} function f(): int {{ return first([]); }}"), "cannot tell what `T` is");
        ok(&format!("{first} function f<U>(xs: list<U>): Option<U> {{ return first(xs); }}"));
        ok(&format!("{first} function f(xss: list<list<int>>): Option<int> {{ let xs = first(xss)?; return first(xs); }}"));
        ok("function len<T>(xs: list<T>): int { return match (xs) { [] -> 0, [_, ...r] -> 1 + len(r) }; }");
        ok("function e<T>(): list<T> { return []; } function f(): list<int> { let xs: list<int> = e(); return xs; }");
        ok("function same<T>(a: T, b: T): bool { return a == b; } function f(): bool { return same(1, 2.5); }");
        ok("function get<K, V>(m: map<K, V>, k: K): Option<V> { let {[k]: v} = m else { return #none; }; return (#ok, v); }");
        ok("type Pair<A> = (A, A); function f(): Pair<float> { return (1, 2.5); }");
        ok("function f(): Result<int, string> { return (#error, \"x\"); }");
        ok("type Result = int; function f(): Result { return 1; }");
        err("function f<T>(x: T): T { return x + x; }", "cannot be applied to `T` and `T`");
        err("function f<T>(x: T, y: int): bool { return x == y; }", "cannot be applied to `T` and `int`");
        err("function f<T>(x: T): T | #none { return x; }", "may stand for any type");
        err("type Either<A, B> = A | B; function f() { }", "may stand for any type");
        ok("pure function f<T>(x: T): T { return x; }");
        err("pure function f<T: number>(x: T): T { return x; }", "cannot have constraints on its type parameters yet");
        err("function f<T>(x: int): int { return x; }", "not used in its parameters");
        err("function f<t>(x: t): t { return x; }", "uppercase");
        err("function f<T, T>(x: T): T { return x; }", "listed twice");
        err("type T = int; function f<T>(x: T): T { return x; }", "has the name of a type");
        err("function f(x: Result<int>) { }", "takes 2 type argument(s)");
        err("function f(x: Option) { }", "takes 1 type argument(s)");
        err("function f<T>(x: T<int>) { }", "takes no type arguments");
        err("function f<T>(x: T): int { return match (x) { n: int -> n, _ -> 0 }; }", "cannot be checked against `T`");
        err("extern module lists { function reverse<t>(xs: list<t>): list<t>; } module X { }", "uppercase");
        err("extern module lists { function reverse<T>(xs: list<int>): int; } module X { }", "not used in its parameters");
    }
}

/// The type of `sql"..."` literals.
fn sql_type() -> Type {
    Type::untagged("sql")
}

/// The interfaces, and after them the ones they are made from (`interface
/// Live for T: Html.Renderable`), each once.
fn with_parents(list: &[(Type, Span)], others: &Interfaces) -> Vec<(Type, Span)> {
    let mut out: Vec<(Type, Span)> = list.to_vec();
    let mut i = 0;
    while i < out.len() {
        let (t, span) = out[i].clone();
        if let Type::Interface(n, args) = &t {
            if let Some(head) = others.get(n.as_str()).and_then(|x| x.get(INTERFACE)) {
                for (p, _) in head.iface.iter().flat_map(|x| &x.implements) {
                    let p = p.subst(&|v| head.type_params.iter().position(|q| q == v).and_then(|k| args.get(k).cloned())).unwrap_or_else(|_| p.clone());
                    if !out.iter().any(|(q, _)| *q == p) {
                        out.push((p, span));
                    }
                }
            }
        }
        i += 1;
    }
    out
}

/// The constraints of a function, `<T: Live>` as `<T: Live & Html.Renderable>`.
fn bounds_with_parents(bounds: &[Bound], others: &Interfaces) -> Vec<Bound> {
    let mut out = bounds.to_vec();
    for b in &mut out {
        let list: Vec<(Type, Span)> = b.interfaces.iter().map(|t| (t.clone(), b.span)).collect();
        b.interfaces = with_parents(&list, others).into_iter().map(|(t, _)| t).collect();
    }
    out
}

/// The interfaces that an interface is made from.
fn check_parents(module: &Module, others: &Interfaces) -> Result<()> {
    let short = |n: &str| n.rsplit('.').next().unwrap_or(n).to_string();
    let me = short(&module.name);
    for (k, (t, span)) in module.implements.iter().enumerate() {
        let Type::Interface(n, _) = t else {
            return Err(CompileError::new(format!("`{t}` is not an interface: after `:` come the interfaces that `{me}` is made from"), *span));
        };
        let Some(head) = others.get(n.as_str()).and_then(|i| i.get(INTERFACE)) else {
            return Err(CompileError::new(format!("unknown interface `{}`", short(n)), *span));
        };
        if module.implements[..k].iter().any(|(q, _)| matches!(q, Type::Interface(q, _) if q == n)) {
            return Err(CompileError::new(format!("`{}` is listed twice", short(n)), *span));
        }
        if head.iface.as_ref().is_some_and(|i| i.server) {
            return Err(CompileError::new(format!("`{}` is an interface `for server`: `{me}`, which structs implement, cannot be made from it", short(n)), *span));
        }
        if n == crate::ast::JSON_TAGGED || n == crate::ast::SQL_DATABASE {
            return Err(CompileError::new(format!("an interface cannot be made from `{t}`: each declaration lists it itself"), *span));
        }
        let above = with_parents(std::slice::from_ref(&module.implements[k]), others);
        if above.iter().any(|(q, _)| matches!(q, Type::Interface(q, _) if *q == module.name)) {
            return Err(CompileError::new(format!("interface `{me}` is made from itself"), *span));
        }
        for (q, _) in &above {
            let Type::Interface(q, _) = q else { continue };
            for f in module.functions.iter().chain(&module.natives) {
                let name = crate::arity::plain(&f.name);
                if iface_functions(q, others).iter().any(|(n, _)| crate::arity::plain(n) == name) {
                    return Err(CompileError::new(format!("`{name}` is a function of `{}`, which `{me}` is made from: it is not declared again", short(q)), f.span));
                }
            }
        }
    }
    Ok(())
}
