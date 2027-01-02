//! Lowers a type-checked module to Erlang abstract format.
//!
//! The abstract format is the syntax tree the Erlang compiler itself works on
//! (what `epp` produces from a `.erl` file, and what Elixir and LFE generate).
//! We write it as a list of terms (`file:consult` syntax, one form per line) to
//! a `.abstr` file, which `erlc` compiles like any `.erl`. Going through it
//! instead of Core Erlang gives us what Erlang tools expect:
//! * `debug_info` (the forms are stored in the `.beam`, so the debugger,
//!   `cover`, `xref` and Dialyzer work),
//! * Potion file names and line numbers in stack traces (a `-file` attribute
//!   plus each node's line),
//! * `-spec`s derived from Potion types,
//! * a readable `.erl` for free (`erl_pp`, see `potion build --emit-erl`).
//!
//! Naming scheme: a Potion variable `x` becomes `X`; shadowing or a second
//! block binding the same name gets `X@1`, `X@2`, ... (`@` cannot appear in a
//! Potion name, so nothing clashes). Compiler temporaries are `Tmp@<n>`.
//! Only `export` functions are exported. `void` functions return the atom `ok`.
//!
//! A pure function `f/N` becomes three Erlang functions:
//! * `'f$beam'/N`: the real body (its calls go straight to other `$beam` bodies),
//! * `'f$nif'/N`: a NIF stub (listed in `-nifs`) that `on_load` replaces with
//!   the Rust version; until then it just runs `'f$beam'`,
//! * `'f'/N`: the public face; calls `'f$nif'` and, if the NIF answers
//!   `'$potion_fallback'` (argument or result outside the native fast path), runs
//!   `'f$beam'` instead. So results are always identical to pure BEAM code.
//!   (A value that holds a struct is converted on the way, see `nif_convert`.)
//!
//! That is the layout with the `beam_fallback` compile option. Without it (the
//! default) there is no `$beam` body: `'f'/N` calls `'f$nif'` and, if that
//! answers `'$potion_retry'` (recursion or call-count limit of a normal
//! scheduler), `'f$nif_dirty'`, the same code on a dirty CPU scheduler. Both
//! stubs raise `{potion_nif_not_loaded, Module}` until the NIF is loaded.
//! The exception are functions that use `int`: they have a `$beam` body, run
//! when a number leaves 64 bits (`'$potion_fallback'`, or
//! `{'$potion_resume', ...}` from a self tail call's round; see
//! `rustgen::Plan`).
//!
//! Modules with pure functions also get `'$potion_native'/0` (exported; `false`
//! in BEAM, `true` once the NIF is loaded) and an `on_load` hook that loads
//! `<dir of the .beam>/<Module>.so` and ignores failure.

use std::collections::{HashMap, HashSet};

use crate::ast::*;

/// The module as Erlang abstract format: one form per line, each ending in `.`.
/// `source` is the Potion file name recorded for stack traces.
///
/// `limited` names the pure functions whose calls can hit the native limits
/// (see `rustgen::limited_functions`); without `beam_fallback`, only these get
/// the `$nif` / `$nif_dirty` pair, the others are a single NIF under their own name.
/// `nif` names the module that holds the module's native functions (see
/// [`nif_forms`]), without `Potion.`; it is used when the module has pure
/// functions.
///
/// `strict` names the pure functions that reach a Rust function (see
/// `rustgen::rust_functions`); with `beam_fallback` their BEAM copy runs only
/// when the NIF is not loaded.
#[allow(clippy::too_many_arguments)]
pub fn generate(module: &Module, source: &str, beam_fallback: bool, plan: &crate::rustgen::Plan, version: Option<&str>, nif: Option<&str>) -> String {
    crate::ast::show_types_in(&module.name);
    let checked = module.checked_structs.iter().map(|c| (c.name.clone(), c.clone())).collect();
    let outer = CHECKED_STRUCTS.with(|c| c.replace(checked));
    let forms = in_module(Some(&module.name), || with_extern_structs(extern_structs_of(module), || generate_forms(module, source, beam_fallback, plan, version, nif)));
    CHECKED_STRUCTS.with(|c| c.replace(outer));
    forms
}

thread_local! {
    /// The Potion module being compiled: its own struct's values are built
    /// with its record directly, others through their module (see
    /// [`struct_new`]).
    static CURRENT_MODULE: std::cell::RefCell<Option<String>> = Default::default();
}

/// Runs `f` as the code of `module` (`None`: of no Potion module, as an
/// Elixir bridge).
fn in_module<R>(module: Option<&str>, f: impl FnOnce() -> R) -> R {
    let outer = CURRENT_MODULE.with(|c| c.replace(module.map(str::to_string)));
    let result = f();
    CURRENT_MODULE.with(|c| c.replace(outer));
    result
}

thread_local! {
    /// The generic structs of the declaration being compiled (see
    /// [`crate::ast::CheckedStruct`]), by name.
    static CHECKED_STRUCTS: std::cell::RefCell<HashMap<String, crate::ast::CheckedStruct>> = Default::default();
}

/// Generic struct `name` as a run-time check of a value from outside sees
/// it, if it is one whose type arguments choose some of its fields.
fn checked_struct(name: &str) -> Option<crate::ast::CheckedStruct> {
    CHECKED_STRUCTS.with(|c| c.borrow().get(name).cloned())
}

thread_local! {
    /// The extern structs of the declaration being compiled (see
    /// [`ExternStruct`]), by name: their `__struct__` atom and the fields
    /// they list.
    static EXTERN_STRUCTS: std::cell::RefCell<HashMap<String, (String, Vec<StructField>)>> = Default::default();
}

/// Runs `f` with `structs` as the extern structs (see [`extern_struct`]).
pub fn with_extern_structs<R>(structs: HashMap<String, (String, Vec<StructField>)>, f: impl FnOnce() -> R) -> R {
    let outer = EXTERN_STRUCTS.with(|e| e.replace(structs));
    let result = f();
    EXTERN_STRUCTS.with(|e| e.replace(outer));
    result
}

/// The extern structs `module` knows, for [`with_extern_structs`].
pub fn extern_structs_of(module: &Module) -> HashMap<String, (String, Vec<StructField>)> {
    module.known_extern_structs().map(|s| (s.name.clone(), (s.tag.clone(), s.fields.clone()))).collect()
}

/// Extern struct `name`'s `__struct__` atom and listed fields, if it is one.
pub fn extern_struct(name: &str) -> Option<(String, Vec<StructField>)> {
    EXTERN_STRUCTS.with(|e| e.borrow().get(name).cloned())
}

#[allow(clippy::too_many_arguments)]
fn generate_forms(module: &Module, source: &str, beam_fallback: bool, plan: &crate::rustgen::Plan, version: Option<&str>, nif: Option<&str>) -> String {
    let (limited, strict) = (&plan.limited, &plan.strict);
    if module.interface.is_some() {
        return interface_forms(module, source);
    }
    let owned;
    let module = if module.server || module.supervisor.is_some() {
        owned = server_module(module);
        &owned
    } else if module.extern_server {
        // Its own `start` is the compiler's to call.
        let mut m = module.clone();
        m.functions.iter_mut().filter(|f| f.name == "start").for_each(|f| f.name = EXTERN_START.into());
        owned = m;
        &owned
    } else {
        module
    };
    let l = module.span.line.max(1);
    let mut forms: Vec<String> = Vec::new();
    forms.push(format!("{{attribute,1,file,{{{},1}}}}", string_lit(source)));
    forms.push(format!("{{attribute,{l},module,{}}}", atom(&beam_module(&module.name))));

    let entries = &plan.entries;
    let has_pure = module.functions.iter().any(|f| f.pure);

    let mut exports: Vec<String> = module
        .functions
        .iter()
        .filter(|f| f.visibility == Visibility::Export)
        .flat_map(|f| short_arities(f).chain(std::iter::once(f.params.len())).map(|n| format!("{{{},{n}}}", atom(&f.name))))
        .collect();
    let extra = if module.server {
        server_forms(module)
    } else if let Some(sup) = &module.supervisor {
        supervisor_forms(module, sup)
    } else if module.extern_server {
        extern_server_forms(module)
    } else {
        (Vec::new(), Vec::new())
    };
    exports.extend(extra.0.iter().cloned());
    // (An extern server keeps no state: its fields are `start`'s arguments.)
    let state_forms = if module.fields.is_some() && module.supervisor.is_none() && !module.extern_server { migration_forms(module, version) } else { Vec::new() };
    if !state_forms.is_empty() {
        exports.push("{'$potion_state',0}".into());
        if !module.migrations.is_empty() {
            exports.push("{'$potion_migrations',0}".into());
        }
    }
    if has_pure {
        exports.push(format!("{{{},0}}", atom(NATIVE_PROBE)));
    }
    let record = has_record(module).then(|| record_forms(module));
    if let Some((export, _, _)) = &record {
        exports.push(export.clone());
        exports.push(format!("{{{},1}}", atom(IS_STRUCT)));
    }
    forms.push(format!("{{attribute,{l},export,[{}]}}", exports.join(",")));
    if let Some((_, attrs, _)) = &record {
        forms.extend(attrs.iter().cloned());
    }
    let (attrs, extra_forms): (Vec<String>, Vec<String>) = extra.1.into_iter().partition(|f| f.starts_with("{attribute"));
    forms.extend(attrs);
    // A local call always means the module's own function, even if a Potion
    // function shares a name with an auto-imported BIF (`abs/1`, `length/1`, ...).
    // Listing exactly the module's functions (rather than `no_auto_import` for
    // everything) keeps BIFs such as `error/1` callable unqualified in the
    // `.erl` that `erl_pp` prints.
    let own: Vec<String> = module
        .functions
        .iter()
        .flat_map(|f| short_arities(f).chain(std::iter::once(f.params.len())).map(|n| format!("{{{},{n}}}", atom(&f.name))))
        .collect();
    if !own.is_empty() {
        forms.push(format!("{{attribute,{l},compile,[{{no_auto_import,[{}]}}]}}", own.join(",")));
    }

    let nif_module = beam_module(&nif.map(str::to_string).unwrap_or_else(|| format!("{}@nif", module.name)));

    // Pure functions without a wrapper; only unreachable code can call them from
    // non-pure functions, but it must still compile.
    let checkers = Checkers::default();
    let pure_direct: HashSet<String> =
        module.functions.iter().filter(|f| f.pure && !entries.contains(&f.name) && !plan.direct.contains(&f.name)).map(|f| f.name.clone()).collect();
    // A `partial` declaration: each function's lines are in its own file.
    let mut file = 0;
    let file_attr = |k: u32, line: usize| {
        let path = module.parts.get(k as usize).map(|p| p.display().to_string()).unwrap_or_else(|| source.to_string());
        format!("{{attribute,{line},file,{{{},{line}}}}}", string_lit(&path))
    };
    for f in &module.functions {
        if f.span.file != file && !module.parts.is_empty() {
            file = f.span.file;
            forms.push(file_attr(file, f.span.line));
        }
        // A spec for every Potion function that exists under its own name on the BEAM.
        if !f.pure || entries.contains(&f.name) || plan.direct.contains(&f.name) {
            forms.push(spec(f, &f.name));
        }
        if plan.direct.contains(&f.name) {
            // It takes or gives functions, or is generic, so the BEAM runs
            // its copy.
            let (l, args) = wrapper_args(f);
            forms.push(function(l, &f.name, args.len(), &[clause(l, &args, &[local(l, &beam_name(&f.name), &args)])]));
        }
        if f.pure {
            // The BEAM copy: its calls go to other BEAM copies, or through the
            // NIFs of functions that may run long (see `rustgen::Plan`).
            let copy = || FnGen {
                pure: true,
                checkers: checkers.clone(),
                via_nif: plan.via_nif.get(&f.name).cloned().unwrap_or_default(),
                rust_nif: (!beam_fallback || plan.higher.contains(&f.name) && !plan.rust_nifs.is_empty()).then(|| nif_module.clone()),
                rust_or_body: beam_fallback,
                ..Default::default()
            };
            let resumes = plan.resumes(&f.name);
            // The BEAM copy going on from the round of a loop of the body.
            let entries_at = |forms: &mut Vec<String>| {
                if let (Some(crate::rustgen::Rounds::Loops(loops)), true) = (resumes, entries.contains(&f.name)) {
                    for l in loops {
                        forms.extend(copy().function(&round_entry(f, l), &format!("{}@{}", beam_name(&f.name), l.k)));
                    }
                }
            };
            if beam_fallback {
                if entries.contains(&f.name) {
                    forms.push(dispatch_back(f, &nif_module, strict.contains(&f.name), resumes, &checkers));
                }
                forms.extend(copy().function(f, &beam_name(&f.name)));
                entries_at(&mut forms);
            } else if plan.beam.contains(&f.name) {
                // `int`: when a number leaves 64 bits, the BEAM copy takes over.
                // Or a function the BEAM always runs the copy of.
                if entries.contains(&f.name) {
                    forms.push(dispatch_back(f, &nif_module, limited.contains(&f.name), resumes, &checkers));
                }
                forms.extend(copy().function(f, &beam_name(&f.name)));
                entries_at(&mut forms);
            } else if entries.contains(&f.name) && limited.contains(&f.name) {
                forms.push(dispatch(f, RETRY, &nif_module, Some(&nif_module), &checkers));
            } else if entries.contains(&f.name) {
                // Cannot hit the limits: the native function itself.
                let (l, args) = wrapper_args(f);
                let (mut body, nargs) = nif_args(l, f, &args, &checkers);
                body.push(nif_convert(l, &f.ret, remote(l, &nif_module, &f.name, &nargs), false, &checkers));
                forms.push(function(l, &f.name, args.len(), &[clause(l, &args, &body)]));
            }
        } else {
            let gen = FnGen {
                pure_direct: pure_direct.clone(),
                native_only: !beam_fallback,
                checkers: checkers.clone(),
                files: if module.parts.is_empty() { vec![source.to_string()] } else { module.parts.iter().map(|p| p.display().to_string()).collect() },
                in_tests: module.tests.part.is_some() || module.tests.dir,
                ..Default::default()
            };
            forms.extend({ gen }.function(f, &f.name));
        }
        // `greet/1` and `greet/2` for `greet(name, greeting = ..., another = ...)`:
        // each fills in the defaults it leaves out.
        if !f.pure || entries.contains(&f.name) || plan.direct.contains(&f.name) {
            let l = f.span.line.max(1);
            let hidden = f.hidden_count();
            let given = f.params.len() - hidden;
            for arity in short_arities(f) {
                let n = arity - hidden;
                let mut vars: Vec<String> = (1..=n).map(|i| var(l, &format!("Arg@{i}"))).collect();
                let mut args = vars.clone();
                args.extend(f.params[n..given].iter().map(|p| const_code(l, p.default.as_ref().expect("defaults come last"))));
                // What the type parameters are comes last, at every arity.
                let types: Vec<String> = (1..=hidden).map(|i| var(l, &format!("Type@{i}"))).collect();
                vars.extend(types.iter().cloned());
                args.extend(types);
                let call = format!("{{call,{l},{{atom,{l},{}}},[{}]}}", atom(&f.name), args.join(","));
                forms.push(function(l, &f.name, arity, &[clause(l, &vars, &[call])]));
            }
        }
    }

    if file != 0 {
        forms.push(file_attr(0, l));
    }
    forms.extend(state_forms);
    forms.extend(record.map(|(_, _, new)| new));
    if has_pure {
        // '$potion_native'() -> NifModule:'$potion_native'().
        forms.push(function(l, NATIVE_PROBE, 0, &[clause(l, &[], &[remote(l, &nif_module, NATIVE_PROBE, &[])])]));
    }

    forms.extend(extra_forms);
    if module.server {
        forms.extend(handle_info(module, &checkers));
    }

    if has_record(module) {
        let fields: Vec<(String, Type)> = module.fields.iter().flatten().map(|f| (f.name.clone(), f.ty.clone())).collect();
        forms.push(struct_checker(module.span.line.max(1), IS_STRUCT, &module.name, &fields, &checkers));
    }

    // Run-time checks of values from outside: lists, tuples, maps (generated
    // last: a checker can register the checkers of its element types).
    let mut k = 0;
    while k < checkers.borrow().types.len() {
        let ty = checkers.borrow().types[k].clone();
        let within = checkers.borrow().within[k].clone();
        checkers.borrow_mut().making = within;
        forms.extend(checker(l, k, &ty, &checkers));
        k += 1;
    }
    checkers.borrow_mut().making.clear();
    // The NIF conversions (one can need another).
    let mut k = 0;
    while k < checkers.borrow().nif.len() {
        let (ty, to) = checkers.borrow().nif[k].clone();
        forms.push(nif_conversion(l, k, &ty, to, &checkers));
        k += 1;
    }

    let last = module.functions.iter().map(|f| f.span.line).max().unwrap_or(l) + 1;
    forms.push(format!("{{eof,{last}}}"));
    let mut out = String::new();
    for f in forms {
        out.push_str(&f);
        out.push_str(".\n");
    }
    out
}

/// The shorter arities a function has on the BEAM, one for each parameter
/// with a default (none for a server's handlers, called by the runtime).
/// The arguments the compiler adds (what type parameters are) come last at
/// each of them.
fn short_arities(f: &Function) -> impl Iterator<Item = usize> + '_ {
    let hidden = f.hidden_count();
    let given = f.params.len() - hidden;
    let first = if f.handler.is_some() { given } else { f.params[..given].iter().position(|p| p.default.is_some()).unwrap_or(given) };
    (first..given).map(move |n| n + hidden)
}

/// Exported by modules with pure functions: `true` iff the native NIF is loaded.
pub const NATIVE_PROBE: &str = "$potion_native";
/// What a NIF returns when it declines a call; the wrapper then runs the BEAM body.
pub const FALLBACK: &str = "$potion_fallback";

pub fn beam_name(f: &str) -> String {
    format!("{f}$beam")
}

pub fn nif_name(f: &str) -> String {
    format!("{f}$nif")
}

pub fn dirty_nif_name(f: &str) -> String {
    format!("{f}$nif_dirty")
}

/// What `f$nif` returns when it hit a normal-scheduler limit (no BEAM copy).
pub const RETRY: &str = "$potion_retry";

/// What a NIF of a function with a self tail call returns, with the
/// parameters at the start of its round, when a number left 64 bits: the
/// BEAM copy goes on from that round (`{'$potion_resume', A1, ..., An}`).
pub const RESUME: &str = "$potion_resume";

/// Pure functions that get a wrapper and a NIF entry point: the exported ones and
/// the ones called from (reachable) non-pure code. Pure functions only called by
/// other pure functions run natively inside the NIF and as `$beam` bodies, and
/// need no wrapper. This matters: the compiler drops unused local functions, and
/// `load_nif` fails if any function the library implements is missing.
pub fn native_entries(module: &Module) -> HashSet<String> {
    let by_name: HashMap<&str, &Function> = module.functions.iter().map(|f| (f.name.as_str(), f)).collect();
    let mut entries = HashSet::new();
    let mut seen = HashSet::new();
    let mut stack: Vec<&Function> = Vec::new();
    for f in &module.functions {
        if f.visibility == Visibility::Export {
            if f.pure {
                entries.insert(f.name.clone());
            } else if seen.insert(f.name.as_str()) {
                stack.push(f);
            }
        }
    }
    while let Some(f) = stack.pop() {
        let mut calls = Vec::new();
        for s in &f.body {
            stmt_calls(s, &mut calls);
        }
        for name in calls {
            let callee = by_name[name.as_str()];
            if callee.pure {
                entries.insert(name);
            } else if seen.insert(callee.name.as_str()) {
                stack.push(callee);
            }
        }
    }
    entries
}

/// Whether a function type of parameters `ps` has any number of them.
fn any_number(ps: &[Type]) -> bool {
    ps.iter().any(|p| *p == Type::Rest || matches!(p, Type::Var(n) if many(n)))
}

fn stmt_calls(s: &Stmt, out: &mut Vec<String>) {
    s.exprs().into_iter().for_each(|e| expr_calls(e, out));
    s.blocks().into_iter().flatten().for_each(|s| stmt_calls(s, out));
}

fn expr_calls(e: &Expr, out: &mut Vec<String>) {
    if let ExprKind::Call(name, _) = &e.kind {
        out.push(name.clone());
    }
    e.children().into_iter().for_each(|a| expr_calls(a, out));
}

/// `-spec f(T1, ...) -> R.` from the Potion signature.
fn spec(f: &Function, name: &str) -> String {
    let l = f.span.line;
    // A type parameter that appears once is any term (`_`): erlc warns about
    // a type variable used only once.
    let mut count: HashMap<String, usize> = HashMap::new();
    fn walk(t: &Type, count: &mut HashMap<String, usize>) {
        match t {
            Type::Var(n) => *count.entry(n.clone()).or_default() += 1,
            Type::List(e) => walk(e, count),
            Type::Map(k, v) => {
                walk(k, count);
                walk(v, count);
            }
            Type::Tuple(ts) => ts.iter().for_each(|t| walk(t, count)),
            // One of the types: a variable once in each is used once.
            Type::Union(ts) => {
                let mut most: HashMap<String, usize> = HashMap::new();
                for t in ts {
                    let mut own = HashMap::new();
                    walk(t, &mut own);
                    for (n, k) in own {
                        let m = most.entry(n).or_default();
                        *m = k.max(*m);
                    }
                }
                for (n, k) in most {
                    *count.entry(n).or_default() += k;
                }
            }
            // (A `pid<T>` is `pid()`: its `T` is not written.)
            Type::Fn(ps, r) => {
                ps.iter().for_each(|t| walk(t, count));
                walk(r, count);
            }
            _ => {}
        }
    }
    f.params.iter().for_each(|p| walk(&p.ty, &mut count));
    walk(&f.ret, &mut count);
    let once = |t: &Type| {
        // (Typed clauses may return a `T` or a `list<T>`.)
        crate::ast::lenient(|| t.subst(&|n| (count.get(n) == Some(&1)).then(|| Type::Var("_".into())))).unwrap_or_else(|_| t.clone())
    };
    let args: Vec<String> = f.params.iter().map(|p| type_spec(l, &once(&p.ty))).collect();
    format!(
        "{{attribute,{l},spec,{{{{{},{}}},[{{type,{l},'fun',[{{type,{l},product,[{}]}},{}]}}]}}}}",
        atom(name),
        f.params.len(),
        args.join(","),
        type_spec(l, &once(&f.ret))
    )
}

/// The Erlang type of a Potion type: `int` is `integer()`, `int64` the i64 range,
/// `bool` is `boolean()`, `void` the atom `ok`, `string` is `binary()`,
/// `list<T>` is `[T]`.
fn type_spec(l: usize, ty: &Type) -> String {
    match ty {
        Type::Native(n, _) if n == crate::ast::UNKNOWN => format!("{{type,{l},term,[]}}"),
        Type::Native(n, _) if n == "stream" => format!("{{type,{l},function,[]}}"),
        Type::Native(..) => match ty.tagged_parts().expect("a tagged type").0 {
            k if k.record.is_some() => format!("{{type,{l},tuple,any}}"),
            k => format!("{{type,{l},{},[]}}", k.erlang),
        },
        Type::Int => format!("{{type,{l},integer,[]}}"),
        Type::Int64 => format!(
            "{{type,{l},range,[{{op,{l},'-',{{integer,{l},{}}}}},{{integer,{l},{}}}]}}",
            i64::MIN.unsigned_abs(),
            i64::MAX
        ),
        Type::Float => format!("{{type,{l},float,[]}}"),
        Type::Bool => format!("{{type,{l},boolean,[]}}"),
        Type::Void => format!("{{atom,{l},ok}}"),
        Type::Atom => format!("{{type,{l},atom,[]}}"),
        Type::String | Type::Bytes => format!("{{type,{l},binary,[]}}"),
        Type::List(elem) => format!("{{type,{l},list,[{}]}}", type_spec(l, elem)),
        Type::Tuple(items) => {
            let items: Vec<String> = items.iter().map(|t| type_spec(l, t)).collect();
            format!("{{type,{l},tuple,[{}]}}", items.join(","))
        }
        Type::Map(k, v) => format!(
            "{{type,{l},map,[{{type,{l},map_field_assoc,[{},{}]}}]}}",
            type_spec(l, k),
            type_spec(l, v)
        ),
        Type::AtomLit(a) => format!("{{atom,{l},{}}}", atom(a)),
        Type::Union(ms) => {
            let ms: Vec<String> = ms.iter().map(|t| type_spec(l, t)).collect();
            format!("{{type,{l},union,[{}]}}", ms.join(","))
        }
        Type::Var(n) if crate::ast::keyed(n).is_some() => format!("{{type,{l},term,[]}}"),
        Type::Var(n) => format!("{{var,{l},'{n}'}}"),
        Type::Server(_) => format!("{{type,{l},union,[{{type,{l},pid,[]}},{{type,{l},atom,[]}},{{type,{l},tuple,[{{type,{l},atom,[]}},{{type,{l},atom,[]}}]}},{{type,{l},tuple,[{{atom,{l},via}},{{type,{l},atom,[]}},{{type,{l},term,[]}}]}}]}}"),
        // `Fn<..., Request, Reply>`: any number of parameters.
        Type::Fn(ps, ret) if any_number(ps) => format!("{{type,{l},'fun',[{{type,{l},any}},{}]}}", type_spec(l, ret)),
        Type::Fn(ps, ret) => {
            let ps: Vec<String> = ps.iter().map(|t| type_spec(l, t)).collect();
            format!("{{type,{l},'fun',[{{type,{l},product,[{}]}},{}]}}", ps.join(","), type_spec(l, ret))
        }
        Type::Rest => format!("{{type,{l},term,[]}}"),
        Type::Struct(n, _) => struct_spec(l, n),
        // A recursive type would need a named `-type`: any term.
        Type::Rec(..) => format!("{{type,{l},term,[]}}"),
        // A list, a map, a stream or a struct.
        Type::Interface(i, items) if i == ITERABLE && items.len() == 1 => format!(
            "{{type,{l},union,[{{type,{l},list,[{}]}},{{type,{l},map,any}},{{type,{l},function,[]}},{}]}}",
            type_spec(l, &items[0]),
            any_struct_spec(l)
        ),
        // Any struct that implements it.
        Type::Interface(..) => any_struct_spec(l),
        Type::Named(..) | Type::Pattern(..) => unreachable!("the parser resolves type names"),
    }
}

/// An interface's module: for each function that can be called on a value
/// of the interface (its first parameter is the `T`, and no other one), a
/// function that calls the value's own:
/// `label(V) -> 'Potion.iface@':call(V, label, [])`.
/// The functions of an interface that a value finds: those whose first
/// parameter is the `T`, and no other one.
fn dispatched(module: &Module) -> Vec<&Function> {
    let target = module.interface.as_ref().map(|d| d.target.clone()).unwrap_or_default();
    let t = Type::Var(target.clone());
    let mentions = |ty: &Type| {
        let mut vs = Vec::new();
        ty.vars(&mut vs);
        vs.contains(&target)
    };
    let mut fs: Vec<&Function> = module.functions.iter().chain(&module.natives).filter(|f| f.params.first().map(|p| &p.ty) == Some(&t) && !f.params[1..].iter().any(|p| mentions(&p.ty))).collect();
    fs.sort_by(|a, b| a.name.cmp(&b.name));
    fs
}

fn interface_forms(module: &Module, source: &str) -> String {
    let l = module.span.line.max(1);
    let fs = dispatched(module);
    let mut forms = vec![
        format!("{{attribute,1,file,{{{},1}}}}", string_lit(source)),
        format!("{{attribute,{l},module,{}}}", atom(&beam_module(&module.name))),
        format!("{{attribute,{l},export,[{}]}}", fs.iter().map(|f| format!("{{{},{}}}", atom(&f.name), f.params.len())).collect::<Vec<_>>().join(",")),
    ];
    for f in &fs {
        let l = f.span.line.max(1);
        let vars: Vec<String> = (0..f.params.len()).map(|i| var(l, &format!("A{i}"))).collect();
        let name = format!("{{atom,{l},{}}}", atom(&f.name));
        // `for server`: a `call` waits its `timeout`, a `cast` does not.
        let call = match &f.handler {
            Some(Handler::Call { timeout }) => remote(l, IFACE_MODULE, "server_call", &[vars[0].clone(), name, list_of(l, &vars[1..]), int_lit(l, *timeout as i128)]),
            Some(Handler::Cast) => remote(l, IFACE_MODULE, "server_cast", &[vars[0].clone(), name, list_of(l, &vars[1..])]),
            _ => remote(l, IFACE_MODULE, iface_send(&f.ret), &[vars[0].clone(), name, list_of(l, &vars[1..])]),
        };
        forms.push(format!("{{function,{l},{},{},[{{clause,{l},[{}],[],[{call}]}}]}}", atom(&f.name), f.params.len(), vars.join(",")));
    }
    let last = module.functions.iter().chain(&module.natives).map(|f| f.span.line).max().unwrap_or(l) + 1;
    forms.push(format!("{{eof,{last}}}"));
    let mut out = String::new();
    for f in forms {
        out.push_str(&f);
        out.push_str(".\n");
    }
    out
}

/// The atom that tells struct `name`'s values apart: the module of its
/// record (`'Potion.User'`), or an extern struct's `__struct__`
/// (`'Elixir.Plug.Conn'`).
pub fn struct_atom(name: &str) -> String {
    extern_struct(name).map(|(tag, _)| tag).unwrap_or_else(|| beam_module(name))
}

/// The function of a struct's module that builds a value from all its
/// fields, in the order of the struct's definition (exported: another
/// module cannot build the record before the struct's module is loaded).
pub const NEW_STRUCT: &str = "$potion_new";

/// The function of a struct's module that says whether a value is one of
/// its structs, with fields of their types (exported). Where a field's type
/// uses a type parameter, what that stands for is not known there: the
/// module that checks a `Box<int>` looks at the fields itself (see
/// [`type_test`]).
pub const IS_STRUCT: &str = "$potion_is";

// Struct values on the BEAM. Every struct value that generated code
// builds, reads, changes, matches or tests goes through the functions
// below, so that how one looks is decided here: a native record (OTP 29),
// `#'Potion.User':'User'{name = ..., age = ...}`, declared and exported by
// the struct's own module (see [`record_forms`]). A struct of an `extern
// elixir module` is Elixir's: a map with its `__struct__`.

/// Struct `name`'s record: its module and its name (the last part of the
/// struct's name), `{'Potion.Shop.Item', 'Item'}`.
fn struct_record(name: &str) -> (String, String) {
    (beam_module(name), name.rsplit('.').next().unwrap_or(name).to_string())
}

/// The record of struct `name` as abstract format names one elsewhere
/// (an Erlang tuple, not a tuple expression).
fn record_name(name: &str) -> String {
    let (m, n) = struct_record(name);
    format!("{{{},{}}}", atom(&m), atom(&n))
}

/// Whether the module declares a record: a struct, a server (its state) or
/// an extern server (what its `start` is given).
fn has_record(module: &Module) -> bool {
    module.fields.is_some() && module.supervisor.is_none()
}

/// A struct module's record: its export of [`NEW_STRUCT`], the attributes
/// that declare and export the record (the fields, in the order of the
/// definition, without defaults: values are always built whole), and the
/// function [`NEW_STRUCT`].
fn record_forms(module: &Module) -> (String, Vec<String>, String) {
    let l = module.span.line.max(1);
    let fields = module.fields.as_deref().unwrap_or_default();
    let (_, name) = struct_record(&module.name);
    let decl: Vec<String> = fields.iter().map(|f| format!("{{record_field,{l},{{atom,{l},{}}}}}", atom(&f.name))).collect();
    let attrs = vec![
        format!("{{attribute,{l},native_record,{{{},[{}]}}}}", atom(&name), decl.join(",")),
        format!("{{attribute,{l},export_record,[{}]}}", atom(&name)),
        // In the `.erl` that `--emit-erl` and a package hold, the record is
        // in the Potion file: not a header file, as the warning would say.
        format!("{{attribute,{l},compile,[nowarn_native_record_header]}}"),
    ];
    let vars: Vec<String> = (1..=fields.len()).map(|i| var(l, &format!("F{i}"))).collect();
    let values: Vec<(String, String)> = fields.iter().zip(&vars).map(|(f, v)| (f.name.clone(), v.clone())).collect();
    let new = function(l, NEW_STRUCT, fields.len(), &[clause(l, &vars, &[struct_new(l, &module.name, &values)])]);
    (format!("{{{},{}}}", atom(NEW_STRUCT), fields.len()), attrs, new)
}

/// `is_record(V, 'Potion.User', 'User')`: a guard that the value is of
/// that struct (its fields are not checked).
fn struct_test(l: usize, name: &str, v: &str) -> String {
    if let Some((tag, _)) = extern_struct(name) {
        let key = format!("{{atom,{l},'__struct__'}}");
        let is_map = remote(l, "erlang", "is_map", &[v.to_string()]);
        let has = remote(l, "erlang", "is_map_key", &[key.clone(), v.to_string()]);
        let eq = op2(l, "=:=", remote(l, "erlang", "map_get", &[key, v.to_string()]), format!("{{atom,{l},{}}}", atom(&tag)));
        return op2(l, "andalso", is_map, op2(l, "andalso", has, eq));
    }
    let (m, n) = struct_record(name);
    remote(l, "erlang", "is_record", &[v.to_string(), format!("{{atom,{l},{}}}", atom(&m)), format!("{{atom,{l},{}}}", atom(&n))])
}

/// A guard that the value `v` is of some struct of the program (a value of
/// an interface): a record.
fn any_struct_test(l: usize, v: &str) -> String {
    remote(l, "erlang", "is_record", &[v.to_string()])
}

/// A guard that the value `v` may be an `Iterable`: a list, a map, a stream
/// (a fun of no arguments) or a struct (which one implements it is not
/// checked).
fn iterable_test(l: usize, v: &str) -> String {
    let bif = |name: &str| remote(l, "erlang", name, &[v.to_string()]);
    let some = op2(l, "orelse", op2(l, "orelse", bif("is_list"), bif("is_map")), remote(l, "erlang", "is_function", &[v.to_string(), int_lit(l, 0)]));
    op2(l, "orelse", some, any_struct_test(l, v))
}

/// The value of struct `name` with `fields`: all of them, in the order of
/// the struct's definition, each with the expression of its value. The
/// struct's own module builds its record; another module calls the
/// struct's [`NEW_STRUCT`].
fn struct_new(l: usize, name: &str, fields: &[(String, String)]) -> String {
    if let Some((tag, _)) = extern_struct(name) {
        let mut parts = vec![format!("{{map_field_assoc,{l},{{atom,{l},'__struct__'}},{{atom,{l},{}}}}}", atom(&tag))];
        for (f, v) in fields {
            parts.push(format!("{{map_field_assoc,{l},{{atom,{l},{}}},{v}}}", atom(f)));
        }
        return format!("{{map,{l},[{}]}}", parts.join(","));
    }
    if CURRENT_MODULE.with(|c| c.borrow().as_deref() == Some(name)) {
        let (_, n) = struct_record(name);
        let parts: Vec<String> = fields.iter().map(|(f, v)| format!("{{record_field,{l},{{atom,{l},{}}},{v}}}", atom(f))).collect();
        return format!("{{record,{l},{},[{}]}}", atom(&n), parts.join(","));
    }
    let values: Vec<String> = fields.iter().map(|(_, v)| v.clone()).collect();
    remote(l, &beam_module(name), NEW_STRUCT, &values)
}

/// Field `field` of `value`, a value of struct `name`. In a guard, a value
/// that is not one makes the guard fail.
fn struct_get(l: usize, name: &str, value: String, field: &str, in_guard: bool) -> String {
    if extern_struct(name).is_some() {
        let f = if in_guard { ("erlang", "map_get") } else { ("maps", "get") };
        return remote(l, f.0, f.1, &[format!("{{atom,{l},{}}}", atom(field)), value]);
    }
    format!("{{record_field,{l},{value},{},{{atom,{l},{}}}}}", record_name(name), atom(field))
}

/// `value`, of struct `name`, with `fields` replaced.
fn struct_set(l: usize, name: &str, value: String, fields: &[(String, String)]) -> String {
    if extern_struct(name).is_some() {
        let parts: Vec<String> = fields.iter().map(|(f, v)| format!("{{map_field_assoc,{l},{{atom,{l},{}}},{v}}}", atom(f))).collect();
        return format!("{{map,{l},{value},[{}]}}", parts.join(","));
    }
    let parts: Vec<String> = fields.iter().map(|(f, v)| format!("{{record_field,{l},{{atom,{l},{}}},{v}}}", atom(f))).collect();
    format!("{{record,{l},{value},{},[{}]}}", record_name(name), parts.join(","))
}

/// A pattern of the values of struct `name` whose `fields` match their
/// patterns (the other fields are not looked at).
fn struct_pattern(l: usize, name: &str, fields: &[(String, String)]) -> String {
    if let Some((tag, _)) = extern_struct(name) {
        let mut parts = vec![format!("{{map_field_exact,{l},{{atom,{l},'__struct__'}},{{atom,{l},{}}}}}", atom(&tag))];
        for (f, p) in fields {
            parts.push(format!("{{map_field_exact,{l},{{atom,{l},{}}},{p}}}", atom(f)));
        }
        return format!("{{map,{l},[{}]}}", parts.join(","));
    }
    let parts: Vec<String> = fields.iter().map(|(f, p)| format!("{{record_field,{l},{{atom,{l},{}}},{p}}}", atom(f))).collect();
    format!("{{record,{l},{},[{}]}}", record_name(name), parts.join(","))
}

/// The type of struct `name`'s values in a `-spec`: `#'Potion.User':'User'{}`.
fn struct_spec(l: usize, name: &str) -> String {
    if let Some((tag, _)) = extern_struct(name) {
        return format!(
            "{{type,{l},map,[{{type,{l},map_field_exact,[{{atom,{l},'__struct__'}},{{atom,{l},{}}}]}},{{type,{l},map_field_assoc,[{{type,{l},atom,[]}},{{type,{l},term,[]}}]}}]}}",
            atom(&tag)
        );
    }
    let (m, n) = struct_record(name);
    format!("{{type,{l},record,[{{tuple,{l},[{{atom,{l},{}}},{{atom,{l},{}}}]}}]}}", atom(&m), atom(&n))
}

/// The type of any struct's values in a `-spec` (a spec has no type for
/// any record).
fn any_struct_spec(l: usize) -> String {
    format!("{{type,{l},term,[]}}")
}

/// The types whose checker functions `'$potion_is_<n>'/1` the module needs
/// (and its other functions made last, the NIF conversions).
type Checkers = std::rc::Rc<std::cell::RefCell<CheckerList>>;

#[derive(Default)]
struct CheckerList {
    /// The types, by checker number.
    types: Vec<Type>,
    /// For each checker, the generic structs whose checkers led to it, its
    /// own type last when it is one.
    within: Vec<Vec<Type>>,
    /// The `within` of the checker being made.
    making: Vec<Type>,
    /// The conversions to (`true`) and from the NIF (see [`nif_convert`]),
    /// by number.
    nif: Vec<(Type, bool)>,
}

/// `v`, a value of type `t`, as the NIF reads it (`to`), or a NIF's answer
/// `v` as BEAM code holds it. Only a value that holds a struct differs
/// (see [`crate::rusttypes::holds_struct`]): it goes through a function of
/// the module, `'$potion_to_nif_<k>'/1` or `'$potion_from_nif_<k>'/1`.
fn nif_convert(l: usize, t: &Type, v: String, to: bool, checkers: &Checkers) -> String {
    if !crate::rusttypes::holds_struct(t) {
        return v;
    }
    let k = {
        let mut list = checkers.borrow_mut();
        match list.nif.iter().position(|(ty, d)| ty == t && *d == to) {
            Some(k) => k,
            None => {
                list.nif.push((t.clone(), to));
                list.nif.len() - 1
            }
        }
    };
    local(l, &nif_conversion_name(k, to), &[v])
}

fn nif_conversion_name(k: usize, to: bool) -> String {
    format!("$potion_{}_nif_{k}", if to { "to" } else { "from" })
}

/// Conversion `k` of a type that holds a struct (see [`nif_convert`]):
/// a struct is the tuple of its fields (in [`crate::rusttypes::fields`]'
/// order, as the Rust side reads it), a union `{I, V}` with the number of
/// its member, picked by [`member_test`]; lists, tuples and recursive
/// types convert their parts.
///
/// Towards the NIF, a value that does not fit becomes `#{}`, which no type
/// of a pure function reads: the NIF finds a wrong argument there, and does
/// what it does with one today (`badarg`, or the BEAM copy runs with the
/// arguments as given).
fn nif_conversion(l: usize, k: usize, t: &Type, to: bool, checkers: &Checkers) -> String {
    let name = nif_conversion_name(k, to);
    let conv = |t: &Type, v: String| nif_convert(l, t, v, to, checkers);
    let tuple = |items: Vec<String>| format!("{{tuple,{l},[{}]}}", items.join(","));
    let v = var(l, "V");
    let mut clauses: Vec<String> = match t {
        Type::Struct(n, _) => {
            let fields = crate::rusttypes::fields(t);
            let vars: Vec<String> = (1..=fields.len()).map(|i| var(l, &format!("F{i}"))).collect();
            if to {
                let matched: Vec<(String, String)> = fields.iter().zip(&vars).map(|((f, _), x)| (f.clone(), x.clone())).collect();
                let items = fields.iter().zip(&vars).map(|((_, ft), x)| conv(ft, x.clone())).collect();
                vec![clause(l, &[struct_pattern(l, n, &matched)], &[tuple(items)])]
            } else {
                let values: Vec<(String, String)> = fields.iter().zip(&vars).map(|((f, ft), x)| (f.clone(), conv(ft, x.clone()))).collect();
                vec![clause(l, &[tuple(vars.clone())], &[struct_new(l, n, &values)])]
            }
        }
        Type::Tuple(ts) => {
            let vars: Vec<String> = (1..=ts.len()).map(|i| var(l, &format!("E{i}"))).collect();
            let items = ts.iter().zip(&vars).map(|(et, x)| conv(et, x.clone())).collect();
            vec![clause(l, &[tuple(vars.clone())], &[tuple(items)])]
        }
        // (Not tail recursive, as `lists:map`.)
        Type::List(e) => {
            let (h, rest) = (var(l, "H"), var(l, "T"));
            let more = local(l, &name, &[rest.clone()]);
            vec![
                clause(l, &[format!("{{cons,{l},{h},{rest}}}")], &[format!("{{cons,{l},{},{more}}}", conv(e, h.clone()))]),
                clause(l, &[format!("{{nil,{l}}}")], &[format!("{{nil,{l}}}")]),
            ]
        }
        // The members in order: a value that is not one of those before
        // is the next one when its test tells it from those after it,
        // without looking into recursive types if that is enough; the
        // last one needs no test (a wrong value fails in its conversion,
        // or when the NIF reads it).
        Type::Union(ms) if to => ms
            .iter()
            .enumerate()
            .map(|(i, m)| {
                let value = tuple(vec![int_lit(l, i as i128), conv(m, v.clone())]);
                if i + 1 == ms.len() {
                    return clause(l, &[v.clone()], &[value]);
                }
                let depth = if ms[i + 1..].iter().all(|o| Type::disjoint_without_unfolding(m, o)) { RECURSION_DEPTH } else { 0 };
                format!("{{clause,{l},[{v}],[[{}]],[{value}]}}", member_test(l, m, &v, depth))
            })
            .collect(),
        Type::Union(ms) => ms.iter().enumerate().map(|(i, m)| clause(l, &[tuple(vec![int_lit(l, i as i128), v.clone()])], &[conv(m, v.clone())])).collect(),
        // One level of the definition: where it holds itself, this function again.
        Type::Rec(..) => vec![clause(l, &[v.clone()], &[conv(&t.unfold(), v.clone())])],
        _ => unreachable!("only a type that holds a struct is converted"),
    };
    if to && !matches!(t, Type::Rec(..) | Type::Union(_)) {
        clauses.push(clause(l, &[format!("{{var,{l},'_'}}")], &[format!("{{map,{l},[]}}")]));
    }
    function(l, &name, 1, &clauses)
}

/// A guard that `v` may be a value of type `t` and is not one of a type
/// disjoint from it, as [`Type::disjoint`] tells them apart (the kind of
/// term, a tuple's size, atom names, a struct's name; a recursive type a
/// few levels deep, from `depth`: [`RECURSION_DEPTH`] does not look into
/// one). So it picks the member of a union a value is.
fn member_test(l: usize, t: &Type, v: &str, depth: u32) -> String {
    let bif = |name: &str| remote(l, "erlang", name, &[v.to_string()]);
    let yes = format!("{{atom,{l},true}}");
    match t {
        Type::Rec(..) => match t.unfold_known() {
            Some(u) if depth < RECURSION_DEPTH => member_test(l, &u, v, depth + 1),
            _ => yes,
        },
        Type::Union(ms) => ms.iter().map(|m| member_test(l, m, v, depth)).reduce(|a, b| op2(l, "orelse", a, b)).unwrap_or(yes),
        Type::AtomLit(a) => op2(l, "=:=", v.to_string(), format!("{{atom,{l},{}}}", atom(a))),
        Type::Bool => bif("is_boolean"),
        Type::Atom => bif("is_atom"),
        Type::Int | Type::Int64 => bif("is_integer"),
        Type::Float => bif("is_float"),
        Type::String | Type::Bytes => bif("is_binary"),
        Type::List(_) => bif("is_list"),
        Type::Tuple(ts) => {
            let size = remote(l, "erlang", "tuple_size", &[v.to_string()]);
            let mut test = op2(l, "andalso", bif("is_tuple"), op2(l, "=:=", size, int_lit(l, ts.len() as i128)));
            for (i, et) in ts.iter().enumerate() {
                let el = remote(l, "erlang", "element", &[int_lit(l, i as i128 + 1), v.to_string()]);
                let sub = member_test(l, et, &el, depth);
                if sub != yes {
                    test = op2(l, "andalso", test, sub);
                }
            }
            test
        }
        Type::Struct(n, _) => struct_test(l, n, v),
        _ => yes,
    }
}

/// The index of the checker for `ty` (a list type), registering it if new.
fn checker_index(checkers: &Checkers, ty: &Type) -> usize {
    let mut list = checkers.borrow_mut();
    match list.types.iter().position(|t| t == ty) {
        Some(i) => i,
        None => {
            let mut within = list.making.clone();
            if matches!(ty, Type::Struct(_, args) if !args.is_empty()) {
                within.push(ty.clone());
            }
            list.types.push(ty.clone());
            list.within.push(within);
            list.types.len() - 1
        }
    }
}

/// Whether a checker for generic struct type `Struct(name, args)` is being
/// made inside the checker of the same struct with other type arguments
/// (`Nest<list<T>>` in `struct Nest<T>(value: T, inner: Option<Nest<list<T>>>)`):
/// checking its fields too would need new checkers without end.
fn inside_itself(checkers: &Checkers, name: &str, args: &[Type]) -> bool {
    checkers.borrow().making.iter().any(|t| matches!(t, Type::Struct(n, a) if n == name && a.as_slice() != args))
}

fn checker_name(k: usize) -> String {
    format!("$potion_is_{k}")
}

/// An expression that is `true` iff the value of variable `v` has type `ty`.
fn type_test(l: usize, ty: &Type, v: &str, checkers: &Checkers) -> String {
    let var_v = var(l, v);
    let bif = |name: &str| remote(l, "erlang", name, &[var_v.clone()]);
    match ty {
        Type::Int => bif("is_integer"),
        Type::Int64 => {
            let lo = op2(l, ">=", var_v.clone(), int_lit(l, i64::MIN as i128));
            let hi = op2(l, "=<", var_v.clone(), int_lit(l, i64::MAX as i128));
            op2(l, "andalso", bif("is_integer"), op2(l, "andalso", lo, hi))
        }
        Type::Float => bif("is_float"),
        Type::Bool => bif("is_boolean"),
        Type::Atom => bif("is_atom"),
        // A string is a binary of valid UTF-8, which no guard can tell:
        // this test runs outside of guards (as `Bytes.to_string` checks it).
        Type::String => op2(l, "andalso", bif("is_binary"), remote(l, "erlang", "is_binary", &[remote(l, "unicode", "characters_to_binary", &[var_v.clone()])])),
        Type::Bytes => bif("is_binary"),
        // The messages a process takes cannot be checked from outside, nor
        // what a function takes and gives: only its number of parameters.
        Type::Native(n, _) if n == "stream" => remote(l, "erlang", "is_function", &[var_v.clone(), int_lit(l, 0)]),
        Type::Native(n, _) if n == crate::ast::UNKNOWN => format!("{{atom,{l},true}}"),
        Type::Native(..) => kind_test(l, ty.tagged_parts().expect("a tagged type").0, &var_v),
        Type::Server(_) => op2(l, "orelse", op2(l, "orelse", bif("is_pid"), bif("is_atom")), op2(l, "orelse", via_test(l, &var_v), named_test(l, &var_v))),
        Type::Fn(ps, _) if any_number(ps) => bif("is_function"),
        Type::Fn(ps, _) => remote(l, "erlang", "is_function", &[var_v.clone(), int_lit(l, ps.len() as i128)]),
        Type::Rest => format!("{{atom,{l},true}}"),
        // Types are erased: a type parameter's values are not checked.
        Type::Void | Type::Var(_) => format!("{{atom,{l},true}}"),
        Type::List(e) if matches!(**e, Type::Var(_)) => bif("is_list"),
        // A recursive type gets a checker function of its own, which
        // calls itself where the type refers to itself.
        Type::List(_) | Type::Tuple(_) | Type::Map(..) | Type::Rec(..) => {
            local(l, &checker_name(checker_index(checkers, ty)), &[var_v.clone()])
        }
        Type::AtomLit(a) => op2(l, "=:=", var_v.clone(), format!("{{atom,{l},{}}}", atom(a))),
        Type::Union(ms) => ms.iter().map(|m| type_test(l, m, v, checkers)).reduce(|a, b| op2(l, "orelse", a, b)).unwrap(),
        // An extern struct: its tag and the fields it lists, each of its type;
        // a generic struct: its tag and its fields, with its type arguments.
        Type::Struct(n, _) if extern_struct(n).is_some() => local(l, &checker_name(checker_index(checkers, ty)), &[var_v.clone()]),
        // Inside itself with other type arguments: its tag only (the type
        // checker asks for `unchecked` on an extern function that gives one).
        Type::Struct(n, args) if !args.is_empty() && checked_struct(n).is_some() && !inside_itself(checkers, n, args) => {
            local(l, &checker_name(checker_index(checkers, ty)), &[var_v.clone()])
        }
        Type::Struct(n, args) if !args.is_empty() => struct_test(l, n, &var_v),
        // Its own module knows its fields.
        Type::Struct(n, _) if CURRENT_MODULE.with(|c| c.borrow().as_deref() == Some(n)) => local(l, IS_STRUCT, &[var_v.clone()]),
        Type::Struct(n, _) => remote(l, &beam_module(n), IS_STRUCT, &[var_v.clone()]),
        Type::Interface(i, _) if i == ITERABLE => iterable_test(l, &var_v),
        // Some struct (which one implements it is not checked), or a server.
        Type::Interface(..) => {
            let a_server = op2(l, "orelse", op2(l, "orelse", bif("is_pid"), bif("is_atom")), via_test(l, &var_v));
            op2(l, "orelse", any_struct_test(l, &var_v), a_server)
        }
        Type::Named(..) | Type::Pattern(..) => unreachable!("the parser resolves type names"),
    }
}

/// `{via, _, _}`, a server opened per key, as a guard expression on `v`.
/// `{Name, Node}`, a supervisor's child as a value (a guard).
fn named_test(l: usize, v: &str) -> String {
    let is_tuple = remote(l, "erlang", "is_tuple", &[v.to_string()]);
    let size = op2(l, "=:=", remote(l, "erlang", "tuple_size", &[v.to_string()]), format!("{{integer,{l},2}}"));
    let atom_at = |n: u8| remote(l, "erlang", "is_atom", &[remote(l, "erlang", "element", &[format!("{{integer,{l},{n}}}"), v.to_string()])]);
    op2(l, "andalso", op2(l, "andalso", is_tuple, size), op2(l, "andalso", atom_at(1), atom_at(2)))
}

fn via_test(l: usize, v: &str) -> String {
    let is_tuple = remote(l, "erlang", "is_tuple", &[v.to_string()]);
    let size = op2(l, "=:=", remote(l, "erlang", "tuple_size", &[v.to_string()]), format!("{{integer,{l},3}}"));
    let via = op2(l, "=:=", remote(l, "erlang", "element", &[format!("{{integer,{l},1}}"), v.to_string()]), format!("{{atom,{l},via}}"));
    op2(l, "andalso", op2(l, "andalso", is_tuple, size), via)
}

/// A guard expression that is `true` iff the value `v` (an expression) has
/// type `ty`, told apart from the other members of a union: shallow (a list's
/// elements are not checked), so it can run in a guard.
fn guard_test(l: usize, ty: &Type, v: &str) -> String {
    guard_test_at(l, ty, v, 0)
}

/// [`guard_test`], `depth` recursive types deep (it looks only as deep as
/// [`Type::disjoint`] does).
fn guard_test_at(l: usize, ty: &Type, v: &str, depth: u32) -> String {
    let guard_test = |l: usize, ty: &Type, v: &str| guard_test_at(l, ty, v, depth);
    let bif = |name: &str| remote(l, "erlang", name, &[v.to_string()]);
    match ty {
        Type::Rec(..) if depth >= crate::ast::RECURSION_DEPTH => format!("{{atom,{l},true}}"),
        Type::Rec(..) => match ty.unfold_known() {
            Some(t) => guard_test_at(l, &t, v, depth + 1),
            None => format!("{{atom,{l},true}}"),
        },
        Type::Int | Type::Int64 => bif("is_integer"),
        Type::Float => bif("is_float"),
        Type::Bool => bif("is_boolean"),
        Type::Atom => bif("is_atom"),
        Type::String | Type::Bytes => bif("is_binary"),
        Type::List(_) => bif("is_list"),
        Type::Map(..) => bif("is_map"),
        Type::Native(n, _) if n == "stream" => remote(l, "erlang", "is_function", &[v.to_string(), format!("{{integer,{l},0}}")]),
        Type::Native(n, _) if n == crate::ast::UNKNOWN => format!("{{atom,{l},true}}"),
        Type::Native(..) => kind_test(l, ty.tagged_parts().expect("a tagged type").0, v),
        Type::Server(_) => op2(l, "orelse", op2(l, "orelse", bif("is_pid"), bif("is_atom")), op2(l, "orelse", via_test(l, v), named_test(l, v))),
        Type::Fn(ps, _) if any_number(ps) => bif("is_function"),
        Type::Fn(ps, _) => remote(l, "erlang", "is_function", &[v.to_string(), format!("{{integer,{l},{}}}", ps.len())]),
        Type::Rest => format!("{{atom,{l},true}}"),
        Type::Void => op2(l, "=:=", v.to_string(), void(l)),
        Type::AtomLit(a) => op2(l, "=:=", v.to_string(), format!("{{atom,{l},{}}}", atom(a))),
        Type::Tuple(items) => {
            let mut test = op2(
                l,
                "andalso",
                bif("is_tuple"),
                op2(l, "=:=", remote(l, "erlang", "tuple_size", &[v.to_string()]), format!("{{integer,{l},{}}}", items.len())),
            );
            for (i, t) in items.iter().enumerate() {
                let elem = remote(l, "erlang", "element", &[format!("{{integer,{l},{}}}", i + 1), v.to_string()]);
                test = op2(l, "andalso", test, guard_test(l, t, &elem));
            }
            test
        }
        Type::Union(ms) => ms.iter().map(|m| guard_test(l, m, v)).reduce(|a, b| op2(l, "orelse", a, b)).unwrap(),
        Type::Var(_) => format!("{{atom,{l},true}}"),
        Type::Struct(n, _) => struct_test(l, n, v),
        Type::Interface(i, _) if i == ITERABLE => iterable_test(l, v),
        Type::Interface(..) => op2(l, "orelse", op2(l, "orelse", op2(l, "orelse", any_struct_test(l, v), bif("is_pid")), bif("is_atom")), via_test(l, v)),
        Type::Named(..) | Type::Pattern(..) => unreachable!("the parser resolves type names"),
    }
}

/// The checker function(s) for a list, tuple or map type.
fn checker(l: usize, k: usize, ty: &Type, checkers: &Checkers) -> Vec<String> {
    match ty {
        Type::List(_) => vec![list_checker(l, k, ty, checkers)],
        Type::Tuple(items) => {
            // '$potion_is_<k>'({E1, ..., En}) -> <E1 ok> andalso ...; '$potion_is_<k>'(_) -> false.
            let names: Vec<String> = (1..=items.len()).map(|i| format!("E{i}")).collect();
            let tests: Vec<String> = items.iter().zip(&names).map(|(t, n)| type_test(l, t, n, checkers)).collect();
            let body = tests.into_iter().reduce(|a, b| op2(l, "andalso", a, b)).unwrap_or(format!("{{atom,{l},true}}"));
            let pattern: Vec<String> = names.iter().map(|n| var(l, n)).collect();
            vec![format!(
                "{{function,{l},{name},1,[\
                 {{clause,{l},[{{tuple,{l},[{p}]}}],[],[{body}]}},\
                 {{clause,{l},[{{var,{l},'_'}}],[],[{{atom,{l},false}}]}}]}}",
                name = atom(&checker_name(k)),
                p = pattern.join(","),
            )]
        }
        Type::Map(kt, vt) => {
            // '$potion_is_<k>'(M) when is_map(M) -> '$potion_is_<k>_next'(maps:next(maps:iterator(M)));
            // '$potion_is_<k>'(_) -> false.
            // '$potion_is_<k>_next'(none) -> true;
            // '$potion_is_<k>_next'({K, V, I}) -> <K ok> andalso <V ok> andalso '$potion_is_<k>_next'(maps:next(I)).
            let next = format!("{}_next", checker_name(k));
            let m = var(l, "M");
            let iter = remote(l, "maps", "next", &[remote(l, "maps", "iterator", &[m.clone()])]);
            let tests = op2(
                l,
                "andalso",
                type_test(l, kt, "K", checkers),
                op2(l, "andalso", type_test(l, vt, "V", checkers), local(l, &next, &[remote(l, "maps", "next", &[var(l, "I")])])),
            );
            vec![
                format!(
                    "{{function,{l},{name},1,[\
                     {{clause,{l},[{m}],[[{guard}]],[{start}]}},\
                     {{clause,{l},[{{var,{l},'_'}}],[],[{{atom,{l},false}}]}}]}}",
                    name = atom(&checker_name(k)),
                    guard = remote(l, "erlang", "is_map", &[m.clone()]),
                    start = local(l, &next, &[iter]),
                ),
                format!(
                    "{{function,{l},{name},1,[\
                     {{clause,{l},[{{atom,{l},none}}],[],[{{atom,{l},true}}]}},\
                     {{clause,{l},[{{tuple,{l},[{k},{v},{i}]}}],[],[{tests}]}}]}}",
                    name = atom(&next),
                    k = var(l, "K"),
                    v = var(l, "V"),
                    i = var(l, "I"),
                ),
            ]
        }
        Type::Rec(..) => {
            // '$potion_is_<k>'(V) -> <V has the type's definition>.
            let body = type_test(l, &ty.unfold(), "V", checkers);
            vec![format!(
                "{{function,{l},{name},1,[{{clause,{l},[{v}],[],[{body}]}}]}}",
                name = atom(&checker_name(k)),
                v = var(l, "V"),
            )]
        }
        Type::Struct(n, args) => {
            let fields: Vec<(String, Type)> = match extern_struct(n) {
                Some((_, fields)) => fields.into_iter().map(|f| (f.name, f.ty)).collect(),
                // A generic struct's fields with its type arguments in place.
                None => {
                    let c = checked_struct(n).expect("an extern struct or a generic struct");
                    c.fields
                        .iter()
                        .map(|(f, t)| {
                            let t = t.subst(&|v| c.type_params.iter().position(|p| p == v).and_then(|i| args.get(i).cloned())).unwrap_or_else(|_| t.clone());
                            (f.clone(), t)
                        })
                        .collect()
                }
            };
            vec![struct_checker(l, &checker_name(k), n, &fields, checkers)]
        }
        _ => unreachable!("only lists, tuples, maps, recursive types, extern structs and generic structs have checker functions"),
    }
}

/// `<name>(<a value of struct n, fields E1, ...>) -> <E1 ok> andalso ...;`
/// `<name>(_) -> false.`
fn struct_checker(l: usize, name: &str, n: &str, fields: &[(String, Type)], checkers: &Checkers) -> String {
    let names: Vec<String> = (1..=fields.len()).map(|i| format!("E{i}")).collect();
    let yes = format!("{{atom,{l},true}}");
    // (A field of any value is left out of the pattern.)
    let tested: Vec<(String, String, String)> =
        fields.iter().zip(&names).map(|((f, t), n)| (f.clone(), var(l, n), type_test(l, t, n, checkers))).filter(|(.., test)| *test != yes).collect();
    let matched: Vec<(String, String)> = tested.iter().map(|(f, v, _)| (f.clone(), v.clone())).collect();
    let body = tested.into_iter().map(|(.., test)| test).reduce(|a, b| op2(l, "andalso", a, b)).unwrap_or(yes);
    format!(
        "{{function,{l},{name},1,[\
         {{clause,{l},[{head}],[],[{body}]}},\
         {{clause,{l},[{{var,{l},'_'}}],[],[{{atom,{l},false}}]}}]}}",
        name = atom(name),
        head = struct_pattern(l, n, &matched),
    )
}

/// `'$potion_is_<k>'([H | T]) -> <H has the element type> andalso '$potion_is_<k>'(T);`
/// `'$potion_is_<k>'([]) -> true; '$potion_is_<k>'(_) -> false.` (tail recursive)
fn list_checker(l: usize, k: usize, ty: &Type, checkers: &Checkers) -> String {
    let Type::List(elem) = ty else { unreachable!() };
    let name = atom(&checker_name(k));
    let head = type_test(l, elem, "H", checkers);
    let rest = local(l, &checker_name(k), &[var(l, "T")]);
    format!(
        "{{function,{l},{name},1,[\
         {{clause,{l},[{{cons,{l},{h},{t}}}],[],[{body}]}},\
         {{clause,{l},[{{nil,{l}}}],[],[{{atom,{l},true}}]}},\
         {{clause,{l},[{{var,{l},'_'}}],[],[{{atom,{l},false}}]}}]}}",
        h = var(l, "H"),
        t = var(l, "T"),
        body = op2(l, "andalso", head, rest),
    )
}

/// An Erlang binary literal holding `s` as UTF-8: `<<"s"/utf8>>`.
fn binary_lit(l: usize, s: &str) -> String {
    let s = &crate::own::shown(s);
    let codes: Vec<String> = s.chars().map(|c| (c as u32).to_string()).collect();
    let utf8 = if s.is_ascii() { "default" } else { "[utf8]" };
    format!("{{bin,{l},[{{bin_element,{l},{{string,{l},[{}]}},default,{utf8}}}]}}", codes.join(","))
}

/// The parameters of a wrapper, named after the Potion parameters.
fn wrapper_args(f: &Function) -> (usize, Vec<String>) {
    let l = f.span.line;
    let mut gen = FnGen::default();
    gen.fresh("R"); // the wrapper's result variable
    let args = f.params.iter().map(|p| var(l, &gen.fresh_var(&p.name))).collect();
    (l, args)
}

/// The wrapper's arguments as the NIF reads them: `(matches, args)`. An
/// argument that holds a struct is converted (see [`nif_convert`]) once,
/// into `Nif@<i>`; the others go as they are.
fn nif_args(l: usize, f: &Function, args: &[String], checkers: &Checkers) -> (Vec<String>, Vec<String>) {
    let mut matches = Vec::new();
    let mut out = Vec::new();
    for (i, (p, a)) in f.params.iter().zip(args).enumerate() {
        if crate::rusttypes::holds_struct(&p.ty) {
            let x = var(l, &format!("Nif@{}", i + 1));
            matches.push(format!("{{match,{l},{x},{}}}", nif_convert(l, &p.ty, a.clone(), true, checkers)));
            out.push(x);
        } else {
            out.push(a.clone());
        }
    }
    (matches, out)
}

/// `f(Args) -> case Nif:'f$nif'(Args) of Marker -> Other(Args); R -> R end.`,
/// where Other is the module's own `'f$beam'`, or `Nif:'f$nif_dirty'`.
/// (The NIF's arguments and answers are converted, see [`nif_convert`].)
fn dispatch(f: &Function, marker: &str, nif: &str, dirty_in: Option<&str>, checkers: &Checkers) -> String {
    let (l, args) = wrapper_args(f);
    let (mut body, nargs) = nif_args(l, f, &args, checkers);
    let back = |r: String| nif_convert(l, &f.ret, r, false, checkers);
    let r = var(l, "R");
    let call_other = match dirty_in {
        Some(m) => back(remote(l, m, &dirty_nif_name(&f.name), &nargs)),
        None => local(l, &beam_name(&f.name), &args),
    };
    body.push(format!(
        "{{'case',{l},{call_nif},[{{clause,{l},[{{atom,{l},{marker}}}],[],[{call_other}]}},{}]}}",
        clause(l, &[r.clone()], &[back(r.clone())]),
        call_nif = remote(l, nif, &nif_name(&f.name), &nargs),
        marker = atom(marker),
    ));
    function(l, &f.name, args.len(), &[clause(l, &args, &body)])
}

/// A function with a BEAM copy:
/// `case nif:'f$nif'(Args) of '$potion_fallback' -> 'f$beam'(Args);
/// {'$potion_resume', B1, ..., Bn} -> 'f$beam'(B1, ..., Bn);
/// '$potion_retry' -> <the same on nif:'f$nif_dirty'(Args)>; R -> R end`.
/// `retry`: the NIF may answer `'$potion_retry'`; `resume`: it may answer
/// `{'$potion_resume', ...}` (the parameters of a loop's round).
fn dispatch_back(f: &Function, nif: &str, retry: bool, resume: Option<&crate::rustgen::Rounds>, checkers: &Checkers) -> String {
    let (l, args) = wrapper_args(f);
    let (mut body, nargs) = nif_args(l, f, &args, checkers);
    // {'$potion_resume', K, V1, ..., Vm} -> 'f$beam'(...) or 'f$beam@K'(...),
    // with the types of the round's values.
    let mut goes_on: Vec<(usize, Vec<Type>, String)> = Vec::new();
    match resume {
        Some(crate::rustgen::Rounds::Tail) => goes_on.push((0, f.params.iter().map(|p| p.ty.clone()).collect(), beam_name(&f.name))),
        Some(crate::rustgen::Rounds::Loops(loops)) => {
            for lp in loops {
                let types = lp.vars.iter().map(|(_, t)| t.clone()).chain(lp.extra()).collect();
                goes_on.push((lp.k, types, format!("{}@{}", beam_name(&f.name), lp.k)));
            }
        }
        None => {}
    }
    let back = |r: &str| {
        let mut clauses = vec![format!("{{clause,{l},[{{atom,{l},{}}}],[],[{}]}}", atom(FALLBACK), local(l, &beam_name(&f.name), &args))];
        for (k, types, target) in &goes_on {
            let round: Vec<String> = (1..=types.len()).map(|i| var(l, &format!("Round@{i}"))).collect();
            let mut pat = vec![format!("{{atom,{l},{}}}", atom(RESUME)), int_lit(l, *k as i128)];
            pat.extend(round.iter().cloned());
            let values: Vec<String> = round.iter().zip(types).map(|(x, t)| nif_convert(l, t, x.clone(), false, checkers)).collect();
            clauses.push(format!("{{clause,{l},[{{tuple,{l},[{}]}}],[],[{}]}}", pat.join(","), local(l, target, &values)));
        }
        let rv = var(l, r);
        clauses.push(clause(l, &[rv.clone()], &[nif_convert(l, &f.ret, rv.clone(), false, checkers)]));
        clauses
    };
    let mut clauses = back("R");
    if retry {
        let dirty = format!("{{'case',{l},{},[{}]}}", remote(l, nif, &dirty_nif_name(&f.name), &nargs), back("R@2").join(","));
        clauses.insert(clauses.len() - 1, format!("{{clause,{l},[{{atom,{l},{}}}],[],[{dirty}]}}", atom(RETRY)));
    }
    body.push(format!("{{'case',{l},{},[{}]}}", remote(l, nif, &nif_name(&f.name), &nargs), clauses.join(",")));
    function(l, &f.name, args.len(), &[clause(l, &args, &body)])
}

/// The BEAM copy of `f` from the start of a round of its loop `lp`: the loop
/// (without a `for (let i = ...)`'s start, or with the range starting at the
/// next number) and what follows it, with the round's variables as
/// parameters.
fn round_entry(f: &Function, lp: &crate::rustgen::LoopRound) -> Function {
    let mut g = f.clone();
    let span = f.span;
    let mut params: Vec<Param> = lp.vars.iter().map(|(n, t)| Param { name: n.clone(), ty: t.clone(), span, default: None, label: None }).collect();
    let mut first = f.body[lp.at].clone();
    match &mut first {
        Stmt::While { init, .. } => init.clear(),
        // A list: the rest, from the round's element on.
        Stmt::Expr { expr: Expr { kind: ExprKind::For(fr), .. }, .. } if lp.list.is_some() => {
            let t = lp.list.clone().expect("a list");
            params.push(Param { name: "list@rest".into(), ty: t.clone(), span, default: None, label: None });
            let mut v = Expr::new(ExprKind::Var("list@rest".into()), span);
            v.ty = Some(t);
            fr.sources[0].from = v;
        }
        Stmt::Expr { expr: Expr { kind: ExprKind::For(fr), .. }, .. } => {
            let t = lp.range.clone().expect("a range");
            for (name, which) in [("range@from", 0), ("range@to", 1)] {
                params.push(Param { name: name.into(), ty: t.clone(), span, default: None, label: None });
                let mut v = Expr::new(ExprKind::Var(name.into()), span);
                v.ty = Some(t.clone());
                if which == 0 {
                    fr.sources[0].from = v;
                } else {
                    fr.sources[0].to = Some(v);
                }
            }
        }
        _ => unreachable!("a loop"),
    }
    g.params = params;
    g.visibility = Visibility::Private;
    g.body = std::iter::once(first).chain(f.body[lp.at + 1..].iter().cloned()).collect();
    g
}

/// The module that holds a module's native functions, `Potion.Geometry@nif<hash>`
/// (`nif`, without `Potion.`), loaded with the NIF library of the same name.
/// Each build of the native code has its own name, so a running system can
/// load a new one next to the old (a library cannot be loaded again under
/// the same module). Its functions are stubs the library replaces:
///   f/N (a native function that cannot hit the limits): raises
///     `{potion_nif_not_loaded, Module}`;
///   'f$nif'/N: returns '$potion_fallback' with `beam_fallback` (the
///     module then runs its BEAM copy), raises otherwise;
///   'f$nif_dirty'/N (the retry on a dirty scheduler): raises;
///   '$potion_native'/0: false (true from the library).
///
/// With `beam_fallback`, the functions in `strict` (they reach Rust) have
/// `'f$nif'` answering `'$potion_fallback'` and a `'f$nif_dirty'` that raises.
/// `warn`: a library that does not load is logged (once, by `on_load`).
pub fn nif_forms(module: &Module, nif: &str, beam_fallback: bool, plan: &crate::rustgen::Plan, warn: bool) -> String {
    with_extern_structs(extern_structs_of(module), || nif_module_forms(module, nif, beam_fallback, plan, warn))
}

fn nif_module_forms(module: &Module, nif: &str, beam_fallback: bool, plan: &crate::rustgen::Plan, warn: bool) -> String {
    let l = module.span.line.max(1);
    let (entries, limited, strict) = (&plan.entries, &plan.limited, &plan.strict);
    let me = beam_module(nif);
    let mut names: Vec<(String, usize, String)> = vec![(NATIVE_PROBE.to_string(), 0, format!("{{atom,{l},false}}"))];
    for f in module.functions.iter().filter(|f| f.pure && entries.contains(&f.name)) {
        let n = f.params.len();
        let fl = f.span.line;
        if beam_fallback && strict.contains(&f.name) {
            names.push((nif_name(&f.name), n, format!("{{atom,{fl},{}}}", atom(FALLBACK))));
            names.push((dirty_nif_name(&f.name), n, not_loaded(fl, &module.name)));
        } else if beam_fallback {
            names.push((nif_name(&f.name), n, format!("{{atom,{fl},{}}}", atom(FALLBACK))));
        } else if plan.wide.contains(&f.name) {
            names.push((nif_name(&f.name), n, not_loaded(fl, &module.name)));
            if limited.contains(&f.name) {
                names.push((dirty_nif_name(&f.name), n, not_loaded(fl, &module.name)));
            }
        } else if limited.contains(&f.name) {
            names.push((nif_name(&f.name), n, not_loaded(fl, &module.name)));
            names.push((dirty_nif_name(&f.name), n, not_loaded(fl, &module.name)));
        } else {
            names.push((f.name.clone(), n, not_loaded(fl, &module.name)));
        }
    }
    for c in &plan.rust_nifs {
        names.push((crate::rustgen::rust_nif_name(c), c.args.len(), not_loaded(l, &module.name)));
    }
    let list: Vec<String> = names.iter().map(|(name, n, _)| format!("{{{},{n}}}", atom(name))).collect();
    let mut forms = vec![
        format!("{{attribute,1,module,{}}}", atom(&me)),
        format!("{{attribute,{l},export,[{}]}}", list.join(",")),
        format!("{{attribute,{l},nifs,[{}]}}", list.join(",")),
        format!("{{attribute,{l},on_load,{{'$potion_load',0}}}}"),
    ];
    for (name, n, body) in &names {
        let pats = vec![format!("{{var,{l},'_'}}"); *n].join(",");
        forms.push(format!("{{function,{l},{},{n},[{{clause,{l},[{pats}],[],[{body}]}}]}}", atom(name)));
    }
    // on_load must return 'ok' or the module fails to load, so a missing or
    // broken NIF library just leaves the stubs in place.
    let m = atom(&me);
    let lib = string_lit(&me);
    let p = var(l, "P");
    let load = remote(
        l,
        "erlang",
        "load_nif",
        &[
            remote(l, "filename", "join", &[remote(l, "filename", "dirname", &[p.clone()]), format!("{{string,{l},{lib}}}")]),
            format!("{{integer,{l},0}}"),
        ],
    );
    let which = remote(l, "code", "which", &[format!("{{atom,{l},{m}}}")]);
    let is_list = remote(l, "erlang", "is_list", &[p.clone()]);
    if warn {
        // `catch`: a log that cannot be written must not stop the module loading.
        let e = var(l, "E");
        let log = format!(
            "{{block,{l},[{{'catch',{l},{}}},{{atom,{l},ok}}]}}",
            remote(
                l,
                "logger",
                "warning",
                &[
                    format!("{{string,{l},{}}}", string_lit("~s: the native code did not load (~tp); its pure functions run on the BEAM, and its Rust functions as their Potion bodies")),
                    list_of(l, &[format!("{{atom,{l},{}}}", atom(&beam_module(&module.name))), e.clone()]),
                ],
            )
        );
        forms.push(format!(
            "{{function,{l},'$potion_load',0,[{{clause,{l},[],[],[{{'case',{l},{which},[\
             {{clause,{l},[{p}],[[{is_list}]],[{{'case',{l},{load},[{{clause,{l},[{{atom,{l},ok}}],[],[{{atom,{l},ok}}]}},{{clause,{l},[{e}],[],[{log}]}}]}}]}},\
             {{clause,{l},[{e}],[],[{log}]}}]}}]}}]}}"
        ));
    } else {
        forms.push(format!(
            "{{function,{l},'$potion_load',0,[{{clause,{l},[],[],[{{'case',{l},{which},[\
             {{clause,{l},[{p}],[[{is_list}]],[{{match,{l},{{var,{l},'_'}},{load}}},{{atom,{l},ok}}]}},\
             {{clause,{l},[{{var,{l},'_'}}],[],[{{atom,{l},ok}}]}}]}}]}}]}}"
        ));
    }
    forms.push(format!("{{eof,{}}}", l + 1));
    forms.iter().map(|f| format!("{f}.\n")).collect()
}

/// `erlang:nif_error({potion_nif_not_loaded, Module})`
/// The Elixir bridge module of Potion module `name`: `Potion.Geometry` in
/// Elixir (`'Elixir.Potion.Geometry'`), delegating to `'Potion.Geometry'`.
pub fn bridge_module(name: &str) -> String {
    format!("Elixir.Potion.{}", crate::own::beam_name(name))
}

/// Abstract format of the Elixir bridge module: every exported function, with
/// its `-spec`, calls the Potion module; `__info__/1` answers what Elixir asks
/// of a module (`import`, `alias`, compile-time checks).
pub fn bridge(module: &Module, source: &str) -> String {
    in_module(None, || with_extern_structs(extern_structs_of(module), || bridge_forms(module, source)))
}

fn bridge_forms(module: &Module, source: &str) -> String {
    // An interface: its functions that a value finds (as `interface_forms`).
    if module.interface.is_some() {
        let mut m = module.clone();
        m.functions = dispatched(module)
            .into_iter()
            .map(|f| Function {
                visibility: Visibility::Export,
                params: f.params.iter().map(|p| Param { default: None, ..p.clone() }).collect(),
                body: Vec::new(),
                ..f.clone()
            })
            .collect();
        m.natives.clear();
        m.interface = None;
        return bridge(&m, source);
    }
    let owned;
    let module = if module.server || module.supervisor.is_some() {
        owned = server_module(module);
        &owned
    } else {
        module
    };
    let l = module.span.line.max(1);
    let target = beam_module(&module.name);
    let me = bridge_module(&module.name);
    let exported: Vec<&Function> = module.functions.iter().filter(|f| f.visibility == Visibility::Export).collect();
    let mut forms = vec![
        format!("{{attribute,1,file,{{{},1}}}}", string_lit(source)),
        format!("{{attribute,{l},module,{}}}", atom(&me)),
    ];
    // Every arity, the shorter forms of defaults too (`greet/1`).
    let arities: Vec<(&Function, usize)> =
        exported.iter().flat_map(|f| short_arities(f).chain(std::iter::once(f.params.len())).map(move |n| (*f, n))).collect();
    let mut exports: Vec<String> = arities.iter().map(|(f, n)| format!("{{{},{n}}}", atom(&f.name))).collect();
    exports.push("{'__info__',1}".into());
    // A struct is not an Elixir struct (its values are records): `new/1`,
    // `update/2` and `to_map/1` build, change and read one, unless the
    // module exports a function of that name and arity itself.
    let helpers: Vec<(&str, usize)> = match &module.fields {
        Some(_) if has_record(module) => {
            [("new", 1), ("update", 2), ("to_map", 1)].into_iter().filter(|(h, n)| !arities.iter().any(|(f, k)| f.name == *h && k == n)).collect()
        }
        _ => Vec::new(),
    };
    exports.extend(helpers.iter().map(|(h, n)| format!("{{{},{n}}}", atom(h))));
    // `{Potion.Cache, items: ...}` and `Potion.App` in an Elixir supervisor.
    let runs = module.server || module.supervisor.is_some();
    let mut child_spec = None;
    if runs {
        exports.push("{child_spec,1}".into());
        let key = |k: &str| format!("{{atom,{l},{}}}", atom(k));
        let start = if module.server {
            format!("{{tuple,{l},[{},{},{}]}}", key(&target), key("start_link"), list_of(l, &[local(l, FROM_KEYWORDS, &[var(l, "Arg")])]))
        } else {
            format!("{{tuple,{l},[{},{},{{nil,{l}}}]}}", key(&target), key("start_link"))
        };
        let kind = if module.server { "worker" } else { "supervisor" };
        let spec = format!(
            "{{map,{l},[{{map_field_assoc,{l},{},{}}},{{map_field_assoc,{l},{},{start}}},{{map_field_assoc,{l},{},{}}}]}}",
            key("id"),
            key(&me),
            key("start"),
            key("type"),
            key(kind)
        );
        let arg = if module.server { "Arg" } else { "_Arg" };
        child_spec = Some(format!("{{function,{l},child_spec,1,[{{clause,{l},[{{var,{l},'{arg}'}}],[],[{spec}]}}]}}"));
    }
    forms.push(format!("{{attribute,{l},export,[{}]}}", exports.join(",")));
    // A Potion function named like a BIF (`length/1`) must call itself.
    let own: Vec<String> = arities.iter().map(|(f, n)| format!("{{{},{n}}}", atom(&f.name))).collect();
    forms.push(format!("{{attribute,{l},compile,[{{no_auto_import,[{}]}}]}}", own.join(",")));
    for &(f, n) in &arities {
        let fl = f.span.line;
        if n == f.params.len() {
            forms.push(spec(f, &f.name));
        }
        let args: Vec<String> = (0..n).map(|i| var(fl, &format!("A{i}"))).collect();
        forms.push(format!(
            "{{function,{fl},{},{},[{{clause,{fl},[{}],[],[{}]}}]}}",
            atom(&f.name),
            args.len(),
            args.join(","),
            remote(fl, &target, &f.name, &args)
        ));
    }
    forms.extend(child_spec);
    let mut funs: Vec<String> = arities
        .iter()
        .map(|(f, n)| format!("{{tuple,{l},[{{atom,{l},{}}},{{integer,{l},{n}}}]}}", atom(&f.name)))
        .collect();
    funs.extend(helpers.iter().map(|(h, n)| format!("{{tuple,{l},[{{atom,{l},{}}},{{integer,{l},{n}}}]}}", atom(h))));
    if runs {
        funs.push(format!("{{tuple,{l},[{{atom,{l},child_spec}},{{integer,{l},1}}]}}"));
    }
    let list = |items: &[String]| items.iter().rev().fold(format!("{{nil,{l}}}"), |acc, x| format!("{{cons,{l},{x},{acc}}}"));
    let clause = |key: &str, body: String| format!("{{clause,{l},[{{atom,{l},{key}}}],[],[{body}]}}");
    if let Some(fields) = module.fields.as_ref().filter(|_| has_record(module)) {
        forms.extend(struct_helpers(l, &module.name, fields, &helpers));
    }
    let clauses = [
        clause("functions", list(&funs)),
        clause("macros", format!("{{nil,{l}}}")),
        clause("module", format!("{{atom,{l},{}}}", atom(&me))),
        clause("struct", format!("{{atom,{l},nil}}")),
        clause("deprecated", format!("{{nil,{l}}}")),
        clause("exports_md5", format!("{{bin,{l},[]}}")),
        format!(
            "{{clause,{l},[{{var,{l},'Key'}}],[],[{}]}}",
            remote(l, "erlang", "get_module_info", &[format!("{{atom,{l},{}}}", atom(&me)), format!("{{var,{l},'Key'}}")])
        ),
    ];
    forms.push(format!("{{function,{l},'__info__',1,[{}]}}", clauses.join(",")));
    forms.push(format!("{{eof,{l}}}"));
    forms.iter().map(|f| format!("{f}.\n")).collect()
}

/// The bridge's private function that builds a value of its struct from
/// Elixir's keywords (`new/1`, a server's `child_spec/1`).
const FROM_KEYWORDS: &str = "$potion_from_keywords";

/// The functions of an Elixir bridge for struct `name` with `fields`:
/// [`FROM_KEYWORDS`], and those of `helpers` (`new/1`, `update/2`,
/// `to_map/1`) that the module does not export itself.
///
///   '$potion_from_keywords'(KV) ->
///       case proplists:get_keys(KV) -- [kind, hot] of
///           [] -> ok;
///           Unknown -> erlang:error('Elixir.ArgumentError':exception(...))
///       end,
///       case lists:keymember(kind, 1, KV) of        % each field without a default
///           true -> ok;
///           false -> erlang:error('Elixir.ArgumentError':exception(<<"the following keys must also be given ...">>))
///       end,
///       'Potion.Tea':'$potion_new'(case lists:keyfind(kind, 1, KV) of {_, V} -> V; false -> Default end, ...).
///   new(KV) -> '$potion_from_keywords'(KV).
///   update(V, KV) -> records:update(V, 'Potion.Tea', 'Tea', maps:from_list(KV)).
///   to_map(V) -> #{kind => V#'Potion.Tea':'Tea'.kind, ...}.
fn struct_helpers(l: usize, name: &str, fields: &[StructField], helpers: &[(&str, usize)]) -> Vec<String> {
    let shown = format!("Potion.{name}");
    let key = |k: &str| format!("{{atom,{l},{}}}", atom(k));
    let kv = var(l, "KV");
    let argument_error = |message: String| remote(l, "erlang", "error", &[remote(l, "Elixir.ArgumentError", "exception", &[message])]);
    let mut body = Vec::new();
    // Keys that are not fields.
    let unknown = var(l, "Unknown");
    let names: Vec<String> = fields.iter().map(|f| key(&f.name)).collect();
    let extra = op2(l, "--", remote(l, "proplists", "get_keys", &[kv.clone()]), list_of(l, &names));
    let said = remote(
        l,
        "erlang",
        "iolist_to_binary",
        &[list_of(l, &[binary_lit(l, &format!("unknown keys for {shown}: ")), remote(l, "Elixir.Kernel", "inspect", &[unknown.clone()])])],
    );
    body.push(format!(
        "{{'case',{l},{extra},[{},{}]}}",
        clause(l, &[format!("{{nil,{l}}}")], &[key("ok")]),
        clause(l, &[unknown.clone()], &[argument_error(said)])
    ));
    // The fields without a default must be given, as with `@enforce_keys`.
    let required: Vec<&StructField> = fields.iter().filter(|f| f.default.is_none()).collect();
    if !required.is_empty() {
        let given = required
            .iter()
            .map(|f| remote(l, "lists", "keymember", &[key(&f.name), int_lit(l, 1), kv.clone()]))
            .reduce(|a, b| op2(l, "andalso", a, b))
            .unwrap();
        let listed: Vec<String> = required.iter().map(|f| format!(":{}", f.name)).collect();
        let message = format!("the following keys must also be given when building {shown}: [{}]", listed.join(", "));
        body.push(format!(
            "{{'case',{l},{given},[{},{}]}}",
            clause(l, &[key("true")], &[key("ok")]),
            clause(l, &[key("false")], &[argument_error(binary_lit(l, &message))])
        ));
    }
    let values: Vec<String> = fields
        .iter()
        .map(|f| {
            let v = var(l, "V");
            let found = clause(l, &[format!("{{tuple,{l},[{{var,{l},'_'}},{v}]}}")], &[v.clone()]);
            // (A field without a default was found above.)
            let missing = clause(l, &[key("false")], &[f.default.as_ref().map(|d| const_code(l, d)).unwrap_or_else(|| key("undefined"))]);
            format!("{{'case',{l},{},[{found},{missing}]}}", remote(l, "lists", "keyfind", &[key(&f.name), int_lit(l, 1), kv.clone()]))
        })
        .collect();
    body.push(remote(l, &beam_module(name), NEW_STRUCT, &values));
    let mut forms = vec![function(l, FROM_KEYWORDS, 1, &[clause(l, &[kv.clone()], &body)])];
    let (m, n) = struct_record(name);
    let v = var(l, "V");
    for (h, _) in helpers {
        forms.push(match *h {
            "new" => function(l, "new", 1, &[clause(l, &[kv.clone()], &[local(l, FROM_KEYWORDS, &[kv.clone()])])]),
            "update" => {
                let update = remote(l, "records", "update", &[v.clone(), key(&m), key(&n), remote(l, "maps", "from_list", &[kv.clone()])]);
                function(l, "update", 2, &[clause(l, &[v.clone(), kv.clone()], &[update])])
            }
            _ => {
                let entries: Vec<String> =
                    fields.iter().map(|f| format!("{{map_field_assoc,{l},{},{}}}", key(&f.name), struct_get(l, name, v.clone(), &f.name, false))).collect();
                function(l, "to_map", 1, &[clause(l, &[v.clone()], &[format!("{{map,{l},[{}]}}", entries.join(","))])])
            }
        });
    }
    forms
}

/// The name a server's handler `f` (or its `init`) has on the BEAM: the
/// plain name is the client function that calls the running server.
fn handler_name(f: &str) -> String {
    format!("{f}@handler")
}

/// A server as the module codegen writes: its handlers (and `init`) renamed
/// (see [`handler_name`]), and for each exported `call` and `cast` a client
/// function under the plain name, `get(server, key) -> gen_server:call(...)`.
/// A supervisor's `child@` functions stay as they are.
fn server_module(module: &Module) -> Module {
    let mut m = module.clone();
    if !m.server {
        return m;
    }
    let renamed: Vec<String> = m.functions.iter().filter(|f| f.handler.is_some() || f.name == "init" || f.name == "terminate").map(|f| f.name.clone()).collect();
    fn rename(e: &mut Expr, renamed: &[String]) {
        if let ExprKind::Call(n, _) = &mut e.kind {
            if renamed.contains(n) {
                *n = handler_name(n);
            }
        }
        e.children_mut().into_iter().for_each(|c| rename(c, renamed));
    }
    fn rename_stmt(s: &mut Stmt, renamed: &[String]) {
        s.exprs_mut().into_iter().for_each(|e| rename(e, renamed));
        s.blocks_mut().into_iter().flatten().for_each(|s| rename_stmt(s, renamed));
    }
    let state = m.struct_type().unwrap();
    let mut clients = Vec::new();
    for f in &mut m.functions {
        f.body.iter_mut().for_each(|s| rename_stmt(s, &renamed));
        if !renamed.contains(&f.name) {
            continue;
        }
        if f.visibility == Visibility::Export {
            if let Some(h) = &f.handler {
                let span = f.span;
                let typed = |kind: ExprKind, ty: Type| {
                    let mut e = Expr::new(kind, span);
                    e.ty = Some(ty);
                    e
                };
                let (ret, timeout) = match h {
                    Handler::Call { timeout } => (f.call_reply(&m.name).0, Some(*timeout)),
                    _ => (Type::Void, None),
                };
                let mut params = f.params.clone();
                params[0] = Param { name: "server@".into(), ty: Type::Server(Box::new(state.clone())), ..params[0].clone() };
                if f.caller().is_some() {
                    params.remove(1);
                }
                let args: Vec<Expr> = params[1..].iter().map(|p| typed(ExprKind::Var(p.name.clone()), p.ty.clone())).collect();
                let recv = typed(ExprKind::Var("server@".into()), params[0].ty.clone());
                let call = typed(ExprKind::ServerCall(Box::new(recv), m.name.clone(), f.name.clone(), args, timeout), ret.clone());
                clients.push(Function {
                    infer: false,
                    found: false,
                    visibility: Visibility::Export,
                    pure: false,
                    portable: false,
                    native: false,
                    inline: false,
                    name: f.name.clone(),
                    type_params: Vec::new(),
                    bounds: Vec::new(),
                    params,
                    ret,
                    receives: None,
                    handler: None,
                    clauses: Clauses::None,
                    body: vec![Stmt::Return { value: Some(call), span }],
                    span,
                });
            }
        }
        f.name = handler_name(&f.name);
        f.visibility = Visibility::Private;
    }
    m.functions.extend(clients);
    m
}

/// `{clause, L, Patterns, [], Body}`
fn clause(l: usize, patterns: &[String], body: &[String]) -> String {
    format!("{{clause,{l},[{}],[],[{}]}}", patterns.join(","), body.join(","))
}

/// A function of one or more clauses.
fn function(l: usize, name: &str, arity: usize, clauses: &[String]) -> String {
    format!("{{function,{l},{},{arity},[{}]}}", atom(name), clauses.join(","))
}

/// `case Start of {ok, P} -> P; {error, R} -> erlang:error({server_start_failed, M, R}) end`
fn started(l: usize, m: &str, start: String) -> String {
    let p = var(l, "P");
    let r = var(l, "R");
    let ok = clause(l, &[format!("{{tuple,{l},[{{atom,{l},ok}},{p}]}}")], &[p.clone()]);
    let err = clause(
        l,
        &[format!("{{tuple,{l},[{{atom,{l},error}},{r}]}}")],
        &[remote(l, "erlang", "error", &[format!("{{tuple,{l},[{{atom,{l},server_start_failed}},{{atom,{l},{}}},{r}]}}", atom(m))])],
    );
    format!("{{'case',{l},{start},[{ok},{err}]}}")
}

/// Whether a default has a value of the program's `provide` block in it.
fn takes_provided(e: &Expr) -> bool {
    crate::provide::is_call(e) || e.children().into_iter().any(takes_provided)
}

/// A server's or struct's `'$potion_state'/0` and, when it has `migrate`
/// blocks, `'$potion_migrations'/0` (see `Potion.migrate@` in lib/Core.potion):
///   '$potion_state'() -> {<<"0.2.0">>, [{total, {default, 0}, <<"int">>}, ...]}.
/// A default that takes what the program provides is `{computed, fun() ->
/// ... end}`, so that asking for the state runs none of the program's code; a
/// `provided` field that nothing provides has no default.
///   '$potion_migrations'() -> [{<<"0.1.0">>, <<"0.2.0">>,
///       [{total, fun 'migrate@0.1.0@0.2.0@up@total'/1, [total]}], Downs}].
fn migration_forms(module: &Module, version: Option<&str>) -> Vec<String> {
    let l = module.span.line.max(1);
    let vsn = match version.and_then(|v| crate::version::Version::parse(v).ok()) {
        Some(v) => binary_lit(l, &v.normalized()),
        None => format!("{{atom,{l},undefined}}"),
    };
    let list = |items: Vec<String>| items.into_iter().rev().fold(format!("{{nil,{l}}}"), |acc, i| format!("{{cons,{l},{i},{acc}}}"));
    let tuple = |items: &[String]| format!("{{tuple,{l},[{}]}}", items.join(","));
    let fields: Vec<String> = module
        .fields
        .iter()
        .flatten()
        .map(|f| {
            let default = match &f.default {
                Some(Expr { kind: ExprKind::Provided(p), .. }) if p.otherwise.is_none() => format!("{{atom,{l},none}}"),
                Some(d) if takes_provided(d) => {
                    let body = FnGen::default().expr(d, &Env::new());
                    tuple(&[format!("{{atom,{l},computed}}"), format!("{{'fun',{l},{{clauses,[{{clause,{l},[],[],[{body}]}}]}}}}")])
                }
                Some(d) => tuple(&[format!("{{atom,{l},default}}"), FnGen::default().expr(d, &Env::new())]),
                None => format!("{{atom,{l},none}}"),
            };
            tuple(&[format!("{{atom,{l},{}}}", atom(&f.name)), default, binary_lit(l, &f.ty.text())])
        })
        .collect();
    let state = tuple(&[vsn, list(fields)]);
    let arity = |name: &str| module.functions.iter().find(|f| f.name == name).map(|f| f.params.iter().map(|p| p.name.clone()).collect::<Vec<_>>()).unwrap_or_default();
    let convs = |list_of: &[(String, String)]| {
        list(
            list_of
                .iter()
                .map(|(field, name)| {
                    let params = arity(name);
                    let fun = format!("{{'fun',{l},{{function,{},{}}}}}", atom(name), params.len());
                    tuple(&[format!("{{atom,{l},{}}}", atom(field)), fun, list(params.iter().map(|p| format!("{{atom,{l},{}}}", atom(p))).collect())])
                })
                .collect(),
        )
    };
    let mut forms = vec![function(l, "$potion_state", 0, &[clause(l, &[], &[state])])];
    if module.migrations.is_empty() {
        return forms;
    }
    let steps: Vec<String> = module
        .migrations
        .iter()
        .map(|m| {
            let downs = if m.downgrades.is_empty() && !m.upgrades.is_empty() { format!("{{atom,{l},none}}") } else { convs(&m.downgrades) };
            tuple(&[binary_lit(l, &m.from), binary_lit(l, &m.to), convs(&m.upgrades), downs])
        })
        .collect();
    forms.push(function(l, "$potion_migrations", 0, &[clause(l, &[], &[list(steps)])]));
    forms
}

/// The function every server module exports that turns a `server<T>` value
/// (a pid or a registered name) into a pid.
pub const PID_OF_SERVER: &str = "pid@";

/// A server's `dest@/1`: what `send` sends to (see `server_forms`).
pub const DEST_OF_SERVER: &str = "dest@";

/// What a server answers a call it does not know (one of another build,
/// from another node), so that the call raises in the caller, not the
/// server.
pub const UNKNOWN_CALL: &str = "Potion.unknown_call@";

/// The run-time module of servers a supervisor opens per key (`module
/// "Potion.keyed@"` in lib/Core.potion), built along when a supervisor has
/// such an entry.
pub const KEYED_MODULE: &str = "Potion.keyed@";

/// The run-time module of topics (`module "Potion.topic@"` in
/// lib/Core.potion), built along when a module uses one.
pub const TOPIC_MODULE: &str = "Potion.topic@";

/// The run-time module of extern servers (`module "Potion.extern@"` in
/// lib/Core.potion).
pub const EXTERN_MODULE: &str = "Potion.extern@";

/// What an extern server's own `start` is called on the BEAM: `start/1` is
/// `Database.start(...)`.
pub const EXTERN_START: &str = "start@extern";

/// The run-time module of `monitor`, `link` and the texts of errors
/// (`module "Potion.monitor@"` in lib/Core.potion), built along when a
/// module uses it.
pub const MONITOR_MODULE: &str = "Potion.monitor@";
/// The module `annotations<V, Where>(value)` is a call of until
/// `crate::comptime` replaces it. There is no such module.
pub const ANNOTATIONS_MODULE: &str = "Potion.annotations@";

/// The test runner of `potion test` (src/runtime/test.erl).
pub const TEST_MODULE: &str = "Potion.test@";
pub const TEST_FORMS: &str = include_str!("runtime/test.forms");

/// The runtime of `<T: number>` arithmetic (`module
/// "Potion.num@"` in lib/Int.potion).
pub const NUM_MODULE: &str = "Potion.num@";
/// The function of [`IFACE_MODULE`] that calls an interface's function whose
/// declared result is `ret`: a server takes one that gives nothing as a
/// `cast`.
pub fn iface_send(ret: &Type) -> &'static str {
    if *ret == Type::Void { "tell" } else { "call" }
}

/// The runtime of interface calls (`module "Potion.iface@"` in
/// lib/Core.potion).
pub const IFACE_MODULE: &str = "Potion.iface@";
/// What running streams have open (`module "Potion.stream@"` in
/// lib/Core.potion).
pub const STREAM_MODULE: &str = "Potion.stream@";
/// The runtime of `Json.decode` and `Json.encode` (`module "Potion.json@"`
/// in lib/Json.potion).
pub const JSON_MODULE: &str = "Potion.json@";
/// What the run-time modules written in Potion call for what Potion cannot
/// write (src/runtime/erlang.erl).
pub const ERLANG_HELPER_MODULE: &str = "Potion.erlang@";
pub const ERLANG_HELPER_FORMS: &str = include_str!("runtime/erlang.forms");
/// `potion migrate` (`bin/<name> migrate`): a module made for each build of
/// a project with `[sql]`, holding the schema's files and the database entry
/// they go to; `main/0` hands them to `module "Potion.dbmigrate@"` in
/// lib/Sql.potion and gives `{ok, Applied}` or `{error, Text}`.
pub const MIGRATIONS_MODULE: &str = "Potion.migrations@";
pub const DB_MIGRATE_MODULE: &str = "Potion.dbmigrate@";

/// The program's `extern sql` types, for `Sql.declared_types()`: a module
/// made for each build of a project with `[sql]`, whose `types/0` gives
/// `[{<<"geometry">>, bytes}, {<<"inet">>, string}, ...]`.
pub const SQL_TYPES_MODULE: &str = "Potion.sqltypes@";

/// The forms of [`SQL_TYPES_MODULE`]: each type's name (lower case) and the
/// Potion type its values travel as (`bytes`, `string`, or a struct's
/// `SqlValue` raw type).
pub fn sql_types_forms(types: &[(String, String)]) -> String {
    let l = 1;
    let items: Vec<String> = types.iter().map(|(n, f)| format!("{{tuple,{l},[{},{{atom,{l},{}}}]}}", binary_lit(l, n), atom(f))).collect();
    let forms = [
        format!("{{attribute,{l},module,{}}}", atom(SQL_TYPES_MODULE)),
        format!("{{attribute,{l},export,[{{types,0}}]}}"),
        function(l, "types", 0, &[clause(l, &[], &[list_of(l, &items)])]),
        format!("{{eof,{}}}", l + 1),
    ];
    forms.iter().map(|f| format!("{f}.\n")).collect()
}

/// The database entry `potion migrate` starts: `App.Db` is supervisor
/// `App`'s child `Db`, an extern server that implements `SqlDatabase`.
#[derive(Debug, Clone, PartialEq)]
pub struct MigrationEntry {
    /// The supervisor (Potion name).
    pub supervisor: String,
    /// The entry's name in it (`Db`).
    pub child: String,
    /// The extern server (Potion name).
    pub server: String,
}

/// A schema file: its name, its text, and its statements with the line
/// each starts at.
#[derive(Debug, Clone, PartialEq)]
pub struct MigrationFile {
    pub name: String,
    pub text: String,
    pub statements: Vec<(usize, String)>,
}

/// The forms of [`MIGRATIONS_MODULE`]: `main() -> 'Potion.dbmigrate@':run(Database, Files)`,
/// with Database `{ok, {Supervisor, Child, Prefix, Server, Name, Label}}`
/// or `{error, Text}`, and Files `[{FileName, Text, [{Line, Statement}]}]`.
pub fn migrations_forms(entry: &Result<MigrationEntry, String>, files: &[MigrationFile]) -> String {
    let l = 1;
    let a = |s: &str| format!("{{atom,{l},{}}}", atom(s));
    let tuple = |items: &[String]| format!("{{tuple,{l},[{}]}}", items.join(","));
    let database = match entry {
        Ok(e) => {
            let sup = beam_module(&e.supervisor);
            tuple(&[
                a("ok"),
                tuple(&[a(&sup), a(&e.child), binary_lit(l, &sup), a(&beam_module(&e.server)), a(&format!("{sup}.{}", e.child)), binary_lit(l, &format!("{}.{}", e.supervisor, e.child))]),
            ])
        }
        Err(text) => tuple(&[a("error"), binary_lit(l, text)]),
    };
    let files: Vec<String> = files
        .iter()
        .map(|f| {
            let statements: Vec<String> = f.statements.iter().map(|(line, text)| tuple(&[format!("{{integer,{l},{line}}}"), binary_lit(l, text)])).collect();
            tuple(&[binary_lit(l, &f.name), binary_lit(l, &f.text), list_of(l, &statements)])
        })
        .collect();
    let forms = [
        format!("{{attribute,{l},module,{}}}", atom(MIGRATIONS_MODULE)),
        format!("{{attribute,{l},export,[{{main,0}}]}}"),
        function(l, "main", 0, &[clause(l, &[], &[remote(l, DB_MIGRATE_MODULE, "run", &[database, list_of(l, &files)])])]),
        format!("{{eof,{}}}", l + 1),
    ];
    forms.iter().map(|f| format!("{f}.\n")).collect()
}


/// Whether messages of type `ty` may be a `monitor`'s `Down<K>`, which a
/// `receive` then makes from Erlang's `DOWN`.
pub fn takes_down(ty: &Type) -> bool {
    let down = |t: &Type| matches!(t, Type::Tuple(ts) if ts.len() == 3 && ts[0] == Type::AtomLit("down".into()));
    match ty {
        Type::Union(ms) => ms.iter().any(down),
        t => down(t),
    }
}

/// A server's `gen_server` functions: `start/1` (linked), `start_detached/1`,
/// `start_link/1,2` (for supervisors), `init/1`, `handle_call/3`,
/// `handle_cast/2`, `terminate/2`, `code_change/3` (`handle_info/2` is
/// [`handle_info`]). Gives the exports and the forms.
fn server_forms(module: &Module) -> (Vec<String>, Vec<String>) {
    let l = module.span.line.max(1);
    let m = beam_module(&module.name);
    let me = format!("{{atom,{l},{}}}", atom(&m));
    let s = var(l, "S");
    let nil = format!("{{nil,{l}}}");
    let mut forms = Vec::new();
    // Started unlinked, then linked: a failing `init` raises once in the caller.
    let p = var(l, "Linked");
    let link = clause(l, &[format!("{{tuple,{l},[{{atom,{l},ok}},{p}]}}")], &[remote(l, "erlang", "link", &[p.clone()]), format!("{{tuple,{l},[{{atom,{l},ok}},{p}]}}")]);
    let other = clause(l, &[var(l, "Failed")], &[var(l, "Failed")]);
    let start_unlinked = remote(l, "gen_server", "start", &[me.clone(), s.clone(), nil.clone()]);
    let linked = format!("{{'case',{l},{start_unlinked},[{link},{other}]}}");
    forms.push(function(l, "start", 1, &[clause(l, &[s.clone()], &[started(l, &m, linked)])]));
    forms.push(function(l, "start_detached", 1, &[clause(l, &[s.clone()], &[started(l, &m, start_unlinked.clone())])]));
    forms.push(function(l, "start_link", 1, &[clause(l, &[s.clone()], &[remote(l, "gen_server", "start_link", &[me.clone(), s.clone(), nil.clone()])])]));
    let name = var(l, "Name");
    let local_name = format!("{{tuple,{l},[{{atom,{l},local}},{name}]}}");
    forms.push(function(
        l,
        "start_link",
        2,
        &[clause(l, &[name.clone(), s.clone()], &[remote(l, "gen_server", "start_link", &[local_name, me.clone(), s.clone(), nil.clone()])])],
    ));
    // A key's server with an `idle_timeout`:
    //   start_link_idle(S, T) -> gen_server:start_link(?MODULE, {'idle@', S, T}, []).
    let t = var(l, "T");
    let idle_init = format!("{{tuple,{l},[{{atom,{l},'idle@'}},{s},{t}]}}");
    forms.push(function(
        l,
        "start_link_idle",
        2,
        &[clause(l, &[s.clone(), t.clone()], &[remote(l, "gen_server", "start_link", &[me.clone(), idle_init.clone(), nil.clone()])])],
    ));
    // Every reply calls 'idle@'(), which with an idle time set starts the
    // idle timer anew (its own message, so that a user's `#timeout` is an
    // ordinary message); the gen_server timeout is never used:
    //   'idle@'() -> case erlang:get('idle@') of
    //       undefined -> infinity;
    //       T -> case erlang:get('idle_ref@') of undefined -> ok; Old -> erlang:cancel_timer(Old) end,
    //            erlang:put('idle_ref@', erlang:start_timer(T, erlang:self(), 'idle@')), infinity
    //   end.
    let idle = local(l, "idle@", &[]);
    let got = var(l, "Got");
    let old = var(l, "Old");
    let infinity = format!("{{atom,{l},infinity}}");
    let cancel = format!(
        "{{'case',{l},{},[{},{}]}}",
        remote(l, "erlang", "get", &[format!("{{atom,{l},'idle_ref@'}}")]),
        clause(l, &[format!("{{atom,{l},undefined}}")], &[format!("{{atom,{l},ok}}")]),
        clause(l, &[old.clone()], &[remote(l, "erlang", "cancel_timer", &[old.clone()])])
    );
    let start = remote(
        l,
        "erlang",
        "put",
        &[
            format!("{{atom,{l},'idle_ref@'}}"),
            remote(l, "erlang", "start_timer", &[got.clone(), remote(l, "erlang", "self", &[]), format!("{{atom,{l},'idle@'}}")]),
        ],
    );
    forms.push(function(
        l,
        "idle@",
        0,
        &[clause(
            l,
            &[],
            &[format!(
                "{{'case',{l},{},[{},{}]}}",
                remote(l, "erlang", "get", &[format!("{{atom,{l},'idle@'}}")]),
                clause(l, &[format!("{{atom,{l},undefined}}")], &[infinity.clone()]),
                clause(l, &[got.clone()], &[cancel, start, infinity])
            )],
        )],
    ));
    let has_init = module.functions.iter().any(|f| f.name == handler_name("init"));
    let has_terminate = module.functions.iter().any(|f| f.name == handler_name("terminate"));
    let first = if has_init { local(l, &handler_name("init"), &[s.clone()]) } else { s.clone() };
    // Where `Potion.watch@` sends the request to suspend a busy server, so
    // that it comes before the messages that wait already:
    //   erlang:put('$potion_urgent', erlang:alias([priority])).
    let urgent = remote(l, "erlang", "alias", &[list_of(l, &[format!("{{atom,{l},priority}}")])]);
    let mut init_body = vec![remote(l, "erlang", "put", &[format!("{{atom,{l},'$potion_urgent'}}"), urgent])];
    if has_terminate {
        // So that `terminate` runs when the supervisor stops the server.
        init_body.push(remote(l, "erlang", "process_flag", &[format!("{{atom,{l},trap_exit}}"), format!("{{atom,{l},true}}")]));
    }
    init_body.push(format!("{{tuple,{l},[{{atom,{l},ok}},{first},{idle}]}}"));
    let set_idle = remote(l, "erlang", "put", &[format!("{{atom,{l},'idle@'}}"), t.clone()]);
    forms.push(function(
        l,
        "init",
        1,
        &[clause(l, &[idle_init], &[set_idle, local(l, "init", &[s.clone()])]), clause(l, &[s.clone()], &init_body)],
    ));
    let msg = var(l, "Msg");
    let mut calls = Vec::new();
    let mut casts = Vec::new();
    for f in &module.functions {
        let Some(h) = &f.handler else { continue };
        let plain = f.name.trim_end_matches("@handler");
        let fl = f.span.line;
        let waits = f.caller().is_some();
        let args: Vec<String> = (1..f.params.len() - usize::from(waits)).map(|i| var(fl, &format!("A{i}"))).collect();
        let mut items = vec![format!("{{atom,{fl},{}}}", atom(plain))];
        items.extend(args.iter().cloned());
        let pattern = format!("{{tuple,{fl},[{}]}}", items.join(","));
        let mut all = vec![s.clone()];
        if waits {
            let (process, tag) = (var(fl, "FromPid"), var(fl, "FromTag"));
            all.push(struct_new(fl, crate::builtin::CALLER, &[("process".into(), process), ("tag".into(), tag)]));
        }
        all.extend(args.iter().cloned());
        let run = local(fl, &f.name, &all);
        match h {
            Handler::Call { .. } => {
                let gives = f.call_reply(&module.name).1;
                let body = if gives == Gives::State {
                    format!("{{tuple,{fl},[{{atom,{fl},noreply}},{run},{idle}]}}")
                } else if gives == Gives::Later {
                    format!("{{block,{fl},[{run},{{tuple,{fl},[{{atom,{fl},noreply}},{s},{idle}]}}]}}")
                } else if gives == Gives::Both {
                    let (r, s2) = (var(fl, "R"), var(fl, "S2"));
                    format!(
                        "{{'case',{fl},{run},[{}]}}",
                        clause(fl, &[format!("{{tuple,{fl},[{r},{s2}]}}")], &[format!("{{tuple,{fl},[{{atom,{fl},reply}},{r},{s2},{idle}]}}")])
                    )
                } else {
                    format!("{{tuple,{fl},[{{atom,{fl},reply}},{run},{s},{idle}]}}")
                };
                let from = if waits { format!("{{tuple,{fl},[{},{}]}}", var(fl, "FromPid"), var(fl, "FromTag")) } else { var(fl, "_From") };
                calls.push(clause(fl, &[pattern, from, s.clone()], &[body]));
            }
            Handler::Cast => casts.push(clause(fl, &[pattern, s.clone()], &[format!("{{tuple,{fl},[{{atom,{fl},noreply}},{run},{idle}]}}")])),
            Handler::Receive => {}
        }
    }
    // Messages no handler takes: from code outside Potion, or from a node
    // that runs another build. The server goes on: a call raises in the
    // caller (see `call@`), a cast is logged and dropped.
    //   handle_call(Msg, _From, S) -> {reply, {'Potion.unknown_call@', Msg}, S, idle@()};
    //   handle_cast(Msg, S) -> logger:warning(...), {noreply, S, idle@()}.
    let unknown_reply = format!("{{tuple,{l},[{{atom,{l},'{UNKNOWN_CALL}'}},{msg}]}}");
    calls.push(clause(l, &[msg.clone(), var(l, "_From"), s.clone()], &[format!("{{tuple,{l},[{{atom,{l},reply}},{unknown_reply},{s},{idle}]}}")]));
    let dropped = remote(
        l,
        "logger",
        "warning",
        &[
            format!("{{string,{l},\"~p (server ~ts) dropped a cast it does not take: ~p\"}}"),
            list_of(l, &[remote(l, "erlang", "self", &[]), binary_lit(l, &module.name), msg.clone()]),
        ],
    );
    casts.push(clause(l, &[msg.clone(), s.clone()], &[dropped, format!("{{tuple,{l},[{{atom,{l},noreply}},{s},{idle}]}}")]));
    forms.push(function(l, "handle_call", 3, &calls));
    forms.push(function(l, "handle_cast", 2, &casts));
    if has_terminate {
        // terminate(Reason, S) -> 'terminate@handler'(S, 'Potion.monitor@':reason(Reason)).
        let r = var(l, "Reason");
        let why = remote(l, MONITOR_MODULE, "reason", &[r.clone()]);
        forms.push(function(l, "terminate", 2, &[clause(l, &[r, s.clone()], &[local(l, &handler_name("terminate"), &[s.clone(), why])])]));
    } else {
        forms.push(function(l, "terminate", 2, &[clause(l, &[var(l, "_Reason"), var(l, "_S")], &[void(l)])]));
    }
    // A call through the server's handle: {via, ...} for a key's server,
    // whose module retries a call that found it closing; a call the server
    // did not know (another build's) raises here.
    //   'call@'({via, M, _} = H, Msg, T) -> 'answer@'(M:'call@'(H, Msg, T));
    //   'call@'(H, Msg, T) -> 'answer@'(gen_server:call(H, Msg, T)).
    //   'answer@'({'Potion.unknown_call@', Msg}) -> erlang:error({unknown_call, Msg});
    //   'answer@'(R) -> R.
    let (h, vm2) = (var(l, "H"), var(l, "M"));
    let via_h = format!("{{match,{l},{{tuple,{l},[{{atom,{l},via}},{vm2},{{var,{l},'_'}}]}},{h}}}");
    let via_call = format!("{{call,{l},{{remote,{l},{vm2},{{atom,{l},'call@'}}}},[{h},{msg},{t}]}}");
    forms.push(function(
        l,
        "call@",
        3,
        &[
            clause(l, &[via_h, msg.clone(), t.clone()], &[local(l, "answer@", &[via_call])]),
            clause(l, &[h.clone(), msg.clone(), t.clone()], &[local(l, "answer@", &[remote(l, "gen_server", "call", &[h.clone(), msg.clone(), t.clone()])])]),
        ],
    ));
    let r = var(l, "R");
    forms.push(function(
        l,
        "answer@",
        1,
        &[
            clause(l, &[unknown_reply.clone()], &[remote(l, "erlang", "error", &[format!("{{tuple,{l},[{{atom,{l},unknown_call}},{msg}]}}")])]),
            clause(l, &[r.clone()], &[r.clone()]),
        ],
    ));
    // code_change(Old, S, Extra) -> 'Potion.migrate@':code_change(?MODULE, Old, S, Extra).
    let (old, extra) = (var(l, "Old"), var(l, "Extra"));
    forms.push(function(
        l,
        "code_change",
        3,
        &[clause(l, &[old.clone(), s.clone(), extra.clone()], &[remote(l, crate::migrate::MODULE, "code_change", &[me.clone(), old, s.clone(), extra])])],
    ));
    // `server<T>` used as a `pid<...>`: a pid stays, a registered name
    // (a supervisor's child) becomes the pid running now.
    //   'pid@'(P) when is_pid(P) -> P;
    //   'pid@'(N) -> case erlang:whereis(N) of undefined -> erlang:error({server_not_running, N}); P -> P end.
    let (p, n) = (var(l, "P"), var(l, "N"));
    let is_pid = format!("{{clause,{l},[{p}],[[{{call,{l},{{atom,{l},is_pid}},[{p}]}}]],[{p}]}}");
    let missing = clause(
        l,
        &[format!("{{atom,{l},undefined}}")],
        &[remote(l, "erlang", "error", &[format!("{{tuple,{l},[{{atom,{l},server_not_running}},{n}]}}")])],
    );
    let found = clause(l, &[p.clone()], &[p.clone()]);
    let lookup = format!("{{'case',{l},{},[{missing},{found}]}}", remote(l, "erlang", "whereis", &[n.clone()]));
    // A server opened per key, {via, Module, Name}:
    //   'pid@'({via, M, N}) -> case M:whereis_name(N) of undefined -> erlang:error({server_not_running, N}); P -> P end;
    let (vm, vn) = (var(l, "M"), var(l, "N"));
    let via_pat = format!("{{tuple,{l},[{{atom,{l},via}},{vm},{vn}]}}");
    let missing_via = clause(
        l,
        &[format!("{{atom,{l},undefined}}")],
        &[remote(l, "erlang", "error", &[format!("{{tuple,{l},[{{atom,{l},server_not_running}},{vn}]}}")])],
    );
    let whereis = format!("{{call,{l},{{remote,{l},{vm},{{atom,{l},whereis_name}}}},[{vn}]}}");
    let via = clause(l, &[via_pat], &[format!("{{'case',{l},{whereis},[{missing_via},{}]}}", clause(l, &[p.clone()], &[p.clone()]))]);
    // A supervisor's child, {Name, Node}: by the name on this node, else
    // asked of its node.
    //   'pid@'({N, Node}) when is_atom(N), Node =:= node() -> 'pid@'(N);
    //   'pid@'({N, Node}) when is_atom(N), is_atom(Node) ->
    //       case catch erpc:call(Node, erlang, whereis, [N], 5000) of P when is_pid(P) -> P; _ -> erlang:error({server_not_running, N}) end;
    let node_v = var(l, "Node");
    let named_pat = format!("{{tuple,{l},[{n},{node_v}]}}");
    let here = op2(l, "=:=", node_v.clone(), format!("{{call,{l},{{atom,{l},node}},[]}}"));
    let is_atom = |x: &str| format!("{{call,{l},{{atom,{l},is_atom}},[{x}]}}");
    let local_named = format!("{{clause,{l},[{named_pat}],[[{},{here}]],[{}]}}", is_atom(&n), local(l, PID_OF_SERVER, &[n.clone()]));
    let asked = format!(
        "{{'catch',{l},{}}}",
        remote(l, "erpc", "call", &[node_v.clone(), format!("{{atom,{l},erlang}}"), format!("{{atom,{l},whereis}}"), list_of(l, &[n.clone()]), format!("{{integer,{l},5000}}")])
    );
    let found_remote = format!("{{clause,{l},[{p}],[[{{call,{l},{{atom,{l},is_pid}},[{p}]}}]],[{p}]}}");
    let missing_remote = clause(l, &[format!("{{var,{l},'_'}}")], &[remote(l, "erlang", "error", &[format!("{{tuple,{l},[{{atom,{l},server_not_running}},{n}]}}")])]);
    let remote_named = format!("{{clause,{l},[{named_pat}],[[{},{}]],[{{'case',{l},{asked},[{found_remote},{missing_remote}]}}]}}", is_atom(&n), is_atom(&node_v));
    forms.push(function(l, PID_OF_SERVER, 1, &[is_pid, local_named, remote_named, via, clause(l, &[n.clone()], &[lookup])]));
    // Where `send` goes: a pid, a registered name or {Name, Node} as is
    // ({Name, Node} of this node as the name, which `send_after` takes),
    // a server opened per key as its pid now.
    //   'dest@'({via, _, _} = V) -> 'pid@'(V);
    //   'dest@'({N, Node}) when is_atom(N), Node =:= node() -> N;
    //   'dest@'(D) -> D.
    let (v, d) = (var(l, "V"), var(l, "D"));
    let via_v = format!("{{match,{l},{{tuple,{l},[{{atom,{l},via}},{{var,{l},'_'}},{{var,{l},'_'}}]}},{v}}}");
    let here_dest = format!("{{clause,{l},[{named_pat}],[[{},{here}]],[{n}]}}", is_atom(&n));
    forms.push(function(l, DEST_OF_SERVER, 1, &[clause(l, &[via_v], &[local(l, PID_OF_SERVER, &[v.clone()])]), here_dest, clause(l, &[d.clone()], &[d.clone()])]));
    let exports = ["start/1", "start_detached/1", "start_link/1", "start_link/2", "start_link_idle/2", "call@/3", "init/1", "handle_call/3", "handle_cast/2", "handle_info/2", "terminate/2", "code_change/3", "pid@/1", "dest@/1"]
        .iter()
        .map(|e| {
            let (n, a) = e.split_once('/').unwrap();
            format!("{{{},{a}}}", atom(n))
        })
        .collect();
    forms.insert(0, format!("{{attribute,{l},behaviour,gen_server}}"));
    (exports, forms)
}

/// A server's `handle_info/2`: a message its `receive` takes goes to it;
/// any other is logged and dropped, as `receive` does.
fn handle_info(module: &Module, checkers: &Checkers) -> Vec<String> {
    let l = module.span.line.max(1);
    let (m, s) = (var(l, "Msg"), var(l, "S"));
    let warn = remote(
        l,
        "logger",
        "warning",
        &[
            format!("{{string,{l},\"~p (server ~ts) dropped a message it does not take: ~p\"}}"),
            list_of(l, &[remote(l, "erlang", "self", &[]), binary_lit(l, &module.name), m.clone()]),
        ],
    );
    let idle = local(l, "idle@", &[]);
    let drop = format!("{{tuple,{l},[{{atom,{l},noreply}},{s},{idle}]}}");
    let body = match module.functions.iter().find(|f| f.handler == Some(Handler::Receive)) {
        Some(f) => {
            let test = type_test(l, &f.params[1].ty, "Msg", checkers);
            let take = format!("{{tuple,{l},[{{atom,{l},noreply}},{},{idle}]}}", local(l, &f.name, &[s.clone(), m.clone()]));
            if_bool(l, test, &[take], &[warn, drop.clone()])
        }
        None => format!("{{block,{l},[{warn},{}]}}", drop.clone()),
    };
    let takes = module.functions.iter().find(|f| f.handler == Some(Handler::Receive)).is_some_and(|f| takes_down(&f.params[1].ty));
    let info = if takes {
        // A monitor's `DOWN` becomes its `Down<K>` first.
        let raw = var(l, "Raw");
        let made = format!("{{match,{l},{m},{}}}", remote(l, MONITOR_MODULE, "down", &[raw.clone()]));
        function(l, "info@", 2, &[clause(l, &[raw, s.clone()], &[made, body])])
    } else {
        function(l, "info@", 2, &[clause(l, &[m.clone(), s.clone()], &[body])])
    };
    // handle_info({timeout, Ref, 'idle@'}, S): the idle timer ran out. The
    // current timer with nothing waiting closes the server; with messages
    // waiting it starts again; an old timer's message is dropped:
    //   case erlang:get('idle_ref@') of
    //       Ref -> case erlang:process_info(erlang:self(), message_queue_len) of
    //                  {message_queue_len, 0} -> {stop, normal, S};
    //                  _ -> {noreply, S, 'idle@'()}
    //              end;
    //       _ -> {noreply, S, infinity}
    //   end.
    let r = var(l, "Ref");
    let queue = remote(l, "erlang", "process_info", &[remote(l, "erlang", "self", &[]), format!("{{atom,{l},message_queue_len}}")]);
    let close = format!(
        "{{'case',{l},{queue},[{},{}]}}",
        clause(l, &[format!("{{tuple,{l},[{{atom,{l},message_queue_len}},{{integer,{l},0}}]}}")], &[format!("{{tuple,{l},[{{atom,{l},stop}},{{atom,{l},normal}},{s}]}}")]),
        clause(l, &[var(l, "_")], &[drop.clone()])
    );
    let on_timeout = format!(
        "{{'case',{l},{},[{},{}]}}",
        remote(l, "erlang", "get", &[format!("{{atom,{l},'idle_ref@'}}")]),
        clause(l, &[r.clone()], &[close]),
        clause(l, &[var(l, "_")], &[format!("{{tuple,{l},[{{atom,{l},noreply}},{s},{{atom,{l},infinity}}]}}")])
    );
    let fired = format!("{{tuple,{l},[{{atom,{l},timeout}},{r},{{atom,{l},'idle@'}}]}}");
    let mut clauses = vec![clause(l, &[fired, s.clone()], &[on_timeout])];
    if module.functions.iter().any(|f| f.name == handler_name("terminate")) {
        // The server traps exits (for `terminate`), but a linked process
        // ending still ends it, as without: {'EXIT', _, normal} is ignored,
        // any other reason stops the server with it.
        let exit = |r: &str| format!("{{tuple,{l},[{{atom,{l},'EXIT'}},{{var,{l},'_'}},{r}]}}");
        clauses.push(clause(l, &[exit(&format!("{{atom,{l},normal}}")), s.clone()], &[drop.clone()]));
        let r = var(l, "Reason");
        clauses.push(clause(l, &[exit(&r), s.clone()], &[format!("{{tuple,{l},[{{atom,{l},stop}},{r},{s}]}}")]));
    }
    clauses.push(clause(l, &[m.clone(), s.clone()], &[local(l, "info@", &[m.clone(), s.clone()])]));
    vec![info, function(l, "handle_info", 2, &clauses)]
}

/// An extern server's `'start@'/2`, which starts the library's process under
/// a name (a supervisor's child: its path), and `start/1`,
/// `Database.start(...)`, which starts one on its own under
/// `'Potion.Database@'` (a name no path has). Both go through
/// `Potion.extern@` (lib/Core.potion); its own `start` is [`EXTERN_START`].
fn extern_server_forms(module: &Module) -> (Vec<String>, Vec<String>) {
    let l = module.span.line.max(1);
    let m = beam_module(&module.name);
    let own = module.functions.iter().find(|f| f.name == EXTERN_START).expect("checked: an extern server has a `start`");
    let (state, name) = (var(l, "State"), var(l, "Name"));
    // fun() -> 'start@extern'(State, Name) end (or without the name).
    let start_with = |n: &str| {
        let args = if own.params.len() == 2 { vec![state.clone(), n.to_string()] } else { vec![state.clone()] };
        format!("{{'fun',{l},{{clauses,[{}]}}}}", clause(l, &[], &[local(l, EXTERN_START, &args)]))
    };
    let alone = format!("{{atom,{l},{}}}", atom(&format!("{m}@")));
    let mut start_alone = vec![remote(l, EXTERN_MODULE, "alone", &[format!("{{atom,{l},{}}}", atom(&m)), alone.clone(), start_with(&alone)])];
    if module.implements.iter().any(|(t, _)| matches!(t, Type::Interface(n, _) if n == crate::ast::SQL_DATABASE)) {
        start_alone.insert(0, know_database(l, alone, &m));
    }
    let forms = vec![
        function(l, "start@", 2, &[clause(l, &[name.clone(), state.clone()], &[remote(l, EXTERN_MODULE, "start", &[name.clone(), start_with(&name)])])]),
        function(
            l,
            "start",
            1,
            &[clause(l, &[state.clone()], &start_alone)],
        ),
    ];
    (vec![format!("{{{},2}}", atom("start@")), format!("{{{},1}}", atom("start"))], forms)
}

/// `persistent_term:put({'$potion_db', Name}, 'Potion.Postgres')`: which
/// package's functions run the queries of the database registered as `name`,
/// for a value whose type says only `SqlDatabase` (`Potion.db@` in
/// lib/Sql.potion reads it).
fn know_database(l: usize, name: String, server: &str) -> String {
    let key = format!("{{tuple,{l},[{{atom,{l},'$potion_db'}},{name}]}}");
    remote(l, "persistent_term", "put", &[key, format!("{{atom,{l},{}}}", atom(server))])
}

/// A supervisor's functions: `start/0` (registers it under its own name and
/// links it), `start_link/0` (for a parent supervisor), `init/1`, and
/// `start_child@/1`, which starts a server child from its initial state
/// (built anew at each restart). Gives the exports and the forms.
fn supervisor_forms(module: &Module, sup: &Supervisor) -> (Vec<String>, Vec<String>) {
    let l = module.span.line.max(1);
    let m = beam_module(&module.name);
    let me = format!("{{atom,{l},{}}}", atom(&m));
    // Each copy of a supervisor registers its servers under its path, a
    // prefix it is started with: `Potion.App`, then `.PaymentsEu` for a
    // child `Payments() as PaymentsEu`. Only the root is registered itself.
    let prefix = var(l, "Prefix");
    let own_prefix = binary_lit(l, &m);
    let local_name = format!("{{tuple,{l},[{{atom,{l},local}},{me}]}}");
    let start_link = remote(l, "supervisor", "start_link", &[local_name, me.clone(), own_prefix]);
    let mut forms = vec![format!("{{attribute,{l},behaviour,supervisor}}")];
    forms.push(function(l, "start_link", 0, &[clause(l, &[], &[start_link.clone()])]));
    forms.push(function(l, "start_link", 1, &[clause(l, &[prefix.clone()], &[remote(l, "supervisor", "start_link", &[me.clone(), prefix.clone()])])]));
    // `App.start()`: linked, raises if a child cannot start.
    let started_ok = started(l, &m, start_link);
    forms.push(function(l, "start", 0, &[clause(l, &[], &[started_ok, void(l)])]));
    let key = |k: &str| format!("{{atom,{l},{}}}", atom(k));
    let map = |entries: Vec<(String, String)>| {
        format!("{{map,{l},[{}]}}", entries.iter().map(|(k, v)| format!("{{map_field_assoc,{l},{k},{v}}}")).collect::<Vec<_>>().join(","))
    };
    let flags = map(vec![
        (key("strategy"), key(&sup.strategy)),
        (key("intensity"), format!("{{integer,{l},{}}}", sup.max_restarts)),
        (key("period"), format!("{{integer,{l},{}}}", sup.max_seconds)),
    ]);
    // iolist_to_binary([Prefix, <<".Name">>])
    let under = |cl: usize, name: &str| remote(cl, "erlang", "iolist_to_binary", &[list_of(cl, &[prefix.clone(), binary_lit(cl, &format!(".{name}"))])]);
    let mut specs = Vec::new();
    let mut databases = Vec::new();
    let mut starts = Vec::new();
    let mut keyed = Vec::new();
    for c in &sup.children {
        let cl = c.span.line;
        // `modules`: the module running the child, which release_handler
        // reads to find the processes of a module it updates.
        let mut module_of = None;
        let (start, kind) = match &c.supervisor {
            Some(child) => {
                let p = if c.named { under(cl, &c.name) } else { prefix.clone() };
                module_of = Some(beam_module(child));
                (format!("{{tuple,{cl},[{{atom,{cl},{}}},{{atom,{cl},start_link}},{}]}}", atom(&beam_module(child)), list_of(cl, &[p])), "supervisor")
            }
            // A topic: 'Potion.topic@':start_link(binary_to_atom(<<Prefix/binary, ".Chat">>)),
            // start_link_all for one on all nodes.
            None if c.topic.is_some() => {
                let name = remote(cl, "erlang", "binary_to_atom", &[under(cl, &c.name)]);
                let start = if c.all_nodes { "start_link_all" } else { "start_link" };
                (format!("{{tuple,{cl},[{{atom,{cl},{}}},{{atom,{cl},{start}}},{}]}}", atom(TOPIC_MODULE), list_of(cl, &[name])), "worker")
            }
            None if !c.keys.is_empty() => {
                let f = module.functions.iter().find(|f| f.name == format!("child@{}", c.name)).unwrap();
                let Type::Struct(server, _) = &f.ret else { unreachable!() };
                // A pool, 'Potion.keyed@':'pool@'(binary_to_atom(<<Prefix/binary, ".Cart">>), Entry),
                // with Entry = {'Potion.App', 'Cart', Prefix, Manual, MaxRestarts, MaxSeconds, Idle, 'Potion.Cart'}.
                let pool = remote(cl, "erlang", "binary_to_atom", &[under(cl, &c.name)]);
                let idle = match c.idle_timeout {
                    Some(ms) => format!("{{integer,{cl},{ms}}}"),
                    None => format!("{{atom,{cl},infinity}}"),
                };
                let entry = format!(
                    "{{tuple,{cl},[{me},{{atom,{cl},{}}},{},{{atom,{cl},{}}},{{integer,{cl},{}}},{{integer,{cl},{}}},{idle},{{atom,{cl},{}}}]}}",
                    atom(&c.name),
                    prefix,
                    c.manual,
                    sup.max_restarts,
                    sup.max_seconds,
                    atom(&beam_module(server))
                );
                // start_key@('Cart', K, Prefix) -> 'Potion.Cart':start_link('child@Cart'(Prefix, K));
                // several key fields come as a tuple, {K1, K2}.
                let ks: Vec<String> = (1..=c.keys.len()).map(|i| var(cl, &format!("K{i}"))).collect();
                let key = if ks.len() == 1 { ks[0].clone() } else { format!("{{tuple,{cl},[{}]}}", ks.join(",")) };
                let state = local(cl, &f.name, &std::iter::once(prefix.clone()).chain(ks.iter().cloned()).collect::<Vec<_>>());
                // With an `idle_timeout`: start_link_idle(State, Idle).
                let start_server = match c.idle_timeout {
                    Some(_) => remote(cl, &beam_module(server), "start_link_idle", &[state, idle.clone()]),
                    None => remote(cl, &beam_module(server), "start_link", &[state]),
                };
                keyed.push(clause(cl, &[format!("{{atom,{cl},{}}}", atom(&c.name)), key, prefix.clone()], &[start_server]));
                (format!("{{tuple,{cl},[{{atom,{cl},{}}},{{atom,{cl},'pool@'}},{}]}}", atom(KEYED_MODULE), list_of(cl, &[pool, entry])), "supervisor")
            }
            None => {
                let f = module.functions.iter().find(|f| f.name == format!("child@{}", c.name)).unwrap();
                let Type::Struct(server, _) = &f.ret else { unreachable!() };
                // start_child@(Name, Prefix) -> 'Potion.Cache':start_link(binary_to_atom(<<Prefix/binary, ".Name">>), 'child@Name'(Prefix)).
                // An extern server: 'Potion.Database':'start@'(...), the
                // library's process itself the child.
                let name = remote(cl, "erlang", "binary_to_atom", &[under(cl, &c.name)]);
                if c.database {
                    databases.push(know_database(cl, name.clone(), &beam_module(server)));
                }
                let starter = if c.extern_server { "start@" } else { "start_link" };
                let run = remote(cl, &beam_module(server), starter, &[name, local(cl, &f.name, &[prefix.clone()])]);
                starts.push(clause(cl, &[format!("{{atom,{cl},{}}}", atom(&c.name)), prefix.clone()], &[run]));
                if !c.extern_server {
                    module_of = Some(beam_module(server));
                }
                let args = list_of(cl, &[format!("{{atom,{cl},{}}}", atom(&c.name)), prefix.clone()]);
                (format!("{{tuple,{cl},[{me},{{atom,{cl},'start_child@'}},{args}]}}"), "worker")
            }
        };
        let mut spec = vec![(key("id"), key(&c.name)), (key("start"), start), (key("type"), key(kind))];
        if c.extern_server {
            // A library's process: maybe a supervisor or a pool, so waited
            // for until it ends. It stays a `worker`: a tree walker (a
            // release's `suspend`) asks a `supervisor` for its children,
            // which a gen_server (`pg`) crashes on and a gen_event never
            // answers. It runs no module of the project.
            spec.push((key("shutdown"), key("infinity")));
            spec.push((key("modules"), format!("{{nil,{cl}}}")));
        }
        if let Some(m) = module_of {
            spec.push((key("modules"), list_of(cl, &[format!("{{atom,{cl},{}}}", atom(&m))])));
        }
        specs.push(map(spec));
    }
    let init = format!("{{tuple,{l},[{{atom,{l},ok}},{{tuple,{l},[{flags},{}]}}]}}", list_of(l, &specs));
    // The prefix is kept in the process dictionary: `potion start --watch`
    // runs `init` again with it to find a changed supervisor's new children.
    let keep = remote(l, "erlang", "put", &[format!("{{atom,{l},'$potion_prefix'}}"), prefix.clone()]);
    let body: Vec<String> = std::iter::once(keep).chain(databases).chain(std::iter::once(init)).collect();
    forms.push(function(l, "init", 1, &[clause(l, &[prefix.clone()], &body)]));
    if !starts.is_empty() {
        forms.push(function(l, "start_child@", 2, &starts));
    }
    if !keyed.is_empty() {
        forms.push(function(l, "start_key@", 3, &keyed));
    }
    // OTP application callbacks, for `[application] supervisor = "App"`:
    // the application's top supervisor.
    forms.push(function(l, "start", 2, &[clause(l, &[var(l, "_Type"), var(l, "_Args")], &[local(l, "start_link", &[])])]));
    forms.push(function(l, "stop", 1, &[clause(l, &[var(l, "_State")], &[format!("{{atom,{l},ok}}")])]));
    let mut exports: Vec<String> = ["start/0", "start_link/0", "start_link/1", "init/1", "start/2", "stop/1"]
        .iter()
        .map(|e| {
            let (n, a) = e.split_once('/').unwrap();
            format!("{{{},{a}}}", atom(n))
        })
        .collect();
    if !starts.is_empty() {
        exports.push("{'start_child@',2}".into());
    }
    if !keyed.is_empty() {
        exports.push("{'start_key@',3}".into());
    }
    (exports, forms)
}

/// The BEAM module name of Potion module `name`: `Potion.Geometry`, the way
/// Elixir's `Geometry` is `Elixir.Geometry`. Erlang calls it as
/// `'Potion.Geometry':area(...)`, Elixir as `:"Potion.Geometry".area(...)`.
pub fn beam_module(name: &str) -> String {
    format!("Potion.{}", crate::own::beam_name(name))
}

fn not_loaded(l: usize, module: &str) -> String {
    remote(
        l,
        "erlang",
        "nif_error",
        &[format!("{{tuple,{l},[{{atom,{l},potion_nif_not_loaded}},{{atom,{l},{}}}]}}", atom(&beam_module(module)))],
    )
}

/// Quotes an atom (Erlang term syntax).
pub fn atom(name: &str) -> String {
    let escaped = crate::arity::beam(name).replace('\\', "\\\\").replace('\'', "\\'");
    format!("'{escaped}'")
}

/// A guard: `V` is a tagged value of `kind`.
fn kind_test(l: usize, kind: &crate::ast::Kind, v: &str) -> String {
    let bif = |name: &str, args: &[String]| remote(l, "erlang", name, args);
    let test = bif(&format!("is_{}", kind.erlang), &[v.to_string()]);
    let Some((first, size)) = kind.record else { return test };
    let size = op2(l, "=:=", bif("tuple_size", &[v.to_string()]), format!("{{integer,{l},{size}}}"));
    let tag = op2(l, "=:=", bif("element", &[format!("{{integer,{l},1}}"), v.to_string()]), format!("{{atom,{l},{}}}", atom(first)));
    op2(l, "andalso", test, op2(l, "andalso", size, tag))
}

/// The atom a `regex` value is tagged with at run time.
pub const REGEX_TAG: &str = "$potion_regex";

/// The atom a `Sql` value is tagged with at run time: `{'$potion_sql',
/// Parts}` (see [`crate::sql`]).
pub const SQL_TAG: &str = "$potion_sql";

/// The atom a `Html` value is tagged with at run time: `{'$potion_html',
/// Texts, Values}` (see [`crate::html`]).
pub const HTML_TAG: &str = "$potion_html";

/// The options `re:compile` takes for a regex's flags: Unicode always.
pub fn regex_options(flags: &str) -> Vec<&'static str> {
    let mut out = vec!["unicode", "ucp"];
    for f in flags.chars() {
        out.push(match f {
            'i' => "caseless",
            'm' => "multiline",
            _ => "dotall",
        });
    }
    out
}

/// A `regex` value: `{'$potion_regex', Pattern, Options, none}`. The
/// pattern is compiled where it is used, on the node that runs it (a
/// compiled pattern is a reference from OTP 28 on, which cannot be a
/// literal), and kept in `persistent_term` (see lib/Regex.potion).
fn regex_code(l: usize, pattern: &str, flags: &str) -> String {
    let options: Vec<String> = regex_options(flags).iter().map(|o| format!("{{atom,{l},{o}}}")).collect();
    format!(
        "{{tuple,{l},[{{atom,{l},{}}},{},{},{{atom,{l},none}}]}}",
        atom(REGEX_TAG),
        binary_lit(l, pattern),
        list_of(l, &options)
    )
}

fn const_code(l: usize, e: &Expr) -> String {
    match &e.kind {
        ExprKind::Int(s) => format!("{{integer,{l},{s}}}"),
        ExprKind::Float(s) => format!("{{float,{l},{s}}}"),
        ExprKind::ToFloat(inner) => match &inner.kind {
            ExprKind::Int(s) => format!("{{float,{l},{s}.0}}"),
            ExprKind::Unary(UnOp::Neg, x) if matches!(x.kind, ExprKind::Int(_)) => {
                format!("{{op,{l},'-',{}}}", const_code(l, &Expr::new(ExprKind::ToFloat(x.clone()), x.span)))
            }
            _ => const_code(l, inner),
        },
        ExprKind::Bool(b) => format!("{{atom,{l},{b}}}"),
        ExprKind::Atom(a) => format!("{{atom,{l},{}}}", atom(a)),
        ExprKind::Str(text) => binary_lit(l, text),
        ExprKind::Regex(pattern, flags) => regex_code(l, pattern, flags),
        ExprKind::Unary(UnOp::Neg, inner) => format!("{{op,{l},'-',{}}}", const_code(l, inner)),
        ExprKind::List(items) => items.iter().rev().fold(format!("{{nil,{l}}}"), |acc, x| format!("{{cons,{l},{},{acc}}}", const_code(l, x))),
        ExprKind::Tuple(items) => format!("{{tuple,{l},[{}]}}", items.iter().map(|x| const_code(l, x)).collect::<Vec<_>>().join(",")),
        ExprKind::Map(entries) => format!(
            "{{map,{l},[{}]}}",
            entries.iter().map(|(k, v)| format!("{{map_field_assoc,{l},{},{}}}", const_code(l, k), const_code(l, v))).collect::<Vec<_>>().join(",")
        ),
        ExprKind::StructLit(name, fields) => remote(l, &beam_module(name), NEW_STRUCT, &fields.iter().map(|(_, x)| const_code(l, x)).collect::<Vec<_>>()),
        ExprKind::RemoteCall(m, f, _) if crate::provide::is_call(e) => remote(l, &beam_module(m), crate::provide::written(f), &[]),
        // An implicit cast, as of the 5 in `price: Decimal = 5`.
        ExprKind::RemoteCall(m, f, args) => remote(l, &beam_module(m), f, &args.iter().map(|x| const_code(l, x)).collect::<Vec<_>>()),
        // Left out from Erlang or Elixir: nothing provides it.
        ExprKind::Provided(p) => remote(l, "erlang", "error", &[format!("{{tuple,{l},[{{atom,{l},not_provided}},{}]}}", binary_lit(l, &p.ty.to_string()))]),
        _ => unreachable!("the type checker allows only constants as defaults"),
    }
}

fn string_lit(s: &str) -> String {
    let escaped = s.replace('\\', "\\\\").replace('"', "\\\"");
    format!("\"{escaped}\"")
}

/// An Erlang variable. A parameter of code written in place (see
/// `FnGen::in_place`) may stand for the code of its argument instead, which
/// is then the "name".
fn var(l: usize, name: &str) -> String {
    if name.starts_with('{') {
        return name.to_string();
    }
    format!("{{var,{l},{}}}", atom(name))
}

fn local(l: usize, f: &str, args: &[String]) -> String {
    format!("{{call,{l},{{atom,{l},{}}},[{}]}}", atom(f), args.join(","))
}

fn remote(l: usize, m: &str, f: &str, args: &[String]) -> String {
    format!("{{call,{l},{{remote,{l},{{atom,{l},{}}},{{atom,{l},{}}}}},[{}]}}", atom(m), atom(f), args.join(","))
}

/// `try <run> after 'Potion.stream@':close(Mark) end`: a run of a stream,
/// which closes what the stream opened since `Mark`.
fn closing(l: usize, run: &str, mark: String) -> String {
    format!("{{'try',{l},[{run}],[],[],[{}]}}", remote(l, STREAM_MODULE, "close", &[mark]))
}

fn op1(l: usize, op: &str, a: String) -> String {
    format!("{{op,{l},{},{a}}}", atom(op))
}

fn op2(l: usize, op: &str, a: String, b: String) -> String {
    format!("{{op,{l},{},{a},{b}}}", atom(op))
}

fn int_lit(l: usize, v: i128) -> String {
    if v < 0 { op1(l, "-", format!("{{integer,{l},{}}}", v.unsigned_abs())) } else { format!("{{integer,{l},{v}}}") }
}

/// A clause's guards: `[]`, or one guard sequence of all the tests.
fn guards(tests: &[String]) -> String {
    if tests.is_empty() { "[]".to_string() } else { format!("[[{}]]", tests.join(",")) }
}

/// A list expression of `items`.
fn list_of(l: usize, items: &[String]) -> String {
    items.iter().rev().fold(format!("{{nil,{l}}}"), |acc, x| format!("{{cons,{l},{x},{acc}}}"))
}

/// `case E of true -> T; false -> F end`
fn if_bool(l: usize, cond: String, on_true: &[String], on_false: &[String]) -> String {
    format!(
        "{{'case',{l},{cond},[{{clause,{l},[{{atom,{l},true}}],[],[{}]}},{{clause,{l},[{{atom,{l},false}}],[],[{}]}}]}}",
        on_true.join(","),
        on_false.join(",")
    )
}

fn void(l: usize) -> String {
    format!("{{atom,{l},ok}}")
}

/// The `x` of an unchecked `erlang.element(1, (x,))`.
pub fn retyped(c: &ExternCall) -> Option<&Expr> {
    match c.args.as_slice() {
        [Expr { kind: ExprKind::Int(n), .. }, Expr { kind: ExprKind::Tuple(items), .. }] if !c.check && c.module == "erlang" && c.function == "element" && n == "1" && items.len() == 1 => {
            items.first()
        }
        _ => None,
    }
}

/// Functions of Erlang that always return `ok`.
fn gives_ok(module: &str, function: &str) -> bool {
    matches!(
        (module, function),
        ("io", "put_chars" | "format" | "fwrite" | "nl") | ("lists", "foreach") | ("timer", "sleep") | ("gen_server", "cast" | "reply" | "stop")
    )
}

/// The expressions as one: a `begin ... end` if there are several.
fn block(l: usize, mut code: Vec<String>) -> String {
    if code.len() == 1 { code.pop().expect("one") } else { format!("{{block,{l},[{}]}}", code.join(",")) }
}

/// The items of the list that `code`, a form `{tag,Line,[...]}`, ends in;
/// `None` if it has another tag.
fn form_items(code: &str, tag: &str) -> Option<Vec<String>> {
    let list = code.strip_prefix('{')?.strip_prefix(tag)?.strip_prefix(',')?;
    let list = list.trim_start_matches(|c: char| c.is_ascii_digit()).strip_prefix(",[")?.strip_suffix("]}")?;
    let (mut items, mut depth, mut start, mut quote, mut escaped) = (Vec::new(), 0, 0, None, false);
    for (i, b) in list.bytes().enumerate() {
        match (quote, b) {
            _ if escaped => escaped = false,
            (Some(_), b'\\') => escaped = true,
            (Some(q), _) if q == b => quote = None,
            (Some(_), _) => {}
            (None, b'\'' | b'"') => quote = Some(b),
            (None, b'{' | b'[' | b'(') => depth += 1,
            (None, b'}' | b']' | b')') => depth -= 1,
            (None, b',') if depth == 0 => {
                items.push(list[start..i].to_string());
                start = i + 1;
            }
            _ => {}
        }
    }
    if start < list.len() {
        items.push(list[start..].to_string());
    }
    Some(items)
}

/// The expressions of a `begin ... end`, also of one at its end; other code is
/// one expression.
fn flat(code: String) -> Vec<String> {
    match form_items(&code, "block") {
        Some(mut items) => {
            let last = items.pop().expect("a block is not empty");
            items.extend(flat(last));
            items
        }
        None => vec![code],
    }
}

/// The parts of a binary `<<...>>` (none for other code).
fn bin_elements(code: &str) -> Vec<String> {
    form_items(code, "bin").unwrap_or_default()
}

/// The characters (as numbers) of a part of a binary that is a text.
fn text_element(element: &str) -> Option<&str> {
    let digits = |s: &str| s.trim_start_matches(|c: char| c.is_ascii_digit()).to_string();
    let rest = element.strip_prefix("{bin_element,")?;
    let rest = &rest[rest.len() - digits(rest).len()..];
    let rest = rest.strip_prefix(",{string,")?;
    let rest = &rest[rest.len() - digits(rest).len()..];
    let (codes, flags) = rest.strip_prefix(",[")?.split_once(']')?;
    let ascii = codes.split(',').all(|c| c.len() < 3 || (c.len() == 3 && c < "128"));
    (flags == "},default,[utf8]}" || (flags == "},default,default}" && ascii)).then_some(codes)
}

/// `<<...>>` of these parts, texts next to each other as one.
fn joined_binary(l: usize, elements: Vec<String>) -> String {
    let mut out: Vec<String> = Vec::new();
    let mut text = String::new();
    let end = |text: &mut String, out: &mut Vec<String>| {
        if !text.is_empty() {
            let chars: String = text.split(',').filter_map(|c| char::from_u32(c.parse().ok()?)).collect();
            out.extend(bin_elements(&binary_lit(l, &chars)));
            text.clear();
        }
    };
    for e in elements {
        match text_element(&e) {
            Some("") => {}
            Some(codes) => {
                if !text.is_empty() {
                    text.push(',');
                }
                text.push_str(codes);
            }
            None => {
                end(&mut text, &mut out);
                out.push(e);
            }
        }
    }
    end(&mut text, &mut out);
    if out.is_empty() {
        return binary_lit(l, "");
    }
    format!("{{bin,{l},[{}]}}", out.join(","))
}

/// The text of a number, atom or bool known now, as `"${...}"` writes it.
/// (Floats and unusual atoms are left to Erlang.)
fn literal_text(code: &str) -> Option<String> {
    let (tag, rest) = code.strip_prefix('{')?.split_once(',')?;
    let value = rest.split_once(',')?.1.strip_suffix('}')?;
    match tag {
        "integer" if value.bytes().all(|b| b.is_ascii_digit()) => {
            let short = value.trim_start_matches('0');
            Some(if short.is_empty() { "0" } else { short }.to_string())
        }
        "atom" => {
            let name = value.trim_matches('\'');
            (!name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')).then(|| name.to_string())
        }
        _ => None,
    }
}

/// Code that can be written any number of times, anywhere: a variable, a
/// number, an atom, a text.
fn is_simple(code: &str) -> bool {
    ["{var,", "{integer,", "{float,", "{atom,", "{nil,"].iter().any(|t| code.starts_with(t))
        || matches!(bin_elements(code).as_slice(), [e] if text_element(e).is_some())
}

/// Whether the code of `e` is such a literal.
fn is_literal(e: &Expr) -> bool {
    matches!(e.kind, ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Bool(_) | ExprKind::Atom(_) | ExprKind::Str(_))
}

/// The variables that `e` reads, and `_` if it has the place of a `|>`.
fn free_names(e: &Expr) -> Vec<String> {
    fn placeholder(e: &Expr) -> bool {
        match &e.kind {
            ExprKind::Placeholder => true,
            ExprKind::Pipe(lhs, _) => placeholder(lhs),
            _ => e.children().into_iter().any(placeholder),
        }
    }
    let mut names = free_in(&[Stmt::Return { value: Some(e.clone()), span: e.span }]);
    if placeholder(e) {
        names.push("_".to_string());
    }
    names
}

fn free_in(body: &[Stmt]) -> Vec<String> {
    Lambda { params: Vec::new(), ret: None, body: body.to_vec(), expr_body: false }.free()
}

/// How a piece of code uses the names around it, in the order it runs. Only
/// the start of the code matters (see `FnGen::in_place`): from the first part
/// that may run or not, or more than once, names are only counted.
#[derive(Default)]
struct Uses {
    events: Vec<Event>,
    /// The names it assigns.
    assigned: std::collections::HashSet<String>,
}

enum Event {
    /// Reads the name, once, here.
    Use(String),
    /// Reads it at some moment, any number of times (in a branch, a loop, a
    /// lambda, a guard).
    Elsewhere(String),
    /// Does something that may be seen, or fail.
    Runs,
}

impl Uses {
    fn any(&self, name: &str) -> bool {
        self.events.iter().any(|e| matches!(e, Event::Use(n) | Event::Elsewhere(n) if n == name))
    }

    /// Whether the code reads `name` once, whatever it does.
    fn once(&self, name: &str) -> bool {
        let mut uses = self.events.iter().filter(|e| matches!(e, Event::Use(n) | Event::Elsewhere(n) if n == name));
        matches!((uses.next(), uses.next()), (Some(Event::Use(_)), None))
    }

    fn elsewhere(&mut self, names: Vec<String>) {
        self.events.extend(names.into_iter().map(Event::Elsewhere));
    }

    fn stmts(&mut self, body: &[Stmt]) {
        assigned(body, &mut self.assigned);
        for (i, s) in body.iter().enumerate() {
            match s {
                Stmt::Expr { expr, .. } if !matches!(expr.kind, ExprKind::For(_)) => self.expr(expr),
                Stmt::Return { value, .. } => value.iter().for_each(|v| self.expr(v)),
                // A name declared here may hide one around it.
                Stmt::Let { value, .. } => {
                    self.expr(value);
                    self.events.push(Event::Runs);
                    return self.elsewhere(free_in(&body[i + 1..]));
                }
                _ => {
                    self.events.push(Event::Runs);
                    return self.elsewhere(free_in(&body[i..]));
                }
            }
            self.events.push(Event::Runs);
        }
    }

    fn expr(&mut self, e: &Expr) {
        match &e.kind {
            ExprKind::Var(n) | ExprKind::AsConst(n) => self.events.push(Event::Use(n.clone())),
            ExprKind::Placeholder => self.events.push(Event::Use("_".to_string())),
            _ if is_literal(e) => {}
            ExprKind::Tuple(xs) | ExprKind::List(xs) => xs.iter().for_each(|x| self.expr(x)),
            ExprKind::StructLit(_, fields) => fields.iter().for_each(|(_, x)| self.expr(x)),
            ExprKind::ListCons(heads, tail) => heads.iter().chain([&**tail]).for_each(|x| self.expr(x)),
            ExprKind::Template(pieces) => {
                for p in pieces {
                    if let TemplatePiece::Value(v) = p {
                        self.expr(v);
                    }
                }
            }
            ExprKind::Call(_, args) | ExprKind::RemoteCall(_, _, args) => {
                args.iter().for_each(|a| self.expr(a));
                self.events.push(Event::Runs);
            }
            ExprKind::ExternCall(c) => {
                c.args.iter().for_each(|a| self.expr(a));
                self.events.push(Event::Runs);
            }
            ExprKind::Apply(f, args) => {
                // A call of a lambda in a variable reads better than one in
                // place.
                self.elsewhere(free_names(f));
                if !matches!(f.kind, ExprKind::Lambda(_) | ExprKind::Var(_)) {
                    self.events.push(Event::Runs);
                }
                args.iter().for_each(|a| self.expr(a));
                self.events.push(Event::Runs);
            }
            ExprKind::Pipe(lhs, call) => {
                self.expr(lhs);
                self.events.push(Event::Runs);
                self.elsewhere(free_names(call));
            }
            ExprKind::Unary(_, x) | ExprKind::Cast(_, x) | ExprKind::ToFloat(x) | ExprKind::Field(x, _) => {
                self.expr(x);
                self.events.push(Event::Runs);
            }
            ExprKind::Binary(op, a, b) if !matches!(op, BinOp::And | BinOp::Or) => {
                self.expr(a);
                self.expr(b);
                // `int` sums and comparisons cannot fail.
                let fails = !matches!(op, BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge)
                    && !(matches!(op, BinOp::Add | BinOp::Sub | BinOp::Mul) && e.ty == Some(Type::Int));
                if fails {
                    self.events.push(Event::Runs);
                }
            }
            // A lambda only reads its variables when it is made.
            ExprKind::Lambda(l) => self.elsewhere(l.free()),
            ExprKind::Match(value, arms) => {
                self.expr(value);
                self.events.push(Event::Runs);
                let none = Expr::new(ExprKind::Int("0".to_string()), e.span);
                self.elsewhere(free_names(&Expr::new(ExprKind::Match(Box::new(none), arms.clone()), e.span)));
            }
            ExprKind::Cond(c, a, b) => {
                self.expr(c);
                self.events.push(Event::Runs);
                self.elsewhere(free_names(a));
                self.elsewhere(free_names(b));
            }
            _ => {
                self.events.push(Event::Runs);
                self.elsewhere(free_names(e));
            }
        }
    }
}

/// The names that `body` assigns, anywhere in it.
fn assigned(body: &[Stmt], out: &mut std::collections::HashSet<String>) {
    for s in body {
        if let Stmt::Assign { name, .. } = s {
            out.insert(name.clone());
        }
        s.blocks().into_iter().for_each(|b| assigned(b, out));
    }
}

/// [`compare_op`] for these two sides: `==` of an `int | float` and a number
/// compares the numbers (`1` is `1.0`), others as they are.
fn compared(op: BinOp, a: &Expr, b: &Expr) -> &'static str {
    let either = |is: &dyn Fn(&Type) -> bool| [a, b].iter().any(|x| x.ty.as_ref().is_some_and(is));
    match op {
        BinOp::Eq if either(&crate::typecheck::number_union) => "==",
        BinOp::Ne if either(&crate::typecheck::number_union) => "/=",
        _ => compare_op(op),
    }
}

/// What the number runtime takes first where `e` gives an `int64 | float`:
/// its integers are `int64`s.
fn checked_integers(l: usize, e: &Expr) -> Option<String> {
    e.ty.as_ref().filter(|t| crate::typecheck::number_union(t) && crate::typecheck::has_int64(t)).map(|_| format!("{{atom,{l},int64}}"))
}

type Env = HashMap<String, String>;

/// Declares `name` (a `let`, `const` or parameter) as the Erlang variable
/// `v`. Besides `name -> v`, the environment keeps `#name -> v` (the
/// declaration, named by its first variable) and `@v -> v` (the
/// declaration's variable now), so that an assignment inside a block can
/// reach the code after the block (see `merge`), even past an inner
/// declaration of the same name.
fn bind(env: &mut Env, name: &str, v: &str) {
    env.insert(name.to_string(), v.to_string());
    env.insert(format!("#{name}"), v.to_string());
    env.insert(format!("@{v}"), v.to_string());
}

/// The names of a `let` pattern, as `bind` declares them.
fn bind_names(env: &mut Env, p: &Pattern) {
    for (n, _) in p.names() {
        if let Some(v) = env.get(n).cloned() {
            bind(env, n, &v);
        }
    }
}

/// A name bound by a pattern or a lambda parameter, hiding any variable of
/// that name: it is not assignable, and `merge` leaves it alone.
fn shadow(env: &mut Env, name: &str, v: &str) {
    env.insert(name.to_string(), v.to_string());
    env.remove(&format!("#{name}"));
}

/// `name = ...;` as the Erlang variable `v`.
fn assign(env: &mut Env, name: &str, v: &str) {
    env.insert(name.to_string(), v.to_string());
    if let Some(o) = env.get(&format!("#{name}")).cloned() {
        env.insert(format!("@{o}"), v.to_string());
    }
}

/// The environment of the code after a block (`outer`, as it was before
/// the block), with the assignments the block made (`inner`).
fn merge(outer: &Env, inner: &Env) -> Env {
    let mut out = outer.clone();
    for (k, v) in outer {
        if k.starts_with('@') {
            if let Some(now) = inner.get(k) {
                if now != v {
                    out.insert(k.clone(), now.clone());
                }
            }
        }
    }
    for (k, o) in outer {
        if let Some(name) = k.strip_prefix('#') {
            if let Some(now) = out.get(&format!("@{o}")).cloned() {
                out.insert(name.to_string(), now);
            }
        }
    }
    out
}

/// A segment of `bytes[...]` as an Erlang `bin_element` (`size` empty for
/// the default).
fn bin_element(l: usize, kind: &SegKind, value: String, size: String) -> String {
    let end = |little: bool| if little { "little" } else { "big" };
    let (size, types) = match kind {
        SegKind::Int { signed, bits, little } => (
            format!("{{integer,{l},{bits}}}"),
            format!("[integer,{},{}]", if *signed { "signed" } else { "unsigned" }, end(*little)),
        ),
        SegKind::Float { bits, little } => (format!("{{integer,{l},{bits}}}"), format!("[float,{}]", end(*little))),
        SegKind::Bytes(_) | SegKind::Rest => (if size.is_empty() { "default".into() } else { size }, "[binary]".into()),
        SegKind::Byte | SegKind::Text | SegKind::Raw(_) => ("default".into(), "default".into()),
    };
    format!("{{bin_element,{l},{value},{size},{types}}}")
}

/// 2 to the power `n`, in decimal.
fn pow2(n: u32) -> String {
    // Little-endian decimal digits.
    let mut digits = vec![1u8];
    for _ in 0..n {
        let mut carry = 0;
        for d in digits.iter_mut() {
            let v = *d * 2 + carry;
            *d = v % 10;
            carry = v / 10;
        }
        if carry > 0 {
            digits.push(carry);
        }
    }
    digits.iter().rev().map(|d| char::from(b'0' + d)).collect()
}

/// A positive decimal number less one.
fn minus_one(n: &str) -> String {
    let mut digits: Vec<u8> = n.bytes().map(|b| b - b'0').collect();
    for d in digits.iter_mut().rev() {
        if *d > 0 {
            *d -= 1;
            break;
        }
        *d = 9;
    }
    let text: String = digits.iter().map(|d| char::from(b'0' + d)).collect();
    match text.trim_start_matches('0') {
        "" => "0".into(),
        t => t.into(),
    }
}

/// A byte (`0x89`) or a string's UTF-8 bytes (`"PNG"`) in `bytes[...]`.
fn segment_literal(l: usize, kind: &SegKind, e: &Expr) -> String {
    match (kind, &e.kind) {
        (SegKind::Raw(bytes), _) => {
            let codes: Vec<String> = bytes.0.iter().map(|b| b.to_string()).collect();
            format!("{{string,{l},[{}]}}", codes.join(","))
        }
        (SegKind::Text, ExprKind::Str(text)) => {
            let codes: Vec<String> = text.bytes().map(|b| b.to_string()).collect();
            format!("{{string,{l},[{}]}}", codes.join(","))
        }
        (_, ExprKind::Int(n)) => format!("{{integer,{l},{n}}}"),
        _ => unreachable!("the parser makes these literals"),
    }
}

/// `{done, A...}`.
fn done_tuple(l: usize, values: &[String]) -> String {
    let mut items = vec![format!("{{atom,{l},done}}")];
    items.extend(values.iter().cloned());
    format!("{{tuple,{l},[{}]}}", items.join(","))
}

/// What a loop's function gives, and which variables of the function around
/// it it reads, is known when its whole body is compiled. Until then its code
/// holds marks, with characters that Erlang terms do not have here:
/// `DONE line SEP value SEP ... END` (the loop ends), `AGAIN line SEP
/// arguments END` (its next round) and `MORE` (more parameters, at the end
/// of a clause's). A loop's code holds only its own: those of the loops in
/// it are replaced already.
const DONE: char = '\u{1}';
const AGAIN: char = '\u{2}';
const SEP: char = '\u{3}';
const END: char = '\u{4}';
const MORE: char = '\u{5}';

/// The end of the innermost loop (or `defer` region), see [`DONE`].
fn done_mark(l: usize, values: &[String]) -> String {
    let mut out = format!("{DONE}{l}");
    for v in values {
        out.push(SEP);
        out.push_str(v);
    }
    out.push(END);
    out
}

/// `code` with each `mark line SEP a SEP b END` replaced by `f(line, [a, b])`.
fn replace_marks(code: &str, mark: char, f: impl Fn(usize, Vec<&str>) -> String) -> String {
    let mut parts = code.split(mark);
    let mut out = parts.next().unwrap_or_default().to_string();
    for part in parts {
        let (inside, after) = part.split_once(END).expect("a mark ends");
        let mut items = inside.split(SEP);
        let l = items.next().and_then(|l| l.parse().ok()).expect("a mark's line");
        out.push_str(&f(l, items.collect()));
        out.push_str(after);
    }
    out
}

/// The variables in the Erlang terms `code`, each once, in order.
fn variables(code: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut seen = HashSet::new();
    let bytes = code.as_bytes();
    let mut i = 0;
    let mut is_var = false;
    while i < bytes.len() {
        match bytes[i] {
            q @ (b'"' | b'\'') => {
                let start = i + 1;
                i = start;
                while bytes[i] != q {
                    i += if bytes[i] == b'\\' { 2 } else { 1 };
                }
                if is_var && q == b'\'' && seen.insert(&code[start..i]) {
                    out.push(code[start..i].to_string());
                }
                is_var = false;
            }
            b'{' => is_var = code[i + 1..].starts_with("var,"),
            b'}' | b'[' => is_var = false,
            _ => {}
        }
        i += 1;
    }
    out
}

/// The name a `for (let i = 0; ...)` declares.
fn init_name(init: &[Stmt]) -> &str {
    match init.first() {
        Some(Stmt::Let { name, .. }) => name,
        _ => "",
    }
}

/// One `{done, A...}` pattern's worth of plain values: `A`, `{A, B}`, or
/// `ok` for none.
fn plain_values(l: usize, values: &[String]) -> String {
    match values {
        [] => void(l),
        [one] => one.clone(),
        _ => format!("{{tuple,{l},[{}]}}", values.join(",")),
    }
}

/// The variables declared outside a loop that its body (or a loop in it)
/// assigns, by their declaration (see `bind`).
fn carried_vars(body: &[Stmt], env: &Env) -> Vec<String> {
    let mut assigned = Vec::new();
    assigned_names(body, &mut assigned);
    let mut carried: Vec<String> = Vec::new();
    for n in assigned {
        if let Some(o) = env.get(&format!("#{n}")) {
            if !carried.contains(o) {
                carried.push(o.clone());
            }
        }
    }
    carried
}

/// The names assigned in `stmts` and the blocks in them (not in lambdas).
fn assigned_names(stmts: &[Stmt], out: &mut Vec<String>) {
    for s in stmts {
        if let Stmt::Assign { name, .. } = s {
            out.push(name.clone());
        }
        for b in s.blocks() {
            assigned_names(b, out);
        }
    }
}

/// Statements still to run after a nested block falls through without returning.
#[derive(Clone)]
struct Cont<'a> {
    stmts: &'a [Stmt],
    env: Env,
    /// Instead of `stmts`: a fun that holds them (and all after them), and
    /// the variables it takes (see `FnGen::branches`).
    after: Option<(String, Vec<String>)>,
}

/// `After = fun(Params...) -> Body end`.
fn after_fun(l: usize, name: &str, params: &[String], body: &[String]) -> String {
    format!("{{match,{l},{},{{'fun',{l},{{clauses,[{}]}}}}}}", var(l, name), clause(l, params, body))
}

/// How many times what follows `stmts` would run into it: the ends of its
/// branches that do not leave the block.
fn falls(stmts: &[Stmt]) -> usize {
    let mut ends = 1;
    for s in stmts {
        ends = match s {
            Stmt::Return { .. } | Stmt::Break { .. } | Stmt::Continue { .. } => 0,
            Stmt::If { then_body, else_body, .. } => falls(then_body) + else_body.as_ref().map_or(1, |b| falls(b)),
            Stmt::Expr { expr, .. } => match &expr.kind {
                ExprKind::Raise(_) => 0,
                ExprKind::Match(_, arms) => arm_falls(arms),
                _ => 1,
            },
            _ => 1,
        };
        if ends == 0 {
            return 0;
        }
    }
    ends
}

/// `falls` of a `match`.
fn arm_falls(arms: &[MatchArm]) -> usize {
    arms.iter()
        .map(|a| {
            let ends = match &a.body {
                ArmBody::Block(b) => falls(b),
                ArmBody::Expr(e) => usize::from(!matches!(e.kind, ExprKind::Raise(_))),
            };
            ends * a.pattern.alternatives().len()
        })
        .sum()
}

/// Whether `stmts` may leave the block around them: `return`, `?`, or a
/// `break` or `continue` of a loop around them.
fn leaves(stmts: &[Stmt], in_loop: bool) -> bool {
    stmts.iter().any(|s| match s {
        Stmt::Return { .. } => true,
        Stmt::Break { label, .. } | Stmt::Continue { label, .. } => !in_loop || label.is_some(),
        _ => {
            s.exprs().into_iter().any(|e| expr_leaves(e, in_loop))
                || match s {
                    Stmt::If { then_body, else_body, .. } | Stmt::IfLet { then_body, else_body, .. } => {
                        leaves(then_body, in_loop) || else_body.as_ref().is_some_and(|b| leaves(b, in_loop))
                    }
                    Stmt::LetPattern { else_body: Some(b), .. } => leaves(b, in_loop),
                    Stmt::While { body, .. } => leaves(body, true),
                    _ => false,
                }
        }
    })
}

/// `leaves` of an expression: its `?`, and the blocks of a `match` or `for`.
fn expr_leaves(e: &Expr, in_loop: bool) -> bool {
    let own = match &e.kind {
        ExprKind::Try(_) => true,
        ExprKind::Match(_, arms) => arms.iter().any(|a| matches!(&a.body, ArmBody::Block(b) if leaves(b, in_loop))),
        ExprKind::For(f) => matches!(&f.body, ForBody::Each(b) if leaves(b, true)),
        _ => false,
    };
    own || e.children().into_iter().any(|c| expr_leaves(c, in_loop))
}

#[derive(Default)]
struct FnGen {
    /// Shared by all functions of the module.
    checkers: Checkers,
    /// How many variables were created from each base name.
    names: HashMap<String, usize>,
    /// Generating a pure `$beam` body: calls go to the callees' `$beam` bodies.
    pure: bool,
    /// Pure functions that have no wrapper, called via their `$beam` body.
    pure_direct: HashSet<String>,
    /// No `$beam` bodies exist (no `beam_fallback`).
    native_only: bool,
    /// In a BEAM copy: the local pure functions it calls through their NIFs.
    via_nif: HashSet<String>,
    /// In a BEAM copy without `beam_fallback`: the module whose NIFs run the
    /// Rust functions it calls.
    rust_nif: Option<String>,
    /// ... while that module is loaded, and their Potion bodies otherwise.
    rust_or_body: bool,
    /// Compiling a guard: map reads use `map_get/2` and `int64` arithmetic is
    /// not checked (a guard cannot contain a `case`).
    in_guard: bool,
    /// The `for` statements whose body is being compiled, innermost last.
    loops: Vec<Loop>,
    /// How many `for` statements were compiled (for their exit tags).
    loop_count: u32,
    /// The `defer` regions (see `Loop::region`) whose end the code reaches:
    /// after the others, which return or raise on every path, nothing is
    /// copied in to go on with.
    region_ends: HashSet<u32>,
    regions: HashSet<u32>,
    /// How the body of each loop (or region) leaves it, by its id, other
    /// than by its end.
    leaves: std::cell::RefCell<HashMap<u32, Leaves>>,
    /// The name of the function on the BEAM, and the functions made of its
    /// loops. (No name: an expression outside a function; a loop in it, in
    /// a lambda, stays a fun.)
    name: String,
    loop_functions: std::collections::BTreeMap<u32, String>,
    /// How many loops there are so far, without the regions.
    named_loops: u32,
    /// The variables created so far, numbered in their order.
    created: HashMap<String, usize>,
    /// The next `for` statement is a part of one with several sources (see
    /// `split_for`).
    split: Option<Split>,
    /// The element variables of the outer parts of split `for`s around the
    /// code: an inner part does not carry them (each round of an outer
    /// part gives them fresh).
    split_owned: Vec<String>,
    /// The module's files, by `Span::file`: where an `assert` is.
    files: Vec<String>,
    /// The module has test code: `try` does not catch a failed `assert`.
    in_tests: bool,
}

/// How the body of a loop leaves it, other than by the loop's end.
#[derive(Default, Clone)]
struct Leaves {
    /// `return`, or a failed `?`.
    ret: bool,
    /// The tags of the outer loops it breaks or continues.
    exits: std::collections::BTreeSet<u32>,
}

/// A loop being compiled: a hidden function that calls itself for each
/// round (see `FnGen::loop_call`). Its parameters are the elements left (of
/// a `for`), the outer variables its body assigns (carried from round to
/// round) and the other outer variables it reads. It gives the carried
/// variables' values (one as it is, several in a tuple, `ok` for none).
/// When its body can leave more than the loop, it gives `{done, A...}`
/// (all elements done, or `break`), `{exit, Tag, A...}` (`break` or
/// `continue` of an outer loop: tag `2 * id` or `2 * id + 1`) or
/// `{ret, Value}` (`return`, `?`).
#[derive(Clone)]
struct Loop {
    id: u32,
    label: Option<String>,
    /// The loop's place among the function's loops, from 1, and for a `for`
    /// the code of its next round's elements.
    number: u32,
    next: Option<String>,
    /// The carried variables, by the name of their declaration (see `bind`).
    carried: Vec<String>,
    /// `for (let i = 0; ...; i++)`: the step's variable and value, and the
    /// environment at the start of a round (what the step sees).
    step: Option<(String, Expr, Env)>,
    /// A part of a `for` split at a stream: the id of its outermost part,
    /// which a `break` leaves.
    group: Option<u32>,
    /// Not a loop: the rest of a block after a `defer`, compiled as `try
    /// Rest after Cleanup end`. It gives `{done, A...}` at the block's end,
    /// `{ret, V}` and `{exit, Tag, A...}` as a loop's body does, so that
    /// the next round or the code after the block runs outside the `try`.
    region: bool,
}

/// Parts of a pattern compiled for a `case` clause (`match`, `let ... else`).
#[derive(Default)]
struct Clause {
    /// Guard tests, all of which must hold.
    guards: Vec<String>,
    /// Matches to run before the `case` (computed map keys).
    before: Vec<String>,
    /// Matches to run at the start of the clause body (`...rest` of a map).
    after: Vec<String>,
}

/// One of the loops, one inside the other, of a `for` with several sources.
#[derive(Clone, Default)]
struct Split {
    /// The id of the outermost (not known yet in that one itself).
    group: Option<u32>,
    /// How many are inside this one.
    inside: usize,
    /// Whether its source is evaluated as if before the first round (with
    /// the variables `start`), and how many inside it are such.
    now_early: bool,
    early: usize,
    start: Env,
}

/// Something taken out of a statement before it runs: a `value?`, or a value
/// computed before it (to keep the order of evaluation).
enum Lifted {
    Try(String, Expr),
    Plain(String, Expr),
}

/// The argument's name and the call, where these are the arms of a `match`
/// that takes one of the call's arguments first (`MatchArm::takes_argument`).
fn argument_taken(arms: &[MatchArm]) -> Option<(&str, &Expr)> {
    match arms {
        [MatchArm { body: ArmBody::Expr(call), .. }] => Some((arms[0].takes_argument()?, call)),
        _ => None,
    }
}

fn has_try(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::Try(_) => true,
        ExprKind::Match(value, arms) => has_try(value) || argument_taken(arms).is_some_and(|(_, call)| has_try(call)),
        ExprKind::Cond(value, _, _) => has_try(value),
        ExprKind::Binary(BinOp::And | BinOp::Or, a, _) => has_try(a),
        _ => e.children().into_iter().any(has_try),
    }
}

/// The Erlang operator of a comparison.
fn compare_op(op: BinOp) -> &'static str {
    match op {
        BinOp::Eq => "=:=",
        BinOp::Ne => "=/=",
        BinOp::Lt => "<",
        BinOp::Le => "=<",
        BinOp::Gt => ">",
        BinOp::Ge => ">=",
        _ => unreachable!("not a comparison"),
    }
}

fn has_call(e: &Expr) -> bool {
    matches!(e.kind, ExprKind::Call(..) | ExprKind::RemoteCall(..) | ExprKind::ExternCall(_) | ExprKind::Match(..) | ExprKind::ServerCall(..))
        || e.children().into_iter().any(has_call)
}

impl FnGen {
    /// A fresh Erlang variable for a Potion name: `x` -> `X`, then `X@1`, ...
    /// `erlang:error({'$potion_assert', File, Line, Column, Detail})`: an
    /// `assert` at `span` failed (the test runner shows it).
    fn assert_failed(&self, span: crate::error::Span, detail: &str) -> String {
        let l = span.line.max(1);
        let file = self.files.get(span.file as usize).or(self.files.first()).cloned().unwrap_or_default();
        let info = format!(
            "{{tuple,{l},[{{atom,{l},'$potion_assert'}},{},{{integer,{l},{}}},{{integer,{l},{}}},{detail}]}}",
            binary_lit(l, &file),
            span.line,
            span.col
        );
        remote(l, "erlang", "error", &[info])
    }

    fn fresh_var(&mut self, name: &str) -> String {
        let mut base: String = name.to_string();
        match base.chars().next() {
            Some(c) if c.is_ascii_lowercase() => base.replace_range(..1, &c.to_ascii_uppercase().to_string()),
            Some(c) if c.is_ascii_uppercase() => {}
            _ => base.insert(0, 'V'),
        }
        self.fresh(&base)
    }

    fn fresh(&mut self, base: &str) -> String {
        let n = self.names.entry(base.to_string()).or_insert(0);
        let name = if *n == 0 && base != "Tmp" { base.to_string() } else { format!("{base}@{}", *n + usize::from(base == "Tmp")) };
        *n += 1;
        let serial = self.created.len();
        self.created.insert(name.clone(), serial);
        name
    }

    /// A parameter of a `sql"..."`, the value of variable expression `x`,
    /// as the database takes it (see [`crate::sql::Conv`]).
    fn sql_param(&mut self, l: usize, conv: &crate::sql::Conv, x: String) -> String {
        use crate::sql::Conv;
        match conv {
            Conv::Same => x,
            Conv::AtomText => remote(l, "erlang", "atom_to_binary", &[x, format!("{{atom,{l},utf8}}")]),
            // case X of {ok, Y} -> Y; none -> none end: NULL is Potion's own
            // `none`, which a driver turns into its client's NULL.
            Conv::Option(inner) => {
                let y = var(l, &self.fresh_tmp());
                let some = self.sql_param(l, inner, y.clone());
                format!(
                    "{{'case',{l},{x},[{{clause,{l},[{{tuple,{l},[{{atom,{l},ok}},{y}]}}],[],[{some}]}},{{clause,{l},[{{atom,{l},none}}],[],[{{atom,{l},none}}]}}]}}"
                )
            }
            Conv::List(inner) if **inner == Conv::Same => x,
            // [<Y converted> || Y <- X]
            Conv::List(inner) => {
                let y = var(l, &self.fresh_tmp());
                let each = self.sql_param(l, inner, y.clone());
                format!("{{lc,{l},{each},[{{generate,{l},{y},{x}}}]}}")
            }
            // 'Potion.Email':to_sql(X), then converted.
            Conv::ToSql(module, then) => {
                let raw = remote(l, module, "to_sql", &[x]);
                self.sql_converted(l, then, raw)
            }
            // A `SqlValue` value: the `to_sql` of its struct's module.
            Conv::ToSqlAny(then) => {
                let raw = remote(l, IFACE_MODULE, "call", &[x, format!("{{atom,{l},to_sql}}"), list_of(l, &[])]);
                self.sql_converted(l, then, raw)
            }
        }
    }

    /// `code` (a struct's `to_sql`) converted by `then`, through a variable
    /// when `then` reads it more than once.
    fn sql_converted(&mut self, l: usize, then: &crate::sql::Conv, code: String) -> String {
        if *then == crate::sql::Conv::Same {
            return code;
        }
        let y = var(l, &self.fresh_tmp());
        let converted = self.sql_param(l, then, y.clone());
        format!("{{block,{l},[{{match,{l},{y},{code}}},{converted}]}}")
    }

    fn fresh_tmp(&mut self) -> String {
        self.fresh("Tmp")
    }

    /// The function, and the hidden functions of its loops.
    fn function(&mut self, f: &Function, name: &str) -> Vec<String> {
        let l = f.span.line;
        self.name = name.to_string();
        let mut env = Env::new();
        let params: Vec<String> = f
            .params
            .iter()
            .map(|p| {
                let v = self.fresh_var(&p.name);
                bind(&mut env, &p.name, &v);
                var(p.span.line, &v)
            })
            .collect();
        let body = self.seq(&f.body, env, &[], l);
        let mut forms = vec![function(l, name, params.len(), &[clause(l, &params, &body)])];
        forms.extend(std::mem::take(&mut self.loop_functions).into_values());
        forms
    }

    /// Compiles a statement list into an Erlang body (a sequence of expressions).
    /// `l` is the line used for an implicit `ok` at the end.
    fn seq<'a>(&mut self, stmts: &'a [Stmt], env: Env, conts: &[Cont<'a>], l: usize) -> Vec<String> {
        let Some((first, rest)) = stmts.split_first() else {
            // Fell off the end of a nested block: continue with the enclosing statements.
            // At the very end of the function body only a void function can get
            // here (the type checker guarantees it); it returns `ok`.
            let Some((last, outer)) = conts.split_last() else {
                // The end of a loop's body: the next element.
                if let Some(lp) = self.loops.last().cloned() {
                    if lp.region {
                        self.region_ends.insert(lp.id);
                        let values: Vec<String> = lp.carried.iter().map(|o| var(l, &env[&format!("@{o}")])).collect();
                        return vec![done_mark(l, &values)];
                    }
                    return vec![self.next_element(&lp, &env, l)];
                }
                return vec![void(l)];
            };
            if let Some((fun, carried)) = &last.after {
                let args: Vec<String> = carried.iter().map(|o| var(l, &env[&format!("@{o}")])).collect();
                return vec![format!("{{call,{l},{},[{}]}}", var(l, fun), args.join(","))];
            }
            return self.seq(last.stmts, merge(&last.env, &env), outer, l);
        };

        let line = first.span().line;
        if first.exprs().into_iter().any(has_try) {
            // `let user = find(id)?;` runs as
            // `case find(Id) of {ok, T} -> <the statement with T>, <rest>; E -> E end`.
            let mut stmt = first.clone();
            let mut lifted = Vec::new();
            for e in stmt.exprs_mut() {
                self.lift(e, &mut lifted);
            }
            let mut stmts = vec![stmt];
            stmts.extend(rest.iter().cloned());
            return self.lifted(&lifted, &stmts, env, conts, line);
        }
        if let Some(code) = self.match_stmt(first, rest, &env, conts, line) {
            return code;
        }
        match first {
            Stmt::IfLet { .. } => unreachable!("the type checker makes `if (const ...)` a `match`"),
            Stmt::Return { value: Some(value), .. } => {
                let mut code = flat(self.expr(value, &env));
                let value = code.pop().expect("a value");
                code.push(self.ret(line, value));
                code
            }
            Stmt::Return { value: None, .. } => vec![self.ret(line, void(line))],
            Stmt::Break { label, .. } | Stmt::Continue { label, .. } => {
                let brk = matches!(first, Stmt::Break { .. });
                let inner = self.loops.last().cloned().expect("the type checker allows these only in a loop");
                let mut target = match label {
                    Some(name) => self.loops.iter().rposition(|lp| !lp.region && lp.label.as_deref() == Some(name.as_str())).expect("checked"),
                    None => self.loops.iter().rposition(|lp| !lp.region).expect("checked"),
                };
                // `break` in a `for` split at a stream leaves all its parts.
                if let (true, Some(g)) = (brk, self.loops[target].group) {
                    target = self.loops.iter().position(|lp| lp.id == g).expect("the outermost part");
                }
                let values: Vec<String> = inner.carried.iter().map(|o| var(line, &env[&format!("@{o}")])).collect();
                if target == self.loops.len() - 1 {
                    if brk {
                        vec![done_mark(line, &values)]
                    } else {
                        vec![self.next_element(&inner, &env, line)]
                    }
                } else {
                    let tag = 2 * self.loops[target].id + u32::from(!brk);
                    self.leaves.borrow_mut().entry(inner.id).or_default().exits.insert(tag);
                    let mut items = vec![format!("{{atom,{line},exit}}"), format!("{{integer,{line},{tag}}}")];
                    items.extend(values);
                    vec![format!("{{tuple,{line},[{}]}}", items.join(","))]
                }
            }
            Stmt::Assign { name, value, .. } => {
                let mut body = flat(self.expr(value, &env));
                let val = body.pop().expect("a value");
                let v = self.fresh_var(name);
                let mut env2 = env;
                assign(&mut env2, name, &v);
                body.push(format!("{{match,{line},{},{val}}}", var(line, &v)));
                body.extend(self.seq(rest, env2, conts, line));
                body
            }
            Stmt::Defer { body, .. } => {
                // try <the rest of the block> after <body> end, and then what
                // the rest gave: go on after the block, return, or leave a loop.
                let cleanup = self.cleanup(body, &env, line);
                let carried = carried_vars(rest, &env);
                self.loop_count += 1;
                let id = self.loop_count;
                let region = Loop { id, label: None, number: 0, next: None, carried: carried.clone(), step: None, group: None, region: true };
                self.regions.insert(id);
                self.loops.push(region);
                let code = self.seq(rest, env.clone(), &[], line);
                self.loops.pop();
                let keep = vec![true; carried.len()];
                let code = self.finish_marks(id, &code.join(","), &keep);
                let protected = format!("{{'try',{line},[{code}],[],[],[{cleanup}]}}");
                self.after_loop(line, id, protected, &carried, &keep, &[], env, conts)
            }
            Stmt::While { label, pattern, cond, body, init, step, .. } => {
                self.while_stmt(line, label, pattern.as_ref(), cond, body, (init, step), rest, env, conts)
            }
            Stmt::Expr { expr: Expr { kind: ExprKind::For(f), .. }, .. } if matches!(f.body, ForBody::Each(_)) => {
                self.for_stmt(line, f, rest, env, conts)
            }
            Stmt::Let { name, value, .. } => {
                let mut body = flat(self.expr(value, &env));
                let val = body.pop().expect("a value");
                let v = self.fresh_var(name);
                let mut env2 = env;
                bind(&mut env2, name, &v);
                body.push(format!("{{match,{line},{},{val}}}", var(line, &v)));
                body.extend(self.seq(rest, env2, conts, line));
                body
            }
            Stmt::LetPattern { pattern, value, else_body: Some(else_body), .. } => {
                // case Value of Pattern when Guards -> <rest>; _ -> <else> end
                let val = self.expr(value, &env);
                let mut env2 = env.clone();
                let mut c = Clause::default();
                let p = self.mpattern(line, pattern, &env, &mut env2, &mut c);
                bind_names(&mut env2, pattern);
                let mut body = c.after;
                body.extend(self.seq(rest, env2, conts, line));
                let else_code = self.seq(else_body, env.clone(), conts, line);
                let mut out = c.before;
                out.push(format!(
                    "{{'case',{line},{val},[{{clause,{line},[{p}],{g},[{b}]}},{{clause,{line},[{{var,{line},'_'}}],[],[{e}]}}]}}",
                    g = guards(&c.guards),
                    b = body.join(","),
                    e = else_code.join(","),
                ));
                out
            }
            Stmt::Assert { pattern: Some(pattern), value, span, .. } => {
                // case Value of Pattern when Guards -> <rest>; V -> error({'$potion_assert', ..., {no_match, V}}) end
                let val = self.expr(value, &env);
                let mut env2 = env.clone();
                let mut c = Clause::default();
                let p = self.mpattern(line, pattern, &env, &mut env2, &mut c);
                bind_names(&mut env2, pattern);
                let mut body = c.after;
                body.extend(self.seq(rest, env2, conts, line));
                let v = var(line, &self.fresh_var("assert@value"));
                let fail = self.assert_failed(*span, &format!("{{tuple,{line},[{{atom,{line},no_match}},{v}]}}"));
                let mut out = c.before;
                out.push(format!(
                    "{{'case',{line},{val},[{{clause,{line},[{p}],{g},[{b}]}},{{clause,{line},[{v}],[],[{fail}]}}]}}",
                    g = guards(&c.guards),
                    b = body.join(","),
                ));
                out
            }
            Stmt::Assert { pattern: None, value, sides, span, .. } => {
                // A comparison: `L = A, R = B, case L == R of true -> ok; false -> error(...) end`,
                // so the failure shows both sides, each computed once.
                let mut out = Vec::new();
                let (test, detail) = match &value.kind {
                    // Of structs: `value` calls their function on the two sides.
                    _ if sides.is_some() => {
                        let (op, a, b) = &**sides.as_ref().unwrap();
                        let mut inner = env.clone();
                        let mut held = Vec::new();
                        for (name, side) in [(crate::ast::ASSERT_LEFT, a), (crate::ast::ASSERT_RIGHT, b)] {
                            let v = self.fresh_var(name);
                            out.push(format!("{{match,{line},{},{}}}", var(line, &v), self.expr(side, &env)));
                            shadow(&mut inner, name, &v);
                            held.push(var(line, &v));
                        }
                        let detail = format!("{{tuple,{line},[{{atom,{line},compare}},{},{},{}]}}", binary_lit(line, &op.to_string()), held[0], held[1]);
                        (self.expr(value, &inner), detail)
                    }
                    ExprKind::Binary(op @ (BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge), a_expr, b_expr) => {
                        let (a, b) = (self.expr(a_expr, &env), self.expr(b_expr, &env));
                        let (l, r) = (var(line, &self.fresh_var("assert@left")), var(line, &self.fresh_var("assert@right")));
                        out.push(format!("{{match,{line},{l},{a}}}"));
                        out.push(format!("{{match,{line},{r},{b}}}"));
                        let detail = format!("{{tuple,{line},[{{atom,{line},compare}},{},{l},{r}]}}", binary_lit(line, &op.to_string()));
                        (op2(line, compared(*op, a_expr, b_expr), l, r), detail)
                    }
                    _ => (self.expr(value, &env), format!("{{atom,{line},false}}")),
                };
                let fail = self.assert_failed(*span, &detail);
                out.push(format!(
                    "{{'case',{line},{test},[{{clause,{line},[{{atom,{line},true}}],[],[{{atom,{line},ok}}]}},{{clause,{line},[{{atom,{line},false}}],[],[{fail}]}}]}}"
                ));
                out.extend(self.seq(rest, env, conts, line));
                out
            }
            Stmt::LetPattern { pattern, value, .. } => {
                // `{A, Tmp@1} = Value, B = maps:get(tea, Tmp@1)`: a map pattern
                // reads its keys with maps:get/2 (so a missing key raises
                // {badkey, Key}, as reading `m.tea` does).
                let val = self.expr(value, &env);
                let mut env2 = env.clone();
                let mut post = Vec::new();
                let p = self.pattern(line, pattern, &env, &mut env2, &mut post);
                bind_names(&mut env2, pattern);
                let mut body = vec![format!("{{match,{line},{p},{val}}}")];
                body.extend(post);
                body.extend(self.seq(rest, env2, conts, line));
                body
            }
            // `raise "text";` ends the function: nothing after it runs, so
            // nothing after it is copied in.
            Stmt::Expr { expr: e @ Expr { kind: ExprKind::Raise(_), .. }, .. } => vec![self.expr(e, &env)],
            Stmt::Expr { expr, .. } => {
                let mut body = flat(self.expr(expr, &env));
                // A void Potion function returns `ok`, so a call of one at the
                // very end of a void function is its value: a real tail call
                // (a loop like `counter(n + 1);` runs in constant stack).
                // So does the body of an inline one, and any `void` call of
                // an Erlang function (as an expression it ends in `ok`).
                let ends = rest.is_empty() && conts.iter().all(|k| k.stmts.is_empty() && k.after.is_none());
                let at_end = self.loops.is_empty() && (ends || matches!(rest, [Stmt::Return { value: None, .. }, ..]));
                let potion_call = match &expr.kind {
                    ExprKind::Call(name, _) => !self.pure_direct.contains(name),
                    ExprKind::RemoteCall(..) => true,
                    ExprKind::Apply(f, _) => matches!(f.kind, ExprKind::Lambda(_)),
                    ExprKind::ExternCall(c) => c.rust.is_none(),
                    _ => false,
                };
                let ok = match &expr.ty {
                    Some(Type::AtomLit(a)) => a == "ok",
                    ty => *ty == Some(Type::Void),
                };
                if at_end && potion_call && ok {
                    return body;
                }
                // Nothing uses its value.
                while body.last().is_some_and(|c| is_simple(c)) {
                    body.pop();
                }
                body.extend(self.seq(rest, env, conts, line));
                body
            }
            Stmt::If { cond, then_body, else_body, .. } => {
                let c = self.expr(cond, &env);
                let otherwise = else_body.as_deref().unwrap_or_default();
                let ends = falls(then_body) + falls(otherwise);
                let bodies = [then_body.as_slice(), otherwise];
                let leaving = bodies.iter().any(|b| leaves(b, false));
                self.branches(line, &bodies, ends, leaving, rest, &env, conts, &mut |g, inner| {
                    let then_code = g.seq(then_body, env.clone(), inner, line);
                    let else_code = g.seq(otherwise, env.clone(), inner, line);
                    if_bool(line, c.clone(), &then_code, &else_code)
                })
            }
        }
    }

    /// An `if` or `match` statement and the statements after it, which are
    /// compiled once, whatever the number of branches. `code` gives the
    /// `case`; the `Cont`s it gets are what follows each of its `bodies`,
    /// of which `ends` ends go on. Three forms:
    ///
    /// ```erlang
    /// {A2, B2} = case C of true -> ..., {A1, B}; false -> {A, B} end, <rest>
    /// case C of true -> ..., <rest>; false -> <return, raise ...> end
    /// After = fun(A) -> <rest> end, case C of true -> ... end    % each end: After(A1)
    /// ```
    ///
    /// The first, of the variables the branches assign, is the usual one. The
    /// second is for a single end that goes on (or nothing to go on with), and
    /// the last for several where others leave the function or a loop: their
    /// value is then the value of the `case`. (The BEAM calls `After` as the
    /// local function it is, so nothing is allocated for it, and a tail call
    /// stays one.)
    #[allow(clippy::too_many_arguments)]
    fn branches<'a>(
        &mut self,
        l: usize,
        bodies: &[&[Stmt]],
        ends: usize,
        leaving: bool,
        rest: &'a [Stmt],
        env: &Env,
        conts: &[Cont<'a>],
        code: &mut dyn FnMut(&mut Self, &[Cont<'a>]) -> String,
    ) -> Vec<String> {
        // (A call of an outer `After` is as short as one of its own.)
        let nothing = rest.is_empty() && conts.iter().rev().take_while(|k| k.after.is_none()).all(|k| k.stmts.is_empty());
        if ends <= 1 || nothing {
            let mut inner = conts.to_vec();
            inner.push(Cont { stmts: rest, env: env.clone(), after: None });
            return vec![code(self, &inner)];
        }
        let mut carried: Vec<String> = Vec::new();
        for b in bodies {
            for o in carried_vars(b, env) {
                if !carried.contains(&o) {
                    carried.push(o);
                }
            }
        }
        // In the order of their declarations: a tuple that keeps the order of
        // the variables around it often costs nothing on the BEAM.
        carried.sort_by_key(|o| self.created.get(o).copied());
        if !leaving {
            self.loop_count += 1;
            let id = self.loop_count;
            self.regions.insert(id);
            self.loops.push(Loop { id, label: None, number: 0, next: None, carried: carried.clone(), step: None, group: None, region: true });
            let code = code(self, &[]);
            self.loops.pop();
            let keep = vec![true; carried.len()];
            let code = self.finish_marks(id, &code, &keep);
            return self.after_loop(l, id, code, &carried, &keep, rest, env.clone(), conts);
        }
        let after = self.fresh("After");
        let case = code(self, &[Cont { stmts: &[], env: env.clone(), after: Some((after.clone(), carried.clone())) }]);
        let (params, after_env) = self.fresh_carried(l, &carried, env);
        let body = self.seq(rest, after_env, conts, l);
        vec![after_fun(l, &after, &params, &body), case]
    }

    /// A `for`: an Erlang list comprehension (`[V || ...]`), a map one
    /// (`#{K => V || ...}`), or, as a statement, a list comprehension whose
    /// result is dropped. Elements that do not match a pattern are skipped.
    fn for_code(&mut self, l: usize, f: &For, env: &Env) -> String {
        let (mut quals, env) = self.generators(l, f, env);
        if let Some(g) = &f.filter {
            // In a block, so that it is no guard: an error in it is raised.
            quals.push(format!("{{block,{l},[{}]}}", self.expr(g, &env)));
        }
        let quals = quals.join(",");
        match &f.body {
            ForBody::List(e) => format!("{{lc,{l},{},[{quals}]}}", self.expr(e, &env)),
            ForBody::Map(k, v) => format!("{{mc,{l},{{map_field_assoc,{l},{},{}}},[{quals}]}}", self.expr(k, &env), self.expr(v, &env)),
            ForBody::Each(body) => {
                let mut code = self.seq(body, env, &[], l);
                code.push(format!("{{atom,{l},ok}}"));
                format!("{{block,{l},[{{lc,{l},{{block,{l},[{}]}},[{quals}]}},{{atom,{l},ok}}]}}", code.join(","))
            }
        }
    }

    /// The generators of a `for`'s sources, and `env` with their names.
    fn generators(&mut self, l: usize, f: &For, env: &Env) -> (Vec<String>, Env) {
        let mut env = env.clone();
        let mut quals: Vec<String> = Vec::new();
        let filter = |code: &str| format!("{{block,{l},[{code},{{atom,{l},true}}]}}");
        for src in &f.sources {
            let from = match &src.to {
                // `lists:seq(Lo, max(Hi, Lo - 1))`: empty when `Hi < Lo`.
                Some(to) => {
                    let (lo, hi) = (var(l, &self.fresh_tmp()), var(l, &self.fresh_tmp()));
                    let (lc, hc) = (self.expr(&src.from, &env), self.expr(to, &env));
                    quals.push(format!("{{generate,{l},{lo},{}}}", list_of(l, &[lc])));
                    quals.push(format!("{{generate,{l},{hi},{}}}", list_of(l, &[hc])));
                    let below = op2(l, "-", lo.clone(), format!("{{integer,{l},1}}"));
                    remote(l, "lists", "seq", &[lo, remote(l, "erlang", "max", &[hi, below])])
                }
                // A stream: all its elements, in a list.
                None if is_stream(&src.from) => {
                    let code = self.expr(&src.from, &env);
                    self.stream_list(l, code)
                }
                None => self.expr(&src.from, &env),
            };
            let mut c = Clause::default();
            let mut bound = env.clone();
            let p = self.mpattern(l, &src.pattern, &env, &mut bound, &mut c);
            quals.extend(c.before.iter().map(|b| filter(b)));
            quals.push(format!("{{generate,{l},{p},{from}}}"));
            quals.extend(c.guards);
            quals.extend(c.after.iter().map(|b| filter(b)));
            env = bound;
        }
        (quals, env)
    }

    /// `fun(P1, ...) -> <body> end`; the body may use the names around it.
    /// The arguments `args` of code that is written in place of a call, for its
    /// parameters (each with the name for its Erlang variable): what runs
    /// before that code, and its environment. An argument goes where the
    /// parameter is used if that changes nothing: a variable or a literal
    /// everywhere, another one if it is used once and
    /// - computing it later cannot be seen, or
    /// - it would run at the same moment anyway: before anything the code does
    ///   itself, and in the order of the arguments.
    ///
    /// The others are bound to a new variable, in order.
    fn in_place(&mut self, l: usize, params: &[(&str, &str)], args: &[Expr], uses: &Uses, env: &Env) -> (Vec<String>, Env) {
        let simple_env = |name: &String| env.get(name).is_none_or(|v| !v.starts_with('{') || is_simple(v));
        // Arguments that run something, in order.
        let mut ordered = Vec::new();
        let mut movable = vec![false; args.len()];
        for (i, a) in args.iter().enumerate() {
            movable[i] = (unseen(a) || matches!(a.kind, ExprKind::Lambda(_))) && free_names(a).iter().all(simple_env);
            let known = match &a.kind {
                ExprKind::Var(n) | ExprKind::AsConst(n) => simple_env(n),
                ExprKind::Placeholder => simple_env(&"_".to_string()),
                _ => is_literal(a),
            };
            if !movable[i] && !known {
                ordered.push(i);
            }
        }
        // The last ones of them that the code uses first, in the same order.
        let late = (0..ordered.len())
            .find(|&from| {
                let mut want = ordered[from..].iter().map(|&i| params[i].0).peekable();
                ordered[from..].iter().all(|&i| uses.once(params[i].0))
                    && uses.events.iter().all(|e| match e {
                        _ if want.peek().is_none() => true,
                        Event::Use(n) if want.peek() == Some(&n.as_str()) => want.next().is_some(),
                        Event::Use(n) => !ordered[from..].iter().any(|&i| params[i].0 == n),
                        Event::Elsewhere(_) => true,
                        Event::Runs => false,
                    })
                    && want.peek().is_none()
            })
            .unwrap_or(ordered.len());
        let late: Vec<usize> = ordered[late..].to_vec();
        let mut env2 = env.clone();
        let mut before = Vec::new();
        for (i, (a, (name, base))) in args.iter().zip(params).enumerate() {
            let used = uses.any(name);
            let assigned = uses.assigned.contains(*name);
            if !used && !assigned && movable[i] {
                continue;
            }
            let code = self.expr(a, env);
            let here = !assigned && (is_simple(&code) || late.contains(&i) || (movable[i] && uses.once(name)));
            if here {
                shadow(&mut env2, name, &code);
                continue;
            }
            before.extend(flat(code));
            if !used && !assigned {
                continue;
            }
            let code = before.pop().expect("a value");
            let v = self.fresh_var(base);
            before.push(format!("{{match,{l},{},{code}}}", var(l, &v)));
            if assigned {
                bind(&mut env2, name, &v);
            } else {
                shadow(&mut env2, name, &v);
            }
        }
        (before, env2)
    }

    fn lambda_code(&mut self, l: usize, lam: &Lambda, env: &Env) -> String {
        let mut env2 = env.clone();
        let params: Vec<String> = lam
            .params
            .iter()
            .map(|(name, _, _)| {
                let v = self.fresh_var(name);
                shadow(&mut env2, &name, &v);
                var(l, &v)
            })
            .collect();
        let body = self.seq(&lam.body, env2, &[], l);
        format!("{{'fun',{l},{{clauses,[{{clause,{l},[{}],[],[{}]}}]}}}}", params.join(","), body.join(","))
    }

    /// case {V, N} of {X, M} when byte_size(X) =:= M -> X; {X, M} -> erlang:error(<<"bytes(x, M): x has ... bytes">>) end
    fn size_check(&mut self, l: usize, value: String, n: String) -> String {
        let x = var(l, &self.fresh_tmp());
        let m = var(l, &self.fresh_tmp());
        let pair = format!("{{tuple,{l},[{x},{m}]}}");
        let size = remote(l, "erlang", "byte_size", &[x.clone()]);
        let guard = format!("[[{}]]", op2(l, "=:=", size.clone(), m.clone()));
        let text = remote(
            l,
            "erlang",
            "iolist_to_binary",
            &[list_of(
                l,
                &[
                    binary_lit(l, "bytes(x, "),
                    remote(l, "erlang", "integer_to_binary", &[m.clone()]),
                    binary_lit(l, "): x has "),
                    remote(l, "erlang", "integer_to_binary", &[size]),
                    binary_lit(l, " bytes"),
                ],
            )],
        );
        format!(
            "{{'case',{l},{{tuple,{l},[{value},{n}]}},[{{clause,{l},[{pair}],{guard},[{x}]}},{}]}}",
            clause(l, &[pair.clone()], &[remote(l, "erlang", "error", &[text])])
        )
    }

    /// case V of X when X >= Lo, X =< Hi -> X; X -> erlang:error(<<"... does not fit in u8">>) end
    fn fit_check(&mut self, l: usize, code: String, signed: bool, bits: u32) -> String {
        // The bounds as decimal text: segments may be wider than an i128.
        let lit = |text: String| match text.strip_prefix('-') {
            Some(digits) => op1(l, "-", format!("{{integer,{l},{digits}}}")),
            None => format!("{{integer,{l},{text}}}"),
        };
        let (lo, hi) = if signed {
            let half = pow2(bits - 1);
            (format!("-{half}"), minus_one(&half))
        } else {
            ("0".to_string(), minus_one(&pow2(bits)))
        };
        let x = var(l, &self.fresh_tmp());
        let guard = format!("[[{},{}]]", op2(l, ">=", x.clone(), lit(lo)), op2(l, "=<", x.clone(), lit(hi)));
        let name = format!("{}{bits}", if signed { "i" } else { "u" });
        let text = remote(
            l,
            "erlang",
            "iolist_to_binary",
            &[list_of(l, &[remote(l, "erlang", "integer_to_binary", &[x.clone()]), binary_lit(l, &format!(" does not fit in {name}"))])],
        );
        format!(
            "{{'case',{l},{code},[{{clause,{l},[{x}],{guard},[{x}]}},{}]}}",
            clause(l, &[x.clone()], &[remote(l, "erlang", "error", &[text])])
        )
    }

    /// What a `return` (or a failed `?`) gives: the value, or in a loop's
    /// body `{ret, Value}` for the code after the loop to return.
    fn ret(&self, l: usize, code: String) -> String {
        match self.loops.last() {
            None => code,
            Some(lp) => {
                self.leaves.borrow_mut().entry(lp.id).or_default().ret = true;
                format!("{{tuple,{l},[{{atom,{l},ret}},{code}]}}")
            }
        }
    }

    /// The next round of `lp` (the next element of a `for`), after the step
    /// of a `for (...; ...; step)`.
    fn next_element(&mut self, lp: &Loop, env: &Env, l: usize) -> String {
        let mut env = env.clone();
        let mut code = Vec::new();
        if let Some((name, value, base)) = &lp.step {
            // The step sees the round's start, with what the round assigned.
            env = merge(base, &env);
            let val = self.expr(value, &env);
            let v = self.fresh_var(name);
            code.push(format!("{{match,{l},{},{val}}}", var(l, &v)));
            assign(&mut env, name, &v);
        }
        let mut args: Vec<String> = lp.next.iter().cloned().collect();
        args.extend(lp.carried.iter().map(|o| var(l, &env[&format!("@{o}")])));
        let call = format!("{AGAIN}{l}{SEP}{}{END}", args.join(","));
        if code.is_empty() {
            return call;
        }
        code.push(call);
        format!("{{block,{l},[{}]}}", code.join(","))
    }

    /// A `for` statement, over a list:
    ///
    /// ```erlang
    /// A2 = 'f$loop1'(Xs, A, B...), <the statements after the loop>
    ///
    /// 'f$loop1'([X | Rest], A, B...) -> <body: 'f$loop1'(Rest, A3, B...) at its end>;
    /// 'f$loop1'([_ | Rest], A, B...) -> 'f$loop1'(Rest, A, B...);
    /// 'f$loop1'([], A, B...) -> A.
    /// ```
    ///
    /// `A` are the outer variables the body assigns, `B` those it only reads.
    /// The second clause is for the elements that do not match the pattern or
    /// the filter, if there can be any; a filter that is no guard (it calls
    /// something, or can raise) is a `case` in the body. The heads for a
    /// range `lo..hi`, called with `Lo`, and for a stream, called with `S()`:
    ///
    /// ```erlang
    /// 'f$loop1'(I, A, Hi) when I > Hi -> A;
    /// 'f$loop1'(I, A, Hi) -> <body: 'f$loop1'(I + 1, A3, Hi)>.
    ///
    /// 'f$loop1'({X, Rest}, A) -> <body: 'f$loop1'(Rest(), A3)>;
    /// 'f$loop1'(done, A) -> A.
    /// ```
    ///
    /// What a stream opened (`Stream.resource`) is closed when its loop ends,
    /// however it does: the call of the loop is
    /// `try 'f$loop1'(S(), A) after 'Potion.stream@':close(Mark) end`, after
    /// `Mark = 'Potion.stream@':mark()`.
    ///
    /// When the body has a `return`, or a `break` of an outer loop:
    ///
    /// ```erlang
    /// case 'f$loop1'(...) of
    ///     {done, A2...} -> <the statements after the loop>;
    ///     {exit, Tag, A2...} -> <break or continue an outer loop>;
    ///     {ret, V} -> V    % or {ret, V} again inside another loop
    /// end
    /// ```
    ///
    /// Several sources are loops inside each other (`split_for`), or, where
    /// all must be evaluated first, a loop over a list of `{X, Y}`.
    fn for_stmt<'a>(&mut self, l: usize, f: &'a For, rest: &'a [Stmt], env: Env, conts: &[Cont<'a>]) -> Vec<String> {
        let ForBody::Each(body) = &f.body else { unreachable!() };
        let part = self.split.take();
        if part.is_none() && f.sources.len() > 1 && !(together(f) && f.sources.iter().all(|s| !is_stream(&s.from))) {
            return self.split_for(l, f, rest, env, conts);
        }
        let mut carried = carried_vars(body, &env);
        if part.as_ref().is_some_and(|p| p.group.is_some()) {
            carried.retain(|o| !self.split_owned.contains(o));
        }
        // The variables the source and the pattern see.
        let source_env = match &part {
            Some(p) if p.now_early => merge(&env, &p.start),
            _ => env.clone(),
        };
        let mut out: Vec<String> = Vec::new();
        let several = f.sources.len() > 1;
        let source = &f.sources[0];
        let stream = !several && is_stream(&source.from);
        let cons = |head: &str, tail: &str| format!("{{cons,{l},{head},{tail}}}");
        let any = format!("{{var,{l},'_'}}");

        // What the first round is called with, and the end of a range.
        let mut high = None;
        let first = if several {
            self.all_elements(l, f, &source_env)
        } else if let Some(to) = &source.to {
            // Both ends once, before the first round.
            let mut end = |g: &mut Self, e: &Expr| {
                let code = g.expr(e, &source_env);
                if matches!(e.kind, ExprKind::Int(_) | ExprKind::Var(_)) {
                    return code;
                }
                let v = var(l, &g.fresh_tmp());
                out.push(format!("{{match,{l},{v},{code}}}"));
                v
            };
            let lo = end(self, &source.from);
            high = Some(end(self, to));
            lo
        } else {
            let from = self.expr(&source.from, &source_env);
            if stream {
                // The loop runs in a `try`: the stream before it.
                let v = var(l, &self.fresh_tmp());
                out.push(format!("{{match,{l},{v},{from}}}"));
                format!("{{call,{l},{v},[]}}")
            } else {
                from
            }
        };

        // The function's clauses. All have the same names for the variables.
        let created = self.created.len();
        let (carried_params, round_env) = self.fresh_carried(l, &carried, &env);
        let mut body_env = round_env.clone();
        let mut c = Clause::default();
        let mut names: Vec<&str> = Vec::new();
        for (n, _) in f.sources.iter().flat_map(|s| s.pattern.names()) {
            names.retain(|m| *m != n);
            names.push(n);
        }
        let mut pattern = if several {
            let vars: Vec<String> = names
                .iter()
                .map(|n| {
                    let v = self.fresh_var(n);
                    bind(&mut body_env, n, &v);
                    var(l, &v)
                })
                .collect();
            format!("{{tuple,{l},[{}]}}", vars.join(","))
        } else {
            self.mpattern(l, &source.pattern, &source_env, &mut body_env, &mut c)
        };
        let mut all_match = several || matches!(source.pattern, Pattern::Name(..) | Pattern::Skip);
        // A pattern with a value computed for it (a map's key, a segment's
        // size) cannot be in the function's head.
        let outer = |g: &Self, code: &str| variables(code).iter().any(|v| g.created.get(v).is_some_and(|k| *k < created));
        let in_body = !c.before.is_empty() || outer(self, &pattern);
        let element = if in_body || (source.to.is_some() && !several && !matches!(source.pattern, Pattern::Name(..))) {
            let v = var(l, &self.fresh_tmp());
            if !in_body {
                pattern = if matches!(source.pattern, Pattern::Skip) { v.clone() } else { format!("{{match,{l},{pattern},{v}}}") };
            }
            v
        } else {
            pattern.clone()
        };
        let tail = if high.is_some() { String::new() } else { var(l, &self.fresh("Rest")) };
        let next = if high.is_some() {
            op2(l, "+", element.clone(), format!("{{integer,{l},1}}"))
        } else if stream {
            format!("{{call,{l},{tail},[]}}")
        } else {
            tail.clone()
        };
        let head = |element: &str| match (&high, stream) {
            (Some(_), _) => element.to_string(),
            (_, true) => format!("{{tuple,{l},[{element},{tail}]}}"),
            _ => cons(element, &tail),
        };
        let mut lp = self.new_loop(f.label.clone(), Some(next), carried.clone());
        let inside = part.as_ref().filter(|p| p.inside > 0).map(|p| Split {
            group: Some(p.group.unwrap_or(lp.id)),
            inside: p.inside - 1,
            now_early: p.early > 0,
            early: p.early.saturating_sub(1),
            start: p.start.clone(),
        });
        lp.group = part.as_ref().and_then(|p| p.group);
        let me = lp.clone();
        self.loops.push(lp);
        let before = self.split_owned.len();
        if inside.is_some() {
            self.split_owned.extend(names.iter().map(|n| body_env[*n].clone()));
        }
        self.split = inside;
        let mut code = self.seq(body, body_env.clone(), &[], l);
        self.split_owned.truncate(before);
        self.split = None;
        if let Some(filter) = &f.filter {
            let guard = (unseen(filter) && c.after.is_empty()).then(|| {
                let before = std::mem::replace(&mut self.in_guard, true);
                let code = self.expr(filter, &body_env);
                self.in_guard = before;
                code
            });
            match guard {
                Some(guard) if !guard.contains("{call,") && !guard.contains("{block,") && !guard.contains("{'") => {
                    c.guards.push(guard);
                    all_match = false;
                }
                _ => {
                    let test = format!("{{block,{l},[{}]}}", self.expr(filter, &body_env));
                    let skip = self.next_element(&me, &body_env, l);
                    code = vec![if_bool(l, test, &code, &[skip])];
                }
            }
        }
        self.loops.pop();
        code.splice(0..0, c.after);

        let params = |first: String| {
            let all: Vec<String> = std::iter::once(first).chain(carried_params.iter().cloned()).collect();
            format!("{}{MORE}", all.join(","))
        };
        let skip = self.next_element(&me, &round_env, l);
        let mut clauses = Vec::new();
        let ended = |first: &str, guard: &str| format!("{{clause,{l},[{}],{guard},[{}]}}", params(first.to_string()), done_mark(l, &carried_params));
        if let Some(high) = &high {
            let i = var(l, &self.fresh_tmp());
            clauses.push(ended(&i, &guards(&[op2(l, ">", i.clone(), high.clone())])));
        }
        if in_body {
            // case <element> of <pattern> when <guards> -> <body>; _ -> <next round> end
            let mut inner = c.before;
            inner.push(format!(
                "{{'case',{l},{element},[{{clause,{l},[{pattern}],{},[{}]}},{}]}}",
                guards(&c.guards),
                code.join(","),
                clause(l, &[any.clone()], &[skip])
            ));
            clauses.push(format!("{{clause,{l},[{}],[],[{}]}}", params(head(&element)), inner.join(",")));
        } else {
            clauses.push(format!("{{clause,{l},[{}],{},[{}]}}", params(head(&pattern)), guards(&c.guards), code.join(",")));
            if !all_match {
                let ignored = if high.is_some() { &element } else { &any };
                clauses.push(format!("{{clause,{l},[{}],[],[{skip}]}}", params(head(ignored))));
            }
        }
        if high.is_none() {
            clauses.push(ended(&if stream { format!("{{atom,{l},done}}") } else { format!("{{nil,{l}}}") }, "[]"));
        }
        let mut args = vec![first];
        args.extend(carried.iter().map(|o| var(l, &env[&format!("@{o}")])));
        let keep = vec![true; carried.len()];
        let mut call = self.loop_call(l, &me, &clauses.join(","), &args, &keep, created);
        if stream {
            let mark = var(l, &self.fresh_tmp());
            out.push(format!("{{match,{l},{mark},{}}}", remote(l, STREAM_MODULE, "mark", &[])));
            call = closing(l, &call, mark);
        }
        out.extend(self.after_loop(l, me.id, call, &carried, &keep, rest, env, conts));
        out
    }

    /// The elements of a `for` with several sources, `[{X, Y...} || <generators>]`:
    /// the names of all the patterns, in the order `for_stmt` takes them.
    fn all_elements(&mut self, l: usize, f: &For, env: &Env) -> String {
        let mut names: Vec<&str> = Vec::new();
        for (n, _) in f.sources.iter().flat_map(|s| s.pattern.names()) {
            names.retain(|m| *m != n);
            names.push(n);
        }
        let (quals, env) = self.generators(l, f, env);
        let vars: Vec<String> = names.iter().map(|n| var(l, &env[*n])).collect();
        format!("{{lc,{l},{{tuple,{l},[{}]}},[{}]}}", vars.join(","), quals.join(","))
    }

    /// The marks of a compiled loop's (or region's) end replaced (see
    /// [`DONE`]): `keep` says which carried variables are seen after it.
    fn finish_marks(&self, id: u32, code: &str, keep: &[bool]) -> String {
        let plain = self.is_plain(id);
        replace_marks(code, DONE, |l, values| {
            if plain {
                let kept: Vec<String> = values.iter().zip(keep).filter(|(_, k)| **k).map(|(v, _)| v.to_string()).collect();
                plain_values(l, &kept)
            } else {
                done_tuple(l, &values.iter().map(|v| v.to_string()).collect::<Vec<_>>())
            }
        })
    }

    /// Whether a loop (or region) only ever gives its variables' values.
    fn is_plain(&self, id: u32) -> bool {
        self.leaves.borrow().get(&id).is_none_or(|k| !k.ret && k.exits.is_empty())
    }

    /// Makes the loop's hidden function of its clauses' code, and gives the
    /// call of it. A function, not a fun: its rounds are local calls either
    /// way, but it has a name of its own in a crash's stack trace.
    /// `created`: how many variables there were before the loop; the ones of
    /// them it reads become parameters.
    fn loop_call(&mut self, l: usize, lp: &Loop, clauses: &str, args: &[String], keep: &[bool], created: usize) -> String {
        let clauses = self.finish_marks(lp.id, clauses, keep);
        let reads: Vec<String> = variables(&clauses).into_iter().filter(|v| self.created.get(v).is_some_and(|k| *k < created)).collect();
        // (A function on the BEAM has at most 255 parameters: more are in a
        // tuple.)
        let packed = args.len() + reads.len() > 255;
        let more = |l: usize| {
            let vars: Vec<String> = reads.iter().map(|v| var(l, v)).collect();
            if packed { vec![format!("{{tuple,{l},[{}]}}", vars.join(","))] } else { vars }
        };
        let arity = args.len() + if packed { 1 } else { reads.len() };
        if self.name.is_empty() {
            let fun = self.fresh("Loop");
            let clauses = replace_marks(&clauses, AGAIN, |l, args| format!("{{call,{l},{},[{}]}}", var(l, &fun), args.concat()));
            return format!("{{call,{l},{{named_fun,{l},{},[{}]}},[{}]}}", atom(&fun), clauses.replace(MORE, ""), args.join(","));
        }
        let with = |l: usize, args: &str| {
            let all: Vec<String> = (!args.is_empty()).then(|| args.to_string()).into_iter().chain(more(l)).collect();
            all.join(",")
        };
        let name = format!("{}$loop{}", self.name, lp.number);
        let clauses = replace_marks(&clauses, AGAIN, |l, args| format!("{{call,{l},{{atom,{l},{}}},[{}]}}", atom(&name), with(l, &args.concat())));
        // `MORE` ends a parameter list, which may be empty.
        let clauses = clauses.replace(&format!("[{MORE}"), &format!("[{}", with(l, ""))).replace(MORE, &more(l).iter().map(|v| format!(",{v}")).collect::<String>());
        self.loop_functions.insert(lp.number, format!("{{function,{l},{},{arity},[{clauses}]}}", atom(&name)));
        format!("{{call,{l},{{atom,{l},{}}},[{}]}}", atom(&name), with(l, &args.join(",")))
    }

    /// The elements of the stream `code` gives, in a list:
    /// `(fun L(F, Acc) -> case F() of done -> lists:reverse(Acc); {X, N} -> L(N, [X | Acc]) end end)(S, [])`,
    /// which closes what the stream opened, as a `for` does.
    fn stream_list(&mut self, l: usize, code: String) -> String {
        let name = self.fresh_tmp();
        let (f, acc, x, n) = (var(l, &self.fresh_tmp()), var(l, &self.fresh_tmp()), var(l, &self.fresh_tmp()), var(l, &self.fresh_tmp()));
        let again = format!("{{call,{l},{},[{n},{{cons,{l},{x},{acc}}}]}}", var(l, &name));
        let body = format!(
            "{{'case',{l},{{call,{l},{f},[]}},[{{clause,{l},[{{atom,{l},done}}],[],[{}]}},{{clause,{l},[{{tuple,{l},[{x},{n}]}}],[],[{again}]}}]}}",
            remote(l, "lists", "reverse", std::slice::from_ref(&acc))
        );
        let fun = format!("{{named_fun,{l},{},[{{clause,{l},[{f},{acc}],[],[{body}]}}]}}", atom(&name));
        let (s, mark) = (var(l, &self.fresh_tmp()), var(l, &self.fresh_tmp()));
        let run = closing(l, &format!("{{call,{l},{fun},[{s},{{nil,{l}}}]}}"), mark.clone());
        format!("{{block,{l},[{{match,{l},{s},{code}}},{{match,{l},{mark},{}}},{run}]}}", remote(l, STREAM_MODULE, "mark", &[]))
    }

    /// A `for` statement with several sources: one `for` inside another. The
    /// sources before the first stream are evaluated before the first round,
    /// or as if (their values cannot tell): when they can tell, they stay
    /// together. Each from the stream on is evaluated when its turn comes, and
    /// sees what the body assigned. `break` leaves the outermost part, and
    /// `continue` (and the label) belongs to the innermost.
    fn split_for<'a>(&mut self, l: usize, f: &'a For, rest: &'a [Stmt], env: Env, conts: &[Cont<'a>]) -> Vec<String> {
        let k = f.sources.iter().position(|s| is_stream(&s.from)).unwrap_or(f.sources.len());
        let mut groups: Vec<Vec<ForSource>> = Vec::new();
        let mut early = 0;
        if together(f) {
            groups.push(f.sources[..k].to_vec());
        } else {
            groups.extend(f.sources[..k].iter().map(|s| vec![s.clone()]));
            early = k.saturating_sub(1);
        }
        groups.extend(f.sources[k..].iter().map(|s| vec![s.clone()]));
        let parts = groups.len() - 1;
        let mut it = groups.into_iter().rev();
        let mut inner = For { label: f.label.clone(), binding: f.binding.clone(), sources: it.next().unwrap(), filter: f.filter.clone(), body: f.body.clone() };
        for sources in it {
            let span = sources[0].span;
            let mut e = Expr::new(ExprKind::For(Box::new(inner)), span);
            e.ty = Some(Type::Void);
            inner = For { label: None, binding: f.binding.clone(), sources, filter: None, body: ForBody::Each(vec![Stmt::Expr { expr: e, span }]) };
        }
        self.split = Some(Split { group: None, inside: parts, now_early: false, early, start: env.clone() });
        // (It must live as long as `rest`; one small `For` for each such loop.)
        let outer: &'a For = Box::leak(Box::new(inner));
        self.for_stmt(l, outer, rest, env, conts)
    }

    /// A `while` statement:
    ///
    /// ```erlang
    /// A2 = 'f$loop1'(A, B...), <the statements after the loop>    % or a `case`, as for a `for`
    ///
    /// 'f$loop1'(A, B...) ->
    ///     case <cond> of true -> <body: 'f$loop1'(A3, B...) at its end>; _ -> A end.
    /// ```
    ///
    /// With `while let`, the `case` matches the value against the pattern.
    #[allow(clippy::too_many_arguments)]
    fn while_stmt<'a>(
        &mut self,
        l: usize,
        label: &Option<String>,
        pattern: Option<&Pattern>,
        cond: &Expr,
        body: &'a [Stmt],
        (init, step): (&'a [Stmt], &'a [Stmt]),
        rest: &'a [Stmt],
        env: Env,
        conts: &[Cont<'a>],
    ) -> Vec<String> {
        // `for (let i = 0; ...)`: `i` is not seen after the loop.
        let outer = env.clone();
        let mut env = env;
        let mut start = Vec::new();
        if let Some(Stmt::Let { name, value, .. }) = init.first() {
            let val = self.expr(value, &env);
            let v = self.fresh_var(name);
            start.push(format!("{{match,{l},{},{val}}}", var(l, &v)));
            bind(&mut env, name, &v);
        }
        let counter = env.get(&format!("#{}", init_name(init))).cloned();
        let mut carried = carried_vars(body, &env);
        for o in carried_vars(step, &env) {
            if !carried.contains(&o) {
                carried.push(o);
            }
        }
        // (The counter of a `for (let i = 0; ...)` ends with the loop.)
        let keep: Vec<bool> = carried.iter().map(|o| init.is_empty() || Some(o) != counter.as_ref()).collect();
        let created = self.created.len();
        let mut lp = self.new_loop(label.clone(), None, carried.clone());
        let (params, benv) = self.fresh_carried(l, &carried, &env);
        if let Some(Stmt::Assign { name, value, .. }) = step.first() {
            lp.step = Some((name.clone(), value.clone(), benv.clone()));
        }
        // The condition is evaluated in the function, for each round.
        let me = lp.clone();
        self.loops.push(lp);
        let value = self.expr(cond, &benv);
        let mut before = Vec::new();
        let (p, g, code) = match pattern {
            None => (format!("{{atom,{l},true}}"), String::from("[]"), self.seq(body, benv.clone(), &[], l)),
            Some(pat) => {
                let mut c = Clause::default();
                let mut penv = benv.clone();
                let p = self.mpattern(l, pat, &benv, &mut penv, &mut c);
                before = c.before;
                let mut code = c.after;
                code.extend(self.seq(body, penv, &[], l));
                (p, guards(&c.guards), code)
            }
        };
        self.loops.pop();
        let done = done_mark(l, &params);
        before.push(format!(
            "{{'case',{l},{value},[{{clause,{l},[{p}],{g},[{}]}},{{clause,{l},[{{var,{l},'_'}}],[],[{done}]}}]}}",
            code.join(",")
        ));
        let clause = format!("{{clause,{l},[{}{MORE}],[],[{}]}}", params.join(","), before.join(","));
        let args: Vec<String> = carried.iter().map(|o| var(l, &env[&format!("@{o}")])).collect();
        let call = self.loop_call(l, &me, &clause, &args, &keep, created);
        start.extend(self.after_loop(l, me.id, call, &carried, &keep, rest, outer, conts));
        start
    }

    /// The code of a `defer`'s body, run where the `defer` is: it sees no
    /// loop around (the type checker allows no `break`, `return` or `?`).
    fn cleanup(&mut self, body: &[Stmt], env: &Env, l: usize) -> String {
        let loops = std::mem::take(&mut self.loops);
        let code = self.seq(body, env.clone(), &[], l);
        self.loops = loops;
        format!("{{block,{l},[{}]}}", code.join(","))
    }

    /// A new loop's id and number.
    fn new_loop(&mut self, label: Option<String>, next: Option<String>, carried: Vec<String>) -> Loop {
        self.loop_count += 1;
        self.named_loops += 1;
        Loop { id: self.loop_count, label, number: self.named_loops, next, carried, step: None, group: None, region: false }
    }

    /// Fresh variables for the carried variables, and `env` with them as
    /// their values.
    fn fresh_carried(&mut self, l: usize, carried: &[String], env: &Env) -> (Vec<String>, Env) {
        let mut e = env.clone();
        let vars = carried
            .iter()
            .map(|o| {
                let v = self.fresh("Carried");
                e.insert(format!("@{o}"), v.clone());
                var(l, &v)
            })
            .collect();
        let merged = merge(&e, &e);
        (vars, merged)
    }

    /// What follows a loop's `call`: the statements after it, or a
    /// `return`, or the `break` or `continue` of a loop around it.
    /// `keep` says which carried variables are seen after it.
    #[allow(clippy::too_many_arguments)]
    fn after_loop<'a>(&mut self, l: usize, id: u32, call: String, carried: &[String], keep: &[bool], rest: &'a [Stmt], env: Env, conts: &[Cont<'a>]) -> Vec<String> {
        let tuple = |items: Vec<String>| format!("{{tuple,{l},[{}]}}", items.join(","));
        let (after_vals, after_env) = self.fresh_carried(l, carried, &env);
        let leaves = self.leaves.borrow().get(&id).cloned().unwrap_or_default();
        // A `defer` region that returns or raises on every path has no code
        // to go on with.
        let ends = self.region_ends.contains(&id) || !self.regions.contains(&id);
        if self.is_plain(id) {
            if !ends {
                return vec![call];
            }
            let kept: Vec<String> = after_vals.iter().zip(keep).filter(|(_, k)| **k).map(|(v, _)| v.clone()).collect();
            let mut code = vec![if kept.is_empty() { call } else { format!("{{match,{l},{},{call}}}", plain_values(l, &kept)) }];
            code.extend(self.seq(rest, after_env, conts, l));
            return code;
        }
        let mut clauses = Vec::new();
        if ends {
            let rest_code = self.seq(rest, after_env.clone(), conts, l);
            clauses.push(clause(l, &[done_tuple(l, &after_vals)], &rest_code));
        }
        if leaves.ret {
            let v = var(l, &self.fresh_tmp());
            let returned = self.ret(l, v.clone());
            clauses.push(clause(l, &[tuple(vec![format!("{{atom,{l},ret}}"), v])], &[returned]));
        }
        // `break` or `continue` of a loop around this one, or of one further
        // out: passed on. (Out of the rest of a block after a `defer`, what
        // leaves a loop around it goes on out of the `try`.)
        if !leaves.exits.is_empty() {
            let outer = self.loops.last().cloned().expect("a loop around");
            let outer_vals: Vec<String> = outer.carried.iter().map(|o| var(l, &after_env[&format!("@{o}")])).collect();
            let exit = |tag: String, values: &[String]| {
                let mut items = vec![format!("{{atom,{l},exit}}"), tag];
                items.extend(values.iter().cloned());
                tuple(items)
            };
            let mut further = leaves.exits;
            for tag in [2 * outer.id, 2 * outer.id + 1] {
                if !outer.region && further.remove(&tag) {
                    let go = if tag % 2 == 0 { done_mark(l, &outer_vals) } else { self.next_element(&outer, &after_env, l) };
                    clauses.push(clause(l, &[exit(format!("{{integer,{l},{tag}}}"), &after_vals)], &[go]));
                }
            }
            if !further.is_empty() {
                let tag = var(l, &self.fresh_tmp());
                clauses.push(clause(l, &[exit(tag.clone(), &after_vals)], &[exit(tag, &outer_vals)]));
                self.leaves.borrow_mut().entry(outer.id).or_default().exits.extend(further);
            }
        }
        vec![format!("{{'case',{l},{call},[{}]}}", clauses.join(","))]
    }

    /// The Erlang pattern for `p`, binding its names in `env`. Map patterns
    /// become a fresh variable; the matches that read their keys are added to
    /// `post`, in order. Key expressions see `key_env` (the names before the `let`).
    fn pattern(&mut self, l: usize, p: &Pattern, key_env: &Env, env: &mut Env, post: &mut Vec<String>) -> String {
        match p {
            Pattern::Skip => format!("{{var,{l},'_'}}"),
            Pattern::Name(name, _) => {
                let v = self.fresh_var(name);
                bind(env, name, &v);
                var(l, &v)
            }
            Pattern::Tuple(items, _) => {
                let parts: Vec<String> = items.iter().map(|p| self.pattern(l, p, key_env, env, post)).collect();
                format!("{{tuple,{l},[{}]}}", parts.join(","))
            }
            Pattern::List(items, rest, _) => {
                let mut list = match rest {
                    Some(r) => self.pattern(l, r, key_env, env, post),
                    None => format!("{{nil,{l}}}"),
                };
                let parts: Vec<String> = items.iter().map(|p| self.pattern(l, p, key_env, env, post)).collect();
                for p in parts.into_iter().rev() {
                    list = format!("{{cons,{l},{p},{list}}}");
                }
                list
            }
            Pattern::Map(entries, rest, _) => {
                let m = self.fresh_tmp();
                let mut keys = Vec::new();
                for (k, sub) in entries {
                    let kc = self.expr(k, key_env);
                    keys.push(kc.clone());
                    let mut inner = Vec::new();
                    let sp = self.pattern(l, sub, key_env, env, &mut inner);
                    post.push(format!("{{match,{l},{sp},{}}}", remote(l, "maps", "get", &[kc, var(l, &m)])));
                    post.extend(inner);
                }
                if let Some(r) = rest {
                    let rp = self.pattern(l, r, key_env, env, post);
                    post.push(format!("{{match,{l},{rp},{}}}", remote(l, "maps", "without", &[list_of(l, &keys), var(l, &m)])));
                }
                var(l, &m)
            }
            Pattern::Literal(e) => self.expr(e, key_env),
            Pattern::Typed(inner, _, _) => self.pattern(l, inner, key_env, env, post),
            Pattern::As(inner, name, _) => {
                let p = self.pattern(l, inner, key_env, env, post);
                let v = self.fresh_var(name);
                bind(env, name, &v);
                format!("{{match,{l},{p},{}}}", var(l, &v))
            }
            Pattern::Range(..) | Pattern::Prefix(..) | Pattern::Equal(_) | Pattern::After(_) => {
                unreachable!("the type checker requires `else` for these patterns in `let`")
            }
            Pattern::Struct(name, fields, _) => {
                let mut parts = Vec::new();
                for (f, sub) in fields {
                    if !matches!(sub, Pattern::Skip) {
                        let sp = self.pattern(l, sub, key_env, env, post);
                        parts.push((f.clone().unwrap(), sp));
                    }
                }
                struct_pattern(l, name, &parts)
            }
            Pattern::Or(..) => unreachable!("the type checker rejects `|` in `let`"),
            Pattern::Bytes(..) => {
                let mut c = Clause::default();
                self.mpattern(l, p, key_env, env, &mut c)
            }
        }
    }

    /// The Erlang pattern for `p` in a `case` clause: unlike in `let`, a value
    /// that does not fit makes the clause not match (a map without the key, a
    /// list of another length). Binds names in `env`; keys see `key_env`.
    fn mpattern(&mut self, l: usize, p: &Pattern, key_env: &Env, env: &mut Env, c: &mut Clause) -> String {
        match p {
            Pattern::Skip => format!("{{var,{l},'_'}}"),
            Pattern::Name(name, _) => {
                let v = self.fresh_var(name);
                bind(env, name, &v);
                var(l, &v)
            }
            Pattern::Literal(e) => self.expr(e, key_env),
            Pattern::Or(..) => unreachable!("`match_clauses` makes a clause for each alternative"),
            Pattern::As(inner, name, _) => {
                let p = self.mpattern(l, inner, key_env, env, c);
                let v = self.fresh_var(name);
                bind(env, name, &v);
                format!("{{match,{l},{p},{}}}", var(l, &v))
            }
            Pattern::Typed(inner, ty, _) => {
                let v = match &**inner {
                    Pattern::Name(name, _) => {
                        let v = self.fresh_var(name);
                        bind(env, name, &v);
                        v
                    }
                    _ => self.fresh_tmp(),
                };
                // (In `x ?? y` the arm before it took all other values.)
                if !matches!(&**inner, Pattern::Name(n, _) if n == crate::ast::DEFAULT_VALUE) {
                    c.guards.push(guard_test(l, ty, &var(l, &v)));
                }
                var(l, &v)
            }
            // What the `receive` loop returns when the time is up: its reference.
            Pattern::After(time) => {
                let v = var(l, &self.fresh_tmp());
                c.guards.push(op2(l, "=:=", v.clone(), var(l, &after_ref(*time))));
                v
            }
            Pattern::Equal(e) => {
                let v = var(l, &self.fresh_tmp());
                let want = self.expr(e, key_env);
                c.guards.push(op2(l, "=:=", v.clone(), want));
                v
            }
            Pattern::Range(lo, hi, _) => {
                let v = var(l, &self.fresh_tmp());
                let (lo, hi) = (self.expr(lo, key_env), self.expr(hi, key_env));
                c.guards.push(op2(l, ">=", v.clone(), lo));
                c.guards.push(op2(l, "=<", v.clone(), hi));
                v
            }
            Pattern::Bytes(segs, _) => {
                let mut parts = Vec::new();
                let mut bound: Vec<&str> = Vec::new();
                for seg in segs {
                    // The size is a guard expression: it sees the names before
                    // the pattern and those of earlier segments.
                    let size = match &seg.kind {
                        SegKind::Bytes(Some(n)) => {
                            let mut size_env = key_env.clone();
                            for name in &bound {
                                size_env.insert(name.to_string(), env[*name].clone());
                            }
                            let before = std::mem::replace(&mut self.in_guard, true);
                            let code = self.expr(n, &size_env);
                            self.in_guard = before;
                            code
                        }
                        _ => String::new(),
                    };
                    let value = match (&seg.kind, &seg.value) {
                        (SegKind::Byte | SegKind::Text | SegKind::Raw(_), Pattern::Literal(e)) => segment_literal(l, &seg.kind, e),
                        (_, Pattern::Literal(e)) => match crate::typecheck::literal_value(e) {
                            Some(v) => int_lit(l, v),
                            None => self.expr(e, key_env),
                        },
                        (_, p) => self.mpattern(l, p, key_env, env, c),
                    };
                    if let Pattern::Name(name, _) = &seg.value {
                        bound.push(name);
                    }
                    parts.push(bin_element(l, &seg.kind, value, size));
                }
                format!("{{bin,{l},[{}]}}", parts.join(","))
            }
            Pattern::Prefix(prefix, rest, _) => {
                let codes: Vec<String> = prefix.chars().map(|ch| (ch as u32).to_string()).collect();
                let utf8 = if prefix.is_ascii() { "default" } else { "[utf8]" };
                let r = self.mpattern(l, rest, key_env, env, c);
                format!(
                    "{{bin,{l},[{{bin_element,{l},{{string,{l},[{}]}},default,{utf8}}},{{bin_element,{l},{r},default,[binary]}}]}}",
                    codes.join(",")
                )
            }
            Pattern::Tuple(items, _) => {
                let parts: Vec<String> = items.iter().map(|p| self.mpattern(l, p, key_env, env, c)).collect();
                format!("{{tuple,{l},[{}]}}", parts.join(","))
            }
            Pattern::Struct(name, fields, _) => {
                let mut parts = Vec::new();
                for (f, sub) in fields {
                    if !matches!(sub, Pattern::Skip) {
                        let sp = self.mpattern(l, sub, key_env, env, c);
                        parts.push((f.clone().unwrap(), sp));
                    }
                }
                struct_pattern(l, name, &parts)
            }
            Pattern::List(items, rest, _) => {
                let mut list = match rest {
                    Some(r) => self.mpattern(l, r, key_env, env, c),
                    None => format!("{{nil,{l}}}"),
                };
                let parts: Vec<String> = items.iter().map(|p| self.mpattern(l, p, key_env, env, c)).collect();
                for p in parts.into_iter().rev() {
                    list = format!("{{cons,{l},{p},{list}}}");
                }
                list
            }
            Pattern::Map(entries, rest, _) => {
                let mut fields = Vec::new();
                let mut keys = Vec::new();
                for (k, sub) in entries {
                    // Literal keys go in the pattern; other keys are computed
                    // before the `case` into a variable.
                    let kc = match &k.kind {
                        ExprKind::Atom(_) | ExprKind::Int(_) | ExprKind::Bool(_) => self.expr(k, key_env),
                        _ => {
                            let t = var(l, &self.fresh_tmp());
                            let code = self.expr(k, key_env);
                            c.before.push(format!("{{match,{l},{t},{code}}}"));
                            t
                        }
                    };
                    keys.push(kc.clone());
                    let sp = self.mpattern(l, sub, key_env, env, c);
                    fields.push(format!("{{map_field_exact,{l},{kc},{sp}}}"));
                }
                let map = format!("{{map,{l},[{}]}}", fields.join(","));
                match rest {
                    None => map,
                    Some(r) => {
                        let m = var(l, &self.fresh_tmp());
                        let mut ignored = Env::new();
                        let rp = match &**r {
                            Pattern::Name(..) => self.mpattern(l, r, key_env, env, c),
                            _ => self.mpattern(l, r, key_env, &mut ignored, c),
                        };
                        c.after.push(format!("{{match,{l},{rp},{}}}", remote(l, "maps", "without", &[list_of(l, &keys), m.clone()])));
                        format!("{{match,{l},{map},{m}}}")
                    }
                }
            }
        }
    }

    /// Takes the `?` values (and what is evaluated before them) out of `e`,
    /// left to right, replacing each with a variable.
    fn lift(&mut self, e: &mut Expr, out: &mut Vec<Lifted>) {
        if !has_try(e) {
            return;
        }
        if let ExprKind::Try(inner) = &mut e.kind {
            self.lift(inner, out);
            let name = format!("try@{}", out.len() + 1);
            let span = e.span;
            let inner = std::mem::replace(&mut **inner, Expr::new(ExprKind::Bool(false), span));
            out.push(Lifted::Try(name.clone(), inner));
            let ty = e.ty.clone();
            *e = Expr::new(ExprKind::Var(name), span);
            e.ty = ty;
            return;
        }
        if let ExprKind::Match(value, arms) = &mut e.kind {
            // A later argument has a `?` too: this one is taken before it.
            if let Some((name, call)) = argument_taken(arms).filter(|(_, call)| has_try(call)) {
                let (name, call) = (name.to_string(), call.clone());
                self.lift(value, out);
                let span = value.span;
                out.push(Lifted::Plain(name, std::mem::replace(&mut **value, Expr::new(ExprKind::Bool(false), span))));
                *e = call;
                self.lift(e, out);
                return;
            }
        }
        if let ExprKind::Match(value, _) | ExprKind::Cond(value, _, _) = &mut e.kind {
            self.lift(value, out);
            return;
        }
        if let ExprKind::Binary(BinOp::And | BinOp::Or, a, _) = &mut e.kind {
            self.lift(a, out);
            return;
        }
        let mut children = e.children_mut();
        let last_try = children.iter().rposition(|c| has_try(c)).unwrap_or(0);
        for (i, c) in children.iter_mut().enumerate() {
            if has_try(c) {
                self.lift(c, out);
            } else if i < last_try && has_call(c) {
                let name = format!("try@{}", out.len() + 1);
                let span = c.span;
                let ty = c.ty.clone();
                let value = std::mem::replace(&mut **c, Expr::new(ExprKind::Var(name.clone()), span));
                c.ty = ty;
                out.push(Lifted::Plain(name, value));
            }
        }
    }

    /// Runs the lifted values in order, then `stmts` (the statement and the
    /// rest of the block).
    fn lifted(&mut self, lifted: &[Lifted], stmts: &[Stmt], env: Env, conts: &[Cont<'_>], l: usize) -> Vec<String> {
        let Some((first, more)) = lifted.split_first() else {
            return self.seq(stmts, env, conts, l);
        };
        match first {
            Lifted::Plain(name, e) => {
                let code = self.expr(e, &env);
                let v = self.fresh_var(name);
                let mut env2 = env;
                shadow(&mut env2, &name, &v);
                let mut body = vec![format!("{{match,{l},{},{code}}}", var(l, &v))];
                body.extend(self.lifted(more, stmts, env2, conts, l));
                body
            }
            Lifted::Try(name, e) => {
                let code = self.expr(e, &env);
                let ty = e.ty.clone().expect("typed");
                let v = self.fresh_var(name);
                let mut env2 = env;
                shadow(&mut env2, &name, &v);
                let continue_code = self.lifted(more, stmts, env2, conts, l).join(",");
                let atom_ok = ty.members().iter().any(|m| matches!(m, Type::AtomLit(a) if a == "ok"));
                let ok_pattern = if atom_ok {
                    format!("{{match,{l},{{atom,{l},ok}},{}}}", var(l, &v))
                } else {
                    format!("{{tuple,{l},[{{atom,{l},ok}},{}]}}", var(l, &v))
                };
                let has_errors = ty.members().iter().any(|m| match m {
                    Type::AtomLit(a) => a != "ok",
                    Type::Tuple(items) => !(items.len() == 2 && items[0] == Type::AtomLit("ok".into())),
                    _ => true,
                });
                let mut clauses = vec![format!("{{clause,{l},[{ok_pattern}],[],[{continue_code}]}}")];
                if has_errors {
                    let err = var(l, &self.fresh_tmp());
                    let out = self.ret(l, err.clone());
                    clauses.push(format!("{{clause,{l},[{err}],[],[{out}]}}"));
                }
                vec![format!("{{'case',{l},{code},[{}]}}", clauses.join(","))]
            }
        }
    }

    /// The `case` clauses of a `match`. `body` compiles an arm's body (in the
    /// arm's environment); patterns' `before` matches are added to `before`.
    fn match_clauses(
        &mut self,
        arms: &[MatchArm],
        env: &Env,
        before: &mut Vec<String>,
        body: &mut dyn FnMut(&mut Self, usize, Env) -> Vec<String>,
    ) -> Vec<String> {
        // `p1 | p2 -> body` is a clause for each alternative, with the same
        // guard and body (the BEAM has no alternatives in patterns).
        let mut clauses: Vec<String> = Vec::new();
        for (i, arm) in arms.iter().enumerate() {
            for pattern in arm.pattern.alternatives() {
                let l = arm.span.line;
                let mut env2 = env.clone();
                let mut c = Clause::default();
                let p = self.mpattern(l, &pattern, env, &mut env2, &mut c);
                before.append(&mut c.before);
                if let Some(g) = &arm.guard {
                    self.in_guard = true;
                    c.guards.push(self.expr(g, &env2));
                    self.in_guard = false;
                }
                let mut code = c.after;
                code.extend(body(self, i, env2));
                clauses.push(format!("{{clause,{l},[{p}],{},[{}]}}", guards(&c.guards), code.join(",")));
            }
        }
        // The `after` arm of a `receive` comes first: other patterns could
        // match its reference.
        if matches!(arms.last().map(|a| &a.pattern), Some(Pattern::After(_))) {
            let after = clauses.pop().unwrap();
            clauses.insert(0, after);
        }
        clauses
    }

    /// A `match` statement, or a `match` with block arms as the value of
    /// `let`/`return`: the `case` ends the body, and what follows it is copied
    /// into each arm that continues. `None` for any other statement.
    fn match_stmt<'a>(&mut self, stmt: &'a Stmt, rest: &'a [Stmt], env: &Env, conts: &[Cont<'a>], line: usize) -> Option<Vec<String>> {
        let has_blocks = |e: &Expr| matches!(&e.kind, ExprKind::Match(_, arms) if arms.iter().any(|a| matches!(a.body, ArmBody::Block(_))));
        let (value, arms) = match stmt {
            Stmt::Expr { expr, .. } => match &expr.kind {
                ExprKind::Match(v, arms) => (v, arms),
                _ => return None,
            },
            Stmt::Let { value, .. } | Stmt::LetPattern { value, .. } | Stmt::Return { value: Some(value), .. } if has_blocks(value) => {
                match &value.kind {
                    ExprKind::Match(v, arms) => (v, arms),
                    _ => unreachable!(),
                }
            }
            _ => return None,
        };
        let val = self.expr(value, env);
        if let Stmt::Expr { .. } = stmt {
            let bodies: Vec<&[Stmt]> = arms.iter().filter_map(|a| if let ArmBody::Block(b) = &a.body { Some(b.as_slice()) } else { None }).collect();
            let leaving = bodies.iter().any(|b| leaves(b, false));
            // (What is computed before the `case`: no arm's code is in it.)
            let mut before = Vec::new();
            let mut out = self.branches(line, &bodies, arm_falls(arms), leaving, rest, env, conts, &mut |g, inner| {
                let clauses = g.match_clauses(arms, env, &mut before, &mut |g: &mut Self, i: usize, arm_env: Env| match &arms[i].body {
                    ArmBody::Block(b) => g.seq(b, arm_env, inner, arms[i].span.line),
                    // `_ -> raise "text"` does not go on.
                    ArmBody::Expr(e) if matches!(e.kind, ExprKind::Raise(_)) => vec![g.expr(e, &arm_env)],
                    ArmBody::Expr(e) => {
                        let mut out = vec![g.expr(e, &arm_env)];
                        out.extend(g.seq(&[], env.clone(), inner, line));
                        out
                    }
                });
                format!("{{'case',{line},{val},[{}]}}", clauses.join(","))
            });
            before.append(&mut out);
            return Some(before);
        }
        // `let x = match ...` where some arms leave the function: the others
        // give the value to go on with, `return match ...` returns it.
        let mut before = Vec::new();
        let goes_on = !matches!(stmt, Stmt::Return { .. });
        let several = goes_on && arms.iter().map(|a| if let ArmBody::Expr(_) = a.body { a.pattern.alternatives().len() } else { 0 }).sum::<usize>() > 1;
        let name = "match@1".to_string();
        let go_on = |g: &mut Self, v: &str| {
            let mut env2 = env.clone();
            shadow(&mut env2, &name, v);
            let mut s = stmt.clone();
            match &mut s {
                Stmt::Let { value, .. } | Stmt::LetPattern { value, .. } => {
                    let ty = value.ty.clone();
                    *value = Expr::new(ExprKind::Var(name.clone()), value.span);
                    value.ty = ty;
                }
                _ => unreachable!(),
            }
            let mut stmts = vec![s];
            stmts.extend(rest.iter().cloned());
            g.seq(&stmts, env2, conts, line)
        };
        let after = several.then(|| self.fresh("After"));
        let clauses = self.match_clauses(arms, env, &mut before, &mut |g: &mut Self, i: usize, arm_env: Env| match &arms[i].body {
            // (It leaves the function or a loop.)
            ArmBody::Block(b) => g.seq(b, arm_env, conts, arms[i].span.line),
            ArmBody::Expr(e) => {
                let code = g.expr(e, &arm_env);
                if !goes_on || matches!(e.kind, ExprKind::Raise(_)) {
                    vec![code]
                } else if let Some(after) = &after {
                    vec![format!("{{call,{line},{},[{code}]}}", var(line, after))]
                } else {
                    let v = g.fresh_var(&name);
                    let mut out = vec![format!("{{match,{line},{},{code}}}", var(line, &v))];
                    out.extend(go_on(g, &v));
                    out
                }
            }
        });
        if let Some(after) = &after {
            let v = self.fresh_var(&name);
            let body = go_on(self, &v);
            before.push(after_fun(line, after, &[var(line, &v)], &body));
        }
        before.push(format!("{{'case',{line},{val},[{}]}}", clauses.join(",")));
        Some(before)
    }

    /// The message of a `receive`, or its reference when the `after` time is
    /// up. A message that is not of the type the process takes is logged and
    /// dropped; the `after` time counts from the start, not from it:
    ///
    /// ```erlang
    /// Ref = make_ref(), Deadline = erlang:monotonic_time(millisecond) + Time,
    /// (fun Loop(D) -> receive M -> case <M has type T> of true -> M;
    ///      false -> logger:warning(...), Loop(D) end
    ///  after max(0, D - erlang:monotonic_time(millisecond)) -> Ref end end)(Deadline)
    /// ```
    fn receive(&mut self, e: &Expr, after: Option<&Expr>, env: &Env) -> String {
        let l = e.span.line;
        let ty = e.ty.clone().expect("typed");
        let lp = self.fresh("Loop");
        let m = self.fresh("Msg");
        let now = remote(l, "erlang", "monotonic_time", &[format!("{{atom,{l},millisecond}}")]);
        let mut code = Vec::new();
        let (params, args, timeout) = match after {
            Some(time) => {
                let r = after_ref(time.span);
                code.push(format!("{{match,{l},{},{}}}", var(l, &r), remote(l, "erlang", "make_ref", &[])));
                let t = self.expr(time, env);
                let d0 = self.fresh("Deadline");
                code.push(format!("{{match,{l},{},{}}}", var(l, &d0), op2(l, "+", now.clone(), t)));
                let d = self.fresh("D");
                let left = remote(l, "erlang", "max", &[format!("{{integer,{l},0}}"), op2(l, "-", var(l, &d), now.clone())]);
                (vec![var(l, &d)], vec![var(l, &d0)], Some((left, var(l, &r))))
            }
            None => (vec![], vec![], None),
        };
        let test = type_test(l, &ty, &m, &self.checkers);
        let warn = remote(
            l,
            "logger",
            "warning",
            &[
                format!("{{string,{l},\"~p dropped a message that is not a `~ts`: ~p\"}}"),
                list_of(l, &[remote(l, "erlang", "self", &[]), binary_lit(l, &ty.to_string()), var(l, &m)]),
            ],
        );
        let again = format!("{{call,{l},{},[{}]}}", var(l, &lp), params.join(","));
        let check = format!(
            "{{'case',{l},{test},[{{clause,{l},[{{atom,{l},true}}],[],[{mv}]}},{{clause,{l},[{{atom,{l},false}}],[],[{warn},{again}]}}]}}",
            mv = var(l, &m)
        );
        let clause = if takes_down(&ty) {
            // A monitor's `DOWN` becomes its `Down<K>` first.
            let raw = self.fresh("Raw");
            let made = format!("{{match,{l},{},{}}}", var(l, &m), remote(l, MONITOR_MODULE, "down", &[var(l, &raw)]));
            format!("{{clause,{l},[{}],[],[{made},{check}]}}", var(l, &raw))
        } else {
            format!("{{clause,{l},[{}],[],[{check}]}}", var(l, &m))
        };
        let recv = match timeout {
            Some((left, r)) => format!("{{'receive',{l},[{clause}],{left},[{r}]}}"),
            None => format!("{{'receive',{l},[{clause}]}}"),
        };
        let fun = format!("{{named_fun,{l},'{lp}',[{{clause,{l},[{}],[],[{recv}]}}]}}", params.join(","));
        code.push(format!("{{call,{l},{fun},[{}]}}", args.join(",")));
        if code.len() == 1 { code.pop().unwrap() } else { format!("{{block,{l},[{}]}}", code.join(",")) }
    }

    fn map_fields(&mut self, entries: &[(Expr, Expr)], env: &Env) -> Vec<String> {
        entries
            .iter()
            .map(|(k, v)| {
                let (kc, vc) = (self.expr(k, env), self.expr(v, env));
                format!("{{map_field_assoc,{},{kc},{vc}}}", k.span.line)
            })
            .collect()
    }

    fn expr(&mut self, e: &Expr, env: &Env) -> String {
        let l = e.span.line;
        match &e.kind {
            ExprKind::TypeArgs(inner, _) => self.expr(inner, env),
            ExprKind::Unchecked(inner, _) => self.expr(inner, env),
            // case Value of Tmp -> case <Tmp is a T> of true -> {ok, Tmp};
            //   false -> {error, <<"...">>} end end
            ExprKind::IsType(inner, ty) => {
                let value = self.expr(inner, env);
                let t = self.fresh_tmp();
                let test = type_test(l, ty, &t, &self.checkers);
                let ok = format!("{{tuple,{l},[{{atom,{l},ok}},{}]}}", var(l, &t));
                let error = format!("{{tuple,{l},[{{atom,{l},error}},{}]}}", binary_lit(l, &format!("the value is not of type `{ty}`")));
                format!("{{'case',{l},{value},[{{clause,{l},[{tv}],[],[{inner}]}}]}}", tv = var(l, &t), inner = if_bool(l, test, &[ok], &[error]))
            }
            ExprKind::Receive(after) => self.receive(e, after.as_deref(), env),
            // <<"Hello ", (<first value> as text)/binary, ...>>: Erlang runs the
            // values once each, left to right. Texts known now are joined.
            ExprKind::Template(pieces) => {
                let mut elements = Vec::new();
                for piece in pieces {
                    match piece {
                        TemplatePiece::Text(text) => elements.extend(bin_elements(&binary_lit(l, text))),
                        TemplatePiece::Value(v) => {
                            let x = self.expr(v, env);
                            let text = match v.ty.as_ref().expect("typed") {
                                Type::String => x,
                                _ if literal_text(&x).is_some() => binary_lit(l, &literal_text(&x).expect("a literal")),
                                Type::Int | Type::Int64 => remote(l, "erlang", "integer_to_binary", &[x]),
                                Type::Float => remote(l, "erlang", "float_to_binary", &[x, list_of(l, &[format!("{{atom,{l},short}}")])]),
                                t if crate::typecheck::number_union(t) => remote(l, NUM_MODULE, "text", &[x]),
                                _ => remote(l, "erlang", "atom_to_binary", &[x, format!("{{atom,{l},utf8}}")]),
                            };
                            if pieces.len() == 1 {
                                return text;
                            }
                            let inner = bin_elements(&text);
                            if inner.is_empty() {
                                elements.push(format!("{{bin_element,{l},{text},default,[binary]}}"));
                            }
                            elements.extend(inner);
                        }
                    }
                }
                joined_binary(l, elements)
            }
            // begin V1 = <first value>, ..., {'$potion_sql', [<<"text">>,
            // {param, V1}, ...] ++ element(2, V2) ++ [...]} end: the values
            // run once each, left to right; a merged `Sql` (V2) brings its
            // parts.
            ExprKind::Sql(lit) => {
                assert!(lit.checked, "a `sql` literal the type checker has not seen");
                let mut body = Vec::new();
                let mut segments: Vec<String> = Vec::new();
                let mut run: Vec<String> = Vec::new();
                for piece in &lit.pieces {
                    match piece {
                        SqlPiece::Text(text, _) => run.push(binary_lit(l, text)),
                        SqlPiece::Value { value, merge, conv, .. } => {
                            let mut x = self.expr(value, env);
                            if !x.starts_with("{var,") {
                                let v = var(l, &self.fresh_tmp());
                                body.push(format!("{{match,{l},{v},{x}}}"));
                                x = v;
                            }
                            if *merge {
                                if !run.is_empty() {
                                    segments.push(list_of(l, &std::mem::take(&mut run)));
                                }
                                segments.push(remote(l, "erlang", "element", &[format!("{{integer,{l},2}}"), x]));
                            } else {
                                let v = self.sql_param(l, conv.as_ref().expect("the type checker's conversion"), x);
                                run.push(format!("{{tuple,{l},[{{atom,{l},param}},{v}]}}"));
                            }
                        }
                    }
                }
                if !run.is_empty() || segments.is_empty() {
                    segments.push(list_of(l, &run));
                }
                let parts = segments.into_iter().rev().reduce(|rest, s| format!("{{op,{l},'++',{s},{rest}}}")).expect("a segment");
                body.push(format!("{{tuple,{l},[{{atom,{l},{}}},{parts}]}}", atom(SQL_TAG)));
                if body.len() == 1 {
                    body.pop().expect("one")
                } else {
                    format!("{{block,{l},[{}]}}", body.join(","))
                }
            }
            // {'$potion_html', [<<"<b>">>, <<"</b>">>], [<value>]}: Erlang
            // runs the values once each, left to right.
            ExprKind::Html(lit) => {
                assert!(lit.checked, "a `html` literal the type checker has not seen");
                let (mut texts, mut values) = (Vec::new(), Vec::new());
                for piece in &lit.pieces {
                    match piece {
                        HtmlPiece::Text(text, _) => texts.push(binary_lit(l, text)),
                        HtmlPiece::Value { value, .. } => values.push(self.expr(value, env)),
                    }
                }
                format!("{{tuple,{l},[{{atom,{l},{}}},{},{}]}}", atom(HTML_TAG), list_of(l, &texts), list_of(l, &values))
            }
            // fun(P1, ...) -> <body> end; the body may use the names around it.
            ExprKind::SpawnBlock(_, lam, linked) => {
                // erlang:spawn(fun() -> Body end): not linked, so an error
                // ends only the new process (and is logged).
                let loops = std::mem::take(&mut self.loops);
                let fun = self.lambda_code(l, lam, env);
                self.loops = loops;
                remote(l, "erlang", if *linked { "spawn_link" } else { "spawn" }, &[fun])
            }
            ExprKind::Lambda(lam) => {
                // A lambda's body is not part of the loops around it.
                let loops = std::mem::take(&mut self.loops);
                let code = self.lambda_code(l, lam, env);
                self.loops = loops;
                code
            }
            ExprKind::AsConst(name) => var(l, env.get(name).expect("type checker resolved variable")),
            ExprKind::FnRef(..) => unreachable!("the type checker makes it a lambda"),
            ExprKind::For(f) => self.for_code(l, f, env),
            // A `Failure`: erlang:raise(Class, Reason, Stack), which gives
            // `badarg` for a stack that is none.
            ExprKind::Raise(f) if f.ty.as_ref().is_some_and(|t| matches!(t, Type::Struct(n, _) if n == crate::builtin::FAILURE)) => {
                let v = var(l, &self.fresh_tmp());
                let code = self.expr(f, env);
                let get = |field: &str| remote(l, "records", "get", &[format!("{{atom,{l},{field}}}"), v.clone()]);
                let raised = remote(l, "erlang", "raise", &[get("class"), get("reason"), get("stack")]);
                block(l, vec![format!("{{match,{l},{v},{code}}}"), remote(l, "erlang", "error", &[raised])])
            }
            ExprKind::Raise(text) => remote(l, "erlang", "error", &[self.expr(text, env)]),
            // <<V:16/integer-unsigned-big, ...>>; a number that does not fit
            // its segment raises instead of being cut.
            ExprKind::Bytes(segs) => {
                let mut parts = Vec::new();
                for seg in segs {
                    let value = match &seg.kind {
                        SegKind::Byte | SegKind::Text | SegKind::Raw(_) => segment_literal(l, &seg.kind, &seg.value),
                        SegKind::Int { signed, bits, .. } if crate::typecheck::literal_value(&seg.value).is_none() => {
                            let code = self.expr(&seg.value, env);
                            self.fit_check(l, code, *signed, *bits)
                        }
                        _ => self.expr(&seg.value, env),
                    };
                    // `bytes(x, n)` checks that `x` has `n` bytes, then adds all of it.
                    let value = match &seg.kind {
                        SegKind::Bytes(Some(n)) => {
                            let n = self.expr(n, env);
                            self.size_check(l, value, n)
                        }
                        _ => value,
                    };
                    parts.push(bin_element(l, &seg.kind, value, String::new()));
                }
                format!("{{bin,{l},[{}]}}", parts.join(","))
            }
            // try <inner> of V -> {ok, V} catch Class:Reason:Stack -> {error, <a `Failure`>} end
            ExprKind::TryCatch(inner) => {
                let code = self.expr(inner, env);
                let v = var(l, &self.fresh_tmp());
                let ok = if inner.ty == Some(Type::Void) {
                    clause(l, &[format!("{{var,{l},'_'}}")], &[format!("{{atom,{l},ok}}")])
                } else {
                    clause(l, &[v.clone()], &[format!("{{tuple,{l},[{{atom,{l},ok}},{v}]}}")])
                };
                let (class, reason, stack) = (var(l, &self.fresh_tmp()), var(l, &self.fresh_tmp()), var(l, &self.fresh_tmp()));
                let failure = struct_new(l, crate::builtin::FAILURE, &[("class".into(), class.clone()), ("reason".into(), reason.clone()), ("stack".into(), stack.clone())]);
                let failed = format!("{{tuple,{l},[{{atom,{l},error}},{failure}]}}");
                let catch = clause(l, &[format!("{{tuple,{l},[{class},{reason},{stack}]}}")], &[failed]);
                if self.in_tests {
                    // error:{'$potion_assert', ...} = E:Stack -> erlang:raise(error, E, Stack)
                    let (e, stack) = (var(l, &self.fresh_tmp()), var(l, &self.fresh_tmp()));
                    let failed_assert = format!("{{match,{l},{{tuple,{l},[{{atom,{l},'$potion_assert'}},{{var,{l},'_'}},{{var,{l},'_'}},{{var,{l},'_'}},{{var,{l},'_'}}]}},{e}}}");
                    let rethrow = clause(l, &[format!("{{tuple,{l},[{{atom,{l},error}},{failed_assert},{stack}]}}")], &[remote(l, "erlang", "raise", &[format!("{{atom,{l},error}}"), e, stack])]);
                    return format!("{{'try',{l},[{code}],[{ok}],[{rethrow},{catch}],[]}}");
                }
                format!("{{'try',{l},[{code}],[{ok}],[{catch}],[]}}")
            }
            // f(..., <left>, ...), or begin Pipe = <left>, f(<x>, Pipe, ...) end
            // where `<x>` would run before the left side.
            ExprKind::Pipe(lhs, call) => {
                let mut uses = Uses::default();
                uses.expr(call);
                let (mut code, env2) = self.in_place(l, &[("_", "Pipe")], std::slice::from_ref(&**lhs), &uses, env);
                code.push(self.expr(call, &env2));
                block(l, code)
            }
            ExprKind::Placeholder => var(l, &env["_"]),
            // The body of an inline function, in place of the call.
            ExprKind::Apply(f, args) if matches!(f.kind, ExprKind::Lambda(_)) => {
                let ExprKind::Lambda(lam) = &f.kind else { unreachable!() };
                let mut uses = Uses::default();
                uses.stmts(&lam.body);
                let names: Vec<(&str, &str)> = lam.params.iter().map(|(n, _, _)| (n.as_str(), n.as_str())).collect();
                let (mut code, env2) = self.in_place(l, &names, args, &uses, env);
                // Its `return` gives the value of the call, also in a loop.
                let loops = std::mem::take(&mut self.loops);
                code.extend(self.seq(&lam.body, env2, &[], l));
                self.loops = loops;
                block(l, code)
            }
            ExprKind::Apply(f, args) => {
                let fc = self.expr(f, env);
                let args: Vec<String> = args.iter().map(|a| self.expr(a, env)).collect();
                format!("{{call,{l},{fc},[{}]}}", args.join(","))
            }
            ExprKind::Spawn(call, linked) => {
                // Arg = <value>, ..., erlang:spawn(fun() -> f(Arg, ...) end)
                let mut call = (**call).clone();
                let mut env2 = env.clone();
                let mut code = Vec::new();
                let args = match &mut call.kind {
                    ExprKind::Call(_, args) | ExprKind::RemoteCall(_, _, args) => args,
                    _ => unreachable!("the parser allows only calls after `spawn`"),
                };
                for (i, a) in args.iter_mut().enumerate() {
                    let value = self.expr(a, env);
                    let v = self.fresh("Arg");
                    code.push(format!("{{match,{l},{},{value}}}", var(l, &v)));
                    let name = format!("spawn@{i}");
                    shadow(&mut env2, &name, &v);
                    let ty = a.ty.clone();
                    *a = Expr::new(ExprKind::Var(name), a.span);
                    a.ty = ty;
                }
                let body = self.expr(&call, &env2);
                let fun = format!("{{'fun',{l},{{clauses,[{{clause,{l},[],[],[{body}]}}]}}}}");
                code.push(remote(l, "erlang", if *linked { "spawn_link" } else { "spawn" }, &[fun]));
                format!("{{block,{l},[{}]}}", code.join(","))
            }
            ExprKind::Tuple(items) => {
                let items: Vec<String> = items.iter().map(|i| self.expr(i, env)).collect();
                format!("{{tuple,{l},[{}]}}", items.join(","))
            }
            ExprKind::Map(entries) => format!("{{map,{l},[{}]}}", self.map_fields(entries, env).join(",")),
            ExprKind::StructLit(name, fields) => {
                let values: Vec<(String, String)> = fields.iter().map(|(f, v)| (f.clone(), self.expr(v, env))).collect();
                struct_new(l, name, &values)
            }
            ExprKind::Provided(_) => const_code(l, e),
            ExprKind::NamedArg(..) | ExprKind::MethodCall(..) | ExprKind::Typed(..) | ExprKind::Provide(..) => unreachable!("the type checker removes these"),
            // `{...user, age: 37}` (fields by name).
            ExprKind::MapUpdate(base, entries) if matches!(base.ty, Some(Type::Struct(..))) => {
                let Some(Type::Struct(name, _)) = &base.ty else { unreachable!() };
                let b = self.expr(base, env);
                let values: Vec<(String, String)> = entries
                    .iter()
                    .map(|(k, v)| {
                        let ExprKind::Atom(f) = &k.kind else { unreachable!("the type checker allows fields by name only") };
                        (f.clone(), self.expr(v, env))
                    })
                    .collect();
                struct_set(l, name, b, &values)
            }
            ExprKind::MapUpdate(base, entries) => {
                let b = self.expr(base, env);
                format!("{{map,{l},{b},[{}]}}", self.map_fields(entries, env).join(","))
            }
            ExprKind::ListCons(heads, tail) => {
                let mut list = self.expr(tail, env);
                let heads: Vec<String> = heads.iter().map(|h| self.expr(h, env)).collect();
                for h in heads.into_iter().rev() {
                    list = format!("{{cons,{l},{h},{list}}}");
                }
                list
            }
            ExprKind::ListConcat(a, b) => {
                let (ac, bc) = (self.expr(a, env), self.expr(b, env));
                op2(l, "++", ac, bc)
            }
            ExprKind::MapMerge(a, b) => {
                let (ac, bc) = (self.expr(a, env), self.expr(b, env));
                remote(l, "maps", "merge", &[ac, bc])
            }
            ExprKind::Field(m, field) if matches!(m.ty, Some(Type::Struct(..))) => {
                let Some(Type::Struct(name, _)) = &m.ty else { unreachable!() };
                let mc = self.expr(m, env);
                struct_get(l, name, mc, field, self.in_guard)
            }
            // A map's atom key. maps:get/2 raises {badkey, Key} for a missing
            // key; in a guard, map_get/2 makes the guard fail instead.
            ExprKind::Field(m, field) => {
                let mc = self.expr(m, env);
                let f = if self.in_guard { ("erlang", "map_get") } else { ("maps", "get") };
                remote(l, f.0, f.1, &[format!("{{atom,{l},{}}}", atom(field)), mc])
            }
            ExprKind::Index(m, k) => {
                let (mc, kc) = (self.expr(m, env), self.expr(k, env));
                let f = if self.in_guard { ("erlang", "map_get") } else { ("maps", "get") };
                remote(l, f.0, f.1, &[kc, mc])
            }
            ExprKind::Match(value, arms) => {
                // Inside an expression every arm is a value (the type checker
                // allows no block arms here).
                let val = self.expr(value, env);
                let mut before = Vec::new();
                let clauses = self.match_clauses(arms, env, &mut before, &mut |g: &mut Self, i: usize, arm_env: Env| match &arms[i].body {
                    ArmBody::Expr(e) => vec![g.expr(e, &arm_env)],
                    ArmBody::Block(_) => unreachable!("no block arms inside an expression"),
                });
                let case = format!("{{'case',{l},{val},[{}]}}", clauses.join(","));
                if before.is_empty() {
                    case
                } else {
                    before.push(case);
                    format!("{{block,{l},[{}]}}", before.join(","))
                }
            }
            // case C of true -> A; false -> B end: only the chosen side runs.
            ExprKind::Cond(c, a, b) => {
                let cc = self.expr(c, env);
                let (ac, bc) = (self.expr(a, env), self.expr(b, env));
                format!("{{'case',{l},{cc},[{{clause,{l},[{{atom,{l},true}}],[],[{ac}]}},{{clause,{l},[{{atom,{l},false}}],[],[{bc}]}}]}}")
            }
            ExprKind::Default(..) => unreachable!("a `match` by now"),
            ExprKind::Try(_) => unreachable!("`?` is taken out of its statement first"),
            ExprKind::Int(s) => format!("{{integer,{l},{s}}}"),
            ExprKind::Float(s) => format!("{{float,{l},{s}}}"),
            ExprKind::Bool(b) => format!("{{atom,{l},{b}}}"),
            ExprKind::Atom(a) => format!("{{atom,{l},{}}}", atom(a)),
            ExprKind::Str(text) => binary_lit(l, text),
            ExprKind::Regex(pattern, flags) => regex_code(l, pattern, flags),
            ExprKind::List(items) => {
                let mut list = format!("{{nil,{l}}}");
                for item in items.iter().rev() {
                    let v = self.expr(item, env);
                    list = format!("{{cons,{},{v},{list}}}", item.span.line);
                }
                list
            }
            // The BEAM copy of a pure function (`beam_fallback`): the Rust
            // function's Potion body.
            ExprKind::ExternCall(c) if c.rust.is_some() => {
                let nif = self.rust_nif.clone();
                let name = crate::rustgen::rust_nif_name(c);
                if let (Some(nif), false) = (&nif, self.rust_or_body) {
                    let args: Vec<String> = c.args.iter().map(|a| self.expr(a, env)).collect();
                    return remote(l, nif, &name, &args);
                }
                let body = c.rust.as_ref().and_then(|d| d.body.clone()).expect("Rust functions run natively, or have a Potion body on the BEAM");
                let args: Vec<String> = c.args.iter().map(|a| self.expr(a, env)).collect();
                let Some(nif) = nif else { return local(l, &beam_name(&body), &args) };
                let vars: Vec<String> = args.iter().map(|_| var(l, &self.fresh_tmp())).collect();
                let mut block: Vec<String> = vars.iter().zip(&args).map(|(v, a)| format!("{{match,{l},{v},{a}}}")).collect();
                let when = |b: bool, call: String| format!("{{clause,{l},[{{atom,{l},{b}}}],[],[{call}]}}");
                block.push(format!(
                    "{{'case',{l},{},[{},{}]}}",
                    remote(l, &nif, NATIVE_PROBE, &[]),
                    when(true, remote(l, &nif, &name, &vars)),
                    when(false, local(l, &beam_name(&body), &vars))
                ));
                format!("{{block,{l},[{}]}}", block.join(","))
            }
            // `element(1, (x,))`, how lib gives a value another type: `x`.
            ExprKind::ExternCall(c) if retyped(c).is_some() => self.expr(retyped(c).expect("a value"), env),
            ExprKind::ExternCall(c) => {
                let args: Vec<String> = c.args.iter().map(|a| self.expr(a, env)).collect();
                let call = remote(l, &c.module, &c.function, &args);
                let ty = e.ty.as_ref().expect("typed");
                if *ty == Type::Void {
                    // Whatever the function returns, a `void` call is `ok` in Potion.
                    if gives_ok(&c.module, &c.function) {
                        return call;
                    }
                    return format!("{{block,{l},[{call},{}]}}", void(l));
                }
                if !c.check {
                    return call;
                }
                // case M:f(Args) of Tmp -> case <Tmp has the declared type> of
                //   true -> Tmp; false -> erlang:error({bad_return_type, {M, f, N}, <<"type">>, Tmp}) end end
                let t = self.fresh_tmp();
                let test = type_test(l, ty, &t, &self.checkers);
                let mfa = format!(
                    "{{tuple,{l},[{{atom,{l},{}}},{{atom,{l},{}}},{{integer,{l},{}}}]}}",
                    atom(&c.module),
                    atom(&c.function),
                    c.args.len()
                );
                let reason = format!(
                    "{{tuple,{l},[{{atom,{l},bad_return_type}},{mfa},{},{}]}}",
                    binary_lit(l, &ty.to_string()),
                    var(l, &t)
                );
                let err = remote(l, "erlang", "error", &[reason]);
                format!(
                    "{{'case',{l},{call},[{{clause,{l},[{tv}],[],[{inner}]}}]}}",
                    tv = var(l, &t),
                    inner = if_bool(l, test, &[var(l, &t)], &[err]),
                )
            }
            ExprKind::Var(name) => var(l, env.get(name).expect("type checker resolved variable")),
            // `-1` too: it may be a pattern.
            ExprKind::ToFloat(inner)
                if matches!(&inner.kind, ExprKind::Int(_)) || matches!(&inner.kind, ExprKind::Unary(UnOp::Neg, x) if matches!(x.kind, ExprKind::Int(_))) =>
            {
                const_code(l, e)
            }
            ExprKind::ToFloat(inner) => {
                let a = self.expr(inner, env);
                remote(l, "erlang", "float", &[a])
            }
            ExprKind::Cast(target, inner) => {
                let a = self.expr(inner, env);
                match (&inner.ty, target) {
                    (Some(Type::Float), Type::Int64) => self.int_check(l, remote(l, "erlang", "trunc", &[a])),
                    (Some(Type::Float), Type::Int) => remote(l, "erlang", "trunc", &[a]),
                    (Some(Type::Int | Type::Int64), Type::Float) => remote(l, "erlang", "float", &[a]),
                    (Some(Type::Int), Type::Int64) => self.int_check(l, a),
                    (Some(t), Type::Float) if crate::typecheck::number_union(t) => remote(l, "erlang", "float", &[a]),
                    (Some(t), Type::Int) if crate::typecheck::number_union(t) => remote(l, NUM_MODULE, "to_int", &[a]),
                    (Some(t), Type::Int64) if crate::typecheck::number_union(t) => remote(l, NUM_MODULE, "to_int64", &[a]),
                    _ => a,
                }
            }
            ExprKind::Unary(op, inner) => {
                let a = self.expr(inner, env);
                if let Some(kind) = checked_integers(l, e).filter(|_| *op == UnOp::Neg) {
                    return remote(l, NUM_MODULE, "neg", &[kind, a]);
                }
                let v = op1(
                    l,
                    match op {
                        UnOp::Neg => "-",
                        UnOp::Not => "not",
                        UnOp::BitNot => "bnot",
                    },
                    a,
                );
                // (`bnot` of an `int64` is one.)
                if e.ty == Some(Type::Int64) && *op == UnOp::Neg { self.int_check(l, v) } else { v }
            }
            // `x << n`, `x >> n`: a count that is not a literal may be
            // negative, where the BEAM would shift the other way.
            ExprKind::Binary(op @ (BinOp::Shl | BinOp::Shr), a_expr, b_expr) => {
                let f = if *op == BinOp::Shl { "bsl" } else { "bsr" };
                let (a, b) = (self.expr(a_expr, env), self.expr(b_expr, env));
                let v = if matches!(b_expr.kind, ExprKind::Int(_)) {
                    op2(l, f, a, b)
                } else if self.in_guard {
                    // `X bsl (N >= 0 andalso N)`: `X bsl false` fails the guard.
                    op2(l, f, a, op2(l, "andalso", op2(l, ">=", b.clone(), int_lit(l, 0)), b))
                } else {
                    // case {A, N} of {X, C} when C >= 0 -> X bsl C; {_, C} -> erlang:error({negative_shift, C}) end
                    let (x, c) = (var(l, &self.fresh_tmp()), var(l, &self.fresh_tmp()));
                    let err = remote(l, "erlang", "error", &[format!("{{tuple,{l},[{{atom,{l},negative_shift}},{c}]}}")]);
                    format!(
                        "{{'case',{l},{{tuple,{l},[{a},{b}]}},[{{clause,{l},[{{tuple,{l},[{x},{c}]}}],[[{guard}]],[{shift}]}},\
                         {{clause,{l},[{{tuple,{l},[{{var,{l},'_'}},{c}]}}],[],[{err}]}}]}}",
                        guard = op2(l, ">=", c.clone(), int_lit(l, 0)),
                        shift = op2(l, f, x.clone(), c.clone()),
                    )
                };
                if *op == BinOp::Shl && e.ty == Some(Type::Int64) { self.int_check(l, v) } else { v }
            }
            ExprKind::Binary(op @ (BinOp::And | BinOp::Or), a, b) => {
                let (a, b) = (self.expr(a, env), self.expr(b, env));
                op2(l, if *op == BinOp::And { "andalso" } else { "orelse" }, a, b)
            }
            ExprKind::Binary(op, a_expr, b_expr) => {
                let is_float = a_expr.ty == Some(Type::Float);
                let (a, b) = (self.expr(a_expr, env), self.expr(b_expr, env));
                // An `int | float`: the BEAM's `+` takes both; `/` differs, and
                // so does an `int64`, whose range is checked.
                if e.ty.as_ref().is_some_and(crate::typecheck::number_union) {
                    let kind = checked_integers(l, e).or_else(|| (*op == BinOp::Div).then(|| int_lit(l, 0)));
                    if let Some(kind) = kind {
                        let f = match op {
                            BinOp::Add => "add",
                            BinOp::Sub => "sub",
                            BinOp::Mul => "mul",
                            _ => "divide",
                        };
                        return remote(l, NUM_MODULE, f, &[kind, a, b]);
                    }
                }
                let f = match op {
                    BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => compared(*op, a_expr, b_expr),
                    BinOp::Add => "+",
                    BinOp::Sub => "-",
                    BinOp::Mul => "*",
                    BinOp::Div if is_float => "/",
                    BinOp::Div => "div",
                    BinOp::Rem => "rem",
                    BinOp::BitAnd => "band",
                    BinOp::BitOr => "bor",
                    BinOp::BitXor => "bxor",
                    BinOp::And | BinOp::Or | BinOp::Shl | BinOp::Shr => unreachable!(),
                };
                let v = op2(l, f, a, b);
                let can_overflow = matches!(op, BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div);
                if can_overflow && e.ty == Some(Type::Int64) { self.int_check(l, v) } else { v }
            }
            // `gen_server:call(Server, {get, Key}, Timeout)`, or `cast` (gives `ok`).
            ExprKind::ServerCall(recv, _, f, args, timeout) => {
                let server = self.expr(recv, env);
                let mut items = vec![format!("{{atom,{l},{}}}", atom(f))];
                items.extend(args.iter().map(|a| self.expr(a, env)));
                let message = format!("{{tuple,{l},[{}]}}", items.join(","));
                match timeout {
                    Some(t) => {
                        let ExprKind::ServerCall(_, ty, ..) = &e.kind else { unreachable!() };
                        remote(l, &beam_module(ty), "call@", &[server, message, format!("{{integer,{l},{t}}}")])
                    }
                    None => remote(l, "gen_server", "cast", &[server, message]),
                }
            }
            ExprKind::RemoteCall(m, func, args) => {
                // Goes through the callee's public function, so a pure callee may run natively.
                let args: Vec<String> = args.iter().map(|a| self.expr(a, env)).collect();
                let func = if crate::provide::is_call(e) { crate::provide::written(func) } else { func };
                remote(l, &beam_module(m), func, &args)
            }
            ExprKind::Call(name, args) => {
                let args: Vec<String> = args.iter().map(|a| self.expr(a, env)).collect();
                if self.native_only && self.pure_direct.contains(name) {
                    // Only unreachable code calls a wrapperless pure function from
                    // BEAM code (see `native_entries`); there is nothing to call.
                    return remote(l, "erlang", "error", &[format!("{{atom,{l},potion_unreachable}}")]);
                }
                let target = if self.pure && self.via_nif.contains(name) {
                    name.clone()
                } else if self.pure || self.pure_direct.contains(name) {
                    beam_name(name)
                } else {
                    name.clone()
                };
                local(l, &target, &args)
            }
        }
    }

    /// `int64` is 64-bit: evaluates `value` and raises `int_overflow` if it left
    /// the i64 range (the native code raises the same error in the same cases).
    fn int_check(&mut self, l: usize, value: String) -> String {
        if self.in_guard {
            return value;
        }
        let t = var(l, &self.fresh_tmp());
        let within = |lo: i128, hi: i128| {
            format!("[{},{}]", op2(l, ">=", t.clone(), int_lit(l, lo)), op2(l, "=<", t.clone(), int_lit(l, hi)))
        };
        // One clause with two alternative guards (`;`): the first compares against
        // bounds that are BEAM small integers (fast in the JIT); only values beyond
        // 2^59 reach the second, which compares against the real (bignum) i64
        // bounds. A single clause also keeps Dialyzer quiet when it knows the value.
        format!(
            "{{'case',{l},{value},[{{clause,{l},[{t}],[{small},{full}],[{t}]}},\
             {{clause,{l},[{{var,{l},'_'}}],[],[{err}]}}]}}",
            small = within(-(1 << 59), (1 << 59) - 1),
            full = within(i64::MIN as i128, i64::MAX as i128),
            err = remote(l, "erlang", "error", &[format!("{{atom,{l},int_overflow}}")]),
        )
    }
}

#[cfg(test)]
mod tests {
    use crate::compile_to_forms;

    #[test]
    fn remote_call_is_an_erlang_remote_call() {
        let out = crate::compile_sources(
            vec![
                ("Main.potion".into(), "module Main { export function f(): float { return Geometry.area(3.0, 4.0); } }".into()),
                ("Geometry.potion".into(), "module Geometry { export function area(w: float, h: float): float { return w * h; } }".into()),
            ],
            &[],
        )
        .unwrap();
        assert!(
            out[0].forms.contains("{call,1,{remote,1,{atom,1,'Potion.Geometry'},{atom,1,'area'}},[{float,1,3.0},{float,1,4.0}]}"),
            "{}",
            out[0].forms
        );
    }

    #[test]
    fn example_module() {
        let src = "module Sample {\nexport function add(x:int, y:int):int{\nreturn x + y;\n}\n}";
        let forms = compile_to_forms(src).unwrap().forms;
        assert!(forms.starts_with("{attribute,1,file,{\"<input>\",1}}.\n{attribute,1,module,'Potion.Sample'}.\n"), "{forms}");
        assert!(forms.contains("{attribute,1,export,[{'add',2}]}."), "{forms}");
        // `int` is unbounded: a plain BEAM addition, no overflow check. Lines are kept.
        assert!(
            forms.contains("{function,2,'add',2,[{clause,2,[{var,2,'X'},{var,2,'Y'}],[],[{op,3,'+',{var,3,'X'},{var,3,'Y'}}]}]}."),
            "{forms}"
        );
        assert!(forms.contains("{attribute,2,spec,{{'add',2},[{type,2,'fun',[{type,2,product,[{type,2,integer,[]},{type,2,integer,[]}]},{type,2,integer,[]}]}]}}."), "{forms}");
        let forms64 = compile_to_forms("module M { export function add(x: int64, y: int64): int64 { return x + y; } }").unwrap().forms;
        assert!(forms64.contains("{atom,1,int_overflow}"), "{forms64}");
        assert!(forms64.contains("{type,1,range,"), "{forms64}");
    }

    #[test]
    fn private_functions_are_not_exported() {
        let src = "module M { function h(): int { return 1; } export function g(): int { return h(); } }";
        let forms = compile_to_forms(src).unwrap().forms;
        assert!(forms.contains("{attribute,1,export,[{'g',0}]}"), "{forms}");
        assert!(forms.contains("{call,1,{atom,1,'h'},[]}"), "{forms}");
    }

    #[test]
    fn integer_division_uses_div() {
        let src = "module M { export function f(a: int, b: int): int { return a / b; } }";
        assert!(compile_to_forms(src).unwrap().forms.contains("{op,1,'div',"));
    }

    #[test]
    fn assigned_variables_get_distinct_names() {
        let src = "module M { export function f(x: int): int { x = x + 1; x = x * 2; return x; } }";
        let forms = compile_to_forms(src).unwrap().forms;
        assert!(forms.contains("{match,1,{var,1,'X@1'},{op,1,'+',{var,1,'X'},{integer,1,1}}}"), "{forms}");
        assert!(forms.contains("{match,1,{var,1,'X@2'},{op,1,'*',{var,1,'X@1'},{integer,1,2}}}"), "{forms}");
    }

    #[test]
    fn unused_functions_are_left_out() {
        let src = "module M { export function f(): int { return 1; } function dead(): int { return dead2(); } function dead2(): int { return 2; } }";
        let out = compile_to_forms(src).unwrap();
        assert!(!out.forms.contains("'dead"), "{}", out.forms);
        let names: Vec<&str> = out.warnings.iter().map(|w| w.message.as_str()).collect();
        assert!(names[0].contains("`dead` is never used") && names[1].contains("`dead2` is never used"), "{names:?}");
    }

    #[test]
    fn void_function_returns_ok() {
        let src = "module M { export function f(x: int) { if (x > 0) { return; } g(); } function g() { } }";
        let forms = compile_to_forms(src).unwrap().forms;
        assert!(forms.contains("{function,1,'g',0,[{clause,1,[],[],[{atom,1,ok}]}]}"), "{forms}");
        assert!(forms.contains("{attribute,1,spec,{{'f',1},[{type,1,'fun',[{type,1,product,[{type,1,integer,[]}]},{atom,1,ok}]}]}}"), "{forms}");
    }
}

/// The variable that holds the reference a `receive` loop returns when its
/// `after` time (at span `time`) is up.
fn after_ref(time: crate::error::Span) -> String {
    format!("After@{}_{}", time.line, time.col)
}

fn unseen_source(s: &ForSource) -> bool {
    unseen(&s.from) && s.to.as_ref().is_none_or(unseen)
}

/// Whether the sources of a `for` before its first stream must all be
/// evaluated before its first round: a later one calls something.
fn together(f: &For) -> bool {
    let k = f.sources.iter().position(|s| is_stream(&s.from)).unwrap_or(f.sources.len());
    k > 1 && !f.sources[1..k].iter().all(unseen_source)
}

/// Whether computing `e` later (in a `for`) could not be seen: no
/// calls, nothing that can raise. Variables are read as they were before
/// the loop either way.
fn unseen(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Bool(_) | ExprKind::Var(_) | ExprKind::Atom(_) | ExprKind::Str(_) => true,
        ExprKind::List(xs) | ExprKind::Tuple(xs) => xs.iter().all(unseen),
        ExprKind::Field(x, _) => matches!(x.ty, Some(Type::Struct(..))) && unseen(x),
        // `int` arithmetic (a float or `int64` result can overflow and raise).
        ExprKind::Unary(UnOp::Neg, x) => e.ty == Some(Type::Int) && unseen(x),
        ExprKind::Binary(BinOp::Add | BinOp::Sub | BinOp::Mul, a, b) => e.ty == Some(Type::Int) && unseen(a) && unseen(b),
        ExprKind::Binary(BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge, a, b) => unseen(a) && unseen(b),
        ExprKind::Binary(BinOp::Div | BinOp::Rem, a, n) => {
            matches!(e.ty, Some(Type::Int | Type::Int64)) && unseen(a) && matches!(crate::typecheck::literal_value(n), Some(n) if n > 0)
        }
        ExprKind::Unary(UnOp::Not, x) => unseen(x),
        ExprKind::Binary(BinOp::And | BinOp::Or, a, b) => unseen(a) && unseen(b),
        // Bit operations (a shift by a count that is not a literal can raise,
        // and so can an `int64` `<<`).
        ExprKind::Unary(UnOp::BitNot, x) => unseen(x),
        ExprKind::Binary(BinOp::BitAnd | BinOp::BitOr | BinOp::BitXor, a, b) => unseen(a) && unseen(b),
        ExprKind::Binary(op @ (BinOp::Shl | BinOp::Shr), a, n) => {
            matches!(n.kind, ExprKind::Int(_)) && (*op == BinOp::Shr || e.ty == Some(Type::Int)) && unseen(a)
        }
        _ => false,
    }
}

/// Whether `e` gives a `stream<T>`.
fn is_stream(e: &Expr) -> bool {
    matches!(&e.ty, Some(Type::Native(n, _)) if n == "stream")
}
