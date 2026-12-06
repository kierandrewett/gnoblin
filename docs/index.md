# Welcome to Gnoblin

Gnoblin is a Wayland compositor and session for Linux, where plugins make the desktop. The bundled plugins give you
workspaces, titlebars, a launcher and the lock screen. You turn them off, add your own, and set everything up in one file,
`config.kdl`.

## Start here

1. [Install Gnoblin](installation.md) from the package repository for your system, or
   [build it from source](install-source.md).
2. Log out, and choose **Gnoblin** at the login screen. [Your first session](first-session.md) shows what you get and the
   keys to know.
3. Change a setting in [config.kdl](guides/configuration-files.md). Each change applies when you save the file.
4. Turn [plugins](plugins.md) off, or add your own.

## Set up your desktop

- **Windows and keys:** [Shortcuts](guides/shortcuts.md), [Workspaces](guides/workspaces.md),
  [Window management](guides/window-management.md), [Window menu](guides/window-menu.md) and
  [X11 apps](guides/x11-apps.md).
- **Screens and input:** [Monitors](guides/monitors.md), [Input devices](guides/input-devices.md) and
  [Appearance](guides/appearance.md).
- **Session:** [Autostart](guides/autostart.md), [Lock screen](guides/lock-screen.md), [Dialogs](guides/dialogs.md) and
  [Desktop services](guides/desktop-services.md).
- **Recipes to copy:** [Build a small desktop](recipes/small-desktop.md) and
  [Complete starter config](recipes/complete-starter-config.md).

## Get help

[Troubleshooting](troubleshooting.md) starts from the symptom. [Logging](guides/logging.md) shows where the session's
records are, and [gnoblinctl](gnoblinctl.md) controls a running session from a terminal.

## Write a plugin

A plugin is a Rust library built with the `gnoblin` crate. [Write a plugin](write-a-plugin.md) builds one and runs it, and
the [API reference](/reference) lists every class.
