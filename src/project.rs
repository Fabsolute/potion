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
//!
//! [dependencies]           # Hex packages
//! jason = "~> 1.4"
//!
//! [application]            # optional: the project is an OTP application
//! supervisor = "App"       # started with it, after its dependencies
//!
//! [env]                    # optional: `.env` files for `run` and `start`
//! files = [".env", ".env.local"]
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
    /// Hex packages: name → version requirement (`"~> 1.4"`).
    pub dependencies: BTreeMap<String, String>,
    /// The `.rs` files of the source directories are Rust modules that
    /// `extern rust` declarations can call.
    pub rust: bool,
    /// Crates for `extern rust`: name → Cargo.toml value as TOML text
    /// (`"0.2"`, `{ version = "1", features = ["x"] }`).
    pub rust_dependencies: Vec<(String, String)>,
    /// `[application] supervisor = "App"`: the project is an OTP application
    /// that starts this supervisor. `None`: a library.
    pub application: Option<String>,
    /// `[env] files = [...]`: `.env` files read by `run` and `start`,
    /// absolute (relative ones joined to `root`), in order.
    pub env_files: Vec<PathBuf>,
    /// The `[env] files` as written (for the packaged potion.toml).
    pub env_file_names: Vec<String>,
    /// Whether `[env]` is there at all.
    pub has_env: bool,
    /// `[release] include_erlang`: the package holds Erlang itself.
    pub include_erlang: bool,
}


#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    project: ProjectSection,
    #[serde(default)]
    build: BuildSection,
    #[serde(default)]
    dependencies: BTreeMap<String, String>,
    #[serde(default, rename = "rust-dependencies")]
    rust_dependencies: BTreeMap<String, toml::Value>,
    application: Option<ApplicationSection>,
    env: Option<EnvSection>,
    release: Option<ReleaseSection>,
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
    supervisor: String,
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

fn valid_app_name(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_lowercase()) && name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

impl Project {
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
        let parsed: File = toml::from_str(text).map_err(|e| e.to_string())?;
        let root = root.to_path_buf();
        if parsed.build.source.is_empty() {
            return Err("`build.source` needs at least one directory".into());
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
        let application = parsed.application.map(|a| a.supervisor);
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
        let has_env = parsed.env.is_some();
        let env_file_names = parsed.env.map(|e| e.files).unwrap_or_default();
        let env_files = env_file_names.iter().map(|f| root.join(f)).collect();
        Ok(Project {
            env_files,
            env_file_names,
            has_env,
            include_erlang: parsed.release.is_none_or(|r| r.include_erlang),
            application,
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
            dependencies: parsed.dependencies,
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
        let lock = (!self.rust_dependencies.is_empty()).then(|| self.root.clone());
        Ok(crate::RustSetup { dependencies: self.rust_dependencies.clone(), modules, lock })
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
        let path = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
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
        std::fs::write(dir.join(FILE), "[project]\nname = \"shop\"\n[build]\nsorce = [\"x\"]\n").unwrap();
        let err = Project::find(&dir).unwrap().unwrap_err();
        assert!(err.contains("unknown field `sorce`"), "{err}");
        std::fs::write(dir.join(FILE), "[project]\nname = \"shop\"\n[env]\nfiles = [\".env\", \"/etc/app.env\"]\n").unwrap();
        let p = Project::find(&dir).unwrap().unwrap();
        assert!(p.env_files[0].ends_with(".env") && p.env_files[0].starts_with(&p.root) && p.env_files[1] == Path::new("/etc/app.env"));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
