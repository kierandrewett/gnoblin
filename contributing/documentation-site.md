# Documentation site

Edit the Markdown in `docs/`. The [public site](https://gnoblin.org/) is built from those files.

## Preview

The site is in `infra/site/`. It reads the pages from `docs/`, so you edit only the Markdown. Use Node 22.17 or
later and Yarn through Corepack:

```sh
corepack enable
cd infra/site
yarn install --immutable
yarn dev
```

Open the printed localhost address. Search needs a build.

To build the static site and serve it the way the production Worker does:

```sh
yarn build
yarn preview
```

The build fails when a link in `docs/` points to a page or heading that does not exist, or when a page is in neither
the sidebar nor the unlisted list. Links to files outside `docs/` should point directly to their source on GitHub.

`yarn build` also writes the data of the [API reference](#api-reference) and checks the [Rust examples](#check-the-rust-examples).
Both need the Rust toolchain of the source repository, because the SDK generator and the SDK crates are Rust.

To check the built pages in headless Chrome, run `yarn test:pages` after `yarn build`.

## Publish

The Infrastructure workflow builds and checks the site on pull requests, which catches broken pages.
On `main` it plans the deployment. It uploads the build only in these cases:

- The repository variable `INFRA_AUTO_APPLY` is `true`.
- You run the workflow by hand with `apply` set.

Terraform uploads the build to the `gnoblin-website` Worker. See `infra/README.md` in the source repository.

## Check the Rust examples

Every fenced `rust` block in `docs/` and in `infra/site/reference-src/` is a shell module example: the `src/lib.rs` of a shell
module with its `use` lines and `#[gnoblin::main]` function. A block may sit anywhere on the page, also indented inside a list
item. Settings examples are `kdl` blocks of `config.kdl`; check those with `gnoblinctl config validate`.

`cargo xtask docs-examples` checks every Rust example with `cargo check`, in a crate that depends on `gnoblin` with its
`services` feature. Passing means the example resolves, type-checks and borrow-checks against the SDK. `yarn build` runs it,
and it takes page names to check only those: `cargo xtask docs-examples guides/shortcuts.md`.

Rust examples may use `serde_json`. The check's crate depends on it, so a Rust example can parse the JSON of a protocol the way a
project would.

The check does not start a shell, so it does not prove that an example does what the page says. Check that by running it
in a [nested session](source-development.md).

A failure names the page and the line in it:

```text
docs/guides/shortcuts.md:110:6: rust: error[E0425]: cannot find value `seat` in this scope
```

To keep an example on the page and out of the check, add a reason to its fence:

````text
```rust skip="needs a second output"
// The example stays on the page and out of the check.
```
````

The build prints each skipped example with its reason. Do not skip an example because it fails. Skip one that is not a
shell module, such as a program on the `gnoblin-client` crate, and say so in the reason.

## API reference

The [API reference](https://gnoblin.org/reference) is made by this site, from one file the SDK generator writes, `reference.json`. It has:

- A page for each class and service: `/reference/core/<class>`, `/reference/std/<class>` and `/reference/services/<class>`.
- One page of types for each area: `/reference/core/types/<area>`, and the same under `std` and `services`.
- One page of error codes, `/reference/errors`, and one of concepts, `/reference/concepts`.

Every name, signature and example on a page is the Rust one.

| What                                  | URL                                                  |
| ------------------------------------- | ---------------------------------------------------- |
| The index of the three libraries      | `/reference`                                         |
| A class or a service                  | `/reference/core/client`, `/reference/std/workspace` |
| Records, enums, interfaces, callbacks | `/reference/core/types/client`                       |
| The error codes                       | `/reference/errors`                                  |
| The concepts                          | `/reference/concepts`                                |
| A property or a method                | `#app_id`, `#focus` (the schema's snake case name)   |
| An event                              | `#event-title_changed`                               |

`yarn build` runs `scripts/reference.mjs`. It runs `cargo xtask gen-sdks --target reference` and copies the file that command writes to
`infra/site/.generated/reference.json`, which Git ignores. `yarn reference` writes it again.

On a machine that cannot build the SDK crates, `node scripts/reference.mjs --from FILE` copies a file that was generated elsewhere.

- A name, a type and a declaration is what the generator wrote for the Rust API. The site spells nothing itself, so the
  reference cannot name a member the SDK lacks.
- A description is the comment above the class or member in the schema file under `crates/gnoblin-core-abi/schema`,
  `crates/gnoblin-std-abi/schema` or `crates/gnoblin-services-abi/schema`, so it is the same sentence in the reference and in an
  editor's hover text. To change one, edit that comment. A paragraph indented by two spaces more than the comment around it is
  kept as a code block.
- The keys `title`, `range`, `unit`, `default`, `raises` and `example` of the schema files are shown as the area's name, a range line, a unit,
  a default line, the Errors table of a member and its Example. The text of each error code is the table of
  the "Error codes" table of `infra/site/reference-src/error-codes.md`; the build fails on a code that table lacks.
- Search finds a class or a member by its name (`title_changed` and `on_title_changed`), as an "API reference" result.
- The old `/reference/typescript/`, `/reference/python/` and `/reference/rust/`, and every page under them, answer a 301 to
  `/reference`. The Worker does this from `redirects.json`, which the build writes; see `infra/terraform/worker.js`.
- `infra/site/reference-src/concepts.md` is the Markdown of the concepts page. It is not in `docs/`, so the docs navigation does not list it.
- A page of the docs links to a reference page by its URL, `/reference/core/client`; the build checks that the page exists.

## Write for the reader

- Give each page one job. Start with what the reader can do.
- Explain unfamiliar terms before using them: a reader should not need Mutter knowledge
  to change a titlebar.
- Give complete, runnable config examples. A variable containing settings does nothing
  until a config function uses it.
- State where to put an example and what should change after applying it.
- Put the normal command before implementation details.
- Use short paragraphs and one action per numbered step.
- Explain an option beside its example: accepted values, default, units and reload.
- Keep tables short. Link to details instead of packing paragraphs into cells.
- Keep user instructions separate from protocol and testing notes.
- Capture screenshots in a fresh nested-session profile or VM and inspect them for personal data before publishing.
- Show real interface activity, without placeholder output. Put commands and explanatory text in prose or code blocks, not in staged terminal screenshots.
- Check published package names before updating installation commands.

Installation is organised around the package-first approach used by
[niri](https://niri-wm.github.io/niri/Getting-Started.html) and
[Hyprland](https://wiki.hypr.land/Getting-Started/Installation/).

Internal design notes sit beside the code they describe: `ARCHITECTURE.md` at the
root of the source repository, and a `DESIGN.md` in a crate or tool directory. They
are not part of the published user documentation.
