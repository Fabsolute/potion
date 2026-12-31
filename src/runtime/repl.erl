%% `potion repl`: the Erlang side of the prompt. `potion` compiles each
%% input into a module of its own and sends one request per line on
%% standard input, as an Erlang term:
%%   {load, [{File, Mode}]}.   load the abstract format in File (Mode:
%%                             `always`, or `missing`: only if the module
%%                             is not there yet, for run-time modules)
%%   {run, Module, Args, Names, Value, Structs}.
%%                             call Module:run(Args...) with the values of
%%                             the prompt variables Args; it returns
%%                             {ok, [Value,] Vars...}: Vars are the new values
%%                             of Names; Value is shown by its type Value
%%                             (`none`: there is none)
%%   {forget, Names}.          drop prompt variables
%%   {reload, Modules, From, To}.
%%                             load a new build, as `potion start --watch`
%%   interrupt.                stop the running line (Ctrl-C)
%% The end of standard input stops the system. Each answer is one line on
%% standard output: a 31 byte, then JSON; what the code prints comes
%% between them.
%%
%% Each line runs in a process of its own, which traps exits and lives on
%% after the line, so the servers, tasks and linked processes it started
%% keep their owner; the end of one of them (not a normal one) is told as
%% an event. Ctrl-C stops the running line's process only. The modules of
%% earlier lines are never purged: lambdas made there may still run.
%%
%% The compiler embeds this module as abstract format (repl.forms, made
%% from this file; tests/beam.rs checks the two agree).
-module('Potion.repl@').
-export([main/0, show/3]).

main() ->
    process_flag(trap_exit, true),
    ok = io:setopts(standard_io, [{encoding, unicode}]),
    %% A failure is shown by its line: OTP's own reports would repeat it.
    logger:add_primary_filter(potion_repl, {fun logger_filters:domain/2, {stop, sub, [otp]}}),
    logger:add_primary_filter(potion_repl_emulator, {fun emulator/2, []}),
    Ctl = self(),
    spawn_link(fun() -> read(Ctl) end),
    answer(#{ready => true}),
    loop(#{}).

emulator(#{meta := #{error_logger := #{emulator := true}}}, _) -> stop;
emulator(_, _) -> ignore.

read(Ctl) ->
    case io:read(standard_io, '') of
        {ok, Term} -> Ctl ! {request, Term}, read(Ctl);
        {error, Why} -> Ctl ! {request, {bad, Why}}, read(Ctl);
        _ -> erlang:halt(0)
    end.

loop(Vars) ->
    receive
        {request, {load, Files}} ->
            answer(load(Files)),
            loop(Vars);
        {request, {run, Module, Args, Names, Value, Structs}} ->
            loop(run(Vars, Module, Args, Names, Value, Structs));
        {request, {forget, Names}} ->
            answer(#{ok => true}),
            loop(maps:without(Names, Vars));
        {request, {reload, Mods, From, To}} ->
            answer(reload(Mods, From, To)),
            loop(Vars);
        {request, interrupt} ->
            loop(Vars);
        {request, Other} ->
            answer(#{error => error, text => io_lib:format("unknown request ~0tp", [Other])}),
            loop(Vars);
        {linked, P, Why} ->
            linked(P, Why),
            loop(Vars);
        _ ->
            loop(Vars)
    end.

load(Files) ->
    try
        lists:foreach(fun load_one/1, Files),
        #{ok => true}
    catch
        throw:{load, Text} -> #{error => error, text => Text}
    end.

load_one({File, Mode}) ->
    {ok, Forms} = file:consult(File),
    {attribute, _, module, Module} = lists:keyfind(module, 3, Forms),
    case Mode =:= missing andalso code:which(Module) =/= non_existing of
        true ->
            ok;
        false ->
            case compile:forms(Forms, [binary, return_errors, debug_info]) of
                {ok, Module, Bin} -> ok;
                {ok, Module, Bin, _} -> ok;
                Error -> Bin = none, throw({load, io_lib:format("~s: ~0tp", [File, Error])})
            end,
            %% A module declared again at the prompt: its code from two
            %% declarations ago goes (processes still running it end).
            _ = code:purge(Module),
            case code:load_binary(Module, File, Bin) of
                {module, Module} -> ok;
                {error, Why} -> throw({load, io_lib:format("cannot load ~s: ~0tp", [Module, Why])})
            end
    end.

run(Vars, Module, Args, Names, Value, Structs) ->
    Ctl = self(),
    Values = [maps:get(A, Vars) || A <- Args],
    {Pid, Ref} = spawn_monitor(fun() -> line(Ctl, Module, Values) end),
    running(Vars, Pid, Ref, Names, Value, Structs).

running(Vars, Pid, Ref, Names, Value, Structs) ->
    receive
        {done, Pid, Result} ->
            demonitor(Ref, [flush]),
            [ok | Rest] = tuple_to_list(Result),
            {Shown, New} =
                case Value of
                    none -> {null, Rest};
                    _ -> {show(hd(Rest), Value, Structs), tl(Rest)}
                end,
            answer(#{ok => true, value => Shown}),
            maps:merge(Vars, maps:from_list(lists:zip(Names, New)));
        {failed, Pid, Class, Reason} ->
            demonitor(Ref, [flush]),
            answer(#{error => Class, text => 'Potion.monitor@':text(Reason)}),
            Vars;
        {request, interrupt} ->
            demonitor(Ref, [flush]),
            exit(Pid, kill),
            answer(#{interrupted => true}),
            Vars;
        {'DOWN', Ref, process, Pid, Why} ->
            answer(#{error => exit, text => 'Potion.monitor@':text(Why)}),
            Vars;
        {linked, P, Why} ->
            linked(P, Why),
            running(Vars, Pid, Ref, Names, Value, Structs);
        {request, quit} ->
            erlang:halt(0)
    end.

%% The process of one line: runs it, then stays, the owner of what it
%% started.
line(Ctl, Module, Values) ->
    process_flag(trap_exit, true),
    try apply(Module, run, Values) of
        Result -> Ctl ! {done, self(), Result}
    catch
        Class:Reason -> Ctl ! {failed, self(), Class, Reason}
    end,
    stay(Ctl).

stay(Ctl) ->
    receive
        {'EXIT', _, normal} -> ok;
        {'EXIT', _, shutdown} -> ok;
        {'EXIT', P, Why} -> Ctl ! {linked, P, Why};
        _ -> ok
    end,
    stay(Ctl).

linked(P, Why) ->
    answer(#{event => iolist_to_binary(io_lib:format("a linked process <pid ~s> ended: ~ts", [pid(P), 'Potion.monitor@':text(Why)]))}).

%% Its report is printed as `potion start --watch` prints it.
reload(Mods, From, To) ->
    try
        'Potion.watch@':reload(Mods, From, To),
        #{ok => true}
    catch
        Class:Reason -> #{error => Class, text => 'Potion.monitor@':text(Reason)}
    end.

answer(Map) ->
    io:put_chars([31, json(Map), $\n]).

%% A value in Potion's notation, by its type: `int`, `float`, `bool`,
%% `atom`, `string`, `bytes`, `function`, `pid`, `server`, `any`,
%% `{lit, Atom}`, `{list, T}`, `{tuple, [T]}`, `{map, K, V}`,
%% `{union, [T]}`, `{struct, Module}` (Structs: Module => {Name, [{Field,
%% T}]}). A value whose type says little is shown by its shape.
show(V, T, Structs) -> unicode:characters_to_binary(text(V, T, Structs)).

text(V, bool, _) when is_boolean(V) -> atom_to_list(V);
text(V, string, _) when is_binary(V) -> string(V);
text(V, bytes, _) when is_binary(V) -> bytes(V);
text(V, {list, T}, S) when is_list(V) -> ["[", lists:join(", ", [text(E, T, S) || E <- V]), "]"];
text(V, {tuple, Ts}, S) when is_tuple(V), tuple_size(V) =:= length(Ts) -> tuple([text(E, T, S) || {E, T} <- lists:zip(tuple_to_list(V), Ts)]);
text(V, {map, K, T}, S) when is_map(V) -> map([{text(Key, K, S), text(Val, T, S)} || {Key, Val} <- lists:sort(maps:to_list(V))]);
text(V, {union, Ts}, S) ->
    case [T || T <- Ts, fits(V, T, S)] of
        [T | _] -> text(V, T, S);
        [] -> text(V, any, S)
    end;
text(V, {struct, _}, S) -> text(V, any, S);
%% A supervisor's child of this node: its name, as before it had its node.
text({Name, Node}, server, S) when is_atom(Name), Node =:= node() -> shape(Name, S);
text({via, M, {Pool, Key, Node}}, server, S) when Node =:= node() -> shape({via, M, {Pool, Key}}, S);
text(V, {lit, A}, _) when V =:= A -> atom(A);
text(V, _, S) -> shape(V, S).

%% By the value's shape alone.
shape(true, _) -> "true";
shape(false, _) -> "false";
shape(A, _) when is_atom(A) -> atom(A);
shape(N, _) when is_integer(N) -> integer_to_list(N);
shape(F, _) when is_float(F) -> float_to_list(F, [short]);
shape(B, _) when is_binary(B) ->
    case printable(B) of
        true -> string(B);
        false -> bytes(B)
    end;
shape(T, S) when is_tuple(T) -> tuple([shape(E, S) || E <- tuple_to_list(T)]);
shape(L, S) when is_list(L) -> ["[", lists:join(", ", [shape(E, S) || E <- L]), "]"];
%% A struct value: a record of its module (`Name(field: value, ...)`, the
%% fields as the struct has them), or an Elixir struct (a map). The stack
%% trace of a `Failure` would hide the rest.
shape(V, S) when is_record(V, 'Potion.Core.Failure', 'Failure') ->
    ["Failure(class: ", shape(records:get(class, V), S), ", reason: ", shape(records:get(reason, V), S), ", stack: ...)"];
shape(V, S) when is_record(V) ->
    M = records:get_module(V),
    case S of
        #{M := {Name, Fields}} ->
            [Name, "(", lists:join(", ", [[atom_to_list(F), ": ", text(field(F, V), T, S)] || {F, T} <- Fields]), ")"];
        _ ->
            Name = atom_to_list(records:get_name(V)),
            [Name, "(", lists:join(", ", [[atom_to_list(F), ": ", shape(records:get(F, V), S)] || F <- records:get_field_names(V)]), ")"]
    end;
shape(#{'__struct__' := M} = V, S) ->
    case S of
        #{M := {Name, Fields}} ->
            [Name, "(", lists:join(", ", [[atom_to_list(F), ": ", text(maps:get(F, V, undefined), T, S)] || {F, T} <- Fields]), ")"];
        _ ->
            Name = lists:last(string:split(atom_to_list(M), ".", all)),
            [Name, "(", lists:join(", ", [[atom_to_list(K), ": ", shape(X, S)] || {K, X} <- lists:sort(maps:to_list(V)), K =/= '__struct__']), ")"]
    end;
shape(M, S) when is_map(M) -> map([{shape(K, S), shape(X, S)} || {K, X} <- lists:sort(maps:to_list(M))]);
shape(P, _) when is_pid(P) -> ["<pid ", pid(P), ">"];
shape(F, _) when is_function(F) -> "<function>";
shape(R, _) when is_reference(R) -> "<ref>";
shape(P, _) when is_port(P) -> "<port>".

fits(V, int, _) -> is_integer(V);
fits(V, float, _) -> is_float(V);
fits(V, bool, _) -> is_boolean(V);
fits(V, atom, _) -> is_atom(V);
fits(V, string, _) -> is_binary(V) andalso printable(V);
fits(V, bytes, _) -> is_binary(V);
fits(V, {lit, A}, _) -> V =:= A;
fits(V, {list, _}, _) -> is_list(V);
fits(V, {tuple, Ts}, S) ->
    is_tuple(V) andalso tuple_size(V) =:= length(Ts) andalso
        lists:all(fun({E, T}) -> fits(E, T, S) end, lists:zip(tuple_to_list(V), Ts));
fits(V, {map, _, _}, _) -> is_map(V) andalso not is_map_key('__struct__', V);
fits(V, {struct, M}, _) ->
    (is_record(V) andalso records:get_module(V) =:= M) orelse (is_map(V) andalso maps:get('__struct__', V, none) =:= M);
fits(V, {union, Ts}, S) -> lists:any(fun(T) -> fits(V, T, S) end, Ts);
fits(V, function, _) -> is_function(V);
fits(V, pid, _) -> is_pid(V);
fits(V, server, _) -> is_pid(V) orelse is_atom(V) orelse (is_tuple(V) andalso (tuple_size(V) =:= 2 orelse tuple_size(V) =:= 3));
fits(_, _, _) -> true.

%% A field of a struct value (one made by older code may not have it).
field(F, V) ->
    try records:get(F, V) catch error:_ -> undefined end.

printable(B) ->
    case unicode:characters_to_list(B) of
        L when is_list(L) -> io_lib:printable_unicode_list(L);
        _ -> false
    end.

tuple([One]) -> ["(", One, ",)"];
tuple(Items) -> ["(", lists:join(", ", Items), ")"].

map(Pairs) -> ["{", lists:join(", ", [[K, ": ", V] || {K, V} <- Pairs]), "}"].

atom(A) ->
    Text = atom_to_list(A),
    Plain = case Text of
        [C | _] when (C >= $a andalso C =< $z) orelse (C >= $A andalso C =< $Z) orelse C =:= $_ ->
            lists:all(fun(X) -> (X >= $a andalso X =< $z) orelse (X >= $A andalso X =< $Z) orelse (X >= $0 andalso X =< $9) orelse X =:= $_ end, Text);
        _ -> false
    end,
    case Plain of
        true -> [$# | Text];
        false -> [$#, string(unicode:characters_to_binary(Text))]
    end.

string(B) ->
    Chars = case unicode:characters_to_list(B) of
        L when is_list(L) -> L;
        _ -> binary_to_list(B)
    end,
    [$", quote(Chars), $"].

quote([]) -> [];
quote([$$, ${ | Rest]) -> ["\\${" | quote(Rest)];
quote([$" | Rest]) -> ["\\\"" | quote(Rest)];
quote([$\\ | Rest]) -> ["\\\\" | quote(Rest)];
quote([$\n | Rest]) -> ["\\n" | quote(Rest)];
quote([$\t | Rest]) -> ["\\t" | quote(Rest)];
quote([C | Rest]) -> [C | quote(Rest)].

bytes(B) -> ["bytes[", lists:join(", ", [integer_to_list(X) || <<X>> <= B]), "]"].

pid(P) ->
    "<" ++ Inner = pid_to_list(P),
    lists:droplast(Inner).

json(Map) when is_map(Map) ->
    Pairs = [[json_string(atom_to_binary(K)), $:, json(V)] || {K, V} <- lists:sort(maps:to_list(Map))],
    [${, lists:join($,, Pairs), $}];
json(true) -> "true";
json(null) -> "null";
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
escape(C) when C < 32 -> io_lib:format("\\u~4.16.0b", [C]);
escape(C) -> [C].
