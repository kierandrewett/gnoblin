# The SDK generator

`gnoblin-sdkgen` writes the Rust SDK, the object tables the libraries serve and the data of the API reference from the
schema catalogs and the ABI crates, so the SDK cannot drift from the compositor.

`cargo xtask sdk-render` writes the typed API of the `gnoblin` crate (the `rust` and `object-api` targets) into
`crates/gnoblin/src/generated`, and the repository commits those files: that crate is compiled into every plugin, and a plugin's
build must run no generator. `sdk-render --check` (in `gen-sdks --check` and `sdk-check`) fails when they differ from a new
render. The build that embeds any other target renders it, and nobody commits it; a person who wants to read a generated file
asks for a copy:

```sh
cargo xtask gen-sdks                       # a readable copy of every generated file, in target/sdk
cargo xtask gen-sdks --target object-api   # one target: rust, objects, object-api, object-pyo3, object-napi or reference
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

| Target        | Writes                                                                                            | Consumed by                                                      |
| ------------- | ------------------------------------------------------------------------------------------------- | ---------------------------------------------------------------- |
| `rust`        | `rust-core/generated.rs`: name constants, the catalog hash, a wrapper per node class, `ErrorKind` | `build.rs` of `gnoblin-core`                                     |
| `objects`     | `rust-objects/{model,std,services}_catalog.rs`: the static `CATALOG` of each namespace            | `build.rs` of `gnoblin-core-impl`, `-std-impl`, `-services-impl` |
| `object-api`  | `rust-objects/{model,std,services}_api.rs`: the typed Rust API of each namespace                  | `build.rs` of `gnoblin-core`, `gnoblin-std`, `gnoblin-services`  |
| `object-pyo3` | `rust-pyo3/{model,std,services}.rs` and `module.rs`: the Python classes over the typed Rust API   | `build.rs` of `gnoblin-python`                                   |
| `object-napi` | `rust-napi/{model,std,services}.rs`: the Node classes over the typed Rust API                     | `build.rs` of `gnoblin-node`                                     |
| `reference`   | `reference/reference.json`: classes, members, descriptions and declarations                       | `yarn build` in `infra/site`                                     |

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
- The Rust API is an extension trait per target (`ClientStdExt`, ...), brought in by `gnoblin::stdlib::prelude`. Each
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

## The Python and Node classes

The Python module (`crates/gnoblin-python`, pyo3) and the Node addon (`crates/gnoblin-node`, napi-rs) are the Rust SDK
built as extension modules. `object-pyo3` and `object-napi` write one binding type over each type of the typed Rust API,
and every call goes through that API, so a binding cannot behave differently from it. Their typings come from the
binding tools: the `.pyi` stubs from pyo3's introspection (`maturin generate-stubs`), `index.d.ts` from `napi build`.

### What each catalog type becomes

| Catalog         | Rust                      | Python                                                          | Node                                               |
| --------------- | ------------------------- | --------------------------------------------------------------- | -------------------------------------------------- |
| enum            | enum                      | enum class, members in capitals (`HORIZONTAL`)                  | string enum of the catalog's values (`horizontal`) |
| record          | struct, a detached value  | class with read-write attributes, keyword arguments             | plain object, an interface in `index.d.ts`         |
| family          | enum over its variants    | a class per variant; a slot takes any of them                   | object whose `kind` names the variant              |
| handle, service | struct over one reference | class that holds the Rust value                                 | class that holds the Rust value                    |
| interface       | struct of boxed handlers  | `Layout.implement(obj)` calls the methods of `obj`              | `Layout.implement(obj)` calls the methods of `obj` |
| callback        | closure, the root first   | callable, the root first                                        | function, the root first                           |
| `int`, `uint`   | `i64`, `u64`              | `int`                                                           | `number`; a `uint` must be whole and 0 or more     |
| `bytes`, `any`  | `Octets`, `Val`           | `bytes`; `None`, `bool`, `int`, `float`, `str`, `bytes`, `list` | `Buffer`; the same kinds in JavaScript             |

Core classes are at the root of the module (`gnoblin.Client`), std classes in `gnoblin.std` and service classes in
`gnoblin.services`. Names are the Rust names. Node spells members in camel case, as napi-rs does (`onNameChanged`).

### Members

- A handle has the members of its Rust type: `name()`, `set_name(value)`, `set_x_timed(value, timing)`,
  `on_name_changed(f)`, `on_<signal>(f)` and its methods. A property is a method, as in Rust, because a read crosses
  into the library and can fail.
- A method with optional parameters is one method. Python takes them as keyword arguments and Node as trailing
  optional arguments; the glue calls `<name>_with`.
- The constructor is `Workspace("main", name=...)` in Python and `new std.Workspace("main", { name })` in Node; it calls
  `new` or `new_with`. A service is `Power.get()`, and a function of a class is a static method.
- `as_<base>()` and `Class.downcast(value)` are as in Rust. A parameter of a base class takes any class that extends
  it, through `as_<base>`.
- The members std adds to a core class (an augment) are methods of that class. A binding has no prelude.
- The glue finds the namespace's `Objects` for the running generation itself, so no call takes it.
- `find::<T>` and `find_matching` have no binding: the named finders they call do (`windows(filter)`), and a list
  comprehension or `filter` does what `find_matching` does.

### Ownership and threads

- A Python class is `unsendable` and a napi-rs class lives on the JavaScript thread, so the `Rc` handles of the Rust
  API never cross a thread. pyo3 refuses a call from another thread.
- A callback runs only inside the bridge's turn, on the plugin thread, with the GIL held or a JavaScript environment
  at hand. The glue keeps that environment while a turn runs.
- `on_*` returns a `Listener` that listens until its `stop()` or the end of the generation. Unlike Rust, dropping it
  does not stop it: a garbage collector drops an unused value at a time no plugin can predict.

### Errors

In Python a `Fail` is a `TypeError` for a bad argument, a `ValueError` for a number out of range, and otherwise a
`gnoblin.Error` with `code` (`not_found`) and `target` (`Workspace#3.name`). In Node it is an `Error` whose message
starts with the code and names the call (`not_found: Workspace#3.name: ...`): napi-rs sets an error's `code` from its
own status.

An exception a callback raises fails the call the library made, with the exception's text, and the traceback goes to
the program's standard error. A listener's exception is reported the same way, and the listener keeps listening.

### The root

`gnoblin.main(entry)` starts the plugin through the `Bridge` trait of `crates/gnoblin-lang`. With its feature
`program`, which both bindings turn on, a process started with `GNOBLIN_PLUGIN_FD` set gets the process bridge over
`gnoblin::program`: `start` runs the entry on the generation the session made (the current generation and the root
are the ones `#[gnoblin::main]` gives a Rust plugin) and sends ready, or the entry's failure. `turn` dispatches without
waiting. Any other process gets no bridge, and every call into the session fails with `not running as a plugin`.

Python's `main` returns when the session stops the plugin. It waits on the bridge's descriptor without the GIL and
runs a turn each time it is readable, waking every 200 ms to let Python handle a signal (Ctrl+C).

An entry written `async def` runs on an asyncio loop instead (`asyncio.Runner`, Python 3.11 and later). The entry
runs to its end on the loop before the session takes the plugin as ready, as a Rust entry does. Then the loop waits on
the descriptor with `add_reader` and runs a turn each time it is readable, so the plugin's own tasks and timers run
beside its callbacks. A listener written `async def` runs as a task of that loop. Without the loop (a plain entry),
such a listener's coroutine is closed and the failure is printed. An answering callback (an export, a provider
method) must answer at once and cannot be `async`: the session waits for its answer.

Node's `main` returns at once. A thread waits on the descriptor and wakes the JavaScript thread through a threadsafe
function, which runs the turn and keeps the process alive until the session stops the plugin. The threadsafe function
is how a libuv loop learns of a descriptor that Node, Bun and Deno all accept: `uv_poll_t` is libuv's own, which
Deno does not have. Timers and promises run on the same loop, between turns. The session takes the plugin as ready
when the entry returns, so an `async` entry's code after its first `await` runs after that. After the session stops
the plugin, the process lives on only while the plugin's own timers or handles do; the session ends it after its grace.

### Separate workspaces

`gnoblin-python` and `gnoblin-node` are Cargo workspaces of their own, as `gnoblin-devkit` is. They turn on features
of the `gnoblin` crate (`services` and `program`), and a workspace unifies features: as members of the root workspace
they would switch every native plugin of a `--workspace` build to the bridge. For the same reason `gnoblin-lang`, a root
member, has `program` off by default and the bindings turn it on. With `program` neither the module nor the addon
records a `NEEDED` entry for `libgnoblin-{core,std,services}.so.1`: `cargo xtask stage` refuses one that does, and
`just python-sdk-smoke` and `just node-sdk-smoke` show the `NEEDED` list with `readelf -d`.

### Where a plugin's process finds the SDK

A Python, JavaScript or TypeScript plugin imports `gnoblin` with no pip or npm step and no `node_modules` beside it: the
SDK has a home beside the session's own libraries, which the session's program spawn puts on the plugin's path
(`gnoblin_plugin_lookup::program_environment`).

| Tree                             | Python home (`PYTHONPATH`)    | Node home (`NODE_OPTIONS=--import=...`) |
| -------------------------------- | ----------------------------- | --------------------------------------- |
| Install (`cargo xtask dist`)     | `<libdir>/gnoblin/python`     | `<libdir>/gnoblin/node`                 |
| Build tree (`cargo xtask stage`) | `target/<profile>/sdk/python` | `target/<profile>/sdk/node`             |

`<libdir>` is the directory the core library is mapped from, where the bundled plugins are found too
(`<libdir>/gnoblin/plugins`). A build tree cannot use `target/<profile>/gnoblin/`, because Cargo writes the binary
`gnoblin` there, so its homes are under `sdk/`. The session takes the first of the two that is there.

- The Python home holds the module `gnoblin.abi3.so`, one module for every CPython from 3.11, and the stub-only package
  `gnoblin-stubs/` (`__init__.pyi`, `std.pyi`, `services.pyi`), which type checkers find on the same path (PEP 561).
  The session puts the home first on the program's `PYTHONPATH`, before the user's own entries.
- The Node home holds the package `gnoblin/`: `package.json`, `index.js`, `index.d.ts`, `gnoblin.<platform>.node` and
  `register.mjs`. `NODE_PATH` would reach `require` only: an ES module (`.mjs`, `.mts`, a `.js` or `.ts` file with
  `import`) resolves a bare `gnoblin` from a `node_modules` directory alone. So the session starts the program with
  `NODE_OPTIONS=--import=file://<home>/gnoblin/register.mjs` before the user's own options. That file registers a
  resolve hook (`module.registerHooks`, run in the plugin's own thread before its first module loads) that answers
  `gnoblin` with the package's `index.js`, for `import` and `require` alike. `NODE_OPTIONS` reaches Node however the
  program starts it, with `node` or from a `#!/usr/bin/env node` line. Node 24 strips the types of a `.ts` file as it
  loads it, so a TypeScript plugin runs with no build step.

`just python-sdk` and `just node-sdk` build an SDK and run `cargo xtask stage --sdks`, which assembles its home from
what the binding tools wrote (the module Cargo wrote as `target/<profile>/deps/libgnoblin.so` with the stubs from
`maturin generate-stubs` in `target/<profile>/python-stubs/`; the addon, loader and typings `napi build` wrote in
`target/<profile>/node-addon/`). A plain `cargo xtask stage` stages the homes of the SDKs that were built and skips
the others, and `cargo xtask dist install` installs the homes it finds.

### Typings

The typings are made by the binding tools from the built module, like the classes, and none is committed: the
`.pyi` stubs by `maturin generate-stubs`, `index.d.ts` by `napi build`. The smokes prove they match the module: every
class and function the module has at run time is declared in its typings, and a TypeScript file that uses the addon
(`crates/gnoblin-node/tests/typed_smoke.mts`) passes `tsc --noEmit` against `index.d.ts`.

A name the target language reserves is changed where it would be one. A Python parameter or member named after a
keyword gets a trailing underscore (`raise_`, `from_`). JavaScript reserves `export` as a name to declare, so Python's
`gnoblin.export` is `gnoblin.exportFunction` in Node. A JavaScript method may have a reserved word as its name, so
Node's `client.raise()` is Python's `client.raise_()`.

### How the glue can go wrong

| Failure                                                 | What happens                                                                                             |
| ------------------------------------------------------- | -------------------------------------------------------------------------------------------------------- |
| A catalog type with no binding                          | The target fails and names the member, as `object-api` does                                              |
| One class name in two namespaces                        | napi-rs keys classes by name alone, so the later one is named with its namespace (`StdClientCollection`) |
| A list attribute of a Python record is changed in place | Nothing changes: a read is a new list. Assign the list                                                   |
| A record read from the library is changed               | Nothing changes, as in Rust: write it back                                                               |
| A `uint` above 2^53 in JavaScript                       | It loses precision, as any JavaScript number does                                                        |
| A JavaScript exception in a callback                    | It is cleared and becomes the callback's failure, never the next call's                                  |
| A call from a thread that is not the plugin thread      | pyo3 raises; napi-rs reaches the JavaScript thread only                                                  |
| A handle used after its generation retired              | `invalid_state`, as in Rust                                                                              |
| A callback that blocks                                  | The plugin stops; the session never waits for it and keeps the last answer                               |
| pyo3 cannot introspect a type                           | The stub writes it as `Incomplete`; `object-pyo3` gives every value a type it can                        |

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
