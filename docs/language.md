# The language

A Potion file holds one module. A module is a set of functions; functions
are private to their module unless marked `export`.

```potion
module Temperature {
    export function to_fahrenheit(celsius: float): float {
        return celsius * 9.0 / 5.0 + 32.0;
    }

    export function is_freezing(celsius: float): bool {
        return celsius <= 0;
    }
}
```

Comments start with `//` and run to the end of the line.

## Types

| Type | Values | On the BEAM |
|---|---|---|
| `int` | integers of any size | integer |
| `int64` | 64-bit signed integers | integer; overflow raises `int_overflow` |
| `float` | 64-bit floats | float |
| `bool` | `true`, `false` | `true`, `false` atoms |
| `void` | no value | the atom `ok` |
| `atom` | `:ok`, `:"two words"` | atom |
| `string` | `"text"`, UTF-8 | binary (the same as an Elixir string) |
| `list<T>` | `[1, 2, 3]`, `[]` | list |
| `(T1, T2, ...)` | `(:ok, 5)`, `(x,)` | tuple `{ok, 5}` |
| `map<K, V>` | `{tea: 3}`, `{"tea": 3}`, `{}` | map `#{tea => 3}` |

- `int` is unbounded, like Erlang integers. `int64` is checked: `+ - * /`
  and unary `-` on `int64` raise `int_overflow` when the result does not fit
  in 64 bits (`erlang:error(int_overflow)`).
- String escapes: `\n \t \r \0 \\ \"`. A string may not span lines.
- An empty list takes its element type from the context:
  `let xs: list<int> = [];`. Mixed numbers make a `list<float>` (`[1, 2.5]`),
  and a `list<int64>` can be used where a `list<int>` is expected.
- `atom`, `string`, lists, tuples and maps support `==` and `!=`, which
  compare by value. Everything else on strings and lists is done with Erlang
  or Elixir functions (see [interop](interop.md)).

## Tuples

```potion
module Tuples {
    export function divide(a: int, b: int): (atom, int) {
        if b == 0 {
            return (:error, 0);
        }
        return (:ok, a / b);
    }

    export function quotient(a: int, b: int): int {
        let (status, value) = divide(a, b);   // take a tuple apart
        if status == :ok {
            return value;
        }
        let (_, zero) = divide(a, b);         // `_` skips an element
        return zero;
    }

    export function nested(): int {
        let (a, (b, c)) = (1, (2, 3));
        return a + b + c;
    }

    export function single(x: int): (int,) {
        return (x,);                          // one element needs a comma
    }
}
```

- A tuple type is written in parentheses: `(atom, int)`. The comma makes a
  tuple; `(x)` is just `x` in parentheses, and `(x,)` is a one-element tuple.
  There is no empty tuple.
- On the BEAM a Potion tuple is an ordinary tuple: `(:ok, 5)` is `{ok, 5}`.
- `let (a, _, (b, c)) = expr;` takes a tuple apart; the pattern must have the
  tuple's number of elements.
- Braces are for maps: `{:ok, 5}` is an error that suggests `(:ok, 5)`.
- Patterns nest: `let ((a, b), [c, ...rest], {tea}) = value;` mixes tuple,
  list and map patterns.

## Lists

```potion
module Lists {
    export function sum(xs: list<int>): int {
        if (xs == []) {
            return 0;
        }
        let [first, ...rest] = xs;            // first element and the rest
        return first + sum(rest);
    }

    export function build(xs: list<int>): list<int> {
        let more = [0, ...xs];                // in front: no copy of `xs`
        return [...more, 4, ...[5, 6]];       // `++`: copies the left side
    }

    export function pair(xs: list<int>): int {
        let [a, b] = xs;                      // exactly two elements
        let [c, _, ..._] = xs;                // two or more
        return a + b + c;
    }
}
```

- `[a, b, ...xs]` puts elements in front of `xs` as cons cells, without
  copying `xs`. A spread anywhere else (`[...xs, 4]`, `[...a, ...b]`) is
  Erlang's `++`, which copies the list on its left.
- `let [first, ...rest] = xs;` takes a list apart. Without `...rest` the
  list must have exactly as many elements as the pattern; any other length
  raises `{badmatch, List}` at run time, as does `[first, ...rest]` on an
  empty list. `...rest` goes last; `..._` ignores the rest. Elements can be
  further patterns: `let [(a, b), ...rest] = pairs;`.
- Lists cannot be indexed with `xs[i]`; use a pattern, or `lists:nth/2`
  through [extern](interop.md).

## Maps

```potion
module Maps {
    export function prices(): map<string, float> {
        return {"tea": 3, "coffee": 4.5};      // int values convert to float
    }

    export function stock(): map<atom, int> {
        return {tea: 12, coffee: 7};           // `tea:` is the atom key `:tea`
    }

    export function read(): int {
        let s = stock();
        return s.tea + s[:coffee];            // `s.tea` is `s[:tea]`
    }

    export function price(name: string): float {
        return prices()[name];                // raises {badkey, Name} if missing
    }

    export function restock(item: atom, amount: int): map<atom, int> {
        let s = stock();
        return {...s, [item]: s[item] + amount, cake: 1};   // add or replace keys
    }

    export function merged(): map<atom, int> {
        return {...stock(), ...{muffin: 4, tea: 1}};   // later entries win
    }

    export function take_apart(): int {
        let {tea, coffee: c} = stock();       // other keys may exist
        return tea + c;
    }

    export function shorthand(): map<atom, string> {
        let tea = "green";
        let coffee = "black";
        return {tea, coffee};                 // `{tea: tea, coffee: coffee}`
    }

    export function nested(): int {
        let shop = {stock: stock(), minimum: {tea: 5}};
        return shop.minimum.tea;
    }
}
```

- `map<K, V>` maps keys of one type to values of one type. Keys can be of
  any type, including tuples: `map<(int, int), string>`.
- Keys in a map literal:
  - a bare name is an atom: `{tea: 3}` is `{:tea: 3}`;
  - literals stay as they are: `{"tea": 3}`, `{1: "one"}`, `{:ok: 1}`;
  - any other expression goes in brackets: `{[key]: 3}`, `{[(1, 2)]: 3}`.
    A list key needs two pairs: `{[[1, 2]]: 3}`;
  - a bare variable alone is shorthand: `{tea}` is `{tea: tea}`, and it
    mixes with other entries: `{tea, coffee: 5}`.
- `{}` is the empty map. Like `[]`, it takes its type from context:
  `let m: map<string, int> = {};`.
- Reading: `m[key]` for any key type, `m.tea` as short for `m[:tea]`
  (only on maps with atom keys). Reads chain: `shop.minimum.tea`,
  `m["a"]["b"]`. A missing key raises `{badkey, Key}`, like Erlang's
  `maps:get/2`.
- `...m` inside a map literal copies the entries of `m`: `{...m, tea: 10}`
  is `m` with `:tea` added or replaced (Erlang's `M#{tea => 10}`), and
  `{...a, ...b}` merges two maps (`maps:merge/2`). Later entries win.
  Both sides must have the same map type.
- `let {tea, coffee: c} = m;` takes a map apart: `{tea}` binds `tea` to the
  value of `:tea`, `coffee: c` binds `c`. Keys are written as in literals
  (`{"tea": t}`, `{[key]: v}`), values can be further patterns
  (`{minimum: {tea}}`, `{pair: (a, b)}`), and the map may have other keys.
  A missing key raises `{badkey, Key}`.
- Numbers convert to `float` where a `float` is expected, also for keys:
  in a `map<float, V>`, `{1: x}` and `m[1]` use the key `1.0`. Erlang maps
  tell `1` and `1.0` apart, and so do Potion's types.
- Other map operations (size, keys, removing a key, iterating) go through
  Erlang's or Elixir's map functions with [extern](interop.md).

## Functions

```potion
module Functions {
    // Without a return type a function returns `void` (`ok` on the BEAM).
    export function log_twice(n: int) {
        if n < 0 {
            return;
        }
        twice(n);
    }

    function twice(n: int): int {
        return n * 2;
    }

    export function factorial(n: int): int {
        if n <= 1 {
            return 1;
        }
        return n * factorial(n - 1);
    }
}
```

- Parameters and return values are typed. Every path of a function with a
  return type must `return` a value; code after a `return` is an error.
- Functions may be recursive and call each other in any order.
- A call whose result is not used is a statement (`twice(n);`).

## Statements

```potion
module Statements {
    export function classify(score: int): atom {
        let limit = 50;                 // the type is inferred
        let bonus: int = 5;             // or written
        let total = score + bonus;
        let total = total * 2;          // a new `let` may shadow a name
        if total >= limit * 2 {
            return :high;
        } else if total >= limit {
            return :medium;
        } else {
            return :low;
        }
    }
}
```

- `let name (: type)? = expr;` declares a variable. Variables cannot be
  reassigned, but a later `let` may reuse the name.
- `if cond { ... } else if cond { ... } else { ... }`. Conditions must be
  `bool`. Variables declared in a block are only visible in it.
- `return expr;` and, in `void` functions, `return;`.

## Operators

From lowest to highest precedence:

| Operators | Notes |
|---|---|
| `\|\|` | short-circuit |
| `&&` | short-circuit |
| `== !=` | any two values of the same type (lists, tuples and maps compare by value) |
| `< <= > >=` | numbers |
| `+ -` | numbers |
| `* / %` | `int / int` and `int64 / int64` are integer division (`div`); `float / float` is float division; `%` needs two integers of the same type |
| unary `-`, `!`, casts | |
| `m[key]`, `m.key`, calls | postfix, tightest |

`...` is not an operator: it only appears inside list and map literals and
list patterns.

## Numbers and conversions

- Where a `float` is expected, an `int` or `int64` is converted
  automatically: arguments, `return`, `let x: float = 1;`, and mixed
  arithmetic or comparisons (`x / 2.0`, `n < 1.5`). The other way round is
  never automatic.
- `int64` converts to `int` automatically. `int` to `int64` needs a cast,
  which raises `int_overflow` if the value does not fit. Integer literals can
  be used directly where an `int64` is expected. Mixing `int` and `int64` in
  arithmetic gives an `int`.
- Casts: `(int) x` and `(int64) x` truncate a float toward zero, like
  Erlang's `trunc` (`(int) -2.7` is `-2`); `(float) n` converts to `float`.
  A cast binds like unary `-`: `(int) x * 2` is `((int) x) * 2`.

```potion
module Conversions {
    export function average(a: int, b: int): float {
        return (a + b) / 2.0;              // int + int, then converted to float
    }

    export function rounded_down(x: float): int {
        return (int) x;
    }

    export function to_int64(n: int): int64 {
        return (int64) n;                  // raises int_overflow if n is too big
    }
}
```

## Calling other modules

```potion
// file: Geometry.potion
module Geometry {
    export function area(w: float, h: float): float {
        return w * h;
    }
}
```

```potion
// file: Shapes.potion
module Shapes {
    export function room_area(w: float, h: float): float {
        return Geometry.area(w, h);
    }
}
```

- `Module.function(...)` calls an exported function of another Potion
  module. Arity, argument types and the pure rule are checked at compile time.
- Without a [project](projects.md), `Geometry` is looked up as
  `Geometry.potion` next to the calling file, then in the `-I` directories,
  and is compiled too: `potion build Shapes.potion` writes both
  `Potion.Shapes.beam` and `Potion.Geometry.beam`. In a project, modules are
  found by the name they declare, whatever the file is called.

## Namespaces and `use`

```potion
// file: System/Math.potion
namespace System;

module Math {
    export function square(x: int): int {
        return x * x;
    }
}
```

```potion
// file: App.potion
use System;

module App {
    export function f(): int {
        return Math.square(3) + System.Math.square(4);
    }
}
```

- `namespace System;` goes first in the file, followed by any `use` lines,
  then extern declarations and the module. Namespaces nest:
  `namespace System.Text;`.
- The module's full name is `System.Math`. Its BEAM name is
  `'Potion.System.Math'`, and `potion run System.Math square 5` runs it.
  Modules in different namespaces may share a short name (`System.Math`,
  `Legacy.Math`); a full name may only be defined once.
- `R.f()` in a file with `namespace N;` and `use U;` lines can mean `N.R`,
  `U.R` or `R` (a module without a namespace). A module of the file's own
  namespace always wins, so files of one namespace call each other by short
  name without `use`. Otherwise exactly one candidate must exist; if several
  do, the compiler lists them and asks for the full name, which always works.
- Extern module names (see [interop](interop.md)) are global and are not
  affected by namespaces. An extern name that could also mean a module is an
  ambiguity error.
- An unused `use` is a warning. In a project, so is a `use` that names a
  namespace with no modules.
- Without a project, `System.Math` is looked up as `System/Math.potion` or
  `Math.potion` in the calling file's directory, in the root directory of its
  namespace (`src/` for `src/System/Text/Format.potion` in
  `namespace System.Text`), and in the `-I` directories. The file must
  declare that full name.
- `namespace` and `use` are only keywords at the top of a file; elsewhere
  they are ordinary names.

## Compile-time checks

Besides types, the compiler checks that:

- every path of a function with a return type returns a value, and nothing
  follows a `return`;
- variables are declared before use and only used in their block;
- calls have the right number and types of arguments, and only call exported
  functions of other modules;
- pure functions only call pure functions (see [pure functions](pure-functions.md)).

It warns about functions that no exported function can reach (not exported
and never called, or only calling each other). They are still type-checked,
but left out of the generated code:

```potion
module Warned {
    export function used(): int {
        return 1;
    }

    // warning: function `lonely` is never used ...; it is left out of the output
    function lonely(): int {
        return 2;
    }
}
```

The type checker reports one error at a time, with the file, line and column:

```potion
// error: expected `int`, found `float`
module Broken {
    export function f(): int {
        return 1.5;
    }
}
```
