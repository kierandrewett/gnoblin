# gnoblin-object

Part of the Rust SDK for [Gnoblin](https://gnoblin.org) plugins: the object protocol of Gnoblin's libraries: the value
that crosses, its conversion to and from the C ABI, and the client the SDK calls it through.

A plugin depends on the [`gnoblin`](https://crates.io/crates/gnoblin) crate alone, which brings this one with it. The
SDK crates are released together at the Gnoblin version and pin each other exactly, so do not add this crate to a
plugin yourself.

## Licence

Licensed under either of the [Apache License, Version 2.0](LICENSE-APACHE) or the [MIT licence](LICENSE-MIT), at your
option.
