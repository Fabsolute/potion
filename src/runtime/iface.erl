%% The run-time part of Potion's interfaces: a call of an interface's
%% function on a value finds the implementation from the value.
%%
%% A struct's value is a map whose `'__struct__'` is the name of its Elixir
%% module, `'Elixir.Potion.Euro'`; its Potion module is `'Potion.Euro'`.
%%
%% The compiler embeds this module as abstract format (iface.forms, made
%% from this file; tests/beam.rs checks the two agree).
-module('Potion.iface@').
-export([call/3, apply/3, server_call/4, server_cast/3, module/1, iterate/1]).

%% call(Value, Function, OtherArgs): Value's own Function, with Value first.
%% A server (a pid, a registered name, a `{via, ...}` handle) takes it as a
%% `call`, as a server's own `call` is sent: `{Function, Arg1, ...}`. A
%% list, a map that is not a struct, and a stream are values of `Iterable`
%% only: their `iterate` is the compiler's (see iterate/1).
call(#{'__struct__' := S} = Value, Function, Args) ->
    erlang:apply(module(S), Function, [Value | Args]);
call(Value, iterate, []) when is_list(Value); is_map(Value); is_function(Value, 0) ->
    iterate(Value);
call(Server, Function, Args) ->
    server_call(Server, Function, Args, 5000).

%% iterate(Value): the stream of an `Iterable` value. A stream is a fun of
%% no arguments that gives `done` or `{Element, the rest as such a fun}`
%% (lib/Stream.potion). A list gives its elements, a map its `{Key, Value}`
%% pairs in the order of `maps:to_list/1` (the order of a `for` over it), a
%% stream is itself, and a struct gives what its own `iterate` gives.
iterate(#{'__struct__' := S} = Value) ->
    (module(S)):iterate(Value);
iterate(Value) when is_map(Value) ->
    listed(maps:to_list(Value));
iterate(Value) when is_list(Value) ->
    listed(Value);
iterate(Value) when is_function(Value, 0) ->
    Value.

listed(Xs) ->
    fun() ->
        case Xs of
            [] -> done;
            [X | Rest] -> {X, listed(Rest)}
        end
    end.

%% A `call` of an interface `for server`, waiting Timeout milliseconds. A
%% key's server (`{via, M, _}`) goes through M, which retries a call that
%% found it closing.
server_call({via, M, _} = Server, Function, Args, Timeout) ->
    M:'call@'(Server, list_to_tuple([Function | Args]), Timeout);
server_call(Server, Function, Args, Timeout) ->
    gen_server:call(Server, list_to_tuple([Function | Args]), Timeout).

%% A `cast` of an interface `for server`.
server_cast(Server, Function, Args) ->
    gen_server:cast(Server, list_to_tuple([Function | Args])).

%% apply(Struct, Function, Args): Function of the struct whose `__struct__`
%% is Struct (`T.empty()` in `function f<T: Money>(...)`).
apply(S, Function, Args) ->
    erlang:apply(module(S), Function, Args).

%% module('Elixir.Potion.Euro') -> 'Potion.Euro'. (The module may not be
%% loaded yet, so its name may not be an atom yet; one atom per struct.)
module(S) ->
    <<"Elixir.", Rest/binary>> = erlang:atom_to_binary(S, utf8),
    erlang:binary_to_atom(Rest, utf8).
