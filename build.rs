//! Gives the compiler a number for its own sources (`POTION_SOURCES`): what
//! another compiler kept is not used (src/cache.rs). Not the program file's
//! time, which changes when it is copied, as into a Docker image.

use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};

fn files(folder: &Path, all: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() { files(&path, all) } else { all.push(path) }
    }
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
    for name in ["Cargo.toml", "src", "lib"] {
        println!("cargo::rerun-if-changed={}", root.join(name).display());
    }
}
