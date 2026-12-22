# Potion editor support

Potion support for the [Zed](https://zed.dev) editor: syntax highlighting, formatting, live compiler errors and warnings, completion, go-to-definition, references and rename.

| Directory | What it is |
|---|---|
| `tree-sitter-potion/` | Tree-sitter grammar and queries (highlighting, indentation, brackets, outline, text objects). Zed builds it from a commit of this repository. |
| `potion-fmt/` | The formatter (`potion-fmt`). It keeps comments, and it refuses to write output whose tokens differ from the input. |
| `potion-lsp/` | The language server (`potion-lsp`). It embeds the compiler's lexer, parser, name resolution and type checker. |
| `zed/potion/` | Zed extension: the language and its grammar. It has no Rust code and installs right away. |
| `zed/potion-lsp/` | Zed extension that starts `potion-lsp`. It is written in Rust and compiled to WebAssembly, so it needs rustup. |
| `zed/sync.sh` | Copies the queries into `zed/potion` and points the extension at the last commit that changed the grammar. |

## Installation

### 1. Install the tools

From the repository root:

```bash
cargo install --path editors/potion-fmt --root ~/.local
```

```bash
cargo install --path editors/potion-lsp --root ~/.local
```

`~/.local/bin` must be on your `PATH`. The Zed extension also looks for `~/.local/bin/potion-lsp` directly when the binary is not on Zed's `PATH`.

### 2. Highlighting

In Zed, open Extensions (`cmd-shift-x`), choose **Install Dev Extension** and select the `editors/zed/potion` folder.

`.potion` files are now highlighted. Indentation, bracket matching, the outline (`cmd-shift-o`) and line comments (`cmd-/`) work too.

### 3. Language server

Zed compiles extensions that contain Rust to the `wasm32-wasip2` target, which needs rustup. Homebrew's `rust` package does not include that target.

```bash
brew install rustup
```

```bash
export PATH="$(brew --prefix rustup)/bin:$PATH"   # also add this line to ~/.zshrc
```

```bash
rustup default stable && rustup target add wasm32-wasip2
```

Restart Zed, then choose **Install Dev Extension** again and select `editors/zed/potion-lsp`.

### 4. Formatting

With the language server installed, **Format** (`cmd-shift-i`) and format on save use `potion-fmt` through the server. To format on save, add this to Zed's settings (`cmd-,`):

```json
"languages": {
  "Potion": {
    "format_on_save": "on"
  }
}
```

Without the language server, run `potion-fmt` as an external formatter instead:

```json
"languages": {
  "Potion": {
    "formatter": { "external": { "command": "potion-fmt", "arguments": [] } },
    "format_on_save": "on"
  }
}
```

On the command line, `potion-fmt` formats stdin to stdout. `potion-fmt --check FILE...` lists the files that are not formatted and exits with a non-zero status.

## Features

### Highlighting and editing

- Highlighting for the whole language: modules, `pure` and `export`, `namespace` and `use`, `extern` and `extern elixir` modules with `as` aliases, `unchecked`, Elixir names ending in `?` or `!`, casts such as `(int) x`, atoms, strings with escapes, lists, tuples and maps, spreads, union types, generics (`function first<T>(...)`, `type Pair<T> = ...`, `Result<int, string>`) and `type` declarations, `match` with guards, `?`, `let ... else`, all patterns, and the built-in types.
- Indentation, bracket matching, auto-closing brackets and quotes.
- An outline of modules and functions, with signatures.
- Text objects for functions and comments, for Vim mode.

### Formatter

- Four-space indentation, one statement per line, consistent spacing around operators, after commas and after `:`.
- Keeps comments and blank lines between declarations. It keeps line breaks the author put inside a statement and indents them as continuation lines.
- `match` bodies get one arm per line. Map literals are told apart from blocks, and `...`, `..` and `?` take no spaces.
- A trailing comment after code stays on that line and keeps its column when the code before it still fits, so comments aligned into a column stay aligned.
- A file that does not tokenize, or has unbalanced brackets, is left untouched and the error is reported.

### Language server

- **Diagnostics:** the compiler's errors and warnings as you type. Warnings cover unused functions (greyed out) and unused or unknown `use` lines. An invalid `potion.toml` is reported on the file.
- **Go to definition** (`F12`, or `cmd`-click): local variables, parameters and functions, names bound by patterns (`let`, `match` arms, pattern parameters), `type` declarations, `Module.function` calls into other files, dotted names such as `System.Math.cube`, short names through `use`, and extern modules and functions, including those shared from another file of the project.
- **potion.lock:** coloured as TOML, like `Cargo.lock`, with the grammar of Zed's TOML extension. No setting is needed.
- **Hover:** the type of a variable or parameter, as the compiler inferred it. Names bound by `let`, `match` and parameter patterns show the type narrowed by the pattern. Hovering a function shows its signature, and hovering a type name shows its definition. This also works for qualified types such as `Shop.Price` and for built-in types such as `Option`. Go to definition on a built-in type (`int`, `list`, `Option`) or a lib function (`List.first`) opens its source in `lib/`, from a copy written to the temporary folder. Hovers include the `//` comment above the declaration. When the file has a type error, names after the error show no type until it is fixed.
- **Structs:** go to definition, hover, references and rename work for structs of the same file and of other files of the project: a struct's name in constructions (`User(...)`), patterns and types, and its fields in named arguments (`age: 36`), patterns, `{...user, age: 37}` and field reads (`ada.age`). They also work for its functions in `User.guest()`, `ada.birthday()` and `ada.with_title`. Reads and dot calls are found through the types the compiler gives the variables, and through the declared return types of functions (`u.older().age`), so they need the file to type-check up to that point. After `ada.`, completion offers the fields and the functions that take the struct first. After `User.` it offers all of the struct's functions, and inside `User(` the field names.
- **Servers and supervisors:** the outline shows a server's state fields and its `call`/`cast`/`receive` handlers, and a supervisor's entries (`Counter() as Clicks;`, `Payments();`). Go to definition, hover, references and rename follow `Cache.start(items: ...)`, handlers called on a `server<Cache>` value (`cache.get(x)`), supervisor paths (`App.Clicks.add(1)`, `App.Ledger` through an unnamed nested supervisor, `App.PaymentsEu.Ledger` through a named one), an entry's server and named arguments, and an earlier sibling used as a value (`Gateway(ledger: Ledger)`), in the same file or from another file. After `cache.` completion offers the handlers without the state (a cast's result is left out, a call shows its reply). After `Cache.` it offers the server's functions, `start` and `start_detached`, and inside `Cache.start(` the field names. After `App.` it offers every path one step down and `start`; after `App.PaymentsEu.` the entries of that copy. Entries opened per key (`Cart(user_id: _)`, `manual Room(city: _, number: _)`) show their key in the outline and hover; `App.Cart(42).` offers the server's handlers and `App.Cart.` offers `find`, `keys`, `start` and `stop`. A `Topic<K, M>` (a supervisor entry such as `Topic<string, Rooms.ChatMsg>() as Chat`, a server field or a parameter) offers `join`, `leave`, `publish` and `members`.
- **Find references** (`alt-shift-f12`) and **highlight**: across every file of the project for modules and their functions.
- **Rename** (`F2`): variables, functions and modules across the project. Renaming an extern module or extern function never changes the Erlang or Elixir name it calls. It edits the `as` alias, or adds `as NewName` when there is none. Renaming a module outside a `potion.toml` project is refused, because there the module is found by its file name.
- **Completion:** keywords, types, functions of the file, modules usable by their short name, namespaces after `use` and after `Namespace.`, and after `Module.` the module's exported functions (or an extern module's declared functions).
- **Outline** and **formatting**, as described above.

### Projects

A folder with a `potion.toml` is a project. The server finds modules by their contents in the project's source directories and shares `export` extern declarations between files. Without a `potion.toml`, the project is the file's folder and its subfolders, and modules are found as `Name.potion` or `Namespace/Name.potion`.

The server reloads the project when a `.potion` file is saved or a `potion.toml` changes.

## Development

### After changing the grammar

Zed does not read the grammar from the working tree. It fetches the commit named by `rev` in `zed/potion/extension.toml` from this repository (`repository`) and builds the grammar in the `path` subfolder. So a grammar change reaches Zed only after it is committed:

```bash
cd editors/tree-sitter-potion
npm install            # first time only: installs the tree-sitter CLI
npx tree-sitter generate && npx tree-sitter test
git add . && git commit -m "Describe the change"
../zed/sync.sh         # copies the queries and sets rev to the last commit that changed the grammar
```

Commit the generated `src/` too, since Zed compiles `src/parser.c` and does not run `tree-sitter generate`. `sync.sh` changes `zed/potion/extension.toml` and the copied queries, so commit those as well. Then in Zed open Extensions and click **Rebuild** on Potion.

`repository` is a `file://` path to this checkout. If the repository moves, run `sync.sh` again. If it is published, `repository` can point at its URL instead.

### After changing the compiler

`potion-lsp` builds the compiler from the repository root as a library. When the language changes, update the grammar and the formatter, then reinstall:

```bash
cargo install --path editors/potion-lsp --root ~/.local --force
```

### Tests

```bash
cd editors/potion-fmt && cargo test
```

```bash
cd editors/potion-lsp && cargo test
```

```bash
cd editors/tree-sitter-potion && npx tree-sitter test
```

## Troubleshooting

- **Logs:** run `zed: open log` from the command palette, or read `~/Library/Logs/Zed/Zed.log`.
- **"Failed to install dev extension: compiling Rust extension":** rustup or the `wasm32-wasip2` target is missing (see step 3). Restart Zed after installing it, so Zed sees the new `PATH`.
- **No diagnostics or completion:** check that `potion-lsp` is on your `PATH` or in `~/.local/bin`, then run `editor: restart language server`.
- **Highlighting does not match the newest syntax:** commit the grammar, run `zed/sync.sh`, then click **Rebuild** on the Potion extension.
- **Zed cannot fetch the grammar:** `rev` must be a commit of the repository at `repository`. A commit that was amended or rebased away no longer exists there, so run `zed/sync.sh` again.
- **New syntax is reported as an error:** the installed `potion-lsp` is older than the compiler. Reinstall it with `--force`.
