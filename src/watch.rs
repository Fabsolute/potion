//! `potion start --watch`: each saved change is built into a staging
//! directory; what differs from the running build is moved into the output
//! directory and loaded into the running system by `Potion.watch@`
//! (src/runtime/watch.erl), which converts the servers' states.

use crate::project::Project;
use crate::{codegen, CompileOutput};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// The module that loads new builds into the running system.
pub const MODULE: &str = "Potion.watch@";

/// The module, as the `.abstr` contents of a build output.
pub const FORMS: &str = include_str!("runtime/watch.forms");

/// The files a build depends on, with their times: the project's sources
/// (a new part of a `partial` declaration included), potion.toml and the
/// `[sql]` schema's files (a new one included), which its queries are
/// checked against, and the files it embeds.
pub fn snapshot(project: &Project) -> BTreeMap<PathBuf, Option<SystemTime>> {
    let mut files = project.files();
    files.extend(crate::embed::files(&files));
    files.extend(project.files_with(".rs"));
    files.push(project.root.join(crate::project::FILE));
    files.extend(project.sql_files().unwrap_or_default());
    files.into_iter().map(|f| {
        let t = std::fs::metadata(&f).and_then(|m| m.modified()).ok();
        (f, t)
    }).collect()
}

/// What a running system cannot take without a restart: Hex packages,
/// crates, the application and the output settings.
pub fn needs_restart(before: &Project, now: &Project) -> Option<&'static str> {
    if before.dependencies != now.dependencies {
        Some("[dependencies]")
    } else if before.rust_dependencies != now.rust_dependencies {
        Some("[rust-dependencies]")
    } else if before.application != now.application || before.name != now.name {
        Some("[project] name or [application]")
    } else if before.output != now.output || before.no_nif != now.no_nif || before.beam_fallback != now.beam_fallback {
        Some("[build]")
    } else {
        None
    }
}

/// Builds the outputs into `stage` (emptied first): the `.beam` files and
/// the native libraries, whose crates build in `target_dir`.
pub fn build_stage(outputs: &[CompileOutput], stage: &Path, target_dir: &Path, no_nif: bool) -> Result<(), String> {
    if stage.exists() {
        for entry in std::fs::read_dir(stage).map_err(|e| e.to_string())?.flatten() {
            if entry.path().is_file() {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }
    std::fs::create_dir_all(stage).map_err(|e| format!("{}: {e}", stage.display()))?;
    let built = || outputs.iter().filter(|o| !o.extern_only);
    let forms = built().map(|out| crate::write_forms(out, stage)).collect::<std::io::Result<Vec<_>>>().map_err(|e| e.to_string())?;
    crate::erlc_all(&forms, stage)?;
    for path in &forms {
        let _ = std::fs::remove_file(path);
    }
    if !no_nif {
        for out in built() {
            crate::build_nif(out, stage, Some(target_dir))?;
        }
    }
    Ok(())
}

/// Moves the staged files that differ from `out_dir`'s into it, and gives
/// the modules whose `.beam` changed (or is new). Native libraries of
/// earlier builds go (a running system keeps the one it loaded).
pub fn install(stage: &Path, out_dir: &Path, outputs: &[CompileOutput]) -> Result<Vec<String>, String> {
    let mut changed = Vec::new();
    let mut entries: Vec<PathBuf> = std::fs::read_dir(stage).map_err(|e| e.to_string())?.flatten().map(|e| e.path()).filter(|p| p.is_file()).collect();
    // Libraries before modules: a new module may load its library at once.
    entries.sort_by_key(|p| p.extension().is_some_and(|e| e == "beam"));
    for src in entries {
        let name = src.file_name().unwrap().to_owned();
        let dest = out_dir.join(&name);
        let new = std::fs::read(&src).map_err(|e| e.to_string())?;
        let old = std::fs::read(&dest).ok();
        let same = match &old {
            Some(old) if src.extension().is_some_and(|e| e == "beam") => beam_code(old) == beam_code(&new),
            Some(old) => *old == new,
            None => false,
        };
        if same {
            continue;
        }
        std::fs::rename(&src, &dest).map_err(|e| format!("{}: {e}", dest.display()))?;
        if let Some(stem) = name.to_string_lossy().strip_suffix(".beam") {
            changed.push(stem.to_string());
        }
    }
    for out in outputs.iter().filter(|o| o.nif.is_some()) {
        let keep = codegen::beam_module(out.nif.as_deref().unwrap());
        let prefix = format!("{}@nif", out.beam());
        for entry in std::fs::read_dir(out_dir).into_iter().flatten().flatten() {
            let file = entry.file_name().to_string_lossy().to_string();
            let stem = file.rsplit_once('.').map(|(s, _)| s).unwrap_or(&file);
            if file.starts_with(&prefix) && stem != keep {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }
    Ok(changed)
}

/// The line `Potion.watch@` reads for a build: the changed modules and
/// the version before and now.
pub fn request(modules: &[String], from: &str, to: &str) -> String {
    let mods: Vec<String> = modules.iter().map(|m| codegen::atom(m)).collect();
    format!("{{reload, [{}], <<\"{from}\">>, <<\"{to}\">>}}.\n", mods.join(", "))
}

/// potion.toml's version as `migrate` blocks compare it (`0.1` is `0.1.0`).
pub fn version(project: &Project) -> String {
    crate::version::Version::parse(&project.version).map(|v| v.normalized()).unwrap_or_else(|_| "0.0.0".into())
}

/// A `.beam` file's chunks without those that name where it was compiled
/// (`CInf`, `Dbgi`): equal for the same code built in another directory.
fn beam_code(beam: &[u8]) -> Vec<&[u8]> {
    let mut chunks = Vec::new();
    if beam.len() < 12 || &beam[0..4] != b"FOR1" || &beam[8..12] != b"BEAM" {
        return vec![beam];
    }
    let mut i = 12;
    while i + 8 <= beam.len() {
        let id = &beam[i..i + 4];
        let size = u32::from_be_bytes([beam[i + 4], beam[i + 5], beam[i + 6], beam[i + 7]]) as usize;
        let end = (i + 8 + size).min(beam.len());
        if id != b"CInf" && id != b"Dbgi" {
            chunks.push(&beam[i..end]);
        }
        i = i + 8 + size.div_ceil(4) * 4;
    }
    chunks
}

