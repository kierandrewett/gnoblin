# Protocol crates

How the Wayland protocol tier is split into crates, and the rules each crate follows. The list of crates is
`xtask/protocols.toml`; `cargo xtask protocol-crates` generates the manifests and the aggregate from it.

## One crate per protocol

Every Wayland protocol the compositor serves itself is a crate of its own, `gnoblin-wayland-<protocol>`, under
`crates/protocols/<protocol>/`. An edit to one protocol recompiles that crate, the aggregate and the glue, not the other
protocols. Code two protocols share goes into a small `-shared` crate both depend on.

```text
gnoblin-wayland -> gnoblin-wayland-protocols -> gnoblin-wayland-<protocol> -> gnoblin-wayland-<shared>
                                                                            -> gnoblin-wayland-api, gnoblin-wayland-types
```

No protocol crate names `gnoblin-wayland`. A protocol crate asks the compositor for what it needs through traits, and
`gnoblin-wayland` implements them on its `State`.

The handlers of `xdg_shell`, `wl_compositor`, `wl_seat`, `wl_data_device_manager` and `ext_session_lock_v1` stay in
`crates/gnoblin-wayland/src/glue/`, and the capture engine stays in `gnoblin-wayland`. Their crates hold the global,
what it advertises and the code that is the protocol's alone. Their answers are the engine's own work (popups and grabs,
interactive move and resize, the commit path, seat focus, the clipboard, the lock), and a host trait that gave a crate
that access would be all of `State` behind a trait with one implementor.

### Naming

A crate is `gnoblin-wayland-` plus the protocol's interface or manager name, underscores turned into hyphens, version
suffix kept: `zwlr_layer_shell_v1` is `gnoblin-wayland-zwlr-layer-shell-v1`. The prefix tells a reader whose crates they
are; `xtask deps` finds the tier through the table, not the prefix, so a crate that happens to share the prefix is not
caught by accident.

### The table and the generator

`xtask/protocols.toml` is the only list: one `[[crate]]` row per crate with its kind, the interfaces it advertises with
their maximum versions, the shared crates it `needs` and its dependencies by name. `cargo xtask protocol-crates` writes
each crate's `Cargo.toml` and the aggregate `gnoblin-wayland-protocols` (its manifest and the `ALL` table). With
`--check` it fails when a directory has no row, a row has no directory, or a generated file differs. Sources are written
by hand; only manifests and the aggregate are generated, which is where the churn would otherwise be. The root
`Cargo.toml` lists the members by glob, so a new protocol does not touch it.

A global that exists only on some sessions (the dmabuf global, on a renderer that imports GPU buffers) is in
`CONDITIONAL` instead of `ALL`, and the advertised-globals test checks that a registry never lists it above its version.

## The seam: `gnoblin-wayland-api`

The api crate holds what two or more protocol crates need from the compositor: `access` (the privilege roster),
`protocol` (`ProtocolInfo`, `Privilege`, `Registrar`) and `host` (the shared host traits `CoreHost`, `WindowHost`,
`OutputHost`). An operation enters it only when a second crate needs it; a need only one protocol has lives in that
protocol's own `Host` trait. That rule keeps the api crate from becoming a copy of `State`. It depends on Smithay, the
foundation crates and `gnoblin-log`, and on no other workspace crate.

`gnoblin-wayland-types` (`crates/protocols/types`) holds plain-data compositor types that protocol crates name. Data
only: anything that decides something about the compositor stays in `gnoblin-wayland`. There is one definition of each
type and no shim.

### Host traits and orphan rules

| Impl                                                                   | Where it goes                                       |
| ---------------------------------------------------------------------- | --------------------------------------------------- |
| `Dispatch2<I, D>` or `GlobalDispatch2<I, D>` on a protocol's user data | the protocol crate, for any `D` that meets its host |
| a Smithay handler trait on the state (`XdgShellHandler`, ...)          | `gnoblin-wayland/src/glue/`, a one-line forward     |
| `impl Host for State`                                                  | the same glue file                                  |

`dispatch.rs` implements `Dispatch` and `GlobalDispatch` once for `State` over any user data that implements Smithay's
`Dispatch2` or `GlobalDispatch2`, so no module carries a `delegate_*!` macro and a protocol's own objects avoid the
orphan rule. A blanket Smithay handler impl for every `D: Host` is rejected by the compiler, and a macro the glue
invokes would hide the logic from tools and tests, so the logic is a generic function in the protocol crate. The request
guard, the request tap, the memory ledger and the view-role gate run in the blanket dispatch, so no protocol crate needs
them.

A method a protocol adds to `State` becomes an extension trait in its crate with a blanket impl over its host trait, so
call sites keep the method syntax. The fields that hold a protocol's tables stay typed fields of `State`: several are
read on the pointer and frame paths, where a type map would add a hash lookup.

## Registration

Each protocol crate exports `PROTOCOL: ProtocolInfo` (name, advertised interfaces, `Privilege`) and a `register`
function that creates its globals. `State::new` calls the registers in a fixed order, so global numbering is stable. The
aggregate's `ALL` collects the constants, and three things are held to it: the privilege roster, the advertised-globals
test in `gnoblin-wayland` (a live registry against `ALL`), and `tests/protocol_list.rs`, which compares
the registry with `infra/site/reference-src/wayland-protocols.md`.

The roster in `access` is a security decision, reviewed in one place. As on sway, every connection on `WAYLAND_DISPLAY`
sees every enabled global. A sandboxed connection sees only the ordinary protocols in `APP_PROFILE_ALLOW`, so a
protocol added later is hidden from sandboxes until someone adds it to that list.

## Tests

| Kind                                                                          | Where it runs                                           |
| ----------------------------------------------------------------------------- | ------------------------------------------------------- |
| a protocol's own logic                                                        | in its crate, against a mock `Host`, with no compositor |
| real-client tests of one protocol                                             | in its crate's `tests/`, against a real session         |
| tests that cross protocols (focus, lock, capture embargo, access) and globals | `gnoblin-wayland/tests/`                                |

A real-client test needs a session, which is `gnoblin-wayland`, so a protocol crate takes it as a dev-dependency. Cargo
allows that cycle, and `xtask deps` exempts development edges. The session harness is `gnoblin-wayland-testkit`, so no
crate copies it.

## Gates

`xtask deps` defines the tier as the crates in `xtask/protocols.toml`:

- `protocol-layering`: a protocol crate depends on the api crate, the types crate, the shared crates its row `needs`,
  foundation crates, the engine hubs and external crates, and nothing else.
- `protocol-root`: only `gnoblin-wayland` depends on the aggregate, and only the aggregate (and other protocol crates)
  depend on a protocol crate as an ordinary dependency.

The edge from `gnoblin-wayland` to `gnoblin-wayland-protocols` is the one engine-to-protocol edge.
