# Interfaces for servers

`interface Store for server` lists calls and casts. Every server that has them can be used as a `Store`, so the code that needs a store does not care which one it gets: one in memory for a test, one with a database in production.

The state is left out in the interface, because callers never see it.
