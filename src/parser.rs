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
//! block    := "{" stmt* "}"
//! stmt     := "let" IDENT (":" type)? "=" expr ";"
//!           | "return" expr? ";"
//!           | "if" expr block ("else" (block | if-stmt))?
//!           | expr ";"
//! call     := IDENT "(" args? ")" | path "." IDENT "(" args? ")"
//! literal  := INT | FLOAT | "true" | "false" | STRING | ":" IDENT | ":" STRING | "[" args? "]"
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
            other => Err(CompileError::new(
                format!("unknown type `{other}` (supported: int, int64, float, bool, void, atom, string, list<T>)"),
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
        self.primary()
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
                    Tok::True => {
                        self.advance();
                        Ok(Expr::new(ExprKind::Atom("true".into()), span))
                    }
                    Tok::False => {
                        self.advance();
                        Ok(Expr::new(ExprKind::Atom("false".into()), span))
                    }
                    _ => Err(self.unexpected("an atom name after `:` (`:ok`, `:\"two words\"`)")),
                }
            }
            Tok::LBracket => {
                self.advance();
                let mut items = Vec::new();
                if *self.peek() != Tok::RBracket {
                    loop {
                        items.push(self.expr()?);
                        if !self.eat(&Tok::Comma) || *self.peek() == Tok::RBracket {
                            break;
                        }
                    }
                }
                self.expect(Tok::RBracket)?;
                Ok(Expr::new(ExprKind::List(items), span))
            }
            Tok::Ident(name) => {
                self.advance();
                if self.eat(&Tok::Dot) {
                    // `Math.f(...)` or `System.Math.f(...)`: the last name is the function.
                    let mut module = name;
                    let (mut func, _) = self.ident()?;
                    while self.eat(&Tok::Dot) {
                        module = format!("{module}.{func}");
                        func = self.ident()?.0;
                    }
                    self.expect(Tok::LParen)?;
                    let args = self.args()?;
                    Ok(Expr::new(ExprKind::RemoteCall(module, func, args), span))
                } else if self.eat(&Tok::LParen) {
                    let args = self.args()?;
                    Ok(Expr::new(ExprKind::Call(name, args), span))
                } else {
                    Ok(Expr::new(ExprKind::Var(name), span))
                }
            }
            Tok::LParen => {
                self.advance();
                let e = self.expr()?;
                self.expect(Tok::RParen)?;
                Ok(e)
            }
            _ => Err(self.unexpected("an expression")),
        }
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
        }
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
