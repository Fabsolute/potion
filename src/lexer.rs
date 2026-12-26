//! Turns Potion source text into tokens.

use crate::error::{CompileError, Result, Span};

/// `=>` was the arrow of lambdas and function types.
const OLD_ARROW: &str = "`=>` is not used: lambdas, function types and `match` arms have `->` (`x -> x + 1`, `Fn<int, int>`), a map has `:` (`{tea: 3}`), and \"at least\" is `>=`";

#[derive(Debug, Clone, PartialEq)]
pub enum Tok {
    Ident(String),
    Int(String),
    Float(String),
    /// A string literal, escapes resolved.
    Str(String),
    /// `r"\d+"i`: a regular expression, its pattern as written (`\"` stays
    /// `\"`) and its flags.
    Regex(String, String),
    /// A string with values in it, `"Hello ${name}"`: its text parts
    /// (escapes resolved) and the tokens of each `${...}` (ending in `Eof`).
    Template(Vec<TemplatePart>),
    /// `sql"select name from users where id = ${id}"`: a SQL query or a part
    /// of one (see [`crate::sql`]), its text and the tokens of each `${...}`.
    Sql(Vec<SqlPart>),
    /// `html"<b>${name}</b>"`: the text and the code in it, in order.
    Html(Vec<SqlPart>),
    /// An atom: `#ok`, `#module`, `#"two words"` (its name).
    Atom(String),
    // keywords
    Module,
    Export,
    Pure,
    Function,
    Return,
    Let,
    If,
    Else,
    True,
    False,
    Extern,
    Unchecked,
    Match,
    For,
    While,
    Try,
    Raise,
    Const,
    // punctuation
    LBrace,
    RBrace,
    LParen,
    RParen,
    LBracket,
    RBracket,
    Colon,
    Semi,
    Comma,
    Dot,
    // operators
    Plus,
    Minus,
    Star,
    Slash,
    Percent,
    Assign,
    EqEq,
    NotEq,
    Lt,
    Le,
    Gt,
    Ge,
    AndAnd,
    /// `&`, between the interfaces of a constraint (`<T: Money & Node>`).
    Amp,
    OrOr,
    Bang,
    /// `|`: bit or in expressions; a union in types, alternatives in patterns
    Pipe,
    /// `^`: bit xor
    Caret,
    /// `~`: bit not
    Tilde,
    /// `...` in `{...m, key: value}`
    Ellipsis,
    /// `..` in a range pattern `1..9`
    DotDot,
    /// `->` in a `match` arm, a lambda `x -> x + 1`, a function type
    /// `(int) -> int`, and before a body
    Arrow,
    /// `|>`: `x |> f(y)` is `f(x, y)`
    PipeGt,
    /// `?` after a value: `find(id)?`
    Question,
    /// `??`, always the operator: `value??` is not `(value?)?`.
    Default,
    /// `@` before an annotation: `@Http.get("/orders")`
    At,
    Eof,
}

impl Tok {
    pub fn describe(&self) -> String {
        match self {
            Tok::Ident(s) => format!("identifier `{s}`"),
            Tok::Int(s) | Tok::Float(s) => format!("number `{s}`"),
            Tok::Str(_) | Tok::Template(_) => "string literal".to_string(),
            Tok::Regex(..) => "regex literal".to_string(),
            Tok::Sql(_) => "sql literal".to_string(),
            Tok::Html(_) => "html literal".to_string(),
            Tok::Atom(a) => format!("atom `#{}`", crate::ast::atom_text(a)),
            Tok::Eof => "end of file".to_string(),
            other => format!("`{}`", other.symbol()),
        }
    }

    /// The text of a keyword token (`module`, `if`, ...), which can still be
    /// a map key (`{module: 1}`) or a field (`m.module`).
    pub fn keyword(&self) -> Option<&'static str> {
        match self {
            Tok::Module | Tok::Export | Tok::Pure | Tok::Function | Tok::Return | Tok::Let | Tok::If | Tok::Else
            | Tok::True | Tok::False | Tok::Extern | Tok::Unchecked | Tok::Match | Tok::For | Tok::While | Tok::Const | Tok::Try | Tok::Raise => Some(self.symbol()),
            _ => None,
        }
    }

    fn symbol(&self) -> &'static str {
        match self {
            Tok::Module => "module",
            Tok::Export => "export",
            Tok::Pure => "pure",
            Tok::Function => "function",
            Tok::Return => "return",
            Tok::Let => "let",
            Tok::If => "if",
            Tok::Else => "else",
            Tok::True => "true",
            Tok::False => "false",
            Tok::Extern => "extern",
            Tok::Unchecked => "unchecked",
            Tok::Match => "match",
            Tok::For => "for",
            Tok::While => "while",
            Tok::Try => "try",
            Tok::Raise => "raise",
            Tok::Const => "const",
            Tok::LBracket => "[",
            Tok::RBracket => "]",
            Tok::LBrace => "{",
            Tok::RBrace => "}",
            Tok::LParen => "(",
            Tok::RParen => ")",
            Tok::Colon => ":",
            Tok::Semi => ";",
            Tok::Comma => ",",
            Tok::Dot => ".",
            Tok::Plus => "+",
            Tok::Minus => "-",
            Tok::Star => "*",
            Tok::Slash => "/",
            Tok::Percent => "%",
            Tok::Assign => "=",
            Tok::EqEq => "==",
            Tok::NotEq => "!=",
            Tok::Lt => "<",
            Tok::Le => "<=",
            Tok::Gt => ">",
            Tok::Ge => ">=",
            Tok::AndAnd => "&&",
            Tok::Amp => "&",
            Tok::OrOr => "||",
            Tok::Bang => "!",
            Tok::Pipe => "|",
            Tok::Caret => "^",
            Tok::Tilde => "~",
            Tok::Ellipsis => "...",
            Tok::DotDot => "..",
            Tok::Arrow => "->",
            Tok::PipeGt => "|>",
            Tok::Question => "?",
            Tok::Default => "??",
            Tok::At => "@",
            Tok::Ident(_) | Tok::Int(_) | Tok::Float(_) | Tok::Str(_) | Tok::Template(_) | Tok::Regex(..) | Tok::Sql(_) | Tok::Html(_) | Tok::Atom(_) | Tok::Eof => "?",
        }
    }
}

/// A part of a [`Tok::Template`].
#[derive(Debug, Clone, PartialEq)]
pub enum TemplatePart {
    Text(String),
    /// The tokens between `${` and `}`, with their own spans, then `Eof`.
    Code(Vec<Token>),
}

/// A part of a [`Tok::Sql`] or [`Tok::Html`].
#[derive(Debug, Clone, PartialEq)]
pub enum SqlPart {
    /// Text, and where each of its characters is in the source (the
    /// errors of the SQL and HTML checks point into the text).
    Text(String, Vec<Span>),
    /// The tokens between `${` and `}`, then `Eof`, and where the `${` is.
    Code(Vec<Token>, Span),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Token {
    pub tok: Tok,
    pub span: Span,
    /// The `///` lines right above the token, without the slashes (and one
    /// space after them), and where the first one is: the documentation of
    /// the declaration the token starts.
    pub doc: Option<(Span, String)>,
}

/// Whether `"""` is at `i`.
fn triple_at(chars: &[char], i: usize) -> bool {
    chars.get(i..i + 3).is_some_and(|q| q == ['"'; 3])
}

/// Whether the `sql` or `html` of a literal is right before `i`.
fn long_sigil_before(chars: &[char], i: usize) -> bool {
    ["sql", "html"].iter().any(|w| {
        let n = w.len();
        i >= n && chars[i - n..i].iter().copied().eq(w.chars()) && !(i > n && (chars[i - n - 1].is_ascii_alphanumeric() || chars[i - n - 1] == '_'))
    })
}

/// The index of the quote (the first of `"""`) that ends the string whose
/// text starts at `i`; `None` when nothing does. Of more than three quotes
/// the last three end a `"""`. `lines`: whether it may span lines.
fn string_end(chars: &[char], mut i: usize, triple: bool, lines: bool, level: usize) -> std::result::Result<Option<usize>, String> {
    while i < chars.len() {
        match chars[i] {
            '\n' if !lines => return Ok(None),
            '"' if !triple || (triple_at(chars, i) && chars.get(i + 3) != Some(&'"')) => return Ok(Some(i)),
            '\\' => i += 1,
            '$' if chars.get(i + 1) == Some(&'{') => i = template_end(chars, i + 2, lines, level + 1)?,
            _ => {}
        }
        i += 1;
    }
    Ok(None)
}

/// The index of the `}` that ends a `${` whose code starts at `i`: braces
/// nest, and strings inside (with their own `${...}`) are skipped. The code
/// stays on its line, unless it is in a literal of several `lines`. `level`:
/// how many `${` are around it, itself included.
fn template_end(chars: &[char], mut i: usize, lines: bool, level: usize) -> std::result::Result<usize, String> {
    if level > crate::nesting::MAX {
        return Err(crate::nesting::too_deep(crate::nesting::Kind::Template, Span::default()).message);
    }
    let unended = || format!("`${{` is not closed with `}}`{}", if lines { "" } else { " on this line" });
    let mut depth = 0;
    while i < chars.len() && (lines || chars[i] != '\n') {
        match chars[i] {
            '{' => depth += 1,
            '}' if depth == 0 => return Ok(i),
            '}' => depth -= 1,
            '/' if lines && chars.get(i + 1) == Some(&'/') => {
                while i + 1 < chars.len() && chars[i + 1] != '\n' {
                    i += 1;
                }
            }
            '"' => {
                let triple = triple_at(chars, i);
                let long = lines && (triple || long_sigil_before(chars, i));
                let quotes = if triple { 3 } else { 1 };
                i = string_end(chars, i + quotes, triple, long, level)?.ok_or_else(unended)? + quotes - 1;
            }
            _ => {}
        }
        i += 1;
    }
    Err(unended())
}

/// Every span of `tokens`, also of the code in strings, through `f`.
fn move_spans(tokens: &mut [Token], f: &dyn Fn(Span) -> Span) {
    for t in tokens {
        t.span = f(t.span);
        if let Some((span, _)) = &mut t.doc {
            *span = f(*span);
        }
        match &mut t.tok {
            Tok::Template(parts) => {
                for p in parts {
                    if let TemplatePart::Code(code) = p {
                        move_spans(code, f);
                    }
                }
            }
            Tok::Sql(parts) | Tok::Html(parts) => {
                for p in parts {
                    match p {
                        SqlPart::Text(_, at) => at.iter_mut().for_each(|s| *s = f(*s)),
                        SqlPart::Code(code, at) => {
                            move_spans(code, f);
                            *at = f(*at);
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

/// The tokens of the code between a `${` at `open` and its `}`.
fn lex_code(code: &[char], open: Span) -> Result<Vec<Token>> {
    let code: String = code.iter().collect();
    if code.trim().is_empty() {
        return Err(CompileError::new("`${}` needs an expression inside: `${name}`", open));
    }
    // The code starts two characters after `open`.
    let place = |s: Span| match s.line {
        1 => Span { line: open.line, col: s.col + open.col + 1, ..s },
        n => Span { line: open.line + n - 1, ..s },
    };
    match lex(&code) {
        Ok(mut tokens) => {
            move_spans(&mut tokens, &place);
            Ok(tokens)
        }
        Err(mut e) => {
            e.span = place(e.span);
            Err(e)
        }
    }
}

/// What the escape `\c` of a string writes.
fn escape(c: char) -> Option<char> {
    Some(match c {
        'n' => '\n',
        't' => '\t',
        'r' => '\r',
        '0' => '\0',
        // (`\${` writes `${`.)
        '\\' | '"' | '$' => c,
        _ => return None,
    })
}

fn unknown_escape(c: char, at: Span) -> CompileError {
    CompileError::new(format!("unknown escape `\\{c}` (supported: \\n \\t \\r \\0 \\\\ \\\" \\$)"), at)
}

/// A literal that may span lines: `sql"..."`, `html"..."`, and `"""..."""`
/// alone or after one of them.
#[derive(Clone, Copy, PartialEq)]
enum Long {
    Str,
    Sql,
    Html,
}

/// Reads the literal whose opening quote is at `i` (`line`, `col`): its
/// parts, and the index and place after it. `start` is the whole literal's.
///
/// The text of a `"""` starts on its own line, or is on one line. In the
/// first form the closing `"""` is on a line of its own, whose indentation
/// is taken off every line; the line breaks next to the quotes are not part
/// of the text.
fn long_literal(chars: &[char], mut i: usize, mut line: usize, mut col: usize, kind: Long, start: Span) -> Result<(Vec<SqlPart>, usize, usize, usize)> {
    macro_rules! bump {
        () => {{
            let c = chars[i];
            i += 1;
            if c == '\n' {
                line += 1;
                col = 1;
            } else {
                col += 1;
            }
            c
        }};
    }
    let blank = |c: Option<&char>| matches!(c, Some(' ' | '\t'));
    let triple = triple_at(chars, i);
    for _ in 0..if triple { 3 } else { 1 } {
        bump!();
    }
    // The indentation to take off, and the last line break, where the text ends.
    let mut block: Option<(&[char], usize)> = None;
    if triple {
        let mut first = i;
        while blank(chars.get(first)) || chars.get(first) == Some(&'\r') {
            first += 1;
        }
        let end = if chars.get(first) == Some(&'\n') { Some(string_end(chars, i, true, true, 0)) } else { None };
        // One that does not end, or with an error in a `${...}`, which the
        // loop below comes to.
        if matches!(end, Some(Err(_) | Ok(None))) {
            block = Some((&[], usize::MAX));
        }
        if let Some(Ok(Some(end))) = end {
            let mut own = end;
            while blank(chars.get(own - 1)) {
                own -= 1;
            }
            if chars[own - 1] != '\n' {
                while i < end {
                    bump!();
                }
                return Err(CompileError::new("the `\"\"\"` that ends a text of several lines goes on a line of its own", Span::new(line, col)));
            }
            let text_end = if own - 1 > first && chars[own - 2] == '\r' { own - 2 } else { own - 1 };
            block = Some((&chars[own..end], text_end));
            while i < if own - 1 == first { end } else { first + 1 } {
                bump!();
            }
        }
    }
    let mut line_start = block.is_some();
    let mut parts: Vec<SqlPart> = Vec::new();
    let mut text = String::new();
    let mut at: Vec<Span> = Vec::new();
    loop {
        if i >= chars.len() {
            let what = match kind {
                Long::Str => "string",
                Long::Sql => "sql",
                Long::Html => "html",
            };
            return Err(CompileError::new(format!("unterminated {what} literal: end it with `{}`", if triple { "\"\"\"" } else { "\"" }), start));
        }
        if let Some((indent, end)) = block {
            if i == end {
                while chars[i] != '"' {
                    bump!();
                }
            } else if line_start && chars[i] != '"' {
                let spaces = chars[i..].iter().take_while(|c| blank(Some(c))).count();
                let empty = matches!(chars.get(i + spaces), Some('\n' | '\r'));
                if !empty && !chars[i..].starts_with(indent) {
                    return Err(CompileError::new(
                        "this line is indented less than the `\"\"\"` that ends the text (or with other characters): its indentation is taken off every line",
                        Span::new(line, col + spaces),
                    ));
                }
                for _ in 0..if empty { spaces.min(indent.len()) } else { indent.len() } {
                    bump!();
                }
                line_start = false;
                continue;
            }
        }
        let here = Span::new(line, col);
        if chars[i] == '"' && (!triple || (triple_at(chars, i) && chars.get(i + 3) != Some(&'"'))) {
            for _ in 0..if triple { 3 } else { 1 } {
                bump!();
            }
            break;
        }
        if chars[i] == '$' && chars.get(i + 1) == Some(&'{') {
            let end = template_end(chars, i + 2, true, 1).map_err(|m| CompileError::new(m, here))?;
            let tokens = lex_code(&chars[i + 2..end], here)?;
            parts.push(SqlPart::Text(std::mem::take(&mut text), std::mem::take(&mut at)));
            parts.push(SqlPart::Code(tokens, here));
            while i <= end {
                bump!();
            }
            line_start = false;
            continue;
        }
        line_start = false;
        match bump!() {
            '\\' if kind == Long::Str => {
                let c = chars.get(i).copied().unwrap_or(' ');
                text.push(escape(c).ok_or_else(|| unknown_escape(c, here))?);
                at.push(here);
                bump!();
            }
            '\\' if matches!(chars.get(i), Some('"' | '$')) => {
                text.push(bump!());
                at.push(here);
            }
            // (Any other backslash stays with the character after it.)
            '\\' if chars.get(i) == Some(&'\\') => {
                text.push_str("\\\\");
                at.push(here);
                at.push(Span::new(line, col));
                bump!();
            }
            '\n' if triple && block.is_none() => {
                return Err(CompileError::new("a `\"\"\"` text of several lines starts on the line after the `\"\"\"`", start));
            }
            c => {
                line_start = c == '\n';
                text.push(c);
                at.push(here);
            }
        }
    }
    parts.push(SqlPart::Text(text, at));
    parts.retain(|p| !matches!(p, SqlPart::Text(t, _) if t.is_empty()));
    Ok((parts, i, line, col))
}

/// [`lex`] for the file `file` of a group of parts (see `Span::file`).
pub fn lex_in(src: &str, file: u32) -> Result<Vec<Token>> {
    let stamp = |mut s: Span| {
        s.file = file;
        s
    };
    match lex(src) {
        Ok(mut tokens) => {
            move_spans(&mut tokens, &stamp);
            Ok(tokens)
        }
        Err(mut e) => {
            e.span = stamp(e.span);
            Err(e)
        }
    }
}

pub fn lex(src: &str) -> Result<Vec<Token>> {
    let chars: Vec<char> = src.chars().collect();
    let mut i = 0;
    let mut line = 1;
    let mut col = 1;
    let mut out = Vec::new();
    // `///` lines, by the index of the token they come before.
    let mut docs: Vec<(usize, Span, Vec<String>)> = Vec::new();
    // Set by `#"`: the string that follows is an atom's name.
    let mut atom_at: Option<Span> = None;

    macro_rules! bump {
        () => {{
            let c = chars[i];
            i += 1;
            if c == '\n' {
                line += 1;
                col = 1;
            } else {
                col += 1;
            }
            c
        }};
    }

    while i < chars.len() {
        let c = chars[i];
        let span = Span::new(line, col);

        if c.is_whitespace() {
            bump!();
            continue;
        }
        if c == '/' && chars.get(i + 1) == Some(&'/') {
            let start = i;
            while i < chars.len() && chars[i] != '\n' {
                bump!();
            }
            // `/// text`: documentation, for the next token (`////` is not).
            let text: String = chars[start..i].iter().collect();
            if let Some(doc) = text.strip_prefix("///").filter(|t| !t.starts_with('/')) {
                let doc = doc.strip_prefix(' ').unwrap_or(doc).trim_end().to_string();
                match docs.last_mut() {
                    Some((at, _, lines)) if *at == out.len() => lines.push(doc),
                    _ => docs.push((out.len(), span, vec![doc])),
                }
            }
            continue;
        }
        // `sql"select ... ${x}"`: a SQL query or a part of one, and
        // `html"<b>${x}</b>"`. They may span lines. Nothing is an escape but
        // `\"` (a `"`, for a quoted name such as `\"order\"`) and `\$` (a `$`,
        // so that `\${` is text): a backslash and the character after it stay
        // as they are, as in a regex. `${...}` is a value, as in a string.
        // `"""..."""` is a string that may span lines, with `"` in it.
        let sigil = [("sql", Long::Sql), ("html", Long::Html)].into_iter().find(|(w, _)| {
            chars[i..].iter().copied().zip(w.chars()).filter(|(a, b)| a == b).count() == w.len() && chars.get(i + w.len()) == Some(&'"')
        });
        if sigil.is_some() || triple_at(&chars, i) {
            if let Some(at) = atom_at {
                return Err(CompileError::new("an atom's name is written `#\"...\"`, on one line", at));
            }
            let (word, kind) = sigil.unwrap_or(("", Long::Str));
            let parts;
            let short = !triple_at(&chars, i + word.len());
            (parts, i, line, col) = long_literal(&chars, i + word.len(), line, col + word.len(), kind, span)?;
            // `html"<a href="/">"`: the literal ended too early.
            if kind == Long::Html && short && chars.get(i).is_some_and(|c| c.is_alphanumeric() || matches!(c, '/' | '$' | '<' | '>' | '"' | '#' | '.' | '\\')) {
                return Err(CompileError::new("the `\"` before this ends the `html\"...\"`: to have `\"` inside, write `html\"\"\"...\"\"\"`", Span::new(line, col)));
            }
            let tok = match kind {
                Long::Sql => Tok::Sql(parts),
                Long::Html => Tok::Html(parts),
                Long::Str if parts.iter().all(|p| matches!(p, SqlPart::Text(..))) => {
                    Tok::Str(parts.into_iter().map(|p| if let SqlPart::Text(t, _) = p { t } else { unreachable!() }).collect())
                }
                Long::Str => Tok::Template(
                    parts
                        .into_iter()
                        .map(|p| match p {
                            SqlPart::Text(t, _) => TemplatePart::Text(t),
                            SqlPart::Code(code, _) => TemplatePart::Code(code),
                        })
                        .collect(),
                ),
            };
            out.push(Token { tok, span, doc: None });
            continue;
        }
        // `r"\d+"i`: a regular expression. Nothing is an escape, except that
        // `\"` does not end it (the regex engine reads it as `"`).
        if c == 'r' && chars.get(i + 1) == Some(&'"') {
            bump!();
            bump!();
            let mut pattern = String::new();
            loop {
                if i >= chars.len() || chars[i] == '\n' {
                    return Err(CompileError::new("unterminated regex literal: end it with `\"` on its line", span));
                }
                let ch = bump!();
                match ch {
                    '"' => break,
                    '\\' if i < chars.len() && chars[i] != '\n' => {
                        pattern.push(ch);
                        pattern.push(bump!());
                    }
                    other => pattern.push(other),
                }
            }
            // Flags right after the closing quote.
            let mut flags = String::new();
            while i < chars.len() && (chars[i].is_ascii_alphanumeric() || chars[i] == '_') {
                let at = Span::new(line, col);
                let f = bump!();
                if !matches!(f, 'i' | 'm' | 's') {
                    return Err(CompileError::new(
                        format!("unknown regex flag `{f}`: the flags are `i` (ignore case), `m` (`^` and `$` at each line) and `s` (`.` matches a newline)"),
                        at,
                    ));
                }
                if flags.contains(f) {
                    return Err(CompileError::new(format!("regex flag `{f}` is written twice"), at));
                }
                flags.push(f);
            }
            out.push(Token { tok: Tok::Regex(pattern, flags), span, doc: None });
            continue;
        }
        // `#ok`, `#module`, `#"two words"`: an atom.
        if c == '#' {
            bump!();
            match chars.get(i) {
                Some(&n) if n.is_ascii_alphabetic() || n == '_' => {
                    let mut s = String::new();
                    while i < chars.len() && (chars[i].is_ascii_alphanumeric() || chars[i] == '_') {
                        s.push(bump!());
                    }
                    // `#valid?`, as Elixir names them.
                    if chars.get(i).is_some_and(|&c| (c == '?' && chars.get(i + 1) != Some(&'?')) || (c == '!' && chars.get(i + 1) != Some(&'='))) {
                        s.push(bump!());
                    }
                    out.push(Token { tok: Tok::Atom(s), span, doc: None });
                }
                Some('"') => atom_at = Some(span),
                _ => return Err(CompileError::new("`#` starts an atom, with its name right after it: `#ok`, `#\"two words\"`", span)),
            }
            continue;
        }
        if c.is_ascii_alphabetic() || c == '_' {
            let mut s = String::new();
            while i < chars.len() && (chars[i].is_ascii_alphanumeric() || chars[i] == '_') {
                s.push(bump!());
            }
            // Elixir-style `leap_year?` / `encode!` (not `x != y`): only valid
            // as the real name in an extern declaration; the parser checks. (In
            // `a??b` the `??` is an operator.)
            if chars.get(i).is_some_and(|&c| (c == '?' && chars.get(i + 1) != Some(&'?')) || (c == '!' && chars.get(i + 1) != Some(&'='))) {
                s.push(bump!());
            }
            let tok = match s.as_str() {
                "module" => Tok::Module,
                "export" => Tok::Export,
                "pure" => Tok::Pure,
                "function" => Tok::Function,
                "return" => Tok::Return,
                "let" => Tok::Let,
                "if" => Tok::If,
                "else" => Tok::Else,
                "true" => Tok::True,
                "false" => Tok::False,
                "extern" => Tok::Extern,
                "unchecked" => Tok::Unchecked,
                "match" => Tok::Match,
                "for" => Tok::For,
                "while" => Tok::While,
                "try" => Tok::Try,
                "raise" => Tok::Raise,
                "const" => Tok::Const,
                _ => Tok::Ident(s),
            };
            out.push(Token { tok, span, doc: None });
            continue;
        }
        // `0xFF`, `0x1_0000`: a hex number (the token holds its decimal digits).
        if c == '0' && i + 2 < chars.len() && (chars[i + 1] == 'x' || chars[i + 1] == 'X') && chars[i + 2].is_ascii_hexdigit() {
            i += 2;
            col += 2;
            let mut hex = String::new();
            while i < chars.len() && (chars[i].is_ascii_hexdigit() || chars[i] == '_') {
                if chars[i] == '_' {
                    if !(chars[i - 1].is_ascii_hexdigit() && i + 1 < chars.len() && chars[i + 1].is_ascii_hexdigit()) {
                        return Err(CompileError::new("`_` in a number goes between two digits, as in `0xFF_FF`", span));
                    }
                } else {
                    hex.push(chars[i]);
                }
                i += 1;
                col += 1;
            }
            let n = u128::from_str_radix(&hex, 16).map_err(|_| CompileError::new("this hex number is too big", span))?;
            out.push(Token { tok: Tok::Int(n.to_string()), span, doc: None });
            if i < chars.len() && (chars[i].is_ascii_alphanumeric() || chars[i] == '_') {
                return Err(CompileError::new("a hex number has the digits 0-9 and a-f", span));
            }
            continue;
        }
        // `0b1010_0001`: a binary number (the token holds its decimal digits).
        if c == '0' && i + 2 < chars.len() && (chars[i + 1] == 'b' || chars[i + 1] == 'B') && chars[i + 2].is_ascii_digit() && !matches!(chars[i + 2], '0' | '1') {
            return Err(CompileError::new("a binary number has the digits 0 and 1", span));
        }
        if c == '0' && i + 2 < chars.len() && (chars[i + 1] == 'b' || chars[i + 1] == 'B') && matches!(chars[i + 2], '0' | '1') {
            i += 2;
            col += 2;
            let mut bits = String::new();
            while i < chars.len() && matches!(chars[i], '0' | '1' | '_') {
                if chars[i] == '_' {
                    if !(matches!(chars[i - 1], '0' | '1') && matches!(chars.get(i + 1), Some('0' | '1'))) {
                        return Err(CompileError::new("`_` in a number goes between two digits, as in `0b1010_0001`", span));
                    }
                } else {
                    bits.push(chars[i]);
                }
                i += 1;
                col += 1;
            }
            let n = u128::from_str_radix(&bits, 2).map_err(|_| CompileError::new("this binary number is too big", span))?;
            out.push(Token { tok: Tok::Int(n.to_string()), span, doc: None });
            if i < chars.len() && (chars[i].is_ascii_alphanumeric() || chars[i] == '_') {
                return Err(CompileError::new("a binary number has the digits 0 and 1", span));
            }
            continue;
        }
        if c.is_ascii_digit() {
            // Digits, with single `_`s between them for readability
            // (`60_000`); the token holds the digits only.
            let digits = |i: &mut usize, s: &mut String| -> Result<usize> {
                let start = *i;
                while *i < chars.len() && (chars[*i].is_ascii_digit() || chars[*i] == '_') {
                    if chars[*i] == '_' {
                        let between = *i > 0 && chars[*i - 1].is_ascii_digit() && *i + 1 < chars.len() && chars[*i + 1].is_ascii_digit();
                        if !between {
                            return Err(CompileError::new("`_` in a number goes between two digits, as in `60_000`", span));
                        }
                    } else {
                        s.push(chars[*i]);
                    }
                    *i += 1;
                }
                Ok(*i - start)
            };
            let mut s = String::new();
            col += digits(&mut i, &mut s)?;
            let is_float = i + 1 < chars.len() && chars[i] == '.' && chars[i + 1].is_ascii_digit();
            if is_float {
                s.push(bump!());
                col += digits(&mut i, &mut s)?;
                if i < chars.len() && (chars[i] == 'e' || chars[i] == 'E') {
                    s.push(bump!());
                    if i < chars.len() && (chars[i] == '+' || chars[i] == '-') {
                        s.push(bump!());
                    }
                    if i >= chars.len() || !chars[i].is_ascii_digit() {
                        return Err(CompileError::new("malformed float exponent", span));
                    }
                    col += digits(&mut i, &mut s)?;
                }
                out.push(Token { tok: Tok::Float(s), span, doc: None });
            } else {
                out.push(Token { tok: Tok::Int(s), span, doc: None });
            }
            if i < chars.len() && (chars[i].is_ascii_alphabetic() || chars[i] == '_') {
                return Err(CompileError::new("identifiers cannot start with a digit", span));
            }
            continue;
        }

        if c == '"' {
            bump!();
            let mut s = String::new();
            let mut parts: Vec<TemplatePart> = Vec::new();
            loop {
                if i >= chars.len() || chars[i] == '\n' {
                    return Err(CompileError::new("unterminated string literal", span));
                }
                // `${expr}`: the value of `expr`, lexed on its own.
                if chars[i] == '$' && chars.get(i + 1) == Some(&'{') {
                    let open = Span::new(line, col);
                    let end = template_end(&chars, i + 2, false, 1).map_err(|m| CompileError::new(m, open))?;
                    let tokens = lex_code(&chars[i + 2..end], open)?;
                    parts.push(TemplatePart::Text(std::mem::take(&mut s)));
                    parts.push(TemplatePart::Code(tokens));
                    while i <= end {
                        bump!();
                    }
                    continue;
                }
                let ch = bump!();
                match ch {
                    '"' => break,
                    '\\' => {
                        let esc_span = Span::new(line, col - 1);
                        if i >= chars.len() {
                            return Err(CompileError::new("unterminated string literal", span));
                        }
                        let c = bump!();
                        s.push(escape(c).ok_or_else(|| unknown_escape(c, esc_span))?);
                    }
                    other => s.push(other),
                }
            }
            if let Some(at) = atom_at.take() {
                if !parts.is_empty() {
                    return Err(CompileError::new("an atom's name is fixed: `#\"...\"` cannot hold `${...}`", at));
                }
                out.push(Token { tok: Tok::Atom(s), span: at, doc: None });
            } else if parts.is_empty() {
                out.push(Token { tok: Tok::Str(s), span, doc: None });
            } else {
                parts.push(TemplatePart::Text(s));
                parts.retain(|p| !matches!(p, TemplatePart::Text(t) if t.is_empty()));
                out.push(Token { tok: Tok::Template(parts), span, doc: None });
            }
            continue;
        }

        let next = chars.get(i + 1).copied();
        let (tok, len) = match (c, next) {
            ('.', Some('.')) if chars.get(i + 2) == Some(&'.') => (Tok::Ellipsis, 3),
            ('.', Some('.')) => (Tok::DotDot, 2),
            ('-', Some('>')) => (Tok::Arrow, 2),
            ('=', Some('=')) => (Tok::EqEq, 2),
            ('=', Some('>')) => return Err(CompileError::new(OLD_ARROW, span)),
            ('!', Some('=')) => (Tok::NotEq, 2),
            ('<', Some('=')) => (Tok::Le, 2),
            ('>', Some('=')) => (Tok::Ge, 2),
            ('&', Some('&')) => (Tok::AndAnd, 2),
            ('|', Some('|')) => (Tok::OrOr, 2),
            ('|', Some('>')) => (Tok::PipeGt, 2),
            ('{', _) => (Tok::LBrace, 1),
            ('}', _) => (Tok::RBrace, 1),
            ('(', _) => (Tok::LParen, 1),
            (')', _) => (Tok::RParen, 1),
            ('[', _) => (Tok::LBracket, 1),
            (']', _) => (Tok::RBracket, 1),
            (':', _) => (Tok::Colon, 1),
            (';', _) => (Tok::Semi, 1),
            (',', _) => (Tok::Comma, 1),
            ('&', _) => (Tok::Amp, 1),
            ('.', _) => (Tok::Dot, 1),
            ('+', _) => (Tok::Plus, 1),
            ('-', _) => (Tok::Minus, 1),
            ('*', _) => (Tok::Star, 1),
            ('/', _) => (Tok::Slash, 1),
            ('%', _) => (Tok::Percent, 1),
            ('=', _) => (Tok::Assign, 1),
            ('<', _) => (Tok::Lt, 1),
            ('>', _) => (Tok::Gt, 1),
            ('!', _) => (Tok::Bang, 1),
            ('|', _) => (Tok::Pipe, 1),
            ('^', _) => (Tok::Caret, 1),
            ('~', _) => (Tok::Tilde, 1),
            ('?', Some('?')) => (Tok::Default, 2),
            ('?', _) => (Tok::Question, 1),
            ('@', _) => (Tok::At, 1),
            _ => return Err(CompileError::new(format!("unexpected character `{c}`"), span)),
        };
        for _ in 0..len {
            bump!();
        }
        out.push(Token { tok, span, doc: None });
    }

    out.push(Token { tok: Tok::Eof, span: Span::new(line, col), doc: None });
    for (at, span, lines) in docs {
        out[at].doc = Some((span, lines.join("\n")));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lexes_example() {
        let toks: Vec<Tok> = lex("export function add(x:int):int{ return x + 1.5; }")
            .unwrap()
            .into_iter()
            .map(|t| t.tok)
            .collect();
        assert_eq!(toks[0], Tok::Export);
        assert_eq!(toks[1], Tok::Function);
        assert_eq!(toks[2], Tok::Ident("add".into()));
        assert!(toks.contains(&Tok::Float("1.5".into())));
        assert_eq!(*toks.last().unwrap(), Tok::Eof);
    }

    #[test]
    fn lexes_strings_and_brackets() {
        let toks: Vec<Tok> = lex(r#"["a\"b\n", #ok, #"two words", #module, #valid?]"#).unwrap().into_iter().map(|t| t.tok).collect();
        assert_eq!(
            toks,
            [
                Tok::LBracket,
                Tok::Str("a\"b\n".into()),
                Tok::Comma,
                Tok::Atom("ok".into()),
                Tok::Comma,
                Tok::Atom("two words".into()),
                Tok::Comma,
                Tok::Atom("module".into()),
                Tok::Comma,
                Tok::Atom("valid?".into()),
                Tok::RBracket,
                Tok::Eof
            ]
        );
        assert!(lex("# ok").unwrap_err().message.contains("`#` starts an atom"));
        assert!(lex(r#"#"a ${b}""#).unwrap_err().message.contains("cannot hold `${...}`"));
        assert!(lex("\"abc").unwrap_err().message.contains("unterminated"));
        assert!(lex(r#""\q""#).unwrap_err().message.contains("unknown escape"));
    }

    #[test]
    fn lexes_templates() {
        let toks = lex(r#""a ${n + 1} b${"x${y}"}" "$5 \${c}""#).unwrap();
        let Tok::Template(parts) = &toks[0].tok else { panic!("{:?}", toks[0]) };
        assert_eq!(parts.len(), 4);
        assert_eq!(parts[0], TemplatePart::Text("a ".into()));
        let TemplatePart::Code(code) = &parts[1] else { panic!() };
        assert_eq!(code.iter().map(|t| t.tok.clone()).collect::<Vec<_>>(), [Tok::Ident("n".into()), Tok::Plus, Tok::Int("1".into()), Tok::Eof]);
        // Spans are the code's place in the line.
        assert_eq!(code[0].span, Span::new(1, 6));
        let TemplatePart::Code(nested) = &parts[3] else { panic!() };
        assert!(matches!(&nested[0].tok, Tok::Template(_)));
        assert_eq!(toks[1].tok, Tok::Str("$5 ${c}".into()));
        assert!(lex(r#""${}""#).unwrap_err().message.contains("needs an expression"));
        assert!(lex("\"${a\n}\"").unwrap_err().message.contains("not closed"));
    }

    #[test]
    fn lexes_hex_numbers() {
        let toks: Vec<Tok> = lex("0xFF 0xca_fe 0x0 0").unwrap().into_iter().map(|t| t.tok).collect();
        assert_eq!(toks, [Tok::Int("255".into()), Tok::Int("51966".into()), Tok::Int("0".into()), Tok::Int("0".into()), Tok::Eof]);
        assert!(lex("0xFG").unwrap_err().message.contains("0-9 and a-f"));
        assert!(lex("0xF_").unwrap_err().message.contains("between two digits"));
        let toks = lex("0x10 a").unwrap();
        assert_eq!(toks[1].span, Span::new(1, 6));
    }

    #[test]
    fn lexes_binary_numbers() {
        let toks: Vec<Tok> = lex("0b1010_0001 0B11 0b0 x>>1").unwrap().into_iter().map(|t| t.tok).collect();
        assert_eq!(toks[..4], [Tok::Int("161".into()), Tok::Int("3".into()), Tok::Int("0".into()), Tok::Ident("x".into())]);
        // `>>` stays two `>` (the parser joins them), as `list<list<int>>` needs.
        assert_eq!(toks[4..], [Tok::Gt, Tok::Gt, Tok::Int("1".into()), Tok::Eof]);
        assert!(lex("0b102").unwrap_err().message.contains("the digits 0 and 1"));
        assert!(lex("0b2").unwrap_err().message.contains("the digits 0 and 1"));
        assert!(lex("0b1_").unwrap_err().message.contains("between two digits"));
        assert!(lex(&format!("0b1{}", "0".repeat(128))).unwrap_err().message.contains("too big"));
        let toks: Vec<Tok> = lex("a ^ ~b").unwrap().into_iter().map(|t| t.tok).collect();
        assert_eq!(toks, [Tok::Ident("a".into()), Tok::Caret, Tok::Tilde, Tok::Ident("b".into()), Tok::Eof]);
    }

    #[test]
    fn lexes_sql_literals() {
        // It spans lines; `\"` is a `"` and `\$` a `$`, and any other backslash
        // stays with the character after it.
        let toks = lex("sql\"select a,\n  \\\"b\\\" ${x + 1} '\\_' \\${y}\" z").unwrap();
        let Tok::Sql(parts) = &toks[0].tok else { panic!("{:?}", toks[0]) };
        assert_eq!(parts.len(), 3);
        let SqlPart::Text(text, at) = &parts[0] else { panic!("{parts:?}") };
        assert_eq!(text, "select a,\n  \"b\" ");
        // A place for each character, on the second line too.
        assert_eq!(at.len(), text.chars().count());
        assert_eq!(at[0], Span::new(1, 5));
        assert_eq!(at[text.find('b').unwrap()], Span::new(2, 5));
        let SqlPart::Code(code, open) = &parts[1] else { panic!("{parts:?}") };
        assert_eq!(*open, Span::new(2, 9));
        assert_eq!(code.iter().map(|t| t.tok.clone()).collect::<Vec<_>>(), [Tok::Ident("x".into()), Tok::Plus, Tok::Int("1".into()), Tok::Eof]);
        assert_eq!(code[0].span, Span::new(2, 11));
        assert!(matches!(&parts[2], SqlPart::Text(t, _) if t == " '\\_' ${y}"));
        assert_eq!(toks[1].tok, Tok::Ident("z".into()));
        assert_eq!(toks[1].span, Span::new(2, 30));
        // No empty text around a `${...}`, and none at all in `sql""`.
        let toks = lex("sql\"${a}\" sql\"\"").unwrap();
        assert!(matches!(&toks[0].tok, Tok::Sql(parts) if parts.len() == 1));
        assert_eq!(toks[1].tok, Tok::Sql(Vec::new()));
        // Only `sql` right before the quote: `mysql "a"` and `sql "a"` are a
        // name and a string.
        let toks: Vec<Tok> = lex("mysql\"a\" sql \"a\"").unwrap().into_iter().map(|t| t.tok).collect();
        assert_eq!(toks, [Tok::Ident("mysql".into()), Tok::Str("a".into()), Tok::Ident("sql".into()), Tok::Str("a".into()), Tok::Eof]);
        assert!(lex("sql\"select\n1").unwrap_err().message.contains("unterminated sql literal"));
        assert!(lex("sql\"${}\"").unwrap_err().message.contains("needs an expression"));
        assert!(lex("sql\"${a\n").unwrap_err().message.contains("not closed"));
    }

    #[test]
    fn lexes_long_strings() {
        let text = |src: &str| match lex(src).map(|t| t[0].tok.clone()) {
            Ok(Tok::Str(s)) => Ok(s),
            Ok(t) => panic!("{t:?}"),
            Err(e) => Err((e.message, e.span.line, e.span.col)),
        };
        assert_eq!(text(r#""""a "b" \"""\n""""#), Ok("a \"b\" \"\"\"\n".into()));
        assert_eq!(text("\"\"\"\"a\"\"\"\""), Ok("\"a\"".into()));
        assert_eq!(text("\"\"\"\"\"\""), Ok("".into()));
        // The closing line's indentation is taken off; an empty line needs none.
        assert_eq!(text("\"\"\"\n    a\n\n      b \n    \"\"\""), Ok("a\n\n  b ".into()));
        assert_eq!(text("\"\"\"  \n  a\n\n  \"\"\""), Ok("a\n".into()));
        assert_eq!(text("\"\"\"\r\n  a\r\n  b\r\n  \"\"\""), Ok("a\r\nb".into()));
        assert_eq!(text("\"\"\"\n\"\"\""), Ok("".into()));
        assert_eq!(text("\"\"\"\n  \"a\"\n  \"\"\""), Ok("\"a\"".into()));
        let error = |src: &str, message: &str, line: usize, col: usize| {
            let (m, l, c) = text(src).unwrap_err();
            assert!(m.contains(message) && (l, c) == (line, col), "{m} at {l}:{c}");
        };
        error("\"\"\"\n    a\n   b\n    \"\"\"", "indented less", 3, 4);
        error("\"\"\"\n\ta\n    \"\"\"", "indented less", 2, 2);
        error("\"\"\"\n  a\"\"\"", "goes on a line of its own", 2, 4);
        error("\"\"\"a\n\"\"\"", "starts on the line after", 1, 1);
        error("\"\"\"\n  a\n", "unterminated string literal: end it with `\"\"\"`", 1, 1);
        error("\"\"\"\\q\"\"\"", "unknown escape `\\q`", 1, 4);
        // Code over several lines, with strings of its own.
        let toks = lex("\"\"\"\n  x ${f(\"}\",\n   \"\"\"}\"\"\") // }\n + b}!\n  \"\"\" c").unwrap();
        let Tok::Template(parts) = &toks[0].tok else { panic!() };
        assert!(matches!(&parts[..], [TemplatePart::Text(a), TemplatePart::Code(_), TemplatePart::Text(b)] if a == "x " && b == "!"));
        let TemplatePart::Code(code) = &parts[1] else { panic!() };
        assert_eq!((code[0].span, code[2].span), (Span::new(2, 7), Span::new(2, 9)));
        let b = code.iter().find(|t| t.tok == Tok::Ident("b".into())).unwrap();
        assert_eq!((b.span, toks[1].span), (Span::new(4, 4), Span::new(5, 7)));
        // `sql` and `html` too, and nothing else.
        assert_eq!(lex("sql\"\"\"\n  a\n  \"\"\"").unwrap()[0].tok, Tok::Sql(vec![SqlPart::Text("a".into(), vec![Span::new(2, 3)])]));
        assert!(matches!(&lex("html\"\"\"<a b=\"c\">\"\"\"").unwrap()[0].tok, Tok::Html(p) if p.len() == 1));
        assert!(lex("html\"<a b=\"c\">\"").unwrap_err().message.contains("write `html\"\"\"...\"\"\"`"));
        assert!(lex("#\"\"\"a\"\"\"").unwrap_err().message.contains("an atom's name"));
    }

    #[test]
    fn tracks_positions() {
        let toks = lex("a\n  b").unwrap();
        assert_eq!(toks[1].span, Span::new(2, 3));
    }
}
