//! Checking one whole SQL statement against the schema.
//!
//! The statement's text has `$1`, `$2`, ... where its `${...}`s are, and
//! each parameter comes with the Potion type of its value. The checker
//! reads the statement with sqlparser and walks it as Postgres would type
//! it: every table, column and function must be known, every parameter
//! gets the SQL type of the place it stands in (and its value must fit
//! that type), and the columns the statement gives come out with their
//! types and whether they can be NULL. What it cannot follow is an error
//! that names `unchecked sql"..."`; where it is unsure whether a column
//! can be NULL, it can.

use std::collections::{HashMap, HashSet};

use sqlparser::ast::{
    self, AccessExpr, Assignment, AssignmentTarget, BinaryOperator, CastKind, ConflictTarget, DataType, Expr, FromTable, Function,
    FunctionArg, FunctionArgExpr, FunctionArguments, GroupByExpr, InTarget, JoinConstraint, JoinOperator, LimitClause, ObjectName, OnConflictAction,
    OnInsert, OrderByKind, Query, Select, SelectItem, SelectItemQualifiedWildcardKind, SetExpr, SetOperator, Spanned, Statement, Subscript,
    TableAlias, TableFactor, TableObject, TableWithJoins, UnaryOperator, UpdateTableFromKind, Value, WindowType,
};
use sqlparser::dialect::PostgreSqlDialect;
use sqlparser::parser::Parser;
use sqlparser::tokenizer::Location;

mod functions;
mod groups;

use super::catalog::{base_name, ident, object_name, parser_error, reword, Catalog, Column, DeclaredFunction, DeclaredType, FunctionRet, Generated, Relation, SqlType, StructForm};
use crate::ast::Type;

/// Whether `name` is one of the Postgres functions the checker knows,
/// which an `extern sql` block cannot declare.
pub fn is_builtin(name: &str) -> bool {
    functions::BUILTINS.contains(&name) || functions::ROWS.contains(&name)
}

/// A column of what a statement gives.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Output {
    pub name: String,
    pub ty: SqlType,
    /// It can be NULL: read as an `Option`.
    pub null: bool,
}

/// Why a statement does not check, and where in its text.
#[derive(Debug, Clone, PartialEq)]
pub struct Fail {
    pub message: String,
    pub at: Location,
}

type Res<T> = Result<T, Fail>;

fn fail<T>(message: impl Into<String>, at: Location) -> Res<T> {
    Err(Fail { message: message.into(), at })
}

/// Where an AST node starts (the start of the text when it has no place).
fn at(node: &impl Spanned) -> Location {
    let s = node.span().start;
    if s.line == 0 {
        Location { line: 1, column: 1 }
    } else {
        s
    }
}

/// Where a name is.
fn at_ident(i: &ast::Ident) -> Location {
    loc(i.span.start)
}

/// A token's place (the start of the text when it has none).
fn loc(l: Location) -> Location {
    if l.line == 0 {
        Location { line: 1, column: 1 }
    } else {
        l
    }
}

/// The type and NULL-ness of an expression.
#[derive(Debug, Clone, PartialEq)]
pub struct Ty {
    pub t: SqlType,
    pub null: bool,
}

impl Ty {
    fn new(t: SqlType, null: bool) -> Ty {
        Ty { t, null }
    }
    fn not_null(t: SqlType) -> Ty {
        Ty { t, null: false }
    }
}

/// A column in scope.
#[derive(Debug, Clone)]
struct Col {
    name: String,
    ty: SqlType,
    null: bool,
}

/// A table (or subquery, or function) in a `from`.
#[derive(Debug, Clone)]
struct Source {
    name: String,
    columns: Vec<Col>,
    /// Its rows may be missing (the far side of an outer join): every
    /// column can be NULL.
    outer: bool,
    /// Columns merged into the other side's by `using` or `natural`: not
    /// found by a bare name.
    merged: HashSet<String>,
    /// Columns a `where` keeps from being NULL.
    narrowed: HashSet<String>,
    /// A table's primary key: grouped by it, a query can read every column.
    key: Vec<String>,
}

impl Source {
    fn col(&self, name: &str) -> Option<Ty> {
        self.columns.iter().find(|c| c.name == name).map(|c| Ty::new(c.ty.clone(), (c.null || self.outer) && !self.narrowed.contains(name)))
    }
}

/// A parameter: the Potion type of its value, and the SQL type its place
/// gives it.
struct Param<'a> {
    potion: &'a Type,
    sql: Option<SqlType>,
    at: Location,
}

struct Checker<'a> {
    catalog: &'a Catalog,
    params: Vec<Param<'a>>,
    types: &'a super::Types<'a>,
    /// The `from`s being checked, innermost last.
    scopes: Vec<Vec<Source>>,
    /// The `with` queries in scope, innermost last.
    ctes: Vec<HashMap<String, Vec<Col>>>,
    /// Views already worked out.
    views: HashMap<String, Vec<Col>>,
    /// The views being worked out (a view that reads itself).
    viewing: Vec<String>,
    /// For each select being checked, innermost last: it has a `group by`
    /// (each group has rows, so an aggregate of values that are not NULL
    /// is not NULL).
    grouped: Vec<bool>,
    /// The aggregates, and what the subqueries read of the queries around
    /// them.
    groups: groups::Groups,
    /// The statement's columns may have no Potion type: only those a call
    /// reads must have one (see `super::read`).
    lenient: bool,
}

const UNCHECKED: &str = "if Postgres takes it, write the query as `unchecked sql\"...\"`";

/// Checks the statement `text`, whose `$k` has a value of Potion type
/// `params[k - 1]`. `lenient`: a column of what it gives may have no
/// Potion type (a call that runs it says what it reads).
pub fn check<'a>(catalog: &'a Catalog, text: &str, params: &'a [(Type, Location)], types: &'a super::Types<'a>, lenient: bool) -> Res<Vec<Output>> {
    let dialect = PostgreSqlDialect {};
    let mut statements = Parser::new(&dialect).try_with_sql(text).and_then(|mut p| p.parse_statements()).map_err(|e| {
        let (message, span) = parser_error(&e, crate::error::Span::new(1, 1));
        Fail {
            message: format!(
                "this SQL does not read as a statement: {}. A part of a query is checked where it is merged, when it is written in the `${{...}}` or in a `const` of the same function used only in `${{...}}`s; for SQL that Postgres takes and Potion cannot read, write `unchecked sql\"...\"`",
                reword(&message)
            ),
            at: Location { line: span.line as u64, column: span.col as u64 },
        }
    })?;
    let start = Location { line: 1, column: 1 };
    if statements.is_empty() {
        return fail("this query is empty", start);
    }
    if statements.len() != 1 {
        let place = statements.get(1).map(at).unwrap_or(start);
        return fail("a query is one statement: write each in a `sql\"...\"` of its own", place);
    }
    let statement = statements.pop().expect("one");
    let mut c = Checker {
        catalog,
        params: params.iter().map(|(t, at)| Param { potion: t, sql: None, at: *at }).collect(),
        types,
        scopes: Vec::new(),
        ctes: Vec::new(),
        views: HashMap::new(),
        viewing: Vec::new(),
        grouped: Vec::new(),
        groups: groups::Groups::default(),
        lenient,
    };
    let outputs = c.statement(&statement)?;
    for (k, p) in c.params.iter().enumerate() {
        if p.sql.is_none() {
            return fail(
                format!("Postgres cannot tell the type of this parameter from where it stands: give it one with a cast, as in `${{...}}::text` or `${{...}}::bigint` (it is `${}` of the query)", k + 1),
                p.at,
            );
        }
    }
    Ok(outputs)
}

/// The Potion type of a SQL type, as text for messages (`None`: it has
/// none yet).
pub fn potion_name(catalog: &Catalog, t: &SqlType) -> Option<String> {
    Some(match t.base() {
        SqlType::SmallInt | SqlType::Integer | SqlType::BigInt => "int".into(),
        SqlType::Real | SqlType::Double => "float".into(),
        SqlType::Numeric | SqlType::Text | SqlType::Uuid | SqlType::Unknown => "string".into(),
        SqlType::Bytea => "bytes".into(),
        SqlType::Bool => "bool".into(),
        SqlType::Date => "Date".into(),
        SqlType::TimestampTz => "DateTime".into(),
        SqlType::Json | SqlType::Jsonb => "Json".into(),
        SqlType::Array(e) => format!("list<{}>", potion_name(catalog, e)?),
        SqlType::Enum(n) => catalog.enums.get(n)?.iter().map(|l| format!("#{l}")).collect::<Vec<_>>().join(" | "),
        SqlType::Other(n) => match catalog.declared_types.get(base_name(n))? {
            DeclaredType::Bytes => "bytes".into(),
            DeclaredType::Text => "string".into(),
        },
        _ => return None,
    })
}

/// Whether a value of Potion type `t` can be a parameter of SQL type
/// `want`; the error is the end of a sentence.
pub fn fits_type(catalog: &Catalog, t: &Type, want: &SqlType, types: &super::Types) -> Result<(), String> {
    let c = Checker { catalog, params: Vec::new(), types, scopes: Vec::new(), ctes: Vec::new(), views: HashMap::new(), viewing: Vec::new(), grouped: Vec::new(), groups: groups::Groups::default(), lenient: false };
    c.fits(t, want)
}

/// Why a SQL type has no Potion type, and what to write instead.
pub fn no_potion_type(t: &SqlType) -> String {
    match t.base() {
        SqlType::Timestamp => "a `timestamp` without a time zone has no Potion type yet: read it as a `timestamptz` (`DateTime`), as in `created at time zone 'UTC'`, or as text, `created::text`".into(),
        SqlType::Time => "a `time` has no Potion type yet: read it as text, as in `starts::text`".into(),
        SqlType::Interval => "an `interval` has no Potion type yet: read it as text (`length::text`) or as seconds, `extract(epoch from length)`".into(),
        SqlType::Record => "a whole row has no Potion type: list its columns, or read it as JSON, `to_jsonb(u)`".into(),
        SqlType::Void => "a `void` function gives nothing to read".into(),
        SqlType::Other(n) => format!(
            "the SQL type `{n}` has no Potion type: read it as text, as in `::text`, or declare it in an `extern sql` block, as in `type {0};` (read as `bytes`) or `type {0} as string;`",
            base_name(n)
        ),
        t => format!("the SQL type `{}` has no Potion type: read it as text, as in `::text`", t.name()),
    }
}

/// Why a parameter cannot be of a SQL type, and what to send instead.
fn no_potion_param(t: &SqlType) -> String {
    match t.base() {
        SqlType::Timestamp => "a `timestamp` without a time zone has no Potion type yet: send a `DateTime`, with a cast, as in `${t}::timestamptz`".into(),
        SqlType::Time => "a `time` has no Potion type yet: send it as text, as in `${t}::text::time`".into(),
        SqlType::Interval => "an `interval` has no Potion type yet: send it as text, as in `${t}::text::interval`, or as seconds, `${seconds} * interval '1 second'`".into(),
        SqlType::Record | SqlType::Void => "no Potion value is one".into(),
        SqlType::Other(n) => format!(
            "the SQL type `{n}` has no Potion type: send it as text, as in `${{v}}::text::{0}`, or declare it in an `extern sql` block, as in `type {0};` (sent as `bytes`) or `type {0} as string;`",
            base_name(n)
        ),
        t => format!("the SQL type `{0}` has no Potion type: send it as text, as in `${{v}}::text::{0}`", t.name()),
    }
}

/// The category of a type, for comparisons.
#[derive(Debug, Clone, PartialEq)]
enum Cat {
    Number,
    Text,
    Uuid,
    Bool,
    Time,
    Interval,
    Json,
    Bytes,
    Array,
    Enum(String),
    Record,
    Unknown,
    Other(String),
}

fn cat(t: &SqlType) -> Cat {
    match t.base() {
        SqlType::SmallInt | SqlType::Integer | SqlType::BigInt | SqlType::Real | SqlType::Double | SqlType::Numeric => Cat::Number,
        SqlType::Text => Cat::Text,
        SqlType::Uuid => Cat::Uuid,
        SqlType::Bool => Cat::Bool,
        SqlType::Date | SqlType::TimestampTz | SqlType::Timestamp => Cat::Time,
        SqlType::Time => Cat::Other("time".into()),
        SqlType::Interval => Cat::Interval,
        SqlType::Json | SqlType::Jsonb => Cat::Json,
        SqlType::Bytea => Cat::Bytes,
        SqlType::Array(_) => Cat::Array,
        SqlType::Enum(n) => Cat::Enum(n.clone()),
        SqlType::Record => Cat::Record,
        SqlType::Unknown => Cat::Unknown,
        SqlType::Other(n) => Cat::Other(base_name(n).to_string()),
        SqlType::Void => Cat::Other("void".into()),
        SqlType::Domain(..) => unreachable!("base"),
    }
}

/// The wider of two numeric types (Postgres's result of `a + b`).
fn wider(a: &SqlType, b: &SqlType) -> SqlType {
    use SqlType::*;
    let rank = |t: &SqlType| match t.base() {
        SmallInt => 0,
        Integer => 1,
        BigInt => 2,
        Numeric => 3,
        Real => 4,
        Double => 5,
        _ => 1,
    };
    match (a.base(), b.base()) {
        // float and numeric: double.
        (Real, Numeric) | (Numeric, Real) => Double,
        _ if rank(a) >= rank(b) => a.base().clone(),
        _ => b.base().clone(),
    }
}

/// The index of parameter `$k` (from 0), if `e` is one.
fn param_index(e: &Expr) -> Option<usize> {
    match e {
        Expr::Value(v) => match &v.value {
            Value::Placeholder(p) => p.trim_start_matches('$').parse::<usize>().ok().filter(|k| *k > 0).map(|k| k - 1),
            _ => None,
        },
        Expr::Nested(e) => param_index(e),
        _ => None,
    }
}

/// How a declaration of `extern sql` writes SQL type `t`: as the Potion
/// type that stands for it, else by its SQL name.
fn declared_name(t: &SqlType) -> String {
    match t.base() {
        SqlType::SmallInt | SqlType::Integer => "int".into(),
        SqlType::Real | SqlType::Double => "float".into(),
        SqlType::Text | SqlType::Unknown => "string".into(),
        SqlType::Bytea => "bytes".into(),
        SqlType::Bool => "bool".into(),
        SqlType::Date => "Date".into(),
        SqlType::TimestampTz => "DateTime".into(),
        SqlType::Jsonb => "Json".into(),
        SqlType::Array(e) => format!("list<{}>", declared_name(e)),
        _ => match t {
            SqlType::Domain(n, _) => n.clone(),
            t => base_name(&t.name()).to_string(),
        },
    }
}

fn is_param(e: &Expr) -> bool {
    match e {
        Expr::Value(v) => matches!(v.value, Value::Placeholder(_)),
        Expr::Nested(e) => is_param(e),
        _ => false,
    }
}

/// An expression's untyped parts (parameters and literals) take their
/// type from the other side.
fn untyped(e: &Expr) -> bool {
    match e {
        Expr::Value(v) => matches!(v.value, Value::Placeholder(_) | Value::Null | Value::SingleQuotedString(_) | Value::DollarQuotedString(_)),
        Expr::Nested(e) => untyped(e),
        // `coalesce(${a}, ${b})`: as untyped as its arguments.
        Expr::Function(f) if matches!(object_name(&f.name).as_str(), "coalesce" | "nullif" | "greatest" | "least") => match &f.args {
            FunctionArguments::List(list) => !list.args.is_empty() && list.args.iter().all(|a| matches!(a, FunctionArg::Unnamed(FunctionArgExpr::Expr(e)) if untyped(e))),
            _ => false,
        },
        Expr::Case { operand: None, conditions, else_result, .. } => conditions.iter().all(|w| untyped(&w.result)) && else_result.as_deref().is_none_or(untyped),
        _ => false,
    }
}

/// The name Postgres gives a column of a select list without `as`.
fn column_name(e: &Expr) -> String {
    match e {
        Expr::Identifier(i) => ident(i),
        Expr::CompoundIdentifier(parts) => parts.last().map(ident).unwrap_or_default(),
        Expr::Function(f) => f.name.0.last().map(|p| match p.as_ident() {
            Some(i) => ident(i),
            None => p.to_string(),
        }).unwrap_or_default(),
        Expr::Cast { expr, data_type, .. } => match column_name(expr).as_str() {
            "?column?" => type_column_name(data_type),
            n => n.to_string(),
        },
        Expr::Nested(e) | Expr::Collate { expr: e, .. } => column_name(e),
        Expr::Case { .. } => "case".into(),
        Expr::Exists { .. } => "exists".into(),
        Expr::Array(_) => "array".into(),
        Expr::Extract { .. } => "extract".into(),
        Expr::Position { .. } => "position".into(),
        Expr::Substring { .. } => "substring".into(),
        Expr::Trim { .. } => "btrim".into(),
        Expr::Ceil { .. } => "ceil".into(),
        Expr::Floor { .. } => "floor".into(),
        Expr::AtTimeZone { .. } => "timezone".into(),
        Expr::Interval(_) => "interval".into(),
        Expr::TypedString(t) => type_column_name(&t.data_type),
        Expr::Subquery(q) => match &*q.body {
            SetExpr::Select(s) => match s.projection.first() {
                Some(SelectItem::ExprWithAlias { alias, .. }) => ident(alias),
                Some(SelectItem::UnnamedExpr(e)) => column_name(e),
                _ => "?column?".into(),
            },
            _ => "?column?".into(),
        },
        _ => "?column?".into(),
    }
}

/// Postgres's own name of a type, the name of a cast's column.
fn type_column_name(t: &DataType) -> String {
    let s = t.to_string().to_lowercase();
    match s.as_str() {
        "int" | "integer" | "int4" => "int4".into(),
        "bigint" | "int8" => "int8".into(),
        "smallint" | "int2" => "int2".into(),
        "boolean" | "bool" => "bool".into(),
        "double precision" | "float8" => "float8".into(),
        "real" | "float4" => "float4".into(),
        s if s.starts_with("varchar") || s.starts_with("character varying") => "varchar".into(),
        s if s.starts_with("numeric") || s.starts_with("decimal") => "numeric".into(),
        "timestamp with time zone" => "timestamptz".into(),
        s => s.to_string(),
    }
}

/// The edit distance of two names, for "did you mean".
fn distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut prev = row[0];
        row[0] = i + 1;
        for j in 0..b.len() {
            let cur = row[j + 1];
            row[j + 1] = if ca == b[j] { prev } else { 1 + prev.min(row[j]).min(row[j + 1]) };
            prev = cur;
        }
    }
    row[b.len()]
}

fn did_you_mean<'n>(name: &str, names: impl Iterator<Item = &'n str>) -> String {
    let best = names.map(|n| (distance(name, n), n)).filter(|(d, n)| *d <= 2.max(n.len() / 3)).min();
    match best {
        Some((_, n)) => format!(" (did you mean `{n}`?)"),
        None => String::new(),
    }
}

impl<'a> Checker<'a> {
    fn statement(&mut self, s: &Statement) -> Res<Vec<Output>> {
        let cols = match s {
            Statement::Query(q) => self.query(q, true)?,
            Statement::Insert(i) => self.insert(i)?,
            Statement::Update(u) => self.update(u)?,
            Statement::Delete(d) => self.delete(d)?,
            Statement::Truncate(t) => {
                for name in &t.table_names {
                    self.table(&name.name)?;
                }
                Vec::new()
            }
            other => {
                return fail(
                    "a query is a `select`, `insert`, `update`, `delete`, `with` or `values`: write other statements in the schema's files, or as `unchecked sql\"...\"`",
                    at(other),
                )
            }
        };
        Ok(cols.into_iter().map(|c| Output { name: c.name, ty: c.ty, null: c.null }).collect())
    }

    /// The outputs of the statement, each with a Potion type.
    fn outputs(&self, cols: Vec<(Col, Location)>) -> Res<Vec<Col>> {
        let mut out = Vec::new();
        for (c, place) in cols {
            let ty = if c.ty == SqlType::Unknown { SqlType::Text } else { c.ty };
            if !self.lenient && potion_name(self.catalog, &ty).is_none() {
                return fail(format!("the column `{}` cannot be read: {}", c.name, no_potion_type(&ty)), place);
            }
            out.push(Col { name: c.name, ty, null: c.null });
        }
        Ok(out)
    }

    // ---- Parameters.

    /// Gives parameter `$k` the type its place wants, if its value fits.
    fn param(&mut self, name: &str, want: Option<&SqlType>, place: Location) -> Res<Ty> {
        let k: usize = name.trim_start_matches('$').parse().unwrap_or(0);
        if k == 0 || k > self.params.len() {
            return fail(format!("a parameter is written as `${{value}}`: `{name}` in the text is not one"), place);
        }
        let potion = self.params[k - 1].potion;
        let (inner, null) = match super::option_inner(potion) {
            Some(inner) => (inner, true),
            None => (potion, false),
        };
        let Some(want) = want.filter(|t| **t != SqlType::Unknown) else {
            return Ok(Ty::new(self.params[k - 1].sql.clone().unwrap_or(SqlType::Unknown), null));
        };
        if let Err(m) = self.fits(inner, want) {
            let sent = match self.sql_raw(inner) {
                Some(raw) => format!(", which goes in as `{raw}` (its `to_sql`)"),
                None => String::new(),
            };
            return fail(format!("this parameter is `{potion}`{sent}, and here the query wants `{}`{m}", want.name()), self.params[k - 1].at);
        }
        self.params[k - 1].sql = Some(want.clone());
        Ok(Ty::new(want.clone(), null))
    }

    /// `Raw` of a struct that implements `SqlValue<Raw>` (or of a
    /// `SqlValue<Raw>` value): it goes in as its `to_sql` gives it.
    fn sql_raw(&self, t: &Type) -> Option<Type> {
        match t {
            Type::Struct(n, _) if n == "Date" || n == "DateTime" => None,
            _ => (self.types.sql_raw)(t),
        }
    }

    /// Whether a value of Potion type `t` can be a parameter of SQL type
    /// `want`; the error is the end of a sentence.
    fn fits(&self, t: &Type, want: &SqlType) -> Result<(), String> {
        // A type with structs declared for it in `extern sql` (`type
        // geometry(Point) as Point;`) takes those, and its own form.
        if let Some(forms) = self.catalog.struct_forms(want) {
            match t {
                Type::Struct(n, _) if n != "Date" && n != "DateTime" => {
                    // (An editor's declarations name structs as written.)
                    if forms.iter().any(|f| f.name == *n || (f.raw.is_none() && n.ends_with(&format!(".{}", f.name)))) {
                        return Ok(());
                    }
                    return Err(self.takes(want, &forms));
                }
                Type::Interface(..) if self.sql_raw(t).is_some() => {
                    return Err(format!("{}; a `{t}` may be any struct that implements it", self.takes(want, &forms)));
                }
                _ => {}
            }
        }
        let declared = match want.base() {
            SqlType::Other(n) => self.catalog.declared_types.get(base_name(n)).copied(),
            _ => None,
        };
        // A struct stored as its `Raw` goes where that goes; a type
        // declared in `extern sql` takes the structs declared for it.
        if let Some(raw) = self.sql_raw(t) {
            let Some(stored) = declared else {
                return self.fits(&raw, want);
            };
            let SqlType::Other(n) = want.base() else { unreachable!("a declared type") };
            let (form, now) = match stored {
                DeclaredType::Bytes => ("bytes", format!("type {};", base_name(n))),
                DeclaredType::Text => ("string", format!("type {} as string;", base_name(n))),
            };
            let Type::Struct(own, _) = t else {
                return Err(format!(", which is `{form}` in Potion: a `{t}` may be any struct, and only those that `extern sql` declares for the type go in"));
            };
            let own = own.rsplit('.').next().unwrap_or(own);
            let how = if super::catalog::modifiers(n).is_empty() {
                format!("`type {} as {own};` in place of `{now}`", base_name(n))
            } else {
                format!("`type {n} as {own};`")
            };
            return Err(format!(", which is `{form}` in Potion: a struct goes in only where `extern sql` declares it for the type, as in {how}"));
        }
        // An editor's declaration of a type by its struct alone (`type
        // ltree as Path;`) does not know which form it is stored as.
        let unknown = match want.base() {
            SqlType::Other(n) => self.catalog.struct_types.get(base_name(n)).is_some_and(|fs| fs.iter().any(|f| f.raw.is_none() && f.modifiers.is_empty())),
            _ => false,
        };
        let ok = match (t, want.base()) {
            (Type::Bytes | Type::String, SqlType::Other(_)) if unknown && declared.is_some() => true,
            (Type::Bytes, SqlType::Other(_)) if declared == Some(DeclaredType::Bytes) => true,
            (Type::String, SqlType::Other(_)) if declared == Some(DeclaredType::Text) => true,
            (_, SqlType::Other(_)) if declared.is_some() => false,
            (_, SqlType::Timestamp | SqlType::Time | SqlType::Interval | SqlType::Other(_) | SqlType::Record | SqlType::Void) => return Err(format!(": {}", no_potion_param(want))),
            (Type::Int | Type::Int64, SqlType::SmallInt | SqlType::Integer | SqlType::BigInt | SqlType::Numeric | SqlType::Real | SqlType::Double) => true,
            (Type::Float, SqlType::Real | SqlType::Double | SqlType::Numeric) => true,
            (Type::String, SqlType::Text | SqlType::Uuid | SqlType::Numeric | SqlType::Enum(_)) => true,
            (Type::Bytes, SqlType::Bytea) => true,
            (Type::Bool, SqlType::Bool) => true,
            (Type::Struct(n, _), SqlType::Date) => n == "Date",
            (Type::Struct(n, _), SqlType::TimestampTz) => n == "DateTime",
            (Type::Rec(..), SqlType::Json | SqlType::Jsonb) => (self.types.is_json)(t),
            (Type::AtomLit(_) | Type::Union(_), SqlType::Enum(name)) => {
                let atoms: Vec<&str> = match t {
                    Type::AtomLit(a) => vec![a.as_str()],
                    Type::Union(members) => members.iter().filter_map(|m| if let Type::AtomLit(a) = m { Some(a.as_str()) } else { None }).collect(),
                    _ => vec![],
                };
                let labels = self.catalog.enums.get(name).cloned().unwrap_or_default();
                if let Some(bad) = atoms.iter().find(|a| !labels.iter().any(|l| l == *a)) {
                    return Err(format!(": `#{bad}` is not a value of the enum `{name}` ({})", labels.join(", ")));
                }
                !atoms.is_empty()
            }
            (Type::AtomLit(_) | Type::Union(_), SqlType::Text) => matches!(super::param_conv(t, self.types), Ok(super::Conv::AtomText)),
            (Type::List(item), SqlType::Array(elem)) => return self.fits(item, elem),
            _ => false,
        };
        if ok {
            Ok(())
        } else if let Some(forms) = self.catalog.struct_forms(want) {
            Err(self.takes(want, &forms))
        } else {
            match potion_name(self.catalog, want) {
                Some(p) => Err(format!(", which is `{p}` in Potion")),
                None => Err(String::new()),
            }
        }
    }

    /// The end of an error: what a value of SQL type `want` is, when
    /// `extern sql` declares structs for its type (`forms`, those for
    /// `want` itself).
    fn takes(&self, want: &SqlType, forms: &[&StructForm]) -> String {
        let short = |f: &StructForm| f.name.rsplit('.').next().unwrap_or(&f.name).to_string();
        let own = potion_name(self.catalog, want).unwrap_or_else(|| want.name());
        if forms.is_empty() {
            let all = match want.base() {
                SqlType::Other(n) => self.catalog.struct_types.get(base_name(n)),
                _ => None,
            };
            let shown: Vec<String> = all.into_iter().flatten().map(|f| format!("`{}` is `{}`", f.shown, short(f))).collect();
            return format!(", which is `{own}` in Potion: `extern sql` declares no struct for its modifiers ({})", shown.join(", "));
        }
        let mut names: Vec<String> = forms.iter().map(|f| format!("`{}`", short(f))).collect();
        let last = names.pop().expect("a struct");
        let names = if names.is_empty() { last } else { format!("{} or {last}", names.join(", ")) };
        format!(", which is {names} in Potion (or `{own}`, as it is stored)")
    }

    // ---- Names.

    fn table(&mut self, name: &ObjectName) -> Res<Vec<Col>> {
        let key = object_name(name);
        // A `with` query of that name.
        if name.0.len() == 1 {
            for level in self.ctes.iter().rev() {
                if let Some(cols) = level.get(&key) {
                    return Ok(cols.clone());
                }
            }
        }
        match self.catalog.relations.get(&key) {
            Some((_, Relation::Table(columns))) => Ok(columns.iter().map(|c| Col { name: c.name.clone(), ty: c.ty.clone(), null: !c.not_null }).collect()),
            Some((_, Relation::Query { query, names, table })) => {
                if let Some(cols) = self.views.get(&key) {
                    return Ok(cols.clone());
                }
                if self.viewing.contains(&key) {
                    return fail(format!("the view `{key}` reads itself"), at(name));
                }
                let (query, names, table) = (query.clone(), names.clone(), *table);
                self.viewing.push(key.clone());
                // A view's query is checked in a scope of its own.
                let scopes = std::mem::take(&mut self.scopes);
                let ctes = std::mem::take(&mut self.ctes);
                let groups = std::mem::take(&mut self.groups);
                let result = self.query(&query, false);
                self.scopes = scopes;
                self.ctes = ctes;
                self.groups = groups;
                self.viewing.pop();
                let mut cols = result.map_err(|f| Fail { message: format!("the schema's `{key}` does not check: {}", f.message), at: at(name) })?;
                for (c, n) in cols.iter_mut().zip(&names) {
                    c.name = n.clone();
                }
                // `create table ... as`: its columns have no `not null`.
                if table {
                    for c in cols.iter_mut() {
                        c.null = true;
                    }
                }
                self.views.insert(key, cols.clone());
                Ok(cols)
            }
            None => {
                let names = self.catalog.relations.keys().map(String::as_str).chain(self.ctes.iter().flat_map(|l| l.keys().map(String::as_str)));
                fail(format!("there is no table `{key}` in the schema{}", did_you_mean(&key, names)), at(name))
            }
        }
    }

    /// The columns of a table that can be written: an `insert`'s or an
    /// `update`'s.
    fn writable(&self, name: &ObjectName) -> Res<(String, Vec<Column>)> {
        let key = object_name(name);
        match self.catalog.relations.get(&key) {
            Some((_, Relation::Table(columns))) => Ok((key, columns.clone())),
            Some(_) => fail(format!("`{key}` is a view: write into its tables"), at(name)),
            None => {
                let names = self.catalog.relations.keys().map(String::as_str);
                fail(format!("there is no table `{key}` in the schema{}", did_you_mean(&key, names)), at(name))
            }
        }
    }

    fn column(&self, name: &str, place: Location) -> Res<Ty> {
        for level in self.scopes.iter().rev() {
            let hits: Vec<(&Source, Ty)> = level.iter().filter(|s| !s.merged.contains(name)).filter_map(|s| s.col(name).map(|t| (s, t))).collect();
            match hits.len() {
                0 => {}
                1 => return Ok(hits[0].1.clone()),
                _ => {
                    let tables: Vec<String> = hits.iter().map(|(s, _)| format!("`{}`", s.name)).collect();
                    return fail(format!("the column `{name}` is ambiguous: {} have one; write which, as in `{}.{name}`", tables.join(" and "), hits[0].0.name), place);
                }
            }
            // A table's name alone: its whole row.
            if level.iter().any(|s| s.name == name) {
                return Ok(Ty::not_null(SqlType::Record));
            }
        }
        let names: Vec<&str> = self.scopes.iter().flatten().flat_map(|s| s.columns.iter().map(|c| c.name.as_str())).collect();
        if self.scopes.iter().all(|l| l.is_empty()) {
            return fail(format!("there is no column `{name}`: this query reads no table"), place);
        }
        let tables: Vec<String> = self.scopes.last().into_iter().flatten().map(|s| format!("`{}`", s.name)).collect();
        fail(format!("there is no column `{name}` in {}{}", tables.join(", "), did_you_mean(name, names.into_iter())), place)
    }

    fn qualified(&self, table: &str, name: &str, place: Location) -> Res<Ty> {
        for level in self.scopes.iter().rev() {
            if let Some(s) = level.iter().find(|s| s.name == table) {
                return match s.col(name) {
                    Some(t) => Ok(t),
                    None => fail(format!("`{table}` has no column `{name}`{}", did_you_mean(name, s.columns.iter().map(|c| c.name.as_str()))), place),
                };
            }
        }
        let names: Vec<&str> = self.scopes.iter().flatten().map(|s| s.name.as_str()).collect();
        fail(format!("there is no table `{table}` in this query{}", did_you_mean(table, names.into_iter())), place)
    }

    // ---- Queries.

    /// A query's columns; `top`: the statement's own, which are read (each
    /// must have a Potion type).
    fn query(&mut self, q: &Query, top: bool) -> Res<Vec<Col>> {
        let pushed = q.with.is_some();
        if let Some(with) = &q.with {
            self.ctes.push(HashMap::new());
            for cte in &with.cte_tables {
                let name = ident(&cte.alias.name);
                let cols = if with.recursive {
                    self.recursive_cte(&name, &cte.query, &cte.alias)?
                } else {
                    let cols = self.query(&cte.query, false)?;
                    rename(cols, &cte.alias, at_ident(&cte.alias.name))?
                };
                self.ctes.last_mut().expect("pushed").insert(name, cols);
            }
        }
        let result = self.query_body(q, top);
        if pushed {
            self.ctes.pop();
        }
        result
    }

    fn query_body(&mut self, q: &Query, top: bool) -> Res<Vec<Col>> {
        // A plain select's `order by` sees its tables (and, by a bare name,
        // its outputs), and is checked with it; another query's sees its
        // outputs.
        let plain = matches!(&*q.body, SetExpr::Select(_));
        let cols = self.set_expr(&q.body, top, q.order_by.as_ref().filter(|_| plain))?;
        if let Some(OrderByKind::Expressions(list)) = q.order_by.as_ref().filter(|_| !plain).map(|o| &o.kind) {
            self.scopes.push(vec![source_of("", cols.clone())]);
            let result = list.iter().try_for_each(|o| {
                if !groups::is_position(&o.expr, cols.len())? {
                    self.expr(&o.expr, None)?;
                }
                Ok(())
            });
            self.scopes.pop();
            result?;
        }
        if let Some(limit) = &q.limit_clause {
            let bigint = SqlType::BigInt;
            match limit {
                LimitClause::LimitOffset { limit, offset, .. } => {
                    if let Some(l) = limit {
                        self.typed(l, &bigint)?;
                    }
                    if let Some(o) = offset {
                        self.typed(&o.value, &bigint)?;
                    }
                }
                LimitClause::OffsetCommaLimit { offset, limit } => {
                    self.typed(offset, &bigint)?;
                    self.typed(limit, &bigint)?;
                }
            }
        }
        if let Some(fetch) = &q.fetch {
            if let Some(n) = &fetch.quantity {
                self.typed(n, &SqlType::BigInt)?;
            }
        }
        Ok(cols)
    }

    /// `with recursive t(n) as (A union all B)`: `t` is A's columns while
    /// B is checked.
    fn recursive_cte(&mut self, name: &str, q: &Query, alias: &TableAlias) -> Res<Vec<Col>> {
        match &*q.body {
            SetExpr::SetOperation { left, op: SetOperator::Union, right, .. } => {
                let first = self.set_expr(left, false, None)?;
                let first = rename(first, alias, at_ident(&alias.name))?;
                self.ctes.last_mut().expect("pushed").insert(name.to_string(), first.clone());
                let second = self.set_expr(right, false, None)?;
                if second.len() != first.len() {
                    return fail(format!("the two sides of `union` give {} and {} columns", first.len(), second.len()), at(&**right));
                }
                let cols = first.into_iter().zip(second).map(|(a, b)| Col { null: a.null || b.null, ..a }).collect();
                Ok(cols)
            }
            _ => {
                let cols = self.query(q, false)?;
                rename(cols, alias, at_ident(&alias.name))
            }
        }
    }

    /// The columns of a query's body; `order`: a plain `select`'s `order by`.
    fn set_expr(&mut self, body: &SetExpr, top: bool, order: Option<&ast::OrderBy>) -> Res<Vec<Col>> {
        match body {
            SetExpr::Select(s) => self.select(s, top, order),
            SetExpr::Query(q) => self.query(q, top),
            SetExpr::SetOperation { left, op, right, .. } => {
                let l = self.set_expr(left, top, None)?;
                let r = self.set_expr(right, top, None)?;
                let word = match op {
                    SetOperator::Union => "union",
                    SetOperator::Intersect => "intersect",
                    _ => "except",
                };
                if l.len() != r.len() {
                    return fail(format!("the two sides of `{word}` give {} and {} columns", l.len(), r.len()), at(&**right));
                }
                let mut cols = Vec::new();
                for (a, b) in l.into_iter().zip(r) {
                    let t = self.common(&a.ty, &b.ty).ok_or_else(|| Fail {
                        message: format!("the column `{}` is a `{}` on one side of `{word}` and a `{}` on the other", a.name, a.ty.name(), b.ty.name()),
                        at: at(&**right),
                    })?;
                    // `except` keeps only the left's rows.
                    let null = if *op == SetOperator::Except { a.null } else { a.null || b.null };
                    cols.push(Col { name: a.name, ty: t, null });
                }
                Ok(cols)
            }
            SetExpr::Values(v) => {
                let cols = self.values(v)?;
                let cols = if top { self.outputs(cols.into_iter().map(|c| (c, Location { line: 1, column: 1 })).collect())? } else { cols };
                Ok(cols)
            }
            SetExpr::Insert(s) | SetExpr::Update(s) | SetExpr::Delete(s) => Ok(self.statement(s)?.into_iter().map(|o| Col { name: o.name, ty: o.ty, null: o.null }).collect()),
            other => fail(format!("Potion cannot check this kind of query yet ({UNCHECKED})"), at(other)),
        }
    }

    /// `values (1, 'a'), (2, 'b')`: columns `column1`, `column2`, ...
    fn values(&mut self, v: &ast::Values) -> Res<Vec<Col>> {
        let width = v.rows.first().map(|r| r.content.len()).unwrap_or(0);
        let mut cols: Vec<Option<Ty>> = vec![None; width];
        for row in &v.rows {
            if row.content.len() != width {
                return fail(format!("each row of `values` has {width} values"), row.content.first().map(at).unwrap_or(Location { line: 1, column: 1 }));
            }
        }
        // Typed values first, so that parameters and literals take a type.
        for pass in 0..2 {
            for row in &v.rows {
                for (k, e) in row.content.iter().enumerate() {
                    if (pass == 0) == untyped(e) {
                        continue;
                    }
                    let want = cols[k].as_ref().map(|t| t.t.clone()).filter(|_| pass == 1);
                    let t = self.expr(e, want.as_ref())?;
                    cols[k] = Some(match cols[k].take() {
                        None => t,
                        Some(c) => {
                            let common = self.common(&c.t, &t.t).ok_or_else(|| Fail { message: format!("this value is a `{}`, and the column of `values` a `{}`", t.t.name(), c.t.name()), at: at(e) })?;
                            Ty::new(common, c.null || t.null)
                        }
                    });
                }
            }
        }
        Ok(cols.into_iter().enumerate().map(|(k, t)| {
            let t = t.unwrap_or(Ty::new(SqlType::Unknown, true));
            Col { name: format!("column{}", k + 1), ty: t.t, null: t.null }
        }).collect())
    }

    fn select(&mut self, s: &Select, top: bool, order: Option<&ast::OrderBy>) -> Res<Vec<Col>> {
        self.scopes.push(Vec::new());
        let grouped = match &s.group_by {
            GroupByExpr::Expressions(list, _) => !list.is_empty() && !list.iter().any(|e| matches!(e, Expr::GroupingSets(_) | Expr::Rollup(_) | Expr::Cube(_))),
            GroupByExpr::All(_) => false,
        };
        self.grouped.push(grouped);
        let start = self.outer_columns();
        let result = self.select_in_scope(s, top, order);
        self.select_done(start);
        self.grouped.pop();
        self.scopes.pop();
        result
    }

    fn select_in_scope(&mut self, s: &Select, top: bool, order: Option<&ast::OrderBy>) -> Res<Vec<Col>> {
        if let Some(into) = &s.into {
            let place = into.targets.first().map(at).unwrap_or_else(|| loc(s.select_token.0.span.start));
            return fail("`select ... into` makes a table: tables are made by the schema's files", place);
        }
        for item in &s.from {
            self.from_item(item)?;
        }
        if let Some(w) = &s.selection {
            self.condition(w, "where")?;
            self.narrow(w);
        }
        if let GroupByExpr::Expressions(list, _) = &s.group_by {
            for e in list {
                match e {
                    Expr::Value(v) if matches!(v.value, Value::Number(..)) => {}
                    // A select list's name.
                    Expr::Identifier(i) if !self.reads(&ident(i)) && s.projection.iter().any(|p| matches!(p, SelectItem::ExprWithAlias { alias, .. } if ident(alias) == ident(i))) => {}
                    e => {
                        self.without_aggregates("group by", |c| c.expr(e, None))?;
                    }
                }
            }
        }
        // What the `where`'s subqueries read need not be grouped.
        let read = self.outer_columns();
        if let Some(h) = &s.having {
            self.condition(h, "having")?;
        }
        for w in &s.named_window {
            if let ast::NamedWindowExpr::WindowSpec(spec) = &w.1 {
                self.window(spec)?;
            }
        }
        let mut cols: Vec<(Col, Location)> = Vec::new();
        for item in &s.projection {
            match item {
                SelectItem::UnnamedExpr(e) => {
                    let t = self.expr(e, None)?;
                    cols.push((Col { name: column_name(e), ty: t.t, null: t.null }, at(e)));
                }
                SelectItem::ExprWithAlias { expr, alias } => {
                    let t = self.expr(expr, None)?;
                    cols.push((Col { name: ident(alias), ty: t.t, null: t.null }, at(expr)));
                }
                SelectItem::Wildcard(w) => {
                    let place = loc(w.wildcard_token.0.span.start);
                    let level = self.scopes.last().cloned().unwrap_or_default();
                    if level.is_empty() {
                        return fail("`*` needs a table: this query reads none", place);
                    }
                    for source in &level {
                        for c in &source.columns {
                            if source.merged.contains(&c.name) {
                                continue;
                            }
                            let t = source.col(&c.name).expect("its own column");
                            cols.push((Col { name: c.name.clone(), ty: t.t, null: t.null }, place));
                        }
                    }
                }
                SelectItem::QualifiedWildcard(kind, _) => {
                    let (name, place) = match kind {
                        SelectItemQualifiedWildcardKind::ObjectName(n) => (n.0.last().and_then(|p| p.as_ident()).map(ident).unwrap_or_default(), at(n)),
                        SelectItemQualifiedWildcardKind::Expr(e) => return fail(format!("Potion cannot check this `.*` yet ({UNCHECKED})"), at(e)),
                    };
                    let source = self.scopes.iter().rev().flatten().find(|s| s.name == name).cloned();
                    let Some(source) = source else {
                        return fail(format!("there is no table `{name}` in this query"), place);
                    };
                    for c in &source.columns {
                        let t = source.col(&c.name).expect("its own column");
                        cols.push((Col { name: c.name.clone(), ty: t.t, null: t.null }, place));
                    }
                }
                SelectItem::ExprWithAliases { expr, .. } => return fail(format!("Potion cannot check this yet ({UNCHECKED})"), at(expr)),
            }
        }
        self.select_end(s, order, read)?;
        if top {
            self.outputs(cols)
        } else {
            Ok(cols.into_iter().map(|(c, _)| c).collect())
        }
    }

    /// A `where` or `having`: a `boolean`.
    fn condition(&mut self, e: &Expr, word: &'static str) -> Res<()> {
        let t = match word {
            "case when" => self.expr(e, Some(&SqlType::Bool))?,
            _ => self.without_aggregates(word, |c| c.expr(e, Some(&SqlType::Bool)))?,
        };
        if !matches!(cat(&t.t), Cat::Bool | Cat::Unknown) {
            return fail(format!("a `{word}` is a `boolean`, not a `{}`", t.t.name()), at(e));
        }
        Ok(())
    }

    /// The columns a `where` keeps from being NULL: in each of its
    /// top-level `and`s, a column that is `is not null`, or compared
    /// (a NULL makes the comparison NULL, and the row is left out). A
    /// left-joined table one of whose `not null` columns is kept has its
    /// rows: its columns are as their table has them.
    fn narrow(&mut self, e: &Expr) {
        let mut found: Vec<(Option<String>, String)> = Vec::new();
        fn column(e: &Expr) -> Option<(Option<String>, String)> {
            match e {
                Expr::Identifier(i) => Some((None, ident(i))),
                Expr::CompoundIdentifier(p) if p.len() >= 2 => Some((Some(ident(&p[p.len() - 2])), ident(&p[p.len() - 1]))),
                Expr::Nested(e) => column(e),
                _ => None,
            }
        }
        fn walk(e: &Expr, found: &mut Vec<(Option<String>, String)>) {
            match e {
                Expr::BinaryOp { left, op: BinaryOperator::And, right } => {
                    walk(left, found);
                    walk(right, found);
                }
                Expr::Nested(e) => walk(e, found),
                Expr::IsNotNull(e) => found.extend(column(e)),
                Expr::BinaryOp { left, op, right }
                    if matches!(op, BinaryOperator::Eq | BinaryOperator::NotEq | BinaryOperator::Lt | BinaryOperator::LtEq | BinaryOperator::Gt | BinaryOperator::GtEq) =>
                {
                    found.extend(column(left));
                    found.extend(column(right));
                }
                Expr::Like { expr, negated: false, .. } | Expr::ILike { expr, negated: false, .. } | Expr::Between { expr, negated: false, .. } => found.extend(column(expr)),
                Expr::In { expr, negated: false, .. } => found.extend(column(expr)),
                _ => {}
            }
        }
        walk(e, &mut found);
        let Some(level) = self.scopes.last_mut() else { return };
        for (table, name) in found {
            let hits: Vec<usize> = level
                .iter()
                .enumerate()
                .filter(|(_, s)| table.as_ref().is_none_or(|t| *t == s.name) && !(table.is_none() && s.merged.contains(&name)) && s.columns.iter().any(|c| c.name == name))
                .map(|(k, _)| k)
                .collect();
            if let [k] = hits.as_slice() {
                let source = &mut level[*k];
                let catalog_not_null = source.columns.iter().any(|c| c.name == name && !c.null);
                if source.outer && catalog_not_null {
                    source.outer = false;
                }
                source.narrowed.insert(name);
            }
        }
    }

    fn window(&mut self, spec: &ast::WindowSpec) -> Res<()> {
        for e in &spec.partition_by {
            self.expr(e, None)?;
        }
        for o in &spec.order_by {
            self.expr(&o.expr, None)?;
        }
        if let Some(frame) = &spec.window_frame {
            // `rows between 3 preceding and current row`.
            for bound in std::iter::once(&frame.start_bound).chain(frame.end_bound.as_ref()) {
                if let ast::WindowFrameBound::Preceding(Some(e)) | ast::WindowFrameBound::Following(Some(e)) = bound {
                    let want = if frame.units == ast::WindowFrameUnits::Rows || frame.units == ast::WindowFrameUnits::Groups { SqlType::BigInt } else { SqlType::Unknown };
                    self.expr(e, Some(&want))?;
                }
            }
        }
        Ok(())
    }

    // ---- From.

    fn from_item(&mut self, item: &TableWithJoins) -> Res<()> {
        let first = self.table_factor(&item.relation)?;
        self.scopes.last_mut().expect("a scope").extend(first);
        for join in &item.joins {
            let (constraint, left_outer, right_outer) = match &join.join_operator {
                JoinOperator::Join(c) | JoinOperator::Inner(c) => (Some(c), false, false),
                JoinOperator::Left(c) | JoinOperator::LeftOuter(c) => (Some(c), false, true),
                JoinOperator::Right(c) | JoinOperator::RightOuter(c) => (Some(c), true, false),
                JoinOperator::FullOuter(c) => (Some(c), true, true),
                JoinOperator::CrossJoin(c) => (Some(c), false, false),
                _ => return fail(format!("Potion cannot check this kind of join ({UNCHECKED})"), at(&join.relation)),
            };
            let mut right = self.table_factor(&join.relation)?;
            if right_outer {
                for s in right.iter_mut() {
                    s.outer = true;
                }
            }
            if left_outer {
                for s in self.scopes.last_mut().expect("a scope").iter_mut() {
                    s.outer = true;
                }
            }
            let names: Vec<String> = match constraint {
                Some(JoinConstraint::Using(cols)) => cols.iter().map(object_name).collect(),
                Some(JoinConstraint::Natural) => {
                    let left: HashSet<String> = self.scopes.last().into_iter().flatten().flat_map(|s| s.columns.iter().map(|c| c.name.clone())).collect();
                    right.iter().flat_map(|s| s.columns.iter().map(|c| c.name.clone())).filter(|n| left.contains(n)).collect()
                }
                _ => Vec::new(),
            };
            for n in &names {
                let place = at(&join.relation);
                let left_has = self.scopes.last().into_iter().flatten().any(|s| s.columns.iter().any(|c| &c.name == n));
                let right_has = right.iter().any(|s| s.columns.iter().any(|c| &c.name == n));
                if !left_has || !right_has {
                    return fail(format!("`using ({n})` needs a column `{n}` on both sides of the join"), place);
                }
                for s in right.iter_mut() {
                    s.merged.insert(n.clone());
                }
            }
            self.scopes.last_mut().expect("a scope").extend(right);
            if let Some(JoinConstraint::On(e)) = constraint {
                self.condition(e, "join ... on")?;
            }
        }
        Ok(())
    }

    fn table_factor(&mut self, t: &TableFactor) -> Res<Vec<Source>> {
        let source = |name: String, columns: Vec<Col>| Source { name, columns, outer: false, merged: HashSet::new(), narrowed: HashSet::new(), key: Vec::new() };
        match t {
            TableFactor::Table { sample: Some(_), name, .. } => fail(format!("Potion cannot check `tablesample` yet ({UNCHECKED})"), at(name)),
            TableFactor::Table { name, alias, args: None, .. } => {
                let cols = self.table(name)?;
                let table_name = name.0.last().and_then(|p| p.as_ident()).map(ident).unwrap_or_else(|| object_name(name));
                let (n, cols) = match alias {
                    Some(a) => (ident(&a.name), rename(cols, a, at_ident(&a.name))?),
                    None => (table_name, cols),
                };
                // The key's columns, by the names they have here.
                let given = name.0.len() == 1 && self.ctes.iter().any(|l| l.contains_key(&object_name(name)));
                let key = if given { Vec::new() } else { self.catalog.primary_key(&object_name(name)) };
                let key = key.iter().map(|k| cols[*k].name.clone()).collect();
                Ok(vec![Source { key, ..source(n, cols) }])
            }
            TableFactor::Table { name, alias, args: Some(args), .. } => {
                let fname = object_name(name);
                let exprs: Vec<&Expr> = args.args.iter().filter_map(|a| match a {
                    FunctionArg::Unnamed(FunctionArgExpr::Expr(e)) => Some(e),
                    _ => None,
                }).collect();
                let cols = self.rows_function(&fname, &exprs, at(name))?;
                let n = alias.as_ref().map(|a| ident(&a.name)).unwrap_or_else(|| fname.clone());
                let cols = match alias {
                    // `generate_series(1, 3) as g`: the column is `g`.
                    Some(a) if a.columns.is_empty() && cols.len() == 1 => vec![Col { name: ident(&a.name), ..cols[0].clone() }],
                    Some(a) => rename(cols, a, at_ident(&a.name))?,
                    None => cols,
                };
                Ok(vec![source(n, cols)])
            }
            TableFactor::Derived { lateral, subquery, alias, .. } => {
                // A subquery that is not `lateral` does not see the tables
                // before it.
                let level = if *lateral { None } else { self.scopes.last_mut().map(std::mem::take) };
                let result = self.query(subquery, false);
                if let Some(level) = level {
                    *self.scopes.last_mut().expect("a scope") = level;
                }
                let cols = result?;
                let (n, cols) = match alias {
                    Some(a) => (ident(&a.name), rename(cols, a, at_ident(&a.name))?),
                    None => (String::new(), cols),
                };
                Ok(vec![source(n, cols)])
            }
            TableFactor::UNNEST { alias, array_exprs, with_ordinality, .. } => {
                let mut cols = Vec::new();
                for e in array_exprs {
                    let t = self.expr(e, None)?;
                    let elem = match t.t.base() {
                        SqlType::Array(e) => (**e).clone(),
                        SqlType::Unknown => return fail("give `unnest`'s array a type, as in `unnest(${ids}::bigint[])`", at(e)),
                        other => return fail(format!("`unnest` takes an array, not a `{}`", other.name()), at(e)),
                    };
                    cols.push(Col { name: "unnest".into(), ty: elem, null: false });
                }
                if *with_ordinality {
                    cols.push(Col { name: "ordinality".into(), ty: SqlType::BigInt, null: false });
                }
                let n = alias.as_ref().map(|a| ident(&a.name)).unwrap_or_else(|| "unnest".into());
                let cols = match alias {
                    Some(a) if a.columns.is_empty() && cols.len() == 1 => vec![Col { name: ident(&a.name), ..cols[0].clone() }],
                    Some(a) => rename(cols, a, at_ident(&a.name))?,
                    None => cols,
                };
                Ok(vec![source(n, cols)])
            }
            TableFactor::NestedJoin { table_with_joins, alias } => {
                // `(a join b) as x`: checked in this scope, then moved.
                let before = self.scopes.last().map(Vec::len).unwrap_or(0);
                self.from_item(table_with_joins)?;
                let level = self.scopes.last_mut().expect("a scope");
                let mut added: Vec<Source> = level.drain(before..).collect();
                if let Some(a) = alias {
                    let cols: Vec<Col> = added.iter().flat_map(|s| s.columns.iter().filter(|c| !s.merged.contains(&c.name)).map(|c| {
                        let t = s.col(&c.name).expect("its column");
                        Col { name: c.name.clone(), ty: t.t, null: t.null }
                    })).collect();
                    added = vec![source(ident(&a.name), rename(cols, a, at_ident(&a.name))?)];
                }
                Ok(added)
            }
            other => fail(format!("Potion cannot check this kind of `from` yet ({UNCHECKED})"), at(other)),
        }
    }

    /// A function in a `from`: the columns of its rows.
    fn rows_function(&mut self, name: &str, args: &[&Expr], place: Location) -> Res<Vec<Col>> {
        let col = |name: &str, ty: SqlType, null: bool| Col { name: name.into(), ty, null };
        match name {
            "generate_series" => {
                let tys = self.common_args(args, None)?;
                let t = tys.first().map(|t| t.t.clone()).unwrap_or(SqlType::Integer);
                if matches!(cat(&t), Cat::Unknown) {
                    return fail("give `generate_series`'s values a type, as in `${n}::int`", place);
                }
                Ok(vec![col("generate_series", t, false)])
            }
            "unnest" => {
                let mut cols = Vec::new();
                for e in args {
                    let t = self.expr(e, None)?;
                    match t.t.base() {
                        SqlType::Array(elem) => cols.push(col("unnest", (**elem).clone(), false)),
                        SqlType::Unknown => return fail("give `unnest`'s array a type, as in `unnest(${ids}::bigint[])`", at(*e)),
                        other => return fail(format!("`unnest` takes an array, not a `{}`", other.name()), at(*e)),
                    }
                }
                Ok(cols)
            }
            "jsonb_array_elements" | "json_array_elements" => {
                let j = if name.starts_with("jsonb") { SqlType::Jsonb } else { SqlType::Json };
                self.args_typed(args, &[j.clone()])?;
                Ok(vec![col("value", j, false)])
            }
            "jsonb_array_elements_text" | "json_array_elements_text" => {
                let j = if name.starts_with("jsonb") { SqlType::Jsonb } else { SqlType::Json };
                self.args_typed(args, &[j])?;
                Ok(vec![col("value", SqlType::Text, true)])
            }
            "jsonb_each" | "json_each" => {
                let j = if name.starts_with("jsonb") { SqlType::Jsonb } else { SqlType::Json };
                self.args_typed(args, &[j.clone()])?;
                Ok(vec![col("key", SqlType::Text, false), col("value", j, false)])
            }
            "jsonb_each_text" | "json_each_text" => {
                let j = if name.starts_with("jsonb") { SqlType::Jsonb } else { SqlType::Json };
                self.args_typed(args, &[j])?;
                Ok(vec![col("key", SqlType::Text, false), col("value", SqlType::Text, true)])
            }
            "jsonb_object_keys" | "json_object_keys" => {
                let j = if name.starts_with("jsonb") { SqlType::Jsonb } else { SqlType::Json };
                self.args_typed(args, &[j])?;
                Ok(vec![col(name, SqlType::Text, false)])
            }
            "regexp_split_to_table" | "string_to_table" => {
                self.args_typed(args, &[SqlType::Text, SqlType::Text, SqlType::Text])?;
                Ok(vec![col(name, SqlType::Text, false)])
            }
            _ if self.catalog.declared_functions.contains_key(name) => {
                // A function that gives one value: one row, one column.
                let decls = self.catalog.declared_functions[name].clone();
                let t = self.declared_call(name, &decls, args, place)?;
                Ok(vec![col(name, t.t, t.null)])
            }
            _ => {
                let Some(defs) = self.catalog.functions.get(name).cloned() else {
                    return fail(format!("there is no function `{name}` that gives rows ({UNCHECKED})"), place);
                };
                let tys: Vec<Ty> = args.iter().map(|e| self.expr(e, None)).collect::<Res<_>>()?;
                let def = defs.iter().find(|d| d.args.len() == tys.len()).cloned();
                let Some(def) = def else {
                    return fail(format!("`{name}` takes {} arguments", defs[0].args.len()), place);
                };
                for (e, want) in args.iter().zip(&def.args) {
                    self.typed(e, want)?;
                }
                match def.ret {
                    FunctionRet::Rows(columns) => Ok(columns.iter().map(|c| col(&c.name, c.ty.clone(), !c.not_null)).collect()),
                    FunctionRet::SetOf(t) | FunctionRet::Scalar(t) => Ok(vec![col(name, t, true)]),
                    FunctionRet::Trigger => fail(format!("`{name}` is a trigger function"), place),
                }
            }
        }
    }

    // ---- Expressions.

    /// An expression that must be of type `want` (a parameter, a literal
    /// take it).
    fn typed(&mut self, e: &Expr, want: &SqlType) -> Res<Ty> {
        let t = self.expr(e, Some(want))?;
        if t.t != SqlType::Unknown && self.common(&t.t, want).is_none() {
            return fail(format!("this is a `{}`, and a `{}` is wanted here", t.t.name(), want.name()), at(e));
        }
        Ok(t)
    }

    /// Types for each of `args`, the untyped ones taking their type from
    /// the others (as `coalesce` and `greatest` do), or else from `want`;
    /// the common type first.
    fn common_args(&mut self, args: &[&Expr], want: Option<&SqlType>) -> Res<Vec<Ty>> {
        let mut tys: Vec<Option<Ty>> = vec![None; args.len()];
        let mut common: Option<SqlType> = None;
        for (k, e) in args.iter().enumerate() {
            if untyped(e) {
                continue;
            }
            let t = self.expr(e, None)?;
            common = Some(match common {
                None => t.t.clone(),
                Some(c) if t.t == SqlType::Unknown => c,
                Some(c) => self.common(&c, &t.t).ok_or_else(|| Fail { message: format!("this is a `{}`, and the others a `{}`", t.t.name(), c.name()), at: at(*e) })?,
            });
            tys[k] = Some(t);
        }
        let common = common.or_else(|| want.filter(|t| **t != SqlType::Unknown).cloned());
        for (k, e) in args.iter().enumerate() {
            if tys[k].is_none() {
                tys[k] = Some(self.expr(e, common.as_ref())?);
            }
        }
        let mut out: Vec<Ty> = tys.into_iter().map(|t| t.expect("typed")).collect();
        if let Some(c) = common {
            for t in out.iter_mut() {
                if t.t == SqlType::Unknown {
                    t.t = c.clone();
                }
            }
            if let Some(first) = out.first_mut() {
                first.t = c;
            }
        }
        Ok(out)
    }

    /// Arguments of known types (fewer arguments than types is fine).
    fn args_typed(&mut self, args: &[&Expr], types: &[SqlType]) -> Res<Vec<Ty>> {
        args.iter().enumerate().map(|(k, e)| match types.get(k) {
            Some(t) => self.typed(e, t),
            None => self.expr(e, None),
        }).collect()
    }

    /// The type both `a` and `b` can be, if any.
    fn common(&self, a: &SqlType, b: &SqlType) -> Option<SqlType> {
        if a == b {
            return Some(a.clone());
        }
        match (cat(a), cat(b)) {
            (Cat::Unknown, _) => Some(b.clone()),
            (_, Cat::Unknown) => Some(a.clone()),
            (Cat::Number, Cat::Number) => Some(wider(a, b)),
            (Cat::Text, Cat::Text) => Some(SqlType::Text),
            (Cat::Time, Cat::Time) => Some(match (a.base(), b.base()) {
                (SqlType::TimestampTz, _) | (_, SqlType::TimestampTz) => SqlType::TimestampTz,
                (SqlType::Timestamp, _) | (_, SqlType::Timestamp) => SqlType::Timestamp,
                _ => SqlType::Date,
            }),
            (Cat::Json, Cat::Json) if a.base() == b.base() => Some(a.base().clone()),
            (Cat::Array, Cat::Array) => match (a.base(), b.base()) {
                (SqlType::Array(x), SqlType::Array(y)) => self.common(x, y).map(|t| SqlType::Array(Box::new(t))),
                _ => None,
            },
            // A type without a Potion type: the same, whatever is in its
            // parentheses (`geometry(Point, 4326)` and `geometry`).
            (Cat::Other(x), Cat::Other(y)) if x == y && x != "void" => Some(a.base().clone()),
            (x, y) if x == y && !matches!(x, Cat::Other(_)) => Some(a.base().clone()),
            _ => None,
        }
    }

    /// Checks that `a` and `b` can be compared; a literal compared with an
    /// enum must be one of its values.
    fn comparable(&self, l: &Expr, a: &Ty, r: &Expr, b: &Ty, place: Location) -> Res<()> {
        if self.common(&a.t, &b.t).is_some() || matches!((cat(&a.t), cat(&b.t)), (Cat::Time, Cat::Time) | (Cat::Record, Cat::Record)) {
            for (e, other) in [(l, &b.t), (r, &a.t)] {
                self.enum_label(e, other)?;
            }
            return Ok(());
        }
        fail(format!("a `{}` cannot be compared with a `{}`", a.t.name(), b.t.name()), place)
    }

    /// A quoted literal where an enum is wanted: one of its values.
    fn enum_label(&self, e: &Expr, want: &SqlType) -> Res<()> {
        if let (Expr::Value(v), SqlType::Enum(name)) = (e, want.base()) {
            if let Value::SingleQuotedString(s) = &v.value {
                let labels = self.catalog.enums.get(name).cloned().unwrap_or_default();
                if !labels.contains(s) {
                    return fail(format!("'{s}' is not a value of the enum `{name}` ({})", labels.join(", ")), at(e));
                }
            }
        }
        Ok(())
    }

    /// Both sides of an operator, the untyped one (a parameter, a literal)
    /// typed by the other: `want_l` and `want_r` say what each side wants
    /// given the other's type.
    fn pair(&mut self, l: &Expr, r: &Expr, want: impl Fn(&SqlType) -> Option<SqlType>) -> Res<(Ty, Ty)> {
        if untyped(l) && !untyped(r) {
            let rt = self.expr(r, None)?;
            let lt = self.expr(l, want(&rt.t).as_ref())?;
            Ok((lt, rt))
        } else {
            let lt = self.expr(l, None)?;
            let rt = self.expr(r, want(&lt.t).as_ref())?;
            Ok((lt, rt))
        }
    }

    fn expr(&mut self, e: &Expr, want: Option<&SqlType>) -> Res<Ty> {
        let place = at(e);
        self.note_column(e);
        Ok(match e {
            Expr::Identifier(i) => self.column(&ident(i), place)?,
            Expr::CompoundIdentifier(parts) => {
                let n = parts.len();
                if n < 2 {
                    return self.column(&ident(&parts[0]), place);
                }
                self.qualified(&ident(&parts[n - 2]), &ident(&parts[n - 1]), place)?
            }
            Expr::Value(v) => match &v.value {
                Value::Placeholder(p) => self.param(p, want, place)?,
                Value::Number(n, _) => Ty::not_null(if n.contains(['.', 'e', 'E']) {
                    SqlType::Numeric
                } else if n.parse::<i32>().is_ok() {
                    SqlType::Integer
                } else if n.parse::<i64>().is_ok() {
                    SqlType::BigInt
                } else {
                    SqlType::Numeric
                }),
                Value::SingleQuotedString(_) | Value::DollarQuotedString(_) => {
                    if let Some(w) = want {
                        self.enum_label(e, w)?;
                    }
                    Ty::not_null(SqlType::Unknown)
                }
                Value::EscapedStringLiteral(_) | Value::UnicodeStringLiteral(_) => Ty::not_null(SqlType::Text),
                Value::HexStringLiteral(_) | Value::SingleQuotedByteStringLiteral(_) => Ty::not_null(SqlType::Bytea),
                Value::Boolean(_) => Ty::not_null(SqlType::Bool),
                Value::Null => Ty::new(want.cloned().unwrap_or(SqlType::Unknown), true),
                _ => return fail(format!("Potion cannot check this value ({UNCHECKED})"), place),
            },
            Expr::Nested(inner) => self.expr(inner, want)?,
            Expr::TypedString(t) => Ty::not_null(self.catalog.sql_type(&t.data_type)),
            Expr::Interval(_) => Ty::not_null(SqlType::Interval),
            Expr::Cast { kind, expr, data_type, .. } => {
                if *kind == CastKind::TryCast {
                    return fail(format!("Potion cannot check `try_cast` ({UNCHECKED})"), place);
                }
                let to = self.catalog.sql_type(data_type);
                let t = self.expr(expr, Some(&to))?;
                Ty::new(to, t.null)
            }
            Expr::IsNull(x) | Expr::IsNotNull(x) | Expr::IsUnknown(x) | Expr::IsNotUnknown(x) => {
                self.expr(x, None)?;
                Ty::not_null(SqlType::Bool)
            }
            Expr::IsTrue(x) | Expr::IsNotTrue(x) | Expr::IsFalse(x) | Expr::IsNotFalse(x) => {
                self.typed(x, &SqlType::Bool)?;
                Ty::not_null(SqlType::Bool)
            }
            Expr::IsDistinctFrom(l, r) | Expr::IsNotDistinctFrom(l, r) => {
                let (a, b) = self.pair(l, r, |t| Some(t.clone()))?;
                self.comparable(l, &a, r, &b, place)?;
                Ty::not_null(SqlType::Bool)
            }
            Expr::BinaryOp { left, op, right } => self.binary(left, op, right, place)?,
            Expr::UnaryOp { op, expr } => match op {
                UnaryOperator::Not => {
                    let t = self.typed(expr, &SqlType::Bool)?;
                    Ty::new(SqlType::Bool, t.null)
                }
                UnaryOperator::Minus | UnaryOperator::Plus | UnaryOperator::PGAbs => {
                    let t = self.expr(expr, want)?;
                    if !matches!(cat(&t.t), Cat::Number | Cat::Interval | Cat::Unknown) {
                        return fail(format!("`{op}` takes a number, not a `{}`", t.t.name()), place);
                    }
                    t
                }
                UnaryOperator::BitwiseNot => self.expr(expr, want)?,
                UnaryOperator::PGSquareRoot | UnaryOperator::PGCubeRoot => {
                    let t = self.typed(expr, &SqlType::Double)?;
                    Ty::new(SqlType::Double, t.null)
                }
                _ => return fail(format!("Potion cannot check the operator `{op}` ({UNCHECKED})"), place),
            },
            Expr::Like { expr, pattern, escape_char, .. } | Expr::ILike { expr, pattern, escape_char, .. } | Expr::SimilarTo { expr, pattern, escape_char, .. } => {
                let a = self.typed(expr, &SqlType::Text)?;
                let b = self.typed(pattern, &SqlType::Text)?;
                if let Some(esc) = escape_char {
                    self.typed(esc, &SqlType::Text)?;
                }
                Ty::new(SqlType::Bool, a.null || b.null)
            }
            Expr::RLike { expr, pattern, .. } => {
                let a = self.typed(expr, &SqlType::Text)?;
                let b = self.typed(pattern, &SqlType::Text)?;
                Ty::new(SqlType::Bool, a.null || b.null)
            }
            Expr::Between { expr, low, high, .. } => {
                let x = if untyped(expr) { None } else { Some(self.expr(expr, None)?) };
                let want_t = x.as_ref().map(|t| t.t.clone());
                let lo = self.expr(low, want_t.as_ref())?;
                let hi = self.expr(high, want_t.as_ref().or(Some(&lo.t)))?;
                let x = match x {
                    Some(x) => x,
                    None => self.expr(expr, Some(&lo.t))?,
                };
                self.comparable(expr, &x, low, &lo, place)?;
                self.comparable(expr, &x, high, &hi, place)?;
                Ty::new(SqlType::Bool, x.null || lo.null || hi.null)
            }
            Expr::In { expr, target, .. } => {
                let null;
                match target {
                    InTarget::List(items) => {
                        let mut all: Vec<&Expr> = vec![&**expr];
                        all.extend(items.iter());
                        let tys = self.common_args(&all, None)?;
                        null = tys.iter().any(|t| t.null);
                        for (item, t) in items.iter().zip(tys.iter().skip(1)) {
                            self.comparable(expr, &tys[0], item, t, at(item))?;
                        }
                    }
                    InTarget::Subquery(q) => {
                        let cols = self.subquery(q)?;
                        if cols.len() != 1 {
                            return fail(format!("the subquery of `in` gives {} columns: it gives one", cols.len()), at(&**q));
                        }
                        let x = self.expr(expr, Some(&cols[0].ty))?;
                        let sub = Ty::new(cols[0].ty.clone(), cols[0].null);
                        self.comparable(expr, &x, expr, &sub, place)?;
                        null = x.null || sub.null;
                    }
                    _ => return fail(format!("Potion cannot check this `in` ({UNCHECKED})"), place),
                }
                Ty::new(SqlType::Bool, null)
            }
            Expr::AnyOp { left, right, .. } | Expr::AllOp { left, right, .. } => {
                // `x = any(array)`, `x = any(select ...)`.
                if let Expr::Subquery(q) = &**right {
                    let cols = self.subquery(q)?;
                    if cols.len() != 1 {
                        return fail(format!("the subquery gives {} columns: it gives one", cols.len()), at(&**q));
                    }
                    let x = self.expr(left, Some(&cols[0].ty))?;
                    return Ok(Ty::new(SqlType::Bool, x.null || cols[0].null));
                }
                let (x, arr) = self.pair(left, right, |t| match t.base() {
                    SqlType::Array(_) => None,
                    other if *other != SqlType::Unknown => Some(SqlType::Array(Box::new(other.clone()))),
                    _ => None,
                })?;
                let (x, arr) = match (arr.t.base().clone(), x.t.clone()) {
                    (SqlType::Array(elem), SqlType::Unknown) => (self.expr(left, Some(&elem))?, arr),
                    _ => (x, arr),
                };
                match arr.t.base() {
                    SqlType::Array(elem) => {
                        let e2 = Ty::new((**elem).clone(), false);
                        self.comparable(left, &x, right, &e2, place)?;
                    }
                    SqlType::Unknown => {}
                    other => return fail(format!("`any` and `all` take an array, not a `{}`", other.name()), at(&**right)),
                }
                Ty::new(SqlType::Bool, x.null || arr.null)
            }
            Expr::Case { operand, conditions, else_result, .. } => {
                let op = match operand {
                    Some(o) => Some(self.expr(o, None)?),
                    None => None,
                };
                for w in conditions {
                    match (&op, operand) {
                        (Some(o), Some(oe)) => {
                            let t = self.expr(&w.condition, Some(&o.t))?;
                            self.comparable(oe, o, &w.condition, &t, at(&w.condition))?;
                        }
                        _ => self.condition(&w.condition, "case when")?,
                    }
                }
                let mut results: Vec<&Expr> = conditions.iter().map(|w| &w.result).collect();
                if let Some(e) = else_result {
                    results.push(e);
                }
                let tys = self.common_args(&results, want)?;
                let t = tys.first().map(|t| t.t.clone()).unwrap_or(SqlType::Unknown);
                Ty::new(t, else_result.is_none() || tys.iter().any(|t| t.null))
            }
            Expr::Exists { subquery, .. } => {
                self.subquery(subquery)?;
                Ty::not_null(SqlType::Bool)
            }
            Expr::Subquery(q) => {
                let cols = self.subquery(q)?;
                if cols.len() != 1 {
                    return fail(format!("a subquery used as a value gives one column, not {}", cols.len()), place);
                }
                // No row is NULL.
                Ty::new(cols[0].ty.clone(), cols[0].null || !self.gives_one_row(q))
            }
            Expr::Function(f) => self.function(f, want)?,
            Expr::Extract { expr, .. } => {
                let t = self.expr(expr, None)?;
                if !matches!(cat(&t.t), Cat::Time | Cat::Interval) && !matches!(t.t.base(), SqlType::Time) {
                    return fail(format!("`extract` takes a date, a time or an interval, not a `{}`", t.t.name()), at(&**expr));
                }
                Ty::new(SqlType::Numeric, t.null)
            }
            Expr::Ceil { expr, .. } | Expr::Floor { expr, .. } => {
                let t = self.expr(expr, Some(&SqlType::Double))?;
                if !matches!(cat(&t.t), Cat::Number) {
                    return fail(format!("this takes a number, not a `{}`", t.t.name()), at(&**expr));
                }
                Ty::new(if matches!(t.t.base(), SqlType::Numeric) { SqlType::Numeric } else { SqlType::Double }, t.null)
            }
            Expr::Position { expr, r#in } => {
                let a = self.typed(expr, &SqlType::Text)?;
                let b = self.typed(r#in, &SqlType::Text)?;
                Ty::new(SqlType::Integer, a.null || b.null)
            }
            Expr::Substring { expr, substring_from, substring_for, .. } => {
                let t = self.typed(expr, &SqlType::Text)?;
                let mut null = t.null;
                for x in [substring_from, substring_for].into_iter().flatten() {
                    null |= self.typed(x, &SqlType::Integer)?.null;
                }
                Ty::new(SqlType::Text, null)
            }
            Expr::Trim { expr, trim_what, trim_characters, .. } => {
                let t = self.typed(expr, &SqlType::Text)?;
                if let Some(w) = trim_what {
                    self.typed(w, &SqlType::Text)?;
                }
                for c in trim_characters.iter().flatten() {
                    self.typed(c, &SqlType::Text)?;
                }
                Ty::new(SqlType::Text, t.null)
            }
            Expr::Overlay { expr, overlay_what, overlay_from, overlay_for } => {
                let t = self.typed(expr, &SqlType::Text)?;
                self.typed(overlay_what, &SqlType::Text)?;
                self.typed(overlay_from, &SqlType::Integer)?;
                if let Some(f) = overlay_for {
                    self.typed(f, &SqlType::Integer)?;
                }
                Ty::new(SqlType::Text, t.null)
            }
            Expr::Collate { expr, .. } => self.expr(expr, want)?,
            Expr::AtTimeZone { timestamp, time_zone } => {
                let t = self.expr(timestamp, None)?;
                self.typed(time_zone, &SqlType::Text)?;
                let out = match t.t.base() {
                    SqlType::TimestampTz => SqlType::Timestamp,
                    SqlType::Timestamp | SqlType::Date => SqlType::TimestampTz,
                    SqlType::Unknown => return fail("give this value a type, as in `${t}::timestamptz`", at(&**timestamp)),
                    other => return fail(format!("`at time zone` takes a `timestamptz` or a `timestamp`, not a `{}`", other.name()), at(&**timestamp)),
                };
                Ty::new(out, t.null)
            }
            Expr::Array(a) => {
                let items: Vec<&Expr> = a.elem.iter().collect();
                if items.is_empty() {
                    return match want {
                        Some(t @ SqlType::Array(_)) => Ok(Ty::not_null(t.clone())),
                        _ => fail("give an empty array a type, as in `array[]::text[]`", place),
                    };
                }
                let elem_want = match want.map(|w| w.base()) {
                    Some(SqlType::Array(e)) => Some((**e).clone()),
                    _ => None,
                };
                let tys = if let Some(ew) = elem_want.as_ref().filter(|_| items.iter().all(|i| untyped(i))) {
                    items.iter().map(|i| self.expr(i, Some(ew))).collect::<Res<Vec<_>>>()?
                } else {
                    self.common_args(&items, elem_want.as_ref())?
                };
                let elem = tys.first().map(|t| t.t.clone()).unwrap_or(SqlType::Unknown);
                let elem = if elem == SqlType::Unknown { elem_want.unwrap_or(SqlType::Text) } else { elem };
                Ty::not_null(SqlType::Array(Box::new(elem)))
            }
            Expr::CompoundFieldAccess { root, access_chain } => {
                let mut t = self.expr(root, None)?;
                for a in access_chain {
                    t = match a {
                        AccessExpr::Subscript(Subscript::Index { index }) => match t.t.base() {
                            SqlType::Array(elem) => {
                                let elem = (**elem).clone();
                                self.typed(index, &SqlType::Integer)?;
                                Ty::new(elem, true)
                            }
                            SqlType::Jsonb => {
                                self.expr(index, Some(&SqlType::Text))?;
                                Ty::new(SqlType::Jsonb, true)
                            }
                            other => return fail(format!("`[...]` takes an array or a `jsonb`, not a `{}`", other.name()), place),
                        },
                        AccessExpr::Subscript(Subscript::Slice { lower_bound, upper_bound, .. }) => {
                            for b in [lower_bound, upper_bound].into_iter().flatten() {
                                self.typed(b, &SqlType::Integer)?;
                            }
                            Ty::new(t.t.clone(), true)
                        }
                        AccessExpr::Dot(_) => return fail(format!("Potion cannot check a field of a composite value ({UNCHECKED})"), place),
                    };
                }
                t
            }
            Expr::Tuple(items) => {
                for i in items {
                    self.expr(i, None)?;
                }
                Ty::not_null(SqlType::Record)
            }
            Expr::IsJson { expr, .. } => {
                let t = self.expr(expr, Some(&SqlType::Text))?;
                Ty::new(SqlType::Bool, t.null)
            }
            other => return fail(format!("Potion cannot check this part of the SQL yet ({UNCHECKED})"), at(other)),
        })
    }

    fn subquery(&mut self, q: &Query) -> Res<Vec<Col>> {
        self.query(q, false)
    }

    fn binary(&mut self, l: &Expr, op: &BinaryOperator, r: &Expr, place: Location) -> Res<Ty> {
        use BinaryOperator as B;
        Ok(match op {
            B::And | B::Or => {
                let a = self.typed(l, &SqlType::Bool)?;
                let b = self.typed(r, &SqlType::Bool)?;
                for (e, t) in [(l, &a), (r, &b)] {
                    if !matches!(cat(&t.t), Cat::Bool | Cat::Unknown) {
                        return fail(format!("`{op}` takes `boolean`s, not a `{}`", t.t.name()), at(e));
                    }
                }
                Ty::new(SqlType::Bool, a.null || b.null)
            }
            B::Eq | B::NotEq | B::Lt | B::LtEq | B::Gt | B::GtEq => {
                let (a, b) = self.pair(l, r, |t| Some(t.clone()).filter(|t| *t != SqlType::Record))?;
                self.comparable(l, &a, r, &b, place)?;
                Ty::new(SqlType::Bool, a.null || b.null)
            }
            B::Plus | B::Minus | B::Multiply | B::Divide | B::Modulo => {
                let (a, b) = self.pair(l, r, |t| match cat(t) {
                    Cat::Number | Cat::Interval => Some(t.base().clone()),
                    _ => None,
                })?;
                let t = self.arithmetic(op, &a.t, &b.t).ok_or_else(|| Fail { message: format!("there is no `{}` {op} `{}`", a.t.name(), b.t.name()), at: place })?;
                Ty::new(t, a.null || b.null)
            }
            B::PGExp => {
                let a = self.typed(l, &SqlType::Double)?;
                let b = self.typed(r, &SqlType::Double)?;
                let numeric = matches!(a.t.base(), SqlType::Numeric) || matches!(b.t.base(), SqlType::Numeric);
                Ty::new(if numeric { SqlType::Numeric } else { SqlType::Double }, a.null || b.null)
            }
            B::BitwiseAnd | B::BitwiseOr | B::PGBitwiseXor | B::PGBitwiseShiftLeft | B::PGBitwiseShiftRight => {
                let (a, b) = self.pair(l, r, |t| match cat(t) {
                    Cat::Number => Some(t.base().clone()),
                    _ => Some(SqlType::Integer),
                })?;
                if !matches!(a.t.base(), SqlType::SmallInt | SqlType::Integer | SqlType::BigInt) {
                    return fail(format!("`{op}` takes integers, not a `{}`", a.t.name()), at(l));
                }
                Ty::new(a.t.base().clone(), a.null || b.null)
            }
            B::StringConcat => {
                let (a, b) = self.pair(l, r, |t| match t.base() {
                    SqlType::Array(_) | SqlType::Jsonb => Some(t.base().clone()),
                    _ => Some(SqlType::Text),
                })?;
                let (a, b) = (self.default_text(l, a)?, self.default_text(r, b)?);
                let t = match (a.t.base(), b.t.base()) {
                    (SqlType::Array(x), _) | (_, SqlType::Array(x)) => SqlType::Array(x.clone()),
                    (SqlType::Jsonb, SqlType::Jsonb) => SqlType::Jsonb,
                    _ => SqlType::Text,
                };
                Ty::new(t, a.null || b.null)
            }
            B::PGRegexMatch | B::PGRegexIMatch | B::PGRegexNotMatch | B::PGRegexNotIMatch | B::PGLikeMatch | B::PGILikeMatch | B::PGNotLikeMatch | B::PGNotILikeMatch | B::PGStartsWith => {
                let a = self.typed(l, &SqlType::Text)?;
                let b = self.typed(r, &SqlType::Text)?;
                Ty::new(SqlType::Bool, a.null || b.null)
            }
            // JSON.
            B::Arrow | B::LongArrow | B::HashArrow | B::HashLongArrow => {
                let j = self.expr(l, None)?;
                if !matches!(cat(&j.t), Cat::Json) {
                    return fail(format!("`{op}` takes a `json` or a `jsonb`, not a `{}`", j.t.name()), at(l));
                }
                let key = if matches!(op, B::HashArrow | B::HashLongArrow) { SqlType::Array(Box::new(SqlType::Text)) } else { SqlType::Text };
                let k = self.expr(r, Some(&key))?;
                if !matches!(cat(&k.t), Cat::Text | Cat::Number | Cat::Array | Cat::Unknown) {
                    return fail(format!("`{op}` takes a key or an index, not a `{}`", k.t.name()), at(r));
                }
                let t = if matches!(op, B::LongArrow | B::HashLongArrow) { SqlType::Text } else { j.t.base().clone() };
                // A key that is not there is NULL.
                Ty::new(t, true)
            }
            B::AtArrow | B::ArrowAt => {
                let (a, b) = self.pair(l, r, |t| Some(t.base().clone()))?;
                if !matches!((cat(&a.t), cat(&b.t)), (Cat::Json, Cat::Json | Cat::Unknown) | (Cat::Unknown, Cat::Json) | (Cat::Array, Cat::Array | Cat::Unknown) | (Cat::Unknown, Cat::Array)) {
                    return fail(format!("`{op}` takes two `jsonb`s or two arrays, not a `{}` and a `{}`", a.t.name(), b.t.name()), place);
                }
                Ty::new(SqlType::Bool, a.null || b.null)
            }
            B::Question | B::QuestionAnd | B::QuestionPipe => {
                let a = self.typed(l, &SqlType::Jsonb)?;
                let key = if matches!(op, B::Question) { SqlType::Text } else { SqlType::Array(Box::new(SqlType::Text)) };
                let b = self.typed(r, &key)?;
                Ty::new(SqlType::Bool, a.null || b.null)
            }
            B::HashMinus => {
                let a = self.typed(l, &SqlType::Jsonb)?;
                let b = self.expr(r, Some(&SqlType::Text))?;
                Ty::new(SqlType::Jsonb, a.null || b.null)
            }
            B::AtQuestion | B::AtAt => {
                let a = self.expr(l, None)?;
                let b = self.expr(r, Some(&SqlType::Text))?;
                Ty::new(SqlType::Bool, a.null || b.null)
            }
            B::PGOverlap => {
                let (a, b) = self.pair(l, r, |t| Some(t.base().clone()))?;
                if !matches!((cat(&a.t), cat(&b.t)), (Cat::Array, Cat::Array | Cat::Unknown) | (Cat::Unknown, Cat::Array)) {
                    return fail(format!("`&&` takes two arrays, not a `{}` and a `{}`", a.t.name(), b.t.name()), place);
                }
                if let (SqlType::Array(x), SqlType::Array(y)) = (a.t.base(), b.t.base()) {
                    if self.common(x, y).is_none() {
                        return fail(format!("a `{}` cannot be compared with a `{}`", a.t.name(), b.t.name()), place);
                    }
                }
                Ty::new(SqlType::Bool, a.null || b.null)
            }
            other => return fail(format!("Potion cannot check the operator `{other}` yet ({UNCHECKED})"), place),
        })
    }

    /// A side of `||` that is still untyped (a literal) is text.
    fn default_text(&mut self, e: &Expr, t: Ty) -> Res<Ty> {
        if t.t == SqlType::Unknown && is_param(e) {
            return self.expr(e, Some(&SqlType::Text));
        }
        if t.t == SqlType::Unknown {
            return Ok(Ty::new(SqlType::Text, t.null));
        }
        Ok(t)
    }

    /// The type of `a op b` for arithmetic, as Postgres has it.
    fn arithmetic(&self, op: &BinaryOperator, a: &SqlType, b: &SqlType) -> Option<SqlType> {
        use BinaryOperator as B;
        use SqlType::*;
        let (x, y) = (a.base(), b.base());
        Some(match (cat(a), cat(b)) {
            (Cat::Number, Cat::Number) => wider(x, y),
            (Cat::Number, Cat::Unknown) => x.clone(),
            (Cat::Unknown, Cat::Number) => y.clone(),
            (Cat::Interval, Cat::Interval) if matches!(op, B::Plus | B::Minus) => Interval,
            (Cat::Interval, Cat::Number) | (Cat::Number, Cat::Interval) if matches!(op, B::Multiply | B::Divide) => Interval,
            (Cat::Time, Cat::Interval) if matches!(op, B::Plus | B::Minus) => match x {
                Date | Timestamp => Timestamp,
                _ => TimestampTz,
            },
            (Cat::Interval, Cat::Time) if matches!(op, B::Plus) => match y {
                Date | Timestamp => Timestamp,
                _ => TimestampTz,
            },
            (Cat::Time, Cat::Number) if *x == Date && matches!(op, B::Plus | B::Minus) && matches!(y, SmallInt | Integer | BigInt) => Date,
            (Cat::Number, Cat::Time) if *y == Date && matches!(op, B::Plus) && matches!(x, SmallInt | Integer | BigInt) => Date,
            (Cat::Time, Cat::Time) if matches!(op, B::Minus) => match (x, y) {
                (Date, Date) => Integer,
                _ => Interval,
            },
            (Cat::Interval, Cat::Unknown) | (Cat::Unknown, Cat::Interval) => Interval,
            _ => return None,
        })
    }

    // ---- Functions.

    /// A call's type (see `groups` for where it can stand).
    fn call(&mut self, f: &Function, want: Option<&SqlType>) -> Res<Ty> {
        let name = object_name(&f.name);
        let name = name.strip_prefix("pg_catalog.").unwrap_or(&name).to_string();
        let place = at(&f.name);
        if let Some(filter) = &f.filter {
            self.condition(filter, "filter (where ...)")?;
        }
        match &f.over {
            Some(WindowType::WindowSpec(spec)) => self.window(spec)?,
            Some(WindowType::NamedWindow(_)) | None => {}
        }
        for o in &f.within_group {
            self.expr(&o.expr, None)?;
        }
        let (args, star) = match &f.args {
            FunctionArguments::None => (Vec::new(), false),
            FunctionArguments::List(list) => {
                for clause in &list.clauses {
                    match clause {
                        ast::FunctionArgumentClause::OrderBy(list) => {
                            for o in list {
                                self.expr(&o.expr, None)?;
                            }
                        }
                        ast::FunctionArgumentClause::Limit(e) => {
                            self.typed(e, &SqlType::BigInt)?;
                        }
                        _ => {}
                    }
                }
                let mut args = Vec::new();
                let mut star = false;
                for a in &list.args {
                    match a {
                        FunctionArg::Unnamed(FunctionArgExpr::Expr(e)) => args.push(e),
                        FunctionArg::Unnamed(FunctionArgExpr::Wildcard) => star = true,
                        _ => return fail(format!("Potion cannot check this argument of `{name}` ({UNCHECKED})"), place),
                    }
                }
                (args, star)
            }
            FunctionArguments::Subquery(_) => return fail(format!("Potion cannot check `{name}(select ...)` ({UNCHECKED})"), place),
        };
        if star {
            return if name == "count" { Ok(Ty::not_null(SqlType::BigInt)) } else { fail(format!("`{name}(*)`: only `count` takes `*`"), place) };
        }
        if let Some(t) = functions::builtin(self, f, &name, &args, want, place)? {
            return Ok(t);
        }
        // A function of the schema.
        if let Some(defs) = self.catalog.functions.get(&name).cloned() {
            let fits: Vec<_> = defs.iter().filter(|d| d.args.len() == args.len()).collect();
            let Some(def) = fits.first() else {
                let counts: Vec<String> = defs.iter().map(|d| d.args.len().to_string()).collect();
                return fail(format!("`{name}` takes {} arguments, not {}", counts.join(" or "), args.len()), place);
            };
            let mut null = false;
            for (e, want) in args.iter().zip(&def.args) {
                null |= self.typed(e, want)?.null;
            }
            return match &def.ret {
                FunctionRet::Scalar(t) | FunctionRet::SetOf(t) => Ok(Ty::new(t.clone(), null)),
                FunctionRet::Rows(_) => Ok(Ty::new(SqlType::Record, true)),
                FunctionRet::Trigger => fail(format!("`{name}` is a trigger function"), place),
            };
        }
        // A function of `extern sql`.
        if let Some(decls) = self.catalog.declared_functions.get(&name).cloned() {
            return self.declared_call(&name, &decls, &args, place);
        }
        // Unknown: the `extern sql` line to add.
        let mut params = Vec::new();
        for (k, e) in args.iter().enumerate() {
            let t = self.expr(e, None)?;
            let shown = match param_index(e) {
                Some(p) if t.t == SqlType::Unknown => {
                    let potion = self.params[p].potion;
                    super::option_inner(potion).unwrap_or(potion).to_string()
                }
                _ => declared_name(&t.t),
            };
            params.push(format!("{}: {shown}", "abcdefghijklmnopqrstuvwxyz".chars().nth(k).unwrap_or('x')));
        }
        fail(
            format!(
                "there is no SQL function `{name}` in the schema: declare it, as in `extern sql {{ function {name}({}): T; }}` with the Potion type `T` it gives (`Option<T>` if it can give NULL)",
                params.join(", ")
            ),
            place,
        )
    }

    /// A call of a function of `extern sql`: of the declarations that take
    /// that many arguments, the one they fit (the one whose types they have,
    /// if several do), and what it gives: NULL if it is declared
    /// `Option<...>`, or if an argument can be.
    fn declared_call(&mut self, name: &str, decls: &[DeclaredFunction], args: &[&Expr], place: Location) -> Res<Ty> {
        let declared = || decls.iter().map(|d| format!("`{}`", d.shown)).collect::<Vec<_>>().join(" and ");
        let same: Vec<&DeclaredFunction> = decls.iter().filter(|d| d.args.len() == args.len()).collect();
        let decl = match same.as_slice() {
            [] => {
                let mut counts: Vec<usize> = decls.iter().map(|d| d.args.len()).collect();
                counts.sort_unstable();
                counts.dedup();
                let counts: Vec<String> = counts.iter().map(|n| n.to_string()).collect();
                return fail(format!("`{name}` takes {} arguments, not {}: it is declared as {}", counts.join(" or "), args.len(), declared()), place);
            }
            // One: each argument is checked against it.
            [one] => (*one).clone(),
            several => {
                // The arguments that have types of their own.
                let mut typed: Vec<Option<Ty>> = Vec::new();
                for e in args {
                    typed.push(if untyped(e) { None } else { Some(self.expr(e, None)?) });
                }
                // How many arguments have a declaration's types exactly;
                // none if one cannot be of its type.
                let score = |d: &DeclaredFunction| -> Option<usize> {
                    let mut exact = 0;
                    for ((e, t), want) in args.iter().zip(&typed).zip(&d.args) {
                        match t {
                            Some(t) if t.t == SqlType::Unknown => {}
                            Some(t) => {
                                self.common(&t.t, want)?;
                                exact += usize::from(t.t.base() == want.base());
                            }
                            None => {
                                if let Some(k) = param_index(e) {
                                    let potion = self.params[k].potion;
                                    let inner = super::option_inner(potion).unwrap_or(potion);
                                    self.fits(inner, want).ok()?;
                                    exact += usize::from(potion_name(self.catalog, want).is_some_and(|p| p == inner.to_string()));
                                }
                            }
                        }
                    }
                    Some(exact)
                };
                let scores: Vec<Option<usize>> = several.iter().map(|d| score(d)).collect();
                let Some(best) = scores.iter().flatten().max().copied() else {
                    return fail(format!("no declaration of `{name}` takes these arguments: it is declared as {}", declared()), place);
                };
                let winners: Vec<&DeclaredFunction> = several.iter().zip(&scores).filter(|(_, s)| **s == Some(best)).map(|(d, _)| *d).collect();
                if winners.len() > 1 {
                    let shown: Vec<String> = winners.iter().map(|d| format!("`{}`", d.shown)).collect();
                    return fail(
                        format!("more than one declaration of `{name}` takes these arguments ({}): give them types with casts, as in `${{...}}::bigint`", shown.join(" and ")),
                        place,
                    );
                }
                winners[0].clone()
            }
        };
        let mut null = decl.null;
        for (e, want) in args.iter().zip(&decl.args) {
            let t = self.typed(e, want)?;
            self.enum_label(e, want)?;
            null |= t.null;
        }
        Ok(Ty::new(decl.ret.clone(), null))
    }

    // ---- Writing.

    /// The value written into a column: of its type, and NULL only if it
    /// can be.
    fn write_value(&mut self, e: &Expr, column: &Column, table: &str) -> Res<()> {
        // `default`.
        if let Expr::Identifier(i) = e {
            if i.quote_style.is_none() && i.value.eq_ignore_ascii_case("default") {
                return Ok(());
            }
        }
        match column.generated {
            Some(Generated::Stored) => return fail(format!("`{table}.{}` is a generated column: the database makes its value", column.name), at(e)),
            Some(Generated::AlwaysIdentity) => {
                return fail(format!("`{table}.{}` is `generated always as identity`: the database makes its value", column.name), at(e))
            }
            _ => {}
        }
        let t = self.expr(e, Some(&column.ty))?;
        if t.t != SqlType::Unknown && self.common(&t.t, &column.ty).is_none() {
            return fail(format!("`{table}.{}` is a `{}`, and this is a `{}`", column.name, column.ty.name(), t.t.name()), at(e));
        }
        self.enum_label(e, &column.ty)?;
        if t.null && column.not_null {
            let why = if is_param(e) { "this parameter can be NULL (it is an `Option`)" } else { "this value can be NULL" };
            return fail(format!("`{table}.{}` is `not null`, and {why}", column.name), at(e));
        }
        Ok(())
    }

    fn returning(&mut self, items: &Option<Vec<SelectItem>>, sources: Vec<Source>) -> Res<Vec<Col>> {
        let Some(items) = items else { return Ok(Vec::new()) };
        let select = Select {
            select_token: ast::helpers::attached_token::AttachedToken::empty(),
            optimizer_hints: Vec::new(),
            distinct: None,
            select_modifiers: None,
            top: None,
            top_before_distinct: false,
            projection: items.clone(),
            exclude: None,
            into: None,
            from: Vec::new(),
            lateral_views: Vec::new(),
            prewhere: None,
            selection: None,
            connect_by: Vec::new(),
            group_by: GroupByExpr::Expressions(Vec::new(), Vec::new()),
            cluster_by: Vec::new(),
            distribute_by: Vec::new(),
            sort_by: Vec::new(),
            having: None,
            named_window: Vec::new(),
            qualify: None,
            window_before_qualify: false,
            value_table_mode: None,
            flavor: ast::SelectFlavor::Standard,
        };
        self.scopes.push(sources);
        self.grouped.push(false);
        let start = self.outer_columns();
        let result = self.without_aggregates("returning", |c| c.select_in_scope(&select, true, None));
        self.select_done(start);
        self.grouped.pop();
        self.scopes.pop();
        result
    }

    fn insert(&mut self, i: &ast::Insert) -> Res<Vec<Col>> {
        let TableObject::TableName(name) = &i.table else {
            return fail(format!("Potion cannot check this `insert` ({UNCHECKED})"), loc(i.insert_token.0.span.start));
        };
        let (table, columns) = self.writable(name)?;
        let alias = i.table_alias.as_ref().map(|a| ident(&a.alias)).unwrap_or_else(|| table.rsplit('.').next().unwrap_or(&table).to_string());
        // The columns written, in order.
        let mut targets: Vec<Column> = Vec::new();
        for c in &i.columns {
            let n = object_name(c);
            let Some(col) = columns.iter().find(|x| x.name == n) else {
                return fail(format!("`{table}` has no column `{n}`{}", did_you_mean(&n, columns.iter().map(|c| c.name.as_str()))), at(c));
            };
            if targets.iter().any(|t| t.name == n) {
                return fail(format!("the column `{n}` is written twice"), at(c));
            }
            targets.push(col.clone());
        }
        let listed = !i.columns.is_empty();
        let overriding = i.overriding.is_some();
        match i.source.as_deref() {
            None => {}
            Some(q) => match &*q.body {
                SetExpr::Values(v) => {
                    let width = v.rows.first().map(|r| r.content.len()).unwrap_or(0);
                    if !listed {
                        if width > columns.len() {
                            return fail(format!("`{table}` has {} columns, and each row gives {width} values", columns.len()), at(q));
                        }
                        targets = columns[..width].to_vec();
                    }
                    for row in &v.rows {
                        if row.content.len() != targets.len() {
                            return fail(format!("{} columns are written, and this row gives {} values", targets.len(), row.content.len()), row.content.first().map(at).unwrap_or_else(|| at(q)));
                        }
                        for (e, col) in row.content.iter().zip(&targets) {
                            let mut col = col.clone();
                            if overriding {
                                col.generated = None;
                            }
                            self.without_aggregates("values", |c| c.write_value(e, &col, &table))?;
                        }
                    }
                }
                _ => {
                    let cols = self.query(q, false)?;
                    if !listed {
                        if cols.len() > columns.len() {
                            return fail(format!("`{table}` has {} columns, and the query gives {}", columns.len(), cols.len()), at(q));
                        }
                        targets = columns[..cols.len()].to_vec();
                    }
                    if cols.len() != targets.len() {
                        return fail(format!("{} columns are written, and the query gives {}", targets.len(), cols.len()), at(q));
                    }
                    for (c, col) in cols.iter().zip(&targets) {
                        if col.generated == Some(Generated::Stored) || (col.generated == Some(Generated::AlwaysIdentity) && !overriding) {
                            return fail(format!("`{table}.{}` is made by the database: leave it out", col.name), at(q));
                        }
                        if c.ty != SqlType::Unknown && self.common(&c.ty, &col.ty).is_none() {
                            return fail(format!("`{table}.{}` is a `{}`, and the query's `{}` a `{}`", col.name, col.ty.name(), c.name, c.ty.name()), at(q));
                        }
                        if c.null && col.not_null {
                            return fail(format!("`{table}.{}` is `not null`, and the query's `{}` can be NULL", col.name, c.name), at(q));
                        }
                    }
                }
            },
        }
        // Every `not null` column without a default is written.
        if i.source.is_some() {
            for c in columns.iter().filter(|c| c.not_null && !c.default) {
                if !targets.iter().any(|t| t.name == c.name) {
                    return fail(format!("`{table}.{}` is `not null` and has no default: the `insert` gives it a value", c.name), at(name));
                }
            }
        } else if let Some(c) = columns.iter().find(|c| c.not_null && !c.default) {
            return fail(format!("`{table}.{}` is `not null` and has no default: `default values` cannot fill it", c.name), at(name));
        }
        let table_cols: Vec<Col> = columns.iter().map(|c| Col { name: c.name.clone(), ty: c.ty.clone(), null: !c.not_null }).collect();
        if let Some(OnInsert::OnConflict(on)) = &i.on {
            if let Some(ConflictTarget::Columns { columns: cs, predicate }) = &on.conflict_target {
                for c in cs {
                    let n = ident(c);
                    if !columns.iter().any(|x| x.name == n) {
                        return fail(format!("`{table}` has no column `{n}`"), at_ident(c));
                    }
                }
                let names: Vec<String> = cs.iter().map(ident).collect();
                if let Some(first) = cs.first().filter(|_| !self.catalog.has_unique(&table, &names, predicate.is_some())) {
                    let names = names.join(", ");
                    return fail(
                        format!("`on conflict ({names})` needs a `unique` constraint, a primary key or a unique index of just these columns, and the schema gives `{table}` none"),
                        at_ident(first),
                    );
                }
                if let Some(p) = predicate {
                    self.scopes.push(vec![source_of(&alias, table_cols.clone())]);
                    let r = self.condition(p, "where");
                    self.scopes.pop();
                    r?;
                }
            }
            if let OnConflictAction::DoUpdate(update) = &on.action {
                let sources = vec![source_of(&alias, table_cols.clone()), source_of("excluded", table_cols.clone())];
                self.scopes.push(sources);
                let r = (|| -> Res<()> {
                    self.without_aggregates("set", |c| c.assignments(&update.assignments, &table, &columns))?;
                    if let Some(w) = &update.selection {
                        self.condition(w, "where")?;
                    }
                    Ok(())
                })();
                self.scopes.pop();
                r?;
            }
        }
        let returned: Vec<Col> = columns.iter().map(|c| Col { name: c.name.clone(), ty: c.ty.clone(), null: !c.not_null }).collect();
        self.returning(&i.returning, vec![source_of(&alias, returned)])
    }

    fn assignments(&mut self, list: &[Assignment], table: &str, columns: &[Column]) -> Res<()> {
        let mut seen: HashSet<String> = HashSet::new();
        for a in list {
            let names: Vec<&ObjectName> = match &a.target {
                AssignmentTarget::ColumnName(n) => vec![n],
                AssignmentTarget::Tuple(ns) => ns.iter().collect(),
            };
            let mut targets = Vec::new();
            for n in &names {
                let key = n.0.last().and_then(|p| p.as_ident()).map(ident).unwrap_or_default();
                let Some(col) = columns.iter().find(|c| c.name == key) else {
                    return fail(format!("`{table}` has no column `{key}`{}", did_you_mean(&key, columns.iter().map(|c| c.name.as_str()))), at(*n));
                };
                if !seen.insert(key.clone()) {
                    return fail(format!("the column `{key}` is set twice"), at(*n));
                }
                targets.push(col.clone());
            }
            match (&a.target, &a.value) {
                (AssignmentTarget::ColumnName(_), e) => self.write_value(e, &targets[0], table)?,
                (AssignmentTarget::Tuple(_), Expr::Tuple(values)) => {
                    if values.len() != targets.len() {
                        return fail(format!("{} columns are set, and {} values given", targets.len(), values.len()), at(&a.value));
                    }
                    for (e, col) in values.iter().zip(&targets) {
                        self.write_value(e, col, table)?;
                    }
                }
                (AssignmentTarget::Tuple(_), Expr::Subquery(q)) => {
                    let cols = self.query(q, false)?;
                    if cols.len() != targets.len() {
                        return fail(format!("{} columns are set, and the subquery gives {}", targets.len(), cols.len()), at(&**q));
                    }
                }
                (_, e) => return fail(format!("Potion cannot check this `set` ({UNCHECKED})"), at(e)),
            }
        }
        Ok(())
    }

    fn update(&mut self, u: &ast::Update) -> Res<Vec<Col>> {
        let (name, alias) = match &u.table.relation {
            TableFactor::Table { name, alias, args: None, .. } => (name, alias),
            other => return fail(format!("Potion cannot check this `update` ({UNCHECKED})"), at(other)),
        };
        let (table, columns) = self.writable(name)?;
        let alias = alias.as_ref().map(|a| ident(&a.name)).unwrap_or_else(|| table.rsplit('.').next().unwrap_or(&table).to_string());
        let table_cols: Vec<Col> = columns.iter().map(|c| Col { name: c.name.clone(), ty: c.ty.clone(), null: !c.not_null }).collect();
        self.scopes.push(vec![source_of(&alias, table_cols.clone())]);
        let result = (|| -> Res<()> {
            if let Some(UpdateTableFromKind::BeforeSet(from) | UpdateTableFromKind::AfterSet(from)) = &u.from {
                for item in from {
                    self.from_item(item)?;
                }
            }
            self.without_aggregates("set", |c| c.assignments(&u.assignments, &table, &columns))?;
            if let Some(w) = &u.selection {
                self.condition(w, "where")?;
            }
            Ok(())
        })();
        self.scopes.pop();
        result?;
        self.returning(&u.returning, vec![source_of(&alias, table_cols)])
    }

    fn delete(&mut self, d: &ast::Delete) -> Res<Vec<Col>> {
        let from = match &d.from {
            FromTable::WithFromKeyword(t) | FromTable::WithoutKeyword(t) => t,
        };
        let Some(first) = from.first() else {
            return fail(format!("Potion cannot check this `delete` ({UNCHECKED})"), loc(d.delete_token.0.span.start));
        };
        let (name, alias) = match &first.relation {
            TableFactor::Table { name, alias, args: None, .. } => (name, alias),
            other => return fail(format!("Potion cannot check this `delete` ({UNCHECKED})"), at(other)),
        };
        let (table, columns) = self.writable(name)?;
        let alias = alias.as_ref().map(|a| ident(&a.name)).unwrap_or_else(|| table.rsplit('.').next().unwrap_or(&table).to_string());
        let table_cols: Vec<Col> = columns.iter().map(|c| Col { name: c.name.clone(), ty: c.ty.clone(), null: !c.not_null }).collect();
        self.scopes.push(vec![source_of(&alias, table_cols.clone())]);
        let result = (|| -> Res<()> {
            for item in d.using.iter().flatten() {
                self.from_item(item)?;
            }
            if let Some(w) = &d.selection {
                self.condition(w, "where")?;
            }
            Ok(())
        })();
        self.scopes.pop();
        result?;
        self.returning(&d.returning, vec![source_of(&alias, table_cols)])
    }
}

fn source_of(name: &str, columns: Vec<Col>) -> Source {
    Source { name: name.to_string(), columns, outer: false, merged: HashSet::new(), narrowed: HashSet::new(), key: Vec::new() }
}

/// `as t(a, b)`: the columns renamed, in order.
fn rename(mut cols: Vec<Col>, alias: &TableAlias, place: Location) -> Res<Vec<Col>> {
    if alias.columns.len() > cols.len() {
        return fail(format!("`{}` names {} columns, and there are {}", ident(&alias.name), alias.columns.len(), cols.len()), place);
    }
    for (c, n) in cols.iter_mut().zip(&alias.columns) {
        c.name = ident(&n.name);
    }
    Ok(cols)
}


#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    const SCHEMA: &str = "
        create type tier as enum ('free', 'pro');
        create table users (
            id bigint generated always as identity primary key,
            name text not null,
            email text,
            age int not null,
            tier tier not null default 'free',
            created timestamptz not null default now(),
            seen timestamp,
            tags text[] not null default '{}',
            data jsonb
        );
        create table orders (
            id bigserial primary key,
            user_id bigint not null references users (id),
            total numeric(10, 2) not null,
            note text,
            placed date not null default current_date
        );
        create view adults as select id, name from users where age >= 18;
        create function top_users(n int) returns table (id bigint, name text) as $$ select id, name from users limit n $$ language sql;
        create function slug(t text) returns text as $$ select lower(t) $$ language sql;
    ";

    fn opt(t: Type) -> Type {
        Type::union(vec![Type::Tuple(vec![Type::AtomLit("ok".into()), t]), Type::AtomLit("none".into())]).unwrap()
    }

    fn no_json(_: &Type) -> bool {
        false
    }

    /// The tests' `SqlValue` structs: `Email` and `Tag` (`string`), `Pt`
    /// and `Poly` (`bytes`), `Score` (`int`), `Nest` (an `Email`).
    fn test_raw(t: &Type) -> Option<Type> {
        match t {
            Type::Struct(n, _) if n == "Email" || n == "Tag" => Some(Type::String),
            Type::Struct(n, _) if n == "Pt" || n == "Poly" => Some(Type::Bytes),
            Type::Struct(n, _) if n == "Score" => Some(Type::Int),
            Type::Struct(n, _) if n == "Nest" => Some(st("Email")),
            Type::Interface(n, args) if n == crate::ast::SQL_VALUE => args.first().cloned(),
            _ => None,
        }
    }

    const TYPES: crate::sql::Types<'static> = crate::sql::Types { is_json: &no_json, sql_raw: &test_raw };

    fn st(name: &str) -> Type {
        Type::Struct(name.into(), Vec::new())
    }

    fn atoms(names: &[&str]) -> Type {
        Type::union(names.iter().map(|n| Type::AtomLit(n.to_string())).collect()).unwrap()
    }

    fn run(sql: &str, params: &[Type]) -> std::result::Result<Vec<(String, String, bool)>, String> {
        let Ok(catalog) = Catalog::load(&[(PathBuf::from("schema.sql"), SCHEMA.into())]) else { panic!("the schema loads") };
        let params: Vec<(Type, Location)> = params.iter().map(|t| (t.clone(), Location { line: 1, column: 1 })).collect();
        check(&catalog, sql, &params, &TYPES, false).map(|cols| cols.into_iter().map(|c| (c.name, c.ty.name(), c.null)).collect()).map_err(|f| f.message)
    }

    fn cols(sql: &str, params: &[Type]) -> Vec<(String, String, bool)> {
        match run(sql, params) {
            Ok(c) => c,
            Err(e) => panic!("{sql}: {e}"),
        }
    }

    fn col(name: &str, ty: &str, null: bool) -> (String, String, bool) {
        (name.to_string(), ty.to_string(), null)
    }

    fn error(sql: &str, params: &[Type], part: &str) {
        match run(sql, params) {
            Ok(c) => panic!("{sql}: no error, columns {c:?}"),
            Err(e) => assert!(e.contains(part), "{sql}: {e}"),
        }
    }

    #[test]
    fn selects() {
        assert_eq!(cols("select id, name, email from users", &[]), [col("id", "bigint", false), col("name", "text", false), col("email", "text", true)]);
        // The far side of a left join can be NULL, unless the `where` keeps it.
        assert_eq!(cols("select u.name, o.total from users u left join orders o on o.user_id = u.id", &[])[1], col("total", "numeric", true));
        assert_eq!(cols("select u.name, o.total from users u left join orders o on o.user_id = u.id where o.id is not null", &[])[1], col("total", "numeric", false));
        assert_eq!(cols("select name, email from users where email is not null", &[])[1], col("email", "text", false));
        // Aggregates.
        assert_eq!(cols("select count(*), max(age) from users", &[]), [col("count", "bigint", false), col("max", "integer", true)]);
        assert_eq!(cols("select tier, max(age), sum(age) from users group by tier", &[]), [col("tier", "tier", false), col("max", "integer", false), col("sum", "bigint", false)]);
        assert_eq!(cols("select array_agg(name) as names from users", &[]), [col("names", "text[]", true)]);
        // Views, `with`, `union`, functions of rows, subqueries.
        assert_eq!(cols("select id from adults", &[]), [col("id", "bigint", false)]);
        // `order by` an output's name, as Postgres allows (not in an expression).
        assert_eq!(cols("select id, length(name) as len from users order by len desc, id", &[]), [col("id", "bigint", false), col("len", "integer", false)]);
        assert_eq!(cols("with recent as (select id, name from users) select name from recent", &[]), [col("name", "text", false)]);
        assert_eq!(cols("select id from users union select user_id from orders", &[]), [col("id", "bigint", false)]);
        assert_eq!(cols("select * from top_users(5)", &[]), [col("id", "bigint", true), col("name", "text", true)]);
        assert_eq!(cols("select (select count(*) from orders o where o.user_id = u.id) as n from users u", &[]), [col("n", "bigint", false)]);
        // An aggregate without a `group by` gives a row always; other
        // subqueries may give none, which is NULL.
        for (query, null) in [
            ("select count(*) + 1 from orders where id = 0", false),
            ("select coalesce(max(age), 0) from users", false),
            ("select max(age) from users", true),
            ("select age from users where id = 1", true),
            ("select count(*) from orders group by user_id", true),
            ("select count(*) from orders having count(*) > 1", true),
            ("select count(*) from orders limit 0", true),
            ("select count(*) from orders offset 1", true),
            ("select unnest(array_agg(age)) from users", true),
            ("select count(o.id) from orders where id = 0", true),
            ("select 1 from (select count(*) from orders) x where false", true),
            ("select count(*) from orders union select 1 where false", true),
        ] {
            assert_eq!(cols(&format!("select ({query}) as n from orders o{}", if query.contains("(o.id)") { "" } else { " group by o.id" }), &[])[0].2, null, "{query}");
        }
        cols("update users set age = (select count(*) from orders)", &[]);
        assert_eq!(cols("select name from users where exists (select 1 from orders o where o.user_id = users.id) order by lower(name)", &[]).len(), 1);
        assert_eq!(cols("select id from users where id in (select user_id from orders)", &[]).len(), 1);
        assert_eq!(cols("with recursive n(k) as (select 1 union all select k + 1 from n where k < 10) select k from n", &[]), [col("k", "integer", false)]);
        assert_eq!(cols("select * from generate_series(1, 3) as g", &[]), [col("g", "integer", false)]);
        // Expressions.
        assert_eq!(cols("select coalesce(email, '') as email from users", &[]), [col("email", "text", false)]);
        assert_eq!(cols("select id, case when age > 18 then 'adult' end as kind from users", &[])[1], col("kind", "text", true));
        assert_eq!(cols("select seen at time zone 'UTC' as seen from users", &[]), [col("seen", "timestamptz", true)]);
        assert_eq!(cols("select extract(epoch from created) as t from users", &[]), [col("t", "numeric", false)]);
        assert_eq!(cols("select data->>'x' as x, data->'y' as y from users", &[]), [col("x", "text", true), col("y", "jsonb", true)]);
        assert_eq!(cols("select slug(name) as s, slug(email) as e from users", &[]), [col("s", "text", false), col("e", "text", true)]);
        assert_eq!(cols("select name || ' ' || email as full, age + 1 as next, total * 2 as twice from users, orders", &[]), [col("full", "text", true), col("next", "integer", false), col("twice", "numeric", false)]);
        assert_eq!(cols("select 'a' as a, 1 as b, 1.5 as c, true as d, null as e", &[]), [col("a", "text", false), col("b", "integer", false), col("c", "numeric", false), col("d", "boolean", false), col("e", "text", true)]);
        assert_eq!(cols("select now() as now, gen_random_uuid() as id, current_date as today", &[]), [col("now", "timestamptz", false), col("id", "uuid", false), col("today", "date", false)]);
        assert_eq!(cols("values (1, 'a'), (2, 'b')", &[]), [col("column1", "integer", false), col("column2", "text", false)]);
    }

    #[test]
    fn parameters() {
        let int = Type::Int;
        let string = Type::String;
        cols("select name from users where age >= $1", &[int.clone()]);
        cols("select name from users where age >= $1 limit $2 offset $3", &[int.clone(), int.clone(), int.clone()]);
        cols("select id from users where id = any($1)", &[Type::List(Box::new(int.clone()))]);
        cols("select id from users where name like '%' || $1 || '%'", &[string.clone()]);
        cols("select id from users where tier = $1", &[atoms(&["free", "pro"])]);
        cols("select id from users where tier = $1", &[string.clone()]);
        cols("select id from orders where total > $1 and total < $2", &[string.clone(), Type::Float]);
        cols("select id from users where $1::tier is null or tier = $2", &[opt(atoms(&["free", "pro"])), opt(atoms(&["free", "pro"]))]);
        cols("select id from users where created > $1::timestamptz - interval '1 day'", &[Type::Struct("DateTime".into(), vec![])]);
        // As in Postgres, `$1 - interval` makes `$1` an interval.
        error("select id from users where created > $1 - interval '1 day'", &[Type::Struct("DateTime".into(), vec![])], "here the query wants `interval`");
        cols("select id from users where coalesce($1, age) > 3", &[opt(int.clone())]);
        error("select name from users where age >= $1", &[string.clone()], "this parameter is `string`, and here the query wants `integer`, which is `int` in Potion");
        error("select name from users where $1 is null", &[opt(int.clone())], "Postgres cannot tell the type of this parameter");
        error("select $1", &[int.clone()], "Postgres cannot tell the type of this parameter");
        error("select id from users where tier = $1", &[Type::AtomLit("gold".into())], "`#gold` is not a value of the enum `tier` (free, pro)");
        error("select id from users where seen > $1", &[string.clone()], "send a `DateTime`, with a cast, as in `${t}::timestamptz`");
        error("select id from users where age = $1", &[int.clone(), int.clone()], "");
    }

    #[test]
    fn writes() {
        let int = Type::Int;
        let string = Type::String;
        assert_eq!(cols("insert into users (name, age) values ($1, $2) returning id", &[string.clone(), int.clone()]), [col("id", "bigint", false)]);
        assert_eq!(cols("insert into users (name, age, email) values ($1, $2, $3)", &[string.clone(), int.clone(), opt(string.clone())]), []);
        cols("insert into orders (user_id, total) values ($1, $2) on conflict (id) do update set total = excluded.total + 1", &[int.clone(), string.clone()]);
        cols("insert into orders (user_id, total) select id, 0 from users", &[]);
        assert_eq!(cols("update users set email = $1, age = age + 1 where id = $2 returning name", &[opt(string.clone()), int.clone()]), [col("name", "text", false)]);
        assert_eq!(cols("delete from users where id = $1 returning email", &[int.clone()]), [col("email", "text", true)]);
        error("insert into users (name) values ($1)", &[string.clone()], "`users.age` is `not null` and has no default");
        error("insert into users (id, name, age) values (1, 'a', 2)", &[], "`users.id` is `generated always as identity`");
        error("insert into users (name, age) values ($1, $2)", &[opt(string.clone()), int.clone()], "`users.name` is `not null`, and this parameter can be NULL (it is an `Option`)");
        error("insert into users (name, age, name) values ('a', 1, 'b')", &[], "the column `name` is written twice");
        error("insert into users (name, age) values ('a')", &[], "2 columns are written, and this row gives 1 values");
        error("insert into users (name, agee) values ('a', 1)", &[], "`users` has no column `agee` (did you mean `age`?)");
        error("update users set age = null where id = 1", &[], "`users.age` is `not null`, and this value can be NULL");
        error("update users set tier = 'gold'", &[], "'gold' is not a value of the enum `tier`");
        error("update adults set name = 'a'", &[], "`adults` is a view");
    }

    #[test]
    fn errors() {
        error("select nmae from users", &[], "there is no column `nmae` in `users` (did you mean `name`?)");
        error("select id from user", &[], "there is no table `user` in the schema (did you mean `users`?)");
        error("select u.nmae from users u", &[], "`u` has no column `nmae` (did you mean `name`?)");
        error("select id from users, orders", &[], "the column `id` is ambiguous: `users` and `orders` have one");
        error("select seen from users", &[], "the column `seen` cannot be read: a `timestamp` without a time zone has no Potion type yet");
        error("select now() - created as age from users", &[], "an `interval` has no Potion type yet");
        error("select users from users", &[], "a whole row has no Potion type");
        error("select id from users where tier = 'gold'", &[], "'gold' is not a value of the enum `tier` (free, pro)");
        error("select foo(name, age) from users", &[], "there is no SQL function `foo` in the schema: declare it, as in `extern sql { function foo(a: string, b: int): T; }`");
        error("select lower(name, 1) from users", &[], "`lower` takes 1 argument, not 2");
        error("select id from users where age", &[], "a `where` is a `boolean`, not a `integer`");
        error("select id from users where age = 'x' || name", &[], "a `integer` cannot be compared with a `text`");
        error("select id from users union select name from users", &[], "the column `id` is a `bigint` on one side of `union` and a `text` on the other");
        error("select 1; select 2", &[], "a query is one statement");
        error("create table x (id int)", &[], "a query is a `select`, `insert`, `update`, `delete`, `with` or `values`");
        error("select id frm users", &[], "this SQL does not read");
        error("", &[], "this query is empty");
        error("select id from users tablesample system (10)", &[], "Potion cannot check `tablesample` yet (if Postgres takes it, write the query as `unchecked sql");
        error("select id into copy from users", &[], "`select ... into` makes a table");
    }

    /// Each as Postgres 16 takes or refuses it.
    #[test]
    fn grouping() {
        let int = Type::Int;
        // Columns in the `group by`, in aggregates, or of a table grouped by
        // its primary key.
        cols("select name, count(*) from users group by id", &[]);
        cols("select o.*, count(u.id) from orders o left join users u on o.user_id = u.id group by o.id", &[]);
        cols("select Lower(users.name), count(*) from users group by lower(name) having count(*) > 1 order by lower(name)", &[]);
        cols("select lower(name) as low, count(*) as n from users group by low order by n desc, 1", &[]);
        cols("select age::bigint as a, (age + 1) * 2 as b from users group by cast(age as int8), age + 1", &[]);
        cols("select tier, sum(count(*)) over (order by tier) as running from users group by tier", &[]);
        cols("select u.name, (select count(*) from orders o where o.user_id = u.id) as n from users u group by u.id", &[]);
        cols("select o.note from orders o group by o.note having exists (select 1 from users u where u.age > max(o.id))", &[]);
        cols("select date_trunc('day', created) as day, count(*) from users group by 1 order by day", &[]);
        error("select name, count(*) from users", &[], "no `group by`, so it gives one row for all: `name` has a value in each row");
        error("select name, count(*) from users group by age", &[], "`name` is not in the `group by`");
        error("select name from users having true", &[], "no `group by`");
        error("select name from adults group by id", &[], "`name` is not in the `group by`");
        error("select age, count(*) from users group by age order by name", &[], "`name` is not in the `group by`");
        error("select u.name, (select count(*) from orders o where o.user_id = u.id) as n from users u group by u.name", &[], "`id` is not in the `group by`");
        error("select age + $1, count(*) from users group by age + $2", &[int.clone(), int], "write its place (`group by 1`)");
        // Where aggregates and window functions stand.
        cols("select id from users where age > (select avg(age) from users)", &[]);
        error("select age from users where count(*) > 0", &[], "an aggregate cannot be in a `where`");
        error("select u.id from users u join orders o on count(*) > 1", &[], "an aggregate cannot be in `join ... on`");
        error("select sum(count(*)) from users", &[], "an aggregate cannot be in another one");
        error("select count(*) as n from users group by n", &[], "an aggregate cannot be in `group by`");
        error("update users set age = max(age)", &[], "an aggregate cannot be in `set`");
        error("select id from users where row_number() over () = 1", &[], "a window function cannot be in `where`");
        // Places in the select list.
        error("select id from users group by 4", &[], "`group by 4` is the select list's column 4, and this query gives 1 column");
        error("select id from users order by 5", &[], "`order by 5` is the select list's column 5, and this query gives 1 column");
        error("select id, name from users union select id, note from orders order by 3", &[], "this query gives 2 columns");
        // `distinct`.
        cols("select distinct u.name from users u order by name", &[]);
        cols("select distinct lower(name) as low from users order by lower(name)", &[]);
        cols("select distinct on (age, tier) name from users order by tier, age, name", &[]);
        cols("select distinct on (low) lower(name) as low, id from users order by low, id", &[]);
        error("select distinct name from users order by age", &[], "a `select distinct` is ordered by what it selects");
        error("select distinct on (age) name from users order by name", &[], "starts with the expressions of its `distinct on`");
    }

    #[test]
    fn grouping_with_declared_functions() {
        // A function of `extern sql` may be an aggregate.
        let Ok(catalog) = declared("", "extern sql { function longest(a: string): string; }") else { panic!("the schema loads") };
        assert!(check(&catalog, "select age, longest(name), count(*) from users group by age", &[], &TYPES, false).is_ok());
        assert!(check(&catalog, "select longest(name) from users", &[], &TYPES, false).is_ok());
    }

    #[test]
    fn conflicts() {
        let schema = "
            create table t (id int primary key, a int, b int, c int unique, d int, e int, unique (a, b), constraint du unique (d));
            create unique index t_e on t (e) where a > 0;
            create unique index t_low on t (abs(b));
            create table late (id int primary key deferrable);
            create table gone (a int, b int, c int, constraint au unique (a));
            create unique index gone_b on gone (b);
            create unique index gone_c on gone (c);
            alter table gone drop constraint au;
            drop index gone_b;
            alter table gone rename column c to cc;
            alter table gone rename to kept;";
        let Ok(catalog) = Catalog::load(&[(PathBuf::from("schema.sql"), schema.into())]) else { panic!("the schema loads") };
        let ok = |table: &str, target: &str| {
            let column = if table == "kept" { "a" } else { "id" };
            check(&catalog, &format!("insert into {table} ({column}) values (1) on conflict {target} do nothing"), &[], &TYPES, false).map_err(|f| f.message)
        };
        for target in ["(id)", "(b, a)", "(c)", "(d)", "(e) where a > 0", ""] {
            assert!(ok("t", target).is_ok(), "{target}: {:?}", ok("t", target));
        }
        for target in ["(a)", "(id, c)", "(b)", "(e)"] {
            assert!(ok("t", target).is_err_and(|e| e.contains("needs a `unique` constraint")), "{target}");
        }
        assert!(ok("late", "(id)").is_err());
        assert!(ok("kept", "(cc)").is_ok());
        assert!(ok("kept", "(a)").is_err() && ok("kept", "(b)").is_err());
    }

    #[test]
    fn sql_values() {
        let email = st("Email");
        let score = st("Score");
        // A struct goes where its `to_sql`'s value goes.
        cols("select id from users where email = $1", &[email.clone()]);
        cols("insert into users (name, age, email) values ($1, $2, $3)", &[email.clone(), score.clone(), opt(email.clone())]);
        cols("select id from users where age = any($1)", &[Type::List(Box::new(score.clone()))]);
        cols("select id from users where name = $1", &[Type::Interface(crate::ast::SQL_VALUE.into(), vec![Type::String])]);
        error("select id from users where age = $1", &[email.clone()], "this parameter is `Email`, which goes in as `string` (its `to_sql`), and here the query wants `integer`");
        error("select id from users where email = $1", &[st("Pt")], "this parameter is `Pt`, which goes in as `bytes` (its `to_sql`), and here the query wants `text`");
        error("insert into users (name, age) values ($1, 1)", &[opt(email.clone())], "`users.name` is `not null`, and this parameter can be NULL (it is an `Option`)");
        // A declared type takes its own form only (`type inet as string;`).
        let Ok(catalog) = declared("create table hosts (ip inet not null);", "extern sql { type inet as string; }") else { panic!("declared") };
        let params = vec![(email.clone(), Location { line: 1, column: 1 })];
        let Err(f) = check(&catalog, "select ip from hosts where ip = $1", &params, &TYPES, false) else { panic!("an error") };
        assert!(
            f.message.contains("this parameter is `Email`, which goes in as `string` (its `to_sql`), and here the query wants `inet`, which is `string` in Potion: a struct goes in only where `extern sql` declares it for the type, as in `type inet as Email;` in place of `type inet as string;`"),
            "{}",
            f.message
        );
        // With modifiers, the declaration names them.
        let Ok(catalog) = declared("create table places (at geometry(Point, 4326), shape geometry);", "extern sql { type geometry; }") else { panic!("declared") };
        let params = vec![(st("Pt"), Location { line: 1, column: 1 })];
        let Err(f) = check(&catalog, "update places set at = $1", &params, &TYPES, false) else { panic!("an error") };
        assert!(
            f.message.ends_with("and here the query wants `geometry(Point, 4326)`, which is `bytes` in Potion: a struct goes in only where `extern sql` declares it for the type, as in `type geometry(Point, 4326) as Pt;`"),
            "{}",
            f.message
        );
        let Err(f) = check(&catalog, "update places set shape = $1", &params, &TYPES, false) else { panic!("an error") };
        assert!(f.message.ends_with("as in `type geometry as Pt;` in place of `type geometry;`"), "{}", f.message);
        let params = vec![(Type::Interface(crate::ast::SQL_VALUE.into(), vec![Type::Bytes]), Location { line: 1, column: 1 })];
        let Err(f) = check(&catalog, "update places set shape = $1", &params, &TYPES, false) else { panic!("an error") };
        assert!(crate::builtin::short_names(&f.message).ends_with("which is `bytes` in Potion: a `SqlValue<bytes>` may be any struct, and only those that `extern sql` declares for the type go in"), "{}", f.message);
    }

    #[test]
    fn sql_value_conversions() {
        use crate::sql::{param_conv, Conv};
        assert_eq!(param_conv(&st("Email"), &TYPES), Ok(Conv::ToSql("Potion.Email".into(), Box::new(Conv::Same))));
        assert_eq!(
            param_conv(&opt(Type::List(Box::new(st("Score")))), &TYPES),
            Ok(Conv::Option(Box::new(Conv::List(Box::new(Conv::ToSql("Potion.Score".into(), Box::new(Conv::Same)))))))
        );
        let any = Type::Interface(crate::ast::SQL_VALUE.into(), vec![atoms(&["free", "pro"])]);
        assert_eq!(param_conv(&any, &TYPES), Ok(Conv::ToSqlAny(Box::new(Conv::AtomText))));
        let Err(m) = param_conv(&Type::Interface(crate::ast::SQL_VALUE.into(), vec![opt(Type::String)]), &TYPES) else { panic!("an error") };
        assert!(m.contains("a `SqlValue`'s `Raw` cannot be an `Option`"), "{m}");
        let Err(m) = param_conv(&Type::Interface(crate::ast::SQL_VALUE.into(), vec![Type::Atom]), &TYPES) else { panic!("an error") };
        assert!(m.contains("its `to_sql` gives `atom`, and a parameter is"), "{m}");
    }

    /// The schema with `schema` added, and the declarations of `externs`
    /// (`extern sql` blocks, in Potion).
    fn declared(schema: &str, externs: &str) -> std::result::Result<Catalog, String> {
        let Ok(mut catalog) = Catalog::load(&[(PathBuf::from("schema.sql"), format!("{SCHEMA}{schema}"))]) else { panic!("the schema loads") };
        let mut m = crate::parser::parse(crate::lexer::lex(externs).unwrap()).unwrap();
        // A capitalised name is a struct (as a whole build resolves it).
        for t in m.sql_externs.iter_mut().flat_map(|b| b.types.iter_mut()) {
            if let Type::Named(n, args) = &t.potion {
                if n.starts_with(|c: char| c.is_ascii_uppercase()) {
                    t.potion = Type::Struct(n.clone(), args.clone());
                }
            }
        }
        let blocks: Vec<(&std::path::Path, &crate::ast::ExternSql)> = m.sql_externs.iter().map(|b| (std::path::Path::new("Sql.potion"), b)).collect();
        crate::sql::declare::declare_checked(&mut catalog, &blocks, &TYPES).map_err(|(_, e)| e.message)?;
        Ok(catalog)
    }

    #[test]
    fn struct_types() {
        let schema = "
            create domain email_address as text;
            create domain spot as geometry(Point, 4326);
            create table places (
                id int primary key, at geometry(Point, 4326) not null, area geometry(Polygon), shape geometry,
                line geometry(LineString), contact email_address, path ltree, near spot, ats geometry(Point)[]
            );
        ";
        let externs = "extern sql {
            type geometry;
            type geometry(Point) as Pt;
            type geometry(polygon) as Poly;
            type email_address as Email;
            type ltree as Tag;
            function area(g: geometry): float;
            function area(t: string): int;
        }";
        let catalog = match declared(schema, externs) {
            Ok(c) => c,
            Err(e) => panic!("{e}"),
        };
        let run = |sql: &str, params: &[Type]| {
            let params: Vec<(Type, Location)> = params.iter().map(|t| (t.clone(), Location { line: 1, column: 1 })).collect();
            check(&catalog, sql, &params, &TYPES, false).map(|cols| cols.into_iter().map(|c| (c.name, c.ty.name(), c.null)).collect::<Vec<_>>()).map_err(|f| crate::builtin::short_names(&f.message))
        };
        let ok = |sql: &str, params: &[Type]| {
            if let Err(e) = run(sql, params) {
                panic!("{sql} {params:?}: {e}");
            }
        };
        let error = |sql: &str, params: &[Type], part: &str| match run(sql, params) {
            Ok(c) => panic!("{sql}: no error, columns {c:?}"),
            Err(e) => assert!(e.contains(part), "{sql}: {e}"),
        };
        let set = |col: &str| format!("update places set {col} = $1");
        // Modifiers: the struct of the longest declared ones a column's
        // start with, in any case; its stored form fits too.
        ok(&set("at"), &[st("Pt")]);
        ok(&set("at"), &[Type::Bytes]);
        ok(&set("area"), &[st("Poly")]);
        ok("select id from places where at = any($1)", &[Type::List(Box::new(st("Pt")))]);
        ok("insert into places (id, at, ats) values (1, $1, $2)", &[st("Pt"), Type::List(Box::new(st("Pt")))]);
        error(&set("at"), &[st("Poly")], "this parameter is `Poly`, which goes in as `bytes` (its `to_sql`), and here the query wants `geometry(Point, 4326)`, which is `Pt` in Potion (or `bytes`, as it is stored)");
        error(&set("area"), &[st("Pt")], "here the query wants `geometry(Polygon)`, which is `Poly` in Potion");
        // A column without modifiers takes any of them.
        ok(&set("shape"), &[st("Pt")]);
        ok(&set("shape"), &[st("Poly")]);
        error(&set("shape"), &[st("Email")], "this parameter is `Email`, which goes in as `string` (its `to_sql`), and here the query wants `geometry`, which is `Pt` or `Poly` in Potion (or `bytes`, as it is stored)");
        // Modifiers with no struct: the stored form only.
        ok(&set("line"), &[Type::Bytes]);
        error(&set("line"), &[st("Pt")], "here the query wants `geometry(LineString)`, which is `bytes` in Potion: `extern sql` declares no struct for its modifiers (`geometry(Point)` is `Pt`, `geometry(polygon)` is `Poly`)");
        // Through a domain of the type.
        ok(&set("near"), &[st("Pt")]);
        error(&set("near"), &[st("Poly")], "which is `Pt` in Potion");
        // A domain's struct, and a declared type's.
        ok(&set("contact"), &[st("Email")]);
        ok(&set("contact"), &[Type::String]);
        error(&set("contact"), &[st("Tag")], "this parameter is `Tag`, which goes in as `string` (its `to_sql`), and here the query wants `email_address`, which is `Email` in Potion (or `string`, as it is stored)");
        ok(&set("path"), &[st("Tag")]);
        ok(&set("path"), &[Type::String]);
        error(&set("path"), &[st("Email")], "which is `Tag` in Potion (or `string`, as it is stored)");
        // A value of the interface may be any struct.
        let any = Type::Interface(crate::ast::SQL_VALUE.into(), vec![Type::Bytes]);
        error(&set("at"), &[any], "which is `Pt` in Potion (or `bytes`, as it is stored); a `SqlValue<bytes>` may be any struct that implements it");
        // Overloads: the declaration a struct parameter fits.
        assert_eq!(run("select area($1)", &[st("Pt")]), Ok(vec![("area".into(), "double precision".into(), false)]));
        assert_eq!(run("select area($1)", &[st("Poly")]), Ok(vec![("area".into(), "double precision".into(), false)]));
        assert_eq!(run("select area($1)", &[st("Email")]), Ok(vec![("area".into(), "integer".into(), false)]));
        error("select area($1)", &[st("Score")], "no declaration of `area` takes these arguments");
        // An editor's declarations: structs as written, not checked.
        let Ok(mut editor) = Catalog::load(&[(PathBuf::from("schema.sql"), format!("{SCHEMA}{schema}"))]) else { panic!("the schema loads") };
        let m = crate::parser::parse(crate::lexer::lex("extern sql { type geometry; type geometry(Point) as Geo.Pt; type email_address as Nope; type ltree as Tag; }").unwrap()).unwrap();
        let blocks: Vec<(&std::path::Path, &crate::ast::ExternSql)> = m.sql_externs.iter().map(|b| (std::path::Path::new("Sql.potion"), b)).collect();
        assert!(crate::sql::declare::declare(&mut editor, &blocks).is_ok());
        let in_editor = |sql: &str, params: &[Type]| {
            let params: Vec<(Type, Location)> = params.iter().map(|t| (t.clone(), Location { line: 1, column: 1 })).collect();
            check(&editor, sql, &params, &TYPES, false).map(|_| ()).map_err(|f| f.message)
        };
        assert_eq!(in_editor(&set("at"), &[st("Geo.Pt")]), Ok(()));
        assert_eq!(in_editor(&set("path"), &[Type::Bytes]), Ok(()));
        assert_eq!(in_editor(&set("path"), &[Type::String]), Ok(()));
        assert_eq!(in_editor(&set("path"), &[st("Tag")]), Ok(()));
        assert!(in_editor(&set("at"), &[st("Poly")]).is_err_and(|e| e.contains("which is `Pt` in Potion")));
        // Columns are read as their stored form, with their modifiers.
        assert_eq!(run("select at, contact from places", &[]), Ok(vec![("at".into(), "geometry(Point, 4326)".into(), false), ("contact".into(), "email_address".into(), true)]));

        for (externs, part) in [
            ("extern sql { type geometry(Point) as Pt; }", "declare `geometry` itself too, as in `type geometry;` (stored as `bytes`) or `type geometry as string;`"),
            ("extern sql { type geometry; type geometry(Point) as Email; }", "`Email` is stored as `string` (its `SqlValue<string>`), and `geometry` as `bytes`: the structs of its modifiers are stored as it is"),
            ("extern sql { type geometry; type geometry(Point) as Pt; type geometry(POINT) as Poly; }", "the SQL type `geometry(POINT)` is declared twice: also in Sql.potion:1"),
            ("extern sql { type geometry; type geometry as Pt; }", "the SQL type `geometry` is declared twice"),
            ("extern sql { type geometry; type geometry(Point) as string; }", "a SQL type with modifiers is the type of a struct that implements `SqlValue`, as in `type geometry(Point) as Point;`, not of `string`"),
            ("extern sql { type geometry; type geometry(Point) as Pt<int>; }", "the struct of a SQL type takes no type arguments (`Pt<int>`)"),
            ("extern sql { type geometry as Nope; }", "`Nope` does not implement `SqlValue`, which gives what a column stores"),
            ("extern sql { type geometry as Nest; }", "`Nest` is stored as `Email`, another struct"),
            ("extern sql { type ltree as Score; }", "`Score` is stored as `int` (its `SqlValue<int>`), and a SQL type of `extern sql` is stored as `bytes` (its binary form) or as `string` (its text)"),
            ("extern sql { type email_address as Score; }", "`Score` is stored as `int` (its `SqlValue<int>`), and the domain `email_address` is a `text`, which is `string` in Potion"),
            ("extern sql { type email_address; }", "`email_address` is made by the schema's files (a domain): it is not declared here (a struct for its values is, as in `type email_address as Email;`)"),
            ("extern sql { type email_address(x) as Email; }", "`email_address` is made by the schema's files, and has no modifiers"),
            ("extern sql { type tier as Email; }", "`tier` is made by the schema's files (an enum): a struct that implements `SqlValue` with its values as atom literals fits its columns without a declaration"),
            ("extern sql { type uuid as Email; }", "`uuid` is one of Postgres's own types, which Potion reads as `string`: a struct that implements `SqlValue<string>` fits its columns without a declaration"),
            ("extern sql { type uuid(x) as Email; }", "`uuid` is one of Postgres's own types: only a type declared in `extern sql` has structs for its modifiers"),
        ] {
            match declared("create domain email_address as text;", externs) {
                Ok(_) => panic!("{externs}: no error"),
                Err(e) => assert!(e.contains(part), "{externs}: {e}"),
            }
        }
    }

    #[test]
    fn declarations() {
        let schema = "
            create extension if not exists postgis;
            create table places (id int primary key, spot geometry(Point, 4326) not null, area geometry, ip inet, path ltree);
        ";
        let externs = "extern sql {
            type geometry;
            type inet as string;
            function similarity(a: string, b: string): float;
            function st_distance(a: geometry, b: geometry): float;
            function st_makepoint(x: float, y: float): geometry;
            function uuid_generate_v4(): uuid;
            function levenshtein(a: string, b: string): int;
            function levenshtein(a: string, b: string, ins: int, del: int, sub: int): int;
            function f(a: int): string;
            function f(a: string): Option<string>;
            function next_tier(t: tier): tier;
            function refresh();
        }";
        let catalog = match declared(schema, externs) {
            Ok(c) => c,
            Err(e) => panic!("{e}"),
        };
        let run = |sql: &str, params: &[Type]| {
            let params: Vec<(Type, Location)> = params.iter().map(|t| (t.clone(), Location { line: 1, column: 1 })).collect();
            check(&catalog, sql, &params, &TYPES, false).map(|cols| cols.into_iter().map(|c| (c.name, c.ty.name(), c.null)).collect::<Vec<_>>()).map_err(|f| f.message)
        };
        let cols = |sql: &str, params: &[Type]| run(sql, params).unwrap_or_else(|e| panic!("{sql}: {e}"));
        let error = |sql: &str, params: &[Type], part: &str| match run(sql, params) {
            Ok(c) => panic!("{sql}: no error, columns {c:?}"),
            Err(e) => assert!(e.contains(part), "{sql}: {e}"),
        };
        // A result is NULL when an argument is, or if it is declared `Option`.
        assert_eq!(cols("select similarity(name, $1) from users", &[Type::String]), [col("similarity", "double precision", false)]);
        assert_eq!(cols("select similarity(email, $1) as s from users", &[Type::String]), [col("s", "double precision", true)]);
        assert_eq!(cols("select f(age), f(name) from users", &[]), [col("f", "text", false), col("f", "text", true)]);
        // Overloads: by the number of arguments, then by their types (a
        // parameter's by its value's Potion type).
        assert_eq!(cols("select levenshtein(name, $1), levenshtein(name, $1, 1, 2, 3) as l from users", &[Type::String]), [col("levenshtein", "integer", false), col("l", "integer", false)]);
        assert_eq!(cols("select f($1)", &[Type::Int]), [col("f", "text", false)]);
        assert_eq!(cols("select f($1)", &[Type::String]), [col("f", "text", true)]);
        error("select levenshtein(name) from users", &[], "`levenshtein` takes 2 or 5 arguments, not 1: it is declared as `levenshtein(a: string, b: string): int` and");
        error("select f(true)", &[], "no declaration of `f` takes these arguments");
        error("select similarity(age, 'x') from users", &[], "this is a `integer`, and a `text` is wanted here");
        error("select similarity(name, $1) from users", &[Type::Int], "this parameter is `int`, and here the query wants `text`");
        // Declared types: read and sent as `bytes` or as text; the same
        // whatever is in their parentheses.
        assert_eq!(cols("select spot, area, ip from places", &[]), [col("spot", "geometry(Point, 4326)", false), col("area", "geometry", true), col("ip", "inet", true)]);
        assert_eq!(cols("select st_distance(spot, area) from places", &[]), [col("st_distance", "double precision", true)]);
        assert_eq!(cols("insert into places (id, spot) values (1, st_makepoint(1.5, 2.5))", &[]), []);
        assert_eq!(cols("insert into places (id, spot, ip) values ($1, $2, $3)", &[Type::Int, Type::Bytes, Type::String]), []);
        error("insert into places (id, spot) values ($1, $2)", &[Type::Int, Type::String], "this parameter is `string`, and here the query wants `geometry(Point, 4326)`, which is `bytes` in Potion");
        error("select path from places", &[], "declare it in an `extern sql` block, as in `type ltree;`");
        // Schema types and Postgres's own in declarations.
        assert_eq!(cols("select next_tier(tier), uuid_generate_v4() as id from users", &[]), [col("next_tier", "tier", false), col("id", "uuid", false)]);
        error("select next_tier('gold')", &[], "'gold' is not a value of the enum `tier`");
        error("select refresh()", &[], "a `void` function gives nothing to read");
        // In `from`: one row, one column.
        assert_eq!(cols("select * from similarity('a', 'b')", &[]), [col("similarity", "double precision", false)]);
        // An undeclared function: the line to add, with Potion types where
        // they stand for the SQL types.
        error(
            "select soundex(name, total, $1) from users, orders",
            &[Type::Int],
            "declare it, as in `extern sql { function soundex(a: string, b: numeric, c: int): T; }`",
        );
        for (externs, part) in [
            ("extern sql { function lower(a: string): string; }", "`lower` is one of Postgres's own functions, which Potion checks"),
            ("extern sql { function generate_series(a: int): int; }", "one of Postgres's own functions"),
            ("extern sql { function slug(a: string): string; }", "`slug` is made by the schema's files (`create function`)"),
            ("extern sql { type tier; }", "`tier` is made by the schema's files (an enum)"),
            ("extern sql { type text; }", "`text` is one of Postgres's own types, which Potion reads as `string`"),
            ("extern sql { type interval; }", "`interval` is one of Postgres's own types, which Potion does not read yet"),
            ("extern sql { type geometry as int; }", "read as `bytes` (its binary form, as with no `as`), as `string` (its text), or as a struct that implements `SqlValue`, not as `int`"),
            ("extern sql { type geometry; type geometry as string; }", "the SQL type `geometry` is declared twice: also in Sql.potion:1"),
            ("extern sql { function f(a: Option<int>): int; }", "write the type of `a` without `Option`"),
            ("extern sql { function f(a: hstore): int; }", "there is no SQL type `hstore` in the schema: declare it in an `extern sql` block, as in `type hstore;`"),
            ("extern sql { function f(a: (int, int)): int; }", "`(int, int)` is not a type a SQL function can take or give here"),
            ("extern sql { function f(): Point; }", "`Point` is not a type a SQL function can take or give here"),
            ("extern sql { function f(a: int): int; function f(b: int): string; }", "`f` is declared twice with these arguments"),
        ] {
            match declared("", externs) {
                Ok(_) => panic!("{externs}: no error"),
                Err(e) => assert!(e.contains(part), "{externs}: {e}"),
            }
        }
    }
}
