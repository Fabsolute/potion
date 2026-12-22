%% Topics (lib/Core.potion `Topic<K, M>`): send a message to every process
%% that joined a key, as Elixir's `Registry` with duplicate keys.
%%
%% A topic is a small owner process registered under the entry's path
%% ('Potion.App.Chat'), which owns an ETS bag of the same name with rows
%% {Key, Pid}. `publish` reads the table and sends from the calling process:
%% no process handles every message. A member is linked to the owner: a
%% member that ends is taken out of the table (the owner traps exits), and
%% if the owner ends, its members end too, as with `Registry`.
%%
%% The compiler embeds this module as abstract format (topic.forms, made
%% from this file; tests/beam.rs checks the two agree).
-module('Potion.topic@').
-behaviour(gen_server).
-export([start_link/1, init/1, handle_call/3, handle_cast/2, handle_info/2,
         join/3, leave/3, publish/3, members/2]).

start_link(Name) -> gen_server:start_link({local, Name}, 'Potion.topic@', Name, []).

init(Name) ->
    _ = erlang:process_flag(trap_exit, true),
    Name = ets:new(Name, [bag, public, named_table, {read_concurrency, true}, {write_concurrency, true}]),
    {ok, Name}.

%% Another process joins: linked and added here, so that one already gone
%% is taken out again at once.
handle_call({join, Key, Pid}, _From, Name) ->
    true = erlang:link(Pid),
    true = ets:insert(Name, {Key, Pid}),
    {reply, ok, Name}.

handle_cast({unlink, Pid}, Name) ->
    case ets:match(Name, {'_', Pid}, 1) of
        '$end_of_table' -> true = erlang:unlink(Pid);
        _ -> ok
    end,
    {noreply, Name}.

handle_info({'EXIT', Pid, _}, Name) ->
    true = ets:match_delete(Name, {'_', Pid}),
    {noreply, Name};
handle_info(_, Name) ->
    {noreply, Name}.

%% Joining twice is joining once (the table is a bag).
join(Name, Key, Pid) ->
    case erlang:whereis(Name) of
        undefined -> erlang:error({topic_not_running, Name});
        Owner when Pid =:= erlang:self() ->
            true = erlang:link(Owner),
            true = ets:insert(Name, {Key, Pid}),
            ok;
        Owner -> gen_server:call(Owner, {join, Key, Pid})
    end.

leave(Name, Key, Pid) ->
    try
        true = ets:delete_object(Name, {Key, Pid}),
        case ets:match(Name, {'_', Pid}, 1) of
            '$end_of_table' -> unlink_member(Name, Pid);
            _ -> ok
        end
    catch error:badarg -> ok
    end,
    ok.

unlink_member(Name, Pid) ->
    case erlang:whereis(Name) of
        undefined -> ok;
        Owner when Pid =:= erlang:self() -> true = erlang:unlink(Owner), ok;
        Owner -> gen_server:cast(Owner, {unlink, Pid})
    end.

%% From the calling process: one sender's messages arrive in order. The
%% sender gets its own message when it is a member. A topic that is not
%% running has no members.
publish(Name, Key, Message) ->
    try ets:lookup(Name, Key) of
        Rows -> lists:foreach(fun({_, Pid}) -> erlang:send(Pid, Message) end, Rows)
    catch error:badarg -> ok
    end,
    ok.

members(Name, Key) ->
    try ets:lookup(Name, Key) of
        Rows -> [Pid || {_, Pid} <- Rows]
    catch error:badarg -> []
    end.
