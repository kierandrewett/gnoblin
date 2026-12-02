<script lang="ts">
    // The import line of a class or a package, in the same code box as the docs' code blocks (content.css `.code`):
    // a header with the language and Copy, and the line highlighted. Every language is in the page and reference.css
    // shows the reader's one; Copy copies the shown one.
    import { copyText, LANGUAGES, type LanguageId } from "#lib/state.svelte.ts";
    import Icon from "../ui/Icon.svelte";

    let { text, code }: { text: Record<LanguageId, string>; code: Record<LanguageId, string> } = $props();
    let done = $state(false);
    let timer: ReturnType<typeof setTimeout> | undefined;

    async function copy() {
        const lang = document.documentElement.dataset.lang as LanguageId | undefined;
        if (!(await copyText(text[lang && lang in text ? lang : "typescript"]))) return;
        done = true;
        clearTimeout(timer);
        timer = setTimeout(() => (done = false), 2000);
    }
</script>

<div class="code ref-import">
    <div class="code-head">
        {#each LANGUAGES as lang (lang.id)}<span class="lang" data-only={lang.id}>{lang.label}</span>{/each}
        <button type="button" class={["copy", done && "done"]} onclick={copy} aria-label="Copy the import line">
            <Icon name={done ? "check" : "copy"} size={15} /><span>{done ? "Copied" : "Copy"}</span>
        </button>
    </div>
    {#each Object.entries(code) as [lang, html] (lang)}<pre data-only={lang} translate="no"><code
                ><span class="line">{@html html}</span></code
            ></pre>{/each}
</div>
