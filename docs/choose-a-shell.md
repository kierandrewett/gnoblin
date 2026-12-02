# Choose a shell

Gnoblin looks after your windows. The bar, the dock, the launcher and the notifications come from a shell, and you have three
ways to get one:

| If you want                                     | Use                                                |
| ----------------------------------------------- | -------------------------------------------------- |
| A finished desktop that works after one install | [Bingux](#bingux)                                  |
| Tools you already know, each configured its way | [Waybar, Fuzzel and Mako](#waybar-fuzzel-and-mako) |
| Your own bar or dock, drawn the way you like    | [Quickshell](#quickshell)                          |
| Full control of windows and keys in your code   | [Your own shell](#your-own-shell)                  |

If you pick nothing, Gnoblin runs its packaged default: titlebars, workspaces, keys and a launcher, but no bar and no
wallpaper. [Start Gnoblin](/starting-gnoblin#the-packaged-default) shows what it looks like.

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
[Mako](https://github.com/emersion/mako) with your package manager, then start them from your shell (`shell.ts`,
`shell.py`, or `src/lib.rs` for a Rust shell):

::: tabs

```typescript
// The bar and the notification popups run for the whole session.
gnoblin.spawn(["waybar"]);
gnoblin.spawn(["mako"]);

// Super+D opens the launcher whenever you want it.
gnoblin.input.primary.bind("Super+d", () => {
    gnoblin.spawn(["fuzzel"]);
});
```

```python
from gnoblin import gnoblin

# The bar and the notification popups run for the whole session.
gnoblin.spawn(["waybar"])
gnoblin.spawn(["mako"])


# Super+D opens the launcher whenever you want it.
@gnoblin.bind("<Super>d")
def launcher():
    gnoblin.spawn(["fuzzel"])
```

```rust
use gnoblin::std::prelude::*;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    // The bar and the notification popups run for the whole session.
    g.spawn(["waybar"])?;
    g.spawn(["mako"])?;

    // Super+D opens the launcher whenever you want it.
    g.bind("<Super>d", |g| g.spawn(["fuzzel"]))?;
    Ok(())
}
```

:::

Save the file and the shell reloads. Waybar and Mako start, and Super+D opens Fuzzel. Saving again does not start a second
Waybar; taking a line out stops that program. [Autostart](/guides/autostart) is the other way to start programs with the
session.

Each tool keeps its own config files. Waybar's clock, tray and system modules work as usual, but its Sway and Hyprland
modules talk to those compositors and do nothing here.

![Firefox showing GNOME Help below Waybar in a Gnoblin session](images/gnoblin-waybar-firefox.png)

Run only one notification daemon. Gnoblin has one built in, but it draws nothing and only takes the name when your shell
asks it to (see [Notifications](/services/notifications)), so Mako works without any changes.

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

![GNOME Files beneath Waybar and a Quickshell dock](images/gnoblin-waybar-quickshell-dock.png)

## Your own shell

Your shell runs inside Gnoblin and reloads when you save it, and your windows stay open while it does. Write it in
TypeScript, Python or Rust. [Write your first shell](/write-your-first-shell) gets one running in a few minutes, and
[Start Gnoblin](/starting-gnoblin) says where Gnoblin looks for it.

You can mix the two approaches: write the window rules and keys yourself, and still start Waybar for the bar. Each part
needs exactly one owner:

| Part             | Gnoblin does                                          | You choose                                       |
| ---------------- | ----------------------------------------------------- | ------------------------------------------------ |
| Windows          | Focus, moving, resizing, workspaces, rules, titlebars | Dock grouping, the switcher and menus            |
| Input            | Key bindings and the keyboard layout                  | The launcher, search and any popups              |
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
- If your panel animates itself, turn Gnoblin's animation off for it with a namespace rule and `animation = "none"` (see
  [Animations](/guides/animations)).

### Window lists

| Protocol                           | Good for                    | What you get                                                                                        |
| ---------------------------------- | --------------------------- | --------------------------------------------------------------------------------------------------- |
| `ext_foreign_toplevel_list_v1`     | A read-only list of windows | Title, app ID and an identifier that lasts while the window is shown. No state and no control.      |
| `zwlr_foreign_toplevel_manager_v1` | A taskbar or switcher       | Title, app ID and state, plus activate, close, minimise, maximise and fullscreen. No output events. |

[Wayland protocols](/reference/wayland-protocols) lists every protocol Gnoblin offers.

### Global shortcuts

Apps ask for global shortcuts through the portal, and Gnoblin leaves the approving to your shell. To take part, own the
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
