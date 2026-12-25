%% `Json.decode<T>(text)` and `Json.encode(value)` (lib/Json.potion).
%%
%% The compiler turns each call into a call of decode/2 or encode/2 with a
%% description of the concrete type, a constant term (or, in a function
%% with `<T: json>`, one built from the description of `T` the call passed;
%% option/1 and number/1 help there):
%%
%%   int | int64 | float | bool | string | null | json | date | datetime
%%   {list, D} | {map, D} | {option, D}
%%   {atoms, [{Text, Atom}]}               atom literals, written as strings
%%   {struct, Module, [{Key, Field, D, required | {default, Value}}]}
%%                                         all the fields, in the order of
%%                                         the definition; a value is a
%%                                         record of Module
%%   {union, [D]}                          members of different JSON kinds
%%   {rec, Id, D} | {ref, Id}              a recursive type and a use of it
%%
%% It reads and writes JSON with Erlang's own `json` module (OTP 27+).
%%
%% The compiler embeds this module as abstract format (json.forms, made
%% from this file; tests/beam.rs checks the two agree).
-module('Potion.json@').
-export([decode/2, encode/2, option/1, number/1]).

-define(INT64_MIN, -9223372036854775808).
-define(INT64_MAX, 9223372036854775807).

decode(Text, D) ->
    %% A key given twice: the last one wins.
    Decoders = #{object_finish => fun(Acc, Old) -> {maps:from_list(lists:reverse(Acc)), Old} end},
    try json:decode(Text, ok, Decoders) of
        {Value, ok, Rest} ->
            case blank(Rest) of
                true ->
                    case read(Value, D, #{}, []) of
                        {ok, V} -> {ok, V};
                        {error, Path, Expected, Found} ->
                            {error, iolist_to_binary([place(Path), "expected ", Expected, ", found ", Found])}
                    end;
                false -> {error, <<"invalid JSON: text after the value">>}
            end
    catch
        error:unexpected_end -> {error, <<"invalid JSON: the text ends before the value does">>};
        error:{invalid_byte, Byte} -> {error, iolist_to_binary(["invalid JSON: unexpected ", byte_text(Byte)])};
        error:{unexpected_sequence, Bytes} -> {error, iolist_to_binary(["invalid JSON: unexpected `", Bytes, "`"])}
    end.

%% `Option<T>` of a `T: json`, whose description the call passed: `null`
%% would mean two things if a `T` may be `null` itself (an `Option`, `Json`),
%% which the compiler cannot tell there.
option(D) ->
    case lists:member(null, kinds(D)) of
        true -> erlang:error({json_null_twice, D});
        false -> {option, D}
    end.

%% A `T: number`, from what the call passed for it (see 'Potion.num@'):
%% `0` for an `int`, `0.0` for a `float`, `int64`.
number(T) when is_integer(T) -> int;
number(T) when is_float(T) -> float;
number(int64) -> int64.

blank(<<C, Rest/binary>>) when C =:= $\s; C =:= $\t; C =:= $\n; C =:= $\r -> blank(Rest);
blank(<<>>) -> true;
blank(_) -> false.

byte_text(Byte) when Byte >= 32, Byte < 127 -> ["`", Byte, "`"];
byte_text(Byte) -> io_lib:format("byte ~B", [Byte]).

%% `[2].age: `, `age: `, or nothing at the top.
place([]) -> [];
place(Path) ->
    [First | Rest] = lists:reverse(Path),
    [segment(First, false), [segment(S, true) || S <- Rest], ": "].

segment(Key, Dot) when is_binary(Key) -> key(Key, Dot);
segment(I, _) -> ["[", integer_to_binary(I), "]"].

key(Key, Dot) ->
    case re:run(Key, "^[A-Za-z_][A-Za-z0-9_]*$", [{capture, none}]) of
        match when Dot -> [".", Key];
        match -> Key;
        nomatch -> ["[", json:encode(Key), "]"]
    end.

found(null) -> "null";
found(V) when is_boolean(V) -> "bool";
found(V) when is_integer(V) -> "int";
found(V) when is_float(V) -> "float";
found(V) when is_binary(V) -> "string";
found(V) when is_list(V) -> "array";
found(V) when is_map(V) -> "object".

expected(int, _) -> "int";
expected(int64, _) -> "int64";
expected(float, _) -> "float";
expected(bool, _) -> "bool";
expected(string, _) -> "string";
expected(null, _) -> "null";
expected(json, _) -> "JSON";
expected(date, _) -> "a date (\"2026-12-24\")";
expected(datetime, _) -> "a date and time (\"2026-12-24T09:30:00Z\")";
expected({list, _}, _) -> "array";
expected({map, _}, _) -> "object";
expected({struct, _, _}, _) -> "object";
expected({option, D}, Env) -> [expected(D, Env), " or null"];
expected({atoms, Pairs}, _) -> lists:join(" or ", [json:encode(T) || {T, _} <- Pairs]);
expected({union, Ds}, Env) -> lists:join(" or ", [expected(D, Env) || D <- Ds]);
expected({rec, _, D}, Env) -> expected(D, Env);
expected({ref, Id}, Env) -> expected(maps:get(Id, Env), Env).

fail(V, D, Env, Path) -> {error, Path, expected(D, Env), found(V)}.

read(V, int, _, _) when is_integer(V) -> {ok, V};
read(V, int64, _, Path) when is_integer(V) ->
    case V >= ?INT64_MIN andalso V =< ?INT64_MAX of
        true -> {ok, V};
        false -> {error, Path, "int64", "a number out of its range"}
    end;
read(V, float, _, _) when is_number(V) -> {ok, float(V)};
read(V, bool, _, _) when is_boolean(V) -> {ok, V};
read(V, string, _, _) when is_binary(V) -> {ok, V};
read(null, null, _, _) -> {ok, null};
read(V, json, _, _) -> {ok, V};
read(V, date, _, Path) when is_binary(V) ->
    case parse_date(V) of
        {ok, Date} -> {ok, Date};
        error -> {error, Path, expected(date, #{}), ["\"", V, "\""]}
    end;
read(V, datetime, _, Path) when is_binary(V) ->
    case parse_datetime(V) of
        {ok, Ms} -> {ok, 'Potion.DateTime':'$potion_new'(Ms)};
        error -> {error, Path, expected(datetime, #{}), ["\"", V, "\""]}
    end;
read(V, {list, D}, Env, Path) when is_list(V) -> read_list(V, D, Env, Path, 0, []);
read(V, {map, D}, Env, Path) when is_map(V) -> read_map(maps:to_list(V), D, Env, Path, #{});
read(null, {option, _}, _, _) -> {ok, none};
read(V, {option, D}, Env, Path) ->
    case read(V, D, Env, Path) of
        {ok, X} -> {ok, {ok, X}};
        {error, P, _, F} when P =:= Path -> {error, P, expected({option, D}, Env), F};
        Error -> Error
    end;
read(V, {atoms, Pairs}, _, Path) when is_binary(V) ->
    case lists:keyfind(V, 1, Pairs) of
        {_, Atom} -> {ok, Atom};
        false -> {error, Path, expected({atoms, Pairs}, #{}), ["\"", V, "\""]}
    end;
read(V, {struct, Module, Fields}, Env, Path) when is_map(V) -> read_fields(Fields, V, Env, Path, Module, []);
read(V, {union, _} = U, Env, Path) ->
    {union, Ds} = looked_up(U, Env),
    case pick(V, Ds) of
        {ok, D} -> read(V, D, Env, Path);
        error -> fail(V, {union, Ds}, Env, Path)
    end;
read(V, {rec, Id, D}, Env, Path) -> read(V, D, Env#{Id => D}, Path);
read(V, {ref, Id}, Env, Path) -> read(V, maps:get(Id, Env), Env, Path);
read(V, D, Env, Path) -> fail(V, D, Env, Path).

read_list([], _, _, _, _, Acc) -> {ok, lists:reverse(Acc)};
read_list([X | Xs], D, Env, Path, I, Acc) ->
    case read(X, D, Env, [I | Path]) of
        {ok, Y} -> read_list(Xs, D, Env, Path, I + 1, [Y | Acc]);
        Error -> Error
    end.

read_map([], _, _, _, Acc) -> {ok, Acc};
read_map([{K, X} | Rest], D, Env, Path, Acc) ->
    case read(X, D, Env, [K | Path]) of
        {ok, Y} -> read_map(Rest, D, Env, Path, Acc#{K => Y});
        Error -> Error
    end.

%% A missing or `null` Option field is `#none`; a missing field with a
%% default takes the default; extra keys are left out. The struct's module
%% builds the value from the fields (all of them, in the order of the
%% definition: Fields lists them so).
read_fields([], _, _, _, Module, Acc) -> {ok, erlang:apply(Module, '$potion_new', lists:reverse(Acc))};
read_fields([{Key, _Field, D, Default} | Rest], Object, Env, Path, Module, Acc) ->
    Got = case maps:find(Key, Object) of
        {ok, X} -> read(X, D, Env, [Key | Path]);
        error ->
            case {Default, option(D, Env)} of
                {{default, Value}, _} -> {ok, Value};
                {required, true} -> {ok, none};
                {required, false} -> {error, [Key | Path], expected(D, Env), "nothing (the field is missing)"}
            end
    end,
    case Got of
        {ok, Y} -> read_fields(Rest, Object, Env, Path, Module, [Y | Acc]);
        Error -> Error
    end.

%% A union member that is the type being defined (`struct Cell(v: int |
%% Cell)`) looked up, so it has a kind.
looked_up({union, Ds}, Env) -> {union, [case D of {ref, Id} -> maps:get(Id, Env); _ -> D end || D <- Ds]}.

option({option, _}, _) -> true;
option({ref, Id}, Env) -> option(maps:get(Id, Env), Env);
option({rec, _, D}, Env) -> option(D, Env);
option(_, _) -> false.

%% The member of a union for a JSON value: one of its kind, an exact one
%% first (`3` is an int before a float).
pick(V, Ds) ->
    Kind = kind(V),
    case [D || D <- Ds, hd(kinds(D)) =:= Kind] of
        [D | _] -> {ok, D};
        [] ->
            case [D || D <- Ds, lists:member(Kind, kinds(D))] of
                [D | _] -> {ok, D};
                [] -> error
            end
    end.

kind(null) -> null;
kind(V) when is_boolean(V) -> bool;
kind(V) when is_integer(V) -> integer;
kind(V) when is_float(V) -> float;
kind(V) when is_binary(V) -> string;
kind(V) when is_list(V) -> array;
kind(V) when is_map(V) -> object.

kinds(int) -> [integer];
kinds(int64) -> [integer];
kinds(float) -> [float, integer];
kinds(bool) -> [bool];
kinds(string) -> [string];
kinds(null) -> [null];
kinds(json) -> [null, bool, integer, float, string, array, object];
kinds(date) -> [string];
kinds(datetime) -> [string];
kinds({atoms, _}) -> [string];
kinds({list, _}) -> [array];
kinds({map, _}) -> [object];
kinds({struct, _, _}) -> [object];
kinds({option, D}) -> kinds(D) ++ [null];
kinds({union, Ds}) -> lists:append([kinds(D) || D <- Ds]);
kinds({rec, _, D}) -> kinds(D);
kinds({ref, _}) -> [].

parse_date(Text) ->
    case re:run(Text, "^(\\d{4})-(\\d{2})-(\\d{2})$", [{capture, all_but_first, binary}]) of
        {match, [Y, M, D]} ->
            {Year, Month, Day} = {binary_to_integer(Y), binary_to_integer(M), binary_to_integer(D)},
            case calendar:valid_date(Year, Month, Day) of
                true -> {ok, 'Potion.Date':'$potion_new'(Year, Month, Day)};
                false -> error
            end;
        nomatch -> error
    end.

%% As `DateTime.parse` (lib/DateTime.potion): an offset is needed.
parse_datetime(Text) ->
    RE = "^(\\d{4})-(\\d{2})-(\\d{2})[Tt ](\\d{2}):(\\d{2}):(\\d{2})(?:\\.(\\d+))?(?:([Zz])|([+-])(\\d{2})(?::?(\\d{2}))?)$",
    case re:run(Text, RE, [{capture, all_but_first, binary}]) of
        {match, Parts} ->
            [Y, Mo, D, H, Mi, S, Fraction, Z, Sign, OH, OM] = Parts ++ lists:duplicate(11 - length(Parts), <<>>),
            [Year, Month, Day, Hour, Minute, Second] = [binary_to_integer(P) || P <- [Y, Mo, D, H, Mi, S]],
            Ms = binary_to_integer(binary:part(<<Fraction/binary, "000">>, 0, 3)),
            OffsetMinutes = case OM of <<>> -> 0; _ -> binary_to_integer(OM) end,
            Offset = case Z of
                <<>> ->
                    O = binary_to_integer(OH) * 60 + OffsetMinutes,
                    case Sign of <<"-">> -> -O; _ -> O end;
                _ -> 0
            end,
            Valid = calendar:valid_date(Year, Month, Day) andalso Hour < 24 andalso Minute < 60
                andalso Second < 60 andalso OffsetMinutes < 60,
            case Valid of
                true ->
                    Seconds = calendar:datetime_to_gregorian_seconds({{Year, Month, Day}, {Hour, Minute, Second}}) - 62167219200,
                    {ok, Seconds * 1000 + Ms - Offset * 60000};
                false -> error
            end;
        nomatch -> error
    end.

encode(Value, D) ->
    Encoder = fun
        ({'$object', Pairs}, E) -> json:encode_key_value_list(Pairs, E);
        (Other, E) -> json:encode_value(Other, E)
    end,
    iolist_to_binary(json:encode(write(Value, D, #{}), Encoder)).

write(V, int, _) -> V;
write(V, int64, _) -> V;
write(V, float, _) -> V;
write(V, bool, _) -> V;
write(V, string, _) -> V;
write(null, null, _) -> null;
write(V, json, _) -> V;
write(V, date, _) ->
    iolist_to_binary(io_lib:format("~4..0B-~2..0B-~2..0B", [records:get(F, V) || F <- [year, month, day]]));
write(V, datetime, _) ->
    unicode:characters_to_binary(calendar:system_time_to_rfc3339(records:get(unix_ms, V), [{unit, millisecond}, {offset, "Z"}]));
write(V, {list, D}, Env) -> [write(X, D, Env) || X <- V];
write(V, {map, D}, Env) -> maps:map(fun(_, X) -> write(X, D, Env) end, V);
write(none, {option, _}, _) -> null;
write({ok, X}, {option, D}, Env) -> write(X, D, Env);
write(V, {atoms, _}, _) -> atom_to_binary(V);
write(V, {struct, _, Fields}, Env) ->
    {'$object', [{Key, write(records:get(Field, V), D, Env)} || {Key, Field, D, _} <- Fields]};
write(V, {union, Ds}, Env) ->
    [D | _] = [D || D <- Ds, is(V, D, Env)],
    write(V, D, Env);
write(V, {rec, Id, D}, Env) -> write(V, D, Env#{Id => D});
write(V, {ref, Id}, Env) -> write(V, maps:get(Id, Env), Env).

%% Whether a value is of the type a union member describes.
is(V, int, _) -> is_integer(V);
is(V, int64, _) -> is_integer(V);
is(V, float, _) -> is_float(V);
is(V, bool, _) -> is_boolean(V);
is(V, string, _) -> is_binary(V);
is(V, null, _) -> V =:= null;
is(_, json, _) -> true;
is(V, date, _) -> is_record(V, 'Potion.Date', 'Date');
is(V, datetime, _) -> is_record(V, 'Potion.DateTime', 'DateTime');
is(V, {list, _}, _) -> is_list(V);
is(V, {map, _}, _) -> is_map(V);
is(V, {struct, Module, _}, _) -> is_record(V) andalso records:get_module(V) =:= Module;
is(V, {option, _}, _) -> V =:= none orelse (is_tuple(V) andalso tuple_size(V) =:= 2 andalso element(1, V) =:= ok);
is(V, {atoms, Pairs}, _) -> is_atom(V) andalso lists:keymember(V, 2, Pairs);
is(V, {union, Ds}, Env) -> lists:any(fun(D) -> is(V, D, Env) end, Ds);
is(V, {rec, Id, D}, Env) -> is(V, D, Env#{Id => D});
is(V, {ref, Id}, Env) -> is(V, maps:get(Id, Env), Env).
