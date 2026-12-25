%% Converts a server's state (or a struct's value) between versions of the
%% project: the `migrate A to B { ... }` blocks of its module, then the
%% automatic rules (a field kept as it is, a new field with its default, a
%% removed field dropped). Struct values inside the state are converted by
%% their own modules' blocks.
%%
%% Every server and struct module M exports:
%%   M:'$potion_migrations'() -> [{A, B, Ups, Downs}]: one per block, versions
%%     as normalized binaries (<<"0.1.0">>). Ups = [{Field, Fun, Params}]: the
%%     newer version's Field is Fun applied to the older version's Params.
%%     Downs is the same backwards, or none when the block has an `upgrade`
%%     and no `downgrade` (it cannot be gone back past).
%%   M:'$potion_state'() -> {Vsn, [{Field, Default, Type}]}: the project's
%%     version (or undefined), and the fields with {default, Value} or none
%%     and their type as text.
%%
%% A version without a block did not change the state. With blocks, a
%% version older than the oldest block is not supported.
%%
%% A state, like any struct value, is a record of its module, made with the
%% fields its code had (a value made by older code keeps the older fields).
%% While converting, a struct value is a map of its fields with its module
%% under '$potion_struct'; the target version's module makes the record
%% again from it ('$potion_new'). A conversion that is not for the code
%% loaded now (going down, before the older code is loaded) leaves such
%% maps: the older code's code_change makes them records.
%%
%% The compiler embeds this module as abstract format (migrate.forms, made
%% from this file; tests/beam.rs checks the two agree).
-module('Potion.migrate@').
-export([code_change/4, convert/6, plan/6, path/4, key/1]).

-define(STRUCT, '$potion_struct').

%% A server's code_change/3: Extra = {potion, From, To} goes up.
code_change(M, _Old, S, {potion, From, To}) ->
    convert(M, up, From, To, S, own);
code_change(_, _, S, _) ->
    {ok, S}.

%% State of version From (a record of M, or such a map), as the module M
%% of the newer version converts it, to version To. Target: own (M's
%% record, made by M), keep (a map of the fields as the blocks leave them),
%% or [{Field, Default}] (a map of an older version's fields, going down).
%% Gives {ok, State} or {error, {potion_migrate, Why}}.
convert(M, Dir, From, To, State, Target) ->
    try
        case path(M:'$potion_migrations'(), Dir, From, To) of
            {error, _} = E -> E;
            {ok, Path} ->
                S1 = lists:foldl(fun step/2, as_map(State), [Convs || {_, Convs} <- Path]),
                S2 = maps:map(fun(?STRUCT, V) -> V; (F, V) -> inner(F, V, Dir, From, To) end, S1),
                {ok, normalize(M, S2, Target)}
        end
    catch
        throw:{potion_migrate, Why} -> {error, {potion_migrate, Why}};
        Class:Reason -> {error, {potion_migrate, {failed, Class, Reason}}}
    end.

%% A struct value as a map of its fields, its module under '$potion_struct'.
as_map(V) when is_record(V) ->
    maps:from_list([{?STRUCT, records:get_module(V)} | [{F, records:get(F, V)} || F <- records:get_field_names(V)]]);
as_map(#{?STRUCT := _} = V) ->
    V.

%% One block: every new value is computed from the state before it.
step(Conversions, S) ->
    New = [{F, apply(Fun, [get(P, S) || P <- Params])} || {F, Fun, Params} <- Conversions],
    maps:merge(S, maps:from_list(New)).

get(F, S) ->
    case S of
        #{F := V} -> V;
        _ -> throw({potion_migrate, {missing_field, F}})
    end.

%% Struct values anywhere in a field's value (lists, tuples, maps, records).
%% A struct's own blocks see its fields as they are, then `convert` converts
%% the struct values in them (once: they are not converted before).
inner(F, V, Dir, From, To) when is_record(V) ->
    struct_value(F, V, records:get_module(V), Dir, From, To);
inner(F, #{?STRUCT := Mod} = V, Dir, From, To) ->
    struct_value(F, V, Mod, Dir, From, To);
inner(F, V, Dir, From, To) when is_map(V) ->
    maps:map(fun(_, X) -> inner(F, X, Dir, From, To) end, V);
inner(F, V, Dir, From, To) when is_list(V) ->
    inner_list(F, V, Dir, From, To);
inner(F, V, Dir, From, To) when is_tuple(V) ->
    list_to_tuple([inner(F, X, Dir, From, To) || X <- tuple_to_list(V)]);
inner(_, V, _, _, _) ->
    V.

%% An improper list's tail is left as it is.
inner_list(F, [H | T], Dir, From, To) -> [inner(F, H, Dir, From, To) | inner_list(F, T, Dir, From, To)];
inner_list(_, T, _, _, _) -> T.

%% A value of struct module Mod, by Mod's code (a record of a module that is
%% not a Potion struct is left as it is).
struct_value(F, V, Mod, Dir, From, To) ->
    _ = code:ensure_loaded(Mod),
    case erlang:function_exported(Mod, '$potion_migrations', 0) of
        true ->
            T = case Dir of up -> own; down -> keep end,
            case convert(Mod, Dir, From, To, V, T) of
                {ok, V2} -> V2;
                {error, {potion_migrate, Why}} -> throw({potion_migrate, {field, F, Why}})
            end;
        false -> V
    end.

%% The converted fields S as Target wants them (see convert/6).
normalize(_, S, keep) ->
    S;
normalize(M, S, own) ->
    {_, Fs} = M:'$potion_state'(),
    erlang:apply(M, '$potion_new', [value(F, D, S) || {F, D, _} <- Fs]);
normalize(M, S, Fields) ->
    maps:from_list([{?STRUCT, M} | [{F, value(F, D, S)} || {F, D} <- Fields]]).

value(F, D, S) ->
    case S of
        #{F := V} -> V;
        _ ->
            case D of
                {default, V} -> V;
                none -> throw({potion_migrate, {missing_field, F}})
            end
    end.

%% Whether State, of the other version of M's module (going up: the
%% older; going down: the newer), can be converted by M (the newer
%% version's module) without a restart: ok, or {restart, Why}. Others maps
%% each module whose code changes to its other version's '$potion_state'():
%% M's own, and those of the structs whose values are in State. A field is
%% fine when a block on the way makes it, when the other version has it
%% with the same type, or when it is new with a default. A function value
%% in the state needs a restart: it holds the old code.
plan(M, Dir, From, To, Others, State) ->
    case has_fun(State) of
        true -> {restart, function_value};
        false ->
            Structs = lists:usort(structs_in(State, [])) -- [M],
            first_problem([plan_one(Mod, Dir, From, To, Others) || Mod <- [M | Structs]])
    end.

first_problem([]) -> ok;
first_problem([ok | Rest]) -> first_problem(Rest);
first_problem([Problem | _]) -> Problem.

plan_one(Mod, Dir, From, To, Others) ->
    case maps:find(Mod, Others) of
        error -> ok;
        {ok, {_, OtherFields}} ->
            _ = code:ensure_loaded(Mod),
            case erlang:function_exported(Mod, '$potion_migrations', 0) of
                false -> {restart, {no_longer_a_struct, Mod}};
                true ->
                    case path(Mod:'$potion_migrations'(), Dir, From, To) of
                        {error, {potion_migrate, Why}} -> {restart, {Mod, Why}};
                        {ok, Path} ->
                            Made = lists:usort([F || {_, Convs} <- Path, {F, _, _} <- Convs]),
                            {_, MyFields} = Mod:'$potion_state'(),
                            {Have, Want} = case Dir of
                                               up -> {OtherFields, MyFields};
                                               down -> {MyFields, OtherFields}
                                           end,
                            case missing_param(Path, [F || {F, _, _} <- Have]) of
                                {missing, P} -> {restart, {Mod, {missing_field, P}}};
                                ok ->
                                    Bad = [{F, Why} || {F, D, T} <- Want, not lists:member(F, Made),
                                                       Why <- [field_problem(lists:keyfind(F, 1, Have), D, T)], Why =/= ok],
                                    case Bad of
                                        [] -> ok;
                                        [{F, Why} | _] -> {restart, {Mod, field, F, Why}}
                                    end
                            end
                    end
            end
    end.

%% A block's parameter that the state before it has no field for (one
%% from a version before the field existed, with no block that made it).
missing_param([], _) -> ok;
missing_param([{_, Convs} | Rest], Have) ->
    case [P || {_, _, Params} <- Convs, P <- Params, not lists:member(P, Have)] of
        [P | _] -> {missing, P};
        [] -> missing_param(Rest, Have ++ [F || {F, _, _} <- Convs])
    end.

%% The modules of the struct values in a term.
structs_in(V, Acc) when is_record(V) ->
    lists:foldl(fun structs_in/2, [records:get_module(V) | Acc], fields_of(V));
structs_in(#{?STRUCT := Mod} = V, Acc) ->
    maps:fold(fun(_, X, A) -> structs_in(X, A) end, [Mod | Acc], maps:remove(?STRUCT, V));
structs_in(V, Acc) when is_map(V) -> maps:fold(fun(_, X, A) -> structs_in(X, A) end, Acc, V);
structs_in([H | T], Acc) -> structs_in(T, structs_in(H, Acc));
structs_in(V, Acc) when is_tuple(V) -> structs_in(tuple_to_list(V), Acc);
structs_in(_, Acc) -> Acc.

has_fun(F) when is_function(F) -> true;
has_fun(V) when is_record(V) -> lists:any(fun has_fun/1, fields_of(V));
has_fun(V) when is_map(V) -> lists:any(fun has_fun/1, maps:values(V));
has_fun([H | T]) -> has_fun(H) orelse has_fun(T);
has_fun(V) when is_tuple(V) -> has_fun(tuple_to_list(V));
has_fun(_) -> false.

fields_of(V) -> [records:get(F, V) || F <- records:get_field_names(V)].

field_problem({_, _, T}, _, T) -> ok;
field_problem({_, _, Old}, _, New) -> {type_changed, Old, New};
field_problem(false, {default, _}, _) -> ok;
field_problem(false, none, _) -> no_default.

%% The blocks to run, in order: [{Version, Conversions}].
path(_, _, Same, Same) -> {ok, []};
path([], _, _, _) -> {ok, []};
path(Steps, Dir, From, To) ->
    Points = lists:usort([key(V) || {A, B, _, _} <- Steps, V <- [A, B]]),
    Ks = [{key(A), key(B), Up, Down} || {A, B, Up, Down} <- Steps],
    case {eff(key(From), Points), eff(key(To), Points)} of
        {none, _} -> {error, {potion_migrate, {unsupported_version, From}}};
        {_, none} -> {error, {potion_migrate, {unsupported_version, To}}};
        {F, T} when Dir =:= up -> walk_up(F, T, Ks, Points, []);
        {F, T} -> walk_down(F, T, Ks, Points, [])
    end.

%% The newest version with a block at or before V: its state is V's.
eff(V, Points) ->
    case [P || P <- Points, P =< V] of
        [] -> none;
        Ps -> lists:max(Ps)
    end.

walk_up(Cur, Goal, _, _, Acc) when Cur >= Goal -> {ok, lists:reverse(Acc)};
walk_up(Cur, Goal, Ks, Points, Acc) ->
    %% The block from here that goes furthest (a direct block wins).
    case [{B, Up} || {A, B, Up, _} <- Ks, A =:= Cur, B =< Goal] of
        [] ->
            %% No block from here: the next version has this state, if no
            %% block ends there.
            [Next | _] = [P || P <- Points, P > Cur],
            case lists:any(fun({_, B, _, _}) -> B =:= Next end, Ks) of
                false -> walk_up(Next, Goal, Ks, Points, Acc);
                true -> {error, {potion_migrate, {no_way, unkey(Cur), unkey(Next)}}}
            end;
        Found ->
            {B, Up} = lists:max(Found),
            walk_up(B, Goal, Ks, Points, [{unkey(B), Up} | Acc])
    end.

walk_down(Cur, Goal, _, _, Acc) when Cur =< Goal -> {ok, lists:reverse(Acc)};
walk_down(Cur, Goal, Ks, Points, Acc) ->
    case [{A, Down} || {A, B, _, Down} <- Ks, B =:= Cur, A >= Goal] of
        [] ->
            [Prev | _] = lists:reverse([P || P <- Points, P < Cur]),
            case lists:any(fun({A, _, _, _}) -> A =:= Prev end, Ks) of
                false -> walk_down(Prev, Goal, Ks, Points, Acc);
                true -> {error, {potion_migrate, {no_way, unkey(Cur), unkey(Prev)}}}
            end;
        Found ->
            {A, Down} = lists:min(Found),
            case Down of
                none -> {error, {potion_migrate, {no_way_back, unkey(Cur), unkey(A)}}};
                _ -> walk_down(A, Goal, Ks, Points, [{unkey(A), Down} | Acc])
            end
    end.

%% A version as a term that compares as Semantic Versioning does.
key(V) when is_binary(V) ->
    {Core, Pre} = case binary:split(V, <<"-">>) of
                      [C] -> {C, none};
                      [C, P] -> {C, P}
                  end,
    Nums = [binary_to_integer(N) || N <- binary:split(Core, <<".">>, [global])],
    [Ma, Mi, Pa] = lists:sublist(Nums ++ [0, 0, 0], 3),
    case Pre of
        none -> {Ma, Mi, Pa, 1, [], V};
        _ -> {Ma, Mi, Pa, 0, [id(I) || I <- binary:split(Pre, <<".">>, [global])], V}
    end.

id(I) ->
    try {0, binary_to_integer(I)} catch error:badarg -> {1, I} end.

unkey(K) -> element(6, K).
