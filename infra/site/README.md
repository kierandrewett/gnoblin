# gnoblin.org website

The Gnoblin website and documentation, built with SvelteKit and prerendered into a static folder. The pages are the
Markdown in the repository's `docs/` folder, read at build time. Edit only that Markdown; nothing is copied here.
`PRODUCT.md` holds the audience and design principles.

## Run it

Use Node 22.17 or later and Yarn through Corepack:

```sh
corepack enable
cd infra/site
yarn install --immutable
yarn dev        # development server with live reload; search and the API reference need a build
yarn build      # the static site in build/
yarn preview    # serves build/ as the Cloudflare Worker does, at http://localhost:4173
yarn check      # svelte-check and TypeScript
yarn lint       # ESLint and Prettier
```

`yarn build` runs four steps. The first two need the repository's Rust toolchain.

1. `scripts/reference.mjs` writes `.generated/reference.json`, the data of the [API reference](#api-reference).
2. `scripts/examples.mjs` runs `cargo xtask docs-examples`, which checks every [Rust example](#rust-examples).
3. `vite build` builds the site.
4. `scripts/postbuild.mjs` copies the files in `docs/` that are not pages, builds the Pagefind search index into
   `build/pagefind/`, and writes the redirects of old URLs to `build/redirects.json`.

The build fails when:

- a link in `docs/` points to a page, file or heading that does not exist. `KNOWN_MISSING_ANCHORS` in
  `vite.config.ts` waives a heading; each entry is a bug in `docs/`, so fix the link and remove the entry;
- a page in `docs/` is in neither the sidebar nor `UNLISTED` in `src/lib/nav.ts`, or the sidebar names a missing page.

## Publish

`.github/workflows/infra.yml` builds and checks the site on pull requests. On `main` it plans the deployment, and
Terraform uploads the build to the `gnoblin-website` Worker only when the repository variable `INFRA_AUTO_APPLY` is
`true` or a manual run sets `apply`. See `infra/README.md`.

## Add a page

1. Write the page in `docs/`, starting with a `# Title` line. The paragraph after the title is the lede.
2. Add it to the sidebar in `src/lib/nav.ts`, where readers should find it. A page that is not in the sidebar goes in
   `UNLISTED`.
3. Run `yarn build`.

Each page renders at `/docs/<path>`: `docs/install-fedora.md` is `/docs/install-fedora` and `docs/recipes/index.md` is
`/docs/recipes`. Links between pages work as written in `docs/`. A link to a file outside `docs/` points to its source
on GitHub. Files in `docs/public/` are served at the site root, and `docs/images/` at `/docs/images/`.

`src/lib/server/markdown.ts` supports GitHub-flavoured Markdown, `::: details Title`, the callouts (`::: tip`,
`::: warning`, `::: danger`, `::: info`), `{#id}` after a heading, and code highlighted by Shiki.

## Rust examples

Every fenced `rust` block in `docs/` and `reference-src/` is a plugin example: the `src/lib.rs` of a plugin with its
`use` lines and `#[gnoblin::main]` function. `cargo xtask docs-examples` runs `cargo check` on each, in a crate that
depends on `gnoblin` with the `services` feature and on `serde_json`. Pass page names to check only those:
`cargo xtask docs-examples guides/shortcuts.md`. A failure names the page and line.

The check proves that an example compiles, not that it does what the page says. Run it in a nested session for that.
Settings examples are `kdl` blocks; check them with `gnoblinctl config validate`.

To keep a block that is not a plugin out of the check, give its fence a reason. The build prints each skipped block.
Never skip an example because it fails.

````text
```rust skip="a program on gnoblin-client, not a plugin"
```
````

## API reference

The `/reference` pages are built from `.generated/reference.json`, which Git ignores. `scripts/reference.mjs` writes it
with `cargo xtask gen-sdks --target reference`; `node scripts/reference.mjs --from FILE` copies a file generated
elsewhere, for a machine that cannot build the SDK.

| URL                                                | Page                                         |
| -------------------------------------------------- | -------------------------------------------- |
| `/reference`                                       | The index of the core, std and services APIs |
| `/reference/core/client`                           | A class or a service                         |
| `/reference/core/types/client`                     | The records, enums and callbacks of an area  |
| `/reference/errors`                                | The error codes                              |
| `/reference/concepts`, `dbus`, `wayland-protocols` | The Markdown pages in `reference-src/`       |
| `#app_id`, `#event-title_changed`                  | A member or an event, by its schema name     |

- Every name, type and declaration is the generator's, so the reference cannot name a member the SDK lacks.
- A description is the comment above the class or member in the schema files under `crates/gnoblin-*-abi/schema`. Edit
  that comment to change it. A paragraph indented two spaces more than the comment around it becomes a code block.
- The schema keys `title`, `range`, `unit`, `default`, `raises` and `example` become the area name, a range, a unit, a
  default, the Errors table and the Example.
- `reference-src/error-codes.md` holds the text of each error code. The build fails on a code that it lacks.
- The routes are in `src/routes/reference/`. `src/lib/server/reference.ts` reads the file, and `reference-pages.ts`
  builds the pages.

## Where things are

| Path                      | What it holds                                                          |
| ------------------------- | ---------------------------------------------------------------------- |
| `src/lib/server/`         | Page discovery, link checks, Markdown and the reference pages          |
| `src/lib/styles/`         | Design tokens (`tokens.css`), base styles, prose and reference CSS     |
| `src/lib/components/`     | Layout, content, reference, search and small UI components             |
| `src/lib/brand/`          | The mark, wordmark and favicon                                         |
| `src/lib/site.ts`         | Project links, the setup command and the systems with an install guide |
| `static/icons.svg`        | The icon sprite; licences in `static/icons.COPYING`                    |
| `static/shots/`           | Screenshots as WebP and PNG at 1x and 2x                               |
| `scripts/build-shots.mjs` | Rebuilds the screenshots from the original captures (`yarn shots`)     |

The screenshots are committed, so a build needs no captures. Run `yarn shots` only to change them, with `SHOTS_DIR`
naming the captures. The site follows the system's light or dark setting until the reader picks one in the header; the
choice is kept in `localStorage` and applied in `src/app.html` before the page draws.
