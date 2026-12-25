# Tests: test and assert

Tests are part of the language. Those of `Fees.potion` go in `Fees.test.potion` next to it, in a `partial module Fees`, so they can also call its private functions.

`assert` takes a condition, and shows both sides when a comparison fails. `assert const pattern = value` fails when the pattern does not match, and otherwise gives you its names.

`potion test` runs them, each in a process of its own. The tour runs them after `main`. One of the tests in `Fees.test.potion` is wrong: can you fix it?
