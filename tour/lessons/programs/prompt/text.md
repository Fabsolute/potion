# The prompt: potion repl

`potion repl` reads Potion a line at a time, runs it, and shows each value with its type:

```text
potion> let xs = [3, 1, 2]
[3, 1, 2] : list<int>
potion> List.sort(xs) |> List.map((x) -> x * 10)
[10, 20, 30] : list<int>
potion> /type Map.get({"tea": 25}, "tea")
Option<int>
```

In a project, it starts your application first, so you can call your own modules and ask your running servers. After a change in a file, `/reload` brings the new code in, and the servers keep their state.

The program here does what those lines do.
