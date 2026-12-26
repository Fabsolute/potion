# Sessions

`Sessions<T>` is what the server remembers of each visitor, in a type of your own. The browser has only a random text in a cookie, and the value stays on the server.

`start` gives the cookie for a new session, `read` finds the visitor's value, `save` changes it, and `stop` ends it. After that a copy of the cookie is worth nothing, which a `SealedCookie` cannot do. `stop_where` ends all sessions of a user, as after a new password.

`MemorySessions` keeps them in a server's memory, until the program restarts. `SqlSessions(App.Db)` keeps them in a table of your database.
