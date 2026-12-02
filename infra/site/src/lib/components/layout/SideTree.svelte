<script lang="ts" module>
    /** A link of the tree. */
    export interface TreeLink {
        href: string;
        label: string;
    }
    /** A section of the tree: a heading that opens and closes its links. */
    export interface TreeSection {
        id: string;
        label: string;
        items: TreeLink[];
    }
</script>

<script lang="ts">
    // The sidebar of the docs: sections of links. A section the reader opens stays open on every page and the next
    // visit (src/lib/state.svelte.ts keeps the ids, under `scope`); the one that holds the current page is always
    // opened. Sections slide open and shut and the chevron turns, unless the reader asks for reduced motion. The
    // current page has aria-current="page".
    import { onMount, untrack } from "svelte";
    import { cubicOut } from "svelte/easing";
    import { slide } from "svelte/transition";
    import { navOpen, restoreNavOpen, setNavOpen } from "#lib/state.svelte.ts";
    import Icon from "../ui/Icon.svelte";

    let {
        sections,
        current,
        scope,
        label,
        sheet = false,
    }: { sections: TreeSection[]; current: string; scope: string; label: string; sheet?: boolean } = $props();

    const key = (id: string) => `${scope}:${id}`;

    // The section ids that hold the current page.
    const here = $derived(sections.filter((s) => s.items.some((l) => l.href === current)).map((s) => s.id));

    // Before the stored ids are read (the prerendered page), only what holds the current page is open.
    const isOpen = (id: string) => navOpen.ids.includes(key(id)) || (!navOpen.restored && here.includes(id));

    // Reaching a page opens what holds it, and it stays open when the reader moves on.
    $effect(() => {
        const ids = here;
        untrack(() => {
            restoreNavOpen();
            for (const id of ids) if (!navOpen.ids.includes(key(id))) setNavOpen(key(id), true);
        });
    });

    // What is restored from storage opens without sliding; after that, opening and closing slide.
    let animate = $state(false);
    onMount(() => {
        const reduce = matchMedia("(prefers-reduced-motion: reduce)");
        requestAnimationFrame(() => (animate = !reduce.matches));
    });
    const motion = $derived({ duration: animate ? 220 : 0, easing: cubicOut });

    function toggle(id: string) {
        setNavOpen(key(id), !isOpen(id));
    }
</script>

{#snippet link(l: TreeLink)}
    <li>
        <a href={l.href} aria-current={l.href === current ? "page" : undefined} data-sveltekit-preload-data="hover"
            >{l.label}</a
        >
    </li>
{/snippet}

<nav class={["tree", sheet && "sheet"]} aria-label={label}>
    {#each sections as section (section.id)}
        {@const open = isOpen(section.id)}
        <div class="sec">
            <button type="button" class="sec-h" aria-expanded={open} onclick={() => toggle(section.id)}>
                {section.label}
                <span class="chev" class:open><Icon name="chevron-right" size={12} /></span>
            </button>
            {#if open}
                <ul role="list" transition:slide={motion}>
                    {#each section.items as item (item.href)}{@render link(item)}{/each}
                </ul>
            {/if}
        </div>
    {/each}
</nav>

<style>
    .tree {
        padding: 0 0 var(--s-8);
    }

    .tree.sheet {
        padding: var(--s-1) var(--s-4) var(--s-6);
    }

    .sec {
        margin-bottom: var(--s-4);
    }

    .sec-h {
        display: flex;
        align-items: center;
        justify-content: space-between;
        width: 100%;
        padding: 0;
        text-align: left;
    }

    .sec-h {
        min-height: 32px;
        margin-bottom: 4px;
        font-size: 13px;
        font-weight: 600;
        color: var(--ink);
    }

    .chev {
        display: inline-flex;
        color: var(--ink-3);
        transition: transform var(--dur-1) var(--ease);
    }

    .chev.open {
        transform: rotate(90deg);
    }

    @media (prefers-reduced-motion: reduce) {
        .chev {
            transition: none;
        }
    }

    a {
        display: flex;
        align-items: center;
        gap: var(--s-2);
        width: 100%;
        min-height: 30px;
        padding: 5px 0;
        font-size: 14px;
        line-height: 20px;
        color: var(--ink-2);
        transition: color var(--dur-1) var(--ease);
    }

    /* No hover or current-page boxes: colour alone shows them. */
    a:hover,
    .sec-h:hover .chev {
        color: var(--ink);
    }

    a[aria-current="page"] {
        color: var(--accent);
        font-weight: 600;
    }

    .sheet a,
    .sheet .sec-h {
        min-height: 40px;
        font-size: 15px;
    }
</style>
