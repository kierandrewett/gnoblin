<script lang="ts">
    import "#lib/styles/tokens.css";
    import "#lib/styles/base.css";
    import "#lib/styles/content.css";
    import type { Snippet } from "svelte";
    import { onNavigate } from "$app/navigation";
    import { page } from "$app/state";
    import { FAVICON_URL } from "#lib/brand/index.ts";
    import Footer from "#lib/components/layout/Footer.svelte";
    import ReferenceTree from "#lib/components/reference/ReferenceTree.svelte";
    import TopBar from "#lib/components/layout/TopBar.svelte";
    import SearchDialog from "#lib/components/search/SearchDialog.svelte";
    import type { DocsPage } from "#lib/docs.ts";
    import type { SiteArea } from "#lib/site.ts";
    import { announcer } from "#lib/state.svelte.ts";

    let { children }: { children: Snippet } = $props();

    // The home page and the docs pages share the header bar and the centred one-line footer.
    const route = $derived(page.route.id ?? "");
    const docsPage = $derived<DocsPage | undefined>(route.startsWith("/docs") ? page.data.page : undefined);
    const isReference = $derived(route.startsWith("/reference"));
    const area = $derived.by((): SiteArea | null => {
        if (isReference) return "reference";
        return docsPage ? "docs" : null;
    });

    // Moving between pages cross-fades the article (the header and the sidebars hold still, base.css names them), with
    // the View Transitions API where the browser has it and the reader has not asked for reduced motion.
    onNavigate((navigation) => {
        if (!document.startViewTransition || matchMedia("(prefers-reduced-motion: reduce)").matches) return;
        if (navigation.from?.url.pathname === navigation.to?.url.pathname) return;
        return new Promise((resolve) => {
            document.startViewTransition(async () => {
                resolve();
                await navigation.complete;
            });
        });
    });
</script>

<svelte:head>
    <link rel="icon" type="image/svg+xml" href={FAVICON_URL} />
</svelte:head>

<a class="skip-link" href="#main">Skip to content</a>
{#snippet referenceMenu()}
    <ReferenceTree nav={page.data.nav} current={page.url.pathname} sheet />
{/snippet}
<TopBar {area} docsSlug={docsPage ? docsPage.slug : null} menu={isReference ? referenceMenu : undefined} />
<main id="main" tabindex="-1">
    {@render children()}
</main>
<Footer variant={route === "/" || docsPage || isReference ? "home" : "site"} />
<SearchDialog />
<div class="visually-hidden" aria-live="polite">{announcer.message}</div>
