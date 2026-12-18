<script lang="ts">
    // Home: what Gnoblin is in one line, then the two ways in (use it as a desktop, write a plugin), each with its first
    // real step, then the docs readers come back for. Sections sit on the page grid of the docs and the header
    // (tokens.css): the section heading in the navigation column, the content in the article column, so the page lines
    // up with the header's links and with every docs article.
    import { codeBlocks } from "#lib/actions/code-blocks.ts";
    import Screenshot from "#lib/components/content/Screenshot.svelte";
    import { docsHref, NAV, NAV_ORDER } from "#lib/nav.ts";
    import { BINGUX_REPO } from "#lib/site.ts";
    import type { PageProps } from "./$types";

    let { data }: PageProps = $props();

    /** A docs page by its slug, labelled with its title from the sidebar, so a renamed page renames its link here. */
    function page(slug: string): { label: string; href: string } {
        const entry = NAV_ORDER.find((e) => e.slug === slug);
        if (!entry) throw new Error(`The home page links to "${slug}", which is not in the sidebar`);
        return { label: entry.label, href: docsHref(slug) };
    }

    /** Every system with an install guide, in sidebar order. */
    const SYSTEMS = (NAV.find((s) => s.id === "install")?.items ?? [])
        .filter((item) => item.slug.startsWith("install-"))
        .map((item) => page(item.slug));

    const install = page("installation");
    const firstSession = page("first-session");
    const writePlugin = page("write-a-plugin");
    const scriptPlugin = page("write-a-plugin-in-python-or-javascript");

    const DOCS = [
        {
            title: "Set up your desktop",
            links: [
                "guides/configuration-files",
                "guides/shortcuts",
                "guides/workspaces",
                "guides/monitors",
                "guides/input-devices",
                "guides/appearance",
                "recipes/small-desktop",
            ].map(page),
        },
        {
            title: "Get help",
            links: ["troubleshooting", "guides/logging", "gnoblinctl", "starting-gnoblin"].map(page),
        },
        {
            title: "Write plugins",
            links: [
                ...["guides/window-rules", "guides/animations", "services/overview"].map(page),
                { label: "API reference", href: "/reference" },
            ],
        },
    ];
</script>

<svelte:head>
    <title>Gnoblin</title>
    <meta
        name="description"
        content="Gnoblin is a Wayland compositor for Linux. The titlebars, workspaces and launcher are plugins, and a line in config.kdl turns each one off."
    />
</svelte:head>

<div class="home" use:codeBlocks={data}>
    <section class="band intro" aria-labelledby="home-title">
        <div class="main">
            <h1 id="home-title">A Wayland compositor for Linux</h1>
            <p class="lede">
                The titlebars, workspaces and launcher are plugins, and a line in
                <code class="inline">config.kdl</code> turns each one off.
            </p>
            <p class="paths">
                <a class="btn primary" href={install.href}>Install Gnoblin</a>
                <a class="btn" href={writePlugin.href}>Write a plugin</a>
            </p>
        </div>
    </section>

    <section class="band" aria-labelledby="use">
        <h2 id="use">Use it as your desktop</h2>
        <div class="main">
            <ol class="steps">
                <li>
                    <p>Add the repository (<a href="https://repo.gnoblin.org/setup.sh">read the script</a>):</p>
                    {@html data.setup}
                </li>
                <li>
                    <p>Install <code class="inline">gnoblin</code> with the guide for your system:</p>
                    <ul class="link-row" role="list">
                        {#each SYSTEMS as system (system.href)}<li><a href={system.href}>{system.label}</a></li>{/each}
                    </ul>
                </li>
                <li>
                    <p>
                        Log in to <strong>Gnoblin</strong>, then see
                        <a href={firstSession.href}>{firstSession.label}</a>.
                    </p>
                </li>
            </ol>
            <figure class="desktop">
                <Screenshot
                    name="gnoblin-bingux-desktop"
                    scheme
                    sizes="(max-width: 860px) 100vw, 816px"
                    alt="A Gnoblin session running the Bingux desktop, with Files, Settings and a terminal open"
                />
                <figcaption>Gnoblin running <a href={BINGUX_REPO}>Bingux</a>, a desktop built on it.</figcaption>
            </figure>
        </div>
    </section>

    <section class="band" aria-labelledby="write">
        <h2 id="write">Write a plugin</h2>
        <div class="main">
            <p>A plugin is a Rust library. This one binds a key:</p>
            {@html data.plugin}
            <ul class="link-row next" role="list">
                <li><a href={writePlugin.href}>{writePlugin.label}</a></li>
                <li><a href="/reference">API reference</a></li>
                <li><a href={scriptPlugin.href}>{scriptPlugin.label}</a></li>
            </ul>
        </div>
    </section>

    <section class="band" aria-labelledby="docs">
        <h2 id="docs">Documentation</h2>
        <div class="main groups">
            {#each DOCS as group (group.title)}
                <div>
                    <h3>{group.title}</h3>
                    <ul role="list">
                        {#each group.links as link (link.href)}<li><a href={link.href}>{link.label}</a></li>{/each}
                    </ul>
                </div>
            {/each}
        </div>
    </section>
</div>

<style>
    /* The page grid of the docs and the header (tokens.css and TopBar.svelte): navigation, article and outline columns
       from 1280 px, navigation and article from 1100 px, one column below. */
    .home {
        padding-bottom: var(--s-9);
    }

    .band {
        display: grid;
        grid-template-columns: var(--nav-w) minmax(0, var(--main-w)) var(--toc-w);
        column-gap: var(--col-gap);
        justify-content: center;
        align-items: start;
        padding-inline: var(--s-2);
    }

    .band > h2 {
        grid-column: 1;
    }

    .main {
        grid-column: 2;
        min-width: 0;
    }

    .desktop {
        margin-top: var(--s-7);
    }

    /* Each section opens with a rule across its heading and its content. */
    .band + .band {
        margin-top: var(--s-8);
    }

    .band + .band::before {
        content: "";
        grid-column: 1 / 3;
        height: 1px;
        margin-bottom: var(--s-6);
        background: var(--line);
    }

    .intro {
        padding-top: var(--s-8);
    }

    h1 {
        max-width: 22em;
        font-size: 38px;
        line-height: 46px;
        font-weight: 700;
        letter-spacing: -0.01em;
        text-wrap: balance;
    }

    .lede {
        max-width: var(--measure);
        margin-top: var(--s-4);
        font-size: var(--t-lead-size);
        line-height: var(--t-lead-lh);
        color: var(--ink-2);
        text-wrap: pretty;
    }

    .paths {
        display: flex;
        flex-wrap: wrap;
        gap: var(--s-3);
        margin-top: var(--s-6);
    }

    .btn {
        display: inline-flex;
        align-items: center;
        min-height: 44px;
        padding: 0 var(--s-5);
        border-radius: var(--r-pill);
        box-shadow: inset 0 0 0 1px var(--line-strong);
        font-weight: 600;
        color: var(--ink);
        transition:
            background-color var(--dur-1) var(--ease),
            box-shadow var(--dur-1) var(--ease);
    }

    /* base.css rounds every focus ring to 8 px; a pill keeps its own shape. */
    .btn:focus-visible {
        border-radius: var(--r-pill);
    }

    .btn:hover {
        background: var(--sunken);
    }

    .btn.primary {
        background: var(--accent);
        box-shadow: none;
        color: var(--on-accent);
    }

    .btn.primary:hover {
        background: var(--accent-strong);
    }

    h2 {
        font-size: var(--t-h3-size);
        line-height: var(--t-h3-lh);
        font-weight: 600;
        text-wrap: balance;
    }

    h3 {
        font-size: var(--t-ui-size);
        line-height: var(--t-ui-lh);
        font-weight: 600;
        color: var(--ink);
    }

    .main p {
        max-width: var(--measure);
        text-wrap: pretty;
    }

    .main a:not(.btn),
    figcaption a {
        color: var(--accent);
        text-decoration: underline;
        text-decoration-color: color-mix(in srgb, currentColor 35%, transparent);
        text-underline-offset: 3px;
    }

    .main a:not(.btn):hover,
    figcaption a:hover {
        text-decoration-color: currentColor;
    }

    .main :global(.code) {
        margin-top: var(--s-4);
    }

    /* The steps: a hanging number in the margin of each, the text and its code beside it. */
    .steps {
        list-style: none;
        counter-reset: step;
        display: grid;
        grid-template-columns: minmax(0, 1fr);
        gap: var(--s-5);
    }

    .steps > li {
        counter-increment: step;
        position: relative;
        padding-left: var(--s-6);
    }

    .steps > li::before {
        content: counter(step);
        position: absolute;
        left: 0;
        top: 0;
        width: var(--s-5);
        font-weight: 600;
        font-variant-numeric: tabular-nums;
        color: var(--ink-3);
    }

    .link-row {
        display: flex;
        flex-wrap: wrap;
        gap: var(--s-1) var(--s-5);
        margin-top: var(--s-2);
    }

    .link-row a {
        display: inline-block;
        padding-block: var(--s-1);
    }

    .link-row.next {
        margin-top: var(--s-4);
    }

    figcaption {
        margin-top: var(--s-3);
        font-size: var(--t-small-size);
        line-height: var(--t-small-lh);
        color: var(--ink-3);
    }

    .groups {
        display: grid;
        grid-template-columns: repeat(3, minmax(0, 1fr));
        gap: var(--s-5);
    }

    .groups ul {
        display: grid;
        gap: var(--s-1);
        margin-top: var(--s-2);
    }

    .groups a {
        display: inline-block;
        padding-block: 2px;
    }

    /* A list of links reads without an underline on each; it shows on hover. */
    .home :is(.groups, .link-row) a {
        text-decoration-color: transparent;
    }

    .home :is(.groups, .link-row) a:hover {
        text-decoration-color: currentColor;
    }

    @media (prefers-reduced-motion: reduce) {
        .btn {
            transition: none;
        }
    }

    @media (max-width: 1279px) {
        .band {
            grid-template-columns: var(--nav-w) minmax(0, var(--main-w));
            column-gap: var(--s-6);
            padding-inline: var(--page-pad);
        }
    }

    /* One column: each heading above its content. */
    @media (max-width: 1099px) {
        .band {
            grid-template-columns: minmax(0, var(--main-w));
        }

        .band > h2,
        .main,
        .band + .band::before {
            grid-column: 1;
        }

        .band > h2 {
            margin-bottom: var(--s-4);
        }
    }

    @media (max-width: 733px) {
        .intro {
            padding-top: var(--s-6);
        }

        h1 {
            font-size: 28px;
            line-height: 36px;
        }

        .band + .band {
            margin-top: var(--s-7);
        }

        .steps > li {
            padding-left: var(--s-5);
        }

        .desktop {
            margin-top: var(--s-6);
        }
        .groups {
            grid-template-columns: minmax(0, 1fr);
        }

        .groups > div + div {
            margin-top: var(--s-2);
        }
    }
</style>
