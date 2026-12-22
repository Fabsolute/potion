#!/usr/bin/env escript
%% Prints keyed.erl as the abstract format the compiler embeds:
%%   escript src/runtime/forms.escript src/runtime/keyed.erl > src/runtime/keyed.forms
main([File]) ->
    {ok, Forms} = epp:parse_file(File, []),
    [halt(1) || {error, _} <- Forms],
    [io:format("~w.~n", [F]) || F <- Forms, not (element(1, F) =:= attribute andalso element(3, F) =:= file)].
