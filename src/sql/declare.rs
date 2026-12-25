//! `extern sql` blocks: the SQL functions and types they declare, added to
//! the schema that queries are checked against.
//!
//! A type in a function's declaration is a Potion type (`int`, `float`,
//! `string`, `bytes`, `bool`, `Date`, `DateTime`, `Json`, `list<T>`) or
//! the name of a SQL type: Postgres's own (`uuid`, `bigint`, `numeric`),
//! the schema's (an enum, a domain) or one declared with `type`. Potion's
//! `int`, `float` and `bool` are SQL's `int`, `float` and `bool` too
//! (`integer`, `double precision`, `boolean`). A result written `T` is
//! NULL only when an argument is; `Option<T>` can be NULL whatever they
//! are. Nothing here is compared with a database.

use std::path::Path;

use sqlparser::dialect::PostgreSqlDialect;
use sqlparser::parser::Parser;

use super::catalog::{base_name, Catalog, DeclaredFunction, DeclaredType, SqlType};
use crate::ast::{ExternSql, Type};
use crate::error::{CompileError, Span};

/// Adds the declarations of `blocks` (each with the path of its file, for
/// messages) to `catalog`. An error is in block `k` of them.
pub fn declare(catalog: &mut Catalog, blocks: &[(&Path, &ExternSql)]) -> Result<(), (usize, CompileError)> {
    let err = |k: usize, message: String, span: Span| Err((k, CompileError::new(message, span)));
    let place = |k: usize, span: Span| format!("{}:{}", blocks[k].0.display(), span.line);
    // The types first: a function may name one declared in another file.
    let mut seen: Vec<(String, usize, Span)> = Vec::new();
    for (k, (_, block)) in blocks.iter().enumerate() {
        for t in &block.types {
            let name = t.name.to_lowercase();
            if let Some((_, j, at)) = seen.iter().find(|(n, ..)| *n == name) {
                return err(k, format!("the SQL type `{name}` is declared twice: also in {}", place(*j, *at)), t.span);
            }
            let made = if catalog.enums.contains_key(&name) {
                Some("an enum")
            } else if catalog.domains.contains_key(&name) {
                Some("a domain")
            } else if catalog.composites.contains(&name) {
                Some("a composite type")
            } else {
                None
            };
            if let Some(what) = made {
                return err(k, format!("`{name}` is made by the schema's files ({what}): it is not declared here"), t.span);
            }
            match postgres_type(catalog, &name) {
                Some(SqlType::Other(_)) | None => {}
                Some(known) => {
                    let message = match super::check::potion_name(catalog, &known) {
                        Some(p) => format!("`{name}` is one of Postgres's own types, which Potion reads as `{p}`: it needs no declaration"),
                        None => format!("`{name}` is one of Postgres's own types, which Potion does not read yet: read it as text in the query, as in `::text`"),
                    };
                    return err(k, message, t.span);
                }
            }
            let declared = match &t.potion {
                Type::Bytes => DeclaredType::Bytes,
                Type::String => DeclaredType::Text,
                other => {
                    return err(
                        k,
                        format!("a SQL type of `extern sql` is read as `bytes` (its binary form, as with no `as`) or as `string` (its text), not as `{other}`"),
                        t.span,
                    )
                }
            };
            seen.push((name.clone(), k, t.span));
            catalog.declared_types.insert(name, declared);
        }
    }
    let mut seen: Vec<(String, Vec<SqlType>, usize, Span)> = Vec::new();
    for (k, (_, block)) in blocks.iter().enumerate() {
        for f in &block.functions {
            let name = f.name.to_lowercase();
            if super::check::is_builtin(&name) {
                return err(k, format!("`{name}` is one of Postgres's own functions, which Potion checks: it needs no declaration"), f.span);
            }
            if catalog.functions.contains_key(&name) {
                return err(k, format!("`{name}` is made by the schema's files (`create function`): it needs no declaration"), f.span);
            }
            let mut args = Vec::new();
            for p in &f.params {
                if option_of(&p.ty).is_some() {
                    return err(
                        k,
                        format!("write the type of `{}` without `Option`: any argument of a SQL function can be NULL (and then its result is NULL)", p.name),
                        p.span,
                    );
                }
                args.push(sql_type(catalog, &p.ty).map_err(|m| (k, CompileError::new(m, p.span)))?);
            }
            let (ret, null) = match (&f.ret, option_of(&f.ret)) {
                (Type::Void, _) => (SqlType::Void, false),
                (_, Some(inner)) => (sql_type(catalog, inner).map_err(|m| (k, CompileError::new(m, f.span)))?, true),
                (t, None) => (sql_type(catalog, t).map_err(|m| (k, CompileError::new(m, f.span)))?, false),
            };
            if let Some((.., j, at)) = seen.iter().find(|(n, a, ..)| *n == name && *a == args) {
                return err(k, format!("`{name}` is declared twice with these arguments: also in {}", place(*j, *at)), f.span);
            }
            seen.push((name.clone(), args.clone(), k, f.span));
            let params: Vec<String> = f.params.iter().map(|p| format!("{}: {}", p.name, p.ty)).collect();
            let shown = match &f.ret {
                Type::Void => format!("{name}({})", params.join(", ")),
                t => format!("{name}({}): {t}", params.join(", ")),
            };
            catalog.declared_functions.entry(name).or_default().push(DeclaredFunction { args, ret, null, shown });
        }
    }
    Ok(())
}

/// `T` of an `Option<T>`, as the parser gives it or spelled out.
fn option_of(t: &Type) -> Option<&Type> {
    match t {
        Type::Named(n, args) if n == "Option" && args.len() == 1 => Some(&args[0]),
        t => super::option_inner(t),
    }
}

/// The SQL type a type of a declaration stands for.
fn sql_type(catalog: &Catalog, t: &Type) -> Result<SqlType, String> {
    let wrong = |t: &Type| {
        format!(
            "`{t}` is not a type a SQL function can take or give here: write a Potion type (`int`, `float`, `string`, `bytes`, `bool`, `Date`, `DateTime`, `Json`, or a `list<...>` of one) or a SQL type (`uuid`, `bigint`, `numeric`, an enum of the schema, or one declared with `type`)"
        )
    };
    Ok(match t {
        Type::Int => SqlType::Integer,
        Type::Float => SqlType::Double,
        Type::String => SqlType::Text,
        Type::Bytes => SqlType::Bytea,
        Type::Bool => SqlType::Bool,
        Type::List(e) => SqlType::Array(Box::new(sql_type(catalog, e)?)),
        Type::Named(n, args) if args.is_empty() && n == "Date" => SqlType::Date,
        Type::Named(n, args) if args.is_empty() && n == "DateTime" => SqlType::TimestampTz,
        Type::Named(n, args) if args.is_empty() && n == "Json" => SqlType::Jsonb,
        Type::Rec(n, _) if n == "Json" || n.ends_with(".Json") => SqlType::Jsonb,
        Type::Struct(n, _) if n == "Date" => SqlType::Date,
        Type::Struct(n, _) if n == "DateTime" => SqlType::TimestampTz,
        Type::Named(n, args) if args.is_empty() && n.chars().next().is_some_and(|c| c.is_ascii_lowercase()) => {
            if catalog.declared_types.contains_key(n.as_str()) {
                SqlType::Other(n.clone())
            } else {
                match postgres_type(catalog, n) {
                    Some(SqlType::Other(o)) => {
                        let base = base_name(&o).to_string();
                        if catalog.declared_types.contains_key(&base) {
                            SqlType::Other(base)
                        } else {
                            return Err(format!(
                                "there is no SQL type `{n}` in the schema: declare it in an `extern sql` block, as in `type {n};` (read as `bytes`) or `type {n} as string;`"
                            ));
                        }
                    }
                    Some(known) => known,
                    None => return Err(wrong(t)),
                }
            }
        }
        t => return Err(wrong(t)),
    })
}

/// What Postgres (or the schema) means by the type name `name`, if it
/// reads as one.
fn postgres_type(catalog: &Catalog, name: &str) -> Option<SqlType> {
    let dialect = PostgreSqlDialect {};
    let mut parser = Parser::new(&dialect).try_with_sql(name).ok()?;
    let t = parser.parse_data_type().ok()?;
    // All of it: `double` alone is not `double precision`.
    if parser.peek_token().token != sqlparser::tokenizer::Token::EOF {
        return None;
    }
    Some(catalog.sql_type(&t))
}
