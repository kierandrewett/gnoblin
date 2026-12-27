# gnoblin

The Rust SDK for [Gnoblin](https://gnoblin.org) plugins. A plugin is a Rust library that Gnoblin loads into the
session, and this is the only crate it depends on.

## A minimal plugin

```sh
cargo new --lib myplugin
cd myplugin
cargo add gnoblin
```

Build a shared library that Gnoblin can load, in `Cargo.toml`:

```toml
[lib]
crate-type = ["cdylib"]
```

Then write the plugin in `src/lib.rs`:

```rust
use gnoblin::Gnoblin;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    // Super+T starts a terminal.
    g.bind("Super+t", |g| g.spawn(["foot"]))?;
    g.log("myplugin is running");
    Ok(())
}
```

`cargo build` writes `target/debug/libmyplugin.so`. Link it into `~/.config/gnoblin/plugins/` and turn it on with
`myplugin true` in `~/.config/gnoblin/config.kdl`. Gnoblin loads it, and each later build reloads it.
[Write a plugin](https://gnoblin.org/docs/write-a-plugin) goes through it step by step. When `cargo build` writes no `.so`,
the `crate-type = ["cdylib"]` line under `[lib]` is missing.

## What you need

- Gnoblin installed where the plugin runs. A plugin links the installed `libgnoblin-core.so.1` (and
  `libgnoblin-std.so.1` or `libgnoblin-services.so.1` when it uses them) and never contains a copy of them, so a
  compatible Gnoblin update needs no rebuild.
- A C compiler, such as `gcc` or `clang`, to build. Each library is linked through a small stub that the build compiles.
- `panic = "unwind"`, which is Cargo's default.

## Features

| Feature    | Default | What it adds                                                                           |
| ---------- | ------- | -------------------------------------------------------------------------------------- |
| `stdlib`   | yes     | `gnoblin::stdlib`: workspaces, layouts, window styles, transitions and window policies |
| `services` | no      | `gnoblin::services`: power, audio, media players, notifications, privacy indicator     |
| `program`  | no      | A program plugin: the API comes over a socket, and no Gnoblin library is linked        |

With `default-features = false` a plugin links `libgnoblin-core.so.1` alone. Build a `program` plugin in a crate of its
own, apart from native plugins, because Cargo unifies features within one build.

## Versions

The crate carries the Gnoblin version it was released with. A plugin built against it loads on any Gnoblin with the same
ABI major, and a change of ABI major comes with a breaking version of this crate.

## Licence

Licensed under either of the [Apache License, Version 2.0](LICENSE-APACHE) or the [MIT licence](LICENSE-MIT), at your
option.
