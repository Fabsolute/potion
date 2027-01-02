//! The server as an editor runs it, over stdio: a change to the SQL schema
//! alone must reach the errors of an open file. The editor here tells about
//! a changed file only when a pattern that the server registered covers it.

use std::collections::BTreeMap;
use std::io::{BufReader, BufWriter};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

use lsp_server::{Message, Notification, Request, Response};
use serde_json::{json, Value};

const WITH_NAME: &str = "create table users(id int primary key, name text not null);";
const WITHOUT_NAME: &str = "create table users(id int primary key);";
const NO_NAME: &str = "there is no column `name` in `users`";

struct Editor {
    child: Child,
    to: BufWriter<ChildStdin>,
    from: BufReader<ChildStdout>,
    /// The watchers of each registration, by its id.
    watchers: BTreeMap<String, Vec<Value>>,
    /// The last errors of each file.
    errors: BTreeMap<String, Vec<String>>,
    requests: i32,
}

fn uri(path: &Path) -> String {
    format!("file://{}", path.display())
}

/// `*` and `?` within a name, `**/` any folders.
fn matches(pattern: &[u8], text: &[u8]) -> bool {
    match pattern {
        [] => text.is_empty(),
        [b'*', b'*', b'/', rest @ ..] => (0..=text.len()).any(|i| (i == 0 || text[i - 1] == b'/') && matches(rest, &text[i..])),
        [b'*', rest @ ..] => (0..=text.len()).take_while(|&i| i == 0 || text[i - 1] != b'/').any(|i| matches(rest, &text[i..])),
        [b'?', rest @ ..] => !text.is_empty() && matches(rest, &text[1..]),
        [c, rest @ ..] => text.first() == Some(c) && matches(rest, &text[1..]),
    }
}

impl Editor {
    fn start(relative: bool) -> Editor {
        let mut child = Command::new(env!("CARGO_BIN_EXE_potion-lsp")).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
        let to = BufWriter::new(child.stdin.take().unwrap());
        let from = BufReader::new(child.stdout.take().unwrap());
        let mut e = Editor { child, to, from, watchers: BTreeMap::new(), errors: BTreeMap::new(), requests: 0 };
        let watch = json!({ "dynamicRegistration": true, "relativePatternSupport": relative });
        e.request("initialize", json!({ "capabilities": { "workspace": { "didChangeWatchedFiles": watch } } }));
        e.notify("initialized", json!({}));
        e
    }

    fn notify(&mut self, method: &str, params: Value) {
        Message::Notification(Notification { method: method.into(), params }).write(&mut self.to).unwrap();
    }

    /// Sends a request and takes all that the server says before its answer.
    fn request(&mut self, method: &str, params: Value) {
        self.requests += 1;
        let id = self.requests.into();
        Message::Request(Request { id, method: method.into(), params }).write(&mut self.to).unwrap();
        loop {
            match Message::read(&mut self.from).unwrap().expect("the server ended") {
                Message::Response(_) => return,
                Message::Notification(n) => {
                    let messages = n.params["diagnostics"].as_array().unwrap().iter().map(|d| d["message"].as_str().unwrap().to_string());
                    self.errors.insert(n.params["uri"].as_str().unwrap().into(), messages.collect());
                }
                Message::Request(r) => {
                    for one in r.params["registrations"].as_array().into_iter().flatten() {
                        let watchers = one["registerOptions"]["watchers"].as_array().unwrap().clone();
                        assert!(self.watchers.insert(one["id"].as_str().unwrap().into(), watchers).is_none());
                    }
                    for one in r.params["unregisterations"].as_array().into_iter().flatten() {
                        assert!(self.watchers.remove(one["id"].as_str().unwrap()).is_some());
                    }
                    Message::Response(Response::new_ok(r.id, Value::Null)).write(&mut self.to).unwrap();
                }
            }
        }
    }

    fn covers(&self, path: &Path) -> bool {
        self.watchers.values().flatten().any(|w| match &w["globPattern"] {
            Value::String(pattern) => matches(pattern.as_bytes(), path.to_str().unwrap().as_bytes()),
            relative => {
                let base = format!("{}/", relative["baseUri"].as_str().unwrap());
                uri(path).strip_prefix(&base).is_some_and(|rest| matches(relative["pattern"].as_str().unwrap().as_bytes(), rest.as_bytes()))
            }
        })
    }

    fn open(&mut self, path: &Path) -> Vec<String> {
        let text = std::fs::read_to_string(path).unwrap();
        self.notify("textDocument/didOpen", json!({ "textDocument": { "uri": uri(path), "languageId": "potion", "version": 1, "text": text } }));
        self.errors_of(path)
    }

    /// Writes a file outside the editor (`None` deletes it).
    fn change(&mut self, path: &Path, text: Option<&str>) {
        match text {
            Some(text) => std::fs::write(path, text).unwrap(),
            None => std::fs::remove_file(path).unwrap(),
        }
        if self.covers(path) {
            self.notify("workspace/didChangeWatchedFiles", json!({ "changes": [{ "uri": uri(path), "type": 2 }] }));
        }
    }

    fn errors_of(&mut self, path: &Path) -> Vec<String> {
        // (a request the server answers after all it was told before)
        self.request("textDocument/documentSymbol", json!({ "textDocument": { "uri": uri(path) } }));
        self.errors.get(&uri(path)).cloned().unwrap_or_default()
    }
}

impl Drop for Editor {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn toml(schema: &str) -> String {
    format!("[project]\nname = \"audit\"\n\n[sql]\ndialect = \"postgres\"\nschema = \"{schema}\"\n")
}

/// A new folder with the project `app` in it, and the file with its query.
fn project(name: &str, schema: &str) -> (PathBuf, PathBuf) {
    let dir = std::env::temp_dir().join(format!("potion-lsp-schema-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let app = dir.join("app");
    std::fs::create_dir_all(app.join("src")).unwrap();
    std::fs::write(app.join("potion.toml"), toml(schema)).unwrap();
    let file = app.join("src/App.potion");
    std::fs::write(&file, "module App {\n    export function q(): Sql -> sql\"select name from users\";\n}\n").unwrap();
    (dir, file)
}

#[test]
fn a_changed_schema_file_renews_the_errors() {
    for relative in [true, false] {
        let (dir, file) = project(&format!("file-{relative}"), "schema.sql");
        let schema = dir.join("app/schema.sql");
        std::fs::write(&schema, WITH_NAME).unwrap();
        let mut e = Editor::start(relative);
        assert_eq!(e.open(&file), [""; 0]);
        e.change(&schema, Some(WITHOUT_NAME));
        let errors = e.errors_of(&file);
        assert!(errors.len() == 1 && errors[0].contains(NO_NAME), "{errors:?}");
        e.change(&schema, Some(WITH_NAME));
        assert_eq!(e.errors_of(&file), [""; 0]);
        // Nothing is watched for a closed file.
        e.notify("textDocument/didClose", json!({ "textDocument": { "uri": uri(&file) } }));
        e.errors_of(&file);
        assert!(!e.covers(&schema));
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[test]
fn a_new_migration_outside_the_project_renews_the_errors() {
    for relative in [true, false] {
        let (dir, file) = project(&format!("folder-{relative}"), "../db [main]/migrations");
        let folder = dir.join("db [main]/migrations");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("001.sql"), WITH_NAME).unwrap();
        let mut e = Editor::start(relative);
        assert_eq!(e.open(&file), [""; 0]);
        let second = folder.join("002.sql");
        // (a URI with the spaces and brackets encoded: compared decoded)
        for w in e.watchers.values_mut().flatten() {
            if let Some(base) = w.pointer_mut("/globPattern/baseUri") {
                *base = base.as_str().unwrap().replace("%20", " ").replace("%5B", "[").replace("%5D", "]").into();
            }
        }
        e.change(&second, Some("alter table users drop column name;"));
        let errors = e.errors_of(&file);
        assert!(errors.len() == 1 && errors[0].contains(NO_NAME), "{errors:?}");
        e.change(&second, None);
        assert_eq!(e.errors_of(&file), [""; 0]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[test]
fn another_schema_in_potion_toml_is_watched_instead() {
    let (dir, file) = project("toml", "one.sql");
    let (one, two) = (dir.join("app/one.sql"), dir.join("app/two.sql"));
    std::fs::write(&one, WITH_NAME).unwrap();
    std::fs::write(&two, WITH_NAME).unwrap();
    let mut e = Editor::start(true);
    assert_eq!(e.open(&file), [""; 0]);
    assert!(e.covers(&one) && !e.covers(&two));
    e.change(&dir.join("app/potion.toml"), Some(&toml("two.sql")));
    assert_eq!(e.errors_of(&file), [""; 0]);
    assert!(!e.covers(&one) && e.covers(&two));
    e.change(&two, Some(WITHOUT_NAME));
    let errors = e.errors_of(&file);
    assert!(errors.len() == 1 && errors[0].contains(NO_NAME), "{errors:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn a_project_opened_through_a_link_is_watched_there() {
    let (dir, file) = project("link", "schema.sql");
    std::fs::write(dir.join("app/schema.sql"), WITH_NAME).unwrap();
    std::os::unix::fs::symlink(dir.join("app"), dir.join("link")).unwrap();
    let linked = dir.join("link").join(file.strip_prefix(dir.join("app")).unwrap());
    let mut e = Editor::start(true);
    assert_eq!(e.open(&linked), [""; 0]);
    e.change(&dir.join("link/schema.sql"), Some(WITHOUT_NAME));
    let errors = e.errors_of(&linked);
    assert!(errors.len() == 1 && errors[0].contains(NO_NAME), "{errors:?}");
    let _ = std::fs::remove_dir_all(&dir);
}
