//! Turns Potion source text into tokens.

use crate::error::{CompileError, Result, Span};

#[derive(Debug, Clone, PartialEq)]
pub enum Tok {
    Ident(String),
    Int(String),
    Float(String),
    /// A string literal, escapes resolved.
    Str(String),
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
    OrOr,
    Bang,
    /// `|`: only to point `{m | k: v}` at `{...m, k: v}`
    Pipe,
    /// `...` in `{...m, key: value}`
    Ellipsis,
    /// `..` in a range pattern `1..9`
    DotDot,
    /// `->` in a `match` arm
    Arrow,
    /// `=>` in a lambda `(x) => x + 1` and a function type `(int) => int`
    FatArrow,
    /// `|>`: `x |> f(y)` is `f(x, y)`
    PipeGt,
    /// `?` after a value: `find(id)?`
    Question,
    Eof,
}

impl Tok {
    pub fn describe(&self) -> String {
        match self {
            Tok::Ident(s) => format!("identifier `{s}`"),
            Tok::Int(s) | Tok::Float(s) => format!("number `{s}`"),
            Tok::Str(_) => "string literal".to_string(),
            Tok::Eof => "end of file".to_string(),
            other => format!("`{}`", other.symbol()),
        }
    }

    /// The text of a keyword token (`module`, `if`, ...), which can still be
    /// an atom (`:module`), a map key (`{module: 1}`) or a field (`m.module`).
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
            Tok::OrOr => "||",
            Tok::Bang => "!",
            Tok::Pipe => "|",
            Tok::Ellipsis => "...",
            Tok::DotDot => "..",
            Tok::Arrow => "->",
            Tok::FatArrow => "=>",
            Tok::PipeGt => "|>",
            Tok::Question => "?",
            Tok::Ident(_) | Tok::Int(_) | Tok::Float(_) | Tok::Str(_) | Tok::Eof => "?",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Token {
    pub tok: Tok,
    pub span: Span,
}

pub fn lex(src: &str) -> Result<Vec<Token>> {
    let chars: Vec<char> = src.chars().collect();
    let mut i = 0;
    let mut line = 1;
    let mut col = 1;
    let mut out = Vec::new();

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
            while i < chars.len() && chars[i] != '\n' {
                bump!();
            }
            continue;
        }
        if c.is_ascii_alphabetic() || c == '_' {
            let mut s = String::new();
            while i < chars.len() && (chars[i].is_ascii_alphanumeric() || chars[i] == '_') {
                s.push(bump!());
            }
            // Elixir-style `leap_year?` / `encode!` (not `x != y`): only valid
            // as the real name in an extern declaration; the parser checks.
            if i < chars.len() && (chars[i] == '?' || (chars[i] == '!' && chars.get(i + 1) != Some(&'='))) {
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
            out.push(Token { tok, span });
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
            out.push(Token { tok: Tok::Int(n.to_string()), span });
            if i < chars.len() && (chars[i].is_ascii_alphanumeric() || chars[i] == '_') {
                return Err(CompileError::new("a hex number has the digits 0-9 and a-f", span));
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
                out.push(Token { tok: Tok::Float(s), span });
            } else {
                out.push(Token { tok: Tok::Int(s), span });
            }
            if i < chars.len() && (chars[i].is_ascii_alphabetic() || chars[i] == '_') {
                return Err(CompileError::new("identifiers cannot start with a digit", span));
            }
            continue;
        }

        if c == '"' {
            bump!();
            let mut s = String::new();
            loop {
                if i >= chars.len() || chars[i] == '\n' {
                    return Err(CompileError::new("unterminated string literal", span));
                }
                let ch = bump!();
                match ch {
                    '"' => break,
                    '\\' => {
                        let esc_span = Span::new(line, col - 1);
                        if i >= chars.len() {
                            return Err(CompileError::new("unterminated string literal", span));
                        }
                        match bump!() {
                            'n' => s.push('\n'),
                            't' => s.push('\t'),
                            'r' => s.push('\r'),
                            '0' => s.push('\0'),
                            '\\' => s.push('\\'),
                            '"' => s.push('"'),
                            other => {
                                return Err(CompileError::new(
                                    format!("unknown escape `\\{other}` (supported: \\n \\t \\r \\0 \\\\ \\\")"),
                                    esc_span,
                                ))
                            }
                        }
                    }
                    other => s.push(other),
                }
            }
            out.push(Token { tok: Tok::Str(s), span });
            continue;
        }

        let next = chars.get(i + 1).copied();
        let (tok, len) = match (c, next) {
            ('.', Some('.')) if chars.get(i + 2) == Some(&'.') => (Tok::Ellipsis, 3),
            ('.', Some('.')) => (Tok::DotDot, 2),
            ('-', Some('>')) => (Tok::Arrow, 2),
            ('=', Some('=')) => (Tok::EqEq, 2),
            ('=', Some('>')) => (Tok::FatArrow, 2),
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
            ('?', _) => (Tok::Question, 1),
            _ => return Err(CompileError::new(format!("unexpected character `{c}`"), span)),
        };
        for _ in 0..len {
            bump!();
        }
        out.push(Token { tok, span });
    }

    out.push(Token { tok: Tok::Eof, span: Span::new(line, col) });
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
        let toks: Vec<Tok> = lex(r#"["a\"b\n", :ok]"#).unwrap().into_iter().map(|t| t.tok).collect();
        assert_eq!(
            toks,
            [Tok::LBracket, Tok::Str("a\"b\n".into()), Tok::Comma, Tok::Colon, Tok::Ident("ok".into()), Tok::RBracket, Tok::Eof]
        );
        assert!(lex("\"abc").unwrap_err().message.contains("unterminated"));
        assert!(lex(r#""\q""#).unwrap_err().message.contains("unknown escape"));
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
    fn tracks_positions() {
        let toks = lex("a\n  b").unwrap();
        assert_eq!(toks[1].span, Span::new(2, 3));
    }
}
