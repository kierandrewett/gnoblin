// The reference model of the object model, read at build time from .generated/reference.json (scripts/reference.mjs writes it).
//
// Every name, type and declaration the reference pages show comes from that file, as the Rust SDK spells it. Nothing here spells a
// member: this module chooses what a page lists and links each type to the page that explains it. The pages are built from it in
// reference-pages.ts.
import { existsSync, readFileSync } from "node:fs";
import path from "node:path";
import { esc } from "../reference/html.ts";
import {
    PACKAGE_IDS,
    type DefaultValue,
    type Declared,
    type Field,
    type Method,
    type PackageId,
    type Property,
    type RawClass,
    type RawEnum,
    type RawNamespace,
    type RawReference,
    type Spelled,
    type TypeSpelling,
} from "../reference/types.ts";

export type Pkg = PackageId;
export const PKGS: readonly Pkg[] = PACKAGE_IDS;

/** What kind of thing a name is, and the page that explains it. */
export interface Entity {
    pkg: Pkg;
    name: string;
    kind: "class" | "service" | "record" | "interface" | "enum" | "callback";
    area: string;
    names: Spelled | null;
    href: string;
}

export interface Reference {
    raw: RawReference;
    namespaces: Record<Pkg, RawNamespace>;
    entities: Map<string, Entity>;
    classes: Map<string, RawClass>;
    enums: Map<string, RawEnum>;
    /** Names Rust spells differently from the schema, by schema name: what a description writes in backticks. */
    memberNames: Map<string, string>;
    /** The meaning of each error code. */
    errorCodes: Map<string, string>;
}

export const key = (pkg: Pkg, name: string) => `${pkg}:${name}`;
export const slug = (name: string) => name.replace(/_/g, "-");

/** The namespace each library serves: `gnoblin.model` is the core library, `gnoblin.std` the std library and `gnoblin.services` the services library. */
const NAMESPACE: Record<Pkg, string> = { core: "gnoblin.model", std: "gnoblin.std", services: "gnoblin.services" };

/** The library that serves a namespace of reference.json. A namespace the site has no library for stops the build. */
export function pkgOf(namespace: string): Pkg {
    const pkg = PKGS.find((p) => NAMESPACE[p] === namespace);
    if (!pkg) throw new Error(`reference.json has the namespace ${namespace}, which the site has no library for`);
    return pkg;
}

/** Whether a path segment names a library of the reference. */
export const isPkg = (name: string): name is Pkg => (PKGS as readonly string[]).includes(name);

let loaded: Reference | undefined;

export function reference(): Reference {
    if (loaded) return loaded;
    const file = __REFERENCE_JSON__;
    if (!existsSync(file)) {
        throw new Error(
            `${file} is missing. \`yarn reference\` (scripts/reference.mjs) writes it with the SDK generator: cargo xtask gen-sdks --target reference.`,
        );
    }
    const raw = JSON.parse(readFileSync(file, "utf8")) as RawReference;
    const namespaces = {} as Record<Pkg, RawNamespace>;
    for (const namespace of raw.namespaces) namespaces[pkgOf(namespace.name)] = namespace;
    for (const pkg of PKGS) {
        if (!namespaces[pkg]) throw new Error(`reference.json has no namespace for the ${pkg} library`);
    }

    const entities = new Map<string, Entity>();
    const classes = new Map<string, RawClass>();
    const enums = new Map<string, RawEnum>();
    const add = (entity: Entity) => {
        if (entities.has(key(entity.pkg, entity.name))) {
            throw new Error(`reference.json names ${entity.pkg} ${entity.name} twice`);
        }
        entities.set(key(entity.pkg, entity.name), entity);
    };
    for (const pkg of PKGS) {
        const namespace = namespaces[pkg];
        for (const c of namespace.classes) {
            classes.set(key(pkg, c.name), c);
            const page = c.kind === "handle" || c.kind === "service";
            add({
                pkg,
                name: c.name,
                kind: c.kind === "handle" ? "class" : c.kind,
                area: c.area,
                names: c.names,
                href: page ? `/reference/${pkg}/${slug(c.name)}` : `/reference/${pkg}/types/${slug(c.area)}#${c.name}`,
            });
        }
        for (const e of namespace.enums) {
            enums.set(key(pkg, e.name), e);
            add({
                pkg,
                name: e.name,
                kind: "enum",
                area: e.area,
                names: e.names,
                href: `/reference/${pkg}/types/${slug(e.area)}#${e.name}`,
            });
        }
        for (const cb of namespace.callbacks) {
            add({
                pkg,
                name: cb.name,
                kind: "callback",
                area: cb.area,
                names: null,
                href: `/reference/${pkg}/types/${slug(cb.area)}#${cb.name}`,
            });
        }
    }
    // A class page is /reference/<package>/<slug> and a types page /reference/<package>/types/<area>: no class may be called `types`.
    for (const pkg of PKGS) {
        if (entities.has(key(pkg, "types")))
            throw new Error(`a ${pkg} class is called "types", the folder of the types pages`);
    }
    loaded = {
        raw,
        namespaces,
        entities,
        classes,
        enums,
        memberNames: new Map(),
        errorCodes: readErrorCodes(),
    };
    loaded.memberNames = collectMemberNames(loaded);
    return loaded;
}

/** Resolves a name the schema writes (`client`, or `gnoblin.model.client` from the std library) from a class of `from`. */
export function resolve(from: Pkg, name: string): Entity | undefined {
    const { entities } = reference();
    for (const pkg of PKGS) {
        const prefix = `${NAMESPACE[pkg]}.`;
        if (name.startsWith(prefix)) return entities.get(key(pkg, name.slice(prefix.length)));
    }
    return entities.get(key(from, name)) ?? entities.get(key("core", name));
}

/** The meaning of each error code: the table of infra/site/reference-src/error-codes.md, which the Rust `ErrorCode` points to for them. */
function readErrorCodes(): Map<string, string> {
    const file = path.resolve(__DOCS_DIR__, "../infra/site/reference-src/error-codes.md");
    const codes = new Map<string, string>();
    for (const row of readFileSync(file, "utf8").split("\n")) {
        const match = /^\|\s*`([a-z_]+)`\s*\|\s*(.*?)\s*\|\s*$/.exec(row);
        if (match) codes.set(match[1]!, match[2]!);
    }
    if (!codes.size) throw new Error(`${file} has no table of codes`);
    return codes;
}

/** Schema names the Rust SDK spells differently (`match` as `r#match`, an event as `on_<event>`), to write the code of a description as Rust. */
function collectMemberNames(data: Reference): Map<string, string> {
    const found = new Map<string, string | null>();
    const note = (name: string, rust: string) => {
        if (rust === name) return;
        const seen = found.get(name);
        if (seen === undefined) found.set(name, rust);
        else if (seen !== rust) found.set(name, null);
    };
    for (const pkg of PKGS) {
        const namespace = data.namespaces[pkg];
        for (const list of [...namespace.classes, ...namespace.augments]) {
            for (const p of list.properties) note(p.name, p.names.rust);
            for (const m of list.methods) note(m.name, m.names.rust);
        }
        for (const c of namespace.classes) {
            for (const s of c.signals) note(s.name, s.listener.rust.method);
        }
    }
    const out = new Map<string, string>();
    for (const [name, rust] of found) if (rust) out.set(name, rust);
    return out;
}

// ---------------------------------------------------------------------------------------------------------------------------------
// Text

const IDENT = /[A-Za-z_][A-Za-z0-9_]*/g;

/** The paragraphs of a schema description. A paragraph indented by two spaces more than the text around it is code. */
function paragraphs(text: string): { code: boolean; text: string }[] {
    const out: { code: boolean; text: string }[] = [];
    for (const block of text.trim().split(/\n\s*\n/)) {
        const lines = block.split("\n");
        const code = lines.length > 0 && lines.every((line) => line.startsWith("  "));
        const joined = code ? lines.map((l) => l.slice(2)).join("\n") : lines.map((l) => l.trim()).join(" ");
        if (joined.trim() !== "") out.push({ code, text: joined });
    }
    return out;
}

/** A span of code in a description, with the names in it spelled as Rust spells them. */
function codeSpan(code: string): string {
    const { memberNames } = reference();
    return `<code>${esc(code.replace(IDENT, (word) => memberNames.get(word) ?? word))}</code>`;
}

/** Inline text with `code` spans. */
export function inline(text: string): string {
    return text
        .split(/(`[^`]+`)/)
        .map((part) =>
            part.length > 2 && part.startsWith("`") && part.endsWith("`") ? codeSpan(part.slice(1, -1)) : esc(part),
        )
        .join("");
}

const plainBlock = (code: string) => `<pre class="plain" tabindex="0"><code>${esc(code)}</code></pre>`;

/** The first sentence of a description. */
export function firstSentence(text: string): string {
    const first = paragraphs(text)[0];
    if (!first || first.code) return "";
    const match = /^(.*?[.!?])(\s|$)/.exec(first.text);
    return inline(match?.[1] ?? first.text);
}

/** What follows the first sentence of a description, as blocks. */
export function afterFirstSentence(text: string): string {
    const all = paragraphs(text);
    const first = all[0];
    if (!first) return "";
    const blocks: string[] = [];
    if (!first.code) {
        const rest = /^.*?[.!?]\s+(.*)$/.exec(first.text)?.[1];
        if (rest) blocks.push(`<p>${inline(rest)}</p>`);
    }
    for (const p of all.slice(1)) blocks.push(p.code ? plainBlock(p.text) : `<p>${inline(p.text)}</p>`);
    return blocks.join("");
}

/** A whole description as blocks. */
export function describe(text: string): string {
    return paragraphs(text)
        .map((p) => (p.code ? plainBlock(p.text) : `<p>${inline(p.text)}</p>`))
        .join("");
}

/** The first paragraph of a description, inline, and the paragraphs after it as blocks. */
export function split(text: string): { first: string; rest: string } {
    const all = paragraphs(text);
    const first = all[0];
    if (!first) return { first: "", rest: "" };
    return {
        first: first.code ? "" : inline(first.text),
        rest: all
            .slice(first.code ? 0 : 1)
            .map((p) => (p.code ? plainBlock(p.text) : `<p>${inline(p.text)}</p>`))
            .join(""),
    };
}

// ---------------------------------------------------------------------------------------------------------------------------------
// Types and declarations

export type Ref = { kind: string; name: string };

/** The classes, enums and callbacks a declaration may name: their Rust names, with the page that explains each. */
function nameLinks(pkg: Pkg, refs: Ref[]): Map<string, string> {
    const words = new Map<string, string>();
    for (const ref of refs) {
        const entity = resolve(pkg, ref.name);
        if (!entity?.names) continue;
        if (!words.has(entity.names.rust)) words.set(entity.names.rust, entity.href);
    }
    return words;
}

/** One line of a language's text with the names that have a page linked, and `bold` (a member's name) in bold, once. */
function linkLine(text: string, words: Map<string, string>, bold?: string, anchor?: string): string {
    let boldDone = bold === undefined;
    let out = "";
    let last = 0;
    for (const match of text.matchAll(IDENT)) {
        const word = match[0];
        out += esc(text.slice(last, match.index));
        last = match.index + word.length;
        const href = words.get(word);
        if (href) out += `<a class="ty" href="${href}">${esc(word)}</a>`;
        else if (!boldDone && word === bold) {
            out += anchor ? `<a class="anchor" href="#${anchor}"><b>${esc(word)}</b></a>` : `<b>${esc(word)}</b>`;
            boldDone = true;
        } else out += esc(word);
    }
    return out + esc(text.slice(last));
}

/** A type, with its classes and enums linked. */
export function typeHtml(pkg: Pkg, type: TypeSpelling): string {
    return linkLine(type.rust, nameLinks(pkg, type.refs));
}

/** The declaration lines of a member, as the SDK file has them. */
export function declHtml(pkg: Pkg, declared: Declared, names: Spelled | null, refs: Ref[], anchor?: string): string {
    const links = nameLinks(pkg, refs);
    return declared.rust
        .map((text) => `<span class="dl">${linkLine(text, links, names?.rust, anchor)}</span>`)
        .join("");
}

/** The classes, enums and callbacks a member names. */
export const refsOf = (...types: (TypeSpelling | undefined)[]): Ref[] => types.flatMap((t) => t?.refs ?? []);

export function fieldRefs(fields: Field[]): Ref[] {
    return fields.flatMap((f) => f.type.refs);
}

// ---------------------------------------------------------------------------------------------------------------------------------
// Defaults, range and unit

function defaultText(value: DefaultValue, type: TypeSpelling, pkg: Pkg): string {
    if (Array.isArray(value)) return `[${value.map((v) => defaultText(v, type, pkg)).join(", ")}]`;
    if (typeof value === "boolean") return String(value);
    if (typeof value === "number") {
        // A whole number the schema types as a double is written `30.0`: Rust tells a float from an int.
        const decimal = type.schema.includes("double") && Number.isInteger(value);
        return decimal ? `${value}.0` : String(value);
    }
    // A word of an enum that the type names is spelled the way that enum spells it.
    for (const ref of type.refs) {
        if (ref.kind !== "enum") continue;
        const entity = resolve(pkg, ref.name);
        const declared = entity && reference().enums.get(key(entity.pkg, entity.name));
        const member = declared?.values.find((v) => v.name === value);
        if (declared && member) return `${declared.names.rust}::${member.names.rust}`;
    }
    return `"${value}"`;
}

/** The short lines under a description: the default, the range and the unit. */
export function facts(
    item: { default: DefaultValue | null; range: { min: number; max: number } | null; unit: string | null },
    type: TypeSpelling,
    pkg: Pkg,
): string[] {
    const out: string[] = [];
    if (item.default !== null) {
        out.push(`Default <code>${esc(defaultText(item.default, type, pkg))}</code>`);
    }
    if (item.range) out.push(`From ${item.range.min} to ${item.range.max}${item.unit ? ` ${esc(item.unit)}` : ""}`);
    else if (item.unit) out.push(`In ${esc(item.unit)}`);
    return out;
}

export type Member = Property | Method;
