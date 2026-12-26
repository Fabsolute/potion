# SealedCookie

`SealedCookie<T>` keeps a value of your own type in the browser, encrypted. Nobody can read it there, and `read` gives `#none` for a cookie that was changed, is too old or was sealed with another secret. So it can say who is logged in, without a table of sessions on the server.

The secret has at least 32 random characters. `openssl rand -base64 32` makes one, and a real program reads it with `Env.require("COOKIE_SECRET")`, never from its code. To change it, put the new secret in front of the old one in the list.

A cookie that was sent stays good until its `max_age` is over, 14 days unless you say otherwise. You cannot take it back earlier, so do not keep there what may be used only once. The next lesson has a way that can.
