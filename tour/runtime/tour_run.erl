%% The Erlang side of one run: loads the program's modules, calls `main`,
%% and prints what it gave. Runs inside the sandbox (src/sandbox.rs), started
%% by src/program.rs with a file that holds
%%   {Files, Module, Void, Structs}.
%% Files: the modules in Erlang abstract format; Void: `main` gives no value;
%% Structs: struct atom => {Name, [{Field, any}]}, for 'Potion.repl@':show/3.
%% or, to show the modules as Erlang source and run nothing,
%%   {show, Files}.
%%
%% The answer is the last line of standard output: a 31 byte, then JSON.
-module(tour_run).
-export([main/0]).

-define(LONGEST, 20000).

main() ->
    [Plan] = init:get_plain_arguments(),
    {ok, [Do]} = file:consult(Plan),
    ok = io:setopts(standard_io, [{encoding, unicode}]),
    case Do of
        {show, Files} -> show(Files);
        {Files, Module, Void, Structs} -> run(Plan, Files, Module, Void, Structs)
    end.

%% As `potion build --emit-erl` writes it.
show(Files) ->
    io:put_chars(lists:join($\n, [source(F) || F <- Files])),
    answer(#{}).

source(File) ->
    {ok, Forms} = file:consult(File),
    [[erl_pp:form(F, [{encoding, unicode}]) | [$\n || element(1, F) =:= function]]
     || F <- Forms, element(1, F) =/= eof, not is_file(F)].

is_file({attribute, _, file, _}) -> true;
is_file(_) -> false.

run(Plan, Files, Module, Void, Structs) ->
    %% OTP's crash reports are pages long; the errors of plain processes and
    %% the program's own warnings stay.
    logger:add_primary_filter(tour, {fun logger_filters:domain/2, {stop, sub, [otp]}}),
    logger:set_handler_config(default, formatter, {logger_formatter, #{single_line => true, template => [level, ": ", msg, "\n"]}}),
    lists:foreach(fun load/1, Files),
    lists:foreach(fun file:delete/1, [Plan | Files]),
    _ = file:del_dir(filename:dirname(Plan)),
    {Pid, Ref} = spawn_monitor(fun() ->
        exit({tour, try {value, Module:main()} catch C:R:S -> {failed, C, R, S} end})
    end),
    receive
        {'DOWN', Ref, process, Pid, {tour, {value, _}}} when Void ->
            answer(#{});
        {'DOWN', Ref, process, Pid, {tour, {value, V}}} ->
            answer(#{value => cut('Potion.repl@':show(V, any, Structs))});
        {'DOWN', Ref, process, Pid, {tour, {failed, _, R, S}}} ->
            answer(maps:merge(#{error => cut(text(R))}, line(S)));
        {'DOWN', Ref, process, Pid, Why} ->
            answer(#{error => cut(["a linked process ended: ", text(Why)])})
    end.

load(File) ->
    {ok, Forms} = file:consult(File),
    {ok, Module, Beam} = compile:forms(Forms, [binary]),
    {module, Module} = code:load_binary(Module, File, Beam).

text(Reason) -> 'Potion.monitor@':'text@'(Reason).

%% The innermost line of the program itself.
line(Stack) ->
    Lines = [L || {_, _, _, At} <- Stack, "main.potion" =:= filename:basename(proplists:get_value(file, At, "")),
                  L <- [proplists:get_value(line, At, 0)], L > 0],
    case Lines of
        [L | _] -> #{line => L};
        [] -> #{}
    end.

cut(Text) ->
    B = unicode:characters_to_binary(Text),
    case string:length(B) > ?LONGEST of
        true -> <<(string:slice(B, 0, ?LONGEST))/binary, "...">>;
        false -> B
    end.

answer(Map) ->
    io:put_chars([$\n, 31, json:encode(Map), $\n]),
    halt(0).
