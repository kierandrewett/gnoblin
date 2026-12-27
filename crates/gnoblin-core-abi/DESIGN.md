# ABI compatibility

A plugin built against Gnoblin ABI 1.0 keeps running when the core, std and services libraries are upgraded to a later
1.x, with no rebuild. This file is the policy: what the version numbers mean, which changes keep that promise, and how
the promise is checked. The function tables in `src/types.rs` (and `gnoblin-std-abi`, `gnoblin-services-abi`) document
each field in full.

## Version numbers

`libgnoblin-core`, `libgnoblin-std` and `libgnoblin-services` are versioned apart, each as `<major>.<minor>.<patch>`.
The file carries all three; the name a plugin records carries the major only:

```text
lib/libgnoblin-core.so.1.2.0     the file (major 1, minor 2, patch 0)
lib/libgnoblin-core.so.1         the SONAME link: what a plugin lists as NEEDED
lib/libgnoblin-core.so           the linker name, for a developer's build
```

| Number | Changes when                                                | A plugin built earlier                                           |
| ------ | ----------------------------------------------------------- | ---------------------------------------------------------------- |
| major  | an existing call is reordered, retyped, removed or re-meant | is refused at load, with both versions named; it needs a rebuild |
| minor  | a function, constant, export or catalog member is added     | runs unchanged; it cannot call what it was not built with        |
| patch  | nothing in the interface changes                            | runs unchanged                                                   |

A plugin built against a later minor than the library it finds still loads. The wrapper for a function the older library
lacks returns `Unsupported` (`None` for a getter), so the plugin chooses how to degrade and does not fail at start.

The loader compares the major the plugin was built for with the installed library's. When they differ, the load fails
with `incompatible ABI: this plugin was built for gnoblin ABI 1.0; the installed core is 2.0` (std and services name
their own library). The compositor logs it and goes on without the plugin. In Rust, `gnoblin::installed_abi()`,
`gnoblin::stdlib::installed_abi()` and `gnoblin::services::installed_abi()` return what the plugin found, and
`gnoblin::ABI_MINOR` is the minor it was built against.

## Compatible changes

| Change                                          | Allowed in a minor? | How it is done                                                                                                           |
| ----------------------------------------------- | ------------------- | ------------------------------------------------------------------------------------------------------------------------ |
| a new function in the table                     | yes                 | appended to `GnoblinApi` (or `GnoblinStdApi`); `size` grows; the SDK asks `table_has` before it calls it                 |
| a new class, property, method or signal         | yes                 | the catalog grows and its hash changes; an old SDK ignores what it does not know                                         |
| a field appended to a struct passed as an array | yes                 | the stride of the array is the `size` of its first record; the core reads the fields a record reaches, the rest are zero |
| a new error code, `kind` value or flag bit      | yes                 | a caller treats an unknown code as an error and an unknown kind as unsupported                                           |
| a new exported symbol                           | rarely              | appended to `exports.txt` and `abi.lock`; a plugin that names it fails to load on an older core, so prefer a table field |
| reorder, resize, retype or remove a field       | no                  | a removed function keeps its slot as a stub that returns `E_UNSUPPORTED` until the next major                            |
| change what an existing call means              | no                  |                                                                                                                          |

A change that is not allowed in a minor is a new major: a new SONAME (`libgnoblin-core.so.2`) that installs beside the
old one, so plugins built for each keep loading the library they were built for.

Every appended field follows one rule. A client asks `table_has` before it reads the field. A library built before the
field has a shorter table, so the client never reads past its end and falls back to the older behaviour the field's
documentation names. A client built before the field never reads it.

## The object protocol

Classes are not functions of a table. Each library serves its classes through one table, `GnoblinObjectApi`, that
`object_api(ctx, namespace, out)` returns: the core serves `gnoblin.model`, std serves `gnoblin.std` and services serves
`gnoblin.services`. What a table serves comes from a catalog (`schema/`), so a new class, member, enum value or callback
changes the catalog and its lock (`schema/lock/<module>.lock`), never `abi.lock`. A new kind of value or a new function
of the table is one new `abi.lock` entry and a minor.

The rules that make catalogs evolve safely:

- A handle is a slot and a generation, so the handle of an object that is gone is `E_STALE` and never names a new
  object.
- A class, member and enum value has the id the catalog gives it in this process. A base class's members come first, so
  a member of a base has the same id in every derived class. A client looks a name up once.
- `catalog_hash` is the hash of the catalog the library was built with. An SDK built from another catalog still works:
  it looks up by name what it uses and refuses only a name the library does not have.
- The library never runs a closure inside `create`, `update`, `set`, `call` or `destroy`. A change is told from the next
  turn of the dispatch, so a callback never re-enters the library.
- A class may extend a class another library serves. The derived library makes a base object in the other library,
  forwards the base's members to it and releases it with its own.

`gnoblin-object` is the one implementation of both ends.

## Growing a struct that is passed as an array

A struct that starts with `size: u32` may gain fields at its end. Passed one at a time, that is enough. Passed as an
array (`GnoblinEffect` in a `VALUE_EFFECTS` value), the core must not index the array with its own `sizeof`:

1. Read the stride from the `size` of the first record, require every record to carry that `size`, and require at least
   the size the struct had in its first release.
2. Copy each record into a zeroed struct of the core's size, up to the shorter of the two. Zero must be the empty value
   of every appended field.
3. Add a golden plugin that passes the array, built against the SDK from before the field, so the check is a binary that
   was never rebuilt.

## Upgrading the libraries

Replace the library files, keep the SONAME links and restart the session. Plugin binaries are not touched. std and
services are clients of the core's ABI and upgrade independently of it. A running compositor keeps the libraries it
started with: all three are linked `-z nodelete`, because a retired plugin generation may still hold pointers into them.
A plugin reload replaces the plugin, not the libraries.

## How the promise is checked

| Check                                        | What it catches                                                                                        |
| -------------------------------------------- | ------------------------------------------------------------------------------------------------------ |
| `cargo xtask abi-check` (`just abi-check`)   | an `abi.lock` entry that changed or went away; a stale lock after an addition; a golden plugin changed |
| `crates/gnoblin-bin/tests/abi_upgrade.rs`    | old plugin binaries on newer libraries, and a newer plugin on an older core                            |
| `cargo xtask dist-check` (`just dist-check`) | the libraries' SONAME, exports and run paths                                                           |
| `cargo xtask gen-sdks --check`               | the catalogs and their locks                                                                           |

`abi.lock` (one per ABI crate) records every export, constant, callback type, struct layout and field offset, with the
ABI version that introduced it. Changing or removing an entry of a released version fails the check, with no way to
bless it inside the major. An addition is recorded with `cargo xtask abi-check --update` in the same commit. A lock that
says `released none` belongs to an ABI that has not been released and may still change.

### The golden plugins

`tests/modular/golden/bin/` holds plugins built once against ABI 1.0 and stored as binaries: one on the core only, one
on core and std, and one that passes `GnoblinEffect` records from before the struct grew. `abi_upgrade.rs` never
rebuilds them. It runs the shipped `gnoblin` from a private prefix against this tree's libraries, against libraries
built with the test feature `next-minor` (ABI 1.1, one function appended to each table), and against a core built with
`next-major`, which must refuse them by name while the compositor goes on serving. It also checks each plugin's dynamic
section: only our libraries it needs, no run path, and `gnoplugin_entry_v1` as its only export.

`next-minor` and `next-major` exist only for that test. `cargo xtask abi-check` refuses a build that has them on.

A failing upgrade test means the new library broke an old plugin. Fix the library or make it a new major; never rebuild
the goldens to make it pass. The goldens are replaced only when the golden set must start over or a toolchain makes the
stored files unusable (`GNOBLIN_GOLDEN_OWNER=yes tests/modular/golden/regenerate.sh`; its header has the recipe). After
a release, a golden of the new minor is added beside the old ones.

## Adding a function to a table

1. Append the field to `GnoblinApi` in `src/types.rs` (or `GnoblinStdApi`), with its documentation and its old-table
   behaviour. Never insert between two fields.
2. Implement it in the library's `table.rs` and set the field in the static table.
3. Give the SDK a wrapper that checks `table_has` and returns `Unsupported` on a table that is too short.
4. Run `cargo xtask abi-check --update` and commit the lock with the change. Raise `ABI_MINOR` when the change ships in
   a release.

The services table holds `object_api` alone, so a new service is a class in `crates/gnoblin-services-abi/schema` and no
function in the table.
