%% `potion start --watch`: loads the code of each new build into the running
%% system. `potion` writes the new files into the code path, then sends one
%% line on standard input per build:
%%   {reload, [Module], From, To}.
%% the modules whose files changed and potion.toml's version before and
%% now (normalized binaries, as `migrate` blocks name them). The end of
%% standard input (`potion` stopped) stops the system.
%%
%% For each build: the servers of the changed modules are waited for, if
%% busy (one that stays busy is restarted), and suspended, the
%% code from the build before is purged (processes still running it, such
%% as `spawn`ed ones from two builds ago, are closed), the new code is
%% loaded, and each server's state is converted (`Potion.migrate@`, lib/Core.potion);
%% a server whose state cannot be converted is restarted by its supervisor.
%% A changed supervisor starts its new children and stops the removed ones;
%% the others are untouched.
%%
%% `bin/<name> update` (src/release/potion_update.erl) uses it too: it loads
%% this module into the running system, asks `inspect/2` for the states and
%% for processes still on old code, and then runs `update/1`, where OTP's
%% release_handler loads the code instead.
%%
%% The compiler embeds this module as abstract format (watch.forms, made
%% from this file; tests/beam.rs checks the two agree).
-module('Potion.watch@').
-export([start/0, reload/3, inspect/2, update/1, why/1]).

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

%% Messages: on standard error (`--watch`), or kept for `update/1`'s
%% answer and logged.
say(Format, Args) ->
    case get('$potion_said') of
        undefined -> io:format(standard_error, Format, Args);
        Said ->
            Text = unicode:characters_to_binary(io_lib:format(Format, Args)),
            logger:notice("~ts", [Text]),
            put('$potion_said', [Text | Said])
    end.

reload(Mods, From, To) ->
    Loaded = [M || M <- Mods, code:is_loaded(M) =/= false],
    Load = fun() ->
                   Closed = lists:usort([P || M <- Loaded, P <- erlang:processes(), erlang:check_process_code(P, M)]),
                   [code:purge(M) || M <- Loaded],
                   Failed = [{M, Why} || M <- Loaded, {error, Why} <- [code:load_file(M)]],
                   [say("~s did not load (~tp): the code before keeps running~n", [name(M), Why]) || {M, Why} <- Failed],
                   case Closed of
                       [] -> ok;
                       _ -> say("closed ~b process(es) still running the code from two builds ago~n", [length(Closed)])
                   end,
                   {ok, [F || {F, _} <- Failed]}
           end,
    {ok, Failed} = change(Loaded, From, To, Load,
                          #{caller => none, wait => 10000, busy => restart,
                            tell => fun say/2, agree => fun(_) -> {ok, #{}} end}),
    New = [M || M <- Mods, not lists:member(M, Loaded)],
    Changed = [name(M) || M <- Loaded -- Failed, not internal(M)] ++ [name(M) || M <- New, not internal(M)],
    case Changed of
        [] -> ok;
        _ -> say("updated: ~ts~n", [lists:join(", ", Changed)])
    end,
    ok.

%% The servers of Mods (with a copy of each state), and the processes that
%% still run old code of any Potion module (from the update before). A
%% busy server is waited for, `wait` milliseconds or `infinity`, while
%% `caller` lives; `busy` has those that did not answer in time.
inspect(Mods, #{caller := Caller, wait := Wait}) ->
    {Servers, Busy} = states(servers(Mods), deadline(Wait), Caller, fun(F, Args) -> io:format(F, Args) end),
    Potion = [M || {M, _} <- code:all_loaded(), is_potion(M), erlang:check_old_code(M)],
    OldCode = [{P, [M || M <- Potion, erlang:check_process_code(P, M)]} || P <- erlang:processes()],
    #{servers => Servers, busy => Busy, old_code => [{P, Ms} || {P, Ms} <- OldCode, Ms =/= []]}.

servers(Mods) ->
    [{P, M} || P <- erlang:processes(), {M, init, 1} <- [initial_call(P)], lists:member(M, Mods)].

deadline(infinity) -> infinity;
deadline(Ms) -> now_ms() + Ms.

now_ms() -> erlang:monotonic_time(millisecond).

left(infinity) -> infinity;
left(Deadline) -> max(0, Deadline - now_ms()).

%% {[{Pid, Module, State}], Busy}, once every server answered or at the
%% deadline: Busy are the [{Pid, Module}] that did not. The servers go on working
%% meanwhile. Each is asked once, by a process of its own.
states(Servers, Deadline, Caller, Tell) ->
    Asked = maps:from_list([{element(2, spawn_monitor(fun() -> exit({state, sys:get_state(P, infinity)}) end)), {P, M}}
                            || {P, M} <- Servers]),
    Alive = watch_caller(Caller),
    try states(Asked, Deadline, Alive, Tell, now_ms() + 1000, [])
    after unwatch_caller(Alive)
    end.

states(Asked, _, _, _, _, Got) when map_size(Asked) =:= 0 -> {Got, []};
states(Asked, Deadline, Alive, Tell, TellAt, Got) ->
    Wait = min(left(Deadline), left(TellAt)), %% (a number is less than `infinity`)
    receive
        {'DOWN', Ref, process, _, Why} when is_map_key(Ref, Asked) ->
            {{P, M}, Rest} = maps:take(Ref, Asked),
            %% Another reason: the server ended meanwhile.
            More = case Why of {state, State} -> [{P, M, State}]; _ -> [] end,
            states(Rest, Deadline, Alive, Tell, TellAt, More ++ Got);
        {'DOWN', Alive, process, _, _} -> exit(caller_gone)
    after Wait ->
            Busy = maps:values(Asked),
            case left(Deadline) of
                0 -> [erlang:demonitor(Ref, [flush]) || Ref <- maps:keys(Asked)], {Got, Busy};
                _ -> Tell("waiting for busy servers: ~ts~n", [counted(Busy)]),
                     states(Asked, Deadline, Alive, Tell, infinity, Got)
            end
    end.

watch_caller(none) -> none;
watch_caller(Caller) -> erlang:monitor(process, Caller).

unwatch_caller(none) -> true;
unwatch_caller(Ref) -> erlang:demonitor(Ref, [flush]).

%% `Cart (2 server(s)), Counter (1 server(s))`
counted(Servers) ->
    ByModule = lists:foldl(fun({_, M}, Acc) -> maps:update_with(M, fun(N) -> N + 1 end, 1, Acc) end, #{}, Servers),
    lists:join(", ", [io_lib:format("~s (~b server(s))", [name(M), N]) || {M, N} <- lists:sort(maps:to_list(ByModule))]).

%% Suspends every server of Mods, or none: {ok, [{Pid, Module}], Forced,
%% Late}, or {error, Why} with all of them running.
%%
%% A busy server is waited for while no other is suspended: one it calls
%% could not answer, and the `call` would time out. For the same reason
%% a server that is busy again when it should be suspended lets all go on
%% before the next try, within less than a `call`'s 5 seconds.
%%
%% Those still busy after `wait` are Late ([{Finisher, Pid, Module}], see
%% finisher/2) when `busy` is `later`, restarted when it is `restart`, and
%% an error when it is `stop`.
%%
%% `agree` sees the states no server can change any more, before the code
%% is loaded ({Pid, Module, State}, and {Pid, Module} for one that is
%% late): {ok, Forced} (the servers to restart, with why) or {error, Why}.
hold(Mods, #{wait := Wait} = How) ->
    hold(Mods, How, deadline(Wait), 1000, []).

hold(Mods, #{caller := Caller, tell := Tell} = How, Deadline, Pause, Late) ->
    %% An idle server has time to answer, whatever is left.
    Until = case Deadline of infinity -> infinity; _ -> max(Deadline, now_ms() + 500) end,
    case states(servers(Mods) -- Late, Until, Caller, Tell) of
        {_, []} ->
            case hold_all(Mods, How, Late) of
                {busy, Busy} ->
                    case left(Deadline) of
                        0 -> still_busy(Mods, How, Busy, Late);
                        Left ->
                            timer:sleep(min(Left, Pause)),
                            hold(Mods, How, Deadline, min(Pause * 2, 30000), Late)
                    end;
                Done -> Done
            end;
        {_, Busy} -> still_busy(Mods, How, Busy, Late)
    end.

still_busy(_, #{busy := stop}, Busy, _) -> {error, {busy, Busy}};
still_busy(Mods, #{busy := restart} = How, Busy, _) ->
    report([{M, restart(P, M, busy)} || {P, M} <- Busy]),
    hold(Mods, How);
still_busy(Mods, #{busy := later} = How, Busy, Late) ->
    %% One without the way to suspend it before its other messages (it
    %% should not exist: the code this update replaces makes it).
    case [S || {P, _} = S <- Busy, urgent(P) =:= none, is_process_alive(P)] of
        [] -> hold(Mods, How, now_ms(), 0, Busy ++ Late);
        No -> {error, {busy, No}}
    end.

hold_all(Mods, #{agree := Agree}, Late) ->
    case attempt(fun() -> Agree(Late) end) of
        {ok, Forced} ->
            case hold_all(Mods, Agree, Late, [], Forced) of
                {ok, Held, All} -> {ok, Held, All, [{finisher(P, urgent(P)), P, M} || {P, M} <- Late]};
                Other -> Other
            end;
        {error, Why} -> {error, Why}
    end.

%% Servers that start meanwhile are suspended too.
hold_all(Mods, Agree, Late, Held, Forced) ->
    case (servers(Mods) -- Late) -- Held of
        [] -> {ok, Held, Forced};
        New ->
            Tried = suspend(New),
            Now = [{P, M} || {P, M, ok} <- Tried],
            All = Now ++ Held,
            case [{P, M} || {P, M, busy} <- Tried] of
                [] ->
                    States = [{P, M, S} || {P, M} <- Now, {ok, S} <- [attempt_ok(fun() -> sys:get_state(P) end)]],
                    case attempt(fun() -> Agree(States) end) of
                        {ok, More} -> hold_all(Mods, Agree, Late, All, maps:merge(Forced, More));
                        {error, Why} -> release(All), {error, Why}
                    end;
                Busy -> release(All), {busy, Busy}
            end
    end.

%% Where a message comes before all that wait in the server's mailbox
%% (made by the generated `init/1`), or `none`.
urgent(P) ->
    case erlang:process_info(P, dictionary) of
        {dictionary, D} -> proplists:get_value('$potion_urgent', D, none);
        undefined -> none
    end.

%% A process that suspends the busy server P as soon as its work ends, and
%% then runs the function it is sent as {go, Fun} (the new code is loaded:
%% the server's state is converted), or on `stop` only lets it go on.
%% The request is in P's mailbox when this returns, before every other
%% message there: P handles none with the new code and its old state.
finisher(P, Urgent) ->
    Me = self(),
    {W, Started} =
        spawn_monitor(
          fun() ->
                  Caller = erlang:monitor(process, Me),
                  Server = erlang:monitor(process, P),
                  Asked = make_ref(),
                  Urgent =:= none orelse erlang:send(Urgent, {system, {self(), Asked}, suspend}, [priority]),
                  Me ! {suspending, self()},
                  receive
                      {go, Fun} ->
                          receive
                              {Asked, _} -> put('$potion_said', []), Fun();
                              {'DOWN', Server, process, _, _} -> ok
                          end;
                      stop -> attempt(fun() -> sys:resume(P, infinity) end);
                      {'DOWN', Caller, process, _, _} -> attempt(fun() -> sys:resume(P, infinity) end)
                  end
          end),
    receive {suspending, W} -> ok; {'DOWN', Started, process, _, _} -> ok end,
    erlang:demonitor(Started, [flush]),
    W.

%% All at once: [{Pid, Module, ok | busy | gone}].
suspend(Servers) ->
    Me = self(),
    Tag = make_ref(),
    [spawn(fun() ->
                   Result = try sys:suspend(P, 4000)
                            catch exit:{timeout, _} -> busy; _:_ -> gone
                            end,
                   Me ! {Tag, P, Result},
                   %% The request is still in its mailbox: this one comes
                   %% right after it, or the server would stay suspended.
                   Result =:= busy andalso attempt(fun() -> sys:resume(P, infinity) end)
           end) || {P, _} <- Servers],
    [receive {Tag, P, Result} -> {P, M, Result} end || {P, M} <- Servers].

%% Lets the servers go on, without waiting for one that is busy at once.
release(Servers) ->
    [spawn(fun() -> attempt(fun() -> sys:resume(P, infinity) end) end) || {P, _} <- Servers],
    ok.

is_potion(M) ->
    case atom_to_binary(M) of
        <<"Potion.", _/binary>> -> true;
        _ -> false
    end.

attempt_ok(F) ->
    try {ok, F()} catch _:_ -> error end.

%% `bin/<name> update`, in the running system: Spec has mods (the changed
%% modules that are loaded), from and to (versions), release (the
%% unpacked release to install), wait (how long to wait for busy servers),
%% busy (what then: see hold/2),
%% planner (a process of the update's: gives {Ref, [{Pid, Why}]}, the
%% servers that would lose their state, for {plan, Pid, Ref, States}) and
%% allow_restart. Gives {ok, Messages}, {untouched, Why, Messages} (every
%% server runs on as before) or {error, Why, Messages}; the release is
%% made permanent only after every state is converted.
update(#{mods := Mods, from := From, to := To, release := Vsn, wait := Wait, busy := Busy, planner := Planner, allow_restart := Allow} = Spec) ->
    Output = group_leader(),
    %% Logged by the system itself, not on `update`'s output.
    case whereis(user) of
        undefined -> ok;
        User -> group_leader(User, self())
    end,
    put('$potion_said', []),
    Load = fun() ->
                   %% `install => fail`: tests only.
                   Install = case maps:get(install, Spec, real) of
                                 fail -> {error, test_install_failed};
                                 real -> release_handler:install_release(Vsn)
                             end,
                   case Install of
                       {ok, _, _} -> {ok, []};
                       {error, Why} -> {error, Why}
                   end
           end,
    Result = try change(Mods, From, To, Load,
                        #{caller => Planner, wait => Wait, busy => Busy,
                          tell => fun(F, Args) -> io:format(Output, F, Args) end,
                          agree => fun(States) -> planned(Planner, Allow, States) end})
             catch
                 exit:caller_gone -> {untouched, caller_gone};
                 Class:Reason -> {error, {Class, Reason}}
             end,
    Said = lists:reverse(erase('$potion_said')),
    case Result of
        {ok, _} ->
            case release_handler:make_permanent(Vsn) of
                ok -> {ok, Said};
                {error, Why} -> {error, {make_permanent, Why}, Said}
            end;
        {untouched, Why} ->
            _ = release_handler:remove_release(Vsn),
            {untouched, Why, Said};
        {error, Why} -> {error, Why, Said}
    end.

planned(Planner, Allow, States) ->
    Ref = erlang:monitor(process, Planner),
    Planner ! {plan, self(), Ref, States},
    receive
        {Ref, Restarts} ->
            erlang:demonitor(Ref, [flush]),
            case Restarts =:= [] orelse Allow of
                true -> {ok, maps:from_list(Restarts)};
                false -> {error, {restart, [{M, Why} || {P, Why} <- Restarts, S <- States, element(1, S) =:= P, M <- [element(2, S)]]}}
            end;
        {'DOWN', Ref, process, _, _} -> {error, caller_gone}
    end.

%% Suspends the servers of the loaded modules Mods, loads the new code
%% (Load), converts each state and resumes them; changed supervisors get
%% their new children. How: see hold/2. {untouched, Why} when they could
%% not all be suspended, or `agree` said no.
change(Mods, From, To, Load, How) ->
    case hold(Mods, How) of
        {ok, Suspended, Forced, Late} -> changed(Mods, From, To, Load, Suspended, Forced, Late);
        {error, Why} -> {untouched, Why}
    end.

%% Forced: servers to restart instead. Late: busy ones, which go on in the
%% code before until their work ends (never when going back: only the code
%% that is replaced could convert their states).
changed(Mods, From, To, Load, Suspended, Forced, Late) ->
    try
        Dir = case 'Potion.migrate@':key(To) < 'Potion.migrate@':key(From) of
                  true -> down;
                  false -> up
              end,
        %% What the code before says about its states: gone once it is replaced.
        Old = maps:from_list([{M, M:'$potion_state'()} || M <- Mods, erlang:function_exported(M, '$potion_state', 0)]),
        Sups = [{P, S} || P <- erlang:processes(), {supervisor, S, 1} <- [initial_call(P)], lists:member(S, Mods)],
        %% Going back: the newer code (still loaded) knows the blocks. The
        %% states before are kept, for a load that fails.
        Before = [{P, S} || Dir =:= down, {P, _} <- Suspended, {ok, S} <- [attempt_ok(fun() -> sys:get_state(P) end)]],
        Down = [{P, down(P, M, From, To)} || Dir =:= down, {P, M} <- Suspended, not maps:is_key(P, Forced)],
        Loaded = try Load() catch Class:Reason -> {error, {Class, Reason}} end,
        case Loaded of
            {error, _} ->
                [attempt(fun() -> sys:replace_state(P, fun(_) -> S end) end) || {P, S} <- Before];
            _ -> ok
        end,
        case Loaded of
            {ok, Failed} ->
                forget_provided(),
                Results = [{M, case maps:find(P, Forced) of
                                   {ok, Why} -> resume(P), restart(P, M, Why);
                                   error -> server(P, M, Dir, From, To, Old, proplists:get_value(P, Down, ok))
                               end} || {P, M} <- Suspended],
                report(Results),
                [W ! {go, fun() ->
                                  report([{M, case maps:find(P, Forced) of
                                                  {ok, Why} -> resume(P), restart(P, M, Why);
                                                  error -> server(P, M, Dir, From, To, Old, ok)
                                              end}])
                          end} || {W, P, M} <- Late],
                Late =:= [] orelse
                    say("still busy, converted when their work ends: ~ts~n", [counted([{P, M} || {_, P, M} <- Late])]),
                [supervisor_changed(P, S) || {P, S} <- Sups],
                {ok, Failed};
            {error, Why} ->
                {error, Why}
        end
    after
        %% Whatever happened, no server stays suspended.
        release(Suspended),
        [W ! stop || {W, _, _} <- Late]
    end.

%% `Settings: once Main.load()` in a `provide` block (src/provide.rs): the
%% new code builds its values again.
forget_provided() ->
    [persistent_term:erase(Key) || {{provided, _} = Key, _} <- persistent_term:get()].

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
        %% Started by another kind of process (`Cache.start()`): none.
        {supervisor, _, 1} = initial_call(Sup),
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
why({conversion_failed, Why}) -> io_lib:format("its conversion failed when tried on a copy: ~ts", [why(Why)]);
why({failed, Class, Reason}) -> io_lib:format("~p: ~tp", [Class, Reason]);
why({missing_field, F}) -> io_lib:format("a `migrate` block needs the field `~s`, which the running state does not have", [F]);
why(busy) -> "it stayed busy, so its state could not be read";
why(function_value) -> "the state holds a function value";
why({unsupported_version, V}) -> io_lib:format("no `migrate` block starts at or before ~s", [V]);
why({no_way_back, A, B}) -> io_lib:format("the block from ~s to ~s has no `downgrade`", [B, A]);
why({no_way, A, B}) -> io_lib:format("no block leads from ~s to ~s", [A, B]);
why({Mod, Why}) when is_atom(Mod) -> why(Why);
why(Other) -> io_lib:format("~tp", [Other]).
