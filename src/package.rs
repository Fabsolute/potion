//! Hex packages of Potion projects (`potion package`, used by `potion
//! publish`).
//!
//! A package holds the project's `.potion` sources and `potion.toml` (Potion
//! projects compile it from them), and the generated Erlang code, with
//! `src/<name>.app.src` and `rebar.config`, so that rebar3 (and Mix) build it
//! for Erlang and Elixir users, who need no Potion. Pure functions are BEAM
//! code there (as with `no_nif`). The lib's and the run time's modules are not
//! in it: they are the package [`crate::deps::POTION_LIB`], which every
//! package depends on, with the compiler's version.

use std::path::{Path, PathBuf};

use crate::project::{Project, POTION_VERSION};
use crate::{CompileOutput, Options, Tests};

/// A package written to a folder.
#[derive(Debug)]
pub struct Built {
    pub name: String,
    pub version: String,
    /// The folder: `<output>/package/<name>-<version>`.
    pub dir: PathBuf,
    /// Its files, relative to `dir`, sorted.
    pub files: Vec<PathBuf>,
}

/// The modules of the run time, in `potion_lib` as Erlang source.
const RUNTIME: &[(&str, &str)] = &[
    ("Potion.iface@", include_str!("runtime/iface.erl")),
    ("Potion.json@", include_str!("runtime/json.erl")),
    ("Potion.keyed@", include_str!("runtime/keyed.erl")),
    ("Potion.migrate@", include_str!("runtime/migrate.erl")),
    ("Potion.monitor@", include_str!("runtime/monitor.erl")),
    ("Potion.num@", include_str!("runtime/num.erl")),
    ("Potion.task@", include_str!("runtime/task.erl")),
    ("Potion.topic@", include_str!("runtime/topic.erl")),
];

/// rebar3's options for generated code: its lines point into `.potion`
/// files, which rebar3's rich messages cannot show, and its unused
/// variables are the compiler's.
const REBAR_OPTS: &str = "{erl_opts, [debug_info, nowarn_unused_vars]}.\n{compiler_error_format, minimal}.\n";

/// The license of `potion_lib`, also `lib/LICENSE`.
const LIB_LICENSE: &str = include_str!("../lib/LICENSE");

fn io(path: &Path) -> impl Fn(std::io::Error) -> String + '_ {
    move |e| format!("{}: {e}", path.display())
}

/// An Erlang string literal.
fn erl_string(s: &str) -> String {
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

/// What a package needs before it can be published.
pub fn check_publishable(project: &Project) -> Result<(), String> {
    let pkg = project
        .package
        .as_ref()
        .ok_or_else(|| format!("{} has no [package] section: add one, with `description` and `licenses`", crate::project::FILE))?;
    let mut missing = Vec::new();
    if pkg.description.as_deref().is_none_or(|d| d.trim().is_empty()) {
        missing.push("`description = \"...\"`");
    }
    if pkg.licenses.is_empty() {
        missing.push("`licenses = [\"MIT\"]` (SPDX identifiers)");
    }
    if !missing.is_empty() {
        return Err(format!("[package] needs {} to publish", missing.join(" and ")));
    }
    if let Some(name) = project.path_dependencies.keys().next() {
        return Err(format!(
            "[dependencies] `{name}` is a folder: a published package depends on Hex packages only (`{name} = \"~> 0.1\"`)"
        ));
    }
    Ok(())
}

/// The generated Erlang of `outputs` (a module, and its Elixir bridge) into
/// `src`; returns the files written.
fn write_erl_files(outputs: &[CompileOutput], work: &Path, src: &Path) -> Result<Vec<PathBuf>, String> {
    let mut written = Vec::new();
    for out in outputs {
        let forms = crate::write_forms(out, work).map_err(io(work))?;
        written.push(crate::write_erl(&forms, src)?);
        if !out.bridge.is_empty() {
            let bridge = work.join(format!("Elixir.{}.abstr", out.beam()));
            std::fs::write(&bridge, &out.bridge).map_err(io(&bridge))?;
            written.push(crate::write_erl(&bridge, src)?);
        }
    }
    Ok(written)
}

/// A fresh, empty folder.
fn fresh(dir: &Path) -> Result<(), String> {
    if dir.exists() {
        std::fs::remove_dir_all(dir).map_err(io(dir))?;
    }
    std::fs::create_dir_all(dir.join("src")).map_err(io(dir))
}

fn copy(from: &Path, to: &Path) -> Result<(), String> {
    if let Some(parent) = to.parent() {
        std::fs::create_dir_all(parent).map_err(io(parent))?;
    }
    std::fs::copy(from, to).map(|_| ()).map_err(io(from))
}

/// potion.toml as written, with `[package] potion` saying which Potion it
/// needs (this one, unless it says so already).
pub fn packaged_toml(text: &str) -> String {
    let mut out = String::new();
    let mut in_package = false;
    let mut said = false;
    for line in text.lines() {
        let t = line.trim();
        if t.starts_with('[') {
            if in_package && !said {
                out.push_str(&format!("potion = \"{POTION_VERSION}\"\n"));
                said = true;
            }
            in_package = t == "[package]";
        } else if in_package && t.starts_with("potion") && t[6..].trim_start().starts_with('=') {
            said = true;
        }
        out.push_str(line);
        out.push('\n');
    }
    if in_package && !said {
        out.push_str(&format!("potion = \"{POTION_VERSION}\"\n"));
    }
    out
}

/// Builds the package of `project` into `<output>/package/<name>-<version>`
/// (or `dir`): checks it as for publishing, compiles it with pure functions
/// as BEAM code, and writes its files.
pub fn build(project: &Project, dir: Option<&Path>) -> Result<Built, String> {
    check_publishable(project)?;
    let rust = project.rust_setup()?;
    let options = Options {
        beam_fallback: true,
        no_nif: true,
        rust,
        tests: Tests::Leave,
        relative_to: Some(project.root.canonicalize().unwrap_or_else(|_| project.root.clone())),
        ..Default::default()
    };
    // An `extern rust` function needs a Potion body: the package's Erlang
    // code runs without Rust.
    let outputs = crate::compile_project(project, &options).map_err(|mut e| {
        if e.error.message.contains("runs only in the NIF") {
            e.error.message = e.error.message.replace(
                "and `no_nif` (`--no-nif`) is on: give it a Potion body in its declaration",
                "and a package's Erlang code (for Erlang and Elixir projects) runs without Rust: give it a Potion body in its declaration",
            );
            if let Some(i) = e.error.message.find(", or turn `no_nif`") {
                e.error.message.truncate(i);
            }
        }
        e.render()
    })?;
    let name = project.name.clone();
    let version = project.version.clone();
    let dir = dir.map(Path::to_path_buf).unwrap_or_else(|| project.output.join("package").join(format!("{name}-{version}")));
    fresh(&dir)?;
    let work = project.output.join("package").join(".work");
    std::fs::create_dir_all(&work).map_err(io(&work))?;
    let src = dir.join("src");

    // The generated code: the project's own modules only.
    let own: Vec<CompileOutput> = outputs
        .into_iter()
        // (With `no_nif`, a module's "native" one holds the BEAM code of its
        // pure functions.)
        .filter(|o| !o.extern_only && !o.lib && o.package.is_none() && o.kind != "runtime")
        .collect();
    let mut modules: Vec<String> = Vec::new();
    for path in write_erl_files(&own, &work, &src)? {
        modules.push(path.file_stem().unwrap().to_string_lossy().to_string());
    }

    // The sources, for Potion projects.
    let root = &project.root;
    let toml = std::fs::read_to_string(root.join(crate::project::FILE)).map_err(io(root))?;
    std::fs::write(dir.join(crate::project::FILE), packaged_toml(&toml)).map_err(io(&dir))?;
    let mut sources = project.files();
    sources.retain(|f| !crate::partial::is_test_file(f) && !project.in_test_dir(f));
    if project.rust {
        sources.extend(project.files_with(".rs"));
    }
    for f in sources {
        let rel = f.strip_prefix(root).map_err(|_| format!("{} is outside {}", f.display(), root.display()))?;
        copy(&f, &dir.join(rel))?;
    }
    for entry in std::fs::read_dir(root).map_err(io(root))?.flatten() {
        let n = entry.file_name().to_string_lossy().to_string();
        let upper = n.to_ascii_uppercase();
        if entry.path().is_file() && (upper.starts_with("README") || upper.starts_with("LICENSE") || upper.starts_with("LICENCE") || upper.starts_with("CHANGELOG")) {
            copy(&entry.path(), &dir.join(&n))?;
        }
    }

    // How rebar3 builds it.
    let pkg = project.package.clone().unwrap_or_default();
    let mut apps = vec!["kernel".to_string(), "stdlib".to_string(), crate::deps::POTION_LIB.to_string()];
    apps.extend(project.dependencies.keys().cloned());
    let links: Vec<String> = pkg.links.iter().map(|(k, v)| format!("{{{}, {}}}", erl_string(k), erl_string(v))).collect();
    let module = project.application.as_ref().map(|s| format!(",\n  {{mod, {{{}, []}}}}", crate::codegen::atom(&crate::codegen::beam_module(s)))).unwrap_or_default();
    let app_src = format!(
        "%% Generated by Potion from {file}.\n{{application, {name},\n [{{description, {desc}}},\n  {{vsn, {vsn}}},\n  {{modules, []}},\n  {{registered, []}},\n  {{applications, [{apps}]}},\n  {{env, []}},\n  {{licenses, [{licenses}]}},\n  {{links, [{links}]}}{module}\n ]}}.\n",
        file = crate::project::FILE,
        name = crate::codegen::atom(&name),
        desc = erl_string(pkg.description.as_deref().unwrap_or_default()),
        vsn = erl_string(&version),
        apps = apps.join(", "),
        licenses = pkg.licenses.iter().map(|l| erl_string(l)).collect::<Vec<_>>().join(", "),
        links = links.join(", "),
    );
    std::fs::write(src.join(format!("{name}.app.src")), app_src).map_err(io(&src))?;
    let mut deps = vec![format!("{{{}, {}}}", crate::deps::POTION_LIB, erl_string(&format!("~> {POTION_VERSION}")))];
    deps.extend(project.dependencies.iter().map(|(n, r)| format!("{{{n}, {}}}", erl_string(r))));
    let rebar = format!(
        "%% Generated by Potion from {}: the package's Erlang code, built by rebar3 (or Mix).\n{REBAR_OPTS}{{deps, [{}]}}.\n",
        crate::project::FILE,
        deps.join(", ")
    );
    std::fs::write(dir.join("rebar.config"), rebar).map_err(io(&dir))?;
    let _ = std::fs::remove_dir_all(&work);
    Ok(Built { name, version, files: list(&dir)?, dir })
}

/// Builds `potion_lib`, the lib's and the run time's modules as Erlang, with
/// the compiler's version, into `dir`.
pub fn build_lib(dir: &Path) -> Result<Built, String> {
    let options = Options { beam_fallback: true, no_nif: true, all_lib: true, tests: Tests::Leave, ..Default::default() };
    let outputs = crate::compile_sources_with(vec![(PathBuf::from("PotionLib.potion"), "module PotionLib {}\n".to_string())], &[], &options)
        .map_err(|e| e.render())?;
    fresh(dir)?;
    let src = dir.join("src");
    let work = dir.join(".work");
    std::fs::create_dir_all(&work).map_err(io(&work))?;
    let lib: Vec<CompileOutput> = outputs.into_iter().filter(|o| o.lib && !o.extern_only).collect();
    let mut modules = Vec::new();
    for out in &lib {
        let forms = crate::write_forms(out, &work).map_err(io(&work))?;
        let erl = crate::write_erl(&forms, &src)?;
        modules.push(erl.file_stem().unwrap().to_string_lossy().to_string());
    }
    std::fs::remove_dir_all(&work).map_err(io(&work))?;
    for (module, text) in RUNTIME {
        // The run time's sources name their modules as the compiler does.
        let text = text.replacen("-module(", "%% Part of Potion's run time.\n-module(", 1);
        std::fs::write(src.join(format!("{module}.erl")), text).map_err(io(&src))?;
    }
    let name = crate::deps::POTION_LIB;
    let app_src = format!(
        "{{application, {name},\n [{{description, \"The lib and run time of Potion: what packages written in Potion need on the BEAM\"}},\n  {{vsn, {}}},\n  {{modules, []}},\n  {{registered, []}},\n  {{applications, [kernel, stdlib]}},\n  {{env, []}},\n  {{licenses, [\"Apache-2.0\"]}},\n  {{links, []}}\n ]}}.\n",
        erl_string(POTION_VERSION)
    );
    std::fs::write(src.join(format!("{name}.app.src")), app_src).map_err(io(&src))?;
    std::fs::write(dir.join("rebar.config"), format!("{REBAR_OPTS}{{deps, []}}.\n")).map_err(io(dir))?;
    std::fs::write(dir.join("LICENSE"), LIB_LICENSE).map_err(io(dir))?;
    std::fs::write(
        dir.join("README.md"),
        format!(
            "# potion_lib\n\nThe lib modules (`Potion.List`, `Potion.String`, ...) and the run-time modules (`Potion.keyed@`, ...) of Potion {POTION_VERSION}, as Erlang code.\nEvery package written in Potion depends on it, so that Erlang and Elixir projects can use those packages without Potion.\nPotion projects do not load it: the compiler builds the lib itself.\n"
        ),
    )
    .map_err(io(dir))?;
    let _ = modules;
    Ok(Built { name: name.to_string(), version: POTION_VERSION.to_string(), files: list(dir)?, dir: dir.to_path_buf() })
}

/// The files under `dir`, relative, sorted.
fn list(dir: &Path) -> Result<Vec<PathBuf>, String> {
    let mut out = Vec::new();
    let mut todo = vec![dir.to_path_buf()];
    while let Some(d) = todo.pop() {
        for e in std::fs::read_dir(&d).map_err(io(&d))?.flatten() {
            let p = e.path();
            if p.is_dir() {
                todo.push(p);
            } else if let Ok(rel) = p.strip_prefix(dir) {
                out.push(rel.to_path_buf());
            }
        }
    }
    out.sort();
    Ok(out)
}
