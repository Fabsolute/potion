//! Lists the compiler's run-time modules that are written in Erlang, for
//! `prepare`: whichever there are, so that adding or moving one in the
//! compiler does not break the tour.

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
    std::fs::write(Path::new(&std::env::var("OUT_DIR").unwrap()).join("runtime.rs"), list + "]\n").unwrap();
}
