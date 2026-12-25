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
-export([attempt/1, reraise/1, take_exit/1, less/2, send_after/3, relay/0, relay_loop/0]).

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

%% `send_after` to a server: `erlang:send_after` takes a pid or a name of
%% this node, not `{Name, Node}`. One of this node goes by its name; one of
%% another node through this node's relay, with a timer of its own that
%% `cancel_timer` cancels as any other.
send_after(Ms, {Name, Node}, Msg) when is_atom(Name), Node =:= node() ->
    erlang:send_after(Ms, Name, Msg);
send_after(Ms, {Name, Node} = Dest, Msg) when is_atom(Name), is_atom(Node) ->
    erlang:start_timer(Ms, relay(), {'Potion.send@', Dest, Msg});
send_after(Ms, Dest, Msg) ->
    erlang:send_after(Ms, Dest, Msg).

%% The relay, registered as 'Potion.relay@', started when first needed. It
%% keeps nothing, and goes on in the newest code of this module.
relay() ->
    case whereis('Potion.relay@') of
        undefined ->
            P = spawn(fun relay_loop/0),
            try register('Potion.relay@', P) of
                true -> P
            catch
                error:badarg -> exit(P, kill), relay()
            end;
        P -> P
    end.

relay_loop() ->
    receive
        {timeout, _, {'Potion.send@', Dest, Msg}} -> erlang:send(Dest, Msg);
        _ -> ok
    end,
    'Potion.erlang@':relay_loop().
