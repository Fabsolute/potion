# Projects

A directory with a `potion.toml` is a project:

```toml
[project]
name = "shop"
version = "0.1.0"

[build]                  # optional; these are the defaults
source = ["src"]         # where .potion files are, subdirectories included
output = "_build"        # where .beam and .so files go
beam_fallback = false    # also compile pure functions to BEAM code
no_nif = false           # true: build no Rust; pure functions run on the BEAM
erlang = false           # true: also compile the .erl files in the source directories
elixir = false           # true: also compile the .ex files, and write Elixir bridges
compile_timeout = 1000   # milliseconds for each `@validates` call and `@embed` JSON file
rust = false             # true: the .rs files are Rust modules for `extern rust`

[dependencies]           # Hex packages
jason = "~> 1.4"
jsx = "~> 3.1"

[rust-dependencies]      # crates for `extern rust`, as in Cargo.toml
libm = "0.2"

[application]            # optional: the project is an OTP application
supervisor = "App"       # the supervisor it starts
config = "Settings.all"  # optional: the function that gives settings (see below)
sys_config = "config/sys.config"   # optional: settings the VM reads as it boots

[env]                    # optional: .env files for `potion run` and `potion start`
files = [".env", ".env.local"]

[release]                # optional: `potion release`
include_erlang = true    # put Erlang in the package (the default)

[sql]                    # needed by `sql"..."` queries (see sql.md)
dialect = "postgres"
schema = "migrations"    # a folder of .sql files, in name order, or one .sql file
migrate.database = "App.Db"   # optional: the entry `potion migrate` uses, of several

[warnings]               # optional
off = ["prefer_const"]   # warnings the project does not want
```

Unknown keys are errors. `no_nif = true` turns `beam_fallback` on unless it is
set; `no_nif = true` with `beam_fallback = false` is an error, because pure
functions would have no code at all. `compile_timeout` is for the code that
runs while compiling ([`@validates`](language.md) and JSON of `@embed`); the
project's own holds for its packages too.

## Building

In a project directory (or below it), `potion build` and `potion check`
without file arguments take every `.potion` file in the source directories,
and `potion run` takes a module name:

```bash
cd examples/shop
potion build
potion run ShoppingCart total 3 9.99
```

- Modules are found by the name they declare, not by file name:
  `src/cart.potion` may hold `module ShoppingCart`. The same full module name
  in two files is an error.
- Shared extern declarations are searched in the source directories only.
- Directories with their own `potion.toml`, hidden directories, `_build` and
  `target` are skipped.
- Modules removed from the project have their `.beam`, `.so` and bridge files
  deleted from the output directory on the next build.
- `potion doc` writes the project's documentation pages to `doc/`, next
  to `potion.toml`, with `README.md` as the front page (see
  [documentation](cli.md#documentation)).
- Test files (`bank.test.potion`) and the `test/` folder next to
  `potion.toml` are left out of `build`, `run`, `start` and `release`;
  `potion check` checks them and `potion test` builds them into
  `<output>/test` and runs them (see [tests](language.md#tests)).

Without a `potion.toml`, everything works on single files as described in
[the language](language.md#calling-other-modules).

## Warnings

The names in `off` under `[warnings]` are kinds of warnings that the whole
project does without. Each warning shows its name (`[prefer_const]`), and
[the language](language.md#warnings) lists them all; a name that is not one of
them is an error. For one place, write `@Allow.prefer_const` there.

```toml
[project]
name = "shop"
version = "0.1.0"

[warnings]
off = ["prefer_const", "growing_list"]
```

## Applications

With `[application] supervisor = "App"`, the project is an OTP application
named after `project.name` (which must then be lowercase letters, digits and
`_`). Without the section it is a library: nothing starts by itself.

- `potion build` also writes `<name>.app` into the output directory: the
  modules, the Hex packages' applications, and `App` as the application's
  top supervisor.
- `potion run Module function` starts the application first (its
  dependencies, then `App`), so the function can use `App`'s children
  without calling `App.start()`.
- `potion start` builds the project, starts the application and keeps
  running until stopped.
- `potion repl` builds the project, starts the application (not with
  `--no-start`) and opens the [prompt](cli.md#the-prompt), where `App`'s
  children can be called; `/reload` loads saved changes as
  `potion start --watch` does.
- From Erlang: `application:ensure_all_started(name)` with the output
  directory on the code path.

`App` must be a [supervisor](language.md#servers-and-supervisors) of the
project.

### `potion start --watch`

`potion start --watch` runs the application and loads each saved change
into it, without stopping it:

- On every save of a source file (a new file, or a new part of a `partial`
  declaration, included) or of potion.toml, the project is built again. A
  build that fails prints its errors, and the code that was running goes on
  running.
- Only the modules whose code changed are loaded. Each server of a changed
  module keeps its state, converted by the rules of
  [migrating state](language.md#migrating-state): fields that stay are kept,
  new fields get their defaults, removed ones are dropped, and `migrate`
  blocks run when potion.toml's `version` changes. A server whose state
  cannot be converted (a field's type changed with no `upgrade`, a new field
  without a default, a function value in the state) is restarted by its
  supervisor from its initial state; one with no supervisor
  (`Cache.start()`) is stopped. So is a server that stays busy for 10
  seconds. Each update says what happened to which servers.
- A changed supervisor starts its new children and stops the removed ones;
  the others are untouched.
- `spawn`ed processes go on running the code they were started with, and
  are closed when their code is replaced a second time.
- Native code (pure functions) is loaded too: each build of it has a module
  of its own (see [pure functions](pure-functions.md#how-it-is-built)).
- A change of `[dependencies]`, `[rust-dependencies]`, `[application]`, the
  project's name or `[build]` needs a restart: it is said, and nothing else
  happens. `.erl` and `.ex` files are not watched.
- A changed [`config` function](#settings-of-applications) or sys.config starts
  the program again in a new VM, with a message that says why.
- Ctrl-C stops the system.

## Files that go with the program

Files that a program reads while it runs (a mail's text, a site's images and
scripts) are in the folder `priv/`, next to `potion.toml`, as in every Erlang
and Elixir project:

```potion
module Mail {
    export function welcome(): Result<string, File.FileError> ->
        File.read(Application.priv(#shop, "mail/welcome.txt"));
}
```

- `Application.priv(#shop, path)` is the path of the file, for project `shop`;
  `Application.priv(#shop)` is the folder's. It raises when the application
  has no such folder. Erlang's `code:priv_dir(shop)` gives the folder too.
- `run`, `start` and `test` use the files where they are, so a change counts
  at once. `potion release` packs them, and `bin/<name> update` brings the
  new version's.
- A package has a `priv/` of its own, which `potion package` puts in it, and
  a project that uses it has the files without doing anything:
  `Application.priv(#geo_tools, ...)`. (In a release they are with the
  project's modules, where only `Application.priv` finds them.)
- `priv` is for "private to the application": nothing in it is sent to anyone
  unless the program does so, as with `Http.static` of
  [potion_web](https://github.com/potion-lang/web).

Example: [examples/geo_app](../examples/geo_app).

## Environment variables

Code reads environment variables with the lib's `Env` module, on the
machine it runs on, at the moment of the call (never at compile time):

```potion
server Database(password: string) {
    export call connected(state: Database): bool {
        return String.length(state.password) > 0;
    }
}

supervisor Store {
    // A missing DB_PASSWORD stops the supervisor (and the application) from starting.
    Database(password: Env.require("DB_PASSWORD"));
}

module Config {
    export function port(): int {
        return match (Env.get("PORT")) {
            Ok(text) -> Int.parse(text) ?? 8080,
            #none -> 8080,
        };
    }
}
```

- `Env.get(name)` is `#none` when the variable is not set. A variable set to
  nothing (`PORT=`) is set: `(#ok, "")`.
- `Env.require(name)` gives the value, or stops with the error
  `{missing_env, <<"DB_PASSWORD">>}`. In a supervisor's entry, that stops
  the supervisor from starting, so an application does not start without
  its settings.
- Values are always `string`s: `Int.parse` and `Float.parse` turn them into
  numbers. Pure functions cannot read them.

For development, `[env] files` lists `.env` files that `potion run` and
`potion start` read before starting the program. Without `[env]` no file is
read. The settings of applications (the program's own and its
dependencies') come from a [`config` function](#settings-of-applications).

```toml
[project]
name = "settings"

[env]
files = [".env", ".env.local"]
```

- Each variable becomes a real environment variable of the Erlang VM, so
  Erlang and Elixir libraries see it too.
- A variable already set on the machine wins over the files; between files,
  the later one wins (`.env.local` over `.env` above).
- Relative paths start at the folder of `potion.toml`; absolute paths work
  too. A missing file is skipped; when none of them exists, there is one
  warning.
- Each line is `NAME=value`, a comment starting with `#`, or empty
  (`export NAME=value` works too). A value may be in double quotes (with
  `\n`, `\t`, `\"` and `\\`) or in single quotes (taken as written), and a
  `#` comment may follow the closing quote. Unquoted, the value is the rest
  of the line without the spaces around it, `#` included. `${OTHER}` is
  not expanded.
- A line that is none of these is an error naming the file and the line:
  ``.env:2: expected `NAME=value`, found `not a setting` ``.

The [settings example](../examples/settings) reads a password, a port and a
greeting this way.

## Settings of applications

Erlang and Elixir libraries read their settings from their application's
environment (`application:get_env`). A function of the program gives them,
and potion.toml names it:

```potion
// file: src/Settings.potion
module Settings {
    export function all() -> {
        my_dep: [url: Env.require("DB_URL"), pool_size: 5, mode: #fast],
        logger: [level: #info],
    };
}
```

```toml
[project]
name = "shop"

[application]
supervisor = "App"
config = "Settings.all"
```

- It is an ordinary exported function without parameters, in any module of
  the project, with its full name in potion.toml (`Shop.Settings.all`). It
  may call others and use `if`. `supervisor` may be left out: a program
  without one can have settings too.
- It gives a map from applications to lists of their settings, usually
  [keyword lists](language.md#keyword-lists). Without a written return type
  it is a `map<atom, list<(atom, unknown)>>`, so the values are of any
  type.
- It runs once when the program starts, on the machine it starts on: after
  the `.env` files are read (so `Env` works) and before the dependencies
  start, in `potion run`, `potion start`, `potion test`, `potion repl` (also
  with `--no-start`) and in a [release](#releases). A failure stops the start
  with one line, such as ``error: the settings (`config` in potion.toml)
  failed: the environment variable DB_URL is not set``.
- The values are set with `application:set_env(..., [{persistent, true}])`,
  so loading the application later keeps them, and a key given by the
  function wins over the same key of a sys.config file.
- Only the running project's `config` counts: a Potion package's is left out
  when another project uses it.

### The program's own settings

`Env` is enough for most programs. Those used to `sys.config` can keep their
program's settings there, under the project's name, and `Application.get`
reads them with a type:

```erlang
[{shop, [{currency, eur}, {page_size, 20}]}].
```

```potion
struct ShopSettings(currency: #eur | #usd, page_size: int);

provide {
    ShopSettings: once Shop.load(),
}

module Shop {
    export function load(): ShopSettings -> ShopSettings(
        Application.get<#eur | #usd>(#shop, #currency) ?? #eur,
        page_size: Application.get<int>(#shop, #page_size) ?? 20
    );

    export function pages(count: int, s: ShopSettings = provided): int -> count / s.page_size + 1;
}
```

- `Application.get<T>(app, key)` gives an `Option<T>`: `#none` when the
  setting is not there. A value that is not a `T` raises an error that names
  the setting.
- `T` is a type with a [JSON form](language.md#json): `string`, `int`, `bool`,
  lists of them, `#eur | #usd`. Not a plain `atom` or a keyword list.
- In `sys.config`, a Potion `string` is `<<"text">>`, or `<<"çay"/utf8>>` with
  letters outside ASCII. `"text"` is [Erlang's own string](interop.md#erlangs-strings):
  read it as a `list<int>` and convert it with `String.from_charlist`.
- A struct that is [provided](language.md#provided-values) `once` reads the
  settings at the first use and keeps them; the code that uses it knows the
  type of each. A test can provide another one.
- In a release the file is `releases/<vsn>/sys.config`: a change there counts
  from the next start, without building again.

### Settings the VM boots with

Some settings must be there as the VM boots, before any Potion code runs
(`kernel`'s, such as `logger_level`). For these, a ready Erlang config file
is named in potion.toml and passed to the VM with `-config`:

```toml
[project]
name = "shop"

[application]
supervisor = "App"
sys_config = "config/sys.config"
```

The path starts at the folder of potion.toml, and the name ends in
`.config`. `potion release` packs the file as `releases/<vsn>/sys.config`.

With `potion start --watch`, a changed `config` function (its own code, not
that of functions it calls) or a changed sys.config starts the program again in a new VM,
with a message that says why; the servers' state is lost. A change that
does not build leaves the program running; a start that fails (a missing
`Env.require`) prints its error, and the program starts again at the next
save (of a source file, potion.toml, sys.config or an `.env` file).

The [config example](../examples/config) has all of these: settings from the
function and from sys.config, read into a struct.

## Releases

`potion release` packages the project so that it runs on a machine without
Potion, Rust or Mix:

```sh
potion release                      # for this machine
potion release --target linux-x64   # for Linux (also linux-arm64), with Docker
```

It writes `_build/release/<name>-<version>.tar.gz` (the `version` of
`[project]`, `0.1.0` if not given) in OTP's release layout: the project's
modules and their native code, the Hex packages, Elixir when the project
needs it, and Erlang itself. Unpacked anywhere, it runs with:

```sh
bin/settings start                     # an [application]: runs until stopped
bin/settings run Settings show         # calls a function, prints the result
```

- `start` needs `[application]`. It runs in the foreground, so a service
  manager (systemd, a container) can watch it; when the application's
  supervisor fails, the VM stops.
- `start --name settings@10.0.0.5 [--port 9100]` starts it as a node that
  other machines reach, on that address only, with the cookie of
  `~/.erlang.cookie` (see [Nodes](nodes.md#releases)).
- `run` starts the application first, as `potion run` does.
- The package has its own `potion.toml`, with only `[project]` and `[env]`.
  `.env` files are never packed: `bin/settings start` and `run` read the
  files of `[env] files` with the rules of
  [`potion run`](#environment-variables), relative paths starting at the
  package's folder. On a server, the variables are usually set by the
  service manager instead.
- The program's [`config` function](#settings-of-applications) runs at
  `start` and `run`, after the `.env` files are read and before the
  dependencies start; the `sys_config` file is packed as
  `releases/<vsn>/sys.config` and read as the VM boots.
- With `[release] include_erlang = false`, the package leaves Erlang's
  runtime out and uses the one on the machine, which must be the same
  Erlang/OTP version (`bin/settings` says so when it is not).
- The applications of OTP whose modules the program calls through `extern`
  (`crypto`, or `httpc` of `inets`) are packed too, with what they call. They
  are not started: as in `potion run`, the program does that
  (`application.ensure_all_started(#inets)`).

### Updating a running system

`bin/<name> update` puts another version, a package made by `potion
release`, into the running system without stopping it:

```sh
bin/shop update shop-0.2.0.tar.gz --check          # only shows the plan
bin/shop update shop-0.2.0.tar.gz                  # updates
bin/shop update shop-0.1.0.tar.gz                  # goes back
bin/shop update shop-0.2.0.tar.gz --allow-restart  # even if a server loses its state
bin/shop update shop-0.2.0.tar.gz --timeout 60     # waits 60 seconds for busy servers
```

- Each server of a changed module keeps its state, converted by the rules
  of [migrating state](language.md#migrating-state) from the running
  version to the package's: the `migrate` blocks run, fields that stay are
  kept, new ones get their defaults. Going back is the same command with
  the older package: the running (newer) code converts the states back with
  the `downgrade`s before the older code is loaded.
- Before anything changes, every conversion is tried on a copy of the real
  state. A server that would start again from its initial state (a field
  whose type changed with no `upgrade`, a failing conversion, going back
  past a block without a `downgrade`) stops the update, unless
  `--allow-restart`: then its supervisor starts it again (one started with
  `Cache.start()` is stopped). `--check` only shows this plan.
- A busy server (one in a long `call` or `cast`) is waited for, by `--check`
  too: `update` says which, and the system goes on as before until it has
  answered. Ctrl-C stops waiting, and nothing was changed.
- `--timeout <seconds>` limits the wait. The update then goes on without the
  servers that are still busy: each ends the work it is in with the code
  before, then its state is converted, before it takes its next message.
  Their states cannot be tried on a copy. A type that changed with no
  `upgrade` stops the update as always, but a conversion that fails
  later starts that server again from its initial state, and is logged.
  Until its work ends, such a server stops the next update (it still runs
  the code before). Going back, a busy server stops the update: only the
  code being replaced could convert its state.
- In the real step, the servers are suspended (or none, while one of them is
  busy again), their states are checked once more now that they cannot
  change, OTP's release_handler loads the new code, each state is converted
  and the servers resume. A
  conversion that fails there anyway starts only that server again, and is
  logged. A changed supervisor starts its new children and stops the
  removed ones. The new version is made permanent last: `bin/<name> start`
  runs it from then on, and a system that stopped in the middle starts the
  version before.
- `spawn`ed processes go on running the code they were started with. At the
  next update, processes still on code from the update before are listed,
  and nothing is changed.
- Each version has its own `releases/<version>/potion.toml`, which
  `bin/<name>` reads: an `[env] files` list changed by an update applies
  from the next start. The `potion.toml` at the package's root and
  `bin/<name>` stay those of the version first unpacked (the script reads
  the running version from `releases/start_erl.data`).
- If the update fails while going back, after the states were converted
  for the older version, they are put back as they were before the
  servers resume.
- Another Erlang version, other Hex packages, or a changed run-time module
  that keeps state of its own (servers opened per key, topics) need a full
  restart: `update` says so and changes nothing.
- So does a package made by a Potion whose values differ from the running
  system's: struct values became native records with the `potion_env`
  2.0.0 of releases (`lib/potion_env-2.0.0`), and were maps before; with
  3.0.0 a supervisor's child as a value became its name and its node, and
  was its name alone before. A system made before one of these is stopped
  and started again once to move to a newer version, or back. (Its own `update` says that the Erlang or Hex
  packages changed.)
- `update` talks to the running system over Erlang distribution:
  `bin/<name> start` starts the node `<name>@localhost`, on the loopback
  interface only (and the epmd it starts, when none runs), with a random
  cookie in `var/.erlang.cookie` (mode 400), which is never packed nor put
  on a command line. A second `bin/<name> start` of the same name on the
  machine says it is running already.

`--target` compiles the Potion modules here, builds their native code in a
Docker container (the `rust` image), and takes Erlang for Linux from the
`erlang` image of this machine's Erlang/OTP version. Docker must be running.
That Erlang is built on a recent Debian, so the package runs on Linux
systems at least as new (Debian 13, Ubuntu 24.04).
A Hex package with its own native code cannot be built for another machine
yet: build that release on the target machine instead.

## Hex dependencies

`[dependencies]` are [Hex](https://hex.pm) packages, Elixir or Erlang. The
compiler uses Elixir's Mix for resolving, downloading, checksums and building,
so Elixir must be installed.

- Exact versions and checksums are kept in `potion.lock` in the project root.
  Commit it. The same file pins the [Rust crates](#rust-dependencies) in a
  section of its own, so changing one kind of dependency never moves the
  other. A `potion.lock` in Mix's own format (from before Rust crates) still
  works and is rewritten on the next change. Only what Mix records of a
  resolved package (name, version, checksums, build tools, dependencies)
  is taken from the file; anything else in it is an error. So is a file that
  is not UTF-8 text, or that a newer Potion wrote in a later format: it stays
  as it is, and only a missing `potion.lock` counts as an empty one.
- In CI, [`--locked`](cli.md#commands) makes a `potion.lock` that does not fit
  `potion.toml` an error instead of changing it.
- `potion build` and `potion run` fetch missing packages first.
  `potion deps` fetches and compiles them; `potion deps update` moves to the
  newest versions the requirements allow.
- Packages are built into `_build/deps/_build/prod/lib/<package>/ebin`.
  `potion run` puts them, and Elixir's own libraries, on the code path.
- Nothing is fetched or built again when `potion.toml`, `potion.lock` and the
  packages have not changed.

Package functions are called through `extern` declarations; see
[interop](interop.md#hex-packages). Example:
[examples/hex_json](../examples/hex_json). Packages written in Potion are
different: see [Potion packages](#potion-packages).

## Potion packages

A project with a `[package]` section is a package that other projects can
depend on:

```toml
[project]
name = "geo_tools"
version = "0.1.0"

[package]
description = "Areas and distances of simple shapes."
licenses = ["Apache-2.0"]
links = { Source = "https://example.com/geo_tools" }
```

- `description` and `licenses` (SPDX identifiers) are needed to publish;
  `links` (name and URL) are optional. A package's `project.name` is its
  Hex name: lowercase letters, digits and `_`.
- Every module, struct, server, extern server, supervisor and interface of
  package `geo_tools` is in `namespace GeoTools;` (the name in CamelCase) or below
  it (`namespace GeoTools.Shapes;`); one module may instead be named
  `GeoTools` itself (a module, struct, server or extern server: an extern
  server `Postgres` in package `potion_postgres` is written
  `Postgres(url: ...)` in a supervisor, with no `use`). `check`, `build` and
  the editor give an error for any other name (the `test/` folder is not
  checked).
- A leading `potion_` is left out of the namespace: package
  `potion_postgres` is `namespace Postgres;`, `potion_web` is
  `namespace Web;` (on the BEAM its modules are `'Potion.Web.Http'`
  already). Its Hex name keeps the `potion_`.
- Two packages with the same namespace cannot be used together, and a
  project's own declarations cannot be in a namespace of a package it uses:
  both are errors.

A Potion project depends on a package in a folder, or on Hex:

```toml
[project]
name = "geo_app"

[dependencies]
geo_tools = { path = "../geo_tools" }
# geo_tools = "~> 0.1"    (from Hex, fetched by `potion deps`)
```

- It calls `GeoTools.Area.square(4)` with no `extern`, and uses the
  package's types, structs, servers, extern servers and interfaces as its
  own.
- Every Potion package of the dependency tree is compiled from its sources
  with the project: its pure functions become native code, its migrations
  compare with its own version, its `extern rust` code uses its own `.rs`
  files and crates. (One module of the project that calls such pure functions
  of two packages has both packages' Rust code in its NIF, where two `.rs`
  files of one name are an error.) Its warnings are not shown, and `check` and `doc` list
  only the project's own declarations.
- A package's shared `extern` declarations (exported extern functions) are
  for the package itself: the project does not see them.
- A package's `provide` block gives the values that its own code leaves out,
  and those the project does not provide: see [Provided values in
  packages](language.md#in-packages).
- The Erlang copy in a package from Hex, and `potion_lib`, are never loaded:
  Potion builds the lib itself. (Mix fetches the packages; a local
  stand-in takes the place of `potion_lib`.)
- A package records the Potion that made it (`[package] potion = "0.1.0"`,
  written by `potion package`): an older compiler says that it needs Potion
  0.1.0 or newer.

`potion package` writes the package to `_build/package/<name>-<version>`, as
`potion publish` uploads it:

- the `.potion` files (not test files or `test/`), `potion.toml`, the
  `priv/` folder, the files that `@embed` reads, the README, LICENSE and CHANGELOG files, and the `.rs` files of `rust = true`;
- the generated Erlang code in `src/` (with the Elixir bridges), pure
  functions as BEAM code, as with `no_nif`; an `extern rust` function needs
  a Potion body, or the package cannot be built;
- `src/<name>.app.src` and `rebar.config`, so that rebar3 and Mix build it:
  Erlang and Elixir projects use the package without Potion
  (`'Potion.GeoTools.Area':square(4)`, `Potion.GeoTools.Area.square(4)`).

That code, like `potion_lib`'s, needs Erlang/OTP 29 or newer, as Potion
does (struct values are native records, which came with OTP 29): say so in
the package's README, which is copied as it is.

The lib's modules (`Potion.List`, ...) and the run time's (`Potion.keyed@`,
...) are not in packages, where two packages would clash: they are the Hex
package `potion_lib`, with the compiler's version, which every package
depends on (`potion package --lib` writes it; its license is Apache-2.0, in
`lib/LICENSE`). Example: [examples/geo_tools](../examples/geo_tools) and
[examples/geo_app](../examples/geo_app), which uses it.

`potion publish` uploads the package to Hex, after showing it and asking for
a yes (see [the CLI](cli.md)). It writes a `mix.exs` next to the package
that Mix publishes with; that file and the documentation in `doc/` are not
in the package. Hex records it as built by rebar3. `potion publish
--dry-run` builds the tarball Hex would get, and sends nothing.

## Rust dependencies

`[rust-dependencies]` are crates from crates.io that pure functions call
through `extern rust`; see [pure functions](pure-functions.md#calling-rust).

- Each value is what Cargo.toml would have: a version (`libm = "0.2"`) or a
  table (`{ version = "1", default-features = false }`).
- Exact versions and checksums are kept in the Rust section of `potion.lock`
  (Cargo's lock file, shared by the NIF crates of all modules), next to the
  Hex packages. There is no `Cargo.lock` to commit. New crates are added at
  the next build without moving the others; `potion deps update` lets the
  next build move them all to the newest versions allowed.
- Cargo downloads and builds the crates with the NIF of each module that
  needs them.
- With `rust = true` under `[build]`, every `.rs` file in the source
  directories is a Rust module of the NIF crates, named after the file. Its
  name must be lowercase letters, digits and `_`, and may not be a crate's.

Examples: [examples/rust](../examples/rust), and
[examples/mixed](../examples/mixed) next to Erlang and Elixir files.

## Erlang and Elixir files

With `erlang = true` and `elixir = true`, `.erl` and `.ex` files in the
source directories are compiled by `potion build` too, and Potion calls them
with `extern`.

- Order: Potion modules, then Erlang, then Elixir. All output goes to the
  output directory, which is on the code path while compiling together with
  the Hex packages. So Erlang code can use Potion modules and packages
  (includes, parse transforms, behaviours), and Elixir code can use all of
  them (macros, `require`, `use`). Elixir files may depend on each other in
  any order.
- For `-include("x.hrl")`, the source directories and the directories of all
  `.hrl` files are on the include path.
- Errors are shown with the original file and line.
- Unchanged `.erl` files (whose `.beam` is newer than the file and every
  `.hrl`) are skipped, and the `.ex` files are skipped when none changed.
- An Erlang module with a Potion module's BEAM name (`Potion.Shop.erl`) is an
  error. With the settings off, such files cause a warning.

Example: [examples/mixed](../examples/mixed), where Potion calls Erlang
and Rust (`src/rust/discount.rs`), Erlang calls
Potion, and Elixir calls both.
