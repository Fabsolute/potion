//! Whether the rows a checked query gives can be read as the type a call
//! that runs it asks for (`App.Db.all<User>(sql"...")`): a struct's fields
//! from the columns of the same names, or a value from the one column.
//! (What reads the rows when the program runs is `Potion.db@`, in
//! lib/Sql.potion.)

use super::catalog::{base_name, Catalog, DeclaredType, SqlType};
use super::check::{no_potion_type, potion_name, Output};
use crate::ast::Type;

/// What a call reads each row as.
#[derive(Debug, Clone)]
pub enum Target {
    /// A struct (its name, for messages): each field, its type, and whether
    /// it has a default (read when the query gives no column of its name).
    Row(String, Vec<(String, Type, bool)>),
    /// The value of the one column.
    Value(Type),
}

/// Checks that rows of `columns` can be read as `target`; the error is a
/// sentence.
pub fn check(catalog: &Catalog, columns: &[Output], target: &Target, types: &super::Types) -> Result<(), String> {
    let r = Reader { catalog, types };
    match target {
        Target::Value(t) => match columns {
            [c] => r.column(t, c).map_err(|m| format!("this query's column `{}` cannot be read as {} `{t}`: {m}", c.name, article(t))),
            _ => Err(format!(
                "{} `{t}` is read from a row of one column, and this query gives {}{}",
                capital(article(t)),
                columns.len(),
                shown(columns)
            )),
        },
        Target::Row(name, fields) => {
            for (field, t, default) in fields {
                let found: Vec<&Output> = columns.iter().filter(|c| c.name == *field).collect();
                match found.as_slice() {
                    [] if *default => {}
                    [] => {
                        return Err(format!(
                            "this query gives no column `{field}` for the field `{field}` of `{name}`{}: name one so, as in `... as {field}`, or give the field a default",
                            shown(columns)
                        ))
                    }
                    [c] => r.column(t, c).map_err(|m| format!("the field `{field}` of `{name}` cannot be read from this query's column `{field}`: {m}"))?,
                    _ => {
                        return Err(format!(
                            "this query gives {} columns named `{field}`, which the field `{field}` of `{name}` is read from: name them apart, as in `o.{field} as order_{field}`",
                            found.len()
                        ))
                    }
                }
            }
            Ok(())
        }
    }
}

/// `a` or `an`, before a type's name.
fn article(t: &Type) -> &'static str {
    match t.to_string().chars().next() {
        Some('a' | 'e' | 'i' | 'o' | 'u' | 'A' | 'E' | 'I' | 'O' | 'U') => "an",
        _ => "a",
    }
}

fn capital(word: &str) -> String {
    let mut c = word.chars();
    c.next().map(|f| f.to_uppercase().chain(c).collect()).unwrap_or_default()
}

/// ` (it gives `a`, `b`)`, or nothing for no columns.
fn shown(columns: &[Output]) -> String {
    if columns.is_empty() {
        return String::new();
    }
    format!(" (it gives {})", columns.iter().map(|c| format!("`{}`", c.name)).collect::<Vec<_>>().join(", "))
}

struct Reader<'a> {
    catalog: &'a Catalog,
    types: &'a super::Types<'a>,
}

impl Reader<'_> {
    /// A column read as a value of type `t`; the error is the end of a
    /// sentence.
    fn column(&self, t: &Type, c: &Output) -> Result<(), String> {
        match super::option_inner(t) {
            Some(inner) => self.value(inner, &c.ty),
            None if c.null => {
                let inner = self.value(t, &c.ty);
                Err(match inner {
                    Ok(()) => format!("it can be NULL, so it is read as an `Option<{t}>`"),
                    Err(m) => m,
                })
            }
            None => self.value(t, &c.ty),
        }
    }

    /// A value of SQL type `sql` read as type `t`.
    fn value(&self, t: &Type, sql: &SqlType) -> Result<(), String> {
        let own = potion_name(self.catalog, sql);
        let forms = self.catalog.struct_forms(sql);
        if own.is_none() && forms.is_none() {
            return Err(no_potion_type(sql));
        }
        let is = || match &own {
            Some(p) => format!("it is `{p}` in Potion"),
            None => "it has no Potion type".to_string(),
        };
        // A struct read by its `from_sql`.
        if let Some(raw) = (self.types.sql_raw)(t) {
            let Type::Struct(name, _) = t else {
                return Err(format!("a `{t}` may be any struct: read the struct the column holds"));
            };
            if let Some(forms) = forms {
                let short = |n: &str| n.rsplit('.').next().unwrap_or(n).to_string();
                if forms.iter().any(|f| f.name == *name || (f.raw.is_none() && name.ends_with(&format!(".{}", f.name)))) {
                    return Ok(());
                }
                let names: Vec<String> = forms.iter().map(|f| format!("`{}`", short(&f.name))).collect();
                return Err(if names.is_empty() {
                    format!("{}, and `extern sql` declares no struct for its modifiers", is())
                } else {
                    format!("{}, or {}, as `extern sql` declares it", is(), names.join(" or "))
                });
            }
            if let SqlType::Other(n) = sql.base() {
                if self.catalog.declared_types.contains_key(base_name(n)) {
                    return Err(format!("{}: a struct is read from it only where `extern sql` declares it for the type, as in `type {} as {};`", is(), base_name(n), name.rsplit('.').next().unwrap_or(name)));
                }
            }
            return self.value(&raw, sql).map_err(|m| format!("`{t}` is read by its `from_sql`, which takes a `{raw}`, and {m}"));
        }
        let declared = match sql.base() {
            SqlType::Other(n) => self.catalog.declared_types.get(base_name(n)).copied(),
            _ => None,
        };
        let ok = match (t, sql.base()) {
            (Type::Bytes, SqlType::Other(_)) => declared == Some(DeclaredType::Bytes),
            (Type::String, SqlType::Other(_)) => declared == Some(DeclaredType::Text),
            (Type::Int | Type::Int64, SqlType::SmallInt | SqlType::Integer | SqlType::BigInt) => true,
            (Type::Float, SqlType::Real | SqlType::Double) => true,
            (Type::String, SqlType::Numeric | SqlType::Text | SqlType::Uuid | SqlType::Unknown | SqlType::Enum(_)) => true,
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
                if let Some(missing) = labels.iter().find(|l| !atoms.contains(&l.as_str())) {
                    return Err(format!("{}, and `#{missing}` is a value of the enum `{name}` that the field does not take", is()));
                }
                true
            }
            (Type::List(item), SqlType::Array(elem)) => return self.value(item, elem),
            _ => false,
        };
        if ok {
            Ok(())
        } else {
            Err(is())
        }
    }
}
