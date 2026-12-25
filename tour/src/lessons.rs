//! The lessons and the pages made of them.
//!
//! `tour.toml` has the chapters and their lessons in order. A lesson is a
//! folder, `lessons/<chapter>/<lesson>/`, with `text.md` (its `# Title`
//! first), `code.potion`, and `output.txt`: what the program shows, so that
//! a page has it before anything runs (`potion-tour check` compares them).

use crate::parts;
use crate::runner::Outcome;
use serde::Deserialize;
use std::path::{Path, PathBuf};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Contents {
    chapter: Vec<ChapterEntry>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ChapterEntry {
    title: String,
    folder: String,
    lessons: Vec<String>,
}

pub struct Tour {
    chapters: Vec<Chapter>,
}

struct Chapter {
    title: String,
    lessons: Vec<Lesson>,
}

pub struct Lesson {
    title: String,
    /// `/basics/hello-world`; the first lesson is also `/`.
    pub path: String,
    pub dir: PathBuf,
    html: String,
    pub code: String,
    pub output: String,
}

impl Tour {
    pub fn load(content: &Path) -> Result<Tour, String> {
        let read = |p: PathBuf| std::fs::read_to_string(&p).map_err(|e| format!("{}: {e}", p.display()));
        let contents: Contents = toml::from_str(&read(content.join("tour.toml"))?).map_err(|e| format!("tour.toml: {e}"))?;
        let mut chapters = Vec::new();
        for c in contents.chapter {
            let mut lessons = Vec::new();
            for name in c.lessons {
                let dir = content.join("lessons").join(&c.folder).join(&name);
                let text = read(dir.join("text.md"))?;
                let (title, body) = text
                    .strip_prefix("# ")
                    .and_then(|t| t.split_once('\n'))
                    .ok_or_else(|| format!("{}: text.md starts with `# Title`", dir.display()))?;
                let mut html = String::new();
                pulldown_cmark::html::push_html(&mut html, pulldown_cmark::Parser::new(body));
                lessons.push(Lesson {
                    title: title.trim().to_string(),
                    path: format!("/{}/{name}", c.folder),
                    html,
                    code: read(dir.join("code.potion"))?,
                    // (`check --write` makes it.)
                    output: std::fs::read_to_string(dir.join("output.txt")).unwrap_or_default(),
                    dir,
                });
            }
            chapters.push(Chapter { title: c.title, lessons });
        }
        Ok(Tour { chapters })
    }

    pub fn lessons(&self) -> impl Iterator<Item = &Lesson> {
        self.chapters.iter().flat_map(|c| &c.lessons)
    }
}

/// What a page shows after a run, as text. web/app.js shows the same, in
/// colour.
pub fn as_text(o: &Outcome) -> String {
    let mut out = String::new();
    if let Some(e) = &o.compile_error {
        out += &format!("error {}: {}\n", place(&e.file, e.version.as_deref(), e.line), e.message);
    }
    for w in &o.warnings {
        out += &format!("warning {}: {}\n", place(&w.file, w.version.as_deref(), w.line), w.message);
    }
    out += &o.output;
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
    if let Some(v) = &o.value {
        out += &format!("=> {v}\n");
    }
    if let Some(e) = &o.error {
        match o.line {
            Some(line) => out += &format!("error {}: {e}\n", place(o.file.as_deref().unwrap_or(parts::MAIN), o.version.as_deref(), line)),
            None => out += &format!("error: {e}\n"),
        }
    }
    out
}

fn place(file: &str, version: Option<&str>, line: usize) -> String {
    match version {
        Some(v) => format!("in {file} ({v}), line {line}"),
        None if file == parts::MAIN => format!("on line {line}"),
        None => format!("in {file}, line {line}"),
    }
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

const SOURCE: &str = "https://github.com/Fabsolute/potion";

fn frame(title: &str, class: &str, main: &str) -> String {
    format!(
        r##"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>{title}</title>
<meta name="description" content="Learn the Potion programming language in your browser: short lessons with code you can change and run.">
<link rel="icon" href="/favicon.svg" type="image/svg+xml">
<link rel="stylesheet" href="/style.css">
<script src="/app.js" defer></script>
</head>
<body class="{class}">
<header>
<a class="name" href="/"><img src="/favicon.svg" alt="" width="26" height="26">Potion <span>language tour</span></a>
<nav><a href="/contents">Contents</a><a href="{SOURCE}">GitHub</a></nav>
</header>
{main}
</body>
</html>
"##,
        title = escape(title),
    )
}

fn lesson_page(chapter: &str, l: &Lesson, before: Option<&Lesson>, after: Option<&Lesson>) -> String {
    let link = |to: Option<&Lesson>, rel: &str, text: &str| match to {
        Some(t) => format!(r#"<a rel="{rel}" href="{}" title="{}">{text}</a>"#, t.path, escape(&t.title)),
        None => format!("<span>{text}</span>"),
    };
    let main = format!(
        r##"<main>
<article>
<p class="chapter">{chapter}</p>
<h1>{title}</h1>
{html}
<nav class="steps">{back}<a href="/contents">Contents</a>{next}</nav>
</article>
<section class="code" aria-label="Code">
<div class="bar"><div class="tabs" role="tablist" aria-label="Files"><div><button type="button" role="tab" aria-selected="true">main.potion</button></div></div><button type="button" id="reset" hidden>Reset</button><button type="button" id="run" title="Ctrl+Enter or ⌘+Enter">Run</button></div>
<div class="views" id="files">
<div class="editor"><pre aria-hidden="true"></pre><textarea id="code" aria-label="The lesson's program" spellcheck="false" autocapitalize="off" autocomplete="off" autocorrect="off" wrap="off">
{code}</textarea></div>
</div>
<pre id="output" role="status" aria-label="Output">{output}</pre>
<pre id="compiled" role="region" aria-label="Compiled code" tabindex="0" hidden></pre>
<div class="made"><button type="button" id="show-erlang" aria-expanded="false" aria-controls="compiled">main.erl <span>(compiled)</span></button><button type="button" id="show-rust" aria-expanded="false" aria-controls="compiled">main.rs <span>(compiled)</span></button></div>
</section>
</main>"##,
        chapter = escape(chapter),
        title = escape(&l.title),
        html = l.html,
        back = link(before, "prev", "Back"),
        next = link(after, "next", "Next"),
        code = escape(&l.code),
        output = escape(&l.output),
    );
    frame(&format!("{} - Potion language tour", l.title), "lesson", &main)
}

/// Every page, with its path.
pub fn pages(tour: &Tour) -> Vec<(String, String)> {
    let all: Vec<(&str, &Lesson)> = tour.chapters.iter().flat_map(|c| c.lessons.iter().map(|l| (c.title.as_str(), l))).collect();
    let mut out = Vec::new();
    for (k, (chapter, l)) in all.iter().enumerate() {
        let near = |k: Option<usize>| k.and_then(|k| all.get(k)).map(|(_, l)| *l);
        let html = lesson_page(chapter, l, near(k.checked_sub(1)), near(Some(k + 1)));
        if k == 0 {
            out.push(("/".to_string(), html.clone()));
        }
        out.push((l.path.clone(), html));
    }

    let mut contents = String::from("<main>\n<h1>Contents</h1>\n");
    let mut everything = String::from("<main>\n<h1>Everything</h1>\n<p>The whole tour on one page.</p>\n");
    for c in &tour.chapters {
        contents += &format!("<h2>{}</h2>\n<ol>\n", escape(&c.title));
        everything += &format!("<h2>{}</h2>\n", escape(&c.title));
        for l in &c.lessons {
            contents += &format!("<li><a href=\"{}\">{}</a></li>\n", l.path, escape(&l.title));
            let pieces = parts::pieces(&l.code);
            let mut files = String::new();
            for p in &pieces {
                if pieces.len() > 1 {
                    files += &format!("<p class=\"file\">{}</p>\n", escape(&p.title));
                }
                files += &format!("<pre><code class=\"language-potion\">{}\n</code></pre>\n", escape(p.text));
            }
            everything += &format!(
                "<section>\n<h3><a href=\"{}\">{}</a></h3>\n{}\n{}<pre class=\"shown\">{}</pre>\n</section>\n",
                l.path, escape(&l.title), l.html, files, escape(&l.output)
            );
        }
        contents += "</ol>\n";
    }
    contents += "<p>Or read <a href=\"/everything\">everything on one page</a>.</p>\n</main>";
    everything += "</main>";
    out.push(("/contents".into(), frame("Contents - Potion language tour", "text", &contents)));
    out.push(("/everything".into(), frame("Everything - Potion language tour", "text", &everything)));
    out
}

pub fn missing() -> String {
    frame("Not found - Potion language tour", "text", "<main>\n<h1>No such page</h1>\n<p>The <a href=\"/contents\">contents</a> list every lesson.</p>\n</main>")
}
