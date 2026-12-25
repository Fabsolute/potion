// Colours Potion code, makes the lesson's textarea an editor, and runs it.
"use strict";

const KEYWORDS = new Set(
  ("after as assert break call cast const continue defer else export extern elixir false for function idle_timeout if in inline interface " +
    "let manual match migrate module namespace native partial pattern pure raise receive receives return rust server spawn spawn_link struct " +
    "supervisor test true try type unchecked use while").split(" "),
);
const TYPES = new Set("atom bool bytes float int int64 json list map number pid ref regex stream string task unknown void".split(" "));
// A sigil's text has no `${...}`; of an ordinary string this finds only the quote.
const TOKEN = /(\/\/[^\n]*)|(\br"(?:\\.|[^"\\\n])*(?:"[a-z]*)?)|(")|(#(?:"[^"\n]*"?|[A-Za-z_]\w*[?!]?))|(\b\d[\w]*(?:\.\d\w*)?)|([A-Za-z_]\w*)|([{}\n])/g;
// In a regex: an escape or a class ([a-z]), or a sign with a meaning.
const REGEX_PART = /(\\.|\[\^?\]?(?:\\.|[^\]\\])*\])|(\(\?(?:<?[=!]|:|P?<\w+>)|\{\d+(?:,\d*)?\}|[()|*+?^$.])/g;
// Text up to the string's end, a `${`, or the line's end.
const STRING_TEXT = /(?:\\.|\$(?!\{)|[^"\\\n$])*/y;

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
 *  string's `${...}`, before its `}` or the line's end. */
function paintCode(code, at, out, inHole) {
  const token = new RegExp(TOKEN);
  let end = at;
  let depth = 0;
  token.lastIndex = at;
  for (let m; (m = token.exec(code)); ) {
    const [text, comment, sigil, quote, atom, number, word, mark] = m;
    if (mark) {
      if (inHole && (mark === "\n" || (mark === "}" && depth === 0))) {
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
    let kind = comment ? (/^\/\/ (?:file: |version )/.test(text) && /(?:^|\n)$/.test(code.slice(0, m.index)) ? "part" : "comment") : atom ? "atom" : number ? "number" : null;
    if (word) kind = KEYWORDS.has(word) || (word === "sql" && code[m.index + 3] === '"') ? "keyword" : (TYPES.has(word) && code[m.index - 1] !== ".") || /^[A-Z]/.test(word) ? "type" : null;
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
  let from = start;
  let at = start + 1;
  for (;;) {
    STRING_TEXT.lastIndex = at;
    at += STRING_TEXT.exec(code)[0].length;
    if (!code.startsWith("${", at)) {
      if (code[at] === '"') at++;
      // (A lone `\` at the line's end is left for the caller.)
      out.append(span("t-string", code.slice(from, at)));
      return at;
    }
    if (at > from) out.append(span("t-string", code.slice(from, at)));
    out.append(span("t-hole", "${"));
    at = paintCode(code, at + 2, out, true);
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

for (const code of document.querySelectorAll("code.language-potion")) {
  code.replaceChildren(paint(code.textContent));
}

const area = document.getElementById("code");
if (area) lesson(area);

function lesson(area) {
  const behind = area.previousElementSibling;
  const run = document.getElementById("run");
  const reset = document.getElementById("reset");
  const output = document.getElementById("output");
  const original = area.value;
  const shown = output.textContent;
  const key = `potion-tour:${location.pathname}`;
  let wrongLine = 0;

  // What the visitor wrote stays while the tab is open.
  try {
    area.value = sessionStorage.getItem(key) ?? original;
  } catch {}

  function draw() {
    const lines = document.createDocumentFragment();
    if (wrongLine > 0) {
      const all = area.value.split("\n");
      const before = all.slice(0, wrongLine - 1).join("\n") + (wrongLine > 1 ? "\n" : "");
      const wrong = span("wrong", "");
      wrong.append(paint(all[wrongLine - 1] || " "));
      lines.append(paint(before), wrong, paint(["", ...all.slice(wrongLine)].join("\n")));
    } else {
      lines.append(paint(area.value));
    }
    // The last line needs something in it to have a height.
    lines.append("\n ");
    behind.replaceChildren(lines);
    follow();
    reset.hidden = area.value === original;
  }
  function follow() {
    behind.scrollTop = area.scrollTop;
    behind.scrollLeft = area.scrollLeft;
  }
  function changed() {
    wrongLine = 0;
    draw();
    try {
      if (area.value === original) sessionStorage.removeItem(key);
      else sessionStorage.setItem(key, area.value);
    } catch {}
  }

  function show(parts) {
    output.replaceChildren(...parts.flatMap(([kind, text]) => [kind ? span(kind, text) : text, "\n"]));
  }
  // The same text as `as_text` in src/lessons.rs.
  function present(o) {
    const parts = [];
    if (o.compile_error) parts.push(["is-error", `error on line ${o.compile_error.line}: ${o.compile_error.message}`]);
    for (const w of o.warnings ?? []) parts.push(["is-warning", `warning on line ${w.line}: ${w.message}`]);
    if (o.output) parts.push([null, o.output.replace(/\n$/, "")]);
    if (o.value !== undefined) parts.push(["is-value", `=> ${o.value}`]);
    if (o.error) parts.push(["is-error", o.line ? `error on line ${o.line}: ${o.error}` : `error: ${o.error}`]);
    if (parts.length === 0) parts.push([null, "(The program printed nothing.)"]);
    show(parts);
    wrongLine = o.compile_error?.line ?? o.line ?? 0;
    draw();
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

  // The tabs: the program, and what the compiler makes of it.
  const source = document.getElementById("source");
  const compiled = document.getElementById("compiled");
  const tabs = [...document.querySelectorAll('[role="tab"]')];
  let open = "tab-potion";
  // The last answer, and the program it is for.
  let made = { for: null, answer: null };

  function select(id) {
    open = id;
    for (const tab of tabs) {
      tab.setAttribute("aria-selected", tab.id === id);
      tab.tabIndex = tab.id === id ? 0 : -1;
    }
    source.hidden = id !== "tab-potion";
    compiled.hidden = id === "tab-potion";
    if (!compiled.hidden) {
      compiled.setAttribute("aria-labelledby", id);
      showCompiled();
    }
  }
  async function showCompiled() {
    const sent = area.value;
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
    if (!a || open === "tab-potion") return;
    compiled.scrollTo(0, 0);
    if (a.compile_error) {
      compiled.replaceChildren(span("is-error", `error on line ${a.compile_error.line}: ${a.compile_error.message}`));
    } else if (a.error) {
      compiled.replaceChildren(span("is-error", a.error));
    } else if (open === "tab-erlang") {
      compiled.replaceChildren(paintCompiled(a.erlang, ERLANG));
    } else {
      const none = "// This program has no pure functions. Only those are compiled to Rust;\n// all the rest becomes Erlang.";
      compiled.replaceChildren(paintCompiled(a.rust ?? none, RUST));
    }
  }
  for (const tab of tabs) {
    tab.addEventListener("click", () => select(tab.id));
    tab.addEventListener("keydown", (e) => {
      const step = { ArrowRight: 1, ArrowLeft: -1 }[e.key];
      if (!step) return;
      const next = tabs[(tabs.indexOf(tab) + step + tabs.length) % tabs.length];
      select(next.id);
      next.focus();
    });
  }

  async function start() {
    if (run.disabled) return;
    run.disabled = true;
    output.classList.add("running");
    const sent = area.value;
    const outcome = await send("/run", sent, (why) => show([["is-error", why]]));
    if (outcome) {
      // An error is marked in the program.
      if (outcome.compile_error || outcome.line) select("tab-potion");
      present(outcome);
      // The code went on changing: the line may be another one now.
      if (area.value !== sent) changed();
    }
    run.disabled = false;
    output.classList.remove("running");
  }

  // (execCommand keeps the browser's undo.)
  const insert = (text) => document.execCommand("insertText", false, text);
  let leaving = false;
  area.addEventListener("keydown", (e) => {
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
  });
  area.addEventListener("input", changed);
  area.addEventListener("scroll", follow);
  run.addEventListener("click", start);
  reset.addEventListener("click", () => {
    area.value = original;
    changed();
    select("tab-potion");
    output.textContent = shown;
    area.focus();
  });

  area.parentElement.classList.add("painted");
  draw();
}
