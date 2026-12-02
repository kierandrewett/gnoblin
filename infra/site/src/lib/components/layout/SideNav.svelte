<script lang="ts">
    // The docs navigation: the four sections of src/lib/nav.ts in the shared sidebar (SideTree), the same component
    // the reference uses.
    import { docsHref, NAV } from "#lib/nav.ts";
    import SideTree, { type TreeSection } from "./SideTree.svelte";

    let { current = null, sheet = false }: { current?: string | null; sheet?: boolean } = $props();

    const sections: TreeSection[] = NAV.map((section) => ({
        id: section.id,
        label: section.label,
        items: section.items.map((item) => ({ href: docsHref(item.slug), label: item.label })),
    }));
</script>

<SideTree {sections} current={current === null ? "" : docsHref(current)} scope="docs" label="Documentation" {sheet} />
