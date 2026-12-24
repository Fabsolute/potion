%% Benchmarks examples/Crypto.potion. Run through bench/crypto.sh, which builds
%% the module twice (with and without the NIF) and runs this in each build.
-module(crypto_bench).
-export([main/1]).

main([Label]) ->
    M = 'Potion.Crypto',
    Native = M:'$potion_native'(),
    D = M:rsa_d(),
    C = M:rsa_encrypt(123456789),
    Cases = [
        {"mulmod (61-bit)",         200000, fun() -> M:mulmod(2305843009213693900, 1234567890123456789, 2305843009213693951) end},
        {"powmod (61-bit exponent)",  2000, fun() -> M:powmod(3, 2305843009213693000, 2305843009213693951) end},
        {"rsa_encrypt",              5000, fun() -> M:rsa_encrypt(123456789) end},
        {"rsa_decrypt",              2000, fun() -> M:rsa_decrypt(C, D) end},
        {"is_prime (2^61-1)",         500, fun() -> M:is_prime(2305843009213693951) end},
        {"is_prime (2^63-25)",        500, fun() -> M:is_prime(9223372036854775783) end},
        {"is_prime (2^64+13)",         50, fun() -> M:is_prime(18446744073709551629) end},
        {"next_prime (10^12)",        200, fun() -> M:next_prime(1000000000000) end},
        {"dh_agree",                  500, fun() -> M:dh_agree(3, 123456789012345, 987654321098765) end}
    ],
    io:format("~s (NIF loaded: ~p)~n", [Label, Native]),
    lists:foreach(fun({Name, N, F}) ->
        F(), % warm up
        {Us, _} = timer:tc(fun() -> loop(F, N) end),
        io:format("  ~-26s ~6w calls  ~9.2f us/call~n", [Name, N, Us / N])
    end, Cases).

loop(_, 0) -> ok;
loop(F, N) -> F(), loop(F, N - 1).
