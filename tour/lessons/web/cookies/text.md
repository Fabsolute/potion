# Cookies: Http.cookie

A cookie is a small text that the browser keeps for you and sends along with every request. `Http.cookie(req, "theme")` reads one, as an `Option`. `with_cookie` puts one on a reply, and `without_cookie` removes it.

The defaults of `Cookie` are the careful ones: scripts of the page do not see it, and it is sent only over HTTPS and not with the forms of other sites. Without a `max_age` it is gone when the browser is closed.

Whoever sits at the browser can read a cookie and change it. A colour is fine, a user's name to trust is not: that is for the next lesson.
