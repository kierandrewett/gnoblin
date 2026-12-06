<script lang="ts">
    // Home: a centred hero (mark, headline, supporting line, buttons, screenshot), three plain points, then a
    // left-aligned 720 px document column that follows the reader: start, set up, get help, write plugins. Links in the
    // accent colour.
    import Screenshot from "#lib/components/content/Screenshot.svelte";
    import Mark from "#lib/components/ui/Mark.svelte";
    import { docsHref } from "#lib/nav.ts";
    import { BINGUX_REPO, PROJECT_LINKS, REPO } from "#lib/site.ts";

    const GUIDES = [
        {
            title: "Configuration files",
            href: docsHref("guides/configuration-files"),
            text: "Write config.kdl, split it into files, and see when each change applies.",
        },
        {
            title: "Plugins",
            href: docsHref("plugins"),
            text: "The bundled plugins, how to turn one off and how to add your own.",
        },
        { title: "Shortcuts", href: docsHref("guides/shortcuts"), text: "Bind any command to a key." },
        {
            title: "Build a small desktop",
            href: docsHref("recipes/small-desktop"),
            text: "Start a bar, a wallpaper and notifications with the session.",
        },
        {
            title: "Monitors",
            href: docsHref("guides/monitors"),
            text: "Mode, scale and position of the screens you connect.",
        },
        {
            title: "Input devices",
            href: docsHref("guides/input-devices"),
            text: "Keyboards, layouts, mice, touchpads and gestures.",
        },
    ];
</script>

<svelte:head>
    <title>Gnoblin</title>
    <meta
        name="description"
        content="Gnoblin is a Wayland compositor and session for Linux, where plugins make the desktop. Set it up in one file."
    />
</svelte:head>

<div class="doc">
    <section class="hero">
        <div class="mark"><Mark height={48} /></div>
        <h1>Gnoblin is a Wayland compositor and session for Linux, where plugins make the desktop.</h1>
        <p class="lede">
            The bundled plugins give you workspaces, titlebars and a launcher. Add a bar from tools such as Waybar, use
            <a href={BINGUX_REPO}>Bingux</a> for a complete desktop, or write plugins of your own.
        </p>
        <p class="cta">
            <a class="btn primary" href={docsHref("installation")}>Install</a>
            <a class="btn secondary" href={docsHref("")}>Docs</a>
        </p>
        <div class="hero-shot">
            <Screenshot
                name="gnoblin-bingux-desktop"
                scheme
                caption="Gnoblin with the Bingux desktop."
                alt="A Gnoblin session running the Bingux desktop, with Files, Settings and a terminal open"
            />
        </div>
    </section>

    <ul class="points" aria-label="What Gnoblin does">
        <li>
            <p class="t">Runs your windows and your session</p>
            <p>Windows, workspaces, login, portals, the keyring and the lock screen.</p>
        </li>
        <li>
            <p class="t">Handles input and screens</p>
            <p>Keyboards, mice, touchpads, tablets and pens, plus the screens you connect.</p>
        </li>
        <li>
            <p class="t">One settings file, and plugins in Rust</p>
            <p>
                Settings live in <code class="inline">~/.config/gnoblin/config.kdl</code> and apply when you save it. Every
                part of the desktop is a plugin, and a plugin of your own is a Rust library.
            </p>
        </li>
    </ul>

    <h2>Start here</h2>
    <ul>
        <li><a href={docsHref("installation")}>Install Gnoblin</a>: from the package repository for your system.</li>
        <li><a href={docsHref("first-session")}>Your first session</a>: what you get and the keys to know.</li>
        <li><a href={docsHref("troubleshooting")}>Troubleshooting</a>: start from the symptom.</li>
        <li><a href={docsHref("gnoblinctl")}>gnoblinctl</a>: control a running session from a terminal.</li>
    </ul>

    <h2>Set up your desktop</h2>
    <div class="pairs">
        {#each GUIDES as item (item.href)}
            <div class="card">
                <h3><a href={item.href}>{item.title}</a></h3>
                <p>{item.text}</p>
            </div>
        {/each}
    </div>

    <h2>Write plugins</h2>
    <ul>
        <li><a href={docsHref("write-a-plugin")}>Write a plugin</a>: build one in Rust and run it.</li>
        <li><a href="/reference">API reference</a>: every class, property, method and event.</li>
    </ul>

    <h2>Useful links</h2>
    <ul>
        <li><a href={PROJECT_LINKS[0]!.href}>Source code</a></li>
        {#each PROJECT_LINKS.slice(1) as link (link.label)}<li><a href={link.href}>{link.label}</a></li>{/each}
        <li><a href={`${REPO}/blob/main/CONTRIBUTING.md`}>Contribute</a></li>
        <li><a href={BINGUX_REPO}>Bingux</a></li>
    </ul>
</div>

<style>
    .doc {
        width: min(720px, 100% - 40px);
        margin: 0 auto;
        padding-top: var(--s-8);
        font-size: 16px;
        line-height: 1.6;
        color: var(--ink);
    }

    .doc a {
        color: var(--accent);
        font-weight: 600;
    }

    .doc a:hover {
        text-decoration: underline;
        text-underline-offset: 3px;
    }

    .hero {
        text-align: center;
    }

    .mark {
        display: flex;
        justify-content: center;
        margin-bottom: var(--s-4);
    }

    .lede {
        max-width: 560px;
        margin: var(--s-4) auto 0;
        font-size: var(--t-lead-size);
        line-height: var(--t-lead-lh);
        color: var(--ink-2);
        text-wrap: pretty;
    }

    .points {
        list-style: none;
        display: grid;
        grid-template-columns: repeat(3, minmax(0, 1fr));
        gap: var(--s-5);
        margin: var(--s-8) 0 0;
        padding: 0;
    }

    .points p {
        margin: var(--s-1) 0 0;
        font-size: 15px;
        line-height: 23px;
        color: var(--ink-2);
        text-wrap: pretty;
    }

    .points p.t {
        margin: 0;
        font-size: 16px;
        line-height: 24px;
        font-weight: 600;
        color: var(--ink);
    }

    .points :global(code.inline) {
        white-space: normal;
        overflow-wrap: anywhere;
    }

    h1 {
        max-width: 640px;
        margin: 0 auto;
        font-size: var(--t-h1-size);
        line-height: var(--t-h1-lh);
        font-weight: 700;
        text-wrap: balance;
    }

    .hero-shot {
        margin: var(--s-8) 0 0;
        text-align: center;
    }

    p {
        margin: 0 0 var(--s-4);
    }

    h2 {
        font-size: 1.25rem;
        line-height: 1.25;
        font-weight: 600;
        margin: var(--s-8) 0 var(--s-4);
    }

    h3 {
        font-size: 1.05rem;
        font-weight: 600;
        margin: 0 0 var(--s-2);
    }

    ul {
        margin: 0 0 var(--s-4) 22px;
        display: flex;
        flex-direction: column;
        gap: 2px;
    }

    .cta {
        display: flex;
        flex-wrap: wrap;
        justify-content: center;
        gap: var(--s-3);
        margin: var(--s-6) 0 0;
    }

    .doc a.btn {
        display: inline-flex;
        align-items: center;
        height: 44px;
        padding: 0 var(--s-5);
        border-radius: var(--r-pill);
        border: 1px solid var(--accent);
        font-weight: 600;
        text-decoration: none;
        transition:
            background-color var(--dur-1) var(--ease),
            border-color var(--dur-1) var(--ease);
    }

    .doc a.btn.primary {
        background: var(--accent);
        color: var(--on-accent);
    }

    .doc a.btn.primary:hover {
        background: var(--accent-strong);
        border-color: var(--accent-strong);
        text-decoration: none;
    }

    .doc a.btn.secondary {
        color: var(--accent);
    }

    .doc a.btn.secondary:hover {
        background: var(--accent-soft);
        text-decoration: none;
    }

    .pairs {
        display: grid;
        grid-template-columns: 1fr 1fr;
        gap: var(--s-4);
    }

    .card {
        position: relative;
        padding: var(--s-4);
        border: 1px solid var(--line);
        border-radius: var(--r-md);
        background: var(--surface);
        transition:
            transform 140ms var(--ease),
            border-color 140ms var(--ease),
            box-shadow 140ms var(--ease);
    }

    .card:hover,
    .card:focus-within {
        transform: translateY(-2px);
        border-color: var(--accent);
        box-shadow: 0 8px 24px -8px rgba(var(--shadow-rgb), 0.25);
    }

    .card h3 a::after {
        content: "";
        position: absolute;
        inset: 0;
        border-radius: var(--r-md);
    }

    .card p {
        margin: 0;
        color: var(--ink-2);
    }

    @media (prefers-reduced-motion: reduce) {
        .card,
        .doc a.btn {
            transition: none;
        }

        .card:hover,
        .card:focus-within {
            transform: none;
        }
    }

    @media (max-width: 733px) {
        .doc {
            width: min(720px, 100% - 44px);
            padding-top: var(--s-6);
        }

        .mark :global(svg) {
            width: auto;
            height: 40px;
        }

        .hero-shot {
            margin-top: var(--s-7);
        }

        .points {
            grid-template-columns: 1fr;
            margin-top: var(--s-7);
        }

        .pairs {
            grid-template-columns: 1fr;
        }
    }
</style>
