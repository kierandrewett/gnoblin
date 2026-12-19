import { readFileSync } from "node:fs";
import path from "node:path";
import { DOCS_DIR, resolveDocsLink } from "#lib/server/docs.ts";
import { renderMarkdown } from "#lib/server/markdown.ts";
import { SETUP_COMMAND } from "#lib/site.ts";
import type { PageServerLoad } from "./$types";

// The home page's two code panels, rendered by the docs Markdown pipeline so they match the docs exactly. The plugin is
// the first Rust block under "## Write the plugin" in docs/write-a-plugin.md, which `cargo xtask docs-examples` checks,
// so the home page never shows an example that does not compile.
const PLUGIN_PAGE = "write-a-plugin.md";
const PLUGIN_SECTION = "## Write the plugin";

function firstFence(file: string, heading: string, lang: string): string {
    const source = readFileSync(path.join(DOCS_DIR, file), "utf8");
    const start = source.indexOf(`\n${heading}\n`);
    const fence =
        start < 0 ? null : source.slice(start).match(new RegExp("\\n(```" + lang + "\\n[\\s\\S]*?\\n```)\\n"));
    if (!fence)
        throw new Error(`docs/${file}: the home page shows the first ${lang} block under "${heading}"; none found`);
    return fence[1]!;
}

async function codePanel(fence: string, file: string): Promise<string> {
    const page = await renderMarkdown(`# Home\n\n${fence}\n`, {
        file,
        docsDir: DOCS_DIR,
        resolveLink: resolveDocsLink,
    });
    return page.body;
}

export const load: PageServerLoad = async () => ({
    setup: await codePanel("```sh\n" + SETUP_COMMAND + "\n```", "installation.md"),
    plugin: await codePanel(firstFence(PLUGIN_PAGE, PLUGIN_SECTION, "rust"), PLUGIN_PAGE),
});
