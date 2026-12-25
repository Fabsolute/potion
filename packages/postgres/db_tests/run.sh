#!/bin/sh
# Makes the schema anew in an empty database, and runs the tests in it.
set -e
if [ -z "$1" ]; then
    echo "usage: ./run.sh postgres://user:password@host:port/an_empty_database" >&2
    exit 2
fi
cd "$(dirname "$0")"
# PostGIS's tables are in `public` too, so the schema goes with them.
psql "$1" -q -v ON_ERROR_STOP=1 -c "set client_min_messages = warning" \
    -c "drop schema public cascade" -c "create schema public"
for file in schema/*.sql; do
    psql "$1" -q -v ON_ERROR_STOP=1 -f "$file"
done
DATABASE_URL="$1" potion test
