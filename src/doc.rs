//! `potion doc`: HTML pages of a project's exported declarations and their
//! `///` documentation (Markdown), with a search box. The project's
//! README.md is the front page.

use crate::arity;
use crate::ast::{AnnotationTarget, Clauses, ConstDecl, Expr, ExprKind, Function, Handler, Module, Type, UnOp, Visibility};
use crate::error::Span;
use crate::lexer::Tok;
use crate::CompileOutput;
use std::path::Path;

/// One declaration's page.
#[derive(Debug, Clone)]
pub struct Page {
    /// The full name: `GeoTools.Area`.
    pub name: String,
    /// `module`, `struct`, `server`, `supervisor` or `interface`.
    pub kind: &'static str,
    /// `GeoTools.Area.html`.
    pub file: String,
    pub doc: Option<String>,
    /// How it is declared: `struct User(name: string, age: int)`; a
    /// supervisor's children too.
    pub head: String,
    pub items: Vec<Item>,
}

/// An exported function, `call`, `cast`, `type` or constant of a page.
#[derive(Debug, Clone)]
pub struct Item {
    pub name: String,
    /// `function`, `call`, `cast`, `type`, `pattern`, `sigil` or `constant`.
    pub kind: &'static str,
    /// The id of its place on the page.
    pub anchor: String,
    pub signature: String,
    pub doc: Option<String>,
}

/// The pages of the declarations of `outputs` that were compiled with
/// [`crate::Options::keep_ast`], by name.
pub fn pages(outputs: &[CompileOutput]) -> Vec<Page> {
    let mut pages: Vec<Page> = outputs
        .iter()
        .filter(|o| !o.extern_only && !o.lib && o.package.is_none() && o.kind != "runtime" && o.kind != "native")
        // (A struct declared inside a module is private to it.)
        .filter_map(|o| o.ast.as_deref().filter(|m| m.private_to.is_none()).map(|m| page(o, m)))
        .collect();
    pages.sort_by(|a, b| a.name.cmp(&b.name));
    pages
}

fn page(o: &CompileOutput, m: &Module) -> Page {
    let text = |span: Span| -> &str {
        match o.parts.get(span.file as usize) {
            Some((_, t)) if !o.parts.is_empty() => t,
            _ => &o.source,
        }
    };
    let kind = m.kind();
    let head = if kind == "supervisor" {
        block(text(m.span), m.span)
    } else {
        signature(text(m.span), m.span, false)
    };
    let mut items = Vec::new();
    for (i, t) in m.types.iter().enumerate().filter(|(_, t)| t.export) {
        // (Links by name lead to the first of several of one name.)
        let first = !m.types[..i].iter().any(|e| e.export && e.name == t.name);
        items.push((t.span, Item {
            name: t.name.clone(),
            kind: "type",
            anchor: if first { format!("type.{}", t.name) } else { format!("type.{}.{}", t.name, t.params.len()) },
            signature: signature(text(t.span), t.span, false),
            doc: m.doc(t.span),
        }));
    }
    let exported: Vec<_> = m.patterns.iter().filter(|p| p.export).collect();
    for (i, p) in exported.iter().enumerate() {
        let first = !exported[..i].iter().any(|q| q.name == p.name);
        items.push((p.span, Item {
            name: p.name.clone(),
            kind: "pattern",
            anchor: if first { format!("pattern.{}", p.name) } else { format!("pattern.{}.{}", p.name, p.params.len()) },
            signature: signature(text(p.span), p.span, false),
            doc: m.doc(p.span),
        }));
    }
    for c in m.consts.iter().filter(|c| c.export) {
        items.push((c.span, Item {
            name: c.name.clone(),
            kind: "constant",
            anchor: format!("constant.{}", c.name),
            signature: constant(text(c.span), c),
            doc: m.doc(c.span),
        }));
    }
    // (Only `Core` declares sigils, and the lib has no pages yet.)
    for s in m.sigils.iter().filter(|s| s.export) {
        items.push((s.span, Item {
            name: s.name.clone(),
            kind: "sigil",
            anchor: format!("sigil.{}", s.name),
            signature: signature(text(s.span), s.span, false),
            doc: m.doc(s.span),
        }));
    }
    let interface = m.interface.is_some();
    for f in m.functions.iter().chain(&m.natives) {
        if !(interface || f.visibility == Visibility::Export) || f.name.contains('@') {
            continue;
        }
        let kind = match f.handler {
            Some(Handler::Call { .. }) => "call",
            Some(Handler::Cast) => "cast",
            Some(Handler::Receive) => continue,
            None => "function",
        };
        let signature = if f.clauses == Clauses::Typed {
            // Told apart by their types: each definition on its own line.
            (1..)
                .map_while(|i| m.functions.iter().find(|g| g.name == arity::typed_clause(&f.name, f.params.len(), i)))
                .map(|g| function_signature(text(g.span), g))
                .collect::<Vec<_>>()
                .join("\n")
        } else {
            function_signature(text(f.span), f)
        };
        // `@deprecated("use f2")`: said first.
        let deprecated = m.annotations.iter().find(|a| a.name == "deprecated" && a.target == AnnotationTarget::Function(f.name.clone())).map(|a| match a.args.first().map(|x| &x.kind) {
            Some(ExprKind::Str(t)) => format!("**Deprecated:** {t}"),
            _ => "**Deprecated.**".to_string(),
        });
        let doc = match (deprecated, m.doc(f.span)) {
            (Some(d), Some(doc)) => Some(format!("{d}\n\n{doc}")),
            (d, doc) => d.or(doc),
        };
        // (Of several functions of one name, the first has the plain anchor.)
        let name = arity::plain(&f.name).to_string();
        let anchor = if items.iter().any(|(_, i): &(Span, Item)| i.anchor == name) { f.name.replace(arity::MARK, "-") } else { name.clone() };
        items.push((f.span, Item { name, kind, anchor, signature, doc }));
    }
    items.sort_by_key(|(s, _)| (s.file, s.line, s.col));
    Page {
        name: m.name.clone(),
        kind,
        file: format!("{}.html", m.name),
        doc: m.doc(m.span),
        head,
        items: items.into_iter().map(|(_, i)| i).collect(),
    }
}

/// The byte offset of `span` in `text`.
fn offset(text: &str, span: Span) -> usize {
    let mut at = 0;
    for (n, line) in text.split_inclusive('\n').enumerate() {
        if n + 1 == span.line as usize {
            return at + line.char_indices().nth(span.col.saturating_sub(1) as usize).map_or(0, |(i, _)| i);
        }
        at += line.len();
    }
    text.len()
}

/// A function's signature as written, with the return type the compiler found
/// if none is.
fn function_signature(text: &str, f: &Function) -> String {
    let mut s = signature(text, f.span, true);
    if f.found && f.ret != Type::Void {
        let at = f.receives.as_ref().and_then(|_| s.rfind(" receives ")).unwrap_or(s.len());
        s.insert_str(at, &format!(": {}", f.ret));
    }
    s
}

/// The declaration starting at `span`, up to its body (`{`, `;`, or `->`
/// for a function), on one line, without `export` and the like.
fn signature(text: &str, span: Span, function: bool) -> String {
    let rest = &text[offset(text, span)..];
    let mut depth = 0i32;
    let mut end = rest.len();
    let mut chars = rest.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        match c {
            '"' => {
                // A string (a default value): skipped.
                while let Some((_, d)) = chars.next() {
                    match d {
                        '\\' => {
                            chars.next();
                        }
                        '"' => break,
                        _ => {}
                    }
                }
            }
            '(' | '[' => depth += 1,
            ')' | ']' => depth -= 1,
            '{' | ';' if depth == 0 => {
                end = i;
                break;
            }
            '-' if depth == 0 && function && chars.peek().is_some_and(|(_, d)| *d == '>') => {
                end = i;
                break;
            }
            _ => {}
        }
    }
    let mut s = rest[..end].split_whitespace().collect::<Vec<_>>().join(" ");
    for (from, to) in [("( ", "("), (" )", ")"), (",)", ")"), ("[ ", "["), (" ]", "]"), (",]", "]")] {
        s = s.replace(from, to);
    }
    for word in ["export ", "portable ", "inline ", "partial "] {
        if let Some(r) = s.strip_prefix(word) {
            s = r.to_string();
        }
    }
    s
}

/// The constant `c` with its value, as written; what a number, string or
/// `bool` made of other constants comes to is said after it.
fn constant(text: &str, c: &ConstDecl) -> String {
    let span = c.span;
    let rest = &text[offset(text, span)..];
    let mut end = rest.len();
    let mut depth = 0;
    let mut computed = false;
    // (Lexed, as a string in the value may hold a `;`.)
    for t in crate::lexer::lex(text).unwrap_or_default().iter().skip_while(|t| (t.span.line, t.span.col) < (span.line, span.col)) {
        match t.tok {
            Tok::LParen | Tok::LBracket | Tok::LBrace => depth += 1,
            Tok::RParen | Tok::RBracket | Tok::RBrace => depth -= 1,
            Tok::Assign => computed = false,
            Tok::Ident(_) | Tok::Template(_) if t.span != span => computed = true,
            Tok::Semi if depth == 0 => {
                end = offset(text, t.span) - offset(text, span);
                break;
            }
            _ => {}
        }
    }
    let line = text.split('\n').nth(span.line.saturating_sub(1) as usize).unwrap_or("");
    let indent = line.len() - line.trim_start().len();
    let s = rest[..end]
        .lines()
        .enumerate()
        .map(|(n, l)| if n == 0 { l } else { l.get(indent..).filter(|_| l[..indent].trim().is_empty()).unwrap_or(l.trim_start()) })
        .collect::<Vec<_>>()
        .join("\n");
    let value = if computed { scalar(&c.value) } else { None };
    format!("const {}{}", s.trim_end(), value.map(|v| format!(" // {v}")).unwrap_or_default())
}

/// A number, string or `bool` as it is written.
fn scalar(e: &Expr) -> Option<String> {
    Some(match &e.kind {
        ExprKind::Int(t) | ExprKind::Float(t) => t.clone(),
        ExprKind::Bool(b) => b.to_string(),
        ExprKind::Str(s) if !s.contains(['\n', '\r']) => format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\"")),
        ExprKind::Unary(UnOp::Neg, x) => format!("-{}", scalar(x)?),
        ExprKind::Typed(x, _) => scalar(x)?,
        _ => return None,
    })
}

/// The whole declaration starting at `span` (a supervisor: its children
/// too), as written, its indentation removed.
fn block(text: &str, span: Span) -> String {
    let start = offset(text, span);
    let rest = &text[start..];
    let mut depth = 0;
    let mut end = rest.len();
    for (i, c) in rest.char_indices() {
        match c {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    end = i + 1;
                    break;
                }
            }
            _ => {}
        }
    }
    let indent = span.col.saturating_sub(1) as usize;
    rest[..end]
        .lines()
        .enumerate()
        .map(|(n, l)| if n == 0 { l } else { l.get(indent..).filter(|_| l[..indent.min(l.len())].trim().is_empty()).unwrap_or(l.trim_start()) })
        .collect::<Vec<_>>()
        .join("\n")
}

/// What names in backticks and signatures link to.
struct Links<'a> {
    pages: &'a [Page],
}

impl Links<'_> {
    fn page(&self, name: &str) -> Option<&Page> {
        if let Some(p) = self.pages.iter().find(|p| p.name == name) {
            return Some(p);
        }
        // The end of a full name: `Circle`, `Shapes.Circle`.
        let mut short = self.pages.iter().filter(|p| p.name.strip_suffix(name).is_some_and(|r| r.ends_with('.')));
        match (short.next(), short.next()) {
            (Some(p), None) => Some(p),
            _ => None,
        }
    }

    /// `Area`, `Area.square`, `GeoTools.Area.square()`, or `square` (an item
    /// of the page `here`).
    fn resolve(&self, name: &str, here: Option<&Page>) -> Option<String> {
        let name = name.trim().trim_end_matches("()");
        if name.is_empty() || name.contains(|c: char| !(c.is_alphanumeric() || c == '_' || c == '.')) {
            return None;
        }
        if let Some(p) = self.page(name) {
            return Some(p.file.clone());
        }
        if let Some((decl, item)) = name.rsplit_once('.') {
            let p = self.page(decl)?;
            let i = p.items.iter().find(|i| i.name == item)?;
            return Some(format!("{}#{}", p.file, i.anchor));
        }
        let p = here?;
        let i = p.items.iter().find(|i| i.name == name)?;
        Some(format!("#{}", i.anchor))
    }
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// Markdown as HTML; a name in backticks that is documented is a link.
fn markdown(text: &str, links: &Links, here: Option<&Page>) -> String {
    use pulldown_cmark::{Event, Options, Parser};
    let parser = Parser::new_ext(text, Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH).map(|e| match e {
        Event::Code(code) => match links.resolve(&code, here) {
            Some(url) => Event::InlineHtml(format!("<a href=\"{}\"><code>{}</code></a>", escape(&url), escape(&code)).into()),
            None => Event::Code(code),
        },
        e => e,
    });
    let mut out = String::new();
    pulldown_cmark::html::push_html(&mut out, parser);
    out
}

const KEYWORDS: &[&str] = &[
    "function", "pure", "type", "module", "struct", "server", "supervisor", "interface", "call", "cast", "receives", "for", "native", "as", "const",
];

/// A signature as HTML: keywords marked, documented names linked.
fn code(sig: &str, links: &Links, here: &Page) -> String {
    let mut out = String::new();
    let mut word = String::new();
    let flush = |word: &mut String, out: &mut String| {
        if word.is_empty() {
            return;
        }
        // (`pattern` is a word only where a pattern's signature starts.)
        if KEYWORDS.contains(&word.as_str()) || (word == "pattern" && out.is_empty()) {
            out.push_str(&format!("<span class=\"k\">{word}</span>"));
        } else if word.starts_with(|c: char| c.is_uppercase()) {
            // A declaration, or a type, pattern or constant of one (this page's by its
            // bare name).
            let ty = |p: &Page, t: &str| p.items.iter().find(|i| matches!(i.kind, "type" | "pattern" | "constant") && i.name == t).map(|i| format!("{}#{}", p.file, i.anchor));
            let url = links.page(word).map(|p| p.file.clone()).or_else(|| match word.rsplit_once('.') {
                Some((d, t)) => links.page(d).and_then(|p| ty(p, t)),
                None => ty(here, word),
            });
            match url.filter(|u| *u != here.file) {
                Some(u) => out.push_str(&format!("<a href=\"{}\">{word}</a>", escape(&u))),
                None => out.push_str(&format!("<span class=\"t\">{word}</span>")),
            }
        } else {
            out.push_str(word);
        }
        word.clear();
    };
    for c in sig.chars() {
        if c.is_alphanumeric() || c == '_' || (c == '.' && !word.is_empty()) {
            word.push(c);
        } else {
            flush(&mut word, &mut out);
            out.push_str(&escape(&c.to_string()));
        }
    }
    flush(&mut word, &mut out);
    out
}

/// The first sentence of a documentation text, as plain text.
pub fn summary(doc: &str) -> String {
    let para = doc.split("\n\n").next().unwrap_or("").split_whitespace().collect::<Vec<_>>().join(" ");
    let sentence = match para.find(". ") {
        Some(i) => &para[..=i],
        None => &para,
    };
    let plain = sentence.replace('`', "");
    if plain.chars().count() > 140 {
        format!("{}…", plain.chars().take(139).collect::<String>())
    } else {
        plain
    }
}

/// Writes `index.html` (the README, then the declarations), a page for
/// each declaration, the search index and the style into `dir`.
pub fn write(title: &str, readme: Option<&str>, pages: &[Page], dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let links = Links { pages };
    let sidebar = {
        let mut s = String::from("<nav>\n<a class=\"home\" href=\"index.html\">");
        s.push_str(&escape(title));
        s.push_str("</a>\n<input id=\"search\" type=\"search\" placeholder=\"Search (/)\" autocomplete=\"off\">\n<ul id=\"results\" hidden></ul>\n<ul class=\"decls\">\n");
        for p in pages {
            s.push_str(&format!("<li><a href=\"{}\">{}</a> <span class=\"kind\">{}</span></li>\n", escape(&p.file), escape(&p.name), p.kind));
        }
        s.push_str("</ul>\n</nav>\n");
        s
    };
    let html = |page_title: &str, main: &str| {
        format!(
            "<!DOCTYPE html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n\
             <title>{}</title>\n<link rel=\"stylesheet\" href=\"style.css\">\n</head>\n<body>\n{sidebar}<main>\n{main}</main>\n\
             <script src=\"search-index.js\"></script>\n<script src=\"search.js\"></script>\n</body>\n</html>\n",
            escape(page_title)
        )
    };

    // The front page.
    let mut main = String::new();
    match readme {
        Some(r) => main.push_str(&markdown(r, &links, None)),
        None => main.push_str(&format!("<h1>{}</h1>\n", escape(title))),
    }
    if !pages.is_empty() {
        main.push_str("<h2 id=\"declarations\">Declarations</h2>\n<dl class=\"index\">\n");
        for p in pages {
            let summary = p.doc.as_deref().map(summary).unwrap_or_default();
            main.push_str(&format!(
                "<dt><a href=\"{}\">{}</a> <span class=\"kind\">{}</span></dt><dd>{}</dd>\n",
                escape(&p.file),
                escape(&p.name),
                p.kind,
                escape(&summary)
            ));
        }
        main.push_str("</dl>\n");
    }
    std::fs::write(dir.join("index.html"), html(title, &main))?;

    // A page for each declaration.
    for p in pages {
        let mut main = format!("<h1><span class=\"kind\">{}</span> {}</h1>\n", p.kind, escape(&p.name));
        main.push_str(&format!("<pre class=\"head\"><code>{}</code></pre>\n", code(&p.head, &links, p)));
        if let Some(d) = &p.doc {
            main.push_str(&format!("<div class=\"doc\">\n{}</div>\n", markdown(d, &links, Some(p))));
        }
        for (kind, heading) in [("type", "Types"), ("pattern", "Patterns"), ("constant", "Constants"), ("sigil", "Sigils"), ("call", "Calls"), ("cast", "Casts"), ("function", "Functions")] {
            let items: Vec<&Item> = p.items.iter().filter(|i| i.kind == kind).collect();
            if items.is_empty() {
                continue;
            }
            main.push_str(&format!("<h2>{heading}</h2>\n"));
            for i in items {
                main.push_str(&format!(
                    "<section class=\"item\" id=\"{}\">\n<pre><code>{}</code><a class=\"anchor\" href=\"#{}\">#</a></pre>\n",
                    escape(&i.anchor),
                    code(&i.signature, &links, p),
                    escape(&i.anchor)
                ));
                if let Some(d) = &i.doc {
                    main.push_str(&format!("<div class=\"doc\">\n{}</div>\n", markdown(d, &links, Some(p))));
                }
                main.push_str("</section>\n");
            }
        }
        std::fs::write(dir.join(&p.file), html(&format!("{} — {title}", p.name), &main))?;
    }

    // What the search box looks through.
    let mut entries = Vec::new();
    for p in pages {
        entries.push(serde_json::json!({"n": p.name, "k": p.kind, "u": p.file, "s": p.doc.as_deref().map(summary).unwrap_or_default()}));
        for i in &p.items {
            entries.push(serde_json::json!({
                "n": format!("{}.{}", p.name, i.name),
                "k": i.kind,
                "u": format!("{}#{}", p.file, i.anchor),
                "s": i.doc.as_deref().map(summary).unwrap_or_default(),
            }));
        }
    }
    std::fs::write(dir.join("search-index.js"), format!("window.POTION_SEARCH = {};\n", serde_json::Value::Array(entries)))?;
    std::fs::write(dir.join("search.js"), SEARCH_JS)?;
    std::fs::write(dir.join("style.css"), STYLE)?;
    Ok(())
}

const SEARCH_JS: &str = r#"(function () {
  const input = document.getElementById("search");
  const out = document.getElementById("results");
  const all = window.POTION_SEARCH || [];
  function rank(e, q) {
    const n = e.n.toLowerCase();
    const last = n.slice(n.lastIndexOf(".") + 1);
    if (last === q || n === q) return 0;
    if (last.startsWith(q)) return 1;
    if (n.includes(q)) return 2;
    if (e.s.toLowerCase().includes(q)) return 3;
    return -1;
  }
  input.addEventListener("input", function () {
    const q = input.value.trim().toLowerCase();
    out.innerHTML = "";
    if (!q) { out.hidden = true; return; }
    const hits = all.map(function (e) { return [rank(e, q), e]; })
      .filter(function (h) { return h[0] >= 0; })
      .sort(function (a, b) { return a[0] - b[0] || a[1].n.localeCompare(b[1].n); })
      .slice(0, 40);
    for (const h of hits) {
      const e = h[1];
      const li = document.createElement("li");
      const a = document.createElement("a");
      a.href = e.u;
      a.textContent = e.n;
      const k = document.createElement("span");
      k.className = "kind";
      k.textContent = " " + e.k;
      li.append(a, k);
      if (e.s) {
        const s = document.createElement("div");
        s.className = "summary";
        s.textContent = e.s;
        li.append(s);
      }
      out.append(li);
    }
    if (!hits.length) {
      const li = document.createElement("li");
      li.textContent = "Nothing found";
      out.append(li);
    }
    out.hidden = false;
  });
  input.addEventListener("keydown", function (e) {
    if (e.key === "Enter") {
      const a = out.querySelector("a");
      if (a) location.href = a.href;
    } else if (e.key === "Escape") {
      input.value = "";
      out.hidden = true;
    }
  });
  document.addEventListener("keydown", function (e) {
    if (e.key === "/" && document.activeElement !== input) {
      e.preventDefault();
      input.focus();
    }
  });
})();
"#;

const STYLE: &str = r#"* { box-sizing: border-box; }
body { margin: 0; display: flex; font: 16px/1.55 -apple-system, BlinkMacSystemFont, "Segoe UI", Helvetica, Arial, sans-serif; color: #1f2328; background: #fff; }
nav { width: 280px; flex: none; height: 100vh; position: sticky; top: 0; overflow-y: auto; padding: 20px; border-right: 1px solid #d0d7de; background: #f6f8fa; }
nav .home { display: block; font-weight: 600; font-size: 1.15em; margin-bottom: 12px; color: inherit; text-decoration: none; }
nav input { width: 100%; padding: 6px 8px; border: 1px solid #d0d7de; border-radius: 6px; font: inherit; }
nav ul { list-style: none; padding: 0; margin: 12px 0; }
nav li { margin: 4px 0; overflow-wrap: anywhere; }
#results { border-bottom: 1px solid #d0d7de; padding-bottom: 8px; }
#results .summary { font-size: 0.85em; color: #59636e; }
main { flex: 1; min-width: 0; max-width: 920px; padding: 24px 40px 80px; }
a { color: #0969da; text-decoration: none; }
a:hover { text-decoration: underline; }
.kind { font-size: 0.8em; color: #59636e; font-weight: normal; }
h1 .kind { font-size: 0.6em; text-transform: uppercase; letter-spacing: 0.05em; margin-right: 6px; }
pre { background: #f6f8fa; border-radius: 6px; padding: 12px 16px; overflow-x: auto; white-space: pre-wrap; }
code { font: 0.9em/1.5 ui-monospace, SFMono-Regular, Menlo, Consolas, monospace; }
:not(pre) > code, a > code { background: #eff1f3; padding: 1px 5px; border-radius: 4px; }
.k { color: #cf222e; }
.t { color: #8250df; }
.item { margin: 22px 0; }
.item pre { position: relative; margin-bottom: 6px; }
.anchor { position: absolute; right: 12px; color: #8c959f; }
.doc { margin-left: 4px; }
dl.index dt { margin-top: 10px; }
dl.index dd { margin-left: 18px; color: #59636e; }
table { border-collapse: collapse; }
th, td { border: 1px solid #d0d7de; padding: 4px 10px; }
@media (max-width: 760px) { body { display: block; } nav { width: auto; height: auto; position: static; } main { padding: 16px; } }
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sigils_have_a_section() {
        let source = "module Core {\n    /// A regular expression: `r\"\\d+\"`.\n    export native sigil r: regex;\n    export type regex = tagged<#regex>;\n}\n";
        let module = crate::parser::parse_lib(crate::lexer::lex(source).unwrap(), true).unwrap();
        let output = CompileOutput {
            module: "Core".into(),
            forms: String::new(),
            rust: None,
            rust_shims: Vec::new(),
            rust_setup: Default::default(),
            path: "Core.potion".into(),
            source: source.into(),
            warnings: Vec::new(),
            bridge: String::new(),
            extern_only: false,
            kind: "module",
            parts: Vec::new(),
            nif: None,
            bodies: Vec::new(),
            tests: Vec::new(),
            lib: false,
            package: None,
            ast: Some(Box::new(module)),
        };
        let pages = pages(std::slice::from_ref(&output));
        let sigil = pages[0].items.iter().find(|i| i.kind == "sigil").unwrap();
        assert_eq!(
            (sigil.name.as_str(), sigil.anchor.as_str(), sigil.signature.as_str(), sigil.doc.as_deref()),
            ("r", "sigil.r", "native sigil r: regex", Some("A regular expression: `r\"\\d+\"`."))
        );
        let dir = std::env::temp_dir().join(format!("potion-doc-sigils-{}", std::process::id()));
        write("Core", None, &pages, &dir).unwrap();
        let html = std::fs::read_to_string(dir.join("Core.html")).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(html.contains("<h2>Sigils</h2>") && html.contains("id=\"sigil.r\""), "{html}");
    }
}
