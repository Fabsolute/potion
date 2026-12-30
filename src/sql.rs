//! `sql"..."` queries.
//!
//! A `sql"..."` literal is a value of type `Sql`: text, in which each
//! `${value}` is a parameter (sent apart from the text, never put into it)
//! or a `Sql` whose text and parameters go in there. On the BEAM it is
//! `{'$potion_sql', Parts}`: `Parts` a list of binaries (text) and
//! `{param, Value}` tuples, in order, with merged `Sql`s spliced in.
//! `Sql.text` (lib/Sql.potion) numbers the parameters (`$1`, `$2`, ... for
//! Postgres).
//!
//! A parameter's value is converted where the literal is, from its type:
//! an `Option` is unwrapped (`#none` is SQL NULL, and stays the atom `none`:
//! a driver turns it into its client's NULL, `nil` for Postgrex), atom
//! literals become their text (Postgres enums), and a list (an array) has
//! its elements converted. `int`, `float`, `string`, `bytes`, `bool`,
//! `Date`, `DateTime` and `Json` stay as they are: a driver converts the
//! last three to what its database client takes.
//!
//! The type checker tokenizes each literal's text as Postgres SQL: every
//! `${...}` must stand where a parameter can (not in a quoted string, a
//! quoted name or a comment), and the text has no parameters of its own
//! (`$1`). A program that uses `sql"..."` needs a `[sql]` section in
//! potion.toml: the schema its queries are checked against ([`Setup`]).

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

pub mod catalog;
pub mod check;
pub mod declare;
pub mod read;
mod roots;

pub use roots::{check_function, MAX_VARIANTS};

use sqlparser::dialect::PostgreSqlDialect;
use sqlparser::tokenizer::{Token, Tokenizer, Whitespace};

use crate::ast::{SqlLit, SqlPiece, Type};
use crate::error::{CompileError, Result, Span};

/// The only dialect for now.
pub const POSTGRES: &str = "postgres";

/// A project's `[sql]` section, its files read: what `sql"..."` queries
/// are checked against.
#[derive(Debug, Clone, Default)]
pub struct Setup {
    /// `dialect`: [`POSTGRES`].
    pub dialect: String,
    /// The schema files (path, text), in the order they are applied: a
    /// folder's `.sql` files by name, or the one file.
    pub files: Vec<(PathBuf, String)>,
    /// `migrate.database`: the database entry `potion migrate` uses
    /// (`"App.Db"`), when the supervisors have several.
    pub database: Option<String>,
}

/// The statements of a schema file, each with the line it starts at, as
/// `potion migrate` sends them one by one: split at the `;`s outside
/// strings, quoted names, `$$` bodies and comments, without the `;`s, and
/// with the comments before each left out.
pub fn split_statements(text: &str) -> std::result::Result<Vec<(usize, String)>, CompileError> {
    let lines: Vec<Vec<char>> = text.split('\n').map(|l| l.chars().collect()).collect();
    // A token's place (line and column from 1) as a char index in `text`.
    let starts: Vec<usize> = lines.iter().scan(0, |at, l| {
        let here = *at;
        *at += l.len() + 1;
        Some(here)
    }).collect();
    let index = |line: u64, col: u64| starts.get(line as usize - 1).map_or(0, |s| s + col as usize - 1);
    let chars: Vec<char> = text.chars().collect();
    let mut out = Vec::new();
    for (tokens, at) in catalog::statements(text)? {
        let last = tokens.iter().rev().find(|t| !matches!(t.token, sqlparser::tokenizer::Token::Whitespace(_))).expect("a statement has a token");
        let (from, to) = (index(at.line, at.column), index(last.span.end.line, last.span.end.column));
        // Each file is one transaction of `potion migrate`: a statement that
        // ends it, or begins another, would leave part of the file applied.
        let words: Vec<String> = tokens.iter().filter_map(|t| match &t.token {
            sqlparser::tokenizer::Token::Word(w) => Some(w.value.to_lowercase()),
            sqlparser::tokenizer::Token::Whitespace(_) => None,
            _ => Some(String::new()),
        }).take(2).collect();
        let control = match words.first().map(String::as_str) {
            Some(w @ ("begin" | "commit" | "rollback" | "end" | "abort" | "savepoint" | "release")) => Some(w.to_string()),
            Some(w @ ("start" | "prepare")) if words.get(1).map(String::as_str) == Some("transaction") => Some(format!("{w} transaction")),
            _ => None,
        };
        if let Some(word) = control {
            return Err(CompileError::new(
                format!("`{word}` in a schema file: `potion migrate` runs each file in a transaction of its own, so a file cannot begin, end or split one; put the statements that must be apart in files of their own"),
                catalog::span_at(at),
            ));
        }
        out.push((at.line as usize, chars[from..to.min(chars.len())].iter().collect::<String>()));
    }
    Ok(out)
}

#[cfg(test)]
mod split_tests {
    use super::split_statements;

    #[test]
    fn statements_of_a_file() {
        let text = "-- users\ncreate table users (name text default 'a; b');\n\ncreate function f() returns trigger as $$ begin return 1; end; $$ language plpgsql;\ncreate function g(x int) returns int language sql\nbegin atomic\n  select case when x > 0 then 1 else 2 end;\n  select 3;\nend;\n/* last */ create index on users (name)";
        let got = split_statements(text).unwrap();
        let lines: Vec<usize> = got.iter().map(|(l, _)| *l).collect();
        assert_eq!(lines, [2, 4, 5, 10]);
        assert_eq!(got[0].1, "create table users (name text default 'a; b')");
        assert!(got[1].1.ends_with("$$ language plpgsql"));
        assert!(got[2].1.starts_with("create function g") && got[2].1.ends_with("select 3;\nend"), "{}", got[2].1);
        assert_eq!(got[3].1, "create index on users (name)");
    }

    #[test]
    fn transaction_control_is_refused() {
        for text in ["commit;", "create table a (id int);\nBEGIN;", "start transaction;", "savepoint s;", "end;"] {
            let e = split_statements(text).unwrap_err();
            assert!(e.message.contains("in a schema file: `potion migrate` runs each file in a transaction of its own"), "{text}: {}", e.message);
        }
        assert!(split_statements("create table start (transaction int);").is_ok());
    }
}

/// A `[sql]` section with its schema read.
#[derive(Debug)]
pub struct Known {
    pub setup: Setup,
    pub catalog: catalog::Catalog,
}

impl Known {
    /// Reads the schema of `setup`; an error is in one of its files.
    pub fn read(setup: Setup) -> std::result::Result<Known, (PathBuf, String, CompileError)> {
        match catalog::Catalog::load(&setup.files) {
            Ok(catalog) => Ok(Known { setup, catalog }),
            Err(e) => {
                let (path, text) = setup.files[e.file].clone();
                Err((path, text, e.error))
            }
        }
    }
}

/// What the type checker knows of the schema while it checks a module.
#[derive(Debug, Clone, Default)]
pub enum Schema {
    /// Nothing (a tool that checks one file, such as the editor's): its
    /// absence is no error, and nothing is checked against it.
    #[default]
    Unknown,
    /// The program has no `[sql]` section: a `sql"..."` is an error.
    Missing,
    /// The program's `[sql]` section, its schema read.
    Given(Rc<Known>),
}

thread_local! {
    static SCHEMA: RefCell<Schema> = RefCell::new(Schema::Unknown);
}

/// Runs `f` with `schema` as what the type checker knows of the schema.
pub fn with_schema<R>(schema: Schema, f: impl FnOnce() -> R) -> R {
    let old = SCHEMA.with(|s| s.replace(schema));
    let out = f();
    SCHEMA.with(|s| s.replace(old));
    out
}

/// What the type checker knows of the schema now (see [`with_schema`]).
pub fn schema() -> Schema {
    SCHEMA.with(|s| s.borrow().clone())
}

/// The error for an `extern sql` block in a program without a `[sql]`
/// section.
pub fn missing_extern_error(span: Span) -> CompileError {
    CompileError::new(
        "an `extern sql` block declares SQL functions and types for the `sql\"...\"` queries, which are checked against a schema: it needs a project whose potion.toml has a `[sql]` section; see docs/sql.md",
        span,
    )
}

/// The error for a `sql"..."` in a program without a `[sql]` section.
pub fn missing_error(span: Span) -> CompileError {
    CompileError::new(
        "`sql\"...\"` is checked against the tables of a schema: it needs a project whose potion.toml has a `[sql]` section, with `dialect = \"postgres\"` and `schema = \"migrations\"` (a folder of `.sql` files, or one `.sql` file); see docs/sql.md",
        span,
    )
}

/// How a parameter's value goes to the database (see the module's notes).
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum Conv {
    /// As it is.
    Same,
    /// An atom literal: its text.
    AtomText,
    /// `Option<T>`: `#none` is NULL (the atom `none`), `Ok(v)` is `v`,
    /// converted.
    Option(Box<Conv>),
    /// A list, an array: each element converted.
    List(Box<Conv>),
    /// A struct that implements the lib's `SqlValue`: its module's
    /// `to_sql` gives the value, which is then converted.
    ToSql(String, Box<Conv>),
    /// A `SqlValue<Raw>` value: the `to_sql` of the struct it is, found
    /// when the program runs, then converted.
    ToSqlAny(Box<Conv>),
}

/// What the SQL code needs to know about the program's types, which the
/// type checker knows.
pub struct Types<'a> {
    /// Whether a type is the lib's `Json` (each module has its own copy of
    /// it, as `Shop.Json`) or a type of the same shape.
    pub is_json: &'a dyn Fn(&Type) -> bool,
    /// `Raw` of a struct that implements the lib's `SqlValue<Raw>`, or of
    /// a `SqlValue<Raw>` value.
    pub sql_raw: &'a dyn Fn(&Type) -> Option<Type>,
}

/// `T` of `Option<T>` (`(#ok, T) | #none`).
pub fn option_of(t: &Type) -> Option<&Type> {
    option_inner(t)
}

/// `T` of `Option<T>` (`(#ok, T) | #none`).
fn option_inner(t: &Type) -> Option<&Type> {
    let Type::Union(members) = t else { return None };
    match members.as_slice() {
        [Type::Tuple(items), Type::AtomLit(none)] | [Type::AtomLit(none), Type::Tuple(items)] if none == "none" => match items.as_slice() {
            [Type::AtomLit(ok), inner] if ok == "ok" => Some(inner),
            _ => None,
        },
        _ => None,
    }
}

/// How a `${value}` of type `t` goes into a query as a parameter, or why
/// it cannot.
pub fn param_conv(t: &Type, types: &Types) -> std::result::Result<Conv, String> {
    conv_of(t, types, &mut Vec::new())
}

/// [`param_conv`], with the structs whose `to_sql` it goes through.
fn conv_of(t: &Type, types: &Types, through: &mut Vec<Type>) -> std::result::Result<Conv, String> {
    let kinds = "a parameter is an `int`, `float`, `string`, `bytes`, `bool`, `Date`, `DateTime` or `Json`, atom literals (a Postgres enum), a struct that implements `SqlValue` (sent as its `to_sql` gives it), a `list` of those (an array), or an `Option` of those (`#none` is NULL); a `Sql` goes in as text and parameters";
    match t {
        Type::Int | Type::Int64 | Type::Float | Type::String | Type::Bytes | Type::Bool => Ok(Conv::Same),
        Type::Struct(name, _) if name == "Date" || name == "DateTime" => Ok(Conv::Same),
        Type::Rec(..) if (types.is_json)(t) => Ok(Conv::Same),
        Type::AtomLit(_) => Ok(Conv::AtomText),
        Type::Union(members) if members.iter().all(|m| matches!(m, Type::AtomLit(_))) => Ok(Conv::AtomText),
        Type::List(item) => match conv_of(item, types, through) {
            Ok(c) => Ok(Conv::List(Box::new(c))),
            Err(m) if !through.is_empty() => Err(m),
            Err(_) => Err(format!("`{t}` cannot be a SQL parameter: {kinds}")),
        },
        Type::Struct(..) | Type::Interface(..) if (types.sql_raw)(t).is_some() => {
            let raw = (types.sql_raw)(t).expect("a SqlValue");
            // NULL is the column's, and the check reads it from the
            // parameter's own type (an `Option<Email>`).
            if option_inner(&raw).is_some() {
                return Err(format!("`{t}` cannot be a SQL parameter: its `to_sql` gives `{raw}`, and a `SqlValue`'s `Raw` cannot be an `Option` (a query's NULL is `#none` of an `Option<{t}>`)"));
            }
            if through.contains(t) {
                return Err(format!("`{t}` cannot be a SQL parameter: its `to_sql` gives `{raw}`, which holds `{t}` again"));
            }
            through.push(t.clone());
            let then = conv_of(&raw, types, through).map_err(|m| {
                if m.contains("holds `") {
                    m
                } else {
                    format!("`{t}` cannot be a SQL parameter: its `to_sql` gives `{raw}`, and {kinds}")
                }
            })?;
            through.pop();
            Ok(match t {
                Type::Struct(name, _) => Conv::ToSql(crate::codegen::beam_module(name), Box::new(then)),
                _ => Conv::ToSqlAny(Box::new(then)),
            })
        }
        _ if option_inner(t).is_some() => {
            let inner = option_inner(t).expect("an option");
            if option_inner(inner).is_some() {
                return Err(format!("`{t}` cannot be a SQL parameter: an `Option` of an `Option` has two ways to be NULL"));
            }
            match conv_of(inner, types, through) {
                Ok(c) => Ok(Conv::Option(Box::new(c))),
                Err(m) if !through.is_empty() => Err(m),
                Err(_) => Err(format!("`{t}` cannot be a SQL parameter: {kinds}")),
            }
        }
        Type::Atom => Err(format!(
            "an `atom` cannot be a SQL parameter, as it could be any name: give its type as atom literals, as in `#free | #pro` (a Postgres enum), or send its text, `Atom.to_string(a)`"
        )),
        Type::Var(v) => Err(format!("a `{v}` cannot be a SQL parameter: the type of a parameter must be known where the query is written")),
        _ => Err(format!("`{t}` cannot be a SQL parameter: {kinds}")),
    }
}

/// What a token that swallowed a `${...}` is, for the error.
fn swallowed_by(token: &Token) -> Option<&'static str> {
    Some(match token {
        Token::Whitespace(Whitespace::SingleLineComment { .. } | Whitespace::MultiLineComment(_)) => "a comment",
        Token::Word(w) if w.quote_style.is_some() => "a quoted name",
        Token::DollarQuotedString(_) => "a `$$` string",
        Token::SingleQuotedString(_)
        | Token::DoubleQuotedString(_)
        | Token::EscapedStringLiteral(_)
        | Token::NationalStringLiteral(_)
        | Token::HexStringLiteral(_)
        | Token::UnicodeStringLiteral(_)
        | Token::SingleQuotedByteStringLiteral(_)
        | Token::DoubleQuotedByteStringLiteral(_)
        | Token::TripleSingleQuotedString(_)
        | Token::TripleDoubleQuotedString(_)
        | Token::SingleQuotedRawStringLiteral(_)
        | Token::DoubleQuotedRawStringLiteral(_) => "a quoted string",
        _ => return None,
    })
}

/// Checks the text of one literal on its own: it tokenizes as Postgres
/// SQL, and each `${...}` is a token of its own where a parameter can be
/// (not in a quoted string, a quoted name or a comment, nor run into a name,
/// a number or another `${...}`); the text has no parameters of its own.
pub fn check_text(lit: &SqlLit, span: Span) -> Result<()> {
    let word = |c: char| c.is_alphanumeric() || c == '_' || c == '$';
    // The text with `$1 `, `$2 `, ... for the `${...}`s, where each
    // character is in the source, and where each `$k` starts.
    let mut text: Vec<char> = Vec::new();
    let mut at: Vec<Span> = Vec::new();
    let mut holes: Vec<(usize, Span)> = Vec::new();
    for (k, piece) in lit.pieces.iter().enumerate() {
        match piece {
            SqlPiece::Text(t, spans) => {
                text.extend(t.chars());
                at.extend(spans.iter().copied());
            }
            SqlPiece::Value { at: open, .. } => {
                if let Some(c) = text.last().copied().filter(|c| word(*c)) {
                    return Err(CompileError::new(format!("put a space or an operator between `{c}` and `${{...}}`: a `${{...}}` is not part of a name or a number"), *open));
                }
                match lit.pieces.get(k + 1) {
                    Some(SqlPiece::Text(next, spans)) => {
                        if let Some(c) = next.chars().next().filter(|c| word(*c)) {
                            return Err(CompileError::new(format!("put a space or an operator between `${{...}}` and `{c}`: a `${{...}}` is not part of a name or a number"), spans[0]));
                        }
                    }
                    Some(SqlPiece::Value { at: other, .. }) => {
                        return Err(CompileError::new("put a space or an operator between two `${...}`s", *other));
                    }
                    None => {}
                }
                holes.push((text.len(), *open));
                let mark = format!("${} ", holes.len());
                at.extend(std::iter::repeat_n(*open, mark.chars().count()));
                text.extend(mark.chars());
            }
        }
    }
    let source: String = text.iter().collect();
    // A tokenizer's line and column, as an index into `text`.
    let mut line_starts = vec![0usize];
    for (i, c) in text.iter().enumerate() {
        if *c == '\n' {
            line_starts.push(i + 1);
        }
    }
    let index = |line: u64, column: u64| -> usize {
        let start = line_starts.get((line.max(1) - 1) as usize).copied().unwrap_or(text.len());
        (start + column.max(1) as usize - 1).min(text.len())
    };
    let place = |i: usize| at.get(i).or(at.last()).copied().unwrap_or(span);
    let dialect = PostgreSqlDialect {};
    let tokens = Tokenizer::new(&dialect, &source).tokenize_with_location().map_err(|e| {
        let i = index(e.location.line, e.location.column);
        CompileError::new(format!("this SQL is not valid: {}", e.message.to_lowercase()), place(i))
    })?;
    for t in &tokens {
        let start = index(t.span.start.line, t.span.start.column);
        let end = index(t.span.end.line, t.span.end.column);
        let hole = holes.iter().position(|(h, _)| *h == start);
        match (&t.token, hole) {
            (Token::Placeholder(p), Some(k)) if *p == format!("${}", k + 1) => continue,
            (Token::Placeholder(p), None) => {
                return Err(CompileError::new(
                    format!("a parameter is written as `${{value}}`: `{p}` in the text is not one (to write a `$` in a string, put it in quotes)"),
                    place(start),
                ))
            }
            _ => {}
        }
        // A `${...}` inside this token.
        if let Some((_, open)) = holes.iter().find(|(h, _)| *h >= start && *h < end) {
            let what = swallowed_by(&t.token).unwrap_or("another token");
            return Err(CompileError::new(
                format!("this `${{...}}` is in {what} of the SQL, where it would not be a parameter: put it outside, as in `name like ${{pattern}}` or `'%' || ${{text}} || '%'`"),
                *open,
            ));
        }
    }
    Ok(())
}
