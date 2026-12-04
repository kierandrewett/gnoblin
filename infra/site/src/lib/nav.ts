// The documentation sidebar: five flat sections, no nesting. Order is the order shown. A label equals the page's h1 (the build checks it).
// `slug` is the page's path under docs/ without `.md`. Every page in docs/ must appear here or in UNLISTED, otherwise the build fails
// (see src/lib/server/docs.ts).

export interface NavItem {
    label: string;
    slug: string;
}

export interface NavSection {
    id: "install" | "start" | "guides" | "services" | "recipes";
    label: string;
    items: NavItem[];
}

export const NAV: NavSection[] = [
    {
        id: "install",
        label: "Install",
        items: [
            { label: "Install Gnoblin", slug: "installation" },
            { label: "Fedora", slug: "install-fedora" },
            { label: "Arch Linux", slug: "install-arch" },
            { label: "Debian", slug: "install-debian" },
            { label: "openSUSE", slug: "install-opensuse" },
            { label: "Alpine", slug: "install-alpine" },
            { label: "Build from source", slug: "install-source" },
            { label: "Package repositories", slug: "package-repositories" },
            { label: "Optional packages", slug: "optional-packages" },
        ],
    },
    {
        id: "start",
        label: "Start",
        items: [
            { label: "Start Gnoblin", slug: "starting-gnoblin" },
            { label: "Plugins", slug: "plugins" },
            { label: "Write a plugin", slug: "write-a-plugin" },
            { label: "Troubleshooting", slug: "troubleshooting" },
        ],
    },
    {
        id: "guides",
        label: "Guides",
        items: [
            { label: "Configuration files", slug: "guides/configuration-files" },
            { label: "Shortcuts", slug: "guides/shortcuts" },
            { label: "Window rules", slug: "guides/window-rules" },
            { label: "Window management", slug: "guides/window-management" },
            { label: "X11 apps", slug: "guides/x11-apps" },
            { label: "Window effects", slug: "guides/window-effects" },
            { label: "Animations", slug: "guides/animations" },
            { label: "Appearance", slug: "guides/appearance" },
            { label: "Monitors", slug: "guides/monitors" },
            { label: "Input devices", slug: "guides/input-devices" },
            { label: "Workspaces", slug: "guides/workspaces" },
            { label: "Autostart", slug: "guides/autostart" },
            { label: "Dialogs", slug: "guides/dialogs" },
            { label: "Window menu", slug: "guides/window-menu" },
            { label: "Lock screen", slug: "guides/lock-screen" },
            { label: "Desktop services", slug: "guides/desktop-services" },
            { label: "Logging", slug: "guides/logging" },
            { label: "XR", slug: "guides/xr" },
        ],
    },
    {
        id: "services",
        label: "Services",
        items: [
            { label: "Services library", slug: "services/overview" },
            { label: "Battery", slug: "services/battery" },
            { label: "Audio", slug: "services/audio" },
            { label: "Privacy indicator", slug: "services/privacy" },
            { label: "Media players", slug: "services/media-players" },
            { label: "Notifications", slug: "services/notifications" },
        ],
    },
    {
        id: "recipes",
        label: "Recipes",
        items: [
            { label: "Complete starter config", slug: "recipes/complete-starter-config" },
            { label: "Dim unfocused windows", slug: "recipes/dim-unfocused-windows" },
            { label: "Dwindle like Hyprland", slug: "recipes/dwindle-like-hyprland" },
            { label: "Named workspaces", slug: "recipes/named-workspaces" },
            { label: "Build a small desktop", slug: "recipes/small-desktop" },
            { label: "Fill a window frame with your own parts", slug: "recipes/window-frame" },
        ],
    },
];

/** Pages that exist in docs/ on purpose without a sidebar entry. They are built and linked from other pages. */
export const UNLISTED: string[] = [
    // The welcome page, the recipes overview and gnoblinctl are reached from links in other pages.
    "",
    "recipes",
    "gnoblinctl",
];

/** The URL of a docs page. */
export function docsHref(slug: string): string {
    return slug === "" ? "/docs" : `/docs/${slug}`;
}

export interface NavEntry {
    label: string;
    slug: string;
    section: NavSection;
    /** Breadcrumbs above the title: the section. */
    trail: { label: string; slug?: string }[];
}

/** Every page in sidebar order, the order the previous and next links follow. */
export const NAV_ORDER: NavEntry[] = NAV.flatMap((section) =>
    section.items.map((item) => ({ label: item.label, slug: item.slug, section, trail: [{ label: section.label }] })),
);
