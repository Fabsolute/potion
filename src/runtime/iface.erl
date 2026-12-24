%% The run-time part of Potion's interfaces: a call of an interface's
%% function on a value finds the implementation from the value.
%%
%% A struct's value is a map whose `'__struct__'` is the name of its Elixir
%% module, `'Elixir.Potion.Euro'`; its Potion module is `'Potion.Euro'`.
%%
%% The compiler embeds this module as abstract format (iface.forms, made
%% from this file; tests/beam.rs checks the two agree).
-module('Potion.iface@').
-export([call/3, apply/3, module/1]).

%% call(Value, Function, OtherArgs): Value's own Function, with Value first.
call(#{'__struct__' := S} = Value, Function, Args) ->
    erlang:apply(module(S), Function, [Value | Args]).

%% apply(Struct, Function, Args): Function of the struct whose `__struct__`
%% is Struct (`T.empty()` in `function f<T: Money>(...)`).
apply(S, Function, Args) ->
    erlang:apply(module(S), Function, Args).

%% module('Elixir.Potion.Euro') -> 'Potion.Euro'. (The module may not be
%% loaded yet, so its name may not be an atom yet; one atom per struct.)
module(S) ->
    <<"Elixir.", Rest/binary>> = erlang:atom_to_binary(S, utf8),
    erlang:binary_to_atom(Rest, utf8).
