# Runtime data

`js/` is the TypeScript library: `gnoblin-core/` (imported as `gnoblin`), `gnoblin-std/` (`gnoblin/std`) and `gnoblin-services/`,
the entry of `gnoblin/services`, whose modules are generated. `cargo xtask dist install` installs it as
`share/gnoblin/js/` (see `xtask/src/dist.rs` for the table and `contributing/install-layout.md` for the result).
