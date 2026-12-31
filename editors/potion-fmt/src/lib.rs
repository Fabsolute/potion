//! Formatter for Potion source code.
//!
//! Works on a comment-preserving token stream (the compiler's lexer drops
//! comments), so it never needs a full parse and keeps working when the
//! language grows. Safety net: the formatted output must lex to exactly the
//! same tokens (comments included) as the input, otherwise an error is
//! returned and the input is left alone.
//!
//! Style: 4-space indent, one statement per line, `{` on the same line,
//! `} else {` on one line, spaces around binary operators, `x: int`,
//! at most one blank line in a row, file ends with a single newline.

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kind {
    Word,
    Number,
    Punct,
    Comment,
    /// `"text"`, escapes kept verbatim.
    Str,
    /// `:ok`, `:"two words"`.
    Atom,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Token {
    pub kind: Kind,
    pub text: String,
    /// Number of line breaks between the previous token and this one.
    pub newlines_before: usize,
    /// 1-based line of the token's first character.
    pub line: usize,
    /// 0-based column (in chars) of the token's first character.
    pub col: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormatError {
    pub message: String,
    pub line: usize,
}

impl std::fmt::Display for FormatError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "line {}: {}", self.line, self.message)
    }
}

impl std::error::Error for FormatError {}

const TWO_CHAR_OPS: [&str; 11] = ["==", "!=", "<=", ">=", "&&", "||", "|>", "->", "=>", "..", "??"];
const ONE_CHAR_PUNCT: &str = "+-*/%=<>!(){}:;,.[]|&?#~^@";

/// Whether `line` (up to a `>>=`) leaves a `<` open: `list<list<int>>= []`.
fn open_generic(line: &[char]) -> bool {
    // (this statement only, and not `<<`)
    let from = line.iter().rposition(|c| matches!(c, ';' | '{' | '}')).map_or(0, |p| p + 1);
    let text: String = line[from..].iter().collect::<String>().replace("<<", "");
    text.matches('<').count() > text.matches('>').count()
}

/// Whether the `>>` at `i` shifts right rather than closing two generics
/// (`list<list<int>>`): written with a space before it, or with an operand
/// right after it (`x >> 1`, `x>>n`). A generic's close is followed by `(`,
/// `)`, `,`, `;`, `=`, `{` or `->`.
fn shift_right(chars: &[char], i: usize) -> bool {
    if i > 0 && chars[i - 1].is_whitespace() {
        return true;
    }
    let next = chars[i + 2..].iter().find(|c| !matches!(c, ' ' | '\t'));
    next.is_some_and(|c| c.is_alphanumeric() || matches!(c, '_' | '~' | '"' | '#'))
}

pub fn tokenize(src: &str) -> Result<Vec<Token>, FormatError> {
    let chars: Vec<char> = src.chars().collect();
    let mut out: Vec<Token> = Vec::new();
    let mut i = 0;
    let mut line = 1;
    let mut line_start = 0;
    let mut newlines = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '\n' {
            line += 1;
            newlines += 1;
            i += 1;
            line_start = i;
            continue;
        }
        if c.is_whitespace() {
            i += 1;
            continue;
        }
        let start = i;
        // A `:` starts an atom where a value is expected (`return :ok`), and is
        // a type annotation after a name or `)` (`x: int`, `f(): int`).
        let atom_context = match out.last() {
            None => true,
            Some(p) => match p.kind {
                Kind::Punct => !matches!(p.text.as_str(), ")" | "]" | ">"),
                // `user? :big : :small`: a conditional's `?`
                Kind::Word => (KEYWORDS.contains(&p.text.as_str()) && !matches!(p.text.as_str(), "true" | "false")) || (p.text.len() > 1 && p.text.ends_with('?')),
                _ => false,
            },
        };
        // `#ok`, `#"two words"`; an old `:ok` is read too, and written `#ok`.
        let starts_atom = (c == '#' || (c == ':' && atom_context))
            && chars.get(i + 1).is_some_and(|n| n.is_alphabetic() || *n == '_' || *n == '"');
        let sigil = ["sql", "html"].into_iter().find(|w| {
            chars[i..].iter().copied().take(w.len()).eq(w.chars()) && chars.get(i + w.len()) == Some(&'"')
        });
        let kind = if sigil.is_some() || triple_at(&chars, i) {
            // `sql"..."`, `html"..."` and `"""..."""`: kept exactly as
            // written, over several lines. Moving a line of a `"""` against
            // its closing line would change the text.
            let at = i + sigil.map_or(0, |w| w.len());
            let triple = triple_at(&chars, at);
            i = match long_end(&chars, at + if triple { 3 } else { 1 }, triple) {
                Some(end) => end,
                None => {
                    let what = sigil.map_or("\"\"\"".to_string(), |w| format!("{w}"));
                    return Err(FormatError { message: format!("unterminated {what} literal"), line });
                }
            };
            // (its lines count for the tokens after it)
            if let Some(nl) = chars[start..i].iter().rposition(|&c| c == '\n') {
                let text: String = chars[start..i].iter().collect();
                out.push(Token { kind: Kind::Str, text, newlines_before: newlines, line, col: start - line_start });
                line += chars[start..i].iter().filter(|&&c| c == '\n').count();
                line_start = start + nl + 1;
                newlines = 0;
                continue;
            }
            Kind::Str
        } else if c == 'r' && chars.get(i + 1) == Some(&'"') {
            // `r"\d+"i`: a regex, raw (only `\"` does not end it), and its
            // flags right after the closing quote.
            i += 2;
            loop {
                match chars.get(i) {
                    None | Some('\n') => return Err(FormatError { message: "unterminated regex literal".into(), line }),
                    Some('"') => break,
                    Some('\\') if chars.get(i + 1).is_some_and(|n| *n != '\n') => i += 2,
                    _ => i += 1,
                }
            }
            i += 1;
            while i < chars.len() && (chars[i].is_ascii_alphanumeric() || chars[i] == '_') {
                i += 1;
            }
            Kind::Str
        } else if c == '"' || (starts_atom && chars[i + 1] == '"') {
            if starts_atom {
                i += 1;
            }
            i += 1;
            match string_end(&chars, i) {
                Some(end) => i = end,
                None => return Err(FormatError { message: "unterminated string".into(), line }),
            }
            if starts_atom { Kind::Atom } else { Kind::Str }
        } else if starts_atom {
            i += 1;
            while i < chars.len() && (chars[i].is_alphanumeric() || chars[i] == '_') {
                i += 1;
            }
            // `#valid?`, `#save!` (not `#a != b`, `#ok ?? x`)
            if i < chars.len() && ((chars[i] == '?' && chars.get(i + 1) != Some(&'?')) || (chars[i] == '!' && chars.get(i + 1) != Some(&'='))) {
                i += 1;
            }
            Kind::Atom
        } else if c == '/' && chars.get(i + 1) == Some(&'/') {
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
            Kind::Comment
        } else if c.is_alphabetic() || c == '_' {
            while i < chars.len() && (chars[i].is_alphanumeric() || chars[i] == '_') {
                i += 1;
            }
            // Elixir names: `leap_year?`, `encode!` (but `a!=1` is not-equal,
            // `user??b` is `user ?? b`).
            if (chars.get(i) == Some(&'?') && chars.get(i + 1) != Some(&'?')) || (chars.get(i) == Some(&'!') && chars.get(i + 1) != Some(&'=')) {
                i += 1;
            }
            Kind::Word
        } else if c.is_ascii_digit() {
            // Digits, with `_` only between two digits (`60_000`).
            let digits = |i: &mut usize| {
                while *i < chars.len()
                    && (chars[*i].is_ascii_digit()
                        || (chars[*i] == '_' && chars.get(*i + 1).is_some_and(|d| d.is_ascii_digit())))
                {
                    *i += 1;
                }
            };
            // `0b1010_0001`: binary digits, kept as written.
            if chars[i] == '0' && matches!(chars.get(i + 1), Some('b' | 'B')) && chars.get(i + 2).is_some_and(|d| matches!(d, '0' | '1')) {
                i += 2;
                while i < chars.len() && (matches!(chars[i], '0' | '1') || (chars[i] == '_' && chars.get(i + 1).is_some_and(|d| matches!(d, '0' | '1')))) {
                    i += 1;
                }
            // `0xCA_FE`: hex digits, kept as written.
            } else if chars[i] == '0' && matches!(chars.get(i + 1), Some('x' | 'X')) && chars.get(i + 2).is_some_and(|d| d.is_ascii_hexdigit()) {
                i += 2;
                while i < chars.len()
                    && (chars[i].is_ascii_hexdigit() || (chars[i] == '_' && chars.get(i + 1).is_some_and(|d| d.is_ascii_hexdigit())))
                {
                    i += 1;
                }
            } else {
                digits(&mut i);
            }
            if chars.get(i) == Some(&'.') && chars.get(i + 1).is_some_and(|d| d.is_ascii_digit()) {
                i += 1;
                digits(&mut i);
                if matches!(chars.get(i), Some('e' | 'E')) {
                    let mut j = i + 1;
                    if matches!(chars.get(j), Some('+' | '-')) {
                        j += 1;
                    }
                    if chars.get(j).is_some_and(|d| d.is_ascii_digit()) {
                        i = j;
                        digits(&mut i);
                    }
                }
            }
            Kind::Number
        } else {
            let two: String = chars[i..(i + 2).min(chars.len())].iter().collect();
            // `std::cmp` in `extern rust module std::cmp`: a path separator
            // right after a name, kept as one token.
            // (only on an `extern rust` line: elsewhere `level::info` is
            // `level: :info`)
            let line_start = chars[..start].iter().rposition(|&c| c == '\n').map_or(0, |p| p + 1);
            let rust_line = chars[line_start..start].iter().collect::<String>().trim_start().starts_with("extern rust");
            let rust_path = two == "::"
                && rust_line
                && start > 0
                && (chars[start - 1].is_alphanumeric() || chars[start - 1] == '_')
                && chars.get(i + 2).is_some_and(|n| n.is_alphabetic() || *n == '_');
            if rust_path {
                i += 2;
            } else if chars[i..].starts_with(&['.', '.', '.']) {
                // `...xs` (spread / rest)
                i += 3;
            } else if chars[i..].starts_with(&['?', '?', '=']) || chars[i..].starts_with(&['<', '<', '=']) || (chars[i..].starts_with(&['>', '>', '=']) && !open_generic(&chars[line_start..start])) {
                // `port ??= 80`, `m <<= 1`, `rest >>= 1`
                i += 3;
            } else if two == "<<" || (two == ">>" && shift_right(&chars, i)) {
                // `r << 16`, `rgb >> 8` (not the two `>` of `list<list<int>>`)
                i += 2;
            } else if TWO_CHAR_OPS.contains(&two.as_str()) || matches!(two.as_str(), "+=" | "-=" | "*=" | "/=" | "&=" | "|=" | "^=") {
                i += 2;
            } else if matches!(two.as_str(), "++" | "--")
                && chars[i + 2..].iter().find(|c| !c.is_whitespace()).is_some_and(|c| matches!(c, ';' | ')'))
            {
                // `i++;`, `for (...; i--)`: the step (else `a - -b`).
                i += 2;
            } else if ONE_CHAR_PUNCT.contains(c) {
                i += 1;
            } else {
                return Err(FormatError { message: format!("unexpected character `{c}`"), line });
            }
            Kind::Punct
        };
        let text: String = chars[start..i].iter().collect();
        let text = match kind {
            Kind::Comment => text.trim_end().to_string(),
            // the old spelling, rewritten
            Kind::Atom if text.starts_with(':') => format!("#{}", &text[1..]),
            _ => text,
        };
        out.push(Token { kind, text, newlines_before: newlines, line, col: start - line_start });
        newlines = 0;
    }
    Ok(out)
}

fn check_balanced(tokens: &[Token]) -> Result<(), FormatError> {
    let mut stack: Vec<(&str, usize)> = Vec::new();
    for t in tokens.iter().filter(|t| t.kind == Kind::Punct) {
        match t.text.as_str() {
            "(" | "{" | "[" => stack.push((&t.text, t.line)),
            ")" | "}" | "]" => {
                let want = match t.text.as_str() {
                    ")" => "(",
                    "}" => "{",
                    _ => "[",
                };
                match stack.pop() {
                    Some((open, _)) if open == want => {}
                    _ => {
                        return Err(FormatError {
                            message: format!("unmatched `{}`", t.text),
                            line: t.line,
                        })
                    }
                }
            }
            _ => {}
        }
    }
    if let Some((open, line)) = stack.pop() {
        return Err(FormatError { message: format!("unclosed `{open}`"), line });
    }
    Ok(())
}

// `receives` and `in` are contextual, but an atom after them is a value
// (`receives :ping`, not `receives: ping`) and `in [...]` keeps its space.
/// Where a string whose text starts at `i` (after its `"`) ends: after the
/// closing `"`. `${...}` inside may hold code with strings of its own
/// (`"${f("x")}"`). `None` when the line ends first.
/// Whether `"""` is at `i`.
fn triple_at(chars: &[char], i: usize) -> bool {
    chars.get(i..i + 3).is_some_and(|q| q == ['"'; 3])
}

/// Whether the `sql` or `html` of a literal is right before `i`.
fn long_sigil_before(chars: &[char], i: usize) -> bool {
    ["sql", "html"].iter().any(|w| {
        let n = w.len();
        i >= n && chars[i - n..i].iter().copied().eq(w.chars()) && !(i > n && (chars[i - n - 1].is_alphanumeric() || chars[i - n - 1] == '_'))
    })
}

/// The end (after its closing quotes) of a literal that may span lines,
/// whose text starts at `i`: `sql"..."`, `html"..."` or, when `triple`,
/// `"""..."""`. Of more than three quotes the last three end a `"""`. A
/// `${...}` in it may span lines too, with `//` comments and strings.
fn long_end(chars: &[char], mut i: usize, triple: bool) -> Option<usize> {
    loop {
        match chars.get(i)? {
            '\\' => i += 2,
            '"' if !triple => return Some(i + 1),
            '"' if triple_at(chars, i) && chars.get(i + 3) != Some(&'"') => return Some(i + 3),
            '$' if chars.get(i + 1) == Some(&'{') => {
                i += 2;
                let mut depth = 1;
                while depth > 0 {
                    match chars.get(i)? {
                        '"' if triple_at(chars, i) => {
                            i = long_end(chars, i + 3, true)?;
                            continue;
                        }
                        '"' if long_sigil_before(chars, i) => {
                            i = long_end(chars, i + 1, false)?;
                            continue;
                        }
                        '"' => {
                            i = string_end(chars, i + 1)?;
                            continue;
                        }
                        '/' if chars.get(i + 1) == Some(&'/') => {
                            while chars.get(i + 1).is_some_and(|&c| c != '\n') {
                                i += 1;
                            }
                        }
                        '{' => depth += 1,
                        '}' => depth -= 1,
                        _ => {}
                    }
                    i += 1;
                }
            }
            _ => i += 1,
        }
    }
}

/// The end of the string whose text starts at `i` (after its `"`): past
/// its `${...}`, with strings and their own `${...}` inside, kept on a
/// stack rather than one call per level.
fn string_end(chars: &[char], mut i: usize) -> Option<usize> {
    // `Some(depth)`: inside a `${...}`, with its `{` depth; `None`: a string.
    let mut stack: Vec<Option<usize>> = vec![None];
    loop {
        let c = *chars.get(i)?;
        if c == '\n' {
            return None;
        }
        match stack.last_mut()? {
            None => match c {
                '\\' => i += 1,
                '"' => {
                    stack.pop();
                    if stack.is_empty() {
                        return Some(i + 1);
                    }
                }
                '$' if chars.get(i + 1) == Some(&'{') => {
                    stack.push(Some(1));
                    i += 1;
                }
                _ => {}
            },
            Some(depth) => match c {
                '"' => stack.push(None),
                '{' => *depth += 1,
                '}' => {
                    *depth -= 1;
                    if *depth == 0 {
                        stack.pop();
                    }
                }
                _ => {}
            },
        }
        i += 1;
    }
}

const KEYWORDS: [&str; 20] = [
    "module", "extern", "unchecked", "export", "pure", "function", "return", "let", "if", "else", "true", "false",
    "match", "for", "in", "receives", "const", "while", "try", "raise",
];

/// Indices of the `<` and `>` tokens that bracket type arguments or type
/// parameters. A `<` right after a word opens them when a matching `>`
/// follows with only names, atoms, `,`, `|`, `.`, `(`, `)` and nested `<...>` in
/// between; anything else (`a < b;`) makes it a comparison.
/// The last token of each annotation that stands on its own line, above a
/// function (`@Http.get("/orders/${id}")`, `@annotation<Field>`), a `use` line, a
/// statement or a whole declaration (`@Allow.prefer_const`): not one of
/// a field, inside a struct's parentheses.
fn annotation_ends(tokens: &[Token]) -> std::collections::HashSet<usize> {
    let code: Vec<usize> = (0..tokens.len()).filter(|&i| tokens[i].kind != Kind::Comment).collect();
    let txt = |ci: usize| code.get(ci).map_or("", |&i| tokens[i].text.as_str());
    let mut out = std::collections::HashSet::new();
    let mut depth = 0i32;
    let mut blocks = Vec::new();
    for ci in 0..code.len() {
        match txt(ci) {
            "(" | "[" => depth += 1,
            ")" | "]" => depth -= 1,
            // (statements again, in a lambda's block)
            "{" => blocks.push(std::mem::take(&mut depth)),
            "}" => depth = blocks.pop().unwrap_or(0),
            "@" if depth == 0 => {
                // the dotted name
                let mut k = ci + 1;
                while code.get(k + 1).is_some_and(|_| txt(k + 1) == ".") {
                    k += 2;
                }
                // `<...>`, then `(...)`
                for (open, close) in [("<", ">"), ("(", ")")] {
                    if txt(k + 1) != open {
                        continue;
                    }
                    let mut d = 0i32;
                    let mut j = k + 1;
                    while j < code.len() {
                        let t = txt(j);
                        if t == open || (open == "(" && t == "[") || (open == "<" && t == "(") {
                            d += 1;
                        } else if t == close || (open == "(" && t == "]") || (open == "<" && t == ")") {
                            d -= 1;
                        } else if open == "<" && t == ">>" {
                            d -= 2;
                        }
                        if d <= 0 {
                            break;
                        }
                        j += 1;
                    }
                    k = j;
                }
                if let Some(&i) = code.get(k) {
                    out.insert(i);
                }
            }
            _ => {}
        }
    }
    out
}

fn generic_brackets(tokens: &[Token]) -> std::collections::HashSet<usize> {
    let code: Vec<usize> = (0..tokens.len()).filter(|&i| tokens[i].kind != Kind::Comment).collect();
    let mut out = std::collections::HashSet::new();
    for (ci, &i) in code.iter().enumerate() {
        if tokens[i].text != "<" || ci == 0 || tokens[code[ci - 1]].kind != Kind::Word {
            continue;
        }
        // `type R<T, E = string>`, `struct Page<T, Meta = string>`: defaults.
        let declares = ci >= 2 && matches!(tokens[code[ci - 2]].text.as_str(), "type" | "struct" | "interface");
        // `function total<T: Money & Node>`: constraints.
        let constrains = ci >= 2 && tokens[code[ci - 2]].text == "function";
        let mut depth = 0usize;
        let mut found = Vec::new();
        for (cj, &j) in code.iter().enumerate().skip(ci) {
            let t = &tokens[j];
            // `E[K]`: the type beside key `K` in an `E`.
            let keyed = |open: usize| {
                let upper = |c: usize| code.get(c).is_some_and(|&k| tokens[k].kind == Kind::Word && tokens[k].text.starts_with(|c: char| c.is_uppercase()));
                open > 0 && upper(open - 1) && upper(open + 1) && code.get(open + 2).is_some_and(|&k| tokens[k].text == "]")
            };
            match t.text.as_str() {
                "<" => {
                    depth += 1;
                    found.push(j);
                }
                ">" => {
                    depth -= 1;
                    found.push(j);
                    if depth == 0 {
                        out.extend(found.drain(..));
                        break;
                    }
                }
                // `.`: qualified type names (`Shop.Price`)
                // `->`: function types (`list<(int) -> bool>`)
                // `...`: any further parameters (`Fn<..., Request, Reply>`)
                "," | "|" | "(" | ")" | "." | "->" | "..." => {}
                "=" if declares && depth == 1 => {}
                "[" if keyed(cj) => {}
                "]" if keyed(cj - 2) => {}
                ":" | "&" if constrains && depth == 1 => {}
                _ if matches!(t.kind, Kind::Word | Kind::Atom) => {}
                _ => break,
            }
        }
    }
    out
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Brace {
    Map,
    Block,
    Match,
    /// `receive { :ping -> n }`: one arm on one line.
    InlineMatch,
}

/// Does the token at `idx`, a bracket or a `-`, start the value of an
/// `assert` statement (`assert (a, b) == c;`, `assert [x in xs -> x] == ys;`)?
/// The compiler's rule: `assert` starts a statement, and it is no name
/// (`assert(x);` calls a function named `assert`, `assert["k"] = 3;` and
/// `assert--;` change a variable).
fn assert_statement(tokens: &[Token], idx: usize) -> bool {
    let first = tokens[idx].text.as_str();
    if tokens[idx].kind != Kind::Punct || !matches!(first, "(" | "[" | "{" | "-") {
        return false;
    }
    let mut before = tokens[..idx].iter().rev().filter(|t| t.kind != Kind::Comment);
    if !before.next().is_some_and(|t| t.text == "assert" && t.kind == Kind::Word) {
        return false;
    }
    if before.next().is_some_and(|t| !matches!(t.text.as_str(), "{" | "}" | ";")) {
        return false;
    }
    let mut depth = 0usize;
    let mut code = tokens[idx..].iter().filter(|t| t.kind != Kind::Comment).peekable();
    while let Some(t) = code.next() {
        if t.kind != Kind::Punct {
            continue;
        }
        match t.text.as_str() {
            "(" | "[" | "{" => depth += 1,
            ")" | "]" | "}" if depth == 0 => return true,
            ")" | "]" | "}" => {
                depth -= 1;
                if depth == 0 && first == "(" {
                    return code.peek().is_some_and(|n| n.text != ";");
                }
            }
            "=" | "+=" | "-=" | "*=" | "/=" | "&=" | "|=" | "^=" | "++" | "--" if depth == 0 => return false,
            ";" if depth == 0 => return true,
            _ => {}
        }
    }
    false
}

/// Is the word at `idx` a keyword here? `match` is not one after `.`
/// (`binary.match(...)`) or `function` (an extern named `match`).
fn is_keyword(tokens: &[Token], idx: usize) -> bool {
    let t = &tokens[idx];
    if !KEYWORDS.contains(&t.text.as_str()) {
        return false;
    }
    let prev = tokens[..idx].iter().rev().find(|t| t.kind != Kind::Comment);
    // `{match: 1}`: a map key
    let next = tokens[idx + 1..].iter().find(|t| t.kind != Kind::Comment);
    if next.is_some_and(|n| n.text == ":" && n.kind == Kind::Punct) && prev.is_some_and(|p| matches!(p.text.as_str(), "{" | ",")) {
        return false;
    }
    // `spawn receives(x)` calls a function named `receives`; only
    // `spawn receives T {` (or `spawn receives (..) | .. {`) is a block.
    if t.text == "receives" && prev.is_some_and(|p| matches!(p.text.as_str(), "spawn" | "spawn_link")) && next.is_some_and(|n| n.text == "(") {
        let mut depth = 0;
        for (j, tok) in tokens.iter().enumerate().skip(idx + 1) {
            match tok.text.as_str() {
                "(" if tok.kind == Kind::Punct => depth += 1,
                ")" if tok.kind == Kind::Punct => {
                    depth -= 1;
                    if depth == 0 {
                        let after = tokens[j + 1..].iter().find(|t| t.kind != Kind::Comment);
                        return after.is_some_and(|a| matches!(a.text.as_str(), "{" | "|"));
                    }
                }
                _ => {}
            }
        }
        return false;
    }
    // `m.try`, `x.match(...)`: a field or function named like a keyword.
    !(prev.is_some_and(|p| p.text == ".") || (t.text == "match" && prev.is_some_and(|p| p.text == "function")))
}

/// Does a `{` after `prev` start a map literal rather than a block? A block
/// follows a declaration head or an `if` condition (an expression's end); a
/// map follows an operator, `=`, `return`, `(`, `[`, `,` or `:`.
fn opens_map(prev: Option<&Token>, in_map: bool) -> bool {
    let Some(p) = prev else { return false };
    if p.kind != Kind::Punct && p.kind != Kind::Word {
        return false;
    }
    match p.text.as_str() {
        // `let {tea} = m;`, `for (k, v) in {"a": 1} => ...`
        "return" | "let" | "const" | "..." | "in" => true,
        "{" => in_map,
        "=" | "(" | "[" | "," | ":" | "|" | "==" | "!=" | "&&" | "||" | "+" | "-" | "*" | "/" | "%" | "<"
        | "<=" | ">=" | "!" | "&" | "^" | "<<" | ">>" | "~" => true,
        _ => false,
    }
}

/// After `->` or `=>`, does the `{` at `idx` start a map (`{...s, k: v}`,
/// `{items: {}}`, `{tea}`, `{:tea: 1}`, `{[k]: v}`) rather than a block?
/// The compiler's rule (`parser::at_block`).
fn map_after_arrow(tokens: &[Token], idx: usize) -> bool {
    let code: Vec<&Token> = tokens[idx + 1..].iter().filter(|t| t.kind != Kind::Comment).take(3).collect();
    let text = |i: usize| code.get(i).map(|t| t.text.as_str()).unwrap_or("");
    let Some(t1) = code.first() else { return false };
    match t1.kind {
        _ if t1.text == "..." => true,
        Kind::Word if matches!(t1.text.as_str(), "return" | "let" | "const" | "if" | "match" | "for" | "while" | "break" | "continue") => false,
        Kind::Word => matches!(text(1), ":" | ",") || (text(1) == "}" && !KEYWORDS.contains(&t1.text.as_str())),
        Kind::Str | Kind::Number | Kind::Atom => text(1) == ":",
        _ if t1.text == "[" => {
            // `{[k]: v}`: the `:` after the matching `]`.
            let mut d = 0i32;
            let mut it = tokens[idx + 1..].iter().filter(|t| t.kind != Kind::Comment);
            for t in it.by_ref() {
                match t.text.as_str() {
                    "[" | "(" | "{" => d += 1,
                    "]" | ")" | "}" => d -= 1,
                    _ => {}
                }
                if d == 0 {
                    break;
                }
            }
            it.next().is_some_and(|t| t.text == ":")
        }
        _ => false,
    }
}

/// Is the `{` at `idx` a body of one arm closed on the same line, with no
/// `{` in between (`receive { :ping -> n }`)?
fn one_line_body(tokens: &[Token], idx: usize) -> bool {
    let mut depth = 0i32;
    for t in &tokens[idx + 1..] {
        if t.newlines_before > 0 || t.kind == Kind::Comment || t.text == "{" {
            return false;
        }
        match t.text.as_str() {
            "(" | "[" => depth += 1,
            ")" | "]" => depth -= 1,
            "," if depth == 0 => return false,
            "}" => return true,
            _ => {}
        }
    }
    false
}

/// Is the `{` at `idx` a block of one statement closed on the same line,
/// with no `{` in it, and `after` right after it (an arm's
/// `[] -> { state.free += 1; },`)?
fn one_line_statement(tokens: &[Token], idx: usize, after: &str) -> bool {
    let mut depth = 0i32;
    let mut prev = "";
    for (i, t) in tokens.iter().enumerate().skip(idx + 1) {
        if t.newlines_before > 0 || t.kind == Kind::Comment || t.text == "{" {
            return false;
        }
        match t.text.as_str() {
            "(" | "[" => depth += 1,
            ")" | "]" => depth -= 1,
            ";" if depth == 0 && prev == ";" => return false,
            "}" => return prev == ";" && tokens.get(i + 1).is_some_and(|n| n.text == after && n.kind == Kind::Punct),
            _ if depth == 0 && prev == ";" => return false,
            _ => {}
        }
        prev = t.text.as_str();
    }
    false
}

/// Like [`one_line_body`], but the arms may be several (`,` between them).
fn one_line_arms(tokens: &[Token], idx: usize) -> bool {
    for t in &tokens[idx + 1..] {
        if t.newlines_before > 0 || t.kind == Kind::Comment || t.text == "{" {
            return false;
        }
        if t.text == "}" {
            return true;
        }
    }
    false
}

/// Does the token right before `idx` close a cast like `(int)`?
fn after_cast(tokens: &[Token], idx: usize) -> bool {
    let mut it = tokens[..idx].iter().rev().filter(|t| t.kind != Kind::Comment);
    matches!(
        (it.next(), it.next(), it.next()),
        (Some(c), Some(ty), Some(o))
            if c.text == ")" && o.text == "("
                && matches!(ty.text.as_str(), "int" | "int64" | "float" | "bool" | "void")
    )
}

/// Does the token right before `idx`, a `(`, close a cast to a named type:
/// `(Decimal) (-5)`, `(Shop.Money) (a + b)`, `(Box<int>) (x)`, `(string) (x)`?
/// `f(Limit)(x)` calls what `f` gives.
fn after_named_cast(tokens: &[Token], idx: usize) -> bool {
    if idx < 3 || tokens[idx - 1].text != ")" {
        return false;
    }
    let mut k = idx - 2;
    while k > 0 && (tokens[k].kind == Kind::Word || matches!(tokens[k].text.as_str(), "." | "<" | ">" | ">>" | ",")) {
        k -= 1;
    }
    let first = &tokens[k + 1].text;
    let named = first == "string" || first.starts_with(|c: char| c.is_ascii_uppercase());
    let called = k > 0
        && !after_cast(tokens, k)
        && !after_named_cast(tokens, k)
        && (matches!(tokens[k - 1].text.as_str(), ")" | "]" | ">") || tokens[k - 1].kind == Kind::Word && !is_keyword(tokens, k - 1));
    tokens[k].text == "(" && named && !called
}

/// Is the `-` (or pattern `==`) at `idx` a prefix operator?
/// The conditionals `c ? a : b`: the tokens of their `?` (a `?` token, or
/// a name ending in `?`, `user?1:2`) and of their `:` (`None` when it is in
/// an atom token, `c ? 1 :x` read as `c ? 1 : x`). Like the compiler, a `?`
/// is a conditional when a `:` of its own follows (before the end of the
/// expression), else the postfix `?`.
pub fn conditionals(tokens: &[Token]) -> (std::collections::HashSet<usize>, std::collections::HashSet<usize>) {
    let code: Vec<usize> = (0..tokens.len()).filter(|&i| tokens[i].kind != Kind::Comment).collect();
    let mut qs = std::collections::HashSet::new();
    let mut seps = std::collections::HashSet::new();
    let ends_value = |i: usize| {
        let t = &tokens[i];
        match t.kind {
            Kind::Number | Kind::Str | Kind::Atom => true,
            Kind::Word => !KEYWORDS.contains(&t.text.as_str()) || matches!(t.text.as_str(), "true" | "false"),
            Kind::Punct => matches!(t.text.as_str(), ")" | "]" | "}"),
            Kind::Comment => false,
        }
    };
    for (ci, &q) in code.iter().enumerate() {
        let t = &tokens[q];
        let word_q = t.kind == Kind::Word && t.text.len() > 1 && t.text.ends_with('?');
        if !(t.kind == Kind::Punct && t.text == "?") && !word_q {
            continue;
        }
        // `function leap_year?(...)`, `Mod.empty?`: names.
        if word_q && ci > 0 && matches!(tokens[code[ci - 1]].text.as_str(), "function" | ".") {
            continue;
        }
        let mut depth = 0usize;
        let mut pending = 1usize;
        for k in ci + 1..code.len() {
            let j = code[k];
            let s = tokens[j].text.as_str();
            let kind = tokens[j].kind.clone();
            if depth == 0 && kind == Kind::Punct && matches!(s, ";" | "," | ")" | "]" | "}" | "->") {
                break;
            }
            match (kind, s) {
                (Kind::Punct, "(" | "[" | "{") => depth += 1,
                (Kind::Punct, ")" | "]" | "}") => depth -= 1,
                (Kind::Punct, "?") if depth == 0 => pending += 1,
                (Kind::Punct, ":") if depth == 0 => {
                    pending -= 1;
                    if pending == 0 {
                        qs.insert(q);
                        seps.insert(j);
                        break;
                    }
                }
                // `c ? 1 :x`: the `:` and the name `x`
                (Kind::Atom, _) if depth == 0 && k > ci + 1 && ends_value(code[k - 1]) => {
                    pending -= 1;
                    if pending == 0 {
                        qs.insert(q);
                        break;
                    }
                }
                _ => {}
            }
        }
    }
    (qs, seps)
}

fn is_unary_minus(tokens: &[Token], idx: usize) -> bool {
    if after_cast(tokens, idx) {
        return true;
    }
    let prev = tokens[..idx].iter().rev().find(|t| t.kind != Kind::Comment);
    match prev {
        None => true,
        Some(p) => match p.kind {
            Kind::Number | Kind::Str | Kind::Atom => false,
            Kind::Word => KEYWORDS.contains(&p.text.as_str()) && !matches!(p.text.as_str(), "true" | "false"),
            Kind::Punct => !matches!(p.text.as_str(), ")" | "]" | "?"),
            Kind::Comment => unreachable!(),
        },
    }
}

struct Out {
    buf: String,
    line: String,
    indent: usize,
    /// A blank line is requested before the next content line.
    pending_blank: bool,
    /// Extra indent levels of continuation lines (statement broken by the
    /// author, or inside brackets whose contents start on a new line).
    cont: usize,
}

impl Out {
    fn at_line_start(&self) -> bool {
        self.line.is_empty()
    }

    fn newline(&mut self) {
        if !self.line.is_empty() {
            self.buf.push_str(self.line.trim_end());
            self.buf.push('\n');
            self.line.clear();
        }
    }

    fn push(&mut self, s: &str, space_before: bool) {
        if self.line.is_empty() {
            if self.pending_blank && !self.buf.is_empty() && !self.buf.ends_with("{\n") {
                self.buf.push('\n');
            }
            self.pending_blank = false;
            self.line.push_str(&"    ".repeat(self.indent + self.cont));
        } else if space_before {
            self.line.push(' ');
        }
        self.line.push_str(s);
    }
}

/// The spelling before the head change, rewritten: `if x {` → `if (x) {`
/// (also `while`, `match`, `else if`), `if let p = v {` → `if (const p = v) {`,
/// `for x in xs {` → `for (const x in xs) {`, `[for x in xs => v]` →
/// `[x in xs -> v]` (and `{for ...}`). Code already in the new spelling is
/// left as it is.
pub fn modernize(tokens: Vec<Token>) -> Vec<Token> {
    let code: Vec<usize> = (0..tokens.len()).filter(|&i| tokens[i].kind != Kind::Comment).collect();
    let txt = |c: usize| code.get(c).map(|&i| tokens[i].text.as_str()).unwrap_or("");
    let punct = |c: usize| code.get(c).is_some_and(|&i| tokens[i].kind == Kind::Punct);
    let word = |c: usize| code.get(c).is_some_and(|&i| tokens[i].kind == Kind::Word);
    // The code index of the bracket closing the one at `c`.
    let close_of = |c: usize| -> usize {
        let mut d = 0i32;
        for k in c..code.len() {
            if punct(k) {
                match txt(k) {
                    "(" | "[" | "{" => d += 1,
                    ")" | "]" | "}" => {
                        d -= 1;
                        if d == 0 {
                            return k;
                        }
                    }
                    _ => {}
                }
            }
        }
        code.len()
    };
    let ends_value = |c: usize| match code.get(c).map(|&i| &tokens[i]) {
        Some(t) => match t.kind {
            Kind::Number | Kind::Str | Kind::Atom => true,
            Kind::Word => !KEYWORDS.contains(&t.text.as_str()) || matches!(t.text.as_str(), "true" | "false"),
            Kind::Punct => matches!(t.text.as_str(), ")" | "]" | "}" | "?"),
            Kind::Comment => false,
        },
        None => false,
    };
    // The `{` of the block after a head starting at `c` (a `{` where a value
    // starts is a map, skipped); `None` at a `;` or the end of an enclosing bracket.
    let block_of = |c: usize| -> Option<usize> {
        let mut k = c;
        while k < code.len() {
            match txt(k) {
                "{" if punct(k) && ends_value(k - 1) => return Some(k),
                "(" | "[" | "{" if punct(k) => k = close_of(k),
                ";" | ")" | "]" | "}" if punct(k) => return None,
                _ => {}
            }
            k += 1;
        }
        None
    };
    let mut insert: std::collections::HashMap<usize, Vec<&str>> = std::collections::HashMap::new();
    let mut replace: std::collections::HashMap<usize, &str> = std::collections::HashMap::new();
    for c in 0..code.len() {
        let t = txt(c);
        if !word(c) {
            continue;
        }
        let prev = if c == 0 { "" } else { txt(c - 1) };
        let stmt_start = c == 0 || (punct(c - 1) && matches!(prev, "{" | "}" | ";" | ":")) || prev == "else";
        // `[for x in xs => v]`, `{for (k, v) in m => [k]: v}`
        if t == "for" && punct(c.wrapping_sub(1)) && matches!(prev, "[" | "{") {
            let end = close_of(c - 1);
            let mut k = c + 1;
            let mut arrow = None;
            while k < end {
                match txt(k) {
                    "=>" => {
                        arrow = Some(k);
                        break;
                    }
                    "{" if punct(k) && ends_value(k - 1) => break,
                    "(" | "[" | "{" if punct(k) => k = close_of(k),
                    _ => {}
                }
                k += 1;
            }
            if let Some(a) = arrow {
                replace.insert(code[c], "");
                replace.insert(code[a], "->");
                continue;
            }
        }
        let head = matches!(t, "if" | "while" | "for") && stmt_start || (t == "match" && prev != "." && prev != "function");
        // `{match: 1}`, `m.match`: names; `...): atom match {`: a function's
        // `match` body, with no value
        if !head || txt(c + 1) == ":" || (t == "match" && txt(c + 1) == "{") {
            continue;
        }
        let Some(open) = block_of(c + 1) else { continue };
        // Already `if (...) {` (and `for (const ...`).
        if txt(c + 1) == "(" && close_of(c + 1) + 1 == open && (t != "for" || matches!(txt(c + 2), "const" | "let")) {
            continue;
        }
        if open == c + 1 {
            continue;
        }
        let mut add = vec!["("];
        if t == "for" {
            add.push("const");
        } else if matches!(t, "if" | "while") && txt(c + 1) == "let" {
            replace.insert(code[c + 1], "const");
        }
        insert.entry(code[c + 1]).or_default().extend(add);
        insert.entry(code[open]).or_default().insert(0, ")");
    }
    if insert.is_empty() && replace.is_empty() {
        return tokens;
    }
    let mut out = Vec::with_capacity(tokens.len() + insert.len() * 2);
    for (i, t) in tokens.into_iter().enumerate() {
        if let Some(add) = insert.get(&i) {
            for a in add {
                let kind = if *a == "const" { Kind::Word } else { Kind::Punct };
                out.push(Token { kind, text: a.to_string(), newlines_before: 0, line: t.line, col: t.col });
            }
        }
        match replace.get(&i) {
            Some(&"") => {}
            Some(r) => out.push(Token { text: r.to_string(), ..t }),
            None => out.push(t),
        }
    }
    out
}

pub fn format(src: &str) -> Result<String, FormatError> {
    let tokens = modernize(tokenize(src)?);
    check_balanced(&tokens)?;
    let mut out = Out { buf: String::new(), line: String::new(), indent: 0, pending_blank: false, cont: 0 };
    // Open `(`/`[`, each with whether its contents were broken onto new
    // lines. Inside them `;`-style line breaking does not apply.
    let mut brackets: Vec<bool> = Vec::new();
    // The statement itself was broken outside any bracket.
    let mut stmt_cont = false;
    let mut prev: Option<&Token> = None;
    // The last token that is not a comment.
    let mut prev_code: Option<&Token> = None;
    // Open `{`s. Blocks and match bodies save the bracket state around them
    // (a block arm inside `f(match (x) { ... })` starts at statement level).
    let mut braces: Vec<Brace> = Vec::new();
    // Per open block: brackets and statement continuation around it, and how
    // far its opening line was indented past the statement (`|> (v) => {`).
    let mut saved: Vec<(Vec<bool>, bool, usize)> = Vec::new();
    // Open `(`/`[`: whether it is the `(` right after `match`.
    let mut parens: Vec<bool> = Vec::new();
    // `match` keywords waiting for their body's `{`: (parens, braces) open
    // at the keyword. The value may be `(x)` or a bare expression.
    let mut match_pending: Vec<(usize, usize)> = Vec::new();
    let mut prev_block_close = false;
    let mut prev_inline_open = false;
    let mut prev_unary = false;
    // `receive { ... } == 42`: a `}` that a binary operator goes on after.
    let mut prev_expr_close = false;
    let binary_after = |i: usize| tokens.get(i + 1).is_some_and(|n| n.kind == Kind::Punct && matches!(n.text.as_str(), "==" | "!=" | "<=" | ">=" | "<" | ">" | "+" | "-" | "*" | "/" | "%" | "&&" | "||" | "&" | "|" | "^" | "<<" | ">>"));
    // `<`/`>` pairs of type arguments and parameters (`list<int>`,
    // `first<T>(`), told apart from comparisons up front.
    let generics = generic_brackets(&tokens);
    // Annotations above a function: each ends its line, as a statement does.
    let annotations = annotation_ends(&tokens);
    // Open `<` of `list<...>` types.
    let mut generic_depth = 0usize;
    // In `migrate 1.0.0-rc.1 to 0.2 {`: versions keep their `-` joined.
    let mut version_header = false;
    let mut prev_generic_open = false;
    // `c ? a : b`: spaced, unlike the postfix `?` and a type's `:`.
    let (cond_q, cond_sep) = conditionals(&tokens);
    let mut prev_cond = false;
    // Open one-line `match { ... }`s: whether each is a function's body.
    let mut inline_fn_body: Vec<bool> = Vec::new();

    for (idx, tok) in tokens.iter().enumerate() {
        if tok.newlines_before >= 2 && prev.is_some() {
            out.newline();
            out.pending_blank = true;
        }
        let t = tok.text.as_str();
        if matches!(t, "{" | ";") {
            version_header = false;
        }
        let mut unary = false;
        let mut expr_close = false;

        if tok.kind == Kind::Comment {
            if tok.newlines_before == 0 && !out.at_line_start() {
                // A trailing comment keeps its column when the code before
                // it still fits, so comments aligned in a column stay so.
                let width = out.line.chars().count();
                if tok.col > width {
                    out.line.push_str(&" ".repeat(tok.col - width - 1));
                }
                out.push(t, true);
            } else {
                out.newline();
                // A comment line in a statement the author broke (after
                // `->`, `=` or an operator): as deep as the code it is in.
                let mid_statement = brackets.is_empty()
                    && !stmt_cont
                    && prev.is_some_and(|p| p.kind != Kind::Comment && matches!(p.text.as_str(), "->" | "=" | "+" | "-" | "*" | "/" | "&&" | "||" | "??" | "|>" | "?" | ":"));
                if mid_statement {
                    stmt_cont = true;
                    out.cont = 1;
                }
                out.push(t, false);
            }
            out.newline();
            prev = Some(tok);
            prev_unary = false;
            continue;
        }

        let assert_value = assert_statement(&tokens, idx);
        let in_map = braces.last() == Some(&Brace::Map);
        // `match (x) {` and `receive {`: arms, one per line.
        let receive_open = t == "{"
            && prev_code.is_some_and(|p| p.text == "receive" && p.kind == Kind::Word)
            && idx >= 2
            && !matches!(tokens[..idx - 1].iter().rev().find(|t| t.kind != Kind::Comment).map(|t| t.text.as_str()), Some("." | "function"));
        if t == "match" && tok.kind == Kind::Word && is_keyword(&tokens, idx) {
            match_pending.push((parens.len(), braces.len()));
        }
        let match_body = t == "{" && match_pending.last() == Some(&(parens.len(), braces.len()));
        if match_body {
            match_pending.pop();
        }
        // `provide { Store: App.Memory, Log as Audit: Console("a"), }` at the
        // top: entries separated by `,`, as arms are. As a statement (`provide { Tenant:
        // Shop(shop) }`, after `{`, `}` or `;`) it stays on one line when
        // written so.
        let provide_word = t == "{" && !in_map && prev_code.is_some_and(|p| p.kind == Kind::Word && p.text == "provide");
        let provide_top = provide_word && braces.is_empty();
        let provide_stmt = provide_word
            && !braces.is_empty()
            && brackets.is_empty()
            && idx >= 2
            && tokens[..idx - 1]
                .iter()
                .rev()
                .find(|t| t.kind != Kind::Comment)
                .is_some_and(|t| t.kind == Kind::Punct && matches!(t.text.as_str(), "{" | "}" | ";"));
        let match_open = t == "{" && (match_body || receive_open || provide_top || provide_stmt);
        // `receive { :ping -> n }` written on one line, with no block inside,
        // stays on one line.
        // A function's `match` body (`: atom match { 0 -> :zero, _ -> :other }`)
        // written on one line stays so, with several arms too.
        let fn_match_body = match_open && prev_code.is_some_and(|p| p.text == "match" && p.kind == Kind::Word);
        // A pattern starting the first arm (`{tea, ...rest} -> ...`) is a map.
        let arrow = prev_code.is_some_and(|p| p.kind == Kind::Punct && matches!(p.text.as_str(), "->" | "=>"));
        // An arm's block of one statement written on one line stays so:
        // `[] -> { state.free += 1; },`
        let arm_block = t == "{"
            && arrow
            && !in_map
            && braces.last() == Some(&Brace::Match)
            && brackets.is_empty()
            && !map_after_arrow(&tokens, idx)
            && one_line_statement(&tokens, idx, ",");
        let inline_match = arm_block || (match_open && !provide_top && (one_line_body(&tokens, idx) || ((fn_match_body || provide_stmt) && one_line_arms(&tokens, idx))));
        // `{}`: an empty block stays on one line.
        let empty_block = tokens.get(idx + 1).is_some_and(|n| n.text == "}" && n.kind != Kind::Comment);
        let map_open = inline_match
            || t == "{"
            && !match_open
            // `c ? {a: 1} : {}`: a side's `{` is a map
            && (opens_map(prev_code, in_map || braces.last() == Some(&Brace::Match)) || prev_cond || assert_value || (arrow && map_after_arrow(&tokens, idx)));
        let inline_close = t == "}" && braces.last() == Some(&Brace::InlineMatch);
        let map_close = t == "}" && (in_map || inline_close);
        let block_close = t == "}" && !map_close;

        match t {
            "{" if !map_open => {
                braces.push(if match_open { Brace::Match } else { Brace::Block });
                out.push("{", true);
                let line_indent = out.line.len() - out.line.trim_start().len();
                let extra = (line_indent / 4).saturating_sub(out.indent);
                saved.push((std::mem::take(&mut brackets), stmt_cont, extra));
                let trailing_comment = tokens
                    .get(idx + 1)
                    .is_some_and(|n| n.kind == Kind::Comment && n.newlines_before == 0);
                if !trailing_comment && !empty_block {
                    out.newline();
                }
                out.indent += 1 + extra;
                out.cont = 0;
                stmt_cont = false;
            }
            "}" if !map_close => {
                braces.pop();
                // (not before the next arm of a match: `} ==id -> ...`)
                expr_close = binary_after(idx) && braces.last() != Some(&Brace::Match);
                // After `}` the enclosing expression may go on (`},` `})`
                // `};` `} == 42`); otherwise the statement ended with the block.
                let (saved_brackets, saved_cont, extra) = saved.pop().unwrap_or_default();
                // `{a: match (x) { ... }}`: the map's `}` follows at once.
                let closes_map = braces.last() == Some(&Brace::Map) && tokens.get(idx + 1).is_some_and(|n| n.text == "}" && n.kind == Kind::Punct);
                let goes_on = expr_close || closes_map || tokens
                    .get(idx + 1)
                    .is_some_and(|n| matches!(n.text.as_str(), "," | ")" | "]" | ";" | "." | "|>"));
                (brackets, stmt_cont) = if goes_on { (saved_brackets, saved_cont) } else { (Vec::new(), false) };
                let closes_empty = prev_code.is_some_and(|p| p.text == "{");
                if !closes_empty {
                    out.newline();
                }
                out.pending_blank = false;
                out.cont = 0;
                out.indent = out.indent.saturating_sub(1);
                out.push("}", false);
                out.indent = out.indent.saturating_sub(extra);
                out.cont = stmt_cont as usize + brackets.iter().filter(|b| **b).count();
                let next = tokens.get(idx + 1);
                let joins = expr_close || closes_map || next.is_some_and(|n| {
                    n.kind != Kind::Comment && matches!(n.text.as_str(), "else" | ")" | "]" | "," | ";")
                }) || next.is_some_and(|n| n.kind == Kind::Comment && n.newlines_before == 0);
                if !joins {
                    out.newline();
                }
            }
            // Between match arms: one arm per line.
            // (not inside `map<string, Json>` in a typed pattern)
            "," if brackets.is_empty() && generic_depth == 0 && braces.last() == Some(&Brace::Match) => {
                out.push(",", false);
                out.cont = 0;
                stmt_cont = false;
                let trailing_comment = tokens
                    .get(idx + 1)
                    .is_some_and(|n| n.kind == Kind::Comment && n.newlines_before == 0);
                if !trailing_comment {
                    out.newline();
                }
            }
            ";" if brackets.is_empty() => {
                out.push(";", false);
                out.cont = 0;
                stmt_cont = false;
                let trailing_comment = tokens
                    .get(idx + 1)
                    .is_some_and(|n| n.kind == Kind::Comment && n.newlines_before == 0);
                if !trailing_comment {
                    out.newline();
                }
            }
            _ => {
                let p = prev.map(|p| p.text.as_str()).unwrap_or("");
                let prev_kind = prev.map(|p| p.kind.clone());
                // Keep the author's line breaks inside a statement, as
                // continuation lines indented one level deeper.
                // After a comment line the break is the author's too, but a
                // closing bracket there still goes back (`) {` after a field
                // with a trailing comment).
                let after_comment = out.at_line_start() && prev.is_some_and(|p| p.kind == Kind::Comment);
                if tok.newlines_before >= 1
                    && (!out.at_line_start() || (after_comment && matches!(t, ")" | "]") && !brackets.is_empty()))
                    && !prev_block_close
                {
                    out.newline();
                    let closing = matches!(t, ")" | "]" | "}");
                    if !closing {
                        match brackets.last_mut() {
                            Some(top) => *top = true,
                            None => stmt_cont = true,
                        }
                    }
                    let mut levels = stmt_cont as usize + brackets.iter().filter(|b| **b).count();
                    if closing && brackets.last() == Some(&true) {
                        // `]` goes back to the indent of the line with its `[`.
                        levels -= 1;
                    }
                    out.cont = levels;
                }
                let inline_open_before = prev_inline_open;
                let generic_open = t == "<" && generics.contains(&idx);
                let generic_close = t == ">" && generic_depth > 0 && generics.contains(&idx);
                // `first<T>(xs)`: the parameter list sticks to `>`.
                let after_generic_close = p == ">" && idx > 0 && generics.contains(&(idx - 1));
                let space = if out.at_line_start() {
                    false
                } else if generic_open || generic_close || prev_generic_open {
                    false
                } else if inline_close || inline_open_before {
                    true
                } else if matches!(t, ")" | "]" | "}" | "," | ";" | ":" | "." | "?" | ".." | "::" | "++" | "--") {
                    false
                } else if matches!(p, "(" | "[" | "{" | "!" | "~" | "." | "..." | ".." | "::" | "@") || prev_unary {
                    false
                } else if t == "(" && after_generic_close {
                    false
                } else if t == "(" && prev_kind == Some(Kind::Str) && idx >= 2 && tokens[idx - 2].text == "function" {
                    // `export function "get@"(pool: atom)` (lib only)
                    false
                } else if assert_value {
                    // `assert (a, b) == c;` is not a call `assert(a, b)`.
                    true
                } else if matches!(t, "(" | "[") {
                    // `f(x)` / `function f(` stick, `return (x)` / `a * (b)` don't.
                    !(matches!(prev_kind, Some(Kind::Word)) && !is_keyword(&tokens, idx - 1))
                        && (p != ")" || after_cast(&tokens, idx) || after_named_cast(&tokens, idx))
                } else {
                    true
                };
                // `-x`, and `==id` in patterns: `(:user, ==id)`.
                if matches!(t, "-" | "==") && (assert_value || is_unary_minus(&tokens, idx)) && !prev_expr_close {
                    unary = true;
                }
                if t == "!" || t == "~" {
                    unary = true;
                }
                if p == "migrate" && tok.kind == Kind::Number {
                    version_header = true;
                }
                let space = space && !(version_header && (t == "-" || p == "-"));
                let cond = cond_q.contains(&idx) || cond_sep.contains(&idx);
                // `c ? -1 : 2`
                if prev_cond && t == "-" {
                    unary = true;
                }
                let space = space || cond || (prev_cond && !out.at_line_start());
                if cond && tok.kind == Kind::Word {
                    // `user?1:2` → `user ? 1 : 2`
                    out.push(&t[..t.len() - 1], space);
                    out.push("?", true);
                } else {
                    out.push(t, space);
                }
                prev_cond = cond;
                if generic_open {
                    generic_depth += 1;
                } else if generic_close {
                    generic_depth -= 1;
                }
                prev_generic_open = generic_open;
                if annotations.contains(&idx) {
                    out.cont = 0;
                    stmt_cont = false;
                    out.newline();
                }
                match t {
                    "(" | "[" => {
                        brackets.push(false);
                        parens.push(false);
                    }
                    "{" => {
                        brackets.push(false);
                        braces.push(if inline_match { Brace::InlineMatch } else { Brace::Map });
                        if inline_match {
                            // (a one-line `provide { ... }` statement ends there too)
                            inline_fn_body.push(fn_match_body || provide_stmt);
                        }
                    }
                    ")" | "]" => {
                        brackets.pop();
                        parens.pop();
                    }
                    "}" => {
                        brackets.pop();
                        braces.pop();
                        expr_close = binary_after(idx) && braces.last() != Some(&Brace::Match);
                        // A one-line function body: the declaration ends here.
                        if inline_close && inline_fn_body.pop() == Some(true) {
                            stmt_cont = false;
                            if !tokens.get(idx + 1).is_some_and(|n| n.kind == Kind::Comment && n.newlines_before == 0) {
                                out.newline();
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        prev = Some(tok);
        prev_code = Some(tok);
        prev_block_close = block_close;
        prev_inline_open = inline_match;
        prev_unary = unary;
        prev_expr_close = expr_close;
    }
    out.newline();
    let formatted = out.buf.trim_start_matches('\n').to_string();

    // Safety net: same tokens (text + order) before and after.
    // (`user?1:2` is printed `user ? 1 : 2`: a name and `?` either way)
    let split = |ts: &[Token]| -> Vec<(Kind, String)> {
        ts.iter()
            .flat_map(|t| {
                if t.kind == Kind::Word && t.text.len() > 1 && t.text.ends_with('?') {
                    vec![(Kind::Word, t.text[..t.text.len() - 1].to_string()), (Kind::Punct, "?".to_string())]
                } else {
                    vec![(t.kind.clone(), t.text.clone())]
                }
            })
            .collect()
    };
    let before = split(&tokens);
    let after_tokens = modernize(tokenize(&formatted)?);
    let after = split(&after_tokens);
    if before != after {
        return Err(FormatError {
            message: "formatter would change the program; leaving the file untouched (please report this)"
                .into(),
            line: 1,
        });
    }
    Ok(formatted)
}

#[cfg(test)]
mod tests {
    use super::*;

    const UGLY: &str = "module Sample {\nexport function add(x:int, y:int):int{\nreturn x + y;\n}\n}";

    #[test]
    fn formats_example() {
        let want = "module Sample {\n    export function add(x: int, y: int): int {\n        return x + y;\n    }\n}\n";
        assert_eq!(format(UGLY).unwrap(), want);
    }

    #[test]
    fn is_idempotent() {
        let once = format(UGLY).unwrap();
        assert_eq!(format(&once).unwrap(), once);
    }

    #[test]
    fn operators_unary_calls_else() {
        let src = "module M{function f(a:int):int{let x=-a*(2+3)-g(a,-1);if !b&&x>=1{return x;}\nelse if x<0{return -x;}else{return 0;}}}";
        let want = "\
module M {
    function f(a: int): int {
        let x = -a * (2 + 3) - g(a, -1);
        if (!b && x >= 1) {
            return x;
        } else if (x < 0) {
            return -x;
        } else {
            return 0;
        }
    }
}
";
        assert_eq!(format(src).unwrap(), want);
    }

    #[test]
    fn keeps_comments_and_one_blank_line() {
        let src = "// head\nmodule M {\n\n\n  function f(): int { // why\n    return 1;   // one\n  }\n\n\n\n  // next\n  function g(): int {\n    return 2;\n  }\n}\n";
        let want = "\
// head
module M {
    function f(): int { // why
        return 1; // one
    }

    // next
    function g(): int {
        return 2;
    }
}
";
        assert_eq!(format(src).unwrap(), want);
        assert_eq!(format(want).unwrap(), want);
    }

    #[test]
    fn void_functions_and_bare_return() {
        let src = "module M{export function log(x:int){if x<0{return;}show(x);}function n():void{}}";
        let want = "\
module M {
    export function log(x: int) {
        if (x < 0) {
            return;
        }
        show(x);
    }
    function n(): void {}
}
";
        assert_eq!(format(src).unwrap(), want);
        assert_eq!(format(want).unwrap(), want);
    }

    #[test]
    fn pure_modifiers() {
        let src = "pure  module P{export   pure function sq(x:int):int{return x*x;}}";
        let want = "pure module P {\n    export pure function sq(x: int): int {\n        return x * x;\n    }\n}\n";
        assert_eq!(format(src).unwrap(), want);
    }

    #[test]
    fn remote_calls() {
        let src = "module M{function f():float{return Geometry . area(3,4)*2.0+Geometry.pi();}}";
        let out = format(src).unwrap();
        assert!(out.contains("return Geometry.area(3, 4) * 2.0 + Geometry.pi();"), "{out}");
    }

    #[test]
    fn keeps_line_breaks_inside_statements() {
        let src = "module M {\nfunction f(): bool {\nreturn a(1)\n&& b(2)\n    && c(3);\n}\n}\n";
        let want = "module M {\n    function f(): bool {\n        return a(1)\n            && b(2)\n            && c(3);\n    }\n}\n";
        assert_eq!(format(src).unwrap(), want);
        assert_eq!(format(want).unwrap(), want);
    }

    #[test]
    fn casts() {
        let src = "module M{function f(x:float):int{let a=(int)x*2;let b=(int)-x;let c=(float)(a+1);return (a)-b;}}";
        let out = format(src).unwrap();
        assert!(out.contains("let a = (int) x * 2;"), "{out}");
        assert!(out.contains("let b = (int) -x;"), "{out}");
        assert!(out.contains("let c = (float) (a + 1);"), "{out}");
        assert!(out.contains("return (a) - b;"), "{out}");
        let named = format("module M{function f(x:int):Decimal{let a=(Decimal)x*2;let b=[(Decimal)(-5),(string)(Shop.Money)(x),(LIMIT)-5];let c=f(X)(x);return (Box<int>)(x);}}").unwrap();
        assert!(named.contains("let a = (Decimal) x * 2;"), "{named}");
        assert!(named.contains("let b = [(Decimal) (-5), (string) (Shop.Money) (x), (LIMIT) - 5];"), "{named}");
        assert!(named.contains("let c = f(X)(x);"), "{named}");
        assert!(named.contains("return (Box<int>) (x);"), "{named}");
        let big = format("module M{function g(n:int):int64{return (int64)-n;}}").unwrap();
        assert!(big.contains("return (int64) -n;"), "{big}");
        assert_eq!(format(&out).unwrap(), out);
    }

    #[test]
    fn externs_atoms_strings_lists() {
        let src = "extern module lists{function reverse(xs:list< int >):list<list<string>>;unchecked function go(s:string);}\nmodule I{export function f(a:atom):bool{let s=\"a \\\"b\\\" : c\";return a==:ok||a!=:\"two words\"&&lists.reverse([1,2,])==[];}}";
        let want = "\
extern module lists {
    function reverse(xs: list<int>): list<list<string>>;
    unchecked function go(s: string);
}
module I {
    export function f(a: atom): bool {
        let s = \"a \\\"b\\\" : c\";
        return a == #ok || a != #\"two words\" && lists.reverse([1, 2,]) == [];
    }
}
";
        assert_eq!(format(src).unwrap(), want);
        assert_eq!(format(want).unwrap(), want);
    }

    #[test]
    fn rejects_unterminated_string() {
        assert!(format("module M { function f(): string { return \"abc; } }").is_err());
    }

    #[test]
    fn elixir_names() {
        let src = "extern elixir module Jason{export function encode!  as encode(x:atom):string;function valid? as ok(s:string):bool;}\nmodule M{function f(a:int):bool{return a!=1&&!b;}}";
        let out = format(src).unwrap();
        assert!(out.contains("    export function encode! as encode(x: atom): string;"), "{out}");
        assert!(out.contains("    function valid? as ok(s: string): bool;"), "{out}");
        assert!(out.contains("return a != 1 && !b;"), "{out}");
        assert_eq!(format(&out).unwrap(), out);
    }

    #[test]
    fn multiline_lists_and_namespaces() {
        let src = "namespace System.Text;\nuse System;\nmodule M {\nfunction f(): list<int> {\nreturn [\nMath.square(1),\nSystem.Math.cube(f(1,\n2))\n];\n}\n}\n";
        let out = format(src).unwrap();
        let want = "namespace System.Text;\nuse System;\nmodule M {\n    function f(): list<int> {\n        return [\n            Math.square(1),\n            System.Math.cube(f(1,\n                2))\n        ];\n    }\n}\n";
        assert_eq!(out, want);
        assert_eq!(format(&out).unwrap(), out);
    }

    #[test]
    fn tuples_and_maps() {
        let src = "module M {\nfunction f(m:map<atom,map<atom,int>>,t:(atom,int)):(int,int) {\nlet (a,_,(b,c))=(1,2,(3,4,));\nlet n={tea,coffee:2,\"milk\":3,[a]:4,:cake:5};\nlet u={...n,tea:b,... {x:1}};\nlet [h,...tl]=[0,... xs,4];\nif u == {} {\nreturn (u.tea+u[:coffee],m[\"x\"]);\n}\nlet e = {};\nlet {tea,coffee:(x,{y})}=n;\nreturn {\nstock: n,\nminimum: {tea: 5}\n};\n}\n}\n";
        let out = format(src).unwrap();
        let want = "module M {\n    function f(m: map<atom, map<atom, int>>, t: (atom, int)): (int, int) {\n        let (a, _, (b, c)) = (1, 2, (3, 4,));\n        let n = {tea, coffee: 2, \"milk\": 3, [a]: 4, #cake: 5};\n        let u = {...n, tea: b, ...{x: 1}};\n        let [h, ...tl] = [0, ...xs, 4];\n        if (u == {}) {\n            return (u.tea + u[#coffee], m[\"x\"]);\n        }\n        let e = {};\n        let {tea, coffee: (x, {y})} = n;\n        return {\n            stock: n,\n            minimum: {tea: 5}\n        };\n    }\n}\n";
        assert_eq!(out, want);
        assert_eq!(format(&out).unwrap(), out);
    }

    #[test]
    fn match_unions_and_let_else() {
        let src = "extern module binary {\nfunction match(s:string):atom;\n}\nmodule M {\ntype R=(:ok,int)|:none;\nfunction f((a,b):(int,int)):int|:none {\nlet x=binary.match(\"a\");\nlet y=g(h(x)?)?;\nlet half=match(x%2){\n0->x/2,\n{tea,...rest}->1,\n-9..-1 if y>0->({tea:3}),\n\"a\"+_ -> {\nreturn -1;\n}\n_->f(match (y) {n: int -> n, _ -> 0})\n};\nmatch (x) {\n_ -> 1\n}\nlet [(:ok,n),..._]=xs else {\nreturn -1;\n};\nreturn n;\n}\n}\n";
        let out = format(src).unwrap();
        let want = "extern module binary {\n    function match(s: string): atom;\n}\nmodule M {\n    type R = (#ok, int) | #none;\n    function f((a, b): (int, int)): int | #none {\n        let x = binary.match(\"a\");\n        let y = g(h(x)?)?;\n        let half = match (x % 2) {\n            0 -> x / 2,\n            {tea, ...rest} -> 1,\n            -9..-1 if y > 0 -> ({tea: 3}),\n            \"a\" + _ -> {\n                return -1;\n            }\n            _ -> f(match (y) {\n                n: int -> n,\n                _ -> 0\n            })\n        };\n        match (x) {\n            _ -> 1\n        }\n        let [(#ok, n), ..._] = xs else {\n            return -1;\n        };\n        return n;\n    }\n}\n";
        assert_eq!(out, want);
        assert_eq!(format(&out).unwrap(), out);
    }

    #[test]
    fn one_line_arm_blocks() {
        // An arm's block of one statement written on one line stays so;
        // written over lines, or with more statements, it is laid out.
        let src = "module M {\nfunction f(xs: list<int>): int {\nmatch (xs) {\n[x, ...rest] -> {\nn += x;\nm = rest;\n},\n[] -> {   n+=1;   },\n[_] -> { a(); b(); },\n}\nreturn match (n) {\n0 -> { return 1; },\n_ -> 2,\n};\n}\n}\n";
        let out = format(src).unwrap();
        let want = "module M {\n    function f(xs: list<int>): int {\n        match (xs) {\n            [x, ...rest] -> {\n                n += x;\n                m = rest;\n            },\n            [] -> { n += 1; },\n            [_] -> {\n                a();\n                b();\n            },\n        }\n        return match (n) {\n            0 -> { return 1; },\n            _ -> 2,\n        };\n    }\n}\n";
        assert_eq!(out, want);
        assert_eq!(format(&out).unwrap(), out);
    }

    #[test]
    fn aligned_trailing_comments_stay_aligned() {
        let src = "module M {\n    function f(): int {\n        let a = 1;      // one\n        let bb = 22;    // two\n        let c=1;// three\n        return a;\n    }\n}\n";
        let out = format(src).unwrap();
        assert!(out.contains("        let a = 1;      // one\n        let bb = 22;    // two\n"), "{out}");
        assert!(out.contains("        let c = 1; // three\n"), "{out}");
        assert_eq!(format(&out).unwrap(), out);
    }

    #[test]
    fn generics() {
        let src = "extern module lists {\nfunction reverse<T>(xs:list<T>):list<T>;\n}\nmodule G {\ntype Pair<T> =(T,T);\nexport function get<K,V>(m:map<K,V>,k:K):Option<Pair<V>> {\nlet (a,b)=(1,2);\nif a<b&&b>a {\nreturn first(xs);\n}\nreturn a<B;\n}\n}\n";
        let out = format(src).unwrap();
        let q = format("module S {\nexport type Tagged<T> =(atom,T);\nexport function f(p:Shop.Price,t:Store.Shop.Tagged<int>):Core.Option<Shop.Price> {\nreturn Core.f(p);\n}\n}\n").unwrap();
        assert_eq!(q, "module S {\n    export type Tagged<T> = (atom, T);\n    export function f(p: Shop.Price, t: Store.Shop.Tagged<int>): Core.Option<Shop.Price> {\n        return Core.f(p);\n    }\n}\n");
        let n = format("module Core {\nexport native type map<K,V>;\nnative type int;\n}\n").unwrap();
        assert_eq!(n, "module Core {\n    export native type map<K, V>;\n    native type int;\n}\n");
        let want = "extern module lists {\n    function reverse<T>(xs: list<T>): list<T>;\n}\nmodule G {\n    type Pair<T> = (T, T);\n    export function get<K, V>(m: map<K, V>, k: K): Option<Pair<V>> {\n        let (a, b) = (1, 2);\n        if (a < b && b > a) {\n            return first(xs);\n        }\n        return a < B;\n    }\n}\n";
        assert_eq!(out, want);
        assert_eq!(format(&out).unwrap(), out);
    }

    #[test]
    fn types_by_key() {
        let src = "module M {\nexport function get<E,K:atom>(xs:list<E>,key:K,other:E[K]):Option<E[K]> {\nreturn a<m[k];\n}\n}\n";
        let want = "module M {\n    export function get<E, K: atom>(xs: list<E>, key: K, other: E[K]): Option<E[K]> {\n        return a < m[k];\n    }\n}\n";
        assert_eq!(format(src).unwrap(), want);
        assert_eq!(format(want).unwrap(), want);
    }

    #[test]
    fn equal_and_as_patterns() {
        let src = "module M {\nfunction f(id:int):int {\nlet ==id = 1;\nlet [_, ...r] as all=xs;\nreturn match (r) {\n(:user, == id) -> 1,\n{k: ==id} -> 2,\n[(a,_) as first, ...r] as all -> 3,\n_ -> a==b,\n};\n}\n}\n";
        let want = "module M {\n    function f(id: int): int {\n        let ==id = 1;\n        let [_, ...r] as all = xs;\n        return match (r) {\n            (#user, ==id) -> 1,\n            {k: ==id} -> 2,\n            [(a, _) as first, ...r] as all -> 3,\n            _ -> a == b,\n        };\n    }\n}\n";
        let out = format(src).unwrap();
        assert_eq!(out, want);
        assert_eq!(format(&out).unwrap(), out);
    }

    #[test]
    fn spawn_blocks() {
        // One-line blocks open up like lambda blocks; `spawn receives(1)`
        // calls a function named `receives` and stays tight.
        let src = "module P {\nfunction f(xs:list<int>):int receives int {\nconst me=self();\nspawn { send(me, 1); };\nconst w=spawn receives (:say,string) {\nreceive {\n(:say,s)->send(me,s),\n}\n};\nconst v = spawn receives Msg { receive { :stop -> {} } };\nconst x = spawn receives(1);\nlet c=spawn counter(0);\nreturn 0;\n}\n}\n";
        let want = "module P {\n    function f(xs: list<int>): int receives int {\n        const me = self();\n        spawn {\n            send(me, 1);\n        };\n        const w = spawn receives (#say, string) {\n            receive {\n                (#say, s) -> send(me, s),\n            }\n        };\n        const v = spawn receives Msg {\n            receive {\n                #stop -> {}\n            }\n        };\n        const x = spawn receives(1);\n        let c = spawn counter(0);\n        return 0;\n    }\n}\n";
        assert_eq!(format(src).unwrap(), want);
        assert_eq!(format(want).unwrap(), want);
    }

    #[test]
    fn spawn_link_blocks() {
        let src = "module P {\nfunction f():int receives int {\nspawn_link { send(me, 1); };\nconst w=spawn_link receives (:say,string) {\nreceive {\n(:say,s)->send(me,s),\n}\n};\nconst x = spawn_link receives(1);\nlink(w);\nreturn 0;\n}\n}\n";
        let want = "module P {\n    function f(): int receives int {\n        spawn_link {\n            send(me, 1);\n        };\n        const w = spawn_link receives (#say, string) {\n            receive {\n                (#say, s) -> send(me, s),\n            }\n        };\n        const x = spawn_link receives(1);\n        link(w);\n        return 0;\n    }\n}\n";
        assert_eq!(format(src).unwrap(), want);
        assert_eq!(format(want).unwrap(), want);
    }

    #[test]
    fn tests_and_asserts() {
        // `} == 42`: the comparison goes on after a receive or match.
        let src = "module M {\n    test \"a\" receives int {\n        assert receive { n -> n, after 10 -> 0 } == 42;\n        assert match (x) {\n1 -> 2,\n_ -> 3\n} ==2;\n        assert const (:ok, n)=lookup(\"a\");\nassert let [first, ...rest] = xs;\n        assert(x);\n        const y = receive { n -> n } ==42;\n    }\n}\n";
        let want = "module M {\n    test \"a\" receives int {\n        assert receive {\n            n -> n,\n            after 10 -> 0\n        } == 42;\n        assert match (x) {\n            1 -> 2,\n            _ -> 3\n        } == 2;\n        assert const (#ok, n) = lookup(\"a\");\n        assert let [first, ...rest] = xs;\n        assert(x);\n        const y = receive { n -> n } == 42;\n    }\n}\n";
        assert_eq!(format(src).unwrap(), want);
        assert_eq!(format(want).unwrap(), want);
    }

    #[test]
    fn keyword_lists() {
        let src = "module K {\ntype O = [port:int,\"x-id\":string,:inet,flag:int|string];\nfunction f(o: O): int {\nconst a = [port:4000,:inet,\"x-id\":\"a\",[key]:v,...rest];\nconst b = [\nport: 4000,\n:inet,\n];\nconst t = [(x: int), y];\nreturn match (o) {\n[port:p,\"x\":v,[k]:w,...rest] -> p,\n_ -> 0,\n};\n}\n}\n";
        let want = "module K {\n    type O = [port: int, \"x-id\": string, #inet, flag: int | string];\n    function f(o: O): int {\n        const a = [port: 4000, #inet, \"x-id\": \"a\", [key]: v, ...rest];\n        const b = [\n            port: 4000,\n            #inet,\n        ];\n        const t = [(x: int), y];\n        return match (o) {\n            [port: p, \"x\": v, [k]: w, ...rest] -> p,\n            _ -> 0,\n        };\n    }\n}\n";
        assert_eq!(format(src).unwrap(), want);
        assert_eq!(format(want).unwrap(), want);
    }

    #[test]
    fn provide_blocks() {
        // At the top one entry to a line; as a statement on one line when written so;
        // `provide` elsewhere is a name; marked supervisor children.
        let src = "provide {Store: App.Memory, Log as Audit: once Console(\"a\")}\nmodule M {\n    function f(provide: int): int {\n        provide {Tenant:Shop(\"x\"), Log: Console(\"b\")}\n        if (true) {\n            provide {\n                Tenant: Shop(\"y\"),\n                Log: Console(\"c\"),\n            }\n            g();\n        }\n        const x = provide;\n        return provide + 1;\n    }\n    test \"t\" {\n        provide { Mailer: Smtp(\"fake\") }\n        assert f(1) == 1;\n    }\n}\nsupervisor App {\n    provide Users();\n    provide Topic<string, Msg>() as Chat;\n}\n";
        let want = "provide {\n    Store: App.Memory,\n    Log as Audit: once Console(\"a\")\n}\nmodule M {\n    function f(provide: int): int {\n        provide { Tenant: Shop(\"x\"), Log: Console(\"b\") }\n        if (true) {\n            provide {\n                Tenant: Shop(\"y\"),\n                Log: Console(\"c\"),\n            }\n            g();\n        }\n        const x = provide;\n        return provide + 1;\n    }\n    test \"t\" {\n        provide { Mailer: Smtp(\"fake\") }\n        assert f(1) == 1;\n    }\n}\nsupervisor App {\n    provide Users();\n    provide Topic<string, Msg>() as Chat;\n}\n";
        assert_eq!(format(src).unwrap(), want);
        assert_eq!(format(want).unwrap(), want);
        // keys with type arguments (a `,` inside them starts no entry)
        let keys = "provide {\n    server<Users>: App.Users,\n    list<Check>: [DiskCheck(), DbCheck()],\n    Repo<User> as Main: SqlRepo(),\n    Topic<string, Msg> as Chat: x,\n    map<string, list<int>>: scoped M(),\n}\n\nprovide partial struct X {\n    function f(): int -> 1;\n}\n\nmodule M {\n    function f(provide: int, provided: int): int {\n        provide { server<Users>: App.Users, Topic<string, Msg>: y }\n        const y = provided;\n        return provide;\n    }\n}\n";
        assert_eq!(format(keys).unwrap(), keys);
    }

    #[test]
    fn settings_functions() {
        // `level::info` is `level: :info` (`::` only in `extern rust`);
        // `config` is a name like any other
        let src = "module Settings {\nexport function config(config:int)->{\nlogger:[level::info],\n  my_dep:[pool:config]\n};\n}\n";
        let want = "module Settings {\n    export function config(config: int) -> {\n        logger: [level: #info],\n        my_dep: [pool: config]\n    };\n}\n";
        assert_eq!(format(src).unwrap(), want);
        assert_eq!(format(want).unwrap(), want);
        let rust = "extern rust module std::cmp as Cmp {}\n";
        assert_eq!(format(rust).unwrap(), rust);
    }

    #[test]
    fn hash_atoms() {
        // `#ok`; old `:ok` atoms are rewritten (not in strings or comments,
        // not a type's or a conditional's `:`)
        let src = "module A {\n    // keep :ok in comments\n    function f(c: bool, m: map<atom, int>, x: int): int | :none {\n        const s = \"keep :ok here\";\n        const a = [:ok, :\"two words\", #valid?, #save!, #\"x y\", #module];\n        const t = {:tea: 3, coffee: 4, #milk: 1};\n        const n = m[:tea] + m[#tea];\n        const k = c ? :a : :b;\n        const j = c ? x : 0;\n        const l = [level::info, port: 1, :inet];\n        const b = #a != #b;\n        return match (x) {\n            0 -> :none,\n            _ -> x,\n        };\n    }\n}\n";
        let want = "module A {\n    // keep :ok in comments\n    function f(c: bool, m: map<atom, int>, x: int): int | #none {\n        const s = \"keep :ok here\";\n        const a = [#ok, #\"two words\", #valid?, #save!, #\"x y\", #module];\n        const t = {#tea: 3, coffee: 4, #milk: 1};\n        const n = m[#tea] + m[#tea];\n        const k = c ? #a : #b;\n        const j = c ? x : 0;\n        const l = [level: #info, port: 1, #inet];\n        const b = #a != #b;\n        return match (x) {\n            0 -> #none,\n            _ -> x,\n        };\n    }\n}\n";
        assert_eq!(format(src).unwrap(), want);
        assert_eq!(format(want).unwrap(), want);
    }

    #[test]
    fn extern_servers() {
        let src = "extern   server Db( url:string ,pool_size :int=10 ){\nfunction start(state:Db,name:atom):Result<pid<void>,string> -> pg.start_link(name);\n  export function size(name:atom,extra:int):int{\nreturn extra;}\n}\n";
        let want = "extern server Db(url: string, pool_size: int = 10) {\n    function start(state: Db, name: atom): Result<pid<void>, string> -> pg.start_link(name);\n    export function size(name: atom, extra: int): int {\n        return extra;\n    }\n}\n";
        assert_eq!(format(src).unwrap(), want);
        assert_eq!(format(want).unwrap(), want);
    }

    #[test]
    fn text_blocks() {
        // `"""..."""`, `html"..."` and `sql"""..."""` are one token each, kept
        // exactly as written: their lines do not move with the code.
        let src = "module M {\nfunction f(x:int):string{\nreturn \"\"\"\n    a \"b\"\n      ${x+1 // a \"}\" here\n}\n    \"\"\";\n}\nfunction g(t:string):Html->html\"<p class=\\\"a\\\">${t}</p>\";\nfunction h():Html->html\"\"\"\n<a href=\"/\">${ \"\"\"x\"\"\" }</a>\n\"\"\";\nfunction k():string->\"\"\"say \"hi\"\"\"\";\nfunction q():Sql->sql\"\"\"select \"a\" from t\"\"\";\n}\n";
        let want = "module M {\n    function f(x: int): string {\n        return \"\"\"\n    a \"b\"\n      ${x+1 // a \"}\" here\n}\n    \"\"\";\n    }\n    function g(t: string): Html -> html\"<p class=\\\"a\\\">${t}</p>\";\n    function h(): Html -> html\"\"\"\n<a href=\"/\">${ \"\"\"x\"\"\" }</a>\n\"\"\";\n    function k(): string -> \"\"\"say \"hi\"\"\"\";\n    function q(): Sql -> sql\"\"\"select \"a\" from t\"\"\";\n}\n";
        assert_eq!(format(src).unwrap(), want);
        assert_eq!(format(want).unwrap(), want);
        assert!(format("module M {\nfunction f(): string -> \"\"\"\n  a\n").is_err());
        assert!(format("module M {\nfunction f(): Html -> html\"<p>\n").is_err());
    }

    #[test]
    fn sql_literals() {
        // `sql"..."` is one token, kept exactly as written over its lines.
        let src = "module M {\nexport function f(min:int):Sql{\nreturn   sql\"\n    select \\\"order\\\"\n      from t\n    where a >= ${min+1} and c = '\\${x}'\";\n}\nfunction g():Sql->sql\"\";\n}\n";
        let want = "module M {\n    export function f(min: int): Sql {\n        return sql\"\n    select \\\"order\\\"\n      from t\n    where a >= ${min+1} and c = '\\${x}'\";\n    }\n    function g(): Sql -> sql\"\";\n}\n";
        assert_eq!(format(src).unwrap(), want);
        assert_eq!(format(want).unwrap(), want);
        assert!(format("module M {\nfunction g(): Sql -> sql\"select\n").is_err());
    }

    #[test]
    fn bit_operations() {
        // `<<` and `>>` stay whole, `~` sticks to its operand, `0b` literals
        // and the assignment forms are kept; two generics still close `>>`.
        let src = "module M {\nfunction f(a: int, b: list<list<int>>): int {\nlet m=a<<2|a>>1&0b1010_0001^~a;\nm|=1;m&=~0B11;m^=2;m<<=1;m>>=2;\nconst h = first<list<list<int>>>(b) >> 1;\nreturn m & -1;\n}\n}\n";
        let want = "module M {\n    function f(a: int, b: list<list<int>>): int {\n        let m = a << 2 | a >> 1 & 0b1010_0001 ^ ~a;\n        m |= 1;\n        m &= ~0B11;\n        m ^= 2;\n        m <<= 1;\n        m >>= 2;\n        const h = first<list<list<int>>>(b) >> 1;\n        return m & -1;\n    }\n}\n";
        assert_eq!(format(src).unwrap(), want);
        assert_eq!(format(want).unwrap(), want);
    }

    #[test]
    fn named_patterns() {
        // Declarations, pattern types and parameters; `(#ok, n)` stays the shape.
        let src = "module M {\nexport   pattern Circle( r : float )->( #circle , r ) ;\n  pattern Empty()->#empty;\nexport type S=Circle(float)|Shapes.Rect(float,float);\nfunction f(Ok(n):Ok(int)) -> (#ok, n);\n}\n";
        let want = "module M {\n    export pattern Circle(r: float) -> (#circle, r);\n    pattern Empty() -> #empty;\n    export type S = Circle(float) | Shapes.Rect(float, float);\n    function f(Ok(n): Ok(int)) -> (#ok, n);\n}\n";
        assert_eq!(format(src).unwrap(), want);
        assert_eq!(format(want).unwrap(), want);
    }

    #[test]
    fn doc_comments() {
        // `///` text stays as written (markdown: spaces, lists, code), only indented.
        let src = "///  Areas,  spaced.\n///\n/// - a list\n///     code block\nmodule Area {\n//// Not a doc.\n        /// The area.\n    export function square(side: int): int -> side * side;\n}\n";
        let want = "///  Areas,  spaced.\n///\n/// - a list\n///     code block\nmodule Area {\n    //// Not a doc.\n    /// The area.\n    export function square(side: int): int -> side * side;\n}\n";
        assert_eq!(format(src).unwrap(), want);
        assert_eq!(format(want).unwrap(), want);
    }

    #[test]
    fn receive_and_spawn() {
        let src = "module P {\nfunction counter(count:int) receives int {\nreceive {\nn -> { counter(count+n); }\n:stop -> {}\n}\n}\nfunction w(t:int):Option<int> receives int {\nlet c=spawn counter(0);\nsend(c,self());\nreturn receive {\nn -> (:ok, n),\nafter t -> :none,\n};\n}\n}\n";
        let want = "module P {\n    function counter(count: int) receives int {\n        receive {\n            n -> {\n                counter(count + n);\n            }\n            #stop -> {}\n        }\n    }\n    function w(t: int): Option<int> receives int {\n        let c = spawn counter(0);\n        send(c, self());\n        return receive {\n            n -> (#ok, n),\n            after t -> #none,\n        };\n    }\n}\n";
        let out = format(src).unwrap();
        assert_eq!(out, want);
        assert_eq!(format(&out).unwrap(), out);
    }

    #[test]
    fn lambdas_and_function_types() {
        let src = "module L {\nfunction f(g:(int)->int, h:list<(int)->bool>, k:((int)->int)|:none, z:()->void):((int)->int) {\nlet d=(x:int)->x*2;\nlet m=()->({tea:3});\nlet e=(t):Result<int,string> ->{\nreturn (:ok,t);\n};\nreturn List.map(xs,(t)->{\nreturn t;\n});\n}\n}\n";
        let want = "module L {\n    function f(g: (int) -> int, h: list<(int) -> bool>, k: ((int) -> int) | #none, z: () -> void): ((int) -> int) {\n        let d = (x: int) -> x * 2;\n        let m = () -> ({tea: 3});\n        let e = (t): Result<int, string> -> {\n            return (#ok, t);\n        };\n        return List.map(xs, (t) -> {\n            return t;\n        });\n    }\n}\n";
        let out = format(src).unwrap();
        assert_eq!(out, want);
        assert_eq!(format(&out).unwrap(), out);
    }

    #[test]
    fn comment_lines_in_broken_statements() {
        let src = "module M {\nexport function f(x: int): int ->\n// why\nx + 1;\nfunction g(): int {\nconst a =\n// why\n1;\nreturn a;\n}\n}\n";
        let want = "module M {\n    export function f(x: int): int ->\n        // why\n        x + 1;\n    function g(): int {\n        const a =\n            // why\n            1;\n        return a;\n    }\n}\n";
        let out = format(src).unwrap();
        assert_eq!(out, want);
        assert_eq!(format(&out).unwrap(), out);
    }

    #[test]
    fn bare_lambdas_and_fn_types() {
        let src = "module L {\ntype Page<T> = Page<T,int>;\ntype Page<T,Cursor> = (list<T>,Cursor);\nfunction by(n:int):Fn<int,int> -> x->x*n;\nfunction adder(n:int):((int)->int) -> x->x+n;\nfunction f(xs:list<int>, w:Fn<...,int,string>) {\nlet big=List.filter(xs,p->p>100);\nlet s=[n in List.map(xs,x->x+1) if ok->n];\nlet l=[g,(x:int)->x+1];\nlet r=xs|>List.map(_,x->{\nreturn x;\n});\n}\n}\n";
        let want = "module L {\n    type Page<T> = Page<T, int>;\n    type Page<T, Cursor> = (list<T>, Cursor);\n    function by(n: int): Fn<int, int> -> x -> x * n;\n    function adder(n: int): ((int) -> int) -> x -> x + n;\n    function f(xs: list<int>, w: Fn<..., int, string>) {\n        let big = List.filter(xs, p -> p > 100);\n        let s = [n in List.map(xs, x -> x + 1) if ok -> n];\n        let l = [g, (x: int) -> x + 1];\n        let r = xs |> List.map(_, x -> {\n            return x;\n        });\n    }\n}\n";
        let out = format(src).unwrap();
        assert_eq!(out, want);
        assert_eq!(format(&out).unwrap(), out);
    }

    #[test]
    fn pipes() {
        let src = "module P {\nfunction f(xs:list<int>):string {\nlet n = xs|>List.reverse()|>lists.map(double,_);\nreturn xs\n|> List.filter((p) -> p > 100)\n|>List.map(Int.to_string)\n|> String.join(\", \");\n}\n}\n";
        let want = "module P {\n    function f(xs: list<int>): string {\n        let n = xs |> List.reverse() |> lists.map(double, _);\n        return xs\n            |> List.filter((p) -> p > 100)\n            |> List.map(Int.to_string)\n            |> String.join(\", \");\n    }\n}\n";
        let out = format(src).unwrap();
        assert_eq!(out, want);
        assert_eq!(format(&out).unwrap(), out);
    }

    #[test]
    fn lambdas_in_pipes() {
        let src = "module P {\nfunction f(x: int, y: int): int {\nlet n = a()\n|> (v) -> f(v, v)\n|> g();\nlet m = some() |> (v) -> call_fn(x |> another_fn(y, v));\nlet k = a()\n|> (v) -> {\nreturn v;\n}\n|> g();\nreturn List.map(xs, (t) -> {\nreturn t;\n});\n}\n}\n";
        let want = "module P {\n    function f(x: int, y: int): int {\n        let n = a()\n            |> (v) -> f(v, v)\n            |> g();\n        let m = some() |> (v) -> call_fn(x |> another_fn(y, v));\n        let k = a()\n            |> (v) -> {\n                return v;\n            }\n            |> g();\n        return List.map(xs, (t) -> {\n            return t;\n        });\n    }\n}\n";
        let out = format(src).unwrap();
        assert_eq!(out, want);
        assert_eq!(format(&out).unwrap(), out);
    }

    #[test]
    fn alternatives_if_let_and_bare_match() {
        let src = "module P {\nfunction f(day:atom):string {\nif let [first, ..._]=xs {\nreturn first;\n} else if let (:ok,v)=r {\nreturn v;\n}\nreturn match day {\n:sat|:sun -> \"weekend\",\n(:holiday, name) | (:vacation, name) as w -> name,\n(n: int)|(n: float) -> \"n\",\n_ -> match (day) {\n_ -> \"x\",\n},\n};\n}\n}\n";
        let want = "module P {\n    function f(day: atom): string {\n        if (const [first, ..._] = xs) {\n            return first;\n        } else if (const (#ok, v) = r) {\n            return v;\n        }\n        return match (day) {\n            #sat | #sun -> \"weekend\",\n            (#holiday, name) | (#vacation, name) as w -> name,\n            (n: int) | (n: float) -> \"n\",\n            _ -> match (day) {\n                _ -> \"x\",\n            },\n        };\n    }\n}\n";
        let out = format(src).unwrap();
        assert_eq!(out, want);
        assert_eq!(format(&out).unwrap(), out);
    }

    #[test]
    fn rust_paths() {
        let src = "extern rust module std::cmp as Cmp {\nfunction max(a:int64,b:int64):int64;\n}\nmodule M {\nfunction f():map<atom,atom> {\nreturn {a: :ok};\n}\n}\n";
        let want = "extern rust module std::cmp as Cmp {\n    function max(a: int64, b: int64): int64;\n}\nmodule M {\n    function f(): map<atom, atom> {\n        return {a: #ok};\n    }\n}\n";
        let out = format(src).unwrap();
        assert_eq!(out, want);
        assert_eq!(format(&out).unwrap(), out);
    }

    #[test]
    fn maps_after_arrows() {
        let src = "module M {\n    function f(s: S, m: atom): S {\n        let g = (x: S) -> {...x, b: 2};\n        return match (m) {\n            #clean -> {...s, items: {}},\n            #reset -> {items: {}},\n            #atom -> {#tea: 1},\n            #key -> {[k]: v},\n            #one -> {tea},\n            #blk -> {\n                return s;\n            },\n            #none -> {},\n        };\n    }\n}\n";
        assert_eq!(format(src).unwrap(), src);
    }

    #[test]
    fn digit_separators() {
        let src = "module M {\n    function f(x: int): float {\n        let a = 60_000 + 1_000_000;\n        let _1 = 1._5;\n        return match (x) {\n            1_0 -> 1_000.5_5e1_0,\n            _ -> 2.0,\n        };\n    }\n}\n";
        assert_eq!(format(src).unwrap(), src);
    }

    #[test]
    fn type_defaults() {
        let src = "struct Page<T, Meta = string>(items: list<T>, meta: Meta);\nmodule M {\n    export type Response<T, E = string> = (#ok, T) | (#error, E);\n    export type Pair<A, B = A> = (A, B);\n    export native type server<T>: pid<T.receive>;\n}\n";
        assert_eq!(format(src).unwrap(), src);
        assert_eq!(format("module M {\n    type P<A,B=A> = (A, B);\n}\n").unwrap(), "module M {\n    type P<A, B = A> = (A, B);\n}\n");
    }

    #[test]
    fn structs() {
        let src = "struct User(name: string, age: int, active: bool = true) {\nexport function birthday(user: User): User {\nreturn {...user, age: user.age + 1};\n}\n}\nstruct Point(x: int, y: int);\nstruct Page<T>(\nitems: list<T>,\n    next: int, // last\n) {\nexport function size<T>(p: Page<T>): int {\nreturn 1;\n}\n}\nmodule M {\nstruct Tally(count: int);\nfunction f(u: User): string {\nlet a = User(\"Ada\", age: 36).birthday();\nreturn match u {\nUser(name, active: false) -> name,\n_ -> \"\",\n};\n}\n}\n";
        let want = "struct User(name: string, age: int, active: bool = true) {\n    export function birthday(user: User): User {\n        return {...user, age: user.age + 1};\n    }\n}\nstruct Point(x: int, y: int);\nstruct Page<T>(\n    items: list<T>,\n    next: int, // last\n) {\n    export function size<T>(p: Page<T>): int {\n        return 1;\n    }\n}\nmodule M {\n    struct Tally(count: int);\n    function f(u: User): string {\n        let a = User(\"Ada\", age: 36).birthday();\n        return match (u) {\n            User(name, active: false) -> name,\n            _ -> \"\",\n        };\n    }\n}\n";
        let out = format(src).unwrap();
        assert_eq!(out, want);
        assert_eq!(format(&out).unwrap(), out);
    }

    #[test]
    fn rejects_unbalanced() {
        assert!(format("module M { function f(): int { return 1; }").is_err());
        assert!(format("module M { return (1; }").is_err());
    }

    #[test]
    fn floats_stay_intact() {
        let out = format("module M{function f():float{return 1.5e-3*2.0;}}").unwrap();
        assert!(out.contains("return 1.5e-3 * 2.0;"), "{out}");
    }

    #[test]
    fn for_and_receives_atoms() {
        let src = r#"module M {
function f(xs: list<int>): int receives :ping|:pong {
let a=[for(x,y)in[(1,2)]if x>1=>x*y];
let m={for (k,v) in {"a":1,"b":2}=>[k]:v};
for n in 1..3{
send(self(),:ping);
}
for (const x in -3..3, y in xs) {
let z = receive { :ping -> 1 };
}
return 0;
}
}
"#.to_string();
        let want = r#"module M {
    function f(xs: list<int>): int receives #ping | #pong {
        let a = [(x, y) in [(1, 2)] if x > 1 -> x * y];
        let m = {(k, v) in {"a": 1, "b": 2} -> [k]: v};
        for (const n in 1..3) {
            send(self(), #ping);
        }
        for (const x in -3..3, y in xs) {
            let z = receive { #ping -> 1 };
        }
        return 0;
    }
}
"#.to_string();
        assert_eq!(format(&src).unwrap(), want);
    }

    #[test]
    fn const_labels_and_assignment() {
        let src = r#"module M {
function f(xs: list<int>): int {
const {tea}=m;
const :ok=g() else {return 0;};
let n=0;
outer:for x in xs{
if x>1{continue outer;}
n=n+x;
break;
}
let h=()=>n as const;
const (a,b)=(1,2);
return n;
}
}
"#;
        let want = r#"module M {
    function f(xs: list<int>): int {
        const {tea} = m;
        const #ok = g() else {
            return 0;
        };
        let n = 0;
        outer: for (const x in xs) {
            if (x > 1) {
                continue outer;
            }
            n = n + x;
            break;
        }
        let h = () => n as const;
        const (a, b) = (1, 2);
        return n;
    }
}
"#;
        assert_eq!(format(src).unwrap(), want);
    }

    #[test]
    fn while_loops() {
        let src = r#"module M {
function f(): int {
let n=0;
while(n<3){n=n+1;}
while let [a,...b]=xs{
xs=b;
}
search:while true{break search;};
return n;
}
}
"#;
        let want = r#"module M {
    function f(): int {
        let n = 0;
        while (n < 3) {
            n = n + 1;
        }
        while (const [a, ...b] = xs) {
            xs = b;
        }
        search: while (true) {
            break search;
        };
        return n;
    }
}
"#;
        assert_eq!(format(src).unwrap(), want);
    }

    #[test]
    fn raise_and_try() {
        let src = r#"module M {
    function f(x: int): int {
        let m = {try: 1, raise: 2};
        let a = try g(x)?;
        let b = try (x |> g());
        let c = match (x) {
            0 -> raise "zero",
            _ -> x,
        };
        if (x < 0) {
            raise "negative";
        }
        return m.try + -x;
    }
}
"#;
        assert_eq!(format(src).unwrap(), src);
        assert_eq!(format("module M {\nfunction f(): int {\nlet a=try(x|>g());\nreturn m.try(1);\n}\n}\n").unwrap(), "module M {\n    function f(): int {\n        let a = try (x |> g());\n        return m.try(1);\n    }\n}\n");
    }

    #[test]
    fn hex_and_bytes() {
        let src = "module M {\nfunction f(d: bytes): bytes {\nif let bytes[0x89,\"PNG\",..._]=d {return bytes[0xCA_FE];}\nlet bytes[u8(v),bytes(b,v),...rest]=d else {return bytes[];};\nreturn bytes[0Xff, u16le(v), ...rest];\n}\n}\n";
        let want = "module M {\n    function f(d: bytes): bytes {\n        if (const bytes[0x89, \"PNG\", ..._] = d) {\n            return bytes[0xCA_FE];\n        }\n        let bytes[u8(v), bytes(b, v), ...rest] = d else {\n            return bytes[];\n        };\n        return bytes[0Xff, u16le(v), ...rest];\n    }\n}\n";
        assert_eq!(format(src).unwrap(), want);
    }

    #[test]
    fn strings_with_values() {
        let src = "module M {\nfunction f(n:int):string {\nreturn \"a ${n+1} \\${x} $5 \\\"q\\\" ${g(\"}\", \"${n}\")}\";\n}\n}\n";
        let want = "module M {\n    function f(n: int): string {\n        return \"a ${n+1} \\${x} $5 \\\"q\\\" ${g(\"}\", \"${n}\")}\";\n    }\n}\n";
        assert_eq!(format(src).unwrap(), want);
    }

    #[test]
    fn typed_pattern_with_two_type_arguments() {
        let src = "module M {\n    function f(j: Json): int {\n        return match (j) {\n            fields: map<string, Json> -> 1,\n            _ -> 0,\n        };\n    }\n}\n";
        assert_eq!(format(src).unwrap(), src);
    }

    #[test]
    fn migrate_versions() {
        let src = "server C(n: int) {\n    migrate 1.0.0-rc.1 to 1.0.10 {\n        upgrade n(m: int): int {\n            return m - 1;\n        }\n    }\n\n    migrate 0.1 to 0.2 {}\n}\n";
        assert_eq!(format(src).unwrap(), src);
    }

    #[test]
    fn conditionals() {
        let src = "extern module m {\nfunction leap_year?(y: int): bool;\n}\nmodule M {\nfunction f(n: int): int {\nlet a = n>100?:big: :small;\nlet b = a?\"A\":\"B\";\nlet c = parse(t)? > 0 ? 1 : x<0?2:3;\nlet d = f(x)? -1 : 2;\nlet e = f(x)? - 1;\nlet g = user?1:2;\nlet h = c ? 1 :ahmet;\nlet i = c ? {a: 1} : {};\nlet j = m.leap_year?;\nlet k = (x) -> x>0?1:2;\nreturn total + (t ? 0.0 : 4.9);\n}\n}\n";
        let want = "extern module m {\n    function leap_year?(y: int): bool;\n}\nmodule M {\n    function f(n: int): int {\n        let a = n > 100 ? #big : #small;\n        let b = a ? \"A\" : \"B\";\n        let c = parse(t)? > 0 ? 1 : x < 0 ? 2 : 3;\n        let d = f(x) ? -1 : 2;\n        let e = f(x)? - 1;\n        let g = user ? 1 : 2;\n        let h = c ? 1 : ahmet;\n        let i = c ? {a: 1} : {};\n        let j = m.leap_year?;\n        let k = (x) -> x > 0 ? 1 : 2;\n        return total + (t ? 0.0 : 4.9);\n    }\n}\n";
        assert_eq!(format(src).unwrap(), want);
        assert_eq!(format(want).unwrap(), want);
    }

    #[test]
    fn new_heads_and_steps() {
        let src = "module M {\nfunction f(xs: list<int>): int {\nlet n=0;\nfor(let i=0;i<10;i++){\nn+=i;\nn -= -1;\nn--;\n}\nwhile(const [a, ...b] = xs) { n *= 2; }\nreturn a - -b;\n}\n}\n";
        let want = "module M {\n    function f(xs: list<int>): int {\n        let n = 0;\n        for (let i = 0; i < 10; i++) {\n            n += i;\n            n -= -1;\n            n--;\n        }\n        while (const [a, ...b] = xs) {\n            n *= 2;\n        }\n        return a - -b;\n    }\n}\n";
        assert_eq!(format(src).unwrap(), want);
    }

    #[test]
    fn old_spelling_is_rewritten() {
        let src = "module M {\n    function f(xs: list<int>, m: map<string, int>): int {\n        if xs == [] || (a) {\n            return 0;\n        } else if let [x, ..._] = xs {\n            return x;\n        }\n        outer: for (k, v) in {\"a\": 1} {\n            while v > 0 {\n            }\n        }\n        for x in xs, y in xs if x > y {\n        }\n        let d = [for n in xs if n > 1 => (y) -> n];\n        let e = {for (k, v) in m => [k]: v};\n        return match f(xs) {\n            n if n > 1 -> n,\n            _ -> 0,\n        };\n    }\n}\n";
        assert_eq!(format("module M {\n    function f(): int {\n        let y = {match: 1, if: 2}.match;\n        return 0;\n    }\n}\n").unwrap(), "module M {\n    function f(): int {\n        let y = {match: 1, if: 2}.match;\n        return 0;\n    }\n}\n");
        let want = "module M {\n    function f(xs: list<int>, m: map<string, int>): int {\n        if (xs == [] || (a)) {\n            return 0;\n        } else if (const [x, ..._] = xs) {\n            return x;\n        }\n        outer: for (const (k, v) in {\"a\": 1}) {\n            while (v > 0) {}\n        }\n        for (const x in xs, y in xs if x > y) {}\n        let d = [n in xs if n > 1 -> (y) -> n];\n        let e = {(k, v) in m -> [k]: v};\n        return match (f(xs)) {\n            n if n > 1 -> n,\n            _ -> 0,\n        };\n    }\n}\n";
        assert_eq!(format(src).unwrap(), want);
        assert_eq!(format(want).unwrap(), want);
    }

    #[test]
    fn clauses() {
        let src = "module M {\nexport function f(n: int): int;\nfunction f(0)->1;\nfunction f(n) if (n>0) -> {a: 1}.a;\nfunction f(_) {\nreturn 0;\n}\n\ncall add(state, 0) -> state;\nfunction h(x: int) -> x |> List.map((y) => y + 1);\n}\n";
        let want = "module M {\n    export function f(n: int): int;\n    function f(0) -> 1;\n    function f(n) if (n > 0) -> {a: 1}.a;\n    function f(_) {\n        return 0;\n    }\n\n    call add(state, 0) -> state;\n    function h(x: int) -> x |> List.map((y) => y + 1);\n}\n";
        assert_eq!(format(src).unwrap(), want);
        assert_eq!(format(want).unwrap(), want);
    }

    #[test]
    fn regex_literals() {
        let src = "module M {\nexport function f(word: regex = r\"\\w+\"): bool {\nreturn \"a\" |> Regex.matches(r\"^te\\\"a${x}\\\\\"im) && g(r\"[,;]\\s*\");\n}\n}\n";
        let want = "module M {\n    export function f(word: regex = r\"\\w+\"): bool {\n        return \"a\" |> Regex.matches(r\"^te\\\"a${x}\\\\\"im) && g(r\"[,;]\\s*\");\n    }\n}\n";
        assert_eq!(format(src).unwrap(), want);
    }

    #[test]
    fn type_arguments() {
        let src = "module M {\nfunction f(): int {\nconst a = Json.decode< list<User> >(t);\nconst b = first <int>(xs) + x.f<Map<string,int>>(1);\nconst c = a<b && c>(d);\nreturn List.first<int>([]);\n}\n}\n";
        let want = "module M {\n    function f(): int {\n        const a = Json.decode<list<User>>(t);\n        const b = first<int>(xs) + x.f<Map<string, int>>(1);\n        const c = a < b && c > (d);\n        return List.first<int>([]);\n    }\n}\n";
        assert_eq!(format(src).unwrap(), want);
    }

    #[test]
    fn interfaces() {
        let src = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples/Interfaces.potion")).unwrap();
        assert_eq!(format(&src).unwrap(), src);
        let squashed = "interface Money<A> for T {\nfunction empty(): T;\nfunction label(a: T): string -> \"money\";\n}\nstruct Unit(): Money<int>, Node {\n}\ninterface Store for server {\ncall get(key: string): Option<string>;\n}\nmodule M {\nfunction total<T: Money & Node>(xs: list<T>): T {\nreturn T.empty();\n}\n}\n";
        let want = "interface Money<A> for T {\n    function empty(): T;\n    function label(a: T): string -> \"money\";\n}\nstruct Unit(): Money<int>, Node {}\ninterface Store for server {\n    call get(key: string): Option<string>;\n}\nmodule M {\n    function total<T: Money & Node>(xs: list<T>): T {\n        return T.empty();\n    }\n}\n";
        assert_eq!(format(squashed).unwrap(), want);
    }

    #[test]
    fn constraints() {
        let src = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples/Constraints.potion")).unwrap();
        assert_eq!(format(&src).unwrap(), src);
        let src = "module M {\n    export function all<T: Bag<A>, A>(bag: T, start: T = 0): list<A> -> (T) start;\n}\n";
        assert_eq!(format(src).unwrap(), src);
    }

    #[test]
    fn portable() {
        for f in ["lib/Int.potion", "lib/Float.potion", "examples/PureLoops.potion"] {
            let src = std::fs::read_to_string(format!("{}/../../{f}", env!("CARGO_MANIFEST_DIR"))).unwrap();
            assert_eq!(format(&src).unwrap(), src, "{f}");
        }
        let squashed = "module Int {\nexport   portable  inline function abs(n: int): int -> n;\n}\n";
        assert_eq!(format(squashed).unwrap(), "module Int {\n    export portable inline function abs(n: int): int -> n;\n}\n");
    }

    #[test]
    fn assert_of_any_value() {
        let src = "module M {\n    test \"a\" {\n        assert [x in xs -> x] == [1];\n        assert {tea: 1} == m;\n        assert {x in xs -> [x]: 1} == m;\n        assert -1 == n;\n        assert -n > 0;\n        assert[\"k\"] = 3;\n        assert[\"k\"] += 1;\n        assert[\"k\"]++;\n        assert -= 1;\n        assert--;\n    }\n}\n";
        assert_eq!(format(src).unwrap(), src);
        assert_eq!(format(&src.replace("assert [", "assert[").replace("assert -", "assert - ").replace("- = 1", "-= 1").replace("assert - -;", "assert--;")).unwrap(), src);
    }

    #[test]
    fn assert_of_a_parenthesis_keeps_its_space() {
        let src = "module M {\n    function g() {\n        assert (status, body) == (200, \"ok\");\n        assert (a + b) == c;\n        assert(x);\n        f(assert (1));\n    }\n}\n";
        let want = "module M {\n    function g() {\n        assert (status, body) == (200, \"ok\");\n        assert (a + b) == c;\n        assert(x);\n        f(assert(1));\n    }\n}\n";
        let out = format(src).unwrap();
        assert_eq!(out, want);
        assert_eq!(format(&out).unwrap(), out);
    }

    #[test]
    fn block_then_map_or_list_close_stay_together() {
        let src = "module M {\n    function g() {\n        const x = f({a: 1, b: match (y) {\n            1 -> 2,\n            _ -> 3,\n        }});\n        const l = f([match (y) {\n            1 -> 2,\n        }]);\n        const m = {\n            a: match (y) {\n                1 -> 2,\n            },\n            b: 1\n        };\n    }\n}\n";
        let out = format(src).unwrap();
        assert_eq!(out, src);
        assert_eq!(format(&out).unwrap(), out);
    }

    #[test]
    fn deep_strings_in_interpolation() {
        // 20,000 strings inside `${...}`: one string token, read without a
        // call per level (the compiler stops at 30 with an error).
        let mut s = "\"x\"".to_string();
        for _ in 0..20_000 {
            s = format!("\"${{{s}}}\"");
        }
        let src = format!("module M {{\n    function f(): string {{\n        return {s};\n    }}\n}}\n");
        let out = std::thread::Builder::new().stack_size(256 << 10).spawn(move || (format(&src).unwrap() == src, tokenize(&src).unwrap().len())).unwrap().join().unwrap();
        assert_eq!(out, (true, 15));
    }

    #[test]
    fn function_named_by_a_string() {
        let src = "module \"Potion.keyed@\" {\n    export function \"get@\"(pool: atom, key: unknown): unknown {\n        return key;\n    }\n}\n";
        assert_eq!(format(src).unwrap(), src);
        assert_eq!(format(&src.replace("\"get@\"(", "\"get@\" (")).unwrap(), src);
    }

    #[test]
    fn allowed_warnings() {
        let src = "@Allow.unused_use\nuse Shop.Items;\n\n@Allow.unused_const\nmodule M {\n    @Allow.unused_const\n    const X = 1;\n\n    @Allow.unused_result(in_callers: true)\n    export function f(xs: list<int>): int {\n        // why\n        @Allow.prefer_const\n        let n = 1;\n        List.each(xs, (x) -> {\n            @Allow.unused_result\n            f([x]);\n        });\n        return n;\n    }\n}\n";
        assert_eq!(super::format(src).unwrap(), src);
        let messy = src.replace("@Allow.unused_use\n", "@Allow.unused_use ").replace("prefer_const\n        ", "prefer_const   ").replace("_result\n            f", "_result f");
        assert_eq!(super::format(&messy).unwrap(), src);
    }

    #[test]
    fn annotations() {
        let src = "struct Order(id: int, @Shop.column(\"created_at\") @Shop.other created: string);\n\nmodule M {\n    /// doc\n    @annotation<(..., Request) -> Reply>\n    @deprecated(\"x\")\n    export function f(): int -> 1;\n    @Http.get(\"/a/{id}\", [1, 2], {a: 1})\n    export native function g(): int;\n}\n\nserver S(n: int) {\n    @deprecated(\"no\")\n    call get(s: S): int -> s.n;\n}\n";
        assert_eq!(format(src).unwrap(), src);
        let messy = src.replace("@deprecated(\"x\")\n    export", "@deprecated( \"x\" )   export").replace("@annotation<(..., Request) -> Reply>", "@ annotation < (..., Request) -> Reply >").replace("int, @Shop", "int,   @Shop");
        assert_eq!(format(&messy).unwrap(), src);
    }

    #[test]
    fn rest_in_a_function_type() {
        let src = "struct Command(name: string, run: (..., string) -> string, a: (string, ...) -> int, b: (...) -> unknown);\n";
        assert_eq!(format(src).unwrap(), src);
        assert_eq!(format(&src.replace("(..., string)", "( ... ,string)")).unwrap(), src);
    }

    #[test]
    fn use_of_a_function_and_as() {
        let src = "use Json.decode;\nuse Json.name as json;\nuse Shop.Web as W;\nuse Shop.Web.Http as H;\n\nmodule M {\n    export function f(): int -> W.Http.g(json(1));\n}\n";
        assert_eq!(format(src).unwrap(), src);
        assert_eq!(format(&src.replace("name as", "name   as")).unwrap(), src);
    }

    #[test]
    fn unchecked_reads() {
        let src = "module M {\nfunction f(m:map<string,int>,s:Shop):int{\nunchecked m[\"a\"]+=1;\nunchecked s.counts.tea??=0;\nunchecked m[\"b\"]++;\nconst {tea,coffee:c}=unchecked stock();\nreturn match (s) {\nx if unchecked x.counts.tea>1 -> unchecked m[\"a\"].x[k]+5,\n_ -> (unchecked m[\"a\"])+5,\n};\n}\n}\n";
        let want = "module M {\n    function f(m: map<string, int>, s: Shop): int {\n        unchecked m[\"a\"] += 1;\n        unchecked s.counts.tea ??= 0;\n        unchecked m[\"b\"]++;\n        const {tea, coffee: c} = unchecked stock();\n        return match (s) {\n            x if unchecked x.counts.tea > 1 -> unchecked m[\"a\"].x[k] + 5,\n            _ -> (unchecked m[\"a\"]) + 5,\n        };\n    }\n}\n";
        assert_eq!(format(src).unwrap(), want);
        assert_eq!(format(want).unwrap(), want);
    }

    #[test]
    fn fallback_assignments() {
        let src = "module M {\nfunction f(p:int|#none,u:User):int{\nlet port=p;\nport??=80;\nu.visits ??=0;\nlet m = {};\nm[\"a\"]??=1;\nreturn port;\n}\n}\n";
        let want = "module M {\n    function f(p: int | #none, u: User): int {\n        let port = p;\n        port ??= 80;\n        u.visits ??= 0;\n        let m = {};\n        m[\"a\"] ??= 1;\n        return port;\n    }\n}\n";
        assert_eq!(format(src).unwrap(), want);
        assert_eq!(format(want).unwrap(), want);
    }

    #[test]
    fn fallbacks() {
        let src = "module M {\n    function f(user: string | #none): string {\n        const a = user ?? \"guest\";\n        const b = #ok ?? 1;\n        const c = (g()?)?;\n        const d = x ?? y ?? raise \"no\";\n        return f(a)? ? a : leap_year?(b);\n    }\n}\n";
        assert_eq!(format(src).unwrap(), src);
        let messy = src.replace("user ?? ", "user??").replace("#ok ?? 1", "#ok??1").replace("x ?? y", "x?? y");
        assert_eq!(format(&messy).unwrap(), src);
    }
}
