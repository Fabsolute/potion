# The language

A Potion file holds one module, and any number of [structs](#structs). A
module is a set of functions; functions are private to their module unless
marked `export`.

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
| `number` | an `int` or a `float`, see [`number`](#numbers-that-are-either-number) | integer or float |
| `bool` | `true`, `false` | `true`, `false` atoms |
| `void` | no value | the atom `ok` |
| `atom` | `#ok`, `#"two words"` | atom |
| `atom<#table>` | an atom of that tag, see [tagged atoms](#tagged-atoms) | atom |
| `string` | `"text"`, UTF-8 | binary (the same as an Elixir string) |
| `bytes` | `bytes[0x89, u16(n), ...rest]`, see [`bytes`](#bytes-binary-data) | binary |
| `list<T>` | `[1, 2, 3]`, `[]` | list |
| `(T1, T2, ...)` | `(#ok, 5)`, `(x,)` | tuple `{ok, 5}` |
| `map<K, V>` | `{tea: 3}`, `{"tea": 3}`, `{}` | map `#{tea => 3}` |
| `Fn<A, B, R>` | `(a, b) -> a + b`, see [lambdas](#lambdas-and-function-types) | function of two parameters |
| `#ok` | only the atom `ok` | atom |
| `A \| B` | a value of type `A` or `B` | either |
| `unknown` | any value, see [`unknown`](#unknown) | the value as it is |

- `int` is unbounded, like Erlang integers, also in pure functions (see
  [pure functions](pure-functions.md#int-in-pure-functions)). `int64` is
  checked: `+ - * /` and unary `-` on `int64` raise `int_overflow` when the
  result does not fit in 64 bits (`erlang:error(int_overflow)`).
- An atom is `#` and its name: `#ok`, `#not_found`, `#valid?`. A name
  that is not a plain name goes in quotes, `#"two words"` (without
  `${...}`), and keywords are names too: `#module`, `#true`. Atoms are
  written the same way in types (`int | #none`, `ref<#timer>`), patterns,
  map keys (`{#tea: 3}`, the same as `{tea: 3}`) and map access (`m[#tea]`,
  the same as `m.tea`). Keys written `tea:` in maps, keyword lists and
  named arguments stay as they are. `:ok`, as atoms were written before,
  is an error that says to write `#ok`.
- String escapes: `\n \t \r \0 \\ \" \$`. A string may not span lines.
  `${...}` puts a value into a string, see [values in strings](#values-in-strings).
- An empty list takes its element type from the context:
  `let xs: list<int> = [];`. Mixed numbers make a `list<float>` (`[1, 2.5]`),
  and a `list<int64>` can be used where a `list<int>` is expected.
- `atom`, `string`, lists, tuples and maps support `==` and `!=`, which
  compare by value. Everything else on strings and lists is done with Erlang
  or Elixir functions (see [interop](interop.md)).

## Values in strings

`"Hello ${name}"` puts the value of an expression into the text; the
result is a `string`.

```potion
module Greet {
    function day(n: int): #weekday | #weekend {
        return match (n % 7) {
            5 | 6 -> #weekend,
            _ -> #weekday,
        };
    }

    export function greet(name: string, visits: int, rate: float, nick: Option<string>): string {
        const shown = nick ?? name;
        return "Hello ${shown}! Visit ${visits + 1} on a ${day(visits)}, ${rate * 100.0}% done, ${visits > 3}";
    }
}
```

- Any expression goes between `${` and `}`: calls, `|>`, `?`, `try`,
  strings with their own `${...}`. They run left to right, once each.
  `${` and its `}` stay on one line, like the string (not in a `"""`, see
  [below](#text-of-several-lines)), and `"${}"` is an
  error.
- A `string` goes in as it is; `int` and `int64` as `Int.to_string` writes
  them, `float` as `Float.to_string`, `bool` as `true`/`false`, an atom as
  its name (`#ok` as `ok`), and so does a union of atoms
  (`#weekday | #weekend`).
- Any other type is an error: a union such as `int | #none` or
  `Option<T>` (take it apart with `match` or `??` first),
  a struct (write `${order.to_string()}`), unless it has an [implicit
  cast](#casts-of-structs) to `string`,
  lists, tuples, maps, `bytes`, `pid`, `server`, `ref`, functions, `void`
  and type parameters.
- A lone `$` is an ordinary character (`"$5"`), and `\${` writes `${`.
- Not in patterns (`"user:" + id` matches a prefix) and guards (in pure
  functions only of numbers, strings, `bool` and atom literal types), nor in atom names (`#"a ${x}"`), quoted map keys (write
  `{["a ${x}"]: 1}`) or strings in `bytes[...]`.

### Text of several lines

`"""` starts and ends a string that may span lines and have `"` in it:

```potion
module Letters {
    export function reminder(name: string, items: list<string>): string {
        return """
            Dear ${name},

            your "tea box" is waiting:
              ${match (items) {
                [] -> "(nothing yet)",
                [first, ...rest] -> "${first} and ${List.length(rest)} more",
              }}
            """;
    }

    export function quoted(): string {
        return """She said "hi".""";
    }
}
```

- The text starts on the line after the `"""`, and the closing `"""` is on
  a line of its own. Neither of the two line breaks next to the quotes is
  part of the text: `reminder` ends in `more`. For a line break at the end,
  leave an empty line there.
- The closing line's indentation is taken off every line, so the text can
  be indented like the code around it; `  (nothing yet)` above keeps two
  spaces. A line that is indented less is an error (an empty one is not),
  and so are tabs where the closing line has spaces.
- A `"""` text on one line stays as it is, spaces too: `"""She said
  "hi"."""`. A `"` may also be the last character (`"""say "hi""""`); three
  in a row are written `\"""`.
- Escapes and `${...}` are those of other strings, but here a `${...}` may
  span lines. The value goes in as it is: its own lines are not indented.
- It is a `string` like any other, also as a pattern or a constant. `sql`
  and `html` take it as well: `sql"""..."""`.

## Tuples

```potion
module Tuples {
    export function divide(a: int, b: int): (atom, int) {
        if (b == 0) {
            return Error(0);
        }
        return Ok(a / b);
    }

    export function quotient(a: int, b: int): int {
        const (status, value) = divide(a, b);   // take a tuple apart
        if (status == #ok) {
            return value;
        }
        const (_, zero) = divide(a, b);         // `_` skips an element
        return zero;
    }

    export function nested(): int {
        const (a, (b, c)) = (1, (2, 3));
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
- On the BEAM a Potion tuple is an ordinary tuple: `(#ok, 5)` is `{ok, 5}`.
- `let (a, _, (b, c)) = expr;` takes a tuple apart; the pattern must have the
  tuple's number of elements.
- Braces are for maps: `{#ok, 5}` is an error that suggests `(#ok, 5)`.
- Patterns nest: `let ((a, b), [c, ...rest], {tea}) = value;` mixes tuple,
  list and map patterns.

## Lists

```potion
module Lists {
    export function sum(xs: list<int>): int {
        if (xs == []) {
            return 0;
        }
        const [first, ...rest] = xs;            // first element and the rest
        return first + sum(rest);
    }

    export function build(xs: list<int>): list<int> {
        const more = [0, ...xs];                // in front: no copy of `xs`
        return [...more, 4, ...[5, 6]];       // `++`: copies the left side
    }

    export function pair(xs: list<int>): int {
        const [a, b] = xs;                      // exactly two elements
        const [c, _, ..._] = xs;                // two or more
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
- `match` takes lists apart with the same patterns, and also matches `[]`:
  `match (xs) { [] -> 0, [first, ...rest] -> first }`.

### Keyword lists

Erlang and Elixir pass options and settings as lists of `{key, value}`
tuples and bare atoms. Potion writes them with keys, as in a map, inside
brackets:

```potion
extern module proplists {
    function get_bool(key: atom, options: [port: int, #inet]): bool;
}

module Listen {
    export type Options = [port: int, name: string, "x-request-id": string, #inet];

    export function options(name: string, ipv4: bool): Options {
        const key = #name;
        return [port: 4000, [key]: name, ...(ipv4 ? [#inet] : [])];
    }

    export function first_port(options: Options): int {
        return match (options) {
            [port: p, ..._] -> p,
            _ -> 80,
        };
    }

    export function port(options: Options): int {
        return Keyword.get(options, #port) ?? 80;
    }

    export function ipv4(): bool {
        return proplists.get_bool(#inet, [port: 4000, #inet]);
    }
}
```

- `[port: 4000, #inet]` is the list `[(#port, 4000), #inet]`, in Erlang
  `[{port, 4000}, inet]`. Keys are written as in [map literals](#maps):
  `port:` is the atom `#port`, `"x-request-id":` a string, `[key]:` the
  value of `key`. The order stays as written and a key may come more than
  once. Spreads mix in other lists, and `(#port, 4000)` may still be
  written as a tuple.
- The type takes the same form: `[port: int, "x-request-id": string, #inet]`
  is `list<(#port, int) | (string, string) | #inet>`; both spellings are
  the same type, and messages show the second. Every key is optional. A
  string key is not checked by name. An entry the type does not have is
  an error that lists the keys it has.
- The brackets are always written: `f(port: 4000)` is a
  [named argument](#defaults-and-named-arguments).
- In a pattern, `[port: p, ...rest]` matches a list whose first entry is
  `(#port, p)`. There `x: int` is an entry too: to check the type of an
  element, write `(x: int)`.
- The lib's `Keyword` reads them. The result's type
  [comes from the key](#types-by-key): on a `[port: int, #inet]`,
  `Keyword.get(options, #port)` is an `Option<int>` (the first entry with
  the key), `Keyword.get_all(options, #port)` a `list<int>` (all of them, in
  order), and `Keyword.has(options, #inet)` a `bool` (true for the atom
  `#inet` and for an entry `(#inet, _)`). For `get` and `get_all` a key the
  type does not have is an error, as is one that is only there as an atom;
  `has` takes any atom. A key only known as an `atom` may be any of them:
  `Option<int | string>`.
- Without a written type, a literal's keys are `atom`s: `const o = [port:
  4000, name: "shop"]` is a `list<(atom, int) | (atom, string)>`. Then any
  key is accepted and may pick an entry of each type, so `Keyword.get(o,
  #name)` is an `Option<int | string>`. Write the type, `const o: [port:
  int, name: string] = ...`, for an `Option<string>` and an error on a key
  it lacks.

## Maps

```potion
module Maps {
    export function prices(): map<string, float> {
        return {"tea": 3, "coffee": 4.5};      // int values convert to float
    }

    export function stock(): map<atom, int> {
        return {tea: 12, coffee: 7};           // `tea:` is the atom key `#tea`
    }

    export function read(): int {
        const s = {tea: 12, coffee: 7};
        return s.tea + s[#coffee];            // `s.tea` is `s[#tea]`
    }

    export function price(name: string): float {
        const all = prices();
        if (!Map.has_key(all, name)) {
            return 0;
        }
        return all[name];                     // the key is known to be there
    }

    export function sure(name: string): float {
        return unchecked prices()[name];      // raises {badkey, Name} if missing
    }

    export function restock(item: atom, amount: int): map<atom, int> {
        const s = stock();
        return {...s, [item]: unchecked s[item] + amount, cake: 1};   // add or replace keys
    }

    export function merged(): map<atom, int> {
        return {...stock(), ...{muffin: 4, tea: 1}};   // later entries win
    }

    export function take_apart(): int {
        const {tea, coffee: c} = unchecked stock();   // other keys may exist
        return tea + c;
    }

    export function shorthand(): map<atom, string> {
        const tea = "green";
        const coffee = "black";
        return {tea, coffee};                 // `{tea: tea, coffee: coffee}`
    }

    export function nested(): int {
        const shop = {stock: stock(), minimum: {tea: 5}};
        return shop.minimum.tea;
    }
}
```

- `map<K, V>` maps keys of one type to values of one type. Keys can be of
  any type, including tuples: `map<(int, int), string>`.
- Keys in a map literal:
  - a bare name is an atom: `{tea: 3}` is `{#tea: 3}`;
  - literals stay as they are: `{"tea": 3}`, `{1: "one"}`, `{#ok: 1}`;
  - any other expression goes in brackets: `{[key]: 3}`, `{[(1, 2)]: 3}`.
    A list key needs two pairs: `{[[1, 2]]: 3}`;
  - a bare variable alone is shorthand: `{tea}` is `{tea: tea}`, and it
    mixes with other entries: `{tea, coffee: 5}`.
- `{}` is the empty map. Like `[]`, it takes its type from context:
  `let m: map<string, int> = {};`.
- Reading: `m[key]` for any key type, `m.tea` as short for `m[#tea]`
  (only on maps with atom keys). Reads chain: `shop.minimum.tea`,
  `m["a"]["b"]`. The key must be known to be there, or the read is marked
  `unchecked`: see [Keys that are there](#keys-that-are-there).
- `m[key] = value;` (also `m.tea = 1;`, `m[key] += 1;`) puts into `m` a
  copy with that key added or replaced, as `m = {...m, [key]: value};`
  does; other holders of the old map keep it. See
  [Statements](#statements).
- `...m` inside a map literal copies the entries of `m`: `{...m, tea: 10}`
  is `m` with `#tea` added or replaced (Erlang's `M#{tea => 10}`), and
  `{...a, ...b}` merges two maps (`maps:merge/2`). Later entries win.
  Both sides must have the same map type.
- `let {tea, coffee: c} = m;` takes a map apart: `{tea}` binds `tea` to the
  value of `#tea`, `coffee: c` binds `c`. Keys are written as in literals
  (`{"tea": t}`, `{[key]: v}`), values can be further patterns
  (`{minimum: {tea}}`, `{pair: (a, b)}`), and the map may have other keys.
  It reads the keys, so they must be known to be there, too; `= unchecked
  m;` skips that check, and `else { ... }` says what happens without them.
- Numbers convert to `float` where a `float` is expected, also for keys:
  in a `map<float, V>`, `{1: x}` and `m[1]` use the key `1.0`. Erlang maps
  tell `1` and `1.0` apart, and so do Potion's types.
- Other map operations (size, keys, removing a key, iterating) go through
  Erlang's or Elixir's map functions with [extern](interop.md).

### Keys that are there

`m[key]` compiles only where the key is known to be in the map:

```potion
module Keys {
    export function price(m: map<string, int>, name: string): int {
        if (!Map.has_key(m, name)) {
            return 0;
        }
        return m[name];
    }

    export function add(m: map<string, int>, name: string): map<string, int> {
        m["total"] = 0;
        m["total"] += 1;                      // just assigned
        unchecked m[name] += 1;               // raises badkey if missing
        return m;
    }

    export function other(m: map<string, int>): int {
        const n = unchecked m["tea"] + 1;     // (unchecked m["tea"]) + 1
        return n + m["tea"] + (Map.get(m, "milk") ?? 0);
    }
}
```

- What makes a key known: `Map.has_key(m, key)` in a condition, wherever a
  check [narrows](#narrowing) a type (`if`, `c ? a : b`, `&&`, `||`,
  `while`, a guard, the `if` of a comprehension); `m[key] = value;`; a map
  written out with the key, `const m = {"tea": 3};` (also `{...m, milk: 1}`
  and a copy of such a map); a pattern with the key; and an earlier
  statement's `unchecked m[key]`, which would have raised.
- It ends when `m` or `key` is assigned. `m[other] = 3;` ends nothing, as an
  assignment takes no key away. In a loop that assigns `m` or `key`, a round
  starts without it.
- Two keys may be the same at run time. In `{[a]: {x: 1}, [b]: {y: 2}}` the
  second value replaces the first when `a == b`, and `m[a]` then has no `x`;
  `m[b] = {y: 2};` does the same. So `m[a]` stays known, and of the keys
  inside it the ones that the later value has, too. All of them stay where
  the two keys are known to differ: two different literals, or a check
  `a != b` (or `a != "tea"`) before the map is written, in the same places
  as above, until `a` or `b` is assigned:

  ```potion
  module TwoKeys {
      export function either(a: string, b: string): int {
          const m = {[a]: {x: 1}, [b]: {x: 2, y: 3}};
          return m[a].x + m[b].y;           // both values have `x`
      }

      export function price(a: string, b: string): int {
          if (a == b) {
              return 0;
          }
          const m = {[a]: {x: 1}, [b]: {y: 2}};
          return m[a].x;                    // `a` and `b` differ here
      }
  }
  ```
- The map is a variable, a field or a key (`order.lines["tea"]`), and the key
  a literal or a variable. What a call gives is read with `unchecked`, or put
  into a variable first.
- `m.tea`, `m[key] += 1;`, `m[key] ??= 1;` and `let {tea} = m;` read keys and
  follow the same rule. A pattern that may fail does not: in a `match`, in
  `let ... else` or in the head of a `for`, a map without the key does not
  fit. A parameter of a function without clauses cannot be a map pattern:
  take the map apart in the body.
- `unchecked m[key]` reads without the check, and raises `{badkey, Key}` if
  the key is missing, like Erlang's `maps:get/2`. It covers the path of keys
  and fields after it (`unchecked shop["a"].stock[k]`) and nothing else:
  `unchecked m[key] + 1` is `(unchecked m[key]) + 1`. Before an assignment it
  is about the keys that are read: `unchecked m[key] += 1;`.
- `Map.get(m, key) ?? 0` gives a default instead.

```potion
// error: nothing here says that the map has this key
module Wrong {
    export function price(m: map<string, int>, name: string): int {
        return m[name];
    }
}
```

## Union types

```potion
module Division {
    type DivideResult = (#ok, int) | (#error, string);

    export function divide(a: int, b: int): DivideResult {
        if (b == 0) {
            return Error("division by zero");
        }
        return Ok(a / b);
    }

    export function find(xs: list<int>, wanted: int): int | #none {
        return match (xs) {
            [] -> #none,
            [x, ..._] if x == wanted -> x,
            [_, ...rest] -> find(rest, wanted),
        };
    }
}
```

- `Ok(a / b)` is the tuple `(#ok, a / b)`, and `Error(reason)` is
  `(#error, reason)`: `Ok` and `Error` are `Core`'s
  [named patterns](#named-patterns), another spelling of these shapes, so
  `DivideResult` could also be written `Ok(int) | Error(string)`.
- An atom written as a type (`#ok`, `#none`, `#"two words"`) accepts only
  that atom, so a typo such as `(#okk, 5)` is a compile error. `#ok` fits
  where an `atom` is expected.
- `A | B | ...` is a value of one of the members. Unions are written inline
  (`int | #none`, used instead of null) or named with `type Name = ...;`
  inside a module. A `type` name is private to its module unless it is
  `export type` (see [types of other modules](#types-of-other-modules));
  either way other modules see the full type in the function's signature. `DivideResult` above is spelled out to show a union; it is the same
  as the built-in `Result<int, string>` (see [generics](#generics)), which
  is what code normally writes. A `type` may refer to itself (see
  [recursive types](#recursive-types)). Names may take type parameters (see [generics](#generics)),
  and `Result<T, E>` and `Option<T>` are built in.
- The members must be told apart at run time by the kind of value, a
  tuple's size and atoms: `int | int64`, `list<int> | list<string>` (the
  empty list is both), `map<...> | map<...>` and `bool | atom` are errors.
  `(#ok, int) | (#error, string)` is fine: the first elements differ.
- A union value cannot be used as one of its members (`+` on `int | string`
  is an error) until `match` has taken it apart. Numbers are the exception:
  see [`number`](#numbers-that-are-either-number).
- An atom literal is of its literal type: `let r = (#ok, 5);` is an
  `(#ok, int)`, which fits `DivideResult`. In lists and maps atoms count as
  `atom` (`[#a, #b]` is a `list<atom>`). List and map literals whose values
  have different types that can be told apart get a union element type
  (`[1, #none]` is a `list<atom | int>`).
- On the BEAM nothing changes: `(#ok, 5)` is `{ok, 5}`, and specs say
  `{error, binary()} | {ok, integer()}`.

## Recursive types

A `type` or a struct may refer to itself by name, directly or through
other types, in other modules too:

```potion
module Shapes {
    export type Json = int | string | bool | #null | list<Json> | map<string, Json>;
    export type Tree<T> = (#node, Tree<T>, T, Tree<T>) | #leaf;
    type Msg = (#hello, pid<Msg>) | #bye;

    export function count(j: Json): int {
        return match (j) {
            items: list<Json> -> List.reduce(items, 1, (n, item) -> n + count(item)),
            _ -> 1,
        };
    }

    export function size<T>(t: Tree<T>): int {
        return match (t) {
            #leaf -> 0,
            (#node, l, _, r) -> size(l) + 1 + size(r),
        };
    }

    export function demo(): int {
        const doc: Json = [1, ["a", true], {["k"]: #null}];
        return count(doc) + size((#node, #leaf, "x", #leaf));
    }
}
```

- It may appear anywhere in its own definition: in a tuple, `list<...>`,
  `map<...>`, `pid<...>`, a function type or a generic type such as
  `Option<...>`. Export and private rules are as for any `type`.
- A generic `type` refers to itself only with its own parameters, in the
  same order: `type Rose<T> = (T, list<Rose<int>>);` is an error ("`Rose`
  must refer to itself as `Rose<T>`"), also when it comes back through
  another `type`. A struct's fields have no such rule:
  `struct Nest<T>(value: T, next: Nest<(T, T)> | #none = #none);` is fine.
- Something must stand between a type and itself: `type A = A | int;` is
  an error. So is a type no value can have, as every value would need
  another one inside: `type Bad = (int, Bad);`, `struct Bad(next: Bad);`.
  Add a case without it (`| #none`) or use a list.
- Two recursive `type`s of the same shape are the same type, as with other
  `type` names; two structs are different types.
- `match` opens a recursive value one level at a time, and checks for
  missing cases as usual. Error messages show the name (`Shapes.Tree<int>`),
  not what it stands for.
- A list or map literal is a recursive type only where one is expected:
  `let doc: Json = [...]`. A recursive type that is a list (or tuple, ...)
  is used as one: `for` goes over a `type Deep = list<Deep>;`.
- What an `extern` function returns is checked all the way down, a `string`
  for being valid UTF-8 (no check with `unchecked`); a struct inside is
  checked only for being that struct.
- Values on the BEAM are the same as without the name. Pure functions do not
  take recursive types yet.

## Tagged atoms

`atom<#table>` is an atom tagged with what made it, for libraries that hand
out names: only what `ets.new` gave goes to `ets.insert`. `ref<#timer>` is the
same for [references](#timers-and-refs), and `tagged<#port, #tcp>` for
[any handle](#tagged-types).

```potion
extern module ets {
    unchecked function new(name: atom, options: list<atom>): atom<#table>;
    unchecked function insert(table: atom<#table>, row: (string, int)): bool;
}

module Prices {
    type Table = atom<#table>;

    export function open(): Table -> ets.new(#prices, [#named_table]);

    export function add(prices: Table, name: string, cents: int): bool {
        return ets.insert(prices, (name, cents)); // ets.insert(#prices, ...) does not compile
    }
}
```

- The tag is only known to the compiler; at run time the value is a plain
  atom. So `atom<#table> | #none` is not a valid union (`Option<Table>` is),
  an extern function that gives a tagged atom must be declared `unchecked
  function`, and `Unknown.to` cannot check one.
- A tagged atom goes where an `atom` is taken, also in `${...}`. An `atom`, or
  an atom of another tag, does not go where a tagged one is.
- `node` ([Nodes](nodes.md)) is declared this way in lib/Core.potion:
  `export type node = atom<#node>;`.
- Messages show a tagged type by the `type` name it was written with:
  ``expected `Table`, found `node` ``, and `Prices.Table` in another module.
- They are not usable in pure functions yet.

### Tagged types

`atom<T>`, `ref<T>`, `pid<T>` and `task<T>` are ordinary types of
lib/Core.potion, made from one built-in type, `tagged<Kind, T>`, or
`tagged<Kind>` without a tag:

```potion skip
export type atom<T> = tagged<#atom, T>;
export type ref<T> = tagged<#ref, T>;
export type pid<T> = tagged<#pid, T>;
export type task<T> = tagged<#task, T>;
```

`Kind` is what the value is at run time: `#atom`, `#pid`, `#port` or `#ref`.
(`regex`, `Sql`, `Html` and `Topic<K, M>` are made the same way, with kinds of
their own: `export type regex = tagged<#regex>;`.) The tag `T` is only known to the
compiler. A program gives a handle of Erlang's its own type the same way:

```potion
extern module gen_tcp {
    unchecked function listen(port: int, options: list<atom>): Result<tagged<#port, #tcp>, atom>;
    unchecked function close(socket: tagged<#port, #tcp>): void;
}

struct Listener(handle: Handle) { // Listener("hello") does not compile
    type Handle = tagged<#port, #tcp>;

    export function close(l: Listener) {
        gen_tcp.close(l.handle);
    }
}
```

- The rules are those of tagged atoms: a value of one tag does not go where
  another is taken, and only an `unchecked` extern function gives one.
- The tag of a `pid<T>` is the type of the messages it takes, and that of a
  `task<T>` its result. A task only gives its result, so a `task<int64>` goes
  where a `task<int>` is taken; the messages of two `pid`s must be the same.
- Without a tag, `tagged<#port>` is any port, `tagged<#pid>` any process (which
  can be sent nothing: its messages are not known; a server goes there too) and `ref` (`tagged<#ref>`)
  any reference. `ref<#timer>` goes where a `ref` is taken, not the other way
  round. An extern function that gives one needs no `unchecked`: that the
  value is a port, a process or a reference is checked when the program runs.

## `unknown`

`unknown` is the type of any value, as `unknown` in TypeScript: a message
that any process may send, what an Erlang function gives, a value kept
for someone else. It is written by hand only, never worked out by the
compiler:

```potion
struct Point(x: int, y: int);

module Inbox {
    export function describe(v: unknown): string {
        return match (v) {
            0 -> "zero",
            n: int -> "the int ${n}",
            b: bytes -> match (Bytes.to_string(b)) {
                Ok(text) -> "the string ${text}",
                #none -> "${Bytes.size(b)} bytes",
            },
            Point(x, y) -> "a point",
            (#ok, inner) -> "ok and something",
            items: list<unknown> -> "a list of ${List.length(items)}",
            _ -> "something else",
        };
    }

    export function sum(v: unknown): Result<int, string> {
        const numbers = Unknown.to<list<int>>(v)?;
        return Ok(List.sum(numbers));
    }

    export function demo(): list<string> {
        const values: list<unknown> = [0, 7, "tea", Point(1, 2), (#ok, 1.5), [1, 2]];
        return List.map(values, describe);
    }
}
```

- Every value but `void` converts to `unknown`, also inside a list, a
  tuple or a map: a `list<int>` is a `list<unknown>`. Nothing converts
  back on its own.
- An `unknown` is stored, passed, returned and compared with `==` and
  `!=`. Nothing else works on one: no arithmetic, no `${...}`, no fields.
- `match` looks into it, and needs `_` (or a name): an `unknown` can be any
  value. What a pattern takes apart is `unknown` again (`inner` above), and
  a list's elements and a map's values too. A struct pattern gives its
  fields their types, for a struct that is not generic.
- A typed pattern names a type that a guard checks whole when the program
  runs: `int`, `float`, `bool`, `atom`, `bytes`, a struct that is not
  generic, `list<unknown>`, `map<unknown, unknown>` and `pid<void>`, or a union of these. `xs:
  list<int>` is an error: the elements would not be checked.
- `s: string` is an error too, and so is `"GET " + path`: a string is a
  binary of valid UTF-8, and a guard sees only that it is a binary. Match
  `b: bytes`, and `Bytes.to_string(b)` gives the text, or `#none`. A fixed
  text (`"tea"`) is a pattern as on any value.
- `Unknown.to<T>(value)` of the lib gives `Ok(value)` if the value is a
  `T`, checked all the way down (a `string` for being valid UTF-8, each
  element of a list, the fields of a generic struct, a recursive type), else an `Error` that names `T`.
  Nothing is converted: `1` is not a `float`. `T` must be known where it
  is called (in a generic function, it may be a type parameter with the
  constraint `json`, by itself: `Unknown.to<T>(value)`), and cannot be a function, a `pid`, a server, a `ref`, a
  `task` or a `stream`, which a value does not show. It is called, not
  used as a function value.
- `unknown | int` is an error: `unknown` is already any value. A type
  parameter may stand for `unknown`, which fits no constraint (`number`,
  `json`, an interface).
- What an `extern` function gives as `unknown` is not checked, and needs no
  `unchecked`. `receives unknown` takes any message.
- `unknown` has no JSON form (check it first: `Unknown.to<Json>(value)`),
  and is not used in pure functions or `extern rust`.

```potion
// error: this `match` does not cover every `unknown`: add a `_ -> ...` arm
module Wrong {
    export function f(v: unknown): int {
        return match (v) {
            n: int -> n,
        };
    }
}
```

```potion
// error: a typed pattern on an `unknown` names a type that can be checked whole when the program runs, and `list<int>` cannot
module Wrong {
    export function f(v: unknown): int {
        return match (v) {
            xs: list<int> -> List.sum(xs),
            _ -> 0,
        };
    }
}
```

```potion
// error: a `match` on an `unknown` cannot tell a `string` from other `bytes`: match `b: bytes` and get the text with `Bytes.to_string(b)`, which is `#none` when it is not valid UTF-8
module Wrong {
    export function f(v: unknown): string {
        return match (v) {
            s: string -> s,
            _ -> "",
        };
    }
}
```

```potion
// error: `Unknown.to` cannot check a `Fn<int, int>`: what a function takes and gives cannot be checked
module Wrong {
    export function f(v: unknown): Result<Fn<int, int>, string> {
        return Unknown.to<Fn<int, int>>(v);
    }
}
```

Example: [examples/Unknowns.potion](../examples/Unknowns.potion).

## match

```potion
module Matching {
    export function describe(result: Result<int, string>): string {
        return match (result) {
            Ok(0) -> "zero",
            Ok(n) if n > 100 -> "big",
            Ok(_) -> "small",
            Error(reason) -> reason,
        };
    }

    export function classify(n: int): atom {
        return match (n) {
            0 -> #zero,
            1..9 -> #digit,                   // both ends included
            _ -> #other,
        };
    }

    export function label(value: int | string | #none): string {
        return match (value) {
            n: int -> "a number",
            "user:" + id -> id,               // a string starting with "user:"
            s: string -> s,
            #none -> "nothing",
        };
    }

    export function halve(n: int): int {
        const half = match (n % 2) {
            0 -> n / 2,
            _ -> {
                return -1;                    // leaves `halve`
            }
        };
        return half;
    }

    export function split(stock: map<atom, int>): (int, map<atom, int>) {
        return match (stock) {
            {tea, ...others} -> (tea, others),   // `others`: the other keys
            _ -> (0, stock),
        };
    }

    export function who(message: (atom, int), id: int): string {
        return match (message) {
            (#user, ==id) -> "me",            // the value equals `id`
            (#user, _) -> "someone else",
            _ -> "not a user",
        };
    }

    export function positive(result: Result<int, string>): Result<int, string> {
        return match (result) {
            Ok(n) as whole if n > 0 -> whole,   // `whole`: the matched value
            Ok(_) -> Error("not positive"),
            Error(_) as failed -> failed,
        };
    }

    export function busy(queue: list<int>, seen: map<int, bool>): bool {
        return match (queue) {
            [first, ..._] if List.length(queue) > 3 && !Map.has_key(seen, first) -> true,
            _ -> false,
        };
    }
}
```

- `match (value) { pattern -> result, ... }` is an expression. The first arm
  whose pattern matches (and whose `if` guard is true) runs. It compiles to
  an Erlang `case`.
- The value goes in parentheses; without them it is an error that shows
  them. `match (a, b) { ... }` matches the tuple `(a, b)`. An arm's guard
  (`n if n > 100 ->`) takes no parentheses. The names an arm binds cannot
  be assigned.
- Patterns:

  | Pattern | Matches |
  |---|---|
  | `x`, `_` | anything (`x` is bound to it) |
  | `0`, `-1.5`, `"tea"`, `#ok`, `true` | that value |
  | `1..9` | a number from 1 to 9, both included |
  | `"user:" + id` | a string that starts with `user:`; `id` is the rest |
  | `n: int`, `_: string` | a value of that type, for a union |
  | `(a, #ok, _)` | a tuple of that size |
  | `[]`, `[a, b]`, `[first, ...rest]` | a list of that length (or longer, with `...`) |
  | `[port: p, #inet, ...rest]` | a [keyword list](#keyword-lists) starting with `(#port, p)` and `#inet` |
  | `{tea, coffee: c, "x": 1, [key]: v, ...others}` | a map with those keys (others may exist) |
  | `==id` | a value equal to the variable `id` (as `==`); binds nothing |
  | `pattern as name` | what `pattern` matches; `name` is bound to the whole value |
  | `Ok(n)`, `Circle(r)`, `Rect(w: w)` | the shape of a [named pattern](#named-patterns): `(#ok, n)` |
  | `#sat \| #sun`, `(#a \| #b, n)` | any of the alternatives |

  Patterns nest. A typed name inside a map value needs parentheses:
  `{tea: (t: int)}`, because `{tea: int}` would bind a name; that is an
  error that says so.
- A plain name has the type of what the arms before it left: in
  `match (v) { #none -> 0.0, s -> s.area() }` on a `Shape | #none`, `s` is a
  `Shape`. Only arms without a guard that take a member of the union
  completely count (`0 -> ...` takes no `int`, `Ok(0) -> ...` no `Ok`). See
  [Narrowing](#narrowing).
- `as` works on any pattern, also nested (`[(a, _) as first, ...rest]`) and
  in `let` and `let ... else`. The name has the type of what the pattern
  matched: in `Ok(n) as whole` on a `Result<int, string>`, `whole` is
  `(#ok, int)`.
- `p1 | p2 | ...` matches what any alternative matches, at the top of an
  arm or nested (`(#day, #sat | #sun)`), in `match`, `receive` and `if
  let`, not in `let`. Every alternative must bind the same names; a name
  has the union of its types in the alternatives (`(#i, x) | (#f, x)` on
  `(#i, int) | (#f, float)` makes `x` an `int | float`). A guard or `as`
  after the last alternative applies to the whole group:
  `#sat | #sun as day if open -> ...`. The alternatives count together for
  the missing-case check. In a typed name `n: int | float` the `|` belongs
  to the type; write `(n: int) | (n: float)` for alternatives.
- A name in capitals is a [constant](#constants) (`READ ->`,
  `Files.READ ->`), never a new variable.
- `==id` takes a variable from before the pattern (never a name bound
  earlier in the same pattern) and compares with Potion's `==`: the types
  must be able to share values, so an `int` variable never matches a
  `float` value; that is a compile error, like `1 == 1.0`. Like a literal,
  it does not count as covering a type. It works in `let ... else` (a plain
  `let` cannot use it, because the value might differ).
- In a `match`, a pattern that does not fit means the next arm is tried: a
  map without the key, a list of another length.
- A missing case is a compile error that names a value no arm covers:
  ``this `match` does not cover `(#error, _)` ``. `_` covers the rest. An arm
  with a guard does not count as covering its pattern. Numbers, strings and
  maps need a `_` (or a name) to be covered. An arm that can never run
  (earlier arms match everything it matches) is an error too. When that
  takes comparing ranges, prefixes, maps, `bytes[...]` or `==id`, it is the
  warning `unreachable_arm`: `5` after `1..9`, `"user:1"` after
  `"user:" + id`, `{tea: 2}` after `{tea: _}`.
- Guards may compare, compute and read map keys (`if unchecked m.tea > 1`). The BEAM
  runs guards without side effects, so the only functions they can call are
  these lib functions, which become the matching BEAM guard functions with
  the same result: `List.length`, `Map.size`, `Map.has_key`, `Int.abs`,
  `Int.min`, `Int.max`, `Float.abs` and `Bytes.size`. Other functions are an
  error.
- On the BEAM a guard that fails is false, not an error: the next arm is
  tried. In a guard, a missing key (`m.tea` without `tea`) and a division
  by zero make the guard false instead of raising, and `int64` arithmetic is
  not checked for overflow. The lib functions above cannot fail on values of
  their types.
- `-> value` gives the arm's value. `-> { ... }` is a block of statements,
  which gives no value: when the `match` is used as a value, a block arm must
  leave the function with `return`. Block arms are allowed when the `match`
  is a statement or the whole value of `let` or `return`. A map is a value,
  not a block: after `->` (and a lambda's `->`), `{` starts a map when
  `...`, a key and `:`, `[key]:`, or a name and `,` or `}` follow it
  (`-> {...state, items: {}}`, `-> {tea: 3}`, `-> {tea}`); `{}` is an empty
  block, and `({})` an empty map.
- The arms' values have one type: the expected type when there is one
  (`return match ...`, `let x: T = match ...`), otherwise their common type
  (`0 -> #zero, _ -> #many` gives `#many | #zero`; mixed numbers give
  `float`), or an error if their types cannot be told apart.
- A `match` statement needs no `;` after its `}`.

## Narrowing

```potion
struct Guest(name: string, email: string | #none = #none, visits: int | #none = #none);

module Narrow {
    export function next(port: int | #none): int {
        if (port == #none) {
            return 80;
        }
        return port + 1;                  // `port` is an `int` here
    }

    export function best(xs: list<int>): int | #none {
        let best: int | #none = #none;
        for (const x in xs) {
            if (best == #none || x > best) {
                best = x;                 // the type `best` is declared with stays
            }
        }
        return best;
    }

    export function visit(guest: Guest): Guest {
        let user = guest;
        user.visits ??= 0;                // if it is `#none`
        user.visits += 1;
        return user;
    }

    export function doubled(n: #idle | #busy | int): int {
        return match (n) {
            #idle | #busy -> 0,
            _ -> n * 2,
        };
    }
}
```

- A check with `==` or `!=` against an atom narrows a variable of a union
  type to the members it can still be, where the check tells: in the blocks
  of `if`, and after the `if` when a block leaves (`return`, `raise`,
  `break`, `continue`); on both sides of `c ? a : b`; on the right of `&&`
  and `||`; in and after a `while` (after it only when no `break` leaves
  it); after the `if` of a comprehension or a guard; after `assert` in a
  test. `!`, `&&` and `||` in the condition count. `#none` is not special:
  `#idle | #busy | int` narrows the same way. `atom` and `unknown` do not
  narrow, as they are no unions.
- An assignment narrows too: after `port = 80;`, or `let port: int | #none =
  80;`, `port` is an `int`. (A value of a recursive type, a `Json`, stays
  one.) Where two ways through the code meet, the variable is what it is on
  either of them.
- The variable keeps the type it is declared with: it can be assigned any
  value of it later, `#none` as well. In a loop that assigns it, a round
  starts with the declared type. `let copy = port;` declares `copy` with the
  type `port` is declared with, and it is as narrow as `port` is there.
- A comparison, a pattern or a call that needs the declared type still works
  where the variable is known to be less: `port == #none`, or an arm for
  `#none`, is no error where `port` is an `int`. A `match` needs no arm for
  what the value cannot be there.
- In a `match`, the members that earlier arms without a guard took
  completely are gone for the later arms, for a plain name (`n -> n + 1`)
  and for the variable matched.
- With an `Option`, `Ok(...)` stays around the value: after `if (r == #none)
  { return 0; }`, `r` is an `(#ok, int)`, and `const Ok(n) = r;` needs no
  `else`.
- Fields (`user.email`) and keys (`m["tea"]`, `m[key]`) of a variable narrow
  like variables, until that field or key, the variable, or the variable in
  the key is assigned. An assignment to another key counts when it may be
  the same one: `m[other] = #none;` ends what was known about `m[key]`.
  What a call gives does not narrow (`next()`, `Map.get(m, key)`): put it in
  a variable.
- A lambda, `defer` or `spawn` block sees what is known where it is written;
  `port as const` has the type `port` has there.

`port ??= 80;` is `if (port == #none) { port = 80; }`: the right side runs
only when it is needed, and `port` is an `int` after it. It is a statement, for
a variable, a field or a key (`user.email ??= "none";`), and the right side
may be `raise "..."`. A type without `#none` is an error, and so is one with
`Ok(...)`, whose value would stay wrapped:

```potion
// error: `??=` gives a value to what is `#none`, and `Option<int>` keeps its value in `Ok(...)`: take it out with `??`, as in `const value = r ?? ...;`
module Wrong {
    export function f(text: string): int {
        let r = Int.parse(text);
        r ??= 80;
        return r;
    }
}
```

```potion
// error: operator `+` cannot be applied to `#none | int` and `int`
module Wrong {
    function next(): int | #none -> 3;

    export function f(): int {
        let port = next();
        while (port == #none) {
            port = next();
        }
        port = next();
        return port + 1;
    }
}
```

A check with `Map.has_key` tells in the same places that a key is there: see
[Keys that are there](#keys-that-are-there).

Example: [examples/Narrowing.potion](../examples/Narrowing.potion).

## `?` and `let ... else`

```potion
module Orders {
    function find_user(id: int): Result<int, string> {
        if (id > 0) {
            return Ok(id * 10);
        }
        return Error("user not found");
    }

    function save(user: int): Result<void, string> {
        return Ok();
    }

    export function order(id: int): Result<int, string> {
        const user = find_user(id)?;            // the int, or return the error
        save(user)?;                          // `Ok()`, or return the error
        return Ok(user + 1);
    }

    export function order_or_zero(id: int): int {
        const Ok(user) = find_user(id) else {
            return 0;
        };
        return user;
    }

    export function area((w, h): (int, int)): int {
        return w * h;
    }
}
```

- `value?` gives `T` when the value is `(#ok, T)`; on a `#ok` member it gives
  no value (`save(user)?;`). Any other member (`(#error, ...)`, `#none`, ...)
  is returned from the function as it is, so the function's return type must
  accept each of them; otherwise it is a compile error. It chains:
  `load_cart(find_user(id)?)?`.
- `?` needs a type with an `(#ok, T)` or a `#ok` member. It cannot be used in
  a `void` function (it would have nowhere to return the error), on the
  right of `&&`, `||` or `??`, in a guard, in a `match` arm's
  value, or in a side of `c ? a : b`; compute the value in a `let` first. The values in a statement that
  come before a `?` are computed first, so the order of evaluation stays
  left to right.
- `let pattern = value else { ... };` takes any pattern. If it does not
  match (including a list of another length or a missing map key), the
  `else` block runs, and it must leave the function with `return`. A pattern
  that always matches is an error (the `else` would never run).
- Without `else`, a `let` pattern must fit every value of the type:
  `let Ok(n) = divide(4, 2);` is an error, because the result may be
  `(#error, ...)`. As before, a list of another length raises
  `{badmatch, List}` and a missing key `{badkey, Key}`.
- A parameter may be a pattern with a type: `(w, h): (int, int)`,
  `Ok(user): Ok(User)`. It follows the rules of `let` without `else`.

## Named patterns

`pattern` gives a shape a name. The name builds the value, takes it apart
wherever a pattern goes and, given types, is a type:

```potion
module Shapes {
    export pattern Circle(r: float) -> (#circle, r);
    export pattern Rect(w: float, h: float) -> (#rect, w, h);
    export type Shape = Circle(float) | Rect(float, float);

    export function area(s: Shape): float -> match (s) {
        Circle(r) -> 3.14 * r * r,
        Rect(w, h) -> w * h,
    };

    export function shapes(sizes: list<float>): list<Shape> {
        return [Circle(2), Rect(h: 1.0, w: 3.0), 0.5 |> Circle(), ...List.map(sizes, Circle)];
    }

    export function width(s: Shape): float {
        const Rect(w, _) = s else {
            return 0.0;
        };
        return w;
    }
}
```

- A pattern is another spelling of its shape, replaced by the shape where
  it is used, as an [`inline`](#inline-functions) function is:
  `Circle(2.0)` is `(#circle, 2.0)`, the pattern `Circle(r)` is
  `(#circle, r)` and the type `Circle(float)` is `(#circle, float)`. It
  makes no new type: both spellings mix, a `match` checks for missing cases
  as it does for the shape, and the BEAM code is the same.
- `pattern Name<T>(param: Type, ...) -> shape;` goes in a module (not in a
  struct or a server). The name starts with a capital letter, and a struct
  of the module may not have the same name. There is no return type (the
  shape is the type), no block, no defaults and no clauses.
- The shape is made of tuples, lists (`[head, ...tail]`), maps with
  constant keys, structs (`User(name: n)`), constants, the parameters and
  other patterns: no operators, calls, `match`, `c ? a : b` or `??`. A pattern
  cannot come back to itself, directly or through other patterns; a
  [recursive type](#recursive-types) can be written with one:
  `type Tree = Node(Tree, Tree) | #leaf;`.
- Each parameter appears in the shape exactly once, so that the pattern can
  also take a value apart (to ask two parts to be equal, use a guard).
- As a value, a pattern is used like a function: the arguments convert to
  the parameters' types (`Circle(2)` is `Circle(2.0)`) and run in the order
  they are written; named arguments (`Rect(h: 1.0, w: 3.0)`), the piped
  value (`0.5 |> Circle()`, `"b" |> Pair(2, _)`) and function values
  (`List.map(sizes, Circle)`) work. Every parameter is given.
- In a pattern (`match`, `receive`, `let ... else`, `if (const ...)`,
  `for (const ...)`, function clauses, a parameter `Rect(w, _): Shape`), the
  arguments are patterns. Named arguments work, and a parameter left out
  matches anything, as in a struct pattern. `Error()` without its argument
  is an error that points to `#error`, the atom alone.
- Patterns of one name are told apart by their numbers of parameters, as
  [functions](#functions-of-one-name) are: `Core` has `Ok(value)` and
  `Ok()`. A pattern (in a `match`) with fewer than any of them has is the
  smallest that takes them, the others being left out; as a function value
  (`List.map(xs, Ok)`) the name means the smallest one with parameters.
- In a type, the arguments are types for the parameters: `Circle(float)`,
  `Ok(User)`. A pattern whose shape holds a list, a map or a struct cannot
  be a type.
- A pattern is private to its module unless it is `export pattern`; other
  modules write `Shapes.Circle(2.0)`, as they [call](#calling-other-modules)
  functions. In values and patterns, a struct that the module sees by the
  same name comes before `Core`'s patterns; in a type, `Name(...)` is always
  a pattern. With a `struct Crash(...)` of the program, `Crash(why)` is that
  struct and `Core.Crash(why)` the pattern; an error that comes of it says
  so.
- `Core` has five, which every module knows by name: `pattern Ok<T>(value:
  T) -> (#ok, value);`, `pattern Ok() -> #ok;`, `pattern Error<E>(reason: E) -> (#error,
  reason);`, and for [monitors](#monitors) `pattern Down<K>(key: K,
  reason: ExitReason) -> (#down, key, reason);` and `pattern
  Crash(reason: string) -> (#crash, reason);`. `Result<T, E>` is `Ok(T) |
  Error(E)`, `Option<T>` is `Ok(T) | #none`, `Down<K>` is `Down(K,
  ExitReason)`, and `ExitReason` is `#normal | #shutdown | #noproc |
  Crash(string)`. A module's own `pattern Ok` comes before `Core`'s, which
  is then `Core.Ok(...)`.
- A pattern and a `type` may have the same name, as `Down` has: `Down<K>`
  (with `<...>`) is the type, `Down(...)` the pattern.
- `pattern` is a word only before a name: `const pattern = 1;` still works.

## Constants

A `const` in the body of a `module`, `struct` or `server` names a value
that is computed when compiling:

```potion
// file: Files.potion
module Files {
    export const READ = 0b100;
    export const WRITE = 0b010;
    export const ALL = READ | WRITE;
    const LIMIT: float = 5;             // 5.0

    export function name(mode: int): string -> match (mode) {
        READ -> "read",
        WRITE -> "write",
        _ -> "other",
    };

    export function small(size: float): bool -> size < LIMIT;
}
```

```potion
// file: Disk.potion
module Disk {
    export function open(path: string, mode: int = Files.READ): bool {
        return path != "" && mode & Files.WRITE != 0;
    }
}
```

- The name is written in capitals: `READ`, `MAX_SIZE`, `UTF8`. Without
  `export` the constant is private. From outside it is always
  `Files.READ`, with namespaces and `use` as for calls; `use Files.READ;`
  is an error. Their order does not matter; a constant that needs itself
  is an error that shows the way (`READ -> ALL -> READ`).
- The value is made of numbers, strings (`"${...}"` too), atoms,
  `true`/`false`, regular expressions, lists, tuples, maps, structs
  (`Point(0, 0)`), [named patterns](#named-patterns) (`Ok(1)`) and other
  constants, with the operators, casts and `c ? a : b`. It is computed as
  the program would; what would raise there (a division by zero, an
  `int64` overflow) is a compile error. It cannot call a function, or
  hold one: `const KEY = Env.get("KEY");` is an error, write a function.
- Without a type, a constant acts as if its value were written in its
  place: `0xFF` is an `int` or an `int64`, and `const STATE = #ok;` is of
  type `#ok`. With one, the value converts to it.
- In a pattern (of `match` or a clause's head), `READ ->` and
  `Files.READ ->` compare with the value, and count as that value for the
  missing-case check. So a name in capitals
  never makes a variable in a pattern: a misspelled `RAED ->` is an error.
  A constant that holds a map, a struct or a regular expression cannot be
  a pattern.
- Constants work wherever their value does: in guards, ranges
  (`1..MAX`), `after TIMEOUT`, defaults of parameters and fields, and in
  annotations. A struct's fields can be read and its functions called:
  `Point.ORIGIN.x`, `Point.ORIGIN.text()`. Pure functions use constants
  of every type they support.
- A `const` inside a function is a variable that cannot be assigned, as
  before. It may have a name in capitals, but not the name of a constant
  of the module; matching with it needs `==MAX`.
- The value is copied to where it is used, so a changed constant changes
  every module that uses it: `potion start --watch` and an update load
  them all.
- For Erlang and Elixir an exported constant is a function without
  parameters: `'Potion.Files':'READ'()`, `Potion.Files."READ"()`.
- A constant that is not exported and not used is a warning.

Example: [examples/Constants.potion](../examples/Constants.potion).

### A file as a constant: `@embed(...)`

`@embed` before a constant without a value gives it the content of a file,
read while compiling. The program needs the file no more.

```potion skip
module Mail {
    @embed("welcome.txt")
    const WELCOME: string;

    @embed("../assets/logo.png")
    export const LOGO: bytes;

    @embed("plans.json")
    export const PLANS: list<Plan>;
}
```

- The type is written. For a `string` the file is UTF-8 text, and `bytes`
  holds any file; both are the content as it is, also of a `.json` file.
- Any other type takes a `.json` file, and is read as
  [`Json.decode<T>`](#json) reads it: structs with their defaults, lists,
  maps, `Option`, `@Json.name`, and the checks (`@Json.min(0)`, a program's
  own too). Text that does not fit is a compile error that says where:
  `plans.json: [1].price: expected float, found string`. The compiler runs
  the lib's `Json.decode` in Erlang for it, once for a build, with 1 second
  (`compile_timeout`, [projects.md](projects.md)) and 512 MB of memory for
  each constant. A check that uses the constant itself is an error.
- The path is a plain text, starts at the folder of the `.potion` file, and
  stays in the project (the folder with `potion.toml`; without one, the
  file's own folder). A missing file is a compile error. So is a folder:
  files that are many, large, or changed without a new build go in
  [`priv/`](projects.md).
- All else is as for any constant: it works in patterns, in other constants
  and in pure functions, and its value is copied to where it is used.
- `potion start --watch` builds again when the file changes, and
  `potion package` puts it in the package.

Example: [examples/Embedded.potion](../examples/Embedded.potion).

## `raise` and `try`

```potion
module Bank {
    export function withdraw(balance: int, amount: int): int {
        if (amount < 0) {
            raise "amount can't be negative";
        }
        return balance - amount;
    }

    export function price(plan: string): int {
        return match (plan) {
            "basic" -> 10,
            "pro" -> 25,
            _ -> raise "unknown plan",
        };
    }

    export function shown(amount: int): string {
        return match (try withdraw(100, amount)) {
            Ok(left) -> "${left} left",
            Error(f) -> f.text(),           // "amount can't be negative"
        };
    }

    export function total(plans: list<string>): Result<int, Failure> {
        let sum = 0;
        for (const p in plans) {
            sum = sum + try price(p)?;
        }
        return Ok(sum);
    }
}
```

- `raise text;` stops the function with an error whose text is the
  `string` `text`. It ends the function, so no `return`
  is needed after it. It is a statement, or the value of a `match` arm,
  where it fits any type; anywhere else it is an error.
- Erlang and Elixir see an ordinary error of class `error`, whose reason
  is the string: `catch error:<<"amount can't be negative">>`. Through
  `try`, a `Down` and a server's `terminate`, the text is the string
  itself.
- `Result` and `Option` stay the way for failures a caller should handle:
  they show in the type, and `raise` does not. `raise` is for what should
  never happen. The compiler does not enforce this.
- `try expr` gives `(#ok, value)`, or `(#error, failure)` when the
  expression raised, a `Result<T, Failure>`; for a `void` expression,
  `#ok | (#error, Failure)`.
- `Failure` is a struct of the lib: `class` (`#error`, `#exit` or
  `#throw`), `reason`, what Erlang has as the reason (`unknown`), and
  `stack`, its stack trace (`unknown`).
- `f.text()` is the error in words, made when it is asked for: the string
  of `raise`, an Elixir exception's message, the reason of a failed `call`
  (`"noproc"`, `"timeout"`, or what the server raised), or the Erlang term
  as Erlang writes it (`"badarith"`). For a result to print or to send on,
  `Result.map_error(try f(x), f -> f.text())` is a `Result<T, string>`.
- `raise f;` with a `Failure` raises it again as it was, with the same
  class, reason and stack trace. So one failure can be taken out, by its
  reason, and the others go on:

  ```potion
  server Cart(items: list<string> = []) {
      export call size(cart: Cart): int -> List.length(cart.items);
  }

  module Carts {
      export function size(cart: server<Cart>): int {
          return match (try cart.size()) {
              Ok(n) -> n,
              Error(Failure(#exit, (#noproc, _), _)) -> 0,    // no such server
              Error(f) -> raise f,
          };
      }
  }
  ```
- `try` covers the call next to it (a unary expression) and binds tighter
  than `?`: `try f(x)?` is `(try f(x))?`, which returns the failure from
  the function. A pipe needs parentheses: `try (text |> Json.decode())`.
  `?` inside the covered expression is an error. There is no `catch`
  block.
- A failing or timed-out `call` on a server is an exit, which `try`
  catches. Nothing catches the process being killed.
- `try` works in lambdas and in the head of a `for` or `while`; `try` on
  something that cannot fail is allowed. `try` does not work in pure
  functions yet; `raise` works there with a fixed text (`raise "no
  stock";`).

## `defer`

```potion
module Files {
    function open(path: string): Result<string, string> {
        return path == "" ? Error("no path") : Ok(path);
    }

    function close(file: string) { }

    function read_line(file: string): Result<string, string> {
        return Ok("42");
    }

    export function first_number(path: string): Result<int, string> {
        const file = open(path)?;
        defer close(file);                    // runs however the block is left
        const line = read_line(file)?;
        return match (Int.parse(line)) {
            Ok(n) -> Ok(n),
            #none -> Error("not a number"),
        };
    }

    export function each(paths: list<string>): int {
        let opened = 0;
        for (const path in paths) {
            const Ok(file) = open(path) else {
                continue;
            };
            defer {                           // at the end of every round
                close(file);
                close(path);
            }
            opened++;
        }
        return opened;
    }
}
```

- `defer call;` or `defer { ... }` is a statement: the call or the block
  runs when the block around the `defer` ends (not the function), however
  it is left: at its end, by `return`, a failed `?`, `break` or `continue`,
  or an error (`raise`, a failed match, an error in a call). In a loop body
  it runs at the end of every round, before the step of a `for (...; ...;
  ...)`. A `defer` that was not reached does not run.
- Several in one block run in reverse order. A `return`'s value is computed
  first, then the `defer`s run; they cannot change it. In a server's `call`
  they run before the reply is sent.
- The short form takes a call, also with `|>` or `try`: `defer try
  close(file);` ignores an error in the cleanup. Its value is dropped.
- Inside it, no `return`, no `?`, and no `break` or `continue` of a loop
  outside it. Like a lambda, it reads the variables around it and cannot
  assign them (nor their fields and keys); a variable that is assigned is
  read as `n as const`, its value at the `defer`. Unlike a lambda, it runs
  in the same process: `self()`, `send` and `receive` work as outside.
- If the cleanup raises, its error replaces the one before (as in Erlang's
  `try ... after`), and the other `defer`s still run.
- It does not run when the process is killed or ended by an exit signal
  from outside. Not in pure functions yet.
- A `defer` as the last statement of its block runs at once, which gets a
  warning (as in `if (c) { defer close(f); }`).
- It compiles to Erlang's `try Rest after Cleanup end` around the rest of
  the block (in a loop, around the round only, so rounds still run in
  constant stack). So a call after a `defer` in the same block is not a
  tail call: a function that calls itself there grows the stack.
- `defer` is a word only at the start of a statement, before a name,
  `try` or a block: it can still be a variable's name.

## `bytes`: binary data

`bytes` is binary data: network packets, file headers, anything that is not
text. `bytes[...]` builds it and takes it apart, segment by segment, the same
way in both directions.

```potion
module Wire {
    export function encode(version: int, body: bytes): bytes {
        return bytes[u8(version), u16(Bytes.size(body)), ...body];
    }

    export function decode(packet: bytes): Result<(int, bytes, bytes), #bad_packet> {
        return match (packet) {
            bytes[u8(version), u16(size), bytes(body, size), ...rest] -> Ok((version, body, rest)),
            _ -> Error(#bad_packet),
        };
    }

    export function is_png(data: bytes): bool {
        if (const bytes[0x89, "PNG", ..._] = data) {
            return true;
        }
        return false;
    }
}
```

| Segment | Means |
|---|---|
| `u8(x)`, `u16(x)`, `u3(x)`, ... | an unsigned integer of that many bits, big-endian |
| `i8(x)`, `i32(x)`, ... | a signed integer (two's complement) |
| `u16le(x)`, `i32le(x)`, ... | little-endian; the size is a whole number of bytes |
| `f32(x)`, `f64(x)`, `f32le(x)`, `f64le(x)` | a float |
| `bytes(x, n)` | `n` bytes; when building, `bytes(x)` is all of `x` |
| `0x89`, `13` | one byte (0 to 255) |
| `"PNG"` | the string's UTF-8 bytes |
| `...rest` | the bytes left |

- `bytes` and `string` are both binaries on the BEAM but different types:
  neither is used where the other is expected, and `string | bytes` is not a
  union (they cannot be told apart at run time). `String.to_bytes` and
  `Bytes.to_string` convert.
- In a pattern, a segment holds a name, `_` or (for numbers) a literal:
  `bytes[u8(1), u16(size), ...]`. `...rest` is the last segment. Data that
  does not fit simply does not match: too short, too long, a different byte.
- `bytes(x, n)` in a pattern needs `n`: an `int` expression that a guard
  allows (arithmetic, map reads, `Bytes.size` and the other
  [guard functions](#match)), as in `bytes(body, len - 2)`. It sees the
  names of earlier segments of the same `bytes[...]` (which win over a
  variable of the same name) and the variables from before the pattern; a
  name bound elsewhere in the same pattern, as in `(n, bytes[bytes(x, n)])`,
  does not count. A size that is negative, larger than the bytes left, or
  that fails to compute (a division by zero, a missing map key) makes the
  pattern not match, without raising. A size of 0 matches no bytes.
- When building, a number that does not fit its segment raises (`"300 does
  not fit in u8"`) instead of being cut; a literal that does not fit is a
  compile error. A float segment takes an `int` too. In `bytes(x, n)`, `n`
  is any `int` expression (calls included), and `x` must have exactly `n`
  bytes or it raises (a negative `n` too). A negative literal size is a
  compile error, in patterns too.
- The whole is a number of full bytes: `bytes[u4(a), u4(b)]` is fine,
  `bytes[u4(a)]` alone is an error, and `...rest` starts on a whole byte.
- `bytes[...]` patterns work wherever patterns do: `match`, `let ... else`,
  `if (const ...)`, `while (const ...)` and `for`. A `match` on `bytes` needs a `_` arm.
- `u8`, `u16` and the rest mean something only inside `bytes[...]`. Pure
  functions build `bytes[...]` of whole bytes, but cannot take it apart yet.
- `==` compares bytes by value.

## Generics

```potion
extern module lists {
    function reverse<T>(xs: list<T>): list<T>;
}

module Boxes {
    type Pair<T> = (T, T);

    export function first<T>(xs: list<T>): Option<T> {
        return match (xs) {
            [] -> #none,
            [x, ..._] -> Ok(x),
        };
    }

    export function or_default<T>(value: Option<T>, default: T): T {
        return match (value) {
            Ok(v) -> v,
            #none -> default,
        };
    }

    export function swap<A, B>(pair: (A, B)): (B, A) {
        const (a, b) = pair;
        return (b, a);
    }

    export function twice<T>(x: T): Pair<T> {
        return (x, x);
    }

    export function last(xs: list<int>): int {
        return or_default(first(lists.reverse(xs)), 0);
    }

    export function find_user(id: int): Result<string, atom> {
        if (id > 0) {
            return Ok("ada");
        }
        return Error(#not_found);
    }
}
```

- `function name<T, U>(...)` declares type parameters; extern functions can
  have them too. Each must appear in the parameters or the return type, and
  starts with an uppercase letter.
- `type Name<T> = ...;` declares a generic type. Two are built in, in every
  module (they live in [`lib/Core.potion`](../lib/Core.potion), with the
  [named patterns](#named-patterns) `Ok` and `Error`):

  ```text
  type Result<T, E> = Ok(T) | Error(E);     // (#ok, T) | (#error, E)
  type Option<T> = Ok(T) | #none;           // (#ok, T) | #none
  ```

  What can fail and has no value to give is a `Result<void, E>`: `Ok()` or
  `Error(reason)`, `#ok | (#error, E)`. With `void` for a type parameter, a
  tagged pair is its tag alone: `Ok(void)`, which is `(#ok, void)`, is
  `#ok`. In any other tuple `void` is an error.

  `Option` uses `Ok` (not a `Some`) so that `?` works on it. A module may
  define its own `Result` or `Option`, which then replaces the built-in one
  in that module.
- The last type parameters of a `type` or a `struct` may have a default,
  used when the type is written without them; a default may name the
  parameters before it. Leaving out a parameter without a default is an
  error. A function's type parameters have no defaults: they are inferred.

  ```potion
  module Api {
      export type Response<T, E = string> = Ok(T) | Error(E);
      export type Pair<A, B = A> = (A, B);

      // `Response<int>` is `Response<int, string>`, `Pair<int>` is `(int, int)`.
      export function first(p: Pair<int>): Response<int> {
          const (a, _) = p;
          return Ok(a);
      }
  }
  ```
- Several `type`s may have one name when they take different numbers of type
  arguments; a use means the one that takes as many as it has. (The built-in
  `Fn` is declared this way.) A default counts: `Response<T, E = string>`
  takes one or two, so a `Response<T>` next to it is an error. Each is a
  declaration of its own, with its own `export`, and may name the others.
  A struct, a server or an interface has its name once.

  ```potion
  module Paging {
      // `Page<string>` says with an `int` where the next page starts,
      // `Page<string, string>` with a `string`.
      export type Page<T> = Page<T, int>;
      export type Page<T, Cursor> = (list<T>, Cursor);

      export function next(page: Page<string>): int -> match (page) { (_, n) -> n };
  }
  ```
- Type arguments are inferred at each call from the arguments, or given
  by hand after the function's name: `first<int>(xs)`,
  `Json.decode<list<User>>(text)`, `user.get<int>()`, also after a pipe:
  `text |> Json.decode<User>()`. Given by hand, they
  decide and the arguments must fit them; give all of them or none (a
  struct's function may leave out the struct's, see [Structs](#structs)), and
  only to a generic function in a call (not to a function value). After a
  name, `<` starts type arguments when what follows reads as types and then
  `(`; otherwise it is a comparison (put parentheses around `b > (c)` in
  `f(a < b, c > (d))` to keep it one). A type parameter gets the type of the values it lines
  up with, as the element type of a list literal would: `first([1, 2.5])`
  makes `T` a `float` (and the `1` a `1.0`), and values of different types
  that can be told apart make a union. A type parameter that no argument
  determines is unknown: allowed only where an empty list's element type
  could be (`let xs: list<int> = lists.reverse([]);`), and otherwise an error.
- A value of a generic type is a value of the same type with wider type
  arguments when its type parameter only gives values: a `list<int>` is a
  `list<int | string>`, an `Option<int>` an `Option<int | float>`, and with
  `struct Page<T>(items: list<T>)`, a `Page<int>` a `Page<int | string>`.
  Where a type parameter also stands where values go in, in a function
  type, a `pid<T>`, an interface's type arguments, the type arguments must
  be the same. With `struct Handler<T>(run: Fn<T, int>)`, a
  `Handler<int>` is not a `Handler<int | string>`: its function would be
  given strings.

  ```potion
  // error: `Handler`'s `T` stands where values go in
  struct Handler<T>(run: Fn<T, int>);

  module Handlers {
      function both(h: Handler<int | string>): int {
          const run = h.run;
          return run("a") + run(1);
      }

      export function demo(): int {
          const h: Handler<int> = Handler((n: int) -> n + 1);
          return both(h);
      }
  }
  ```

  A type parameter inferred from such a place takes that type: with
  `apply<T>(f: Fn<T, int>, x: T)` and `signal(s: #go | #stop): int`,
  `apply(signal, #go)` makes `T` a `#go | #stop` (not an `atom`, which
  `signal` does not take), and `apply(signal, "a")` is an error at `"a"`.
- Inside a generic function a value of type `T` can be stored, passed,
  returned, put in lists, tuples and maps, and compared with `==` to
  another `T`. It cannot be used with `+`, `<` and the like, nor matched by a
  pattern that looks at it (`n: int`): `T` may be any type, unless a
  [constraint](#constraints) says what it is.
- `T | #none` is an error, because `T` could itself be `#none`; use
  `Option<T>`.
- Types are erased: on the BEAM a generic function is one ordinary
  function, whatever the types at the call.
- Pure functions can be generic, without constraints; see
  [generic pure functions](pure-functions.md#generic-pure-functions).

## Interfaces

```potion
interface Shape for T {
    function area(s: T): float;
    function name(s: T): string;
    function describe(s: T): string -> "${s.name()} of area ${s.area()}";
}

struct Circle(radius: float): Shape {
    export function area(c: Circle): float -> 3.14 * c.radius * c.radius;
    export function name(c: Circle): string -> "circle";
}

struct Square(side: float): Shape {
    export function area(s: Square): float -> s.side * s.side;
    export function name(s: Square): string -> "square";
}

module Drawing {
    export function total(shapes: list<Shape>): float {
        return List.reduce(shapes, 0.0, (sum, s) -> sum + s.area());
    }

    export function names(): list<string> {
        const shapes: list<Shape> = [Circle(radius: 1.0), Square(side: 2.0)];
        return List.map(shapes, Shape.describe);
    }

    export function corners(s: Shape): int {
        return match (s) {
            _: Circle -> 0,
            Square(side) -> 4,
            _ -> -1,
        };
    }
}
```

- `interface Name for T { ... }` lists functions. `T` (any name) is the
  struct that implements it; the interface's own name (`Shape`) is any
  struct that does. An interface is declared at the top of a file, like a
  struct, and is found the same way (`Shape.potion`, `namespace`, `use`).
- A struct implements interfaces by listing them after its fields:
  `struct Circle(radius: float): Shape, Named { ... }`. It writes each
  function the interface declares without a body, `export`ed, with the
  same signature once `T` is the struct (`area(c: Circle): float`). A
  function with a default body (`describe`) is taken as it is, unless the
  struct writes its own. A struct implements an interface once, and a
  struct without fields can implement one: `struct Digits(): Bag<int>`.
  Modules do not implement interfaces.
- A struct converts to an interface it implements by itself, also inside
  lists and other types: a `list<Circle>` is a `list<Shape>`. On a `Shape`
  value, `s.area()`, `Shape.area(s)`, and `Shape.area` as a function value
  call the struct's own function, found when the program runs.
- A function whose first parameter is not the `T`, or that has another `T`
  parameter (`function empty(): T;`, `function add(a: T, b: T): T;`), is
  part of the interface but cannot be called on an interface value: which
  struct it is about cannot be told from one value.
- A `match` on an interface value takes structs apart (`_: Circle`,
  `Square(side)`), and needs `_` (or `other: Shape`): more structs may
  implement it. An interface cannot form a union with a struct, a map, a
  `pid`, a server or another interface.
- A parameter default of an interface's function is used by calls through
  the interface, so an implementation writes the same one.
- Generic interfaces: `interface Bag<Item> for T { function items(b: T):
  list<Item>; }`, implemented as `struct Page<A>(rows: list<A>): Bag<A>`.
  Type parameters may have defaults, the last ones, as in a `type`:
  `interface Tagged<Tag, Key = #type> for T {}` is written `Tagged<#say>`
  or `Tagged<#say, #kind>`.
- An interface can be made from others: `interface Card for T: Shape, Named
  { ... }`. A struct that lists `Card` implements all of them, so it writes
  their functions too, and a `Card` is a `Shape` wherever one is needed.
  `card.area()` works on a `Card` value; as a function it is `Shape.area`,
  of the interface that declares it. `Card` does not declare a function of
  theirs again, and is not made from an interface `for server`, from
  `SqlDatabase` or from `Json.Tagged`.
- Default bodies and implementations may be written as
  [clauses](#clauses-and---bodies) with a signature, or with `->`. In a
  default body, `T.empty()` is the implementing struct's own function.
- On the BEAM an interface value is the struct's own value (a record), and the
  interface is a module whose functions pass each call on to the struct's
  module: `'Potion.Shape':area(V)` calls `'Potion.Circle':area(V)`.
- Interfaces cannot be read or written as [JSON](#json), nor used in pure
  functions.

### The fields of a struct

`fields<T>()` in an interface's default body gives the fields of the struct
that implements it:

```potion
interface Table for T {
    function schema(): list<string> -> [f in fields<T>() -> "${f.name} ${Columns.sql_type(f.type)}"];
    function to_row(value: T): map<string, unknown> -> {f in fields<T>() -> [f.name]: f.of(value)};
    function from_row(row: map<string, unknown>): Result<T, string> ->
        Ok(T([f in fields<T>() -> Columns.read<f.type>(row, f.name)?]));
}

module Columns {
    export type SqlType = #int | #string | (#Option, SqlType);

    export function sql_type(type: SqlType): string -> match (type) {
        #int -> "bigint",
        #string -> "text",
        (#Option, inner) -> sql_type(inner),
    };

    export function read<A: json>(row: map<string, unknown>, name: string): Result<A, string> ->
        Unknown.to<A>(Map.get(row, name) ?? #null);
}

struct User(name: string, age: int, email: Option<string>): Table;
```

`f` is a `Field`, which lib/Core/Field.potion declares as a `native struct`: the
compiler gives what it has, and there are no values of it when the program
runs. Only the lib can declare one.

The compiler writes the comprehension out for each struct, before it checks
types. For `User`, `schema` is

```
["name ${Columns.sql_type(#string)}", "age ${Columns.sql_type(#int)}", "email ${Columns.sql_type((#Option, #string))}"]
```

- `f.name` is the field's name, a `string`. `f.of(value)` is the field's
  value in `value`, a `T`, with the field's own type.
- `f.type` is the field's type. In `<...>` and in `x: f.type` it is the type
  itself. Elsewhere it is a value that says it, whose type is just that value:

  | Field | `f.type` |
  |---|---|
  | `int`, `string`, `bool`, `bytes`, ... | `#int`, `#string`, `#bool`, `#bytes` |
  | `list<int>`, `map<string, int>` | `(#list, #int)`, `(#map, #string, #int)` |
  | `Option<int>`, `Result<int, string>` | `(#Option, #int)`, `(#Result, #int, #string)` |
  | a struct `Address`, `Shop.Item`, `Page<int>` | `#Address`, `#"Shop.Item"`, `(#Page, #int)` |
  | `#admin` | `(#atom, #admin)` |
  | `int \| string` | `(#union, [#int, #string])` |
  | `(int, string)` | `(#tuple, [#int, #string])` |
  | `Fn<int, bool>` | `(#Fn, #int, #bool)` |

  The name of a `type` is not kept: a field of `type Email = string` is a
  `#string`.
- A function says which types it takes with a type of its own, as `SqlType`
  does. A field of another type is then a compile error at that field, and
  no `_` is needed in the `match`. A parameter of type `unknown` takes every
  field; its `match` needs a `_`. So does a `match` on `f.type` itself.
- `T([f in fields<T>() -> ...])` builds the struct from a value for each
  field. A `?` in it leaves the function at the first error.
- `if` leaves fields out: `[f in fields<T>() if f.name != "id" -> ...]`. When
  it only compares names and types, the fields it leaves out are not checked.
- `fields<T>()` is the only source of its comprehension, a list or a map, and
  works nowhere else. `f` is no value: it cannot be stored or passed on.
- `f.type` as a value is an error for a field whose type holds a type
  parameter of the struct (`x: A` in `struct Box<A>(x: A)`).

### Interfaces and servers

```potion
interface Store for server {
    call get(key: string): Option<string>;
    cast put(key: string, value: string);
}

interface Describe for T {
    function describe(d: T): string;
}

server MemoryStore(items: map<string, string> = {}): Store, Describe {
    export call get(state: MemoryStore, key: string): Option<string> -> Map.get(state.items, key);
    export cast put(state: MemoryStore, key: string, value: string): MemoryStore -> {...state, items: {...state.items, [key]: value}};
    export call describe(state: MemoryStore): string -> "a store";
}

module Stores {
    export function fill(s: Store): Option<string> {
        s.put("a", "1");
        return s.get("a");
    }

    export function demo(): Option<string> -> fill(MemoryStore.start());
}
```

- `interface Name for server { ... }` lists `call`s and `cast`s, written
  without the state: a `call` with its reply type only (also when a server
  returns `(reply, state)`), a `cast` with no result. A `call` may have a
  `timeout`, which calls through the interface wait (5000 by default). Only
  servers implement it, and it has no default bodies.
- A server implements an ordinary interface too, with `call`s, if each of
  its functions takes the `T` first and nowhere else (not as a result, not
  as another parameter, no `empty(): T`). It writes every function itself. A
  function that gives nothing (`function log(l: T, line: string): void`) is
  a `cast` in the server, `export cast log(state: LogStore, line: string):
  LogStore`: through the interface, `l.log("x")` returns when a struct's
  function has ended, and at once for a server.
- A `server<MemoryStore>` converts to `Store` and `Describe`, and a
  `list<Describe>` may hold structs and servers. A call through the
  interface is a `gen_server:call` (or `cast`), so it works on a started
  server, a supervisor's child (`App.Cache`) and a key's server
  (`App.Cart(42)`) alike. A `match` cannot tell servers apart.

### Constraints

```potion
interface Money for T {
    function empty(): T;
    function add(a: T, b: T): T;
}

struct Euro(cents: int): Money {
    export function empty(): Euro -> Euro(0);
    export function add(a: Euro, b: Euro): Euro -> Euro(a.cents + b.cents);
}

module Totals {
    export function sum<T: number>(xs: list<T>): T {
        let total: T = 0;
        for (const x in xs) {
            total = total + x;
        }
        return total;
    }

    export function total<T: Money>(ms: list<T>): T {
        let all = T.empty();
        for (const m in ms) {
            all = all.add(m);
        }
        return all;
    }

    export function demo(): (int, float, Euro) {
        return (sum([1, 2]), sum([0.5, 1.5]), total([Euro(1), Euro(2)]));
    }
}
```

- A function's type parameter may have a constraint: `<T: number>`,
  `<T: json>`, `<K: atom>`, or interfaces, `<T: Money>`, `<T: Money & Named>`. Each call
  checks it: a `T: Money` is a struct that implements `Money`.
- `number` is `int`, `int64` or `float`, or the type
  [`number`](#numbers-that-are-either-number), either of `int` and `float`.
  A `T: number` has `+`, `-`, `*`,
  `/`, unary `-`, comparisons and casts (`(T) n`, `(float) x`), each as for
  the type it is: `int64` checks for overflow, `/` divides integers as
  `div`. `%` is not there (a `float` has none). An integer literal is a `T`
  (`let total: T = 0;` is `0.0` when `T` is a `float`); a float literal is
  not.
- `atom` is an atom, and the one a call writes if it writes one: `K: atom`
  is `#port` for `f(#port)`. It is used with [`E[K]`](#types-by-key), stands
  alone, and a `K` goes where an `atom` does.
- A `T: Money` has the functions of `Money`: `m.add(x)` calls the value's
  struct, and `T.empty()` the struct `T` is, which needs no value.
- `json` is a type with a JSON form, any type `Json.decode<T>` takes (see
  [JSON](#json)): a `T: json` may be read and written, alone or in
  `list<T>`, `map<string, T>`, `Option<T>` and structs. The call gives how
  to read and write the type it is, so a type with no JSON form is an error
  there (`Http.body<pid<int>>(req)`), as are `Iterable` values and extern
  structs. It may be joined with interfaces (`<T: json & Named>`), not with
  `number`, whose types have a JSON form already; it gives a `T` no
  functions.
- `<T: json | Packet>` also takes a struct that is never JSON, for a function
  that gives it on as it is, such as `struct Packet(data: bytes);`. The `T`
  of a call is a type with a JSON form, a `Packet`, or a union of both
  (`Order | Packet`), not a `list<Packet>`. After `json |` stand structs
  that are not generic, more than one with `|` between them; a struct named
  there is given as it is even if it has a JSON form. `Json.decode<T>` reads
  the rest of `T` and never gives a `Packet` (for a `T` that is only a
  `Packet` it is an `Error`), and `Json.encode` of a `Packet` raises, so
  match it first. Such a `T` fits another `U: json | Packet`, not a
  `U: json`, and no `list<T>` or struct of it is read or written.

  ```potion
  struct Packet(data: bytes);

  module Wire {
      export function frame<T: json | Packet>(message: T): (#json, string) | (#raw, bytes) {
          const any: unknown = message;
          return match (any) {
              Packet(data) -> (#raw, data),
              _ -> (#json, Json.encode(message)),
          };
      }
  }
  ```
- `T` may be the interface itself (`list<Money>` for `T: Money`) only if each
  function of the interface can be called on a `Money` value: here
  `empty` and `add` cannot, so a `list<Money>` does not fit `total`.
- A `T` with a constraint is a type parameter like the others: the call
  decides it, or `sum<int64>([4, 5])`. Inside another generic function, a
  `T` passed on needs the same constraint (`<T: number>`).
- On the BEAM, a function whose constraint is `number`, or an interface with
  a function that takes no `T` first (`empty`), takes one more argument per
  such type parameter, last: `0` for `int`, `0.0` for `float`, `int64` for
  `int64`, `number` for `number`, and the struct's module for an interface. From Erlang this
  is `'Potion.Totals':sum([1, 2], 0)` and
  `'Potion.Totals':total(Ms, 'Potion.Euro')`; from Elixir,
  `Potion.Totals.total(ms, Potion.Euro)` (the struct's Elixir module has
  its functions too). The declaration decides, not the
  body: `larger<T: Shape>(a: T, b: T)` stays `larger/2` when every function
  of `Shape` takes a `T` first. With parameter defaults, every arity takes
  them last (`sum/2` and `sum/3` for `sum<T: number>(xs, start = 0)`).
- A `T: json` takes one more argument, after that one if there is one: how
  to read and write a `T`, the description the JSON run time
  (`'Potion.json@'`) takes, as in `'Potion.Http':json(Value, {list, int})`.
  Its form belongs to the compiler and may change: from Erlang or Elixir,
  call a Potion function that names the type instead.
- Only functions have constraints (not structs, `type`s, or the functions
  of an interface), and there is no `default(T)`. A struct's function that
  implements a function of an interface has none either: a call through the
  interface checks none.
- In a guard, a `T: number` may be compared (`x > 10`), but not computed
  with (`x * 2`), nor compared with `==` to a literal: those depend on what
  `T` is when the program runs.

### Types by key

```potion
module Lookup {
    // `[port: 4000]` is `[(#port, 4000)]`.
    export function find<E, K: atom>(entries: list<E>, key: K): Option<E[K]> {
        for (const entry in entries) {
            if (const (==key, value) = entry) {
                return Ok(value);
            }
        }
        return #none;
    }

    export function port(options: [port: int, name: string]): int {
        return find(options, #port) ?? 80;       // `E[K]` is `int`
    }
}
```

- `E[K]` is the type of what stands beside key `K` in an `E`: with
  `(#port, int) | (#name, string)` for `E`, it is `int` for `#port` and
  `string` for `#name`. `E` and `K` are type parameters of the function,
  and `K` has the [constraint](#constraints) `atom`. It may be the type of
  a parameter too: `get_or<E, K: atom>(options: list<E>, key: K, other: E[K])`.
- A call whose `E` has no `(K, ...)` is an error that lists the keys it has.
  Several with the key, or a key only known as an `atom`, give the union of
  their types.
- In the function, the pattern `(==key, value)` on an `E`, with `key` a `K`,
  gives an `E[K]`. No other pattern takes an `E` apart, as it may be any
  type.
- Only pairs have keys here, not yet the fields of a struct. Extern
  functions, structs and `type`s cannot use `E[K]`.

### Iterable

```potion
struct Page<A>(rows: list<A>, number: int): Iterable<A> {
    export function iterate<A>(p: Page<A>): stream<A> -> Stream.from(p.rows);
}

module Reports {
    export function total(xs: Iterable<int>): int {
        let sum = 0;
        for (const x in xs) {
            sum += x;
        }
        return sum;
    }

    export function count<T: Iterable<int>>(xs: T): int -> List.length([x in xs -> x]);

    export function demo(): (list<string>, map<string, int>, int, int, int, int) {
        const page = Page(["tea", "coffee"], 1);
        const upper = [drink in page -> String.upper(drink)];
        const sizes = {drink in page -> [drink]: String.length(drink)};
        return (upper, sizes, total([1, 2]), total(Stream.range(1, 4)), total(Page([5, 6], 2)), count(Page([7, 8, 9], 3)));
    }
}
```

- `Iterable<Item>` is the lib's interface that `for` goes over
  (lib/Core/Iterable.potion): `interface Iterable<Item> for T { function
  iterate(c: T): stream<Item>; }`. A struct implements it with an `iterate`
  that gives its elements as a [stream](#streams). `for (const row in
  page)`, `[row in page -> v]` and `{row in page -> k: v}` call it once,
  when the source is evaluated, and go over the stream it gives.
- `iterate` gives a stream, not one element and the rest, so a struct need
  not carry its position, and every function of `Stream` makes one:
  `Stream.from(xs)`, `Stream.unfold`, `Stream.iterate` (an endless one, for a
  `for` with `break`), `Stream.map`.
- Lists, maps and streams implement it too: lib/Core.potion declares
  `native type list<T>: Iterable<T>`, `map<K, V>: Iterable<(K, V)>` (its
  `(key, value)` pairs, in the order a `for` over the map takes them) and
  `stream<T>: Iterable<T>`, and the compiler implements them. So a
  parameter `xs: Iterable<int>` takes `[1, 2]`, a `stream<int>` and a
  `Page<int>`, a `list<Iterable<int>>` may hold all three, and `<T:
  Iterable<int>>` takes them too. No other interface works this way for the
  built-in types.
- When the static type is a list, a map, a stream or a range, `for` goes
  over it directly, as before, with no stream.
- On an `Iterable` value, `xs.iterate()`, `Iterable.iterate(xs)` and
  `Iterable.iterate` as a function value give its stream. A list itself has
  no `iterate` to call: `Stream.from(xs)` makes its stream.
- `for` uses the lib's `Iterable`, never another one: a module, struct,
  interface or server named `Iterable` is an error, and so is an extern
  block or extern struct of that name (it would hide the lib's). One in a
  namespace (`App.Iterable`) is an ordinary interface that `for` does not
  go over.
- A `match` on an `Iterable` value may pick structs (`p: Page<int>`), and
  needs a `_` arm: a list, a map or a stream has no typed pattern there.
- A server cannot implement it, and an `Iterable` cannot be compared with
  `==` (it may be a stream), be in an `extern` declaration, or form a union
  with a list, a map, a stream, a function type, a struct or another
  interface. It has no JSON form (it may be a stream: read or write a
  list), and like other interfaces it is not usable in pure functions.
  There a `for` goes over a struct whose `iterate` is a [pure
  function](pure-functions.md#streams).
- On the BEAM an `Iterable` value is the list, map, stream or struct
  itself. A `for` over a struct calls its module's `iterate`
  (`'Potion.Page':iterate(P)`); over an `Iterable` value or a `T`, the
  interface runtime gives the stream from the value.

## Processes

```potion
module Ping {
    type Message = (#ping, pid<atom>) | #stop;

    function server(served: int) receives Message {
        receive {
            (#ping, from) -> {
                send(from, #pong);
                server(served + 1);           // a loop: a real tail call
            }
            #stop -> {}
        }
    }

    export function ping(): atom receives atom {
        const s = spawn server(0);              // pid<Message>
        send(s, (#ping, self()));
        const answer = receive {
            #pong -> #pong,
            _ -> #other,
            after 1000 -> #timeout,           // milliseconds
        };
        send(s, #stop);
        return answer;
    }
}
```

- `receives T` after the return type says which messages the function's
  process takes. `receive` is allowed only in such functions, and `self()`
  is a `pid<T>` there. `T` must be a concrete type (not a type parameter).
- In a function without `receives`, `self()` is a `pid<void>`: a process that
  can be watched and compared, but nothing can be sent to it. The compiler
  warns, since a `receives` may have been forgotten; a type says that it is
  meant: `const me: pid<void> = self();`.
- `spawn f(args)` evaluates the arguments, starts `f` in a new process and
  gives its `pid<T>`. `f` is a Potion function of this module or an exported
  one of another (`spawn Shop.worker(3)`), not an extern function. A
  function without `receives` can be spawned too: it gives a `pid<void>`,
  which takes no messages. What the function returns is dropped when its
  process ends; an error ends the process (the BEAM logs it).
- `send(pid, message)` sends a message; the message must fit the process's
  `T` (compile-time check; numbers convert like in a call). It gives no value.
- `spawn { ... }` runs a block in a new process; see
  [spawn blocks](#spawn-blocks).
- A `receives T` function runs `receive` in the process that calls it, so it
  can only be called directly from a function with the same `T`; anything
  else starts it with `spawn`.
- `receive` has the arms, patterns, guards, coverage check and value rules
  of `match` (it covers `T`), plus an optional last arm `after <time> -> ...`
  that runs when no message came within that many milliseconds (an `int`).
  Like `match`, it is an expression: its value can be returned.
- A message that is not a `T` (sent by Erlang or Elixir code) is logged
  with `logger:warning` and dropped, so it cannot pile up; it does not
  restart the `after` time, which counts from the start of the `receive`.
  Whether it is a `T` is checked as an extern function's result is
  ([interop](interop.md#calling-erlang-and-elixir-from-potion)): a
  `Box<int>` of `struct Box<T>(value: T)` needs a `value` that is an `int`.
- The last call of a void function (`server(served + 1);` above, also at
  the end of an arm) is a real tail call, so a loop of this kind runs in
  constant stack however many messages it takes.
- `pid<T>` values can be stored, passed and compared with `==`. On the BEAM
  only "a pid" can be checked, not what it takes: an extern function that
  returns a `pid<T>` (anywhere in its result) must be declared
  `unchecked function`, and two `pid` types cannot form a union
  (`pid<int> | #undefined` can).
- `spawn`, `spawn_link`, `send`, `self`, `receive`, `receives` and `after`
  stay usable as names: `receive` is special only before `{`, `spawn` and
  `spawn_link` only before a function name, `{` or `receives` and a type,
  `after` only at the start of an arm followed by a time, and a module's
  own function (or a variable) named `send`, `self`, `monitor`,
  `demonitor`, `link` or `unlink` replaces the built-in one.
- Not in pure functions. For links, see [below](#links); for servers and
  supervisors, [further below](#servers-and-supervisors).

### Links

```potion
module Pair {
    type Job = (#work, int) | #done;

    function worker(boss: pid<int>): void receives Job {
        receive {
            (#work, n) -> {
                send(boss, 100 / n);
                worker(boss);
            }
            #done -> {}
        }
    }

    export function half(n: int): int receives int {
        const w = spawn_link worker(self());   // pid<Job>, linked
        send(w, (#work, n));                   // n = 0: both processes end
        const answer = receive { x -> x };
        send(w, #done);                        // a normal end: this one goes on
        return answer;
    }
}
```

- Two linked processes end together: when one of them ends with any reason
  but `#normal` (`#shutdown` too), the other ends with that reason. One
  that ends normally does not affect the other. Potion has no
  `trap_exit`: to be told about an end instead, use
  [`monitor`](#monitors).
- `spawn_link f(args)` starts `f` linked to the caller, in one step
  (`erlang:spawn_link`), with every rule of `spawn` (a named Potion
  function, not an extern one; a `pid<T>` or `pid<void>`).
  `spawn_link { ... }` and `spawn_link receives T { ... }` are the
  [spawn blocks](#spawn-blocks), linked. `spawn` stays unlinked, and a
  server's `start` and `start_detached` do not change.
- `link(process)` and `unlink(process)` link and unlink a running process,
  a `pid<T>` or a server (the process running now, as for `monitor`;
  after a restart, link again). `link` to a process that is not running
  ends the caller with `noproc`, as on the BEAM; `spawn_link` cannot
  miss that way.
- A server with `terminate` traps exits, but behaves as without: a linked
  process that crashes ends it (`terminate` gets `Crash(text)`), one
  that ends normally is ignored, and after `unlink` an exit already
  waiting does not end it.
- Not in pure functions.

### Spawn blocks

```potion
module Loader {
    type Job = (#greet, pid<string>) | #stop;

    function load(id: int): string -> "user ${id}";

    export function name_of(id: int): string receives (#loaded, string) {
        const me = self();
        spawn {                                 // pid<void>
            send(me, (#loaded, load(id)));
        }
        return receive { (#loaded, name) -> name };
    }

    export function greeter(): pid<Job> {
        return spawn receives Job {             // pid<Job>
            receive {
                (#greet, to) -> send(to, "hello"),
                #stop -> {},
            }
        };
    }
}
```

- `spawn { ... }` is an expression: it runs the block in a new process and
  gives its pid. `spawn receives T { ... }` gives a `pid<T>`, and the block
  can `receive` and call `receives T` functions directly; without
  `receives` it is a `pid<void>`. `T` is a concrete type.
- In the block, `self()` is always the new process (`pid<T>`, or
  `pid<void>` without `receives`, also in a function without `receives`).
  To answer the process that runs the `spawn`, take its pid before:
  `const me = self();`. `send(self(), x)` in a block without `receives` is
  a compile error that says so.
- The block reads the variables around it, as they are at the `spawn`, and
  cannot assign them (nor their fields or keys). One that is assigned
  elsewhere is read as `n as const`, as in a lambda.
- The block is like the body of a `void` function: no `?`, `return;` ends
  the process, and `break`/`continue` cannot leave it for a loop around it.
  An error ends only that process and is logged; the new process is not
  linked, so it does not end with the one that started it
  (`spawn_link { ... }` links it).
- It works in functions, servers, loops and lambdas; not in pure functions
  or guards. `self()` and `receive` stay forbidden in lambdas, also in one
  inside the block. As a statement it needs no `;` after its `}`.

### Tasks

A `task<T>` is work running in another process whose result is asked for
later (lib `Task`, built on `export native type task<T>;` in Core):

```potion
module Prices {
    function price_of(item: string): int -> String.length(item) * 100;

    export function total(a: string, b: string): int {
        const first = Task.start(() -> price_of(a));      // task<int>
        const second = Task.start(() -> price_of(b));
        return Task.await(first) + Task.await(second);
    }

    export function all(items: list<string>): list<int> {
        return Task.map_limit(items, 4, price_of);
    }
}
```

- `Task.start(work)` runs `work` (a function of no parameters) in a new
  process. `Task.await(t)` waits for its result with no time limit;
  `Task.await_within(t, ms)` waits at most `ms` milliseconds and gives
  `(#ok, value)` or `#none`, after which the task goes on and can be
  awaited again. `Task.stop(t)` stops it (a finished one too).
- An error in the work is raised where the task is awaited, with the same
  class, reason and stack, so `try Task.await(t)` is a `Result<T, Failure>`; it is
  never raised in the starter by itself.
- When the process that started a task ends, also normally, the task is
  stopped. An error in a finished task nobody awaited is logged then.
- The result waits in the task until it is asked for: nothing comes to the
  starter's mailbox, also not a result that comes after `await_within`'s
  time, so no `receives` is needed. A result is taken once: a second
  `await`, or one after `stop`, raises an `#exit` with "noproc".
- Any process may await a task; its life still follows its starter.
- `Task.map(xs, f)` runs `f` on all elements in parallel and gives the
  results in order; `Task.map_limit(xs, limit, f)` runs at most `limit` at
  once (`limit < 1` raises `#badarg`). The first element whose `f` fails,
  in list order, raises at the call, and the rest are stopped.
- A `task<void>` is work without a value: `await` gives none, and
  `Task.done_within(t, ms)` waits at most `ms` milliseconds and tells
  whether it is done. It is an error for `await_within`, which has no value
  to give then.
- `Task.start(...)` as a statement gets a warning: to run work without
  waiting for it, use [`spawn { ... }`](#spawn-blocks).
- `task<T>` has the limits of `pid<T>`: two task types (or a task and a
  pid) cannot form a union, and tasks are not usable in pure functions or
  extern declarations, nor in JSON.
- Awaiting blocks the process. In a server, which then answers nothing
  else, start the work with `spawn { ... send(me, ...) }` and take the
  answer in its `receive`.

### Monitors

`monitor(process, key)` watches another process: when it ends, the
watching process gets `Down(key, reason)`, a `Down<K>`: a
[pattern](#named-patterns) of lib/Core.potion for `(#down, key, reason)`.

```potion
module Watch {
    function work(n: int): int {
        return 10 / n;
    }

    export function run(n: int): Option<ExitReason> receives #tick | Down<string> {
        const m = monitor(spawn work(n), "work");
        const result = receive {
            Down(_, reason) -> Ok(reason),
            #tick -> #none,
            after 1000 -> #none,
        };
        demonitor(m);
        return result;
    }
}
```

- The message is an ordinary one: the process that calls `monitor(x, key)`
  must take `Down<K>` for that key's type, alone or in a union
  (`receives #tick | Down<string>`, or a server's
  `receive(state: S, message: Down<string>)`); otherwise it does not
  compile. Erlang's `DOWN` message and its reference stay hidden.
- `reason` is an `ExitReason`: `#normal` (the process's function
  returned), `#shutdown` (stopped, as by its supervisor), `#noproc` (it was
  not running, or its node is gone), or `Crash(why)`, the error as text
  (`Crash("badarith")`, `Crash("killed")`), a pattern of lib/Core.potion
  for `(#crash, why)`. A `receive` can tell them apart: `Down(what,
  #normal) -> ...`, `Down(what, Crash(why)) -> ...`, `Down(what, _) ->
  ...`.
- If the process is already gone, the message comes at once with
  `#noproc`.
- `monitor` gives a `ref<#monitor>`; after `demonitor(m)` no message of it
  arrives, not even one already waiting.
- A server (`App.Cache`, `App.Cart(42)`) is watched as the process running
  at that moment: after a restart, call `monitor` again.
- It is one-way: neither process ends because of the other.

### Timers and refs

`send_after(process, message, ms)` sends a message later and gives a
`ref<#timer>`; `cancel_timer(timer)` stops it. `sleep(ms)` waits.

```potion
module Remind {
    export function run(): bool receives #ping {
        const timer = send_after(self(), #ping, 5_000);
        return cancel_timer(timer);
    }
}
```

- `send_after(...)` and `monitor(...)` may also be written as statements,
  their result left unused.
- `cancel_timer` gives `true` if the message will not come, and `false` if
  the timer already fired or was cancelled before. A message that already
  arrived stays in the mailbox: `cancel_timer` does not take it out
  (`demonitor` does, for a monitor's message).
- `ref<T>` is an Erlang reference tagged with what made it: `ref<#timer>`
  from `send_after`, `ref<#monitor>` from `monitor`. The tag is only known
  to the compiler: `demonitor(timer)` does not compile. At run time a ref is
  just a reference, so `ref<#monitor> | ref<#timer>` is not a valid union,
  and an extern function that returns a `ref<T>` must be declared
  `unchecked function`, as for `pid<T>`. `ref` alone is
  [any reference](#tagged-types).

```potion
module Nap {
    export function nap(): string receives string {
        send(self(), "came meanwhile");
        sleep(20);
        return receive {
            text -> text,
        };
    }
}
```

- `sleep(ms)` waits that many milliseconds in the process that calls it.
  Messages that come meanwhile stay in the mailbox, for a later `receive`.
  A negative time raises `timeout_value`.
- Do not sleep in a server: it answers no `call` meanwhile, and its callers
  wait, then raise when their `call`'s `timeout` runs out (5000 ms without
  it; see [servers](#servers-and-supervisors)). To do something later, a
  server sends itself a message with `send_after` and handles it in
  `receive`.
- Pure functions cannot use `sleep`. A module's own function `sleep`
  replaces it in that module, as for the other built-in functions.

## Functions

```potion
module Functions {
    // No `return` with a value and no return type: `void` (`ok` on the BEAM).
    export function log_twice(n: int) {
        if (n < 0) {
            return;
        }
        twice(n);
    }

    function twice(n: int): int {
        return n * 2;
    }

    export function factorial(n: int): int {
        if (n <= 1) {
            return 1;
        }
        return n * factorial(n - 1);
    }
}
```

- Parameters are typed. The return type may be left out where the `return`s
  tell it: see [Return types](#return-types).
- Every path of a function that returns a value must `return` one; code after
  a `return` is an error.
- Functions may be recursive and call each other in any order.
- A call whose result is not used is a statement (`twice(n);`).

### Return types

A function's return type may be left out: what it returns tells it. That goes
for `export`ed functions too.

```potion
struct Order(id: int, price: float, paid: bool) {
    export function total(order: Order) -> order.price * 1.25;            // float
    export function state(order: Order) -> order.paid ? #paid : #open;    // #open | #paid
}

module Returns {
    export function factorial(n: int) -> n <= 1 ? 1 : n * factorial(n - 1);    // int

    export function parse(text: string) {                                 // Option<int>
        const n = Int.parse(text)?;
        return Ok(n * 2);
    }

    export function report(order: Order): void -> IO.println("${order.total()}");
}
```

- A function without a `return value;` is `void`. One that returns a value on
  some paths only is an error. `-> value;` returns the value, and is `void`
  if it gives none (`-> log(x);` with a `void` `log`). To run a function and
  drop its value, write `: void`.
- Returned values of different types make a union, `int` and `float` make
  `float`, and atoms stay what they are: `#open | #paid`, not `atom`. Types
  that cannot be told apart at run time (`list<int>` and `list<string>`) are
  an error. `?` adds the errors it returns.
- In a function that calls itself, or functions that call each other, the
  paths without such a call tell the type. Write it if there is no such path,
  if the type is recursive (a function that builds a `Tree`), and if it should
  be `int64` where a path returns a literal, which is an `int`.
- Modules may use each other's functions in any order. Only where functions of
  two modules call each other does one of them write its type.
- The type is also written where nothing tells it: a function that returns
  only `[]`, or a lambda whose parameters have no types
  (`function adder(n: int): Fn<int, int> -> x -> x + n;`, and on an annotation that
  gives a `Json.Key`, which is computed before types are found.
- Without a return type these are `void`, as they are a contract with other
  code: the functions of an `interface`, `extern` functions, and a server's
  `init`, `terminate`, `call`, `cast` and `receive`. A struct's function that
  implements an interface's takes its type from there.
- The type that is found is the function's type everywhere: in calls, in
  `potion doc` and in the `-spec` of the BEAM function. Changing the body of
  an `export`ed function can thus change the type its callers see: write the
  type where that should be an error in the function itself.

### Defaults and named arguments

```potion
module Greetings {
    export function greet(name: string, greeting: string = "Hello", punctuation: string = "!"): string {
        return "${greeting}, ${name}${punctuation}";
    }

    export function all(): list<string> {
        return [
            greet("Ada"),                        // "Hello, Ada!"
            greet("Ada", "Hi"),                  // "Hi, Ada!"
            greet("Ada", punctuation: "?"),      // "Hello, Ada?"
            greet(punctuation: ".", name: "Bo"), // "Hello, Bo."
            "Cy" |> greet(greeting: "Hey"),      // "Hey, Cy!"
        ];
    }
}
```

- A parameter may have a default, written as a struct field's: `greeting:
  string = "Hello"`. The default is a value a [constant](#constants) can
  have (`5 * SECOND`, `Files.READ`, `[]`), of the parameter's type. Parameters with a default come last.
- `= provided` is a default that the program gives: see [Provided
  values](#provided-values).
- Defaults work for every Potion function with a body: in modules,
  structs and servers (`call`, `cast`), generic, `inline` and `pure`
  ones, and ones written as clauses (in the signature). Not for lambdas, extern functions,
  a server's `init`, `receive` and `terminate`, a parameter that is a
  pattern, or a parameter whose type is a type parameter (`x: T = ...`).
- A call names arguments as a struct construction does: values by
  position first, then `name: value`, in any order. Any parameter can be
  named, also one without a default (`greet(name: "Ada")`); an unknown
  name, a parameter given twice (by position and by name too), and a
  missing parameter without a default are errors. The arguments are
  evaluated in the order they are written; the first `?` that finds an error
  leaves the function, and the arguments after it are not evaluated.
- Named arguments work in every call of a function by its name, extern
  ones too (with the names of its declaration), and in `value.f(...)` and
  server calls (`counter.add(by: 10)`). Not in calls of a function value
  or a lambda (`f(x: 1)` where `f` is a variable).
- `|>` fills the first parameter, so naming it too is an error;
  `x |> f(a, b: _)` puts `x` in `b`.
- Used as a value, a function with defaults takes as many parameters as
  the function type expected there: `List.map(names, greet)` passes one,
  and the defaults fill the rest. With no type expected, it takes all.
- A parameter's name is part of the function's interface: renaming it
  breaks the calls that name it.
- On the BEAM each shorter form is a function of its own (`greet/1`,
  `greet/2` and `greet/3`, all exported when `greet` is), as in Elixir,
  so Erlang and Elixir can leave out defaults from the end. Leaving out a
  middle one works only from Potion, where the compiler fills in the
  constant.

### Functions of one name

Functions that take different numbers of arguments may have the same name:

```potion
module Numbers {
    // For everyone.
    export function factorial(n: int): int -> factorial(n, 1);

    // Only here: `acc` is what is multiplied so far.
    function factorial(n: int, acc: int): int {
        if (n <= 1) {
            return acc;
        }
        return factorial(n - 1, acc * n);
    }
}
```

- They are separate functions, on the BEAM too (`factorial/1` and
  `factorial/2`), and messages show them so. Each has its own `export`,
  `inline`, `pure`, type parameters, return type, defaults and clauses.
  They need not stand together.
- A call picks by its number of arguments, never by their names. Named
  arguments and the one `|>` passes count, and so does the value before the
  dot: `a.add(b, c)` calls the `add` with three parameters. When none takes
  that many: "`f` takes 1 or 2 arguments, not 3".
- With defaults a function takes several numbers of arguments: `greet(name,
  greeting = "Hello")` takes one or two. Two functions of one name that take
  the same number are an error ("`greet` with 1 argument is defined
  twice"), unless they are [typed clauses](#clauses-and---bodies) of one
  function.
- As a value, the function type expected there picks: `List.map([1, 2],
  factorial)` takes the one with one parameter. With no type expected it is
  an error; write a lambda.
- The same goes for the functions of structs, the `call`s and `cast`s of
  servers (the state is not counted in messages), the functions of an
  interface (a struct writes each of them) and `extern` functions. A
  server has one `init`, one `receive` and one `terminate`, whose form is
  fixed.

### Clauses and `->` bodies

```potion
module Shapes {
    export function classify(n: int): atom;
    function classify(0) -> #zero;
    function classify(1..9) -> #digit;
    function classify(_) -> #other;

    export function nth<T>(xs: list<T>, index: int = 0): Option<T>;
    function nth([], _) -> #none;
    function nth(_, i) if (i < 0) -> #none;
    function nth([x, ..._], 0) -> Ok(x);
    function nth([_, ...rest], i) -> nth(rest, i - 1);

    function log(code: int): void;
    function log(0) -> File.append("log.txt", "ok\n");
    function log(code) {
        File.append("log.txt", "failed ${code}\n");
    }

    export function area(w: float, h: float): float -> w * h;

    export function double(n: int): int -> n * 2;
    export function double(x: float): float -> x * 2.0;
}
```

- `-> value;` is a body: the same as `{ return value; }` (in a `void`
  function the value is run as a statement, as in `-> log(x);`).
  It ends with `;`, also after `-> match (x) { ... };`. After `->` comes a
  value, never a block: `-> {...state, count: 0};` is a map, and `-> {}` or
  `-> { return x; }` are errors. `?` works as in `return f()?;`, and
  `-> raise "...";` raises. The value may be a lambda:
  `function adder(n: int): Fn<int, int> -> x -> x + n;`.
- **Clauses under a signature.** A signature ending in `;` is followed
  directly (only comments between) by clauses: `function name(patterns)`,
  one pattern per parameter in order, then `if (guard)` if needed, then
  `-> value;` or a `{ ... }` body. A clause takes every pattern of `match`:
  literals, ranges, lists, maps, structs, `|`, `as`, and `n: int` to split
  a union; a tuple keeps its own parentheses (`function done((#error, r))`).
- The clauses are tried in order. As in `match`, they must cover every
  value, a clause that can never run is an error, and the guard follows the
  rules of `match` guards. No tuple is built at run time: on the BEAM the
  function is one `case` of its arguments.
- `export`, `inline`, `pure`, type parameters, types, the return type,
  defaults, `receives` and `timeout` stand only in the signature. A
  signature without clauses, a clause without a signature, and anything
  else between the clauses are errors.
- A clause sees only its own names, not the signature's: those serve named
  arguments (`nth(xs, index: 2)`), defaults and hover. A clause's names
  can be assigned, like parameters. `==id` does not go in a clause head:
  compare in a guard, `function same(a, b) if (a == b) -> true;`.
- Clauses work in modules, structs and servers (`call add(state, 0) ->
  state;`, `cast`, `receive(state, #tick) -> ...;`), and for `inline`
  functions and ones that `receives`; not lambdas. Pure functions cannot
  have them yet, as they cannot use `match`.
- **Typed clauses.** Definitions of the same name, one right after the
  other, each with full types (`double` above), are told apart by the
  types of their parameters. They take the same number of parameters (with
  another number it is [another function](#functions-of-one-name): the
  number of arguments picks the function first, then their types the
  definition) and are all `export` or none. Each may have its own return type. They have
  no guards or value patterns (those need a signature), no defaults, no
  type parameters, and are not `inline` or `pure`.
- A call takes the definition its arguments fit, as a whole: with
  `(int, int)` and `(string, string)`, `f(1, "a")` is an error. One whose
  types fit exactly wins; `int` converts to `float` only when no definition
  fits without it, so `double(3)` is an `int`. An argument of a union type
  that several definitions cover together (`int | float`) gives the union
  of their return types.
- A server's `call`, `cast` and `receive` may be typed clauses too, told
  apart by what they take after the state: see
  [Servers](#servers-and-supervisors).
- Two definitions with the same types, or types that cannot be told apart
  at run time (`list<int>` and `list<string>`), are errors. Return types
  may look alike (`wrap(n: int): list<int>` and `wrap(s: string):
  list<string>`): only a call whose union argument reaches definitions
  with such return types is an error.
- Used as a value, the definition comes from the function type expected
  there: `List.map([1, 2], double)` takes the `int` one. With no type
  expected it is an error; write a lambda. Named arguments are not taken
  (each definition names its parameters its own way).
- On the BEAM typed clauses are one function, its clauses chosen by
  guards on the arguments' types.

### `inline` functions

An `inline function` is copied into every call, and the function itself is
not compiled to the BEAM. It suits thin wrappers, which then cost nothing:

```potion
extern module lists {
    function reverse<T>(xs: list<T>): list<T>;
}

module Wrappers {
    // Each call becomes `lists:reverse(Xs)`.
    export inline function backwards<T>(xs: list<T>): list<T> {
        return lists.reverse(xs);
    }

    export inline function clamp(x: int, low: int, high: int): int {
        if (x < low) {
            return low;
        }
        if (x > high) {
            return high;
        }
        return x;
    }

    export function demo(): (list<int>, int) {
        return (backwards([1, 2]), clamp(12, 0, 10));
    }
}
```

- A call behaves like an ordinary call: each argument is evaluated once and
  in order, names in the body cannot clash with names at the call site, and
  `return` and `?` in the body leave only the inlined body. Bodies may have
  several statements and early returns.
- In a stack trace, what fails in the body is at the line of the call, in
  the function that has the call.
- It can be used as a value (`List.map(xss, Wrappers.backwards)`): a
  function is made where it is used.
- It does not exist on the BEAM, so Erlang and Elixir cannot call it and the
  Elixir bridge leaves it out.
- An exported inline function is copied into other modules, so the
  functions of its own module that it calls must be exported (or inline
  themselves). Extern functions can always be called.
- An inline function cannot call itself, directly or through other inline
  functions; `spawn` cannot start one; it cannot have `receives`; and a
  pure function cannot be inline yet (a lib function can be `portable
  inline`). `inline` is only a keyword before
  `function`.
- A struct's function that implements an [interface](#interfaces) cannot
  be inline: a call through the interface finds it in the struct's module
  when the program runs.
- Thin wrappers of the [lib](#the-lib) (`List.reverse`, `List.map`,
  `String.upper`, `Int.to_string`, `IO.println`, `Task.await`, `t.add(d)`
  of `DateTime`, ...) are inline.

```potion
// error: `area` implements `Shape`, so it is called through the struct's module when the program runs: it cannot be `inline`
interface Shape for T {
    function area(s: T): float;
}

struct Circle(radius: float): Shape {
    export inline function area(c: Circle): float -> 3.14 * c.radius * c.radius;
}
```

```potion
// error: inline function `count` calls itself
module Loop {
    export inline function count(n: int): int {
        if (n == 0) {
            return 0;
        }
        return count(n - 1);
    }
}
```

Example: [examples/Inline.potion](../examples/Inline.potion).

## Lambdas and function types

```potion
module Lambdas {
    function twice(f: Fn<int, int>, x: int): int {
        return f(f(x));
    }

    function add_one(x: int): int {
        return x + 1;
    }

    function multiply_by(by: int): Fn<int, int> {
        return x -> x * by;             // uses `by` from around it
    }

    export function demo(prices: list<int>): (int, int, int, list<int>, int, list<string>) {
        const double = (x: int) -> x * 2;
        const big = List.filter(prices, p -> p > 100);
        const total = List.reduce(prices, 0, (sum, p) -> sum + p);
        const labels = List.map(prices, Int.to_string);
        const triple = multiply_by(3);
        return (double(4), twice(double, 3), twice(add_one, 3), big, total + triple(1), labels);
    }

    export function sign(x: int): string {
        const describe = (n: int) -> {
            if (n > 0) {
                return "positive";      // leaves the lambda, not `sign`
            }
            return "other";
        };
        return describe(x);
    }

    export function tea(): map<atom, int> {
        const make = () -> {tea: 3};      // a map, not a block
        return make();
    }
}
```

- A lambda is `(params) -> expr` or `(params) -> { statements }`. One
  parameter that is only a name needs no parentheses: `p -> p > 100`. With
  a type, a written return type, or any other number of parameters they
  stay: `(p: int) -> p > 100`, `(a, b) -> a + b`, `() -> 1`. A block body
  gives its value with `return`; `return` and `?` leave the lambda, not the
  function around it.
- A function type is written with `Fn`: the types of its parameters, then
  of its result. `Fn<int, string, bool>` takes an `int` and a `string` and
  gives a `bool`, `Fn<int>` takes nothing and gives an `int`, and
  `Fn<int, void>` gives nothing back. It can be used wherever a type can:
  parameters, return types, `let`, lists, maps, tuples, unions
  (`Fn<int, int> | #none`) and generics (`function map<T, U>(xs: list<T>,
  f: Fn<T, U>): list<U>`).
- `Fn` takes any number of parameters. A long function type is best given a
  name of its own: `type Handler = Fn<int, string, bool, float, int>;`. A
  function type can also be written with an arrow, `(int, string) -> bool`:
  the same type as `Fn<int, string, bool>`, always with parentheses. As a member of a union it is grouped, `((int) -> int) |
  #none`, and so it is after the `:` of a function's or a lambda's result
  and of a pattern (`g: ((int) -> int) -> g(1)`), where an `->` starts the
  body.
- In the guard of a `match` arm, the source and the filter of a
  comprehension and the time of `after`, the next `->` ends that part, so a
  lambda does not stand there by itself. Inside a call or any other
  brackets it does: `[x in xs if List.any(ys, y -> y > x) -> x]`.
- A lambda's return type is inferred; it can also be written:
  `(s: string): Result<int, string> -> { ... }`. A lambda that uses `?` must
  write it.
- A parameter's type may be left out where the lambda's type is known from
  where it is used: an argument (`List.filter(prices, p -> p > 100)`), a
  `let` with a type, or a `return`. Elsewhere leaving it out is an error.
- A lambda can use the variables around it (a closure), but not assign
  them. One that reads an outer variable which is assigned anywhere (a
  `let` or a parameter) must write `n as const`: the value `n` has when the
  lambda is made, also if it changes later.

  ```potion
  module Snap {
      export function demo(): (int, int) {
          let n = 1;
          const first = () -> n as const;   // 1, the value now
          n = 10;
          return (first(), n);            // (1, 10)
      }
  }
  ```

  A `const`, or a `let` that is never assigned, is read as it is. `as
  const` stands right after a name and binds tighter than operators; it is
  an error outside a lambda.
- A function of the module (`add_one`) or another module's exported
  function (`Int.to_string`, `Shop.price`) can be used as a value without
  `()`. A generic function takes its type parameters from the function
  type expected there: `List.map(xss, List.length)` uses `List.length` as
  a `Fn<list<int>, int>` when `xss` is a `list<list<int>>`; where nothing
  expects a function type (`let f = List.length;`) it is an error.
  `receives` functions and the built-in `send` and `self` cannot be used as
  values; wrap them in a lambda.
- A variable holding a function is called like a function: `f(x)`. A
  variable hides a module function of the same name.
- A function type is only the same function type: a `Fn<int, int>` is not
  a `Fn<int | string, int>`, which may be given a string, nor is an
  `Fn<int>` a `Fn<int | string>`.
- `==` and `!=` on functions are compile errors. Two function types cannot
  form a union (they cannot be told apart at run time), but a function type
  and other types can.
- In a pure function a lambda may only call pure code (see
  [lambdas in pure functions](pure-functions.md#lambdas-and-function-values)).
  Not in guards. `receive` and `self()` cannot be used
  inside a lambda (take `let me = self();` before it). Function types have
  no `receives`; to run code in a new process, use
  [`spawn { ... }`](#spawn-blocks).
- Extern functions can take and return function types. A function coming
  from Erlang or Elixir is only checked to be a function with the right
  number of parameters (`is_function(F, N)`); what it returns is not checked.

### `with`

```potion
struct Counter(count: int = 0) {
    export function add(c: Counter, by: int): Counter -> {...c, count: c.count + by};
}

module With {
    function between(n: int, low: int, high: int): int -> Int.max(low, Int.min(n, high));

    export function demo(xs: list<int>): (int, list<int>) {
        const add15 = Counter.add.with(15);             // c -> Counter.add(c, 15)
        return (add15(Counter(3)).count, List.map(xs, between.with(0, 100)));
    }
}
```

- `f.with(a, b)` is the function `f` with all its parameters but the first
  given: `Counter.add.with(15)` is a `Fn<Counter, Counter>`. (A struct's
  function with the struct given is `counter.add`, see
  [structs](#structs).)
- `f` is a named function, of this module or another one, or any value that
  is a function. `with` gives all the parameters after the first, any number:
  to leave out another one than the first, write a lambda. They have no
  names there (`with(by: 15)` is an error).
- The values are computed once, where `with` stands.
- Of functions of one name, the number of values picks: `Counter.add.with(15)`
  takes the `add` with two parameters. A parameter with a default is given
  too.
- The type parameters of a generic function come from the values and from
  where the result is used, as in `List.map(xss, List.take.with(2))`.
- A struct that has a function of its own called `with` keeps it.
- Not in pure functions yet.

### Any number of arguments

```potion
module Calls {
    export inline function logged<...A, R>(name: string, f: Fn<...A, R>, ...args: A): R {
        IO.println("calling ${name}");
        return f(...args);
    }

    // Work for later: what it needs is given now.
    inline function job<...A>(f: Fn<...A, void>, ...args: A): Fn<void> -> () -> f(...args);

    function mail(to: string, copies: int): void { IO.println("${to}: ${copies}"); }
    function clean(): void { IO.println("clean"); }
    function area(w: float, h: float): float -> w * h;

    export function demo(): float {
        const jobs = [job(mail, "ada", 3), job(clean)];    // list<Fn<void>>
        for (const run in jobs) {
            run();
        }
        return logged("area", area, 2.0, 3.5);    // 7.0
    }
}
```

- `...A` is a type parameter that stands for any number of types, also none.
  A function or a `type` has at most one. It is used among the parameters of
  a function type, `Fn<...A, R>` or `(int, ...A) -> R`, and nowhere else.
- `...args: A`, the last parameter, takes the arguments of a call from there
  on. In the body it can only be passed on, as `...args`: to a function value
  that takes `...A`, or to another function with such a parameter, also after
  other arguments (`f(1, ...args)`).
- Each argument is checked against the parameter it is for: `logged("area", area, 2.0)`
  is an error, and so is `logged("area", area, 2.0, "a")`.
- A function with `...args` must be `inline`, with
  [its rules](#inline-functions): each call becomes the body with that many
  arguments, so nothing is packed into a list and it is as fast as writing
  the call by hand. It cannot call itself (take a list for that), Erlang and
  Elixir cannot call it, and an interface's function cannot be one.
- It is the only function of its name, has one body (no clauses) and no
  parameters with a default; its type arguments always come from the call.
- A function without `...args` may use `...A` in its types and need not be
  `inline`: `function same<...A, R>(f: Fn<...A, R>): Fn<...A, R> -> f;`.
- A `type` may have one too: `type Task<...In> = Fn<...In, void>;` makes
  `Task<string, int>` a `Fn<string, int, void>`. That is how `Fn` itself is
  declared: `type Fn<...In, Out> = (...In) -> Out;`.

### Function types with `...`

```potion
struct Route(path: string, handler: Fn<..., string, int>);

module Routes {
    function size(text: string): int -> String.length(text);
    function scaled(factor: int, text: string): int -> factor * String.length(text);

    export function all(): list<Route> {
        return [
            Route("/size", size),
            Route("/scaled", scaled),
            Route("/twice", (n: int, flag: bool, text: string) -> flag ? n * 2 : 0),
        ];
    }

    // Erlang decides what to pass.
    export function run(r: Route, args: list<unknown>): int -> erlang.apply(r.handler, args);
}

extern module erlang {
    function apply(f: Fn<..., unknown>, args: list<unknown>): int;
}
```

- `...` among a function type's parameters stands for any number of
  parameters of any type, also none: `Fn<..., string, int>`,
  `Fn<Request, ..., Reply>`, `Fn<..., unknown>`. A type has at most one.
- A function whose other parameters take those types and whose result fits
  converts to it: `Fn<string, int>` and `Fn<int, string, int>` are both
  `Fn<..., string, int>`. Where the result is `unknown`, any result fits,
  `void` too. A type with `...` fits another one whose `...` covers it
  (`Fn<..., string, int>` is a `Fn<..., unknown>`).
- Such a value can be stored, passed on and given to Erlang or Elixir, but
  not called from Potion, because the type does not say what to pass. It
  does not convert back to a function type without `...`.
- A lambda given for such a type writes the types of its parameters:
  `(n: int, text: string) -> ...`.
- Not in pure functions. On the BEAM it is checked with `is_function(F)`,
  without a number of parameters.

## Annotations

```potion
struct Request(path: string);
struct Route(method: string, path: Template);

module Http {
    export type Reply = (int, string);

    /// A route: `@Http.get("/orders/${id}")` on a struct's function.
    @annotation<Fn<..., Request, Reply>>
    export function get(path: Template): Route -> Route("GET", path);

    /// A column's name: `@Http.column("created_at")` on a field.
    @annotation<Field>
    export function column(name: string): string -> name;
}

struct Order(id: int, @Http.column("created_at") created: string);

struct Orders(prefix: string) {
    @Http.get("/orders/${id}")
    export function show(c: Orders, id: int, req: Request): Http.Reply -> (200, "${c.prefix}${id}");

    @Http.get("/orders")
    @deprecated("ask for one order: show")
    export function index(c: Orders, req: Request): Http.Reply -> (200, "all");
}
```

- An annotation is an ordinary exported function marked
  `@annotation<Where>`, and `@` writes it on a declaration:
  `@Http.get("/orders/${id}")`. Its value is the call's result (a `Route`
  here). It never changes the function or field it is on.
- `Where` says what it goes on: `Field` for a struct's field, or a function
  type for a function. On a struct's function the type leaves out the
  struct, its first parameter: `show` above is a
  `Fn<int, Request, Http.Reply>`, which fits
  `Fn<..., Request, Reply>`. On a module's function it is the function's
  whole type. See [function types with `...`](#function-types-with-).
- The parameters under a `...` of `Where` (`id` above) come from the
  annotation, which names each of them once: `${id}` in a text. They are
  `string`s or `int`s. A parameter that is missing or named twice, a name
  that is no parameter, and one of a parameter outside the `...` (`c`,
  `req`) are errors.
- Such a text is a `Template`, a struct of the lib with the text's parts:
  `"/orders/${id}"` is `Template(["/orders/", Param("id")])`, and a text
  without `${}` given to a `Template` parameter is one too (`"/orders"` is
  `Template(["/orders"])`). A `${}` holds a parameter's name or a constant
  (`"${Paths.API}/orders/${id}"`), not `${id + 1}`. For a parameter of type
  `string`, an annotation takes a text without parameters. `{id}` without
  `$` is plain text.
- A parameter's name also stands by itself, as a `Param`: with
  `on(path: list<string | Param>)`, `@Queue.on(["sensors", room])` gives
  `["sensors", Param("room")]`.
- A program may have a `struct Template` or `Param` of its own; the lib's are
  then `Core.Template` and `Core.Param` ([namespace `Core`](#namespace-core)).
- Its arguments are constants (numbers, strings, atoms, `true`/`false`,
  lists, tuples and maps of those, and [constants](#constants) with such
  values: `@Http.get(Paths.ORDERS)`). Without arguments the parentheses are
  left out: `@annotation<Field>`.
- `@annotation<Field>(unique: true)` marks one that goes on a field (or
  function) once: a second `@Json.min` on a field is an error. Without it,
  an annotation may be repeated.
- A function with annotations is exported. One function or field may have
  several. An annotation is written with its module (`@Http.get`), or by
  its name after `use Http.get;` (`@get("/orders")`); `@` with a function
  that is not marked `@annotation<...>` is an error.
- An `extern` function takes one annotation of Core,
  [`@no_side_effects`](interop.md#functions-without-side-effects).
- Core has three for other functions: `@annotation<Where>` itself, `@deprecated("text")`,
  which makes each call of the function warn with the text and is shown by
  `potion doc`, and `@validates(...)` (below). They work only after `@`: a
  program may name its own functions `annotation`, `deprecated` or
  `validates`.

### Validating annotations: `@validates(...)`

```potion
module Slots {
    @annotation<Field>(unique: true)
    export function from(hour: int): int -> hour;

    @annotation<Field>(unique: true)
    export function to(hour: int): int -> hour;

    @validates(from, to)
    pure function order(first: int, last: int): Result<void, string> ->
        first > last ? Error("no hour is from ${first} to ${last}") : Ok();
}

struct Meeting(@Slots.from(9) @Slots.to(17) hour: int);
```

- `@validates(from, to)` marks a function that the compiler calls for each
  field (or function) that has all the annotations named, with their
  arguments in that order. `Error(text)` is a compile error with that text, at
  the last of them: `@Slots.from(9) @Slots.to(8)` gives `no hour is from 9
  to 8`. `Ok()` means they are fine. One name is enough:
  `@validates(from)`.
- The names are annotations of the same module. The function takes the
  parameters of all of them, one after the other, and gives an
  `Result<void, string>`. It need not be exported, may have several
  `@validates(...)`, and is left out of the output when nothing else calls
  it. An annotation that is on a field several times is validated for each.
- It runs while compiling and only says whether they are fine: it never
  changes the program. It is any `pure` function: statements, loops, lambdas,
  `match`, and calls of other `pure` functions and of the lib's that pure
  code may call. One made of a single expression with operators, `match`,
  fields of structs and `String.split`, and that calls only such functions, is
  computed by the compiler itself; for others it starts Erlang, once for a
  build, which takes about half a second.
- It has 1 second and 512 MB of memory for each use. `compile_timeout = 5_000`
  under `[build]` in `potion.toml` gives it 5 seconds. Taking more, or raising
  an error, is a compile error at the annotation. A function of
  `extern rust` runs as its Potion body, and without one it cannot be called
  here.

### Reading annotations: `annotations<V, Where>(value)`

Annotations are read while compiling: the compiler replaces the call by the
list it gives, and nothing about annotations is left in the program.

```potion
struct Request(path: string);
struct Route(method: string, path: Template);

module Http {
    export type Reply = (int, string);

    @annotation<Fn<..., Request, Reply>>
    export function get(path: Template): Route -> Route("GET", path);

    /// The path and the reply of each route of `controller`, called with
    /// `{"id": "12"}`.
    /// `inline`: the compiler has to know whose routes it reads, and each
    /// call says so.
    export inline function replies(controller: unknown): list<(Template, Option<Reply>)> {
        const routes = annotations<Route, Fn<..., Request, Reply>>(controller);
        return [r in routes -> (r.value.path, r.call({"id": "12"}, Request("/")))];
    }

    export function run(): list<(Template, Option<Reply>)> -> replies(Orders("o"));
}

struct Orders(prefix: string) {
    @Http.get("/orders/${id}")
    export function show(c: Orders, id: int, req: Request): Http.Reply -> (200, "${c.prefix}-${id}");
}
```

- `annotations<V, Where>(value)` gives the annotations of the struct of
  `value` made by functions that return a `V` and are marked
  `@annotation<Where>`, each an `Annotated<V, C>`: its `value` (`r.value`,
  the `Route`), `name` (the function's or field's name) and `call`. Both
  type arguments are written. A struct without such annotations gives `[]`.
  `Http.replies(Orders("o"))` above gives `[(Template(["/orders/",
  Param("id")]), Ok((200, "o-12")))]`.
- The struct of `value` has to be known while compiling. It is when the
  value's type is a struct. In an [`inline` function](#inline-functions) a
  parameter may be `unknown`, or a `list<unknown>`: the call gives the
  struct, as in `replies(Orders("o"))`. A list with values of several structs
  is written in the call or in a `const` before it, `[Orders("o"), Users()]`;
  a comprehension over it, `[c in controllers, r in annotations<...>(c) ->
  ...]`, is then written out for each of its values. Anything else, such as a
  list another function gives, is a compile error.
- `annotations<V, Field, T>()` gives the annotations of the fields of struct
  `T`, without a value. In an `inline` function `T` may be a type parameter
  that is in no parameter; the call gives it: `Form.labels<User>()`.
- `call` calls the function on `value`. For a `Where` with `...` it takes
  a `map<string, string>` in place of the `...`, each parameter's name with its
  text, and gives `Ok(result)`, or `#none` when a name is missing from
  the map or is not a number for an `int` parameter: here a
  `Fn<map<string, string>, Request, Option<Reply>>`. For a `Where` without
  `...` it is `Where` itself. An annotation of a field has no `call`.
- A field whose value is a function is called as `r.call(...)`, when the
  struct has no function of that name.
- Only the annotations of a struct's functions and fields are read, not
  those of a module's functions, a server's or an extern server's. An
  annotation goes on a plain function: not on a server's `call`, `cast` or
  `receive`, an `inline`, native or generic function.

```potion
module Form {
    @annotation<Field>
    export function label(text: string): string -> text;

    export inline function labels<T>(): list<(string, string)> ->
        [a in annotations<string, Field, T>() -> (a.name, a.value)];

    // In Erlang: [{<<"name">>, <<"Your name">>}, {<<"age">>, <<"Your age">>}].
    export function user(): list<(string, string)> -> labels<User>();
}

struct User(@Form.label("Your name") name: string, @Form.label("Your age") age: int);
```

```potion
// error: annotations are read while compiling, and the struct of this value is not known here (it is `unknown`): give the struct's value itself or a list written with them, as in `[Orders(db), Users()]`, to a function that is `inline`
module Form {
    export function labels(value: unknown): list<string> -> [a in annotations<string, Field>(value) -> a.value];
}
```

## Statements

```potion
module Statements {
    export function classify(score: int): atom {
        const limit = 50;               // the type is inferred
        const bonus: int = 5;           // or written
        let total = score + bonus;
        total = total * 2;              // a `let` can be assigned
        total += 1;                     // `total = total + 1;`
        if (total >= limit * 2) {
            return #high;
        } else if (total >= limit) {
            return #medium;
        } else {
            return #low;
        }
    }
}
```

- `let name (: type)? = expr;` declares a variable that can be assigned:
  `name = expr;` (a statement). `const name = expr;` declares one that
  cannot. Both take patterns: `let (a, b) = pair;`, `const (#ok, x) = r
  else { ... };`. Parameters can be assigned like `let`s; names bound by a
  `match` arm, a comprehension, or a `const` pattern cannot.
- `let` means "can be assigned" and `const` "cannot", everywhere: also in
  `if (...)`, `while (...)` and `for (...)` (below). A `let` that is never
  assigned gets a warning: ``total` is never reassigned, use `const``. A
  pattern (`let (a, b) = t;`) warns only when none of its names is
  assigned. Parameters are not warned about.
- `x += e`, `x -= e`, `x *= e` and `x /= e` mean `x = x + e` (and so on),
  with the same type rules, and so do `&=`, `|=`, `^=`, `<<=` and `>>=`
  for the [bit operations](#bit-operations); `x++` and `x--` mean `x += 1`
  and `x -= 1`.
  They are statements (or the step of a `for`, below) and give no value:
  `let a = i++;` is an error.
- A field or key of a variable can be assigned too, with the same
  operators: `user.age += 1;`, `order.user.age = 37;`, `prices["tea"] =
  3;`, `state.items[key]++;`. Values never change: the variable gets a copy
  with that part changed, as `user = {...user, age: user.age + 1};` would
  give it, with the same types and errors (a field keeps its type, an
  unknown field is an error, a union of structs needs a `match` first, a
  list cannot be assigned at a position). Another variable holding the old
  value keeps it: after `let b = user; b.age = 5;`, `user` is unchanged.

  ```potion
  struct Person(name: string, age: int);
  struct Order(id: int, person: Person, lines: map<string, int> = {});

  module Orders {
      export function demo(): (Order, int) {
          let order = Order(id: 1, person: Person("Ada", age: 36));
          const before = order;
          order.person.age += 1;         // order = {...order, person: {...order.person, age: ...}}
          order.lines["tea"] = 2;        // adds the key
          order.lines["tea"] *= 3;       // reads it first
          return (order, before.person.age);   // `before` still has 36
      }
  }
  ```

- It is an assignment to the variable: not for a `const` or a name bound by
  a pattern without `let`, not from inside a lambda to an outer variable,
  and a lambda reading the variable needs `user as const`. It must start
  at a variable: `find(1).age = 5;` is an error.
- On a map, `=` adds or replaces the key; `+=`, `++` and the others read it
  first, so the key must be [known to be there](#keys-that-are-there), and
  so must the keys in the middle of a path (`"a"` in `m["a"]["b"] = 1;`);
  `unchecked m[key] += 1;` raises `{badkey, Key}` if it is missing.
- Keys and the right side are computed once, left to right:
  `m[next()] += cost();` calls `next` once.
- A warning when the changed copy is certainly lost, because nothing reads
  the variable after it: `for (let u in users) { u.age += 1; }` changes a
  copy of each element, not `users` (``u` is a copy and nothing reads it
  after this, so the change is lost``).
- A variable keeps the type it was declared with. Without a written type
  it is the first value's: after `let state = #idle;`, `state = #busy;` is
  an error that shows the fix, `let state: #idle | #busy = #idle;`.
- A name cannot be declared twice in the same block (the function's
  parameters count as its top block): `let a = 4; let a = 5;` is an error
  that suggests `a = 5;`. A block inside may declare its own variable with
  an outer name; it ends with the block.
- An assignment inside an `if`, `match` or loop block changes the variable
  outside it: after `if (c) { total = 0; }`, `total` is 0 when `c` was
  true.
- `if (cond) { ... } else if (cond) { ... } else { ... }`. The condition
  goes in parentheses (without them it is an error that shows them), and
  must be a `bool`. Variables declared in a block are only visible in it.
- `return expr;` and, in `void` functions, `return;`.

### `if (const ...)`

```potion
module IfConst {
    function find_user(id: int): Option<string> {
        if (id == 1) {
            return Ok("ann");
        }
        return #none;
    }

    export function greet(id: int, prices: list<int>): (string, int) {
        const note = "first price";
        if (const Ok(user) = find_user(id)) {
            return (user, 0);
        } else if (const [_, second, ..._] = prices) {
            return ("second price", second);
        }
        if (let Ok(first) = List.first(prices)) {
            if (first < 0) {
                first = 0;                      // `let`: assignable in the block
            }
            return (note, first);
        }
        return ("nobody", -1);
    }
}
```

- `if (const pattern = value) { ... }` runs the block, with the pattern's
  names, if the value matches; otherwise the `else` block, if there is one.
  Either way the function goes on after it, unlike `let ... else`.
- With `let` instead of `const`, the names can be assigned in the block
  (and the "never reassigned" warning applies to them).
- The names are only visible inside the first block. `else if (...)` and
  `else if (const ...)` chain.
- It takes the same patterns as `match` arms, `|` groups included; there
  is no extra condition after the pattern. A pattern that matches every
  value is an error (use `const` or `let`). In pure functions it works on
  numbers and booleans.

### `for`

```potion
module Loops {
    export function demo(orders: list<(#paid, string, int) | (#open, string)>): (list<int>, map<string, int>, list<string>, int) {
        const xs = [5, 120, 7];
        const doubled = [n in xs -> n * 2];                    // a list
        const big = [n in xs if n > 100 -> n];                 // with a filter
        const prices = {(name, price) in {"tea": 3} -> [name]: price * 2};   // a map
        const paid = [(#paid, who, _) in orders -> who];       // other orders are skipped
        let total = 0;
        for (const n in big) {                                 // a statement
            total += n;
        }
        for (let i = 0; i < 3; i++) {                          // a counter
            total += i;
        }
        return (doubled, prices, paid, total);
    }
}
```

- `[x in xs -> value]` makes a list and `{x in xs -> key: value}` a map
  (the key written as in a map literal: `[name]: v`, `tea: v`). Their
  names take no `const` or `let`, and cannot be assigned. The value may be a
  lambda (`[x in xs -> (y: int) -> x + y]`); brackets without an `in` before
  the `->` hold a list with a lambda in it.
- `for (const x in xs) { ... }` is a statement, with no value. `const` or
  `let` is required: with `const` the names cannot be assigned; with `let`
  they can, for that round (the next element comes fresh). `for (x in xs)`
  is an error that shows `for (const x in xs)`.
- Sources: a list, a map (its elements are `(key, value)`), a
  [stream](#streams), a range of numbers `lo..hi`, both ends included (a
  range whose end is below its start is empty), or a value of a struct
  that implements [`Iterable`](#iterable), which goes over the stream its
  `iterate` gives. Ranges exist only as a `for` source.
- `x in xs, y in ys`: the later sources run for every element of the
  earlier ones, and see their names. In a statement one `const` or `let`
  covers them all: `for (let x in xs, y in ys)`.
- Each source has a pattern, as in `match`: `for (const (a, b) in pairs)`;
  an element that does not match is skipped, in all three forms. `|` is
  not allowed in a `for` pattern.
- `if` takes any `bool` expression (not only what a guard allows), and sees
  every source's names. In a statement it stays inside the parentheses:
  `for (const n in xs if n > 100)`.
- In the map form, a key made twice keeps the last value.
- The body is not a lambda: it runs in the same process and function, so
  `self()`, `send`, `monitor` and `receive` work in it as outside.
- In a `for` statement, `break;` leaves the loop and `continue;` goes on
  with its next element (with several sources, `break` ends the whole
  `for`). `return` leaves the function, also from nested loops, and so
  does a failed `?`. Assignments made before them are kept.
- Labels name a loop for `break` and `continue` from an inner one:

  ```potion
  module Grid {
      export function scan(rows: list<list<int>>): int {
          let seen = 0;
          outer: for (const row in rows) {
              for (const cell in row) {
                  if (cell == 0) {
                      continue outer;   // the next row
                  }
                  if (cell < 0) {
                      break outer;      // leaves both loops
                  }
                  seen++;
              }
          }
          return seen;
      }
  }
  ```

  A label is a lowercase name; one that an enclosing loop already has, or
  a `break`/`continue` naming no loop around it, is an error, and so is
  `break 2`. They cannot leave a loop from inside a lambda. A label that no
  `break` or `continue` inside the loop names gets a warning (``label
  `outer` is never used``).
- `out = [...out, x]` in a loop gets a warning: it copies the whole list
  every round, so twice as many elements take four times as long. Write
  `out = [x, ...out]` and `List.reverse(out)` after the loop, or a
  comprehension. No warning when the list is new in each round, when the
  block then leaves the loop, or in a `for` over a list written out there
  (`for (const x in [1, 2, 3])`).
- `break`, `continue`, `return` and `?` are not allowed in a comprehension,
  nor `?` in a `for` head. In pure functions, `for` works over ranges of
  numbers and in its three-part form; over lists and as a comprehension
  not yet.
- A `for` statement's sources are evaluated before its body runs (but for
  a stream after another source, see [streams](#streams)); the `if` filter
  is tested for each element when its turn comes, so it sees the values
  the body assigned. Each round runs in constant stack space.
- A `for` statement goes over the list itself, without a copy, and a range
  makes no list: `for (const n in 1..10_000_000)` takes no memory, and a
  `return` after a few rounds ends it. With several sources, the later
  ones are loops inside the first. If evaluating a later source could be
  seen (it calls a function, or computes something that can fail, such as
  `a / b`), all the elements are put in a list first. Later sources see
  the values from before the loop either way. A comprehension over a range
  builds its list of numbers.
- Comprehensions compile to Erlang list and map comprehensions; a `for` or
  `while` statement to a function of its own that calls itself for each
  round, with the variables its body assigns or reads as parameters. In a
  crash's stack trace the first loop of `total` is `'total$loop1'`.

#### `for (let i = 0; i < n; i++)`

```potion
module Counting {
    export function evens_below(n: int): list<int> {
        let out: list<int> = [];
        for (let i = 0; i < n; i += 2) {
            out = [i, ...out];
        }
        return List.reverse(out);
    }
}
```

- The three parts are a `let` (only `let`: the counter changes), a `bool`
  condition, and a step that assigns a variable (`i++`, `i += 2`,
  `i = i * 2`). All three are required: `for (;;)` is an error that
  suggests `while (true)`.
- The counter is visible only in the loop. An assignment to it in the body
  carries over to the next round. After each round, also after
  `continue` (and a `continue outer` from an inner loop), the step runs,
  then the condition.
- `break`, `return`, `?` and labels work as in the other loops; `?` cannot
  be used in the head.
- A lambda made in the body reads the counter's value of that round, as
  `i as const` would.
- The "may never end" warning of `while` (below) covers it too, counting
  the step's assignment. Each round runs in constant stack space.

### `while`

```potion
module Loops {
    export function collatz(start: int): int {
        let n = start;
        let steps = 0;
        while (n != 1) {
            n = match (n % 2) {
                0 -> n / 2,
                _ -> 3 * n + 1,
            };
            steps++;
        }
        return steps;
    }

    export function drain(queue: list<int>): int {
        let rest = queue;
        let total = 0;
        while (const [first, ...more] = rest) {
            total += first;
            rest = more;
        }
        return total;
    }

    export function first_square_above(limit: int): int {
        let k = 1;
        while (true) {
            if (k * k > limit) {
                return k * k;
            }
            k++;
        }
    }
}
```

- `while (cond) { ... }` runs the body while the condition (a `bool`, in
  parentheses) holds. `while (const pattern = value) { ... }` runs it while
  the value matches the pattern, with the pattern's names; the first value
  that does not match ends the loop. The condition or value is evaluated
  again before every round and sees what the body assigned.
- With `while (let pattern = value)` the names can be assigned in the
  body; an assignment lasts for that round only, since the names come
  fresh from the value each round.
- A statement with no value. `break`, `continue`, `return`, `?`,
  assignment to outer variables and labels (`outer: while ...`) work as in
  a `for` statement; `?` cannot be used in the condition. There is no
  `do ... while` and no comprehension form. `|` is not allowed in a
  `while (const ...)` pattern.
- `while (true) { ... }` that no `break` leaves never ends, so a function
  needs no `return` after it.
- A warning when a loop may never end: its condition reads only variables
  (no call or `receive`), the body assigns none of them, and nothing in it
  leaves the loop (`break`, `return`, `?`).
- Each round runs in constant stack space. It works in pure functions too
  (on numbers and booleans).

## Operators

From lowest to highest precedence:

| Operators | Notes |
|---|---|
| `c ? a : b` | conditional; right-associative (see below) |
| `\|\|` | short-circuit |
| `&&` | short-circuit |
| `== !=` | any two values of the same type (lists, tuples and maps compare by value) |
| `< <= > >=` | numbers, and [structs that say how](#operators-of-structs), as those below down to `~` |
| `??` | a default for a missing value; right-associative (see below) |
| `\|>` | pipe: `x \|> f(a)` is `f(x, a)` (see below) |
| `\|` | bit or, on `int` and `int64` (see [bit operations](#bit-operations)) |
| `^` | bit exclusive or |
| `&` | bit and |
| `<< >>` | shifts |
| `+ -` | numbers |
| `* / %` | `int / int` and `int64 / int64` are integer division (`div`); `float / float` is float division; `%` needs two integers of the same type |
| unary `-`, `!`, `~`, casts | `~` flips the bits of an integer; `(float) n` for numbers, and [structs that say how](#casts-of-structs) |
| `m[key]`, `m.key`, calls | postfix, tightest |

`...` is not an operator: it only appears inside list and map literals and
list patterns.

### Operators of structs

```potion
struct Vector(x: float, y: float) {
    @Operator.add
    export function add(a: Vector, b: Vector): Vector -> Vector(a.x + b.x, a.y + b.y);

    @Operator.multiply(commutative: true)
    export function scale(v: Vector, k: float): Vector -> Vector(v.x * k, v.y * k);

    @Operator.multiply
    export function dot(a: Vector, b: Vector): float -> a.x * b.x + a.y * b.y;

    @Operator.negate
    export function opposite(v: Vector): Vector -> v * -1.0;
}

module Motion {
    export function next(at: Vector, speed: Vector): Vector -> at + 0.5 * speed;     // scale, then add

    export function energy(speed: Vector): float -> speed * speed;                   // dot
}
```

- An annotation of the lib's `Operator` on a struct's function makes it an
  operator. `a + b` is then a call of that function:

  | Annotation | Operator |
  |---|---|
  | `add`, `subtract`, `multiply`, `divide`, `remainder` | `+`, `-`, `*`, `/`, `%` |
  | `compare` | `<`, `<=`, `>`, `>=` |
  | `bit_and`, `bit_or`, `bit_xor`, `shift_left`, `shift_right` | `&`, `\|`, `^`, `<<`, `>>` |
  | `negate`, `bit_not` | `-a`, `~a` (one parameter, the struct) |

- The function is `export`ed and has two parameters, one of them or both the
  struct. Its name and its result are free, and a struct may have several for
  one operator: the types of the two sides pick one, from the structs that
  stand there. When two fit equally well, the operator is an error: call the
  function by its name.
- `commutative: true` says that `b * a` is `a * b`, so one function does
  both. `add`, `multiply`, `bit_and`, `bit_or` and `bit_xor` take it. For
  `100 - price`, write a function with the `int` first, or give the struct an
  [implicit cast](#casts-of-structs) from `int`.
- `compare` gives an `Ordering`, `#less`, `#equal` or `#greater`, and works
  both ways by itself: `10 < price` asks how `price` stands to 10.
- The left side is computed first, always.
- `total += price;` and the other assignments with an operator use them too.
- `==` and `!=` compare by value, as for every struct, and `&&`, `||` and `!`
  are for `bool`: none of them can be changed.
- They call a function, so they do not work in guards and in the value of a
  module's `const`; nor on a type parameter `T`.
- In the lib, [`Decimal`](#decimal-numbers) has them, `DateTime` has
  `t + duration`, `t - duration` and the comparisons, and `Date` the
  comparisons.

### Casts of structs

```potion
struct Celsius(degrees: float) {
    @Operator.cast
    export function of(degrees: float): Celsius -> Celsius(degrees);

    @Operator.cast
    export function to_fahrenheit(c: Celsius): Fahrenheit -> Fahrenheit(c.degrees * 1.8 + 32.0);
}

struct Fahrenheit(degrees: float);

struct Tag(name: string) {
    @Operator.cast(implicit: true)
    export function of(name: string): Tag -> Tag(name);

    @Operator.cast(implicit: true)
    export function to_string(t: Tag): string -> "#${t.name}";
}

module Labels {
    export function boiling(): Fahrenheit -> (Fahrenheit) (Celsius) 100.0;

    export function tags(): list<Tag> -> ["tea", "hot"];           // Tag.of of each

    export function show(t: Tag): string -> "tagged ${t}";         // "tagged #tea"
}
```

- `@Operator.cast` goes on an `export`ed function of a struct with one
  parameter. It takes the struct and gives another type, or takes another
  type and gives the struct: `(T) x` calls the one that takes the `x` and
  gives a `T`. Between two structs, either may have it. When two fit equally
  well, the cast is an error: call the function by its name.
- A cast gives a `T`, never an `Option` or a `Result`: a function that gives
  one of those cannot be a cast, and is called by its name
  (`Decimal.parse(text)`). A cast may raise, as `(int64) n` does.
- `(Decimal) -5` is an error, as `(LIMIT) - 5` subtracts: write
  `(Decimal) (-5)`. What follows is a name, a number, a string or a
  parenthesis. `T` is `string`, a number type, `bool` or a name:
  `(Shop.Money) x`, `(Box<int>) x`, or a `type` of the module.
- With `implicit: true` the cast also happens by itself where a `T` is
  expected and an `x` is given: an argument, a `return`, a variable or a
  field with a type, an entry of a list, tuple or map literal, a side of an
  [operator](#operators-of-structs). `"${tag}"` uses an implicit cast to
  `string`, and so does [`html"..."`](html.md).
- What fits as it is comes first: of two definitions
  `show(d: Decimal)` and `show(s: string)`, a `Decimal` goes to the first.
- Only one cast happens by itself, not one after another. A `list<string>`
  that is there already does not become a `list<Tag>`, a union does not
  convert, and `==` converts nothing.
- A function with type parameters, or an `inline` one, may be a cast, not an
  implicit one.
- Use `implicit` for what loses nothing and cannot fail. In the lib,
  [`Decimal`](#decimal-numbers) has casts.

### Numbers that are either: `number`

```potion
module Price {
    export function total(price: number, count: int): number -> price * count;   // 5 * 2 is 10, 2.5 * 2 is 5.0

    export function with_tip(price: number, rate: float): float -> price + price * rate;

    export function label(price: number): string -> price == 0 ? "free" : "costs ${price}";
}
```

- `number` is another name of `int | float` (declared in
  [`lib/Core.potion`](../lib/Core.potion)): a value that is one or the other.
- `+ - * /`, unary `-`, `== != < <= > >=`, the casts `(int)`, `(int64)` and
  `(float)`, and `"${x}"` work on a `number` (and an `int64 | float`) as it
  is, in pure functions too. The value says what happens, and an
  integer stays an integer:

  | `a` | `b` | `a + b`, `a - b`, `a * b`, `a / b` |
  |---|---|---|
  | `number` | `number` or `int` | `number`: two integers give an integer (`7 / 2` is `3`), a float with anything a float |
  | `number` | `float` | `float` |

- Comparisons are by value, `==` too: `1` equals `1.0`. (Inside a list,
  tuple or map, as in `(1, x) == (1, y)`, and in a pattern, an `int` and a
  `float` are never equal.)
- `%`, the bit operators and shifts are for integers: a `number` is an
  error there. Take the integer with `match`, or cast.
- An `int` literal next to an `int64 | float` is an `int64`, and integer
  results are checked for its range, as for an `int64`.
- In a guard, `/` and arithmetic on an `int64 | float` are errors: the BEAM
  has no one operator for them there.
- Where a `number` is expected, each value stays what it is written as:
  `const xs: list<number> = [1, 2.5];` holds the integer 1, and `c ? 1 : 2.5`
  may give it. Without that type, `[1, 2.5]` is a `list<float>`.
- An `int64` fits a `number`, and is an `int` there: its range is no longer
  checked.
- `<T: number>` (see [constraints](#constraints)) is something else: `T` is one
  kind of number, `int64` too, and the function gives back the kind it took
  (`List.sum` of a `list<int>` is an `int`). `T` may also be `number`
  itself: `List.sum` of a `list<number>` is a `number`.

### The conditional `c ? a : b`

```potion
module Shipping {
    export function size(n: int): atom {
        const size = n > 100 ? #big : #small;        // #big | #small
        return size;
    }

    export function grade(score: int): string {
        return score >= 90 ? "A" : score >= 80 ? "B" : "C";
    }

    export function total(sum: float): float {
        return sum + (sum >= 50.0 ? 0.0 : 4.9);    // parentheses inside `+`
    }

    export function percent(n: int): int {
        return n >= 0 && n <= 100 ? n : raise "not a percentage";
    }
}
```

- `c ? a : b` is `a` when `c` is true and `b` otherwise. The condition must
  be a `bool`, and only the chosen side is evaluated. The `:` is required.
- It has the lowest precedence, below `||`, and groups to the right:
  `a ? x : b ? y : z` is `a ? x : (b ? y : z)`. Inside a larger expression
  it needs parentheses: `1 + (c ? 2 : 3)`, `raise (c ? "a" : "b")`. A
  lambda's body takes the whole conditional: `(x) -> x > 0 ? 1 : 2`.
- Its type is the expected type when there is one (a `let` with a type, a
  `return`, an argument); otherwise the type both sides fit in, as for the
  arms of a `match`: `#big | #small`, and `float` for an `int` and a `float`.
  A side may be `raise "..."`. A side that gives no value (`void`) is an
  error, and so is a conditional whose value is not used: for statements,
  write `if`.
- Whitespace around `?` has no meaning. At a `?` the conditional is read
  first, and when that does not parse, it is the postfix `?`:
  `f(x)? -1 : 2` is a conditional, `f(x)? - 1` unwraps and subtracts, and
  so is `user?` against `user? 1 : 2`. A `?` that unwraps may be used in the
  condition, not in the two sides (as in a `match` arm's value).
- A `{` on a side is a map, never a block. It works inside `${...}` and in
  pure functions, not in guards or patterns; there is no form with a pattern.

### The default `a ?? b`

```potion
module Settings {
    export function port(): int {
        const text = Env.get("PORT") ?? "8080";
        return Int.parse(text) ?? 8080;
    }

    export function name(options: map<string, string>): string {
        return Map.get(options, "name") ?? Env.get("NAME") ?? "guest";
    }

    export pure function limit(n: int | #none): int -> n ?? 100;
}
```

- `a ?? b` is the value of `a`, or `b` when `a` has none. `b` is evaluated
  only then, where `Option.unwrap_or(a, b)` always evaluates it.
- When the type of `a` has an `Ok(T)` member (`Option`, `Result`), the value
  is the `T`, and everything else (`#none`, `Error(...)`) is no value. The
  reason of an `Error` is dropped: use `match` where it matters. When it has
  no `Ok(T)`, it needs a `#none` member, and only that is no value:

  | `a` | the value | `b` runs on |
  |---|---|---|
  | `Option<int>` | `5` of `Ok(5)` | `#none` |
  | `Result<int, string>` | `5` of `Ok(5)` | `Error(...)` |
  | `int \| #none` | `5` as it is | `#none` |

- `false`, `0`, `""` and `[]` are values. When `b` could never run, it is a
  compile error. So is `m["tea"] ?? 0` for a key that may be missing:
  write `Map.get(m, "tea") ?? 0`.
- `b` may be `raise "..."`: `find_user(id) ?? raise "no such user"`. It
  cannot be a `return` (use `let ... else`), and a `?` that unwraps cannot
  be in it, only in `a`.
- The type is the expected type when there is one, otherwise the type both
  sides fit in, as for `c ? a : b`: `Map.get(m, "name") ?? #anonymous` is a
  `string | #anonymous`. A list, map or lambda in `b` takes its type from
  `a`: `Map.get(carts, id) ?? []`.
- When `b` has an `Ok(...)` member itself, the `Ok` of `a` stays:
  `in_cache(id) ?? in_database(id)`, with an `Option` on both sides, is the
  first one found, still an `Option`.
- It groups to the right, and binds tighter than comparisons and looser than
  `|>`: `Int.parse(s) ?? 0 > 3` is `(Int.parse(s) ?? 0) > 3`, and
  `s |> Int.parse() ?? 0` is `(s |> Int.parse()) ?? 0`. `try f() ?? 0` is
  `(try f()) ?? 0`. Arithmetic, bit operators and `|>` right after `b` are a
  compile error, since `count ?? 0 + 1` reads both ways: write
  `(count ?? 0) + 1` or `count ?? (0 + 1)`.
- `??` is always this operator, with or without spaces around it. To unwrap
  twice, write `(f()?)?`.
- It works inside `${...}` and in pure functions, not in guards, patterns or
  constants. A `a ?? b` whose value is not used is an error, unless `b` is
  `raise "..."`.
- `port ??= 80;` gives a variable (or a field or key) a value when it is
  `#none`: see [Narrowing](#narrowing).

### The pipe `|>`

```potion
extern module lists {
    function map(f: Fn<int, int>, xs: list<int>): list<int>;
}

module Pipes {
    function double(x: int): int {
        return x * 2;
    }

    export function report(prices: list<int>, text: string): Option<(string, list<int>, int)> {
        const big = prices
            |> List.filter((p) -> p > 100)
            |> List.map(Int.to_string)
            |> String.join(", ");
        const doubled = prices |> List.reverse() |> lists.map(double, _);
        const n = text |> String.trim() |> Int.parse()?;
        return Ok((big, doubled, n));
    }
}
```

- `x |> f(a, b)` is `f(x, a, b)`: the value on the left becomes the first
  argument of the call on the right. With `_` as an argument it goes there
  instead: `x |> f(a, _)` is `f(a, x)`.
- Otherwise the right side is a call with parentheses, to a function of the
  module, of another module, of an extern module, or to a variable holding
  a function (`x |> f()`). `x |> Int.to_string` is an error; write
  `x |> Int.to_string()`.
- `_` may appear once, and only as a whole argument of that call:
  `x |> f(_ + 1)` is an error, and so is `_` anywhere else.
- Each `|>` has its own `_`, so in nested pipes `_` is the value of the
  nearest `|>` around it: `a |> f(x |> g(y, _))` is `f(a, g(y, x))`, and
  `a |> f(x |> g(y, _), _)` is `f(g(y, x), a)`.
- The right side can also be a lambda with one parameter, which names the
  value: `price |> p -> p * p + 1`, or `total |> limit -> prices |>
  List.filter(p -> p > limit)` to use it inside another pipe. Nothing is
  inserted into the calls in its body, and the pipe gives what the lambda
  returns. The parameter's type comes from the value (writing it is
  optional). The body reaches as far right as any lambda's, so `a |> v
  -> f(v) |> g()` is `g(f(a))` with the last step inside the lambda. Block
  bodies, `return` and `?` follow the rules of other lambdas, and as other
  lambdas it cannot be used in pure functions or guards.
- `?` after a piped call applies to that call's result, and the chain can
  go on after it: `text |> Int.parse()? |> Int.abs()`.
- `|>` is left-associative and binds looser than `+` (and the bit
  operators) and tighter than comparisons: `xs |> List.length() > 3`
  compares the length.
- The left side is evaluated before the other arguments of the call, so
  in `a |> f(x |> g(y, _))` the order is `a`, `x`, `y`.
- It can be used in pure functions and guards, as any call can.

### Bit operations

```potion
module Colors {
    export function pack(r: int, g: int, b: int): int {
        return r << 16 | g << 8 | b;            // no parentheses needed
    }

    export function green(rgb: int): int {
        return rgb >> 8 & 0xFF;
    }

    export function writable(mode: int): bool {
        return mode & 0b010 != 0;               // (mode & 0b010) != 0
    }

    export function without_run(mode: int): int {
        let m = mode;
        m &= ~0b001;
        return m;
    }
}
```

- `&` (and), `|` (or), `^` (exclusive or), `~` (not), `<<` and `>>`
  (shifts) work on `int` and `int64`. In types and patterns `|` keeps its
  meaning (`A | B`, alternatives); in an expression it is bit or.
- They bind tighter than comparisons and `|>`, and looser than `+ -`;
  among them, from the tightest: `<< >>`, `&`, `^`, `|`. So `m & 4 != 0` is
  `(m & 4) != 0`, and `a << n + 1` is `a << (n + 1)`. They are
  left-associative, and `~` binds like unary `-`.
- `&`, `|` and `^` of two `int64`s give an `int64`; with an `int` on either
  side they give an `int`, as arithmetic does. A literal takes the other
  side's type, also after `-` or `~`: with an `int64` `flags`,
  `flags & 0xFF` and `flags & ~0b001` are `int64`s. A shift has the type of
  its left side, whatever the count's, so `1 << 3` is an `int` and
  `flags | 1 << 3` too: write `flags | 0b1000`, or `flags | (int64) 1 << 3`. On `bool`s they are
  errors that name `&&`, `||` and `!=` (and `!` for `~`); on a `float`, or a
  `T` of `<T: number>`, they are errors too.
- Negative numbers behave as if they had infinitely many bits in two's
  complement: `~5` is `-6`, `-8 >> 1` is `-4`, `-5 & 0xFF` is `251`. `>>`
  keeps the sign (there is no `>>>`); shifting right by more bits than the
  number has gives `0` or `-1`.
- `<<` on an `int` has no limit (`1 << 100` is a 101-bit number). On an
  `int64` it raises `int_overflow` when the result does not fit, as `*`
  does: nothing wraps around. For a fixed width, mask:
  `(h << 5) & 0xFFFF_FFFF`.
- A shift count is not negative: a negative literal (`x << -1`) is an
  error, and a negative count at run time raises `{negative_shift, N}`
  (the BEAM would shift the other way).
- They work in guards. There a negative count makes the guard false, and
  an `int64` `<<` is not checked for overflow, as other `int64` arithmetic
  in guards isn't.
- `x &= e`, `x |= e`, `x ^= e`, `x <<= e` and `x >>= e` work as `x += e`
  does, on fields and keys too: `flags.mode |= 0b100;`.
- They work in pure functions, where `int` arithmetic under a mask
  (`(h * 31 + c) & 0xFFFF_FFFF`) stays native even when a step passes 64
  bits (see [pure functions](pure-functions.md#int-in-pure-functions)).
- `Int.to_string(n, base: 16)` and `Int.parse(s, base: 2)` write and read
  an integer in a base from 2 to 36 (10 when not given):
  `Int.to_string(255, base: 16)` is `"FF"` (digits past 9 are upper case
  letters), `Int.parse("ff", base: 16)` is `Ok(255)` (either case, an
  optional sign, no `0x`). Another base raises `badarg`.

Example: [examples/Bits.potion](../examples/Bits.potion).

## Numbers and conversions

- Number literals may group digits with `_`: `60_000`, `1_000.5`,
  `2_305_843_009_213_693_951`. A `_` goes between two digits (`1_`, `1__0`
  and `1_.5` are errors); the value is the same without it.
- `0x` starts a hex integer: `0xFF`, `0xCAFE_BABE` (either case, `_`
  between digits as above), and `0b` a binary one: `0b1010_0001`. Both are
  ordinary `int`s and work wherever a number does, patterns and
  `bytes[...]` included. There are no octal literals.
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
  A cast binds like unary `-`: `(int) x * 2` is `((int) x) * 2`. Structs
  can have [casts of their own](#casts-of-structs).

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

## Structs

A struct is a value with named fields. It is declared at the top of a file,
next to a module (or in a file of its own): its fields in parentheses,
separated by commas (a trailing comma is fine), then its functions in
braces, as in a module. A struct without functions ends with `;`:
`struct Point(x: int, y: int);`.

```potion
struct User(
    name: string,
    age: int,
    active: bool = true,
) {
    export function birthday(user: User): User {
        return {...user, age: user.age + 1};
    }

    export function with_title(user: User, title: string): User {
        return {...user, name: String.join([title, user.name], " ")};
    }

    export function guest(): User {
        return User("Guest", age: 0, active: false);
    }
}

module Accounts {
    export function main(): string {
        const ada = User("Ada", age: 36).birthday();
        const titled = List.map(["Dr.", "Prof."], ada.with_title);
        return match (User.guest()) {
            User(name, active: false) -> name,
            User(name) -> String.join([name, ada.name], " and "),
        };
    }
}
```

- The struct's name is a type everywhere, without `export`, and follows
  `namespace` and `use` like a module name (`Shop.Item`). A struct and a
  module cannot have the same full name.
- `User("Ada", age: 36)` builds one: values for the first fields in order,
  then named ones (`name: value`). A field with a default (`active: bool =
  true`, a value a [constant](#constants) can have) may be left out; any other missing field, an unknown
  field or a field given twice is an error. Function calls take named
  arguments the same way ([defaults and named arguments](#defaults-and-named-arguments)).
- `user.age` reads a field (an unknown field is an error).
  `{...user, age: 37}` is a copy with fields replaced, of the same struct.
- `value.f(args)` calls function `f` of the value's struct with the value
  first: `ada.birthday()` is `User.birthday(ada)`, which also works, as do
  `ada |> User.birthday()` and `List.map(users, User.birthday)`; a dot
  call can take a piped value too (`"Dr." |> ada.with_title()`). The first
  parameter must be the struct; a function without one is called as
  `User.guest()`. There is no `this`. Only structs have dot calls, and a
  field cannot share its name with a function that takes the struct first
  (`value.x` could not tell them apart); other functions may.
- Without parentheses, `ada.with_title` is a function value with `ada`
  filled in, here a `Fn<string, User>`; `ada` is evaluated once, when the
  value is made. `User.with_title` stays the plain function.
- A pattern takes a struct apart like a construction: `User(name, active:
  false)` binds `name` and matches only inactive users; fields it leaves
  out are not checked. `match` checks that every value is covered.
- A struct can be a member of a union with other structs (each value knows
  its struct), and of a union with anything but a map:

```potion
struct Cat(name: string, lives: int = 9);
struct Dog(name: string);

module Pets {
    type Pet = Cat | Dog;

    export function describe(pet: Pet): string {
        return match (pet) {
            Cat(name, lives: 9) -> String.join([name, "(young)"], " "),
            Cat(name) -> name,
            d: Dog -> d.name,
        };
    }
}
```

- A struct can take type parameters: `struct Page<T>(items: list<T>,
  next: int);` is used as `Page<string>`; `Page(["a"], next: 2)` infers it.
  Its type parameters are known in its body: `function size(page: Page<T>):
  int` is `size<T>(page: Page<T>)`, which may be written too, also with
  another name. A function writes only those it adds, `function
  map<U>(page: Page<T>, change: Fn<T, U>): Page<U>`, and one that takes a
  `Page<int>` is only for those. In a call, type arguments by hand are the
  function's own (`page.map<string>(...)`) or all of them, the struct's
  first (`page.map<int, string>(...)`).
- Structs are immutable, like every value: a call gives a new struct, so a
  call whose struct result is not used is a warning (`const _ = c.add();`
  says that it is meant, and `@Allow.unused_result(in_callers: true)` on
  the function that it always is, see [warnings](#warnings)):

```potion
struct Counter(count: int) {
    export function add(c: Counter): Counter {
        return {...c, count: c.count + 1};
    }
}

module Counting {
    export function f(c: Counter): int {
        // warning: this `Counter` is not used ...
        c.add();
        return c.count;
    }
}
```

```potion
// error: struct `Point` needs a value for field(s) `y` (they have no default)
struct Point(x: int, y: int);

module Geometry {
    export function origin(): Point {
        return Point(0);
    }
}
```

- `user.age = 37;` (and `+=`, `++`, ..., also along a path such as
  `order.user.age`) puts a changed copy into the variable `user`, as
  `user = {...user, age: 37};` would; other variables holding the old value
  keep it (see [Statements](#statements)). A call does not change a struct
  either: `user.birthday();` alone gives a new one and drops it.
- On the BEAM a struct value is a native record (OTP 29) of the struct's
  module, its fields in the order of the definition:
  `#'Potion.User':'User'{name = <<"Ada">>, age = 36}`. Its functions are
  those of BEAM module `'Potion.User'`, taking the struct first. With
  Elixir on, `Potion.User.new(name: "Ada", age: 36)` builds one (see
  [interop](interop.md)).
- Struct values sort in the BEAM's order of records (`List.sort`): by the
  name of the struct's module, then field by field in the order of the
  definition; after tuples, before maps.
- Native records came with OTP 29, so a node on an older Erlang cannot take
  a struct value, nor read one written with `term_to_binary`. Values that
  code made by an older Potion wrote (to a file, a database) hold its
  structs as maps, which are no struct values for newer code: read them
  as maps and build the structs again.
- A struct declared inside a module, with the same syntax, is private to
  that module (and its other structs): BEAM module `'Potion.Shop.Item'`,
  written `Item` inside `Shop`. Other modules cannot use it, and an
  exported function or type of the module cannot name it.

```potion
module Shop {
    struct Item(name: string, price: int);

    export function total(prices: list<int>): int {
        const items = List.map(prices, (p) -> Item("thing", price: p));
        return List.reduce(items, 0, (acc, i) -> acc + i.price);
    }
}
```

```potion
// error: struct `Item` is private to module `Shop`, so exported function `cheapest` cannot use it
module Shop {
    struct Item(name: string, price: int);

    export function cheapest(): Item { return Item("pen", price: 1); }
}
```

- Structs work in pure functions when their fields do (numbers, `bool`,
  atoms, strings, bytes, tuples, unions, lists and other such structs).
  Outside a project, a struct in another file is found like a module, by
  the file's name (`User.potion`); in a project, in any file.
- The struct of an Elixir module (`%URI{}`, `%Plug.Conn{}`) is declared in
  its `extern elixir module` block, with the fields Potion uses (see
  [Elixir structs](interop.md#elixir-structs)). Its values stay Elixir's
  maps.

## Servers and supervisors

A `server` is a process that keeps a state and answers calls: an OTP
`gen_server`. It is declared like a struct: the fields in parentheses are
its state, and the name is the state's type. `server<Cache>` is the type of
a running one.

```potion
server Cache(items: map<string, string> = {}) {
    // Optional: runs in the server before `start` returns.
    function init(state: Cache): Cache {
        send_after(self(), #clean, 60_000);
        return state;
    }

    // Only the reply: the state stays as it was.
    export call get(state: Cache, key: string): Option<string> {
        return Map.get(state.items, key);
    }

    // `(reply, state)`: the reply and the new state.
    export call reload(state: Cache): (int, Cache) timeout 30_000 {
        const items = {"tea": "green"};
        return (Map.size(items), {...state, items: items});
    }

    export cast put(state: Cache, key: string, value: string): Cache {
        return {...state, items: {...state.items, [key]: value}};
    }

    receive(state: Cache, message: #clean | (#drop, string)): Cache {
        return match (message) {
            #clean -> {...state, items: {}},
            (#drop, key) -> {...state, items: Map.filter(state.items, (k, _) -> k != key)},
        };
    }
}

module Shop {
    export function demo(): Option<string> {
        const cache = Cache.start();
        cache.put("tea", "green");
        return cache.get("tea");
    }
}
```

- `Cache.start(...)` takes the fields as a construction does, starts the
  server linked to the caller and gives a `server<Cache>`;
  `Cache.start_detached(...)` does not link it. If `init` fails, the server
  does not start and `start` raises (`{server_start_failed, Module, Reason}`).
- `function terminate(state: Cache, reason: ExitReason)` (optional, not
  exported, no return value) runs when the server ends, with its last
  state: `#normal` when it closed for being idle (see `idle_timeout`
  below), `#shutdown` when it was stopped or its supervisor stopped, and
  `Crash(text)` after an error in its own code (with the last state it
  returned) or when a linked process crashed. It does not run when the
  process is killed (`exit(Pid, kill)`), so it is no place for anything
  that must not be lost. A server with `terminate` traps exits; this does
  not change links: a linked process that crashes still ends it.
- A `call` waits for the reply, `timeout` milliseconds at most (5000 without
  it); running out raises in the caller, as in Elixir, and does not stop the
  work (see [when a call times out](#when-a-call-times-out)). It gives a new state
  when its return type is `(Reply, State)`, decided by the declared type:
  a reply that is itself such a tuple is written `((a, Cache), Cache)`. A
  `call` that gives no reply (`void`) does not compile: a `cast` is for what
  nobody waits for. A reply can also come later, see
  [replies that come later](#replies-that-come-later).
- A `cast` does not wait (it gives `void` to the caller) and returns the new
  state.
- The state parameter can be assigned like any parameter, and the handler
  returns it: `state.count += by; return (state.count, state);`. A `call`
  that returns only its reply keeps the state it was given, so assigning
  `state` in it changes nothing; that gets a warning, which shows the
  `(Reply, State)` return type to use.
- On a `server<Cache>`, `cache.get("tea")` leaves out the state parameter
  and is fully checked. Calls and casts are not called on the state
  (`Cache().get(...)` and `Cache.get(state, ...)` are errors); inside the
  server, `get(state, key)` is a plain call of the function.
- **Several definitions told apart by type.** `receive`, `call` and `cast`
  can be [typed clauses](#clauses-and---bodies), one right after the other,
  with one definition for each type of message:

  ```potion
  struct Said(who: string, text: string);
  struct Typing(who: string);

  server Room(lines: list<string> = [], typing: list<string> = []) {
      receive(state: Room, message: Said): Room {
          state.lines = ["${message.who}: ${message.text}", ...state.lines];
          return state;
      }
      receive(state: Room, message: Typing): Room -> {...state, typing: [message.who, ...state.typing]};

      export call line(state: Room, index: int): Option<string> -> List.nth(state.lines, index);
      export call line(state: Room, part: string): list<string> -> [l in state.lines if (String.contains(l, part)) -> l];
  }
  ```

  The server takes the union of the types: `Room.receive` is `Said |
  Typing`, and so is the `T` of its `pid<T>`. A call through a
  `server<Room>` picks the definition as a call of a function does:
  `room.line(0)` is an `Option<string>`, `room.line("ada")` a
  `list<string>`. Every definition takes the state first, a `cast` and a
  `receive` give it back, and the definitions of one `call` all return the
  new state too (`(Reply, State)`) or none does, with the same `timeout`.
  Together they can implement a handler of an
  [interface](#interfaces-and-servers): their types then form exactly the
  type written there. `init` and `terminate` have one definition.
- `receive(state, message: T): State` (at most one, or typed clauses; not
  exported) takes
  the messages from `send(cache, ...)` and `send_after(...)`. Inside the
  server (its handlers and private functions), `self()` is a `pid<T>`
  (`pid<void>` without a `receive`). Messages of another type are logged and
  dropped, as `receive` does.
- A `server<Cache>` is also a `pid<Cache.receive>`, the type of the
  messages its `receive` takes (lib/Core.potion declares
  `native type server<T>: pid<T.receive>;`): it can be given to `send`,
  stored in a `pid<...>` variable, passed and returned where one is
  expected, and put in a list literal of them. The message type must be the
  same, as between pids; a `pid` is never a `server`, and a
  `list<server<Cache>>` variable is not a `list<pid<...>>`. A supervisor's
  child (`App.Cache`) is its registered name on its node: `send` and
  `send_after` use the name, and the other conversions take the pid
  running now, raising `{server_not_running, Name}` when there is none.
- A server with no state is `server Ticker() { ... }`. `call`,
  `cast`, `receive`, `server` and `timeout` are contextual words.
- A `call` on a server of the server's own type, inside it, warns: if it is
  the same server, it waits for itself until the timeout.

```potion
// warning: `get` is a `call` of this server's own type ...
server Peer(n: int = 0) {
    export call get(state: Peer): int {
        return state.n;
    }

    export call sum(state: Peer, other: server<Peer>): int {
        return state.n + other.get();
    }
}
```

### When a call times out

A `timeout` ends the waiting, not the work. The server is not told that the
caller gave up: it runs the `call` to its end and keeps the new state. A
`call` that is still waiting for its turn runs later too. So after a
timeout the caller does not know whether the state has changed, and a
second try can change it again.

Where that matters, give each request an id, and let the server remember
what it answered:

```potion
server Account(balance: int = 0, done: map<string, int> = {}) {
    export call deposit(state: Account, amount: int): (int, Account) timeout 100 {
        sleep(300);                         // slow work, longer than the caller waits
        state.balance += amount;
        return (state.balance, state);
    }

    export call deposit_once(state: Account, id: string, amount: int): (int, Account) timeout 100 {
        if (const Ok(before) = Map.get(state.done, id)) {
            return (before, state);         // done already: the same answer again
        }
        sleep(300);
        state.balance += amount;
        state.done[id] = state.balance;
        return (state.balance, state);
    }

    export call balance(state: Account): int -> state.balance;
}

module Payments {
    export function twice(): int {
        const account = Account.start();
        const _ = try account.deposit(10);              // times out
        sleep(400);
        const _ = try account.deposit(10);              // times out
        sleep(400);
        return account.balance();                       // 20
    }

    export function once(): int {
        const account = Account.start();
        const _ = try account.deposit_once("a1", 10);   // times out
        sleep(400);
        const _ = try account.deposit_once("a1", 10);   // Ok(10)
        return account.balance();                       // 10
    }
}
```

- The caller makes the id once for each request, before the first try, and
  sends the same one with every try. Another deposit gets another id.
- A server handles one message at a time, so a second try that comes while
  the first still runs waits for it, and then finds its id. That try can time
  out as well; the next one gets the answer.
- The new balance and the id are in one new state: either both are kept or
  neither is.
- `done` grows with every request. A server that runs for long drops old
  ids, after a time in which nobody tries again.
- The ids last as long as the state: a server that crashed and was started
  again knows none of them. For work that must not be done twice even then,
  keep the id where the result is kept, as in a table with a `unique` column
  for it, written in the same [transaction](sql.md#transactions).

Example: [examples/Timeouts.potion](../examples/Timeouts.potion).

### Replies that come later

A `call` can take a `Caller<T>` right after the state: who waits for the
answer, a `T`. The server gives it, so those who call do not:
`gate.enter()`. With it the `call` may leave the answer for later, and the
server takes other calls meanwhile.

```potion
server Gate(free: int, waiting: list<Caller<int>> = []) {
    export call enter(state: Gate, caller: Caller<int>): Gate timeout 10_000 {
        if (state.free == 0) {
            state.waiting = [...state.waiting, caller];     // answered by `leave`
        } else {
            state.free -= 1;
            caller.reply(state.free);                       // answered now
        }
        return state;
    }

    export cast leave(state: Gate): Gate {
        match (state.waiting) {
            [next, ...rest] -> {
                next.reply(state.free);
                state.waiting = rest;
            },
            [] -> { state.free += 1; },
        }
        return state;
    }
}

module Door {
    export function demo(): int {
        const gate = Gate.start(free: 2);
        return gate.enter();
    }
}
```

What the `call` returns tells when the answer comes; the caller gets an
`int` from each:

| Declared | The answer | The state |
|---|---|---|
| `call f(state: S): int` | what it returns | stays |
| `call f(state: S): (int, S)` | what it returns | the new one |
| `call f(state: S, caller: Caller<int>): int` | what it returns | stays |
| `call f(state: S, caller: Caller<int>): (int, S)` | what it returns | the new one |
| `call f(state: S, caller: Caller<int>): S` | `caller.reply(n)` | the new one |
| `call f(state: S, caller: Caller<int>): void` | `caller.reply(n)` | stays |

- `caller.reply(value)` can be called in the `call` itself, in another
  handler, or in another process. Its value is a `T`, and so is what the
  `call` returns as its answer.
- Answer each caller once. Without an answer the caller waits until its
  `timeout` and raises; a second one may reach it as a message that it did
  not expect. If the server ends first, the `call` raises too.
- The server is not told when a caller's `timeout` runs out: an answer after
  that is dropped. A server that hands something out should keep the time
  itself, with `send_after`, and answer that it is busy.
- `caller.process` is the `pid<void>` of who waits: `monitor(caller.process,
  key)` tells when it ends.
- An interface `for server` lists such a `call` as its callers see it, `call
  enter(): int;`, and does not tell how a server answers.

A `supervisor` starts servers and starts them again when they crash, from
their initial state.

```potion
server Counter(count: int = 0) {
    export call get(state: Counter): int {
        return state.count;
    }

    export cast add(state: Counter, n: int): Counter {
        return {...state, count: state.count + n};
    }
}

server Ledger(total: int = 0) {
    export call add(state: Ledger, n: int): (int, Ledger) {
        return (state.total + n, {...state, total: state.total + n});
    }
}

server Gateway(ledger: server<Ledger>) {
    export call pay(state: Gateway, amount: int): int {
        return state.ledger.add(amount);
    }
}

supervisor Payments(strategy: #one_for_all) {
    Ledger();
    Gateway(ledger: Ledger);    // the `Ledger` above, in the same copy
}

supervisor App(strategy: #one_for_one, max_restarts: 3, max_seconds: 5) {
    Counter(count: 100);
    Counter() as Errors;
    Payments();
    Payments() as PaymentsEu;
}

module Site {
    export function demo(): int {
        App.start();
        App.Counter.add(1);
        const errors = App.Errors;
        errors.add(1);
        App.Gateway.pay(10);
        App.PaymentsEu.Ledger.add(100);
        return App.Counter.get() + errors.get();
    }
}
```

- A supervisor lists its children: a server with its initial state
  (`Counter(count: 100);`, built again at each start) or another supervisor
  (`Payments();`, which takes no values); also a topic and a library's
  process (see [topics](#topics) and [extern servers](#extern-servers)).
  Children start top to bottom and stop in reverse.
- A child is named after its type (`Counter`, `Payments`); `as` names a
  copy, with a capitalised name: `Counter() as Errors;`.
- Children are reached by a path from the supervisor that was started:
  `App.Counter`, `App.Errors`. An unnamed supervisor child adds nothing to
  the path (its children are its parent's: `App.Ledger`), a named one adds
  its name (`App.PaymentsEu.Ledger`). Two children on the same path are an
  error that asks for `as`, and so is a supervisor that contains itself.
- A path gives a `server<Counter>`, the name the server is registered under
  and its node (`{'Potion.App.PaymentsEu.Ledger', Node}`), so it keeps
  working after a restart and can be passed around, also to another node,
  where it still means this node's server. A value kept from an older
  version, the name alone, still works, but is not `==` to a new one. Another
  node's servers are `App.on(node).Counter` (see [Nodes](nodes.md)).
- Inside a supervisor, a server's initial state can name a server listed
  before it: `Gateway(ledger: Ledger)` gives `Gateway` the `Ledger` of the
  same copy, by its registered name, so it reaches the new `Ledger` after a
  restart.
- `strategy` is `#one_for_one` (the default: only the crashed child
  restarts), `#one_for_all` or `#rest_for_one`. More than `max_restarts`
  (default 3) restarts in `max_seconds` (default 5) stop the supervisor too.
- `App.start()` starts the supervisor linked to the caller (in an
  [application](projects.md#applications) the project starts it). A
  supervisor started on its own has paths from itself: after
  `Payments.start()`, `Payments.Ledger`. Each started supervisor runs once
  at a time: its servers' names are fixed.
- Servers and supervisors are real OTP modules: see [interop](interop.md).

### Generic servers

A server can take type parameters, as a struct can, so one `Cache` keeps any
keys and values:

```potion
struct User(name: string);

server Cache<K, V>(items: map<K, V> = {}) {
    export call get(state: Cache<K, V>, key: K): Option<V> -> Map.get(state.items, key);

    export cast put(state: Cache<K, V>, key: K, value: V): Cache<K, V> -> {...state, items: {...state.items, [key]: value}};

    receive(state: Cache<K, V>, message: #clear): Cache<K, V> -> {...state, items: {}};
}

supervisor App {
    Cache<int, User>() as Users;
    Cache<string, int>() as Counts;
}

module Shop {
    function names(users: server<Cache<int, User>>): Option<string> -> match (users.get(1)) {
        Ok(user) -> Ok(user.name),
        #none -> #none,
    };

    export function demo(): (Option<string>, Option<int>, Option<float>) {
        App.start();
        App.Users.put(1, User("Ada"));
        App.Counts.put("tea", 3);
        const prices = Cache.start<string, float>();
        prices.put("tea", 2.5);
        return (names(App.Users), App.Counts.get("tea"), prices.get("tea"));
    }
}
```

- `K` and `V` are known in the whole body of the server. A `call`, a `cast`
  and `receive` take the state as the header has it, `Cache<K, V>`, and have
  no type parameters of their own.
- A supervisor's entry writes the types, `Cache<int, User>() as Users;`.
  With `Cache.start(...)` they come from the values (`Cache.start({"tea":
  1})`), from the type that is expected (`const c: server<Cache<string,
  int>> = Cache.start();`) or are written, `Cache.start<string, int>()`; when
  nothing tells them, that is an error.
- A running server's types are exact: a `server<Cache<string, int>>` is not a
  `server<Cache<string, int | string>>`, through which a `string` could be
  put into it.
- Generic servers implement interfaces (`server Cache<K, V>(...): Store<K,
  V>`), are opened per key and take a [`Caller<T>`](#replies-that-come-later)
  like others.
- Types are erased: the running server does not know its `K` and `V`. When a
  new version of the program gives an entry other types, a live update keeps
  the state that is there; restart the server then.
- Not yet: constraints (`server Cache<K: json, V>`), generic extern servers.

[examples/GenericServers.potion](../examples/GenericServers.potion) has a
cache and a queue.

### Servers opened per key

`_` as a field's value in a supervisor's entry means the value is given at
run time: those fields are the key, and the supervisor opens one server per
key.

```potion
server Cart(user_id: int, limit: int = 10, items: list<string> = []) {
    export call add(state: Cart, item: string): (int, Cart) {
        const items = [item, ...state.items];
        return (List.length(items), {...state, items: items});
    }
}

server Room(city: string, number: int) {
    export call city(state: Room): string {
        return state.city;
    }
}

supervisor Shop {
    Cart(user_id: _, limit: 100);       // one cart per user_id, opened on first use
    Cart(user_id: _) as Guests;         // other carts: Shop.Guests(42)
    manual Room(city: _, number: _);    // opened only by Shop.Room.start("Lund", 3)
}

module Store {
    export function demo(): (int, list<int>, bool) {
        Shop.start();
        Shop.Cart(42).add("tea");
        const n = Shop.Cart(42).add("milk");
        const open = match (Shop.Room.find("Lund", 3)) {
            Ok(_) -> true,
            #none -> false,
        };
        return (n, Shop.Cart.keys(), open);
    }
}
```

- `Shop.Cart(42)` is a `server<Cart>`, and its key is type checked:
  `Shop.Cart("42")` does not compile. If that server is not running it is
  opened first; when several processes ask at once, one server is opened.
  Several `_` fields make a key of several values, in the order written:
  `Shop.Room("Lund", 3)`. The other fields keep the value given in the
  entry, or their default.
- On the entry itself: `Shop.Cart.find(42)` gives
  `Option<server<Cart>>` without opening it, `Shop.Cart.keys()` the open
  keys (a `list<int>`; with several `_` fields, a list of tuples, as
  `list<(string, int)>`), `Shop.Cart.stop(42)` closes one, and
  `Shop.Cart.start(42)` opens one and gives
  `Result<server<Cart>, #already_started>`.
- `manual` before an entry: a server is opened only by `start`. Reaching a
  key that is not open then behaves like any server that is not running: a
  call fails, a cast is lost. `manual` needs a `_` field.
- `idle_timeout` after an entry (after `as`, in milliseconds) closes a
  key's server when it has received nothing for that long: no call, cast,
  message or timer of its own. Closing this way is no crash: the server
  does not start again and it does not count toward the restart limit;
  its `terminate` gets `#normal`.

  ```potion
  server Cart(user_id: int, items: list<string> = []) {
      export call add(state: Cart, item: string): (int, Cart) {
          return (List.length(state.items) + 1, {...state, items: [item, ...state.items]});
      }
  }

  supervisor App {
      Cart(user_id: _) idle_timeout 600_000;            // 10 minutes
      Cart(user_id: _) as Guests idle_timeout 60_000;
  }
  ```

  Without `manual`, a `server<Cart>` kept from before (`let c =
  App.Cart(42);`) goes on working: using it opens the server again (with
  `init`), and a call that reaches the server as it closes is sent once
  more. With `manual`, using it fails until `App.Cart.start(42)`.
  `idle_timeout` needs a `_` field. The idle timer has a message of its
  own, so a `#timeout` sent to the server is an ordinary message: its
  `receive` takes it (or it is logged and dropped), and it counts as
  activity like any other.
- A crashed server opens again with the same key, from its initial state,
  and a `server<Cart>` taken before still reaches it. Each key has its own
  restart limit, the supervisor's `max_restarts` in `max_seconds`: a key
  that keeps crashing closes alone, and the other keys and the supervisor
  go on (one without `manual` opens again when it is next used). One that
  was stopped stays closed until it is started or, without `manual`, used.
- Without `manual`, a `server<Cart>` kept from before a stop (or a close
  for being idle, or too many crashes) opens the server again when it is
  used: a call, a cast, or `send`. `send` and `send_after` go to the
  server running at that moment, and if its `init` fails,
  `Shop.Cart(42)` and `start` raise. A cast or message sent in the very
  moment a server closes for being idle can be lost, as with any server
  that ends; a call is not.
- Paths work as for other children, also inside copies:
  `App.PaymentsEu.Cart(42)`. A server opened per key cannot be passed to a
  sibling (`Gateway(cart: Cart)`): there is no single one.
- Keys never become atoms. A `server<Cart>` opened per key is the tuple
  `{via, 'Potion.keyed@', {Pool, Key, Node}}`, which `gen_server` takes as a name;
  see [interop](interop.md). From Erlang, `gen_server:call` on it opens a closed
  server too, but does not send a call again that met the server closing;
  Potion's calls go through `'Potion.keyed@':'call@'/3`, which does.

### Topics

A `Topic<K, M>` sends one message of type `M` to every process that joined
a key of type `K`, like Elixir's `Registry` with duplicate keys. It is a
supervisor's child:

```potion
server Board(chat: Topic<string, string>, seen: int = 0) {
    // Joins again each time it starts.
    function init(state: Board): Board {
        state.chat.join("lund", self());
        return state;
    }

    export call seen(state: Board): int {
        return state.seen;
    }

    receive(state: Board, message: string): Board {
        return {...state, seen: state.seen + 1};
    }
}

// `#rest_for_one`, topic first: a topic crash restarts the topic and its
// members once.
supervisor Site(strategy: #rest_for_one) {
    Topic<string, string>() as Chat;    // key type, message type
    Board(chat: Chat);
}

module News {
    export function demo(): (int, int) {
        Site.start();
        Site.Chat.publish("lund", "hello");
        Site.Chat.publish("oslo", "nobody hears this");
        return (List.length(Site.Chat.members("lund")), Site.Board.seen());
    }
}
```

- `join(key, pid)`, `leave(key, pid)`, `publish(key, message)` and
  `members(key)` (a `list<pid<M>>`). Types are checked: a process that
  cannot take `M` cannot join, and a message of another type cannot be
  published. A server joins as the process running now.
- The members live in an ETS table: `publish` reads it and sends from the
  calling process, so no single process handles every message, and a key
  without members takes no space. One sender's messages reach every member
  in the order they were sent; there is no order between senders. The
  sender gets its own message when it is a member.
- Joining twice with the same process is joining once. A member that ends
  leaves by itself (one already gone when it joins is taken out at once).
- If the topic's process ends, its members end too, as with `Registry`:
  servers under a supervisor start again and join again in `init`. Each
  of them counts as a restart: with `#one_for_one`, a topic with more
  members than `max_restarts` stops its supervisor when it crashes. List
  the topic first under `strategy: #rest_for_one`: then a topic crash
  restarts it and the children after it once. The compiler warns about a
  topic under `#one_for_one` (also the default) next to other children,
  and under `#rest_for_one` after other children.
- A member that ends, and `leave`, look only at the keys that member
  joined, however many members the other keys have.
- A topic is reached by its path like any child (`App.Chat`, or
  `App.Topic` without `as`; `App.Eu.Chat` in a named copy), can be passed
  to a sibling (`Board(chat: Chat)`) or stored as a `Topic<K, M>` value. It
  runs only under a supervisor. When it is not running, `members` gives
  `[]`, `publish` and `leave` do nothing, and `join` raises.
- Keys never become atoms, and no Elixir is needed.
- `Topic<string, string>(all_nodes: true) as Chat` publishes to the
  members of every connected node; see [Nodes](nodes.md#topics-on-all-nodes).

### Extern servers

An `extern server` is a library's process, such as a database pool, a web
server or OTP's `pg`, run as a supervisor's child or on its own, and
reached by the name it is registered under:

```potion
extern module pg {
    unchecked function start_link(scope: atom): Result<pid<void>, (#already_started, pid<void>)>;
    function join(scope: atom, group: string, member: pid<string>): #ok;
    unchecked function get_members(scope: atom, group: string): list<pid<string>>;
}

/// Groups of processes: a `pg` scope, which is a process registered under
/// the scope's name.
extern server Groups() {
    function start(state: Groups, name: atom): Result<pid<void>, (#already_started, pid<void>)> -> pg.start_link(name);

    export function join(groups: atom, group: string, member: pid<string>) {
        pg.join(groups, group, member);
    }

    export function members(groups: atom, group: string): list<pid<string>> -> pg.get_members(groups, group);
}

server Desk(groups: server<Groups>) {
    export call open(state: Desk, member: pid<string>): int {
        state.groups.join("open", member);
        return List.length(state.groups.members("open"));
    }
}

supervisor App {
    Groups();                 // pg's process is the child itself
    Groups() as Staff;
    Desk(groups: Groups);     // the `Groups` above, by its name
}

module Office {
    export function demo(): (int, int) receives string {
        App.start();
        App.Staff.join("all", self());
        const mine = Groups.start();     // linked to this process
        mine.join("me", self());
        return (App.Desk.open(self()), List.length(mine.members("me")));
    }
}
```

- **`start`** starts the library's process linked to the caller (the
  library's `start_link`) and gives `Ok(pid)` or an `Error`. It is private,
  takes the extern server and, for a library that takes one, the name to
  register the process under (pg's scope, Postgrex's `name:` option), and
  gives a `Result<pid<T>, E>`. When the library registers nothing, Potion
  registers the process under that name once it has started. A process
  the library registered under a name of its own cannot be reached by the
  path, so `start` stops it and fails with `{registered_as, Name}`: give
  the library `name`.
- **The fields are `start`'s arguments.** A supervisor's entry gives them
  (`Database(url: Env.require("DATABASE_URL"), pool_size: 10) as Db;`), and
  so does `Database.start(...)`; they are built again at each start, as a
  server's initial state is. A Postgrex pool's `start` would pass them to
  `Postgrex.start_link`, with `name: name`.
- **The other functions run in the caller.** An exported function takes
  first the name of the process, an `atom`, and `App.Staff.join(...)` or
  `mine.join(...)` gives it: Erlang sees
  `'Potion.Groups':join('Potion.App.Staff', ...)`. Library functions take
  that name where they take the process (pg, Postgrex and `gen_event` do).
  `Groups.join(...)`, with no running one, is an error; inside `Groups` the
  functions are plain functions.
- **A `server<Groups>` is the name**, and nothing else: it does not convert
  to a `pid`, and `send`, `monitor` and `link` do not take it, since the
  process belongs to the library. It can be passed around, kept in a struct
  field or given to a sibling (`Desk(groups: Groups)`), and it reaches the
  new process after a restart.
- **Under a supervisor**, the library's process is the child, registered
  under its path (`App.Staff` is `'Potion.App.Staff'`); when it ends, the
  supervisor starts it again under the same name. Its child spec has
  `shutdown => infinity`, so the library takes the time it needs to stop
  (a pool closes its connections). It is a `worker` with no modules: tools
  that walk a supervision tree ask each child marked `supervisor` for its
  own children, a question that crashes a `gen_server` such as `pg`.
- **On its own**, `Groups.start(...)` registers the process under
  `'Potion.Groups@'` (one at a time: a second start raises
  `{server_start_failed, 'Potion.Groups', {already_started, Pid}}`) and gives
  the name. It is linked to the caller, as fits a script or a test (each
  test runs in a process of its own). A process that traps exits (a
  supervisor, a pool, a `gen_event`) ends with the caller, even when the
  caller ends normally. One that does not (`pg`) ends only when the caller
  crashes or is stopped; after a normal end it keeps running, under its
  name.
- **Updates** (`potion start --watch`, `bin/<name> update`): a new entry
  starts and a removed one stops. A changed argument applies when the
  process starts again: Potion does not restart the library's process for
  it. A changed function applies at once.
- **A database** is an extern server that implements the lib's
  `SqlDatabase` (a database package gives one): its exported functions
  take the connection first as an `unknown`, and it gets `all<T>`,
  `one<T>`, `run` and `transaction` (see [Running
  queries](sql.md#running-queries)). An exported function may take its
  first argument as an `unknown` in any extern server.
- Not yet: entries opened per key (`_`), `partial` extern servers (their
  tests go in another declaration's test file or in `test/`), type
  parameters and interfaces other than `SqlDatabase`. A `migrate` block
  cannot call one.
- [examples/ExternServer.potion](../examples/ExternServer.potion) is a chat
  on `pg`.

## Provided values

Code often needs something the program decides on: a database, a store, a
clock. A parameter or field with the default `provided` takes it from the
program's `provide` block, so no call passes it along:

```potion
interface Store for S {
    function get(s: S, key: string): Option<string>;
}

server Memory(items: map<string, string> = {}): Store {
    export call get(s: Memory, key: string): Option<string> -> Map.get(s.items, key);
}

supervisor App {
    Memory();
}

provide {
    Store: App.Memory,
}

struct Account(user: string, store: Store = provided) {
    export function token(a: Account): Option<string> -> a.store.get(a.user);
}

module Shop {
    export function token(user: string): Option<string> -> Account(user).token();
    export function other(user: string, store: Store): Option<string> -> Account(user, store).token();
}
```

The compiler writes the value where it is left out. Nothing is looked up
while the program runs, and what nothing provides is a compile error at the
call that leaves it out.

- **One block.** `provide { ... }` stands at the top of a file, and a
  project has one. An entry is a type and an expression:
  `Store: App.Memory`. The expression may take provided values itself
  (`Store: SqlStore()` where `SqlStore` has `db: SqlDatabase = provided`),
  read `Env`, or choose with `c ? a : b`.
- **`provided` is a default** of a parameter (of a function with a body, not
  a `pure` one) or of a struct's or server's field, and nothing else. A
  value given by hand wins, by position or by name.
- **By type.** The type of the parameter is the type of the entry, written
  the same: an interface (`Store`), a struct (`Settings`), a server
  (`server<Users>: App.Users`), a topic, one with type arguments
  (`Repo<User>`), or a list of those (`list<Check>: [DiskCheck(),
  DbCheck()]`). Not an `int` or a `string`, which say too little: put it in
  a struct.
- **By name.** `SqlDatabase as Reports: App.ReportsDb` is a second one,
  taken with `db: SqlDatabase = provided Reports`.
- **With a constant of its own.** `clock: Clock = provided ?? SystemClock()`
  takes the program's, or this one if there is none.
- **Each time or once.** The value is built each time it is left out: a
  struct is cheap to build, and a server's entry is only its name.
  `Settings: once Main.load()` builds it at the first use and keeps it for
  the whole program (one on each node); two processes never build it at the
  same time, an error keeps nothing, and a live update (`potion start
  --watch`, `bin/<name> update`) builds it again.
- **Servers** are started by a supervisor, and the block gives their names.
  Starting one in the block (`Store: Memory.start()`) is an error, because
  each value left out would start another.
- Two entries for one type and name, a value of another type, and values that
  wait for each other are compile errors.
- **Packages** have a block too: see [In packages](#in-packages).
- A function with [annotations](#annotations) may have `= provided`
  parameters at its end: they are not part of the type the annotation asks
  for.

### Another value for a while

An entry marked `scoped` may be replaced by a `provide` statement in any
function, until the statement's block ends:

```potion
interface Tenant for T {
    function name(t: T): string;
}

struct Shop(id: string): Tenant {
    export function name(t: Shop): string -> t.id;
}

provide {
    Tenant: scoped Shop("nobody"),
}

module Orders {
    function title(id: int, tenant: Tenant = provided): string -> "order ${id} of ${tenant.name()}";

    export function show(shop: string, id: int): string {
        provide { Tenant: Shop(shop) }
        return title(id);           // "order 1 of lund"
    }
}
```

- It holds in this process and in the [tasks](#tasks) it starts, not in
  servers it calls or in other processes. An error that ends the block ends
  it too.
- The program's block has the value for everywhere else, so there always is
  one.
- A struct or server keeps the values of its fields, so a field cannot take a
  `scoped` one: it would hold on to the value from when it was built. Take it
  as a function's parameter. For the same reason a `once` entry cannot take
  one, and another entry that does is `scoped` itself.

### Marked `provide`

A struct can say itself that it is the one to use:

```potion
interface Check for C {
    function passes(c: C): bool;
}

interface Mail for M {
    function send(m: M, text: string): string;
}

provide struct DiskCheck(): Check {
    export function passes(c: DiskCheck): bool -> true;
}

provide struct ClockCheck(): Check {
    export function passes(c: ClockCheck): bool -> true;
}

server Outbox(): Mail {
    export call send(o: Outbox, text: string): string -> text;
}

supervisor App {
    provide Outbox();
}

module Health {
    export function passes(checks: list<Check> = provided): bool -> List.all(checks, c -> c.passes());
    export function warn(mail: Mail = provided): string -> mail.send("something is wrong");
}
```

- `provide struct DiskCheck(): Check` is the value for its own type and for
  the interfaces it implements. Each of its fields has a default (`= provided`
  too), as it is built without values.
- All the marked ones together are the `list<Check>`, in the order of their
  names. Where a single `Check` is wanted and two are marked, it is an error
  until the block says which.
- `provide Outbox();` in a supervisor does the same for that server: for its
  interfaces and `server<Outbox>`.
- An entry in the `provide` block wins over marks. A package's marks count
  as entries of its own block.

### In packages

A [package](#packages) may have a `provide` block as well, with the values its
own code takes and the defaults for others:

```potion
namespace Kargo;

interface Rates for R {
    function price(r: R, kg: int): int;
}

struct FlatRate(): Rates {
    export function price(r: FlatRate, kg: int): int -> kg * 10;
}

provide {
    Rates: FlatRate(),
}

module Shipping {
    export function cost(kg: int, rates: Rates = provided): int -> rates.price(kg);
    export function box(): int -> cost(5);
}
```

A value that is left out is the first of these that there is:

1. what the program provides, in all code, also that of its packages;
2. what the package provides whose code leaves it out;
3. what the package provides that declares the parameter or field.

- So a program without a `Rates` gets `FlatRate`, and one with `Rates:
  Express()` changes `box()` too. A package `shop` with `Rates: Express()` in
  its block changes the `Shipping.cost(5)` in its own code, and not what
  `box()` takes inside `kargo`: two packages never change each other's calls.
- Leave out of the block what each program has to decide, such as its
  database: then it is a compile error in a program that does not provide it.
  A package takes such a value as a parameter and passes it on.
- A project with a `[package]` section is a package also where it is compiled
  itself: its block is for its own calls. Its `test/` folder's block is for
  all code, as a program's.
- A package's `scoped` and `once` values are its own. A `provide` statement in
  it replaces what its own code takes; when the program provides that type,
  its entry has to be `scoped`, and then the statement is for all code.
- Only the program's supervisors run in a Potion program, so an entry that
  names a server of the package's own supervisor (`Store: App.Memory`) does
  not count there: the program provides that one.
- In a package on Hex the block is a module of the package
  (`'Potion.Kargo.Provide@'`), so Erlang and Elixir projects may leave the
  values out too.

[examples/geo_tools](../examples/geo_tools) provides a `Unit`, and
[examples/geo_app](../examples/geo_app) another one.

### In tests

In a test, `provide` may replace any entry, scoped or not, in every process,
until its block ends:

```potion
// file: provided/Mails.potion
interface Mailer for M {
    function send(m: M, to: string): string;
}

struct Smtp(host: string): Mailer {
    export function send(m: Smtp, to: string): string -> "${m.host}: ${to}";
}

provide {
    Mailer: Smtp("mail.example.com"),
}

module Mails {
    export function welcome(name: string, mailer: Mailer = provided): string -> mailer.send(name);
}
```

```potion
// file: provided/Mails.test.potion
partial module Mails {
    test "welcomes" {
        provide { Mailer: Smtp("fake") }
        assert welcome("ada") == "fake: ada";
    }
}
```

- The entry must be there: in the program's block, among the marks, or in
  a second `provide { ... }` block in the project's `test/` folder, whose
  entries win over the program's in all its tests.
- Here a server may be started: `provide { Store: Memory.start() }`.

[examples/Provide.potion](../examples/Provide.potion) has all of these but the
tests.

## Migrating state

A running server keeps its state when it gets new code (`potion start
--watch`, `bin/<name> update`). When the state of a version differs from the
one before, a `migrate` block in the server (or in a struct, for its values
inside a state) says how one becomes the other:

```potion
// 0.1 kept the total in cents: Wallet(cents: int, owner: string).
server Wallet(euros: float = 0.0, owner: string = "guest", note: string = "") {
    migrate 0.1 to 0.2 {
        upgrade euros(cents: int): float {
            return cents / 100.0;
        }
        downgrade cents(euros: float): int {
            return Float.round(euros * 100.0);
        }
    }

    export call euros(wallet: Wallet): float {
        return wallet.euros;
    }
}
```

- `migrate A to B`: the versions are potion.toml's `version`s, read as
  versions, not numbers: `0.10` is newer than `0.9`, `0.1` is `0.1.0`, and
  `0.2.1` and `1.0.0-rc.1` are versions too. `migrate` and `to` are words
  only here.
- `upgrade f(...)`: `f` is a field of version `B`, made from the fields of
  version `A` taken as parameters (names and types as they were). The
  return type is the field's type. `downgrade` goes back: a field of `A`
  from the fields of `B`. It is optional.
- Fields a block does not name follow the automatic rules, and so does a
  server without blocks: a field with the same name and type is kept, a new
  field gets its default (`note` above), a removed field is dropped
  (`cents`). A field whose type changed without an `upgrade`, a new field
  without a default (a `provided` one that nothing provides has none), or a
  function value in the state needs a restart of the server, which starts
  from its initial state.
- An `upgrade` with no parameters gives a new field's value. A later
  block's parameters are the fields of the state before it, those made by
  earlier blocks included: when 0.2 added `owner: atom` and 0.3 made it a
  string, `upgrade owner(): atom { return #guest; }` in `0.1 to 0.2` gives
  a 0.1 state the `owner` that `0.2 to 0.3`'s `upgrade owner(owner: atom)`
  takes. A parameter that the running state has no field for (none of the
  blocks before made it) needs a restart.
- Blocks chain: `0.1 to 0.2` and `0.2 to 0.3` take a 0.1 state to 0.3. A
  direct block (`0.1 to 0.3`, even an empty one) wins over a chain. A
  version without a block did not change the state: blocks `0.1 to 0.2`
  and `0.5 to 0.6` take 0.3 to 0.6 with the second one.
- A version older than the oldest block cannot be converted (a restart).
  Neither can going back past a block that has an `upgrade` and no
  `downgrade`.
- A block ends at a version the project has reached: `migrate 0.2 to 0.3`
  with `version = "0.2.0"` is an error. Each pair of versions has one
  block.
- A block only computes the new values. It runs on copies of the states
  first, to try the update (`bin/<name> update --check` too), and again when
  the update is made, while the servers are suspended. So neither the block
  nor any function it reaches, in the program, a package or the lib, may:
  - send or wait for a message, call or start a server, or use `spawn`,
    `sleep`, timers, topics, tasks or a database,
  - print, log, use files, sockets or commands,
  - read what may differ where the update is tried: `Env.get`,
    `Application.get`, `Node.self`, a file. (`DateTime.now` is fine.)

  It is a compile error that says the way there: "cannot call
  `Money.convert`, which calls `Log.info`". A call through an interface
  counts as one of each struct that implements it.
- What an `extern` function does, the compiler cannot see: a block reaches
  only those marked [`@no_side_effects`](interop.md#functions-without-side-effects).
  (Rust functions are `pure` and need no mark.)
- Struct values in the state (in its fields, lists, maps and tuples) are
  converted by their struct's own blocks.

The [upgrade example](../examples/upgrade) has a server with two blocks and
a struct with one. The server is `partial`: its blocks are in a part of
their own, `cart.migrate.potion`, next to `cart.potion`.

## Partial declarations

A `module`, `struct` or `server` can be split over several files with
`partial`. The compiler merges the parts into one declaration (one BEAM
module, one native library): callers see no difference.

```potion
// file: partial/User.potion
// The main part, in the main file: the fields.
partial struct User(name: string, age: int) {
    export function birthday(user: User): User {
        return {...user, age: user.age + 1};
    }

    function years(user: User): string {
        return Int.to_string(user.age);
    }
}
```

```potion
// file: partial/User.text.potion
// Another part: no parentheses, only functions.
partial struct User {
    export function label(user: User): string {
        return "${user.name} (${years(user)})";
    }
}
```

- The parts are in one folder: one in the main file `User.potion`, every
  other one in `User.<part>.potion` next to it (one word after the dot).
  `User` is the main file's name, not the declaration's: `shop.potion` may
  hold `partial struct User`, continued in `shop.text.potion`. A part in
  any other file is an error that names the file it belongs in.
- Every part says `partial` (first: `partial pure module`), with the same
  kind and the same `namespace`. A file has at most one part of a
  declaration, and may hold other declarations too.
- For a `struct` or `server`, only the part in the main file has the
  parentheses with the fields (`()` for a server without state) and the
  type parameters (`Page<T>`). The parts of a `module` are all alike;
  `partial pure module` makes only that part's functions pure.
- A server's `call`s and `cast`s can be in any part; `init`, `receive` and
  `terminate` are in one part each.
- `migrate` blocks can be in any part; a pair of versions has one block in
  all parts.
- The declaration's private functions, constants, `type`s and structs are
  visible in every part. A function is defined once in all parts (one of
  [the same name](#functions-of-one-name) with other arguments may be in
  another part): the error shows both places.
- `use` lines and `extern` blocks count only for their own file.
- A `partial` declaration with only its main part is a warning (a part
  under a misspelled name would otherwise go unnoticed). A part in
  `User.text.potion` with no matching part in `User.potion` is an error.
- Errors, warnings and crash reports name the file of the part.
- A `supervisor` cannot be partial; an unnamed child supervisor
  (`Payments();`) holds some of its children without adding to paths. A
  struct declared inside a module cannot be partial either (its module can
  be). A lib module cannot be extended: `partial module List` replaces the
  lib's `List`, as `module List` does.

Outside a project, a module found as `User.potion` brings its
`User.*.potion` files along, and a part file given on the command line
starts from its main file. The [partial example](../examples/partial) has
a partial struct and a partial server.

## Tests

```potion
// file: testing/Fees.potion
module Fees {
    function fee(amount: int): int {
        return amount / 100 + 1;
    }

    export function withdraw(balance: int, amount: int): int {
        if (amount < 0) {
            raise "amount can't be negative";
        }
        return balance - amount - fee(amount);
    }
}
```

```potion
// file: testing/Fees.test.potion
partial module Fees {
    test "takes the fee too" {
        assert fee(300) == 4;                 // a private function of Fees
        assert withdraw(1000, 300) == 696;
    }

    test "refuses a negative amount" {
        assert const Error(f) = try withdraw(100, -5);
        assert f.text() == "amount can't be negative";
    }
}
```

- **Test files.** A file's tests go in its test file, `Fees.test.potion`
  next to `Fees.potion`: `partial module Fees { ... }` (`partial struct`,
  `partial server`, without parentheses), with the same namespace. The
  main declaration need not say `partial`; a test part with no matching
  declaration is an error. For a `pure module`, the test part is a plain
  `partial module`: tests are ordinary code.
- All of the declaration is visible in its test part, private functions
  included. The test part holds only `test` blocks and private functions
  (`use` lines and `extern` blocks are fine); those functions are for the
  tests: the other parts cannot call them. A test part does not count for
  the warning about a `partial` declaration with only its main part.
- **`test/` folder.** Tests of several modules go in a project's `test/`
  folder, next to `potion.toml`: `test/checkout.test.potion` holds a plain
  `module CheckoutTest` of tests and private functions. The other
  `.potion` files there are helpers the tests can call; code in the
  source directories cannot use them.
- `test` blocks are only in test files (elsewhere an error names the file
  they go in). `test "name" { ... }` has the body of a void function;
  `test "name" receives Msg { ... }` takes messages, as a `receives`
  function does. Two tests of one name in a declaration are an error.
  `test` and `assert` are contextual words: they stay usable as names.
- **`assert value;`** takes a bool. For a comparison (`==`, `!=`, `<`,
  `<=`, `>`, `>=`) a failure shows both sides, each computed once.
- **`assert const pattern = value;`** (or `assert let`) fails when the
  pattern does not match, and shows the value; the names it binds live on
  after it. A `let` that is never reassigned gets the usual warning, and a
  pattern that always matches is an error, as in `if (const ...)`.
- `assert` works anywhere in test files and in the `test/` folder, helper
  functions included, but not in pure functions; elsewhere it is an error.
  `try` does not catch a failed `assert`: to expect an error, take it
  apart from `try`, as above. An `assert` that fails in another process
  fails the test when that process is linked to it (`spawn_link`) or its
  result awaited (`Task.await`); in a plain `spawn` it ends only that
  process.
- Each test runs in a process of its own, one after another. The servers
  and supervisors it starts are linked to it and stop when it ends, before
  the next test starts (their names are fixed). A failed `assert`, an
  error, the crash of a linked process or 60 seconds fail the test; the
  others still run. A project's `[application]` is not started: a test
  starts what it needs (`App.start();`).
- `potion build`, `start` and `release` leave the test files and `test/`
  out, unread (an error in them does not stop a build), and a private
  function only tests call gets no warning and is left out of the output.
  `potion check` and editors check them; `potion test` builds and runs
  them (see [the command line](cli.md#tests)).

The [testing example](../examples/testing) has test files of a module and
a server, and a `test/` folder.

## Documentation comments

```potion
/// Areas of plane figures, from their sizes.
///
/// Every function gives the area in the unit of the sizes, squared.
module Area {
    /// The area of a square with sides of `side`: `square(4)` is `16`.
    export function square(side: int): int {
        return side * side;
    }

    /// A size: `(width, height)`.
    export type Size = (float, float);

    /// Not on the pages (not exported), but in the editor's hover.
    function half(x: float): float {
        return x / 2.0;
    }

    export function of_size(size: Size): float {
        const (w, h) = size;
        return half(w * h) * 2.0;
    }
}
```

- `///` lines right above a module, struct, server, supervisor,
  interface, function, `call`, `cast`, `type`, `pattern` or constant are its
  documentation, in Markdown. `//` lines are never documentation.
- A function written as clauses has it above the first line (the
  signature). The parts of a `partial` declaration may each have some
  above their own line: the texts are joined, the main file's first.
- `///` above anything else (a statement, a field, an `extern` block, the
  end of the file) is a warning.
- `potion doc` writes HTML pages of the exported declarations: their
  signatures (constants with their values), and their documentation if they have some (see
  [the command line](cli.md#documentation)). The documentation of a
  function that is not exported shows only in the editor.

```potion
module Notes {
    export function f(): int {
        /// one
        // warning: `///` documents the module, struct, server, supervisor, interface, function, `type`, `pattern` or constant right below it, and there is none here
        return 1;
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

## Types of other modules

```potion
// file: Shop.potion
namespace Store;

module Shop {
    export type Price = (#eur, float) | (#usd, float);
    export type Tagged<T> = (string, T);

    export function cheap(): Price {
        return (#eur, 1.5);
    }
}
```

```potion
// file: Till.potion
use Store;

module Till {
    type Line = Shop.Tagged<Shop.Price>;

    export function line(): Line {
        return ("tea", Shop.cheap());
    }
}
```

- `export type` lets other modules name a type: `Shop.Price`,
  `Shop.Tagged<int>`. The module part follows the rules of calls
  (`namespace`, `use`, full names such as `Store.Shop.Price`). A type
  without `export` is private to its module.
- Types are structural: `Shop.Price` is just a name for
  `(#eur, float) | (#usd, float)`, so a value of that type needs no
  conversion, and an exported function may use a private type in its
  signature (callers see the full type).

## The lib

The [`lib/`](../lib) folder holds Potion modules that are built into the
compiler and available to every program, with nothing to declare or import:

- their exported types are used by their bare names (`Result`, `Option`,
  from `lib/Core.potion`), or with the module name (`Core.Option<int>`);
  only `Json.Check<T>` always has its module's name;
- their exported functions are called with the module name, like any other
  module's: `List.first(xs)`.

```potion
module LibTour {
    export function tour(): (Option<int>, int, list<atom>, list<string>, Option<int>) {
        const prices = {tea: 3, coffee: 5};
        const words = String.split("a,b,c", ",");
        return (List.first([4, 5]), Map.get_or(prices, #cake, 0), Map.keys(prices),
            List.reverse(words), Int.parse("42"));
    }
}
```

| Module | Functions |
|---|---|
| `List` | `first(xs)`, `last(xs)`, `nth(xs, i)`: `Option<T>`; `length(xs)`, `reverse(xs)`, `contains(xs, x)`; `map(xs, f)`, `filter(xs, keep)`, `reduce(xs, start, f)`, `each(xs, f)`, `any(xs, test)`, `all(xs, test)`, `find(xs, test)`: `Option<T>`; `sort(xs)`, `sort_by(xs, key)`, `zip(xs, ys)`, `sort_with(xs, compare)`, `flat_map(xs, f)`, `take(xs, n)`, `drop(xs, n)`, `take_while(xs, test)`, `drop_while(xs, test)`, `unique(xs)`; `partition(xs, test)`: `(list<T>, list<T>)`; `chunk(xs, n)`: `list<list<T>>`; `with_index(xs)`: `list<(T, int)>`; `find_index(xs, test)`: `Option<int>`; `count(xs, test)`, `sum(xs)`; `group_by(xs, key)`: `map<K, list<T>>`; `frequencies(xs)`: `map<T, int>`; `min(xs)`, `max(xs)`, `min_by(xs, key)`, `max_by(xs, key)`: `Option<T>` |
| `Map` | `get(m, k)`: `Option<V>`; `get_or(m, k, default)`, `keys(m)`, `values(m)`, `remove(m, k)`, `size(m)`, `has_key(m, k)`, `map(m, f)`, `filter(m, keep)`, `merge(a, b)`, `merge_with(a, b, f)`, `take(m, keys)`, `drop(m, keys)` |
| `Set` | struct `Set<T>`, each value once: `Set.from(xs)`; `s.add(x)`, `s.remove(x)`, `s.contains(x)`, `s.size()`, `s.to_list()`, `s.union(other)`, `s.intersection(other)`, `s.difference(other)`, `s.is_subset(other)` (see [sets](#sets)) |
| `String` | `length(s)`, `upper(s)`, `lower(s)`, `trim(s)`, `trim_start(s)`, `trim_end(s)`, `capitalize(s)`; `split(s, sep)`, `join(parts, sep)`; `split_once(s, sep)`: `Option<(string, string)>`; `contains(s, part)`, `starts_with(s, prefix)`, `ends_with(s, suffix)`: `bool`; `replace(s, part, with)`, `slice(s, start, length)`, `pad_start(s, width, fill = " ")`, `pad_end(s, width, fill = " ")`, `repeat(s, n)`; `characters(s)`: `list<string>`; `to_bytes(s)`, `to_charlist(s)` and `from_charlist(characters)` for [Erlang's own strings](interop.md#erlangs-strings) |
| `Bytes` | `size(b)`, `slice(b, start, length)`, `concat(parts)`, `to_hex(b)`, `from_hex(s)`: `Option<bytes>`; `to_string(b)`: `Option<string>`; `to_string_lossy(b)`: `string` |
| `Atom` | `to_string(a)`, `to_atom(text)`, `to_existing_atom(text)`: `Option<atom>` |
| `Int` | `to_string(n, base: 10)`, `parse(s, base: 10)`: `Option<int>` (bases 2 to 36); `abs(n)`, `min(a, b)`, `max(a, b)` |
| `Float` | `to_string(x)`, `parse(s)`: `Option<float>`; `abs(x)`, `min(a, b)`, `max(a, b)`; `round(x)`, `floor(x)`, `ceil(x)`: `int` |
| `Math` | `PI`, `sqrt(x)`, `pow(x, y)`, `exp(x)`, `log(x)`, `log2(x)`, `log10(x)`, `sin(x)`, `cos(x)`, `tan(x)`, `asin(x)`, `acos(x)`, `atan(x)`, `atan2(y, x)`: `float` |
| `Decimal` | exact decimal numbers: `(Decimal) "19.90"` or `Decimal.of("19.90")`, `(Decimal) 0.5`; `(float) price`; `Decimal.parse(text)`: `Option<Decimal>`; `Decimal.sum(xs)`; `a.add(b)`, `a.subtract(b)`, `a.multiply(b)`, `a.remainder(b)`, `a.divide(b, digits)`, `a.round(digits = 0)`, `a.negate()`, `a.compare(b)`, `a.to_string()`, `a.format(digits)` (see [decimal numbers](#decimal-numbers)) |
| `Application` | `get<T>(app, key)`: `Option<T>`, a setting of an OTP application (see [settings](projects.md#settings-of-applications)); `priv(app, path)`, the path of a file in its `priv` folder (see [files](projects.md#files-that-go-with-the-program)) |
| `Env` | `get(name)`: `Option<string>`; `require(name)`: `string` (see [environment variables](projects.md#environment-variables)) |
| `File` | `read(path)`: `Result<string, FileError>`; `read_bytes(path)`: `Result<bytes, FileError>`; `write(path, text)`, `write_bytes(path, data)`, `append(path, text)`, `append_bytes(path, data)`, `delete(path)`, `make_dir(path)`, `copy(from, to)`, `rename(from, to)`: `Result<void, FileError>`; `exists(path)`, `is_directory(path)`: `bool`; `list(path)`: `Result<list<string>, FileError>`; `lines(path)`: `Result<stream<string>, FileError>`, `chunks(path, size)`: `Result<stream<bytes>, FileError>`, `write_lines(path, lines)`, `write_chunks(path, parts)`: `Result<void, FileError>` (see [files](#files-and-paths)) |
| `Folder` | `temporary()`: `Result<string, FileError>`, a new folder of the program's own; `delete(path)`: `Result<void, FileError>`, with everything in it (see [files](#files-and-paths)) |
| `Command` | `run(program, args = [], input: "", dir: ".", env: {}, timeout: 60_000, max_output: 10_000_000)`: `Result<Command.Done, CommandError>`, another program, run to its end (see [other programs](#other-programs)) |
| `Tcp` | `connect(host, port, timeout: 5000)`: `Result<Tcp.Socket, SocketError>`; `listen(port, host: "0.0.0.0")`: `Result<Tcp.Listener, SocketError>`; the server `Tcp.Server(listen, handle, max_connections: 10_000)`; `error_of(reason)`: `SocketError` (see [sockets](#sockets)) |
| `Inet` | `parse(text)`: `Option<IpAddress>`, `to_string(address)`, `family(address)`: `#inet \| #inet6`; `port(handle)`: `Option<int>`, `set_options(handle, options)`: `Result<void, SocketError>` (see [sockets](#sockets)) |
| `Unix` | the same over a socket file: `connect(path, timeout: 5000)`, `listen(path)` |
| `Udp` | `open(port = 0, host: "0.0.0.0")`: `Result<Udp.Socket, SocketError>`; `s.send(host, port, data)`, `s.receive(timeout: #infinity)`: `Result<Udp.Packet, SocketError>`, `s.port()`, `s.close()` |
| `Fn` | `with(f, ...)`: written on the function itself, `f.with(...)` (see [`with`](#with)) |
| `IO` | `print(text)`, `println(text)`, `print_error(text)`: `void`; `read_line(prompt = "")`: `Option<string>`; `inspect(value, label = "")`: prints any value and gives it back |
| `Allow` | annotations that silence a warning: `@Allow.prefer_const` (see [warnings](#warnings)) |
| `Operator` | annotations that make a struct's function an operator: `@Operator.add`, `@Operator.multiply(commutative: true)`, `@Operator.compare`, ... (see [operators of structs](#operators-of-structs)), or a cast: `@Operator.cast(implicit: true)` (see [casts of structs](#casts-of-structs)); `compare` functions give an `Ordering`, `#less \| #equal \| #greater` |
| `Path` | `join(a, b)`, `name(p)`, `extension(p)`, `parent(p)`, `absolute(p, from = ".")` |
| `Process` | `pid(server)`: `Option<tagged<#pid>>`, the pid that runs a server now, for Erlang functions that want one, such as `process_info`; `stop(process)`: `void`, ends a process and those linked to it |
| `URI` | `encode(text)`, `decode(text)`: `Option<string>` (`%20`), `encode_query(pairs)`, `decode_query(query)`: `Option<list<(string, string)>>` (`q=tea&page=2`) |
| `MIME` | `from_path(path)`: the type of a file by its name (`"image/png"`) |
| `Date` | struct `Date(year, month, day)`; `Date.new(y, m, d)`, `Date.parse(text)`: `Option<Date>`; `Date.today()`; `d.to_string()`, `d.add_days(n)`, `d.diff_days(other)`, `d.day_of_week()`, `d.compare(other)`, `d.is_after(other)`, `d.is_before(other)` (see [dates and times](#dates-and-times)) |
| `DateTime` | struct `DateTime(unix_ms)`; `DateTime.now()`; `DateTime.parse(text)`, `DateTime.from(date, hour, minute, second)`: `Option<DateTime>`; `t.to_string()`, `t.to_string_at(offset)`, `t.add(duration)`, `t.subtract(duration)`, `t.compare(other)`, `t.diff_ms(other)`, `t.is_after(other)`, `t.is_before(other)`, `t.date()`, `t.date_at(offset)`, `t.local_offset()` |
| `Clock` | `now_ms()`: `int`, milliseconds on a clock that never goes back, to measure how long something takes (`Clock.now_ms() - start`) |
| `Duration` | struct `Duration(days = 0, hours = 0, minutes = 0, seconds = 0, ms = 0)`; `d.to_ms()` |
| `Json` | `Json.decode<T>(text)`: `Result<T, string>`; `Json.encode(value)`: `string`; `Json.decode_texts<T>(fields)`: a struct from texts by name, as a form sends them; the type `Json` (see [JSON](#json)) |
| `Task` | work in another process: `start(work)`, `await(t)`, `await_within(t, ms)`, `done_within(t, ms)`, `stop(t)`, `map(xs, f)`, `map_limit(xs, limit, f)` (see [tasks](#tasks)) |
| `Stream` | lazy streams: `from(xs)`, `range(from, to)`, `iterate(start, next)`, `unfold(start, step)`, `resource(open, next, close)`; `map`, `filter`, `take`, `drop`, `take_while`, `drop_while`, `flat_map`, `zip`, `chunk`; `to_list`, `reduce`, `each`, `first`, `find` (see [streams](#streams)) |
| `Regex` | `matches(text, re)`: `bool`; `find(text, re)`: `Option<string>`; `find_all(text, re)`: `list<string>`; `replace(text, re, with)`, `split(text, re)`; `captures(text, re)`: `Option<list<string>>`; `parse(pattern, flags = "")`: `Option<regex>` (see [regular expressions](#regular-expressions)) |
| `Html` | `to_string(html)`: `string`, an `html"..."` value's text; `raw(text)`: `Html`, text that is HTML already, not escaped; the interface `Html.Renderable` (see [HTML](html.md)) |
| `Log` | `debug(text, fields = {})`, `info(...)`, `warning(...)`, `error(...)`, `context(fields)`: `void` (see [the log](#the-log)) |
| `Markdown` | `to_html(text)`: `Html` (see [Markdown](#markdown)) |
| `Sql` | `text(query)`: `string`, a `sql"..."` query's text for Postgres, its parameters numbered (see [SQL queries](sql.md)) |
| `Keyword` | on a [keyword list](#keyword-lists), with an atom literal key: `get(options, #key)`: `Option<V>`; `get_all(options, #key)`: `list<V>`; `has(options, #key)`: `bool` |
| `Option` | `unwrap_or(o, default)` (as a function value; otherwise `o ?? default`), `map(o, f)` |
| `Result` | `map(r, f)`, `map_error(r, f)`, `unwrap_or(r, default)` |

- Functions that may find no value return an `Option` instead of raising.
- `List.nth` counts from 0; a negative or too large index gives `#none`.
- `List.reduce(xs, start, f)` calls `f(acc, x)` for each element from the
  first: `List.reduce([1, 2, 3], 0, (sum, x) -> sum + x)` is `6`.
- The data comes first in every function, so they chain with `|>`:
  `words |> List.sort_by(String.length) |> List.take(3)`.
- `List.sort` and `List.sort_by` use the BEAM's term order and are stable
  (equal elements, or elements with equal keys, keep their order). That
  order knows nothing of a struct's own `compare`: `List.sort_with(prices,
  Decimal.compare)` sorts with any function that gives an `Ordering`, and
  is stable too.
  `List.min` and `List.max` use the same order and give `#none` for an
  empty list; of equal elements (`1` and `1.0`) they give the first, and so
  do `List.min_by` and `List.max_by` of elements with equal keys.
- `List.sum` adds up a list of `int`, `int64` or `float` (`<T: number>`):
  an empty list gives `0`, or `0.0` for a `list<float>`, and an `int64` sum
  outside 64 bits raises `int_overflow`.
  `List.zip` stops at the end of the shorter list. `take` and `drop` with
  `n` past the end give the whole list or `[]`; with `n` of 0 or less,
  `[]` or the whole list. `List.unique` keeps the first of equal elements.
- `List.group_by(words, String.length)` gives `{3: ["tea", "rum"], 4:
  ["cake"]}`: the elements by their key, in order. `List.partition(xs,
  test)` gives those that pass and those that do not, and
  `List.chunk(xs, n)` lists of `n` elements, the last maybe shorter (`n`
  below 1 raises `badarg`).
- `Map.merge(a, b)` is `{...a, ...b}` as a function, for a pipe: where both
  have a key, `b`'s value wins. `Map.merge_with(a, b, f)` takes `f(x, y)` of
  the two values. `Map.take` and `Map.drop` keep or leave out the keys of a
  list; one that the map does not have does nothing.
- `Map.map(m, f)` calls `f` with each value and keeps the keys;
  `Map.filter(m, keep)` calls `keep(key, value)`.
- `Result.map` and `Option.map` change the value and keep an error or
  `#none`; `Result.map_error` changes the error.
- `Map.keys` is sorted (Erlang's term order), and `Map.values` follows it.
- `String.length` counts characters as people see them (grapheme
  clusters), not bytes; `upper`, `lower` and `trim` know Unicode.
  `split` and `contains` find their separator byte by byte (`"\n"` also
  splits `"\r\n"`).
  `split` keeps empty parts (`split("a,,b", ",")` is `["a", "", "b"]`), and
  an empty separator gives `[s]`. `split_once("a=b=c", "=")` is
  `Ok(("a", "b=c"))`, and `#none` without the separator.
- `starts_with`, `ends_with` and `replace` compare bytes too; `replace`
  changes every `part` (`Regex.replace` takes a pattern). `slice`,
  `pad_start`, `pad_end` and `characters` count characters as `length`
  does: `slice("potion", 1, 3)` is `"oti"`, and what is past the end is
  left out. Text longer than `width` is not cut by `pad_start` and
  `pad_end`.
- `Int.parse` takes an optional `+` or `-` and digits, nothing else (no
  spaces, no `"12abc"`). `Float.parse` takes `"1.5"`, `"-2.0e3"`, or an
  integer such as `"3"` (giving `3.0`), and nothing else.
- `Atom.to_atom` makes the atom when there is none yet. Atoms are never
  freed, and the BEAM stops when there are too many (about a million by
  default), so text from outside (users, requests, files) goes through
  `Atom.to_existing_atom`, which makes no atom and gives `#none` when the
  program has no such atom. Text of more than 255 characters raises in
  `to_atom` and gives `#none` in `to_existing_atom`. Pure functions cannot
  call them.
- `Float.to_string` writes the shortest text that reads back as the same
  float: `"0.1"`, `"1.0e10"`.
- `Float.round` rounds halves away from zero (`2.5` is `3`, `-2.5` is
  `-3`); `floor` and `ceil` round down and up (`floor(-2.5)` is `-3`). All
  three give an `int`, however large.
- `IO.print` writes text to the standard output as it is, and `IO.println`
  ends the line after it; `IO.print_error` does the same on the standard
  error output. They take a `string`; another value goes into one
  first: `IO.println("${count} cups")`. Pure functions cannot call them.
  The text goes out as UTF-8 whatever the locale: `potion run`, `potion
  start`, `potion test`, `potion repl` and releases start the BEAM with
  `-kernel standard_io_encoding unicode` (with a C locale the BEAM alone
  would write `ç` as one latin1 byte and `☕` as `\x{2615}`).
- `IO.read_line("> ")` prints its text and waits for a line of the standard
  input: `Ok(line)` without the line's end, `#none` when there is no more.
  `while (const Ok(line) = IO.read_line()) { ... }` reads them all.
- `IO.inspect(value)` prints a value of any type as Potion writes it, and
  gives it back, so it fits in a pipe: `xs |> List.sort() |>
  IO.inspect("sorted") |> List.first()` prints `sorted: [1, 2, 3]`. A
  struct is `User(name: "Ada")`, and a `Failure` of `try` leaves its stack
  trace out: `Failure(class: #error, reason: #badarith, stack: ...)`. Types are not there when a program runs, so
  `Ok(1)` is `(#ok, 1)`, and `bytes` that hold text are shown as a string.
- `Math` computes as Erlang's `math` does (angles in radians), and a result
  that is not a finite number raises `badarith`: `Math.sqrt(-1.0)`,
  `Math.log(0.0)`, `Math.exp(1000.0)`, `Math.asin(2.0)`. `atan2(y, x)` takes
  `y` first. A program's own module `Math` replaces the lib's, as for every
  lib module, and so does a `System.Math` that `use System;` brings in (see
  [namespaces](#namespaces-and-use)).
- `String.to_bytes` gives the text's UTF-8 bytes (no copy);
  `Bytes.to_string` gives them back as text, or `#none` when they are not
  valid UTF-8, and `Bytes.to_string_lossy` puts a `�` for each byte that is
  not. `Bytes.slice` counts from 0 and leaves out what is past the
  end. `Bytes.to_hex` writes lowercase; `Bytes.from_hex` reads either case
  and gives `#none` for an odd number of digits or another character.

### Sets

`Set<T>` holds each of its values once:

```potion
module Tags {
    export function news(old: list<string>, new: list<string>): list<string> {
        const seen = Set.from(old);
        return Set.from(new).difference(seen).to_list();
    }

    export function all(posts: list<list<string>>): Set<string> {
        let tags = Set.from<string>([]);
        for (const post in posts) {
            tags = tags.union(Set.from(post));
        }
        return tags;
    }
}
```

- A set has no literal: `Set.from(["tea", "coffee"])` makes one of a list.
  An empty one needs its type, `Set.from<string>([])`.
- It is a struct, so every change gives a new set, and `==` is true for two
  sets with the same values.
- A `for` and a comprehension go over the values. They come in the order of
  `to_list`, which is `List.sort`'s. `s.iterate()` is a stream of them.
- A set has no JSON form: send `s.to_list()`.

### Files and paths

```potion
module Notes {
    export function add(dir: string, note: string): Result<int, FileError> {
        File.make_dir(dir)?;                              // with the folders above it
        const path = Path.join(dir, "notes.txt");
        File.append(path, "${note}\n")?;                 // made if missing
        const text = File.read(path)?;
        return Ok(List.length(String.split(text, "\n")) - 1);
    }

    export function backup(path: string): Result<void, FileError> {
        if (!File.exists(path)) {
            return Error(#not_found);
        }
        return File.copy(path, "${path}.bak");
    }
}
```

- `File` reads and writes whole files, or [parts of them as
  streams](#files-as-streams); paths are strings, absolute or
  relative to the folder the program runs in. Failures are values of the
  exported type `FileError`, used by its bare name: `#not_found`,
  `#no_access`, `#exists`, `#not_text` (`File.read` of bytes that are not
  UTF-8), `#is_directory`, `#not_directory`, `#no_space`, or `(#other,
  reason)` with Erlang's reason (`"eloop"`).
- `write` and `write_bytes` replace the whole file and make no missing
  folders; `append` and `append_bytes` add at the end and make a missing file. `make_dir`
  makes the folders above too, and is `Ok()` when the folder is there
  already (`#exists` when a file is). `delete` deletes files only
  (`#is_directory` for a folder), `Folder.delete` a folder with everything
  in it. `copy`
  replaces `to`; `rename` moves files and folders.
- `Folder.temporary()` makes a new empty folder in `TMPDIR` or `/tmp` that
  only the program's own user can open. It stays until it is deleted:
  `defer Folder.delete(folder);`.
- `exists` is true for files and folders, `is_directory` for folders. `list` gives the names in a
  folder (not their paths), sorted.
- File names may have any letters and spaces: they are UTF-8 strings,
  in paths and in what `list` gives.
- `Path` only works on the strings, with `/`: `join("docs", "a.txt")` is
  `"docs/a.txt"` (a second path starting with `/` wins), `name` is the
  last part, `extension` is `".txt"` (`""` when there is none, also for
  `".bashrc"`; for `"a.tar.gz"` it is `".gz"`), and `parent` is the folder
  part (`"."` for a bare name). `absolute("a.txt", "/srv")` is
  `"/srv/a.txt"`; without a folder it starts from the one the program runs
  in.
- Pure functions cannot use `File` or `Path`.

#### Files as streams

```potion
module Logs {
    export function first_error(path: string): Result<Option<string>, FileError> {
        const lines = File.lines(path)?;
        for (const line in lines) {
            if (String.contains(line, "ERROR")) {
                return Ok(Ok(line));
            }
        }
        return Ok(#none);
    }

    export function keep_errors(path: string): Result<void, FileError> {
        const errors = File.lines(path)? |> Stream.filter((line) -> String.contains(line, "ERROR"));
        return File.write_lines(path, errors);
    }
}
```

- `File.lines(path)` gives the lines of a UTF-8 file as a
  [stream](#streams), without their `\n` or `\r\n`; `File.chunks(path,
  size)` gives its bytes in parts of `size` (65,536 if not given), the last
  of which may be shorter. Only a small part of the file is in memory at a
  time.
- Each run of the stream opens the file, and closes it when the run ends,
  also when a `break`, a `return` or an error ends it early.
- A file that is missing or may not be read is an `Error` of `File.lines`
  itself. What goes wrong while the stream runs (a line that is not UTF-8, a
  file deleted before the run) is raised.
- `File.write_lines(path, lines)` writes each line and a `\n`, and
  `File.write_chunks(path, parts)` writes `bytes`. Both take a list, a stream
  or another `Iterable`. They write a new file beside `path` that takes its
  place at the end, with the old one's permissions: `path` may be the file
  that the stream reads, and an error on the way leaves the old file as it
  was. (`File.write` writes into the file itself.)

### Other programs

```potion
module Repository {
    export function last_commit(dir: string): Result<string, CommandError> {
        const done = Command.run("git", ["log", "-1", "--format=%s"], dir: dir)?;
        return Ok(done.status == 0 ? String.trim(done.output) : "no commit");
    }

    export function sorted(text: string): string {
        return match (Command.run("sort", input: text, timeout: 5000)) {
            Ok(Command.Done(0, output)) -> output,
            Ok(done) -> "sort ended with ${done.status}",
            Error((#timeout, _)) -> "too slow",
            Error(_) -> "sort cannot run",
        };
    }
}
```

- `Command.run(program, args)` starts a program, waits for its end and gives
  a `Command.Done(status, output)`. `status` is its exit status, 0 for
  success; any status is an `Ok`. A program ended by a signal has 128 and
  the signal's number, as in a shell (137 for `kill -9`). `output` is what
  it wrote, standard output and standard error in the order they came.
  Bytes that are not UTF-8 become `�`.
- `program` is a name looked for in `PATH`, or a path (`./build.sh`,
  relative to `dir`). It gets the arguments as they are: no shell reads
  them, so nothing in a user's text has to be quoted. For a shell's pipes
  and `*`, run one: `Command.run("sh", ["-c", "ls | wc -l"])`, and never put
  a user's text into that string.
- `input` is all its standard input; without it, a program that reads finds
  the end at once. `dir` is the folder it runs in. `env` is added to the
  environment it gets from this program: `env: {["LANG"]: "C"}`. To give it
  nothing else, run it by `env`: `Command.run("env", ["-i", "LANG=C",
  "sort"])`.
- `timeout` is in milliseconds (a minute, if not given), and `max_output` in
  bytes (10 million). At the first of them the program is killed, with the
  programs it started. It is so too when the process that called `run` ends.
- An `Error` holds a `CommandError`: `#not_found` (no such program),
  `#no_access` (the file may not be run), `#no_directory` (`dir` is no
  folder), `(#timeout, output)` and `(#too_much_output, output)` with what
  was written until then, or `(#other, reason)`.
- The caller waits, so a server that must go on answering runs it in a
  [task](#tasks) or a [`spawn` block](#spawn-blocks). A program that is
  given its input bit by bit, or whose output is read while it runs, is not
  there yet. It needs a `/bin/sh` (Linux, macOS), and pure functions cannot
  use it.

### Sockets

`Tcp` talks to other programs over the network, `Unix` to those of the same
computer over a socket file, and `Udp` sends single packets.

```potion
module Echo {
    // Runs for each connection, in a process of its own.
    export function talk(socket: Tcp.Socket): void {
        while (const Ok(line) = socket.read_line()) {
            socket.write_text("you said ${line}\n");
        }
    }

    export function ask(line: string): Result<string, SocketError> {
        const socket = Tcp.connect("localhost", 4000)?;
        defer socket.close();
        socket.write_text("${line}\n")?;
        return socket.read_line(timeout: 1000);
    }
}

supervisor App {
    Tcp.Server(() -> Tcp.listen(4000), handle: Echo.talk) as Echo;
    Tcp.Server(() -> Unix.listen("/tmp/echo.sock"), handle: Echo.talk) as Local;
}
```

- `Tcp.connect(host, port)` and `Unix.connect(path)` give a `Tcp.Socket`:

  | Function | Gives |
  |---|---|
  | `s.read(timeout)` | the `bytes` that have come, at least one |
  | `s.read_exactly(size, timeout)` | `size` bytes |
  | `s.read_line(timeout, max: 65_536)` | the next line as a `string`, without its `\n` or `\r\n` |
  | `s.write(data)`, `s.write_text(text)` | `Ok()` when the data is on its way |
  | `s.close()` | |

- Reading waits: for ever, or `timeout` milliseconds. When the other end has
  closed it gives `Error(#closed)`, which ends a `while (const Ok(...) = ...)`.
  A last line without its `\n` is lost.
- Data comes as a stream: what one `write` sent may come in several `read`s.
  A binary message has its size in front: `read_exactly(4)`, then
  `bytes[u32(size)]`, then `read_exactly(size)`. The size comes from outside,
  so check it first.
- A socket belongs to the process that opened or accepted it and closes when
  that ends. Any process may write to it.
- `Tcp.Server(listen, handle)` is a [server](#servers-and-supervisors) that
  takes connections and runs `handle` for each. The connection closes when
  `handle` returns or fails; the others go on. Beyond `max_connections` (10,000)
  new clients wait. `App.Echo.port()` is its port and
  `App.Echo.connections()` how many are open; with `Tcp.listen(0)`, any free
  port, tests find it so. It does not start when the port is taken.
- Clients of the whole network reach `Tcp.listen(4000)`. For programs of this
  computer only, write `Tcp.listen(4000, host: "127.0.0.1")`. Nothing is
  encrypted: there is no TLS yet.
- `Tcp.listen` and `Unix.listen` give a `Tcp.Listener`: `l.accept(timeout)`,
  `l.port()`, `l.close()`, for a program that takes connections itself.
- `Unix.listen(path)` makes the file and replaces one whose program has
  ended.

A connection that also hears other processes gets a server of its own, which
`handle` starts and gives each line:

```potion
server Talk(socket: Tcp.Socket, room: Topic<string, string>) {
    function init(state: Talk): Talk {
        state.room.join("lund", self());
        return state;
    }

    export call said(state: Talk, line: string): bool {      // the client wrote
        state.room.publish("lund", line);
        return true;
    }

    receive(state: Talk, message: string): Talk {            // the room has a message
        state.socket.write_text("${message}\n");
        return state;
    }
}

module Lobby {
    export function talk(socket: Tcp.Socket): void {
        const talk = Talk.start(socket, room: App.Room);
        while (const Ok(line) = socket.read_line()) {
            talk.said(line);
        }
    }
}

supervisor App(strategy: #rest_for_one) {
    Topic<string, string>() as Room;
    Tcp.Server(() -> Tcp.listen(4000), handle: Lobby.talk) as Lobby;
}
```

- `Talk` is linked to the connection: it ends with it, and the connection
  with `Talk` when that crashes.
- `said` is a `call`, so the next line is read when this one is done: a fast
  client waits and does not fill the server's mailbox, as it would with a
  `cast`. Sockets never send messages by themselves (Erlang's active mode).

UDP packets may be lost, or come twice or in another order:

```potion
module Pong {
    export function serve(socket: Udp.Socket): Result<void, SocketError> {
        const packet = socket.receive()?;           // Udp.Packet(host, port, data)
        return socket.send(packet.host, packet.port, bytes["pong"]);
    }

    export function run(): Result<void, SocketError> -> serve(Udp.open(5000)?);
}
```

- A `SocketError` is `#closed`, `#timeout`, `#refused` (nobody listens),
  `#unknown_host`, `#unreachable`, `#in_use` (the port or file is taken),
  `#no_access`, `#not_found` (no such socket file), `#line_too_long`, or
  `(#other, reason)`. After a `#line_too_long`, close the connection.
- `Inet` has the addresses: `Inet.parse("127.0.0.1")` is an
  `Option<IpAddress>`, Erlang's tuple of numbers, and `Inet.to_string`
  writes one as text. A name is none: `Inet.parse("localhost")` is `#none`.
- `socket.handle` is Erlang's own socket: for `Inet.set_options(socket.handle,
  [keepalive: true])`, or for Erlang's functions in an `extern` block.
  Pure functions cannot use sockets.
- [examples/Sockets.potion](../examples/Sockets.potion) has all of these.

### Decimal numbers

A `float` cannot hold 0.1 exactly, so sums of money in floats come out
wrong. A `Decimal` holds its decimal digits, as many as there are:

```potion
struct Item(name: string, price: Decimal, quantity: int);

module Till {
    export function total(items: list<Item>): string {
        const net = Decimal.sum([i in items -> i.price * i.quantity]);
        const tax = net * (Decimal) "0.25";
        return (net + tax).format(2);                  // "24.88" for one of 19.90
    }

    export function each_pays(bill: Decimal, people: int): Decimal {
        return bill.divide(people, 2);                 // 3.33 for 10 and 3
    }

    export function free_shipping(total: Decimal): bool {
        return total >= 50;
    }
}
```

- `(Decimal) "19.90"`, or `Decimal.of("19.90")`, is for numbers written in
  the program: it raises if the text is not a number. `Decimal.parse(text)` gives an `Option`, for
  text from elsewhere: digits, with a sign, a point and an exponent of up to
  four digits (`"-1.5e3"`) if there are any, and nothing else.
- An `int` becomes a `Decimal` by itself where one is expected, and a
  `Decimal` a `string`, so `"${price}"` works (see [casts of
  structs](#casts-of-structs)). A `float` does not: `(Decimal) 19.9` is
  19.9, the number as it is written, but what a calculation with floats has
  lost stays lost, and `(Decimal) (0.1 + 0.2)` is 0.30000000000000004.
  `(float) price` gives the nearest `float`.
- `+ - * %`, `-price` and `< <= > >=` work, with an `int` on either side
  too: `3 * price`, `100 - price`, `10 < price`. They call `add`,
  `subtract`, `multiply`, `remainder`, `negate` and `compare` (see
  [operators of structs](#operators-of-structs)). `==` takes two
  `Decimal`s: `price == (Decimal) 5`.
- There is no `/`: `a.divide(b, digits)` says how many digits the result has after the point,
  since a division may never end. It and `round` round halves away from
  zero, as `Float.round` does. Dividing by 0 raises `badarith`.
- Zeros at the end are not kept: `Decimal.of("12.50")` is `Decimal.of("12.5")`,
  by `==` and as the key of a map, and `to_string` gives `"12.5"`. For a
  price, `format(2)` gives `"12.50"`.
- `List.sort`, `List.min` and `List.max` do not know the order of decimals.
  To sort prices, sort by whole cents:
  `List.sort_by(items, i -> (i.price * 100).round().units)`.
- In [JSON](#json) it is a string, `"12.5"`, and is read from a string or a
  number. In a database it is a [`numeric`](sql.md#types). Pure functions
  cannot use it, as with any struct of the lib.

### Dates and times

```potion
module Billing {
    export function due(issued: Date): string {
        return issued.add_days(30).to_string();
    }

    export function reminder(text: string): Option<string> {
        const sent = DateTime.parse(text)?;                // any offset, kept as UTC
        return Ok(sent.add(Duration(days: 1, hours: -2)).to_string());
    }

    export function age_in_days(born: Date): int {
        return Date.today().diff_days(born);
    }
}
```

- `Date(year, month, day)` is a day of the calendar, with no time or
  time zone. The constructor takes the numbers as they are
  (`Date(2026, 2, 31)` too); `Date.new(y, m, d)` and `Date.parse("2026-12-22")`
  give `#none` for a day that does not exist. `day_of_week` is 1 for
  Monday to 7 for Sunday; `d.diff_days(other)` is positive when `d` is
  later. `Date.today()` is today in UTC.
- `DateTime(unix_ms)` is a moment: milliseconds since
  1970-01-01T00:00:00Z, always UTC. There are no named time zones, only
  fixed offsets in minutes (`180` for +03:00) and the machine's own:
  `t.local_offset()` is its offset at that moment (it changes with
  daylight saving time), so `t.date_at(t.local_offset())` is the local
  day.
- `DateTime.parse` reads ISO 8601 / RFC 3339 with an offset:
  `"2026-12-23T01:44:30Z"`, `"2026-12-23T04:44:30.5+03:00"` (also `t` or a
  space for `T`, `z` for `Z`, and offsets as `+03` or `+0300`); text
  without an offset, with an offset outside -23:59 to +23:59, or with a day
  or time that does not exist, gives `#none`. A leap second, `23:59:60` UTC at
  the end of June or December, is read as the second after it. JSON is read
  in the same way. Digits after the milliseconds are cut.
- `t.to_string()` writes `"2026-12-23T01:44:30.000Z"`;
  `t.to_string_at(180)` writes the same moment as
  `"2026-12-23T04:44:30.000+03:00"`, and raises for an offset outside
  -23:59 to +23:59. `DateTime.from(date, hour, minute,
  second)` is that time of the day in UTC.
- `Duration(hours: 2, minutes: 30)` is a length of time; its parts may be
  negative, and `t.add(d)` with a negative one goes back. `d.to_ms()` is
  the whole length in milliseconds; `a.diff_ms(b)` is positive when `a` is
  later.
- They are structs of the lib: `==` compares them, and a program's own
  `Date` (or `DateTime`, `Duration`) replaces the lib's in the program. The
  lib's `DateTime` keeps using the lib's `Date`: with a `Date` of its own, a
  program gets the lib's from `t.date()`, but cannot name that type. Pure
  functions cannot use them, as with any struct.

### JSON

```potion
struct Customer(name: string, email: Option<string>, tier: #free | #pro = #free, since: Date) {}

module Api {
    export function customers(text: string): Result<list<Customer>, string> {
        return Json.decode<list<Customer>>(text);
    }

    export function reply(c: Customer): string {
        return Json.encode(c);    // {"name":"Ada","email":null,"tier":"free","since":"2026-12-24"}
    }
}
```

- `Json.decode<T>(text)` reads a value of type `T` and gives `(#ok,
  value)`, or `(#error, text)` naming the place: `[2].age: expected int,
  found string`. Broken JSON and text after the value are errors too.
  `Json.encode(value)` writes the value as JSON text. The compiler writes
  the reader and the writer for the type at each call. In a generic
  function, `T` may be a type parameter with the constraint `json`, whose
  call gives them:

  ```potion
  struct Request(body: string);
  struct Response(status: int, body: string);

  module Http {
      export function body<T: json>(req: Request): Result<T, string> -> Json.decode<T>(req.body);

      export function json<T: json>(value: T, status: int = 200): Response -> Response(status, body: Json.encode(value));

      export function reply(): Response -> json([1, 2], 201);    // body "[1,2]"
  }
  ```
- How types are written:

  | Potion | JSON |
  |---|---|
  | a struct | an object, the keys are the field names (or their `@Json.name`) |
  | `list<T>`, `map<string, T>` | an array, an object |
  | `int`, `int64`, `float`, `bool`, `string` | a number, a boolean, a string |
  | `Option<T>` | the value, or `null` for `#none` |
  | `#open \| #closed` | the strings `"open"`, `"closed"` |
  | `#null` | `null` |
  | `Date`, `DateTime` | ISO text: `"2026-12-24"`, `"2026-12-24T09:30:00.000Z"` |
  | a struct that implements `JsonValue<Raw>`, such as `Decimal` | what its `to_json` gives (see [below](#structs-with-a-json-of-their-own)) |

- Reading a struct: a missing or `null` `Option` field is `#none`; a missing
  field with a default takes the default; any other missing field is an
  error; keys the struct does not have are left out. A key given twice:
  the last one wins. Fields are written in the order they are declared.
- `@Json.name("key")` on a field gives it another key, for reading and
  writing (pure functions too), and errors name that key
  (`user_name: expected string, found int`). Two fields with one key are an
  error. It is an ordinary [annotation](#annotations) that gives a
  `Json.Key`:

  ```potion
  struct User(@Json.name("user_name") name: string, age: int);

  module Users {
      export function show(u: User): string -> Json.encode(u);    // {"user_name":"ada","age":36}
  }
  ```

  Any annotation that gives a `Json.Key` names the field's key, so a program
  may write its own. A field has one key at most. The compiler computes it,
  so the function is made of what a function with
  [`@validates`](#validating-annotations-validates) is made of:

  ```potion
  module Columns {
      @annotation<Field>(unique: true)
      export pure function column(name: string): Json.Key -> Json.Key("col_${name}");
  }

  struct Row(@Columns.column("id") id: int);    // {"col_id":1}
  ```
- Four other annotations of `Json` check what a field is read as (pure
  functions too). They are ordinary functions of lib/Json.potion that give
  a `Json.Check<T>`, as a program's own do (below):

  | Annotation | On | Checks |
  |---|---|---|
  | `@Json.min(n)`, `@Json.max(n)` | `int`, `int64`, `float` | the smallest and largest value |
  | `@Json.min_length(n)`, `@Json.max_length(n)` | `string`, `list<T>` | its length, as `String.length` (graphemes) and `List.length` count it |

  ```potion
  struct Signup(@Json.min_length(1) name: string, @Json.min(18) age: int);

  module Signups {
      // {"name": "Ada", "age": 12} gives the error
      // "age: must be at least 18".
      export function parse(text: string): Result<Signup, string> -> Json.decode<Signup>(text);
  }
  ```

  The bounds are included, and an `Option` of these types is checked when
  there is a value. Only reading checks (`Json.decode`, and
  `Json.decode_texts` below): building a struct, its defaults and
  `Json.encode` do not. As for a wrong type, the first error ends the
  reading of `Json.decode`. Each goes on a field once, and bounds that no
  value meets (`@Json.min(2) @Json.max(1)`) and a negative length are errors
  when compiling.
- A program writes its own checks as annotations that give a
  `Json.Check<T>`: a tuple of whether a value is right, and what the error
  says when it is not.

  ```potion
  module Checks {
      @annotation<Field>
      export pure function even(): Json.Check<int> -> (n -> n % 2 == 0, "must be even");

      @annotation<Field>
      export pure function filled(message: string): Json.Check<string> -> (text -> text != "", message);

      // {"name": "Ada", "seats": 3} gives the error "seats: must be even".
      export pure function parse(text: string): Result<Booking, string> -> Json.decode<Booking>(text);
  }

  struct Booking(@Checks.filled("please write your name") name: string, @Checks.even seats: int);
  ```

  They are made where those of `Json` are, all of a field in the order
  written. The field's type, or that of the value in its `Option`, must
  convert to `T`, or it is an error when compiling: a
  `Json.Check<number>`, as `@Json.min` gives, goes on an `int` and on
  a `float`. A type parameter that no argument tells comes from the field
  (`Json.min_length<T>` gives a `Json.Check<string | list<T>>`). The message stands alone after the
  place (`seats: must be even`), and in `Json.decode_texts` without it. To
  read such a struct in a pure function, its checks are pure functions
  too. The type is always written `Json.Check`: a bare `Check` is free for
  the program's own types.
- `Json.decode_texts<T>(fields)` reads a struct from a `map<string,
  list<string>>`, the texts an HTML form or a query string gives by name, and
  converts each to its field's type (`"3"` to `3`). The fields are strings,
  numbers, `bool`, `Date`, `DateTime`, atom literals and [`JsonValue`
  structs](#structs-with-a-json-of-their-own) such as `Decimal`, or an
  `Option` or a list of one. A list takes all the texts of its name, another field the
  last. An empty text is `#none` for an `Option` and a missing value for the
  others but `string`; a missing `bool` is `false` (a box that is not
  ticked), also with a default. The error has a message for every wrong
  field, by its name: `{"quantity": "must be a whole number", "item": "is
  required"}`. The checks of `@Json.min(...)` and the like hold too: `must
  be at least 18`, `must have a length of at least 1`. A
  `T: json` with a field of another type raises.

  ```potion
  struct Search(text: string, page: int = 1, sold_out: bool);

  module Searches {
      export function read(fields: map<string, list<string>>): Result<Search, map<string, string>> {
          return Json.decode_texts<Search>(fields);    // {"text": ["tea"], "page": ["2"]}
      }
  }
  ```
- `3` is read as a `float`, but `3.0` is not an `int`; an `int64` must fit
  in 64 bits. A union reads by the kind of JSON value (`int | string`
  takes `1` and `"a"`), so its members must be of different kinds:
  `#open | string` (two strings) is an error. Several structs (all objects)
  need tags, see [below](#several-structs-in-json).
- No JSON form, an error at the call: `atom` (reading would create atoms;
  use atom literals), `bytes`, tuples (use a struct), `Option<Option<T>>`,
  `Duration`, maps with keys that are not strings, functions, `pid`,
  `server`, `ref` and `regex`.
- In a function with `<T: json>`, whether `null` would mean two things in an
  `Option<T>` depends on the `T` of the call: an `Option<T>` whose `T` may be
  `null` itself (`Option<int>`, `Json`) stops the process when it is read or
  written, with the error `{json_null_twice, Description}`. A union with a
  `T` among its members cannot be read or written: write an `Option<T>`, or
  a struct with a field of type `T`.
- JSON of no fixed shape is `Json.decode<Json>(text)`, with the lib's type
  `Json = #null | bool | number | string | list<Json> | map<string, Json>`:
  a number with a fraction or an exponent is a `float`, any other an `int`.
- It uses Erlang's own `json` module (OTP 27 and later). In a [pure
  function](pure-functions.md) it runs in Rust with the same results, for
  types without maps, `Json`, `Date`, `DateTime` and `JsonValue` structs.

#### Structs with a JSON of their own

A struct that implements the lib's `JsonValue<Raw>` is written as another
value, not as an object of its fields. `to_json` gives it, a `Raw`, which is
any type with a JSON form, and `from_json` reads one back or says why it
cannot:

```potion
struct Email(text: string): JsonValue<string> {
    export function to_json(e: Email): string -> e.text;
    export function from_json(raw: string): Result<Email, string> ->
        String.contains(raw, "@") ? Ok(Email(raw)) : Error("not an email: ${raw}");
}

struct Customer(name: string, email: Email, other: list<Email> = []);

module Customers {
    // {"name":"Ada","email":"ada@example.com","other":[]}
    export function show(c: Customer): string -> Json.encode(c);

    // {"name": "Ada", "email": "ada"} gives the error "email: not an email: ada".
    export function parse(text: string): Result<Customer, string> -> Json.decode<Customer>(text);
}
```

- It goes wherever a type with a JSON form does: in fields, lists, maps,
  `Option`s, `<T: json>`, and in a union with values of other JSON kinds
  (`Email | int`). A value of another kind than `Raw` is an error of
  `Json.decode` before `from_json` is called.
- `Json.decode_texts` reads one too if one text gives its `Raw`, or if `Raw`
  may be a `string`.
- A struct can have the same value in a database with [`SqlValue`](sql.md#structs-in-columns).
- A server cannot implement it, nor a struct that is a `Json.Tagged`. Pure
  functions cannot read or write one yet.

#### Several structs in JSON

```potion
struct Say(text: string): Json.Tagged<#say>;
struct Quit(): Json.Tagged<#quit>;

module Chat {
    export type Msg = Say | Quit;

    export function read(text: string): Result<Msg, string> -> Json.decode<Msg>(text);

    export function hello(): string -> Json.encode(Say("hi"));    // {"type":"say","text":"hi"}
}
```

- `Json.Tagged<#say>`, listed like any [interface](#interfaces), gives a
  struct a tag. The tag is written before the fields, always, also when
  the struct is alone, in a list or in a field: `{"type":"quit"}`.
- Reading such a struct needs its tag, also for `Json.decode<Say>`. It may
  stand anywhere in the object. A union of structs is read by it, with or
  without a name (`Json.decode<Say | Quit>(text)`). Other members of the
  union follow the usual rule: `Say | Quit | int | #null` is fine.
- The key is `type`, or the second argument: `Json.Tagged<#say, #kind>`
  writes `{"kind":"say",...}`.
- A missing or another tag is an error at its place: `message.type:
  expected "quit" or "say", found "Sya"`.
- Errors when compiling: a tag or a key that is not one atom literal
  (`Json.Tagged<atom>`), a field whose JSON key is the tag's, and, where a
  union is read or written, a struct without a tag, two with the same tag,
  and tags under different keys.
- The tag is not a field: `say.type` does not exist, and
  `Json.decode_texts<Say>` neither needs nor checks it.

### Streams

```potion
module Numbers {
    // Endless: only what is asked for is made.
    function powers(): stream<int> -> Stream.iterate(1, (n) -> n * 2);

    export function first_powers(n: int): list<int> {
        return powers() |> Stream.take(n) |> Stream.to_list();
    }

    export function first_big_square(over: int): Option<int> {
        return Stream.range(1, 1_000_000_000) |> Stream.map((n) -> n * n) |> Stream.find((n) -> n > over);
    }

    export function total(): int {
        let sum = 0;
        for (const chunk in Stream.range(1, 10) |> Stream.chunk(3)) {
            sum += List.length(chunk);
        }
        return sum;
    }
}
```

- A `stream<T>` holds how to make its next element, not the elements, so
  it can be endless. Building one (`Stream.range`, `Stream.map`, ...) runs
  nothing; running it (`to_list`, `reduce`, `each`, `first`, `find`, a
  `for` or a comprehension) makes each element when it is asked for, and
  running it again makes them all again. A list becomes a stream only
  through `Stream.from(xs)`.
- Making one: `Stream.from(xs)`; `Stream.range(from, to)` (both ends
  included, none if `to < from`); `Stream.iterate(start, next)` (`start`,
  `next(start)`, ...); `Stream.unfold(start, step)`, where `step(state)`
  gives `(#ok, (element, next state))`, or `#none` to end.
- `Stream.resource(open, next, close)` is a stream of something that has to
  be closed (a file, a socket, a cursor): each run calls `open()`, then
  `next(it)` for each element until it gives `#none`, and then `close(it)`.
  `close` also runs when the run ends early, by `break`, `return`, a failed
  `?`, `Stream.first`, `Stream.take` or an error, and what was opened last is
  closed first. After a `Stream.take` or `Stream.zip` ended the stream, it is
  closed when the whole run ends. It does not run when the process is
  killed, nor for Erlang code that calls the stream itself. Not for pure
  functions.
- New streams from a stream, which run nothing themselves: `map(s, f)`,
  `filter(s, keep)`, `take(s, n)`, `drop(s, n)`, `take_while(s, test)`,
  `drop_while(s, test)`, `flat_map(s, f)` (`f` gives a list), `zip(a, b)`
  (pairs, until the shorter ends) and `chunk(s, n)` (lists of `n`, the
  last may be shorter; `n < 1` raises `#badarg`). `take` and `drop` with
  `n <= 0` work as for lists.
- No element is made before it is needed: `take(s, 3)` never asks for a
  4th, `first` for a 2nd, and a `for` stops asking at `break`, `return` or
  a failed `?`. Running a stream takes constant stack space.
- An error in a function given to a stream is raised where the stream
  runs, not where it was built: a `try` or `defer` around the code that
  built it does not cover it. A stream that never ends never ends
  `to_list`, `reduce`, `each` or a `for` without `break`, nor a `find` or
  `filter` that matches nothing; the compiler does not catch that.
- `for (const x in s)` takes one element at a time; patterns, `if`,
  labels and `receive` in the body work as with lists. With several
  sources, each source from the stream on is evaluated when its turn
  comes and, like the `if`, sees what the body assigned. `[x in s -> v]`
  and `{x in s -> [k]: v}` run the whole stream and give a list or a map.
- Like a function value, a stream cannot be compared with `==`, nor be in
  a union with a function type (`stream<T> | #none` is fine); a pattern
  can only give it a name. [Pure functions](pure-functions.md#streams)
  can use streams; `extern` declarations cannot yet. A stream thrown away as a statement
  (`Stream.map(s, f);`) gets a warning: nothing runs. In a server's state
  it counts as a function value for live updates.
- A stream is an [`Iterable<T>`](#iterable), like a list and any struct
  whose `iterate` gives a stream: a parameter `xs: Iterable<int>` takes
  them all.

### Regular expressions

```potion
module Dates {
    export function parts(text: string): Option<list<string>> {
        return Regex.captures(text, r"(\d{4})-(\d{2})-(\d{2})");
    }

    export function shout(text: string): string {
        return text |> Regex.replace(r"\b(tea|coffee)\b"i, "$1!");
    }

    export function has_word(text: string, word: string): bool {
        const Ok(re) = Regex.parse("\\b${word}\\b", "i") else {
            return false;
        };
        return Regex.matches(text, re);
    }
}
```

- `r"\d+"` is a value of type `regex`: `r` is a sigil, a letter before a
  string that makes it a literal of another type. Nothing inside is an
  escape and there is no `${...}`: the pattern goes to the regex engine as
  written, so `r"\d"` is a digit. `\"` writes a `"` (the engine reads it
  as `"`).
- Flags follow the closing quote, with no space: `i` ignores case, `m`
  makes `^` and `$` match at each line, `s` lets `.` match a newline, as
  in `r"^hello"im`. Another letter, or one written twice, is an error;
  there is no `g` (the functions say whether they take every match).
  `(?i)` in the pattern works too.
- The engine is Erlang's `re` (PCRE, and PCRE2 from OTP 28), with Unicode
  on: `.` is a character, and `\w` and `\d` know letters and digits beyond
  ASCII. A literal that is not a valid pattern is an error when the
  program is built, pointing at the place in the pattern.
- The functions take the text first, so they chain with `|>`:
  `matches` says whether the pattern matches anywhere; `find` gives the
  first match and `find_all` every match (not overlapping); `split` gives
  the parts between the matches (empty ones too, without the matches or
  their groups); `captures` gives the groups of the first match (`""` for a
  group that took no part, `[]` for a pattern without groups).
- `replace(text, re, with)` replaces every match; in `with`, `$0` is the
  whole match, `$1` to `$9` its groups and `$$` a `$`.
- `Regex.parse(pattern, flags)` makes a regex from text known only when
  the program runs, with flags as a string (`"im"`), or gives `#none` for
  a bad pattern or flag. Its text is a normal string, so a backslash is
  written `\\` there: `Regex.parse("\\d+")`.
- Regexes cannot be compared with `==` and are not patterns of `match`.
  Pure functions cannot use them.
- A literal is compiled the first time it is used on each node and kept
  (in `persistent_term`), so a program built with one Erlang/OTP version
  runs on another. A regex from `parse` is compiled for the node that made
  it: send its text, not the regex, to another node.

### SQL queries

`sql"select name from users where id = ${id}"` is a query, a value of type
`Sql`: `sql` is a sigil too. Its `${...}` are parameters, sent apart from
the text, and it may span lines. A program that uses it needs a `[sql]`
section in potion.toml, which names its schema: each query is checked
against it when the program is built (its tables, columns and parameter
types, and what it gives); see [SQL queries](sql.md). `unchecked sql"..."`
is a query that is not checked against that schema. An `extern sql { ...
}` block, in any file, declares SQL functions and types that the schema's
files do not make, such as an extension's: `function similarity(a:
string, b: string): float;`, `type geometry;`.

### HTML

`html"<b>${name}</b>"` is a page or a part of one, a value of type `Html`:
`html` is a sigil as well. Its tags are checked when the program is built,
and each `${...}` is escaped for the place it is in (text, an attribute, a
URL). `html"""..."""` may have `"` in it. `Html.to_string(page)` gives the
text. A struct that is a `Html.Renderable` is written by its `render`. See
[HTML](html.md).

### The log

```potion
module Orders {
    export function paid(id: int, total: float): void {
        Log.info("order paid", {id, total});
    }

    export function handle(request: string, id: int): void {
        Log.context({request});               // on each later line of this process
        Log.error("payment failed", {id, reason: "card declined"});
    }
}
```

```
2026-12-29T03:34:20.154Z info order paid id=3 total=4.5
2026-12-29T03:34:20.163Z error payment failed id=3 reason="card declined" request=a1b2
```

- `Log.debug`, `Log.info`, `Log.warning` and `Log.error` write a line: the
  time (UTC), the level, the text and the fields, by name.
- A field's value is of any type. Lists and maps are written as JSON. A
  struct or a tuple is written as Erlang's text of it, with all it holds:
  give the fields you want, not a user with a password in it.
- `Log.context(fields)` adds fields to every later line of the process that
  calls it. A process it starts does not have them.
- Text of several lines goes on in indented lines, so a user's text cannot
  look like a line of the log.
- The lines go to the standard error, apart from what the program prints.

The settings are those of `logger` in the program's
[settings function](projects.md#settings-of-applications):

```potion
module Settings {
    export function all() -> {
        logger: [level: #info, format: #json, file: "log/shop.log"],
    };
}
```

- `level`: the lowest level that is written, `#debug`, `#info`, `#notice`,
  `#warning`, `#error` (also `#all`, `#none` and Erlang's `#critical`,
  `#alert`, `#emergency`). Without it, `#info`, or the `logger_level` the
  [VM boots with](projects.md#settings-the-vm-boots-with).
- `format`: `#text`, as above, or `#json`, an object on each line:
  `{"time":"...","level":"info","message":"order paid","id":3}`. A field
  named `time`, `level` or `message` is left out there.
- `file`: the lines go to this file and not to the standard error. A file of
  10 MB is renamed to `shop.log.0` and a new one begun; five old ones are
  kept. The path starts at the folder the program is started in, in a
  [release](projects.md#releases) at the release's folder. Folders on the way
  are made.
- A wrong setting, or a file that cannot be written, stops the start with a
  message.

`Log` writes with Erlang's `logger`. In a program that uses it, or a package
that does, the lines of Erlang and Elixir libraries and the reports of servers
that crashed look the same and follow the same settings. An Erlang or Elixir
program that uses a Potion package keeps its own log.

### Markdown

```potion
module Notes {
    export function page(title: string, text: string): Html -> html"""
        <h1>${title}</h1>
        ${Markdown.to_html(text)}
        """;
}
```

- `Markdown.to_html(text)` gives a `Html`, so it stands in a page as it is.
  The text may be a user's: HTML in it is escaped, never passed on, and a
  link or an image leads only to `http`, `https`, `mailto`, `tel` or a path,
  anything else to `about:invalid`, as [in `html"..."`](html.md#urls).
- It reads headings (`# Tea`, or underlined by `===` or `---`), paragraphs,
  lists in lists (`-`, `*`, `+`, `1.`), quotes (`>`), code (between
  ` ``` `, indented, or `` `in a line` ``), tables, `*emphasis*`,
  `**strong**`, links, images, `<https://...>`, rules (`---`) and line
  breaks (two spaces or a `\` at a line's end), by the rules of CommonMark;
  tables are GitHub's.
- The first word after ` ``` ` is the code's class, for a program that
  colours it: `<code class="language-potion">`.
- Not read: links by reference (`[tea][1]`), and GitHub's other additions
  (`~~struck~~`, `[x]` tasks, footnotes, addresses without `<` and `>`).
  Quotes and lists go 32 deep in each other; what is deeper is text.

`lib/Core.potion` also declares the types the compiler implements itself,
as `export native type int;`, `export native type list<T>;` and so on, so
that they have a place in the source (go to definition lands there).
`native type` is allowed only there. The built-in functions are declared
there the same way, without a body: `export native function send<T>(to:
pid<T>, message: T): void;` and `export native function self<T>(): pid<T>
receives T;`. They are called by their bare names, and a module's own
function of the same name replaces them in that module. The built-in
sigils are declared there too, with the types of their literals: `export
native sigil r: regex;`, `export native sigil sql: Sql;` and `export
native sigil html: Html;`. It is only a
place for the documentation that hover shows and for go to definition: how
these literals are written, checked and compiled stays the
compiler's. There are only the built-in sigils: `sigil` is a word only
after `native`, so it stays usable as a name, and a declaration with it
anywhere but in `Core` is an error.

A lib module is compiled into a program's output only if the program calls
one of its functions. A module of the program with the same name as a lib
module replaces it (and a module's own `type Result` replaces the built-in
`Result` in that module), and so does an extern module of the same name:
`extern elixir module String` keeps meaning Elixir's `String` in that file.
The program's module replaces it only in the program: with a `struct Html` of
your own, `Html` is yours in every file of the program, while the lib and the
packages the program uses keep the lib's `Html`. Both are in the output then,
yours as `'Potion.Html'` and the lib's as `'Potion.Core.Html'`. A message
that is about both says "the lib's `Html`" for the other one.
Lib modules only see their own extern declarations, never the program's. The lib files are built into the `potion` binary,
so it needs no files next to it.

### Namespace `Core`

The structs and interfaces of the lib that mean something to the compiler
are in namespace `Core` (the folder [`lib/Core`](../lib/Core)):

| Type | What the compiler does with it |
|---|---|
| `Iterable` | [`for`](#iterable) goes over it; lists, maps and streams are ones |
| `Field` | what `@annotation<Field>` goes on, and what [`fields<T>()`](#the-fields-of-a-struct) gives |
| `Annotated` | what `annotations<V, Where>(...)` gives |
| `Caller` | who waits for a server's `call` that [answers later](#replies-that-come-later) |
| `Template`, `Param` | a text with `${id}` in an annotation, and `id` there |
| `JsonValue` | a struct that gives its [own JSON](#structs-with-a-json-of-their-own) |
| `SqlValue` | a struct that [queries](sql.md) take and give |
| `SqlDatabase`, `SqlRows` | a database that queries run on, and the rows it gives |

They are used by their short names, without `use`: `Iterable<int>` is
`Core.Iterable<int>`, and messages and editors show the short name. A
declaration of the program or of a namespace it uses comes first, so with a
`struct Field` of your own, `Field` is yours and `Core.Field` the lib's.
(`Iterable`, `SqlValue`, `SqlDatabase` and `SqlRows` cannot be declared
outside a namespace: the compiler refuses the name.) On the BEAM they have
their full names, `'Potion.Core.Iterable'`.

## Packages

A project with a `[package]` section in `potion.toml` is a package that
other Potion projects (and Erlang and Elixir projects) can use. Its
declarations are in a namespace named after it: package `geo_tools` in
`namespace GeoTools;` or below it, or one module named `GeoTools`
(package `potion_postgres` is in `namespace Postgres;`: a leading
`potion_` is left out). A project that lists it under `[dependencies]`
calls it with no `extern`:

```potion
// file: packages/Plan.potion
module Plan {
    // `geo_tools = { path = "../geo_tools" }` under [dependencies]:
    // `GeoTools.Area.square(4)`, as any module of the project.
    export function area(side: int): int -> side * side;
}
```

See [Potion packages](projects.md#potion-packages).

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
- A module of the program wins over a lib module of the same short name:
  with `use System;`, `Math.square` above means `System.Math.square`,
  although the lib has a `Math` too. The lib's module is then out of reach
  in that file, as a program's own module `Math` (without a namespace) puts
  it out of reach in the whole program (its packages still see the lib's).
  The same holds for structs (`Date`
  with a `System.Date`) and for the module in a type or pattern name.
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

### `use` of a function, and other names

```potion
// file: Shop/Web.potion
namespace Shop.Web;

module Http {
    export function text(body: string): (int, string) -> (200, body);
}
```

```potion
// file: Pages.potion
use Shop.Web as W;
use Shop.Web.Http as H;
use Shop.Web.Http.text;
use Json.decode as read;

module Pages {
    export function all(): list<(int, string)> {
        const a = W.Http.text("a");
        const b = H.text("b");
        const c = text("c");
        const d = "d" |> text();
        return [a, b, c, d, ...List.map(["e"], text)];
    }

    export function numbers(json: string): Result<list<int>, string> -> read<list<int>>(json);
}
```

- A `use` line whose last name starts with a lower-case letter names a
  function: `use Shop.Web.Http.text;` lets the file call `text(...)`, pipe
  into `text()` and pass `text` as a value. Its generic types are given as
  usual: `read<list<int>>(json)`.
- `as` gives the function another name (starting with a lower-case
  letter): `use Json.decode as read;`.
- A function of the file's module, or a built-in, may not have the used
  name: name the used one with `as`. Two `use` lines may not give one name.
  A variable of that name wins over the used function, as it does over the
  module's functions.
- `as` also renames a namespace or a module, with a name that starts with
  an upper-case letter: `use Shop.Web as W;` makes `W.Http.text(...)` mean
  `Shop.Web.Http.text(...)`, also in types (`W.Request`), patterns and
  constructions. Only the start of the name is replaced: the line does not
  bring in `Http` by its short name, and full names keep working. The new
  name may not be one already in reach (a module, namespace, struct, extern
  module or another `as` name).
- The function must be an exported function of a Potion module; functions
  of extern modules are called by their module as before.
- An unused one is a warning, like any other `use`.

## Warnings

A warning does not stop a build. Each kind has a name, shown at its end:

```text
warning: `total` is never reassigned, use `const` [prefer_const]
```

`@Allow.<name>`, from the lib module `Allow`, silences that kind for what is
below it: a statement, a `use` line, an extern function, a function, a
constant, or a whole `module`, `struct`, `server` or other declaration.

```potion
module Totals {
    @Allow.unused_function
    function later(): int -> 1;

    export function total(xs: list<int>): int {
        @Allow.prefer_const
        let sum = List.sum(xs);
        return sum;
    }
}
```

- An `@Allow` that silences nothing is a warning itself, so that none stay
  behind when the code changes.
- `use Allow.prefer_const;` lets it be written `@prefer_const`.
- For a whole project, potion.toml lists the names:
  [`[warnings]`](projects.md#warnings).
- `const _ = f();` says that a result is not needed, without an annotation.
- A result that can be an error is one whose type has `(#error, ...)` or
  `#error` in it: `Result<T, E>`, and what `try` gives. An `Option<T>` that
  nothing takes is no warning, and neither is the call of a `defer f();`,
  which has nowhere to give its error to:

```potion
module Notes {
    export function save(path: string, text: string): Result<void, FileError> {
        const temp = "${path}.new";
        defer File.delete(temp);              // no warning
        File.write(temp, text)?;              // without the `?`: a warning
        const _ = File.write("last", path);   // it may fail
        return File.rename(temp, path);
    }
}
```

- On a function, `@Allow.unused_result(in_callers: true)` is about its
  callers: they may leave its result unused. It is for functions called for
  what they do, whose result is an extra, as `IO.inspect`:

```potion
struct Counter(count: int) {
    @Allow.unused_result(in_callers: true)
    export function log(c: Counter): Counter {
        IO.println("${c.count}");
        return c;
    }
}

module Main {
    export function main(): void {
        const c = Counter(1);
        c.log();
    }
}
```

| Name | Warns about |
|---|---|
| `unused_result` | a struct, a task, a stream or a result that can be an error (`Result<T, E>`), which a call gives and nothing takes |
| `unused_function` | a function that is not exported and never called |
| `unused_const` | a constant that is not exported and never read |
| `unused_use` | a `use` line that nothing needs |
| `unused_extern` | an extern function that is never called |
| `unused_label` | a loop's label that no `break` or `continue` names |
| `unused_allow` | an `@Allow` with nothing to silence |
| `lost_change` | a changed copy that nothing reads afterwards |
| `call_to_self` | a server that calls itself and so waits forever |
| `endless_loop` | a loop whose condition never changes |
| `useless_last` | a statement at a block's end that does nothing there, such as a `defer` |
| `void_self` | `self()` in code that takes no messages |
| `topic_order` | a topic listed where its end can stop its supervisor |
| `prefer_const` | a `let` that is never assigned again |
| `growing_list` | `out = [...out, x]` in a loop |
| `unreachable_arm` | an arm or clause after ones that match all its numbers, texts, maps or bytes |
| `too_complex` | code nested very deep |
| `stray_doc` | a `///` comment with no declaration below it |
| `deprecated` | a call of a function marked `@deprecated` |
| `lone_partial` | a `partial` declaration with one part |
| `unknown_use` | a `use` line that names nothing in the project |
| `missing_rust` | Rust code that is not there, so a Potion body runs |
| `not_validated` | an annotation that `@validates` could not look at, without Erlang |

## Compile-time checks

Besides types, the compiler checks that:

- every path of a function that returns a value returns one, and nothing
  follows a `return`;
- variables are declared before use and only used in their block;
- calls have the right number and types of arguments, and only call exported
  functions of other modules;
- pure functions only call pure functions (see [pure functions](pure-functions.md)).
- every `match` covers all values of its type and has no arm that can never
  run, and every `let` pattern without `else` fits all values;
- `?` only returns errors that the function's return type accepts.

It warns about functions that no exported function can reach (not exported
and never called, or only calling each other) and constants that nothing uses. They are still type-checked,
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
