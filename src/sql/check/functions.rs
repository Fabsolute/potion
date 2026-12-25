//! The Postgres functions a query may call without declaring them: their
//! arguments and what they give, as Postgres has them.

use sqlparser::ast::{Expr, Function};
use sqlparser::tokenizer::Location;

use super::{cat, fail, Cat, Checker, Res, Ty};
use crate::sql::catalog::SqlType;

/// `f(args)` if it is one of Postgres's own functions: its type, and
/// whether it can be NULL. `None`: it is not one.
pub(super) fn builtin(c: &mut Checker, f: &Function, name: &str, args: &[&Expr], want: Option<&SqlType>, place: Location) -> Res<Option<Ty>> {
    use SqlType::*;
    let n = args.len();
    let text = Text;
    // An aggregate of values that are not NULL is not NULL in a group
    // (which has rows), unless a `filter` can leave it none; a window's
    // frame can be empty.
    let grouped = c.grouped.last().copied().unwrap_or(false) && f.filter.is_none() && f.over.is_none();
    let aggregate = |null: bool| if grouped { null } else { true };
    let t = match name {
        // ---- Aggregates.
        "count" => {
            arity(name, n, 1, 1, place)?;
            c.expr(args[0], None)?;
            Ty::not_null(BigInt)
        }
        "sum" => {
            arity(name, n, 1, 1, place)?;
            let a = number(c, name, args[0], true)?;
            let t = match a.t.base() {
                SmallInt | Integer => BigInt,
                BigInt | Numeric => Numeric,
                Interval => Interval,
                other => other.clone(),
            };
            Ty::new(t, aggregate(a.null))
        }
        "avg" => {
            arity(name, n, 1, 1, place)?;
            let a = number(c, name, args[0], true)?;
            let t = match a.t.base() {
                Real | Double => Double,
                Interval => Interval,
                _ => Numeric,
            };
            Ty::new(t, aggregate(a.null))
        }
        "min" | "max" => {
            arity(name, n, 1, 1, place)?;
            let a = c.expr(args[0], want)?;
            Ty::new(a.t, aggregate(a.null))
        }
        "bool_and" | "bool_or" | "every" => {
            arity(name, n, 1, 1, place)?;
            let a = c.typed(args[0], &Bool)?;
            Ty::new(Bool, aggregate(a.null))
        }
        "string_agg" => {
            arity(name, n, 2, 2, place)?;
            let a = c.expr(args[0], Some(&text))?;
            let t = if matches!(a.t.base(), Bytea) { Bytea } else { Text };
            c.typed(args[1], &t)?;
            Ty::new(t, aggregate(a.null))
        }
        "array_agg" => {
            arity(name, n, 1, 1, place)?;
            let a = c.expr(args[0], None)?;
            Ty::new(Array(Box::new(a.t)), aggregate(false))
        }
        "json_agg" | "jsonb_agg" => {
            arity(name, n, 1, 1, place)?;
            c.expr(args[0], None)?;
            Ty::new(json(name), aggregate(false))
        }
        "json_object_agg" | "jsonb_object_agg" => {
            arity(name, n, 2, 2, place)?;
            c.expr(args[0], Some(&text))?;
            c.expr(args[1], None)?;
            Ty::new(json(name), aggregate(false))
        }
        "stddev" | "stddev_samp" | "stddev_pop" | "variance" | "var_samp" | "var_pop" => {
            arity(name, n, 1, 1, place)?;
            let a = number(c, name, args[0], false)?;
            // One row has no sample deviation: NULL.
            Ty::new(if matches!(a.t.base(), Real | Double) { Double } else { Numeric }, true)
        }
        "bit_and" | "bit_or" | "bit_xor" => {
            arity(name, n, 1, 1, place)?;
            let a = number(c, name, args[0], false)?;
            Ty::new(a.t.base().clone(), aggregate(a.null))
        }
        "percentile_cont" => {
            arity(name, n, 1, 1, place)?;
            c.typed(args[0], &Double)?;
            Ty::new(Double, true)
        }
        "percentile_disc" | "mode" => {
            arity(name, n, if name == "mode" { 0 } else { 1 }, 1, place)?;
            for a in args {
                c.typed(a, &Double)?;
            }
            let t = match f.within_group.first() {
                Some(o) => c.expr(&o.expr, None)?.t,
                None => return fail(format!("`{name}` takes its values from `within group (order by ...)`"), place),
            };
            Ty::new(t, true)
        }
        // ---- Window functions.
        "row_number" | "rank" | "dense_rank" => {
            arity(name, n, 0, 0, place)?;
            Ty::not_null(BigInt)
        }
        "percent_rank" | "cume_dist" => {
            arity(name, n, 0, 0, place)?;
            Ty::not_null(Double)
        }
        "ntile" => {
            arity(name, n, 1, 1, place)?;
            let a = c.typed(args[0], &Integer)?;
            Ty::new(Integer, a.null)
        }
        "lag" | "lead" => {
            arity(name, n, 1, 3, place)?;
            let a = c.expr(args[0], want)?;
            if n > 1 {
                c.typed(args[1], &Integer)?;
            }
            // No row there: the default, or NULL.
            let default_null = if n > 2 { c.typed(args[2], &a.t)?.null } else { true };
            Ty::new(a.t, a.null || default_null)
        }
        "first_value" | "last_value" => {
            arity(name, n, 1, 1, place)?;
            let a = c.expr(args[0], want)?;
            Ty::new(a.t, true)
        }
        "nth_value" => {
            arity(name, n, 2, 2, place)?;
            let a = c.expr(args[0], want)?;
            c.typed(args[1], &Integer)?;
            Ty::new(a.t, true)
        }
        // ---- NULL.
        "coalesce" | "greatest" | "least" => {
            arity(name, n, 1, usize::MAX, place)?;
            let tys = c.common_args(args, want)?;
            let t = tys[0].t.clone();
            if let Some(k) = tys.iter().position(|a| c.common(&a.t, &t).is_none()) {
                return fail(format!("the arguments of `{name}` are of one type: this is `{}`, and the first `{}`", tys[k].t.name(), t.name()), super::at(args[k]));
            }
            // NULL only if every argument is.
            Ty::new(t, tys.iter().all(|a| a.null))
        }
        "nullif" => {
            arity(name, n, 2, 2, place)?;
            let tys = c.common_args(args, want)?;
            Ty::new(tys[0].t.clone(), true)
        }
        // ---- Text.
        "lower" | "upper" | "initcap" | "reverse" | "quote_ident" | "quote_literal" => {
            arity(name, n, 1, 1, place)?;
            texts(c, args, Text)?
        }
        "quote_nullable" => {
            arity(name, n, 1, 1, place)?;
            c.expr(args[0], Some(&text))?;
            Ty::not_null(Text)
        }
        "md5" => {
            arity(name, n, 1, 1, place)?;
            let a = c.expr(args[0], Some(&text))?;
            Ty::new(Text, a.null)
        }
        "btrim" | "ltrim" | "rtrim" => {
            arity(name, n, 1, 2, place)?;
            texts(c, args, Text)?
        }
        "length" | "char_length" | "character_length" | "octet_length" | "bit_length" => {
            arity(name, n, 1, 1, place)?;
            let a = c.expr(args[0], Some(&text))?;
            if !matches!(cat(&a.t), Cat::Text | Cat::Bytes | Cat::Unknown) {
                return fail(format!("`{name}` takes text, not `{}`", a.t.name()), super::at(args[0]));
            }
            Ty::new(Integer, a.null)
        }
        "substr" => {
            arity(name, n, 2, 3, place)?;
            mixed(c, args, &[Text, Integer, Integer], Text)?
        }
        "replace" | "translate" => {
            arity(name, n, 3, 3, place)?;
            texts(c, args, Text)?
        }
        "concat" => {
            for a in args {
                c.expr(a, Some(&text))?;
            }
            // NULLs are left out.
            Ty::not_null(Text)
        }
        "concat_ws" => {
            arity(name, n, 1, usize::MAX, place)?;
            let sep = c.typed(args[0], &Text)?;
            for a in &args[1..] {
                c.expr(a, Some(&text))?;
            }
            Ty::new(Text, sep.null)
        }
        "format" => {
            arity(name, n, 1, usize::MAX, place)?;
            let form = c.typed(args[0], &Text)?;
            for a in &args[1..] {
                c.expr(a, Some(&text))?;
            }
            Ty::new(Text, form.null)
        }
        "left" | "right" | "repeat" => {
            arity(name, n, 2, 2, place)?;
            mixed(c, args, &[Text, Integer], Text)?
        }
        "lpad" | "rpad" => {
            arity(name, n, 2, 3, place)?;
            mixed(c, args, &[Text, Integer, Text], Text)?
        }
        "split_part" => {
            arity(name, n, 3, 3, place)?;
            mixed(c, args, &[Text, Text, Integer], Text)?
        }
        "strpos" => {
            arity(name, n, 2, 2, place)?;
            texts(c, args, Integer)?
        }
        "starts_with" => {
            arity(name, n, 2, 2, place)?;
            texts(c, args, Bool)?
        }
        "ascii" => {
            arity(name, n, 1, 1, place)?;
            texts(c, args, Integer)?
        }
        "chr" => {
            arity(name, n, 1, 1, place)?;
            mixed(c, args, &[Integer], Text)?
        }
        "regexp_replace" => {
            arity(name, n, 3, 4, place)?;
            texts(c, args, Text)?
        }
        "regexp_like" => {
            arity(name, n, 2, 3, place)?;
            texts(c, args, Bool)?
        }
        "regexp_match" => {
            arity(name, n, 2, 3, place)?;
            let t = texts(c, args, Array(Box::new(Text)))?;
            // No match: NULL.
            Ty::new(t.t, true)
        }
        "regexp_count" => {
            arity(name, n, 2, 2, place)?;
            texts(c, args, Integer)?
        }
        "regexp_substr" => {
            arity(name, n, 2, 2, place)?;
            let t = texts(c, args, Text)?;
            Ty::new(t.t, true)
        }
        "string_to_array" => {
            arity(name, n, 2, 3, place)?;
            texts(c, args, Array(Box::new(Text)))?
        }
        "array_to_string" => {
            arity(name, n, 2, 3, place)?;
            let a = array(c, name, args[0])?;
            for x in &args[1..] {
                c.typed(x, &Text)?;
            }
            Ty::new(Text, a.null)
        }
        "to_char" => {
            arity(name, n, 2, 2, place)?;
            let a = c.expr(args[0], None)?;
            c.typed(args[1], &Text)?;
            Ty::new(Text, a.null)
        }
        "to_number" => {
            arity(name, n, 2, 2, place)?;
            texts(c, args, Numeric)?
        }
        "to_date" => {
            arity(name, n, 2, 2, place)?;
            texts(c, args, Date)?
        }
        "to_timestamp" => {
            arity(name, n, 1, 2, place)?;
            if n == 1 {
                mixed(c, args, &[Double], TimestampTz)?
            } else {
                texts(c, args, TimestampTz)?
            }
        }
        "encode" => {
            arity(name, n, 2, 2, place)?;
            mixed(c, args, &[Bytea, Text], Text)?
        }
        "decode" => {
            arity(name, n, 2, 2, place)?;
            texts(c, args, Bytea)?
        }
        "sha224" | "sha256" | "sha384" | "sha512" => {
            arity(name, n, 1, 1, place)?;
            mixed(c, args, &[Bytea], Bytea)?
        }
        "gen_random_uuid" => {
            arity(name, n, 0, 0, place)?;
            Ty::not_null(Uuid)
        }
        // ---- Numbers.
        "abs" => {
            arity(name, n, 1, 1, place)?;
            number(c, name, args[0], false)?
        }
        "ceil" | "ceiling" | "floor" | "sign" | "sqrt" | "cbrt" | "exp" | "ln" | "log10" => {
            arity(name, n, 1, 1, place)?;
            let a = number(c, name, args[0], false)?;
            Ty::new(float_or_numeric(&[&a]), a.null)
        }
        "round" | "trunc" => {
            arity(name, n, 1, 2, place)?;
            if n == 2 {
                let a = c.typed(args[0], &Numeric)?;
                let b = c.typed(args[1], &Integer)?;
                Ty::new(Numeric, a.null || b.null)
            } else {
                let a = number(c, name, args[0], false)?;
                Ty::new(float_or_numeric(&[&a]), a.null)
            }
        }
        "log" | "power" | "pow" => {
            arity(name, n, if name == "log" { 1 } else { 2 }, 2, place)?;
            let tys = args.iter().map(|a| number(c, name, a, false)).collect::<Res<Vec<_>>>()?;
            let refs: Vec<&Ty> = tys.iter().collect();
            Ty::new(float_or_numeric(&refs), tys.iter().any(|t| t.null))
        }
        "mod" => {
            arity(name, n, 2, 2, place)?;
            let a = number(c, name, args[0], false)?;
            let b = number(c, name, args[1], false)?;
            Ty::new(super::wider(&a.t, &b.t), a.null || b.null)
        }
        "div" => {
            arity(name, n, 2, 2, place)?;
            mixed(c, args, &[Numeric, Numeric], Numeric)?
        }
        "random" | "pi" => {
            arity(name, n, 0, 0, place)?;
            Ty::not_null(Double)
        }
        "sin" | "cos" | "tan" | "cot" | "asin" | "acos" | "atan" | "degrees" | "radians" => {
            arity(name, n, 1, 1, place)?;
            mixed(c, args, &[Double], Double)?
        }
        "atan2" => {
            arity(name, n, 2, 2, place)?;
            mixed(c, args, &[Double, Double], Double)?
        }
        // ---- Dates and times.
        "now" | "current_timestamp" | "transaction_timestamp" | "statement_timestamp" | "clock_timestamp" => {
            arity(name, n, 0, 1, place)?;
            Ty::not_null(TimestampTz)
        }
        "current_date" => Ty::not_null(Date),
        "localtimestamp" => Ty::not_null(Timestamp),
        "localtime" => Ty::not_null(Time),
        "current_time" => Ty::not_null(Other("time with time zone".into())),
        "date_trunc" | "date_bin" => {
            arity(name, n, 2, 3, place)?;
            let field = if name == "date_trunc" { Text } else { Interval };
            c.typed(args[0], &field)?;
            let a = c.expr(args[1], None)?;
            let t = match a.t.base() {
                Date => TimestampTz,
                TimestampTz | Timestamp | Interval => a.t.base().clone(),
                Unknown => Unknown,
                other => return fail(format!("`{name}` takes a date or a time, not `{}`", other.name()), super::at(args[1])),
            };
            if n == 3 {
                let third = if name == "date_trunc" { Text } else { t.clone() };
                c.typed(args[2], &third)?;
            }
            Ty::new(t, a.null)
        }
        "date_part" => {
            arity(name, n, 2, 2, place)?;
            c.typed(args[0], &Text)?;
            let a = c.expr(args[1], None)?;
            Ty::new(Double, a.null)
        }
        "age" => {
            arity(name, n, 1, 2, place)?;
            let mut null = false;
            for a in args {
                null |= c.expr(a, None)?.null;
            }
            Ty::new(Interval, null)
        }
        "make_date" => {
            arity(name, n, 3, 3, place)?;
            mixed(c, args, &[Integer, Integer, Integer], Date)?
        }
        "make_timestamptz" => {
            arity(name, n, 6, 7, place)?;
            mixed(c, args, &[Integer, Integer, Integer, Integer, Integer, Double, Text], TimestampTz)?
        }
        "justify_days" | "justify_hours" | "justify_interval" => {
            arity(name, n, 1, 1, place)?;
            mixed(c, args, &[Interval], Interval)?
        }
        // ---- JSON.
        "to_json" | "to_jsonb" => {
            arity(name, n, 1, 1, place)?;
            let a = c.expr(args[0], None)?;
            Ty::new(json(name), a.null)
        }
        "json_build_object" | "jsonb_build_object" | "json_build_array" | "jsonb_build_array" => {
            if name.ends_with("object") && n % 2 == 1 {
                return fail(format!("`{name}` takes keys and values, in pairs"), place);
            }
            for a in args {
                c.expr(a, Some(&text))?;
            }
            Ty::not_null(json(name))
        }
        "row_to_json" => {
            arity(name, n, 1, 2, place)?;
            let a = c.expr(args[0], None)?;
            Ty::new(Json, a.null)
        }
        "jsonb_set" | "jsonb_insert" => {
            arity(name, n, 3, 4, place)?;
            mixed(c, args, &[Jsonb, Array(Box::new(Text)), Jsonb, Bool], Jsonb)?
        }
        "json_typeof" | "jsonb_typeof" => {
            arity(name, n, 1, 1, place)?;
            let a = c.typed(args[0], &json(name))?;
            Ty::new(Text, a.null)
        }
        "json_array_length" | "jsonb_array_length" => {
            arity(name, n, 1, 1, place)?;
            let a = c.typed(args[0], &json(name))?;
            Ty::new(Integer, a.null)
        }
        "json_strip_nulls" | "jsonb_strip_nulls" => {
            arity(name, n, 1, 1, place)?;
            let a = c.typed(args[0], &json(name))?;
            Ty::new(json(name), a.null)
        }
        "jsonb_pretty" => {
            arity(name, n, 1, 1, place)?;
            let a = c.typed(args[0], &Jsonb)?;
            Ty::new(Text, a.null)
        }
        "json_extract_path" | "jsonb_extract_path" | "json_extract_path_text" | "jsonb_extract_path_text" => {
            arity(name, n, 2, usize::MAX, place)?;
            c.typed(args[0], &json(name))?;
            for a in &args[1..] {
                c.typed(a, &Text)?;
            }
            // A path that is not there: NULL.
            Ty::new(if name.ends_with("_text") { Text } else { json(name) }, true)
        }
        // ---- Arrays.
        "array_length" | "array_upper" | "array_lower" => {
            arity(name, n, 2, 2, place)?;
            array(c, name, args[0])?;
            c.typed(args[1], &Integer)?;
            // An empty array: NULL.
            Ty::new(Integer, true)
        }
        "cardinality" => {
            arity(name, n, 1, 1, place)?;
            let a = array(c, name, args[0])?;
            Ty::new(Integer, a.null)
        }
        "array_position" => {
            arity(name, n, 2, 3, place)?;
            let a = array(c, name, args[0])?;
            c.typed(args[1], &element(&a.t))?;
            if n == 3 {
                c.typed(args[2], &Integer)?;
            }
            Ty::new(Integer, true)
        }
        "array_positions" => {
            arity(name, n, 2, 2, place)?;
            let a = array(c, name, args[0])?;
            c.typed(args[1], &element(&a.t))?;
            Ty::new(Array(Box::new(Integer)), a.null)
        }
        "array_append" | "array_remove" => {
            arity(name, n, 2, 2, place)?;
            let a = array(c, name, args[0])?;
            c.typed(args[1], &element(&a.t))?;
            Ty::new(a.t, a.null)
        }
        "array_replace" => {
            arity(name, n, 3, 3, place)?;
            let a = array(c, name, args[0])?;
            c.typed(args[1], &element(&a.t))?;
            c.typed(args[2], &element(&a.t))?;
            Ty::new(a.t, a.null)
        }
        "array_prepend" => {
            arity(name, n, 2, 2, place)?;
            let a = array(c, name, args[1])?;
            c.typed(args[0], &element(&a.t))?;
            Ty::new(a.t, a.null)
        }
        "array_cat" => {
            arity(name, n, 2, 2, place)?;
            let a = array(c, name, args[0])?;
            let b = c.typed(args[1], &a.t)?;
            Ty::new(a.t, a.null && b.null)
        }
        // A function of rows in the select list: one row each.
        "unnest" => {
            arity(name, n, 1, 1, place)?;
            let a = array(c, name, args[0])?;
            Ty::new(element(&a.t), false)
        }
        "generate_series" => {
            arity(name, n, 2, 3, place)?;
            let tys = c.common_args(&args[..2], None)?;
            if tys[0].t == Unknown {
                return fail("give `generate_series`'s values a type, as in `${n}::int`", place);
            }
            if n == 3 {
                let step = if matches!(cat(&tys[0].t), Cat::Time) { Interval } else { tys[0].t.clone() };
                c.typed(args[2], &step)?;
            }
            Ty::not_null(tys[0].t.clone())
        }
        // ---- Sequences.
        "nextval" | "currval" | "setval" => {
            arity(name, n, 1, 3, place)?;
            c.typed(args[0], &Text)?;
            for a in &args[1..] {
                c.expr(a, Some(&BigInt))?;
            }
            Ty::not_null(BigInt)
        }
        "lastval" => {
            arity(name, n, 0, 0, place)?;
            Ty::not_null(BigInt)
        }
        _ => return Ok(None),
    };
    Ok(Some(t))
}

/// `json_...` gives `json`, `jsonb_...` `jsonb`.
fn json(name: &str) -> SqlType {
    if name.starts_with("jsonb") || name.contains("_jsonb") {
        SqlType::Jsonb
    } else {
        SqlType::Json
    }
}

fn arity(name: &str, n: usize, min: usize, max: usize, place: Location) -> Res<()> {
    if n >= min && n <= max {
        return Ok(());
    }
    let count = if min == max {
        format!("{min} argument{}", if min == 1 { "" } else { "s" })
    } else if max == usize::MAX {
        format!("at least {min} argument{}", if min == 1 { "" } else { "s" })
    } else {
        format!("{min} to {max} arguments")
    };
    fail(format!("`{name}` takes {count}, not {n}"), place)
}

/// Text arguments, and a result NULL when one of them is.
fn texts(c: &mut Checker, args: &[&Expr], result: SqlType) -> Res<Ty> {
    let mut null = false;
    for a in args {
        null |= c.typed(a, &SqlType::Text)?.null;
    }
    Ok(Ty::new(result, null))
}

/// Arguments of these types (one each), and a result NULL when one of
/// them is.
fn mixed(c: &mut Checker, args: &[&Expr], types: &[SqlType], result: SqlType) -> Res<Ty> {
    let mut null = false;
    for (a, t) in args.iter().zip(types) {
        null |= c.typed(a, t)?.null;
    }
    Ok(Ty::new(result, null))
}

/// A number (or, with `interval`, also an interval). A parameter here
/// has no type Postgres can tell, as these functions take every kind of
/// number.
fn number(c: &mut Checker, name: &str, e: &Expr, interval: bool) -> Res<Ty> {
    let t = c.expr(e, None)?;
    match cat(&t.t) {
        Cat::Number | Cat::Unknown => Ok(t),
        Cat::Interval if interval => Ok(t),
        _ => fail(format!("`{name}` takes a number, not `{}`", t.t.name()), super::at(e)),
    }
}

/// `double precision`, or `numeric` if one of them is.
fn float_or_numeric(tys: &[&Ty]) -> SqlType {
    if tys.iter().any(|t| matches!(t.t.base(), SqlType::Numeric)) {
        SqlType::Numeric
    } else {
        SqlType::Double
    }
}

fn array(c: &mut Checker, name: &str, e: &Expr) -> Res<Ty> {
    let t = c.expr(e, None)?;
    match t.t.base() {
        SqlType::Array(_) => Ok(t),
        SqlType::Unknown => fail(format!("give `{name}`'s array a type, as in `${{ids}}::bigint[]`"), super::at(e)),
        other => fail(format!("`{name}` takes an array, not `{}`", other.name()), super::at(e)),
    }
}

fn element(t: &SqlType) -> SqlType {
    match t.base() {
        SqlType::Array(e) => (**e).clone(),
        _ => SqlType::Unknown,
    }
}
