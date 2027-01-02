//! Gives the compiler a number for its own sources (`POTION_SOURCES`): what
//! another compiler kept is not used (src/cache.rs). Not the program file's
//! time, which changes when it is copied, as into a Docker image.
//!
//! For `potion --version`: the commit (`POTION_COMMIT`, empty outside the
//! repository), whether its sources were changed since (`POTION_CHANGED`),
//! and the system built for (`POTION_TARGET`).

use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::process::Command;

fn files(folder: &Path, all: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() { files(&path, all) } else { all.push(path) }
    }
}

/// What git prints, run in `root`; `None` without git or a repository.
fn git(root: &Path, args: &[&str]) -> Option<String> {
    let out = Command::new("git").arg("--no-optional-locks").args(args).current_dir(root).output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// The commit, if `root` is the top of a repository: sources unpacked in a
/// folder of another repository are not of its commits.
fn commit(root: &Path) -> Option<String> {
    let top = git(root, &["rev-parse", "--show-toplevel"])?;
    if Path::new(&top).canonicalize().ok()? != root.canonicalize().ok()? {
        return None;
    }
    // Written by a commit, a checkout and a reset.
    let mut watched = vec!["HEAD".to_string(), "logs/HEAD".to_string()];
    watched.extend(git(root, &["symbolic-ref", "-q", "HEAD"]));
    for name in &watched {
        let file = root.join(git(root, &["rev-parse", "--git-path", name])?);
        // (A file that is not there would run this at every build.)
        if file.exists() {
            println!("cargo::rerun-if-changed={}", file.display());
        }
    }
    git(root, &["rev-parse", "--short=12", "HEAD"])
}

fn main() {
    let root = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap());
    let mut all = vec![root.join("Cargo.toml")];
    for folder in ["src", "lib"] {
        files(&root.join(folder), &mut all);
    }
    all.sort();
    let mut h = std::hash::DefaultHasher::new();
    for path in &all {
        path.strip_prefix(&root).unwrap().hash(&mut h);
        std::fs::read(path).unwrap().hash(&mut h);
    }
    println!("cargo::rustc-env=POTION_SOURCES={:016x}", h.finish());
    let parts: Vec<&str> = ["Cargo.toml", "Cargo.lock", "build.rs", "src", "lib"].into_iter().filter(|n| root.join(n).exists()).collect();
    for name in &parts {
        println!("cargo::rerun-if-changed={}", root.join(name).display());
    }
    let commit = commit(&root).unwrap_or_default();
    let mut status = vec!["status", "--porcelain", "--"];
    status.extend(&parts);
    let changed = !commit.is_empty() && git(&root, &status).is_none_or(|s| !s.is_empty());
    println!("cargo::rustc-env=POTION_COMMIT={commit}");
    println!("cargo::rustc-env=POTION_CHANGED={}", if changed { "yes" } else { "" });
    println!("cargo::rustc-env=POTION_TARGET={}", std::env::var("TARGET").unwrap());
}
