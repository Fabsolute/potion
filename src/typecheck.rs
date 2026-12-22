//! Static type checking. Annotates every expression with its type.

use std::collections::HashMap;

use crate::ast::*;
use crate::error::{CompileError, Result, Span, Warning};

/// A function's type signature as seen by callers.
#[derive(Debug, Clone)]
pub struct Sig {
    pub params: Vec<Type>,
    pub ret: Type,
    pub pure: bool,
    pub exported: bool,
    /// For a function of an `extern module`: the BEAM module atom and whether
    /// the result is checked at run time.
    pub external: Option<External>,
}

#[derive(Debug, Clone)]
pub struct External {
    pub module: String,
    /// The real function name (differs from the Potion name with `as`).
    pub function: String,
    pub unchecked: bool,
}

/// The functions of one module, by name.
pub type Interface = HashMap<String, Sig>;

/// Interfaces of the other modules a module may call, by module name.
pub type Interfaces = HashMap<String, Interface>;

/// Signatures of every function of a parsed (not necessarily checked) module.
pub fn interface(module: &Module) -> Interface {
    module
        .functions
        .iter()
        .map(|f| {
            let sig = Sig {
                params: f.params.iter().map(|p| p.ty.clone()).collect(),
                ret: f.ret.clone(),
                pure: f.pure,
                exported: f.visibility == Visibility::Export,
                external: None,
            };
            (f.name.clone(), sig)
        })
        .collect()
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

/// Whether an interface is a shared `extern module` (not a Potion module).
fn is_extern_interface(iface: &Interface) -> bool {
    iface.values().any(|s| s.external.is_some())
}

/// Signatures of the functions an `extern module` declares, as other files see
/// them (only `export` functions are exported).
pub fn extern_interface(ext: &ExternModule) -> Interface {
    ext.functions
        .iter()
        .map(|f| {
            let sig = Sig {
                params: f.params.iter().map(|p| p.ty.clone()).collect(),
                ret: f.ret.clone(),
                pure: false,
                exported: f.export,
                external: Some(External { module: ext.beam_name(), function: f.target.clone(), unchecked: f.unchecked }),
            };
            (f.name.clone(), sig)
        })
        .collect()
}

/// Checks the `extern module` declarations of a module and adds them to `others`.
fn add_externs(module: &Module, others: &Interfaces) -> Result<Interfaces> {
    let mut all = others.clone();
    for ext in &module.externs {
        if ext.name == module.name {
            return Err(CompileError::new(
                format!("extern module `{}` has the same name as this module", ext.name),
                ext.span,
            ));
        }
        // A local block adds to a shared extern of the same name (its own
        // declarations win in this file); a Potion module cannot be extended.
        if others.get(&ext.name).is_some_and(|i| !is_extern_interface(i)) {
            return Err(CompileError::new(
                format!("extern module `{}` has the same name as a Potion module", ext.name),
                ext.span,
            ));
        }
        if module.externs.iter().filter(|e| e.name == ext.name).count() > 1 {
            return Err(CompileError::new(format!("extern module `{}` is declared twice", ext.name), ext.span));
        }
        let mut seen = std::collections::HashSet::new();
        for f in &ext.functions {
            if !seen.insert((f.name.as_str(), f.params.len())) {
                return Err(CompileError::new(format!("function `{}` is declared twice", f.name), f.span));
            }
            if ext.functions.iter().filter(|g| g.name == f.name).count() > 1 {
                return Err(CompileError::new(
                    format!("`{}` is declared with two arities; Potion calls need one declaration per name", f.name),
                    f.span,
                ));
            }
            for p in &f.params {
                if p.ty == Type::Void {
                    return Err(CompileError::new(format!("parameter `{}` cannot have type `void`", p.name), p.span));
                }
            }
        }
        // In its own file every declared function is callable.
        let mut local = extern_interface(ext);
        local.values_mut().for_each(|s| s.exported = true);
        all.entry(ext.name.clone()).or_default().extend(local);
    }
    Ok(all)
}

/// Checks a module on its own: calls to other modules are errors.
pub fn check(module: &mut Module) -> Result<()> {
    check_with(module, &Interfaces::new())
}

/// Checks a module that may call the modules in `others`.
pub fn check_with(module: &mut Module, others: &Interfaces) -> Result<()> {
    let mut seen = std::collections::HashSet::new();
    for f in &module.functions {
        if f.name == "module_info" {
            return Err(CompileError::new("`module_info` is reserved by the BEAM", f.span));
        }
        if !seen.insert(f.name.as_str()) {
            return Err(CompileError::new(format!("function `{}` is defined twice", f.name), f.span));
        }
    }
    let sigs = interface(module);
    let all = add_externs(module, others)?;
    let others = &all;

    let module = &mut *module;
    for f in &mut module.functions {
        let mut scopes = Scopes { stack: vec![HashMap::new()] };
        for p in &f.params {
            if scopes.stack[0].contains_key(&p.name) {
                return Err(CompileError::new(format!("duplicate parameter `{}`", p.name), p.span));
            }
            if p.ty == Type::Void {
                return Err(CompileError::new(format!("parameter `{}` cannot have type `void`", p.name), p.span));
            }
            if f.pure {
                pure_type(&f.name, &p.ty, p.span)?;
            }
            scopes.stack[0].insert(p.name.clone(), p.ty.clone());
        }
        if f.pure {
            pure_type(&f.name, &f.ret, f.span)?;
        }
        let ctx = FnCtx { sigs: &sigs, others, module: &module.name, ret: f.ret.clone(), name: &f.name, pure: f.pure };
        let returns = ctx.block(&mut f.body, &mut scopes)?;
        if !returns && f.ret != Type::Void {
            return Err(CompileError::new(
                format!("function `{}` must return a value of type `{}` on every path", f.name, f.ret),
                f.span,
            ));
        }
    }
    Ok(())
}

/// Functions that no exported function can reach: not exported, and only
/// called (if at all) by other such functions. The compiler leaves them out of
/// the output.
pub fn unused_functions(module: &Module) -> Vec<&Function> {
    let by_name: HashMap<&str, &Function> = module.functions.iter().map(|f| (f.name.as_str(), f)).collect();
    let mut reached: std::collections::HashSet<&str> = std::collections::HashSet::new();
    let mut stack: Vec<&Function> =
        module.functions.iter().filter(|f| f.visibility == Visibility::Export).collect();
    while let Some(f) = stack.pop() {
        if !reached.insert(f.name.as_str()) {
            continue;
        }
        let mut calls = Vec::new();
        f.body.iter().for_each(|s| local_calls_stmt(s, &module.name, &mut calls));
        for name in calls {
            if let Some(g) = by_name.get(name.as_str()) {
                stack.push(g);
            }
        }
    }
    module.functions.iter().filter(|f| !reached.contains(f.name.as_str())).collect()
}

/// Warnings for a (parsed or checked) module: unused functions, and declared
/// extern functions that are neither exported nor called in the file.
pub fn warnings(module: &Module) -> Vec<Warning> {
    let mut out: Vec<Warning> = unused_functions(module)
        .into_iter()
        .map(|f| {
            Warning::new(
                format!("function `{}` is never used (it is not exported and no exported function calls it); it is left out of the output", f.name),
                f.span,
            )
        })
        .collect();
    for u in &module.uses {
        if !u.known {
            out.push(Warning::new(format!("`use {}`: no module in the project is in namespace `{}`", u.path, u.path), u.span));
        } else if !u.used {
            out.push(Warning::new(format!("`use {}` is never used", u.path), u.span));
        }
    }
    let mut called: Vec<(String, String)> = Vec::new();
    for f in &module.functions {
        f.body.iter().for_each(|s| extern_calls_stmt(s, &mut called));
    }
    for ext in &module.externs {
        let beam = ext.beam_name();
        for f in ext.functions.iter().filter(|f| !f.export) {
            let used = called.iter().any(|(m, g)| (m == &ext.name && g == &f.name) || (m == &beam && g == &f.target));
            if !used {
                out.push(Warning::new(
                    format!("extern function `{}.{}` is declared but never called in this file", ext.name, f.name),
                    f.span,
                ));
            }
        }
    }
    out
}

/// Every `Module.function` call (Potion name before type checking, BEAM module
/// name after), for the unused-extern warning.
fn extern_calls_stmt(s: &Stmt, out: &mut Vec<(String, String)>) {
    s.exprs().into_iter().for_each(|e| extern_calls_expr(e, out));
    s.blocks().into_iter().flatten().for_each(|s| extern_calls_stmt(s, out));
}

fn extern_calls_expr(e: &Expr, out: &mut Vec<(String, String)>) {
    match &e.kind {
        ExprKind::RemoteCall(m, f, _) => out.push((m.clone(), f.clone())),
        ExprKind::ExternCall(c) => out.push((c.module.clone(), c.function.clone())),
        _ => {}
    }
    e.children().into_iter().for_each(|a| extern_calls_expr(a, out));
}

fn local_calls_stmt(s: &Stmt, module: &str, out: &mut Vec<String>) {
    s.exprs().into_iter().for_each(|e| local_calls_expr(e, module, out));
    s.blocks().into_iter().flatten().for_each(|s| local_calls_stmt(s, module, out));
}

fn local_calls_expr(e: &Expr, module: &str, out: &mut Vec<String>) {
    match &e.kind {
        ExprKind::Call(name, _) => out.push(name.clone()),
        // `Self.f()` before type checking rewrites it to a local call.
        ExprKind::RemoteCall(m, name, _) if m == module => out.push(name.clone()),
        _ => {}
    }
    e.children().into_iter().for_each(|a| local_calls_expr(a, module, out));
}

struct Scopes {
    stack: Vec<HashMap<String, Type>>,
}

impl Scopes {
    fn lookup(&self, name: &str) -> Option<Type> {
        self.stack.iter().rev().find_map(|s| s.get(name).cloned())
    }
}

struct FnCtx<'a> {
    sigs: &'a Interface,
    others: &'a Interfaces,
    module: &'a str,
    ret: Type,
    name: &'a str,
    pure: bool,
}

impl FnCtx<'_> {
    /// Checks a block in a fresh scope. Returns true if it returns on every path.
    fn block(&self, stmts: &mut [Stmt], scopes: &mut Scopes) -> Result<bool> {
        scopes.stack.push(HashMap::new());
        let r = self.stmts(stmts, scopes);
        scopes.stack.pop();
        r
    }

    fn stmts(&self, stmts: &mut [Stmt], scopes: &mut Scopes) -> Result<bool> {
        let mut returned = false;
        for stmt in stmts.iter_mut() {
            if returned {
                return Err(CompileError::new("unreachable code after `return`", stmt.span()));
            }
            returned = self.stmt(stmt, scopes)?;
        }
        Ok(returned)
    }

    fn stmt(&self, stmt: &mut Stmt, scopes: &mut Scopes) -> Result<bool> {
        match stmt {
            Stmt::Let { name, ty, value, .. } => {
                let vt = self.expr(value, scopes)?;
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
                    None if has_unknown(&vt) => {
                        return Err(CompileError::new(
                            format!("cannot infer the type of this empty list or map: write the type, as in `let {name}: list<int> = [];` or `let {name}: map<string, int> = {{}};`"),
                            value.span,
                        ))
                    }
                    None => vt,
                };
                scopes.stack.last_mut().unwrap().insert(name.clone(), vt);
                Ok(false)
            }
            Stmt::LetPattern { pattern, value, .. } => {
                let vt = self.expr(value, scopes)?;
                let mut seen: Vec<&str> = Vec::new();
                for (name, span) in pattern.names() {
                    if seen.contains(&name) {
                        return Err(CompileError::new(format!("`{name}` appears twice in this pattern"), span));
                    }
                    seen.push(name);
                }
                let mut bound = Vec::new();
                self.bind(pattern, &vt, value.span, scopes, &mut bound).map_err(|err| match &value.kind {
                    ExprKind::Map(entries) => shorthand_hint(err, entries),
                    _ => err,
                })?;
                let scope = scopes.stack.last_mut().unwrap();
                for (name, t) in bound {
                    scope.insert(name, t);
                }
                Ok(false)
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
                let vt = self.expr(value, scopes)?;
                if self.ret == Type::Void {
                    return Err(CompileError::new(
                        "a `void` function cannot return a value (use `return;`)",
                        value.span,
                    ));
                }
                coerce(&self.ret, value, &vt)?;
                Ok(true)
            }
            Stmt::If { cond, then_body, else_body, .. } => {
                let ct = self.expr(cond, scopes)?;
                expect_type(&Type::Bool, &ct, cond.span)?;
                let t = self.block(then_body, scopes)?;
                let e = match else_body {
                    Some(body) => self.block(body, scopes)?,
                    None => false,
                };
                Ok(t && e)
            }
            Stmt::Expr { expr, .. } => {
                self.expr(expr, scopes)?;
                Ok(false)
            }
        }
    }

    fn expr(&self, e: &mut Expr, scopes: &Scopes) -> Result<Type> {
        let span = e.span;
        let ty = match &mut e.kind {
            // Integer literals are `int`, except in pure functions, where only
            // `int64` exists.
            ExprKind::Int(text) => {
                if !self.pure {
                    Type::Int
                } else if text.parse::<i64>().is_ok() {
                    Type::Int64
                } else {
                    return Err(CompileError::new(format!("integer literal `{text}` does not fit in `int64`"), span));
                }
            }
            ExprKind::ToFloat(inner) => {
                self.expr(inner, scopes)?;
                Type::Float
            }
            ExprKind::Cast(target, inner) => {
                let from = self.expr(inner, scopes)?;
                if !numeric(target) || !numeric(&from) {
                    return Err(CompileError::new(format!("cannot cast `{from}` to `{target}`"), span));
                }
                target.clone()
            }
            ExprKind::Float(_) => Type::Float,
            ExprKind::Bool(_) => Type::Bool,
            ExprKind::Atom(_) => Type::Atom,
            ExprKind::Str(_) => Type::String,
            ExprKind::List(items) => {
                let elem = self.unify(items.iter_mut().collect(), scopes, "a list")?;
                Type::list(elem)
            }
            ExprKind::Tuple(items) => {
                let mut types = Vec::new();
                for item in items.iter_mut() {
                    let t = self.expr(item, scopes)?;
                    if t == Type::Void {
                        return Err(CompileError::new("a tuple cannot hold a `void` value", item.span));
                    }
                    types.push(t);
                }
                Type::Tuple(types)
            }
            ExprKind::Map(entries) => {
                let (keys, values): (Vec<&mut Expr>, Vec<&mut Expr>) = entries.iter_mut().map(|(k, v)| (k, v)).unzip();
                let k = self.map_keys(keys, scopes)?;
                let v = self.unify(values, scopes, "a map").map_err(|err| shorthand_hint(err, entries))?;
                Type::map(k, v)
            }
            ExprKind::MapUpdate(base, entries) => {
                let bt = self.expr(base, scopes)?;
                let Type::Map(kt, vt) = &bt else {
                    return Err(CompileError::new(format!("`{{...m}}` needs a map, found `{bt}`"), base.span));
                };
                if has_unknown(&bt) {
                    return Err(CompileError::new("cannot update an empty map literal; write the new map instead", base.span));
                }
                for (k, v) in entries.iter_mut() {
                    let t = self.key(k, scopes)?;
                    coerce(kt, k, &t)?;
                    let t = self.expr(v, scopes)?;
                    coerce(vt, v, &t)?;
                }
                bt.clone()
            }
            ExprKind::Field(target, field) => {
                if let ExprKind::Var(name) = &target.kind {
                    if scopes.lookup(name).is_none() {
                        return Err(CompileError::new(
                            format!("unknown variable `{name}` (to call a function of module `{name}`, write `{name}.{field}()`)"),
                            target.span,
                        ));
                    }
                }
                let tt = self.expr(target, scopes)?;
                match &tt {
                    Type::Map(kt, vt) if **kt == Type::Atom => (**vt).clone(),
                    Type::Map(kt, _) if !has_unknown(&tt) => {
                        return Err(CompileError::new(
                            format!("`.{field}` reads the atom key `:{field}`, but this map has `{kt}` keys: write `[\"{field}\"]` for a string key"),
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
                let elem = common_type(&types);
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
                (**vt).clone()
            }
            ExprKind::Var(name) => scopes
                .lookup(name)
                .ok_or_else(|| CompileError::new(format!("unknown variable `{name}`"), span))?,
            ExprKind::Unary(op, inner) => {
                let t = self.expr(inner, scopes)?;
                match op {
                    UnOp::Neg if numeric(&t) => t,
                    UnOp::Not if t == Type::Bool => t,
                    UnOp::Neg => return Err(CompileError::new(format!("cannot negate a `{t}`"), span)),
                    UnOp::Not => {
                        return Err(CompileError::new(format!("`!` expects `bool`, found `{t}`"), span))
                    }
                }
            }
            ExprKind::Binary(op, l, r) => {
                let op = *op;
                let mut lt = self.expr(l, scopes)?;
                let mut rt = self.expr(r, scopes)?;
                let integer = |t: &Type| matches!(t, Type::Int | Type::Int64);
                // Mixed integer/float arithmetic and comparisons work in float.
                let numeric_op = !matches!(op, BinOp::Rem | BinOp::And | BinOp::Or);
                if numeric_op && integer(&lt) && rt == Type::Float {
                    to_float(l);
                    lt = Type::Float;
                } else if numeric_op && lt == Type::Float && integer(&rt) {
                    to_float(r);
                    rt = Type::Float;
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
                // `xs == []`, `t == (:a, 1)`: a literal list, tuple or map takes
                // the other side's type (an empty one, or numbers that convert).
                let literal = |e: &Expr| matches!(e.kind, ExprKind::List(_) | ExprKind::Tuple(_) | ExprKind::Map(_));
                if matches!(op, BinOp::Eq | BinOp::Ne) && lt != rt {
                    if literal(r) && coerce(&lt, r, &rt).is_ok() {
                        rt = lt.clone();
                    } else if literal(l) && coerce(&rt, l, &lt).is_ok() {
                        lt = rt.clone();
                    }
                }
                binary_type(op, &lt, &rt, span)?
            }
            ExprKind::RemoteCall(m, func, args) if m == self.module => {
                // `Self.f()` inside module `Self` is just a local call.
                e.kind = ExprKind::Call(std::mem::take(func), std::mem::take(args));
                return self.expr(e, scopes);
            }
            ExprKind::Call(name, args) => {
                let sig = self
                    .sigs
                    .get(name.as_str())
                    .ok_or_else(|| CompileError::new(format!("unknown function `{name}`"), span))?;
                self.call(name, sig, args, scopes, span)?
            }
            ExprKind::RemoteCall(m, func, args) => {
                let iface = self.others.get(m.as_str()).ok_or_else(|| {
                    CompileError::new(format!("unknown module `{m}` (no `{m}.potion` found)"), span)
                })?;
                let sig = iface
                    .get(func.as_str())
                    .ok_or_else(|| CompileError::new(format!("module `{m}` has no function `{func}`"), span))?;
                if !sig.exported {
                    return Err(CompileError::new(
                        format!("function `{func}` is not exported by module `{m}` (mark it `export`)"),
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
                    });
                }
                ty
            }
            ExprKind::ExternCall(_) => unreachable!("only the type checker creates extern calls"),
        };
        if self.pure {
            pure_type(self.name, &ty, span)?;
        }
        e.ty = Some(ty.clone());
        Ok(ty)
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
        let elem = common_type(&types);
        for (item, t) in items.iter_mut().zip(&types) {
            coerce(&elem, item, t)?;
        }
        Ok(elem)
    }

    /// Binds the names of `pattern` against a value of type `t` (`span` is
    /// the value's, for errors).
    fn bind(&self, pattern: &mut Pattern, t: &Type, span: Span, scopes: &Scopes, out: &mut Vec<(String, Type)>) -> Result<()> {
        match pattern {
            Pattern::Skip => Ok(()),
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
            Pattern::Map(entries, s) => {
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

    /// Map literal keys: like `unify`.
    fn map_keys(&self, keys: Vec<&mut Expr>, scopes: &Scopes) -> Result<Type> {
        let mut keys = keys;
        for k in keys.iter_mut() {
            self.key(k, scopes)?;
        }
        let types: Vec<Type> = keys.iter().map(|k| k.ty.clone().expect("typed")).collect();
        let elem = common_type(&types);
        for (k, t) in keys.iter_mut().zip(&types) {
            coerce(&elem, k, t)?;
        }
        Ok(elem)
    }

    /// Types a map key.
    fn key(&self, k: &mut Expr, scopes: &Scopes) -> Result<Type> {
        let t = self.expr(k, scopes)?;
        if t == Type::Void {
            return Err(CompileError::new("a map key cannot be `void`", k.span));
        }
        Ok(t)
    }

    fn call(&self, name: &str, sig: &Sig, args: &mut [Expr], scopes: &Scopes, span: Span) -> Result<Type> {
        if self.pure && sig.external.is_some() {
            return Err(CompileError::new(
                format!("pure function `{}` cannot call extern function `{name}` (pure functions run natively)", self.name),
                span,
            ));
        }
        if self.pure && !sig.pure {
            return Err(CompileError::new(
                format!("pure function `{}` cannot call non-pure function `{name}`", self.name),
                span,
            ));
        }
        if sig.params.len() != args.len() {
            return Err(CompileError::new(
                format!("`{name}` takes {} argument(s) but {} were given", sig.params.len(), args.len()),
                span,
            ));
        }
        for (arg, pt) in args.iter_mut().zip(&sig.params) {
            let at = self.expr(arg, scopes)?;
            coerce(pt, arg, &at)?;
        }
        Ok(sig.ret.clone())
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

/// See `FnCtx::unify`.
fn common_type(types: &[Type]) -> Type {
    let known: Vec<&Type> = types.iter().filter(|t| !has_unknown(t)).collect();
    if known.is_empty() {
        types.first().cloned().unwrap_or(Type::Void)
    } else if known.iter().all(|t| numeric(t)) && known.iter().any(|t| **t == Type::Float) {
        Type::Float
    } else if known.iter().all(|t| matches!(t, Type::Int | Type::Int64)) && known.iter().any(|t| **t == Type::Int) {
        Type::Int
    } else {
        known[0].clone()
    }
}


fn numeric(t: &Type) -> bool {
    matches!(t, Type::Int | Type::Int64 | Type::Float)
}

/// Whether `t` contains the unknown element type of an empty list literal.
fn has_unknown(t: &Type) -> bool {
    match t {
        Type::List(elem) => **elem == Type::Void || has_unknown(elem),
        Type::Map(k, v) => **k == Type::Void || has_unknown(k) || has_unknown(v),
        Type::Tuple(items) => items.iter().any(has_unknown),
        _ => false,
    }
}

/// Pure functions run natively: only `int64`, `float`, `bool` and `void`.
fn pure_type(name: &str, t: &Type, span: Span) -> Result<()> {
    match t {
        Type::Int => Err(CompileError::new(
            format!("pure function `{name}` cannot use `int`; use `int64` (pure functions run natively on 64-bit integers)"),
            span,
        )),
        Type::Atom | Type::String | Type::List(_) | Type::Tuple(_) | Type::Map(..) => Err(CompileError::new(
            format!("pure function `{name}` cannot use `{t}` yet: pure functions run natively and only support int64, float and bool"),
            span,
        )),
        _ => Ok(()),
    }
}

/// If `e` is an integer literal (or a negated one), types it `int64` and
/// returns true; an integer literal that does not fit is an error. Returns
/// false for anything else.
fn literal_to_int64(e: &mut Expr) -> Result<bool> {
    let text = match &e.kind {
        ExprKind::Int(t) => t.clone(),
        ExprKind::Unary(UnOp::Neg, inner) => match &inner.kind {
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
    if expected == found {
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
    } else if let (Type::Map(wk, wv), Type::Map(..), ExprKind::Map(entries)) = (expected, found, &mut e.kind) {
        for (k, v) in entries.iter_mut() {
            let t = k.ty.clone().expect("typed");
            coerce(wk, k, &t)?;
            let t = v.ty.clone().expect("typed");
            coerce(wv, v, &t)?;
        }
        e.ty = Some(expected.clone());
        Ok(())
    } else {
        expect_type(expected, found, e.span)
    }
}

/// `int64` values are `int` values (same BEAM integers), also inside lists,
/// tuples and maps: `list<int64>` is a `list<int>`.
fn list_widens(expected: &Type, found: &Type) -> bool {
    let fits = |a: &Type, b: &Type| a == b || list_widens(a, b);
    match (expected, found) {
        (Type::Int, Type::Int64) => true,
        (Type::List(a), Type::List(b)) => fits(a, b),
        (Type::Tuple(a), Type::Tuple(b)) => a.len() == b.len() && a.iter().zip(b).all(|(a, b)| fits(a, b)),
        (Type::Map(ak, av), Type::Map(bk, bv)) => fits(ak, bk) && fits(av, bv),
        _ => false,
    }
}

/// Wraps an `int` expression so it evaluates to a `float`.
fn to_float(e: &mut Expr) {
    let span = e.span;
    let inner = std::mem::replace(e, Expr::new(ExprKind::Bool(false), span));
    *e = match inner.kind {
        ExprKind::Int(text) => Expr::new(ExprKind::Float(format!("{text}.0")), span),
        _ => Expr::new(ExprKind::ToFloat(Box::new(inner)), span),
    };
    e.ty = Some(Type::Float);
}

fn expect_type(expected: &Type, found: &Type, span: Span) -> Result<()> {
    if expected == found {
        Ok(())
    } else {
        Err(CompileError::new(format!("type mismatch: expected `{expected}`, found `{found}`"), span))
    }
}

fn binary_type(op: BinOp, lt: &Type, rt: &Type, span: Span) -> Result<Type> {
    use BinOp::*;
    let mismatch = || {
        CompileError::new(format!("operator `{op}` cannot be applied to `{lt}` and `{rt}`"), span)
    };
    let integer = |t: &Type| matches!(t, Type::Int | Type::Int64);
    match op {
        Add | Sub | Mul | Div if lt == rt && numeric(lt) => Ok(lt.clone()),
        Rem if lt == rt && integer(lt) => Ok(lt.clone()),
        Lt | Le | Gt | Ge if lt == rt && numeric(lt) => Ok(Type::Bool),
        Eq | Ne if (lt == rt || list_widens(lt, rt) || list_widens(rt, lt)) && *lt != Type::Void => Ok(Type::Bool),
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
        check_src("module Ahmet { export function add(x:int, y:int):int{ return x + y; } }").unwrap();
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
        let err = check_src("module M { function f(x: int): int { if x > 0 { return 1; } } }").unwrap_err();
        assert!(err.contains("every path"), "{err}");
    }

    #[test]
    fn block_scoping() {
        let err = check_src(
            "module M { function f(x: int): int { if x > 0 { let y = 1; } return y; } }",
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
            "module M { function log(x: int) { if x > 0 { return; } g(x); } function g(x: int): int { return x; } \
             export function main() { log(1); } }",
        )
        .unwrap();
    }

    #[test]
    fn void_misuse_is_rejected() {
        let cases = [
            ("module M { function f() { return 1; } }", "cannot return a value"),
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
        assert!(err.contains("pure function `a` cannot call non-pure function `c`"), "{err}");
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
            ("module Main { pure function f() { Geometry.log(1.0); } }", "cannot call non-pure function `Geometry.log`"),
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
        check_src("module M { function f(x: int64): int64 { if x < 2 { return -1; } return x - 1; } }").unwrap();
        check_src("pure module M { function f(x: int64): int64 { let y = 3; return x * y; } }").unwrap();
        let cases = [
            ("module M { function f(b: int): int64 { return b; } }", "use `(int64)` to convert"),
            ("module M { function f(): int64 { return 123456789012345678901234567890; } }", "does not fit in `int64`"),
            ("module M { pure function f(b: int): int64 { return 1; } }", "cannot use `int`"),
            ("module M { pure function f(): int { return 1; } }", "cannot use `int`"),
            ("module M { pure function f(x: int64): int64 { let b = (int) x; return 1; } }", "cannot use `int`"),
            ("pure module M { function f(): int64 { return 99999999999999999999; } }", "does not fit in `int64`"),
        ];
        for (src, want) in cases {
            let err = check_src(src).unwrap_err();
            assert!(err.contains(want), "{src}: {err}");
        }
    }

    #[test]
    fn atoms_strings_lists() {
        check_src(r#"module M { function f(): atom { return :ok; } function g(): string { return "hi"; }
            function h(): list<int> { return [1, 2, 3]; } function e(): list<string> { return []; }
            function n(): list<list<float>> { return [[1, 2.5], []]; }
            function c(xs: list<int>, a: atom): bool { return xs == [] && a != :error && "a" == "b"; }
            function w(xs: list<int64>): list<int> { return xs; } }"#)
        .unwrap();
        let cases = [
            ("module M { function f(): list<int> { return [1, :a]; } }", "expected `int`, found `atom`"),
            ("module M { function f() { let x = []; } }", "cannot infer the type of this empty list or map"),
            ("module M { function f(): atom { return \"ok\"; } }", "expected `atom`, found `string`"),
            ("module M { function f(x: list<int>): list<float> { return x; } }", "expected `list<float>`, found `list<int>`"),
            ("module M { function f(): bool { return :a < :b; } }", "cannot be applied"),
            ("module M { pure function f(s: string) { } }", "cannot use `string` yet"),
            ("module M { pure function f(): int64 { let x = [1]; return 1; } }", "cannot use `list<int64>` yet"),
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
            ("module M { pure function f(): float { return math.pi(); } }", "cannot call extern function `math.pi`"),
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
        ok("export function f(): (atom, int) { return (:ok, 5); }");
        ok("export function f(): (float, list<int>) { return (1, []); }");
        ok("export function f(): int { let (a, _, (b, c)) = (1, :x, (2, 3)); return a + b + c; }");
        ok("export function f(): map<string, float> { return {\"a\": 1, \"b\": 2.5}; }");
        ok("export function f(): map<float, int> { let m: map<float, int> = {1: 1}; return {...m, 2: 2}; }");
        ok("export function f(): map<atom, float> { let a = {x: 1.5}; let b = {y: 2.5}; return {z: 1, ...a, w: 0, ...b}; }");
        err("export function f(): map<atom, int> { let a = {x: 1}; return {...a, ...{\"y\": 2}}; }", "cannot merge");
        err("export function f(): map<atom, int> { return {...5, a: 1}; }", "needs a map");
        ok("export function f(): float { let m: map<float, float> = {1: 1}; return m[1]; }");
        ok("export function f(): int { let m = {tea: 1}; return m.tea + m[:tea]; }");
        ok("export function f(): bool { return {} == {a: 1} && (1, 2) != (2, 1); }");
        ok("export function f(): bool { let t = (:tea, 2.5); return t == (:tea, 2) && [] == [1.5] && {a: 1.5} != {a: 1}; }");
        ok("export function f(): int { let m = {module: 1, if: 2}; return m.module + m[:if]; }");
        ok("export function f(): map<atom, int> { let a = 1; return {a, b: 2}; }");
        ok("export function f(x: int64): (int,) { return (x,); }");
        ok("export function f(): map<(int, int), list<int>> { return {[(1, 2)]: [3], [(0, 0)]: []}; }");
        err("export function f(): int { let m = {\"tea\": 1}; return m.tea; }", "write `[\"tea\"]`");
        err("export function f(): int { let t = (1, 2); return t[0]; }", "only maps can be indexed");
        err("export function f(): int { let (a, b) = (1, 2, 3); return a; }", "has 2 element(s)");
        err("export function f(): int { let m = {}; return 1; }", "cannot infer the type");
        err("export function f(): int { let m = {a: 1, b: \"x\"}; return 1; }", "expected `int`, found `string`");
        err("export function f(): (int, int) { let a = 1; let b = 2; return {a, b}; }", "for a tuple write `(a, b)`");
        err("export function f(): int { let a = 1; let b = 2; let (x, y) = {a, b}; return x; }", "for a tuple write `(a, b)`");
        ok("export function f(): int { let m = {tea: 1, cake: 2}; let {tea} = m; let {cake: c, tea: t} = m; return tea + c + t; }");
        ok("export function f(): float { let m: map<float, (int, float)> = {1: (2, 3)}; let {1: (a, b)} = m; return b + a; }");
        ok("export function f(k: string): int { let m = {\"x\": {y: 1}}; let {[k]: {y}} = m; return y; }");
        ok("export function f(): int { let ((a, {b}), _) = ((1, {b: 2}), 3); return a + b; }");
        err("export function f(): int { let {a, b} = (1, 2); return a; }", "write `let (a, b) = ...;`");
        ok("export function f(xs: list<int>): int { if (xs == []) { return 0; } let [first, ...rest] = xs; return first + f(rest); }");
        ok("export function f(xs: list<float>): list<float> { return [0, ...xs]; }");
        err("export function f(xs: list<int>): list<float> { return [0.5, ...xs]; }", "expected `list<float>`, found `list<int>`");
        ok("export function f(xs: list<int64>): list<int> { return [...xs, 4, ...[5]]; }");
        ok("export function f(): int { let [(a, {b}), _, ...[(c, _), ..._]] = [(1, {b: 2}), (3, {b: 4}), (5, {b: 6})]; return a + b + c; }");
        err("export function f(xs: list<int>): int { return xs[0]; }", "let [first, ...rest] = xs;");
        err("export function f(xs: list<int>): list<int> { return [...xs, \"a\"]; }", "cannot join a `list<int>` and a `list<string>`");
        err("export function f(): int { let [a] = (1,); return a; }", "needs a list");
        err("export function f(): int { let m = {\"tea\": 1}; let {tea} = m; return tea; }", "expected `string`, found `atom`");
        err("export function f(): int { let {a} = 5; return a; }", "needs a map, found `int`");
        err("export pure function f(): int64 { let t = (1, 2); return 1; }", "cannot use `(int64, int64)`");
        err("export function f(): int { return Math.pi; }", "write `Math.pi()`");
    }
}
