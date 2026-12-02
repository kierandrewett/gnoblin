# Choose a shell

Gnoblin manages windows. A shell provides the bar, dock, launcher and notifications. Choose a complete shell, assemble one from
separate programs, or write your own.

| Setup                                             | What you get                                             |
| ------------------------------------------------- | -------------------------------------------------------- |
| [Waybar + Fuzzel + Mako](#waybar-fuzzel-and-mako) | Separate tools you configure independently               |
| [Quickshell](#quickshell)                         | A custom layer-shell surface                             |
| [Bingux](#bingux)                                 | An integrated bar, dock, launcher and notifications      |
| [Your own shell](#your-own-shell)                 | Window management and keys in TypeScript, Python or Rust |

Without a shell of your own, Gnoblin runs its packaged default: titlebars, workspaces, keys and a launcher, with no bar or
wallpaper (see [Start Gnoblin](/starting-gnoblin#the-packaged-default)).

Gnoblin itself provides window management, locking, [desktop services](/guides/desktop-services) (a keyring, a portal backend,
a location agent and a notification daemon) and a small recovery panel for shell setup. Its notification daemon draws
nothing and claims the name only when your shell asks, so a shell [shows notifications](/guides/notifications) itself, or a
program you start, such as Mako, does. There is no keyboard-layout popup: your shell or a program you start provides it. Run
one notification daemon only.

## Waybar, Fuzzel and Mako

Install [Waybar](https://github.com/Alexays/Waybar), [Fuzzel](https://codeberg.org/dnkl/fuzzel) and
[Mako](https://github.com/emersion/mako) with your distribution's package manager. Add this to your shell (`shell.ts`,
`shell.py`, or the `src/lib.rs` of a Rust shell):

::: tabs

```typescript
gnoblin.spawn(["waybar"]);
gnoblin.spawn(["mako"]);

gnoblin.input.primary.bind("Super+d", () => {
    gnoblin.spawn(["fuzzel"]);
});
```

```python
from gnoblin import gnoblin

gnoblin.spawn(["waybar"])
gnoblin.spawn(["mako"])


@gnoblin.bind("<Super>d")
def launcher():
    gnoblin.spawn(["fuzzel"])
```

```rust
use gnoblin::std::prelude::*;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    g.spawn(["waybar"])?;
    g.spawn(["mako"])?;

    g.bind("<Super>d", |g| g.spawn(["fuzzel"]))?;
    Ok(())
}
```

:::

Save the file. The shell reloads it, starts Waybar and Mako, and `Super+d` opens Fuzzel. A reload keeps a program the file
starts at its top level running and does not start it a second time; it stops one you took out of the file. To start programs
with the session instead, see [Autostart](/guides/autostart).

Configure each tool in its own files. Waybar's clock, tray and system modules work as usual; its Sway and Hyprland modules need
those compositors' own interfaces and do not work in Gnoblin.

![Firefox showing GNOME Help below Waybar in an independent Gnoblin session](images/gnoblin-waybar-firefox.png)

## Quickshell

[Quickshell](https://quickshell.org/) hosts custom layer-shell surfaces. This `PanelWindow` draws a clock-style bar:

```qml
import Quickshell
import QtQuick

PanelWindow {
    anchors { top: true; left: true; right: true }
    implicitHeight: 42
    Text {
        anchors.centerIn: parent
        text: Qt.formatDateTime(new Date(), "ddd, dd MMM  ·  HH:mm")
    }
}
```

![GNOME Files beneath Waybar and a Quickshell dock](images/gnoblin-waybar-quickshell-dock.png)

## Bingux

Bingux is a separate project: a desktop for Gnoblin with a top bar, dock, application search, notifications, media controls
and a sidebar for notes, a terminal and system information. It is optional.

![Files open in a Bingux session with its dock visible](images/gnoblin-bingux-files.png)

1. Add the package repositories. When the script asks, press Space to select Bingux, then press Enter:

    ```sh
    curl -fsSL https://repo.gnoblin.org/setup.sh | sh
    ```

    [Install Gnoblin](/installation) explains the script and the steps it replaces.

2. Install the `bingux` package, for example `sudo dnf install bingux` or `sudo apt install bingux`. It installs Gnoblin with
   it.

3. Log out. At the login screen, choose your user, open the session menu and choose **Gnoblin**. Bingux starts with the
   session.

Install the apps you want the same way: `bingux-files` (the file manager), `bingux-settings` (Settings) and `bingux-taxonomy`
(a window that shows every Bingux UI component). Search for an app in Bingux or run its name, such as `bingux-settings`.

Update Bingux with the rest of your system. To remove it, remove the `bingux` package and its apps. This keeps your settings
and data. The [Bingux repository](https://github.com/kierandrewett/bingux) has the source, issues and full documentation,
including [package management](https://github.com/kierandrewett/bingux/blob/main/docs/package-management.md) and a
[standalone build](https://github.com/kierandrewett/bingux/blob/main/docs/standalone.md) for your own user. For Bingux's
helper services, run:

```sh
systemctl --user status bingux.target
journalctl --user -b -u bingux-searchd.service -u bingux-statusd.service
```

## Your own shell

Gnoblin runs your shell inside the compositor and reloads it when you change it, with your windows staying open. Write it in
TypeScript, Python or Rust: [Write your first shell](/write-your-first-shell) starts one in a few minutes, and
[Start Gnoblin](/starting-gnoblin) says where Gnoblin looks for it.

Or build the desktop from separate programs, as above. Each visible function needs one owner:

| Piece            | Gnoblin provides                                       | Your desktop chooses                                           |
| ---------------- | ------------------------------------------------------ | -------------------------------------------------------------- |
| Windows          | Focus, move, resize, workspaces, rules and decorations | Dock grouping, switcher order and menus                        |
| Input            | Keybindings and input-source control                   | Launcher, search and popup design                              |
| Surfaces         | Layer-shell placement, exclusive zones and effects     | Bar, dock, wallpaper and overlays                              |
| Desktop services | Portal routing, and optional native features           | Portal backend, notification daemon and other visible controls |

Start one notification daemon from your shell or the session. Configure window switchers and keyboard-layout popups in your
shell; Gnoblin's input API selects the active input source. [Shortcuts](/guides/shortcuts#change-or-remove-a-stock-key) resolves binding
conflicts. Choose the interface by the task:

| Task                                 | Interface                                                  |
| ------------------------------------ | ---------------------------------------------------------- |
| Change a window from a script        | `gnoblinctl window ...`                                    |
| Place a bar or dock                  | `zwlr_layer_shell_v1`                                      |
| Capture output with a native client  | `zwlr_screencopy_manager_v1`, subject to its protocol gate |
| Style windows by app                 | The `style` of `clients.where(...)` in your shell          |
| React to a window or workspace event | A listener in your shell                                   |

The desktop portal backend decides what each app may do. Disabling a Wayland protocol does not change what a portal allows
for screen sharing or remote control.

To try a bar or rule before logging out, run Gnoblin in a window of your desktop (`GNOBLIN_BACKEND=nested gnoblin`, see
[Start Gnoblin](/starting-gnoblin#in-a-window)). For screenshots, give it fresh home and XDG directories and launch only the
apps that belong in the picture. A nested run proves what appeared in that run, not what a login session has installed.

## Integrate a panel or dock

### Dock animation targets

A dock can tell Gnoblin where each window's icon appears; minimise and restore animations then use that rectangle. With
Quickshell, call [Toplevel.setRectangle](https://quickshell.org/docs/types/Quickshell.Wayland/Toplevel/) with coordinates
relative to the dock's `PanelWindow`:

```javascript
function updateTarget(toplevel) {
    const point = icon.mapToItem(dock.contentItem, 0, 0);
    toplevel.setRectangle(dock, Qt.rect(point.x, point.y, icon.width, icon.height));
}
```

Update after layout changes and when a window joins a group, and give each grouped window the same icon rectangle before
minimising it. A zero-size rectangle clears the hint, and so does the surface or window handle disappearing.

### Layer placement and animation

During entry and exit animations, Gnoblin moves the displayed panel without asking the client to resize its buffer. The
panel's exclusive zone stays unchanged, and it stays on the same monitor.

When a panel changes size, Gnoblin keeps its previous buffer aligned to its edge until the client submits the new one. The
client must still set its anchors and margins correctly.

Use a namespace rule with `animation = "none"` when the client owns its whole-surface transition; see
[Animations](/guides/animations).

### Window lists and control

| Interface                          | Use it for                           | Data and limits                                                                                                                                                                       |
| ---------------------------------- | ------------------------------------ | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `ext_foreign_toplevel_list_v1`     | A portable, read-only window list    | Mapped windows, identifier, title and app ID. The identifier lasts only while the window is mapped; no active state or control requests.                                              |
| `zwlr_foreign_toplevel_manager_v1` | A protocol-based taskbar or switcher | Title, app ID and state; requests for activation, close, minimize, maximize and fullscreen. Check state events for results. Gnoblin omits optional `output_enter` and `output_leave`. |

See the [Wayland protocols](/reference/wayland-protocols) for advertised globals and versions, [Window menu](/guides/window-menu) for
titlebar menus and [Window snapping](/guides/shortcuts#move-resize-and-snap-windows) for layout pickers.

### Global shortcut portal

The Gnoblin portal leaves shortcut approval and configuration to the active shell and draws no UI. A shell that implements the
Global Shortcuts portal provides it over the session D-Bus: own the bus name `org.gnoblin.Shell.GlobalShortcutsProvider` and
export the interface of the same name at `/org/gnoblin/Shell/GlobalShortcutsProvider`.

`BindShortcuts` receives the application ID, the parent window, a shortcut list of type `a(sa{sv})` and the request handle
(`o`), the caller's `org.freedesktop.portal.Request` object path. The shell uses the handle with the application ID to
identify the requester; a host process with an empty application ID is identified by its executable.

Each shortcut entry can include:

- `description` (`s`): a label.
- `preferred_trigger` (`s`): the application's suggested accelerator.

Return the same IDs with a `shortcuts` (`as`) option that holds only user-approved accelerators, and an empty list for
shortcuts the user did not approve. The portal registers only the accelerators you return.

`ConfigureShortcuts` receives the application ID, parent window and the request handle from the `BindShortcuts` call that
created the session. Return the updated list in the same format. The shell owns the approval UI and any stored selection; the
portal owns the portal session and activation signals.

When the user changes saved bindings, call `RebindShortcuts` (method `org.gnoblin.Shell.GlobalShortcutsRebind`) on the
`org.freedesktop.impl.portal.desktop.gnoblin` service at `/org/gnoblin/Shell/GlobalShortcuts`.

Pass the application ID, the updated `a(sa{sv})` list and the request handle from the original `BindShortcuts` call. The
portal replaces the active bindings and emits `ShortcutsChanged` to portal clients.

## Apps and shared services

::: details GNOME applications

Install each GNOME application with your system's package manager; it brings in the libraries it needs. On a minimal system,
also install these services:

| Package         | What it does                                                          |
| --------------- | --------------------------------------------------------------------- |
| `gvfs`          | File access such as mounts and trash, for file managers that use them |
| `gnome-keyring` | Stores secrets for apps                                               |
| `xdg-user-dirs` | Creates the standard folders, such as Documents and Downloads         |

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

This installs no file manager, browser or GNOME Settings. Install the apps you want, such as `nautilus` for Files.

Apps ask for files and screen sharing through portals. Install `xdg-desktop-portal-gnoblin` to use Gnoblin's backend;
without it Gnoblin uses another installed backend, and a `portals.conf` routes an interface to the one you choose.

Gnoblin does not mount removable media; open it in your file manager. Email links open your default email app, so install
one if you need it.

:::
