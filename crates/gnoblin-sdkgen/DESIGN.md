# The SDK generator

`gnoblin-sdkgen` writes the Rust SDK, the object tables the libraries serve and the data of the API reference from the
schema catalogs and the ABI crates, so the SDK cannot drift from the compositor.

Nothing it writes is committed. A build renders what it embeds; a person who wants to read a generated file asks for a
copy:

```sh
cargo xtask gen-sdks                       # a readable copy of every generated file, in target/sdk
cargo xtask gen-sdks --target object-api   # one target: rust, objects, object-api or reference
cargo xtask gen-sdks --check               # prove the generator is sound (CI runs this)
cargo xtask gen-sdks --update              # record an additive change of a catalog in the surface locks
```

## Sources

| Source                                               | Says                                                                                         |
| ---------------------------------------------------- | -------------------------------------------------------------------------------------------- |
| the compositor catalog (`crates/gnoblin-schema`)     | node classes, properties, methods, signals and their types, defaults and flags               |
| the library catalogs (`crates/gnoblin-*-abi/schema`) | the classes `gnoblin.model`, `gnoblin.std` and `gnoblin.services` serve, one file per module |
| the ABI crates (`gnoblin-{core,std,services}-abi`)   | constants, handles, callbacks, `repr(C)` records and the function tables                     |

The ABI crates describe themselves as data (`reflect`), so the generator reads the compiler's own layouts and docs,
never source text. `Catalog::fingerprint()` hashes everything a target reads; the core reports it as
`gnoblin_catalog_hash` and every generated file names it in its banner. A library namespace has a hash of its own
(`Catalog::namespace_fingerprint`), which its object table reports, and is not part of `gnoblin_catalog_hash`.

## Targets

| Target       | Writes                                                                                            | Consumed by                                                      |
| ------------ | ------------------------------------------------------------------------------------------------- | ---------------------------------------------------------------- |
| `rust`       | `rust-core/generated.rs`: name constants, the catalog hash, a wrapper per node class, `ErrorKind` | `build.rs` of `gnoblin-core`                                     |
| `objects`    | `rust-objects/{model,std,services}_catalog.rs`: the static `CATALOG` of each namespace            | `build.rs` of `gnoblin-core-impl`, `-std-impl`, `-services-impl` |
| `object-api` | `rust-objects/{model,std,services}_api.rs`: the typed Rust API of each namespace                  | `build.rs` of `gnoblin-core`, `gnoblin-std`, `gnoblin-services`  |
| `reference`  | `reference/reference.json`: classes, members, descriptions and declarations                       | `yarn build` in `infra/site`                                     |

A `build.rs` renders only its own targets, and rewrites a file only when its text changed, so a build that did not touch
a catalog touches no file. Generated Rust is not formatted in a build; `gen-sdks` formats the copy a person reads.
`gnoblin-sdkgen` may be a build dependency of those crates, the probe fixture and `xtask` only, and may name only the
schema and ABI crates (`SDKGEN_USERS` in `xtask/src/deps.rs`, enforced by `cargo xtask deps`).

Written by hand, not generated: composites (`Window::geometry`), closures and trampolines, events and macros in
`gnoblin-core`.

## Descriptions and the reference

The comment above each class, member, parameter, enum value and callback in a schema file is its description. The
`object-api` target writes it as a Rust doc comment and the `reference` target keeps it in `reference.json`, so the
website and an editor's hover text say the same sentence. `cargo xtask docs-coverage --fail` (CI) fails on a table with
no comment and a file with no `title`.

A library file may carry keys only the reference reads, in no hash and no lock: `title` (the file's area),
`range = [min, max]` and `unit` on numbers, `default` on an `optional` parameter, `raises` (error codes from
`infra/site/reference-src/error-codes.md`) and `example.rust` (checked by `cargo xtask docs-examples`). The rustdoc of a
member renders them as `# Arguments`, `# Errors` and `# Examples`.

## Library namespaces

`gnoblin.model`, `gnoblin.std` and `gnoblin.services` are served by a library through the object protocol
(`crates/gnoblin-core-abi/DESIGN.md`), never by the compositor; the wire never carries them. Their schema files carry
`local = true` and may use keys a compositor file may not: `kind` (`handle`, `record`, `interface`, `service`), `ctor`,
`retained`, `[[enum]]`, `[[callback]]`, `optional`, `always`, `find`, `export = { rust }` and a `base` in another
namespace. Each module of the services catalog is a module of the Rust API (`gnoblin::services::<module>`), because a
plugin takes services one at a time.

A catalog may take a schema file that is not on disk (`Catalog::load_dirs_with`). The std catalog writes `layouts.toml`
from `gnoblin_std_abi::layouts::LAYOUT_KINDS`, so that table stays the one source of the built-in layouts.

### Augments

A library above the core adds members to a core class with `[[augment]]` and `target = "core.<class>"`. The core never
reads the file and no core symbol names std: the core's fingerprint, catalog and typed API are the same bytes with and
without the std files. This keeps the core independent of the optional libraries.

- The members of every augment of one target are lowered into one service class of the augmenting namespace,
  `<class>_augment`, which the library implements like any class.
- `receiver = true` makes each member act on the object it is used on; each lowered member takes that object as its
  first parameter, `target`. A writable receiver property also becomes `set_<name>(target, value)`.
- The catalog refuses a target the core lacks, a member name the target already has (own or inherited), and two augments
  declaring one member.
- The surface lock records the augment, not the lowered class, in the augmenting library's lock.
- The Rust API is an extension trait per target (`ClientStdExt`, ...), brought in by `gnoblin::std::prelude`. Each
  member reads through the service of the running generation, so it never binds to a library of another generation.

## The typed Rust API

One Rust type per catalog type:

- An enum is a Rust enum whose discriminants are the protocol's ids.
- A record is a struct of its properties in catalog order, a detached value: it checks nothing itself. A record read
  from the library is a copy; write it back to change anything. The library checks a value when it takes it and refuses
  a bad one with the field's path (`Client#42.style.borders[0].width: ...`), changing nothing.
- A handle or service holds one reference and releases it when dropped. A clone takes its own reference. Handles compare
  and hash by the object they hold.
- An interface is a struct of boxed handlers, one per method; `implement` makes the object the library calls.
- A callback type is a Rust closure.

Ids are looked up by name the first time a call needs them, so a plugin built against an older catalog runs against a
newer library and fails only on a name the library lacks.

A generated member returns `Res<T>`; its `Fail` carries `code()`, `reason()` and `target()` (`Class#id.member`). The
core and std errors convert into `Fail`, so `?` works across them.

A member whose type names a class of another namespace is refused at build time, except a handle of the core catalog
(`object:gnoblin.model.client`), which the Rust API takes as `&gnoblin::Client`.

`Class::downcast(&objects, &value)` checks the concrete class of an object typed as a base or interface and is true for
every class that extends it; `as_<base>` goes the other way.

A constructor takes the properties `ctor` names, then, with `new_with`, an options struct of every other writable
property of the class. A field left `None` is not sent, so the property keeps the library's default. The options travel
in the same create call, and a refused value ends the object and fails the call, so a plugin never holds a half-made
object. The options type is `<Class>Options`, or `<Class>CreateOptions` where that name is taken.

### Families

A record may be the family of a tagged value: an enum property `tag` and one `[[object.variant]]` per enum value. Each
variant is a value class of its own (`BlurFilter`, ...) and the family is a Rust enum over them with `From` for each. A
variant property's `field` says where the family's record carries it, and may be a list of records (`ProgramFilter.passes`
is a `list<object:program_pass>` carried in `program.passes`). The wire carries only the family's record, so a variant
adds no class to the object table and no byte to the encoding.

## Ids and locks

Class ids are positions in the catalog, ordered by name. A member's id is its position in its class's list, base members
first, so a base member has the same id in every derived class.

The surface lock of a namespace lists every object and member with the version that added it, one line each:

```text
member | tree | window.title | property string rw | 0.1.0
```

The compositor's locks are in `crates/gnoblin-schema/schema/lock/`; a library's are one per module in
`crates/gnoblin-*-abi/schema/lock/`. An entry that is gone or changed fails when the lock's `released` line covers its
version, with no way to bless it inside the major. `--update` records an addition.

## What `--check` proves

No generated file is committed, so none can be stale. `cargo xtask gen-sdks --check` proves instead:

1. Every target renders, and renders the same bytes twice. The generator reads no clock, environment or locale, and
   orders everything by name.
2. The public surface matches the locks.
3. The C ABI matches `abi.lock` and the golden plugins (what `cargo xtask abi-check` runs).

`crates/gnoblin-object/fixtures/probe` serves a catalog with one class of every kind
(`gnoblin_sdkgen::emit_catalog_for_build`), so the generated tables and typed API are compiled and run by its tests. A
library's server (`gnoblin_object::server::Builder`) reports a class or member of its catalog with no implementation,
and an implementation the catalog lacks, through `problems()`; each library's tests fail on either.

## Adding a target

1. Add `src/<target>.rs` with a type that implements `Target` (`name()` and `generate(&SdkSpec) -> Vec<File>`). File
   paths are logical, relative to wherever the caller writes.
2. Add one line to `targets()` in `src/lib.rs`.
3. Read `SdkSpec`, never source text: the catalog, and per library the constant groups, handles, callbacks, classified
   record fields and the classified function table.
4. Call `gnoblin_sdkgen::emit_for_build(&["<target>"])` from the `build.rs` of the crate that embeds the output, and add
   that crate to `SDKGEN_USERS`.
