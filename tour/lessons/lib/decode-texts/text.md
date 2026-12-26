# Json.decode_texts

Forms and addresses such as `/search?text=tea&page=2` give only texts, and each name may come more than once. `Json.decode_texts<T>` makes a struct of them and turns each text into the type of its field.

A list takes all the texts of its name. A missing `bool` is `false`, an empty text is `#none` for an `Option`, and a default fills in what is missing.

The error names every field that is wrong, not only the first.
