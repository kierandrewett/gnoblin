<script lang="ts">
    // Errors while browsing (an unknown page reached by a client-side link). The static 404.html is /404.
    import { page } from "$app/state";
    import NotFound from "#lib/components/layout/NotFound.svelte";
    import MoreLink from "#lib/components/ui/MoreLink.svelte";
    import { docsHref } from "#lib/nav.ts";
</script>

<svelte:head><title>{page.status === 404 ? "Page not found" : "Error"} · Gnoblin</title></svelte:head>

{#if page.status === 404}
    <NotFound />
{:else}
    <div class="wrap error">
        <h1>Something went wrong</h1>
        <p>{page.error?.message}</p>
        <p>Reload the page, or start again from the docs.</p>
        <MoreLink href={docsHref("")}>Docs</MoreLink>
    </div>
{/if}

<style>
    .error {
        display: flex;
        flex-direction: column;
        align-items: center;
        gap: var(--s-4);
        padding-top: var(--s-10);
        padding-bottom: var(--s-10);
        text-align: center;
    }

    h1 {
        font-size: var(--t-h1-size);
        line-height: var(--t-h1-lh);
        font-weight: 700;
        text-wrap: balance;
    }

    p {
        max-width: 640px;
        color: var(--ink-2);
    }

    @media (max-width: 733px) {
        .error {
            padding-top: var(--s-8);
            padding-bottom: var(--s-8);
        }
    }
</style>
