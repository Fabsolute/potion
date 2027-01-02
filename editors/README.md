# Potion editor support

The formatter and the language server of Potion. They live beside the compiler because they are
built on its code.

| Directory | What it is |
|---|---|
| `potion-fmt/` | The formatter (`potion-fmt`). It keeps comments, and it refuses to write output whose tokens differ from the input. |
| `potion-lsp/` | The language server (`potion-lsp`). It embeds the compiler's lexer, parser, name resolution and type checker. |

The [grammar](https://github.com/potion-lang/tree-sitter-potion) and the [extensions for Zed](https://github.com/potion-lang/zed-potion), with how
to install them, have repositories of their own.

## Installation

From the repository root:

```bash
cargo install --path editors/potion-fmt --root ~/.local
```

```bash
cargo install --path editors/potion-lsp --root ~/.local
```

`~/.local/bin` must be on your `PATH`.

On the command line, `potion-fmt` formats stdin to stdout. `potion-fmt --check FILE...` lists the files that are not formatted and exits with a non-zero status.

## Features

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

The server reloads the project when a `.potion` file is saved or a `potion.toml` changes. It also asks the editor to watch the schema that the project's `[sql]` section names, so the errors of an open file follow a change to a `.sql` file.

## Development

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

- **New syntax is reported as an error:** the installed `potion-lsp` is older than the compiler. Reinstall it with `--force`.
