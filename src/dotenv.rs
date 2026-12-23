//! `.env` files: environment variables for `potion run` and `potion start`,
//! read only when `potion.toml` lists them.
//!
//! ```toml
//! [env]
//! files = [".env", ".env.local"]
//! ```
//!
//! Each line is `NAME=value`, a `#` comment or empty. A value may be in
//! double quotes (with `\n`, `\t`, `\"` and `\\`) or single quotes (as
//! written); unquoted, it is the rest of the line without surrounding
//! spaces. `${OTHER}` is not expanded. A variable already set on the machine
//! wins over the files; between files, the later one wins.

use std::path::{Path, PathBuf};

/// The variables of one file's text, in order. `path` is for messages.
pub fn parse(text: &str, path: &Path) -> Result<Vec<(String, String)>, String> {
    let mut out = Vec::new();
    for (i, raw) in text.lines().enumerate() {
        let at = |msg: String| format!("{}:{}: {msg}", path.display(), i + 1);
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let line = line.strip_prefix("export ").map(str::trim_start).unwrap_or(line);
        let Some((name, value)) = line.split_once('=') else {
            return Err(at(format!("expected `NAME=value`, found `{line}`")));
        };
        let name = name.trim();
        let valid = name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_') && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
        if !valid {
            return Err(at(format!("`{name}` is not a variable name (letters, digits and `_`, not starting with a digit)")));
        }
        let value = value.trim();
        let value = match value.chars().next() {
            Some(q @ ('"' | '\'')) => {
                let mut v = String::new();
                let mut chars = value[1..].chars();
                let mut closed = false;
                while let Some(c) = chars.next() {
                    if c == q {
                        closed = true;
                        break;
                    }
                    if c == '\\' && q == '"' {
                        match chars.next() {
                            Some('n') => v.push('\n'),
                            Some('t') => v.push('\t'),
                            Some('r') => v.push('\r'),
                            Some(c @ ('"' | '\\' | '$')) => v.push(c),
                            Some(c) => {
                                v.push('\\');
                                v.push(c);
                            }
                            None => break,
                        }
                    } else {
                        v.push(c);
                    }
                }
                if !closed {
                    return Err(at(format!("the value of `{name}` has no closing {q} (a value stays on one line)")));
                }
                let rest = chars.as_str().trim();
                if !rest.is_empty() && !rest.starts_with('#') {
                    return Err(at(format!("unexpected `{rest}` after the quoted value of `{name}`")));
                }
                v
            }
            _ => value.to_string(),
        };
        out.push((name.to_string(), value));
    }
    Ok(out)
}

/// The variables to set for the VM from `files` (absolute paths): what the
/// files give, minus what the machine already has (`is_set`). Also a warning
/// when none of the files exists.
pub fn load(files: &[PathBuf], is_set: &dyn Fn(&str) -> bool) -> Result<(Vec<(String, String)>, Option<String>), String> {
    let mut vars: Vec<(String, String)> = Vec::new();
    let mut found = false;
    for f in files {
        let text = match std::fs::read_to_string(f) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(format!("cannot read {}: {e}", f.display())),
        };
        found = true;
        for (name, value) in parse(&text, f)? {
            vars.retain(|(n, _)| *n != name);
            vars.push((name, value));
        }
    }
    vars.retain(|(n, _)| !is_set(n));
    let warning = (!found && !files.is_empty()).then(|| {
        let list: Vec<String> = files.iter().map(|f| f.display().to_string()).collect();
        format!("none of the [env] files of potion.toml exists: {}", list.join(", "))
    });
    Ok((vars, warning))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_env_files() {
        let p = Path::new(".env");
        let text = "# settings\n\nPORT=4000\nexport NAME = Ada Lovelace \nEMPTY=\nQ=\"a \\\"b\\\"\\n# c\" # note\nS='x\\n$y'\nURL=http://h/#frag\nREF=${PORT}\n";
        let vars = parse(text, p).unwrap();
        let get = |n: &str| vars.iter().find(|(k, _)| k == n).map(|(_, v)| v.as_str());
        assert_eq!(get("PORT"), Some("4000"));
        assert_eq!(get("NAME"), Some("Ada Lovelace"));
        assert_eq!(get("EMPTY"), Some(""));
        assert_eq!(get("Q"), Some("a \"b\"\n# c"));
        assert_eq!(get("S"), Some("x\\n$y"));
        assert_eq!(get("URL"), Some("http://h/#frag"));
        assert_eq!(get("REF"), Some("${PORT}"));
        let err = |t: &str| parse(t, p).unwrap_err();
        assert_eq!(err("A=1\nnonsense\n"), ".env:2: expected `NAME=value`, found `nonsense`");
        assert!(err("1A=x").contains(".env:1: `1A` is not a variable name"));
        assert!(err("A=\"open").contains("has no closing \""));
        assert!(err("A='x' y").contains("unexpected `y`"));
    }
}
