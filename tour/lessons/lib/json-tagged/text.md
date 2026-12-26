# Json.Tagged

A chat sends messages of several kinds, and the JSON has to say which one it is. A struct with `: Json.Tagged<#say>` writes `"type":"say"` in front of its fields.

`Json.decode<Msg>` reads that tag, takes the right struct, and `match` does the rest. The tag may stand anywhere in the object. A missing or unknown one is an `Error` that lists the tags it could have been.

If the other side calls the key `kind`, write `Json.Tagged<#say, #kind>`.

Give `Quit` the tag `#say` too: the compiler refuses to read a `Msg`, as it could no longer tell the two apart.
