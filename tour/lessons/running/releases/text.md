# Releases and updates

`potion release` packs a project into one file that runs on a machine with nothing installed: no Potion, no Erlang.

```sh
potion release --target linux-x64
bin/shop start
```

The next version goes into the running system, as in the last lessons, with the servers' state converted on the way:

```sh
bin/shop update shop-0.2.0.tar.gz --check
bin/shop update shop-0.2.0.tar.gz
bin/shop update shop-0.1.0.tar.gz
```

`--check` only shows what would happen to each server. The real update first tries every conversion on a copy of the state, and changes nothing if one of them fails. The last line goes back to 0.1.0, through the `downgrade`s.

The program changes twice here, and the cart lives through both. Version 0.3 also adds a server to the supervisor, which starts it during the update.
