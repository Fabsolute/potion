# Making streams

`Stream.unfold` makes a stream from a state: each step gives the next element and the next state, or `#none` to end. It suits anything that comes in pages.

`Stream.chunk` hands out the elements in groups, `zip` pairs two streams, and a `for` takes one element at a time.

`fetch` runs only for the pages that somebody asks for: the third is never fetched here.
