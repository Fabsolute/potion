//! Watching the SQL schemas of the open files' projects: a `sql"..."` query
//! is checked against files that are not Potion's, so the editor is asked to
//! tell about changes to them too. Which files those are is said in
//! potion.toml, so the registration follows it and the open files.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use lsp_server::{Message, Request, RequestId};
use lsp_types::*;

const METHOD: &str = "workspace/didChangeWatchedFiles";

/// The files to hear about: a pattern for names in a folder.
type Watched = BTreeSet<(PathBuf, String)>;

/// What the editor was asked to watch.
#[derive(Default)]
pub struct Schemas {
    /// Whether the editor takes a pattern relative to any folder. If not, it
    /// gets the folder's whole path in the pattern.
    relative: bool,
    now: Watched,
    /// The number of registrations so far: each has an id of its own.
    count: usize,
}

impl Schemas {
    /// With the parameters of the editor's `initialize` request.
    pub fn new(initialize: &serde_json::Value) -> Schemas {
        let relative = initialize.pointer("/capabilities/workspace/didChangeWatchedFiles/relativePatternSupport");
        Schemas { relative: relative.and_then(|v| v.as_bool()).unwrap_or(false), ..Default::default() }
    }

    /// The requests that make the editor watch the schemas of the projects
    /// of the files `open`; none when it watches them already.
    pub fn update(&mut self, open: &[PathBuf]) -> Vec<Message> {
        let wanted: Watched = open.iter().flat_map(|p| watched(p)).collect();
        if wanted == self.now {
            return Vec::new();
        }
        let id = |n: usize| format!("potion-schemas-{n}");
        let mut out = Vec::new();
        // The new ones first, so that no change falls in between.
        let old = (!self.now.is_empty()).then(|| id(self.count));
        if !wanted.is_empty() {
            self.count += 1;
            let watchers = wanted.iter().filter_map(|(dir, name)| self.watcher(dir, name)).collect();
            let registration = Registration {
                id: id(self.count),
                method: METHOD.into(),
                register_options: serde_json::to_value(DidChangeWatchedFilesRegistrationOptions { watchers }).ok(),
            };
            out.push(Message::Request(Request::new(
                RequestId::from(id(self.count)),
                "client/registerCapability".into(),
                RegistrationParams { registrations: vec![registration] },
            )));
        }
        if let Some(old) = old {
            out.push(Message::Request(Request::new(
                RequestId::from(format!("{old}-end")),
                "client/unregisterCapability".into(),
                UnregistrationParams { unregisterations: vec![Unregistration { id: old, method: METHOD.into() }] },
            )));
        }
        self.now = wanted;
        out
    }

    fn watcher(&self, dir: &Path, name: &str) -> Option<FileSystemWatcher> {
        let glob_pattern = if self.relative {
            GlobPattern::Relative(RelativePattern { base_uri: OneOf::Right(crate::path_to_uri(dir)?), pattern: name.to_string() })
        } else {
            GlobPattern::String(format!("{}/{name}", literal(dir.to_str()?).trim_end_matches('/')))
        };
        Some(FileSystemWatcher { glob_pattern, kind: None })
    }
}

/// What the schema of the project of the file at `path` is read from: the
/// one file, or the `.sql` files of the folder and the folder itself (it may
/// come, go or be renamed). Nothing has to be there yet.
fn watched(path: &Path) -> Vec<(PathBuf, String)> {
    let Some(Ok(project)) = crate::project::toml_project(path) else { return Vec::new() };
    let Some(sql) = &project.sql else { return Vec::new() };
    // The project's folder as the editor writes it: `root` has its symbolic
    // links followed, and the editor may see the files through one.
    let root = path.ancestors().find(|a| a.canonicalize().is_ok_and(|a| a == project.root)).unwrap_or(&project.root);
    let schema = crate::clean_path(&root.join(&sql.schema));
    let mut out = Vec::new();
    if let (Some(dir), Some(name)) = (schema.parent(), schema.file_name().and_then(|n| n.to_str())) {
        out.push((dir.to_path_buf(), literal(name)));
    }
    if schema.extension().is_none_or(|x| x != "sql") || schema.is_dir() {
        out.push((schema, "*.sql".into()));
    }
    out
}

/// A pattern for `text` itself: what means something in a pattern is `?`,
/// any one character.
fn literal(text: &str) -> String {
    text.replace(['*', '?', '{', '}', '[', ']'], "?")
}
