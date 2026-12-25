# Clauses

A function can be written as clauses: its signature first, ending in `;`, and below it one line per case. The first clause whose pattern fits runs.

Patterns can be values, ranges such as `1..9` (both ends included), names, and `_` for anything. A guard, `if (...)`, asks for more.

The clauses must cover every value. Remove the last one to see the error.
