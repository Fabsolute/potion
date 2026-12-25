# Middleware

Things that every request needs, such as logging or a header, are functions too: they take a handler and give a new one. So they are piped on behind the router.

`potion_web` has `Http.logged` and `Http.cors`. Writing your own takes a few lines: `branded` below adds a header to every reply.

Who is asking is no middleware but a plain function that gives a `Result`. `Auth.user(req)?` gives the user or ends the request with a 401, and the compiler knows which of your functions have a user.
