# Desktop services for plugins: design

Where this design names the TypeScript or Python runtimes, it describes Gnoblin at the commit named below, before they were removed; plugins are native Rust libraries now.

This is a design, not documentation. It answers the owner's request of 2026-12-01 to give Gnoblin's plugin runtimes the
services Quickshell ships as modules. Gnoblin facts were read from `main` at `add273e4d`. Quickshell facts come from its
type pages for v0.3.2. The owner's answers to the questions are in [section 5](#5-questions-for-the-owner), and Phase 1
is being built from it.

## Recommendation in brief

This is judgement, argued in [the recommendation](#35-recommendation).

- Add a third library, `libgnoblin-services.so.1`, beside std. It serves the catalog namespace `gnoblin.services` through
  the object protocol and depends on the core only. TypeScript, Python and Rust get it from the generator, as they get std.
- Clients of system services (PipeWire, MPRIS, UPower, NetworkManager, BlueZ, generic D-Bus, files) run inside the
  library. Each backend has one worker thread at process scope, so its connection outlives plugin generations.
- Services that must own a bus name (the notification server, the StatusNotifierItem watcher) run in the existing
  services role, the process that already owns polkit, keyring and ScreenSaver. The library is their client.
- Phase 1 is the library itself plus battery (UPower). It is the smallest service that proves the whole path. Audio,
  media players, notifications and the tray follow, in that order.

## 1. Inventory

### 1.1 Quickshell modules against Gnoblin's plugin API

Coverage counts the three catalogs (`crates/gnoblin-core-abi/schema`, `crates/gnoblin-std-abi/schema`,
`crates/gnoblin-schema/schema`) and the runtimes. Python and Rust plugins can always use their own D-Bus or file
libraries. The gap is one shared implementation, and TypeScript, which "has no files, no network, no `setTimeout` and no
packages" (an old docs page).

| Quickshell module          | What it exposes (type pages)                                                                         | Gnoblin           | Where, or what is missing                                                     |
| -------------------------- | ---------------------------------------------------------------------------------------------------- | ----------------- | ----------------------------------------------------------------------------- |
| [Quickshell][qs]           | `PanelWindow`, `PopupWindow`, `ShellScreen`, `DesktopEntries`, `SystemClock`, `PersistentProperties` | Partly            | Canvases (`ui.toml`), `outputs`, `keep_state`; no desktop-entry index         |
| [Bluetooth][bt]            | `Bluetooth`, `BluetoothAdapter`, `BluetoothDevice`: power, discover, pair, connect, battery          | No                | Nothing                                                                       |
| [DBusMenu][dbm]            | `DBusMenuHandle`, `DBusMenuItem`: a menu another program exports                                     | No                | The appmenu address is on the window node, not the core `client`              |
| [Hyprland][hypr], [I3][i3] | That compositor's IPC: monitors, workspaces, events                                                  | Not applicable    | Gnoblin's own model replaces compositor IPC                                   |
| [Io][io]                   | `Process`, `FileView`, `JsonAdapter`, `Socket`, `SocketServer`, `SplitParser`, `IpcHandler`          | Partly            | `processes` (`process.toml`); no files, sockets, line streams or IPC handlers |
| [Networking][net]          | `Networking`, `NetworkDevice`, `WifiDevice`, `Network`: connect, forget, connectivity                | No                | Nothing                                                                       |
| [Greetd][greetd]           | `Greetd`: log a user in from a greeter                                                               | No                | Gnoblin runs as the session, not as a greeter                                 |
| [Mpris][mpris]             | `MprisPlayer`: track metadata, position, play, pause, seek, raise                                    | No                | Nothing                                                                       |
| [Notifications][notif]     | `NotificationServer`, `Notification`: a notification daemon                                          | No                | No `org.freedesktop.Notifications` anywhere in the tree                       |
| [Pam][pam]                 | `PamContext`: any PAM conversation                                                                   | Partly            | `lock.authenticate` only, through the compositor's PAM check                  |
| [Pipewire][pw]             | `PwNode`, `PwNodeAudio` (volume, mute, channels), default sink and source, links                     | No                | The privacy agent reads PipeWire but publishes only on D-Bus                  |
| [Polkit][polkit]           | `PolkitAgent`, `AuthFlow`: a plugin-drawn polkit dialog                                              | Partly, by design | The compositor draws it; a plugin observes or declines                        |
| [SystemTray][tray]         | `SystemTray`, `SystemTrayItem`: StatusNotifierItem icons and menus                                   | No                | Nothing                                                                       |
| [UPower][upower]           | `UPower`, `UPowerDevice`, `PowerProfiles`                                                            | No                | Session verbs (suspend, power off) exist; battery does not                    |
| [Wayland][wl]              | Layer shell, toplevels, idle, session lock, screencopy, blur                                         | Yes               | `clients`, `idle`, `lock`, std `scene` views, style blur                      |
| [Widgets][widgets]         | `IconImage`, `ClippingRectangle`, wrappers                                                           | Partly            | std `ui` toolkit; `icon` draws theme icons only, no raster image              |
| [WindowManager][wm]        | `Windowset`, `WindowsetProjection` over `ext-workspace-v1`                                           | Yes               | std `workspace`; `ext-workspace-v1` is served to clients                      |

Sources for the Gnoblin column:

- The toolkit's paint operations are `rect`, `line`, `text`, `icon`, clips and opacity groups
  (`crates/gnoblin-std-abi/schema/ui.toml:60`). There is no image operation, so album art, notification images and tray
  pixmaps cannot be drawn today.
- The launcher is a command entry (`crates/gnoblin-std-abi/schema/plugin.toml:347`). Nothing indexes desktop entries.
- `appmenu_service` and `appmenu_path` are on the compositor's window node (`crates/gnoblin-schema/schema/tree/window.toml:143`)
  but not in `crates/gnoblin-core-abi/schema/client.toml`.
- `gnoblinctl plugin` has `list` and `plugin call`, which lets a script call a plugin's export (`crates/gnoblinctl/src/cli.rs:393-425`).
- Polkit: "There is no way to allow a request and none to read or give a secret" (`dialogs.toml:6`).

### 1.2 Gnoblin's session services and compat layers

The services role is a separate process and an IPC client of the compositor (`crates/gnoblin-services-role/src/lib.rs`). Its
agents own D-Bus names. A plugin reaches their state only where the compositor publishes it in its graph.

| Piece                                       | Holds                                                | Can a plugin reach it?                                                                                 |
| ------------------------------------------- | ---------------------------------------------------- | ------------------------------------------------------------------------------------------------------ |
| `gnoblin-service-polkit`                    | polkit `BeginAuthentication` requests                | Yes: `gnoblin.authentication` and `dialogs` (observe, decline). Off by default (`[auth] polkit-agent`) |
| `gnoblin-service-keyring`                   | The Secret Service store                             | Passphrase prompts only, as `secret` dialog requests. Never a secret                                   |
| `gnoblin-service-location`                  | GeoClue `AuthorizeApp`                               | No: `dialog_kind` is `consent`, `secret` or `auth` (`dialogs.toml:16`)                                 |
| `gnoblin-service-screensaver`               | `Inhibit` cookies, as compositor idle holds          | The count only, as `idle.inhibitors`; not who holds them                                               |
| `gnoblin-service-sessionidle`               | `org.gnoblin.SessionIdle`                            | Same source as core `idle`, which a plugin has                                                         |
| `gnoblin-service-privacy`                   | Microphone or camera in use, from the PipeWire graph | No. It is served as `org.gnoblin.Privacy` on D-Bus only                                                |
| `gnoblin-services-role::power`              | logind power verbs                                   | Yes: the `session` verbs                                                                               |
| `gnoblin-service-core` slots                | `slot_*` provider of each capability                 | No: they are in the `gnoblin` wire namespace, not `gnoblin.model`                                      |
| `xdg-desktop-portal-gnoblin`                | Portal backends; Settings from the `settings` object | Settings via `gnoblin.appearance`; Notification portal is not served                                   |
| `gnoblin-pipewire-export`                   | Video streams of granted ScreenCasts                 | No audio state; not reusable for volume                                                                |
| `compat/*-dbus-*`                           | DisplayConfig, IdleMonitor, Introspect               | They re-serve compositor state the plugin already has                                                  |
| `compat/*-dconf-*`, `*-qt-*`, `*-xsettings` | Appearance values for toolkits                       | `gnoblin.appearance` reads and overrides them                                                          |

Appearance is out of scope here: the core catalog has `gnoblin.appearance`, with a colour-scheme event.

### 1.3 Findings that shape the design

- an old docs page says "Native notifications ... are optional" and tells Mako users to turn them off. No
  notification daemon exists in the tree, so the page is wrong today. Phase 4 makes it true or the page must change.
- A plugin that attaches std registers std's window manager, portal UI and config observer
  (`crates/gnoblin-std-impl/src/events.rs:340`, `providers.rs:245`). Serving services from std would change the policy of a
  core-only plugin that only wanted a volume slider.
- std's `object_api` takes a namespace (`crates/gnoblin-std-dyn/src/library.rs:252`). The runtimes send every namespace
  that is not `gnoblin.model` to std (`crates/gnoblin-runtime-js/src/object_native.rs:44`). The sdkgen knows two
  namespaces by name (`crates/gnoblin-sdkgen/src/objects.rs:38`).
- `zbus` is already linked into `libgnoblin-core` through the services role (`crates/gnoblin-core-impl/Cargo.toml:57`).
  Only `gnoblin-pipewire-export` and `gnoblin-service-privacy` may link `pipewire` (`xtask/src/deps.rs:879`).
- `gnoblin-service-testkit` starts a private `dbus-daemon` per test. The tests of five crates already use it.
- Bingux, the owner's desktop on Gnoblin, gets these services from a vendored Quickshell
  (`~/dev/bingux-os/packages/bingux-shell/quickshell/src/services/`: greetd, mpris, notifications, pam, pipewire,
  status_notifier, upower). It runs `bingux-statusd` for microphone owners and the volume OSD.
- The crate name `gnoblin-services` was taken by the services role. A new library family needs either other names or a
  rename of that crate.

## 2. Gaps, ranked by how often a bar needs them

| Rank | Gap               | What a bar needs                                                     | Backend                                              | Reuse                                                                  |
| ---- | ----------------- | -------------------------------------------------------------------- | ---------------------------------------------------- | ---------------------------------------------------------------------- |
| 1    | Audio             | Default output and input: volume, mute; device list; per-app streams | PipeWire (+ WirePlumber metadata)                    | Privacy agent's registry fold (`gnoblin-service-privacy/src/model.rs`) |
| 2    | Media players     | Title, artist, art, play/pause, next, position                       | MPRIS on the session bus                             | Nothing                                                                |
| 3    | Notifications     | Be the daemon; list, act on, dismiss                                 | Own `org.freedesktop.Notifications`                  | Keyring's name policy, `keep_state`                                    |
| 4    | System tray       | Items, icons, activate, menus                                        | Own `org.kde.StatusNotifierWatcher`; DBusMenu client | Appmenu address for global menus                                       |
| 5    | Battery and power | Percentage, charging, time left, profile                             | UPower, power-profiles-daemon                        | Session power verbs                                                    |
| 6    | Network           | Connected or not, Wi-Fi strength, connect                            | NetworkManager                                       | Nothing                                                                |
| 7    | Bluetooth         | Power, connected devices, battery                                    | BlueZ                                                | Nothing                                                                |
| 8    | Io                | Read and watch a file, a Unix socket, any D-Bus call                 | Files, sockets, D-Bus                                | Plugin host's debounced watcher (`gnoblin-plugin-host/src/watch.rs`)   |
| 9    | Privacy indicator | Microphone or camera in use                                          | `org.gnoblin.Privacy`                                | The agent exists; only the catalog surface is missing                  |
| 10   | Greeter and PAM   | Log in, check a password                                             | greetd, PAM                                          | `gnoblin-lock-auth` (lock only)                                        |

Two cross-cutting gaps sit under several services:

- A raster image paint operation in std's `ui`. Media art, notification images and tray pixmaps need it. It is std's
  change and should land before Phase 3.
- A desktop-entry index (app name, icon, `StartupWMClass`) maps a bus name or app id to an icon. Notifications, MPRIS and
  the tray all want it, and so would a dock or a launcher.

Greetd and general PAM are not recommended. Gnoblin is the session, not a greeter, and the dialogs design deliberately
keeps passwords away from plugin code. A greeter is a product decision of its own.

## 3. Architecture options

### 3.1 Where the implementation lives

**A. A new library, `libgnoblin-services.so.1`, beside std.** It serves `gnoblin.services` through the object protocol
and depends on the core only.

- For: the arrow still points down, and a core-only plugin can use audio without mapping std.
- For: one Rust implementation; the generator gives all three languages; the reference gets its own section.
- For: zbus and PipeWire stay out of std, and the library is built and packaged optionally.
- Against: plumbing for a third library. That is a SONAME, an ABI crate with locks, runtime routing by namespace, two
  sdkgen tables, a Rust SDK crate, packaging, `abi-check`, `dist-check` and deps rules.
- Against: property bindings (`properties.toml`) track reads of the core and std only, so they must learn a third library.

**B. Inside libgnoblin-std, as a second namespace.** Separate crates, linked into the std `.so`.

- For: runtime routing already sends a non-core namespace to std; little plumbing.
- Against: attaching std registers std's providers, so a core-only plugin changes policy. A provider-free attach path
  fixes it, but then std is a library that is sometimes not std.
- Against: std grows zbus and libpipewire for every std plugin. Moving it out later is a breaking change.

**C. Inside the core, as `gnoblin.model` modules.** The precedent is `process`.

- For: no new library; every plugin has it.
- Against: the invariant test in `ARCHITECTURE.md` ("can a complete tiling plugin be written without it? If yes, it belongs
  in std") puts it outside the core. The core is the compositor library and would grow a PipeWire client.

**D. Session services own everything; a thin catalog surface mirrors it.** The services role connects to UPower,
PipeWire and the rest and publishes objects into the compositor graph, as `settings` and `idle` are published.

- For: one connection per session; `gnoblinctl` and the recovery panel could read battery too.
- Against: every field is written three times (wire schema and lock, compositor publish code, core model class).
- Against: the compositor becomes a relay for media metadata and volume traffic it has no use for.
- Against: the compositor publishes its own state today; no agent publishes objects into the graph.

**E. Per-runtime packages.** TypeScript host functions, Python `dbus-next`, Rust `zbus`.

- For: quickest for one language.
- Against: three implementations with three behaviours, which the owner's rule rules out.

### 3.2 Process and thread model

Two models apply, chosen per service by one rule: **does the service have to own a well-known bus name or a singleton
registration?**

- **No: a client.** PipeWire, MPRIS, UPower, NetworkManager, BlueZ, DBusMenu, generic D-Bus and files. The library runs
  it in the plugin's process.
- **Yes: a daemon.** `org.freedesktop.Notifications` and `org.kde.StatusNotifierWatcher`. The services role owns the
  name, beside the polkit, keyring and ScreenSaver agents.

Clients inside the library work like this:

- A backend starts on the first read of its service object. A plugin that never touches audio never connects to PipeWire.
- One D-Bus thread holds the session and system bus connections. A PipeWire service would get one thread for its main loop.
- A backend folds events into a model (as the privacy agent's `Tracker` does). It posts one coalesced change per turn to
  the plugin thread through the core's poster, the mechanism behind `gnoblin.post` and Rust's `Poster`.
- The backend lives at process scope. Objects a plugin holds are per-generation handles over that model, and `id` stays
  stable across generations.
- A call that changes something (set a volume, play) returns a core `operation`, which the catalog may name across
  namespaces (`crates/gnoblin-sdkgen/src/objects.rs:58`). Only the core makes and settles operations, so the library asks
  it through two guest functions of the core's table, `operation_begin` and `operation_finish`
  (`gnoblin_core::private`, `contributing/abi-compatibility.md`). An operation settles once. One the library has not
  settled when its generation ends fails with `cancelled`, so a plugin that waits for it is never left waiting.

Daemons in the services role work like this:

- The role requests the name with `DO_NOT_QUEUE` and never takes it from another owner. This is the keyring's rule
  (`docs/guides/desktop-services.md`).
- The name is claimed only after a plugin asks (`notifications.serve`, `tray.serve`), or when config says so. Once claimed
  it is held until the session ends or a plugin calls `stop`. A reload or a crash of the plugin never releases it.
- For notifications, the role also serves a Gnoblin interface, `org.gnoblin.Notifications1`, which the library uses to list
  notifications, invoke actions and dismiss them. `org.gnoblin.Privacy` and `org.gnoblin.SessionIdle` are the precedents.
- For the tray, no private interface is needed. The watcher's own `RegisteredStatusNotifierItems` property is the list,
  so the library also works with another desktop's watcher (Waybar's or KDE's).
- The tray **host** registration belongs to the process that draws the tray, so the library registers it. While no plugin
  draws a tray, applications must not think one exists, or they hide their windows "to the tray".

What a reload or hot swap does to each piece:

| Piece                                               | Reload in one process                                             | Isolated plugin crash and restart               | Staged generation (init not yet committed)                   |
| --------------------------------------------------- | ----------------------------------------------------------------- | ----------------------------------------------- | ------------------------------------------------------------ |
| Client subscriptions (PipeWire, MPRIS, UPower, ...) | Kept; the new generation reads the current model at once          | Lost; reconnect and re-read                     | Reads allowed                                                |
| Calls that change something                         | An operation of the retired generation completes but tells nobody | Lost with the process                           | Held until takeover, dropped on abandon, as `processes` does |
| Listeners and signals                               | Removed with the old generation (existing machinery)              | Lost                                            | Told from takeover                                           |
| `org.freedesktop.Notifications`                     | Untouched: the services role owns it                              | Untouched; open notifications are still listed  | Not affected                                                 |
| `org.kde.StatusNotifierWatcher`                     | Untouched                                                         | Untouched                                       | Not affected                                                 |
| Tray host registration                              | Kept: it is the library's connection                              | Dropped with the process, then registered again | Registered at takeover                                       |
| Generic D-Bus names a plugin requests               | Released with the generation that requested them                  | Released by the bus                             | Requested at takeover                                        |

The alternative is the library owning the names at process scope. A reload is then seamless, which is how
[Quickshell's `keepOnReload`][qs-notif-server] works. The cost is a gap after a crash of the plugin host or the
compositor.

Mako and dunst ship D-Bus activation files for `org.freedesktop.Notifications`, so the bus starts one of them in that gap
and it keeps the name. [Astal's notifd][astal-notifd] meets the same race differently: the first instance becomes the
daemon and later instances proxy to it.

### 3.3 Naming

The owner's new names are `"gnoblin"` and `"gnoblin/std"` in TypeScript, `gnoblin.std` in Python and `gnoblin::std` in
Rust. The services library follows them, one module per service:

| Language   | Package                                                         | One service                                      | Getting the service object            |
| ---------- | --------------------------------------------------------------- | ------------------------------------------------ | ------------------------------------- |
| TypeScript | `"gnoblin/services"`                                            | `import { Audio } from "gnoblin/services/audio"` | `Audio.get()`, as std's `Scene.get()` |
| Python     | `gnoblin.services`                                              | `from gnoblin.services.audio import Audio`       | `Audio.get()`                         |
| Rust       | `gnoblin::services` (feature `services` of the `gnoblin` crate) | `use gnoblin::services::audio::Audio`            | `Audio::get(g)?`                      |

Modules: `audio`, `media`, `notifications`, `tray`, `power`, `network`, `bluetooth`, `privacy`, `files`, `dbus`. The
catalog namespace is `gnoblin.services`, with one file per module and one lock per file, as the core does.

Crates follow std's pattern: an ABI crate, an impl crate (the `cdylib`) and an SDK crate. The SDK crate's natural name,
`gnoblin-services`, belongs to the services role today. Renaming the role crate to `gnoblin-services-role` touches three
manifests and four `use` sites. The alternative is a different stem, with names that do not match the import path.

### 3.4 Dependencies and build options

| Dependency                             | Used by             | Build-time option              | Without it                                                   |
| -------------------------------------- | ------------------- | ------------------------------ | ------------------------------------------------------------ |
| `zbus` (workspace)                     | Every D-Bus service | Feature `dbus`, default on     | Those services read `available: false`, reason `unsupported` |
| `pipewire` 0.10 (already in the tree)  | `audio`             | Feature `pipewire`, default on | `audio.available` is false                                   |
| `async-io`, `futures-lite` (workspace) | The D-Bus thread    | With `dbus`                    | Not built                                                    |
| A desktop-entry and icon lookup        | Phases 3 to 5       | None                           | Icons fall back to the name an app sends                     |

Rules to change, each a reviewed line:

- Add `gnoblin-services-impl` to `PIPEWIRE_LINKERS` in `xtask/src/deps.rs`.
- Add an `impl-sealed` rule so that no crate links the impl as a Rust library, as for std.
- Make `dist-check` treat the third library as it treats std.

At run time, every service is optional. A missing daemon (no BlueZ, no UPower) makes that service read
`available: false` with a reason, and its events start when the daemon appears (`NameOwnerChanged`). The library itself is
an optional package; a plugin that imports it on a system without it gets the loader's "not installed" error.

### 3.5 Recommendation

Judgement, not fact:

1. **Option A**, a third library. B is cheaper today, but it either changes a core-only plugin's policy or makes std two
   things. Moving out of std later would break every import. C breaks a stated invariant. D triples the cost of every
   field. E contradicts the owner's rule.
2. **Clients in the library at process scope; name owners in the services role.** This puts "Gnoblin owns session
   services" where AGENTS.md puts it. It avoids the activation race, and needs no compositor or wire-schema change for any
   service.
3. **Gnoblin owns no presentation.** The notification daemon stores, expires and routes; the plugin draws. With no plugin
   serving, the name is not claimed, so Mako keeps working.
4. **Fix an old docs page now**, independent of this plan. It describes a feature that does not exist.

The main alternative worth keeping open is B as a stepping stone, if the plumbing for A is judged too large before any
service exists. If so, it needs a provider-free attach in std, and the import paths must already be `"gnoblin/services/*"`
so that the later move changes no plugin.

## 4. Phased plan

Every phase has:

- catalog files under `crates/gnoblin-services-abi/schema/`;
- Rust in `crates/gnoblin-services-impl`;
- generated bindings, with no hand-written per-language code;
- `example.typescript`, `example.python` and `example.rust` on the service object;
- a CHANGELOG entry and a guide page.

Sizes are rough lines of Rust, TOML and tests, excluding generated code.

### Phase 1: the library and battery

The smallest useful slice. UPower's display device is a handful of properties on the system bus, so the phase is mostly
the plumbing every later phase reuses.

Plumbing:

- `gnoblin-services-abi`: namespace, `abi.lock`, object table export.
- `gnoblin-services-impl`: `cdylib`, SONAME `libgnoblin-services.so.1`, attach per generation with no providers.
- Runtime routing by namespace in `gnoblin-runtime-js/src/object_native.rs`, `gnoblin-runtime-python/src/object_native.rs`
  and the plugin host's library finder (`gnoblin-plugin-host/src/std_library.rs` generalised).
- sdkgen: `stem_of` and `crate_path_of` learn `gnoblin.services`; `data/js` package entry; Rust SDK module behind the
  `services` feature.
- The backend frame: the D-Bus thread, the per-turn change post, `available` and `reason`, and staged-generation holds.
- xtask rules, packaging of the `.so`, and `/reference/services/<class>` on the site.

API sketch, in the catalog's form:

```toml
# crates/gnoblin-services-abi/schema/power.toml
# The `power` module of `gnoblin.services`: the battery and the power profile, from UPower and power-profiles-daemon.
namespace = "gnoblin.services"
version = "0.2.0"
title = "Power"

# What the battery is doing, as UPower's `State` says.
[[enum]]
name = "battery_state"
since = "0.2.0"
values = ["unknown", "charging", "discharging", "empty", "fully-charged", "pending-charge", "pending-discharge"]

# The session's battery and power profile. One exists for each generation; it connects the first time it is read.
[[object]]
name = "power"
since = "0.2.0"
kind = "service"

# False until UPower answered, and while it is not on the system bus.
[[object.property]]
name = "available"
type = "bool"
since = "0.2.0"
readonly = true

# Why `available` is false: `not-running`, `unsupported` (built without D-Bus) or empty.
[[object.property]]
name = "reason"
type = "string"
since = "0.2.0"
readonly = true

# True while the system runs on battery (UPower `OnBattery`).
[[object.property]]
name = "on_battery"
type = "bool"
since = "0.2.0"
readonly = true

# Whether a battery is present at all (the display device's `IsPresent`).
[[object.property]]
name = "has_battery"
type = "bool"
since = "0.2.0"
readonly = true

# Charge of the combined batteries, 0 to 100.
[[object.property]]
name = "percentage"
type = "double"
since = "0.2.0"
readonly = true
range = [0, 100]
unit = "percent"

[[object.property]]
name = "state"
type = "enum:battery_state"
since = "0.2.0"
readonly = true

# Seconds until empty while discharging, or until full while charging; absent when UPower does not know.
[[object.property]]
name = "time_left"
type = "double"
since = "0.2.0"
optional = true
readonly = true
unit = "s"

# One of the readings above changed. Told once per turn, from the turn after UPower said so.
[[object.signal]]
name = "changed"
since = "0.2.0"
```

Power profiles (`profile`, `set_profile`) can join in this phase or the next; they are one more system-bus object.

Tests:

- Unit tests of the fold: UPower property maps into `power` values, the state enum, an absent time.
- E2E on a private system bus (`gnoblin-service-testkit::Bus`):
    1. A fake `org.freedesktop.UPower` serves a display device.
    2. A headless compositor runs a TypeScript, a Python and a Rust example plugin, which log `percentage`.
    3. The fake changes the charge, and each plugin logs `changed` with the new value.
    4. The test reloads the plugin. The new generation reads the value at once and no D-Bus reconnect is seen.
    5. The fake leaves the bus and `available` goes false.
- The `modular` test runs the new example in three languages, as it runs the other examples.
- A test that a core-only plugin using `power` does not register std's window manager.

Docs: `docs/guides/battery.md` ("Show the battery in your plugin"); `ARCHITECTURE.md` codemap entry for the library;
`contributing/sdk-generator.md` (a third namespace); the reference section.

Size: plumbing 1,500 to 2,500; power 800 including tests.

### Phase 2: audio and the privacy indicator

Status: built (lane ServicesP2). `audio` and `privacy` are in the catalog and the library, example 41 runs them in three
languages, and `docs/guides/audio.md` teaches them. Two changes from the sketch below:

- `default_changed` carries the direction that changed.
- The change events of `volume`, `muted` and `channels` are the protocol's property events (`volumeChanged`), not signals of
  their own.

No session manager runs in the E2E test: the test writes `default.audio.sink` itself.

```text
audio (service)                          gnoblin/services/audio
  available: bool, reason: string                                readonly
  default_output: object:audio_device, optional                  readonly
  default_input: object:audio_device, optional                   readonly
  devices: list<object:audio_device>                             readonly   sinks and sources, not monitors
  streams: list<object:audio_stream>                             readonly   playback and capture streams of apps
  set_default(device: object:audio_device) -> object:gnoblin.model.operation
  signals: device_added(device), device_removed(device), stream_added(stream), stream_removed(stream), default_changed
audio_device (handle)
  id: uint (PipeWire node id), name: string, description: string, direction: enum:audio_direction (output|input)
  volume: double, range [0, 1.5], writable   mean of the channel volumes, cubic as wpctl shows
  muted: bool, writable
  channels: list<double>                     per-channel volume, writable through set_channels
  signals: volume_changed, muted_changed, removed
audio_stream (handle)
  id, app_name, app_id, icon_name, direction, volume, muted (writable), target: object:audio_device, optional
privacy (service)                        gnoblin/services/privacy
  available, microphone_in_use: bool, camera_in_use: bool; signal changed
```

- The backend folds the PipeWire registry as `gnoblin-service-privacy`'s `Tracker` does. Default devices come from the
  `default` metadata object that WirePlumber writes, and a write sets the `default.configured.*` keys.
- Volume writes go to the node's `Props` (`channelVolumes`, `mute`), as `wpctl set-volume` does.
- Peak meters are left out: their rate does not suit the object protocol. They can come later as a sampled property.
- `privacy` is a client of `org.gnoblin.Privacy`, so the plugin sees what the services role already computes.
- Tests: fold unit tests; an E2E gated on the `pipewire` binary, using a private `PIPEWIRE_RUNTIME_DIR`, a minimal daemon
  and two null sinks. The test sets the volume from a plugin, reads it back with `pw-dump`, switches the default and expects
  `default_changed`. Privacy E2E with a fake `org.gnoblin.Privacy` on a private bus.
- Docs: `docs/guides/audio.md`; replace the `wpctl` key bindings in `docs/recipes/complete-starter-config.md:87` only if
  the API version is shorter.
- Size: 2,000.

### Phase 3: media players (MPRIS)

Status: built (lane ServicesP3), except album art. `media` and `media_player` are in the catalog and the library
(`media/mod.rs`, the client in `media/mpris.rs`), example 42 runs them in three languages against two fake players on a
private session bus, and `docs/guides/media-players.md` teaches them. Changes from the sketch below:

- `active_changed`, `playback_changed` and `position_changed` are the protocol's property events of `active`, `playback` and
  `position`, not signals of their own; the catalog cannot give a signal the name of a property's event. `track_changed` and
  `removed` are signals.
- `loop_state` can be written like `volume` and `shuffle`.
- `length` is absent when the player gave none (an optional double: Rust `Option<f64>`, TypeScript `number | undefined`, Python
  `float | None`; the generators read an `optional` scalar of a handle as absent, as they always did an object).
- Position: the client reads `Position` when it reads a player and sets the clock again only when the player's state or rate
  changed, or its position is more than a second from the clock's; `Seeked` sets it. `position_changed` tells when the clock
  was set again, not as time goes by.

**Open prerequisite: std's image paint operation, for album art.** std's UI has no image paint operation today
(`paint_kind` has rect, line, text, icon, clips and opacity), and this phase does not add one. `art_url` is exposed as the
player gave it, and the guide shows the title, the artists and the controls and no art. Drawing the art waits for that
operation.

```text
media (service)                          gnoblin/services/media
  available, players: list<object:media_player>, active: object:media_player, optional
  signals: player_added(player), player_removed(player), active_changed
media_player (handle)
  bus_name, identity, desktop_entry, playback: enum:playback_state (playing|paused|stopped)
  title, artist (list<string>), album, art_url, length (s, optional), position (s, readonly; see below)
  can_play, can_pause, can_seek, can_go_next, can_go_previous, can_raise
  volume (writable when the player allows), loop_state (enum), shuffle (bool, writable)
  play(), pause(), toggle(), stop(), next(), previous(), seek(offset_s), set_position(s), raise() -> operation
  signals: track_changed, playback_changed, position_changed, removed
```

- `position` is computed from the last `Position` read and the `Seeked` signal, so the library does not poll. A plugin that
  draws a progress bar redraws on its own timer.
- `active` is the player that last started playing. That is a convention, not MPRIS; the plugin may ignore it.
- Tests: E2E with two fake `org.mpris.MediaPlayer2.*` services on a private session bus. Check metadata, play from a
  plugin, `Seeked`, a player leaving, and `active` moving.
- Docs: `docs/guides/media-players.md`. Size: 1,500.

### Phase 4: notifications

Status: built (lane ServicesP4). The agent is `crates/gnoblin-service-notifications`, the library is `notifications/` in
`gnoblin-services-impl`, example 43 runs it in three languages, and `docs/guides/notifications.md` teaches it. Changes from
the sketch below:

- `image()` returns the bytes at once (a PNG for `image-data`, the file for `image-path`), not an operation: a guest library's
  core operation carries no value, so the client fetches the image when the notification arrives.
- The private interface also has `State()` and `StateChanged(serving, owner)`, which the library reads `serving` and `owner`
  from, and the specification's interface also sends `NotificationReplied`, which `reply` needs.
- The service has `available` and `reason` as the other services do, and `serve` takes its options as an optional record.
- The agent starts with the services role in every mode and holds the private name; the configuration is read on a thread
  and applied later (`on` claims the name, `off` gives it back), so `serve` works before the configuration is accepted.
- **ActivationToken: not minted.** `from_launcher` of the window node is set only for tokens the privileged launcher asked
  for, and a plugin's `launches` tokens are its own keys. No channel lets a plugin obtain an `xdg_activation_v1` token the
  compositor accepts for the invoking click, so `invoke` sends an empty token and the agent forwards a non-empty one when
  given. A new channel (a privileged `request` for a token) would close the gap; none was invented.

Services role:

- A new agent crate, `gnoblin-service-notifications`, implementing the [Desktop Notifications
  Specification][notif-spec] 1.2: `Notify`, `CloseNotification`, `GetCapabilities`, `GetServerInformation`,
  `NotificationClosed`, `ActionInvoked`, `ActivationToken`.
- It also serves `org.gnoblin.Notifications1` for the library: `Serve(capabilities)`, `Stop()`, `List()`,
  `InvokeAction(id, key, token)`, `Dismiss(id)`, `Reply(id, text)`, `Image(id) -> ay`, and the signals `Added`, `Replaced`,
  `Closed`.
- The private interface refuses callers that run in a sandbox, as the portal backend identifies them.
- Config: `[notifications] server`, with values `auto` (claim when a plugin calls `serve`; the default), `on` and `off`.
  This follows `[keyring] enabled` and `[auth] polkit-agent` in `crates/gnoblin-config/schema/config.toml`.

Library:

```text
notifications (service)                  gnoblin/services/notifications
  serving: bool, readonly          true while Gnoblin owns the name for this session
  owner: string, readonly          the bus name's owner when it is not Gnoblin (mako, dunst), else empty
  open: list<object:notification>, readonly
  serve(options: object:server_options) -> operation      claims the name; refused with `busy` and the owner
  stop() -> operation
  signals: added(notification), replaced(notification), closed(notification, reason: enum:close_reason)
server_options (record)
  actions, body_markup, body_hyperlinks, body_images, icon_static, persistence, inline_reply: bool (each optional, false)
notification (handle)
  id: uint, app_name, app_icon, desktop_entry, summary, body, urgency: enum:urgency (low|normal|critical)
  actions: list<object:notification_action>, has_image: bool, image() -> operation (bytes)
  expire_ms: double (-1 server default, 0 never), resident, transient: bool, hints: list<string> (names only)
  invoke(action_key) -> operation, dismiss() -> operation, reply(text) -> operation
  signals: replaced, closed(reason)
```

- Expiry runs in the services role, so a notification still expires while the plugin reloads.
- `ActivationToken` needs a token the compositor accepts for the invoking click. Whether the plugin can mint one today must
  be checked; the window node's "launcher minted" flag (`tree/window.toml:91`) suggests a trusted connection can.
- Notifications that arrive while no generation is attached are kept, and the next generation reads them in `open`.
- Tests: a private session bus, the services role agent and a `Notify` client.
    - A plugin `serve`s, receives `added`, invokes an action, and the client receives `ActionInvoked`.
    - Reload the plugin with a notification open. `NameHasOwner` holds throughout and the new generation lists it.
    - With `serve` never called, the name stays free.
    - With another owner present, `serve` fails `busy` and names the owner.
- Docs: `docs/guides/notifications.md`; a section in `docs/guides/desktop-services.md` for the config key; fix
  an old docs page.
- Size: 3,000 (agent 1,300, library 900, tests 800).
- Later: the Notification portal backend in `xdg-desktop-portal-gnoblin`, which would feed the same store with a
  trustworthy app id.

### Phase 5: system tray and menus

Services role: `gnoblin-service-tray` owns `org.kde.StatusNotifierWatcher` ([KDE StatusNotifierItem
specification][sni-spec]) under the same `auto | on | off` rule, as `[tray] watcher`.

```text
tray (service)                           gnoblin/services/tray
  available, hosting: bool, items: list<object:tray_item>
  serve() -> operation      registers this process as the StatusNotifierHost
  stop() -> operation
  signals: item_added(item), item_removed(item)
tray_item (handle)
  id, title, category: enum:tray_category, status: enum:tray_status (passive|active|needs-attention)
  icon_name, icon_theme_path, has_pixmap: bool, pixmap(size) -> operation (bytes), tooltip_title, tooltip_body
  item_is_menu: bool, menu: object:menu, optional
  activate(x, y), secondary_activate(x, y), scroll(delta, orientation) -> operation
  signals: changed, removed
menu (handle)                            gnoblin/services/menus: any com.canonical.dbusmenu object
  open(bus_name, path) (static) -> object:menu      also for a window's appmenu address
  root: object:menu_item, refresh() -> operation    calls AboutToShow, then GetLayout
  signal: layout_changed
menu_item (handle)
  id, label, enabled, visible, kind: enum (standard|separator), toggle: enum (none|check|radio), toggled: bool
  icon_name, shortcut: string, children: list<object:menu_item>
  activate() -> operation       sends Event("clicked")
```

- The menu module also serves a global-menu plugin. Expose `appmenu_service` and `appmenu_path` on the core `client`,
  which is a core catalog addition owned by the core.
- Tests:
    - A fake item and a fake menu on a private bus. The item registers, the plugin sees it, `activate` reaches the fake, and
      the menu tree matches `GetLayout`. A click sends `Event`.
    - Reload: the host stays registered.
    - The plugin host dies: the host goes, and the items stay with the watcher.
- Docs: `docs/guides/system-tray.md`. Size: 2,500.

### Phase 6: Io (files, sockets, D-Bus)

```text
files (service)                          gnoblin/services/files
  read_text(path, limit?) -> operation (string), read_bytes(path, limit?) -> operation (bytes)
  write_text(path, text, options: object:write_options) -> operation    atomic by default (write and rename)
  watch(path, listener: object:file_listener) -> object:file_watch      debounced, uses the plugin host's watcher
file_watch (handle): path, alive; cancel(); signals changed, removed
socket (handle)                           Unix stream sockets only
  connect(path) (static) -> object:socket; write(bytes|string) -> operation; close()
  signals: line(text) when line mode is on, data(bytes), closed(reason)
dbus (service)                           gnoblin/services/dbus
  call(bus: enum (session|system), destination, path, interface, method, signature, args: string (JSON)) -> operation
  get_property(...), set_property(...) -> operation
  subscribe(bus, sender?, path?, interface?, member?) -> object:dbus_subscription    signal: message(args JSON)
  watch_name(bus, name) -> object:name_watch      signals: appeared(owner), vanished
```

- JSON with an explicit D-Bus signature is how values cross. The catalog has no variant type, and adding one is a larger
  change than this phase.
- Reads and writes return operations and never block the plugin thread. Sizes are bounded as `processes` bounds captures.
- Files run with the user's permissions. The plugin is trusted; nothing here is offered to applications.
- Tests: unit tests for bounds and atomic write; a watch test on a temporary directory; a D-Bus E2E calling a fake on a
  private bus from all three languages.
- Docs: `docs/guides/files-and-dbus.md`. Size: 2,000.

### Phase 7: network

```text
network (service)                        gnoblin/services/network
  available, connectivity: enum (unknown|none|portal|limited|full), wifi_enabled (writable)
  primary: object:network_connection, optional
  devices: list<object:network_device>
network_device (handle): interface, kind (enum: wifi|ethernet|...), state (enum), networks (Wi-Fi only)
  scan() -> operation, disconnect() -> operation
wifi_network (handle): ssid, strength (0-100), secured, known, active
  connect(password?) -> operation, forget() -> operation
```

- A secured network that NetworkManager has no secret for is connected with the given password. A NetworkManager secret
  agent is not part of this phase.
- Tests: a fake NetworkManager on a private system bus with two access points. Check the strength change, connect, and
  `connectivity`.
- Docs: `docs/guides/network.md`. Size: 2,500.

### Phase 8: Bluetooth

```text
bluetooth (service)                      gnoblin/services/bluetooth
  available, powered (writable), discovering, adapters, devices: list<object:bluetooth_device>
  start_discovery() / stop_discovery() -> operation
bluetooth_device (handle): address, name, icon_name, paired, trusted, connected, battery (percent, optional)
  connect(), disconnect(), pair(), forget() -> operation
```

- Pairing that needs a PIN or a confirmation needs an `org.bluez.Agent1`. It is left to a later phase, with a decision on
  whether the compositor draws that prompt as it draws polkit's.
- Tests: a fake BlueZ on a private system bus. Docs: `docs/guides/bluetooth.md`. Size: 1,800.

### Not planned

- **Greetd.** Gnoblin is the session, not the greeter.
- **General PAM, and a plugin-drawn polkit dialog.** The dialogs design keeps passwords out of plugin code
  (`dialogs.toml:6`).
- **Hyprland and I3 modules.** Gnoblin's model is the equivalent.
- **Quickshell's `IpcHandler`.** A `gnoblinctl plugin call` is a separate design about the control socket.

## 5. Questions for the owner

The owner answered on 2026-12-01 ("just pick the best option"); the answers are recorded under each question.

1. Option A or the B stepping stone?
   **Option A**: a third library, `libgnoblin-services.so.1`, serving the namespace `gnoblin.services`.
2. Rename the role crate `gnoblin-services` to `gnoblin-services-role`, so the SDK crate can be `gnoblin-services`?
   **Yes.** The SDK crate is `gnoblin-services`, and a plugin reaches it as `gnoblin::services` (a feature of the `gnoblin`
   crate).
3. Notifications: is `auto` (claim when a plugin serves) the right default, or should it be off until configured?
   **`auto`.** The services role claims `org.freedesktop.Notifications` only when a plugin serves; otherwise Mako or dunst
   keep it.
4. Phase order: battery first as the plumbing slice, or audio first at the cost of a larger Phase 1?
   **Battery first**, audio second, then MPRIS, notifications, the tray, Io, network and Bluetooth.
5. Does the desktop-entry index belong in this library (`gnoblin/services/apps`) or in std beside the launcher?
   **Decided in Phase 3**, with one index only: no second copy beside std's launcher.

## Sources

Quickshell's type pages are linked from the module names in [section 1.1](#11-quickshell-modules-against-gnoblins-plugin-api),
and the [module listing](https://quickshell.org/docs/v0.3.2/types/) holds them all. Other sources: the
[Desktop Notifications Specification][notif-spec], the [StatusNotifierItem specification][sni-spec] and
[Astal's notifd][astal-notifd].

[qs]: https://quickshell.org/docs/v0.3.2/types/Quickshell
[bt]: https://quickshell.org/docs/v0.3.2/types/Quickshell.Bluetooth
[dbm]: https://quickshell.org/docs/v0.3.2/types/Quickshell.DBusMenu
[hypr]: https://quickshell.org/docs/v0.3.2/types/Quickshell.Hyprland
[i3]: https://quickshell.org/docs/v0.3.2/types/Quickshell.I3
[io]: https://quickshell.org/docs/v0.3.2/types/Quickshell.Io
[net]: https://quickshell.org/docs/v0.3.2/types/Quickshell.Networking
[greetd]: https://quickshell.org/docs/v0.3.2/types/Quickshell.Services.Greetd
[mpris]: https://quickshell.org/docs/v0.3.2/types/Quickshell.Services.Mpris
[notif]: https://quickshell.org/docs/v0.3.2/types/Quickshell.Services.Notifications
[qs-notif-server]: https://quickshell.org/docs/v0.3.2/types/Quickshell.Services.Notifications/NotificationServer
[pam]: https://quickshell.org/docs/v0.3.2/types/Quickshell.Services.Pam
[pw]: https://quickshell.org/docs/v0.3.2/types/Quickshell.Services.Pipewire
[polkit]: https://quickshell.org/docs/v0.3.2/types/Quickshell.Services.Polkit
[tray]: https://quickshell.org/docs/v0.3.2/types/Quickshell.Services.SystemTray
[upower]: https://quickshell.org/docs/v0.3.2/types/Quickshell.Services.UPower
[wl]: https://quickshell.org/docs/v0.3.2/types/Quickshell.Wayland
[widgets]: https://quickshell.org/docs/v0.3.2/types/Quickshell.Widgets
[wm]: https://quickshell.org/docs/v0.3.2/types/Quickshell.WindowManager
[notif-spec]: https://specifications.freedesktop.org/notification-spec/latest/
[sni-spec]: https://www.freedesktop.org/wiki/Specifications/StatusNotifierItem/StatusNotifierItem/
[astal-notifd]: https://www.astal.dev/guide/libraries/notifd
