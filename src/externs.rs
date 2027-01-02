//! Shared extern declarations.
//!
//! An `export function` inside an `extern module` block can be called from
//! every file of the project without declaring it again. The project is every
//! `.potion` file under the directory of each file being compiled, plus the
//! `-I` directories (skipping `_build`, `target`, hidden directories and
//! directories with their own `potion.toml`); in a `potion.toml` project, its
//! `source` directories.
//! Blocks for the same module (by its Potion-side name) in different files are
//! merged; exporting the same function twice, or sharing one name for two
//! different Erlang/Elixir modules, is a collision error.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use crate::disk::same;
use crate::ast::{ExternFunction, ExternModule, ExternStruct, Module};
use crate::error::{CompileError, Span};
use crate::typecheck::{add_function, External, Interface, Interfaces, Sig};
use crate::{lexer, parser};

/// The exported extern declarations of a set of files, unmerged. Cheap to
/// clone; build it once with [`ExternIndex::scan`] and replace single files
/// with [`ExternIndex::with_file`] (an editor's unsaved text, for example).
#[derive(Debug, Clone, Default)]
pub struct ExternIndex {
    /// Per file: its extern modules, keeping only `export` functions.
    files: Vec<(PathBuf, Vec<ExternModule>)>,
    /// Files that mention `extern` but do not parse, with their error. Their
    /// declarations are missing; [`ExternIndex::skipped_note`] says so.
    pub skipped: Vec<(PathBuf, CompileError)>,
    /// Built from a `potion.toml` project ([`ExternIndex::scan_project`]):
    /// Potion modules are then found by content, through `modules`.
    pub by_content: bool,
    /// Every Potion module of a project scan, with its file.
    pub modules: Vec<(String, PathBuf)>,
    /// Every extern struct of the files read, `export` or not, with its file
    /// (each is declared once among them).
    pub structs: Vec<(ExternStruct, PathBuf)>,
}

/// One shared module: every exported function declared for it, merged.
#[derive(Debug, Clone)]
pub struct SharedModule {
    pub name: String,
    /// BEAM module atom (`math`, `Elixir.Date.Range`).
    pub beam: String,
    /// Where it was first declared.
    pub path: PathBuf,
    pub span: Span,
    pub functions: Vec<(ExternFunction, PathBuf)>,
}

/// A declaration that clashes with an earlier one.
#[derive(Debug, Clone)]
pub struct Collision {
    /// The shared module's Potion-side name.
    pub module: String,
    pub message: String,
    pub path: PathBuf,
    pub span: Span,
    /// The other declaration of the pair.
    pub other: PathBuf,
}

/// The merged view of an [`ExternIndex`].
#[derive(Debug, Clone, Default)]
pub struct Shared {
    pub modules: HashMap<String, SharedModule>,
    /// `export struct` declarations, by name, with their file.
    pub structs: HashMap<String, (ExternStruct, PathBuf)>,
    pub collisions: Vec<Collision>,
}

fn exported_only(module: &Module) -> Vec<ExternModule> {
    module
        .externs
        .iter()
        .filter_map(|e| {
            let functions: Vec<ExternFunction> = e.functions.iter().filter(|f| f.export).cloned().collect();
            let structure = e.structure.clone().filter(|s| s.export);
            (!functions.is_empty() || structure.is_some()).then(|| ExternModule { functions, structure, ..e.clone() })
        })
        .collect()
}

/// The directories whose `.potion` files make up the project of `files`.
pub fn project_roots(files: &[&Path], search: &[PathBuf]) -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = Vec::new();
    // Files that are not on disk (`<input>`, editor buffers of new files) have
    // no project of their own.
    let dirs = files
        .iter()
        .filter(|f| f.is_file())
        .map(|f| f.parent().map(|d| if d.as_os_str().is_empty() { Path::new(".") } else { d }).unwrap_or(Path::new(".")).to_path_buf());
    for dir in dirs.chain(search.iter().cloned()) {
        if !roots.iter().any(|r| same(r, &dir)) {
            roots.push(dir);
        }
    }
    roots
}

pub(crate) fn walk(dir: &Path, seen: &mut HashSet<PathBuf>, out: &mut Vec<PathBuf>) {
    walk_ext(dir, ".potion", seen, out)
}

/// Files ending in `ext` under `dir`, skipping `_build`, `target`, hidden
/// directories and directories of other projects.
pub(crate) fn walk_ext(dir: &Path, ext: &str, seen: &mut HashSet<PathBuf>, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        let Ok(kind) = entry.file_type() else { continue };
        if kind.is_dir() {
            // Another project's directory belongs to that project.
            let other_project = path.join(crate::project::FILE).is_file();
            if !(name.starts_with('.') || name == "_build" || name == "target" || other_project) {
                walk_ext(&path, ext, seen, out);
            }
        } else if name.ends_with(ext) {
            if seen.insert(path.canonicalize().unwrap_or_else(|_| path.clone())) {
                out.push(path);
            }
        }
    }
}

impl ExternIndex {
    /// Reads every `.potion` file under `roots`. Only files that contain the
    /// word `extern` are parsed, so a scan costs little more than reading the files.
    /// Without the files `known`, which [`ExternIndex::with_file`] adds.
    pub fn scan(roots: &[PathBuf], known: &[&Path]) -> ExternIndex {
        let mut paths = Vec::new();
        let mut seen = HashSet::new();
        for root in roots {
            walk(root, &mut seen, &mut paths);
        }
        paths.sort();
        let known: HashSet<_> = known.iter().filter_map(|p| crate::disk::real(p)).collect();
        paths.retain(|p| crate::disk::real(p).is_none_or(|r| !known.contains(&r)));
        Self::read(paths, false)
    }

    /// Reads every file of a `potion.toml` project: all of them are parsed,
    /// so Potion modules can be found by the name they declare.
    pub fn scan_project(project: &crate::project::Project) -> ExternIndex {
        // The `test/` folder too: its files are checked as the others.
        let mut files = project.files();
        files.retain(|p| !project.in_test_dir(p));
        files.extend(project.test_files());
        let mut index = Self::read(files, true);
        // The Potion packages it depends on: their modules, not their shared
        // externs (those are for the package itself).
        for p in project.packages().unwrap_or_default() {
            let files = p.files().into_iter().filter(|f| !crate::partial::is_test_file(f) && !p.in_test_dir(f)).collect();
            index.modules.extend(Self::read(files, true).modules);
        }
        index
    }

    /// An empty project index, to be filled with [`ExternIndex::with_file`].
    pub fn empty_project() -> ExternIndex {
        ExternIndex { by_content: true, ..Default::default() }
    }

    fn read(paths: Vec<PathBuf>, by_content: bool) -> ExternIndex {
        let mut index = ExternIndex { by_content, ..Default::default() };
        for path in paths {
            let Ok(source) = std::fs::read_to_string(&path) else { continue };
            if !by_content && !source.contains("extern") {
                continue;
            }
            // A part of a `partial` declaration may use the types of its
            // other parts: its names and extern blocks are still read.
            let parsed = lexer::lex(&source).and_then(parser::parse_unresolved).and_then(|mut m| {
                let partial = m.partial || m.structs.iter().any(|s| s.partial);
                match parser::resolve_types(&mut m, crate::builtin::prelude()) {
                    Err(_) if partial => Ok(m),
                    r => r.map(|_| m),
                }
            });
            match parsed {
                Ok(module) => {
                    if !module.is_extern_only() {
                        index.modules.push((module.name.clone(), path.clone()));
                    }
                    for s in &module.structs {
                        index.modules.push((s.name.clone(), path.clone()));
                    }
                    index.structs.extend(module.externs.iter().filter_map(|e| e.structure.clone()).map(|st| (st, path.clone())));
                    index.files.push((path, exported_only(&module)));
                }
                Err(e) => index.skipped.push((path, e)),
            }
        }
        index
    }

    /// The files that declare Potion module `name` (more than one is an error).
    pub fn module_files(&self, name: &str) -> Vec<&Path> {
        self.modules.iter().filter(|(n, _)| n == name).map(|(_, p)| p.as_path()).collect()
    }

    /// This index with `path`'s declarations taken from `module` instead of disk.
    pub fn with_file(&self, path: &Path, module: &Module) -> ExternIndex {
        self.clone().with_files(&[(path, module)])
    }

    /// [`ExternIndex::with_file`] for each of `given` in turn: of two for one
    /// file, the last counts.
    pub fn with_files(mut self, given: &[(&Path, &Module)]) -> ExternIndex {
        // (By where they really are, as `disk::same` compares them.)
        let at = |p: &Path| crate::disk::real(p).map_or_else(|| p.to_path_buf(), |r| r.to_path_buf());
        let last: HashMap<PathBuf, usize> = given.iter().enumerate().map(|(k, (p, _))| (at(p), k)).collect();
        let other = |p: &Path| !last.contains_key(&at(p));
        self.files.retain(|(p, _)| other(p));
        self.skipped.retain(|(p, _)| other(p));
        self.structs.retain(|(_, p)| other(p));
        if self.by_content {
            self.modules.retain(|(_, p)| other(p));
        }
        for (_, (path, module)) in given.iter().enumerate().filter(|(k, (p, _))| last[&at(p)] == *k) {
            self.structs.extend(module.externs.iter().filter_map(|e| e.structure.clone()).map(|st| (st, path.to_path_buf())));
            self.files.push((path.to_path_buf(), exported_only(module)));
            if self.by_content {
                if !module.is_extern_only() {
                    self.modules.push((module.name.clone(), path.to_path_buf()));
                }
                for s in &module.structs {
                    self.modules.push((s.name.clone(), path.to_path_buf()));
                }
            }
        }
        self
    }

    /// Merges the declarations by module name, collecting collisions.
    pub fn shared(&self) -> Shared {
        let mut shared = Shared::default();
        for (path, externs) in &self.files {
            for ext in externs {
                if let Some(st) = &ext.structure {
                    if let Some(c) = struct_collision(&shared.structs, st, path) {
                        shared.collisions.push(Collision { module: ext.name.clone(), ..c });
                    } else {
                        shared.structs.insert(st.name.clone(), (st.clone(), path.clone()));
                    }
                }
                // A block that shares only its struct shares no module name.
                if ext.functions.is_empty() {
                    continue;
                }
                let beam = ext.beam_name();
                let module = shared.modules.entry(ext.name.clone()).or_insert_with(|| SharedModule {
                    name: ext.name.clone(),
                    beam: beam.clone(),
                    path: path.clone(),
                    span: ext.span,
                    functions: Vec::new(),
                });
                if module.beam != beam {
                    shared.collisions.push(Collision {
                        module: ext.name.clone(),
                        message: format!(
                            "extern module `{}` is shared as `{}` here, but as `{}` in {}:{}",
                            ext.name, beam, module.beam, module.path.display(), module.span.line
                        ),
                        path: path.clone(),
                        span: ext.span,
                        other: module.path.clone(),
                    });
                    continue;
                }
                for f in &ext.functions {
                    if let Some((g, gpath)) = module.functions.iter().find(|(g, _)| g.name == f.name && g.params.len() == f.params.len()) {
                        shared.collisions.push(Collision {
                            module: ext.name.clone(),
                            message: format!(
                                "`{}.{}` is exported twice: here and in {}:{}:{}",
                                ext.name, f.name, gpath.display(), g.span.line, g.span.col
                            ),
                            path: path.clone(),
                            span: f.span,
                            other: gpath.clone(),
                        });
                        continue;
                    }
                    module.functions.push((f.clone(), path.clone()));
                }
            }
        }
        shared
    }

    /// A note for "unknown module/function" errors when some files could not
    /// be read, so a missing shared declaration is not a silent mystery.
    pub fn skipped_note(&self) -> Option<String> {
        if self.skipped.is_empty() {
            return None;
        }
        let list: Vec<String> = self
            .skipped
            .iter()
            .map(|(p, e)| format!("{}:{}: {}", p.display(), e.span.line, e.message))
            .collect();
        Some(format!(
            "note: these files mention `extern` but do not parse, so any shared declarations in them were not seen: {}",
            list.join("; ")
        ))
    }
}

/// Where `st` (declared in `path`) clashes with a struct of `known`: the
/// same name, or the same Elixir struct under another name.
pub fn struct_collision(known: &HashMap<String, (ExternStruct, PathBuf)>, st: &ExternStruct, path: &Path) -> Option<Collision> {
    let same = |o: &ExternStruct, p: &Path| o.span == st.span && same(p, path);
    let message = if let Some((o, p)) = known.get(&st.name).filter(|(o, p)| !same(o, p)) {
        (format!("extern struct `{}` is declared twice: here and in {}:{}:{} (declare it once, with `export struct`, to use it in several files)", st.name, p.display(), o.span.line, o.span.col), p)
    } else if let Some((o, p)) = known.values().find(|(o, p)| o.tag == st.tag && !same(o, p)) {
        let elixir = st.tag.strip_prefix("Elixir.").unwrap_or(&st.tag);
        (format!("Elixir's `{elixir}` struct is declared twice: as `{}` here and as `{}` in {}:{}:{} (declare it once, with `export struct`, to use it in several files)", st.name, o.name, p.display(), o.span.line, o.span.col), p)
    } else {
        return None;
    };
    Some(Collision { module: st.name.clone(), message: message.0, path: path.to_path_buf(), span: st.span, other: message.1.clone() })
}

impl Shared {
    /// `t` with the names of shared extern structs as their types: their
    /// names are global, so every file that sees a declaration sees them.
    fn with_structs(&self, t: &crate::ast::Type) -> crate::ast::Type {
        use crate::ast::Type;
        t.resolve(&|n, a| {
            Ok(if a.is_empty() && self.structs.contains_key(n) { Type::Struct(n.to_string(), Vec::new()) } else { Type::Named(n.to_string(), a) })
        })
        .unwrap_or_else(|_| t.clone())
    }

    /// The shared modules as callable interfaces.
    pub fn interfaces(&self) -> Interfaces {
        self.modules
            .values()
            .map(|m| {
                let mut iface = Interface::new();
                for (f, path) in &m.functions {
                    let sig = Sig {
                        type_params: f.type_params.clone(),
                        header_params: Vec::new(),
                        params: f.params.iter().map(|p| self.with_structs(&p.ty)).collect(),
                        ret: self.with_structs(&f.ret),
                        pure: m.beam.starts_with(crate::ast::RUST_PREFIX),
                        exported: true,
                        arities: Vec::new(),
                        external: Some(External::new(
                            &m.beam,
                            &f.target,
                            f.unchecked,
                            f.quiet,
                            crate::ast::RustDecl {
                                path: Some(path.clone()),
                                span: f.span,
                                params: f.params.iter().map(|p| p.ty.clone()).collect(),
                                ret: f.ret.clone(),
                                body: f.body.is_some().then(|| crate::ast::extern_body_name(&m.name, &f.name, f.params.len())),
                                package: 0,
                            },
                        )),
                        lib: false,
                        receives: None,
                        inline: false,
                        fields: None,
                        handler: None,
                        names: f.params.iter().map(|p| p.name.clone()).collect(),
                        defaults: Vec::new(),
                        overloads: Vec::new(),
                        iface: None,
                        bounds: Vec::new(),
                        annotation: None,
                        deprecated: None,
                        operators: Vec::new(),
                        unique: false,
                        quiet: false,
                        json_keys: Vec::new(),
                        json_rules: Vec::new(),
                    };
                    add_function(&mut iface, &f.name, sig);
                }
                (m.name.clone(), iface)
            })
            .collect()
    }

    /// The first collision that concerns the file `path` (which declares
    /// `module`): one of its own declarations, or a shared module it uses.
    pub fn collision_for(&self, path: &Path, module: &Module, used: &[String]) -> Option<CompileError> {
        self.collisions.iter().find_map(|c| {
            if same(&c.path, path) {
                return Some(CompileError::new(c.message.clone(), c.span));
            }
            let name = c.module.as_str();
            if same(&c.other, path) || used.iter().any(|u| u == name) {
                let span = module.externs.iter().find(|e| e.name == name).map(|e| e.span).unwrap_or(module.span);
                return Some(CompileError::new(format!("{} ({})", c.message, c.path.display()), span));
            }
            None
        })
    }

    /// A file's own block for a shared module must name the same Erlang/Elixir
    /// module; its functions are then added to (and replace, in that file) the
    /// shared ones.
    pub fn check_local(&self, module: &Module) -> Result<(), CompileError> {
        for ext in &module.externs {
            if let Some(m) = self.modules.get(&ext.name) {
                if m.beam != ext.beam_name() {
                    return Err(CompileError::new(
                        format!(
                            "extern module `{}` is `{}` here, but the shared declaration in {}:{} is `{}`",
                            ext.name,
                            ext.beam_name(),
                            m.path.display(),
                            m.span.line,
                            m.beam
                        ),
                        ext.span,
                    ));
                }
            }
        }
        Ok(())
    }
}
