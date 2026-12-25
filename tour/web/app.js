// Colours Potion code, makes the lesson's textarea an editor, and runs it.
"use strict";

const KEYWORDS = new Set(
  ("after as break call cast const continue defer else export extern elixir false for function idle_timeout if in inline interface " +
    "let manual match module namespace native partial pattern pure raise receive receives return rust server spawn spawn_link struct " +
    "supervisor test true try type unchecked use while").split(" "),
);
const TYPES = new Set("atom bool bytes float int int64 list map number pid ref regex stream string task void".split(" "));
// A sigil's text has no `${...}`; of an ordinary string this finds only the quote.
const TOKEN = /(\/\/[^\n]*)|(\br"(?:\\.|[^"\\\n])*"?)|(")|(#(?:"[^"\n]*"?|[A-Za-z_]\w*[?!]?))|(\b\d[\w]*(?:\.\d\w*)?)|([A-Za-z_]\w*)|([{}\n])/g;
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
    let kind = comment ? "comment" : sigil ? "string" : atom ? "atom" : number ? "number" : null;
    if (word) kind = KEYWORDS.has(word) ? "keyword" : TYPES.has(word) || /^[A-Z]/.test(word) ? "type" : null;
    if (kind === null) continue;
    out.append(code.slice(end, m.index), span(`t-${kind}`, text));
    end = m.index + text.length;
  }
  out.append(code.slice(end));
  return code.length;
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

  async function start() {
    if (run.disabled) return;
    run.disabled = true;
    output.classList.add("running");
    const sent = area.value;
    try {
      const answer = await fetch("/run", { method: "POST", headers: { "X-Tour": "1", "Content-Type": "text/plain; charset=utf-8" }, body: sent });
      if (answer.ok) {
        const outcome = await answer.json();
        present(outcome);
        // The code went on changing: the line may be another one now.
        if (area.value !== sent) changed();
      } else if (answer.status === 413) {
        show([["is-error", "This program is too long for the tour."]]);
      } else {
        show([["is-error", (await answer.text()) || `The server answered ${answer.status}.`]]);
      }
    } catch {
      show([["is-error", "The server cannot be reached. Check your connection and press Run again."]]);
    } finally {
      run.disabled = false;
      output.classList.remove("running");
    }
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
    output.textContent = shown;
    area.focus();
  });

  area.parentElement.classList.add("painted");
  draw();
}
