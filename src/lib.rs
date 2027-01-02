//! Potion compiler library: source text -> Erlang abstract format -> `.beam` (via `erlc`),
//! plus, for pure functions, Rust -> NIF library (via `cargo` + rustler).

pub mod allow;
pub mod arity;
pub mod ast;
pub mod builtin;
pub mod cache;
pub mod codegen;
pub mod comptime;
pub mod config;
pub mod consts;
pub mod deps;
pub mod disk;
pub mod doc;
pub mod dotenv;
pub mod error;
pub mod externs;
pub mod fields;
pub mod foreign;
pub mod html;
pub mod inline;
pub mod kept;
pub mod lexer;
pub mod lock;
pub mod parser;
pub mod partial;
pub mod patterns;
pub mod project;
pub mod provide;
pub mod regex;
pub mod effects;
pub mod embed;
pub mod runner;
pub mod release;
pub mod resolve;
pub mod rustgen;
pub mod rusttypes;
pub mod rustjson;
pub mod sql;
pub mod times;
pub mod typecheck;
pub mod version;
pub mod watch;
pub mod migrate;
pub mod nesting;
pub mod own;
pub mod package;
pub mod repl;

use allow::Kind as Lint;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::rc::Rc;

pub use error::{CompileError, Warning};

/// Compiler options.
#[derive(Debug, Clone, Default)]
pub struct Options {
    /// Also compile every pure function to BEAM code (`f$beam`), used whenever
    /// the native code cannot produce a result (64-bit overflow, deep recursion,
    /// long-running calls, NIF not loaded). Off by default: pure functions then
    /// exist only in Rust and raise the BEAM error themselves.
    pub beam_fallback: bool,
    /// More lib modules (file name, text) next to those of `lib/`, as if they
    /// were in it: their functions are built in (for tests and tools; their
    /// types are not added to the bare names).
    pub extra_lib: Vec<(String, String)>,
    /// No NIF is built (`--no-nif`, `no_nif = true`); implies
    /// `beam_fallback`. Only used to name the setting in errors.
    pub no_nif: bool,
    /// What `extern rust` code may use: crates and the project's `.rs` files.
    pub rust: RustSetup,
    /// potion.toml's `version`, which `migrate` blocks compare with (`None`
    /// outside a project).
    pub version: Option<String>,
    /// What happens to tests (test files, `test` blocks, a project's `test/` folder).
    pub tests: Tests,
    /// Keep each declaration's checked syntax tree in [`CompileOutput::ast`]
    /// (for `potion doc`).
    pub keep_ast: bool,
    /// File names in the generated code are relative to this folder (a
    /// package's, whose code is built elsewhere).
    pub relative_to: Option<PathBuf>,
    /// Compile every lib module, also those nothing calls (`potion_lib`).
    pub all_lib: bool,
    /// More files (path, text) compiled with a project's own (`potion
    /// repl`'s inputs, whose paths start with [`repl::PROMPT_DIR`]).
    pub extra_sources: Vec<(PathBuf, String)>,
    /// The types of a function's parameters and result, set after the
    /// names are resolved (`potion repl`: types the prompt cannot write).
    pub prompt: Option<PromptTypes>,
    /// The `[sql]` schema that `sql"..."` queries are checked against;
    /// without one a `sql"..."` is an error. [`compile_project`] reads the
    /// project's.
    pub sql: Option<sql::Setup>,
    /// Run-time modules of the lib (`"monitor@"`, of `module
    /// "Potion.monitor@"`) kept even when nothing calls them (see
    /// [`runtime_modules`]).
    pub runtime: Vec<String>,
    /// The code runs in the compiler itself (see [`runner`]). With `no_nif`
    /// and `beam_fallback`.
    pub computing: bool,
    /// How long one call that runs while compiling may take, in milliseconds
    /// (`compile_timeout`; `None`: [`runner::LIMIT`]). [`compile_project`]
    /// reads the project's.
    pub compile_timeout: Option<u32>,
    /// Only the constants read from JSON are wanted (see [`embed::found`]).
    pub only_embedded: bool,
    /// Only the answers of these calls are wanted (see [`embed::answered`]).
    pub asked: Vec<ast::Ask>,
    /// Texts that replace those of the project's files on disk.
    pub texts: Vec<(PathBuf, String)>,
    /// What earlier compiles found out about modules is used again.
    /// (`keep_ast` then gives such a module without its functions' bodies.)
    pub cache: Option<cache::Setup>,
}

/// See [`Options::prompt`].
#[derive(Debug, Clone)]
pub struct PromptTypes {
    pub module: String,
    pub function: String,
    pub params: Vec<ast::Type>,
    pub ret: Option<ast::Type>,
}

/// The name of `path` in generated code.
fn shown_path(path: &Path, options: &Options) -> String {
    match options.relative_to.as_ref().and_then(|r| path.strip_prefix(r).ok()) {
        Some(rel) => rel.display().to_string(),
        None => path.display().to_string(),
    }
}

/// What a compilation does with tests.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Tests {
    /// Checked as the rest, left out of the output (`potion check`, editors).
    #[default]
    Check,
    /// Left out, unread (`potion build`, `start`, `release`): an error in a
    /// test file does not stop the build. A function only tests call gets no
    /// warning.
    Leave,
    /// Compiled, to be run (`potion test`): see [`CompileOutput::tests`].
    Run,
}

/// A test of a compiled module: its name, the function that runs it, and
/// where its `test` block is.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct TestInfo {
    pub name: String,
    pub function: String,
    pub path: PathBuf,
    pub line: usize,
    pub col: usize,
}

/// The Rust code a program's pure functions may call through `extern rust`.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct RustSetup {
    /// `[rust-dependencies]`: crate name and its Cargo.toml value (`"0.2"`,
    /// `{ version = "1", features = [...] }`), as TOML text.
    pub dependencies: Vec<(String, String)>,
    /// The project's `.rs` files (`[build] rust = true`): Rust module name
    /// (the file stem) and absolute path.
    pub modules: Vec<(String, PathBuf)>,
    /// The project roots whose `potion.lock` pins the crates' versions (its
    /// Rust section), with the crates each asks for. More than one for a
    /// module that calls Rust code of several packages.
    pub locks: Vec<(PathBuf, Vec<String>)>,
}

impl RustSetup {
    /// One crate's setup, for code of several packages: the crates and `.rs`
    /// files of all of them. An error when two of them are not the same but
    /// have one name.
    fn merged(setups: &[&RustSetup]) -> Result<RustSetup, String> {
        let mut out = RustSetup::default();
        for s in setups {
            for (name, value) in &s.dependencies {
                match out.dependencies.iter().find(|(n, _)| n == name) {
                    Some((_, v)) if v != value => {
                        return Err(format!("the Rust crate `{name}` is `{v}` in the [rust-dependencies] of one package and `{value}` in another's"));
                    }
                    Some(_) => {}
                    None => out.dependencies.push((name.clone(), value.clone())),
                }
            }
            for (name, path) in &s.modules {
                match out.modules.iter().find(|(n, _)| n == name) {
                    Some((_, p)) if p != path => return Err(format!("{} and {} are both Rust module `{name}`", p.display(), path.display())),
                    Some(_) => {}
                    None => out.modules.push((name.clone(), path.clone())),
                }
            }
            out.locks.extend(s.locks.iter().cloned());
        }
        for (name, path) in &out.modules {
            if out.dependencies.iter().any(|(d, _)| d.replace('-', "_") == *name) {
                return Err(format!("{} has the name of the crate `{name}` in another package's [rust-dependencies]", path.display()));
            }
        }
        Ok(out)
    }

    /// Whether `path` (`libm::tgamma`'s module part) starts with a crate or
    /// module the NIF crate has.
    pub fn knows(&self, path: &str) -> bool {
        const BUILTIN: &[&str] = &[
            "std", "core", "alloc", "f32", "f64", "i8", "i16", "i32", "i64", "i128", "isize", "u8", "u16", "u32", "u64", "u128",
            "usize", "bool", "char", "str",
        ];
        let first = path.split("::").next().unwrap_or_default();
        BUILTIN.contains(&first)
            || self.dependencies.iter().any(|(n, _)| n.replace('-', "_") == first)
            || self.modules.iter().any(|(n, _)| n == first)
    }
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct CompileOutput {
    /// The BEAM module name (also the `.beam` file stem).
    pub module: String,
    /// The module as Erlang abstract format (see [`codegen`]), the contents of a `.abstr` file.
    pub forms: String,
    /// Rust source of the NIF library, if the module has pure functions.
    pub rust: Option<String>,
    /// The `extern rust` shims in `rust`, to point rustc errors at the
    /// Potion declarations.
    pub rust_shims: Vec<rustgen::Shim>,
    /// What the NIF crate may use (from `Options::rust`).
    pub rust_setup: RustSetup,
    /// The file the module came from and its text, for rendering `warnings`.
    pub path: PathBuf,
    pub source: String,
    /// Non-fatal findings, such as unused functions (which are left out of `forms` and `rust`).
    pub warnings: Vec<Warning>,
    /// The Elixir bridge module (`Potion.<module>` in Elixir) as abstract
    /// format; written when a project has `elixir = true` (see [`foreign`]).
    pub bridge: String,
    /// The file holds only `extern module` declarations: there is nothing to
    /// compile (`forms` is empty, `module` is the file name).
    pub extern_only: bool,
    /// `module` or `struct`.
    #[serde(deserialize_with = "cache::kind")]
    pub kind: cache::Kind,
    /// The files of a `partial` declaration (see `partial`), with their
    /// text: a warning's `Span::file` picks one. Empty for one file.
    pub parts: Vec<(PathBuf, String)>,
    /// The module of the native functions (`Geometry@nif<hash>`, without
    /// `Potion.`), when the module has pure functions: another output of
    /// kind "native", and the name of the NIF library [`build_nif`] writes.
    pub nif: Option<String>,
    /// With `no_nif`: the `extern rust` functions (`Block.f`) whose Potion
    /// bodies run instead.
    pub bodies: Vec<String>,
    /// With [`Tests::Run`]: the module's tests (exported functions of no
    /// parameters), in the order of their files.
    pub tests: Vec<TestInfo>,
    /// A module of `lib/`, compiled because something calls it.
    pub lib: bool,
    /// The Potion package it comes from, when it is a dependency's.
    pub package: Option<String>,
    /// With [`Options::keep_ast`]: the declaration, checked (a project's own
    /// declarations only).
    pub ast: Option<Box<ast::Module>>,
}

impl CompileOutput {
    /// The warnings formatted for a terminal, each with its source line.
    /// The BEAM module name (`Potion.<module>`), also the `.beam` / `.so` file name.
    pub fn beam(&self) -> String {
        codegen::beam_module(&self.module)
    }

    pub fn render_warnings(&self) -> Vec<String> {
        self.warnings
            .iter()
            .map(|w| match self.parts.get(w.span.file as usize) {
                Some((path, source)) => w.render(&path.display().to_string(), source),
                None => w.render(&self.path.display().to_string(), &self.source),
            })
            .collect()
    }
}

/// A compile error together with the file it happened in.
#[derive(Debug)]
pub struct FileError {
    pub path: PathBuf,
    pub source: String,
    pub error: CompileError,
}

impl FileError {
    pub fn render(&self) -> String {
        self.error.render(&self.path.display().to_string(), &self.source)
    }
}

/// Front end + code generation for a single self-contained module.
pub fn compile_to_forms(source: &str) -> Result<CompileOutput, CompileError> {
    let mut out = compile_sources(vec![(PathBuf::from("<input>"), source.to_string())], &[])
        .map_err(|e| e.error)?;
    Ok(out.remove(0))
}

/// Compiles the given files plus every module they call (found with
/// [`find_module`]), returning one output per module: the given files first, in
/// order, then the discovered dependencies.
pub fn compile_files(files: &[PathBuf], search: &[PathBuf]) -> Result<Vec<CompileOutput>, FileError> {
    compile_files_with(files, search, &Options::default())
}

/// [`compile_files`] with explicit [`Options`].
pub fn compile_files_with(files: &[PathBuf], search: &[PathBuf], options: &Options) -> Result<Vec<CompileOutput>, FileError> {
    let mut sources = Vec::new();
    for path in files {
        let source = std::fs::read_to_string(path).map_err(|e| FileError {
            path: path.clone(),
            source: String::new(),
            error: CompileError::new(format!("cannot read file: {e}"), Default::default()),
        })?;
        sources.push((path.clone(), source));
    }
    compile_sources_with(sources, search, options)
}

/// Like [`compile_files`], with the given files' contents already in memory.
pub fn compile_sources(files: Vec<(PathBuf, String)>, search: &[PathBuf]) -> Result<Vec<CompileOutput>, FileError> {
    compile_sources_with(files, search, &Options::default())
}

/// [`compile_sources`] with explicit [`Options`].
pub fn compile_sources_with(
    files: Vec<(PathBuf, String)>,
    search: &[PathBuf],
    options: &Options,
) -> Result<Vec<CompileOutput>, FileError> {
    compile_units(files, search, options, None, &[])
}

/// Compiles every `.potion` file of a `potion.toml` project. Modules are found
/// by the name they declare, and shared externs are searched in the project's
/// `source` directories only. One output per file, sorted by path.
pub fn compile_project(project: &project::Project, options: &Options) -> Result<Vec<CompileOutput>, FileError> {
    times::step("find and read the files");
    let mut sources = Vec::new();
    // (`test/` is only for tests, also when a source directory holds it.)
    let mut files = project.files();
    files.retain(|p| !project.in_test_dir(p));
    match options.tests {
        Tests::Leave => files.retain(|p| !partial::is_test_file(p)),
        Tests::Check | Tests::Run => files.extend(project.test_files()),
    }
    // The Potion packages it depends on, compiled from their sources.
    let packages = project.packages().map_err(|e| FileError {
        path: project.root.join(project::FILE),
        source: String::new(),
        error: CompileError::new(e, Default::default()),
    })?;
    for p in &packages {
        files.extend(p.files().into_iter().filter(|f| !partial::is_test_file(f) && !p.in_test_dir(f)));
    }
    // (An editor's file that is not saved yet.)
    for (path, _) in &options.texts {
        if project.contains(path) && !files.iter().any(|f| disk::same(f, path)) {
            files.push(path.clone());
        }
    }
    for path in files {
        if let Some((_, text)) = options.texts.iter().find(|(p, _)| disk::same(p, &path)) {
            sources.push((path, text.clone()));
            continue;
        }
        let source = std::fs::read_to_string(&path).map_err(|e| FileError {
            path: path.clone(),
            source: String::new(),
            error: CompileError::new(format!("cannot read file: {e}"), Default::default()),
        })?;
        sources.push((path, source));
    }
    sources.extend(options.extra_sources.iter().cloned());
    let sql = match &options.sql {
        Some(s) => Some(s.clone()),
        None => project.sql_setup().map_err(|e| FileError { path: project.root.join(project::FILE), source: String::new(), error: CompileError::new(e, Default::default()) })?,
    };
    let options = Options { version: options.version.clone().or_else(|| Some(project.version.clone())), sql, compile_timeout: options.compile_timeout.or(project.compile_timeout), ..options.clone() };
    compile_units(sources, &[], &options, Some(project), &packages).map_err(|mut e| {
        // A Potion package from Hex is read from where `potion deps` puts it.
        if e.error.message.starts_with("unknown module") && !project.dependencies.is_empty() && !deps::dir(project).join("deps").is_dir() {
            e.error.message.push_str(" (the Hex dependencies are not fetched yet: run `potion deps`)");
        }
        e
    })
}

/// A declaration that is compiled.
#[derive(Clone)]
struct Unit {
    /// Which package it is from: 0 the program itself, `k` the package
    /// `packages[k - 1]`.
    package: usize,
    /// The declaration's own file (its main file, for a `partial` one).
    path: PathBuf,
    source: String,
    module: ast::Module,
    /// A `lib` module: compiled only if called.
    lib: bool,
    /// The files of its group (see `partial`), when there are several.
    parts: Vec<(PathBuf, String)>,
    /// Which group it came from: declarations of one group share `use`
    /// lines and extern blocks.
    group: usize,
    /// Warnings found while merging `partial` declarations.
    notes: Vec<Warning>,
    held: Held,
}

/// What the [`cache`] has, or will get, of a unit.
#[derive(Clone, Default)]
struct Held {
    /// What its functions call (see [`effects`]).
    calls: Rc<effects::Summary>,
    key: Option<cache::Key>,
    /// Found: `module` is one of its two forms.
    entry: Option<Rc<cache::Entry>>,
    typed: Option<ast::Module>,
    checked: Option<ast::Module>,
    names: Vec<String>,
}

/// Gives every declaration of a file (of a group) a `use` line's `used` as
/// any of them has it.
fn share_uses(units: &mut [Unit]) {
    let mut used: HashMap<(usize, error::Span), bool> = Default::default();
    for u in units.iter() {
        for x in &u.module.uses {
            *used.entry((u.group, x.span)).or_default() |= x.used;
        }
    }
    for u in units.iter_mut() {
        let group = u.group;
        for x in &mut u.module.uses {
            x.used = used[&(group, x.span)];
        }
    }
}

impl Unit {
    /// The error, in the file of the part it is in.
    fn err(&self, error: CompileError) -> FileError {
        match self.parts.get(error.span.file as usize) {
            Some((path, source)) => FileError { path: path.clone(), source: source.clone(), error },
            None => FileError { path: self.path.clone(), source: self.source.clone(), error },
        }
    }
}

/// What [`finish`] knows of the whole program besides its units.
struct Whole<'a> {
    options: &'a Options,
    project: Option<&'a project::Project>,
    packages: &'a [project::Project],
    /// How many units were given, the first ones; the others were found.
    given: usize,
    /// The names of all declarations, and those of the lib's.
    names: &'a [String],
    /// In a project: the same, to look up.
    all_names: Option<&'a resolve::Names<'a>>,
    lib_names: &'a [String],
    /// Whether the lib (`true`), or package `k`, sees a declaration.
    sees: &'a dyn Fn(bool, usize, &str) -> bool,
    cache: Option<&'a std::cell::RefCell<cache::Cache>>,
    /// The shared extern declarations of each package.
    shareds: &'a [externs::Shared],
    index: &'a externs::ExternIndex,
    /// The declarations before `resolve::qualified_types`.
    snapshot: &'a [Rc<ast::Module>],
    /// The program's modules are named like the lib's (see [`own`]).
    marked: bool,
    /// The only declarations to compile, with what they reach: those with
    /// code to run while compiling (see [`compute`]).
    roots: Option<Vec<String>>,
}

/// Runs calls while compiling: `calls[i]`, of functions of `units` (whose
/// types are known by name), gives the i-th answer.
///
/// Each call becomes a function of its own in the module it calls, so that a
/// private function can be called too. Of the program only what they may
/// reach is kept ([`embed::prune`]).
fn compute(mut units: Vec<Unit>, whole: &Whole, calls: &[ast::Ask]) -> Result<Result<Vec<runner::Answer>, runner::Failed>, FileError> {
    let (roots, names) = match add_calls(&mut units, calls) {
        Ok(added) => added,
        Err(why) => return Ok(Err(why)),
    };
    let mut given = whole.given;
    // (What a function of the lib is asked may name anything.)
    if !units.iter().any(|u| u.lib && roots.contains(&u.module.name)) {
        let mut own: Vec<&mut ast::Module> = units.iter_mut().filter(|u| !u.lib).map(|u| &mut u.module).collect();
        let kept = embed::prune(&mut own);
        given = keep(&mut units, kept, given);
    }
    for a in units.iter_mut().flat_map(|u| &mut u.module.annotations) {
        a.asks.clear();
    }
    run_computed(units, &Whole { given, roots: None, ..*whole }, roots, &names)
}

/// Leaves out the program's units that `kept` (of [`embed::prune`]) says go;
/// how many of the first `given` are left.
fn keep(units: &mut Vec<Unit>, kept: Vec<bool>, given: usize) -> usize {
    let mut kept = kept.into_iter();
    let (mut left, mut i) = (0, 0);
    units.retain(|u| {
        let keep = u.lib || kept.next().unwrap_or(false);
        left += usize::from(keep && i < given);
        i += 1;
        keep
    });
    left
}

/// Adds a function for each call. Gives their modules, and the names of the
/// functions (Erlang module and function).
#[allow(clippy::type_complexity)]
fn add_calls(units: &mut [Unit], calls: &[ast::Ask]) -> Result<(Vec<String>, Vec<(String, String)>), runner::Failed> {
    let mut roots: Vec<String> = Vec::new();
    let mut names = Vec::new();
    for (i, c) in calls.iter().enumerate() {
        let Some(u) = units.iter_mut().find(|u| u.module.name == c.module) else {
            return Err(runner::Failed::Broken(format!("no module `{}`", c.module)));
        };
        let Some(f) = u.module.functions.iter().find(|f| f.name == c.function) else {
            return Err(runner::Failed::Broken(format!("no function `{}`", c.function)));
        };
        let call = ast::Expr::new(ast::ExprKind::Call(arity::plain(&f.name).to_string(), c.args.clone()), f.span);
        let asked = ast::Function {
            visibility: ast::Visibility::Export,
            pure: false,
            portable: false,
            inline: false,
            name: format!("computed@{i}"),
            params: Vec::new(),
            clauses: ast::Clauses::None,
            body: vec![ast::Stmt::Return { value: Some(call), span: f.span }],
            ..f.clone()
        };
        u.module.functions.push(asked);
        names.push((codegen::beam_module(&c.module), format!("computed@{i}")));
        if !roots.contains(&c.module) {
            roots.push(c.module.clone());
        }
    }
    Ok((roots, names))
}

/// Runs the functions `names` (Erlang module and function) that `units` has
/// for them; `roots` are their modules.
fn run_computed(units: Vec<Unit>, whole: &Whole, roots: Vec<String>, names: &[(String, String)]) -> Result<Result<Vec<runner::Answer>, runner::Failed>, FileError> {
    let options = Options {
        no_nif: true,
        beam_fallback: true,
        tests: Tests::Leave,
        keep_ast: false,
        all_lib: false,
        runtime: Vec::new(),
        prompt: None,
        computing: true,
        ..whole.options.clone()
    };
    let outputs = finish(units, &Whole { options: &options, roots: Some(roots), ..*whole })?;
    let forms: Vec<&str> = outputs.iter().filter(|o| !o.extern_only).map(|o| o.forms.as_str()).collect();
    Ok(runner::run(&forms, names, whole.options.compile_timeout.unwrap_or(runner::LIMIT)))
}

/// Gives the constants that `@embed` reads from JSON files their values: lib's
/// `Json.decode<T>(text)`, for the constant's type `T`, runs in Erlang. Only
/// what it reaches is compiled for that, so the rest of the program may use
/// the constants anywhere.
fn json_constants(units: &mut [Unit], whole: &Whole) -> Result<(), FileError> {
    use runner::{Answer, Failed, Term};
    let mut wanted: Vec<(usize, usize)> = Vec::new();
    for (i, u) in units.iter().enumerate() {
        wanted.extend(u.module.consts.iter().enumerate().filter(|(_, c)| c.embed.as_ref().is_some_and(|e| e.json.is_some())).map(|(k, _)| (i, k)));
    }
    if wanted.is_empty() {
        return Ok(());
    }
    let mut copy = units.to_vec();
    let mut names = Vec::new();
    let mut roots: Vec<String> = Vec::new();
    for (n, &(i, k)) in wanted.iter().enumerate() {
        let c = &units[i].module.consts[k];
        let e = c.embed.as_ref().expect("wanted");
        let module = parser::parse_unresolved(lexer::lex("module M { export function f() -> Json.decode<int>(\"\"); }").expect("tokens")).expect("a module");
        let mut f = module.functions.into_iter().next().expect("its function");
        f.name = format!("computed@{n}");
        let at = |x: &mut ast::Expr| x.span = c.span;
        for x in f.body.iter_mut().flat_map(|s| s.exprs_mut()) {
            at(x);
            if let ast::ExprKind::TypeArgs(call, types) = &mut x.kind {
                *types = vec![c.ty.clone().expect("has a type")];
                at(call);
                if let ast::ExprKind::RemoteCall(_, _, args) = &mut call.kind {
                    args[0] = ast::Expr::new(ast::ExprKind::Str(e.json.as_ref().expect("wanted").0.to_string()), c.span);
                }
            }
        }
        f.span = c.span;
        let m = &units[i].module.name;
        names.push((codegen::beam_module(m), f.name.clone()));
        if !roots.contains(m) {
            roots.push(m.clone());
        }
        copy[i].module.functions.push(f);
    }
    let mut own: Vec<&mut ast::Module> = copy.iter_mut().filter(|u| !u.lib).map(|u| &mut u.module).collect();
    // Code that is kept may use such a constant all the same: a function that
    // raises stands in for it, since where that runs the value needs itself.
    let itself = |name: &str| format!("`{name}` is read from JSON while compiling, and the code that reads it uses `{name}` itself");
    let snippet = |text: &str| {
        let module = parser::parse_unresolved(lexer::lex(&format!("module M {{ {text} }}")).expect("tokens")).expect("a module");
        module.functions.into_iter().next().expect("its function")
    };
    let mut gone: Vec<(String, ast::ConstDecl)> = wanted.iter().map(|&(i, k)| (units[i].module.name.clone(), units[i].module.consts[k].clone())).collect();
    let mut stand_ins: Vec<String> = Vec::new();
    while let Some((home, c)) = gone.pop() {
        let read = c.embed.as_ref().is_some_and(|e| e.json.is_some());
        let stand_in = format!("stand_in@{}_", stand_ins.len());
        let mut used = false;
        for m in own.iter_mut() {
            let from = m.name.clone();
            for f in &mut m.functions {
                used |= embed::replace(&mut f.body, &from, &home, &c.name, &stand_in);
            }
            // (A constant made of it is a function too.)
            let mut i = 0;
            while i < m.consts.len() {
                let mut value = vec![ast::Stmt::Return { value: Some(m.consts[i].value.clone()), span: m.consts[i].span }];
                if embed::replace(&mut value, &from, &home, &c.name, &stand_in) {
                    used = true;
                    let mut d = m.consts.remove(i);
                    if let ast::Stmt::Return { value: Some(v), .. } = value.remove(0) {
                        d.value = v;
                    }
                    gone.push((from.clone(), d));
                } else {
                    i += 1;
                }
            }
        }
        // (Also when only constants still to come use it.)
        let Some(m) = own.iter_mut().find(|m| used && m.name == home) else { continue };
        let mut f = if read { snippet("export function f(): int { raise \"\"; }") } else { snippet("export function f() -> 1;") };
        for x in f.body.iter_mut().flat_map(|s| s.exprs_mut()) {
            let text = || ast::Expr::new(ast::ExprKind::Str(itself(&c.name)), c.span);
            match &mut x.kind {
                _ if !read => *x = c.value.clone(),
                ast::ExprKind::Raise(why) => **why = text(),
                _ => *x = text(),
            }
        }
        if let Some(t) = &c.ty {
            (f.ret, f.found) = (t.clone(), false);
        }
        f.span = c.span;
        f.name = stand_in.clone();
        m.functions.push(f);
        stand_ins.push(stand_in);
    }
    // Those that `pure` functions call are pure.
    for _ in 0..stand_ins.len() {
        let called: Vec<String> = stand_ins.iter().filter(|s| own.iter().flat_map(|m| &m.functions).any(|f| f.pure && format!("{:?}", f.body).contains(&format!("\"{s}\"")))).cloned().collect();
        own.iter_mut().flat_map(|m| &mut m.functions).filter(|f| called.contains(&f.name)).for_each(|f| f.pure = true);
    }
    let kept = embed::prune(&mut own);
    let structs: Vec<(String, String)> = units.iter().filter(|u| u.module.fields.is_some()).map(|u| (codegen::beam_module(&u.module.name), u.module.name.clone())).collect();
    let answers = run_kept(copy, kept, whole, roots, &names).map_err(|e| {
        // (In a pattern nothing stands in for it.)
        match wanted.iter().map(|&(i, k)| (&units[i], &units[i].module.consts[k])).find(|(_, c)| e.error.message.contains(&format!("no constant `{}`", c.name))) {
            Some((u, c)) => u.err(CompileError::new(format!("{} ({}:{})", itself(&c.name), e.path.display(), e.error.span.line), c.embed.as_ref().expect("wanted").span)),
            None => e,
        }
    })?;
    let answers = match answers {
        Ok(answers) => answers,
        Err(why) => {
            let u = &units[wanted[0].0];
            let e = u.module.consts[wanted[0].1].embed.as_ref().expect("wanted");
            let message = match why {
                Failed::NoErlang => format!("`{}` is read by Erlang while compiling, and `erl` could not be started: install Erlang/OTP", e.path),
                Failed::Ended => format!("`{}` could not be read: Erlang ended before it gave the value (is there enough memory?)", e.path),
                Failed::Broken(why) => format!("`{}` could not be read (this is a Potion compiler bug): {why}", e.path),
            };
            return Err(u.err(CompileError::new(message, e.span)));
        }
    };
    let mut values = embed::Values::new();
    for (&(i, k), answer) in wanted.iter().zip(answers) {
        let u = &units[i];
        let c = &u.module.consts[k];
        let e = c.embed.as_ref().expect("wanted");
        let struct_of = |beam: &str| structs.iter().find(|(b, _)| b == beam).map(|(_, n)| n.clone());
        let value = match answer {
            Answer::Value(Term::Tuple(ts)) => match ts.as_slice() {
                [Term::Atom(ok), v] if ok == "ok" => embed::expr(v, &struct_of, e.span),
                [_, why] => Err(why.text().unwrap_or_default()),
                _ => Err("no value".into()),
            },
            Answer::Value(_) => Err("no value".into()),
            Answer::Raised(why) if units.iter().flat_map(|u| &u.module.consts).any(|c| why == itself(&c.name)) => return Err(u.err(CompileError::new(why, e.span))),
            Answer::Raised(why) => Err(format!("reading it raises an error: {why}")),
            Answer::Late(limit) => Err(format!("reading it takes {}", longer(limit))),
            Answer::Memory => Err(format!("reading it uses more than {} MB of memory", runner::MEMORY)),
        };
        let value = value.map_err(|why| u.err(CompileError::new(format!("{}: {why}", e.path), e.span)))?;
        values.insert((u.module.name.clone(), c.name.clone()), value.clone());
        let c = &mut units[i].module.consts[k];
        c.value = value;
        c.embed.as_mut().expect("wanted").json = None;
    }
    if whole.options.only_embedded {
        embed::found(values);
    }
    Ok(())
}

/// [`run_computed`] with only the units that `kept` (of [`embed::prune`])
/// says stay, whose types are not looked up yet.
fn run_kept(
    mut copy: Vec<Unit>,
    kept: Vec<bool>,
    whole: &Whole,
    roots: Vec<String>,
    names: &[(String, String)],
) -> Result<Result<Vec<runner::Answer>, runner::Failed>, FileError> {
    let left = keep(&mut copy, kept, whole.given);
    // The same code and texts as before (a file is checked again and again)
    // give the same values.
    let asked = {
        let mut hash = std::hash::DefaultHasher::new();
        std::hash::Hash::hash(&whole.options.compile_timeout, &mut hash);
        for u in copy.iter().filter(|u| !u.lib) {
            std::hash::Hash::hash(&(&u.path, format!("{:?}", u.module)), &mut hash);
        }
        std::hash::Hasher::finish(&hash)
    };
    let known = embed::known().get(&asked).cloned();
    if let Some(known) = known {
        return Ok(Ok(known));
    }
    let snapshot: Vec<Rc<ast::Module>> = copy.iter().map(|u| Rc::new(u.module.clone())).collect();
    for u in &mut copy {
        let (lib, package) = (u.lib, u.package);
        let result = resolve::qualified_types(&mut u.module, &|n| snapshot.iter().find(|m| m.name == n && !m.is_extern_only() && (whole.sees)(lib, package, n)).cloned());
        if let Err(error) = result {
            return Err(u.err(error));
        }
    }
    let answers = run_computed(copy, &Whole { snapshot: &snapshot, given: left, roots: None, ..*whole }, roots, names)?;
    if let Ok(answers) = &answers {
        let mut known = embed::known();
        if known.len() > 50 {
            known.clear();
        }
        known.insert(asked, answers.clone());
    }
    Ok(answers)
}

/// What `calls` give, for a file that is checked alone (see [`Options::asked`]).
fn answer(units: &[Unit], whole: &Whole, calls: &[ast::Ask]) -> Result<Result<Vec<runner::Answer>, runner::Failed>, FileError> {
    let mut copy = units.to_vec();
    let (roots, names) = match add_calls(&mut copy, calls) {
        Ok(added) => added,
        Err(why) => return Ok(Err(why)),
    };
    let mut own: Vec<&mut ast::Module> = copy.iter_mut().filter(|u| !u.lib).map(|u| &mut u.module).collect();
    let kept = embed::prune(&mut own);
    run_kept(copy, kept, whole, roots, &names)
}

/// "longer than 1 second", and how to give it more.
fn longer(limit: u32) -> String {
    let time = match limit {
        1000 => "1 second".to_string(),
        _ if limit % 1000 == 0 => format!("{} seconds", limit / 1000),
        _ => format!("{limit} ms"),
    };
    format!("longer than {time} (potion.toml can allow more: `compile_timeout`, in milliseconds, under `[build]`)")
}

/// "`order` of `Q`, which validates `@Q.to`,"
fn who(ask: &ast::Ask, annotation: &str) -> String {
    let short = own::shown(&ask.module);
    format!("`{}` of `{}`, which validates `@{annotation}`,", arity::plain(&ask.function), short.rsplit('.').next().unwrap_or(&short))
}

/// What is wrong with an annotation, by the answer of a function that
/// validates it.
fn wrong(ask: &ast::Ask, annotation: &str, answer: runner::Answer) -> Option<String> {
    use runner::{Answer, Term};
    Some(match answer {
        // `Error(text)`: `(#error, text)`.
        Answer::Value(Term::Tuple(ts)) if ts.len() == 2 => ts[1].text().unwrap_or_default(),
        Answer::Value(_) => return None,
        Answer::Raised(why) => format!("{} raises an error: {why}", who(ask, annotation)),
        Answer::Late(limit) => format!("{} takes {}", who(ask, annotation), longer(limit)),
        Answer::Memory => format!("{} uses more than {} MB of memory", who(ask, annotation), runner::MEMORY),
    })
}

/// Tells what the functions marked `@validates` said of the annotations: the
/// first that is wrong is an error, with its unit's place in `units`.
fn validated(
    units: &mut [Unit],
    asks: &[ast::Ask],
    asked: &[(String, String, error::Span)],
    answers: Result<Vec<runner::Answer>, runner::Failed>,
) -> Result<(), (usize, CompileError)> {
    use runner::Failed;
    let place = |module: &str| units.iter().position(|u| u.module.name == module);
    let answers = match answers {
        Ok(answers) => answers,
        // (A build fails on its own then.)
        Err(Failed::NoErlang) => {
            let (module, annotation, span) = &asked[0];
            if let Some(k) = place(module) {
                let text = format!("{} was not run: Erlang (`erl`) could not be started", who(&asks[0], annotation));
                units[k].notes.push(Warning::new(Lint::NotValidated, text, *span));
            }
            return Ok(());
        }
        Err(why) => {
            let (module, annotation, span) = &asked[0];
            let why = match why {
                Failed::Broken(why) => format!("(this is a Potion compiler bug): {why}"),
                _ => "because Erlang ended before it answered (is there enough memory?)".into(),
            };
            let message = format!("{} could not be run {why}", who(&asks[0], annotation));
            return Err((place(module).unwrap_or(0), CompileError::new(message, *span)));
        }
    };
    for ((ask, (module, annotation, span)), answer) in asks.iter().zip(asked).zip(answers) {
        if let Some(message) = wrong(ask, annotation, answer) {
            return Err((place(module).unwrap_or(0), CompileError::new(message, *span)));
        }
    }
    Ok(())
}

fn compile_units(
    files: Vec<(PathBuf, String)>,
    search: &[PathBuf],
    options: &Options,
    project: Option<&project::Project>,
    packages: &[project::Project],
) -> Result<Vec<CompileOutput>, FileError> {
    times::step("parse");
    let _asked_once = disk::keep();
    // Not those of a program compiled before.
    ast::forget_type_names();
    // The lib's recursive types are defined before the program's: a program
    // may have a `module Json` with a `type Json` of its own.
    builtin::modules();
    let mut groups = 0usize;
    // One unit for each declaration of a group of files (see `partial`).
    let in_test_dir = |p: &Path| project.is_some_and(|pr| pr.in_test_dir(p));
    let mut parse_group = |mut files: Vec<(PathBuf, String)>| -> Result<Vec<Unit>, FileError> {
        partial::order_group(&mut files);
        groups += 1;
        let test_dir = files.first().is_some_and(|(p, _)| in_test_dir(p));
        match partial::parse_group_in(&files, builtin::prelude(), test_dir) {
            Ok((decls, warnings)) => {
                let parts = if files.len() > 1 { files.clone() } else { Vec::new() };
                let mut out: Vec<Unit> = decls
                    .into_iter()
                    .map(|module| {
                        let (path, source) = files[module.span.file as usize].clone();
                        Unit { package: 0, path, source, module, lib: false, parts: parts.clone(), group: groups, notes: Vec::new(), held: Held::default() }
                    })
                    .collect();
                for w in warnings {
                    if let Some(u) = out.iter_mut().find(|u| u.module.partial && u.module.span == w.span) {
                        u.notes.push(w);
                    }
                }
                Ok(out)
            }
            Err(error) => {
                let (path, source) = files.get(error.span.file as usize).cloned().unwrap_or_default();
                Err(FileError { path, source, error })
            }
        }
    };

    let mut units = Vec::new();
    match project {
        // A project's files, by group.
        Some(_) => {
            let mut all: Vec<Vec<(PathBuf, String)>> = Vec::new();
            let mut at: HashMap<(String, PathBuf), usize> = HashMap::new();
            for file in files {
                let k = *at.entry(partial::group_of(&file.0)).or_insert(all.len());
                if k == all.len() {
                    all.push(Vec::new());
                }
                all[k].push(file);
            }
            for group in all {
                let package = packages.iter().position(|p| p.contains(&group[0].0)).map_or(0, |k| k + 1);
                units.extend(parse_group(group)?.into_iter().map(|u| Unit { package, ..u }));
            }
        }
        // Given files: each with the other files of its group on disk.
        None => {
            let mut done: HashSet<(String, PathBuf)> = HashSet::new();
            for (path, _) in &files {
                if !done.insert(partial::group_of(path)) {
                    continue;
                }
                if options.tests == Tests::Leave && partial::is_test_file(path) {
                    let error = CompileError::new("this is a test file: `potion test` builds and runs it", Default::default());
                    return Err(FileError { path: path.clone(), source: String::new(), error });
                }
                let group: Vec<(PathBuf, String)> = partial::group_on_disk(path)
                    .into_iter()
                    .filter(|p| options.tests != Tests::Leave || !partial::is_test_file(p))
                    .map(|p| match files.iter().find(|(f, _)| disk::same(f, &p)) {
                        Some((f, s)) => (f.clone(), s.clone()),
                        None => {
                            let s = std::fs::read_to_string(&p).unwrap_or_default();
                            (p, s)
                        }
                    })
                    .collect();
                // A given file that is not on disk (yet): itself.
                let group = if group.iter().any(|(p, _)| disk::same(p, path)) { group } else { vec![(path.clone(), files.iter().find(|(f, _)| f == path).map(|(_, s)| s.clone()).unwrap_or_default())] };
                units.extend(parse_group(group)?);
            }
        }
    }
    let given = units.len();
    // Outside a project, the modules they call are looked for in files, first
    // in these.
    if project.is_none() {
        for (k, u) in units.iter().enumerate().filter(|(_, u)| u.parts.is_empty()) {
            if !units[..k].iter().any(|p| p.path == u.path) {
                let names = units.iter().filter(|v| v.path == u.path).flat_map(|v| std::iter::once(&v.module.name).chain(v.module.structs.iter().map(|s| &s.name))).cloned().collect();
                disk::declares(&u.path, &u.source, names);
            }
        }
    }
    // A package's declarations are in its namespace.
    for u in units.iter().filter(|u| !u.module.tests.dir && !u.path.starts_with(repl::PROMPT_DIR)) {
        let package = match u.package {
            0 => project.filter(|p| p.package.is_some()),
            k => packages.get(k - 1),
        };
        let text = u.parts.get(u.module.span.file as usize).map_or(u.source.as_str(), |(_, t)| t.as_str());
        if let Some(error) = package.and_then(|p| namespace_error(p, &u.module, text)) {
            return Err(u.err(error));
        }
    }
    // The program's declarations stay out of its packages' namespaces.
    for u in units.iter().filter(|u| u.package == 0 && !u.lib && !u.module.is_extern_only()) {
        let name = &u.module.name;
        if let Some(p) = packages.iter().find(|p| *name == p.namespace() || name.starts_with(&format!("{}.", p.namespace()))) {
            let message = format!("`{name}` is in namespace `{}`, which is package `{}`'s: give it another namespace", p.namespace(), p.name);
            return Err(u.err(CompileError::new(message, u.module.span)));
        }
    }
    times::step("find the declarations");
    // Shared extern declarations of each package (0: the program), with the
    // given files' own (possibly unsaved) text in place of what is on disk.
    // A package's exported externs are for itself only.
    let mut indexes = Vec::new();
    let mut in_file: HashMap<&Path, Vec<usize>> = HashMap::new();
    units.iter().enumerate().for_each(|(k, u)| in_file.entry(&u.path).or_default().push(k));
    for package in 0..=packages.len() {
        let index = match project {
            // Every project file is a unit already: their own text is all there is.
            Some(_) => externs::ExternIndex::empty_project(),
            None => {
                let given: Vec<&Path> = units.iter().map(|u| u.path.as_path()).collect();
                externs::ExternIndex::scan(&externs::project_roots(&given, search), &given)
            }
        };
        let mut texts: Vec<(&Path, ast::Module)> = Vec::new();
        for (k, u) in units.iter().enumerate() {
            let mates = &in_file[u.path.as_path()];
            if u.package != package || mates[0] != k {
                continue;
            }
            let file = u.module.span.file;
            let own = |m: &ast::Module| {
                let mut m = m.clone();
                m.externs.retain(|e| e.span.file == file);
                m
            };
            let mut whole = own(&u.module);
            whole.structs = mates[1..].iter().map(|&v| own(&units[v].module)).collect();
            texts.push((&u.path, whole));
        }
        // A part file whose only declaration went into its main part: its extern blocks.
        for u in units.iter().filter(|u| u.module.partial && u.package == package) {
            for (k, (path, _)) in u.parts.iter().enumerate() {
                if in_file.contains_key(path.as_path()) {
                    continue;
                }
                let mut whole = u.module.clone();
                whole.name = String::new();
                whole.functions.clear();
                whole.structs.clear();
                whole.externs.retain(|e| e.span.file == k as u32);
                texts.push((path, whole));
            }
        }
        let index = index.with_files(&texts.iter().map(|(p, m)| (*p, m)).collect::<Vec<_>>());
        let shared = index.shared();
        if let Some(c) = shared.collisions.first() {
            let source = units
                .iter()
                .find(|u| u.path == c.path)
                .map(|u| u.source.clone())
                .unwrap_or_else(|| std::fs::read_to_string(&c.path).unwrap_or_default());
            return Err(FileError { path: c.path.clone(), source, error: CompileError::new(c.message.clone(), c.span) });
        }
        indexes.push((index, shared));
    }
    let shareds: Vec<externs::Shared> = indexes.iter().map(|(_, s)| s.clone()).collect();
    let index = indexes.swap_remove(0).0;
    let shared = &shareds[0];
    for u in &mut units {
        if let Err(error) = inject_extern_bodies(&mut u.module, &shared) {
            return Err(u.err(error));
        }
    }
    // Discover the Potion modules that are called but not given, transitively
    // (in a project every module is a unit already: no file lookup).
    let mut i = 0;
    while project.is_none() && i < units.len() {
        let mut named = remote_modules(&units[i].module);
        named.extend(resolve::type_modules(&units[i].module));
        // The types the shared extern functions it calls name (`Point` in
        // `export function get(m: Point): int`).
        let span = units[i].module.span;
        named.extend(resolve::type_modules(&called_shared(&units[i].module, shared)).into_iter().map(|(n, _)| (n, span)));
        for (name, _) in named {
            for c in resolve::candidates(&units[i].module, &name) {
                if units.iter().any(|u| u.module.name == c) {
                    continue;
                }
                if let Some(path) = find_declared(&units[i].path, &units[i].module, &c, search) {
                    let known = |u: &Unit| disk::same(&u.path, &path) || u.parts.iter().any(|(p, _)| disk::same(p, &path));
                    if units.iter().any(known) {
                        continue;
                    }
                    // A module found this way: its tests are not this program's.
                    let group = partial::group_on_disk(&path)
                        .into_iter()
                        .filter(|p| !partial::is_test_file(p))
                        .map(|p| {
                            let s = std::fs::read_to_string(&p).unwrap_or_default();
                            (p, s)
                        })
                        .collect();
                    let mut found = parse_group(group)?;
                    for u in &mut found {
                        if let Err(error) = inject_extern_bodies(&mut u.module, &shared) {
                            return Err(u.err(error));
                        }
                    }
                    units.extend(found);
                }
            }
        }
        i += 1;
    }
    // The lib modules, unless the program has a module of the same name. A
    // file's run-time modules (`module "Potion.db@"`) are units of their
    // own.
    let lib_units = |file: &str, text: &str, mut m: ast::Module, group: usize| {
        let (hidden, structs): (Vec<ast::Module>, Vec<ast::Module>) = std::mem::take(&mut m.structs).into_iter().partition(|s| s.is_hidden());
        m.structs = structs;
        let path = builtin::path_of(file);
        let source = text.to_string();
        std::iter::once(m)
            .chain(hidden)
            .map(|module| Unit { package: 0, path: path.clone(), source: source.clone(), module, lib: true, parts: Vec::new(), group, notes: Vec::new(), held: Held::default() })
            .collect::<Vec<Unit>>()
    };
    let mut lib: Vec<Unit> = builtin::FILES
        .iter()
        .zip(builtin::modules())
        .enumerate()
        .flat_map(|(i, ((file, text), m))| lib_units(file, text, m.clone(), usize::MAX - i))
        .collect();
    for (k, (file, text)) in options.extra_lib.iter().enumerate() {
        let path = builtin::path_of(file);
        let module = lexer::lex(text)
            .and_then(|t| parser::parse_lib(t, true))
            .map_err(|error| FileError { path: path.clone(), source: text.clone(), error })?;
        lib.extend(lib_units(file, text, module, usize::MAX - builtin::FILES.len() - k));
    }
    // The `provide` blocks: one of the program, one in its `test/` folder, and
    // one of each package, in the package's namespace.
    units.retain(|u| u.package == 0 || u.module.name != provide::MODULE || !u.module.tests.dir);
    let is_package = project.is_some_and(|p| p.package.is_some());
    for package in 0..=packages.len() {
        let name = match package {
            0 => project.filter(|_| is_package),
            k => packages.get(k - 1),
        }
        .map_or(provide::MODULE.to_string(), |p| provide::module_of(&p.namespace()));
        for u in units.iter_mut().filter(|u| u.package == package && u.module.name == provide::MODULE) {
            u.module.name = if u.module.tests.dir { provide::TEST_MODULE.into() } else { name.clone() };
        }
        for name in [name.as_str(), provide::TEST_MODULE] {
            let mut all = units.iter().filter(|u| u.package == package && u.module.name == name);
            if let (Some(first), Some(second)) = (all.next(), all.next()) {
                let what = match name {
                    provide::TEST_MODULE => "the `test/` folder has one `provide` block",
                    _ => "a project has one `provide` block",
                };
                return Err(second.err(CompileError::new(format!("{what}, and {}:{} has one too", first.path.display(), first.module.span.line), second.module.span)));
            }
        }
        // Structs and servers marked `provide` need no block: an empty one then.
        if !units.iter().any(|u| u.package == package && u.module.name == name) {
            let marks = |m: &ast::Module| m.provide.marked.or_else(|| m.supervisor.iter().flat_map(|s| &s.children).find(|c| c.provided).map(|c| c.span));
            if let Some((u, span)) = units.iter().filter(|u| u.package == package).find_map(|u| Some((u, marks(&u.module)?))) {
                units.push(Unit { package, path: u.path.clone(), source: u.source.clone(), module: parser::empty_provide_block(name, span), lib: false, parts: u.parts.clone(), group: usize::MAX / 2 - package, notes: Vec::new(), held: Held::default() });
            }
        }
    }
    // `[application] config`: the module that calls the function it names.
    let config = project.and_then(|p| p.config.as_ref());
    if let Some((module, name)) = config {
        let Some(k) = units.iter().position(|u| u.package == 0 && !u.module.tests.dir && u.module.name == *module) else {
            let message = format!("[application] `config = \"{module}.{name}\"`: the project has no `{module}`");
            return Err(FileError { path: project.map(|p| p.root.join(project::FILE)).unwrap_or_default(), source: String::new(), error: CompileError::new(message, Default::default()) });
        };
        let f = config::function(&mut units[k].module, name).cloned().map_err(|e| units[k].err(e))?;
        let u = &units[k];
        // (Its source is only the function's: see `config_text`.)
        let text = config::text(&f, u.parts.get(f.span.file as usize).map_or(u.source.as_str(), |(_, t)| t.as_str()));
        units.push(Unit { package: 0, path: u.path.clone(), source: text, module: config::module(&format!("{module}.{name}")), lib: false, parts: Vec::new(), group: usize::MAX / 2 + 1, notes: Vec::new(), held: Held::default() });
    }
    // `portable` belongs to the lib for now.
    for u in &units {
        if let Some(f) = u.module.functions.iter().find(|f| f.portable) {
            return Err(u.err(CompileError::new(PORTABLE_LIB_ONLY, f.span)));
        }
    }
    // The lib's module names, also those the program replaces (`module
    // List` of its own): the lib calls them by these names.
    let lib_origin: Vec<String> = lib.iter().map(|u| u.module.name.clone()).collect();
    // A module of the program with such a name: only the program sees it
    // instead of the lib's.
    let mut own: Vec<&mut ast::Module> = units.iter_mut().filter(|u| u.package == 0).map(|u| &mut u.module).collect();
    let marked = own::mark(&mut own, &lib_origin);
    let _names = own::names(&marked);
    for u in lib {
        if !units.iter().any(|v| v.module.name == u.module.name) {
            units.push(u);
        }
    }
    // Calls name modules by their full names from here on.
    let names: Vec<String> = units.iter().filter(|u| !u.module.is_extern_only()).map(|u| u.module.name.clone()).collect();
    let lib_names: Vec<String> = units.iter().filter(|u| u.lib).map(|u| u.module.name.clone()).collect();
    let named: HashSet<&str> = names.iter().map(|n| n.as_str()).collect();
    let (of_lib, lib_origins): (HashSet<&str>, HashSet<&str>) = (lib_names.iter().map(|n| n.as_str()).collect(), lib_origin.iter().map(|n| n.as_str()).collect());
    let packages_of: HashMap<String, usize> = units.iter().map(|u| (u.module.name.clone(), u.package)).collect();
    // What a declaration sees of the others by name: the lib sees the lib
    // only, and a package the lib and the packages, so that their names (an
    // extern block's `as Places` in lib/Regex.potion, a struct `Error`)
    // never meet the program's.
    let sees = |lib: bool, package: usize, name: &str| -> bool {
        if lib {
            lib_origins.contains(name)
        } else if package > 0 {
            // (What `= provided` calls: see `provide`.)
            provide::is_block(name) || lib_origins.contains(name) || packages_of.get(name).is_some_and(|&p| p > 0)
        } else {
            true
        }
    };
    // Extern structs: one declaration of each name, and of each Elixir
    // struct, among a package's files; not the name of a Potion declaration
    // or of the lib's. Packages that declare one name declare one struct:
    // values of one may reach the other's code.
    let mut everywhere: HashMap<String, (ast::ExternStruct, PathBuf)> = HashMap::new();
    for package in 0..=packages.len() {
        let mut known = shareds[package].structs.clone();
        for u in units.iter().filter(|u| !u.lib && u.package == package) {
            for (st, file) in u.module.externs.iter().filter_map(|e| e.structure.as_ref().map(|s| (s, e.span.file))) {
                let path = u.parts.get(file as usize).map_or(&u.path, |(p, _)| p);
                let fail = |path: &Path, error: CompileError| {
                    let source = u.parts.iter().find(|(p, _)| p == path).map(|(_, t)| t.clone()).unwrap_or_else(|| {
                        units.iter().find(|v| v.path == path).map(|v| v.source.clone()).unwrap_or_else(|| std::fs::read_to_string(path).unwrap_or_default())
                    });
                    FileError { path: path.to_path_buf(), source, error }
                };
                if let Some(c) = externs::struct_collision(&known, st, path) {
                    return Err(fail(&c.path, CompileError::new(c.message, c.span)));
                }
                known.insert(st.name.clone(), (st.clone(), path.clone()));
                let fields = |s: &ast::ExternStruct| s.fields.iter().map(|f| (f.name.clone(), f.ty.clone())).collect::<Vec<_>>();
                if let Some((o, p)) = everywhere.get(&st.name).filter(|(o, _)| o.tag != st.tag || fields(o) != fields(st)) {
                    let message = format!(
                        "extern struct `{}` is declared differently in another package, in {}:{}: values of one would be taken for the other; give one of them another name",
                        st.name,
                        p.display(),
                        o.span.line
                    );
                    return Err(fail(path, CompileError::new(message, st.span)));
                }
                everywhere.entry(st.name.clone()).or_insert_with(|| (st.clone(), path.clone()));
                let lib = builtin::modules().iter().any(|m| m.name == st.name);
                let potion = units.iter().find(|v| v.module.name == st.name && !v.lib && !v.module.is_extern_only());
                let other = potion.filter(|_| !lib).map(|v| (v.module.kind().to_string(), Some((v.path.clone(), v.module.span.line))));
                if let Some(error) = extern_struct_name_error(st, other, lib) {
                    return Err(fail(path, error));
                }
            }
        }
    }

    times::step("resolve names");
    let all_names = project.is_some().then(|| resolve::Names::of(&names));
    for u in &mut units {
        let locals: Vec<String> = u.module.externs.iter().map(|e| e.name.clone()).collect();
        // Shared extern declarations: a package's own, the program's own, none
        // for the lib.
        let own_shared = &shareds[u.package];
        let shared_extern = |c: &str| !u.lib && own_shared.modules.contains_key(c);
        // An extern module of the same name hides a lib module (`extern elixir
        // module String` keeps meaning Elixir's `String`).
        let hidden = |c: &str| of_lib.contains(c) && (shared_extern(c) || locals.iter().any(|l| l == c));
        let (lib, package) = (u.lib, u.package);
        // `use X as Shop;` while modules `Shop.Web...` are in reach: their
        // full names would be hidden.
        for x in &u.module.uses {
            let Some(alias) = &x.rename else { continue };
            let prefix = format!("{alias}.");
            if let Some(n) = names.iter().find(|n| n.starts_with(&prefix) && sees(lib, package, n)) {
                return Err(u.err(CompileError::new(format!("`use {} as {alias};`: `{alias}` is already a namespace (of `{n}`): choose another name", x.path), x.span)));
            }
        }
        if !lib {
            give_shared_structs(&mut u.module, own_shared);
        }
        let result = resolve::resolve(
            &mut u.module,
            &|c| named.contains(c) && sees(lib, package, c) && !hidden(c),
            &|c| of_lib.contains(c),
            &|n| shared_extern(n) || locals.iter().any(|l| l == n),
            all_names.as_ref(),
        );
        if let Err(error) = result {
            return Err(u.err(error));
        }
    }
    // Extern blocks count only for their own file (in a `partial` declaration).
    for u in units.iter().filter(|u| !u.lib) {
        let has = |m: &str, f: &str| shared.modules.get(m).is_some_and(|s| s.functions.iter().any(|(g, _)| g.name == f));
        if let Err(error) = partial::check_extern_calls(&u.module, &has).and_then(|_| partial::check_test_calls(&u.module)) {
            return Err(u.err(error));
        }
    }
    // The modules of the `test/` folder are only for tests.
    let test_modules: Vec<String> = units.iter().filter(|u| u.module.tests.dir).map(|u| u.module.name.clone()).collect();
    if !test_modules.is_empty() {
        for u in units.iter().filter(|u| !u.lib && !u.module.tests.dir) {
            for (name, span) in remote_modules(&u.module).into_iter().chain(resolve::type_modules(&u.module)) {
                if test_modules.contains(&name) {
                    return Err(u.err(CompileError::new(format!("`{name}` is in the `test/` folder: only tests can use it"), span)));
                }
            }
        }
    }
    // Leaving the test files out: the functions they call, for the warnings.
    if options.tests == Tests::Leave {
        for u in units.iter_mut().filter(|u| !u.lib && !u.module.tests.dir) {
            u.module.tests.used = partial::test_file_calls(&u.path, &own::shown(&u.module.name));
        }
    }
    let whole = Whole {
        options,
        project,
        packages,
        given,
        names: &names,
        all_names: all_names.as_ref(),
        lib_names: &lib_names,
        sees: &sees,
        cache: None,
        shareds: &shareds,
        index: &index,
        snapshot: &[],
        marked: !marked.is_empty(),
        roots: None,
    };
    json_constants(&mut units, &whole)?;
    if !options.asked.is_empty() {
        embed::answered(answer(&units, &whole, &options.asked)?);
    }
    if options.only_embedded || !options.asked.is_empty() {
        return Ok(Vec::new());
    }
    // Other modules' types by their definitions.
    times::step("find unchanged modules");
    let kept = options.cache.as_ref().filter(|_| !options.computing).map(|c| std::cell::RefCell::new(cache::Cache::open(c)));
    if let Some(c) = &kept {
        find_kept(&mut units, &whole, &mut c.borrow_mut());
    }
    let snapshot: Vec<Rc<ast::Module>> = units
        .iter_mut()
        .map(|u| match &u.held.entry {
            Some(e) => Rc::new(std::mem::replace(&mut u.module, e.typed.clone())),
            None => Rc::new(u.module.clone()),
        })
        .collect();
    times::step("resolve types");
    // (The first of each name.)
    let by_name: HashMap<&str, &Rc<ast::Module>> = snapshot.iter().rev().filter(|m| !m.is_extern_only()).map(|m| (m.name.as_str(), m)).collect();
    for u in units.iter_mut().filter(|u| u.held.entry.is_none()) {
        let (lib, package) = (u.lib, u.package);
        let result = resolve::qualified_types(&mut u.module, &|n| by_name.get(n).filter(|_| sees(lib, package, n)).map(|m| Rc::clone(m)));
        if let Err(error) = result {
            return Err(u.err(error));
        }
    }
    let whole = Whole { snapshot: &snapshot, cache: kept.as_ref(), ..whole };
    let outputs = finish(units, &whole)?;
    if let Some(c) = kept {
        times::step("write the cache");
        c.into_inner().write();
    }
    Ok(outputs)
}

/// Finds the units that the cache has, and gives each its key.
fn find_kept(units: &mut [Unit], whole: &Whole, cache: &mut cache::Cache) {
    let o = whole.options;
    // Every option that a module's result depends on. (Not the `[sql]`
    // schema: what has to do with it is not kept, see `asks_schema`. Nor
    // `all_lib` and `keep_ast`: they say which modules, and what comes with it.)
    let common = format!(
        "{:?}",
        (
            (env!("POTION_SOURCES"), &cache.also, o.beam_fallback, o.no_nif, &o.extra_lib, &o.rust, &o.version, o.tests),
            (&o.relative_to, whole.project.is_some(), whole.marked),
            whole.packages.iter().map(|p| (&p.name, &p.version, p.rust_setup())).collect::<Vec<_>>(),
        )
    );
    // Checked against the schema, to which all `extern sql` blocks belong.
    let asks_schema = |u: &Unit| {
        let asks = |text: &str| ["extern sql", "declared_types"].iter().any(|w| text.contains(w)) || text.match_indices("sql\"").any(|(k, _)| !text[..k].ends_with(|c: char| c.is_alphanumeric() || "\"_-".contains(c)));
        !u.lib && (asks(&u.source) || u.parts.iter().any(|(_, text)| asks(text)))
    };
    let parts: Vec<cache::Part> = units
        .iter()
        .map(|u| {
            let m = &u.module;
            let mut names: Vec<String> = Vec::new();
            for (n, _) in remote_modules(m).into_iter().chain(resolve::type_modules(m)) {
                names.extend(resolve::candidates(m, &n));
                names.push(n);
            }
            let shared = if u.lib { None } else { Some(called_shared(m, &whole.shareds[u.package])) };
            if let Some(s) = &shared {
                names.extend(resolve::type_modules(s).into_iter().map(|(n, _)| n));
            }
            cache::Part {
                name: m.name.clone(),
                group: u.group,
                hash: cache::hash(&(m, shared, &u.path, u.lib, u.package, &u.notes)),
                names,
                never: asks_schema(u) || !m.tests.blocks.is_empty() || m.tests.dir || provide::is_block(&m.name) || provide::used(m) || m.consts.iter().any(|c| c.embed.is_some()),
            }
        })
        .collect();
    for (u, key) in units.iter_mut().zip(cache::keys(&parts, cache::hash(&common))) {
        if u.module.is_extern_only() || u.module.native {
            continue;
        }
        u.held.key = key.filter(|_| !cache.is_fixed());
        u.held.entry = key.and_then(|k| cache.get(k));
    }
    // The declarations of a file go together: the warnings of one look at the
    // bodies of the others. (Nobody reads the lib's.)
    let missing: HashSet<usize> = units.iter().filter(|u| !u.lib && u.held.entry.is_none() && !u.module.is_extern_only() && !u.module.native).map(|u| u.group).collect();
    for u in units.iter_mut() {
        if missing.contains(&u.group) {
            u.held.entry = None;
        }
        for (name, params, body) in u.held.entry.iter().flat_map(|e| &e.recursive) {
            ast::define_recursive(name, params.clone(), body.clone());
        }
    }
}

/// Checks the units, whose types are known by name, and generates their code.
fn finish(mut units: Vec<Unit>, whole: &Whole) -> Result<Vec<CompileOutput>, FileError> {
    let &Whole { options, project, packages, given, names, lib_names, sees, shareds, index, snapshot, marked, .. } = whole;
    let shared = &shareds[0];
    let is_package = project.is_some_and(|p| p.package.is_some());
    let config = project.and_then(|p| p.config.as_ref()).filter(|_| whole.roots.is_none());
    // The calls to run while compiling, once all is checked: each with the
    // unit and the annotation it is about.
    let mut asked: Vec<(usize, String, error::Span)> = Vec::new();
    let mut asks: Vec<ast::Ask> = Vec::new();
    for (k, u) in units.iter_mut().enumerate() {
        for a in &mut u.module.annotations {
            for ask in std::mem::take(&mut a.asks) {
                asked.push((k, a.name.clone(), a.span));
                asks.push(ask);
            }
        }
    }
    let asked: Vec<(String, String, error::Span)> = asked.into_iter().map(|(k, a, span)| (units[k].module.name.clone(), a, span)).collect();
    let mut before = if asks.is_empty() { Vec::new() } else { units.clone() };
    // (What runs needs the bodies.)
    for u in &mut before {
        if std::mem::take(&mut u.held).entry.is_some() {
            u.module = snapshot.iter().find(|m| m.name == u.module.name).map(|m| (**m).clone()).expect("a declaration");
            let (lib, package) = (u.lib, u.package);
            resolve::qualified_types(&mut u.module, &|n| snapshot.iter().find(|m| m.name == n && !m.is_extern_only() && sees(lib, package, n)).cloned()).map_err(|e| u.err(e))?;
        }
    }
    // What `= provided` stands for, now that the types are known by name.
    let provision = {
        let mut parts: Vec<provide::Part> = units.iter_mut().map(|u| provide::Part { package: u.package, lib: u.lib, module: &mut u.module }).collect();
        provide::assemble(&mut parts, options.tests, is_package)
    }
    .map_err(|(k, error)| units[k].err(error))?;
    // Shared extern functions' types as their files mean them (a struct
    // `Point`), from the files compiled here, which are resolved now.
    let typed_shareds: Vec<externs::Shared> = shareds
        .iter()
        .enumerate()
        .map(|(k, s)| {
            let mut s = s.clone();
            let declared = |path: &Path, block: &str, function: &str, params: usize| {
                let in_file = |u: &&Unit| disk::same(&u.path, path) || u.parts.iter().any(|(p, _)| disk::same(p, path));
                units.iter().filter(|u| !u.lib && u.package == k).filter(in_file).find_map(|u| extern_types(&u.module, block, function, params))
            };
            resolve_shared_types(&mut s, &declared, &|n| snapshot.iter().find(|m| m.name == n && !m.is_extern_only() && sees(false, k, n)).cloned());
            s
        })
        .collect();
    // A `use` line counts for every declaration that has it (the
    // declarations of its file, and a `partial` declaration with that part):
    // used by one, used by all, by a call or a type name; each warning is
    // then given once. (Again after the types are checked, which mark the
    // `use` lines of functions.)
    share_uses(&mut units);
    // `potion repl`: the types of its function, which it cannot write.
    if let Some(p) = &options.prompt {
        for u in units.iter_mut().filter(|u| u.module.name == p.module) {
            if let Some(f) = u.module.functions.iter_mut().find(|f| f.name == p.function) {
                for (param, ty) in f.params.iter_mut().zip(&p.params) {
                    param.ty = ty.clone();
                }
                if let Some(ret) = &p.ret {
                    f.ret = ret.clone();
                }
            }
        }
    }
    // Discovery loads every file a short name might mean, and every lib
    // module is loaded: keep only the modules the given files (in a project,
    // all its files) actually reach.
    // The lib's run-time modules (`module "Potion.num@"`) are called by
    // generated code, which is not written yet: they and what they reach
    // are compiled along, and kept only if a kept module calls them (see
    // `on_demand`).
    let on_demand: Vec<String>;
    let lib_mates: Vec<(usize, ast::Module)>;
    {
        let roots = |k: usize, u: &Unit| if let Some(roots) = &whole.roots { roots.contains(&u.module.name) } else { provide::is_block(&u.module.name) || (options.all_lib && u.lib) || if project.is_some() { !u.lib } else { k < given } };
        let named: Vec<Vec<String>> = units
            .iter()
            .map(|u| match &u.held.entry {
                Some(e) => e.names.clone(),
                None => {
                    let mut names: Vec<String> = remote_modules(&u.module).into_iter().map(|(n, _)| n).collect();
                    names.extend(resolve::type_structs(&u.module));
                    if !u.lib {
                        names.extend(resolve::type_structs(&called_shared(&u.module, &typed_shareds[u.package])));
                    }
                    names
                }
            })
            .collect();
        let at: HashMap<&str, usize> = units.iter().enumerate().rev().map(|(k, u)| (u.module.name.as_str(), k)).collect();
        let reach = |mut reached: Vec<String>| {
            let mut seen: HashSet<String> = reached.iter().cloned().collect();
            let mut k = 0;
            while k < reached.len() {
                if let Some(&i) = at.get(reached[k].as_str()) {
                    for name in &named[i] {
                        if seen.insert(name.clone()) {
                            reached.push(name.clone());
                        }
                    }
                }
                k += 1;
            }
            reached
        };
        // The other declarations of the lib files that have run-time
        // modules, which the unused-extern warnings look at.
        let hidden_groups: Vec<usize> = units.iter().filter(|u| u.lib && u.module.is_hidden()).map(|u| u.group).collect();
        lib_mates = units.iter().filter(|u| hidden_groups.contains(&u.group)).map(|u| (u.group, u.module.clone())).collect();
        let first: Vec<String> = units.iter().enumerate().filter(|(k, u)| roots(*k, u)).map(|(_, u)| u.module.name.clone()).collect();
        let plain = reach(first.clone());
        let hidden = units.iter().filter(|u| u.lib && u.module.is_hidden()).map(|u| u.module.name.clone());
        let reached = reach(first.into_iter().chain(hidden).collect());
        for (u, names) in units.iter_mut().zip(&named) {
            u.held.names.clone_from(names);
        }
        // (Lib's `Allow` is for the compiler: kept only if code calls it.)
        let marks = |n: &String| n == allow::MODULE && !options.all_lib && units.iter().any(|u| u.lib && u.module.name == *n);
        let plain: HashSet<&String> = plain.iter().collect();
        on_demand = reached.iter().filter(|n| !plain.contains(n) || marks(n)).cloned().collect();
        let reached: HashSet<&String> = reached.iter().collect();
        let mut idx = 0;
        units.retain(|u| {
            idx += 1;
            roots(idx - 1, u) || reached.contains(&u.module.name)
        });
    }
    times::step("list what modules export");
    // Lib modules see only their own extern declarations, not the program's.
    for u in units.iter().filter(|u| !u.lib) {
        if let Err(error) = shared.check_local(&u.module) {
            return Err(u.err(error));
        }
    }
    let mut first: HashMap<&str, &Unit> = HashMap::new();
    for u in &units {
        let prev = *first.entry(&u.module.name).or_insert(u);
        if !u.module.is_extern_only() && !std::ptr::eq(prev, u) {
            return Err(FileError {
                path: u.path.clone(),
                source: u.source.clone(),
                error: CompileError::new(
                    if prev.path == u.path {
                        format!("`{}` is declared twice in this file", u.module.name)
                    } else {
                        format!("{} `{}` is also defined in {} (as a {})", u.module.kind(), u.module.name, prev.path.display(), prev.module.kind())
                    },
                    u.module.span,
                ),
            });
        }
    }

    let interface = |u: &Unit| {
        let mut ifaces = typecheck::interfaces_of(&u.module);
        if u.lib {
            ifaces.iter_mut().for_each(|(_, i)| typecheck::mark_lib(i));
        }
        ifaces
    };
    // The lib sees the lib, and a package the lib and the packages (see `sees`).
    let mut lib_modules: typecheck::Interfaces = units.iter().filter(|u| sees(true, 0, &u.module.name)).flat_map(interface).collect();
    // Each package sees its own shared externs.
    let mut interfaces: Vec<typecheck::Interfaces> = typed_shareds
        .iter()
        .enumerate()
        .map(|(k, s)| {
            let mut i = s.interfaces();
            for u in units.iter().filter(|u| sees(false, k, &u.module.name)) {
                for (name, mut iface) in interface(u) {
                    iface.values_mut().for_each(|sig| provide::seen_from(sig, k));
                    if u.lib && s.modules.contains_key(&name) {
                        hide_lib_module(&mut i, &name, iface);
                    } else {
                        i.insert(name, iface);
                    }
                }
            }
            // The extern structs of the files it sees: their values may reach
            // it through other declarations' functions (its own come last).
            let mut files: Vec<&Unit> = units.iter().filter(|u| !u.lib && (k == 0 || u.package > 0)).collect();
            files.sort_by_key(|u| u.package == k);
            for u in files {
                typecheck::add_extern_structs(&mut i, &u.module);
            }
            i
        })
        .collect();
    // The program's modules that replace lib modules.
    let replaced: Vec<(String, PathBuf, String, error::Span)> = units
        .iter()
        .filter(|u| !u.lib && builtin::modules().iter().any(|m| m.name == u.module.name))
        .map(|u| (u.module.name.clone(), u.path.clone(), u.source.clone(), u.module.span))
        .collect();
    // The schema each package's `sql"..."` queries are checked against: the
    // program's, or a package's own `[sql]`.
    let mut setups: Vec<Option<sql::Setup>> = vec![options.sql.clone()];
    for p in packages {
        setups.push(p.sql_setup().map_err(|e| FileError { path: p.root.join(project::FILE), source: String::new(), error: CompileError::new(e, Default::default()) })?);
    }
    let mut sqls: Vec<Option<std::rc::Rc<sql::Known>>> = Vec::new();
    // The program's `extern sql` types and how their values travel, for
    // `Sql.declared_types()` (a database package's types).
    let mut declared_types: Vec<(String, String)> = Vec::new();
    for (package, setup) in setups.into_iter().enumerate() {
        // The package's `extern sql` blocks, each with its unit and file.
        let blocks: Vec<(usize, &ast::ExternSql, &Path)> = units
            .iter()
            .enumerate()
            .filter(|(_, u)| !u.lib && u.package == package)
            .flat_map(|(k, u)| u.module.sql_externs.iter().map(move |b| (k, b, u.parts.get(b.span.file as usize).map_or(u.path.as_path(), |(p, _)| p.as_path()))))
            .collect();
        sqls.push(match setup {
            Some(setup) => {
                let mut known = sql::Known::read(setup).map_err(|(path, source, error)| FileError { path, source, error })?;
                let given: Vec<(&Path, &ast::ExternSql)> = blocks.iter().map(|(_, b, path)| (*path, *b)).collect();
                // `Raw` of a struct that implements `SqlValue<Raw>`, for
                // `type geometry(Point) as Point;`.
                let structs = &interfaces[package];
                let sql_raw = |t: &ast::Type| -> Option<ast::Type> {
                    let ast::Type::Struct(name, args) = t else { return None };
                    let sig = structs.get(name)?.get(typecheck::STRUCT)?;
                    sig.iface.as_ref()?.implements.iter().find_map(|(i, _)| match i {
                        ast::Type::Interface(n, a) if n == ast::SQL_VALUE => a.first().map(|raw| {
                            raw.subst(&|v| sig.type_params.iter().position(|p| p == v).and_then(|k| args.get(k).cloned())).unwrap_or_else(|_| raw.clone())
                        }),
                        _ => None,
                    })
                };
                // The program's and its packages': the name as Postgres keeps
                // it (pg_type.typname: no schema, no modifiers), and whether
                // values travel in the type's binary form.
                for (_, b) in &given {
                    for t in &b.types {
                        let raw = match &t.potion {
                            ast::Type::Struct(..) => sql_raw(&t.potion),
                            other => Some(other.clone()),
                        };
                        let form = if matches!(raw, Some(ast::Type::Bytes)) { "bytes" } else { "string" };
                        let name = t.name.rsplit('.').next().unwrap_or(&t.name).trim_matches('"').to_lowercase();
                        if !declared_types.iter().any(|(n, _)| *n == name) {
                            declared_types.push((name, form.to_string()));
                        }
                    }
                }
                let types = sql::Types { is_json: &typecheck::is_json, sql_raw: &sql_raw };
                if let Err((k, error)) = sql::declare::declare_checked(&mut known.catalog, &given, &types) {
                    return Err(units[blocks[k].0].err(error));
                }
                Some(std::rc::Rc::new(known))
            }
            None => {
                if let Some((k, b, _)) = blocks.first() {
                    return Err(units[*k].err(sql::missing_extern_error(b.span)));
                }
                None
            }
        });
    }
    let schema_of = |lib: bool, package: usize| match &sqls[package] {
        _ if lib => sql::Schema::Unknown,
        Some(s) => sql::Schema::Given(s.clone()),
        None => sql::Schema::Missing,
    };
    times::step("check types");
    // Exported functions without a return type: each round finds the types
    // that need only functions of known types, in any module.
    while units.iter().any(|u| typecheck::has_open_returns(&u.module)) {
        let mut any = false;
        for k in 0..units.len() {
            if !units[k].module.functions.iter().any(|f| f.infer) {
                continue;
            }
            let u = &mut units[k];
            let seen = if u.lib { &lib_modules } else { &interfaces[u.package] };
            if !sql::with_schema(schema_of(u.lib, u.package), || typecheck::find_returns(&mut u.module, seen)).map_err(|e| u.err(e))? {
                continue;
            }
            any = true;
            let u = &units[k];
            for (name, iface) in interface(u) {
                if sees(true, 0, &u.module.name) {
                    lib_modules.insert(name.clone(), iface.clone());
                }
                for (p, others) in interfaces.iter_mut().enumerate().filter(|(p, _)| sees(false, *p, &u.module.name)) {
                    let mut iface = iface.clone();
                    iface.values_mut().for_each(|sig| provide::seen_from(sig, p));
                    if u.lib && typed_shareds[p].modules.contains_key(&name) {
                        hide_lib_module(others, &name, iface);
                    } else {
                        others.insert(name.clone(), iface);
                    }
                }
            }
        }
        lib_modules.settle();
        interfaces.iter_mut().for_each(|i| i.settle());
        if !any {
            // What is left cannot be told: its own check says why.
            for u in units.iter_mut().filter(|u| typecheck::has_open_returns(&u.module)) {
                let seen = if u.lib { &lib_modules } else { &interfaces[u.package] };
                sql::with_schema(schema_of(u.lib, u.package), || typecheck::check_with(&mut u.module, seen)).map_err(|e| u.err(e))?;
            }
            break;
        }
    }
    for u in &mut units {
        if let Some(e) = &u.held.entry {
            u.module = e.checked.clone();
            continue;
        }
        u.held.typed = u.held.key.map(|_| cache::slim(&u.module));
        let interfaces = if u.lib { &lib_modules } else { &interfaces[u.package] };
        let schema = schema_of(u.lib, u.package);
        if let Err(error) = sql::with_schema(schema, || typecheck::check_with(&mut u.module, interfaces)) {
            // A lib module that uses another lib module the program replaced
            // (`DateTime` uses `Date`).
            if u.lib {
                let uses = |name: &str| u.source.split(|c: char| !c.is_alphanumeric() && c != '_').any(|w| w == name);
                if let Some(own) = replaced.iter().find(|(name, ..)| uses(name)) {
                    let message = format!(
                        "the lib's `{}` uses the lib's `{}`, which your `{}` ({}) replaces: rename yours to use `{}`",
                        u.module.name,
                        own.0,
                        own.0,
                        own.1.display(),
                        u.module.name
                    );
                    return Err(FileError { path: own.1.clone(), source: own.2.clone(), error: CompileError::new(message, own.3) });
                }
            }
            let error = with_skipped_note(error, index);
            let error = if project.is_some() { by_content_wording(error) } else { error };
            return Err(u.err(error));
        }
        let version = if u.package == 0 { options.version.clone() } else { Some(packages[u.package - 1].version.clone()) };
        if let Err(error) = migrate::check(&u.module, version.as_deref()) {
            return Err(u.err(error));
        }
    }
    times::step("other checks and warnings");
    // (Read before a default body, a value or a call changes its form.)
    if units.iter().any(|u| u.held.key.is_some() || !u.module.migrations.is_empty()) {
        for u in &mut units {
            u.held.calls = Rc::new(u.held.entry.as_ref().map_or_else(|| effects::Summary::of(&u.module), |e| e.calls.clone()));
        }
        let all: Vec<(String, Rc<effects::Summary>)> = units.iter().filter(|u| !u.module.is_extern_only()).map(|u| (u.module.name.clone(), u.held.calls.clone())).collect();
        let by_name: HashMap<&str, &Rc<effects::Summary>> = all.iter().map(|(n, s)| (n.as_str(), s)).collect();
        let libs: HashSet<&str> = units.iter().filter(|u| u.lib).map(|u| u.module.name.as_str()).collect();
        let program = effects::Program { find: &|n| by_name.get(n).map(|s| Rc::clone(s)), all: &all, lib: &|n| libs.contains(n) };
        for u in units.iter().filter(|u| !u.module.migrations.is_empty()) {
            effects::check(&u.module, &program).map_err(|e| u.err(e))?;
        }
    }
    if let Some((module, name)) = config {
        let u = units.iter_mut().find(|u| u.package == 0 && u.module.name == *module).expect("found above");
        config::function(&mut u.module, name).and_then(config::check).map_err(|e| u.err(e))?;
    }
    let modules: Vec<&ast::Module> = units.iter().map(|u| &u.module).collect();
    if let Err((module, error)) = provide::check(&modules, &provision) {
        let u = units.iter().find(|u| u.module.name == module).expect("a module of the program");
        return Err(u.err(error));
    }
    units.iter_mut().filter(|u| provide::is_block(&u.module.name)).for_each(|u| provide::name_entries(&mut u.module));
    // An interface's default bodies are compiled in the structs that take
    // them; its module only passes calls on.
    for u in units.iter_mut().filter(|u| u.module.interface.is_some()) {
        let defaults = std::mem::take(&mut u.module.functions);
        u.module.natives.extend(defaults);
    }
    // Regex literals: compiled once by Erlang's `re`, all of them at once.
    let mut literals: Vec<(usize, regex::Literal)> = Vec::new();
    for (k, u) in units.iter().enumerate().filter(|(_, u)| !u.lib && u.held.entry.is_none()) {
        literals.extend(regex::literals(&u.module).into_iter().map(|l| (k, l)));
    }
    if options.computing {
        literals.clear();
    }
    let only: Vec<regex::Literal> = literals.iter().map(|(_, l)| l.clone()).collect();
    if let Err((i, error)) = regex::check(&only) {
        return Err(units[literals[i].0].err(error));
    }
    // What the functions marked `@validates` say.
    // (Declarations the program does not reach are not checked.)
    let reached = |module: &str| units.iter().any(|u| u.module.name == module);
    let (asks, asked): (Vec<_>, Vec<_>) = asks.into_iter().zip(asked).filter(|(_, (module, ..))| reached(module)).unzip();
    if !asks.is_empty() {
        let answers = compute(before, whole, &asks)?;
        validated(&mut units, &asks, &asked, answers).map_err(|(k, e)| units[k].err(e))?;
    }
    // The Potion bodies of a shared declaration file, on their own (they are
    // checked again in each module that calls them).
    for u in units.iter().filter(|u| !u.lib && u.module.is_extern_only()) {
        let shared = &shareds[u.package];
        let Some(mut m) = bodies_module(&u.module, shared).map_err(|e| u.err(e))? else { continue };
        let locals: Vec<String> = m.externs.iter().map(|e| e.name.clone()).collect();
        let result = resolve::resolve(
            &mut m,
            &|c| names.iter().any(|n| n == c),
            &|c| lib_names.iter().any(|n| n == c),
            &|n| shared.modules.contains_key(n) || locals.iter().any(|l| l == n),
            whole.all_names,
        )
        .and_then(|_| {
            let load = |n: &str| snapshot.iter().find(|s| s.name == n && !s.is_extern_only()).cloned();
            patterns::expand(&mut m, &load).and_then(|_| consts::expand(&mut m, &load))
        })
        .and_then(|_| typecheck::check_with(&mut m, &interfaces[u.package]));
        if let Err(error) = result {
            return Err(u.err(error));
        }
    }

    // Unused functions are type-checked (above) but not compiled.
    // A group's `use` and extern warnings come once, with the first
    // declaration that has them.
    // What each package's `extern rust` code may use.
    let mut rusts = vec![options.rust.clone()];
    for p in packages {
        rusts.push(p.rust_setup().map_err(|e| FileError { path: p.root.join(project::FILE), source: String::new(), error: CompileError::new(e, Default::default()) })?);
    }
    share_uses(&mut units);
    let mut warnings: Vec<Vec<Warning>> = Vec::new();
    let mut given_once: HashSet<(usize, error::Span, String)> = HashSet::new();
    let mut in_group: HashMap<usize, Vec<usize>> = HashMap::new();
    units.iter().enumerate().for_each(|(k, u)| in_group.entry(u.group).or_default().push(k));
    for (k, u) in units.iter().enumerate() {
        let mut siblings: Vec<&ast::Module> = in_group[&u.group].iter().filter(|j| **j != k).map(|&j| &units[j].module).collect();
        let absent: Vec<&ast::Module> =
            lib_mates.iter().filter(|(g, m)| *g == u.group && m.name != u.module.name && !siblings.iter().any(|s| s.name == m.name)).map(|(_, m)| m).collect();
        siblings.extend(absent);
        let mut ws = u.notes.clone();
        for w in typecheck::file_warnings(&u.module, &siblings) {
            if given_once.insert((u.group, w.span, w.message.clone())) {
                ws.push(w);
            }
        }
        // A dependency's warnings are for its authors.
        if u.package != 0 {
            ws.clear();
        }
        if let Some(e) = &u.held.entry {
            ws.clone_from(&e.warnings);
        }
        warnings.push(ws);
    }
    for u in units.iter_mut().filter(|u| u.held.entry.is_none()) {
        let unused: Vec<String> = typecheck::unused_functions(&u.module).iter().map(|f| f.name.clone()).collect();
        u.module.functions.retain(|f| !unused.contains(&f.name));
        // Tests run only in `potion test`: elsewhere they and the test part
        // are left out; there they are exported.
        let tests = &mut u.module.tests;
        if options.tests == Tests::Run {
            for f in u.module.functions.iter_mut().filter(|f| tests.blocks.iter().any(|t| t.function == f.name)) {
                f.visibility = ast::Visibility::Export;
            }
        } else {
            let part = tests.part;
            let blocks = std::mem::take(&mut tests.blocks);
            u.module.functions.retain(|f| !blocks.iter().any(|t| t.function == f.name) && (part.is_none() || Some(f.span.file) != part));
        }
    }
    for u in &mut units {
        u.held.checked = u.held.typed.as_ref().map(|_| cache::slim(&u.module));
    }
    times::step("prepare the code");
    // For `potion doc`: the declarations as written, inline functions too.
    let asts: Vec<Option<Box<ast::Module>>> = units.iter().map(|u| (options.keep_ast && !u.lib).then(|| Box::new(u.module.clone()))).collect();
    // `READ/0` of each exported constant, for Erlang and Elixir.
    for u in &mut units {
        let accessors = consts::accessors(&u.module);
        u.module.functions.extend(accessors);
    }
    // A Rust call stays one of its own package's code wherever the function
    // that makes it is copied to.
    for u in units.iter_mut().filter(|u| u.package > 0) {
        for f in &mut u.module.functions {
            rust_calls_of(&mut f.body, u.package);
        }
    }
    // Calls of inline functions get their bodies; the functions go away.
    if let Err((i, error)) = inline::expand(units.iter_mut().map(|u| &mut u.module).collect()) {
        return Err(units[i].err(error));
    }
    // `annotations<...>(value)` becomes the list it gives.
    if let Err((i, error)) = comptime::run(units.iter_mut().map(|u| &mut u.module).collect()) {
        return Err(units[i].err(error));
    }
    // Rust calls from code on the BEAM go through generated pure functions.
    for u in &mut units {
        rust_wrappers(&mut u.module);
    }
    // `extern rust` calls in the functions that are compiled: Rust, or the
    // function's Potion body.
    let bodies: HashMap<String, ast::Function> = units
        .iter()
        .flat_map(|u| u.module.functions.iter().filter(|f| f.name.starts_with(ast::EXTERN_BODY_PREFIX)).map(|f| (f.name.clone(), f.clone())))
        .collect();
    let mut body_notes: Vec<Vec<String>> = Vec::new();
    for (k, u) in units.iter_mut().enumerate() {
        match lower_rust_calls(&mut u.module, &unit_options(options, &u.path), &rusts, &bodies) {
            Ok((ws, used)) => {
                if let Some(e) = &u.held.entry {
                    body_notes.push(e.bodies.clone());
                    continue;
                }
                warnings[k].extend(ws);
                body_notes.push(used);
            }
            Err(error) => return Err(u.err(error)),
        }
    }

    let copies: Vec<Option<ast::Module>> = units.iter().map(|u| rustgen::native_copies(&u.module)).collect();
    let program: Vec<&ast::Module> = units.iter().zip(&copies).map(|(u, c)| c.as_ref().unwrap_or(&u.module)).collect();
    if let Err((module, error)) = rustgen::check_generics(&program) {
        let u = units.iter().find(|u| u.module.name == module).expect("a module of the program");
        return Err(u.err(error));
    }
    // `potion migrate`: the schema's files and the database entry.
    let migrations = match (&options.sql, project) {
        (Some(setup), Some(project)) => Some(migrations_output(setup, project, units.iter().filter(|u| !u.lib && u.package == 0).map(|u| &u.module), &program)?),
        _ => None,
    };
    // What each module's NIF crate may use: its own package's Rust code, and
    // that of the packages whose functions it has.
    let mut setups: Vec<RustSetup> = Vec::new();
    for u in &units {
        let used = if u.module.functions.iter().any(|f| f.pure) { rustgen::rust_packages(&u.module, &program) } else { Vec::new() };
        setups.push(match used[..] {
            [] => rusts[u.package].clone(),
            [one] => rusts[one].clone(),
            _ => RustSetup::merged(&used.iter().map(|k| &rusts[*k]).collect::<Vec<_>>())
                .map_err(|e| u.err(CompileError::new(format!("{} `{}` calls Rust code of several packages: {e}", u.module.kind(), u.module.name), u.module.span)))?,
        });
    }
    times::step("generate code");
    let mut outputs: Vec<CompileOutput> = units
        .iter()
        .zip(warnings)
        .zip(body_notes)
        .zip(asts)
        .zip(setups)
        .flat_map(|((((u, warnings), body_notes), ast), setup)| {
            if u.module.is_extern_only() {
                return vec![CompileOutput {
                    module: u.path.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default(),
                    forms: String::new(),
                    bridge: String::new(),
                    rust: None,
                    rust_shims: Vec::new(),
                    rust_setup: RustSetup::default(),
                    path: u.path.clone(),
                    source: u.source.clone(),
                    warnings,
                    extern_only: true,
                    kind: "module",
                    parts: Vec::new(),
                    nif: None,
                    bodies: Vec::new(),
                    tests: Vec::new(),
                    lib: false,
                    package: (u.package > 0).then(|| packages[u.package - 1].name.clone()),
                    ast: None,
                }];
            }
            // No values, so no module.
            if u.module.native {
                return Vec::new();
            }
            if let Some(e) = &u.held.entry {
                return e.outputs.iter().map(|o| CompileOutput { source: if o.kind == "native" { String::new() } else { u.source.clone() }, ast: ast.clone().filter(|_| o.kind != "native"), ..o.clone() }).collect();
            }
            let (held_warnings, held_bodies) = (warnings.clone(), body_notes.clone());
            let unit = unit_options(options, &u.path);
            let options: &Options = &unit;
            let plan = rustgen::plan(&u.module, &program, options.beam_fallback, options.no_nif);
            let native = rustgen::generate(&u.module, &program, options.beam_fallback, &plan, &setup);
            let (rust, rust_shims) = match native {
                Some(n) => (Some(n.code), n.shims),
                None => (None, Vec::new()),
            };
            // The native functions' module, named after this build of them.
            let has_pure = u.module.functions.iter().any(|f| f.pure);
            let nif = has_pure.then(|| nif_module_name(&u.module.name, rust.as_deref().unwrap_or(""), &setup));
            let rust = match (&rust, &nif) {
                (Some(code), Some(n)) => {
                    let init = |m: &str| format!("rustler::init!(\"{}\")", m.replace('\\', "\\\\").replace('"', "\\\""));
                    Some(code.replace(&init(&codegen::beam_module(&u.module.name)), &init(&codegen::beam_module(n))))
                }
                _ => rust,
            };
            let native_output = nif.as_ref().map(|n| CompileOutput {
                module: n.clone(),
                forms: codegen::nif_forms(&u.module, n, options.beam_fallback, &plan, options.beam_fallback && !options.no_nif && !plan.strict.is_empty()),
                bridge: String::new(),
                rust: None,
                rust_shims: Vec::new(),
                rust_setup: RustSetup::default(),
                path: u.path.clone(),
                source: String::new(),
                warnings: Vec::new(),
                extern_only: false,
                kind: "native",
                parts: Vec::new(),
                nif: None,
                bodies: Vec::new(),
                tests: Vec::new(),
                lib: u.lib,
                package: (u.package > 0).then(|| packages[u.package - 1].name.clone()),
                ast: None,
            });
            let main = CompileOutput {
                module: u.module.name.clone(),
                forms: codegen::generate(
                    &u.module,
                    &shown_path(&u.path, options),
                    options.beam_fallback,
                    &plan,
                    if u.package == 0 { options.version.as_deref() } else { Some(packages[u.package - 1].version.as_str()) },
                    nif.as_deref(),
                ),
                bridge: codegen::bridge(&u.module, &shown_path(&u.path, options)),
                rust,
                rust_shims,
                rust_setup: setup,
                path: u.path.clone(),
                source: u.source.clone(),
                warnings,
                extern_only: false,
                kind: u.module.kind(),
                parts: u.parts.clone(),
                nif,
                bodies: body_notes,
                tests: u
                    .module
                    .tests
                    .blocks
                    .iter()
                    .map(|t| TestInfo {
                        name: t.name.clone(),
                        function: t.function.clone(),
                        path: u.parts.get(t.span.file as usize).map(|(p, _)| p.clone()).unwrap_or_else(|| u.path.clone()),
                        line: t.span.line,
                        col: t.span.col,
                    })
                    .collect(),
                lib: u.lib,
                package: (u.package > 0).then(|| packages[u.package - 1].name.clone()),
                ast: ast.clone(),
            };
            let outputs: Vec<CompileOutput> = std::iter::once(main).chain(native_output).collect();
            if let (Some(c), Some(key), Some(typed), Some(checked)) = (whole.cache, u.held.key, &u.held.typed, &u.held.checked) {
                let entry = cache::Entry {
                    typed: typed.clone(),
                    checked: checked.clone(),
                    recursive: cache::recursive(typed),
                    names: u.held.names.clone(),
                    warnings: if u.lib { Vec::new() } else { held_warnings },
                    outputs: outputs.iter().map(|o| CompileOutput { source: String::new(), ast: None, warnings: if u.lib { Vec::new() } else { o.warnings.clone() }, ..o.clone() }).collect(),
                    bodies: held_bodies,
                    calls: (*u.held.calls).clone(),
                };
                c.borrow_mut().put(key, &entry);
            }
            outputs
        })
        .collect();
    times::step("choose what the program needs");
    // What `@Allow` and potion.toml allow of the program's own warnings,
    // those of a file (of a group) together.
    let off = project.map_or(&[][..], |p| &p.allowed);
    let mut files: HashMap<&Path, (Vec<allow::Allow>, Vec<&mut Vec<Warning>>)> = HashMap::new();
    for u in units.iter().filter(|u| u.package == 0 && !u.lib) {
        files.entry(&u.path).or_default().0.extend(u.module.allows.iter().cloned());
    }
    for o in outputs.iter_mut().filter(|o| o.package.is_none() && !o.lib && o.kind != "native") {
        if let Some((_, given)) = files.get_mut(o.path.as_path()) {
            given.push(&mut o.warnings);
        }
    }
    for (allows, mut given) in files.into_values() {
        allow::apply(&mut given, &allows, off, true);
    }
    outputs.extend(migrations);
    if project.is_some() && (options.sql.is_some() || !declared_types.is_empty()) {
        outputs.push(runtime_output(codegen::SQL_TYPES_MODULE, codegen::sql_types_forms(&declared_types)));
    }
    // The run-time modules, and the lib modules only they call: kept if a
    // kept module (or a run-time module of Erlang) names them.
    let on_demand: HashSet<&String> = on_demand.iter().collect();
    let mut kept: Vec<bool> = outputs.iter().map(|o| !on_demand.contains(&o.module) || options.runtime.contains(&o.module)).collect();
    loop {
        let runtimes = runtime_outputs(outputs.iter().zip(&kept).filter(|(_, k)| **k).map(|(o, _)| o), options);
        let named: Vec<bool> = outputs
            .iter()
            .zip(&kept)
            .map(|(o, k)| {
                // (Kept already: no need to look.)
                if *k {
                    return true;
                }
                let atom = codegen::atom(&codegen::beam_module(&o.module));
                outputs.iter().zip(&kept).filter(|(_, k)| **k).map(|(p, _)| p).chain(&runtimes).any(|p| p.forms.contains(&atom))
            })
            .collect();
        if named == kept {
            break;
        }
        kept = named;
    }
    let outputs: Vec<CompileOutput> = outputs.into_iter().zip(kept).filter(|(_, k)| *k).map(|(o, _)| o).collect();
    let runtimes = runtime_outputs(outputs.iter(), options);
    let mut outputs: Vec<CompileOutput> = outputs.into_iter().chain(runtimes).collect();
    if marked {
        own::finish(&mut outputs);
    }
    Ok(outputs)
}

/// The module `potion migrate` runs ([`codegen::migrations_forms`]): the
/// schema files of `setup`, split into statements, and the database entry
/// of the program's supervisors (`own`): the one there is, or the one
/// `migrate.database` names. A name that is no entry is an error here; no
/// entry, or several without a name, is one when `potion migrate` runs.
fn migrations_output<'a>(setup: &sql::Setup, project: &project::Project, own: impl Iterator<Item = &'a ast::Module>, program: &[&ast::Module]) -> Result<CompileOutput, FileError> {
    let toml = project.root.join(project::FILE);
    let toml_error = |message: String| FileError { path: toml.clone(), source: String::new(), error: CompileError::new(message, Default::default()) };
    let mut entries: Vec<codegen::MigrationEntry> = Vec::new();
    for m in own {
        for c in m.supervisor.iter().flat_map(|s| &s.children) {
            let database = c.extern_server
                && c.keys.is_empty()
                && program.iter().any(|s| s.name == c.ty && s.implements.iter().any(|(t, _)| matches!(t, ast::Type::Interface(n, _) if n == ast::SQL_DATABASE)));
            if database {
                entries.push(codegen::MigrationEntry { supervisor: m.name.clone(), child: c.name.clone(), server: c.ty.clone() });
            }
        }
    }
    let label = |e: &codegen::MigrationEntry| format!("{}.{}", e.supervisor, e.child);
    let listed = |es: &[codegen::MigrationEntry]| es.iter().map(|e| format!("`{}`", label(e))).collect::<Vec<_>>().join(", ");
    let entry = match &setup.database {
        Some(name) => match entries.iter().find(|e| label(e) == *name) {
            Some(e) => Ok(e.clone()),
            None if entries.is_empty() => return Err(toml_error(format!("[sql] `migrate.database = \"{name}\"`: no supervisor has a database entry (an extern server that implements `SqlDatabase`)"))),
            None => return Err(toml_error(format!("[sql] `migrate.database = \"{name}\"`: there is no database entry `{name}` (there is {})", listed(&entries)))),
        },
        None => match entries.as_slice() {
            [e] => Ok(e.clone()),
            [] => Err("no supervisor has a database entry to apply the schema to: an extern server that implements `SqlDatabase`, such as `Postgres(url: Env.require(\"DATABASE_URL\")) as Db;` in `supervisor App`".to_string()),
            more => Err(format!("the supervisors have several database entries ({}): name the one to apply the schema to with `migrate.database = \"{}\"` under [sql] in {}", listed(more), label(&more[0]), project::FILE)),
        },
    };
    let mut files = Vec::new();
    for (path, text) in &setup.files {
        let statements = sql::split_statements(text).map_err(|error| FileError { path: path.clone(), source: text.clone(), error })?;
        files.push(codegen::MigrationFile { name: path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(), text: text.clone(), statements });
    }
    Ok(runtime_output(codegen::MIGRATIONS_MODULE, codegen::migrations_forms(&entry, &files)))
}

/// A module the compiler makes for the build (`Potion.migrations@`).
fn runtime_output(module: &str, forms: String) -> CompileOutput {
    CompileOutput {
        module: module.trim_start_matches("Potion.").to_string(),
        forms,
        bridge: String::new(),
        rust: None,
        rust_shims: Vec::new(),
        rust_setup: RustSetup::default(),
        path: PathBuf::from(format!("{module}.erl")),
        source: String::new(),
        warnings: Vec::new(),
        extern_only: false,
        kind: "runtime",
        parts: Vec::new(),
        nif: None,
        bodies: Vec::new(),
        tests: Vec::new(),
        lib: false,
        package: None,
        ast: None,
    }
}

/// The lib's run-time modules `names` (`"monitor@"` for `Potion.monitor@`)
/// and what they call, compiled apart from any program, for the tools that
/// load them themselves (`potion repl`, `potion watch`, a release's
/// `update`).
pub fn runtime_modules(names: &[&str]) -> Result<Vec<CompileOutput>, String> {
    let options = Options { runtime: names.iter().map(|n| n.to_string()).collect(), ..Default::default() };
    compile_sources_with(Vec::new(), &[], &options).map_err(|e| e.render())
}

/// Writes the [`runtime_modules`] `names` to `forms_dir` and compiles them
/// to `out_dir`, together with the `tools`: modules written in Erlang, each
/// with its abstract format.
pub fn write_runtime_modules(names: &[&str], tools: &[(&str, &str)], forms_dir: &Path, out_dir: &Path) -> Result<(), String> {
    let failed = |e: std::io::Error| format!("error: {}: {e}", forms_dir.display());
    let mut forms = Vec::new();
    for (module, text) in tools {
        let path = forms_dir.join(format!("{module}.abstr"));
        std::fs::write(&path, text).map_err(failed)?;
        forms.push(path);
    }
    for out in runtime_modules(names)? {
        forms.push(write_forms(&out, forms_dir).map_err(failed)?);
    }
    erlc_all(&forms, out_dir)
}

/// The run-time modules written in Erlang that `outputs` call.
fn runtime_outputs<'a>(outputs: impl Iterator<Item = &'a CompileOutput> + Clone, options: &Options) -> Vec<CompileOutput> {
    let runtime = |module: &str, forms: &str, file: &str| CompileOutput {
        module: module.trim_start_matches("Potion.").to_string(),
        forms: forms.to_string(),
        bridge: String::new(),
        rust: None,
        rust_shims: Vec::new(),
        rust_setup: RustSetup::default(),
        path: PathBuf::from(file),
        source: String::new(),
        warnings: Vec::new(),
        extern_only: false,
        kind: "runtime",
        parts: Vec::new(),
        nif: None,
        bodies: Vec::new(),
        tests: Vec::new(),
        lib: false,
        package: None,
        ast: None,
    };
    let mut runtimes = Vec::new();
    // `potion test`: the runner, which takes errors apart as `try` does
    // (with `Potion.monitor@`).
    if options.tests == Tests::Run {
        runtimes.push(runtime(codegen::TEST_MODULE, codegen::TEST_FORMS, "test.erl"));
    }
    let helper = format!("'{}'", codegen::ERLANG_HELPER_MODULE);
    if outputs.clone().any(|o| o.forms.contains(&helper)) {
        runtimes.push(runtime(codegen::ERLANG_HELPER_MODULE, codegen::ERLANG_HELPER_FORMS, "erlang.erl"));
    }
    runtimes
}

/// Where module `name` lives: `<name>.potion` next to `from_file`, else in the
/// first `search` directory that has it.
///
/// The file name must match exactly, also on a case-insensitive disk (macOS):
/// `Math.potion` is not found for `math`, so `math` and `Math` stay different
/// modules everywhere.
pub fn find_module(from_file: &Path, name: &str, search: &[PathBuf]) -> Option<PathBuf> {
    let file = format!("{name}.potion");
    let here = from_file.parent().map(|d| d.to_path_buf());
    here.into_iter().chain(search.iter().cloned()).map(|d| d.join(&file)).find(|p| disk::exact_file(p))
}

/// Checks a file of `lib/` (`Core.potion` may declare `native type`s and
/// `native function`s) against the other lib modules, as the editor does.
pub fn check_lib_file(source: &str) -> Result<ast::Module, CompileError> {
    let mut module = parser::parse_lib(lexer::lex(source)?, true)?;
    // Lib structs (`Date`) are known by name in every lib module.
    let names: Vec<String> = builtin::modules().iter().map(|m| m.name.clone()).collect();
    let resolved: Vec<ast::Module> = builtin::modules()
        .iter()
        .map(|m| {
            let mut m = m.clone();
            let locals: Vec<String> = m.externs.iter().map(|e| e.name.clone()).collect();
            resolve::resolve(&mut m, &|c| names.iter().any(|n| n == c), &|_| true, &|n| locals.iter().any(|l| l == n), None)?;
            Ok(m)
        })
        .collect::<Result<_, CompileError>>()?;
    let load = |n: &str| resolved.iter().find(|m| m.name == n).map(|m| Rc::new(m.clone()));
    let locals: Vec<String> = module.externs.iter().map(|e| e.name.clone()).collect();
    resolve::resolve(&mut module, &|c| names.iter().any(|n| n == c), &|_| true, &|n| locals.iter().any(|l| l == n), None)?;
    resolve::qualified_types(&mut module, &load)?;
    let mut others: typecheck::Interfaces = typecheck::Interfaces::new();
    for m in resolved.iter().filter(|m| m.name != module.name) {
        let mut m = m.clone();
        resolve::qualified_types(&mut m, &load)?;
        others.insert(m.name.clone(), typecheck::interface(&m));
    }
    typecheck::check_with(&mut module, &others)?;
    Ok(module)
}

const PORTABLE_LIB_ONLY: &str = "`portable` is only for lib functions for now: a pure function (`pure function`) runs natively too";

/// Type-checks one file, loading the modules it calls from disk. Meant for
/// editors: errors in the dependencies are reported at the call site.
///
/// Scans the project for shared extern declarations on every call; an editor
/// can keep an [`externs::ExternIndex`] and call [`check_file_with`] instead.
pub fn check_file(path: &Path, source: &str, search: &[PathBuf]) -> Result<ast::Module, CompileError> {
    check_file_with(path, source, search, &index_for(path, search)?)
}

/// The index [`check_file_with`] needs for `path`: a project scan if a
/// `potion.toml` is at or above it (and lists its directory as a source),
/// otherwise a scan of its directory and `search`.
pub fn index_for(path: &Path, search: &[PathBuf]) -> Result<externs::ExternIndex, CompileError> {
    match project::Project::find(path) {
        Some(Err(e)) => Err(CompileError::new(e, Default::default())),
        Some(Ok(p)) if p.contains(path) || p.in_test_dir(path) || !path.exists() => Ok(externs::ExternIndex::scan_project(&p)),
        _ => Ok(externs::ExternIndex::scan(&externs::project_roots(&[path], search), &[])),
    }
}

/// [`check_file`] with a ready [`externs::ExternIndex`] (from
/// [`externs::ExternIndex::scan`]); `source` replaces `path`'s text in it.
pub fn check_file_with(
    path: &Path,
    source: &str,
    search: &[PathBuf],
    index: &externs::ExternIndex,
) -> Result<ast::Module, CompileError> {
    check_file_open(path, source, &[], search, index)
}

/// Compiles the program that `path` is of, as far as `options` wants it, with
/// the texts of open files in place of those on disk, and gives what `take`
/// finds then. (In a thread of its own: this one is checking a file, and what
/// it knows of types stays as it is.)
fn compile_around<T: Send>(path: &Path, source: &str, open: &[(PathBuf, String)], search: &[PathBuf], options: Options, take: fn() -> T) -> Result<T, FileError> {
    let mut texts = open.to_vec();
    texts.retain(|(p, _)| !disk::same(p, path));
    texts.push((path.to_path_buf(), source.to_string()));
    let compile = move || -> Result<T, FileError> {
        let options = Options { texts, ..options };
        match project::Project::find(path) {
            Some(Ok(project)) => compile_project(&project, &Options { tests: if partial::is_test_file(path) || project.in_test_dir(path) { Tests::Check } else { Tests::Leave }, ..options })?,
            _ => compile_sources_with(vec![(path.to_path_buf(), source.to_string())], search, &options)?,
        };
        Ok(take())
    };
    let failed = || FileError { path: path.to_path_buf(), source: source.to_string(), error: CompileError::new("the compiler stopped", Default::default()) };
    std::thread::scope(|s| std::thread::Builder::new().stack_size(64 << 20).spawn_scoped(s, compile).ok()?.join().ok()).unwrap_or_else(|| Err(failed()))
}

/// What the functions marked `@validates` say of the annotations in `module`,
/// the file `path` checked alone, where they have to run (the first that is
/// wrong). Answers are kept until [`forget_answers`]. Nothing is said when
/// they cannot run: a build does.
fn validate_alone(module: &ast::Module, me: u32, path: &Path, source: &str, open: &[(PathBuf, String)], search: &[PathBuf]) -> Result<(), CompileError> {
    let mut asks: Vec<(String, &ast::Ask, &ast::Annotation)> = Vec::new();
    let mine: Vec<&str> = std::iter::once(module).chain(&module.structs).map(|m| m.name.as_str()).collect();
    for m in std::iter::once(module).chain(&module.structs) {
        for a in m.annotations.iter().filter(|a| a.span.file == me) {
            for ask in &a.asks {
                // (Without the places in the text. The function may be in this
                // very text.)
                let args = format!("{:?}", ask.args);
                let args: String = args.split("Span {").enumerate().map(|(i, t)| if i == 0 { t } else { t.split_once('}').map_or("", |(_, rest)| rest) }).collect();
                let text = if mine.contains(&ask.module.as_str()) { source } else { "" };
                asks.push((format!("{} {} {} {args} {text}", path.parent().unwrap_or(path).display(), ask.module, ask.function), ask, a));
            }
        }
    }
    let unknown: Vec<&(String, &ast::Ask, &ast::Annotation)> = asks.iter().filter(|(key, ..)| embed::known_answer(key).is_none()).collect();
    if !unknown.is_empty() {
        let options = Options { asked: unknown.iter().map(|(_, ask, _)| (*ask).clone()).collect(), ..Default::default() };
        let Ok(answers) = compile_around(path, source, open, search, options, embed::take_answers) else { return Ok(()) };
        embed::keep_answers(unknown.iter().map(|(key, ..)| key.clone()).zip(answers));
    }
    for (key, ask, a) in &asks {
        if let Some(message) = embed::known_answer(key).and_then(|answer| wrong(ask, &a.name, answer)) {
            return Err(CompileError::new(message, a.span));
        }
    }
    Ok(())
}

/// Forgets what functions marked `@validates` said (another file changed).
pub fn forget_answers() {
    embed::forget();
}

/// [`check_file_with`] where `open` holds the texts of files an editor has
/// open (and maybe not saved): for the other parts of a `partial`
/// declaration they replace the text on disk. Other entries are ignored.
pub fn check_file_open(
    path: &Path,
    source: &str,
    open: &[(PathBuf, String)],
    search: &[PathBuf],
    index: &externs::ExternIndex,
) -> Result<ast::Module, CompileError> {
    let _asked_once = disk::keep();
    // The lib's recursive types are defined before the program's.
    builtin::modules();
    let _reading = {
        let (path, source, open, search) = (path.to_path_buf(), source.to_string(), open.to_vec(), search.to_vec());
        embed::Checking::new(Box::new(move || {
            compile_around(&path, &source, &open, &search, Options { only_embedded: true, ..Default::default() }, embed::take_found)
        }))
    };
    // The other files of its group, for `partial` declarations.
    let group: Vec<(PathBuf, String)> = {
        let mut g: Vec<(PathBuf, String)> = partial::group_on_disk(path)
            .into_iter()
            .filter(|p| !disk::same(p, path))
            .map(|p| {
                let s = match open.iter().find(|(o, _)| disk::same(o, &p)) {
                    Some((_, text)) => text.clone(),
                    None => std::fs::read_to_string(&p).unwrap_or_default(),
                };
                (p, s)
            })
            .collect();
        // An open part not saved yet.
        for (o, text) in open {
            if partial::same_group(o, path) && !disk::same(o, path) && !g.iter().any(|(p, _)| disk::same(p, o)) {
                g.push((o.clone(), text.clone()));
            }
        }
        g.push((path.to_path_buf(), source.to_string()));
        partial::order_group(&mut g);
        g
    };
    let me = group.iter().position(|(p, _)| p == path).unwrap_or(0) as u32;
    // An error in another file of the group: said here, at the top.
    let here = |mut e: CompileError| {
        if e.span.file != me {
            let file = group.get(e.span.file as usize).and_then(|(p, _)| p.file_name()).map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
            e.message = format!("{} (in {file}:{}:{})", e.message, e.span.line, e.span.col);
            e.span = error::Span { line: 1, col: 1, file: me };
        }
        e
    };
    let test_dir = matches!(project::Project::find(path), Some(Ok(p)) if p.in_test_dir(path));
    let (decls, _) = if group.len() > 1 {
        partial::parse_group_in(&group, builtin::prelude(), test_dir).map_err(here)?
    } else {
        let mut decls = parser::parse(lexer::lex(source)?)?.split();
        for d in &mut decls {
            embed::read(d, path)?;
            d.tests.dir = test_dir;
        }
        (decls, Vec::new())
    };
    // This file's declarations, and the `partial` ones it has a part of (a
    // test part too).
    let mine = |d: &ast::Module| {
        d.span.file == me
            || ((d.partial || d.tests.part.is_some()) && (d.functions.iter().any(|f| f.span.file == me) || d.types.iter().any(|t| t.span.file == me)))
    };
    let mut decls: Vec<ast::Module> = decls.into_iter().filter(mine).collect();
    // `[application] config` of potion.toml names a function of this file.
    let config = project::Project::find(path).and_then(|p| p.ok()).filter(|_| !test_dir).and_then(|p| p.config);
    if let Some((module, name)) = &config {
        if let Some(d) = decls.iter_mut().find(|d| d.name == *module) {
            config::function(d, name).map(drop).map_err(here)?;
        }
    }
    if decls.is_empty() {
        return Err(CompileError::new("nothing to check", error::Span { line: 1, col: 1, file: me }));
    }
    // A package's declarations are in its namespace.
    if let Some(Ok(p)) = project::Project::find(path).filter(|_| !test_dir && !partial::is_test_file(path)) {
        if p.package.is_some() {
            for d in decls.iter().filter(|d| d.span.file == me) {
                if let Some(error) = namespace_error(&p, d, source) {
                    return Err(error);
                }
            }
        }
    }
    if !builtin::is_lib_path(path) && !path.components().any(|c| c.as_os_str() == "lib") {
        if let Some(f) = decls.iter().flat_map(|d| &d.functions).find(|f| f.portable && f.span.file == me) {
            return Err(CompileError::new(PORTABLE_LIB_ONLY, f.span));
        }
    }
    // Only tests use the modules of the `test/` folder.
    if let Some(Ok(p)) = project::Project::find(path).filter(|_| !test_dir) {
        for d in &decls {
            for (name, span) in remote_modules(d).into_iter().chain(resolve::type_modules(d)) {
                let files = index.module_files(&name);
                if !files.is_empty() && files.iter().all(|f| p.in_test_dir(f)) {
                    return Err(here(CompileError::new(format!("`{name}` is in the `test/` folder: only tests can use it"), span)));
                }
            }
        }
    }
    let mut whole = decls[0].clone();
    whole.structs = decls[1..].to_vec();
    whole.externs.retain(|e| e.span.file == me);
    let index = index.with_file(path, &whole);
    let mut checked = Vec::new();
    for d in &decls {
        checked.push(check_declaration(path, source, search, &index, d.clone(), &decls).map_err(here)?);
    }
    if let Some((module, name)) = &config {
        if let Some(d) = checked.iter_mut().find(|d| d.name == *module) {
            config::function(d, name).and_then(config::check).map_err(here)?;
        }
    }
    let mut main = checked.remove(0);
    for s in &mut checked {
        for (i, u) in s.uses.iter_mut().enumerate() {
            if let Some(m) = main.uses.get_mut(i) {
                m.used |= u.used;
            }
            u.used = true;
            u.known = true;
        }
    }
    main.structs = checked;
    validate_alone(&main, me, path, source, open, search).map_err(here)?;
    Ok(main)
}

/// The error for a declaration of package `package` outside its namespace
/// (`namespace GeoTools;` or below, or the one module `GeoTools`), on the
/// declaration's name in `source`, the text of its file (the part its span
/// names). Extern-only files are free.
pub fn namespace_error(package: &project::Project, module: &ast::Module, source: &str) -> Option<CompileError> {
    if package.package.is_none() || module.is_extern_only() || parser::is_block(&module.name) {
        return None;
    }
    let ns = package.namespace();
    let name = &module.name;
    if name == &ns || name.starts_with(&format!("{ns}.")) && module.namespace.is_some() {
        return None;
    }
    // The name after the keyword: `module Lone`, `export struct Lone(...)`.
    let short = name.rsplit('.').next().unwrap_or(name);
    let span = Some(())
        .map(|()| {
            let start: usize = source.split_inclusive('\n').take(module.span.line.saturating_sub(1)).map(str::len).sum::<usize>() + module.span.col.saturating_sub(1);
            let rest = source.get(start..)?;
            let word = |b: Option<u8>| b.is_some_and(|b| b.is_ascii_alphanumeric() || b == b'_');
            let at = rest.match_indices(short).map(|(i, _)| i).find(|&i| !word(i.checked_sub(1).map(|k| rest.as_bytes()[k])) && !word(rest.as_bytes().get(i + short.len()).copied()))?;
            let before = &source[..start + at];
            let line = before.matches('\n').count() + 1;
            let col = before.rsplit('\n').next().unwrap_or("").chars().count() + 1;
            Some(error::Span { line, col, file: module.span.file })
        })
        .flatten()
        .unwrap_or(module.span);
    Some(CompileError::new(
        format!(
            "`{name}` is outside the namespace of package `{}`: its declarations are in `namespace {ns};` or below it (`namespace {ns}.Shapes;`), or one module is named `{ns}`",
            package.name
        ),
        span,
    ))
}

/// A declaration ready for the type checker.
struct Ready {
    module: ast::Module,
    /// What it sees of the other declarations.
    interfaces: typecheck::Interfaces,
    /// Those of them with an exported function whose return type is not
    /// written, and the files they are in.
    open: Vec<(String, PathBuf)>,
}

/// [`check_file_with`] for one declaration of the file; `file` holds them all.
fn check_declaration(
    path: &Path,
    source: &str,
    search: &[PathBuf],
    index: &externs::ExternIndex,
    module: ast::Module,
    file: &[ast::Module],
) -> Result<ast::Module, CompileError> {
    // A shared declaration file: its Potion bodies, checked as a module.
    let extern_file = module.is_extern_only();
    let mut ready = ready_declaration(path, source, search, index, module, file)?;
    if !ready.open.is_empty() {
        find_open_returns(&mut ready, path, source, search, index, file);
    }
    let Ready { mut module, interfaces, .. } = ready;
    typecheck::check_with(&mut module, &interfaces)
        .map_err(|e| with_skipped_note(e, index))
        .map_err(|e| if index.by_content { by_content_wording(e) } else { e })?;
    if !module.migrations.is_empty() {
        let version = path.parent().and_then(project::Project::find).and_then(|r| r.ok()).map(|p| p.version);
        migrate::check(&module, version.as_deref())?;
        effects::check_alone(&module, &|name| read_checked(name, path, source, search, index, &module, file))?;
    }
    // The file's own inline functions: recursion and what exported ones call.
    // (And annotations of values whose struct is not known.)
    let mut own = module.clone();
    inline::expand(vec![&mut own]).map_err(|(_, e)| e)?;
    comptime::run(vec![&mut own]).map_err(|(_, e)| e)?;
    let setup = match project::Project::find(path) {
        Some(Ok(p)) => p.rust_setup().unwrap_or_default(),
        _ => RustSetup::default(),
    };
    module.notes = rust_body_warnings(&module, &setup);
    if extern_file {
        module.name.clear();
        module.functions.clear();
    }
    Ok(module)
}

/// The program's module `name`, checked, as a `migrate` block of `from` in
/// file `path` needs it. (`None` for one that is wrong: its own file says so.)
fn read_checked(name: &str, path: &Path, source: &str, search: &[PathBuf], index: &externs::ExternIndex, from: &ast::Module, file: &[ast::Module]) -> Option<ast::Module> {
    let decls;
    let (at, source, file) = if file.iter().any(|d| d.name == name) {
        (path.to_path_buf(), source.to_string(), file)
    } else {
        let at = if index.by_content { index.module_files(name).first().map(|p| p.to_path_buf()) } else { find_declared(path, from, name, search) }?;
        decls = partial::read_group(&at, builtin::prelude())?;
        (at.clone(), std::fs::read_to_string(&at).ok()?, &decls[..])
    };
    let mut module = file.iter().find(|d| d.name == name)?.clone();
    // (Its own blocks are checked with its own file.)
    module.migrations.clear();
    check_declaration(&at, &source, search, index, module, file).ok()
}

/// Finds the return types that the functions `main` calls in other modules
/// do not write: those modules are read like `main` (and the ones they need,
/// and so on), then each round finds the types that need only functions of
/// known types. An error in one of them is its own: what it leaves open is
/// an error in `main` only where `main` uses it.
fn find_open_returns(main: &mut Ready, path: &Path, source: &str, search: &[PathBuf], index: &externs::ExternIndex, file: &[ast::Module]) {
    let mut others: Vec<Ready> = Vec::new();
    let mut read: Vec<String> = vec![main.module.name.clone()];
    let mut wanted = main.open.clone();
    while let Some((name, at)) = wanted.pop() {
        if read.contains(&name) {
            continue;
        }
        read.push(name.clone());
        let decls;
        let (source, file) = if disk::same(&at, path) {
            (source.to_string(), file)
        } else {
            decls = partial::read_group(&at, builtin::prelude()).unwrap_or_default();
            (std::fs::read_to_string(&at).unwrap_or_default(), &decls[..])
        };
        let Some(module) = file.iter().find(|d| d.name == name) else { continue };
        if let Ok(ready) = ready_declaration(&at, &source, search, index, module.clone(), file) {
            wanted.extend(ready.open.iter().cloned());
            others.push(ready);
        }
    }
    // A type found may name a struct that only the other module sees.
    let all: Vec<(String, typecheck::Interface)> =
        others.iter().flat_map(|r| r.interfaces.iter().filter(|(n, _)| !main.interfaces.contains_key(*n))).map(|(n, i)| (n.clone(), i.clone())).collect();
    for (n, i) in all {
        if !main.interfaces.contains_key(&n) {
            main.interfaces.insert(n, i);
        }
    }
    for r in &mut others {
        for (n, i) in main.interfaces.iter() {
            if !r.interfaces.contains_key(n) {
                r.interfaces.insert(n.clone(), i.clone());
            }
        }
    }
    // `main`'s own exported functions take part: the others may call them.
    let mut rest = vec![Ready { module: main.module.clone(), interfaces: std::mem::take(&mut main.interfaces), open: Vec::new() }];
    rest.append(&mut others);
    loop {
        let mut any = false;
        for k in 0..rest.len() {
            if !rest[k].module.functions.iter().any(|f| f.infer) {
                continue;
            }
            let r = &mut rest[k];
            if !typecheck::find_returns(&mut r.module, &r.interfaces).unwrap_or(false) {
                continue;
            }
            any = true;
            for (name, iface) in typecheck::interfaces_of(&rest[k].module) {
                rest.iter_mut().filter(|r| r.module.name != name).for_each(|r| {
                    r.interfaces.insert(name.clone(), iface.clone());
                });
            }
        }
        if !any {
            break;
        }
    }
    main.interfaces = rest.swap_remove(0).interfaces;
}

/// Reads what a declaration needs of the others, up to its type check.
fn ready_declaration(
    path: &Path,
    source: &str,
    search: &[PathBuf],
    index: &externs::ExternIndex,
    mut module: ast::Module,
    file: &[ast::Module],
) -> Result<Ready, CompileError> {
    let own_name = module.name.clone();
    let shared = index.shared();
    // Another declaration, with the shared extern structs it can name.
    let given = |mut m: ast::Module| {
        give_shared_structs(&mut m, &shared);
        m
    };
    let sibling = |c: &str| file.iter().find(|m| m.name == c && m.name != own_name).cloned().map(given);
    let calls = remote_modules(&module);
    let used: Vec<String> = calls.iter().map(|(n, _)| n.clone()).collect();
    let mut named = calls.clone();
    named.extend(resolve::type_modules(&module));
    if let Some(error) = shared.collision_for(path, &module, &used) {
        return Err(error);
    }
    shared.check_local(&module)?;
    if let Some(m) = bodies_module(&module, &shared)? {
        module = m;
    }
    inject_extern_bodies(&mut module, &shared)?;
    give_shared_structs(&mut module, &shared);
    // Its extern structs: declared once, and not named like a Potion
    // declaration or a lib module.
    // Those of the other files, `export` or not (and this file's, as they come).
    let mut elsewhere: HashMap<String, (ast::ExternStruct, PathBuf)> = index
        .structs
        .iter()
        .filter(|(_, p)| !disk::same(p, path) && !module.parts.iter().any(|q| disk::same(p, q)))
        .map(|(s, p)| (s.name.clone(), (s.clone(), p.clone())))
        .collect();
    for (st, part) in module.externs.iter().filter_map(|e| e.structure.as_ref().map(|s| (s, e.span.file))) {
        let here = module.parts.get(part as usize).map_or(path, |p| p.as_path());
        if let Some(c) = externs::struct_collision(&elsewhere, st, here) {
            return Err(CompileError::new(c.message, c.span));
        }
        elsewhere.insert(st.name.clone(), (st.clone(), here.to_path_buf()));
        let lib = builtin::modules().iter().any(|m| m.name == st.name);
        let other = if lib {
            None
        } else if let Some(m) = file.iter().find(|m| m.name == st.name) {
            Some((m.kind().to_string(), None))
        } else {
            let found = if index.by_content { index.module_files(&st.name).first().map(|p| p.to_path_buf()) } else { find_declared(path, &module, &st.name, search) };
            found.map(|p| ("a declaration".to_string(), Some((p, 0))))
        };
        if let Some(error) = extern_struct_name_error(st, other, lib) {
            return Err(error);
        }
    }
    if index.by_content {
        let files = index.module_files(&module.name);
        // Each package has blocks of its own, and so has the `test/` folder.
        let home = |p: &Path| project::Project::find(p).and_then(|r| r.ok()).map(|r| (r.root.clone(), r.in_test_dir(p)));
        let block = parser::is_block(&module.name).then(|| home(path));
        let apart = |p: &Path| block.as_ref().is_some_and(|mine| *mine != home(p));
        if let Some(other) = files.iter().find(|p| !disk::same(p, path) && !apart(p) && !((module.partial || module.tests.part.is_some()) && partial::same_group(p, path))) {
            let message = if module.name == provide::MODULE {
                format!("a project has one `provide` block, and {} has one too", other.display())
            } else {
                format!("{} `{}` is also defined in {}", module.kind(), module.name, other.display())
            };
            return Err(CompileError::new(message, module.span));
        }
    }
    // The lib modules that a module of the program replaces, in the program:
    // the lib and the packages mean the lib's, by a name of its own.
    let root = |p: &Path| project::Project::find(p).and_then(|r| r.ok()).map(|p| p.root);
    let my_root = root(path);
    let replaced: Vec<(String, String)> = builtin::modules()
        .iter()
        .filter(|m| {
            file.iter().any(|d| d.name == m.name && !d.is_extern_only())
                || if index.by_content {
                    index.module_files(&m.name).iter().any(|p| root(p) == my_root)
                } else {
                    find_declared(path, &module, &m.name, search).is_some()
                }
        })
        .map(|m| (m.name.clone(), format!("{}{}", m.name, own::LIB_MARK)))
        .collect();
    // Which full names the calls may mean, and where those modules are.
    let mut found: HashMap<String, PathBuf> = HashMap::new();
    for (name, _) in &named {
        for c in resolve::candidates(&module, name) {
            if c == module.name || found.contains_key(&c) || sibling(&c).is_some() {
                continue;
            }
            let file = if index.by_content {
                index.module_files(&c).first().map(|p| p.to_path_buf())
            } else {
                find_declared(path, &module, &c, search)
            };
            if let Some(file) = file {
                found.insert(c, file);
            }
        }
    }
    // The lib modules that no file replaces.
    let me = module.clone();
    let lib_module = |c: &str| -> Option<&'static ast::Module> {
        if let Some(c) = c.strip_suffix(own::LIB_MARK) {
            return builtin::modules().iter().find(|m| m.name == c);
        }
        builtin::modules().iter().find(|m| {
            m.name == c
                && !found.contains_key(c)
                && c != me.name
                && !shared.modules.contains_key(c)
                && !me.externs.iter().any(|e| e.name == c)
        })
    };
    let all: Vec<String> = index.modules.iter().map(|(n, _)| n.clone()).collect();
    resolve::resolve(
        &mut module,
        &|c| found.contains_key(c) || lib_module(c).is_some() || sibling(c).is_some(),
        &|c| lib_module(c).is_some() && sibling(c).is_none(),
        &|n| shared.modules.contains_key(n) || module_has_extern(source, n) || me.externs.iter().any(|e| e.name == n),
        index.by_content.then(|| resolve::Names::of(&all)).as_ref(),
    )?;
    partial::check_extern_calls(&module, &|m, f| shared.modules.get(m).is_some_and(|s| s.functions.iter().any(|(g, _)| g.name == f)))?;
    partial::check_test_calls(&module)?;
    // Other modules by full name, for their types and signatures: the files
    // found above, a lib module, or (for a type of a module those name) a file
    // found the same way.
    let file_of = |name: &str| -> Option<PathBuf> {
        found.get(name).cloned().or_else(|| {
            if index.by_content {
                index.module_files(name).first().map(|p| p.to_path_buf())
            } else {
                find_declared(path, &me, name, search)
            }
        })
    };
    let cache: std::cell::RefCell<HashMap<String, Option<Rc<ast::Module>>>> = Default::default();
    let load = |name: &str| -> Option<Rc<ast::Module>> {
        if let Some(m) = cache.borrow().get(name) {
            return m.clone();
        }
        if let Some(m) = sibling(name) {
            return Some(Rc::new(m));
        }
        // The declaration being checked, for another one of its file that
        // names its types (`Topic<string, Rooms.ChatMsg>` next to `Rooms`).
        if name == own_name {
            return Some(Rc::new(me.clone()));
        }
        let m = match file_of(name) {
            Some(f) => {
                let mut decls: Vec<ast::Module> = partial::read_group(&f, builtin::prelude()).unwrap_or_default().into_iter().map(given).collect();
                if !replaced.is_empty() && root(&f) != my_root {
                    decls.iter_mut().for_each(|d| d.replaced = replaced.clone());
                }
                // The file's other declarations are found from here on too
                // (`supervisor Payments` next to `supervisor App`), as a
                // whole-folder build finds them.
                for d in &decls {
                    cache.borrow_mut().entry(d.name.clone()).or_insert_with(|| Some(Rc::new(d.clone())));
                }
                decls.into_iter().find(|d| d.name == name)
            }
            // For its types, also a lib module an extern module hides.
            None => match name.strip_suffix(own::LIB_MARK) {
                Some(plain) => builtin::modules().iter().find(|m| m.name == plain).cloned().map(|m| ast::Module { name: name.to_string(), ..m }),
                None => builtin::modules().iter().find(|m| m.name == name && name != me.name).cloned(),
            }
            .map(|m| ast::Module { replaced: replaced.clone(), ..m }),
        }
        .map(Rc::new);
        cache.borrow_mut().insert(name.to_string(), m.clone());
        m
    };
    let modules = |name: &str| -> Option<ast::Module> {
        let mut m = (*load(name)?).clone();
        // What is checked in the declaration being checked, by full name, as
        // written in the module's namespace and `use` lines (`Router` is
        // `Web.Router`): an interface's default bodies, and the defaults of
        // parameters and fields. (The other bodies stay as they are, and
        // so does the lib, which sees only itself.)
        if m.interface.is_some() || lib_module(name).is_none() {
            let externs: Vec<String> = m.externs.iter().map(|e| e.name.clone()).collect();
            let aside: Vec<Vec<ast::Stmt>> = match m.interface {
                Some(_) => Vec::new(),
                None => m.functions.iter_mut().map(|f| std::mem::take(&mut f.body)).collect(),
            };
            let _ = resolve::resolve(
                &mut m,
                &|c| load(c).is_some(),
                &|c| lib_module(c).is_some(),
                &|n| externs.iter().any(|e| e == n) || shared.modules.contains_key(n),
                None,
            );
            for (f, body) in m.functions.iter_mut().zip(aside) {
                f.body = body;
            }
        }
        let _ = resolve::qualified_types(&mut m, &load);
        Some(m)
    };
    resolve::qualified_types(&mut module, &load)?;
    let mut typed = shared.clone();
    let declared = |p: &Path, block: &str, function: &str, params: usize| {
        let own = disk::same(p, path) || module.parts.iter().any(|q| disk::same(p, q));
        own.then(|| extern_types(&module, block, function, params)).flatten()
    };
    resolve_shared_types(&mut typed, &declared, &load);
    let mut interfaces = typed.interfaces();
    let mut open = Vec::new();
    let mut deps = remote_modules(&module);
    // The structs of its types, and of the shared extern functions it calls.
    for s in resolve::type_structs(&module).into_iter().chain(resolve::type_structs(&called_shared(&module, &typed))) {
        if !deps.iter().any(|(n, _)| *n == s) {
            deps.push((s, module.span));
        }
    }
    // The structs those name too (a field of another struct's type).
    let mut k = 0;
    while k < deps.len() {
        if let Some(mut m) = modules(&deps[k].0) {
            // A supervisor's children too: `App` leads to `Payments`, and on.
            let children = m.supervisor.iter().flat_map(|s| &s.children).map(|c| c.supervisor.clone().unwrap_or_else(|| c.ty.clone()));
            // An interface's default bodies are checked in the struct being
            // checked: the modules they call too.
            // Of others, what the defaults of parameters and fields build.
            if m.interface.is_none() {
                m.functions.iter_mut().for_each(|f| f.body.clear());
                m.tests = Default::default();
                m.consts.clear();
            }
            let called: Vec<String> = remote_modules(&m).into_iter().map(|(n, _)| n).collect();
            for s in resolve::type_structs(&m).into_iter().chain(children).chain(called) {
                if !deps.iter().any(|(n, _)| *n == s) {
                    deps.push((s, deps[k].1));
                }
            }
        }
        k += 1;
    }
    for (name, span) in deps {
        if name == module.name {
            continue;
        }
        if let Some(dep_path) = found.get(&name).cloned() {
            if partial::read_group(&dep_path, builtin::prelude()).is_none() {
                let dep_source = std::fs::read_to_string(&dep_path).unwrap_or_default();
                let e = lexer::lex(&dep_source).and_then(parser::parse).err().map(|e| e.to_string()).unwrap_or_else(|| "it does not compile with the other files of its group".into());
                return Err(CompileError::new(format!("cannot load module `{name}` from {}: {e}", dep_path.display()), span));
            }
        }
        if let Some(dep) = modules(&name) {
            if typecheck::has_open_returns(&dep) {
                let at = if sibling(&name).is_some() { Some(path.to_path_buf()) } else { file_of(&name) };
                open.extend(at.map(|at| (name.clone(), at)));
            }
            let mut ifaces = typecheck::interfaces_of(&dep);
            // A lib module an extern module hides: only its struct, for the
            // values of the lib's other functions.
            let hidden = !found.contains_key(&name) && (shared.modules.contains_key(&name) || me.externs.iter().any(|e| e.name == name));
            if lib_module(&name).is_some() || hidden {
                ifaces.iter_mut().for_each(|(_, i)| typecheck::mark_lib(i));
            }
            for (n, iface) in ifaces {
                if hidden && n == name {
                    hide_lib_module(&mut interfaces, &n, iface);
                } else {
                    interfaces.insert(n, iface);
                }
            }
            typecheck::add_extern_structs(&mut interfaces, &dep);
        }
    }
    Ok(Ready { module, interfaces, open })
}

/// In a project modules are not found by file name: say so in "unknown module".
fn by_content_wording(mut error: CompileError) -> CompileError {
    if let (Some(start), Some(end)) = (error.message.find(" (no `"), error.message.find(".potion` found)")) {
        let name = error.message[start + 6..end].to_string();
        error.message.replace_range(start..end + 15, &format!(" (no file in the project declares `module {name}`)"));
    }
    error
}

/// Adds the list of unreadable files to an "unknown module/function" error.
fn with_skipped_note(mut error: CompileError, index: &externs::ExternIndex) -> CompileError {
    let missing = ["unknown module", "has no function"].iter().any(|m| error.message.contains(m));
    if let (true, Some(note)) = (missing, index.skipped_note()) {
        error.message = format!("{}\n{note}", error.message);
    }
    error
}

/// The file declares `extern module name` (checked on the parsed text again,
/// since `resolve` borrows the module mutably).
fn module_has_extern(source: &str, name: &str) -> bool {
    lexer::lex(source).and_then(parser::parse).is_ok_and(|m| m.externs.iter().any(|e| e.name == name))
}

/// Where Potion module `full` (such as `System.Math`) lives, outside a
/// project: `System/Math.potion` or `Math.potion` in the calling file's
/// directory, in the root of its namespace's directories (for a file
/// `src/System/Text/Fmt.potion` in `namespace System.Text`, `src/`), or in a
/// `search` directory. The file must declare that full name; the name must
/// match exactly, also on a case-insensitive disk.
pub fn find_declared(from_file: &Path, from: &ast::Module, full: &str, search: &[PathBuf]) -> Option<PathBuf> {
    let here = from_file.parent().map(|d| if d.as_os_str().is_empty() { Path::new(".").to_path_buf() } else { d.to_path_buf() });
    let mut dirs: Vec<PathBuf> = here.iter().cloned().collect();
    if let (Some(here), Some(ns)) = (&here, &from.namespace) {
        let segments: Vec<&str> = ns.split('.').collect();
        let abs = disk::real(here).map_or_else(|| here.clone(), |d| d.to_path_buf());
        let tail: Vec<String> = abs.iter().rev().take(segments.len()).map(|s| s.to_string_lossy().to_string()).collect();
        if tail.iter().rev().map(String::as_str).eq(segments.iter().copied()) {
            let mut root = abs.clone();
            for _ in 0..segments.len() {
                root.pop();
            }
            dirs.push(root);
        }
    }
    dirs.extend(search.iter().cloned());
    let parts: Vec<&str> = full.split('.').collect();
    let nested = format!("{}.potion", parts.join("/"));
    let flat = format!("{}.potion", parts[parts.len() - 1]);
    // A struct declared inside a module lives in the module's file.
    let mut files = vec![nested, flat];
    if parts.len() > 1 {
        files.push(format!("{}.potion", parts[..parts.len() - 1].join("/")));
        files.push(format!("{}.potion", parts[parts.len() - 2]));
    }
    for dir in dirs {
        for file in &files {
            let p = dir.join(file);
            if disk::declared(&p).is_some_and(|names| names.iter().any(|n| n == full)) {
                return Some(p);
            }
        }
    }
    None
}


/// Names of the Potion modules a module calls (not its `extern module`s), with
/// the position of the first call to each.
pub fn remote_modules(module: &ast::Module) -> Vec<(String, error::Span)> {
    use ast::{ExprKind, Stmt};
    fn add(m: &str, span: error::Span, out: &mut Vec<(String, error::Span)>) {
        if !out.iter().any(|(n, _)| n == m) {
            out.push((m.to_string(), span));
        }
    }
    fn pat(p: &ast::Pattern, span: error::Span, out: &mut Vec<(String, error::Span)>) {
        if let ast::Pattern::Struct(name, _, s) = p {
            add(name, *s, out);
            // `Shapes.Circle(r)`: maybe a pattern of module `Shapes`.
            if let Some((m, _)) = name.rsplit_once('.') {
                add(m, *s, out);
            }
        }
        // `1..Limits.MAX`: a constant's module.
        if let ast::Pattern::Range(lo, hi, _) = p {
            expr(lo, out);
            expr(hi, out);
        }
        p.children().into_iter().for_each(|c| pat(c, span, out));
    }
    fn expr(e: &ast::Expr, out: &mut Vec<(String, error::Span)>) {
        // `Counter.add.with(15)`: `Fn.with`.
        if matches!(&e.kind, ExprKind::MethodCall(_, f, _) | ExprKind::RemoteCall(_, f, _) if f == "with") {
            add("Fn", e.span, out);
        }
        match &e.kind {
            ExprKind::RemoteCall(m, f, _) if resolve::upper(f) => {
                add(&format!("{m}.{f}"), e.span, out);
                // `App.Cart(42)`, `App.PaymentsEu.Cart(42)`: maybe a server a
                // supervisor opens per key.
                if resolve::upper(m) {
                    add(m, e.span, out);
                    for (i, _) in m.match_indices('.') {
                        add(&m[..i], e.span, out);
                    }
                }
            }
            ExprKind::RemoteCall(m, _, _) | ExprKind::FnRef(m, _) => {
                add(m, e.span, out);
                // `App.PaymentsEu.Ledger.add(1)`: maybe a path from supervisor `App`.
                if resolve::upper(m) {
                    for (i, _) in m.match_indices('.') {
                        add(&m[..i], e.span, out);
                    }
                }
            }
            // A struct construction (a local function of that name is listed too: harmless).
            ExprKind::Call(name, _) if resolve::upper(name) => add(name, e.span, out),
            // `annotations<V, Where>(value)` gives `Annotated`s.
            ExprKind::Call(name, _) if name == "annotations" => add(builtin::ANNOTATED, e.span, out),
            // `try f()` gives a `Failure`.
            ExprKind::TryCatch(_) => add(builtin::FAILURE, e.span, out),
            ExprKind::StructLit(name, _) => add(name, e.span, out),
            ExprKind::Match(_, arms) => arms.iter().for_each(|a| pat(&a.pattern, a.span, out)),
            ExprKind::For(f) => f.sources.iter().for_each(|s| pat(&s.pattern, s.span, out)),
            // `App.cache`: a supervisor's child.
            ExprKind::Field(target, _) => {
                if let ExprKind::Var(name) = &target.kind {
                    if resolve::upper(name) {
                        add(name, e.span, out);
                    }
                }
            }
            _ => {}
        }
        e.children().into_iter().for_each(|a| expr(a, out));
    }
    fn stmt(s: &Stmt, out: &mut Vec<(String, error::Span)>) {
        if let Stmt::LetPattern { pattern, span, .. } | Stmt::IfLet { pattern, span, .. } | Stmt::While { pattern: Some(pattern), span, .. } | Stmt::Assert { pattern: Some(pattern), span, .. } = s {
            pat(pattern, *span, out);
        }
        s.exprs().into_iter().for_each(|e| expr(e, out));
        s.blocks().into_iter().flatten().for_each(|s| stmt(s, out));
    }
    let mut out = Vec::new();
    module.functions.iter().flat_map(|f| &f.body).for_each(|s| stmt(s, &mut out));
    // Defaults, constants and annotations' arguments: the modules of the
    // constants and structs in them.
    let defaults = module.functions.iter().chain(&module.natives).flat_map(|f| &f.params).filter_map(|p| p.default.as_ref());
    for d in module.fields.iter().flatten().filter_map(|f| f.default.as_ref()).chain(defaults) {
        expr(d, &mut out);
    }
    module.consts.iter().for_each(|c| expr(&c.value, &mut out));
    // (And `Template` and `Param`, which `${id}` and `id` in them become.)
    fn names(e: &ast::Expr) -> bool {
        matches!(e.kind, ExprKind::Var(_)) || e.children().into_iter().any(names)
    }
    for (a, x) in module.annotations.iter().flat_map(|a| a.args.iter().map(move |x| (a, x))) {
        expr(x, &mut out);
        if names(x) && !consts::validates(module, a) {
            add(builtin::TEMPLATE, x.span, &mut out);
            add(builtin::PARAM, x.span, &mut out);
        }
    }
    for c in module.supervisor.iter().flat_map(|s| &s.children) {
        add(c.supervisor.as_ref().unwrap_or(&c.ty), c.span, &mut out);
    }
    // `use Json.decode;`: the module of a used function.
    for u in module.uses.iter().filter(|u| u.function.is_some()) {
        add(&u.path, u.span, &mut out);
    }
    // `@Http.get(...)`: the annotation's module.
    for a in &module.annotations {
        if let Some((m, _)) = a.name.rsplit_once('.') {
            add(m, a.span, &mut out);
        }
    }
    out.retain(|(name, _)| !module.externs.iter().any(|e| &e.name == name));
    out
}

/// Writes `<out_dir>/<Module>.abstr`, the input of [`erlc`] and [`write_erl`].
pub fn write_forms(out: &CompileOutput, out_dir: &Path) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(out_dir)?;
    let path = out_dir.join(format!("{}.abstr", out.beam()));
    std::fs::write(&path, &out.forms)?;
    Ok(path)
}

/// The oldest Erlang/OTP release Potion supports: struct values are native
/// records, which came with it.
pub const MIN_OTP: u32 = 29;

/// Whether the Erlang that `erl` (or `$ERL`) runs is OTP [`MIN_OTP`] or
/// newer; asked once per process. When `erl` cannot be run the check is
/// left to the command that needs it, which reports that Erlang is missing.
pub fn otp_version_ok() -> Result<(), String> {
    static CHECKED: std::sync::OnceLock<Result<(), String>> = std::sync::OnceLock::new();
    CHECKED
        .get_or_init(|| {
            let erl = std::env::var("ERL").unwrap_or_else(|_| "erl".to_string());
            if kept::erlang_files().is_some_and(|e| e.release >= MIN_OTP) {
                return Ok(());
            }
            let Ok(out) = Command::new(&erl).args(["-noshell", "-eval", "io:put_chars(erlang:system_info(otp_release)), halt()."]).output() else {
                return Ok(());
            };
            let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
            match text.parse::<u32>() {
                Ok(v) if v < MIN_OTP => Err(format!(
                    "Potion needs Erlang/OTP {MIN_OTP} or newer (struct values are native records), and `{erl}` is OTP {v}: install a newer Erlang (or point $ERL and $ERLC to one)"
                )),
                _ => Ok(()),
            }
        })
        .clone()
}

/// Compiles one `.abstr` file: [`erlc_all`] of it alone.
pub fn erlc(forms_path: &Path, out_dir: &Path) -> Result<PathBuf, String> {
    erlc_all(&[forms_path.to_path_buf()], out_dir)?;
    Ok(beam_path(forms_path, out_dir))
}

/// The `.beam` file [`erlc_all`] makes of `<Module>.abstr`.
pub fn beam_path(forms_path: &Path, out_dir: &Path) -> PathBuf {
    out_dir.join(format!("{}.beam", forms_path.file_stem().unwrap().to_string_lossy()))
}

/// Compiles `.abstr` files as `erlc` does, each to `<out_dir>/<Module>.beam`
/// with `debug_info` (so the debugger, `cover`, `xref` and Dialyzer can use
/// it). All of them in one Erlang VM, as many at a time as it has
/// schedulers: starting a VM takes far longer than compiling a module.
///
/// Also deletes `<out_dir>/<Module>.so` left by a build from before native
/// functions had a module of their own per build (`Module@nif<hash>`, whose
/// library [`build_nif`] writes next to it).
pub fn erlc_all(forms_paths: &[PathBuf], out_dir: &Path) -> Result<(), String> {
    if forms_paths.is_empty() {
        return Ok(());
    }
    otp_version_ok()?;
    let nif_ext = if cfg!(windows) { "dll" } else { "so" };
    let stems: Vec<String> = forms_paths.iter().map(|p| p.file_stem().unwrap().to_string_lossy().to_string()).collect();
    for stem in stems.iter().filter(|s| !s.contains("@nif")) {
        let _ = std::fs::remove_file(out_dir.join(format!("{stem}.{nif_ext}")));
    }
    // `compile:file` with the options `erlc +debug_info` gives it. Its
    // warnings (such as an unused private function) are not the user's to fix
    // in generated code, so they are not shown; Potion's own checks already
    // ran. Each module is compiled in a process of its own; one that fails
    // does not stop the others.
    let script = "[Out | Files] = init:get_plain_arguments(), \
                  Compile = fun(F) -> \
                      spawn_monitor(fun() -> \
                          case compile:file(F, [from_abstr, debug_info, report_errors, {outdir, Out}]) of \
                              {ok, _} -> ok; \
                              _ -> exit(failed) \
                          end \
                      end) end, \
                  Wait = fun(Running) -> \
                      receive {'DOWN', R, process, _, Why} when is_map_key(R, Running) -> \
                          Why =:= normal orelse io:format(\"~ts: not compiled~n\", [maps:get(R, Running)]), \
                          {maps:remove(R, Running), Why =:= normal} \
                      end end, \
                  Max = erlang:system_info(schedulers_online), \
                  Loop = fun L([], Running, Ok) when map_size(Running) =:= 0 -> Ok; \
                             L([F | Fs], Running, Ok) when map_size(Running) < Max -> \
                                 {_, R} = Compile(F), \
                                 L(Fs, Running#{R => F}, Ok); \
                             L(Fs, Running, Ok) -> \
                                 {Left, Fine} = Wait(Running), \
                                 L(Fs, Left, Ok andalso Fine) end, \
                  case Loop(Files, #{}, true) of true -> halt(0); false -> halt(1) end.";
    let erl = std::env::var("ERL").unwrap_or_else(|_| "erl".to_string());
    let output = Command::new(&erl)
        // As `erlc`: a user's `~/.erlang` does not run. And it is never a
        // node, also when `$ERL` names one (that of `start --watch` runs).
        .args(["-boot", "no_dot_erlang", "-noshell", "+pc", "unicode", "-kernel", "standard_io_encoding", "unicode", "start_distribution", "false", "-eval", script, "-extra"])
        .arg(out_dir)
        .args(forms_paths)
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| format!("could not run `{erl}` (is Erlang/OTP installed?): {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "Erlang could not compile the generated code (this is a Potion compiler bug):\n{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    // Before BEAM names had the `Potion.` prefix, module `X` was `X.beam`:
    // remove such a leftover (recognised by the `X.abstr` it was compiled
    // from) so nothing can load the old code by mistake.
    for old in stems.iter().filter_map(|s| s.strip_prefix("Potion.")) {
        let old_beam = out_dir.join(format!("{old}.beam"));
        let marker = format!("{old}.abstr");
        if std::fs::read(&old_beam).is_ok_and(|b| b.windows(marker.len()).any(|w| w == marker.as_bytes())) {
            let _ = std::fs::remove_file(&old_beam);
            let _ = std::fs::remove_file(out_dir.join(format!("{old}.{nif_ext}")));
        }
    }
    Ok(())
}

/// Pretty-prints a `.abstr` file as readable Erlang source, `<out_dir>/<Module>.erl`
/// (with Erlang's own `erl_pp`). The result compiles with `erlc` to a module that behaves the same, unless a Potion
/// function shares its name with a BIF the generated code calls (`error/1`, `trunc/1`, ...).
pub fn write_erl(forms_path: &Path, out_dir: &Path) -> Result<PathBuf, String> {
    let stem = forms_path.file_stem().unwrap().to_string_lossy().to_string();
    let erl_path = out_dir.join(format!("{stem}.erl"));
    let erl = std::env::var("ERL").unwrap_or_else(|_| "erl".to_string());
    // erl_pp (OTP 29.2) writes the type of another module's native record
    // as `record({M, N})`, which does not read back: in a spec it becomes
    // `#M:N{}`. (A spec holds no strings, so the text is safe to change.)
    // erl_pp also writes a call of an auto-imported BIF (`erlang:apply/3`)
    // without its module, which in a module that has a function of that
    // name (`no_auto_import`) would call that function: such calls are
    // written under a stand-in module name, put back in the text.
    let script = "[In, Out] = init:get_plain_arguments(), \
                  {ok, Forms0} = file:consult(In), \
                  Own = lists:append([Fs || {attribute, _, compile, [{no_auto_import, Fs}]} <- Forms0]), \
                  Walk = fun W({call, L, {remote, R, {atom, A, erlang}, {atom, B, F}}, Args}) -> \
                                 M = case lists:member({F, length(Args)}, Own) of true -> 'potion@erlang@'; false -> erlang end, \
                                 {call, L, {remote, R, {atom, A, M}, {atom, B, F}}, W(Args)}; \
                             W(T) when is_tuple(T) -> list_to_tuple(W(tuple_to_list(T))); \
                             W(T) when is_list(T) -> [W(X) || X <- T]; \
                             W(T) -> T end, \
                  Forms = [case F of {function, _, _, _, _} -> Walk(F); _ -> F end || F <- Forms0], \
                  Header = \"%% Generated by the Potion compiler. Do not edit.\\n\", \
                  Print = fun({attribute, _, spec, _} = F) -> \
                                  re:replace(unicode:characters_to_binary(erl_pp:form(F, [{encoding, utf8}])), \
                                             \"record\\\\(\\\\{([^,{}()\\\\s]+),\\\\s*([^,{}()\\\\s]+)\\\\}\\\\)\", \
                                             \"#\\\\1:\\\\2{}\", [global, unicode]); \
                             (F) -> string:replace(unicode:characters_to_binary(erl_pp:form(F, [{encoding, utf8}])), \"potion@erlang@:\", \"erlang:\", all) end, \
                  Body = [[Print(F) | [\"\\n\" || element(1, F) =:= function]] \
                          || F <- Forms, element(1, F) =/= eof], \
                  ok = file:write_file(Out, unicode:characters_to_binary([Header | Body])), \
                  halt(0).";
    let output = Command::new(&erl)
        .args(["-noshell", "-eval", script, "-extra"])
        .arg(forms_path)
        .arg(&erl_path)
        .output()
        .map_err(|e| format!("could not run `{erl}` (is Erlang/OTP installed?): {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "could not write {}:\n{}{}",
            erl_path.display(),
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    Ok(erl_path)
}

/// Builds the NIF library for the module's pure functions and installs it as
/// `<out_dir>/<Module>.so`, next to the `.beam`, where its `on_load` hook looks.
///
/// The crate is generated in `<out_dir>/native/<Module>/`. `target_dir` is the
/// cargo target directory (share one between builds to compile rustler once);
/// it defaults to `<out_dir>/native/target`. Returns `Ok(None)` if the module
/// has no pure functions.
/// Writes the NIF crate of `out` under `out_dir/native/<module>` and returns
/// its directory (with the project's Cargo.lock, if any, in place).
fn write_nif_crate(out: &CompileOutput, rust: &str, out_dir: &Path) -> Result<PathBuf, String> {
    let io = |e: std::io::Error| format!("error writing NIF crate: {e}");
    let crate_dir = out_dir.join("native").join(&out.module);
    std::fs::create_dir_all(crate_dir.join(".cargo")).map_err(io)?;
    std::fs::write(crate_dir.join("Cargo.toml"), rustgen::cargo_toml(&out.module, &out.rust_setup)).map_err(io)?;
    std::fs::write(crate_dir.join(".cargo").join("config.toml"), rustgen::CARGO_CONFIG).map_err(io)?;
    std::fs::write(crate_dir.join("lib.rs"), rust).map_err(io)?;
    // Every NIF crate of a project has the same dependencies, so the Rust
    // section of potion.lock pins them all: written as the crate's
    // Cargo.lock before the build, read back after it. A crate with code of
    // several packages is pinned by the locks of all of them.
    let crate_lock = crate_dir.join("Cargo.lock");
    let mut pinned = lock::Lock::default();
    for (root, _) in &out.rust_setup.locks {
        pinned.add_rust(&lock::Lock::read(root)?);
    }
    if let Some(text) = pinned.cargo_lock() {
        std::fs::write(&crate_lock, text).map_err(io)?;
    }
    Ok(crate_dir)
}

/// Builds the NIF of `out` for Linux (`platform`: `linux/amd64` or
/// `linux/arm64`) in a Docker container, into `dest_dir`/<beam>.so.
pub fn build_nif_linux(out: &CompileOutput, out_dir: &Path, platform: &str, dest_dir: &Path) -> Result<Option<PathBuf>, String> {
    let Some(rust) = &out.rust else { return Ok(None) };
    let io = |e: std::io::Error| format!("error building the Linux NIF: {e}");
    let crate_dir = std::path::absolute(write_nif_crate(out, rust, out_dir)?).map_err(io)?;
    let arch = platform.rsplit('/').next().unwrap_or("amd64");
    let target_dir = std::path::absolute(out_dir.join("native").join(format!("target-linux-{arch}"))).map_err(io)?;
    std::fs::create_dir_all(&target_dir).map_err(io)?;
    let mut cmd = Command::new("docker");
    cmd.args(["run", "--rm", "--platform", platform])
        .arg("-v")
        .arg(format!("{}:/work", crate_dir.display()))
        .arg("-v")
        .arg(format!("{}:/target", target_dir.display()))
        .args(["-v", "potion-cargo-registry:/usr/local/cargo/registry", "-e", "CARGO_TARGET_DIR=/target", "-w", "/work"]);
    // The project's Rust modules are named by their absolute paths.
    for (_, path) in &out.rust_setup.modules {
        if let Some(dir) = path.parent() {
            cmd.arg("-v").arg(format!("{0}:{0}:ro", dir.display()));
        }
    }
    let output = cmd
        .args([DOCKER_RUST_IMAGE, "cargo", "build", "--release", "--quiet"])
        .output()
        .map_err(|e| format!("could not run `docker` to build the NIF for {platform} (is Docker installed and running?): {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "building the NIF of `{}` for {platform} failed:\n{}",
            out.module,
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    let built = target_dir.join("release").join(format!("lib{}.so", rustgen::crate_name(&out.module)));
    let dest = dest_dir.join(format!("{}.so", codegen::beam_module(out.nif.as_deref().unwrap_or(&out.module))));
    std::fs::copy(&built, &dest).map_err(|e| format!("could not copy {}: {e}", built.display()))?;
    Ok(Some(dest))
}

/// `Geometry@nif<hash>`: the name of a module's native functions for this
/// build of them, from the generated Rust code and what it may use (the
/// crates and the project's `.rs` files).
pub fn nif_module_name(module: &str, rust: &str, setup: &RustSetup) -> String {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    rust.hash(&mut h);
    setup.dependencies.hash(&mut h);
    for (name, path) in &setup.modules {
        name.hash(&mut h);
        std::fs::read(path).unwrap_or_default().hash(&mut h);
    }
    format!("{module}@nif{:08x}", h.finish() as u32)
}

/// The image `potion release --target` builds NIFs in.
pub const DOCKER_RUST_IMAGE: &str = "rust:1-bookworm";

pub fn build_nif(out: &CompileOutput, out_dir: &Path, target_dir: Option<&Path>) -> Result<Option<PathBuf>, String> {
    build_nif_with(out, out_dir, target_dir, None)
}

/// [`build_nif`]; with `locked` (`--locked`), an error where it would change a
/// `potion.lock`, other than those of the packages in the folder `locked`
/// (the fetched ones, which come without the file).
pub fn build_nif_with(out: &CompileOutput, out_dir: &Path, target_dir: Option<&Path>, locked: Option<&Path>) -> Result<Option<PathBuf>, String> {
    let Some(rust) = &out.rust else { return Ok(None) };
    let io = |e: std::io::Error| format!("error writing NIF crate: {e}");
    let crate_dir = write_nif_crate(out, rust, out_dir)?;
    let crate_lock = crate_dir.join("Cargo.lock");

    let target_dir = match target_dir {
        Some(t) => t.to_path_buf(),
        None => out_dir.join("native").join("target"),
    };
    let target_dir = std::path::absolute(&target_dir).map_err(io)?;
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_string());
    let output = Command::new(&cargo)
        .args(["build", "--release", "--quiet", "--message-format=json-diagnostic-rendered-ansi"])
        .env("CARGO_TERM_COLOR", "never")
        .current_dir(&crate_dir)
        .env("CARGO_TARGET_DIR", &target_dir)
        .output()
        .map_err(|e| {
            format!(
                "could not run `{cargo}` to build the native code of pure functions ({e}): install Rust (https://rustup.rs), \
                 or build without native code with `--no-nif` (or `no_nif = true` under [build] in {})",
                project::FILE
            )
        })?;
    if !output.status.success() {
        return Err(nif_build_error(out, &String::from_utf8_lossy(&output.stdout), &String::from_utf8_lossy(&output.stderr)));
    }
    for (root, crates) in &out.rust_setup.locks {
        if let Ok(text) = std::fs::read_to_string(&crate_lock) {
            let mut lock = lock::Lock::read(root)?;
            // With other packages' crates in it, only for what is missing.
            if out.rust_setup.locks.len() == 1 || !crates.iter().all(|c| lock.has_crate(c)) {
                let before = lock.clone();
                lock.set_cargo_lock(&text)?;
                if locked.is_some_and(|fetched| !root.starts_with(fetched)) {
                    lock.same_as(&before, root).map_err(|e| format!("error: {e}"))?;
                }
                lock.write(root)?;
            }
        }
    }

    let krate = rustgen::crate_name(&out.module);
    let lib_file = if cfg!(target_os = "macos") {
        format!("lib{krate}.dylib")
    } else if cfg!(windows) {
        format!("{krate}.dll")
    } else {
        format!("lib{krate}.so")
    };
    let built = target_dir.join("release").join(lib_file);
    let ext = if cfg!(windows) { "dll" } else { "so" };
    let lib = codegen::beam_module(out.nif.as_deref().unwrap_or(&out.module));
    let dest = out_dir.join(format!("{lib}.{ext}"));
    // Libraries of earlier builds: a running system keeps the one it
    // loaded (an open file stays when its name goes).
    remove_stale_natives(out_dir, &out.beam(), &lib);
    // Copy to a temp name and rename, so a running VM never maps a half-written file.
    let tmp = dest.with_extension("tmp");
    std::fs::copy(&built, &tmp).map_err(|e| format!("could not copy {}: {e}", built.display()))?;
    std::fs::rename(&tmp, &dest).map_err(io)?;
    Ok(Some(dest))
}

/// Removes `<beam>@nif*` files (`.beam` and libraries) other than `keep`'s.
fn remove_stale_natives(out_dir: &Path, beam: &str, keep: &str) {
    let prefix = format!("{beam}@nif");
    for entry in std::fs::read_dir(out_dir).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        let stem = name.rsplit_once('.').map(|(s, _)| s).unwrap_or(&name);
        if name.starts_with(&prefix) && stem != keep {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// Loads the module in a fresh VM and asks its `'$potion_native'/0` probe
/// whether the NIF loaded. `Ok(false)` means the module works but runs only BEAM code.
pub fn nif_loaded(module: &str, out_dir: &Path) -> Result<bool, String> {
    let erl = std::env::var("ERL").unwrap_or_else(|_| "erl".to_string());
    let script = format!(
        "io:format(\"~p\", [catch {}:{}()]), halt().",
        codegen::atom(&codegen::beam_module(module)),
        codegen::atom(codegen::NATIVE_PROBE)
    );
    let output = Command::new(&erl)
        .args(["-noshell", "-pa"])
        .arg(out_dir)
        .args(["-eval", &script])
        .output()
        .map_err(|e| format!("could not run `{erl}`: {e}"))?;
    Ok(String::from_utf8_lossy(&output.stdout).trim() == "true")
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    #[test]
    fn start_apps_starts_several() {
        // Two applications in one `-eval`, as `potion test` has them for a
        // project with two Hex packages.
        let apps = ["crypto".to_string(), "asn1".to_string(), "public_key".to_string()];
        let eval = format!("{}io:format(\"started~n\"), halt().", super::start_apps(&apps));
        let out = std::process::Command::new("erl").args(["-noshell", "-eval", &eval]).stdin(std::process::Stdio::null()).output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        assert_eq!(String::from_utf8_lossy(&out.stdout), "started\n");
    }

    #[test]
    fn check_file_resolves_sibling_modules() {
        let examples = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples");
        let path = examples.join("Shapes.potion");
        let source = std::fs::read_to_string(&path).unwrap();
        super::check_file(&path, &source, &[]).unwrap();

        // Outside the examples directory the modules are only found via the search path.
        let elsewhere = PathBuf::from("/nonexistent/Shapes.potion");
        let err = super::check_file(&elsewhere, &source, &[]).unwrap_err();
        assert!(err.message.contains("unknown module `Geometry`"), "{}", err.message);
        super::check_file(&elsewhere, &source, &[examples.clone()]).unwrap();
        assert_eq!(super::find_module(&elsewhere, "Geometry", &[examples.clone()]), Some(examples.join("Geometry.potion")));
    }

    #[test]
    fn check_file_warns_of_a_rust_module_not_found() {
        let dir = std::env::temp_dir().join(format!("potion-check-bodies-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("Shapes.potion");
        let source = "extern rust module geometry as Geometry {\n  pure function hypot(a: float, b: float): float { return a + b; }\n}\n\
                      module Shapes { export pure function d(a: float): float { return Geometry.hypot(a, a); } }\n";
        let m = super::check_file(&path, source, &[]).unwrap();
        let w: Vec<String> = crate::typecheck::warnings(&m).into_iter().map(|w| w.message).collect();
        assert_eq!(w, ["Rust module `geometry` not found; `hypot` uses its Potion body"]);
        // The body is checked even when nothing calls it.
        let bad = source.replace("return a + b;", "return true;").replace("return Geometry.hypot(a, a);", "return a;");
        let err = super::check_file(&path, &bad, &[]).unwrap_err();
        assert!(err.message.contains("bool"), "{}", err.message);
        // A shared declaration file's bodies, though no file calls them.
        let shared = dir.join("geometry.potion");
        let text = "extern rust module geometry as Geometry {\n  export pure function hypot(a: float, b: float): float { return true; }\n}\n";
        let err = super::check_file(&shared, text, &[]).unwrap_err();
        assert!(err.message.contains("bool"), "{}", err.message);
        assert!(super::check_file(&shared, &text.replace("return true;", "return a + b;"), &[]).is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn check_file_qualifies_calls_of_default_bodies() {
        // An interface's default body calls `Router` of its own namespace,
        // which the struct's file names only through `use`.
        let dir = std::env::temp_dir().join(format!("potion-check-defaults-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("Web")).unwrap();
        std::fs::write(dir.join("Web/Router.potion"), "namespace Web;\n\nmodule Router {\n    export function refused(): string -> \"405\";\n}\n").unwrap();
        std::fs::write(dir.join("Web/Controller.potion"), "namespace Web;\n\ninterface Controller for T {\n    function index(c: T): string -> Router.refused();\n}\n").unwrap();
        let path = dir.join("Health.potion");
        let source = "use Web;\n\nstruct Health(): Controller {\n}\n\nmodule Api {\n    export function go(): string -> Health().index();\n}\n";
        std::fs::write(&path, source).unwrap();
        if let Err(e) = super::check_file(&path, source, &[]) {
            panic!("{}", e.message);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn check_file_sees_lib_and_exported_types() {
        let dir = std::env::temp_dir().join(format!("potion-check-types-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("Shop.potion"), "module Shop { export type Price = (#eur, float); export type Box<T> = (T,); }").unwrap();
        let path = dir.join("Till.potion");
        let source = "module Till { export function f(p: Shop.Price, o: Option<int>, c: Core.Result<int, string>): Shop.Box<int> { return (1,); } }";
        let m = super::check_file(&path, source, &[]).unwrap();
        assert_eq!(m.functions[0].params[0].ty.to_string(), "(#eur, float)");
        assert_eq!(m.functions[0].ret.to_string(), "(int,)");
        let bad = "module Till { function f(p: Shop.Nope) { } }";
        let err = super::check_file(&path, bad, &[]).unwrap_err();
        assert!(err.message.contains("has no type `Nope`"), "{}", err.message);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// Adds the Potion bodies of `extern rust` functions as private pure
/// functions (see [`ast::extern_body_name`]): those of the module's own
/// extern blocks (so they are always type-checked), and those of shared
/// declarations the module calls, through other bodies too. Calls stay
/// Rust calls until [`lower_rust_calls`] decides.
pub fn inject_extern_bodies(module: &mut ast::Module, shared: &externs::Shared) -> Result<(), CompileError> {
    use ast::{Expr, ExprKind, Stmt};
    if module.is_extern_only() {
        return Ok(());
    }
    let add = |module: &mut ast::Module, block: &str, f: &ast::ExternFunction| -> Result<(), CompileError> {
        let name = ast::extern_body_name(block, &f.name, f.params.len());
        if let Some(other) = module.functions.iter().find(|g| g.name == name) {
            if other.span == f.span {
                return Ok(());
            }
            return Err(CompileError::new(format!("`{name}` is the name of the Potion body of `{block}.{}`: rename this function", f.name), other.span));
        }
        module.functions.push(ast::Function {
            infer: false,
            found: false,
            bounds: Vec::new(),
            visibility: ast::Visibility::Private,
            pure: true,
            portable: false,
            native: false,
            inline: false,
            name,
            type_params: Vec::new(),
            params: f.params.clone(),
            ret: f.ret.clone(),
            receives: None,
            handler: None,
            clauses: ast::Clauses::None,
            body: f.body.clone().unwrap_or_default(),
            span: f.span,
        });
        Ok(())
    };
    let local: Vec<ast::ExternModule> = module.externs.iter().filter(|e| e.rust).cloned().collect();
    for ext in &local {
        for f in ext.functions.iter().filter(|f| f.body.is_some()) {
            add(module, &ext.name, f)?;
        }
    }
    fn refs(body: &[Stmt], out: &mut Vec<(String, String)>) {
        fn expr(e: &Expr, out: &mut Vec<(String, String)>) {
            match &e.kind {
                ExprKind::RemoteCall(m, f, _) | ExprKind::FnRef(m, f) => out.push((m.clone(), f.clone())),
                _ => {}
            }
            e.children().into_iter().for_each(|c| expr(c, out));
            e.blocks().into_iter().for_each(|b| refs(b, out));
        }
        for s in body {
            s.exprs().into_iter().for_each(|e| expr(e, out));
            s.blocks().into_iter().for_each(|b| refs(b, out));
        }
    }
    loop {
        let mut wanted = Vec::new();
        for f in &module.functions {
            refs(&f.body, &mut wanted);
        }
        let mut added = false;
        for (m, f) in wanted {
            if local.iter().any(|e| e.name == m && e.functions.iter().any(|g| g.name == f)) {
                continue;
            }
            let Some(sm) = shared.modules.get(&m).filter(|sm| sm.beam.starts_with(ast::RUST_PREFIX)) else { continue };
            for (ef, _) in sm.functions.iter().filter(|(g, _)| g.name == f && g.body.is_some()) {
                if !module.functions.iter().any(|g| g.name == ast::extern_body_name(&m, &f, ef.params.len())) {
                    add(module, &m, ef)?;
                    added = true;
                }
            }
        }
        if !added {
            return Ok(());
        }
    }
}

/// The name of the module [`bodies_module`] makes; `@` keeps it from
/// meaning a Potion module.
const BODIES_MODULE: &str = "ExternBodies@";

/// An extern module that hides lib module `name` (`extern elixir module
/// Date`, shared): calls mean the extern's functions, and the lib's struct
/// stays the type of the values the lib's other functions give.
fn hide_lib_module(interfaces: &mut typecheck::Interfaces, name: &str, lib: typecheck::Interface) {
    for (key, sig) in lib.into_iter().filter(|(key, _)| key.starts_with(' ')) {
        interfaces.at(name).entry(key).or_insert(sig);
    }
}

/// The shared extern modules `module` calls, as the blocks of a file of
/// only extern declarations (for the types their functions name).
fn called_shared(module: &ast::Module, shared: &externs::Shared) -> ast::Module {
    let blocks = remote_modules(module)
        .into_iter()
        .filter_map(|(n, _)| shared.modules.get(&n))
        .map(|m| ast::ExternModule {
            name: m.name.clone(),
            target: m.beam.clone(),
            elixir: false,
            rust: m.beam.starts_with(ast::RUST_PREFIX),
            functions: m.functions.iter().map(|(f, _)| f.clone()).collect(),
            structure: None,
            span: m.span,
        })
        .collect();
    parser::extern_file(module.span, blocks, Vec::new())
}

/// The parameter and result types of function `function`, with `params`
/// parameters, of extern block `block` in `module`'s file.
fn extern_types(module: &ast::Module, block: &str, function: &str, params: usize) -> Option<(Vec<ast::Type>, ast::Type)> {
    let f = module.externs.iter().filter(|e| e.name == block).flat_map(|e| &e.functions).find(|f| f.name == function && f.params.len() == params)?;
    Some((f.params.iter().map(|p| p.ty.clone()).collect(), f.ret.clone()))
}

/// Gives shared extern functions their types as their files mean them
/// (`Point` is the struct `Point`, not a name): `declared(path, block,
/// function, parameters)`, those of a file compiled here, else resolved here as a file
/// of only extern declarations means them (no `namespace`, no `use`). A
/// type that does not resolve stays as written.
fn resolve_shared_types(shared: &mut externs::Shared, declared: &dyn Fn(&Path, &str, &str, usize) -> Option<(Vec<ast::Type>, ast::Type)>, modules: &dyn Fn(&str) -> Option<Rc<ast::Module>>) {
    fn named(t: &ast::Type) -> bool {
        let found = std::cell::Cell::new(false);
        let _ = t.resolve(&|n, a| {
            found.set(true);
            Ok(ast::Type::Named(n.to_string(), a))
        });
        found.get()
    }
    let structs: Vec<ast::ExternStruct> = shared.structs.values().map(|(s, _)| ast::ExternStruct { export: true, ..s.clone() }).collect();
    for m in shared.modules.values_mut() {
        for (f, path) in m.functions.iter_mut() {
            if !f.params.iter().any(|p| named(&p.ty)) && !named(&f.ret) {
                continue;
            }
            let types = declared(path, &m.name, &f.name, f.params.len()).or_else(|| {
                let block = ast::ExternModule {
                    name: m.name.clone(),
                    target: m.beam.clone(),
                    elixir: false,
                    rust: m.beam.starts_with(ast::RUST_PREFIX),
                    functions: vec![f.clone()],
                    structure: None,
                    span: f.span,
                };
                let mut file = parser::extern_file(f.span, vec![block], Vec::new());
                file.extern_structs = structs.clone();
                resolve::qualified_types(&mut file, modules).ok()?;
                extern_types(&file, &m.name, &f.name, f.params.len())
            });
            if let Some((params, ret)) = types {
                for (p, t) in f.params.iter_mut().zip(params) {
                    p.ty = t;
                }
                f.ret = ret;
            }
        }
    }
}

/// The shared extern structs (`export struct`) a declaration can name, but
/// those its own file declares.
pub fn give_shared_structs(module: &mut ast::Module, shared: &externs::Shared) {
    let own: Vec<String> = module.externs.iter().filter_map(|e| e.structure.as_ref()).map(|s| s.name.clone()).collect();
    let mut structs: Vec<ast::ExternStruct> = shared.structs.values().filter(|(s, _)| !own.contains(&s.name)).map(|(s, _)| s.clone()).collect();
    structs.sort_by(|a, b| a.name.cmp(&b.name));
    module.extern_structs = structs;
}

/// An extern struct named like a Potion declaration (`other`: its kind and
/// where it is) or like a lib module (`lib`).
fn extern_struct_name_error(st: &ast::ExternStruct, other: Option<(String, Option<(PathBuf, usize)>)>, lib: bool) -> Option<CompileError> {
    let message = if let Some((kind, at)) = other {
        let at = match at {
            Some((p, 0)) => format!(" in {}", p.display()),
            Some((p, line)) => format!(" in {}:{line}", p.display()),
            None => String::new(),
        };
        format!("extern struct `{}` has the name of {kind} `{}`{at}: rename one of them", st.name, st.name)
    } else if lib {
        format!(
            "extern struct `{}` has the name of the lib's `{}`, so the two would be mixed up: give it another name, as in `struct Ex{}(...)`",
            st.name, st.name, st.name
        )
    } else {
        return None;
    };
    Some(CompileError::new(message, st.span))
}

/// For a file of shared extern declarations whose Rust functions have Potion
/// bodies: a module holding those bodies, to type-check them on their own.
fn bodies_module(file: &ast::Module, shared: &externs::Shared) -> Result<Option<ast::Module>, CompileError> {
    if !file.is_extern_only() || !file.externs.iter().any(|e| e.rust && e.functions.iter().any(|f| f.body.is_some())) {
        return Ok(None);
    }
    let mut m = file.clone();
    m.name = BODIES_MODULE.to_string();
    m.functions.clear();
    inject_extern_bodies(&mut m, shared)?;
    Ok(Some(m))
}

/// The Erlang code that runs `Potion.migrations@` and stops the VM with
/// its outcome (`potion migrate`, `bin/<name> migrate`).
pub const MIGRATE_CALL: &str = "case catch 'Potion.migrations@':main() of {ok, _} -> halt(0); {error, MigrateWhy} when is_binary(MigrateWhy) -> io:format(standard_error, \"error: ~ts~n\", [MigrateWhy]), halt(1); {'EXIT', {undef, [{'Potion.migrations@', _, _, _} | _]}} -> io:format(standard_error, \"error: this build has no [sql] schema to apply~n\", []), halt(1); MigrateWhy -> io:format(standard_error, \"error: ~tp~n\", [MigrateWhy]), halt(1) end.";

/// The Erlang code that starts the Hex packages' applications before the
/// tests (`potion test`), each a `case` that stops the VM with a message
/// when one does not start. Each `case` has its own variable: the shell's
/// evaluator refuses a name bound in one `case` and again in the next.
pub fn start_apps(apps: &[String]) -> String {
    apps.iter()
        .enumerate()
        .map(|(i, a)| {
            let a = codegen::atom(a);
            format!("case application:ensure_all_started({a}) of {{ok, _}} -> ok; {{error, Why{i}}} -> io:format(standard_error, \"error: application `~s` did not start: ~tp~n\", [{a}, Why{i}]), halt(1) end, ")
        })
        .collect()
}

/// The Erlang code that loads application `name` without starting it, so that
/// its settings in sys.config can be read. A project without a supervisor has
/// no `.app` file: only its name is given then.
pub fn load_app(name: &str) -> String {
    let name = codegen::atom(name);
    format!(
        "case application:load({name}) of ok -> ok; {{error, {{already_loaded, _}}}} -> ok; _ -> application:load({{application, {name}, [{{description, \"\"}}, {{vsn, \"0\"}}, {{modules, []}}, {{registered, []}}, {{applications, [kernel, stdlib]}}]}}) end, "
    )
}

/// The Erlang code that runs before anything starts (`potion run`, `start`,
/// `test`, `repl`): it sets what the program's `[application] config` function
/// gives, if it has one, and starts the log. It stops the VM with a message
/// when one of them fails. (A release does it in release/potion_env.erl.)
pub fn config_call(outputs: &[CompileOutput]) -> String {
    let log = log_call();
    if !outputs.iter().any(|o| o.module == config::MODULE) {
        return log;
    }
    format!(
        "try {}:apply() catch _:ConfigWhy -> io:format(standard_error, \"error: the settings (`config` in potion.toml) failed: ~ts~n\",          [case ConfigWhy of {{missing_env, ConfigName}} -> [\"the environment variable \", ConfigName, \" is not set\"]; ConfigText when is_binary(ConfigText) -> ConfigText; _ -> io_lib:format(\"~tp\", [ConfigWhy]) end]), halt(1) end, {log}",
        codegen::atom(&codegen::beam_module(config::MODULE))
    )
}

/// Starts the program's log if it uses `Log` (`module "Potion.log@"` in
/// lib/Log.potion). A program that gets `Log` as it runs, at the prompt or in
/// new code, starts it with its first line.
fn log_call() -> String {
    "case code:ensure_loaded('Potion.log@') of {module, _} -> try 'Potion.log@':start() catch _:LogWhy -> io:format(standard_error, \"error: the log did not start: ~ts~n\", [case LogWhy of LogText when is_binary(LogText) -> LogText; _ -> io_lib:format(\"~tp\", [LogWhy]) end]), halt(1) end; _ -> persistent_term:put('Potion.log@', later) end, ".into()
}

/// Waits until the lines the program logged are written, before `halt()`,
/// which would lose the last ones.
pub const LOG_WRITTEN: &str = "logger_std_h:filesync(default), ";

/// The program's `[application] config` function as its tokens, without
/// places: whether it changed, apart from the code around it.
pub fn config_text(outputs: &[CompileOutput]) -> Option<String> {
    outputs.iter().find(|o| o.module == config::MODULE).map(|o| o.source.clone())
}

/// The options a unit is compiled with: those given, but the prompt's own
/// declarations (`potion repl`) build no native code.
fn unit_options<'a>(options: &'a Options, path: &Path) -> std::borrow::Cow<'a, Options> {
    if options.prompt.is_some() && path.starts_with(repl::PROMPT_DIR) && !options.no_nif {
        std::borrow::Cow::Owned(Options { no_nif: true, beam_fallback: true, ..options.clone() })
    } else {
        std::borrow::Cow::Borrowed(options)
    }
}

/// Marks the `extern rust` calls in `body` as those of a package.
fn rust_calls_of(body: &mut [ast::Stmt], package: usize) {
    fn expr(e: &mut ast::Expr, package: usize) {
        if let ast::ExprKind::ExternCall(ast::ExternCall { rust: Some(decl), .. }) = &mut e.kind {
            decl.package = package;
        }
        e.children_mut().into_iter().for_each(|c| expr(c, package));
        e.blocks_mut().into_iter().for_each(|b| rust_calls_of(b, package));
    }
    for s in body {
        s.exprs_mut().into_iter().for_each(|e| expr(e, package));
        s.blocks_mut().into_iter().for_each(|b| rust_calls_of(b, package));
    }
}

/// Decides what each `extern rust` call of the compiled functions becomes:
/// * with `no_nif`, or when the Rust module is not found, a call of the
///   function's Potion body (an error without one);
/// * with `beam_fallback`, the Rust call, whose BEAM copy calls the body
///   (an error without one);
/// * otherwise the Rust call alone.
///
/// Bodies are followed only where they run; those that never run are
/// removed. A body another module's inline function brought in is copied
/// from `bodies`. Returns the "not found" warnings and, with `no_nif`, the
/// functions (`Block.f`) whose bodies are used.
fn lower_rust_calls(
    module: &mut ast::Module,
    options: &Options,
    rusts: &[RustSetup],
    bodies: &HashMap<String, ast::Function>,
) -> Result<(Vec<Warning>, Vec<String>), CompileError> {
    use ast::{Expr, ExprKind, Stmt};
    struct Lower<'a> {
        options: &'a Options,
        /// What the code of each package can call.
        rusts: &'a [RustSetup],
        needed: Vec<String>,
        warnings: Vec<Warning>,
        used: Vec<String>,
        /// In a body (whose spans may be in another file): no warnings.
        quiet: bool,
    }
    impl Lower<'_> {
        fn stmts(&mut self, body: &mut [Stmt]) -> Result<(), CompileError> {
            for s in body.iter_mut() {
                for e in s.exprs_mut() {
                    self.expr(e)?;
                }
                for b in s.blocks_mut() {
                    self.stmts(b)?;
                }
            }
            Ok(())
        }
        fn expr(&mut self, e: &mut Expr) -> Result<(), CompileError> {
            for c in e.children_mut() {
                self.expr(c)?;
            }
            for b in e.blocks_mut() {
                self.stmts(b)?;
            }
            let ExprKind::ExternCall(c) = &mut e.kind else { return Ok(()) };
            let Some(decl) = &mut c.rust else { return Ok(()) };
            let path = format!("{}::{}", c.module, c.function);
            let first = c.module.split("::").next().unwrap_or_default().to_string();
            let known = self.rusts[decl.package].knows(&c.module);
            let shown = decl.body.as_deref().map(|b| b.trim_start_matches(ast::EXTERN_BODY_PREFIX)).map(|b| arity::plain(b).replacen("__", ".", 1)).unwrap_or_default();
            let add_body = format!("give it a Potion body in its declaration (`pure function {}(...): ... {{ ... }}`)", c.function);
            let setting = if self.options.no_nif { "`no_nif` (`--no-nif`)" } else { "`beam_fallback` (`--beam-fallback`)" };
            if self.options.no_nif || !known {
                let Some(body) = decl.body.clone() else {
                    if !known {
                        return Err(CompileError::new(
                            format!(
                                "unknown Rust crate `{first}` (in `{path}`): add it under [rust-dependencies] in {} (`{first} = \"<version>\"`), put `{first}.rs` in a source directory with `rust = true` under [build], or {add_body}",
                                project::FILE
                            ),
                            e.span,
                        ));
                    }
                    if self.options.computing {
                        return Err(CompileError::new(format!("`{path}` is a Rust function, and only Potion code runs while compiling, as this does: {add_body}"), e.span));
                    }
                    return Err(CompileError::new(
                        format!("`{path}` is a Rust function, which runs only in the NIF, and {setting} is on: {add_body}, or turn {setting} off"),
                        e.span,
                    ));
                };
                if self.options.no_nif {
                    if !self.used.contains(&shown) {
                        self.used.push(shown);
                    }
                } else if !self.quiet {
                    let fname = shown.rsplit('.').next().unwrap_or_default().to_string();
                    let message = format!("Rust module `{first}` not found; `{fname}` uses its Potion body");
                    if !self.warnings.iter().any(|w| w.message == message) {
                        self.warnings.push(Warning::new(Lint::MissingRust, message, e.span));
                    }
                }
                let args = std::mem::take(&mut c.args);
                if !self.needed.contains(&body) {
                    self.needed.push(body.clone());
                }
                e.kind = ExprKind::Call(body, args);
            } else if self.options.beam_fallback {
                let Some(body) = decl.body.clone() else {
                    return Err(CompileError::new(
                        format!("`{path}` is a Rust function, which runs only in the NIF, and {setting} is on, which needs every pure function to run on the BEAM too: {add_body}, or turn {setting} off"),
                        e.span,
                    ));
                };
                if !self.needed.contains(&body) {
                    self.needed.push(body);
                }
            } else {
                decl.body = None;
            }
            Ok(())
        }
    }
    let mut lower = Lower { options, rusts, needed: Vec::new(), warnings: Vec::new(), used: Vec::new(), quiet: false };
    let mut done: Vec<String> = Vec::new();
    for f in module.functions.iter_mut().filter(|f| !f.name.starts_with(ast::EXTERN_BODY_PREFIX)) {
        lower.stmts(&mut f.body)?;
    }
    // The bodies that run, and those their bodies call.
    lower.quiet = true;
    while let Some(name) = lower.needed.iter().find(|n| !done.contains(n)).cloned() {
        done.push(name.clone());
        if !module.functions.iter().any(|f| f.name == name) {
            if let Some(f) = bodies.get(&name) {
                module.functions.push(f.clone());
            }
        }
        if let Some(f) = module.functions.iter_mut().find(|f| f.name == name) {
            let mut body = std::mem::take(&mut f.body);
            let r = lower.stmts(&mut body);
            module.functions.iter_mut().find(|f| f.name == name).expect("there").body = body;
            r?;
        }
    }
    module.functions.retain(|f| !f.name.starts_with(ast::EXTERN_BODY_PREFIX) || done.contains(&f.name));
    Ok((lower.warnings, lower.used))
}

/// "Rust module `geometry` not found; `hypot` uses its Potion body", once
/// per function, at its first call (for `check` in an editor; a build says
/// the same through [`lower_rust_calls`]).
pub fn rust_body_warnings(module: &ast::Module, setup: &RustSetup) -> Vec<Warning> {
    fn walk(e: &ast::Expr, setup: &RustSetup, out: &mut Vec<Warning>) {
        if let ast::ExprKind::ExternCall(ast::ExternCall { rust: Some(decl), module, function, .. }) = &e.kind {
            if decl.body.is_some() && !setup.knows(module) {
                let first = module.split("::").next().unwrap_or_default();
                let message = format!("Rust module `{first}` not found; `{function}` uses its Potion body");
                if !out.iter().any(|w| w.message == message) {
                    out.push(Warning::new(Lint::MissingRust, message, e.span));
                }
            }
        }
        e.children().into_iter().for_each(|c| walk(c, setup, out));
        e.blocks().into_iter().flatten().for_each(|s| stmt(s, setup, out));
    }
    fn stmt(s: &ast::Stmt, setup: &RustSetup, out: &mut Vec<Warning>) {
        s.exprs().into_iter().for_each(|e| walk(e, setup, out));
        s.blocks().into_iter().flatten().for_each(|s| stmt(s, setup, out));
    }
    let mut out = Vec::new();
    for f in module.functions.iter().filter(|f| !f.name.starts_with(ast::EXTERN_BODY_PREFIX)) {
        f.body.iter().for_each(|s| stmt(s, setup, &mut out));
    }
    out
}

/// The error for a failed NIF build. rustc errors in an `extern rust` shim
/// point at the Potion declaration; errors in the project's `.rs` files and
/// anything else are shown as rustc gives them.
fn nif_build_error(out: &CompileOutput, stdout: &str, stderr: &str) -> String {
    let mut shown = Vec::new();
    for line in stdout.lines() {
        let Ok(msg) = serde_json::from_str::<serde_json::Value>(line) else { continue };
        if msg["reason"] != "compiler-message" || msg["message"]["level"] != "error" {
            continue;
        }
        let message = &msg["message"];
        let text = message["message"].as_str().unwrap_or("error").to_string();
        let rendered = message["rendered"].as_str().unwrap_or(&text).to_string();
        let primary = message["spans"].as_array().and_then(|s| s.iter().find(|s| s["is_primary"] == true)).cloned();
        let shim = primary.as_ref().and_then(|span| {
            let file = span["file_name"].as_str()?;
            let line = span["line_start"].as_u64()? as usize;
            (file == "lib.rs").then(|| out.rust_shims.iter().find(|s| (s.first..=s.last).contains(&line)))?
        });
        match shim {
            Some(shim) => {
                let (path, source) = match &shim.decl.path {
                    Some(p) => (p.clone(), std::fs::read_to_string(p).unwrap_or_default()),
                    None => (out.path.clone(), out.source.clone()),
                };
                let label = primary.as_ref().and_then(|s| s["label"].as_str()).map(|l| format!(" ({l})")).unwrap_or_default();
                let error = CompileError::new(
                    format!("the Rust function `{}` does not fit this declaration: {text}{label}", shim.path),
                    shim.decl.span,
                );
                shown.push(error.render(&path.display().to_string(), &source));
            }
            None => shown.push(rendered.trim_end().to_string()),
        }
    }
    if shown.is_empty() {
        return format!("cargo failed to build the NIF for pure functions of `{}`:\n{stderr}", out.module);
    }
    shown.dedup();
    shown.join("\n\n")
}

/// Makes every `extern rust` call outside pure functions (lambdas included)
/// a call of a generated private pure function that makes the call, so it
/// runs in the NIF with the checks of any pure function. One per Rust
/// function used; the names cannot clash with the module's functions.
fn rust_wrappers(module: &mut ast::Module) {
    use ast::{Expr, ExprKind, Stmt};
    struct Wrappers {
        taken: HashSet<String>,
        made: Vec<(usize, String, ast::ExternCall, error::Span)>,
    }
    impl Wrappers {
        fn name(&mut self, c: &ast::ExternCall, span: error::Span) -> String {
            let package = c.rust.as_ref().map_or(0, |d| d.package);
            let params = |c: &ast::ExternCall| c.rust.as_ref().map(|d| d.params.len());
            if let Some((_, name, _, _)) = self.made.iter().find(|(p, _, m, _)| *p == package && m.module == c.module && m.function == c.function && params(m) == params(c)) {
                return name.clone();
            }
            let clean: String = c.module.chars().map(|ch| if ch.is_ascii_alphanumeric() { ch } else { '_' }).collect();
            let base = format!("rust__{clean}__{}", c.function);
            let mut name = base.clone();
            let mut n = 1;
            while self.taken.contains(&name) {
                n += 1;
                name = format!("{base}_{n}");
            }
            self.taken.insert(name.clone());
            let template = ast::ExternCall { args: Vec::new(), ..c.clone() };
            self.made.push((package, name.clone(), template, span));
            name
        }
        fn stmts(&mut self, body: &mut [Stmt]) {
            for s in body.iter_mut() {
                s.exprs_mut().into_iter().for_each(|e| self.expr(e));
                s.blocks_mut().into_iter().for_each(|b| self.stmts(b));
            }
        }
        fn expr(&mut self, e: &mut Expr) {
            e.children_mut().into_iter().for_each(|c| self.expr(c));
            e.blocks_mut().into_iter().for_each(|b| self.stmts(b));
            if let ExprKind::ExternCall(c) = &mut e.kind {
                if c.rust.is_some() {
                    let name = self.name(c, e.span);
                    let args = std::mem::take(&mut c.args);
                    e.kind = ExprKind::Call(name, args);
                }
            }
        }
    }
    let mut w = Wrappers { taken: module.functions.iter().map(|f| f.name.clone()).collect(), made: Vec::new() };
    for f in module.functions.iter_mut().filter(|f| !f.pure) {
        w.stmts(&mut f.body);
    }
    for (_, name, template, span) in w.made {
        let decl = template.rust.clone().expect("rust call");
        let params: Vec<ast::Param> =
            decl.params.iter().enumerate().map(|(i, t)| ast::Param { name: format!("a{i}"), ty: t.clone(), span, default: None, label: None }).collect();
        let args = params
            .iter()
            .map(|p| {
                let mut v = Expr::new(ExprKind::Var(p.name.clone()), span);
                v.ty = Some(p.ty.clone());
                v
            })
            .collect();
        let mut call = Expr::new(ExprKind::ExternCall(ast::ExternCall { args, ..template }), span);
        call.ty = Some(decl.ret.clone());
        module.functions.push(ast::Function {
            infer: false,
            found: false,
            bounds: Vec::new(),
            visibility: ast::Visibility::Private,
            pure: true,
            portable: false,
            native: false,
            inline: false,
            name,
            type_params: Vec::new(),
            params,
            ret: decl.ret.clone(),
            receives: None,
            handler: None,
            clauses: ast::Clauses::None,
            body: vec![Stmt::Return { value: Some(call), span }],
            span,
        });
    }
}
