//! Postgres's rules for grouped queries: where an aggregate may stand,
//! which columns a grouped `select` may read, and what `order by` and
//! `distinct` may name.
//!
//! Aggregates are followed while expressions are typed: one belongs to the
//! innermost query whose columns it reads, not always to the one it stands
//! in. The columns are then looked at in the finished `select`, with each
//! column written as its table's place in the `from`, so that `u.name` and
//! `name` are the same.

use sqlparser::ast::{
    CastKind, DataType, Distinct, Expr, Function, FunctionArg, FunctionArgExpr, FunctionArgumentClause, FunctionArguments, GroupByExpr, Ident, InTarget,
    NamedWindowExpr, ObjectName, OrderBy, OrderByKind, Query, Select, SelectItem, SelectItemQualifiedWildcardKind, SetExpr, Subscript, AccessExpr, Value, WindowSpec, WindowType,
};
use sqlparser::tokenizer::{Location, Span};

use super::{at, column_name, fail, functions, is_builtin, Checker, Fail, Res, Source, Ty};
use crate::sql::catalog::{ident, object_name, SqlType};

/// What is known of aggregates while a statement is checked. A level is
/// the place of a query's tables in `Checker::scopes` (-1: no query's).
#[derive(Default)]
pub(super) struct Groups {
    /// The clauses being checked that take no aggregate of their level.
    forbidden: Vec<(isize, &'static str)>,
    /// The aggregates whose arguments are being checked, innermost last.
    open: Vec<Open>,
    /// The levels whose query has an aggregate.
    pub(super) seen: Vec<isize>,
    /// The `select` that was done last has an aggregate of its own.
    aggregated: bool,
    /// Columns that a subquery reads of a query around it.
    outer: Vec<Outer>,
}

struct Open {
    /// Where it stands.
    level: isize,
    /// The innermost level whose columns it reads, up to its own.
    reads: Option<isize>,
    /// The aggregates in it, with the level each belongs to.
    inner: Vec<(isize, Location)>,
    /// Not a function declared in `extern sql`, which may be an aggregate.
    sure: bool,
}

struct Outer {
    level: isize,
    key: String,
    name: String,
    at: Location,
}

/// A column a `select` gives: its name, and its expression with its
/// columns resolved (see [`Checker::resolved`]).
struct Out {
    name: String,
    expr: Expr,
}

/// How a resolved column starts; no name in a query does.
const MARK: char = '\u{1}';

fn key_parts(source: usize, name: &str, span: Span) -> Vec<Ident> {
    vec![Ident { value: format!("{MARK}{source}"), quote_style: None, span }, Ident { value: name.to_string(), quote_style: None, span }]
}

fn key(source: usize, name: &str) -> String {
    Expr::CompoundIdentifier(key_parts(source, name, Span::empty())).to_string()
}

fn unnested(e: &Expr) -> &Expr {
    match e {
        Expr::Nested(e) => unnested(e),
        e => e,
    }
}

/// `2` in `order by 2`: a place in the select list.
fn position(e: &Expr) -> Option<&str> {
    match unnested(e) {
        Expr::Value(v) => match &v.value {
            Value::Number(n, _) if n.bytes().all(|b| b.is_ascii_digit()) => Some(n),
            _ => None,
        },
        _ => None,
    }
}

/// The table of a query that column `name` of table `source` stands for: a
/// column merged by `using` is the other side's.
fn merged_into(level: &[Source], source: usize, name: &str) -> usize {
    if level[source].merged.contains(name) {
        level.iter().position(|s| !s.merged.contains(name) && s.columns.iter().any(|c| c.name == name)).unwrap_or(source)
    } else {
        source
    }
}

/// The column (or, as `*`, the whole row) of a query's tables that a name
/// means.
fn own(level: &[Source], table: Option<&str>, name: &str) -> Option<(usize, String)> {
    let has = |s: &Source| s.columns.iter().any(|c| c.name == name);
    if let Some(t) = table {
        let k = level.iter().position(|s| s.name == t)?;
        return Some((merged_into(level, k, name), name.to_string()));
    }
    if let Some(k) = level.iter().position(|s| !s.merged.contains(name) && has(s)) {
        return Some((k, name.to_string()));
    }
    level.iter().position(|s| s.name == name).map(|k| (k, "*".to_string()))
}

/// The table and the name of a column reference.
fn reference(e: &Expr) -> Option<(Option<String>, String, Location)> {
    match e {
        Expr::Identifier(i) => Some((None, ident(i), at(e))),
        Expr::CompoundIdentifier(p) => {
            let name = ident(p.last()?);
            Some((p.len().checked_sub(2).map(|k| ident(&p[k])), name, at(e)))
        }
        _ => None,
    }
}

fn function_name(f: &Function) -> String {
    let name = object_name(&f.name);
    name.strip_prefix("pg_catalog.").unwrap_or(&name).to_string()
}

fn is_aggregate(f: &Function) -> bool {
    f.over.is_none() && (functions::AGGREGATES.contains(&function_name(f).as_str()) || f.filter.is_some() || !f.within_group.is_empty())
}

/// The expressions of a window (not its frame's, which are constants).
fn window_parts(spec: &mut WindowSpec) -> Vec<&mut Expr> {
    spec.partition_by.iter_mut().chain(spec.order_by.iter_mut().map(|o| &mut o.expr)).collect()
}

/// The expressions directly in `e`, of those the checker follows (a
/// subquery is a query of its own, and gives none).
fn parts(e: &mut Expr) -> Vec<&mut Expr> {
    match e {
        Expr::Nested(x)
        | Expr::IsNull(x)
        | Expr::IsNotNull(x)
        | Expr::IsUnknown(x)
        | Expr::IsNotUnknown(x)
        | Expr::IsTrue(x)
        | Expr::IsNotTrue(x)
        | Expr::IsFalse(x)
        | Expr::IsNotFalse(x) => vec![x],
        Expr::Cast { expr, .. }
        | Expr::UnaryOp { expr, .. }
        | Expr::Extract { expr, .. }
        | Expr::Ceil { expr, .. }
        | Expr::Floor { expr, .. }
        | Expr::Collate { expr, .. }
        | Expr::IsJson { expr, .. } => vec![expr],
        Expr::IsDistinctFrom(a, b) | Expr::IsNotDistinctFrom(a, b) => vec![a, b],
        Expr::BinaryOp { left, right, .. } | Expr::AnyOp { left, right, .. } | Expr::AllOp { left, right, .. } => vec![left, right],
        Expr::Like { expr, pattern, .. } | Expr::ILike { expr, pattern, .. } | Expr::SimilarTo { expr, pattern, .. } | Expr::RLike { expr, pattern, .. } => vec![expr, pattern],
        Expr::Between { expr, low, high, .. } => vec![expr, low, high],
        Expr::In { expr, target, .. } => {
            let mut v: Vec<&mut Expr> = vec![expr];
            if let InTarget::List(items) = target {
                v.extend(items.iter_mut());
            }
            v
        }
        Expr::Case { operand, conditions, else_result, .. } => {
            let mut v: Vec<&mut Expr> = operand.iter_mut().map(|x| &mut **x).collect();
            for w in conditions {
                v.push(&mut w.condition);
                v.push(&mut w.result);
            }
            v.extend(else_result.iter_mut().map(|x| &mut **x));
            v
        }
        Expr::Position { expr, r#in } => vec![expr, r#in],
        Expr::Substring { expr, substring_from, substring_for, .. } => {
            let mut v: Vec<&mut Expr> = vec![expr];
            v.extend([substring_from, substring_for].into_iter().flatten().map(|x| &mut **x));
            v
        }
        Expr::Trim { expr, trim_what, trim_characters, .. } => {
            let mut v: Vec<&mut Expr> = vec![expr];
            v.extend(trim_what.iter_mut().map(|x| &mut **x));
            v.extend(trim_characters.iter_mut().flatten());
            v
        }
        Expr::Overlay { expr, overlay_what, overlay_from, overlay_for } => {
            let mut v: Vec<&mut Expr> = vec![expr, overlay_what, overlay_from];
            v.extend(overlay_for.iter_mut().map(|x| &mut **x));
            v
        }
        Expr::AtTimeZone { timestamp, time_zone } => vec![timestamp, time_zone],
        Expr::Array(a) => a.elem.iter_mut().collect(),
        Expr::Tuple(items) => items.iter_mut().collect(),
        Expr::CompoundFieldAccess { root, access_chain } => {
            let mut v: Vec<&mut Expr> = vec![root];
            for a in access_chain {
                match a {
                    AccessExpr::Subscript(Subscript::Index { index }) => v.push(index),
                    AccessExpr::Subscript(Subscript::Slice { lower_bound, upper_bound, .. }) => v.extend([lower_bound, upper_bound].into_iter().flatten()),
                    AccessExpr::Dot(_) => {}
                }
            }
            v
        }
        Expr::Function(f) => {
            let mut v: Vec<&mut Expr> = Vec::new();
            if let FunctionArguments::List(list) = &mut f.args {
                for a in &mut list.args {
                    if let FunctionArg::Unnamed(FunctionArgExpr::Expr(e)) = a {
                        v.push(e);
                    }
                }
                for c in &mut list.clauses {
                    if let FunctionArgumentClause::OrderBy(list) = c {
                        v.extend(list.iter_mut().map(|o| &mut o.expr));
                    }
                }
            }
            v.extend(f.filter.iter_mut().map(|x| &mut **x));
            v.extend(f.within_group.iter_mut().map(|o| &mut o.expr));
            if let Some(WindowType::WindowSpec(spec)) = &mut f.over {
                v.extend(window_parts(spec));
            }
            v
        }
        _ => Vec::new(),
    }
}

fn has_aggregate(e: &mut Expr) -> bool {
    matches!(e, Expr::Function(f) if is_aggregate(f)) || parts(e).into_iter().any(has_aggregate)
}

impl Checker<'_> {
    fn level(&self) -> isize {
        self.scopes.len() as isize - 1
    }

    /// Runs `work` where an aggregate or a window function of the current
    /// query cannot stand (in a `having`, only a window function).
    pub(super) fn without_aggregates<T>(&mut self, word: &'static str, work: impl FnOnce(&mut Self) -> Res<T>) -> Res<T> {
        let level = self.level();
        self.groups.forbidden.push((level, word));
        let result = work(self);
        self.groups.forbidden.pop();
        result
    }

    /// Notes a column that an expression reads: the aggregates around it,
    /// and the query it is of.
    pub(super) fn note_column(&mut self, e: &Expr) {
        let Some((table, name, place)) = reference(e) else { return };
        let Some((level, (source, column))) = self.scopes.iter().enumerate().rev().find_map(|(k, l)| Some((k as isize, own(l, table.as_deref(), &name)?))) else { return };
        for a in self.groups.open.iter_mut().filter(|a| level <= a.level) {
            a.reads = Some(a.reads.map_or(level, |r| r.max(level)));
        }
        if level < self.level() && !self.groups.open.iter().any(|a| a.level >= level) {
            self.groups.outer.push(Outer { level, key: key(source, &column), name, at: place });
        }
    }

    /// Checks a call, and whether it can stand where it does if it is an
    /// aggregate or a window function.
    pub(super) fn function(&mut self, f: &Function, want: Option<&SqlType>) -> Res<Ty> {
        let level = self.level();
        let place = at(&f.name);
        if f.over.is_some() {
            if let Some((_, word)) = self.groups.forbidden.iter().rev().find(|(l, _)| *l == level) {
                return fail(format!("a window function cannot be in `{word}`: give it a name in a subquery, and use that name in the query around it"), place);
            }
            if self.groups.open.iter().any(|a| a.sure && a.level == level) {
                return fail("a window function cannot be in an aggregate", place);
            }
            return self.call(f, want);
        }
        let sure = is_aggregate(f);
        if !sure && !self.may_aggregate(f) {
            return self.call(f, want);
        }
        self.groups.open.push(Open { level, reads: None, inner: Vec::new(), sure });
        let t = self.call(f, want)?;
        let done = self.groups.open.pop().expect("pushed");
        if sure {
            let of = done.reads.unwrap_or(level);
            if let Some((_, inner)) = done.inner.iter().find(|(l, _)| *l == of) {
                return fail("an aggregate cannot be in another one: compute the inner one in a subquery", *inner);
            }
            match self.groups.forbidden.iter().rev().find(|(l, w)| *l == of && *w != "having") {
                Some((_, "where")) => return fail("an aggregate cannot be in a `where`, which picks rows before they are grouped: use `having`", place),
                Some((_, word)) => return fail(format!("an aggregate cannot be in `{word}`"), place),
                None => {}
            }
            self.groups.seen.push(of);
            for a in self.groups.open.iter_mut() {
                a.inner.push((of, place));
            }
        }
        Ok(t)
    }

    /// Whether a function may be an aggregate that the check does not know:
    /// one of `extern sql`.
    fn may_aggregate(&self, f: &Function) -> bool {
        let name = function_name(f);
        !is_builtin(&name) && !self.catalog.functions.contains_key(&name)
    }

    /// `e` with each column of the current query written as its table's
    /// place and its name, and what Postgres reads alike written alike: two
    /// expressions with the same text are the same.
    fn resolved(&self, e: &Expr) -> Expr {
        let mut e = e.clone();
        self.resolve(&mut e);
        e
    }

    fn resolve(&self, e: &mut Expr) {
        if let Expr::Nested(_) = e {
            *e = unnested(e).clone();
        }
        if let Some((table, name, place)) = reference(e) {
            let span = Span::new(place, place);
            let column = self.scopes.last().and_then(|l| own(l, table.as_deref(), &name));
            *e = Expr::CompoundIdentifier(match column {
                Some((source, column)) => key_parts(source, &column, span),
                None => table.into_iter().chain([name]).map(|value| Ident { value, quote_style: None, span }).collect(),
            });
            return;
        }
        match e {
            Expr::Function(f) => f.name = ObjectName::from(vec![Ident::new(function_name(f))]),
            Expr::Cast { kind, data_type, .. } => {
                *kind = CastKind::Cast;
                *data_type = DataType::Custom(ObjectName::from(vec![Ident::new(self.catalog.sql_type(data_type).name())]), Vec::new());
            }
            Expr::Substring { special, shorthand, .. } => (*special, *shorthand) = (false, false),
            _ => {}
        }
        for p in parts(e) {
            self.resolve(p);
        }
    }

    /// The columns a `select` gives, with their expressions.
    fn select_list(&self, s: &Select) -> Vec<Out> {
        let level = self.scopes.last().map(Vec::as_slice).unwrap_or_default();
        let column = |source: usize, name: &str| Out { name: name.to_string(), expr: Expr::CompoundIdentifier(key_parts(merged_into(level, source, name), name, Span::empty())) };
        let mut outs = Vec::new();
        for item in &s.projection {
            match item {
                SelectItem::UnnamedExpr(e) => outs.push(Out { name: column_name(e), expr: self.resolved(e) }),
                SelectItem::ExprWithAlias { expr, alias } => outs.push(Out { name: ident(alias), expr: self.resolved(expr) }),
                SelectItem::Wildcard(w) => {
                    let place = w.wildcard_token.0.span;
                    for (k, source) in level.iter().enumerate() {
                        outs.extend(source.columns.iter().filter(|c| !source.merged.contains(&c.name)).map(|c| placed(column(k, &c.name), place)));
                    }
                }
                SelectItem::QualifiedWildcard(SelectItemQualifiedWildcardKind::ObjectName(n), _) => {
                    let name = n.0.last().and_then(|p| p.as_ident()).map(ident).unwrap_or_default();
                    let start = at(n);
                    if let Some(k) = level.iter().position(|s| s.name == name) {
                        outs.extend(level[k].columns.iter().map(|c| placed(column(k, &c.name), Span::new(start, start))));
                    } else if let Some(source) = self.scopes.iter().rev().flatten().find(|s| s.name == name) {
                        // A table of a query around this one.
                        outs.extend(source.columns.iter().map(|c| Out { name: c.name.clone(), expr: Expr::CompoundIdentifier(vec![Ident::new(name.as_str()), Ident::new(c.name.as_str())]) }));
                    }
                }
                _ => {}
            }
        }
        outs
    }

    /// The end of a `select`, when its other clauses are checked: its
    /// `distinct on` and `order by`, and the columns it reads if it is
    /// grouped. `from`: where in `Groups::outer` its select list starts.
    pub(super) fn select_end(&mut self, s: &Select, order: Option<&OrderBy>, from: usize) -> Res<()> {
        let outs = self.select_list(s);
        let on = match &s.distinct {
            Some(Distinct::On(list)) => self.named_items(list.iter(), &outs, "distinct on")?,
            _ => Vec::new(),
        };
        let order = match order.map(|o| &o.kind) {
            Some(OrderByKind::Expressions(list)) => self.named_items(list.iter().map(|o| &o.expr), &outs, "order by")?,
            _ => Vec::new(),
        };
        match &s.distinct {
            Some(Distinct::Distinct) => {
                let given: Vec<String> = outs.iter().map(|o| o.expr.to_string()).collect();
                if let Some((_, place)) = order.iter().find(|(e, _)| !given.contains(&e.to_string())) {
                    return fail("a `select distinct` is ordered by what it selects: this is not in its select list", *place);
                }
            }
            // The `order by` starts with the expressions of `distinct on`,
            // in any order.
            Some(Distinct::On(_)) => {
                let has = |list: &[(Expr, Location)], e: &Expr| list.iter().any(|(o, _)| o == e);
                let start = order.iter().take_while(|(e, _)| has(&on, e)).count();
                if start < order.len() && !on.iter().all(|(e, _)| has(&order[..start], e)) {
                    return fail("the `order by` of a `select distinct on (...)` starts with the expressions of its `distinct on`", order[start].1);
                }
            }
            _ => {}
        }
        self.group_columns(s, outs, on.into_iter().chain(order).map(|(e, _)| e).collect(), from)
    }

    /// The expressions of an `order by` or a `distinct on`, where a number
    /// or a name alone can mean a column of the select list.
    fn named_items<'e>(&mut self, items: impl Iterator<Item = &'e Expr>, outs: &[Out], word: &str) -> Res<Vec<(Expr, Location)>> {
        let mut found = Vec::new();
        for e in items {
            let named = match unnested(e) {
                Expr::Identifier(i) => outs.iter().find(|o| o.name == ident(i)),
                _ => at_position(e, outs, word)?,
            };
            let expr = match named {
                Some(o) => o.expr.clone(),
                None => {
                    self.expr(e, None)?;
                    self.resolved(e)
                }
            };
            found.push((expr, at(e)));
        }
        Ok(found)
    }

    /// In a grouped query, each column is one of the `group by`, in an
    /// aggregate, or of a table whose primary key is in the `group by`.
    fn group_columns(&mut self, s: &Select, outs: Vec<Out>, more: Vec<Expr>, from: usize) -> Res<()> {
        let level = self.level();
        let GroupByExpr::Expressions(list, _) = &s.group_by else { return Ok(()) };
        let mut groups: Vec<String> = Vec::new();
        let mut items: Vec<&Expr> = list.iter().rev().collect();
        while let Some(item) = items.pop() {
            // `group by (a, b)`.
            if let Expr::Tuple(inner) = unnested(item) {
                items.extend(inner.iter().rev());
                continue;
            }
            let named = match unnested(item) {
                // A table's column wins over an output's name.
                Expr::Identifier(i) if !self.reads(&ident(i)) => outs.iter().find(|o| o.name == ident(i)),
                _ => at_position(item, &outs, "group by")?,
            };
            let mut expr = named.map(|o| o.expr.clone()).unwrap_or_else(|| self.resolved(item));
            if has_aggregate(&mut expr) {
                return fail("an aggregate cannot be in `group by`", at(item));
            }
            groups.push(expr.to_string());
        }
        if list.is_empty() && s.having.is_none() && !self.groups.seen.contains(&level) {
            return Ok(());
        }
        let tables = self.scopes.last().map(Vec::as_slice).unwrap_or_default();
        for (k, source) in tables.iter().enumerate() {
            let known = |c: &String| groups.contains(&key(merged_into(tables, k, c), c));
            if !source.key.is_empty() && source.key.iter().all(known) {
                let all: Vec<String> = source.columns.iter().map(|c| key(k, &c.name)).chain([key(k, "*")]).collect();
                groups.extend(all);
            }
        }
        let mut read: Vec<Expr> = outs.into_iter().map(|o| o.expr).collect();
        read.extend(s.having.iter().map(|h| self.resolved(h)));
        for w in &s.named_window {
            if let NamedWindowExpr::WindowSpec(spec) = &w.1 {
                read.extend(window_parts(&mut spec.clone()).into_iter().map(|e| self.resolved(e)));
            }
        }
        read.extend(more);
        let wrong = read.iter_mut().find_map(|e| self.ungrouped(e, &groups)).or_else(|| {
            self.groups.outer[from..].iter().find(|o| o.level == level && !groups.contains(&o.key)).map(|o| (o.name.clone(), o.at))
        });
        let Some((name, place)) = wrong else { return Ok(()) };
        if list.is_empty() {
            return fail(format!("this query has an aggregate or a `having`, and no `group by`, so it gives one row for all: `{name}` has a value in each row. Add `group by {name}`, or use an aggregate, as in `max({name})`"), place);
        }
        // `f(${a}, x)` in both places is two parameters.
        let hint = if groups.iter().any(|g| g.contains('$')) { ". Two `${...}`s are two parameters, also with one value: to group by an expression of the select list with a `${...}` in it, write its place (`group by 1`) or its name" } else { "" };
        fail(format!("`{name}` is not in the `group by`, and a group can have several values of it: add it there, or use an aggregate, as in `max({name})`{hint}"), place)
    }

    /// Whether a table of the current query has the column.
    pub(super) fn reads(&self, name: &str) -> bool {
        self.scopes.last().into_iter().flatten().any(|s| s.columns.iter().any(|c| c.name == name))
    }

    /// A column that `e` reads outside the groups.
    fn ungrouped(&self, e: &mut Expr, groups: &[String]) -> Option<(String, Location)> {
        if groups.contains(&e.to_string()) {
            return None;
        }
        match e {
            Expr::CompoundIdentifier(p) => {
                let table = p[0].value.strip_prefix(MARK)?;
                let name = match p[1].value.as_str() {
                    "*" => self.scopes.last()?.get(table.parse::<usize>().ok()?)?.name.clone(),
                    n => n.to_string(),
                };
                return Some((name, at(e)));
            }
            Expr::Function(f) if is_aggregate(f) || (f.over.is_none() && self.may_aggregate(f)) => return None,
            _ => {}
        }
        parts(e).into_iter().find_map(|p| self.ungrouped(p, groups))
    }

    /// How many columns of queries around them the subqueries so far read.
    pub(super) fn outer_columns(&self) -> usize {
        self.groups.outer.len()
    }

    /// Whether the subquery that was checked last, `q`, gives a row also
    /// when its tables have none: it has an aggregate and no `group by`,
    /// and nothing that leaves the row out.
    pub(super) fn gives_one_row(&self, q: &Query) -> bool {
        let SetExpr::Select(s) = &*q.body else { return false };
        self.groups.aggregated
            && matches!(&s.group_by, GroupByExpr::Expressions(list, _) if list.is_empty())
            && s.having.is_none()
            && q.limit_clause.is_none()
            && q.fetch.is_none()
            && self.select_list(s).iter_mut().all(|o| !self.may_give_rows(&mut o.expr))
    }

    /// Whether `e` calls a function that may give no row, or several, such
    /// as `unnest`.
    fn may_give_rows(&self, e: &mut Expr) -> bool {
        let rows = match e {
            Expr::Function(f) => {
                let name = function_name(f);
                functions::ROWS.contains(&name.as_str()) || !is_builtin(&name)
            }
            _ => false,
        };
        rows || parts(e).into_iter().any(|p| self.may_give_rows(p))
    }

    /// Forgets what was noted for a `select` that is done, but for the
    /// columns of the queries around it.
    pub(super) fn select_done(&mut self, start: usize) {
        let level = self.level();
        self.groups.aggregated = self.groups.seen.contains(&level);
        self.groups.seen.retain(|l| *l != level);
        let noted = self.groups.outer.split_off(start);
        self.groups.outer.extend(noted.into_iter().filter(|o| o.level < level));
    }
}

fn placed(mut out: Out, span: Span) -> Out {
    if let Expr::CompoundIdentifier(p) = &mut out.expr {
        p.iter_mut().for_each(|i| i.span = span);
    }
    out
}

/// The column of the select list that `2` means, in `order by 2`.
fn at_position<'o>(e: &Expr, outs: &'o [Out], word: &str) -> Res<Option<&'o Out>> {
    let Some(n) = position(e) else { return Ok(None) };
    no_position(n, outs.len(), word, at(e)).map_or(Ok(()), Err)?;
    Ok(n.parse::<usize>().ok().and_then(|k| outs.get(k - 1)))
}

/// The error of `order by 5` in a query of fewer columns.
fn no_position(n: &str, count: usize, word: &str, place: Location) -> Option<Fail> {
    if n.parse::<usize>().is_ok_and(|k| (1..=count).contains(&k)) {
        return None;
    }
    let s = if count == 1 { "" } else { "s" };
    Some(Fail { message: format!("`{word} {n}` is the select list's column {n}, and this query gives {count} column{s}"), at: place })
}

/// Checks `e` of the `order by` of a query of `count` columns that is not a
/// plain `select`, if it is a column's place; whether it is one.
pub(super) fn is_position(e: &Expr, count: usize) -> Res<bool> {
    let Some(n) = position(e) else { return Ok(false) };
    no_position(n, count, "order by", at(e)).map_or(Ok(true), Err)
}
