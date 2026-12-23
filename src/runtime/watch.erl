%% `potion start --watch`: loads the code of each new build into the running
%% system. `potion` writes the new files into the code path, then sends one
%% line on standard input per build:
%%   {reload, [Module], From, To}.
%% the modules whose files changed and potion.toml's version before and
%% now (normalized binaries, as `migrate` blocks name them). The end of
%% standard input (`potion` stopped) stops the system.
%%
%% For each build: the servers of the changed modules are suspended, the
%% code from the build before is purged (processes still running it, such
%% as `spawn`ed ones from two builds ago, are closed), the new code is
%% loaded, and each server's state is converted (src/runtime/migrate.erl);
%% a server whose state cannot be converted is restarted by its supervisor.
%% A changed supervisor starts its new children and stops the removed ones;
%% the others are untouched.
%%
%% The compiler embeds this module as abstract format (watch.forms, made
%% from this file; tests/beam.rs checks the two agree).
-module('Potion.watch@').
-export([start/0, reload/3]).

start() ->
    spawn(fun read/0),
    ok.

read() ->
    case io:get_line(standard_io, '') of
        eof -> erlang:halt(0);
        {error, _} -> erlang:halt(0);
        Line ->
            case parse(Line) of
                {ok, {reload, Mods, From, To}} ->
                    try reload(Mods, From, To)
                    catch Class:Reason:Stack -> say("update failed: ~tp~n", [{Class, Reason, Stack}])
                    end;
                _ -> say("unknown request: ~ts", [Line])
            end,
            read()
    end.

parse(Line) ->
    case erl_scan:string(unicode:characters_to_list(Line)) of
        {ok, Tokens, _} -> erl_parse:parse_term(Tokens);
        E -> E
    end.

say(Format, Args) -> io:format(standard_error, Format, Args).

reload(Mods, From, To) ->
    Loaded = [M || M <- Mods, code:is_loaded(M) =/= false],
    Dir = case 'Potion.migrate@':key(To) < 'Potion.migrate@':key(From) of
              true -> down;
              false -> up
          end,
    %% What the code before says about its states: gone once it is replaced.
    Old = maps:from_list([{M, M:'$potion_state'()} || M <- Loaded, erlang:function_exported(M, '$potion_state', 0)]),
    Servers = [{P, M} || P <- erlang:processes(), {M, init, 1} <- [initial_call(P)], lists:member(M, Loaded)],
    Sups = [{P, S} || P <- erlang:processes(), {supervisor, S, 1} <- [initial_call(P)], lists:member(S, Loaded)],
    Suspended = [{P, M} || {P, M} <- Servers, ok =:= attempt(fun() -> sys:suspend(P) end)],
    %% Going back: the newer code (still loaded) knows the blocks.
    Down = [{P, M, down(P, M, From, To)} || Dir =:= down, {P, M} <- Suspended],
    Closed = lists:usort([P || M <- Loaded, P <- erlang:processes(), erlang:check_process_code(P, M)]),
    [code:purge(M) || M <- Loaded],
    Failed = [{M, Why} || M <- Loaded, {error, Why} <- [code:load_file(M)]],
    [say("~s did not load (~tp): the code before keeps running~n", [name(M), Why]) || {M, Why} <- Failed],
    case Closed of
        [] -> ok;
        _ -> say("closed ~b process(es) still running the code from two builds ago~n", [length(Closed)])
    end,
    Results = [{M, server(P, M, Dir, From, To, Old, proplists:get_value(P, [{Q, R} || {Q, _, R} <- Down], ok))}
               || {P, M} <- Suspended],
    report(Results),
    [supervisor_changed(P, S) || {P, S} <- Sups],
    New = [M || M <- Mods, not lists:member(M, Loaded)],
    Changed = [name(M) || M <- Loaded -- [F || {F, _} <- Failed], not internal(M)] ++ [name(M) || M <- New, not internal(M)],
    case Changed of
        [] -> ok;
        _ -> say("updated: ~ts~n", [lists:join(", ", Changed)])
    end,
    ok.

attempt(F) ->
    try F() catch Class:Reason -> {error, {Class, Reason}} end.

resume(P) -> attempt(fun() -> sys:resume(P) end).

initial_call(P) ->
    try proc_lib:translate_initial_call(P) catch _:_ -> none end.

%% Going back, before the older code is loaded: the newer code converts.
down(P, M, From, To) ->
    try
        S = sys:get_state(P),
        case 'Potion.migrate@':convert(M, down, From, To, S, keep) of
            {ok, S2} -> sys:replace_state(P, fun(_) -> S2 end), ok;
            {error, Why} -> {restart, Why}
        end
    catch _:Reason -> {restart, Reason}
    end.

%% One server, suspended, after the new code is loaded.
server(P, M, Dir, From, To, Old, DownResult) ->
    Plan = case DownResult of
               ok when Dir =:= down -> {convert, To};
               ok -> plan(P, M, From, To, Old);
               Problem -> Problem
           end,
    case Plan of
        {convert, Since} ->
            case attempt(fun() -> sys:change_code(P, M, undefined, {potion, Since, To}) end) of
                ok ->
                    resume(P),
                    %% A function value made by the old code: gone at the next purge.
                    case erlang:check_process_code(P, M) of
                        true -> restart(P, M, function_value);
                        false -> kept
                    end;
                Error ->
                    resume(P),
                    restart(P, M, Error)
            end;
        {restart, Why} ->
            resume(P),
            restart(P, M, Why)
    end.

plan(P, M, From, To, Old) ->
    case maps:is_key(M, Old) andalso erlang:function_exported(M, '$potion_state', 0) of
        false -> {convert, From};
        true ->
            case 'Potion.migrate@':plan(M, up, From, To, Old, sys:get_state(P)) of
                ok -> {convert, From};
                Restart -> Restart
            end
    end.

%% By its supervisor, from its initial state; a server without one stops.
restart(P, M, Why) ->
    case supervisor_of(P) of
        {Sup, Id} ->
            _ = supervisor:terminate_child(Sup, Id),
            case supervisor:restart_child(Sup, Id) of
                {ok, _} -> {restarted, Why};
                {ok, _, _} -> {restarted, Why};
                Error -> {stopped, {Why, Error}}
            end;
        none ->
            exit(P, kill),
            say("~s ~p stopped: its state could not be kept (~ts) and it has no supervisor to restart it~n",
                [name(M), P, why(Why)]),
            {stopped, Why}
    end.

supervisor_of(P) ->
    try
        {dictionary, D} = erlang:process_info(P, dictionary),
        [Parent | _] = proplists:get_value('$ancestors', D),
        Sup = case is_atom(Parent) of true -> whereis(Parent); false -> Parent end,
        case [Id || {Id, Child, _, _} <- supervisor:which_children(Sup), Child =:= P] of
            [Id] -> {Sup, Id};
            _ -> none
        end
    catch _:_ -> none
    end.

report(Results) ->
    ByModule = lists:foldl(fun({M, R}, Acc) -> maps:update_with(M, fun(L) -> [R | L] end, [R], Acc) end, #{}, Results),
    maps:foreach(
      fun(M, Rs) ->
              Kept = length([kept || kept <- Rs]),
              Restarted = [W || {restarted, W} <- Rs],
              case Kept of
                  0 -> ok;
                  _ -> say("~s: state kept (~b server(s))~n", [name(M), Kept])
              end,
              case Restarted of
                  [] -> ok;
                  [W | _] -> say("~s: restarted ~b server(s) from the initial state (~ts)~n", [name(M), length(Restarted), why(W)])
              end
      end, ByModule).

%% A changed supervisor: new children start, removed ones stop. Its
%% code_change takes the new specs of the children it has (and adds new
%% ones without starting them).
supervisor_changed(Sup, S) ->
    try
        Running = [Id || {Id, _, _, _} <- supervisor:which_children(Sup)],
        ok = sys:suspend(Sup),
        _ = sys:change_code(Sup, S, undefined, []),
        ok = sys:resume(Sup),
        {dictionary, D} = erlang:process_info(Sup, dictionary),
        case lists:keyfind('$potion_prefix', 1, D) of
            {_, Prefix} -> children_changed(Sup, S, Prefix, Running);
            false -> ok %% a run-time supervisor (a keyed entry's pool)
        end
    catch Class:Reason -> say("~s: its children could not be updated: ~tp~n", [name(S), {Class, Reason}])
    end.

children_changed(Sup, S, Prefix, Running) ->
    {ok, {_, Specs}} = S:init(Prefix),
    SpecIds = [maps:get(id, Spec) || Spec <- Specs],
    [begin
         _ = supervisor:terminate_child(Sup, Id),
         _ = supervisor:delete_child(Sup, Id),
         say("~s: stopped child ~s~n", [name(S), Id])
     end || Id <- Running, not lists:member(Id, SpecIds)],
    [case start(Sup, Spec) of
         ok -> say("~s: started child ~s~n", [name(S), maps:get(id, Spec)]);
         Error -> say("~s: child ~s did not start: ~tp~n", [name(S), maps:get(id, Spec), Error])
     end || Spec <- Specs, not lists:member(maps:get(id, Spec), Running)],
    ok.

start(Sup, #{id := Id} = Spec) ->
    case supervisor:restart_child(Sup, Id) of
        {ok, _} -> ok;
        {ok, _, _} -> ok;
        {error, not_found} ->
            case supervisor:start_child(Sup, Spec) of
                {ok, _} -> ok;
                {ok, _, _} -> ok;
                Error -> Error
            end;
        Error -> Error
    end.

name(M) ->
    case atom_to_binary(M) of
        <<"Potion.", Rest/binary>> -> Rest;
        B -> B
    end.

%% Run-time and native-code modules are not named in the report.
internal(M) ->
    N = atom_to_binary(M),
    binary:match(N, <<"@">>) =/= nomatch.

why({potion_migrate, Why}) -> why(Why);
why({error, {potion_migrate, Why}}) -> why(Why);
why({field, F, Why}) -> io_lib:format("field `~s`: ~ts", [F, why(Why)]);
why({_Mod, field, F, Why}) -> io_lib:format("field `~s`: ~ts", [F, why(Why)]);
why({type_changed, Old, New}) -> io_lib:format("its type changed from `~s` to `~s` with no `upgrade`", [Old, New]);
why(no_default) -> "a new field without a default";
why({missing_field, F}) -> io_lib:format("a `migrate` block needs the field `~s`, which the running state does not have", [F]);
why(function_value) -> "the state holds a function value";
why({unsupported_version, V}) -> io_lib:format("no `migrate` block starts at or before ~s", [V]);
why({no_way_back, A, B}) -> io_lib:format("the block from ~s to ~s has no `downgrade`", [B, A]);
why({no_way, A, B}) -> io_lib:format("no block leads from ~s to ~s", [A, B]);
why({Mod, Why}) when is_atom(Mod) -> why(Why);
why(Other) -> io_lib:format("~tp", [Other]).
