# Migrating state

A `migrate` block says how the state of one version becomes the state of the next. Each `upgrade` makes one field of the new version from fields of the old one, which it takes as parameters.

`downgrade` is the way back, for when the new version turns out to be a bad idea. It is optional.

The versions are the `version` in your project's `potion.toml`. Blocks chain: with `0.1 to 0.2` and `0.2 to 0.3`, a system still on 0.1 can go straight to 0.3.
