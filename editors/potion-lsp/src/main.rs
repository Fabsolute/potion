//! potion-lsp: a language server for Potion over stdio.
//!
//! Features: diagnostics (compiler errors and warnings, including shared
//! extern collisions), formatting (potion-fmt), outline, completion,
//! go-to-definition, references, highlights and rename. Exported externs are
//! shared by every file of the project, so those features look at the whole
//! project for them.

mod project;
mod resolve;
mod schemas;
mod sqlnav;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::error::Error;

use lsp_server::{Connection, Message, Notification, Request, Response};
use lsp_types::notification::{
    DidChangeTextDocument, DidCloseTextDocument, DidOpenTextDocument, DidSaveTextDocument,
    Notification as _,
    PublishDiagnostics,
};
use lsp_types::request::{
    CodeActionRequest, Completion, DocumentHighlightRequest, DocumentSymbolRequest, Formatting, GotoDefinition,
    HoverRequest, InlayHintRequest, References, Rename, Request as _,
};
use lsp_types::*;
use potion::allow::Kind;

type Docs = HashMap<String, String>;

fn main() -> Result<(), Box<dyn Error + Sync + Send>> {
    if std::env::args().any(|a| a == "--version") {
        println!("potion-lsp {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    let (connection, io_threads) = Connection::stdio();
    let capabilities = ServerCapabilities {
        text_document_sync: Some(TextDocumentSyncCapability::Options(TextDocumentSyncOptions {
            open_close: Some(true),
            change: Some(TextDocumentSyncKind::FULL),
            // A save may change shared externs other files depend on.
            save: Some(TextDocumentSyncSaveOptions::Supported(true)),
            ..Default::default()
        })),
        document_formatting_provider: Some(OneOf::Left(true)),
        document_symbol_provider: Some(OneOf::Left(true)),
        // `.` asks for completions by itself (`App.`, `user.`): editors only
        // ask on their own while a word is being typed.
        completion_provider: Some(CompletionOptions { trigger_characters: Some(vec![".".into(), "#".into()]), ..Default::default() }),
        definition_provider: Some(OneOf::Left(true)),
        // Potion has no declarations apart from definitions: "Go to
        // Declaration" goes to the same place.
        declaration_provider: Some(DeclarationCapability::Simple(true)),
        // `function total(order: Order): float`: the return type the
        // compiler found, after `)`, where none is written.
        inlay_hint_provider: Some(OneOf::Left(true)),
        references_provider: Some(OneOf::Left(true)),
        document_highlight_provider: Some(OneOf::Left(true)),
        rename_provider: Some(OneOf::Left(true)),
        hover_provider: Some(HoverProviderCapability::Simple(true)),
        code_action_provider: Some(CodeActionProviderCapability::Simple(true)),
        ..Default::default()
    };
    let init = serde_json::json!({
        "capabilities": capabilities,
        "serverInfo": { "name": "potion-lsp", "version": env!("CARGO_PKG_VERSION") },
    });
    let (id, params) = connection.initialize_start()?;
    connection.initialize_finish(id, init)?;
    // Hear about potion.toml edits and .potion files changed outside the editor.
    let watch = RegistrationParams {
        registrations: vec![Registration {
            id: "potion-watch".into(),
            method: "workspace/didChangeWatchedFiles".into(),
            register_options: serde_json::to_value(DidChangeWatchedFilesRegistrationOptions {
                watchers: ["**/potion.toml", "**/*.potion", "**/*.json"]
                    .iter()
                    .map(|g| FileSystemWatcher { glob_pattern: GlobPattern::String(g.to_string()), kind: None })
                    .collect(),
            })
            .ok(),
        }],
    };
    connection.sender.send(Message::Request(Request::new(
        lsp_server::RequestId::from("potion-watch".to_string()),
        "client/registerCapability".into(),
        watch,
    )))?;

    // One Erlang process checks the regex literals of all documents.
    potion::regex::keep_running(std::time::Duration::from_secs(3));
    // Another runs the code that `@validates` and `@embed` need.
    potion::runner::keep_running();
    let mut docs: Docs = HashMap::new();
    // The schema files that the open files' queries are checked against.
    let mut schemas = schemas::Schemas::new(&params);
    for msg in &connection.receiver {
        match msg {
            Message::Request(req) => {
                if connection.handle_shutdown(&req)? {
                    break;
                }
                let mut resp = handle_with_parts(&docs, req);
                // A type of the lib that the program has a module named like.
                if let Some(result) = &mut resp.result {
                    plain_names(result);
                }
                connection.sender.send(Message::Response(resp))?;
            }
            Message::Notification(note)
                if note.method == DidSaveTextDocument::METHOD
                    || note.method == "workspace/didChangeWatchedFiles" =>
            {
                project::invalidate();
                // (potion.toml may name another schema now)
                watch_schemas(&connection, &mut schemas, &docs)?;
                for (uri, text) in &docs {
                    if let Ok(uri) = Uri::from_str(uri) {
                        publish(&connection, uri, Some(text))?;
                    }
                }
            }
            Message::Notification(note) => {
                let typed = note.method == DidChangeTextDocument::METHOD;
                if let Some((uri, text)) = handle_notification(&mut docs, note) {
                    set_open(&docs);
                    if !typed {
                        watch_schemas(&connection, &mut schemas, &docs)?;
                    }
                    // The other open parts of its partial declarations see
                    // the change too.
                    let path = uri_to_path(&uri);
                    publish(&connection, uri.clone(), text.as_deref())?;
                    if let Some(path) = path.filter(|p| potion::partial::group_on_disk(p).len() > 1 || text.as_deref().is_some_and(|t| t.contains("partial"))) {
                        for (other, t) in &docs {
                            let Ok(other) = Uri::from_str(other) else { continue };
                            let same = uri_to_path(&other).is_some_and(|o| o != path && potion::partial::same_group(&o, &path));
                            if same {
                                publish(&connection, other, Some(t))?;
                            }
                        }
                    }
                }
            }
            Message::Response(_) => {}
        }
    }
    potion::regex::stop();
    potion::runner::stop();
    // Close our channel ends so the writer thread can finish.
    drop(connection);
    io_threads.join()?;
    Ok(())
}

/// Has the editor watch the SQL schemas of the open files' projects.
fn watch_schemas(connection: &Connection, schemas: &mut schemas::Schemas, docs: &Docs) -> Result<(), Box<dyn Error + Sync + Send>> {
    let open: Vec<PathBuf> = docs.keys().filter_map(|u| uri_to_path(&Uri::from_str(u).ok()?)).collect();
    for request in schemas.update(&open) {
        connection.sender.send(request)?;
    }
    Ok(())
}

/// Returns the document to re-check (text `None` = closed, clear diagnostics).
fn handle_notification(docs: &mut Docs, note: Notification) -> Option<(Uri, Option<String>)> {
    match note.method.as_str() {
        DidOpenTextDocument::METHOD => {
            let p: DidOpenTextDocumentParams = serde_json::from_value(note.params).ok()?;
            docs.insert(p.text_document.uri.to_string(), p.text_document.text.clone());
            Some((p.text_document.uri, Some(p.text_document.text)))
        }
        DidChangeTextDocument::METHOD => {
            let p: DidChangeTextDocumentParams = serde_json::from_value(note.params).ok()?;
            let text = p.content_changes.into_iter().last()?.text;
            docs.insert(p.text_document.uri.to_string(), text.clone());
            Some((p.text_document.uri, Some(text)))
        }
        DidCloseTextDocument::METHOD => {
            let p: DidCloseTextDocumentParams = serde_json::from_value(note.params).ok()?;
            docs.remove(&p.text_document.uri.to_string());
            Some((p.text_document.uri, None))
        }
        _ => None,
    }
}

fn publish(
    conn: &Connection,
    uri: Uri,
    text: Option<&str>,
) -> Result<(), Box<dyn Error + Sync + Send>> {
    let path = uri_to_path(&uri);
    let mut diagnostics = text.map(|t| diagnostics_for(path.as_deref(), t)).unwrap_or_default();
    // An error of the test file next to this one (`bank.test.potion`), said
    // at this file's top by the compiler: shown in the test file instead
    // (its own check does that when it is open).
    if let Some(path) = path.as_deref().filter(|p| !potion::partial::is_test_file(p)) {
        for test in potion::partial::group_on_disk(path).into_iter().filter(|p| potion::partial::is_test_file(p)) {
            let Some(name) = test.file_name().map(|n| n.to_string_lossy().to_string()) else { continue };
            let mark = format!(" (in {name}:");
            let mut moved = Vec::new();
            diagnostics.retain(|d| {
                let Some(at) = d.message.rfind(&mark) else { return true };
                let place: Vec<usize> = d.message[at + mark.len()..].trim_end_matches(')').split(':').filter_map(|n| n.parse().ok()).collect();
                if let (Some(&line), Some(&col)) = (place.first(), place.get(1)) {
                    moved.push((d.message[..at].to_string(), line, col, d.severity));
                }
                false
            });
            let open = OPEN.with(|o| o.borrow().iter().any(|(p, _)| *p == test));
            if open {
                continue;
            }
            let Ok(test_text) = std::fs::read_to_string(&test) else { continue };
            let Some(test_uri) = path_to_uri(&test) else { continue };
            let moved: Vec<Diagnostic> = moved
                .into_iter()
                .map(|(message, line, col, severity)| Diagnostic {
                    range: span_range(&test_text, line, col),
                    severity,
                    source: Some("potion".into()),
                    message,
                    ..Default::default()
                })
                .collect();
            let params = PublishDiagnosticsParams { uri: test_uri, diagnostics: moved, version: None };
            conn.sender.send(Message::Notification(Notification::new(PublishDiagnostics::METHOD.to_string(), params)))?;
        }
    }
    let params = PublishDiagnosticsParams { uri, diagnostics, version: None };
    conn.sender.send(Message::Notification(Notification::new(
        PublishDiagnostics::METHOD.to_string(),
        params,
    )))?;
    Ok(())
}

/// Ends this file's text in a merged view (see [`with_parts`]).
const PARTS_MARK: &str = "// potion-lsp: the other parts of this file's partial declarations";

/// For a file with a `partial` declaration: its text, then the other files
/// of its group (open buffers as they are, else from disk), so that names
/// from the other parts resolve like this file's own. With the line where
/// each file starts, by URI (this file first, at 0).
fn with_parts(docs: &Docs, path: &Path, text: &str) -> Option<(String, Vec<(usize, String)>)> {
    if !text.contains("partial") {
        return None;
    }
    let tokens = potion_fmt::tokenize(text).ok()?;
    let partial = tokens.windows(2).any(|w| {
        w[0].text == "partial" && matches!(w[1].text.as_str(), "module" | "pure" | "struct" | "server")
    });
    if !partial {
        return None;
    }
    let name = path.file_name()?;
    let others: Vec<PathBuf> = potion::partial::group_on_disk(path).into_iter().filter(|p| p.file_name() != Some(name)).collect();
    if others.is_empty() {
        return None;
    }
    let mut merged = text.to_string();
    if !merged.ends_with('\n') {
        merged.push('\n');
    }
    merged.push_str(PARTS_MARK);
    merged.push('\n');
    let mut segs = vec![(0, path_to_uri(path)?.to_string())];
    for other in others {
        let Some(t) = file_text(docs, &other) else { continue };
        segs.push((merged.matches('\n').count(), path_to_uri(&other)?.to_string()));
        merged.push_str(&t);
        if !merged.ends_with('\n') {
            merged.push('\n');
        }
    }
    Some((merged, segs))
}

/// The file (index into `segs`) and line of `line` of a merged view.
fn part_line(segs: &[(usize, String)], line: u64) -> (usize, u64) {
    let i = segs.iter().rposition(|(start, _)| *start as u64 <= line).unwrap_or(0);
    (i, line - segs[i].0 as u64)
}

/// Moves the ranges of a response over a merged view to their own files.
/// Ranges without a file (highlights) in other parts are left out.
fn remap_parts(v: &mut serde_json::Value, segs: &[(usize, String)], main: &str) {
    use serde_json::Value;
    let line_of = |r: &Value| r.pointer("/start/line").and_then(Value::as_u64);
    let shift = |r: &mut Value, by: u64| {
        for end in ["start", "end"] {
            if let Some(l) = r.pointer_mut(&format!("/{end}/line")) {
                *l = Value::from(l.as_u64().unwrap_or(0).saturating_sub(by));
            }
        }
    };
    match v {
        Value::Object(o) => {
            if let (Some(uri), Some(range)) = (o.get("uri").and_then(Value::as_str).map(str::to_string), o.get("range")) {
                if uri == segs[0].1 {
                    let (i, _) = part_line(segs, line_of(range).unwrap_or(0));
                    if i > 0 {
                        shift(o.get_mut("range").unwrap(), segs[i].0 as u64);
                        o.insert("uri".into(), Value::from(segs[i].1.clone()));
                    }
                }
            }
            // A workspace edit: the edits of other parts go to their files.
            if let Some(Value::Object(changes)) = o.get_mut("changes") {
                if let Some(Value::Array(edits)) = changes.remove(&segs[0].1) {
                    for mut e in edits {
                        let (i, _) = part_line(segs, e.get("range").and_then(line_of).unwrap_or(0));
                        if let Some(r) = e.get_mut("range") {
                            shift(r, segs[i].0 as u64);
                        }
                        let list = changes.entry(segs[i].1.clone()).or_insert_with(|| Value::Array(Vec::new()));
                        if let Value::Array(l) = list {
                            l.push(e);
                        }
                    }
                }
            }
            for (k, x) in o.iter_mut() {
                if k != "changes" {
                    remap_parts(x, segs, main);
                }
            }
        }
        Value::Array(a) => {
            let first_other = segs.get(1).map(|s| s.0 as u64).unwrap_or(u64::MAX);
            a.retain(|x| {
                !(x.get("uri").is_none() && x.get("range").and_then(line_of).is_some_and(|l| l >= first_other))
            });
            for x in a.iter_mut() {
                remap_parts(x, segs, main);
            }
            // Locations: the main file's first.
            a.sort_by_key(|x| x.get("uri").and_then(Value::as_str) != Some(main));
        }
        _ => {}
    }
}

/// The text of an answer without the marks the compiler tells a lib module and
/// the program's own of the same name apart by.
fn plain_names(value: &mut serde_json::Value) {
    match value {
        serde_json::Value::String(s) if s.contains(potion::own::LIB_MARK) => *s = potion::own::shown(s),
        serde_json::Value::Array(items) => items.iter_mut().for_each(plain_names),
        serde_json::Value::Object(fields) => fields.values_mut().for_each(plain_names),
        _ => {}
    }
}

/// [`handle_request`], over a merged view of a `partial` declaration's
/// files for the requests that resolve names.
fn handle_with_parts(docs: &Docs, mut req: Request) -> Response {
    if req.method == "textDocument/declaration" {
        req.method = GotoDefinition::METHOD.into();
    }
    let merges = matches!(
        req.method.as_str(),
        Completion::METHOD | HoverRequest::METHOD | GotoDefinition::METHOD | References::METHOD | DocumentHighlightRequest::METHOD | Rename::METHOD
    );
    let uri = req.params.pointer("/textDocument/uri").and_then(|u| u.as_str()).map(str::to_string);
    if let (true, Some(uri)) = (merges, uri) {
        let path = Uri::from_str(&uri).ok().and_then(|u| uri_to_path(&u));
        if let (Some(path), Some(text)) = (path, docs.get(&uri)) {
            if let Some((merged, segs)) = with_parts(docs, &path, text) {
                let main = path_to_uri(&potion::partial::main_file(&path)).map(|u| u.to_string()).unwrap_or_default();
                let mut view = docs.clone();
                view.insert(uri, merged);
                let mut resp = handle_request(&view, req);
                if let Some(v) = resp.result.as_mut() {
                    remap_parts(v, &segs, &main);
                }
                return resp;
            }
        }
    }
    handle_request(docs, req)
}

fn handle_request(docs: &Docs, req: Request) -> Response {
    let id = req.id.clone();
    let result = match req.method.as_str() {
        CodeActionRequest::METHOD => serde_json::from_value::<CodeActionParams>(req.params).ok().map(|p| {
            let text = docs.get(&p.text_document.uri.to_string()).map(String::as_str).unwrap_or("");
            let mut actions = const_actions(text, &p.text_document.uri, &p.context.diagnostics);
            actions.extend(atom_actions(text, &p.text_document.uri, &p.context.diagnostics));
            serde_json::to_value(actions).unwrap()
        }),
        Formatting::METHOD => {
            serde_json::from_value::<DocumentFormattingParams>(req.params).ok().map(|p| {
                let edits = docs
                    .get(&p.text_document.uri.to_string())
                    .and_then(|text| format_edits(text));
                serde_json::to_value(edits).unwrap()
            })
        }
        InlayHintRequest::METHOD => {
            serde_json::from_value::<InlayHintParams>(req.params).ok().map(|p| {
                let text = docs.get(&p.text_document.uri.to_string()).map(String::as_str).unwrap_or("");
                let path = uri_to_path(&p.text_document.uri);
                serde_json::to_value(inlay_hints(path.as_deref(), text, p.range)).unwrap()
            })
        }
        DocumentSymbolRequest::METHOD => {
            serde_json::from_value::<DocumentSymbolParams>(req.params).ok().map(|p| {
                let syms = docs
                    .get(&p.text_document.uri.to_string())
                    .map(|t| document_symbols(t))
                    .unwrap_or_default();
                serde_json::to_value(DocumentSymbolResponse::Nested(syms)).unwrap()
            })
        }
        Completion::METHOD => {
            serde_json::from_value::<CompletionParams>(req.params).ok().map(|p| {
                let tdp = &p.text_document_position;
                let text = docs.get(&tdp.text_document.uri.to_string()).map(String::as_str).unwrap_or("");
                let here = uri_to_path(&tdp.text_document.uri);
                // Typed `.` with nothing known after it (`3.`): no keyword list.
                let after_dot = p.context.as_ref().and_then(|c| c.trigger_character.as_deref()) == Some(".");
                let items = sql_completions(docs, text, tdp)
                    .or_else(|| annotation_completions(text, here.as_deref(), tdp))
                    .or_else(|| annotation_parameter_completions(text, tdp))
                    .or_else(|| in_string_text(text, tdp).then(Vec::new))
                    .or_else(|| match_case_completions(text, here.as_deref(), tdp))
                    .or_else(|| spread_completions(text, here.as_deref(), tdp))
                    .or_else(|| keyword_completions(text, here.as_deref(), tdp))
                    .or_else(|| namespace_completions(text, tdp, here.as_deref()))
                    .or_else(|| {
                        // (in a pure function: fields, and only pure functions)
                        dot_completions(text, here.as_deref(), tdp).map(|mut items| {
                            if in_pure_function(text, tdp.position) {
                                items.retain(|i| !matches!(i.kind, Some(CompletionItemKind::FUNCTION | CompletionItemKind::METHOD)) || callable_from_pure(i.detail.as_deref()));
                            }
                            items
                        })
                    })
                    .or_else(|| remote_completions(text, tdp).map(|items| if in_pure_function(text, tdp.position) { pure_remote_items(text, tdp, items) } else { items }))
                    .or_else(|| after_dot.then(Vec::new))
                    // `#`: the atoms this file uses
                    .or_else(|| file_atom_items(text, tdp))
                    .unwrap_or_else(|| {
                    let mut items = named_argument_completions(docs, tdp);
                    items.extend(local_completions(text, here.as_deref(), tdp.position));
                    items.extend(missing_interface_functions(text, here.as_deref(), tdp));
                    items.extend(bound_completions(text, tdp));
                    items.extend(provide_completions(text, tdp));
                    items.extend(ctor_completions(text, here.as_deref(), tdp).unwrap_or_default());
                    items.extend(completions(text));
                    extern_body_completions(text, tdp.position, &mut items);
                    // `sql"..."` and `html"..."` (not in a pure function, where
                    // a `Sql` or a `Html` cannot be made).
                    if !in_pure_function(text, tdp.position) {
                        items.push(CompletionItem {
                            label: "sql\"...\"".into(),
                            kind: Some(CompletionItemKind::SNIPPET),
                            detail: Some("a SQL query: Sql, its ${...} values sent as parameters".into()),
                            filter_text: Some("sql".into()),
                            insert_text: Some("sql\"$0\"".into()),
                            insert_text_format: Some(InsertTextFormat::SNIPPET),
                            ..Default::default()
                        });
                        items.push(CompletionItem {
                            label: "html\"...\"".into(),
                            kind: Some(CompletionItemKind::SNIPPET),
                            detail: Some("HTML: Html, its tags checked and its ${...} values escaped".into()),
                            filter_text: Some("html".into()),
                            insert_text: Some("html\"$0\"".into()),
                            insert_text_format: Some(InsertTextFormat::SNIPPET),
                            ..Default::default()
                        });
                    }
                    // In a pure function: only the functions that work there.
                    if in_pure_function(text, tdp.position) {
                        items.retain(|i| !matches!(i.kind, Some(CompletionItemKind::FUNCTION | CompletionItemKind::METHOD)) || callable_from_pure(i.detail.as_deref()));
                        // not a lib module with nothing to use there (`IO`)
                        items.retain(|i| {
                            let lib_module = i.kind == Some(CompletionItemKind::MODULE) && i.detail.as_deref().is_some_and(|d| d.starts_with("lib/"));
                            !lib_module
                                || lib_file(&i.label).and_then(|f| module_exports(&f)).is_none_or(|exports| {
                                    exports.iter().any(|e| !matches!(e.kind, Some(CompletionItemKind::FUNCTION | CompletionItemKind::METHOD)) || callable_from_pure(e.detail.as_deref()))
                                })
                        });
                    }
                    // `Down`, a type and a pattern of one name: the type where a
                    // type is written, else the pattern.
                    {
                        let line = text.lines().nth(tdp.position.line as usize).unwrap_or("");
                        let before: String = line.chars().take(tdp.position.character as usize).collect();
                        let before = before.trim_end_matches(|c: char| c.is_alphanumeric() || c == '_').trim_end();
                        let type_place = before.ends_with([':', '<', '|']) || before.ends_with("receives");
                        let both: Vec<String> = items
                            .iter()
                            .filter(|i| i.kind == Some(CompletionItemKind::CONSTRUCTOR))
                            .filter(|p| items.iter().any(|t| t.label == p.label && t.kind == Some(CompletionItemKind::TYPE_PARAMETER)))
                            .map(|p| p.label.clone())
                            .collect();
                        let drop = if type_place { CompletionItemKind::CONSTRUCTOR } else { CompletionItemKind::TYPE_PARAMETER };
                        items.retain(|i| !(both.contains(&i.label) && i.kind == Some(drop)));
                    }
                    if let Some(here) = &here {
                        items.extend(module_completions(text, here));
                    }
                    // Shared extern modules of the project, callable as `name.f(...)`.
                    if let Some(here) = uri_to_path(&tdp.text_document.uri) {
                        let shared = project::shared(&here, text);
                        // and their `export struct`s, named bare (`Day`)
                        for (name, (st, _)) in &shared.structs {
                            if !items.iter().any(|i| &i.label == name) {
                                let fields: Vec<String> = st.fields.iter().map(|f| format!("{}: {}", f.name, type_name(&f.ty))).collect();
                                items.push(CompletionItem {
                                    label: name.clone(),
                                    kind: Some(CompletionItemKind::STRUCT),
                                    detail: Some(format!("struct ({})", fields.join(", "))),
                                    ..Default::default()
                                });
                            }
                        }
                        for (name, sm) in shared.modules {
                            if !items.iter().any(|i| i.label == name) {
                                items.push(CompletionItem {
                                    label: name,
                                    kind: Some(CompletionItemKind::MODULE),
                                    detail: Some(format!("extern {}", sm.beam)),
                                    ..Default::default()
                                });
                            }
                        }
                    }
                    items
                });
                // Typed clauses are one name: offered once. (Functions of
                // one name with other numbers of parameters each.)
                let mut seen = std::collections::HashSet::new();
                let mut items = items;
                items.retain(|i| !i.label.contains('@') && seen.insert((i.label.clone(), format!("{:?}", i.kind), detail_params(i.detail.as_deref().unwrap_or("")))));
                serde_json::to_value(CompletionResponse::Array(items)).unwrap()
            })
        }
        HoverRequest::METHOD => serde_json::from_value::<HoverParams>(req.params).ok().map(|p| {
            let tdp = p.text_document_position_params;
            if let Some(param) = named_argument(docs, &tdp) {
                let value = format!("```potion\n{}\n```\nparameter of `{}`", param.text, param.function);
                return serde_json::to_value(Hover { contents: HoverContents::Markup(MarkupContent { kind: MarkupKind::Markdown, value }), range: None }).unwrap();
            }
            let text = docs.get(&tdp.text_document.uri.to_string()).map(String::as_str).unwrap_or("");
            let path = uri_to_path(&tdp.text_document.uri);
            let line0 = tdp.position.line as usize;
            let col = utf16_to_char_col(text.lines().nth(line0).unwrap_or(""), tdp.position.character as usize);
            serde_json::to_value(hover(docs, path.as_deref(), text, line0, col)).unwrap()
        }),
        GotoDefinition::METHOD => {
            serde_json::from_value::<GotoDefinitionParams>(req.params).ok().map(|p| {
                let tdp = p.text_document_position_params;
                // `r"\d+"`: the sigil's declaration in Core.
                let sigil = docs.get(&tdp.text_document.uri.to_string()).and_then(|text| {
                    let line0 = tdp.position.line as usize;
                    let col = utf16_to_char_col(text.lines().nth(line0).unwrap_or(""), tdp.position.character as usize);
                    let (path, text, tok) = sigil_declaration(&sigil_at(text, line0, col)?)?;
                    Some(Location { uri: path_to_uri(&path)?, range: token_range(&text, &tok) })
                });
                if let Some(loc) = sigil {
                    return serde_json::to_value(GotoDefinitionResponse::Scalar(loc)).unwrap();
                }
                // In `sql"..."`: a table, a column, a function, an alias.
                if let Some(loc) = sql_definition(docs, &tdp) {
                    return serde_json::to_value(GotoDefinitionResponse::Scalar(loc)).unwrap();
                }
                // `App.Db.all(...)`: the lib's `SqlDatabase`, which gives
                // the call (`transaction` goes to the server's own).
                if let Some(loc) = database_definition(docs, &tdp) {
                    return serde_json::to_value(GotoDefinitionResponse::Scalar(loc)).unwrap();
                }
                // `greet(greeting: "Hi")`: the parameter.
                if let Some(param) = named_argument(docs, &tdp) {
                    return serde_json::to_value(GotoDefinitionResponse::Scalar(param.location)).unwrap();
                }
                if let Some(mut locs) = remote_definition(docs, &tdp) {
                    // A partial declaration: all its parts, the main file's first.
                    let main = uri_to_path(&locs[0].uri).map(|p| potion::partial::main_file(&p)).and_then(|p| path_to_uri(&p));
                    locs.sort_by_key(|l| Some(&l.uri) != main.as_ref());
                    return serde_json::to_value(if locs.len() == 1 {
                        GotoDefinitionResponse::Scalar(locs.remove(0))
                    } else {
                        GotoDefinitionResponse::Array(locs)
                    })
                    .unwrap();
                }
                let loc = with_symbol(docs, &tdp, |r, text, sym| {
                    let uri = tdp.text_document.uri.clone();
                    // A partial declaration (a merged view): all its parts,
                    // moved to their files by `remap_parts`.
                    let all = partial_decls(r, r.symbols[sym].def);
                    if !all.is_empty() {
                        let locs = all.into_iter().map(|t| Location { uri: uri.clone(), range: token_range(text, &r.tokens[t]) }).collect();
                        return Some(GotoDefinitionResponse::Array(locs));
                    }
                    // A call to typed clauses: the definition it takes.
                    let line0 = tdp.position.line as usize;
                    let col = utf16_to_char_col(text.lines().nth(line0).unwrap_or(""), tdp.position.character as usize);
                    let path = uri_to_path(&tdp.text_document.uri);
                    // (on one of several definitions of a name: itself)
                    let own = r.token_at(line0, col).filter(|&k| k > 0 && r.symbols[sym].kind == resolve::SymKind::Function && matches!(r.tokens[k - 1].text.as_str(), "function" | "call" | "cast"));
                    let defs = own.map(|k| vec![k]).or_else(|| r.token_at(line0, col).and_then(|k| chosen_clauses(path.as_deref(), text, r, k))).unwrap_or(vec![r.symbols[sym].def]);
                    if defs.len() > 1 {
                        return Some(GotoDefinitionResponse::Array(defs.iter().map(|&d| Location { uri: uri.clone(), range: token_range(text, &r.tokens[d]) }).collect()));
                    }
                    Some(GotoDefinitionResponse::Scalar(Location { uri, range: token_range(text, &r.tokens[defs[0]]) }))
                });
                serde_json::to_value(loc).unwrap()
            })
        }
        References::METHOD => serde_json::from_value::<ReferenceParams>(req.params).ok().map(|p| {
            let tdp = p.text_document_position;
            // From a declaration's own name (Zed's Cmd+B there): only the
            // other places, whatever `include_declaration` says.
            let on_decl = with_symbol(docs, &tdp, |r, text, sym| {
                let line0 = tdp.position.line as usize;
                let col = utf16_to_char_col(text.lines().nth(line0).unwrap_or(""), tdp.position.character as usize);
                let k = r.token_at(line0, col)?;
                // (one of several definitions of a name too)
                let decl = k > 0 && r.symbols[sym].kind == resolve::SymKind::Function && matches!(r.tokens[k - 1].text.as_str(), "function" | "call" | "cast");
                (decl || r.symbols[sym].def == k || !partial_decls(r, r.symbols[sym].def).is_empty() && partial_decls(r, r.symbols[sym].def).contains(&k)).then_some(())
            })
            .is_some();
            let include_decl = p.context.include_declaration && !on_decl;
            if let (Some(key), Some(here)) = (project_key(docs, &tdp), uri_to_path(&tdp.text_document.uri)) {
                let mut locs = Vec::new();
                let arity = arity_at(docs, &tdp);
                for (path, text, r, toks) in project_occurrences(docs, &here, &key) {
                    let Some(uri) = path_to_uri(&path) else { continue };
                    let toks = same_arity(&path, &text, &r, toks, arity.as_ref());
                    for t in toks {
                        let is_decl = r.refs.get(&t).is_some_and(|&s| r.symbols[s].def == t);
                        if include_decl || !is_decl {
                            locs.push(Location { uri: uri.clone(), range: token_range(&text, &r.tokens[t]) });
                        }
                    }
                }
                return serde_json::to_value(locs).unwrap();
            }
            let locs = with_symbol(docs, &tdp, |r, text, sym| {
                let def = r.symbols[sym].def;
                Some(
                    r.occurrences(sym)
                        .into_iter()
                        .filter(|&t| include_decl || t != def)
                        .map(|t| Location {
                            uri: tdp.text_document.uri.clone(),
                            range: token_range(text, &r.tokens[t]),
                        })
                        .collect::<Vec<_>>(),
                )
            });
            serde_json::to_value(locs).unwrap()
        }),
        DocumentHighlightRequest::METHOD => {
            serde_json::from_value::<DocumentHighlightParams>(req.params).ok().map(|p| {
                let tdp = p.text_document_position_params;
                let hl = with_symbol(docs, &tdp, |r, text, sym| {
                    let def = r.symbols[sym].def;
                    Some(
                        r.occurrences(sym)
                            .into_iter()
                            .map(|t| DocumentHighlight {
                                range: token_range(text, &r.tokens[t]),
                                kind: Some(if t == def {
                                    DocumentHighlightKind::WRITE
                                } else {
                                    DocumentHighlightKind::READ
                                }),
                            })
                            .collect::<Vec<_>>(),
                    )
                });
                serde_json::to_value(hl).unwrap()
            })
        }
        Rename::METHOD => serde_json::from_value::<RenameParams>(req.params).ok().map(|p| {
            let tdp = p.text_document_position;
            let new_name = p.new_name;
            let valid = new_name.chars().next().is_some_and(|c| c.is_alphabetic() || c == '_')
                && new_name.chars().all(|c| c.is_alphanumeric() || c == '_');
            if !valid {
                return serde_json::Value::Null;
            }
            // A `use ... as` name: only it, in this file (what it stands for
            // keeps its name). Its case says what it names.
            if let Some(edits) = alias_rename(docs, &tdp, &new_name) {
                if edits.is_empty() {
                    return serde_json::Value::Null;
                }
                #[allow(clippy::mutable_key_type)]
                let changes = HashMap::from([(tdp.text_document.uri.clone(), edits)]);
                return serde_json::to_value(WorkspaceEdit { changes: Some(changes), ..Default::default() }).unwrap();
            }
            if let (Some(key), Some(here)) = (project_key(docs, &tdp), uri_to_path(&tdp.text_document.uri)) {
                let is_extern = docs.get(&tdp.text_document.uri.to_string()).is_some_and(|text| {
                    resolve::resolve(text).is_some_and(|r| r.is_local_extern(&key))
                        || project::shared(&here, text).modules.contains_key(&key.0)
                });
                // Outside a potion.toml project a module is found by its file
                // name, so renaming it would break the lookup. Extern names
                // are the real Erlang names: they get an `as` alias instead.
                if !is_extern && key.1.is_none() && !project::by_content(&here) {
                    return serde_json::Value::Null;
                }
                #[allow(clippy::mutable_key_type)]
                let mut changes: HashMap<Uri, Vec<TextEdit>> = HashMap::new();
                let arity = arity_at(docs, &tdp);
                for (path, text, r, toks) in project_occurrences(docs, &here, &key) {
                    let Some(uri) = path_to_uri(&path) else { continue };
                    let edits = same_arity(&path, &text, &r, toks, arity.as_ref())
                        .into_iter()
                        // `use Json.decode as read;`: `read` stays.
                        .filter(|t| !r.aliased.contains(t))
                        .map(|t| {
                            let range = token_range(&text, &r.tokens[t]);
                            if is_unaliased_extern_header(&r, t) {
                                TextEdit { range: Range::new(range.end, range.end), new_text: format!(" as {new_name}") }
                            } else {
                                TextEdit { range, new_text: new_name.clone() }
                            }
                        })
                        .collect();
                    changes.insert(uri, edits);
                }
                return serde_json::to_value(WorkspaceEdit { changes: Some(changes), ..Default::default() }).unwrap();
            }
            let edit = with_symbol(docs, &tdp, |r, text, sym| {
                let def = r.symbols[sym].def;
                let unaliased_extern = is_unaliased_extern_header(r, def);
                let edits: Vec<TextEdit> = r
                    .occurrences(sym)
                    .into_iter()
                    .map(|t| {
                        let range = token_range(text, &r.tokens[t]);
                        if t == def && unaliased_extern {
                            TextEdit { range: Range::new(range.end, range.end), new_text: format!(" as {new_name}") }
                        } else if r.shorthand.contains(&t) {
                            // `{tea}` -> `{tea: new}`: the key stays.
                            TextEdit { range, new_text: format!("{}: {new_name}", r.tokens[t].text) }
                        } else {
                            TextEdit { range, new_text: new_name.clone() }
                        }
                    })
                    .collect();
                #[allow(clippy::mutable_key_type)]
                let changes = HashMap::from([(tdp.text_document.uri.clone(), edits)]);
                Some(WorkspaceEdit { changes: Some(changes), ..Default::default() })
            });
            serde_json::to_value(edit).unwrap()
        }),
        _ => {
            return Response::new_err(
                id,
                lsp_server::ErrorCode::MethodNotFound as i32,
                format!("unsupported request: {}", req.method),
            )
        }
    };
    match result {
        Some(v) => Response::new_ok(id, v),
        None => Response::new_err(id, lsp_server::ErrorCode::InvalidParams as i32, "bad params".into()),
    }
}

// ---------- navigation ----------

/// Resolves `text` (the file at `path`) with module references turned into
/// full names, using the modules of its project.
/// Resolves `text`, with struct members (`ada.age`, `ada.birthday()`)
/// linked through the types the compiler gives the variables.
fn resolve_typed(path: Option<&Path>, text: &str) -> Option<resolve::Resolved> {
    let mut r = resolve::resolve(text)?;
    let sup_paths = link_supervisor_paths(path, &mut r);
    // Only files that may touch a struct need the type checker.
    let capitalized_call = r.tokens.windows(2).any(|w| {
        w[0].kind == potion_fmt::Kind::Word && w[0].text.starts_with(|c: char| c.is_ascii_uppercase()) && w[1].text == "("
    });
    let capitalized_type = r.remote.values().any(|(_, f)| f.is_none());
    // (`later.year` with `later` an extern struct of another file)
    let shared_structs = || path.is_some_and(|p| !project::shared(p, text).structs.is_empty());
    if r.structs.is_empty() && !capitalized_call && !capitalized_type && !sup_paths && !shared_structs() {
        fix_function_values(path, text, &mut r);
        return Some(r);
    }
    let (_, bindings) = potion::typecheck::with_binding_types(|| check(path, text));
    let types: Vec<Option<String>> = (0..r.symbols.len())
        .map(|s| {
            // `s: T` in an interface: the interface (the compiler sees each
            // struct's copy of a default body).
            let def = r.symbols[s].def;
            if matches!(r.symbols[s].kind, resolve::SymKind::Parameter) && r.tokens.get(def + 1).is_some_and(|c| c.text == ":") {
                if let Some(i) = r.interface_self(def + 2) {
                    return Some(i);
                }
            }
            match binding_type(&r, &bindings, s)? {
                // `m: T` with `<T: Money>`
                potion::ast::Type::Var(t) => r.bound_interfaces(t, def).or_else(|| struct_type_name(&potion::ast::Type::Var(t.clone()))),
                ty => struct_type_name(ty),
            }
        })
        .collect();
    // The struct a function of another file's struct returns.
    let ret_cache = std::cell::RefCell::new(HashMap::<(String, String), Option<String>>::new());
    let ret = |st: &str, f: &str| -> Option<String> {
        let key = (st.to_string(), f.to_string());
        if let Some(v) = ret_cache.borrow().get(&key) {
            return v.clone();
        }
        let v = other_struct_return(path, &r, st, f);
        ret_cache.borrow_mut().insert(key, v.clone());
        v
    };
    let mut linked = r.clone();
    linked.other_interfaces = other_interfaces(path, &r);
    linked.link_members(&|s| types.get(s).cloned().flatten(), &ret);
    linked.link_bounded_calls();
    linked.reassign_arities();
    fix_function_values(path, text, &mut linked);
    Some(linked)
}

/// A function of [`resolve::Resolved::arity_groups`] used as a value
/// (`List.map(xs, factorial)`): the one the type checker took, by the
/// function type expected there.
fn fix_function_values(path: Option<&Path>, text: &str, r: &mut resolve::Resolved) {
    if r.arity_groups.is_empty() {
        return;
    }
    let values: Vec<usize> = r
        .refs
        .iter()
        .filter(|&(&t, &s)| r.arity_group_of(s).is_some() && r.passed_arguments(t).is_none() && !matches!(r.tokens.get(t.wrapping_sub(1)).map(|t| t.text.as_str()), Some("function" | "call" | "cast" | "as")))
        .map(|(&t, _)| t)
        .collect();
    if values.is_empty() {
        return;
    }
    let Ok(module) = checked_module(path, text) else { return };
    let uses = arity_uses(&module);
    for t in values {
        let tok = &r.tokens[t];
        let Some(u) = uses.iter().find(|u| u.file == 0 && (u.line, u.col) == (tok.line, tok.col + 1) && u.name == tok.text) else { continue };
        let Some(groups) = r.arity_group_of(r.refs[&t]) else { continue };
        if let Some(&(_, _, g)) = groups.iter().find(|g| g.1 == u.most) {
            r.refs.insert(t, g);
        }
    }
}

/// The struct a value of type `ty` has: `User`, or the server of a
/// `server<Cache>`.
fn struct_type_name(ty: &potion::ast::Type) -> Option<String> {
    match ty {
        potion::ast::Type::Struct(full, _) => Some(full.clone()),
        // `m: Money`: the interface's functions
        potion::ast::Type::Interface(name, _) => Some(name.clone()),
        potion::ast::Type::Server(inner) => struct_type_name(inner),
        // `type Node = Branch`, recursive: what it stands for.
        potion::ast::Type::Rec(..) => match ty.unfold_known()? {
            potion::ast::Type::Rec(..) => None,
            t => struct_type_name(&t),
        },
        _ => None,
    }
}

/// `App.PaymentsEu.Ledger` with `App` a supervisor of another file: `App`
/// is `(App, None)`, each entry `(App, Some("PaymentsEu.Ledger"))`, and what
/// follows the server is left to `link_members`. Whether any was found.
fn link_supervisor_paths(path: Option<&Path>, r: &mut resolve::Resolved) -> bool {
    let txt = |r: &resolve::Resolved, i: usize| r.tokens.get(i).map(|t| t.text.clone()).unwrap_or_default();
    let mut cache: HashMap<String, Option<resolve::Resolved>> = HashMap::new();
    let mut found = false;
    let mut k = 0;
    while k < r.tokens.len() {
        let t = txt(r, k);
        let starts = t.starts_with(|c: char| c.is_ascii_uppercase())
            && txt(r, k + 1) == "."
            && (k == 0 || txt(r, k - 1) != ".")
            && !r.refs.contains_key(&k)
            && r.tokens[k].kind == potion_fmt::Kind::Word;
        if !starts {
            k += 1;
            continue;
        }
        let tr = cache
            .entry(t.clone())
            .or_insert_with(|| struct_file(path, r, &t).map(|(_, tr)| tr).filter(|tr| tr.local_struct(&t).is_some_and(|sd| sd.kind == resolve::DeclKind::Supervisor)))
            .clone();
        let Some(tr) = tr else {
            k += 1;
            continue;
        };
        // `App.on(node).Orders`: the path after the call.
        let on = resolve::on_node_path(&r.tokens, k);
        let segs = on.clone().unwrap_or_else(|| {
            let mut segs = Vec::new();
            let mut p = k;
            while txt(r, p + 1) == "." && r.tokens.get(p + 2).is_some_and(|n| n.kind == potion_fmt::Kind::Word) {
                p += 2;
                segs.push(p);
            }
            segs
        });
        let names: Vec<String> = segs.iter().map(|&s| txt(r, s)).collect();
        let refs: Vec<&str> = names.iter().map(String::as_str).collect();
        let path_syms = resolve::supervisor_path(&tr.structs, &t, &refs);
        for &s in segs.iter().chain(std::iter::once(&k)) {
            r.remote.remove(&s);
        }
        r.remote.insert(k, (t.clone(), None));
        for n in 0..path_syms.len() {
            r.remote.insert(segs[n], (t.clone(), Some(names[..=n].join("."))));
        }
        found = true;
        // (after `.on(`, the node's tokens are looked at too)
        k = if on.is_some() { k + 1 } else { segs.last().copied().unwrap_or(k) + 1 };
    }
    found
}

/// The compiler's type for variable or parameter symbol `sym`.
/// A call to typed clauses (`double(1.5)` with `double(n: int)` and
/// `double(x: float)`), or such a function as a value: the name tokens of
/// the definitions the compiler took (several for a union argument);
/// `None` when it is not one.
fn chosen_clauses(path: Option<&Path>, text: &str, r: &resolve::Resolved, tok: usize) -> Option<Vec<usize>> {
    let t = |k: usize| r.tokens.get(k).map(|t| t.text.as_str()).unwrap_or("");
    let sym = *r.refs.get(&tok)?;
    if r.symbols[sym].kind != resolve::SymKind::Function || matches!(t(tok.wrapping_sub(1)), "function" | "call" | "cast") {
        return None;
    }
    // The typed definitions, in written order: a name, `(n: T, ...)` and a
    // body (not a signature's `;`).
    let defs: Vec<usize> = (1..r.tokens.len())
        .filter(|&k| r.refs.get(&k) == Some(&sym) && matches!(t(k - 1), "function" | "call" | "cast") && t(k + 1) == "(" && t(k + 3) == ":")
        .filter(|&k| {
            let mut d = 0i32;
            let mut e = k + 1;
            while e < r.tokens.len() {
                match t(e) {
                    "(" | "[" | "<" => d += 1,
                    ")" | "]" | ">" => d -= 1,
                    "{" | "->" | ";" if d == 0 => break,
                    _ => {}
                }
                e += 1;
            }
            t(e) != ";"
        })
        .collect();
    if defs.len() < 2 {
        return None;
    }
    // Where the compiler puts the call: its first token (`Shapes.double`).
    let mut start = tok;
    while start >= 2 && t(start - 1) == "." && r.tokens[start - 2].kind == potion_fmt::Kind::Word {
        start -= 2;
    }
    let (_, picks) = potion::typecheck::with_clause_picks(|| check(path, text));
    let at = |k: usize| (r.tokens[k].line, r.tokens[k].col + 1);
    let pick = picks.iter().find(|p| (p.span.line, p.span.col) == at(start) || (p.span.line, p.span.col) == at(tok))?;
    let chosen: Vec<usize> = pick.clauses.iter().filter_map(|&i| defs.get(i).copied()).collect();
    (!chosen.is_empty()).then_some(chosen)
}

/// A use of a function of several of one name (docs/language.md,
/// "Functions of one name"), as the compiler picked it: where it is, its
/// name, and the most arguments the one it took has.
#[derive(Debug, Clone, PartialEq)]
struct ArityUse {
    line: usize,
    col: usize,
    file: u32,
    name: String,
    most: usize,
}

/// Every [`ArityUse`] in the checked module: the type checker names each
/// call (and function value) by the function it takes.
fn arity_uses(module: &potion::ast::Module) -> Vec<ArityUse> {
    use potion::ast::{Expr, ExprKind, Stmt};
    fn note(out: &mut Vec<ArityUse>, e: &Expr, name: &str) {
        if let Some((plain, most)) = name.split_once(potion::arity::MARK) {
            if let Ok(most) = most.parse() {
                out.push(ArityUse { line: e.span.line, col: e.span.col, file: e.span.file, name: plain.to_string(), most });
            }
        }
    }
    fn expr(e: &Expr, out: &mut Vec<ArityUse>) {
        match &e.kind {
            ExprKind::Var(n) | ExprKind::Call(n, _) | ExprKind::RemoteCall(_, n, _) | ExprKind::FnRef(_, n) | ExprKind::MethodCall(_, n, _) | ExprKind::ServerCall(_, _, n, _, _) => note(out, e, n),
            ExprKind::ExternCall(c) => note(out, e, &c.function),
            _ => {}
        }
        for c in e.children() {
            expr(c, out);
        }
    }
    fn stmts(body: &[Stmt], out: &mut Vec<ArityUse>) {
        for s in body {
            for e in s.exprs() {
                expr(e, out);
            }
            // (its own blocks and those of the expressions in it)
            for b in s.blocks() {
                stmts(b, out);
            }
        }
    }
    fn module_uses(m: &potion::ast::Module, out: &mut Vec<ArityUse>) {
        for f in &m.functions {
            stmts(&f.body, out);
            for p in &f.params {
                if let Some(d) = &p.default {
                    expr(d, out);
                }
            }
        }
        for s in &m.structs {
            module_uses(s, out);
        }
    }
    let mut out = Vec::new();
    module_uses(module, &mut out);
    out.sort_by_key(|u| (u.file, u.line, u.col));
    out.dedup();
    out
}

/// Functions whose return type is left out, as the compiler found it: the
/// token of each one's name, the `)` closing its parameters, and the type.
/// (`void` is left out: nothing to show.)
fn found_returns(path: Option<&Path>, text: &str, tokens: &[potion_fmt::Token]) -> Vec<(usize, usize, String)> {
    fn walk(m: &potion::ast::Module, out: &mut Vec<(usize, String, String)>) {
        for f in &m.functions {
            // (typed clauses: each definition, `twice@1@2`, not all of them)
            if f.found && f.ret != potion::ast::Type::Void && f.span.file == 0 && f.clauses != potion::ast::Clauses::Typed {
                let name = potion::arity::plain(&f.name);
                let name = name.split('@').next().unwrap_or_default().to_string();
                out.push((f.span.line, name, type_name(&f.ret)));
            }
        }
        for s in &m.structs {
            walk(s, out);
        }
    }
    // Every function of the file is written with its type, or none is left out.
    if !tokens.windows(2).any(|w| w[0].text == ")" && matches!(w[1].text.as_str(), "->" | "{" | "receives")) {
        return Vec::new();
    }
    let Ok(module) = checked_module(path, text) else { return Vec::new() };
    let mut found = Vec::new();
    walk(&module, &mut found);
    let mut out = Vec::new();
    for (line, name, ty) in found {
        let Some(k) = (1..tokens.len()).find(|&k| {
            tokens[k].line >= line && tokens[k].text == name && matches!(tokens[k - 1].text.as_str(), "function" | "call" | "cast")
        }) else {
            continue;
        };
        // past `<T>` to the parameters
        let mut open = k + 1;
        if tokens.get(open).is_some_and(|t| t.text == "<") {
            let mut d = 0i32;
            while open < tokens.len() {
                match tokens[open].text.as_str() {
                    "<" => d += 1,
                    ">" => d -= 1,
                    ">>" => d -= 2,
                    _ => {}
                }
                open += 1;
                if d <= 0 {
                    break;
                }
            }
        }
        if tokens.get(open).is_none_or(|t| t.text != "(") {
            continue;
        }
        let close = resolve::matching_close(tokens, open);
        if close < tokens.len() && !out.iter().any(|(n, _, _)| *n == k) {
            out.push((k, close, ty));
        }
    }
    out
}

/// The return types found for functions that leave them out, in `range`:
/// `: float` after the `)` of `function total(order: Order)`.
fn inlay_hints(path: Option<&Path>, text: &str, range: Range) -> Vec<InlayHint> {
    let Ok(tokens) = potion_fmt::tokenize(text) else { return Vec::new() };
    let mut out = Vec::new();
    for (_, close, ty) in found_returns(path, text, &tokens) {
        let end = token_range(text, &tokens[close]).end;
        if end.line < range.start.line || end.line > range.end.line {
            continue;
        }
        out.push(InlayHint {
            position: end,
            label: InlayHintLabel::String(format!(": {ty}")),
            kind: Some(InlayHintKind::TYPE),
            text_edits: Some(vec![TextEdit { range: Range::new(end, end), new_text: format!(": {ty}") }]),
            tooltip: Some(InlayHintTooltip::String("The return type the compiler found".into())),
            padding_left: None,
            padding_right: None,
            data: None,
        });
    }
    out
}

/// `export function total(order: Order)` → `export function total(order:
/// Order): float`, for a function whose return type was found.
fn with_found_return(shown: String, path: Option<&Path>, text: &str, r: &resolve::Resolved, def: usize) -> String {
    let Some((_, _, ty)) = found_returns(path, text, &r.tokens).into_iter().find(|(k, _, _)| *k == def) else {
        return shown;
    };
    let (first, rest) = shown.split_once('\n').map(|(a, b)| (a.to_string(), Some(b.to_string()))).unwrap_or((shown.clone(), None));
    let at = match first.find(" receives ") {
        Some(at) => at,
        None if first.ends_with(')') => first.len(),
        None => return shown,
    };
    let mut first = first;
    first.insert_str(at, &format!(": {ty}"));
    match rest {
        Some(rest) => format!("{first}\n{rest}"),
        None => first,
    }
}

fn binding_type<'a>(
    r: &resolve::Resolved,
    bindings: &'a [potion::typecheck::BindingType],
    sym_id: usize,
) -> Option<&'a potion::ast::Type> {
    let sym = &r.symbols[sym_id];
    if !matches!(sym.kind, resolve::SymKind::Variable | resolve::SymKind::Parameter) {
        return None;
    }
    let def = &r.tokens[sym.def];
    let at = |line: usize, col0: usize| (line, col0 + 1);
    let name_at = at(def.line, def.col);
    // A plain `let x` (or `const x`) is recorded at its `let`.
    let let_at = (sym.def > 0 && matches!(r.tokens[sym.def - 1].text.as_str(), "let" | "const"))
        .then(|| at(r.tokens[sym.def - 1].line, r.tokens[sym.def - 1].col));
    bindings
        .iter()
        .rev()
        // (a signature's parameters are `arg@1`, `arg@2` to the compiler)
        .find(|b| (b.name == sym.name || b.name.starts_with("arg@")) && (Some((b.span.line, b.span.col)) == let_at || (b.span.line, b.span.col) == name_at))
        .map(|b| &b.ty)
}

/// The struct that member `f` of struct `st` (of another file) gives: what
/// a function returns, a field's type, a supervisor child's server.
fn other_struct_return(path: Option<&Path>, r: &resolve::Resolved, st: &str, f: &str) -> Option<String> {
    let Some((_, tr)) = struct_file(path, r, st) else {
        // `Links.parse(text)`: a function of another module.
        let here = path?;
        let modules = project::modules(here);
        let full = r.qualify_name(st, &|m| modules.iter().any(|(n, _)| n == m));
        let text = file_text_plain(&project::module_file(here, &full)?)?;
        let tr = resolve::resolve(&text)?;
        let def = tr.symbols[*tr.functions.get(f)?].def;
        let name = tr.return_type_of(def)?;
        // (a struct of that file by its full name; an extern one as is)
        return Some(tr.struct_full(&name).filter(|_| tr.extern_struct_module(&name).is_none()).unwrap_or(name));
    };
    let id = tr.member(st.rsplit('.').next().unwrap_or(st), f)?;
    tr.member_type(id)
}

/// The text and resolution of the file declaring struct `name` (as written
/// in `r`'s file, or full), in the project of `path`.
/// The interfaces of other files that this file's structs implement, with
/// their functions.
fn other_interfaces(path: Option<&Path>, r: &resolve::Resolved) -> HashMap<String, Vec<String>> {
    let mut out = HashMap::new();
    let bound: Vec<String> = (0..r.symbols.len()).filter_map(|s| r.bounds(s)).flat_map(|(_, i)| i).collect();
    for sd in r.structs.values().map(|sd| &sd.implements).chain(std::iter::once(&bound)) {
        for i in sd {
            if r.structs.contains_key(i) || out.contains_key(i) {
                continue;
            }
            if let Some((_, tr)) = struct_file(path, r, i) {
                if let Some(d) = tr.local_struct(i).filter(|d| d.kind == resolve::DeclKind::Interface) {
                    let mut names: Vec<String> = d.functions.iter().map(|(n, _)| n.clone()).collect();
                    // (And those of the interfaces that it is made from.)
                    for p in all_interfaces(path, r, &d.implements) {
                        if let Some(d) = interface_text("", path, r, &p).and_then(|(_, pr)| pr.local_struct(&p).cloned()) {
                            names.extend(d.functions.iter().map(|(n, _)| n.clone()));
                        }
                    }
                    out.insert(i.clone(), names);
                }
            }
        }
    }
    out
}

/// The interfaces of `list`, and the ones they are made from, in any file.
fn all_interfaces(path: Option<&Path>, r: &resolve::Resolved, list: &[String]) -> Vec<String> {
    let mut out = list.to_vec();
    let mut k = 0;
    while k < out.len() {
        if let Some((_, ir)) = interface_text("", path, r, &out[k]) {
            for p in ir.local_struct(&out[k]).map(|d| d.implements.clone()).unwrap_or_default() {
                if !out.contains(&p) {
                    out.push(p);
                }
            }
        }
        k += 1;
    }
    out
}

/// The interface `name` and the text it is declared in: here, else in
/// another file of the project.
fn interface_text(text: &str, path: Option<&Path>, r: &resolve::Resolved, name: &str) -> Option<(String, resolve::Resolved)> {
    if r.local_struct(name).is_some_and(|d| d.kind == resolve::DeclKind::Interface) {
        return Some((text.to_string(), r.clone()));
    }
    let (t, tr) = struct_file(path, r, name)?;
    tr.local_struct(name).is_some_and(|d| d.kind == resolve::DeclKind::Interface).then_some((t, tr))
}

/// The file of extern struct `name`: an `export struct` of the project's
/// extern blocks, else one a file keeps to itself (a value of it can come
/// from that file's functions). Extern struct names are global.
fn shared_extern_struct(here: &Path, name: &str) -> Option<PathBuf> {
    let text = file_text_plain(here).unwrap_or_default();
    if let Some((_, p)) = project::shared(here, &text).structs.get(name) {
        return Some(p.clone());
    }
    let mut seen = std::collections::HashSet::new();
    project::modules(here).into_iter().map(|(_, p)| p).filter(|p| seen.insert(p.clone())).find(|p| {
        file_text_plain(p).is_some_and(|t| t.contains("extern") && resolve::resolve(&t).is_some_and(|tr| tr.extern_struct_module(name).is_some()))
    })
}

fn struct_file(path: Option<&Path>, r: &resolve::Resolved, name: &str) -> Option<(String, resolve::Resolved)> {
    let here = path;
    let modules = here.map(project::modules).unwrap_or_default();
    let full = r.qualify_name(name, &|m| modules.iter().any(|(n, _)| n == m));
    // The project's own first, then a lib struct (`Date`, `Duration`).
    let Some(file) = here.and_then(|h| project::module_file(h, &full)) else {
        // a lib struct, else an extern struct of the project (their names
        // cannot be the same)
        let lib = lib_file(name).and_then(|f| std::fs::read_to_string(f).ok()).and_then(|text| {
            let tr = resolve::resolve(&text)?;
            tr.local_struct(name)?;
            Some((text, tr))
        });
        if lib.is_some() {
            return lib;
        }
        let file = shared_extern_struct(here?, name)?;
        let text = file_text_plain(&file)?;
        let tr = resolve::resolve(&text)?;
        tr.local_struct(name)?;
        return Some((text, tr));
    };
    let text = std::fs::read_to_string(&file).ok()?;
    // A partial struct or server: all its parts.
    let text = with_parts(&Docs::new(), &file, &text).map(|(merged, _)| merged).unwrap_or(text);
    let tr = resolve::resolve(&text)?;
    tr.local_struct(&full)?;
    Some((text, tr))
}

fn analyze(path: Option<&Path>, text: &str) -> Option<resolve::Resolved> {
    let mut r = resolve_typed(path, text)?;
    let known: Vec<String> = path.map(|p| project::modules(p).into_iter().map(|(n, _)| n).collect()).unwrap_or_default();
    let own = r.module.as_ref().map(|(n, _)| n.clone());
    r.qualify(&|m| known.iter().any(|k| k == m) || own.as_deref() == Some(m));
    Some(r)
}

/// Resolves the file and runs `f` with the symbol under the cursor.
fn with_symbol<T>(
    docs: &Docs,
    tdp: &TextDocumentPositionParams,
    f: impl FnOnce(&resolve::Resolved, &str, usize) -> Option<T>,
) -> Option<T> {
    let text = docs.get(&tdp.text_document.uri.to_string())?;
    let r = resolve_typed(uri_to_path(&tdp.text_document.uri).as_deref(), text)?;
    let line0 = tdp.position.line as usize;
    let line_text = text.lines().nth(line0).unwrap_or("");
    let col = utf16_to_char_col(line_text, tdp.position.character as usize);
    let sym = r.symbol_at(line0, col)?;
    f(&r, text, sym)
}

fn utf16_to_char_col(line: &str, utf16: usize) -> usize {
    let mut units = 0;
    for (i, c) in line.chars().enumerate() {
        if units >= utf16 {
            return i;
        }
        units += c.len_utf16();
    }
    line.chars().count()
}

fn token_range(text: &str, t: &potion_fmt::Token) -> Range {
    let line0 = t.line - 1;
    let chars: Vec<char> = text.lines().nth(line0).unwrap_or("").chars().collect();
    let u = |n: usize| chars[..n.min(chars.len())].iter().map(|c| c.len_utf16()).sum::<usize>() as u32;
    let end = t.col + t.text.chars().count();
    Range::new(Position::new(line0 as u32, u(t.col)), Position::new(line0 as u32, u(end)))
}

/// Renaming `extern module math` must not change the Erlang module it
/// points to: such a header gets an alias instead (`math as New`).
fn is_unaliased_extern_header(r: &resolve::Resolved, t: usize) -> bool {
    // `function sqrt(` in an extern block: the name is the Erlang function.
    if t >= 1
        && r.tokens[t - 1].text == "function"
        && r.refs.get(&t).is_some_and(|s| r.extern_fns.values().any(|v| v == s))
    {
        return true;
    }
    // Walk back over a dotted path (`Date.Range`) to `module`.
    let mut first = t;
    while first >= 2 && matches!(r.tokens[first - 1].text.as_str(), "." | "::") {
        first -= 2;
    }
    first >= 2
        && r.tokens[first - 1].text == "module"
        && matches!(r.tokens[first - 2].text.as_str(), "extern" | "elixir" | "rust")
}

// ---------- other modules ----------

fn uri_to_path(uri: &Uri) -> Option<PathBuf> {
    let rest = uri.as_str().strip_prefix("file://")?;
    let bytes = rest.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(b) = u8::from_str_radix(&rest[i + 1..i + 3], 16) {
                out.push(b);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    Some(PathBuf::from(String::from_utf8(out).ok()?))
}

/// `path` without its `.` and `..`.
fn clean_path(path: &Path) -> PathBuf {
    let mut clean = PathBuf::new();
    for c in path.components() {
        match c {
            std::path::Component::ParentDir if clean.file_name().is_some() => {
                clean.pop();
            }
            std::path::Component::CurDir => {}
            c => clean.push(c),
        }
    }
    clean
}

fn path_to_uri(path: &Path) -> Option<Uri> {
    // `geo_app/../geo_tools/src/area.potion` (a package's path): one URI for
    // a file, so the editor opens it once.
    let clean = clean_path(path);
    let mut s = String::from("file://");
    for b in clean.to_str()?.bytes() {
        if b.is_ascii_alphanumeric() || b"/-._~".contains(&b) {
            s.push(b as char);
        } else {
            s.push_str(&format!("%{b:02X}"));
        }
    }
    Uri::from_str(&s).ok()
}

/// `Module` / `Module.function` under the cursor -> its definition in Module.potion.
fn remote_definition(docs: &Docs, tdp: &TextDocumentPositionParams) -> Option<Vec<Location>> {
    let text = docs.get(&tdp.text_document.uri.to_string())?;
    let here = uri_to_path(&tdp.text_document.uri);
    let line0 = tdp.position.line as usize;
    let col = utf16_to_char_col(text.lines().nth(line0).unwrap_or(""), tdp.position.character as usize);
    let (path, target_text, tr, sym) = remote_target(docs, here.as_deref(), text, line0, col)?;
    let mut locs: Vec<Location> = partial_decls(&tr, tr.symbols[sym].def)
        .into_iter()
        .filter_map(|t| locate(docs, &path, &target_text, &tr, t))
        .collect();
    if locs.is_empty() {
        locs.push(locate(docs, &path, &target_text, &tr, tr.symbols[sym].def)?);
    }
    Some(locs)
}

/// The declarations of a `partial` declaration whose name is token `def`,
/// in a merged view: every part's name. Empty for anything else.
fn partial_decls(r: &resolve::Resolved, def: usize) -> Vec<usize> {
    let txt = |i: usize| r.tokens.get(i).map(|t| t.text.as_str()).unwrap_or("");
    // (not `extern elixir module URI` and its `struct URI(...)`: two kinds)
    let decl = |k: usize| {
        k > 0
            && matches!(txt(k - 1), "struct" | "server" | "module")
            && !(k > 1 && txt(k - 2) == "extern")
            && !(k > 2 && txt(k - 3) == "extern")
    };
    if !decl(def) {
        return Vec::new();
    }
    let all: Vec<usize> = (0..r.tokens.len()).filter(|&k| decl(k) && txt(k - 1) == txt(def - 1) && r.tokens[k].text == r.tokens[def].text).collect();
    if all.len() > 1 { all } else { Vec::new() }
}

/// Where token `t` of `text` is: in `path`, or (`text` a merged view of
/// `path`'s partial declarations) in the part it comes from.
fn locate(docs: &Docs, path: &Path, text: &str, r: &resolve::Resolved, t: usize) -> Option<Location> {
    let range = token_range(text, &r.tokens[t]);
    if text.contains(PARTS_MARK) {
        let own = file_text(docs, path)?;
        let (_, segs) = with_parts(docs, path, &own)?;
        let (i, line) = part_line(&segs, range.start.line as u64);
        let shift = range.start.line - line as u32;
        let uri = Uri::from_str(&segs[i].1).ok()?;
        let range = Range::new(Position::new(line as u32, range.start.character), Position::new(range.end.line - shift, range.end.character));
        return Some(Location { uri, range });
    }
    Some(Location { uri: path_to_uri(path)?, range })
}

/// What the module, function or type of another file under the cursor is
/// declared as: (file, its text, resolved, symbol). Covers `Module.f`,
/// `Module` (Potion, shared extern or lib), `Shop.Price` and built-in types
/// such as `Option`.
fn remote_target(
    docs: &Docs,
    here: Option<&Path>,
    text: &str,
    line0: usize,
    col: usize,
) -> Option<(PathBuf, String, resolve::Resolved, usize)> {
    let (path, target_text, tr, sym) = remote_target_by_name(docs, here, text, line0, col)?;
    // Of functions of one name, the one the call takes (by its number of
    // arguments), or as a value the one the type checker took.
    let Some(groups) = tr.arity_group_of(sym).cloned() else {
        return Some((path, target_text, tr, sym));
    };
    let r = resolve::resolve(text)?;
    let tok = r.token_at(line0, col)?;
    let picked = match r.passed_arguments(tok) {
        Some(n) => resolve::Resolved::arity_pick(&groups, n),
        None => checked_module(here, text).ok().and_then(|m| {
            let mut start = tok;
            while start >= 2 && r.tokens[start - 1].text == "." && r.tokens[start - 2].kind == potion_fmt::Kind::Word {
                start -= 2;
            }
            let at = |k: usize| (r.tokens[k].line, r.tokens[k].col + 1);
            let u = arity_uses(&m).into_iter().find(|u| u.file == 0 && u.name == r.tokens[tok].text && ((u.line, u.col) == at(tok) || (u.line, u.col) == at(start)))?;
            groups.iter().find(|g| g.1 == u.most).map(|g| g.2)
        }),
    };
    Some((path, target_text, tr, picked.unwrap_or(sym)))
}

/// [`remote_target`] by the name alone.
fn remote_target_by_name(
    docs: &Docs,
    here: Option<&Path>,
    text: &str,
    line0: usize,
    col: usize,
) -> Option<(PathBuf, String, resolve::Resolved, usize)> {
    let r = analyze(here, text)?;
    let tok = r.token_at(line0, col)?;
    // `f.type` in `[f in fields<T>() -> ...]`.
    if let Some((part, _)) = field_part_at(&r, tok) {
        return field_part_target(part);
    }
    let open = |path: PathBuf| -> Option<(PathBuf, String, resolve::Resolved)> {
        let own = file_text(docs, &path)?;
        // A partial declaration: all its parts (see `locate`).
        let target_text = with_parts(docs, &path, &own).map(|(merged, _)| merged).unwrap_or(own);
        let tr = resolve::resolve(&target_text)?;
        Some((path, target_text, tr))
    };
    // The file of Potion module `module`: in the project, else in lib. Of a
    // partial declaration, its main file.
    let module_file = |module: &str| {
        here.and_then(|h| project::module_file(h, module))
            .map(|p| {
                let main = potion::partial::main_file(&p);
                if main != p && main.is_file() && potion::partial::group_on_disk(&p).len() > 1 { main } else { p }
            })
            .or_else(|| lib_file(module))
    };
    // `Fn<int, int>`, `Shop.Page<T, Cursor>`: of several types of one name,
    // the one that takes as many type arguments.
    let args = resolve::type_argument_count(&r.tokens, tok);
    if let Some((module, ty)) = r.remote_types.get(&tok) {
        if let Some((path, target_text, tr)) = module_file(module).and_then(open) {
            if let Some(sym) = resolve::pick_type(&tr.type_arities, ty, args).or_else(|| tr.types.get(ty).copied()) {
                return Some((path, target_text, tr, sym));
            }
        }
        // `Json.Tagged`: a struct or interface of namespace `Json` in a file
        // of its own (lib/Json/Tagged.potion).
        let (path, target_text, tr) = open(module_file(&format!("{module}.{ty}"))?)?;
        let sym = tr.local_struct(ty)?.sym;
        return Some((path, target_text, tr, sym));
    }
    // `FileError`: a prelude type, in lib even when the project has its own
    // module of that name (`File`).
    if let Some((module, ty)) = r.lib_types.get(&tok) {
        let (path, target_text, tr) = open(lib_file(module)?)?;
        let sym = resolve::pick_type(&tr.type_arities, ty, args).or_else(|| tr.types.get(ty).copied())?;
        return Some((path, target_text, tr, sym));
    }
    let (module, function) = match r.lib_calls.get(&tok) {
        // `Error("x")`: a struct of the project named like one of Core's
        // patterns comes first.
        Some((m, f)) if m == "Core" && resolve::lib_pattern(f) && here.and_then(|h| project::module_file(h, f)).is_some() => (f.clone(), None),
        Some((m, f)) => (m.clone(), Some(f.clone())),
        None => r.remote.get(&tok)?.clone(),
    };
    // A shared extern declared in another file of the project.
    if let Some(here) = here {
        let shared = project::shared(here, text);
        if let Some(sm) = shared.modules.get(&module) {
            let path = match &function {
                Some(f) => sm.functions.iter().find(|(ef, _)| &ef.name == f).map(|(_, p)| p.clone())?,
                None => sm.path.clone(),
            };
            let (path, target_text, tr) = open(path)?;
            let sym = match &function {
                Some(f) => *tr.extern_fns.get(&(module.clone(), f.clone()))?,
                None => *tr.extern_modules.get(&module)?,
            };
            return Some((path, target_text, tr, sym));
        }
        // `Day`: an `export struct` of an extern block in another file.
        // (`later.year`: one of its fields)
        if let Some(file) = module_file(&module).is_none().then(|| shared_extern_struct(here, &module)).flatten() {
            let (path, target_text, tr) = open(file)?;
            let sym = match &function {
                Some(f) => tr.member(&module, f)?,
                None => tr.structs.get(&module)?.sym,
            };
            return Some((path, target_text, tr, sym));
        }
    }
    // `Template`, `Iterable`: what lib has in namespace `Core`, found by
    // their short names when nothing else has them.
    let own = here.is_some_and(|h| project::module_file(h, &module).is_some());
    let module = potion::builtin::in_core(&module).filter(|_| !own).unwrap_or(module);
    let (path, target_text, tr) = open(module_file(&module)?)?;
    // A struct: the struct itself, or one of its fields or functions.
    let short = module.rsplit('.').next().unwrap_or(&module);
    if let Some(sd) = tr.local_struct(short).filter(|_| tr.struct_full(short).as_deref() == Some(module.as_str())) {
        let called = r.tokens.get(tok + 1).is_some_and(|n| n.text == "(");
        let sym = match &function {
            Some(f) => match tr.member_called(short, f, called) {
                Some(s) => s,
                // a default of an interface in yet another file
                None => {
                    for i in all_interfaces(Some(&path), &tr, &sd.implements) {
                        if let Some(p) = module_file(&i) {
                            if let Some((ip, it, itr)) = open(p) {
                                if let Some(s) = itr.local_struct(&i).filter(|d| d.kind == resolve::DeclKind::Interface).and_then(|_| itr.member(&i, f)) {
                                    return Some((ip, it, itr, s));
                                }
                            }
                        }
                    }
                    return None;
                }
            },
            None => sd.sym,
        };
        return Some((path, target_text, tr, sym));
    }
    let sym = match &function {
        Some(f) => *tr.functions.get(f)?,
        None => tr.module.as_ref().filter(|(n, _)| *n == module)?.1,
    };
    Some((path, target_text, tr, sym))
}

/// Whether `path` is a lib file: in the repository's `lib/` or the copy
/// written by [`lib_file`].
fn is_lib_file(path: &Path) -> bool {
    potion::builtin::FILES.iter().any(|(file, _)| {
        let folder = path.ends_with(file).then(|| path.ancestors().nth(Path::new(file).components().count())).flatten();
        let name = folder.and_then(|d| d.file_name()).and_then(|d| d.to_str()).unwrap_or("");
        name == "lib" || name.starts_with("potion-lib-")
    })
}

/// The file of lib module `module` (`Core`), written out once so editors
/// can open it.
fn lib_file(module: &str) -> Option<PathBuf> {
    // (`Iterable` is `Core.Iterable`)
    let (file, _) = potion::builtin::source_of(module).or_else(|| potion::builtin::source_of(&potion::builtin::in_core(module)?))?;
    let dir = std::env::temp_dir().join(format!("potion-lib-{}", env!("CARGO_PKG_VERSION")));
    potion::builtin::write_to(&dir).ok()?;
    Some(dir.join(file))
}

/// After `Module.`: the exported functions of Module.
/// The fields and functions of a struct declared in `text`, as completions:
/// after `value.` (`dot`), its fields and the functions taking it first;
/// after `User.`, all its functions; inside `User(`, its fields as `name: `.
/// `struct_members` for a struct of this file or of another one.
fn members_anywhere(text: &str, path: Option<&Path>, r: &resolve::Resolved, name: &str, dot: bool, ctor: bool) -> Option<Vec<CompletionItem>> {
    if name == "Topic" {
        return dot.then(topic_items);
    }
    // `db: SqlDatabase`, the lib's interface: a value of any database has
    // its four calls (docs/sql.md, "Any database"), not the package's.
    if potion::builtin::short(name) == "SqlDatabase" && dot && r.local_struct(name).is_none() {
        return Some(database_calls("SqlDatabase"));
    }
    // `<T: Money & Named>`: the functions of each
    if name.contains('&') {
        let mut items: Vec<CompletionItem> = Vec::new();
        for i in name.split('&') {
            for it in members_anywhere(text, path, r, i, dot, ctor).unwrap_or_default() {
                if !items.iter().any(|x| x.label == it.label) {
                    items.push(it);
                }
            }
        }
        return Some(items);
    }
    if let Some(sd) = r.local_struct(name) {
        let mut items = struct_members(text, name, dot, ctor)?;
        if !ctor {
            add_other_interfaces(&mut items, &sd.implements, text, path, r, dot);
        }
        only_database_calls(&mut items);
        return Some(items);
    }
    let (other, otr) = struct_file(path, r, name)?;
    // From another file: not the functions it keeps to itself. (Its own
    // functions only: an interface in the same file has no `export`.)
    let short = name.rsplit('.').next().unwrap_or(name);
    let own_fns = otr.local_struct(name).or_else(|| otr.local_struct(short)).map(|d| d.functions.clone()).unwrap_or_default();
    let exported = |f: &str| {
        let defs: Vec<usize> = own_fns.iter().filter(|(n, _)| n == f).map(|&(_, id)| otr.symbols[id].def).collect();
        defs.is_empty()
            || defs.iter().any(|&def| {
                otr.tokens[..def]
                    .iter()
                    .rev()
                    .take_while(|t| matches!(t.text.as_str(), "export" | "function" | "call" | "cast" | "portable" | "pure" | "inline"))
                    .any(|t| t.text == "export")
            })
    };
    let mut items = struct_members(&other, name, dot, ctor)?;
    // (an interface's functions have no `export`: all are public)
    let interface = otr.local_struct(name).is_some_and(|d| d.kind == resolve::DeclKind::Interface);
    items.retain(|i| interface || !matches!(i.kind, Some(CompletionItemKind::METHOD | CompletionItemKind::FUNCTION)) || exported(&i.label));
    if let Some(sd) = otr.local_struct(name).filter(|_| !ctor) {
        add_other_interfaces(&mut items, &sd.implements.clone(), &other, path, &otr, dot);
    }
    only_database_calls(&mut items);
    Some(items)
}

/// A database's value: its calls only, not `SqlDatabase`'s `query` and
/// `transaction` that the package implements.
fn only_database_calls(items: &mut Vec<CompletionItem>) {
    if items.iter().any(|i| i.data == Some(serde_json::json!("sql-database"))) {
        items.retain(|i| i.data == Some(serde_json::json!("sql-database")));
    }
}

/// The functions of `implements` declared outside `text` (in-file ones
/// are already in [`struct_members`]), that the struct does not write.
fn add_other_interfaces(items: &mut Vec<CompletionItem>, implements: &[String], text: &str, path: Option<&Path>, r: &resolve::Resolved, dot: bool) {
    for i in &all_interfaces(path, r, implements) {
        if r.local_struct(i).is_some() {
            continue;
        }
        let Some((it, _)) = interface_text(text, path, r, i) else { continue };
        for f in struct_members(&it, i, dot, false).unwrap_or_default() {
            if !items.iter().any(|x| x.label == f.label) {
                items.push(f);
            }
        }
    }
}

fn struct_members(text: &str, name: &str, dot: bool, ctor: bool) -> Option<Vec<CompletionItem>> {
    fn find(syms: Vec<DocumentSymbol>, name: &str) -> Option<DocumentSymbol> {
        syms.into_iter().find_map(|s| {
            if matches!(s.kind, SymbolKind::STRUCT | SymbolKind::CLASS | SymbolKind::OBJECT | SymbolKind::INTERFACE) && s.name == name {
                Some(s)
            } else {
                find(s.children.unwrap_or_default(), name)
            }
        })
    }
    // Every part of a partial struct or server (a merged view): one, the
    // main part's fields first.
    fn find_all(syms: &[DocumentSymbol], name: &str, out: &mut Vec<DocumentSymbol>) {
        for s in syms {
            if matches!(s.kind, SymbolKind::STRUCT | SymbolKind::CLASS) && s.name == name {
                out.push(s.clone());
            } else if let Some(c) = &s.children {
                find_all(c, name, out);
            }
        }
    }
    let all = document_symbols(text);
    let short = name.rsplit('.').next().unwrap_or(name);
    let mut s = find(all.clone(), short)?;
    let mut parts = Vec::new();
    find_all(&all, short, &mut parts);
    if parts.len() > 1 {
        let main = parts.iter().position(|p| p.detail.is_some()).unwrap_or(0);
        s = parts.remove(main);
        let mut children = s.children.take().unwrap_or_default();
        for p in parts {
            children.extend(p.children.unwrap_or_default());
        }
        s.children = Some(children);
    }
    if s.kind == SymbolKind::OBJECT {
        // The paths from it: an unnamed nested supervisor's entries are its
        // own (`App.Ledger`).
        // (`Pay() as Pay;` is named: its entries go through `.Pay`)
        fn flatten(text: &str, all: &[DocumentSymbol], s: &DocumentSymbol, depth: usize, out: &mut Vec<DocumentSymbol>) {
            for c in s.children.clone().unwrap_or_default() {
                let sup = c.detail.as_deref().and_then(|d| d.strip_prefix("supervisor ")).map(str::to_string);
                let line = text.lines().nth(c.selection_range.start.line as usize).unwrap_or("");
                let before = utf16_to_char_col(line, c.selection_range.start.character as usize);
                let written_as = line.chars().take(before).collect::<String>().trim_end().ends_with(" as");
                let unnamed = !written_as && sup.as_deref().is_some_and(|t| t.rsplit('.').next() == Some(c.name.as_str()));
                match sup.filter(|_| unnamed && depth < 8).and_then(|t| find(all.to_vec(), t.rsplit('.').next().unwrap_or(&t))) {
                    Some(n) => flatten(text, all, &n, depth + 1, out),
                    None => out.push(c),
                }
            }
        }
        let mut entries = Vec::new();
        flatten(text, &all, &s, 0, &mut entries);
        let mut items: Vec<CompletionItem> = entries
            .into_iter()
            .map(|c| CompletionItem {
                label: c.name,
                kind: Some(if c.detail.as_deref().is_some_and(|d| d.starts_with("supervisor")) { CompletionItemKind::MODULE } else { CompletionItemKind::FIELD }),
                detail: c.detail,
                ..Default::default()
            })
            .collect();
        // `App.start()` (a nested one is reached through its path: `App.PaymentsEu.`).
        if !dot && !ctor {
            items.push(CompletionItem { label: "start".into(), kind: Some(CompletionItemKind::FUNCTION), detail: Some("(): void".into()), ..Default::default() });
        }
        return (!ctor).then_some(items);
    }
    if !matches!(s.kind, SymbolKind::STRUCT | SymbolKind::INTERFACE) {
        return Some(process_members(s, dot, ctor));
    }
    let interface = s.kind == SymbolKind::INTERFACE;
    // `struct Drawing(...): Bag<Shape>`: the interfaces' functions it does
    // not write itself (their defaults) come with it.
    let mut children = s.children.clone().unwrap_or_default();
    let mut inherited: Vec<String> = Vec::new();
    // (An interface that is made from others has theirs too.)
    for i in resolve::resolve(text).and_then(|r| r.local_struct(short).map(|d| d.implements.clone())).unwrap_or_default() {
        let Some(id) = find(all.clone(), &i).filter(|d| d.kind == SymbolKind::INTERFACE) else { continue };
        for f in id.children.unwrap_or_default() {
            if f.kind == SymbolKind::FUNCTION && !children.iter().any(|c| c.name == f.name) {
                inherited.push(f.name.clone());
                children.push(f);
            }
        }
    }
    let items = children
        .into_iter()
        .filter_map(|c| {
            let detail = c.detail.clone().unwrap_or_default();
            if c.kind == SymbolKind::FIELD {
                return (dot || ctor).then(|| CompletionItem {
                    label: c.name.clone(),
                    kind: Some(CompletionItemKind::FIELD),
                    detail: Some(detail),
                    insert_text: ctor.then(|| format!("{}: ", c.name)),
                    ..Default::default()
                });
            }
            // `call get(key: string): T` of a server interface: as written
            if interface && c.kind == SymbolKind::METHOD && !ctor {
                return Some(CompletionItem {
                    label: c.name.clone(),
                    kind: Some(if dot { CompletionItemKind::METHOD } else { CompletionItemKind::FUNCTION }),
                    detail: Some(detail),
                    ..Default::default()
                });
            }
            // `Point.ORIGIN`
            if c.kind == SymbolKind::CONSTANT {
                return (!dot && !ctor).then(|| CompletionItem {
                    label: c.name.clone(),
                    kind: Some(CompletionItemKind::CONSTANT),
                    detail: Some(detail),
                    ..Default::default()
                });
            }
            if ctor || c.kind != SymbolKind::FUNCTION {
                return None;
            }
            // `(user: User, ...)`: also called on a value; `User.f` takes any.
            let first_ty = detail.split_once('(').filter(|(_, a)| !a.starts_with(')')).and_then(|(_, a)| a.split_once(':')).map(|(_, t)| t.trim_start());
            // (an interface's functions, or its defaults on a struct, take `T`)
            let takes_it = interface
                || inherited.contains(&c.name)
                || first_ty.is_some_and(|t| t.starts_with(&s.name) && !t[s.name.len()..].starts_with(|ch: char| ch.is_alphanumeric() || ch == '_'));
            (takes_it || !dot).then(|| CompletionItem {
                label: c.name.clone(),
                kind: Some(if dot { CompletionItemKind::METHOD } else { CompletionItemKind::FUNCTION }),
                detail: Some(detail),
                ..Default::default()
            })
        })
        .collect();
    Some(items)
}

/// After a `Topic<K, M>` value (`App.Chat.`, `state.chat.`): its functions,
/// known to the compiler rather than declared in lib.
fn topic_items() -> Vec<CompletionItem> {
    [
        ("join", "(key: K, member: pid<M>): void", "Adds a process to a key; it leaves by itself when it ends."),
        ("leave", "(key: K, member: pid<M>): void", "Removes a process from a key."),
        ("publish", "(key: K, message: M): void", "Sends the message to every process of the key."),
        ("members", "(key: K): list<pid<M>>", "The processes of a key."),
    ]
    .into_iter()
    .map(|(name, detail, doc)| CompletionItem {
        label: name.into(),
        kind: Some(CompletionItemKind::METHOD),
        detail: Some(detail.into()),
        documentation: Some(Documentation::String(doc.into())),
        ..Default::default()
    })
    .collect()
}

/// After `App.Cart.` for an entry opened per key (`Cart(user_id: _)`).
fn keyed_items(c: &resolve::Child) -> Vec<CompletionItem> {
    let keys = c.keys.join(", ");
    let server = format!("server<{}>", c.ty);
    let key_list = if c.keys.len() == 1 { "list<key>".to_string() } else { "list<(keys)>".to_string() };
    [
        ("find", format!("({keys}): Option<{server}>"), "The open server of a key, without opening it."),
        ("keys", format!("(): {key_list}"), "The keys that are open."),
        ("start", format!("({keys}): Result<{server}, :already_started>"), "Opens the server of a key."),
        ("stop", format!("({keys}): void"), "Closes the server of a key."),
    ]
    .into_iter()
    .map(|(name, detail, doc)| CompletionItem {
        label: name.into(),
        kind: Some(CompletionItemKind::FUNCTION),
        detail: Some(detail),
        documentation: Some(Documentation::String(doc.into())),
        data: Some(serde_json::json!("keyed")),
        ..Default::default()
    })
    .collect()
}

/// The members of a server (`s.kind` CLASS) or supervisor (OBJECT): after
/// `(caller: Caller<int>, n: int): Gate` of a server `Gate`'s `call`, which
/// answers later, as its callers see it: `(n: int): int`. `None` without a
/// `Caller`.
fn without_caller(sig: &str, server: &str) -> Option<String> {
    let (_, after) = sig.split_once(": ")?;
    let inner = after.strip_prefix("Caller<").filter(|_| !sig[..sig.len() - after.len()].contains([',', ')']))?;
    let mut depth = 1;
    let end = inner.char_indices().find(|&(i, c)| {
        depth += match c {
            '<' => 1,
            '>' if !inner[..i].ends_with('-') => -1,
            _ => 0,
        };
        depth == 0
    })?.0;
    let (reply, rest) = (&inner[..end], inner[end + 1..].trim_start_matches(',').trim_start());
    let (params, ret) = match rest.rsplit_once("): ") {
        Some((params, ret)) => (params, ret),
        None => (rest.trim_end().trim_end_matches(')'), ""),
    };
    let word = if ret.starts_with(server) { server } else { ret.split(' ').next().unwrap_or("") };
    Some(if word.is_empty() || word == "void" || word == server {
        format!("({params}): {reply}{}", &ret[word.len()..])
    } else {
        format!("({params}): {ret}")
    })
}

/// `cache.` (`dot`) its call and cast handlers, without the state; after
/// `(rooms: atom, room: string): int` → `(room: string): int`.
fn drop_first_param(sig: &str) -> String {
    let Some(open) = sig.find('(') else { return sig.to_string() };
    // (`state: Cache<K, V>, key: K`: not the `,` of a type)
    let mut depth = 0i32;
    let mut before = ' ';
    let end = sig[open..].char_indices().find(|&(_, c)| {
        match c {
            '(' | '[' | '{' | '<' => depth += 1,
            '>' if before == '-' => {}
            ')' | ']' | '}' | '>' => depth -= 1,
            _ => {}
        }
        before = c;
        depth == 0 || (depth == 1 && c == ',')
    });
    match end.map(|(p, _)| p + open) {
        Some(p) if sig[p..].starts_with(',') => format!("{}({}", &sig[..open], sig[p + 1..].trim_start()),
        Some(p) => format!("{}({}", &sig[..open], &sig[p..]),
        None => sig.to_string(),
    }
}

/// Whether an extern server's outline detail (`extern (url: string):
/// SqlDatabase`) lists the lib's `SqlDatabase`.
fn implements_database(detail: &str) -> bool {
    detail.rsplit_once("):").is_some_and(|(_, i)| i.split(',').any(|i| i.trim() == "SqlDatabase"))
}

/// The calls of a database, server `name` (see docs/sql.md, "Running
/// queries"): they have no declaration in lib, the compiler gives them.
fn database_calls(name: &str) -> Vec<CompletionItem> {
    let calls = [
        ("all", "<T>(query: Sql): Result<list<T>, SqlError>", "A `T` for each row of `query`. A struct is read from the columns of its fields' names; another type from a query of one column. With the query written in the call, its columns are checked against `T` when the program is built."),
        ("one", "<T>(query: Sql): Result<Option<T>, SqlError>", "The row of a query of at most one row, read as `all` reads one (more rows raise); `#none` without a row."),
        ("run", "(query: Sql): Result<int, SqlError>", "Runs a statement: how many rows it read or wrote."),
        (
            "transaction",
            "<T, E>(work: Fn<server<NAME>, Result<T, E>>): Result<T, E | SqlError>",
            "Runs `work` in a transaction: every query on this server in the same process goes through it. `Ok` commits, an `Error` or a raise rolls back; a commit can fail on a constraint, so the call may also give a `SqlError`.",
        ),
    ];
    calls
        .into_iter()
        .map(|(label, sig, doc)| CompletionItem {
            label: label.to_string(),
            kind: Some(CompletionItemKind::FUNCTION),
            // In a transaction of any database, the value is a `SqlDatabase`.
            detail: Some(if name == "SqlDatabase" { sig.replace("server<NAME>", name) } else { sig.replace("NAME", name) }),
            documentation: Some(Documentation::String(doc.to_string())),
            data: Some(serde_json::json!("sql-database")),
            ..Default::default()
        })
        .collect()
}

/// `App.Db.all` (or `tx.run`) at (0-based line, char column) on a database:
/// the call's item from [`database_calls`].
fn database_call_at(text: &str, path: Option<&Path>, line0: usize, col: usize) -> Option<CompletionItem> {
    let line = text.lines().nth(line0)?;
    let chars: Vec<char> = line.chars().collect();
    let word = |c: char| c.is_alphanumeric() || c == '_';
    let mut start = col.min(chars.len());
    while start > 0 && word(chars[start - 1]) {
        start -= 1;
    }
    let mut end = col.min(chars.len());
    while end < chars.len() && word(chars[end]) {
        end += 1;
    }
    let name: String = chars[start..end].iter().collect();
    if start == 0 || chars[start - 1] != '.' || !matches!(name.as_str(), "all" | "one" | "run" | "transaction" | "find" | "keys" | "start" | "stop") {
        return None;
    }
    let character = chars[..end].iter().map(|c| c.len_utf16()).sum::<usize>() as u32;
    let uri = path.and_then(path_to_uri).or_else(|| "file:///untitled.potion".parse().ok())?;
    let tdp = TextDocumentPositionParams { text_document: TextDocumentIdentifier { uri }, position: Position::new(line0 as u32, character) };
    dot_completions(text, path, &tdp)?
        .into_iter()
        .find(|i| i.label == name && (i.data == Some(serde_json::json!("sql-database")) || i.data == Some(serde_json::json!("keyed"))))
}

/// After `App.on(node).`: the entries of supervisor `sup` that another node
/// gives (docs/nodes.md): not a topic or an extern server.
fn on_node_entries(text: &str, path: Option<&Path>, r: &resolve::Resolved, sup: &str) -> Option<Vec<CompletionItem>> {
    let is_sup = match r.local_struct(sup) {
        Some(sd) => sd.kind == resolve::DeclKind::Supervisor,
        None => struct_file(path, r, sup).is_some_and(|(_, tr)| tr.local_struct(sup).is_some_and(|sd| sd.kind == resolve::DeclKind::Supervisor)),
    };
    if !is_sup {
        return None;
    }
    let mut items = members_anywhere(text, path, r, sup, false, false)?;
    items.retain(|i| {
        let d = i.detail.as_deref().unwrap_or("");
        let extern_server = d
            .strip_prefix("server<")
            .and_then(|t| t.strip_suffix('>'))
            .map(|t| t.split('<').next().unwrap_or(t))
            .is_some_and(|t| match r.local_struct(t) {
                Some(sd) => sd.external,
                None => struct_file(path, r, t).is_some_and(|(_, tr)| tr.local_struct(t).is_some_and(|sd| sd.external)),
            });
        matches!(i.kind, Some(CompletionItemKind::FIELD | CompletionItemKind::MODULE)) && !d.starts_with("Topic<") && !extern_server
    });
    Some(items)
}

/// `Cache<K, V>` of a `server Cache<K, V>(...)`, `Counter` of one without
/// type parameters: its detail starts with them.
fn with_params(s: &DocumentSymbol) -> String {
    let params = s.detail.as_deref().filter(|d| d.starts_with('<')).and_then(|d| d.split_once(">(")).map(|(p, _)| format!("{p}>")).unwrap_or_default();
    // (`<T, L = int>`: without the default)
    let names: Vec<&str> = params.trim_matches(['<', '>']).split(',').map(|p| p.split('=').next().unwrap_or(p).trim()).filter(|p| !p.is_empty()).collect();
    if names.is_empty() { s.name.clone() } else { format!("{}<{}>", s.name, names.join(", ")) }
}

/// `Cache.` its functions and `start`; inside `Cache.start(` its fields;
/// after `App.` a supervisor's children and `start`.
fn process_members(s: DocumentSymbol, dot: bool, ctor: bool) -> Vec<CompletionItem> {
    let children = s.children.clone().unwrap_or_default();
    let item = |label: &str, kind, detail: String| CompletionItem {
        label: label.to_string(),
        kind: Some(kind),
        detail: Some(detail),
        ..Default::default()
    };
    if s.kind == SymbolKind::OBJECT {
        if dot || ctor {
            return Vec::new();
        }
        let mut items: Vec<_> = children.into_iter().map(|c| item(&c.name, CompletionItemKind::FIELD, c.detail.unwrap_or_default())).collect();
        items.push(item("start", CompletionItemKind::FUNCTION, "(): void".into()));
        return items;
    }
    let fields = || children.iter().filter(|c| c.kind == SymbolKind::FIELD);
    // `extern server Rooms(...)`: after a value (`rooms.`, `App.Staff.`) its
    // exported functions without the name they take first; after `Rooms.`
    // only `start`.
    if s.detail.as_deref().is_some_and(|d| d.starts_with("extern")) && !ctor {
        // A database (`: SqlDatabase`): the calls every one has, and not
        // the package's `query` and `transaction`, which no program calls.
        if dot && s.detail.as_deref().is_some_and(implements_database) {
            return database_calls(&s.name);
        }
        if dot {
            return children
                .iter()
                .filter(|c| c.kind == SymbolKind::FUNCTION && c.detail.as_deref().is_some_and(|d| d.starts_with("export ")))
                .map(|c| item(&c.name, CompletionItemKind::FUNCTION, drop_first_param(c.detail.as_deref().unwrap_or("").trim_start_matches("export "))))
                .collect();
        }
        let params: Vec<String> = fields().map(|c| format!("{}: {}", c.name, c.detail.clone().unwrap_or_default())).collect();
        return vec![CompletionItem {
            documentation: Some(Documentation::String("Starts the library's process on its own, linked to the caller.".into())),
            ..item("start", CompletionItemKind::FUNCTION, format!("({}): server<{}>", params.join(", "), s.name))
        }];
    }
    if ctor {
        return fields()
            .map(|c| CompletionItem { insert_text: Some(format!("{}: ", c.name)), ..item(&c.name, CompletionItemKind::FIELD, c.detail.clone().unwrap_or_default()) })
            .collect();
    }
    if dot {
        // `export call (state: Cache, key: string): T`: shown as `call (key: string): T`.
        return children
            .iter()
            .filter(|c| c.kind == SymbolKind::METHOD && c.name != "receive")
            .map(|c| {
                let d = c.detail.clone().unwrap_or_default();
                let (head, sig) = d.split_at(d.find('(').unwrap_or(d.len()));
                // Drop the first parameter (the state).
                let rest = drop_first_param(sig);
                // What the caller gets: a cast nothing, a call its reply
                // (`(reply, state)` gives `reply`).
                let state = format!(", {})", with_params(&s));
                let rest = match rest.split_once("): ") {
                    Some((params, _)) if head.contains("cast") => format!("{params})"),
                    Some((params, ret)) if ret.starts_with('(') && ret.contains(&state) => {
                        let reply = &ret[1..ret.find(&state).unwrap()];
                        let after = &ret[ret.find(&state).unwrap() + state.len()..];
                        format!("{params}): {reply}{after}")
                    }
                    _ => rest,
                };
                let rest = without_caller(&rest, &with_params(&s)).unwrap_or(rest);
                item(&c.name, CompletionItemKind::METHOD, format!("{}{rest}", head.trim_start_matches("export ")))
            })
            .collect();
    }
    let params: Vec<String> = fields().map(|c| format!("{}: {}", c.name, c.detail.clone().unwrap_or_default())).collect();
    // `init` and `terminate` are called by the server itself.
    let mut items: Vec<_> = children
        .iter()
        .filter(|c| c.kind == SymbolKind::FUNCTION && !matches!(c.name.as_str(), "init" | "terminate"))
        .map(|c| item(&c.name, CompletionItemKind::FUNCTION, c.detail.clone().unwrap_or_default()))
        .collect();
    for (name, what) in [("start", "linked to the caller"), ("start_detached", "not linked")] {
        items.push(CompletionItem {
            documentation: Some(Documentation::String(format!("Starts the server, {what}."))),
            ..item(name, CompletionItemKind::FUNCTION, format!("({}): server<{}>", params.join(", "), with_params(&s)))
        });
    }
    items
}

/// After `value.`: the members of the value's struct (a variable or
/// parameter the compiler typed, or a construction `User(...)`). After
/// `User.`: the struct's functions.
/// In a string's text (not in its `${...}`): nothing to complete.
fn in_string_text(text: &str, tdp: &TextDocumentPositionParams) -> bool {
    let line0 = tdp.position.line as usize;
    let col = utf16_to_char_col(text.lines().nth(line0).unwrap_or(""), tdp.position.character as usize);
    let Ok(tokens) = potion_fmt::tokenize(text) else { return false };
    resolve::expand_strings(tokens).iter().any(|t| {
        t.kind == potion_fmt::Kind::Str && t.line == line0 + 1 && t.col < col && col < t.col + t.text.chars().count()
    })
}

/// `{...uri, |}`: the fields of the struct being copied, not yet written.
/// (On one line: completed as `uri.|` would be.)
fn spread_completions(text: &str, path: Option<&Path>, tdp: &TextDocumentPositionParams) -> Option<Vec<CompletionItem>> {
    let line0 = tdp.position.line as usize;
    let line = text.lines().nth(line0)?;
    let chars: Vec<char> = line.chars().collect();
    let col = utf16_to_char_col(line, tdp.position.character as usize).min(chars.len());
    let mut start = col;
    while start > 0 && (chars[start - 1].is_alphanumeric() || chars[start - 1] == '_') {
        start -= 1;
    }
    // a field name's place: right after `,` (or `{...x,` itself)
    let mut p = start;
    while p > 0 && chars[p - 1] == ' ' {
        p -= 1;
    }
    if p == 0 || chars[p - 1] != ',' {
        return None;
    }
    // the `{` of the copy, and the value after its `...`
    let mut depth = 0i32;
    let mut k = p - 1;
    let open = loop {
        if k == 0 {
            return None;
        }
        k -= 1;
        match chars[k] {
            ')' | ']' | '}' => depth += 1,
            '(' | '[' if depth == 0 => return None,
            '{' if depth == 0 => break k,
            '(' | '[' | '{' => depth -= 1,
            '"' => return None,
            _ => {}
        }
    };
    let inner: String = chars[open + 1..p - 1].iter().collect();
    let value = inner.trim_start().strip_prefix("...")?;
    // up to the first `,` outside brackets
    let mut d = 0i32;
    let end = value.char_indices().find(|&(_, c)| {
        match c {
            '(' | '[' | '{' => d += 1,
            ')' | ']' | '}' => d -= 1,
            ',' if d == 0 => return true,
            _ => {}
        }
        false
    }).map(|(i, _)| i).unwrap_or(value.len());
    let value = value[..end].trim();
    if value.is_empty() {
        return None;
    }
    let written: Vec<String> = inner.split(',').skip(1).filter_map(|f| f.split(':').next()).map(|f| f.trim().to_string()).collect();
    let partial: String = chars[start..col].iter().collect();
    // `uri = uri.po;`: completed as a member
    let head: String = chars[..open].iter().collect();
    let probe_line = format!("{head}{value}.{partial}");
    let mut lines: Vec<String> = text.lines().map(str::to_string).collect();
    lines[line0] = probe_line.clone();
    let probe = lines.join("\n");
    let at = TextDocumentPositionParams {
        text_document: tdp.text_document.clone(),
        position: Position { line: tdp.position.line, character: probe_line.encode_utf16().count() as u32 },
    };
    let items = dot_completions(&probe, path, &at)?;
    Some(
        items
            .into_iter()
            .filter(|i| i.kind == Some(CompletionItemKind::FIELD) && !written.contains(&i.label))
            .map(|mut i| {
                i.insert_text = Some(format!("{}: ", i.label));
                i
            })
            .collect(),
    )
}

fn dot_completions(text: &str, path: Option<&Path>, tdp: &TextDocumentPositionParams) -> Option<Vec<CompletionItem>> {
    let line0 = tdp.position.line as usize;
    let line = text.lines().nth(line0).unwrap_or("");
    let col = utf16_to_char_col(line, tdp.position.character as usize);
    let before: String = line.chars().take(col).collect();
    let before = before.trim_end_matches(|c: char| c.is_alphanumeric() || c == '_').strip_suffix('.')?;
    let recv_end = before.chars().count();
    if recv_end == 0 {
        return None;
    }
    // The text without `.partial`, so that it may still type-check.
    let mut lines: Vec<String> = text.lines().map(str::to_string).collect();
    let rest: String = line.chars().skip(col).collect();
    let mut cut: String = line.chars().take(recv_end).chain(rest.chars()).collect();
    // `let q = ada.` while typing: end the statement so the file checks.
    if rest.trim().is_empty() && !cut.trim_end().ends_with([';', '{', ',', '(']) {
        cut.push(';');
    }
    lines[line0] = cut;
    let fixed = lines.join("\n");
    let mut r = resolve::resolve(&fixed)?;
    link_supervisor_paths(path, &mut r);
    // `User("Ada").`, `App.on(n).`: ends in `)` (which `token_at` may read
    // as the name before it).
    let close = r.tokens.iter().position(|t| t.line == line0 + 1 && t.col + 1 == recv_end && t.text == ")");
    let k = close.or_else(|| r.token_at(line0, recv_end.saturating_sub(1)))?;
    let tok = &r.tokens[k];
    if tok.text == ")" {
        let mut d = 0i32;
        let mut o = k;
        loop {
            match r.tokens[o].text.as_str() {
                ")" => d += 1,
                "(" => d -= 1,
                _ => {}
            }
            if d == 0 || o == 0 {
                break;
            }
            o -= 1;
        }
        // `App.on(node).`: the entries another node's `App` gives.
        if o >= 3 && r.tokens[o - 1].text == "on" && r.tokens[o - 2].text == "." {
            if let Some(items) = on_node_entries(text, path, &r, &r.tokens[o - 3].text) {
                return Some(items);
            }
        }
        // `User(...).` or `f(...).`: what the call gives.
        let typed = resolve_typed(path, &fixed)?;
        let ret = |st: &str, f: &str| other_struct_return(path, &typed, st, f);
        let name = typed.value_struct_at(k, &|_| None, &ret).or_else(|| {
            let n = &r.tokens[o.checked_sub(1)?].text;
            n.starts_with(|c: char| c.is_ascii_uppercase()).then(|| n.clone())
        })?;
        return members_anywhere(text, path, &r, &name, true, false);
    }
    // `f.` in `[f in fields<T>() -> ...]`.
    if let Some(target) = field_of(&r, k) {
        let items = FIELD_PARTS.iter().map(|label| CompletionItem {
            label: label.to_string(),
            kind: Some(if *label == "of" { CompletionItemKind::METHOD } else { CompletionItemKind::FIELD }),
            detail: Some(field_part(label, &target)),
            documentation: Some(Documentation::MarkupContent(MarkupContent { kind: MarkupKind::Markdown, value: field_part_doc(label) })),
            insert_text: (*label == "of").then(|| "of($1)".to_string()),
            insert_text_format: (*label == "of").then_some(InsertTextFormat::SNIPPET),
            ..Default::default()
        });
        return Some(items.collect());
    }
    // `App.PaymentsEu.Ledger.` (a supervisor's child), `user.address.`: the member's type.
    if let Some((st, Some(f))) = r.remote.get(&k) {
        // `App.Cart.` with `Cart(user_id: _)`: the entry's own functions.
        let keyed = struct_file(path, &r, st).and_then(|(_, tr)| {
            let id = tr.member(st.rsplit('.').next().unwrap_or(st), f)?;
            tr.child_of(id).filter(|c| !c.keys.is_empty()).cloned()
        });
        if let Some(c) = keyed {
            return Some(keyed_items(&c));
        }
        let name = other_struct_return(path, &r, st, f)?;
        return members_anywhere(text, path, &r, &name, true, false);
    }
    // `T.` with `<T: Money>`: the interfaces' functions.
    // (while typing `T.`, `T` alone is not resolved yet: by name)
    let bounded = match r.refs.get(&k) {
        Some(&s) => r.bounds(s).map(|(_, i)| i.join("&")).filter(|i| !i.is_empty()),
        None => tok.text.starts_with(|c: char| c.is_ascii_uppercase()).then(|| r.bound_interfaces(&tok.text, k)).flatten(),
    };
    if let Some(ifs) = bounded {
        return members_anywhere(text, path, &r, &ifs, false, false);
    }
    // `URI.` with `extern elixir module URI { struct URI(...); ... }`: the
    // module's functions (`remote_completions`), not the struct's.
    // (the `.` is cut here, so `URI` alone may read as the struct)
    if r.extern_modules.contains_key(&tok.text) && (k == 0 || r.tokens[k - 1].text != ".") {
        return None;
    }
    // `Constants.` in module Constants: its exports (`remote_completions`).
    if r.refs.get(&k).is_some_and(|&s| r.symbols[s].kind == resolve::SymKind::Module) && (k == 0 || r.tokens[k - 1].text != ".") {
        return None;
    }
    // `User.`: a struct's functions.
    if tok.text.starts_with(|c: char| c.is_ascii_uppercase()) && !r.refs.get(&k).is_some_and(|&s| r.symbols[s].kind != resolve::SymKind::Type) {
        if let Some(items) = members_anywhere(text, path, &r, &tok.text, false, false) {
            return Some(items);
        }
        return None;
    }
    // `state.chat.`: a member found through the type of what is before it.
    if !r.refs.contains_key(&k) && k > 0 && r.tokens[k - 1].text == "." {
        let typed = resolve_typed(path, &fixed)?;
        // `r.value.` with `r: Annotated<Route, F>`: a `Route`'s
        let generic = (|| {
            let recv = *typed.refs.get(&(k.checked_sub(2)?))?;
            let (_, bindings) = potion::typecheck::with_binding_types(|| check(path, &fixed));
            let Some(potion::ast::Type::Struct(st, args)) = binding_type(&typed, &bindings, recv) else { return None };
            let short = st.rsplit('.').next().unwrap_or(st);
            let src = struct_file(path, &typed, st)?.0;
            let params = params_in(&src, short);
            let field_ty = field_type_in(&src, short, &typed.tokens[k].text)?;
            let i = params.iter().position(|p| *p == field_ty)?;
            struct_type_name(args.get(i)?)
        })();
        let name = match generic {
            Some(n) => n,
            None => {
                let sym = *typed.refs.get(&k)?;
                if typed.symbols[sym].kind != resolve::SymKind::Field {
                    return None;
                }
                typed.member_type(sym)?
            }
        };
        return members_anywhere(text, path, &typed, &name, true, false);
    }
    let sym = *r.refs.get(&k)?;
    if let Some(c) = r.child_of(sym).filter(|c| !c.keys.is_empty()) {
        return Some(keyed_items(c));
    }
    if r.symbols[sym].kind == resolve::SymKind::Field {
        let name = r.member_type(sym)?;
        return members_anywhere(text, path, &r, &name, true, false);
    }
    let (_, bindings) = potion::typecheck::with_binding_types(|| check(path, &fixed));
    if binding_type(&r, &bindings, sym).is_some_and(|t| t.is_kind("topic")) {
        return Some(topic_items());
    }
    // A struct value (a server's `state` too), not a running server.
    let mut value = matches!(binding_type(&r, &bindings, sym), Some(potion::ast::Type::Struct(..)));
    let bounded = match binding_type(&r, &bindings, sym) {
        Some(potion::ast::Type::Var(t)) => r.bound_interfaces(t, r.symbols[sym].def),
        _ => None,
    };
    let name = match bounded.or_else(|| binding_type(&r, &bindings, sym).and_then(struct_type_name)) {
        Some(full) => full,
        _ => {
            // Not type-checked (an error elsewhere): the declared type, or
            // the construction it was bound to.
            let def = r.symbols[sym].def;
            let next = |i: usize| r.tokens.get(i).map(|t| t.text.as_str()).unwrap_or("");
            match (next(def + 1), next(def + 2)) {
                (":", t) | ("=", t) if t.starts_with(|c: char| c.is_ascii_uppercase()) => {
                    value = next(def + 1) == ":" || next(def + 3) == "(";
                    t.to_string()
                }
                _ => return None,
            }
        }
    };
    if value {
        if let Some(items) = state_fields(text, path, &r, &name) {
            return Some(items);
        }
    }
    let mut items = members_anywhere(text, path, &r, &name, true, false)?;
    // `r.` with `r: Annotated<Route, F>`: `value: Route`
    if let Some(potion::ast::Type::Struct(_, args)) = binding_type(&r, &bindings, sym) {
        let params = struct_params(path, &r, &name);
        if !args.is_empty() && params.len() == args.len() {
            for i in &mut items {
                if let Some(d) = &i.detail {
                    i.detail = Some(fill_params(d, &params, args));
                }
            }
        }
    }
    Some(items)
}

/// After `state.` in a server (a value of a server's type): its fields.
/// `None` when `name` is not a server.
fn state_fields(text: &str, path: Option<&Path>, r: &resolve::Resolved, name: &str) -> Option<Vec<CompletionItem>> {
    let src = match r.local_struct(name) {
        Some(_) => text.to_string(),
        None => struct_file(path, r, name)?.0,
    };
    let short = name.rsplit('.').next().unwrap_or(name);
    fn servers(syms: Vec<DocumentSymbol>, name: &str, out: &mut Vec<DocumentSymbol>) {
        for s in syms {
            if s.kind == SymbolKind::CLASS && s.name == name {
                out.push(s);
            } else {
                servers(s.children.unwrap_or_default(), name, out);
            }
        }
    }
    // Every part of a partial server: the fields are in the main one.
    let mut found = Vec::new();
    servers(document_symbols(&src), short, &mut found);
    if found.is_empty() {
        return None;
    }
    Some(
        found
            .into_iter()
            .flat_map(|s| s.children.unwrap_or_default())
            .filter(|c| c.kind == SymbolKind::FIELD)
            .map(|c| CompletionItem { label: c.name, kind: Some(CompletionItemKind::FIELD), detail: c.detail, ..Default::default() })
            .collect(),
    )
}

/// Inside `User(`: the struct's fields, as `name: `.
/// At the start of an arm of `match x {`: the cases of `x`'s type, also
/// through a recursive type (`:leaf`, `(:node, _, _, _)`, `folder: Folder`).
/// At an entry of a keyword list whose type is known (`const o: Options = [`,
/// `return [`, an argument of a function of this file): its keys
/// (`port: `, `"x-id": `) and atoms (`:inet`).
fn keyword_completions(text: &str, path: Option<&Path>, tdp: &TextDocumentPositionParams) -> Option<Vec<CompletionItem>> {
    let line0 = tdp.position.line as usize;
    let col = utf16_to_char_col(text.lines().nth(line0)?, tdp.position.character as usize);
    let toks = potion_fmt::tokenize(text).ok()?;
    let toks: Vec<&potion_fmt::Token> = toks.iter().filter(|t| t.kind != potion_fmt::Kind::Comment).collect();
    let before = |t: &potion_fmt::Token| (t.line, t.col + t.text.chars().count()) <= (line0 + 1, col);
    let mut k = toks.iter().rposition(|t| before(t))?;
    // the word being typed (`po`, `:in`)
    // (the typed word's start: an atom's `:` too)
    let mut word_start = col;
    if (matches!(toks[k].kind, potion_fmt::Kind::Word | potion_fmt::Kind::Atom) || toks[k].text == "#") && (toks[k].line, toks[k].col + toks[k].text.chars().count()) == (line0 + 1, col) {
        word_start = toks[k].col;
        k = k.checked_sub(1)?;
    }
    let line_text = text.lines().nth(line0)?;
    {
        // (also inside a word: `:po|rt`)
        let chars: Vec<char> = line_text.chars().collect();
        let mut st = col.min(chars.len());
        while st > 0 && (chars[st - 1].is_alphanumeric() || chars[st - 1] == '_') {
            st -= 1;
        }
        if st > 0 && chars[st - 1] == '#' {
            st -= 1;
        }
        word_start = word_start.min(st);
    }
    let utf16 = |c: usize| line_text.chars().take(c).map(char::len_utf16).sum::<usize>() as u32;
    let replace = Range::new(Position::new(line0 as u32, utf16(word_start)), Position::new(line0 as u32, utf16(col)));
    let edit = |new_text: String| Some(CompletionTextEdit::Edit(TextEdit { range: replace, new_text }));
    // `Keyword.get(options, :` : the atom keys of the list's type
    if k >= 5 && toks[k].text == "," && toks[k - 2].text == "(" && matches!(toks[k - 3].text.as_str(), "get" | "get_all" | "has") && toks[k - 4].text == "." && toks[k - 5].text == "Keyword" {
        let var = toks[k - 1];
        let r = resolve::resolve(text)?;
        let at = r.tokens.iter().position(|t| (t.line, t.col) == (var.line, var.col))?;
        let sym = *r.refs.get(&at)?;
        let ty = declared_type(&r.tokens, r.symbols[sym].def).or_else(|| {
            // from the compiler, with this line left out (the key being typed)
            let mut blank: Vec<&str> = text.split('\n').collect();
            blank[line0] = "";
            let blank = blank.join("\n");
            let (_, bindings) = potion::typecheck::with_binding_types(|| check(path, &blank));
            binding_type(&r, &bindings, sym).map(|t| t.to_string())
        })?;
        let has = toks[k - 3].text == "has";
        let items: Vec<CompletionItem> = keyword_entries(text, path, &ty, 0)?
            .into_iter()
            .filter_map(|(key, ty)| match ty {
                Some(ty) if !key.starts_with('"') => Some(CompletionItem { text_edit: edit(format!("#{key}")), label: format!("#{key}"), detail: Some(ty), kind: Some(CompletionItemKind::ENUM_MEMBER), ..Default::default() }),
                None if has => Some(CompletionItem { text_edit: edit(key.clone()), label: key, kind: Some(CompletionItemKind::ENUM_MEMBER), ..Default::default() }),
                _ => None,
            })
            .collect();
        return (!items.is_empty()).then_some(items);
    }
    if !matches!(toks[k].text.as_str(), "[" | ",") {
        return None;
    }
    // the list's `[`
    let mut d = 0i32;
    let open = loop {
        match toks[k].text.as_str() {
            ")" | "]" | "}" => d += 1,
            "(" | "{" if d == 0 => return None,
            "[" if d == 0 => break k,
            "(" | "[" | "{" => d -= 1,
            ";" => return None,
            _ => {}
        }
        k = k.checked_sub(1)?;
    };
    let tx = |i: usize| toks.get(i).map(|t| t.text.as_str()).unwrap_or("");
    // the type's tokens, from `[from, to)`
    let type_text = |from: usize, to: usize| -> String {
        let mut out = String::new();
        for i in from..to {
            if !out.is_empty() && !matches!(tx(i), "," | ">" | ")" | "]" | ".") && !matches!(tx(i - 1), "<" | "(" | "[" | ".") && tx(i) != "<" {
                out.push(' ');
            }
            out.push_str(tx(i));
            if tx(i) == "," {
                // (a space follows from the next token)
            }
        }
        out
    };
    let expected: String = if open >= 1 && tx(open - 1) == "=" {
        // `const o: Options = [`
        let colon = (0..open - 1).rev().take_while(|&i| !matches!(tx(i), ";" | "{" | "}")).find(|&i| tx(i) == ":" && i >= 2 && matches!(tx(i - 2), "const" | "let"))?;
        type_text(colon + 1, open - 1)
    } else if open >= 1 && tx(open - 1) == "return" {
        // the enclosing function's `): T {`
        let f = (0..open).rev().find(|&i| tx(i) == "function")?;
        let mut d = 0i32;
        let close = (f + 2..open).find(|&i| {
            match tx(i) {
                "(" => d += 1,
                ")" => d -= 1,
                _ => {}
            }
            d == 0 && tx(i) == ")"
        })?;
        if tx(close + 1) != ":" {
            return None;
        }
        let end = (close + 2..open).find(|&i| matches!(tx(i), "{" | "->"))?;
        type_text(close + 2, end)
    } else if open >= 1 && matches!(tx(open - 1), "(" | ",") {
        // an argument: which one, and the callee
        let mut d = 0i32;
        let mut index = 0;
        let mut i = open - 1;
        let paren = loop {
            match tx(i) {
                ")" | "]" | "}" => d += 1,
                "(" if d == 0 => break i,
                "(" | "[" | "{" => d -= 1,
                "," if d == 0 => index += 1,
                ";" => return None,
                _ => {}
            }
            i = i.checked_sub(1)?;
        };
        let name = tx(paren.checked_sub(1)?);
        // `function name(a: A, b: B)` in this file
        let def = (1..toks.len()).find(|&i| tx(i) == name && tx(i - 1) == "function" && tx(i + 1) == "(")?;
        let mut d = 0i32;
        let mut n = 0;
        let mut start = None;
        let mut j = def + 2;
        loop {
            match tx(j) {
                "(" | "[" | "<" => d += 1,
                ")" | "]" | ">" if d > 0 => d -= 1,
                ")" if d == 0 => break,
                "," if d == 0 => n += 1,
                ":" if d == 0 && n == index && start.is_none() => start = Some(j + 1),
                "" => return None,
                _ => {}
            }
            if d == 0 && n > index {
                break;
            }
            j += 1;
        }
        let from = start?;
        // up to the parameter's `,`, `=` or `)`
        let mut d = 0i32;
        let to = (from..j + 1).find(|&i| {
            match tx(i) {
                "(" | "[" | "<" => d += 1,
                ")" | "]" | ">" if d > 0 => d -= 1,
                _ => {}
            }
            d == 0 && matches!(tx(i), "," | ")" | "=")
        })?;
        type_text(from, to)
    } else {
        return None;
    };
    let entries = keyword_entries(text, path, expected.trim(), 0)?;
    let items = entries
        .into_iter()
        .map(|(key, ty)| match ty {
            Some(ty) => CompletionItem {
                text_edit: edit(format!("{key}: ")),
                label: key,
                detail: Some(ty),
                kind: Some(CompletionItemKind::PROPERTY),
                ..Default::default()
            },
            None => CompletionItem { text_edit: edit(key.clone()), label: key, kind: Some(CompletionItemKind::ENUM_MEMBER), ..Default::default() },
        })
        .collect::<Vec<_>>();
    (!items.is_empty()).then_some(items)
}

/// The entries of a keyword list type: (`port`, Some("int")), (`"x-id"`,
/// Some("string")), (`:inet`, None). `ty` is written `[port: int, :inet]`,
/// `list<(:port, int) | :inet>` or names a `type` of this file (or of a
/// project module: `Mod.Options`).
fn keyword_entries(text: &str, path: Option<&Path>, ty: &str, depth: usize) -> Option<Vec<(String, Option<String>)>> {
    if depth > 4 {
        return None;
    }
    // top-level splits of `s` at `sep`
    fn split(s: &str, sep: char) -> Vec<String> {
        let (mut out, mut cur, mut d, mut quoted) = (Vec::new(), String::new(), 0i32, false);
        for c in s.chars() {
            match c {
                '"' => quoted = !quoted,
                '(' | '[' | '<' | '{' if !quoted => d += 1,
                ')' | ']' | '>' | '}' if !quoted => d -= 1,
                c if c == sep && d == 0 && !quoted => {
                    out.push(cur.trim().to_string());
                    cur.clear();
                    continue;
                }
                _ => {}
            }
            cur.push(c);
        }
        if !cur.trim().is_empty() {
            out.push(cur.trim().to_string());
        }
        out
    }
    // the `:` after a key (`port:`, `"a:b":`)
    fn key_colon(e: &str) -> Option<usize> {
        let mut quoted = false;
        for (i, c) in e.char_indices() {
            match c {
                '"' => quoted = !quoted,
                ':' if !quoted && i > 0 => return Some(i),
                _ => {}
            }
        }
        None
    }
    let ty = ty.trim();
    let mut out = Vec::new();
    if let Some(inner) = ty.strip_prefix('[').and_then(|t| t.strip_suffix(']')) {
        for e in split(inner, ',') {
            if e.starts_with('#') {
                out.push((e, None));
            } else if let Some(at) = key_colon(&e) {
                out.push((e[..at].trim().to_string(), Some(e[at + 1..].trim().to_string())));
            }
        }
        return Some(out);
    }
    if let Some(inner) = ty.strip_prefix("list<").and_then(|t| t.strip_suffix('>')) {
        for m in split(inner, '|') {
            if m.starts_with('#') {
                out.push((m, None));
            } else if let Some(tuple) = m.strip_prefix('(').and_then(|t| t.strip_suffix(')')) {
                let parts = split(tuple, ',');
                if let [k, v] = parts.as_slice() {
                    if let Some(atom) = k.strip_prefix('#') {
                        out.push((atom.to_string(), Some(v.clone())));
                    }
                }
            }
        }
        return (!out.is_empty()).then_some(out);
    }
    // a `type` alias: in this file, else `Mod.Name` in the project
    let (module, name) = match ty.rsplit_once('.') {
        Some((m, n)) => (Some(m), n),
        None => (None, ty),
    };
    if !name.chars().all(|c| c.is_alphanumeric() || c == '_') {
        return None;
    }
    let find = |src: &str| -> Option<String> {
        let toks = potion_fmt::tokenize(src).ok()?;
        let at = (1..toks.len()).find(|&i| toks[i].text == name && toks[i - 1].text == "type" && toks.get(i + 1).is_some_and(|t| t.text == "="))?;
        let end = (at + 2..toks.len()).find(|&i| toks[i].text == ";")?;
        let (a, b) = (&toks[at + 2], &toks[end]);
        let lines: Vec<&str> = src.lines().collect();
        // the type's text as written (one or several lines)
        let mut s = String::new();
        for l in a.line..=b.line {
            let line = lines.get(l - 1)?;
            let from = if l == a.line { a.col } else { 0 };
            let to = if l == b.line { b.col } else { line.chars().count() };
            s.push_str(&line.chars().skip(from).take(to.saturating_sub(from)).collect::<String>());
            s.push(' ');
        }
        Some(s)
    };
    let written = match module {
        None => find(text),
        Some(m) => {
            let file = path.and_then(|p| project::module_file(p, m)).or_else(|| lib_file(m))?;
            find(&std::fs::read_to_string(file).ok()?)
        }
    }?;
    keyword_entries(text, path, &written, depth + 1)
}

fn match_case_completions(text: &str, path: Option<&Path>, tdp: &TextDocumentPositionParams) -> Option<Vec<CompletionItem>> {
    use potion::ast::Type;
    let line0 = tdp.position.line as usize;
    let line = text.lines().nth(line0)?;
    let col = utf16_to_char_col(line, tdp.position.character as usize);
    // The word being typed (`:le`), left out so that the file parses.
    let before: String = line.chars().take(col).collect();
    let word = before.chars().rev().take_while(|c| c.is_alphanumeric() || matches!(c, '_' | '#' | '?' | '!' | '(')).count();
    let mut start = col - word;
    let r = resolve::resolve(text)?;
    let tk = |i: usize| r.tokens.get(i).map(|t| t.text.as_str()).unwrap_or("");
    // A clause's start: the word typed is after its `(`.
    if let Some(open) = r.tokens.iter().rposition(|t| (t.line, t.col) < (line0 + 1, col) && t.text == "(") {
        let o = &r.tokens[open];
        if o.line == line0 + 1 && o.col + 1 >= start && open >= 2 && matches!(tk(open - 2), "function" | "call" | "cast") {
            start = o.col + 1;
        }
    }
    let before_cursor = |t: &potion_fmt::Token| (t.line, t.col) < (line0 + 1, start);
    let mut k = r.tokens.iter().rposition(|t| before_cursor(t))?;
    // `function kind(` after the signature `function kind(r: Rect): atom;`
    // (one parameter): the cases of its type.
    let clause_of = (tk(k) == "(" && k >= 2 && matches!(tk(k - 2), "function" | "call" | "cast")).then(|| {
        let name = tk(k - 1);
        let sig = (1..k - 2).rev().find(|&i| tk(i) == name && matches!(tk(i - 1), "function" | "call" | "cast"))?;
        // the parameter's name, when there is one parameter
        let close = { let mut d = 0i32; (sig + 1..k).find(|&i| { match tk(i) { "(" | "[" | "<" => d += 1, ")" | "]" | ">" => d -= 1, _ => {} } d == 0 })? };
        let ends_sig = (close..k).find(|&i| matches!(tk(i), "{" | ";" | "->")).is_some_and(|i| tk(i) == ";");
        let one = !(sig + 2..close).any(|i| tk(i) == ",") && tk(sig + 3) == ":";
        (ends_sig && one).then_some(sig + 2)
    }).flatten();
    if clause_of.is_none() && !matches!(r.tokens[k].text.as_str(), "{" | ",") {
        return None;
    }
    // The `{` of the arms, past the arms before.
    let mut d = 0i32;
    while clause_of.is_none() {
        match r.tokens[k].text.as_str() {
            ")" | "]" | "}" => d += 1,
            "(" | "[" if d == 0 => return None,
            "(" | "[" | "{" if d > 0 => d -= 1,
            "{" => break,
            _ => {}
        }
        k = k.checked_sub(1)?;
    }
    // `match (x) {` (and the old `match x {`)
    let var = if let Some(p) = clause_of {
        p
    } else if k >= 4 && r.tokens[k - 1].text == ")" && r.tokens[k - 3].text == "(" && r.tokens[k - 4].text == "match" {
        k - 2
    } else if k >= 2 && r.tokens[k - 2].text == "match" {
        k - 1
    } else {
        return None;
    };
    let sym = *r.refs.get(&var)?;
    let lines: Vec<&str> = text.lines().collect();
    let edited = |with: &str| {
        let mut ls: Vec<String> = lines.iter().map(|l| l.to_string()).collect();
        let rest: String = line.chars().skip(col).collect();
        ls[line0] = format!("{}{with}{rest}", line.chars().take(start).collect::<String>());
        ls.join("\n")
    };
    let filler = if clause_of.is_some() { "_) -> raise \"\";" } else { "_ -> raise \"\"," };
    // A clause: the signature's parameter type, from the checked module.
    let sig_line = r.tokens[var].line;
    let param_type = |t: &str| -> Option<Type> {
        let m = checked_module(path, t).ok()?;
        fn find(m: &potion::ast::Module, line: usize) -> Option<Type> {
            m.functions
                .iter()
                .find(|f| f.span.line == line && f.params.len() == 1)
                .map(|f| f.params[0].ty.clone())
                .or_else(|| m.structs.iter().find_map(|s| find(s, line)))
        }
        find(&m, sig_line)
    };
    let ty = [text.to_string(), edited(filler), edited("")].iter().find_map(|t| {
        if clause_of.is_some() {
            return param_type(t);
        }
        let r = resolve::resolve(t)?;
        let (_, bindings) = potion::typecheck::with_binding_types(|| check(path, t));
        binding_type(&r, &bindings, sym).cloned()
    })?;
    let short = |full: &str| full.rsplit('.').next().unwrap_or(full).to_string();
    let item = |pattern: String, detail: String| CompletionItem {
        label: pattern.clone(),
        kind: Some(CompletionItemKind::ENUM_MEMBER),
        detail: Some(detail),
        // (a clause: `function kind(:leaf) -> `)
        insert_text: Some(if clause_of.is_some() { format!("{pattern}) -> ") } else { format!("{pattern} -> ") }),
        ..Default::default()
    };
    // Named patterns for the shapes they name: this module's, then Core's
    // (`(#ok, int)` is offered as `Ok(_)`).
    // (the file as it is, else with an arm in place of the word typed)
    let mut patterns: Vec<potion::ast::PatternDecl> = [text.to_string(), edited(filler)]
        .iter()
        .find_map(|t| potion::parser::parse_unresolved(potion::lexer::lex(t).ok()?).ok())
        .map(|m| m.patterns)
        .unwrap_or_default();
    // (All of a name: `Ok(_)` and `Ok()`.)
    let own: Vec<String> = patterns.iter().map(|p| p.name.clone()).collect();
    patterns.extend(potion::builtin::core_unresolved().patterns.iter().filter(|p| p.export && !own.contains(&p.name)).cloned());
    let named = |m: &Type| -> Option<String> {
        use potion::ast::ExprKind;
        if let Type::Pattern(n, args) = m {
            return Some(format!("{n}({})", vec!["_"; args.len()].join(", ")));
        }
        if let Type::AtomLit(a) = m {
            return patterns.iter().find(|p| p.params.is_empty() && matches!(&p.body.kind, ExprKind::Atom(b) if a == b)).map(|p| format!("{}()", p.name));
        }
        let Type::Tuple(ts) = m else { return None };
        patterns.iter().find_map(|p| {
            let ExprKind::Tuple(items) = &p.body.kind else { return None };
            let fits = items.len() == ts.len()
                && items.iter().zip(ts).all(|(e, t)| match (&e.kind, t) {
                    (ExprKind::Atom(a), Type::AtomLit(b)) => a == b,
                    (ExprKind::Var(v), _) => p.params.iter().any(|q| &q.name == v),
                    _ => false,
                });
            fits.then(|| format!("{}({})", p.name, vec!["_"; p.params.len()].join(", ")))
        })
    };
    let items = ty
        .members()
        .into_iter()
        .map(|m| match &m {
            _ if named(&m).is_some() => item(named(&m).unwrap(), m.to_string()),
            Type::AtomLit(_) => item(m.to_string(), m.to_string()),
            Type::Tuple(ts) => {
                let parts: Vec<String> = ts.iter().map(|t| if matches!(t, Type::AtomLit(_)) { t.to_string() } else { "_".into() }).collect();
                item(format!("({})", parts.join(", ")), m.to_string())
            }
            Type::Struct(full, _) => {
                let s = short(full);
                let mut name = s.clone();
                name[..1].make_ascii_lowercase();
                item(format!("{name}: {s}"), format!("struct {full}"))
            }
            _ => {
                let name = match &m {
                    Type::Int | Type::Int64 => "n",
                    Type::Float => "x",
                    Type::String => "s",
                    Type::Bool => "b",
                    Type::Bytes => "data",
                    Type::List(_) => "items",
                    Type::Map(..) => "fields",
                    _ => "value",
                };
                item(format!("{name}: {m}"), m.to_string())
            }
        })
        .collect();
    Some(items)
}

/// Whether the `(` at `open` starts a topic's arguments: `Topic<K, M>(`.
fn topic_arguments_at(tokens: &[potion_fmt::Token], open: usize) -> bool {
    if open == 0 || tokens[open - 1].text != ">" {
        return false;
    }
    let mut d = 0i32;
    for k in (0..open).rev() {
        match tokens[k].text.as_str() {
            ">" => d += 1,
            "<" => {
                d -= 1;
                if d == 0 {
                    return k > 0 && tokens[k - 1].text == "Topic";
                }
            }
            ";" | "{" | "}" => return false,
            _ => {}
        }
    }
    false
}

const ALL_NODES_DOC: &str = "`true`: the topic reaches the processes of every connected node, each node running it (see docs/nodes.md, \"Topics on all nodes\"); `false`, as without it: the processes of its own node.";

fn all_nodes_item() -> CompletionItem {
    CompletionItem {
        label: "all_nodes".into(),
        kind: Some(CompletionItemKind::FIELD),
        detail: Some("bool = false".into()),
        documentation: Some(Documentation::String(ALL_NODES_DOC.into())),
        insert_text: Some("all_nodes: ".into()),
        ..Default::default()
    }
}

fn ctor_completions(text: &str, path: Option<&Path>, tdp: &TextDocumentPositionParams) -> Option<Vec<CompletionItem>> {
    let r = resolve::resolve(text)?;
    let line0 = tdp.position.line as usize + 1;
    let col = utf16_to_char_col(text.lines().nth(line0 - 1).unwrap_or(""), tdp.position.character as usize);
    let mut d = 0i32;
    for k in (0..r.tokens.len()).rev() {
        let t = &r.tokens[k];
        if (t.line, t.col) >= (line0, col) {
            continue;
        }
        match t.text.as_str() {
            ")" | "]" | "}" => d += 1,
            "[" | "{" if d == 0 => return None,
            "(" | "[" | "{" => d -= 1,
            ";" if d == 0 => return None,
            _ => {}
        }
        if d < 0 {
            // `Topic<string, Msg>(`: the topic's one option.
            if topic_arguments_at(&r.tokens, k) {
                let given = r.tokens[k + 1..].iter().take_while(|t| t.text != ")").any(|t| t.text == "all_nodes");
                return Some(if given { Vec::new() } else { vec![all_nodes_item()] });
            }
            let mut name = &r.tokens[k.checked_sub(1)?].text;
            // `Cache.start(`: the server's fields.
            if matches!(name.as_str(), "start" | "start_detached") && k >= 3 && r.tokens[k - 2].text == "." {
                name = &r.tokens[k - 3].text;
            }
            if !name.starts_with(|c: char| c.is_ascii_uppercase()) {
                return None;
            }
            // Not the fields given already (`Duration(hours: 1, `).
            let mut given = Vec::new();
            let mut depth = 0i32;
            for j in k + 1..r.tokens.len() {
                match r.tokens[j].text.as_str() {
                    "(" | "[" | "{" => depth += 1,
                    ")" | "]" | "}" if depth == 0 => break,
                    ")" | "]" | "}" => depth -= 1,
                    ":" if depth == 0 && r.tokens[j - 1].kind == potion_fmt::Kind::Word && matches!(r.tokens[j - 2].text.as_str(), "(" | ",") => {
                        given.push(r.tokens[j - 1].text.clone());
                    }
                    _ => {}
                }
            }
            let mut items = members_anywhere(text, path, &r, name, false, true)?;
            items.retain(|i| !given.contains(&i.label));
            return Some(items);
        }
    }
    None
}

fn remote_completions(text: &str, tdp: &TextDocumentPositionParams) -> Option<Vec<CompletionItem>> {
    let line = text.lines().nth(tdp.position.line as usize).unwrap_or("");
    let col = utf16_to_char_col(line, tdp.position.character as usize);
    let before: String = line.chars().take(col).collect();
    // Drop the partially typed function name, then expect `Ident.`.
    let before = before.trim_end_matches(|c: char| c.is_alphanumeric() || c == '_');
    let before = before.strip_suffix('.')?;
    // `Math.` or `System.Math.`
    let module: String = before
        .chars()
        .rev()
        .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '.')
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    let module = module.trim_start_matches('.').to_string();
    if module.is_empty() || module.starts_with(|c: char| c.is_ascii_digit()) || module.contains("..") {
        return None;
    }
    if module.contains('.') {
        let here = uri_to_path(&tdp.text_document.uri)?;
        return potion_module_completions(text, &here, &module);
    }
    // An extern module declared in this file: its declared functions.
    if let Some(m) = document_symbols(text)
        .into_iter()
        .find(|m| m.name == module && m.detail.as_deref().is_some_and(|d| d.starts_with("extern")))
    {
        return Some(
            m.children
                .unwrap_or_default()
                .into_iter()
                // (not its struct: `URI.` gives functions)
                .filter(|f| f.kind != SymbolKind::STRUCT)
                .map(|f| CompletionItem {
                    label: f.name,
                    kind: Some(CompletionItemKind::FUNCTION),
                    detail: f.detail,
                    ..Default::default()
                })
                .collect(),
        );
    }
    let here = uri_to_path(&tdp.text_document.uri)?;
    if let Some(sm) = project::shared(&here, text).modules.get(&module) {
        return Some(
            sm.functions
                .iter()
                .map(|(f, path)| {
                    let params: Vec<String> =
                        f.params.iter().map(|p| format!("{}: {}", p.name, type_name(&p.ty))).collect();
                    CompletionItem {
                        label: f.name.clone(),
                        kind: Some(CompletionItemKind::FUNCTION),
                        detail: Some(format!(
                            "{}({}): {}",
                            if f.unchecked { "unchecked " } else { "" },
                            params.join(", "),
                            type_name(&f.ret)
                        )),
                        documentation: path
                            .file_name()
                            .map(|n| Documentation::String(format!("extern {} ({})", sm.beam, n.to_string_lossy()))),
                        ..Default::default()
                    }
                })
                .collect(),
        );
    }
    let mut items = potion_module_completions(text, &here, &module).unwrap_or_default();
    items.extend(lib_namespace_items(&module).into_iter().filter(|n| !items.iter().any(|i| i.label == n.label)).collect::<Vec<_>>());
    (!items.is_empty()).then_some(items)
}

/// After `Json.`: the structs and interfaces of lib namespace `Json` in
/// files of their own (`interface Tagged<Tag, Key = #type> for T`).
fn lib_namespace_items(namespace: &str) -> Vec<CompletionItem> {
    let prefix = format!("{namespace}.");
    let mut out = Vec::new();
    for m in potion::builtin::modules() {
        let Some(short) = m.name.strip_prefix(&prefix).filter(|s| !s.contains('.')) else { continue };
        let Some((_, src)) = potion::builtin::source_of(&m.name) else { continue };
        let decl = src.lines().map(str::trim).find(|l| {
            ["interface", "struct", "export struct"].iter().any(|k| l.strip_prefix(k).and_then(|r| r.strip_prefix(' ')).is_some_and(|r| r.starts_with(short)))
        });
        let kind = if decl.is_some_and(|d| d.starts_with("interface")) { CompletionItemKind::INTERFACE } else { CompletionItemKind::STRUCT };
        out.push(CompletionItem {
            label: short.to_string(),
            kind: Some(kind),
            detail: decl.map(|d| d.trim_end_matches(['{', '}', ';', ' ']).trim_end_matches(" {").to_string()),
            ..Default::default()
        });
    }
    out
}

/// Whether `pos` is in the body of a `pure function`.
fn in_pure_function(text: &str, pos: Position) -> bool {
    let Some(r) = resolve::resolve(text) else { return false };
    let here = (pos.line as usize + 1, pos.character as usize);
    let at = |k: usize| r.tokens.get(k).map(|t| (t.line, t.col)).unwrap_or((usize::MAX, 0));
    let txt = |k: usize| r.tokens.get(k).map(|t| t.text.as_str()).unwrap_or("");
    for i in 1..r.tokens.len() {
        if txt(i) != "function" || txt(i - 1) != "pure" {
            continue;
        }
        // the body: `{ ... }` or `-> ...;`, after the parameters
        let mut d = 0i32;
        let mut k = i + 1;
        while k < r.tokens.len() {
            match txt(k) {
                "(" | "[" | "<" => d += 1,
                ")" | "]" | ">" => d -= 1,
                "{" | "->" | ";" if d <= 0 => break,
                _ => {}
            }
            k += 1;
        }
        let end = match txt(k) {
            "{" => {
                let mut d = 0i32;
                let mut e = k;
                while e < r.tokens.len() {
                    match txt(e) {
                        "{" => d += 1,
                        "}" => {
                            d -= 1;
                            if d == 0 {
                                break;
                            }
                        }
                        _ => {}
                    }
                    e += 1;
                }
                e
            }
            "->" => (k..r.tokens.len()).find(|&e| txt(e) == ";").unwrap_or(r.tokens.len()),
            _ => continue,
        };
        // (the end token's own line counts, for a line being typed)
        if at(k) < here && (here <= at(end) || end >= r.tokens.len()) {
            return true;
        }
    }
    false
}

/// A function's detail as completion shows it: pure, or a lib function
/// marked `portable`.
fn callable_from_pure(detail: Option<&str>) -> bool {
    detail.is_some_and(|d| d.split_whitespace().take_while(|w| !w.starts_with(['(', '<'])).any(|w| matches!(w, "pure" | "portable")))
}

/// After `Int.` in a pure function: portable or pure functions, or all of
/// an `extern rust` module of this file.
fn pure_remote_items(text: &str, tdp: &TextDocumentPositionParams, mut items: Vec<CompletionItem>) -> Vec<CompletionItem> {
    let line = text.lines().nth(tdp.position.line as usize).unwrap_or("");
    let col = utf16_to_char_col(line, tdp.position.character as usize);
    let before: String = line.chars().take(col).collect();
    let before = before.trim_end_matches(|c: char| c.is_alphanumeric() || c == '_').strip_suffix('.').unwrap_or("");
    let module: String = before.chars().rev().take_while(|c| c.is_alphanumeric() || *c == '_').collect::<Vec<_>>().into_iter().rev().collect();
    let rust = document_symbols(text).into_iter().any(|m| m.name == module && m.detail.as_deref().is_some_and(|d| d.starts_with("extern rust")));
    if !rust {
        items.retain(|i| !matches!(i.kind, Some(CompletionItemKind::FUNCTION | CompletionItemKind::METHOD)) || callable_from_pure(i.detail.as_deref()));
    }
    items
}

/// After `Math.` / `System.Math.` / `System.`: the exported functions of the
/// Potion module it means, and the modules and namespaces inside the
/// namespace it means.
fn potion_module_completions(text: &str, here: &Path, written: &str) -> Option<Vec<CompletionItem>> {
    let r = resolve::resolve(text)?;
    let modules = project::modules(here);
    let exists = |m: &str| modules.iter().any(|(n, _)| n == m);
    let mut items = Vec::new();
    let full = r.qualify_name(written, &exists);
    if let Some(target) = project::module_file(here, &full).or_else(|| lib_file(&full)) {
        items.extend(module_exports(&target).unwrap_or_default());
    }
    let mut seen = std::collections::HashSet::new();
    for ns in r.candidates(written) {
        let prefix = format!("{ns}.");
        for (name, _) in &modules {
            let Some(rest) = name.strip_prefix(&prefix) else { continue };
            let (seg, is_ns) = match rest.split_once('.') {
                Some((seg, _)) => (seg, true),
                None => (rest, false),
            };
            if seen.insert(seg.to_string()) {
                items.push(CompletionItem {
                    label: seg.to_string(),
                    kind: Some(if is_ns { CompletionItemKind::FOLDER } else { CompletionItemKind::MODULE }),
                    detail: Some(if is_ns { format!("namespace {ns}.{seg}") } else { name.clone() }),
                    ..Default::default()
                });
            }
        }
    }
    (!items.is_empty()).then_some(items)
}

/// After `use ` / `namespace `: the next segment of known namespaces.
fn namespace_completions(text: &str, tdp: &TextDocumentPositionParams, here: Option<&Path>) -> Option<Vec<CompletionItem>> {
    let line = text.lines().nth(tdp.position.line as usize).unwrap_or("");
    let col = utf16_to_char_col(line, tdp.position.character as usize);
    let before: String = line.chars().take(col).collect();
    let typed = before.trim_start().strip_prefix("use ").or_else(|| before.trim_start().strip_prefix("namespace "))?;
    let typed = typed.trim_start();
    if !typed.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '.') {
        return None;
    }
    let prefix = match typed.rfind('.') {
        Some(i) => &typed[..=i],
        None => "",
    };
    let mut seen = std::collections::HashSet::new();
    let mut items = Vec::new();
    // `use Shop.Web.Http.`: the module's functions too (`use ... .text;`).
    if before.trim_start().starts_with("use ") && !prefix.is_empty() {
        let module = &prefix[..prefix.len() - 1];
        if let Some(target) = here.and_then(|h| project::module_file(h, module)).or_else(|| lib_file(module)) {
            items.extend(module_exports(&target).unwrap_or_default().into_iter().filter(|i| i.kind == Some(CompletionItemKind::FUNCTION)));
        }
    }
    for (name, _) in here.map(project::modules).unwrap_or_default() {
        let Some((ns, _)) = name.rsplit_once('.') else { continue };
        let Some(rest) = format!("{ns}.").strip_prefix(prefix).map(str::to_string) else { continue };
        let seg = rest.split('.').next().unwrap_or("").to_string();
        if !seg.is_empty() && seen.insert(seg.clone()) {
            items.push(CompletionItem {
                label: seg.clone(),
                kind: Some(CompletionItemKind::FOLDER),
                detail: Some(format!("namespace {prefix}{seg}")),
                ..Default::default()
            });
        }
    }
    // `use Shop.Web.` also names a module (`use Shop.Web.Http as H;`,
    // `use Shop.Web.Http.text;`).
    if before.trim_start().starts_with("use ") {
        for (name, _) in here.map(project::modules).unwrap_or_default() {
            let Some(rest) = name.strip_prefix(prefix) else { continue };
            if !rest.contains('.') && seen.insert(rest.to_string()) {
                items.push(CompletionItem { label: rest.to_string(), kind: Some(CompletionItemKind::MODULE), detail: Some(name.clone()), ..Default::default() });
            }
        }
    }
    Some(items)
}

/// Module names usable here: short names of modules in this file's
/// namespace and its `use`d ones, and the first segment of every module's
/// full name (a namespace or a module without one).
fn module_completions(text: &str, here: &Path) -> Vec<CompletionItem> {
    let Some(r) = resolve::resolve(text) else { return Vec::new() };
    let own = r.module.as_ref().map(|(n, _)| n.clone());
    let mut seen = std::collections::HashSet::new();
    let mut items = Vec::new();
    let mut push = |label: &str, detail: String, kind: CompletionItemKind| {
        if seen.insert(label.to_string()) {
            items.push(CompletionItem { label: label.to_string(), kind: Some(kind), detail: Some(detail), ..Default::default() });
        }
    };
    // Test files hold only tests; modules in `test/` are for tests only.
    let tests_here = in_test_code(here);
    let modules: Vec<(String, PathBuf)> = project::modules(here)
        .into_iter()
        .filter(|(_, p)| !potion::partial::is_test_file(p) && (tests_here || !in_test_code(p)))
        .collect();
    for (name, _) in &modules {
        if Some(name) == own.as_ref() {
            continue;
        }
        if let Some((ns, short)) = name.rsplit_once('.') {
            if r.namespace.as_deref() == Some(ns) || r.uses.iter().any(|(u, _)| u == ns) {
                push(short, name.clone(), CompletionItemKind::MODULE);
            }
        }
    }
    // `use Shop.Web as W;`, `use Json.decode as read;`
    for (alias, target) in &r.use_as {
        let is_module = modules.iter().any(|(n, _)| n == target);
        push(alias, format!("{target} (use ... as)"), if is_module { CompletionItemKind::MODULE } else { CompletionItemKind::FOLDER });
    }
    for (name, module, function) in &r.use_fns {
        let detail = project::module_file(here, module)
            .or_else(|| lib_file(module))
            .and_then(|t| module_exports(&t))
            .and_then(|items| items.into_iter().find(|i| i.label == *function && i.kind == Some(CompletionItemKind::FUNCTION)))
            .and_then(|i| i.detail)
            .unwrap_or_default();
        let sep = if detail.starts_with('(') { "" } else { " " };
        push(name, format!("{module}.{function}{sep}{detail}").trim_end().to_string(), CompletionItemKind::FUNCTION);
    }
    for (name, _) in modules.iter().filter(|(n, _)| Some(n) != own.as_ref()) {
        match name.split_once('.') {
            Some((first, _)) => push(first, format!("namespace {first}"), CompletionItemKind::FOLDER),
            None => push(name, name.clone(), CompletionItemKind::MODULE),
        }
    }
    items
}

/// Test code: a `*.test.potion` file, or a file in a project's `test/`
/// folder (next to its potion.toml).
fn in_test_code(path: &Path) -> bool {
    potion::partial::is_test_file(path)
        || path.ancestors().skip(1).any(|a| a.file_name().is_some_and(|n| n == "test") && a.parent().is_some_and(|p| p.join("potion.toml").is_file()))
}

/// The exported functions of the Potion module in `target`.
fn module_exports(target: &Path) -> Option<Vec<CompletionItem>> {
    let src = std::fs::read_to_string(target).ok()?;
    // Unresolved: types as written (`Option<T>`, not expanded).
    // (a file that does not parse while it is edited: its constants still)
    let m = potion::lexer::lex(&src).ok().and_then(|tokens| match is_lib_file(target) {
        true => potion::parser::parse_lib(tokens, false).ok(),
        false => potion::parser::parse_unresolved(tokens).ok(),
    });
    // `Files.READ`
    fn consts(syms: Vec<DocumentSymbol>, out: &mut Vec<CompletionItem>) {
        for s in syms {
            match s.kind {
                SymbolKind::MODULE => consts(s.children.unwrap_or_default(), out),
                SymbolKind::CONSTANT if s.detail.as_deref().is_some_and(|d| d.starts_with("export ")) => out.push(CompletionItem {
                    label: s.name,
                    kind: Some(CompletionItemKind::CONSTANT),
                    detail: s.detail.map(|d| d.trim_start_matches("export ").to_string()),
                    ..Default::default()
                }),
                _ => {}
            }
        }
    }
    let mut constants = Vec::new();
    consts(document_symbols(&src), &mut constants);
    let Some(m) = m else {
        return Some(constants.into_iter().chain(exported_patterns(&src)).collect());
    };
    let types = m.types.iter().filter(|d| d.export).map(|d| CompletionItem {
        label: d.name.clone(),
        kind: Some(CompletionItemKind::TYPE_PARAMETER),
        detail: Some(if d.params.is_empty() {
            format!("type = {}", type_name(&d.ty))
        } else {
            format!("type<{}> = {}", d.params.join(", "), type_name(&d.ty))
        }),
        ..Default::default()
    });
    Some(
        types
            .chain(constants)
            .chain(exported_patterns(&src))
            .collect::<Vec<_>>()
            .into_iter()
            .chain(m.functions
            .iter()
            .filter(|f| f.visibility == potion::ast::Visibility::Export && f.handler.is_none() && !f.name.contains('@'))
            .map(|f| {
                let params: Vec<String> =
                    f.params.iter().map(|p| format!("{}: {}", p.name, type_name(&p.ty))).collect();
                CompletionItem {
                    label: f.name.clone(),
                    kind: Some(CompletionItemKind::FUNCTION),
                    detail: Some(format!(
                        "{}{}({}): {}",
                        if f.portable { "portable " } else { "" },
                        if f.pure { "pure " } else { "" },
                        params.join(", "),
                        type_name(&f.ret)
                    )),
                    ..Default::default()
                }
            }))
            .collect(),
    )
}

/// An open document's text, else the file on disk.
/// In a function's `<T: ...>`: `number` (interfaces come with the types).
/// The variables and parameters in scope at the cursor, with their types.
/// The names of this file's variables are put at the cursor in place of
/// the word being typed, `(a, b, ...)`, and those that resolve to a
/// binding before it are the ones in scope (so lambda, `for`, match-arm
/// and spawn-block scopes are the resolver's own).
fn local_completions(text: &str, path: Option<&Path>, pos: Position) -> Vec<CompletionItem> {
    let line0 = pos.line as usize;
    let Some(line) = text.lines().nth(line0) else { return Vec::new() };
    let col = utf16_to_char_col(line, pos.character as usize);
    let chars: Vec<char> = line.chars().collect();
    let word = |c: &char| c.is_alphanumeric() || *c == '_';
    let start = (0..col.min(chars.len())).rev().take_while(|&i| word(&chars[i])).last().unwrap_or(col.min(chars.len()));
    let end = (col.min(chars.len())..chars.len()).take_while(|&i| word(&chars[i])).last().map_or(col.min(chars.len()), |i| i + 1);
    let Some(r0) = resolve::resolve(text) else { return Vec::new() };
    let mut names: Vec<&str> = Vec::new();
    for sym in &r0.symbols {
        if matches!(sym.kind, resolve::SymKind::Variable | resolve::SymKind::Parameter) && sym.name != "_" && !names.contains(&sym.name.as_str()) {
            names.push(&sym.name);
        }
    }
    if names.is_empty() {
        return Vec::new();
    }
    let mut lines: Vec<String> = text.split('\n').map(str::to_string).collect();
    let head: String = chars[..start].iter().collect();
    let tail: String = chars[end..].iter().collect();
    lines[line0] = format!("{head} ({}) {tail}", names.join(", "));
    let probe = lines.join("\n");
    let Some(r) = resolve::resolve(&probe) else { return Vec::new() };
    let head_cols = head.chars().count();
    let Some(open) = r.tokens.iter().position(|t| t.line == line0 + 1 && t.col == head_cols + 1 && t.text == "(") else { return Vec::new() };
    // Types: from the text as it is, else with the line being typed left out.
    let (res, mut bindings) = potion::typecheck::with_binding_types(|| check(path, text));
    if res.is_err() {
        let mut blank: Vec<&str> = text.split('\n').collect();
        blank[line0] = "";
        let blank = blank.join("\n");
        let (res2, b2) = potion::typecheck::with_binding_types(|| check(path, &blank));
        if res2.is_ok() || b2.len() > bindings.len() {
            bindings = b2;
        }
    }
    let mut out = Vec::new();
    for k in (open + 1..open + 2 * names.len()).step_by(2) {
        let Some(&id) = r.refs.get(&k) else { continue };
        let sym = &r.symbols[id];
        if !matches!(sym.kind, resolve::SymKind::Variable | resolve::SymKind::Parameter) || sym.def >= open {
            continue;
        }
        let detail = binding_type(&r, &bindings, id).map(type_name).or_else(|| declared_type(&r.tokens, sym.def));
        out.push(CompletionItem {
            label: sym.name.clone(),
            kind: Some(CompletionItemKind::VARIABLE),
            detail,
            sort_text: Some(format!("0{}", sym.name)),
            ..Default::default()
        });
    }
    out
}

/// `name: T` as written after the name at `def` (a parameter, `let x: T`).
fn declared_type(tokens: &[potion_fmt::Token], def: usize) -> Option<String> {
    if tokens.get(def + 1)?.text != ":" {
        return None;
    }
    let mut out = String::new();
    let mut depth = 0i32;
    for t in &tokens[def + 2..] {
        match t.text.as_str() {
            "(" | "<" | "[" => depth += 1,
            ")" | ">" | "]" if depth > 0 => depth -= 1,
            ")" | "," | "=" | ";" | "{" if depth == 0 => break,
            _ => {}
        }
        match t.text.as_str() {
            "," => out.push_str(", "),
            "|" => out.push_str(" | "),
            x => out.push_str(x),
        }
    }
    (!out.is_empty()).then_some(out)
}

/// Whether token `tok` is in a declaration's `<...>` type parameters.
fn in_type_params(r: &resolve::Resolved, tok: usize) -> bool {
    let mut d = 0i32;
    for k in (0..tok).rev() {
        match r.tokens[k].text.as_str() {
            ">" => d += 1,
            "<" if d == 0 => return k > 0 && r.tokens[k - 1].kind == potion_fmt::Kind::Word && k > 1 && matches!(r.tokens[k - 2].text.as_str(), "function" | "struct" | "type" | "interface" | "server" | "call" | "cast"),
            "<" => d -= 1,
            "(" | ")" | "{" | "}" | ";" | "=" => return false,
            _ => {}
        }
    }
    false
}

/// `provided` as the default of a parameter or field (`store: Store = `),
/// and `once` / `scoped` after the type of an entry of the program's
/// `provide { ... }` block.
fn provide_completions(text: &str, tdp: &TextDocumentPositionParams) -> Vec<CompletionItem> {
    let lines: Vec<&str> = text.lines().collect();
    let l = tdp.position.line as usize;
    let Some(line) = lines.get(l) else { return Vec::new() };
    let col = utf16_to_char_col(line, tdp.position.character as usize);
    let before: String = line.chars().take(col).collect();
    let head = before.trim_end_matches(|c: char| c.is_alphanumeric() || c == '_').trim_end();
    let item = |label: &str, doc: &str| CompletionItem {
        label: label.into(),
        kind: Some(CompletionItemKind::KEYWORD),
        documentation: Some(Documentation::String(doc.into())),
        ..Default::default()
    };
    // `provide { ... }` at the start of a line (a word only there).
    if head.trim().is_empty() {
        return vec![item("provide", PROVIDE_DOC)];
    }
    let declaration = ["function ", "struct ", "server ", "call ", "cast "].iter().any(|w| head.contains(w));
    let open_paren = head.matches('(').count() > head.matches(')').count();
    if head.ends_with('=') && !matches!(head.chars().rev().nth(1), Some('=' | '!' | '<' | '>')) && declaration && open_paren {
        return vec![item("provided", PROVIDED_DOC)];
    }
    // `    Settings: |` in the top-level block that starts with `provide {`.
    let entry_head = head.ends_with(':') && line.starts_with(char::is_whitespace) && head.trim_start().chars().next().is_some_and(|c| c.is_ascii_alphabetic());
    let in_provide = lines[..l]
        .iter()
        .rev()
        .find(|t| !t.trim().is_empty() && !t.starts_with(char::is_whitespace) && !t.starts_with("//"))
        .is_some_and(|t| t.trim_end() == "provide {");
    if entry_head && in_provide && head.matches(':').count() == 1 && !head.contains('(') {
        return vec![item("once", ONCE_DOC), item("scoped", SCOPED_DOC)];
    }
    Vec::new()
}

fn bound_completions(text: &str, tdp: &TextDocumentPositionParams) -> Vec<CompletionItem> {
    let Some(line) = text.lines().nth(tdp.position.line as usize) else { return Vec::new() };
    let col = utf16_to_char_col(line, tdp.position.character as usize);
    let before: String = line.chars().take(col).collect();
    let head = before.trim_end_matches(|c: char| c.is_alphanumeric() || c == '_').trim_end();
    let in_bound = head.ends_with([':', '&'])
        && head.contains("function ")
        && head.rfind('<').is_some_and(|lt| !head[lt..].contains(['>', '(']));
    if !in_bound {
        return Vec::new();
    }
    vec![
        CompletionItem {
            label: "number".into(),
            kind: Some(CompletionItemKind::KEYWORD),
            detail: Some("int, int64, float or number: + - * /, comparisons and casts".into()),
            ..Default::default()
        },
        CompletionItem {
            label: "json".into(),
            kind: Some(CompletionItemKind::KEYWORD),
            detail: Some("a type with a JSON form: Json.decode<T> and Json.encode work on it".into()),
            ..Default::default()
        },
        CompletionItem {
            label: "atom".into(),
            kind: Some(CompletionItemKind::KEYWORD),
            detail: Some("the atom a call writes: E[K] is the type beside it in an E".into()),
            ..Default::default()
        },
    ]
}

/// At the start of a line in a struct that implements interfaces of this
/// file: the functions they need that it does not write yet, ready to fill.
fn missing_interface_functions(text: &str, path: Option<&Path>, tdp: &TextDocumentPositionParams) -> Vec<CompletionItem> {
    let line0 = tdp.position.line as usize;
    let Some(line) = text.lines().nth(line0) else { return Vec::new() };
    let col = utf16_to_char_col(line, tdp.position.character as usize);
    let before: String = line.chars().take(col).collect();
    if !before.trim().chars().all(|c| c.is_alphanumeric() || c == '_') {
        return Vec::new();
    }
    let Some(r) = resolve::resolve(text) else { return Vec::new() };
    let here = (line0 + 1, col);
    let at = |k: usize| r.tokens.get(k).map(|t| (t.line, t.col)).unwrap_or((usize::MAX, 0));
    let Some((name, sd)) = r
        .structs
        .iter()
        .filter(|(_, sd)| matches!(sd.kind, resolve::DeclKind::Struct | resolve::DeclKind::Server) && !sd.implements.is_empty())
        .find(|(_, sd)| at(sd.span.0) < here && here < at(sd.span.1))
    else {
        return Vec::new();
    };
    fn find(syms: &[DocumentSymbol], name: &str) -> Option<DocumentSymbol> {
        syms.iter().find_map(|s| if s.kind == SymbolKind::INTERFACE && s.name == name { Some(s.clone()) } else { find(s.children.as_deref().unwrap_or_default(), name) })
    }
    let mut items = Vec::new();
    for i in &all_interfaces(path, &r, &sd.implements) {
        let Some((itext, ir)) = interface_text(text, path, &r, i) else { continue };
        let Some(id) = ir.local_struct(i) else { continue };
        let Some(entry) = find(&document_symbols(&itext), i) else { continue };
        let r = &ir;
        // The word after `for`: what stands for the struct.
        let Some(f) = (id.span.0..id.span.1).find(|&k| r.tokens[k].text == "for") else { continue };
        let me = r.tokens[f + 1].text.clone();
        // A server writes `export call`/`export cast` with its state first.
        let for_server = me == "server";
        for (fname, sym) in &id.functions {
            let def = r.symbols[*sym].def;
            // Only those without a body: the head ends in `;`.
            let mut d = 0i32;
            let mut e = def + 1;
            while e < r.tokens.len() {
                match r.tokens[e].text.as_str() {
                    "(" | "[" | "<" => d += 1,
                    ")" | "]" | ">" => d -= 1,
                    "{" | "->" | ";" if d == 0 => break,
                    _ => {}
                }
                e += 1;
            }
            if r.tokens.get(e).is_none_or(|t| t.text != ";") || sd.functions.iter().any(|(n, _)| n == fname) {
                continue;
            }
            let Some(sig) = entry.children.as_deref().unwrap_or_default().iter().find(|c| &c.name == fname).and_then(|c| c.detail.clone()) else { continue };
            // `call (key: string): T timeout 1000` (a server interface)
            let (kind, sig) = match sig.split_once(' ').filter(|(k, _)| matches!(*k, "call" | "cast")) {
                Some((k, rest)) => (k.to_string(), rest.to_string()),
                None => ("function".to_string(), sig),
            };
            let server = sd.kind == resolve::DeclKind::Server;
            // A server's function that gives nothing is a `cast`.
            let (kind, sig) = match sig.strip_suffix(": void").or(sig.ends_with(')').then_some(sig.as_str())) {
                Some(head) if server && kind == "function" => ("cast".to_string(), head.to_string()),
                _ => (kind, sig),
            };
            let sig = if server {
                // the state first: in place of the `T` of an ordinary
                // interface, or added to a server interface's call
                let state = format!("state: {name}");
                let inner = sig.strip_prefix('(').unwrap_or(&sig);
                let inner = if for_server {
                    inner.to_string()
                } else {
                    // without the first parameter (the `T`)
                    match inner.find([',', ')']) {
                        Some(e) if inner[e..].starts_with(',') => inner[e + 1..].trim_start().to_string(),
                        Some(e) => inner[e..].to_string(),
                        None => inner.to_string(),
                    }
                };
                let sep = if inner.starts_with(')') { "" } else { ", " };
                let mut s = format!("({state}{sep}{inner}");
                // a cast gives the new state
                if kind == "cast" && !s.ends_with(&format!(": {name}")) {
                    s.push_str(&format!(": {name}"));
                }
                s
            } else {
                sig
            };
            let kind = if server && kind == "function" { "call".to_string() } else { kind };
            // `(s: T): float` → `(s: Circle): float`
            let mut out = String::new();
            let mut word = String::new();
            for ch in sig.chars().chain(std::iter::once(' ')) {
                if ch.is_alphanumeric() || ch == '_' {
                    word.push(ch);
                } else {
                    out.push_str(if word == me { name } else { &word });
                    word.clear();
                    out.push(ch);
                }
            }
            let sig = out.trim_end().to_string();
            items.push(CompletionItem {
                label: format!("export {kind} {fname}"),
                kind: Some(CompletionItemKind::SNIPPET),
                detail: Some(format!("{sig} (for {i})")),
                filter_text: Some(fname.clone()),
                insert_text: Some(format!("export {kind} {fname}{sig} -> ")),
                sort_text: Some(format!("0{fname}")),
                ..Default::default()
            });
        }
    }
    // (replacing the word typed)
    let word = before.chars().rev().take_while(|c| c.is_alphanumeric() || *c == '_').count() as u32;
    for it in &mut items {
        let start = Position::new(tdp.position.line, tdp.position.character - word);
        it.text_edit = Some(CompletionTextEdit::Edit(TextEdit { range: Range::new(start, tdp.position), new_text: it.insert_text.take().unwrap_or_default() }));
    }
    items
}

/// A parameter of a function, as found from a call.
struct Param {
    name: String,
    /// `greeting: string = "Hello"`
    text: String,
    location: Location,
}

struct NamedArgument {
    location: Location,
    text: String,
    function: String,
}

/// The call around `(line0, col)` (a 0-based char column), when it calls a
/// function by name (`greet(`, `counter.add(`, `lists.seq(`): the callee's
/// token, and the arguments already written as (name or `None`) before the
/// cursor and after it.
fn call_at(tokens: &[potion_fmt::Token], line0: usize, col: usize) -> Option<(usize, usize)> {
    let here = (line0 + 1, col);
    let before = tokens.iter().rposition(|t| (t.line, t.col) < here)?;
    let mut d = 0i32;
    let mut k = before;
    loop {
        match tokens[k].text.as_str() {
            ")" | "]" | "}" => d += 1,
            "[" | "{" if d == 0 => return None,
            "(" if d == 0 => break,
            "(" | "[" | "{" => d -= 1,
            ";" if d == 0 => return None,
            _ => {}
        }
        k = k.checked_sub(1)?;
    }
    let callee = k.checked_sub(1)?;
    let t = &tokens[callee];
    // (`User(` is a construction: its fields, elsewhere)
    if t.kind != potion_fmt::Kind::Word || t.text.starts_with(|c: char| c.is_ascii_uppercase()) || KEYWORDS.contains(&t.text.as_str()) {
        return None;
    }
    Some((callee, k))
}

/// The parameters of the function whose name is at `loc` (a definition).
fn params_at(docs: &Docs, loc: &Location) -> Option<Vec<Param>> {
    let path = uri_to_path(&loc.uri)?;
    let text = file_text(docs, &path)?;
    let tokens: Vec<potion_fmt::Token> = potion_fmt::tokenize(&text).ok()?.into_iter().filter(|t| t.kind != potion_fmt::Kind::Comment).collect();
    let lines: Vec<&str> = text.lines().collect();
    let line = lines.get(loc.range.start.line as usize)?;
    let col = utf16_to_char_col(line, loc.range.start.character as usize);
    let name = tokens.iter().position(|t| t.line == loc.range.start.line as usize + 1 && t.col == col)?;
    // Past `<T>` to the `(`.
    let open = (name + 1..tokens.len()).find(|&k| tokens[k].text == "(" || tokens[k].text == "{" || tokens[k].text == ";")?;
    if tokens[open].text != "(" {
        return None;
    }
    let mut out = Vec::new();
    let mut d = 0i32;
    let mut start = open + 1;
    for k in open..tokens.len() {
        let s = tokens[k].text.as_str();
        match s {
            "(" | "[" | "{" | "<" => d += 1,
            ")" | "]" | "}" | ">" => d -= 1,
            _ => {}
        }
        let end = (s == "," && d == 1) || d == 0;
        if end {
            if k > start && tokens[start].kind == potion_fmt::Kind::Word && tokens.get(start + 1).is_some_and(|t| t.text == ":") {
                let (a, b) = (&tokens[start], &tokens[k - 1]);
                let text = if a.line == b.line {
                    lines[a.line - 1].chars().skip(a.col).take(b.col + b.text.chars().count() - a.col).collect()
                } else {
                    tokens[start..k].iter().map(|t| t.text.as_str()).collect::<Vec<_>>().join(" ")
                };
                let l = lines[a.line - 1];
                let c = l.chars().take(a.col).map(char::len_utf16).sum::<usize>() as u32;
                let range = Range::new(Position::new(a.line as u32 - 1, c), Position::new(a.line as u32 - 1, c + a.text.chars().map(char::len_utf16).sum::<usize>() as u32));
                out.push(Param { name: a.text.clone(), text, location: Location { uri: loc.uri.clone(), range } });
            }
            start = k + 1;
        }
        if d == 0 {
            break;
        }
    }
    Some(out)
}

/// `all`, `one` or `run` of a database (see [`database_call_at`]): where
/// lib declares `interface SqlDatabase`.
fn database_definition(docs: &Docs, tdp: &TextDocumentPositionParams) -> Option<Location> {
    let text = docs.get(&tdp.text_document.uri.to_string())?;
    let path = uri_to_path(&tdp.text_document.uri);
    let line0 = tdp.position.line as usize;
    let col = utf16_to_char_col(text.lines().nth(line0).unwrap_or(""), tdp.position.character as usize);
    let item = database_call_at(text, path.as_deref(), line0, col)?;
    // `App.Basket.keys()`: where the entry is listed.
    if item.data == Some(serde_json::json!("keyed")) {
        let tokens: Vec<potion_fmt::Token> = potion_fmt::tokenize(text).ok()?.into_iter().filter(|t| t.kind != potion_fmt::Kind::Comment).collect();
        let k = tokens.iter().position(|t| t.line == line0 + 1 && t.col <= col && col <= t.col + t.text.chars().count() && t.text == item.label)?;
        let receiver = tokens.get(k.checked_sub(2)?)?;
        return callee_definition(docs, &tdp.text_document.uri, text, receiver);
    }
    if item.label == "transaction" && !item.detail.as_deref().is_some_and(|d| d.contains("Fn<SqlDatabase,")) {
        return None;
    }
    let file = lib_file("Core.SqlDatabase")?;
    let lib = file_text_plain(&file)?;
    let tokens: Vec<potion_fmt::Token> = potion_fmt::tokenize(&lib).ok()?.into_iter().filter(|t| t.kind != potion_fmt::Kind::Comment).collect();
    let k = (1..tokens.len()).find(|&k| tokens[k].text == "SqlDatabase" && tokens[k - 1].text == "interface")?;
    Some(Location { uri: path_to_uri(&file)?, range: token_range(&lib, &tokens[k]) })
}

/// Whether the function declared at `loc` is an exported one of an `extern server`.
fn extern_server_function(docs: &Docs, loc: &Location) -> bool {
    extern_server_member(docs, loc) && !extern_server_start(docs, loc)
}

/// Whether the function declared at `loc` is an extern server's `start`.
fn extern_server_start(docs: &Docs, loc: &Location) -> bool {
    let Some(text) = uri_to_path(&loc.uri).and_then(|p| file_text(docs, &p)) else { return false };
    let line = text.lines().nth(loc.range.start.line as usize).unwrap_or("");
    line.chars().skip(utf16_to_char_col(line, loc.range.start.character as usize)).collect::<String>().starts_with("start")
}

/// Whether the function declared at `loc` is one of an `extern server`.
fn extern_server_member(docs: &Docs, loc: &Location) -> bool {
    let Some(text) = uri_to_path(&loc.uri).and_then(|p| file_text(docs, &p)) else { return false };
    let Some(r) = resolve::resolve(&text) else { return false };
    let line = text.lines().nth(loc.range.start.line as usize).unwrap_or("");
    let Some(sym) = r.symbol_at(loc.range.start.line as usize, utf16_to_char_col(line, loc.range.start.character as usize)) else { return false };
    r.structs.values().any(|sd| sd.external && sd.functions.iter().any(|(_, id)| *id == sym))
}

/// Where the function called at `callee` is declared (through the usual
/// go to definition).
fn callee_definition(docs: &Docs, uri: &Uri, text: &str, callee: &potion_fmt::Token) -> Option<Location> {
    let line = text.lines().nth(callee.line - 1)?;
    let character = line.chars().take(callee.col).map(char::len_utf16).sum::<usize>() as u32;
    let tdp = TextDocumentPositionParams { text_document: TextDocumentIdentifier { uri: uri.clone() }, position: Position::new(callee.line as u32 - 1, character) };
    let params = serde_json::to_value(GotoDefinitionParams { text_document_position_params: tdp, work_done_progress_params: Default::default(), partial_result_params: Default::default() }).ok()?;
    let resp = handle_request(docs, Request { id: 0.into(), method: GotoDefinition::METHOD.into(), params });
    match serde_json::from_value::<GotoDefinitionResponse>(resp.result?).ok()? {
        GotoDefinitionResponse::Scalar(l) => Some(l),
        GotoDefinitionResponse::Array(ls) => ls.into_iter().next(),
        _ => None,
    }
}

/// On the name of a named argument (`greet(greeting: "Hi")`): its parameter.
fn named_argument(docs: &Docs, tdp: &TextDocumentPositionParams) -> Option<NamedArgument> {
    let text = docs.get(&tdp.text_document.uri.to_string())?;
    let tokens: Vec<potion_fmt::Token> = potion_fmt::tokenize(text).ok()?.into_iter().filter(|t| t.kind != potion_fmt::Kind::Comment).collect();
    let line0 = tdp.position.line as usize;
    let col = utf16_to_char_col(text.lines().nth(line0)?, tdp.position.character as usize);
    let k = tokens.iter().position(|t| t.line == line0 + 1 && t.col <= col && col <= t.col + t.text.chars().count() && t.kind == potion_fmt::Kind::Word)?;
    if !(tokens.get(k + 1).is_some_and(|t| t.text == ":") && k > 0 && matches!(tokens[k - 1].text.as_str(), "(" | ",")) {
        return None;
    }
    let (callee, _) = call_at(&tokens, line0, tokens[k].col)?;
    let def = callee_definition(docs, &tdp.text_document.uri, text, &tokens[callee])?;
    let p = params_at(docs, &def)?.into_iter().find(|p| p.name == tokens[k].text)?;
    Some(NamedArgument { location: p.location, text: p.text, function: tokens[callee].text.clone() })
}

/// At the start of an argument in a call to a named function: the
/// parameters not given yet, as `name: `.
fn named_argument_completions(docs: &Docs, tdp: &TextDocumentPositionParams) -> Vec<CompletionItem> {
    let Some(text) = docs.get(&tdp.text_document.uri.to_string()) else { return Vec::new() };
    let line0 = tdp.position.line as usize;
    let Some(line) = text.lines().nth(line0) else { return Vec::new() };
    let col = utf16_to_char_col(line, tdp.position.character as usize);
    let before: String = line.chars().take(col).collect();
    let word = before.chars().rev().take_while(|c| c.is_alphanumeric() || *c == '_').count();
    if !before[..before.len() - word].trim_end().ends_with(['(', ',']) {
        return Vec::new();
    }
    let Ok(tokens) = potion_fmt::tokenize(text) else { return Vec::new() };
    let tokens: Vec<potion_fmt::Token> = tokens.into_iter().filter(|t| t.kind != potion_fmt::Kind::Comment).collect();
    let Some((callee, open)) = call_at(&tokens, line0, col - word) else { return Vec::new() };
    let Some(def) = callee_definition(docs, &tdp.text_document.uri, text, &tokens[callee]) else { return Vec::new() };
    // `Rooms.start(` of an extern server: its fields (as a server's), not
    // its `start`'s parameters.
    if tokens[callee].text == "start" && callee >= 2 && tokens[callee - 1].text == "." && extern_server_member(docs, &def) {
        return Vec::new();
    }
    let Some(params) = params_at(docs, &def) else { return Vec::new() };
    // The arguments written: positional ones fill the first parameters.
    let close = {
        let mut d = 0i32;
        (open..tokens.len()).find(|&k| {
            match tokens[k].text.as_str() {
                "(" | "[" | "{" => d += 1,
                ")" | "]" | "}" => d -= 1,
                _ => {}
            }
            d == 0
        }).unwrap_or(tokens.len())
    };
    let here = (line0 + 1, col - word);
    let mut named: Vec<String> = Vec::new();
    let mut positional = 0;
    let mut d = 0i32;
    let mut arg_start = open + 1;
    for k in open + 1..=close.min(tokens.len().saturating_sub(1)) {
        let s = tokens[k].text.as_str();
        let at_end = k == close || (s == "," && d == 0);
        match s {
            "(" | "[" | "{" => d += 1,
            ")" | "]" | "}" if k != close => d -= 1,
            _ => {}
        }
        if at_end {
            let arg = &tokens[arg_start..k];
            // (the argument being typed is not one of them)
            let is_here = arg.first().is_none_or(|t| (t.line, t.col) >= here);
            if !is_here {
                if arg.len() >= 2 && arg[1].text == ":" && arg[0].kind == potion_fmt::Kind::Word {
                    named.push(arg[0].text.clone());
                } else if (arg[0].line, arg[0].col) < here {
                    positional += 1;
                }
            }
            arg_start = k + 1;
        }
    }
    // A method call (`counter.add(`, `p.moved(`): the receiver fills the first.
    let method = callee >= 2 && tokens[callee - 1].text == "." && !tokens[callee - 2].text.starts_with(|c: char| c.is_ascii_uppercase())
        && params.first().is_some_and(|p| p.text.split(':').nth(1).is_some_and(|t| t.trim().starts_with(|c: char| c.is_ascii_uppercase())));
    // `rooms.join(`, `App.Staff.join(`: an extern server's function, whose
    // first parameter (the name) the caller leaves out.
    let method = method || (callee >= 2 && tokens[callee - 1].text == "." && extern_server_function(docs, &def));
    // `x |> greet(...)`: the pipe fills the first, unless an argument is `_`.
    let piped = callee >= 1 && tokens[callee - 1].text == "|>" && !tokens[open..close.min(tokens.len())].iter().any(|t| t.text == "_");
    params
        .iter()
        .skip(positional + method as usize + piped as usize)
        .filter(|p| !named.contains(&p.name))
        .map(|p| CompletionItem {
            label: format!("{}:", p.name),
            kind: Some(CompletionItemKind::FIELD),
            detail: Some(p.text.clone()),
            insert_text: Some(format!("{}: ", p.name)),
            sort_text: Some(format!("0{}", p.name)),
            ..Default::default()
        })
        .collect()
}

fn file_text(docs: &Docs, path: &Path) -> Option<String> {
    let uri = path_to_uri(path)?;
    docs.get(&uri.to_string()).cloned().or_else(|| std::fs::read_to_string(path).ok())
}

type ProjKey = (String, Option<String>);

/// The module or module function (extern or Potion) under the cursor.
fn project_key(docs: &Docs, tdp: &TextDocumentPositionParams) -> Option<ProjKey> {
    let text = docs.get(&tdp.text_document.uri.to_string())?;
    let here = uri_to_path(&tdp.text_document.uri);
    let r = analyze(here.as_deref(), text)?;
    let line0 = tdp.position.line as usize;
    let col = utf16_to_char_col(text.lines().nth(line0).unwrap_or(""), tdp.position.character as usize);
    r.project_key_at(line0, col)
}

const UNIQUE_DOC: &str = "With `unique: true` the annotation goes on one field or function once: a second time is an error.";

/// `unique: ` in `@annotation<Field>(...)`.
fn unique_item() -> CompletionItem {
    CompletionItem {
        label: "unique".into(),
        kind: Some(CompletionItemKind::PROPERTY),
        detail: Some("bool = false".into()),
        insert_text: Some("unique: ".into()),
        documentation: Some(Documentation::String(UNIQUE_DOC.into())),
        ..Default::default()
    }
}

/// Whether token `k` is `unique` of `@annotation<Where>(unique: ...)`.
fn annotation_unique(tokens: &[potion_fmt::Token], k: usize) -> bool {
    let t = |i: usize| tokens.get(i).map_or("", |t| t.text.as_str());
    if t(k) != "unique" || t(k + 1) != ":" || k < 2 || t(k - 1) != "(" || t(k - 2) != ">" {
        return false;
    }
    // back over `<...>` to `annotation` and `@`
    let mut d = 0i32;
    let mut i = k - 2;
    loop {
        match t(i) {
            ">" => d += 1,
            ">>" => d += 2,
            "<" => d -= 1,
            _ => {}
        }
        if d == 0 || i == 0 {
            break;
        }
        i -= 1;
    }
    i >= 2 && t(i - 1) == "annotation" && t(i - 2) == "@"
}

/// In an annotation's arguments, a name (`room`) or `${...}` in a text:
/// the parameters of the function under it (docs/language.md).
fn annotation_parameter_completions(text: &str, tdp: &TextDocumentPositionParams) -> Option<Vec<CompletionItem>> {
    let lines: Vec<&str> = text.lines().collect();
    let line0 = tdp.position.line as usize;
    let line = lines.get(line0)?;
    let col = utf16_to_char_col(line, tdp.position.character as usize);
    let before: String = line.chars().take(col).collect();
    let head = before.trim_start();
    // `@annotation<Field>(`: its one option
    if head.starts_with("@annotation<") && head.contains(">(") && !head.contains("unique") {
        return Some(vec![unique_item()]);
    }
    // `@Http.get(` on this line, still open at the cursor
    let open = head.strip_prefix('@')?.find('(')?;
    if !head[1..1 + open].chars().all(|c| c.is_alphanumeric() || c == '_' || c == '.') {
        return None;
    }
    let args = &head[open + 2..];
    if args.matches('(').count() + args.matches('[').count() < args.matches(')').count() + args.matches(']').count() {
        return None;
    }
    // In a text, only right after `${`.
    let word_start = args.trim_end_matches(|c: char| c.is_alphanumeric() || c == '_');
    let quotes = word_start.matches('"').count() - word_start.matches("\\\"").count();
    if quotes % 2 == 1 && !word_start.ends_with("${") {
        return None;
    }
    // The function under it: its parameter list.
    let rest = lines[line0 + 1..].join("\n");
    let decl = rest.split_inclusive('\n').position(|l| {
        let l = l.trim_start();
        let l = l.trim_start_matches(|c: char| c.is_alphabetic() || c == ' ');
        !l.starts_with('@') && l.contains('(')
    })?;
    let decl_text: String = rest.split_inclusive('\n').skip(decl).collect();
    let k = ["function ", "call ", "cast "].iter().filter_map(|kw| decl_text.find(kw).map(|i| i + kw.len())).min()?;
    let after = &decl_text[k..];
    let paren = after.find('(')?;
    let mut depth = 0i32;
    let mut params = Vec::new();
    let mut cur = String::new();
    for c in after[paren..].chars() {
        match c {
            '(' | '[' | '{' | '<' => {
                depth += 1;
                if depth == 1 {
                    continue;
                }
            }
            ')' | ']' | '}' | '>' if !cur.ends_with('-') => {
                depth -= 1;
                if depth == 0 {
                    params.push(std::mem::take(&mut cur));
                    break;
                }
            }
            ',' if depth == 1 => {
                params.push(std::mem::take(&mut cur));
                continue;
            }
            _ => {}
        }
        cur.push(c);
    }
    // (not the struct of a struct's function, which the annotation never names)
    let earlier = lines[..line0].join("\n");
    let receiver = |p: &String| {
        p.split_once(':').is_some_and(|(_, ty)| {
            let ty = ty.trim();
            ["struct", "server", "partial struct"].iter().any(|kw| earlier.contains(&format!("{kw} {ty}(")) || earlier.contains(&format!("{kw} {ty} {{")))
        })
    };
    let skip = usize::from(params.first().is_some_and(receiver));
    let items: Vec<CompletionItem> = params
        .iter()
        .skip(skip)
        .filter_map(|p| {
            let (name, ty) = p.split_once(':')?;
            let name = name.trim();
            (!name.is_empty() && name != "_").then(|| CompletionItem {
                label: name.to_string(),
                kind: Some(CompletionItemKind::VARIABLE),
                detail: Some(ty.split('=').next().unwrap_or(ty).trim().to_string()),
                documentation: Some(Documentation::String("A parameter of the function under the annotation.".into())),
                ..Default::default()
            })
        })
        .collect();
    (!items.is_empty()).then_some(items)
}

/// How many parameters the first list in a completion's detail has
/// (`export (n: int, acc: int): int` has 2); `None` without one.
fn detail_params(detail: &str) -> Option<usize> {
    let open = detail.find('(')?;
    let (mut d, mut n, mut any) = (0i32, 0usize, false);
    let mut prev = ' ';
    for c in detail[open..].chars() {
        let arrow = c == '>' && prev == '-';
        prev = c;
        match c {
            '(' | '[' | '{' | '<' => d += 1,
            '>' if arrow => {}
            ')' | ']' | '}' | '>' => d -= 1,
            ',' if d == 1 => n += 1,
            c if d >= 1 && !c.is_whitespace() => any = true,
            _ => {}
        }
        if d == 0 {
            break;
        }
    }
    Some(if any { n + 1 } else { 0 })
}

/// Of functions of one name, the one at `tdp`: the (fewest, most)
/// arguments of each of the name, and the most of that one.
fn arity_at(docs: &Docs, tdp: &TextDocumentPositionParams) -> Option<(Vec<(usize, usize)>, usize)> {
    let text = docs.get(&tdp.text_document.uri.to_string())?;
    let here = uri_to_path(&tdp.text_document.uri);
    let line0 = tdp.position.line as usize;
    let col = utf16_to_char_col(text.lines().nth(line0).unwrap_or(""), tdp.position.character as usize);
    let r = analyze(here.as_deref(), text)?;
    let group = |r: &resolve::Resolved, sym: usize| {
        let g = r.arity_group_of(sym)?;
        Some((g.iter().map(|x| (x.0, x.1)).collect::<Vec<_>>(), g.iter().find(|x| x.2 == sym)?.1))
    };
    match r.symbol_at(line0, col) {
        Some(sym) => group(&r, sym),
        None => {
            let (_, _, tr, sym) = remote_target(docs, here.as_deref(), text, line0, col)?;
            group(&tr, sym)
        }
    }
}

/// Of `toks` (naming a function of several of one name, see [`arity_at`]),
/// those that name the same one; all of them for any other `arity`.
fn same_arity(path: &Path, text: &str, r: &resolve::Resolved, toks: Vec<usize>, arity: Option<&(Vec<(usize, usize)>, usize)>) -> Vec<usize> {
    let Some((ranges, most)) = arity else { return toks };
    let uses = std::cell::OnceCell::new();
    toks.into_iter()
        .filter(|&t| match r.arity_most(t, ranges) {
            Some(m) => m == *most,
            // A function value: the one the type checker took.
            None => {
                let uses = uses.get_or_init(|| checked_module(Some(path), text).map(|m| arity_uses(&m)).unwrap_or_default());
                let mut start = t;
                while start >= 2 && r.tokens[start - 1].text == "." && r.tokens[start - 2].kind == potion_fmt::Kind::Word {
                    start -= 2;
                }
                let at = |k: usize| (r.tokens[k].line, r.tokens[k].col + 1);
                uses.iter().any(|u| u.file == 0 && u.name == r.tokens[t].text && u.most == *most && ((u.line, u.col) == at(t) || (u.line, u.col) == at(start)))
            }
        })
        .collect()
}

/// Every file of the project mentioning `key`, with its text, resolution
/// and the tokens that name it.
/// Edits renaming the `use ... as` name at `tdp` (empty when `new_name`
/// does not start as it must); `None` when there is none there.
fn alias_rename(docs: &Docs, tdp: &TextDocumentPositionParams, new_name: &str) -> Option<Vec<TextEdit>> {
    let text = docs.get(&tdp.text_document.uri.to_string())?;
    let r = resolve::resolve(text)?;
    let line = text.lines().nth(tdp.position.line as usize)?;
    let at = r.token_at(tdp.position.line as usize, utf16_to_char_col(line, tdp.position.character as usize))?;
    let name = &r.tokens[at].text;
    let is_alias = r.use_as.iter().any(|(a, _)| a == name) || r.use_fns.iter().any(|(n, _, f)| n == name && n != f);
    if !r.aliased.contains(&at) || !is_alias {
        return None;
    }
    let upper = |s: &str| s.starts_with(|c: char| c.is_uppercase());
    if upper(name) != upper(new_name) {
        return Some(Vec::new());
    }
    Some(
        r.aliased
            .iter()
            .filter(|&&t| r.tokens[t].text == *name)
            .map(|&t| TextEdit { range: token_range(text, &r.tokens[t]), new_text: new_name.to_string() })
            .collect(),
    )
}

/// The `[sql]` schema of the project of `path`, if `text` has a query.
fn sql_schema_of(docs: &Docs, path: &Path, text: &str) -> Option<sqlnav::Schema> {
    if !text.contains("sql\"") {
        return None;
    }
    let open: Vec<(PathBuf, String)> = docs.iter().filter_map(|(u, t)| Some((uri_to_path(&Uri::from_str(u).ok()?)?, t.clone()))).collect();
    sqlnav::schema(path, text, &open)
}

fn sql_definition(docs: &Docs, tdp: &TextDocumentPositionParams) -> Option<Location> {
    let text = docs.get(&tdp.text_document.uri.to_string())?;
    let path = uri_to_path(&tdp.text_document.uri)?;
    let line0 = tdp.position.line as usize;
    let col = utf16_to_char_col(text.lines().nth(line0).unwrap_or(""), tdp.position.character as usize);
    if !sqlnav::in_query(text, line0, col) {
        return None;
    }
    let schema = sql_schema_of(docs, &path, text)?;
    let p = sqlnav::definition(&schema, text, &path, line0, col)?;
    let target = file_text(docs, &p.file)?;
    let line = target.lines().nth(p.line - 1).unwrap_or("");
    let utf16 = |c: usize| line.chars().take(c).map(char::len_utf16).sum::<usize>() as u32;
    let range = Range::new(Position::new(p.line as u32 - 1, utf16(p.col)), Position::new(p.line as u32 - 1, utf16(p.col + p.len)));
    Some(Location { uri: path_to_uri(&p.file)?, range })
}

/// The functions marked `@annotation<...>` in `src`: (module, name,
/// `(params): result`), the module with its namespace.
fn annotation_functions(src: &str) -> Vec<(String, String, String)> {
    let Ok(tokens) = potion_fmt::tokenize(src) else { return Vec::new() };
    let tokens: Vec<potion_fmt::Token> = tokens.into_iter().filter(|t| t.kind != potion_fmt::Kind::Comment).collect();
    let txt = |k: usize| tokens.get(k).map_or("", |t| t.text.as_str());
    let namespace = (txt(0) == "namespace").then(|| {
        let mut n = String::new();
        let mut k = 1;
        while !matches!(txt(k), ";" | "") {
            n.push_str(txt(k));
            k += 1;
        }
        n
    });
    let mut out = Vec::new();
    let mut module: Option<String> = None;
    let mut depth = 0i32;
    for k in 0..tokens.len() {
        match txt(k) {
            "{" => depth += 1,
            "}" => {
                depth -= 1;
                if depth == 0 {
                    module = None;
                }
            }
            "module" if depth == 0 && tokens.get(k + 1).is_some_and(|t| t.kind == potion_fmt::Kind::Word) => {
                let name = txt(k + 1);
                module = Some(namespace.as_ref().map_or(name.to_string(), |n| format!("{n}.{name}")));
            }
            "@" if txt(k + 1) == "annotation" && depth == 1 => {
                let Some(m) = module.clone() else { continue };
                // the function below it: `... function name(params): result`
                let Some(f) = (k..tokens.len()).find(|&j| txt(j) == "function") else { continue };
                let Some(open) = (f..tokens.len()).find(|&j| txt(j) == "(") else { continue };
                let end = (open..tokens.len()).find(|&j| matches!(txt(j), "->" | "{" | ";")).unwrap_or(tokens.len());
                let mut sig = String::new();
                for j in open..end {
                    let t = txt(j);
                    if !sig.is_empty() && !matches!(t, "," | ")" | ":" | "(" | "<" | ">" | ".") && !sig.ends_with(['(', '<', '.']) {
                        sig.push(' ');
                    }
                    sig.push_str(t);
                    if t == ":" || t == "," {
                        sig.push(' ');
                    }
                }
                out.push((m, txt(f + 1).to_string(), sig.replace("  ", " ")));
            }
            _ => {}
        }
    }
    out
}

/// After `@`: the functions marked `@annotation<...>` (as this file reaches
/// them), and Core's `annotation`, `deprecated` and `validates`.
fn annotation_completions(text: &str, here: Option<&Path>, tdp: &TextDocumentPositionParams) -> Option<Vec<CompletionItem>> {
    let line = text.lines().nth(tdp.position.line as usize)?;
    let col = utf16_to_char_col(line, tdp.position.character as usize);
    let chars: Vec<char> = line.chars().take(col).collect();
    let mut k = chars.len();
    while k > 0 && (chars[k - 1].is_alphanumeric() || chars[k - 1] == '_' || chars[k - 1] == '.') {
        k -= 1;
    }
    if k == 0 || chars[k - 1] != '@' {
        return None;
    }
    let r = resolve::resolve(text);
    let mut items: Vec<CompletionItem> = Vec::new();
    let mut push = |label: String, detail: String| {
        if !items.iter().any(|i| i.label == label) {
            items.push(CompletionItem { label, kind: Some(CompletionItemKind::FUNCTION), detail: Some(detail), ..Default::default() });
        }
    };
    push("annotation".into(), "Core.annotation<Where>(unique: bool = false): marks a function as an annotation".into());
    push("validates".into(), "Core.validates(...): marks a function that validates the annotations named".into());
    push("no_side_effects".into(), "Core.no_side_effects(): an extern function that only computes its result".into());
    push("embed".into(), "Core.embed(path: string): gives a constant without a value the content of a file".into());
    push("deprecated".into(), "Core.deprecated(message: string): each call warns".into());
    // The module whose block the place is in (its own functions bare).
    let inside_module = {
        let line0 = tdp.position.line as usize + 1;
        let toks = potion_fmt::tokenize(text).unwrap_or_default();
        let mut depth = 0i32;
        let mut top: Option<(String, String)> = None;
        let mut current = None;
        for (j, t) in toks.iter().enumerate() {
            if t.line > line0 {
                break;
            }
            match t.text.as_str() {
                "{" => {
                    if depth == 0 {
                        current = top.clone();
                    }
                    depth += 1;
                }
                "}" => {
                    depth -= 1;
                    if depth == 0 {
                        current = None;
                    }
                }
                w if depth == 0 && matches!(w, "module" | "struct" | "server" | "supervisor" | "interface") => {
                    top = toks.get(j + 1).map(|n| (w.to_string(), n.text.clone()));
                }
                _ => {}
            }
        }
        current.filter(|(k, _)| k == "module").map(|(_, n)| n)
    };
    let own = r.as_ref().and_then(|r| r.module.as_ref().map(|(n, _)| n.clone())).filter(|n| inside_module.as_deref().is_some_and(|m| n.rsplit('.').next() == Some(m)));
    let mut found: Vec<(String, String, String)> = annotation_functions(text);
    if let Some(here) = here {
        for (_, path) in project::modules(here) {
            if path != here {
                if let Some(src) = file_text_plain(&path) {
                    found.extend(annotation_functions(&src));
                }
            }
        }
    }
    found.extend(["Allow", "Json"].iter().filter_map(|m| lib_file(m)).filter_map(|p| file_text_plain(&p)).flat_map(|s| annotation_functions(&s)));
    for (module, f, sig) in found {
        let detail = format!("{module}.{f}{sig}");
        // as this file writes it: its own module's bare; a used function by
        // its name; through `use M as X`; by the short name in reach
        if own.as_deref() == Some(module.as_str()) || own.as_deref().is_some_and(|o| o.rsplit('.').next() == Some(module.as_str())) {
            push(f.clone(), detail.clone());
            continue;
        }
        let Some(r) = &r else { push(format!("{module}.{f}"), detail); continue };
        for (name, m, func) in &r.use_fns {
            if *m == module && *func == f {
                push(name.clone(), detail.clone());
            }
        }
        let mut label = module.clone();
        for (alias, target) in &r.use_as {
            if let Some(rest) = module.strip_prefix(target.as_str()) {
                label = format!("{alias}{rest}");
            }
        }
        if let Some((ns, short)) = module.rsplit_once('.') {
            if r.namespace.as_deref() == Some(ns) || r.uses.iter().any(|(u, _)| u == ns) {
                label = short.to_string();
            }
        }
        push(format!("{label}.{f}"), detail);
    }
    Some(items)
}

fn sql_completions(docs: &Docs, text: &str, tdp: &TextDocumentPositionParams) -> Option<Vec<CompletionItem>> {
    let path = uri_to_path(&tdp.text_document.uri)?;
    let line0 = tdp.position.line as usize;
    let col = utf16_to_char_col(text.lines().nth(line0).unwrap_or(""), tdp.position.character as usize);
    if !sqlnav::in_query(text, line0, col) {
        return None;
    }
    let schema = sql_schema_of(docs, &path, text)?;
    let items = sqlnav::completions(&schema, text, line0, col)?;
    Some(
        items
            .into_iter()
            .map(|(label, detail, table)| CompletionItem {
                label,
                kind: Some(if table { CompletionItemKind::STRUCT } else { CompletionItemKind::FIELD }),
                detail: Some(detail),
                ..Default::default()
            })
            .collect(),
    )
}

fn project_occurrences(
    docs: &Docs,
    here: &Path,
    key: &ProjKey,
) -> Vec<(PathBuf, String, resolve::Resolved, Vec<usize>)> {
    let mut files = project::files(here);
    if !files.iter().any(|f| f == here) {
        files.push(here.to_path_buf());
    }
    files
        .into_iter()
        .filter_map(|path| {
            let text = file_text(docs, &path)?;
            let r = analyze(Some(&path), &text)?;
            let toks = r.project_occurrences(key);
            (!toks.is_empty()).then_some((path, text, r, toks))
        })
        .collect()
}

/// `t` as programs write it: `Iterable<int>`, not `Core.Iterable<int>`.
fn type_name(t: &potion::ast::Type) -> String {
    potion::builtin::short_names(&t.to_string())
}

// ---------- hover ----------

/// The type of the name under the cursor: a variable or parameter (as the
/// compiler bound it, narrowed by its pattern), a function's signature, or a
/// type declaration.
fn hover(docs: &Docs, path: Option<&Path>, text: &str, line0: usize, col: usize) -> Option<Hover> {
    let mut shown = hover_full_names(docs, path, text, line0, col)?;
    if let HoverContents::Markup(m) = &mut shown.contents {
        m.value = potion::builtin::short_names(&m.value);
    }
    Some(shown)
}

/// [`hover`] with `Core.Iterable` for the lib's `Iterable`.
fn hover_full_names(docs: &Docs, path: Option<&Path>, text: &str, line0: usize, col: usize) -> Option<Hover> {
    let declared = hover_declared(docs, path, text, line0, col);
    let Some((name, ty, range)) = narrowed_at(path, text, line0, col) else { return declared };
    // `port: int | #none`, `User.email: string | #none = #none`: as declared
    let was = declared.as_ref().and_then(|h| match &h.contents {
        HoverContents::Markup(m) => {
            let code = m.value.strip_prefix("```potion\n")?.lines().next()?;
            let (_, ty) = code.split_once(": ")?;
            Some(ty.split(" = ").next().unwrap_or(ty).to_string())
        }
        _ => None,
    });
    let ty = ty.to_string();
    let mut value = format!("```potion\n{name}: {ty}\n```");
    if let Some(was) = was.filter(|w| *w != ty) {
        value.push_str(&format!("\n\nNarrower here, after a check or an assignment: declared `{was}`."));
    }
    Some(Hover { contents: HoverContents::Markup(MarkupContent { kind: MarkupKind::Markdown, value }), range: Some(range) })
}

/// What is read at (0-based line, char column) with a type narrower than
/// declared there: its text as written (`port`, `user.email`), that type,
/// and the range of the hovered name.
fn narrowed_at(path: Option<&Path>, text: &str, line0: usize, col: usize) -> Option<(String, potion::ast::Type, Range)> {
    // (the code in `${...}` too)
    let r = resolve::resolve(text)?;
    let toks = &r.tokens;
    let k = r.token_at(line0, col).filter(|&k| toks[k].kind == potion_fmt::Kind::Word)?;
    let (_, narrowed) = potion::typecheck::with_narrowed_types(|| check(path, text));
    if narrowed.is_empty() {
        return None;
    }
    // `port`, then `user.email` from `user` (and `a.b.c` further back).
    let mut start = k;
    let mut name = toks[k].text.clone();
    loop {
        let (line, col1) = (toks[start].line, toks[start].col + 1);
        if let Some(b) = narrowed.iter().rev().find(|b| b.name == name && b.span.line == line && b.span.col == col1) {
            return Some((name, b.ty.clone(), token_range(text, &toks[k])));
        }
        if start < 2 || toks[start - 1].text != "." || toks[start - 2].kind != potion_fmt::Kind::Word {
            return None;
        }
        start -= 2;
        name = format!("{}.{name}", toks[start].text);
    }
}

/// What a field of `fields<T>()` has: declared in lib/Core/Field.potion.
const FIELD_PARTS: [&str; 3] = ["name", "type", "of"];

/// lib/Core/Field.potion, and where it declares `part`.
fn field_part_target(part: &str) -> Option<(PathBuf, String, resolve::Resolved, usize)> {
    let path = lib_file("Core.Field")?;
    let text = file_text_plain(&path)?;
    let r = resolve::resolve(&text)?;
    let sym = r.member("Field", part)?;
    Some((path, text, r, sym))
}

/// The documentation of `part` there: above `of`, and for a field its item in
/// the struct's own, "- `f.type` is ...".
fn field_part_doc(part: &str) -> String {
    let Some((_, text, r, sym)) = field_part_target(part) else { return String::new() };
    if part == "of" {
        return doc_comment(&text, &r, sym).trim().to_string();
    }
    let start = format!("- `f.{part}`");
    let mut lines = text.lines().filter_map(|l| l.strip_prefix("///")).map(str::trim).skip_while(|l| !l.starts_with(&start));
    let first = lines.next().unwrap_or_default().trim_start_matches("- ");
    let item: Vec<&str> = std::iter::once(first).chain(lines.take_while(|l| !l.is_empty() && !l.starts_with("- "))).collect();
    item.join(" ").trim_end_matches([',', '.']).to_string()
}

/// `f.name`, `f.type`, `f.of`: the part at token `k`, and the `T` of
/// `fields<T>()`.
fn field_part_at(r: &resolve::Resolved, k: usize) -> Option<(&'static str, String)> {
    if k < 2 || r.tokens[k - 1].text != "." {
        return None;
    }
    let part = FIELD_PARTS.into_iter().find(|p| *p == r.tokens[k].text)?;
    Some((part, field_of(r, k - 2)?))
}

/// `type: FieldType<T>`, as a declaration would say it.
fn field_part(part: &str, target: &str) -> String {
    match part {
        "name" => "name: string".to_string(),
        "type" => format!("type: FieldType<{target}>"),
        _ => format!("of(value: {target}): the field's type"),
    }
}

/// The `T` of `fields<T>()` when token `k` is a name that stands for one of
/// its fields: `f` in `[f in fields<T>() -> f.name]`.
fn field_of(r: &resolve::Resolved, k: usize) -> Option<String> {
    let def = r.symbols[*r.refs.get(&k)?].def;
    let text = |i: usize| r.tokens.get(i).map_or("", |t| t.text.as_str());
    if (text(def + 1), text(def + 2), text(def + 3)) != ("in", "fields", "<") {
        return None;
    }
    let rest = &r.tokens[def + 4..];
    let close = rest.iter().position(|t| t.text == ">")?;
    Some(rest[..close].iter().map(|t| t.text.as_str()).collect())
}

/// Hover on `f`, `f.name`, `f.type` or `f.of` of `[f in fields<T>() -> ...]`:
/// the declaration to show, and its documentation.
fn field_hover(r: &resolve::Resolved, k: usize) -> Option<(String, String)> {
    if let Some(target) = field_of(r, k) {
        return Some((format!("{}: Field<{target}>", r.tokens[k].text), format!("A field of `{target}`, the struct that implements the interface: `f.name`, `f.type` and `f.of(value)`.")));
    }
    let (part, target) = field_part_at(r, k)?;
    Some((field_part(part, &target), field_part_doc(part)))
}

const PROVIDE_DOC: &str = "`provide { Type: value, ... }`: what `= provided` parameters and fields are filled with, by their type (`Type as Name:` for a second one). A project has one at the top of a file; a package's is for its own code, and for programs that provide nothing. As a statement it replaces `scoped` entries until its block ends (in a test, any entry).";
const PROVIDE_STRUCT_DOC: &str = "Marked `provide`: the value for its own type and for the interfaces it implements, where the program's `provide` block has no entry. All the marked ones together are a `list<I>`.";
const PROVIDE_CHILD_DOC: &str = "Marked `provide`: this server is the value for its interfaces and for `server<...>`, where the program's `provide` block has no entry.";
const ONCE_DOC: &str = "`once`: built at the first use and kept for the whole program (one on each node).";
const SCOPED_DOC: &str = "`scoped`: a `provide` statement may replace it until its block ends, in this process and the tasks it starts.";
const PROVIDED_DOC: &str = "`provided`: left out, this parameter or field takes the value the program's `provide` block has for its type, or else the package's. `provided Name` takes the entry `Type as Name`; `provided ?? value` has a value of its own for a program that provides none.";

/// The source text of a `provide` entry (its lines joined).
fn provide_entry_text(r: &resolve::Resolved, text: &str, e: &resolve::ProvideEntry) -> String {
    let (a, b) = (&r.tokens[e.first], &r.tokens[e.last]);
    let lines: Vec<&str> = text.lines().collect();
    let mut out = String::new();
    for l in a.line..=b.line {
        let chars: Vec<char> = lines.get(l - 1).unwrap_or(&"").chars().collect();
        let from = if l == a.line { a.col.min(chars.len()) } else { 0 };
        let to = if l == b.line { (b.col + b.text.chars().count()).min(chars.len()) } else { chars.len() };
        let part: String = chars[from..to.max(from)].iter().collect();
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(part.trim());
    }
    out
}

/// Hover on the words of provided values: `provide` (a block, a marked
/// struct or supervisor child), `once` and `scoped` in an entry, `provided`
/// in a default, and an entry's name.
fn provide_hover(text: &str, line0: usize, col: usize) -> Option<Hover> {
    let words = ["provide", "provided", "once", "scoped"];
    let toks: Vec<potion_fmt::Token> = potion_fmt::tokenize(text).ok()?.into_iter().filter(|t| t.kind != potion_fmt::Kind::Comment).collect();
    let k = toks.iter().position(|t| t.kind == potion_fmt::Kind::Word && t.line == line0 + 1 && col >= t.col && col <= t.col + t.text.chars().count())?;
    let t = &toks[k];
    let r = resolve::resolve(text);
    let show = |code: Option<String>, doc: &str| {
        let mut value = code.map(|c| format!("```potion\n{c}\n```\n\n")).unwrap_or_default();
        value.push_str(doc);
        Some(Hover { contents: HoverContents::Markup(MarkupContent { kind: MarkupKind::Markdown, value }), range: Some(token_range(text, t)) })
    };
    let at = |q: usize| toks.get(q).map_or("", |t| t.text.as_str());
    // The entry of the program's block for a type and name.
    let entry = |ty: &str, name: Option<&str>| -> Option<String> {
        let r = r.as_ref()?;
        let e = r.provides.iter().find(|e| e.top && e.ty == ty && e.name.as_deref() == name)?;
        Some(format!("provide {{ {} }}", provide_entry_text(r, text, e)))
    };
    // (`provide` or `provided` as a name: a parameter, a variable)
    let named = r.as_ref().and_then(|r| r.token_at(line0, col).filter(|&rk| r.tokens[rk].line == t.line && r.tokens[rk].col == t.col).and_then(|rk| r.refs.get(&rk)).map(|&s| r.symbols[s].kind != resolve::SymKind::Provided));
    if named == Some(true) {
        return None;
    }
    let starts = k == 0 || matches!(at(k - 1), "{" | "}" | ";");
    if !words.contains(&t.text.as_str()) {
        // `Audit` of `Log as Audit:` or of `= provided Audit`.
        let r = r.as_ref()?;
        let rk = r.token_at(line0, col)?;
        let sym = &r.symbols[*r.refs.get(&rk)?];
        if sym.kind != resolve::SymKind::Provided {
            return None;
        }
        let e = r.provides.iter().find(|e| e.name.as_deref() == Some(sym.name.as_str()) && (e.first..=e.last).contains(&sym.def))?;
        return show(Some(format!("provide {{ {} }}", provide_entry_text(r, text, e))), "A provided value by name: `= provided Name` takes it.");
    }
    match t.text.as_str() {
        "provide" if at(k + 1) == "{" && starts => show(None, PROVIDE_DOC),
        "provide" if matches!(at(k + 1), "struct" | "partial") => show(None, PROVIDE_STRUCT_DOC),
        "provide" if k > 0 && matches!(at(k - 1), "{" | ";") && toks.get(k + 1).is_some_and(|n| n.kind == potion_fmt::Kind::Word) => show(None, PROVIDE_CHILD_DOC),
        "once" | "scoped" if k > 0 && at(k - 1) == ":" => {
            let r = r.as_ref()?;
            let rk = r.tokens.iter().position(|u| u.line == t.line && u.col == t.col)?;
            r.provides.iter().find(|e| e.mode.as_deref() == Some(t.text.as_str()) && (e.first..=e.last).contains(&rk))?;
            show(None, if t.text == "once" { ONCE_DOC } else { SCOPED_DOC })
        }
        "provided" if k > 0 && at(k - 1) == "=" => {
            // The type: back from `=` to the `:` outside brackets.
            let mut q = k - 1;
            let mut depth = 0i32;
            while q > 0 {
                q -= 1;
                match at(q) {
                    ")" | "]" | ">" => depth += 1,
                    "(" | "[" | "<" => depth -= 1,
                    ":" if depth == 0 => break,
                    "," | "{" if depth == 0 => return show(None, PROVIDED_DOC),
                    _ => {}
                }
            }
            let mut ty = String::new();
            for u in &toks[q + 1..k - 1] {
                ty.push_str(&u.text);
                if u.text == "," {
                    ty.push(' ');
                }
            }
            let name = toks.get(k + 1).filter(|n| n.kind == potion_fmt::Kind::Word && !matches!(at(k + 2), "." | "(")).map(|n| n.text.as_str());
            show(entry(&ty, name), PROVIDED_DOC)
        }
        _ => None,
    }
}

fn hover_declared(docs: &Docs, path: Option<&Path>, text: &str, line0: usize, col: usize) -> Option<Hover> {
    if let Some(h) = provide_hover(text, line0, col) {
        return Some(h);
    }
    // In `sql"..."`: what the name is in the schema.
    if let Some(value) = path.filter(|_| sqlnav::in_query(text, line0, col)).and_then(|p| sqlnav::hover(&sql_schema_of(docs, p, text)?, text, line0, col)) {
        return Some(Hover { contents: HoverContents::Markup(MarkupContent { kind: MarkupKind::Markdown, value }), range: None });
    }
    // `r"\d+"`: the sigil's declaration in Core.
    if let Some(sigil) = sigil_at(text, line0, col) {
        let shown = sigil_hover(&sigil)?;
        let (code, doc) = shown.split_once("\n\n").unwrap_or((&shown, ""));
        let mut value = format!("```potion\n{code}\n```");
        if !doc.is_empty() {
            value.push_str("\n\n");
            value.push_str(doc);
        }
        return Some(Hover { contents: HoverContents::Markup(MarkupContent { kind: MarkupKind::Markdown, value }), range: None });
    }
    let r = resolve_typed(path, text)?;
    let tok = r.token_at(line0, col)?;
    let range = Some(token_range(text, &r.tokens[tok]));
    // `App.Db.all<User>(...)`: a database's call, which lib does not declare.
    let db_call = database_call_at(text, path, line0, col);
    // `Json.decode<User>(`: the type arguments given, put in.
    let given = type_arguments_at(&r.tokens, tok);
    // `shown`: the code line, then (after a blank line) its doc comment.
    let markdown = |shown: String| {
        let shown = match &given {
            Some(args) => fill_type_arguments(&shown, args),
            None => shown,
        };
        let (code, doc) = shown.split_once("\n\n").unwrap_or((&shown, ""));
        let mut value = format!("```potion\n{code}\n```");
        if !doc.is_empty() {
            value.push_str("\n\n");
            value.push_str(doc);
        }
        Hover { contents: HoverContents::Markup(MarkupContent { kind: MarkupKind::Markdown, value }), range }
    };
    // `Old` of `use Legacy as Old;` / `Old.Math`, where it names a namespace
    // (a module's alias shows the module).
    if r.aliased.contains(&tok) && !r.remote.get(&tok).is_some_and(|(_, f)| f.is_some()) {
        let name = &r.tokens[tok].text;
        if let Some((_, target)) = r.use_as.iter().find(|(a, _)| a == name) {
            let is_module = path.is_some_and(|p| project::module_file(p, target).is_some()) || lib_file(target).is_some();
            if !is_module {
                return Some(markdown(format!("namespace {target}\n\n`use {target} as {name};`")));
            }
        }
    }
    // `@annotation<Field>(unique: true)`
    if annotation_unique(&r.tokens, tok) {
        return Some(markdown(format!("unique: bool = false\n\n{UNIQUE_DOC}")));
    }
    // `f`, `f.name`, `f.type` in `[f in fields<T>() -> ...]`.
    if let Some(shown) = field_hover(&r, tok) {
        let value = format!("```potion\n{}\n```\n\n{}", shown.0, shown.1).trim_end().to_string();
        return Some(Hover { contents: HoverContents::Markup(MarkupContent { kind: MarkupKind::Markdown, value }), range });
    }
    // `annotations<Route, Fn<..., Request, Reply>>(c)` and
    // `annotations<string, Field, T>()`: the list the compiler gives.
    if r.tokens[tok].text == "annotations" && r.lib_calls.get(&tok).is_some_and(|(m, _)| m == "Core") {
        if let Some(args) = given.as_ref().filter(|a| a.len() == 2 || a.len() == 3) {
            let doc = remote_target(docs, path, text, line0, col).map(|(_, tt, tr, sym)| doc_comment(&tt, &tr, sym)).unwrap_or_default();
            let (v, w) = (&args[0], &args[1]);
            // (An annotation of a field has nothing to call.)
            let c = if w == "Field" { "void" } else { w };
            let code = if args.len() == 3 {
                format!("annotations<{v}, {w}, {}>(): list<Annotated<{v}, {c}>>", args[2])
            } else {
                format!("annotations<{v}, {w}>(value: unknown): list<Annotated<{v}, {c}>>")
            };
            let value = format!("```potion\n{code}\n```{doc}");
            return Some(Hover { contents: HoverContents::Markup(MarkupContent { kind: MarkupKind::Markdown, value }), range });
        }
    }
    // `fields<T>()`: its fields are those of `T`.
    if r.tokens[tok].text == "fields" && r.lib_calls.get(&tok).is_some_and(|(m, _)| m == "Core") {
        if let Some([t]) = given.as_deref() {
            let doc = remote_target(docs, path, text, line0, col).map(|(_, tt, tr, sym)| doc_comment(&tt, &tr, sym)).unwrap_or_default();
            let value = format!("```potion\nfields<{t}>(): list<Field<{t}>>\n```{doc}");
            return Some(Hover { contents: HoverContents::Markup(MarkupContent { kind: MarkupKind::Markdown, value }), range });
        }
    }
    // `Topic<string, Msg>(all_nodes: true)`
    if r.tokens[tok].text == "all_nodes" && r.tokens.get(tok + 1).is_some_and(|t| t.text == ":") {
        let open = (0..tok).rev().find(|&k| r.tokens[k].text == "(");
        if open.is_some_and(|o| topic_arguments_at(&r.tokens, o)) {
            return Some(markdown(format!("all_nodes: bool = false\n\n{ALL_NODES_DOC}")));
        }
    }
    // `App.on(node)`: another node's `App`.
    if r.tokens[tok].text == "on" && tok >= 2 && r.tokens[tok - 1].text == "." && r.tokens.get(tok + 1).is_some_and(|t| t.text == "(") {
        let sup = &r.tokens[tok - 2].text;
        let known = r.refs.get(&(tok - 2)).is_some_and(|&s| r.local_struct(&r.symbols[s].name).is_some_and(|sd| sd.kind == resolve::DeclKind::Supervisor))
            || r.remote.get(&(tok - 2)).is_some_and(|(_, f)| f.is_none());
        if known {
            return Some(markdown(format!(
                "{sup}.on(node: node)\n\nThe servers of `{sup}` on another node: `{sup}.on(node).Name` is that node's `{sup}.Name`, a server like any other, and nested paths go on (`.Pay.Ledger`); a server opened per key too (`.Cart(42)`, `.Cart.keys()`). Not yet a topic or an extern server (see docs/nodes.md)."
            )));
        }
    }
    if let Some(item) = db_call {
        let doc = match item.documentation {
            Some(Documentation::String(d)) => d,
            _ => String::new(),
        };
        return Some(markdown(format!("{}{}\n\n{doc}", item.label, item.detail.unwrap_or_default())));
    }
    // `<T: number>`
    // (Not the type: `x: number`.)
    let bound = tok > 1 && r.refs.get(&(tok - 2)).is_some_and(|&s| r.symbols[s].kind == resolve::SymKind::Type);
    if r.tokens[tok].text == "number" && bound && r.tokens[tok - 1].text == ":" && !r.refs.contains_key(&tok) {
        return Some(markdown("number\n\n`int`, `int64`, `float` or `number`: a `T` of it has `+`, `-`, `*`, `/`, comparisons and casts (`(T) n`).".into()));
    }
    // `unchecked m["tea"]`, `unchecked menu[drink] += 1`, `= unchecked stock;`
    if r.tokens[tok].text == "unchecked" && !r.refs.contains_key(&tok) {
        let next = r.tokens.get(tok + 1);
        if next.is_some_and(|t| t.text.starts_with("sql\"")) {
            return Some(markdown("unchecked\n\nThe query is not checked against the schema: its columns and types are taken as written.".into()));
        }
        if next.is_some_and(|t| !matches!(t.text.as_str(), "function" | "module" | "struct" | "server" | "extern")) {
            return Some(markdown("unchecked\n\nReads the keys of a map that nothing here shows to be there, over the whole path after it (`unchecked m[\"a\"].x[k]`); a key that is missing raises `badkey`. It covers the read beside it: `unchecked m[k] + 5` adds to the read. Where the key is known (after `Map.has_key`, an assignment, or in a map written out here) `m[k]` needs none.".into()));
        }
    }
    // `<T: json>`
    if r.tokens[tok].text == "json" && tok > 0 && matches!(r.tokens[tok - 1].text.as_str(), ":" | "&") && in_type_params(&r, tok) {
        return Some(markdown("json\n\nA type with a JSON form: inside, `Json.decode<T>` and `Json.encode` work on a `T`, and each call passes how to read and write the type it gives.".into()));
    }
    // `self()`: the pid of the process it runs in (a spawn block's, or
    // the function's), then Core's doc.
    if r.tokens[tok].text == "self" && r.tokens.get(tok + 1).is_some_and(|t| t.text == "(") && !r.refs.contains_key(&tok) {
        if let Some(msg) = self_message_type(&r.tokens, tok) {
            let doc = remote_target(docs, path, text, line0, col).map(|(_, tt, tr, sym)| doc_comment(&tt, &tr, sym)).unwrap_or_default();
            return Some(markdown(format!("self(): pid<{msg}>{doc}")));
        }
    }
    // A server's `receive(state: Room, message: Said): Room`: as declared;
    // with several, the messages they take together.
    if r.tokens[tok].text == "receive" && r.tokens.get(tok + 1).is_some_and(|t| t.text == "(") && !r.refs.contains_key(&tok) {
        if let Some(shown) = receive_hover(text, &r.tokens[tok]) {
            return Some(markdown(shown));
        }
    }
    let Some(&sym_id) = r.refs.get(&tok) else {
        // Declared in another file, or in lib.
        let (target_path, target_text, tr, sym) = remote_target(docs, path, text, line0, col)?;
        let mut shown = extern_call_shown(&r, tok, &target_text, &tr, sym, item_hover(&target_text, &tr, sym)?);
        if tr.symbols[sym].kind == resolve::SymKind::Function {
            shown = with_found_return(shown, Some(&target_path), &target_text, &tr, tr.symbols[sym].def);
        }
        shown = const_shown(shown, Some(&target_path), &target_text, &tr, sym);
        shown = pure_fn_note(shown, Some(&target_path), &target_text, &tr, sym);
        // `Task.await(t)`: the type parameters, from the arguments' types.
        if given.is_none() && r.tokens.get(tok + 1).is_some_and(|t| t.text == "(") {
            let close = resolve::matching_close(&r.tokens, tok + 1);
            let (_, bindings) = potion::typecheck::with_binding_types(|| check(path, text));
            let mut arg_types: Vec<Option<String>> = Vec::new();
            let mut start = tok + 2;
            let mut d = 0i32;
            for k in tok + 2..=close {
                match r.tokens[k].text.as_str() {
                    "(" | "[" | "{" => d += 1,
                    ")" | "]" | "}" if !(k == close) => d -= 1,
                    "," | ")" if d == 0 => {
                        let one = (k == start + 1).then(|| r.refs.get(&start)).flatten();
                        arg_types.push(one.and_then(|&id| binding_type(&r, &bindings, id)).map(|t| t.to_string()));
                        start = k + 1;
                    }
                    _ => {}
                }
            }
            let code = shown.lines().next().unwrap_or("").to_string();
            if let Some(args) = infer_type_arguments(&code, &arg_types) {
                shown = fill_type_arguments(&shown, &args);
            }
        }
        let shown = instantiated_field(path, text, &r, tok, &target_text, shown);
        return Some(markdown(shown + &doc_comment(&target_text, &tr, sym)));
    };
    // One of several definitions of a name (typed clauses): itself.
    let mut r = r;
    if r.symbols[sym_id].kind == resolve::SymKind::Function && tok > 0 && matches!(r.tokens[tok - 1].text.as_str(), "function" | "call" | "cast") {
        r.symbols[sym_id].def = tok;
    }
    let r = r;
    let sym = &r.symbols[sym_id];
    let shown = match sym.kind {
        resolve::SymKind::Variable | resolve::SymKind::Parameter => {
            let (_, bindings) = potion::typecheck::with_binding_types(|| check(path, text));
            // (a pattern's parameter, not type-checked as a binding: as declared)
            let Some(ty) = binding_type(&r, &bindings, sym_id) else {
                return Some(markdown(format!("{}: {}", sym.name, declared_type(&r.tokens, sym.def)?)));
            };
            // `j: Recursive.Json`, then what the recursive type stands for.
            match ty.unfold_known().filter(|_| matches!(ty, potion::ast::Type::Rec(..))) {
                Some(open) => format!("{}: {ty}\n\n`{ty}` is `{open}`", sym.name),
                None => format!("{}: {ty}", sym.name),
            }
        }
        resolve::SymKind::Label => format!("label {}", sym.name),
        // A call to typed clauses: the definition it takes.
        resolve::SymKind::Function if chosen_clauses(path, text, &r, tok).is_some() => {
            let chosen = chosen_clauses(path, text, &r, tok)?;
            let mut r = r.clone();
            let mut shown = Vec::new();
            for &d in &chosen {
                r.symbols[sym_id].def = d;
                shown.push(with_found_return(item_hover(text, &r, sym_id)?, path, text, &r, d));
            }
            r.symbols[sym_id].def = chosen[0];
            shown.join("\n") + &doc_comment(text, &r, sym_id)
        }
        resolve::SymKind::Constant => const_shown(item_hover(text, &r, sym_id)?, path, text, &r, sym_id) + &doc_comment(text, &r, sym_id),
        resolve::SymKind::Field => {
            let shown = extern_call_shown(&r, tok, text, &r, sym_id, item_hover(text, &r, sym_id)?);
            instantiated_field(path, text, &r, tok, text, shown) + &doc_comment(text, &r, sym_id)
        }
        resolve::SymKind::Function => {
            let shown = with_found_return(item_hover(text, &r, sym_id)?, path, text, &r, sym.def);
            pure_fn_note(extern_call_shown(&r, tok, text, &r, sym_id, shown) + &doc_comment(text, &r, sym_id), path, text, &r, sym_id)
        }
        _ => pure_fn_note(extern_call_shown(&r, tok, text, &r, sym_id, item_hover(text, &r, sym_id)?) + &doc_comment(text, &r, sym_id), path, text, &r, sym_id),
    };
    Some(markdown(shown))
}

/// The hover of the `receive` declared at `tok`: its outline line, and with
/// several in its server, the union of the messages they take.
fn receive_hover(text: &str, tok: &potion_fmt::Token) -> Option<String> {
    let range = token_range(text, tok);
    let outline = document_symbols(text);
    let server = outline.iter().find(|s| s.children.as_ref().is_some_and(|c| c.iter().any(|c| c.name == "receive" && c.selection_range == range)))?;
    let all: Vec<&DocumentSymbol> = server.children.as_ref()?.iter().filter(|c| c.name == "receive").collect();
    let me = all.iter().find(|c| c.selection_range == range)?;
    let mut shown = format!("receive{}", me.detail.clone().unwrap_or_default().replace("|(", "| ("));
    if all.len() > 1 {
        // `(state: Room, message: Said): Room`: `Said`
        let message = |d: &str| -> Option<String> {
            let (params, _) = d.rsplit_once("):")?;
            let (_, second) = params.split_once(", ")?;
            Some(second.split_once(": ")?.1.trim().to_string())
        };
        let types: Vec<String> = all.iter().filter_map(|c| message(c.detail.as_deref()?)).collect();
        shown.push_str(&format!("\n\nOne of {} definitions, one for each type of message: `{}` takes `{}` messages.", all.len(), server.name, types.join(" | ")));
    }
    Some(shown)
}

/// `r.value` with `r: Annotated<Route, F>`: `Annotated.value: Route`, the
/// field's type with the struct's type parameters (from `decl`, the text
/// that declares the struct) given as the receiver's type gives them.
fn instantiated_field(path: Option<&Path>, text: &str, r: &resolve::Resolved, tok: usize, decl: &str, shown: String) -> String {
    let Some((head, ty)) = shown.split_once(": ") else { return shown };
    let Some((st, _)) = head.split_once('.') else { return shown };
    if tok < 2 || r.tokens[tok - 1].text != "." || shown.contains('\n') {
        return shown;
    }
    let Some(&recv) = r.refs.get(&(tok - 2)) else { return shown };
    if !matches!(r.symbols[recv].kind, resolve::SymKind::Variable | resolve::SymKind::Parameter) {
        return shown;
    }
    let params = params_in(decl, st);
    if params.is_empty() {
        return shown;
    }
    let (_, bindings) = potion::typecheck::with_binding_types(|| check(path, text));
    let Some(potion::ast::Type::Struct(_, args)) = binding_type(r, &bindings, recv) else { return shown };
    if args.len() != params.len() {
        return shown;
    }
    format!("{head}: {}", fill_params(ty, &params, args))
}

/// The type parameters of struct `short` as `src` declares it: `V`, `F` of
/// `struct Annotated<V, F>(`.
fn params_in(src: &str, short: &str) -> Vec<String> {
    let Ok(toks) = potion_fmt::tokenize(src) else { return Vec::new() };
    let Some(k) = (1..toks.len()).find(|&k| toks[k].text == short && matches!(toks[k - 1].text.as_str(), "struct" | "server") && toks.get(k + 1).is_some_and(|t| t.text == "<")) else {
        return Vec::new();
    };
    toks[k + 2..].iter().take_while(|t| t.text != ">").filter(|t| t.kind == potion_fmt::Kind::Word).map(|t| t.text.clone()).collect()
}

/// The type of field `field` as `src` declares struct `short`, as written.
fn field_type_in(src: &str, short: &str, field: &str) -> Option<String> {
    let toks = potion_fmt::tokenize(src).ok()?;
    let k = (1..toks.len()).find(|&k| toks[k].text == short && matches!(toks[k - 1].text.as_str(), "struct" | "server"))?;
    let mut d = 0i32;
    let mut j = k + 1;
    while j < toks.len() {
        match toks[j].text.as_str() {
            "(" | "<" | "[" => d += 1,
            ")" | ">" | "]" => {
                d -= 1;
                if d < 0 || (d == 0 && toks[j].text == ")") {
                    return None;
                }
            }
            _ if d == 1 && toks[j].text == field && toks.get(j + 1).is_some_and(|t| t.text == ":") && matches!(toks[j - 1].text.as_str(), "(" | ",") => {
                let mut ty = String::new();
                let mut e = 0i32;
                for t in &toks[j + 2..] {
                    match t.text.as_str() {
                        "(" | "<" | "[" => e += 1,
                        ")" | ">" | "]" if e == 0 => break,
                        ")" | ">" | "]" => e -= 1,
                        "," | "=" if e == 0 => break,
                        _ => {}
                    }
                    ty.push_str(&t.text);
                }
                return Some(ty);
            }
            _ => {}
        }
        j += 1;
    }
    None
}

/// The type parameters of struct `name`, wherever it is declared.
fn struct_params(path: Option<&Path>, r: &resolve::Resolved, name: &str) -> Vec<String> {
    let short = name.rsplit('.').next().unwrap_or(name);
    match struct_file(path, r, name) {
        Some((src, _)) => params_in(&src, short),
        None => Vec::new(),
    }
}

/// `ty` with each whole word that is one of `params` replaced by its type.
fn fill_params(ty: &str, params: &[String], args: &[potion::ast::Type]) -> String {
    let mut out = String::new();
    let mut word = String::new();
    for c in ty.chars().chain(std::iter::once('\0')) {
        if c.is_alphanumeric() || c == '_' {
            word.push(c);
            continue;
        }
        match params.iter().position(|p| *p == word) {
            Some(i) => out.push_str(&args[i].to_string()),
            None => out.push_str(&word),
        }
        word.clear();
        if c != '\0' {
            out.push(c);
        }
    }
    out
}

/// The sigil under (0-based line, char column): the `r` of `r"\d+"`, or the
/// name in `native sigil r: regex;`.
fn sigil_at(text: &str, line0: usize, col: usize) -> Option<String> {
    let tokens: Vec<potion_fmt::Token> = potion_fmt::tokenize(text).ok()?.into_iter().filter(|t| t.kind != potion_fmt::Kind::Comment).collect();
    // (a word or a literal: not the `(` that ends where it starts)
    let k = tokens.iter().position(|t| {
        matches!(t.kind, potion_fmt::Kind::Str | potion_fmt::Kind::Word) && t.line == line0 + 1 && t.col <= col && col <= t.col + t.text.chars().count()
    })?;
    let t = &tokens[k];
    if t.kind == potion_fmt::Kind::Str {
        let prefix: String = t.text.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_').collect();
        return (!prefix.is_empty() && t.text[prefix.len()..].starts_with('"') && col <= t.col + prefix.len()).then_some(prefix);
    }
    let decl = t.kind == potion_fmt::Kind::Word && k >= 2 && tokens[k - 1].text == "sigil" && tokens[k - 2].text == "native";
    decl.then(|| t.text.clone())
}

/// Where lib declares sigil `name` (`export native sigil r: regex;` in
/// Core): its file, its text and its name's token.
fn sigil_declaration(name: &str) -> Option<(PathBuf, String, potion_fmt::Token)> {
    let path = lib_file("Core")?;
    let text = file_text_plain(&path)?;
    let tokens: Vec<potion_fmt::Token> = potion_fmt::tokenize(&text).ok()?.into_iter().filter(|t| t.kind != potion_fmt::Kind::Comment).collect();
    let k = (2..tokens.len()).find(|&k| tokens[k].text == name && tokens[k - 1].text == "sigil" && tokens[k - 2].text == "native")?;
    let tok = tokens[k].clone();
    Some((path, text, tok))
}

/// Hover on a sigil: `export native sigil r: regex`, then its `///` text.
fn sigil_hover(name: &str) -> Option<String> {
    let (_, text, tok) = sigil_declaration(name)?;
    let sym = document_symbols(&text).into_iter().flat_map(|m| m.children.unwrap_or_default()).find(|c| c.kind == SymbolKind::KEY && c.name == name)?;
    let d = sym.detail.unwrap_or_default();
    let (head, ty) = d.split_once(": ").unwrap_or((&d, ""));
    let doc = compiler_doc(&text, tok.line).map(|doc| format!("\n\n{doc}")).unwrap_or_default();
    Some(format!("{} sigil {name}: {ty}{doc}", head.trim_end()))
}

/// A function of an `extern server` called through a value (`rooms.join`,
/// `App.Staff.join`): shown without the name it takes first, which the
/// caller leaves out. `Rooms.start`: its arguments are the fields.
fn extern_call_shown(here: &resolve::Resolved, tok: usize, target_text: &str, tr: &resolve::Resolved, sym: usize, shown: String) -> String {
    let t = |k: usize| here.tokens.get(k).map(|t| t.text.as_str()).unwrap_or("");
    let Some((sname, _)) = tr.structs.iter().find(|(_, sd)| sd.external && sd.functions.iter().any(|&(_, id)| id == sym)) else { return shown };
    if tok < 2 || t(tok - 1) != "." {
        return shown;
    }
    if tr.symbols[sym].name == "start" {
        if t(tok - 2) != sname.as_str() {
            return shown;
        }
        fn find(syms: Vec<DocumentSymbol>, name: &str) -> Option<DocumentSymbol> {
            syms.into_iter().find_map(|s| if s.kind == SymbolKind::CLASS && s.name == name { Some(s) } else { find(s.children.unwrap_or_default(), name) })
        }
        let fields: Vec<String> = find(document_symbols(target_text), sname)
            .and_then(|s| s.children)
            .unwrap_or_default()
            .into_iter()
            .filter(|c| c.kind == SymbolKind::FIELD)
            .map(|c| format!("{}: {}", c.name, c.detail.unwrap_or_default()))
            .collect();
        return format!("{sname}.start({}): server<{sname}>", fields.join(", "));
    }
    drop_first_param(&shown)
}

/// The messages of the process that the code at `at` runs in: `void` in a
/// `spawn { ... }`, `T` in a `spawn receives T { ... }` or in a function
/// that `receives T`. None outside a function, or in one that takes none.
fn self_message_type(tokens: &[potion_fmt::Token], at: usize) -> Option<String> {
    let code: Vec<usize> = (0..at).filter(|&i| tokens[i].kind != potion_fmt::Kind::Comment).collect();
    let mut depth = 0i32;
    for (ci, &i) in code.iter().enumerate().rev() {
        match tokens[i].text.as_str() {
            "}" if tokens[i].kind == potion_fmt::Kind::Punct => depth += 1,
            "{" if tokens[i].kind == potion_fmt::Kind::Punct => {
                if depth > 0 {
                    depth -= 1;
                    continue;
                }
                // An open `{`: what heads it, back to the last `;`, `{` or `}`.
                let start = code[..ci].iter().rposition(|&j| matches!(tokens[j].text.as_str(), ";" | "{" | "}")).map_or(0, |p| p + 1);
                let head: Vec<&str> = code[start..ci].iter().map(|&j| tokens[j].text.as_str()).collect();
                let type_after = |from: usize| -> String {
                    let mut out = String::new();
                    for t in &head[from..] {
                        match *t {
                            "," => out.push_str(", "),
                            "|" => out.push_str(" | "),
                            t => out.push_str(t),
                        }
                    }
                    out
                };
                if let Some(sp) = head.iter().rposition(|t| matches!(*t, "spawn" | "spawn_link")) {
                    return Some(match head.get(sp + 1) {
                        Some(&"receives") => type_after(sp + 2),
                        _ => "void".into(),
                    });
                }
                if head.contains(&"function") {
                    let rc = head.iter().position(|t| *t == "receives")?;
                    return Some(type_after(rc + 1));
                }
            }
            _ => {}
        }
    }
    None
}

/// After a function name, `<list<User>, int>(`: the types, as written.
fn type_arguments_at(tokens: &[potion_fmt::Token], name: usize) -> Option<Vec<String>> {
    if tokens.get(name + 1)?.text != "<" {
        return None;
    }
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut d = 0i32;
    // `(` inside: a function type's (`<(..., Request) -> Reply>`)
    let mut paren = 0i32;
    for k in name + 1..tokens.len() {
        let s = tokens[k].text.as_str();
        match s {
            "(" => paren += 1,
            ")" if paren > 0 => paren -= 1,
            "<" => {
                d += 1;
                if d == 1 {
                    continue;
                }
            }
            ">" => {
                d -= 1;
                if d == 0 {
                    out.push(std::mem::take(&mut cur));
                    return (tokens.get(k + 1)?.text == "(").then_some(out);
                }
            }
            "," if d == 1 && paren == 0 => {
                out.push(std::mem::take(&mut cur));
                continue;
            }
            ";" | "{" | "}" if d >= 1 => return None,
            _ => {}
        }
        if s == "->" || s == "|" {
            cur.push(' ');
        }
        cur.push_str(s);
        if matches!(s, "," | "->" | "|") {
            cur.push(' ');
        }
    }
    None
}

/// `function decode<T>(text: string): Result<T, string>` with `T` given as
/// `User`: `function decode<User>(text: string): Result<User, string>`.
fn fill_type_arguments(shown: &str, args: &[String]) -> String {
    let (code, rest) = match shown.find('\n') {
        Some(at) => (&shown[..at], &shown[at..]),
        None => (shown, ""),
    };
    let Some(open) = code.find('<') else { return shown.to_string() };
    let Some(close) = code[open..].find('>').map(|c| open + c) else { return shown.to_string() };
    let names: Vec<&str> = code[open + 1..close].split(',').map(|n| n.split('=').next().unwrap_or("").trim()).collect();
    if names.iter().any(|n| n.is_empty() || !n.chars().all(|c| c.is_alphanumeric() || c == '_')) {
        return shown.to_string();
    }
    let tail: String = {
        let mut out = String::new();
        let mut word = String::new();
        let flush = |word: &mut String, out: &mut String| {
            match names.iter().position(|n| n == word) {
                Some(i) if i < args.len() => out.push_str(&args[i]),
                _ => out.push_str(word),
            }
            word.clear();
        };
        for c in code[close + 1..].chars() {
            if c.is_alphanumeric() || c == '_' {
                word.push(c);
            } else {
                flush(&mut word, &mut out);
                out.push(c);
            }
        }
        flush(&mut word, &mut out);
        out
    };
    let shown_args: Vec<&str> = (0..names.len()).map(|i| args.get(i).map(String::as_str).unwrap_or(names[i])).collect();
    format!("{}<{}>{tail}{rest}", &code[..open], shown_args.join(", "))
}

/// The type arguments of a generic call, from what its arguments are:
/// `Task.await(t)` with `t: task<string>` against `await<T>(t: task<T>): T`
/// gives `["string"]`. `code` is the signature line; `arg_types` the types
/// of the call's arguments, where known. None when nothing was learnt.
fn infer_type_arguments(code: &str, arg_types: &[Option<String>]) -> Option<Vec<String>> {
    let chars: Vec<char> = code.chars().collect();
    let open = chars.iter().position(|&c| c == '<')?;
    let paren = chars.iter().position(|&c| c == '(')?;
    if paren < open {
        return None;
    }
    let mut depth = 0;
    let mut close = None;
    for (i, &c) in chars.iter().enumerate().skip(open) {
        match c {
            '<' => depth += 1,
            '>' => {
                depth -= 1;
                if depth == 0 {
                    close = Some(i);
                    break;
                }
            }
            _ => {}
        }
    }
    let close = close?;
    let names: Vec<String> = chars[open + 1..close].iter().collect::<String>().split(',').map(|n| n.split([':', '=']).next().unwrap_or("").trim().to_string()).collect();
    if chars.get(close + 1) != Some(&'(') {
        return None;
    }
    // The parameters' types, split at the top-level commas.
    let mut params: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut d = 0i32;
    for &c in &chars[close + 2..] {
        match c {
            '(' | '<' | '[' | '{' => d += 1,
            ')' if d == 0 => break,
            ')' | '>' | ']' | '}' => d -= 1,
            ',' if d == 0 => {
                params.push(std::mem::take(&mut cur));
                continue;
            }
            _ => {}
        }
        // (`->` is not a closing `>`)
        if c == '>' && cur.ends_with('-') {
            d += 1;
        }
        cur.push(c);
    }
    if !cur.trim().is_empty() {
        params.push(cur);
    }
    let mut found: Vec<Option<String>> = vec![None; names.len()];
    for (param, arg) in params.iter().zip(arg_types) {
        let (Some(arg), Some((_, pattern))) = (arg, param.split_once(':')) else { continue };
        match_type(pattern.trim(), arg, &names, &mut found);
    }
    found.iter().any(Option::is_some).then(|| found.into_iter().zip(&names).map(|(f, n)| f.unwrap_or_else(|| n.clone())).collect())
}

/// Matches type `pattern` (with type parameters `names`) against `ty`,
/// recording what each parameter stands for.
fn match_type(pattern: &str, ty: &str, names: &[String], found: &mut [Option<String>]) {
    // `list<(atom, T) | atom>` against `list<(atom, int) | (atom, string)>`:
    // each member of the type against the pattern's members, and `T` the
    // union of what they give (`int | string`).
    let (pattern, ty) = (pattern.trim(), ty.trim());
    if let (Some((pn, pi)), Some((tn, ti))) = (generic_parts(pattern), generic_parts(ty)) {
        if pn == tn {
            let (ps, ts) = (split_top(pi, ','), split_top(ti, ','));
            if ps.len() == ts.len() {
                for (p, t) in ps.iter().zip(&ts) {
                    match_type(p, t, names, found);
                }
            }
            return;
        }
    }
    let (pm, tm) = (split_top(pattern, '|'), split_top(ty, '|'));
    if pm.len() > 1 || tm.len() > 1 {
        let mut pieces: Vec<Vec<String>> = vec![Vec::new(); names.len()];
        for t in &tm {
            for p in &pm {
                let mut one: Vec<Option<String>> = vec![None; names.len()];
                match_type(p, t, names, &mut one);
                for (n, f) in one.into_iter().enumerate() {
                    if let Some(f) = f.filter(|f| !pieces[n].contains(f)) {
                        pieces[n].push(f);
                    }
                }
            }
        }
        for (n, ps) in pieces.into_iter().enumerate() {
            if !ps.is_empty() && found[n].is_none() {
                found[n] = Some(ps.join(" | "));
            }
        }
        return;
    }
    match_tokens(pattern, ty, names, found);
}

/// `list<(atom, T)>` → (`list`, `(atom, T)`).
fn generic_parts(t: &str) -> Option<(&str, &str)> {
    let open = t.find('<')?;
    let name = &t[..open];
    (t.ends_with('>') && !name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '.') && split_top(t, '|').len() == 1)
        .then(|| (name, &t[open + 1..t.len() - 1]))
}

/// `t` split at `sep` outside brackets (`->` is not a closer).
fn split_top(t: &str, sep: char) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut d = 0i32;
    for c in t.chars() {
        match c {
            '(' | '<' | '[' | '{' => d += 1,
            '>' if cur.ends_with('-') => {}
            ')' | '>' | ']' | '}' => d -= 1,
            _ if c == sep && d == 0 => {
                out.push(std::mem::take(&mut cur).trim().to_string());
                continue;
            }
            _ => {}
        }
        cur.push(c);
    }
    out.push(cur.trim().to_string());
    out
}

fn match_tokens(pattern: &str, ty: &str, names: &[String], found: &mut [Option<String>]) {
    let (Ok(p), Ok(t)) = (potion_fmt::tokenize(pattern), potion_fmt::tokenize(ty)) else { return };
    let tchars: Vec<char> = ty.chars().collect();
    let (mut pi, mut ti) = (0, 0);
    while pi < p.len() && ti < t.len() {
        if let Some(n) = names.iter().position(|n| *n == p[pi].text) {
            // A parameter: the balanced piece of `ty` up to a closer or `,`.
            let start = ti;
            let mut d = 0i32;
            while ti < t.len() {
                let s = t[ti].text.as_str();
                if d == 0 && matches!(s, "," | ")" | ">" | "]" | "|") {
                    break;
                }
                match s {
                    "(" | "<" | "[" | "{" => d += 1,
                    ")" | ">" | "]" | "}" => d -= 1,
                    _ => {}
                }
                ti += 1;
            }
            if ti == start {
                return;
            }
            let last = &t[ti - 1];
            let piece: String = tchars[t[start].col..(last.col + last.text.chars().count()).min(tchars.len())].iter().collect();
            match &found[n] {
                Some(old) if *old != piece => return,
                _ => found[n] = Some(piece),
            }
            pi += 1;
            continue;
        }
        if p[pi].text != t[ti].text {
            return;
        }
        pi += 1;
        ti += 1;
    }
}

/// The `///` documentation of a declaration, as "\n\n" + text, or
/// "" when there are none.
fn doc_comment(text: &str, r: &resolve::Resolved, sym_id: usize) -> String {
    let line = r.tokens[r.symbols[sym_id].def].line;
    // `type Fn<In, Out>` after `/// ...` `type Fn<Out>`: several types of one
    // name share the doc of the first.
    let sym = &r.symbols[sym_id];
    let first = (sym.kind == resolve::SymKind::Type)
        .then(|| r.type_arities.get(&sym.name).and_then(|all| all.first()).map(|&(_, _, id)| r.tokens[r.symbols[id].def].line))
        .flatten();
    compiler_doc(text, line)
        .or_else(|| first.filter(|&f| f != line).and_then(|f| compiler_doc(text, f)))
        .map(|doc| format!("\n\n{doc}"))
        .unwrap_or_default()
}

/// The `///` documentation, as the compiler's lexer gives it, of the
/// declaration, function or type that starts on `line` (from 1) of `text`:
/// the doc of the line's first token. For a declaration of a merged view
/// (`partial`), the docs of all its parts, this file's first.
fn compiler_doc(text: &str, line: usize) -> Option<String> {
    let tokens = potion::lexer::lex(text).ok()?;
    let first = tokens.iter().position(|t| t.span.line == line)?;
    let mut own = tokens[first].doc.as_ref().map(|(_, d)| d.clone());
    // `/// ...` then `@Http.get(...)` lines: the doc is on the first `@`.
    let mut k = first;
    while own.is_none() && k > 0 {
        let prev_line = tokens[k - 1].span.line;
        let start = tokens[..k].iter().rposition(|t| t.span.line < prev_line).map_or(0, |p| p + 1);
        if !matches!(tokens[start].tok, potion::lexer::Tok::At) {
            break;
        }
        own = tokens[start].doc.as_ref().map(|(_, d)| d.clone());
        k = start;
    }
    // `partial module P`: where the other parts start their own `P`.
    use potion::lexer::Tok;
    let header = |k: usize| -> Option<String> {
        let mut k = k;
        while tokens.get(k).is_some_and(|t| matches!(&t.tok, Tok::Pure) || matches!(&t.tok, Tok::Ident(w) if w == "partial")) {
            k += 1;
        }
        let kind_ok = tokens.get(k).is_some_and(|t| matches!(&t.tok, Tok::Module) || matches!(&t.tok, Tok::Ident(w) if w == "struct" || w == "server"));
        match (kind_ok, &tokens.get(k + 1)?.tok) {
            (true, Tok::Ident(name)) => Some(name.clone()),
            _ => None,
        }
    };
    let mut docs: Vec<String> = own.into_iter().collect();
    if text.contains(PARTS_MARK) {
        if let Some(name) = header(first) {
            let mark_line = text[..text.find(PARTS_MARK)?].matches('\n').count() + 1;
            for (k, t) in tokens.iter().enumerate() {
                if t.span.line > mark_line && (k == 0 || tokens[k - 1].span.line < t.span.line) && header(k).as_deref() == Some(name.as_str()) {
                    if let Some((_, d)) = &t.doc {
                        docs.push(d.clone());
                    }
                }
            }
        }
    }
    (!docs.is_empty()).then(|| docs.join("\n\n"))
}

/// How a module, function or type declaration reads in a hover:
/// `export function first<T>(xs: list<T>): Option<T>`, `type Pair<T> = (T, T)`.
fn item_hover(text: &str, r: &resolve::Resolved, sym_id: usize) -> Option<String> {
    let sym = &r.symbols[sym_id];
    let def = &r.tokens[sym.def];
    // `<T>`, `<...A>`: a type parameter
    let before = sym.def.checked_sub(if sym.def > 0 && r.tokens[sym.def - 1].text == "..." { 2 } else { 1 });
    if sym.kind == resolve::SymKind::Type && before.is_some_and(|b| matches!(r.tokens[b].text.as_str(), "<" | ",")) {
        // `<T: Money & Named>`
        let bound = r.symbols.iter().position(|s| std::ptr::eq(s, sym)).and_then(|id| Some((id, r.bounds(id)?))).map(|(id, (number, ifs))| {
            let mut all: Vec<String> = ifs;
            if r.json_bound(id) {
                // `json | Binary`
                let or: Vec<String> = r.json_or(id);
                all.insert(0, std::iter::once("json".to_string()).chain(or).collect::<Vec<_>>().join(" | "));
            }
            if number {
                all.insert(0, "number".into());
            }
            if r.atom_bound(id) {
                all.insert(0, "atom".into());
            }
            format!(": {}", all.join(" & "))
        });
        return Some(format!("type parameter {}{}", sym.name, bound.unwrap_or_default()));
    }
    // `interface Shape for T`: the struct implementing it
    if sym.kind == resolve::SymKind::Type && sym.def >= 2 && r.tokens[sym.def - 1].text == "for" {
        let interface = (0..sym.def).rev().find(|&k| r.tokens[k].text == "interface").map(|k| r.tokens[k + 1].text.clone()).unwrap_or_default();
        return Some(format!("{}: the struct that implements {interface}", sym.name));
    }
    let range = token_range(text, def);
    // The outline entry at `range`, with its parent's name.
    fn find(syms: Vec<DocumentSymbol>, parent: Option<&str>, range: Range) -> Option<(DocumentSymbol, Option<String>)> {
        syms.into_iter().find_map(|s| {
            if s.selection_range == range {
                return Some((s, parent.map(str::to_string)));
            }
            let name = s.name.clone();
            find(s.children.unwrap_or_default(), Some(&name), range)
        })
    }
    let (c, parent) = find(document_symbols(text), None, range)?;
    match c.kind {
        SymbolKind::MODULE => {
            return Some(match c.detail {
                Some(d) => format!("module {} ({d})", c.name),
                None => format!("module {}", c.name),
            })
        }
        SymbolKind::STRUCT | SymbolKind::CLASS => {
            // Another part of a partial declaration: the main part's fields.
            let detail = c.detail.clone().or_else(|| {
                fn main_detail(syms: &[DocumentSymbol], s: &DocumentSymbol) -> Option<String> {
                    syms.iter().find_map(|o| {
                        if o.kind == s.kind && o.name == s.name && o.detail.is_some() {
                            o.detail.clone()
                        } else {
                            main_detail(o.children.as_deref().unwrap_or_default(), s)
                        }
                    })
                }
                main_detail(&document_symbols(text), &c)
            });
            let kind = if c.kind == SymbolKind::STRUCT { "struct" } else { "server" };
            let detail = detail.unwrap_or_default();
            if let Some(fields) = detail.strip_prefix("extern ") {
                return Some(format!("extern server {}{}", c.name, fields.trim_end()));
            }
            // `struct Day(...)` of an `extern elixir module Date` block
            let (export, detail) = match detail.strip_prefix("export ") {
                Some(rest) => ("export ", rest.to_string()),
                None => ("", detail),
            };
            if c.kind == SymbolKind::STRUCT {
                let txt = |k: usize| r.tokens.get(k).map(|t| t.text.as_str()).unwrap_or("");
                if let Some(m) = resolve::extern_block_module(&txt, sym.def) {
                    let lang = (0..sym.def).rev().find(|&k| txt(k) == "module").map(|k| txt(k - 1)).filter(|l| *l != "extern").map(|l| format!("{l} ")).unwrap_or_default();
                    return Some(format!("extern {lang}module {m}\n{export}struct {}{detail}", c.name));
                }
            }
            return Some(format!("{kind} {}{detail}", c.name));
        }
        SymbolKind::OBJECT => return Some(format!("supervisor {}{}", c.name, c.detail.unwrap_or_default())),
        SymbolKind::CONSTRUCTOR => {
            // `export <T>(value: T) -> (#ok, value)` → `export pattern Ok<T>(value: T) -> (#ok, value)`
            let d = c.detail.unwrap_or_default();
            let (export, rest) = match d.strip_prefix("export ") {
                Some(rest) => ("export ", rest),
                None => ("", d.as_str()),
            };
            return Some(format!("{export}pattern {}{rest}", c.name));
        }
        SymbolKind::INTERFACE => return Some(format!("interface {}{}", c.name, c.detail.unwrap_or_default())),
        SymbolKind::CONSTANT => return c.detail,
        SymbolKind::METHOD => {
            // `export call (state: Cache): int` → `export call reads(state: Cache): int`
            let d = c.detail.unwrap_or_default();
            let (head, sig) = d.split_at(d.find('(').unwrap_or(d.len()));
            return Some(format!("{head}{}{sig}", c.name));
        }
        SymbolKind::FIELD => {
            return Some(format!("{}.{}: {}", parent.unwrap_or_default(), c.name, c.detail.unwrap_or_default()))
        }
        _ => {}
    }
    {
        let detail = c.detail.unwrap_or_default();
        Some(if sym.kind == resolve::SymKind::Type {
            let (export, rest) = match detail.strip_prefix("export ") {
                Some(rest) => ("export ", rest),
                None => ("", detail.as_str()),
            };
            if let Some(params) = rest.strip_prefix("native") {
                format!("{export}native type {}{}", c.name, params.trim())
            } else if rest.starts_with('<') {
                format!("{export}type {}{rest}", c.name)
            } else {
                format!("{export}type {} = {rest}", c.name)
            }
        } else {
            // detail: `export pure (x: int): int`, `export <T>(xs: list<T>): T`
            let (mods, sig) = detail.split_at(detail.find(['<', '(']).unwrap_or(0));
            format!("{mods}function {}{sig}", c.name)
        })
    }
}

// ---------- diagnostics ----------

thread_local! {
    /// The open documents, by path: the compiler reads a partial
    /// declaration's other parts from them before the disk.
    static OPEN: std::cell::RefCell<Vec<(PathBuf, String)>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// A project module that replaces a lib one (`Date`) while the project
/// uses another lib module that needs the lib's (`DateTime`): the build's
/// error, on the project's module.
fn replaces_used_lib(path: &Path, module: &potion::ast::Module) -> Result<(), potion::CompileError> {
    let lib = potion::builtin::modules();
    let name = &module.name;
    if !lib.iter().any(|m| &m.name == name) {
        return Ok(());
    }
    let words = |text: &str, w: &str| text.split(|c: char| !c.is_alphanumeric() && c != '_').any(|x| x == w);
    let own: Vec<String> = project::modules(path).into_iter().map(|(n, _)| n).collect();
    let users: Vec<&str> = lib
        .iter()
        .filter(|m| &m.name != name && !own.contains(&m.name))
        .filter(|m| potion::builtin::source_of(&m.name).is_some_and(|(_, src)| words(src, name)))
        .map(|m| m.name.as_str())
        .collect();
    if users.is_empty() {
        return Ok(());
    }
    let texts: Vec<String> = project::files(path).iter().filter_map(|f| file_text_plain(f)).collect();
    let Some(user) = users.iter().find(|u| texts.iter().any(|t| words(t, u))) else { return Ok(()) };
    Err(potion::CompileError::new(
        format!("the lib's `{user}` uses the lib's `{name}`, which your `{name}` ({}) replaces: rename yours to use `{user}`", path.display()),
        module.span,
    ))
}

fn file_text_plain(path: &Path) -> Option<String> {
    OPEN.with(|o| o.borrow().iter().find(|(p, _)| p == path).map(|(_, t)| t.clone())).or_else(|| std::fs::read_to_string(path).ok())
}

fn set_open(docs: &Docs) {
    let open = docs.iter().filter_map(|(u, t)| Some((uri_to_path(&Uri::from_str(u).ok()?)?, t.clone()))).collect();
    OPEN.with(|o| *o.borrow_mut() = open);
}

/// Type-checks with the modules it calls loaded from disk (next to the file).
/// Without a file path (unsaved buffer) other modules are unknown.
/// On success returns the compiler's warnings (unused functions).
fn check(path: Option<&Path>, text: &str) -> Result<Vec<potion::Warning>, potion::CompileError> {
    let module = checked_module(path, text)?;
    // A partial declaration's warnings in other parts belong to their files.
    let name = path.and_then(Path::file_name);
    let own = |w: &potion::Warning| {
        module.parts.is_empty() || module.parts.get(w.span.file as usize).map(|p| p.file_name()) == Some(name)
    };
    // (a partial declaration's literals may be in other parts: not here)
    if module.parts.is_empty() {
        potion::regex::check(&potion::regex::literals(&module)).map_err(|(_, e)| e)?;
    }
    if let Some(path) = path.filter(|p| !is_lib_file(p)) {
        replaces_used_lib(path, &module)?;
    }
    generics_check(&module)?;
    let off = path.map(project::warnings_off).unwrap_or_default();
    Ok(potion::typecheck::warnings_without(&module, &off).into_iter().filter(own).collect())
}

/// The file's module as the compiler checked it.
fn checked_module(path: Option<&Path>, text: &str) -> Result<potion::ast::Module, potion::CompileError> {
    // A merged view (`with_parts`): the compiler reads the other parts itself.
    let text = match text.find(PARTS_MARK) {
        Some(at) => &text[..at],
        None => text,
    };
    let module = match path {
        // `lib/Core.potion` may declare `native type`s.
        // Against the other lib modules, as the compiler sees them.
        Some(path) if is_lib_file(path) => potion::check_lib_file(text)?,
        Some(path) => {
            let index = project::index(path).map_err(|e| potion::CompileError::new(e, Default::default()))?;
            // The open parts of its group as typed, unsaved ones too.
            let open: Vec<(PathBuf, String)> = OPEN.with(|o| {
                o.borrow().iter().filter(|(p, _)| p != path && potion::partial::same_group(p, path)).cloned().collect()
            });
            // `sql"..."` queries against the project's schema, as `potion build` checks them
            let schema = project::sql_schema(path, text, &open)?;
            potion::sql::with_schema(schema, || potion::check_file_open(path, text, &open, &[], &index))?
        }
        // An unsaved buffer: checked as a file of its own (structs too).
        None => potion::check_file(Path::new("untitled.potion"), text, &[])?,
    };
    Ok(module)
}

/// Whether a warning is about code that is not used, which editors grey out.
fn unused_warning(kind: Kind) -> bool {
    matches!(kind, Kind::UnusedFunction | Kind::UnusedConst | Kind::UnusedUse | Kind::UnusedExtern | Kind::UnusedLabel | Kind::UnusedAllow)
}

#[cfg(test)]
pub fn diagnostics(text: &str) -> Vec<Diagnostic> {
    diagnostics_for(None, text)
}

pub fn diagnostics_for(path: Option<&Path>, text: &str) -> Vec<Diagnostic> {
    match check(path, text) {
        Ok(warnings) => warnings
            .into_iter()
            .map(|w| Diagnostic {
                range: if w.kind == Kind::Deprecated { dotted_name_range(text, w.span.line, w.span.col) } else { warning_range(text, w.span.line, w.span.col) },
                severity: Some(DiagnosticSeverity::WARNING),
                source: Some("potion".into()),
                // Editors grey out unused code: only the "never used" warnings
                // (not "this loop may never end").
                // and strike out a call of a `@deprecated` function
                tags: if unused_warning(w.kind) {
                    Some(vec![DiagnosticTag::UNNECESSARY])
                } else {
                    (w.kind == Kind::Deprecated).then(|| vec![DiagnosticTag::DEPRECATED])
                },
                // The name to write in `@Allow.<name>`.
                code: Some(NumberOrString::String(w.kind.name().into())),
                message: w.message,
                ..Default::default()
            })
            .collect(),
        Err(e) => {
            let mut d = Diagnostic {
                range: span_range(text, e.span.line, e.span.col),
                severity: Some(DiagnosticSeverity::ERROR),
                source: Some("potion".into()),
                message: e.message,
                ..Default::default()
            };
            if let Some(path) = path {
                place_collision(path, text, &mut d);
            }
            vec![d]
        }
    }
}

/// A shared-extern collision's span may belong to another file. Put it on
/// this file's first use of the module instead, and link both declarations.
fn place_collision(path: &Path, text: &str, d: &mut Diagnostic) {
    let shared = project::shared(path, text);
    let Some(c) = shared.collisions.iter().find(|c| d.message.starts_with(&c.message)) else { return };
    let related = |p: &Path, line: usize, col: usize, msg: &str| -> Option<DiagnosticRelatedInformation> {
        let t = std::fs::read_to_string(p).ok()?;
        Some(DiagnosticRelatedInformation {
            location: Location {
                uri: path_to_uri(p)?,
                range: function_name_range(&t, line, col).unwrap_or_else(|| span_range(&t, line, col)),
            },
            message: msg.to_string(),
        })
    };
    let here = c.path == path || c.path.canonicalize().ok() == path.canonicalize().ok();
    if here {
        d.range = function_name_range(text, c.span.line, c.span.col).unwrap_or(d.range);
    } else if let Some(r) = analyze(Some(path), text) {
        let key = (c.module.clone(), None);
        if let Some(&t) = r.project_occurrences(&key).first() {
            d.range = token_range(text, &r.tokens[t]);
        } else if let Some((&t, _)) = r.remote.iter().filter(|(_, k)| k.0 == c.module).min_by_key(|(t, _)| **t) {
            d.range = token_range(text, &r.tokens[t]);
        } else {
            d.range = Range::new(Position::new(0, 0), Position::new(0, 0));
        }
        d.related_information = related(&c.path, c.span.line, c.span.col, "declared here").map(|r| vec![r]);
    }
}

/// An unused function: its name. A `use` line: the whole line up to `;`.
/// The whole name at a place: `H.old` of `H.old(1)`, from its `H`.
fn dotted_name_range(text: &str, line: usize, col: usize) -> Range {
    let tokens = potion_fmt::tokenize(text).unwrap_or_default();
    let Some(mut end) = tokens.iter().position(|t| (t.line, t.col + 1) == (line, col)) else { return span_range(text, line, col) };
    let start = end;
    while tokens.get(end + 1).is_some_and(|t| t.text == ".") && tokens.get(end + 2).is_some_and(|t| t.kind == potion_fmt::Kind::Word) {
        end += 2;
    }
    Range::new(token_range(text, &tokens[start]).start, token_range(text, &tokens[end]).end)
}

fn warning_range(text: &str, line: usize, col: usize) -> Range {
    let tokens = potion_fmt::tokenize(text).unwrap_or_default();
    let at = tokens.iter().position(|t| (t.line, t.col + 1) == (line, col));
    match at.map(|i| (i, tokens[i].text.as_str())) {
        // A stray `///`: the whole comment.
        Some((i, _)) if tokens[i].kind == potion_fmt::Kind::Comment => token_range(text, &tokens[i]),
        Some((i, "use")) => {
            let end = tokens[i..].iter().position(|t| t.text == ";").map(|e| e + i).unwrap_or(i);
            let (a, b) = (token_range(text, &tokens[i]), token_range(text, &tokens[end]));
            Range::new(a.start, b.end)
        }
        Some((_, "export" | "portable" | "pure" | "inline" | "function")) | None => function_name_range(text, line, col)
            .unwrap_or_else(|| span_range(text, line, col)),
        Some(_) => span_range(text, line, col),
    }
}

/// A function's span points at its first modifier; underline its name.
fn function_name_range(text: &str, line: usize, col: usize) -> Option<Range> {
    let tokens = potion_fmt::tokenize(text).ok()?;
    let start = tokens
        .iter()
        .position(|t| (t.line, t.col + 1) >= (line, col))?;
    let f = tokens[start..].iter().position(|t| t.text == "function")? + start;
    let name = tokens.get(f + 1).filter(|t| t.kind == potion_fmt::Kind::Word)?;
    Some(token_range(text, name))
}

/// Compiler spans are 1-based (line, char column) points. LSP wants 0-based
/// UTF-16 ranges; we underline the word (or single char) at that point.
fn span_range(text: &str, line: usize, col: usize) -> Range {
    let line0 = line.saturating_sub(1);
    let Some(line_text) = text.lines().nth(line0) else {
        // e.g. "end of file": point at the end of the document.
        let last = text.lines().count().saturating_sub(1);
        let len = text.lines().last().map(utf16_len).unwrap_or(0);
        let p = Position::new(last as u32, len as u32);
        return Range::new(p, p);
    };
    let chars: Vec<char> = line_text.chars().collect();
    let start = col.saturating_sub(1).min(chars.len());
    let is_word = |c: &char| c.is_alphanumeric() || *c == '_' || *c == '.';
    let mut end = start;
    if chars.get(start).is_some_and(is_word) {
        while chars.get(end).is_some_and(is_word) {
            end += 1;
        }
    } else if chars.get(start) == Some(&'$') && chars.get(start + 1) == Some(&'{') {
        // a query's parameter: the whole `${...}` (on its line)
        let mut depth = 0;
        end = start + 1;
        while let Some(c) = chars.get(end) {
            end += 1;
            match c {
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                }
                _ => {}
            }
        }
    } else if start < chars.len() {
        end = start + 1;
    }
    let u16_at = |n: usize| chars[..n].iter().map(|c| c.len_utf16()).sum::<usize>() as u32;
    Range::new(Position::new(line0 as u32, u16_at(start)), Position::new(line0 as u32, u16_at(end)))
}

fn utf16_len(s: &str) -> usize {
    s.chars().map(char::len_utf16).sum()
}

// ---------- formatting ----------

fn format_edits(text: &str) -> Option<Vec<TextEdit>> {
    let formatted = potion_fmt::format(text).ok()?;
    if formatted == text {
        return Some(Vec::new());
    }
    Some(vec![TextEdit { range: full_range(text), new_text: formatted }])
}

fn full_range(text: &str) -> Range {
    let lines = text.split('\n').count();
    let last = text.split('\n').last().unwrap_or("");
    Range::new(Position::new(0, 0), Position::new((lines - 1) as u32, utf16_len(last) as u32))
}

// ---------- outline ----------

/// Tokens as code: `<T>(value: T) -> (#ok, value)`, `{first: a, rest: [x, ...xs]}`.
fn join_code<'a>(tokens: impl Iterator<Item = &'a str>) -> String {
    let mut out = String::new();
    for s in tokens {
        let word_before = out.ends_with(|c: char| c.is_alphanumeric() || matches!(c, '_' | '>' | '?' | '!')) && !out.ends_with("->");
        let glue = out.is_empty()
            || out.ends_with(['(', '<', '[', '{', ' ', '.'])
            || out.ends_with("...")
            || matches!(s, ")" | "," | ":" | ">" | "]" | "}" | ".")
            || (matches!(s, "(" | "<") && word_before);
        if !glue {
            out.push(' ');
        }
        out.push_str(s);
        if matches!(s, "," | ":") {
            out.push(' ');
        }
    }
    out
}

#[allow(deprecated)] // DocumentSymbol::deprecated is a required field.
/// The tokens without the lib's run-time modules (`module "Potion.num@" {
/// ... }`): no program can name them, so they are not symbols.
fn without_hidden_modules<'a>(toks: Vec<&'a potion_fmt::Token>) -> Vec<&'a potion_fmt::Token> {
    let mut out = Vec::with_capacity(toks.len());
    let mut i = 0;
    while i < toks.len() {
        let hidden = toks[i].text == "module"
            && (i == 0 || toks[i - 1].text != "extern")
            && toks.get(i + 1).is_some_and(|n| n.kind == potion_fmt::Kind::Str && n.text.ends_with("@\""))
            && toks.get(i + 2).is_some_and(|b| b.text == "{");
        if !hidden {
            out.push(toks[i]);
            i += 1;
            continue;
        }
        let mut depth = 0usize;
        i += 2;
        while i < toks.len() {
            match toks[i].text.as_str() {
                "{" => depth += 1,
                "}" => depth -= 1,
                _ => {}
            }
            i += 1;
            if depth == 0 {
                break;
            }
        }
    }
    out
}

fn document_symbols(text: &str) -> Vec<DocumentSymbol> {
    let Ok(tokens) = potion_fmt::tokenize(text) else { return Vec::new() };
    let code: Vec<_> = tokens.iter().filter(|t| t.kind != potion_fmt::Kind::Comment).collect();
    // `partial struct User`: read as `struct User`.
    let toks: Vec<_> = code
        .iter()
        .enumerate()
        .filter(|(i, t)| !(t.text == "partial" && code.get(i + 1).is_some_and(|n| matches!(n.text.as_str(), "module" | "pure" | "struct" | "server"))))
        // `provide struct X`, `provide Users();`: read without the mark.
        .filter(|(i, t)| {
            !(t.text == "provide"
                && code.get(i + 1).is_some_and(|n| {
                    matches!(n.text.as_str(), "struct" | "partial")
                        || (n.kind == potion_fmt::Kind::Word && *i > 0 && matches!(code[i - 1].text.as_str(), "{" | ";") && code.get(i + 2).is_some_and(|m| matches!(m.text.as_str(), "(" | "<" | ".")))
                }))
        })
        .map(|(_, t)| *t)
        .collect();
    let toks = without_hidden_modules(toks);
    let mut modules: Vec<DocumentSymbol> = Vec::new();
    // Open modules and structs: (symbol, brace depth inside its body).
    let mut stack: Vec<(DocumentSymbol, usize)> = Vec::new();
    // A module or struct waiting for its body's `{` (or a struct's `;`).
    let mut pending: Option<DocumentSymbol> = None;
    // The function or handler whose signature (ending in `;`) was last,
    // while its clauses follow.
    // (with its number of parameters: one of another number is another
    // function of the name)
    let mut signature: Option<(String, usize)> = None;
    let mut depth = 0usize;
    // How many parameters the list at `start` (its `(`) has.
    fn param_count(toks: &[&potion_fmt::Token], start: usize) -> usize {
        let (mut d, mut n, mut any) = (0i32, 0usize, false);
        for t in toks.iter().skip(start) {
            match t.text.as_str() {
                "(" | "[" | "{" | "<" => d += 1,
                ")" | "]" | "}" | ">" => d -= 1,
                "," if d == 1 => n += 1,
                _ if d >= 1 => any = true,
                _ => {}
            }
            if d == 0 {
                break;
            }
        }
        if any { n + 1 } else { 0 }
    }
    fn add(stack: &mut [(DocumentSymbol, usize)], modules: &mut Vec<DocumentSymbol>, sym: DocumentSymbol) {
        match stack.last_mut() {
            Some((m, _)) => m.children.get_or_insert_with(Vec::new).push(sym),
            None => modules.push(sym),
        }
    }
    // Supervisors of this file, for their entries' detail.
    let supervisors: std::collections::HashSet<&str> = toks
        .windows(2)
        .filter(|w| w[0].text == "supervisor" && w[1].kind == potion_fmt::Kind::Word)
        .map(|w| w[1].text.as_str())
        .collect();
    let mut i = 0;
    while i + 1 < toks.len() {
        let t = toks[i].text.as_str();
        let name = &toks[i + 1];
        match t {
            "{" => {
                depth += 1;
                if let Some(p) = pending.take() {
                    stack.push((p, depth));
                }
            }
            "}" => {
                if stack.last().is_some_and(|(_, d)| *d == depth) {
                    let (sym, _) = stack.pop().unwrap();
                    add(&mut stack, &mut modules, sym);
                    // (a signature in a block ended here has no clauses after it)
                    signature = None;
                }
                depth = depth.saturating_sub(1);
            }
            ";" => {
                if let Some(p) = pending.take() {
                    add(&mut stack, &mut modules, p);
                }
            }
            _ => {}
        }
        // (`extern server Rooms(...)` too)
        let decl_head = name.kind == potion_fmt::Kind::Word
            && (i == 0
                || matches!(toks[i - 1].text.as_str(), "{" | "}" | ";")
                || (t == "server" && toks[i - 1].text == "extern")
                // `export struct Day(...);` in an extern block
                || (t == "struct" && matches!(toks[i - 1].text.as_str(), "export" | "native") && (i == 1 || matches!(toks[i - 2].text.as_str(), "{" | "}" | ";"))));
        let next = |k: usize| toks.get(k).map(|t| t.text.as_str()).unwrap_or("");
        let top_kind = stack.last().map(|(s, _)| s.kind);
        let in_kind = |k: SymbolKind| top_kind == Some(k);
        if t == "supervisor" && decl_head && matches!(next(i + 2), "(" | "{") {
            // `supervisor App(strategy: :one_for_one)`: the options as detail.
            let mut detail = String::new();
            let mut j = i + 2;
            if next(j) == "(" {
                let mut d = 0i32;
                while j < toks.len() {
                    let s = toks[j].text.as_str();
                    match s {
                        "(" => d += 1,
                        ")" => d -= 1,
                        _ => {}
                    }
                    if !detail.is_empty() && !matches!(s, ")" | "," | ":" | ".") && !detail.ends_with(['(', ' ', '.']) && !detail.ends_with(':') {
                        detail.push(' ');
                    }
                    if detail.ends_with(':') && s != ":" {
                        detail.push(' ');
                    }
                    detail.push_str(s);
                    if s == "," {
                        detail.push(' ');
                    }
                    j += 1;
                    if d == 0 {
                        break;
                    }
                }
            }
            let r = token_range(text, name);
            pending = Some(DocumentSymbol {
                name: name.text.clone(),
                detail: Some(detail.replace(": :", ": :")),
                kind: SymbolKind::OBJECT,
                tags: None,
                deprecated: None,
                range: r,
                selection_range: r,
                children: Some(Vec::new()),
            });
            i = j;
            continue;
        }
        let entry_head = in_kind(SymbolKind::OBJECT)
            && toks[i].kind == potion_fmt::Kind::Word
            && i > 0
            && matches!(toks[i - 1].text.as_str(), "{" | ";");
        if entry_head {
            // `Counter(count: 100) as Clicks;`: a server; `Payments();`: a
            // supervisor of this file (its entries are reached through it);
            // `manual Room(city: _, number: _);`: one server per key.
            let manual = t == "manual" && toks[i + 1].kind == potion_fmt::Kind::Word;
            let mut v = i + manual as usize;
            let mut target = toks[v].text.clone();
            while next(v + 1) == "." {
                target.push('.');
                target.push_str(next(v + 2));
                v += 2;
            }
            // `Topic<string, Rooms.ChatMsg>()`
            let mut open = v + 1;
            let mut type_args = String::new();
            if next(open) == "<" {
                let mut d = 0i32;
                while open < toks.len() {
                    match toks[open].text.as_str() {
                        "<" => d += 1,
                        ">" => d -= 1,
                        _ => {}
                    }
                    open += 1;
                    if d == 0 {
                        break;
                    }
                }
                let args: Vec<&str> = toks[v + 1..open].iter().map(|t| t.text.as_str()).collect();
                type_args = args.join("").replace(',', ", ").replace('|', " | ");
                if target == "Topic" {
                    target.push_str(&type_args);
                }
            }
            if next(open) == "(" {
                let mut d = 0i32;
                let mut c = open;
                while c < toks.len() {
                    match toks[c].text.as_str() {
                        "(" => d += 1,
                        ")" => d -= 1,
                        _ => {}
                    }
                    if d == 0 {
                        break;
                    }
                    c += 1;
                }
                let named = next(c + 1) == "as" && toks.get(c + 2).is_some_and(|n| n.kind == potion_fmt::Kind::Word);
                let at = if named { toks[c + 2] } else { toks[v] };
                let short = if target.starts_with("Topic<") { target.as_str() } else { target.rsplit('.').next().unwrap_or(&target) };
                let keys: Vec<&str> = (open + 1..c)
                    .filter(|&a| toks[a].text == "_" && toks[a - 1].text == ":")
                    .map(|a| toks[a - 2].text.as_str())
                    .collect();
                let detail = if short.starts_with("Topic<") {
                    target.clone()
                } else if supervisors.contains(short) {
                    format!("supervisor {target}")
                } else if keys.is_empty() {
                    format!("server<{target}{type_args}>")
                } else {
                    format!("{}server<{target}{type_args}> by {}", if manual { "manual " } else { "" }, keys.join(", "))
                };
                // `... idle_timeout 60_000;`
                let after = if named { c + 3 } else { c + 1 };
                let detail = if next(after) == "idle_timeout" {
                    format!("{detail}, idle_timeout {}", next(after + 1))
                } else {
                    detail
                };
                let r = token_range(text, at);
                add(&mut stack, &mut modules, DocumentSymbol {
                    name: at.text.clone(),
                    detail: Some(detail),
                    kind: SymbolKind::FIELD,
                    tags: None,
                    deprecated: None,
                    range: r,
                    selection_range: r,
                    children: None,
                });
            }
        }
        // `migrate 0.1 to 0.2 { ... }` in a struct or server, holding its
        // `upgrade total(...)` and `downgrade ...` functions.
        if t == "migrate" && (in_kind(SymbolKind::CLASS) || in_kind(SymbolKind::STRUCT)) && name.kind == potion_fmt::Kind::Number
            && i > 0 && matches!(toks[i - 1].text.as_str(), "{" | "}")
        {
            let mut label = String::from("migrate");
            let mut j = i + 1;
            while j < toks.len() && toks[j].text != "{" {
                let s = toks[j].text.as_str();
                if s == "to" || toks[j - 1].text == "migrate" || toks[j - 1].text == "to" {
                    label.push(' ');
                }
                label.push_str(s);
                if s == "to" {
                    // (the space before the next version is added above)
                }
                j += 1;
            }
            let r = token_range(text, toks[i]);
            #[allow(deprecated)]
            let sym = DocumentSymbol {
                name: label,
                detail: None,
                kind: SymbolKind::NAMESPACE,
                tags: None,
                deprecated: None,
                range: r,
                selection_range: r,
                children: Some(Vec::new()),
            };
            pending = Some(sym);
            i = j;
            continue;
        }
        if matches!(t, "upgrade" | "downgrade") && in_kind(SymbolKind::NAMESPACE) && name.kind == potion_fmt::Kind::Word && next(i + 2) == "(" {
            let mut sig = String::new();
            let mut j = i + 2;
            while j < toks.len() && toks[j].text != "{" {
                let s = toks[j].text.as_str();
                if !sig.is_empty() && !matches!(s, "(" | ")" | "," | ":" | "<" | ">" | ".") && !sig.ends_with(['(', '<', '.']) {
                    sig.push(' ');
                }
                sig.push_str(s);
                if matches!(s, "," | ":") {
                    sig.push(' ');
                }
                j += 1;
            }
            let r = token_range(text, name);
            #[allow(deprecated)]
            add(&mut stack, &mut modules, DocumentSymbol {
                name: format!("{t} {}", name.text),
                detail: Some(sig.replace("  ", " ")),
                kind: SymbolKind::EVENT,
                tags: None,
                deprecated: None,
                range: r,
                selection_range: r,
                children: None,
            });
        }
        let handler_head = (in_kind(SymbolKind::CLASS) || in_kind(SymbolKind::INTERFACE))
            && i > 0
            && matches!(toks[i - 1].text.as_str(), "{" | "}" | ";" | "export")
            && ((matches!(t, "call" | "cast") && name.kind == potion_fmt::Kind::Word && next(i + 2) == "(") || (t == "receive" && next(i + 1) == "("));
        if handler_head {
            // `export call get(state: Cache, key: string): T timeout 1000`
            let (name, mut j) = if t == "receive" { (toks[i], i + 1) } else { (*name, i + 2) };
            let mut sig = String::new();
            while j < toks.len() && !matches!(toks[j].text.as_str(), "{" | ";" | "->" | "if") {
                let s = toks[j].text.as_str();
                if !sig.is_empty() && !matches!(s, "(" | ")" | "," | ":" | "<" | ">" | ".") && !sig.ends_with(['(', '<', '.']) {
                    sig.push(' ');
                }
                sig.push_str(s);
                if matches!(s, "," | ":") {
                    sig.push(' ');
                }
                j += 1;
            }
            // A clause of the signature before: the same entry.
            let params = param_count(&toks, if t == "receive" { i + 1 } else { i + 2 });
            let clause = signature.as_ref() == Some(&(name.text.clone(), params));
            signature = (toks.get(j).is_some_and(|e| e.text == ";")).then(|| (name.text.clone(), params)).or(if clause { signature.clone() } else { None });
            let export = toks[i - 1].text == "export";
            let head = match t {
                "receive" => String::new(),
                _ => format!("{}{t} ", if export { "export " } else { "" }),
            };
            let r = token_range(text, name);
            if !clause { add(&mut stack, &mut modules, DocumentSymbol {
                name: name.text.clone(),
                detail: Some(format!("{head}{}", sig.replace("  ", " "))),
                kind: SymbolKind::METHOD,
                tags: None,
                deprecated: None,
                range: r,
                selection_range: r,
                children: None,
            }); }
        }
        // `interface Bag<Item> for T { ... }`: its functions as children.
        if t == "interface" && decl_head && name.kind == potion_fmt::Kind::Word && matches!(next(i + 2), "<" | "for") {
            let mut detail = String::new();
            let mut j = i + 2;
            while j < toks.len() && toks[j].text != "{" {
                let s = toks[j].text.as_str();
                if !detail.is_empty() && !matches!(s, "<" | ">" | "," | ".") && !detail.ends_with(['<', '.']) {
                    detail.push(' ');
                }
                detail.push_str(s);
                j += 1;
            }
            let r = token_range(text, name);
            #[allow(deprecated)]
            let sym = DocumentSymbol {
                name: name.text.clone(),
                detail: Some(if detail.starts_with('<') { detail } else { format!(" {detail}") }),
                kind: SymbolKind::INTERFACE,
                tags: None,
                deprecated: None,
                range: r,
                selection_range: r,
                children: Some(Vec::new()),
            };
            pending = Some(sym);
            i = j;
            continue;
        }
        // `partial struct User { ... }`: another part of a struct or server.
        if matches!(t, "struct" | "server") && decl_head && next(i + 2) == "{" && name.kind == potion_fmt::Kind::Word {
            let r = token_range(text, name);
            #[allow(deprecated)]
            let sym = DocumentSymbol {
                name: name.text.clone(),
                detail: (t == "server" && i > 0 && toks[i - 1].text == "extern").then(|| "extern ".to_string()),
                kind: if t == "server" { SymbolKind::CLASS } else { SymbolKind::STRUCT },
                tags: None,
                deprecated: None,
                range: r,
                selection_range: r,
                children: Some(Vec::new()),
            };
            pending = Some(sym);
            i += 2;
            continue;
        }
        if matches!(t, "struct" | "server")
            && decl_head
            && toks.get(i + 2).is_some_and(|n| matches!(n.text.as_str(), "(" | "<"))
        {
            // `struct Page<T>(items: list<T>, next: int = 0)`: the type
            // parameters and fields as detail, the fields as children.
            let mut detail = String::new();
            let mut fields = Vec::new();
            let mut j = i + 2;
            let mut d = 0i32;
            while j < toks.len() {
                let s = toks[j].text.as_str();
                match s {
                    "(" | "<" | "[" => d += 1,
                    ")" | ">" | "]" => d -= 1,
                    _ => {}
                }
                if d == 1 && toks[j].kind == potion_fmt::Kind::Word && toks.get(j + 1).is_some_and(|c| c.text == ":")
                    && matches!(toks[j - 1].text.as_str(), "(" | ",")
                {
                    // The field's type (and default) up to its `,` or `)`.
                    let mut ty = String::new();
                    let mut k = j + 2;
                    let mut e = 0i32;
                    while k < toks.len() {
                        let s = toks[k].text.as_str();
                        match s {
                            "(" | "<" | "[" | "{" => e += 1,
                            ")" | ">" | "]" | "}" if e > 0 => e -= 1,
                            "," | ")" if e == 0 => break,
                            _ => {}
                        }
                        // `list<Recursive.Item>`: no spaces around `.`
                        // (`Ok(int)`: a pattern's types, glued to its name)
                        let call = s == "(" && ty.ends_with(|c: char| c.is_alphanumeric() || c == '_');
                        if !ty.is_empty() && !call && !matches!(s, ")" | "," | "<" | ">" | "]" | ".") && !ty.ends_with(['(', '<', '[', '.']) {
                            ty.push(' ');
                        }
                        ty.push_str(s);
                        k += 1;
                    }
                    let r = token_range(text, toks[j]);
                    #[allow(deprecated)]
                    fields.push(DocumentSymbol {
                        name: toks[j].text.clone(),
                        detail: Some(ty.replace(" ,", ",").replace("{ }", "{}")),
                        kind: SymbolKind::FIELD,
                        tags: None,
                        deprecated: None,
                        range: r,
                        selection_range: r,
                        children: None,
                    });
                }
                if !detail.is_empty() && !matches!(s, "(" | ")" | "," | ":" | "<" | ">" | ".") && !detail.ends_with(['(', '<', '.']) {
                    detail.push(' ');
                }
                detail.push_str(s);
                if matches!(s, "," | ":") {
                    detail.push(' ');
                }
                j += 1;
                if d == 0 && s == ")" {
                    break;
                }
            }
            // `: Shape, Bag<int>`: the interfaces it implements.
            if toks.get(j).is_some_and(|c| c.text == ":") {
                while j < toks.len() && !matches!(toks[j].text.as_str(), "{" | ";") {
                    let s = toks[j].text.as_str();
                    if !matches!(s, "<" | ">" | "," | ":" | ".") && !detail.ends_with(['<', '.']) {
                        detail.push(' ');
                    }
                    detail.push_str(s);
                    j += 1;
                }
            }
            let r = token_range(text, name);
            // `extern server Rooms(...)`: `extern (size: int)`.
            let external = if t == "server" && i > 0 && toks[i - 1].text == "extern" {
                "extern "
            } else if t == "struct" && i > 0 && toks[i - 1].text == "export" {
                "export "
            } else {
                ""
            };
            #[allow(deprecated)]
            let sym = DocumentSymbol {
                name: name.text.clone(),
                detail: Some(format!("{external}{}", detail.replace("  ", " ").replace(" ,", ",").replace(", )", ")").replace("{ }", "{}"))),
                kind: if t == "server" { SymbolKind::CLASS } else { SymbolKind::STRUCT },
                tags: None,
                deprecated: None,
                range: r,
                selection_range: r,
                children: Some(fields),
            };
            pending = Some(sym);
            // Skip the fields (their `:` and defaults are not declarations).
            i = j;
            continue;
        }
        if t == "sigil" && i > 0 && toks[i - 1].text == "native" && name.kind == potion_fmt::Kind::Word && next(i + 2) == ":" {
            // `export native sigil r: regex;`: detail `export native: regex`.
            let mut j = i + 3;
            while j < toks.len() && !matches!(toks[j].text.as_str(), ";" | "}") {
                j += 1;
            }
            let export = i > 1 && toks[i - 2].text == "export";
            let ty = join_code(toks[i + 3..j].iter().map(|t| t.text.as_str()));
            let r = token_range(text, name);
            let sym = DocumentSymbol {
                name: name.text.clone(),
                detail: Some(format!("{}native: {ty}", if export { "export " } else { "" })),
                kind: SymbolKind::KEY,
                tags: None,
                deprecated: None,
                range: r,
                selection_range: r,
                children: None,
            };
            add(&mut stack, &mut modules, sym);
            i = j;
            continue;
        }
        // `export const READ = 0b100;` in a module, struct or server: detail
        // the declaration as written.
        if t == "const"
            && name.kind == potion_fmt::Kind::Word
            && resolve::is_const_name(&name.text)
            && matches!(next(i + 2), "=" | ":")
            && stack.last().is_some_and(|(_, d)| *d == depth)
        {
            let mut j = i + 2;
            let mut d = 0i32;
            while j < toks.len() {
                match toks[j].text.as_str() {
                    "(" | "[" | "{" => d += 1,
                    ")" | "]" | "}" if d == 0 => break,
                    ")" | "]" | "}" => d -= 1,
                    ";" if d == 0 => break,
                    _ => {}
                }
                j += 1;
            }
            let export = i > 0 && toks[i - 1].text == "export";
            let code = join_code(toks[i + 2..j].iter().map(|t| t.text.as_str()));
            let code = if code.starts_with(':') { code } else { format!(" {code}") };
            let r = token_range(text, name);
            let sym = DocumentSymbol {
                name: name.text.clone(),
                detail: Some(format!("{}const {}{code}", if export { "export " } else { "" }, name.text)),
                kind: SymbolKind::CONSTANT,
                tags: None,
                deprecated: None,
                range: r,
                selection_range: r,
                children: None,
            };
            add(&mut stack, &mut modules, sym);
            i = j;
            continue;
        }
        if t == "pattern"
            && name.kind == potion_fmt::Kind::Word
            && matches!(next(i + 2), "(" | "<")
            && i > 0
            && matches!(toks[i - 1].text.as_str(), "{" | "}" | ";" | "export")
        {
            // `export pattern Ok<T>(value: T) -> (#ok, value);`: detail
            // `export <T>(value: T) -> (#ok, value)`.
            let mut j = i + 2;
            while j < toks.len() && !matches!(toks[j].text.as_str(), ";" | "}") {
                j += 1;
            }
            let export = toks[i - 1].text == "export";
            let code = join_code(toks[i + 2..j].iter().map(|t| t.text.as_str()));
            let r = token_range(text, name);
            let sym = DocumentSymbol {
                name: name.text.clone(),
                detail: Some(format!("{}{code}", if export { "export " } else { "" })),
                kind: SymbolKind::CONSTRUCTOR,
                tags: None,
                deprecated: None,
                range: r,
                selection_range: r,
                children: None,
            };
            add(&mut stack, &mut modules, sym);
            i = j;
            continue;
        }
        // (`extern module "Potion.task@" as Run`: a module named by a string)
        let quoted_extern = name.kind == potion_fmt::Kind::Str
            && i >= 1
            && toks[i - 1].text == "extern"
            && toks.get(i + 2).is_some_and(|a| a.text == "as")
            && toks.get(i + 3).is_some_and(|a| a.kind == potion_fmt::Kind::Word);
        if t == "module" && (name.kind == potion_fmt::Kind::Word || quoted_extern) {
            // `extern module math as Math` is known in code as `Math`.
            let is_extern = i >= 1 && matches!(toks[i - 1].text.as_str(), "extern" | "elixir" | "rust");
            // `Date.Range`: the target is the whole path, the name its last segment.
            let mut last = i + 1;
            while is_extern
                && toks.get(last + 1).is_some_and(|d| d.text == "." || d.text == "::")
                && toks.get(last + 2).is_some_and(|s| s.kind == potion_fmt::Kind::Word)
            {
                last += 2;
            }
            let target: String = toks[i + 1..=last].iter().map(|t| t.text.as_str()).collect();
            let aliased = is_extern
                && toks.get(last + 1).is_some_and(|a| a.text == "as")
                && toks.get(last + 2).is_some_and(|a| a.kind == potion_fmt::Kind::Word);
            let name = if aliased { toks[last + 2] } else { toks[last] };
            let show_target = aliased || last > i + 1;
            let r = token_range(text, name);
            let before = |k: usize| if i >= k { toks[i - k].text.as_str() } else { "" };
            let detail = match (before(2), before(1)) {
                ("extern", "elixir") => Some("extern elixir"),
                ("extern", "rust") => Some("extern rust"),
                (_, "extern") => Some("extern"),
                (_, "pure") => Some("pure"),
                _ => None,
            };
            let detail = detail.map(|d| if show_target { format!("{d} {target}") } else { d.to_string() });
            pending = Some(DocumentSymbol {
                name: name.text.clone(),
                detail,
                kind: SymbolKind::MODULE,
                tags: None,
                deprecated: None,
                range: r,
                selection_range: r,
                children: Some(Vec::new()),
            });
        } else if t == "type"
            && name.kind == potion_fmt::Kind::Word
            && toks.get(i + 2).is_some_and(|e| matches!(e.text.as_str(), "=" | "<" | ";"))
            && i > 0
            && matches!(toks[i - 1].text.as_str(), "{" | "}" | ";" | "export" | "native")
        {
            // `type R = (:ok, int) | :none;`: the type as detail;
            // `type Pair<T> = (T, T);`: `<T> = (T, T)`; `export ` and
            // `native ` first (`native type list<T>;`: `native <T>`).
            let before = |k: usize| if i >= k { toks[i - k].text.as_str() } else { "" };
            let native = before(1) == "native";
            let export = before(1) == "export" || (native && before(2) == "export");
            let mut detail = format!("{}{}", if export { "export " } else { "" }, if native { "native " } else { "" });
            let mut j = if matches!(toks[i + 2].text.as_str(), "<" | ";") { i + 2 } else { i + 3 };
            while j < toks.len() && toks[j].text != ";" {
                let s = toks[j].text.as_str();
                // `server<T>: pid<T.receive>` (a native type's conversion)
                // (`[port: int, :inet]`: no space inside the brackets)
                // (`Ok(T)`: a pattern's types, glued to its name)
                let glue = matches!(s, ")" | "," | ">" | "<" | "." | ":" | "]")
                    || detail.ends_with(['(', '<', '.', ' ', '['])
                    || detail.is_empty()
                    || (s == "(" && detail.ends_with(|c: char| c.is_alphanumeric() || c == '_'));
                if !glue {
                    detail.push(' ');
                }
                detail.push_str(s);
                j += 1;
            }
            let r = token_range(text, name);
            let sym = DocumentSymbol {
                name: name.text.clone(),
                detail: Some(detail),
                kind: SymbolKind::TYPE_PARAMETER,
                tags: None,
                deprecated: None,
                range: r,
                selection_range: r,
                children: None,
            };
            add(&mut stack, &mut modules, sym);
        } else if t == "function" && name.kind == potion_fmt::Kind::Word {
            // `function encode! as encode(...)`: code uses the alias.
            let aliased = toks.get(i + 2).is_some_and(|a| a.text == "as")
                && toks.get(i + 3).is_some_and(|a| a.kind == potion_fmt::Kind::Word);
            let target = name.text.clone();
            let name = if aliased { toks[i + 3] } else { name };
            // Signature detail: everything up to the body's `{`.
            let mut sig = String::new();
            let mut j = if aliased { i + 4 } else { i + 2 };
            // (up to a clause's guard or a `-> value;` body too)
            while j < toks.len() && !matches!(toks[j].text.as_str(), "{" | ";" | "->" | "if") {
                let s = toks[j].text.as_str();
                if !sig.is_empty()
                    && !matches!(s, "(" | ")" | "," | ":" | "<" | ">" | ".")
                    && !sig.ends_with(['(', '<', '.'])
                {
                    sig.push(' ');
                }
                sig.push_str(s);
                if matches!(s, "," | ":") {
                    sig.push(' ');
                }
                j += 1;
            }
            // Modifiers before `function`: `export`? `pure`/`native`/`inline`?
            // (all of them: `export portable inline function`)
            let modifier = |k: usize| matches!(toks[k].text.as_str(), "export" | "portable" | "pure" | "unchecked" | "native" | "inline");
            let mut first = i;
            while first > 0 && modifier(first - 1) {
                first -= 1;
            }
            let mut visibility = String::new();
            for k in first..i {
                visibility.push_str(&toks[k].text);
                visibility.push(' ');
            }
            if aliased {
                visibility.push_str(&target);
                visibility.push(' ');
            }
            let r = token_range(text, name);
            let sym = DocumentSymbol {
                name: name.text.clone(),
                detail: Some(format!("{visibility}{}", sig.replace("  ", " "))),
                kind: SymbolKind::FUNCTION,
                tags: None,
                deprecated: None,
                range: r,
                selection_range: r,
                children: None,
            };
            // A clause of the signature before: the same entry.
            let params = param_count(&toks, if aliased { i + 4 } else { i + 2 });
            let clause = signature.as_ref() == Some(&(name.text.clone(), params));
            signature = (toks.get(j).is_some_and(|e| e.text == ";")).then(|| (name.text.clone(), params)).or(if clause { signature.clone() } else { None });
            if !clause {
                add(&mut stack, &mut modules, sym);
            }
        }
        i += 1;
    }
    // An unclosed body while typing: keep what is open.
    while let Some((sym, _)) = stack.pop() {
        add(&mut stack, &mut modules, sym);
    }
    if let Some(p) = pending {
        modules.push(p);
    }
    // `provide { Store: App.Memory, Log as Audit: ... }`: the block, its
    // entries inside by type (and name).
    let mut depth = 0usize;
    for (i, t) in toks.iter().enumerate() {
        match t.text.as_str() {
            "{" | "(" | "[" => depth += 1,
            "}" | ")" | "]" => depth = depth.saturating_sub(1),
            "provide" if depth == 0 && toks.get(i + 1).is_some_and(|n| n.text == "{") && (i == 0 || matches!(toks[i - 1].text.as_str(), "}" | ";")) => {
                let mut past = 0usize;
                let mut d = 0usize;
                let mut children = Vec::new();
                let mut end = i + 1;
                for (j, u) in toks.iter().enumerate().skip(i + 1) {
                    match u.text.as_str() {
                        "{" | "(" | "[" => d += 1,
                        "}" | ")" | "]" => {
                            d -= 1;
                            if d == 0 {
                                end = j;
                                break;
                            }
                        }
                        _ if j >= past && d == 1 && u.kind == potion_fmt::Kind::Word && matches!(toks[j - 1].text.as_str(), "{" | ",") => {
                            // The type up to `:` (`server<Users>`, `Log as Audit`).
                            let mut name = String::new();
                            let mut q = j;
                            let mut angle = 0i32;
                            while q < toks.len() && !(angle == 0 && toks[q].text == ":") && !matches!(toks[q].text.as_str(), "{" | "}") {
                                match toks[q].text.as_str() {
                                    "<" => angle += 1,
                                    ">" => angle -= 1,
                                    _ => {}
                                }
                                if toks[q].text == "as" {
                                    name.push(' ');
                                }
                                name.push_str(&toks[q].text);
                                if matches!(toks[q].text.as_str(), "," | "as") {
                                    name.push(' ');
                                }
                                q += 1;
                            }
                            past = q;
                            let r = token_range(text, u);
                            #[allow(deprecated)]
                            children.push(DocumentSymbol { name, detail: None, kind: SymbolKind::PROPERTY, tags: None, deprecated: None, range: r, selection_range: r, children: None });
                        }
                        _ => {}
                    }
                }
                let r = token_range(text, t);
                let range = Range::new(r.start, token_range(text, toks[end]).end);
                #[allow(deprecated)]
                modules.push(DocumentSymbol { name: t.text.clone(), detail: None, kind: SymbolKind::NAMESPACE, tags: None, deprecated: None, range, selection_range: r, children: Some(children) });
            }
            _ => {}
        }
    }
    modules.sort_by_key(|m| m.range.start);
    modules
}

// ---------- completion ----------

const KEYWORDS: [&str; 32] = [
    "module", "struct", "extern", "unchecked", "export", "portable", "pure", "inline", "function", "return", "let", "if", "else", "true", "false",
    "namespace", "use", "match", "type", "receive", "receives", "spawn", "spawn_link", "after", "for", "in", "while", "const", "break", "continue", "try", "raise",
];
/// In a Potion body of an `extern rust` function: the block's functions
/// by bare name, in place of the Potion module's (those need `Module.f`).
fn extern_body_completions(text: &str, pos: Position, items: &mut Vec<CompletionItem>) {
    let Ok(tokens) = potion_fmt::tokenize(text) else { return };
    let tokens: Vec<_> = tokens.into_iter().filter(|t| t.kind != potion_fmt::Kind::Comment).collect();
    let here = (pos.line as usize + 1, pos.character as usize);
    // The extern block around the cursor: its name (or alias) when it is.
    let mut name = None;
    for (i, t) in tokens.iter().enumerate() {
        if t.text != "extern" || t.kind != potion_fmt::Kind::Word {
            continue;
        }
        let Some(open) = (i..tokens.len()).find(|&k| matches!(tokens[k].text.as_str(), "{" | ";")) else { break };
        if tokens[open].text != "{" {
            continue;
        }
        let mut depth = 0i32;
        let Some(close) = (open..tokens.len()).find(|&k| {
            match tokens[k].text.as_str() {
                "{" => depth += 1,
                "}" => depth -= 1,
                _ => {}
            }
            depth == 0
        }) else { break };
        if (tokens[open].line, tokens[open].col) < here && here <= (tokens[close].line, tokens[close].col) {
            let head = &tokens[i..open];
            name = match head.iter().position(|t| t.text == "as") {
                Some(a) => head.get(a + 1),
                None => head.iter().rev().find(|t| t.kind == potion_fmt::Kind::Word),
            }
            .map(|t| t.text.clone());
            break;
        }
    }
    let Some(name) = name else { return };
    let syms = document_symbols(text);
    let Some(block) = syms.iter().find(|m| m.name == name && m.detail.as_deref().is_some_and(|d| d.starts_with("extern"))) else { return };
    let module_fns: Vec<&str> = syms
        .iter()
        .filter(|m| m.kind != SymbolKind::STRUCT && !m.detail.as_deref().is_some_and(|d| d.starts_with("extern")))
        .flat_map(|m| m.children.iter().flatten())
        .filter(|f| f.kind != SymbolKind::STRUCT)
        .map(|f| f.name.as_str())
        .collect();
    items.retain(|i| !(i.kind == Some(CompletionItemKind::FUNCTION) && module_fns.contains(&i.label.as_str())));
    for f in block.children.iter().flatten() {
        items.push(CompletionItem { label: f.name.clone(), kind: Some(CompletionItemKind::FUNCTION), detail: f.detail.clone(), ..Default::default() });
    }
}

/// On "`x` is never reassigned, use `const`": a quick fix turning the
/// declaration's `let` into `const` (also in an `if`, `while` or `for` head).
fn const_actions(text: &str, uri: &Uri, diagnostics: &[Diagnostic]) -> Vec<CodeActionOrCommand> {
    let Ok(tokens) = potion_fmt::tokenize(text) else { return Vec::new() };
    let lines: Vec<&str> = text.lines().collect();
    let mut out = Vec::new();
    for d in diagnostics.iter().filter(|d| d.message.ends_with("reassigned, use `const`")) {
        let line = d.range.start.line as usize;
        let col = utf16_to_char_col(lines.get(line).copied().unwrap_or(""), d.range.start.character as usize);
        let code: Vec<&potion_fmt::Token> = tokens.iter().filter(|t| t.kind != potion_fmt::Kind::Comment).collect();
        let is_let = |t: &&&potion_fmt::Token| t.kind == potion_fmt::Kind::Word && t.text == "let";
        let at = code.iter().position(|t| (t.line, t.col) >= (line + 1, col)).unwrap_or(code.len());
        // The first `let` at or after the warning's start, before its
        // statement ends, or (in a head, `if (let p = v)`) the one just before.
        let after = code[at..].iter().take_while(|t| !matches!(t.text.as_str(), ";" | "{")).find(is_let);
        let before = || code[..at].iter().rev().take_while(|t| !matches!(t.text.as_str(), ";" | "{" | "}")).find(is_let);
        let Some(t) = after.or_else(before) else {
            continue;
        };
        let l = lines.get(t.line - 1).copied().unwrap_or("");
        let start = l.chars().take(t.col).map(char::len_utf16).sum::<usize>() as u32;
        let range = Range::new(Position::new(t.line as u32 - 1, start), Position::new(t.line as u32 - 1, start + 3));
        #[allow(clippy::mutable_key_type)]
        let changes = HashMap::from([(uri.clone(), vec![TextEdit { range, new_text: "const".into() }])]);
        out.push(CodeActionOrCommand::CodeAction(CodeAction {
            title: "Use `const`".into(),
            kind: Some(CodeActionKind::QUICKFIX),
            diagnostics: Some(vec![d.clone()]),
            edit: Some(WorkspaceEdit { changes: Some(changes), ..Default::default() }),
            is_preferred: Some(true),
            ..Default::default()
        }));
    }
    out
}

/// After `#` (or in `#lo`): the atoms used in the file, but the one being typed.
fn file_atom_items(text: &str, tdp: &TextDocumentPositionParams) -> Option<Vec<CompletionItem>> {
    let line0 = tdp.position.line as usize;
    let line = text.lines().nth(line0)?;
    let col = utf16_to_char_col(line, tdp.position.character as usize);
    let chars: Vec<char> = line.chars().collect();
    let mut st = col.min(chars.len());
    while st > 0 && (chars[st - 1].is_alphanumeric() || chars[st - 1] == '_') {
        st -= 1;
    }
    if st == 0 || chars[st - 1] != '#' {
        return None;
    }
    let st = st - 1;
    let typed: String = chars[st..col].iter().collect();
    let utf16 = |c: usize| chars.iter().take(c).map(|c| c.len_utf16()).sum::<usize>() as u32;
    let range = Range::new(Position::new(line0 as u32, utf16(st)), Position::new(line0 as u32, utf16(col)));
    let tokens = potion_fmt::tokenize(text).ok()?;
    let mut seen = std::collections::HashSet::new();
    let items: Vec<CompletionItem> = tokens
        .iter()
        .filter(|t| t.kind == potion_fmt::Kind::Atom && t.text != typed && seen.insert(t.text.clone()))
        .map(|t| CompletionItem {
            label: t.text.clone(),
            kind: Some(CompletionItemKind::ENUM_MEMBER),
            text_edit: Some(CompletionTextEdit::Edit(TextEdit { range, new_text: t.text.clone() })),
            ..Default::default()
        })
        .collect();
    Some(items)
}

/// On "atoms are written with `#`": every old `:ok` atom of the file as `#ok`
/// (potion-fmt reads them, so only their `:` changes).
fn atom_actions(text: &str, uri: &Uri, diagnostics: &[Diagnostic]) -> Vec<CodeActionOrCommand> {
    let Some(d) = diagnostics.iter().find(|d| d.message.starts_with("atoms are written with `#`")) else { return Vec::new() };
    let edits = old_atom_edits(text);
    if edits.is_empty() {
        return Vec::new();
    }
    #[allow(clippy::mutable_key_type)]
    let changes = HashMap::from([(uri.clone(), edits)]);
    vec![CodeActionOrCommand::CodeAction(CodeAction {
        title: "Write atoms with `#` (`:ok` → `#ok`) in this file".into(),
        kind: Some(CodeActionKind::QUICKFIX),
        diagnostics: Some(vec![d.clone()]),
        edit: Some(WorkspaceEdit { changes: Some(changes), ..Default::default() }),
        is_preferred: Some(true),
        ..Default::default()
    })]
}

/// The `:` of each old-style atom, replaced by `#`.
fn old_atom_edits(text: &str) -> Vec<TextEdit> {
    let Ok(tokens) = potion_fmt::tokenize(text) else { return Vec::new() };
    let lines: Vec<&str> = text.lines().collect();
    tokens
        .iter()
        .filter(|t| t.kind == potion_fmt::Kind::Atom)
        .filter_map(|t| {
            let l = lines.get(t.line - 1)?;
            (l.chars().nth(t.col)? == ':').then(|| {
                let start = l.chars().take(t.col).map(char::len_utf16).sum::<usize>() as u32;
                let line = t.line as u32 - 1;
                TextEdit { range: Range::new(Position::new(line, start), Position::new(line, start + 1)), new_text: "#".into() }
            })
        })
        .collect()
}

/// A pattern's outline entry as a completion: `Circle`, `pattern (r: float) -> (#circle, r)`.
fn pattern_item(s: DocumentSymbol) -> CompletionItem {
    let d = s.detail.unwrap_or_default();
    CompletionItem {
        label: s.name,
        kind: Some(CompletionItemKind::CONSTRUCTOR),
        detail: Some(format!("pattern {}", d.strip_prefix("export ").unwrap_or(&d))),
        ..Default::default()
    }
}

/// The exported patterns of module source `src`, as completions.
fn exported_patterns(src: &str) -> Vec<CompletionItem> {
    document_symbols(src)
        .into_iter()
        .flat_map(|m| m.children.unwrap_or_default())
        .filter(|c| c.kind == SymbolKind::CONSTRUCTOR && c.detail.as_deref().is_some_and(|d| d.starts_with("export ")))
        .map(pattern_item)
        .collect()
}

fn completions(text: &str) -> Vec<CompletionItem> {
    let mut items: Vec<CompletionItem> = KEYWORDS
        .iter()
        .map(|k| CompletionItem {
            label: k.to_string(),
            kind: Some(CompletionItemKind::KEYWORD),
            ..Default::default()
        })
        .chain(potion::parser::NATIVE_TYPES.iter().map(|(t, _)| CompletionItem {
            label: t.to_string(),
            kind: Some(CompletionItemKind::TYPE_PARAMETER),
            detail: Some("built-in type".into()),
            ..Default::default()
        }))
        // `send`, `self`, `monitor`, ...: Core's built-in functions.
        .chain(potion::parser::NATIVE_FUNCTIONS.iter().filter_map(|f| potion::builtin::native_function(f)).map(|f| {
            let params: Vec<String> = f.params.iter().map(|p| format!("{}: {}", p.name, type_name(&p.ty))).collect();
            CompletionItem {
                label: f.name.clone(),
                kind: Some(CompletionItemKind::FUNCTION),
                detail: Some(format!("({}): {}", params.join(", "), type_name(&f.ret))),
                ..Default::default()
            }
        }))
        // Core's exported types (`Down<K>`, `ExitReason`, `Option<T>`, ...).
        .chain(potion::builtin::prelude().iter().filter(|d| d.export && !d.native).map(|d| CompletionItem {
            label: d.name.clone(),
            kind: Some(CompletionItemKind::TYPE_PARAMETER),
            detail: Some(if d.params.is_empty() { format!("type = {}", type_name(&d.ty)) } else { format!("type<{}> = {}", d.params.join(", "), type_name(&d.ty)) }),
            ..Default::default()
        }))
        .collect();
    // Core's patterns: `Ok`, `Error`.
    let own: Vec<String> = document_symbols(text).into_iter().flat_map(|m| m.children.unwrap_or_default()).map(|c| c.name).collect();
    // `atom` and `atom<T>`, `ref` and `ref<T>`: one name each.
    let mut seen = std::collections::HashSet::new();
    items.retain(|i| i.kind != Some(CompletionItemKind::TYPE_PARAMETER) || seen.insert(i.label.clone()));
    items.extend(exported_patterns(potion::builtin::source_of("Core").map(|(_, src)| src).unwrap_or("")).into_iter().filter(|i| !own.contains(&i.label)));
    // The lib modules: `String`, `Option`, `Env`, ...
    for (file, _) in potion::builtin::FILES {
        let name = file.trim_end_matches(".potion");
        // `Json/Key.potion` is `Json.Key`, offered after `Json.`; what is in
        // `Core` has a bare name.
        let name = name.strip_prefix("Core/").unwrap_or(name);
        if name.contains('/') {
            continue;
        }
        // (`Option` is already there as a type)
        if name != "Core" && !items.iter().any(|i| i.label == name) {
            items.push(CompletionItem {
                label: name.to_string(),
                kind: Some(CompletionItemKind::MODULE),
                detail: Some(format!("lib/{file}")),
                ..Default::default()
            });
        }
    }
    let struct_item = |s: DocumentSymbol| CompletionItem {
        label: s.name,
        kind: Some(CompletionItemKind::STRUCT),
        detail: s.detail.map(|d| format!("struct {d}")),
        ..Default::default()
    };
    for m in document_symbols(text) {
        if m.kind == SymbolKind::STRUCT {
            // `User(...)`, `User.guest()`: its functions come after a `.`.
            items.push(struct_item(m));
            continue;
        }
        if m.detail.as_deref().is_some_and(|d| d.starts_with("extern")) {
            // Its struct (`struct Day(...)`): a type and a pattern.
            for c in m.children.iter().flatten().filter(|c| c.kind == SymbolKind::STRUCT && c.name != m.name) {
                let mut c = c.clone();
                c.detail = c.detail.map(|d| d.trim_start_matches("export ").to_string());
                items.push(struct_item(c));
            }
            // Called as `name.function(...)`.
            items.push(CompletionItem {
                label: m.name,
                kind: Some(CompletionItemKind::MODULE),
                detail: m.detail,
                ..Default::default()
            });
            continue;
        }
        for f in m.children.unwrap_or_default() {
            if f.kind == SymbolKind::STRUCT {
                items.push(struct_item(f));
                continue;
            }
            if f.kind == SymbolKind::CONSTRUCTOR {
                items.push(pattern_item(f));
                continue;
            }
            items.push(CompletionItem {
                label: f.name,
                kind: Some(CompletionItemKind::FUNCTION),
                detail: f.detail,
                ..Default::default()
            });
        }
    }
    items
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reports_parse_error_with_range() {
        let src = "module M {\n    function f(): int { return 1 }\n}\n";
        let d = diagnostics(src);
        assert_eq!(d.len(), 1);
        assert!(d[0].message.contains("expected `;`"), "{}", d[0].message);
        assert_eq!(d[0].range.start.line, 1);
    }

    #[test]
    fn clean_file_has_no_diagnostics() {
        let src = std::fs::read_to_string("../../examples/Math.potion").unwrap();
        assert!(diagnostics(&src).is_empty());
    }

    #[test]
    fn outline_lists_functions_under_module() {
        let src = std::fs::read_to_string("../../examples/Math.potion").unwrap();
        let syms = document_symbols(&src);
        assert_eq!(syms.len(), 1);
        assert_eq!(syms[0].name, "Math");
        let names: Vec<_> = syms[0].children.as_ref().unwrap().iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["fact", "fib", "fib_loop", "average", "check", "between"]);
        let fib = &syms[0].children.as_ref().unwrap()[1];
        assert_eq!(fib.detail.as_deref(), Some("export (n: int): int"));
    }

    #[test]
    fn outline_shows_pure_modifier() {
        let src = "pure module P {\n    export pure function sq(x: int): int { return x * x; }\n}\n";
        let syms = document_symbols(src);
        let sq = &syms[0].children.as_ref().unwrap()[0];
        assert_eq!(sq.detail.as_deref(), Some("export pure (x: int): int"));
    }

    #[test]
    fn outline_leaves_out_hidden_lib_modules() {
        // lib/Int.potion: the lib module and its run time in one file.
        let src = potion::builtin::source_of("Int").unwrap().1;
        let syms = document_symbols(src);
        let names: Vec<_> = syms.iter().map(|s| s.name.as_str()).collect();
        assert!(names.contains(&"Int"), "{names:?}");
        // Nothing of `module "Potion.num@" { ... }`, at the top or nested.
        assert!(!names.contains(&"add"), "{names:?}");
        let int = syms.iter().find(|s| s.name == "Int").unwrap();
        assert!(int.children.iter().flatten().all(|c| c.name != "add"));
    }

    #[test]
    fn outline_extern_alias() {
        let src = "extern elixir module String as Str {\n    function upcase(s: string): string;\n}\n";
        let syms = document_symbols(src);
        assert_eq!(syms[0].name, "Str");
        assert_eq!(syms[0].detail.as_deref(), Some("extern elixir String"));
        assert_eq!(syms[0].children.as_ref().unwrap()[0].name, "upcase");
    }

    #[test]
    fn outline_dotted_extern() {
        let syms = document_symbols("extern elixir module Date.Range {\n    function new(a: int): int;\n}\n");
        assert_eq!(syms[0].name, "Range");
        assert_eq!(syms[0].detail.as_deref(), Some("extern elixir Date.Range"));
    }

    #[test]
    fn unused_use_underlines_the_line() {
        let text = "use System;\nmodule M {\n    export function f(): int {\n        return 1;\n    }\n}\n";
        let r = warning_range(text, 1, 1);
        assert_eq!((r.start.line, r.start.character, r.end.character), (0, 0, 11));
        let r = warning_range(text, 3, 5);
        assert_eq!((r.start.line, r.start.character), (2, 20));
    }

    fn hover_text(src: &str, line0: usize, col: usize) -> Option<String> {
        match hover(&Docs::new(), None, src, line0, col)?.contents {
            HoverContents::Markup(m) => {
                Some(m.value.trim_start_matches("```potion\n").split("\n```").next().unwrap_or("").to_string())
            }
            _ => None,
        }
    }

    #[test]
    fn lib_modules() {
        let src = "server Database(password: string) {\n}\nsupervisor App {\n    Database(password: Env.require(\"DB_PASSWORD\"));\n}\n";
        let r = resolve::resolve(src).unwrap();
        let line = src.lines().nth(3).unwrap();
        let at = |needle: &str| r.token_at(3, line.find(needle).unwrap()).unwrap();
        assert_eq!(r.remote.get(&at("Env")), Some(&("Env".to_string(), None)));
        assert_eq!(r.remote.get(&at("require")), Some(&("Env".to_string(), Some("require".to_string()))));
        let labels: Vec<String> = completions(src).into_iter().map(|i| i.label).collect();
        assert!(labels.iter().any(|l| l == "Env") && labels.iter().any(|l| l == "String"));
        assert!(!labels.iter().any(|l| l == "Core"));
        assert_eq!(labels.iter().filter(|l| *l == "Option").count(), 1);
    }

    #[test]
    fn partial_parts() {
        let dir = std::env::temp_dir().join(format!("potion-lsp-partial-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let main = "partial server Counter(count: int = 0) {\n    export call get(state: Counter): int {\n        return state.count;\n    }\n}\n";
        let part = "extern module erlang {\n    function max(a: int, b: int): int;\n}\n\npartial server Counter {\n    export cast add(state: Counter, n: int): Counter {\n        return {...state, count: erlang.max(0, state.count + n)};\n    }\n}\n";
        std::fs::write(dir.join("counter.potion"), main).unwrap();
        std::fs::write(dir.join("counter.ops.potion"), part).unwrap();
        let (merged, segs) = with_parts(&Docs::new(), &dir.join("counter.ops.potion"), part).unwrap();
        assert_eq!(segs.len(), 2);
        assert_eq!(segs[1].0, part.lines().count() + 1);
        let r = resolve_typed(Some(&dir.join("counter.ops.potion")), &merged).unwrap();
        // both parts' handlers, and `add` is not in the extern block above it
        let sd = r.local_struct("Counter").unwrap();
        let names: Vec<&str> = sd.fields.iter().chain(sd.functions.iter()).map(|(n, _)| n.as_str()).collect();
        assert_eq!(names, ["count", "add", "get"]);
        // `state.count` in this part: the main part's field, in its file
        let line = part.lines().nth(6).unwrap();
        let t = r.token_at(6, line.rfind("count").unwrap()).unwrap();
        let def = r.symbols[r.refs[&t]].def;
        assert_eq!(part_line(&segs, r.tokens[def].line as u64 - 1), (1, 0));
        // the declaration's name: both parts
        let decls = partial_decls(&r, r.symbols[sd.sym].def);
        assert_eq!(decls.len(), 2);
        let labels: Vec<String> = struct_members(&merged, "Counter", true, false).unwrap().into_iter().map(|i| i.label).collect();
        assert!(labels.contains(&"get".to_string()) && labels.contains(&"add".to_string()), "{labels:?}");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn type_arguments_from_unions() {
        // `Keyword.get(opts, #port)` with `opts: list<(atom, int) | (atom, string)>`
        let code = "export function get<T>(options: list<(atom, T) | atom>, key: atom): Option<T>";
        let args = [Some("list<(atom, int) | (atom, string)>".to_string()), Some("atom".to_string())];
        assert_eq!(infer_type_arguments(code, &args), Some(vec!["int | string".to_string()]));
        let args = [Some("list<(atom, int)>".to_string()), None];
        assert_eq!(infer_type_arguments(code, &args), Some(vec!["int".to_string()]));
    }

    #[test]
    fn native_sigils() {
        let src = "module M {\n    export function f(sigil: string): bool -> Regex.matches(r\"\\d+\"i, sigil);\n}\n";
        let col = src.lines().nth(1).unwrap().find("r\"").unwrap();
        let shown = hover_text_full(src, 1, col);
        assert!(shown.starts_with("```potion\nexport native sigil r: regex\n```\n\nA regular expression"), "{shown}");
        assert_eq!(hover_text_full(src, 1, col + 1), shown);
        // not inside the text, and `sigil` stays a name
        assert_eq!(sigil_at(src, 1, col + 3), None);
        assert_eq!(hover_text(src, 1, 22).as_deref(), Some("sigil: string"));
        // the declaration, in Core's outline
        let (path, text, tok) = sigil_declaration("r").unwrap();
        assert!(path.ends_with("Core.potion"));
        assert_eq!(text.lines().nth(tok.line - 1).unwrap().trim(), "export native sigil r: regex;");
        let core = document_symbols(&text);
        let r = core[0].children.as_ref().unwrap().iter().find(|c| c.name == "r").unwrap();
        assert_eq!((r.kind, r.detail.as_deref()), (SymbolKind::KEY, Some("export native: regex")));
    }

    #[test]
    fn narrowed_types() {
        let src = "struct U(email: string | #none = #none);\n\nmodule M {\n    function f(port: int | #none, u: U): string {\n        if (port == #none) {\n            return \"\";\n        }\n        return u.email == #none ? \"${port}\" : \"${port} ${u.email}\";\n    }\n}\n";
        let at = |line: usize, needle: &str, nth: usize| {
            let l = src.lines().nth(line).unwrap();
            let mut c = 0;
            for _ in 0..=nth {
                c = l[c..].find(needle).unwrap() + c + 1;
            }
            hover_text_full(src, line, c)
        };
        assert!(at(7, "port", 0).starts_with("```potion\nport: int\n```\n\nNarrower here"), "{}", at(7, "port", 0));
        assert!(at(7, "email", 1).starts_with("```potion\nu.email: string\n```"), "{}", at(7, "email", 1));
        // the check itself reads the declared type
        assert!(!at(4, "port", 0).contains("Narrower"), "{}", at(4, "port", 0));
    }

    #[test]
    fn unchecked_reads() {
        let src = "module M {\n    function f(m: map<string, int>): int -> unchecked m[\"a\"] + 1;\n}\n";
        let col = src.lines().nth(1).unwrap().find("unchecked").unwrap() + 2;
        assert!(hover_text_full(src, 1, col).starts_with("```potion\nunchecked\n```\n\nReads the keys"), "{}", hover_text_full(src, 1, col));
    }

    #[test]
    fn tagged_structs() {
        // `Json.Tagged`: an interface of namespace Json in lib/Json/Tagged.potion
        let src = "struct Say(text: string): Json.Tagged<#say>;\n";
        let shown = hover_text_full(src, 0, src.find("Tagged").unwrap() + 1);
        assert!(shown.starts_with("```potion\ninterface Tagged<Tag, Key = #type> for T\n```"), "{shown}");
        let items = lib_namespace_items("Json");
        let t = items.iter().find(|i| i.label == "Tagged").unwrap();
        assert_eq!((t.kind, t.detail.as_deref()), (Some(CompletionItemKind::INTERFACE), Some("interface Tagged<Tag, Key = #type> for T")));
    }

    #[test]
    fn html_literals() {
        // `html"""..."""` over lines: the sigil, and the values in it.
        let src = "module M {\n    function f(title: string): Html -> html\"\"\"\n        <h1 class=\"big\">${\n            title\n        }</h1>\n        \"\"\";\n    function g(t: string): string -> Html.to_string(html\"<p>${t}</p>\");\n}\n";
        let shown = hover_text_full(src, 1, src.lines().nth(1).unwrap().find("html\"").unwrap() + 1);
        assert!(shown.starts_with("```potion\nexport native sigil html: Html\n```"), "{shown}");
        let (path, text, tok) = sigil_declaration("html").unwrap();
        assert!(path.ends_with("Core.potion"));
        assert_eq!(text.lines().nth(tok.line - 1).unwrap().trim(), "export native sigil html: Html;");
        assert_eq!(hover_text(src, 3, 13).as_deref(), Some("title: string"));
        let col = src.lines().nth(6).unwrap().find("${t}").unwrap() + 2;
        assert_eq!(hover_text(src, 6, col).as_deref(), Some("t: string"));
    }

    #[test]
    fn extern_servers() {
        let src = "extern module pg {\n    unchecked function start_link(scope: atom): Result<pid<void>, string>;\n    unchecked function get_members(scope: atom, group: string): list<pid<string>>;\n}\n\n/// Rooms.\nextern server Rooms(size: int = 100) {\n    function start(state: Rooms, name: atom): Result<pid<void>, string> -> pg.start_link(name);\n    export function members(rooms: atom, room: string): list<pid<string>> -> pg.get_members(rooms, room);\n}\n\nsupervisor App {\n    Rooms() as Staff;\n}\n\nmodule M {\n    export function f(): int {\n        App.start();\n        const n = List.length(App.Staff.members(\"a\"));\n        const rooms = Rooms.start(size: 10);\n        return n + List.length(rooms.members(\"b\"));\n    }\n}\n";
        let tdp = |line: u32, col: u32| TextDocumentPositionParams {
            text_document: TextDocumentIdentifier { uri: "file:///E.potion".parse().unwrap() },
            position: Position::new(line, col),
        };
        let labels = |items: Vec<CompletionItem>| items.into_iter().map(|i| (i.label, i.detail.unwrap_or_default())).collect::<Vec<_>>();
        let col = |line0: usize, s: &str| src.lines().nth(line0).unwrap().find(s).unwrap() as u32;
        // hover: the declaration; the functions through a value without the name
        assert_eq!(hover_text(src, 6, 15).as_deref(), Some("extern server Rooms(size: int = 100)"));
        assert_eq!(hover_text(src, 18, col(18, "members") as usize + 1).as_deref(), Some("export function members(room: string): list<pid<string>>"));
        assert_eq!(hover_text(src, 20, col(20, "members") as usize + 1).as_deref(), Some("export function members(room: string): list<pid<string>>"));
        assert_eq!(hover_text(src, 8, 22).as_deref(), Some("export function members(rooms: atom, room: string): list<pid<string>>"));
        assert_eq!(hover_text(src, 19, col(19, "start") as usize + 1).as_deref(), Some("Rooms.start(size: int = 100): server<Rooms>"));
        // definition and references
        let r = resolve_typed(None, src).unwrap();
        let members = r.structs["Rooms"].functions[1].1;
        assert_eq!(r.structs["Rooms"].functions[1].0, "members");
        assert!(r.structs["Rooms"].external);
        assert_eq!(r.symbol_at(20, col(20, "members") as usize + 1), Some(members));
        assert_eq!(r.symbol_at(18, col(18, "members") as usize + 1), Some(members));
        // completion
        let typing = src.replace("rooms.members(\"b\")", "rooms.").replace("App.Staff.members(\"a\")", "App.Staff.");
        assert_eq!(labels(dot_completions(&typing, None, &tdp(20, col(20, "rooms.") + 6)).unwrap()), [("members".to_string(), "(room: string): list<pid<string>>".to_string())]);
        assert_eq!(labels(dot_completions(&typing, None, &tdp(18, col(18, "App.Staff.") + 10)).unwrap()), [("members".to_string(), "(room: string): list<pid<string>>".to_string())]);
        assert_eq!(labels(struct_members(src, "Rooms", false, false).unwrap()), [("start".to_string(), "(size: int = 100): server<Rooms>".to_string())]);
        // the outline
        let outline = document_symbols(src);
        assert_eq!(outline[1].detail.as_deref(), Some("extern (size: int = 100)"));
    }

    #[test]
    fn database_calls_on_extern_server() {
        let src = std::fs::read_to_string("../../examples/sql/src/Accounts.potion").unwrap();
        let lines: Vec<&str> = src.lines().collect();
        let at = |s: &str| {
            let l = lines.iter().position(|l| l.contains(s)).unwrap();
            (l, lines[l].find(s).unwrap())
        };
        // hover: the call as the compiler gives it, with `<T>` put in
        let (l, c) = at("App.Db.all<Customer>");
        assert_eq!(hover_text(&src, l, c + 8).as_deref(), Some("all<Customer>(query: Sql): Result<list<Customer>, SqlError>"));
        // (`tx`'s type: the file type-checks with the project's other files)
        let path = std::fs::canonicalize("../../examples/sql/src/Accounts.potion").unwrap();
        let (l, c) = at("tx.run(");
        let shown = match hover(&Docs::new(), Some(&path), &src, l, c + 4).unwrap().contents {
            HoverContents::Markup(m) => m.value,
            _ => String::new(),
        };
        assert!(shown.starts_with("```potion\nrun(query: Sql): Result<int, SqlError>\n```"), "{shown}");
        let (l, c) = at("App.Db.transaction(");
        assert_eq!(hover_text(&src, l, c + 9).as_deref(), Some("transaction<T, E>(work: Fn<server<Canned>, Result<T, E>>): Result<T, E | SqlError>"));
        // completion: the four calls, not the package's `query`
        let typing = src.replace("App.Db.all<Customer>(sql\"select id, name, email, tier from users where tier = ${tier}\");", "App.Db.");
        let (l, c) = typing.lines().enumerate().find_map(|(i, t)| t.trim_end().ends_with("return App.Db.").then(|| (i, t.len()))).unwrap();
        let tdp = TextDocumentPositionParams { text_document: TextDocumentIdentifier { uri: "file:///A.potion".parse().unwrap() }, position: Position::new(l as u32, c as u32) };
        let labels: Vec<String> = dot_completions(&typing, None, &tdp).unwrap().into_iter().map(|i| i.label).collect();
        assert_eq!(labels, ["all", "one", "run", "transaction"]);
    }

    #[test]
    fn functions_of_one_name() {
        let path = std::fs::canonicalize("../../examples/SameNames.potion").unwrap();
        let src = std::fs::read_to_string(&path).unwrap();
        let r = resolve_typed(Some(&path), &src).unwrap();
        let lines: Vec<&str> = src.lines().collect();
        let line_of = |s: &str| lines.iter().position(|l| l.contains(s)).unwrap();
        // the declaration the name at `needle` (in the line with `s`) refers to
        let decl = |s: &str, needle: &str| {
            let l = line_of(s);
            let c = lines[l].find(needle).unwrap();
            let k = r.token_at(l, c).unwrap();
            r.tokens[r.symbols[r.refs[&k]].def].line - 1
        };
        let f1 = line_of("export function factorial(n: int)");
        let f2 = line_of("function factorial(n: int, acc: int)");
        assert_eq!(decl("-> factorial(n, 1);", "factorial(n, 1)"), f2);
        assert_eq!(decl("return factorial(n - 1", "factorial(n - 1"), f2);
        assert_eq!(decl("factorial(5),", "factorial(5)"), f1);
        // as a value: the one the expected function type fits
        assert_eq!(decl("List.map([1, 2, 3], factorial)", "factorial)"), f1);
        // `|>` passes one
        assert_eq!(decl("\"cups\" |> show(2)", "show(2)"), line_of("function show(name: string, n: int)"));
        assert_eq!(decl("(area(3), area(3, 4))", "area(3, 4)"), line_of("pure function area(width: float"));
        // the value before the dot counts
        assert_eq!(decl(".plus(Money(50), Money(25))", "plus(Money(50)"), line_of("export function plus(a: Money, b: Money, c: Money)"));
        assert_eq!(decl("shelf.count(\"cup\")", "count(\"cup\")"), line_of("export call count(state: Shelf, name: string)"));
        assert_eq!(decl("shelf.count(\"cup\")", "count()"), line_of("export call count(state: Shelf): int"));
        assert_eq!(decl("shelf.add(\"cup\", 4)", "add"), line_of("export cast add(state: Shelf, name: string, n: int)"));
        assert_eq!(decl("erlang.integer_to_binary(255, 16)", "integer_to_binary(255, 16)"), line_of("function integer_to_binary(n: int, base: int)"));
        // each in the outline, the extern ones too
        let outline = document_symbols(&src);
        assert_eq!(outline[0].children.as_ref().unwrap().len(), 2);
        // a function value that takes the second of the name
        let src = "module M {\n    function pair(a: int, b: int): int -> a + b;\n    function pair(a: int): int -> pair(a, a);\n\n    export function main(): list<int> -> List.map([1, 2], pair);\n}\n";
        let r = resolve_typed(None, src).unwrap();
        let k = r.tokens.iter().rposition(|t| t.text == "pair").unwrap();
        assert_eq!(r.tokens[r.symbols[r.refs[&k]].def].line, 3);
        let k = r.tokens.iter().position(|t| t.text == "pair" && t.line == 3 && t.col > 30).unwrap();
        assert_eq!(r.tokens[r.symbols[r.refs[&k]].def].line, 2);
        assert_eq!(detail_params("export (f: (int) -> int, n: int): int"), Some(2));
    }

    #[test]
    fn patterns_of_one_name() {
        let src = "module P {\n    export pattern Pair(a: int, b: int) -> (#pair, a, b);\n    export pattern Pair(a: int) -> (#pair, a, 0);\n    export function f(): Result<void, string> {\n        const x = Pair(3);\n        return match (x) { Pair(a, b) -> Ok(), Pair(a) -> Error(\"no\") };\n    }\n}\n";
        let at = |line: usize, word: &str, nth: usize| (line, src.lines().nth(line).unwrap().match_indices(word).nth(nth).unwrap().0);
        for ((l, c), want) in [(at(4, "Pair", 0), "export pattern Pair(a: int) -> (#pair, a, 0)"), (at(5, "Pair", 0), "export pattern Pair(a: int, b: int) -> (#pair, a, b)"), (at(5, "Pair", 1), "export pattern Pair(a: int) -> (#pair, a, 0)"), (at(5, "Ok", 0), "export pattern Ok() -> #ok")] {
            assert_eq!(hover_text(src, l, c).as_deref(), Some(want));
        }
    }

    #[test]
    fn found_return_types() {
        let src = std::fs::read_to_string("../../examples/ReturnTypes.potion").unwrap();
        let hints = inlay_hints(None, &src, Range::new(Position::new(0, 0), Position::new(1000, 0)));
        let shown = |line: &str| -> Vec<String> {
            let l = src.lines().position(|t| t.contains(line)).unwrap() as u32;
            hints.iter().filter(|h| h.position.line == l).map(|h| match &h.label {
                InlayHintLabel::String(s) => s.clone(),
                _ => String::new(),
            }).collect()
        };
        assert_eq!(shown("function total"), [": float"]);
        assert_eq!(shown("function twice(text"), [": string"]);
        assert_eq!(shown("function half"), [": float"]);
        assert!(shown("function log").is_empty() && shown("function count").is_empty());
        let l = src.lines().position(|t| t.contains("function state")).unwrap();
        let c = src.lines().nth(l).unwrap().find("state").unwrap();
        assert_eq!(hover_text(&src, l, c).as_deref(), Some("export function state(order: Order): #open | #paid"));
    }

    #[test]
    fn types_of_namespace_core() {
        // Their short names work everywhere: go to definition, hover, completion.
        let src = "module M {\n    export function f(t: Template, p: Param, a: Annotated<int, void>, x: Iterable<int>, v: SqlValue<string>, d: SqlDatabase, r: SqlRows, c: Caller<int>, j: JsonValue<string>, e: Failure): int {\n        const all = x;\n        const n = r.count;\n        return n;\n    }\n}\n";
        assert!(diagnostics(src).is_empty(), "{:?}", diagnostics(src));
        let line = src.lines().nth(1).unwrap();
        for word in potion::builtin::core_names().filter(|n| *n != "Field") {
            let col = line.find(word).unwrap();
            let (target, _, _, _) = remote_target(&Docs::new(), None, src, 1, col).unwrap();
            assert!(target.ends_with(format!("Core/{word}.potion")), "{target:?}");
        }
        assert_eq!(hover_text(src, 2, 14).as_deref(), Some("all: Iterable<int>"));
        assert_eq!(hover_text(src, 3, src.lines().nth(3).unwrap().find("count").unwrap()).as_deref(), Some("SqlRows.count: int"));
        // What `try` gives.
        let tried = "module M {\n    function f(n: int): int -> 1 / n;\n    export function g(): string {\n        const Error(why) = try f(0) else { return \"\"; };\n        return why.text();\n    }\n}\n";
        assert!(diagnostics(tried).is_empty(), "{:?}", diagnostics(tried));
        assert_eq!(hover_text(tried, 4, 16).as_deref(), Some("why: Failure"));
        assert!(hover_text(tried, 4, 20).unwrap().contains("text(f: Failure): string"), "{:?}", hover_text(tried, 4, 20));
        let labels = |receiver: &str| -> Vec<String> {
            let r = analyze(None, src).unwrap();
            members_anywhere(src, None, &r, receiver, true, false).unwrap().into_iter().map(|i| i.label).collect()
        };
        for name in ["SqlRows", "Core.SqlRows"] {
            assert_eq!(labels(name), ["columns", "rows", "count"], "{name}");
        }
        for name in ["Failure", "Core.Failure"] {
            assert_eq!(labels(name), ["class", "reason", "stack", "text"], "{name}");
        }
        for name in ["Iterable", "Core.Iterable"] {
            assert_eq!(labels(name), ["iterate"], "{name}");
        }
        for name in ["SqlDatabase", "Core.SqlDatabase"] {
            assert_eq!(labels(name), ["all", "one", "run", "transaction"], "{name}");
        }
    }

    #[test]
    fn annotation_unique_option() {
        let src = std::fs::read_to_string("../../examples/ValidatedAnnotations.potion").unwrap();
        let (l, line) = src.lines().enumerate().find(|(_, t)| t.contains("@annotation<Field>(unique: true)")).unwrap();
        let c = line.find("unique").unwrap();
        assert_eq!(hover_text(&src, l, c).as_deref(), Some("unique: bool = false"));
        let typing = src.replacen("@annotation<Field>(unique: true)", "@annotation<Field>()", 1);
        let (l, line) = typing.lines().enumerate().find(|(_, t)| t.contains("@annotation<Field>()")).unwrap();
        let col = line.find(">(").unwrap() + 2;
        let tdp = TextDocumentPositionParams { text_document: TextDocumentIdentifier { uri: "file:///A.potion".parse().unwrap() }, position: Position::new(l as u32, col as u32) };
        let labels: Vec<String> = annotation_parameter_completions(&typing, &tdp).unwrap().into_iter().map(|i| i.label).collect();
        assert_eq!(labels, ["unique"]);
    }

    #[test]
    fn annotations_hover() {
        let src = std::fs::read_to_string("../../examples/Annotations.potion").unwrap();
        let (l, line) = src.lines().enumerate().find(|(_, t)| t.contains("annotations<string, Field, T>()")).unwrap();
        let c = line.find("annotations<").unwrap();
        assert_eq!(hover_text(&src, l, c).as_deref(), Some("annotations<string, Field, T>(): list<Annotated<string, void>>"));
    }

    #[test]
    fn annotation_parameters() {
        let src = "struct Command(words: list<string | Param>);\n\nmodule Chat {\n    @annotation<Fn<..., string, string>>\n    export function command(text: Template): Command -> Command([]);\n}\n\nstruct Bot(name: string) {\n    @Chat.command(\"/add ${a} ${b}\")\n    export function add(bot: Bot, a: int, b: int, _: string): string -> \"that is ${a + b}\";\n}\n";
        let r = resolve::resolve(src).unwrap();
        let l = 8;
        let c = src.lines().nth(l).unwrap().find("${b}").unwrap() + 2;
        let k = r.token_at(l, c).unwrap();
        // `${b}` is the parameter `b`
        assert_eq!(r.tokens[r.symbols[r.refs[&k]].def].line, 10);
        assert_eq!(r.symbols[r.refs[&k]].kind, resolve::SymKind::Parameter);
        // completion in `${`: the parameters, not the struct
        let typing = src.replace("${b}\")", "${\")");
        let line = typing.lines().nth(l).unwrap();
        let col = line.find("${\"").unwrap() + 2;
        let tdp = TextDocumentPositionParams { text_document: TextDocumentIdentifier { uri: "file:///A.potion".parse().unwrap() }, position: Position::new(l as u32, col as u32) };
        let labels: Vec<String> = annotation_parameter_completions(&typing, &tdp).unwrap().into_iter().map(|i| i.label).collect();
        assert_eq!(labels, ["a", "b"]);
    }

    #[test]
    fn json_or_structs() {
        let src = "struct Packet(data: bytes);\n\nmodule M {\n    export function frame<T: json | Packet>(message: T): int -> 1;\n}\n";
        let l = 3;
        let c = src.lines().nth(l).unwrap().find("T:").unwrap();
        assert_eq!(hover_text(src, l, c).as_deref(), Some("type parameter T: json | Packet"));
    }

    #[test]
    fn calls_that_answer_later() {
        let t = |sig: &str| without_caller(sig, "Gate");
        assert_eq!(t("(caller: Caller<int>): Gate").as_deref(), Some("(): int"));
        assert_eq!(t("(caller: Caller<int>)").as_deref(), Some("(): int"));
        assert_eq!(t("(c: Caller<Fn<int, list<int>>>, n: int, m: int): void timeout 1000").as_deref(), Some("(n: int, m: int): Fn<int, list<int>> timeout 1000"));
        assert_eq!(t("(caller: Caller<bool>, n: int): bool").as_deref(), Some("(n: int): bool"));
        assert_eq!(t("(n: int, x: list<int>): int"), None);
        assert_eq!(t("(): int"), None);
    }

    #[test]
    fn typed_handlers() {
        let path = std::fs::canonicalize("../../examples/TypedHandlers.potion").unwrap();
        let src = std::fs::read_to_string(&path).unwrap();
        let lines: Vec<&str> = src.lines().collect();
        let line_of = |s: &str| lines.iter().position(|l| l.contains(s)).unwrap();
        let shown = |l: usize, c: usize| match hover(&Docs::new(), Some(&path), &src, l, c).unwrap().contents {
            HoverContents::Markup(m) => m.value,
            _ => String::new(),
        };
        // the call's argument picks the definition
        let l = line_of("room.line(\"tea\")");
        assert!(shown(l, lines[l].find("line").unwrap()).starts_with("```potion\nexport call line(state: Room, part: string): list<string>"));
        let l = line_of("room.keep(\"bob\")");
        assert!(shown(l, lines[l].find("keep").unwrap()).starts_with("```potion\nexport cast keep(state: Room, who: string): Room"));
        // a definition after the first: itself
        let l = line_of("export call line(state: Room, part");
        assert!(shown(l, lines[l].find("line").unwrap()).starts_with("```potion\nexport call line(state: Room, part: string)"));
        // each `receive`, and what they take together
        let l = line_of("receive(state: Room, message: Typing)");
        let h = shown(l, 5);
        assert!(h.starts_with("```potion\nreceive(state: Room, message: Typing): Room\n```"), "{h}");
        assert!(h.contains("`Room` takes `Said | Typing` messages"), "{h}");
    }

    #[test]
    fn database_calls_on_any_database() {
        let path = std::fs::canonicalize("../../examples/sql/src/Accounts.potion").unwrap();
        let src = std::fs::read_to_string(&path).unwrap();
        let (l, line) = src.lines().enumerate().find(|(_, t)| t.contains("audit.db.all<Customer>")).unwrap();
        let c = line.find("audit.db.all").unwrap();
        // hover: the call on a `SqlDatabase` value
        let shown = match hover(&Docs::new(), Some(&path), &src, l, c + 10).unwrap().contents {
            HoverContents::Markup(m) => m.value,
            _ => String::new(),
        };
        assert!(shown.starts_with("```potion\nall<Customer>(query: Sql): Result<list<Customer>, SqlError>\n```"), "{shown}");
        // completion: the four calls, not the interface's `query`
        let typing = src.replacen("audit.db.all<Customer>(sql\"select id, name, email, tier from users\")?;", "audit.db.", 1);
        let (l, c) = typing.lines().enumerate().find_map(|(i, t)| t.trim_end().ends_with("= audit.db.").then(|| (i, t.len()))).unwrap();
        let tdp = TextDocumentPositionParams { text_document: TextDocumentIdentifier { uri: path_to_uri(&path).unwrap() }, position: Position::new(l as u32, c as u32) };
        let items = dot_completions(&typing, Some(&path), &tdp).unwrap();
        let labels: Vec<&str> = items.iter().map(|i| i.label.as_str()).collect();
        assert_eq!(labels, ["all", "one", "run", "transaction"]);
        assert_eq!(items[3].detail.as_deref(), Some("<T, E>(work: Fn<SqlDatabase, Result<T, E>>): Result<T, E | SqlError>"));
    }

    #[test]
    fn servers_on_another_node() {
        let src = "extern module pg {\n    unchecked function start_link(scope: atom): Result<pid<void>, string>;\n}\n\nextern server Rooms() {\n    function start(state: Rooms, name: atom): Result<pid<void>, string> -> pg.start_link(name);\n}\n\nserver Ledger(n: int = 0) {\n    export call total(s: Ledger): int -> s.n;\n}\n\nserver Cart(user_id: string, items: int = 0) {\n    export call size(s: Cart): int -> s.items;\n}\n\nsupervisor Pay {\n    Ledger() as Ledger;\n}\n\nsupervisor Shop(strategy: #rest_for_one) {\n    Topic<string, string>() as News;\n    Pay() as Payments;\n    manual Cart(user_id: _);\n    Ledger() as Books;\n    Rooms() as Chat;\n}\n\nmodule M {\n    export function f(n: node): int {\n        return Shop.on(n).Payments.Ledger.total();\n    }\n}\n";
        let line = 30;
        let col = |s: &str| src.lines().nth(line).unwrap().find(s).unwrap();
        // hover and definition along the path after `.on(n)`
        assert_eq!(hover_text(src, line, col("Payments.") + 1).as_deref(), Some("Shop.Payments: supervisor Pay"));
        assert_eq!(hover_text(src, line, col("Ledger.") + 1).as_deref(), Some("Pay.Ledger: server<Ledger>"));
        assert!(hover_text(src, line, col("on(") + 1).unwrap().starts_with("Shop.on(node: node)"));
        let r = resolve_typed(None, src).unwrap();
        assert_eq!(r.symbol_at(line, col("Ledger.") + 1), Some(r.structs["Pay"].children[0].field));
        assert_eq!(r.symbol_at(line, col("total") + 1), Some(r.structs["Ledger"].functions[0].1));
        // `n` inside the call still resolves to the parameter
        assert_eq!(r.symbol_at(line, col("(n)") + 1).map(|s| r.symbols[s].name.as_str()), Some("n"));
        // completion: not a server per key, a topic or an extern server
        let typing = src.replace("Shop.on(n).Payments.Ledger.total();", "Shop.on(n).");
        let c = typing.lines().nth(line).unwrap().len();
        let tdp = TextDocumentPositionParams { text_document: TextDocumentIdentifier { uri: "file:///N.potion".parse().unwrap() }, position: Position::new(line as u32, c as u32) };
        let labels: Vec<String> = dot_completions(&typing, None, &tdp).unwrap().into_iter().map(|i| i.label).collect();
        assert_eq!(labels, ["Payments", "Cart", "Books"]);
        // a server opened per key, through a node: its calls, and its handlers
        let keyed = src.replace("return Shop.on(n).Payments.Ledger.total();", "return List.length(Shop.on(n).Cart.keys()) + Shop.on(n).Cart(\"a\").size();");
        let col = |s: &str| keyed.lines().nth(line).unwrap().find(s).unwrap();
        assert_eq!(hover_text(&keyed, line, col("keys") + 1).as_deref(), Some("keys(): list<key>"));
        assert_eq!(hover_text(&keyed, line, col("size") + 1).as_deref(), Some("export call size(s: Cart): int"));
    }

    #[test]
    fn rest_in_a_function_type_as_written() {
        let src = "struct Command(name: string, run: (..., string) -> string);\n\nmodule M {\n    export function f(c: Command, g: (int, ...) -> int): string -> c.name;\n}\n";
        let col = |line: usize, needle: &str| src.lines().nth(line).unwrap().find(needle).unwrap() + 1;
        assert_eq!(hover_text(src, 0, col(0, "run")).unwrap(), "Command.run: (..., string) -> string");
        assert_eq!(hover_text(src, 3, col(3, "g:")).unwrap(), "g: Fn<int, ..., int>");
    }

    #[test]
    fn names_in_sql_queries() {
        let path = std::fs::canonicalize("../../examples/sql/src/Queries.potion").unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        let uri = path_to_uri(&path).unwrap();
        let docs = Docs::from([(uri.to_string(), text.clone())]);
        let at = |needle: &str, off: usize| {
            let (l, line) = text.lines().enumerate().find(|(_, t)| t.contains(needle) && !t.trim_start().starts_with("//")).unwrap();
            TextDocumentPositionParams { text_document: TextDocumentIdentifier { uri: uri.clone() }, position: Position::new(l as u32, (line.find(needle).unwrap() + off) as u32) }
        };
        let def = |needle: &str, off: usize| {
            let loc = sql_definition(&docs, &at(needle, off)).unwrap_or_else(|| panic!("{needle}"));
            (loc.uri.to_string().rsplit('/').next().unwrap().to_string(), loc.range.start.line + 1)
        };
        assert_eq!(def("            from users", 17), ("001_users.sql".to_string(), 3));
        assert_eq!(def("where age >=", 7), ("001_users.sql".to_string(), 7));
        assert_eq!(def("select u.name", 9), ("001_users.sql".to_string(), 5));
        assert_eq!(def("o.user_id", 3), ("002_orders.sql".to_string(), 3));
        assert_eq!(def("select id, name, similarity(", 18), ("Sql.potion".to_string(), 8));
        assert_eq!(def("select u.name", 7).0, "Queries.potion");
        let shown = |needle: &str, off: usize| {
            let p = at(needle, off);
            match hover(&docs, Some(&path), &text, p.position.line as usize, p.position.character as usize).map(|h| h.contents) {
                Some(HoverContents::Markup(m)) => m.value,
                _ => String::new(),
            }
        };
        assert!(shown("where age >=", 7).contains("users.age integer not null"));
        assert!(shown("count(o.id)", 1).contains("A Postgres built-in function"));
        // completion: the columns of the query's table, then the tables
        let p = at("sql\"select id, name from users where name like", 39);
        let labels: Vec<String> = sql_completions(&docs, &text, &p).unwrap().into_iter().map(|i| i.label).collect();
        assert!(labels.starts_with(&["id".to_string(), "name".to_string()]) && labels.contains(&"orders".to_string()), "{labels:?}");
        // not in a query
        assert!(sql_definition(&docs, &at("export function adults", 20)).is_none());
    }

    #[test]
    fn pure_functions_with_function_types() {
        let path = std::fs::canonicalize("../../examples/PureLambdas.potion").unwrap();
        let text = std::fs::read_to_string(&path).unwrap().replacen(
            "    pure function is_even",
            "    export pure function passes(rules: (string, list<Rule>), n: int): bool -> true;\n\n    pure function is_even",
            1,
        );
        let uri = path_to_uri(&path).unwrap();
        let docs = Docs::from([(uri.to_string(), text.clone())]);
        let shown = |needle: &str, off: usize| {
            let (l, line) = text.lines().enumerate().find(|(_, t)| t.contains(needle)).unwrap();
            match hover(&docs, Some(&path), &text, l, line.find(needle).unwrap() + off).map(|h| h.contents) {
                Some(HoverContents::Markup(m)) => m.value,
                _ => String::new(),
            }
        };
        let note = "called from ordinary code (and from Erlang or Elixir) it runs on the BEAM, called from a pure function it runs in Rust";
        assert!(shown("function count_if", 9).contains(note));
        assert!(shown("count_if(xs, is_even)", 2).contains(note));
        assert!(shown("function multiply_by", 9).contains(note));
        // a struct with a function field, in a tuple's list
        assert!(shown("function passes", 9).contains(note));
        assert!(!shown("function count_even", 9).contains(note));
        assert!(!shown("function discounted", 9).contains(note));
        // generic ones too, without function types
        let path = std::fs::canonicalize("../../examples/PureGenerics.potion").unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        let docs = Docs::from([(path_to_uri(&path).unwrap().to_string(), text.clone())]);
        let shown = |needle: &str, off: usize| {
            let (l, line) = text.lines().enumerate().find(|(_, t)| t.contains(needle)).unwrap();
            match hover(&docs, Some(&path), &text, l, line.find(needle).unwrap() + off).map(|h| h.contents) {
                Some(HoverContents::Markup(m)) => m.value,
                _ => String::new(),
            }
        };
        assert!(shown("function to_list", 9).contains(&format!("It is generic, so it has no native code of its own: {note}")));
        // what native code cannot do with a generic one's types, as `potion build` says
        let src = "module M { export pure function f<T>(x: T, n: int): int -> n == 0 ? 0 : f([x], n - 1); }";
        let e = check(None, src).unwrap_err();
        assert!(e.message.contains("calls itself with ever larger types"), "{}", e.message);
    }

    #[test]
    fn constants() {
        let path = std::fs::canonicalize("../../examples/Constants.potion").unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        let uri = path_to_uri(&path).unwrap();
        let docs = Docs::from([(uri.to_string(), text.clone())]);
        let at = |needle: &str, off: usize| {
            let (l, line) = text.lines().enumerate().find(|(_, t)| t.contains(needle) && !t.trim_start().starts_with("//")).unwrap();
            (l, line.find(needle).unwrap() + off)
        };
        let shown = |needle: &str, off: usize| {
            let (l, c) = at(needle, off);
            match hover(&docs, Some(&path), &text, l, c).map(|h| h.contents) {
                Some(HoverContents::Markup(m)) => m.value,
                _ => String::new(),
            }
        };
        // the type (from the checker), the value where it is computed, the doc
        assert!(shown("const READ", 7).contains("export const READ: int = 0b100\n```\n\nOne bit each."), "{}", shown("const READ", 7));
        assert!(shown("        READ ->", 9).contains("export const READ: int"));
        assert!(shown("Constants.ALL", 11).contains("export const ALL: int = READ | WRITE | RUN // 7"));
        assert!(shown("const PATIENCE", 7).contains("const PATIENCE: int = (int) (1.5 * MINUTE) // 90000"));
        assert!(shown("n * MINUTE", 6).contains("const MINUTE: float = 60_000"));
        assert!(shown("Point.ORIGIN.text", 7).contains("export const ORIGIN: Point = Point(0, 0)"));
        // in patterns and ranges they are uses, not variables
        let r = resolve::resolve(&text).unwrap();
        let (l, c) = at("1..MAX_NAME", 3);
        let k = r.token_at(l, c).unwrap();
        assert_eq!(r.symbols[r.refs[&k]].kind, resolve::SymKind::Constant);
        // the outline
        let outline = document_symbols(&text);
        let consts: Vec<&str> = outline.iter().flat_map(|m| m.children.iter().flatten()).filter(|c| c.kind == SymbolKind::CONSTANT).map(|c| c.name.as_str()).collect();
        assert_eq!(consts, ["ORIGIN", "READ", "WRITE", "RUN", "ALL", "MINUTE", "PATIENCE", "MAX_NAME", "LETTERS", "TITLES", "NOTHING"]);
        // after `Point.`: its constant and functions; after `Constants.` (in
        // another file): the exported ones
        let labels = |typed: &str| {
            let typing = text.replacen("        const names", &format!("        {typed}\n        const names"), 1);
            let (l, _) = typing.lines().enumerate().find(|(_, t)| t.trim() == typed).unwrap();
            let tdp = TextDocumentPositionParams { text_document: TextDocumentIdentifier { uri: uri.clone() }, position: Position::new(l as u32, 8 + typed.len() as u32) };
            dot_completions(&typing, Some(&path), &tdp).or_else(|| remote_completions(&typing, &tdp)).unwrap_or_default().into_iter().map(|i| i.label).collect::<Vec<_>>()
        };
        assert_eq!(labels("Point."), ["ORIGIN", "text"]);
        assert!(["READ", "WRITE", "RUN", "ALL", "name"].iter().all(|n| labels("Constants.").iter().any(|l| l == n)));
        assert!(!labels("Constants.").iter().any(|l| l == "MINUTE"));
    }

    #[test]
    fn annotations() {
        let path = std::fs::canonicalize("../../examples/Annotations.potion").unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        let uri = path_to_uri(&path).unwrap();
        let docs = Docs::from([(uri.to_string(), text.clone())]);
        let at = |needle: &str, off: usize| {
            let (l, line) = text.lines().enumerate().find(|(_, t)| t.contains(needle) && !t.trim_start().starts_with("//")).unwrap();
            (l, line.find(needle).unwrap() + off)
        };
        let shown = |needle: &str, off: usize| {
            let (l, c) = at(needle, off);
            match hover(&docs, Some(&path), &text, l, c).map(|h| h.contents) {
                Some(HoverContents::Markup(m)) => m.value,
                _ => String::new(),
            }
        };
        // the annotation's function, with its doc above its own `@annotation`
        assert!(shown("@Shop.get(\"/orders/${id}\")", 7).contains("export function get(path: Template): Route"));
        assert!(shown("@Shop.get(\"/orders/${id}\")", 7).contains("A route of a struct's function"));
        assert!(shown("@Shop.column", 8).contains("column(name: string)"));
        assert!(shown("@deprecated", 4).contains("function deprecated(message: string)"));
        assert!(shown("@annotation<Field>", 3).contains("function annotation<Where>(unique: bool = false)"));
        // after `@`: annotations, and Core's three
        let typing = text.replace("    @Shop.get(Shop.ORDERS)", "    @");
        let (l, _) = text.lines().enumerate().find(|(_, t)| *t == "    @Shop.get(Shop.ORDERS)").unwrap();
        let tdp = TextDocumentPositionParams { text_document: TextDocumentIdentifier { uri: uri.clone() }, position: Position::new(l as u32, 5) };
        let labels: Vec<String> = annotation_completions(&typing, Some(&path), &tdp).unwrap().into_iter().map(|i| i.label).collect();
        assert!(["annotation", "deprecated", "validates", "embed", "no_side_effects", "Shop.get", "Shop.column", "Json.name"].iter().all(|n| labels.iter().any(|l| l == n)), "{labels:?}");
        // reading them: Core's `annotations`, and `Annotated`'s fields as
        // the receiver's type gives them
        {
            let got = shown("annotations<Route", 2);
            assert!(got.contains("annotations<Route, Fn<..., Request, Reply>>(value: unknown)"), "{got}");
        }
        assert!(shown("r.value.path", 2).contains("Annotated.value: Route"));
        {
            let got = shown("r.call(", 3);
            assert!(got.contains("Annotated.call: Fn<map<string, string>, Request,"), "{got}");
        }
        assert!(shown("c.name, c.value", 2).contains("Annotated.name: string"), "{}", shown("c.name, c.value", 2));
        assert!(shown("export function show", 17).contains("): Shop.Reply"));
    }

    #[test]
    fn validating_annotations() {
        let src = "module Slots {\n    @annotation<Field>(unique: true)\n    export function from(hour: int): int -> hour;\n\n    @validates(from)\n    pure function early(hour: int): Result<void, string> -> hour < 0 ? Error(\"no\") : #ok;\n}\n";
        assert!(hover_text(src, 4, 7).unwrap().contains("function validates("));
        // the name in it is the annotation's function
        assert!(hover_text(src, 4, 17).unwrap().contains("function from(hour: int): int"));
        assert!(hover_text(src, 1, 6).unwrap().contains("function annotation<Field>(unique: bool = false)"));
    }

    #[test]
    fn topic_on_all_nodes() {
        let src = "supervisor Site(strategy: #rest_for_one) {\n    Topic<string, string>(all_nodes: true) as Chat;\n    Topic<string, int>() as Local;\n}\n";
        let col = src.lines().nth(1).unwrap().find("all_nodes").unwrap();
        assert!(hover_text(src, 1, col + 2).unwrap().starts_with("all_nodes: bool = false"));
        let tdp = |line: u32, c: usize| TextDocumentPositionParams { text_document: TextDocumentIdentifier { uri: "file:///S.potion".parse().unwrap() }, position: Position::new(line, c as u32) };
        let open = src.lines().nth(2).unwrap().find("()").unwrap() + 1;
        let labels: Vec<String> = ctor_completions(src, None, &tdp(2, open)).unwrap().into_iter().map(|i| i.label).collect();
        assert_eq!(labels, ["all_nodes"]);
        // given already: nothing more
        let after = src.lines().nth(1).unwrap().find("true").unwrap() + 4;
        assert!(ctor_completions(src, None, &tdp(1, after)).unwrap().is_empty());
    }

    #[test]
    fn server_state_fields() {
        let src = "server C(count: int = 0, name: string = \"\") {\n    export call get(state: C): int {\n        return state.;\n    }\n}\nmodule M {\n    export function f(): int {\n        let c = C.start();\n        return c.;\n    }\n}\n";
        let tdp = |line: u32, col: u32| TextDocumentPositionParams {
            text_document: TextDocumentIdentifier { uri: "file:///C.potion".parse().unwrap() },
            position: Position::new(line, col),
        };
        let labels = |items: Vec<CompletionItem>| items.into_iter().map(|i| i.label).collect::<Vec<_>>();
        assert_eq!(labels(dot_completions(src, None, &tdp(2, 21)).unwrap()), ["count", "name"]);
        // a running server: its handlers
        assert_eq!(labels(dot_completions(src, None, &tdp(8, 17)).unwrap()), ["get"]);
    }

    #[test]
    fn migrate_blocks() {
        let src = "server Cart(total: float = 0.0) {\n    migrate 0.1 to 1.0.0-rc.1 {\n        upgrade total(total_cents: int): float {\n            return total_cents / 100.0;\n        }\n        downgrade total_cents(total: float): int {\n            return 0;\n        }\n    }\n\n    export call total(cart: Cart): float {\n        return cart.total;\n    }\n}\n";
        let r = resolve::resolve(src).unwrap();
        // the parameter, in the body
        let p = r.symbol_at(2, 22).unwrap();
        assert_eq!(r.symbol_at(3, 19), Some(p));
        // an upgrade names the newer version's field; a downgrade does not
        assert_eq!(r.symbol_at(2, 17), r.symbol_at(0, 12));
        assert_eq!(r.symbol_at(5, 19), None);
        let outline = document_symbols(src);
        let names: Vec<String> = outline[0].children.clone().unwrap().into_iter().map(|c| c.name).collect();
        assert_eq!(names, ["total", "migrate 0.1 to 1.0.0-rc.1", "total"]);
        let block = &outline[0].children.as_ref().unwrap()[1];
        let inner: Vec<String> = block.children.clone().unwrap().into_iter().map(|c| c.name).collect();
        assert_eq!(inner, ["upgrade total", "downgrade total_cents"]);
        // not offered as members
        let labels: Vec<String> = struct_members(src, "Cart", false, false).unwrap().into_iter().map(|i| i.label).collect();
        assert!(!labels.iter().any(|l| l.contains("upgrade") || l.contains("migrate")), "{labels:?}");
    }

    #[test]
    fn lib_structs_complete_like_project_ones() {
        let src = "module M {\n    export function f(d: Date): int {\n        const t = Duration(hours: 1, );\n        return 1;\n    }\n}\n";
        let r = resolve::resolve(src).unwrap();
        let labels = |items: Vec<CompletionItem>| items.into_iter().map(|i| i.label).collect::<Vec<_>>();
        // after `d.`: the fields and the exported functions taking a `Date`
        let dot = labels(members_anywhere(src, None, &r, "Date", true, false).unwrap());
        assert!(dot.contains(&"add_days".to_string()) && dot.contains(&"year".to_string()), "{dot:?}");
        assert!(!dot.contains(&"days".to_string()), "a private function: {dot:?}");
        // inside `Duration(hours: 1, `: the other fields
        let tdp = TextDocumentPositionParams {
            text_document: TextDocumentIdentifier { uri: "file:///M.potion".parse().unwrap() },
            position: Position::new(2, 37),
        };
        assert_eq!(labels(ctor_completions(src, None, &tdp).unwrap()), ["days", "minutes", "seconds", "ms"]);
    }

    #[test]
    fn regex_literals_are_checked() {
        let src = "module B {\n    export function f(t: string): bool {\n        return Regex.matches(t, r\"x(y\"i);\n    }\n}\n";
        let d = diagnostics(src);
        if std::process::Command::new("erl").arg("-version").output().is_err() {
            assert!(d.is_empty());
            return;
        }
        assert_eq!(d.len(), 1, "{d:?}");
        assert!(d[0].message.starts_with("this regex is not valid"));
        assert_eq!(d[0].range.start.line, 2);
        // wherever the literal moves, and gone once it is right
        let d = diagnostics(&format!("\n{src}"));
        assert_eq!(d[0].range.start.line, 3);
        assert!(diagnostics(&src.replace("x(y", "x(y)")).is_empty());
    }

    #[test]
    fn named_arguments() {
        let src = "module M {\n    export function greet(name: string, greeting: string = \"Hello\", mark: string = \"!\"): string {\n        return greet(\"Ada\", mark: \"?\");\n    }\n}\n";
        // (in a folder of its own: a file at `/` would make the lookups scan the disk)
        let dir = std::env::temp_dir().join(format!("potion-lsp-named-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("M.potion"), src).unwrap();
        let uri = path_to_uri(&dir.join("M.potion")).unwrap();
        let docs = Docs::from([(uri.to_string(), src.to_string())]);
        let tdp = |line: u32, character: u32| TextDocumentPositionParams { text_document: TextDocumentIdentifier { uri: uri.clone() }, position: Position::new(line, character) };
        let col = src.lines().nth(2).unwrap().find("mark").unwrap() as u32;
        let a = named_argument(&docs, &tdp(2, col + 1)).unwrap();
        assert_eq!(a.text, "mark: string = \"!\"");
        assert_eq!(a.location.range.start, Position::new(1, src.lines().nth(1).unwrap().find("mark").unwrap() as u32));
        // after `"Ada", `: the parameters not given yet (`mark` is the one
        // being written here)
        let col = src.lines().nth(2).unwrap().find("mark").unwrap() as u32;
        let labels: Vec<String> = named_argument_completions(&docs, &tdp(2, col)).into_iter().map(|i| i.label).collect();
        assert_eq!(labels, ["greeting:", "mark:"]);
        // after `mark: "?"`: only `greeting`
        let line = src.lines().nth(2).unwrap();
        let docs2 = Docs::from([(uri.to_string(), src.replace("mark: \"?\")", "mark: \"?\", )"))]);
        let col = line.find("\"?\")").unwrap() as u32 + 5;
        let labels: Vec<String> = named_argument_completions(&docs2, &tdp(2, col)).into_iter().map(|i| i.label).collect();
        assert_eq!(labels, ["greeting:"]);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn type_arguments_in_hover() {
        let toks: Vec<potion_fmt::Token> = potion_fmt::tokenize("const a = Json.decode<list<User>, int>(t) < 3;").unwrap();
        let name = toks.iter().position(|t| t.text == "decode").unwrap();
        let args = type_arguments_at(&toks, name).unwrap();
        assert_eq!(args, ["list<User>", "int"]);
        assert_eq!(
            fill_type_arguments("export function decode<T, E>(text: string): Result<T, E>\n\ndoc", &args),
            "export function decode<list<User>, int>(text: string): Result<list<User>, int>\n\ndoc"
        );
        // a comparison: no type arguments
        let toks = potion_fmt::tokenize("const c = a < b && c > d;").unwrap();
        let a = toks.iter().position(|t| t.text == "a").unwrap();
        assert_eq!(type_arguments_at(&toks, a), None);
    }

    #[test]
    fn interfaces() {
        let src = "interface Shape for T {\n    function area(s: T): float;\n    function name(s: T): string;\n    function describe(s: T): string -> s.name();\n}\n\nstruct Circle(r: float): Shape {\n    export function area(c: Circle): float -> c.r;\n    \n}\n\nmodule M {\n    function f(s: Shape, c: Circle): string -> s.describe() + c.describe();\n}\n";
        let r = resolve::resolve(src).unwrap();
        let line = |n: usize| src.lines().nth(n).unwrap();
        let tok = |n: usize, needle: &str, off: usize| r.token_at(n, line(n).find(needle).unwrap() + off).unwrap();
        // `T` and `s.name()` in a default body: the interface's own
        assert_eq!(r.symbols[r.refs[&tok(1, "T)", 0)]].def, tok(0, "T {", 0));
        let typed = resolve_typed(None, src).unwrap();
        assert_eq!(typed.symbols[typed.refs[&tok(3, "name()", 0)]].def, tok(2, "name", 0));
        // on a `Shape` value, and an inherited default on a `Circle`
        assert_eq!(typed.symbols[typed.refs[&tok(12, "describe() +", 0)]].def, tok(3, "describe", 0));
        assert_eq!(typed.symbols[typed.refs[&tok(12, "describe();", 0)]].def, tok(3, "describe", 0));
        // outline and hover
        let outline = document_symbols(src);
        assert_eq!(outline[0].kind, SymbolKind::INTERFACE);
        assert_eq!(item_hover(src, &r, r.refs[&tok(0, "Shape", 0)]).unwrap(), "interface Shape for T");
        let labels = |items: Vec<CompletionItem>| items.into_iter().map(|i| i.label).collect::<Vec<_>>();
        assert_eq!(labels(members_anywhere(src, None, &r, "Circle", true, false).unwrap()), ["r", "area", "name", "describe"]);
        // the missing one, in the struct's body
        let tdp = TextDocumentPositionParams {
            text_document: TextDocumentIdentifier { uri: "file:///M.potion".parse().unwrap() },
            position: Position::new(8, 4),
        };
        assert_eq!(labels(missing_interface_functions(src, None, &tdp)), ["export function name"]);
    }

    #[test]
    fn interfaces_in_other_files() {
        let dir = std::env::temp_dir().join(format!("potion-lsp-interfaces-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let shape = "interface Shape for T {\n    function area(s: T): float;\n    function name(s: T): string;\n    function describe(s: T): string -> s.name();\n}\n";
        let circle = "struct Circle(r: float): Shape {\n    export function area(c: Circle): float -> c.r;\n    \n}\n";
        let main = "module Main {\n    export function f(c: Circle, s: Shape): string -> c.describe() + s.name();\n}\n";
        for (f, t) in [("Shape.potion", shape), ("Circle.potion", circle), ("Main.potion", main)] {
            std::fs::write(dir.join(f), t).unwrap();
        }
        let labels = |items: Vec<CompletionItem>| items.into_iter().map(|i| i.label).collect::<Vec<_>>();
        // the struct's own file: the default, and the function still missing
        let cp = dir.join("Circle.potion");
        let r = analyze(Some(&cp), circle).unwrap();
        assert_eq!(labels(members_anywhere(circle, Some(&cp), &r, "Circle", true, false).unwrap()), ["r", "area", "name", "describe"]);
        let tdp = TextDocumentPositionParams { text_document: TextDocumentIdentifier { uri: path_to_uri(&cp).unwrap() }, position: Position::new(2, 4) };
        assert_eq!(labels(missing_interface_functions(circle, Some(&cp), &tdp)), ["export function name"]);
        // a third file: `c.describe()` and `s.name()` land in Shape.potion
        // (lines from 1)
        let mp = dir.join("Main.potion");
        let docs = Docs::new();
        let col = |needle: &str| main.lines().nth(1).unwrap().find(needle).unwrap();
        for (needle, line) in [("describe", 4), ("name()", 3)] {
            let (path, _, tr, sym) = remote_target(&docs, Some(&mp), main, 1, col(needle)).unwrap();
            assert_eq!(path.file_name().unwrap(), "Shape.potion");
            assert_eq!(tr.tokens[tr.symbols[sym].def].line, line);
        }
        let r = analyze(Some(&mp), main).unwrap();
        assert_eq!(labels(members_anywhere(main, Some(&mp), &r, "Shape", true, false).unwrap()), ["area", "name", "describe"]);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn interfaces_made_from_others() {
        let dir = std::env::temp_dir().join(format!("potion-lsp-parents-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let named = "interface Named for T {\n    function name(s: T): string;\n}\n";
        let card = "interface Card for T: Named, Html.Renderable {\n    function price(c: T): int;\n    function label(c: T): string -> c.name();\n}\n";
        let tea = "struct Tea(kind: string): Card {\n    \n}\nmodule Main {\n    export function f(t: Tea, c: Card): string -> t.label() + c.name();\n}\n";
        for (f, t) in [("Named.potion", named), ("Card.potion", card), ("Tea.potion", tea)] {
            std::fs::write(dir.join(f), t).unwrap();
        }
        let labels = |items: Vec<CompletionItem>| items.into_iter().map(|i| i.label).collect::<Vec<_>>();
        for (path, text) in [(Some(dir.join("Tea.potion")), tea.to_string()), (None, format!("{tea}{card}{named}"))] {
            let path = path.as_deref();
            let r = analyze(path, &text).unwrap();
            assert_eq!(labels(members_anywhere(&text, path, &r, "Card", true, false).unwrap()).iter().filter(|l| ["price", "label", "name"].contains(&l.as_str())).count(), 3);
            assert_eq!(labels(members_anywhere(&text, path, &r, "Tea", true, false).unwrap()).iter().filter(|l| ["kind", "price", "label", "name"].contains(&l.as_str())).count(), 4);
            let uri = path.map_or("file:///Tea.potion".parse().unwrap(), |p| path_to_uri(p).unwrap());
            let missing = labels(missing_interface_functions(&text, path, &TextDocumentPositionParams { text_document: TextDocumentIdentifier { uri }, position: Position::new(1, 4) }));
            assert!(missing.starts_with(&["export function price".into(), "export function name".into()]), "{missing:?}");
        }
        // `t.label()` and `c.name()` from another file
        let path = dir.join("Tea.potion");
        for (needle, file) in [("label", "Card.potion"), ("name()", "Named.potion")] {
            let col = tea.lines().nth(4).unwrap().find(needle).unwrap();
            let (found, ..) = remote_target(&Docs::new(), Some(&path), tea, 4, col).unwrap();
            assert_eq!(found.file_name().unwrap(), file);
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn constraints() {
        let src = "interface Money for T {\n    function empty(): T;\n    function add(a: T, b: T): T;\n}\n\ninterface Named for T {\n    function name(n: T): string;\n}\n\nmodule M {\n    export function total<T: Money & Named>(ms: list<T>): string {\n        let all = T.empty();\n        for (const m in ms) {\n            all = all.add(m);\n        }\n        return all.name();\n    }\n}\n";
        let r = resolve_typed(None, src).unwrap();
        let line = |n: usize| src.lines().nth(n).unwrap();
        let tok = |n: usize, needle: &str| r.token_at(n, line(n).find(needle).unwrap()).unwrap();
        let def = |n: usize, needle: &str| r.tokens[r.symbols[r.refs[&tok(n, needle)]].def].line - 1;
        // `Named` after `&`, `T.empty()`, `all.add(m)` and `all.name()`
        assert_eq!(def(10, "Named"), 5);
        assert_eq!(def(11, "empty"), 1);
        assert_eq!(def(13, "add"), 2);
        assert_eq!(def(15, "name"), 6);
        assert_eq!(item_hover(src, &r, r.refs[&tok(10, "T:")]).unwrap(), "type parameter T: Money & Named");
        // completion after `T.` and in a bound
        let mut lines: Vec<&str> = src.lines().collect();
        lines.insert(12, "        T.");
        let typing = lines.join("\n");
        let tdp = |l: u32, c: u32| TextDocumentPositionParams { text_document: TextDocumentIdentifier { uri: "file:///M.potion".parse().unwrap() }, position: Position::new(l, c) };
        let labels: Vec<String> = dot_completions(&typing, None, &tdp(12, 10)).unwrap().into_iter().map(|i| i.label).collect();
        assert_eq!(labels, ["empty", "add", "name"]);
        let header = "module M {\n    function f<T: Mo\n}\n";
        let labels: Vec<String> = bound_completions(header, &tdp(1, 20)).into_iter().map(|i| i.label).collect();
        assert_eq!(labels, ["number", "json", "atom"]);
    }

    #[test]
    fn json_constraint() {
        // `<T: json>` is built in like `number`; `json` stays an ordinary name elsewhere
        let src = "interface Money for T {\n    function cents(m: T): int;\n}\n\nmodule M {\n    function f<T: json & Money>(x: T): string -> Json.encode(x);\n    function json(json: int): int -> json;\n}\n";
        assert!(hover_text_full(src, 5, 20).starts_with("```potion\njson\n```\n\nA type with a JSON form"), "{}", hover_text_full(src, 5, 20));
        assert_eq!(hover_text(src, 5, 16).unwrap(), "type parameter T: json & Money");
        assert_eq!(hover_text(src, 6, 20).unwrap(), "json: int");
        assert_eq!(hover_text(src, 6, 39).unwrap(), "json: int");
        assert!(hover_text(src, 6, 15).unwrap().starts_with("function json(json: int): int"));
        let r = resolve::resolve(src).unwrap();
        let t = r.symbols.iter().position(|s| s.name == "T" && s.kind == resolve::SymKind::Type && r.tokens[s.def - 1].text == "<").unwrap();
        assert_eq!(r.bounds(t), Some((false, vec!["Money".to_string()])));
    }

    #[test]
    fn server_interfaces() {
        let src = "interface Store for server {\n    call get(key: string): Option<string>;\n    cast put(key: string, value: string);\n    call size(): int timeout 1000;\n}\n\ninterface Describe for T {\n    function describe(d: T): string;\n}\n\nserver Mem(items: map<string, string> = {}): Store, Describe {\n    export call get(state: Mem, key: string): Option<string> -> Map.get(state.items, key);\n    \n}\n\nmodule M {\n    function fill(s: Store): Option<string> {\n        s.put(\"a\", \"1\");\n        return s.get(\"a\");\n    }\n}\n";
        let r = resolve_typed(None, src).unwrap();
        let line = |n: usize| src.lines().nth(n).unwrap();
        let tok = |n: usize, needle: &str| r.token_at(n, line(n).find(needle).unwrap()).unwrap();
        let def = |n: usize, needle: &str| r.tokens[r.symbols[r.refs[&tok(n, needle)]].def].line - 1;
        assert_eq!(def(17, "put"), 2);
        assert_eq!(def(18, "get"), 1);
        assert_eq!(item_hover(src, &r, r.refs[&tok(3, "size")]).unwrap(), "call size(): int timeout 1000");
        let labels = |items: Vec<CompletionItem>| items.into_iter().map(|i| i.label).collect::<Vec<_>>();
        assert_eq!(labels(members_anywhere(src, None, &r, "Store", true, false).unwrap()), ["get", "put", "size"]);
        // in the server: `export call`/`export cast`, the state first
        let tdp = TextDocumentPositionParams { text_document: TextDocumentIdentifier { uri: "file:///M.potion".parse().unwrap() }, position: Position::new(12, 4) };
        let texts: Vec<String> = missing_interface_functions(src, None, &tdp)
            .into_iter()
            .filter_map(|i| match i.text_edit? { CompletionTextEdit::Edit(e) => Some(e.new_text), _ => None })
            .collect();
        assert_eq!(
            texts,
            [
                "export cast put(state: Mem, key: string, value: string): Mem -> ",
                "export call size(state: Mem): int timeout 1000 -> ",
                "export call describe(state: Mem): string -> ",
            ]
        );
    }

    #[test]
    fn pure_completion() {
        let src = "module R {\n    function log(x: int): int -> x;\n\n    export pure function helper(x: int): int -> x * 2;\n\n    export pure function f(a: int): int {\n        \n        return a;\n    }\n\n    export function g(a: int): int {\n        \n        return log(a);\n    }\n}\n";
        assert!(in_pure_function(src, Position::new(6, 8)));
        assert!(!in_pure_function(src, Position::new(11, 8)));
        assert!(!in_pure_function(src, Position::new(1, 30)));
        assert!(in_pure_function(src, Position::new(3, 50)));
        assert!(callable_from_pure(Some("portable (n: int): int")));
        assert!(callable_from_pure(Some("export pure (x: int): int")));
        assert!(!callable_from_pure(Some("(s: string): Option<pure>")));
        assert!(!callable_from_pure(Some("export (x: int): int")));
        // lib functions show the mark
        let int = module_exports(&lib_file("Int").unwrap()).unwrap();
        let abs = int.iter().find(|i| i.label == "abs").unwrap();
        // every modifier: `export portable inline function length`
        let list = lib_file("List").unwrap();
        let list_text = std::fs::read_to_string(&list).unwrap();
        let length = document_symbols(&list_text).into_iter().filter(|m| m.name == "List").flat_map(|m| m.children.unwrap_or_default()).find(|f| f.name == "length").unwrap();
        let d = length.detail.unwrap();
        assert!(d.starts_with("export portable inline "), "{d}");
        assert!(abs.detail.as_deref().unwrap().starts_with("portable "));
        // `p.` on a struct in a pure function: what the filter keeps
        let st = "struct Vec2(x: float) {\n    export pure function length(v: Vec2): float -> v.x;\n    export function show(v: Vec2): string -> \"\";\n}\n\nmodule D {\n    export pure function f(p: Vec2): float {\n        p.\n        return 0.0;\n    }\n}\n";
        let tdp = TextDocumentPositionParams { text_document: TextDocumentIdentifier { uri: "file:///D.potion".parse().unwrap() }, position: Position::new(7, 10) };
        assert!(in_pure_function(st, tdp.position));
        let kept: Vec<String> = dot_completions(st, None, &tdp).unwrap().into_iter().filter(|i| !matches!(i.kind, Some(CompletionItemKind::FUNCTION | CompletionItemKind::METHOD)) || callable_from_pure(i.detail.as_deref())).map(|i| i.label).collect();
        assert_eq!(kept, ["x", "length"]);
    }

    #[test]
    fn streams() {
        let src = "module S {\n    function evens(): stream<int> -> Stream.range(1, 9);\n\n    export function f(): list<int> {\n        let total = 0;\n        for (const x in evens()) {\n            total += x;\n        }\n        return [y in evens() -> y + total];\n    }\n}\n";
        assert!(hover_text(src, 1, 24).unwrap().starts_with("export native type stream<T>"));
        assert_eq!(hover_text(src, 5, 19).as_deref(), Some("x: int"));
        assert_eq!(hover_text(src, 8, 16).as_deref(), Some("y: int"));
        // all of `Stream` is portable, so offered in a pure function too,
        // except `resource`: it opens and closes something
        let stream = module_exports(&lib_file("Stream").unwrap()).unwrap();
        assert!(stream.iter().any(|i| i.label == "take"));
        let not_pure: Vec<&str> = stream.iter().filter(|i| !callable_from_pure(i.detail.as_deref())).map(|i| i.label.as_str()).collect();
        assert_eq!(not_pure, ["resource"]);
    }

    #[test]
    fn spawn_blocks() {
        let src = "module P {\n    type Msg = (#print, string) | #stop;\n\n    export function f(id: int): pid<Msg> receives (#loaded, int) {\n        const me = self();\n        spawn {\n            send(me, (#loaded, id));\n            const inner = self();\n        }\n        const worker = spawn receives Msg {\n            const mine = self();\n            receive {\n                (#print, text) -> send(me, (#loaded, String.length(text))),\n                #stop -> {}\n            }\n        };\n        return worker;\n    }\n}\n";
        // `self()`: the function's process, a block's, a receiving block's
        assert!(hover_text(src, 4, 20).unwrap().starts_with("self(): pid<(#loaded, int)>"));
        assert!(hover_text(src, 7, 28).unwrap().starts_with("self(): pid<void>"));
        assert!(hover_text(src, 10, 25).unwrap().starts_with("self(): pid<Msg>"));
        assert_eq!(hover_text(src, 7, 19).as_deref(), Some("inner: pid<void>"));
        assert_eq!(hover_text(src, 9, 15).as_deref(), Some("worker: pid<Msg>"));
        assert_eq!(hover_text(src, 12, 26).as_deref(), Some("text: string"));
        // outer names inside the block
        let r = resolve::resolve(src).unwrap();
        let line = |n: usize| src.lines().nth(n).unwrap();
        let tok = |n: usize, needle: &str| r.token_at(n, line(n).find(needle).unwrap()).unwrap();
        assert_eq!(r.symbols[r.refs[&tok(6, "me,")]].def, tok(4, "me"));
        assert_eq!(r.symbols[r.refs[&tok(6, "id)")]].def, tok(3, "id"));
        // `spawn_link` blocks likewise
        let linked = src.replace("spawn {", "spawn_link {").replace("spawn receives", "spawn_link receives");
        assert!(hover_text(&linked, 7, 28).unwrap().starts_with("self(): pid<void>"));
        assert!(hover_text(&linked, 10, 25).unwrap().starts_with("self(): pid<Msg>"));
        assert!(KEYWORDS.contains(&"spawn_link"));
    }

    #[test]
    fn local_names() {
        let src = "module L {\n    function other(zzz: int): int -> zzz;\n\n    export function f(id: int, names: list<string>): int receives int {\n        const me = self();\n        let total = 0;\n        for (const x in [1, 2]) {\n            total += x;\n            \n        }\n        const g = (lam: int) -> {\n            \n            return lam;\n        };\n        const r = match (id) {\n            1 -> 0,\n            armv -> armv,\n        };\n        spawn {\n            const inner = 1;\n            \n        }\n        \n        return total;\n    }\n}\n";
        let names = |line: u32, col: u32| -> Vec<(String, String)> {
            local_completions(src, None, Position::new(line, col)).into_iter().map(|i| (i.label, i.detail.unwrap_or_default())).collect()
        };
        let labels = |line: u32, col: u32| -> Vec<String> { names(line, col).into_iter().map(|(l, _)| l).collect() };
        // in a `for` body; a lambda's; after them (a block lambda ends at
        // its `}`, not at its first `;`); in a spawn block
        assert_eq!(names(8, 12), [("id", "int"), ("names", "list<string>"), ("me", "pid<int>"), ("total", "int"), ("x", "int")].map(|(a, b)| (a.to_string(), b.to_string())));
        assert_eq!(labels(11, 12), ["id", "names", "me", "total", "lam"]);
        assert_eq!(labels(20, 12), ["id", "names", "me", "total", "g", "r", "inner"]);
        assert_eq!(names(22, 8)[4], ("g".to_string(), "Fn<int, int>".to_string()));
        assert_eq!(labels(22, 8), ["id", "names", "me", "total", "g", "r"]);
        assert_eq!(labels(1, 40), ["zzz"]);
        // while typing (the file does not compile): the types still come
        let typing = src.replace("            const inner = 1;\n", "            const inner = 1;\n            const q = i\n");
        let typed: Vec<(String, String)> = local_completions(&typing, None, Position::new(20, 23)).into_iter().map(|i| (i.label, i.detail.unwrap_or_default())).collect();
        assert_eq!(typed.last().unwrap(), &("inner".to_string(), "int".to_string()));
        assert_eq!(typed[2], ("me".to_string(), "pid<int>".to_string()));
    }

    #[test]
    fn tasks() {
        let src = "module K {\n    function slow(n: int): string -> \"x\";\n\n    export function f(): string {\n        const t = Task.start(() -> slow(1));\n        const s = Task.await(t);\n        const o = Task.await_within(t, 100);\n        const xs = [1, 2];\n        const ys = List.map(xs, (n) -> n * 2);\n        Task.stop(t);\n        return s;\n    }\n}\n";
        // the type arguments of a generic call, from its arguments' types
        assert_eq!(hover_text(src, 5, 24).as_deref(), Some("export inline function await<string>(t: task<string>): string"));
        assert_eq!(hover_text(src, 6, 24).as_deref(), Some("export inline function await_within<string>(t: task<string>, ms: int): Option<string>"));
        assert_eq!(hover_text(src, 4, 15).as_deref(), Some("t: task<string>"));
        assert_eq!(infer_type_arguments("function map<T, U>(xs: list<T>, f: (T) -> U): list<U>", &[Some("list<(int, string)>".into()), None]), Some(vec!["(int, string)".to_string(), "U".to_string()]));
        // lib/Task.potion: `extern module "Potion.task@" as Run` is an
        // extern (its functions are `Run.`'s), not the module's own
        let lib = lib_file("Task").unwrap();
        let r = resolve::resolve(&std::fs::read_to_string(&lib).unwrap()).unwrap();
        assert!(r.extern_modules.contains_key("Run"));
        let own = r.functions["await"];
        assert!(r.tokens[..r.symbols[own].def].iter().any(|t| t.text == "module" ));
        assert!(r.extern_fns.contains_key(&("Run".to_string(), "await".to_string())));
        // not in a pure function
        let task = module_exports(&lib).unwrap();
        assert!(!task.iter().any(|i| callable_from_pure(i.detail.as_deref())));
    }

    #[test]
    fn test_files() {
        let dir = std::env::temp_dir().join(format!("potion-lsp-tests-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::create_dir_all(dir.join("test")).unwrap();
        let root = env!("CARGO_MANIFEST_DIR").to_string() + "/../../examples/testing/";
        for f in ["potion.toml", "src/bank.potion", "src/bank.test.potion", "test/fixtures.potion", "test/checkout.test.potion"] {
            std::fs::copy(format!("{root}{f}"), dir.join(f)).unwrap();
        }
        let (bank, bank_test, fixtures) = (dir.join("src/bank.potion"), dir.join("src/bank.test.potion"), dir.join("test/fixtures.potion"));
        assert!(in_test_code(&bank_test) && in_test_code(&fixtures) && in_test_code(&dir.join("test/checkout.test.potion")));
        assert!(!in_test_code(&bank));
        // a test file sees its module's private functions; names in tests resolve
        let text = std::fs::read_to_string(&bank_test).unwrap();
        let docs = Docs::new();
        let (merged, _) = with_parts(&docs, &bank_test, &text).unwrap();
        let col = |line: usize, needle: &str| text.lines().nth(line).unwrap().find(needle).unwrap() + 1;
        let shown = |line: usize, needle: &str| match hover(&docs, Some(&bank_test), &merged, line, col(line, needle)).map(|h| h.contents) {
            Some(HoverContents::Markup(m)) => m.value,
            _ => String::new(),
        };
        assert!(shown(4, "fee").starts_with("```potion\nfunction fee(amount: int): int\n```"));
        assert!(shown(9, "(f)").contains("f: Failure"));
        // modules in `test/` (and test files) only for tests
        let labels = |p: &Path| module_completions(&std::fs::read_to_string(p).unwrap(), p).into_iter().map(|i| i.label).collect::<Vec<_>>();
        assert!(!labels(&bank).iter().any(|l| l == "Fixtures" || l == "CheckoutTest"));
        assert!(labels(&dir.join("test/checkout.test.potion")).iter().any(|l| l == "Fixtures"));
        assert!(!labels(&fixtures).iter().any(|l| l == "CheckoutTest" || l.contains('@')));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn use_of_functions_and_as() {
        let dir = std::env::temp_dir().join(format!("potion-lsp-use-as-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("Shop/Web")).unwrap();
        std::fs::write(dir.join("potion.toml"), "[package]\nname = \"shop\"\nversion = \"0.1.0\"\n").unwrap();
        std::fs::write(dir.join("Shop/Web/Http.potion"), "namespace Shop.Web;\n\nmodule Http {\n    export function text(body: string): string -> body;\n}\n").unwrap();
        let pages = dir.join("Pages.potion");
        let text = "use Shop.Web as W;\nuse Shop.Web.Http as H;\nuse Shop.Web.Http.text;\nuse Shop.Web.Http.text as say;\n\nmodule Pages {\n    export function all(): list<string> -> [W.Http.text(\"a\"), H.text(\"b\"), text(\"c\"), say(\"d\")];\n}\n";
        std::fs::write(&pages, text).unwrap();
        let uri = path_to_uri(&pages).unwrap();
        let docs = Docs::from([(uri.to_string(), text.to_string())]);
        let at = |needle: &str, off: usize| {
            let (l, line) = text.lines().enumerate().find(|(_, t)| t.contains(needle)).unwrap();
            (l, line.find(needle).unwrap() + off)
        };
        // definition: the used function, its alias, a renamed prefix
        for (needle, off) in [("text;", 1), ("say;", 1), ("text(\"c\")", 1), ("say(\"d\")", 1), ("H.text", 3), ("W.Http.text", 6)] {
            let (l, c) = at(needle, off);
            let (path, _, _, _) = remote_target(&docs, Some(&pages), text, l, c).unwrap_or_else(|| panic!("{needle}"));
            assert!(path.ends_with("Shop/Web/Http.potion"), "{needle}");
        }
        // completion: used names and aliases; after `H.`; in a `use` line
        let labels: Vec<String> = module_completions(text, &pages).into_iter().map(|i| i.label).collect();
        assert!(["W", "H", "text", "say"].iter().all(|n| labels.iter().any(|l| l == n)), "{labels:?}");
        let labels: Vec<String> = potion_module_completions(text, &pages, "W.Http").unwrap().into_iter().map(|i| i.label).collect();
        assert_eq!(labels, ["text"]);
        let tdp = |line: &str| {
            let t = format!("{line}\n");
            let p = TextDocumentPositionParams { text_document: TextDocumentIdentifier { uri: uri.clone() }, position: Position::new(0, line.len() as u32) };
            namespace_completions(&t, &p, Some(&pages)).unwrap().into_iter().map(|i| i.label).collect::<Vec<_>>()
        };
        assert_eq!(tdp("use Shop.Web.Http."), ["text"]);
        assert_eq!(tdp("use Shop.Web."), ["Http"]);
        // rename: an alias only in this file; the function keeps the alias
        let (l, c) = at("say;", 1);
        let p = TextDocumentPositionParams { text_document: TextDocumentIdentifier { uri: uri.clone() }, position: Position::new(l as u32, c as u32) };
        assert_eq!(alias_rename(&docs, &p, "speak").unwrap().len(), 2);
        assert!(alias_rename(&docs, &p, "Speak").unwrap().is_empty());
        let r = resolve::resolve(text).unwrap();
        let say_tokens: Vec<usize> = (0..r.tokens.len()).filter(|&t| r.tokens[t].text == "say").collect();
        assert!(say_tokens.iter().all(|t| r.aliased.contains(t)));
        assert!(!r.tokens.iter().enumerate().any(|(t, k)| k.text == "text" && r.aliased.contains(&t)));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn program_modules_before_lib_ones() {
        // `use System;` and a `System.Math`: `Math` is the program's, though lib has a `Math`.
        let dir = std::env::temp_dir().join(format!("potion-lsp-lib-names-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("Math.potion"), "namespace System;\n\nmodule Math {\n    export function square(x: int): int -> x * x;\n}\n").unwrap();
        let app = dir.join("App.potion");
        let text = "use System;\n\nmodule App {\n    export function f(): int -> Math.square(2);\n}\n";
        std::fs::write(&app, text).unwrap();
        let labels: Vec<String> = potion_module_completions(text, &app, "Math").unwrap().into_iter().map(|i| i.label).collect();
        assert!(labels.contains(&"square".to_string()) && !labels.contains(&"sqrt".to_string()), "{labels:?}");
        let docs = Docs::from([(path_to_uri(&app).unwrap().to_string(), text.to_string())]);
        let (path, _, _, _) = remote_target(&docs, Some(&app), text, 3, 38).unwrap();
        assert!(path.ends_with("Math.potion") && path.starts_with(&dir));
        // without the `use`: lib's
        let text = "module App {\n    export function f(): float -> Math.sqrt(2.0);\n}\n";
        let labels: Vec<String> = potion_module_completions(text, &app, "Math").unwrap().into_iter().map(|i| i.label).collect();
        assert!(labels.contains(&"sqrt".to_string()) && !labels.contains(&"square".to_string()), "{labels:?}");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn types_by_key() {
        // `K: atom` and `E[K]`: the parameters are found inside the brackets
        let src = "module M {\n    export function get<E, K: atom>(xs: list<E>, key: K): list<E[K]> -> [(==key, v) in xs -> v];\n    export function f(): list<int> -> get([(#a, 1)], #a);\n}\n";
        let r = resolve::resolve(src).unwrap();
        let at = |line: usize, col: usize| r.tokens.iter().position(|t| (t.line, t.col) == (line, col)).unwrap();
        let k = src.lines().nth(1).unwrap().find("E[K]").unwrap();
        let (e, key) = (at(2, k), at(2, k + 2));
        assert_eq!(item_hover(src, &r, r.refs[&e]).unwrap(), "type parameter E");
        assert_eq!(item_hover(src, &r, r.refs[&key]).unwrap(), "type parameter K: atom");
        assert!(hover_text(src, 2, 39).is_some_and(|h| h.contains("get<E, K: atom>") || h.contains("get<")), "{:?}", hover_text(src, 2, 39));
    }

    #[test]
    fn number_type() {
        // A type where one is written, a constraint after `<T:`, a name elsewhere
        let src = "module M {\n    export function f(x: number): list<number> -> [x];\n    export function g<T: number>(x: T): T -> x;\n    export function h(number: int): int -> number;\n}\n";
        for (line, col) in [(1, 26), (1, 40)] {
            assert!(hover_text(src, line, col).is_some_and(|h| h.contains("type number = int | float")), "{:?}", hover_text(src, line, col));
        }
        assert!(hover_text(src, 2, 27).is_some_and(|h| h == "number"), "{:?}", hover_text(src, 2, 27));
        assert!(hover_text(src, 3, 44).is_some_and(|h| h.contains("number: int")), "{:?}", hover_text(src, 3, 44));
        assert!(completions(src).iter().any(|i| i.label == "number"));
    }

    #[test]
    fn down_type_and_pattern() {
        // Core's `Down` is a type and a pattern: each where it is written
        let src = "module M {\n    function f(m: Down<string>): string {\n        const Down(name, reason) = m;\n        return name;\n    }\n}\n";
        assert!(hover_text(src, 1, 18).is_some_and(|h| h.starts_with("export type Down<K>")), "{:?}", hover_text(src, 1, 18));
        assert!(hover_text(src, 2, 15).is_some_and(|h| h.starts_with("export pattern Down<string>")), "{:?}", hover_text(src, 2, 15));
    }

    #[test]
    fn sql_literals() {
        // examples/sql: a project with `[sql]`; `${...}` on later lines of a
        // `sql"..."` resolve at their own place.
        let dir = std::env::temp_dir().join(format!("potion-lsp-sql-{}", std::process::id()));
        let root = env!("CARGO_MANIFEST_DIR").to_string() + "/../../examples/sql/";
        // the whole example: potion.toml, migrations/, src/
        let mut copied = 0;
        for sub in ["", "migrations", "src"] {
            std::fs::create_dir_all(dir.join(sub)).unwrap();
            for e in std::fs::read_dir(format!("{root}{sub}")).unwrap().flatten() {
                if e.path().is_file() && e.path().extension().is_some_and(|x| matches!(x.to_str(), Some("toml" | "sql" | "potion"))) {
                    std::fs::copy(e.path(), dir.join(sub).join(e.file_name())).unwrap();
                    copied += 1;
                }
            }
        }
        assert!(copied >= 8, "{copied}");
        let path = dir.join("src/Queries.potion");
        let text = std::fs::read_to_string(&path).unwrap();
        let docs = Docs::from([(path_to_uri(&path).unwrap().to_string(), text.clone())]);
        let shown = |needle: &str, off: usize| -> String {
            let line = text.lines().position(|l| l.contains(needle) && !l.trim_start().starts_with("///")).unwrap();
            let col = text.lines().nth(line).unwrap().find(needle).unwrap() + off;
            match hover(&docs, Some(&path), &text, line, col).map(|h| h.contents) {
                Some(HoverContents::Markup(m)) => m.value,
                _ => String::new(),
            }
        };
        assert!(shown("${min}", 3).starts_with("```potion\nmin: int"), "{}", shown("${min}", 3));
        assert!(shown("${page * 20}", 3).starts_with("```potion\npage: int"));
        assert!(shown("Sql.text(adults", 1).starts_with("```potion\nmodule Sql"));
        assert!(shown("Sql.text(adults", 5).starts_with("```potion\nexport function text(query: Sql): string"));
        assert!(shown("): Sql {", 4).starts_with("```potion\nexport type Sql = tagged<#sql>"));
        assert!(diagnostics_for(Some(&path), &text).is_empty());
        // an error on a later line of the literal, at its place
        let bad = text.replace("offset ${page * 20}", "offset ${pagez * 20}");
        let d = diagnostics_for(Some(&path), &bad);
        let line = bad.lines().position(|l| l.contains("pagez")).unwrap() as u32;
        assert!(d.iter().any(|d| d.message.contains("pagez") && d.range.start.line == line), "{d:?}");
        // checked against the schema of `[sql]`: a column, at its place
        let at = |src: &str, needle: &str| {
            let line = src.lines().position(|l| l.contains(needle)).unwrap();
            (line as u32, src.lines().nth(line).unwrap().find(needle).unwrap() as u32)
        };
        let bad = text.replace("select id, name, email", "select id, nmae, email");
        let d = diagnostics_for(Some(&path), &bad);
        assert!(d.len() == 1 && d[0].message.contains("no column `nmae`"), "{d:?}");
        assert_eq!((d[0].range.start.line, d[0].range.start.character), at(&bad, "nmae"));
        assert_eq!(d[0].range.end.character - d[0].range.start.character, 4);
        // a parameter that does not fit its place: the whole `${...}`
        let bad = text.replace("where age >= ${min}", "where name = ${min + 1}");
        let d = diagnostics_for(Some(&path), &bad);
        assert!(d.len() == 1 && d[0].message.contains("wants `text`"), "{d:?}");
        assert_eq!((d[0].range.start.line, d[0].range.start.character), at(&bad, "${min + 1}"));
        assert_eq!(d[0].range.end.character - d[0].range.start.character, 10);
        // `similarity` is declared in Sql.potion; another name is not
        let bad = text.replace("similarity(", "similarty(");
        assert!(diagnostics_for(Some(&path), &bad).iter().any(|d| d.message.contains("no SQL function `similarty`")));
        // not checked: `unchecked sql"..."`
        let bad = text.replace("sql\"select id, total from orders where tags", "unchecked sql\"select id, totl from orders where tags");
        assert!(diagnostics_for(Some(&path), &bad).is_empty());
        // this file's `extern sql` block, at its declaration
        let decls = dir.join("src/Sql.potion");
        let sql = std::fs::read_to_string(&decls).unwrap();
        assert!(diagnostics_for(Some(&decls), &sql).is_empty());
        let bad = sql.replace("    type inet as string;", "    type inet as string;\n    type uuid;");
        let d = diagnostics_for(Some(&decls), &bad);
        assert!(d.len() == 1 && d[0].message.contains("`uuid` is one of Postgres's own types") && d[0].range.start.line == at(&bad, "type uuid").0, "{d:?}");
        // Profiles.potion: structs for SQL types, checked as a build checks them
        let profiles = dir.join("src/Profiles.potion");
        let text = std::fs::read_to_string(&profiles).unwrap();
        assert!(diagnostics_for(Some(&profiles), &text).is_empty(), "{:?}", diagnostics_for(Some(&profiles), &text));
        std::fs::write(dir.join("src/Plain.potion"), "struct Plain(text: string) {\n}\n").unwrap();
        std::fs::write(
            dir.join("src/Blob.potion"),
            "struct Blob(data: bytes): SqlValue<bytes> {\n    export function to_sql(b: Blob): bytes -> b.data;\n    export function from_sql(raw: bytes): Result<Blob, string> -> Ok(Blob(raw));\n}\n",
        )
        .unwrap();
        crate::project::invalidate();
        for (with, says) in [("Plain", "`Plain` does not implement `SqlValue`"), ("Blob", "`Blob` is stored as `bytes`")] {
            let bad = text.replace("type email_address as Email;", &format!("type email_address as {with};"));
            let d = diagnostics_for(Some(&profiles), &bad);
            let line = bad.lines().position(|l| l.contains("type email_address")).unwrap() as u32;
            assert!(d.len() == 1 && d[0].message.contains(says) && d[0].range.start.line == line, "{d:?}");
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn extern_structs() {
        // examples/elixir_structs: `export struct Day(...)` in elixir.potion,
        // used bare in Schedule.potion and App.potion; `ExURI` kept to Links.potion.
        let dir = std::env::temp_dir().join(format!("potion-lsp-extern-structs-{}", std::process::id()));
        let root = env!("CARGO_MANIFEST_DIR").to_string() + "/../../examples/elixir_structs/";
        for f in ["potion.toml", "src/elixir.potion", "src/Schedule.potion", "src/Links.potion", "src/App.potion"] {
            std::fs::create_dir_all(dir.join(f).parent().unwrap()).unwrap();
            std::fs::copy(format!("{root}{f}"), dir.join(f)).unwrap();
        }
        let file = |n: &str| (dir.join("src").join(n), std::fs::read_to_string(dir.join("src").join(n)).unwrap());
        let shown = |path: &Path, text: &str, needle: &str, nth: usize| -> String {
            let line = text.lines().enumerate().filter(|(_, l)| l.contains(needle) && !l.trim_start().starts_with("//")).nth(nth).unwrap().0;
            let col = text.lines().nth(line).unwrap().find(needle).unwrap();
            let docs = Docs::from([(path_to_uri(path).unwrap().to_string(), text.to_string())]);
            match hover(&docs, Some(path), text, line, col + 1).map(|h| h.contents) {
                Some(HoverContents::Markup(m)) => m.value,
                _ => String::new(),
            }
        };
        let (elixir, et) = file("elixir.potion");
        assert_eq!(shown(&elixir, &et, "Day(year", 0), "```potion\nextern elixir module Date\nexport struct Day(year: int, month: int, day: int)\n```");
        let (schedule, st) = file("Schedule.potion");
        assert!(shown(&schedule, &st, "Day)", 0).contains("export struct Day(year: int"));
        assert!(shown(&schedule, &st, "month}", 0).starts_with("```potion\nDay.month: int"));
        let docs = Docs::new();
        let line = st.lines().position(|l| l.contains("next_week(day: Day")).unwrap();
        let col = st.lines().nth(line).unwrap().find("Day").unwrap();
        let (path, _, _, _) = remote_target(&docs, Some(&schedule), &st, line, col + 1).unwrap();
        assert!(path.ends_with("elixir.potion"));
        let (app, at) = file("App.potion");
        assert!(shown(&app, &at, "year,", 0).starts_with("```potion\nDay.year: int"));
        // a struct of another file, from its function's result
        assert!(shown(&app, &at, "port,", 0).starts_with("```potion\nExURI.port: int | #nil"));
        let (links, lt) = file("Links.potion");
        assert!(shown(&links, &lt, "host)", 0).starts_with("```potion\nExURI.host: string | #nil"));
        assert!(shown(&links, &lt, "parse(text).host", 0).starts_with("```potion\nfunction parse(text: string): ExURI"));
        // completion: fields only, the module's functions, the copy's fields, the names
        let complete = |path: &Path, text: &str, old: &str, new: &str| -> Vec<String> {
            let edited = text.replacen(old, new, 1);
            let line = edited.lines().position(|l| l.contains('@')).unwrap();
            let col = edited.lines().nth(line).unwrap().find('@').unwrap();
            let edited = edited.replacen('@', "", 1);
            let uri = path_to_uri(path).unwrap();
            let tdp = TextDocumentPositionParams { text_document: TextDocumentIdentifier { uri }, position: Position::new(line as u32, col as u32) };
            let items = spread_completions(&edited, Some(path), &tdp)
                .or_else(|| dot_completions(&edited, Some(path), &tdp))
                .or_else(|| remote_completions(&edited, &tdp))
                .unwrap_or_else(|| {
                    let mut items = completions(&edited);
                    let shared = project::shared(path, &edited);
                    items.extend(shared.structs.keys().map(|k| CompletionItem { label: k.clone(), ..Default::default() }));
                    items
                });
            let mut labels: Vec<String> = items.into_iter().map(|i| i.label).collect();
            labels.sort();
            labels
        };
        assert_eq!(complete(&app, &at, "later.year,", "later.@,"), ["day", "month", "year"]);
        assert_eq!(complete(&links, &lt, "return URI.text(uri);", "return URI.@;"), ["parse", "text"]);
        assert_eq!(complete(&links, &lt, "uri = {...uri, port: 8443};", "uri = {...uri, port: 8443, @};"), ["host", "path", "scheme"]);
        let names = complete(&links, &lt, "return URI.text(uri);", "return @;");
        assert!(names.contains(&"ExURI".to_string()) && names.contains(&"Day".to_string()), "{names:?}");
        let names = complete(&elixir, &et, "export function add(", "export function add(date: D@, x: Day): Day;\n    export function add2(");
        assert!(names.contains(&"Day".to_string()) && names.contains(&"DateRange".to_string()), "{names:?}");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn packages() {
        // examples/geo_app uses examples/geo_tools: `geo_tools = { path = "../geo_tools" }`
        let dir = std::env::temp_dir().join(format!("potion-lsp-packages-{}", std::process::id()));
        let root = env!("CARGO_MANIFEST_DIR").to_string() + "/../../examples/";
        for f in ["geo_app/potion.toml", "geo_app/src/plan.potion", "geo_tools/potion.toml", "geo_tools/src/area.potion", "geo_tools/src/math.potion", "geo_tools/src/shapes.potion", "geo_tools/src/ruler.potion"] {
            std::fs::create_dir_all(dir.join(f).parent().unwrap()).unwrap();
            std::fs::copy(format!("{root}{f}"), dir.join(f)).unwrap();
        }
        let plan = dir.join("geo_app/src/plan.potion");
        let text = std::fs::read_to_string(&plan).unwrap().replace("        const room", "        const probe = GeoTools.Area.\n        const room");
        std::fs::write(&plan, &text).unwrap();
        let uri = path_to_uri(&plan).unwrap();
        let docs = Docs::from([(uri.to_string(), text.clone())]);
        let line = text.lines().position(|l| l.contains("GeoTools.Area.square")).unwrap();
        let col = text.lines().nth(line).unwrap().find("square").unwrap();
        let shown = match hover(&docs, Some(&plan), &text, line, col + 1).map(|h| h.contents) {
            Some(HoverContents::Markup(m)) => m.value,
            _ => String::new(),
        };
        assert!(shown.starts_with("```potion\nexport function square(side: int): int\n```\n\nThe area of a square"), "{shown}");
        // only what the package exports
        let probe = text.lines().position(|l| l.contains("probe")).unwrap();
        let end = text.lines().nth(probe).unwrap().len() as u32;
        let tdp = TextDocumentPositionParams { text_document: TextDocumentIdentifier { uri: uri.clone() }, position: Position::new(probe as u32, end) };
        let labels: Vec<String> = namespace_completions(&text, &tdp, Some(&plan)).or_else(|| remote_completions(&text, &tdp)).unwrap_or_default().into_iter().map(|i| i.label).collect();
        assert!(labels.contains(&"square".to_string()) && labels.contains(&"Size".to_string()), "{labels:?}");
        assert!(!labels.contains(&"half".to_string()), "{labels:?}");
        // a declaration outside the package's namespace
        let stray = dir.join("geo_tools/src/stray.potion");
        let src = "// A helper.\nmodule Stray {\n    export function f(): int -> 1;\n}\n";
        std::fs::write(&stray, src).unwrap();
        project::invalidate();
        let d = diagnostics_for(Some(&stray), src);
        assert!(d.len() == 1 && d[0].message.contains("outside the namespace of package `geo_tools`"), "{d:?}");
        assert_eq!(d[0].range, Range::new(Position::new(1, 7), Position::new(1, 12)));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn references_from_declaration() {
        // Cmd+B on a declaration's own name lists only the other places
        let src = "module M {\n    function counted(n: int): int -> n + 1;\n    export function f(): int -> counted(1) + counted(2);\n}\n";
        let dir = std::env::temp_dir().join(format!("potion-lsp-refs-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("M.potion"), src).unwrap();
        let uri = path_to_uri(&dir.join("M.potion")).unwrap();
        let docs = Docs::from([(uri.to_string(), src.to_string())]);
        let lines = |line: u32, col: u32| {
            let params = serde_json::json!({"textDocument": {"uri": uri.to_string()}, "position": {"line": line, "character": col}, "context": {"includeDeclaration": true}});
            let resp = handle_request(&docs, Request { id: 0.into(), method: References::METHOD.into(), params });
            let locs: Vec<Location> = serde_json::from_value(resp.result.unwrap()).unwrap();
            locs.iter().map(|l| l.range.start.line).collect::<Vec<_>>()
        };
        assert_eq!(lines(1, 14), [2, 2]);
        assert_eq!(lines(2, 34), [1, 2, 2]);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn keyword_lists() {
        let src = "module KC {\n    export type Options = [port: int, \"x-id\": string, #inet];\n\n    export function f(o: Options): int {\n        const a: Options = [port: 1, ];\n        const p = Keyword.get(a, #port);\n        return match (o) {\n            [port: n, ...rest] -> n,\n            _ -> 0,\n        };\n    }\n}\n";
        let dir = std::env::temp_dir().join(format!("potion-lsp-keywords-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("KC.potion"), src).unwrap();
        let path = dir.join("KC.potion");
        let uri = path_to_uri(&path).unwrap();
        let tdp = |line: u32, character: u32| TextDocumentPositionParams { text_document: TextDocumentIdentifier { uri: uri.clone() }, position: Position::new(line, character) };
        let at = |line: usize, needle: &str, off: usize| (line as u32, (src.lines().nth(line).unwrap().find(needle).unwrap() + off) as u32);
        let labels = |(l, c): (u32, u32)| keyword_completions(src, Some(&path), &tdp(l, c)).unwrap_or_default().into_iter().map(|i| (i.label, i.detail.unwrap_or_default())).collect::<Vec<_>>();
        let s = |a: &str, b: &str| (a.to_string(), b.to_string());
        // the keys of the expected type
        assert_eq!(labels(at(4, "1, ", 3)), [s("port", "int"), s("\"x-id\"", "string"), s("#inet", "")]);
        // `Keyword.get(a, :`: its atom keys
        assert_eq!(labels(at(5, "#port", 3)), [s("#port", "int")]);
        // the type as written; a keyword pattern binds its value
        let shown = |line: usize, needle: &str, off: usize| match hover(&Docs::new(), Some(&path), src, line, src.lines().nth(line).unwrap().find(needle).unwrap() + off + 1).map(|h| h.contents) {
            Some(HoverContents::Markup(m)) => m.value,
            _ => String::new(),
        };
        assert!(shown(1, "Options", 0).contains("export type Options = [port: int, \"x-id\": string, #inet]"));
        assert!(shown(7, "n,", 0).contains("n: int"), "{}", shown(7, "n,", 0));
        assert!(shown(5, "p =", 0).contains("p: Option<int>"), "{}", shown(5, "p =", 0));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn provided_values() {
        let src = std::fs::read_to_string("../../examples/Provide.potion").unwrap();
        let r = resolve::resolve(&src).unwrap();
        let at = |needle: &str, off: usize| {
            let (l, line) = src.lines().enumerate().find(|(_, t)| t.contains(needle) && !t.trim_start().starts_with("//")).unwrap();
            (l, line.find(needle).unwrap() + off)
        };
        let def = |(l, c): (usize, usize)| r.token_at(l, c).and_then(|k| r.refs.get(&k)).map(|&s| (r.symbols[s].kind, r.tokens[r.symbols[s].def].line));
        // an entry's type is the type; its value's names resolve
        assert_eq!(def(at("Store: App", 0)), Some((resolve::SymKind::Type, 4)));
        assert!(hover_text_full(&src, at("Console(\"shop", 0).0, at("Console(\"shop", 0).1).contains("struct Console(prefix: string): Log"));
        // `provided Audit` goes to `Log as Audit`, and shows it
        let audit = def(at("Audit:", 0)).unwrap();
        assert_eq!(audit.0, resolve::SymKind::Provided);
        assert_eq!(def(at("provided Audit", 9)), Some(audit));
        let (l, c) = at("provided Audit", 0);
        assert!(hover_text_full(&src, l, c).contains("provide { Log as Audit: Console(\"audit\") }"));
        let (l, c) = at("provided ??", 0);
        assert!(hover_text_full(&src, l, c).contains("provide { Log: Console(\"shop\") }"));
        let (l, c) = at("scoped Shop", 0);
        assert!(hover_text_full(&src, l, c).starts_with("`scoped`"));
        let (l, c) = at("provide struct StoreCheck", 0);
        assert!(hover_text_full(&src, l, c).starts_with("Marked `provide`"));
        // a statement's entry
        assert_eq!(def(at("Tenant: Shop(shop", 0)), Some((resolve::SymKind::Type, 13)));
        // the outline: the block with its entries; marked structs as structs
        let syms = document_symbols(&src);
        let block = syms.iter().find(|s| s.name == "provide").unwrap();
        let names: Vec<String> = block.children.iter().flatten().map(|c| c.name.clone()).collect();
        assert_eq!(names, ["Store", "Log", "Log as Audit", "Settings", "Tenant"]);
        assert!(syms.iter().any(|s| s.name == "StoreCheck"));
        let sup = "provide {\n    Topic<string, Msg> as Chat: x,\n}\nsupervisor App {\n    provide Users();\n    provide Topic<string, Msg>() as Chat;\n}\n";
        let syms = document_symbols(sup);
        assert_eq!(syms[0].children.iter().flatten().map(|c| c.name.clone()).collect::<Vec<_>>(), ["Topic<string, Msg> as Chat"]);
        assert_eq!(syms[1].children.iter().flatten().map(|c| c.name.clone()).collect::<Vec<_>>(), ["Users", "Chat"]);
        // completion: `provided` as a default, `once` / `scoped` in an entry
        let tdp = |src: &str, l: usize, c: usize| TextDocumentPositionParams { text_document: TextDocumentIdentifier { uri: "file:///A.potion".parse().unwrap() }, position: Position::new(l as u32, c as u32) };
        let typing = "module M {\n    function f(store: Store = p) {}\n}\n";
        let labels: Vec<String> = provide_completions(typing, &tdp(typing, 1, 31)).into_iter().map(|i| i.label).collect();
        assert_eq!(labels, ["provided"]);
        let typing = "provide {\n    Store: o\n}\n";
        let labels: Vec<String> = provide_completions(typing, &tdp(typing, 1, 12)).into_iter().map(|i| i.label).collect();
        assert_eq!(labels, ["once", "scoped"]);
        assert_eq!(provide_completions("module M {\n    function f() {\n        p\n", &tdp("", 2, 9)).into_iter().map(|i| i.label).collect::<Vec<_>>(), ["provide"]);
        assert!(!completions(&src).iter().any(|i| i.label.contains('@')));
        // the top block, `once`
        let (l, c) = at("provide {", 0);
        assert!(hover_text_full(&src, l, c).starts_with("`provide {"));
        let (l, c) = at("once Provide", 0);
        assert!(hover_text_full(&src, l, c).starts_with("`once`"));
        // `provide` and `provided` as names
        let names = "module M {\n    function f(provide: int, provided: int): int {\n        const y = provided;\n        return provide;\n    }\n}\n";
        assert!(hover_text_full(names, 2, 20).contains("provided: int"), "{}", hover_text_full(names, 2, 20));
        assert!(hover_text_full(names, 3, 16).contains("provide: int"), "{}", hover_text_full(names, 3, 16));
    }

    #[test]
    fn settings_function() {
        // The function that `[application] config` names: its lists may hold
        // different things, and the compiler's own module is never offered.
        let dir = std::env::temp_dir().join(format!("potion-lsp-settings-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("potion.toml"), "[project]\nname = \"shop\"\n\n[application]\nconfig = \"Settings.all\"\n").unwrap();
        let src = "module Settings {\n    export function all() -> {\n        shop: [port: 1],\n        logger: [level: #info],\n    };\n}\n";
        let file = dir.join("src/Settings.potion");
        std::fs::write(&file, src).unwrap();
        assert!(potion::check_file(&file, src, &[]).is_ok());
        assert!(!completions(src).iter().any(|i| i.label.contains('@') || i.label.contains("PotionConfig")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn hash_atoms() {
        // the quick fix: every old `:ok` atom of the file, not strings or comments
        let src = "module Q {\n    // :keep\n    export function f(x: int): atom {\n        const s = \":keep\";\n        return x > 0 ? :big : :\"two words\";\n    }\n}\n";
        let edits = old_atom_edits(src);
        assert_eq!(edits.iter().map(|e| (e.range.start.line, e.range.start.character)).collect::<Vec<_>>(), [(4, 23), (4, 30)]);
        let uri: Uri = "file:///Q.potion".parse().unwrap();
        let d = Diagnostic { message: "atoms are written with `#`: `#big`, not `:big`".into(), ..Default::default() };
        assert_eq!(atom_actions(src, &uri, &[d]).len(), 1);
        // after `#`: the file's atoms
        let src = "module H {\n    export function f(): atom {\n        const a = #ok;\n        return #;\n    }\n}\n";
        let tdp = TextDocumentPositionParams { text_document: TextDocumentIdentifier { uri }, position: Position::new(3, 16) };
        let labels: Vec<String> = file_atom_items(src, &tdp).unwrap().into_iter().map(|i| i.label).collect();
        assert_eq!(labels, ["#ok"]);
    }

    #[test]
    fn doc_comments() {
        // `///` as the compiler's lexer attaches it
        let src = "/// Areas.\n///\n/// Of figures.\nmodule Area {\n    /// The area of a square.\n    export function square(side: int): int -> side * side;\n\n    // Old style.\n    export function old(n: int): int -> n;\n\n    //// Not a doc.\n    export function none(n: int): int -> square(n) + old(n);\n}\n";
        let col = |needle: &str| src.lines().nth(11).unwrap().find(needle).unwrap() + 1;
        assert_eq!(hover_text_full(src, 11, col("square")), "```potion\nexport function square(side: int): int\n```\n\nThe area of a square.");
        // a `//` comment is not documentation
        assert_eq!(hover_text_full(src, 11, col("old")), "```potion\nexport function old(n: int): int\n```");
        assert_eq!(compiler_doc(src, 4).as_deref(), Some("Areas.\n\nOf figures."));
        assert_eq!(compiler_doc(src, 12), None);
        // a `///` above nothing documentable: the warning covers the comment
        let stray = "module W {\n    export function f(): int {\n        /// Not here.\n        return 1;\n    }\n}\n";
        let d = diagnostics(stray);
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].range, Range::new(Position::new(2, 8), Position::new(2, 21)));
        // a merged view: the docs of every part of a partial declaration
        let merged = format!("/// First.\npartial module P {{\n}}\n{PARTS_MARK}\n/// Second.\npartial module P {{\n}}\n");
        assert_eq!(compiler_doc(&merged, 2).as_deref(), Some("First.\n\nSecond."));
    }

    fn hover_text_full(src: &str, line0: usize, col: usize) -> String {
        match hover(&Docs::new(), None, src, line0, col).map(|h| h.contents) {
            Some(HoverContents::Markup(m)) => m.value,
            _ => String::new(),
        }
    }

    #[test]
    fn clauses() {
        let src = "module M {\n    export type Tree = (#node, Tree, Tree) | #leaf;\n    export function size(t: Tree, extra: int): int;\n    function size(#leaf, e) -> e;\n    function size((#node, l, r), e) if (e > 0) -> size(l, e) + size(r, e);\n    function size(_, _) -> 0;\n    export function one(t: Tree): int;\n    function one(\n    export function double(n: int): int -> n * 2;\n    export function double(x: float): float -> x * 2.0;\n    function g(): float -> double(1.5);\n}\n";
        let r = resolve::resolve(src).unwrap();
        let line = |n: usize| src.lines().nth(n).unwrap();
        let tok = |n: usize, needle: &str, off: usize| r.token_at(n, line(n).find(needle).unwrap() + off).unwrap();
        let def = |n: usize, needle: &str, off: usize| r.symbols[r.refs[&tok(n, needle, off)]].def;
        // names per clause, the guard included
        assert_eq!(def(4, "size(l", 5), tok(4, "l, r", 0));
        assert_eq!(def(4, "e > 0", 0), tok(4, "e) if", 0));
        assert_eq!(def(3, "-> e", 3), tok(3, "e) ->", 0));
        // clauses are the signature's function
        assert_eq!(def(5, "size", 0), tok(2, "size", 0));
        // the outline has one entry for them
        let outline = document_symbols(src);
        let names: Vec<&str> = outline[0].children.as_ref().unwrap().iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["Tree", "size", "one", "double", "double", "g"]);
        // a call to typed clauses: the definition it takes
        // (from the compiler: the file must check)
        let ok = src.replace("    function one(\n", "    function one(_) -> 0;\n");
        let ro = resolve::resolve(&ok).unwrap();
        let line = ok.lines().nth(10).unwrap();
        let call = ro.token_at(10, line.find("double").unwrap()).unwrap();
        let second = ro.token_at(9, ok.lines().nth(9).unwrap().find("double").unwrap()).unwrap();
        assert_eq!(chosen_clauses(None, &ok, &ro, call), Some(vec![second]));
        // the cases of the parameter's type at a clause's start
        let tdp = TextDocumentPositionParams {
            text_document: TextDocumentIdentifier { uri: "file:///M.potion".parse().unwrap() },
            position: Position::new(7, 17),
        };
        let labels: Vec<String> = match_case_completions(src, None, &tdp).unwrap().into_iter().map(|i| i.label).collect();
        assert_eq!(labels, ["(#node, _, _)", "#leaf"]);
    }

    #[test]
    fn const_bindings_and_defer_have_types() {
        let src = "module H {\n    function g(): Result<string, string> {\n        return (#ok, \"f\");\n    }\n\n    function close(f: string) {\n    }\n\n    export function f(): Result<int, string> {\n        const file = g()?;\n        defer close(file);\n        defer {\n            close(file);\n        }\n        return (#ok, 1);\n    }\n}\n";
        for (line, col) in [(10, 20), (12, 19)] {
            let h = hover(&Docs::new(), None, src, line, col).unwrap();
            let HoverContents::Markup(m) = h.contents else { panic!() };
            assert!(m.value.contains("file: string"), "{}", m.value);
        }
    }

    #[test]
    fn new_heads_bind_names() {
        let src = "module M {\n    function f(xs: list<int>, m: map<string, int>): int {\n        let t = 0;\n        if (const [a, ..._] = xs) {\n            t += a;\n        }\n        for (const n in xs if n > 1) {\n            t += n;\n        }\n        for (let i = 0; i < 3; i++) {\n            t += i;\n        }\n        const c = [k in xs -> k * 2];\n        const d = {(name, p) in m -> [name]: p};\n        return t;\n    }\n}\n";
        let r = resolve::resolve(src).unwrap();
        let def = |line: usize, needle: &str, off: usize| {
            let l = src.lines().nth(line).unwrap();
            let k = r.token_at(line, l.find(needle).unwrap() + off).unwrap();
            r.symbols[*r.refs.get(&k).unwrap_or_else(|| panic!("{needle} on {line}"))].def
        };
        assert_eq!(def(4, "+= a", 3), def(3, "[a", 1));
        assert_eq!(def(7, "+= n", 3), def(6, "n in", 0));
        assert_eq!(def(6, "n > 1", 0), def(6, "n in", 0));
        assert_eq!(def(10, "+= i", 3), def(9, "i = 0", 0));
        assert_eq!(def(9, "i++", 0), def(9, "i = 0", 0));
        assert_eq!(def(12, "k * 2", 0), def(12, "[k", 1));
        assert_eq!(def(13, "p}", 0), def(13, "p)", 0));
        assert_eq!(def(13, "[name]", 1), def(13, "(name", 1));
    }

    #[test]
    fn let_to_const_quick_fix() {
        let src = "module W {\n    export function f(xs: list<int>): int {\n        let a = 1;\n        for (let x in xs) {\n            return x;\n        }\n        return a;\n    }\n}\n";
        let uri: Uri = "file:///W.potion".parse().unwrap();
        let diags: Vec<Diagnostic> = diagnostics(src).into_iter().filter(|d| d.message.contains("use `const`")).collect();
        assert_eq!(diags.len(), 2, "{diags:?}");
        let fixed: Vec<String> = const_actions(src, &uri, &diags)
            .into_iter()
            .map(|a| {
                let CodeActionOrCommand::CodeAction(a) = a else { panic!() };
                let e = &a.edit.unwrap().changes.unwrap()[&uri][0];
                let l = src.lines().nth(e.range.start.line as usize).unwrap();
                let c = e.range.start.character as usize;
                format!("{}{}{}", &l[..c], e.new_text, &l[c + 3..])
            })
            .collect();
        assert_eq!(fixed, ["        const a = 1;", "        for (const x in xs) {"]);
    }

    #[test]
    fn extern_rust_bodies() {
        // A body calls the block's functions by bare name; the block still
        // ends at its `}` (bodies have `;` and braces), so `Geo` is the module's.
        let src = "extern rust module f64 as F64 {\n    pure function sqrt(x: float): float {\n        if x == 0.0 {\n            return 0.0;\n        }\n        return x;\n    }\n    pure function hypot(a: float, b: float): float {\n        return sqrt(a * a + b * b);\n    }\n}\n\nmodule Geo {\n    function sqrt(x: float): float {\n        return F64.hypot(x, x);\n    }\n}\n";
        let r = resolve::resolve(src).unwrap();
        let line = src.lines().nth(8).unwrap();
        let k = r.token_at(8, line.find("sqrt").unwrap()).unwrap();
        assert_eq!(r.symbols[r.refs[&k]].def, r.token_at(1, 18).unwrap());
        let k = r.token_at(8, line.find("a *").unwrap()).unwrap();
        assert_eq!(r.symbols[r.refs[&k]].def, r.token_at(7, 24).unwrap());
        let line = src.lines().nth(14).unwrap();
        let k = r.token_at(14, line.find("hypot").unwrap()).unwrap();
        assert_eq!(r.symbols[r.refs[&k]].def, r.token_at(7, 18).unwrap());
        assert!(r.member("F64", "hypot").is_some() || r.symbols.iter().any(|s| s.name == "hypot"));
    }

    #[test]
    fn conditional_sides_are_values() {
        // `c ? user : ahmet`: `user` before the `:` is the variable, not a map key.
        let src = "module M {\n    function f(user: string, low: int, ahmet: string): string {\n        let a = low > 0 ? user : ahmet;\n        let b = low>0?user:ahmet;\n        return a;\n    }\n}\n";
        let r = resolve::resolve(src).unwrap();
        for line in [2, 3] {
            let l = src.lines().nth(line).unwrap();
            for name in ["low", "user", "ahmet"] {
                let k = r.token_at(line, l.find(name).unwrap()).unwrap();
                let sym = r.refs.get(&k).copied();
                assert!(sym.is_some_and(|s| r.symbols[s].name == name), "{name} on line {line}");
            }
        }
    }

    #[test]
    fn every_function_of_an_extern_block() {
        let src = "extern module erlang {\n    function round(x: float): int;\n    function atom_to_binary(a: atom): string;\n}\n\nserver Cart(owner: atom = #guest) {\n    export call name(cart: Cart): string {\n        return erlang.atom_to_binary(cart.owner);\n    }\n}\n";
        let r = resolve::resolve(src).unwrap();
        let line = src.lines().nth(7).unwrap();
        let call = r.symbol_at(7, line.find("atom_to_binary").unwrap()).unwrap();
        assert_eq!(r.symbols[call].def, r.token_at(2, 13).unwrap());
        // and `name` is the server's, not the extern block's
        assert!(r.member("Cart", "name").is_some());
    }

    #[test]
    fn recursive_types() {
        let src = "module M {\n    export type Tree<T> = (#node, Tree<T>, T, Tree<T>) | #leaf;\n    export function size(t: Tree<int>): int {\n        return match (t) {\n            #le\n        };\n    }\n}\n";
        let tdp = TextDocumentPositionParams {
            text_document: TextDocumentIdentifier { uri: "file:///M.potion".parse().unwrap() },
            position: Position::new(4, 15),
        };
        let labels: Vec<String> = match_case_completions(src, None, &tdp).unwrap().into_iter().map(|i| i.label).collect();
        assert_eq!(labels, ["(#node, _, _, _)", "#leaf"]);
        // the hover names the type, then what it stands for
        let src = src.replace("#le\n", "#leaf -> 0,\n            (#node, l, _, r) -> size(l) + size(r),\n");
        let h = hover(&Docs::new(), None, &src, 2, 25).unwrap();
        let HoverContents::Markup(m) = h.contents else { panic!() };
        assert!(m.value.contains("t: M.Tree<int>"), "{}", m.value);
        assert!(m.value.contains("is `(#node, M.Tree<int>, int, M.Tree<int>) | #leaf`"), "{}", m.value);
    }

    #[test]
    fn struct_members_outline_and_hover() {
        let src = "struct User(name: string, age: int = 0) {\n    export function older(user: User): User {\n        return {...user, age: user.age + 1};\n    }\n}\nmodule M {\n    struct Tally(count: int);\n    export function f(u: User): int {\n        let ada = User(\"Ada\").older();\n        return u.older().age + ada.age;\n    }\n}\n";
        let r = resolve_typed(None, src).unwrap();
        let age = r.structs["User"].fields[1].1;
        let older = r.structs["User"].functions[0].1;
        let at = |l: usize, c: usize| r.symbol_at(l, c);
        // `{...user, age:`, `user.age`, `User("Ada").older()`, `ada.age`
        assert_eq!(at(2, 25), Some(age));
        assert_eq!(at(2, 35), Some(age));
        assert_eq!(at(8, 30), Some(older));
        assert_eq!(at(9, 17), Some(older));
        assert_eq!(at(9, 35), Some(age));
        let outline = document_symbols(src);
        assert_eq!(outline[0].name, "User");
        assert_eq!(outline[0].detail.as_deref(), Some("(name: string, age: int = 0)"));
        let names: Vec<_> = outline[0].children.as_ref().unwrap().iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["name", "age", "older"]);
        assert_eq!(outline[1].children.as_ref().unwrap()[0].name, "Tally");
        assert_eq!(hover_text(src, 9, 35).as_deref(), Some("User.age: int = 0"));
        assert_eq!(hover_text(src, 8, 19).as_deref(), Some("struct User(name: string, age: int = 0)"));
        assert_eq!(hover_text(src, 8, 30).as_deref(), Some("export function older(user: User): User"));
    }

    #[test]
    fn structs_of_other_files() {
        let dir = std::env::temp_dir().join(format!("potion-lsp-structs-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let user = "struct User(name: string, age: int = 0) {\n    export function older(user: User): User {\n        return {...user, age: user.age + 1};\n    }\n}\n";
        let app = "module App {\n    export function f(u: User): int {\n        let ada = User(\"Ada\", age: 36);\n        return u.older().age + ada.age;\n    }\n}\n";
        std::fs::write(dir.join("User.potion"), user).unwrap();
        std::fs::write(dir.join("App.potion"), app).unwrap();
        let path = dir.join("App.potion");
        let r = analyze(Some(&path), app).unwrap();
        let key = |l: usize, c: usize| r.remote_at(l, c).cloned();
        let member = |m: &str| Some(("User".to_string(), Some(m.to_string())));
        // `User(`, `age: 36`, `u.older()`, `.age` on its result, `ada.age`
        assert_eq!(key(2, 18), Some(("User".to_string(), None)));
        assert_eq!(key(2, 31), member("age"));
        assert_eq!(key(3, 17), member("older"));
        assert_eq!(key(3, 25), member("age"));
        assert_eq!(key(3, 35), member("age"));
        // The declaring file names the same field.
        let ur = analyze(Some(&dir.join("User.potion")), user).unwrap();
        assert_eq!(ur.project_key_at(0, 26), member("age"));
        assert_eq!(ur.project_occurrences(&member("age").unwrap()).len(), 3);
        let (target, _, tr, sym) = remote_target(&Docs::new(), Some(&path), app, 3, 25).unwrap();
        assert_eq!(target.file_name().unwrap(), "User.potion");
        assert_eq!(tr.symbols[sym].name, "age");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn servers_and_supervisors() {
        let src = "server Counter(count: int = 0) {\n    export call get(state: Counter): int {\n        return state.count;\n    }\n    export cast add(state: Counter, n: int): Counter {\n        return {...state, count: state.count + n};\n    }\n}\nsupervisor Pay {\n    Counter() as Ledger;\n}\nsupervisor App(strategy: #one_for_one) {\n    Counter(count: 100) as Clicks;\n    Pay();\n    Pay() as Eu;\n}\nmodule M {\n    export function f(c: server<Counter>): int {\n        App.Clicks.add(5);\n        let e = App.Eu.Ledger;\n        return c.get() + e.get() + App.Ledger.get();\n    }\n}\n";
        let r = resolve_typed(None, src).unwrap();
        let at = |l: usize, c: usize| r.symbol_at(l, c);
        let counter = &r.structs["Counter"];
        let (count, get, add) = (counter.fields[0].1, counter.functions[0].1, counter.functions[1].1);
        let app = &r.structs["App"];
        let ledger = r.structs["Pay"].fields[0].1;
        // `count: 100`, `App.Clicks.add`, `App.Eu.Ledger`, `c.get()`, `e.get()`, `App.Ledger.get()`
        assert_eq!(at(12, 14), Some(count));
        assert_eq!(at(18, 12), Some(app.fields[0].1));
        assert_eq!(at(18, 19), Some(add));
        assert_eq!(at(19, 20), Some(app.fields[2].1));
        assert_eq!(at(19, 23), Some(ledger));
        assert_eq!(at(20, 17), Some(get));
        assert_eq!(at(20, 27), Some(get));
        assert_eq!(at(20, 41), Some(ledger));
        assert_eq!(at(20, 48), Some(get));
        assert_eq!(hover_text(src, 18, 19).as_deref(), Some("export cast add(state: Counter, n: int): Counter"));
        assert_eq!(hover_text(src, 18, 12).as_deref(), Some("App.Clicks: server<Counter>"));
        assert_eq!(hover_text(src, 18, 8).as_deref(), Some("supervisor App(strategy: #one_for_one)"));
        assert_eq!(hover_text(src, 12, 6).as_deref(), Some("server Counter(count: int = 0)"));
        let labels: Vec<String> = struct_members(src, "App", false, false).unwrap().into_iter().map(|c| c.label).collect();
        assert_eq!(labels, ["Clicks", "Ledger", "Eu", "start"]);
        let keyed = "server Cart(user_id: int, limit: int = 10) {\n    export call owner(state: Cart): int {\n        return state.user_id;\n    }\n}\nsupervisor App {\n    manual Cart(user_id: _, limit: 3);\n}\nmodule M {\n    export function f(): int {\n        return App.Cart(42).owner();\n    }\n}\n";
        let r = resolve_typed(None, keyed).unwrap();
        let entry = r.structs["App"].fields[0].1;
        assert_eq!(r.child_of(entry).unwrap().keys, ["user_id"]);
        // `user_id: _` names the field; `App.Cart(42).owner()`
        assert_eq!(r.symbol_at(6, 17), Some(r.structs["Cart"].fields[0].1));
        assert_eq!(r.symbol_at(10, 20), Some(entry));
        assert_eq!(r.symbol_at(10, 30), Some(r.structs["Cart"].functions[0].1));
        assert_eq!(hover_text(keyed, 10, 20).as_deref(), Some("App.Cart: manual server<Cart> by user_id"));
        // `Topic<K, M>() as Chat;` and a sibling given it.
        let topic = "server Board(chat: Topic<string, int>) {\n    export cast post(state: Board): Board {\n        state.chat.publish(\"a\", 1);\n        return state;\n    }\n}\nsupervisor App {\n    Topic<string, int>() as Chat;\n    Board(chat: Chat);\n}\n";
        let r = resolve_typed(None, topic).unwrap();
        let chat = r.structs["App"].fields[0].1;
        assert_eq!(r.child_of(chat).unwrap().ty, "Topic");
        assert_eq!(r.symbol_at(8, 16), Some(chat));
        assert_eq!(hover_text(topic, 8, 16).as_deref(), Some("App.Chat: Topic<string, int>"));
        let outline = document_symbols(topic);
        let app = outline.iter().find(|s| s.name == "App").unwrap();
        assert_eq!(app.children.as_ref().unwrap()[0].detail.as_deref(), Some("Topic<string, int>"));
        let defaults = "module M {\n    export type R<T, E = string> = (#ok, T) | (#error, E);\n    export type P<A, B = A> = (A, B);\n    export function f(r: R<int>): P<int> {\n        return (1, 2);\n    }\n}\n";
        let r = resolve::resolve(defaults).unwrap();
        // `B = A` uses the `A` before it; `E` is one parameter, `string` none.
        assert_eq!(r.symbol_at(2, 25), r.symbol_at(2, 18));
        assert_eq!(r.symbol_at(1, 26), None);
        assert!(r.symbol_at(1, 21).is_some());
        assert_eq!(hover_text(defaults, 3, 25).as_deref(), Some("export type R<T, E = string> = (#ok, T) | (#error, E)"));
    }

    #[test]
    fn hover_shows_types() {
        let src = "module M {\n    type R = (#ok, int) | (#error, string);\n    export function f(r: R, (w, h): (int, float)): int {\n        let x = w + 1;\n        let n = match (r) {\n            (#ok, v) -> v,\n            (#error, msg) -> 0,\n        };\n        let [first, ...rest] = [1, 2];\n        return x + n + first + g(h);\n    }\n    function g(y: float): int {\n        return 1;\n    }\n}\n";
        // a `let`, at its definition and at a use
        assert_eq!(hover_text(src, 3, 13).as_deref(), Some("x: int"));
        assert_eq!(hover_text(src, 9, 16).as_deref(), Some("x: int"));
        // parameters, also from a pattern parameter
        assert_eq!(hover_text(src, 2, 22).as_deref(), Some("r: Result<int, string>"));
        assert_eq!(hover_text(src, 2, 33).as_deref(), Some("h: float"));
        // match arm bindings are narrowed
        assert_eq!(hover_text(src, 5, 19).as_deref(), Some("v: int"));
        assert_eq!(hover_text(src, 6, 22).as_deref(), Some("msg: string"));
        // list pattern
        assert_eq!(hover_text(src, 8, 25).as_deref(), Some("rest: list<int>"));
        // a function and a type
        assert_eq!(hover_text(src, 9, 31).as_deref(), Some("function g(y: float): int"));
        assert_eq!(hover_text(src, 1, 9).as_deref(), Some("type R = (#ok, int) | (#error, string)"));
    }

    /// `server Cache<K, V>(...)`, `Cache<int, string>() as Names;`.
    #[test]
    fn generic_servers() {
        let src = "server Cache<K, V = int>(items: map<K, V> = {}) {\n    export call get(state: Cache<K, V>, key: K): Option<V> -> Map.get(state.items, key);\n    export call take(state: Cache<K, V>, caller: Caller<V>, key: K): Cache<K, V> -> state;\n    export call size(state: Cache<K, V>): (int, Cache<K, V>) -> (1, state);\n    export cast put(state: Cache<K, V>, key: K, value: V): Cache<K, V> -> state;\n}\nsupervisor App {\n    Cache<int, string>() as Names;\n    Cache<string>(items: _) as Keyed;\n}\nmodule M {\n    export function f(): Option<string> {\n        App.Names.put(1, \"a\");\n        const other = Cache.start<int, string>();\n        return other.get(1);\n    }\n}\n";
        let hover = |line: usize, word: &str| {
            let col = src.lines().nth(line).unwrap().find(word).unwrap() + 1;
            hover_text(src, line, col).unwrap_or_default()
        };
        assert_eq!(hover(12, "put"), "export cast put(state: Cache<K, V>, key: K, value: V): Cache<K, V>");
        assert_eq!(hover(12, "Names"), "App.Names: server<Cache<int, string>>");
        assert_eq!(hover(13, "other"), "other: server<Cache<int, string>>");
        assert_eq!(hover(14, "get"), "export call get(state: Cache<K, V>, key: K): Option<V>");
        let shown = |dot| struct_members(src, "Cache", dot, false).unwrap().into_iter().map(|i| (i.label, i.detail.unwrap_or_default())).collect::<Vec<_>>();
        let own = |l: &str, d: &str| (l.to_string(), d.to_string());
        assert_eq!(shown(true), [own("get", "call (key: K): Option<V>"), own("take", "call (key: K): V"), own("size", "call (): int"), own("put", "cast (key: K, value: V)")]);
        assert_eq!(shown(false)[0], own("start", "(items: map<K, V> = {}): server<Cache<K, V>>"));
        let entries = struct_members(src, "App", false, false).unwrap();
        assert_eq!(entries[0].detail.as_deref(), Some("server<Cache<int, string>>"));
        assert_eq!(entries[1].detail.as_deref(), Some("server<Cache<string>> by items"));
    }

    #[test]
    fn hover_with() {
        let src = "struct Counter(count: int = 0) {\n    export function add(c: Counter, by: int): Counter -> {...c, count: c.count + by};\n}\nmodule M {\n    function twice(n: int, by: int): int -> n * by;\n    export function f(xs: list<int>): list<int> {\n        const g = Counter.add.with(15);\n        return List.map(xs, twice.with(g(Counter()).count));\n    }\n}\n";
        let hover = |l, c| hover_text(src, l, c).unwrap_or_default();
        assert_eq!(hover(6, 15), "g: Fn<Counter, Counter>");
        assert_eq!(hover(6, 28), "export function add(c: Counter, by: int): Counter");
        assert_eq!(hover(7, 30), "function twice(n: int, by: int): int");
        for (l, c) in [(6, 32), (7, 36)] {
            assert!(hover(l, c).starts_with("export inline function with<T, ...A, R>("), "{}", hover(l, c));
        }
    }

    #[test]
    fn hover_generics() {
        let src = "module M {\n    type Pair<T> = (T, T);\n    export function twice<T>(x: T): Pair<T> {\n        return (x, x);\n    }\n    export function f(): int {\n        let p = twice(1);\n        return 1;\n    }\n}\n";
        assert_eq!(hover_text(src, 1, 9).as_deref(), Some("type Pair<T> = (T, T)"));
        assert_eq!(hover_text(src, 6, 17).as_deref(), Some("export function twice<T>(x: T): Pair<T>"));
        assert_eq!(hover_text(src, 2, 29).as_deref(), Some("x: T"));
        assert_eq!(hover_text(src, 2, 33).as_deref(), Some("type parameter T"));
    }

    #[test]
    fn named_patterns() {
        let src = "module M {\n    /// A circle.\n    export pattern Circle(r: float) -> (#circle, r);\n    pattern Rect(w: float, h: float) -> (#rect, w, h);\n    export type Shape = Circle(float) | Rect(float, float);\n    export function area(s: Shape): float -> match (s) {\n        Circle(r) -> r,\n        Rect(w, h) -> w * h,\n    };\n    export function all(xs: list<float>): list<Shape> -> List.map(xs, Circle);\n    export function twice(Ok(n): Ok(int)): Result<int, string> -> Ok(n * 2);\n    export function size(s: Shapes.Circle(float)): Shape -> match (s) {\n        Shapes.Circle(r) -> Circle(r),\n    };\n    export function wrap(xs: list<int>): list<Result<int, string>> {\n        const pattern = 2;\n        return List.map(xs, Ok);\n    }\n}\n";
        let r = resolve::resolve(src).unwrap();
        let at = |line0: usize, word: &str, nth: usize| {
            let line = src.lines().nth(line0).unwrap();
            let col = line.match_indices(word).nth(nth).unwrap().0;
            r.token_at(line0, col).unwrap()
        };
        let circle = r.refs[&at(2, "Circle", 0)];
        assert_eq!(r.symbols[circle].kind, resolve::SymKind::Pattern);
        // the type, the match arm, the function value and a value
        for (line0, nth) in [(4, 0), (6, 0), (9, 0), (12, 1)] {
            assert_eq!(r.refs.get(&at(line0, "Circle", nth)), Some(&circle), "line {line0}");
        }
        assert_eq!(r.refs.get(&at(7, "Rect", 0)), Some(&r.refs[&at(3, "Rect", 0)]));
        // the shape's names are the parameters
        assert_eq!(r.refs.get(&at(2, "r)", 0)), Some(&r.refs[&at(2, "r:", 0)]));
        // Core's `Ok`: in a parameter pattern, a type, a value and as a function value
        let core_ok = Some(&("Core".to_string(), "Ok".to_string()));
        for (line0, nth) in [(10, 0), (10, 1), (10, 2), (16, 0)] {
            assert_eq!(r.lib_calls.get(&at(line0, "Ok", nth)), core_ok, "line {line0}");
        }
        // another module's, in a type and a pattern
        let shapes = Some(&("Shapes".to_string(), Some("Circle".to_string())));
        assert_eq!(r.remote.get(&at(11, "Circle", 0)), shapes);
        assert_eq!(r.remote.get(&at(12, "Circle", 0)), shapes);
        // `pattern` is a word only before a name
        assert!(!r.symbols.iter().any(|s| s.kind == resolve::SymKind::Pattern && s.name == "pattern"));
        // hover and outline
        assert_eq!(hover_text(src, 2, 21).as_deref(), Some("export pattern Circle(r: float) -> (#circle, r)"));
        assert_eq!(hover_text(src, 9, 70).as_deref(), Some("export pattern Circle(r: float) -> (#circle, r)"));
        assert_eq!(hover_text(src, 3, 13).as_deref(), Some("pattern Rect(w: float, h: float) -> (#rect, w, h)"));
        assert_eq!(hover_text(src, 2, 26).as_deref(), Some("r: float"));
        assert_eq!(hover_text(src, 4, 18).as_deref(), Some("export type Shape = Circle(float) | Rect(float, float)"));
        let outline = document_symbols(src);
        let kids = outline[0].children.as_ref().unwrap();
        assert_eq!((kids[0].name.as_str(), kids[0].kind, kids[0].detail.as_deref()), ("Circle", SymbolKind::CONSTRUCTOR, Some("export (r: float) -> (#circle, r)")));
        // completion: the patterns by name, Core's too
        let items = completions(src);
        assert!(items.iter().any(|i| i.label == "Rect" && i.detail.as_deref() == Some("pattern (w: float, h: float) -> (#rect, w, h)")));
        assert!(items.iter().any(|i| i.label == "Ok" && i.kind == Some(CompletionItemKind::CONSTRUCTOR)));
        // the cases of a match: patterns for the shapes they name
        let cases = |src: &str, line0: u32, col: u32| -> Vec<String> {
            let tdp = TextDocumentPositionParams {
                text_document: TextDocumentIdentifier { uri: "file:///M.potion".parse().unwrap() },
                position: Position::new(line0, col),
            };
            match_case_completions(src, None, &tdp).unwrap().into_iter().map(|i| i.label).collect()
        };
        let head = "module M {\n    pattern Circle(r: float) -> (#circle, r);\n    pattern Rect(w: float, h: float) -> (#rect, w, h);\n";
        let m = format!("{head}    export function f(x: Result<int, string>): int -> match (x) {{\n        \n    }};\n}}\n");
        assert_eq!(cases(&m, 4, 8), ["Error(_)", "Ok(_)"]);
        let m = format!("{head}    export function f(x: Result<void, string>): int -> match (x) {{\n        \n    }};\n}}\n");
        assert_eq!(cases(&m, 4, 8), ["Error(_)", "Ok()"]);
        let m = format!("{head}    export function g(s: Circle(float) | Rect(float, float)): int -> match (s) {{\n        \n    }};\n}}\n");
        assert_eq!(cases(&m, 4, 8), ["Circle(_)", "Rect(_, _)"]);
    }

    #[test]
    fn hover_exported_and_lib_types() {
        let src = "module M {\n    export type Price = int;\n    export function f(p: Price, o: Option<int>): Result<int, string> {\n        return (#ok, p);\n    }\n}\n";
        assert_eq!(hover_text(src, 1, 17).as_deref(), Some("export type Price = int"));
        assert_eq!(hover_text(src, 2, 26).as_deref(), Some("export type Price = int"));
        assert_eq!(hover_text(src, 2, 35).as_deref(), Some("export type Option<T> = Ok(T) | #none"));
        let full = |line0, col| match hover(&Docs::new(), None, src, line0, col).unwrap().contents {
            HoverContents::Markup(m) => m.value,
            _ => String::new(),
        };
        assert_eq!(full(2, 37), "```potion\nexport type Option<T> = Ok(T) | #none\n```\n\nA value, or nothing. `Ok` rather than a `Some`, so that `?` works on it.");
        let n = "module M {\n    export function f(n: int, xs: list<float>): int {\n        return n;\n    }\n}\n";
        let full_n = |line0, col| match hover(&Docs::new(), None, n, line0, col).unwrap().contents {
            HoverContents::Markup(m) => m.value,
            _ => String::new(),
        };
        assert_eq!(full_n(1, 26), "```potion\nexport native type int\n```\n\nIntegers of any size (Erlang integers).");
        assert!(full_n(1, 36).starts_with("```potion\nexport native type list<T>: Iterable<T>\n```\n\nA list"));
        assert_eq!(hover_text(src, 2, 50).as_deref(), Some("export type Result<T, E> = Ok(T) | Error(E)"));
    }

    #[test]
    fn fn_types() {
        let src = "module M {\n    function f(g: Fn<int, int>, h: Fn<string>, k: Fn<..., int, string>): int -> g(1);\n    function d(): Fn<int, int> -> x -> x * 2;\n}\n";
        let at = |line0: usize, needle: &str, nth: usize| src.lines().nth(line0).unwrap().match_indices(needle).nth(nth).unwrap().0 as u32 + 1;
        // one `Fn` for any number of parameters
        let full = |line0: usize, col: u32| match hover(&Docs::new(), None, src, line0, col as usize).unwrap().contents {
            HoverContents::Markup(m) => m.value,
            _ => String::new(),
        };
        let g = full(1, at(1, "Fn<", 0));
        assert!(g.starts_with("```potion\nexport type Fn<...In, Out> = (...In) -> Out\n```\n\nA function"), "{g}");
        assert_eq!(hover_text(src, 1, at(1, "Fn<", 1) as usize).as_deref(), Some("export type Fn<...In, Out> = (...In) -> Out"));
        assert_eq!(hover_text(src, 1, at(1, "Fn<", 2) as usize).as_deref(), Some("export type Fn<...In, Out> = (...In) -> Out"));
        // a bare lambda's parameter
        assert_eq!(hover_text(src, 2, at(2, "x ->", 0) as usize).as_deref(), Some("x: int"));
    }

    #[test]
    fn any_number_of_arguments() {
        let src = "module M {\n    type Task<...In> = Fn<...In, void>;\n    inline function call<...A, R>(f: Fn<...A, R>, ...args: A): R -> f(...args);\n    function add(a: int, b: int): int -> a + b;\n    export function f(t: Task<int, int>): int -> call(add, 1, 2);\n}\n";
        let at = |line0: usize, needle: &str, nth: usize| src.lines().nth(line0).unwrap().match_indices(needle).nth(nth).unwrap().0 + 1;
        let hover = |l: usize, needle: &str, nth: usize| hover_text(src, l, at(l, needle, nth)).unwrap_or_default();
        assert_eq!(hover(2, "args", 0), "args: ...A");
        assert_eq!(hover(2, "args", 1), "args: ...A");
        assert_eq!(hover(2, "A,", 0), "type parameter A");
        assert_eq!(hover(2, "A)", 0), "type parameter A");
        assert_eq!(hover(4, "Task", 0), "type Task<...In> = Fn<...In, void>");
        assert_eq!(hover(4, "call", 0), "inline function call<...A, R>(f: Fn<...A, R>, ...args: A): R");
        let r = resolve::resolve(src).unwrap();
        let (l, a) = (2, |n: usize| at(2, "args", n));
        assert!(r.symbol_at(l, a(0)).is_some());
        assert_eq!(r.symbol_at(l, a(0)), r.symbol_at(l, a(1)));
    }

    #[test]
    fn fields_of_structs() {
        let src = "interface Table for T {\n    function a(v: T): list<string> -> [f in fields<T>() -> Show.it<f.type>(f.name, f.type, f.of(v))];\n}\n";
        assert!(diagnostics(src).is_empty(), "{:?}", diagnostics(src));
        let line = src.lines().nth(1).unwrap();
        let at = |needle: &str, off: usize| hover_text(src, 1, line.find(needle).unwrap() + off);
        assert_eq!(at("[f in", 1).as_deref(), Some("f: Field<T>"));
        assert_eq!(at("f.name", 0).as_deref(), Some("f: Field<T>"));
        assert_eq!(at("f.name", 2).as_deref(), Some("name: string"));
        assert_eq!(at("f.type>", 2).as_deref(), Some("type: FieldType<T>"));
        assert_eq!(at("f.type,", 2).as_deref(), Some("type: FieldType<T>"));
        assert_eq!(at("f.of", 2).as_deref(), Some("of(value: T): the field's type"));
        assert_eq!(at("fields", 1).as_deref(), Some("fields<T>(): list<Field<T>>"));
        // their documentation and definition are in lib/Core/Field.potion
        assert!(hover_text_full(src, 1, line.find("f.type,").unwrap() + 2).contains("`f.type` is its type: in `<...>` the type itself"));
        assert!(hover_text_full(src, 1, line.find("f.of").unwrap() + 2).contains("The field's value in `value`"));
        for (needle, declared) in [("f.name", "native struct Field(name: string"), ("f.type,", "type: unknown)"), ("f.of", "export function of(value: unknown): unknown;")] {
            let (path, text, r, sym) = remote_target(&Docs::new(), None, src, 1, line.find(needle).unwrap() + 2).unwrap();
            assert!(path.ends_with("Field.potion"));
            let at = text.lines().nth(r.tokens[r.symbols[sym].def].line - 1).unwrap();
            assert!(at.contains(declared), "{at}");
        }
        // while typing `f.`
        let src = "interface Table for T {\n    function a(): list<string> -> [f in fields<T>() -> f.];\n}\n";
        let col = src.lines().nth(1).unwrap().find("f.]").unwrap() + 2;
        let tdp = TextDocumentPositionParams {
            text_document: lsp_types::TextDocumentIdentifier { uri: "file:///x/Table.potion".parse().unwrap() },
            position: Position::new(1, col as u32),
        };
        let labels: Vec<String> = dot_completions(src, None, &tdp).unwrap().into_iter().map(|i| i.label).collect();
        assert_eq!(labels, ["name", "type", "of"]);
    }

    #[test]
    fn hover_native_functions() {
        let src = "module M {\n    function f(p: pid<int>): void receives int {\n        send(p, 1);\n        send(self(), 2);\n    }\n}\n";
        assert_eq!(hover_text(src, 2, 9).as_deref(), Some("export native function send<int>(to: pid<int>, message: int): void"));
        assert!(hover_text(src, 3, 16).unwrap().starts_with("self(): pid<int>"));
        // the module's own `send` wins
        let own = "module M {\n    function send(x: int): int {\n        return send(x);\n    }\n}\n";
        assert_eq!(hover_text(own, 2, 17).as_deref(), Some("function send(x: int): int"));
    }

    #[test]
    fn outline_type_declarations() {
        let syms = document_symbols("module M {\n    type R = (#ok, int) | #none;\n    function f(): R {\n        return #none;\n    }\n}\n");
        let c = syms[0].children.as_ref().unwrap();
        assert_eq!((c[0].name.as_str(), c[0].detail.as_deref()), ("R", Some("(#ok, int) | #none")));
        assert_eq!(c[1].name, "f");
    }

    #[test]
    fn outline_extern_function_alias() {
        let syms = document_symbols("extern elixir module Jason {\n    export function encode! as encode(x: atom): string;\n}\n");
        let f = &syms[0].children.as_ref().unwrap()[0];
        assert_eq!(f.name, "encode");
        assert_eq!(f.detail.as_deref(), Some("export encode! (x: atom): string"));
    }

    #[test]
    fn outline_extern_signatures() {
        let src = "extern module lists {\n    unchecked function f(xs: list<list<int>>): list<int>;\n}\n";
        let syms = document_symbols(src);
        assert_eq!(syms[0].detail.as_deref(), Some("extern"));
        let f = &syms[0].children.as_ref().unwrap()[0];
        assert_eq!(f.detail.as_deref(), Some("unchecked (xs: list<list<int>>): list<int>"));
    }

    /// The formatter must not change what the compiler's lexer sees.
    #[test]
    fn formatting_preserves_compiler_tokens() {
        let mut inputs: Vec<String> = ["../../examples/Pipes.potion", "../../examples/Math.potion", "../../examples/Interop.potion"]
            .iter()
            .map(|p| std::fs::read_to_string(p).unwrap())
            .collect();
        inputs.push("module M{function f(a:int):int{let x=-a*(2+3)-g(a,-1);if(!b&&x>=1){x+=1;x++;return x;}\nelse if(x<0){return -x;}else{for(let i=0;i<3;i--){x-=-1;}return 0;}}}".into());
        inputs.push("// c\nmodule M { // x\n\n\n function f(): float { return 1.5e-3*2.0; } // y\n}".into());
        for src in inputs {
            let toks = |s: &str| potion::lexer::lex(s).unwrap().into_iter().map(|t| t.tok).collect::<Vec<_>>();
            let out = potion_fmt::format(&src).unwrap();
            assert_eq!(toks(&src), toks(&out), "{out}");
        }
    }

    #[test]
    fn utf16_ranges() {
        let r = span_range("// éñ\nlet éx = 1;", 2, 5);
        assert_eq!(r.start, Position::new(1, 4));
        assert_eq!(r.end, Position::new(1, 6));
    }
}

#[cfg(test)]
mod cross_module_tests {
    use super::*;

    #[test]
    fn unknown_module_and_cross_file_check() {
        let shapes = Path::new("../../examples/Shapes.potion");
        let text = std::fs::read_to_string(shapes).unwrap();
        assert!(diagnostics_for(Some(shapes), &text).is_empty());
        let bad = "module Shapes {\n    export function f(): int {\n        return Nope.x(1);\n    }\n}\n";
        let d = diagnostics_for(Some(shapes), bad);
        assert!(d[0].message.contains("unknown module `Nope`"), "{}", d[0].message);
        assert_eq!(d[0].range.start.line, 2);
    }

    #[test]
    fn unused_function_warning_on_its_name() {
        let src = "module M {\n    export function f(): int { return 1; }\n    pure function helper(): int64 { return 2; }\n}\n";
        let d = diagnostics(src);
        assert_eq!(d.len(), 1, "{d:?}");
        assert_eq!(d[0].severity, Some(DiagnosticSeverity::WARNING));
        assert!(d[0].message.contains("never used"), "{}", d[0].message);
        assert_eq!(d[0].range.start, Position::new(2, 18));
        assert_eq!(d[0].range.end, Position::new(2, 24));
    }

    #[test]
    fn for_patterns() {
        let src = "module M {\n    function f(xs: list<int>): int {\n        let m = {for (k, v) in {\"a\": 1} => [k]: v};\n        for n in xs, i in 1..n if i > 1 {\n            f([i]);\n        }\n        let n = [for n in xs => n];\n        return n;\n    }\n}\n";
        let r = resolve::resolve(src).unwrap();
        // `[k]: v` are the pattern's names
        assert_eq!(r.symbol_at(2, 44), r.symbol_at(2, 22));
        assert_eq!(r.symbol_at(2, 48), r.symbol_at(2, 25));
        // `1..n`: the earlier source; `i > 1` and the body see `i`
        assert_eq!(r.symbol_at(3, 29), r.symbol_at(3, 12));
        assert_eq!(r.symbol_at(3, 34), r.symbol_at(3, 21));
        assert_eq!(r.symbol_at(4, 15), r.symbol_at(3, 21));
        // after the comprehension, `n` is the `let`
        assert_eq!(r.symbol_at(7, 15), r.symbol_at(6, 12));
        assert_ne!(r.symbol_at(6, 32), r.symbol_at(6, 12));
    }

    #[test]
    fn const_labels_assignment() {
        let src = "module M {\n    function f(xs: list<int>): int {\n        const tax = 2;\n        let sum = 0;\n        outer: for x in xs {\n            sum = sum + x + tax;\n            break outer;\n        }\n        let g = () => sum as const;\n        return sum;\n    }\n}\n";
        let r = resolve::resolve(src).unwrap();
        let tax = r.symbol_at(2, 15);
        assert!(tax.is_some());
        assert_eq!(r.symbol_at(5, 30), tax);
        // the assignment and its value name the `let`
        assert_eq!(r.symbol_at(5, 13), r.symbol_at(3, 13));
        assert_eq!(r.symbol_at(5, 19), r.symbol_at(3, 13));
        assert_eq!(r.symbol_at(8, 23), r.symbol_at(3, 13));
        // `break outer;`
        let label = r.symbol_at(4, 9).unwrap();
        assert_eq!(r.symbols[label].kind, resolve::SymKind::Label);
        assert_eq!(r.symbol_at(6, 20), Some(label));
    }

    #[test]
    fn while_loops() {
        let src = "module M {\n    function f(xs: list<int>): int {\n        let rest = xs;\n        search: while let [x, ...more] = rest {\n            rest = more;\n            if x > 1 {\n                break search;\n            }\n        }\n        let g = () => rest;\n        return 0;\n    }\n}\n";
        let r = resolve::resolve(src).unwrap();
        // the pattern's names in the body
        assert_eq!(r.symbol_at(4, 20), r.symbol_at(3, 34));
        assert_eq!(r.symbol_at(5, 16), r.symbol_at(3, 27));
        // after the loop, `rest` is the `let`
        assert_eq!(r.symbol_at(9, 23), r.symbol_at(2, 13));
        let label = r.symbol_at(3, 10).unwrap();
        assert_eq!(r.symbols[label].kind, resolve::SymKind::Label);
        assert_eq!(r.symbol_at(6, 24), Some(label));
    }

    #[test]
    fn generic_parameter_types() {
        // `ExitReason` after the `,` of `Result<int, ...>` is a type, not a parameter.
        let src = "module M {\n    function f(r: Result<int, ExitReason>, n: map<string, (int, int)>, k: int): int {\n        return k;\n    }\n}\n";
        let r = resolve::resolve(src).unwrap();
        assert_eq!(r.symbol_at(1, 31), None);
        assert_eq!(r.symbols.iter().filter(|s| s.kind == resolve::SymKind::Parameter).map(|s| s.name.as_str()).collect::<Vec<_>>(), ["r", "n", "k"]);
        assert_eq!(r.symbol_at(2, 16), r.symbol_at(1, 72));
    }

    #[test]
    fn bytes_patterns() {
        let src = "module M {\n    function f(d: bytes): int {\n        let bytes[u8(n), bytes(body, n), ...rest] = d else {\n            return 0x0F;\n        };\n        return n;\n    }\n}\n";
        let r = resolve::resolve(src).unwrap();
        let n = r.symbol_at(2, 21);
        assert!(n.is_some());
        // the size names the earlier segment; the body uses it too
        assert_eq!(r.symbol_at(2, 37), n);
        assert_eq!(r.symbol_at(5, 16), n);
        assert!(r.symbol_at(2, 31).is_some() && r.symbol_at(2, 46).is_some());
        // `u8` and `bytes` are segment kinds, not names
        assert_eq!(r.symbol_at(2, 18), None);
        assert_eq!(r.symbol_at(2, 13), None);
        // computed sizes: an earlier segment wins over an outer name; others
        // are the outer variables
        let src = "module M {\n    function f(d: bytes, p: bytes, m: map<atom, int>): int {\n        let bytes[u8(d), bytes(b, d - 1), bytes(_, Bytes.size(p)), bytes(c, m.n), ...r] = d else {\n            return 0;\n        };\n        return 1;\n    }\n}\n";
        let r = resolve::resolve(src).unwrap();
        let line = src.lines().nth(2).unwrap();
        let at = |needle: &str| r.symbol_at(2, line.find(needle).unwrap() + 1);
        assert_eq!(at("d - 1"), at("d),"));
        assert_ne!(at("d - 1"), r.symbol_at(1, 16));
        assert_eq!(at("p))"), r.symbol_at(1, 26));
        assert_eq!(at("m.n"), r.symbol_at(1, 36));
        assert_eq!(at("size(p"), None);
    }

    #[test]
    fn allowed_warnings() {
        let src = "module M {\n    @deprecated(\"use g\")\n    export function f(x: int): int {\n        @Allow.prefer_const\n        let y = x;\n        let z = y;\n        return z;\n    }\n    export function g(): int -> f(1);\n    @Allow.unused_use\n    export function h(): int -> 2;\n}\n";
        let d = diagnostics(src);
        let codes: Vec<(u32, String, bool)> = d.iter().map(|d| (d.range.start.line, match &d.code { Some(NumberOrString::String(s)) => s.clone(), _ => String::new() }, d.tags == Some(vec![DiagnosticTag::DEPRECATED]))).collect();
        assert_eq!(codes, [(5, "prefer_const".into(), false), (8, "deprecated".into(), true), (9, "unused_allow".into(), false)], "{d:?}");
        // The name stands for lib/Allow.potion's function, also at a statement.
        let path = std::fs::canonicalize("../../examples/Warnings.potion").unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(diagnostics_for(Some(&path), &text).is_empty());
        let uri = path_to_uri(&path).unwrap();
        let docs = Docs::from([(uri.to_string(), text.clone())]);
        let (l, line) = text.lines().enumerate().find(|(_, t)| t.trim() == "@Allow.prefer_const").unwrap();
        let shown = match hover(&docs, Some(&path), &text, l, line.find("prefer").unwrap() + 1).map(|h| h.contents) {
            Some(HoverContents::Markup(m)) => m.value,
            _ => String::new(),
        };
        assert!(shown.contains("A `let` that is never assigned again."), "{shown}");
        let tdp = TextDocumentPositionParams { text_document: TextDocumentIdentifier { uri }, position: Position::new(l as u32, line.len() as u32 - 3) };
        assert!(annotation_completions(&text, Some(&path), &tdp).unwrap().iter().any(|i| i.label == "Allow.prefer_const"));
    }

    #[test]
    fn only_unused_warnings_fade() {
        let src = "module M {\n    export function f(x: int): int {\n        spin: while (x > 0) {\n            const y = 1;\n        }\n        return x;\n    }\n}\n";
        let d = diagnostics(src);
        let faded: Vec<bool> = d.iter().map(|d| d.tags.is_some()).collect();
        assert!(d.iter().any(|d| d.message.starts_with("label `spin` is never used") && d.tags.is_some()), "{d:?}");
        assert!(d.iter().any(|d| d.message.starts_with("this loop may never end") && d.tags.is_none()), "{faded:?}");
    }

    #[test]
    fn values_in_strings() {
        let src = "module M {\n    function f(user: string, n: int): string {\n        let who = user;\n        return \"a \\${x} $5 ${who} ${g(\"}\", \"${n + 1}\")}!\";\n    }\n}\n";
        let r = resolve::resolve(src).unwrap();
        let line = src.lines().nth(3).unwrap();
        let at = |needle: &str| r.symbol_at(3, line.find(needle).unwrap());
        assert!(at("who}").is_some());
        assert_eq!(at("who}"), r.symbol_at(2, 12));
        assert_eq!(at("n + 1"), r.symbol_at(1, 29));
        // `x` after `\${` is text
        assert_eq!(at("x}"), None);
    }

    #[test]
    fn uri_roundtrip() {
        let p = Path::new("/tmp/a b/Éo.potion");
        let u = path_to_uri(p).unwrap();
        assert_eq!(uri_to_path(&u).unwrap(), p);
    }
}

/// A constant's hover: its type where none is written (from the type
/// checker), and its value where it is computed (`ALL = READ | WRITE`
/// shows `// 7`).
fn const_shown(shown: String, path: Option<&Path>, text: &str, r: &resolve::Resolved, sym: usize) -> String {
    let s = &r.symbols[sym];
    if s.kind != resolve::SymKind::Constant {
        return shown;
    }
    let (code, rest) = match shown.find('\n') {
        Some(at) => (&shown[..at], &shown[at..]),
        None => (shown.as_str(), ""),
    };
    let head = format!("const {}", s.name);
    let Some(at) = code.find(&head) else { return shown };
    let after = &code[at + head.len()..];
    let mut out = code.to_string();
    if after.starts_with(" =") {
        let (_, bindings) = potion::typecheck::with_binding_types(|| check(path, text));
        let at_tok = |k: usize| r.tokens.get(k).map(|t| (t.line, t.col + 1));
        let places = [s.def.checked_sub(1).and_then(at_tok), s.def.checked_sub(2).and_then(at_tok), at_tok(s.def)];
        if let Some(b) = bindings.iter().find(|b| b.name == s.name && places.contains(&Some((b.span.line, b.span.col)))) {
            out = format!("{}{head}: {}{after}", &code[..at], b.ty);
        }
    }
    if let Some(v) = const_value(r, sym, 0).filter(|_| computed(r, s.def)) {
        out.push_str(&format!(" // {v}"));
    }
    out + rest
}

/// Whether constant `def`'s value names other values (`READ | WRITE`).
fn computed(r: &resolve::Resolved, def: usize) -> bool {
    let txt = |k: usize| r.tokens.get(k).map(|t| t.text.as_str()).unwrap_or("");
    let mut k = def + 1;
    while k < r.tokens.len() && txt(k) != "=" {
        k += 1;
    }
    r.tokens[k + 1..].iter().take_while(|t| t.text != ";").any(|t| t.kind == potion_fmt::Kind::Word && resolve::is_const_name(&t.text))
}

#[derive(Clone, Copy)]
enum Num {
    Int(i128),
    Float(f64),
}

impl std::fmt::Display for Num {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Num::Int(n) => write!(f, "{n}"),
            Num::Float(x) if x.fract() == 0.0 && x.abs() < 1e16 => write!(f, "{x:.1}"),
            Num::Float(x) => write!(f, "{x}"),
        }
    }
}

/// The value of constant `sym` of this file when it is a number made of
/// numbers and other constants (`READ | WRITE`, `(int) (1.5 * MINUTE)`).
fn const_value(r: &resolve::Resolved, sym: usize, depth: usize) -> Option<Num> {
    if depth > 16 || r.symbols[sym].kind != resolve::SymKind::Constant {
        return None;
    }
    let def = r.symbols[sym].def;
    let txt = |k: usize| r.tokens.get(k).map(|t| t.text.as_str()).unwrap_or("");
    let float = txt(def + 1) == ":" && txt(def + 2) == "float";
    let mut k = def + 1;
    while k < r.tokens.len() && txt(k) != "=" {
        k += 1;
    }
    let start = k + 1;
    let mut end = start;
    let mut d = 0i32;
    while end < r.tokens.len() {
        match txt(end) {
            "(" | "[" | "{" => d += 1,
            ")" | "]" | "}" => d -= 1,
            ";" if d == 0 => break,
            _ => {}
        }
        end += 1;
    }
    let mut p = NumParser { r, at: start, end, depth };
    let v = p.binary(0)?;
    if p.at != end {
        return None;
    }
    Some(match v {
        Num::Int(n) if float => Num::Float(n as f64),
        v => v,
    })
}

struct NumParser<'a> {
    r: &'a resolve::Resolved,
    at: usize,
    end: usize,
    depth: usize,
}

impl NumParser<'_> {
    fn txt(&self, k: usize) -> &str {
        if k >= self.end {
            return "";
        }
        self.r.tokens.get(k).map(|t| t.text.as_str()).unwrap_or("")
    }

    /// The operator here, its precedence (as the compiler's) and its width.
    fn op(&self) -> Option<(&'static str, u8, usize)> {
        let adjacent = |a: usize| {
            let (x, y) = (&self.r.tokens[a], self.r.tokens.get(a + 1));
            y.is_some_and(|y| y.line == x.line && y.col == x.col + x.text.chars().count())
        };
        Some(match self.txt(self.at) {
            "|" => ("|", 6, 1),
            "^" => ("^", 7, 1),
            "&" => ("&", 8, 1),
            "<<" => ("<<", 9, 1),
            ">>" => (">>", 9, 1),
            "<" if self.txt(self.at + 1) == "<" && adjacent(self.at) => ("<<", 9, 2),
            ">" if self.txt(self.at + 1) == ">" && adjacent(self.at) => (">>", 9, 2),
            "+" => ("+", 10, 1),
            "-" => ("-", 10, 1),
            "*" => ("*", 11, 1),
            "/" => ("/", 11, 1),
            "%" => ("%", 11, 1),
            _ => return None,
        })
    }

    fn binary(&mut self, min: u8) -> Option<Num> {
        let mut lhs = self.unary()?;
        while let Some((op, prec, width)) = self.op() {
            if prec < min {
                break;
            }
            self.at += width;
            let rhs = self.binary(prec + 1)?;
            lhs = apply(op, lhs, rhs)?;
        }
        Some(lhs)
    }

    fn unary(&mut self) -> Option<Num> {
        match self.txt(self.at) {
            "-" => {
                self.at += 1;
                Some(match self.unary()? {
                    Num::Int(n) => Num::Int(-n),
                    Num::Float(x) => Num::Float(-x),
                })
            }
            "~" => {
                self.at += 1;
                match self.unary()? {
                    Num::Int(n) => Some(Num::Int(!n)),
                    Num::Float(_) => None,
                }
            }
            "(" if matches!(self.txt(self.at + 1), "int" | "int64" | "float") && self.txt(self.at + 2) == ")" => {
                let to = self.txt(self.at + 1).to_string();
                self.at += 3;
                let v = self.unary()?;
                Some(match (to.as_str(), v) {
                    ("float", Num::Int(n)) => Num::Float(n as f64),
                    ("float", v) => v,
                    (_, Num::Float(x)) => Num::Int(x.trunc() as i128),
                    (_, v) => v,
                })
            }
            "(" => {
                self.at += 1;
                let v = self.binary(0)?;
                if self.txt(self.at) != ")" {
                    return None;
                }
                self.at += 1;
                Some(v)
            }
            _ => {
                let k = self.at;
                let t = self.r.tokens.get(k).filter(|_| k < self.end)?;
                self.at += 1;
                if t.kind == potion_fmt::Kind::Number {
                    return number(&t.text);
                }
                let &sym = self.r.refs.get(&k)?;
                const_value(self.r, sym, self.depth + 1)
            }
        }
    }
}

fn number(s: &str) -> Option<Num> {
    let s = s.replace('_', "");
    let int = |digits: &str, radix: u32| i128::from_str_radix(digits, radix).ok().map(Num::Int);
    if let Some(b) = s.strip_prefix("0b") {
        return int(b, 2);
    }
    if let Some(x) = s.strip_prefix("0x") {
        return int(x, 16);
    }
    if let Some(o) = s.strip_prefix("0o") {
        return int(o, 8);
    }
    if s.contains(['.', 'e', 'E']) {
        return s.parse().ok().map(Num::Float);
    }
    int(&s, 10)
}

fn apply(op: &str, a: Num, b: Num) -> Option<Num> {
    use Num::*;
    Some(match (a, b) {
        (Int(x), Int(y)) => Int(match op {
            "|" => x | y,
            "^" => x ^ y,
            "&" => x & y,
            "<<" => x.checked_shl(u32::try_from(y).ok()?)?,
            ">>" => x.checked_shr(u32::try_from(y).ok()?)?,
            "+" => x.checked_add(y)?,
            "-" => x.checked_sub(y)?,
            "*" => x.checked_mul(y)?,
            "/" => x.checked_div(y)?,
            "%" => x.checked_rem(y)?,
            _ => return None,
        }),
        (x, y) => {
            let f = |n: Num| match n {
                Int(i) => i as f64,
                Float(v) => v,
            };
            let (x, y) = (f(x), f(y));
            Float(match op {
                "+" => x + y,
                "-" => x - y,
                "*" => x * y,
                "/" => x / y,
                _ => return None,
            })
        }
    })
}

/// A pure function with a function type in its signature (also inside a
/// struct, list, tuple or union) has no native code of its own: ordinary
/// code runs it on the BEAM, pure code in Rust. Its hover says so.
fn pure_fn_note(shown: String, path: Option<&Path>, decl: &str, r: &resolve::Resolved, sym: usize) -> String {
    if r.symbols[sym].kind != resolve::SymKind::Function {
        return shown;
    }
    let code = shown.lines().next().unwrap_or("");
    let head = code.split(['(', '<']).next().unwrap_or("");
    if !head.split_whitespace().any(|w| w == "pure") || !head.split_whitespace().any(|w| w == "function") {
        return shown;
    }
    let sig = &code[head.len()..];
    // `last<T>(...)`: Rust copies only for the types pure code calls it with
    let generic = sig.starts_with('<');
    if !generic && !holds_fn_text(sig, path, decl, r, &mut Vec::new()) {
        return shown;
    }
    let why = if generic {
        "It is generic"
    } else if names_fn_type(sig) {
        "A function type is in its signature"
    } else if names_stream(sig) {
        "A stream is in its signature"
    } else {
        "A value in its signature holds a function or a stream"
    };
    let note = format!("{why}, so it has no native code of its own: called from ordinary code (and from Erlang or Elixir) it runs on the BEAM, called from a pure function it runs in Rust.");
    format!("{shown}\n\n{note}")
}

/// Whether type text names a function type: `(int) -> int` or `Fn<int, int>`.
fn names_fn_type(ty: &str) -> bool {
    ty.contains(") ->") || ty.contains(")->") || ty.split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '<')).any(|w| w.starts_with("Fn<"))
}

/// Whether type text `ty` holds a function: `->`, `Fn<...>`, or a struct (of `decl`,
/// else of the project or lib) with such a field.
fn holds_fn_text(ty: &str, path: Option<&Path>, decl: &str, r: &resolve::Resolved, seen: &mut Vec<String>) -> bool {
    // (A stream holds functions too.)
    if names_fn_type(ty) || names_stream(ty) {
        return true;
    }
    for w in ty.split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '.')) {
        if !w.rsplit('.').next().unwrap_or(w).starts_with(|c: char| c.is_ascii_uppercase()) || seen.iter().any(|s| s == w) || seen.len() > 16 {
            continue;
        }
        seen.push(w.to_string());
        let short = w.rsplit('.').next().unwrap_or(w);
        let own = document_symbols(decl);
        let src;
        let syms = if find_struct(&own, short).is_some() {
            own
        } else {
            match struct_file(path, r, w) {
                Some((text, _)) => {
                    src = text;
                    document_symbols(&src)
                }
                None => continue,
            }
        };
        let Some(st) = find_struct(&syms, short) else { continue };
        let fields: Vec<String> = st.children.iter().flatten().filter(|c| c.kind == SymbolKind::FIELD).filter_map(|c| c.detail.clone()).collect();
        if fields.iter().any(|f| holds_fn_text(f, path, decl, r, seen)) {
            return true;
        }
    }
    false
}

/// Whether type text `ty` names `stream<...>` (not `my_stream<...>`).
fn names_stream(ty: &str) -> bool {
    ty.match_indices("stream<").any(|(at, _)| !ty[..at].ends_with(|c: char| c.is_alphanumeric() || c == '_' || c == '.'))
}

fn find_struct(syms: &[DocumentSymbol], name: &str) -> Option<DocumentSymbol> {
    syms.iter().find_map(|s| {
        if matches!(s.kind, SymbolKind::STRUCT | SymbolKind::CLASS) && s.name == name {
            return Some(s.clone());
        }
        find_struct(s.children.as_deref().unwrap_or_default(), name)
    })
}

/// What native code cannot do with a generic pure function's types (a call
/// with ever larger types, sorting `atom`s, comparing functions), as
/// `potion build` checks it: here within the file (the lib's and other
/// modules' functions are not followed).
fn generics_check(module: &potion::ast::Module) -> Result<(), potion::CompileError> {
    let has_generic_pure = module.functions.iter().any(|f| f.pure && !f.type_params.is_empty());
    if !has_generic_pure {
        return Ok(());
    }
    let walked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| potion::rustgen::check_generics(&[module])));
    match walked {
        Ok(Err((m, e))) if m == module.name => Err(e),
        _ => Ok(()),
    }
}
