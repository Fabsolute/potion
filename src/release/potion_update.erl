%% `bin/<name> update <package> [--check] [--allow-restart] [--timeout <seconds>]`: puts another
%% version of the release, a package made by `potion release`, into the
%% running system, without stopping it. It runs in a VM of its own, which
%% connects to the running system's node (`<name>@localhost`, on the
%% loopback interface, with the cookie in `var/`).
%%
%% 1. The package is extracted next to the release (`var/update-<pid>`).
%%    A different erts, other Erlang or Hex package versions, a package
%%    made by a Potion whose values differ (another potion_env), or a
%%    changed stateful run-time module (`Potion.keyed@`, `Potion.topic@`)
%%    needs a full restart: it is said, and nothing is touched.
%% 2. The running system gives the states of the servers of the changed
%%    modules, and the processes still on old code from the update before
%%    (any of them stops the update). A busy server is waited for, without
%%    a limit unless `--timeout` gives one; nothing is touched meanwhile.
%%    One still busy then goes on in the code before, and its state is
%%    converted when its work ends; going back, it stops the update (only
%%    the replaced code could convert it).
%% 3. Here, with the two versions' code loaded in this VM, each state is
%%    planned and converted as a copy (`Potion.migrate@`, lib/Core.potion): a server
%%    that would start from its initial state stops the update, unless
%%    `--allow-restart`. `--check` stops after showing this.
%% 4. The appup and relup are written, the release is unpacked, and
%%    `Potion.watch@:update/1` runs in the system: it suspends the servers
%%    (waiting for busy ones again), has this VM plan their states once
%%    more, now that they cannot change (3.), lets release_handler load the
%%    code, converts each state, restarts a server whose conversion fails
%%    (logged), resumes them all, and only then makes the release permanent.
%%
%% Going back is the same command with the older package: the newer code
%% (the running one) converts the states down before the older is loaded.
-module(potion_update).
-export([main/0]).

main() ->
    [Root, Name, Vsn | Args] = init:get_plain_arguments(),
    Code = try run(Root, Name, Vsn, Args)
           catch
               throw:{potion, Format, FArgs} ->
                   io:format(standard_error, "error: " ++ Format ++ "~n", FArgs),
                   1
           end,
    halt(Code).

run(Root, Name, _Vsn, Args) ->
    {Package, #{check := Check, allow_restart := AllowRestart, timeout := Timeout}} =
        options(Args, undefined, #{check => false, allow_restart => false, timeout => infinity}),
    Deadline = case Timeout of infinity -> infinity; _ -> now_ms() + Timeout * 1000 end,
    App = list_to_atom(Name),
    Node = connect(Name),
    Current = current_release(Node),
    Work = filename:join([Root, "var", "update-" ++ os:getpid()]),
    try
        ok = filelib:ensure_path(Work),
        case erl_tar:extract(Package, [compressed, {cwd, Work}]) of
            ok -> ok;
            {error, E} -> fail("~ts: ~ts", [Package, erl_tar:format_error(E)])
        end,
        {New, NewRel} = package_release(Work, Name),
        New =:= Current andalso fail("~s ~s is the version running already", [Name, New]),
        OldRel = read_rel(filename:join([Root, "releases", Current, Name ++ ".rel"])),
        same_platform(OldRel, NewRel, App),
        OldEbin = filename:join([Root, "lib", Name ++ "-" ++ Current, "ebin"]),
        NewEbin = filename:join([Work, "lib", Name ++ "-" ++ New, "ebin"]),
        {Added, Changed, Removed} = compare(OldEbin, NewEbin),
        Stateful = [M || M <- Changed, lists:member(M, ['Potion.keyed@', 'Potion.topic@'])],
        Stateful =:= [] orelse
            fail("the run-time module(s) ~ts changed, which keep state no `migrate` block converts: "
                 "~s needs a full restart for ~s (nothing was changed)", [names(Stateful), Name, New]),
        From = norm(Current),
        To = norm(New),
        Dir = case 'Potion.migrate@':key(To) < 'Potion.migrate@':key(From) of
                  true -> down;
                  false -> up
              end,
        Mods = [M || M <- Changed, not internal(M)],
        #{servers := Servers, busy := Busy, old_code := OldCode} =
            agent(Node, NewEbin, inspect, [Mods, #{caller => self(), wait => left(Deadline)}]),
        OldCode =:= [] orelse
            fail("these processes still run code from the update before (and would be closed): ~ts; "
                 "nothing was changed", [lists:join(", ", [io_lib:format("~p (~ts)", [P, names(Ms)]) || {P, Ms} <- OldCode])]),
        Plan = planner(Dir, From, To, Mods, OldEbin, NewEbin),
        Dir =:= down andalso Busy =/= [] andalso still_busy(Busy),
        Plans = Plan(Servers ++ Busy),
        say("~s ~s -> ~s~n", [Name, Current, New]),
        show(Added, Changed, Removed, Plans),
        Restarts = [{P, Why} || {P, _, {restart, Why}} <- Plans],
        if
            Check -> 0;
            Restarts =/= [], not AllowRestart -> lose_state(length(Restarts));
            true ->
                install(Node, Root, Work, Name, App, Current, New, NewEbin, Added, Changed, Removed),
                Spec0 = #{mods => Mods, from => From, to => To, release => New, wait => left(Deadline),
                          busy => case Dir of up -> later; down -> stop end,
                          planner => spawn_link(fun() -> answer(Plan) end), allow_restart => AllowRestart},
                %% Tests only: an install that fails, after the states went down.
                Spec = case os:getenv("POTION_TEST_INSTALL_FAILS") of
                           "1" -> Spec0#{install => fail};
                           _ -> Spec0
                       end,
                case rpc:call(Node, 'Potion.watch@', update, [Spec], infinity) of
                    {ok, Said} ->
                        [say("~ts", [S]) || S <- Said],
                        say("~s is now ~s~n", [Name, New]),
                        0;
                    {untouched, {busy, Busy2}, _} -> still_busy(Busy2);
                    {untouched, {restart, Lost}, _} ->
                        %% Their states changed since they were first read.
                        show([], [], [], [{none, M, {restart, W}} || {M, W} <- Lost]),
                        lose_state(length(Lost));
                    {untouched, Why, _} ->
                        fail("the update did not start: ~tp; nothing was changed", [Why]);
                    {error, Why, Said} ->
                        [say("~ts", [S]) || S <- Said],
                        fail("the update did not finish: ~tp", [Why]);
                    {badrpc, Why} ->
                        fail("the update did not finish: ~tp", [Why])
                end
        end
    after
        _ = file:del_dir_r(Work)
    end.

options([], undefined, _) -> fail("usage: bin/<name> update <package.tar.gz> [--check] [--allow-restart] [--timeout <seconds>]", []);
options([], P, O) -> {P, O};
options(["--check" | Rest], P, O) -> options(Rest, P, O#{check := true});
options(["--allow-restart" | Rest], P, O) -> options(Rest, P, O#{allow_restart := true});
options(["--timeout"], _, _) -> fail("--timeout needs a number of seconds, as in --timeout 60", []);
options(["--timeout", T | Rest], P, O) ->
    case string:to_integer(T) of
        {Seconds, ""} when Seconds > 0 -> options(Rest, P, O#{timeout := Seconds});
        _ -> fail("--timeout ~ts: give a whole number of seconds, 1 or more, as in --timeout 60", [T])
    end;
options(["-" ++ _ = X | _], _, _) -> fail("unknown option `~ts`", [X]);
options([F | Rest], undefined, O) -> options(Rest, F, O);
options([F | _], _, _) -> fail("one package at a time (`~ts`)", [F]).

now_ms() -> erlang:monotonic_time(millisecond).

left(infinity) -> infinity;
left(Deadline) -> max(0, Deadline - now_ms()).

still_busy(Servers) ->
    Count = fun(M) -> length([M || {_, N} <- Servers, N =:= M]) end,
    fail("still busy: ~ts; going back needs their states before the code is replaced (nothing was changed)",
         [lists:join(", ", [io_lib:format("~ts (~b server(s))", [name(M), Count(M)])
                            || M <- lists:usort([M || {_, M} <- Servers])])]).

lose_state(N) ->
    fail("~b server(s) would start again from the initial state and lose their state; "
         "nothing was changed (`--allow-restart` updates anyway)", [N]).

%% The running system asks for the plan of the suspended servers' states.
answer(Plan) ->
    receive
        {plan, From, Ref, States} -> From ! {Ref, [{P, Why} || {P, _, {restart, Why}} <- Plan(States)]}
    end,
    answer(Plan).

fail(Format, Args) -> throw({potion, Format, Args}).

say(Format, Args) -> io:format(Format, Args).

%% A hidden node with the release's cookie (HOME is `var/`: see bin/<name>),
%% or, for a node started with `--name` (POTION_NODE), by that name with
%% ~/.erlang.cookie.
connect(Name) ->
    {Me, Node, Domain} =
        case os:getenv("POTION_NODE") of
            false ->
                {list_to_atom(Name ++ "_update_" ++ os:getpid() ++ "@localhost"), list_to_atom(Name ++ "@localhost"), shortnames};
            Named ->
                [_, Host] = string:split(Named, "@"),
                {list_to_atom(Name ++ "_update_" ++ os:getpid() ++ "@" ++ Host), list_to_atom(Named), longnames}
        end,
    case net_kernel:start(Me, #{name_domain => Domain, hidden => true}) of
        {ok, _} -> ok;
        {error, Why} -> fail("could not start distribution: ~tp", [Why])
    end,
    case net_kernel:connect_node(Node) of
        true -> Node;
        _ -> fail("~s is not running on this machine (no node ~s)", [Name, Node])
    end.

current_release(Node) ->
    case rpc:call(Node, release_handler, which_releases, [current]) of
        [{_, V, _, _} | _] -> V;
        [] ->
            case rpc:call(Node, release_handler, which_releases, [permanent]) of
                [{_, V, _, _} | _] -> V;
                Other -> fail("the running system has no release (~tp)", [Other])
            end;
        Other -> fail("the running system has no release_handler (~tp)", [Other])
    end.

package_release(Work, Name) ->
    case filelib:wildcard(filename:join([Work, "releases", "*", Name ++ ".rel"])) of
        [File] ->
            Rel = read_rel(File),
            {release, {RelName, V}, _, _} = Rel,
            RelName =:= Name orelse fail("the package is a release of ~s, not of ~s", [RelName, Name]),
            {V, Rel};
        [] -> fail("the package is not a release of ~s (made by `potion release`)", [Name]);
        _ -> fail("the package holds more than one release of ~s", [Name])
    end.

read_rel(File) ->
    case file:consult(File) of
        {ok, [Rel]} -> Rel;
        _ -> fail("~ts could not be read", [File])
    end.

%% Everything but the project's application must be the same.
same_platform({release, _, {erts, E1}, Apps1}, {release, _, {erts, E2}, Apps2}, App) ->
    E1 =:= E2 orelse
        fail("the package needs erts ~s, the system runs ~s: a full restart is needed (nothing was changed)", [E2, E1]),
    %% potion_env's version changes when the values of one version cannot
    %% go on in the code of the other (2.0.0: struct values are native
    %% records, they were maps). An updater from before 2.0.0 says only
    %% that the package changed (as below).
    Env = fun(Apps) -> case lists:keyfind(potion_env, 1, Apps) of false -> "none"; X -> element(2, X) end end,
    Env(Apps1) =:= Env(Apps2) orelse
        fail("the package was made by a Potion whose values differ from the running system's (its potion_env is ~s, "
             "the system's ~s; 2.0.0: struct values are native records): a full restart is needed (nothing was changed)",
             [Env(Apps2), Env(Apps1)]),
    Others = fun(Apps) -> lists:sort([{A, V} || {A, V} <- [{element(1, X), element(2, X)} || X <- Apps], A =/= App]) end,
    case {Others(Apps1), Others(Apps2)} of
        {Same, Same} -> ok;
        {O1, O2} ->
            Diff = [io_lib:format("~s ~s", [A, V]) || {A, V} <- O2 -- O1] ++
                   [io_lib:format("no ~s", [A]) || {A, _} <- O1, not lists:keymember(A, 1, O2)],
            fail("the Erlang or Hex packages changed (~ts): a full restart is needed (nothing was changed)",
                 [lists:join(", ", Diff)])
    end.

%% Modules added, changed (other code) and removed.
compare(OldEbin, NewEbin) ->
    Beams = fun(Dir) -> maps:from_list([{list_to_atom(filename:basename(F, ".beam")), F}
                                        || F <- filelib:wildcard(filename:join(Dir, "*.beam"))]) end,
    Old = Beams(OldEbin),
    New = Beams(NewEbin),
    Md5 = fun(F) -> {ok, {_, Sum}} = beam_lib:md5(F), Sum end,
    Added = lists:sort([M || M <- maps:keys(New), not maps:is_key(M, Old)]),
    Removed = lists:sort([M || M <- maps:keys(Old), not maps:is_key(M, New)]),
    Changed = lists:sort([M || {M, F} <- maps:to_list(New), {ok, G} <- [maps:find(M, Old)], Md5(F) =/= Md5(G)]),
    {Added, Changed, Removed}.

nif(M) -> binary:match(atom_to_binary(M), <<"@nif">>) =/= nomatch.

names(Ms) -> lists:join(", ", [name(M) || M <- Ms]).

name(M) ->
    case atom_to_binary(M) of
        <<"Potion.", Rest/binary>> -> Rest;
        B -> B
    end.

%% Loads Potion.watch@ (from the package) into the running system and
%% calls it there.
agent(Node, NewEbin, F, Args) ->
    Beam = code:which('Potion.watch@'),
    {ok, Bin} = file:read_file(Beam),
    _ = NewEbin,
    %% Processes of the update before may still wait there for a busy
    %% server: the code is loaded only when it is another, and never
    %% closes them.
    {ok, {_, Sum}} = beam_lib:md5(Bin),
    case rpc:call(Node, erlang, get_module_info, ['Potion.watch@', md5]) of
        Sum -> ok;
        _ ->
            rpc:call(Node, code, soft_purge, ['Potion.watch@']) =:= true orelse
                fail("servers are still busy with work from before the last update; nothing was changed", []),
            {module, _} = rpc:call(Node, code, load_binary, ['Potion.watch@', Beam, Bin])
    end,
    case rpc:call(Node, 'Potion.watch@', F, Args, infinity) of
        {badrpc, Why} -> fail("the running system did not answer: ~tp", [Why]);
        R -> R
    end.

%% A function from servers with their states to a plan of each:
%% {Pid, Module, ok | later | {restart, Why}}. A busy server is given
%% without its state, {Pid, Module}: `later`, or a restart that the fields'
%% types show already. The older version's
%% code says what its states are, the newer one converts (going down:
%% back), on copies of the states.
planner(Dir, From, To, Mods, OldEbin, NewEbin) ->
    {OlderEbin, NewerEbin} = case Dir of up -> {OldEbin, NewEbin}; down -> {NewEbin, OldEbin} end,
    %% What the blocks call, from the newer version: the project's other
    %% modules, the Hex packages.
    Root = filename:dirname(filename:dirname(filename:dirname(OldEbin))),
    ok = code:add_pathsz([NewerEbin | filelib:wildcard(filename:join([Root, "lib", "*", "ebin"])) -- [OldEbin]]),
    load(Mods, OlderEbin),
    Older = maps:from_list([{M, M:'$potion_state'()} || M <- Mods, erlang:function_exported(M, '$potion_state', 0)]),
    load(Mods, NewerEbin),
    fun(Servers) ->
            [case S of
                 {P, M, State} -> {P, M, plan_one(Dir, From, To, M, Older, State)};
                 {P, M} -> {P, M, plan_busy(Dir, From, To, M, Older)}
             end || S <- Servers]
    end.

plan_busy(Dir, From, To, M, Older) ->
    case erlang:function_exported(M, '$potion_state', 0) andalso maps:is_key(M, Older) of
        false -> later;
        true ->
            case 'Potion.migrate@':plan(M, Dir, From, To, Older, []) of
                ok -> later;
                Restart -> Restart
            end
    end.

load(Mods, Ebin) ->
    [begin
         File = filename:join(Ebin, atom_to_list(M) ++ ".beam"),
         {ok, Bin} = file:read_file(File),
         _ = code:purge(M),
         {module, M} = code:load_binary(M, File, Bin)
     end || M <- Mods].

plan_one(Dir, From, To, M, Older, State) ->
    case erlang:function_exported(M, '$potion_state', 0) andalso maps:is_key(M, Older) of
        false -> ok;
        true ->
            case 'Potion.migrate@':plan(M, Dir, From, To, Older, State) of
                ok ->
                    Target = case Dir of
                                 up -> own;
                                 down -> {_, Fs} = maps:get(M, Older), [{F, D} || {F, D, _} <- Fs]
                             end,
                    case 'Potion.migrate@':convert(M, Dir, From, To, State, Target) of
                        {ok, _} -> ok;
                        {error, Why} -> {restart, {conversion_failed, Why}}
                    end;
                Restart -> Restart
            end
    end.

show(Added, Changed, Removed, Plans) ->
    Line = fun(_, []) -> ok;
              (What, Ms) -> say("  ~s: ~ts~n", [What, names([M || M <- Ms, not internal(M)])])
           end,
    Line("new", [M || M <- Added, not internal(M)]),
    Line("changed", [M || M <- Changed, not internal(M)]),
    Line("removed", [M || M <- Removed, not internal(M)]),
    ByModule = lists:foldl(fun({_, M, R}, Acc) -> maps:update_with(M, fun(L) -> [R | L] end, [R], Acc) end, #{}, Plans),
    maps:foreach(
      fun(M, Rs) ->
              Kept = length([ok || ok <- Rs]),
              Kept > 0 andalso say("  ~s: state kept (~b server(s))~n", [name(M), Kept]),
              Later = length([later || later <- Rs]),
              Later > 0 andalso say("  ~s: ~b server(s) still busy, converted when their work ends~n", [name(M), Later]),
              case [W || {restart, W} <- Rs] of
                  [] -> ok;
                  [W | _] = Ws ->
                      say("  ~s: ~b server(s) would start again from the initial state (~ts)~n",
                          [name(M), length(Ws), 'Potion.watch@':why(W)])
              end
      end, ByModule).

internal(M) -> binary:match(atom_to_binary(M), <<"@">>) =/= nomatch.

%% The appup (only code: the states are Potion.watch@'s), the relup, and
%% the release package release_handler unpacks.
install(Node, Root, Work, Name, App, Current, New, NewEbin, Added, Changed, Removed) ->
    Instructions = [{add_module, M} || M <- Added, nif(M)] ++
                   [{add_module, M} || M <- Added, not nif(M)] ++
                   %% soft_purge: processes on the code before (`spawn`ed
                   %% ones) go on running it, until the next update.
                   [{load_module, M, soft_purge, soft_purge, []} || M <- Changed] ++
                   %% (The low-level form: `delete_module` takes no purge
                   %% options, and would kill such processes.)
                   [{remove, {M, soft_purge, soft_purge}} || M <- Removed],
    %% Going back is an update too (with the older package): no down part.
    Appup = {New, [{Current, Instructions}], []},
    ok = file:write_file(filename:join(NewEbin, Name ++ ".appup"), io_lib:format("~p.~n", [Appup])),
    RelDir = filename:join([Work, "releases", New]),
    OldRelFile = filename:join([Root, "releases", Current, Name]),
    Paths = [filename:join([Root, "lib", Name ++ "-" ++ Current, "ebin"]), NewEbin
             | filelib:wildcard(filename:join([Root, "lib", "*", "ebin"]))],
    case systools:make_relup(filename:join(RelDir, Name), [OldRelFile], [],
                             [{path, Paths}, {outdir, RelDir}, silent]) of
        ok -> ok;
        {ok, _, _, _} -> ok;
        {error, Mod, E} -> fail("the relup could not be made: ~ts", [Mod:format_error(E)])
    end,
    Full = Name ++ "-" ++ New,
    {ok, _} = file:copy(filename:join(RelDir, Name ++ ".rel"), filename:join([Work, "releases", Full ++ ".rel"])),
    %% Gone back to before: the version unpacked once already is replaced.
    case rpc:call(Node, release_handler, which_releases, []) of
        Releases when is_list(Releases) ->
            [ok = rpc:call(Node, release_handler, remove_release, [New]) || {_, V, _, S} <- Releases, V =:= New, S =/= current, S =/= permanent];
        _ -> ok
    end,
    Tar = filename:join([Root, "releases", Full ++ ".tar.gz"]),
    Files = ["lib/" ++ Name ++ "-" ++ New, "releases/" ++ New, "releases/" ++ Full ++ ".rel"],
    ok = erl_tar:create(Tar, [{F, filename:join(Work, F)} || F <- Files], [compressed]),
    _ = App,
    case rpc:call(Node, release_handler, unpack_release, [Full], infinity) of
        {ok, New} -> ok;
        Other -> fail("the release could not be unpacked: ~tp", [Other])
    end.

%% A version as `migrate` blocks name it: three numbers (`0.2` is
%% `0.2.0`), and a pre-release after `-`.
norm(V) ->
    {Core, Pre} = case string:split(V, "-") of
                      [C, P] -> {C, "-" ++ P};
                      [C] -> {C, ""}
                  end,
    Parts = string:split(Core, ".", all),
    Padded = Parts ++ lists:duplicate(max(0, 3 - length(Parts)), "0"),
    list_to_binary(lists:join(".", Padded) ++ Pre).
