%% Tasks (lib/Task.potion `task<T>`): work run in another process whose
%% result is asked for later.
%%
%% A task is the pid of a holder process. The holder runs the work in a
%% linked worker (it traps exits, so the worker's end comes as a message)
%% and keeps the result until it is asked for, so nothing goes to the
%% starter's mailbox unasked. The holder monitors the starter: when the
%% starter ends, also normally, the holder ends and takes the worker with
%% it (a plain link would not do this on a normal exit). A result is taken
%% once: the holder ends after giving it.
%%
%% `await` asks with a monitor that is also an alias, so a reply can only
%% come while the alias is active, and a holder already gone answers with
%% DOWN (noproc). When `await_within`'s time is up, it asks the holder to
%% forget the request and waits for its answer: either the result (sent
%% before the request was forgotten) or `cancelled`; so a result is never
%% lost, and the task can be awaited again.
%%
%% The compiler embeds this module as abstract format (task.forms, made
%% from this file; tests/beam.rs checks the two agree).
-module('Potion.task@').
-export([start/1, await/1, await_within/2, await_within_void/2, stop/1, map/2, map_limit/3]).

start(Work) ->
    Owner = erlang:self(),
    Mine = provided(Work),
    erlang:spawn(fun() -> hold(Owner, Mine) end).

%% Work with what the caller provides (`provide { Tenant: ... }`, see
%% src/provide.rs), which a process keeps for itself.
provided(Work) ->
    case [Entry || {{provided, _}, {some, _}} = Entry <- erlang:get()] of
        [] -> Work;
        Entries -> fun() -> [erlang:put(Key, Value) || {Key, Value} <- Entries], Work() end
    end.

hold(Owner, Work) ->
    _ = erlang:process_flag(trap_exit, true),
    Watch = erlang:monitor(process, Owner),
    Worker = erlang:spawn_link(fun() -> erlang:exit({'Potion.task@', run(Work)}) end),
    running(Watch, Worker, none).

run(Work) ->
    try Work() of
        Value -> {ok, Value}
    catch
        Class:Reason:Stack -> {failed, Class, Reason, Stack}
    end.

%% The work is running; Waiter is the request of an `await`, if any.
running(Watch, Worker, Waiter) ->
    receive
        {'EXIT', Worker, {'Potion.task@', Result}} -> finished(Watch, Result, Waiter);
        {'EXIT', Worker, Reason} -> finished(Watch, {failed, exit, Reason, []}, Waiter);
        {'Potion.task@', await, Ref} when Waiter =:= none -> running(Watch, Worker, Ref);
        %% Someone else is waiting for the result already: it is theirs.
        {'Potion.task@', await, Ref} -> erlang:send(Ref, {Ref, noproc}), running(Watch, Worker, Waiter);
        {'Potion.task@', cancel, Ref} when Ref =:= Waiter -> erlang:send(Ref, {Ref, cancelled}), running(Watch, Worker, none);
        {'Potion.task@', cancel, Ref} -> erlang:send(Ref, {Ref, cancelled}), running(Watch, Worker, Waiter);
        {'DOWN', Watch, process, _, _} -> erlang:exit(Worker, kill), ok;
        _ -> running(Watch, Worker, Waiter)
    end.

finished(_, Result, Ref) when Ref =/= none -> erlang:send(Ref, {Ref, Result}), ok;
finished(Watch, Result, none) -> done(Watch, Result).

%% The result waits to be taken.
done(Watch, Result) ->
    receive
        {'Potion.task@', await, Ref} -> erlang:send(Ref, {Ref, Result}), ok;
        {'Potion.task@', cancel, Ref} -> erlang:send(Ref, {Ref, cancelled}), done(Watch, Result);
        {'DOWN', Watch, process, _, _} -> unawaited(Result);
        _ -> done(Watch, Result)
    end.

%% The starter ended without asking for a failed task's result.
unawaited({failed, Class, Reason, Stack}) ->
    logger:error("a task failed and nobody awaited it: ~p:~p~n~p", [Class, Reason, Stack]);
unawaited(_) -> ok.

await(Task) ->
    {ok, Value} = ask(Task, infinity),
    Value.

await_within(Task, Ms) -> ask(Task, Ms).

%% `await_within` of a task<void>: `ok` or `none`.
await_within_void(Task, Ms) ->
    case ask(Task, Ms) of
        {ok, _} -> ok;
        none -> none
    end.

ask(Task, Ms) when is_integer(Ms), Ms < 0 -> ask(Task, 0);
ask(Task, Ms) ->
    Ref = erlang:monitor(process, Task, [{alias, demonitor}]),
    erlang:send(Task, {'Potion.task@', await, Ref}),
    receive
        {Ref, Result} -> answer(Ref, Result);
        {'DOWN', Ref, process, _, _} -> erlang:exit(noproc)
    after Ms ->
        erlang:send(Task, {'Potion.task@', cancel, Ref}),
        receive
            {Ref, cancelled} -> _ = erlang:demonitor(Ref, [flush]), none;
            {Ref, Result} -> answer(Ref, Result);
            {'DOWN', Ref, process, _, _} -> erlang:exit(noproc)
        end
    end.

answer(Ref, Result) ->
    _ = erlang:demonitor(Ref, [flush]),
    case Result of
        {ok, Value} -> {ok, Value};
        {failed, Class, Reason, Stack} -> erlang:raise(Class, Reason, Stack);
        noproc -> erlang:exit(noproc)
    end.

stop(Task) ->
    Ref = erlang:monitor(process, Task),
    erlang:exit(Task, kill),
    receive
        {'DOWN', Ref, process, _, _} -> ok
    end.

map(Items, Fun) -> map_limit(Items, erlang:max(1, erlang:length(Items)), Fun).

%% At most Limit at once, each started as soon as one ends; the results in
%% the order of Items. The first failure in that order is raised once the
%% elements before it are in, and the rest are stopped. Workers are linked
%% to the caller, so they end if it is killed; they end normally
%% themselves, and answer to an alias. A caller that traps exits (a
%% server) gets the links' 'EXIT' messages, which are taken here, so
%% nothing is left behind.
map_limit(_, Limit, _) when not is_integer(Limit); Limit < 1 -> erlang:error(badarg);
map_limit(Items, Limit, Fun) ->
    Alias = erlang:alias(),
    Indexed = lists:zip(lists:seq(1, erlang:length(Items)), Items),
    try
        gather(Indexed, Limit, Fun, Alias, #{}, #{}, 1, [])
    after
        %% Answers of workers stopped after a failure may have come.
        _ = erlang:unalias(Alias),
        drain(Alias)
    end.

drain(Alias) ->
    receive
        {Alias, _, _} -> drain(Alias)
    after 0 -> ok
    end.

%% Waiting: the items not started yet; Running: monitor => {index, Pid};
%% Results: index => result of those that ended; Next: the index whose
%% result comes next in the answer.
gather([], _, _, _, Running, _, _, Acc) when map_size(Running) =:= 0 -> lists:reverse(Acc);
gather([{I, Item} | Rest], Limit, Fun, Alias, Running, Results, Next, Acc) when map_size(Running) < Limit ->
    Work = provided(fun() -> Fun(Item) end),
    {Pid, Mon} = erlang:spawn_opt(fun() -> erlang:send(Alias, {Alias, I, run(Work)}) end, [link, monitor]),
    gather(Rest, Limit, Fun, Alias, Running#{Mon => {I, Pid}}, Results, Next, Acc);
gather(Waiting, Limit, Fun, Alias, Running, Results, Next, Acc) ->
    receive
        {Alias, I, Result} ->
            [{Mon, Pid}] = [{M, P} || M := {J, P} <- Running, J =:= I],
            _ = erlang:demonitor(Mon, [flush]),
            ended(Pid),
            taken(Waiting, Limit, Fun, Alias, maps:remove(Mon, Running), Results#{I => Result}, Next, Acc);
        {'DOWN', Mon, process, Pid, Reason} when Reason =/= normal, is_map_key(Mon, Running) ->
            #{Mon := {I, Pid}} = Running,
            ended(Pid),
            taken(Waiting, Limit, Fun, Alias, maps:remove(Mon, Running), Results#{I => {failed, exit, Reason, []}}, Next, Acc)
    end.

%% The results that are next in order go to the answer; a failure stops
%% the rest and is raised.
taken(Waiting, Limit, Fun, Alias, Running, Results, Next, Acc) ->
    case Results of
        #{Next := {ok, Value}} ->
            taken(Waiting, Limit, Fun, Alias, Running, maps:remove(Next, Results), Next + 1, [Value | Acc]);
        #{Next := {failed, Class, Reason, Stack}} ->
            [stop_worker(Pid, Mon) || Mon := {_, Pid} <- Running],
            erlang:raise(Class, Reason, Stack);
        _ ->
            gather(Waiting, Limit, Fun, Alias, Running, Results, Next, Acc)
    end.

stop_worker(Pid, Mon) ->
    true = erlang:unlink(Pid),
    _ = erlang:demonitor(Mon, [flush]),
    erlang:exit(Pid, kill),
    receive
        {'EXIT', Pid, _} -> ok
    after 0 -> ok
    end.

%% A worker that has answered ends at once: where exits are trapped, its
%% link's 'EXIT' message comes, and is taken.
ended(Pid) ->
    case erlang:process_info(erlang:self(), trap_exit) of
        {trap_exit, true} ->
            receive
                {'EXIT', Pid, _} -> ok
            end;
        _ -> ok
    end.
