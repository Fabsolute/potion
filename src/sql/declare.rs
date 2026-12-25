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
//!
//! A type may also have structs (that implement `SqlValue`): `type
//! geometry(Point) as Point;` for the columns of these modifiers, `type
//! email as Email;` for a domain of the schema. A column of such a type
//! takes those structs, and its own form (see `Catalog::struct_forms`).

use std::path::Path;

use sqlparser::dialect::PostgreSqlDialect;
use sqlparser::parser::Parser;

use super::catalog::{base_name, Catalog, DeclaredFunction, DeclaredType, SqlType, StructForm};
use crate::ast::{ExternSql, Type};
use crate::error::{CompileError, Span};

/// Adds the declarations of `blocks` (each with the path of its file, for
/// messages) to `catalog`, as a whole build does: the structs of types
/// are resolved, and `types` tells the `Raw` of those that implement
/// `SqlValue`. An error is in block `k` of them.
pub fn declare_checked(catalog: &mut Catalog, blocks: &[(&Path, &ExternSql)], types: &super::Types) -> Result<(), (usize, CompileError)> {
    declare_in(catalog, blocks, Some(types))
}

/// [`declare_checked`] for an editor, which reads the blocks alone: the
/// structs of types are named as written, and not checked (a build checks
/// them). A type declared by its struct alone, `type ltree as Path;`,
/// takes both `bytes` and `string` (which it is stored as is not known).
pub fn declare(catalog: &mut Catalog, blocks: &[(&Path, &ExternSql)]) -> Result<(), (usize, CompileError)> {
    declare_in(catalog, blocks, None)
}

fn declare_in(catalog: &mut Catalog, blocks: &[(&Path, &ExternSql)], types: Option<&super::Types>) -> Result<(), (usize, CompileError)> {
    let err = |k: usize, message: String, span: Span| Err((k, CompileError::new(message, span)));
    let place = |k: usize, span: Span| format!("{}:{}", blocks[k].0.display(), span.line);
    // The types first: a function may name one declared in another file.
    // Each type itself before the structs of its modifiers.
    let mut seen: Vec<(String, Vec<String>, usize, Span)> = Vec::new();
    for with_modifiers in [false, true] {
        for (k, (_, block)) in blocks.iter().enumerate() {
            for t in block.types.iter().filter(|t| t.modifiers.is_empty() != with_modifiers) {
                let name = t.name.to_lowercase();
                let mods: Vec<String> = t.modifiers.iter().map(|m| m.to_lowercase()).collect();
                if let Some((.., j, at)) = seen.iter().find(|(n, m, ..)| *n == name && *m == mods) {
                    return err(k, format!("the SQL type `{}` is declared twice: also in {}", t.shown(), place(*j, *at)), t.span);
                }
                seen.push((name.clone(), mods.clone(), k, t.span));
                let form = match (&t.potion, types) {
                    (Type::Struct(s, args), Some(types)) => Some(struct_form(t, s, args, types).map_err(|m| (k, CompileError::new(m, t.span)))?),
                    // As written, in an editor.
                    (Type::Named(s, _) | Type::Struct(s, _), None) if s.starts_with(|c: char| c.is_ascii_uppercase()) => {
                        Some(StructForm { modifiers: Vec::new(), name: s.clone(), raw: None, shown: t.shown() })
                    }
                    _ => None,
                };
                if with_modifiers {
                    let Some(form) = form else {
                        return err(k, format!("a SQL type with modifiers is the type of a struct that implements `SqlValue`, as in `type {}({}) as Point;`, not of `{}`", name, t.modifiers.join(", "), t.potion), t.span);
                    };
                    let Some(stored) = catalog.declared_types.get(&name).copied() else {
                        let message = if catalog.enums.contains_key(&name) || catalog.domains.contains_key(&name) || catalog.composites.contains(&name) {
                            format!("`{name}` is made by the schema's files, and has no modifiers: only a type declared in `extern sql` has structs for its modifiers")
                        } else if matches!(postgres_type(catalog, &name), Some(known) if !matches!(known, SqlType::Other(_))) {
                            format!("`{name}` is one of Postgres's own types: only a type declared in `extern sql` has structs for its modifiers (a struct that implements `SqlValue` fits where its `Raw` fits)")
                        } else {
                            format!("declare `{name}` itself too, as in `type {name};` (stored as `bytes`) or `type {name} as string;`: the structs of its modifiers are stored as it is")
                        };
                        return err(k, message, t.span);
                    };
                    let want = match stored {
                        DeclaredType::Bytes => Type::Bytes,
                        DeclaredType::Text => Type::String,
                    };
                    if let Some(raw) = form.raw.as_ref().filter(|raw| **raw != want) {
                        return err(
                            k,
                            format!("`{}` is stored as `{raw}` (its `SqlValue<{raw}>`), and `{name}` as `{want}`: the structs of its modifiers are stored as it is", short(&form.name)),
                            t.span,
                        );
                    }
                    catalog.struct_types.entry(name).or_default().push(StructForm { modifiers: mods, ..form });
                    continue;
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
                // A domain's struct, stored as the domain's own type.
                if let (Some("a domain"), Some(form)) = (made, &form) {
                    let base = catalog.domains[&name].0.clone();
                    if let (Some(raw), Some(types)) = (&form.raw, types) {
                        if let Err(m) = super::check::fits_type(catalog, raw, &base, types) {
                            return err(k, format!("`{}` is stored as `{raw}` (its `SqlValue<{raw}>`), and the domain `{name}` is a `{}`{m}", short(&form.name), base.name()), t.span);
                        }
                    }
                    catalog.struct_types.entry(name).or_default().push(form.clone());
                    continue;
                }
                if let Some(what) = made {
                    let more = match (what, &form) {
                        ("a domain", None) => format!(": it is not declared here (a struct for its values is, as in `type {name} as Email;`)"),
                        ("an enum", Some(_)) => ": a struct that implements `SqlValue` with its values as atom literals fits its columns without a declaration".to_string(),
                        _ => ": it is not declared here".to_string(),
                    };
                    return err(k, format!("`{name}` is made by the schema's files ({what}){more}"), t.span);
                }
                match postgres_type(catalog, &name) {
                    Some(SqlType::Other(_)) | None => {}
                    Some(known) => {
                        let message = match (super::check::potion_name(catalog, &known), &form) {
                            (Some(p), Some(_)) => format!("`{name}` is one of Postgres's own types, which Potion reads as `{p}`: a struct that implements `SqlValue<{p}>` fits its columns without a declaration"),
                            (Some(p), None) => format!("`{name}` is one of Postgres's own types, which Potion reads as `{p}`: it needs no declaration"),
                            (None, _) => format!("`{name}` is one of Postgres's own types, which Potion does not read yet: read it as text in the query, as in `::text`"),
                        };
                        return err(k, message, t.span);
                    }
                }
                let stored = match form.as_ref().map(|f| f.raw.as_ref().unwrap_or(&Type::Bytes)).unwrap_or(&t.potion) {
                    Type::Bytes => DeclaredType::Bytes,
                    Type::String => DeclaredType::Text,
                    other => {
                        let message = match &form {
                            Some(f) => format!(
                                "`{}` is stored as `{other}` (its `SqlValue<{other}>`), and a SQL type of `extern sql` is stored as `bytes` (its binary form) or as `string` (its text)",
                                short(&f.name)
                            ),
                            None => format!(
                                "a SQL type of `extern sql` is read as `bytes` (its binary form, as with no `as`), as `string` (its text), or as a struct that implements `SqlValue`, not as `{other}`"
                            ),
                        };
                        return err(k, message, t.span);
                    }
                };
                catalog.declared_types.insert(name.clone(), stored);
                if let Some(form) = form {
                    catalog.struct_types.entry(name).or_default().push(form);
                }
            }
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

/// The struct `name<args>` of declaration `t`, which must implement
/// `SqlValue` (with no modifiers yet).
fn struct_form(t: &crate::ast::SqlTypeDecl, name: &str, args: &[Type], types: &super::Types) -> Result<StructForm, String> {
    let own = short(name);
    if !args.is_empty() {
        return Err(format!("the struct of a SQL type takes no type arguments (`{}`): declare a struct of its own for it", t.potion));
    }
    let Some(raw) = (types.sql_raw)(&t.potion) else {
        return Err(format!(
            "`{own}` does not implement `SqlValue`, which gives what a column stores: the struct of a SQL type does, as in `struct {own}(...): SqlValue<bytes> {{ ... }}`"
        ));
    };
    if (types.sql_raw)(&raw).is_some() {
        return Err(format!("`{own}` is stored as `{raw}`, another struct: the struct of a SQL type is stored as a value that its column holds, such as `bytes` or `string`"));
    }
    Ok(StructForm { modifiers: Vec::new(), name: name.to_string(), raw: Some(raw), shown: t.shown() })
}

/// A struct's name without its namespace.
fn short(name: &str) -> &str {
    name.rsplit('.').next().unwrap_or(name)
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
