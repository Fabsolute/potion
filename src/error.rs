//! Source positions and compiler diagnostics.

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, serde::Serialize, serde::Deserialize)]
pub struct Span {
    pub line: usize,
    pub col: usize,
    /// Which file of a `partial` declaration's parts (see `Module::parts`):
    /// 0 for the main file `User.potion`, and for every other declaration.
    pub file: u32,
}

impl Span {
    pub fn new(line: usize, col: usize) -> Self {
        Span { line, col, file: 0 }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CompileError {
    pub message: String,
    pub span: Span,
}

impl CompileError {
    pub fn new(message: impl Into<String>, span: Span) -> Self {
        CompileError { message: crate::arity::shown(&crate::own::told_apart(message.into())), span }
    }

    /// Formats the error with the offending source line and a caret.
    pub fn render(&self, file: &str, source: &str) -> String {
        let line_text = source.lines().nth(self.span.line.saturating_sub(1)).unwrap_or("");
        let gutter = self.span.line.to_string();
        let pad = " ".repeat(gutter.len());
        let caret = " ".repeat(self.span.col.saturating_sub(1));
        format!(
            "error: {msg}\n{pad}--> {file}:{line}:{col}\n{pad} |\n{gutter} | {line_text}\n{pad} | {caret}^\n",
            msg = self.message,
            line = self.span.line,
            col = self.span.col,
        )
    }
}

impl std::fmt::Display for CompileError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}:{}: {}", self.span.line, self.span.col, self.message)
    }
}

impl std::error::Error for CompileError {}

/// Something worth fixing that does not stop compilation (an unused function).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Warning {
    pub kind: crate::allow::Kind,
    pub message: String,
    pub span: Span,
}

impl Warning {
    pub fn new(kind: crate::allow::Kind, message: impl Into<String>, span: Span) -> Self {
        Warning { kind, message: crate::arity::shown(&crate::own::told_apart(message.into())), span }
    }

    /// Formats the warning like [`CompileError::render`], with the name that
    /// `@Allow` takes.
    pub fn render(&self, file: &str, source: &str) -> String {
        CompileError { message: format!("{} [{}]", self.message, self.kind.name()), span: self.span }.render(file, source).replacen("error:", "warning:", 1)
    }
}

pub type Result<T> = std::result::Result<T, CompileError>;
