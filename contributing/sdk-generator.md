# The SDK generator

The Rust SDK of Gnoblin, the object tables the libraries serve and the data of the API reference are written by one library,
`gnoblin-sdkgen`, from three sources of truth, so the SDK cannot drift from the compositor.

**Nothing it writes is committed.** A build renders what it embeds, and a person who wants to read a generated file asks for a copy.

```sh
cargo xtask gen-sdks                       # a readable copy of every generated file, in target/sdk
cargo xtask gen-sdks --out DIR             # the same, somewhere else
cargo xtask gen-sdks --target object-api   # one target: rust, objects, object-api or reference
cargo xtask gen-sdks --check               # prove the generator is sound (CI runs this)
cargo xtask gen-sdks --update              # record an additive change of the catalogue in the surface locks
```

## The API reference

The [API reference](https://gnoblin.org/reference) of the website is built from `reference/reference.json`, which the `reference` target
writes:

- The descriptions are the comments above each class, property, method, parameter, signal, signal field, enum, enum value, callback and
  variant in the schema files.
    - The `object-api` target writes them as Rust doc comments, and the `reference` target keeps them in `reference.json`, so a
      description is the same sentence on the website and in an editor's hover text.
    - A comment above a member of an `[[augment]]` describes the member the library adds to the core's class.
    - An enum value is described by the comment above it, when `values` is written one value to a line:

    ```toml
    values = [
        # The compositor's own curve.
        "default",
        # No curve.
        "flat",
    ]
    ```

- A table that carries no comment has the generic one-line description its kind has ("The property `x`." or "The method `y`.") in the
  declarations, and `cargo xtask docs-coverage` counts it as undescribed. CI runs `cargo xtask docs-coverage --fail`, so a table without
  a description fails the build.
- A local file also carries what a description cannot say as keys, which only the reference reads (they are in no catalog hash, no ABI
  lock and no generated table):
    - `title = "Input"` at the top of a file: what the file's area is called in the reference.
    - `range = [min, max]` and `unit = "ms"` on a number or a list of numbers: a property, a parameter or a signal field. The ends are
      included.
    - `default = <value>` on an `optional` parameter: what a call that leaves it out stands for. A property's `default` is the existing one.
    - `raises = ["invalid_argument"]` on a method or a writable property: the error codes of `infra/site/reference-src/error-codes.md` (`not_found`,
      `denied`, ...) it can fail with.
    - `example.rust` on a class, property, method or signal: a short plugin that uses it. `cargo xtask docs-examples` checks it
      as it checks the Rust examples of a page.

    The rustdoc of a member says them (`# Arguments`, `# Errors`, `# Examples`).

- `cargo xtask docs-coverage` counts the tables that have no description, and the files that have no `title`.
- `yarn build` in `infra/site` runs `cargo xtask gen-sdks --target reference` and builds the reference pages from the file. Nothing it
  writes is committed. [Documentation site](documentation-site.md) has the details.

## Where the files go

| Call site                                                        | When        | Writes                                                                           |
| ---------------------------------------------------------------- | ----------- | -------------------------------------------------------------------------------- |
| `build.rs` of `gnoblin-core`                                     | every build | `OUT_DIR/rust-core/generated.rs` and the core's typed API (`rust`, `object-api`) |
| `build.rs` of `gnoblin-std`, `gnoblin-services`                  | every build | the typed API of that namespace (`object-api`)                                   |
| `build.rs` of `gnoblin-core-impl`, `-std-impl`, `-services-impl` | every build | the static catalog of that namespace (`objects`)                                 |
| `cargo xtask gen-sdks [--out DIR]`                               | by hand     | a copy of everything, with the Rust passed through the pinned `rustfmt`          |

A `build.rs` runs again when the schema directory, an ABI crate or the generator changes (`cargo:rerun-if-changed` and the
build-dependency edge), and only then.

It renders only its own targets and rewrites a file only when the text changed, so a build that did not touch the catalogue touches no
file. `gnoblin-sdkgen` is a build dependency of those crates, of the probe fixture and of `xtask`, and of nothing else (`SDKGEN_USERS` in
`xtask/src/deps.rs`; `cargo xtask deps` enforces it, and that the generator names only the schema and the ABI crates).

Generated Rust is not formatted in a build: the compiler does not care, and `gen-sdks` formats the copy a person reads.
`gnoblin-core` `include!`s its file inside an inline module, so `crate::generated::...` is the path it always was.

## The sources

| Source                                               | Says                                                                                            |
| ---------------------------------------------------- | ----------------------------------------------------------------------------------------------- |
| the schema catalog (`crates/gnoblin-schema/schema`)  | classes, properties, methods, signals and their types, defaults, read-only and animated flags   |
| the core ABI (`crates/gnoblin-core-abi`, `types.rs`) | constants, handles, callbacks, `repr(C)` records and the function table of `libgnoblin-core`    |
| the std ABI (`crates/gnoblin-std-abi`, `types.rs`)   | the same for `libgnoblin-std`; its table is `object_verb` named, so it groups into classes      |
| the services ABI (`crates/gnoblin-services-abi`)     | the same for `libgnoblin-services`; its table holds `object_api` alone, so a service is a class |

The ABI crates declare themselves as data (`reflect`), so the generator reads the compiler's own layouts and docs, never source text.
`Catalog::fingerprint()` hashes everything the generators read from the catalog. The core reports it as `gnoblin_catalog_hash`,
and every generated file names it in its banner.

## The targets

| Target       | Writes                                                                                                                                                 | Consumed by                                                      |
| ------------ | ------------------------------------------------------------------------------------------------------------------------------------------------------ | ---------------------------------------------------------------- |
| `rust`       | `rust-core/generated.rs`: schema name constants and the catalog hash, a typed wrapper per node class, `ErrorKind` with its code and symbol conversions | `build.rs` of `gnoblin-core`                                     |
| `objects`    | `rust-objects/{model,std,services}_catalog.rs`: the static `CATALOG` of each namespace and its `CATALOG_HASH`                                          | `build.rs` of `gnoblin-core-impl`, `-std-impl`, `-services-impl` |
| `object-api` | `rust-objects/{model,std,services}_api.rs`: the typed Rust API of each namespace, over the protocol's client                                           | `build.rs` of `gnoblin-core`, `gnoblin-std`, `gnoblin-services`  |
| `reference`  | `reference/reference.json`: the classes, members, descriptions and declarations of every namespace                                                     | `yarn build` in `infra/site`                                     |

Written by hand: composites (`Window::geometry`), closures and trampolines, events and macros in `gnoblin-core`. A generated file
starts with a banner that names the generator, the target and the catalogue hash.

## The namespaces a library serves

`gnoblin.model` (the core), `gnoblin.std` (the std library) and `gnoblin.services` (the services library) are not the compositor's: a
library serves their classes through the object protocol (`GnoblinObjectApi`, [the ABI page](abi-compatibility.md)). Their catalogs
are schema files beside the ABI crates, the three ABI crates' `schema/` directories (`MODEL_DIRS`), one file per module, each with
`local = true`.

The services library's modules are services a plugin takes one at a time, so each file of its catalog is a module
`pub mod <module>` of `rust-objects/services_api.rs`, reached as `gnoblin::services::<module>` (`objects::has_module_paths`).

A local file may use keys a compositor file may not:

- `kind` (`handle`, `record`, `interface`, `service`), `ctor`, `retained`, `[[enum]]` and `[[callback]]`.
- `returns`, `required` and `default = "native"` on a method of an interface.
- `optional` on a property: a record may leave the field out.
- `always` on a property of an object type: the library always has an object to answer, so the read is `T` where it is `Option<T>`
  without it.
    - It is a declaration for the SDK, on no wire and in no catalog hash.
    - The roots of `gnoblin` carry it, and so does `InputManager.primary`, whose read is refused when there is no seat.
- `optional` on a method: its `object:` result may be none, as `Option<T>`. The library flags the method `MEMBER_OPTIONAL` and refuses a
  none answer from a method that is not marked.
- `optional` on a method of an interface, or on a `[[callback]]`: the library reads no answer as the answer the comment gives. A Rust
  closure always answers. The core's bindings use it: `key_action`, `on_press`, `on_start` and `on_begin` decline only with `false`.
- `inert`, `abi = "fn:<name>"` and `export = { rust }`, the name a member has in Rust where the mechanical conversion does not give it.
- `find = "Kind"` on a method of a service that returns a list of objects and takes one optional record (its filter). Each method of a
  service names a kind of its own. In the core, `find_clients` is `find = "Window"` and `find_outputs` is `find = "Output"`. The Rust
  API then has `find::<T>(filter)` and `find_matching::<T>(function)`, over the trait `Finds` that each kind implements. The method of
  the kind takes only the record, because the object protocol moves values and not closures into a call that answers a list, so
  `find_matching` lists the kind and keeps the objects the closure accepts.
- A `base` of another namespace's class.
- `number`, `refuses`, `immutable`, `assign` and the `js` and `py` names of `export` are parsed and checked, and no target reads them:
  they described the script languages.

The wire never carries such a namespace and the `gnoblin` catalog hash (`gnoblin_catalog_hash`) does not include it. The namespace has
a hash of its own (`Catalog::namespace_fingerprint`), which its object table reports.

### Members a library adds to a class of the core

A local file of a library above the core may declare `[[augment]]` with `target = "core.<class>"`, where the target is a class of the
core catalog. Its `[[augment.property]]` and `[[augment.method]]` blocks are written as an object's members are. The std catalog
augments six classes:

- `core.gnoblin` gets `workspaces`, `displays`, `scene`, `gestures`, `request_transition`, `show` and `find_workspaces`.
- `core.output_collection` gets `profiles`.
- `core.input_context` gets `active_display`, and `core.client_collection` gets `style`.
- `core.client` gets `style`, `computed_style`, `style_warnings`, `workspace`, `move_to_workspace`, `move_with_keys`,
  `resize_with_keys`, `output`, `move_to_output`, `frame_inset`, `floating` and `floating_bounds`, and `core.output` gets `workspace`,
  `area` and `show`.

The last four are `receiver = true`.

The rules:

- The core catalog never reads the file, and no symbol of the core names std. The core's namespace fingerprint, its static catalog and
  its typed Rust API are the same bytes with and without the std files (`cargo test -p gnoblin-sdkgen` proves it).
- An augment's property is read-only unless the augment is `receiver = true`, and its method is a method of the object, not a
  function.
- `receiver = true` makes each member act on the object it is used on, not on every object of the class alike. Each member of the
  lowered class takes that object as its first parameter, `target`. A receiver augment targets a handle, every augment of one target
  sets `receiver` alike, and no method of it has a parameter named `target`.
- A writable property of a receiver augment (`floating`) also becomes the method `set_<name>(target, value)`, which the Rust API has as
  `client.set_floating(true)` on the extension trait.
- `find = "Kind"` on a method of an augment adds the kind to the `find` of the class it extends. `find_workspaces` is
  `find = "Workspace"`, so the Rust API implements the core's `Finds` for the library's class (`model.find::<Workspace>(..)`).
- The catalog refuses a target the core catalog lacks (the message names `core.<class>`), a record or an interface as a target, and a
  member whose name the target has as a property, a method or a signal, its own or inherited (the message names the member, the
  augment, the file of each and the core class). Two augments of one target may not declare one member.
- The members of every augment of one target are lowered into one service class of the augmenting namespace, `<class>_augment`
  (`gnoblin_augment`, `output_collection_augment`). The library implements it like any class, with each member answering through the
  library's own service (`crates/gnoblin-std-impl/src/augment.rs`).
- The surface lock records the augment, and not the lowered class, in the lock of the module that declares it
  (`augment | core.gnoblin | ...` and `member | core.gnoblin.workspaces | ...`). The members are the std library's ABI, in the std
  locks, and the core's locks and `abi-check` hold none of them.
- The Rust API has an extension trait for each target, the core's typed class and the suffix `StdExt` (`GnoblinStdExt`,
  `ClientStdExt`, `OutputStdExt`, `InputContextStdExt`, `ClientCollectionStdExt`, `OutputCollectionStdExt`), implemented for the
  core's typed class; `gnoblin::std::prelude` brings them in. Each member reads through the service of the generation that is running,
  so a member never binds to a library of another generation. A plugin that does not import the trait cannot call the member.

A catalog may also take a schema file that is not on disk (`Catalog::load_dirs_with`). The std catalog does, for the built-in layouts:

- `layouts.toml` is written from `gnoblin_std_abi::layouts::LAYOUT_KINDS` (`crates/gnoblin-sdkgen/src/layout_schema.rs`), one class
  `<kind>_layout` for each kind, so the table stays the one source.
- A kind may have other names (`aliases` in the table). Each is a class `<alias>_layout` that extends the kind's class and adds nothing:
  `kiosk_layout` (`KioskLayout`) is the monocle and `carousel3d_layout` (`Carousel3dLayout`) the carousel.
- Its surface lock is `crates/gnoblin-std-abi/schema/lock/layouts.lock`.
- Each class extends the interface `layout`: it has the interface's methods and its own options and actions, and a call that takes a `layout`
  takes it, or an object a plugin implemented.

### The typed Rust API

The typed Rust API (the roots of `gnoblin`, `gnoblin::std` and `gnoblin::services`; a plugin gets the handle from `g.objects()?`,
`g.objects()?.std()?` and `g.objects()?.services()?`) is one Rust type for each catalog type:

- an **enum** is a Rust enum whose discriminants are the ids the protocol numbers its values with (`ALL`, `as_str`);
- a **record** is a struct of its properties in catalog order. A field with a schema default starts at it, an `optional` field is an
  `Option` that starts as `None`, and any other field is always there: a record that has some is made with `new`, and one that has none
  has `Default`. The record of a family (see [Value classes](#value-classes)) is an enum of structs, one for each variant;
- a **handle** or a **service** is a struct that holds a reference and releases it when dropped. It has a constructor (`new`, or `get`
  for a service), a getter and a setter for each property, a method for each method, and an associated function for each `function`.
    - An object or a record reads as an `Option` unless the property is marked `always`, and so does the result of a method marked
      `optional`.
    - A listener ends when the returned guard is dropped; `keep` lets it last until the generation ends.
    - A handle is `Clone`: a clone takes a reference of its own, so the object lives until the last clone is dropped. Handles implement
      `PartialEq`, `Eq` and `Hash` by the object they hold, so two values of one object are equal;
- an **interface** is a struct of handlers, one boxed closure per method. A method the library has a native default for is an
  `Option` of one, and `implement` makes the object the library calls them through.
    - A field has the method's name in the catalog. The `export` name a method has in Rust is for the handle, where `set_split` would
      be the setter of a `split` property.
    - A struct with no method the plugin must implement has `Default`, so `Handlers { hook: Some(..), ..Default::default() }` names one hook.
    - A struct with such a method has `new`, which takes those and starts the rest at `None`;
- a **callback** type is a Rust closure wherever a property, a constructor or a method takes one.

The ids of a class are looked up by name the first time a call needs them. A plugin built against an older catalog runs against a newer
library and fails only on a name the library lacks.

A member whose type names a class of another namespace is refused at build time with a message that says so: a typed reference across
two libraries needs both libraries' `Objects`, which no catalog needs yet. A parameter may name a handle of the core's catalog, such as
`object:gnoblin.model.client` in `gnoblin.std`, which the Rust API takes as `&gnoblin::Client`. A plugin that makes classes of both
libraries reaches the std `Objects` from the core's: `g.objects()?.std()?`, which `gnoblin::std::prelude` brings in. The services
`Objects` is `g.objects()?.services()?`, which `gnoblin::services::prelude` brings in.

A generated member returns `Res<T>`, and its `Fail` (`gnoblin::Fail`, also in `gnoblin::std::prelude`) carries `code()`, `reason()`
and `target()`. The target is `Class#id.member`, or `Class.member` for a function, a constructor or an object with no `id`; a member an
augment adds names the core class it is on (`Gnoblin.request_transition`), not the lowered class. The errors of the core and of the std
library convert into `Fail`, so `?` works on any of their calls inside a handler.

### Check which class an object is

A property typed as a base class or an interface (`workspace.layout`) holds the class the library made, which may extend that type. A plugin
that wants a member only the concrete class has asks for the class first: `StripLayout::downcast(&objects, &layout)?` is `Some(strip)`
for a strip and `None` for the rest. The check is true for the class and for every class that extends it:

- `objects` is the namespace's `Objects`, and `from` is any value that holds an object, such as a `Layout`.
- It returns `Ok(Some(class))` when the object is of that class or of a class that extends it, and `Ok(None)` when it is of another.
- It fails when the object is gone.
- The result holds a reference of its own, so `from` stays valid.

`as_<base>` is the other direction, from a class to a class it extends. A record, an interface and a service have no `downcast`.

### Constructor options

The constructor of a handle takes the properties the class's `ctor` names, in that order, and then the options: every other writable
property of the class, in catalog order, each optional. A property of a base class that another library serves is not an option, and
neither is a read-only one. A service has none: `get` takes nothing.

The constructor of `workspace` (`ctor = ["id"]`, options `name`, `gaps`, `layout`) is `Workspace::new(objects, id)`, and
`Workspace::new_with(objects, id, WorkspaceOptions)` with a `Default` struct. A class with no `ctor` takes the options alone:
`Box::new_with(objects, BoxOptions { .. })`, and `Box::new(objects)` makes it with none.

A field that is left `None` is not sent, so the property keeps the library's default.

The sent options go in the same create call as the positional ones. The object server hands the constructor what it takes and sets the
rest through the setters before it answers. A value that is refused ends the object and fails the call, so a plugin never holds a
half-made object.

The name of the options type is the class's name and `Options`. Where a catalog already has a type of that name (the record
`binding_options` beside the class `binding`), it is the class's name and `CreateOptions`. The generator refuses a catalog where both
are taken, and one whose constructor has a parameter called `options`.

### Value classes

A record is a value class, from one model (`crates/gnoblin-sdkgen/src/values.rs`): a struct with `Default` (or `new` for the fields
that must be given), so `Border { width: 3.0, ..Border::default() }`.

A value class is a **detached value**. It holds what it was given and checks nothing itself.

A record you read (`style.borders[0]`) is a copy, so changing its field does not change the window. Write the record or the list back to
change it.

The library checks a value when it takes it. It refuses a bad one with the path of the field (`Client#42.style.borders[0].width: ...`)
and changes nothing.

A record can be the **family** of a tagged value. A family has a `tag`, an enum property that says what a value is, and a
`[[object.variant]]` for each value of that enum (the catalog refuses a value without a variant, and two variants for one):

```toml
[[object]]
name = "filter"
kind = "record"
tag = "kind"

[[object.variant]]
name = "blur_filter"
tag = "blur"

[[object.variant.property]]
name = "radius"
type = "double"
default = 12.0
field = "amount"
```

Each variant is a value class of its own, so a filter is one of six classes:

- `BlurFilter`
- `SaturateFilter`
- `BrightnessFilter`
- `ContrastFilter`
- `ShaderFilter`
- `ProgramFilter`

The family is the enum `Filter`, with `From` for each variant and a `kind()` method.

A call that takes the family takes a variant. A family read from the library is the variant its tag says. A tag no variant has is an
error.

The `field` of a variant's property says where the family's record carries it: a field of the family (`amount`), or a field of a record
that field holds (`shader.source`). A property may be a list of records: `ProgramFilter.passes` is a `list<object:program_pass>` carried
in `program.passes`, so the variant holds `Vec<ProgramPass>` and writes it into the family's `program` record.

The wire carries the family's record and nothing else, so a variant adds no class to the object table and no byte to the encoding of a
record. A variant's name is not a class of the namespace, and its surface is in the module's lock (`variant` and `variant_field` lines).

An event is a signal, or `<property>_changed` for each property, and a listener lasts until it is stopped or the generation ends.

A crate that serves a catalog of its own, as a test fixture, renders the same two files with `gnoblin_sdkgen::emit_catalog_for_build`
(`crates/gnoblin-object/fixtures/probe` covers one class of every kind, so the generated tables and the generated typed API are compiled
and run by its tests).

A library implements the classes of its catalog with a `gnoblin_object::server::Builder` (`crates/gnoblin-std-impl/src/object/`), and the
two-way completeness test of the library (`Library::problems`) fails when a class or a member of the catalog has no implementation, or an
implementation names a member the catalog lacks.

Class ids are positions in the catalog (ordered by name), and a member's id is its
position in its class's list, a base class's members first, so a base member has the same id in every derived class.

The surface lock of a local namespace is one file per catalog file: `crates/gnoblin-{core,std,services}-abi/schema/lock/<module>.lock`. A lane that
adds classes to its module edits that module's file and that module's lock, and never `abi.lock`. `--update` records an additive change.

## What `--check` proves

No file is committed, so there is no committed file to be stale. What `cargo xtask gen-sdks --check` (and `just gen-sdks-check`, part of
`just workspace-ci` and the `gen-sdks` job of CI) proves instead:

1. **Every target renders, deterministically.** The generator renders twice and compares the bytes. It reads no clock, environment
   variable or locale, and orders everything by name. Cargo checks the Rust it renders.
2. **The public surface is the one on record.** `crates/gnoblin-schema/schema/lock/<namespace>.lock` lists every object and member
   of each namespace with the version that added it, one line each:

    ```text
    member | tree | window.title | property string rw | 0.1.0
    ```

    The comparison is the one `abi-check` makes for the C ABI. A recorded entry that is gone or changed fails when the lock's
    `released` line covers its `since`, with no way to bless it inside the major, and is only a stale lock before the release.

    A new entry is additive: `cargo xtask gen-sdks --update` records it. A hand edit of a lock is caught the same way. The SDK follows
    the catalogue, so a lock that holds proves it keeps every released member.

3. **The C ABI is the one on record.** The same command runs what `cargo xtask abi-check` runs: `abi.lock` of both libraries, and the
   golden plugins of example 12.

The unit tests of the crate (`cargo test -p gnoblin-sdkgen`) cover the same ground from inside: two renders are equal, every file
carries the banner and the hash, no two targets write one path, and a surface lock round-trips. They also render the `probe` catalog
(one class of every kind) and the libraries' own.

## Adding a target

1. Add `crates/gnoblin-sdkgen/src/<target>.rs` with a type that implements `Target`: `name()` and `generate(&SdkSpec) -> Vec<File>`.
   A file's path is logical (`rust-objects/std_api.rs`): it is relative to whatever directory the caller writes the files under.
2. Add one line to `targets()` in `crates/gnoblin-sdkgen/src/lib.rs`.
3. Read the specification, not source text. `SdkSpec` holds the catalog (`node_classes`, objects, members, types) and, per library
   (`core`, `std`):
    - constant groups: `ConstGroup::type_name` gives `EventKind` or `PlacementFlags`;
    - handle typedefs and callbacks;
    - records, with each field classified as a scalar, handle, text, nested record, or an unrepresentable pointer;
    - the function table, with every argument classified (`Arg::Text`, `Arg::Records`, `Arg::Out`, `Arg::Callback`, ...), its
      return, its object and its receiver.

    `text.rs` has the casing helpers and an indenting writer.

4. Call `gnoblin_sdkgen::emit_for_build(&["<target>"])` from the `build.rs` of the crate that embeds the output, and add the crate
   to `SDKGEN_USERS` in `xtask/src/deps.rs`.
