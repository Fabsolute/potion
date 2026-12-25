//! Which `sql"..."` literals of a function are whole queries, and the
//! statements they make.
//!
//! A literal merged into another one is a part: written in the `${...}`
//! itself (`${sql"..."}`, also as `c ? sql"..." : sql"..."` or a `match`
//! of literals), or as the value of a `const` used only in `${...}`s of
//! the same function. Every other literal is a whole query. Each way its
//! parts can be put together (at most [`MAX_VARIANTS`]) is checked as one
//! statement, and all of them give the same columns. A merge the checker
//! cannot follow (a `Sql` parameter, a call, a `let`) is an error, unless
//! the query or one of its parts is `unchecked`, which is not checked.

use std::collections::HashMap;

use sqlparser::tokenizer::Location;

use super::check::{self, Output};
use super::Known;
use crate::ast::{ArmBody, Expr, ExprKind, For, ForBody, MatchArm, Pattern, SqlPiece, Stmt, Type};
use crate::error::{CompileError, Result, Span};

/// The most ways the parts of a query can be put together.
pub const MAX_VARIANTS: usize = 64;

/// What a name is where it is used.
#[derive(Debug, Clone, Copy)]
enum Bind {
    /// A `const` whose value is queries: its index.
    Query(usize),
    /// A parameter of the function.
    Param,
    Other,
}

/// A `const` whose value is queries.
struct Const<'b> {
    value: &'b Expr,
    /// Its uses in `${...}`s, and elsewhere.
    merges: usize,
    others: usize,
    /// The literals of its value.
    literals: Vec<&'b Expr>,
}

/// Where an expression stands.
#[derive(Clone, Copy)]
enum Place {
    Ordinary,
    /// In a `${...}`: what it gives is merged.
    Merged,
    /// In the value of a `const` of queries.
    Owned(usize),
}

/// A piece of a statement: text (and where each of its characters is),
/// or a parameter (its value's type, and its `${`).
#[derive(Clone)]
enum Bit<'b> {
    Text(&'b str, &'b [Span]),
    Param(&'b Type, Span),
}

struct Walk<'b> {
    frames: Vec<HashMap<&'b str, Bind>>,
    consts: Vec<Const<'b>>,
    /// What each name in a `${...}` (or in a `const`'s value) is, by the
    /// address of its expression.
    names: HashMap<*const Expr, Bind>,
    /// The literals that are whole queries.
    roots: Vec<&'b Expr>,
}

/// Checks the whole queries of a function's body against the schema, and
/// gives each its columns (also as the result, by the literal's place).
/// The columns of the literals at `lenient` may have no Potion type: a call
/// that runs the query says which it reads.
pub fn check_function(params: &[&str], body: &mut [Stmt], known: &Known, types: &super::Types, lenient: &std::collections::HashSet<Span>) -> Result<HashMap<Span, Vec<Output>>> {
    let mut columns: HashMap<Span, Vec<Output>> = HashMap::new();
    {
        let mut walk = Walk { frames: vec![params.iter().map(|p| (*p, Bind::Param)).collect()], consts: Vec::new(), names: HashMap::new(), roots: Vec::new() };
        walk.stmts(body);
        let mut roots = std::mem::take(&mut walk.roots);
        for c in &walk.consts {
            if c.others > 0 || c.merges == 0 {
                roots.extend(c.literals.iter().copied());
            }
        }
        roots.sort_by_key(|e| (e.span.file, e.span.line, e.span.col));
        for root in roots {
            if let Some(cols) = walk.check(root, known, types, lenient.contains(&root.span))? {
                columns.insert(root.span, cols);
            }
        }
    }
    if !columns.is_empty() {
        set_columns(body, &columns);
    }
    Ok(columns)
}

impl<'b> Walk<'b> {
    fn bind(&mut self, name: &'b str, b: Bind) {
        self.frames.last_mut().expect("a frame").insert(name, b);
    }

    fn lookup(&self, name: &str) -> Bind {
        self.frames.iter().rev().find_map(|f| f.get(name).copied()).unwrap_or(Bind::Other)
    }

    fn pattern(&mut self, p: &'b Pattern) {
        for (n, _) in p.names() {
            self.bind(n, Bind::Other);
        }
    }

    fn keys(&mut self, p: &'b Pattern) {
        for k in p.keys() {
            self.expr(k, Place::Ordinary);
        }
    }

    fn stmts(&mut self, stmts: &'b [Stmt]) {
        self.frames.push(HashMap::new());
        for s in stmts {
            self.stmt(s);
        }
        self.frames.pop();
    }

    fn stmt(&mut self, s: &'b Stmt) {
        match s {
            Stmt::Let { name, value, constant, .. } => {
                if *constant && self.queries(value) {
                    let id = self.consts.len();
                    self.consts.push(Const { value, merges: 0, others: 0, literals: Vec::new() });
                    self.expr(value, Place::Owned(id));
                    self.bind(name, Bind::Query(id));
                } else {
                    self.expr(value, Place::Ordinary);
                    self.bind(name, Bind::Other);
                }
            }
            Stmt::Assign { value, .. } | Stmt::Expr { expr: value, .. } | Stmt::Return { value: Some(value), .. } => self.expr(value, Place::Ordinary),
            Stmt::LetPattern { pattern, value, else_body, .. } => {
                self.expr(value, Place::Ordinary);
                self.keys(pattern);
                if let Some(b) = else_body {
                    self.stmts(b);
                }
                self.pattern(pattern);
            }
            Stmt::Assert { pattern, value, .. } => {
                self.expr(value, Place::Ordinary);
                if let Some(p) = pattern {
                    self.keys(p);
                    self.pattern(p);
                }
            }
            Stmt::If { cond, then_body, else_body, .. } => {
                self.expr(cond, Place::Ordinary);
                self.stmts(then_body);
                if let Some(b) = else_body {
                    self.stmts(b);
                }
            }
            Stmt::IfLet { pattern, value, then_body, else_body, .. } => {
                self.expr(value, Place::Ordinary);
                self.keys(pattern);
                self.frames.push(HashMap::new());
                self.pattern(pattern);
                self.stmts(then_body);
                self.frames.pop();
                if let Some(b) = else_body {
                    self.stmts(b);
                }
            }
            Stmt::While { pattern, cond, body, init, step, .. } => {
                self.frames.push(HashMap::new());
                for s in init {
                    self.stmt(s);
                }
                self.expr(cond, Place::Ordinary);
                self.frames.push(HashMap::new());
                if let Some(p) = pattern {
                    self.keys(p);
                    self.pattern(p);
                }
                self.stmts(body);
                self.stmts(step);
                self.frames.pop();
                self.frames.pop();
            }
            Stmt::Defer { body, .. } => self.stmts(body),
            Stmt::Return { value: None, .. } | Stmt::Break { .. } | Stmt::Continue { .. } => {}
        }
    }

    /// The value is queries: literals, chosen by `?:` or `match`, or
    /// `const`s of them.
    fn queries(&self, e: &Expr) -> bool {
        match &e.kind {
            ExprKind::Sql(_) => true,
            ExprKind::Cond(_, a, b) => self.queries(a) && self.queries(b),
            ExprKind::Match(_, arms) => {
                let values: Vec<&Expr> = arms.iter().filter_map(|a| if let ArmBody::Expr(x) = &a.body { Some(x) } else { None }).collect();
                !values.is_empty() && values.iter().all(|x| self.queries(x))
            }
            ExprKind::Var(n) => matches!(self.lookup(n), Bind::Query(_)),
            _ => false,
        }
    }

    fn expr(&mut self, e: &'b Expr, place: Place) {
        match (&e.kind, place) {
            (ExprKind::Sql(lit), _) => {
                match place {
                    Place::Ordinary => self.roots.push(e),
                    Place::Owned(id) => self.consts[id].literals.push(e),
                    Place::Merged => {}
                }
                for piece in &lit.pieces {
                    if let SqlPiece::Value { value, merge, .. } = piece {
                        self.expr(value, if *merge { Place::Merged } else { Place::Ordinary });
                    }
                }
            }
            (ExprKind::Var(name), _) => {
                let b = self.lookup(name);
                if let Bind::Query(id) = b {
                    match place {
                        Place::Ordinary => self.consts[id].others += 1,
                        Place::Merged | Place::Owned(_) => self.consts[id].merges += 1,
                    }
                }
                if !matches!(place, Place::Ordinary) {
                    self.names.insert(e as *const Expr, b);
                }
            }
            (ExprKind::Cond(c, a, b), _) => {
                self.expr(c, Place::Ordinary);
                self.expr(a, place);
                self.expr(b, place);
            }
            (ExprKind::Match(value, arms), _) => {
                self.expr(value, Place::Ordinary);
                for arm in arms {
                    self.arm(arm, place);
                }
            }
            (ExprKind::Lambda(l) | ExprKind::SpawnBlock(_, l, _), _) => {
                self.frames.push(HashMap::new());
                for (n, _, _) in &l.params {
                    self.bind(n, Bind::Other);
                }
                self.stmts(&l.body);
                self.frames.pop();
            }
            (ExprKind::For(f), _) => self.each(f),
            _ => {
                for c in e.children() {
                    self.expr(c, Place::Ordinary);
                }
            }
        }
    }

    fn arm(&mut self, arm: &'b MatchArm, place: Place) {
        self.frames.push(HashMap::new());
        self.keys(&arm.pattern);
        self.pattern(&arm.pattern);
        if let Some(g) = &arm.guard {
            self.expr(g, Place::Ordinary);
        }
        match &arm.body {
            ArmBody::Expr(x) => self.expr(x, place),
            ArmBody::Block(b) => self.stmts(b),
        }
        self.frames.pop();
    }

    fn each(&mut self, f: &'b For) {
        self.frames.push(HashMap::new());
        for s in &f.sources {
            self.expr(&s.from, Place::Ordinary);
            if let Some(to) = &s.to {
                self.expr(to, Place::Ordinary);
            }
            self.keys(&s.pattern);
            self.pattern(&s.pattern);
        }
        if let Some(filter) = &f.filter {
            self.expr(filter, Place::Ordinary);
        }
        match &f.body {
            ForBody::List(x) => self.expr(x, Place::Ordinary),
            ForBody::Map(k, v) => {
                self.expr(k, Place::Ordinary);
                self.expr(v, Place::Ordinary);
            }
            ForBody::Each(b) => self.stmts(b),
        }
        self.frames.pop();
    }

    /// The literals a merged value can be; `Err`: it cannot be followed,
    /// what it is and where.
    fn alternatives(&self, e: &'b Expr, out: &mut Vec<&'b Expr>, depth: usize) -> std::result::Result<(), (String, Span)> {
        if depth > 32 {
            return Err(("merged too deep to follow".into(), e.span));
        }
        match &e.kind {
            ExprKind::Sql(_) => {
                out.push(e);
                Ok(())
            }
            ExprKind::Cond(_, a, b) => {
                self.alternatives(a, out, depth + 1)?;
                self.alternatives(b, out, depth + 1)
            }
            ExprKind::Match(_, arms) => {
                let mut any = false;
                for arm in arms {
                    // A block arm leaves the function: it gives no value.
                    if let ArmBody::Expr(x) = &arm.body {
                        any = true;
                        self.alternatives(x, out, depth + 1)?;
                    }
                }
                if any {
                    Ok(())
                } else {
                    Err(("a `match` whose arms give no query".into(), e.span))
                }
            }
            ExprKind::Var(n) => match self.names.get(&(e as *const Expr)) {
                Some(Bind::Query(id)) => self.alternatives(self.consts[*id].value, out, depth + 1),
                Some(Bind::Param) => Err((format!("the parameter `{n}`, whose queries are in the callers"), e.span)),
                _ => Err((format!("`{n}`, which is not a `const` of queries used only in `${{...}}`s"), e.span)),
            },
            ExprKind::Call(..) | ExprKind::RemoteCall(..) | ExprKind::ExternCall(..) | ExprKind::MethodCall(..) | ExprKind::ServerCall(..) => Err(("what a call gives".into(), e.span)),
            _ => Err(("not written in the query".into(), e.span)),
        }
    }

    /// The statements a literal makes, each as its pieces; `None`: a part
    /// is `unchecked`. The first merge that cannot be followed goes in
    /// `lost` (what it is, and where), and gives no pieces.
    fn variants(&self, e: &'b Expr, depth: usize, lost: &mut Option<(String, Span)>) -> Result<Option<Vec<Vec<Bit<'b>>>>> {
        let ExprKind::Sql(lit) = &e.kind else { return Ok(None) };
        if lit.unchecked {
            return Ok(None);
        }
        let mut variants: Vec<Vec<Bit<'b>>> = vec![Vec::new()];
        for piece in &lit.pieces {
            match piece {
                SqlPiece::Text(t, spans) => {
                    for v in variants.iter_mut() {
                        v.push(Bit::Text(t, spans));
                    }
                }
                SqlPiece::Value { value, at, merge: false, .. } => {
                    let Some(ty) = &value.ty else { return Ok(None) };
                    for v in variants.iter_mut() {
                        v.push(Bit::Param(ty, *at));
                    }
                }
                SqlPiece::Value { value, at, merge: true, .. } => {
                    let mut alternatives = Vec::new();
                    if let Err((what, span)) = self.alternatives(value, &mut alternatives, 0) {
                        lost.get_or_insert((what, span));
                        continue;
                    }
                    let mut options: Vec<Vec<Bit<'b>>> = Vec::new();
                    for a in alternatives {
                        match self.variants(a, depth + 1, lost)? {
                            Some(vs) => options.extend(vs),
                            None => return Ok(None),
                        }
                    }
                    if variants.len() * options.len() > MAX_VARIANTS {
                        return Err(CompileError::new(
                            format!("the parts merged into this query can make more than {MAX_VARIANTS} statements, and Potion checks each: split the query, or write it as `unchecked sql\"...\"`"),
                            *at,
                        ));
                    }
                    variants = variants.iter().flat_map(|v| options.iter().map(move |o| v.iter().chain(o.iter()).cloned().collect())).collect();
                }
            }
        }
        Ok(Some(variants))
    }

    /// Checks a whole query, each way its parts can be put together: its
    /// columns (`None`: it is not checked).
    fn check(&self, root: &'b Expr, known: &Known, types: &super::Types, lenient: bool) -> Result<Option<Vec<Output>>> {
        let mut lost = None;
        let Some(variants) = self.variants(root, 0, &mut lost)? else { return Ok(None) };
        if let Some((what, place)) = lost {
            return Err(CompileError::new(
                format!(
                    "Potion cannot tell which statement this query makes, so it cannot check it against the schema: the part merged here is {what}. Write the parts in the query (`${{c ? sql\"...\" : sql\"...\"}}`) or in a `const` used only in `${{...}}`s, or write the query as `unchecked sql\"...\"`, which is not checked"
                ),
                place,
            ));
        }
        let mut columns: Option<Vec<Output>> = None;
        for v in &variants {
            let statement = Statement::new(v);
            let outputs = check::check(&known.catalog, &statement.text, &statement.params, types, lenient)
                .map_err(|f| CompileError::new(f.message, statement.place(f.at, root.span)))?;
            columns = Some(match columns {
                None => outputs,
                Some(before) => same_columns(before, outputs, root.span)?,
            });
        }
        Ok(columns)
    }
}

/// A statement's text (with `$1 `, `$2 `, ... for its parameters), where
/// each of its characters is in the source, and its parameters (the type
/// of each value, and where its `$k` is in the text).
struct Statement {
    text: String,
    chars: Vec<Span>,
    line_starts: Vec<usize>,
    params: Vec<(Type, Location)>,
}

impl Statement {
    fn new(bits: &[Bit]) -> Statement {
        let mut s = Statement { text: String::new(), chars: Vec::new(), line_starts: vec![0], params: Vec::new() };
        let (mut line, mut column) = (1u64, 1u64);
        let mut push = |s: &mut Statement, c: char, at: Span| {
            s.text.push(c);
            s.chars.push(at);
            if c == '\n' {
                s.line_starts.push(s.chars.len());
                line += 1;
                column = 1;
            } else {
                column += 1;
            }
            (line, column)
        };
        let mut here = (1u64, 1u64);
        for bit in bits {
            match bit {
                Bit::Text(t, spans) => {
                    for (c, at) in t.chars().zip(spans.iter()) {
                        here = push(&mut s, c, *at);
                    }
                }
                Bit::Param(ty, open) => {
                    s.params.push(((*ty).clone(), Location { line: here.0, column: here.1 }));
                    let mark = format!("${} ", s.params.len());
                    for c in mark.chars() {
                        here = push(&mut s, c, *open);
                    }
                }
            }
        }
        s
    }

    /// Where a place in the text is in the source.
    fn place(&self, at: Location, fallback: Span) -> Span {
        let start = self.line_starts.get((at.line.max(1) - 1) as usize).copied().unwrap_or(self.chars.len());
        let i = start + at.column.max(1) as usize - 1;
        self.chars.get(i).or(self.chars.last()).copied().unwrap_or(fallback)
    }
}

/// The columns of a query whose parts give two statements: the same
/// names and types (a column is NULL if it is in either).
fn same_columns(a: Vec<Output>, b: Vec<Output>, span: Span) -> Result<Vec<Output>> {
    let names = |cols: &[Output]| cols.iter().map(|c| c.name.as_str()).collect::<Vec<_>>().join(", ");
    if a.len() != b.len() || a.iter().zip(&b).any(|(x, y)| x.name != y.name) {
        return Err(CompileError::new(
            format!("this query gives other columns with other parts merged into it (`{}`, and `{}`): its rows have one shape", names(&a), names(&b)),
            span,
        ));
    }
    let mut out = Vec::new();
    for (x, y) in a.into_iter().zip(b) {
        if x.ty != y.ty {
            return Err(CompileError::new(
                format!("the column `{}` of this query is `{}` with one part merged into it and `{}` with another: its rows have one shape", x.name, x.ty.name(), y.ty.name()),
                span,
            ));
        }
        out.push(Output { null: x.null || y.null, ..x });
    }
    Ok(out)
}

/// Gives each whole query its columns.
fn set_columns(stmts: &mut [Stmt], columns: &HashMap<Span, Vec<Output>>) {
    fn expr(e: &mut Expr, columns: &HashMap<Span, Vec<Output>>) {
        let span = e.span;
        if let ExprKind::Sql(lit) = &mut e.kind {
            if let Some(cols) = columns.get(&span) {
                lit.columns = Some(cols.clone());
            }
        }
        for c in e.children_mut() {
            expr(c, columns);
        }
    }
    for s in stmts.iter_mut() {
        for e in s.exprs_mut() {
            expr(e, columns);
        }
        for b in s.blocks_mut() {
            set_columns(b, columns);
        }
    }
}
