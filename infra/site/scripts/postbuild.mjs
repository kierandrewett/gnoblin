// Runs after `vite build` (see the build script in package.json) and finishes the static folder in build/:
//
// 1. Copies files from docs/ that are not pages: docs/public/* to the site root (not CNAME, a GitHub Pages file)
//    and everything else, such as docs/images, to /docs/.
// 2. Collects the redirects of the old URLs into build/redirects.json, which the Worker (infra/terraform/worker.js) answers with a 301 for
//    a path that has no page. The VitePress site served docs pages at the root (/config, /install-fedora); they now live under /docs/.
//    A removed or renamed page gets no redirect: fix the links instead.
// 3. Builds the Pagefind search index into build/pagefind/ from the docs pages (data-pagefind-body).
// 4. The old per-language references (/reference/typescript/, /python/ and /rust/, which TypeDoc, Sphinx and rustdoc wrote) and every page
//    under them redirect to /reference, the one API reference of the site; so does the docs page that led to them.
//    No `_redirects` file and no redirect page is written: Cloudflare does not read `_redirects` from this deploy, and a page answers 200.
import { copyFileSync, existsSync, mkdirSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import * as pagefind from "pagefind";

const site = fileURLToPath(new URL("..", import.meta.url));
const docs = path.resolve(site, "../../docs");
const out = path.join(site, "build");
const OLD_REFERENCES = ["typescript", "python", "rust"];

// Files under a folder, without `node_modules` or hidden folders: a checkout may have tooling there, never pages.
function walk(dir) {
    return readdirSync(dir, { withFileTypes: true }).flatMap((entry) => {
        if (!entry.isDirectory()) return [path.join(dir, entry.name)];
        return entry.name === "node_modules" || entry.name.startsWith(".") ? [] : walk(path.join(dir, entry.name));
    });
}

function copy(from, to) {
    mkdirSync(path.dirname(to), { recursive: true });
    copyFileSync(from, to);
}

// 1. Files from docs/.
let copied = 0;
for (const file of walk(docs)) {
    const rel = path.relative(docs, file);
    if (rel.endsWith(".md")) continue;
    if (rel.startsWith(`public${path.sep}`)) {
        if (rel === path.join("public", "CNAME")) continue;
        copy(file, path.join(out, path.relative("public", rel)));
    } else {
        copy(file, path.join(out, "docs", rel));
    }
    copied++;
}

// 2. Redirects from old URLs.
const pages = new Set(
    walk(docs)
        .filter((f) => f.endsWith(".md") && !f.startsWith(path.join(docs, "public")))
        .map((f) =>
            path
                .relative(docs, f)
                .split(path.sep)
                .join("/")
                .replace(/\.md$/, "")
                .replace(/(^|\/)index$/, ""),
        ),
);
const docsUrl = (slug) => (slug === "" ? "/docs" : `/docs/${slug}`);

/** An exact old path -> its new path. */
const exact = {};
/** Old paths and everything below them -> one new path. */
const prefixes = [];

function addRedirect(from, target) {
    // Never shadow a real page (for example /bingux, which is now the Bingux page).
    if (existsSync(path.join(out, `${from}.html`)) || existsSync(path.join(out, from, "index.html"))) return false;
    exact[`/${from}`] = target;
    return true;
}

let redirects = 0;
for (const slug of pages) {
    if (slug !== "" && addRedirect(slug, docsUrl(slug))) redirects++;
}

// 3. Search index.
// Only the docs pages carry data-pagefind-body, so only they are read: docs.html and docs/**. The reference pages are not read: the index
// has one record for each class and member of the reference instead (build/reference/search-records.json, written by
// src/routes/reference/search-records.json), found by any of its three spellings. The copy button's label
// in each code block is not page text. The pages are written in British English and the site never serves another
// language, so one language is forced. Pagefind also writes its own search UI, which the site does not use (it has
// its own dialog, src/lib/components/search/); those files are removed so they are not deployed.
const { index, errors } = await pagefind.createIndex({ forceLanguage: "en-gb", excludeSelectors: [".code-head"] });
if (!index) throw new Error(`Pagefind: ${errors.join(", ")}`);
const added = await index.addDirectory({
    path: out,
    glob: "{docs.html,docs/**/*.html,reference/{concepts,dbus,wayland-protocols}.html}",
});
if (added.errors.length) throw new Error(`Pagefind: ${added.errors.join(", ")}`);
// The reference: a record for each class and member. The `section` filter lets the dialog list them above the pages.
const recordsFile = path.join(out, "reference/search-records.json");
const records = JSON.parse(readFileSync(recordsFile, "utf8"));
for (const record of records) {
    const { errors: failed } = await index.addCustomRecord({
        url: record.url,
        content: record.content,
        language: "en-gb",
        meta: {
            title: record.title,
            kind: record.kind,
            trail: record.trail,
        },
        filters: { section: ["reference"] },
    });
    if (failed.length) throw new Error(`Pagefind: ${record.url}: ${failed.join(", ")}`);
}
rmSync(recordsFile);
const written = await index.writeFiles({ outputPath: path.join(out, "pagefind") });
if (written.errors.length) throw new Error(`Pagefind: ${written.errors.join(", ")}`);
await pagefind.close();
for (const file of readdirSync(path.join(out, "pagefind"))) {
    if (/^pagefind-(component-ui|modular-ui|ui|highlight)\./.test(file)) rmSync(path.join(out, "pagefind", file));
}

// 4. The old per-language references, and the docs page that led to them.
if (addRedirect("docs/reference", "/reference")) redirects++;
for (const language of OLD_REFERENCES) prefixes.push({ from: `/reference/${language}`, to: "/reference" });

// Every target must be a page of the build, or the redirect is a dead end.
const isPage = (url) => existsSync(path.join(out, `${url}.html`)) || existsSync(path.join(out, url, "index.html"));
for (const target of new Set(
    [...Object.values(exact), ...prefixes.map((p) => p.to)].map((t) => t.replace(/#.*/, "")),
)) {
    if (!isPage(target)) throw new Error(`A redirect points to ${target}, which is not a page of the build`);
}
const sorted = Object.fromEntries(Object.entries(exact).sort(([a], [b]) => a.localeCompare(b)));
writeFileSync(path.join(out, "redirects.json"), `${JSON.stringify({ exact: sorted, prefixes }, null, 1)}\n`);

console.log(
    `postbuild: copied ${copied} files from docs/, listed ${redirects + prefixes.length} redirects, indexed ${added.page_count} pages and ${records.length} reference entries`,
);
