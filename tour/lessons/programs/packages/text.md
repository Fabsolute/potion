# Packages

A package is a project that others can use. Its name in `potion.toml` is `geo_tools`, so everything in it is in `namespace GeoTools`, and names of two packages never clash. A leading `potion_` is left out: `potion_web` is in `namespace Web`.

```toml
[project]
name = "geo_tools"
version = "0.1.0"

[package]
description = "Areas and distances of simple shapes."
licenses = ["Apache-2.0"]
```

`potion publish` shows what goes into the package, asks, and uploads it to [Hex](https://hex.pm). Erlang and Elixir projects can use it from there too, without Potion.

Whoever has `geo_tools = "~> 0.1"` under `[dependencies]` calls it as `Main` does here.
