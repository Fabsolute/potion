//! `@embed("welcome.txt") const WELCOME: string;`: a constant whose value is
//! a file's content, read while compiling. The path starts at the `.potion`
//! file's folder and stays in the project (the folder with potion.toml, or
//! the file's own folder without one). The file is read when its module is
//! parsed, so everything after sees an ordinary constant.
//!
//! One of another type than `string` and `bytes` is read from a `.json` file
//! by the lib's own `Json.decode`, which runs while compiling (see
//! `json_constants` in lib.rs) before any constant is used.

use crate::ast::{Annotation, Expr, ExprKind, Function, Module, Raw, SegKind, Segment, Type, UnOp};
use crate::error::{CompileError, Result, Span};
use crate::runner::{Answer, Term};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf};
use std::sync::{LazyLock, Mutex, MutexGuard};

/// `@embed(...)` of a constant without a value.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Embed {
    /// The path as written.
    pub path: String,
    /// Where it is written.
    pub span: Span,
    /// The text of a `.json` file whose value (of the constant's type) is
    /// not known yet: `json_constants` in lib.rs reads it.
    pub json: Option<Json>,
    /// Why the value cannot be known, for a file that is checked alone.
    pub problem: Option<CompileError>,
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct Json(pub std::sync::Arc<str>);

impl std::fmt::Debug for Json {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "Json({} bytes)", self.0.len())
    }
}

/// The folder a file's embedded files stay in.
fn root(source: &Path) -> PathBuf {
    let dir = source.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let dir = dir.canonicalize().unwrap_or_else(|_| dir.to_path_buf());
    dir.ancestors().find(|d| d.join(crate::project::FILE).is_file()).unwrap_or(&dir).to_path_buf()
}

/// The file that `path`, written in `source`, means.
fn file(source: &Path, path: &str) -> std::result::Result<PathBuf, String> {
    if path.is_empty() {
        return Err("`@embed` takes the path of a file: `@embed(\"welcome.txt\")`".into());
    }
    if Path::new(path).is_absolute() || Path::new(path).components().any(|c| matches!(c, Component::Prefix(_))) {
        return Err(format!("`{path}` starts at the root of the disk: the path of an embedded file starts at the folder of this file"));
    }
    let dir = source.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let full = dir.join(path);
    let real = full.canonicalize().map_err(|_| format!("there is no file `{path}` (looked for {})", full.display()))?;
    let root = root(source);
    if !real.starts_with(&root) {
        return Err(format!("`{path}` is outside of the project ({}): an embedded file is in it", root.display()));
    }
    if real.is_dir() {
        return Err(format!(
            "`{path}` is a folder, and `@embed` takes one file: files that are many, large or changed without a new build go in the project's `{}/` folder",
            crate::deps::PRIV
        ));
    }
    // `src/../emails/hi.txt` as `emails/hi.txt`.
    let mut plain = PathBuf::new();
    for c in full.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir if matches!(plain.components().next_back(), Some(Component::Normal(_))) => {
                plain.pop();
            }
            c => plain.push(c),
        }
    }
    Ok(plain)
}

/// Gives the constants of `module`, declared in `source`, their files'
/// contents.
pub fn read(module: &mut Module, source: &Path) -> Result<()> {
    let name = module.name.clone();
    for c in &mut module.consts {
        let Some(e) = &mut c.embed else { continue };
        let span = e.span;
        let fail = |message: String| CompileError::new(message, span);
        let content = std::fs::read(file(source, &e.path).map_err(fail)?).map_err(|why| fail(format!("cannot read `{}`: {why}", e.path)))?;
        let text = |content: Vec<u8>, hint: &str| {
            String::from_utf8(content).map_err(|why| fail(format!("`{}` is not UTF-8 text (byte {}){hint}", e.path, why.utf8_error().valid_up_to())))
        };
        match &c.ty {
            Some(Type::Bytes) => {
                let value = Expr::new(ExprKind::Str(String::new()), span);
                c.value = Expr::new(ExprKind::Bytes(vec![Segment { kind: SegKind::Raw(Raw(content.into())), value, span }]), span);
            }
            Some(Type::String) => {
                c.value = Expr::new(ExprKind::Str(text(content, &format!(", which a `string` is: write `const {}: bytes;`", c.name))?), span);
            }
            Some(t) if !e.path.ends_with(".json") => {
                return Err(fail(format!("`{}` is embedded as a `string` or `bytes`: only a `.json` file is read as a value of another type (`{t}`)", e.path)));
            }
            _ => {
                e.json = Some(Json(text(content, "")?.into()));
                match alone(source, &name, &c.name) {
                    Some(Ok(value)) => {
                        c.value = value;
                        e.json = None;
                    }
                    Some(Err(why)) => e.problem = Some(CompileError { span, ..why }),
                    None => {}
                }
            }
        }
    }
    Ok(())
}

/// The values of constants read from JSON: by the constant's module and name.
pub type Values = HashMap<(String, String), Expr>;

/// Reads the constants of the program that the file `path` is of.
type Reader = Box<dyn Fn() -> std::result::Result<Values, crate::FileError>>;

struct Alone {
    read: Reader,
    values: Option<std::result::Result<Values, crate::FileError>>,
}

/// What ran for a program, by a hash of the code that was needed.
static KNOWN: LazyLock<Mutex<HashMap<u64, Vec<Answer>>>> = LazyLock::new(Default::default);

pub fn known() -> MutexGuard<'static, HashMap<u64, Vec<Answer>>> {
    KNOWN.lock().unwrap_or_else(|e| e.into_inner())
}

thread_local! {
    /// While a file is checked alone: how to read the program's constants,
    /// once the first one is met.
    static ALONE: RefCell<Option<Alone>> = const { RefCell::new(None) };
    /// What the calls of the last build for them gave, and what is known of
    /// earlier ones.
    static ANSWERS: RefCell<Vec<Answer>> = const { RefCell::new(Vec::new()) };
    static SAID: RefCell<HashMap<String, Answer>> = RefCell::default();
    /// What the last build for them found.
    static FOUND: RefCell<Values> = RefCell::default();
}

/// While it lives, a constant read from JSON gets its value from `read`.
pub struct Checking(Option<Alone>);

impl Checking {
    pub fn new(read: Reader) -> Checking {
        Checking(ALONE.with(|a| a.replace(Some(Alone { read, values: None }))))
    }
}

impl Drop for Checking {
    fn drop(&mut self) {
        ALONE.with(|a| a.replace(self.0.take()));
    }
}

fn alone(source: &Path, module: &str, name: &str) -> Option<Result<Expr>> {
    // (Taken out: the build that reads them parses the same files.)
    let mut a = ALONE.with(|a| a.borrow_mut().take())?;
    let values = a.values.get_or_insert_with(|| (a.read)());
    let result = match values {
        Ok(values) => values.get(&(module.to_string(), name.to_string())).cloned().ok_or_else(|| CompileError::new(format!("the value of `{name}` is not known"), Default::default())),
        Err(why) if crate::disk::same(&why.path, source) => Err(why.error.clone()),
        Err(why) => Err(CompileError::new(
            format!("the value of `{name}` is not known: {} (in {}:{})", why.error.message, why.path.display(), why.error.span.line),
            Default::default(),
        )),
    };
    ALONE.with(|b| b.replace(Some(a)));
    Some(result)
}

pub fn answered(answers: std::result::Result<Vec<Answer>, crate::runner::Failed>) {
    ANSWERS.with(|a| a.replace(answers.unwrap_or_default()));
}

pub fn take_answers() -> Vec<Answer> {
    ANSWERS.with(|a| a.take())
}

pub fn keep_answers(answers: impl Iterator<Item = (String, Answer)>) {
    SAID.with(|s| s.borrow_mut().extend(answers));
}

pub fn known_answer(key: &str) -> Option<Answer> {
    SAID.with(|s| s.borrow().get(key).cloned())
}

pub fn forget() {
    SAID.with(|s| s.borrow_mut().clear());
}

pub fn found(values: Values) {
    FOUND.with(|f| f.replace(values));
}

pub fn take_found() -> Values {
    FOUND.with(|f| f.take())
}

/// A value that ran code gave, as an expression. `structs` names a struct by
/// its Erlang module.
pub fn expr(t: &Term, structs: &dyn Fn(&str) -> Option<String>, span: Span) -> std::result::Result<Expr, String> {
    let at = |k| Expr::new(k, span);
    let all = |ts: &[Term]| ts.iter().map(|t| expr(t, structs, span)).collect::<std::result::Result<Vec<_>, _>>();
    let negative = |e: Expr| at(ExprKind::Unary(UnOp::Neg, Box::new(e)));
    Ok(match t {
        Term::Int(n) => match n.strip_prefix('-') {
            Some(n) => negative(at(ExprKind::Int(n.to_string()))),
            None => at(ExprKind::Int(n.clone())),
        },
        Term::Float(x) => {
            let digits = at(ExprKind::Float(format!("{:?}", x.abs())));
            if x.is_sign_negative() { negative(digits) } else { digits }
        }
        Term::Atom(a) if a == "true" || a == "false" => at(ExprKind::Bool(a == "true")),
        Term::Atom(a) => at(ExprKind::Atom(a.clone())),
        Term::Binary(b) => match String::from_utf8(b.clone()) {
            Ok(text) => at(ExprKind::Str(text)),
            Err(_) => at(ExprKind::Bytes(vec![Segment { kind: SegKind::Raw(Raw(b.clone().into())), value: at(ExprKind::Str(String::new())), span }])),
        },
        Term::List(ts) => at(ExprKind::List(all(ts)?)),
        Term::Tuple(ts) => at(ExprKind::Tuple(all(ts)?)),
        Term::Map(ts) => at(ExprKind::Map(ts.iter().map(|(k, v)| Ok((expr(k, structs, span)?, expr(v, structs, span)?))).collect::<std::result::Result<_, String>>()?)),
        Term::Struct(module, fields) => {
            let name = structs(module).ok_or_else(|| format!("a value of `{module}`, which is no struct"))?;
            let args = fields.iter().map(|(n, v)| Ok(at(ExprKind::NamedArg(n.clone(), Box::new(expr(v, structs, span)?))))).collect::<std::result::Result<_, String>>()?;
            at(ExprKind::Call(name, args))
        }
        Term::Other => return Err("a function or another value that only a running program has".into()),
    })
}

/// Puts in place of each use of the constant `name` of `module`, in code of
/// `from`, a call of `stand_in`. Says whether there was one.
pub fn replace(body: &mut [crate::ast::Stmt], from: &str, module: &str, name: &str, stand_in: &str) -> bool {
    struct Uses<'a> {
        own: bool,
        module: &'a str,
        name: &'a str,
        stand_in: &'a str,
        found: bool,
    }
    impl Uses<'_> {
        fn is(&self, m: &str) -> bool {
            m == self.module || self.module.strip_suffix(m).is_some_and(|rest| rest.ends_with('.'))
        }
        fn stmts(&mut self, body: &mut [crate::ast::Stmt]) {
            for s in body {
                s.exprs_mut().into_iter().for_each(|e| self.expr(e));
                s.blocks_mut().into_iter().for_each(|b| self.stmts(b));
            }
        }
        fn expr(&mut self, e: &mut Expr) {
            let here = match &e.kind {
                ExprKind::Var(n) => self.own && n == self.name,
                ExprKind::FnRef(m, n) => n == self.name && self.is(m),
                ExprKind::Field(target, n) => n == self.name && matches!(&target.kind, ExprKind::Var(m) if self.is(m)),
                _ => false,
            };
            if here {
                self.found = true;
                e.kind = match self.own {
                    true => ExprKind::Call(self.stand_in.to_string(), Vec::new()),
                    false => ExprKind::RemoteCall(self.module.to_string(), self.stand_in.to_string(), Vec::new()),
                };
                return;
            }
            e.children_mut().into_iter().for_each(|c| self.expr(c));
            e.blocks_mut().into_iter().for_each(|b| self.stmts(b));
        }
    }
    let mut uses = Uses { own: from == module, module, name, stand_in, found: false };
    uses.stmts(body);
    uses.found
}

/// Leaves of the program's declarations (`modules`, not the lib's) only what
/// may be reached from the functions named `computed@...`: a declaration, a
/// function or a constant whose name is nowhere in the code that is kept goes
/// away. (By every text of the syntax tree: more is kept than is used, never
/// less.) Says for each whether it stays. Constants from JSON never do.
pub fn prune(modules: &mut [&mut Module]) -> Vec<bool> {
    let mut named: HashSet<String> = HashSet::new();
    let names = |text: String, named: &mut HashSet<String>| {
        for (i, part) in text.split('"').enumerate() {
            // (Names that are declared, and those of fields, call nothing.)
            let before = if i > 0 { text[..part.as_ptr() as usize - text.as_ptr() as usize - 1].as_bytes() } else { b"" };
            if i % 2 == 1 && !before.ends_with(b"name: ") && !before.ends_with(b"NamedArg(") && !before.ends_with(b" Field(") {
                named.insert(part.to_string());
                // (`Shop.small` of `@Shop.small()`.)
                if let Some((module, name)) = part.rsplit_once('.').filter(|_| part.len() < 200) {
                    named.extend([module.to_string(), name.to_string()]);
                }
            }
        }
    };
    let computed = |f: &Function| f.name.starts_with("computed@");
    let mut kept: Vec<bool> = modules.iter().map(|m| m.functions.iter().any(computed)).collect();
    let mut shells = vec![false; modules.len()];
    let mut functions: Vec<Vec<bool>> = modules.iter().map(|m| vec![false; m.functions.len()]).collect();
    let mut consts: Vec<Vec<bool>> = modules.iter().map(|m| vec![false; m.consts.len()]).collect();
    loop {
        let mut more = false;
        for (i, m) in modules.iter_mut().enumerate() {
            // (A type may name it from its namespace: `Plan` for `Shop.Plan`.)
            kept[i] |= std::iter::successors(Some(m.name.as_str()), |n| n.split_once('.').map(|(_, rest)| rest)).any(|n| named.contains(n));
            if !kept[i] {
                continue;
            }
            if !shells[i] {
                (shells[i], more) = (true, true);
                let plain = |a: &Annotation| matches!(a.target, crate::ast::AnnotationTarget::Function(_));
                m.tests = Default::default();
                m.docs = Default::default();
                let (fs, cs) = (std::mem::take(&mut m.functions), std::mem::take(&mut m.consts));
                let (on_functions, on_fields) = std::mem::take(&mut m.annotations).into_iter().partition(plain);
                m.annotations = on_fields;
                m.annotations.iter().for_each(|a| names(format!("({:?})", a.name), &mut named));
                names(format!("{m:?}"), &mut named);
                m.annotations.extend::<Vec<Annotation>>(on_functions);
                (m.functions, m.consts) = (fs, cs);
            }
            // (An interface may call any of a struct's functions.)
            let whole = !m.implements.is_empty() || m.server || m.supervisor.is_some() || m.interface.is_some();
            for (f, done) in m.functions.iter().zip(&mut functions[i]) {
                if !*done && (whole || computed(f) || f.name.starts_with(crate::ast::EXTERN_BODY_PREFIX) || named.contains(crate::arity::plain(&f.name))) {
                    (*done, more) = (true, true);
                    names(format!("{f:?}"), &mut named);
                    let on = |a: &&Annotation| matches!(&a.target, crate::ast::AnnotationTarget::Function(n) if *n == f.name);
                    m.annotations.iter().filter(on).for_each(|a| names(format!("{a:?} ({:?})", a.name), &mut named));
                }
            }
            for (c, done) in m.consts.iter().zip(&mut consts[i]) {
                if !*done && c.embed.as_ref().is_none_or(|e| e.json.is_none()) && named.contains(&c.name) {
                    (*done, more) = (true, true);
                    names(format!("{c:?}"), &mut named);
                }
            }
        }
        if !more {
            break;
        }
    }
    for (i, m) in modules.iter_mut().enumerate() {
        let (mut f, mut c) = (functions[i].iter(), consts[i].iter());
        m.functions.retain(|_| f.next().copied().unwrap_or(false));
        m.consts.retain(|_| c.next().copied().unwrap_or(false));
        let left: HashSet<&String> = m.functions.iter().map(|f| &f.name).collect();
        m.annotations.retain(|a| !matches!(&a.target, crate::ast::AnnotationTarget::Function(n) if !left.contains(n)));
    }
    // (Nor `@validates`: the annotations it names may be gone.)
    for m in modules.iter_mut() {
        let me = Module { functions: Vec::new(), ..(**m).clone() };
        m.annotations.retain(|a| !crate::consts::validates(&me, a));
    }
    kept
}

/// The files that the sources `files` embed, as far as they are there: what
/// a build depends on besides them, and what a package has to hold.
pub fn files(sources: &[PathBuf]) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for source in sources {
        let Ok(text) = std::fs::read_to_string(source) else { continue };
        if !text.contains("@embed") {
            continue;
        }
        let Ok(module) = crate::lexer::lex(&text).and_then(crate::parser::parse_unresolved) else { continue };
        for d in module.split() {
            for e in d.consts.iter().filter_map(|c| c.embed.as_ref()) {
                // (One that is missing is watched too: it may come.)
                let dir = source.parent().unwrap_or(Path::new("."));
                out.push(file(source, &e.path).unwrap_or_else(|_| dir.join(&e.path)));
            }
        }
    }
    out.sort();
    out.dedup();
    out
}
