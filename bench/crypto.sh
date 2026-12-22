#!/bin/sh
# Builds examples/Crypto.potion with and without the NIF and benchmarks both.
set -e
cd "$(dirname "$0")/.."
cargo build --release -q
OUT=_build/bench
rm -rf "$OUT"
./target/release/potion build examples/Crypto.potion -o "$OUT/nif" >/dev/null
./target/release/potion build examples/Crypto.potion -o "$OUT/beam" --no-nif >/dev/null
erlc -o "$OUT" bench/crypto_bench.erl
erl -noshell -pa "$OUT" -pa "$OUT/nif" -eval 'crypto_bench:main(["NIF"]), halt().'
erl -noshell -pa "$OUT" -pa "$OUT/beam" -eval 'crypto_bench:main(["BEAM"]), halt().'
