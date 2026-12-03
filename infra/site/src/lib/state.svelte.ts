// Client state shared across the page: the search dialog and the polite live region for copy confirmations.

export const search = $state({ open: false });

export const announcer = $state({ message: "" });

const NAV_OPEN_KEY = "gnoblin-nav-open";

/** The sidebar sections the reader has open, as `docs:<section>` and `reference:<group>` ids. Kept in storage, so a
 *  section stays open across pages and visits, and shared, so the sidebar and the menu sheet agree. `restored` is false
 *  until the stored ids are read, which a prerendered page cannot do. */
export const navOpen = $state({ ids: [] as string[], restored: false });

/** Reads the stored open sections once, after the first paint. */
export function restoreNavOpen() {
    if (navOpen.restored) return;
    try {
        const stored: unknown = JSON.parse(localStorage.getItem(NAV_OPEN_KEY) ?? "[]");
        if (Array.isArray(stored)) {
            const extra = stored.filter((id): id is string => typeof id === "string" && !navOpen.ids.includes(id));
            navOpen.ids = [...navOpen.ids, ...extra];
        }
    } catch {
        // Storage is off or holds something else: start from the current section.
    }
    navOpen.restored = true;
}

/** Opens or closes a sidebar section and keeps the choice for the next page. */
export function setNavOpen(id: string, open: boolean) {
    const others = navOpen.ids.filter((known) => known !== id);
    navOpen.ids = open ? [...others, id] : others;
    try {
        localStorage.setItem(NAV_OPEN_KEY, JSON.stringify(navOpen.ids));
    } catch {
        // Storage is off: the choice lasts until the page is closed.
    }
}

/** Copies text and announces it in the live region (the layout renders `announcer.message`). */
export async function copyText(text: string): Promise<boolean> {
    try {
        await navigator.clipboard.writeText(text);
    } catch {
        // Clipboard API unavailable (for example over plain HTTP): fall back to a selected textarea.
        const area = document.createElement("textarea");
        area.value = text;
        area.setAttribute("readonly", "");
        area.style.position = "fixed";
        area.style.opacity = "0";
        document.body.append(area);
        area.select();
        const ok = document.execCommand("copy");
        area.remove();
        if (!ok) return false;
    }
    announcer.message = "";
    queueMicrotask(() => (announcer.message = "Copied to the clipboard"));
    return true;
}
