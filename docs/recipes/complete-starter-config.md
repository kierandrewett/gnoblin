# Complete starter config

This file sets every section of `config.kdl`, and turns one [bundled plugin](/plugins#bundled-plugins) off. Copy it to
`~/.config/gnoblin/config.kdl`, delete what you don't need, and change the rest. A section you leave out keeps its default,
so a short file is fine.

The values are examples, and each section's page lists its defaults. The programs it starts (Waybar, Mako, swaybg, foot,
Fuzzel, brightnessctl) are examples too: replace each with one installed on your system.

```kdl
// ~/.config/gnoblin/config.kdl

// The workspaces of the workspace-switcher plugin. Super+1 shows the first, Super+2 the second, and so on. Applied when saved.
workspace-switcher {
    workspace "1" {
        name "Web"
    }
    workspace "2" {
        name "Code"
    }
    workspace "3" {
        name "Chat"
    }
    workspace "4" {
        name "Other"
    }
}

// The bundled plugins are on unless a line turns one off. Mako draws the notifications here, so the toasts step aside.
notification-toasts false

// Programs that start with the session, and stop when you take them out.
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

// Keys that run a command. A chord a plugin binds, such as Super+1, is refused with the whole section.
shortcuts {
    terminal {
        binding "Super+Return"
        command "foot"
    }
    launcher {
        binding "Super+d"
        command "fuzzel"
    }
    brighter {
        binding "XF86MonBrightnessUp"
        command "brightnessctl" "set" "5%+"
    }
    dimmer {
        binding "XF86MonBrightnessDown"
        command "brightnessctl" "set" "5%-"
    }
}

// Focus, raising, titlebar clicks and dragging: the bundled window-state plugin's block.
window-state {
    focus-mode "click"
    focus-new-windows "prevent"
    raise-on-click true
    action-double-click-titlebar "toggle-maximize"
    action-middle-click-titlebar "lower"
    action-right-click-titlebar "menu"
    edge-tiling true                    // drop a window on a screen edge to tile it
}

// How long an app may leave a ping unanswered before the not-responding alert.
window-management {
    check-alive-timeout 5000
}

// Dark or light, the accent colour and reduced motion.
appearance {
    color-scheme "prefer-dark"
    accent "blue"
    reduced-motion false
    high-contrast false
}

cursor {
    theme "Adwaita"
    size 24
}

accessibility {
    magnifier false
}

// Mouse, touchpad and keyboard.
input {
    mouse {
        accel-profile "adaptive"
    }
    touchpad {
        tap-to-click true
        natural-scroll true
        disable-while-typing true
    }
    keyboard {
        delay 250
        repeat-interval 33
        xkb-options "compose:ralt"      // the right Alt key is the compose key
    }
}

// Keyboard layouts to switch between. The first is used at login.
input-sources {
    source "us" {
        type "xkb"
    }
    source "de" {
        type "xkb"
    }
}

// A four-finger swipe up opens the launcher. The workspace-slide plugin keeps three-finger swipes for workspaces.
touchpad-gestures {
    gesture "four-up" {
        gesture "swipe"
        fingers 4
        path {
            point 1 {
                x 0
                y 0
            }
            point 2 {
                x 0
                y -0.6
            }
        }
        command "fuzzel"
    }
}

// Monitors. `gnoblinctl output list` prints the connector names; remove the `/-` in front of `output` to use it.
/-output "DP-1" {
    mode "preferred"
    scale 1.25
    position x=0 y=0
}

// What X11 apps may do.
xwayland {
    allow-grabs false
}

// The look of the built-in dialogs.
dialogs {
    style {
        radius 12
        button-layout "end"
    }
}

// The visual bell applies at once; the rest of this section at the next login.
compositor {
    visual-bell true
    visual-bell-type "frame-flash"
}

// Whether Gnoblin is the notification daemon. "auto" claims the name only when a plugin serves it.
notifications {
    server "auto"
}

// The desktop services. Read at the next login.
keyring {
    enabled true
}
location {
    enabled true
    max-accuracy "city"
}

// What the session logs and where. Read at the next login.
logging {
    level "info"
    file true
    max-size-mb 50
}
```

Check a copy with `gnoblinctl config validate ./config.kdl` before you put it in place: it prints each mistake as
`file:line:column: text`. Saving applies most sections at once; [Configuration files](/guides/configuration-files#the-sections)
lists which ones wait for the next login, and links to the page that has every setting of each section.

For a bar, notifications and a launcher with less to read, see [Build a small desktop](/recipes/small-desktop).

## Next: troubleshooting

When something does not work, [Troubleshooting](/troubleshooting) starts from the symptom.
