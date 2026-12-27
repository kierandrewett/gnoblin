// The documentation sidebar: flat sections, no nesting. Order is the order shown, and the previous and next links of each
// page follow it, so it follows the reader: install, the first session, the settings by task, help, and last the pages for
// plugin authors. A label equals the page's h1 (the build checks it).
// `slug` is the page's path under docs/ without `.md`. Every page in docs/ must appear here or in UNLISTED, otherwise the build fails
// (see src/lib/server/docs.ts).

export interface NavItem {
    label: string;
    slug: string;
}

export interface NavSection {
    id: "install" | "start" | "windows" | "devices" | "session" | "recipes" | "help" | "develop" | "services";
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
        label: "Get started",
        items: [
            { label: "Your first session", slug: "first-session" },
            { label: "Configuration files", slug: "guides/configuration-files" },
            { label: "Plugins", slug: "plugins" },
            { label: "Start Gnoblin", slug: "starting-gnoblin" },
        ],
    },
    {
        id: "windows",
        label: "Windows and keys",
        items: [
            { label: "Shortcuts", slug: "guides/shortcuts" },
            { label: "Shortcuts in a plugin", slug: "guides/shortcuts-in-plugins" },
            { label: "Workspaces", slug: "guides/workspaces" },
            { label: "Window management", slug: "guides/window-management" },
            { label: "Safe areas", slug: "guides/safe-areas" },
            { label: "Window menu", slug: "guides/window-menu" },
            { label: "Window switcher and overview", slug: "guides/window-switcher" },
            { label: "X11 apps", slug: "guides/x11-apps" },
        ],
    },
    {
        id: "devices",
        label: "Screens and input",
        items: [
            { label: "Monitors", slug: "guides/monitors" },
            { label: "Monitors in plugins", slug: "guides/monitors-in-plugins" },
            { label: "Input devices", slug: "guides/input-devices" },
            { label: "Touchpad gestures", slug: "guides/touchpad-gestures" },
            { label: "Input devices in a plugin", slug: "guides/input-in-plugins" },
            { label: "Touchpad gestures in a plugin", slug: "guides/gestures-in-plugins" },
            { label: "Text fields in plugins", slug: "guides/text-fields-in-plugins" },
            { label: "Appearance", slug: "guides/appearance" },
        ],
    },
    {
        id: "session",
        label: "Session",
        items: [
            { label: "Autostart", slug: "guides/autostart" },
            { label: "Lock screen", slug: "guides/lock-screen" },
            { label: "Dialogs", slug: "guides/dialogs" },
            { label: "Replace the dialogs with your own program", slug: "guides/dialog-programs" },
            { label: "Desktop services", slug: "guides/desktop-services" },
        ],
    },
    {
        id: "recipes",
        label: "Recipes",
        items: [
            { label: "Build a small desktop", slug: "recipes/small-desktop" },
            { label: "Complete starter config", slug: "recipes/complete-starter-config" },
        ],
    },
    {
        id: "help",
        label: "Help",
        items: [
            { label: "Troubleshooting", slug: "troubleshooting" },
            { label: "Logging", slug: "guides/logging" },
            { label: "gnoblinctl", slug: "gnoblinctl" },
        ],
    },
    {
        id: "develop",
        label: "Write plugins",
        items: [
            { label: "Write a plugin", slug: "write-a-plugin" },
            {
                label: "Write a plugin in Python, JavaScript or TypeScript",
                slug: "write-a-plugin-in-python-or-javascript",
            },
            { label: "Window rules", slug: "guides/window-rules" },
            { label: "Window effects", slug: "guides/window-effects" },
            { label: "Mesh and perspective", slug: "guides/mesh-and-perspective" },
            { label: "Shaders and programs", slug: "guides/shaders-and-programs" },
            { label: "Blur and layer rules", slug: "guides/blur-and-layer-rules" },
            { label: "Animations", slug: "guides/animations" },
            { label: "Named workspaces", slug: "recipes/named-workspaces" },
            { label: "Dim unfocused windows", slug: "recipes/dim-unfocused-windows" },
            { label: "Dwindle like Hyprland", slug: "recipes/dwindle-like-hyprland" },
            { label: "Draw your own window frames", slug: "recipes/window-frame" },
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
];

/** Pages that exist in docs/ on purpose without a sidebar entry. They are built and linked from other pages. */
export const UNLISTED: string[] = [
    // The start page and the recipes overview are reached from links in other pages.
    "",
    "recipes",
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
