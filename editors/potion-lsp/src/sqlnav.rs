//! Inside `sql"..."`: where a table, a column, a function, a type or an
//! alias of the query is made (the `[sql]` schema files, the project's
//! `extern sql` blocks, the query itself), what it is, and the tables and
//! columns to complete.

use std::path::{Path, PathBuf};

use potion::lexer::{SqlPart, Tok};
use potion::sql::catalog::{Catalog, FunctionRet, Relation};

/// A place in a file: 1-based line, 0-based character column, and length.
#[derive(Debug, Clone, PartialEq)]
pub struct Place {
    pub file: PathBuf,
    pub line: usize,
    pub col: usize,
    pub len: usize,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum K {
    Word,
    /// `"Order"`: a name as written.
    Quoted,
    Str,
    Num,
    /// `$1`: a `${...}` of the query.
    Param,
    Punct,
}

#[derive(Debug, Clone)]
struct T {
    kind: K,
    /// A word in lower case (as Postgres folds it), a quoted name as
    /// written, punctuation as is.
    text: String,
    start: usize,
    end: usize,
}

impl T {
    fn is_name(&self) -> bool {
        matches!(self.kind, K::Word | K::Quoted)
    }
}

/// The tokens of SQL text, by char index.
fn tokens(chars: &[char]) -> Vec<T> {
    let mut out = Vec::new();
    let mut i = 0;
    let word = |c: char| c.is_alphanumeric() || c == '_';
    while i < chars.len() {
        let c = chars[i];
        let start = i;
        if c.is_whitespace() {
            i += 1;
            continue;
        }
        if c == '-' && chars.get(i + 1) == Some(&'-') {
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
            continue;
        }
        if c == '/' && chars.get(i + 1) == Some(&'*') {
            i += 2;
            while i < chars.len() && !(chars[i] == '*' && chars.get(i + 1) == Some(&'/')) {
                i += 1;
            }
            i += 2;
            continue;
        }
        let (kind, text) = if c == '\'' {
            i += 1;
            while i < chars.len() {
                if chars[i] == '\'' {
                    if chars.get(i + 1) == Some(&'\'') {
                        i += 2;
                        continue;
                    }
                    break;
                }
                i += 1;
            }
            i += 1;
            (K::Str, String::new())
        } else if c == '"' {
            i += 1;
            let from = i;
            while i < chars.len() && chars[i] != '"' {
                i += 1;
            }
            let name: String = chars[from..i.min(chars.len())].iter().collect();
            i += 1;
            (K::Quoted, name)
        } else if c == '$' {
            // `$1`, or a `$$ ... $$` / `$tag$ ... $tag$` body
            let mut j = i + 1;
            while j < chars.len() && chars[j].is_ascii_digit() {
                j += 1;
            }
            if j > i + 1 {
                i = j;
                (K::Param, String::new())
            } else {
                let mut k = i + 1;
                while k < chars.len() && word(chars[k]) {
                    k += 1;
                }
                if chars.get(k) == Some(&'$') {
                    let tag: Vec<char> = chars[i..=k].to_vec();
                    i = k + 1;
                    while i < chars.len() && !chars[i..].starts_with(&tag) {
                        i += 1;
                    }
                    i = (i + tag.len()).min(chars.len());
                    (K::Str, String::new())
                } else {
                    i += 1;
                    (K::Punct, "$".into())
                }
            }
        } else if c.is_ascii_digit() {
            while i < chars.len() && (chars[i].is_ascii_alphanumeric() || chars[i] == '.') {
                i += 1;
            }
            (K::Num, String::new())
        } else if word(c) {
            while i < chars.len() && (word(chars[i]) || chars[i] == '$') {
                i += 1;
            }
            (K::Word, chars[start..i].iter().collect::<String>().to_lowercase())
        } else if c == ':' && chars.get(i + 1) == Some(&':') {
            i += 2;
            (K::Punct, "::".into())
        } else {
            i += 1;
            (K::Punct, c.to_string())
        };
        out.push(T { kind, text, start, end: i.min(chars.len()) });
    }
    out
}

/// Words that are never a table's alias (`from users where ...`).
const CLAUSES: &[&str] = &[
    "where", "join", "inner", "left", "right", "full", "outer", "cross", "natural", "on", "using", "group", "order", "limit", "offset",
    "having", "window", "union", "intersect", "except", "returning", "set", "values", "select", "from", "lateral", "for", "fetch", "as",
    "and", "or", "not", "default", "do", "conflict", "with", "into", "update", "delete", "insert",
];

/// What the schema files make, and where.
#[derive(Debug, Default)]
pub struct Index {
    /// (name, place), names in lower case without their schema.
    pub tables: Vec<(String, Place)>,
    /// (table, column, place)
    pub columns: Vec<(String, String, Place)>,
    pub functions: Vec<(String, Place)>,
    pub types: Vec<(String, Place)>,
}

/// A name of the schema without its schema: `app.events` → `events`.
fn short(name: &str) -> &str {
    name.rsplit('.').next().unwrap_or(name)
}

impl Index {
    pub fn read(files: &[(PathBuf, String)]) -> Index {
        let mut ix = Index::default();
        for (path, text) in files {
            let chars: Vec<char> = text.chars().collect();
            let mut line_starts = vec![0usize];
            for (i, c) in chars.iter().enumerate() {
                if *c == '\n' {
                    line_starts.push(i + 1);
                }
            }
            let place = |t: &T| {
                let line = line_starts.partition_point(|&s| s <= t.start);
                Place { file: path.clone(), line, col: t.start - line_starts[line - 1], len: t.end - t.start }
            };
            let toks = tokens(&chars);
            for stmt in toks.split(|t| t.kind == K::Punct && t.text == ";") {
                ix.statement(stmt, &place);
            }
        }
        ix
    }

    fn statement(&mut self, s: &[T], place: &dyn Fn(&T) -> Place) {
        let w = |k: usize| s.get(k).map_or("", |t| if t.kind == K::Word { t.text.as_str() } else { "" });
        // A (qualified) name from `k`: its last token, and the index after it.
        let name_at = |mut k: usize| -> Option<(usize, usize)> {
            if !s.get(k)?.is_name() {
                return None;
            }
            while s.get(k + 1).is_some_and(|t| t.text == ".") && s.get(k + 2).is_some_and(T::is_name) {
                k += 2;
            }
            Some((k, k + 1))
        };
        let skip = |mut k: usize, words: &[&str]| {
            while words.contains(&w(k)) {
                k += 1;
            }
            k
        };
        match w(0) {
            "create" => {
                let k = skip(1, &["or", "replace", "temp", "temporary", "unlogged", "materialized", "recursive", "global", "local"]);
                let what = w(k);
                let k = skip(k + 1, &["if", "not", "exists"]);
                let Some((n, after)) = name_at(k) else { return };
                let name = short(&s[n].text).to_string();
                match what {
                    "table" => {
                        self.tables.push((name.clone(), place(&s[n])));
                        if s.get(after).is_some_and(|t| t.text == "(") {
                            self.column_list(&name, &s[after + 1..], place);
                        }
                    }
                    "view" => self.tables.push((name, place(&s[n]))),
                    "function" | "procedure" => self.functions.push((name, place(&s[n]))),
                    "type" | "domain" => self.types.push((name, place(&s[n]))),
                    _ => {}
                }
            }
            "alter" if w(1) == "table" => {
                let k = skip(2, &["if", "exists", "only"]);
                let Some((n, mut k)) = name_at(k) else { return };
                let table = short(&s[n].text).to_string();
                // `add [column] [if not exists] c ...`, `rename column a to b`,
                // each part after a `,`
                let mut depth = 0i32;
                let mut part_start = true;
                while k < s.len() {
                    match s[k].text.as_str() {
                        "(" => depth += 1,
                        ")" => depth -= 1,
                        "," if depth == 0 => {
                            part_start = true;
                            k += 1;
                            continue;
                        }
                        _ => {}
                    }
                    if part_start && depth == 0 {
                        part_start = false;
                        if w(k) == "add" && !matches!(w(k + 1), "constraint" | "primary" | "unique" | "check" | "foreign" | "exclude") {
                            let c = skip(skip(k + 1, &["column"]), &["if", "not", "exists"]);
                            if s.get(c).is_some_and(T::is_name) {
                                self.columns.push((table.clone(), s[c].text.clone(), place(&s[c])));
                            }
                        } else if w(k) == "rename" {
                            let to = (k..s.len()).find(|&j| w(j) == "to").map(|j| j + 1);
                            if let Some(to) = to.filter(|&j| s.get(j).is_some_and(T::is_name)) {
                                if w(k + 1) == "to" {
                                    // `rename to t`: the table's new name
                                    self.tables.push((s[to].text.clone(), place(&s[to])));
                                } else {
                                    self.columns.push((table.clone(), s[to].text.clone(), place(&s[to])));
                                }
                            }
                        }
                    }
                    k += 1;
                }
            }
            _ => {}
        }
    }

    /// The columns of `create table t (`, from after its `(`.
    fn column_list(&mut self, table: &str, s: &[T], place: &dyn Fn(&T) -> Place) {
        let mut depth = 0i32;
        let mut item_start = true;
        for t in s {
            match t.text.as_str() {
                "(" => depth += 1,
                ")" if depth == 0 => return,
                ")" => depth -= 1,
                "," if depth == 0 => {
                    item_start = true;
                    continue;
                }
                _ => {}
            }
            if item_start && depth == 0 {
                item_start = false;
                let constraint = t.kind == K::Word && matches!(t.text.as_str(), "constraint" | "primary" | "unique" | "check" | "foreign" | "exclude" | "like");
                if t.is_name() && !constraint {
                    self.columns.push((table.to_string(), t.text.clone(), place(t)));
                }
            }
        }
    }
}

/// The query of the `sql"..."` at a place: its text (with `$1 ` for each
/// `${...}`), where each char of it is (`None` in those), and the index of
/// the char at the place.
struct Query {
    chars: Vec<char>,
    at: Vec<Option<(usize, usize)>>,
    cursor: usize,
}

/// `line0` and `col` 0-based (chars).
fn query_at(text: &str, line0: usize, col: usize) -> Option<Query> {
    let toks = potion::lexer::lex(text).ok()?;
    let (line, col) = (line0 + 1, col + 1);
    for t in toks {
        let Tok::Sql(parts) = t.tok else { continue };
        let mut chars = Vec::new();
        let mut at = Vec::new();
        let mut holes = 0;
        for p in &parts {
            match p {
                SqlPart::Text(s, spans) => {
                    chars.extend(s.chars());
                    at.extend(spans.iter().map(|sp| Some((sp.line, sp.col))));
                }
                SqlPart::Code(..) => {
                    holes += 1;
                    for c in format!("${holes} ").chars() {
                        chars.push(c);
                        at.push(None);
                    }
                }
            }
        }
        // the char at the place, or the one it follows (the end of a word)
        let hit = at.iter().position(|a| *a == Some((line, col)));
        let after = (col > 1).then(|| at.iter().position(|a| *a == Some((line, col - 1)))).flatten().map(|k| k + 1);
        if let Some(cursor) = hit.or(after) {
            return Some(Query { chars, at, cursor });
        }
    }
    None
}

/// Whether the place is in the text of a `sql"..."`.
pub fn in_query(text: &str, line0: usize, col: usize) -> bool {
    text.contains("sql\"") && query_at(text, line0, col).is_some()
}

/// What a name of a query is.
#[derive(Debug, Clone, PartialEq)]
pub enum Found {
    Table(String),
    Column(String, String),
    /// A column some table of the query has, or none does (the table is
    /// unknown).
    LooseColumn(String),
    Function(String),
    Type(String),
    /// Given in the query: a table's alias (with its table) or a column's.
    Alias { name: String, table: Option<String>, line: usize, col: usize, len: usize },
}

/// The tables a query reads, with their aliases: (alias or name, table).
fn tables_of(toks: &[T]) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut k = 0;
    while k < toks.len() {
        let t = &toks[k];
        let starts = t.kind == K::Word && matches!(t.text.as_str(), "from" | "join" | "update" | "into") || (t.text == "," && in_from_list(toks, k));
        if starts && toks.get(k + 1).is_some_and(T::is_name) && !toks.get(k + 1).is_some_and(|n| n.text == "select" || n.text == "lateral") {
            let mut n = k + 1;
            while toks.get(n + 1).is_some_and(|t| t.text == ".") && toks.get(n + 2).is_some_and(T::is_name) {
                n += 2;
            }
            let table = short(&toks[n].text).to_string();
            let mut a = n + 1;
            if toks.get(a).is_some_and(|t| t.kind == K::Word && t.text == "as") {
                a += 1;
            }
            let alias = toks.get(a).filter(|t| t.is_name() && !(t.kind == K::Word && CLAUSES.contains(&t.text.as_str()))).map(|t| t.text.clone());
            out.push((alias.unwrap_or_else(|| table.clone()), table));
            k = n;
        }
        k += 1;
    }
    out
}

/// Whether the `,` at `k` separates tables of a `from` (nearer than any
/// `select`, `where`, ... and not inside parentheses).
fn in_from_list(toks: &[T], k: usize) -> bool {
    let mut depth = 0i32;
    for t in toks[..k].iter().rev() {
        match t.text.as_str() {
            ")" => depth += 1,
            "(" if depth == 0 => return false,
            "(" => depth -= 1,
            "from" if depth == 0 && t.kind == K::Word => return true,
            w if depth == 0 && t.kind == K::Word && CLAUSES.contains(&w) => return false,
            _ => {}
        }
    }
    false
}

/// What the name at the query's cursor is.
fn find(q: &Query, ix: &Index, catalog: Option<&Catalog>, externs: &[(String, Place)]) -> Option<Found> {
    let toks = tokens(&q.chars);
    let k = toks.iter().position(|t| t.start <= q.cursor && q.cursor <= t.end && t.is_name())?;
    let t = &toks[k];
    let name = t.text.clone();
    let text = |j: usize| toks.get(j).map_or("", |t| t.text.as_str());
    let tables = tables_of(&toks);
    let place_of = |t: &T| q.at[t.start].map(|(l, c)| (l, c - 1));
    let has_column = |table: &str, c: &str| {
        ix.columns.iter().any(|(t, n, _)| t == table && *n == c)
            || catalog.and_then(|cat| cat.relations.get(table)).is_some_and(|(_, r)| matches!(r, Relation::Table(cols) if cols.iter().any(|col| col.name == c)))
    };
    // `u.name`: the column of `u`'s table
    if k >= 2 && text(k - 1) == "." && toks[k - 2].is_name() {
        let q_name = &toks[k - 2].text;
        let table = tables.iter().find(|(a, _)| a == q_name).map(|(_, t)| t.clone()).unwrap_or_else(|| q_name.clone());
        return Some(Found::Column(table, name));
    }
    // `x::tier`: a type
    if k >= 1 && text(k - 1) == "::" {
        return Some(Found::Type(name));
    }
    // `f(...)`: a function (not `from t (`, `insert into t (a, b)`)
    let before = if k >= 1 { text(k - 1) } else { "" };
    if text(k + 1) == "(" && !matches!(before, "into" | "table" | "references") {
        if ix.functions.iter().any(|(f, _)| *f == name) || externs.iter().any(|(f, _)| f.to_lowercase() == name) || potion::sql::check::is_builtin(&name) || catalog.is_some_and(|c| c.functions.contains_key(&name)) {
            return Some(Found::Function(name));
        }
    }
    // An alias the query gives: `from users u`, `count(*) as n`
    let mut alias_place = None;
    for (j, d) in toks.iter().enumerate() {
        if j == k || !d.is_name() || d.text != name {
            continue;
        }
        let after_as = j >= 1 && text(j - 1) == "as";
        let table_alias = tables.iter().any(|(a, t)| *a == name && *t != name) && j >= 1 && toks[j - 1].is_name() && !after_as && !CLAUSES.contains(&text(j - 1));
        if after_as || table_alias {
            alias_place = Some((j, d));
            break;
        }
    }
    let defined_here = (tables.iter().any(|(a, t)| *a == name && *t != name) && k >= 1 && (text(k - 1) == "as" || (toks[k - 1].is_name() && !CLAUSES.contains(&text(k - 1)))))
        // `count(*) as n`: the name itself
        || (before == "as" && !tables.iter().any(|(_, t)| *t == name));
    if let Some((_, d)) = alias_place {
        let (line, col) = place_of(d)?;
        let table = tables.iter().find(|(a, _)| *a == name).map(|(_, t)| t.clone());
        return Some(Found::Alias { name, table, line, col, len: d.end - d.start });
    }
    if defined_here {
        let (line, col) = place_of(t)?;
        let table = tables.iter().find(|(a, _)| *a == name).map(|(_, t)| t.clone());
        return Some(Found::Alias { name, table, line, col, len: t.end - t.start });
    }
    let is_table = ix.tables.iter().any(|(n, _)| *n == name) || catalog.is_some_and(|c| c.relations.contains_key(&name));
    let is_column = |n: &str| ix.columns.iter().any(|(_, c, _)| c == n);
    // A table where one is named (`from users`), or one with no such column
    if is_table && (matches!(before, "from" | "join" | "update" | "into" | "table" | "references" | ",") || !is_column(&name)) {
        return Some(Found::Table(name));
    }
    if let Some((_, table)) = tables.iter().find(|(_, t)| has_column(t, &name)) {
        return Some(Found::Column(table.clone(), name));
    }
    if ix.types.iter().any(|(n, _)| *n == name) {
        return Some(Found::Type(name));
    }
    if let Some((table, _, _)) = ix.columns.iter().find(|(_, c, _)| *c == name) {
        return Some(Found::Column(table.clone(), name));
    }
    is_table.then_some(Found::Table(name.clone())).or((t.kind == K::Word && !CLAUSES.contains(&name.as_str())).then_some(Found::LooseColumn(name)))
}

/// The schema of the project of `path`: its index, its catalog, and the
/// functions of its `extern sql` blocks (name, place).
pub struct Schema {
    pub index: Index,
    pub catalog: Option<std::rc::Rc<potion::sql::Known>>,
    pub externs: Vec<(String, Place)>,
    pub extern_shown: Vec<(String, String)>,
}

pub fn schema(path: &Path, text: &str, open: &[(PathBuf, String)]) -> Option<Schema> {
    let known = match crate::project::sql_schema(path, text, open) {
        Ok(potion::sql::Schema::Given(k)) => Some(k),
        _ => None,
    };
    let files = match &known {
        Some(k) => k.setup.files.clone(),
        None => crate::project::toml_project(path)?.ok()?.sql_setup().ok()??.files,
    };
    let index = Index::read(&files);
    let mut externs = Vec::new();
    let mut extern_shown = Vec::new();
    for f in crate::project::files(path) {
        let s = match open.iter().find(|(p, _)| *p == f) {
            Some((_, s)) => s.clone(),
            None if f == path => text.to_string(),
            None => match std::fs::read_to_string(&f) {
                Ok(s) => s,
                Err(_) => continue,
            },
        };
        if !s.contains("extern") {
            continue;
        }
        let Ok(module) = potion::lexer::lex(&s).and_then(potion::parser::parse) else { continue };
        for b in module.sql_externs {
            for func in b.functions {
                // the name's place: after `function `
                let line = s.lines().nth(func.span.line - 1).unwrap_or("");
                let col = line.find(&func.name).map(|b| line[..b].chars().count()).unwrap_or(func.span.col - 1);
                externs.push((func.name.clone(), Place { file: f.clone(), line: func.span.line, col, len: func.name.chars().count() }));
                let params: Vec<String> = func.params.iter().map(|p| format!("{}: {}", p.name, p.ty)).collect();
                extern_shown.push((func.name.to_lowercase(), format!("function {}({}): {}", func.name, params.join(", "), func.ret)));
            }
        }
    }
    Some(Schema { index, catalog: known, externs, extern_shown })
}

/// Where the name at the place is made.
pub fn definition(s: &Schema, text: &str, path: &Path, line0: usize, col: usize) -> Option<Place> {
    let q = query_at(text, line0, col)?;
    let found = find(&q, &s.index, s.catalog.as_ref().map(|k| &k.catalog), &s.externs)?;
    let ix = &s.index;
    match found {
        Found::Table(n) => ix.tables.iter().find(|(t, _)| *t == n).map(|(_, p)| p.clone()),
        Found::Column(t, c) => ix.columns.iter().find(|(tt, cc, _)| *tt == t && *cc == c).or_else(|| ix.columns.iter().find(|(_, cc, _)| *cc == c)).map(|(_, _, p)| p.clone()),
        Found::LooseColumn(c) => ix.columns.iter().find(|(_, cc, _)| *cc == c).map(|(_, _, p)| p.clone()),
        Found::Function(f) => ix
            .functions
            .iter()
            .find(|(n, _)| *n == f)
            .map(|(_, p)| p.clone())
            .or_else(|| s.externs.iter().find(|(n, _)| n.to_lowercase() == f).map(|(_, p)| p.clone())),
        Found::Type(t) => ix.types.iter().find(|(n, _)| *n == t).map(|(_, p)| p.clone()),
        Found::Alias { line, col, len, .. } => Some(Place { file: path.to_path_buf(), line, col, len }),
    }
}

/// What the name at the place is, for a hover.
pub fn hover(s: &Schema, text: &str, line0: usize, col: usize) -> Option<String> {
    let q = query_at(text, line0, col)?;
    let catalog = s.catalog.as_ref().map(|k| &k.catalog);
    let found = find(&q, &s.index, catalog, &s.externs)?;
    let column_line = |table: &str, c: &str| -> Option<String> {
        let (_, r) = catalog?.relations.get(table)?;
        let Relation::Table(cols) = r else { return None };
        let col = cols.iter().find(|x| x.name == c)?;
        Some(format!("{}{}", col.ty.name(), if col.not_null { " not null" } else { "" }))
    };
    Some(match found {
        Found::Table(n) => {
            let mut out = format!("```sql\ntable {n}");
            if let Some((_, r)) = catalog.and_then(|c| c.relations.get(&n)) {
                match r {
                    Relation::Table(cols) => {
                        out.push_str(" (\n");
                        for (i, c) in cols.iter().enumerate() {
                            out.push_str(&format!("    {} {}{}{}\n", c.name, c.ty.name(), if c.not_null { " not null" } else { "" }, if i + 1 < cols.len() { "," } else { "" }));
                        }
                        out.push(')');
                    }
                    Relation::Query { .. } => out = format!("```sql\nview {n}"),
                }
            }
            out + "\n```"
        }
        Found::Column(t, c) => match column_line(&t, &c) {
            Some(ty) => format!("```sql\n{t}.{c} {ty}\n```"),
            None => format!("```sql\n{t}.{c}\n```"),
        },
        Found::LooseColumn(c) => {
            let owners: Vec<&String> = s.index.columns.iter().filter(|(_, cc, _)| *cc == c).map(|(t, _, _)| t).collect();
            if owners.is_empty() {
                return None;
            }
            format!("```sql\n{}.{c}\n```", owners[0])
        }
        Found::Function(f) => {
            if let Some((_, shown)) = s.extern_shown.iter().find(|(n, _)| *n == f) {
                format!("```potion\n{shown}\n```\n\nDeclared in an `extern sql` block.")
            } else if let Some(defs) = catalog.and_then(|c| c.functions.get(&f)) {
                let lines: Vec<String> = defs
                    .iter()
                    .map(|d| {
                        let args: Vec<String> = d.args.iter().map(|a| a.name()).collect();
                        let ret = match &d.ret {
                            FunctionRet::Scalar(t) => t.name(),
                            FunctionRet::Rows(cols) => format!("table ({})", cols.iter().map(|c| format!("{} {}", c.name, c.ty.name())).collect::<Vec<_>>().join(", ")),
                            FunctionRet::SetOf(t) => format!("setof {}", t.name()),
                            FunctionRet::Trigger => "trigger".into(),
                        };
                        format!("function {f}({}) returns {ret}", args.join(", "))
                    })
                    .collect();
                format!("```sql\n{}\n```", lines.join("\n"))
            } else if potion::sql::check::is_builtin(&f) {
                format!("```sql\n{f}(...)\n```\n\nA Postgres built-in function.")
            } else {
                return None;
            }
        }
        Found::Type(t) => {
            let c = catalog;
            if let Some(values) = c.and_then(|c| c.enums.get(&t)) {
                format!("```sql\ntype {t} as enum ({})\n```", values.iter().map(|v| format!("'{v}'")).collect::<Vec<_>>().join(", "))
            } else if let Some((base, not_null)) = c.and_then(|c| c.domains.get(&t)) {
                format!("```sql\ndomain {t} as {}{}\n```", base.name(), if *not_null { " not null" } else { "" })
            } else {
                format!("```sql\ntype {t}\n```")
            }
        }
        Found::Alias { name, table, .. } => match table {
            Some(t) if t != name => format!("```sql\n{name}\n```\n\nThe query's name for table `{t}`."),
            _ => format!("```sql\n{name}\n```\n\nA name the query gives."),
        },
    })
}

/// Tables, then the columns of the query's tables (all columns where it
/// names none), for completion at the place.
pub fn completions(s: &Schema, text: &str, line0: usize, col: usize) -> Option<Vec<(String, String, bool)>> {
    let q = query_at(text, line0, col)?;
    let toks = tokens(&q.chars);
    // the word being typed, and what is before it
    let mut start = q.cursor;
    while start > 0 && (q.chars[start - 1].is_alphanumeric() || q.chars[start - 1] == '_') {
        start -= 1;
    }
    let before: Vec<&T> = toks.iter().filter(|t| t.end <= start).collect();
    let last = before.last().map(|t| t.text.as_str()).unwrap_or("");
    let catalog = s.catalog.as_ref().map(|k| &k.catalog);
    let table_names: Vec<String> = {
        let mut v: Vec<String> = s.index.tables.iter().map(|(n, _)| n.clone()).collect();
        if let Some(c) = catalog {
            v.extend(c.relations.keys().cloned());
        }
        v.sort();
        v.dedup();
        v
    };
    let columns_of = |t: &str| -> Vec<String> {
        let mut v: Vec<String> = match catalog.and_then(|c| c.relations.get(t)) {
            Some((_, Relation::Table(cols))) => cols.iter().map(|c| c.name.clone()).collect(),
            _ => Vec::new(),
        };
        for (tt, c, _) in &s.index.columns {
            if tt == t && !v.contains(c) {
                v.push(c.clone());
            }
        }
        v
    };
    let mut out = Vec::new();
    // `u.`: that table's columns
    if last == "." && before.len() >= 2 && before[before.len() - 2].is_name() {
        let q_name = &before[before.len() - 2].text;
        let tables = tables_of(&toks);
        let table = tables.iter().find(|(a, _)| a == q_name).map(|(_, t)| t.clone()).unwrap_or_else(|| q_name.clone());
        return Some(columns_of(&table).into_iter().map(|c| (c, table.clone(), false)).collect());
    }
    if matches!(last, "from" | "join" | "update" | "into" | "table") {
        return Some(table_names.into_iter().map(|t| (t, "table".to_string(), true)).collect());
    }
    let tables = tables_of(&toks);
    let read: Vec<String> = if tables.is_empty() { table_names.clone() } else { tables.iter().map(|(_, t)| t.clone()).collect() };
    for t in &read {
        for c in columns_of(t) {
            if !out.iter().any(|(n, _, _): &(String, String, bool)| *n == c) {
                out.push((c, t.clone(), false));
            }
        }
    }
    out.extend(table_names.into_iter().map(|t| (t, "table".to_string(), true)));
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schema_places() {
        let sql = "create type tier as enum ('free');\ncreate table users (\n    id bigint primary key,\n    \"Name\" text,\n    check (id > 0),\n    tier tier default 'free'\n);\nalter table users add column last_ip inet, add email text;\ncreate or replace function score(a int) returns int as $$ select a; $$ language sql;\n";
        let ix = Index::read(&[(PathBuf::from("s.sql"), sql.to_string())]);
        let cols: Vec<(&str, usize, usize)> = ix.columns.iter().map(|(_, c, p)| (c.as_str(), p.line, p.col)).collect();
        assert_eq!(cols, [("id", 3, 4), ("Name", 4, 4), ("tier", 6, 4), ("last_ip", 8, 29), ("email", 8, 47)]);
        assert_eq!(ix.tables[0].1.line, 2);
        assert_eq!(ix.functions[0].0, "score");
        assert_eq!(ix.types[0].0, "tier");
    }

    #[test]
    fn names_of_a_query() {
        let sql = "create table users (id int, name text);\ncreate table orders (id int, user_id int, total int);\n";
        let ix = Index::read(&[(PathBuf::from("s.sql"), sql.to_string())]);
        let src = "module M {\n    function f(n: int): Sql -> sql\"select u.name, sum(o.total) as spent from users u join orders o on o.user_id = u.id where o.total > ${n} group by u.name order by spent\";\n}\n";
        let line = src.lines().nth(1).unwrap();
        let at = |needle: &str, off: usize, nth: usize| {
            let mut from = 0;
            for _ in 0..nth {
                from = line[from..].find(needle).unwrap() + from + 1;
            }
            line[from..].find(needle).unwrap() + from + off
        };
        let found = |c: usize| find(&query_at(src, 1, c).unwrap(), &ix, None, &[]);
        assert_eq!(found(at("u.name", 3, 0)), Some(Found::Column("users".into(), "name".into())));
        assert_eq!(found(at("users u", 1, 0)), Some(Found::Table("users".into())));
        assert!(matches!(found(at("u.name", 0, 0)), Some(Found::Alias { table: Some(t), .. }) if t == "users"));
        assert_eq!(found(at("sum(", 1, 0)), Some(Found::Function("sum".into())));
        assert!(matches!(found(at("by spent", 4, 0)), Some(Found::Alias { table: None, .. })));
        // after a `${...}`
        assert_eq!(found(at("u.name order", 3, 0)), Some(Found::Column("users".into(), "name".into())));
        assert_eq!(found(at("total >", 1, 0)), Some(Found::Column("orders".into(), "total".into())));
    }
}
