<script lang="ts">
    // The docs navigation from src/lib/nav.ts: four flat sections. The section of the current page is open; the reader
    // can open or close any section. The current page has aria-current="page".
    import { docsHref, NAV, NAV_ORDER } from "#lib/nav.ts";
    import Icon from "../ui/Icon.svelte";

    let { current = null, sheet = false }: { current?: string | null; sheet?: boolean } = $props();

    // The current section is open unless the reader closed it; the others are closed unless the reader opened them.
    // Derived, so the prerendered page already shows the right ones.
    const currentSection = $derived(NAV_ORDER.find((e) => e.slug === current)?.section.id ?? NAV[0]!.id);
    let opened = $state(new Set<string>());
    let closed = $state(new Set<string>());
    const isOpen = (id: string) => opened.has(id) || (id === currentSection && !closed.has(id));

    function toggle(id: string) {
        const show = !isOpen(id);
        opened = new Set(show ? [...opened, id] : [...opened].filter((k) => k !== id));
        closed = new Set(show ? [...closed].filter((k) => k !== id) : [...closed, id]);
    }
</script>

<nav class={["sidenav", sheet && "sheet"]} aria-label="Documentation">
    {#each NAV as section (section.id)}
        {@const expanded = isOpen(section.id)}
        <div class="sec">
            <button type="button" class="sec-h" aria-expanded={expanded} onclick={() => toggle(section.id)}>
                {section.label}
                <Icon name={expanded ? "chevron-down" : "chevron-right"} size={12} />
            </button>
            {#if expanded}
                <ul role="list">
                    {#each section.items as item (item.slug)}
                        <li>
                            <a
                                href={docsHref(item.slug)}
                                aria-current={item.slug === current ? "page" : undefined}
                                data-sveltekit-preload-data="hover">{item.label}</a
                            >
                        </li>
                    {/each}
                </ul>
            {/if}
        </div>
    {/each}
</nav>

<style>
    .sidenav {
        padding: 0 0 var(--s-8);
    }

    .sidenav.sheet {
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
        min-height: 32px;
        padding: 0;
        margin-bottom: 4px;
        font-size: 13px;
        font-weight: 600;
        color: var(--ink);
        text-align: left;
    }

    .sec-h :global(svg) {
        color: var(--ink-3);
    }

    /* No hover or current-page boxes: colour alone shows them. */
    a:hover,
    .sec-h:hover :global(svg) {
        color: var(--ink);
    }

    a {
        display: flex;
        align-items: center;
        width: 100%;
        min-height: 30px;
        padding: 5px 0;
        font-size: 14px;
        line-height: 20px;
        color: var(--ink-2);
        transition: color var(--dur-1) var(--ease);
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
