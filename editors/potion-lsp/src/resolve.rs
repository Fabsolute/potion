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

const KEYWORDS: [&str; 14] =
    ["module", "export", "pure", "function", "return", "let", "if", "else", "true", "false", "for", "while", "try", "raise"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SymKind {
    Module,
    Function,
    Parameter,
    Variable,
    /// `type Name = ...;`, and `struct Name(...)`
    Type,
    /// A struct's field: `name` in `struct User(name: string)`.
    Field,
    /// `outer` in `outer: for ...`, `break outer;`
    Label,
    /// `pattern Circle(r: float) -> (#circle, r);`: also in `functions`,
    /// since it is used like one (`Circle(2.0)`, `List.map(xs, Circle)`).
    Pattern,
    /// `export const READ = 0b100;` in a module, struct or server: also in
    /// `functions` (or the struct's), since it is named like one
    /// (`READ`, `Files.READ`).
    Constant,
    /// `Audit` in `Log as Audit: Console("audit")` of a `provide` block,
    /// taken by `log: Log = provided Audit`.
    Provided,
}

/// An entry of a `provide { ... }` block (the program's, or a statement's).
#[derive(Debug, Clone)]
pub struct ProvideEntry {
    /// The type as written: `Store`, `server<Users>`, `list<Check>`.
    pub ty: String,
    /// `Audit` of `Log as Audit: ...`.
    pub name: Option<String>,
    /// `once` or `scoped`.
    pub mode: Option<String>,
    /// Token range of the entry: its first token and the last.
    pub first: usize,
    pub last: usize,
    /// Is it the top-level block's (not a statement's)?
    pub top: bool,
}

/// The `provide { ... }` blocks of `tokens`: (the `provide` token, the
/// closing `}`, top level?). At the top (after `}` or `;`, or first) and as
/// a statement (after `{`, `}` or `;` in a body).
pub fn provide_blocks(tokens: &[Token]) -> Vec<(usize, usize, bool)> {
    let mut out = Vec::new();
    let mut depth = 0usize;
    for k in 0..tokens.len() {
        match tokens[k].text.as_str() {
            "(" | "[" | "{" => depth += 1,
            ")" | "]" | "}" => depth = depth.saturating_sub(1),
            "provide"
                if tokens[k].kind == Kind::Word
                    && tokens.get(k + 1).is_some_and(|n| n.text == "{")
                    && (k == 0 || matches!(tokens[k - 1].text.as_str(), "{" | "}" | ";")) =>
            {
                out.push((k, matching_close(tokens, k + 1), depth == 0));
            }
            _ => {}
        }
    }
    out
}

/// The entries of the block whose `{` is at `open` and `}` at `close`.
pub fn provide_entries(tokens: &[Token], open: usize, close: usize, top: bool) -> Vec<ProvideEntry> {
    let txt = |i: usize| tokens.get(i).map(|t| t.text.as_str()).unwrap_or("");
    let mut out = Vec::new();
    let mut k = open + 1;
    while k < close {
        let first = k;
        // The type: up to `as` or `:` outside `<...>`.
        let mut angle = 0usize;
        let mut ty = String::new();
        while k < close {
            match txt(k) {
                "<" => angle += 1,
                ">" => angle = angle.saturating_sub(1),
                "as" | ":" if angle == 0 => break,
                _ => {}
            }
            ty.push_str(txt(k));
            if txt(k) == "," {
                ty.push(' ');
            }
            k += 1;
        }
        let name = (txt(k) == "as").then(|| {
            k += 2;
            txt(k - 1).to_string()
        });
        let mode = (txt(k) == ":" && matches!(txt(k + 1), "once" | "scoped") && !matches!(txt(k + 2), "," | "}" | "." | "(")).then(|| txt(k + 1).to_string());
        let end = scan_to(tokens, k, &[","]).min(close);
        if !ty.is_empty() {
            out.push(ProvideEntry { ty, name, mode, first, last: end.saturating_sub(1).max(first), top });
        }
        k = end + 1;
    }
    out
}

/// A name in capitals (`READ`, `MAX_SIZE`): a constant, never a variable.
pub fn is_const_name(s: &str) -> bool {
    s.starts_with(|c: char| c.is_ascii_uppercase()) && s.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
}

/// What a `StructDecl` declares.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeclKind {
    Struct,
    /// `server Cache(fields) { functions and handlers }`
    Server,
    /// `supervisor App(options) { child name = ...; }`: the children are
    /// its fields.
    Supervisor,
    /// `interface Money for T { function add(a: T, b: T): T; }`
    Interface,
}

/// `struct User(name: string) { functions }` in this file; also a server
/// (its state's fields, its functions and handlers) or a supervisor (its
/// children).
#[derive(Debug, Clone)]
pub struct StructDecl {
    pub kind: DeclKind,
    /// The struct's name (a `Type` symbol).
    pub sym: usize,
    pub fields: Vec<(String, usize)>,
    pub functions: Vec<(String, usize)>,
    /// Tokens from `struct` to the end of its declaration.
    pub span: (usize, usize),
    /// Other parts of a `partial` declaration: their spans.
    pub more: Vec<(usize, usize)>,
    /// At the top of the file (not private to the module).
    pub top: bool,
    /// A supervisor's entries, in order.
    pub children: Vec<Child>,
    /// `struct Euro(...): Money, Node`: the interfaces it implements.
    pub implements: Vec<String>,
    /// `extern server Rooms(...)`: a library's process; its exported
    /// functions take its name first, which callers leave out.
    pub external: bool,
}

/// `Counter(count: 100) as Clicks;` or `Payments();` in a supervisor.
#[derive(Debug, Clone)]
pub struct Child {
    /// The `as` name, else the type's last segment.
    pub name: String,
    /// The entry's `Field` symbol (defined at the `as` name, or at the type).
    pub field: usize,
    /// The type as written (`Counter`, `Shop.Payments`).
    pub ty: String,
    pub named: bool,
    /// `Cart(user_id: _)`: the fields given at run time, the key.
    pub keys: Vec<String>,
}

/// The entries that path `segs` names from supervisor `sup`, one `Field`
/// symbol per segment: `App.Ledger` (an unnamed nested supervisor adds
/// nothing), `App.PaymentsEu.Ledger` (a named one adds its name). Stops at
/// a server, or at a segment that names nothing.
/// `App.on(node).Pay.Ledger` with `App` at `sup`: the tokens of the path
/// after the call (`Pay`, `Ledger`); `None` without `.on(`.
pub fn on_node_path(tokens: &[Token], sup: usize) -> Option<Vec<usize>> {
    let txt = |i: usize| tokens.get(i).map(|t| t.text.as_str()).unwrap_or("");
    if txt(sup + 1) != "." || txt(sup + 2) != "on" || txt(sup + 3) != "(" {
        return None;
    }
    let mut p = matching_close(tokens, sup + 3);
    let mut out = Vec::new();
    while txt(p + 1) == "." && tokens.get(p + 2).is_some_and(|t| t.kind == Kind::Word) {
        p += 2;
        out.push(p);
    }
    Some(out)
}

pub fn supervisor_path(structs: &HashMap<String, StructDecl>, sup: &str, segs: &[&str]) -> Vec<usize> {
    fn find<'a>(structs: &'a HashMap<String, StructDecl>, sup: &str, name: &str, depth: usize) -> Option<&'a Child> {
        let sd = structs.get(sup).filter(|sd| sd.kind == DeclKind::Supervisor)?;
        sd.children.iter().find_map(|c| {
            let short = c.ty.rsplit('.').next().unwrap_or(&c.ty);
            let nested = structs.get(short).is_some_and(|n| n.kind == DeclKind::Supervisor);
            if nested && !c.named {
                (depth < 8).then(|| find(structs, short, name, depth + 1)).flatten()
            } else {
                (c.name == name).then_some(c)
            }
        })
    }
    let mut out = Vec::new();
    let mut cur = sup.to_string();
    for seg in segs {
        let Some(c) = find(structs, &cur, seg, 0) else { break };
        out.push(c.field);
        let short = c.ty.rsplit('.').next().unwrap_or(&c.ty).to_string();
        if !structs.get(&short).is_some_and(|n| n.kind == DeclKind::Supervisor) {
            break;
        }
        cur = short;
    }
    out
}

#[derive(Debug, Clone)]
#[allow(dead_code)] // name/kind are for future hover/rename checks
pub struct Symbol {
    pub name: String,
    pub kind: SymKind,
    /// Index (into `Resolved::tokens`) of the defining identifier.
    pub def: usize,
}

#[derive(Clone)]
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
    /// Interfaces of other files that structs here implement: their
    /// functions (set by the server before [`Resolved::link_members`]).
    pub other_interfaces: HashMap<String, Vec<String>>,
    /// `use System;` lines: (path, token index of its last segment).
    pub uses: Vec<(String, usize)>,
    /// `use Json.decode;`, `use Json.name as json;`: (the name the file
    /// calls, module, function).
    pub use_fns: Vec<(String, String, String)>,
    /// `use Shop.Web as W;`: (alias, the name it stands for).
    pub use_as: Vec<(String, String)>,
    /// Tokens that name something by an alias of a `use ... as` line (the
    /// alias, its calls, `Web` of `Web.Http`): renaming what they stand for
    /// leaves them as they are.
    pub aliased: std::collections::HashSet<usize>,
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
    /// This file's `type` declarations: name -> symbol (the first of a name).
    pub types: HashMap<String, usize>,
    /// Every `type` of a name, told apart by how many type arguments it
    /// takes: name -> (fewest, most, symbol) (`type Page<T>` and `type
    /// Page<T, Cursor>`; defaults count).
    pub type_arities: HashMap<String, Vec<(usize, usize, usize)>>,
    /// Functions of one name told apart by how many arguments they take
    /// (`factorial(n)` and `factorial(n, acc)`): the first one's symbol ->
    /// (fewest, most, symbol) of each, in written order. Each has a
    /// symbol of its own, and a call refers to the one it takes.
    pub arity_groups: HashMap<usize, Vec<(usize, usize, usize)>>,
    /// token index -> (module, type) for qualified types (`Shop.Price`):
    /// the type name token. The module token is in `remote` as for calls.
    pub remote_types: HashMap<usize, (String, String)>,
    /// token index -> (lib module, type) for built-in types used by their
    /// bare names (`Option`, `Result`), unless this module has its own.
    pub lib_types: HashMap<usize, (String, String)>,
    /// token index -> (lib module, function) for calls of native functions
    /// by their bare names (`send(pid, msg)`, `self()`), unless this module
    /// has its own function of that name.
    pub lib_calls: HashMap<usize, (String, String)>,
    /// This file's structs: name -> declaration.
    pub structs: HashMap<String, StructDecl>,
    /// The entries of this file's `provide { ... }` blocks.
    pub provides: Vec<ProvideEntry>,
}

impl Resolved {
    /// The full names `reference` may mean here, most specific first (as
    /// the compiler's `resolve::candidates`).
    pub fn candidates(&self, reference: &str) -> Vec<String> {
        // `W.Http` with `use Shop.Web as W;`: only what it stands for.
        for (alias, target) in &self.use_as {
            if reference == alias {
                return vec![target.clone()];
            }
            if let Some(rest) = reference.strip_prefix(alias.as_str()).and_then(|r| r.strip_prefix('.')) {
                return vec![format!("{target}.{rest}")];
            }
        }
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
        let types = std::mem::take(&mut self.remote_types);
        for (t, (m, n)) in types {
            let full = memo.entry(m.clone()).or_insert_with(|| self.qualify_name(&m, exists)).clone();
            self.remote_types.insert(t, (full, n));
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
        // (of functions of one name, all are under the first's key)
        let sym = self.arity_root(self.symbol_at(line0, col)?);
        if let Some((m, _)) = self.extern_modules.iter().find(|(_, s)| **s == sym) {
            return Some((m.clone(), None));
        }
        if let Some(((m, f), _)) = self.extern_fns.iter().find(|(_, s)| **s == sym) {
            return Some((m.clone(), Some(f.clone())));
        }
        // A struct of this file, or one of its fields or functions.
        for (short, sd) in &self.structs {
            let member = sd.fields.iter().chain(sd.functions.iter()).find(|(_, s)| *s == sym);
            if sd.sym == sym || member.is_some() {
                return Some((self.struct_full(short)?, member.map(|(n, _)| n.clone())));
            }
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
        let own_struct = self.structs.keys().find(|s| self.struct_full(s).as_deref() == Some(key.0.as_str()));
        if let Some(sd) = own_struct.map(|s| &self.structs[s]) {
            let local = match &key.1 {
                None => Some(sd.sym),
                Some(f) => sd.fields.iter().chain(sd.functions.iter()).find(|(n, _)| n == f).map(|(_, s)| *s),
            };
            let mut v: Vec<usize> = local.map(|s| self.arity_symbols(s).into_iter().flat_map(|s| self.occurrences(s)).collect()).unwrap_or_default();
            v.extend(self.remote.iter().filter(|(_, k)| *k == key).map(|(t, _)| *t));
            v.sort_unstable();
            return v;
        }
        let own = self.module.as_ref().filter(|(m, _)| *m == key.0);
        let local = match (&key.1, own) {
            (None, Some((_, s))) => Some(s),
            (Some(f), Some(_)) => self.functions.get(f),
            (None, None) => self.extern_modules.get(&key.0),
            (Some(f), None) => self.extern_fns.get(&(key.0.clone(), f.clone())),
        };
        let mut v: Vec<usize> = local.map(|&s| self.arity_symbols(s).into_iter().flat_map(|s| self.occurrences(s)).collect()).unwrap_or_default();
        v.extend(self.remote.iter().filter(|(_, k)| *k == key).map(|(t, _)| *t));
        v.sort_unstable();
        v
    }

    /// The struct declared here whose short name ends `full` (`Structs.Tally`).
    /// `struct Day(...)` in `extern elixir module Date as ExDate { ... }`:
    /// the Elixir module it belongs to (`Date`).
    pub fn extern_struct_module(&self, name: &str) -> Option<String> {
        let sd = self.structs.get(name).filter(|sd| sd.kind == DeclKind::Struct)?;
        extern_block_module(&|k| self.tokens.get(k).map(|t| t.text.as_str()).unwrap_or(""), sd.span.0)
    }

    pub fn local_struct(&self, full: &str) -> Option<&StructDecl> {
        self.structs.get(full.rsplit('.').next().unwrap_or(full))
    }

    /// The full name of struct `short` declared here: `Ns.User`, or
    /// `Module.Item` for one private to the module.
    pub fn struct_full(&self, short: &str) -> Option<String> {
        let sd = self.structs.get(short)?;
        let module = self.module.as_ref().map(|(m, _)| m.clone());
        Some(match (sd.top, &self.namespace, module) {
            (false, _, Some(m)) => format!("{m}.{short}"),
            (_, Some(ns), _) => format!("{ns}.{short}"),
            _ => short.to_string(),
        })
    }

    /// The type a function returns, when it is a single name (`User`,
    /// `Shop.Item`): `def` is the function's name token.
    pub fn return_type_of(&self, def: usize) -> Option<String> {
        let txt = |i: usize| self.tokens.get(i).map(|t| t.text.as_str()).unwrap_or("");
        let open = (def..self.tokens.len().min(def + 64)).find(|&k| txt(k) == "(")?;
        let close = scan_to(&self.tokens, open + 1, &[]);
        if txt(close + 1) != ":" {
            return None;
        }
        let mut at = close + 2;
        if txt(at) == "server" && txt(at + 1) == "<" {
            at += 2;
        }
        let mut name = txt(at).to_string();
        let mut k = at + 1;
        while txt(k) == "." && self.tokens.get(k + 1).is_some_and(is_ident) {
            name.push('.');
            name.push_str(txt(k + 1));
            k += 2;
        }
        name.starts_with(|c: char| c.is_ascii_uppercase()).then_some(name)
    }

    /// [`member`](Self::member) where the name is called (`name(`): a
    /// server's handler before its field of that name
    /// (`Basket("ada").items()` with `items: int` and `call items`).
    pub fn member_called(&self, short: &str, name: &str, called: bool) -> Option<usize> {
        let handler = called
            .then(|| self.structs.get(short))
            .flatten()
            .and_then(|sd| sd.functions.iter().find(|(n, _)| n == name).map(|(_, s)| *s));
        handler.or_else(|| self.member(short, name))
    }

    /// Member `name` of struct `short` (a field or function), or for a
    /// supervisor the entry at path `name` (`PaymentsEu.Ledger`).
    pub fn member(&self, short: &str, name: &str) -> Option<usize> {
        let sd = self.structs.get(short)?;
        if sd.kind == DeclKind::Supervisor {
            let segs: Vec<&str> = name.split('.').collect();
            let path = supervisor_path(&self.structs, short, &segs);
            return (path.len() == segs.len()).then(|| path.last().copied()).flatten();
        }
        sd.fields.iter().chain(sd.functions.iter()).find(|(n, _)| n == name).map(|(_, s)| *s).or_else(|| {
            // A default function of an interface it implements (of this file).
            sd.implements.iter().find_map(|i| {
                let id = self.structs.get(i).filter(|d| d.kind == DeclKind::Interface)?;
                id.functions.iter().find(|(n, _)| n == name).map(|(_, s)| *s)
            })
        })
    }

    /// `<T: number>`, `<T: Money & Shop.Named>` of type parameter `sym`:
    /// whether it is a number, and the interfaces (last segments).
    pub fn bounds(&self, sym: usize) -> Option<(bool, Vec<String>)> {
        let s = self.symbols.get(sym)?;
        if s.kind != SymKind::Type {
            return None;
        }
        let txt = |i: usize| self.tokens.get(i).map(|t| t.text.as_str()).unwrap_or("");
        if txt(s.def + 1) != ":" || !matches!(txt(s.def - 1), "<" | ",") {
            return None;
        }
        let (mut number, mut interfaces) = (false, Vec::new());
        let mut depth = 0i32;
        let mut k = s.def + 2;
        while k < self.tokens.len() {
            match txt(k) {
                "<" => depth += 1,
                ">" if depth == 0 => break,
                ">" => depth -= 1,
                "," if depth == 0 => break,
                "number" if depth == 0 => number = true,
                // `<K: atom>` (see `atom_bound`)
                "atom" if depth == 0 && txt(k - 1) == ":" => {}
                // `<T: json>`: built in, like `number` (see `json_bound`)
                "json" if depth == 0 && matches!(txt(k - 1), ":" | "&") => {}
                _ if depth == 0 && is_ident(&self.tokens[k]) && matches!(txt(k - 1), ":" | "&") => {
                    let mut last = k;
                    while txt(last + 1) == "." && self.tokens.get(last + 2).is_some_and(is_ident) {
                        last += 2;
                    }
                    interfaces.push(txt(last).to_string());
                    k = last;
                }
                _ => {}
            }
            k += 1;
        }
        Some((number, interfaces))
    }

    /// `<K: atom>` of type parameter `sym`.
    pub fn atom_bound(&self, sym: usize) -> bool {
        let Some(s) = self.symbols.get(sym).filter(|_| self.bounds(sym).is_some()) else { return false };
        self.tokens.get(s.def + 2).is_some_and(|t| t.text == "atom")
    }

    /// `<T: json>` (or `<T: json & Money>`) of type parameter `sym`.
    /// `<T: json | Binary>`: the structs after `json |`, which a `T` may
    /// also be (docs/language.md).
    pub fn json_or(&self, sym: usize) -> Vec<String> {
        let Some(s) = self.symbols.get(sym).filter(|s| s.kind == SymKind::Type) else { return Vec::new() };
        let txt = |i: usize| self.tokens.get(i).map(|t| t.text.as_str()).unwrap_or("");
        let Some(json) = (s.def + 2..self.tokens.len()).take_while(|&k| !matches!(txt(k), "," | ">" | "(" | "{" | ";")).find(|&k| txt(k) == "json" && matches!(txt(k - 1), ":" | "&")) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        let mut k = json + 1;
        while txt(k) == "|" && self.tokens.get(k + 1).is_some_and(is_ident) {
            let mut name = txt(k + 1).to_string();
            k += 2;
            while txt(k) == "." && self.tokens.get(k + 1).is_some_and(is_ident) {
                name = format!("{name}.{}", txt(k + 1));
                k += 2;
            }
            out.push(name);
        }
        out
    }

    pub fn json_bound(&self, sym: usize) -> bool {
        let Some(s) = self.symbols.get(sym).filter(|s| s.kind == SymKind::Type) else { return false };
        let txt = |i: usize| self.tokens.get(i).map(|t| t.text.as_str()).unwrap_or("");
        if txt(s.def + 1) != ":" || !matches!(txt(s.def - 1), "<" | ",") {
            return false;
        }
        let mut k = s.def + 1;
        while matches!(txt(k), ":" | "&") {
            if txt(k + 1) == "json" && !matches!(txt(k + 2), "." | "<") {
                return true;
            }
            // past one bound: `Shop.Money`, `Bag<int>`
            k += 2;
            while txt(k) == "." {
                k += 2;
            }
            if txt(k) == "<" {
                let mut d = 0i32;
                loop {
                    match txt(k) {
                        "<" => d += 1,
                        ">" => d -= 1,
                        "" => return false,
                        _ => {}
                    }
                    k += 1;
                    if d == 0 {
                        break;
                    }
                }
            }
        }
        false
    }

    /// The type parameter `name` in scope at token `at` (the nearest one
    /// declared before it with bounds): its interfaces as `Money&Named`.
    pub fn bound_interfaces(&self, name: &str, at: usize) -> Option<String> {
        let (id, _) = self.symbols.iter().enumerate().filter(|(_, s)| s.kind == SymKind::Type && s.name == name && s.def < at).max_by_key(|(_, s)| s.def)?;
        let (_, ifs) = self.bounds(id)?;
        (!ifs.is_empty()).then(|| ifs.join("&"))
    }

    /// `T.empty()` with `T: Money`: the functions after a bounded type
    /// parameter.
    pub fn link_bounded_calls(&mut self) {
        for k in 0..self.tokens.len().saturating_sub(2) {
            let Some(&s) = self.refs.get(&k) else { continue };
            if self.tokens[k + 1].text != "." || !is_ident(&self.tokens[k + 2]) || self.refs.contains_key(&(k + 2)) {
                continue;
            }
            let Some((_, ifs)) = self.bounds(s) else { continue };
            if !ifs.is_empty() {
                let name = self.tokens[k + 2].text.clone();
                self.link(k + 2, &ifs.join("&"), &name);
            }
        }
    }

    /// Inside `interface Shape for T`: the interface whose `T` the token is.
    pub fn interface_self(&self, k: usize) -> Option<String> {
        let t = self.tokens.get(k)?;
        let (name, _) = self.structs.iter().find(|(_, sd)| sd.kind == DeclKind::Interface && sd.span.0 < k && k < sd.span.1)?;
        let sd = &self.structs[name];
        // `interface Name<..> for T {`: the word after `for`
        let f = (sd.span.0..sd.span.1).find(|&i| self.tokens[i].text == "for")?;
        (self.tokens.get(f + 1)?.text == t.text).then(|| name.clone())
    }

    /// The supervisor entry whose field is `sym`.
    pub fn child_of(&self, sym: usize) -> Option<&Child> {
        self.structs.values().flat_map(|sd| sd.children.iter()).find(|c| c.field == sym)
    }

    /// The struct (or server) a member gives, as written: a field's declared
    /// type (`server<Cache>` gives `Cache`), a supervisor child's server, or
    /// what a function returns. Handlers give nothing (their reply is not
    /// the state).
    pub fn member_type(&self, sym: usize) -> Option<String> {
        let txt = |i: usize| self.tokens.get(i).map(|t| t.text.as_str()).unwrap_or("");
        let def = self.symbols[sym].def;
        match self.symbols[sym].kind {
            SymKind::Function => {
                if def > 0 && matches!(txt(def - 1), "call" | "cast") {
                    return None;
                }
                self.return_type_of(def)
            }
            SymKind::Field => {
                // A supervisor's entry: its server or supervisor.
                if let Some(c) = self.structs.values().flat_map(|sd| sd.children.iter()).find(|c| c.field == sym) {
                    return Some(c.ty.clone());
                }
                // `field: Type`
                let mut k = if txt(def + 1) == ":" { def + 2 } else { return None };
                if txt(k) == "server" && txt(k + 1) == "<" {
                    k += 2;
                }
                let mut name = txt(k).to_string();
                while txt(k + 1) == "." && self.tokens.get(k + 2).is_some_and(is_ident) {
                    name.push('.');
                    name.push_str(txt(k + 2));
                    k += 2;
                }
                name.starts_with(|c: char| c.is_ascii_uppercase()).then_some(name)
            }
            _ => None,
        }
    }

    /// The struct (as written or full) of the value ending at token `k`: a
    /// variable (`struct_of`), a construction `User(...)`, or a call whose
    /// function returns one (`ret` for functions of other files' structs).
    /// `value_struct` for callers outside: the struct of the value ending
    /// at token `k`, from this resolution's links.
    pub fn value_struct_at(
        &self,
        k: usize,
        struct_of: &dyn Fn(usize) -> Option<String>,
        ret: &dyn Fn(&str, &str) -> Option<String>,
    ) -> Option<String> {
        self.value_struct(k, struct_of, ret)
    }

    fn value_struct(
        &self,
        k: usize,
        struct_of: &dyn Fn(usize) -> Option<String>,
        ret: &dyn Fn(&str, &str) -> Option<String>,
    ) -> Option<String> {
        let txt = |i: usize| self.tokens.get(i).map(|t| t.text.as_str()).unwrap_or("");
        if txt(k) != ")" {
            if let Some((m, Some(f))) = self.remote.get(&k) {
                // `App.clicks` of another file: the child's server.
                return ret(m, f);
            }
            let s = *self.refs.get(&k)?;
            return match self.symbols[s].kind {
                SymKind::Variable | SymKind::Parameter => struct_of(s),
                SymKind::Field => self.member_type(s),
                _ => None,
            };
        }
        let mut d = 0i32;
        let mut o = k;
        loop {
            match txt(o) {
                ")" => d += 1,
                "(" => d -= 1,
                _ => {}
            }
            if d == 0 || o == 0 {
                break;
            }
            o -= 1;
        }
        let callee = o.checked_sub(1)?;
        if let Some(&s) = self.refs.get(&callee) {
            if let Some((n, _)) = self.structs.iter().find(|(_, sd)| sd.sym == s) {
                return Some(n.clone());
            }
            // `App.Cart(42)`: a keyed entry gives its server.
            if matches!(self.symbols[s].kind, SymKind::Function | SymKind::Field) {
                return self.member_type(s);
            }
            return None;
        }
        match self.remote.get(&callee)? {
            // `User(...)` of another file
            (m, None) => Some(m.clone()),
            (m, Some(f)) => ret(m, f),
        }
    }

    /// Links `value.field`, `value.f()`, `value.f` and `{...value, field: v}`:
    /// to this file's struct declarations, or as `(struct, Some(member))` in
    /// `remote` for a struct of another file. `struct_of` gives the struct
    /// of a variable or parameter symbol (from the type checker), `ret` the
    /// struct a function of another file's struct returns.
    pub fn link_members(&mut self, struct_of: &dyn Fn(usize) -> Option<String>, ret: &dyn Fn(&str, &str) -> Option<String>) {
        for j in 1..self.tokens.len() {
            let text = |r: &Self, i: usize| r.tokens.get(i).map(|t| t.text.clone()).unwrap_or_default();
            if text(self, j) == "."
                && self.tokens.get(j + 1).is_some_and(is_ident)
                && !self.refs.contains_key(&(j + 1))
                && !self.remote.contains_key(&(j + 1))
            {
                if let Some(st) = self.value_struct(j - 1, struct_of, ret) {
                    let name = text(self, j + 1);
                    self.link(j + 1, &st, &name);
                }
            }
            // `{...user, age: 37}`
            if text(self, j) == "..." && text(self, j - 1) == "{" {
                if let Some(st) = self.value_struct(j + 1, struct_of, ret) {
                    let mut d = 0i32;
                    let mut k = j + 2;
                    while k < self.tokens.len() {
                        match text(self, k).as_str() {
                            "(" | "[" | "{" => d += 1,
                            ")" | "]" | "}" if d == 0 => break,
                            ")" | "]" | "}" => d -= 1,
                            ":" if d == 0 && text(self, k - 2) == "," => {
                                let name = text(self, k - 1);
                                self.link(k - 1, &st, &name);
                            }
                            _ => {}
                        }
                        k += 1;
                    }
                }
            }
        }
    }

    /// Token `t` names member `name` of struct `st`.
    fn link(&mut self, t: usize, st: &str, name: &str) {
        // `chat.join(...)` on a `Topic`: built into the compiler.
        if st == "Topic" {
            return;
        }
        // `m: T` with `<T: Money & Named>`: the interface that has it
        if st.contains('&') {
            for i in st.split('&') {
                if let Some(id) = self.local_struct(i).and_then(|_| self.member(i, name)) {
                    self.refs.insert(t, id);
                    return;
                }
                if self.other_interfaces.get(i).is_some_and(|fs| fs.iter().any(|f| f == name)) {
                    self.remote.insert(t, (i.to_string(), Some(name.to_string())));
                    return;
                }
            }
            return;
        }
        match self.local_struct(st) {
            Some(_) => {
                // (its own, or an interface's default)
                let short = st.rsplit('.').next().unwrap_or(st).to_string();
                let called = self.tokens.get(t + 1).is_some_and(|n| n.text == "(");
                if let Some(id) = self.member_called(&short, name, called) {
                    self.refs.insert(t, id);
                } else if let Some(i) = self.structs[&short].implements.iter().find(|i| self.other_interfaces.get(*i).is_some_and(|fs| fs.iter().any(|f| f == name))) {
                    // a default of an interface in another file
                    self.remote.insert(t, (i.clone(), Some(name.to_string())));
                }
            }
            None => {
                self.remote.insert(t, (st.to_string(), Some(name.to_string())));
            }
        }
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

/// The lib module that exports type `name` (`Option` -> `Core`).
pub fn lib_type_module(name: &str) -> Option<String> {
    potion::builtin::modules()
        .iter()
        .find(|m| m.types.iter().any(|t| t.export && t.name == name))
        .map(|m| m.name.clone())
}

/// Defines the type parameters `<T, U>` starting at `lt` (if it is a `<`),
/// in scope from `lt` to `end`. Returns the token after the `>`.
fn define_type_params(
    tokens: &[Token],
    lt: usize,
    end: usize,
    symbols: &mut Vec<Symbol>,
    refs: &mut HashMap<usize, usize>,
    scopes: &mut Vec<(usize, usize, Vec<(String, usize)>)>,
) -> usize {
    if tokens.get(lt).is_none_or(|t| t.text != "<") {
        return lt;
    }
    let mut names = Vec::new();
    let mut k = lt + 1;
    // `<T, E = string>`: a name after `<` or `,` (not inside a default's own
    // `<...>`) is a parameter; a default (`= A`) is a use.
    let mut depth = 0usize;
    while k < tokens.len() && !(tokens[k].text == ">" && depth == 0) {
        match tokens[k].text.as_str() {
            "<" => depth += 1,
            ">" => depth -= 1,
            _ => {}
        }
        if depth == 0 && is_ident(&tokens[k]) && matches!(tokens[if tokens[k - 1].text == "..." { k - 2 } else { k - 1 }].text.as_str(), "<" | ",") {
            let id = symbols.len();
            symbols.push(Symbol { name: tokens[k].text.clone(), kind: SymKind::Type, def: k });
            refs.insert(k, id);
            names.push((tokens[k].text.clone(), id));
        }
        k += 1;
    }
    scopes.push((lt, end, names));
    k + 1
}

/// The first token from `start` on that is one of `stops` outside any
/// brackets (or the closing bracket of the enclosing ones, or the end).
/// The bracket that closes the one at `open` (`;` inside does not stop it).
pub fn matching_close(tokens: &[Token], open: usize) -> usize {
    let mut depth = 0usize;
    for (k, t) in tokens.iter().enumerate().skip(open) {
        match t.text.as_str() {
            "(" | "[" | "{" => depth += 1,
            ")" | "]" | "}" => {
                depth -= 1;
                if depth == 0 {
                    return k;
                }
            }
            _ => {}
        }
    }
    tokens.len()
}

/// How many type arguments a declaration whose `<` (if any) is at `at`
/// takes: (fewest, most); a default makes an argument optional, and `...A`
/// is any number of them.
fn declared_arity(tokens: &[Token], at: usize) -> (usize, usize) {
    let txt = |k: usize| tokens.get(k).map(|t| t.text.as_str()).unwrap_or("");
    if txt(at) != "<" {
        return (0, 0);
    }
    let (mut most, mut defaults, mut many) = (1usize, 0usize, false);
    let mut d = 0i32;
    let mut k = at + 1;
    while k < tokens.len() {
        match txt(k) {
            "<" | "(" | "[" => d += 1,
            ">" | ")" | "]" if d == 0 => break,
            ">" | ")" | "]" => d -= 1,
            ">>" if d <= 1 => break,
            ">>" => d -= 2,
            "," if d == 0 => most += 1,
            "=" if d == 0 => defaults += 1,
            "..." if d == 0 => many = true,
            ";" | "{" => break,
            _ => {}
        }
        k += 1;
    }
    // `<...In, Out>`: one or more.
    if many {
        return (most - 1, usize::MAX);
    }
    (most - defaults.min(most), most)
}

/// How many type arguments the type name at `k` is written with
/// (`Page<string, int>`: 2; `...` counts as one); 0 without `<`.
pub fn type_argument_count(tokens: &[Token], k: usize) -> usize {
    let txt = |k: usize| tokens.get(k).map(|t| t.text.as_str()).unwrap_or("");
    if txt(k + 1) != "<" {
        return 0;
    }
    let mut n = 1usize;
    let mut d = 0i32;
    let mut j = k + 2;
    while j < tokens.len() {
        match txt(j) {
            "<" | "(" | "[" => d += 1,
            ">" | ")" | "]" if d == 0 => break,
            ">" | ")" | "]" => d -= 1,
            ">>" if d <= 1 => break,
            ">>" => d -= 2,
            "," if d == 0 => n += 1,
            ";" | "{" | "}" => break,
            _ => {}
        }
        j += 1;
    }
    n
}

/// The `type` named `name` that takes `count` type arguments, of several of
/// one name; None when there is just one (the caller takes it as before).
pub fn pick_type(arities: &HashMap<String, Vec<(usize, usize, usize)>>, name: &str, count: usize) -> Option<usize> {
    let all = arities.get(name).filter(|all| all.len() > 1)?;
    all.iter().find(|(fewest, most, _)| *fewest <= count && count <= *most).or_else(|| all.first()).map(|&(_, _, id)| id)
}

/// Whether a lambda may start after the token `prev`: where an expression
/// starts, but not after `if`, `after` or `in`, where the first `->` ends a
/// guard, a time or a comprehension's source or filter.
fn lambda_may_follow(prev: &str) -> bool {
    matches!(prev, "(" | "[" | "," | "=" | "return" | "->" | "|>" | ":" | "?" | "??" | "raise")
}

/// The end of a lambda's return type that starts at `start`: the token after
/// it (`->` for a lambda), or None where something no type has comes first.
/// The arrow form is in parentheses there, so the first `->` outside
/// brackets ends it.
fn lambda_return_type_end(tokens: &[Token], start: usize) -> Option<usize> {
    let mut k = start;
    let mut angle = 0usize;
    while k < tokens.len() {
        let t = &tokens[k];
        match t.text.as_str() {
            "(" | "[" => k = scan_to(tokens, k + 1, &[]),
            "<" => angle += 1,
            ">" if angle > 0 => angle -= 1,
            "," if angle > 0 => {}
            "." | "|" | "..." => {}
            _ if angle == 0 && t.text == "->" => return Some(k),
            _ if t.kind == Kind::Word || t.kind == Kind::Atom => {}
            _ => return None,
        }
        k += 1;
    }
    None
}

/// The interfaces (last segments) listed from the `:` at `colon` to `end`:
/// `: Money, Shop.Named`.
fn listed_interfaces(tokens: &[Token], colon: usize, end: usize) -> Vec<String> {
    let mut out = Vec::new();
    for k in colon + 1..end.min(tokens.len()) {
        if is_ident(&tokens[k]) && matches!(tokens[k - 1].text.as_str(), ":" | ",") {
            let mut last = k;
            while text_at(tokens, last + 1) == "." && tokens.get(last + 2).is_some_and(is_ident) {
                last += 2;
            }
            out.push(tokens[last].text.clone());
        }
    }
    out
}

fn scan_to(tokens: &[Token], start: usize, stops: &[&str]) -> usize {
    let mut depth = 0usize;
    let mut k = start;
    while k < tokens.len() {
        let s = tokens[k].text.as_str();
        if depth == 0 && stops.contains(&s) {
            return k;
        }
        match s {
            "(" | "[" | "{" => depth += 1,
            ")" | "]" | "}" => {
                if depth == 0 {
                    return k;
                }
                depth -= 1;
            }
            ";" if depth == 0 => return k,
            _ => {}
        }
        k += 1;
    }
    k
}

/// Defines the names a pattern (`tokens[start..end]`) binds and returns
/// them. Map keys are not names; `{tea}` is a shorthand; computed keys
/// (`{[k]: v}`) refer to variables; `n: int` binds `n` and skips the type.
#[allow(clippy::too_many_arguments)]
fn bind_pattern(
    tokens: &[Token],
    start: usize,
    end: usize,
    kind: SymKind,
    symbols: &mut Vec<Symbol>,
    refs: &mut HashMap<usize, usize>,
    shorthand: &mut std::collections::HashSet<usize>,
    scopes: &[HashMap<String, usize>],
    structs: &HashMap<String, StructDecl>,
    remote: &mut HashMap<usize, (String, Option<String>)>,
) -> Vec<(String, usize)> {
    let txt = |i: usize| tokens.get(i).map(|t| t.text.as_str()).unwrap_or("");
    let mut stack: Vec<&str> = Vec::new();
    // The structs of open `User(` patterns ("S(" on `stack`).
    let mut spats: Vec<String> = Vec::new();
    let mut names: Vec<(String, usize)> = Vec::new();
    // In `bytes(body, length - 2)`, the size: (stack depth inside the
    // segment's `(`). Its names are uses: an earlier segment's, else an
    // outer variable.
    let mut size: Option<usize> = None;
    let mut k = start;
    while k < end {
        let s = txt(k);
        if let Some(depth) = size {
            match s {
                "(" | "[" | "{" => stack.push(s),
                ")" | "]" | "}" => {
                    stack.pop();
                    if stack.len() < depth {
                        size = None;
                    }
                }
                _ if is_ident(&tokens[k]) && !(k > 0 && txt(k - 1) == ".") => {
                    let id = names.iter().rev().find(|(n, _)| n == s).map(|(_, id)| *id)
                        .or_else(|| scopes.iter().rev().find_map(|sc| sc.get(s).copied()));
                    if let Some(id) = id {
                        refs.insert(k, id);
                    }
                }
                _ => {}
            }
            k += 1;
            continue;
        }
        // (a list pattern's entries too: `[port: p, [k]: v, ...rest]`)
        let entry_start = matches!(stack.last(), Some(&"{") | Some(&"[")) && k > 0 && matches!(txt(k - 1), "{" | "[" | ",");
        match s {
            // `bytes[u8(v), ...]`: segments, not struct patterns.
            "[" if k > start && txt(k - 1) == "bytes" => stack.push("B["),
            "bytes" if txt(k + 1) == "[" => {}
            _ if is_ident(&tokens[k]) && txt(k + 1) == "(" && stack.last() == Some(&"B[") => {
                stack.push("B(");
                k += 2;
                continue;
            }
            "," if stack.last() == Some(&"B(") => size = Some(stack.len()),
            "[" if entry_start => stack.push("key"),
            "(" | "{" | "[" => stack.push(s),
            ")" | "}" | "]" => {
                if stack.pop() == Some("S(") {
                    spats.pop();
                }
            }
            // `User(name, active: false)`, `Shop.Item(n)`: a struct pattern.
            _ if is_ident(&tokens[k]) && txt(k + 1) == "(" => {
                if k == 0 || txt(k - 1) != "." {
                    match structs.get(s) {
                        Some(sd) => {
                            refs.insert(k, sd.sym);
                        }
                        None => {
                            remote.insert(k, (s.to_string(), None));
                        }
                    }
                }
                stack.push("S(");
                spats.push(s.to_string());
                k += 2;
                continue;
            }
            // `Shop.` in `Shop.Item(n)`: not a binding.
            _ if is_ident(&tokens[k]) && txt(k + 1) == "." => {}
            // `active: false` in `User(...)`: a field, then its pattern.
            _ if is_ident(&tokens[k]) && stack.last() == Some(&"S(") && txt(k + 1) == ":" && matches!(txt(k - 1), "(" | ",") => {
                match spats.last().map(|n| (n, structs.get(n))) {
                    Some((_, Some(sd))) => {
                        if let Some(&(_, id)) = sd.fields.iter().find(|(f, _)| f == s) {
                            refs.insert(k, id);
                        }
                    }
                    // `Shop.Item(n, price: p)`: the struct is the last segment,
                    // its module is not known here.
                    Some((n, None)) if k > 0 && !n.is_empty() => {
                        remote.insert(k, (n.clone(), Some(s.to_string())));
                    }
                    _ => {}
                }
                k += 2;
                continue;
            }
            _ if is_ident(&tokens[k]) && stack.contains(&"key") => {
                if let Some(id) = scopes.iter().rev().find_map(|sc| sc.get(s).copied()) {
                    refs.insert(k, id);
                }
            }
            // `==id`: the variable from before the pattern, not a binding.
            _ if is_ident(&tokens[k]) && k > 0 && txt(k - 1) == "==" => {
                if let Some(id) = scopes.iter().rev().find_map(|sc| sc.get(s).copied()) {
                    refs.insert(k, id);
                }
            }
            // `(:ok, n) as whole`: `as` names the whole value (bound next).
            "as" if k > start && tokens.get(k + 1).is_some_and(is_ident) => {}
            // `{tea: p}`: a key
            _ if is_ident(&tokens[k]) && entry_start && txt(k + 1) == ":" => {}
            // `Files.READ`: another module's constant (linked later)
            _ if is_ident(&tokens[k]) && txt(k + 1) == "." && tokens.get(k + 2).is_some_and(is_ident) => {
                let mut segs = vec![k];
                while txt(segs[segs.len() - 1] + 1) == "." && tokens.get(segs[segs.len() - 1] + 2).is_some_and(is_ident) {
                    segs.push(segs[segs.len() - 1] + 2);
                }
                let last = *segs.last().unwrap();
                // (`Shop.Item(n)`: a struct pattern, below)
                if txt(last + 1) != "(" {
                    let module = segs[..segs.len() - 1].iter().map(|&s| txt(s)).collect::<Vec<_>>().join(".");
                    remote.insert(segs[segs.len() - 2], (module.clone(), None));
                    remote.insert(last, (module, Some(txt(last).to_string())));
                    k = last + 1;
                    continue;
                }
            }
            // `READ ->`: a constant (linked later)
            _ if is_ident(&tokens[k]) && is_const_name(s) => {}
            // `(:holiday, name) | (:vacation, name)`: one variable in all
            // alternatives.
            _ if is_ident(&tokens[k]) && names.iter().any(|(n, _)| n == s) => {
                let id = names.iter().find(|(n, _)| n == s).unwrap().1;
                refs.insert(k, id);
                if txt(k + 1) == ":" {
                    // `(n: int) | (n: float)`: skip the type.
                    let mut d = 0i32;
                    k += 2;
                    while k < end {
                        match txt(k) {
                            "(" | "[" | "<" => d += 1,
                            ")" | "]" | "}" | ">" if d > 0 => d -= 1,
                            "," | ")" | "]" | "}" if d == 0 => break,
                            _ => {}
                        }
                        k += 1;
                    }
                    continue;
                }
            }
            _ if is_ident(&tokens[k]) && !matches!(s, "_" | "true" | "false") => {
                if entry_start && stack.last() == Some(&"{") && matches!(txt(k + 1), "," | "}") {
                    shorthand.insert(k);
                }
                let id = symbols.len();
                symbols.push(Symbol { name: s.to_string(), kind, def: k });
                refs.insert(k, id);
                names.push((s.to_string(), id));
                if txt(k + 1) == ":" {
                    // `n: int`: skip the type up to `,` or the closing bracket.
                    let mut d = 0i32;
                    k += 2;
                    while k < end {
                        match txt(k) {
                            "(" | "[" | "<" => d += 1,
                            ")" | "]" | "}" | ">" if d > 0 => d -= 1,
                            "," | ")" | "]" | "}" if d == 0 => break,
                            _ => {}
                        }
                        k += 1;
                    }
                    continue;
                }
            }
            _ => {}
        }
        k += 1;
    }
    names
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

/// `"Hello ${user.name}!"` as `"Hello ${`, `user`, `.`, `name`, `}!"`: the
/// code inside a string's `${...}` as tokens at their own columns, so that
/// its names resolve like any other.
pub fn expand_strings(tokens: Vec<Token>) -> Vec<Token> {
    expand_strings_in(tokens, 0)
}

/// [`expand_strings`] for code `depth` strings deep. Past the compiler's
/// limit (`nesting::MAX`, an error there) a string stays whole: one call
/// per level would overflow the stack.
fn expand_strings_in(tokens: Vec<Token>, depth: usize) -> Vec<Token> {
    let mut out = Vec::with_capacity(tokens.len());
    for t in tokens {
        if t.kind != Kind::Str || !t.text.contains("${") || depth >= potion::nesting::MAX {
            out.push(t);
            continue;
        }
        let chars: Vec<char> = t.text.chars().collect();
        // (a `sql"..."` may span lines: the line and column of `chars[at]`)
        let at = |at: usize| match chars[..at].iter().rposition(|&c| c == '\n') {
            Some(nl) => (t.line + chars[..at].iter().filter(|&&c| c == '\n').count(), at - nl - 1),
            None => (t.line, t.col + at),
        };
        let piece = |from: usize, to: usize, first: bool| Token {
            kind: Kind::Str,
            text: chars[from..to].iter().collect(),
            newlines_before: if first { t.newlines_before } else { 0 },
            line: at(from).0,
            col: at(from).1,
        };
        let mut text_start = 0;
        let mut i = 1;
        let mut first = true;
        while i < chars.len() {
            match chars[i] {
                '\\' => i += 2,
                '$' if chars.get(i + 1) == Some(&'{') => {
                    // The code: up to the matching `}`, past strings inside
                    // (and their own `${...}`).
                    let code_start = i + 2;
                    let k = interpolation_end(&chars, code_start);
                    out.push(piece(text_start, code_start, first));
                    first = false;
                    let code: String = chars[code_start..k.min(chars.len())].iter().collect();
                    if let Ok(inner) = potion_fmt::tokenize(&code) {
                        let (line, col) = at(code_start);
                        for mut c in expand_strings_in(inner, depth + 1) {
                            // (`c.line` counts from 1 in the code)
                            if c.line == 1 {
                                c.col += col;
                            }
                            c.line += line - 1;
                            c.newlines_before = 0;
                            out.push(c);
                        }
                    }
                    text_start = k;
                    i = k + 1;
                }
                _ => i += 1,
            }
        }
        out.push(piece(text_start, chars.len(), first));
    }
    out
}

/// The `}` that closes the `${` whose code starts at `start` (or the end):
/// strings inside are skipped, with their own `${...}` in them.
fn interpolation_end(chars: &[char], start: usize) -> usize {
    // Open code (with its `{` depth) and strings, innermost last.
    enum Open {
        Code(usize),
        Str,
    }
    let mut stack = vec![Open::Code(1)];
    let mut k = start;
    while k < chars.len() {
        match (stack.last_mut(), chars[k]) {
            (Some(Open::Str), '\\') => k += 1,
            (Some(Open::Str), '"') => {
                stack.pop();
            }
            (Some(Open::Str), '$') if chars.get(k + 1) == Some(&'{') => {
                stack.push(Open::Code(1));
                k += 1;
            }
            (Some(Open::Code(_)), '"') => stack.push(Open::Str),
            (Some(Open::Code(d)), '{') => *d += 1,
            (Some(Open::Code(d)), '}') => {
                *d -= 1;
                if *d == 0 {
                    stack.pop();
                    if stack.is_empty() {
                        return k;
                    }
                }
            }
            _ => {}
        }
        k += 1;
    }
    chars.len()
}

pub fn resolve(text: &str) -> Option<Resolved> {
    let mut tokens: Vec<Token> = Vec::new();
    for t in expand_strings(potion_fmt::tokenize(text).ok()?).into_iter().filter(|t| t.kind != Kind::Comment) {
        // `user?.name`, `x?`: the name and a `?` (only an extern function's
        // Elixir name, after `function`, keeps its `?`).
        let after_function = tokens.last().is_some_and(|p: &Token| p.text == "function");
        if t.kind == Kind::Word && t.text.len() > 1 && t.text.ends_with('?') && !after_function {
            let name = t.text[..t.text.len() - 1].to_string();
            let col = t.col + name.chars().count();
            tokens.push(Token { text: name, ..t.clone() });
            tokens.push(Token { kind: Kind::Punct, text: "?".into(), newlines_before: 0, line: t.line, col });
        } else {
            tokens.push(t);
        }
    }
    // The `:` of each `c ? a : b` (not a map key's).
    let cond_seps = potion_fmt::conditionals(&tokens).1;
    // `partial struct User`: one declaration over several files; read here
    // like the others (the other parts come from `main.rs`).
    let partial_at: Vec<usize> = (0..tokens.len())
        .filter(|&i| tokens[i].text == "partial" && tokens.get(i + 1).is_some_and(|n| matches!(n.text.as_str(), "module" | "pure" | "struct" | "server")))
        .collect();
    for i in partial_at.into_iter().rev() {
        tokens.remove(i);
    }
    // `provide struct DiskCheck(): Check`, `provide Users();` in a
    // supervisor: read without the mark.
    let marks: Vec<usize> = (0..tokens.len())
        .filter(|&i| {
            tokens[i].text == "provide"
                && tokens[i].kind == Kind::Word
                && tokens.get(i + 1).is_some_and(|n| {
                    matches!(n.text.as_str(), "struct" | "partial")
                        || (n.kind == Kind::Word
                            && i > 0
                            && matches!(tokens[i - 1].text.as_str(), "{" | ";")
                            && tokens.get(i + 2).is_some_and(|m| matches!(m.text.as_str(), "(" | "<" | ".")))
                })
        })
        .collect();
    for i in marks.into_iter().rev() {
        tokens.remove(i);
    }
    // `provide { Store: App.Memory, Log as Audit: Console("a") }`: the
    // entries; the names after `as` are symbols, the types are linked as
    // types.
    let mut provides: Vec<ProvideEntry> = Vec::new();
    let mut provide_keys: std::collections::HashSet<usize> = std::collections::HashSet::new();
    let mut provide_top: Vec<usize> = Vec::new();
    for (k, close, top) in provide_blocks(&tokens) {
        if top {
            provide_top.push(k);
        }
        for e in provide_entries(&tokens, k + 1, close, top) {
            let mut q = e.first;
            while q <= e.last && !matches!(tokens[q].text.as_str(), "as" | ":") {
                provide_keys.insert(q);
                q += 1;
            }
            provides.push(e);
        }
    }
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
    let mut use_fns: Vec<(String, String, String)> = Vec::new();
    let mut use_as: Vec<(String, String)> = Vec::new();
    let mut aliased: std::collections::HashSet<usize> = std::collections::HashSet::new();
    while txt(k) == "use" {
        let Some((p, last, mut next)) = path_at(k + 1) else { break };
        // `as Name`
        let alias = (txt(next) == "as" && tokens.get(next + 1).is_some_and(is_ident)).then(|| next + 1);
        if let Some(a) = alias {
            next = a + 1;
            aliased.insert(a);
        }
        let lower = txt(last).starts_with(|c: char| c.is_lowercase() || c == '_');
        if lower && last > k + 1 {
            // `use Shop.Web.Http.text;`: a function of module `Shop.Web.Http`.
            let module = p[..p.len() - txt(last).len() - 1].to_string();
            let function = txt(last).to_string();
            remote.insert(last - 2, (module.clone(), None));
            remote.insert(last, (module.clone(), Some(function.clone())));
            if let Some(a) = alias {
                remote.insert(a, (module.clone(), Some(function.clone())));
            }
            use_fns.push((alias.map_or(function.clone(), |a| txt(a).to_string()), module, function));
        } else if let Some(a) = alias {
            remote.insert(a, (p.clone(), None));
            use_as.push((txt(a).to_string(), p));
        } else {
            uses.push((p, last));
        }
        k = next + (txt(next) == ";") as usize;
    }

    // Structs: `struct User<T>?(field: type = default, ...) { ... }` or `;`.
    let mut structs: HashMap<String, StructDecl> = HashMap::new();
    let mut type_params: Vec<(usize, usize, Vec<(String, usize)>)> = Vec::new();
    let mut brace_depth = 0usize;
    for i in 0..tokens.len() {
        match txt(i) {
            "{" => brace_depth += 1,
            "}" => brace_depth = brace_depth.saturating_sub(1),
            _ => {}
        }
        let kind = match txt(i) {
            "struct" => DeclKind::Struct,
            "server" => DeclKind::Server,
            "supervisor" => DeclKind::Supervisor,
            "interface" => DeclKind::Interface,
            _ => continue,
        };
        let opens = match kind {
            // `partial struct User { ... }`: another part, no fields
            DeclKind::Struct => matches!(txt(i + 2), "(" | "<" | "{"),
            DeclKind::Server => matches!(txt(i + 2), "(" | "<" | "{"),
            DeclKind::Supervisor => matches!(txt(i + 2), "(" | "{"),
            DeclKind::Interface => matches!(txt(i + 2), "<" | "for"),
        };
        // (`extern server Rooms(...)`: a server whose process a library starts)
        // (`export struct Day(...);` in an `extern elixir module` block,
        // `native struct Field(...)` in the lib)
        let starts = |k: usize| k == 0 || matches!(txt(k - 1), "{" | "}" | ";");
        let head = starts(i)
            || (kind == DeclKind::Server && txt(i - 1) == "extern")
            || (kind == DeclKind::Struct && i > 0 && matches!(txt(i - 1), "export" | "native") && starts(i - 1));
        if !(opens && tokens.get(i + 1).is_some_and(is_ident) && head) {
            continue;
        }
        let paren = if txt(i + 2) == "<" { scan_to(&tokens, i + 3, &[">"]) + 1 } else { i + 2 };
        if kind == DeclKind::Interface {
            // `interface Bag<Item> for T {`: `T` stands for the struct, in
            // scope in the body like a type parameter.
            // `interface Live for T: Html.Renderable {`: made from others.
            let body = if txt(paren + 2) == ":" { scan_to(&tokens, paren + 3, &["{", ";"]) } else { paren + 2 };
            if txt(paren) != "for" || txt(body) != "{" {
                continue;
            }
            let implements = listed_interfaces(&tokens, paren + 2, body);
            let end = matching_close(&tokens, body);
            let sym = symbols.len();
            symbols.push(Symbol { name: tokens[i + 1].text.clone(), kind: SymKind::Type, def: i + 1 });
            refs.insert(i + 1, sym);
            define_type_params(&tokens, i + 2, end, &mut symbols, &mut refs, &mut type_params);
            if tokens.get(paren + 1).is_some_and(is_ident) && txt(paren + 1) != "server" {
                let id = symbols.len();
                symbols.push(Symbol { name: tokens[paren + 1].text.clone(), kind: SymKind::Type, def: paren + 1 });
                refs.insert(paren + 1, id);
                type_params.push((paren, end, vec![(tokens[paren + 1].text.clone(), id)]));
            }
            structs.insert(
                tokens[i + 1].text.clone(),
                StructDecl { kind, sym, fields: Vec::new(), functions: Vec::new(), span: (i, end), more: Vec::new(), top: brace_depth == 0, children: Vec::new(), implements, external: false },
            );
            continue;
        }
        if kind == DeclKind::Supervisor {
            // `supervisor App(strategy: :one_for_one) { child clicks = Counter(); }`
            let open = if txt(paren) == "(" { scan_to(&tokens, paren + 1, &[]) + 1 } else { paren };
            if txt(open) != "{" {
                continue;
            }
            // The matching `}` (`scan_to` stops at the children's `;`).
            let mut end = open + 1;
            let mut d = 0usize;
            while end < tokens.len() {
                match txt(end) {
                    "(" | "[" | "{" => d += 1,
                    ")" | "]" | "}" if d == 0 => break,
                    ")" | "]" | "}" => d -= 1,
                    _ => {}
                }
                end += 1;
            }
            let sym = symbols.len();
            symbols.push(Symbol { name: tokens[i + 1].text.clone(), kind: SymKind::Type, def: i + 1 });
            refs.insert(i + 1, sym);
            // `Counter(count: 100) as Clicks;`, `Shop.Payments();`
            let mut fields = Vec::new();
            let mut children = Vec::new();
            let mut k = open + 1;
            while k < end {
                let stop = scan_to(&tokens, k, &[";"]).min(end);
                let manual = txt(k) == "manual" && tokens.get(k + 1).is_some_and(is_ident);
                let mut p = k + manual as usize;
                let mut ty = String::new();
                while tokens.get(p).is_some_and(is_ident) {
                    ty.push_str(txt(p));
                    if txt(p + 1) != "." {
                        break;
                    }
                    ty.push('.');
                    p += 2;
                }
                // `Topic<string, Rooms.ChatMsg>()`, `Cache<int, User>()`: the
                // type arguments up to `(`.
                let args = if !ty.is_empty() && txt(p + 1) == "<" {
                    let mut d = 0usize;
                    let mut q = p + 1;
                    while q < stop {
                        match txt(q) {
                            "<" => d += 1,
                            ">" => {
                                d -= 1;
                                if d == 0 {
                                    break;
                                }
                            }
                            _ => {}
                        }
                        q += 1;
                    }
                    q
                } else {
                    p
                };
                if ty == "Topic" && args != p && txt(args + 1) == "(" {
                    let close = scan_to(&tokens, args + 2, &[]);
                    let named = txt(close + 1) == "as" && tokens.get(close + 2).is_some_and(is_ident);
                    let def = if named { close + 2 } else { p };
                    let id = symbols.len();
                    symbols.push(Symbol { name: tokens[def].text.clone(), kind: SymKind::Field, def });
                    if named {
                        refs.insert(def, id);
                    }
                    fields.push((tokens[def].text.clone(), id));
                    children.push(Child { name: tokens[def].text.clone(), field: id, ty, named, keys: Vec::new() });
                } else if !ty.is_empty() && txt(args + 1) == "(" {
                    let close = scan_to(&tokens, args + 2, &[]);
                    let named = txt(close + 1) == "as" && tokens.get(close + 2).is_some_and(is_ident);
                    // `user_id: _`
                    let keys: Vec<String> = (args + 2..close)
                        .filter(|&a| txt(a) == "_" && txt(a - 1) == ":" && matches!(txt(a + 1), "," | ")"))
                        .map(|a| txt(a - 2).to_string())
                        .collect();
                    let def = if named { close + 2 } else { p };
                    let id = symbols.len();
                    symbols.push(Symbol { name: tokens[def].text.clone(), kind: SymKind::Field, def });
                    if named {
                        refs.insert(def, id);
                    }
                    fields.push((tokens[def].text.clone(), id));
                    children.push(Child { name: tokens[def].text.clone(), field: id, ty, named, keys });
                    // `Database(password: Env.require("DB_PASSWORD"))`: calls
                    // of other modules in the arguments.
                    let mut a = args + 2;
                    while a < close {
                        if tokens.get(a).is_some_and(is_ident) && txt(a).starts_with(|c: char| c.is_ascii_uppercase()) && txt(a + 1) == "." && (a == 0 || txt(a - 1) != ".") {
                            let mut segs = vec![a];
                            while txt(segs[segs.len() - 1] + 1) == "." && tokens.get(segs[segs.len() - 1] + 2).is_some_and(is_ident) {
                                segs.push(segs[segs.len() - 1] + 2);
                            }
                            if segs.len() > 1 {
                                let f = segs.pop().unwrap();
                                let module = segs.iter().map(|&s| txt(s)).collect::<Vec<_>>().join(".");
                                remote.insert(segs[segs.len() - 1], (module.clone(), None));
                                remote.insert(f, (module, Some(txt(f).to_string())));
                                a = f;
                            }
                        }
                        a += 1;
                    }
                }
                k = stop + 1;
            }
            structs.insert(
                tokens[i + 1].text.clone(),
                StructDecl { kind, sym, fields, functions: Vec::new(), span: (i, end), more: Vec::new(), top: brace_depth == 0, children, implements: Vec::new(), external: false },
            );
            continue;
        }
        // `struct Euro(cents: int): Money, Bag<int> {`: the interfaces.
        let mut implements = Vec::new();
        let (close, end) = match txt(paren) {
            "(" => {
                let close = scan_to(&tokens, paren + 1, &[]);
                let mut body = close + 1;
                if txt(body) == ":" {
                    body = scan_to(&tokens, close + 2, &["{", ";"]);
                    implements = listed_interfaces(&tokens, close + 1, body);
                }
                // (a body may hold signatures ending in `;`)
                (close, if txt(body) == "{" { matching_close(&tokens, body) } else { body })
            }
            // another part: no fields
            "{" => (paren, matching_close(&tokens, paren)),
            _ => continue,
        };
        let sym = symbols.len();
        symbols.push(Symbol { name: tokens[i + 1].text.clone(), kind: SymKind::Type, def: i + 1 });
        refs.insert(i + 1, sym);
        define_type_params(&tokens, i + 2, end, &mut symbols, &mut refs, &mut type_params);
        let mut fields = Vec::new();
        let mut k = paren + 1;
        while k < close {
            if tokens.get(k).is_some_and(is_ident) && txt(k + 1) == ":" && matches!(txt(k - 1), "(" | ",") {
                let id = symbols.len();
                symbols.push(Symbol { name: tokens[k].text.clone(), kind: SymKind::Field, def: k });
                refs.insert(k, id);
                fields.push((tokens[k].text.clone(), id));
            }
            k = scan_to(&tokens, k + 1, &[","]) + 1;
        }
        match structs.get_mut(&tokens[i + 1].text) {
            // Another part of a `partial` declaration.
            Some(sd) if sd.kind == kind => {
                sd.more.push((i, end));
                sd.fields.extend(fields);
            }
            _ => {
                structs.insert(tokens[i + 1].text.clone(), StructDecl { kind, sym, fields, functions: Vec::new(), span: (i, end), more: Vec::new(), top: brace_depth == 0, children: Vec::new(), implements, external: i > 0 && txt(i - 1) == "extern" });
            }
        }
    }
    // The innermost struct whose declaration holds token `k`.
    let struct_at = |structs: &HashMap<String, StructDecl>, k: usize| -> Option<String> {
        structs
            .iter()
            .filter_map(|(n, sd)| {
                let span = std::iter::once(sd.span).chain(sd.more.iter().copied()).find(|s| s.0 <= k && k <= s.1)?;
                Some((n, span))
            })
            .min_by_key(|(_, s)| s.1 - s.0)
            .map(|(n, _)| n.clone())
    };

    // `call get(`, `cast put(` and `receive(` in a server's body: handlers,
    // walked like functions. Gives the token of the handler's name (or of
    // `receive`).
    let handler_at = |structs: &HashMap<String, StructDecl>, i: usize| -> Option<usize> {
        // (also `call get(key: string): T;` in `interface Store for server`)
        let in_server = struct_at(structs, i).is_some_and(|s| matches!(structs[&s].kind, DeclKind::Server | DeclKind::Interface));
        let head = i > 0 && matches!(txt(i - 1), "{" | "}" | ";" | "export");
        if !(in_server && head) {
            return None;
        }
        match txt(i) {
            "call" | "cast" if tokens.get(i + 1).is_some_and(is_ident) && txt(i + 2) == "(" => Some(i + 1),
            "receive" if txt(i + 1) == "(" => Some(i),
            _ => None,
        }
    };
    // Entries: the type (`Counter`, a struct or supervisor of this file or
    // another's), its named arguments, and earlier siblings used as values
    // (`Gateway(ledger: Ledger)`).
    for sd in structs.values().filter(|sd| sd.kind == DeclKind::Supervisor) {
        for (ci, c) in sd.children.iter().enumerate() {
            // `Topic<K, M>()`: a built-in, its arguments are types.
            if c.ty == "Topic" {
                continue;
            }
            let def = symbols[c.field].def;
            // The type's last token, then its `(`.
            let tt = if c.named {
                // back from `) as Name` to the type before its `(`
                let mut d = 0i32;
                let mut o = def - 2;
                loop {
                    match txt(o) {
                        ")" => d += 1,
                        "(" => d -= 1,
                        _ => {}
                    }
                    if d == 0 || o == 0 {
                        break;
                    }
                    o -= 1;
                }
                // (`Cache<int, User>() as Users`: before the `<`)
                if txt(o - 1) == ">" {
                    let mut d = 0i32;
                    o -= 1;
                    loop {
                        match txt(o) {
                            ">" => d += 1,
                            "<" => d -= 1,
                            _ => {}
                        }
                        if d == 0 || o == 0 {
                            break;
                        }
                        o -= 1;
                    }
                }
                o.saturating_sub(1)
            } else {
                def
            };
            let short = c.ty.rsplit('.').next().unwrap_or(&c.ty).to_string();
            let local = (!c.ty.contains('.')).then(|| structs.get(&short)).flatten();
            match local {
                Some(t) => {
                    refs.insert(tt, t.sym);
                }
                None => {
                    remote.insert(tt, (c.ty.clone(), None));
                }
            }
            let close = scan_to(&tokens, tt + 2, &[]);
            let mut k = tt + 2;
            while k < close {
                if tokens.get(k).is_some_and(is_ident) && txt(k + 1) == ":" && matches!(txt(k - 1), "(" | ",") {
                    match local.and_then(|t| t.fields.iter().find(|(n, _)| n == txt(k))) {
                        Some(&(_, id)) => {
                            refs.insert(k, id);
                        }
                        None if local.is_none() => {
                            remote.insert(k, (c.ty.clone(), Some(txt(k).to_string())));
                        }
                        None => {}
                    }
                }
                // `ledger: Ledger`: an earlier sibling.
                if tokens.get(k).is_some_and(is_ident) && matches!(txt(k - 1), ":" | "(" | ",") && matches!(txt(k + 1), "," | ")") {
                    if let Some(sib) = sd.children[..ci].iter().find(|s| s.name == txt(k)) {
                        refs.insert(k, sib.field);
                    }
                }
                k += 1;
            }
        }
    }

    // Pass 1: modules and functions. Functions of the Potion module are
    // module-wide; functions of `extern module X` are reached as `X.f`.
    let mut functions: HashMap<String, usize> = HashMap::new();
    let mut extern_modules: HashMap<String, usize> = HashMap::new();
    let mut extern_fns: HashMap<(String, String), usize> = HashMap::new();
    let mut current_extern: Option<String> = None;
    // The last token of the current extern block's body.
    let mut extern_end = 0usize;
    // Every extern block: (its `module`, the last token, its name).
    let mut extern_blocks: Vec<(usize, usize, String)> = Vec::new();
    let mut shorthand = std::collections::HashSet::new();
    let mut module: Option<(String, usize)> = None;
    let mut lib_calls: HashMap<usize, (String, String)> = HashMap::new();
    // `type Name = ...;` at module level.
    let mut types: HashMap<String, usize> = HashMap::new();
    let mut type_arities: HashMap<String, Vec<(usize, usize, usize)>> = HashMap::new();
    // Type parameters: (first token, last token, names) of their function,
    // type or struct (`type_params`, above).
    for i in 0..tokens.len() {
        // Past an extern block: `server Counter { ... }` after one is not in it.
        if i > extern_end {
            current_extern = None;
        }
        // `export pattern Circle(r: float) -> (#circle, r);` (`pattern` is
        // a word only there).
        if pattern_head(&tokens, i) {
            // Patterns of one name (`Pair(a, b)` and `Pair(a)`) share a
            // symbol, which `split_arities` splits by their parameters.
            let id = match functions.get(&tokens[i + 1].text) {
                Some(&e) if symbols[e].kind == SymKind::Pattern => e,
                _ => {
                    symbols.push(Symbol { name: tokens[i + 1].text.clone(), kind: SymKind::Pattern, def: i + 1 });
                    symbols.len() - 1
                }
            };
            refs.insert(i + 1, id);
            functions.entry(tokens[i + 1].text.clone()).or_insert(id);
            continue;
        }
        if txt(i) == "type"
            && tokens.get(i + 1).is_some_and(is_ident)
            && matches!(txt(i + 2), "=" | "<" | ";")
            && i > 0
            && matches!(txt(i - 1), "{" | "}" | ";" | "export" | "native")
        {
            let id = symbols.len();
            symbols.push(Symbol { name: tokens[i + 1].text.clone(), kind: SymKind::Type, def: i + 1 });
            refs.insert(i + 1, id);
            types.entry(tokens[i + 1].text.clone()).or_insert(id);
            let (fewest, most) = declared_arity(&tokens, i + 2);
            type_arities.entry(tokens[i + 1].text.clone()).or_default().push((fewest, most, id));
            // `type Pair<T> = (T, T);`
            let end = scan_to(&tokens, i, &[";"]);
            define_type_params(&tokens, i + 2, end, &mut symbols, &mut refs, &mut type_params);
        }
        // `export const READ = 0b100;` in a module, struct or server.
        if txt(i) == "const" && tokens.get(i + 1).is_some_and(|t| is_ident(t) && is_const_name(&t.text)) && matches!(txt(i + 2), "=" | ":") {
            let name = tokens[i + 1].text.clone();
            let id = symbols.len();
            symbols.push(Symbol { name: name.clone(), kind: SymKind::Constant, def: i + 1 });
            refs.insert(i + 1, id);
            match struct_at(&structs, i) {
                Some(st) => structs.get_mut(&st).unwrap().functions.push((name, id)),
                None => {
                    functions.entry(name).or_insert(id);
                }
            }
            continue;
        }
        let handler = handler_at(&structs, i).filter(|&n| n != i);
        let kind = match txt(i) {
            "module" => SymKind::Module,
            "function" => SymKind::Function,
            _ if handler.is_some() => SymKind::Function,
            _ => continue,
        };
        let is_extern_header = kind == SymKind::Module
            && ((i >= 1 && txt(i - 1) == "extern")
                || (i >= 2 && txt(i - 2) == "extern" && matches!(txt(i - 1), "elixir" | "rust")));
        // `extern module "Potion.task@" as Run` (lib): named by a string, used by its alias.
        let string_named = is_extern_header && tokens.get(i + 1).is_some_and(|t| t.kind == Kind::Str) && txt(i + 2) == "as" && tokens.get(i + 3).is_some_and(is_ident);
        if tokens.get(i + 1).is_some_and(is_ident) || string_named {
            // `extern module math as Math`: code uses the alias, so that is
            // the definition; the target name is left alone (no rename).
            // `Date.Range`: without an alias the last segment is the name.
            let mut last = i + 1;
            // `std::cmp` (Rust) likewise.
            while is_extern_header && matches!(txt(last + 1), "." | "::") && tokens.get(last + 2).is_some_and(is_ident) {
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
            // A clause (`function nth([], _) -> :none;`) or a typed clause
            // after the first: the same function as the one before.
            // An extern function of the same name, with other arguments,
            // too (`integer_to_binary(n)` and `integer_to_binary(n, base)`):
            // `split_arities` tells them apart.
            if kind == SymKind::Function {
                let earlier = match (&current_extern, struct_at(&structs, i)) {
                    (Some(m), _) => extern_fns.get(&(m.clone(), name.clone())).copied(),
                    (None, Some(s)) => structs[&s].functions.iter().find(|(n, _)| *n == name).map(|&(_, id)| id),
                    (None, None) => functions.get(&name).copied(),
                };
                if let Some(id) = earlier {
                    refs.insert(def, id);
                    continue;
                }
            }
            let id = symbols.len();
            symbols.push(Symbol { name: name.clone(), kind, def });
            refs.insert(def, id);
            match kind {
                SymKind::Module => {
                    let is_extern = is_extern_header;
                    current_extern = is_extern.then(|| name.clone());
                    if is_extern {
                        let open = scan_to(&tokens, i, &["{", ";"]);
                        // (`scan_to` would stop at the first function's `;`)
                        extern_end = if txt(open) == "{" { matching_close(&tokens, open) } else { open };
                        extern_blocks.push((i, extern_end, name.clone()));
                    }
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
                _ => match (&current_extern, struct_at(&structs, i)) {
                    (Some(m), _) => {
                        extern_fns.entry((m.clone(), name)).or_insert(id);
                    }
                    (None, Some(s)) => {
                        structs.get_mut(&s).unwrap().functions.push((name, id));
                    }
                    (None, None) => {
                        functions.entry(name).or_insert(id);
                    }
                },
            }
        }
    }

    // Pass 2: walk each function with a scope stack.
    let mut i = 0;
    while i < tokens.len() {
        // `upgrade total(total_cents: int): float { ... }` in a `migrate`
        // block: walked like a function. An upgrade's name is a field of the
        // newer version (linked when the struct has it today); a downgrade's
        // is an older version's, not linked.
        let migration = matches!(txt(i), "upgrade" | "downgrade")
            && i > 0
            && matches!(txt(i - 1), "{" | "}")
            && tokens.get(i + 1).is_some_and(is_ident)
            && txt(i + 2) == "("
            && struct_at(&structs, i).is_some();
        if migration && txt(i) == "upgrade" {
            let st = struct_at(&structs, i).unwrap();
            if let Some(&(_, f)) = structs[&st].fields.iter().find(|(n, _)| n == txt(i + 1)) {
                refs.insert(i + 1, f);
            }
        }
        let handler = handler_at(&structs, i).or(migration.then_some(i + 1));
        // `test "adds" receives int { ... }`: walked like a function.
        let test_item = txt(i) == "test"
            && tokens.get(i + 1).is_some_and(|t| t.kind == Kind::Str)
            && i > 0
            && matches!(txt(i - 1), "{" | "}" | ";");
        // The program's `provide { ... }` block: its values are walked like
        // a body.
        let provide_item = provide_top.contains(&i);
        // A pattern declaration: its parameters, then its shape like a `-> value;` body.
        if txt(i) != "function" && handler.is_none() && !test_item && !provide_item && !pattern_head(&tokens, i) {
            i += 1;
            continue;
        }
        let mut scopes: Vec<HashMap<String, usize>> = vec![HashMap::new()];
        // A struct's own functions are visible by bare name inside it.
        // So are an extern block's in a Potion body (`extern rust`).
        let own_fns: Vec<(String, usize)> = match extern_blocks.iter().find(|(s, e, _)| *s < i && i < *e) {
            Some((_, _, m)) => extern_fns.iter().filter(|((em, _), _)| em == m).map(|((_, f), &id)| (f.clone(), id)).collect(),
            None => struct_at(&structs, i).map(|s| structs[&s].functions.clone()).unwrap_or_default(),
        };
        // Open `User(` constructions: (open.len() inside, struct).
        let mut ctor: Vec<(usize, String)> = Vec::new();
        let mut j = match handler {
            _ if provide_item => i + 1,
            _ if test_item => i + 2,
            // `receive(state: Cache, message: T)`
            Some(n) if n == i => i + 1,
            _ if txt(i + 2) == "as" => i + 4,
            _ => i + 2,
        };
        // `function first<T>(...)`: type parameters, in scope up to the end
        // of the function (its body, or the `;` of an extern).
        if txt(j) == "<" {
            let head = scan_to(&tokens, j, &["{", ";", "->"]);
            let end = match txt(head) {
                "{" => scan_to(&tokens, head + 1, &[]),
                "->" => scan_to(&tokens, head, &[";"]),
                _ => head,
            };
            j = define_type_params(&tokens, j, end, &mut symbols, &mut refs, &mut type_params);
        }
        if txt(j) == "(" {
            let close = scan_to(&tokens, j + 1, &[")"]);
            let mut k = j + 1;
            while k < close {
                let colon = scan_to(&tokens, k, &[":", ","]).min(close);
                let names = bind_pattern(&tokens, k, colon, SymKind::Parameter, &mut symbols, &mut refs, &mut shorthand, &scopes, &structs, &mut remote);
                scopes[0].extend(names);
                // The next `,` outside the type's `<...>` (`Result<int, E>`).
                let mut n = colon;
                let mut angle = 0usize;
                while n < close {
                    match txt(n) {
                        "<" => angle += 1,
                        ">" => angle = angle.saturating_sub(1),
                        "(" | "[" | "{" => n = scan_to(&tokens, n + 1, &[]),
                        "," if angle == 0 => break,
                        _ => {}
                    }
                    n += 1;
                }
                k = n.min(close) + 1;
            }
            j = close;
        }
        // Skip the return type up to the body; extern functions and
        // signatures end in `;`. A clause's guard `if (...)` and a `-> value;`
        // body are walked up to that `;`.
        while j < tokens.len() && !matches!(txt(j), "{" | ";" | "->" | "if") {
            // `: ((int) -> int) -> x -> x + n`: an arrow in parentheses is the type's
            if matches!(txt(j), "(" | "[") {
                j = scan_to(&tokens, j + 1, &[]);
            }
            j += 1;
        }
        if txt(j) == ";" {
            i = j + 1;
            continue;
        }
        // (after a guard: a block, or `->`)
        let after_guard = if txt(j) == "if" && txt(j + 1) == "(" { scan_to(&tokens, j + 2, &[")"]) + 1 } else { j };
        let arrow_end = (txt(after_guard) == "->").then(|| scan_to(&tokens, after_guard, &[";"]));
        if txt(j) == "->" {
            j += 1;
        }
        let mut depth = 0usize;
        // Open braces of the body: true for a map literal.
        let mut braces: Vec<bool> = Vec::new();
        // Open brackets of the body.
        let mut open: Vec<&str> = Vec::new();
        // `match` keywords waiting for their body's `{`: open.len() at the
        // keyword (the value may be `(x)` or a bare expression).
        let mut match_pending: Vec<usize> = Vec::new();
        // `...): atom match {`: the body is a match's arms.
        if j > 0 && txt(j - 1) == "match" {
            match_pending.push(0);
        }
        // `if let pattern = value {`: the names, visible in the block at
        // this `{`.
        let mut if_let: Vec<(usize, Vec<(String, usize)>)> = Vec::new();
        // Enclosing match bodies: (open.len() inside the body, its scope).
        let mut matches_: Vec<(usize, usize)> = Vec::new();
        // Starts an arm at `k`: binds its pattern in the match body's scope
        // (cleared per arm) and returns where the guard or `->` starts.
        macro_rules! start_arm {
            ($k:expr) => {{
                let k = $k;
                let &(_, si) = matches_.last().unwrap();
                if txt(k) == "after" && !matches!(txt(k + 1), "->" | "if" | "," | "as") {
                    // `after timeout -> ...`: the time is an expression.
                    scopes[si] = HashMap::new();
                    k + 1
                } else {
                let end = scan_to(&tokens, k, &["if", "->"]);
                let names = bind_pattern(&tokens, k, end, SymKind::Variable, &mut symbols, &mut refs, &mut shorthand, &scopes, &structs, &mut remote);
                scopes[si] = names.into_iter().collect();
                end
                }
            }};
        }
        // `let` bindings wait for their `;` before they become visible.
        let mut pending: Vec<(usize, Vec<(String, usize)>)> = Vec::new(); // (scope depth, names)
        // Lambdas whose body we are in: (first token after the body, scopes
        // to keep when it ends).
        let mut lambdas: Vec<(usize, usize)> = Vec::new();
        // `for` sources: a pattern's tokens are skipped (bound up front),
        // and its names become visible after its source, in the `for`'s
        // scope: (token, scope, names).
        let mut for_skips: HashMap<usize, usize> = HashMap::new();
        let mut for_names: Vec<(usize, usize, Vec<(String, usize)>)> = Vec::new();
        // `outer: for ...`: (name, symbol, end of the loop).
        let mut labels: Vec<(String, usize, usize)> = Vec::new();
        while j < tokens.len() {
            if arrow_end.is_some_and(|e| j >= e) {
                break;
            }
            while let Some(&(end, keep)) = lambdas.last() {
                if j < end {
                    break;
                }
                scopes.truncate(keep);
                lambdas.pop();
            }
            for (_, si, names) in for_names.iter_mut().filter(|(at, _, _)| *at == j) {
                if let Some(scope) = scopes.get_mut(*si) {
                    scope.extend(names.drain(..));
                }
            }
            if let Some(&to) = for_skips.get(&j) {
                j = to;
                continue;
            }
            let t = &tokens[j];
            // `for p in xs, q in 1..3 if c { ... }`, `[for ... => e]`,
            // `{for ... => [k]: v}`: the patterns' names last until the end
            // of the body, or of the brackets.
            let is_for = t.text == "for" && t.kind == Kind::Word && !(j > 0 && matches!(txt(j - 1), "." | "function"));
            // `for (let i = 0; i < n; i++) { ... }`: the counter lasts
            // until the end of the body.
            if is_for && txt(j + 1) == "(" && txt(j + 2) == "let" && tokens.get(j + 3).is_some_and(is_ident) && matches!(txt(j + 4), "=" | ":") {
                let keep = scopes.len();
                let id = symbols.len();
                symbols.push(Symbol { name: tokens[j + 3].text.clone(), kind: SymKind::Variable, def: j + 3 });
                refs.insert(j + 3, id);
                scopes.push(HashMap::from([(tokens[j + 3].text.clone(), id)]));
                let close = matching_close(&tokens, j + 1);
                let end = if txt(close + 1) == "{" { matching_close(&tokens, close + 1) + 1 } else { close };
                lambdas.push((end, keep));
                if j >= 2 && txt(j - 1) == ":" && tokens.get(j - 2).is_some_and(is_ident) {
                    let id = symbols.len();
                    symbols.push(Symbol { name: tokens[j - 2].text.clone(), kind: SymKind::Label, def: j - 2 });
                    refs.insert(j - 2, id);
                    labels.push((tokens[j - 2].text.clone(), id, end));
                }
                j += 4;
                continue;
            }
            // `[x in xs -> v]`, `{(k, v) in m -> [k]: v}`
            let comprehension = matches!(t.text.as_str(), "[" | "{") && t.kind == Kind::Punct && {
                let close = matching_close(&tokens, j);
                let mut k = j + 1;
                let mut seen_in = false;
                let mut found = false;
                while k < close {
                    match txt(k) {
                        "(" | "[" | "{" => k = matching_close(&tokens, k),
                        "in" if tokens[k].kind == Kind::Word => seen_in = true,
                        "->" if seen_in => {
                            found = true;
                            break;
                        }
                        "," | ";" | "->" if !seen_in => break,
                        _ => {}
                    }
                    k += 1;
                }
                found
            };
            if is_for || comprehension {
                // (old spelling: `[for ...]`)
                let bracketed = comprehension || (j > 0 && matches!(txt(j - 1), "[" | "{"));
                let open_at = if comprehension { j } else { j.saturating_sub(1) };
                // `{x in xs -> k: v}`: its `}` closes a brace like any other
                if comprehension && t.text == "{" {
                    braces.push(false);
                    depth += 1;
                    scopes.push(HashMap::new());
                    open.push("{");
                }
                let keep = scopes.len();
                scopes.push(HashMap::new());
                // `for (const x in xs)`: past the binding.
                let mut p = if !comprehension && txt(j + 1) == "(" && matches!(txt(j + 2), "let" | "const") {
                    // (the binding word is not a `let` statement)
                    for_skips.insert(j + 2, j + 3);
                    j + 3
                } else {
                    j + 1
                };
                let mut end = None;
                loop {
                    let inn = scan_to(&tokens, p, &["in"]);
                    if txt(inn) != "in" {
                        break;
                    }
                    let names = bind_pattern(&tokens, p, inn, SymKind::Variable, &mut symbols, &mut refs, &mut shorthand, &scopes, &structs, &mut remote);
                    for_skips.insert(p, inn + 1);
                    // The source ends at `,`, `if`, `->` or the body's `{`.
                    let mut k = inn + 1;
                    let mut d = 0usize;
                    while k < tokens.len() {
                        let s = txt(k);
                        if d == 0 && (matches!(s, "," | "if" | "->" | ";") || (s == "{" && !opens_map(txt(k - 1)))) {
                            break;
                        }
                        match s {
                            "(" | "[" | "{" => d += 1,
                            ")" | "]" | "}" => {
                                if d == 0 {
                                    break;
                                }
                                d -= 1;
                            }
                            _ => {}
                        }
                        k += 1;
                    }
                    for_names.push((k, keep, names));
                    if txt(k) == "," {
                        p = k + 1;
                        continue;
                    }
                    if !bracketed {
                        // The body: after `if filter`, the block.
                        let mut body = if txt(k) == "{" { k } else { scan_to(&tokens, k, &["{"]) };
                        // `for (const x in xs if c) {`: past the `)`
                        if txt(body) == ")" {
                            body += 1;
                        }
                        if txt(body) == "{" {
                            end = Some(matching_close(&tokens, body) + 1);
                        }
                    }
                    break;
                }
                let end = if bracketed { matching_close(&tokens, open_at) } else { end.unwrap_or(tokens.len()) };
                lambdas.push((end, keep));
                if !bracketed && j >= 2 && txt(j - 1) == ":" && tokens.get(j - 2).is_some_and(is_ident) {
                    let id = symbols.len();
                    symbols.push(Symbol { name: tokens[j - 2].text.clone(), kind: SymKind::Label, def: j - 2 });
                    refs.insert(j - 2, id);
                    labels.push((tokens[j - 2].text.clone(), id, end));
                }
                j += 1;
                continue;
            }
            if t.text == "match" && !(j > 0 && matches!(txt(j - 1), "." | "function")) {
                match_pending.push(open.len());
            }
            // `(x: int, y) -> body`, `(t): Result<int, string> -> body`, and
            // `x -> body` (one parameter without a type). Not after `if`,
            // `after` or `in`: there the first `->` ends a guard, a time or a
            // comprehension's source or filter.
            let starts_lambda = j == 0 || lambda_may_follow(txt(j - 1));
            if t.text == "(" && starts_lambda {
                let close = scan_to(&tokens, j + 1, &[]);
                let arrow = match txt(close + 1) {
                    "->" => Some(close + 1),
                    ":" => lambda_return_type_end(&tokens, close + 2).filter(|&a| txt(a) == "->"),
                    _ => None,
                };
                if let Some(arrow) = arrow {
                    let keep = scopes.len();
                    let names = bind_pattern(&tokens, j + 1, close, SymKind::Parameter, &mut symbols, &mut refs, &mut shorthand, &scopes, &structs, &mut remote);
                    scopes.push(names.into_iter().collect());
                    let body = arrow + 1;
                    let end = if txt(body) == "{" { matching_close(&tokens, body) + 1 } else { scan_to(&tokens, body, &[","]) };
                    lambdas.push((end, keep));
                    j = body;
                    continue;
                }
            }
            if is_ident(t) && starts_lambda && txt(j + 1) == "->" && t.kind == Kind::Word {
                let keep = scopes.len();
                let names = bind_pattern(&tokens, j, j + 1, SymKind::Parameter, &mut symbols, &mut refs, &mut shorthand, &scopes, &structs, &mut remote);
                scopes.push(names.into_iter().collect());
                let body = j + 2;
                let end = if txt(body) == "{" { matching_close(&tokens, body) + 1 } else { scan_to(&tokens, body, &[","]) };
                lambdas.push((end, keep));
                j = body;
                continue;
            }
            // `outer: while cond { ... }`: a label for the loop's body.
            if t.text == "while" && t.kind == Kind::Word && j >= 2 && txt(j - 1) == ":" && tokens.get(j - 2).is_some_and(is_ident) {
                let mut k = j + 1;
                let mut d = 0usize;
                while k < tokens.len() {
                    let s = txt(k);
                    if d == 0 && s == "{" && !opens_map(txt(k - 1)) {
                        break;
                    }
                    match s {
                        "(" | "[" | "{" => d += 1,
                        ")" | "]" | "}" => d = d.saturating_sub(1),
                        _ => {}
                    }
                    k += 1;
                }
                let end = matching_close(&tokens, k) + 1;
                let id = symbols.len();
                symbols.push(Symbol { name: tokens[j - 2].text.clone(), kind: SymKind::Label, def: j - 2 });
                refs.insert(j - 2, id);
                labels.push((tokens[j - 2].text.clone(), id, end));
            }
            // `break outer;`, `continue outer;`
            if matches!(t.text.as_str(), "break" | "continue") && tokens.get(j + 1).is_some_and(is_ident) && txt(j + 2) == ";" {
                let name = &tokens[j + 1].text;
                if let Some(&(_, id, _)) = labels.iter().rev().find(|(n, _, end)| n == name && *end > j) {
                    refs.insert(j + 1, id);
                }
                j += 2;
                continue;
            }
            match t.text.as_str() {
                "(" | "[" => {
                    open.push("(");
                    // `User(`: a construction of a struct of this file, or
                    // (capitalized, not a function) of another file's.
                    let callee = if j > 0 { txt(j - 1) } else { "" };
                    let is_ctor = t.text == "("
                        && !(j > 1 && txt(j - 2) == ".")
                        && (structs.contains_key(callee)
                            || (callee.starts_with(|c: char| c.is_ascii_uppercase())
                                && !functions.contains_key(callee)
                                && !own_fns.iter().any(|(n, _)| n == callee)));
                    // `Cache.start(items: ...)`: the server's fields.
                    let start = t.text == "("
                        && matches!(callee, "start" | "start_detached")
                        && j > 2
                        && txt(j - 2) == "."
                        && txt(j - 3).starts_with(|c: char| c.is_ascii_uppercase())
                        && !(j > 3 && txt(j - 4) == ".");
                    if is_ctor {
                        ctor.push((open.len(), callee.to_string()));
                    } else if start {
                        ctor.push((open.len(), txt(j - 3).to_string()));
                    }
                }
                ")" | "]" => {
                    if ctor.last().is_some_and(|c| c.0 == open.len()) {
                        ctor.pop();
                    }
                    open.pop();
                }
                // `age: 36` in `User("Ada", age: 36)`: a field.
                _ if is_ident(t)
                    && txt(j + 1) == ":"
                    && matches!(txt(j - 1), "(" | ",")
                    && ctor.last().is_some_and(|c| c.0 == open.len()) =>
                {
                    let st = &ctor.last().unwrap().1;
                    match structs.get(st) {
                        Some(sd) => {
                            if let Some(&(_, id)) = sd.fields.iter().find(|(f, _)| *f == t.text) {
                                refs.insert(j, id);
                            }
                        }
                        None => {
                            remote.insert(j, (st.clone(), Some(t.text.clone())));
                        }
                    }
                }
                "," if matches_.last().is_some_and(|m| m.0 == open.len()) && txt(j + 1) != "}" => {
                    j = start_arm!(j + 1);
                    continue;
                }
                "{" => {
                    // `match (x) {` or `receive {`
                    let receive_body = j > 0 && txt(j - 1) == "receive" && !(j > 1 && matches!(txt(j - 2), "." | "function"));
                    let after_match = match_pending.last() == Some(&open.len());
                    if after_match {
                        match_pending.pop();
                    }
                    let match_body = after_match || receive_body;
                    braces.push(!match_body && j > 0 && opens_map(txt(j - 1)));
                    depth += 1;
                    scopes.push(HashMap::new());
                    if if_let.last().is_some_and(|(b, _)| *b == j) {
                        let (_, names) = if_let.pop().unwrap();
                        scopes.last_mut().unwrap().extend(names);
                    }
                    open.push("{");
                    if match_body {
                        matches_.push((open.len(), scopes.len() - 1));
                        if txt(j + 1) != "}" {
                            j = start_arm!(j + 1);
                            continue;
                        }
                    }
                }
                "}" => {
                    if matches_.last().is_some_and(|m| m.0 == open.len()) {
                        matches_.pop();
                    }
                    open.pop();
                    braces.pop();
                    scopes.pop();
                    depth -= 1;
                    if depth == 0 && arrow_end.is_none() {
                        break;
                    }
                    // A block arm without a comma after it: the next arm.
                    if matches_.last().is_some_and(|m| m.0 == open.len()) && !matches!(txt(j + 1), "," | "}") {
                        j = start_arm!(j + 1);
                        continue;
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
                // `if let pattern = value { ... }`: the names are visible in
                // the first block only.
                // `while let pattern = value { ... }` likewise.
                // `if (const p = v) {`, `while (let p = v) {` likewise.
                "let" | "const"
                    if j > 0
                        && (matches!(txt(j - 1), "if" | "while")
                            || (j > 1 && txt(j - 1) == "(" && matches!(txt(j - 2), "if" | "while"))) =>
                {
                    let eq = scan_to(&tokens, j + 1, &["="]);
                    let names = bind_pattern(&tokens, j + 1, eq, SymKind::Variable, &mut symbols, &mut refs, &mut shorthand, &scopes, &structs, &mut remote);
                    let mut block = scan_to(&tokens, eq + 1, &["{"]);
                    // `if (const p = v) {`: past the `)`
                    if txt(block) == ")" {
                        block += 1;
                    }
                    if_let.push((block, names));
                    j = eq;
                    continue;
                }
                // `let (a, _, b) = ...;`, `let {tea, coffee: c} = m;`,
                // `let [first, ...rest] = xs;`, `let :ok = x else { ... };`
                "let" | "const" if txt(j.wrapping_sub(1)) != "as" && !(tokens.get(j + 1).is_some_and(is_ident) && matches!(txt(j + 2), "=" | ":")) => {
                    let end = scan_to(&tokens, j + 1, &["="]);
                    let names = bind_pattern(&tokens, j + 1, end, SymKind::Variable, &mut symbols, &mut refs, &mut shorthand, &scopes, &structs, &mut remote);
                    pending.push((scopes.len() - 1, names));
                    j = end;
                    continue;
                }
                "let" | "const" if txt(j.wrapping_sub(1)) != "as" && tokens.get(j + 1).is_some_and(is_ident) => {
                    let id = symbols.len();
                    let name = tokens[j + 1].text.clone();
                    symbols.push(Symbol { name: name.clone(), kind: SymKind::Variable, def: j + 1 });
                    refs.insert(j + 1, id);
                    pending.push((scopes.len() - 1, vec![(name, id)]));
                    j += 2;
                    // Skip the optional `: type`.
                    if txt(j) == ":" {
                        j = scan_to(&tokens, j, &["="]);
                    }
                    continue;
                }
                // A map key (`{tea: 1}`) or a field read (`m.tea`, `f().tea`).
                _ if is_ident(t) && ((txt(j + 1) == ":" && !cond_seps.contains(&(j + 1))) || (j > 0 && txt(j - 1) == ".")) => {}
                _ if is_ident(t)
                    && txt(j + 1) == "."
                    && !is_call_path(&tokens, j)
                    && scopes.iter().any(|s| s.contains_key(&t.text)) =>
                {
                    // `m.tea.x`: the variable `m`, then field reads.
                    if let Some(id) = scopes.iter().rev().find_map(|s| s.get(&t.text).copied()) {
                        refs.insert(j, id);
                    }
                }
                // `ada.birthday()`: a dot call on a variable; the function is
                // linked by its type (`link_members`).
                _ if is_ident(t) && txt(j + 1) == "." && scopes.iter().any(|s| s.contains_key(&t.text)) => {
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
                    // `App.PaymentsEu.Ledger.add(1)`: a path from a supervisor of
                    // this file to a server; what follows is linked by the
                    // server's type (`link_members`).
                    if let Some(sd) = structs.get(txt(segs[0])).filter(|sd| sd.kind == DeclKind::Supervisor) {
                        refs.insert(segs[0], sd.sym);
                        // `App.on(node).Orders`: the path goes on after the
                        // call; the node's tokens resolve as usual.
                        if let Some(after) = on_node_path(&tokens, segs[0]) {
                            let names: Vec<&str> = after.iter().map(|&s| txt(s)).collect();
                            for (n, f) in supervisor_path(&structs, txt(segs[0]), &names).iter().enumerate() {
                                refs.insert(after[n], *f);
                            }
                            j += 1;
                            continue;
                        }
                        let names: Vec<&str> = segs[1..].iter().map(|&s| txt(s)).collect();
                        let path = supervisor_path(&structs, txt(segs[0]), &names);
                        for (n, f) in path.iter().enumerate() {
                            refs.insert(segs[1 + n], *f);
                        }
                        j = segs[path.len()] + 1;
                        continue;
                    }
                    // `Point.ORIGIN.text()`: a struct's constant, then its members.
                    if segs.len() > 2 && !extern_modules.contains_key(txt(segs[0])) {
                        if let Some(sd) = structs.get(txt(segs[0])) {
                            if let Some(&(_, c)) = sd.functions.iter().find(|(n, id)| n == txt(segs[1]) && symbols[*id].kind == SymKind::Constant) {
                                refs.insert(segs[0], sd.sym);
                                refs.insert(segs[1], c);
                                j = segs[1] + 1;
                                continue;
                            }
                        }
                    }
                    // `add.with(15)`, `Counter.add.with(15)`: a function, then
                    // the lib's `with` on it.
                    let mut with = segs.len() > 1 && txt(segs[segs.len() - 1]) == "with" && txt(segs[segs.len() - 1] + 1) == "(";
                    if with && segs.len() == 2 {
                        let own = own_fns.iter().find(|(n, _)| *n == t.text).map(|&(_, id)| id).or_else(|| functions.get(&t.text).copied());
                        if let Some(id) = own.filter(|_| !extern_modules.contains_key(&t.text)) {
                            refs.insert(j, id);
                            remote.insert(segs[1], ("Fn".to_string(), Some("with".to_string())));
                            j = segs[1] + 1;
                            continue;
                        }
                    }
                    with = with && segs.len() > 2 && txt(segs[0]).starts_with(|c: char| c.is_ascii_uppercase()) && !txt(segs[segs.len() - 2]).starts_with(|c: char| c.is_ascii_uppercase());
                    if with {
                        remote.insert(segs[segs.len() - 1], ("Fn".to_string(), Some("with".to_string())));
                        segs.pop();
                    }
                    let end = segs[segs.len() - 1] + 1;
                    // `System.Math.` while typing: all segments are the module.
                    let func = if txt(end) == "." && !with { None } else { segs.pop() };
                    let module = segs.iter().map(|&s| txt(s)).collect::<Vec<_>>().join(".");
                    let mtok = segs[segs.len() - 1];
                    let function = func.map(|f| (f, tokens[f].text.clone()));
                    // (`URI.parse`: the extern module, not its struct `URI`,
                    // which has no functions)
                    if let Some(sd) = structs.get(&module).filter(|_| segs.len() == 1 && !extern_modules.contains_key(&module)) {
                        // `User.guest()`, `User.birthday` (a value).
                        refs.insert(mtok, sd.sym);
                        if let Some((ft, f)) = &function {
                            if let Some(&(_, s)) = sd.functions.iter().chain(sd.fields.iter()).find(|(n, _)| n == f) {
                                refs.insert(*ft, s);
                            }
                        }
                    } else if let Some(&m) = extern_modules.get(&module) {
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
                    // A variable shadows a function of the same name; a bare
                    // function name is also a function value (`twice(add_one)`).
                    if let Some(id) = scopes.iter().rev().find_map(|s| s.get(&t.text).copied()) {
                        refs.insert(j, id);
                    } else if let Some(&(_, id)) = own_fns.iter().find(|(n, _)| *n == t.text) {
                        refs.insert(j, id);
                    } else if let Some(sd) = structs.get(&t.text) {
                        // `User(...)`: a construction.
                        refs.insert(j, sd.sym);
                    } else if txt(j + 1) == "(" && t.text.starts_with(|c: char| c.is_ascii_uppercase()) && !functions.contains_key(&t.text) {
                        // A struct of another file.
                        remote.insert(j, (t.text.clone(), None));
                    } else if let Some(&id) = functions.get(&t.text) {
                        refs.insert(j, id);
                    } else if called_with_types(&tokens, j) && potion::builtin::native_function(&t.text).is_some() {
                        lib_calls.insert(j, ("Core".to_string(), t.text.clone()));
                    }
                }
                _ => {}
            }
            j += 1;
        }
        i = j.max(i + 1);
    }
    // Constants where nothing linked them: in patterns (`READ ->`,
    // `1..MAX`) and in other constants' values (`ALL = READ | WRITE`,
    // `Files.READ`).
    for k in 0..tokens.len() {
        if refs.contains_key(&k) || remote.contains_key(&k) || !is_ident(&tokens[k]) || !is_const_name(txt(k)) {
            continue;
        }
        if k >= 2 && txt(k - 1) == "." {
            let mut segs = vec![k - 2];
            while segs[segs.len() - 1] >= 2 && txt(segs[segs.len() - 1] - 1) == "." && tokens.get(segs[segs.len() - 1] - 2).is_some_and(is_ident) {
                segs.push(segs[segs.len() - 1] - 2);
            }
            segs.reverse();
            if !tokens.get(segs[0]).is_some_and(is_ident) || refs.get(&segs[0]).is_some_and(|&s| symbols[s].kind != SymKind::Type && symbols[s].kind != SymKind::Module) {
                continue;
            }
            let module = segs.iter().map(|&s| txt(s)).collect::<Vec<_>>().join(".");
            if let Some(sd) = structs.get(&module) {
                refs.insert(segs[0], sd.sym);
                if let Some(&(_, id)) = sd.functions.iter().find(|(n, _)| n == txt(k)) {
                    refs.insert(k, id);
                }
                continue;
            }
            remote.insert(segs[segs.len() - 1], (module.clone(), None));
            remote.insert(k, (module, Some(txt(k).to_string())));
            continue;
        }
        let own = struct_at(&structs, k).and_then(|st| structs[&st].functions.iter().find(|(n, _)| n == txt(k)).map(|&(_, id)| id));
        if let Some(id) = own.or_else(|| functions.get(txt(k)).copied().filter(|&id| symbols[id].kind == SymKind::Constant)) {
            refs.insert(k, id);
        }
    }
    let mut remote_types: HashMap<usize, (String, String)> = HashMap::new();
    let mut lib_types: HashMap<usize, (String, String)> = HashMap::new();
    // Uses of type parameters and declared types: in parameter, return and
    // let types, and in type declarations (any such name not resolved yet).
    for k in 0..tokens.len() {
        if refs.contains_key(&k) || !is_ident(&tokens[k]) {
            continue;
        }
        let prev = if k > 0 { txt(k - 1) } else { "" };
        // (`&`: `<T: Money & Named>`)
        // `E[K]`: the key.
        let keyed = prev == "[" && txt(k + 1) == "]" && k >= 2 && is_ident(&tokens[k - 2]) && txt(k - 2).starts_with(|c: char| c.is_ascii_uppercase());
        if !keyed && !provide_keys.contains(&k) && !(matches!(prev, ":" | "|" | "<" | "," | "(" | "=" | "&" | "receives") && txt(k + 1) != ":" && txt(k + 1) != "(") {
            continue;
        }
        let name = &tokens[k].text;
        let param = type_params
            .iter()
            .rev()
            .filter(|(a, b, _)| *a <= k && k <= *b)
            .find_map(|(_, _, ps)| ps.iter().find(|(n, _)| n == name).map(|(_, id)| *id));
        let typed = pick_type(&type_arities, name, type_argument_count(&tokens, k)).or_else(|| types.get(name).copied());
        if let Some(id) = param.or(typed).or_else(|| structs.get(name).map(|sd| sd.sym)) {
            refs.insert(k, id);
        } else if txt(k + 1) == "." && prev != "." && !remote.contains_key(&k) {
            // `Shop.Price`, `Store.Shop.Tagged<int>`: the last segment is the
            // type, the rest its module.
            let mut segs = vec![k];
            while txt(segs[segs.len() - 1] + 1) == "." && tokens.get(segs[segs.len() - 1] + 2).is_some_and(is_ident) {
                segs.push(segs[segs.len() - 1] + 2);
            }
            let end = segs[segs.len() - 1] + 1;
            if segs.len() < 2
                || matches!(txt(end), "(" | ".")
                || segs.iter().any(|s| refs.contains_key(s) || remote.contains_key(s))
            {
                continue;
            }
            let ty = segs.pop().unwrap();
            let module = segs.iter().map(|&s| txt(s)).collect::<Vec<_>>().join(".");
            remote.insert(segs[segs.len() - 1], (module.clone(), None));
            remote_types.insert(ty, (module, tokens[ty].text.clone()));
        } else if let Some(m) = lib_type_module(name).filter(|_| txt(k + 1) != ".") {
            // (`Sql.text(q)`: the module `Sql`, not the type)
            lib_types.insert(k, (m, name.clone()));
        } else if name.starts_with(|c: char| c.is_ascii_uppercase()) && prev != "." && txt(k + 1) != "." {
            // A struct of another file, used as a type.
            remote.insert(k, (name.clone(), None));
        }
    }
    // Named patterns where the passes above saw a struct or nothing: in
    // patterns (`Circle(r) ->`), in types (`Circle(float)`), as function
    // values; `Shapes.Circle(...)` in types and patterns; Core's `Ok` and
    // `Error` unless this module has a pattern, function or struct of that
    // name.
    let is_pattern = |name: &str| functions.get(name).is_some_and(|&id| symbols[id].kind == SymKind::Pattern);
    for k in 0..tokens.len() {
        if !is_ident(&tokens[k]) || refs.contains_key(&k) || (k > 0 && txt(k - 1) == ".") {
            continue;
        }
        let name = tokens[k].text.as_str();
        let unknown = remote.get(&k).is_none_or(|(m, f)| m == name && f.is_none());
        if txt(k + 1) == "." {
            let mut segs = vec![k];
            while txt(segs[segs.len() - 1] + 1) == "." && tokens.get(segs[segs.len() - 1] + 2).is_some_and(is_ident) {
                segs.push(segs[segs.len() - 1] + 2);
            }
            let end = segs[segs.len() - 1] + 1;
            let last = segs[segs.len() - 1];
            if segs.len() >= 2
                && txt(end) == "("
                && tokens[last].text.starts_with(|c: char| c.is_ascii_uppercase())
                && !segs.iter().any(|s| refs.contains_key(s) || remote.contains_key(s))
            {
                let module = segs[..segs.len() - 1].iter().map(|&s| txt(s)).collect::<Vec<_>>().join(".");
                remote.insert(segs[segs.len() - 2], (module.clone(), None));
                remote.insert(last, (module, Some(tokens[last].text.clone())));
            }
            continue;
        }
        if !unknown {
            continue;
        }
        if is_pattern(name) {
            remote.remove(&k);
            refs.insert(k, functions[name]);
            continue;
        }
        let value_like = txt(k + 1) == "(" || (k > 0 && matches!(txt(k - 1), "(" | ",") && matches!(txt(k + 1), ")" | ","));
        if value_like && lib_pattern(name) && !functions.contains_key(name) && !structs.contains_key(name) {
            remote.remove(&k);
            lib_calls.insert(k, ("Core".to_string(), name.to_string()));
        }
    }
    // `@Http.get(...)`, `@get(...)` after `use Http.get;`, `@deprecated(...)`:
    // the annotation's function.
    for at in 0..tokens.len() {
        if txt(at) != "@" || !tokens.get(at + 1).is_some_and(is_ident) {
            continue;
        }
        let mut segs = vec![at + 1];
        while txt(segs[segs.len() - 1] + 1) == "." && tokens.get(segs[segs.len() - 1] + 2).is_some_and(is_ident) {
            segs.push(segs[segs.len() - 1] + 2);
        }
        let last = *segs.last().unwrap();
        let name = txt(last).to_string();
        if segs.len() > 1 {
            let module = segs[..segs.len() - 1].iter().map(|&s| txt(s)).collect::<Vec<_>>().join(".");
            refs.remove(&last);
            lib_calls.remove(&last);
            remote.insert(segs[segs.len() - 2], (module.clone(), None));
            remote.insert(last, (module, Some(name)));
        } else if use_fns.iter().any(|(n, _, _)| *n == name) {
            // (the pass below links it)
        } else if let Some(&sym) = functions.get(&name) {
            remote.remove(&last);
            refs.insert(last, sym);
        } else if matches!(name.as_str(), "annotation" | "deprecated" | "validates" | "embed" | "no_side_effects") {
            refs.remove(&last);
            remote.remove(&last);
            lib_calls.insert(last, ("Core".to_string(), name));
        }
        // `@validates(min, max)`: annotations of this module.
        if txt(last) == "validates" && lib_calls.contains_key(&last) && txt(last + 1) == "(" {
            for j in last + 2..matching_close(&tokens, last + 1) {
                if let Some(&sym) = functions.get(txt(j)) {
                    remote.remove(&j);
                    lib_calls.remove(&j);
                    refs.insert(j, sym);
                }
            }
            continue;
        }
        // `@Http.get("/orders/${id}")`, `@Queue.on(["sensors", room])`: the
        // parameters of the function under it (docs/language.md).
        if txt(last + 1) == "(" {
            let close = matching_close(&tokens, last + 1);
            let params = annotated_parameters(&tokens, close + 1, &refs, &symbols);
            for j in last + 2..close {
                let plain = tokens[j].kind == Kind::Word && txt(j - 1) != "." && !matches!(txt(j + 1), "." | "(" | ":");
                if let Some(&(_, sym)) = params.iter().find(|(n, _)| plain && *n == tokens[j].text) {
                    remote.remove(&j);
                    lib_calls.remove(&j);
                    refs.insert(j, sym);
                }
            }
        }
    }
    // A used function's name (`text(...)`, `xs |> text()`, `text` as a
    // value) and an alias's prefix (`W.Http`), where nothing nearer has it.
    for j in 0..tokens.len() {
        let t = &tokens[j];
        if t.kind != Kind::Word || refs.contains_key(&j) || (j > 0 && matches!(txt(j - 1), "." | "function" | "call" | "cast")) {
            continue;
        }
        if let Some((name, module, function)) = use_fns.iter().find(|(n, _, _)| *n == t.text) {
            // (not a named argument `name: value`, nor a map key)
            if txt(j + 1) == ":" && matches!(txt(j - 1), "(" | "," | "{") {
                continue;
            }
            lib_calls.remove(&j);
            remote.insert(j, (module.clone(), Some(function.clone())));
            if name != function {
                aliased.insert(j);
            }
        } else if txt(j + 1) == "." && use_as.iter().any(|(a, _)| *a == t.text) {
            aliased.insert(j);
        }
    }
    // The names of `provide` entries (`Log as Audit: ...`), and `provided
    // Audit` in a default that takes one.
    for e in &provides {
        if let Some(name) = &e.name {
            let at = (e.first..=e.last).find(|&q| txt(q) == "as").map(|q| q + 1);
            if let Some(at) = at.filter(|&q| txt(q) == name) {
                let id = symbols.len();
                symbols.push(Symbol { name: name.clone(), kind: SymKind::Provided, def: at });
                refs.insert(at, id);
            }
        }
    }
    for j in 1..tokens.len().saturating_sub(1) {
        if txt(j) == "provided" && txt(j - 1) == "=" && tokens.get(j + 1).is_some_and(is_ident) && !matches!(txt(j + 2), "." | "(") {
            remote.remove(&(j + 1));
            let found = symbols.iter().position(|s| s.kind == SymKind::Provided && s.name == txt(j + 1));
            match found {
                Some(id) => {
                    refs.insert(j + 1, id);
                }
                None => {
                    refs.remove(&(j + 1));
                }
            }
        }
    }
    // What implements an interface implements the ones it is made from (those
    // of this file; the others: `main::all_interfaces`).
    let made: HashMap<String, Vec<String>> = structs.iter().filter(|(_, d)| d.kind == DeclKind::Interface).map(|(n, d)| (n.clone(), d.implements.clone())).collect();
    for d in structs.values_mut() {
        let mut k = 0;
        while k < d.implements.len() {
            for p in made.get(&d.implements[k]).into_iter().flatten() {
                if !d.implements.contains(p) {
                    d.implements.push(p.clone());
                }
            }
            k += 1;
        }
    }
    let mut resolved = Resolved {
        provides,
        arity_groups: HashMap::new(),
        other_interfaces: HashMap::new(),
        tokens,
        symbols,
        refs,
        remote,
        namespace,
        uses,
        use_fns,
        use_as,
        aliased,
        extern_modules,
        extern_fns,
        module,
        functions,
        shorthand,
        types,
        type_arities,
        remote_types,
        lib_types,
        lib_calls,
        structs,
    };
    resolved.split_arities();
    Some(resolved)
}

/// The tokens' text at `k`, or `""`.
fn text_at(tokens: &[Token], k: usize) -> &str {
    tokens.get(k).map_or("", |t| t.text.as_str())
}

/// The index of the bracket that closes the one at `open` (`(`, `[`, `{`
/// or `<`), if any.
fn closing(tokens: &[Token], open: usize) -> Option<usize> {
    let angle = text_at(tokens, open) == "<";
    let mut d = 0i32;
    for k in open..tokens.len() {
        match text_at(tokens, k) {
            "(" | "[" | "{" => d += 1,
            ")" | "]" | "}" => d -= 1,
            "<" if angle => d += 1,
            ">" if angle => d -= 1,
            ">>" if angle => d -= 2,
            ";" if angle => return None,
            _ => {}
        }
        if d <= 0 {
            return (d == 0).then_some(k);
        }
    }
    None
}

/// The parts of the list in the brackets at `open`, split at its own
/// commas: each part's first and last token (a trailing comma adds none).
fn list_parts(tokens: &[Token], open: usize) -> Option<Vec<(usize, usize)>> {
    let close = closing(tokens, open)?;
    let mut parts = Vec::new();
    let mut start = open + 1;
    let mut k = open + 1;
    while k < close {
        match text_at(tokens, k) {
            "(" | "[" | "{" => k = closing(tokens, k).unwrap_or(close),
            "<" => {
                // a type's arguments (not a comparison): `Map<K, V>`
                if let Some(c) = closing(tokens, k).filter(|&c| c < close) {
                    if !(k + 1..c).any(|i| matches!(text_at(tokens, i), "&&" | "||" | "==")) {
                        k = c;
                    }
                }
            }
            "," => {
                parts.push((start, k - 1));
                start = k + 1;
            }
            _ => {}
        }
        k += 1;
    }
    if start < close {
        parts.push((start, close - 1));
    }
    Some(parts)
}

/// Whether the name at `k` declares a function (`function f(`, `call
/// count(`, `cast add(`, `function get as find(`).
fn declares_function(tokens: &[Token], k: usize) -> bool {
    let kw = |i: usize| matches!(text_at(tokens, i), "function" | "call" | "cast" | "pattern");
    k > 0 && matches!(text_at(tokens, k + 1), "(" | "<") && (kw(k - 1) || k >= 3 && text_at(tokens, k - 1) == "as" && kw(k - 3))
}

/// The fewest and the most arguments of the function declared at `k`
/// (defaults may be left out).
fn declared_arguments(tokens: &[Token], k: usize) -> Option<(usize, usize)> {
    let mut open = k + 1;
    if text_at(tokens, open) == "<" {
        open = closing(tokens, open)? + 1;
    }
    if text_at(tokens, open) != "(" {
        return None;
    }
    let parts = list_parts(tokens, open)?;
    let defaults = parts
        .iter()
        .filter(|&&(a, b)| {
            let mut d = 0i32;
            (a..=b).any(|i| {
                match text_at(tokens, i) {
                    "(" | "[" | "{" | "<" => d += 1,
                    ")" | "]" | "}" | ">" => d -= 1,
                    _ => {}
                }
                d == 0 && text_at(tokens, i) == "="
            })
        })
        .count();
    Some((parts.len() - defaults, parts.len()))
}

impl Resolved {
    /// How many arguments the call of the name at `j` passes, counting the
    /// value before its dot (`a.plus(b)`) and the one `|>` passes; `None`
    /// when the name is not called (a function value).
    pub fn passed_arguments(&self, j: usize) -> Option<usize> {
        let tokens = &self.tokens;
        let mut open = j + 1;
        if text_at(tokens, open) == "<" && called_with_types(tokens, j) {
            open = closing(tokens, open)? + 1;
        }
        if text_at(tokens, open) != "(" {
            return None;
        }
        let mut n = list_parts(tokens, open)?.len();
        let mut head = j;
        if j >= 2 && text_at(tokens, j - 1) == "." {
            let recv = j - 2;
            let rt = text_at(tokens, recv);
            let value = matches!(rt, ")" | "]" | "}")
                || rt.starts_with(|c: char| c.is_lowercase() || c == '_')
                    && !self.extern_modules.contains_key(rt)
                    && !self.refs.get(&recv).is_some_and(|&s| self.symbols[s].kind == SymKind::Module);
            if value {
                n += 1;
            } else {
                // `Shop.Money.plus(...)`: the call starts at `Shop`
                head = recv;
                while head >= 2 && text_at(tokens, head - 1) == "." && tokens[head - 2].kind == Kind::Word {
                    head -= 2;
                }
            }
        }
        if head > 0 && text_at(tokens, head - 1) == "|>" {
            n += 1;
        }
        Some(n)
    }

    /// The function a group of [`Resolved::arity_groups`] gives for `n`
    /// arguments: the one that takes exactly as many at most, else one
    /// that takes them.
    pub fn arity_pick(groups: &[(usize, usize, usize)], n: usize) -> Option<usize> {
        groups.iter().find(|g| g.1 == n).or_else(|| groups.iter().find(|g| g.0 <= n && n <= g.1)).map(|g| g.2)
    }

    /// Gives each function of a name that others share, with another number
    /// of arguments, a symbol of its own, and each call the symbol of the
    /// one it takes. (A function value stays with the first: the server
    /// picks it with the type checker, see `fix_function_values`.)
    fn split_arities(&mut self) {
        let mut decls: HashMap<usize, Vec<(usize, (usize, usize))>> = HashMap::new();
        let mut keys: Vec<usize> = self.refs.keys().copied().filter(|&k| declares_function(&self.tokens, k)).collect();
        keys.sort_unstable();
        for k in keys {
            let s = self.refs[&k];
            // (patterns of one name too: `Ok(value)` and `Ok()`)
            if !matches!(self.symbols[s].kind, SymKind::Function | SymKind::Pattern) {
                continue;
            }
            if let Some(range) = declared_arguments(&self.tokens, k) {
                decls.entry(s).or_default().push((k, range));
            }
        }
        for (sym, ds) in decls {
            let mut groups: Vec<(usize, usize, usize)> = Vec::new();
            let mut owner: HashMap<usize, usize> = HashMap::new();
            for (k, (fewest, most)) in ds {
                let g = match groups.iter().find(|g| (g.0, g.1) == (fewest, most)) {
                    Some(g) => g.2,
                    None => {
                        let id = if groups.is_empty() {
                            sym
                        } else {
                            self.symbols.push(Symbol { name: self.symbols[sym].name.clone(), kind: self.symbols[sym].kind, def: k });
                            self.symbols.len() - 1
                        };
                        groups.push((fewest, most, id));
                        id
                    }
                };
                owner.insert(k, g);
            }
            if groups.len() < 2 {
                continue;
            }
            for (k, g) in owner {
                self.refs.insert(k, g);
            }
            self.arity_groups.insert(sym, groups);
        }
        self.reassign_arities();
    }

    /// Gives each call of a function of [`Resolved::arity_groups`] the
    /// symbol of the one it takes (again after `link_members` has found
    /// the calls on values).
    pub fn reassign_arities(&mut self) {
        if self.arity_groups.is_empty() {
            return;
        }
        let mut moves = Vec::new();
        for (&t, &s) in &self.refs {
            let Some(groups) = self.arity_group_of(s) else { continue };
            if declares_function(&self.tokens, t) {
                continue;
            }
            if let Some(g) = self.passed_arguments(t).and_then(|n| Self::arity_pick(groups, n)) {
                if g != s {
                    moves.push((t, g));
                }
            }
        }
        for (t, g) in moves {
            self.refs.insert(t, g);
        }
    }

    /// The first of the functions of one name that symbol `s` is one of
    /// (`s` itself for any other).
    pub fn arity_root(&self, s: usize) -> usize {
        self.arity_groups.iter().find(|(_, g)| g.iter().any(|x| x.2 == s)).map_or(s, |(&root, _)| root)
    }

    /// The symbols of all the functions of the name of first symbol `s`.
    pub fn arity_symbols(&self, s: usize) -> Vec<usize> {
        match self.arity_groups.get(&s) {
            Some(g) => g.iter().map(|x| x.2).collect(),
            None => vec![s],
        }
    }

    /// Of functions of one name taking `ranges` (fewest, most) arguments,
    /// the most of the one token `t` names: by its symbol here, else by
    /// the arguments it passes. `None` for a function value of another file.
    pub fn arity_most(&self, t: usize, ranges: &[(usize, usize)]) -> Option<usize> {
        if let Some(g) = self.refs.get(&t).and_then(|&s| self.arity_group_of(s).and_then(|g| g.iter().find(|x| x.2 == s))) {
            return Some(g.1);
        }
        let n = self.passed_arguments(t)?;
        ranges.iter().find(|r| r.1 == n).or_else(|| ranges.iter().find(|r| r.0 <= n && n <= r.1)).map(|r| r.1)
    }

    /// The groups of [`Resolved::arity_groups`] that symbol `s` is one of.
    pub fn arity_group_of(&self, s: usize) -> Option<&Vec<(usize, usize, usize)>> {
        self.arity_groups.values().find(|g| g.iter().any(|x| x.2 == s))
    }
}

/// The parameters (name, symbol) of the function declared after the
/// annotations at `k`: past other annotations and modifiers.
fn annotated_parameters(tokens: &[Token], mut k: usize, refs: &HashMap<usize, usize>, symbols: &[Symbol]) -> Vec<(String, usize)> {
    let txt = |i: usize| tokens.get(i).map_or("", |t| t.text.as_str());
    loop {
        match txt(k) {
            "@" => {
                k += 2;
                while txt(k) == "." {
                    k += 2;
                }
                if txt(k) == "(" {
                    k = matching_close(tokens, k) + 1;
                }
            }
            "export" | "pure" | "inline" | "portable" | "native" | "unchecked" => k += 1,
            "function" | "call" | "cast" => break,
            _ => return Vec::new(),
        }
    }
    let mut open = k + 2;
    if txt(open) == "<" {
        match closing(tokens, open) {
            Some(c) => open = c + 1,
            None => return Vec::new(),
        }
    }
    if txt(open) != "(" {
        return Vec::new();
    }
    let close = matching_close(tokens, open);
    (open + 1..close)
        .filter_map(|p| {
            let &s = refs.get(&p)?;
            (symbols[s].kind == SymKind::Parameter && symbols[s].def == p).then(|| (tokens[p].text.clone(), s))
        })
        .collect()
}

/// `pattern Name(` or `pattern Name<` at item level (after `{`, `}`, `;` or
/// `export`): a pattern declaration, `pattern` its first token.
pub fn pattern_head(tokens: &[Token], i: usize) -> bool {
    let txt = |i: usize| tokens.get(i).map(|t| t.text.as_str()).unwrap_or("");
    txt(i) == "pattern"
        && tokens.get(i + 1).is_some_and(is_ident)
        && matches!(txt(i + 2), "(" | "<")
        && i > 0
        && matches!(txt(i - 1), "{" | "}" | ";" | "export")
}

/// Whether Core exports a pattern `name` (`Ok`, `Error`), known everywhere
/// by its name.
/// Whether the name at `j` is called: `f(`, or `f<T, (int) -> int>(`.
fn called_with_types(tokens: &[Token], j: usize) -> bool {
    let txt = |k: usize| tokens.get(k).map_or("", |t| t.text.as_str());
    match txt(j + 1) {
        "(" => true,
        "<" => {
            let mut d = 0i32;
            for k in j + 1..tokens.len() {
                match txt(k) {
                    "<" => d += 1,
                    ">" => d -= 1,
                    ">>" => d -= 2,
                    ";" | "{" | "}" => return false,
                    _ => {}
                }
                if d <= 0 {
                    return d == 0 && txt(k + 1) == "(";
                }
            }
            false
        }
        _ => false,
    }
}

pub fn lib_pattern(name: &str) -> bool {
    potion::builtin::modules().iter().any(|m| m.name == "Core" && m.patterns.iter().any(|p| p.export && p.name == name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strings_inside_interpolation() {
        // A string with its own `${...}` inside the code: `x` is the parameter.
        let src = "module M {\n    function f(x: int): string {\n        return \"a ${g(\"b ${x} }\")} c\";\n    }\n}\n";
        let col = src.lines().nth(2).unwrap().find("${x}").unwrap() + 2;
        assert_eq!(defn(src, 2, col), Some((1, 15)));
    }

    #[test]
    fn deep_interpolation_stops_at_the_limit() {
        // 20,000 strings inside `${...}`: no call per level past
        // `nesting::MAX`, where the compiler gives its error.
        let mut s = "\"x\"".to_string();
        for _ in 0..20_000 {
            s = format!("\"${{{s}}}\"");
        }
        let src = format!("module M {{\n    function f(): string {{\n        return {s};\n    }}\n}}\n");
        let tokens = std::thread::Builder::new()
            .stack_size(2 << 20)
            .spawn(move || expand_strings(potion_fmt::tokenize(&src).unwrap()).len())
            .unwrap()
            .join()
            .unwrap();
        // `"${`, then one level of code more for each level up to the limit
        assert!(tokens < 20 + 3 * potion::nesting::MAX, "{tokens}");
    }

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
    fn match_arms_patterns_and_types() {
        let src = "module M {\n    type R = (:ok, int) | :none;\n    function f((w, h): (int, int), r: R): R {\n        let x = match (r) {\n            (:ok, n) if n > w -> n,\n            {tea: (t: int), ...rest} -> t,\n            \"a\" + s -> {\n                return h;\n            }\n            n: int -> n + h,\n        };\n        let [(:ok, v), ..._] = xs else {\n            return 0;\n        };\n        return v + x + user?.name;\n    }\n}\n";
        let r = resolve(src).unwrap();
        // pattern parameters
        assert_eq!(defn(src, 4, 28), Some((2, 16)));
        assert_eq!(defn(src, 7, 23), Some((2, 19)));
        // arm bindings: guard and body, each arm its own `n`
        assert_eq!(defn(src, 4, 24), Some((4, 18)));
        assert_eq!(defn(src, 4, 33), Some((4, 18)));
        assert_eq!(defn(src, 9, 22), Some((9, 12)));
        // typed pattern inside a map pattern; `tea` is a key; the rest binds
        assert_eq!(defn(src, 5, 40), Some((5, 19)));
        assert_eq!(defn(src, 5, 13), None);
        assert!(r.symbols.iter().any(|s| s.name == "rest"));
        assert!(!r.symbols.iter().any(|s| s.name == "int"));
        // let-else bindings; `user?` is the name `user`
        assert_eq!(defn(src, 14, 15), Some((11, 19)));
        assert!(r.tokens.iter().any(|t| t.text == "user"));
        // the type alias: in the parameter and return types
        assert_eq!(defn(src, 2, 38), Some((1, 9)));
        assert_eq!(defn(src, 2, 42), Some((1, 9)));
    }

    #[test]
    fn generics() {
        let src = "extern module lists {\n    function reverse<T>(xs: list<T>): list<T>;\n}\nmodule G {\n    type Pair<T> = (T, T);\n    export function get<K, V>(m: map<K, V>, k: K): Option<Pair<V>> {\n        let x: V = m[k];\n        return (:ok, (x, x));\n    }\n}\n";
        let r = resolve(src).unwrap();
        // parameters after type parameters
        assert_eq!(defn(src, 6, 19), Some((5, 30)));
        assert_eq!(defn(src, 7, 22), Some((6, 12)));
        // type parameters: in the parameter, return and let types
        assert_eq!(defn(src, 5, 37), Some((5, 24)));
        assert_eq!(defn(src, 5, 63), Some((5, 27)));
        assert_eq!(defn(src, 6, 15), Some((5, 27)));
        assert_eq!(defn(src, 1, 33), Some((1, 21)));
        // the generic type and its parameter
        assert_eq!(defn(src, 4, 20), Some((4, 14)));
        assert_eq!(defn(src, 5, 58), Some((4, 9)));
        assert!(r.symbols.iter().any(|s| s.name == "xs" && s.kind == SymKind::Parameter));
    }

    #[test]
    fn qualified_and_lib_types() {
        let src = "module M {\n    export type Price = Shop.Price;\n    export function f(p: Store.Shop.Tagged<int>, o: Option<Price>): int {\n        let x: Shop.Price = Shop.price(p.tag);\n        return x;\n    }\n}\n";
        let r = resolve(src).unwrap();
        let tok = |line0: usize, col: usize| r.token_at(line0, col).unwrap();
        assert_eq!(r.remote_types.get(&tok(1, 29)), Some(&("Shop".to_string(), "Price".to_string())));
        assert_eq!(r.remote.get(&tok(1, 24)), Some(&("Shop".to_string(), None)));
        assert_eq!(r.remote_types.get(&tok(2, 37)), Some(&("Store.Shop".to_string(), "Tagged".to_string())));
        assert_eq!(r.remote.get(&tok(2, 31)), Some(&("Store.Shop".to_string(), None)));
        assert_eq!(r.lib_types.get(&tok(2, 52)), Some(&("Core".to_string(), "Option".to_string())));
        // the own exported type, not a lib type
        assert_eq!(defn(src, 2, 60), Some((1, 16)));
        assert_eq!(r.remote_types.get(&tok(3, 21)), Some(&("Shop".to_string(), "Price".to_string())));
        // a call and a field read are not types
        assert_eq!(r.remote.get(&tok(3, 34)), Some(&("Shop".to_string(), Some("price".to_string()))));
        assert!(r.remote_types.len() == 3, "{:?}", r.remote_types);
    }

    #[test]
    fn equal_and_as_patterns() {
        let src = "module M {\n    function f(r: int, id: int, xs: list<int>): int {\n        let [_, ...rest] as all = xs;\n        return match (r) {\n            (:user, ==id) -> id,\n            [(a, _) as first, ...more] as whole -> first + whole + all,\n            _ -> 0,\n        };\n    }\n}\n";
        let r = resolve(src).unwrap();
        // `==id` is the parameter
        assert_eq!(defn(src, 4, 23), Some((1, 23)));
        assert_eq!(defn(src, 4, 30), Some((1, 23)));
        // `as` names
        assert_eq!(defn(src, 5, 51), Some((5, 23)));
        assert_eq!(defn(src, 5, 59), Some((5, 42)));
        assert_eq!(defn(src, 5, 67), Some((2, 28)));
        assert!(!r.symbols.iter().any(|s| s.name == "as"));
    }

    #[test]
    fn receive_arms() {
        let src = "module P {\n    type Msg = :stop | (:add, int);\n    function run(total: int, timeout: int): int receives Msg {\n        return receive {\n            (:add, n) -> run(total + n, timeout),\n            :stop -> total,\n            after timeout -> total,\n        };\n    }\n}\n";
        let r = resolve(src).unwrap();
        assert_eq!(defn(src, 4, 38), Some((4, 19)));
        // `after timeout`: the parameter, not a binding
        assert_eq!(defn(src, 6, 20), Some((2, 29)));
        assert!(!r.symbols.iter().any(|s| s.name == "after"));
        // `receives Msg`
        assert_eq!(defn(src, 2, 58), Some((1, 9)));
    }

    #[test]
    fn map_comprehensions() {
        // the `}` of `{d in page -> [d]: d}` does not end the function's scope
        let src = "module B {\n    function f(page: list<int>): int {\n        const lengths = {d in page -> [d]: d};\n        let after = 1;\n        after += 1;\n        return after + Map.size(lengths);\n    }\n}\n";
        assert_eq!(defn(src, 2, 39), Some((2, 25)));
        assert_eq!(defn(src, 4, 9), Some((3, 12)));
        assert_eq!(defn(src, 5, 33), Some((2, 14)));
    }

    #[test]
    fn bare_lambdas() {
        let src = "module L {\n    function f(xs: list<int>, ready: bool, wait: int): list<int> {\n        let a = List.filter(xs, p -> p > 1);\n        let b = [n in List.map(xs, x -> x + 1) if ready -> n];\n        let c = match (xs) {\n            n if ready -> n,\n            _ -> y -> y,\n        };\n        return receive {\n            m -> m,\n            after wait -> [],\n        };\n    }\n    function g(n: int): int if (n > 0) -> n;\n    function adder(n: int): ((int) -> int) -> x -> x + n;\n}\n";
        // `p -> p > 1`: one parameter without parentheses
        assert_eq!(defn(src, 2, 37), Some((2, 32)));
        // in a comprehension's source; its filter and a match guard are no lambdas
        assert_eq!(defn(src, 3, 40), Some((3, 35)));
        assert_eq!(defn(src, 3, 50), Some((1, 30)));
        assert_eq!(defn(src, 3, 59), Some((3, 17)));
        assert_eq!(defn(src, 5, 17), Some((1, 30)));
        assert_eq!(defn(src, 5, 26), Some((5, 12)));
        assert_eq!(defn(src, 6, 22), Some((6, 17)));
        // an `after` time
        assert_eq!(defn(src, 10, 18), Some((1, 43)));
        // a clause's guard `if (n > 0) ->` is not a lambda's parameters
        assert_eq!(defn(src, 13, 32), Some((13, 15)));
        assert_eq!(defn(src, 13, 42), Some((13, 15)));
        // an arrow in a parenthesized return type, then a lambda
        assert_eq!(defn(src, 14, 51), Some((14, 46)));
        assert_eq!(defn(src, 14, 55), Some((14, 19)));
    }

    #[test]
    fn types_of_one_name() {
        let src = "module T {\n    export type Page<T> = Page<T, int>;\n    export type Page<T, Cursor = int> = (list<T>, Cursor);\n    function f(a: Page<string>, b: Page<string, bool>, c: Page<list<int>>): int -> 1;\n}\n";
        assert_eq!(defn(src, 1, 27), Some((2, 16)));
        assert_eq!(defn(src, 3, 19), Some((1, 16)));
        assert_eq!(defn(src, 3, 36), Some((2, 16)));
        assert_eq!(defn(src, 3, 60), Some((1, 16)));
    }

    #[test]
    fn lambdas_and_function_values() {
        let src = "module L {\n    function add_one(x: int): int {\n        return x + 1;\n    }\n    function f(by: int, xs: list<int>): list<string> {\n        let d = (x: int, y) -> x * y * by;\n        let e = (t): Result<int, string> -> {\n            let u = t;\n            return (:ok, u);\n        };\n        let g = List.map(xs, (p) -> p + 1);\n        let add_one = 3;\n        return List.map(xs, Int.to_string);\n    }\n    function h(): int {\n        return twice(add_one);\n    }\n}\n";
        let r = resolve(src).unwrap();
        // lambda parameters, in an expression body and a block body
        assert_eq!(defn(src, 5, 31), Some((5, 17)));
        assert_eq!(defn(src, 5, 35), Some((5, 25)));
        assert_eq!(defn(src, 5, 40), Some((4, 15)));
        assert_eq!(defn(src, 7, 20), Some((6, 17)));
        assert_eq!(defn(src, 10, 36), Some((10, 30)));
        // the parameter is not visible after the lambda
        assert!(r.symbols.iter().filter(|s| s.name == "x").count() == 2);
        // `Int.to_string` without a call: a function value
        assert_eq!(r.remote.get(&r.token_at(12, 33).unwrap()), Some(&("Int".to_string(), Some("to_string".to_string()))));
        assert!(r.remote_types.is_empty(), "{:?}", r.remote_types);
        // a bare function name as a value
        assert_eq!(defn(src, 15, 22), Some((1, 13)));
    }

    #[test]
    fn alternatives_if_let_and_bare_match() {
        let src = "module P {\n    function f(day: atom, xs: list<int>): string {\n        if let [first, ..._] = xs {\n            return first;\n        } else {\n            return first;\n        }\n        return match day {\n            (:holiday, name) | (:vacation, name) -> name,\n            (n: int) | (n: float) -> n,\n            _ -> day,\n        };\n    }\n}\n";
        let r = resolve(src).unwrap();
        // `if let`: in the first block, not in `else`
        assert_eq!(defn(src, 3, 20), Some((2, 16)));
        assert_eq!(defn(src, 5, 20), None);
        // alternatives: one variable
        assert_eq!(defn(src, 8, 43), Some((8, 23)));
        assert_eq!(defn(src, 8, 52), Some((8, 23)));
        assert_eq!(defn(src, 9, 25), Some((9, 13)));
        assert_eq!(r.symbols.iter().filter(|s| s.name == "name").count(), 1);
        // `match day {`: arms bind; `day` in a body is the parameter
        assert_eq!(defn(src, 10, 19), Some((1, 15)));
    }

    #[test]
    fn rust_externs() {
        let src = "extern rust module std::cmp as Cmp {\n    function max(a: int64, b: int64): int64;\n}\nextern rust module libm as Libm {\n    function cbrt(x: float): float;\n}\nmodule M {\n    export pure function f(a: int64): float {\n        return Libm.cbrt(1.0) + Cmp.max(a, 1);\n    }\n}\n";
        let r = resolve(src).unwrap();
        assert!(r.extern_modules.contains_key("Cmp") && r.extern_modules.contains_key("Libm"));
        assert_eq!(defn(src, 8, 33), Some((0, 31)));
        assert_eq!(defn(src, 8, 37), Some((1, 13)));
        assert_eq!(defn(src, 8, 21), Some((4, 13)));
    }

    #[test]
    fn structs() {
        let src = "struct User(name: string, age: int = 0) {\n    export function guest(): User {\n        return User(\"g\", age: 1);\n    }\n}\nmodule M {\n    function f(u: User): User {\n        return match u {\n            User(n, age: 0) -> User.guest(),\n            _ -> u,\n        };\n    }\n}\n";
        let r = resolve(src).unwrap();
        assert_eq!(r.structs["User"].fields.len(), 2);
        assert_eq!(r.structs["User"].functions.len(), 1);
        // struct functions are not module functions
        assert!(!r.functions.contains_key("guest"));
        // construction, its named field, the type
        assert_eq!(defn(src, 2, 16), Some((0, 7)));
        assert_eq!(defn(src, 2, 25), Some((0, 26)));
        assert_eq!(defn(src, 6, 20), Some((0, 7)));
        // pattern: struct, binding, named field
        assert_eq!(defn(src, 8, 12), Some((0, 7)));
        assert_eq!(defn(src, 8, 17), Some((8, 17)));
        assert_eq!(defn(src, 8, 20), Some((0, 26)));
        // `User.guest()`
        assert_eq!(defn(src, 8, 36), Some((1, 20)));
        assert!(r.remote.is_empty(), "{:?}", r.remote);
    }

    #[test]
    fn occurrences_of_param() {
        let r = resolve(SRC).unwrap();
        let s = r.symbol_at(1, 15).unwrap();
        let lines: Vec<_> = r.occurrences(s).iter().map(|&t| r.tokens[t].line).collect();
        assert_eq!(lines, [2, 3, 5]);
    }
}

/// The Elixir (or Erlang) module of the `extern ... module M { }` block
/// holding token `i` (`M.N` for a dotted name), if it is directly in one.
pub fn extern_block_module<'a>(txt: &dyn Fn(usize) -> &'a str, i: usize) -> Option<String> {
    // the `{` that opens the block
    let mut depth = 0i32;
    let mut k = i;
    let open = loop {
        if k == 0 {
            return None;
        }
        k -= 1;
        match txt(k) {
            "}" => depth += 1,
            "{" if depth == 0 => break k,
            "{" => depth -= 1,
            _ => {}
        }
    };
    let mut start = open;
    while start > 0 && !matches!(txt(start - 1), "{" | "}" | ";") {
        start -= 1;
    }
    if txt(start) != "extern" {
        return None;
    }
    let m = (start..open).find(|&k| txt(k) == "module")?;
    let mut name = String::new();
    let mut k = m + 1;
    while k < open && txt(k) != "as" {
        name.push_str(txt(k));
        k += 1;
    }
    (!name.is_empty()).then_some(name)
}
