%% What the run-time modules written in Potion (`module "Potion.num@"` in
%% lib/) cannot write themselves, called through `extern module
%% "Potion.erlang@"`: a failure taken whole (class, reason and stack, which
%% `try` turns into text) and raised again as it was, an exit message
%% taken out of the mailbox, and the order of any two values.
%%
%% Keep attempt/1 and reraise/1 as they are: database packages
%% (packages/postgres) call them through `erlang:apply`.
%%
%% The compiler embeds this module as abstract format (erlang.forms, made
%% from this file; tests/beam.rs checks the two agree).
-module('Potion.erlang@').
-export([attempt/1, reraise/1, take_exit/1, less/2]).

%% `{ok, Value}` of `Work()`, or `{error, {Class, Reason, Stack}}`.
attempt(Work) ->
    try Work() of
        Value -> {ok, Value}
    catch
        Class:Reason:Stack -> {error, {Class, Reason, Stack}}
    end.

%% A failure of attempt/1, raised again with its own stack.
reraise({Class, Reason, Stack}) -> erlang:raise(Class, Reason, Stack).

%% Takes `{'EXIT', Pid, _}` out of the mailbox, if it is there.
take_exit(Pid) ->
    receive
        {'EXIT', Pid, _} -> ok
    after 0 -> ok
    end.

%% Whether A comes before B in the order of Erlang terms (Potion orders
%% numbers and strings, not `unknown` values).
less(A, B) -> A < B.
