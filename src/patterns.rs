//! `pattern` declarations: another spelling of a shape.
//!
//! `pattern Circle(r: float) -> (#circle, r);` names the shape `(#circle, r)`.
//! `Circle(2.0)` is the value `(#circle, 2.0)`, `Circle(r)` in a pattern is
//! the pattern `(#circle, r)`, and `Circle(float)` in a type is the type
//! `(#circle, float)`. Every use is replaced by the shape, with what the use
//! gives in place of the parameters, before the type checker runs. The type
//! checker, the check of missing cases and the code generators only see
//! shapes, and a pattern itself compiles to nothing.
//!
//! A name is looked for as a type's is: first the module's own patterns,
//! then `Core`'s (`Ok`, `Error`), which every module knows by their names.
//! Another module's exported pattern is reached through its module,
//! `Shapes.Circle(2.0)`, which is found as a call finds it. As a value or a
//! pattern, a struct or module of that name that the module can see comes
//! before `Core`'s pattern of the name. Several patterns of one name are
//! told apart by their numbers of parameters (`Ok()` and `Ok(value)`).
//!
//! - [`early`], at parse time: the types that use the module's own patterns
//!   or `Core`'s, so that a recursive type can be written with them.
//! - [`expand`], from `resolve::qualified_types`: values, patterns, and the
//!   types left (another module's patterns, another part's of a `partial`
//!   declaration). [`type_shapes`] does the same for the types that other
//!   modules define.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use crate::ast::*;
use crate::error::{CompileError, Span};
use crate::resolve::{candidates_in, upper};

/// A module by its full name (see `resolve::qualified_types`).
type Loader<'a> = &'a dyn Fn(&str) -> Option<Rc<Module>>;

/// Said by a lookup at parse time that needs the other modules: the use
/// is left for [`expand`].
const LATER: &str = "\u{0}later";

/// Whether `t` holds a pattern.
pub fn has_pattern(t: &Type) -> bool {
    match t {
        Type::Pattern(..) => true,
        Type::List(e) | Type::Pid(e) | Type::Server(e) => has_pattern(e),
        Type::Map(k, v) => has_pattern(k) || has_pattern(v),
        Type::Fn(ps, r) => ps.iter().any(has_pattern) || has_pattern(r),
        Type::Tuple(ts) | Type::Union(ts) | Type::Named(_, ts) | Type::Struct(_, ts) | Type::Interface(_, ts) | Type::Native(_, ts) | Type::Rec(_, ts) => {
            ts.iter().any(has_pattern)
        }
        _ => false,
    }
}

/// At parse time: replaces the patterns of the module's types that are its
/// own or `Core`'s (`Ok(User)` is `(#ok, User)`), before type names are
/// resolved (in a `partial` declaration, once its parts are together).
pub fn early(module: &mut Module) -> Result<(), CompileError> {
    let mut any = module.types.iter().any(|d| has_pattern(&d.ty) || d.defaults.iter().flatten().any(has_pattern));
    crate::parser::each_type(module, &mut |t: &mut Type, _: Span, _: &[String]| {
        any |= has_pattern(t);
        Ok(())
    })?;
    if !any {
        return Ok(());
    }
    let finder = Finder::new(None, module);
    crate::parser::each_type(module, &mut |t: &mut Type, span: Span, _: &[String]| finder.early(t, span))?;
    module.types.iter_mut().try_for_each(|d| finder.early_type(d))
}

/// The types of `module` as [`early`] leaves them.
pub fn early_types(module: &Module) -> Result<Vec<TypeDecl>, CompileError> {
    let mut types = module.types.clone();
    if types.iter().any(|d| has_pattern(&d.ty) || d.defaults.iter().flatten().any(has_pattern)) {
        let finder = Finder::new(None, module);
        types.iter_mut().try_for_each(|d| finder.early_type(d))?;
    }
    Ok(types)
}

/// `t`, a type written in module `from`, with each pattern in it replaced by
/// its shape (for the types other modules define).
pub fn type_shapes(from: &Module, t: &Type, modules: Loader) -> Result<Type, String> {
    let finder = Finder::new(Some(modules), from);
    finder.type_of(&finder.me, t, None)
}

/// Checks the module's `pattern` declarations, then replaces every use of a
/// pattern in its values, patterns and types by the pattern's shape.
pub fn expand(module: &mut Module, modules: Loader) -> Result<(), CompileError> {
    check(module)?;
    let finder = Finder::new(Some(modules), module);
    for f in module.functions.iter_mut().chain(module.natives.iter_mut()) {
        for p in f.params.iter_mut() {
            if let Some(d) = &mut p.default {
                finder.expr(d)?;
            }
        }
        finder.stmts(&mut f.body)?;
    }
    for field in module.fields.iter_mut().flatten() {
        if let Some(d) = &mut field.default {
            finder.expr(d)?;
        }
    }
    for f in module.externs.iter_mut().flat_map(|e| e.functions.iter_mut()) {
        if let Some(body) = &mut f.body {
            finder.stmts(body)?;
        }
    }
    for c in module.consts.iter_mut() {
        finder.expr(&mut c.value)?;
    }
    finder.types(module)
}

/// [`expand`] for the values of a module's constants only, which another
/// module uses (see `crate::consts`).
pub fn expand_consts(module: &mut Module, modules: Loader) -> Result<(), CompileError> {
    if module.consts.is_empty() {
        return Ok(());
    }
    let finder = Finder::new(Some(modules), module);
    module.consts.iter_mut().try_for_each(|c| finder.expr(&mut c.value))
}

/// [`expand`] for one function of `home`, which another module computes
/// (see `crate::consts`).
pub fn expand_function(home: &Module, f: &mut Function, modules: Loader) -> Result<(), CompileError> {
    Finder::new(Some(modules), home).stmts(&mut f.body)
}

/// A pattern, with the module that declares it: the names in its shape
/// are looked for there.
struct Found {
    home: Rc<Module>,
    decl: PatternDecl,
}

/// What a use of a pattern gives, which says which of several patterns of
/// one name it means (`Ok()` or `Ok(value)`).
#[derive(Clone, Copy)]
enum Takes {
    /// All its parameters (a value, a type).
    All(usize),
    /// At least so many: a pattern may leave some out.
    UpTo(usize),
    /// None written, as a function value (`List.map(users, Ok)`): the one
    /// with parameters.
    Some,
}

/// The pattern `name` that fits `takes`, else any of the name (whose
/// parameters the error then lists).
fn pattern_named<'a>(patterns: &'a [PatternDecl], name: &str, exported: bool, takes: Takes) -> Option<&'a PatternDecl> {
    let all = || patterns.iter().filter(|p| p.name == name && (p.export || !exported));
    let exact = |n: usize| all().find(|p| p.params.len() == n);
    match takes {
        Takes::All(n) => exact(n),
        Takes::UpTo(n) => exact(n).or_else(|| all().filter(|p| p.params.len() > n).min_by_key(|p| p.params.len())),
        Takes::Some => all().filter(|p| !p.params.is_empty()).min_by_key(|p| p.params.len()),
    }
    .or_else(|| all().max_by_key(|p| p.params.len()))
}

/// `t`, which was given `void` for a parameter: a value that is `void` is
/// left out of its tagged tuple (`Ok(void)`, `(#ok, void)`, is `#ok`). In
/// other tuples it has no place.
pub fn without_void(t: &Type) -> Result<Type, String> {
    let all = |ts: &[Type]| ts.iter().map(without_void).collect::<Result<Vec<_>, _>>();
    Ok(match t {
        Type::Tuple(ts) if ts.contains(&Type::Void) => match ts.as_slice() {
            [tag @ Type::AtomLit(_), Type::Void] => tag.clone(),
            _ => return Err(format!("a tuple cannot hold `void`: this is `{t}`")),
        },
        Type::Tuple(ts) => Type::Tuple(all(ts)?),
        Type::Union(ts) => Type::union(all(ts)?)?,
        Type::List(e) => Type::list(without_void(e)?),
        Type::Map(k, v) => Type::map(without_void(k)?, without_void(v)?),
        Type::Fn(ps, r) => Type::Fn(all(ps)?, Box::new(without_void(r)?)),
        _ => t.clone(),
    })
}

/// Finds patterns, and replaces their uses.
struct Finder<'a> {
    /// The module whose uses are replaced (as it was before).
    me: Rc<Module>,
    /// `None` at parse time: only the module's own patterns and `Core`'s
    /// are known then.
    loader: Option<Loader<'a>>,
    loaded: RefCell<HashMap<String, Option<Rc<Module>>>>,
    core: RefCell<Option<Rc<Module>>>,
    /// The patterns being replaced (`Module.Name`): one that comes back to
    /// itself through another module is an error.
    stack: RefCell<Vec<String>>,
}

impl<'a> Finder<'a> {
    /// For [`early`]: `t` with its patterns replaced, if they are known then.
    fn early(&self, t: &mut Type, span: Span) -> Result<(), CompileError> {
        if !has_pattern(t) {
            return Ok(());
        }
        match self.type_of(&self.me, t, None) {
            Ok(new) => *t = new,
            Err(m) if m == LATER => {}
            Err(m) => return Err(CompileError::new(m, span)),
        }
        Ok(())
    }

    fn early_type(&self, d: &mut TypeDecl) -> Result<(), CompileError> {
        self.early(&mut d.ty, d.span)?;
        d.defaults.iter_mut().flatten().try_for_each(|t| self.early(t, d.span))
    }

    fn new(loader: Option<Loader<'a>>, me: &Module) -> Self {
        Finder { me: Rc::new(me.clone()), loader, loaded: Default::default(), core: Default::default(), stack: Default::default() }
    }

    fn load(&self, name: &str) -> Option<Rc<Module>> {
        let loader = self.loader?;
        if let Some(m) = self.loaded.borrow().get(name) {
            return m.clone();
        }
        let m = loader(name);
        self.loaded.borrow_mut().insert(name.to_string(), m.clone());
        m
    }

    /// `Core`, whose exported patterns every module knows by their names
    /// (as written, at parse time).
    fn core(&self) -> Rc<Module> {
        if let Some(c) = self.core.borrow().as_ref() {
            return c.clone();
        }
        let c = if self.loader.is_some() {
            crate::builtin::core()
        } else {
            crate::builtin::core_as_written()
        };
        *self.core.borrow_mut() = Some(c.clone());
        c
    }

    /// The part of a `partial` declaration a position is in: names written
    /// there see that file's `use` lines only.
    fn file(&self, span: Span) -> Option<u32> {
        (!self.me.parts.is_empty()).then_some(span.file)
    }

    /// Whether `from` sees a module or struct called `name`.
    fn visible(&self, from: &Module, name: &str, file: Option<u32>) -> bool {
        candidates_in(from, name, file).iter().any(|c| *c == from.name || self.load(c).is_some())
    }

    /// The pattern `name` written in `from` (at `file`), or `None` when no
    /// pattern has that name. `value`: as a value or a pattern, where a
    /// struct or module of the name comes before `Core`'s pattern.
    /// `takes`: which of several patterns of the name.
    fn find(&self, from: &Rc<Module>, name: &str, takes: Takes, file: Option<u32>, value: bool) -> Result<Option<Found>, String> {
        let Some((mref, pname)) = name.rsplit_once('.') else {
            if let Some(d) = pattern_named(&from.patterns, name, false, takes) {
                return Ok(Some(Found { home: from.clone(), decl: d.clone() }));
            }
            if from.name == "Core" || (value && self.visible(from, name, file)) {
                return Ok(None);
            }
            let core = self.core();
            let found = pattern_named(&core.patterns, name, true, takes).cloned();
            return Ok(found.map(|decl| Found { home: core.clone(), decl }));
        };
        if !upper(pname) {
            return Ok(None);
        }
        if self.loader.is_none() {
            return Err(LATER.into());
        }
        if value && self.visible(from, name, file) {
            return Ok(None);
        }
        let mut found: Vec<Rc<Module>> = Vec::new();
        for c in candidates_in(from, mref, file) {
            let m = if c == from.name { Some(from.clone()) } else { self.load(&c) };
            if let Some(m) = m.filter(|m| !found.iter().any(|f| f.name == m.name)) {
                found.push(m);
            }
        }
        if let Some(ns) = &from.namespace {
            let local = format!("{ns}.{mref}");
            if let Some(pos) = found.iter().position(|m| m.name == local) {
                found = vec![found.swap_remove(pos)];
            }
        }
        // A module of the program wins over the lib's, as for calls.
        if found.len() > 1 && found.iter().any(|m| !m.lib) {
            found.retain(|m| !m.lib);
        }
        let target = match found.len() {
            0 => return Ok(None),
            1 => found.pop().unwrap(),
            _ => {
                let list: Vec<String> = found.iter().map(|m| format!("module `{}`", m.name)).collect();
                return Err(format!("`{mref}` in `{name}` is ambiguous: it can mean {}; write the full name", list.join(" or ")));
            }
        };
        crate::resolve::note_use(from, &target.name, mref);
        // (Another module sees the exported ones.)
        let own = target.name == from.name;
        let Some(d) = pattern_named(&target.patterns, pname, !own, takes).or_else(|| pattern_named(&target.patterns, pname, false, takes)) else { return Ok(None) };
        if !d.export && target.name != from.name {
            return Err(format!("pattern `{pname}` of module `{}` is not exported (mark it `export pattern`)", target.name));
        }
        Ok(Some(Found { decl: d.clone(), home: target }))
    }

    /// Runs `f` with `found` on the stack of patterns being replaced.
    fn within<T>(&self, found: &Found, f: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
        let key = format!("{}.{}/{}", found.home.name, found.decl.name, found.decl.params.len());
        if self.stack.borrow().contains(&key) {
            return Err(format!("pattern `{}` refers to itself: a pattern stands for a fixed shape", found.decl.name));
        }
        self.stack.borrow_mut().push(key);
        let r = f();
        self.stack.borrow_mut().pop();
        r
    }

    /// A struct's name in `home` as its full name (`User` is `Shop.User`).
    fn qualify(&self, home: &Module, name: &str) -> String {
        for c in candidates_in(home, name, None) {
            if c == home.name || self.load(&c).is_some() {
                return c;
            }
        }
        name.to_string()
    }

    /// The type of parameter `k` of `found`, as its module sees it, unless
    /// it has type parameters (then the use decides it).
    fn param_type(&self, found: &Found, k: usize) -> Result<Option<Type>, String> {
        let t = &found.decl.params[k].ty;
        let mut vars = Vec::new();
        t.vars(&mut vars);
        if !vars.is_empty() || names_param(t, &found.decl.type_params) {
            return Ok(None);
        }
        let Some(loader) = self.loader else { return Ok(Some(t.clone())) };
        crate::resolve::expand_types(&found.home, t, loader).map(Some)
    }

    // Types.

    /// `t`, written in `from`, with each pattern in it replaced by its shape.
    fn type_of(&self, from: &Rc<Module>, t: &Type, file: Option<u32>) -> Result<Type, String> {
        map_patterns(t, &mut |name, args| {
            let found = match self.find(from, name, Takes::All(args.len()), file, false)? {
                Some(f) => f,
                None if self.loader.is_none() => return Err(LATER.into()),
                None => return Err(unknown(name)),
            };
            self.type_shape(&found, args.into_iter().map(|a| (None, a)).collect())
        })
    }

    /// The type `found` stands for, its parameters given by `args`.
    fn type_shape(&self, found: &Found, args: Vec<(Option<String>, Type)>) -> Result<Type, String> {
        let given = all_given(&found.decl, bind(&found.decl, args)?)?;
        let void = given.contains(&Type::Void);
        let map: HashMap<&str, Type> = found.decl.params.iter().map(|p| p.name.as_str()).zip(given).collect();
        let shape = self.within(found, || self.shape_type(found, &found.decl.body, &map))?;
        if void { without_void(&shape) } else { Ok(shape) }
    }

    fn shape_type(&self, found: &Found, e: &Expr, map: &HashMap<&str, Type>) -> Result<Type, String> {
        let not = |what: &str| {
            Err(format!(
                "pattern `{}` cannot be a type: its shape holds {what}, and a type is made of tuples, atoms, the parameters and other patterns",
                found.decl.name
            ))
        };
        match &e.kind {
            ExprKind::Tuple(items) => Ok(Type::Tuple(items.iter().map(|i| self.shape_type(found, i, map)).collect::<Result<_, _>>()?)),
            ExprKind::Atom(a) => Ok(Type::AtomLit(a.clone())),
            ExprKind::Var(p) if map.contains_key(p.as_str()) => Ok(map[p.as_str()].clone()),
            ExprKind::Call(..) | ExprKind::RemoteCall(..) => {
                let (name, args) = call_parts(e).expect("a call");
                let Some(inner) = self.find(&found.home, &name, Takes::All(args.len()), None, false)? else { return not("a struct") };
                let args = args.iter().map(|a| arg(a, |v| self.shape_type(found, v, map))).collect::<Result<Vec<_>, _>>()?;
                self.type_shape(&inner, args)
            }
            _ => not(describe(e)),
        }
    }

    // Values.

    /// The value `found` stands for, its parameters given by `args`, as
    /// written (`first`: a piped value, taken before the others). The
    /// arguments are taken in the order written: when the shape takes them
    /// in another order, those that do something are taken first, each by
    /// a one-arm `match` around the shape.
    fn value(&self, found: &Found, args: Vec<(Option<String>, Expr)>, first: Option<usize>, span: Span) -> Result<Expr, String> {
        let given = all_given_at(&found.decl, bind(&found.decl, args)?)?;
        let mut values: Vec<(usize, Expr)> = Vec::new();
        for (k, (i, v)) in given.into_iter().enumerate() {
            let v = match self.param_type(found, k)? {
                Some(t) => {
                    let at = v.span;
                    Expr::new(ExprKind::Typed(Box::new(v), t), at)
                }
                None => v,
            };
            values.push((i, v));
        }
        let markers: HashMap<&str, Expr> =
            found.decl.params.iter().enumerate().map(|(k, p)| (p.name.as_str(), Expr::new(ExprKind::Var(marker(k)), span))).collect();
        let shape = self.within(found, || self.shape_value(found, &found.decl.body, &markers, span))?;
        // The order the arguments are written in, a piped value first.
        let mut written: Vec<usize> = (0..values.len()).collect();
        written.sort_by_key(|&k| if Some(values[k].0) == first { (0, 0) } else { (1, values[k].0) });
        let acting: Vec<usize> = written.into_iter().filter(|&k| !crate::typecheck::effect_free(&values[k].1)).collect();
        let mut taken_by_shape = Vec::new();
        markers_in(&shape, &mut taken_by_shape);
        taken_by_shape.retain(|k| acting.contains(k));
        let mut subst: Vec<Expr> = values.into_iter().map(|(_, v)| v).collect();
        let mut taken: Vec<(String, Expr)> = Vec::new();
        if taken_by_shape != acting {
            for k in acting {
                let at = subst[k].span;
                let tmp = crate::ast::taken_argument(at, k);
                let v = std::mem::replace(&mut subst[k], Expr::new(ExprKind::Var(tmp.clone()), at));
                taken.push((tmp, v));
            }
        }
        let mut out = shape;
        replace_markers(&mut out, &subst);
        for (tmp, value) in taken.into_iter().rev() {
            let at = value.span;
            let arm = MatchArm { pattern: Pattern::Name(tmp, at), assignable: false, guard: None, body: ArmBody::Expr(out), span: at };
            out = Expr::new(ExprKind::Match(Box::new(value), vec![arm]), span);
        }
        Ok(out)
    }

    /// The shape `e` of `found`, its parameters replaced by `map`.
    fn shape_value(&self, found: &Found, e: &Expr, map: &HashMap<&str, Expr>, span: Span) -> Result<Expr, String> {
        let at = |kind: ExprKind| Expr::new(kind, span);
        let all = |items: &[Expr]| items.iter().map(|i| self.shape_value(found, i, map, span)).collect::<Result<Vec<_>, String>>();
        Ok(match &e.kind {
            ExprKind::Var(p) if map.contains_key(p.as_str()) => map[p.as_str()].clone(),
            ExprKind::Tuple(items) => at(ExprKind::Tuple(all(items)?)),
            ExprKind::List(items) => at(ExprKind::List(all(items)?)),
            ExprKind::ListCons(heads, tail) => at(ExprKind::ListCons(all(heads)?, Box::new(self.shape_value(found, tail, map, span)?))),
            ExprKind::Map(entries) => at(ExprKind::Map(
                entries.iter().map(|(k, v)| Ok((relit(k, span), self.shape_value(found, v, map, span)?))).collect::<Result<_, String>>()?,
            )),
            _ if literal(e) => relit(e, span),
            ExprKind::Call(..) | ExprKind::RemoteCall(..) => {
                let (name, args) = call_parts(e).expect("a call");
                let args = args.iter().map(|a| arg(a, |v| self.shape_value(found, v, map, span))).collect::<Result<Vec<_>, _>>()?;
                match self.find(&found.home, &name, Takes::All(args.len()), None, true)? {
                    Some(inner) => {
                        // Its arguments are parts of this shape: put in as they are.
                        let given = all_given(&inner.decl, bind(&inner.decl, args)?)?;
                        let mut inner_map = HashMap::new();
                        for (k, v) in given.into_iter().enumerate() {
                            let v = match self.param_type(&inner, k)? {
                                Some(t) => at(ExprKind::Typed(Box::new(v), t)),
                                None => v,
                            };
                            inner_map.insert(inner.decl.params[k].name.as_str(), v);
                        }
                        self.within(&inner, || self.shape_value(&inner, &inner.decl.body, &inner_map, span))?
                    }
                    // A struct, by its full name as the pattern's module sees it.
                    None => at(ExprKind::Call(
                        self.qualify(&found.home, &name),
                        args.into_iter()
                            .map(|(n, v)| match n {
                                Some(n) => at(ExprKind::NamedArg(n, Box::new(v))),
                                None => v,
                            })
                            .collect(),
                    )),
                }
            }
            _ => return Err(format!("pattern `{}` cannot be a value: its shape holds {}", found.decl.name, describe(e))),
        })
    }

    /// `found` as a function value: `List.map(users, Ok)`.
    fn function(&self, found: &Found, span: Span) -> Result<Expr, String> {
        let mut params = Vec::new();
        let mut args = Vec::new();
        for (k, p) in found.decl.params.iter().enumerate() {
            // A name the program cannot write: it hides nothing.
            let name = format!("{}@{}", p.name, found.decl.name);
            params.push((name.clone(), self.param_type(found, k)?, span));
            args.push((None, Expr::new(ExprKind::Var(name), span)));
        }
        let value = self.value(found, args, None, span)?;
        let body = vec![Stmt::Return { value: Some(value), span }];
        Ok(Expr::new(ExprKind::Lambda(Box::new(Lambda { params, ret: None, body, expr_body: true })), span))
    }

    // Patterns.

    /// The pattern `found` stands for, its parameters given by `fields`; a
    /// parameter left out is `_`.
    fn pattern(&self, found: &Found, fields: Vec<(Option<String>, Pattern)>, span: Span) -> Result<Pattern, String> {
        let given = bind(&found.decl, fields)?;
        let map: HashMap<&str, Pattern> =
            found.decl.params.iter().zip(given).map(|(p, g)| (p.name.as_str(), g.map(|(_, v)| v).unwrap_or(Pattern::Skip))).collect();
        self.within(found, || self.shape_pattern(found, &found.decl.body, &map, span))
    }

    fn shape_pattern(&self, found: &Found, e: &Expr, map: &HashMap<&str, Pattern>, span: Span) -> Result<Pattern, String> {
        let all = |items: &[Expr]| items.iter().map(|i| self.shape_pattern(found, i, map, span)).collect::<Result<Vec<_>, String>>();
        Ok(match &e.kind {
            ExprKind::Var(p) if map.contains_key(p.as_str()) => map[p.as_str()].clone(),
            ExprKind::Tuple(items) => Pattern::Tuple(all(items)?, span),
            ExprKind::List(items) => Pattern::List(all(items)?, None, span),
            ExprKind::ListCons(heads, tail) => Pattern::List(all(heads)?, Some(Box::new(self.shape_pattern(found, tail, map, span)?)), span),
            ExprKind::Map(entries) => Pattern::Map(
                entries.iter().map(|(k, v)| Ok((relit(k, span), self.shape_pattern(found, v, map, span)?))).collect::<Result<_, String>>()?,
                None,
                span,
            ),
            _ if literal(e) => Pattern::Literal(relit(e, span)),
            ExprKind::Call(..) | ExprKind::RemoteCall(..) => {
                let (name, args) = call_parts(e).expect("a call");
                let args = args.iter().map(|a| arg(a, |v| self.shape_pattern(found, v, map, span))).collect::<Result<Vec<_>, _>>()?;
                match self.find(&found.home, &name, Takes::UpTo(args.len()), None, true)? {
                    Some(inner) => self.pattern(&inner, args, span)?,
                    None => Pattern::Struct(self.qualify(&found.home, &name), args, span),
                }
            }
            _ => return Err(format!("pattern `{}` cannot be a pattern: its shape holds {}", found.decl.name, describe(e))),
        })
    }

    // The module's code.

    fn stmts(&self, body: &mut [Stmt]) -> Result<(), CompileError> {
        body.iter_mut().try_for_each(|s| self.stmt(s))
    }

    fn stmt(&self, s: &mut Stmt) -> Result<(), CompileError> {
        if let Stmt::LetPattern { pattern, .. } | Stmt::IfLet { pattern, .. } | Stmt::While { pattern: Some(pattern), .. } | Stmt::Assert { pattern: Some(pattern), .. } = s {
            self.pat(pattern)?;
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

    fn pat(&self, p: &mut Pattern) -> Result<(), CompileError> {
        for c in p.children_mut() {
            self.pat(c)?;
        }
        if let Pattern::Struct(name, fields, span) = p {
            let span = *span;
            let err = |m: String| CompileError::new(m, span);
            if let Some(found) = self.find(&self.me, name, Takes::UpTo(fields.len()), self.file(span), true).map_err(err)? {
                *p = self.pattern(&found, std::mem::take(fields), span).map_err(err)?;
            }
        }
        Ok(())
    }

    /// An expression (not the blocks in it: see [`Finder::stmt`]).
    fn expr(&self, e: &mut Expr) -> Result<(), CompileError> {
        if self.pipe(e)? {
            return Ok(());
        }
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
            _ => {}
        }
        for c in e.children_mut() {
            self.expr(c)?;
        }
        let span = e.span;
        let file = self.file(span);
        let replaced = match &mut e.kind {
            ExprKind::Call(name, args) if upper(name.rsplit('.').next().unwrap_or(name)) => match self.find(&self.me, name, Takes::All(args.len()), file, true) {
                Ok(Some(found)) => Some(self.value(&found, owned_args(std::mem::take(args)), None, span)),
                Ok(None) => None,
                Err(m) => Some(Err(m)),
            },
            ExprKind::RemoteCall(m, f, args) if upper(f) => match self.find(&self.me, &format!("{m}.{f}"), Takes::All(args.len()), file, true) {
                Ok(Some(found)) => Some(self.value(&found, owned_args(std::mem::take(args)), None, span)),
                Ok(None) => None,
                Err(m) => Some(Err(m)),
            },
            // `List.map(users, Ok)`, `Shapes.Circle` (which `resolve` makes a
            // field of module `Shapes`, as for a supervisor's child).
            ExprKind::Var(n) if upper(n) => self.function_named(n, file, span),
            ExprKind::FnRef(m, f) if upper(f) => self.function_named(&format!("{m}.{f}"), file, span),
            ExprKind::Field(target, f) if upper(f) => match &target.kind {
                ExprKind::Var(m) if upper(m) => self.function_named(&format!("{m}.{f}"), file, span),
                _ => None,
            },
            _ => None,
        };
        if let Some(r) = replaced {
            *e = r.map_err(|m| CompileError::new(m, span))?;
        }
        Ok(())
    }

    fn function_named(&self, name: &str, file: Option<u32>, span: Span) -> Option<Result<Expr, String>> {
        match self.find(&self.me, name, Takes::Some, file, true) {
            Ok(Some(found)) => Some(self.function(&found, span)),
            Ok(None) => None,
            Err(m) => Some(Err(m)),
        }
    }

    /// `user |> Ok()`, `w |> Rect(_, 2.0)`: the piped value goes where `_`
    /// is, or first, and is taken before the other arguments. Whether `e`
    /// was such a pipe.
    fn pipe(&self, e: &mut Expr) -> Result<bool, CompileError> {
        let span = e.span;
        let ExprKind::Pipe(lhs, rhs) = &mut e.kind else { return Ok(false) };
        let rspan = rhs.span;
        let (call, tried) = match &mut rhs.kind {
            ExprKind::Try(inner) => (&mut **inner, true),
            _ => (&mut **rhs, false),
        };
        let cspan = call.span;
        let (name, args) = match &call.kind {
            ExprKind::Call(name, args) if upper(name.rsplit('.').next().unwrap_or(name)) => (name.clone(), args),
            ExprKind::RemoteCall(m, f, args) if upper(f) => (format!("{m}.{f}"), args),
            _ => return Ok(false),
        };
        let err = |m: String| CompileError::new(m, cspan);
        let slot = args.iter().any(|a| match &a.kind {
            ExprKind::NamedArg(_, v) => matches!(v.kind, ExprKind::Placeholder),
            k => matches!(k, ExprKind::Placeholder),
        });
        let takes = Takes::All(args.len() + usize::from(!slot));
        let Some(found) = self.find(&self.me, &name, takes, self.file(cspan), true).map_err(err)? else { return Ok(false) };
        self.expr(lhs)?;
        let (ExprKind::Call(_, args) | ExprKind::RemoteCall(_, _, args)) = &mut call.kind else { unreachable!() };
        for a in args.iter_mut() {
            self.expr(a)?;
        }
        let mut args = owned_args(std::mem::take(args));
        let slots: Vec<usize> = args.iter().enumerate().filter(|(_, (_, v))| matches!(v.kind, ExprKind::Placeholder)).map(|(i, _)| i).collect();
        if slots.len() > 1 {
            return Err(CompileError::new("`_` can appear only once in a piped call", args[slots[1]].1.span));
        }
        let lhs = std::mem::replace(&mut **lhs, Expr::new(ExprKind::Placeholder, span));
        let first = match slots.first() {
            Some(&i) => {
                args[i].1 = lhs;
                i
            }
            None => {
                args.insert(0, (None, lhs));
                0
            }
        };
        let mut out = self.value(&found, args, Some(first), cspan).map_err(err)?;
        if tried {
            out = Expr::new(ExprKind::Try(Box::new(out)), rspan);
        }
        *e = out;
        Ok(true)
    }

    /// The module's types: each pattern in them replaced by its shape.
    fn types(&self, module: &mut Module) -> Result<(), CompileError> {
        let me = self.me.clone();
        let fix = |t: &mut Type, span: Span| -> Result<(), CompileError> {
            if has_pattern(t) {
                *t = self.type_of(&me, t, self.file(span)).and_then(|t| recheck(&t)).map_err(|m| CompileError::new(m, span))?;
            }
            Ok(())
        };
        crate::parser::each_type(module, &mut |t: &mut Type, span: Span, _: &[String]| fix(t, span))?;
        for d in module.types.iter_mut() {
            let span = d.span;
            fix(&mut d.ty, span)?;
            for t in d.defaults.iter_mut().flatten() {
                fix(t, span)?;
            }
        }
        // The definitions of its recursive types.
        for d in &module.types {
            let full = format!("{}.{}", module.name, d.name);
            let Some((params, body)) = recursive_definition(&full, d.params.len()).filter(|_| d.refers_to_itself(&full)) else { continue };
            if has_pattern(&body) {
                let body = lenient(|| self.type_of(&me, &body, None)).map_err(|m| CompileError::new(m, d.span))?;
                finish_recursive(&full, params, body).map_err(|m| CompileError::new(m, d.span))?;
            }
        }
        Ok(())
    }
}

/// The rules of the module's `pattern` declarations: the shape is made of
/// tuples, lists, maps with constant keys, structs, constants, the
/// parameters and other patterns; each parameter is used once; no pattern
/// comes back to itself; no struct of the module has its name.
fn check(module: &Module) -> Result<(), CompileError> {
    for d in &module.patterns {
        if module.private_structs.iter().any(|s| *s == d.name) {
            return Err(CompileError::new(format!("`{}` is both a struct and a pattern of this module: give one of them another name", d.name), d.span));
        }
        let mut uses: HashMap<&str, usize> = d.params.iter().map(|p| (p.name.as_str(), 0)).collect();
        shape_only(&d.body, &mut uses)?;
        for p in &d.params {
            match uses[p.name.as_str()] {
                0 => {
                    return Err(CompileError::new(
                        format!("parameter `{}` is not in the shape: each parameter is used once, so that the pattern can also take a value apart", p.name),
                        p.span,
                    ))
                }
                1 => {}
                _ => {
                    return Err(CompileError::new(
                        format!("parameter `{}` is used twice in the shape: each parameter is used once (to ask two parts to be equal, use a guard)", p.name),
                        p.span,
                    ))
                }
            }
        }
    }
    for d in &module.patterns {
        let mut path = vec![(d.name.clone(), d.params.len())];
        if let Some(through) = cycle(module, &d.body, &mut path) {
            let via = if through.len() > 2 { format!(" (through `{}`)", through[1..through.len() - 1].join("`, `")) } else { String::new() };
            return Err(CompileError::new(format!("pattern `{}` refers to itself{via}: a pattern stands for a fixed shape", d.name), d.span));
        }
    }
    Ok(())
}

fn shape_only(e: &Expr, uses: &mut HashMap<&str, usize>) -> Result<(), CompileError> {
    let not = |what: &str, at: Span| {
        Err(CompileError::new(
            format!("a pattern's shape is made of tuples, lists, maps, structs, constants, its parameters and other patterns: {what} cannot be in it"),
            at,
        ))
    };
    match &e.kind {
        ExprKind::Tuple(items) | ExprKind::List(items) => items.iter().try_for_each(|i| shape_only(i, uses)),
        ExprKind::ListCons(heads, tail) => {
            heads.iter().try_for_each(|i| shape_only(i, uses))?;
            if !matches!(&tail.kind, ExprKind::Var(p) if uses.contains_key(p.as_str())) {
                return Err(CompileError::new("after `...` in a pattern's shape comes one of its parameters: `[first, ...rest]`", tail.span));
            }
            shape_only(tail, uses)
        }
        ExprKind::Map(entries) => {
            for (k, v) in entries {
                if !literal(k) {
                    return Err(CompileError::new("a map in a pattern's shape has constant keys: `{name: n}`, `{\"id\": id}`", k.span));
                }
                shape_only(v, uses)?;
            }
            Ok(())
        }
        _ if literal(e) => Ok(()),
        ExprKind::Var(p) => match uses.get_mut(p.as_str()) {
            Some(n) => {
                *n += 1;
                Ok(())
            }
            None => Err(CompileError::new(format!("unknown name `{p}`: a pattern's shape names only the pattern's parameters"), e.span)),
        },
        ExprKind::Call(name, args) if upper(name.rsplit('.').next().unwrap_or(name)) => args.iter().try_for_each(|a| match &a.kind {
            ExprKind::NamedArg(_, v) => shape_only(v, uses),
            _ => shape_only(a, uses),
        }),
        ExprKind::RemoteCall(_, f, args) if upper(f) => args.iter().try_for_each(|a| match &a.kind {
            ExprKind::NamedArg(_, v) => shape_only(v, uses),
            _ => shape_only(a, uses),
        }),
        ExprKind::Call(..) | ExprKind::RemoteCall(..) | ExprKind::ExternCall(..) | ExprKind::MethodCall(..) | ExprKind::Apply(..) | ExprKind::Pipe(..) => {
            not("a function call", e.span)
        }
        ExprKind::Binary(..) | ExprKind::Unary(..) => not("an operator", e.span),
        ExprKind::Match(..) => not("`match`", e.span),
        ExprKind::Cond(..) => not("`c ? a : b`", e.span),
        ExprKind::Default(..) => not("`??`", e.span),
        ExprKind::Template(_) => not("a string with `${...}`", e.span),
        ExprKind::Lambda(_) => not("a function", e.span),
        ExprKind::MapUpdate(..) | ExprKind::MapMerge(..) => not("a map's `...` (a pattern's map lists its keys)", e.span),
        ExprKind::Field(..) | ExprKind::Index(..) => not("a field or an element of a value", e.span),
        _ => not("this", e.span),
    }
}

/// The patterns of `module` that `e` names, followed while they lead back to
/// `path[0]`: the path from it to itself.
fn cycle(module: &Module, e: &Expr, path: &mut Vec<(String, usize)>) -> Option<Vec<String>> {
    if let ExprKind::Call(name, args) = &e.kind {
        if let Some(d) = pattern_named(&module.patterns, name, false, Takes::All(args.len())) {
            let key = (name.clone(), d.params.len());
            if key == path[0] {
                return Some(path.iter().map(|(n, _)| n.clone()).chain([name.clone()]).collect());
            }
            if !path.contains(&key) {
                path.push(key);
                let found = cycle(module, &d.body, path);
                path.pop();
                if found.is_some() {
                    return found;
                }
            }
        }
    }
    e.children().into_iter().find_map(|c| cycle(module, c, path))
}

/// Each parameter's argument, from those given (positional ones first,
/// then named ones), with where it was written; `None` for one left out.
fn bind<T>(decl: &PatternDecl, args: Vec<(Option<String>, T)>) -> Result<Vec<Option<(usize, T)>>, String> {
    let n = decl.params.len();
    let names = || decl.params.iter().map(|p| format!("`{}`", p.name)).collect::<Vec<_>>().join(", ");
    if args.is_empty() && n > 0 {
        // `Ok()`: maybe the atom.
        let atom = match &decl.body.kind {
            ExprKind::Tuple(items) => match items.first().map(|i| &i.kind) {
                Some(ExprKind::Atom(a)) => format!("; for the atom alone, write `#{}`", atom_text(a)),
                _ => String::new(),
            },
            _ => String::new(),
        };
        return Err(format!("`{}()` leaves out {}: a pattern is used with its parameters{atom}", decl.name, names()));
    }
    let count = args.len();
    let mut out: Vec<Option<(usize, T)>> = (0..n).map(|_| None).collect();
    let mut named = false;
    let mut next = 0;
    for (i, (name, v)) in args.into_iter().enumerate() {
        match name {
            None if named => return Err(format!("positional arguments come before named ones, as in `{}(...)`", decl.name)),
            None => {
                if next >= n {
                    return Err(format!("pattern `{}` takes {n} argument(s) ({}), found {count}", decl.name, names()));
                }
                out[next] = Some((i, v));
                next += 1;
            }
            Some(name) => {
                named = true;
                let Some(k) = decl.params.iter().position(|p| p.name == name) else {
                    return Err(format!("pattern `{}` has no parameter `{name}` (its parameters: {})", decl.name, names()));
                };
                if out[k].is_some() {
                    return Err(format!("`{name}` is given twice"));
                }
                out[k] = Some((i, v));
            }
        }
    }
    Ok(out)
}

/// The arguments of [`bind`] when each parameter needs one (a value, a type).
fn all_given<T>(decl: &PatternDecl, given: Vec<Option<(usize, T)>>) -> Result<Vec<T>, String> {
    all_given_at(decl, given).map(|g| g.into_iter().map(|(_, v)| v).collect())
}

fn all_given_at<T>(decl: &PatternDecl, given: Vec<Option<(usize, T)>>) -> Result<Vec<(usize, T)>, String> {
    let missing: Vec<String> = decl.params.iter().zip(&given).filter(|(_, g)| g.is_none()).map(|(p, _)| format!("`{}`", p.name)).collect();
    if !missing.is_empty() {
        return Err(format!("pattern `{}` needs {} too: a pattern used as a value or a type is given all its parameters", decl.name, missing.join(", ")));
    }
    Ok(given.into_iter().map(|g| g.expect("given")).collect())
}

/// A call's name (`Shapes.Circle` for a remote one) and arguments.
fn call_parts(e: &Expr) -> Option<(String, &[Expr])> {
    match &e.kind {
        ExprKind::Call(name, args) => Some((name.clone(), args)),
        ExprKind::RemoteCall(m, f, args) => Some((format!("{m}.{f}"), args)),
        _ => None,
    }
}

/// The arguments of a call, each with its name if named.
fn owned_args(args: Vec<Expr>) -> Vec<(Option<String>, Expr)> {
    args.into_iter()
        .map(|a| match a.kind {
            ExprKind::NamedArg(n, v) => (Some(n), *v),
            _ => (None, a),
        })
        .collect()
}

/// An argument's name, if named, and `f` of its value.
fn arg<T>(a: &Expr, f: impl FnOnce(&Expr) -> Result<T, String>) -> Result<(Option<String>, T), String> {
    match &a.kind {
        ExprKind::NamedArg(n, v) => Ok((Some(n.clone()), f(v)?)),
        _ => Ok((None, f(a)?)),
    }
}

/// A constant: a number, string, atom or `true`/`false`.
fn literal(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Str(_) | ExprKind::Atom(_) | ExprKind::Bool(_) => true,
        ExprKind::Unary(UnOp::Neg, inner) => matches!(inner.kind, ExprKind::Int(_) | ExprKind::Float(_)),
        _ => false,
    }
}

/// A constant of a shape, at the place of its use.
fn relit(e: &Expr, span: Span) -> Expr {
    let mut e = e.clone();
    e.span = span;
    for c in e.children_mut() {
        c.span = span;
    }
    e
}

/// What a shape holds that a type (or value) cannot.
fn describe(e: &Expr) -> &'static str {
    match &e.kind {
        ExprKind::List(_) | ExprKind::ListCons(..) => "a list",
        ExprKind::Map(_) => "a map",
        ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Unary(..) => "a number",
        ExprKind::Str(_) | ExprKind::Template(_) => "a string",
        ExprKind::Bool(_) => "`true` or `false`",
        ExprKind::Call(..) | ExprKind::RemoteCall(..) => "a struct",
        _ => "something else",
    }
}

/// `pattern X` is not known.
fn unknown(name: &str) -> String {
    match name.rsplit_once('.') {
        Some((m, p)) => format!("unknown pattern `{name}`: no module `{m}` that this module sees exports a pattern `{p}`"),
        None => format!("unknown pattern `{name}`: a pattern is declared as `pattern {name}(...) -> ...;` in this module, or exported by another (`Shapes.{name}(...)`)"),
    }
}

/// Whether `t` names one of `params` by name (not yet resolved).
fn names_param(t: &Type, params: &[String]) -> bool {
    let found = std::cell::Cell::new(false);
    let _ = lenient(|| {
        t.resolve(&|n, a| {
            found.set(found.get() || params.iter().any(|p| p == n));
            Ok(Type::Named(n.to_string(), a))
        })
    });
    found.get()
}

/// The stand-in for parameter `k` while a shape is built.
fn marker(k: usize) -> String {
    format!("\u{1}{k}")
}

fn marker_index(name: &str) -> Option<usize> {
    name.strip_prefix('\u{1}').and_then(|k| k.parse().ok())
}

/// The parameters in `e`, in the order it takes them.
fn markers_in(e: &Expr, out: &mut Vec<usize>) {
    if let ExprKind::Var(n) = &e.kind {
        if let Some(k) = marker_index(n) {
            out.push(k);
        }
    }
    for c in e.children() {
        markers_in(c, out);
    }
}

fn replace_markers(e: &mut Expr, values: &[Expr]) {
    if let ExprKind::Var(n) = &e.kind {
        if let Some(k) = marker_index(n) {
            *e = values[k].clone();
            return;
        }
    }
    for c in e.children_mut() {
        replace_markers(c, values);
    }
}

/// `t` with each pattern in it replaced by `f` of its name and arguments
/// (its arguments first).
fn map_patterns(t: &Type, f: &mut dyn FnMut(&str, Vec<Type>) -> Result<Type, String>) -> Result<Type, String> {
    fn all(ts: &[Type], f: &mut dyn FnMut(&str, Vec<Type>) -> Result<Type, String>) -> Result<Vec<Type>, String> {
        ts.iter().map(|t| map_patterns(t, f)).collect()
    }
    Ok(match t {
        Type::Pattern(n, args) => {
            let args = all(args, f)?;
            f(n, args)?
        }
        Type::List(e) => Type::List(Box::new(map_patterns(e, f)?)),
        Type::Pid(e) => Type::Pid(Box::new(map_patterns(e, f)?)),
        Type::Server(e) => Type::Server(Box::new(map_patterns(e, f)?)),
        Type::Fn(ps, r) => Type::Fn(all(ps, f)?, Box::new(map_patterns(r, f)?)),
        Type::Map(k, v) => Type::Map(Box::new(map_patterns(k, f)?), Box::new(map_patterns(v, f)?)),
        Type::Tuple(ts) => Type::Tuple(all(ts, f)?),
        Type::Union(ts) => Type::Union(all(ts, f)?),
        Type::Named(n, ts) => Type::Named(n.clone(), all(ts, f)?),
        Type::Struct(n, ts) => Type::Struct(n.clone(), all(ts, f)?),
        Type::Interface(n, ts) => Type::Interface(n.clone(), all(ts, f)?),
        Type::Native(n, ts) => Type::Native(n.clone(), all(ts, f)?),
        Type::Rec(n, ts) => Type::Rec(n.clone(), all(ts, f)?),
        t => t.clone(),
    })
}
