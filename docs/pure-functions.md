# Pure functions and native code

A `pure` function has no side effects and computes with numbers, text and
data (for now without maps: see [what works](#what-works-in-pure-functions)). The compiler turns pure functions into Rust, builds them into a
NIF (native implemented function) with [rustler](https://github.com/rusterlium/rustler),
and loads it when the module loads.

```potion
module Pure {
    export pure function add(x: int64, y: int64): int64 {
        return x + y;
    }

    export pure function sum_to(n: int64): int64 {
        if (n == 0) {
            return 0;
        }
        return n + sum_to(n - 1);
    }

    // A self tail call: becomes a loop in Rust.
    export pure function sum_acc(n: int64, acc: int64): int64 {
        if (n == 0) {
            return acc;
        }
        return sum_acc(n - 1, acc + n);
    }

    // Not pure: may call pure functions.
    export function twice_sum(n: int): int {
        return sum_to((int64) n) * 2;
    }
}
```

```potion
pure module Geometry {          // every function of the module is pure
    export function area(w: float, h: float): float {
        return w * h;
    }
}
```

## Rules

- The keyword order is `export pure function`.
- A pure function may only call pure functions, including exported pure
  functions of other modules. Other functions may call anything.
- Pure functions use numbers (see
  [`int` in pure functions](#int-in-pure-functions)), booleans, atoms,
  strings, bytes, tuples, unions, structs, lists, functions as values,
  loops, `match` and the lib functions
  marked `portable`. The table below lists what works.
- An error says whether something can come later ("cannot use X in a pure
  function yet") or never will ("X can never be used in a pure function:
  it has side effects").

```potion
// error: cannot call `g` in a pure function: it is not pure
module Impure {
    pure function f(): int64 {
        return g();
    }

    function g(): int64 {
        return 1;
    }

    export function h(): int64 {
        return f();
    }
}
```

## What works in pure functions

| | Supported | Not yet | Never |
|---|---|---|---|
| Types | `int`, `int64`, `float`, `bool`, `atom`, atom literal types (`#ok`), `string`, `bytes`, tuples, unions, structs (with fields of these types), `Option`, `Result`, lists, recursive types, [function types](#lambdas-and-function-values), [streams](#streams) (`stream<T>`) | maps, interfaces (`Iterable<T>` too), structs that hold themselves (`struct Node(next: Option<Node>)`), `Json`, `Regex`, `Date`, `DateTime`, `Duration` | `pid`, `server<S>`, `ref<T>`, `Topic<K, M>`, `task<T>`, `Sql`, extern types, function types with `...` |
| Statements | `let`, `const`, assignment (`=`, `+=`, `++`, `p.x += 1.0`, ...), `if`, `return`, `while`, `for (let i = 0; ...; ...)`, `for (const n in 1..9)`, `for (const x in xs)` over a list, a stream or a struct with a pure `iterate`, `break`, `continue`, labels, `const (a, b) = t;`, `let ... else`, `raise` | `try`, `defer` | `receive`, `send`, `spawn`, `spawn_link`, `link`, `unlink`, `receives` |
| Expressions | arithmetic, bit operations (`&`, `\|`, `^`, `~`, `<<`, `>>`), comparisons, `==` on any of these types, `&&`, `!`, `c ? a : b` and `a ?? b` (also with `raise` on a side), casts, `match` and `if (const ...)` with any pattern on these types (list patterns too), `?`, building structs, fields, `[a, b]`, `[x, ...rest]`, `[...a, ...b]`, `[x in xs -> ...]`, `"${...}"` (of numbers, strings, `bool` and atom literal types), string patterns (`"GET " + path`), building `bytes[...]` (whole bytes), calls of pure functions and of `extern rust` functions (lists are `Vec`s there, strings `String`s), default parameters, named arguments, lambdas, functions as values, `\|>` with a lambda, generic functions | `{x in xs -> [k]: v}`, `"${a}"` of an `atom`, `bytes[...]` patterns, constraints on type parameters (`T: number`) | server calls, topics, timers (`cancel_timer`), extern functions of BEAM modules, `sql"..."` |
| Lib `Int` | `abs`, `min`, `max`, `parse`, `to_string` | | |
| Lib `Float` | `abs`, `min`, `max`, `parse`, `to_string`, `round`, `floor`, `ceil` | | |
| Lib `Math` | all functions: `sqrt`, `pow`, `exp`, `log`, `log2`, `log10`, `sin`, `cos`, `tan`, `asin`, `acos`, `atan`, `atan2`; the constant PI too | | |
| Lib `Option` | `unwrap_or`, `map` | | |
| Lib `Result` | `unwrap_or`, `map`, `map_error` | | |
| Lib `List` | `length`, `first`, `last`, `nth`, `reverse`, `contains`, `take`, `drop`, `zip`, `sort`, `unique`, `min`, `max`, `map`, `filter`, `reduce`, `each`, `any`, `all`, `find`, `sort_by`, `flat_map`, `partition`, `with_index`, `find_index`, `count`, `take_while`, `drop_while` | `sum`, `sort_with`, `min_by`, `max_by`, `chunk`, `group_by`, `frequencies` | |
| Lib `String` | `length`, `split`, `join`, `contains`, `starts_with`, `ends_with`, `to_bytes` | `upper`, `lower`, `trim` and the others | |
| Lib `Bytes` | `size`, `slice`, `concat`, `to_hex`, `from_hex`, `to_string` | `to_string_lossy` | |
| Lib `Stream` | `from`, `range`, `iterate`, `unfold`, `map`, `filter`, `take`, `drop`, `take_while`, `drop_while`, `flat_map`, `zip`, `chunk`, `to_list`, `reduce`, `each`, `first`, `find` | | |
| Lib `Json` | `decode`, `encode`, and the checks `min`, `max`, `min_length`, `max_length` | of maps, `Json`, `Date`, `DateTime` | |
| Lib, other | | `Map`, `Set`, `Atom`, `Keyword`, `Iterable`, `Regex`, `Path`, `Date`, `DateTime`, `Duration` | `File`, `Env`, `Application`, `IO`, `Task`, `Sql`, `DateTime.now`, `Date.today` |

- Loops count their rounds like calls (see below), so a long loop moves to
  a dirty scheduler and does not block the normal ones. It has no time
  limit; when the process that called it dies, it stops.
- `match` in a pure function takes every pattern of these types: literals,
  ranges (`1..9`), tuples, struct patterns, [named patterns](language.md#named-patterns)
  (`Ok(n)`), `|`, `as`, typed names (`n: int`), names, `_` and guards
  (`n if n < 0 -> ...`). `0.0` does not
  match `-0.0`, as on the BEAM.
- Tuples, unions and structs are Rust types of their own in the NIF.
  Tuples and unions are read from and written to the same BEAM terms
  (`{ok, 5}`); a struct crosses as the tuple of its fields, which the
  function's Erlang wrapper makes from the struct and back (a union that
  holds a struct also says there which member a value is). A value of
  another type is a wrong argument, as for any type: the NIF answers
  `badarg`, or the BEAM copy runs where there is one. That holds for any
  term, a native record of OTP 29 too. `raise text` raises the same error
  as on the BEAM.
- A `string` and `bytes` are shared bytes in the NIF, as binaries are on
  the BEAM: a string need not be UTF-8 (a function that needs UTF-8, such
  as a Rust function taking a `String`, raises `badarg` for other text),
  and a prefix pattern's rest or a part of `String.split` is not copied.
  `"${x}"` writes a float as `Float.to_string` does (`"0.1"`, `"1.0e10"`).
- `String.length` counts the characters of ASCII text in Rust; for other
  text the BEAM copy of the pure function computes, as for an `int` past 64
  bits.
- `String.split` and `String.contains` find the separator byte by byte, in
  pure functions and elsewhere: `"\n"` also splits `"\r\n"`, and `"e"`
  is found in `"é"` written as `e` and a combining accent.
  Searching takes time that grows with the length of the text only, also
  where the text holds many near matches.
- `Json.decode<T>(text)` and `Json.encode(value)` read and write JSON in
  Rust, with the same values, errors (`[2].age: expected int, found
  string`, ``invalid JSON: unexpected `]` ``) and number texts as on the BEAM,
  the keys `@Json.name("...")` gives fields, the checks of `@Json.min(...)`
  and the like, a program's own (`Json.Check<T>`, from pure functions), and the tags of `Json.Tagged`.
  What they leave to the BEAM copy, which computes again: a check that
  counts the characters of a text that is not ASCII (it has more bytes than
  `@Json.max_length` allows, or `@Json.min_length` asks for more than 1), a
  number past 64
  bits read as `int`, an integer past 2^53 read as `float`, a number of
  more than 1000 digits, text nested more than 100000 deep (more than 256
  moves to a dirty scheduler), and a string to write that is not UTF-8 (the
  BEAM raises, as `json:encode` does). Long texts take fuel.
- A list in the NIF is shared, like on the BEAM: `[x, ...rest]` and the
  rest of a list cost nothing, `[...a, ...b]` copies `a`.
  A `for` over a list that a BEAM copy goes on from (a number left 64 bits)
  gives it the rest of the list, from the round's element on.
- `List.sort` sorts in the BEAM's term order (numbers by value, then atoms,
  tuples, struct values (records: by module, then field by field in the
  order of the definition), maps, lists, then strings and bytes byte by
  byte), and keeps
  equal elements in their order. It cannot
  sort lists whose elements hold `atom` values in a pure function yet (an
  atom literal type such as `#ok` is fine); nor can `List.min` and
  `List.max`, which compare in that order, nor `List.sort_by` with such keys.
- `Math` and `Float.round`, `floor` and `ceil` call the same C library
  functions as Erlang's `math` and `round/1`, so they give the same floats,
  and raise `badarith` where the BEAM does (a result that is not finite,
  as `Math.sqrt(-1.0)`). A rounded number outside 64 bits makes the BEAM
  copy compute, as any `int` does. `List.contains` and
  `List.unique` compare with `=:=`, so `1` and `1.0` differ.
- A value of a recursive type nests at most 400 levels deep in the NIF:
  a deeper one, given or built, makes the BEAM copy compute (a function
  that uses a recursive type always has one, as for `int`).
  Reading such a value looks at the tags of each union member first; when
  members differ only inside a recursive value, reading stops after a
  budget (16 steps for each part of the term) and the BEAM copy computes,
  so no argument keeps the VM busy.
- A lib function marked `export portable function` (or `export portable
  inline function`) runs in Rust when a pure function calls it, and stays
  BEAM code everywhere else. `portable` is only for lib functions.

```potion
pure module Loops {
    export function first_square_over(limit: int): int {
        let k = 0;
        while (k * k <= limit) {
            k += 1;
        }
        return k;
    }

    export function kind(x: float): int {
        return match (x) {
            0.0 -> 0,
            v if v < 0.0 -> -1,
            _ -> Int.min((int) x, 100),
        };
    }

    export function pairs(n: int): int {
        let found = 0;
        outer: for (const a in 1..n, b in a..n) {
            if (a * b > 50) {
                continue outer;
            }
            if (a + b == 13) {
                found += 1;
                break outer;
            }
        }
        return found;
    }
}
```

## Lambdas and function values

```potion
struct Rule(name: string, test: Fn<int, bool>);

module Rules {
    export pure function discounted(prices: list<int>, percent: int): list<int> {
        return List.map(prices, (price) -> price - price * percent / 100);
    }

    pure function multiply_by(by: int): Fn<int, int> -> (x) -> x * by;

    export pure function count_if(xs: list<int>, test: Fn<int, bool>): int {
        let n = 0;
        for (const x in xs) {
            if (test(x)) {
                n += 1;
            }
        }
        return n;
    }

    export pure function report(xs: list<int>): (list<string>, int, list<string>) {
        const rules = [Rule("small", (x) -> x < 10), Rule("positive", is_positive)];
        return (
            xs |> List.map(multiply_by(3)) |> List.map(Int.to_string),
            count_if(xs, is_positive),
            [rule in rules if List.all(xs, rule.test) -> rule.name],
        );
    }

    pure function is_positive(x: int): bool -> x > 0;
}
```

- [Lambdas](language.md#lambdas-and-function-types) are written as
  everywhere. One in a pure function is pure itself: it may only call pure
  code. It reads the variables around it as usual (`n as const` for one
  that is assigned).
- A function used as a value there is a lambda, a pure function, an
  `extern rust` function or a lib function marked `portable`
  (`List.map(xs, Int.to_string)`).
- A function never crosses between the BEAM and Rust. So a pure function
  with a function type in its signature (`count_if`, `multiply_by`; also
  inside a struct, a list, a tuple or a union) has no NIF. Called from pure code
  it runs in Rust; called from ordinary code, Erlang or Elixir it runs as
  BEAM code, with any function, also one that is not pure. To run it in
  Rust, call it from a pure function without function types in its
  signature (`report`).
- Such functions are compiled twice, and so is every pure function that
  uses function values, as those that use [`int`](#int-in-pure-functions)
  are. A number that leaves 64 bits in a lambda makes the BEAM copy of the
  function called from the BEAM compute. A loop whose variables hold a
  function does not go on from its round; the function starts again.
- Calling a function value counts as a call for the limits below, and each
  element `List.map` and the others go over as a round of a loop. A
  function that holds a function that holds another one, and so on more
  than 400 deep (`f = (x) -> g(x) + 1` in a loop), makes the BEAM copy
  compute.
- Values that hold functions cannot be compared in a pure function (`==`,
  `==id` patterns, `List.contains`, `unique`, `sort`, `min`, `max`).
- An `extern rust` function cannot take or give a function.
- When such a function pays off depends on the work for each element: see
  [lambdas over a list](#performance).

Example: [examples/PureLambdas.potion](../examples/PureLambdas.potion).

## Generic pure functions

```potion
module Search {
    export pure function count_if<T>(xs: list<T>, test: Fn<T, bool>): int {
        let n = 0;
        for (const x in xs) {
            if (test(x)) {
                n += 1;
            }
        }
        return n;
    }

    export pure function last<T>(xs: list<T>, or: T): T -> match (xs) {
        [] -> or,
        [x] -> x,
        [_, ...rest] -> last(rest, or),
    };

    // Fixed types on the outside: runs in Rust for every caller.
    export pure function report(marks: list<int>, names: list<string>): (int, string) ->
        (count_if(marks, (m) -> m >= 50), last(names, "nobody"));
}
```

- They are written as [other generic functions](language.md#generics). Pure
  code that calls one runs a Rust copy made for those types (`count_if` for
  `int`), also when it is in another module or the lib.
- There is no Rust copy for types that are only known when the program
  runs. So, as for functions with [function
  types](#lambdas-and-function-values), ordinary code, Erlang and Elixir run
  a generic pure function as BEAM code, with values of any type (also ones
  pure functions cannot use, such as a `pid<int>`), and it is compiled
  twice. This holds without function types too (`last`). To run it in Rust,
  call it from a pure function with fixed types (`report`).
- A generic pure function that calls itself with ever larger types (`f<T>`
  calling `f` with a `list<T>`), directly or through others, is a compile
  error: it would need a Rust copy for each.
- What native code cannot do with some types is an error where a pure
  function calls it with them: a function that sorts its `list<T>`, or looks
  for its smallest or largest element, with a `T` that holds `atom` values,
  and one that compares its `T` values with a `T` that holds functions.
- Constraints (`<T: number>`, `<T: json>`, `<T: Shape>`) are not possible
  in pure functions yet.

Example: [examples/PureGenerics.potion](../examples/PureGenerics.potion).

## Streams

```potion
struct Page(rows: list<int>, number: int): Iterable<int> {
    export pure function iterate(p: Page): stream<int> -> Stream.from(p.rows);
}

module Series {
    pure function powers(of: int): stream<int> -> Stream.iterate(1, (n) -> n * of);

    export pure function first_over(of: int, limit: int): int {
        for (const n in powers(of)) {
            if (n > limit) {
                return n;
            }
        }
        return 0;
    }

    export pure function squares(n: int): list<int> ->
        Stream.range(1, n) |> Stream.map((x) -> x * x) |> Stream.to_list();

    export pure function doubled(page: Page): list<int> -> [row in page -> row * 2];
}
```

- [`stream<T>`](language.md#streams) and all functions of `Stream` work as
  everywhere: nothing runs until the stream is run, one element at a time,
  in constant stack space.
- `for` and `[x in s -> v]` go over a stream, and over a struct that
  implements [`Iterable`](language.md#iterable) with an `iterate` that is a
  `pure function`. A value of type `Iterable<T>` cannot be used yet: its
  `iterate` is found when the program runs.
- A stream holds functions, so what is said of [function
  values](#lambdas-and-function-values) holds for it. It never crosses
  between the BEAM and Rust: a pure function with a stream in its signature
  (`powers`, and every `iterate`) runs in Rust when pure code calls it and
  as BEAM code when anything else does, so a `for` over a `Page` in ordinary
  code runs on the BEAM. `first_over`, `squares` and `doubled` run in Rust.
- A loop over a stream does not go on from its round when a number leaves
  64 bits; the function starts again in its BEAM copy.
- An endless stream that is run to its end does not end in Rust either. It
  runs on a dirty scheduler, until the process that called it dies.
- Each element passes through every step on its own, which costs more in
  Rust than on the BEAM: see [performance](#performance).

Example: [examples/PureStreams.potion](../examples/PureStreams.potion).

## How it is built

`potion build` writes a Rust crate to `_build/native/<Module>/`, builds it
with `cargo`, and puts the library next to the `.beam` as
`_build/Potion.<Module>@nif<hash>.so`, with a module of the same name that
loads it (`on_load`) and that the module's pure functions call. The hash
comes from the native code (the generated Rust, the crates and the
project's `.rs` files), so each build of it has its own name: a running
system (`potion start --watch`, `bin/<name> update`) loads the new library
next to the old one, which a NIF library under one module name cannot do.
The first build downloads rustler from crates.io.

- Only functions that the BEAM can reach become NIFs: exported pure functions
  and pure functions called by non-pure code. A pure function that is only
  called by other pure functions stays inside Rust.
- A pure call to another module's pure function is compiled into the calling
  module's crate, so the call stays native.
- By default pure functions exist only in Rust; there is no BEAM copy in the
  `.beam`, except for functions that use `int` (next section), function
  values or recursive types, and generic ones. Errors are
  raised from the NIF exactly as the BEAM would raise them:
  - `int64` overflow, or an argument that does not fit in 64 bits:
    `int_overflow`;
  - division by zero, or a float result that is not finite: `badarith`;
  - an argument of the wrong type (`1.5` for an `int64`): `badarg`;
  - the NIF could not be loaded: `{potion_nif_not_loaded, Module}`.
- A self tail call becomes a loop in Rust (also one in a branch of a
  returned `match` or `c ? a : b`), so `sum_acc(1000000, 0)` uses no
  stack. `sum_to(1000000)` is not a tail call and raises
  `recursion_limit` (see the next point).
- Calls are counted only in functions that are part of a call cycle
  (recursive functions), and so are the rounds of loops. When recursion
  passes 1000 levels or one call makes more than 100,000 function calls or
  rounds, the call is restarted on a dirty CPU
  scheduler with a 512 MB stack and no call limit, so it does not block the
  normal schedulers. Non-tail recursion deeper than 100,000 levels raises
  `recursion_limit` instead of crashing the VM. Functions that cannot reach a
  recursive function or a loop never hit the limits and are plain NIFs.
- The time a call takes on a normal scheduler comes out of the calling
  process's time slice (`enif_consume_timeslice`), so a process that calls
  native code in a loop makes room for the others, as one that runs BEAM
  code does. Very short times add up until they make one percent of a slice
  (10 µs). Calls that are always short (no loop, no recursion, no Rust
  function, only numbers, booleans and atoms in and out) are not timed.
  Timing costs about 50 ns a call.
- On the dirty scheduler the call checks every few thousand rounds whether
  the calling process is still alive. When it has died (killed, or its
  linked process crashed), the call stops instead of running on.
- `'Potion.Module':'$potion_native'()` returns whether the NIF is loaded.

## `int` in pure functions

```potion
module Steps {
    export pure function collatz(n: int, count: int): int {
        if (n == 1) {
            return count;
        }
        return collatz(n % 2 == 0 ? n / 2 : 3 * n + 1, count + 1);
    }

    export pure function mulmod(a: int, b: int, m: int): int {
        return a * b % m;
    }
}
```

- `int` has no size limit in pure functions either. Rust computes it as an
  `i64`; where a number does not fit (an argument, a result, a value on the
  way), the function's BEAM copy takes over and computes with BEAM
  integers. The results are the same as without the NIF.
- Only functions that use `int`, or call a function that does, have a BEAM
  copy for this. A function with only `int64` keeps one copy and raises
  `int_overflow`. Only a number that leaves 64 bits falls back: division by
  zero still raises `badarith`, and a Rust panic `{rust_panic, Message}`.
- A loop goes on from its round: Rust keeps the variables at the start of
  each round, and the BEAM copy continues with them, so the rounds before
  are not run again (`collatz(9223372036854775807, 0)` leaves 64 bits at its
  first `3 * n + 1`, and a long run that leaves them late keeps the work
  done). This covers self tail calls (the parameters of the round) and the
  `while` and `for` loops of the function's body; in nested loops the round
  of the outer loop runs again. A number that leaves 64 bits elsewhere
  starts the function again in its BEAM copy, and one in a function it
  calls goes back to the outermost function's round.
- The BEAM copy runs small functions it calls as BEAM code. Those that are
  recursive, or call a recursive function, run through their NIFs (with the
  same fallback), except those of its own recursion. Rust functions run
  through NIFs of their own.
- `int` addition, subtraction and multiplication whose result only goes to
  `/`, `%` or a comparison is computed in 128 bits (`a * b % m` with numbers
  below 2^63 stays native). 64 bits are tried first, which is faster. Not for
  `int64`.
- Under a mask, `x & m` with `m` a literal from 0 to 2^63 - 1, only the low
  64 bits of `x` count, and those come out the same when Rust lets `+`,
  `-`, `*`, `<<`, unary `-` and the bit operators inside `x` wrap around.
  So `(h * 31 + c) & 0xFFFF_FFFF` stays native even when `h * 31` passes
  64 bits. This does not go through `/`, `%` or `>>`, which need the whole
  number, and is not for `int64`, which raises `int_overflow` as always.
- A shift by a negative count raises `{negative_shift, N}` in Rust as on
  the BEAM; in a guard it makes the guard false.
- Integer literals are `int`, as everywhere: `let n = 0;` is an `int`. Where
  an `int64` is expected (`x * 2` with an `int64` `x`, `return 0;` in an
  `int64` function), a literal is an `int64`.
- Not yet: a loop inside an `if` (or another block) does not go on from
  its round; the function starts again.

Examples: [examples/PureInt.potion](../examples/PureInt.potion),
[examples/PureLoops.potion](../examples/PureLoops.potion),
[examples/Bits.potion](../examples/Bits.potion) (a masked hash).

## BEAM fallback and `no_nif`

- `--beam-fallback` (or `beam_fallback = true` in `potion.toml`) also compiles
  every pure function to BEAM code (`f$beam`). When Rust cannot produce the
  result (the cases above), the NIF returns `'$potion_fallback'` and the call
  runs again in the BEAM copy. Without a loaded NIF everything runs on the
  BEAM. Functions that reach a Rust function are the exception (see
  [Potion bodies](#potion-bodies)).
- `--no-nif` (or `no_nif = true`) builds no Rust at all: pure functions run as
  BEAM code only. It turns on the fallback by itself.

## Calling Rust

Pure functions can call Rust functions: the standard library, crates from
crates.io and Rust files of the project. They are declared like Erlang
functions, with `extern rust module` and a Rust path written with `::`:

```potion
extern rust module std::cmp as Cmp {
    pure function max(a: int64, b: int64): int64;
}

// Methods of f64 are reached through the type: f64::sqrt.
extern rust module f64 as F64 {
    pure function sqrt(x: float): float;
}

module Stats {
    export pure function rms(a: float, b: float): float {
        return F64.sqrt((a * a + b * b) / 2.0);
    }

    export pure function clamp_low(x: int64): int64 {
        return Cmp.max(x, 0);
    }
}
```

- Each function is declared `pure` (`export pure function` to export it),
  since it runs natively like a pure function. Leaving `pure` out is an
  error that shows the spelling; `pure` in an Erlang or Elixir `extern`
  block is an error too.
- Parameters and results are `int64` (`i64` in Rust), `float` (`f64`),
  `bool` (`bool`), `string` (`String`), `bytes` (`Vec<u8>`) and lists of
  these (`list<float>` is `Vec<f64>`, `list<list<int64>>` is
  `Vec<Vec<i64>>`). A `string` that is not UTF-8 raises `badarg` when it
  is given to Rust. Type parameters and `unchecked`
  are not allowed; Rust's compiler checks every call.
- A Rust function can be called from any Potion function, and used as a
  value. From a pure function the call is a direct Rust call. Elsewhere the
  compiler makes a private pure function that does the call (one per Rust
  function used, named like `rust__f64__sqrt` in stack traces), so it runs
  in the NIF with the same checks and conversion rules as any pure function:

```potion
extern rust module f64 as F64 {
    pure function sqrt(x: float): float;
}

module Roots {
    export function roots(xs: list<float>): (float, list<float>) {
        return (F64.sqrt(2.0), List.map(xs, F64.sqrt));
    }
}
```

- Erlang and Elixir code cannot call a Rust function directly: give it an
  `export pure function` that calls it.

- The same rules as other extern modules apply: `as`, `export` and shared
  declaration files.
- Crates are listed under `[rust-dependencies]` in `potion.toml`, with the
  value Cargo.toml would have (`libm = "0.2"`, or a table with `features`).
  Their exact versions are kept in `potion.lock` next to `potion.toml`,
  together with the Hex packages; commit it. With `rust = true` under `[build]`, each `.rs` file of the source
  directories is a Rust module named after the file (`src/geometry.rs` is
  `extern rust module geometry`). `std`, `core` and the number types need
  nothing. A path whose first part is none of these is an error before cargo
  runs. See [projects](projects.md#rust-dependencies).
- A declaration that does not fit the Rust function (`powi` takes an `i32`,
  not an `int64`) is reported at the declaration, with rustc's reason. Errors
  inside the project's `.rs` files are shown as rustc gives them.
- A Rust function returning an infinite or NaN `float` raises `badarith`,
  like float arithmetic in Potion. A panic raises
  `{rust_panic, Message}` (`Message` is a binary) and the VM keeps running;
  Rust still prints the panic to standard error.
- Rust functions must behave as pure functions: no side effects, the same
  result for the same arguments. A call may run twice, when the native limits
  restart it on a dirty scheduler, and the time spent in Rust does not count
  towards the call limit.
- Without a Potion body (below) they need the NIF, so a program that calls
  one does not compile with `--no-nif`, `no_nif = true`, `--beam-fallback`
  or `beam_fallback = true`; the error names the setting and suggests a
  body. A declaration that is never called is fine.

### Potion bodies

A Rust function may have a Potion body, which runs when the Rust function
cannot be used:

```potion
extern rust module f64 as F64 {
    pure function sqrt(x: float): float {
        return x == 0.0 ? 0.0 : Roots.newton(x, x, 30);
    }

    // The block's own functions are called by name.
    pure function hypot(a: float, b: float): float {
        return sqrt(a * a + b * b);
    }

    pure function cbrt(x: float): float;   // no body
}

module Roots {
    export pure function newton(x: float, guess: float, steps: int64): float {
        if (steps == 0) {
            return guess;
        }
        return newton(x, (guess + x / guess) / 2.0, steps - 1);
    }

    export pure function distance(a: float, b: float): float {
        return F64.hypot(a, b);
    }
}
```

- With `--no-nif` (or `no_nif = true`), the body runs, on the BEAM, and so
  do the pure functions that call it; `build` lists the functions whose
  bodies are used in one line. Crates and `.rs` files that are missing do
  not matter then.
- When the Rust module is not found (its first path part is not built in,
  not under `[rust-dependencies]` and not a `.rs` file of the project), the
  body is compiled like any pure function, so it still runs in the NIF.
  `build`, `check` and the editor warn: "Rust module `geometry` not found;
  `hypot` uses its Potion body".
- With `beam_fallback`, the BEAM copy of a pure function uses the bodies:
  it runs when the NIF did not load at run time, which is logged once per
  module. While the NIF is loaded, Rust always runs: a Rust panic raises
  `{rust_panic, Message}`, and a function that reaches Rust raises its
  errors (and retries on a dirty scheduler at the limits) instead of
  running its BEAM copy. `beam_fallback` compiles when every Rust function
  that is called has a body.
- A body follows the rules of pure functions and is type-checked even when
  nothing uses it. It calls functions of its own block by name, other pure
  functions with their module (`Roots.newton(...)`), and other Rust
  functions, which use their own bodies where needed. In stack traces it is
  `rust_body__<Block>__<function>`.
- A function without a body is still an error where its Rust cannot be
  used (and it is called); so is a module that is found but does not
  compile, a declaration that does not fit, a crate that cannot be
  downloaded, and a missing `cargo` (the message suggests `--no-nif`).
- That the body gives the same results as the Rust function is up to you:
  nothing checks it. Compare runs with and without `--no-nif`.

Example: [examples/RustBodies.potion](../examples/RustBodies.potion).

Example: [examples/rust](../examples/rust) (std, the `libm` crate and
`src/geometry.rs`).

## Performance

The NIF wins clearly once numbers pass the BEAM's small integer range
(about 2^59), where the BEAM switches to bignums.
[examples/Crypto.potion](../examples/Crypto.potion) (with `int`, and
`mulmod` as `a * b % m`), run with `./bench/crypto.sh` (Apple Silicon,
OTP 29, per call):

| Work | NIF | BEAM | Speed-up |
|---|---|---|---|
| `mulmod` (61-bit) | 0.05 µs | 0.03 µs | ~0.6x |
| `powmod` (61-bit exponent) | 1.4 µs | 3.9 µs | ~2.8x |
| `rsa_encrypt` | 0.3 µs | 0.5 µs | ~1.7x |
| `rsa_decrypt` | 1.5 µs | 3.3 µs | ~2.2x |
| `is_prime(2^61-1)` | 10 µs | 31 µs | ~3x |
| `is_prime(2^63-25)` | 11 µs | 34 µs | ~3x |
| `is_prime(2^64+13)` (BEAM copy) | 57 µs | 58 µs | 1x |
| `next_prime(10^12)` | 15 µs | 27 µs | ~1.8x |
| `dh_agree` | 3.8 µs | 11 µs | ~3x |

A single `mulmod` is one multiplication and one remainder, which costs less
than calling a NIF. With `int64` (and `mulmod` written as double-and-add,
since its product cannot leave 64 bits) `is_prime(2^63-25)` raised
`int_overflow`. Keeping a self tail call's round costs little: summing the
Collatz steps of 1..3000 takes 302 µs with `int` and 278 µs with `int64`;
with a number past 64 bits in the last round it takes 318 µs. Starting
again in the BEAM copy instead would cost about the 450 µs the BEAM copy
takes for the whole run (an estimate).

Bringing a list of 1000 numbers into Rust takes about 11 µs, and giving one
back about 24 µs, so the work for each element decides. For 1000 numbers,
`List.map` with the lambda, then `List.reduce` to a sum (Linux x86, OTP 29):

| Work for each number | NIF | BEAM | Speed-up |
|---|---|---|---|
| `x * by + 1` | 26 µs | 12 µs | ~0.5x |
| 10 rounds of `y = (y * by + i) % 1000003` | 46 µs | 68 µs | ~1.5x |
| 50 rounds | 210 µs | 387 µs | ~1.8x |
| 1000 rounds | 4.7 ms | 7.3 ms | ~1.6x |
| 10 rounds of `y = by * y * (1.0 - y)` (floats) | 42 µs | 86 µs | ~2x |
| 50 rounds | 119 µs | 447 µs | ~3.8x |
| 1000 rounds | 2.2 ms | 8.3 ms | ~3.8x |

So `pure` pays off from about ten small steps for each element on, and most
with floats. Just over 100,000 rounds the gain is smaller, since the call
starts again on a dirty scheduler (200 rounds: 1.35 ms and 1.49 ms, floats
0.70 ms and 1.74 ms).

Streams cost more for each element. `Stream.range(1, 1000)` through
`Stream.map`, `Stream.filter` and `Stream.reduce`:

| Work in the `map` for each number | NIF | BEAM | Speed-up |
|---|---|---|---|
| nothing | 275 µs | 48 µs | ~0.2x |
| 10 rounds of `y = (y * 31 + i) % 1000003` | 288 µs | 130 µs | ~0.5x |
| 50 rounds | 460 µs | 452 µs | 1x |
| 1000 rounds | 4.9 ms | 7.4 ms | ~1.5x |

So a pure function over a stream pays off with more than 50 small steps for
each element; with less, a list or a plain loop is faster.

With small numbers the gap is small: `fib(20)` 200 times takes 6 ms as a NIF
and 8 ms on the BEAM.
