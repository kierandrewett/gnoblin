import { readFileSync } from "node:fs";
import { error } from "@sveltejs/kit";
import { resolveDocsLink, DOCS_DIR } from "#lib/server/docs.ts";
import { renderMarkdown } from "#lib/server/markdown.ts";
import { referenceDocs } from "#lib/server/reference-docs.ts";
import type { EntryGenerator, PageServerLoad } from "./$types";

export const entries: EntryGenerator = () => referenceDocs().map((d) => ({ doc: d.name }));

export const load: PageServerLoad = async ({ params }) => {
    const doc = referenceDocs().find((d) => d.name === params.doc);
    if (!doc) error(404, "Not found");
    // Links are written as in docs/: `guides/shortcuts.md` or `/guides/shortcuts.md`, and `/reference/...` for the reference.
    const md = await renderMarkdown(readFileSync(doc.file, "utf8"), {
        file: "reference-src.md",
        docsDir: DOCS_DIR,
        resolveLink: resolveDocsLink,
    });
    return {
        page: md,
        crumbs: [{ html: "Reference", href: "/reference" }, { html: md.title }],
        outline: md.headings.filter((h) => h.depth === 2).map((h) => ({ id: h.id, label: h.text })),
    };
};
