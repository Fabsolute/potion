# Your own JSON names: Json.Key

`@Json.name` is an ordinary annotation that gives a `Json.Key`. Any annotation that gives one names the field's key, so you can write your own when all keys follow a rule.

Here every key of a shop's JSON starts with `shop_`. The rule stands in one place, and the fields only say the rest.

The compiler works out the key, so the function is `pure` and its body is one expression. A field has one key: put `@Json.name("cost")` next to `@Shop.key("price")` and see.
