// Site-wide data: project links, the setup command, the systems with an install guide and the build information.
import { docsHref, NAV } from "./nav.ts";

export const REPO = "https://github.com/kierandrewett/gnoblin";
export const BINGUX_REPO = "https://github.com/kierandrewett/bingux";
export const SETUP_COMMAND = "curl -fsSL https://repo.gnoblin.org/setup.sh | sh";

export const LICENCE = { label: "GPL-2.0-or-later", href: `${REPO}/blob/main/COPYING` };

/** Source, Issues and Releases: in the footer of every page. */
export const PROJECT_LINKS = [
    { label: "Source", href: REPO, icon: "github" },
    { label: "Issues", href: `${REPO}/issues` },
    { label: "Releases", href: `${REPO}/releases` },
];

/** The header's areas: the docs (the sidebar's four sections) and the API reference. */
export type SiteArea = "docs" | "reference";

export const SITE_NAV: { label: string; href: string; area: SiteArea }[] = [
    { label: "Docs", href: docsHref(NAV[0]!.items[0]!.slug), area: "docs" },
    { label: "Reference", href: "/reference", area: "reference" },
];

export const BUILD = {
    sha: __BUILD_SHA__,
    short: __BUILD_SHA__.slice(0, 7),
    time: __BUILT_AT__,
    tree: `${REPO}/tree/${__BUILD_SHA__}`,
};
