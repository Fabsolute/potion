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
//!             (dotted names only for Elixir; without `as` the last segment is the name, like Elixir's `alias`)
//! extern_fn:= "export"? "unchecked"? "function" IDENT "(" params? ")" (":" type)? ";"
//! function := "export"? "pure"? "function" IDENT "(" params? ")" (":" type)? block
//! params   := param ("," param)*
//! param    := IDENT ":" type
//! type     := "int" | "int64" | "float" | "bool" | "void" | "atom" | "string" | "list" "<" type ">"
//!           | "map" "<" type "," type ">" | "(" type "," (type ("," type)* ","?)? ")"
//! block    := "{" stmt* "}"
//! stmt     := "let" IDENT (":" type)? "=" expr ";"
//!           | "let" pattern "=" expr ";"
//! pattern  := IDENT | "_" | "(" pattern ("," pattern)* ","? ")"          (tuple: 2+, or 1 with a comma)
//!           | "[" (pattern ("," pattern)*)? ("," "..." pattern)? "]"   (list; `...rest` last)
//!           | "{" pentry ("," pentry)* ","? "}"      pentry := IDENT | key ":" pattern   (map)
//!           | "return" expr? ";"
//!           | "if" expr block ("else" (block | if-stmt))?
//!           | expr ";"
//! call     := IDENT "(" args? ")" | path "." IDENT "(" args? ")"
//! literal  := INT | FLOAT | "true" | "false" | STRING | ":" IDENT | ":" STRING
//!           | "(" expr "," (expr ("," expr)* ","?)? ")"                 tuple; `(e)` is grouping
//!           | "[" (item ("," item)* ","?)? "]"        item := expr | "..." expr    (list, spreads)
//!           | "{" (entry ("," entry)* ","?)? "}"                                   (map)
//! entry    := key ":" expr | IDENT | "..." expr     (`{tea}` is `{tea: tea}`; `...m` copies m, later wins)
//! key      := IDENT (an atom) | literal | "[" expr "]"
//! postfix  := primary ("[" expr "]" | "." IDENT)*  (`m.tea` is `m[:tea]`)
//! expr     := precedence climbing over || && == != < <= > >= + - * / % and unary - !
//! ```

use crate::ast::*;
use crate::error::{CompileError, Result, Span};
use crate::lexer::{Tok, Token};

pub fn parse(tokens: Vec<Token>) -> Result<Module> {
    let mut p = Parser { tokens, pos: 0 };
    // `namespace` and `use` are only words here, so they stay usable as names.
    let mut namespace = None;
    if p.word("namespace") {
        p.advance();
        let (path, _) = p.path()?;
        p.expect(Tok::Semi)?;
        namespace = Some(path);
    }
    let mut uses = Vec::new();
    while p.word("use") {
        let span = p.advance().span;
        let (path, _) = p.path()?;
        p.expect(Tok::Semi)?;
        if uses.iter().any(|u: &Use| u.path == path) {
            return Err(CompileError::new(format!("`use {path};` is written twice"), span));
        }
        uses.push(Use { path, span, used: false, known: true });
    }
    if p.word("namespace") {
        return Err(CompileError::new("`namespace` comes first in a file, before any `use`", p.span()));
    }
    let mut externs = Vec::new();
    while *p.peek() == Tok::Extern {
        externs.push(p.extern_module()?);
    }
    if *p.peek() == Tok::Eof && !externs.is_empty() {
        let span = externs[0].span;
        if namespace.is_some() || !uses.is_empty() {
            return Err(CompileError::new(
                "a file with only extern declarations has no module for `namespace` or `use` to apply to (extern names are global)",
                span,
            ));
        }
        return Ok(Module { name: String::new(), namespace, uses, pure: false, functions: Vec::new(), span, externs });
    }
    if p.word("use") || p.word("namespace") {
        return Err(CompileError::new("`namespace` and `use` go at the top of the file, before extern declarations", p.span()));
    }
    let mut module = p.module()?;
    if let Some(ns) = &namespace {
        module.name = format!("{ns}.{}", module.name);
    }
    module.namespace = namespace;
    module.uses = uses;
    while *p.peek() == Tok::Extern {
        externs.push(p.extern_module()?);
    }
    p.expect(Tok::Eof)?;
    module.externs = externs;
    Ok(module)
}

struct Parser {
    tokens: Vec<Token>,
    pos: usize,
}

impl Parser {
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
        let (name, _) = self.ident()?;
        self.expect(Tok::LBrace)?;
        let mut functions = Vec::new();
        while !matches!(self.peek(), Tok::RBrace | Tok::Eof) {
            let mut f = self.function()?;
            f.pure |= pure;
            functions.push(f);
        }
        self.expect(Tok::RBrace)?;
        Ok(Module { name, namespace: None, uses: Vec::new(), pure, functions, span, externs: Vec::new() })
    }

    fn extern_module(&mut self) -> Result<ExternModule> {
        let span = self.expect(Tok::Extern)?;
        let elixir = matches!(self.peek(), Tok::Ident(w) if w == "elixir");
        if elixir {
            self.advance();
        }
        if !matches!(self.peek(), Tok::Module) {
            return Err(self.unexpected("`module` (write `extern module name { ... }` or `extern elixir module Name { ... }`)"));
        }
        self.advance();
        let (mut target, _) = self.ident()?;
        let mut last = target.clone();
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
        self.expect(Tok::LBrace)?;
        let mut functions = Vec::new();
        while !matches!(self.peek(), Tok::RBrace | Tok::Eof) {
            let fspan = self.span();
            let export = self.eat(&Tok::Export);
            let unchecked = self.eat(&Tok::Unchecked);
            if *self.peek() == Tok::Export {
                return Err(CompileError::new("write `export unchecked function`, not `unchecked export function`", self.span()));
            }
            if *self.peek() == Tok::Pure {
                return Err(CompileError::new(
                    "extern functions cannot be pure: declare them as `export? unchecked? function name(...): type;`",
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
            let params = self.params()?;
            let ret = if self.eat(&Tok::Colon) { self.ty()? } else { Type::Void };
            if *self.peek() == Tok::LBrace {
                return Err(CompileError::new(
                    "an extern function has no body: end its declaration with `;`",
                    self.span(),
                ));
            }
            self.expect(Tok::Semi)?;
            functions.push(ExternFunction { name: fname, target, params, ret, unchecked, export, span: fspan });
        }
        self.expect(Tok::RBrace)?;
        Ok(ExternModule { name, target, elixir, functions, span })
    }

    /// `(` params? `)`
    fn params(&mut self) -> Result<Vec<Param>> {
        self.expect(Tok::LParen)?;
        let mut params = Vec::new();
        if *self.peek() != Tok::RParen {
            loop {
                let (pname, pspan) = self.ident()?;
                self.expect(Tok::Colon)?;
                let ty = self.ty()?;
                params.push(Param { name: pname, ty, span: pspan });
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
        let pure = self.eat(&Tok::Pure);
        if *self.peek() == Tok::Export {
            return Err(CompileError::new("write `export pure function`, not `pure export function`", self.span()));
        }
        self.expect(Tok::Function)?;
        let (name, _) = self.ident()?;
        let params = self.params()?;
        // No return type means `void`.
        let ret = if self.eat(&Tok::Colon) { self.ty()? } else { Type::Void };
        let body = self.block()?;
        Ok(Function { visibility, pure, name, params, ret, body, span })
    }

    fn ty(&mut self) -> Result<Type> {
        let span = self.span();
        if *self.peek() == Tok::LBrace {
            return Err(CompileError::new("tuple types use parentheses: `(atom, int)`", span));
        }
        if self.eat(&Tok::LParen) {
            // A tuple type: `(atom, int)`, `(int,)` for one element.
            let mut items = Vec::new();
            let mut comma = false;
            while *self.peek() != Tok::RParen {
                let t = self.ty()?;
                if t == Type::Void {
                    return Err(CompileError::new("a tuple cannot hold `void`", span));
                }
                items.push(t);
                comma = self.eat(&Tok::Comma);
                if !comma {
                    break;
                }
            }
            self.expect(Tok::RParen)?;
            if items.is_empty() {
                return Err(CompileError::new("there is no empty tuple type", span));
            }
            if items.len() == 1 && !comma {
                return Err(CompileError::new("a one-element tuple type needs a comma: `(int,)`", span));
            }
            return Ok(Type::Tuple(items));
        }
        let (name, _) = self.ident().map_err(|_| self.unexpected("a type"))?;
        match name.as_str() {
            "int" => Ok(Type::Int),
            "float" => Ok(Type::Float),
            "bool" => Ok(Type::Bool),
            "void" => Ok(Type::Void),
            "int64" => Ok(Type::Int64),
            "atom" => Ok(Type::Atom),
            "string" => Ok(Type::String),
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
            other => Err(CompileError::new(
                format!("unknown type `{other}` (supported: int, int64, float, bool, void, atom, string, list<T>, map<K, V>, (T1, T2, ...))"),
                span,
            )),
        }
    }

    fn block(&mut self) -> Result<Vec<Stmt>> {
        self.expect(Tok::LBrace)?;
        let mut stmts = Vec::new();
        while !matches!(self.peek(), Tok::RBrace | Tok::Eof) {
            stmts.push(self.stmt()?);
        }
        self.expect(Tok::RBrace)?;
        Ok(stmts)
    }

    fn stmt(&mut self) -> Result<Stmt> {
        let span = self.span();
        match self.peek() {
            Tok::Let if matches!(self.tokens.get(self.pos + 1).map(|t| &t.tok), Some(Tok::LParen | Tok::LBrace | Tok::LBracket)) => {
                self.advance();
                let pattern = self.pattern()?;
                self.expect(Tok::Assign)?;
                let value = self.expr()?;
                self.expect(Tok::Semi)?;
                Ok(Stmt::LetPattern { pattern, value, span })
            }
            Tok::Let => {
                self.advance();
                let (name, _) = self.ident()?;
                let ty = if self.eat(&Tok::Colon) { Some(self.ty()?) } else { None };
                self.expect(Tok::Assign)?;
                let value = self.expr()?;
                self.expect(Tok::Semi)?;
                Ok(Stmt::Let { name, ty, value, span })
            }
            Tok::Return => {
                self.advance();
                let value = if *self.peek() == Tok::Semi { None } else { Some(self.expr()?) };
                self.expect(Tok::Semi)?;
                Ok(Stmt::Return { value, span })
            }
            Tok::If => self.if_stmt(),
            _ => {
                let expr = self.expr()?;
                self.expect(Tok::Semi)?;
                Ok(Stmt::Expr { expr, span })
            }
        }
    }

    /// A pattern: a name, `_`, a tuple `(a, _, (b, c))` / `(a,)`, or a map
    /// `{tea, coffee: c, "x": y, [key]: (a, b)}`.
    fn pattern(&mut self) -> Result<Pattern> {
        let start = self.span();
        match self.peek() {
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
                while *self.peek() != Tok::RBrace {
                    let k = self.key_or_expr()?;
                    if let (ExprKind::Var(name), Tok::Comma | Tok::RBrace) = (&k.kind, self.peek()) {
                        // `{tea}` binds `tea` to the value of the key `:tea`.
                        entries.push((Expr::new(ExprKind::Atom(name.clone()), k.span), Pattern::Name(name.clone(), k.span)));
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
                Ok(Pattern::Map(entries, start))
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
                    items.push(self.pattern()?);
                    if !self.eat(&Tok::Comma) {
                        break;
                    }
                }
                self.expect(Tok::RBracket)?;
                Ok(Pattern::List(items, rest, start))
            }
            _ => {
                let (name, span) = self.ident().map_err(|_| self.unexpected("a name, `_`, `(`, `[` or `{` in a pattern"))?;
                Ok(if name == "_" { Pattern::Skip } else { Pattern::Name(name, span) })
            }
        }
    }

    fn if_stmt(&mut self) -> Result<Stmt> {
        let span = self.expect(Tok::If)?;
        let cond = self.expr()?;
        let then_body = self.block()?;
        let else_body = if self.eat(&Tok::Else) {
            if *self.peek() == Tok::If {
                Some(vec![self.if_stmt()?])
            } else {
                Some(self.block()?)
            }
        } else {
            None
        };
        Ok(Stmt::If { cond, then_body, else_body, span })
    }

    pub fn expr(&mut self) -> Result<Expr> {
        self.binary(0)
    }

    fn binop(tok: &Tok) -> Option<(BinOp, u8)> {
        Some(match tok {
            Tok::OrOr => (BinOp::Or, 1),
            Tok::AndAnd => (BinOp::And, 2),
            Tok::EqEq => (BinOp::Eq, 3),
            Tok::NotEq => (BinOp::Ne, 3),
            Tok::Lt => (BinOp::Lt, 4),
            Tok::Le => (BinOp::Le, 4),
            Tok::Gt => (BinOp::Gt, 4),
            Tok::Ge => (BinOp::Ge, 4),
            Tok::Plus => (BinOp::Add, 5),
            Tok::Minus => (BinOp::Sub, 5),
            Tok::Star => (BinOp::Mul, 6),
            Tok::Slash => (BinOp::Div, 6),
            Tok::Percent => (BinOp::Rem, 6),
            _ => return None,
        })
    }

    /// Precedence climbing; all binary operators are left-associative.
    fn binary(&mut self, min_prec: u8) -> Result<Expr> {
        let mut lhs = self.unary()?;
        while let Some((op, prec)) = Self::binop(self.peek()) {
            if prec < min_prec {
                break;
            }
            self.advance();
            let rhs = self.binary(prec + 1)?;
            let span = lhs.span;
            lhs = Expr::new(ExprKind::Binary(op, Box::new(lhs), Box::new(rhs)), span);
        }
        Ok(lhs)
    }

    fn unary(&mut self) -> Result<Expr> {
        let span = self.span();
        if self.eat(&Tok::Minus) {
            let e = self.unary()?;
            return Ok(Expr::new(ExprKind::Unary(UnOp::Neg, Box::new(e)), span));
        }
        if self.eat(&Tok::Bang) {
            let e = self.unary()?;
            return Ok(Expr::new(ExprKind::Unary(UnOp::Not, Box::new(e)), span));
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
            } else if *self.peek() == Tok::Dot {
                self.advance();
                let field = match self.peek().keyword() {
                    Some(k) => {
                        self.advance();
                        k.to_string()
                    }
                    None => self.ident()?.0,
                };
                if *self.peek() == Tok::LParen {
                    return Err(self.unexpected("no `(` here: only a module name can be called as `Module.function(...)`"));
                }
                e = Expr::new(ExprKind::Field(Box::new(e), field), span);
            } else {
                return Ok(e);
            }
        }
    }

    /// `(` type-name `)`: the start of a cast.
    fn at_cast(&self) -> bool {
        let tok = |k: usize| self.tokens.get(self.pos + k).map(|t| &t.tok);
        matches!(tok(0), Some(Tok::LParen))
            && matches!(tok(1), Some(Tok::Ident(t)) if matches!(t.as_str(), "int" | "int64" | "float" | "bool" | "void"))
            && matches!(tok(2), Some(Tok::RParen))
    }

    /// Arguments after the opening `(`, through the closing `)`.
    fn args(&mut self) -> Result<Vec<Expr>> {
        let mut args = Vec::new();
        if *self.peek() != Tok::RParen {
            loop {
                args.push(self.expr()?);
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
    fn brace(&mut self) -> Result<Expr> {
        enum Item {
            Pair(Expr, Expr),
            Spread(Expr),
        }
        let span = self.expect(Tok::LBrace)?;
        let mut items = Vec::new();
        while *self.peek() != Tok::RBrace {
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
                            "tuples use parentheses, as in `(:ok, 5)`; braces are for maps: `{key: value}`",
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
        if let (Some(k), true) = (self.peek().keyword(), next_is_colon) {
            let span = self.advance().span;
            return Ok(Expr::new(ExprKind::Atom(k.to_string()), span));
        }
        self.expr()
    }

    /// `run` in front of `tail` (`None`: nothing follows).
    fn cons(run: Vec<Expr>, tail: Option<Expr>, span: Span) -> Option<Expr> {
        match (run.is_empty(), tail) {
            (true, tail) => tail,
            (false, None) => Some(Expr::new(ExprKind::List(run), span)),
            (false, Some(t)) => Some(Expr::new(ExprKind::ListCons(run, Box::new(t)), span)),
        }
    }

    fn primary(&mut self) -> Result<Expr> {
        let span = self.span();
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
            Tok::Colon => {
                self.advance();
                match self.peek().clone() {
                    Tok::Ident(name) => {
                        self.advance();
                        Ok(Expr::new(ExprKind::Atom(name), span))
                    }
                    Tok::Str(name) => {
                        self.advance();
                        Ok(Expr::new(ExprKind::Atom(name), span))
                    }
                    // Keywords make fine atom names too: `:true`, `:module`.
                    t if t.keyword().is_some() => {
                        self.advance();
                        Ok(Expr::new(ExprKind::Atom(t.keyword().unwrap().into()), span))
                    }
                    _ => Err(self.unexpected("an atom name after `:` (`:ok`, `:\"two words\"`)")),
                }
            }
            Tok::LBracket => {
                // `[a, b]`, with spreads: `[0, ...xs]` (cons cells, `xs` is not
                // copied), `[...xs, 4]`, `[...a, ...b]` (`++`).
                self.advance();
                let mut items: Vec<(bool, Expr)> = Vec::new();
                while *self.peek() != Tok::RBracket {
                    let spread = self.eat(&Tok::Ellipsis);
                    items.push((spread, self.expr()?));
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
            Tok::Ident(name) => {
                self.advance();
                if *self.peek() == Tok::Dot {
                    // `Math.f(...)` or `System.Math.f(...)`: the last name is the
                    // function. Without `(`, `prices.tea` (`.tea` reads a map; the
                    // postfix loop in `unary` takes these).
                    let mut names = vec![name];
                    let mut k = self.pos;
                    while matches!(self.tokens.get(k).map(|t| &t.tok), Some(Tok::Dot))
                        && matches!(self.tokens.get(k + 1).map(|t| &t.tok), Some(Tok::Ident(_)))
                    {
                        if let Some(Tok::Ident(n)) = self.tokens.get(k + 1).map(|t| &t.tok) {
                            names.push(n.clone());
                        }
                        k += 2;
                    }
                    if names.len() > 1 && matches!(self.tokens.get(k).map(|t| &t.tok), Some(Tok::LParen)) {
                        let mut module = names.swap_remove(0);
                        self.expect(Tok::Dot)?;
                        let (mut func, _) = self.ident()?;
                        while self.eat(&Tok::Dot) {
                            module = format!("{module}.{func}");
                            func = self.ident()?.0;
                        }
                        self.expect(Tok::LParen)?;
                        let args = self.args()?;
                        return Ok(Expr::new(ExprKind::RemoteCall(module, func, args), span));
                    }
                    Ok(Expr::new(ExprKind::Var(names.swap_remove(0)), span))
                } else if self.eat(&Tok::LParen) {
                    let args = self.args()?;
                    Ok(Expr::new(ExprKind::Call(name, args), span))
                } else {
                    Ok(Expr::new(ExprKind::Var(name), span))
                }
            }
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
/// `{:tea: 3}`), `[expr]` is the value of `expr` (`{[tea]: 3}`), literals stay.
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lexer::lex;

    fn parse_expr(src: &str) -> Expr {
        let mut p = Parser { tokens: lex(src).unwrap(), pos: 0 };
        p.expr().unwrap()
    }

    fn show(e: &Expr) -> String {
        match &e.kind {
            ExprKind::Int(s) | ExprKind::Float(s) | ExprKind::Var(s) => s.clone(),
            ExprKind::Bool(b) => b.to_string(),
            ExprKind::ToFloat(e) => format!("float({})", show(e)),
            ExprKind::Cast(t, e) => format!("(({t}) {})", show(e)),
            ExprKind::Unary(UnOp::Neg, e) => format!("(-{})", show(e)),
            ExprKind::Unary(UnOp::Not, e) => format!("(!{})", show(e)),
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
            ExprKind::Atom(a) => format!(":{a}"),
            ExprKind::Str(s) => format!("{s:?}"),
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
        }
    }

    fn entries_str(entries: &[(Expr, Expr)]) -> String {
        entries.iter().map(|(k, v)| format!("{} => {}", show(k), show(v))).collect::<Vec<_>>().join(", ")
    }

    #[test]
    fn tuples_and_maps() {
        assert_eq!(show(&parse_expr("(:ok, 5)")), "(:ok, 5)");
        assert_eq!(show(&parse_expr("(a,)")), "(a,)");
        assert_eq!(show(&parse_expr("(a)")), "a");
        assert_eq!(show(&parse_expr("((int) x, (1, 2),)")), "(((int) x), (1, 2))");
        for bad in ["{:ok, 5}", "{1}", "()", "{status, 5}", "{name, count + 1}"] {
            let mut p = Parser { tokens: lex(bad).unwrap(), pos: 0 };
            let err = p.expr().unwrap_err().message;
            assert!(err.contains("tuple"), "{bad}: {err}");
        }
        assert_eq!(show(&parse_expr("{}")), "%{}");
        assert_eq!(show(&parse_expr("{tea: 3, :cake: 4, \"x\": 1, 2: 2, [k]: 5, [[1, 2]]: 6, -1: 7}")),
            "%{:tea => 3, :cake => 4, \"x\" => 1, 2 => 2, k => 5, [1, 2] => 6, (-1) => 7}");
        // No space after `:` is still a key and a value, not an atom.
        assert_eq!(show(&parse_expr("{tea:ok}")), "%{:tea => ok}");
        assert_eq!(show(&parse_expr("([tea], 3)")), "([tea], 3)");
        assert_eq!(show(&parse_expr("{tea}")), "%{:tea => tea}");
        assert_eq!(show(&parse_expr("{module: 1, if: 2, :let: 3, true: 4}")), "%{:module => 1, :if => 2, :let => 3, :true => 4}");
        assert_eq!(show(&parse_expr("m.module.if")), "m.module.if");
        assert_eq!(show(&parse_expr("{tea, coffee: 5, cake,}")), "%{:tea => tea, :coffee => 5, :cake => cake}");
        assert_eq!(show(&parse_expr("{...m, tea: 4,}")), "%{m | :tea => 4}");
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
        assert_eq!(show(&parse_expr("{a: 1, ...m, b: 2, ...n}")), "merge(%{merge(%{:a => 1}, m) | :b => 2}, n)");
        let mut p = Parser { tokens: lex("{m | tea: 4}").unwrap(), pos: 0 };
        assert!(p.expr().unwrap_err().message.contains("{...m, key: value}"));
        assert_eq!(show(&parse_expr("{a: {b: 1}}")), "%{:a => %{:b => 1}}");
        assert_eq!(show(&parse_expr("m[\"a\"][k].b.c + 1")), "(m[\"a\"][k].b.c + 1)");
        assert_eq!(show(&parse_expr("f().x")), "f().x");
        assert_eq!(show(&parse_expr("System.Math.f(1).y")), "System.Math.f(1).y");
        assert_eq!(show(&parse_expr("-m.x")), "(-m.x)");
        let mut p = Parser { tokens: lex("{f(): 1}").unwrap(), pos: 0 };
        assert!(p.expr().unwrap_err().message.contains("map key"));
        let mut p = Parser { tokens: lex("m[1].x()").unwrap(), pos: 0 };
        assert!(p.expr().is_err());
        let m = parse(lex("module M { function f(t: (atom, map<string, list<int>>, (int, int))): (int,) { let (a, _, (b, c)) = t; return (1,); } }").unwrap()).unwrap();
        assert_eq!(m.functions[0].params[0].ty.to_string(), "(atom, map<string, list<int>>, (int, int))");
        assert_eq!(m.functions[0].ret.to_string(), "(int,)");
        let m2 = parse(lex("module M { function f() { let {tea, coffee: (a, _), \"x\": {y}, [k]: z, module: w} = g(); } }").unwrap()).unwrap();
        let Stmt::LetPattern { pattern, .. } = &m2.functions[0].body[0] else { panic!() };
        let names: Vec<&str> = pattern.names().into_iter().map(|(n, _)| n).collect();
        assert_eq!(names, ["tea", "a", "y", "z", "w"]);
        assert_eq!(pattern.keys().into_iter().map(show).collect::<Vec<_>>(), [":tea", ":coffee", "\"x\"", ":y", "k", ":module"]);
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
    }

    #[test]
    fn literals() {
        assert_eq!(show(&parse_expr(r#"[1, x + 2, :ok, :"a b", "hi"]"#)), r#"[1, (x + 2), :ok, :a b, "hi"]"#);
        assert_eq!(show(&parse_expr("[[], [1,],]")), "[[], [1]]");
        assert_eq!(show(&parse_expr(":ok == :true")), "(:ok == :true)");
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
        let src = "module Ahmet {\nexport function add(x:int, y:int):int{\nreturn x + y;\n}\n}";
        let m = parse(lex(src).unwrap()).unwrap();
        assert_eq!(m.name, "Ahmet");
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
}
