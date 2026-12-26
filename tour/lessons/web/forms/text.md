# Forms: Http.form

`Http.form<OrderInput>(req)` reads what somebody typed into a form as a struct. Each input goes to the field of its name, and its text becomes an `int`, a `bool` or whatever the field is.

When something does not fit, the `Error` holds a `Form`: the texts as they were typed, and a message for each input that is wrong. Give it to the page that shows the form, and nobody has to type everything again.

A check such as `@Json.min(1)` on a field counts here too. What only the program knows, such as how much is left, you check yourself and add with `with_error`.

The web server refuses a form that a page of another site sent, with a 403. Uploaded files are not read yet.
