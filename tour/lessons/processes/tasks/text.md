# Tasks

When you only want a result from another process, use a `Task`: `Task.start` runs a function in a process of its own, and `Task.await` waits for what it returns.

`Task.map` does it for every element of a list. The five naps below take 200 milliseconds each, and about as long together.
