// Small helpers for the HTML the reference pages hold.
import type { Spelled } from "./types.ts";

export function esc(text: string): string {
    return text.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;").replace(/"/g, "&quot;");
}

/** A name, a keyword or a type as the Rust SDK spells it, escaped. */
export function spelled(value: Spelled): string {
    return esc(value.rust);
}
