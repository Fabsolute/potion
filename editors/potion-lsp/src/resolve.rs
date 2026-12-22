//! Name resolution for go-to-definition, references, highlights and rename.
//!
//! Works on the comment-preserving token stream, so it keeps working while
//! the file has type or parse errors. Rules (match the compiler):
//! - functions are module-wide, a name followed by `(` is a call;
//! - parameters are visible in the whole function body;
//! - `let x = ...;` binds `x` after the `;` (so `let x = x + 1;` refers to
//!   the outer `x`) until the end of the enclosing block; inner blocks may
//!   shadow.

use std::collections::HashMap;

use potion_fmt::{Kind, Token};

const KEYWORDS: [&str; 10] =
    ["module", "export", "pure", "function", "return", "let", "if", "else", "true", "false"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SymKind {
    Module,
    Function,
    Parameter,
    Variable,
}

#[derive(Debug, Clone)]
#[allow(dead_code)] // name/kind are for future hover/rename checks
pub struct Symbol {
    pub name: String,
    pub kind: SymKind,
    /// Index (into `Resolved::tokens`) of the defining identifier.
    pub def: usize,
}

pub struct Resolved {
    pub tokens: Vec<Token>,
    pub symbols: Vec<Symbol>,
    /// token index -> symbol index, for every identifier that resolved.
    pub refs: HashMap<usize, usize>,
    /// token index -> (module, function) for `Module.function` references.
    /// The module token (the last segment of `System.Math`) maps to
    /// `(module, None)`. Modules are as written until [`Resolved::qualify`]
    /// turns them into full names.
    pub remote: HashMap<usize, (String, Option<String>)>,
    /// `namespace System.Text;`
    pub namespace: Option<String>,
    /// `use System;` lines: (path, token index of its last segment).
    pub uses: Vec<(String, usize)>,
    /// Extern modules declared in this file (Potion-side name -> symbol).
    pub extern_modules: HashMap<String, usize>,
    /// Their functions: (module, function) -> symbol.
    pub extern_fns: HashMap<(String, String), usize>,
    /// The Potion module of this file: (full name, symbol).
    pub module: Option<(String, usize)>,
    /// Its functions: name -> symbol.
    pub functions: HashMap<String, usize>,
    /// Map shorthand entries (`{tea}` = `{tea: tea}`, also in `let {tea} =
    /// m;`): renaming the variable must keep the key.
    pub shorthand: std::collections::HashSet<usize>,
}

impl Resolved {
    /// The full names `reference` may mean here, most specific first (as
    /// the compiler's `resolve::candidates`).
    pub fn candidates(&self, reference: &str) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        let all = self
            .namespace
            .iter()
            .chain(self.uses.iter().map(|(u, _)| u))
            .map(|ns| format!("{ns}.{reference}"))
            .chain(std::iter::once(reference.to_string()));
        for c in all {
            if !out.contains(&c) {
                out.push(c);
            }
        }
        out
    }

    /// The full name of module reference `written`: the own namespace's
    /// module wins, else the first one that exists, else `written` itself.
    pub fn qualify_name(&self, written: &str, exists: &dyn Fn(&str) -> bool) -> String {
        self.candidates(written).into_iter().find(|c| exists(c)).unwrap_or_else(|| written.to_string())
    }

    /// Rewrites `remote` to full module names.
    pub fn qualify(&mut self, exists: &dyn Fn(&str) -> bool) {
        let mut memo: HashMap<String, String> = HashMap::new();
        let remote = std::mem::take(&mut self.remote);
        for (t, (m, f)) in remote {
            let full = memo.entry(m.clone()).or_insert_with(|| self.qualify_name(&m, exists)).clone();
            self.remote.insert(t, (full, f));
        }
    }

    /// Token index of the identifier at (0-based line, 0-based char column).
    pub fn token_at(&self, line0: usize, col: usize) -> Option<usize> {
        self.tokens.iter().position(|t| {
            t.kind == Kind::Word
                && t.line == line0 + 1
                && col >= t.col
                && col <= t.col + t.text.chars().count()
        })
    }

    pub fn remote_at(&self, line0: usize, col: usize) -> Option<&(String, Option<String>)> {
        self.remote.get(&self.token_at(line0, col)?)
    }

    /// The project-wide name of the module or module function under the
    /// cursor (extern or Potion): `(module, None)` or `(module, Some(f))`.
    pub fn project_key_at(&self, line0: usize, col: usize) -> Option<(String, Option<String>)> {
        if let Some(k) = self.remote_at(line0, col) {
            return Some(k.clone());
        }
        let sym = self.symbol_at(line0, col)?;
        if let Some((m, _)) = self.extern_modules.iter().find(|(_, s)| **s == sym) {
            return Some((m.clone(), None));
        }
        if let Some(((m, f), _)) = self.extern_fns.iter().find(|(_, s)| **s == sym) {
            return Some((m.clone(), Some(f.clone())));
        }
        let (m, msym) = self.module.as_ref()?;
        if *msym == sym {
            return Some((m.clone(), None));
        }
        let (f, _) = self.functions.iter().find(|(_, s)| **s == sym)?;
        Some((m.clone(), Some(f.clone())))
    }

    /// Whether `key` names an extern (declared in this file) rather than a
    /// Potion module.
    pub fn is_local_extern(&self, key: &(String, Option<String>)) -> bool {
        self.extern_modules.contains_key(&key.0)
    }

    /// Tokens naming `key` in this file: its declaration and local uses
    /// (an extern block or this file's Potion module of that name), plus
    /// `Module.function` calls.
    pub fn project_occurrences(&self, key: &(String, Option<String>)) -> Vec<usize> {
        let own = self.module.as_ref().filter(|(m, _)| *m == key.0);
        let local = match (&key.1, own) {
            (None, Some((_, s))) => Some(s),
            (Some(f), Some(_)) => self.functions.get(f),
            (None, None) => self.extern_modules.get(&key.0),
            (Some(f), None) => self.extern_fns.get(&(key.0.clone(), f.clone())),
        };
        let mut v = local.map(|&s| self.occurrences(s)).unwrap_or_default();
        v.extend(self.remote.iter().filter(|(_, k)| *k == key).map(|(t, _)| *t));
        v.sort_unstable();
        v
    }

    pub fn symbol_at(&self, line0: usize, col: usize) -> Option<usize> {
        self.refs.get(&self.token_at(line0, col)?).copied()
    }

    /// All token indices referring to `sym`, declaration first.
    pub fn occurrences(&self, sym: usize) -> Vec<usize> {
        let mut v: Vec<usize> =
            self.refs.iter().filter(|(_, s)| **s == sym).map(|(t, _)| *t).collect();
        v.sort_unstable();
        v
    }
}

/// Does a `{` after `prev` start a map literal (not a block)?
fn opens_map(prev: &str) -> bool {
    matches!(
        prev,
        "return" | "let" | "..." | "=" | "(" | "[" | "," | ":" | "|" | "==" | "!=" | "&&" | "||" | "+" | "-" | "*" | "/"
            | "%" | "<" | "<=" | ">=" | "!" | "{"
    )
}

/// `a.b.c(`: a remote call (`module.function(`), unlike field reads `a.b`.
fn is_call_path(tokens: &[Token], mut j: usize) -> bool {
    while tokens.get(j + 1).is_some_and(|t| t.text == ".") && tokens.get(j + 2).is_some_and(is_ident) {
        j += 2;
    }
    // `Math.` while typing counts as a module reference too.
    tokens.get(j + 1).is_some_and(|t| t.text == "(")
        || (tokens.get(j + 1).is_some_and(|t| t.text == ".") && !tokens.get(j + 2).is_some_and(is_ident))
}

fn is_ident(t: &Token) -> bool {
    t.kind == Kind::Word && !KEYWORDS.contains(&t.text.as_str())
}

pub fn resolve(text: &str) -> Option<Resolved> {
    let tokens: Vec<Token> = potion_fmt::tokenize(text)
        .ok()?
        .into_iter()
        .filter(|t| t.kind != Kind::Comment)
        .collect();
    let mut symbols: Vec<Symbol> = Vec::new();
    let mut refs: HashMap<usize, usize> = HashMap::new();
    let mut remote: HashMap<usize, (String, Option<String>)> = HashMap::new();
    let txt = |i: usize| tokens.get(i).map(|t| t.text.as_str()).unwrap_or("");

    // `namespace A.B;` and `use A.B;` lines at the top.
    let path_at = |mut k: usize| -> Option<(String, usize, usize)> {
        let mut p = String::new();
        loop {
            if !tokens.get(k).is_some_and(is_ident) {
                return None;
            }
            p.push_str(txt(k));
            if txt(k + 1) == "." {
                p.push('.');
                k += 2;
            } else {
                return Some((p, k, k + 1));
            }
        }
    };
    let mut k = 0;
    let mut namespace = None;
    let mut uses = Vec::new();
    if txt(0) == "namespace" {
        if let Some((p, _, next)) = path_at(1) {
            namespace = Some(p);
            k = next + (txt(next) == ";") as usize;
        }
    }
    while txt(k) == "use" {
        let Some((p, last, next)) = path_at(k + 1) else { break };
        uses.push((p, last));
        k = next + (txt(next) == ";") as usize;
    }

    // Pass 1: modules and functions. Functions of the Potion module are
    // module-wide; functions of `extern module X` are reached as `X.f`.
    let mut functions: HashMap<String, usize> = HashMap::new();
    let mut extern_modules: HashMap<String, usize> = HashMap::new();
    let mut extern_fns: HashMap<(String, String), usize> = HashMap::new();
    let mut current_extern: Option<String> = None;
    let mut shorthand = std::collections::HashSet::new();
    let mut module: Option<(String, usize)> = None;
    for i in 0..tokens.len() {
        let kind = match txt(i) {
            "module" => SymKind::Module,
            "function" => SymKind::Function,
            _ => continue,
        };
        if tokens.get(i + 1).is_some_and(is_ident) {
            let is_extern_header = kind == SymKind::Module
                && ((i >= 1 && txt(i - 1) == "extern")
                    || (i >= 2 && txt(i - 2) == "extern" && txt(i - 1) == "elixir"));
            // `extern module math as Math`: code uses the alias, so that is
            // the definition; the target name is left alone (no rename).
            // `Date.Range`: without an alias the last segment is the name.
            let mut last = i + 1;
            while is_extern_header && txt(last + 1) == "." && tokens.get(last + 2).is_some_and(is_ident) {
                last += 2;
            }
            // `function encode! as encode(...)` in an extern block: the alias.
            let aliasable = is_extern_header || (kind == SymKind::Function && current_extern.is_some());
            let def = if aliasable && txt(last + 1) == "as" && tokens.get(last + 2).is_some_and(is_ident) {
                last + 2
            } else {
                last
            };
            let name = tokens[def].text.clone();
            let id = symbols.len();
            symbols.push(Symbol { name: name.clone(), kind, def });
            refs.insert(def, id);
            match kind {
                SymKind::Module => {
                    let is_extern = is_extern_header;
                    current_extern = is_extern.then(|| name.clone());
                    if is_extern {
                        extern_modules.entry(name).or_insert(id);
                    } else if module.is_none() {
                        let full = match &namespace {
                            Some(ns) => format!("{ns}.{name}"),
                            None => name,
                        };
                        module = Some((full, id));
                    }
                }
                _ => match &current_extern {
                    Some(m) => {
                        extern_fns.entry((m.clone(), name)).or_insert(id);
                    }
                    None => {
                        functions.entry(name).or_insert(id);
                    }
                },
            }
        }
    }

    // Pass 2: walk each function with a scope stack.
    let mut i = 0;
    while i < tokens.len() {
        if txt(i) != "function" {
            i += 1;
            continue;
        }
        let mut scopes: Vec<HashMap<String, usize>> = vec![HashMap::new()];
        // Parameters: `name :` inside the parameter list.
        let mut j = if txt(i + 2) == "as" { i + 4 } else { i + 2 };
        if txt(j) == "(" {
            j += 1;
            while j < tokens.len() && txt(j) != ")" {
                if is_ident(&tokens[j]) && txt(j + 1) == ":" {
                    let id = symbols.len();
                    symbols.push(Symbol {
                        name: tokens[j].text.clone(),
                        kind: SymKind::Parameter,
                        def: j,
                    });
                    refs.insert(j, id);
                    scopes[0].insert(tokens[j].text.clone(), id);
                }
                j += 1;
            }
        }
        // Skip the return type up to the body; extern functions end in `;`.
        while j < tokens.len() && !matches!(txt(j), "{" | ";") {
            j += 1;
        }
        if txt(j) == ";" {
            i = j + 1;
            continue;
        }
        let mut depth = 0usize;
        // Open braces of the body: true for a map literal.
        let mut braces: Vec<bool> = Vec::new();
        // `let` bindings wait for their `;` before they become visible.
        let mut pending: Vec<(usize, Vec<(String, usize)>)> = Vec::new(); // (scope depth, names)
        while j < tokens.len() {
            let t = &tokens[j];
            match t.text.as_str() {
                "{" => {
                    braces.push(j > 0 && opens_map(txt(j - 1)));
                    depth += 1;
                    scopes.push(HashMap::new());
                }
                "}" => {
                    braces.pop();
                    scopes.pop();
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                }
                ";" => {
                    if let Some((d, names)) = pending.pop() {
                        if let Some(scope) = scopes.get_mut(d) {
                            for (name, id) in names {
                                scope.insert(name, id);
                            }
                        }
                    }
                }
                // `let (a, _, b) = ...;` / `let {tea, coffee: c} = m;`
                "let" if matches!(txt(j + 1), "(" | "{" | "[") => {
                    let mut k = j + 1;
                    let mut stack: Vec<&str> = Vec::new();
                    let mut names = Vec::new();
                    loop {
                        let s = txt(k);
                        match s {
                            // `{[key]: name}`: a computed key, not a pattern.
                            "[" if stack.last() == Some(&"{") && matches!(txt(k - 1), "{" | ",") => stack.push("key"),
                            "(" | "{" | "[" => stack.push(s),
                            ")" | "}" | "]" => {
                                stack.pop();
                            }
                            // `{[k]: z}`: `k` is a variable reference.
                            _ if is_ident(&tokens[k]) && stack.contains(&"key") => {
                                if let Some(id) = scopes.iter().rev().find_map(|sc| sc.get(s).copied()) {
                                    refs.insert(k, id);
                                }
                            }
                            _ if is_ident(&tokens[k])
                                && !stack.contains(&"key")
                                && txt(k + 1) != ":"
                                && s != "_" =>
                            {
                                if stack.last() == Some(&"{") && matches!(txt(k - 1), "{" | ",") {
                                    shorthand.insert(k);
                                }
                                let id = symbols.len();
                                symbols.push(Symbol { name: s.to_string(), kind: SymKind::Variable, def: k });
                                refs.insert(k, id);
                                names.push((s.to_string(), id));
                            }
                            _ => {}
                        }
                        k += 1;
                        if stack.is_empty() || k >= tokens.len() {
                            break;
                        }
                    }
                    pending.push((scopes.len() - 1, names));
                    j = k;
                    continue;
                }
                "let" if tokens.get(j + 1).is_some_and(is_ident) => {
                    let id = symbols.len();
                    let name = tokens[j + 1].text.clone();
                    symbols.push(Symbol { name: name.clone(), kind: SymKind::Variable, def: j + 1 });
                    refs.insert(j + 1, id);
                    pending.push((scopes.len() - 1, vec![(name, id)]));
                    j += 2;
                    // Skip the optional `: type`.
                    if txt(j) == ":" {
                        j += 2;
                    }
                    continue;
                }
                // A map key (`{tea: 1}`) or a field read (`m.tea`, `f().tea`).
                _ if is_ident(t) && (txt(j + 1) == ":" || (j > 0 && txt(j - 1) == ".")) => {}
                _ if is_ident(t) && txt(j + 1) == "." && !is_call_path(&tokens, j) => {
                    // `m.tea.x`: the variable `m`, then field reads.
                    if let Some(id) = scopes.iter().rev().find_map(|s| s.get(&t.text).copied()) {
                        refs.insert(j, id);
                    }
                }
                _ if is_ident(t) && txt(j + 1) == "." => {
                    // `Module.function` / `System.Math.function`: not a
                    // local name. Extern modules declared in this file
                    // resolve here; others are Potion modules.
                    let mut segs = vec![j];
                    while txt(segs[segs.len() - 1] + 1) == "." {
                        let next = segs[segs.len() - 1] + 2;
                        if !tokens.get(next).is_some_and(is_ident) {
                            break;
                        }
                        segs.push(next);
                    }
                    let end = segs[segs.len() - 1] + 1;
                    // `System.Math.` while typing: all segments are the module.
                    let func = if txt(end) == "." { None } else { segs.pop() };
                    let module = segs.iter().map(|&s| txt(s)).collect::<Vec<_>>().join(".");
                    let mtok = segs[segs.len() - 1];
                    let function = func.map(|f| (f, tokens[f].text.clone()));
                    if let Some(&m) = extern_modules.get(&module) {
                        refs.insert(mtok, m);
                        if let Some((ft, f)) = &function {
                            if let Some(s) = extern_fns.get(&(module.clone(), f.clone())) {
                                refs.insert(*ft, *s);
                            }
                        }
                    } else {
                        remote.insert(mtok, (module.clone(), None));
                        if let Some((ft, f)) = function {
                            remote.insert(ft, (module, Some(f)));
                        }
                    }
                    j = end;
                    continue;
                }
                _ if is_ident(t) => {
                    if braces.last() == Some(&true)
                        && j > 0
                        && matches!(txt(j - 1), "{" | ",")
                        && matches!(txt(j + 1), "," | "}")
                    {
                        shorthand.insert(j);
                    }
                    if txt(j + 1) == "(" {
                        if let Some(&id) = functions.get(&t.text) {
                            refs.insert(j, id);
                        }
                    } else if let Some(id) =
                        scopes.iter().rev().find_map(|s| s.get(&t.text).copied())
                    {
                        refs.insert(j, id);
                    }
                }
                _ => {}
            }
            j += 1;
        }
        i = j.max(i + 1);
    }
    Some(Resolved { tokens, symbols, refs, remote, namespace, uses, extern_modules, extern_fns, module, functions, shorthand })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn defn(src: &str, line0: usize, col: usize) -> Option<(usize, usize)> {
        let r = resolve(src).unwrap();
        let s = r.symbol_at(line0, col)?;
        let t = &r.tokens[r.symbols[s].def];
        Some((t.line - 1, t.col))
    }

    const SRC: &str = "\
module M {
    function f(x: int): int {
        let y: int = x + 1;
        if y > 0 {
            let x = x * 2;
            return g(x);
        }
        return y;
    }
    function g(a: int): int { return a; }
}
";

    #[test]
    fn params_lets_calls_and_shadowing() {
        // `x` in `x + 1` -> parameter
        assert_eq!(defn(SRC, 2, 21), Some((1, 15)));
        // `y` in `y > 0` -> let y
        assert_eq!(defn(SRC, 3, 11), Some((2, 12)));
        // `x` in `let x = x * 2` (rhs) -> parameter, not the new x
        assert_eq!(defn(SRC, 4, 20), Some((1, 15)));
        // `x` in `g(x)` -> inner let x
        assert_eq!(defn(SRC, 5, 21), Some((4, 16)));
        // `g` call -> function g
        assert_eq!(defn(SRC, 5, 19), Some((9, 13)));
        // `y` after the inner block still -> outer let y
        assert_eq!(defn(SRC, 7, 15), Some((2, 12)));
        // keywords resolve to nothing
        assert_eq!(defn(SRC, 7, 8), None);
    }

    #[test]
    fn remote_calls_are_not_local() {
        let src = "module M {\n    function area(x: int): int {\n        return Geometry.area(x, 1);\n    }\n}\n";
        let r = resolve(src).unwrap();
        // `area` after the dot is not the local `area`
        assert_eq!(r.symbol_at(2, 25), None);
        assert_eq!(r.remote_at(2, 25), Some(&("Geometry".to_string(), Some("area".to_string()))));
        assert_eq!(r.remote_at(2, 16), Some(&("Geometry".to_string(), None)));
        // `x` inside the args still resolves to the parameter
        assert_eq!(defn(src, 2, 29), Some((1, 18)));
    }

    #[test]
    fn extern_functions_resolve_in_file() {
        let src = "extern module math {\n    function sqrt(x: float): float;\n}\nmodule M {\n    function sqrt(): int { return 1; }\n    function f(): float {\n        return math.sqrt(2.0) + sqrt();\n    }\n}\n";
        // `math.sqrt` -> extern declaration (line 1), not the local sqrt
        assert_eq!(defn(src, 6, 22), Some((1, 13)));
        // `math` -> extern module name
        assert_eq!(defn(src, 6, 16), Some((0, 14)));
        // plain `sqrt()` -> local function (line 4)
        assert_eq!(defn(src, 6, 33), Some((4, 13)));
        let r = resolve(src).unwrap();
        assert_eq!(r.remote_at(6, 22), None);
    }

    #[test]
    fn extern_alias() {
        let src = "extern module math as Math {\n    function sqrt(x: float): float;\n}\nmodule M {\n    function f(): float {\n        return Math.sqrt(2.0);\n    }\n}\n";
        // `Math` -> the alias in the header
        assert_eq!(defn(src, 5, 16), Some((0, 22)));
        // `Math.sqrt` -> the declaration
        assert_eq!(defn(src, 5, 21), Some((1, 13)));
        let r = resolve(src).unwrap();
        // the target `math` is not a reference of the alias
        assert_eq!(r.symbol_at(0, 15), None);
        let m = r.symbol_at(5, 16).unwrap();
        assert_eq!(r.occurrences(m).len(), 2);
    }

    #[test]
    fn dotted_extern_names() {
        let src = "extern elixir module Date.Range {\n    function new(a: int): int;\n}\nextern elixir module Calendar.ISO as Iso {\n    function f(): int;\n}\nmodule M {\n    function g(): int {\n        return Range.new(1) + Iso.f();\n    }\n}\n";
        // `Range` -> last segment of Date.Range
        assert_eq!(defn(src, 8, 16), Some((0, 26)));
        // `Range.new` -> its declaration
        assert_eq!(defn(src, 8, 22), Some((1, 13)));
        // `Iso` -> the alias
        assert_eq!(defn(src, 8, 32), Some((3, 37)));
    }

    #[test]
    fn extern_function_alias() {
        let src = "extern elixir module Jason {\n    function encode! as encode(x: int): int;\n}\nmodule M {\n    function f(y: int): int {\n        return Jason.encode(y);\n    }\n}\n";
        // `Jason.encode` -> the alias in the declaration
        assert_eq!(defn(src, 5, 23), Some((1, 24)));
        // the parameter after an alias still resolves
        let r = resolve(src).unwrap();
        assert!(r.symbols.iter().any(|s| s.name == "x" && s.kind == SymKind::Parameter));
        assert_eq!(r.symbol_at(1, 15), None);
    }

    #[test]
    fn namespaces_and_dotted_calls() {
        let src = "namespace System.Text;\nuse System;\nmodule Format {\n    function f(x: int): int {\n        return Math.sq(x) + System.Math.cube(x) + Legacy.Math.sq(1);\n    }\n}\n";
        let mut r = resolve(src).unwrap();
        assert_eq!(r.namespace.as_deref(), Some("System.Text"));
        assert_eq!(r.uses.iter().map(|u| u.0.as_str()).collect::<Vec<_>>(), ["System"]);
        assert_eq!(r.module.as_ref().unwrap().0, "System.Text.Format");
        // `System.Math.cube`: `Math` is the module token, `cube` the function.
        assert_eq!(r.remote_at(4, 36), Some(&("System.Math".to_string(), None)));
        assert_eq!(r.remote_at(4, 42), Some(&("System.Math".to_string(), Some("cube".to_string()))));
        assert_eq!(r.remote_at(4, 30), None);
        let known = ["System.Math", "Legacy.Math"];
        r.qualify(&|m| known.contains(&m));
        assert_eq!(r.remote_at(4, 16), Some(&("System.Math".to_string(), None)));
        assert_eq!(r.remote_at(4, 42), Some(&("System.Math".to_string(), Some("cube".to_string()))));
        assert_eq!(r.remote_at(4, 62), Some(&("Legacy.Math".to_string(), Some("sq".to_string()))));
        // `x` after the dotted calls is still the parameter
        assert!(r.symbol_at(4, 45).is_some());
    }

    #[test]
    fn tuples_maps_and_patterns() {
        let src = "module M {\n    function f(m: map<atom, int>): int {\n        let tea = m.tea;\n        let (a, _, b) = (1, 2, 3);\n        let {coffee, milk: c} = {coffee: tea, milk: a};\n        let n = {tea, a: b};\n        return n.a + coffee + c + m[:x];\n    }\n    function g(xs: list<int>): list<int> {\n        let [h, ...tl] = xs;\n        let {[h]: v, ...[_, ...q]} = xs;\n        return [...tl, h, ...xs];\n    }\n}\n";
        let r = resolve(src).unwrap();
        // `m.tea`: `m` is the parameter, `tea` a field (not the later variable)
        assert_eq!(defn(src, 2, 19), Some((1, 15)));
        assert_eq!(defn(src, 2, 21), None);
        assert!(r.remote.is_empty(), "{:?}", r.remote);
        // tuple and map pattern bindings
        assert_eq!(defn(src, 6, 23), Some((4, 13)));
        assert_eq!(defn(src, 6, 30), Some((4, 27)));
        assert_eq!(defn(src, 6, 34), Some((1, 15)));
        // keys are not references: `coffee:` in the literal, `a:` in `{tea, a: b}`
        assert_eq!(defn(src, 4, 34), None);
        assert_eq!(defn(src, 5, 23), None);
        // the value `tea` and shorthand `{tea}` refer to the variable
        assert_eq!(defn(src, 4, 42), Some((2, 12)));
        assert_eq!(defn(src, 5, 18), Some((2, 12)));
        assert!(r.shorthand.contains(&r.token_at(5, 18).unwrap()));
        assert!(r.shorthand.contains(&r.token_at(4, 14).unwrap()));
        assert!(!r.shorthand.contains(&r.token_at(4, 27).unwrap()));
        // `b` after `a:`
        assert_eq!(defn(src, 5, 26), Some((3, 19)));
        // list pattern with rest; spreads refer to variables
        assert_eq!(defn(src, 11, 20), Some((9, 19)));
        assert_eq!(defn(src, 11, 23), Some((9, 13)));
        assert_eq!(defn(src, 11, 30), Some((8, 15)));
        // computed pattern key: a reference; nested rest binds `q`
        assert_eq!(defn(src, 10, 14), Some((9, 13)));
        let r = resolve(src).unwrap();
        assert!(r.symbols.iter().any(|s| s.name == "q" && s.kind == SymKind::Variable));
        assert!(!r.symbols.iter().any(|s| s.name == "h" && s.def == r.token_at(10, 14).unwrap()));
    }

    #[test]
    fn occurrences_of_param() {
        let r = resolve(SRC).unwrap();
        let s = r.symbol_at(1, 15).unwrap();
        let lines: Vec<_> = r.occurrences(s).iter().map(|&t| r.tokens[t].line).collect();
        assert_eq!(lines, [2, 3, 5]);
    }
}
