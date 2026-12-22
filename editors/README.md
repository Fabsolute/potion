# Potion editor support

Potion support for the [Zed](https://zed.dev) editor: syntax highlighting, formatting, live compiler errors and warnings, completion, go-to-definition, references and rename.

| Directory | What it is |
|---|---|
| `tree-sitter-potion/` | Tree-sitter grammar and queries (highlighting, indentation, brackets, outline, text objects). This is a git repository of its own, because Zed builds grammars from a git commit. |
| `potion-fmt/` | The formatter (`potion-fmt`). It keeps comments, and it refuses to write output whose tokens differ from the input. |
| `potion-lsp/` | The language server (`potion-lsp`). It embeds the compiler's lexer, parser, name resolution and type checker. |
| `zed/potion/` | Zed extension: the language and its grammar. It has no Rust code and installs right away. |
| `zed/potion-lsp/` | Zed extension that starts `potion-lsp`. It is written in Rust and compiled to WebAssembly, so it needs rustup. |
| `zed/sync.sh` | Copies the queries into `zed/potion` and sets the grammar's `rev` after a grammar commit. |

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

- Highlighting for the whole language: modules, `pure` and `export`, `namespace` and `use`, `extern` and `extern elixir` modules with `as` aliases, `unchecked`, Elixir names ending in `?` or `!`, casts such as `(int) x`, atoms, strings with escapes, lists and the built-in types.
- Indentation, bracket matching, auto-closing brackets and quotes.
- An outline of modules and functions, with signatures.
- Text objects for functions and comments, for Vim mode.

### Formatter

- Four-space indentation, one statement per line, consistent spacing around operators, after commas and after `:`.
- Keeps comments and blank lines between declarations. It keeps line breaks the author put inside a statement and indents them as continuation lines.
- A trailing comment after code stays on that line, separated by a single space, so comments aligned into a column lose that alignment.
- A file that does not tokenize, or has unbalanced brackets, is left untouched and the error is reported.

### Language server

- **Diagnostics:** the compiler's errors and warnings as you type. Warnings cover unused functions (greyed out) and unused or unknown `use` lines. An invalid `potion.toml` is reported on the file.
- **Go to definition** (`F12`, or `cmd`-click): local variables, parameters and functions, `Module.function` calls into other files, dotted names such as `System.Math.cube`, short names through `use`, and extern modules and functions, including those shared from another file of the project.
- **Find references** (`alt-shift-f12`) and **highlight**: across every file of the project for modules and their functions.
- **Rename** (`F2`): variables, functions and modules across the project. Renaming an extern module or extern function never changes the Erlang or Elixir name it calls. It edits the `as` alias, or adds `as NewName` when there is none. Renaming a module outside a `potion.toml` project is refused, because there the module is found by its file name.
- **Completion:** keywords, types, functions of the file, modules usable by their short name, namespaces after `use` and after `Namespace.`, and after `Module.` the module's exported functions (or an extern module's declared functions).
- **Outline** and **formatting**, as described above.

### Projects

A folder with a `potion.toml` is a project. The server finds modules by their contents in the project's source directories and shares `export` extern declarations between files. Without a `potion.toml`, the project is the file's folder and its subfolders, and modules are found as `Name.potion` or `Namespace/Name.potion`.

The server reloads the project when a `.potion` file is saved or a `potion.toml` changes.

## Development

### After changing the grammar

```bash
cd editors/tree-sitter-potion
npm install            # first time only: installs the tree-sitter CLI
npx tree-sitter generate && npx tree-sitter test
git commit -am "Describe the change"
../zed/sync.sh         # copies the queries and updates rev in zed/potion/extension.toml
```

Then in Zed open Extensions and click **Rebuild** on Potion.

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

### Git

`editors/tree-sitter-potion` is a nested git repository. Running `git add .` in the main repository records it as an embedded repository without its files. To avoid that, add `editors/tree-sitter-potion/` to the main repository's `.gitignore`, or move the grammar to a repository of its own and point `zed/potion/extension.toml` at it.

## Troubleshooting

- **Logs:** run `zed: open log` from the command palette, or read `~/Library/Logs/Zed/Zed.log`.
- **"Failed to install dev extension: compiling Rust extension":** rustup or the `wasm32-wasip2` target is missing (see step 3). Restart Zed after installing it, so Zed sees the new `PATH`.
- **No diagnostics or completion:** check that `potion-lsp` is on your `PATH` or in `~/.local/bin`, then run `editor: restart language server`.
- **Highlighting does not match the newest syntax:** run `zed/sync.sh` after the last grammar commit, then click **Rebuild** on the Potion extension.
- **New syntax is reported as an error:** the installed `potion-lsp` is older than the compiler. Reinstall it with `--force`.
