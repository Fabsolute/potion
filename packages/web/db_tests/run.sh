#!/bin/sh
# Makes the table anew, and runs the tests in it.
set -e
if [ -z "$1" ]; then
    echo "usage: ./run.sh postgres://user:password@host:port/database" >&2
    exit 2
fi
cd "$(dirname "$0")"
psql "$1" -q -v ON_ERROR_STOP=1 -c "set client_min_messages = warning" -c "drop table if exists sessions"
psql "$1" -q -v ON_ERROR_STOP=1 -f ../sessions.sql
DATABASE_URL="$1" ${POTION:-potion} test
