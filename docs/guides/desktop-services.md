# Desktop services

Gnoblin runs a keyring, a portal backend, a location agent and a notification daemon for your session. This page says what each does and how to
change what answers an app's request. Their settings are the `keyring`, `notifications` and `location` sections of
[config.kdl](/guides/configuration-files), below, and the appearance values the Settings portal publishes:
[Appearance](/guides/appearance) sets those.

## Keyring

Gnoblin serves `org.freedesktop.secrets` from a built-in store, so libsecret, browsers and `secret-tool` find their
passwords there. The keyring is on by default.

The store is `$XDG_DATA_HOME/gnoblin/keyring.db`, or under `$HOME/.local/share/gnoblin/` when `XDG_DATA_HOME` is unset. It
stays locked until your login password reaches it.

When the login session has no password, the keyring asks for one through a passphrase request. A plugin may refuse that
request (see [Dialogs](/guides/dialogs)); with no program answering it, the bundled `system-dialogs` plugin draws the
passphrase prompt. With that plugin off, the request is declined and the keyring stays locked.

While the store is locked, an app that saves a new password makes the keyring ask for the password first, and the save
finishes after you answer. If the request is dismissed or answered wrongly, nothing is saved. Searching and reading return
nothing until the store is unlocked.

Gnoblin asks the bus for `org.freedesktop.secrets` without queueing. If another program already owns the name, Gnoblin does
not take it and logs why, so the two can run side by side and the one that lost the name does not serve. Gnoblin never sets
`ALLOW_REPLACEMENT` and never takes the name from another owner.

### Turn the keyring off

| Setting   | Accepted values | Default |
| --------- | --------------- | ------- |
| `enabled` | `true`, `false` | `true`  |

With `false`, Gnoblin serves neither `org.freedesktop.secrets` nor the Secret portal, so another keyring, or none, can take
them. The services read the setting when they start, so a change applies at the next login:

```kdl
// ~/.config/gnoblin/config.kdl
keyring {
    enabled false
}
```

### Apps reach gnome-keyring instead

While the keyring is on, Gnoblin does not stop other programs from taking `org.freedesktop.secrets`. Apps then reach that
program, and their secrets do not go to Gnoblin's store. These routes start gnome-keyring:

- `pam_gnome_keyring` in the login PAM stack. Gnoblin cannot change it, because PAM runs before the session.
- D-Bus activation through `/usr/share/dbus-1/services/org.freedesktop.secrets.service`, which gnome-keyring ships. It starts
  when a client calls the name before anything owns it.
- The systemd user units `gnome-keyring-daemon.socket` and `gnome-keyring-daemon.service`. Gnoblin does not mask them.
- The XDG autostart entries `gnome-keyring-secrets`, `-ssh` and `-pkcs11`. Gnoblin reads no XDG autostart files, and its
  session sets `XDG_CURRENT_DESKTOP=Gnoblin`, which those entries do not list.
- An app that asks for a secret before Gnoblin has claimed the name.

If gnome-keyring owns the name when Gnoblin starts, Gnoblin logs a warning that names the owner and does not serve. If Gnoblin
owns it first, a later `REPLACE_EXISTING` request from gnome-keyring is refused by the bus. The Secret portal is routed to
`gnoblin` alone, so no other keyring backend answers it.

To check who holds the name in a session:

```sh
busctl --user status org.freedesktop.secrets
journalctl --user -b --no-pager | rg 'keyring-service|Secret Service'
```

To stop gnome-keyring from starting at login, remove its autostart entries and its PAM line, and mask its user units:

```sh
systemctl --user mask gnome-keyring-daemon.service gnome-keyring-daemon.socket
```

The `autostart` plugin's check reads each word of an entry's command, so a shell string that starts gnome-keyring inside
one word, such as `sh -c "gnome-keyring-daemon --start"`, is not caught. Pass the program as its own word, or remove the
entry.

## Portals

Gnoblin's portal backend answers some XDG Desktop Portal interfaces for apps in the session. It routes interfaces only: the
backend that answers decides what each app may do, and the Gnoblin backend shows its normal consent dialogs. A desktop can
ship its own backend and route interfaces to it, as Bingux does.

Consent is per request:

- A caller with an app ID, such as a Flatpak app, that is refused is not asked again for a short time.
- A caller with no app ID, such as an unsandboxed host app, has no identity the backend can see. Each request prompts on its
  own, and no earlier answer is reused. On a bus the session owns, such as a Gnoblin login or a session started under
  `dbus-run-session`, the backend keeps the screenshot permission of such callers at "ask", so no Allow or Deny is kept for
  them.
- The backend never changes the permission store of a bus it does not own, such as the host's bus a nested session uses.
  In a nested session, apps use the host's portals unless the session has a bus of its own; see
  [Start Gnoblin](/starting-gnoblin#in-a-window).
- Requests wait behind open dialogs in a bounded queue, and a request fails when the queue is full.

### What Gnoblin serves

Gnoblin serves ScreenCast, Screenshot, RemoteDesktop, InputCapture, GlobalShortcuts, Clipboard, Settings, Inhibit and Access
(the accessibility consent dialog). It does not serve FileChooser, AppChooser, Print, Account, Email, Notification,
Wallpaper, Background, Lockdown or DynamicLauncher. The shipped `portals.conf` routes those to `gtk`, then `kde`, then any
installed backend. Add a route to `gnoblin` for one of them only once it serves that interface.

The consent dialog asks first. Deny has focus; Tab moves to Allow and Return presses it. Escape or Deny returns response 1.

- **Screenshot** takes one picture of the whole output. The portal writes the PNG to your Pictures folder, and the response
  carries its `file://` URI. A request with `interactive` set asks you to choose an area, and the portal refuses it by name
  after consent.
- **PickColor** is refused, because the compositor does not expose colour sampling.
- **ScreenCast** shares an output (`types` 1) or one window (`types` 2). The user is asked as for any share, the privacy
  indicator is on while it runs, and a lock ends it.

A window share has rules of its own:

- The portal API cannot name a window, so Gnoblin adds a `window` key to `SelectSources`: a `t` holding the `id` printed by
  `gnoblinctl window list`. A selection that asks for windows only and names none is refused (`InvalidArgs`) before you are
  asked.
- It asks about that window every time. The question names the window by its app id and process first, then its title as
  quoted text, both as the window reports them. Another window can pick any title, so read the app id. An earlier yes is
  never reused. The compositor refuses the share (`no-consent`) unless it saw you allow that very window, and refuses the
  question (`no-window`) for a window it does not show.
- The stream is the window as it is, drawn over its `extent`: the window's own surface, the frame a plugin put under the
  window node, the window's popups and subsurfaces, and nothing that lies outside the extent. Another window on top of it
  does not show, and a node of a plugin that is not under the window node is not in it. Where nothing of the window draws,
  the picture is clear. The stream follows the window, and its size follows the extent: it changes when a popup opens.
  A secure node in it shows the secure treatment and never its pixels. The stream ends when the window closes or the
  session locks.
- The `Start` reply carries `source_type` (`u`), and `position` and `size` (`(ii)`, layout pixels). `position` is where the
  extent was when the stream started and does not follow a later move.
- Only a caller the frontend says is not sandboxed may share a window.

### Route an interface to another backend

The portal service reads standard `portals.conf` files. For each request it tries the first installed backend in the list that
implements the interface. Use the IDs of the backends installed on your system, such as `gtk`, `gnome`, `kde` and `gnoblin`.

The Gnoblin session installs a default that prefers `gnoblin`, then tries any installed backend. The portal service selects it
only in a Gnoblin session. The optional `xdg-desktop-portal-gnoblin` package supplies the backend.

To prefer GTK for every interface and keep Gnoblin first for ScreenCast, write `~/.config/xdg-desktop-portal/portals.conf`:

```ini
[preferred]
default=gtk;gnoblin;*
org.freedesktop.impl.portal.ScreenCast=gnoblin;gtk;*
```

The value `*` selects the first installed implementation in name order, and `none` disables that interface. The service reads
the file when it starts, so restart it for the change to take effect:

```sh
systemctl --user restart xdg-desktop-portal
```

To refuse a consent request from a plugin, see [Dialogs](/guides/dialogs). With the keyring on, the Secret portal is routed to
`gnoblin`. If you turn the keyring off, add this line under `[preferred]` in your own `portals.conf` to give the Secret portal
a provider again:

```ini
org.freedesktop.impl.portal.Secret=gnome-keyring
```

### Settings the portal publishes

The `org.freedesktop.impl.portal.Settings` interface answers `ReadAll` and `Read` from the appearance values Gnoblin holds,
and announces each change with `SettingChanged`. It publishes:

| Namespace                          | Keys                                                                                                 |
| ---------------------------------- | ---------------------------------------------------------------------------------------------------- |
| `org.freedesktop.appearance`       | `color-scheme`, `contrast` (1 on, 0 off), `reduced-motion` (1 on, 0 off) and `accent-color`          |
| `org.gnome.desktop.interface`      | `gtk-theme`, `icon-theme`, `cursor-theme`, `cursor-size`, the three font keys, `text-scaling-factor` |
| `org.gnome.desktop.interface`      | `button-layout` and `enable-animations` (the inverse of reduced motion)                              |
| `org.gnome.desktop.a11y.interface` | `high-contrast`                                                                                      |

An accent colour that is not set is published as the sentinel the Settings portal defines, with all three components out of
range. A key Gnoblin does not publish is absent. Qt and KDE settings are not published, so a Qt or KDE toolkit needs its own
bridge to read these values.

The `org.freedesktop.appearance` values are the `appearance` section of the configuration, and a running app is told when one
changes; see [How applications hear it](/guides/appearance#how-applications-hear-it).

## Notifications

Gnoblin's notification daemon stores notifications, expires them and routes the user's choices back to the application. It
draws nothing itself: a plugin draws them, such as the bundled `notification-toasts`, which shows each one as a toast. To
use a daemon such as Mako instead, turn that plugin off with `notification-toasts false`.

Gnoblin never takes the name from another daemon. The `server` setting of the `notifications` section says when it claims
the name; [Notifications](/services/notifications#choose-who-owns-the-name) has the values. The private interface a plugin
reaches the daemon through refuses callers in a sandbox.

## Location

Gnoblin registers as the session's GeoClue agent. The agent holds the global location policy: whether location requests may
be approved and the maximum precision an approved request gets. It follows the system's `org.gnome.system.location` settings.
The [schema](https://github.com/GNOME/gsettings-desktop-schemas/blob/main/schemas/org.gnome.system.location.gschema.xml.in)
names them.

The agent does not approve individual apps. GeoClue asks it only about an app it can identify as a sandboxed Flatpak app, from the
app's systemd scope (`app-flatpak-ID-N.scope`).

Every other app counts as a system component: GeoClue does not ask, and the app receives location up to the policy's accuracy
cap. The policy applies to every app, with or without a request.

### Set the policy

The `location` section sets the policy for the session. A setting left out, or set to `"inherit"`, follows the system's
`org.gnome.system.location` value. The agent reads the section when the services start, so a change applies at the next
login.

| Setting        | Accepted values                                                   | Default      |
| -------------- | ----------------------------------------------------------------- | ------------ |
| `enabled`      | `true`, `false`, `"inherit"`                                      | the system's |
| `max-accuracy` | `country`, `city`, `neighborhood`, `street`, `exact`, `"inherit"` | the system's |

`enabled false` refuses every location request. `max-accuracy` is the finest precision an approved request gets, from a
country down to an exact position.

```kdl
// ~/.config/gnoblin/config.kdl
location {
    enabled true
    max-accuracy "city"
}
```

### Allow the agent in GeoClue

GeoClue accepts only the agents its `[agent]` `whitelist` names. Gnoblin registers as `gnoblin`, so add a drop-in that keeps
GeoClue's stock agents and adds it. Save these lines as `/etc/geoclue/conf.d/50-gnoblin.conf`:

```ini
[agent]
whitelist=geoclue-demo-agent;gnome-shell;io.elementary.desktop.agent-geoclue2;sm.puri.Phosh;lipstick;gnoblin
```

A `conf.d` value is an override, so the line repeats the stock identifiers.

### Stop the GeoClue demo agent

GeoClue accepts one agent for each user. On Fedora the `geoclue-demo-agent` autostart entry also starts in a Gnoblin session.
It approves every request, and it can take the agent slot before Gnoblin registers. To stop it, create
`~/.config/autostart/geoclue-demo-agent.desktop`:

```ini
[Desktop Entry]
Type=Application
Name=Geoclue Demo agent
Exec=/usr/libexec/geoclue-2.0/demos/agent
Hidden=true
```

Run `systemctl --user daemon-reload`, then log out and in. A running demo agent keeps running until then. To check that GeoClue
accepted Gnoblin, stop the service with `sudo systemctl stop geoclue`, start it by hand with
`sudo -u geoclue env G_MESSAGES_DEBUG=Geoclue /usr/libexec/geoclue`, and look for `New agent for user ID` in its output.

## Next: build a small desktop

[Build a small desktop](/recipes/small-desktop) puts a bar, a wallpaper and notifications together in one `config.kdl`.
