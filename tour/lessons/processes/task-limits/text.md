# Task limits

`Task.await_within` waits only so many milliseconds and then gives `#none`. The task goes on: wait for it again, or end it with `Task.stop`.

`Task.map_limit` works like `Task.map`, with at most so many at once. That is kinder to a database or to somebody else's server.

An error in a task is raised where you wait for it, so `try` can catch it there.
