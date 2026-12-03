<script lang="ts">
    // The import line of a class or a package, in the same code box as the docs' code blocks (content.css `.code`):
    // a header with the language and Copy, and the line highlighted.
    import { copyText } from "#lib/state.svelte.ts";
    import Icon from "../ui/Icon.svelte";

    let { text, code }: { text: string; code: string } = $props();
    let done = $state(false);
    let timer: ReturnType<typeof setTimeout> | undefined;

    async function copy() {
        if (!(await copyText(text))) return;
        done = true;
        clearTimeout(timer);
        timer = setTimeout(() => (done = false), 2000);
    }
</script>

<div class="code ref-import">
    <div class="code-head">
        <span class="lang">Rust</span>
        <button type="button" class={["copy", done && "done"]} onclick={copy} aria-label="Copy the import line">
            <Icon name={done ? "check" : "copy"} size={15} /><span>{done ? "Copied" : "Copy"}</span>
        </button>
    </div>
    <pre translate="no"><code><span class="line">{@html code}</span></code></pre>
</div>
