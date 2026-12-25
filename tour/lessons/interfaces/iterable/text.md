# Iterable

`for` and comprehensions go over any struct that implements the lib's `Iterable`: its one function, `iterate`, gives the elements as a stream. The next lesson is about streams.

Lists, maps and streams are `Iterable` too, so `count` below takes all of them.
