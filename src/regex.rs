//! Regex literals (`r"\d+"i`) are checked at build time by the regex engine
//! the program will use: Erlang's own `re`, asked once for every literal
//! of a build.

use crate::ast::{Expr, ExprKind, Module, Stmt};
use crate::error::{CompileError, Span};
use std::process::Command;

/// A regex literal: its pattern, flags and where it is.
#[derive(Debug, Clone)]
pub struct Literal {
    pub pattern: String,
    pub flags: String,
    pub span: Span,
}

/// The regex literals of a module, each once.
pub fn literals(module: &Module) -> Vec<Literal> {
    fn expr(e: &Expr, out: &mut Vec<Literal>) {
        if let ExprKind::Regex(pattern, flags) = &e.kind {
            if !out.iter().any(|l| l.span == e.span) {
                out.push(Literal { pattern: pattern.clone(), flags: flags.clone(), span: e.span });
            }
        }
        e.children().into_iter().for_each(|c| expr(c, out));
        e.blocks().into_iter().flatten().for_each(|s| stmt(s, out));
    }
    fn stmt(s: &Stmt, out: &mut Vec<Literal>) {
        s.exprs().into_iter().for_each(|e| expr(e, out));
        s.blocks().into_iter().flatten().for_each(|s| stmt(s, out));
    }
    let mut out = Vec::new();
    for f in &module.functions {
        f.params.iter().filter_map(|p| p.default.as_ref()).for_each(|d| expr(d, &mut out));
        f.body.iter().for_each(|s| stmt(s, &mut out));
    }
    for field in module.fields.iter().flatten() {
        if let Some(d) = &field.default {
            expr(d, &mut out);
        }
    }
    out
}

/// Compiles every literal with `re` (one `erl` for all of them). Gives the
/// index of the first bad one with its error, pointing at the place in the
/// pattern. When `erl` cannot be run nothing is checked (building then
/// fails on its own, as `erlc` is missing too).
pub fn check(all: &[Literal]) -> Result<(), (usize, CompileError)> {
    if all.is_empty() {
        return Ok(());
    }
    let terms: Vec<String> = all
        .iter()
        .map(|l| {
            let bytes: Vec<String> = l.pattern.bytes().map(|b| b.to_string()).collect();
            format!("{{<<{}>>,[{}]}}", bytes.join(","), crate::codegen::regex_options(&l.flags).join(","))
        })
        .collect();
    let script = format!(
        "lists:foreach(fun({{P, O}}) -> case re:compile(P, O) of {{ok, _}} -> io:format(\"ok~n\"); {{error, {{M, At}}}} -> io:format(\"~w ~s~n\", [At, M]) end end, [{}]), halt().",
        terms.join(",")
    );
    let erl = std::env::var("ERL").unwrap_or_else(|_| "erl".to_string());
    let Ok(out) = Command::new(&erl).args(["-noshell", "-eval", &script]).output() else {
        return Ok(());
    };
    let text = String::from_utf8_lossy(&out.stdout);
    for (k, line) in text.lines().enumerate().take(all.len()) {
        if line == "ok" {
            continue;
        }
        let (at, message) = line.split_once(' ').unwrap_or(("0", line));
        let at: usize = at.parse().unwrap_or(0);
        let l = &all[k];
        // `re` counts bytes; the column counts characters, after `r"`.
        let before = l.pattern.char_indices().take_while(|(i, _)| *i < at).count();
        let mut span = l.span;
        span.col += 2 + before.saturating_sub(1);
        return Err((k, CompileError::new(format!("this regex is not valid: {message}"), span)));
    }
    Ok(())
}
