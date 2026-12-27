#!/usr/bin/env escript
%% Used by `potion release`: makes the OTP release package of a project.
%%
%%   builder.escript Name Vsn Work OtpRoot IncludeErts Out ExtraPath...
%%
%% Work/lib holds the project's application and potion_env (each as
%% App/ebin), Work/extra the files added at the package's root (bin/,
%% potion.toml). ExtraPath: more ebin directories (Hex packages, Elixir).
%% The applications are found in those and in OtpRoot/lib; the release
%% holds the project's application and every application it needs, plus
%% sasl (for release_handler). Writes Out (a .tar.gz) in OTP's layout:
%% lib/App-Vsn, releases/Vsn (.rel, start.boot), erts-Vsn when included.
-mode(compile).

main([Name, Vsn, Work, OtpRoot, IncludeErts, Out | ExtraPaths]) ->
    try
        build(Name, Vsn, Work, OtpRoot, IncludeErts =:= "true", Out, ExtraPaths)
    catch
        throw:{potion, Message} ->
            io:format(standard_error, "error: ~ts~n", [Message]),
            halt(1)
    end.

build(Name, Vsn, Work, OtpRoot, IncludeErts, Out, ExtraPaths) ->
    Own = filelib:wildcard(filename:join([Work, "lib", "*", "ebin"])),
    Otp = filelib:wildcard(filename:join([OtpRoot, "lib", "*", "ebin"])),
    Paths = Own ++ ExtraPaths ++ Otp,
    App = list_to_atom(Name),
    Needed = closure([kernel, stdlib, sasl, App], Paths, []),
    %% OTP applications nothing lists, but whose modules the program calls
    %% (`httpc` of inets): in the release, and started only by the program
    %% itself, as in `potion run`.
    More = [Dir || Dir <- Otp, not lists:any(fun({A, _}) -> filelib:is_regular(filename:join(Dir, atom_to_list(A) ++ ".app")) end, Needed)],
    Apps = closure(called(filename:join([Work, "lib", Name, "ebin"]), More), Paths, Needed),
    %% systools needs every listed application, optional ones too: an
    %% optional one that is not there is left out of the `.app` copy.
    drop_missing_optional(Work, Apps, Paths),
    Paths1 = filelib:wildcard(filename:join([Work, "lib", "*", "ebin"])) ++ ExtraPaths ++ Otp,
    ErtsVsn = case filelib:wildcard(filename:join(OtpRoot, "erts-*")) of
                  [Dir | _] -> lists:nthtail(5, filename:basename(Dir));
                  [] -> erlang:system_info(version)
              end,
    RelDir = filename:join(Work, "rel"),
    ok = filelib:ensure_path(RelDir),
    RelName = filename:join(RelDir, Name),
    %% The project's application is only loaded by the boot: bin/<name>
    %% starts it, so that a failure is one line, as in `potion run`.
    Rel = {release, {Name, Vsn}, {erts, ErtsVsn},
           [case A =:= App orelse not lists:keymember(A, 1, Needed) of true -> {A, V, load}; false -> {A, V} end
            || {A, V} <- lists:reverse(Apps)]},
    ok = file:write_file(RelName ++ ".rel", io_lib:format("~p.~n", [Rel])),
    Opts = [{path, Paths1}, {outdir, RelDir}, silent],
    check(systools:make_script(RelName, Opts)),
    %% start_clean.boot (kernel, stdlib, sasl): `bin/<name> update` runs
    %% in a VM of its own.
    Clean = filename:join(RelDir, "start_clean"),
    CleanRel = {release, {"start_clean", Vsn}, {erts, ErtsVsn},
                [{A, proplists:get_value(A, Apps)} || A <- [kernel, stdlib, sasl]]},
    ok = file:write_file(Clean ++ ".rel", io_lib:format("~p.~n", [CleanRel])),
    check(systools:make_script(Clean, Opts)),
    CleanDest = filename:join([Work, "extra", "releases", Vsn, "start_clean.boot"]),
    ok = filelib:ensure_dir(CleanDest),
    {ok, _} = file:copy(Clean ++ ".boot", CleanDest),
    TarOpts = Opts ++ [{erts, OtpRoot} || IncludeErts],
    check(systools:make_tar(RelName, TarOpts)),
    %% The package: systools' tar plus the extra files, packed again.
    Pkg = filename:join(Work, "pkg"),
    ok = erl_tar:extract(RelName ++ ".tar.gz", [{cwd, Pkg}, compressed]),
    copy_tree(filename:join(Work, "extra"), Pkg),
    Files = filelib:fold_files(Pkg, ".*", true, fun(F, Acc) -> [F | Acc] end, []),
    Prefix = length(filename:split(Pkg)),
    Entries = [{filename:join(lists:nthtail(Prefix, filename:split(F))), F} || F <- lists:sort(Files)],
    ok = erl_tar:create(Out, Entries, [compressed]),
    io:format("~ts~n", [ErtsVsn]).

check(ok) -> ok;
check({ok, _, _}) -> ok;
check({error, Mod, Error}) -> throw({potion, Mod:format_error(Error)});
check(error) -> throw({potion, "systools failed"}).

%% The applications `Names` need, each once, with their versions.
closure([], _, Acc) -> Acc;
closure([A | Rest], Paths, Acc) ->
    case lists:keymember(A, 1, Acc) of
        true -> closure(Rest, Paths, Acc);
        false ->
            {_, Props} = app_file(A, Paths),
            Optional = proplists:get_value(optional_applications, Props, []),
            Needs = [N || N <- proplists:get_value(applications, Props, [])
                              ++ proplists:get_value(included_applications, Props, []),
                          not lists:member(N, Optional) orelse find_app(N, Paths) =/= none],
            closure(Needs ++ Rest, Paths, [{A, proplists:get_value(vsn, Props)} | Acc])
    end.

%% The applications in the directories `Otp` with a module that one in
%% `Ebin` calls, also through others (`httpc` calls `ssl`).
called(Ebin, Otp) ->
    %% erts is there without being listed.
    Where = maps:from_list([{list_to_atom(filename:basename(F, ".beam")), F}
                            || Dir <- Otp, F <- filelib:wildcard(filename:join(Dir, "*.beam")),
                               not filelib:is_regular(filename:join(Dir, "erts.app"))]),
    Seen = reach(filelib:wildcard(filename:join(Ebin, "*.beam")), Where, #{}),
    Dirs = lists:usort([filename:dirname(F) || F <- maps:keys(Seen)]) -- [Ebin],
    [list_to_atom(filename:basename(F, ".app")) || Dir <- Dirs, F <- filelib:wildcard(filename:join(Dir, "*.app"))].

reach([], _, Seen) -> Seen;
reach([Beam | Rest], Where, Seen) when is_map_key(Beam, Seen) -> reach(Rest, Where, Seen);
reach([Beam | Rest], Where, Seen) ->
    Calls = case beam_lib:chunks(Beam, [imports]) of
                {ok, {_, [{imports, I}]}} -> lists:usort([M || {M, _, _} <- I]);
                _ -> []
            end,
    reach([maps:get(M, Where) || M <- Calls, is_map_key(M, Where)] ++ Rest, Where, Seen#{Beam => true}).

find_app(A, Paths) ->
    File = atom_to_list(A) ++ ".app",
    case [filename:join(P, File) || P <- Paths, filelib:is_regular(filename:join(P, File))] of
        [F | _] -> F;
        [] -> none
    end.

app_file(A, Paths) ->
    case find_app(A, Paths) of
        none -> throw({potion, io_lib:format("the release needs application `~ts`, which is not found", [A])});
        F ->
            {ok, [{application, A, Props}]} = file:consult(F),
            {F, Props}
    end.

%% A Hex package's `.app` naming an optional application that is not in the
%% release: copied under Work/lib without it, and put first on the path.
drop_missing_optional(Work, Apps, Paths) ->
    lists:foreach(
      fun({A, _}) ->
              {F, Props} = app_file(A, Paths),
              Optional = proplists:get_value(optional_applications, Props, []),
              Missing = [O || O <- Optional, not lists:keymember(O, 1, Apps)],
              case Missing of
                  [] -> ok;
                  _ ->
                      Keep = fun(K) -> [N || N <- proplists:get_value(K, Props, []), not lists:member(N, Missing)] end,
                      New = lists:keystore(applications, 1,
                                           lists:keystore(optional_applications, 1, Props, {optional_applications, Keep(optional_applications)}),
                                           {applications, Keep(applications)}),
                      Dir = filename:join([Work, "lib", atom_to_list(A), "ebin"]),
                      ok = filelib:ensure_path(Dir),
                      [{ok, _} = file:copy(B, filename:join(Dir, filename:basename(B)))
                       || B <- filelib:wildcard(filename:join(filename:dirname(F), "*"))],
                      ok = file:write_file(filename:join(Dir, filename:basename(F)),
                                           io_lib:format("~p.~n", [{application, A, New}]))
              end
      end, Apps).

copy_tree(From, To) ->
    filelib:fold_files(From, ".*", true,
                       fun(F, _) ->
                               Rel = lists:nthtail(length(filename:split(From)), filename:split(F)),
                               Dest = filename:join([To | Rel]),
                               ok = filelib:ensure_dir(Dest),
                               {ok, _} = file:copy(F, Dest),
                               {ok, Info} = file:read_file_info(F),
                               ok = file:write_file_info(Dest, Info),
                               ok
                       end, ok).
