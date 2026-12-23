<script lang="ts">
    // The events of a class: the generated `on_<event>` method as declared, and what happened.
    import type { EventRow } from "#lib/reference/model.ts";

    let { rows }: { rows: EventRow[] } = $props();
</script>

<table class="tbl ref-tbl ref-rows" aria-label="Events">
    <thead>
        <tr>
            <th scope="col" class="c-decl">Declaration</th>
            <th scope="col">Description</th>
        </tr>
    </thead>
    <tbody>
        {#each rows as row (row.id)}
            <tr id={row.id}>
                <th scope="row">{@html row.declHtml}</th>
                <td data-label="Description">
                    {@html row.descHtml}
                    {#if row.moreHtml}<div class="more">{@html row.moreHtml}</div>{/if}
                </td>
            </tr>
        {/each}
    </tbody>
</table>
