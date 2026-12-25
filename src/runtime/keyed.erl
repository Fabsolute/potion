%% Servers a supervisor opens at run time, one per key: the entry
%% `Cart(user_id: _)` of `supervisor App`.
%%
%% Each entry has a pool: a supervisor registered under the entry's path
%% ('Potion.App.Cart'), which owns an ETS table of the same name. The table
%% holds the entry ({entry, Entry}) and, per open key, {{key, Key}, Pid}.
%% Under the pool each key has its own small supervisor (temporary in the
%% pool), which restarts the key's server within the limit of the entry's
%% supervisor: a key that keeps crashing closes alone, the others stay.
%%
%% The pool's first child, the sweeper, takes a key's row out when its server
%% ends, however it ends: idle, crashed, stopped. It monitors every server
%% in the table, so a key used once leaves nothing behind.
%%
%% A server is reached as {via, 'Potion.keyed@', {Pool, Key}}, the way
%% gen_server names it; keys never become atoms.
%%
%% Entry = {SupervisorModule, Child, Prefix, Manual, Intensity, Period, Idle,
%% ServerModule}. SupervisorModule:'start_key@'(Child, Key, Prefix) starts
%% the server. ServerModule is the child spec's `modules`, which
%% release_handler reads to find the processes running a module.
%%
%% Idle is the entry's `idle_timeout` (or infinity): the server closes
%% itself after that long without a message, with reason normal. It is then
%% transient and significant in the key's supervisor, which ends with it
%% (auto_shutdown): no restart, and no count against the restart limit.
%%
%% Unless the entry is `manual`, a handle kept from before opens the key's
%% server again when it is used (whereis_name/1), and a call that found
%% the server closing is sent once more ('call@'/3).
%%
%% The compiler embeds this module as abstract format (keyed.forms, made
%% from this file; tests/beam.rs checks the two agree).
-module('Potion.keyed@').
-behaviour(supervisor).
-export([init/1, 'sweeper@'/1, handle_call/3, handle_cast/2, handle_info/2, 'pool@'/2, 'key@'/2, 'server@'/2, whereis_name/1, send/2, register_name/2, unregister_name/1,
         'get@'/2, 'find@'/2, 'keys@'/1, 'stop@'/2, 'start@'/2, 'lookup@'/1, 'call@'/3]).

'pool@'(Pool, Entry) -> supervisor:start_link({local, Pool}, 'Potion.keyed@', {pool, Pool, Entry}).

init({pool, Pool, Entry}) ->
    Pool = ets:new(Pool, [named_table, public, set, {read_concurrency, true}]),
    true = ets:insert(Pool, {entry, Entry}),
    {ok, {#{strategy => one_for_one, intensity => 1, period => 1}, [sweeper(Pool)]}};
init({sweeper, Pool}) ->
    %% In this order: a server that starts now is in the table before it
    %% looks for the sweeper ('server@'/2), so one of the two sees the other.
    true = ets:insert(Pool, {sweeper, self()}),
    [watch(Key, Pid) || {{key, Key}, Pid} <- ets:tab2list(Pool)],
    {ok, Pool};
init({key, Pool, Key}) ->
    {_, _, _, _, Intensity, Period, Idle, Module} = entry(Pool),
    Server = #{id => server, start => {'Potion.keyed@', 'server@', [Pool, Key]}, modules => [Module]},
    case Idle of
        infinity ->
            {ok, {#{strategy => one_for_one, intensity => Intensity, period => Period}, [Server]}};
        _ ->
            {ok, {#{strategy => one_for_one, intensity => Intensity, period => Period, auto_shutdown => any_significant},
                  [Server#{restart => transient, significant => true}]}}
    end.

%% The sweeper's id is an improper list: no key is one.
sweeper(Pool) ->
    #{id => ['Potion.keyed@' | sweeper], start => {'Potion.keyed@', 'sweeper@', [Pool]}, modules => ['Potion.keyed@']}.

'sweeper@'(Pool) -> gen_server:start_link('Potion.keyed@', {sweeper, Pool}, []).

handle_call(_, _, Pool) -> {reply, ok, Pool}.

handle_cast({watch, Key, Pid}, Pool) ->
    watch(Key, Pid),
    {noreply, Pool}.

%% The row goes only while it holds the server that ended: one started again
%% for the key has put its own there.
handle_info({{ended, Key}, _, process, Pid, _}, Pool) ->
    true = ets:delete_object(Pool, {{key, Key}, Pid}),
    {noreply, Pool};
handle_info(_, Pool) -> {noreply, Pool}.

watch(Key, Pid) -> erlang:monitor(process, Pid, [{tag, {ended, Key}}]).

'key@'(Pool, Key) -> supervisor:start_link('Potion.keyed@', {key, Pool, Key}).

'server@'(Pool, Key) ->
    {Sup, Child, Prefix, _, _, _, _, _} = entry(Pool),
    case Sup:'start_key@'(Child, Key, Prefix) of
        {ok, Pid} ->
            true = ets:insert(Pool, {{key, Key}, Pid}),
            case ets:lookup(Pool, sweeper) of
                [{sweeper, Sweeper}] -> gen_server:cast(Sweeper, {watch, Key, Pid});
                [] -> ok
            end,
            {ok, Pid};
        Other -> Other
    end.

entry(Pool) ->
    [{entry, Entry}] = ets:lookup(Pool, entry),
    Entry.

%% The pool's entry, or none when the pool is not running.
running(Pool) ->
    try ets:lookup(Pool, entry) of
        [{entry, Entry}] -> Entry;
        [] -> none
    catch error:badarg -> none
    end.

%% The key's server now, or undefined.
'lookup@'({Pool, Key}) ->
    try ets:lookup(Pool, {key, Key}) of
        [{_, Pid}] ->
            case erlang:is_process_alive(Pid) of
                true -> Pid;
                false -> undefined
            end;
        [] -> undefined
    catch error:badarg -> undefined
    end.

send(Name, Msg) ->
    case whereis_name(Name) of
        undefined -> erlang:exit({badarg, {Name, Msg}});
        Pid -> erlang:send(Pid, Msg), Pid
    end.

%% As 'lookup@'/1, but a closed server of an entry that is not `manual`
%% opens again: a kept handle goes on working.
whereis_name({Pool, Key} = Name) ->
    case 'lookup@'(Name) of
        undefined ->
            case running(Pool) of
                {_, _, _, false, _, _, _, _} ->
                    reopen(Pool, Key),
                    'lookup@'(Name);
                _ -> undefined
            end;
        Pid -> Pid
    end.

%% Opens the key's server, if it can.
reopen(Pool, Key) ->
    _ = (catch open(Pool, Key)),
    ok.

%% A call to a key's server. One that ends with noproc or normal was not
%% taken (the server was closed, or closing for being idle): it is sent
%% once more, which opens the server again unless `manual`.
'call@'(Handle, Msg, Timeout) ->
    try gen_server:call(Handle, Msg, Timeout)
    catch exit:{Why, _} when Why =:= noproc; Why =:= normal -> gen_server:call(Handle, Msg, Timeout)
    end.

register_name(_Name, _Pid) -> no.

unregister_name(_Name) -> ok.

via(Pool, Key) -> {via, 'Potion.keyed@', {Pool, Key}}.

%% Starts the key's server: ok, or already_started (one start wins: the
%% pool starts its children one at a time). Raises if it cannot start.
open(Pool, Key) ->
    open(Pool, Key, erlang:monotonic_time(millisecond) + 1000).

open(Pool, Key, Deadline) ->
    Spec = #{id => Key, start => {'Potion.keyed@', 'key@', [Pool, Key]}, restart => temporary, type => supervisor},
    case supervisor:start_child(Pool, Spec) of
        {ok, _} -> ok;
        {error, {already_started, Old}} when is_pid(Old) ->
            case settled(Pool, Key, Old, Deadline) of
                gone -> open(Pool, Key, Deadline);
                running -> already_started
            end;
        {error, {already_started, _}} -> already_started;
        {error, Reason} -> erlang:error({server_start_failed, Pool, Key, Reason})
    end.

%% The key has a supervisor, Old, but no server: Old is closing (its server
%% just closed for being idle) or starting its server again after a crash.
%% Waits, at most until Deadline, for Old to be gone (the key can be
%% started) or for the server to run again (it is already started).
settled(Pool, Key, Old, Deadline) ->
    Late = erlang:monotonic_time(millisecond) > Deadline,
    case 'lookup@'({Pool, Key}) of
        undefined when Late -> running;
        undefined ->
            case erlang:is_process_alive(Old) of
                false -> gone;
                true -> timer:sleep(2), settled(Pool, Key, Old, Deadline)
            end;
        _ -> running
    end.

%% `App.Cart(42)`: opened first unless running, or `manual`, or the pool is
%% not running (then a call fails as for any server that is not running).
'get@'(Pool, Key) ->
    case 'lookup@'({Pool, Key}) of
        undefined ->
            case running(Pool) of
                {_, _, _, false, _, _, _, _} -> open(Pool, Key);
                _ -> ok
            end;
        _ -> ok
    end,
    via(Pool, Key).

'find@'(Pool, Key) ->
    case 'lookup@'({Pool, Key}) of
        undefined -> none;
        _ -> {ok, via(Pool, Key)}
    end.

'keys@'(Pool) ->
    try ets:tab2list(Pool) of
        Rows -> lists:sort([K || {{key, K}, P} <- Rows, erlang:is_process_alive(P)])
    catch error:badarg -> []
    end.

'stop@'(Pool, Key) ->
    _ = (catch supervisor:terminate_child(Pool, Key)),
    ok.

'start@'(Pool, Key) ->
    case 'lookup@'({Pool, Key}) of
        undefined ->
            case running(Pool) of
                none -> erlang:error({server_not_running, Pool});
                _ ->
                    case open(Pool, Key) of
                        ok -> {ok, via(Pool, Key)};
                        already_started -> {error, already_started}
                    end
            end;
        _ -> {error, already_started}
    end.
