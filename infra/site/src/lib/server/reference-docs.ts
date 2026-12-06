// The hand-written pages of the API reference: Markdown files in infra/site/reference-src, each shown at /reference/<name>. error-codes.md is
// not a page; the Errors page reads its table.
import { existsSync, readFileSync } from "node:fs";
import path from "node:path";

const DIR = path.resolve(__DOCS_DIR__, "../infra/site/reference-src");
/** The pages, in the order the reference sidebar lists them (after Overview and Errors). */
const NAMES = ["concepts", "hooks", "dbus", "wayland-protocols"];

export interface ReferenceDoc {
    name: string;
    file: string;
    href: string;
    /** The page's h1: the sidebar label. */
    title: string;
}

let docs: ReferenceDoc[] | undefined;
export function referenceDocs(): ReferenceDoc[] {
    docs ??= NAMES.flatMap((name) => {
        const file = path.join(DIR, `${name}.md`);
        if (!existsSync(file)) return [];
        const h1 = /^# (.+)$/m.exec(readFileSync(file, "utf8"));
        if (!h1) throw new Error(`${file} has no h1`);
        return [{ name, file, href: `/reference/${name}`, title: h1[1]!.replace(/`/g, "").trim() }];
    });
    return docs;
}
