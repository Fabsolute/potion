%% The run-time part of `sql"..."` queries (see src/sql.rs). A `Sql` is
%% `{'$potion_sql', Parts}`: Parts is a list of binaries (text) and
%% `{param, Value}` tuples, in order, with merged queries spliced in. A
%% NULL parameter is the atom `none` (a driver turns it into its client's
%% NULL, as it turns `Date`, `DateTime` and `Json` into what the client
%% takes).
%%
%% The compiler embeds this module as abstract format (sql.forms, made from
%% this file; tests/beam.rs checks the two agree).
-module('Potion.sql@').
-export([text/1, params/1]).

%% The text as Postgres takes it: the parameters are `$1`, `$2`, ... in order.
text({'$potion_sql', Parts}) -> iolist_to_binary(text(Parts, 1)).

text([], _) -> [];
text([{param, _} | Rest], N) -> [$$, integer_to_binary(N) | text(Rest, N + 1)];
text([Text | Rest], N) -> [Text | text(Rest, N)].

%% The parameters' values, in the order of their numbers.
params({'$potion_sql', Parts}) -> [Value || {param, Value} <- Parts].
