# HTML: html"..."

`html"..."` is a piece of a web page. Its type is `Html`, not `string`, so text and HTML cannot be mixed up. The compiler checks the tags: remove a `</li>` and run.

A text in `${...}` is escaped. The name of the second tea has a tag in it, and it ends up on the page as text, not as HTML. Nobody can smuggle a script in through a name.

A `Html` goes in as it is, and so does a list of them. `#none` writes nothing, which leaves a part out.

`Html.to_string` gives the text to send.
