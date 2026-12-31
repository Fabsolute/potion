//! Recursive-descent parser producing the AST.
//!
//! Grammar (v0.1):
//!
//! ```text
//! file     := header extern* module extern* | extern+   (a file of only externs shares them)
//! header   := ("namespace" path ";")? ("use" path ";")*  (contextual words)
//! path     := IDENT ("." IDENT)*
//! module   := "pure"? "module" IDENT "{" function* "}"
//! extern   := "extern" "elixir"? "module" IDENT ("." IDENT)* ("as" IDENT)? "{" extern_fn* "}"
//!           | "extern" "rust" "module" IDENT ("::" IDENT)* ("as" IDENT)? "{" ("export"? "pure" "function" ...)* "}"   (`rust`, `elixir` contextual; `pure` required; types int64/float/bool)
//!             (dotted names only for Elixir; without `as` the last segment is the name, like Elixir's `alias`)
//!           | "extern" "sql" "{" ("function" IDENT "(" params? ")" (":" type)? ";" | "type" IDENT ("as" type)? ";")* "}"   (`sql`, `type` contextual)
//! extern_fn:= "export"? "unchecked"? "function" IDENT ("as" IDENT)? tparams? "(" params? ")" (":" type)? ";"
//! function := "export"? ("pure" | "inline")? "function" IDENT tparams? "(" params? ")" (":" type)? block
//! tparams  := "<" IDENT ("," IDENT)* ">"                   (type parameters, uppercase first letter)
//! typedecl := "export"? "type" IDENT tparams? "=" type ";"   (inside a module; `type` is contextual)
//!           | "export"? "native" "type" IDENT tparams? ";"   (only in lib/Core.potion; `native` is contextual)
//! function := ... | "export"? "native" "function" IDENT tparams? "(" params ")" (":" type)? ("receives" type)? ";"   (only in lib/Core.potion)
//! params   := param ("," param)*
//! param    := IDENT ":" type
//! type     := "int" | "int64" | "float" | "bool" | "void" | "atom" | "string" | "list" "<" type ">"
//!           | "map" "<" type "," type ">" | "(" type "," (type ("," type)* ","?)? ")"
//!           | ":" IDENT | type "|" type | path ("<" type ("," type)* ">")?   (atom literal, union, named; `Shop.Price`)
//!           | "(" (type ("," type)*)? ")" "->" type      (function type, the same as `Fn<...>`; `((int) -> int) | #none` groups)
//! block    := "{" stmt* "}"
//! stmt     := "let" IDENT (":" type)? "=" expr ";"
//!           | "let" pattern "=" expr ";"
//! pattern  := IDENT | "_" | "(" pattern ("," pattern)* ","? ")"          (tuple: 2+, or 1 with a comma)
//!           | "[" (pattern ("," pattern)*)? ("," "..." pattern)? "]"   (list; `...rest` last)
//!           | "{" pentry ("," pentry)* ","? "}"      pentry := IDENT | key ":" pattern   (map)
//!           | "==" IDENT                             (equal to an existing variable)
//!           | pattern "as" IDENT                     (also binds the whole value; `as` is contextual)
//!           | pattern "|" pattern ("|" pattern)*    (alternatives, same names; in a typed name `n: int | float` the `|` is the type's)
//! function := ... ("(" params ")") (":" type)? ("receives" type)? block   (`receives` is contextual)
//! receive  := "receive" "{" arm ("," arm)* ("," "after" expr "->" (expr | block))? "}"   (an expression, like `match`)
//! spawn    := "spawn" call                      (`spawn`, `send`, `self` and `after` are contextual)
//!           | "return" expr? ";"
//!           | "if" expr block ("else" (block | if-stmt))?
//!           | "if" "let" pattern "=" expr block ("else" (block | if-stmt))?   (if-stmt covers both forms)
//!           | expr ";"
//! call     := IDENT "(" args? ")" | path "." IDENT "(" args? ")"
//! literal  := INT | FLOAT | "true" | "false" | STRING | ":" IDENT | ":" STRING
//!           | "(" expr "," (expr ("," expr)* ","?)? ")"                 tuple; `(e)` is grouping
//!           | "[" (item ("," item)* ","?)? "]"        item := expr | "..." expr    (list, spreads)
//!           | "{" (entry ("," entry)* ","?)? "}"                                   (map)
//! entry    := key ":" expr | IDENT | "..." expr     (`{tea}` is `{tea: tea}`; `...m` copies m, later wins)
//! key      := IDENT (an atom) | literal | "[" expr "]"
//! postfix  := primary ("[" expr "]" | "." IDENT)*  (`m.tea` is `m[#tea]`)
//! lambda   := (IDENT | "(" (IDENT (":" type)? ("," IDENT (":" type)?)*)? ")" (":" type)?) "->" (block | expr)   (a primary)
//! fnref    := path "." IDENT   (no `(` after it, path starting uppercase: a function as a value; a variable `Config.port` is a map read)
//! expr     := precedence climbing over || && == != < <= > >= |> + - * / % and unary - !
//! pipe     := expr "|>" (call "?"? | lambda)   (`x |> f(a)` is `f(x, a)`; `x |> f(a, _)` is `f(a, x)`; `x |> v -> e`; between `+` and comparisons)
//! ```

use crate::allow::Allow;
use crate::ast::*;
use crate::error::{CompileError, Result, Span};
use crate::lexer::{SqlPart, TemplatePart, Tok, Token};
use crate::provide;

pub fn parse(tokens: Vec<Token>) -> Result<Module> {
    let mut module = parse_unresolved(tokens)?;
    resolve_types(&mut module, crate::builtin::prelude())?;
    Ok(module)
}

/// [`parse`] without replacing type names by their definitions.
pub fn parse_unresolved(tokens: Vec<Token>) -> Result<Module> {
    parse_file(tokens, false)
}

/// Parses a file of `lib/`: like [`parse`], but the built-in `Core` module may
/// declare `native type`s. With `resolve` false, type names stay as written.
pub fn parse_lib(tokens: Vec<Token>, resolve: bool) -> Result<Module> {
    let mut module = parse_file(tokens, true)?;
    if resolve {
        resolve_types(&mut module, crate::builtin::prelude())?;
    }
    Ok(module)
}

/// The types the compiler implements itself, with their type parameters:
/// what `native type` may declare.
pub const NATIVE_TYPES: [(&str, usize); 15] = [
    ("int", 0),
    ("int64", 0),
    ("float", 0),
    ("bool", 0),
    ("void", 0),
    ("atom", 0),
    ("string", 0),
    ("bytes", 0),
    ("list", 1),
    ("map", 2),
    ("server", 1),
    (crate::ast::TAGGED, 2),
    (crate::ast::TAGGED, 1),
    ("unknown", 0),
    ("stream", 1),
];

/// The functions the compiler implements itself (checked and compiled by
/// name): what `native function` may declare.
pub const NATIVE_FUNCTIONS: [&str; 11] = ["send", "self", "send_after", "cancel_timer", "sleep", "monitor", "demonitor", "link", "unlink", "annotations", "fields"];

/// A module constant's name: `READ`, `MAX_SIZE`, `HTTP2`.
pub fn const_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(|c| c.is_ascii_uppercase()) && chars.all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
}

/// Core's native functions that work only after `@`.
pub const ANNOTATION_FUNCTIONS: [&str; 5] = ["annotation", "deprecated", "validates", "embed", "no_side_effects"];

/// The sigils the compiler implements itself, with the type of their
/// literals: what `native sigil` may declare.
pub const NATIVE_SIGILS: [(&str, &str); 3] = [("r", "regex"), ("sql", "Sql"), ("html", "Html")];

/// The error for a sigil declared outside lib/Core.potion.
const ONLY_BUILT_IN_SIGILS: &str =
    "there are only the built-in sigils, such as `r\"\\d+\"` for a regex: they are declared with `native sigil` in the `Core` module (lib/Core.potion), and other modules cannot declare one";

fn parse_file(tokens: Vec<Token>, lib: bool) -> Result<Module> {
    let mut module = parse_tokens(tokens, lib)?;
    if !lib {
        // `for` goes over the lib's `Iterable`, which a program declaration
        // of that name would replace.
        if let Some(d) = std::iter::once(&module).chain(&module.structs).find(|d| d.name == "Iterable") {
            return Err(CompileError::new(
                format!("`Iterable` is the lib's interface that `for` goes over (lib/Core/Iterable.potion): give this {} another name, or put it in a namespace", d.kind()),
                d.span,
            ));
        }
        // (An extern block of that name would hide it, as it hides a lib module.)
        if let Some(e) = module.externs.iter().find(|e| e.name == "Iterable") {
            return Err(CompileError::new(
                format!("`Iterable` is the lib's interface that `for` goes over (lib/Core/Iterable.potion): call `{}` by another name (`as ...`)", e.target),
                e.span,
            ));
        }
        if let Some(s) = module.externs.iter().filter_map(|e| e.structure.as_ref()).find(|s| s.name == "Iterable") {
            return Err(CompileError::new("`Iterable` is the lib's interface that `for` goes over (lib/Core/Iterable.potion): give this struct another name", s.span));
        }
        // Queries send the structs that implement the lib's `SqlValue`.
        const SQL_VALUE_IS: &str = "`SqlValue` is the lib's interface of the structs that queries take as values (lib/Core/SqlValue.potion)";
        if let Some(d) = std::iter::once(&module).chain(&module.structs).find(|d| d.name == "SqlValue") {
            return Err(CompileError::new(format!("{SQL_VALUE_IS}: give this {} another name, or put it in a namespace", d.kind()), d.span));
        }
        if let Some(e) = module.externs.iter().find(|e| e.name == "SqlValue") {
            return Err(CompileError::new(format!("{SQL_VALUE_IS}: call `{}` by another name (`as ...`)", e.target), e.span));
        }
        if let Some(s) = module.externs.iter().filter_map(|e| e.structure.as_ref()).find(|s| s.name == "SqlValue") {
            return Err(CompileError::new(format!("{SQL_VALUE_IS}: give this struct another name"), s.span));
        }
        // The calls that run queries read the lib's `SqlDatabase` and `SqlRows`.
        for (name, is) in [
            ("SqlDatabase", "`SqlDatabase` is the lib's interface of a database, which a package's extern server implements (lib/Core/SqlDatabase.potion)"),
            ("SqlRows", "`SqlRows` is the lib's struct of the rows a database gives (lib/Core/SqlRows.potion)"),
        ] {
            if let Some(d) = std::iter::once(&module).chain(&module.structs).find(|d| d.name == name) {
                return Err(CompileError::new(format!("{is}: give this {} another name, or put it in a namespace", d.kind()), d.span));
            }
            if let Some(e) = module.externs.iter().find(|e| e.name == name) {
                return Err(CompileError::new(format!("{is}: call `{}` by another name (`as ...`)", e.target), e.span));
            }
            if let Some(s) = module.externs.iter().filter_map(|e| e.structure.as_ref()).find(|s| s.name == name) {
                return Err(CompileError::new(format!("{is}: give this struct another name"), s.span));
            }
        }
    }
    module.lib = lib;
    for s in module.structs.iter_mut() {
        s.lib = lib;
    }
    for f in module.natives.iter().filter(|f| f.native) {
        if !lib || (module.name != "Core" && !module.native) {
            return Err(CompileError::new(
                "`native function` is only for the built-in functions of the `Core` module (lib/Core.potion)",
                f.span,
            ));
        }
    }
    for d in module.types.iter().filter(|d| d.native) {
        if !lib || module.name != "Core" {
            return Err(CompileError::new(
                "`native type` is only for the built-in types of the `Core` module (lib/Core.potion)",
                d.span,
            ));
        }
    }
    for s in &module.sigils {
        if !lib || module.name != "Core" {
            return Err(CompileError::new(ONLY_BUILT_IN_SIGILS, s.span));
        }
        let Some((_, ty)) = NATIVE_SIGILS.iter().find(|(n, _)| *n == s.name) else {
            return Err(CompileError::new(format!("the compiler has no built-in sigil `{}`", s.name), s.span));
        };
        if s.ty.to_string() != *ty {
            return Err(CompileError::new(format!("the literals of built-in sigil `{}` are `{ty}`s", s.name), s.span));
        }
        if let Some(twice) = module.sigils.iter().find(|o| o.name == s.name && o.span != s.span) {
            return Err(CompileError::new(format!("sigil `{}` is declared twice (also at line {})", s.name, twice.span.line), s.span));
        }
    }
    Ok(module)
}

/// The first `stream<T>` or `task<T>` in `t`: "stream" or "task".
pub fn held_lib_type(t: &Type) -> Option<&'static str> {
    match t {
        Type::Native(n, _) if n == "stream" => Some("stream"),
        t if t.is_kind("task") => Some("task"),
        // It may be a stream.
        Type::Interface(n, _) | Type::Named(n, _) if n == ITERABLE || n == "Iterable" => Some("Iterable"),
        Type::Native(_, ts) | Type::Tuple(ts) | Type::Union(ts) | Type::Struct(_, ts) | Type::Interface(_, ts) | Type::Named(_, ts) | Type::Rec(_, ts) => ts.iter().find_map(held_lib_type),
        Type::List(e) | Type::Server(e) => held_lib_type(e),
        Type::Map(k, v) => held_lib_type(k).or_else(|| held_lib_type(v)),
        Type::Fn(ps, r) => ps.iter().find_map(held_lib_type).or_else(|| held_lib_type(r)),
        _ => None,
    }
}

fn parse_tokens(tokens: Vec<Token>, lib: bool) -> Result<Module> {
    let mut deep = crate::nesting::check(&tokens)?;
    let mut p = Parser::new(tokens, false);
    p.lib = lib;
    // `namespace` and `use` are only words here, so they stay usable as names.
    let mut namespace = None;
    if p.word("namespace") {
        p.advance();
        let (path, _) = p.path()?;
        p.expect(Tok::Semi)?;
        namespace = Some(path);
    }
    let mut uses = Vec::new();
    loop {
        p.end_allows(0);
        p.allow_lines(false)?;
        if !p.word("use") {
            break;
        }
        let span = p.advance().span;
        let (path, _) = p.path()?;
        // `use Json.decode;`: a name in lower case is a function of a module.
        let last = path.rsplit('.').next().unwrap_or_default().to_string();
        let function = last.starts_with(|c: char| c.is_ascii_lowercase() || c == '_');
        if function && !path.contains('.') {
            return Err(CompileError::new(format!("`use {path};`: a function is used with its module, as in `use Json.{path};`"), span));
        }
        let mut rename = None;
        let alias = if p.word("as") && matches!(p.tok_at(1), Some(Tok::Ident(_))) {
            p.advance();
            let (name, nspan) = p.ident()?;
            if function && !name.starts_with(|c: char| c.is_ascii_lowercase() || c == '_') {
                return Err(CompileError::new(format!("a function's name starts with a lower-case letter: `as {}`", lower_first(&name)), nspan));
            }
            if !function && !name.starts_with(|c: char| c.is_ascii_uppercase()) {
                return Err(CompileError::new(format!("the name of a namespace or module starts with an upper-case letter: `as {}`", upper_first(&name)), nspan));
            }
            if !function && name.contains('.') {
                return Err(CompileError::new("`as` gives one name, without dots", nspan));
            }
            if !function {
                rename = Some(name.clone());
            }
            name
        } else {
            last.clone()
        };
        p.expect(Tok::Semi)?;
        // `use Shop.Web as W;`: a namespace or module by another name.
        if let Some(r) = rename {
            if let Some(prev) = uses.iter().find(|u: &&Use| u.rename.as_deref() == Some(r.as_str())) {
                return Err(CompileError::new(format!("`{r}` is already a name of `{}` (line {})", prev.path, prev.span.line), span));
            }
            uses.push(Use { path, function: None, rename: Some(r), span, used: false, known: true });
            continue;
        }
        if function {
            let module = path[..path.len() - last.len() - 1].to_string();
            if let Some(prev) = uses.iter().find(|u: &&Use| u.function.as_ref().is_some_and(|(_, a)| *a == alias)) {
                return Err(CompileError::new(format!("`{alias}` is already used (line {}): name one of them with `as`", prev.span.line), span));
            }
            uses.push(Use { path: module, function: Some((last, alias)), rename: None, span, used: false, known: true });
            continue;
        }
        if uses.iter().any(|u: &Use| u.path == path && u.function.is_none() && u.rename.is_none()) {
            return Err(CompileError::new(format!("`use {path};` is written twice"), span));
        }
        uses.push(Use { path, function: None, rename: None, span, used: false, known: true });
    }
    if p.word("namespace") {
        return Err(CompileError::new("`namespace` comes first in a file, before any `use`", p.span()));
    }
    p.allow_names = uses.iter().filter(|u| u.path == crate::allow::MODULE).filter_map(|u| u.function.clone()).map(|(f, alias)| (f, alias, false)).collect();
    let mut externs = Vec::new();
    let mut sql_externs = Vec::new();
    loop {
        p.end_allows(0);
        p.allow_lines(false)?;
        if *p.peek() != Tok::Extern || p.at_extern_server() {
            break;
        }
        if p.at_extern_sql() {
            sql_externs.push(p.extern_sql()?);
        } else {
            externs.push(p.extern_module()?);
        }
    }
    if *p.peek() == Tok::Eof && !(externs.is_empty() && sql_externs.is_empty()) {
        check_extern_structs(&externs)?;
        let span = externs.first().map(|e| e.span).into_iter().chain(sql_externs.first().map(|e: &ExternSql| e.span)).min_by_key(|s| (s.line, s.col)).expect("one");
        if namespace.is_some() || !uses.is_empty() {
            return Err(CompileError::new(
                "a file with only extern declarations has no module for `namespace` or `use` to apply to (extern names are global)",
                span,
            ));
        }
        p.no_open_allows(0)?;
        return Ok(Module { allows: p.allows, ..extern_file(span, externs, sql_externs) });
    }
    if p.word("use") || p.word("namespace") {
        return Err(CompileError::new("`namespace` and `use` go at the top of the file, before extern declarations", p.span()));
    }
    // Any number of `struct`s and at most one `module`, in any order.
    let mut decls: Vec<Module> = Vec::new();
    loop {
        p.end_allows(0);
        p.allow_lines(false)?;
        // Extern blocks may also come between the declarations.
        if *p.peek() == Tok::Extern && !p.at_extern_server() {
            if p.at_extern_sql() {
                sql_externs.push(p.extern_sql()?);
            } else {
                externs.push(p.extern_module()?);
            }
            continue;
        }
        if p.word("partial") && p.tok_at(1) == Some(&Tok::Extern) {
            return Err(CompileError::new("an extern server cannot be partial yet", p.span()));
        }
        // `provide struct DiskCheck(): Check { ... }`.
        let marked = if p.word("provide") && matches!(p.tok_at(1), Some(Tok::Ident(_) | Tok::Module | Tok::Pure | Tok::Extern)) {
            let at = p.advance().span;
            if !(p.word("struct") || p.word("partial") && p.word_at(1, "struct")) {
                let what = match p.peek() {
                    Tok::Ident(w) if w == "server" => "a server runs under a supervisor, which says which one is provided: `supervisor App { provide Users(); }`",
                    _ => "`provide` goes before a `struct`, before a server in a supervisor, or before `{` and what the program provides: `provide { TokenStore: App.MemoryTokens }`",
                };
                return Err(CompileError::new(what, at));
            }
            Some(at)
        } else {
            None
        };
        // `partial` is only a word before a declaration's keyword.
        let partial_span = p.span();
        let partial = p.word("partial")
            && (matches!(p.tok_at(1), Some(Tok::Module | Tok::Pure))
                || (["struct", "server", "supervisor"].iter().any(|w| p.word_at(1, w)) && matches!(p.tok_at(2), Some(Tok::Ident(_)))));
        if partial {
            p.advance();
            if p.word("supervisor") {
                return Err(CompileError::new(
                    "a supervisor cannot be partial: put some of its children in an unnamed child supervisor of their own \
                     (`supervisor Payments { ... }`, listed as `Payments();`), which adds nothing to paths",
                    partial_span,
                ));
            }
        }
        // `native struct Field(...) { ... }`: only in the lib.
        let native_span = p.span();
        let native = !partial && p.word("native") && p.word_at(1, "struct") && matches!(p.tok_at(2), Some(Tok::Ident(_)));
        if native {
            if !lib {
                return Err(CompileError::new("`native struct` is only for the lib: the compiler gives what the struct has, as for the `Field` of `fields<T>()`", native_span));
            }
            p.advance();
        }
        let at = |w: &str| p.word(w) && matches!(p.tok_at(1), Some(Tok::Ident(_)));
        let (at_struct, at_server, at_supervisor, at_interface) = (at("struct"), at("server"), at("supervisor"), at("interface"));
        // (What Potion had before `[application] config`.)
        if !partial && p.word("config") && p.tok_at(1) == Some(&Tok::LBrace) {
            return Err(CompileError::new(
                "the settings of applications are given by a function: write `module Settings { export function all() -> {logger: [level: #info]}; }`, and `config = \"Settings.all\"` under [application] in potion.toml",
                p.span(),
            ));
        }
        // `provide { TokenStore: App.MemoryTokens }`.
        if !partial && p.word("provide") && p.tok_at(1) == Some(&Tok::LBrace) {
            let mut d = p.provide_block()?;
            d.namespace = namespace.clone();
            d.uses = uses.clone();
            if let Some(prev) = decls.iter().find(|m| m.name == provide::MODULE) {
                return Err(CompileError::new(format!("a file has one `provide` block (the first is on line {})", prev.span.line), d.span));
            }
            decls.push(d);
            continue;
        }
        let at_extern_server = !partial && p.at_extern_server();
        if *p.peek() == Tok::Const || (*p.peek() == Tok::Export && p.tok_at(1) == Some(&Tok::Const)) {
            return Err(CompileError::new("a constant goes in the body of a `module`, `struct` or `server`: `module Limits { export const MAX = 100; }`, used as `Limits.MAX`", p.span()));
        }
        if !at_struct && !at_server && !at_supervisor && !at_interface && !at_extern_server && !matches!(p.peek(), Tok::Module | Tok::Pure) {
            break;
        }
        if partial && at_interface {
            return Err(CompileError::new("an interface cannot be partial: it is one list of functions", partial_span));
        }
        let mut d = if at_interface {
            p.interface()?
        } else if at_extern_server {
            p.extern_server()?
        } else if at_struct || at_server {
            p.partial_struct = partial;
            p.in_native = native;
            let d = p.structure(at_server);
            p.partial_struct = false;
            p.in_native = false;
            d?
        } else if at_supervisor {
            p.supervisor()?
        } else {
            p.module()?
        };
        d.partial = partial;
        d.native = native;
        d.provide.marked = marked;
        if let Some(ns) = &namespace {
            d.name = format!("{ns}.{}", d.name);
        }
        d.namespace = namespace.clone();
        d.uses = uses.clone();
        // A module's own structs: `Shop.Item`, seen from the module as `Item`.
        let inner = std::mem::take(&mut d.structs);
        d.private_structs = inner.iter().map(|s| s.name.clone()).collect();
        for mut s in inner {
            s.name = format!("{}.{}", d.name, s.name);
            s.namespace = Some(d.name.clone());
            s.uses = uses.clone();
            // The file's namespace stays visible inside the struct.
            if let Some(ns) = &namespace {
                s.uses.push(Use { path: ns.clone(), function: None, rename: None, span: s.span, used: true, known: true });
            }
            s.private_to = Some(d.name.clone());
            if let Some(prev) = decls.iter().find(|m| m.name == s.name) {
                return Err(CompileError::new(format!("`{}` is already declared in this file (as a {})", s.name, prev.kind()), s.span));
            }
            decls.push(s);
        }
        if let Some(prev) = decls.iter().find(|m| m.name == d.name) {
            return Err(CompileError::new(format!("`{}` is already declared in this file (as a {})", d.name, prev.kind()), d.span));
        }
        if d.is_module() && !d.is_hidden() && decls.iter().any(|m| m.is_module() && !m.is_hidden() && !is_block(&m.name)) {
            return Err(CompileError::new("a file has one `module` (it may also declare structs, servers and supervisors)", d.span));
        }
        decls.push(d);
    }
    if decls.is_empty() {
        return Err(p.unexpected("`module`, `struct`, `server`, `supervisor`, `interface`, `extern server` or `provide`"));
    }
    p.no_open_allows(0)?;
    p.expect(Tok::Eof)?;
    check_extern_structs(&externs)?;
    let stray = attach_docs(&p.tokens, &p.allows, &mut decls);
    // The file's module comes first; it holds the file's extern declarations.
    let main = decls
        .iter()
        .position(|m| m.is_module() && !m.is_hidden() && !is_block(&m.name))
        .or_else(|| decls.iter().position(|m| m.is_module()))
        .unwrap_or(0);
    let mut module = decls.remove(main);
    module.docs.stray = stray;
    deep.extend(p.deep_types.into_iter().map(|at| (crate::nesting::Kind::Type, at)));
    module.docs.deep = deep;
    // Every declaration can call the file's extern modules.
    for d in decls.iter_mut() {
        d.externs = externs.clone();
        if d.name == provide::MODULE {
            d.externs.extend(provide::externs());
        }
    }
    module.externs = externs;
    module.sql_externs = sql_externs;
    if module.name == provide::MODULE {
        module.externs.extend(provide::externs());
    }
    module.structs = decls;
    module.allows = p.allows;
    for (function, _, _) in p.allow_names.iter().filter(|(_, _, used)| *used) {
        let mark = |u: &mut Use| u.used |= u.path == crate::allow::MODULE && u.function.as_ref().is_some_and(|(f, _)| f == function);
        module.uses.iter_mut().for_each(mark);
        module.structs.iter_mut().flat_map(|m| &mut m.uses).for_each(mark);
    }
    Ok(module)
}

/// The declaration a file of only extern declarations is: no name, and
/// `externs`, its blocks.
pub fn extern_file(span: Span, externs: Vec<ExternModule>, sql_externs: Vec<crate::ast::ExternSql>) -> Module {
    Module {
        name: String::new(),
        namespace: None,
        uses: Vec::new(),
        pure: false,
        functions: Vec::new(),
        natives: Vec::new(),
        span,
        externs,
        sql_externs,
        types: Vec::new(),
        fields: None,
        type_params: Vec::new(),
        type_defaults: Vec::new(),
        structs: Vec::new(),
        extern_structs: Vec::new(),
        checked_structs: Vec::new(),
        private_to: None,
        private_structs: Vec::new(),
        server: false,
        supervisor: None,
        extern_server: false,
        partial: false,
        parens: false,
        parts: Vec::new(),
        migrations: Vec::new(),
        patterns: Vec::new(),
        sigils: Vec::new(),
        native: false,
        notes: Vec::new(),
        lints: Vec::new(),
        interface: None,
        implements: Vec::new(),
            provide: Default::default(),
        tests: Default::default(),
        docs: Default::default(),
        annotations: Vec::new(),
        allows: Vec::new(),
        quiet: Vec::new(),
        consts: Vec::new(),
        lib: false,
        replaced: Vec::new(),
    }
}

/// A file's extern structs: their fields' types, and those of what the file
/// shares with other files (`export function`, `export struct`), which
/// cannot name a struct only the file sees.
fn check_extern_structs(externs: &[ExternModule]) -> Result<()> {
    fn names(t: &Type, out: &mut Vec<String>) {
        match t {
            Type::Named(n, ts) => {
                out.push(n.clone());
                ts.iter().for_each(|t| names(t, out));
            }
            Type::Native(_, ts) | Type::Tuple(ts) | Type::Union(ts) | Type::Struct(_, ts) | Type::Interface(_, ts) | Type::Rec(_, ts) => ts.iter().for_each(|t| names(t, out)),
            Type::List(e) | Type::Server(e) => names(e, out),
            Type::Map(k, v) => {
                names(k, out);
                names(v, out);
            }
            Type::Fn(ps, r) => {
                ps.iter().for_each(|t| names(t, out));
                names(r, out);
            }
            _ => {}
        }
    }
    let structs: Vec<&ExternStruct> = externs.iter().filter_map(|e| e.structure.as_ref()).collect();
    for f in structs.iter().flat_map(|s| &s.fields) {
        if f.ty == Type::Void {
            return Err(CompileError::new(format!("field `{}` cannot have type `void`", f.name), f.span));
        }
        if let Some(held) = held_lib_type(&f.ty) {
            let a = if held == "Iterable" { "an" } else { "a" };
            return Err(CompileError::new(format!("an extern struct cannot hold {a} `{held}` (field `{}`): its values come from Elixir", f.name), f.span));
        }
    }
    let private: Vec<&str> = structs.iter().filter(|s| !s.export).map(|s| s.name.as_str()).collect();
    let shared = externs.iter().flat_map(|e| &e.functions).filter(|f| f.export).map(|f| {
        let types: Vec<&Type> = f.params.iter().map(|p| &p.ty).chain(std::iter::once(&f.ret)).collect();
        (format!("exported function `{}`", f.name), types, f.span)
    });
    let shared = shared.chain(structs.iter().filter(|s| s.export).map(|s| (format!("exported struct `{}`", s.name), s.fields.iter().map(|f| &f.ty).collect(), s.span)));
    for (what, types, span) in shared {
        let mut used = Vec::new();
        types.into_iter().for_each(|t| names(t, &mut used));
        if let Some(n) = used.iter().find(|n| private.contains(&n.as_str())) {
            return Err(CompileError::new(
                format!("{what} uses extern struct `{n}`, which only this file sees: declare it `export struct {n}(...)` to share both"),
                span,
            ));
        }
    }
    Ok(())
}

/// The module of a `provide` block at `span` without entries, for a project
/// that only marks structs and servers `provide`.
pub fn empty_provide_block(name: String, span: Span) -> Module {
    let mut m = extern_file(span, provide::externs(), Vec::new());
    m.name = name;
    m.functions = provide::helpers();
    resolve_types(&mut m, crate::builtin::prelude()).expect("the helpers' types");
    m
}

/// Whether `name` is the module of a `provide { ... }` block or
/// [`crate::config::MODULE`], which is no module of the file.
pub fn is_block(name: &str) -> bool {
    name == crate::config::MODULE || provide::is_block(name)
}

/// Gives the `///` lines of `tokens` to the declarations, functions,
/// `type`s, patterns and sigils that start on the line below them. Returns where the others are.
fn attach_docs(tokens: &[Token], allows: &[Allow], decls: &mut [Module]) -> Vec<Span> {
    let mut stray = Vec::new();
    for t in tokens {
        let Some((at, text)) = &t.doc else { continue };
        let mut line = t.span.line;
        // (`@Allow` lines may come between them too.)
        while let Some(a) = allows.iter().find(|a| a.span.line == line && a.next.line > line) {
            line = a.next.line;
        }
        let target = decls.iter_mut().find_map(|d| {
            let span = if d.span.line == line {
                Some(d.span)
            } else {
                // (A function's annotations come between its `///` lines and it.)
                let annotated = |f: &Function| d.annotations.iter().find(|a| matches!(a.target, AnnotationTarget::Function(_)) && a.on == f.span).map(|a| a.span);
                d.functions
                    .iter()
                    .chain(&d.natives)
                    .map(|f| (f.span, annotated(f).unwrap_or(f.span).line))
                    .chain(d.types.iter().map(|t| (t.span, t.span.line)))
                    .chain(d.patterns.iter().map(|p| (p.span, p.span.line)))
                    .chain(d.sigils.iter().map(|s| (s.span, s.span.line)))
                    .chain(d.consts.iter().map(|c| (c.span, c.span.line)))
                    .find(|(_, l)| *l == line)
                    .map(|(s, _)| s)
            };
            span.map(|s| (d, s))
        });
        match target {
            Some((d, span)) => d.docs.items.push((span, text.clone())),
            None => stray.push(*at),
        }
    }
    stray
}

/// `circle` as `Circle`.
fn capitalized(name: &str) -> String {
    let mut cs = name.chars();
    cs.next().map(|c| c.to_ascii_uppercase().to_string() + cs.as_str()).unwrap_or_default()
}

/// `type Pair<A = B, B = int>`: a default names a parameter at or after its own.
fn later_param(t: &Type, later: &[String], span: Span) -> Result<()> {
    let mut bad = None;
    let _ = t.resolve(&|n, _| {
        if bad.is_none() {
            if let Some(p) = later.iter().find(|p| *p == n) {
                return Err(p.clone());
            }
        }
        Ok(Type::Named(n.to_string(), Vec::new()))
    })
    .map_err(|p| bad = Some(p));
    match bad {
        Some(p) => Err(CompileError::new(format!("the default of a type parameter can only name the parameters before it, not `{p}`"), span)),
        None => Ok(()),
    }
}

/// `Name takes 2 type argument(s)`, or `1 to 2` when some have defaults.
pub fn arity_error(name: &str, params: &[String], defaults: &[Option<Type>]) -> String {
    if params.is_empty() {
        return format!("`{name}` takes no type arguments");
    }
    let required = defaults.iter().position(Option::is_some).unwrap_or(params.len());
    if params.iter().any(|p| many(p)) {
        return format!("`{name}` takes at least {} type argument(s): `{}`", params.len() - 1, form(name, params, defaults));
    }
    let count = if required == params.len() { params.len().to_string() } else { format!("{required} to {}", params.len()) };
    format!("`{name}` takes {count} type argument(s): `{}`", form(name, params, defaults))
}

/// `Response<T, E = string>`, as a declaration has it.
fn form(name: &str, params: &[String], defaults: &[Option<Type>]) -> String {
    if params.is_empty() {
        return name.to_string();
    }
    let shown: Vec<String> = params
        .iter()
        .zip(defaults.iter().map(Some).chain(std::iter::repeat(None)))
        .map(|(p, d)| match d.and_then(|d| d.as_ref()) {
            Some(t) => format!("{p} = {t}"),
            None => p.clone(),
        })
        .collect();
    format!("{name}<{}>", shown.join(", "))
}

/// The type `name` for this many type arguments, or any of that name when
/// none takes so many.
pub fn type_named<'a>(decls: &'a [TypeDecl], name: &str, args: usize) -> Option<&'a TypeDecl> {
    decls.iter().find(|d| d.name == name && d.takes().contains(&args)).or_else(|| decls.iter().find(|d| d.name == name))
}

/// `d` and an earlier `type` of its name both take `args` type arguments.
pub fn defined_twice(d: &TypeDecl, args: Option<usize>) -> String {
    match args {
        Some(1) => format!("type `{}` with 1 type argument is defined twice", d.name),
        Some(n) if n > 1 => format!("type `{}` with {n} type arguments is defined twice", d.name),
        _ => format!("type `{}` is defined twice", d.name),
    }
}

/// The type `shown`, declared as `forms`, given `args`: a number none of
/// them takes.
pub fn wrong_arity(forms: &[TypeDecl], shown: &str, args: &[Type]) -> String {
    if let [d] = forms {
        if matches!(d.ty, Type::Fn(..)) && d.params.iter().any(|p| many(p)) {
            return format!("`{shown}` needs the types of the function's parameters and, last, of its result: `{shown}<int, string>` takes an `int` and gives a `string`");
        }
        return arity_error(shown, &d.params, &d.defaults);
    }
    let mut forms: Vec<&TypeDecl> = forms.iter().collect();
    forms.sort_by_key(|d| d.params.len());
    let list: Vec<String> = forms.iter().map(|d| format!("`{}`", form(shown, &d.params, &d.defaults))).collect();
    match args.len() {
        0 => format!("`{shown}` needs type arguments: there is {}", list.join(", ")),
        n => format!("`{shown}` does not take {n} type argument{}: there is {}", if n == 1 { "" } else { "s" }, list.join(", ")),
    }
}

/// The arguments of a type that is a function type of its parameters
/// (`Fn<In, Out>`): `void` and `...` only have a place on one side.
pub fn check_fn_arguments(d: &TypeDecl, args: &[Type]) -> std::result::Result<(), String> {
    let Type::Fn(ps, r) = &d.ty else { return Ok(()) };
    let given = |t: &Type, wrong: &Type| match t {
        Type::Named(n, _) | Type::Var(n) => d.params.iter().position(|p| p == n).is_some_and(|i| match &args[i] {
            Type::Tuple(ts) if many(n) => ts.contains(wrong),
            t => t == wrong,
        }),
        _ => false,
    };
    if ps.iter().any(|p| given(p, &Type::Void)) {
        return Err("a function cannot take a `void` parameter".to_string());
    }
    if given(r, &Type::Rest) {
        return Err("`...` stands for parameters of a function type, as in `Fn<..., Request, Reply>`: its last type is the result".to_string());
    }
    Ok(())
}

/// Whether a function's body has a `return value;` of its own (not of a
/// lambda or a `spawn` block in it).
fn returns_value(body: &[Stmt]) -> bool {
    fn in_expr(e: &Expr) -> bool {
        match &e.kind {
            ExprKind::Lambda(_) | ExprKind::SpawnBlock(..) => false,
            _ => e.blocks().into_iter().any(returns_value) || e.children().into_iter().any(in_expr),
        }
    }
    body.iter().any(|s| {
        matches!(s, Stmt::Return { value: Some(_), .. }) || s.exprs().into_iter().any(in_expr) || s.own_blocks().into_iter().any(returns_value)
    })
}

/// `-> value;` as a body: `return value;`, or the value as a statement in a
/// function that `gives` none (and for `raise`).
fn arrow_stmt(value: Expr, gives: bool) -> Stmt {
    let span = value.span;
    if !gives || matches!(value.kind, ExprKind::Raise(_)) {
        Stmt::Expr { expr: value, span }
    } else {
        Stmt::Return { value: Some(value), span }
    }
}

/// The place of an `==x` pattern inside `p`, if any (not of a constant,
/// `Files.READ`, which is a path).
fn equal_in(p: &Pattern) -> Option<Span> {
    match p {
        Pattern::Equal(e) if matches!(e.kind, ExprKind::Var(_)) => Some(e.span),
        Pattern::Struct(_, fields, _) => fields.iter().find_map(|(_, p)| equal_in(p)),
        Pattern::Tuple(ps, _) | Pattern::Or(ps, _) => ps.iter().find_map(equal_in),
        Pattern::List(ps, rest, _) => ps.iter().chain(rest.as_deref()).find_map(equal_in),
        Pattern::Map(entries, rest, _) => entries.iter().map(|(_, p)| p).chain(rest.as_deref()).find_map(equal_in),
        Pattern::Typed(inner, _, _) | Pattern::Prefix(_, inner, _) | Pattern::As(inner, _, _) => equal_in(inner),
        _ => None,
    }
}

/// The error for a type name nothing declares.
pub fn unknown_type(name: &str) -> String {
    format!(
        "unknown type `{name}` (supported: int, int64, float, number, bool, void, atom, string, list<T>, map<K, V>, \
         (T1, T2, ...), #atom, A | B, pid<T>, server<T>, ref<T>, Result<T, E>, Option<T>, ExitReason, Down<K>, Fn<In, Out>, \
         Topic<K, M>, names declared with `type Name = ...;` in this module, \
         structs, and `Module.Name` for a type another module exports){}",
        // Outside a `potion.toml` project, another file's struct or server
        // is found by its file name.
        if name.starts_with(|c: char| c.is_ascii_uppercase()) && !name.contains('.') {
            format!(
                "; a struct or server from another file is looked for in `{name}.potion` next to this file, \
                 or in any file of a `potion.toml` project"
            )
        } else {
            String::new()
        }
    )
}

fn lower_first(s: &str) -> String {
    let mut c = s.chars();
    c.next().map(|f| f.to_lowercase().chain(c).collect()).unwrap_or_default()
}

fn upper_first(s: &str) -> String {
    let mut c = s.chars();
    c.next().map(|f| f.to_ascii_uppercase().to_string() + c.as_str()).unwrap_or_default()
}

const BUILTIN_TYPES: [&str; 16] = ["int", "int64", "float", "bool", "void", "atom", "string", "bytes", "list", "map", "pid", "server", "regex", "unknown", "stream", "task"];

/// The type parameters of a struct or server are known in its body: each
/// function whose parameters or result name one that it does not declare
/// itself is generic in it, `size(p: Page<T>)` as `size<T>(p: Page<T>)`. They
/// come before the function's own.
fn header_params(module: &mut Module) {
    if module.fields.is_none() || module.type_params.is_empty() {
        return;
    }
    let header = module.type_params.clone();
    for f in &mut module.functions {
        let mut named = std::collections::HashSet::new();
        for t in f.params.iter().map(|p| &p.ty).chain([&f.ret]).chain(&f.receives) {
            names_in(t, &mut named);
        }
        let implied: Vec<String> = header.iter().filter(|v| named.contains(*v) && !f.type_params.contains(v)).cloned().collect();
        f.type_params.splice(0..0, implied);
    }
}

/// The names written in a type without type arguments.
fn names_in(t: &Type, out: &mut std::collections::HashSet<String>) {
    let seen = std::cell::RefCell::new(std::mem::take(out));
    // (Only a walk: whether the type is right is checked where it is resolved.)
    let _ = crate::ast::lenient(|| {
        t.resolve(&|n, a| {
            if a.is_empty() {
                seen.borrow_mut().insert(n.to_string());
            }
            Ok(Type::Named(n.to_string(), a))
        })
    });
    *out = seen.into_inner();
}

/// Replaces `type` names with their definitions everywhere in the file, and
/// checks every union.
/// Replaces type names with their definitions everywhere in the module:
/// its own `type`s, then the exported types of the `prelude` (the `lib`
/// modules). Names of other modules' types (`Shop.Price`) stay, for
/// [`crate::resolve::qualified_types`].
pub fn resolve_types(module: &mut Module, prelude: &[TypeDecl]) -> Result<()> {
    // `Ok(User)`: the module's own patterns and `Core`'s by their shapes.
    crate::patterns::early(module)?;
    crate::arity::separate(module)?;
    header_params(module);
    let mut decls = module.types.clone();
    for (i, d) in decls.iter().enumerate() {
        // (Core has `atom<T>` beside `atom`, and `pid<T>`, `task<T>`, `regex`.)
        if BUILTIN_TYPES.contains(&d.name.as_str()) && !d.native && module.name != "Core" {
            return Err(CompileError::new(format!("`{}` is a built-in type and cannot be redefined", d.name), d.span));
        }
        // Several of one name are told apart by their numbers of type
        // arguments.
        if let Some(e) = decls[..i].iter().find(|e| d.clash(e).is_some()) {
            return Err(CompileError::new(defined_twice(d, d.clash(e)), d.span));
        }
    }
    // The `lib` modules' exported types (`Result`, `Option`) exist in every
    // module, unless it defines its own.
    let own = decls.len();
    for d in prelude {
        if !decls[..own].iter().any(|e| e.name == d.name) {
            decls.push(d.clone());
        }
    }
    let me = module.name.clone();
    crate::ast::show_types_in(&me);
    // `stack`: the types being expanded, with their type arguments.
    fn expand(name: &str, args: Vec<Type>, decls: &[TypeDecl], stack: &mut Vec<(String, Vec<Type>)>, tparams: &[String], me: &str) -> std::result::Result<Type, String> {
        if let Some(plain) = name.strip_prefix("...").filter(|_| !tparams.iter().any(|p| p == name)) {
            return Err(format!("`...{plain}` needs a type parameter that takes any number of types: `<...{plain}>`"));
        }
        if tparams.iter().any(|p| p.strip_prefix("...") == Some(name)) {
            return Err(format!("`{name}` stands for any number of types: write `...{name}`, among the parameters of a function type"));
        }
        if let Some((e, k)) = crate::ast::keyed(name) {
            if let Some(p) = [e, k].into_iter().find(|n| !tparams.iter().any(|p| p == n)) {
                return Err(format!("`{name}` is the type beside key `{k}` in an `{e}`, both type parameters of a function (`<{e}, {k}: atom>`), and `{p}` is none"));
            }
            return Ok(Type::Var(name.to_string()));
        }
        if tparams.iter().any(|p| p == name) {
            if !args.is_empty() {
                return Err(format!("type parameter `{name}` takes no type arguments"));
            }
            return Ok(Type::Var(name.to_string()));
        }
        if name.contains('.') {
            // Another module's type: resolved once the modules are known.
            return Ok(Type::Named(name.to_string(), args));
        }
        let Some(d) = type_named(decls, name, args.len()) else {
            if name.starts_with(|c: char| c.is_ascii_uppercase()) {
                // Maybe a struct: resolved once the modules are known.
                return Ok(Type::Named(name.to_string(), args));
            }
            return Err(unknown_type(name));
        };
        if d.native || (me != "Core" && crate::ast::later_tagged(name) && crate::builtin::prelude().iter().any(|p| p.name == name && p.ty == d.ty)) {
            // `Topic`, unless a struct of that name is found (another file
            // may declare one): `resolve::qualified_types` decides.
            return Ok(Type::Named(name.to_string(), args));
        }
        let mut args = args;
        if args.len() < d.params.len() && d.defaults.get(args.len()).is_some_and(Option::is_some) {
            // `Response<int>` is `Response<int, string>`: a default may name
            // earlier parameters.
            for i in args.len()..d.params.len() {
                let given = args.clone();
                let t = d.defaults[i].as_ref().expect("defaults come last").resolve(&|n, a| match d.params[..i].iter().position(|p| p == n) {
                    Some(_) if !a.is_empty() => Err(format!("type parameter `{n}` takes no type arguments")),
                    Some(j) => Ok(given[j].clone()),
                    None => expand(n, a, decls, &mut stack.clone(), &[], me),
                })?;
                args.push(t);
            }
        }
        args = d.packed(args)?;
        if d.params.len() != args.len() {
            return Err(wrong_arity(&decls.iter().filter(|e| e.name == name).cloned().collect::<Vec<_>>(), name, &args));
        }
        check_fn_arguments(d, &args)?;
        let full = format!("{me}.{name}");
        if let Some((_, first)) = stack.iter().find(|(s, a)| *s == full && a.len() == args.len()) {
            // It refers to itself: kept by name. Only with the arguments it
            // was reached with (its own parameters, in its definition).
            if *first != args {
                let first: Vec<String> = first.iter().map(|t| t.to_string()).collect();
                return Err(format!("`{name}` must refer to itself as `{name}<{}>`", first.join(", ")));
            }
            mark_recursive(&full, args.len());
            return Ok(Type::Rec(full, args));
        }
        // In the definition, its own parameters stand for the arguments.
        let body = |args: &[Type], stack: &mut Vec<(String, Vec<Type>)>| {
            stack.push((full.clone(), args.to_vec()));
            let t = lenient(|| {
                d.ty.resolve(&|n, a| match d.params.iter().position(|p| p == n) {
                    Some(_) if !a.is_empty() => Err(format!("type parameter `{n}` takes no type arguments")),
                    Some(i) => Ok(args[i].clone()),
                    None => expand(n, a, decls, stack.clone().as_mut(), &[], me),
                })
            });
            stack.pop();
            t
        };
        let mut t = body(&args, stack)?;
        if args.contains(&Type::Void) {
            t = lenient(|| crate::patterns::without_void(&t))?;
        }
        if !take_mark(&full, args.len()) {
            // `ref<T>`, `atom<T>`: no name of its own (see `ast::Kind::short`).
            if matches!(&d.ty, Type::Native(n, a) if n == crate::ast::TAGGED && a.len() == 2) && !d.params.is_empty() {
                return Ok(t);
            }
            return Ok(crate::ast::written_as(t, me, name));
        }
        // A recursive type: its definition, with its own parameters.
        let own: Vec<Type> = d.params.iter().map(|p| Type::Var(p.clone())).collect();
        let def = if own == args { t } else { body(&own, stack)? };
        take_mark(&full, args.len());
        finish_recursive(&full, d.params.clone(), def)?;
        Ok(Type::Rec(full, args))
    }
    if me != "Core" {
        let core = prelude.iter().filter_map(|d| {
            let own = d.params.iter().map(|p| Type::Var(p.clone())).collect();
            let ty = expand(&d.name, own, prelude, &mut Vec::new(), &[], "Core").ok()?;
            Some(TypeDecl { ty, ..d.clone() })
        });
        crate::ast::name_tagged_types("Core", core.collect::<Vec<_>>().iter());
    }
    // The module's types that name other modules' types may come back to
    // themselves through them: `resolve::qualified_types` expands those,
    // by their full name.
    let deferred: Vec<String> = module.types.iter().filter(|d| !d.native && has_qualified_name(&d.ty)).map(|d| d.name.clone()).collect();
    let fix = |t: &mut Type, span: Span, tparams: &[String]| -> Result<()> {
        *t = t
            .resolve(&|n, a| {
                if deferred.iter().any(|d| d == n) && !tparams.iter().any(|p| p == n) {
                    return Ok(Type::Named(format!("{me}.{n}"), a));
                }
                expand(n, a, &decls, &mut Vec::new(), tparams, &me)
            })
            .and_then(|t| recheck(&t))
            .map_err(|m| CompileError::new(m, span))?;
        Ok(())
    };
    for d in module.types.iter_mut().filter(|d| !d.native) {
        // Checked with its parameters standing for any type (`T | #none` is
        // an error: `T` may be `#none`).
        let own: Vec<Type> = d.params.iter().map(|p| Type::Var(p.clone())).collect();
        d.ty = expand(&d.name, own, &decls, &mut Vec::new(), &[], &me).and_then(|t| recheck(&t)).map_err(|m| CompileError::new(m, d.span))?;
        for i in 0..d.defaults.len() {
            if let Some(t) = &mut d.defaults[i] {
                later_param(t, &d.params[i..], d.span)?;
                fix(t, d.span, &d.params[..i])?;
            }
        }
    }
    crate::ast::name_tagged_types(&me, module.types.iter());
    for i in 0..module.type_defaults.len() {
        if let Some(t) = &module.type_defaults[i] {
            later_param(t, &module.type_params[i..], module.span)?;
        }
    }
    let own_names: Vec<String> = module.types.iter().map(|d| d.name.clone()).collect();
    let check_params = |tparams: &[String], span: Span| -> Result<()> {
        for p in tparams {
            if own_names.contains(p) {
                return Err(CompileError::new(format!("type parameter `{p}` has the name of a type of this module"), span));
            }
        }
        Ok(())
    };
    for f in &module.functions {
        check_params(&f.type_params, f.span)?;
    }
    for f in module.externs.iter().flat_map(|e| &e.functions) {
        check_params(&f.type_params, f.span)?;
    }
    check_params(&module.type_params, module.span)?;
    let mut fix_all = |t: &mut Type, span: Span, tparams: &[String]| fix(t, span, tparams);
    each_type(module, &mut fix_all)?;
    for s in module.structs.iter_mut() {
        resolve_types(s, prelude)?;
    }
    crate::ast::show_types_in(&me);
    Ok(())
}

/// Whether `t` names another module's type (`Shop.Price`).
fn has_qualified_name(t: &Type) -> bool {
    let found = std::cell::Cell::new(false);
    let _ = lenient(|| {
        t.resolve(&|n, a| {
            found.set(found.get() || n.contains('.'));
            Ok(Type::Named(n.to_string(), a))
        })
    });
    found.get()
}

/// The types written in a statement itself, not in its expressions.
pub(crate) fn statement_types(s: &mut Stmt, fix: &mut dyn FnMut(&mut Type, Span) -> Result<()>) -> Result<()> {
    let span = s.span();
    match s {
        Stmt::Let { ty: Some(t), .. } => fix(t, span)?,
        Stmt::LetPattern { pattern, .. } | Stmt::IfLet { pattern, .. } | Stmt::While { pattern: Some(pattern), .. } | Stmt::Assert { pattern: Some(pattern), .. } => {
            for t in pattern.types_mut() {
                fix(t, span)?;
            }
        }
        _ => {}
    }
    Ok(())
}

/// The types written in an expression itself, not in the parts of it.
pub(crate) fn own_types(e: &mut Expr, fix: &mut dyn FnMut(&mut Type, Span) -> Result<()>) -> Result<()> {
    let span = e.span;
    match &mut e.kind {
        ExprKind::Cast(t, _) | ExprKind::Typed(_, t) => fix(t, span)?,
        ExprKind::TypeArgs(_, ts) => {
            for t in ts.iter_mut() {
                fix(t, span)?;
            }
        }
        ExprKind::SpawnBlock(Some(t), _, _) => fix(t, span)?,
        ExprKind::Lambda(l) => {
            for (_, t, pspan) in l.params.iter_mut() {
                if let Some(t) = t {
                    fix(t, *pspan)?;
                }
            }
            if let Some(t) = &mut l.ret {
                fix(t, span)?;
            }
        }
        ExprKind::Match(_, arms) => {
            for arm in arms.iter_mut() {
                let span = arm.span;
                for t in arm.pattern.types_mut() {
                    fix(t, span)?;
                }
            }
        }
        ExprKind::For(f) => {
            for s in f.sources.iter_mut() {
                let span = s.span;
                for t in s.pattern.types_mut() {
                    fix(t, span)?;
                }
            }
        }
        _ => {}
    }
    Ok(())
}

/// Calls `f` on every type written in the module's functions and extern
/// declarations (not its `type` declarations), with the type parameters in
/// scope.
pub fn each_type(module: &mut Module, f: &mut dyn FnMut(&mut Type, Span, &[String]) -> Result<()>) -> Result<()> {
    fn stmts(body: &mut [Stmt], fix: &mut dyn FnMut(&mut Type, Span) -> Result<()>) -> Result<()> {
        for s in body.iter_mut() {
            statement_types(s, fix)?;
            for e in s.exprs_mut() {
                expr(e, fix)?;
            }
            for b in s.blocks_mut() {
                stmts(b, fix)?;
            }
        }
        Ok(())
    }
    fn expr(e: &mut Expr, fix: &mut dyn FnMut(&mut Type, Span) -> Result<()>) -> Result<()> {
        own_types(e, fix)?;
        for c in e.children_mut() {
            expr(c, fix)?;
        }
        Ok(())
    }
    for func in module.functions.iter_mut().chain(module.natives.iter_mut()) {
        let tparams = func.type_params.clone();
        let mut ffix = |t: &mut Type, span: Span| f(t, span, &tparams);
        for p in func.params.iter_mut() {
            ffix(&mut p.ty, p.span)?;
        }
        // Typed clauses return the union of their definitions' types, which
        // may not be told apart (`list<int>` and `list<string>`): each call
        // takes one definition, and its type (see `typecheck::pick_overload`).
        if func.clauses == Clauses::Typed {
            crate::ast::lenient(|| ffix(&mut func.ret, func.span))?;
        } else {
            ffix(&mut func.ret, func.span)?;
        }
        if let Some(t) = &mut func.receives {
            ffix(t, func.span)?;
        }
        for b in func.bounds.iter_mut() {
            for t in b.interfaces.iter_mut().chain(b.direct.iter_mut()) {
                ffix(t, b.span)?;
            }
        }
        stmts(&mut func.body, &mut ffix)?;
    }
    for ext in module.externs.iter_mut() {
        for func in ext.functions.iter_mut() {
            for p in func.params.iter_mut() {
                f(&mut p.ty, p.span, &func.type_params)?;
            }
            f(&mut func.ret, func.span, &func.type_params)?;
        }
        for field in ext.structure.iter_mut().flat_map(|s| s.fields.iter_mut()) {
            f(&mut field.ty, field.span, &[])?;
        }
    }
    // The shared extern structs' fields, as this declaration sees them.
    for field in module.extern_structs.iter_mut().flat_map(|s| s.fields.iter_mut()) {
        f(&mut field.ty, field.span, &[])?;
    }
    // The Potion side of `extern sql` types: `type geometry(Point) as
    // Point;` names a struct as this file means it (the SQL types of its
    // functions are SQL names).
    for t in module.sql_externs.iter_mut().flat_map(|b| b.types.iter_mut()) {
        f(&mut t.potion, t.span, &[])?;
    }
    for p in module.patterns.iter_mut() {
        for param in p.params.iter_mut() {
            f(&mut param.ty, param.span, &p.type_params)?;
        }
    }
    for s in module.sigils.iter_mut() {
        f(&mut s.ty, s.span, &[])?;
    }
    for a in module.annotations.iter_mut() {
        for t in a.type_args.iter_mut() {
            f(t, a.span, &[])?;
        }
    }
    for c in module.consts.iter_mut() {
        if let Some(t) = &mut c.ty {
            f(t, c.span, &[])?;
        }
        let mut ffix = |t: &mut Type, span: Span| f(t, span, &[]);
        expr(&mut c.value, &mut ffix)?;
    }
    let tparams = module.type_params.clone();
    for (t, span) in module.implements.iter_mut() {
        f(t, *span, &tparams)?;
    }
    for (i, t) in module.type_defaults.iter_mut().enumerate() {
        if let Some(t) = t {
            f(t, module.span, &tparams[..i])?;
        }
    }
    for field in module.fields.iter_mut().flatten() {
        f(&mut field.ty, field.span, &tparams)?;
        if let Some(d) = &mut field.default {
            let mut ffix = |t: &mut Type, span: Span| f(t, span, &[]);
            expr(d, &mut ffix)?;
        }
    }
    Ok(())
}

/// See [`Parser::head_ahead`].
struct Head {
    params: usize,
    definition: bool,
}

struct Parser {
    /// Bracket depth before each token.
    depths: Vec<u32>,
    /// At this depth an `->` belongs to what is around the expression (a
    /// guard, a filter, a source, `after`), so no lambda starts there.
    no_lambda: Option<u32>,
    /// The same for a type: a `->` after it starts a body.
    no_fn_type: Option<u32>,
    tokens: Vec<Token>,
    pos: usize,
    /// Inside a `server`: `call`, `cast` and `receive(` start handlers.
    in_server: bool,
    /// Parsing a `partial struct` or `partial server`: another part may
    /// leave out the parentheses.
    partial_struct: bool,
    /// Parsing an `extern server`: a struct of `start`'s arguments with
    /// plain functions.
    extern_server: bool,
    /// At the position of a `?`: whether `c ? a : b` reads from there (its
    /// two values and where they end), or why not and whether its `:` was
    /// reached. Each `?` is tried once.
    cond_memo: std::collections::HashMap<usize, CondTry>,
    /// Where the statement being read starts, when it may be an assignment
    /// to a field or key (`user.age += 1;`): a `+=` after that target ends
    /// the expression instead of being an error.
    assign_at: Option<Span>,
    /// Functions read along with the last one (the definitions of typed
    /// clauses, `label@1`, ...), for the module.
    extra: Vec<Function>,
    /// Reading the definitions of typed clauses after the first.
    in_typed: bool,
    /// Reading a file of lib/.
    lib: bool,
    /// In `module "Potion.x@" { }`: functions may be named by a string.
    runtime_module: bool,
    /// Inside an `interface`: a signature with no clauses under it is a
    /// function each implementation writes (`required` is then set).
    in_interface: bool,
    /// The constraints of the type parameters just read.
    bounds: Vec<Bound>,
    /// The `T` of the interface being read (`for T`).
    iface_target: String,
    /// Reading a function's type parameters, which may have constraints.
    allow_bounds: bool,
    /// Whether a type parameter may stand for any number of types (`...A`).
    allow_many: bool,
    /// The names that stand for a field here (`[f in fields<T>() -> ...]`):
    /// `f.type` is a type.
    field_names: Vec<String>,
    /// In a `native struct`: its functions have no body.
    in_native: bool,
    /// The `<T: number>` parameters of the function being read: `(T) x` casts.
    numbers: Vec<String>,
    required: bool,
    /// The function whose parameters are being read (for errors).
    current_fn: String,
    /// How many types are open around the one being read, and those deep
    /// enough for a warning (see [`crate::nesting`]).
    type_depth: usize,
    deep_types: Vec<Span>,
    /// The `@Allow.<name>` lines read, each with the token after it while what
    /// it is about is being read (see [`crate::allow`]).
    allows: Vec<Allow>,
    open_allows: Vec<(Allow, usize)>,
    /// `use Allow.unused_use as quiet;`: the function, its name here, and
    /// whether that is used.
    allow_names: Vec<(String, String, bool)>,
}

type CondTry = std::result::Result<(Expr, Expr, usize), (CompileError, bool)>;

/// The calls in the Potion body of a function of `extern rust module ... as
/// block`: `f(...)` calls the block's `f` (`block.f(...)`); other functions
/// are called with their module, `Module.f(...)`.
fn body_calls(body: &mut [Stmt], block: &str, own: &[String]) -> Result<()> {
    fn expr(e: &mut Expr, block: &str, own: &[String]) -> Result<()> {
        for c in e.children_mut() {
            expr(c, block, own)?;
        }
        for b in e.blocks_mut() {
            body_calls(b, block, own)?;
        }
        if let ExprKind::Call(name, args) = &mut e.kind {
            if !own.contains(name) {
                return Err(CompileError::new(
                    format!("`{name}` is not a function of this extern block: a Potion body calls the block's functions by name, and other pure functions with their module, `Module.{name}(...)`"),
                    e.span,
                ));
            }
            let args = std::mem::take(args);
            e.kind = ExprKind::RemoteCall(block.to_string(), name.clone(), args);
        }
        Ok(())
    }
    for s in body.iter_mut() {
        for e in s.exprs_mut() {
            expr(e, block, own)?;
        }
        for b in s.blocks_mut() {
            body_calls(b, block, own)?;
        }
    }
    Ok(())
}

/// Takes out what `is` says, from `mark` on.
fn extract_if<T>(xs: &mut Vec<T>, mark: usize, is: impl Fn(&T) -> bool) -> Vec<T> {
    let tail = xs.split_off(mark.min(xs.len()));
    let (out, kept): (Vec<T>, Vec<T>) = tail.into_iter().partition(|x| is(x));
    xs.extend(kept);
    out
}

impl Parser {
    fn new(tokens: Vec<Token>, in_server: bool) -> Parser {
        let mut depth = 0u32;
        let depths = tokens
            .iter()
            .map(|t| {
                if matches!(t.tok, Tok::RParen | Tok::RBracket | Tok::RBrace) {
                    depth = depth.saturating_sub(1);
                }
                let d = depth;
                if matches!(t.tok, Tok::LParen | Tok::LBracket | Tok::LBrace) {
                    depth += 1;
                }
                d
            })
            .collect();
        Parser { depths, no_lambda: None, no_fn_type: None, tokens, pos: 0, in_server, partial_struct: false, extern_server: false, cond_memo: std::collections::HashMap::new(), assign_at: None, extra: Vec::new(), in_typed: false, in_interface: false, bounds: Vec::new(), numbers: Vec::new(), allow_bounds: false, allow_many: false, field_names: Vec::new(), in_native: false, iface_target: String::new(), required: false, current_fn: String::new(), lib: false, runtime_module: false, type_depth: 0, deep_types: Vec::new(), allows: Vec::new(), open_allows: Vec::new(), allow_names: Vec::new() }
    }

    /// `user?` as a value: the lexer keeps a `?` right after a name in the
    /// name; this makes it the name and a `?` token, which then unwraps or
    /// starts `user? a : b`. Positions after it move by one.
    fn split_question(&mut self) {
        let Tok::Ident(n) = self.peek().clone() else { return };
        let base = n.trim_end_matches('?').to_string();
        let span = self.span();
        let q = Span { col: span.col + base.chars().count(), ..span };
        let extra = n.len() - base.len();
        self.tokens[self.pos].tok = Tok::Ident(base);
        for _ in 0..extra {
            self.tokens.insert(self.pos + 1, Token { tok: Tok::Question, span: q, doc: None });
            self.depths.insert(self.pos + 1, self.depths[self.pos]);
        }
        let at = self.pos;
        let memo = std::mem::take(&mut self.cond_memo);
        self.cond_memo = memo
            .into_iter()
            .map(|(k, v)| {
                let v = v.map(|(y, n, end)| (y, n, if end > at { end + extra } else { end }));
                (if k > at { k + extra } else { k }, v)
            })
            .collect();
    }

    fn peek(&self) -> &Tok {
        &self.tokens[self.pos].tok
    }

    fn span(&self) -> Span {
        self.tokens[self.pos].span
    }

    fn advance(&mut self) -> Token {
        let t = self.tokens[self.pos].clone();
        if self.pos < self.tokens.len() - 1 {
            self.pos += 1;
        }
        t
    }

    fn eat(&mut self, tok: &Tok) -> bool {
        if self.peek() == tok {
            self.advance();
            true
        } else {
            false
        }
    }

    fn expect(&mut self, tok: Tok) -> Result<Span> {
        if *self.peek() == tok {
            Ok(self.advance().span)
        } else {
            Err(self.unexpected(&tok.describe()))
        }
    }

    fn unexpected(&self, wanted: &str) -> CompileError {
        CompileError::new(
            format!("expected {wanted}, found {}", self.peek().describe()),
            self.span(),
        )
    }

    /// The current token is the identifier `w` (a contextual keyword).
    fn word(&self, w: &str) -> bool {
        matches!(self.peek(), Tok::Ident(x) if x == w)
    }

    /// `A.B.C`
    fn path(&mut self) -> Result<(String, Span)> {
        let (mut path, span) = self.ident()?;
        while self.eat(&Tok::Dot) {
            path.push('.');
            path.push_str(&self.ident()?.0);
        }
        Ok((path, span))
    }

    fn tok_at(&self, k: usize) -> Option<&Tok> {
        self.tokens.get(self.pos + k).map(|t| &t.tok)
    }

    /// Whether a type starts `k` tokens ahead, after `spawn receives` (not
    /// the arguments of a call `spawn receives(x)`): a `(` that is a tuple
    /// type is followed, after its `)`, by `{` or `|`.
    fn spawn_type_at(&self, k: usize) -> bool {
        match self.tok_at(k) {
            Some(Tok::LParen) => {
                let mut depth = 0;
                let mut i = k;
                while let Some(t) = self.tok_at(i) {
                    match t {
                        Tok::LParen => depth += 1,
                        Tok::RParen => {
                            depth -= 1;
                            if depth == 0 {
                                return matches!(self.tok_at(i + 1), Some(Tok::LBrace | Tok::Pipe));
                            }
                        }
                        Tok::Eof => return false,
                        _ => {}
                    }
                    i += 1;
                }
                false
            }
            Some(Tok::Semi | Tok::RParen | Tok::Comma | Tok::Dot) | None => false,
            _ => true,
        }
    }

    /// Whether the `assert` at the cursor starts an `assert` statement (and
    /// is not a name: `assert(x);` calls a function `assert`, `assert = 1;`
    /// assigns a variable).
    fn assert_here(&self) -> bool {
        match self.tok_at(1) {
            Some(
                Tok::Let
                | Tok::Const
                | Tok::Ident(_)
                | Tok::Int(_)
                | Tok::Float(_)
                | Tok::Str(_)
                | Tok::Template(_)
                | Tok::Sql(_)
                | Tok::Html(_)
                | Tok::Unchecked
                | Tok::True
                | Tok::False
                | Tok::Bang
                | Tok::Colon
                | Tok::Atom(_)
                | Tok::Try
                | Tok::Match
                | Tok::Regex(..)
                | Tok::LBrace,
            ) => true,
            // `assert [x in xs -> x] == [1];` and `assert -1 == n;`, but not
            // `assert["k"] = 3;`, `assert -= 1;` or `assert--;`.
            Some(Tok::LBracket | Tok::Minus) => {
                let mut depth = 0usize;
                let mut k = 1;
                while let Some(t) = self.tok_at(k) {
                    match t {
                        Tok::LParen | Tok::LBracket | Tok::LBrace => depth += 1,
                        Tok::RParen | Tok::RBracket | Tok::RBrace if depth == 0 => return true,
                        Tok::RParen | Tok::RBracket | Tok::RBrace => depth -= 1,
                        Tok::Assign if depth == 0 => return false,
                        Tok::Semi if depth == 0 => {
                            return !matches!((self.tok_at(k - 2), self.tok_at(k - 1)), (Some(Tok::Plus), Some(Tok::Plus)) | (Some(Tok::Minus), Some(Tok::Minus)));
                        }
                        Tok::Eof => return true,
                        _ => {}
                    }
                    k += 1;
                }
                true
            }
            // `assert (a + b) == c;`, but not `assert(x);`.
            Some(Tok::LParen) => {
                let mut depth = 0usize;
                let mut k = 1;
                while let Some(t) = self.tok_at(k) {
                    match t {
                        Tok::LParen | Tok::LBracket | Tok::LBrace => depth += 1,
                        Tok::RParen | Tok::RBracket | Tok::RBrace => {
                            depth -= 1;
                            if depth == 0 {
                                return self.tok_at(k + 1) != Some(&Tok::Semi);
                            }
                        }
                        Tok::Eof => return false,
                        _ => {}
                    }
                    k += 1;
                }
                false
            }
            _ => false,
        }
    }

    fn word_at(&self, k: usize, w: &str) -> bool {
        matches!(self.tok_at(k), Some(Tok::Ident(x)) if x == w)
    }

    /// At `extern server Name`: a declaration, not an extern block.
    fn at_extern_server(&self) -> bool {
        *self.peek() == Tok::Extern && self.word_at(1, "server") && matches!(self.tok_at(2), Some(Tok::Ident(_)))
    }

    /// At `extern sql {`.
    fn at_extern_sql(&self) -> bool {
        *self.peek() == Tok::Extern && self.word_at(1, "sql") && self.tok_at(2) == Some(&Tok::LBrace)
    }

    /// `extern sql { function similarity(a: string, b: string): float; type
    /// geometry; type ltree as string; }` (see [`ExternSql`]).
    fn extern_sql(&mut self) -> Result<ExternSql> {
        let span = self.expect(Tok::Extern)?;
        self.advance();
        self.expect(Tok::LBrace)?;
        let mut functions = Vec::new();
        let mut types = Vec::new();
        while !matches!(self.peek(), Tok::RBrace | Tok::Eof) {
            let at = self.span();
            if matches!(self.peek(), Tok::Export | Tok::Unchecked | Tok::Pure) {
                return Err(CompileError::new(
                    "an `extern sql` block declares SQL functions as `function name(a: T, ...): R;` and SQL types as `type name;` or `type name as Struct;`: they are for every query of the project, and nothing else is written before them",
                    at,
                ));
            }
            if *self.peek() == Tok::Function {
                self.advance();
                let (name, _) = self.ident().map_err(|_| self.unexpected("the SQL function's name"))?;
                if *self.peek() == Tok::Lt {
                    return Err(CompileError::new("a SQL function has no type parameters: declare it once for each set of types it takes", self.span()));
                }
                let params = self.params()?;
                if let Some(p) = params.iter().find(|p| p.default.is_some()) {
                    return Err(CompileError::new("the parameters of a SQL function have no defaults here: declare it once for each number of arguments it takes", p.span));
                }
                let ret = if self.eat(&Tok::Colon) { self.ty_before_arrow(false)? } else { Type::Void };
                if *self.peek() == Tok::LBrace {
                    return Err(CompileError::new("a SQL function declared in `extern sql` has no body: end it with `;` (a function of the schema is made in its files, with `create function`)", self.span()));
                }
                self.expect(Tok::Semi)?;
                functions.push(SqlFunctionDecl { name, params, ret, span: at });
            } else if self.word("type") {
                self.advance();
                let (name, _) = self.ident().map_err(|_| self.unexpected("the SQL type's name"))?;
                // `geometry(Point, 4326)`: names and numbers.
                let mut modifiers = Vec::new();
                if self.eat(&Tok::LParen) {
                    loop {
                        match self.peek().clone() {
                            Tok::Ident(m) | Tok::Int(m) => {
                                self.advance();
                                modifiers.push(m);
                            }
                            _ => return Err(self.unexpected("a modifier of the SQL type, a name or a number, as in `geometry(Point, 4326)`")),
                        }
                        if !self.eat(&Tok::Comma) {
                            break;
                        }
                    }
                    self.expect(Tok::RParen)?;
                }
                let potion = if self.word("as") {
                    self.advance();
                    self.ty()?
                } else if !modifiers.is_empty() {
                    return Err(CompileError::new(
                        format!("a SQL type with modifiers is the type of a struct, as in `type {name}({}) as Point;`: the type itself is declared by its name alone, `type {name};`", modifiers.join(", ")),
                        self.span(),
                    ));
                } else {
                    Type::Bytes
                };
                self.expect(Tok::Semi)?;
                types.push(SqlTypeDecl { name, modifiers, potion, span: at });
            } else {
                return Err(self.unexpected("`function name(a: T, ...): R;`, `type name;` or `type name as Struct;` in an `extern sql` block"));
            }
        }
        self.expect(Tok::RBrace)?;
        Ok(ExternSql { functions, types, span })
    }

    /// `extern server Database(url: string, pool_size: int = 10) { function
    /// start(state: Database, name: atom): Result<pid<void>, E> ...; export
    /// function query(db: atom, ...) ... }`: read as a struct of `start`'s
    /// arguments (checked by the type checker).
    fn extern_server(&mut self) -> Result<Module> {
        let span = self.advance().span;
        self.extern_server = true;
        let m = self.structure(false);
        self.extern_server = false;
        let mut m = m?;
        m.span = span;
        m.extern_server = true;
        Ok(m)
    }

    /// A function name after `Module.`: an identifier, or `match`.
    /// At a `<` at token `at`: whether type arguments and then `(` follow
    /// (`first<int>(`), read on a copy; then they are type arguments, not
    /// a comparison.
    fn type_args_at(&mut self, at: usize) -> Option<usize> {
        let back = self.pos;
        self.pos = at;
        let ok = self.type_args().is_ok() && *self.peek() == Tok::LParen;
        let end = self.pos;
        self.pos = back;
        ok.then_some(end)
    }

    /// `@Http.get("/orders/${id}")`, `@annotation<Field>`, `@deprecated("...")`
    /// lines (their target is set by the caller).
    fn annotations(&mut self) -> Result<Vec<Annotation>> {
        let mut out = Vec::new();
        while *self.peek() == Tok::At {
            if self.allow()? {
                continue;
            }
            let span = self.advance().span;
            if !matches!(self.peek(), Tok::Ident(_)) {
                return Err(self.unexpected("the name of an annotation after `@`, as in `@deprecated(\"use f2\")`"));
            }
            let (mut name, _) = self.path()?;
            if self.allowed_name(&name) == Some(crate::allow::Kind::UnusedResult) {
                name = crate::allow::IN_CALLERS.to_string();
            }
            let type_args = if *self.peek() == Tok::Lt { self.type_args()? } else { Vec::new() };
            let args = if self.eat(&Tok::LParen) { self.args()? } else { Vec::new() };
            out.push(Annotation { target: AnnotationTarget::Function(String::new()), name, type_args, args, span, on: span, key: None, problem: None, asks: Vec::new() });
        }
        Ok(out)
    }

    /// The warning an annotation's name allows: `Allow.unused_use`, or what
    /// `use Allow.unused_use as quiet;` made of it.
    fn allowed_name(&mut self, name: &str) -> Option<crate::allow::Kind> {
        if let Some((f, _, used)) = self.allow_names.iter_mut().find(|(_, alias, _)| alias == name) {
            *used = true;
            return crate::allow::Kind::named(f);
        }
        crate::allow::Kind::named(name.strip_prefix(crate::allow::MODULE)?.strip_prefix('.')?)
    }

    /// Reads one `@Allow.<name>`, if one is here. (With `in_callers: true` it
    /// is an annotation like others.)
    fn allow(&mut self) -> Result<bool> {
        let start = self.pos;
        if *self.peek() != Tok::At || !matches!(self.tok_at(1), Some(Tok::Ident(_))) {
            return Ok(false);
        }
        let span = self.advance().span;
        let (name, _) = self.path()?;
        let Some(kind) = self.allowed_name(&name) else {
            self.pos = start;
            return Ok(false);
        };
        if self.eat(&Tok::LParen) {
            let args = self.args()?;
            let given = match args.as_slice() {
                [] => Some(false),
                [Expr { kind: ExprKind::NamedArg(n, v), .. }] if n == "in_callers" => if let ExprKind::Bool(b) = v.kind { Some(b) } else { None },
                [Expr { kind: ExprKind::Bool(b), .. }] => Some(*b),
                _ => None,
            };
            match given {
                Some(false) => {}
                Some(true) if kind == crate::allow::Kind::UnusedResult => {
                    self.pos = start;
                    return Ok(false);
                }
                _ if kind == crate::allow::Kind::UnusedResult => return Err(CompileError::new("`@Allow.unused_result` takes `in_callers: true` or nothing", span)),
                _ => return Err(CompileError::new(format!("`@Allow.{}` takes no arguments", kind.name()), span)),
            }
        }
        // (An expression may be read twice.)
        self.allows.retain(|a| a.span != span);
        self.open_allows.retain(|(a, _)| a.span != span);
        let (at, next) = (self.pos, self.span());
        for (_, after) in self.open_allows.iter_mut().filter(|(_, after)| *after == start) {
            *after = at;
        }
        self.open_allows.push((Allow { kind, span, next, end: next }, at));
        Ok(true)
    }

    /// The `@Allow` lines before a statement, a `use` line or a declaration.
    /// `annotated`: other annotations may follow.
    fn allow_lines(&mut self, annotated: bool) -> Result<()> {
        while self.allow()? {}
        if !annotated && *self.peek() == Tok::At {
            let span = self.span();
            let anns = self.annotations()?;
            let message = match anns.first() {
                Some(a) if a.name == crate::allow::IN_CALLERS => "`@Allow.unused_result(in_callers: true)` goes on a function: it is about the calls of it".to_string(),
                Some(a) if a.name.starts_with("Allow.") => format!("there is no warning `{}`: there is {}", &a.name["Allow.".len()..], crate::allow::names()),
                Some(a) => format!("`@{}` does not go here: an annotation goes on a function or on a struct's field, and only `@Allow` on other declarations and on statements", a.name),
                None => "`@Allow` comes before what it is about".to_string(),
            };
            return Err(CompileError::new(message, anns.first().map_or(span, |a| a.span)));
        }
        Ok(())
    }

    /// Ends the `@Allow`s after the first `mark` whose statement or
    /// declaration has been read.
    fn end_allows(&mut self, mark: usize) {
        let pos = self.pos;
        let end = self.tokens[pos.saturating_sub(1)].span;
        for (a, _) in extract_if(&mut self.open_allows, mark, |(_, after)| pos > *after) {
            self.allows.push(Allow { end, ..a });
        }
    }

    /// At the end of a block or a file.
    fn no_open_allows(&mut self, mark: usize) -> Result<()> {
        self.end_allows(mark);
        match self.open_allows.get(mark) {
            Some((a, _)) => Err(CompileError::new(format!("`@Allow.{}` comes before what it is about, and nothing follows it", a.kind.name()), a.span)),
            None => Ok(()),
        }
    }

    fn at_const(&self) -> bool {
        *self.peek() == Tok::Const || (*self.peek() == Tok::Export && self.tok_at(1) == Some(&Tok::Const))
    }

    /// `export const READ = 0b100;`, `const TIMEOUT: float = 5;`, and after
    /// `@embed("welcome.txt")` `const WELCOME: string;`. (`earlier`: the
    /// module's others.)
    fn constant(&mut self, annotations: Vec<Annotation>, earlier: &[ConstDecl]) -> Result<ConstDecl> {
        let mut embed = None;
        for a in annotations {
            if !matches!(a.name.as_str(), "embed" | "Core.embed") {
                return Err(CompileError::new(format!("`@{}` does not go on a constant: only `@embed(\"file.txt\")` does", a.name), a.span));
            }
            let path = match a.args.as_slice() {
                [Expr { kind: ExprKind::Str(path), span, .. }] => crate::embed::Embed { path: path.clone(), span: *span, json: None, problem: None },
                _ => return Err(CompileError::new("`@embed` takes the path of a file as a plain text: `@embed(\"welcome.txt\")`", a.span)),
            };
            if embed.replace(path).is_some() {
                return Err(CompileError::new("a constant has one `@embed`", a.span));
            }
        }
        let export = self.eat(&Tok::Export);
        self.advance();
        let span = self.span();
        let Tok::Ident(name) = self.peek().clone() else {
            return Err(self.unexpected("the constant's name, in capitals: `const MAX_SIZE = 100;`"));
        };
        self.advance();
        if !const_name(&name) {
            return Err(CompileError::new(format!("a constant's name is in capitals, digits and `_`: `{}`", name.to_uppercase()), span));
        }
        if let Some(prev) = earlier.iter().find(|c| c.name == name) {
            return Err(CompileError::new(format!("constant `{name}` is also at line {}", prev.span.line), span));
        }
        let ty = if self.eat(&Tok::Colon) { Some(self.ty()?) } else { None };
        let value = match &embed {
            Some(e) => {
                if *self.peek() == Tok::Assign {
                    return Err(CompileError::new(format!("the value of `{name}` is the file `{}`: write `const {name}: string;`, without `=`", e.path), self.span()));
                }
                if ty.is_none() {
                    return Err(CompileError::new(format!("an embedded constant has a type, `string` or `bytes`: `const {name}: string;`"), span));
                }
                // (See `crate::embed`.)
                Expr::new(ExprKind::Str(String::new()), e.span)
            }
            None => {
                if ty.is_some() && *self.peek() == Tok::Semi {
                    return Err(CompileError::new(format!("constant `{name}` has no value: write `= ...`, or `@embed(\"file.txt\")` before it for the content of a file"), span));
                }
                self.expect(Tok::Assign)?;
                self.expr()?
            }
        };
        self.expect(Tok::Semi)?;
        Ok(ConstDecl { name, ty, value, export, used: true, embed, span })
    }

    /// `<T, U>` of a call.
    fn type_args(&mut self) -> Result<Vec<Type>> {
        self.expect(Tok::Lt)?;
        let mut types = vec![self.ty()?];
        while self.eat(&Tok::Comma) {
            types.push(self.ty()?);
        }
        self.expect(Tok::Gt)?;
        Ok(types)
    }

    fn function_name(&mut self) -> Result<(String, Span)> {
        if *self.peek() == Tok::Match {
            let span = self.advance().span;
            return Ok(("match".to_string(), span));
        }
        self.ident()
    }

    fn ident(&mut self) -> Result<(String, Span)> {
        match self.peek().clone() {
            Tok::Ident(name) if name.ends_with(['?', '!']) => Err(CompileError::new(
                format!(
                    "`{name}`: names ending in `?` or `!` are only for the real name of an extern function, \
                     renamed with `as`: `function {name} as {}(...)`",
                    name.trim_end_matches(['?', '!'])
                ),
                self.span(),
            )),
            Tok::Ident(name) => {
                let span = self.advance().span;
                Ok((name, span))
            }
            _ => Err(self.unexpected("an identifier")),
        }
    }

    fn module(&mut self) -> Result<Module> {
        let span = self.span();
        let pure = self.eat(&Tok::Pure);
        self.expect(Tok::Module)?;
        // `module "Potion.num@" { ... }`: a module of the lib's run time,
        // which generated code calls by that Erlang name. No program can
        // name it, and a build has it only when some module calls it.
        if let Tok::Str(full) = self.peek().clone() {
            let nspan = self.advance().span;
            let short = full.strip_prefix("Potion.").filter(|n| n.ends_with('@') && n.len() > 1 && !n[..n.len() - 1].contains(['@', '.']));
            let name = match short {
                Some(n) if self.lib && !pure => n.to_string(),
                Some(_) if pure => return Err(CompileError::new("a module of the run time is not `pure`", nspan)),
                Some(_) => return Err(CompileError::new("a module named by a string (`module \"Potion.num@\"`) is only for the lib's run time: give the module a name", nspan)),
                None => return Err(CompileError::new(format!("`module \"{full}\"`: a module of the run time is named `\"Potion.<name>@\"`"), nspan)),
            };
            self.expect(Tok::LBrace)?;
            self.runtime_module = true;
            let body = self.module_body(name, span, pure, None, Vec::new());
            self.runtime_module = false;
            return body;
        }
        let (name, _) = self.ident()?;
        if *self.peek() == Tok::Colon {
            return Err(CompileError::new(
                "a module does not implement interfaces: use a struct, which may have no fields (`struct Name(): Interface { functions }`)",
                self.span(),
            ));
        }
        self.expect(Tok::LBrace)?;
        self.module_body(name, span, pure, None, Vec::new())
    }

    /// `interface Money for T { function add(a: T, b: T): T; function label(a: T): string -> "money"; }`,
    /// `interface Store for server { call get(key: string): Option<string>; }`.
    fn interface(&mut self) -> Result<Module> {
        let span = self.advance().span;
        let (name, nspan) = self.ident()?;
        if !name.starts_with(|c: char| c.is_ascii_uppercase()) {
            return Err(CompileError::new(format!("an interface name starts with an uppercase letter: `{}`", upper_first(&name)), nspan));
        }
        let (type_params, type_defaults) = self.type_params_with_defaults()?;
        if *self.peek() != Tok::For {
            return Err(self.unexpected(&format!("`for` and the name of the implementing type, as in `interface {name} for T {{ ... }}`")));
        }
        self.advance();
        let server = self.word("server") && self.tok_at(1) == Some(&Tok::LBrace);
        let target = if server {
            self.advance();
            "server".to_string()
        } else {
            let (t, tspan) = self.ident()?;
            if !t.starts_with(|c: char| c.is_ascii_uppercase()) || type_params.contains(&t) {
                return Err(CompileError::new(format!("`for {t}`: the implementing type's name starts with an uppercase letter and is not one of the type parameters"), tspan));
            }
            t
        };
        let implements = if server { Vec::new() } else { self.implements()? };
        self.expect(Tok::LBrace)?;
        let mut functions: Vec<Function> = Vec::new();
        let mut natives: Vec<Function> = Vec::new();
        let outer = std::mem::replace(&mut self.in_interface, true);
        // `for server`: its `call`s and `cast`s, written without the state.
        let outer_server = std::mem::replace(&mut self.in_server, server);
        self.iface_target = target.clone();
        let mark = self.open_allows.len();
        let result = (|| -> Result<()> {
            while !matches!(self.peek(), Tok::RBrace | Tok::Eof) {
                self.end_allows(mark);
                self.allow_lines(false)?;
                if *self.peek() == Tok::Export {
                    return Err(CompileError::new("an interface's functions are not marked `export`: every implementation exports them", self.span()));
                }
                if server {
                    if !(self.word("call") || self.word("cast")) {
                        return Err(self.unexpected("`call` or `cast`: an interface `for server` lists what its servers take, as in `call get(key: string): string;`"));
                    }
                } else if !matches!(self.peek(), Tok::Function) {
                    return Err(self.unexpected("`function`"));
                }
                self.required = false;
                let mut f = self.function()?;
                if server {
                    if !self.required {
                        return Err(CompileError::new(format!("`{}`: an interface `for server` has no default bodies: each server writes its own", f.name), f.span));
                    }
                    if matches!(f.handler, Some(Handler::Call { .. })) && f.ret == Type::Void {
                        return Err(CompileError::new(format!("the caller of `{0}` waits for an answer, and it gives none: write its type, as in `call {0}(...): int;`, or make it a `cast`, which nobody waits for", f.name), f.span));
                    }
                    // The server it is called on comes first.
                    f.params.insert(0, Param { name: "server@".into(), ty: Type::Var(target.clone()), span: f.span, default: None, label: None });
                }
                if !self.extra.is_empty() {
                    return Err(CompileError::new(format!("`{}` cannot have typed clauses in an interface: give it one signature", f.name), f.span));
                }
                // The interface's type parameters and the implementing type
                // come before the function's own.
                let mut tps = type_params.clone();
                tps.push(target.clone());
                if let Some(t) = f.type_params.iter().find(|t| tps.contains(t)) {
                    return Err(CompileError::new(format!("type parameter `{t}` is already a type parameter of the interface"), f.span));
                }
                tps.append(&mut f.type_params);
                f.type_params = tps;
                f.visibility = Visibility::Export;
                if std::mem::take(&mut self.required) {
                    natives.push(f);
                } else {
                    functions.push(f);
                }
            }
            Ok(())
        })();
        self.in_interface = outer;
        self.in_server = outer_server;
        result?;
        self.expect(Tok::RBrace)?;
        let mut m = self.bodyless_struct(name, span, None, type_params)?;
        m.functions = functions;
        m.natives = natives;
        m.type_defaults = type_defaults;
        m.implements = implements;
        m.interface = Some(InterfaceDecl { target, server });
        Ok(m)
    }

    /// `: Money, Node` after a struct's or server's fields.
    fn implements(&mut self) -> Result<Vec<(Type, Span)>> {
        let mut out = Vec::new();
        if !self.eat(&Tok::Colon) {
            return Ok(out);
        }
        loop {
            let span = self.span();
            let t = self.ty()?;
            if !matches!(t, Type::Named(..)) {
                return Err(CompileError::new(format!("`{t}` is not an interface: after `:` come the interfaces it implements"), span));
            }
            out.push((t, span));
            if !self.eat(&Tok::Comma) {
                break;
            }
        }
        Ok(out)
    }

    /// `struct User(name: string, active: bool = true) { functions }`, or
    /// `struct Point(x: int, y: int);` without functions.
    /// `server Cache(items: map<string, string> = {}) { handlers }` too:
    /// a struct whose fields are the server's state.
    fn structure(&mut self, server: bool) -> Result<Module> {
        let span = self.advance().span;
        let kind = if server {
            "server"
        } else if self.extern_server {
            "extern server"
        } else {
            "struct"
        };
        let (name, nspan) = self.ident()?;
        if !name.starts_with(|c: char| c.is_ascii_uppercase()) {
            return Err(CompileError::new(format!("{} {kind} name starts with an uppercase letter: `{}`", if self.extern_server { "an" } else { "a" }, upper_first(&name)), nspan));
        }
        if self.extern_server && *self.peek() == Tok::Lt {
            return Err(CompileError::new("an extern server cannot take type parameters yet", self.span()));
        }
        let (type_params, type_defaults) = self.type_params_with_defaults()?;
        let form = format!("the fields go in parentheses: `{kind} {name}(name: string, age: int) {{ functions }}`");
        if *self.peek() == Tok::LBrace && self.partial_struct {
            // Another part of a `partial` struct or server: only functions.
            self.advance();
            let outer = std::mem::replace(&mut self.in_server, server);
            let body = self.module_body(name, span, false, Some(Vec::new()), type_params);
            self.in_server = outer;
            let mut m = body?;
            m.span = span;
            m.server = server;
            m.type_defaults = type_defaults;
            return Ok(m);
        }
        if *self.peek() == Tok::LBrace {
            return Err(CompileError::new(form, self.span()));
        }
        self.expect(Tok::LParen)?;
        let mut fields: Vec<StructField> = Vec::new();
        let mut field_annotations: Vec<Annotation> = Vec::new();
        while *self.peek() != Tok::RParen {
            // `@Json.name("created_at") created: DateTime`.
            let mark = self.open_allows.len();
            let mut anns = self.annotations()?;
            if let Some((a, _)) = self.open_allows.get(mark) {
                return Err(CompileError::new("a field has no warnings: write `@Allow` above the `struct`, or above the line that has the warning", a.span));
            }
            if !(matches!(self.peek(), Tok::Ident(_)) && self.tok_at(1) == Some(&Tok::Colon)) {
                return Err(self.unexpected("a field (`name: type`)"));
            }
            let (fname, fspan) = self.ident()?;
            for a in anns.iter_mut() {
                a.target = AnnotationTarget::Field(fname.clone());
            }
            field_annotations.extend(anns);
            self.advance();
            if fields.iter().any(|f| f.name == fname) {
                return Err(CompileError::new(format!("field `{fname}` is declared twice"), fspan));
            }
            let ty = self.ty()?;
            let default = if self.eat(&Tok::Assign) { Some(self.default_value(&ty)?) } else { None };
            fields.push(StructField { name: fname, ty, default, span: fspan });
            if !self.eat(&Tok::Comma) {
                break;
            }
        }
        let rparen = self.span();
        self.expect(Tok::RParen)?;
        let implements = self.implements()?;
        if self.extern_server {
            if let Some((_, at)) = implements.iter().find(|(t, _)| !matches!(t, Type::Named(n, _) if n == SQL_DATABASE || n == "SqlDatabase")) {
                return Err(CompileError::new("an extern server implements no interface but `SqlDatabase` yet", *at));
            }
            if *self.peek() != Tok::LBrace {
                return Err(self.unexpected(&format!(
                    "`{{` and its functions: an extern server has a `start` function, as in `extern server {name}(...) {{ function start(state: {name}, name: atom): Result<pid<void>, string> ... }}`"
                )));
            }
        }
        // A server may have no state: `server Ticker() { ... }`, an extern
        // server no arguments, and a struct that implements interfaces no
        // fields.
        if fields.is_empty() && !server && !self.extern_server && implements.is_empty() {
            return Err(CompileError::new("a struct has at least one field (`name: type`), unless it implements an interface (`struct Name(): Interface { ... }`)", rparen));
        }
        // `struct Point(x: int, y: int);`: no functions.
        let mut m = if self.eat(&Tok::Semi) {
            self.bodyless_struct(name, span, Some(fields), type_params)?
        } else {
            if *self.peek() != Tok::LBrace {
                return Err(self.unexpected("`{` with the struct's functions, or `;`"));
            }
            self.advance();
            let outer = std::mem::replace(&mut self.in_server, server);
            let body = self.module_body(name, span, false, Some(fields), type_params);
            self.in_server = outer;
            body?
        };
        m.span = span;
        m.server = server;
        m.type_defaults = type_defaults;
        m.parens = true;
        m.implements = implements;
        m.annotations.splice(0..0, field_annotations);
        Ok(m)
    }

    /// A `provide { ... }` block at the top of a file. Each entry becomes a
    /// function, which [`provide::assemble`] turns into what `= provided`
    /// calls.
    fn provide_block(&mut self) -> Result<Module> {
        let span = self.span();
        let mut m = self.bodyless_struct(provide::MODULE.into(), span, None, Vec::new())?;
        for (k, e) in self.provide_entries()?.into_iter().enumerate() {
            let mut f = provide::function(&provide::entry(k), e.ty, e.value);
            f.span = e.what.span;
            m.functions.push(f);
            m.provide.entries.push(e.what);
        }
        m.functions.extend(provide::helpers());
        Ok(m)
    }

    /// `provide { SqlDatabase as Reports: App.ReportsDb, Settings: once Main.load() }`.
    fn provide_entries(&mut self) -> Result<Vec<provide::Written>> {
        self.advance();
        self.expect(Tok::LBrace)?;
        let mut out: Vec<provide::Written> = Vec::new();
        while *self.peek() != Tok::RBrace {
            let span = self.span();
            if !matches!(self.peek(), Tok::Ident(_)) {
                return Err(self.unexpected("the type that is provided, as in `TokenStore: App.MemoryTokens`"));
            }
            let ty = self.ty()?;
            let name = if self.word("as") {
                self.advance();
                let (n, nspan) = self.ident()?;
                if !n.starts_with(|c: char| c.is_ascii_uppercase()) {
                    return Err(CompileError::new(format!("the name of a provided value starts with an uppercase letter: `as {}`", upper_first(&n)), nspan));
                }
                Some(n)
            } else {
                None
            };
            self.expect(Tok::Colon).map_err(|_| self.unexpected("`:` and the value, as in `TokenStore: App.MemoryTokens`"))?;
            let mut kind = ProvideKind::Each;
            while (self.word("once") || self.word("scoped")) && !matches!(self.tok_at(1), Some(Tok::Comma | Tok::RBrace | Tok::Dot)) {
                let word = if self.word("once") { ProvideKind::Once } else { ProvideKind::Scoped };
                if kind != ProvideKind::Each {
                    return Err(CompileError::new("a value is `once` or `scoped`, not both: `once` keeps one value, and `scoped` lets it change", self.span()));
                }
                kind = word;
                self.advance();
            }
            let value = self.expr()?;
            out.push(provide::Written { ty, value, what: ProvideEntry { name, kind, span } });
            if !self.eat(&Tok::Comma) {
                break;
            }
        }
        self.expect(Tok::RBrace).map_err(|_| self.unexpected("`,` or `}` in `provide`"))?;
        Ok(out)
    }

    /// The default of a parameter or field of type `ty`: a constant, or
    /// `provided`, `provided Reports`, `provided ?? SystemClock()`.
    fn default_value(&mut self, ty: &Type) -> Result<Expr> {
        if !self.word("provided") {
            return self.expr();
        }
        let span = self.advance().span;
        let name = match self.peek().clone() {
            Tok::Ident(n) => {
                if !n.starts_with(|c: char| c.is_ascii_uppercase()) {
                    return Err(self.unexpected("the name of a provided value, as in `provided Reports`"));
                }
                self.advance();
                Some(n)
            }
            _ => None,
        };
        let otherwise = if self.eat(&Tok::Default) { Some(self.expr()?) } else { None };
        Ok(Expr::new(ExprKind::Provided(Box::new(Provided { ty: ty.clone(), name, otherwise, from: ProvidedFrom::Unknown, elsewhere: Vec::new() })), span))
    }

    /// `supervisor App(strategy: #one_for_one) { child cache = Cache(); child payments = Payments; }`
    fn supervisor(&mut self) -> Result<Module> {
        let span = self.advance().span;
        let (name, nspan) = self.ident()?;
        if !name.starts_with(|c: char| c.is_ascii_uppercase()) {
            return Err(CompileError::new(format!("a supervisor name starts with an uppercase letter: `{}`", upper_first(&name)), nspan));
        }
        let mut sup = Supervisor { strategy: "one_for_one".into(), max_restarts: 3, max_seconds: 5, children: Vec::new() };
        if self.eat(&Tok::LParen) {
            let mut seen: Vec<String> = Vec::new();
            while *self.peek() != Tok::RParen {
                let (opt, ospan) = self.ident()?;
                if seen.contains(&opt) {
                    return Err(CompileError::new(format!("`{opt}` is given twice"), ospan));
                }
                seen.push(opt.clone());
                self.expect(Tok::Colon)?;
                match opt.as_str() {
                    "strategy" => {
                        let value = match self.peek() {
                            Tok::Atom(a) if ["one_for_one", "one_for_all", "rest_for_one"].contains(&a.as_str()) => a.clone(),
                            Tok::Colon => return Err(self.old_atom()),
                            _ => return Err(self.unexpected("a strategy: `#one_for_one`, `#one_for_all` or `#rest_for_one`")),
                        };
                        self.advance();
                        sup.strategy = value;
                    }
                    "max_restarts" | "max_seconds" => {
                        let Tok::Int(n) = self.peek().clone() else {
                            return Err(self.unexpected("a number"));
                        };
                        self.advance();
                        let n: i64 = n.replace('_', "").parse().map_err(|_| CompileError::new("too big", ospan))?;
                        if opt == "max_restarts" { sup.max_restarts = n } else { sup.max_seconds = n.max(1) }
                    }
                    _ => {
                        return Err(CompileError::new(
                            format!("a supervisor has no option `{opt}` (it has `strategy`, `max_restarts` and `max_seconds`)"),
                            ospan,
                        ))
                    }
                }
                if !self.eat(&Tok::Comma) {
                    break;
                }
            }
            self.expect(Tok::RParen)?;
        }
        self.expect(Tok::LBrace)?;
        let mut functions = Vec::new();
        // `Cache();`, `Counter(count: 5) as Clicks;`, `Payments();`: a server
        // with its initial state, or a supervisor (told apart once the
        // modules are known: `resolve::qualified_types`).
        let mark = self.open_allows.len();
        while *self.peek() != Tok::RBrace {
            self.end_allows(mark);
            self.allow_lines(false)?;
            if self.word("child") && matches!(self.tok_at(1), Some(Tok::Ident(_))) && self.tok_at(2) == Some(&Tok::Assign) {
                return Err(CompileError::new(
                    "a supervisor lists its children: `Cache();`, `Payments();`, and names a copy with `as`: `Cache() as Sessions;`",
                    self.span(),
                ));
            }
            // `provide MemoryTokens();`: the `provided` value of its types.
            let provide_at = self.span();
            let provided = self.word("provide") && (matches!(self.tok_at(1), Some(Tok::Ident(n)) if n.starts_with(|c: char| c.is_ascii_uppercase())) || self.word_at(1, "manual"));
            if provided {
                self.advance();
            }
            // `manual Room(number: _);`: a contextual word before an entry.
            let manual = self.word("manual") && matches!(self.tok_at(1), Some(Tok::Ident(n)) if n.starts_with(|c: char| c.is_ascii_uppercase()));
            if manual {
                self.advance();
            }
            // `Topic<string, ChatMsg>()`: a topic (lib/Core.potion).
            if self.word("Topic") && self.tok_at(1) == Some(&Tok::Lt) {
                let cspan = self.advance().span;
                if manual {
                    return Err(CompileError::new("`manual` is for servers opened per key, not topics", cspan));
                }
                self.advance();
                let key = self.ty()?;
                self.expect(Tok::Comma).map_err(|_| self.unexpected("`,` and the message type: `Topic<string, ChatMsg>()`"))?;
                let message = self.ty()?;
                self.expect(Tok::Gt)?;
                self.expect(Tok::LParen).map_err(|_| self.unexpected("`()` after a topic: `Topic<string, ChatMsg>()`"))?;
                // `(all_nodes: true)`: published on every connected node.
                let mut all_nodes = false;
                if *self.peek() != Tok::RParen {
                    let at = self.span();
                    let named_all = self.word("all_nodes") && self.tok_at(1) == Some(&Tok::Colon);
                    if !named_all {
                        return Err(CompileError::new("a topic takes only `all_nodes`, as in `Topic<string, ChatMsg>(all_nodes: true)`", at));
                    }
                    self.advance();
                    self.advance();
                    all_nodes = match self.peek() {
                        Tok::True => true,
                        Tok::False => false,
                        _ => return Err(CompileError::new("`all_nodes` is `true` or `false`, as in `Topic<string, ChatMsg>(all_nodes: true)`", self.span())),
                    };
                    self.advance();
                }
                self.expect(Tok::RParen).map_err(|_| self.unexpected("`)`: a topic takes only `all_nodes: true`"))?;
                let (cname, named) = if self.word("as") {
                    self.advance();
                    let (n, nspan) = self.ident()?;
                    if !n.starts_with(|c: char| c.is_ascii_uppercase()) {
                        return Err(CompileError::new(format!("a child's name starts with an uppercase letter: `as {}`", upper_first(&n)), nspan));
                    }
                    (n, true)
                } else {
                    ("Topic".to_string(), false)
                };
                if let (Some(_), at) = (self.idle_timeout()?, cspan) {
                    return Err(CompileError::new("`idle_timeout` is for servers opened per key, not topics", at));
                }
                self.expect(Tok::Semi).map_err(|_| self.unexpected("`;` after a child (or `as Name;` to name it)"))?;
                if sup.children.iter().any(|c| c.name == cname) {
                    return Err(CompileError::new(format!("`{name}.{cname}` is listed twice: name a copy with `as`, as in `Topic<...>() as Other{cname};`"), cspan));
                }
                let ty = Type::Named("Topic".into(), vec![key, message]);
                // Only for its type, resolved with the module's: see
                // `resolve::qualified_types`, which drops it.
                functions.push(Function {
                    infer: false,
                    found: false,
                    bounds: Vec::new(),
                    visibility: Visibility::Private,
                    pure: false,
                    portable: false,
                    native: false,
                    inline: false,
                    name: format!("child@{cname}"),
                    type_params: Vec::new(),
                    params: Vec::new(),
                    ret: ty.clone(),
                    receives: None,
                    handler: None,
                    clauses: Clauses::None,
                    body: Vec::new(),
                    span: cspan,
                });
                sup.children.push(Child { name: cname, ty: "Topic".into(), named, keys: Vec::new(), manual: false, idle_timeout: None, topic: Some(ty), all_nodes, supervisor: None, provided, extern_server: false, database: false, span: cspan });
                continue;
            }
            let mut value = self.expr()?;
            let cspan = value.span;
            // `Cache<string, int>() as Counts;`: the types of a generic server.
            let mut type_args = Vec::new();
            if let ExprKind::TypeArgs(inner, ts) = value.kind {
                type_args = ts;
                value = *inner;
            }
            let ty = match &value.kind {
                ExprKind::Call(n, _) if n.starts_with(|c: char| c.is_ascii_uppercase()) => n.clone(),
                ExprKind::RemoteCall(m, f, _) if f.starts_with(|c: char| c.is_ascii_uppercase()) => format!("{m}.{f}"),
                _ => {
                    return Err(CompileError::new(
                        "a child is a server with its initial state, `Cache(...)`, or a supervisor, `Payments()`",
                        value.span,
                    ))
                }
            };
            let (cname, named) = if self.word("as") {
                self.advance();
                let (n, nspan) = self.ident()?;
                if !n.starts_with(|c: char| c.is_ascii_uppercase()) {
                    return Err(CompileError::new(format!("a child's name starts with an uppercase letter: `as {}`", upper_first(&n)), nspan));
                }
                (n, true)
            } else {
                (ty.rsplit('.').next().unwrap_or(&ty).to_string(), false)
            };
            let idle_timeout = self.idle_timeout()?;
            self.expect(Tok::Semi).map_err(|_| self.unexpected("`;` after a child (or `as Name;` to name it)"))?;
            // `Cart(user_id: _, limit: 100)`: the fields given `_` are the
            // key, given at run time (`App.Cart(42)`); their types are known
            // once the server is (`resolve::supervisor_children`).
            let mut keys: Vec<String> = Vec::new();
            if let ExprKind::Call(_, args) | ExprKind::RemoteCall(_, _, args) = &mut value.kind {
                for a in args.iter_mut() {
                    if let ExprKind::NamedArg(field, v) = &mut a.kind {
                        if matches!(v.kind, ExprKind::Placeholder) {
                            v.kind = ExprKind::Var(field.clone());
                            keys.push(field.clone());
                        }
                    }
                }
            }
            fn stray(e: &Expr) -> Option<Span> {
                if matches!(e.kind, ExprKind::Placeholder) {
                    return Some(e.span);
                }
                e.children().into_iter().find_map(stray)
            }
            if let Some(at) = stray(&value) {
                return Err(CompileError::new("`_` stands for a whole field given at run time, as in `Cart(user_id: _)`", at));
            }
            if provided && !keys.is_empty() {
                return Err(CompileError::new(
                    format!("`{ty}` is opened per key, so there is no single one to provide: pass the key where it is used, as in `{name}.{cname}(42)`"),
                    provide_at,
                ));
            }
            if idle_timeout.is_some() && keys.is_empty() {
                return Err(CompileError::new(
                    format!(
                        "`idle_timeout` is for servers opened per key, which open again when used: give the key fields `_`, as in `{}(id: _) idle_timeout 60_000;`",
                        ty.rsplit('.').next().unwrap_or(&ty)
                    ),
                    cspan,
                ));
            }
            if manual && keys.is_empty() {
                return Err(CompileError::new(
                    format!("`manual` is for servers opened per key: give the key fields `_`, as in `manual {}(id: _);`", ty.rsplit('.').next().unwrap_or(&ty)),
                    cspan,
                ));
            }
            if sup.children.iter().any(|c| c.name == cname) {
                return Err(CompileError::new(
                    format!("`{}.{cname}` is listed twice: name a copy with `as`, as in `{ty}() as Other{cname};`", name),
                    cspan,
                ));
            }
            // The child's initial state, built each time it starts, in the
            // copy whose registered names start with `prefix@`.
            if !type_args.is_empty() {
                let at = value.span;
                value = Expr::new(ExprKind::TypeArgs(Box::new(value), type_args.clone()), at);
            }
            functions.push(Function {
                infer: false,
                found: false,
                bounds: Vec::new(),
                visibility: Visibility::Private,
                pure: false,
                portable: false,
                native: false,
                inline: false,
                name: format!("child@{cname}"),
                type_params: Vec::new(),
                params: std::iter::once(Param { name: "prefix@".into(), ty: Type::String, span: cspan, default: None, label: None })
                    .chain(keys.iter().map(|k| Param { name: k.clone(), ty: Type::Void, span: cspan, default: None, label: None }))
                    .collect(),
                ret: Type::Named(ty.clone(), type_args),
                receives: None,
                handler: None,
                clauses: Clauses::None,
                body: vec![Stmt::Return { value: Some(value), span: cspan }],
                span: cspan,
            });
            sup.children.push(Child { name: cname, ty, named, keys, manual, idle_timeout, topic: None, all_nodes: false, supervisor: None, provided, extern_server: false, database: false, span: cspan });
        }
        self.expect(Tok::RBrace)?;
        if sup.children.is_empty() {
            return Err(CompileError::new("a supervisor has at least one child: `Cache();`", span));
        }
        let mut m = self.bodyless_struct(name, span, None, Vec::new())?;
        m.functions = functions;
        m.supervisor = Some(sup);
        Ok(m)
    }

    /// A struct without a body.
    fn bodyless_struct(&mut self, name: String, span: Span, fields: Option<Vec<StructField>>, type_params: Vec<String>) -> Result<Module> {
        Ok(Module {
            name,
            namespace: None,
            uses: Vec::new(),
            pure: false,
            functions: Vec::new(),
            natives: Vec::new(),
            span,
            externs: Vec::new(),
            sql_externs: Vec::new(),
            types: Vec::new(),
            fields,
            type_params,
            type_defaults: Vec::new(),
            structs: Vec::new(),
            extern_structs: Vec::new(),
            checked_structs: Vec::new(),
            private_to: None,
            private_structs: Vec::new(),
            server: false,
            supervisor: None,
            extern_server: false,
            partial: false,
            parens: false,
            parts: Vec::new(),
            migrations: Vec::new(),
            patterns: Vec::new(), sigils: Vec::new(), native: false, notes: Vec::new(), lints: Vec::new(), interface: None, implements: Vec::new(), provide: Default::default(), tests: Default::default(), docs: Default::default(), annotations: Vec::new(), allows: Vec::new(), quiet: Vec::new(), consts: Vec::new(), lib: false, replaced: Vec::new(),
        })
    }

    fn module_body(&mut self, name: String, span: Span, pure: bool, fields: Option<Vec<StructField>>, type_params: Vec<String>) -> Result<Module> {
        let is_struct = fields.is_some();
        let mut nested: Vec<Module> = Vec::new();
        let mut functions = Vec::new();
        let mut migrations: Vec<Migration> = Vec::new();
        let mut natives = Vec::new();
        let mut types = Vec::new();
        let mut patterns: Vec<PatternDecl> = Vec::new();
        let mut sigils: Vec<SigilDecl> = Vec::new();
        let mut tests: Vec<TestBlock> = Vec::new();
        let mut annotations: Vec<Annotation> = Vec::new();
        let mut consts: Vec<ConstDecl> = Vec::new();
        let mark = self.open_allows.len();
        while !matches!(self.peek(), Tok::RBrace | Tok::Eof) {
            self.end_allows(mark);
            self.allow_lines(true)?;
            if *self.peek() == Tok::RBrace {
                break;
            }
            if self.at_const() {
                consts.push(self.constant(Vec::new(), &consts)?);
                continue;
            }
            // `@get("/orders")` above a function.
            if *self.peek() == Tok::At {
                let mut anns = self.annotations()?;
                if self.at_const() {
                    consts.push(self.constant(anns, &consts)?);
                    continue;
                }
                let k = usize::from(*self.peek() == Tok::Export);
                let function = matches!(self.tok_at(k), Some(Tok::Function | Tok::Pure))
                    || ["native", "inline", "portable", "call", "cast"].iter().any(|w| self.word_at(k, w))
                    || (self.word_at(k, "receive") && self.tok_at(k + 1) == Some(&Tok::LParen));
                if !function {
                    return Err(self.unexpected("a function after its annotations (an annotation goes on a function, or on a struct's field)"));
                }
                let mut f = self.function()?;
                for a in anns.iter_mut() {
                    a.target = AnnotationTarget::Function(f.name.clone());
                    a.on = f.span;
                }
                annotations.extend(anns);
                if f.native {
                    natives.push(f);
                    continue;
                }
                f.pure |= pure;
                functions.push(f);
                functions.append(&mut self.extra);
                continue;
            }
            // `test "name" { ... }`: `test` is a word only before a string.
            if self.word("test") && matches!(self.tok_at(1), Some(Tok::Str(_) | Tok::Template(_))) {
                let tspan = self.advance().span;
                let nspan = self.span();
                let Tok::Str(tname) = self.advance().tok else {
                    return Err(CompileError::new("a test's name is plain text, without `${...}`", nspan));
                };
                if tname.trim().is_empty() {
                    return Err(CompileError::new("a test has a name: `test \"adds the fee\" { ... }`", nspan));
                }
                if let Some(prev) = tests.iter().find(|t| t.name == tname) {
                    return Err(CompileError::new(format!("test \"{tname}\" is also at line {}: two tests have two names", prev.span.line), nspan));
                }
                let receives = if self.word("receives") && *self.tok_at(1).unwrap_or(&Tok::Eof) != Tok::LBrace {
                    self.advance();
                    Some(self.ty()?)
                } else {
                    None
                };
                if *self.peek() != Tok::LBrace {
                    return Err(self.unexpected("`{` and the test's body: `test \"adds the fee\" { ... }`"));
                }
                let body = self.block()?;
                let function = format!("test@{}.{}.{}", tspan.file, tspan.line, tspan.col);
                functions.push(Function {
                    infer: false,
                    found: false,
                    bounds: Vec::new(),
                    visibility: Visibility::Private,
                    pure: false,
                    portable: false,
                    native: false,
                    inline: false,
                    name: function.clone(),
                    type_params: Vec::new(),
                    params: Vec::new(),
                    ret: Type::Void,
                    receives,
                    handler: None,
                    clauses: Clauses::None,
                    body,
                    span: tspan,
                });
                tests.push(TestBlock { name: tname, function, span: tspan });
                continue;
            }
            // `native sigil r: regex;`: only in lib/Core.potion, checked by
            // the caller. `sigil` is a word only here, so it stays usable as
            // a name.
            let at_sigil = |k: usize| self.word_at(k, "native") && self.word_at(k + 1, "sigil");
            let k = usize::from(*self.peek() == Tok::Export);
            if at_sigil(k) {
                let export = self.eat(&Tok::Export);
                let span = self.advance().span;
                self.advance();
                let (sname, _) = self.ident()?;
                if *self.peek() == Tok::LParen {
                    return Err(CompileError::new("a sigil takes no parameters: `native sigil r: regex;`", self.span()));
                }
                self.expect(Tok::Colon)?;
                let ty = self.ty()?;
                self.expect(Tok::Semi)?;
                sigils.push(SigilDecl { name: sname, ty, export, span });
                continue;
            }
            if self.word_at(k, "sigil") && matches!(self.tok_at(k + 1), Some(Tok::Ident(_))) {
                return Err(CompileError::new(ONLY_BUILT_IN_SIGILS, self.span()));
            }
            // `type` is only a word here, so it stays usable as a name.
            // `native type int;`: only in lib/Core.potion, checked by the caller.
            let at_type = |k: usize| {
                (self.word_at(k, "type") && matches!(self.tok_at(k + 1), Some(Tok::Ident(_))))
                    || (self.word_at(k, "native") && self.word_at(k + 1, "type"))
            };
            if at_type(0) || (*self.peek() == Tok::Export && at_type(1)) {
                let export = self.eat(&Tok::Export);
                if self.word("native") {
                    let span = self.advance().span;
                    self.advance();
                    let (tname, _) = self.ident()?;
                    let params = self.type_params()?;
                    let converts_to = if self.eat(&Tok::Colon) { Some(self.ty()?) } else { None };
                    self.expect(Tok::Semi)?;
                    let Some((_, arity)) = NATIVE_TYPES.iter().find(|(n, _)| *n == tname) else {
                        return Err(CompileError::new(format!("the compiler has no built-in type `{tname}`"), span));
                    };
                    if !NATIVE_TYPES.contains(&(tname.as_str(), params.len())) {
                        return Err(CompileError::new(format!("built-in type `{tname}` takes {arity} type parameter(s)"), span));
                    }
                    let var = |i: usize| Type::Var(params[i].clone());
                    let ty = match tname.as_str() {
                        "int" => Type::Int,
                        "int64" => Type::Int64,
                        "float" => Type::Float,
                        "bool" => Type::Bool,
                        "void" => Type::Void,
                        "atom" => Type::Atom,
                        "string" => Type::String,
                        "bytes" => Type::Bytes,
                        "list" => Type::list(var(0)),
                        "server" => Type::Server(Box::new(var(0))),
                        "map" => Type::map(var(0), var(1)),
                        other => Type::Native(other.into(), (0..params.len()).map(var).collect()),
                    };
                    types.push(TypeDecl { name: tname, params, defaults: Vec::new(), converts_to, ty, export, native: true, span });
                    continue;
                }
                let tspan = self.advance().span;
                let (tname, _) = self.ident()?;
                self.allow_many = true;
                let read = self.type_params_with_defaults();
                self.allow_many = false;
                let (params, defaults) = read?;
                if params.iter().any(|p| many(p)) && defaults.iter().any(Option::is_some) {
                    return Err(CompileError::new(format!("type `{tname}` takes any number of types (`...`), so none of its type parameters has a default"), tspan));
                }
                self.expect(Tok::Assign)?;
                let ty = self.ty()?;
                self.expect(Tok::Semi)?;
                types.push(TypeDecl { name: tname, params, defaults, converts_to: None, ty, export, native: false, span: tspan });
                continue;
            }
            // `pattern Circle(r: float) -> (#circle, r);`: `pattern` is a word
            // only here, before a name.
            let at_pattern = |k: usize| self.word_at(k, "pattern") && matches!(self.tok_at(k + 1), Some(Tok::Ident(_)));
            if at_pattern(0) || (*self.peek() == Tok::Export && at_pattern(1)) {
                let export = self.eat(&Tok::Export);
                let decl = self.pattern_decl(export)?;
                if is_struct || self.in_server {
                    return Err(CompileError::new("a `pattern` is declared in a module, not in a struct or a server", decl.span));
                }
                if let Some(prev) = patterns.iter().find(|p| p.name == decl.name && p.params.len() == decl.params.len()) {
                    return Err(CompileError::new(
                        format!("pattern `{}` is declared twice with as many parameters (also at line {})", decl.name, prev.span.line),
                        decl.span,
                    ));
                }
                patterns.push(decl);
                continue;
            }
            // `migrate 0.1 to 0.2 { ... }`: `migrate` is contextual.
            if self.word("migrate") && matches!(self.tok_at(1), Some(Tok::Int(_) | Tok::Float(_))) {
                if self.extern_server {
                    return Err(CompileError::new(
                        "an extern server has no state of its own to convert: its process is the library's (`migrate` blocks are in servers and structs)",
                        self.span(),
                    ));
                }
                if !is_struct {
                    return Err(CompileError::new("`migrate` blocks are in a server or a struct: they convert its state or its values", self.span()));
                }
                let (m, fs) = self.migrate()?;
                if let Some(prev) = migrations.iter().find(|p| p.from == m.from && p.to == m.to) {
                    return Err(CompileError::new(format!("`migrate {} to {}` is written twice (also at line {})", m.from, m.to, prev.span.line), m.span));
                }
                migrations.push(m);
                functions.extend(fs);
                continue;
            }
            if self.word("partial") && (self.word_at(1, "struct") || self.word_at(1, "server")) {
                return Err(CompileError::new(
                    "a struct inside a module cannot be partial: its module can be (`partial module Shop`)",
                    self.span(),
                ));
            }
            // `struct Item { ... }` inside a module: private to it.
            if self.word("struct") && matches!(self.tok_at(1), Some(Tok::Ident(_))) {
                let span = self.span();
                if is_struct {
                    return Err(CompileError::new("a struct cannot be declared inside a struct", span));
                }
                let s = self.structure(false)?;
                if nested.iter().any(|n| n.name == s.name) {
                    return Err(CompileError::new(format!("struct `{}` is declared twice in this module", s.name), span));
                }
                nested.push(s);
                continue;
            }
            if is_struct && matches!(self.peek(), Tok::Ident(_)) && self.tok_at(1) == Some(&Tok::Colon) {
                return Err(CompileError::new("a struct's fields go in its parentheses: `struct User(name: string, age: int) { functions }`", self.span()));
            }
            if self.extern_server {
                let k = usize::from(*self.peek() == Tok::Export);
                let handler = ((self.word_at(k, "call") || self.word_at(k, "cast")) && matches!(self.tok_at(k + 1), Some(Tok::Ident(_))))
                    || (self.word_at(k, "receive") && self.tok_at(k + 1) == Some(&Tok::LParen));
                if handler {
                    return Err(CompileError::new(
                        "an extern server has no `call`, `cast` or `receive`: its process is the library's, and its exported functions run in the caller, taking first the name the process is registered under",
                        self.span(),
                    ));
                }
            }
            let mut f = self.function()?;
            if f.native {
                natives.push(f);
                continue;
            }
            f.pure |= pure;
            functions.push(f);
            functions.append(&mut self.extra);
        }
        self.no_open_allows(mark)?;
        self.expect(Tok::RBrace)?;
        Ok(Module {
            name,
            namespace: None,
            uses: Vec::new(),
            pure,
            functions,
            natives,
            span,
            externs: Vec::new(),
            sql_externs: Vec::new(),
            types,
            fields,
            type_params,
            type_defaults: Vec::new(),
            structs: nested,
            extern_structs: Vec::new(),
            checked_structs: Vec::new(),
            private_to: None,
            private_structs: Vec::new(),
            server: false,
            supervisor: None,
            extern_server: false,
            partial: false,
            parens: false,
            parts: Vec::new(),
            migrations,
            patterns, sigils,
            native: false, notes: Vec::new(), lints: Vec::new(), interface: None, implements: Vec::new(), provide: Default::default(), tests: Tests { blocks: tests, ..Default::default() }, docs: Default::default(), annotations, allows: Vec::new(), quiet: Vec::new(), consts, lib: false, replaced: Vec::new(),
        })
    }

    /// A version after `migrate` or `to`: `0.2`, `1.4.0`, `1.0.0-rc.1`, read
    /// as text (the tokens it is made of, written without spaces).
    fn version(&mut self) -> Result<(String, Span)> {
        let span = self.span();
        if !matches!(self.peek(), Tok::Int(_) | Tok::Float(_)) {
            return Err(self.unexpected("a version, as `0.2`"));
        }
        let mut text = String::new();
        let mut end: Option<(usize, usize)> = None;
        loop {
            let t = &self.tokens[self.pos];
            let piece = match &t.tok {
                Tok::Int(s) | Tok::Float(s) => s.clone(),
                Tok::Ident(s) if end.is_some() => s.clone(),
                Tok::Dot => ".".into(),
                Tok::Minus => "-".into(),
                _ => break,
            };
            if let Some((line, col)) = end {
                if t.span.line != line || t.span.col != col {
                    break;
                }
            }
            end = Some((t.span.line, t.span.col + piece.chars().count()));
            text.push_str(&piece);
            self.pos += 1;
        }
        let v = crate::version::Version::parse(&text).map_err(|e| CompileError::new(e, span))?;
        Ok((v.normalized(), span))
    }

    /// `migrate 0.1 to 0.2 { upgrade total(total: int): int { ... } ... }`.
    fn migrate(&mut self) -> Result<(Migration, Vec<Function>)> {
        let span = self.advance().span;
        let (from, fspan) = self.version()?;
        if !self.word("to") {
            return Err(self.unexpected("`to` and the newer version: `migrate 0.1 to 0.2 { ... }`"));
        }
        self.advance();
        let (to, _) = self.version()?;
        if crate::version::Version::parse(&from).unwrap() >= crate::version::Version::parse(&to).unwrap() {
            return Err(CompileError::new(format!("`migrate {from} to {to}`: the first version is the older one"), fspan));
        }
        self.expect(Tok::LBrace)?;
        let mut m = Migration { from: from.clone(), to: to.clone(), upgrades: Vec::new(), downgrades: Vec::new(), span };
        let mut functions = Vec::new();
        while *self.peek() != Tok::RBrace {
            let up = self.word("upgrade");
            if !(up || self.word("downgrade")) || !matches!(self.tok_at(1), Some(Tok::Ident(_))) || self.tok_at(2) != Some(&Tok::LParen) {
                return Err(self.unexpected("`upgrade field(...)` or `downgrade field(...)`"));
            }
            let fspan = self.advance().span;
            let (field, _) = self.ident()?;
            let list = if up { &mut m.upgrades } else { &mut m.downgrades };
            if list.iter().any(|(f, _)| *f == field) {
                return Err(CompileError::new(format!("`{} {field}` is written twice in this block", if up { "upgrade" } else { "downgrade" }), fspan));
            }
            let with_patterns = self.params_with_patterns()?;
            let mut params = Vec::new();
            for (p, pattern) in with_patterns {
                if p.default.is_some() {
                    return Err(CompileError::new("a parameter of `upgrade` or `downgrade` has no default", p.span));
                }
                if pattern.is_some() {
                    return Err(CompileError::new("a parameter of `upgrade` or `downgrade` is a field: a name and its type", p.span));
                }
                params.push(p);
            }
            if !self.eat(&Tok::Colon) {
                return Err(self.unexpected(&format!("`:` and the type of field `{field}`")));
            }
            let ret = self.ty()?;
            let body = self.block()?;
            let name = Migration::function_name(&from, &to, up, &field);
            list.push((field, name.clone()));
            functions.push(Function {
                infer: false,
                found: false,
                bounds: Vec::new(),
                visibility: Visibility::Private,
                pure: false,
                portable: false,
                native: false,
                inline: false,
                name,
                type_params: Vec::new(),
                params,
                ret,
                receives: None,
                handler: None,
                clauses: Clauses::None,
                body,
                span: fspan,
            });
        }
        self.expect(Tok::RBrace)?;
        Ok((m, functions))
    }

    fn extern_module(&mut self) -> Result<ExternModule> {
        let span = self.expect(Tok::Extern)?;
        let elixir = matches!(self.peek(), Tok::Ident(w) if w == "elixir");
        let rust = matches!(self.peek(), Tok::Ident(w) if w == "rust");
        if elixir || rust {
            self.advance();
        }
        if !matches!(self.peek(), Tok::Module) {
            return Err(self.unexpected("`module` (write `extern module name { ... }` or `extern elixir module Name { ... }`)"));
        }
        self.advance();
        // `extern module "Potion.task@" as Run`: a run-time module of the
        // compiler, only in lib.
        if let Tok::Str(module) = self.peek().clone() {
            if !self.lib {
                return Err(CompileError::new("an extern module is named by its name, not a string: `extern module lists { ... }`", self.span()));
            }
            self.advance();
            if !self.word("as") {
                return Err(self.unexpected("`as` and a name"));
            }
            self.advance();
            let (name, _) = self.ident()?;
            return self.extern_body(span, module, name, elixir, rust);
        }
        let (mut target, _) = self.ident()?;
        let mut last = target.clone();
        // A Rust path: `std::cmp`, `my_crate::geometry`.
        while rust && *self.peek() == Tok::Colon && self.tok_at(1) == Some(&Tok::Colon) {
            self.advance();
            self.advance();
            last = self.ident().map_err(|_| self.unexpected("a name after `::`"))?.0;
            target = format!("{target}::{last}");
        }
        if rust && *self.peek() == Tok::Dot {
            return Err(CompileError::new("a Rust path is written with `::`: `extern rust module std::cmp`", self.span()));
        }
        while *self.peek() == Tok::Dot {
            if !elixir {
                return Err(CompileError::new(
                    "dotted module names are only for Elixir modules: write `extern elixir module Date.Range`",
                    self.span(),
                ));
            }
            self.advance();
            last = self.ident()?.0;
            target = format!("{target}.{last}");
        }
        // `as` is only a keyword here, so it stays usable as a name elsewhere.
        // Without it a dotted name is used by its last segment, like Elixir's
        // `alias Date.Range` (`Range.new(...)`).
        let name = if matches!(self.peek(), Tok::Ident(w) if w == "as") {
            self.advance();
            self.ident().map_err(|_| self.unexpected("a module name after `as`"))?.0
        } else {
            last
        };
        self.extern_body(span, target, name, elixir, rust)
    }

    /// `@no_side_effects` before a function of an extern module, and where.
    fn extern_annotations(&mut self, rust: bool) -> Result<Option<Span>> {
        let mut at = None;
        loop {
            self.allow_lines(true)?;
            if *self.peek() != Tok::At || !matches!(self.tok_at(1), Some(Tok::Ident(n)) if n == crate::effects::ANNOTATION) {
                self.allow_lines(false)?;
                return Ok(at);
            }
            let span = self.advance().span;
            self.advance();
            if rust {
                return Err(CompileError::new("leave out `@no_side_effects`: a Rust function is `pure`, which says that it has none", span));
            }
            if *self.peek() == Tok::LParen || *self.peek() == Tok::Lt {
                return Err(CompileError::new("`@no_side_effects` takes no arguments", span));
            }
            if at.replace(span).is_some() {
                return Err(CompileError::new("`@no_side_effects` is written once", span));
            }
        }
    }

    /// The `{ ... }` of an extern module: its functions.
    fn extern_body(&mut self, span: Span, target: String, name: String, elixir: bool, rust: bool) -> Result<ExternModule> {
        self.expect(Tok::LBrace)?;
        let mut functions = Vec::new();
        let mut structure: Option<ExternStruct> = None;
        let mark = self.open_allows.len();
        while !matches!(self.peek(), Tok::RBrace | Tok::Eof) {
            self.end_allows(mark);
            let quiet = self.extern_annotations(rust)?;
            if *self.peek() == Tok::RBrace && quiet.is_none() {
                break;
            }
            let fspan = self.span();
            let export = self.eat(&Tok::Export);
            if let Some(at) = quiet.filter(|_| self.word("struct") && matches!(self.tok_at(1), Some(Tok::Ident(_)))) {
                return Err(CompileError::new("`@no_side_effects` goes on a function, not on a struct", at));
            }
            if self.word("struct") && matches!(self.tok_at(1), Some(Tok::Ident(_))) {
                let s = self.extern_struct(export, &target, elixir, rust)?;
                if let Some(first) = &structure {
                    return Err(CompileError::new(
                        format!(
                            "an extern block declares one struct, its module's own (`%{target}{{}}`), and `{}` is declared on line {}",
                            first.name, first.span.line
                        ),
                        s.span,
                    ));
                }
                structure = Some(s);
                continue;
            }
            let unchecked = self.eat(&Tok::Unchecked);
            if self.word("struct") && matches!(self.tok_at(1), Some(Tok::Ident(_))) {
                return Err(CompileError::new("`unchecked` is for functions: a struct's values are checked where a function gives them", fspan));
            }
            if *self.peek() == Tok::Export {
                return Err(CompileError::new("write `export unchecked function`, not `unchecked export function`", self.span()));
            }
            if rust && unchecked {
                return Err(CompileError::new(
                    "Rust functions are always checked by the Rust compiler: leave out `unchecked`",
                    fspan,
                ));
            }
            if *self.peek() == Tok::Pure {
                if !rust {
                    return Err(CompileError::new(
                        "`pure` is only for functions of an `extern rust module`: Erlang and Elixir functions are declared as `export? unchecked? function name(...): type;`",
                        self.span(),
                    ));
                }
                self.advance();
                if *self.peek() == Tok::Export {
                    return Err(CompileError::new("write `export pure function`, not `pure export function`", self.span()));
                }
            } else if rust && *self.peek() == Tok::Function {
                let name = match self.tok_at(1) {
                    Some(Tok::Ident(n)) => n.clone(),
                    _ => "name".to_string(),
                };
                let shown = if export { "export " } else { "" };
                return Err(CompileError::new(
                    format!("functions of an `extern rust module` run natively, so they are declared `pure`: write `{shown}pure function {name}(...)`"),
                    self.span(),
                ));
            }
            self.expect(Tok::Function)?;
            // The real name may end in `?`/`!`, and then must be renamed.
            let target = match self.peek().clone() {
                Tok::Ident(n) => {
                    self.advance();
                    n
                }
                // `binary:match/2` and friends: `match` is a keyword in Potion code.
                Tok::Match => {
                    self.advance();
                    "match".to_string()
                }
                _ => return Err(self.unexpected("a function name")),
            };
            let fname = if matches!(self.peek(), Tok::Ident(w) if w == "as") {
                self.advance();
                self.ident().map_err(|_| self.unexpected("a function name after `as`"))?.0
            } else if target.ends_with(['?', '!']) {
                return Err(CompileError::new(
                    format!(
                        "`{target}` cannot be called from Potion under that name: rename it, e.g. `function {target} as {}(...)`",
                        if target.ends_with('?') { format!("is_{}", target.trim_end_matches('?')) } else { target.trim_end_matches('!').to_string() }
                    ),
                    fspan,
                ));
            } else {
                target.clone()
            };
            let type_params = self.type_params()?;
            let params = self.params()?;
            if let Some(p) = params.iter().find(|p| p.default.is_some()) {
                return Err(CompileError::new("an extern function's parameters have no defaults: the function is not Potion's", p.span));
            }
            let ret = if self.eat(&Tok::Colon) { self.ty_before_arrow(false)? } else { Type::Void };
            // `pure function hypot(...): float { ... }`: a Potion body for
            // when the Rust function cannot be used.
            let body = if *self.peek() == Tok::LBrace {
                if !rust {
                    return Err(CompileError::new(
                        "an extern function has no body: end its declaration with `;` (only functions of an `extern rust module` may have a Potion body)",
                        self.span(),
                    ));
                }
                Some(self.block()?)
            } else {
                self.expect(Tok::Semi)?;
                None
            };
            if rust {
                if !type_params.is_empty() {
                    return Err(CompileError::new("a Rust function cannot have type parameters here: declare it with the types it is used with", fspan));
                }
                // Types that cross to Rust as i64, f64, bool, `String`,
                // `Vec<u8>` and `Vec`s of them.
                fn ok(t: &Type) -> bool {
                    match t {
                        Type::Int64 | Type::Float | Type::Bool | Type::String | Type::Bytes => true,
                        Type::List(e) => ok(e),
                        _ => false,
                    }
                }
                for p in &params {
                    if !ok(&p.ty) {
                        return Err(CompileError::new(
                            format!("parameter `{}` of a Rust function must be `int64`, `float`, `bool`, `string`, `bytes` or a list of these (`Vec` in Rust), not `{}`", p.name, p.ty),
                            p.span,
                        ));
                    }
                }
                if !ok(&ret) {
                    return Err(CompileError::new(
                        format!("a Rust function must return `int64`, `float`, `bool`, `string`, `bytes` or a list of these (`Vec` in Rust), not `{ret}`"),
                        fspan,
                    ));
                }
            }
            functions.push(ExternFunction { name: fname, target, type_params, params, ret, unchecked, quiet: quiet.is_some(), export, body, span: fspan });
        }
        self.no_open_allows(mark)?;
        self.expect(Tok::RBrace)?;
        // In a body, a bare name calls a function of the block.
        let own: Vec<String> = functions.iter().map(|f| f.name.clone()).collect();
        for f in &mut functions {
            if let Some(body) = &mut f.body {
                body_calls(body, &name, &own)?;
            }
        }
        Ok(ExternModule { name, target, elixir, rust, functions, structure, span })
    }

    /// `export? struct Conn(method: string, status: int | #nil);` in an
    /// `extern elixir module`, at `struct`: the struct of that module.
    fn extern_struct(&mut self, export: bool, target: &str, elixir: bool, rust: bool) -> Result<ExternStruct> {
        let span = self.advance().span;
        let (name, nspan) = self.ident()?;
        if !elixir {
            let what = if rust { "a Rust module" } else { "an Erlang module" };
            return Err(CompileError::new(
                format!("a struct is declared only in an `extern elixir module` block: it names the struct of an Elixir module, and {what} has none"),
                span,
            ));
        }
        if target == "Potion" || target.starts_with("Potion.") {
            return Err(CompileError::new(format!("`{target}` is a module of Potion's: use a Potion struct by its own name"), span));
        }
        if !name.starts_with(|c: char| c.is_ascii_uppercase()) {
            return Err(CompileError::new(format!("a struct name starts with an uppercase letter: `{}`", upper_first(&name)), nspan));
        }
        if *self.peek() == Tok::Lt {
            return Err(CompileError::new("an extern struct takes no type parameters: write its fields' types as Elixir gives them", self.span()));
        }
        if *self.peek() != Tok::LParen {
            return Err(self.unexpected(&format!("`(` and the fields Potion uses, as in `struct {name}(name: string, count: int);`")));
        }
        self.advance();
        let mut fields: Vec<StructField> = Vec::new();
        while *self.peek() != Tok::RParen {
            if !(matches!(self.peek(), Tok::Ident(_)) && self.tok_at(1) == Some(&Tok::Colon)) {
                return Err(self.unexpected("a field (`name: type`)"));
            }
            let (fname, fspan) = self.ident()?;
            self.advance();
            if fname == "__struct__" {
                return Err(CompileError::new("`__struct__` is the struct's tag, which Potion checks and keeps by itself: list only the other fields", fspan));
            }
            if fields.iter().any(|f| f.name == fname) {
                return Err(CompileError::new(format!("field `{fname}` is declared twice"), fspan));
            }
            let ty = self.ty()?;
            if *self.peek() == Tok::Assign {
                return Err(CompileError::new(
                    "an extern struct's fields have no defaults: Potion does not build its values (the fields it does not list would be missing)",
                    self.span(),
                ));
            }
            fields.push(StructField { name: fname, ty, default: None, span: fspan });
            if !self.eat(&Tok::Comma) {
                break;
            }
        }
        self.expect(Tok::RParen)?;
        match self.peek() {
            Tok::Colon => {
                return Err(CompileError::new("an extern struct cannot implement an interface: it has no functions of its own", self.span()));
            }
            Tok::LBrace => {
                return Err(CompileError::new(
                    format!("an extern struct has no functions of its own: declare functions of `{target}` in the block, as in `function f(value: {name}): int;`"),
                    self.span(),
                ));
            }
            _ => {}
        }
        self.expect(Tok::Semi)?;
        Ok(ExternStruct { name, tag: format!("Elixir.{target}"), fields, export, span })
    }

    /// `pattern Name<T>(p: T, ...) -> shape;`, after `export`: checked by
    /// [`crate::patterns::check`] once the module is read.
    fn pattern_decl(&mut self, export: bool) -> Result<PatternDecl> {
        let span = self.advance().span;
        let (name, nspan) = self.ident()?;
        if !name.starts_with(|c: char| c.is_ascii_uppercase()) {
            return Err(CompileError::new(format!("a pattern's name starts with a capital letter, as a struct's does: `{}`", capitalized(&name)), nspan));
        }
        let type_params = self.type_params()?;
        if *self.peek() != Tok::LParen {
            return Err(CompileError::new(format!("a pattern has parameters, even none: `pattern {name}() -> ...;`"), self.span()));
        }
        self.expect(Tok::LParen)?;
        let mut params: Vec<Param> = Vec::new();
        while *self.peek() != Tok::RParen {
            let (pname, pspan) = self.ident()?;
            if self.eat(&Tok::Assign) || *self.peek() != Tok::Colon {
                return Err(CompileError::new(format!("a pattern's parameter has a name and a type, and no default: `{pname}: int`"), pspan));
            }
            self.expect(Tok::Colon)?;
            let ty = self.ty()?;
            if *self.peek() == Tok::Assign {
                return Err(CompileError::new("a pattern's parameters have no defaults: every use gives each of them", self.span()));
            }
            if params.iter().any(|p| p.name == pname) {
                return Err(CompileError::new(format!("parameter `{pname}` is written twice"), pspan));
            }
            params.push(Param { name: pname, ty, span: pspan, default: None, label: None });
            if !self.eat(&Tok::Comma) {
                break;
            }
        }
        self.expect(Tok::RParen)?;
        if *self.peek() == Tok::Colon {
            return Err(CompileError::new("a pattern has no return type: its shape is its type", self.span()));
        }
        if *self.peek() == Tok::LBrace {
            return Err(CompileError::new(format!("a pattern's body is its shape after `->`, not a block: `pattern {name}(...) -> (#{}, ...);`", name.to_lowercase()), self.span()));
        }
        self.expect(Tok::Arrow)?;
        let body = self.expr()?;
        self.expect(Tok::Semi)?;
        Ok(PatternDecl { name, type_params, params, body, export, span })
    }

    /// `(` params? `)`
    fn params(&mut self) -> Result<Vec<Param>> {
        let params: Vec<Param> = self.params_with_patterns()?.into_iter().map(|(p, _)| p).collect();
        match params.last().filter(|p| p.takes_rest()) {
            Some(p) => Err(CompileError::new(format!("only an `inline function` has a parameter like `...{}`", p.name), p.span)),
            None => Ok(params),
        }
    }

    /// Parameters; a parameter may be a pattern, `(w, h): (int, int)`, which
    /// gets a hidden name (`arg@1`) and is taken apart at the start of the body.
    fn params_with_patterns(&mut self) -> Result<Vec<(Param, Option<Pattern>)>> {
        self.expect(Tok::LParen)?;
        let mut params = Vec::new();
        if *self.peek() != Tok::RParen {
            loop {
                // `(w, h): (int, int)`, `Ok(user): Ok(User)`, `User(name): User`.
                if matches!(self.peek(), Tok::LParen | Tok::LBrace | Tok::LBracket) || self.struct_pattern_at(0) {
                    let pspan = self.span();
                    let pattern = self.pattern()?;
                    if *self.peek() != Tok::Colon && !self.current_fn.is_empty() {
                        let f = &self.current_fn;
                        return Err(CompileError::new(
                            format!(
                                "a parameter that is a pattern has a type (`(w, h): (int, int)`); for clauses with patterns, write a signature ending in `;` right above them, \
                                 as in `function {f}(x: int): string;` then `function {f}(0) -> \"zero\";` and `function {f}(_) -> \"other\";`"
                            ),
                            self.span(),
                        ));
                    }
                    self.expect(Tok::Colon)?;
                    let ty = self.ty()?;
                    let name = format!("arg@{}", params.len() + 1);
                    if *self.peek() == Tok::Assign {
                        return Err(CompileError::new("a parameter that is a pattern has no default: give it a name to give it a default", self.span()));
                    }
                    if let Some((p, _)) = params.iter().find(|(p, _): &&(Param, Option<Pattern>)| p.default.is_some()) {
                        return Err(CompileError::new(
                            format!("this parameter needs a default, as `{}` before it has one: parameters with a default come last", p.name),
                            pspan,
                        ));
                    }
                    params.push((Param { name, ty, span: pspan, default: None, label: None }, Some(pattern)));
                    if !self.eat(&Tok::Comma) {
                        break;
                    }
                    continue;
                }
                // `function f(0) -> ...;` or `function f(x) -> ...;`: a clause
                // with no signature above it.
                let named = matches!(self.peek(), Tok::Ident(_)) && self.tok_at(1) == Some(&Tok::Colon) || *self.peek() == Tok::Ellipsis;
                if !named && !self.current_fn.is_empty() {
                    let f = &self.current_fn;
                    return Err(CompileError::new(
                        format!(
                            "a parameter has a name and a type (`x: int`); for clauses with patterns, write a signature ending in `;` right above them, \
                             as in `function {f}(x: int): string;` then `function {f}(0) -> \"zero\";` and `function {f}(_) -> \"other\";`"
                        ),
                        self.span(),
                    ));
                }
                // `...args: A`: the arguments from here on.
                if *self.peek() == Tok::Ellipsis {
                    let at = self.advance().span;
                    let (pname, pspan) = self.ident()?;
                    self.expect(Tok::Colon)?;
                    let (tname, _) = self.ident().map_err(|_| self.unexpected("the type parameter of `...` parameters, as in `f<...A>(...args: A)`"))?;
                    if *self.peek() != Tok::RParen {
                        return Err(CompileError::new(format!("`...{pname}` takes the arguments from there on: it is the last parameter and has no default"), at));
                    }
                    if let Some((p, _)) = params.iter().find(|(p, _): &&(Param, Option<Pattern>)| p.default.is_some()) {
                        return Err(CompileError::new(format!("a function with `...{pname}` has no parameters with a default, and `{}` has one", p.name), at));
                    }
                    params.push((Param { name: pname, ty: Type::Named(format!("...{tname}"), vec![]), span: pspan, default: None, label: None }, None));
                    break;
                }
                let (pname, pspan) = self.ident()?;
                self.expect(Tok::Colon)?;
                let ty = self.ty()?;
                // `greeting: string = "Hello"`: defaults come last.
                let default = if self.eat(&Tok::Assign) { Some(self.default_value(&ty)?) } else { None };
                if default.is_none() {
                    if let Some((p, _)) = params.iter().find(|(p, _): &&(Param, Option<Pattern>)| p.default.is_some()) {
                        return Err(CompileError::new(
                            format!("parameter `{pname}` needs a default, as `{}` before it has one: parameters with a default come last", p.name),
                            pspan,
                        ));
                    }
                }
                params.push((Param { name: pname, ty, span: pspan, default, label: None }, None));
                if !self.eat(&Tok::Comma) {
                    break;
                }
            }
        }
        self.expect(Tok::RParen)?;
        Ok(params)
    }

    fn function(&mut self) -> Result<Function> {
        let span = self.span();
        if let Tok::Ident(word) = self.peek() {
            if word == "public" || word == "private" {
                return Err(CompileError::new(
                    format!("`{word}` is not a Potion keyword: functions are private by default, mark them `export` to make them public"),
                    span,
                ));
            }
        }
        let visibility = if self.eat(&Tok::Export) { Visibility::Export } else { Visibility::Private };
        // `native function send<T>(...): void;`: only in lib/Core.potion.
        let marked = self.word("native") && self.tok_at(1) == Some(&Tok::Function);
        if marked {
            self.advance();
        }
        let native = marked || self.in_native;
        // `portable function` (lib only), `portable inline function`.
        let portable = !native && self.word("portable") && (self.tok_at(1) == Some(&Tok::Function) || self.word_at(1, "inline"));
        if portable {
            self.advance();
        }
        // `inline function`: `inline` is contextual.
        let inline = !native && self.word("inline") && matches!(self.tok_at(1), Some(Tok::Function | Tok::Pure));
        if inline {
            self.advance();
        }
        let pure = !native && self.eat(&Tok::Pure);
        if *self.peek() == Tok::Export {
            return Err(CompileError::new("write `export pure function`, not `pure export function`", self.span()));
        }
        if (inline && pure) || (pure && self.word("inline")) {
            return Err(CompileError::new(
                "a pure function cannot be `inline` yet: pure functions run as Rust, where calls are already cheap",
                span,
            ));
        }
        // In a server: `call get(...)`, `cast put(...)`, `receive(...)`.
        let mut handler = None;
        let name = if self.in_server && (self.word("call") || self.word("cast")) && matches!(self.tok_at(1), Some(Tok::Ident(_))) {
            handler = Some(if self.word("call") { Handler::Call { timeout: 5000 } } else { Handler::Cast });
            self.advance();
            self.ident()?.0
        } else if self.in_server && self.word("receive") && self.tok_at(1) == Some(&Tok::LParen) {
            handler = Some(Handler::Receive);
            self.advance();
            "receive".to_string()
        } else {
            self.expect(Tok::Function)?;
            // `export function "get@"(...)`: in a module of the run time, a
            // function generated code calls by a name no program can write.
            if let (Tok::Str(name), true) = (self.peek().clone(), self.runtime_module) {
                self.advance();
                name
            } else {
                self.ident()?.0
            }
        };
        if handler.is_some() && (pure || inline) {
            return Err(CompileError::new("a server's `call`, `cast` and `receive` cannot be `pure` or `inline`", span));
        }
        if handler == Some(Handler::Receive) && visibility == Visibility::Export {
            return Err(CompileError::new("`receive` takes the messages sent to the server: it is not exported", span));
        }
        let at = self.pos;
        self.allow_bounds = true;
        self.allow_many = true;
        let read = self.type_params_with_defaults();
        self.allow_bounds = false;
        self.allow_many = false;
        let (type_params, defaults) = read?;
        let bounds = std::mem::take(&mut self.bounds);
        if defaults.iter().any(Option::is_some) {
            return Err(CompileError::new(
                "only the type parameters of a `type`, a `struct` or an `interface` have defaults; a function's are inferred from its arguments",
                self.tokens[at].span,
            ));
        }
        if handler.is_some() && !type_params.is_empty() {
            return Err(CompileError::new("a server's `call`, `cast` and `receive` have no type parameters of their own: the server's, written after its name as in `server Cache<K, V>(...)`, are known in its body", span));
        }
        self.numbers = bounds.iter().filter(|b| b.number).map(|b| b.param.clone()).collect();
        self.current_fn = name.clone();
        let with_patterns = self.params_with_patterns();
        self.current_fn.clear();
        let with_patterns = with_patterns?;
        if let Some((p, _)) = with_patterns.last().filter(|(p, _)| !inline && p.takes_rest()) {
            return Err(CompileError::new(format!("a function with a parameter like `...{}` must be `inline`: each call is compiled for the number of arguments it has", p.name), p.span));
        }
        if let Some((p, _)) = with_patterns.iter().find(|(p, _)| p.default.is_some()) {
            let fixed = if handler == Some(Handler::Receive) {
                Some("`receive`")
            } else if self.in_server && matches!(name.as_str(), "init" | "terminate") {
                Some(if name == "init" { "`init`" } else { "`terminate`" })
            } else {
                None
            };
            if let Some(what) = fixed {
                return Err(CompileError::new(format!("{what} has no parameter defaults: the runtime calls it with every argument"), p.span));
            }
        }
        // Without a return type, what the body returns tells it. A server's
        // handlers and an interface's functions are a contract: they write
        // it, and `void` is left out.
        let written = self.eat(&Tok::Colon);
        let ret = if written { self.ty_before_arrow(true)? } else { Type::Void };
        let mut infer = !written && !native && handler.is_none() && !self.in_interface && !(self.in_server && matches!(name.as_str(), "init" | "terminate"));
        let gives = infer || ret != Type::Void;
        // `call reload(...): (int, Cache) timeout 30000`: `timeout` is contextual.
        if self.word("timeout") && matches!(self.tok_at(1), Some(Tok::Int(_))) {
            let tspan = self.advance().span;
            let Tok::Int(ms) = self.advance().tok.clone() else { unreachable!() };
            match &mut handler {
                Some(Handler::Call { timeout, .. }) => *timeout = ms.replace('_', "").parse().map_err(|_| CompileError::new("too big", tspan))?,
                _ => return Err(CompileError::new("only a server's `call` has a `timeout`: it is how long the caller waits", tspan)),
            }
        }
        // `receives T`: `receives` is contextual.
        let receives = if self.word("receives") && *self.tok_at(1).unwrap_or(&Tok::Eof) != Tok::LBrace {
            self.advance();
            let t = self.ty_before_arrow(true)?;
            if t == Type::Void {
                return Err(CompileError::new("a process cannot take `void` messages", span));
            }
            Some(t)
        } else {
            None
        };
        let mut clauses = Clauses::None;
        let mut body = if native {
            self.expect(Tok::Semi).map_err(|_| self.unexpected("`;`: a `native function` has no body"))?;
            if !self.in_native && !NATIVE_FUNCTIONS.contains(&name.as_str()) && !ANNOTATION_FUNCTIONS.contains(&name.as_str()) {
                return Err(CompileError::new(format!("the compiler has no built-in function `{name}`"), span));
            }
            Vec::new()
        } else if *self.peek() == Tok::Match {
            let shown: Vec<String> = with_patterns.iter().map(|(p, _)| p.name.clone()).collect();
            return Err(CompileError::new(
                format!(
                    "a function's body is no longer `match {{ ... }}`: end the signature with `;` and write one clause per case under it, \
                     as in `function {name}({}) -> ...;`, each with one pattern per parameter (and `if (...)` for a guard)",
                    shown.iter().map(|_| "_").collect::<Vec<_>>().join(", ")
                ),
                self.span(),
            ));
        } else if *self.peek() == Tok::Semi && self.in_interface && {
            let mut i = 1;
            while matches!(self.tok_at(i), Some(Tok::Export | Tok::Pure)) || self.word_at(i, "inline") || self.word_at(i, "portable") {
                i += 1;
            }
            !(self.tok_at(i) == Some(&Tok::Function) && matches!(self.tok_at(i + 1), Some(Tok::Ident(n)) if *n == name))
                || self.head_ahead(1).is_some_and(|h| h.definition && h.params != with_patterns.len())
        } {
            // In an interface, a signature alone: each implementation writes it.
            self.advance();
            self.required = true;
            Vec::new()
        } else if *self.peek() == Tok::Semi {
            // A signature: the clauses follow.
            if let Some((p, _)) = with_patterns.last().filter(|(p, _)| p.takes_rest()) {
                return Err(CompileError::new(format!("a function with a parameter like `...{}` has one body, no clauses: its number of arguments is another one in each call", p.name), p.span));
            }
            let semi = self.advance().span;
            clauses = Clauses::Signature;
            self.clauses(&name, handler.as_ref(), &with_patterns, gives, span, semi)?
        } else if *self.peek() == Tok::Arrow {
            self.advance();
            let value = self.arrow_value()?;
            vec![arrow_stmt(value, gives)]
        } else {
            self.block()?
        };
        infer = infer && returns_value(&body);
        self.numbers.clear();
        let mut params = Vec::new();
        let mut taking_apart = Vec::new();
        for (i, (mut p, pattern)) in with_patterns.into_iter().enumerate() {
            if let Some(pattern) = pattern {
                if clauses == Clauses::Signature {
                    return Err(CompileError::new("a signature names its parameters: the clauses under it take them apart", p.span));
                }
                let value = Expr::new(ExprKind::Var(p.name.clone()), p.span);
                taking_apart.push(Stmt::LetPattern { pattern, value, else_body: None, constant: false, span: p.span });
            }
            if clauses == Clauses::Signature {
                // The clauses see only their own names.
                p.label = Some(std::mem::replace(&mut p.name, format!("arg@{}", i + 1)));
            }
            params.push(p);
        }
        body.splice(0..0, taking_apart);
        if inline && receives.is_some() {
            return Err(CompileError::new("an `inline` function cannot take messages (`receives`): it has no process of its own", span));
        }
        // `T.empty()` where `T` is a constrained type parameter: a call on what
        // `T` is (see `typecheck`), not on a module.
        if !bounds.is_empty() || self.in_interface {
            fn on_type(e: &mut Expr, bounded: &[String]) {
                if let ExprKind::RemoteCall(m, f, args) = &mut e.kind {
                    if bounded.contains(m) {
                        let recv = Expr::new(ExprKind::Var(hidden_param(m)), e.span);
                        e.kind = ExprKind::MethodCall(Box::new(recv), std::mem::take(f), std::mem::take(args));
                    }
                }
                e.children_mut().into_iter().for_each(|c| on_type(c, bounded));
            }
            fn in_stmts(body: &mut [Stmt], bounded: &[String]) {
                for s in body.iter_mut() {
                    s.exprs_mut().into_iter().for_each(|e| on_type(e, bounded));
                    s.blocks_mut().into_iter().for_each(|b| in_stmts(b, bounded));
                }
            }
            let mut bounded: Vec<String> = bounds.iter().map(|b| b.param.clone()).collect();
            // In an interface's default body, `T.empty()` is the struct's own.
            if self.in_interface {
                bounded.push(self.iface_target.clone());
            }
            in_stmts(&mut body, &bounded);
        }
        let mut f = Function { visibility, pure, portable, native, inline, name, type_params, bounds, params, ret, infer, found: false, receives, handler, clauses, body, span };
        // `function label(n: int): string -> ...;` and another `label` right
        // after it: typed clauses.
        if clauses == Clauses::None && !native && !self.required && !self.in_typed && self.typed_clause_ahead(&f.name, f.handler.as_ref(), f.params.len()) {
            f = self.typed_clauses(f)?;
        }
        Ok(f)
    }

    /// Whether the next item is a `function` (or the same handler of a
    /// server), with any modifiers, named `name`.
    fn same_function_ahead(&self, name: &str, handler: Option<&Handler>) -> bool {
        let mut i = 0;
        while matches!(self.tok_at(i), Some(Tok::Export | Tok::Pure)) || self.word_at(i, "inline") || self.word_at(i, "portable") {
            i += 1;
        }
        self.starts_function(i, name, handler)
    }

    /// Whether `function name`, `call name`, `cast name` or `receive(` stands
    /// `i` tokens ahead.
    fn starts_function(&self, i: usize, name: &str, handler: Option<&Handler>) -> bool {
        let named = matches!(self.tok_at(i + 1), Some(Tok::Ident(n)) if n == name);
        match handler {
            None => self.tok_at(i) == Some(&Tok::Function) && named,
            Some(Handler::Call { .. }) => self.word_at(i, "call") && named,
            Some(Handler::Cast) => self.word_at(i, "cast") && named,
            Some(Handler::Receive) => self.word_at(i, "receive") && self.tok_at(i + 1) == Some(&Tok::LParen),
        }
    }

    /// Whether the next item is a `function` (or the same handler) named
    /// `name` with `params` parameters: another typed clause. (With another
    /// number it is another function.)
    fn typed_clause_ahead(&self, name: &str, handler: Option<&Handler>, params: usize) -> bool {
        self.same_function_ahead(name, handler) && self.head_ahead(0).is_none_or(|h| h.params == params)
    }

    /// The head of the function (or `call`, `cast`) `from` tokens ahead, as far
    /// as the tokens tell: how many parameters or patterns it has, and
    /// whether it can only be a definition of its own, not a clause.
    fn head_ahead(&self, from: usize) -> Option<Head> {
        let mut i = from;
        let modified = |i: usize| matches!(self.tok_at(i), Some(Tok::Export | Tok::Pure)) || self.word_at(i, "inline") || self.word_at(i, "portable");
        while modified(i) {
            i += 1;
        }
        let mut definition = i > from;
        // `function name` (a server's `receive` has no name), and the type
        // parameters.
        i += if self.word_at(i, "receive") && self.tok_at(i + 1) == Some(&Tok::LParen) { 1 } else { 2 };
        if self.tok_at(i) == Some(&Tok::Lt) {
            definition = true;
            while !matches!(self.tok_at(i), Some(Tok::LParen | Tok::Eof) | None) {
                i += 1;
            }
        }
        if self.tok_at(i) != Some(&Tok::LParen) {
            return None;
        }
        // (A closing bracket has the depth outside, as its opening one.)
        let outside = *self.depths.get(self.pos + i)?;
        i += 1;
        let (mut params, mut typed, mut start) = (0, true, true);
        // Inside `<...>` of a type, but not in a default (`a < b`).
        let (mut angles, mut default) = (0, false);
        loop {
            let here = self.depths.get(self.pos + i) == Some(&(outside + 1));
            match self.tok_at(i)? {
                Tok::Eof => return None,
                Tok::Lt if here && !default => angles += 1,
                Tok::Gt if here && !default => angles -= 1,
                Tok::Assign if here => default = true,
                Tok::RParen if self.depths.get(self.pos + i) == Some(&outside) => break,
                Tok::Comma if here && angles <= 0 => (start, default) = (true, false),
                t => {
                    if start {
                        params += 1;
                        typed &= matches!(t, Tok::Ident(_)) && self.tok_at(i + 1) == Some(&Tok::Colon);
                        start = false;
                    }
                }
            }
            i += 1;
        }
        definition |= typed || self.tok_at(i + 1) == Some(&Tok::Colon);
        Some(Head { params, definition })
    }

    /// Whether the next item is a clause of `name` (with any modifiers, which
    /// are then an error): `function name(`, `call name(`, `receive(`.
    fn clause_ahead(&self, name: &str, handler: Option<&Handler>, params: usize) -> bool {
        let mut i = 0;
        while matches!(self.tok_at(i), Some(Tok::Export | Tok::Pure)) || self.word_at(i, "inline") || self.word_at(i, "portable") {
            i += 1;
        }
        // `function factorial(n: int): int ...` under the clauses of the
        // `factorial` with 2 parameters: a function of its own.
        if !matches!(handler, Some(Handler::Receive)) && self.head_ahead(0).is_some_and(|h| h.definition && h.params != params) {
            return false;
        }
        self.starts_function(i, name, handler)
    }

    /// The clauses under a signature: the body `return match (arg@1, ...)
    /// { ... };` (a `match` statement in a `void` function), one arm per
    /// clause, with one pattern per parameter (the pattern itself when there
    /// is one parameter).
    fn clauses(&mut self, name: &str, handler: Option<&Handler>, params: &[(Param, Option<Pattern>)], gives: bool, span: Span, semi: Span) -> Result<Vec<Stmt>> {
        let kind = match handler {
            None => "function",
            Some(Handler::Call { .. }) => "call",
            Some(Handler::Cast) => "cast",
            Some(Handler::Receive) => "receive",
        };
        let head = if kind == "receive" { "receive".to_string() } else { format!("{kind} {name}") };
        if params.is_empty() {
            return Err(CompileError::new(
                format!("`{name}` has no parameters, so it has nothing to match: give it a body, as in `{head}() -> ...;` or `{head}() {{ ... }}`"),
                semi,
            ));
        }
        if !self.clause_ahead(name, handler, params.len()) {
            let shown = params.iter().map(|_| "_").collect::<Vec<_>>().join(", ");
            return Err(CompileError::new(
                format!("this signature of `{name}` has no clauses: write them right under it, as in `{head}({shown}) -> ...;`, or give it a body"),
                span,
            ));
        }
        let mut arms = Vec::new();
        while self.clause_ahead(name, handler, params.len()) {
            let cspan = self.span();
            if let Some(word) = match self.peek() {
                Tok::Export => Some("export"),
                Tok::Pure => Some("pure"),
                _ if self.word("inline") => Some("inline"),
                _ => None,
            } {
                return Err(CompileError::new(format!("`{word}` stands only in the signature: a clause starts with `{head}(`"), cspan));
            }
            self.advance();
            if kind != "receive" {
                self.advance();
            }
            if *self.peek() == Tok::Lt {
                return Err(CompileError::new("type parameters stand only in the signature", self.span()));
            }
            self.expect(Tok::LParen)?;
            let mut patterns = Vec::new();
            if *self.peek() != Tok::RParen {
                loop {
                    let p = self.pattern()?;
                    if self.eat(&Tok::Assign) {
                        return Err(CompileError::new("defaults stand only in the signature", p.span().unwrap_or(cspan)));
                    }
                    patterns.push(p);
                    if !self.eat(&Tok::Comma) {
                        break;
                    }
                }
            }
            let close = self.expect(Tok::RParen)?;
            if patterns.len() != params.len() {
                let names: Vec<&str> = params.iter().map(|(p, _)| p.name.as_str()).collect();
                return Err(CompileError::new(
                    format!(
                        "this clause has {} pattern(s) for the {} parameter(s) of `{name}` ({}): one pattern each, in order (a tuple keeps its own parentheses)",
                        patterns.len(),
                        params.len(),
                        names.join(", ")
                    ),
                    cspan,
                ));
            }
            for p in &patterns {
                if let Some(at) = equal_in(p) {
                    return Err(CompileError::new(
                        format!("`==` does not go in a clause's patterns: compare in a guard, as in `{head}(a, b) if (a == b) -> ...;`"),
                        at,
                    ));
                }
            }
            if *self.peek() == Tok::Colon {
                return Err(CompileError::new("the return type stands only in the signature", self.span()));
            }
            if self.word("timeout") || self.word("receives") {
                return Err(CompileError::new(format!("`{}` stands only in the signature", if self.word("timeout") { "timeout" } else { "receives" }), self.span()));
            }
            let guard = if self.eat(&Tok::If) {
                if *self.peek() != Tok::LParen {
                    return Err(CompileError::new(format!("the guard of a clause goes in parentheses: `{head}(x) if (x > 0) -> ...;`"), self.span()));
                }
                self.advance();
                let g = self.expr()?;
                self.expect(Tok::RParen).map_err(|_| self.unexpected("`)` at the end of the guard"))?;
                Some(g)
            } else {
                None
            };
            let body = if self.eat(&Tok::Arrow) {
                let value = self.arrow_value()?;
                ArmBody::Block(vec![arrow_stmt(value, gives)])
            } else if *self.peek() == Tok::LBrace {
                ArmBody::Block(self.block()?)
            } else {
                return Err(self.unexpected("`->` and a value, or a `{ ... }` body, after the clause's head"));
            };
            let pattern = match patterns.len() {
                1 => patterns.pop().unwrap(),
                _ => Pattern::Tuple(patterns, Span { col: cspan.col, ..close }),
            };
            arms.push(MatchArm { pattern, assignable: true, guard, body, span: cspan });
        }
        let var = |i: usize, p: &Param| Expr::new(ExprKind::Var(format!("arg@{}", i + 1)), p.span);
        let value = match params {
            [(p, _)] => var(0, p),
            _ => Expr::new(ExprKind::Tuple(params.iter().enumerate().map(|(i, (p, _))| var(i, p)).collect()), span),
        };
        let m = Expr::new(ExprKind::Match(Box::new(value), arms), span);
        Ok(vec![if gives { Stmt::Return { value: Some(m), span } } else { Stmt::Expr { expr: m, span } }])
    }

    /// Typed clauses without a signature: `first` and the definitions of
    /// the same name right after it, as one function.
    fn typed_clauses(&mut self, first: Function) -> Result<Function> {
        let mut defs = vec![first];
        self.in_typed = true;
        while self.typed_clause_ahead(&defs[0].name, defs[0].handler.as_ref(), defs[0].params.len()) {
            let d = self.function();
            if d.is_err() {
                self.in_typed = false;
            }
            defs.push(d?);
        }
        self.in_typed = false;
        let f0 = &defs[0];
        let name = f0.name.clone();
        let refuse = |what: &str, at: Span| -> Result<Function> {
            Err(CompileError::new(
                format!(
                    "typed clauses of `{name}` (definitions told apart by the types of their parameters) cannot {what}: \
                     write a signature ending in `;` and clauses under it"
                ),
                at,
            ))
        };
        for d in &defs {
            if d.clauses != Clauses::None {
                return refuse("mix with a signature", d.span);
            }
            if !d.type_params.is_empty() {
                return refuse("take type parameters", d.span);
            }
            if d.inline || d.pure || d.receives.is_some() {
                return refuse("be `inline`, `pure` or take messages", d.span);
            }
            if let Some(p) = d.params.iter().find(|p| p.default.is_some()) {
                return refuse("have defaults", p.span);
            }
            if let Some(p) = d.params.iter().find(|p| p.name.contains('@')) {
                return refuse("take a parameter apart in its head (take it apart in the body)", p.span);
            }
            if d.visibility != f0.visibility {
                return Err(CompileError::new(format!("`export` goes on every typed clause of `{name}` or on none"), d.span));
            }
            if f0.handler.is_some() && d.params.first().map(|p| &p.ty) != f0.params.first().map(|p| &p.ty) {
                return Err(CompileError::new(format!("every definition of `{name}` takes the server's state first, with the same type"), d.span));
            }
            if d.handler != f0.handler {
                return Err(CompileError::new(format!("every definition of `{name}` has the same `timeout`"), d.span));
            }
        }
        let n = f0.params.len();
        // A server's handler takes the state first, which tells no
        // definition apart.
        let told = usize::from(f0.handler.is_some());
        if n <= told {
            return Err(CompileError::new(format!("`{name}` with 0 arguments is defined twice"), defs[1].span));
        }
        let span = f0.span;
        let union = |ts: Vec<Type>| {
            let mut members: Vec<Type> = Vec::new();
            for t in ts {
                if !members.contains(&t) {
                    members.push(t);
                }
            }
            if members.len() == 1 { members.pop().unwrap() } else { Type::Union(members) }
        };
        let params: Vec<Param> = (0..n)
            .map(|i| Param {
                name: format!("arg@{}", i + 1),
                ty: union(defs.iter().map(|d| d.params[i].ty.clone()).collect()),
                span: f0.params[i].span,
                default: None,
                label: None,
            })
            .collect();
        // `(Reply, State)` of a `call`: the replies form the union.
        let replies: Option<Vec<Type>> = (told == 1 && matches!(f0.handler, Some(Handler::Call { .. })))
            .then(|| {
                defs.iter()
                    .map(|d| match &d.ret {
                        Type::Tuple(ts) if ts.len() == 2 && ts[1] == d.params[0].ty => Some(ts[0].clone()),
                        _ => None,
                    })
                    .collect()
            })
            .flatten();
        let ret = match replies {
            // (Each definition's result is checked with the server.)
            _ if matches!(f0.handler, Some(Handler::Cast | Handler::Receive)) => f0.params[0].ty.clone(),
            Some(ts) => Type::Tuple(vec![union(ts), f0.params[0].ty.clone()]),
            None => union(defs.iter().map(|d| d.ret.clone()).collect()),
        };
        // Each definition becomes `label@1`, ... (inline, so the BEAM has one
        // function), with its own return type; the arm for it calls it.
        let mut arms = Vec::new();
        for (i, d) in defs.iter().enumerate() {
            let helper = crate::arity::typed_clause(&name, n, i + 1);
            let mut patterns: Vec<Pattern> = d
                .params
                .iter()
                .skip(told)
                .map(|p| Pattern::Typed(Box::new(Pattern::Name(p.name.clone(), p.span)), p.ty.clone(), p.span))
                .collect();
            let pattern = if patterns.len() == 1 { patterns.pop().unwrap() } else { Pattern::Tuple(patterns, d.span) };
            let given = |(i, p): (usize, &Param)| Expr::new(ExprKind::Var(if i < told { "arg@1".into() } else { p.name.clone() }), p.span);
            let call = Expr::new(ExprKind::Call(helper.clone(), d.params.iter().enumerate().map(given).collect()), d.span);
            arms.push(MatchArm { pattern, assignable: false, guard: None, body: ArmBody::Block(vec![arrow_stmt(call, d.infer || d.ret != Type::Void)]), span: d.span });
        }
        let value = match n - told {
            1 => Expr::new(ExprKind::Var(format!("arg@{n}")), span),
            _ => Expr::new(ExprKind::Tuple((told + 1..=n).map(|i| Expr::new(ExprKind::Var(format!("arg@{i}")), span)).collect()), span),
        };
        let m = Expr::new(ExprKind::Match(Box::new(value), arms), span);
        let infer = defs.iter().any(|d| d.infer);
        let body = vec![if ret == Type::Void && !infer { Stmt::Expr { expr: m, span } } else { Stmt::Return { value: Some(m), span } }];
        let main = Function { params, body, clauses: Clauses::Typed, ret, infer, ..defs[0].clone() };
        for (i, d) in defs.into_iter().enumerate() {
            self.extra.push(Function { name: crate::arity::typed_clause(&name, n, i + 1), visibility: Visibility::Private, inline: true, handler: None, ..d });
        }
        Ok(main)
    }

    /// The value after `->` (a function's body or a clause's), and its `;`.
    fn arrow_value(&mut self) -> Result<Expr> {
        if *self.peek() == Tok::LBrace {
            let at = self.span();
            if self.tok_at(1) == Some(&Tok::RBrace) {
                return Err(CompileError::new("after `->` comes a value, and `{}` is not one here: write `-> ({});` for an empty map, or `{ }` without `->` for an empty body", at));
            }
            if matches!(self.tok_at(1), Some(Tok::Return | Tok::Let | Tok::Const | Tok::If | Tok::For | Tok::While)) {
                return Err(CompileError::new("after `->` comes a value, not a block: write the block without `->`, as in `function f(x: int): int { return x; }`", at));
            }
        }
        let value = self.expr()?;
        self.expect(Tok::Semi).map_err(|_| self.unexpected("`;` after the value of `->`"))?;
        Ok(value)
    }

    /// `<T, U>` after the name of a function or a type, if present.
    /// Type parameters without defaults (a function's, inferred at each call).
    fn type_params(&mut self) -> Result<Vec<String>> {
        let at = self.pos;
        let (params, defaults) = self.type_params_with_defaults()?;
        if defaults.iter().any(Option::is_some) {
            let span = self.tokens[at].span;
            return Err(CompileError::new(
                "only the type parameters of a `type`, a `struct` or an `interface` have defaults; a function's are inferred from its arguments",
                span,
            ));
        }
        Ok(params)
    }

    /// `<T, E = string>`: type parameters, each maybe with a default type.
    /// Defaults come last; the list is empty when none has one.
    fn type_params_with_defaults(&mut self) -> Result<(Vec<String>, Vec<Option<Type>>)> {
        if !self.eat(&Tok::Lt) {
            return Ok((Vec::new(), Vec::new()));
        }
        let mut out: Vec<String> = Vec::new();
        let mut defaults: Vec<Option<Type>> = Vec::new();
        loop {
            let any = *self.peek() == Tok::Ellipsis;
            if any {
                let at = self.advance().span;
                if !self.allow_many {
                    return Err(CompileError::new("only a function and a `type` take any number of types (`...A`)", at));
                }
                if out.iter().any(|p| many(p)) {
                    return Err(CompileError::new("there is one `...` among type parameters at most", at));
                }
            }
            let (n, span) = self.ident().map_err(|_| self.unexpected("a type parameter name"))?;
            if !n.starts_with(|c: char| c.is_ascii_uppercase()) {
                return Err(CompileError::new(
                    format!("type parameter `{n}` must start with an uppercase letter (`T`, `Item`)"),
                    span,
                ));
            }
            let n = if any { format!("...{n}") } else { n };
            if out.contains(&n) {
                return Err(CompileError::new(format!("type parameter `{n}` is listed twice"), span));
            }
            out.push(n.clone());
            // `T: number`, `T: Money & Node`: a constraint (only a function's).
            if self.eat(&Tok::Colon) {
                if !self.allow_bounds {
                    return Err(CompileError::new("only a function's type parameters have constraints (`function f<T: number>(...)`)", span));
                }
                let mut bound = Bound { param: n, number: false, atom: false, json: false, direct: Vec::new(), interfaces: Vec::new(), span };
                loop {
                    if self.word("number") {
                        self.advance();
                        bound.number = true;
                    } else if self.word("atom") {
                        self.advance();
                        bound.atom = true;
                    } else if self.word("json") {
                        if bound.json {
                            return Err(CompileError::new(format!("`json` is listed twice in the constraints of `{}`", bound.param), self.span()));
                        }
                        self.advance();
                        bound.json = true;
                        // `T: json | Binary`: a struct that is never JSON.
                        while self.eat(&Tok::Pipe) {
                            bound.direct.push(self.ty_one()?);
                        }
                    } else {
                        bound.interfaces.push(self.ty_one()?);
                    }
                    if !self.eat(&Tok::Amp) {
                        break;
                    }
                }
                if bound.atom && (bound.number || bound.json || !bound.interfaces.is_empty()) {
                    return Err(CompileError::new("`atom` stands alone in a constraint: an atom is no number and implements no interfaces", span));
                }
                if bound.number && bound.json {
                    return Err(CompileError::new(
                        format!("`number` is `int`, `int64` or `float`, which have a JSON form already: write `<{}: number>`", bound.param),
                        span,
                    ));
                }
                if !bound.direct.is_empty() && !bound.interfaces.is_empty() {
                    return Err(CompileError::new("`json | ...` names structs beside the types with a JSON form, so it stands alone: it cannot be joined with interfaces", span));
                }
                if bound.number && !bound.interfaces.is_empty() {
                    return Err(CompileError::new("`number` is `int`, `int64` or `float`, which implement no interfaces: it stands alone", span));
                }
                self.bounds.push(bound);
            }
            if self.eat(&Tok::Assign) {
                defaults.push(Some(self.ty()?));
            } else if defaults.last().is_some_and(Option::is_some) {
                return Err(CompileError::new(
                    format!("type parameter `{}` needs a default: parameters with defaults come last", out.last().unwrap()),
                    span,
                ));
            } else {
                defaults.push(None);
            }
            if !self.eat(&Tok::Comma) {
                break;
            }
        }
        self.expect(Tok::Gt)?;
        if defaults.iter().all(Option::is_none) {
            defaults.clear();
        }
        Ok((out, defaults))
    }

    /// Whether an atom starts here as atoms were written before, `:ok`: a
    /// `:` with a name right after it, with no space between.
    fn old_atom_at(&self) -> bool {
        let (Some(colon), Some(name)) = (self.tokens.get(self.pos), self.tokens.get(self.pos + 1)) else { return false };
        colon.tok == Tok::Colon
            && (matches!(name.tok, Tok::Ident(_) | Tok::Str(_)) || name.tok.keyword().is_some())
            && name.span.line == colon.span.line
            && name.span.col == colon.span.col + 1
    }

    /// At a `:` where a value, pattern or type starts: an atom written as
    /// atoms were before (`:ok`), and how it is written now (`#ok`).
    fn old_atom(&self) -> CompileError {
        let name = match self.tok_at(1) {
            Some(Tok::Ident(n) | Tok::Str(n)) => n.clone(),
            Some(t) if t.keyword().is_some() => t.keyword().unwrap().to_string(),
            _ => return self.unexpected("a value"),
        };
        let quoted = crate::ast::atom_text(&name);
        let old = if matches!(self.tok_at(1), Some(Tok::Str(_))) { format!("{name:?}") } else { name.clone() };
        CompileError::new(format!("atoms are written with `#`: `#{quoted}`, not `:{old}`"), self.span())
    }

    fn depth(&self) -> Option<u32> {
        self.depths.get(self.pos).copied()
    }

    /// An expression with an `->` of something else after it.
    fn expr_before_arrow(&mut self) -> Result<Expr> {
        let depth = self.depth();
        let before = std::mem::replace(&mut self.no_lambda, depth);
        let e = self.expr();
        self.no_lambda = before;
        e
    }

    /// A type which an `->` and a body or value may follow (with `body`; the
    /// declaration of an extern function ends with its type).
    fn ty_before_arrow(&mut self, body: bool) -> Result<Type> {
        let (start, span, levels) = (self.pos, self.span(), self.type_depth);
        let depth = self.depth();
        let before = std::mem::replace(&mut self.no_fn_type, depth);
        let t = self.ty();
        self.no_fn_type = before;
        self.type_depth = levels;
        if self.tokens[start].tok != Tok::LParen || (t.is_ok() && *self.peek() != Tok::Arrow) {
            return t;
        }
        // `function adder(n: int): (int) -> int -> ...`: was a function type
        // meant? (Not in `(int, int) -> (n, n);`: `n` is no type.)
        let end = self.pos;
        self.pos = start;
        let read = self.ty();
        self.type_depth = levels;
        if let Ok(f @ Type::Fn(..)) = read {
            let mut names = Vec::new();
            crate::resolve::qualified_names(&f, &mut names);
            let more = matches!(self.peek(), Tok::Arrow | Tok::LBrace) || (!body && *self.peek() == Tok::Semi);
            if (t.is_err() || more) && names.iter().all(|n| n.starts_with(|c: char| c.is_ascii_uppercase())) {
                let arrow = f.arrow_text();
                let short = f.to_string();
                let how = if short == arrow { format!("in parentheses: `({arrow})`") } else { format!("`{short}`, or in parentheses: `({arrow})`") };
                return Err(CompileError::new(format!("a function type is written {how} here, where an `->` may start the body"), span));
            }
        }
        self.pos = end;
        t
    }

    /// A type: `T`, or a union `T1 | T2 | ...` (checked when names are resolved).
    fn ty(&mut self) -> Result<Type> {
        // Inside `<...>` a function type needs no parentheses.
        if self.no_fn_type.is_some() && self.pos > 0 && matches!(self.tokens[self.pos - 1].tok, Tok::Lt | Tok::Comma) {
            let before = self.no_fn_type.take();
            let t = self.ty();
            self.no_fn_type = before;
            return t;
        }
        let span = self.span();
        if self.type_depth == crate::nesting::MAX {
            return Err(crate::nesting::too_deep(crate::nesting::Kind::Type, span));
        }
        // (Read more than once where a `<` may be a comparison.)
        if self.type_depth == crate::nesting::WARN && !self.deep_types.contains(&span) {
            self.deep_types.push(span);
        }
        self.type_depth += 1;
        let t = self.ty_union();
        self.type_depth -= 1;
        t
    }

    fn ty_union(&mut self) -> Result<Type> {
        let first = self.ty_one()?;
        if *self.peek() != Tok::Pipe {
            return Ok(first);
        }
        let mut members = vec![first];
        while self.eat(&Tok::Pipe) {
            members.push(self.ty_one()?);
        }
        Ok(Type::Union(members))
    }

    fn ty_one(&mut self) -> Result<Type> {
        let span = self.span();
        // An atom literal type: `#ok`, `#"two words"`, `#true`.
        if let Tok::Atom(n) = self.peek().clone() {
            self.advance();
            return Ok(Type::AtomLit(n));
        }
        if *self.peek() == Tok::Colon {
            return Err(self.old_atom());
        }
        if *self.peek() == Tok::LBrace {
            return Err(CompileError::new("tuple types use parentheses: `(atom, int)`", span));
        }
        if self.eat(&Tok::LBracket) {
            // A keyword list: `[port: int, "x-id": string, #inet]` is
            // `list<(#port, int) | (string, string) | #inet>`.
            let mut members = Vec::new();
            while *self.peek() != Tok::RBracket {
                let member = match (self.peek().clone(), self.tok_at(1) == Some(&Tok::Colon)) {
                    (Tok::Str(_), true) => {
                        self.advance();
                        self.advance();
                        Type::Tuple(vec![Type::String, self.ty()?])
                    }
                    (Tok::Ident(n), true) => {
                        self.advance();
                        self.advance();
                        Type::Tuple(vec![Type::AtomLit(n), self.ty()?])
                    }
                    (t, true) if t.keyword().is_some() => {
                        self.advance();
                        self.advance();
                        Type::Tuple(vec![Type::AtomLit(t.keyword().unwrap().to_string()), self.ty()?])
                    }
                    _ => self.ty()?,
                };
                members.push(member);
                if !self.eat(&Tok::Comma) {
                    break;
                }
            }
            self.expect(Tok::RBracket).map_err(|_| self.unexpected("`,` or `]` in a keyword list type"))?;
            return match members.len() {
                0 => Err(CompileError::new("a keyword list type names its entries: `[port: int, #inet]` (an empty list is `list<T>`)", span)),
                1 => Ok(Type::list(members.pop().unwrap())),
                _ => Ok(Type::list(Type::Union(members))),
            };
        }
        if self.eat(&Tok::LParen) {
            // A tuple type: `(atom, int)`, `(int,)` for one element; a function
            // type `(int, string) -> bool`; `((int) -> int)` groups.
            let mut items = Vec::new();
            let mut comma = false;
            let mut rest = None;
            while *self.peek() != Tok::RParen {
                // `(..., Request) -> Reply`: any further parameters.
                if *self.peek() == Tok::Ellipsis && matches!(self.tok_at(1), Some(Tok::Ident(_))) {
                    self.advance();
                    items.push(Type::Named(format!("...{}", self.ident()?.0), vec![]));
                } else if *self.peek() == Tok::Ellipsis {
                    let at = self.advance().span;
                    if rest.is_some() {
                        return Err(CompileError::new("a function type has at most one `...`", at));
                    }
                    rest = Some(at);
                    items.push(Type::Rest);
                } else {
                    items.push(self.ty()?);
                }
                comma = self.eat(&Tok::Comma);
                if !comma {
                    break;
                }
            }
            self.expect(Tok::RParen)?;
            let any = items.iter().find_map(|t| matches!(t, Type::Named(n, _) if many(n)).then(|| t.to_string()));
            let is_fn = *self.peek() == Tok::Arrow && (self.no_fn_type.is_none() || self.no_fn_type != self.depth());
            if let (Some(at), false) = (rest, is_fn) {
                return Err(CompileError::new("`...` stands for parameters of a function type, as in `Fn<..., Request, Reply>`", at));
            }
            if let (Some(t), false) = (any, is_fn) {
                return Err(CompileError::new(format!("`{t}` stands for parameters of a function type, as in `Fn<{t}, int>`"), span));
            }
            if is_fn {
                self.advance();
                if items.contains(&Type::Void) {
                    return Err(CompileError::new("a function cannot take a `void` parameter", span));
                }
                let ret = self.ty()?;
                return Ok(Type::Fn(items, Box::new(ret)));
            }
            if items.contains(&Type::Void) {
                return Err(CompileError::new("a tuple cannot hold `void`", span));
            }
            if items.len() == 1 && !comma && matches!(items[0], Type::Fn(..)) {
                return Ok(items.pop().unwrap());
            }
            if items.is_empty() {
                return Err(CompileError::new("there is no empty tuple type", span));
            }
            if items.len() == 1 && !comma {
                return Err(CompileError::new("a one-element tuple type needs a comma: `(int,)`", span));
            }
            return Ok(Type::Tuple(items));
        }
        let (mut name, _) = self.ident().map_err(|_| self.unexpected("a type"))?;
        // Another module's type: `Shop.Price`, `System.Money.Amount`.
        while *self.peek() == Tok::Dot {
            self.advance();
            // `f.type` in `[f in fields<T>() -> ...]`.
            if self.field_names.contains(&name) && self.word("type") {
                self.advance();
                return Ok(crate::fields::hole(&name));
            }
            name.push('.');
            name.push_str(&self.ident().map_err(|_| self.unexpected("a type name after `.`"))?.0);
        }
        match name.as_str() {
            "int" => Ok(Type::Int),
            "float" => Ok(Type::Float),
            "bool" => Ok(Type::Bool),
            "void" => Ok(Type::Void),
            "int64" => Ok(Type::Int64),
            "atom" if *self.peek() != Tok::Lt => Ok(Type::Atom),
            "string" => Ok(Type::String),
            "bytes" => Ok(Type::Bytes),
            "unknown" => Ok(Type::unknown()),
            "list" => {
                if !self.eat(&Tok::Lt) {
                    return Err(CompileError::new("`list` needs an element type: `list<int>`", self.span()));
                }
                let elem = self.ty()?;
                if elem == Type::Void {
                    return Err(CompileError::new("a list cannot hold `void`", span));
                }
                self.expect(Tok::Gt)?;
                Ok(Type::list(elem))
            }
            // `server<Cache>`: `server` is a type only before `<`.
            "server" if *self.peek() == Tok::Lt => {
                self.advance();
                let state = self.ty()?;
                self.expect(Tok::Gt)?;
                Ok(Type::Server(Box::new(state)))
            }
            // `tagged<#port, #tcp>`, or `tagged<#port>` for any port.
            crate::ast::TAGGED if *self.peek() == Tok::Lt => {
                self.advance();
                let at = self.span();
                let mut args = vec![self.ty()?];
                if self.eat(&Tok::Comma) {
                    args.push(self.ty()?);
                }
                self.expect(Tok::Gt)?;
                let t = Type::Native(name.into(), args);
                if t.tagged_parts().is_none() {
                    let kinds: Vec<String> = crate::ast::KINDS.iter().map(|k| format!("`#{}`", k.name)).collect();
                    return Err(CompileError::new(format!("`tagged<...>` starts with what the value is at run time: {}, as in `tagged<#port, #tcp>`", kinds.join(", ")), at));
                }
                Ok(t)
            }
            // `stream<int>`: `stream` is a type only before `<`.
            "stream" if *self.peek() == Tok::Lt => {
                self.advance();
                let elem = self.ty()?;
                if elem == Type::Void {
                    return Err(CompileError::new("a stream cannot give `void`", span));
                }
                self.expect(Tok::Gt)?;
                Ok(Type::Native("stream".into(), vec![elem]))
            }
            "pid" if *self.peek() != Tok::Lt => Err(CompileError::new("`pid` needs the type of its messages: `pid<int>`", self.span())),
            "map" => {
                if !self.eat(&Tok::Lt) {
                    return Err(CompileError::new("`map` needs key and value types: `map<string, int>`", self.span()));
                }
                let key = self.ty()?;
                self.expect(Tok::Comma)?;
                let value = self.ty()?;
                if key == Type::Void || value == Type::Void {
                    return Err(CompileError::new("a map cannot hold `void`", span));
                }
                self.expect(Tok::Gt)?;
                Ok(Type::map(key, value))
            }
            // `Ok(User)`, `Shapes.Circle(float)`: a pattern, types standing
            // for its parameters (see `crate::patterns`).
            _ if *self.peek() == Tok::LParen && name.rsplit('.').next().is_some_and(|n| n.starts_with(|c: char| c.is_ascii_uppercase())) => {
                self.advance();
                let mut args = Vec::new();
                while *self.peek() != Tok::RParen {
                    args.push(self.ty()?);
                    if !self.eat(&Tok::Comma) {
                        break;
                    }
                }
                self.expect(Tok::RParen)?;
                Ok(Type::Pattern(name, args))
            }
            // A `type` name or a type parameter, maybe with type arguments:
            // replaced by its definition once the module is parsed.
            _ => {
                let mut args = Vec::new();
                if self.eat(&Tok::Lt) {
                    loop {
                        // `Fn<..., Request, Reply>`: any further parameters.
                        let at = self.span();
                        let any = *self.peek() == Tok::Ellipsis && matches!(self.tok_at(1), Some(Tok::Ident(_)));
                        let rest = (any || name == "Fn") && self.eat(&Tok::Ellipsis);
                        if rest && args.contains(&Type::Rest) {
                            return Err(CompileError::new("a function type has at most one `...`", at));
                        }
                        args.push(if rest && matches!(self.peek(), Tok::Ident(_)) { Type::Named(format!("...{}", self.ident()?.0), vec![]) } else if rest { Type::Rest } else { self.ty()? });
                        if !self.eat(&Tok::Comma) {
                            break;
                        }
                    }
                    self.expect(Tok::Gt)?;
                } else if *self.peek() == Tok::LBracket && self.tok_at(2) == Some(&Tok::RBracket) {
                    // `E[K]`: what stands beside key `K` in an `E`.
                    if let Some(Tok::Ident(k)) = self.tok_at(1).cloned() {
                        self.advance();
                        self.advance();
                        self.advance();
                        return Ok(Type::Named(format!("{name}[{k}]"), args));
                    }
                }
                Ok(Type::Named(name, args))
            }
        }
    }

    fn block(&mut self) -> Result<Vec<Stmt>> {
        self.expect(Tok::LBrace)?;
        let mut stmts = Vec::new();
        let mark = self.open_allows.len();
        while !matches!(self.peek(), Tok::RBrace | Tok::Eof) {
            self.end_allows(mark);
            self.allow_lines(false)?;
            if *self.peek() == Tok::RBrace {
                break;
            }
            if self.word("provide") && self.tok_at(1) == Some(&Tok::LBrace) {
                self.provide_statement(&mut stmts)?;
                continue;
            }
            stmts.push(self.stmt()?);
        }
        self.no_open_allows(mark)?;
        self.expect(Tok::RBrace)?;
        Ok(stmts)
    }

    /// `provide { Tenant: Shop(id) }` in a function: for each entry, `const
    /// back = <provide the value>; defer { back(); }`.
    fn provide_statement(&mut self, stmts: &mut Vec<Stmt>) -> Result<()> {
        for (k, entry) in self.provide_entries()?.into_iter().enumerate() {
            let span = entry.what.span;
            if entry.what.kind != ProvideKind::Each {
                let word = if entry.what.kind == ProvideKind::Once { "once" } else { "scoped" };
                return Err(CompileError::new(format!("`{word}` is for the program's own `provide` block: here the value is built now, and holds until the end of this block"), span));
            }
            let back = format!("{}{}@{}@{k}", provide::BACK, span.line, span.col);
            let typed = Expr::new(ExprKind::Typed(Box::new(entry.value), entry.ty), span);
            stmts.push(Stmt::Let { name: back.clone(), ty: None, value: Expr::new(ExprKind::Provide(Box::new(typed), entry.what.name), span), constant: true, span });
            let call = Expr::new(ExprKind::Call(back, Vec::new()), span);
            stmts.push(Stmt::Defer { body: vec![Stmt::Expr { expr: call, span }], span });
        }
        Ok(())
    }

    fn stmt(&mut self) -> Result<Stmt> {
        // `const` declares as `let` does.
        if *self.peek() == Tok::Const {
            self.tokens[self.pos].tok = Tok::Let;
            let mut s = self.stmt_inner()?;
            if let Stmt::Let { constant, .. } | Stmt::LetPattern { constant, .. } = &mut s {
                *constant = true;
            }
            return Ok(s);
        }
        self.stmt_inner()
    }

    fn stmt_inner(&mut self) -> Result<Stmt> {
        let span = self.span();
        match self.peek() {
            Tok::Let
                if matches!(
                    self.tok_at(1),
                    Some(Tok::LParen | Tok::LBrace | Tok::LBracket | Tok::Colon | Tok::Atom(_) | Tok::Int(_) | Tok::Float(_) | Tok::Str(_) | Tok::Minus | Tok::EqEq)
                ) || self.word_at(2, "as")
                    || (matches!(self.tok_at(1), Some(Tok::Ident(n)) if n == "bytes") && self.tok_at(2) == Some(&Tok::LBracket))
                    || self.struct_pattern_at(1) =>
            {
                self.advance();
                let pattern = self.pattern()?;
                self.expect(Tok::Assign)?;
                let value = self.expr()?;
                let else_body = if self.eat(&Tok::Else) { Some(self.block()?) } else { None };
                self.expect(Tok::Semi)?;
                Ok(Stmt::LetPattern { pattern, value, else_body, constant: false, span })
            }
            Tok::Let => {
                self.advance();
                let (name, _) = self.ident()?;
                let ty = if self.eat(&Tok::Colon) { Some(self.ty()?) } else { None };
                self.expect(Tok::Assign)?;
                let value = self.expr()?;
                if *self.peek() == Tok::Else {
                    return Err(CompileError::new(
                        "`let ... else` needs a pattern that can fail to match, as in `let (#ok, user) = find(id) else { ... };`",
                        self.span(),
                    ));
                }
                self.expect(Tok::Semi)?;
                Ok(Stmt::Let { name, ty, value, constant: false, span })
            }
            Tok::Return => {
                self.advance();
                let value = if *self.peek() == Tok::Semi { None } else { Some(self.expr()?) };
                self.expect(Tok::Semi)?;
                Ok(Stmt::Return { value, span })
            }
            // `assert total == 31;`, `assert const (#ok, n) = parse(s);`:
            // `assert` is a word only here, before a value or a pattern.
            Tok::Ident(w) if w == "assert" && self.assert_here() => {
                self.advance();
                if matches!(self.peek(), Tok::Let | Tok::Const) {
                    let constant = self.advance().tok == Tok::Const;
                    let pattern = self.pattern()?;
                    self.expect(Tok::Assign)?;
                    let value = self.expr()?;
                    if *self.peek() == Tok::Else {
                        return Err(CompileError::new("`assert const` has no `else`: it fails the test when the pattern does not match", self.span()));
                    }
                    self.expect(Tok::Semi)?;
                    return Ok(Stmt::Assert { pattern: Some(pattern), value, constant, sides: None, span });
                }
                let value = self.expr()?;
                self.expect(Tok::Semi)?;
                Ok(Stmt::Assert { pattern: None, value, constant: false, sides: None, span })
            }
            // `defer close(file);`, `defer { ... }`: `defer` is a word only
            // here, before a name, `try` or a block.
            Tok::Ident(w) if w == "defer" && matches!(self.tok_at(1), Some(Tok::Ident(_) | Tok::LBrace | Tok::Try)) => {
                self.advance();
                if *self.peek() == Tok::LBrace {
                    let body = self.block()?;
                    self.eat(&Tok::Semi);
                    return Ok(Stmt::Defer { body, span });
                }
                let espan = self.span();
                let expr = self.expr()?;
                let call = |e: &Expr| matches!(e.kind, ExprKind::Call(..) | ExprKind::RemoteCall(..) | ExprKind::MethodCall(..) | ExprKind::Pipe(..) | ExprKind::Apply(..) | ExprKind::Field(..));
                let ok = match &expr.kind {
                    ExprKind::TryCatch(inner) => call(inner),
                    _ => call(&expr) && !matches!(expr.kind, ExprKind::Field(..)),
                };
                if !ok {
                    return Err(CompileError::new("`defer` takes a call or a block: `defer close(file);`, `defer try close(file);` or `defer { ... }`", espan));
                }
                self.expect(Tok::Semi)?;
                Ok(Stmt::Defer { body: vec![Stmt::Expr { expr, span: espan }], span })
            }
            Tok::If => self.if_stmt(),
            // A `for` statement needs no `;` after its `}`; `outer: for ...`
            // names it.
            Tok::For => self.for_stmt(None, span),
            Tok::While => self.while_stmt(None),
            Tok::Ident(label) if self.tok_at(1) == Some(&Tok::Colon) && matches!(self.tok_at(2), Some(Tok::For | Tok::While)) => {
                let label = label.clone();
                if !label.starts_with(|c: char| c.is_ascii_lowercase()) {
                    return Err(CompileError::new(format!("a loop's label starts with a lowercase letter: `{}:`", label.to_lowercase()), span));
                }
                self.advance();
                self.advance();
                if *self.peek() == Tok::While {
                    let mut stmt = self.while_stmt(Some(label))?;
                    // A labelled loop starts (and is reported) at its label.
                    if let Stmt::While { span: s, .. } = &mut stmt {
                        *s = span;
                    }
                    return Ok(stmt);
                }
                self.for_stmt(Some(label), span)
            }
            Tok::Ident(w) if (w == "break" || w == "continue") && matches!(self.tok_at(1), Some(Tok::Semi | Tok::Ident(_) | Tok::Int(_))) => {
                let w = w.clone();
                self.advance();
                let label = match self.peek().clone() {
                    Tok::Ident(l) => {
                        self.advance();
                        Some(l)
                    }
                    Tok::Int(_) => {
                        return Err(CompileError::new(
                            format!("`{w}` takes a loop's label, not a number: name the loop, as in `outer: for row in rows {{ ... {w} outer; }}`"),
                            self.span(),
                        ))
                    }
                    _ => None,
                };
                self.expect(Tok::Semi)?;
                Ok(if w == "break" { Stmt::Break { label, span } } else { Stmt::Continue { label, span } })
            }
            // `port ??= 80;`
            Tok::Ident(_) if self.fill_at(1) => {
                let target = self.unary()?;
                let stmt = self.assign_to(target, span)?;
                self.expect(Tok::Semi)?;
                Ok(stmt)
            }
            // `total = total + n;`, `total += n;`, `i++;`
            Tok::Ident(_) if self.tok_at(1) == Some(&Tok::Assign) || self.compound_at(1).is_some() => {
                let stmt = self.assignment()?;
                self.expect(Tok::Semi)?;
                Ok(stmt)
            }
            Tok::Match => {
                // A `match` statement needs no `;` after its `}`.
                let expr = self.expr()?;
                if matches!(expr.kind, ExprKind::Match(..)) {
                    self.eat(&Tok::Semi);
                } else {
                    self.expect(Tok::Semi)?;
                }
                Ok(Stmt::Expr { expr, span })
            }
            _ => {
                let saved = self.assign_at.replace(span);
                let expr = self.expr();
                self.assign_at = saved;
                let expr = expr?;
                if *self.peek() == Tok::Assign || self.compound_at(0).is_some() || self.fill_at(0) {
                    let s = self.assign_to(expr, span)?;
                    self.expect(Tok::Semi)?;
                    return Ok(s);
                }
                if matches!(expr.kind, ExprKind::Cond(..)) {
                    return Err(CompileError::new(
                        "`c ? a : b` gives a value, and this one is not used: for statements, write `if (c) { ... } else { ... }`",
                        expr.span,
                    ));
                }
                // (`check(x) ?? raise "...";` is a statement.)
                if matches!(&expr.kind, ExprKind::Default(_, b) if !b.raises()) {
                    return Err(CompileError::new("`a ?? b` gives a value, and this one is not used", expr.span));
                }
                // A `receive` statement, like `match`, needs no `;`; nor a
                // `spawn { ... }`.
                if matches!(expr.kind, ExprKind::Match(..) | ExprKind::SpawnBlock(..)) {
                    self.eat(&Tok::Semi);
                } else {
                    self.expect(Tok::Semi)?;
                }
                Ok(Stmt::Expr { expr, span })
            }
        }
    }

    /// `+=`, `-=`, `*=`, `/=`, `&=`, `|=`, `^=`, `<<=` or `>>=` (true: a
    /// value follows), or `++` / `--` (false), starting `k` tokens ahead.
    /// Each is two tokens (`<<=` is `<` and `<=`, with nothing between).
    fn compound_at(&self, k: usize) -> Option<(BinOp, bool)> {
        let op = match self.tok_at(k)? {
            Tok::Plus => BinOp::Add,
            Tok::Minus => BinOp::Sub,
            Tok::Star => BinOp::Mul,
            Tok::Slash => BinOp::Div,
            Tok::Amp => BinOp::BitAnd,
            Tok::Pipe => BinOp::BitOr,
            Tok::Caret => BinOp::BitXor,
            Tok::Lt | Tok::Gt => {
                let (a, b) = (self.tokens.get(self.pos + k)?, self.tokens.get(self.pos + k + 1)?);
                let joined = b.span.line == a.span.line && b.span.col == a.span.col + 1;
                return match (&a.tok, &b.tok) {
                    (Tok::Lt, Tok::Le) if joined => Some((BinOp::Shl, true)),
                    (Tok::Gt, Tok::Ge) if joined => Some((BinOp::Shr, true)),
                    _ => None,
                };
            }
            _ => return None,
        };
        match (self.tok_at(k + 1)?, op) {
            (Tok::Assign, _) => Some((op, true)),
            (Tok::Plus, BinOp::Add) | (Tok::Minus, BinOp::Sub) if matches!(self.tok_at(k + 2), Some(Tok::Semi | Tok::RParen)) => Some((op, false)),
            _ => None,
        }
    }

    /// Whether `??=` (`??` and `=`, with nothing between) starts `k` tokens
    /// ahead.
    fn fill_at(&self, k: usize) -> bool {
        let (Some(a), Some(b)) = (self.tokens.get(self.pos + k), self.tokens.get(self.pos + k + 1)) else { return false };
        a.tok == Tok::Default && b.tok == Tok::Assign && b.span.line == a.span.line && b.span.col == a.span.col + 2
    }

    /// `x = value`, `x += value` (`x = x + value`), `x++` (`x = x + 1`),
    /// without the `;`.
    fn assignment(&mut self) -> Result<Stmt> {
        let span = self.span();
        let (name, at) = self.ident()?;
        if self.eat(&Tok::Assign) {
            let value = self.expr()?;
            return Ok(Stmt::Assign { name, value, span, path: false });
        }
        let Some((op, takes)) = self.compound_at(0) else {
            return Err(self.unexpected(&format!("`=` after `{name}`")));
        };
        self.advance();
        self.advance();
        let rhs = if takes { self.expr()? } else { Expr::new(ExprKind::Int("1".into()), at) };
        let value = Expr::new(ExprKind::Binary(op, Box::new(Expr::new(ExprKind::Var(name.clone()), at)), Box::new(rhs)), at);
        Ok(Stmt::Assign { name, value, span, path: false })
    }

    /// An assignment to a field or key of a variable (`user.age = 37`,
    /// `prices["tea"] += 1`, `order.user.age++`), without the `;`: the
    /// variable gets a copy with that part changed, `user = {...user, age:
    /// 37}`. Keys that are not a literal or a variable are taken once,
    /// before anything else (`m[next()] += cost()` calls `next` once).
    /// Also `x ??= value` for a variable or a part of one: `if (x == #none)
    /// { x = value; }`.
    fn assign_to(&mut self, target: Expr, span: Span) -> Result<Stmt> {
        let compound = self.compound_at(0);
        let fill = self.fill_at(0);
        self.advance();
        if compound.is_some() || fill {
            self.advance();
        }
        // `unchecked m[key] += 1;`: the keys read on the way need not be known.
        let (target, unchecked) = match target.kind {
            ExprKind::Unchecked(inner, _) => (*inner, true),
            _ => (target, false),
        };
        // The path, from the variable out.
        let mut steps: Vec<(Expr, bool)> = Vec::new();
        let mut cur = &target;
        let name = loop {
            match &cur.kind {
                ExprKind::Field(base, field) => {
                    steps.push((Expr::new(ExprKind::Atom(field.clone()), cur.span), true));
                    cur = base;
                }
                ExprKind::Index(base, key) => {
                    steps.push(((**key).clone(), false));
                    cur = base;
                }
                ExprKind::Var(n) if fill || !steps.is_empty() => break n.clone(),
                _ if steps.is_empty() => {
                    return Err(CompileError::new("only a variable, or a field or key of one, can be assigned, as in `total = total + n;` or `user.age = 37;`", span));
                }
                _ => {
                    return Err(CompileError::new(
                        "the part assigned must be reached from a variable, as in `user.age = 37;`: this one starts at a value that is not a variable",
                        cur.span,
                    ))
                }
            }
        };
        steps.reverse();
        let rhs = match compound {
            Some((_, false)) => Expr::new(ExprKind::Int("1".into()), span),
            _ => self.expr()?,
        };
        if unchecked && compound.is_none() && !fill && steps.len() < 2 {
            return Err(CompileError::new("this assignment reads no key, it sets one: leave out `unchecked`", span));
        }
        // Keys that could do something, or cost something, are named first.
        let mut lets: Vec<(String, Expr)> = Vec::new();
        for (k, _) in steps.iter_mut() {
            let simple = matches!(k.kind, ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Str(_) | ExprKind::Atom(_) | ExprKind::Bool(_) | ExprKind::Var(_));
            if !simple {
                let tmp = format!("key@{}@{}", k.span.line, k.span.col);
                let key = std::mem::replace(k, Expr::new(ExprKind::Var(tmp.clone()), k.span));
                lets.push((tmp, key));
            }
        }
        // The reads along the path: `user`, `user.address`, ...
        let mut reads = vec![Expr::new(ExprKind::Var(name.clone()), target.span)];
        let last = if compound.is_some() || fill { steps.len() } else { steps.len().saturating_sub(1) };
        for (i, (k, field)) in steps.iter().enumerate() {
            let prev = reads.last().unwrap().clone();
            let read = match &k.kind {
                ExprKind::Atom(f) if *field => ExprKind::Field(Box::new(prev), f.clone()),
                _ => ExprKind::Index(Box::new(prev), Box::new(k.clone())),
            };
            let read = Expr::new(read, k.span);
            reads.push(if unchecked { Expr::new(ExprKind::Unchecked(Box::new(read), i + 1 == last), k.span) } else { read });
        }
        let read = reads.last().unwrap().clone();
        let path = !steps.is_empty();
        let mut value = match compound {
            Some((op, _)) => Expr::new(ExprKind::Binary(op, Box::new(reads.pop().unwrap()), Box::new(rhs)), span),
            None => {
                reads.pop();
                rhs
            }
        };
        // `port ??= raise "no port";`
        let raises = fill && value.raises();
        for ((k, _), base) in steps.into_iter().zip(reads).rev().filter(|_| !raises) {
            let at = k.span;
            value = Expr::new(ExprKind::MapUpdate(Box::new(base), vec![(k, value)]), at);
        }
        if fill {
            let none = Expr::new(ExprKind::Atom("none".into()), span);
            let cond = Expr::new(ExprKind::Binary(BinOp::Eq, Box::new(read), Box::new(none)), span);
            let then = if raises { Stmt::Expr { expr: value, span } } else { Stmt::Assign { name, value, span, path } };
            let mut stmt = Stmt::If { cond, then_body: vec![then], else_body: None, fill: true, span };
            for (tmp, key) in lets.into_iter().rev() {
                let at = key.span;
                let arm = MatchArm { pattern: Pattern::Name(tmp, at), assignable: false, guard: None, body: ArmBody::Block(vec![stmt]), span: at };
                stmt = Stmt::Expr { expr: Expr::new(ExprKind::Match(Box::new(key), vec![arm]), at), span };
            }
            return Ok(stmt);
        }
        for (tmp, key) in lets.into_iter().rev() {
            let at = key.span;
            let arm = MatchArm { pattern: Pattern::Name(tmp, at), assignable: false, guard: None, body: ArmBody::Expr(value), span: at };
            value = Expr::new(ExprKind::Match(Box::new(key), vec![arm]), at);
        }
        Ok(Stmt::Assign { name, value, span, path: true })
    }

    /// A pattern: a name, `_`, a literal (`0`, `"tea"`, `#ok`, `true`), a range
    /// `1..9`, a string prefix `"user:" + rest`, a typed name `n: int`, a
    /// tuple `(a, _, (b, c))` / `(a,)`, a list `[first, ...rest]` or a map
    /// `{tea, coffee: c, "x": y, [key]: (a, b), ...others}`.
    /// A pattern, maybe followed by `as name` (which binds the whole value).
    fn pattern(&mut self) -> Result<Pattern> {
        // `#sat | #sun`: alternatives; `as` after the last one names the whole.
        let start = self.span();
        let mut p = self.pattern_one()?;
        if *self.peek() == Tok::Pipe {
            let mut alts = vec![p];
            while self.eat(&Tok::Pipe) {
                alts.push(self.pattern_one()?);
            }
            p = Pattern::Or(alts, start);
        }
        while self.word("as") {
            self.advance();
            let (name, span) = self.ident().map_err(|_| self.unexpected("a name after `as`"))?;
            if name == "_" {
                return Err(CompileError::new("`as _` binds nothing: leave it out", span));
            }
            p = Pattern::As(Box::new(p), name, span);
        }
        Ok(p)
    }

    fn pattern_one(&mut self) -> Result<Pattern> {
        let start = self.span();
        if matches!(self.peek(), Tok::Template(_)) {
            return Err(CompileError::new("a pattern cannot hold `${...}`: match a prefix with `\"user:\" + id`, or compare in the arm", start));
        }
        if matches!(self.peek(), Tok::Ident(n) if n == "bytes") && self.tok_at(1) == Some(&Tok::LBracket) {
            let segs = self.segments(true, |p| p.pattern(), |e| Pattern::Literal(e))?;
            return Ok(Pattern::Bytes(segs, start));
        }
        match self.peek().clone() {
            Tok::EqEq => {
                self.advance();
                let (name, span) = self.ident().map_err(|_| self.unexpected("a variable name after `==`"))?;
                if name == "_" {
                    return Err(CompileError::new("`==` in a pattern needs a variable: `==id`", span));
                }
                Ok(Pattern::Equal(Expr::new(ExprKind::Var(name), span)))
            }
            Tok::LParen => {
                self.advance();
                let mut items = Vec::new();
                let mut comma = false;
                while *self.peek() != Tok::RParen {
                    items.push(self.pattern()?);
                    comma = self.eat(&Tok::Comma);
                    if !comma {
                        break;
                    }
                }
                self.expect(Tok::RParen)?;
                if items.len() == 1 && !comma && matches!(items[0], Pattern::Typed(..) | Pattern::As(..) | Pattern::Or(..)) {
                    // `(t: int)` groups a typed name, as in `{tea: (t: int)}`.
                    return Ok(items.pop().unwrap());
                }
                if items.is_empty() || (items.len() == 1 && !comma) {
                    return Err(CompileError::new(
                        "a tuple pattern has two or more elements, or one with a comma: `(a,)`",
                        start,
                    ));
                }
                Ok(Pattern::Tuple(items, start))
            }
            Tok::LBrace => {
                self.advance();
                let mut entries = Vec::new();
                let mut rest = None;
                while *self.peek() != Tok::RBrace {
                    if self.eat(&Tok::Ellipsis) {
                        let r = self.pattern()?;
                        if !matches!(r, Pattern::Name(..) | Pattern::Skip) {
                            return Err(CompileError::new("`...` in a map pattern takes a name: `{tea, ...others}`", start));
                        }
                        rest = Some(Box::new(r));
                        self.eat(&Tok::Comma);
                        if *self.peek() != Tok::RBrace {
                            return Err(CompileError::new("`...rest` goes last in a map pattern", self.span()));
                        }
                        break;
                    }
                    let k = self.key_or_expr()?;
                    if let (ExprKind::Var(name), Tok::Comma | Tok::RBrace) = (&k.kind, self.peek()) {
                        // `{tea}` binds `tea` to the value of the key `#tea`.
                        let p = self.name_pattern(name.clone(), k.span)?;
                        entries.push((Expr::new(ExprKind::Atom(name.clone()), k.span), p));
                    } else {
                        let k = map_key(k)?;
                        self.expect(Tok::Colon).map_err(|_| self.unexpected("`:` after a key in a map pattern"))?;
                        entries.push((k, self.pattern()?));
                    }
                    if !self.eat(&Tok::Comma) {
                        break;
                    }
                }
                self.expect(Tok::RBrace)?;
                if entries.is_empty() {
                    return Err(CompileError::new("a map pattern names at least one key: `{tea}`", start));
                }
                Ok(Pattern::Map(entries, rest, start))
            }
            Tok::LBracket => {
                self.advance();
                let mut items = Vec::new();
                let mut rest = None;
                while *self.peek() != Tok::RBracket {
                    if self.eat(&Tok::Ellipsis) {
                        rest = Some(Box::new(self.pattern()?));
                        self.eat(&Tok::Comma);
                        if *self.peek() != Tok::RBracket {
                            return Err(CompileError::new("`...rest` goes last in a list pattern", self.span()));
                        }
                        break;
                    }
                    // `[port: p]` matches `(#port, p)`.
                    if let Some(key) = self.keyword_key()? {
                        let at = key.span;
                        if let Tok::Ident(n) = self.peek().clone() {
                            if BUILTIN_TYPES.contains(&n.as_str()) {
                                return Err(CompileError::new(
                                    format!("in a list pattern `x: {n}` is a keyword entry: to check the type of an element write `(x: {n})`"),
                                    self.span(),
                                ));
                            }
                        }
                        let value = self.pattern()?;
                        items.push(Pattern::Tuple(vec![Pattern::Literal(key), value], at));
                        if !self.eat(&Tok::Comma) {
                            break;
                        }
                        continue;
                    }
                    let item = self.pattern()?;
                    // `[[key]: v]`: the key is the value of `key`.
                    let item = match item {
                        Pattern::List(mut key, None, at) if key.len() == 1 && matches!(key[0], Pattern::Name(..)) && *self.peek() == Tok::Colon => {
                            self.advance();
                            let Some(Pattern::Name(name, span)) = key.pop() else { unreachable!() };
                            Pattern::Tuple(vec![Pattern::Equal(Expr::new(ExprKind::Var(name), span)), self.pattern()?], at)
                        }
                        other => other,
                    };
                    items.push(item);
                    if !self.eat(&Tok::Comma) {
                        break;
                    }
                }
                self.expect(Tok::RBracket)?;
                Ok(Pattern::List(items, rest, start))
            }
            Tok::Str(text) => {
                let lit = self.primary()?;
                if self.eat(&Tok::Plus) {
                    // (Not `pattern()`: a `|` after the name starts the next
                    // alternative, and an `as` names the whole string.)
                    let rest = self.pattern_one()?;
                    if !matches!(rest, Pattern::Name(..) | Pattern::Skip) {
                        return Err(CompileError::new("after `\"prefix\" +` comes a name or `_`: `\"user:\" + id`", start));
                    }
                    return Ok(Pattern::Prefix(text, Box::new(rest), start));
                }
                Ok(Pattern::Literal(lit))
            }
            Tok::Int(_) | Tok::Float(_) | Tok::Minus => {
                let lo = self.number_literal()?;
                if self.eat(&Tok::DotDot) {
                    let hi = self.range_bound()?;
                    return Ok(Pattern::Range(lo, hi, start));
                }
                Ok(Pattern::Literal(lo))
            }
            Tok::True | Tok::False | Tok::Colon | Tok::Atom(_) => Ok(Pattern::Literal(self.primary()?)),
            // `User(name, active: true)`, `Shop.Item(price)`: a struct's fields.
            Tok::Ident(name) if self.struct_pattern_at(0) => {
                let mut name = name;
                self.advance();
                while self.eat(&Tok::Dot) {
                    name = format!("{name}.{}", self.ident()?.0);
                }
                self.expect(Tok::LParen)?;
                let mut fields: Vec<(Option<String>, Pattern)> = Vec::new();
                while *self.peek() != Tok::RParen {
                    // Inside a struct pattern `f: p` names a field (a typed
                    // name is written `(n: int)`).
                    if let (Tok::Ident(f), Some(Tok::Colon)) = (self.peek().clone(), self.tok_at(1)) {
                        self.advance();
                        self.advance();
                        fields.push((Some(f), self.pattern()?));
                    } else {
                        if fields.iter().any(|(n, _)| n.is_some()) {
                            return Err(CompileError::new("positional fields come before named ones: `User(name, age: 36)`", self.span()));
                        }
                        fields.push((None, self.pattern()?));
                    }
                    if !self.eat(&Tok::Comma) {
                        break;
                    }
                }
                self.expect(Tok::RParen)?;
                Ok(Pattern::Struct(name, fields, start))
            }
            Tok::Regex(..) => Err(CompileError::new(
                "a regex is not a pattern: test the text with `Regex.matches(text, r\"...\")` before the `match`, as in `if (Regex.matches(s, r\"^\\d+$\")) { ... }`",
                self.span(),
            )),
            Tok::Sql(_) => Err(CompileError::new("a `sql\"...\"` query is not a pattern", self.span())),
            Tok::Html(_) => Err(CompileError::new("`html\"...\"` is not a pattern", self.span())),
            _ => {
                let (name, span) = self.ident().map_err(|_| self.unexpected("a pattern (a name, `_`, a literal, `(`, `[` or `{`)"))?;
                // `Files.READ`, `MIN..MAX`: constants, compared with their
                // values (see `crate::consts`).
                if *self.peek() == Tok::Dot || (const_name(&name) && *self.peek() == Tok::DotDot) {
                    let e = self.const_path(name, span)?;
                    if self.eat(&Tok::DotDot) {
                        let hi = self.range_bound()?;
                        return Ok(Pattern::Range(e, hi, start));
                    }
                    return Ok(Pattern::Equal(e));
                }
                let p = if name == "_" { Pattern::Skip } else { self.name_pattern(name, span)? };
                if self.eat(&Tok::Colon) {
                    let ty = self.ty_before_arrow(true)?;
                    return Ok(Pattern::Typed(Box::new(p), ty, start));
                }
                Ok(p)
            }
        }
    }

    /// A name in a pattern; a type name there is almost certainly a typed
    /// pattern written wrong (`{tea: int}`).
    fn name_pattern(&self, name: String, span: Span) -> Result<Pattern> {
        if BUILTIN_TYPES.contains(&name.as_str()) {
            return Err(CompileError::new(
                format!("`{name}` is a type, not a name to bind: to check the type write `x: {name}` (in a map, `{{key: (x: {name})}}`; in a struct or a pattern, `Ok((x: {name}))`)"),
                span,
            ));
        }
        Ok(Pattern::Name(name, span))
    }

    /// The end of a range pattern: a number, or a constant (`1..MAX`).
    fn range_bound(&mut self) -> Result<Expr> {
        if let Tok::Ident(name) = self.peek().clone() {
            let span = self.advance().span;
            return self.const_path(name, span);
        }
        self.number_literal()
    }

    /// A constant in a pattern, after its first name: `READ`, `Files.READ`,
    /// `Shop.Files.READ` (a `Var`, or a `Field` of its module).
    fn const_path(&mut self, first: String, span: Span) -> Result<Expr> {
        let mut parts = vec![first];
        while self.eat(&Tok::Dot) {
            parts.push(self.ident()?.0);
        }
        let last = parts.pop().expect("one name");
        if !const_name(&last) {
            return Err(CompileError::new(format!("`{last}` is no constant: a constant in a pattern is in capitals, as `Files.READ`"), span));
        }
        if parts.is_empty() {
            return Ok(Expr::new(ExprKind::Var(last), span));
        }
        Ok(Expr::new(ExprKind::Field(Box::new(Expr::new(ExprKind::Var(parts.join(".")), span)), last), span))
    }

    /// `5`, `-1.5`: a number literal in a pattern.
    fn number_literal(&mut self) -> Result<Expr> {
        let span = self.span();
        let neg = self.eat(&Tok::Minus);
        let lit = match self.peek().clone() {
            Tok::Int(n) => ExprKind::Int(n),
            Tok::Float(n) => ExprKind::Float(n),
            _ => return Err(self.unexpected("a number")),
        };
        let lspan = self.advance().span;
        let e = Expr::new(lit, lspan);
        Ok(if neg { Expr::new(ExprKind::Unary(UnOp::Neg, Box::new(e)), span) } else { e })
    }

    /// `match (value) { pattern if guard -> result, pattern -> { ... } }`
    fn match_expr(&mut self) -> Result<Expr> {
        let span = self.expect(Tok::Match)?;
        if *self.peek() != Tok::LParen {
            return Err(CompileError::new("the value of `match` goes in parentheses: `match (x) { ... }`", self.span()));
        }
        // `match (a, b)` matches the tuple.
        let value = self.primary()?;
        if *self.peek() != Tok::LBrace {
            return Err(self.unexpected("`{` after `match (...)`: the parentheses hold the whole value, as in `match (a + b) { ... }`"));
        }
        self.advance();
        self.arms(value, span, false)
    }

    /// `receive { pattern -> ..., after 1000 -> ... }`: a `match` on the
    /// message (`ExprKind::Receive`), with an optional `after` arm last.
    fn receive_expr(&mut self) -> Result<Expr> {
        let span = self.advance().span;
        self.expect(Tok::LBrace)?;
        self.arms(Expr::new(ExprKind::Receive(None), span), span, true)
    }

    /// The arms of a `match` or `receive`, after its `{`.
    fn arms(&mut self, mut value: Expr, span: Span, receive: bool) -> Result<Expr> {
        let what = if receive { "receive" } else { "match" };
        let mut arms = Vec::new();
        while *self.peek() != Tok::RBrace {
            let aspan = self.span();
            // `after 1000 -> ...`; `after -> ...` binds a name `after`.
            let at_after =
                receive && self.word("after") && !matches!(self.tok_at(1), Some(Tok::Arrow | Tok::If | Tok::Comma) | None) && !self.word_at(1, "as");
            if at_after {
                self.advance();
                let time = self.expr_before_arrow()?;
                let aspan = time.span;
                value.kind = ExprKind::Receive(Some(Box::new(time)));
                self.expect(Tok::Arrow).map_err(|_| self.unexpected("`->` after the time of `after`"))?;
                let body = if self.at_block() { ArmBody::Block(self.block()?) } else { ArmBody::Expr(self.expr()?) };
                arms.push(MatchArm { pattern: Pattern::After(aspan), assignable: false, guard: None, body, span: aspan });
                self.eat(&Tok::Comma);
                if *self.peek() != Tok::RBrace {
                    return Err(self.unexpected("`}`: the `after` arm comes last"));
                }
                break;
            }
            let depth = self.depth();
            let before = std::mem::replace(&mut self.no_lambda, depth);
            let pattern = self.pattern();
            self.no_lambda = before;
            let pattern = pattern?;
            let guard = if self.eat(&Tok::If) { Some(self.expr_before_arrow()?) } else { None };
            self.expect(Tok::Arrow).map_err(|_| self.unexpected("`->` after the pattern of a `match` arm"))?;
            if self.at_block() {
                let body = self.block()?;
                arms.push(MatchArm { pattern, assignable: false, guard, body: ArmBody::Block(body), span: aspan });
                self.eat(&Tok::Comma);
            } else {
                let e = self.expr()?;
                arms.push(MatchArm { pattern, assignable: false, guard, body: ArmBody::Expr(e), span: aspan });
                if !self.eat(&Tok::Comma) {
                    break;
                }
            }
        }
        self.expect(Tok::RBrace).map_err(|_| self.unexpected(&format!("`,` or `}}` after a `{what}` arm")))?;
        if arms.is_empty() {
            return Err(CompileError::new(format!("a `{what}` needs at least one arm"), span));
        }
        Ok(Expr::new(ExprKind::Match(Box::new(value), arms), span))
    }

    /// The `(` of a head, with an error naming the right spelling.
    fn head_open(&mut self, word: &str) -> Result<()> {
        if self.eat(&Tok::LParen) {
            return Ok(());
        }
        let message = match word {
            "for" => "the head of `for` goes in parentheses: `for (const x in xs) { ... }` (or `for (let i = 0; i < 10; i++) { ... }`)".to_string(),
            _ if matches!(self.peek(), Tok::Let | Tok::Const) => {
                format!("the pattern of `{word}` goes in parentheses: `{word} (const (#ok, x) = value) {{ ... }}` (`let` instead of `const` makes the names assignable)")
            }
            _ => format!("the condition of `{word}` goes in parentheses: `{word} (x > 0) {{ ... }}`"),
        };
        Err(CompileError::new(message, self.span()))
    }

    /// The `)` of a head and the `{` after it.
    fn head_close(&mut self, word: &str) -> Result<()> {
        self.expect(Tok::RParen).map_err(|_| self.unexpected(&format!("`)` at the end of the head of `{word}`")))?;
        if *self.peek() != Tok::LBrace {
            return Err(self.unexpected(&format!("`{{` after `{word} (...)`: the parentheses hold the whole head, as in `{word} (a && b) {{ ... }}`")));
        }
        Ok(())
    }

    /// `const` or `let` before a pattern in a head.
    fn binding(&mut self) -> Option<Binding> {
        let b = match self.peek() {
            Tok::Const => Binding::Const,
            Tok::Let => Binding::Let,
            _ => return None,
        };
        self.advance();
        Some(b)
    }

    fn if_stmt(&mut self) -> Result<Stmt> {
        let span = self.expect(Tok::If)?;
        self.head_open("if")?;
        if let Some(binding) = self.binding() {
            // `if (const pattern = value) { ... } else ...`
            let pattern = self.pattern()?;
            self.expect(Tok::Assign).map_err(|_| self.unexpected("`=` after the pattern of `if (const ...)`"))?;
            let value = self.expr()?;
            self.head_close("if")?;
            let then_body = self.block()?;
            let else_body = self.else_part()?;
            return Ok(Stmt::IfLet { binding, pattern, value, then_body, else_body, span });
        }
        let cond = self.expr()?;
        self.head_close("if")?;
        let then_body = self.block()?;
        let else_body = self.else_part()?;
        Ok(Stmt::If { cond, then_body, else_body, fill: false, span })
    }

    /// `idle_timeout 600_000` after a supervisor's entry, if there.
    fn idle_timeout(&mut self) -> Result<Option<i64>> {
        if !self.word("idle_timeout") {
            return Ok(None);
        }
        let at = self.span();
        self.advance();
        let Tok::Int(ms) = self.peek().clone() else {
            return Err(self.unexpected("a number of milliseconds after `idle_timeout`, as in `idle_timeout 60_000`"));
        };
        self.advance();
        let ms: i64 = ms.replace('_', "").parse().map_err(|_| CompileError::new("too big", at))?;
        if ms <= 0 {
            return Err(CompileError::new("an `idle_timeout` is a number of milliseconds above 0", at));
        }
        Ok(Some(ms))
    }

    /// The segments of `bytes[...]` (after `bytes`), each value read by
    /// `value` (an expression or a pattern); literals become `lit(e)`.
    fn segments<T>(&mut self, pattern: bool, value: impl Fn(&mut Self) -> Result<T>, lit: impl Fn(Expr) -> T) -> Result<Vec<Segment<T>>> {
        self.advance();
        self.expect(Tok::LBracket)?;
        let mut segs = Vec::new();
        while *self.peek() != Tok::RBracket {
            let span = self.span();
            let seg = match self.peek().clone() {
                Tok::Ellipsis => {
                    self.advance();
                    Segment { kind: SegKind::Rest, value: value(self)?, span }
                }
                Tok::Int(n) => {
                    self.advance();
                    Segment { kind: SegKind::Byte, value: lit(Expr::new(ExprKind::Int(n), span)), span }
                }
                Tok::Str(text) => {
                    self.advance();
                    Segment { kind: SegKind::Text, value: lit(Expr::new(ExprKind::Str(text), span)), span }
                }
                Tok::Ident(name) if self.tok_at(1) == Some(&Tok::LParen) => {
                    if let Some(SegKind::Int { bits, little: true, .. }) = segment_kind(&name) {
                        if bits % 8 != 0 {
                            return Err(CompileError::new(format!("`{name}`: little-endian takes whole bytes (8, 16, 24, ... bits)"), span));
                        }
                    }
                    let kind = segment_kind(&name).ok_or_else(|| {
                        CompileError::new(
                            format!("`{name}` is no segment of `bytes[...]`: write `u8(x)`, `i16(x)`, `u32le(x)`, `f64(x)`, `bytes(x, n)`, a byte (`0x89`), a string or `...rest`"),
                            span,
                        )
                    })?;
                    self.advance();
                    self.advance();
                    let v = value(self)?;
                    let kind = match kind {
                        SegKind::Bytes(_) if self.eat(&Tok::Comma) => SegKind::Bytes(Some(self.expr()?)),
                        SegKind::Bytes(_) if pattern => {
                            return Err(CompileError::new("in a pattern, `bytes(x, n)` says how many bytes: `bytes(body, 4)`; `...rest` takes the rest", span))
                        }
                        k => k,
                    };
                    self.expect(Tok::RParen)?;
                    Segment { kind, value: v, span }
                }
                Tok::Template(_) => return Err(CompileError::new("a string in `bytes[...]` cannot hold `${...}`: build the text first and add it with `...String.to_bytes(text)`", span)),
                _ => return Err(self.unexpected("a segment: `u8(x)`, `u16(x)`, `bytes(x, n)`, a byte, a string or `...rest`")),
            };
            segs.push(seg);
            if !self.eat(&Tok::Comma) {
                break;
            }
        }
        self.expect(Tok::RBracket)?;
        Ok(segs)
    }

    /// `while (cond) { ... }` or `while (const pattern = value) { ... }`.
    fn while_stmt(&mut self, label: Option<String>) -> Result<Stmt> {
        let span = self.expect(Tok::While)?;
        self.head_open("while")?;
        let (binding, pattern) = match self.binding() {
            Some(b) => {
                let p = self.pattern()?;
                self.expect(Tok::Assign).map_err(|_| self.unexpected("`=` after the pattern of `while (const ...)`"))?;
                (b, Some(p))
            }
            None => (Binding::Pattern, None),
        };
        let cond = self.expr()?;
        self.head_close("while")?;
        let body = self.block()?;
        self.eat(&Tok::Semi);
        Ok(Stmt::While { label, binding, pattern, cond, body, init: Vec::new(), step: Vec::new(), span })
    }

    /// `else { ... }`, `else if (...)` or `else if (const ...)` (a block
    /// holding that statement), or nothing.
    fn else_part(&mut self) -> Result<Option<Vec<Stmt>>> {
        if !self.eat(&Tok::Else) {
            return Ok(None);
        }
        if *self.peek() == Tok::If {
            Ok(Some(vec![self.if_stmt()?]))
        } else {
            Ok(Some(self.block()?))
        }
    }

    /// An expression: `c ? a : b` (the loosest, right-associative), or a
    /// binary one.
    pub fn expr(&mut self) -> Result<Expr> {
        let cond = self.binary(0)?;
        if *self.peek() != Tok::Question || !self.cond_try()? {
            return Ok(cond);
        }
        let at = self.pos;
        let Some(Ok((yes, no, end))) = self.cond_memo.remove(&at) else { unreachable!() };
        if matches!(cond.kind, ExprKind::Raise(_)) {
            return Err(CompileError::new("`raise` takes a conditional only in parentheses: `raise (c ? \"a\" : \"b\")`", cond.span));
        }
        self.pos = end;
        let span = cond.span;
        Ok(Expr::new(ExprKind::Cond(Box::new(cond), Box::new(yes), Box::new(no)), span))
    }

    /// At a `?`: whether a conditional's `? a : b` reads from here (tried
    /// once per position, then remembered). When it does not but its `:`
    /// was reached, the conditional was meant: its error.
    fn cond_try(&mut self) -> Result<bool> {
        let at = self.pos;
        if !self.cond_memo.contains_key(&at) {
            let r = self.read_cond();
            self.pos = at;
            self.cond_memo.insert(at, r);
        }
        match &self.cond_memo[&at] {
            Ok(_) => Ok(true),
            Err((e, true)) => Err(e.clone()),
            Err((_, false)) => Ok(false),
        }
    }

    fn read_cond(&mut self) -> CondTry {
        self.advance(); // ?
        // `c ? :big : :small`, written as atoms were.
        if self.old_atom_at() {
            return Err((self.old_atom(), true));
        }
        // A value right after the `?` cannot follow `value?`: the
        // conditional was meant, and its error is the one to report.
        let meant = match self.peek() {
            Tok::Int(_) | Tok::Float(_) | Tok::Str(_) | Tok::Template(_) | Tok::Sql(_) | Tok::Html(_) | Tok::Unchecked | Tok::Atom(_) | Tok::True | Tok::False | Tok::Bang => true,
            Tok::Ident(w) => w != "as",
            _ => false,
        };
        let yes = self.expr().map_err(|e| (e, meant))?;
        if *self.peek() != Tok::Colon {
            return Err((self.unexpected("`:` (between the two values of `c ? a : b`)"), meant));
        }
        self.advance();
        let no = self.expr().map_err(|e| (e, true))?;
        Ok((yes, no, self.pos))
    }

    /// The binary operator that starts here, its precedence, and how many
    /// tokens it takes: `<<` and `>>` are two `<` or `>` with nothing between
    /// them (one token would break `list<list<int>>`), and `<<=` / `>>=` a
    /// `<` before `<=` (the assignment forms, see [`Self::compound_at`]).
    fn binop_here(&self) -> Option<(BinOp, u8, usize)> {
        let shift = |op: BinOp, pair: &[Tok]| {
            let (Some(a), Some(b)) = (self.tokens.get(self.pos), self.tokens.get(self.pos + 1)) else { return None };
            (pair.contains(&b.tok) && b.span.line == a.span.line && b.span.col == a.span.col + 1).then_some((op, 10, 2))
        };
        Some(match self.peek() {
            Tok::OrOr => (BinOp::Or, 1, 1),
            Tok::AndAnd => (BinOp::And, 2, 1),
            Tok::EqEq => (BinOp::Eq, 3, 1),
            Tok::NotEq => (BinOp::Ne, 3, 1),
            Tok::Lt => shift(BinOp::Shl, &[Tok::Lt, Tok::Le]).unwrap_or((BinOp::Lt, 4, 1)),
            Tok::Le => (BinOp::Le, 4, 1),
            Tok::Gt => shift(BinOp::Shr, &[Tok::Gt, Tok::Ge]).unwrap_or((BinOp::Gt, 4, 1)),
            Tok::Ge => (BinOp::Ge, 4, 1),
            Tok::Pipe => (BinOp::BitOr, 7, 1),
            Tok::Caret => (BinOp::BitXor, 8, 1),
            Tok::Amp => (BinOp::BitAnd, 9, 1),
            Tok::Plus => (BinOp::Add, 11, 1),
            Tok::Minus => (BinOp::Sub, 11, 1),
            Tok::Star => (BinOp::Mul, 12, 1),
            Tok::Slash => (BinOp::Div, 12, 1),
            Tok::Percent => (BinOp::Rem, 12, 1),
            _ => return None,
        })
    }

    /// `|>` binds looser than the bit operators (`|` 7, `^` 8, `&` 9,
    /// `<< >>` 10) and `+`, and tighter than `??`.
    const PIPE_PREC: u8 = 6;
    /// `??` binds tighter than comparisons.
    const DEFAULT_PREC: u8 = 5;

    /// The error of a `user.age += 1` or `n++` used as a value. (Apart from
    /// [`Self::binary`], whose calls nest deeply: it keeps that one's frame small.)
    fn compound_value(&self, lhs: &Expr, takes: bool, op: BinOp) -> CompileError {
        fn show(e: &Expr) -> Option<String> {
            match &e.kind {
                ExprKind::Var(n) => Some(n.clone()),
                ExprKind::Field(b, f) => Some(format!("{}.{f}", show(b)?)),
                ExprKind::Index(b, _) => Some(format!("{}[...]", show(b)?)),
                _ => None,
            }
        }
        let shown = show(lhs).unwrap_or_else(|| "x".to_string());
        let (form, example) = match (takes, op) {
            (true, _) => (format!("`{op}=`"), format!("`{shown} {op}= ...;`")),
            (false, BinOp::Add) => (format!("`{shown}++`"), format!("`{shown}++;`")),
            (false, _) => (format!("`{shown}--`"), format!("`{shown}--;`")),
        };
        CompileError::new(
            format!("{form} gives no value: write it as a statement of its own, {example}, and use `{shown}` after it"),
            self.span(),
        )
    }

    /// Precedence climbing; all binary operators but `??` are
    /// left-associative.
    fn binary(&mut self, min_prec: u8) -> Result<Expr> {
        let mut lhs = self.unary()?;
        loop {
            if *self.peek() == Tok::PipeGt && Self::PIPE_PREC >= min_prec {
                self.advance();
                let rhs = self.binary(Self::PIPE_PREC + 1)?;
                let span = lhs.span;
                lhs = Expr::new(ExprKind::Pipe(Box::new(lhs), Box::new(rhs)), span);
                continue;
            }
            if *self.peek() == Tok::Default && Self::DEFAULT_PREC >= min_prec {
                // `user.email ??= "none";`: an assignment statement.
                if self.assign_at == Some(lhs.span) && self.fill_at(0) {
                    break;
                }
                lhs = self.default_expr(lhs)?;
                continue;
            }
            let Some((op, prec, len)) = self.binop_here() else { break };
            if prec < min_prec {
                break;
            }
            if let Some((_, takes)) = self.compound_at(0) {
                // `user.age += 1;`: an assignment statement.
                if matches!(lhs.kind, ExprKind::Field(..) | ExprKind::Index(..) | ExprKind::Unchecked(..)) && self.assign_at == Some(lhs.span) {
                    break;
                }
                return Err(self.compound_value(&lhs, takes, op));
            }
            for _ in 0..len {
                self.advance();
            }
            let rhs = self.binary(prec + 1)?;
            let span = lhs.span;
            lhs = Expr::new(ExprKind::Binary(op, Box::new(lhs), Box::new(rhs)), span);
        }
        Ok(lhs)
    }

    /// `a ?? b`, at the `??`. Its right side is one operand or another `??`:
    /// `count ?? 0 + 1` could be meant both ways.
    fn default_expr(&mut self, lhs: Expr) -> Result<Expr> {
        let at = self.advance().span;
        match self.peek() {
            Tok::Assign => {
                let x = lhs.written().unwrap_or_else(|| "x".to_string());
                return Err(CompileError::new(format!("`??=` gives no value: write it as a statement of its own, `{x} ??= ...;`, and use `{x}` after it"), at));
            }
            Tok::Return => {
                return Err(CompileError::new(
                    "the right side of `??` is a value (or `raise \"...\"`): to leave the function, write `let Ok(x) = ... else { return ...; };`",
                    self.span(),
                ))
            }
            Tok::Semi | Tok::Comma | Tok::Colon | Tok::RParen | Tok::RBracket | Tok::RBrace | Tok::Dot | Tok::Question | Tok::Default | Tok::PipeGt | Tok::Eof => {
                let x = lhs.written().unwrap_or_else(|| "f()".to_string());
                return Err(CompileError::new(format!("`??` needs a value after it, the one to use when there is none on its left: `{x} ?? 0` (to unwrap twice, write `({x}?)?`)"), at));
            }
            _ => {}
        }
        let mut rhs = self.unary()?;
        if *self.peek() == Tok::Default {
            rhs = self.default_expr(rhs)?;
        }
        let (op, len) = match self.binop_here() {
            _ if *self.peek() == Tok::PipeGt => ("|>".to_string(), 1),
            Some((op, prec, len)) if prec > Self::DEFAULT_PREC && self.compound_at(0).is_none() => (op.to_string(), len),
            _ => {
                let span = lhs.span;
                return Ok(Expr::new(ExprKind::Default(Box::new(lhs), Box::new(rhs)), span));
            }
        };
        let after = self.span();
        for _ in 0..len {
            self.advance();
        }
        let last = self.unary().ok().and_then(|e| e.written());
        let (a, b, c) = match (lhs.written(), rhs.written(), last) {
            (Some(a), Some(b), Some(c)) => (a, b, c),
            _ => ("a".to_string(), "b".to_string(), if op == "|>" { "f()" } else { "c" }.to_string()),
        };
        Err(CompileError::new(format!("`{op}` after `??` needs parentheses: write `({a} ?? {b}) {op} {c}` or `{a} ?? ({b} {op} {c})`"), after))
    }

    fn unary(&mut self) -> Result<Expr> {
        self.unary_with(true)
    }

    /// A unary expression; `?` after it only with `question`.
    fn unary_with(&mut self, question: bool) -> Result<Expr> {
        let span = self.span();
        // `try f(x)?` is `(try f(x))?`.
        if self.eat(&Tok::Try) {
            let inner = self.unary_with(false)?;
            let mut e = Expr::new(ExprKind::TryCatch(Box::new(inner)), span);
            while question && *self.peek() == Tok::Question && !self.cond_try()? {
                self.advance();
                e = Expr::new(ExprKind::Try(Box::new(e)), span);
            }
            return Ok(e);
        }
        // `raise "text"` (as a statement, or a `match` arm's value).
        if self.eat(&Tok::Raise) {
            let text = self.binary(0)?;
            return Ok(Expr::new(ExprKind::Raise(Box::new(text)), span));
        }
        if self.eat(&Tok::Minus) {
            let e = self.unary()?;
            return Ok(Expr::new(ExprKind::Unary(UnOp::Neg, Box::new(e)), span));
        }
        if self.eat(&Tok::Bang) {
            let e = self.unary()?;
            return Ok(Expr::new(ExprKind::Unary(UnOp::Not, Box::new(e)), span));
        }
        if self.eat(&Tok::Tilde) {
            let e = self.unary()?;
            return Ok(Expr::new(ExprKind::Unary(UnOp::BitNot, Box::new(e)), span));
        }
        if self.at_cast() {
            self.advance(); // (
            let ty = self.ty()?;
            self.expect(Tok::RParen)?;
            let e = self.unary()?;
            return Ok(Expr::new(ExprKind::Cast(ty, Box::new(e)), span));
        }
        let mut e = self.primary()?;
        // `m["key"]`, `m["a"]["b"]`, `m.key`, `f().a.b`
        loop {
            if self.eat(&Tok::LBracket) {
                let key = self.expr()?;
                self.expect(Tok::RBracket)?;
                e = Expr::new(ExprKind::Index(Box::new(e), Box::new(key)), span);
            } else if question && *self.peek() == Tok::Question {
                // `c ? a : b` first; otherwise `value?`.
                if self.cond_try()? {
                    return Ok(e);
                }
                self.advance();
                e = Expr::new(ExprKind::Try(Box::new(e)), span);
            } else if *self.peek() == Tok::Dot {
                self.advance();
                let mut try_it = false;
                let field = match self.peek().clone() {
                    t if t.keyword().is_some() => {
                        self.advance();
                        t.keyword().unwrap().to_string()
                    }
                    // `m.tea?`: the lexer keeps a `?` right after a name in the
                    // name; the postfix loop takes the `?`.
                    Tok::Ident(n) if n.ends_with('?') && self.tok_at(1) != Some(&Tok::LParen) => {
                        self.split_question();
                        self.advance();
                        try_it = true;
                        n.trim_end_matches('?').to_string()
                    }
                    _ => self.ident()?.0,
                };
                if !try_it && self.eat(&Tok::LParen) {
                    // `User("Ada").birthday()`: a function of the value's struct.
                    let args = self.args()?;
                    e = Expr::new(ExprKind::MethodCall(Box::new(e), field, args), span);
                    continue;
                }
                if !try_it && *self.peek() == Tok::Lt && self.type_args_at(self.pos).is_some() {
                    let types = self.type_args()?;
                    self.expect(Tok::LParen)?;
                    let args = self.args()?;
                    let call = Expr::new(ExprKind::MethodCall(Box::new(e), field, args), span);
                    e = Expr::new(ExprKind::TypeArgs(Box::new(call), types), span);
                    continue;
                }
                e = Expr::new(ExprKind::Field(Box::new(e), field), span);
            } else {
                return Ok(e);
            }
        }
    }

    /// `Name(` or `A.B.Name(`: a struct (or `pattern`) pattern starts `k`
    /// tokens ahead, as in `User(name)` or `Shapes.Circle(r)`.
    fn struct_pattern_at(&self, k: usize) -> bool {
        if !matches!(self.tok_at(k), Some(Tok::Ident(n)) if n.starts_with(|c: char| c.is_ascii_uppercase())) {
            return false;
        }
        let mut k = k + 1;
        while self.tok_at(k) == Some(&Tok::Dot) && matches!(self.tok_at(k + 1), Some(Tok::Ident(_))) {
            k += 2;
        }
        self.tok_at(k) == Some(&Tok::LParen)
    }

    /// Whether a lambda starts here: a name, or `(` ... `)`, followed by
    /// `->`, or by `:`
    /// and a return type.
    fn at_lambda(&self) -> bool {
        if self.no_lambda.is_some() && self.no_lambda == self.depth() {
            return false;
        }
        if matches!(self.peek(), Tok::Ident(_)) {
            return self.tok_at(1) == Some(&Tok::Arrow);
        }
        let mut depth = 0usize;
        let mut k = self.pos;
        while let Some(t) = self.tokens.get(k).map(|t| &t.tok) {
            match t {
                Tok::LParen | Tok::LBracket | Tok::LBrace => depth += 1,
                Tok::RParen | Tok::RBracket | Tok::RBrace => {
                    depth -= 1;
                    if depth == 0 {
                        return match self.tokens.get(k + 1).map(|t| &t.tok) {
                            Some(Tok::Arrow) => true,
                            // `(x): int -> ...`, but not `c ? (a) : b`.
                            Some(Tok::Colon) => {
                                let mut p = Parser::new(self.tokens[k + 2..].to_vec(), self.in_server);
                                p.ty_before_arrow(true).is_ok() && *p.peek() == Tok::Arrow
                            }
                            _ => false,
                        };
                    }
                }
                Tok::Eof => return false,
                _ => {}
            }
            k += 1;
        }
        false
    }

    /// `(x: int, y) -> x + y`, `(x): string -> { ... }`, `() -> ...`; one
    /// parameter without a type needs no parentheses: `x -> x + 1`.
    fn lambda(&mut self) -> Result<Expr> {
        let span = self.span();
        let mut params: Vec<(String, Option<Type>, Span)> = Vec::new();
        if *self.peek() != Tok::LParen {
            let (name, pspan) = self.ident()?;
            return self.lambda_body(vec![(name, None, pspan)], None, span);
        }
        self.advance();
        while *self.peek() != Tok::RParen {
            let (name, pspan) = self.ident().map_err(|_| self.unexpected("a parameter name"))?;
            if params.iter().any(|(n, _, _)| *n == name) {
                return Err(CompileError::new(format!("duplicate parameter `{name}`"), pspan));
            }
            let ty = if self.eat(&Tok::Colon) { Some(self.ty()?) } else { None };
            if ty == Some(Type::Void) {
                return Err(CompileError::new(format!("parameter `{name}` cannot have type `void`"), pspan));
            }
            if *self.peek() == Tok::Assign {
                return Err(CompileError::new("a lambda's parameters have no defaults: only named functions have them", self.span()));
            }
            params.push((name, ty, pspan));
            if !self.eat(&Tok::Comma) {
                break;
            }
        }
        self.expect(Tok::RParen)?;
        let ret = if self.eat(&Tok::Colon) { Some(self.ty_before_arrow(true)?) } else { None };
        self.lambda_body(params, ret, span)
    }

    /// From a lambda's `->` on.
    fn lambda_body(&mut self, params: Vec<(String, Option<Type>, Span)>, ret: Option<Type>, span: Span) -> Result<Expr> {
        self.expect(Tok::Arrow).map_err(|_| self.unexpected("`->` after the parameters of a lambda"))?;
        let (body, expr_body) = if self.at_block() {
            (self.block()?, false)
        } else {
            let e = self.expr()?;
            let espan = e.span;
            (vec![Stmt::Return { value: Some(e), span: espan }], true)
        };
        Ok(Expr::new(ExprKind::Lambda(Box::new(Lambda { params, ret, body, expr_body })), span))
    }

    /// `(` type-name `)`: the start of a cast.
    fn at_cast(&self) -> bool {
        let tok = |k: usize| self.tokens.get(self.pos + k).map(|t| &t.tok);
        matches!(tok(0), Some(Tok::LParen))
            && matches!(tok(1), Some(Tok::Ident(t)) if matches!(t.as_str(), "int" | "int64" | "float" | "bool" | "void") || self.numbers.contains(t))
            && matches!(tok(2), Some(Tok::RParen))
            || self.at_struct_cast()
    }

    /// `(Decimal) x`, `(Shop.Money) x`, `(Box<int>) x`, `(string) x`: only
    /// before what cannot go on after a value in parentheses, so that
    /// `(LIMIT) - 5` stays a subtraction.
    fn at_struct_cast(&self) -> bool {
        let tok = |k: usize| self.tokens.get(self.pos + k).map(|t| &t.tok);
        let named = matches!(tok(1), Some(Tok::Ident(t)) if t == "string" || t.starts_with(|c: char| c.is_ascii_uppercase()));
        if !matches!(tok(0), Some(Tok::LParen)) || !named {
            return false;
        }
        let (mut k, mut depth) = (2, 0);
        loop {
            match tok(k) {
                Some(Tok::RParen) if depth == 0 => break,
                Some(Tok::Lt) => depth += 1,
                Some(Tok::Gt) if depth > 0 => depth -= 1,
                Some(Tok::Dot | Tok::Ident(_)) => {}
                Some(Tok::Comma) if depth > 0 => {}
                _ => return false,
            }
            k += 1;
        }
        match tok(k + 1) {
            Some(Tok::Ident(t)) => !matches!(t.as_str(), "in" | "is" | "as" | "when"),
            Some(Tok::Int(_) | Tok::Float(_) | Tok::Str(_) | Tok::LParen) => true,
            _ => false,
        }
    }

    /// Arguments after the opening `(`, through the closing `)`.
    fn args(&mut self) -> Result<Vec<Expr>> {
        let mut args = Vec::new();
        if *self.peek() != Tok::RParen {
            loop {
                // `age: 36`: a named argument (only a struct construction takes them).
                if let (Tok::Ident(name), Some(Tok::Colon)) = (self.peek().clone(), self.tok_at(1)) {
                    // `email: :none`, written as atoms were: a named argument, whose
                    // value then says how atoms are written.
                    let atom_value = matches!(self.tok_at(2), Some(Tok::Colon)) && matches!(self.tok_at(3), Some(Tok::Ident(_) | Tok::Str(_)));
                    if !matches!(self.tok_at(2), Some(Tok::Colon)) || atom_value {
                        let span = self.advance().span;
                        self.advance();
                        let value = self.expr()?;
                        args.push(Expr::new(ExprKind::NamedArg(name, Box::new(value)), span));
                        if !self.eat(&Tok::Comma) {
                            break;
                        }
                        continue;
                    }
                }
                let span = self.span();
                let any = self.eat(&Tok::Ellipsis);
                let value = self.expr()?;
                args.push(if any { Expr::new(ExprKind::NamedArg(SPREAD.into(), Box::new(value)), span) } else { value });
                if !self.eat(&Tok::Comma) {
                    break;
                }
            }
        }
        self.expect(Tok::RParen)?;
        Ok(args)
    }

    /// A map literal: `{}`, `{tea: 3, "x": 1, [k]: 2, coffee}`, with spreads
    /// `{...m, tea: 4, ...other}` (later entries win). Spreads become
    /// `MapUpdate` (entries onto a map) and `MapMerge` (map onto map).
    /// After `->`: whether a `{` starts a block rather than a map.
    /// It is a map when what follows `{` is `...`, a name or literal and
    /// `:` (`{items: {}}`, `{"tea": 1}`), `[key]:`, or a name and `,` or `}`
    /// (`{tea}`, `{tea, coffee}`). `{}` is an empty block.
    fn at_block(&self) -> bool {
        if *self.peek() != Tok::LBrace {
            return false;
        }
        let map = match self.tok_at(1) {
            Some(Tok::Ellipsis) => true,
            Some(Tok::Ident(_)) => matches!(self.tok_at(2), Some(Tok::Colon | Tok::Comma | Tok::RBrace)),
            // `{module: 1}`: a keyword as a key.
            // (Not `return #ok;`, `if`, `let` or `match`, which start statements.)
            Some(t) if t.keyword().is_some() && !matches!(t, Tok::Return | Tok::Let | Tok::If | Tok::Match) => self.tok_at(2) == Some(&Tok::Colon),
            Some(Tok::Str(_) | Tok::Int(_) | Tok::Float(_) | Tok::True | Tok::False) => self.tok_at(2) == Some(&Tok::Colon),
            // `{#tea: 1}`: an atom key.
            Some(Tok::Atom(_)) => self.tok_at(2) == Some(&Tok::Colon),
            // `{:tea: 1}`, written as atoms were: a map, whose key then says
            // how atoms are written.
            Some(Tok::Colon) => matches!(self.tok_at(2), Some(Tok::Ident(_))) && self.tok_at(3) == Some(&Tok::Colon),
            Some(Tok::LBracket) => {
                let mut depth = 0;
                let mut k = 1;
                loop {
                    match self.tok_at(k) {
                        Some(Tok::LBracket | Tok::LParen | Tok::LBrace) => depth += 1,
                        Some(Tok::RBracket | Tok::RParen | Tok::RBrace) => {
                            depth -= 1;
                            if depth == 0 {
                                break self.tok_at(k + 1) == Some(&Tok::Colon);
                            }
                        }
                        None | Some(Tok::Eof) => break false,
                        _ => {}
                    }
                    k += 1;
                }
            }
            _ => false,
        };
        !map
    }

    /// `for pattern in source (, pattern in source)* (if filter)?` and then
    /// `-> value` (`close` is `]`), `-> key: value` (`}`), or a block (a
    /// statement, `close` is `None`).
    /// A `for` statement: `for (const x in xs if c) { ... }` (an
    /// `ExprKind::For`), or `for (let i = 0; i < n; i++) { ... }` (a
    /// `Stmt::While` with `init` and `step`).
    fn for_stmt(&mut self, label: Option<String>, span: Span) -> Result<Stmt> {
        let at = self.expect(Tok::For)?;
        self.head_open("for")?;
        if *self.peek() == Tok::Semi {
            return Err(CompileError::new("a `for` of three parts needs all three, as in `for (let i = 0; i < 10; i++)`; for a loop without an end, write `while (true) { ... }`", self.span()));
        }
        let Some(binding) = self.binding() else {
            let shown = match self.peek() {
                Tok::Ident(n) => n.clone(),
                _ => "x".to_string(),
            };
            return Err(CompileError::new(
                format!("`for` declares its names with `const` (or `let`, to assign them in the body): `for (const {shown} in ...)`"),
                self.span(),
            ));
        };
        // `for (let i = 0; ...; ...)`
        if matches!(self.peek(), Tok::Ident(_)) && matches!(self.tok_at(1), Some(Tok::Assign | Tok::Colon)) && !self.word_at(1, "in") {
            let lspan = self.span();
            let (name, _) = self.ident()?;
            if binding == Binding::Const {
                return Err(CompileError::new(format!("the counter of `for (...; ...; ...)` changes, so it is declared with `let`: `for (let {name} = ...; ...)`"), lspan));
            }
            let ty = if self.eat(&Tok::Colon) { Some(self.ty()?) } else { None };
            self.expect(Tok::Assign)?;
            let value = self.expr()?;
            let missing = || "a `for` of three parts needs all three, as in `for (let i = 0; i < 10; i++)`; for a loop without an end, write `while (true) { ... }`";
            self.expect(Tok::Semi).map_err(|_| self.unexpected("`;` after the start of the counter: `for (let i = 0; i < 10; i++)`"))?;
            if matches!(self.peek(), Tok::Semi | Tok::RParen) {
                return Err(CompileError::new(missing(), self.span()));
            }
            let cond = self.expr()?;
            self.expect(Tok::Semi).map_err(|_| self.unexpected("`;` after the condition: `for (let i = 0; i < 10; i++)`"))?;
            if *self.peek() == Tok::RParen {
                return Err(CompileError::new(missing(), self.span()));
            }
            let sspan = self.span();
            let bad = || CompileError::new("the step of `for` assigns a variable, as in `i++`, `i += 2` or `i = i * 2`", sspan);
            if !matches!(self.peek(), Tok::Ident(_)) {
                return Err(bad());
            }
            let step = if self.tok_at(1) == Some(&Tok::Assign) || self.compound_at(1).is_some() {
                self.assignment()?
            } else {
                let saved = self.assign_at.replace(sspan);
                let target = self.expr();
                self.assign_at = saved;
                let target = target?;
                if *self.peek() != Tok::Assign && self.compound_at(0).is_none() {
                    return Err(bad());
                }
                self.assign_to(target, sspan)?
            };
            self.head_close("for")?;
            let body = self.block()?;
            self.eat(&Tok::Semi);
            let init = Stmt::Let { name, ty, value, constant: false, span: lspan };
            return Ok(Stmt::While { label, binding, pattern: None, cond, body, init: vec![init], step: vec![step], span });
        }
        let (sources, filter) = self.for_sources(true)?;
        self.head_close("for")?;
        let body = ForBody::Each(self.block()?);
        self.eat(&Tok::Semi);
        let expr = Expr::new(ExprKind::For(Box::new(For { label, binding, sources, filter, body })), at);
        Ok(Stmt::Expr { expr, span })
    }

    /// `x in xs, y in 1..9 if x != y`: the sources and the filter of a `for`
    /// or a comprehension, after its `const`/`let` (`head`) or `[`.
    fn for_sources(&mut self, head: bool) -> Result<(Vec<ForSource>, Option<Expr>)> {
        let mut sources = Vec::new();
        loop {
            let sspan = self.span();
            if matches!(self.peek(), Tok::Let | Tok::Const) {
                return Err(CompileError::new(
                    if head {
                        "one `const` or `let` covers all the sources: `for (const x in xs, y in ys)`"
                    } else {
                        "a comprehension declares its names without `const` or `let`: `[x in xs -> x * 2]`"
                    },
                    sspan,
                ));
            }
            let pattern = self.pattern()?;
            if !self.word("in") {
                let example = if head { "`for (const x in xs)`" } else { "`[x in xs -> x * 2]`" };
                return Err(self.unexpected(&format!("`in` after the pattern: {example}")));
            }
            self.advance();
            let from = if head { self.expr()? } else { self.expr_before_arrow()? };
            let to = if self.eat(&Tok::DotDot) { Some(if head { self.expr()? } else { self.expr_before_arrow()? }) } else { None };
            sources.push(ForSource { pattern, from, to, span: sspan });
            if !head {
                self.field_names.extend(crate::fields::names(&sources[sources.len() - 1..]));
            }
            if !self.eat(&Tok::Comma) {
                break;
            }
        }
        let filter = if self.eat(&Tok::If) { Some(if head { self.expr()? } else { self.expr_before_arrow()? }) } else { None };
        Ok((sources, filter))
    }

    /// Whether the `[` or `{` here starts a comprehension: a `->` before its
    /// closing bracket, outside other brackets.
    fn at_comprehension(&self) -> bool {
        let mut depth = 0usize;
        let mut k = self.pos + 1;
        let mut has_in = false;
        loop {
            match self.tokens.get(k).map(|t| &t.tok) {
                // `pattern in`: two names, or a bracket and a name, side by side.
                Some(Tok::Ident(n)) if n == "in" && depth == 0 && k > self.pos + 1 && !matches!(self.tokens[k - 1].tok, Tok::Comma) => has_in = true,
                None | Some(Tok::Eof) => return false,
                Some(Tok::LParen | Tok::LBracket | Tok::LBrace) => depth += 1,
                Some(Tok::RParen | Tok::RBracket | Tok::RBrace) if depth == 0 => return false,
                Some(Tok::RParen | Tok::RBracket | Tok::RBrace) => depth -= 1,
                Some(Tok::Arrow) if depth == 0 => return has_in,
                Some(Tok::Semi) => return false,
                _ => {}
            }
            k += 1;
        }
    }

    /// `[x in xs if c -> value]` or `{x in xs -> [key]: value}`, at its
    /// bracket.
    fn comprehension(&mut self) -> Result<Expr> {
        let span = self.span();
        let list = self.advance().tok == Tok::LBracket;
        let outer = self.field_names.len();
        let (sources, filter) = self.for_sources(false)?;
        let example = if list { "`[x in xs -> x * 2]`" } else { "`{(k, v) in m -> [k]: v * 2}`" };
        self.expect(Tok::Arrow).map_err(|_| self.unexpected(&format!("`->` and what the comprehension makes: {example}")))?;
        let body = if list {
            let value = self.expr()?;
            self.expect(Tok::RBracket).map_err(|_| self.unexpected("`]` after what the comprehension makes"))?;
            ForBody::List(value)
        } else {
            let k = map_key(self.key_or_expr()?)?;
            self.expect(Tok::Colon).map_err(|_| self.unexpected("`:` after the key: `{(k, v) in m -> [k]: v}`"))?;
            let value = self.expr()?;
            self.expect(Tok::RBrace).map_err(|_| self.unexpected("`}` after what the comprehension makes"))?;
            ForBody::Map(k, value)
        };
        self.field_names.truncate(outer);
        Ok(Expr::new(ExprKind::For(Box::new(For { label: None, binding: Binding::Pattern, sources, filter, body })), span))
    }

    /// `[for ...]` or `{for ...}`: written without `for` now.
    fn old_comprehension(&self) -> CompileError {
        let example = if self.tokens[self.pos].tok == Tok::LBracket { "`[x in xs if x > 0 -> x * 2]`" } else { "`{(k, v) in m -> [k]: v * 2}`" };
        CompileError::new(format!("a comprehension is written without `for`, with `->` before what it makes: {example}"), self.span())
    }

    fn brace(&mut self) -> Result<Expr> {
        if self.tok_at(1) == Some(&Tok::For) {
            return Err(self.old_comprehension());
        }
        if self.at_comprehension() {
            return self.comprehension();
        }
        enum Item {
            Pair(Expr, Expr),
            Spread(Expr),
        }
        let span = self.expect(Tok::LBrace)?;
        let mut items = Vec::new();
        while *self.peek() != Tok::RBrace {
            // `{m | k: v}` (not a bit or: a key in brackets would be one).
            if items.is_empty() && matches!(self.peek(), Tok::Ident(_)) && self.tok_at(1) == Some(&Tok::Pipe) {
                return Err(CompileError::new("a map update is written `{...m, key: value}`", span));
            }
            if self.eat(&Tok::Ellipsis) {
                items.push(Item::Spread(self.expr()?));
            } else {
                let k = self.key_or_expr()?;
                match (&k.kind, self.peek()) {
                    // `{tea}` is `{tea: tea}`. The key gets the value's span, which is
                    // how error messages recognize the shorthand.
                    (ExprKind::Var(name), Tok::Comma | Tok::RBrace) => {
                        items.push(Item::Pair(Expr::new(ExprKind::Atom(name.clone()), k.span), k));
                    }
                    (_, Tok::Pipe) => {
                        return Err(CompileError::new("a map update is written `{...m, key: value}`", span));
                    }
                    (_, Tok::Comma | Tok::RBrace) => {
                        return Err(CompileError::new(
                            "tuples use parentheses, as in `(#ok, 5)`; braces are for maps: `{key: value}`",
                            span,
                        ));
                    }
                    _ => {
                        let k = map_key(k)?;
                        self.expect(Tok::Colon).map_err(|_| self.unexpected("`:` after a map key"))?;
                        items.push(Item::Pair(k, self.expr()?));
                    }
                }
            }
            if !self.eat(&Tok::Comma) {
                break;
            }
        }
        self.expect(Tok::RBrace).map_err(|_| self.unexpected("`,` or `}` in a map"))?;
        let mut acc: Option<Expr> = None;
        let mut pairs = Vec::new();
        let flush = |acc: Option<Expr>, pairs: &mut Vec<(Expr, Expr)>| -> Option<Expr> {
            if pairs.is_empty() {
                return acc;
            }
            let pairs = std::mem::take(pairs);
            Some(match acc {
                None => Expr::new(ExprKind::Map(pairs), span),
                Some(a) => Expr::new(ExprKind::MapUpdate(Box::new(a), pairs), span),
            })
        };
        for item in items {
            match item {
                Item::Pair(k, v) => pairs.push((k, v)),
                Item::Spread(e) => {
                    acc = Some(match flush(acc.take(), &mut pairs) {
                        None => e,
                        Some(a) => Expr::new(ExprKind::MapMerge(Box::new(a), Box::new(e)), span),
                    });
                }
            }
        }
        Ok(flush(acc, &mut pairs).unwrap_or_else(|| Expr::new(ExprKind::Map(Vec::new()), span)))
    }

    /// A keyword followed by `:` in a map is an atom key (`{module: 1}`);
    /// anything else is an expression.
    fn key_or_expr(&mut self) -> Result<Expr> {
        let next_is_colon = matches!(self.tokens.get(self.pos + 1).map(|t| &t.tok), Some(Tok::Colon));
        if matches!(self.peek(), Tok::Template(_)) && next_is_colon {
            return Err(CompileError::new("a quoted map key cannot hold `${...}`: put the string in brackets, `{[\"a ${b}\"]: 1}`", self.span()));
        }
        if let (Some(k), true) = (self.peek().keyword(), next_is_colon) {
            let span = self.advance().span;
            return Ok(Expr::new(ExprKind::Atom(k.to_string()), span));
        }
        self.expr()
    }

    /// The key of an entry of a keyword list, `port:` (an atom) or `"x-id":`
    /// (a string), with its `:` taken; `None` when the next item is not one.
    fn keyword_key(&mut self) -> Result<Option<Expr>> {
        if self.tok_at(1) != Some(&Tok::Colon) {
            return Ok(None);
        }
        let span = self.span();
        let key = match self.peek().clone() {
            Tok::Ident(n) if n != "_" => ExprKind::Atom(n),
            Tok::Str(text) => ExprKind::Str(text),
            Tok::Template(_) => return Err(CompileError::new("a quoted key cannot hold `${...}`: put the string in brackets, `[[\"a ${b}\"]: 1]`", span)),
            t => match t.keyword() {
                Some(k) => ExprKind::Atom(k.to_string()),
                None => return Ok(None),
            },
        };
        self.advance();
        self.advance();
        Ok(Some(Expr::new(key, span)))
    }

    /// `run` in front of `tail` (`None`: nothing follows).
    fn cons(run: Vec<Expr>, tail: Option<Expr>, span: Span) -> Option<Expr> {
        match (run.is_empty(), tail) {
            (true, tail) => tail,
            (false, None) => Some(Expr::new(ExprKind::List(run), span)),
            (false, Some(t)) => Some(Expr::new(ExprKind::ListCons(run, Box::new(t)), span)),
        }
    }

    /// `unchecked sql"..."`, `unchecked m[key]` (kept out of `primary`, whose stack frame every
    /// level of a nested expression pays for).
    #[inline(never)]
    fn unchecked_sql(&mut self, span: Span) -> Result<Expr> {
        self.advance();
        if !matches!(self.peek(), Tok::Sql(_)) {
            // The value and the fields, keys and calls after it; `?` and
            // operators are outside.
            let e = self.unary_with(false)?;
            return Ok(Expr::new(ExprKind::Unchecked(Box::new(e), true), span));
        }
        let mut e = self.primary()?;
        if let ExprKind::Sql(lit) = &mut e.kind {
            lit.unchecked = true;
        }
        e.span = span;
        Ok(e)
    }

    /// `html"..."` (kept out of `primary` too).
    #[inline(never)]
    fn html(&mut self, parts: Vec<SqlPart>, span: Span) -> Result<Expr> {
        self.advance();
        let mut pieces = Vec::new();
        for part in parts {
            pieces.push(match part {
                SqlPart::Text(t, at) => HtmlPiece::Text(t, at),
                SqlPart::Code(tokens, at) => {
                    let mut inner = Parser::new(tokens, self.in_server);
                    let value = inner.expr()?;
                    if *inner.peek() != Tok::Eof {
                        return Err(inner.unexpected("`}` to end the value in `${...}`"));
                    }
                    HtmlPiece::Value { value, at, place: None }
                }
            });
        }
        Ok(Expr::new(ExprKind::Html(HtmlLit { pieces, checked: false }), span))
    }

    fn primary(&mut self) -> Result<Expr> {
        let span = self.span();
        if matches!(self.peek(), Tok::Ident(_)) && self.at_lambda() {
            return self.lambda();
        }
        if matches!(self.peek(), Tok::Ident(n) if n == "bytes") && self.tok_at(1) == Some(&Tok::LBracket) {
            let segs = self.segments(false, |p| p.expr(), |e| e)?;
            return Ok(Expr::new(ExprKind::Bytes(segs), span));
        }
        match self.peek().clone() {
            Tok::Int(s) => {
                self.advance();
                Ok(Expr::new(ExprKind::Int(s), span))
            }
            Tok::Float(s) => {
                self.advance();
                Ok(Expr::new(ExprKind::Float(s), span))
            }
            Tok::True => {
                self.advance();
                Ok(Expr::new(ExprKind::Bool(true), span))
            }
            Tok::False => {
                self.advance();
                Ok(Expr::new(ExprKind::Bool(false), span))
            }
            Tok::Str(s) => {
                self.advance();
                Ok(Expr::new(ExprKind::Str(s), span))
            }
            Tok::Regex(pattern, flags) => {
                self.advance();
                Ok(Expr::new(ExprKind::Regex(pattern, flags), span))
            }
            Tok::Unchecked => self.unchecked_sql(span),
            Tok::Html(parts) => self.html(parts, span),
            Tok::Sql(parts) => {
                self.advance();
                let mut pieces = Vec::new();
                for part in parts {
                    match part {
                        SqlPart::Text(t, at) => pieces.push(SqlPiece::Text(t, at)),
                        SqlPart::Code(tokens, at) => {
                            let mut inner = Parser::new(tokens, self.in_server);
                            let value = inner.expr()?;
                            if *inner.peek() != Tok::Eof {
                                return Err(inner.unexpected("`}` to end the value in `${...}`"));
                            }
                            pieces.push(SqlPiece::Value { value, at, merge: false, conv: None });
                        }
                    }
                }
                Ok(Expr::new(ExprKind::Sql(SqlLit { pieces, unchecked: false, checked: false, columns: None }), span))
            }
            Tok::Template(parts) => {
                self.advance();
                let mut pieces = Vec::new();
                for part in parts {
                    match part {
                        TemplatePart::Text(t) => pieces.push(TemplatePiece::Text(t)),
                        TemplatePart::Code(tokens) => {
                            let mut inner = Parser::new(tokens, self.in_server);
                            let e = inner.expr()?;
                            if *inner.peek() != Tok::Eof {
                                return Err(inner.unexpected("`}` to end the value in `${...}`"));
                            }
                            pieces.push(TemplatePiece::Value(e));
                        }
                    }
                }
                Ok(Expr::new(ExprKind::Template(pieces), span))
            }
            // Keywords make fine atom names too: `#true`, `#module`.
            Tok::Atom(name) => {
                self.advance();
                Ok(Expr::new(ExprKind::Atom(name), span))
            }
            Tok::Colon => Err(self.old_atom()),
            Tok::LBracket if self.tok_at(1) == Some(&Tok::For) => Err(self.old_comprehension()),
            Tok::LBracket if self.at_comprehension() => self.comprehension(),
            Tok::LBracket => {
                // `[a, b]`, with spreads: `[0, ...xs]` (cons cells, `xs` is not
                // copied), `[...xs, 4]`, `[...a, ...b]` (`++`).
                self.advance();
                let mut items: Vec<(bool, Expr)> = Vec::new();
                while *self.peek() != Tok::RBracket {
                    let spread = self.eat(&Tok::Ellipsis);
                    // `[port: 4000]` is `[(#port, 4000)]`.
                    if !spread {
                        if let Some(key) = self.keyword_key()? {
                            let value = self.expr()?;
                            let at = key.span;
                            items.push((false, Expr::new(ExprKind::Tuple(vec![key, value]), at)));
                            if !self.eat(&Tok::Comma) {
                                break;
                            }
                            continue;
                        }
                    }
                    let e = self.expr()?;
                    // `[[key]: value]`: a key computed as in a map.
                    let e = match e.kind {
                        ExprKind::List(mut key) if !spread && key.len() == 1 && *self.peek() == Tok::Colon => {
                            self.advance();
                            let value = self.expr()?;
                            Expr::new(ExprKind::Tuple(vec![key.pop().unwrap(), value]), e.span)
                        }
                        kind => Expr { kind, ..e },
                    };
                    items.push((spread, e));
                    if !self.eat(&Tok::Comma) {
                        break;
                    }
                }
                self.expect(Tok::RBracket)?;
                if !items.iter().any(|(s, _)| *s) {
                    return Ok(Expr::new(ExprKind::List(items.into_iter().map(|(_, e)| e).collect()), span));
                }
                // Built from the right: a run of plain items goes in front of what
                // follows as cons cells, a spread is appended with `++`.
                let mut acc: Option<Expr> = None;
                let mut run: Vec<Expr> = Vec::new();
                for (spread, e) in items.into_iter().rev() {
                    if !spread {
                        run.insert(0, e);
                        continue;
                    }
                    let rest = Self::cons(std::mem::take(&mut run), acc.take(), span);
                    acc = Some(match rest {
                        None => e,
                        Some(r) => Expr::new(ExprKind::ListConcat(Box::new(e), Box::new(r)), span),
                    });
                }
                Ok(Self::cons(run, acc, span).expect("a spread was seen"))
            }
            Tok::LBrace => self.brace(),
            Tok::Match => self.match_expr(),
            // `receive { ... }` and `spawn f(x)`: contextual words.
            Tok::Ident(name) if name == "_" => {
                self.advance();
                Ok(Expr::new(ExprKind::Placeholder, span))
            }
            Tok::Ident(name) if name == "receive" && self.tok_at(1) == Some(&Tok::LBrace) => self.receive_expr(),
            // `spawn { ... }`, `spawn receives Msg { ... }` (`spawn receives(x)`
            // calls a function `receives`).
            Tok::Ident(name)
                if (name == "spawn" || name == "spawn_link")
                    && (self.tok_at(1) == Some(&Tok::LBrace)
                        || (self.word_at(1, "receives") && self.spawn_type_at(2))) =>
            {
                let linked = name == "spawn_link";
                self.advance();
                let receives = if self.word("receives") {
                    self.advance();
                    Some(self.ty()?)
                } else {
                    None
                };
                let body = self.block()?;
                let lambda = Lambda { params: vec![], ret: Some(Type::Void), body, expr_body: false };
                Ok(Expr::new(ExprKind::SpawnBlock(receives, Box::new(lambda), linked), span))
            }
            Tok::Ident(name) if (name == "spawn" || name == "spawn_link") && matches!(self.tok_at(1), Some(Tok::Ident(_))) => {
                let word = name.clone();
                self.advance();
                let call = self.primary()?;
                if !matches!(call.kind, ExprKind::Call(..) | ExprKind::RemoteCall(..)) {
                    return Err(CompileError::new(format!("`{word}` takes a function call: `{word} counter(0)`"), call.span));
                }
                Ok(Expr::new(ExprKind::Spawn(Box::new(call), word == "spawn_link"), span))
            }
            // `user?`: the lexer keeps a `?` right after a name in the name.
            Tok::Ident(name) if name.ends_with('?') && !matches!(self.tok_at(1), Some(Tok::LParen | Tok::Dot)) => {
                self.split_question();
                self.advance();
                Ok(Expr::new(ExprKind::Var(name.trim_end_matches('?').to_string()), span))
            }
            Tok::Ident(name) => {
                self.advance();
                if *self.peek() == Tok::Dot {
                    // `Math.f(...)` or `System.Math.f(...)`: the last name is the
                    // function. Without `(`, `prices.tea` (`.tea` reads a map; the
                    // postfix loop in `unary` takes these).
                    let mut names = vec![name];
                    let mut k = self.pos;
                    let name_at = |k: usize| match self.tokens.get(k).map(|t| &t.tok) {
                        Some(Tok::Ident(n)) => Some(n.clone()),
                        Some(Tok::Match) => Some("match".to_string()),
                        _ => None,
                    };
                    while matches!(self.tokens.get(k).map(|t| &t.tok), Some(Tok::Dot)) && name_at(k + 1).is_some() {
                        names.push(name_at(k + 1).unwrap());
                        k += 2;
                    }
                    // `Counter.add.with(15)`: `with` is called on the function.
                    let upper = |n: &String| n.starts_with(|c: char| c.is_ascii_uppercase());
                    let with = names.len() > 2 && names.last().is_some_and(|n| n == "with") && upper(&names[0]) && !upper(&names[names.len() - 2]);
                    if with {
                        names.pop();
                    }
                    if !with && names.len() > 1 && matches!(self.tokens.get(k).map(|t| &t.tok), Some(Tok::LParen)) {
                        let mut module = names.swap_remove(0);
                        self.expect(Tok::Dot)?;
                        let (mut func, _) = self.function_name()?;
                        while self.eat(&Tok::Dot) {
                            module = format!("{module}.{func}");
                            func = self.function_name()?.0;
                        }
                        self.expect(Tok::LParen)?;
                        let args = self.args()?;
                        return Ok(Expr::new(ExprKind::RemoteCall(module, func, args), span));
                    }
                    // `Json.decode<User>(text)`.
                    if names.len() > 1 && matches!(self.tokens.get(k).map(|t| &t.tok), Some(Tok::Lt)) && self.type_args_at(k).is_some() {
                        let mut module = names.swap_remove(0);
                        self.expect(Tok::Dot)?;
                        let (mut func, _) = self.function_name()?;
                        while self.eat(&Tok::Dot) {
                            module = format!("{module}.{func}");
                            func = self.function_name()?.0;
                        }
                        let types = self.type_args()?;
                        self.expect(Tok::LParen)?;
                        let args = self.args()?;
                        let call = Expr::new(ExprKind::RemoteCall(module, func, args), span);
                        return Ok(Expr::new(ExprKind::TypeArgs(Box::new(call), types), span));
                    }
                    // `Shop.price` (an uppercase module name, no `(`): a
                    // function as a value; `System.Math.f` too.
                    if names.len() > 1 && names[0].starts_with(|c: char| c.is_ascii_uppercase()) {
                        for _ in 1..names.len() {
                            self.expect(Tok::Dot)?;
                            self.advance();
                        }
                        let func = names.pop().unwrap();
                        return Ok(Expr::new(ExprKind::FnRef(names.join("."), func), span));
                    }
                    Ok(Expr::new(ExprKind::Var(names.swap_remove(0)), span))
                } else if self.eat(&Tok::LParen) {
                    let args = self.args()?;
                    Ok(Expr::new(ExprKind::Call(name, args), span))
                } else if *self.peek() == Tok::Lt && self.type_args_at(self.pos).is_some() {
                    // `first<int>(xs)`.
                    let types = self.type_args()?;
                    self.expect(Tok::LParen)?;
                    let args = self.args()?;
                    let call = Expr::new(ExprKind::Call(name, args), span);
                    Ok(Expr::new(ExprKind::TypeArgs(Box::new(call), types), span))
                } else if self.word("as") && self.tok_at(1) == Some(&Tok::Const) {
                    self.advance();
                    self.advance();
                    Ok(Expr::new(ExprKind::AsConst(name), span))
                } else {
                    Ok(Expr::new(ExprKind::Var(name), span))
                }
            }
            Tok::LParen if self.at_lambda() => self.lambda(),
            Tok::LParen => {
                // `(e)` groups; a comma makes a tuple: `(a, b)`, `(a,)`.
                self.advance();
                if *self.peek() == Tok::RParen {
                    return Err(CompileError::new("there is no empty tuple", span));
                }
                let e = self.expr()?;
                if !self.eat(&Tok::Comma) {
                    self.expect(Tok::RParen)?;
                    return Ok(e);
                }
                let mut items = vec![e];
                while *self.peek() != Tok::RParen {
                    items.push(self.expr()?);
                    if !self.eat(&Tok::Comma) {
                        break;
                    }
                }
                self.expect(Tok::RParen)?;
                Ok(Expr::new(ExprKind::Tuple(items), span))
            }
            _ => Err(self.unexpected("an expression")),
        }
    }
}

/// A map key as written before `:`: a bare name is an atom (`{tea: 3}` is
/// `{#tea: 3}`), `[expr]` is the value of `expr` (`{[tea]: 3}`), literals stay.
fn map_key(e: Expr) -> Result<Expr> {
    let span = e.span;
    match e.kind {
        ExprKind::Var(name) => Ok(Expr::new(ExprKind::Atom(name), span)),
        ExprKind::List(mut items) if items.len() == 1 => Ok(items.pop().unwrap()),
        ExprKind::Atom(_) | ExprKind::Str(_) | ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Bool(_) => Ok(e),
        ExprKind::Unary(UnOp::Neg, ref inner) if matches!(inner.kind, ExprKind::Int(_) | ExprKind::Float(_)) => Ok(e),
        _ => Err(CompileError::new(
            "a map key is a name (an atom: `{tea: 3}`), a literal (`{\"tea\": 3}`, `{1: 3}`) \
             or an expression in brackets (`{[key]: 3}`, `{[[1, 2]]: 3}` for a list)",
            span,
        )),
    }
}

/// The kind of a segment of `bytes[...]` by its name: `u8`, `i32le`,
/// `f64`, `bytes`.
fn segment_kind(name: &str) -> Option<SegKind> {
    if name == "bytes" {
        return Some(SegKind::Bytes(None));
    }
    let (base, little) = match name.strip_suffix("le") {
        Some(b) => (b, true),
        None => (name, false),
    };
    let (first, digits) = base.split_at(1.min(base.len()));
    let bits: u32 = digits.parse().ok().filter(|b| *b > 0 && digits.chars().all(|c| c.is_ascii_digit()) && !digits.starts_with('0'))?;
    match first {
        "u" | "i" => Some(SegKind::Int { signed: first == "i", bits, little }),
        "f" if bits == 32 || bits == 64 => Some(SegKind::Float { bits, little }),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lexer::lex;

    fn parse_expr(src: &str) -> Expr {
        let mut p = Parser::new(lex(src).unwrap(), false);
        p.expr().unwrap()
    }

    #[test]
    fn parses_conditionals() {
        let cases = [
            ("n > 100 ? #big : #small", "((n > 100) ? #big : #small)"),
            // Right-associative, below `||`.
            ("a ? x : b ? y : z", "(a ? x : (b ? y : z))"),
            ("a || b ? 1 : 2", "((a || b) ? 1 : 2)"),
            ("a ? b ? 1 : 2 : 3", "(a ? (b ? 1 : 2) : 3)"),
            ("1 + (c ? 2 : 3)", "(1 + (c ? 2 : 3))"),
            // Whitespace around `?` has no meaning: a conditional when one
            // reads, otherwise the postfix `?`.
            ("f(x)? -1 : 2", "(f(x) ? (-1) : 2)"),
            ("f(x)? - 1", "(f(x)? - 1)"),
            ("f(x)? > 0 ? 1 : 2", "((f(x)? > 0) ? 1 : 2)"),
            ("user?", "user?"),
            ("user? 1 : 2", "(user ? 1 : 2)"),
            ("user?1:2", "(user ? 1 : 2)"),
            ("m.tea? + 1", "(m.tea? + 1)"),
            ("empty?(xs) ? 1 : 2", "(empty?(xs) ? 1 : 2)"),
            ("try f(x)? ? 1 : 2", "(try f(x)? ? 1 : 2)"),
            ("c ? (a) : (b)", "(c ? a : b)"),
            ("c ? {} : {\"a\": 1}", "(c ? %{} : %{\"a\" => 1})"),
            ("\"${c ? \"y\" : \"n\"}\"", "${(c ? \"y\" : \"n\")}"),
        ];
        for (src, want) in cases {
            let got = show(&parse_expr(src));
            assert_eq!(got, want, "{src}");
        }
        // A lambda's body takes the whole conditional.
        let e = parse_expr("(x) -> x > 0 ? 1 : 2");
        let ExprKind::Lambda(l) = &e.kind else { panic!() };
        assert!(matches!(&l.body[0], Stmt::Return { value: Some(Expr { kind: ExprKind::Cond(..), .. }), .. }), "{:?}", l.body);
        // Deeply nested tries stay linear.
        let deep = (0..40).map(|i| format!("c{i}? ")).collect::<String>() + "x";
        let mut p = Parser::new(lex(&deep).unwrap(), false);
        assert!(p.expr().is_err());
        let chain = (0..40).map(|i| format!("c{i} ? {i} : ")).collect::<String>() + "0";
        parse_expr(&chain);
        // Errors.
        for (src, want) in [
            ("let a = c ? 1;", "expected `:` (between the two values of `c ? a : b`), found `;`"),
            ("let a = c ? 1 2;", "expected `:` (between the two values of `c ? a : b`), found number `2`"),
            ("c ? 1 : 2;", "for statements, write `if (c) { ... } else { ... }`"),
            ("raise c ? \"a\" : \"b\";", "`raise (c ? \"a\" : \"b\")`"),
        ] {
            let mut p = Parser::new(lex(src).unwrap(), false);
            let err = p.stmt().unwrap_err().message;
            assert!(err.contains(want), "{src}: {err}");
        }
    }

    #[test]
    fn parses_templates() {
        assert_eq!(show(&parse_expr(r#""a ${n + 1} b ${f(x)?}""#)), "a ${(n + 1)} b ${f(x)?}");
        let e = parse_expr(r#""${"in${x}"}""#);
        let ExprKind::Template(pieces) = &e.kind else { panic!() };
        assert!(matches!(&pieces[0], TemplatePiece::Value(Expr { kind: ExprKind::Template(_), .. })));
    }

    #[test]
    fn parses_sql_literals() {
        let e = parse_expr("sql\"select ${n + 1} from t\n${order}\"");
        assert_eq!(show(&e), "sql\"select ${(n + 1)} from t\n${order}\"");
        let ExprKind::Sql(lit) = &e.kind else { panic!() };
        assert!(!lit.checked);
        assert!(matches!(&lit.pieces[..], [SqlPiece::Text(..), SqlPiece::Value { .. }, SqlPiece::Text(..), SqlPiece::Value { .. }]));
        // Which values are merged queries is up to the type checker.
        assert!(lit.pieces.iter().all(|p| !matches!(p, SqlPiece::Value { merge: true, .. })));
        // It starts an expression, as after `return` or a pipe.
        let m = parse(lex("module M { function f(): Sql { return sql\"select 1\" |> g; } }").unwrap()).unwrap();
        assert!(matches!(&m.functions[0].body[0], Stmt::Return { value: Some(Expr { kind: ExprKind::Pipe(..), .. }), .. }));
        let err = parse(lex("module M { function f(q: Sql): int { return match (q) { sql\"x\" -> 1, _ -> 2 }; } }").unwrap()).unwrap_err();
        assert!(err.message.contains("a `sql\"...\"` query is not a pattern"), "{}", err.message);
        // `unchecked sql"..."`: not checked against the schema.
        let e = parse_expr("c ? unchecked sql\"set ${x}\" : sql\"\"");
        assert_eq!(show(&e), "(c ? unchecked sql\"set ${x}\" : sql\"\")");
        let ExprKind::Cond(_, yes, no) = &e.kind else { panic!("{e:?}") };
        assert!(matches!(&yes.kind, ExprKind::Sql(SqlLit { unchecked: true, .. })) && matches!(&no.kind, ExprKind::Sql(SqlLit { unchecked: false, .. })));
        let err = parse(lex("module M { function f(): int { return unchecked; } }").unwrap()).unwrap_err();
        assert!(err.message.contains("expected an expression"), "{}", err.message);
    }

    #[test]
    fn parses_bytes() {
        assert_eq!(show(&parse_expr("bytes[u8(a), 0x89, ...b]")), "bytes[a, 137, b]");
        let m = parse(lex("module M { function f(d: bytes): int { return match (d) { bytes[u16le(n), bytes(x, n), ..._] -> n, _ -> 0 }; } }").unwrap()).unwrap();
        let Stmt::Return { value: Some(e), .. } = &m.functions[0].body[0] else { panic!() };
        let ExprKind::Match(_, arms) = &e.kind else { panic!() };
        let Pattern::Bytes(segs, _) = &arms[0].pattern else { panic!() };
        assert!(matches!(segs[0].kind, SegKind::Int { signed: false, bits: 16, little: true }));
        assert!(matches!(&segs[1].kind, SegKind::Bytes(Some(Expr { kind: ExprKind::Var(n), .. })) if n == "n"));
        assert!(matches!(segs[2].kind, SegKind::Rest));
        // Outside `bytes[...]`, `bytes` is an ordinary name.
        assert_eq!(show(&parse_expr("bytes(1)")), "bytes(1)");
    }

    fn show(e: &Expr) -> String {
        match &e.kind {
            ExprKind::Int(s) | ExprKind::Float(s) | ExprKind::Var(s) => s.clone(),
            ExprKind::Bool(b) => b.to_string(),
            ExprKind::ToFloat(e) => format!("float({})", show(e)),
            ExprKind::Cast(t, e) => format!("(({t}) {})", show(e)),
            ExprKind::TypeArgs(e, ts) => format!("<{}>{}", ts.iter().map(|t| t.to_string()).collect::<Vec<_>>().join(", "), show(e)),
            ExprKind::IsType(e, t) => format!("is<{t}>({})", show(e)),
            ExprKind::Unary(UnOp::Neg, e) => format!("(-{})", show(e)),
            ExprKind::Unary(UnOp::Not, e) => format!("(!{})", show(e)),
            ExprKind::Unary(UnOp::BitNot, e) => format!("(~{})", show(e)),
            ExprKind::Binary(op, l, r) => format!("({} {op} {})", show(l), show(r)),
            ExprKind::Call(f, args) => {
                format!("{f}({})", args.iter().map(show).collect::<Vec<_>>().join(", "))
            }
            ExprKind::RemoteCall(m, f, args) => {
                format!("{m}.{f}({})", args.iter().map(show).collect::<Vec<_>>().join(", "))
            }
            ExprKind::ExternCall(c) => {
                format!("{}:{}({})", c.module, c.function, c.args.iter().map(show).collect::<Vec<_>>().join(", "))
            }
            ExprKind::Atom(a) => format!("#{a}"),
            ExprKind::Str(s) => format!("{s:?}"),
            ExprKind::Regex(p, f) => format!("r\"{p}\"{f}"),
            ExprKind::Html(lit) => format!("html({} parts)", lit.pieces.len()),
            ExprKind::Sql(lit) => format!(
                "{}sql\"{}\"",
                if lit.unchecked { "unchecked " } else { "" },
                lit.pieces
                    .iter()
                    .map(|p| match p {
                        SqlPiece::Text(t, _) => t.clone(),
                        SqlPiece::Value { value, .. } => format!("${{{}}}", show(value)),
                    })
                    .collect::<String>()
            ),
            ExprKind::List(items) => format!("[{}]", items.iter().map(show).collect::<Vec<_>>().join(", ")),
            ExprKind::Tuple(items) if items.len() == 1 => format!("({},)", show(&items[0])),
            ExprKind::Tuple(items) => format!("({})", items.iter().map(show).collect::<Vec<_>>().join(", ")),
            ExprKind::Map(entries) => format!("%{{{}}}", entries_str(entries)),
            ExprKind::MapUpdate(base, entries) => format!("%{{{} | {}}}", show(base), entries_str(entries)),
            ExprKind::MapMerge(a, b) => format!("merge({}, {})", show(a), show(b)),
            ExprKind::ListCons(h, t) => format!("[{} | {}]", h.iter().map(show).collect::<Vec<_>>().join(", "), show(t)),
            ExprKind::ListConcat(a, b) => format!("({} ++ {})", show(a), show(b)),
            ExprKind::Index(m, k) => format!("{}[{}]", show(m), show(k)),
            ExprKind::Field(m, f) => format!("{}.{f}", show(m)),
            ExprKind::Match(v, arms) => format!("match {} [{} arms]", show(v), arms.len()),
            ExprKind::For(f) => format!("for [{} sources]", f.sources.len()),
            ExprKind::AsConst(n) => format!("{n} as const"),
            ExprKind::Try(a) => format!("{}?", show(a)),
            ExprKind::TryCatch(a) => format!("try {}", show(a)),
            ExprKind::Unchecked(a, _) => format!("unchecked {}", show(a)),
            ExprKind::Raise(a) => format!("raise {}", show(a)),
            ExprKind::Bytes(segs) => format!("bytes[{}]", segs.iter().map(|s| show(&s.value)).collect::<Vec<_>>().join(", ")),
            ExprKind::Template(pieces) => pieces
                .iter()
                .map(|p| match p {
                    TemplatePiece::Text(t) => t.clone(),
                    TemplatePiece::Value(e) => format!("${{{}}}", show(e)),
                })
                .collect(),
            ExprKind::Receive(_) => "receive".to_string(),
            ExprKind::Spawn(a, linked) => format!("{} {}", if *linked { "spawn_link" } else { "spawn" }, show(a)),
            ExprKind::SpawnBlock(_, _, linked) => format!("{} {{ ... }}", if *linked { "spawn_link" } else { "spawn" }),
            ExprKind::Lambda(l) => format!("lambda/{}", l.params.len()),
            ExprKind::FnRef(m, f) => format!("{m}.{f}"),
            ExprKind::Apply(f, args) => format!("{}({})", show(f), args.iter().map(show).collect::<Vec<_>>().join(", ")),
            ExprKind::Pipe(a, b) => format!("({} |> {})", show(a), show(b)),
            ExprKind::Cond(c, a, b) => format!("({} ? {} : {})", show(c), show(a), show(b)),
            ExprKind::Default(a, b) => format!("({} ?? {})", show(a), show(b)),
            ExprKind::Placeholder => "_".into(),
            ExprKind::NamedArg(n, v) if n == SPREAD => format!("...{}", show(v)),
            ExprKind::NamedArg(n, v) => format!("{n}: {}", show(v)),
            ExprKind::MethodCall(r, f, args) => format!("{}.{f}({})", show(r), args.iter().map(show).collect::<Vec<_>>().join(", ")),
            ExprKind::StructLit(n, fields) => {
                format!("{n}{{{}}}", fields.iter().map(|(f, v)| format!("{f}: {}", show(v))).collect::<Vec<_>>().join(", "))
            }
            ExprKind::ServerCall(r, _, f, args, _) => format!("{}.{f}({})", show(r), args.iter().map(show).collect::<Vec<_>>().join(", ")),
            ExprKind::Typed(v, t) => format!("({}: {t})", show(v)),
            ExprKind::Provided(_) => "provided".to_string(),
            ExprKind::Provide(v, _) => format!("provide {{ {} }}", show(v)),
        }
    }

    fn entries_str(entries: &[(Expr, Expr)]) -> String {
        entries.iter().map(|(k, v)| format!("{} => {}", show(k), show(v))).collect::<Vec<_>>().join(", ")
    }

    #[test]
    fn tuples_and_maps() {
        assert_eq!(show(&parse_expr("(#ok, 5)")), "(#ok, 5)");
        assert_eq!(show(&parse_expr("(a,)")), "(a,)");
        assert_eq!(show(&parse_expr("(a)")), "a");
        assert_eq!(show(&parse_expr("((int) x, (1, 2),)")), "(((int) x), (1, 2))");
        for bad in ["{#ok, 5}", "{1}", "()", "{status, 5}", "{name, count + 1}"] {
            let mut p = Parser::new(lex(bad).unwrap(), false);
            let err = p.expr().unwrap_err().message;
            assert!(err.contains("tuple"), "{bad}: {err}");
        }
        assert_eq!(show(&parse_expr("{}")), "%{}");
        assert_eq!(show(&parse_expr("{tea: 3, #cake: 4, \"x\": 1, 2: 2, [k]: 5, [[1, 2]]: 6, -1: 7}")),
            "%{#tea => 3, #cake => 4, \"x\" => 1, 2 => 2, k => 5, [1, 2] => 6, (-1) => 7}");
        // No space after `:` is still a key and a value, not an atom.
        assert_eq!(show(&parse_expr("{tea:ok}")), "%{#tea => ok}");
        assert_eq!(show(&parse_expr("([tea], 3)")), "([tea], 3)");
        assert_eq!(show(&parse_expr("{tea}")), "%{#tea => tea}");
        assert_eq!(show(&parse_expr("{module: 1, if: 2, #let: 3, true: 4}")), "%{#module => 1, #if => 2, #let => 3, #true => 4}");
        assert_eq!(show(&parse_expr("m.module.if")), "m.module.if");
        assert_eq!(show(&parse_expr("{tea, coffee: 5, cake,}")), "%{#tea => tea, #coffee => 5, #cake => cake}");
        assert_eq!(show(&parse_expr("{...m, tea: 4,}")), "%{m | #tea => 4}");
        assert_eq!(show(&parse_expr("{...m}")), "m");
        assert_eq!(show(&parse_expr("[0, ...xs]")), "[0 | xs]");
        assert_eq!(show(&parse_expr("[...xs, 4]")), "(xs ++ [4])");
        assert_eq!(show(&parse_expr("[1, ...a, 2, 3, ...b, 4]")), "[1 | (a ++ [2, 3 | (b ++ [4])])]");
        assert_eq!(show(&parse_expr("[...a, ...b]")), "(a ++ b)");
        assert_eq!(show(&parse_expr("[...xs]")), "xs");
        let m3 = parse(lex("module M { function f() { let [a, (b, _), ...rest] = g(); let [x] = g(); let [..._] = g(); } }").unwrap()).unwrap();
        let Stmt::LetPattern { pattern: Pattern::List(items, Some(rest), _), .. } = &m3.functions[0].body[0] else { panic!() };
        assert_eq!(items.len(), 2);
        assert!(matches!(&**rest, Pattern::Name(n, _) if n == "rest"));
        assert!(parse(lex("module M { function f() { let [...a, b] = g(); } }").unwrap()).unwrap_err().message.contains("goes last"));
        assert_eq!(show(&parse_expr("{a: 1, ...m, b: 2, ...n}")), "merge(%{merge(%{#a => 1}, m) | #b => 2}, n)");
        let mut p = Parser::new(lex("{m | tea: 4}").unwrap(), false);
        assert!(p.expr().unwrap_err().message.contains("{...m, key: value}"));
        assert_eq!(show(&parse_expr("{a: {b: 1}}")), "%{#a => %{#b => 1}}");
        assert_eq!(show(&parse_expr("m[\"a\"][k].b.c + 1")), "(m[\"a\"][k].b.c + 1)");
        assert_eq!(show(&parse_expr("f().x")), "f().x");
        assert_eq!(show(&parse_expr("System.Math.f(1).y")), "System.Math.f(1).y");
        assert_eq!(show(&parse_expr("-m.x")), "(-m.x)");
        let mut p = Parser::new(lex("{f(): 1}").unwrap(), false);
        assert!(p.expr().unwrap_err().message.contains("map key"));
        // A dot call: a function of the value's struct (checked by the type checker).
        assert_eq!(show(&parse_expr("m[1].x(2)")), "m[1].x(2)");
        assert_eq!(show(&parse_expr("User(\"Ada\", age: 36)")), "User(\"Ada\", age: 36)");
        let m = parse(lex("module M { function f(t: (atom, map<string, list<int>>, (int, int))): (int,) { let (a, _, (b, c)) = t; return (1,); } }").unwrap()).unwrap();
        assert_eq!(m.functions[0].params[0].ty.to_string(), "(atom, map<string, list<int>>, (int, int))");
        assert_eq!(m.functions[0].ret.to_string(), "(int,)");
        let m2 = parse(lex("module M { function f() { let {tea, coffee: (a, _), \"x\": {y}, [k]: z, module: w} = g(); } }").unwrap()).unwrap();
        let Stmt::LetPattern { pattern, .. } = &m2.functions[0].body[0] else { panic!() };
        let names: Vec<&str> = pattern.names().into_iter().map(|(n, _)| n).collect();
        assert_eq!(names, ["tea", "a", "y", "z", "w"]);
        assert_eq!(pattern.keys().into_iter().map(show).collect::<Vec<_>>(), ["#tea", "#coffee", "\"x\"", "#y", "k", "#module"]);
        for bad in ["module M { function f(t: {atom, int}) { } }", "module M { function f(t: (int)) { } }", "module M { function f() { let {} = g(); } }"] {
            let err = parse(lex(bad).unwrap()).unwrap_err().message;
            assert!(err.contains("tuple") || err.contains("parentheses") || err.contains("map pattern"), "{bad}: {err}");
        }
        let Stmt::LetPattern { pattern: Pattern::Tuple(items, _), .. } = &m.functions[0].body[0] else { panic!() };
        assert_eq!(items[0].names()[0].0, "a");
        assert!(matches!(items[1], Pattern::Skip));
        assert!(matches!(&items[2], Pattern::Tuple(inner, _) if inner.len() == 2));
    }

    #[test]
    fn precedence_and_associativity() {
        assert_eq!(show(&parse_expr("1 + 2 * 3")), "(1 + (2 * 3))");
        assert_eq!(show(&parse_expr("a - b - c")), "((a - b) - c)");
        assert_eq!(show(&parse_expr("a < b && b < c || d")), "(((a < b) && (b < c)) || d)");
        assert_eq!(show(&parse_expr("-f(x, 1) * (2 + 3)")), "((-f(x, 1)) * (2 + 3))");
        assert_eq!(show(&parse_expr("Geometry.area(3.0, 4.5) + 1")), "(Geometry.area(3.0, 4.5) + 1)");
        assert_eq!(show(&parse_expr("(int) x * 2")), "(((int) x) * 2)");
        assert_eq!(show(&parse_expr("(int) (x / 2.0) + (y)")), "(((int) (x / 2.0)) + y)");
        assert_eq!(show(&parse_expr("-(float) -3")), "(-((float) (-3)))");
        assert_eq!(show(&parse_expr("xs |> f() |> g(_, 1) > 1 + 2")), "(((xs |> f()) |> g(_, 1)) > (1 + 2))");
        assert_eq!(show(&parse_expr("a + b |> f() == c")), "(((a + b) |> f()) == c)");
        // Bit operators: tighter than comparisons and `|>`, looser than `+`;
        // among them `<< >>`, then `&`, `^`, `|`.
        assert_eq!(show(&parse_expr("m & 4 != 0")), "((m & 4) != 0)");
        assert_eq!(show(&parse_expr("r << 16 | g << 8 | b")), "(((r << 16) | (g << 8)) | b)");
        assert_eq!(show(&parse_expr("a | b ^ c & d << 1 + 2")), "(a | (b ^ (c & (d << (1 + 2)))))");
        assert_eq!(show(&parse_expr("x >> 1 >> 2")), "((x >> 1) >> 2)");
        assert_eq!(show(&parse_expr("~x & -y")), "((~x) & (-y))");
        assert_eq!(show(&parse_expr("xs |> f() & 1 < 2")), "((xs |> (f() & 1)) < 2)");
        // `>>` is two `>` with nothing between; `> >` is not a shift, and a
        // call's type arguments keep theirs.
        assert!(Parser::new(lex("a > > b").unwrap(), false).expr().is_err());
        assert_eq!(show(&parse_expr("f<list<list<int>>>(x) >> 1")), "(<list<list<int>>>f(x) >> 1)");
        assert_eq!(show(&parse_expr("a < b << 2")), "(a < (b << 2))");
    }

    #[test]
    fn literals() {
        assert_eq!(show(&parse_expr(r#"[1, x + 2, #ok, #"a b", "hi"]"#)), r#"[1, (x + 2), #ok, #a b, "hi"]"#);
        assert_eq!(show(&parse_expr("[[], [1,],]")), "[[], [1]]");
        assert_eq!(show(&parse_expr("#ok == #true")), "(#ok == #true)");
    }

    #[test]
    fn externs_and_new_types() {
        let src = "extern module math { function sqrt(x: float): float; unchecked function pi(): float; }
                   module M { function f(xs: list<list<string>>, a: atom) { } }
                   extern elixir module String { function upcase(s: string): string; function noop(); }";
        let m = parse(lex(src).unwrap()).unwrap();
        assert_eq!(m.externs.len(), 2);
        assert_eq!(m.externs[0].name, "math");
        assert!(!m.externs[0].functions[0].unchecked && m.externs[0].functions[1].unchecked);
        assert_eq!(m.externs[1].beam_name(), "Elixir.String");
        assert_eq!(m.externs[1].functions[1].ret, Type::Void);
        assert_eq!(m.functions[0].params[0].ty.to_string(), "list<list<string>>");
        assert_eq!(m.functions[0].params[1].ty, Type::Atom);
        let m = parse(lex("extern module math as Math { } extern elixir module String as Str { } module M { }").unwrap()).unwrap();
        assert_eq!((m.externs[0].name.as_str(), m.externs[0].beam_name().as_str()), ("Math", "math"));
        assert_eq!((m.externs[1].name.as_str(), m.externs[1].beam_name().as_str()), ("Str", "Elixir.String"));
        let m = parse(lex("extern elixir module Date.Range as DateRange { } extern elixir module Enumerable.List { } module M { }").unwrap()).unwrap();
        assert_eq!((m.externs[0].name.as_str(), m.externs[0].beam_name().as_str()), ("DateRange", "Elixir.Date.Range"));
        assert_eq!((m.externs[1].name.as_str(), m.externs[1].beam_name().as_str()), ("List", "Elixir.Enumerable.List"));
        let m = parse(lex("extern module math { export unchecked function pi(): float; function e(): float; }").unwrap()).unwrap();
        assert!(m.is_extern_only());
        assert!(m.externs[0].functions[0].export && m.externs[0].functions[0].unchecked && !m.externs[0].functions[1].export);
        let err = parse(lex("extern module math { unchecked export function pi(): float; }").unwrap()).unwrap_err();
        assert!(err.message.contains("export unchecked function"), "{}", err.message);
        let m = parse(lex("extern elixir module Jason { export function encode! as encode(x: string): string; function decode(x: string): string; } module M { }").unwrap()).unwrap();
        let f = &m.externs[0].functions;
        assert_eq!((f[0].target.as_str(), f[0].name.as_str()), ("encode!", "encode"));
        assert_eq!((f[1].target.as_str(), f[1].name.as_str()), ("decode", "decode"));
        let err = parse(lex("extern elixir module Calendar.ISO { function leap_year?(y: int): bool; } module M { }").unwrap()).unwrap_err();
        assert!(err.message.contains("function leap_year? as is_leap_year(...)"), "{}", err.message);
        let err = parse(lex("module M { function f() { Jason.encode!(1); } }").unwrap()).unwrap_err();
        assert!(err.message.contains("only for the real name of an extern function"), "{}", err.message);
        // `!=` right after a name is still "not equal".
        parse(lex("module M { function f(a: int): bool { return a!=1; } }").unwrap()).unwrap();
        let m = parse(lex("namespace System.Text; use System; use Other.Deep; module Fmt { function f(): int { return Math.g() + System.Math.g(); } }").unwrap()).unwrap();
        assert_eq!((m.name.as_str(), m.short_name(), m.namespace.as_deref()), ("System.Text.Fmt", "Fmt", Some("System.Text")));
        assert_eq!(m.uses.iter().map(|u| u.path.as_str()).collect::<Vec<_>>(), ["System", "Other.Deep"]);
        let Stmt::Return { value: Some(e), .. } = &m.functions[0].body[0] else { panic!() };
        let ExprKind::Binary(_, a, b) = &e.kind else { panic!() };
        assert!(matches!(&a.kind, ExprKind::RemoteCall(m, f, _) if m == "Math" && f == "g"));
        assert!(matches!(&b.kind, ExprKind::RemoteCall(m, f, _) if m == "System.Math" && f == "g"));
        // `namespace` and `use` are still usable as names.
        parse(lex("module M { function f(use: int, namespace: int): int { return use + namespace; } }").unwrap()).unwrap();
        let err = parse(lex("use A; namespace B; module M { }").unwrap()).unwrap_err();
        assert!(err.message.contains("`namespace` comes first"), "{}", err.message);
        let err = parse(lex("extern module a.b { } module M { }").unwrap()).unwrap_err();
        assert!(err.message.contains("only for Elixir"), "{}", err.message);
        let err = parse(lex("extern module m { function f() { } } module M { }").unwrap()).unwrap_err();
        assert!(err.message.contains("no body"), "{}", err.message);
    }

    #[test]
    fn parses_example_module() {
        let src = "module Sample {\nexport function add(x:int, y:int):int{\nreturn x + y;\n}\n}";
        let m = parse(lex(src).unwrap()).unwrap();
        assert_eq!(m.name, "Sample");
        assert_eq!(m.functions.len(), 1);
        let f = &m.functions[0];
        assert_eq!(f.name, "add");
        assert_eq!(f.visibility, Visibility::Export);
        assert_eq!(f.params.len(), 2);
        assert_eq!(f.ret, Type::Int);
    }

    #[test]
    fn reports_missing_semicolon() {
        let src = "module M { function f(): int { return 1 } }";
        let err = parse(lex(src).unwrap()).unwrap_err();
        assert!(err.message.contains("expected `;`"), "{}", err.message);
    }

    #[test]
    fn missing_return_type_is_void() {
        let m = parse(lex("module M { function f() { return; } function g(x: int): void { } }").unwrap()).unwrap();
        assert_eq!(m.functions[0].ret, Type::Void);
        assert_eq!(m.functions[0].visibility, Visibility::Private);
        assert_eq!(m.functions[1].ret, Type::Void);
    }

    #[test]
    fn public_and_private_are_rejected_with_hint() {
        for word in ["public", "private"] {
            let src = format!("module M {{ {word} function f() {{ }} }}");
            let err = parse(lex(&src).unwrap()).unwrap_err();
            assert!(err.message.contains("export"), "{}", err.message);
        }
    }

    #[test]
    fn pure_modifiers() {
        let m = parse(lex("module M { export pure function f() { } pure function g() { } function h() { } }").unwrap()).unwrap();
        assert!(!m.pure);
        assert_eq!(m.functions.iter().map(|f| f.pure).collect::<Vec<_>>(), [true, true, false]);
        assert_eq!(m.functions[0].visibility, Visibility::Export);

        let m = parse(lex("pure module M { function f() { } pure function g() { } }").unwrap()).unwrap();
        assert!(m.pure && m.functions.iter().all(|f| f.pure));

        let err = parse(lex("module M { pure export function f() { } }").unwrap()).unwrap_err();
        assert!(err.message.contains("export pure function"), "{}", err.message);
    }

    #[test]
    fn unions_match_and_try() {
        let m = parse(lex("module M { type R = (#ok, int) | #none; function f(x: R | string): int | #none { return 1; } }").unwrap()).unwrap();
        assert_eq!(m.types[0].ty.to_string(), "Option<int>");
        assert_eq!(m.functions[0].params[0].ty.to_string(), "(#ok, int) | #none | string");
        assert_eq!(m.functions[0].ret.to_string(), "#none | int");
        let e = parse_expr("match (x) { 0 -> 1, 1..9 if x > 2 -> 2, \"a:\" + rest -> 3, n: int -> { return 4; } {tea, ...others} -> 5, _ -> 6 }");
        let ExprKind::Match(_, arms) = &e.kind else { panic!() };
        assert_eq!(arms.len(), 6);
        assert!(matches!(arms[1].pattern, Pattern::Range(..)) && arms[1].guard.is_some());
        assert!(matches!(arms[2].pattern, Pattern::Prefix(ref p, _, _) if p == "a:"));
        // A `|` after a prefix pattern's name starts the next alternative.
        let alt = parse_expr("match (s) { \"GET \" + p | \"PUT \" + p as whole -> 1, _ -> 2 }");
        let ExprKind::Match(_, alt_arms) = &alt.kind else { panic!() };
        let Pattern::As(inner, whole, _) = &alt_arms[0].pattern else { panic!("{:?}", alt_arms[0].pattern) };
        assert_eq!(whole, "whole");
        assert!(matches!(&**inner, Pattern::Or(alts, _) if alts.len() == 2 && alts.iter().all(|a| matches!(a, Pattern::Prefix(..)))));
        assert!(matches!(arms[3].pattern, Pattern::Typed(_, Type::Int, _)) && matches!(arms[3].body, ArmBody::Block(_)));
        assert!(matches!(arms[4].pattern, Pattern::Map(_, Some(_), _)));
        assert_eq!(show(&parse_expr("load(find(id)?)?")), "load(find(id)?)?");
        assert_eq!(show(&parse_expr("user?.name")), "user?.name");
        assert_eq!(show(&parse_expr("binary.match(s, p)")), "binary.match(s, p)");
        let m = parse(lex("module M { function f((a, b): (int, int)) { let (#ok, u) = g() else { return; }; match (a) { _ -> 1 } } }").unwrap()).unwrap();
        let body = &m.functions[0].body;
        assert_eq!(m.functions[0].params[0].name, "arg@1");
        assert!(matches!(&body[0], Stmt::LetPattern { pattern: Pattern::Tuple(..), .. }));
        assert!(matches!(&body[1], Stmt::LetPattern { else_body: Some(_), .. }));
        assert!(matches!(&body[2], Stmt::Expr { .. }));
        for (bad, want) in [
            ("module M { function f() { let x = match (1) { 1 : 2 }; } }", "`->`"),
            ("module M { function f() { let x = g() else { return; }; } }", "needs a pattern"),
            ("module M { function f() { let x = match (1) { {a, ...r, b} -> 1 }; } }", "goes last"),
        ] {
            let err = parse(lex(bad).unwrap()).unwrap_err().message;
            assert!(err.contains(want), "{bad}: {err}");
        }
    }

    #[test]
    fn generics() {
        let m = parse(lex("extern module lists { function reverse<T>(xs: list<T>): list<T>; } \
            module M { type Pair<A> = (A, A); function f<K, V>(m: map<K, V>, k: K): Option<Pair<V>> { return #none; } }").unwrap()).unwrap();
        assert_eq!(m.types[0].params, ["A"]);
        assert_eq!(m.types[0].ty.to_string(), "(A, A)");
        let f = &m.functions[0];
        assert_eq!(f.type_params, ["K", "V"]);
        assert_eq!(f.params[0].ty, Type::map(Type::Var("K".into()), Type::Var("V".into())));
        assert_eq!(f.ret.to_string(), "Option<(V, V)>");
        assert_eq!(m.externs[0].functions[0].type_params, ["T"]);
        assert_eq!(m.externs[0].functions[0].ret, Type::list(Type::Var("T".into())));
    }

    #[test]
    fn native_types() {
        let err = |src: &str| parse(lex(src).unwrap()).unwrap_err().message;
        assert!(err("module M { export native type int; }").contains("only for the built-in types of the `Core` module"));
        assert!(err("module Core { native type int; }").contains("only for the built-in types"));
        let lib = |src: &str| parse_lib(lex(src).unwrap(), true).map(|_| ()).map_err(|e| e.message);
        assert!(lib("module List { native type int; }").unwrap_err().contains("only for the built-in types"));
        assert!(lib("module Core { native type text; }").unwrap_err().contains("no built-in type `text`"));
        assert!(lib("module Core { native type list; }").unwrap_err().contains("takes 1 type parameter(s)"));
        assert!(lib("module Core { native type map<K, V>; }").is_ok());
        assert!(err("module M { export native function send<T>(to: pid<T>, message: T): void; }").contains("only for the built-in functions"));
        assert!(lib("module List { native function send<T>(to: pid<T>, message: T): void; }").unwrap_err().contains("only for the built-in functions"));
        assert!(lib("module Core { native function print(s: string): void; }").unwrap_err().contains("no built-in function `print`"));
        assert!(lib("module Core { native function send<T>(to: pid<T>, message: T): void { } }").unwrap_err().contains("has no body"));
        assert!(lib("module Core { export native function self<T>(): pid<T> receives T; }").is_ok());
        // `native` stays an ordinary name; a module of the program named
        // `Core` keeps the built-in types.
        let m = parse(lex("module Core { function f(native: int): Option<int> { let type = native; return (#ok, type); } }").unwrap()).unwrap();
        assert_eq!(m.functions[0].ret.to_string(), "(#ok, int) | #none");
    }

    #[test]
    fn native_sigils() {
        let lib = |src: &str| parse_lib(lex(src).unwrap(), true).map_err(|e| e.message);
        let m = lib("module Core {\n    /// Regexes.\n    export native sigil r: regex;\n    export type regex = tagged<#regex>;\n}").unwrap();
        assert_eq!((m.sigils[0].name.as_str(), m.sigils[0].ty.to_string(), m.sigils[0].export), ("r", "regex".to_string(), true));
        assert_eq!(m.doc(m.sigils[0].span).as_deref(), Some("Regexes."));
        // Only built-in sigils exist: declared in Core, nowhere else.
        let err = |src: &str| parse(lex(src).unwrap()).unwrap_err().message;
        let only = "there are only the built-in sigils";
        assert!(err("module M { export native sigil r: regex; }").contains(only));
        assert!(err("module Core { native sigil r: regex; }").contains(only));
        assert!(lib("module List { native sigil r: regex; }").unwrap_err().contains(only));
        assert!(err("module M { sigil sql: string; }").contains(only));
        assert!(err("module M { export sigil sql: string; }").contains(only));
        assert!(err("struct S(a: int) { sigil r: regex; }").contains(only));
        assert!(lib("module Core { native sigil json: string; }").unwrap_err().contains("no built-in sigil `json`"));
        assert!(lib("module Core { native sigil sql: string; }").unwrap_err().contains("built-in sigil `sql` are `Sql`s"));
        assert!(lib("module Core { native sigil r: string; }").unwrap_err().contains("built-in sigil `r` are `regex`s"));
        assert!(lib("module Core { native sigil r(flags: string): regex; }").unwrap_err().contains("a sigil takes no parameters"));
        assert!(lib("module Core { native sigil r: regex; native sigil r: regex; }").unwrap_err().contains("declared twice"));
        // `sigil` stays an ordinary name.
        let m = parse(lex("module M { function sigil(sigil: int): int { const s = sigil; return s; } function f(): int { return sigil(1); } }").unwrap()).unwrap();
        assert_eq!(m.functions[0].name, "sigil");
    }
}

#[cfg(test)]
mod migrate_tests {
    #[test]
    fn migrate_blocks_parse() {
        let src = "server C(total: int = 0) {\n    migrate 0.1 to 0.2 {\n        upgrade total(total: int): int { return total / 100; }\n        downgrade total(total: int): int { return total * 100; }\n    }\n    migrate 0.2 to 1.0.0-rc.1 { }\n    migrate 0.9 to 0.10 { }\n}";
        let m = super::parse(crate::lexer::lex(src).unwrap()).unwrap();
        let pairs: Vec<(String, String)> = m.migrations.iter().map(|x| (x.from.clone(), x.to.clone())).collect();
        assert_eq!(pairs, [("0.1.0".into(), "0.2.0".into()), ("0.2.0".into(), "1.0.0-rc.1".into()), ("0.9.0".into(), "0.10.0".into())]);
        assert_eq!(m.migrations[0].upgrades, [("total".to_string(), "migrate@0.1.0@0.2.0@up@total".to_string())]);
        assert!(m.functions.iter().any(|f| f.name == "migrate@0.1.0@0.2.0@down@total"));
        for (bad, want) in [
            ("module M { migrate 0.1 to 0.2 { } }", "in a server or a struct"),
            ("struct S(a: int) { migrate 0.2 to 0.1 { } }", "the first version is the older one"),
            ("struct S(a: int) { migrate 0.1 to 0.2 { } migrate 0.1.0 to 0.2 { } }", "written twice"),
            ("struct S(a: int) { migrate 01.1 to 0.2 { } }", "is not a version"),
            ("struct S(a: int) { migrate 0.1 to 0.2 { upgrade a(b: int) { return b; } } }", "the type of field `a`"),
        ] {
            let e = super::parse(crate::lexer::lex(bad).unwrap()).unwrap_err();
            assert!(e.message.contains(want), "{bad}: {}", e.message);
        }
    }
}


#[cfg(test)]
mod extern_sql_tests {
    use crate::ast::Type;

    #[test]
    fn extern_sql_blocks_parse() {
        let src = "extern sql {\n    function similarity(a: string, b: string): float;\n    function f(a: Date, e: geometry): Option<float>;\n    function refresh();\n    type geometry;\n    type ltree as string;\n}\n";
        let m = super::parse(crate::lexer::lex(src).unwrap()).unwrap();
        assert!(m.is_extern_only());
        let block = &m.sql_externs[0];
        let fs: Vec<(&str, Vec<Type>, Type)> = block.functions.iter().map(|f| (f.name.as_str(), f.params.iter().map(|p| p.ty.clone()).collect(), f.ret.clone())).collect();
        assert_eq!(
            fs,
            [
                ("similarity", vec![Type::String, Type::String], Type::Float),
                ("f", vec![Type::Named("Date".into(), vec![]), Type::Named("geometry".into(), vec![])], Type::Named("Option".into(), vec![Type::Float])),
                ("refresh", vec![], Type::Void),
            ]
        );
        let ts: Vec<(&str, Type)> = block.types.iter().map(|t| (t.name.as_str(), t.potion.clone())).collect();
        assert_eq!(ts, [("geometry", Type::Bytes), ("ltree", Type::String)]);
        // A struct for a type, or for the columns of some modifiers.
        let m = super::parse(crate::lexer::lex("extern sql { type geometry(Point, 4326) as Point; type email as Shop.Email; }").unwrap()).unwrap();
        let ts: Vec<(String, Vec<String>, Type)> = m.sql_externs[0].types.iter().map(|t| (t.shown(), t.modifiers.clone(), t.potion.clone())).collect();
        assert_eq!(
            ts,
            [
                ("geometry(Point, 4326)".to_string(), vec!["Point".to_string(), "4326".to_string()], Type::Named("Point".into(), vec![])),
                ("email".to_string(), vec![], Type::Named("Shop.Email".into(), vec![])),
            ]
        );
        assert_eq!((block.span.line, block.functions[1].span.line, block.types[1].span.line), (1, 3, 6));
        // With a module and other extern blocks, in any order: the file's
        // first declaration holds them.
        let src = "extern sql { type inet as string; }\nmodule M { export function f(): int { return 1; } }\nextern sql { function g(): int; }\nextern module lists { function reverse(l: list<int>): list<int>; }\n";
        let m = super::parse(crate::lexer::lex(src).unwrap()).unwrap();
        assert_eq!((m.name.as_str(), m.sql_externs.len(), m.externs.len()), ("M", 2, 1));
        // `sql` stays a name elsewhere.
        assert!(super::parse(crate::lexer::lex("module M { function f(sql: int): int { return sql; } }").unwrap()).is_ok());
        for (bad, want) in [
            ("extern sql { export function f(): int; }", "nothing else is written before them"),
            ("extern sql { function f<T>(a: T): T; }", "no type parameters"),
            ("extern sql { function f(a: int = 1): int; }", "no defaults here"),
            ("extern sql { function f(): int { return 1; } }", "has no body"),
            ("extern sql { type geometry(Point, 4326); }", "a SQL type with modifiers is the type of a struct, as in `type geometry(Point, 4326) as Point;`"),
            ("extern sql { type geometry(); }", "a modifier of the SQL type, a name or a number"),
            ("extern sql { type geometry(Point 4326) as Point; }", "`)`"),
            ("extern sql { table t; }", "in an `extern sql` block"),
            ("extern sql { function f(): int }", "`;`"),
        ] {
            let e = super::parse(crate::lexer::lex(bad).unwrap()).unwrap_err();
            assert!(e.message.contains(want), "{bad}: {}", e.message);
        }
    }
}
