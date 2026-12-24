%% Extern servers: a library's process (a database pool, a web server)
%% that Potion starts and reaches by the name it is registered under.
%%
%% `extern server Database(...) { function start(state, name) ... }`
%% compiles to 'Potion.Database', where the extern server's own `start` is
%% 'start@extern' and
%%   'start@'(Name, State) ->
%%       'Potion.extern@':start(Name, fun() -> 'start@extern'(State, Name) end).
%%   start(State) ->
%%       'Potion.extern@':alone('Potion.Database', 'Potion.Database@',
%%                              fun() -> 'start@extern'(State, 'Potion.Database@') end).
%% A supervisor's child `Database(...) as Db` starts with
%% 'Potion.Database':'start@'('Potion.App.Db', State), in the supervisor's
%% own process: the library's process is its child, with no other process
%% in between.
%%
%% The compiler embeds this module as abstract format (extern.forms, made
%% from this file; tests/beam.rs checks the two agree).
-module('Potion.extern@').
-export([start/2, alone/3]).

%% Starts the library's process under Name: {ok, Pid} or {error, Reason},
%% as a supervisor expects. Start runs the extern server's `start` in the
%% calling process, which the new process is linked to. A name in use is
%% an error. Once started, a process without a name is registered under
%% Name, unless the library registered Name itself (maybe for another of
%% its processes).
start(Name, Start) ->
    case erlang:whereis(Name) of
        undefined ->
            case Start() of
                {ok, Pid} = Started when is_pid(Pid) -> named(Name, Pid, Started);
                {error, _} = Failed -> Failed;
                Other -> {error, {bad_start, Other}}
            end;
        Running -> {error, {already_started, Running}}
    end.

named(Name, Pid, Started) ->
    case erlang:whereis(Name) of
        undefined ->
            case erlang:process_info(Pid, registered_name) of
                [] ->
                    %% (It may end in between: its supervisor sees that.)
                    try erlang:register(Name, Pid) catch error:badarg -> ok end,
                    Started;
                {registered_name, Other} ->
                    %% Registered under a name of the library's own: Name
                    %% would reach nothing (`start` should give the library
                    %% its `name`).
                    erlang:unlink(Pid),
                    erlang:exit(Pid, kill),
                    {error, {registered_as, Other}};
                undefined ->
                    %% Ended already: its supervisor sees that.
                    Started
            end;
        _ ->
            Started
    end.

%% `Database.start(...)`: started on its own, under Name (one at a time);
%% gives the name, or raises if it cannot start.
alone(Module, Name, Start) ->
    case start(Name, Start) of
        {ok, _} -> Name;
        {error, Reason} -> erlang:error({server_start_failed, Module, Reason})
    end.
