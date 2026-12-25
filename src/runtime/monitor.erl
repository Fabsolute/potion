%% `monitor(target, key)` and `demonitor(m)` (lib/Core.potion).
%%
%% A monitor is an Erlang monitor whose key is kept in the process
%% dictionary of the process that made it, under {'Potion.monitor@', Ref}.
%% Where that process takes messages (a server's `receive`, a `receive` in
%% a function that `receives Down<K>`), 'down@'/1 turns the Erlang
%% {'DOWN', Ref, process, Pid, Reason} into the Potion message
%% {down, Key, ExitReason}; a DOWN of no Potion monitor stays as it is.
%%
%% The compiler embeds this module as abstract format (monitor.forms, made
%% from this file; tests/beam.rs checks the two agree).
-module('Potion.monitor@').
-export([monitor/2, demonitor/1, link/1, unlink/1, 'down@'/1, 'reason@'/1, 'text@'/1]).

%% `link(target)`: a server is the process running now; one not running
%% ends the caller with noproc, as erlang:link/1 does for a pid that is
%% gone.
link(Target) ->
    case running(Target) of
        undefined -> erlang:exit(noproc);
        Pid -> true = erlang:link(Pid), ok
    end.

%% `unlink(target)`: where exits are trapped (a server with `terminate`),
%% an 'EXIT' of the link already waiting is taken too, so it does not end
%% the server after all.
unlink(Target) ->
    case running(Target) of
        undefined -> ok;
        Pid ->
            true = erlang:unlink(Pid),
            receive
                {'EXIT', Pid, _} -> ok
            after 0 -> ok
            end
    end.

running({via, Module, Name}) -> Module:'lookup@'(Name);
running(Name) when is_atom(Name) -> erlang:whereis(Name);
running(Pid) -> Pid.

%% Target is a pid, a registered name (a supervisor's child: the process
%% registered now, or DOWN with noproc at once), or a server opened per
%% key, {via, Module, Name}.
monitor({via, Module, Name}, Key) ->
    case Module:'lookup@'(Name) of
        undefined ->
            Ref = erlang:make_ref(),
            _ = erlang:put({'Potion.monitor@', Ref}, Key),
            erlang:send(erlang:self(), {'DOWN', Ref, process, Name, noproc}),
            Ref;
        Pid -> monitor(Pid, Key)
    end;
monitor(Target, Key) ->
    Ref = erlang:monitor(process, Target),
    _ = erlang:put({'Potion.monitor@', Ref}, Key),
    Ref.

%% No message of this monitor comes after: one already waiting is dropped.
demonitor(Ref) ->
    _ = erlang:demonitor(Ref, [flush]),
    _ = erlang:erase({'Potion.monitor@', Ref}),
    ok.

'down@'({'DOWN', Ref, process, _, Reason} = Msg) when is_reference(Ref) ->
    case erlang:erase({'Potion.monitor@', Ref}) of
        undefined -> Msg;
        Key -> {down, Key, reason(Reason)}
    end;
'down@'(Msg) -> Msg.

%% ExitReason = #normal | #shutdown | #noproc | Crash(string), which is
%% {crash, Text}; also what a server's `terminate` gets.
'reason@'(Reason) -> reason(Reason).

reason(normal) -> normal;
reason(shutdown) -> shutdown;
reason({shutdown, _}) -> shutdown;
reason(noproc) -> noproc;
reason(noconnection) -> noproc;
%% An error with its stack trace: the error alone.
reason({Error, [Frame | _]}) when is_tuple(Frame) -> crash(Error);
reason(Other) -> crash(Other).

crash(Term) -> {crash, 'text@'(Term)}.

%% The text of an error: the string of `raise`, an Elixir exception's
%% message, the reason of a failed call ({noproc, {gen_server, call, ...}}
%% gives "noproc"), or the term as Erlang writes it. `try` gives it too.
'text@'(Text) when is_binary(Text) -> Text;
'text@'(#{'__exception__' := true} = E) ->
    try 'Elixir.Exception':message(E) of
        Message when is_binary(Message) -> Message;
        _ -> format(E)
    catch _:_ -> format(E)
    end;
'text@'({Why, {gen_server, call, _}}) -> 'text@'(Why);
%% An error with its stack trace (a server's crash): the error alone.
'text@'({Error, [Frame | _]}) when is_tuple(Frame) -> 'text@'(Error);
'text@'(Term) -> format(Term).

format(Term) -> unicode:characters_to_binary(io_lib:format("~0tp", [Term])).
