//! What a build learned, for the next one: which modules Erlang compiled
//! from which code, which regex literals are valid, which native libraries
//! load. In `<output>/.built`; `potion build --clean` starts without it.
//!
//! A `.beam` is trusted only as the build left it: its time and size are
//! kept with the hash of its code. Everything holds for one Erlang, and for
//! one that says its version in its files (see [`erlang_files`]).

use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};

const FILE: &str = ".built";
/// Changes with what the lines mean, and with how [`crate::erlc_all`] compiles.
const FORMAT: u32 = 1;

pub struct Kept {
    out_dir: PathBuf,
    /// The first line: a file with another one says nothing.
    head: Option<String>,
    /// By the beam's name: the hash of its code, and the beam's time and size.
    modules: HashMap<String, (u64, String)>,
    regexes: Vec<(String, String)>,
    natives: Vec<String>,
}

fn hash(text: &str) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    text.hash(&mut h);
    h.finish()
}

fn look(file: &Path) -> Option<String> {
    let m = std::fs::metadata(file).ok()?;
    let t = m.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?;
    Some(format!("{}:{}", t.as_nanos(), m.len()))
}

fn hex(text: &str) -> String {
    text.bytes().map(|b| format!("{b:02x}")).collect()
}

fn unhex(text: &str) -> Option<String> {
    let bytes = (0..text.len()).step_by(2).map(|i| u8::from_str_radix(text.get(i..i + 2)?, 16).ok()).collect::<Option<Vec<u8>>>()?;
    String::from_utf8(bytes).ok()
}

impl Kept {
    /// What the last build into `out_dir` knew.
    pub fn read(out_dir: &Path) -> Kept {
        let options = std::env::var("ERL_COMPILER_OPTIONS").unwrap_or_default();
        let head = erlang_files().map(|e| format!("potion {FORMAT} erlang {} options {}", e.version, hex(&options)));
        let mut kept = Kept { out_dir: out_dir.to_path_buf(), head, modules: HashMap::new(), regexes: Vec::new(), natives: Vec::new() };
        let text = std::fs::read_to_string(out_dir.join(FILE)).unwrap_or_default();
        let mut lines = text.lines();
        if kept.head.is_none() || lines.next() != kept.head.as_deref() {
            return kept;
        }
        for line in lines {
            let words: Vec<&str> = line.split(' ').collect();
            match words[..] {
                ["module", code, seen, name] => {
                    if let Ok(code) = u64::from_str_radix(code, 16) {
                        kept.modules.insert(name.to_string(), (code, seen.to_string()));
                    }
                }
                ["regex", flags, pattern] => kept.regexes.extend(unhex(pattern).zip(unhex(flags))),
                ["native", name] => kept.natives.push(name.to_string()),
                _ => {}
            }
        }
        kept
    }

    /// Which Erlang this build is for; `None` where that is not known.
    pub fn erlang(&self) -> Option<&str> {
        self.head.as_deref()
    }

    fn beam(&self, name: &str) -> PathBuf {
        self.out_dir.join(format!("{name}.beam"))
    }

    /// Whether `<name>.beam` is there, compiled from `forms`.
    pub fn is_built(&self, name: &str, forms: &str) -> bool {
        self.modules.get(name).is_some_and(|(code, seen)| *code == hash(forms) && look(&self.beam(name)).as_ref() == Some(seen))
    }

    /// `<name>.beam` was just compiled from `forms`.
    pub fn built(&mut self, name: &str, forms: &str) {
        if let Some(seen) = look(&self.beam(name)) {
            self.modules.insert(name.to_string(), (hash(forms), seen));
        }
    }

    /// The patterns and flags of the literals that `re` compiled.
    pub fn regexes(&self) -> &[(String, String)] {
        &self.regexes
    }

    /// With those of before: `check` also reads the tests', `build` does not.
    pub fn add_regexes(&mut self, valid: Vec<(String, String)>) {
        if self.regexes.len() > 1000 {
            self.regexes.clear();
        }
        self.regexes.extend(valid);
    }

    /// Whether the native library `name` loaded.
    pub fn loads(&self, name: &str) -> bool {
        self.natives.iter().any(|n| n == name)
    }

    pub fn loaded(&mut self, name: &str) {
        self.natives.push(name.to_string());
    }

    /// Writes it for the next build, without what is gone. (A build works
    /// the same without this file, so an error is no one's to fix.)
    pub fn write(&self) {
        let Some(head) = &self.head else { return };
        let mut lines: Vec<String> = self.modules.iter().filter(|(n, _)| self.beam(n).is_file()).map(|(n, (code, seen))| format!("module {code:x} {seen} {n}")).collect();
        lines.extend(self.regexes.iter().map(|(p, f)| format!("regex {} {}", hex(f), hex(p))));
        let library = |n: &str| ["so", "dll"].iter().any(|e| self.out_dir.join(format!("{n}.{e}")).is_file());
        lines.extend(self.natives.iter().filter(|n| library(n)).map(|n| format!("native {n}")));
        lines.sort();
        lines.dedup();
        let text = format!("{head}\n{}\n", lines.join("\n"));
        let file = self.out_dir.join(FILE);
        if std::fs::read_to_string(&file).is_ok_and(|old| old == text) {
            return;
        }
        // Renamed into place: another build never reads half of it.
        let new = self.out_dir.join(format!("{FILE}-{}", std::process::id()));
        if std::fs::write(&new, text).is_ok() {
            let _ = std::fs::rename(&new, &file);
        }
    }
}

/// Deletes what builds left in `out_dir` (`--clean`): all compiled code if it
/// is a project's own output directory, else only Potion's modules. The Hex
/// packages (`deps/`), packages and releases stay.
pub fn clean(out_dir: &Path, own: bool) -> Result<(), String> {
    let failed = |p: &Path, e: std::io::Error| format!("error: {}: {e}", p.display());
    for entry in std::fs::read_dir(out_dir).into_iter().flatten().flatten() {
        let (path, name) = (entry.path(), entry.file_name().to_string_lossy().to_string());
        let code = [".beam", ".so", ".dll", ".app", ".abstr"].iter().any(|e| name.ends_with(e));
        let ours = name.starts_with("Potion.") || name.starts_with("Elixir.Potion.");
        if path.is_file() && (code && (own || ours) || name == FILE || name == crate::cache::FILE || name == ".elixir-stamp") {
            std::fs::remove_file(&path).map_err(|e| failed(&path, e))?;
        }
    }
    // The crates of the native code, with what Cargo compiled.
    let native = out_dir.join("native");
    if native.join("target").is_dir() {
        std::fs::remove_dir_all(&native).map_err(|e| failed(&native, e))?;
    }
    Ok(())
}

/// The program that `var` names (or `default`), as the file it is in the end.
pub fn program(var: &str, default: &str) -> Option<PathBuf> {
    let name = std::env::var(var).unwrap_or_else(|_| default.to_string());
    let found = if Path::new(&name).components().count() > 1 {
        PathBuf::from(name)
    } else {
        std::env::split_paths(&std::env::var_os("PATH")?).map(|d| d.join(&name)).find(|p| p.is_file())?
    };
    found.canonicalize().ok()
}

pub struct ErlangFiles {
    /// Such as `17.1.4 29 29.2.1`.
    pub version: String,
    /// The OTP release: 29.
    pub release: u32,
}

/// What Erlang's own files say about the `erl` that runs, without starting
/// it. `None` for a script that only finds the real one (asdf, mise): which
/// one that is may change from folder to folder.
pub fn erlang_files() -> Option<ErlangFiles> {
    if std::env::var_os("ERL_ROOTDIR").is_some() {
        return None;
    }
    let erl = program("ERL", "erl")?;
    let bin = erl.parent().filter(|d| d.ends_with("bin"))?;
    let releases = bin.parent()?.join("releases");
    let start = std::fs::read_to_string(releases.join("start_erl.data")).ok()?;
    let (_, name) = start.trim().split_once(' ')?;
    let exact = std::fs::read_to_string(releases.join(name).join("OTP_VERSION")).ok()?;
    Some(ErlangFiles { version: format!("{} {}", start.trim(), exact.trim()), release: name.parse().ok()? })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_beam_is_trusted_as_the_build_left_it() {
        let dir = std::env::temp_dir().join(format!("potion-kept-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let beam = dir.join("Potion.A.beam");
        std::fs::write(&beam, "one").unwrap();
        std::fs::write(dir.join("other.beam"), "not Potion's").unwrap();
        let mut k = Kept::read(&dir);
        if k.head.is_none() {
            k.head = Some("test".into());
        }
        k.built("Potion.A", "code");
        k.add_regexes(vec![("a b\n".into(), "i".into()), ("é".into(), String::new())]);
        k.write();
        assert!(k.is_built("Potion.A", "code") && !k.is_built("Potion.A", "other") && !k.is_built("Potion.B", "code"));
        let again = Kept::read(&dir);
        if again.head.is_some() {
            assert!(again.is_built("Potion.A", "code"));
            assert_eq!(again.regexes().len(), 2);
            assert!(again.regexes().contains(&("a b\n".to_string(), "i".to_string())));
        }
        std::fs::write(&beam, "two!").unwrap();
        assert!(!k.is_built("Potion.A", "code"));
        clean(&dir, false).unwrap();
        assert!(!beam.exists() && !dir.join(FILE).exists() && dir.join("other.beam").exists());
        clean(&dir, true).unwrap();
        assert!(!dir.join("other.beam").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
