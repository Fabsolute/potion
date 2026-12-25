# Printing

Most lessons only return a value. To print while the program runs, call Erlang's own `io` module: an `extern module` block says which of its functions you use, and with which types.

Every Erlang and Elixir function can be reached this way. The last chapter has more about it.

This `main` has no return type, so it gives no value (`void`), and there is no `=>` line.
