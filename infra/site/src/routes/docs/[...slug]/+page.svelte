<script lang="ts">
    // A docs page: the article (breadcrumbs, title, lede, content, previous and next, edit link) in the page grid's
    // article column, with the navigation and the sticky outline in the side columns. The outline (and its edit and
    // report links) moves into the article below 1280 px, and the navigation into the menu sheet below 1024 px.
    import { codeBlocks } from "#lib/actions/code-blocks.ts";
    import Details from "#lib/components/content/Details.svelte";
    import Breadcrumbs from "#lib/components/layout/Breadcrumbs.svelte";
    import EditLink from "#lib/components/layout/EditLink.svelte";
    import OnThisPage from "#lib/components/layout/OnThisPage.svelte";
    import Pager from "#lib/components/layout/Pager.svelte";
    import SideNav from "#lib/components/layout/SideNav.svelte";
    import "#lib/styles/prose.css";
    import type { PageProps } from "./$types";

    let { data }: PageProps = $props();
    const doc = $derived(data.page);
    // API reference titles (gnoblin.configure.input.mouse) are set in monospace.
    const ident = $derived(/^[\w-]+(\.[\w-]+)+$/.test(doc.title));
    // Shown under each search result.
    const trail = $derived(doc.trail.map((t) => t.label).join(" › "));

    // A page deep in a long sidebar: scroll the sidebar so the current page is in view. It keeps its own scroll
    // position while the reader moves between pages.
    let navBox = $state<HTMLElement>();
    $effect(() => {
        void doc.slug;
        const link = navBox?.querySelector<HTMLElement>('[aria-current="page"]');
        if (!navBox || !link) return;
        const box = navBox.getBoundingClientRect();
        const at = link.getBoundingClientRect();
        if (at.top < box.top || at.bottom > box.bottom) navBox.scrollTop += at.top - box.top - box.height / 3;
    });
</script>

<svelte:head>
    <title>{doc.slug === "" ? "Gnoblin documentation" : `${doc.title} · Gnoblin`}</title>
    <meta name="description" content={doc.lede.replace(/<[^>]+>/g, "").slice(0, 200)} />
</svelte:head>

<div class="docs">
    <div class="nav-col">
        <div class="nav-sticky" bind:this={navBox}><SideNav current={doc.slug} /></div>
    </div>
    <article class="article" data-pagefind-body data-pagefind-meta="trail:{trail}">
        <div data-pagefind-ignore><Breadcrumbs trail={doc.trail} title={doc.title} /></div>
        <div class="prose" use:codeBlocks={doc.body}>
            <h1 class:ident data-pagefind-meta="title">{doc.title}</h1>
            {#if doc.lede}<p class="lede">{@html doc.lede}</p>{/if}
            {#if doc.headings.length}
                <div class="m-toc" data-pagefind-ignore>
                    <Details summary="On this page">
                        <ul role="list">
                            {#each doc.headings as h (h.id)}
                                <li class:sub={h.depth === 3}><a href="#{h.id}">{h.text}</a></li>
                            {/each}
                        </ul>
                    </Details>
                </div>
            {/if}
            {@html doc.body}
        </div>
        <footer class="foot" data-pagefind-ignore>
            <Pager prev={doc.prev} next={doc.next} />
            <div class="m-acts"><EditLink file={doc.file} /></div>
        </footer>
    </article>
    <div class="toc-col" data-pagefind-ignore>
        <OnThisPage headings={doc.headings} file={doc.file} />
    </div>
</div>

<style>
    /* The page grid (tokens.css), the same as the reference and the header: nothing moves between the two areas. */
    .docs {
        display: grid;
        grid-template-columns: var(--nav-w) minmax(0, var(--main-w)) var(--toc-w);
        column-gap: var(--col-gap);
        justify-content: center;
        align-items: start;
        /* The page's side margin when the grid is as wide as the window; it also holds the sidebar's 4 px focus-ring
           margin. */
        padding-inline: var(--page-pad);
    }

    /* Both side columns stretch to the article's height so their sticky children have room to stick. They start
       32 px under the header, the same as their sticky top, so nothing moves when the reader starts to scroll. */
    .nav-col,
    .toc-col {
        align-self: stretch;
        padding-top: var(--s-6);
    }

    .nav-col {
        width: var(--nav-w);
    }

    .toc-col {
        width: var(--toc-w);
    }

    /* The 4 px of side padding (undone by the margin) keep the focus ring of the links inside the scroller; the
       reserved gutter and the end padding keep its scrollbar off the chevrons and the longest labels. */
    .nav-sticky {
        position: sticky;
        top: calc(var(--topbar-h) + var(--s-6));
        max-height: calc(100vh - var(--topbar-h) - var(--s-6));
        margin-inline: -4px;
        padding-inline: 4px var(--s-4);
        overflow-y: auto;
        overscroll-behavior: contain;
        scrollbar-gutter: stable;
        scrollbar-width: thin;
    }

    /* The article fills the page grid's article column, the same width as on the reference. Running text keeps to the
       reading measure; code, tables, cards and pictures use the whole column. It starts 32 px under the header, level
       with the side columns. */
    .article {
        padding: var(--s-6) 0 var(--s-8);
        min-width: 0;
    }

    /* Previous and next under a rule, then (where the outline is not beside the article) the edit and report links. */
    .foot {
        margin-top: var(--s-8);
        padding-top: var(--s-5);
        border-top: 1px solid var(--line);
    }

    .m-acts {
        display: none;
    }

    .article :global(.prose > :is(p, ul, ol, h1, h2, h3, h4, blockquote, dl, .lede)) {
        max-width: var(--measure);
    }

    .m-toc {
        display: none;
        margin: 0 0 var(--s-5);
    }

    .m-toc ul {
        padding: 0 0 0 2px;
    }

    .m-toc li {
        margin: 0;
    }

    .m-toc li + li {
        margin-top: 6px;
    }

    .m-toc li.sub {
        padding-left: var(--s-4);
    }

    @media (max-width: 1279px) {
        .docs {
            grid-template-columns: var(--nav-w) minmax(0, var(--main-w));
            justify-content: center;
            column-gap: var(--s-6);
            padding: 0 var(--page-pad);
        }

        .nav-col {
            justify-self: stretch;
        }

        .toc-col {
            display: none;
        }

        .m-toc,
        .m-acts {
            display: block;
        }
    }

    @media (max-width: 1023px) {
        .docs {
            grid-template-columns: minmax(0, var(--main-w));
        }

        .nav-col {
            display: none;
        }
    }

    @media (max-width: 733px) {
        .article {
            padding: var(--s-5) 0 var(--s-6);
        }
    }
</style>
