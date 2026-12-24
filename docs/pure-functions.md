# Pure functions and native code

A `pure` function has no side effects and only computes with numbers and
booleans. The compiler turns pure functions into Rust, builds them into a
NIF (native implemented function) with [rustler](https://github.com/rusterlium/rustler),
and loads it when the module loads.

```potion
module Pure {
    export pure function add(x: int64, y: int64): int64 {
        return x + y;
    }

    export pure function sum_to(n: int64): int64 {
        if n == 0 {
            return 0;
        }
        return n + sum_to(n - 1);
    }

    // A self tail call: becomes a loop in Rust.
    export pure function sum_acc(n: int64, acc: int64): int64 {
        if n == 0 {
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
- Pure functions use `int64`, `float` and `bool`. They cannot use `int`
  (unbounded integers), `atom`, `string`, lists, tuples, maps, atom literal
  types or unions, cannot use `match` or `?`, cannot be generic, and cannot
  call extern functions. The conditional `c ? a : b` works, without
  `raise` on a side: `return x < 0 ? 0 : x;`.

```potion
// error: pure function `f` cannot call non-pure function `g`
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
  `.beam`. Errors are raised from the NIF exactly as the BEAM would raise
  them:
  - `int64` overflow, or an argument that does not fit in 64 bits:
    `int_overflow`;
  - division by zero, or a float result that is not finite: `badarith`;
  - an argument of the wrong type (`1.5` for an `int64`): `badarg`;
  - the NIF could not be loaded: `{potion_nif_not_loaded, Module}`.
- A self tail call becomes a loop in Rust, so `sum_acc(1000000, 0)` uses no
  stack. `sum_to(1000000)` is not a tail call and raises
  `recursion_limit` (see the next point).
- Calls are counted only in functions that are part of a call cycle
  (recursive functions). When recursion passes 1000 levels or one call makes
  more than 100,000 function calls, the call is restarted on a dirty CPU
  scheduler with a 512 MB stack and no call limit, so it does not block the
  normal schedulers. Non-tail recursion deeper than 100,000 levels raises
  `recursion_limit` instead of crashing the VM. Functions that cannot reach a
  recursive function never hit the limits and are plain NIFs.
- `'Potion.Module':'$potion_native'()` returns whether the NIF is loaded.

## BEAM fallback and `no_nif`

- `--beam-fallback` (or `beam_fallback = true` in `potion.toml`) also compiles
  every pure function to BEAM code (`f$beam`). When Rust cannot produce the
  result (the cases above), the NIF returns `'$potion_fallback'` and the call
  runs again in the BEAM copy. Without a loaded NIF everything runs on the
  BEAM.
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
- Parameters and results are the types pure functions have: `int64` is `i64`,
  `float` is `f64`, `bool` is `bool`. Type parameters and `unchecked` are not
  allowed; Rust's compiler checks every call.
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
- They need the NIF, so a program that calls one does not compile with
  `--no-nif`, `no_nif = true`, `--beam-fallback` or `beam_fallback = true`;
  the error names the setting. A declaration that is never called is fine.

Example: [examples/rust](../examples/rust) (std, the `libm` crate and
`src/geometry.rs`).

## Performance

The NIF wins clearly once numbers pass the BEAM's small integer range
(about 2^59), where the BEAM switches to bignums.
[examples/Crypto.potion](../examples/Crypto.potion), run with
`./bench/crypto.sh` (Apple Silicon, OTP 29, per call):

| Work | NIF | BEAM | Speed-up |
|---|---|---|---|
| `mulmod` (61-bit) | 0.4 µs | 5.0 µs | ~12x |
| `powmod` (61-bit exponent) | 21 µs | 247 µs | ~11x |
| `rsa_encrypt` | 5.4 µs | 57 µs | ~11x |
| `rsa_decrypt` | 33 µs | 352 µs | ~11x |
| `is_prime(2^61-1)` | 227 µs | 1990 µs | ~9x |
| `next_prime(10^12)` | 239 µs | 278 µs | ~1.2x |
| `dh_agree` | 95 µs | 976 µs | ~10x |

With small numbers the gap is small: `fib(20)` 200 times takes 6 ms as a NIF
and 8 ms on the BEAM.
