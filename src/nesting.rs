//! How deep a program may nest: checked on the tokens, before the parser.
//!
//! The parser and every step after it call themselves once per level, so a
//! program nested deeply enough would overflow the stack and end the
//! compiler (or the editor's language server) without a message. Each kind
//! of nesting is counted by itself: parentheses, square brackets, braces,
//! strings inside `${...}` and types. Past [`WARN`] levels there is a
//! warning, past [`MAX`] an error.
//!
//! Operators need no brackets to go deep (`a + b + c`, `!!!a`,
//! `a.b().c()`, `c ? 1 : d ? 2 : 3`, `else if`), and long chains of them are
//! easy to read, so they have a wider limit, [`MAX_CHAIN`], with no warning.
//!
//! The lexer lexes `${...}` with itself and the parser reads types with
//! lookahead, so these two count in the lexer and in `Parser::ty`.

use crate::error::{CompileError, Result, Span, Warning};
use crate::lexer::{SqlPart, TemplatePart, Tok, Token};

/// Levels of one kind of nesting without a warning.
pub const WARN: usize = 20;
/// Levels of one kind of nesting without an error.
pub const MAX: usize = 30;
/// Levels in all: operators one after another, and the brackets around them.
pub const MAX_CHAIN: usize = 300;

/// What nests, as the messages call it.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum Kind {
    Paren,
    Bracket,
    Brace,
    Template,
    Type,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Kind::Paren => "parentheses",
            Kind::Bracket => "square brackets",
            Kind::Brace => "braces",
            Kind::Template => "strings inside `${...}`",
            Kind::Type => "types",
        }
    }

    fn advice(self) -> &'static str {
        match self {
            Kind::Brace => "move the inner blocks to functions of their own",
            Kind::Type => "give the inner types names (`type Row = ...;`)",
            _ => "give the inner parts names (`const part = ...;`) or move them to a function",
        }
    }
}

pub fn too_deep(kind: Kind, span: Span) -> CompileError {
    CompileError::new(format!("this is too complex: {} nested more than {MAX} deep; {}", kind.name(), kind.advice()), span)
}

pub fn warning(kind: Kind, span: Span) -> Warning {
    Warning::new(crate::allow::Kind::TooComplex, format!("this is too complex: {} nested more than {WARN} deep (more than {MAX} is an error); {}", kind.name(), kind.advice()), span)
}

/// An open bracket (or the file, or the code of a `${...}`).
struct Open {
    kind: Option<Kind>,
    /// For the element being read (a statement, an argument, ...): its
    /// binary operators, the postfix and unary ones of the operand being
    /// read and of the longest one before it, and the deepest bracket.
    binary: usize,
    operand: usize,
    longest: usize,
    inside: usize,
    /// The deepest element so far.
    deepest: usize,
    /// `[...a, ...b]` nests once per spread.
    spreads: usize,
}

impl Open {
    fn new(kind: Option<Kind>) -> Open {
        Open { kind, binary: 0, operand: 0, longest: 0, inside: 0, deepest: 0, spreads: 0 }
    }

    /// No less than the levels of the tree the parser makes of this.
    fn levels(&self) -> usize {
        self.deepest.max(self.binary + self.longest.max(self.operand) + self.inside) + self.spreads
    }

    fn next_element(&mut self) {
        self.deepest = self.levels() - self.spreads;
        (self.binary, self.operand, self.longest, self.inside) = (0, 0, 0, 0);
    }
}

/// Checks a file's tokens: the nesting to warn about, or the error.
pub fn check(tokens: &[Token]) -> Result<Vec<(Kind, Span)>> {
    let mut found = Vec::new();
    levels(tokens, &mut [0; 4], &mut found)?;
    Ok(found)
}

/// `depth`: the open parentheses, square brackets, braces and `${...}`, also
/// of the code around this one. (Calls itself for `${...}` only, which the lexer
/// has limited.)
fn levels(tokens: &[Token], depth: &mut [usize; 4], found: &mut Vec<(Kind, Span)>) -> Result<usize> {
    let mut open = vec![Open::new(None)];
    let before = *depth;
    let mut last: Option<&Tok> = None;
    for (i, t) in tokens.iter().enumerate() {
        let next = tokens.get(i + 1).map(|t| &t.tok);
        let after_value = matches!(last, Some(Tok::Ident(_) | Tok::Str(_) | Tok::Template(_) | Tok::RParen | Tok::RBracket | Tok::Question));
        let nested = open.len() > 1;
        let top = open.last_mut().expect("the file stays open");
        match &t.tok {
            Tok::LParen | Tok::LBracket | Tok::LBrace => {
                if after_value && t.tok != Tok::LBrace {
                    top.operand += 1; // f(x)(y), m[a][b], (int) (int) x
                }
                let kind = match t.tok {
                    Tok::LParen => Kind::Paren,
                    Tok::LBracket => Kind::Bracket,
                    _ => Kind::Brace,
                };
                let n = &mut depth[kind as usize];
                *n += 1;
                if *n > MAX {
                    return Err(too_deep(kind, t.span));
                }
                if *n == WARN + 1 {
                    found.push((kind, t.span));
                }
                open.push(Open::new(Some(kind)));
            }
            Tok::RParen | Tok::RBracket | Tok::RBrace if nested => {
                let closed = open.pop().expect("more than the file");
                if let Some(kind) = closed.kind {
                    depth[kind as usize] -= 1;
                }
                let top = open.last_mut().expect("the file stays open");
                top.inside = top.inside.max(closed.levels() + 1);
                // A block ends its statement (or `match` arm), but for an
                // `else` or an operator after it.
                if t.tok == Tok::RBrace && !next.is_some_and(continues) {
                    top.next_element();
                }
            }
            Tok::Comma | Tok::Semi => top.next_element(),
            Tok::Ellipsis => top.spreads += 1,
            Tok::Bang | Tok::Tilde | Tok::Try | Tok::Raise | Tok::Dot => top.operand += 1,
            // `spawn spawn f()`, `x as y as z`; `x?` is one name to the lexer.
            Tok::Ident(n) => {
                top.operand += usize::from(matches!(last, Some(Tok::Ident(_)))) + n.len() - n.trim_end_matches('?').len();
            }
            Tok::Template(parts) => {
                for p in parts {
                    if let TemplatePart::Code(code) = p {
                        let inner = in_string(code, t.span, depth, found)?;
                        top.inside = top.inside.max(inner + 1);
                    }
                }
            }
            Tok::Sql(parts) | Tok::Html(parts) => {
                for p in parts {
                    if let SqlPart::Code(code, _) = p {
                        let inner = in_string(code, t.span, depth, found)?;
                        top.inside = top.inside.max(inner + 1);
                    }
                }
            }
            tok if tok == &Tok::Else || operator(tok) => {
                top.binary += 1;
                top.longest = top.longest.max(top.operand);
                top.operand = 0;
            }
            _ => {}
        }
        if open.last().expect("the file stays open").levels() > MAX_CHAIN {
            return Err(CompileError::new(
                format!("this is too complex: more than {MAX_CHAIN} levels deep (operators one after another, `else if`s and the brackets around them); give parts of it names (`const part = ...;`), or use a list or a `match`"),
                t.span,
            ));
        }
        last = Some(&t.tok);
    }
    *depth = before; // (unclosed brackets: the parser's error)
    // Brackets left open: every one is a level.
    Ok(open.iter().rev().fold(0, |inner, o| o.levels().max(inner + 1)))
}

/// The code of a `${...}` in the string at `span`.
fn in_string(code: &[Token], span: Span, depth: &mut [usize; 4], found: &mut Vec<(Kind, Span)>) -> Result<usize> {
    let n = Kind::Template as usize;
    depth[n] += 1;
    if depth[n] == WARN + 1 && !found.contains(&(Kind::Template, span)) {
        found.push((Kind::Template, span));
    }
    let inner = levels(code, depth, found);
    depth[n] -= 1;
    inner
}

fn operator(t: &Tok) -> bool {
    use Tok::*;
    matches!(
        t,
        Plus | Minus | Star | Slash | Percent | EqEq | NotEq | Lt | Le | Gt | Ge | AndAnd | Amp | OrOr | Pipe | Caret | PipeGt | Arrow | Question | Default
    )
}

/// Whether `t` after a `}` goes on with the same statement. (A `-` or `#ok`
/// starts the next `match` arm.)
fn continues(t: &Tok) -> bool {
    matches!(t, Tok::Else | Tok::Dot | Tok::Colon) || operator(t) && *t != Tok::Minus
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lexer::lex;

    fn at(n: usize, open: &str, middle: &str, close: &str) -> String {
        format!("{}{middle}{}", open.repeat(n), close.repeat(n))
    }

    #[test]
    fn brackets_warn_then_fail() {
        for (open, middle, close, name) in [("(", "a", ")", "parentheses"), ("[", "a", "]", "square brackets"), ("{a: ", "a", "}", "braces"), ("f(", "a", ")", "parentheses")] {
            let warned = |n| check(&lex(&at(n, open, middle, close)).unwrap()).unwrap();
            assert!(warned(WARN).is_empty());
            for n in [WARN + 1, MAX] {
                let found = warned(n);
                assert_eq!(found.len(), 1, "{open} {n}");
                assert_eq!(found[0].1.col, WARN * open.len() + open.trim_end_matches("a: ").len());
            }
            for n in [MAX + 1, 100_000] {
                let e = check(&lex(&at(n, open, middle, close)).unwrap()).unwrap_err();
                assert!(e.message.contains(&format!("{name} nested more than 30 deep")), "{}", e.message);
                assert_eq!(e.span.col, MAX * open.len() + open.trim_end_matches("a: ").len());
            }
        }
        // Side by side is not nested; the kinds count by themselves.
        let side = "(a) + [b] ".repeat(100);
        assert!(check(&lex(&side.trim_end().replace("] (", "] + (")).unwrap()).unwrap().is_empty());
        assert!(check(&lex(&at(WARN, "([{a: ", "a", "}])")).unwrap()).unwrap().is_empty());
        // The brackets around a `${...}` count inside it.
        let split = format!("{}\"${{{}}}\"{}", "(".repeat(15), at(16, "(", "a", ")"), ")".repeat(15));
        assert!(check(&lex(&split).unwrap()).unwrap_err().message.contains("parentheses"));
    }

    #[test]
    fn strings_in_strings() {
        for (n, warnings) in [(WARN, 0), (WARN + 1, 1), (MAX, 1)] {
            assert_eq!(check(&lex(&at(n, "\"${", "a", "}\"")).unwrap()).unwrap().len(), warnings, "{n}");
        }
        for n in [MAX + 1, 100_000] {
            let e = lex(&at(n, "\"${", "a", "}\"")).unwrap_err();
            assert!(e.message.contains("strings inside `${...}` nested more than 30 deep"), "{}", e.message);
        }
    }

    #[test]
    fn chains() {
        for link in ["a + ", "!", "- ", "try ", "a ? b : ", "(int) ", "(x: int) -> ", "x -> ", "a && ", "f() |> ", "a.", "spawn ", "raise ", "if (a) {} else ", "a | ", "a ?? "] {
            assert!(check(&lex(&format!("{}a", link.repeat(100))).unwrap()).is_ok(), "{link}");
            let e = check(&lex(&format!("{}a", link.repeat(MAX_CHAIN + 1))).unwrap()).expect_err(link);
            assert!(e.message.contains("more than 300 levels deep"), "{}", e.message);
        }
        for link in ["[1]", "? ", ".b()", "(1)"] {
            assert!(check(&lex(&format!("a{}", link.repeat(MAX_CHAIN + 1))).unwrap()).is_err(), "{link}");
        }
        // Inside each other they add up.
        let nested = format!("{}a{}", format!("({}", "a + ".repeat(15)).repeat(25), ")".repeat(25));
        assert!(check(&lex(&nested).unwrap()).is_err());
        // One after another they do not.
        for many in ["a = b + c.d;", "if (a) { b(); } else { c(); }", "if (a) { b(); } ", "-1 | 2 -> { a(); } ", "(a, b) | c -> { d(); } ", "a.b + 1, ", "module A { } "] {
            assert!(check(&lex(&many.repeat(5000)).unwrap()).unwrap().is_empty(), "{many}");
        }
    }
}
