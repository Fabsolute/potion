// Colours Potion code, makes the lesson's textarea an editor, and runs it.
"use strict";

const KEYWORDS = new Set(
  ("after as assert break call cast const continue defer else export extern elixir false for function idle_timeout if in inline interface " +
    "let manual match migrate module namespace native partial pattern pure raise receive receives return rust server spawn spawn_link struct " +
    "supervisor true try type unchecked use while").split(" "),
);
const TYPES = new Set("atom bool bytes float int int64 json list map number pid ref regex stream string task unknown void".split(" "));
// A sigil's text has no `${...}`; of an ordinary string this finds only the quote.
const TOKEN = /(\/\/[^\n]*)|(\br"(?:\\.|[^"\\\n])*(?:"[a-z]*)?)|(")|(#(?:"[^"\n]*"?|[A-Za-z_]\w*[?!]?))|(\b\d[\w]*(?:\.\d\w*)?)|(@[A-Za-z_]\w*(?:\.\w+)*)|([A-Za-z_]\w*)|([{}\n])/g;
// In a regex: an escape or a class ([a-z]), or a sign with a meaning.
const REGEX_PART = /(\\.|\[\^?\]?(?:\\.|[^\]\\])*\])|(\(\?(?:<?[=!]|:|P?<\w+>)|\{\d+(?:,\d*)?\}|[()|*+?^$.])/g;
// Text up to the string's end, a `${`, or the line's end.
const STRING_TEXT = /(?:\\.|\$(?!\{)|[^"\\\n$])*/y;
// The same in `sql"..."` and `html"..."`, which may span lines, and in `"""`.
const LINES_TEXT = /(?:\\[^]|\$(?!\{)|[^"\\$])*/y;
const BLOCK_TEXT = /(?:\\[^]|\$(?!\{)|"(?="""|(?!""))|[^"\\$])*/y;
// The sigils whose text has `${...}`.
const SIGILS = new Set(["sql", "html"]);

function span(kind, text) {
  const s = document.createElement("span");
  s.className = kind;
  s.textContent = text;
  return s;
}

/** The code as text and coloured spans. */
function paint(code) {
  const out = document.createDocumentFragment();
  paintCode(code, 0, out, false);
  return out;
}

/** Paints from `at` on and gives where it stopped: at the code's end or, in a
 *  string's `${...}`, before its `}` or, if that is on `oneLine`, the line's end. */
function paintCode(code, at, out, inHole, oneLine) {
  const token = new RegExp(TOKEN);
  let end = at;
  let depth = 0;
  token.lastIndex = at;
  for (let m; (m = token.exec(code)); ) {
    const [text, comment, sigil, quote, atom, number, annotation, word, mark] = m;
    if (mark) {
      if (inHole && ((oneLine && mark === "\n") || (mark === "}" && depth === 0))) {
        out.append(code.slice(end, m.index));
        return m.index;
      }
      depth += mark === "{" ? 1 : mark === "}" ? -1 : 0;
      continue;
    }
    if (quote) {
      out.append(code.slice(end, m.index));
      end = token.lastIndex = paintString(code, m.index, out);
      continue;
    }
    if (sigil) {
      out.append(code.slice(end, m.index));
      paintRegex(sigil, out);
      end = m.index + text.length;
      continue;
    }
    let kind = comment ? "comment" : atom ? "atom" : number ? "number" : annotation ? "keyword" : null;
    if (word) kind = KEYWORDS.has(word) || (word === "test" && /^\s*"/.test(code.slice(m.index + 4))) || (SIGILS.has(word) && code[m.index + word.length] === '"') ? "keyword" : (TYPES.has(word) && code[m.index - 1] !== ".") || /^[A-Z]/.test(word) ? "type" : null;
    if (kind === null) continue;
    out.append(code.slice(end, m.index), span(`t-${kind}`, text));
    end = m.index + text.length;
  }
  out.append(code.slice(end));
  return code.length;
}

/** Paints `r"..."` with its flags. */
function paintRegex(text, out) {
  const [, pattern, close, flags] = text.match(/^r"((?:\\.|[^"\\])*)("?)([a-z]*)$/);
  out.append(span("t-keyword", "r"), span("t-string", '"'));
  let end = 0;
  const plain = (to) => {
    if (to > end) out.append(span("t-string", pattern.slice(end, to)));
  };
  for (const m of pattern.matchAll(REGEX_PART)) {
    plain(m.index);
    out.append(span(m[1] ? "t-number" : "t-atom", m[0]));
    end = m.index + m[0].length;
  }
  plain(pattern.length);
  if (close) out.append(span("t-string", close));
  if (flags) out.append(span("t-keyword", flags));
}

/** Paints the string that starts at `start`, the code in its `${...}` as
 *  code, and gives where it ends. */
function paintString(code, start, out) {
  const quotes = code.startsWith('"""', start) ? '"""' : '"';
  const oneLine = quotes === '"' && !SIGILS.has(/(?<![\w.])\w*$/.exec(code.slice(Math.max(0, start - 5), start))?.[0]);
  const text = quotes === '"""' ? BLOCK_TEXT : oneLine ? STRING_TEXT : LINES_TEXT;
  let from = start;
  let at = start + quotes.length;
  for (;;) {
    text.lastIndex = at;
    at += text.exec(code)[0].length;
    if (!code.startsWith("${", at)) {
      if (code.startsWith(quotes, at)) at += quotes.length;
      // (A lone `\` at the line's end is left for the caller.)
      out.append(span("t-string", code.slice(from, at)));
      return at;
    }
    if (at > from) out.append(span("t-string", code.slice(from, at)));
    out.append(span("t-hole", "${"));
    at = paintCode(code, at + 2, out, true, oneLine);
    if (code[at] !== "}") return at;
    out.append(span("t-hole", "}"));
    from = ++at;
  }
}

// The compiled code: what is a comment, a string, an atom (a lifetime or an
// attribute, in Rust), a number, a keyword or a type.
const ERLANG =
  /(?<comment>%[^\n]*)|(?<string>"(?:\\.|[^"\\])*")|(?<atom>'(?:\\.|[^'\\])*')|(?<number>\b\d+(?:#\w+|\.\d+(?:e[+-]?\d+)?)?)|(?<keyword>(?<=^-)[a-z_]+|\b(?:after|and|andalso|band|begin|bnot|bor|bsl|bsr|bxor|case|catch|div|end|fun|if|not|of|or|orelse|receive|rem|try|when|xor)\b(?![@(]))|(?<type>\b[A-Z_][\w@]*)|[a-z][\w@]*/gm;
const RUST =
  /(?<comment>\/\/[^\n]*)|(?<string>b?"(?:\\.|[^"\\])*")|(?<atom>'[a-z]\w*\b(?!')|#!?\[[^\]\n]*\])|(?<number>\b\d[\w]*(?:\.\d\w*)?)|(?<keyword>\b(?:as|break|const|continue|else|enum|fn|for|if|impl|in|let|loop|match|mod|move|mut|pub|ref|return|self|static|struct|trait|type|unsafe|use|where|while)\b)|(?<type>\b(?:[A-Z]\w*|bool|f32|f64|i64|i128|str|u8|u32|u64|usize)\b)|[a-z_]\w*/g;

function paintCompiled(code, tokens) {
  const out = document.createDocumentFragment();
  let end = 0;
  for (const m of code.matchAll(tokens)) {
    const kind = Object.keys(m.groups).find((k) => m.groups[k] !== undefined);
    if (!kind) continue;
    out.append(code.slice(end, m.index), span(`t-${kind}`, m[0]));
    end = m.index + m[0].length;
  }
  out.append(code.slice(end));
  return out;
}

const SQL =
  /(?<comment>--[^\n]*)|(?<string>'(?:''|[^'])*')|(?<number>\b\d+(?:\.\d+)?)|(?<keyword>\b(?:add|alter|as|check|column|create|default|foreign|index|key|not|null|on|primary|references|table|type|unique)\b)|(?<type>\b(?:bigint|boolean|bytea|date|float8|int|integer|jsonb?|numeric|real|smallint|text|timestamptz|uuid|varchar)\b)|\w+/gi;

for (const code of document.querySelectorAll("code.language-potion")) {
  code.replaceChildren(paint(code.textContent));
}

// The program: its files, each with its text and what stands above it.
// The same lines as in src/parts.rs start one.
const MAIN = "main.potion";
const FILE = /^\/\/ file: ((?:[A-Za-z0-9][\w.-]*\/)*[A-Za-z0-9][\w.-]*\.(?:potion|sql))\s*$/;
const VERSION = /^\/\/ version (\d+(?:\.\d+)+)\s*$/;

function split(program) {
  const files = [];
  let now = { above: "", file: MAIN, version: null, lines: [] };
  const done = () => {
    const text = now.lines.join("\n").replace(/^\n+|\s+$/g, "");
    // A main.potion with nothing in it is no file: it goes above the next.
    if (now.file === MAIN && /^(?:\s*(?:\/\/.*)?(?:\n|$))*$/.test(text)) return now.above + (text && `${text}\n`);
    files.push({ above: now.above, file: now.file, version: now.version, text });
    return "";
  };
  for (const line of program.split("\n")) {
    const file = line.match(FILE)?.[1];
    const version = line.match(VERSION)?.[1];
    if (!file && !version) {
      now.lines.push(line);
      continue;
    }
    const above = done();
    if (version && files.length > 0) for (const f of files) f.version ??= "0.1";
    now = { above: `${above}${line}\n`, file: file ?? MAIN, version: version ?? now.version, lines: [] };
  }
  const above = done();
  if (files.length === 0) files.push({ above: "", file: MAIN, version: null, text: above.replace(/\s+$/, "") });
  return files;
}
const join = (files) => files.map((f) => `${f.above}${f.text.replace(/\s+$/, "")}\n`).join("\n");

const area = document.getElementById("code");
if (area) lesson(area);

function lesson(first) {
  const views = document.getElementById("files");
  const tabList = document.querySelector('[role="tablist"]');
  const run = document.getElementById("run");
  const reset = document.getElementById("reset");
  const output = document.getElementById("output");
  const template = first.parentElement;
  const original = join(split(first.value));
  const shown = output.textContent;
  const key = `potion-tour:${location.pathname}`;
  let files = [];
  let open = null;
  let wrong = { file: null, line: 0 };

  const program = () => join(files);

  // Makes a tab and an editor for each file. (An editor of its own keeps
  // its undo, its cursor and where it was scrolled to.)
  function load(text) {
    files = split(text);
    wrong = { file: null, line: 0 };
    views.replaceChildren();
    tabList.replaceChildren();
    let row = null;
    files.forEach((f, n) => {
      if (row === null || f.version !== files[n - 1].version) {
        row = document.createElement("div");
        row.setAttribute("role", "presentation");
        if (f.version) row.append(span("version", f.version));
        tabList.append(row);
      }
      f.tab = document.createElement("button");
      f.tab.type = "button";
      f.tab.id = `tab-${n}`;
      f.tab.setAttribute("role", "tab");
      f.tab.setAttribute("aria-controls", `file-${n}`);
      if (f.version) f.tab.setAttribute("aria-label", `${f.file}, version ${f.version}`);
      f.tab.textContent = f.file;
      f.tab.addEventListener("click", () => select(f));
      f.tab.addEventListener("keydown", (e) => {
        const step = { ArrowRight: 1, ArrowLeft: -1 }[e.key];
        if (!step) return;
        const next = files[(n + step + files.length) % files.length];
        select(next);
        next.tab.focus();
      });
      row.append(f.tab);

      f.view = template.cloneNode(true);
      f.view.id = `file-${n}`;
      f.view.setAttribute("role", "tabpanel");
      f.view.setAttribute("aria-labelledby", f.tab.id);
      f.view.classList.add("painted");
      f.behind = f.view.querySelector("pre");
      f.area = f.view.querySelector("textarea");
      f.area.removeAttribute("id");
      f.area.setAttribute("aria-label", f.file);
      f.area.value = f.text;
      f.area.addEventListener("input", () => changed(f));
      f.area.addEventListener("scroll", () => follow(f));
      f.area.addEventListener("keydown", type);
      views.append(f.view);
      draw(f);
    });
    tabList.classList.toggle("versions", files[0].version !== null);
    select(files[0]);
    reset.hidden = program() === original;
  }
  function select(file) {
    open = file;
    for (const f of files) {
      const on = f === file;
      f.tab.setAttribute("aria-selected", on);
      f.tab.tabIndex = on ? 0 : -1;
      f.view.hidden = !on;
    }
    follow(file);
  }

  function draw(f) {
    const colour = f.file.endsWith(".sql") ? (code) => paintCompiled(code, SQL) : paint;
    const lines = document.createDocumentFragment();
    if (wrong.file === f) {
      const all = f.text.split("\n");
      const before = all.slice(0, wrong.line - 1).join("\n") + (wrong.line > 1 ? "\n" : "");
      const line = span("wrong", "");
      line.append(colour(all[wrong.line - 1] || " "));
      lines.append(colour(before), line, colour(["", ...all.slice(wrong.line)].join("\n")));
    } else {
      lines.append(colour(f.text));
    }
    // The last line needs something in it to have a height.
    lines.append("\n ");
    f.behind.replaceChildren(lines);
    follow(f);
  }
  function follow(f) {
    f.behind.scrollTop = f.area.scrollTop;
    f.behind.scrollLeft = f.area.scrollLeft;
  }
  function mark(file, line) {
    const before = wrong.file;
    wrong = { file, line };
    if (before && before !== file) draw(before);
    if (file) draw(file);
  }
  function changed(f) {
    f.text = f.area.value;
    mark(null, 0);
    draw(f);
    const now = program();
    reset.hidden = now === original;
    // What the visitor wrote stays while the tab is open.
    try {
      if (now === original) sessionStorage.removeItem(key);
      else sessionStorage.setItem(key, now);
    } catch {}
  }

  function show(parts) {
    output.replaceChildren(...parts.flatMap(([kind, text]) => [kind ? span(kind, text) : text, "\n"]));
  }
  // The same text as `place` and `as_text` in src/lessons.rs.
  function place(at) {
    if (at.version) return `in ${at.file} (${at.version}), line ${at.line}`;
    return (at.file ?? MAIN) === MAIN ? `on line ${at.line}` : `in ${at.file}, line ${at.line}`;
  }
  function present(o) {
    const parts = [];
    if (o.compile_error) parts.push(["is-error", `error ${place(o.compile_error)}: ${o.compile_error.message}`]);
    for (const w of o.warnings ?? []) parts.push(["is-warning", `warning ${place(w)}: ${w.message}`]);
    if (o.output) parts.push([null, o.output.replace(/\n$/, "")]);
    if (o.value !== undefined) parts.push(["is-value", `=> ${o.value}`]);
    if (o.error) parts.push(["is-error", o.line ? `error ${place(o)}: ${o.error}` : `error: ${o.error}`]);
    if (parts.length === 0) parts.push([null, "(The program printed nothing.)"]);
    show(parts);
  }

  // Sends the program. Gives the answer, or shows why there is none.
  async function send(path, sent, sorry) {
    try {
      const answer = await fetch(path, { method: "POST", headers: { "X-Tour": "1", "Content-Type": "text/plain; charset=utf-8" }, body: sent });
      if (answer.ok) return await answer.json();
      sorry(answer.status === 413 ? "This program is too long for the tour." : (await answer.text()) || `The server answered ${answer.status}.`);
    } catch {
      sorry("The server cannot be reached. Check your connection and try again.");
    }
    return null;
  }

  // At the bottom: what the compiler makes of the program.
  const compiled = document.getElementById("compiled");
  const kinds = [document.getElementById("show-erlang"), document.getElementById("show-rust")];
  let kind = null;
  // The last answer, and the program it is for.
  let made = { for: null, answer: null };

  async function showCompiled() {
    for (const k of kinds) k.setAttribute("aria-expanded", k === kind);
    compiled.hidden = kind === null;
    if (kind === null) return;
    const sent = program();
    if (made.for !== sent) {
      made = { for: sent, answer: null };
      compiled.replaceChildren(span("t-comment", "Compiling..."));
      const answer = await send("/compile", sent, (why) => {
        if (made.for !== sent) return;
        made.for = null;
        compiled.replaceChildren(span("is-error", why));
      });
      if (!answer || made.for !== sent) return;
      made.answer = answer;
    }
    const a = made.answer;
    if (!a || kind === null) return;
    compiled.scrollTo(0, 0);
    if (a.compile_error) {
      compiled.replaceChildren(span("is-error", `error ${place(a.compile_error)}: ${a.compile_error.message}`));
    } else if (a.error) {
      compiled.replaceChildren(span("is-error", a.error));
    } else if (kind === kinds[0]) {
      compiled.replaceChildren(paintCompiled(a.erlang, ERLANG));
    } else {
      const none = "// This program has no pure functions. Only those are compiled to Rust;\n// all the rest becomes Erlang.";
      compiled.replaceChildren(paintCompiled(a.rust ?? none, RUST));
    }
  }
  for (const k of kinds) {
    k.addEventListener("click", () => {
      kind = kind === k ? null : k;
      showCompiled();
    });
  }

  async function start() {
    if (run.disabled) return;
    run.disabled = true;
    output.classList.add("running");
    // A `// file:` line that the visitor wrote starts a file.
    if (split(program()).length !== files.length) load(program());
    const sent = program();
    const outcome = await send("/run", sent, (why) => show([["is-error", why]]));
    if (outcome) {
      present(outcome);
      const at = outcome.compile_error ?? outcome;
      // (If the code went on changing, the line may be another one now.)
      const file = at.line && program() === sent && files.find((f) => f.file === (at.file ?? MAIN) && f.version === (at.version ?? null));
      mark(file || null, at.line ?? 0);
      if (file) select(file);
    }
    run.disabled = false;
    output.classList.remove("running");
    if (kind) showCompiled();
  }

  // (execCommand keeps the browser's undo.)
  const insert = (text) => document.execCommand("insertText", false, text);
  let leaving = false;
  function type(e) {
    const area = e.currentTarget;
    if (e.key === "Enter" && (e.ctrlKey || e.metaKey)) {
      e.preventDefault();
      start();
    } else if (e.key === "Escape") {
      // Escape, then Tab, leaves the editor with the keyboard.
      leaving = true;
      return;
    } else if (e.key === "Tab" && !leaving && !e.shiftKey && !e.ctrlKey && !e.altKey && !e.metaKey) {
      e.preventDefault();
      insert("    ");
    } else if (e.key === "Enter" && !e.isComposing && !e.shiftKey && !e.altKey) {
      const before = area.value.slice(0, area.selectionStart);
      const line = before.slice(before.lastIndexOf("\n") + 1);
      e.preventDefault();
      insert("\n" + line.match(/^ */)[0] + (/[{([]\s*$/.test(line) ? "    " : ""));
    }
    leaving = false;
  }
  run.addEventListener("click", start);
  reset.addEventListener("click", () => {
    try {
      sessionStorage.removeItem(key);
    } catch {}
    load(original);
    output.textContent = shown;
    if (kind) showCompiled();
    open.area.focus();
  });

  let saved = null;
  try {
    saved = sessionStorage.getItem(key);
  } catch {}
  load(saved ?? original);
}
