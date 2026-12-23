<script lang="ts">
    // The edit and report links at the end of a docs page, for widths where the outline (which has the same links) is
    // not beside the article.
    import { REPO } from "#lib/site.ts";
    import Icon from "../ui/Icon.svelte";

    let { file }: { file: string } = $props();
</script>

<ul class="acts" role="list">
    <li><a href="{REPO}/edit/main/docs/{file}"><Icon name="edit" size={15} />Edit this page</a></li>
    <li><a href="{REPO}/issues/new"><Icon name="arrow-out" size={15} />Report a problem</a></li>
</ul>

<style>
    .acts {
        display: flex;
        flex-wrap: wrap;
        gap: var(--s-2) var(--s-5);
        margin-top: var(--s-6);
    }

    a {
        display: inline-flex;
        align-items: center;
        gap: 6px;
        min-height: 32px;
        font-size: var(--t-small-size);
        color: var(--ink-3);
        transition: color var(--dur-1) var(--ease);
    }

    a:hover {
        color: var(--accent);
    }

    @media (max-width: 733px), (pointer: coarse) {
        a {
            min-height: 44px;
        }
    }
</style>
