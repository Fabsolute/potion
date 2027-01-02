#!/usr/bin/env bash
# Usage: test-notes.sh <log>...
# Shows the number of tests of each log, and the tests that failed, on the
# page of the run (GitHub's annotations).
set -eu
for log in "$@"; do
    name=$(basename "$log" .log)
    "$(dirname "$0")/test-counts.sh" "$log" | awk -F'|' -v name="$name" '
        NR > 2 { passed += $3; failed += $4; ignored += $5 }
        END { printf "::notice title=%s::%d passed, %d failed, %d ignored\n", name, passed, failed, ignored }'
    # cargo test: `test name ... FAILED`. potion test: `FAIL  Module: name`.
    { grep -E '^test .* \.\.\. FAILED$|^FAIL ' "$log" || true; } | head -9 | sed "s/^/::error title=$name::/"
done
