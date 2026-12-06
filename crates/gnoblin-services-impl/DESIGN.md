# libgnoblin-services: design

`libgnoblin-services.so.1` serves the namespace `gnoblin.services`: desktop services a plugin reads, such as the battery
(UPower), audio (PipeWire), media players (MPRIS), the privacy indicator and notifications. `src/lib.rs` says what each
module holds; this file says why the library has the shape it has.

## Why a third library beside std

The services live in a library of their own, on the core alone, and std names nothing of it (`services-beside-std` in
`xtask/src/deps.rs`). The alternatives were rejected:

- **Inside std, as a second namespace.** Attaching std registers std's window manager, portal UI and config observer, so
  a core-only plugin that only wanted a volume slider would change the desktop's policy. std would also link zbus and
  libpipewire for every std plugin, and moving the services out later would break every import.
- **Inside the core.** A complete tiling plugin can be written without a battery reading, so by the rule in
  `ARCHITECTURE.md` it does not belong in the core, and the compositor library would grow a PipeWire client.
- **Published by the session into the compositor's tree.** Every field would be written three times (wire schema,
  compositor publish code, core model class), and the compositor would relay media and volume traffic it has no use for.

The cost is a third ABI crate, SONAME, lock and SDK crate, which the generator and `abi-check` already handle.

## Clients in the library, name owners in the services role

One question decides where a service runs: does it have to own a well-known bus name or a singleton registration?

- **No: a client in the library**, in the plugin's process. UPower, PipeWire and MPRIS are clients.
- **Yes: a daemon in the services role** (`crates/gnoblin-service-notifications` owns `org.freedesktop.Notifications`),
  beside the polkit, keyring and ScreenSaver agents. The library talks to it over a private interface
  (`org.gnoblin.Notifications1`).

A name owned by the plugin's process would be released by every plugin crash or compositor restart. In that gap the bus
starts Mako or dunst through their activation files, and they keep the name. The role holds the name across plugin
reloads and crashes, so notifications survive both, and expiry runs in the role, so a notification still expires on time
while no plugin is attached.

The role requests a name with `DO_NOT_QUEUE` and never takes it from another owner. With `[notifications] server` at
`auto` (the default), it claims the name only when a plugin calls `serve`, so a session where no plugin draws
notifications leaves the name to Mako or dunst. Gnoblin owns no presentation: the daemon stores, expires and routes; the
plugin draws.

## Thread model

- A client starts on the first read of its service. A plugin that never reads audio never connects to PipeWire.
- A client runs at process scope on a thread of the library's own; D-Bus clients share one thread (`src/dbus.rs`).
- The client folds what it hears into one reading. Each generation that reads the service is posted one turn when the
  reading changed, however many changes arrived, and tells its listeners from that turn. The plugin thread never blocks
  on a bus.
- Objects a plugin holds are per-generation handles over the shared reading, so a reload keeps the client and its
  connection, and the new generation reads the current state at once.
- A call that changes something returns a core `operation`. Only the core makes and settles operations, so the library
  asks it through `operation_begin` and `operation_finish` (`gnoblin_core::private`). One the library has not settled
  when its generation ends fails `cancelled`, so a plugin is never left waiting.

## Availability

Every service is optional at build time (features `dbus` and `pipewire`, default on) and at run time. A missing daemon
or a library built without the feature makes the service read `available: false` with a `reason`; it starts when the
daemon appears. The library itself is an optional package.

## Activation tokens

`invoke` on a notification sends an empty activation token. A plugin cannot mint an `xdg_activation_v1` token that the
compositor accepts for the invoking click: tokens the privileged launcher asks for are the only ones a window trusts,
and a plugin's own `launches` tokens are its own keys. The agent forwards a non-empty token when given one. Closing the
gap needs a privileged channel through which a plugin requests a token; none exists.

## Out of scope

- A greeter (greetd): Gnoblin is the session, not the greeter.
- General PAM and a plugin-drawn polkit dialog: passwords stay out of plugin code.
