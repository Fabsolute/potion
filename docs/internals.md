# How the compiler works

```text
.potion → lexer → parser → AST → name resolution → type checker ─┬→ Erlang abstract format → Erlang's compiler → .beam
                                                                 └→ Rust (pure functions) → cargo → .so (NIF)
```

The compiler is a Rust library (`src/lib.rs`) with a small command line
front end (`src/main.rs`).

| File | Job |
|---|---|
| `kept.rs` | what a build keeps for the next one (`_build/.built`): unchanged modules, valid regexes |
| `cache.rs` | the checks and the generated code of unchanged modules, kept for the next build (`_build/.modules`): a module is found again when all that it reaches is the same. Modules that reach each other share one digest, so each is hashed once however many use it |
| `times.rs` | `POTION_TIMES=1 potion build` writes how long each step took |
| `lexer.rs` | source text to tokens |
| `parser.rs` | recursive-descent parser; the grammar is in the file's header comment |
| `ast.rs` | the syntax tree |
| `resolve.rs` | `namespace` and `use`: rewrites every module reference (calls, `Module.Type`) to a full name or definition |
| `consts.rs` | `const READ = 0b100;` in a declaration: computes the values, puts them where the constants are used (code, patterns, defaults, annotations), and adds the `'READ'/0` functions for Erlang and Elixir |
| `runner.rs` | runs `pure` code while compiling, in an Erlang process: the functions marked `@validates` that `consts.rs` cannot compute (`compute` in `lib.rs` compiles what they reach), and lib's `Json.decode` for `@embed("x.json")` (`json_constants` in `lib.rs`) |
| `effects.rs` | what each function calls, and whether a `migrate` block reaches something with side effects (`@no_side_effects` marks extern functions without any) |
| `embed.rs` | `@embed("file")`: gives constants the contents of files when a file is parsed |
| `comptime.rs` | `annotations<...>(value)`, after `inline.rs`: replaces each by the list it gives, and removes the structs' `annotations@` functions |
| `allow.rs` | the kinds of warnings, by name, and what `@Allow` and potion.toml's `[warnings]` leave out of them; the parser reads the `@Allow` lines, `lib.rs` applies them after the cache, which keeps every warning |
| `builtin.rs` | the `lib/` modules, built into the binary with `include_str!` and parsed once at each start, by several threads; their exported types are the bare names every module has |
| `typecheck.rs` | types, returns, scopes, the pure rule, warnings, unused-function pruning |
| `externs.rs` | finds and merges shared `extern` declarations |
| `codegen.rs` | Erlang abstract format and Elixir bridge modules |
| `rustgen.rs` | Rust code for pure functions |
| `rusttypes.rs` | Rust types for the tuples, unions and structs of pure functions |
| `rustjson.rs` | `Json.decode` and `Json.encode` in pure functions |
| `project.rs` | `potion.toml` |
| `deps.rs` | Hex packages through a hidden Mix project |
| `disk.rs` | where paths lead and what files declare, asked once while a program is compiled |
| `foreign.rs` | a project's `.erl` and `.ex` files, bridges, cleaning stale output |
| `error.rs` | errors and warnings with source positions |

Programs have thousands of modules, and each is checked against all others.
So what is done for every module goes over no list of all modules: names are
looked up in maps (`Names` in `resolve.rs`, `Interfaces` in `typecheck.rs`),
and of the other modules a check goes over only the special ones
(`Interfaces::specials`). `POTION_TIMES=1` shows which step grows faster than
the program.

## From source to modules

1. Every given file is lexed and parsed. Without a project, modules that the
   files call are looked up on disk and parsed too, transitively. In a
   project every source file is parsed up front and modules are known by the
   names they declare.
2. Shared extern declarations are collected from the project and merged;
   conflicts are errors.
3. The `lib/` modules join the program, except those whose names the
   program's own modules take. Name resolution turns `Math.f()` into
   `System.Math.f()` according to the file's `namespace` and `use` lines, and
   replaces other modules' types (`Shop.Price`) by their definitions. (The
   parser has already replaced the module's own type names and the lib's
   exported types.) Modules, lib modules included, that the given files (in
   a project, its files) never call are dropped here.
4. The type checker checks each module against the interfaces (exported
   signatures) of the modules and externs it calls. It also rewrites calls to
   extern functions into their real BEAM names and converts numbers where a
   `float` is expected.
5. Functions that no exported function reaches are reported and dropped.
6. Code generation runs per module.

## BEAM code

Potion does what Elixir does: it builds the **Erlang abstract format**, the
tree the Erlang compiler works on after reading a `.erl` file, and hands it to
that compiler as a `.abstr` file of terms, as `erlc` would. All modules of a
build are compiled in one Erlang VM, several at a time. So the output gets every OTP
optimization, and Erlang tools understand it:

- `.beam` files carry `debug_info`, so the debugger, `cover`, `xref` and
  Dialyzer work.
- Stack traces show the Potion file and line:
  `{'Potion.Tools',inc,1,[{file,"Tools.potion"},{line,4}]}`.
- Each function gets a `-spec` from its Potion types.
- `--emit-erl` prints the same tree as readable Erlang with Erlang's own
  `erl_pp`. For the `Greeter` module of the [README](../README.md):

```erlang
%% Generated by the Potion compiler. Do not edit.
-file("Greeter.potion", 1).
-module('Potion.Greeter').
-export([add/2,describe/1]).
-compile([{no_auto_import, [{add, 2}, {describe, 1}]}]).
-spec add(integer(), integer()) -> integer().
add(X, Y) ->
    X + Y.

-spec describe(integer()) -> binary().
describe(N) ->
    case N < 0 of
        true ->
            <<"negative">>;
        false ->
            <<"not negative">>
    end.
```

Details:

- Potion variables become Erlang variables (`x` → `X`). A shadowing `let`
  gets `X@1`, `X@2`, and so on; compiler temporaries are `Tmp@<n>`. `@`
  cannot appear in Potion names, so nothing clashes.
- Only `export` functions are exported. `void` functions return `ok`.
- `int64` arithmetic is followed by a range check that raises
  `int_overflow`. Integer `/` is `div`.
- Calls to checked extern functions are wrapped in a run-time type check of
  the result.
- An `if` or `match` statement gives the variables its branches assign,
  and the code after it is compiled once (`FnGen::branches`):

  ```erlang
  {A2, B2} = case C of true -> {A + 1, B}; false -> {A, B} end, <the rest>
  ```

  When only one branch goes on (the others `return`, `raise`, `break` or
  `continue`), the rest is in that branch. When several go on and another
  leaves, the rest is a fun `After` that each of them calls.
- A `for` or `while` statement is a function of the module,
  `'<function>$loop<n>'`, that calls itself for each round (`for_stmt`,
  `while_stmt`, `loop_call`). Its parameters are the list left (or the
  number, or the stream's element with the rest), the variables the body
  assigns and the outer variables it reads. It gives the assigned
  variables, as an `if` does; if the body can leave more than the loop,
  `{done, A...}`, `{exit, Tag, A...}` or `{ret, Value}`. What a loop gives
  and reads is known only after its body, so its code holds marks until
  then (`DONE`, `AGAIN`, `MORE`).
- Several sources of a `for` are loops inside each other (`split_for`);
  `break` leaves the outermost part (`Loop.group`). Sources that must all
  be evaluated first make one list of tuples (`together`).
- A `stream<T>` is a fun of no arguments giving `done` or `{Element,
  Next}` (lib/Stream.potion, written in Potion; it turns its own fun type
  into the native `stream` type with an `erlang:element` cast).
- A `task<T>` is the pid of a holder process (`module "Potion.task@"` in
  lib/Task.potion, written in Potion): it runs the work in a linked
  worker, monitors the starter, and keeps the result until an `await` asks
  for it with `gen_server:call`, which the holder's `receive` answers.
  `Task.map` asks one process, which starts and watches the workers, in
  the same way. The functions of `Task` reach the module as `extern module
  "Potion.task@" as Run`, a form only lib files may use.
- `spawn { ... }` is `erlang:spawn` of a fun of no arguments
  (`ExprKind::SpawnBlock`).
- A struct value is a native record of its module (OTP 29). The struct
  module (a server's too, for its state) declares and exports its record,
  fields in the order of the definition, and `'$potion_new'/N`, which
  builds one from all its fields. The module builds its own records; other
  modules call `'$potion_new'` (a record of another module cannot be built
  before that module is loaded). `struct_new`, `struct_get`, `struct_set`,
  `struct_pattern`, `struct_test` and `struct_spec` in `codegen.rs` are
  the only places that decide how a struct value looks; an extern Elixir
  struct is Elixir's map there.
- In a project with `elixir = true`, `codegen::bridge` writes
  `'Elixir.Potion.X'`: delegating functions with specs, `new/1`,
  `update/2` and `to_map/1` for a struct's values, plus the `__info__/1`
  that Elixir tooling expects.

## Native code

Pure functions are translated to Rust (`rustgen.rs`) and built with rustler
into one crate per module under `_build/native/<Module>/`:

- Each Potion function becomes a Rust function named
  `p_<Module>__<function>` (dots in the module name become `_`) that returns
  a `Result`. Integer arithmetic uses checked operations; float results are
  checked for being finite.
- Atom literal types, tuples, unions and structs become Rust types of their
  own (`rusttypes.rs`: `L<n>`, `T<n>`, `U<n>` enums, `S<n>`), each with an
  `Encoder` and `Decoder` for the same BEAM term (a struct: the tuple of its
  fields that the Erlang wrapper makes from its record), and an `==` that compares
  floats by their bits. Union subtyping is an explicit `conv` in the code.
  A generic function gets one Rust copy (`..__m<n>`) for each set of types
  Rust code calls it with (`mono`); `check_generics` first makes sure that
  these come to an end and that native code can sort and compare what they
  sort and compare.
- A list is the header's `List<T>`: a chain of `Arc` pieces and the place in
  the first one. A piece holds one element (`[x, ...xs]`) or many (a list
  made at once, such as an argument or what `List.map` gives), so a copy
  and the rest of a list are free; `Drop` walks the chain without
  recursing. A
  recursive type is `R<n>(Arc<..>, depth)`: building or reading one deeper
  than `REC_DEPTH` (400) is an `Fb::Overflow`, so the BEAM copy computes,
  and the code that encodes, compares and drops values never recurses
  deeper. `View` gives a value in the BEAM's term order (for `List.sort`),
  `Same` is `=:=` with a matching hash (`List.unique`). The Erlang calls a
  `portable` lib function may make (`NATIVE_BUILTINS` in the type checker:
  `erlang:length`, `lists:reverse/member/sort/uniq/map/filter/...`, and the binary,
  `string:to_integer/to_float` and `unicode` calls of `String`, `Bytes`,
  `Int` and `Float`) are written as Rust. The body of `Int.parse` is only
  for the BEAM (`NATIVE_COPIES`), and its native copy is `int_text`. A `string` is `Str` and `bytes`
  is `Byt`: both a part of a shared byte buffer, never a Rust `String`
  (a string need not be UTF-8). `erl_float` writes a float as
  `float_to_binary(X, [short])` does.
  `Json.decode`/`Json.encode` (`rustjson.rs`) turn the type description the
  type checker gives the runtime into Rust: a parser that follows
  `json:decode/3` step by step (the same positions in its errors), a
  `jr_<type>`/`jw_<type>` function for each struct and recursive type, and
  inline code for the rest; what it cannot do the same way is an
  `Fb::Overflow`, and such functions always have a BEAM copy.
- A function value is the header's `F<dyn Fn(&mut Cx, u32, A) -> R<B>>`: an
  `Arc` of a closure and how deep functions hold functions (past
  `REC_DEPTH` an `Fb::Overflow`, since dropping one drops what it holds).
  The `u32` is the depth of the call. A lambda clones the variables it
  reads (`Lambda::free`). In the call graph, naming a function or making a
  lambda counts as calling it. A pure function whose signature holds a
  function type, or that is generic, (`Plan.higher`) has no NIF: `f` calls
  `'f$beam'`.
- Only functions reachable from the BEAM are exported as NIFs. Pure calls to
  other modules are compiled into the same crate.
- Self tail calls become loops. Functions that are part of a call cycle keep
  a depth and call counter (`cx.tick`); when a limit is hit on a normal
  scheduler the NIF returns `'$potion_retry'` and the BEAM side calls the
  dirty-scheduler copy, which runs on a thread with a 512 MB stack.
- On the BEAM side a pure function `f` is a small wrapper that calls the
  `'f$nif'` stub (replaced by `on_load`). With `beam_fallback`, a `'f$beam'`
  body is generated too and used when the NIF answers `'$potion_fallback'`.
- `rustgen::plan` decides, per module, which pure functions get a NIF entry
  and which a `'f$beam'` body. A function that uses `int` (or reaches one
  that does) always has one: its NIF answers `'$potion_fallback'` when a
  number leaves 64 bits (or an `int` argument does not fit), or, with a self
  tail call, `{'$potion_resume', 0, A1, ..., An}` with the parameters of the
  round (kept by a `p_<Module>__<f>__round` copy of the Rust function), and
  the wrapper calls `'f$beam'` with them. A loop of the function's body
  (`Plan.rounds`, `Rounds::Loops`) answers `{'$potion_resume', K, V1, ...,
  Vm}`: the round copy writes the variables in scope (and a range's next and
  last number) to a `St_...` struct at the start of each round, and the
  wrapper calls `'f$beam@K'`, a BEAM copy whose body is that loop (without
  its `let` start) and the statements after it.
- Loop rounds tick like calls. On a dirty scheduler `on_big_stack` runs the
  call on its own thread and checks every 20 ms whether the calling process
  is alive; when it is not, a flag makes `cx.tick` return `Fb::Stopped`. A `'f$beam'` body calls the
  functions it may run long with through their wrappers (`Plan.via_nif`) and
  Rust functions through `'rust$<shim>'` NIFs.

## Projects, packages and foreign files

- `potion.toml` is read with `serde` and `toml`; unknown keys are errors.
- Hex packages: the compiler writes a hidden Mix project to
  `_build/deps/mix.exs` whose lock file is `_build/deps/mix.lock`, written
  from the Hex section of `potion.lock` (Mix evaluates its lock file, so
  from the values read there, never the text) and read back after Mix runs, and
  runs `mix deps.get` and `mix deps.compile` with `MIX_ENV=prod`. A stamp file
  skips this when nothing changed.
- Rust crates: the Rust section of `potion.lock` is each NIF crate's
  `Cargo.lock` (without the NIF crates themselves), written before `cargo
  build` and read back after it. See `src/lock.rs` for the format. The file
  is written beside the old one and renamed, so it is never half written.
- Erlang files are compiled with `erlc` when stale. Elixir files are compiled
  together with `elixirc` after the bridges are written.
- Output files that the compiler wrote earlier but no longer produces (old
  modules, bridges) are deleted; a `.beam` counts as Potion's when it holds
  the `Potion.<Module>.abstr` marker.

## Tests

- Unit tests live next to the code in `src/`.
- `tests/beam.rs` builds `.beam` files and runs them with `erl`; tests that
  need Elixir, cargo or the network are skipped when those are missing.
- `tests/docs.rs` compiles every Potion sample in `README.md` and `docs/`.
