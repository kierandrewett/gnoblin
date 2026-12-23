<script lang="ts">
    // The properties of a class: the declaration (the getter and the setters as the generated API has them), Flags and Description.
    import type { PropertyRow } from "#lib/reference/model.ts";

    let { rows, label }: { rows: PropertyRow[]; label: string } = $props();
</script>

<table class="tbl ref-tbl ref-rows" aria-label={label}>
    <thead>
        <tr>
            <th scope="col" class="c-decl">Declaration</th>
            <th scope="col" class="c-flags">Flags</th>
            <th scope="col">Description</th>
        </tr>
    </thead>
    <tbody>
        {#each rows as row (row.id)}
            <tr id={row.id}>
                <th scope="row">{@html row.declHtml}</th>
                <td class="flags" data-label="Flags">
                    {row.access}{#if row.animatable}<i>animatable</i>{/if}
                </td>
                <td data-label="Description">
                    {@html row.descHtml}
                    {#each row.facts as fact, i (i)}<span class="df">{@html fact}</span>{/each}
                    {#if row.moreHtml}<div class="more">{@html row.moreHtml}</div>{/if}
                </td>
            </tr>
        {/each}
    </tbody>
</table>
