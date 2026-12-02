<script lang="ts">
    // A hand-written page of the reference, rendered from infra/site/reference-src/<name>.md.
    import "#lib/styles/prose.css";
    import { codeBlocks } from "#lib/actions/code-blocks.ts";
    import type { PageProps } from "./$types";

    let { data }: PageProps = $props();
    const p = $derived(data.page);
</script>

<svelte:head>
    <title>{p.title} · API reference · Gnoblin</title>
</svelte:head>

<div class="prose" use:codeBlocks={p.body} data-pagefind-body data-pagefind-meta="trail:API reference">
    <h1 data-pagefind-meta="title">{p.title}</h1>
    {#if p.lede}<p class="lede">{@html p.lede}</p>{/if}
    {@html p.body}
</div>
