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
}

impl Type {
    pub fn list(elem: Type) -> Type {
        Type::List(Box::new(elem))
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
            | Stmt::Return { span, .. }
            | Stmt::If { span, .. }
            | Stmt::Expr { span, .. } => *span,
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
}
