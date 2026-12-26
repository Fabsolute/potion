# HTML attributes and links

In quotes, a value in an attribute is text. Without quotes it is the whole attribute: `disabled=${sold_out}` writes `disabled` for `true`, and nothing for `false` or `#none`.

In a link, a value is encoded as a part of the address. A value at the start of one has to be a path, or begin with `http`, `https`, `mailto` or `tel`. Anything else, such as `javascript:`, becomes `about:invalid`.

The compiler refuses `${...}` in a `<script>` or a `style`, where no escaping would be safe.

`Html.raw` takes text that is HTML already. Never give it something that a user wrote.
