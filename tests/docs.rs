//! Compiles every code sample in README.md and docs/*.md, so the
//! documentation cannot drift from the compiler.
//!
//! - A ```potion block is compiled on its own. If its first line is
//!   `// file: path/Name.potion`, it is written to that path instead, and all
//!   such blocks of one document are compiled together (for samples that call
//!   each other).
//! - A first line `// error: text` means the block must fail to compile with a
//!   message containing `text`.
//! - A line `// warning: text ...` means compiling must warn with a message
//!   containing `text` (up to the `...`).
//! - A ```toml block must be a valid `potion.toml`.
//! - A ```sql block whose first line is `-- file: path.sql` is a schema file:
//!   every ```potion block of its document is compiled with the document's
//!   schema files as its `[sql]` (in the order they come).
//!
//! Only type checking and code generation run here; nothing calls erlc, cargo
//! or mix.

use std::path::{Path, PathBuf};

struct Block {
    lang: String,
    line: usize,
    text: String,
}

fn blocks(markdown: &str) -> Vec<Block> {
    let mut out = Vec::new();
    let mut current: Option<Block> = None;
    for (i, line) in markdown.lines().enumerate() {
        let trimmed = line.trim_start();
        if let Some(rest) = trimmed.strip_prefix("```") {
            match current.take() {
                Some(b) => out.push(b),
                None => current = Some(Block { lang: rest.trim().to_string(), line: i + 1, text: String::new() }),
            }
        } else if let Some(b) = &mut current {
            b.text.push_str(line);
            b.text.push('\n');
        }
    }
    out
}

fn documents() -> Vec<PathBuf> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut docs = vec![root.join("README.md")];
    let mut more: Vec<PathBuf> = std::fs::read_dir(root.join("docs"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "md"))
        .collect();
    more.sort();
    docs.extend(more);
    docs
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("potion-docs-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn first_comment<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    text.lines().next()?.trim().strip_prefix("//")?.trim().strip_prefix(key).map(str::trim)
}

fn expected_warnings(text: &str) -> Vec<String> {
    text.lines()
        .filter_map(|l| l.split_once("// warning: ").map(|(_, w)| w.split(" ...").next().unwrap().trim().to_string()))
        .collect()
}

fn check(doc: &Path, line: usize, files: &[PathBuf], texts: &[&str], options: &potion::Options, failures: &mut Vec<String>) {
    let at = format!("{}:{line}", doc.file_name().unwrap().to_string_lossy());
    let error = texts.iter().find_map(|t| first_comment(t, "error:"));
    match (potion::compile_files_with(files, &[], options), error) {
        (Ok(outs), None) => {
            let got: Vec<String> = outs.iter().flat_map(|o| o.warnings.iter().map(|w| w.message.clone())).collect();
            for want in texts.iter().flat_map(|t| expected_warnings(t)) {
                if !got.iter().any(|g| g.contains(&want)) {
                    failures.push(format!("{at}: expected a warning containing {want:?}, got {got:?}"));
                }
            }
        }
        (Ok(_), Some(want)) => failures.push(format!("{at}: expected an error containing {want:?}, but it compiled")),
        (Err(e), None) => failures.push(format!("{at}: {}", e.render())),
        (Err(e), Some(want)) => {
            if !e.error.message.contains(want) {
                failures.push(format!("{at}: expected an error containing {want:?}, got: {}", e.error.message));
            }
        }
    }
}

#[test]
fn documentation_samples_compile() {
    let mut failures = Vec::new();
    let mut count = 0;
    for doc in documents() {
        let markdown = std::fs::read_to_string(&doc).unwrap();
        let stem = doc.file_stem().unwrap().to_string_lossy().to_string();
        let mut set: Vec<(usize, PathBuf, String)> = Vec::new();
        let set_dir = scratch(&format!("{stem}-files"));
        // The document's schema files, for `sql"..."` samples.
        let schema: Vec<(PathBuf, String)> = blocks(&markdown)
            .into_iter()
            .filter(|b| b.lang == "sql")
            .filter_map(|b| {
                let path = b.text.lines().next()?.trim().strip_prefix("-- file:")?.trim().to_string();
                Some((set_dir.join(path), b.text))
            })
            .collect();
        let options = potion::Options {
            sql: (!schema.is_empty()).then(|| potion::sql::Setup { dialect: "postgres".into(), files: schema, database: None }),
            ..Default::default()
        };
        for (k, b) in blocks(&markdown).into_iter().enumerate() {
            match b.lang.as_str() {
                "potion" => {
                    count += 1;
                    if let Some(path) = first_comment(&b.text, "file:") {
                        let p = set_dir.join(path);
                        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
                        std::fs::write(&p, &b.text).unwrap();
                        set.push((b.line, p, b.text));
                    } else {
                        let dir = scratch(&format!("{stem}-{k}"));
                        let p = dir.join("Sample.potion");
                        std::fs::write(&p, &b.text).unwrap();
                        check(&doc, b.line, &[p], &[&b.text], &options, &mut failures);
                    }
                }
                "toml" => {
                    count += 1;
                    if let Err(e) = potion::project::Project::load_str(&b.text, &set_dir) {
                        failures.push(format!("{}:{}: {e}", doc.display(), b.line));
                    }
                }
                _ => {}
            }
        }
        if !set.is_empty() {
            let files: Vec<PathBuf> = set.iter().map(|(_, p, _)| p.clone()).collect();
            let texts: Vec<&str> = set.iter().map(|(_, _, t)| t.as_str()).collect();
            check(&doc, set[0].0, &files, &texts, &options, &mut failures);
        }
    }
    assert!(count >= 15, "only {count} samples found");
    assert!(failures.is_empty(), "documentation samples that do not compile:\n\n{}", failures.join("\n\n"));
}

/// The "Lib `X`" rows of the table in docs/pure-functions.md name exactly the
/// lib functions marked `portable`.
#[test]
fn pure_table_lists_the_portable_lib_functions() {
    use std::collections::BTreeMap;
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut marked: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for entry in std::fs::read_dir(root.join("lib")).unwrap() {
        let path = entry.unwrap().path();
        let text = std::fs::read_to_string(&path).unwrap();
        let mut module = String::new();
        for line in text.lines().map(str::trim) {
            if let Some(rest) = line.strip_prefix("module ") {
                module = rest.split_whitespace().next().unwrap().to_string();
            }
            let Some(rest) = line.strip_prefix("export portable ") else { continue };
            let rest = rest.strip_prefix("inline ").unwrap_or(rest);
            let name = rest.strip_prefix("function ").expect("`function`").split(['(', '<']).next().unwrap();
            marked.entry(module.clone()).or_default().push(name.to_string());
        }
    }
    let doc = std::fs::read_to_string(root.join("docs/pure-functions.md")).unwrap();
    let mut listed: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for line in doc.lines() {
        let Some(rest) = line.strip_prefix("| Lib `") else { continue };
        let (module, rest) = rest.split_once('`').unwrap();
        let supported = rest.split('|').nth(1).unwrap();
        let names = supported.split('`').skip(1).step_by(2).map(str::to_string).collect();
        listed.insert(module.to_string(), names);
    }
    for names in marked.values_mut().chain(listed.values_mut()) {
        names.sort();
    }
    assert_eq!(listed, marked, "docs/pure-functions.md lists other lib functions than those marked `portable`");
}
