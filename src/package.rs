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
    /// What Hex records about it, for publishing.
    pub meta: Meta,
    /// Its documentation (`potion doc`), uploaded with it.
    pub docs: Option<Docs>,
}

/// What Hex records about a package.
#[derive(Debug, Clone)]
pub struct Meta {
    pub description: String,
    pub licenses: Vec<String>,
    pub links: Vec<(String, String)>,
    /// Hex packages and their requirements, `potion_lib` first.
    pub deps: Vec<(String, String)>,
}

/// A package's documentation pages.
#[derive(Debug)]
pub struct Docs {
    pub readme: Option<String>,
    pub pages: Vec<crate::doc::Page>,
}

/// The description of `potion_lib`.
const LIB_DESCRIPTION: &str = "The lib and run time of Potion: what packages written in Potion need on the BEAM";

/// The links of `potion_lib`, for its page on Hex.
const LIB_LINKS: &[(&str, &str)] = &[("GitHub", "https://github.com/potion-language/potion")];

/// The modules of the run time, in `potion_lib` as Erlang source.
const RUNTIME: &[(&str, &str)] = &[
    ("Potion.erlang@", include_str!("runtime/erlang.erl")),
    ("Potion.task@", include_str!("runtime/task.erl")),
];

/// rebar3's options for generated code: its lines point into `.potion`
/// files, which rebar3's rich messages cannot show, and its unused
/// variables are the compiler's. On an older Erlang rebar3 (and Mix, which
/// builds the package with it) says which OTP the code needs, where the
/// compiler would stop at the first native record.
fn rebar_opts() -> String {
    format!("{{erl_opts, [debug_info, nowarn_unused_vars]}}.\n{{compiler_error_format, minimal}}.\n{{minimum_otp_vsn, \"{}\"}}.\n", crate::MIN_OTP)
}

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
        keep_ast: true,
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
    let docs = Docs { readme: std::fs::read_to_string(project.root.join("README.md")).ok(), pages: crate::doc::pages(&outputs) };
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
        .filter(|o| !o.extern_only && !o.lib && o.package.is_none())
        // The package's `provide` block goes along, for its own calls (the
        // `config` function is the running program's).
        .filter(|o| o.kind != "runtime" || (crate::provide::is_block(&o.module) && o.module != crate::provide::TEST_MODULE))
        .map(|o| if o.kind == "runtime" { CompileOutput { bridge: String::new(), ..o } } else { o })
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
    sources.extend(crate::embed::files(&sources));
    if project.rust {
        sources.extend(project.files_with(".rs"));
    }
    // The `[sql]` schema, which its queries are checked against.
    if let Some(setup) = project.sql_setup()? {
        sources.extend(setup.files.into_iter().map(|(path, _)| path));
    }
    for f in sources {
        let rel = f.strip_prefix(root).map_err(|_| format!("{} is outside {}", f.display(), root.display()))?;
        copy(&f, &dir.join(rel))?;
    }
    let files = root.join(crate::deps::PRIV);
    if files.is_dir() {
        crate::deps::copy_files(&files, &dir.join(crate::deps::PRIV))?;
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
        "%% Generated by Potion from {}: the package's Erlang code, built by rebar3 (or Mix).\n{}{{deps, [{}]}}.\n",
        crate::project::FILE,
        rebar_opts(),
        deps.join(", ")
    );
    std::fs::write(dir.join("rebar.config"), rebar).map_err(io(&dir))?;
    let _ = std::fs::remove_dir_all(&work);
    let mut meta_deps = vec![(crate::deps::POTION_LIB.to_string(), format!("~> {POTION_VERSION}"))];
    meta_deps.extend(project.dependencies.iter().map(|(n, r)| (n.clone(), r.clone())));
    let meta = Meta {
        description: pkg.description.clone().unwrap_or_default(),
        licenses: pkg.licenses.clone(),
        links: pkg.links.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
        deps: meta_deps,
    };
    Ok(Built { name, version, files: list(&dir)?, dir, meta, docs: Some(docs) })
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
    // The lib's own sources, next to the Erlang code made from them.
    for (file, text) in crate::builtin::FILES {
        let path = src.join(file);
        std::fs::create_dir_all(path.parent().expect("in `src`")).map_err(io(&src))?;
        std::fs::write(&path, text).map_err(io(&src))?;
    }
    for (module, text) in RUNTIME {
        // The run time's sources name their modules as the compiler does.
        let text = text.replacen("-module(", "%% Part of Potion's run time.\n-module(", 1);
        std::fs::write(src.join(format!("{module}.erl")), text).map_err(io(&src))?;
    }
    let name = crate::deps::POTION_LIB;
    let links: Vec<String> = LIB_LINKS.iter().map(|(k, v)| format!("{{{}, {}}}", erl_string(k), erl_string(v))).collect();
    let app_src = format!(
        "{{application, {name},\n [{{description, {}}},\n  {{vsn, {}}},\n  {{modules, []}},\n  {{registered, []}},\n  {{applications, [kernel, stdlib]}},\n  {{env, []}},\n  {{licenses, [\"Apache-2.0\"]}},\n  {{links, [{}]}}\n ]}}.\n",
        erl_string(LIB_DESCRIPTION),
        erl_string(POTION_VERSION),
        links.join(", ")
    );
    std::fs::write(src.join(format!("{name}.app.src")), app_src).map_err(io(&src))?;
    std::fs::write(dir.join("rebar.config"), format!("{}{{deps, []}}.\n", rebar_opts())).map_err(io(dir))?;
    std::fs::write(dir.join("LICENSE"), LIB_LICENSE).map_err(io(dir))?;
    std::fs::write(
        dir.join("README.md"),
        format!(
            "# potion_lib\n\nThe lib modules (`Potion.List`, `Potion.String`, ...) and the run-time modules (`Potion.keyed@`, ...) of Potion {POTION_VERSION}, as Erlang code.\nThe lib's Potion sources (`src/List.potion`, ...) are next to the Erlang code made from them.\nEvery package written in Potion depends on it, so that Erlang and Elixir projects can use those packages without Potion.\nPotion projects do not load it: the compiler builds the lib itself.\n\nIt needs Erlang/OTP {min} or newer, as Potion does: struct values are native records, which came with OTP {min}.\n\nSource: {source}\n",
            min = crate::MIN_OTP,
            source = LIB_LINKS[0].1
        ),
    )
    .map_err(io(dir))?;
    let _ = modules;
    let meta = Meta {
        description: LIB_DESCRIPTION.to_string(),
        licenses: vec!["Apache-2.0".to_string()],
        links: LIB_LINKS.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
        deps: Vec::new(),
    };
    Ok(Built { name: name.to_string(), version: POTION_VERSION.to_string(), files: list(dir)?, dir: dir.to_path_buf(), meta, docs: None })
}

/// The Mix project that publishes a built package: its files are exactly
/// `built.files` (not `mix.exs` or `doc/`), built by rebar3.
pub fn publish_mix_exs(built: &Built) -> String {
    use crate::deps::elixir_string as s;
    let files: Vec<String> = built.files.iter().map(|f| s(&f.to_string_lossy())).collect();
    let deps: Vec<String> = built.meta.deps.iter().map(|(n, r)| format!("{{:{n}, {}}}", s(r))).collect();
    let links: Vec<String> = built.meta.links.iter().map(|(k, v)| format!("{} => {}", s(k), s(v))).collect();
    let licenses: Vec<String> = built.meta.licenses.iter().map(|l| s(l)).collect();
    format!(
        "# Written by `potion publish`: publishes the package of {file} with Mix.\n\
         # It is not part of the package, which rebar3 builds.\n\
         defmodule PotionPublish.Project do\n  use Mix.Project\n\n  def project do\n    [\n      \
         app: :{name},\n      version: {version},\n      description: {description},\n      \
         deps: [{deps}],\n      \
         # The documentation is in doc/, from `potion doc`.\n      aliases: [docs: fn _ -> :ok end],\n      \
         package: [\n        files: [{files}],\n        licenses: [{licenses}],\n        links: %{{{links}}},\n        \
         build_tools: [\"rebar3\"]\n      ]\n    ]\n  end\nend\n",
        file = crate::project::FILE,
        name = built.name,
        version = s(&built.version),
        description = s(&built.meta.description),
        deps = deps.join(", "),
        files = files.join(", "),
        licenses = licenses.join(", "),
        links = links.join(", "),
    )
}

/// Writes the publishing Mix project, and the documentation, into the
/// package's folder.
fn prepare(built: &Built) -> Result<(), String> {
    let exs = built.dir.join("mix.exs");
    std::fs::write(&exs, publish_mix_exs(built)).map_err(io(&exs))?;
    if let Some(docs) = &built.docs {
        let doc = built.dir.join("doc");
        crate::doc::write(&built.name, docs.readme.as_deref(), &docs.pages, &doc).map_err(io(&doc))?;
    }
    Ok(())
}

/// Runs Mix in the package's folder, its output captured; `offline` keeps
/// Hex from the network.
fn mix(built: &Built, args: &[&str], offline: bool) -> Result<std::process::Output, String> {
    let mut cmd = std::process::Command::new(crate::deps::mix());
    cmd.args(args).current_dir(&built.dir).stdin(std::process::Stdio::null());
    if offline {
        cmd.env("HEX_OFFLINE", "1");
    }
    cmd.output().map_err(|e| format!("cannot run `{} {}` (publishing needs Elixir's Mix): {e}", crate::deps::mix(), args.join(" ")))
}

fn mix_failed(args: &[&str], out: &std::process::Output) -> String {
    format!(
        "`mix {}` failed:\n{}{}",
        args.join(" "),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

/// `potion publish --dry-run`: the Hex package, built by Mix without the
/// network, at `<dir>.tar`. Nothing is sent.
pub fn dry_run(built: &Built) -> Result<PathBuf, String> {
    prepare(built)?;
    let dir = built.dir.canonicalize().map_err(io(&built.dir))?;
    let tar = dir.with_file_name(format!("{}-{}.tar", built.name, built.version));
    let tar_arg = tar.to_string_lossy().to_string();
    let args = ["hex.build", "--output", tar_arg.as_str()];
    let out = mix(built, &args, true)?;
    if !out.status.success() {
        return Err(mix_failed(&args, &out));
    }
    Ok(tar)
}

/// `potion publish`, once the person said yes: fetches the package's Hex
/// dependencies (`potion_lib` must be on Hex), then uploads the package and
/// its documentation with `mix hex.publish`, which asks for the Hex login.
pub fn upload(built: &Built) -> Result<(), String> {
    prepare(built)?;
    let args = ["deps.get"];
    let out = mix(built, &args, false)?;
    if !out.status.success() {
        let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        if text.contains(&format!("No package with name {}", crate::deps::POTION_LIB)) || text.contains(&format!("record for {}", crate::deps::POTION_LIB)) {
            return Err(format!(
                "{lib} is not on Hex yet, and every package written in Potion depends on it: publish it first, with `potion publish --lib` (Potion {POTION_VERSION}), then this package",
                lib = crate::deps::POTION_LIB
            ));
        }
        if let Some(found) = text.lines().find(|l| l.contains(crate::deps::POTION_LIB) && l.contains("version")) {
            return Err(format!(
                "{lib} {POTION_VERSION} is not on Hex ({found}): publish it with `potion publish --lib` from Potion {POTION_VERSION} first",
                lib = crate::deps::POTION_LIB
            ));
        }
        return Err(mix_failed(&args, &out));
    }
    // The upload, with Mix's own prompts (the Hex login) on the terminal.
    let mut args = vec!["hex.publish"];
    if built.docs.is_none() {
        args.push("package");
    }
    args.push("--yes");
    let status = std::process::Command::new(crate::deps::mix())
        .args(&args)
        .current_dir(&built.dir)
        .status()
        .map_err(|e| format!("cannot run `{} {}`: {e}", crate::deps::mix(), args.join(" ")))?;
    if !status.success() {
        return Err(format!("`mix {}` failed: nothing more was published", args.join(" ")));
    }
    Ok(())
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
