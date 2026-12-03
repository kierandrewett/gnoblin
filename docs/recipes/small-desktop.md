# Build a small desktop

This setup adds a bar, notifications, a wallpaper, a launcher and a terminal to the
[built-in desktop](/starting-gnoblin#the-built-in-desktop). Each is a separate program, started from `config.kdl`.

![Firefox beneath Waybar in a clean Gnoblin session](../images/gnoblin-waybar-firefox.png)

_Firefox is an ordinary window; Waybar runs as a separate desktop client._

Install [Waybar](https://github.com/Alexays/Waybar), [Mako](https://github.com/emersion/mako),
[Fuzzel](https://codeberg.org/dnkl/fuzzel), [foot](https://codeberg.org/dnkl/foot) and `swaybg` with your package manager,
then put this in `~/.config/gnoblin/config.kdl`. Replace any command with one installed on your system.

```kdl
// ~/.config/gnoblin/config.kdl

// Programs that start with the session.
autostart {
    bar {
        command "waybar"
    }
    notifications {
        command "mako"
    }
    wallpaper {
        command "swaybg" "--color" "#242424"
    }
}

// Super+D opens Fuzzel, and Super+Enter opens a terminal.
shortcuts {
    launcher {
        binding "Super+d"
        command "fuzzel"
    }
    terminal {
        binding "Super+Return"
        command "foot"
    }
}
```

Save the file and the shortcuts work at once; the autostart entries start too, without a login. Saving again does not start
a second Waybar, and taking an entry out stops that program. [Autostart](/guides/autostart) and
[Shortcuts](/guides/shortcuts) have every setting.

The built-in launcher stays on `Super+space`, so you have two ways to open applications. A chord is bound once: a shortcut on
a chord the built-in desktop already uses, such as `Super+1`, is refused with the rest of the section, and the log says why.

## Notes on the programs

- Each program keeps its own config files. Waybar's clock, tray and system modules work as usual, but its Sway and Hyprland
  modules talk to those compositors and do nothing here.
- Run only one notification daemon. Gnoblin has one built in, but it draws nothing and takes the name only when asked
  (see [Notifications](/services/notifications)), so Mako works without any changes.
- [Quickshell](https://quickshell.org/) and other bar and dock programs start the same way: add an `autostart` entry.

![GNOME Files beneath Waybar and a Quickshell dock](../images/gnoblin-waybar-quickshell-dock.png)
