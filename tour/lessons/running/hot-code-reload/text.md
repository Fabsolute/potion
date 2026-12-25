# Hot code reload

A running Potion program can get new code without stopping. Its servers keep their state, and nobody who uses them notices.

The tabs in the row 0.2 are the files that change. The tour runs the first `main`, loads the new code into the same running system, and runs the new `main`. The till still knows about the two teas from before.

On your own machine, `potion start --watch` does this each time you save a file. If the new code does not compile, you see the error and the old code goes on running.
