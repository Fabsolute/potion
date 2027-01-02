#!/usr/bin/env bash
# Usage: test-counts.sh <log>...
# The number of tests in each log of `cargo test` or `potion test`, as a
# Markdown table. Fails when a log has none: its tests did not run.
set -eu
echo "| Tests | Passed | Failed | Ignored |"
echo "| --- | ---: | ---: | ---: |"
for log in "$@"; do
    awk -v log_name="$(basename "$log" .log)" '
        function row(name, passed, failed, ignored) {
            if (passed + failed + ignored == 0) return
            printf "| %s: %s | %d | %d | %d |\n", log_name, name, passed, failed, ignored
            total += passed + failed + ignored
        }
        # cargo test: the program, then its result.
        $1 == "Running" { name = ($2 == "unittests") ? $3 : $2 }
        $1 == "Doc-tests" { name = "doc-tests" }
        /^test result:/ {
            match($0, /[0-9]+ passed/); passed = substr($0, RSTART, RLENGTH) + 0
            match($0, /[0-9]+ failed/); failed = substr($0, RSTART, RLENGTH) + 0
            match($0, /[0-9]+ ignored/); ignored = substr($0, RSTART, RLENGTH) + 0
            row(name, passed, failed, ignored)
        }
        # potion test: `12 tests, 1 failed`.
        /^[0-9]+ tests?, ([0-9]+ failed|all passed)/ {
            failed = ($3 == "all") ? 0 : $3 + 0
            row("potion test", $1 - failed, failed, 0)
        }
        END { if (total == 0) { printf "| %s: **no tests ran** | 0 | 0 | 0 |\n", log_name; exit 1 } }
    ' "$log" || missing=1
done
exit "${missing:-0}"
