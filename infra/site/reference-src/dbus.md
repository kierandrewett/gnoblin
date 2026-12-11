# D-Bus interfaces

Gnoblin serves three interfaces on the session bus. They let a program outside Gnoblin's plugins inhibit idle, request a lock, read idle state or learn whether a microphone or camera is in use. A plugin reaches the same state through its own objects. Which interfaces exist depends on the session and its services.

| Interface                     | Object path                                    | Use                                     |
| ----------------------------- | ---------------------------------------------- | --------------------------------------- |
| `org.freedesktop.ScreenSaver` | `/org/freedesktop/ScreenSaver`, `/ScreenSaver` | Inhibit idle, inspect or request a lock |
| `org.gnoblin.SessionIdle`     | `/org/gnoblin/SessionIdle`                     | Read idle state                         |
| `org.gnoblin.Privacy`         | `/org/gnoblin/Privacy`                         | Microphone and camera in use            |

## Screen saver

Use `org.freedesktop.ScreenSaver` to inhibit idle, inspect lock state, or request a lock.

Gnoblin exports this interface on the session bus as `org.freedesktop.ScreenSaver`, at `/org/freedesktop/ScreenSaver` and at `/ScreenSaver`. The service answers from the compositor's idle and lock state. It does not forward calls to another screen saver.

The interface follows the [freedesktop idle-inhibit specification](https://whot.pages.freedesktop.org/xdg-specs/idle-inhibit-spec/latest/re01.html) for `Inhibit` and `UnInhibit`, and the member signatures of the [KDE screen locker's interface](https://github.com/KDE/kscreenlocker/blob/master/dbus/org.freedesktop.ScreenSaver.xml) for the rest. The specification defines no error codes, so the errors below are Gnoblin's own.

| Member                 | Arguments                               | Result            | Errors and behavior                                                                                                                                                      |
| ---------------------- | --------------------------------------- | ----------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| `Inhibit`              | `application: string`, `reason: string` | `cookie: uint32`  | Holds the screen awake until released. A caller may hold 64 inhibits; a 65th is `org.freedesktop.DBus.Error.LimitsExceeded`.                                             |
| `UnInhibit`            | `cookie: uint32`                        | None              | Releases a cookie the caller holds. A cookie nobody holds, or one another caller holds, is `org.freedesktop.DBus.Error.AccessDenied` and changes nothing.                |
| `GetActive`            | None                                    | `active: boolean` | Reports the lock state. It is an error when the compositor publishes no lock object, since nothing reported the state.                                                   |
| `SetActive`            | `active: boolean`                       | `active: boolean` | `true` requests a lock and returns `true` once confirmed; a refused lock is an error. `false` is `org.freedesktop.DBus.Error.NotSupported`, since clients cannot unlock. |
| `Lock`                 | None                                    | None              | Requests a lock. Succeeds only once the compositor confirms the session is locked. A refusal, a failed cover or a timeout is an error.                                   |
| `GetActiveTime`        | None                                    | `seconds: uint32` | Seconds the session has been locked through this service, or `0` when it is not locked.                                                                                  |
| `GetSessionIdleTime`   | None                                    | `seconds: uint32` | Seconds since the last input event. It is an error when the compositor's idle object is missing, rather than reporting `0`.                                              |
| `SimulateUserActivity` | None                                    | None              | `org.freedesktop.DBus.Error.NotSupported`. The compositor does not take simulated activity.                                                                              |

### Signal

| Signal          | Arguments         | Behavior                                                                                                     |
| --------------- | ----------------- | ------------------------------------------------------------------------------------------------------------ |
| `ActiveChanged` | `active: boolean` | Emitted once each time the lock state changes. It is not emitted for a repeat of the state already reported. |

### Inhibit and release

Call `Inhibit` and pass its returned cookie to `UnInhibit` when the activity ends. Run these commands in a terminal; the first prints the cookie and the second releases it after you substitute that value:

```sh
busctl --user call org.freedesktop.ScreenSaver /org/freedesktop/ScreenSaver org.freedesktop.ScreenSaver Inhibit ss example-player "Video playback"
busctl --user call org.freedesktop.ScreenSaver /org/freedesktop/ScreenSaver org.freedesktop.ScreenSaver UnInhibit u COOKIE
```

`application` and `reason` appear only in the service log. The hold is identified by the caller's D-Bus unique name and the cookie. `UnInhibit` only accepts a cookie returned to that same caller.

When a caller leaves the bus, every hold it made is released, so a player that exits without calling `UnInhibit` does not keep the screen awake.

Gnoblin also holds a logind sleep inhibitor and tells plugins what logind says, as signals of the [session object](/reference/core/session). A plugin decides whether to lock: the bundled `idle` plugin locks in both cases unless its block turns that off ([lock before sleep](/guides/lock-screen#lock-before-sleep-and-on-request)).

- `PrepareForSleep` (suspend or hibernate) is `before_sleep`, and the resume is `after_sleep`. The inhibitor is released once no plugin holds a sleep delay and no lock is going up, or shortly before logind's `InhibitDelayMaxSec` runs out.
- `loginctl lock-session` and `unlock-session` for the session's own logind object are `lock_requested` and `unlock_requested`.

### Request a lock

```sh
busctl --user call org.freedesktop.ScreenSaver /org/freedesktop/ScreenSaver org.freedesktop.ScreenSaver Lock
```

A successful method reply means the compositor confirmed the session is locked. Check session lock state through the [session object](/reference/core/session) to read the same state from the desktop side.

### The org.gnome.ScreenSaver name

The service also serves `org.gnome.ScreenSaver` at `/org/gnome/ScreenSaver` on the session bus. Both names answer from the same lock and idle state and share one inhibit table, so a cookie from `Inhibit` on either name is released by `UnInhibit` on either name.

| Member               | Arguments                               | Result            | Errors and behavior                                                                                        |
| -------------------- | --------------------------------------- | ----------------- | ---------------------------------------------------------------------------------------------------------- |
| `Inhibit`            | `application: string`, `reason: string` | `cookie: uint32`  | Same as the freedesktop name.                                                                              |
| `UnInhibit`          | `cookie: uint32`                        | None              | Same as the freedesktop name.                                                                              |
| `GetActive`          | None                                    | `active: boolean` | Same as the freedesktop name.                                                                              |
| `SetActive`          | `active: boolean`                       | None              | `true` requests a lock and succeeds once confirmed; a refused lock is an error. `false` is `NotSupported`. |
| `Lock`               | None                                    | None              | Same as the freedesktop name.                                                                              |
| `GetActiveTime`      | None                                    | `seconds: uint32` | Same as the freedesktop name.                                                                              |
| `GetSessionIdleTime` | None                                    | `seconds: uint32` | Same as the freedesktop name.                                                                              |

On this name, `ActiveChanged` is emitted from `/org/gnome/ScreenSaver`, once for each change of the lock state.

`SimulateUserActivity` is not on this name. Call it on `org.freedesktop.ScreenSaver`, where it is refused with `NotSupported`.

The name is requested without queueing. When another owner holds `org.gnome.ScreenSaver`, the service logs the owner and does not take the name, and the freedesktop name is served as usual. The refusal is named in the service log.

## Session activity

Use `org.gnoblin.SessionIdle` to read idle state and receive activity changes.

The interface is exported on the session bus at `/org/gnoblin/SessionIdle` by the service name `org.freedesktop.ScreenSaver`. It reports the idle state that Gnoblin derives from the compositor's idle monitor.

Programs other than plugins use this interface. A plugin makes an [idle watch](/reference/core/idle) with the time it needs.

| Member            | Arguments                                                                            | Result                                                                               | Errors                                                               |
| ----------------- | ------------------------------------------------------------------------------------ | ------------------------------------------------------------------------------------ | -------------------------------------------------------------------- |
| `GetActivity`     | None                                                                                 | `available: boolean`, `idle: boolean`, `threshold_ms: uint64`, `idle_for_ms: uint64` | Returns a D-Bus error if Gnoblin cannot read the current idle state. |
| `ActivityChanged` | `available: boolean`, `idle: boolean`, `threshold_ms: uint64`, `idle_for_ms: uint64` | Signal                                                                               | Emitted when availability or idle state changes.                     |

The threshold is 120000 ms, fixed. When `available` is false, `idle` is false and `idle_for_ms` is zero. The service emits no signal for changes only to the elapsed idle duration.

### Read activity

```sh
busctl --user call org.freedesktop.ScreenSaver /org/gnoblin/SessionIdle org.gnoblin.SessionIdle GetActivity
```

The output contains the four fields in the order shown above. Use `gdbus monitor --session --dest org.freedesktop.ScreenSaver --object-path /org/gnoblin/SessionIdle` to watch `ActivityChanged` while activity state changes.

## Privacy

Use `org.gnoblin.Privacy` to learn whether a microphone or camera is in use right now.

Gnoblin exports this interface on the session bus as `org.gnoblin.Privacy`, at `/org/gnoblin/Privacy`. The state comes from the PipeWire graph: a running capture node for the microphone or the camera counts as in use.

### Methods

| Member        | Arguments | Result                                                       | Behavior                                                                              |
| ------------- | --------- | ------------------------------------------------------------ | ------------------------------------------------------------------------------------- |
| `GetActivity` | None      | `(available: boolean, microphone: boolean, camera: boolean)` | Returns the last published state. Every value is `false` until PipeWire has answered. |

`available` is `true` only while the PipeWire graph has been read on the current connection. When it is `false`, the two use flags are also `false`, and they do not mean that nothing is in use.

### Signal

| Signal            | Arguments                                                                    | Behavior                                                                                           |
| ----------------- | ---------------------------------------------------------------------------- | -------------------------------------------------------------------------------------------------- |
| `ActivityChanged` | `available: boolean`, `microphone_in_use: boolean`, `camera_in_use: boolean` | Emitted once each time one of the three values changes. A repeat of the same state is not emitted. |

### Failure modes

- **No session bus, or the name is taken.** The interface is not served and nothing is published, rather than answering an activity nobody observed. Each cause is logged once.
- **PipeWire is not running.** The state stays all-false. The service retries every two seconds and logs the retry once per outage.
- **PipeWire goes away after it was read.** The connection is rebuilt and the state drops to unavailable. The change is emitted as an `ActivityChanged` signal.
- **A capture node is removed or stops running.** Its activity is cleared. A node that reports an error drops only itself.

### What it reports

The interface reports the microphone and camera states. It does not report screen capture.
