# Raise and try

`raise` is for what should never happen: it stops the function, and everything that called it, with a message. Nothing in the types shows it, so for failures a caller should handle, return a `Result`.

`try` runs a call and turns an error into a `Result`. It catches Erlang's errors too, such as the division by zero here.

An error that nobody catches ends the program. Put `share(100, 0);` on a line of its own at the top of `main` to see it.
