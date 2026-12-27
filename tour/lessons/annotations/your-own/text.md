# Your own annotations

You have met `@Json.name`, `@deprecated` and `@Http.get`. An annotation is an ordinary exported function, marked with `@annotation<...>`. Between the brackets stands what it goes on. `Field` is a field of a struct.

`annotations<string, Field, Booking>()` reads them back: every annotation on a field of `Booking` that gives a `string`. Each has the `value` that the function returned, and the `name` of the field. The compiler does the reading, so the program holds only the result.

Put `@Form.label("Tea")` above `main` to see that it does not fit there.
