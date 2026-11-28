import type { ParamMatcher } from "@sveltejs/kit";

/** The hand-written pages of the reference (infra/site/reference-src): /reference/concepts, /dbus and /wayland-protocols. */
export const match: ParamMatcher = (param) => ["concepts", "dbus", "wayland-protocols"].includes(param);
