# Choose a shell

Gnoblin looks after your windows. The bar, the dock, the launcher, the wallpaper and the notifications come from ordinary
programs that you run alongside it, and you have three ways to get them:

| If you want                                     | Use                                                |
| ----------------------------------------------- | -------------------------------------------------- |
| A finished desktop that works after one install | [Bingux](#bingux)                                  |
| Tools you already know, each configured its way | [Waybar, Fuzzel and Mako](#waybar-fuzzel-and-mako) |
| Your own bar or dock, drawn the way you like    | [Quickshell](#quickshell)                          |
| A program of your own                           | [Your own shell](#your-own-shell)                  |

With none of them, the session shows your windows on a black background. Open a terminal with a
[shortcut](/guides/shortcuts) to get started.

## Bingux

Bingux is a full desktop for Gnoblin, made as a separate project: a top bar, a dock, app search, notifications, media
controls and a sidebar for notes, a terminal and system information.

![Files open in a Bingux session with its dock visible](images/gnoblin-bingux-files.png)

1. Add the package repositories. When the script asks, press Space to tick Bingux, then press Enter:

    ```sh
    curl -fsSL https://repo.gnoblin.org/setup.sh | sh
    ```

    [Install Gnoblin](/installation) explains what the script does if you would rather do it by hand.

2. Install the `bingux` package, for example `sudo dnf install bingux` or `sudo apt install bingux`. It pulls in Gnoblin too.

3. Log out, choose **Gnoblin** in the session menu at the login screen, and log in. Bingux starts with the session.

Its apps are separate packages: `bingux-files` for files, `bingux-settings` for Settings and `bingux-taxonomy`, which shows
every Bingux UI component. Bingux updates with the rest of your system, and removing the packages keeps your settings. The
[Bingux repository](https://github.com/kierandrewett/bingux) has the source, issues and its own documentation.

## Waybar, Fuzzel and Mako

Install [Waybar](https://github.com/Alexays/Waybar), [Fuzzel](https://codeberg.org/dnkl/fuzzel) and
[Mako](https://github.com/emersion/mako) with your package manager, then add them to `~/.config/gnoblin/config.toml`:

```toml
# ~/.config/gnoblin/config.toml

# The bar and the notification popups run for the whole session.
[autostart.waybar]
command = ["waybar"]

[autostart.mako]
command = ["mako"]

# Super+D opens the launcher whenever you want it.
[shortcuts.launcher]
binding = "<Super>d"
command = ["fuzzel"]
```

Run `gnoblinctl config reload`. Waybar and Mako start, and Super+D opens Fuzzel. Reloading again does not start a second Waybar,
and removing an entry from the file stops that program. [Autostart](/guides/autostart) and [Shortcuts](/guides/shortcuts) have
every setting.

Each tool keeps its own config files. Waybar's clock, tray and system modules work as usual, but its Sway and Hyprland
modules talk to those compositors and do nothing here.

![Firefox showing GNOME Help below Waybar in a Gnoblin session](images/gnoblin-waybar-firefox.png)

Run only one notification daemon. Gnoblin draws no notifications, so Mako, dunst or the notification daemon of your desktop
shows them.

## Quickshell

[Quickshell](https://quickshell.org/) draws bars, docks and overlays from QML. This one is a bar across the top with the
date and time in the middle:

```qml
import Quickshell
import QtQuick

// A 42 px strip pinned to the top edge of the screen.
PanelWindow {
    anchors { top: true; left: true; right: true }
    implicitHeight: 42

    // The clock, centred.
    Text {
        anchors.centerIn: parent
        text: Qt.formatDateTime(new Date(), "ddd, dd MMM  ·  HH:mm")
    }
}
```

Save it as `~/.config/quickshell/shell.qml` and start Quickshell with the session:

```toml
# ~/.config/gnoblin/config.toml

# Quickshell loads ~/.config/quickshell/shell.qml.
[autostart.quickshell]
command = ["quickshell"]
```

![GNOME Files beneath Waybar and a Quickshell dock](images/gnoblin-waybar-quickshell-dock.png)

## Your own shell

A shell is any program that uses the Wayland protocols Gnoblin offers. Write it in any language that has a Wayland client
library, and start it with the session as an [autostart](/guides/autostart) entry. The protocols a shell needs are these:

| Part of a shell            | Protocol                                                           | What the program gets                                     |
| -------------------------- | ------------------------------------------------------------------ | --------------------------------------------------------- |
| Bars, docks and overlays   | `zwlr_layer_shell_v1`                                              | Surfaces pinned to an edge, with reserved space.          |
| Window lists and switchers | `zwlr_foreign_toplevel_manager_v1`, `ext_foreign_toplevel_list_v1` | Each window's title and app ID, and control of its state. |
| Workspace indicators       | `ext_workspace_manager_v1`                                         | The list of workspaces.                                   |
| Lock screens               | `ext_session_lock_manager_v1`                                      | Locking: see [Lock screen](/guides/lock-screen).          |
| Screen layout tools        | `zwlr_output_manager_v1`                                           | Read the outputs and apply a new layout.                  |
| Idle daemons               | `ext_idle_notifier_v1`                                             | A callback after the session has been idle.               |

The [Wayland protocols](/wayland-protocols) page lists every interface with its version, and says which of them Gnoblin offers
only to the session's own programs. Layer-shell and the window-management protocols are among those: a bar must be one of
the programs Gnoblin starts, so run it from [Autostart](/guides/autostart).

This `config.toml` runs a program of your own as the session's bar. Put the program on `PATH` or use its full path:

```toml
# ~/.config/gnoblin/config.toml

# Starts my-bar with the session.
[autostart.my-bar]
command = ["/home/me/.local/bin/my-bar", "--top"]
```

You can mix the approaches: write your own bar and still start Mako for notifications. Each part needs exactly one owner:

| Part             | Gnoblin does                                          | You choose                                       |
| ---------------- | ----------------------------------------------------- | ------------------------------------------------ |
| Windows          | Focus, moving, resizing and workspaces                | Dock grouping, the switcher and menus            |
| Input            | Shortcuts that start programs and the keyboard layout | The launcher, search and any popups              |
| Bars and docks   | Placement, reserved space and effects                 | The bar, the dock, the wallpaper and overlays    |
| Desktop services | Portals, the keyring and other background services    | Which notification daemon and portal backend run |

To try a change before logging out, run Gnoblin in a window on your current desktop: `GNOBLIN_BACKEND=nested gnoblin`
(see [Start Gnoblin](/starting-gnoblin#in-a-window)).

## For bar and dock authors

These are the details a panel or dock program needs to fit in well.

### Minimise animations

A dock can tell Gnoblin where each window's icon is, and minimise and restore then animate to that spot. In Quickshell, call
[Toplevel.setRectangle](https://quickshell.org/docs/types/Quickshell.Wayland/Toplevel/) with the icon's position inside the
dock's `PanelWindow`:

```javascript
// Tell Gnoblin where this window's icon sits, so minimise flies there.
function updateTarget(toplevel) {
    const point = icon.mapToItem(dock.contentItem, 0, 0);
    toplevel.setRectangle(dock, Qt.rect(point.x, point.y, icon.width, icon.height));
}
```

Call it again after the dock's layout changes. Grouped windows should all get the same rectangle, and a zero-size rectangle
clears it.

### Panels that animate

- While a panel slides in or out, Gnoblin moves what is on screen without asking the panel to resize. Its reserved space and
  monitor stay the same.
- When a panel changes size, Gnoblin keeps the old picture pinned to its edge until the new one arrives.

### Window lists

| Protocol                           | Good for                    | What you get                                                                                        |
| ---------------------------------- | --------------------------- | --------------------------------------------------------------------------------------------------- |
| `ext_foreign_toplevel_list_v1`     | A read-only list of windows | Title, app ID and an identifier that lasts while the window is shown. No state and no control.      |
| `zwlr_foreign_toplevel_manager_v1` | A taskbar or switcher       | Title, app ID and state, plus activate, close, minimise, maximise and fullscreen. No output events. |

[Wayland protocols](/wayland-protocols) lists every protocol Gnoblin offers.

### Global shortcuts

Apps ask for global shortcuts through the portal, and Gnoblin leaves the approving to your desktop. To take part, own the
session bus name `org.gnoblin.Shell.GlobalShortcutsProvider` and export the interface of the same name at
`/org/gnoblin/Shell/GlobalShortcutsProvider`:

- `BindShortcuts` gets the app ID, the parent window, the shortcuts as `a(sa{sv})` (each may carry a `description` and a
  `preferred_trigger`) and the request handle. Return the same IDs with a `shortcuts` (`as`) option holding only the keys
  the user approved, and an empty list for the ones they refused.
- `ConfigureShortcuts` gets the app ID, the parent window and the original request handle. Return the updated list the same
  way.

When the user changes a saved binding later, call `RebindShortcuts` (`org.gnoblin.Shell.GlobalShortcutsRebind`) on
`org.freedesktop.impl.portal.desktop.gnoblin` at `/org/gnoblin/Shell/GlobalShortcuts` with the app ID, the new list and the
original request handle. Apps then get `ShortcutsChanged`.

## Apps and shared services

::: details GNOME applications

Install each GNOME application with your package manager and it brings what it needs. On a minimal system, add these too:

| Package         | What it does                                             |
| --------------- | -------------------------------------------------------- |
| `gvfs`          | Mounts and the trash, for file managers that use them    |
| `gnome-keyring` | Keeps passwords and other secrets for apps               |
| `xdg-user-dirs` | Makes the usual folders, such as Documents and Downloads |

```sh
# Fedora
sudo dnf install gvfs gnome-keyring xdg-user-dirs
# Debian
sudo apt install gvfs gnome-keyring xdg-user-dirs
# Arch Linux
sudo pacman -S gvfs gnome-keyring xdg-user-dirs
# openSUSE Tumbleweed
sudo zypper install gvfs gnome-keyring xdg-user-dirs
```

None of these is a file manager, a browser or a settings app, so install the ones you want, such as `nautilus` for Files.

Apps open files and share the screen through portals. Install `xdg-desktop-portal-gnoblin` for Gnoblin's backend; without it
Gnoblin uses another installed backend.

Gnoblin does not mount USB sticks or discs by itself: open them in your file manager.

:::
