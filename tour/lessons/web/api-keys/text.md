# API keys

A program that calls your site has no browser, so it sends a key with each request: `authorization: Bearer shop_...`.

`ApiKey.create("shop_")` makes a key: the prefix and 32 random bytes. Show it to its owner once, and keep only `ApiKey.hash(key)`. Whoever reads your database then has no key that works.

`ApiKey.of(req)` is the key that a request brings, or `#none`. Hash it, and look the hash up in your table.
