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
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    project: ProjectSection,
    #[serde(default)]
    build: BuildSection,
    #[serde(default)]
    dependencies: BTreeMap<String, String>,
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
}

impl Default for BuildSection {
    fn default() -> Self {
        BuildSection { source: default_source(), output: default_output(), beam_fallback: None, no_nif: false, erlang: false, elixir: false }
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

impl Project {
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
        Ok(Project {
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
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
