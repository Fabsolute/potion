# Pages: Http.html

`Http.html(page)` answers a request with a page, and `Http.redirect("/teas")` sends the browser to another address. That is the usual answer to a form that went well.

A reply such as `Http.not_found` is JSON, which is right for programs but not for people. `Http.error_pages` stands behind the router and makes a page of it when a browser asks. Everybody else still gets the JSON.

A whole site made this way, with its tests, is in [the examples of the web package](https://github.com/Fabsolute/potion/tree/main/packages/web/site).
