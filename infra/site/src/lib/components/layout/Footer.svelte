<script lang="ts">
    // The footer of every page, centred and quiet: the project links, then the licence and the date and commit of this
    // build. No rule above it: the page's own end (the docs pager, the home page's last section) separates it.
    import { BUILD, LICENCE, PROJECT_LINKS, REPO } from "#lib/site.ts";

    // The build's date in UTC, so the prerendered page and the browser write the same text.
    const builtOn = new Intl.DateTimeFormat("en-GB", { dateStyle: "medium", timeZone: "UTC" }).format(
        new Date(BUILD.time),
    );
</script>

<footer class="footer">
    <div class="inner">
        <nav aria-label="Project">
            <ul role="list">
                {#each PROJECT_LINKS as link (link.label)}<li><a href={link.href}>{link.label}</a></li>{/each}
                <li><a href="{REPO}/blob/main/CONTRIBUTING.md">Contribute</a></li>
                <li><a href="/credits">Credits</a></li>
            </ul>
        </nav>
        <p>
            Gnoblin is free software under <a href={LICENCE.href}>{LICENCE.label}</a>. Built
            <time datetime={BUILD.time}>{builtOn}</time> from <a href={BUILD.tree} translate="no">{BUILD.short}</a>.
        </p>
    </div>
</footer>

<style>
    .footer {
        padding: 0 var(--page-pad);
    }

    .inner {
        max-width: var(--page-max);
        margin: 0 auto;
        padding: var(--s-4) 0 var(--s-7);
        display: flex;
        flex-direction: column;
        align-items: center;
        gap: var(--s-2);
        text-align: center;
        font-size: var(--t-small-size);
        line-height: var(--t-small-lh);
        color: var(--ink-3);
    }

    ul {
        display: flex;
        flex-wrap: wrap;
        justify-content: center;
        gap: 0 var(--s-5);
    }

    ul a {
        display: inline-flex;
        align-items: center;
        min-height: 32px;
        color: var(--ink-2);
        font-weight: 500;
    }

    p a {
        color: var(--ink-2);
        text-decoration: underline;
        text-decoration-color: var(--line-strong);
        text-underline-offset: 3px;
    }

    a:hover {
        color: var(--accent);
    }

    p a:hover {
        text-decoration-color: currentColor;
    }

    @media (max-width: 733px), (pointer: coarse) {
        ul a {
            min-height: 44px;
        }
    }
</style>
