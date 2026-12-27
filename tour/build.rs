//! Lists the compiler's run-time modules that are written in Erlang, for
//! `prepare`: whichever there are, so that adding or moving one in the
//! compiler does not break the tour. And the web package's files.

use std::path::Path;

fn main() {
    let runtime = Path::new(env!("CARGO_MANIFEST_DIR")).join("../src/runtime");
    println!("cargo::rerun-if-changed={}", runtime.display());
    let mut files: Vec<_> = std::fs::read_dir(&runtime).unwrap().map(|f| f.unwrap().path()).filter(|f| f.extension().is_some_and(|e| e == "forms")).collect();
    files.sort();
    let mut list = String::from("&[\n");
    for file in files {
        list += &format!("    ({:?}, include_str!({:?})),\n", format!("Potion.{}@", file.file_stem().unwrap().to_str().unwrap()), file);
    }
    let out = std::env::var("OUT_DIR").unwrap();
    std::fs::write(Path::new(&out).join("runtime.rs"), list + "]\n").unwrap();

    // The web package, for programs with `use Web;`.
    let web = Path::new(env!("CARGO_MANIFEST_DIR")).join("../packages/web/src/Web");
    println!("cargo::rerun-if-changed={}", web.display());
    let mut files = Vec::new();
    let mut folders = vec![web.clone()];
    while let Some(folder) = folders.pop() {
        for path in std::fs::read_dir(&folder).unwrap().map(|f| f.unwrap().path()) {
            if path.is_dir() { folders.push(path) } else { files.push(path) }
        }
    }
    files.sort();
    let mut list = String::from("&[\n");
    for file in files {
        list += &format!("    ({:?}, include_str!({:?})),\n", format!("Web/{}", file.strip_prefix(&web).unwrap().display()), file);
    }
    std::fs::write(Path::new(&out).join("web.rs"), list + "]\n").unwrap();
}
