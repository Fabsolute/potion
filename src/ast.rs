//! Abstract syntax tree for Potion source files.

use crate::error::Span;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Type {
    /// Arbitrary-precision integer (a BEAM integer). Not allowed in pure functions.
    Int,
    /// 64-bit signed integer. Leaving the range raises `int_overflow`.
    Int64,
    Float,
    Bool,
    /// No value. On the BEAM a void function returns the atom `ok`.
    Void,
    /// An Erlang atom: `:ok`, `:"hello world"`.
    Atom,
    /// UTF-8 text, an Erlang binary (an Elixir string): `"hello"`.
    String,
    /// A list of values of one type: `[1, 2, 3]`.
    List(Box<Type>),
    /// A tuple: `(atom, int)`, value `(:ok, 5)`; `{ok, 5}` on the BEAM.
    Tuple(Vec<Type>),
    /// A map from keys of one type to values of one type: `map<string, int>`,
    /// value `{"tea": 3}`.
    Map(Box<Type>, Box<Type>),
}

impl Type {
    pub fn list(elem: Type) -> Type {
        Type::List(Box::new(elem))
    }

    pub fn map(key: Type, value: Type) -> Type {
        Type::Map(Box::new(key), Box::new(value))
    }
}

impl std::fmt::Display for Type {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let s = match self {
            Type::Int => "int",
            Type::Int64 => "int64",
            Type::Float => "float",
            Type::Bool => "bool",
            Type::Void => "void",
            Type::Atom => "atom",
            Type::String => "string",
            // The element type of an empty list literal is only known from context.
            Type::List(elem) if **elem == Type::Void => return f.write_str("list<?>"),
            Type::List(elem) => return write!(f, "list<{elem}>"),
            Type::Map(k, _) if **k == Type::Void => return f.write_str("map<?, ?>"),
            Type::Map(k, v) => return write!(f, "map<{k}, {v}>"),
            Type::Tuple(items) if items.len() == 1 => return write!(f, "({},)", items[0]),
            Type::Tuple(items) => {
                let items: Vec<String> = items.iter().map(|t| t.to_string()).collect();
                return write!(f, "({})", items.join(", "));
            }
        };
        f.write_str(s)
    }
}

#[derive(Debug, Clone)]
pub struct Module {
    /// The full name: `System.Math` for `namespace System; module Math`.
    pub name: String,
    /// `namespace System.Text;` at the top of the file.
    pub namespace: Option<String>,
    /// `use System;` lines, in order.
    pub uses: Vec<Use>,
    /// `pure module`: every function in it is pure.
    pub pure: bool,
    pub functions: Vec<Function>,
    pub span: Span,
    /// `extern module` declarations in the same file.
    pub externs: Vec<ExternModule>,
}

/// A `use System;` line. `used` and `known` are filled in by name resolution
/// (see `resolve`), for the unused / unknown `use` warnings.
#[derive(Debug, Clone)]
pub struct Use {
    pub path: String,
    pub span: Span,
    pub used: bool,
    /// Some module is known to live in this namespace (always true when the
    /// set of modules is not known, outside a project).
    pub known: bool,
}

impl Module {
    /// The name without the namespace (`Math` for `System.Math`).
    pub fn short_name(&self) -> &str {
        self.name.rsplit('.').next().unwrap_or(&self.name)
    }

    /// A file with only `extern module` declarations and no Potion module: it
    /// shares its exported extern functions with other files and compiles to
    /// nothing. Its `name` is empty.
    pub fn is_extern_only(&self) -> bool {
        self.name.is_empty()
    }
}

/// `extern module math { function sqrt(x: float): float; }`: an Erlang (or, with
/// `extern elixir module`, Elixir) module whose functions Potion code may call.
#[derive(Debug, Clone)]
pub struct ExternModule {
    /// The name used in Potion code: the module's own name, or its `as` alias
    /// (`extern module math as Math` is called as `Math.sqrt(...)`).
    pub name: String,
    /// The Erlang or Elixir module's own name (`math`, `String`).
    pub target: String,
    pub elixir: bool,
    pub functions: Vec<ExternFunction>,
    pub span: Span,
}

impl ExternModule {
    /// The BEAM module atom: `math`, or `Elixir.String` for Elixir modules.
    pub fn beam_name(&self) -> String {
        if self.elixir { format!("Elixir.{}", self.target) } else { self.target.clone() }
    }
}

#[derive(Debug, Clone)]
pub struct ExternFunction {
    /// The name Potion code calls it by: the real name, or its `as` alias.
    pub name: String,
    /// The Erlang/Elixir function's real name (`encode!` in
    /// `function encode! as encode(...)`).
    pub target: String,
    pub params: Vec<Param>,
    pub ret: Type,
    /// `unchecked function`: the return value is trusted, not checked at run time.
    pub unchecked: bool,
    /// `export function`: callable from other files, which find the declaration
    /// as `<name>.potion` (an extern-only file).
    pub export: bool,
    pub span: Span,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Visibility {
    /// `export function ...`: listed in the BEAM module's exports.
    Export,
    /// Default: callable only inside the module.
    Private,
}

#[derive(Debug, Clone)]
pub struct Param {
    pub name: String,
    pub ty: Type,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct Function {
    pub visibility: Visibility,
    /// `pure function`, or any function of a `pure module`. Pure functions may only
    /// call pure functions and are additionally compiled to a Rust NIF.
    pub pure: bool,
    pub name: String,
    pub params: Vec<Param>,
    pub ret: Type,
    pub body: Vec<Stmt>,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub enum Stmt {
    Let {
        name: String,
        ty: Option<Type>,
        value: Expr,
        span: Span,
    },
    Return {
        /// `None` for a bare `return;` in a void function.
        value: Option<Expr>,
        span: Span,
    },
    /// `let (status, _, value) = expr;`, `let {tea, coffee: c} = m;`: takes a
    /// tuple or a map apart. `pattern` is a `Pattern::Tuple` or `Pattern::Map`.
    LetPattern {
        pattern: Pattern,
        value: Expr,
        span: Span,
    },
    If {
        cond: Expr,
        then_body: Vec<Stmt>,
        else_body: Option<Vec<Stmt>>,
        span: Span,
    },
    Expr {
        expr: Expr,
        span: Span,
    },
}

impl Stmt {
    pub fn span(&self) -> Span {
        match self {
            Stmt::Let { span, .. }
            | Stmt::LetPattern { span, .. }
            | Stmt::Return { span, .. }
            | Stmt::If { span, .. }
            | Stmt::Expr { span, .. } => *span,
        }
    }
}

/// A pattern in `let (a, _, (b, c)) = ...;` or `let {tea, "x": y} = ...;`.
#[derive(Debug, Clone)]
pub enum Pattern {
    Name(String, Span),
    /// `_`: the element is not bound.
    Skip,
    Tuple(Vec<Pattern>, Span),
    /// `{tea, coffee: c, "x": y, [key]: z}`: each key (an expression, like in a
    /// map literal) and the pattern its value must match. Other keys may exist;
    /// a missing key raises `{badkey, Key}`.
    Map(Vec<(Expr, Pattern)>, Span),
    /// `[a, b]` (exactly two elements) or `[first, ...rest]`; a list of
    /// another length raises `{badmatch, List}`.
    List(Vec<Pattern>, Option<Box<Pattern>>, Span),
}

impl Pattern {
    /// The bound names, in order.
    pub fn names(&self) -> Vec<(&str, Span)> {
        match self {
            Pattern::Name(n, s) => vec![(n.as_str(), *s)],
            Pattern::Skip => vec![],
            Pattern::Tuple(items, _) => items.iter().flat_map(|p| p.names()).collect(),
            Pattern::Map(entries, _) => entries.iter().flat_map(|(_, p)| p.names()).collect(),
            Pattern::List(items, rest, _) => items.iter().chain(rest.as_deref()).flat_map(|p| p.names()).collect(),
        }
    }

    /// The key expressions of map patterns, in order.
    pub fn keys(&self) -> Vec<&Expr> {
        match self {
            Pattern::Name(..) | Pattern::Skip => vec![],
            Pattern::Tuple(items, _) => items.iter().flat_map(|p| p.keys()).collect(),
            Pattern::Map(entries, _) => entries.iter().flat_map(|(k, p)| std::iter::once(k).chain(p.keys())).collect(),
            Pattern::List(items, rest, _) => items.iter().chain(rest.as_deref()).flat_map(|p| p.keys()).collect(),
        }
    }

    pub fn keys_mut(&mut self) -> Vec<&mut Expr> {
        match self {
            Pattern::Name(..) | Pattern::Skip => vec![],
            Pattern::Tuple(items, _) => items.iter_mut().flat_map(|p| p.keys_mut()).collect(),
            Pattern::Map(entries, _) => {
                entries.iter_mut().flat_map(|(k, p)| std::iter::once(k).chain(p.keys_mut())).collect()
            }
            Pattern::List(items, rest, _) => items.iter_mut().chain(rest.as_deref_mut()).flat_map(|p| p.keys_mut()).collect(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    And,
    Or,
}

impl std::fmt::Display for BinOp {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let s = match self {
            BinOp::Add => "+",
            BinOp::Sub => "-",
            BinOp::Mul => "*",
            BinOp::Div => "/",
            BinOp::Rem => "%",
            BinOp::Eq => "==",
            BinOp::Ne => "!=",
            BinOp::Lt => "<",
            BinOp::Le => "<=",
            BinOp::Gt => ">",
            BinOp::Ge => ">=",
            BinOp::And => "&&",
            BinOp::Or => "||",
        };
        f.write_str(s)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnOp {
    Neg,
    Not,
}

#[derive(Debug, Clone)]
pub enum ExprKind {
    Int(String),
    Float(String),
    Bool(bool),
    Var(String),
    Unary(UnOp, Box<Expr>),
    Binary(BinOp, Box<Expr>, Box<Expr>),
    Call(String, Vec<Expr>),
    /// `Module.function(args)`: a call into another Potion module.
    RemoteCall(String, String, Vec<Expr>),
    /// A call to a function of an `extern module`; the type checker turns a
    /// `RemoteCall` naming an extern module into this.
    ExternCall(ExternCall),
    /// `:ok`, `:"hello world"`
    Atom(String),
    /// `"text"` (escapes already resolved)
    Str(String),
    /// `[a, b, c]`
    List(Vec<Expr>),
    /// `[a, b, ...tail]`: cons cells in front of `tail`, which is not copied.
    ListCons(Vec<Expr>, Box<Expr>),
    /// `[...a, ...b]`: `a ++ b` (copies `a`).
    ListConcat(Box<Expr>, Box<Expr>),
    /// `(a, b)`, `(a,)`
    Tuple(Vec<Expr>),
    /// `{"tea": 3, "coffee": 5}`, `{}`
    Map(Vec<(Expr, Expr)>),
    /// `{...prices, "tea": 4}`: `prices` with keys added or replaced.
    MapUpdate(Box<Expr>, Vec<(Expr, Expr)>),
    /// `{...a, ...b}`: the keys of both, `b`'s values win (maps:merge/2).
    MapMerge(Box<Expr>, Box<Expr>),
    /// `prices["tea"]`: raises `{badkey, Key}` if the key is missing.
    Index(Box<Expr>, Box<Expr>),
    /// `prices.tea`: the same as `prices[:tea]`.
    Field(Box<Expr>, String),
    /// Implicit `int` -> `float` conversion, inserted by the type checker where a
    /// `float` is expected and an `int` is given (`Geometry.area(3, 4)`).
    /// Integer literals are converted in place instead (`3` becomes `3.0`).
    ToFloat(Box<Expr>),
    /// Explicit cast `(int) e` / `(int64) e` / `(float) e`. Casting a float to an
    /// integer type truncates toward zero; `(int64)` raises `int_overflow` when
    /// the value does not fit in 64 bits.
    Cast(Type, Box<Expr>),
}

#[derive(Debug, Clone)]
pub struct ExternCall {
    /// The BEAM module atom (`math`, `Elixir.String`).
    pub module: String,
    pub function: String,
    pub args: Vec<Expr>,
    /// Check at run time that the result has the declared type (not `unchecked`).
    pub check: bool,
}

#[derive(Debug, Clone)]
pub struct Expr {
    pub kind: ExprKind,
    pub span: Span,
    /// Filled in by the type checker.
    pub ty: Option<Type>,
}

impl Expr {
    pub fn new(kind: ExprKind, span: Span) -> Self {
        Expr { kind, span, ty: None }
    }

    /// The direct subexpressions, in evaluation order.
    pub fn children(&self) -> Vec<&Expr> {
        match &self.kind {
            ExprKind::Unary(_, a) | ExprKind::ToFloat(a) | ExprKind::Cast(_, a) | ExprKind::Field(a, _) => vec![a],
            ExprKind::Binary(_, a, b) | ExprKind::Index(a, b) | ExprKind::MapMerge(a, b) | ExprKind::ListConcat(a, b) => vec![a, b],
            ExprKind::ListCons(heads, tail) => heads.iter().chain(std::iter::once(&**tail)).collect(),
            ExprKind::Call(_, args) | ExprKind::RemoteCall(_, _, args) | ExprKind::List(args) | ExprKind::Tuple(args) => {
                args.iter().collect()
            }
            ExprKind::ExternCall(c) => c.args.iter().collect(),
            ExprKind::Map(entries) => entries.iter().flat_map(|(k, v)| [k, v]).collect(),
            ExprKind::MapUpdate(base, entries) => {
                std::iter::once(&**base).chain(entries.iter().flat_map(|(k, v)| [k, v])).collect()
            }
            ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Bool(_) | ExprKind::Var(_) | ExprKind::Atom(_) | ExprKind::Str(_) => {
                vec![]
            }
        }
    }

    /// The direct subexpressions, mutable.
    pub fn children_mut(&mut self) -> Vec<&mut Expr> {
        match &mut self.kind {
            ExprKind::Unary(_, a) | ExprKind::ToFloat(a) | ExprKind::Cast(_, a) | ExprKind::Field(a, _) => vec![a],
            ExprKind::Binary(_, a, b) | ExprKind::Index(a, b) | ExprKind::MapMerge(a, b) | ExprKind::ListConcat(a, b) => vec![a, b],
            ExprKind::ListCons(heads, tail) => heads.iter_mut().chain(std::iter::once(&mut **tail)).collect(),
            ExprKind::Call(_, args) | ExprKind::RemoteCall(_, _, args) | ExprKind::List(args) | ExprKind::Tuple(args) => {
                args.iter_mut().collect()
            }
            ExprKind::ExternCall(c) => c.args.iter_mut().collect(),
            ExprKind::Map(entries) => entries.iter_mut().flat_map(|(k, v)| [k, v]).collect(),
            ExprKind::MapUpdate(base, entries) => {
                std::iter::once(&mut **base).chain(entries.iter_mut().flat_map(|(k, v)| [k, v])).collect()
            }
            ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Bool(_) | ExprKind::Var(_) | ExprKind::Atom(_) | ExprKind::Str(_) => {
                vec![]
            }
        }
    }
}

impl Stmt {
    /// The expressions directly in this statement (not in nested blocks).
    pub fn exprs(&self) -> Vec<&Expr> {
        match self {
            Stmt::LetPattern { pattern, value, .. } => std::iter::once(value).chain(pattern.keys()).collect(),
            Stmt::Let { value: e, .. } | Stmt::Expr { expr: e, .. } | Stmt::Return { value: Some(e), .. } => vec![e],
            Stmt::If { cond, .. } => vec![cond],
            Stmt::Return { value: None, .. } => vec![],
        }
    }

    /// The nested blocks of an `if`.
    pub fn blocks(&self) -> Vec<&[Stmt]> {
        match self {
            Stmt::If { then_body, else_body, .. } => std::iter::once(then_body.as_slice()).chain(else_body.as_deref()).collect(),
            _ => vec![],
        }
    }
}
