# Erlang and Elixir interop

## Calling Erlang and Elixir from Potion

An `extern module` block declares functions of an existing BEAM module, with
Potion types (Rust functions are declared with `extern rust module`; see
[pure functions](pure-functions.md#calling-rust)):

```potion
extern module math {                    // Erlang's math module
    function sqrt(x: float): float;
}

extern module erlang {
    unchecked function binary_to_list(s: string): list<int>;
}

extern elixir module String {           // Elixir's String module ('Elixir.String')
    function upcase(s: string): string;
}

module Interop {
    export function hypot(a: float, b: float): float {
        return math.sqrt(a * a + b * b);
    }

    export function shout(s: string): string {
        return String.upcase(s);
    }

    export function chars(s: string): list<int> {
        return erlang.binary_to_list(s);
    }
}
```

- Extern blocks go before, between or after the declarations, in the same
  file. Calls look like calls to Potion modules; arity and argument types
  are checked against the declaration. Two functions of one name with
  different numbers of parameters are both declared, as
  `integer_to_binary(n: int)` and `integer_to_binary(n: int, base: int)`.
- `extern elixir module` adds the `Elixir.` prefix. Dotted Elixir names are
  allowed: `extern elixir module Date.Range` is `'Elixir.Date.Range'`, called
  by its last segment (`Range.new(...)`), like Elixir's `alias`.
- Return values are checked at run time. If an extern function returns a
  value of the wrong type, the call raises
  `{bad_return_type, {Module, Function, Arity}, <<"expected type">>, Value}`.
  A `string` is checked for being valid UTF-8 (other binaries are `bytes`).
  For lists and maps every element is checked (for maps every key and
  value), nested ones too, so the cost grows with their size. Tuples are
  checked for their size and each element; a union is checked member by
  member, and an atom literal type (`#ok`) by comparing the atom.
- A struct of the program is checked for being a record of its module, and
  each of its fields for its type, structs inside it too. An Erlang function
  that gives one gives such a record (`'Potion.User':'$potion_new'(<<"Ada">>, 36)`
  builds one from any values, see [Types on the BEAM](#types-on-the-beam)); a
  map is not one. With `struct Box<T>(value: T, label: string)`, a `Box<int>`
  result needs a `value` that is an `int` and a `label` that is a `string`. A
  field that holds a function, a process or a value of an interface is checked
  only for being one (a function also for its number of parameters).
- A generic extern function (`function reverse<T>(xs: list<T>): list<T>;`)
  is checked against the type at the call, with each type parameter replaced
  by what it was inferred as: `lists.reverse(["a"])` checks for a
  `list<string>`. A part whose type is unknown is not checked.
- `unchecked function` passes the result through without the check. It is
  faster, but a wrong declaration then fails later and somewhere else.
- A result with a part that a check cannot see into must be declared
  `unchecked`: `server<T>` and `tagged<Kind, T>` with a tag, so `pid<T>` (only
  "a process" can be checked, not the messages it takes), `ref<T>` (only "a
  reference", not what made it), `atom<T>` (only "an atom") and `Topic<K, M>`,
  anywhere in the type (a union, tuple, list, map, a recursive type, a field a
  generic struct's type arguments choose: with `struct Inbox<T>(to: pid<T>)`,
  an `Inbox<int>` holds a `pid<int>`). So must a generic struct that holds
  itself with other type arguments: with
  `struct Nest<T>(value: T, inner: Option<Nest<list<T>>>)`, a `Nest<int>`
  is checked, but the `Nest<list<int>>` inside it only for being a `Nest`.
  Otherwise the declaration does not compile.
- A `void` extern function's result is dropped; the call returns `ok`.
- Pure functions cannot call extern functions.

### Erlang's strings

Erlang's own string, `"text"`, is a list of characters, and many functions of
Erlang take or give one. Declare it as `list<int>`; `String.to_charlist` and
`String.from_charlist` convert (`examples/Charlists.potion`):

```potion
extern module inet {
    function parse_address(text: list<int>): Result<(int, int, int, int), atom>;
    function ntoa(address: (int, int, int, int)): list<int>;
}

module Addresses {
    export function parse(text: string): Result<(int, int, int, int), atom> {
        return inet.parse_address(String.to_charlist(text));     // "10.0.0.5"
    }

    export function show(address: (int, int, int, int)): string {
        return String.from_charlist(inet.ntoa(address));
    }
}
```

- A `string` given where Erlang wants its own string mostly fails with
  `badarg` or `function_clause`.
- The same goes for texts inside options: `[cacertfile: String.to_charlist(path)]`.
- Elixir's strings are Potion's: nothing to convert.
- `String.from_charlist` raises for a list that is not text (`[-1]`).

### Renaming with `as`

```potion
extern module math as Math {
    function sqrt(x: float): float;
}

extern elixir module Calendar.ISO {
    function leap_year? as is_leap_year(year: int): bool;
}

module Renamed {
    export function root(x: float): float {
        return Math.sqrt(x);
    }

    export function leap(year: int): bool {
        return ISO.is_leap_year(year);
    }
}
```

- `extern module math as Math` makes the module known as `Math` in Potion
  code; only the new name is valid. This avoids clashes with a Potion module
  of the same name.
- Functions can be renamed too. Elixir functions whose names end in `?` or
  `!` (`leap_year?`, `encode!`) must be renamed, because Potion names cannot
  contain those characters.

### Functions without side effects

The compiler cannot see what an Erlang or Elixir function does. A
[`migrate` block](language.md#migrating-state) may only compute, so it, and
the functions it calls, may use an extern function only if its declaration
says `@no_side_effects`:

```potion
extern module lists {
    @no_side_effects
    function sum(xs: list<int>): int;
}
```

- It is a promise, which nothing checks: the function only computes its
  result. It changes nothing, sends nothing and waits for nothing.
- It is not `pure`: the function still runs on the BEAM, and
  [pure functions](pure-functions.md) cannot call it.
- It takes no arguments and goes on one function. Those of an `extern rust
  module` are `pure` already.
- Without it everything works as before outside `migrate` blocks. The lib's
  own declarations have it where it is true.

### Shared extern declarations

Functions declared with `export function` inside an extern block can be
called from every file of the project without declaring them again:

```potion
// file: externs.potion
extern module lists {
    export function reverse(xs: list<int>): list<int>;
    export function sum(xs: list<int>): int;
}
```

```potion
// file: Totals.potion
module Totals {
    export function total(xs: list<int>): int {
        return lists.sum(lists.reverse(xs));
    }
}
```

- Shared declarations are searched in the project's source directories, or,
  without a `potion.toml`, in the compiled file's directory (with its
  subdirectories) and the `-I` directories. `_build`, `target` and hidden
  directories are skipped.
- Blocks for the same module in different files are merged. Exporting the
  same function twice, or giving one name to two different BEAM modules, is
  an error that shows both places.
- Functions without `export` are only valid in their own file. A file may add
  functions to a shared module with its own block.
- A file with only extern declarations (like
  [examples/lists.potion](../examples/lists.potion)) produces no `.beam`.
- Extern names are global: `namespace` does not apply to them.
- The types of a shared function mean what they mean in its file:
  `export function get(m: Point): int;` takes the program's struct `Point`.
  A file with only extern declarations has no `use`, so it names a struct
  of a namespace by its full name (`Geo.Box`).
- A block named like a lib module (`extern elixir module String`, or
  `extern module calendar as Date`) hides the lib's module: `Date.days(...)`
  calls the block's function, in the block's file and, for a shared block,
  in every file. A value of the lib's struct that another lib function
  gives (`DateTime.now().date()`) keeps its fields and its type name, but
  not its functions.

### Elixir structs

An `extern elixir module` block can declare its module's struct, with the
fields Potion uses:

```potion
extern elixir module URI {
    struct ExURI(scheme: string | #nil, host: string | #nil, port: int | #nil);
    function parse(text: string): ExURI;
    function to_string as text(uri: ExURI): string;
}

module Links {
    export function host(text: string): string {
        return match (URI.parse(text).host) {
            #nil -> "none",
            h: string -> h,
        };
    }

    export function secure(text: string): string {
        let uri = URI.parse(text);
        uri.scheme = "https";
        return URI.text({...uri, port: 8443});
    }
}
```

- `struct ExURI(...)` names the struct of the block's module, `%URI{}`
  (`'__struct__' => 'Elixir.URI'`), which stays Elixir's map (a struct of
  the program is a native record): one per block, and only in
  `extern elixir module` (Erlang and Rust modules have no structs). Its
  Potion name is free (`extern elixir module Plug.Conn as PlugConn { struct
  Conn(...); }`) and global like an extern module's: `Conn`, not
  `PlugConn.Conn`.
- Only the listed fields exist for Potion, with their types; Elixir's `nil`
  is `#nil`. They have no defaults, and the struct has no type parameters,
  functions or interfaces.
- A value an extern function returns is checked like other results: its
  `__struct__`, and each listed field with its type (other structs, lists
  and maps inside it too). A wrong one raises `{bad_return_type, ...}`;
  `unchecked function` passes it through.
- Listed fields are read (`uri.host`), matched (`ExURI(host: #nil)`) and
  changed (`{...uri, port: 8443}`, `uri.port = 8443;`) with type checks; the
  fields the block does not list stay as they are. Reading or changing an
  unlisted field is an error: add it to the declaration.
- Potion cannot build one, because the fields it does not list would be
  missing: values come from functions of its module.
- It has no functions of its own (no `uri.f()`), and no JSON form or text
  form (`"${uri}"`); pure functions cannot take one, since native code would
  keep only the listed fields.

```potion
// error: which Potion cannot build
extern elixir module URI {
    struct ExURI(host: string | #nil);
}

module Links {
    export function make(): ExURI {
        return ExURI(host: "example.com");
    }
}
```

`export struct` shares a struct with the other files, as `export function`
does:

```potion
// file: dates.potion
extern elixir module Date as ExDate {
    export struct Day(year: int, month: int, day: int);
    export function new! as make(year: int, month: int, day: int): Day;
    export function add(date: Day, days: int): Day;
}
```

```potion
// file: Schedule.potion
module Schedule {
    export function next_week(year: int, month: int, day: int): Day {
        const later = ExDate.add(ExDate.make(year, month, day), 7);
        return later;
    }
}
```

- Without `export`, only its own file names the struct. Other files can
  still hold one that a function of that file gives, and read its fields.
  An exported function or struct of the file cannot use it.
- A struct is declared once among the files compiled together: one
  declaration for each name, and for each Elixir struct. Its name cannot be
  the name of a Potion declaration or of a lib module: Elixir's `%URI{}` is
  `ExURI` here, since the lib has a `URI` of its own. A clash is an error
  that shows both places.
- [examples/elixir_structs](../examples/elixir_structs) uses Elixir's
  `URI`, `Date` and `Date.Range` structs.

### Hex packages

Package functions are declared the same way; see [projects](projects.md) for
`[dependencies]`.

```potion
extern elixir module Jason {
    export function encode! as encode(names: list<string>): string;
}

module Json {
    export function names(): string {
        return Jason.encode(["potion", "café"]);
    }
}
```

## Calling Potion from Erlang and Elixir

Every Potion module's BEAM name has the `Potion.` prefix, like Elixir's
`Elixir.`: `module Geometry` is `'Potion.Geometry'` (file
`Potion.Geometry.beam`; its native functions are in
`Potion.Geometry@nif<hash>.beam` and `.so`), and
`namespace System; module Math` is `'Potion.System.Math'`. Potion code still
writes `Geometry.area(...)`, and the prefix keeps Potion modules from
clashing with Erlang modules of the same name. `inline` functions are not
compiled, so they cannot be called from Erlang or Elixir; that includes the
lib's thin wrappers such as `List.reverse`.

From Erlang:

```erlang
'Potion.Geometry':area(3.0, 4.0).
```

From Elixir:

```elixir
:"Potion.Geometry".area(3.0, 4.0)

alias :"Potion.Geometry", as: Geometry
Geometry.area(3.0, 4.0)
```

In a project with `elixir = true`, the compiler also writes an Elixir bridge
module for every Potion module, so Elixir code can use the usual names:

```elixir
Potion.Geometry.area(3.0, 4.0)

alias Potion.Geometry
import Potion.System.Math
```

The bridge (`'Elixir.Potion.Geometry'`) carries the `-spec`s and delegates to
`'Potion.Geometry'`. Bridges are written before the project's `.ex` files are
compiled. Defining `defmodule Potion.Geometry` in the project is an error.

A [struct](language.md#structs)'s values are native records (OTP 29), not
Elixir structs: `%Potion.User{}` does not build one. Its bridge builds,
changes and reads them:

```elixir
user = Potion.User.new(name: "Ada", age: 36)
%{name: "Ada", age: 37} = Potion.User.to_map(Potion.User.birthday(user))
older = Potion.User.update(user, age: 40)
```

- `new/1` takes the fields as keywords and fills in the defaults. A field
  without a default must be given, and a key that is not a field is an
  error (`ArgumentError`), as for an Elixir struct.
- `update/2` changes the given fields; a key that is not a field raises
  (`{:badfield, ...}`, from Erlang's `records:update/4`).
- `to_map/1` gives all the fields as a map, to match on.
- A function of the struct with the same name and arity takes the place of
  one of these.
- Values compare with `==` like any term. Elixir has no pattern for a
  record's fields: match on the map of `to_map/1`.

Erlang sees a record of the struct's module: `#'Potion.User':'User'{name =
<<"Ada">>, age = 36}`. `'Potion.User':'$potion_new'(<<"Ada">>, 36)` builds
one from all the fields, in the order of the struct's definition (Erlang's
record syntax builds one too, once `'Potion.User'` is loaded), and its
functions are called as `'Potion.User':birthday(User)`. Erlang's `maps`
functions do not work on it; `records:get/2`, `records:update/4` and the
record syntax do.

A [server](language.md#servers-and-supervisors) is a `gen_server` module.
Each exported `call` and `cast` is a function taking the server (a pid or a
registered name) in place of the state: `'Potion.Cache':get(Pid, <<"tea">>)`
runs `gen_server:call(Pid, {get, <<"tea">>}, 5000)`. `start/1` and
`start_detached/1` take the state, a record of the server's module
(`'Potion.Cache':'$potion_new'(#{}, 0)`); `start_link/1,2` (state, or name and
state) give `{ok, Pid}` as supervisors expect. A supervisor is a
`supervisor` module with `start/0` and `start_link/0` (registered under
its module name), and `start/2` and `stop/1` for an OTP application; it
registers its servers by their paths, as `'Potion.App.PaymentsEu.Ledger'`.
Such a server as a value (`App.PaymentsEu.Ledger` passed on or kept) is
`{'Potion.App.PaymentsEu.Ledger', Node}`, its name and its node, which
`gen_server`, `!` and `monitor` take as they are; the name alone (what
older versions gave) is taken too. With `elixir = true` both have a
`child_spec/1`, so an Elixir supervisor starts them directly:

```elixir
children = [{Potion.Cache, items: %{"tea" => "green"}}, Potion.App]
Supervisor.start_link(children, strategy: :one_for_one)
```

An [extern server](language.md#extern-servers) is a module of its
functions, each taking first the name of the library's process:
`'Potion.Groups':members('Potion.App.Groups', <<"open">>)`. Its
`'start@'/2` (name and the extern server's value, a record of its module)
starts the library's process under that name, linked to the caller, and
gives `{ok, Pid}` as supervisors expect; `start/1` (the value) starts it
under `'Potion.Groups@'`
and gives that name. Its own `start` is `'start@extern'`. The run time for
both is `'Potion.extern@'`, in `potion_lib`.

### Types on the BEAM

| Potion | Erlang | Elixir |
|---|---|---|
| `int`, `int64` | integer | integer |
| `float` | float | float |
| `bool` | `true`, `false` | `true`, `false` |
| `void` | `ok` | `:ok` |
| `atom` | atom | atom |
| `string` | UTF-8 binary | string |
| `list<T>` | list | list |
| `(T1, T2)` | tuple `{A, B}` | tuple `{a, b}` |
| `map<K, V>` | map | map |
| struct `User` | native record `#'Potion.User':'User'{...}` of the struct's module | the same record; `Potion.User.new/1` builds one |
| extern struct `Conn` of `Plug.Conn` | map with `'__struct__' => 'Elixir.Plug.Conn'` | `%Plug.Conn{}` |
| `Iterable<T>` | the list, map, stream (a fun of arity 0) or struct itself; `'Potion.Core.Iterable':iterate(V)` gives its stream | the same; `Potion.Core.Iterable.iterate(v)` |
| `ref<T>` | reference (`ref<#monitor>` from `erlang:monitor/2`, `ref<#timer>` from `erlang:send_after/3`) | reference |
| `atom<T>` | atom (`node`, which is `atom<#node>`: the node's name, `'shop@10.0.0.5'`) | atom |
| `tagged<#port, T>` | port (`tagged<#port, #tcp>` from `gen_tcp:connect/3`) | port |
| `Topic<K, M>` | the atom it is registered under (`'Potion.App.Chat'`) | atom |
| `server<Cache>` | pid, `{Name, Node}` for a supervisor's child (`{'Potion.App.Cache', node()}`; a registered name alone, an atom, is taken too), or `{via, 'Potion.keyed@', {Pool, Key, Node}}` for a server opened per key (`{Pool, Key}` without the node is taken too) | pid, `{name, node}`, atom or `{:via, :"Potion.keyed@", {pool, key, node}}` |
| `server<Groups>` of an extern server | the atom the library's process is registered under (`'Potion.App.Groups'`, or `'Potion.Groups@'` when started on its own) | atom |
| `#ok` | the atom `ok` | `:ok` |
| `A \| B` | either (a union in the spec) | either |
| `T` (type parameter) | any term (a type variable in the spec) | any term |
| `pid<T>` | pid (`pid()` in the spec) | pid |
| `Fn<A, B, R>` | fun of arity 2 (`fun((A, B) -> R)` in the spec) | function of arity 2 |

Every function gets a `-spec` from its Potion types, so Dialyzer and the
Elixir bridge see them. Generic functions get type variables:
`first<T>(xs: list<T>): Option<T>` is `-spec first([T]) -> {ok, T} | none.`
Arguments from Erlang and Elixir are not checked, so they may pass any
terms.

### Processes

A Potion process is a BEAM process: Erlang and Elixir code can send it
messages with `!` / `send/2`, and a Potion function can take a pid from
them as `pid<T>`. A message that is not of the type the process `receives`
is logged and dropped. An exported `receives T` function called directly
from Erlang or Elixir runs its `receive` in the caller's process; to run it
as its own process, start it there: `spawn('Potion.Shop', worker, [Args])`,
or call an exported Potion function that uses `spawn` and returns the pid.

### Functions

A Potion lambda is a BEAM fun, so Erlang and Elixir code can call one
returned by a Potion function, and pass its own funs where a Potion function
takes a function type. Such a fun is checked only for its number of
parameters (`is_function(F, N)`) when an extern call returns it; what it
returns when called is trusted.
