//! `potion repl`: the interactive prompt.
//!
//! One Erlang VM runs for the whole session (src/runtime/repl.erl). Each
//! input is compiled here into a module of its own, `PotionRepl<n>`, with
//! the project (or the given file) and every declaration made at the
//! prompt, and only that module (and the prompt's own declarations, when
//! they change) is loaded into the VM:
//!
//! ```text
//! use ...;                     // the prompt's `use` lines and externs
//! module PotionRepl7 {
//!     type ...;                // the prompt's types and functions
//!     function ...
//!     export function run(p0: T0, p1: T1): (#ok, V, T0, T1, N) {
//!         let a = p0;          // the prompt's variables (`const` stays `const`)
//!         const b = p1;
//!         <the input>          // its last expression: `const potion_repl_value = ...`
//!         return (#ok, potion_repl_value, a, b, n);
//!     }
//! }
//! ```
//!
//! The types of the variables, of the new ones and of the value come from a
//! first, checking compilation of the same input; the second one has them
//! as the function's types ([`crate::Options::prompt`]), so no type is ever
//! written as text.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use crate::ast::{Stmt, Type};
use crate::{CompileOutput, FileError, Options, PromptTypes, Tests};

/// The folder the prompt's own files seem to be in (they are never on disk).
pub const PROMPT_DIR: &str = "<prompt>";

/// The Erlang side (src/runtime/repl.erl), as abstract format.
pub const FORMS: &str = include_str!("runtime/repl.forms");

/// The name of the value in the generated code.
const VALUE: &str = "potion_repl_value";

/// What is put before the input's last expression, to keep its value.
const KEEP: &str = "const potion_repl_value = ";

/// The text with `KEEP` before the last statement, an expression at `span`
/// (of the text wrapped by `Session::statements`).
fn keeping(text: &str, span: &crate::error::Span) -> String {
    let mut body = text.to_string();
    let offset: usize = body.split_inclusive('\n').take(span.line - 3).map(str::len).sum::<usize>()
        + body.split_inclusive('\n').nth(span.line - 3).unwrap_or("").chars().take(span.col - 1).map(char::len_utf8).sum::<usize>();
    body.insert_str(offset, KEEP);
    body
}

/// A variable of the prompt.
#[derive(Debug, Clone)]
pub struct Var {
    pub name: String,
    pub ty: Type,
    pub constant: bool,
}

/// Where a declaration made at the prompt goes.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Place {
    /// `use ...;` and `extern module ...`: above the module of each input.
    Top,
    /// `function`, `type`: inside the module of each input.
    Inside,
    /// `struct`, `module`, `server`, `supervisor`, `interface`: a file of
    /// its own.
    File,
}

#[derive(Debug, Clone)]
struct Decl {
    place: Place,
    /// What a later declaration replaces it by: `function sq`, `type T`.
    key: String,
    /// For a `type`, the numbers of type arguments it takes: one of the same
    /// name with other numbers stands beside it.
    takes: std::ops::RangeInclusive<usize>,
    text: String,
}

impl Decl {
    fn replaces(&self, other: &Decl) -> bool {
        self.key == other.key && self.takes.clone().any(|n| other.takes.contains(&n))
    }
}

/// What the VM is asked to do for one input.
#[derive(Debug, Default)]
pub struct Plan {
    /// Abstract format files to load: (file, always) (`false`: a run-time
    /// module, loaded only if missing).
    pub load: Vec<(PathBuf, bool)>,
    /// The module to run, if any.
    pub run: Option<Run>,
    /// What the session becomes once the VM did it.
    commit: Commit,
}

#[derive(Debug)]
pub struct Run {
    /// The BEAM module.
    pub module: String,
    /// Its parameters: prompt variables.
    pub args: Vec<String>,
    /// The variables it returns, in order.
    pub names: Vec<String>,
    /// The value's type, if there is a value.
    pub value: Option<Type>,
    /// How the VM shows it (see repl.erl's `show/3`), and the structs.
    pub shape: String,
    pub structs: String,
}

#[derive(Debug, Default)]
enum Commit {
    #[default]
    None,
    Vars(Vec<Var>),
    Decl(Decl),
}

/// The prompt's state: its variables and declarations.
pub struct Session {
    project: Option<crate::project::Project>,
    /// Outside a project: the given files, and where other modules are found.
    files: Vec<(PathBuf, String)>,
    search: Vec<PathBuf>,
    rust: crate::RustSetup,
    pub vars: Vec<Var>,
    decls: Vec<Decl>,
    count: usize,
    /// Where the abstract format of each input is written.
    work: PathBuf,
    /// The forms of the prompt's own modules the VM has, by module.
    loaded: HashMap<String, String>,
    /// The fields of the structs the inputs met, as they were then.
    structs: HashMap<String, Vec<(String, Type)>>,
    /// How the program's pure functions were built (`no_nif`,
    /// `beam_fallback`); the prompt's own run as BEAM code.
    pub native: (bool, bool),
}

/// The structs a type names.
fn structs_in(ty: &Type, out: &mut Vec<String>) {
    match ty {
        Type::Struct(n, args) => {
            if !out.contains(n) {
                out.push(n.clone());
            }
            args.iter().for_each(|t| structs_in(t, out));
        }
        Type::List(t) | Type::Server(t) => structs_in(t, out),
        Type::Map(k, v) => {
            structs_in(k, out);
            structs_in(v, out);
        }
        Type::Tuple(ts) | Type::Union(ts) | Type::Named(_, ts) | Type::Rec(_, ts) | Type::Interface(_, ts) | Type::Native(_, ts) => ts.iter().for_each(|t| structs_in(t, out)),
        Type::Fn(ps, r) => {
            ps.iter().for_each(|t| structs_in(t, out));
            structs_in(r, out);
        }
        _ => {}
    }
}

/// A compile error at the prompt, rendered as in a file but without the
/// file's path.
fn render(message: &str, text: &str, line: usize, col: usize) -> String {
    let line_text = text.lines().nth(line.saturating_sub(1)).unwrap_or("");
    let gutter = line.to_string();
    let pad = " ".repeat(gutter.len());
    let caret = " ".repeat(col.saturating_sub(1));
    format!("error: {message}\n{pad} |\n{gutter} | {line_text}\n{pad} | {caret}^\n")
}

/// The words the prompt says instead of the compiler's, where the
/// compiler's name the generated function.
fn prompt_message(message: &str) -> String {
    if message.contains("receives T` after the return type of `run`") || message.contains("`receive` needs") || message.contains("of `run`: write `receives") {
        return "`self()` and `receive` are not available at the prompt: use them inside `spawn { }`".into();
    }
    plain(message).replace(NEXT, "")
}

/// How a name declared again by an input is written in the generated code,
/// from its `let` on, so the earlier value can be read before it
/// (`let n = n + 1`).
const NEXT: &str = "potion_repl_next_";

/// The input with each of `names` written `NEXT` + name after the `let` or
/// `const` that declares it again (not where it is a field's name, after a
/// `.` or before a `:` in a struct or call, nor in an atom, `#n`).
fn rename_redeclared(text: &str, names: &[String]) -> String {
    use crate::lexer::{Tok, TemplatePart, Token};
    fn flatten<'a>(tokens: &'a [Token], out: &mut Vec<&'a Token>) {
        for t in tokens {
            out.push(t);
            if let Tok::Template(parts) = &t.tok {
                for p in parts {
                    if let TemplatePart::Code(code) = p {
                        flatten(code, out);
                    }
                }
            }
        }
    }
    let Ok(tokens) = crate::lexer::lex(text) else { return text.to_string() };
    let mut all = Vec::new();
    flatten(&tokens, &mut all);
    let mut at: Vec<(usize, usize, &str)> = Vec::new();
    for name in names {
        let ident = |t: &Token| matches!(&t.tok, Tok::Ident(n) if n == name);
        let Some(start) = (1..all.len()).find(|&i| ident(all[i]) && matches!(all[i - 1].tok, Tok::Let | Tok::Const)) else { continue };
        at.push((all[start].span.line, all[start].span.col, name.as_str()));
        // Its value still reads the old one: the new name starts after the
        // statement.
        let mut depth = 0i32;
        let mut end = start;
        while end < all.len() {
            match all[end].tok {
                Tok::LParen | Tok::LBracket | Tok::LBrace => depth += 1,
                Tok::RParen | Tok::RBracket | Tok::RBrace => depth -= 1,
                Tok::Semi if depth == 0 => break,
                _ => {}
            }
            end += 1;
        }
        for i in end..all.len() {
            let before = &all[i - 1].tok;
            let named = all.get(i + 1).is_some_and(|n| n.tok == Tok::Colon) && matches!(before, Tok::LParen | Tok::Comma | Tok::LBrace);
            let field = *before == Tok::Dot || named;
            if ident(all[i]) && !field {
                at.push((all[i].span.line, all[i].span.col, name.as_str()));
            }
        }
    }
    // From the end, so the places before stay where they are.
    at.sort();
    let lines: Vec<usize> = std::iter::once(0).chain(text.match_indices('\n').map(|(i, _)| i + 1)).collect();
    let mut out = text.to_string();
    for (line, col, name) in at.into_iter().rev() {
        let Some(&start) = lines.get(line - 1) else { continue };
        let offset = start + text[start..].chars().take(col - 1).map(char::len_utf8).sum::<usize>();
        if out[offset..].starts_with(name) {
            out.insert_str(offset, NEXT);
        }
    }
    out
}

/// A text without the names of the prompt's generated modules
/// (`PotionRepl7.Tree` is the prompt's `Tree`).
pub fn plain(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(at) = rest.find("PotionRepl") {
        let after = &rest[at + "PotionRepl".len()..];
        let digits = after.chars().take_while(char::is_ascii_digit).count();
        if digits > 0 && after[digits..].starts_with('.') {
            out.push_str(&rest[..at]);
            rest = &after[digits + 1..];
        } else {
            out.push_str(&rest[..at + "PotionRepl".len()]);
            rest = after;
        }
    }
    out.push_str(rest);
    out
}

/// One part of a generated file: a text the person wrote, from `line`.
struct Part {
    line: usize,
    text: String,
}

/// A generated file and the parts in it.
struct Generated {
    path: PathBuf,
    text: String,
    parts: Vec<Part>,
}

impl Generated {
    fn new(path: PathBuf) -> Generated {
        Generated { path, text: String::new(), parts: Vec::new() }
    }

    fn lines(&self) -> usize {
        self.text.matches('\n').count()
    }

    /// Generated text.
    fn push(&mut self, s: &str) {
        self.text.push_str(s);
        if !s.ends_with('\n') {
            self.text.push('\n');
        }
    }

    /// The person's text.
    fn part(&mut self, s: &str) {
        self.parts.push(Part { line: self.lines() + 1, text: s.to_string() });
        self.push(s);
    }
}

/// Whether an input is unfinished: an open bracket, or a string not closed.
pub fn unfinished(text: &str) -> bool {
    match crate::lexer::lex(text) {
        Ok(tokens) => {
            let mut depth = 0i64;
            for t in &tokens {
                match t.tok {
                    crate::lexer::Tok::LParen | crate::lexer::Tok::LBrace | crate::lexer::Tok::LBracket => depth += 1,
                    crate::lexer::Tok::RParen | crate::lexer::Tok::RBrace | crate::lexer::Tok::RBracket => depth -= 1,
                    _ => {}
                }
            }
            depth > 0
        }
        Err(e) => e.message.contains("unterminated") || e.message.contains("not closed"),
    }
}

/// The first words of a declaration, and where it goes.
fn declaration(text: &str) -> Option<Place> {
    let words: Vec<&str> = text.split_whitespace().take(3).collect();
    let mut i = 0;
    while words.get(i).is_some_and(|w| matches!(*w, "export" | "pure" | "inline" | "portable" | "partial")) {
        i += 1;
    }
    match words.get(i).map(|w| w.trim_end_matches('{')) {
        Some("function") | Some("type") => Some(Place::Inside),
        // `pattern` is a word only before a name: `pattern Pt(...) -> ...;`.
        Some("pattern") if words.get(i + 1).is_some_and(|w| w.starts_with(|c: char| c.is_ascii_uppercase())) => Some(Place::Inside),
        Some("struct") | Some("module") | Some("server") | Some("supervisor") | Some("interface") => Some(Place::File),
        // `extern server Db(...)` is a declaration; other `extern` blocks go on top.
        Some("extern") if words.get(i + 1) == Some(&"server") => Some(Place::File),
        Some("use") | Some("extern") => Some(Place::Top),
        Some("namespace") => Some(Place::Top),
        _ => None,
    }
}

/// The type of a value as repl.erl's `show/3` takes it; the structs it
/// meets go into `structs`.
fn shape(ty: &Type, known: &HashMap<String, Vec<(String, Type)>>, structs: &mut BTreeMap<String, String>) -> String {
    match ty {
        Type::Int | Type::Int64 => "int".into(),
        Type::Float => "float".into(),
        Type::Bool => "bool".into(),
        Type::Atom => "atom".into(),
        Type::String => "string".into(),
        Type::Bytes => "bytes".into(),
        Type::List(t) => format!("{{list, {}}}", shape(t, known, structs)),
        Type::Tuple(ts) => format!("{{tuple, [{}]}}", ts.iter().map(|t| shape(t, known, structs)).collect::<Vec<_>>().join(", ")),
        Type::Map(k, v) => format!("{{map, {}, {}}}", shape(k, known, structs), shape(v, known, structs)),
        Type::AtomLit(a) => format!("{{lit, {}}}", crate::codegen::atom(a)),
        Type::Union(ts) => format!("{{union, [{}]}}", ts.iter().map(|t| shape(t, known, structs)).collect::<Vec<_>>().join(", ")),
        Type::Fn(..) => "function".into(),
        t if t.is_kind("pid") => "pid".into(),
        Type::Server(_) => "server".into(),
        Type::Struct(name, _) => {
            let atom = crate::codegen::atom(&crate::codegen::struct_atom(name));
            if !structs.contains_key(&atom) {
                if let Some(fields) = known.get(name) {
                    structs.insert(atom.clone(), String::new());
                    let fields: Vec<String> =
                        fields.iter().map(|(f, t)| format!("{{{}, {}}}", crate::codegen::atom(f), shape(t, known, structs))).collect();
                    structs.insert(atom.clone(), format!("{{{}, [{}]}}", erl_string(name), fields.join(", ")));
                }
            }
            format!("{{struct, {atom}}}")
        }
        _ => "any".into(),
    }
}

/// An Erlang string literal (a list), as `io:read/2` reads it.
pub fn erl_string(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' | '\\' => {
                out.push('\\');
                out.push(c);
            }
            '\n' => out.push_str("\\n"),
            _ => out.push(c),
        }
    }
    out.push('"');
    out
}

impl Session {
    /// A session in `project`, or outside one with the given files.
    pub fn new(project: Option<crate::project::Project>, files: &[PathBuf], search: &[PathBuf], work: &Path) -> Result<Session, String> {
        let rust = match &project {
            Some(p) => p.rust_setup()?,
            None => crate::RustSetup::default(),
        };
        let mut sources = Vec::new();
        for f in files {
            let text = std::fs::read_to_string(f).map_err(|e| format!("{}: {e}", f.display()))?;
            sources.push((f.clone(), text));
        }
        std::fs::create_dir_all(work).map_err(|e| format!("{}: {e}", work.display()))?;
        Ok(Session {
            project,
            files: sources,
            search: search.to_vec(),
            rust,
            vars: Vec::new(),
            decls: Vec::new(),
            count: 0,
            work: work.to_path_buf(),
            loaded: HashMap::new(),
            structs: HashMap::new(),
            native: (false, false),
        })
    }

    /// The given files again, after `/reload`.
    pub fn reread(&mut self) {
        for (path, text) in &mut self.files {
            if let Ok(t) = std::fs::read_to_string(&*path) {
                *text = t;
            }
        }
    }

    pub fn project(&self) -> Option<&crate::project::Project> {
        self.project.as_ref()
    }

    pub fn set_project(&mut self, project: crate::project::Project) {
        self.project = Some(project);
    }

    fn module_name(&self) -> String {
        format!("PotionRepl{}", self.count)
    }

    /// The prompt's files: one per declaration of its own, and the module
    /// of this input around `body` (`params`: their types, set apart).
    fn generate(&self, decls: &[Decl], body: Option<(&str, &[Var], &str)>) -> Vec<Generated> {
        let module = self.module_name();
        let tops: Vec<&Decl> = decls.iter().filter(|d| d.place == Place::Top).collect();
        let mut files = Vec::new();
        for d in decls.iter().filter(|d| d.place == Place::File) {
            let mut g = Generated::new(PathBuf::from(PROMPT_DIR).join(format!("{}.potion", d.key.replace(' ', "_"))));
            for t in &tops {
                g.part(&t.text);
            }
            g.part(&d.text);
            files.push(g);
        }
        let mut g = Generated::new(PathBuf::from(PROMPT_DIR).join(format!("{module}.potion")));
        for t in &tops {
            g.part(&t.text);
        }
        g.push(&format!("module {module} {{"));
        for d in decls.iter().filter(|d| d.place == Place::Inside) {
            g.part(&d.text);
        }
        let (text, vars, tail) = body.unwrap_or(("", &[], "return (#ok,);"));
        let params: Vec<String> = (0..vars.len()).map(|i| format!("p{i}: int")).collect();
        g.push(&format!("    export function run({}): atom {{", params.join(", ")));
        for (i, v) in vars.iter().enumerate() {
            g.push(&format!("        {} {} = p{i};", if v.constant { "const" } else { "let" }, v.name));
        }
        if !text.is_empty() {
            g.part(text);
        }
        g.push(tail);
        g.push("    }\n}");
        files.push(g);
        files
    }

    fn options(&self, prompt: PromptTypes, extra: Vec<(PathBuf, String)>, keep_ast: bool) -> Options {
        Options {
            no_nif: self.native.0,
            beam_fallback: self.native.1,
            rust: self.rust.clone(),
            tests: Tests::Leave,
            keep_ast,
            extra_sources: extra,
            prompt: Some(prompt),
            ..Default::default()
        }
    }

    /// Compiles the generated files with the program.
    fn compile(&self, files: &[Generated], prompt: PromptTypes, keep_ast: bool) -> Result<Vec<CompileOutput>, String> {
        let extra: Vec<(PathBuf, String)> = files.iter().map(|g| (g.path.clone(), g.text.clone())).collect();
        let result = match &self.project {
            Some(p) => crate::compile_project(p, &self.options(prompt, extra, keep_ast)),
            None => {
                let mut sources = self.files.clone();
                sources.extend(extra);
                crate::compile_sources_with(sources, &self.search, &self.options(prompt, Vec::new(), keep_ast))
            }
        };
        let outputs = result.map_err(|e| self.error(files, e))?;
        // Each input runs in a process of its own, so its `self()` is of no
        // use to the next one.
        for o in outputs.iter().filter(|o| files.iter().any(|g| g.path == o.path)) {
            if let Some(w) = o.warnings.iter().find(|w| w.message.starts_with("`self()` is a `pid<void>` here") && w.message.contains("after the return type of `run`")) {
                let error = crate::CompileError::new(w.message.clone(), w.span);
                return Err(self.error(files, FileError { error, path: o.path.clone(), source: o.source.clone() }));
            }
        }
        Ok(outputs)
    }

    /// An error, in the text the person wrote when it is there.
    fn error(&self, files: &[Generated], e: FileError) -> String {
        let message = prompt_message(&e.error.message);
        if let Some(g) = files.iter().find(|g| g.path == e.path) {
            let line = e.error.span.line;
            for p in &g.parts {
                let n = p.text.lines().count().max(1);
                if line >= p.line && line < p.line + n {
                    // Shown as typed: without the names given to variables
                    // declared again.
                    let at = line - p.line + 1;
                    let typed: String = p.text.lines().nth(at - 1).unwrap_or("").chars().take(e.error.span.col.saturating_sub(1)).collect();
                    let col = e.error.span.col - typed.matches(NEXT).count() * NEXT.len() - typed.matches(KEEP).count() * KEEP.len();
                    return render(&message, &p.text.replace(NEXT, "").replace(KEEP, ""), at, col);
                }
            }
            return format!("error: {message}\n");
        }
        let e = FileError { error: crate::CompileError::new(message, e.error.span), ..e };
        e.render()
    }

    fn prompt_types(&self, vars: &[Var], ret: Option<Type>) -> PromptTypes {
        PromptTypes { module: self.module_name(), function: "run".into(), params: vars.iter().map(|v| v.ty.clone()).collect(), ret }
    }

    /// The statements of an input, parsed apart (with `;` added after it
    /// when it ends without one).
    fn statements(text: &str) -> Result<(String, Vec<Stmt>), String> {
        let parse = |t: &str| {
            let wrapped = format!("module X {{\n    function f(): void {{\n{t}\n    }}\n}}\n");
            crate::lexer::lex(&wrapped).and_then(crate::parser::parse).map(|m| m.functions.into_iter().next().map(|f| f.body).unwrap_or_default())
        };
        let trimmed = text.trim_end();
        if !trimmed.ends_with(';') {
            let with = format!("{trimmed};");
            match parse(&with) {
                Ok(stmts) => return Ok((with, stmts)),
                // `c ? a : b` last: its value is kept, so it is used.
                Err(e) if e.message.contains("gives a value, and this one is not used") => {
                    let kept = keeping(&with, &e.span);
                    if let Ok(stmts) = parse(&kept) {
                        if matches!(stmts.last(), Some(Stmt::Let { name, .. }) if name == VALUE) {
                            return Ok((kept, stmts));
                        }
                    }
                }
                Err(_) => {}
            }
        }
        match parse(trimmed) {
            Ok(stmts) => Ok((trimmed.to_string(), stmts)),
            Err(e) => {
                let line = e.span.line.saturating_sub(2).max(1);
                Err(render(&e.message, trimmed, line, e.span.col))
            }
        }
    }

    /// The types of the structs the outputs declare, by name.
    fn struct_fields(outputs: &[CompileOutput]) -> HashMap<String, Vec<(String, Type)>> {
        let mut known = HashMap::new();
        for o in outputs {
            if let Some(m) = &o.ast {
                for m in std::iter::once(&**m).chain(m.structs.iter()) {
                    if let Some(fields) = &m.fields {
                        known.insert(m.name.clone(), fields.iter().map(|f| (f.name.clone(), f.ty.clone())).collect());
                    }
                    // An extern struct shows the fields it lists.
                    for s in m.known_extern_structs() {
                        known.entry(s.name.clone()).or_insert_with(|| s.fields.iter().map(|f| (f.name.clone(), f.ty.clone())).collect());
                    }
                }
            }
        }
        known
    }

    /// The extern structs the outputs know, for `struct_atom` (see
    /// [`crate::codegen::with_extern_structs`]).
    fn extern_structs(outputs: &[CompileOutput]) -> HashMap<String, (String, Vec<crate::ast::StructField>)> {
        outputs.iter().filter_map(|o| o.ast.as_deref()).flat_map(|m| std::iter::once(m).chain(m.structs.iter())).flat_map(crate::codegen::extern_structs_of).collect()
    }

    /// The prompt's modules (and run-time modules) to load from `outputs`.
    fn loads(&mut self, outputs: &[CompileOutput]) -> Result<Vec<(PathBuf, bool)>, String> {
        let mut load = Vec::new();
        for o in outputs {
            let prompt = o.path.starts_with(PROMPT_DIR);
            if !prompt && o.kind != "runtime" {
                continue;
            }
            if prompt && self.loaded.get(&o.module) == Some(&o.forms) {
                continue;
            }
            let path = crate::write_forms(o, &self.work).map_err(|e| format!("error: {}: {e}", self.work.display()))?;
            load.push((path, prompt));
        }
        Ok(load)
    }

    /// What `/type <expr>` says: the type, without running anything.
    pub fn type_of(&mut self, text: &str) -> Result<Type, String> {
        let (text, stmts) = Self::statements(text)?;
        match stmts.last() {
            Some(Stmt::Expr { .. }) if stmts.len() == 1 => {}
            Some(Stmt::Let { name, .. }) if stmts.len() == 1 && name == VALUE => {}
            _ => return Err("error: `/type` takes an expression\n".into()),
        }
        self.count += 1;
        let (ty, _) = self.check(&text, &stmts, &[])?;
        Ok(ty.unwrap_or(Type::Void))
    }

    /// The first compilation of an input: the type of its last expression
    /// and of each of `new` (names it binds).
    fn check(&self, text: &str, stmts: &[Stmt], new: &[String]) -> Result<(Option<Type>, Vec<Type>), String> {
        // The last expression kept in a `const`, so one that must be used
        // is.
        match stmts.last() {
            // Not every expression can be kept (`void`, a `for` written as
            // a statement): then the input is checked as it is.
            Some(Stmt::Expr { span, .. }) => {
                if let Ok(checked) = self.check_as(&keeping(text, span), None, new) {
                    return Ok(checked);
                }
            }
            Some(Stmt::Let { name, .. }) if name == VALUE => return self.check_as(text, None, new),
            _ => {}
        }
        self.check_as(text, stmts.last(), new)
    }

    /// `check` of the text as it is: `last` is its last statement when that
    /// is an expression left as it is.
    fn check_as(&self, text: &str, last: Option<&Stmt>, new: &[String]) -> Result<(Option<Type>, Vec<Type>), String> {
        let mut tail = String::new();
        for (i, n) in new.iter().enumerate() {
            tail.push_str(&format!("        const potion_repl_keep{i} = {n};\n"));
        }
        tail.push_str("        return #ok;");
        let files = self.generate(&self.decls, Some((text, &self.vars, &tail)));
        let outputs = self.compile(&files, self.prompt_types(&self.vars, None), true)?;
        let module = self.module_name();
        let run = outputs
            .iter()
            .find(|o| o.module == module)
            .and_then(|o| o.ast.as_ref())
            .and_then(|m| m.functions.iter().find(|f| f.name == "run").cloned())
            .ok_or("error: the prompt's module was not compiled\n")?;
        let body_line = files.last().unwrap().parts.last().map(|p| p.line).unwrap_or(0);
        // The last statement, where it is in the generated file.
        let value = match last {
            Some(Stmt::Expr { span, .. }) => {
                let at = (body_line + span.line - 3, span.col);
                run.body.iter().find_map(|s| match s {
                    Stmt::Expr { expr, span } if (span.line, span.col) == at => expr.ty.clone(),
                    _ => None,
                })
            }
            Some(_) => None,
            None => run.body.iter().find_map(|s| match s {
                Stmt::Let { name, value, ty, .. } if name == VALUE => ty.clone().or_else(|| value.ty.clone()),
                _ => None,
            }),
        };
        let value = value.filter(|t| *t != Type::Void);
        let mut types = Vec::new();
        for i in 0..new.len() {
            let name = format!("potion_repl_keep{i}");
            let ty = run.body.iter().find_map(|s| match s {
                Stmt::Let { name: n, value, ty, .. } if *n == name => ty.clone().or_else(|| value.ty.clone()),
                _ => None,
            });
            types.push(ty.ok_or_else(|| format!("error: the type of `{}` is unknown\n", new[i]))?);
        }
        Ok((value, types))
    }

    /// The names the statements bind at the top, and whether each is a
    /// `const`; an error for `return` and `assert`.
    fn bound(text: &str, stmts: &[Stmt]) -> Result<(Vec<String>, Vec<bool>), String> {
        let mut new: Vec<String> = Vec::new();
        let mut constant: Vec<bool> = Vec::new();
        for s in stmts {
            let names: Vec<(String, bool)> = match s {
                Stmt::Let { name, .. } if name == VALUE => Vec::new(),
                Stmt::Let { name, constant, .. } => vec![(name.clone(), *constant)],
                Stmt::LetPattern { pattern, constant, .. } => pattern.names().into_iter().map(|(n, _)| (n.to_string(), *constant)).collect(),
                Stmt::Return { span, .. } => return Err(render("`return` has no function to leave at the prompt", text, span.line - 2, span.col)),
                Stmt::Assert { span, .. } => return Err(render("`assert` is for tests, not the prompt", text, span.line - 2, span.col)),
                _ => Vec::new(),
            };
            for (n, c) in names {
                if let Some(i) = new.iter().position(|x| *x == n) {
                    new.remove(i);
                    constant.remove(i);
                }
                new.push(n);
                constant.push(c);
            }
        }
        Ok((new, constant))
    }

    /// An input: what the VM must do for it, or the error.
    pub fn input(&mut self, text: &str) -> Result<Plan, String> {
        self.count += 1;
        if let Some(place) = declaration(text) {
            return self.declare(text, place);
        }
        let (mut text, mut stmts) = Self::statements(text)?;
        let (mut new, mut constant) = Self::bound(&text, &stmts)?;
        // `let n` again: from there on the new `n` has a name of its own, so
        // the old one can still be read before it.
        let again: Vec<String> = new.iter().filter(|n| self.vars.iter().any(|v| &v.name == *n)).cloned().collect();
        if !again.is_empty() {
            let renamed = rename_redeclared(&text, &again);
            if renamed != text {
                (text, stmts) = Self::statements(&renamed)?;
                (new, constant) = Self::bound(&text, &stmts)?;
            }
        }
        // A `let n` again: the new `n` replaces the old one.
        let old: Vec<Var> = self.vars.iter().filter(|v| !new.contains(&v.name)).cloned().collect();
        let saved = std::mem::replace(&mut self.vars, old.clone());
        let checked = self.check(&text, &stmts, &new);
        self.vars = saved;
        let (mut value, types) = checked?;
        // A `let` or `const` last: its value is shown.
        let mut shown_name = None;
        if let (None, Some(Stmt::Let { name, .. })) = (&value, stmts.last()) {
            if let Some(i) = new.iter().position(|n| n == name) {
                value = Some(types[i].clone());
                shown_name = Some(name.clone());
            }
        }
        // The second compilation: the value and the variables returned.
        let mut body = text.clone();
        if value.is_some() && shown_name.is_none() {
            if let Some(Stmt::Expr { span, .. }) = stmts.last() {
                body = keeping(&text, span);
            }
        }
        // The variables after the input, each with its name in the code.
        let shown = |n: &str| n.strip_prefix(NEXT).unwrap_or(n).to_string();
        let mut after: Vec<(Var, String)> =
            old.iter().filter(|v| !new.iter().any(|n| shown(n) == v.name)).map(|v| (v.clone(), v.name.clone())).collect();
        for ((n, c), t) in new.iter().zip(&constant).zip(&types) {
            after.push((Var { name: shown(n), ty: t.clone(), constant: *c }, n.clone()));
        }
        let mut returned = vec!["(#ok".to_string()];
        let mut ret = vec![Type::AtomLit("ok".into())];
        if let Some(v) = &value {
            returned.push(shown_name.clone().unwrap_or_else(|| VALUE.into()));
            ret.push(v.clone());
        }
        for (v, code) in &after {
            returned.push(code.clone());
            ret.push(v.ty.clone());
        }
        let vars: Vec<Var> = after.into_iter().map(|(v, _)| v).collect();
        let tail = format!("        return {}{});", returned.join(", "), if returned.len() == 1 { "," } else { "" });
        let files = self.generate(&self.decls, Some((&body, &old, &tail)));
        let outputs = self.compile(&files, self.prompt_types(&old, Some(Type::Tuple(ret))), true)?;
        let load = self.loads(&outputs)?;
        let known = Self::struct_fields(&outputs);
        for (k, v) in &known {
            self.structs.insert(k.clone(), v.clone());
        }
        let mut structs = BTreeMap::new();
        let shown = crate::codegen::with_extern_structs(Self::extern_structs(&outputs), || value.as_ref().map(|t| shape(t, &known, &mut structs)))
            .unwrap_or_else(|| "none".into());
        let structs = format!("#{{{}}}", structs.iter().map(|(k, v)| format!("{k} => {v}")).collect::<Vec<_>>().join(", "));
        let module = self.module_name();
        let run = Run {
            module: crate::codegen::beam_module(&module),
            args: old.iter().map(|v| v.name.clone()).collect(),
            names: vars.iter().map(|v| v.name.clone()).collect(),
            value,
            shape: shown,
            structs,
        };
        self.remember(&outputs);
        Ok(Plan { load, run: Some(run), commit: Commit::Vars(vars) })
    }

    /// The prompt's modules the VM will have once it loads `outputs`'.
    fn remember(&mut self, outputs: &[CompileOutput]) {
        for o in outputs.iter().filter(|o| o.path.starts_with(PROMPT_DIR)) {
            self.loaded.insert(o.module.clone(), o.forms.clone());
        }
    }

    /// A declaration made at the prompt: checked with the others; a second
    /// one of the same name replaces the first.
    fn declare(&mut self, text: &str, place: Place) -> Result<Plan, String> {
        let text = text.trim_end().to_string();
        if text.split_whitespace().take(2).collect::<Vec<_>>() == ["extern", "rust"] {
            return Err(render("`extern rust` is not available at the prompt: put it in a file", &text, 1, 1));
        }
        let first = text.split_whitespace().find(|w| !matches!(*w, "export" | "pure" | "inline" | "portable")).unwrap_or("");
        if first == "partial" {
            return Err(render("`partial` declarations are for files: declare it whole at the prompt", &text, 1, 1));
        }
        if first == "namespace" {
            return Err(render("`namespace` is for files: the prompt's declarations have none", &text, 1, 1));
        }
        let mut takes = 0..=0;
        let key = match place {
            Place::Top => text.split(['{', ';']).next().unwrap_or("").split_whitespace().collect::<Vec<_>>().join(" "),
            Place::Inside => {
                let wrapped = format!("module X {{\n{text}\n}}\n");
                let m = crate::lexer::lex(&wrapped)
                    .and_then(crate::parser::parse)
                    .map_err(|e| render(&e.message, &text, e.span.line.saturating_sub(1).max(1), e.span.col))?;
                match (m.functions.first(), m.types.first(), m.patterns.first()) {
                    (Some(f), _, _) => format!("function {}", f.name),
                    (None, Some(t), _) => {
                        takes = t.takes();
                        format!("type {}", t.name)
                    }
                    (None, None, Some(p)) => format!("pattern {}/{}", p.name, p.params.len()),
                    _ => return Err(render("expected a function, a type or a pattern", &text, 1, 1)),
                }
            }
            Place::File => {
                let m = crate::lexer::lex(&text).and_then(crate::parser::parse).map_err(|e| render(&e.message, &text, e.span.line, e.span.col))?;
                if !m.structs.is_empty() {
                    return Err(render("one declaration at a time at the prompt", &text, 1, 1));
                }
                m.name.clone()
            }
        };
        let decl = Decl { place, key, takes, text };
        let mut decls: Vec<Decl> = self.decls.iter().filter(|d| !decl.replaces(d)).cloned().collect();
        decls.push(decl.clone());
        let files = self.generate(&decls, None);
        let outputs = self.compile(&files, self.prompt_types(&[], Some(Type::Tuple(vec![Type::AtomLit("ok".into())]))), false)?;
        let load: Vec<(PathBuf, bool)> = self.loads(&outputs)?.into_iter().filter(|(p, _)| !p.to_string_lossy().contains(&self.module_name())).collect();
        self.remember(&outputs);
        Ok(Plan { load, run: None, commit: Commit::Decl(decl) })
    }

    /// The VM did what `plan` asked: the session takes it in.
    pub fn commit(&mut self, plan: Plan) {
        match plan.commit {
            Commit::None => {}
            Commit::Vars(vars) => self.vars = vars,
            Commit::Decl(decl) => {
                self.decls.retain(|d| !decl.replaces(d));
                self.decls.push(decl);
            }
        }
    }

    /// The VM could not do it: the prompt's modules it was to load are not
    /// there.
    pub fn forget_loads(&mut self, plan: &Plan) {
        for (path, _) in &plan.load {
            if let Some(stem) = path.file_stem() {
                let beam = stem.to_string_lossy().to_string();
                self.loaded.retain(|m, _| crate::codegen::beam_module(m) != beam);
            }
        }
    }

    /// After `/reload`: the declarations and variables that no longer
    /// compile are dropped, each with a message.
    pub fn recheck(&mut self) -> Vec<String> {
        let mut said = Vec::new();
        self.loaded.clear();
        // Declarations, one at a time from the newest.
        loop {
            self.count += 1;
            let files = self.generate(&self.decls, None);
            match self.compile(&files, self.prompt_types(&[], Some(Type::Tuple(vec![Type::AtomLit("ok".into())]))), false) {
                Ok(_) => break,
                Err(e) => match self.decls.pop() {
                    Some(d) => said.push(format!("dropped `{}`, which no longer compiles:\n{e}", d.key)),
                    None => break,
                },
            }
        }
        // Variables whose structs changed, or whose type no longer compiles.
        self.count += 1;
        let files = self.generate(&self.decls, None);
        let now = self
            .compile(&files, self.prompt_types(&[], Some(Type::Tuple(vec![Type::AtomLit("ok".into())]))), true)
            .map(|o| Self::struct_fields(&o))
            .unwrap_or_default();
        let mut keep = Vec::new();
        for v in std::mem::take(&mut self.vars) {
            let mut named = Vec::new();
            structs_in(&v.ty, &mut named);
            if let Some(s) = named.iter().find(|s| self.structs.get(*s).is_some_and(|before| now.get(*s) != Some(before))) {
                said.push(format!("dropped `{}`: struct `{s}` changed", v.name));
                continue;
            }
            self.count += 1;
            let files = self.generate(&self.decls, Some(("", std::slice::from_ref(&v), "        return (#ok,);")));
            match self.compile(&files, self.prompt_types(std::slice::from_ref(&v), Some(Type::Tuple(vec![Type::AtomLit("ok".into())]))), false) {
                Ok(_) => keep.push(v),
                Err(_) => said.push(format!("dropped `{}`: its type `{}` changed", v.name, v.ty)),
            }
        }
        self.vars = keep;
        self.structs = now;
        said
    }
}

/// Everything the prompt needs from the build `potion repl` made first.
pub struct Setup {
    pub erl: String,
    /// Where the build is (and the prompt's own files go, under `.repl`).
    pub out_dir: PathBuf,
    /// This prompt's own folder, removed when it ends.
    pub own: PathBuf,
    pub dep_paths: Vec<PathBuf>,
    /// `-config <sys.config>`, or nothing.
    pub boot: Vec<String>,
    pub env_vars: Vec<(String, String)>,
    /// Erlang code run first: starts the `[application]` (empty for none).
    pub start: String,
    /// The options of the build, for `/reload`.
    pub options: Options,
    pub session: Session,
}

/// What `/help` shows.
const HELP: &str = "\
Type Potion: an expression shows its value and type; `let`, `const`,
assignments, `if`, `for` and the other statements run; `function`, `type`,
`struct`, `module`, `server`, `supervisor`, `interface`, `use` and `extern`
declare (a second declaration of a name replaces the first). An input with
an open bracket goes on at the `...>` line; its last `;` may be left out.

  /type <expr>   the type of an expression, without running it
  /reload        compile the changed files and load them (servers keep
                 their state)
  /help          this text
  /quit          leave (or Ctrl-D)

Ctrl-C stops the running input (or drops the one being typed).
";

/// The longest value shown whole.
const LONGEST: usize = 2000;

enum FromVm {
    Answer(serde_json::Value),
    Gone,
}

/// The VM: its standard input, and its answers.
struct Vm {
    child: std::process::Child,
    stdin: std::sync::Arc<std::sync::Mutex<std::process::ChildStdin>>,
    answers: std::sync::mpsc::Receiver<FromVm>,
    running: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl Drop for Vm {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

type Printer = std::sync::Arc<std::sync::Mutex<Box<dyn FnMut(String) + Send>>>;

impl Vm {
    fn send(&self, line: &str) -> Result<(), String> {
        use std::io::Write;
        let mut stdin = self.stdin.lock().unwrap();
        stdin.write_all(line.as_bytes()).and_then(|_| stdin.write_all(b"\n")).and_then(|_| stdin.flush()).map_err(|_| "error: the Erlang VM stopped".to_string())
    }

    /// Sends a request and waits for its answer.
    fn ask(&self, request: &str) -> Result<serde_json::Value, String> {
        self.send(request)?;
        match self.answers.recv() {
            Ok(FromVm::Answer(v)) => Ok(v),
            _ => Err("error: the Erlang VM stopped".into()),
        }
    }
}

fn start_vm(setup: &Setup, printer: Printer) -> Result<Vm, String> {
    use std::io::BufRead;
    use std::os::unix::process::CommandExt;
    let helper = setup.own.join("helper");
    std::fs::create_dir_all(&helper).map_err(|e| format!("error: {}: {e}", helper.display()))?;
    // Its answers name errors as `try` does; the watcher converts states.
    let tools = [("Potion.repl@", FORMS), (crate::watch::MODULE, crate::watch::FORMS)];
    crate::write_runtime_modules(&["monitor@", "migrate@"], &tools, &helper, &helper)?;
    let mut child = std::process::Command::new(&setup.erl)
        .args(["-noshell", "+pc", "unicode", "-kernel", "standard_io_encoding", "unicode", "-pa"])
        .arg(&setup.out_dir)
        .arg("-pa")
        .arg(&helper)
        .args(setup.dep_paths.iter().flat_map(|p| [std::ffi::OsStr::new("-pa"), p.as_os_str()]))
        .args(&setup.boot)
        .args(["-eval", &format!("{}'Potion.repl@':main().", setup.start)])
        .envs(setup.env_vars.iter().map(|(k, v)| (k, v)))
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        // Ctrl-C is for `potion`, which tells the VM what to stop.
        .process_group(0)
        .spawn()
        .map_err(|e| format!("error: could not run `{}`: {e}", setup.erl))?;
    let stdin = std::sync::Arc::new(std::sync::Mutex::new(child.stdin.take().unwrap()));
    let stdout = child.stdout.take().unwrap();
    let (tx, answers) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for line in std::io::BufReader::new(stdout).lines() {
            let Ok(line) = line else { break };
            // An answer starts with a 31 byte, maybe after what the code
            // printed without a line break.
            let Some((printed, json)) = line.split_once('\u{1f}') else {
                (printer.lock().unwrap())(line);
                continue;
            };
            if !printed.is_empty() {
                (printer.lock().unwrap())(printed.to_string());
            }
            let Ok(value) = serde_json::from_str::<serde_json::Value>(json) else {
                (printer.lock().unwrap())(json.to_string());
                continue;
            };
            if let Some(event) = value.get("event").and_then(|v| v.as_str()) {
                (printer.lock().unwrap())(event.to_string());
                continue;
            }
            if tx.send(FromVm::Answer(value)).is_err() {
                break;
            }
        }
        let _ = tx.send(FromVm::Gone);
    });
    let vm = Vm { child, stdin, answers, running: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)) };
    match vm.answers.recv() {
        Ok(FromVm::Answer(v)) if v.get("ready").is_some() => Ok(vm),
        _ => Err("error: the Erlang VM did not start the prompt".into()),
    }
}

/// Where the prompt keeps what was typed: `POTION_HISTORY`, or
/// `~/.potion_history`.
fn history_file() -> Option<PathBuf> {
    match std::env::var_os("POTION_HISTORY") {
        Some(p) if p.is_empty() => None,
        Some(p) => Some(PathBuf::from(p)),
        None => std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".potion_history")),
    }
}

/// The input lines: from the terminal, with editing and history, or plain
/// lines from a pipe or file.
enum Input {
    Terminal(Box<rustyline::DefaultEditor>, Option<PathBuf>),
    Lines(std::io::Lines<std::io::StdinLock<'static>>),
}

enum Line {
    Text(String),
    /// Ctrl-C while typing.
    Dropped,
    End,
}

impl Input {
    fn read(&mut self, prompt: &str) -> Line {
        match self {
            Input::Terminal(editor, _) => match editor.readline(prompt) {
                Ok(l) => Line::Text(l),
                Err(rustyline::error::ReadlineError::Interrupted) => Line::Dropped,
                Err(_) => Line::End,
            },
            Input::Lines(lines) => match lines.next() {
                Some(Ok(l)) => Line::Text(l),
                _ => Line::End,
            },
        }
    }

    fn remember(&mut self, text: &str) {
        if let Input::Terminal(editor, file) = self {
            let _ = editor.add_history_entry(text);
            if let Some(f) = file {
                let _ = editor.save_history(f);
            }
        }
    }
}

/// Runs the prompt until `/quit`, Ctrl-D or the end of the input.
pub fn run(mut setup: Setup) -> Result<(), String> {
    use std::io::IsTerminal;
    let terminal = std::io::stdin().is_terminal() && std::io::stdout().is_terminal();
    let mut input = if terminal {
        let mut editor = rustyline::DefaultEditor::new().map_err(|e| format!("error: {e}"))?;
        let file = history_file();
        if let Some(f) = &file {
            let _ = editor.load_history(f);
        }
        Input::Terminal(Box::new(editor), file)
    } else {
        Input::Lines(std::io::stdin().lines())
    };
    // What the VM's code prints, also between inputs.
    let printer: Printer = match &mut input {
        Input::Terminal(editor, _) => match editor.create_external_printer() {
            Ok(mut p) => {
                use rustyline::ExternalPrinter;
                std::sync::Arc::new(std::sync::Mutex::new(Box::new(move |s: String| {
                    let _ = p.print(format!("{s}\n"));
                })))
            }
            Err(_) => std::sync::Arc::new(std::sync::Mutex::new(Box::new(|s: String| println!("{s}")))),
        },
        Input::Lines(_) => std::sync::Arc::new(std::sync::Mutex::new(Box::new(|s: String| println!("{s}")))),
    };
    let vm = start_vm(&setup, printer)?;
    // Ctrl-C while an input runs: only it stops.
    {
        let stdin = vm.stdin.clone();
        let running = vm.running.clone();
        let _ = ctrlc::set_handler(move || {
            if running.load(std::sync::atomic::Ordering::SeqCst) {
                use std::io::Write;
                let mut s = stdin.lock().unwrap();
                let _ = s.write_all(b"interrupt.\n").and_then(|_| s.flush());
            }
        });
    }
    let dim = |s: &str| if terminal { format!("\x1b[2m{s}\x1b[0m") } else { s.to_string() };
    loop {
        let mut text = match input.read("potion> ") {
            Line::Text(t) => t,
            Line::Dropped => continue,
            Line::End => break,
        };
        // An open bracket: the input goes on.
        let mut dropped = false;
        while unfinished(&text) {
            match input.read("...> ") {
                Line::Text(t) => {
                    text.push('\n');
                    text.push_str(&t);
                }
                Line::Dropped => {
                    dropped = true;
                    break;
                }
                Line::End => break,
            }
        }
        if dropped || text.trim().is_empty() {
            continue;
        }
        input.remember(&text);
        let trimmed = text.trim();
        // Only comments: nothing to do.
        if trimmed.lines().all(|l| l.trim().is_empty() || l.trim_start().starts_with("//")) {
            continue;
        }
        if let Some(command) = trimmed.strip_prefix('/') {
            let (name, rest) = command.split_once(char::is_whitespace).unwrap_or((command, ""));
            match name {
                "quit" | "q" => break,
                "help" | "h" => print!("{HELP}"),
                "type" | "t" if !rest.trim().is_empty() => match setup.session.type_of(rest) {
                    Ok(t) => println!("{}", dim(&plain(&crate::builtin::short_names(&t.to_string())))),
                    Err(e) => eprint!("{e}"),
                },
                "type" | "t" => eprintln!("error: `/type` takes an expression: `/type List.map`"),
                "reload" | "r" => reload(&mut setup, &vm),
                _ => eprintln!("error: unknown command `/{name}` (see `/help`)"),
            }
            continue;
        }
        let plan = match setup.session.input(trimmed) {
            Ok(p) => p,
            Err(e) => {
                eprint!("{e}");
                continue;
            }
        };
        if !plan.load.is_empty() {
            let files: Vec<String> =
                plan.load.iter().map(|(f, always)| format!("{{{}, {}}}", erl_string(&f.to_string_lossy()), if *always { "always" } else { "missing" })).collect();
            let answer = vm.ask(&format!("{{load, [{}]}}.", files.join(", ")))?;
            if let Some(text) = answer.get("text").and_then(|v| v.as_str()) {
                eprintln!("error: {text}");
                setup.session.forget_loads(&plan);
                continue;
            }
        }
        let Some(run) = &plan.run else {
            setup.session.commit(plan);
            continue;
        };
        let atoms = |names: &[String]| names.iter().map(|n| crate::codegen::atom(n)).collect::<Vec<_>>().join(", ");
        let request = format!(
            "{{run, {}, [{}], [{}], {}, {}}}.",
            crate::codegen::atom(&run.module),
            atoms(&run.args),
            atoms(&run.names),
            run.shape,
            run.structs
        );
        vm.running.store(true, std::sync::atomic::Ordering::SeqCst);
        let answer = vm.ask(&request);
        vm.running.store(false, std::sync::atomic::Ordering::SeqCst);
        let answer = answer?;
        if answer.get("interrupted").is_some() {
            eprintln!("interrupted");
            continue;
        }
        if let Some(class) = answer.get("error").and_then(|v| v.as_str()) {
            let text = answer.get("text").and_then(|v| v.as_str()).unwrap_or_default();
            eprintln!("{class}: {text}");
            continue;
        }
        if let (Some(value), Some(ty)) = (answer.get("value").and_then(|v| v.as_str()), &run.value) {
            let shown = if value.chars().count() > LONGEST { format!("{}...", value.chars().take(LONGEST).collect::<String>()) } else { value.to_string() };
            println!("{shown} {}", dim(&format!(": {}", plain(&crate::builtin::short_names(&ty.to_string())))));
        }
        setup.session.commit(plan);
    }
    let _ = vm.send("quit.");
    Ok(())
}

/// `/reload`: the changed files, compiled and loaded as `potion start
/// --watch` does; then the prompt's declarations and variables are checked
/// again.
fn reload(setup: &mut Setup, vm: &Vm) {
    let (outputs, from, to) = match setup.session.project() {
        Some(before) => {
            let now = match crate::project::Project::find(&before.root) {
                Some(Ok(p)) => p,
                Some(Err(e)) => {
                    eprintln!("error: {e}\nthe running code is unchanged");
                    return;
                }
                None => return,
            };
            if let Some(what) = crate::watch::needs_restart(before, &now) {
                eprintln!("{} changed {what}: leave and run `potion repl` again to use it", crate::project::FILE);
                return;
            }
            let (from, to) = (crate::watch::version(before), crate::watch::version(&now));
            let options = Options { version: Some(now.version.clone()), ..setup.options.clone() };
            match crate::compile_project(&now, &options) {
                Ok(o) => {
                    setup.session.set_project(now);
                    (o, from, to)
                }
                Err(e) => {
                    eprint!("{}", e.render());
                    eprintln!("the running code is unchanged");
                    return;
                }
            }
        }
        None => {
            setup.session.reread();
            let files: Vec<PathBuf> = setup.session.files.iter().map(|(p, _)| p.clone()).collect();
            match crate::compile_files_with(&files, &setup.session.search, &setup.options) {
                Ok(o) => (o, "0.0.0".to_string(), "0.0.0".to_string()),
                Err(e) => {
                    eprint!("{}", e.render());
                    eprintln!("the running code is unchanged");
                    return;
                }
            }
        }
    };
    let stage = setup.own.join("stage");
    let target_dir = setup.out_dir.join("native").join("target");
    if let Err(e) = crate::watch::build_stage(&outputs, &stage, &target_dir, setup.options.no_nif) {
        eprintln!("{e}\nthe running code is unchanged");
        return;
    }
    let changed = match crate::watch::install(&stage, &setup.out_dir, &outputs) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("error: {e}");
            return;
        }
    };
    if !changed.is_empty() {
        match vm.ask(crate::watch::request(&changed, &from, &to).trim_end()) {
            Ok(a) if a.get("error").is_some() => {
                eprintln!("error: {}", a.get("text").and_then(|v| v.as_str()).unwrap_or_default());
                return;
            }
            Err(e) => {
                eprintln!("{e}");
                return;
            }
            _ => {}
        }
    }
    let before: Vec<String> = setup.session.vars.iter().map(|v| v.name.clone()).collect();
    for said in setup.session.recheck() {
        eprintln!("{}", said.trim_end());
    }
    let gone: Vec<String> = before.into_iter().filter(|n| !setup.session.vars.iter().any(|v| &v.name == n)).collect();
    if !gone.is_empty() {
        let atoms: Vec<String> = gone.iter().map(|n| crate::codegen::atom(n)).collect();
        let _ = vm.ask(&format!("{{forget, [{}]}}.", atoms.join(", ")));
    }
    if changed.is_empty() {
        println!("nothing changed");
    }
}
