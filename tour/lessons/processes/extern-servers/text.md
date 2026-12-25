# Processes of a library

Many Erlang libraries run a process of their own: a database pool, a web server. An `extern server` puts such a process under your supervisor, with functions that have types.

`start` starts it, under the `name` that Potion gives it. The exported functions get that name first, and callers leave it out: `App.Staff.join("tea", self())`.

Below it is `pg`, which comes with Erlang and keeps groups of processes.
