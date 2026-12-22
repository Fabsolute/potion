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
rust = false             # true: the .rs files are Rust modules for `extern rust`

[dependencies]           # Hex packages
jason = "~> 1.4"
jsx = "~> 3.1"

[rust-dependencies]      # crates for `extern rust`, as in Cargo.toml
libm = "0.2"

[application]            # optional: the project is an OTP application
supervisor = "App"       # the supervisor it starts
```

Unknown keys are errors. `no_nif = true` turns `beam_fallback` on unless it is
set; `no_nif = true` with `beam_fallback = false` is an error, because pure
functions would have no code at all.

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

Without a `potion.toml`, everything works on single files as described in
[the language](language.md#calling-other-modules).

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
- From Erlang: `application:ensure_all_started(name)` with the output
  directory on the code path.

`App` must be a [supervisor](language.md#servers-and-supervisors) of the
project.

## Hex dependencies

`[dependencies]` are [Hex](https://hex.pm) packages, Elixir or Erlang. The
compiler uses Elixir's Mix for resolving, downloading, checksums and building,
so Elixir must be installed.

- Exact versions and checksums are kept in `potion.lock` in the project root.
  Commit it. The same file pins the [Rust crates](#rust-dependencies) in a
  section of its own, so changing one kind of dependency never moves the
  other. A `potion.lock` in Mix's own format (from before Rust crates) still
  works and is rewritten on the next change.
- `potion build` and `potion run` fetch missing packages first.
  `potion deps` fetches and compiles them; `potion deps update` moves to the
  newest versions the requirements allow.
- Packages are built into `_build/deps/_build/prod/lib/<package>/ebin`.
  `potion run` puts them, and Elixir's own libraries, on the code path.
- Nothing is fetched or built again when `potion.toml`, `potion.lock` and the
  packages have not changed.

Package functions are called through `extern` declarations; see
[interop](interop.md#hex-packages). Example:
[examples/hex_json](../examples/hex_json).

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
