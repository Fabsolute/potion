# Command line

```text
potion build [<file.potion>...] [-o <dir>] [-I <dir>] [--emit-erl] [--keep-abstr] [--no-nif] [--beam-fallback] [--clean]
potion check [<file.potion>...] [-o <dir>] [-I <dir>] [--no-nif] [--beam-fallback]
potion run   <file.potion | Module> <function> [erlang-term-args...] [-o <dir>] [-I <dir>] [--name <node>]
potion test  [<file.potion>[:<line>]...] [--require-tests] [-o <dir>] [-I <dir>]
potion doc   [<file.potion>...] [-o <dir>] [-I <dir>]
potion repl  [<file.potion>...] [--no-start] [-I <dir>]
potion migrate
potion start [--watch] [--name <node>]
potion release [--target linux-x64|linux-arm64] [--clean]
potion package [--lib] [-o <dir>]
potion publish [--lib] [--dry-run]
potion deps  [update | --locked]
potion --version
potion help
```

A command refuses an option it does not take, and a word it has no use for
(`potion check --nonsense`): it says which options it takes, does nothing,
and exits with 1.

## Commands

- `build` compiles the given files, and the Potion modules they call, to
  `.beam` files (and `.so` files for pure functions). In a project, without
  files, it compiles the whole project, its Erlang and Elixir files, and
  fetches missing Hex packages. A module whose generated code is the same as
  in the last build is not compiled again, and one that has not changed, nor
  what it uses, is not even checked again; `--clean` deletes what earlier
  builds made and compiles everything anew (Hex packages stay; `test` and
  `release` take it too).
- `check` type-checks only, prints warnings, and writes no code.
- `--name shop@10.0.0.5` (`start`, `run`) starts the VM as a node of that
  name, which other nodes reach with `Node.connect` and `App.on(node)`;
  without it the program is no node. See [Nodes](nodes.md).
- `migrate` builds the project, then applies the files of its `[sql]`
  schema that the database has not had yet, each in a transaction, through
  the database entry of its supervisors (only that entry is started). See
  [Applying the schema](sql.md#applying-the-schema-potion-migrate); in a
  release it is `bin/<name> migrate`.
- `run` builds, then starts a fresh Erlang VM, calls the function and prints
  the result with `~tp`. Arguments are Erlang terms, written as in Erlang
  source:

  ```bash
  potion run examples/Math.potion fact 5
  potion run examples/Interop.potion chars '<<"hi">>'
  potion run examples/Interop.potion total 10
  cd examples/namespaces && potion run System.Math square 5
  ```

  Options are taken before and after the arguments. After `--`, everything
  goes to the function: `potion run examples/Math.potion fact -- 5`.

  In a project the first argument is a module name, full name for modules in
  a namespace. Outside a project it is a file, and the file's module runs.
  In a project, the [`config` function](projects.md#settings-of-applications)
  runs first, and the `sys_config` file is passed to the VM (also for
  `start`, `test` and `repl`).
- `test` builds the tests into `<output>/test` and runs them (see
  [tests](#tests)).
- `doc` writes HTML pages of the exported declarations (see
  [documentation](#documentation)).
- `repl` opens the interactive prompt (see [the prompt](#the-prompt)).
- `package` writes the project's Hex package to
  `_build/package/<name>-<version>` (or `-o <dir>`) and lists its files:
  its sources, the generated Erlang code, `.app.src` and `rebar.config`
  (see [Potion packages](projects.md#potion-packages)). `--lib` writes
  `potion_lib`, the lib (its Potion sources too) and the run time as Erlang
  code, with the compiler's version. Nothing is uploaded.
- `publish` builds the package as `package` does, lists its files, its
  description, licenses, links and dependencies, and asks
  `Publish geo_tools 0.1.0 to Hex? [y/N]`. Only `y` or `yes` goes on (no
  answer is a no). Then Elixir's Mix fetches the package's dependencies and
  uploads the package with its documentation (`potion doc`); Mix asks for
  the Hex login. `--dry-run` asks nothing and sends nothing: Mix builds
  the Hex tarball offline, `_build/package/<name>-<version>.tar`. `--lib`
  publishes `potion_lib` (without documentation). If `potion_lib` of this
  Potion is not on Hex yet, `publish` says so and uploads nothing: it must
  be published first.
- `deps` fetches and compiles the project's Hex packages; `deps update` moves
  them to the newest versions the requirements allow, and lets the next build
  do the same for the Rust crates.
- `--locked` (`deps`, `build`, `test`, `release`) is for CI: where the
  command would change `potion.lock`, it stops with an error that names the
  packages, and the file stays as it is. `deps` checks the Hex packages;
  the Rust crates are checked where native code is built, by the other three.
- `--version` (or `-V`) shows the compiler's version and the commit it was
  built from, the system it was built for, and the Erlang it runs. Add it to
  a bug report:

  ```text
  potion 0.1.0 (c3df3c0f6aae)
  target: x86_64-unknown-linux-gnu
  Erlang/OTP: 29.2.1
  ```

  A compiler built from changed sources says `with local changes`, one built
  outside the git repository `commit unknown`; both add `sources` and a
  number that is the same for the same sources.

## Tests

`potion test` runs every test of the project ([test files and the `test/`
folder](language.md#tests)), or those of the given files:

```bash
potion test                          # all of them
potion test src/bank.test.potion     # one test file
potion test src/bank.potion          # the tests in src/bank.test.potion
potion test src/bank.test.potion:12  # the test at line 12 (or last before it)
potion test --require-tests          # all of them; an error when there are none
```

```text
PASS  Bank: refuses a negative amount

FAIL  Bank: takes the fee too
 --> src/bank.test.potion:4:9
  |
4 |         assert with_fee(30) == 32;
  |
  left:  31
  right: 32

2 tests, 1 failed
```

- It works outside a project too, on the given files.
- The tests are built into `<output>/test` (`_build/test`), apart from the
  program. A test file that does not compile fails `potion test` (and
  `potion check`), never `potion build`.
- The Hex packages' applications are started and the `[env]` files read,
  as for `potion run`; the project's `[application]` is not started.
- A failure shows where: the `assert`, the line of the error, or the test
  for a linked crash or a test still running after 60 seconds (it is
  stopped). What the tests print appears as they run.
- The exit code is 1 when a test fails or a file does not compile. With no
  tests to run, it says so and exits with 0, or with 1 when
  `--require-tests` is given: use that in CI, where finding no tests is
  most likely a mistake.

## Documentation

`potion doc` checks the project (or the given files and the modules they
call) and writes HTML pages of its declarations to `doc/` next to
`potion.toml` (`doc/` in the current directory outside a project, or
`-o <dir>`):

```bash
cd examples/geo_tools && potion doc   # wrote .../doc/index.html (9 declarations)
```

- `index.html` is the front page: the project's `README.md`, then every
  declaration with the first sentence of its documentation.
- Each module, struct, server, supervisor and interface has a page
  (`GeoTools.Area.html`): how it is declared (a supervisor with its
  children), its documentation, and its exported types, patterns (with
  their shapes), `call`s, `cast`s and functions, each with its signature in
  Potion and its documentation.
  Items without documentation are listed too; private ones never are, nor
  the lib's modules, nor test files.
- The documentation is Markdown (see
  [documentation comments](language.md#documentation-comments)). A name in
  backticks that has a page or an item, `` `Area` ``, `` `Area.square` ``
  (the end of the full name is enough when it is the only match) or an
  item of the same page, `` `square` ``, is a link; so are the names of
  documented declarations, types and patterns in signatures.
- Every page has a search box (`/` focuses it): it looks through the names
  and the first sentences. The pages need no server: open
  `doc/index.html`.

## The prompt

`potion repl` reads Potion a line at a time and shows each value with its
type:

```text
$ potion repl
potion> let xs = [3, 1, 2]
[3, 1, 2] : list<int>
potion> List.sort(xs) |> List.map((x) -> x * 10)
[10, 20, 30] : list<int>
potion> struct User(name: string, age: int = 36) {}
potion> User(name: "Ada")
User(name: "Ada", age: 36) : User
```

- In a project it builds the project, starts its `[application]` (not with
  `--no-start`) and reads its `[env]` files, as `potion run` does; if the
  build fails, its errors are shown and the prompt does not open. Outside a
  project the lib is there, and the given files with the modules they call
  (`potion repl Math.potion`). Every lib module can be used.
- An input is an expression, statements (`let`, `const`, assignments,
  `if`, `for`, `while`, `match`, ...) or a declaration (`function`, `type`,
  `struct`, `module`, `server`, `supervisor`, `interface`, `use`,
  `extern`). Its last `;` may be left out. While a bracket is open the
  input goes on at a `...>` line (an empty line does not end it; Ctrl-C
  drops it).
- It is checked as in a file: only exported functions of modules can be
  called, and the types must agree. There are no warnings at the prompt.
- Variables live on from input to input. A second `let n` (or `const n`)
  replaces the first, also with another type; assigning keeps the usual
  rules (the same type, no assigning a `const`). A lambda, a `spawn { }` or
  a call sees the value a variable has at that input, without `as const`.
- A second declaration of a function, type, struct, module, ... replaces
  the first (a `type` with another number of type arguments stands beside
  it). Functions declared at the prompt cannot use its variables, as
  in a file; their `pure` functions run as BEAM code (the project's stay
  native). `extern rust`, `partial`, `namespace`, `self()` and `receive`
  are for files (`self()` and `receive` work inside `spawn { }`), and so
  are `test` blocks and `assert`.
- A value is shown in Potion's notation with its type (dimmed on a
  terminal): `(3, 1003) : (int, int)`. A `let` or `const` shows its value
  too; an input with no value (`void`) shows nothing. Pids and functions,
  which have no literal, show as `<pid 0.95.0>` and `<function>`; a long
  value is cut with `...`.
- A compile error is shown as in a file, without a path; a run-time error
  as its class and text (`error: badarith`). After any error, also the end
  of a linked process (which is told when it happens), the prompt and its
  variables stay.
- Each input runs in a process of its own that lives on after it, the
  owner of the servers, tasks and linked processes it started; the
  modules of earlier inputs stay loaded, for their lambdas.

| Key or command | Does |
|---|---|
| `/type <expr>` | shows the type of the expression, without running it |
| `/reload` | builds the changed files and loads them, as [`potion start --watch`](projects.md#potion-start---watch) does: servers keep their state. A build that fails changes nothing. Then a variable whose struct changed, and a declaration that no longer compiles, is dropped, with a message |
| `/help` | the commands |
| `/quit`, Ctrl-D | leaves |
| Ctrl-C | stops the running input only (or drops the one being typed) |
| arrow keys | move in the line and through earlier inputs, kept in `~/.potion_history` (`POTION_HISTORY` names another file; empty: none) |

With its input from a pipe or a file, the prompt shows no prompts and
keeps no history: `potion repl < session.txt`.

## Options

| Option | Meaning |
|---|---|
| `-o <dir>` | output directory (default `_build`, or the project's `build.output`) |
| `-I <dir>` | extra directory to search for modules and shared externs (repeatable) |
| `--emit-erl` | also write the generated code as readable Erlang (`Potion.<Module>.erl`) |
| `--keep-abstr` | keep the Erlang abstract format file that Erlang compiled (`Potion.<Module>.abstr`) |
| `--clean` | delete what earlier builds made first (`build`, `test`, `release`) |
| `--locked` | stop with an error where `potion.lock` would change (`deps`, `build`, `test`, `release`) |
| `--require-tests` | fail when there is no test to run (`test`) |
| `--name <node>` | start the VM as a node of that name (`run`, `start`) |
| `--watch` | load each saved change into the running program (`start`) |
| `--target <target>` | package for `linux-x64` or `linux-arm64` (`release`) |
| `--no-start` | do not start the project's `[application]` (`repl`) |
| `--lib` | the package is `potion_lib` (`package`, `publish`) |
| `--dry-run` | build the Hex tarball, send nothing (`publish`) |
| `--no-nif` | build no Rust; pure functions run as BEAM code |
| `--beam-fallback` | also compile pure functions to BEAM code, used when the native code cannot produce a result |

In a project, the output directory, `beam_fallback` and `no_nif` come from
`potion.toml` unless given on the command line.

## Environment

| Variable | Default | Used for |
|---|---|---|
| `ERLC` | `erlc` | compiling a project's `.erl` files |
| `ERL` | `erl` | compiling `.beam` files, `potion run`, `potion test`, `potion repl` |
| `POTION_HISTORY` | `~/.potion_history` | the prompt's history (empty: none) |
| `CARGO` | `cargo` | building NIFs |
| `MIX` | `mix` | Hex packages |
| `ELIXIRC` | `elixirc` | a project's `.ex` files |
| `ELIXIR` | `elixir` | finding Elixir's libraries |

## Output and messages

Errors and warnings show the file, line and column with the source line:

```text
error: `Math` is ambiguous: it can mean module `System.Math` or module `Legacy.Math`; write the full name
 --> src/App.potion:9:36
  |
9 |             Format.label("square", Math.square(x)),
  |                                    ^
```

A warning ends with its name, as in `[unused_use]`: `@Allow.unused_use` above
the line silences it (see [warnings](language.md#warnings)).

The exit code is 0 on success and 1 on any error.
