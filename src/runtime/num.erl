%% The run-time part of `<T: number>`: arithmetic on a `T`, which may be an
%% `int`, an `int64` or a `float`. The first argument says which: `0`, `int64`
%% or `0.0` (the compiler passes it to each function with such a `T`).
%%
%% The compiler embeds this module as abstract format (num.forms, made from
%% this file; tests/beam.rs checks the two agree).
-module('Potion.num@').
-export([add/3, sub/3, mul/3, divide/3, neg/2, from/2, to_int/1, to_int64/1]).

add(T, A, B) -> fit(T, A + B).
sub(T, A, B) -> fit(T, A - B).
mul(T, A, B) -> fit(T, A * B).

%% `/` divides floats, and integers as `div`.
divide(T, A, B) when is_float(T) -> A / B;
divide(T, A, B) -> fit(T, A div B).

neg(T, A) -> fit(T, -A).

%% A number (a literal, or a cast `x as T`) as a `T`.
from(T, X) when is_float(T) -> float(X);
from(T, X) when is_float(X) -> fit(T, trunc(X));
from(T, X) -> fit(T, X).

%% `x as int` and `x as int64` of a `T`.
to_int(X) when is_float(X) -> trunc(X);
to_int(X) -> X.

to_int64(X) -> fit(int64, to_int(X)).

%% An `int64` stays in 64 bits.
fit(int64, V) when V >= -9223372036854775808, V =< 9223372036854775807 -> V;
fit(int64, _) -> erlang:error(int_overflow);
fit(_, V) -> V.
