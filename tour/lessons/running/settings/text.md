# Settings

Passwords, ports and addresses differ from machine to machine, so they come from environment variables. `Env.get` gives an `Option`. `Env.require` stops with an error when the variable is missing, which in a supervisor means that the program does not start half configured.

While developing, `[env] files = [".env"]` in `potion.toml` reads them from a file.

Erlang and Elixir libraries have settings of their own. A `config` block in your project sets them as the program starts:

```potion
config {
    logger: [level: #info],
    mailer: [url: Env.require("MAIL_URL"), pool_size: 5],
}
```
