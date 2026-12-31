//! `potion.toml` projects.
//!
//! ```toml
//! [project]
//! name = "shop"
//! version = "0.1.0"
//!
//! [build]                  # optional, these are the defaults
//! source = ["src"]         # .potion files are searched here, subdirectories included
//! output = "_build"        # .beam and .so files go here
//! beam_fallback = false
//! no_nif = false           # true: no Rust NIF; pure functions run as BEAM code
//! erlang = false           # true: also compile the .erl files of `source`
//! elixir = false           # true: also compile the .ex files of `source`
//! compile_timeout = 1000   # milliseconds for one call that runs while compiling
//! [warnings]
//! off = ["prefer_const"]
//!
//! [dependencies]           # Hex packages, and Potion packages in a folder
//! jason = "~> 1.4"
//! geo_tools = { path = "../geo_tools" }
//!
//! [package]                # optional: the project is a package for others
//! description = "Areas and distances"
//! licenses = ["Apache-2.0"]
//! links = { GitHub = "https://github.com/me/geo_tools" }
//!
//! [application]            # optional: the project is an OTP application
//! supervisor = "App"       # started with it, after its dependencies
//! config = "Settings.all"  # optional: the function that gives the settings of applications
//! sys_config = "config/sys.config"   # optional: settings read as the VM boots
//!
//! [env]                    # optional: `.env` files for `run` and `start`
//! files = [".env", ".env.local"]
//!
//! [sql]                    # needed by `sql"..."` queries (docs/sql.md)
//! dialect = "postgres"
//! schema = "migrations"    # a folder of .sql files (in name order), or one .sql file
//! migrate.database = "App.Db"   # optional: the entry `potion migrate` uses, of several
//!
//! [release]                # optional: `potion release`
//! include_erlang = true    # put Erlang (erts) in the package
//! ```
//!
//! In a project every `.potion` file under the `source` directories is part of
//! the build, and modules are found by what they declare (`module
//! ShoppingCart` may live in `cart.potion`), not by file name. The `source`
//! directories are also where shared `extern` declarations are searched.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::Deserialize;

/// The name of the project file.
pub const FILE: &str = "potion.toml";

#[derive(Debug, Clone)]
pub struct Project {
    /// The directory that holds `potion.toml`.
    pub root: PathBuf,
    pub name: String,
    pub version: String,
    /// Source directories, absolute (joined to `root`).
    pub source: Vec<PathBuf>,
    /// Output directory, absolute.
    pub output: PathBuf,
    pub beam_fallback: bool,
    /// Do not build the Rust NIF (like `--no-nif`); implies `beam_fallback`.
    pub no_nif: bool,
    /// Compile the `.erl` files of the source directories too.
    pub erlang: bool,
    /// Compile the `.ex` files of the source directories too (needs Elixir).
    pub elixir: bool,
    /// How long one call that runs while compiling may take, in milliseconds.
    pub compile_timeout: Option<u32>,
    /// The warnings that the whole project leaves out (`[warnings] off`).
    pub allowed: Vec<crate::allow::Kind>,
    /// Hex packages: name → version requirement (`"~> 1.4"`).
    pub dependencies: BTreeMap<String, String>,
    /// Potion packages in a folder (`geo_tools = { path = "../geo_tools" }`):
    /// name → their folder, absolute.
    pub path_dependencies: BTreeMap<String, PathBuf>,
    /// `[package]`: the project is a package that others can depend on.
    pub package: Option<Package>,
    /// The `.rs` files of the source directories are Rust modules that
    /// `extern rust` declarations can call.
    pub rust: bool,
    /// Crates for `extern rust`: name → Cargo.toml value as TOML text
    /// (`"0.2"`, `{ version = "1", features = ["x"] }`).
    pub rust_dependencies: Vec<(String, String)>,
    /// `[application] supervisor = "App"`: the project is an OTP application
    /// that starts this supervisor. `None`: a library.
    pub application: Option<String>,
    /// `[application] config = "Settings.all"`: the module and the function
    /// that gives the settings of applications, called as the program starts
    /// (see [`crate::config`]).
    pub config: Option<(String, String)>,
    /// `[application] sys_config = "config/sys.config"`: an Erlang config
    /// file the VM reads as it boots (`-config`), absolute.
    pub sys_config: Option<PathBuf>,
    /// `[env] files = [...]`: `.env` files read by `run` and `start`,
    /// absolute (relative ones joined to `root`), in order.
    pub env_files: Vec<PathBuf>,
    /// The `[env] files` as written (for the packaged potion.toml).
    pub env_file_names: Vec<String>,
    /// Whether `[env]` is there at all.
    pub has_env: bool,
    /// `[release] include_erlang`: the package holds Erlang itself.
    pub include_erlang: bool,
    /// `[sql]`: the schema that `sql"..."` queries are checked against.
    pub sql: Option<SqlSection>,
}

/// `[sql]` of potion.toml.
#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SqlSection {
    /// Only `"postgres"` for now.
    pub dialect: String,
    /// A folder of `.sql` files, applied in name order, or one `.sql` file,
    /// relative to the project's folder.
    pub schema: String,
    /// `migrate.database = "App.Db"`: the database entry `potion migrate`
    /// applies the schema to, when the supervisors have several.
    #[serde(default)]
    pub migrate: Option<MigrateSection>,
}

/// `[sql] migrate` of potion.toml.
#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct MigrateSection {
    pub database: Option<String>,
}


/// `[package]` of potion.toml.
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Package {
    /// One sentence on what it is (needed to publish).
    pub description: Option<String>,
    /// SPDX license identifiers, as `["MIT", "Apache-2.0"]` (needed to publish).
    #[serde(default)]
    pub licenses: Vec<String>,
    /// Name → URL: `{ GitHub = "https://..." }`.
    #[serde(default)]
    pub links: BTreeMap<String, String>,
    /// The oldest Potion that can compile it (`potion package` writes the
    /// version that made it).
    pub potion: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    project: ProjectSection,
    #[serde(default)]
    build: BuildSection,
    #[serde(default)]
    dependencies: BTreeMap<String, toml::Value>,
    package: Option<Package>,
    #[serde(default, rename = "rust-dependencies")]
    rust_dependencies: BTreeMap<String, toml::Value>,
    application: Option<ApplicationSection>,
    env: Option<EnvSection>,
    release: Option<ReleaseSection>,
    sql: Option<SqlSection>,
    #[serde(default)]
    warnings: WarningsSection,
}

/// `[warnings]`: `off = ["prefer_const"]`.
#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct WarningsSection {
    #[serde(default)]
    off: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReleaseSection {
    #[serde(default = "default_true")]
    include_erlang: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EnvSection {
    files: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ApplicationSection {
    supervisor: Option<String>,
    config: Option<String>,
    sys_config: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ProjectSection {
    name: String,
    #[serde(default = "default_version")]
    version: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BuildSection {
    #[serde(default = "default_source")]
    source: Vec<String>,
    #[serde(default = "default_output")]
    output: String,
    beam_fallback: Option<bool>,
    #[serde(default)]
    no_nif: bool,
    #[serde(default)]
    erlang: bool,
    #[serde(default)]
    elixir: bool,
    compile_timeout: Option<u32>,
    #[serde(default)]
    rust: bool,
}

impl Default for BuildSection {
    fn default() -> Self {
        BuildSection {
            source: default_source(),
            output: default_output(),
            beam_fallback: None,
            no_nif: false,
            erlang: false,
            elixir: false,
            compile_timeout: None,
            rust: false,
        }
    }
}

fn default_version() -> String {
    "0.1.0".into()
}
fn default_source() -> Vec<String> {
    vec!["src".into()]
}
fn default_output() -> String {
    "_build".into()
}

/// `Settings.all` as its module and function.
fn function_name(name: &str) -> Option<(String, String)> {
    let (module, function) = name.rsplit_once('.')?;
    let word = |w: &str, first: fn(char) -> bool| w.starts_with(first) && w.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    let valid = module.split('.').all(|part| word(part, |c| c.is_ascii_uppercase())) && word(function, |c| c.is_ascii_lowercase() || c == '_');
    valid.then(|| (module.to_string(), function.to_string()))
}

fn valid_app_name(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_lowercase()) && name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

/// This compiler's version, which packages record.
pub const POTION_VERSION: &str = env!("CARGO_PKG_VERSION");

impl Project {
    /// The namespace of a package's declarations: its name in CamelCase
    /// (`geo_tools` is `GeoTools`), without a leading `potion_`
    /// (`potion_postgres` is `Postgres`: on the BEAM its modules are
    /// `'Potion.Postgres...'` already).
    pub fn namespace(&self) -> String {
        namespace_of(&self.name)
    }

    /// The Potion packages this project depends on, and theirs: folders
    /// (`{ path = ... }`), and Hex packages that `potion deps` fetched and
    /// that have a potion.toml. Each once, by name.
    pub fn packages(&self) -> Result<Vec<Project>, String> {
        let mut out: Vec<Project> = Vec::new();
        let mut todo: Vec<(String, PathBuf)> = self.path_dependencies.iter().map(|(n, p)| (n.clone(), p.clone())).collect();
        // Fetched Hex packages (the hidden Mix project's `deps/`), the
        // dependencies of dependencies too.
        let fetched = crate::deps::dir(self).join("deps");
        if !self.dependencies.is_empty() {
            for entry in std::fs::read_dir(&fetched).into_iter().flatten().flatten() {
                let name = entry.file_name().to_string_lossy().to_string();
                if name != crate::deps::POTION_LIB && entry.path().join(FILE).is_file() {
                    todo.push((name, entry.path()));
                }
            }
        }
        while let Some((name, dir)) = todo.pop() {
            if out.iter().any(|p| p.name == name) || name == self.name {
                continue;
            }
            let file = dir.join(FILE);
            if !file.is_file() {
                return Err(format!("dependency `{name}`: {} has no {FILE} (a folder dependency is a Potion package)", dir.display()));
            }
            let p = Project::load(&file)?;
            if p.name != name {
                return Err(format!("dependency `{name}`: {} is package `{}`", dir.display(), p.name));
            }
            if p.package.is_none() {
                return Err(format!("dependency `{name}`: {} has no [package] section: only packages can be dependencies", file.display()));
            }
            todo.extend(p.path_dependencies.iter().map(|(n, d)| (n.clone(), d.clone())));
            out.push(p);
        }
        out.sort_by(|a, b| a.name.cmp(&b.name));
        // Two packages (or this package and one it uses) in one namespace
        // would declare the same modules.
        let mine = self.package.is_some().then_some(self);
        let all: Vec<&Project> = mine.into_iter().chain(&out).collect();
        for (i, a) in all.iter().enumerate() {
            if let Some(b) = all[i + 1..].iter().find(|b| b.namespace() == a.namespace()) {
                return Err(format!("packages `{}` and `{}` both have namespace `{}`: one of them must be renamed", a.name, b.name, a.namespace()));
            }
        }
        Ok(out)
    }

    /// The files of `[sql]`'s schema, in the order they are applied: a
    /// folder's `.sql` files in name order, or the one file (none without
    /// the section).
    pub fn sql_files(&self) -> Result<Vec<PathBuf>, String> {
        let Some(s) = &self.sql else { return Ok(Vec::new()) };
        let path = self.root.join(&s.schema);
        if path.is_dir() {
            let mut names: Vec<PathBuf> = std::fs::read_dir(&path)
                .map_err(|e| format!("[sql] {}: {e}", path.display()))?
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.is_file() && p.extension().is_some_and(|x| x == "sql"))
                .collect();
            names.sort();
            Ok(names)
        } else if path.is_file() && path.extension().is_some_and(|x| x == "sql") {
            Ok(vec![path])
        } else {
            Err(format!("[sql] `schema = \"{}\"`: there is no such folder or `.sql` file in {}", s.schema, self.root.display()))
        }
    }

    /// The schema of `[sql]`, its files read (`None` without the section).
    pub fn sql_setup(&self) -> Result<Option<crate::sql::Setup>, String> {
        let Some(s) = &self.sql else { return Ok(None) };
        let mut files = Vec::new();
        for p in self.sql_files()? {
            let text = std::fs::read_to_string(&p).map_err(|e| format!("[sql] {}: {e}", p.display()))?;
            files.push((p, text));
        }
        Ok(Some(crate::sql::Setup { dialect: s.dialect.clone(), files, database: s.migrate.as_ref().and_then(|m| m.database.clone()) }))
    }

    /// The Hex packages of the project and of its folder packages.
    pub fn all_hex_dependencies(&self) -> BTreeMap<String, String> {
        let mut all = self.dependencies.clone();
        for p in self.packages().unwrap_or_default() {
            for (n, r) in p.dependencies {
                all.entry(n).or_insert(r);
            }
        }
        all
    }

    /// The `.app` file of an `[application]` project (OTP's application
    /// resource file): its `modules` (BEAM names), the `applications` it
    /// needs started first, and the supervisor's module as its callback.
    pub fn app_file(&self, supervisor: &str, modules: &[String], applications: &[String]) -> String {
        let q = |s: &str| crate::codegen::atom(s);
        let mut apps = vec!["kernel".to_string(), "stdlib".to_string()];
        apps.extend(applications.iter().filter(|a| !apps.contains(a)).cloned().collect::<Vec<_>>());
        format!(
            "{{application,{},[{{description,\"{}\"}},{{vsn,\"{}\"}},{{modules,[{}]}},{{registered,[{}]}},{{applications,[{}]}},{{mod,{{{},[]}}}}]}}.\n",
            q(&self.name),
            self.name.replace('"', ""),
            self.version.replace('"', ""),
            modules.iter().map(|m| q(m)).collect::<Vec<_>>().join(","),
            q(&crate::codegen::beam_module(supervisor)),
            apps.iter().map(|a| q(a)).collect::<Vec<_>>().join(","),
            q(&crate::codegen::beam_module(supervisor)),
        )
    }

    /// The project that `start` (a file or directory) belongs to: the nearest
    /// `potion.toml` in it or above it. `None` if there is none.
    pub fn find(start: &Path) -> Option<Result<Project, String>> {
        let start = start.canonicalize().unwrap_or_else(|_| start.to_path_buf());
        let mut dir = if start.is_file() { start.parent()?.to_path_buf() } else { start };
        loop {
            let file = dir.join(FILE);
            if file.is_file() {
                return Some(Project::load(&file));
            }
            dir = dir.parent()?.to_path_buf();
        }
    }

    /// Reads a `potion.toml`.
    pub fn load(file: &Path) -> Result<Project, String> {
        let text = std::fs::read_to_string(file).map_err(|e| format!("cannot read {}: {e}", file.display()))?;
        let root = file.parent().unwrap_or(Path::new("."));
        Project::load_str(&text, root).map_err(|e| format!("{}: {e}", file.display()))
    }

    /// Parses `potion.toml` text for a project rooted at `root`.
    pub fn load_str(text: &str, root: &Path) -> Result<Project, String> {
        // The Potion a package needs, before keys this one may not know.
        let loose: Option<toml::Value> = toml::from_str(text).ok();
        let needs = loose.as_ref().and_then(|v| v.get("package")?.get("potion")?.as_str().map(str::to_string));
        if let Some(needs) = &needs {
            let wanted = crate::version::Version::parse(needs).map_err(|e| format!("[package] `potion`: {e}"))?;
            let have = crate::version::Version::parse(POTION_VERSION).expect("the compiler's version");
            if wanted > have {
                let name = loose.as_ref().and_then(|v| v.get("project")?.get("name")?.as_str().map(str::to_string)).unwrap_or_default();
                return Err(format!("`{name}` needs Potion {needs} or newer, and this is Potion {POTION_VERSION}: update Potion"));
            }
        }
        let parsed: File = toml::from_str(text).map_err(|e| e.to_string())?;
        let root = root.to_path_buf();
        let mut dependencies = BTreeMap::new();
        let mut path_dependencies = BTreeMap::new();
        for (name, value) in parsed.dependencies {
            match value {
                toml::Value::String(req) => {
                    dependencies.insert(name, req);
                }
                toml::Value::Table(t) if t.len() == 1 && t.get("path").is_some_and(|p| p.is_str()) => {
                    let path = t["path"].as_str().unwrap_or_default();
                    path_dependencies.insert(name, root.join(path));
                }
                _ => {
                    return Err(format!(
                        "[dependencies] `{name}` needs a Hex version (`{name} = \"~> 1.0\"`) or a folder with a Potion package (`{name} = {{ path = \"../{name}\" }}`)"
                    ))
                }
            }
        }
        if let Some(pkg) = &parsed.package {
            if !valid_app_name(&parsed.project.name) {
                return Err(format!(
                    "a package's `project.name` is its Hex name: lowercase letters, digits and `_`, starting with a letter (not `{}`)",
                    parsed.project.name
                ));
            }
            for (k, url) in &pkg.links {
                if !(url.starts_with("https://") || url.starts_with("http://")) {
                    return Err(format!("[package] links: `{k}` needs a URL starting with `https://`"));
                }
            }
        }
        if parsed.build.source.is_empty() {
            return Err("`build.source` needs at least one directory".into());
        }
        if parsed.build.compile_timeout.is_some_and(|ms| !(1..=3_600_000).contains(&ms)) {
            return Err("`build.compile_timeout` is in milliseconds, from 1 to 3_600_000 (an hour)".into());
        }
        let mut allowed = Vec::new();
        for name in &parsed.warnings.off {
            let kind = crate::allow::Kind::named(name).ok_or_else(|| format!("[warnings] off: there is no warning `{name}`: there is {}", crate::allow::names()))?;
            allowed.push(kind);
        }
        if parsed.build.no_nif && parsed.build.beam_fallback == Some(false) {
            return Err("`no_nif = true` needs the BEAM copy of pure functions: remove `beam_fallback = false` \
                        (with no_nif, beam_fallback is on by default)"
                .into());
        }
        let mut rust_dependencies = Vec::new();
        for (name, value) in parsed.rust_dependencies {
            let valid = name.chars().next().is_some_and(|c| c.is_ascii_alphabetic())
                && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
            if !valid {
                return Err(format!("`{name}` is not a crate name (letters, digits, `_` and `-`)"));
            }
            if !matches!(value, toml::Value::String(_) | toml::Value::Table(_)) {
                return Err(format!("[rust-dependencies] `{name}` needs a version (`{name} = \"1.0\"`) or a table, as in Cargo.toml"));
            }
            rust_dependencies.push((name, value.to_string()));
        }
        let sys_config = match parsed.application.as_ref().and_then(|a| a.sys_config.as_ref()) {
            Some(f) if !f.ends_with(".config") => {
                return Err(format!("[application] `sys_config = \"{f}\"` names an Erlang config file, whose name ends in `.config`"));
            }
            Some(f) => Some(root.join(f)),
            None => None,
        };
        let config = match parsed.application.as_ref().and_then(|a| a.config.as_ref()) {
            Some(f) => Some(function_name(f).ok_or_else(|| format!("[application] `config = \"{f}\"` needs a function with its module, as in `config = \"Settings.all\"`"))?),
            None => None,
        };
        if parsed.application.as_ref().is_some_and(|a| a.supervisor.is_none() && a.config.is_none()) {
            return Err("[application] needs `supervisor = \"App\"`, the supervisor it starts, or `config = \"Settings.all\"`, the function that gives the settings of applications".into());
        }
        let application = parsed.application.and_then(|a| a.supervisor);
        if let Some(s) = &application {
            let valid = !s.is_empty()
                && s.split('.').all(|part| part.starts_with(|c: char| c.is_ascii_uppercase()) && part.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'));
            if !valid {
                return Err(format!("[application] `supervisor = \"{s}\"` needs a supervisor's full name, as in `supervisor = \"App\"`"));
            }
        }
        if !valid_app_name(&parsed.project.name) && application.is_some() {
            return Err(format!(
                "an application's `project.name` is its OTP name: lowercase letters, digits and `_`, starting with a letter (not `{}`)",
                parsed.project.name
            ));
        }
        if let Some(s) = &parsed.sql {
            if s.dialect != crate::sql::POSTGRES {
                return Err(format!("[sql] `dialect = \"{}\"`: only `\"postgres\"` for now", s.dialect));
            }
            if s.schema.trim().is_empty() {
                return Err("[sql] `schema` names a folder of `.sql` files or one `.sql` file, as in `schema = \"migrations\"`".into());
            }
        }
        let has_env = parsed.env.is_some();
        let env_file_names = parsed.env.map(|e| e.files).unwrap_or_default();
        let env_files = env_file_names.iter().map(|f| root.join(f)).collect();
        Ok(Project {
            sql: parsed.sql,
            env_files,
            env_file_names,
            has_env,
            include_erlang: parsed.release.is_none_or(|r| r.include_erlang),
            application,
            config,
            sys_config,
            rust: parsed.build.rust,
            rust_dependencies,
            name: parsed.project.name,
            version: parsed.project.version,
            source: parsed.build.source.iter().map(|s| root.join(s)).collect(),
            output: root.join(parsed.build.output),
            beam_fallback: parsed.build.beam_fallback.unwrap_or(parsed.build.no_nif),
            no_nif: parsed.build.no_nif,
            erlang: parsed.build.erlang,
            elixir: parsed.build.elixir,
            compile_timeout: parsed.build.compile_timeout,
            allowed,
            dependencies,
            path_dependencies,
            package: parsed.package,
            root,
        })
    }

    /// What `extern rust` declarations of the project can call.
    pub fn rust_setup(&self) -> Result<crate::RustSetup, String> {
        let mut modules = Vec::new();
        if self.rust {
            for path in self.files_with(".rs") {
                let name = path.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
                let valid = name.chars().next().is_some_and(|c| c.is_ascii_lowercase() || c == '_')
                    && name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_');
                if !valid {
                    return Err(format!("{}: a Rust module file name is lowercase letters, digits and `_`", path.display()));
                }
                if let Some((_, other)) = modules.iter().find(|(n, _): &&(String, PathBuf)| *n == name) {
                    return Err(format!("{} and {} are both Rust module `{name}`", other.display(), path.display()));
                }
                if self.rust_dependencies.iter().any(|(d, _)| d.replace('-', "_") == name) {
                    return Err(format!("{}: Rust module `{name}` has the name of a crate in [rust-dependencies]", path.display()));
                }
                let path = path.canonicalize().unwrap_or(path);
                modules.push((name, path));
            }
        }
        let crates: Vec<String> = self.rust_dependencies.iter().map(|(n, _)| n.clone()).collect();
        let locks = if crates.is_empty() { Vec::new() } else { vec![(self.root.clone(), crates)] };
        Ok(crate::RustSetup { dependencies: self.rust_dependencies.clone(), modules, locks })
    }

    /// Every `.potion` file of the project, sorted.
    pub fn files(&self) -> Vec<PathBuf> {
        let mut out = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for dir in &self.source {
            crate::externs::walk(dir, &mut seen, &mut out);
        }
        out.sort();
        out
    }

    /// Every file of the source directories whose name ends in `ext` (`.erl`), sorted.
    pub fn files_with(&self, ext: &str) -> Vec<PathBuf> {
        let mut out = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for dir in &self.source {
            crate::externs::walk_ext(dir, ext, &mut seen, &mut out);
        }
        out.sort();
        out
    }

    /// The `test/` folder next to potion.toml: modules of tests and their helpers.
    pub fn test_dir(&self) -> PathBuf {
        self.root.join("test")
    }

    /// Every `.potion` file of the `test/` folder, sorted.
    pub fn test_files(&self) -> Vec<PathBuf> {
        let mut out = Vec::new();
        let mut seen = std::collections::HashSet::new();
        crate::externs::walk(&self.test_dir(), &mut seen, &mut out);
        out.sort();
        out
    }

    /// Whether `path` is in the `test/` folder.
    pub fn in_test_dir(&self, path: &Path) -> bool {
        let path = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
        self.test_dir().canonicalize().is_ok_and(|d| path.starts_with(d))
    }

    /// Whether `path` is one of the project's source files.
    pub fn contains(&self, path: &Path) -> bool {
        // (One that is not on disk yet: by its folder.)
        let folder = || Some(path.parent()?.canonicalize().ok()?.join(path.file_name()?));
        let path = path.canonicalize().ok().or_else(folder).unwrap_or_else(|| path.to_path_buf());
        self.source.iter().any(|d| d.canonicalize().is_ok_and(|d| path.starts_with(d)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_and_errors() {
        let dir = std::env::temp_dir().join(format!("potion-project-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join(FILE), "[project]\nname = \"shop\"\n[dependencies]\njason = \"~> 1.4\"\n").unwrap();
        let p = Project::find(&dir.join("sub")).unwrap().unwrap();
        assert_eq!(p.name, "shop");
        assert!(p.source[0].ends_with("src") && p.output.ends_with("_build") && !p.beam_fallback);
        assert_eq!(p.dependencies["jason"], "~> 1.4");
        std::fs::write(dir.join(FILE), "[project]\nname = \"shop\"\n[build]\nno_nif = true\n").unwrap();
        let p = Project::find(&dir).unwrap().unwrap();
        assert!(p.no_nif && p.beam_fallback);
        std::fs::write(dir.join(FILE), "[project]\nname = \"shop\"\n[build]\nno_nif = true\nbeam_fallback = false\n").unwrap();
        assert!(Project::find(&dir).unwrap().unwrap_err().contains("`no_nif = true` needs"));
        std::fs::write(dir.join(FILE), "[project]\nname = \"shop\"\n[build]\ncompile_timeout = 0\n").unwrap();
        assert!(Project::find(&dir).unwrap().unwrap_err().contains("in milliseconds"));
        std::fs::write(dir.join(FILE), "[project]\nname = \"shop\"\n[build]\nsorce = [\"x\"]\n").unwrap();
        let err = Project::find(&dir).unwrap().unwrap_err();
        assert!(err.contains("unknown field `sorce`"), "{err}");
        std::fs::write(dir.join(FILE), "[project]\nname = \"shop\"\n[env]\nfiles = [\".env\", \"/etc/app.env\"]\n").unwrap();
        let p = Project::find(&dir).unwrap().unwrap();
        assert!(p.env_files[0].ends_with(".env") && p.env_files[0].starts_with(&p.root) && p.env_files[1] == Path::new("/etc/app.env"));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

/// `geo_tools` → `GeoTools`.
/// The namespace of package `name` (see [`Project::namespace`]); the lib's
/// own package keeps its name.
pub fn namespace_of(name: &str) -> String {
    match name.strip_prefix("potion_") {
        Some(rest) if !rest.trim_matches('_').is_empty() && name != crate::deps::POTION_LIB => camel(rest),
        _ => camel(name),
    }
}

pub fn camel(name: &str) -> String {
    name.split('_')
        .filter(|w| !w.is_empty())
        .map(|w| {
            let mut c = w.chars();
            c.next().map(|f| f.to_ascii_uppercase().to_string() + c.as_str()).unwrap_or_default()
        })
        .collect()
}
