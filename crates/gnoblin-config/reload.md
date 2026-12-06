# Configuration reload

Every configuration change takes effect without logging out, or the reload says plainly that it does not. This file
classifies every setting. The same classification is code (`src/apply.rs`), and `tests/apply.rs` fails the build when a
setting has no rule or when this table disagrees with the rules.

## How a reload flows

1. The compositor watches `config.kdl` and its includes, and reads them again when they change or when
   `gnoblinctl config reload` asks. The settings plugins write are one layer under the file; each section the file names
   lies over that layer.
2. A refused document changes nothing: the session keeps its last accepted document, and the caller is told which file
   and line.
3. An accepted document is applied in `Server::commit` (`crates/gnoblin-compositor/src/ipc/server.rs`): it publishes the
   `settings` object, hands each live setting to the Wayland loop through `ControlHandle`, reconciles the X11 session,
   and reports the autostart entries to the guardian. std's configuration observer turns the `window-management`,
   `accessibility` and `compositor` sections into `setting_set` calls (`crates/gnoblin-std-impl/src/providers.rs`), so
   the policy those settings express stays a plugin's.
4. The reply carries the revision and one line for every accepted setting that was **not** applied: `restart required`
   or `no effect`. `gnoblinctl config reload` prints them, and the `config_reloaded` event carries them as
   `not_applied`.

## What the status words mean

- **live**: the owning process applies the new value as soon as the document is accepted.
- **restart**: the owning process reads the value once, when it starts. The reload accepts the document, keeps the old
  behaviour and reports `restart required`. Restarting the process named in the row is enough.
- **unused**: nothing reads the setting. The reload reports a change as `no effect` rather than letting it pass as
  applied. A live section with leaves that are not applied has a row for each such leaf
  (`input.mouse.double-click-time`).

A setting read at start is compared with the document the process read, not with the previous reload, so a setting
changed and changed back is not pending. The compositor reads the last accepted document when it starts, so an edit made
between two logins is reported on the first commit. The services role and the compatibility host start after the first
commit and read what it saved. A child that restarts reads the newest saved document, so the report can name a setting
that already applies; it never hides one that does not.

## The table

| Setting                                          | Status  | Applied by, or why not                                                                                        |
| ------------------------------------------------ | ------- | ------------------------------------------------------------------------------------------------------------- |
| `autostart.*`                                    | live    | The guardian starts new entries, keeps unchanged ones and asks removed ones to exit (`reconcile_autostart`).  |
| `keybindings.*`                                  | unused  | A carried section: nothing reads it.                                                                          |
| `portals.*`                                      | unused  | A carried section: nothing reads it.                                                                          |
| `shortcuts.*`                                    | live    | `ControlHandle::set_shortcuts`; a refused table keeps the previous one, and plugins' seat claims survive.     |
| `compositor.debug`                               | unused  | Nothing reads it.                                                                                             |
| `compositor.locate-pointer`                      | unused  | Nothing reads it.                                                                                             |
| `compositor.locate-pointer-key`                  | unused  | Nothing reads it.                                                                                             |
| `compositor.visual-bell`                         | live    | std's configuration observer sets the bell flash.                                                             |
| `compositor.audible-bell`                        | unused  | Nothing reads it; the bell signal reaches the plugins, which decide the sound.                                |
| `compositor.visual-bell-type`                    | live    | Same as `visual-bell`.                                                                                        |
| `compositor.blur`                                | unused  | Nothing reads it; `ext-background-effect-v1` blur is drawn from the client's own region.                      |
| `compositor.renderer`                            | restart | The backend builds its renderer once; a renderer cannot be swapped under live buffers and captures.           |
| `compositor.user-shaders`                        | restart | The tree host is built with it once.                                                                          |
| `compositor.gpu-memory-budget-mib`               | restart | The memory ledger is made when the server starts.                                                             |
| `compositor.client-memory-limit-mib`             | restart | Same ledger, same moment.                                                                                     |
| `compositor.client-surface-limit`                | restart | Same ledger, same moment.                                                                                     |
| `compositor.backend`                             | restart | The backend is opened once and owns the outputs, input devices and seat; swapping it is a logout.             |
| `compositor.nested-display`                      | restart | Read with `compositor.backend` when the host connection is made.                                              |
| `compositor.nested-outputs`                      | restart | Read with `compositor.backend` when the host windows are opened.                                              |
| `compositor.nested-width`                        | restart | The starting size of a nested output, read when its host window is opened.                                    |
| `compositor.nested-height`                       | restart | The starting size of a nested output, read when its host window is opened.                                    |
| `window-management.focus-mode`                   | live    | std's configuration observer sets the window management options.                                              |
| `window-management.focus-new-windows`            | live    | Same.                                                                                                         |
| `window-management.raise-on-click`               | live    | Same.                                                                                                         |
| `window-management.auto-raise`                   | live    | Same.                                                                                                         |
| `window-management.auto-raise-delay`             | live    | Same.                                                                                                         |
| `window-management.focus-change-on-pointer-rest` | live    | Same.                                                                                                         |
| `window-management.check-alive-timeout`          | live    | Same; zero stops the pings and clears every unresponsive mark.                                                |
| `window-management.edge-tiling`                  | live    | Same.                                                                                                         |
| `window-management.attach-modal-dialogs`         | unused  | Nothing reads it.                                                                                             |
| `window-management.disable-workarounds`          | unused  | Nothing reads it.                                                                                             |
| `window-management.constrain-drag-to-work-area`  | live    | Same as `focus-mode`.                                                                                         |
| `window-management.action-double-click-titlebar` | live    | std's configuration observer sets the titlebar gestures.                                                      |
| `window-management.action-middle-click-titlebar` | live    | Same.                                                                                                         |
| `window-management.action-right-click-titlebar`  | live    | Same.                                                                                                         |
| `cursor.theme`                                   | live    | `ControlHandle::set_cursor_settings`; no `cursor` section restores the defaults. Also published to portals.   |
| `cursor.size`                                    | live    | Same.                                                                                                         |
| `cursor.providers`                               | live    | Same.                                                                                                         |
| `appearance.color-scheme`                        | live    | Published in the `settings` object the Settings portal reads; the next consent dialog uses it.                |
| `appearance.accent`                              | live    | Published in the `settings` object.                                                                           |
| `appearance.reduced-motion`                      | live    | Published, and `ControlHandle::set_reduced_motion` stops animations in the loop.                              |
| `appearance.high-contrast`                       | live    | Published in the `settings` object.                                                                           |
| `dialogs.style`                                  | live    | The next dialog is drawn with it; a dialog already open keeps the look it opened with.                        |
| `input.orientation-lock`                         | unused  | There is no accelerometer and no automatic rotation, so there is nothing for the lock to hold.                |
| `input.mouse`                                    | live    | `Backend::set_input_settings`: DRM applies it through libinput; nested refuses (the host owns the devices).   |
| `input.mouse.double-click-time`                  | unused  | The toolkits read it, not a device, and nothing publishes it to them.                                         |
| `input.mouse.drag-threshold`                     | unused  | Same: a toolkit setting nothing publishes.                                                                    |
| `input.mouse.accel-curve`                        | unused  | A custom acceleration curve needs libinput 1.23; the binding is built for 1.19.                               |
| `input.touchpad`                                 | live    | As `input.mouse`, for every touchpad, including scroll speed and method. `click-method = none` is refused.    |
| `input.touchpad.accel-curve`                     | unused  | As `input.mouse.accel-curve`.                                                                                 |
| `input.touchpad.disable-while-typing-timeout`    | unused  | The timeout is a libinput 1.31 call; the binding is built for 1.19.                                           |
| `input.trackball`                                | live    | As `input.mouse`, for every device udev tags `ID_INPUT_TRACKBALL`.                                            |
| `input.pointing-stick`                           | live    | As `input.mouse`, for every device udev tags `ID_INPUT_POINTINGSTICK`.                                        |
| `input.keyboard`                                 | live    | `ControlHandle::set_keyboard_settings`; clients see the new repeat and keymap.                                |
| `input.tablets`                                  | unused  | libinput's tablet area is a 1.27 call, and mapping, output, aspect and pad buttons have no code behind them.  |
| `input.styluses`                                 | unused  | Nothing remaps a stylus button: the buttons a tool reports reach clients as they are.                         |
| `input-sources.sources`                          | live    | `ControlHandle::set_input_sources`. A document that drops the section keeps what the seat has.                |
| `input-sources.per-window`                       | live    | Same.                                                                                                         |
| `accessibility.magnifier`                        | live    | std's configuration observer sets the zoom; dropping the section turns the magnifier off.                     |
| `accessibility.magnifier-zoom`                   | live    | Same.                                                                                                         |
| `accessibility.colour-filter`                    | live    | std's configuration observer sets the colour filter.                                                          |
| `protocols.*`                                    | restart | See below.                                                                                                    |
| `layer-shell.preserve-active-window`             | unused  | Nothing reads it.                                                                                             |
| `keyring.enabled`                                | restart | The services role decides once, from the first accepted document, whether it serves the Secret Service.       |
| `notifications.server`                           | restart | The services role decides once when it claims `org.freedesktop.Notifications`: at start, on serve or never.   |
| `auth.polkit-agent`                              | unused  | Nothing reads it; the services role serves the polkit agent whenever the system bus accepts it.               |
| `location.enabled`                               | restart | The location agent reads its policy when the services role starts.                                            |
| `location.max-accuracy`                          | restart | Same.                                                                                                         |
| `compat.capture`                                 | restart | The compatibility host decides which adapters it advertises when it starts.                                   |
| `capture.secure-treatment`                       | restart | The backend's renderer is built with it.                                                                      |
| `monitors.privacy-screen`                        | unused  | The output schema has no member that carries it to hardware.                                                  |
| `monitors.global-scale`                          | live    | `ControlHandle::set_monitors`; outputs are rescaled in place.                                                 |
| `output.*`                                       | live    | Applied with the global scale in one request. A deleted section or key puts that setting back to its default. |
| `plugin-sections.*`                              | unused  | The sections of `config.kdl` that belong to plugins are checked and kept whole; no plugin host reads them.    |
| `xwayland.allow-grabs`                           | live    | The next X11 session is built and swapped in only when the settings differ; refused while X11 windows exist.  |
| `xwayland.allow-byte-swapped-clients`            | live    | Same.                                                                                                         |
| `xwayland.grab-access-rules`                     | live    | Same.                                                                                                         |
| `xwayland.disable-extensions`                    | live    | Same.                                                                                                         |
| `xwayland.scaling-factor`                        | live    | Same.                                                                                                         |
| `workspaces.*`                                   | restart | See below.                                                                                                    |
| `touchpad-gestures.*`                            | live    | `ControlHandle::set_touchpad_gestures`; a table that cannot be built keeps the previous one.                  |
| `animations.*`                                   | unused  | A carried section: validated by nobody and read by nobody.                                                    |
| `logging.console`                                | restart | See below.                                                                                                    |
| `logging.level`                                  | restart | Same.                                                                                                         |
| `logging.file`                                   | restart | Same.                                                                                                         |
| `logging.dir`                                    | restart | Same.                                                                                                         |
| `logging.max-size-mb`                            | restart | Same.                                                                                                         |

## Why the remaining restart rows are not made live

Each was looked at for a cheap, safe live path and does not have one.

- `compositor.renderer`, `capture.secure-treatment`: replacing a renderer means recreating every GPU resource and
  capture in flight, and the `Backend` trait has no setter for either.
- `protocols.*`: removing a global later is possible, but advertising a removed one again needs the protocol's state
  made again, and clients that already hold the registry may never see it. Switching only off would make a reload
  half-live.
- `workspaces.*`: workspace sets, the Super+N bindings and the slide gestures address workspaces by name or position. A
  reload that renames, adds or removes one needs a diff that moves the windows of a removed workspace and re-validates
  the sets; that is a plugin feature, not a reload.
- `logging.*`: the log filter is installed before the subscriber exists, in each process that logs. Changing only the
  compositor's level live would leave the same setting half applied.
- `keyring.enabled`, `notifications.server`, `location.*`, `compat.capture`: the services role and the compatibility
  host read them when they start. Applying them live means restarting that one child with its effects stated, which is a
  guardian feature, not a property of the reload.
