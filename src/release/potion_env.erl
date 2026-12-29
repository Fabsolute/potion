%% Part of every release built by `potion release`: an application that
%% starts before the project's own and sets the variables of the `.env`
%% files that the packaged potion.toml lists (`[env] files = [...]`), with
%% the rules of `potion run` (src/dotenv.rs): the machine's own values win,
%% a later file wins over an earlier one, relative paths start at the
%% folder of potion.toml, one warning when none of the files exists, and a
%% malformed line stops the start with its file and line.
%%
%% Then it sets what the program's `[application] config` function gives
%% (module 'Potion.Config@', if the program has one), so that the settings are there before the
%% dependencies start. And it starts the program's log.
-module(potion_env).
-behaviour(application).
-behaviour(supervisor).
-export([start/2, stop/1, init/1, load/1, parse/2]).

start(_Type, _Args) ->
    case os:getenv("POTION_ROOT") of
        false -> ok;
        Root ->
            case load(Root) of
                ok -> ok;
                {error, Message} ->
                    io:format(standard_error, "error: ~ts~n", [Message]),
                    erlang:halt(1)
            end
    end,
    config(),
    log(),
    supervisor:start_link(?MODULE, []).

%% The `config` function's settings, as `potion run` sets them.
config() ->
    case code:ensure_loaded('Potion.Config@') of
        {module, _} ->
            try 'Potion.Config@':apply()
            catch _:Why ->
                Text = case Why of
                           {missing_env, Name} -> ["the environment variable ", Name, " is not set"];
                           B when is_binary(B) -> B;
                           _ -> io_lib:format("~tp", [Why])
                       end,
                io:format(standard_error, "error: the settings (`config` in potion.toml) failed: ~ts~n", [Text]),
                erlang:halt(1)
            end;
        _ -> ok
    end.

%% The log, if the program uses `Log` (see `log_call` in src/lib.rs).
log() ->
    case code:ensure_loaded('Potion.log@') of
        {module, _} ->
            try 'Potion.log@':start()
            catch _:Why ->
                Text = case Why of
                           B when is_binary(B) -> B;
                           _ -> io_lib:format("~tp", [Why])
                       end,
                io:format(standard_error, "error: the log did not start: ~ts~n", [Text]),
                erlang:halt(1)
            end;
        _ -> persistent_term:put('Potion.log@', later)
    end.

stop(_State) -> ok.

init([]) -> {ok, {#{strategy => one_for_one}, []}}.

%% Sets the variables of the files that the running version's potion.toml
%% lists (POTION_TOML, set by bin/<name>: releases/<vsn>/potion.toml), or
%% `Root`/potion.toml; relative paths start at `Root`.
load(Root) ->
    Toml = case os:getenv("POTION_TOML") of
               false -> filename:join(Root, "potion.toml");
               T -> T
           end,
    Files = [filename:absname(F, Root) || F <- env_files(Toml)],
    case read_all(Files, [], false) of
        {error, _} = E -> E;
        {_, false} when Files =/= [] ->
            io:format(standard_error, "warning: none of the [env] files of potion.toml exists: ~ts~n",
                      [lists:join(", ", Files)]),
            ok;
        {Vars, _} ->
            [os:putenv(unicode:characters_to_list(N), unicode:characters_to_list(V))
             || {N, V} <- Vars, os:getenv(unicode:characters_to_list(N)) =:= false],
            ok
    end.

read_all([], Vars, Found) -> {Vars, Found};
read_all([F | Rest], Vars, Found) ->
    case file:read_file(F) of
        {error, enoent} -> read_all(Rest, Vars, Found);
        {error, Why} -> {error, io_lib:format("cannot read ~ts: ~ts", [F, file:format_error(Why)])};
        {ok, Text} ->
            case parse(Text, F) of
                {error, _} = E -> E;
                {ok, New} ->
                    Merged = lists:foldl(fun({N, _} = P, Acc) -> lists:keydelete(N, 1, Acc) ++ [P] end, Vars, New),
                    read_all(Rest, Merged, true)
            end
    end.

%% `[env] files = ["a", "b"]` as `potion release` writes it (one line).
env_files(Toml) ->
    case file:read_file(Toml) of
        {ok, Text} ->
            Lines = binary:split(Text, [<<"\n">>, <<"\r\n">>], [global]),
            in_env(Lines, false);
        _ -> []
    end.

in_env([], _) -> [];
in_env([L | Rest], In) ->
    T = string:trim(L),
    case T of
        <<"[env]">> -> in_env(Rest, true);
        <<"[", _/binary>> -> in_env(Rest, false);
        <<"files", _/binary>> when In ->
            case re:run(T, "\"((?:[^\"\\\\]|\\\\.)*)\"", [global, {capture, [1], binary}, unicode]) of
                {match, Ms} -> [unescape(M) || [M] <- Ms];
                nomatch -> []
            end;
        _ -> in_env(Rest, In)
    end.

unescape(B) -> unescape(B, <<>>).
unescape(<<"\\", C, Rest/binary>>, Acc) -> unescape(Rest, <<Acc/binary, C>>);
unescape(<<C, Rest/binary>>, Acc) -> unescape(Rest, <<Acc/binary, C>>);
unescape(<<>>, Acc) -> unicode:characters_to_list(Acc).

%% The variables of one file's text, in order (see src/dotenv.rs).
parse(Text, Path) ->
    Lines = binary:split(Text, <<"\n">>, [global]),
    parse_lines(Lines, 1, Path, []).

parse_lines([], _, _, Acc) -> {ok, lists:reverse(Acc)};
parse_lines([Raw | Rest], N, Path, Acc) ->
    Line = string:trim(Raw),
    case Line of
        <<>> -> parse_lines(Rest, N + 1, Path, Acc);
        <<"#", _/binary>> -> parse_lines(Rest, N + 1, Path, Acc);
        _ ->
            L = case Line of
                    <<"export ", R/binary>> -> string:trim(R, leading);
                    _ -> Line
                end,
            case line(L) of
                {ok, Pair} -> parse_lines(Rest, N + 1, Path, [Pair | Acc]);
                {error, Message} ->
                    {error, unicode:characters_to_binary(io_lib:format("~ts:~b: ~ts", [Path, N, Message]))}
            end
    end.

line(L) ->
    case binary:split(L, <<"=">>) of
        [_] -> {error, io_lib:format("expected `NAME=value`, found `~ts`", [L])};
        [Name0, Value0] ->
            Name = string:trim(Name0),
            case re:run(Name, "^[A-Za-z_][A-Za-z0-9_]*$") of
                nomatch ->
                    {error, io_lib:format("`~ts` is not a variable name (letters, digits and `_`, not starting with a digit)", [Name])};
                _ ->
                    case value(string:trim(Value0), Name) of
                        {ok, V} -> {ok, {Name, V}};
                        E -> E
                    end
            end
    end.

value(<<Q, Rest/binary>>, Name) when Q =:= $"; Q =:= $' ->
    quoted(Rest, Q, <<>>, Name);
value(V, _) -> {ok, V}.

quoted(<<>>, Q, _, Name) ->
    {error, io_lib:format("the value of `~ts` has no closing ~c (a value stays on one line)", [Name, Q])};
quoted(<<Q, Rest/binary>>, Q, Acc, Name) ->
    case string:trim(Rest) of
        <<>> -> {ok, Acc};
        <<"#", _/binary>> -> {ok, Acc};
        Other -> {error, io_lib:format("unexpected `~ts` after the quoted value of `~ts`", [Other, Name])}
    end;
quoted(<<"\\", C, Rest/binary>>, $" = Q, Acc, Name) ->
    Ch = case C of
             $n -> <<"\n">>;
             $t -> <<"\t">>;
             $r -> <<"\r">>;
             _ when C =:= $"; C =:= $\\; C =:= $$ -> <<C>>;
             _ -> <<"\\", C>>
         end,
    quoted(Rest, Q, <<Acc/binary, Ch/binary>>, Name);
quoted(<<C, Rest/binary>>, Q, Acc, Name) ->
    quoted(Rest, Q, <<Acc/binary, C>>, Name).
