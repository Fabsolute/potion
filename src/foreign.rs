//! Erlang (`.erl`) and Elixir (`.ex`) files inside a `potion.toml` project,
//! compiled when `[build] erlang = true` / `elixir = true`.
//!
//! Order: Potion modules first, then Erlang, then Elixir, all into the
//! project's output directory, with that directory and the Hex dependencies on
//! the code path. So Erlang code can use Potion modules and dependencies
//! (includes, parse transforms, behaviours), and Elixir code can use all of
//! them (macros, `require`, `use`). Elixir files may depend on each other in
//! any order: `elixirc` sorts that out. Potion code calls both through
//! `extern` declarations; at run time every direction works.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::SystemTime;

use crate::project::Project;

/// The foreign source files of a project.
#[derive(Debug, Clone, Default)]
pub struct Sources {
    pub erl: Vec<PathBuf>,
    pub hrl: Vec<PathBuf>,
    pub ex: Vec<PathBuf>,
}

pub fn sources(project: &Project) -> Sources {
    Sources { erl: project.files_with(".erl"), hrl: project.files_with(".hrl"), ex: project.files_with(".ex") }
}

/// Warnings for foreign files that are present but switched off.
pub fn ignored_warnings(project: &Project, src: &Sources) -> Vec<String> {
    let mut out = Vec::new();
    if !project.erlang && !src.erl.is_empty() {
        out.push(format!(
            "warning: {} .erl file(s) in the source directories are not compiled (e.g. {}); set `erlang = true` under [build] in {}",
            src.erl.len(),
            src.erl[0].display(),
            crate::project::FILE
        ));
    }
    if !project.elixir && !src.ex.is_empty() {
        out.push(format!(
            "warning: {} .ex file(s) in the source directories are not compiled (e.g. {}); set `elixir = true` under [build] in {}",
            src.ex.len(),
            src.ex[0].display(),
            crate::project::FILE
        ));
    }
    out
}

fn stem(path: &Path) -> String {
    path.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default()
}

/// An Erlang module is named after its file, so its `.beam` would replace a
/// Potion module's (`Potion.X.erl` for Potion module `X`) or another `.erl`
/// file's of the same name.
/// `potion_modules` are the Potion modules with their files.
pub fn check_names(src: &Sources, potion_modules: &[(String, PathBuf)]) -> Result<(), String> {
    let mut seen: HashMap<String, &PathBuf> = HashMap::new();
    for erl in &src.erl {
        let name = stem(erl);
        if let Some((_, potion)) = potion_modules.iter().find(|(m, _)| crate::codegen::beam_module(m) == name) {
            return Err(format!(
                "Erlang module `{name}` ({}) has the same BEAM name as a Potion module ({}): both would be {name}.beam",
                erl.display(),
                potion.display()
            ));
        }
        if let Some(other) = seen.insert(name.clone(), erl) {
            return Err(format!(
                "two Erlang files define module `{name}`: {} and {}",
                other.display(),
                erl.display()
            ));
        }
    }
    Ok(())
}

/// A project `.ex` file must not define a Potion module's bridge itself
/// (`defmodule Potion.Geometry` while `module Geometry` exists).
pub fn check_bridges(src: &Sources, potion_modules: &[(String, PathBuf)]) -> Result<(), String> {
    for ex in &src.ex {
        let Ok(text) = std::fs::read_to_string(ex) else { continue };
        for (i, line) in text.lines().enumerate() {
            let Some(rest) = line.trim_start().strip_prefix("defmodule Potion.") else { continue };
            let name: String = rest.chars().take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '.').collect();
            if let Some((_, potion)) = potion_modules.iter().find(|(m, _)| *m == name) {
                return Err(format!(
                    "{}:{}: `defmodule Potion.{name}` clashes with the Elixir bridge of Potion module `{name}` ({}); \
                     with `elixir = true`, Potion writes `Potion.{name}` itself: rename this module",
                    ex.display(),
                    i + 1,
                    potion.display()
                ));
            }
        }
    }
    Ok(())
}

/// Deletes the `.beam` / `.so` of Potion modules no longer in the project, and
/// writes the Elixir bridge modules (`Potion.X` in Elixir, delegating to
/// `'Potion.X'`) when `elixir = true`, before the `.ex` files compile, and
/// deletes bridges of removed modules (all of them when `elixir = false`).
/// A bridge is recognised by the `Elixir.Potion.X.abstr` it was compiled
/// from, so a project's own `defmodule Potion.Other` is never deleted.
pub fn write_bridges(project: &Project, outputs: &[crate::CompileOutput], kept: &mut crate::kept::Kept) -> Result<(), String> {
    let out_dir = &project.output;
    let mut keep = Vec::new();
    if project.elixir {
        let (mut forms, mut new) = (Vec::new(), Vec::new());
        for out in outputs.iter().filter(|o| !o.extern_only && !o.bridge.is_empty()) {
            let name = crate::codegen::bridge_module(&out.module);
            keep.push(format!("{name}.beam"));
            if kept.is_built(&name, &out.bridge) {
                continue;
            }
            let abstr = out_dir.join(format!("{name}.abstr"));
            std::fs::create_dir_all(out_dir).map_err(|e| e.to_string())?;
            std::fs::write(&abstr, &out.bridge).map_err(|e| e.to_string())?;
            forms.push(abstr);
            new.push((name, &out.bridge));
        }
        let result = crate::erlc_all(&forms, out_dir);
        for abstr in &forms {
            let _ = std::fs::remove_file(abstr);
        }
        result?;
        new.iter().for_each(|(name, bridge)| kept.built(name, bridge));
    }
    // The project's Potion modules themselves: a module removed from the
    // project leaves no `Potion.X.beam` (or `.so`) behind either.
    for out in outputs.iter().filter(|o| !o.extern_only) {
        keep.push(format!("{}.beam", out.beam()));
    }
    let Ok(entries) = std::fs::read_dir(out_dir) else { return Ok(()) };
    for entry in entries.flatten() {
        let file = entry.file_name().to_string_lossy().to_string();
        let Some(stem) = file.strip_suffix(".beam") else { continue };
        if !(stem.starts_with("Elixir.Potion.") || stem.starts_with("Potion.")) || keep.contains(&file) {
            continue;
        }
        let marker = format!("{stem}.abstr");
        if std::fs::read(entry.path()).is_ok_and(|b| b.windows(marker.len()).any(|w| w == marker.as_bytes())) {
            let _ = std::fs::remove_file(entry.path());
            let _ = std::fs::remove_file(out_dir.join(format!("{stem}.so")));
        }
    }
    Ok(())
}

fn modified(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).and_then(|m| m.modified()).ok()
}

fn tool(var: &str, default: &str) -> String {
    std::env::var(var).unwrap_or_else(|_| default.to_string())
}

fn run(mut cmd: Command, name: &str) -> Result<(), String> {
    let out = cmd.output().map_err(|e| format!("could not run `{name}`: {e}"))?;
    if out.status.success() {
        // Warnings from erlc/elixirc are the user's to see.
        let stderr = String::from_utf8_lossy(&out.stderr);
        let stdout = String::from_utf8_lossy(&out.stdout);
        if stdout.contains("warning") || !stderr.trim().is_empty() {
            eprint!("{stdout}{stderr}");
        }
        Ok(())
    } else {
        Err(format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr)))
    }
}

/// Compiles the enabled foreign files into `project.output`. Unchanged files
/// are skipped: an `.erl` file whose `.beam` is newer than it and than every
/// `.hrl`, and the `.ex` files as a group when none changed since the last
/// build. Returns the files that were compiled.
pub fn compile(project: &Project, src: &Sources, code_paths: &[PathBuf]) -> Result<Vec<PathBuf>, String> {
    let out_dir = &project.output;
    std::fs::create_dir_all(out_dir).map_err(|e| format!("cannot create {}: {e}", out_dir.display()))?;
    let mut compiled = Vec::new();
    let newest_hrl = src.hrl.iter().filter_map(|h| modified(h)).max();

    if project.erlang && !src.erl.is_empty() {
        let stale: Vec<&PathBuf> = src
            .erl
            .iter()
            .filter(|erl| {
                let beam = modified(&out_dir.join(format!("{}.beam", stem(erl))));
                match (beam, modified(erl)) {
                    (Some(b), Some(s)) => s > b || newest_hrl.is_some_and(|h| h > b),
                    _ => true,
                }
            })
            .collect();
        if !stale.is_empty() {
            let erlc = tool("ERLC", "erlc");
            let mut cmd = Command::new(&erlc);
            cmd.arg("+debug_info").arg("-o").arg(out_dir).arg("-pa").arg(out_dir);
            for p in code_paths {
                cmd.arg("-pa").arg(p);
            }
            // `-include("x.hrl")` finds headers in any source directory (and
            // `include/` next to them); `include_lib` uses the code path.
            let mut includes: Vec<PathBuf> = src.hrl.iter().filter_map(|h| h.parent().map(Path::to_path_buf)).collect();
            includes.extend(project.source.iter().cloned());
            includes.sort();
            includes.dedup();
            for i in &includes {
                cmd.arg("-I").arg(i);
            }
            cmd.args(&stale);
            run(cmd, &erlc)?;
            compiled.extend(stale.into_iter().cloned());
        }
    }

    if project.elixir && !src.ex.is_empty() {
        let stamp_path = out_dir.join(".elixir-stamp");
        let mut stamp = String::new();
        for ex in &src.ex {
            let t = modified(ex).and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok()).map(|d| d.as_nanos());
            stamp.push_str(&format!("{} {:?}\n", ex.display(), t));
        }
        // Potion and Erlang modules the Elixir code may use at compile time.
        stamp.push_str(&format!("compiled-before: {}\n", !compiled.is_empty()));
        // Code compiled against the bridges of a Potion whose values differ
        // (`%Potion.User{}` built a map before struct values were native
        // records) is compiled again: a release's potion_env has the version
        // that changes with them.
        stamp.push_str(&format!("potion values: {}\n", crate::release::POTION_ENV_VSN));
        let unchanged = compiled.is_empty() && std::fs::read_to_string(&stamp_path).is_ok_and(|s| s == stamp);
        if !unchanged {
            let elixirc = tool("ELIXIRC", "elixirc");
            let mut cmd = Command::new(&elixirc);
            // Without a locale Elixir escapes the box drawing of its errors.
            if std::env::var_os("LANG").is_none() && std::env::var_os("LC_ALL").is_none() {
                cmd.env("LANG", "en_US.UTF-8");
            }
            cmd.arg("--ignore-module-conflict").arg("-o").arg(out_dir).arg("-pa").arg(out_dir);
            for p in code_paths {
                cmd.arg("-pa").arg(p);
            }
            cmd.args(&src.ex);
            run(cmd, &elixirc).map_err(|e| {
                if e.starts_with("could not run") {
                    format!("{e}\n`elixir = true` needs Elixir (for example `brew install elixir`)")
                } else {
                    e
                }
            })?;
            let _ = std::fs::write(&stamp_path, stamp.replace("compiled-before: true", "compiled-before: false"));
            compiled.extend(src.ex.iter().cloned());
        }
    }
    Ok(compiled)
}
