# Passwords

`Password.hash` makes the text to keep for a password. It cannot be turned back, and it is another one each time. `Password.matches` says whether a password is the one that a text was made from.

Both are slow on purpose, about a tenth of a second, so that whoever steals the texts can only guess slowly.

`matches` takes an `Option`. For a user who does not exist, give it `#none`: it takes as long and gives `false`, so nobody can learn from the time of an answer who has an account.

A login is then a session that knows the user: `sessions().start(req, Session(user.id))`. The web package has [a whole site with it](https://github.com/Fabsolute/potion/tree/main/packages/web/login).
