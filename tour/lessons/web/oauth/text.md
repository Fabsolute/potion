# OAuth: login with Google or GitHub

`Google.login(...)` and `GitHub.login(...)` give an `OAuth`: a login at another service. Any service that speaks OAuth 2 is one more `OAuth` of your own, like Acme here.

`start()` sends the browser there, and `finish(req)` says who came back: an `OAuth.Profile` with an `id` that never changes. The package checks that the login was started in the same browser.

`account(store, key)` calls the service in the user's name: `account.get<list<Note>>(url)`, `post`, `put` and `delete`. It keeps the tokens in `MemoryTokens` or `SqlTokens`, and gets a new one when the old one ends.

The tour has no network, so nobody really logs in. [A whole site with its own Acme](https://github.com/Fabsolute/potion/tree/main/packages/web/oauth) runs on your computer.
