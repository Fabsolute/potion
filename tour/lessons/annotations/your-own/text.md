# Your own annotations

You have met `@Json.name`, `@deprecated` and `@Http.get`. An annotation is an ordinary exported function, marked with `@annotation<...>`. Between the brackets stands what it goes on. `Field` is a field of a struct.

`annotations<string, Field>(value)` reads them back from a value's struct: every annotation on a field that gives a `string`. Each has the `value` that the function returned, and the `name` of the field.

Put `@Form.label("Tea")` above `main` to see that it does not fit there.
