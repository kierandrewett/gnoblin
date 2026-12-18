# gnoblin-services

Part of the Rust SDK for [Gnoblin](https://gnoblin.org) plugins: safe wrappers over the installed `libgnoblin-services`,
which `gnoblin` re-exports as `gnoblin::services` (feature `services`). It links the library and never contains a copy
of it.

A plugin depends on the [`gnoblin`](https://crates.io/crates/gnoblin) crate alone, which brings this one with it. The
SDK crates are released together at the Gnoblin version and pin each other exactly, so do not add this crate to a
plugin yourself.

## Licence

Licensed under either of the [Apache License, Version 2.0](LICENSE-APACHE) or the [MIT licence](LICENSE-MIT), at your
option.
