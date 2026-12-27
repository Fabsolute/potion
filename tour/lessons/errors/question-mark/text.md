# The question mark: ?

`value?` takes the value out of an `Ok`. Anything else, an `Error` or `#none`, is returned from the function at once.

So the steps that go well read from top to bottom, and the first failure ends the function. If you write the function's return type, it must have room for that failure.
