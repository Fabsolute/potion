%% Potion's test runner: `potion test` calls main/1 with the tests to run.
%%
%% Each test runs in a process of its own, one after another. The process
%% ends with `shutdown`, so the servers and supervisors it started (linked to
%% it) end too, and the next test starts only once the names they had are
%% free. A test fails on a failed `assert`, an error, the end of a linked
%% process, or after 60 s.
%%
%% For each test one line goes to standard output: a 31 byte (unit
%% separator), then the result as JSON, which `potion test` shows.
-module('Potion.test@').
-export([main/1, main/2, show/1]).

-define(LIMIT, 60000).
-define(GONE_WITHIN, 5000).

%% Tests: [{Module, Function}]. Each result names its test by its place in
%% the list (from 1).
main(Tests) ->
    main(Tests, ?LIMIT).

%% With a time limit for each test, in milliseconds.
main(Tests, Limit) ->
    %% A failure is shown by its test: OTP's own reports (a crash, a
    %% supervisor ending) would only repeat it.
    logger:add_primary_filter(potion_test, {fun logger_filters:domain/2, {stop, sub, [otp]}}),
    %% Nor the VM's own "Error in process" report of a crashed process: it
    %% comes late and could land in the middle of a later test's output.
    logger:add_primary_filter(potion_test_emulator, {fun emulator/2, []}),
    lists:foldl(fun(T, I) -> run(T, I, Limit), I + 1 end, 1, Tests),
    %% The last lines of the log, too.
    logger_std_h:filesync(default),
    halt(0).

emulator(#{meta := #{error_logger := #{emulator := true}}}, _) -> stop;
emulator(_, _) -> ignore.

run({Module, Function}, Index, Limit) ->
    Before = registered(),
    Runner = self(),
    {Pid, Ref} = spawn_monitor(fun() -> body(Runner, Module, Function) end),
    Result =
        receive
            {'DOWN', Ref, process, Pid, Reason} -> ended(Pid, Reason)
        after Limit ->
            exit(Pid, kill),
            receive {'DOWN', Ref, process, Pid, _} -> ok end,
            flush(Pid),
            #{result => timeout, ms => Limit}
        end,
    gone(Before, erlang:monotonic_time(millisecond) + ?GONE_WITHIN),
    emit(Result#{index => Index}).

%% The test's process: the result, then the end that takes the processes it
%% linked along.
body(Runner, Module, Function) ->
    Result =
        try Module:Function() of
            _ -> #{result => pass}
        catch
            Class:Reason:Stack ->
                case failed_assert(Reason, 4) of
                    {ok, Assert} -> Assert;
                    none -> (place(Stack))#{result => error, class => Class, reason => 'Potion.monitor@':text(Reason)}
                end
        end,
    {links, Links} = process_info(self(), links),
    Runner ! {result, self(), Result, [P || P <- Links, is_pid(P)]},
    exit(shutdown).

%% A failed `assert`, maybe inside another error (an `assert` that failed in
%% a linked process, or in a task that was awaited).
failed_assert({'$potion_assert', File, Line, Col, Detail}, _) ->
    {ok, (detail(Detail))#{result => assert, file => File, line => Line, col => Col}};
failed_assert(_, 0) ->
    none;
failed_assert(T, Depth) when is_tuple(T) ->
    failed_assert(tuple_to_list(T), Depth);
failed_assert([H | T], Depth) ->
    case failed_assert(H, Depth - 1) of
        none -> failed_assert(T, Depth);
        Found -> Found
    end;
failed_assert(_, _) ->
    none.

detail({compare, Op, Left, Right}) -> #{kind => compare, op => Op, left => show(Left), right => show(Right)};
detail({no_match, Value}) -> #{kind => no_match, value => show(Value)};
detail(false) -> #{kind => false}.

%% Where an error happened: the first frame of Potion code.
place(Stack) ->
    Potion = [
        {File, Line}
     || {M, _, _, Info} <- Stack,
        is_atom(M),
        lists:prefix("Potion.", atom_to_list(M)),
        {file, File} <- [lists:keyfind(file, 1, Info)],
        {line, Line} <- [lists:keyfind(line, 1, Info)]
    ],
    case Potion of
        [{File, Line} | _] -> #{file => unicode:characters_to_binary(File), line => Line};
        [] -> #{}
    end.

%% The result the process sent before it ended; or the end of a linked
%% process took it (it sent nothing).
ended(Pid, Reason) ->
    receive
        {result, Pid, Result, Links} ->
            wait_for(Links),
            Result
    after 0 ->
        case failed_assert(Reason, 4) of
            {ok, Assert} -> Assert;
            none -> #{result => linked, reason => 'Potion.monitor@':text(Reason)}
        end
    end.

flush(Pid) ->
    receive {result, Pid, _, _} -> ok after 0 -> ok end.

%% Until the linked processes have ended.
wait_for(Pids) ->
    Refs = [monitor(process, P) || P <- Pids],
    Deadline = erlang:monotonic_time(millisecond) + ?GONE_WITHIN,
    lists:foreach(
        fun(R) ->
            Left = max(0, Deadline - erlang:monotonic_time(millisecond)),
            receive {'DOWN', R, process, _, _} -> ok after Left -> demonitor(R, [flush]) end
        end,
        Refs
    ).

%% Until the names of Potion servers and supervisors registered during the
%% test are free again (the next test may start the same ones); past the
%% deadline, their processes are killed. Other names (OTP's own) stay.
gone(Before, Deadline) ->
    case [N || N <- registered() -- Before, lists:prefix("Potion.", atom_to_list(N))] of
        [] ->
            ok;
        Names ->
            case erlang:monotonic_time(millisecond) > Deadline of
                true ->
                    [exit(P, kill) || N <- Names, P <- [whereis(N)], is_pid(P)],
                    timer:sleep(10),
                    gone(Before, Deadline + ?GONE_WITHIN);
                false ->
                    timer:sleep(5),
                    gone(Before, Deadline)
            end
    end.

%% --- Output ------------------------------------------------------------

emit(Map) ->
    io:put_chars([31, json(Map), $\n]).

json(Map) when is_map(Map) ->
    Pairs = [[json_string(atom_to_binary(K)), $:, json(V)] || {K, V} <- lists:sort(maps:to_list(Map))],
    [${, lists:join($,, Pairs), $}];
json(N) when is_integer(N) -> integer_to_binary(N);
json(A) when is_atom(A) -> json_string(atom_to_binary(A));
json(B) when is_binary(B) -> json_string(B);
json(L) when is_list(L) -> json_string(unicode:characters_to_binary(L)).

json_string(B) ->
    Chars = case unicode:characters_to_list(B) of
        L when is_list(L) -> L;
        _ -> binary_to_list(B)
    end,
    [$", [escape(C) || C <- Chars], $"].

escape($") -> "\\\"";
escape($\\) -> "\\\\";
escape($\n) -> "\\n";
escape($\r) -> "\\r";
escape($\t) -> "\\t";
escape(C) when C < 32; C > 126, C < 16#10000 -> io_lib:format("\\u~4.16.0b", [C]);
escape(C) when C >= 16#10000 ->
    %% Plain ASCII on any terminal: a pair of UTF-16 halves.
    D = C - 16#10000,
    [io_lib:format("\\u~4.16.0b", [16#D800 + (D bsr 10)]), io_lib:format("\\u~4.16.0b", [16#DC00 + (D band 16#3FF)])];
escape(C) -> [C].

%% A value as Potion writes it: `"text"`, `#ok`, `(1, "a")`, `[1, 2]`,
%% `User(name: "Ada")`.
show(V) -> unicode:characters_to_binary(text(V)).

text(true) -> "true";
text(false) -> "false";
text(A) when is_atom(A) -> [$# | atom_to_list(A)];
text(N) when is_integer(N) -> integer_to_list(N);
text(F) when is_float(F) -> float_to_list(F, [short]);
text(B) when is_binary(B) ->
    case unicode:characters_to_list(B) of
        L when is_list(L) ->
            case io_lib:printable_unicode_list(L) of
                true -> [$", [quote(C) || C <- L], $"];
                false -> bytes(B)
            end;
        _ -> bytes(B)
    end;
text(T) when is_tuple(T) -> ["(", lists:join(", ", [text(E) || E <- tuple_to_list(T)]), ")"];
text(L) when is_list(L) -> ["[", lists:join(", ", [text(E) || E <- L]), "]"];
text(V) when is_record(V) ->
    %% (A `Failure`'s stack trace would hide the rest.)
    Failure = records:get_module(V) =:= 'Potion.Core.Failure',
    Fields = [
        [atom_to_list(F), ": ", case Failure andalso F =:= stack of true -> "..."; false -> text(records:get(F, V)) end]
     || F <- records:get_field_names(V)
    ],
    [atom_to_list(records:get_name(V)), "(", lists:join(", ", Fields), ")"];
text(#{'__struct__' := S} = M) ->
    Name = lists:last(string:split(atom_to_list(S), ".", all)),
    Fields = [[atom_to_list(K), ": ", text(V)] || {K, V} <- lists:sort(maps:to_list(M)), K =/= '__struct__'],
    [Name, "(", lists:join(", ", Fields), ")"];
text(M) when is_map(M) ->
    ["{", lists:join(", ", [[text(K), ": ", text(V)] || {K, V} <- lists:sort(maps:to_list(M))]), "}"];
text(Other) -> io_lib:format("~0tp", [Other]).

quote($") -> "\\\"";
quote($\\) -> "\\\\";
quote($\n) -> "\\n";
quote($\t) -> "\\t";
quote(C) -> [C].

bytes(B) -> ["bytes[", lists:join(", ", [integer_to_list(X) || <<X>> <= B]), "]"].
