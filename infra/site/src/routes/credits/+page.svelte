<script lang="ts">
    // Credits and licences for what the site ships from other projects. Set as a docs article (prose.css), in the
    // reading measure.
    import { LICENCE, REPO } from "#lib/site.ts";
    import "#lib/styles/prose.css";
    import iconsCopying from "../../../static/icons.COPYING?raw";
</script>

<svelte:head>
    <title>Credits · Gnoblin</title>
    <meta name="description" content="Licences of the icons and marks used on the Gnoblin website." />
</svelte:head>

<div class="wrap credits">
    <div class="prose">
        <h1>Credits</h1>
        <p class="lede">
            The Gnoblin website and its documentation are part of <a href={REPO}>Gnoblin</a>, free software under
            <a href={LICENCE.href}>{LICENCE.label}</a>. It uses the following from other projects.
        </p>

        <h2>Interface icons</h2>
        <p>
            The icons come from the Bingux icon set, whose shapes are derived from
            <a href="https://phosphoricons.com">Phosphor Icons</a>. They are used under the MIT licence:
        </p>
        <!-- svelte-ignore a11y_no_noninteractive_tabindex -->
        <pre class="licence" tabindex="0">{iconsCopying.trim()}</pre>
        <p>The same text is at <a href="/icons.COPYING">/icons.COPYING</a>, next to the icons.</p>

        <h2>System and GitHub marks</h2>
        <p>
            The marks of Fedora, openSUSE, Debian, Arch Linux, Alpine Linux, NixOS and GitHub are drawn from
            <a href="https://simpleicons.org">Simple Icons</a>, released under
            <a href="https://creativecommons.org/publicdomain/zero/1.0/">CC0 1.0</a>. The logos themselves are
            trademarks of their owners. They are shown only to link to the install guide for each system and do not mean
            that the owners endorse Gnoblin.
        </p>

        <h2>Screenshots</h2>
        <p>
            The screenshots are real captures of Gnoblin running the Bingux desktop. Bingux is a separate project with
            its own licence.
        </p>

        <h2>Fonts</h2>
        <p>The site uses the fonts already on your device and downloads none.</p>
    </div>
</div>

<style>
    .credits {
        max-width: calc(var(--measure) + 2 * var(--page-pad));
        padding-top: var(--s-8);
        padding-bottom: var(--s-8);
    }

    .licence {
        margin: var(--s-5) 0;
        padding: var(--s-4) var(--s-5);
        border-radius: var(--r-md);
        background: var(--code-bg);
        box-shadow: inset 0 0 0 1px var(--code-line);
        color: var(--code-ink);
        font-family: var(--font-mono);
        font-size: var(--t-code-size);
        line-height: var(--t-code-lh);
        white-space: pre-wrap;
        overflow-wrap: anywhere;
    }

    @media (max-width: 733px) {
        .credits {
            padding-top: var(--s-5);
        }
    }
</style>
