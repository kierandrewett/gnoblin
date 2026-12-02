# Control media players from your shell

A shell controls the media players of the session through the `Media` service of the services library:

- It lists the players that are running: a music player, a browser tab playing video.
- It reads what each one plays and whether it is playing.
- It plays, pauses, skips and seeks, and says which player started playing last.

The values come from [MPRIS](https://specifications.freedesktop.org/mpris-spec/latest/), the interface that media
players serve on the session bus. A player is a bus name that starts with `org.mpris.MediaPlayer2.`.

## Before you start

The services library is a separate library, `libgnoblin-services.so.1`. It sits beside the std library and needs only
the core, so a shell that does not use std can still control the players.

- A TypeScript or Python shell imports the service from `gnoblin/services/media` or `gnoblin.services.media`. Gnoblin
  opens the library on that first import, and the import fails with `gnoblin-services is not installed` when the library
  is missing.
- A Rust shell turns on the feature `services` of the `gnoblin` crate:
  `gnoblin = { version = "0.2", features = ["services"] }`.
- The session bus must be reachable. A player does not have to run: with none running, `players` is empty, and a player
  that starts later is read from the moment it appears.

## Bind a play and pause key

`Media.get()` gives the service, and `active` is the player that last started playing. A key that plays or pauses
"the player" acts on that one. This shell binds `Super+p` to play or pause it and `Super+Right` to skip to the next
track. Each call returns an `operation` that settles when the player has answered:

::: tabs

```typescript
import { gnoblin } from "gnoblin";
import { Media } from "gnoblin/services/media";

const media = Media.get();

gnoblin.input.primary.bind("Super+p", () => {
    const player = media.active;
    if (player) {
        const operation = player.toggle();
        operation.catch((error, code) => console.log(`${player.identity}: ${code}: ${error}`));
    }
});

gnoblin.input.primary.bind("Super+Right", () => {
    const player = media.active;
    if (player?.canGoNext) {
        const operation = player.next();
        operation.catch((error, code) => console.log(`${player.identity}: ${code}: ${error}`));
    }
});
```

```python
from gnoblin import Gnoblin, gnoblin
from gnoblin.services.media import Media

media = Media.get()


def report(player, operation):
    operation.catch(lambda error, code: gnoblin.log(f"{player.identity}: {code}: {error}"))


def toggle(event):
    player = media.active
    if player is not None:
        report(player, player.toggle())
    return True


def skip(event):
    player = media.active
    if player is not None and player.can_go_next:
        report(player, player.next())
    return True


context = Gnoblin.get().input.primary
context.bind("Super+p", toggle)
context.bind("Super+Right", skip)
```

```rust
use gnoblin::services::media::Media;
use gnoblin::services::prelude::*;

fn toggle(g: &Gnoblin) -> gnoblin::Result<()> {
    if let Some(player) = Media::get(&g.objects()?.services()?)?.active()? {
        let name = player.identity()?;
        player.toggle()?.catch(move |g, error, code| {
            g.log(&format!("{name}: {code}: {error}"));
            Ok(())
        })?;
    }
    Ok(())
}

fn skip(g: &Gnoblin) -> gnoblin::Result<()> {
    if let Some(player) = Media::get(&g.objects()?.services()?)?.active()?
        && player.can_go_next()?
    {
        let name = player.identity()?;
        player.next()?.catch(move |g, error, code| {
            g.log(&format!("{name}: {code}: {error}"));
            Ok(())
        })?;
    }
    Ok(())
}

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let objects = g.objects()?;
    let context = Gnoblin::get(&objects)?.input()?.primary()?;
    context.bind_with(
        "Super+p",
        Some(|g: &Gnoblin, _| {
            toggle(g)?;
            Ok(true)
        }),
        None,
    )?;
    context.bind_with(
        "Super+Right",
        Some(|g: &Gnoblin, _| {
            skip(g)?;
            Ok(true)
        }),
        None,
    )?;
    Ok(())
}
```

:::

`toggle` is what a play and pause media key sends. `play`, `pause`, `stop`, `next`, `previous` and `raise` (which
brings the player's window to the front) work the same way.

## Show what is playing

A bar shows the title and the artists of the active player. Each property of a player has its own change event, and a
player also tells `track_changed` when the track is another. The text changes when the active player changes, when it
starts or stops, and when its track changes, so a shell watches each player and the service's `active`:

::: tabs

```typescript
import { Media, MediaPlayer } from "gnoblin/services/media";

const media = Media.get();

// The text of the active player, or an empty text while nothing plays.
const label = () => {
    const player = media.active;
    if (!player || player.playback === "stopped") {
        return "";
    }
    const artists = player.artist.join(", ");
    return artists ? `${artists}: ${player.title}` : player.title;
};

const show = () => console.log(`now playing: ${label()}`);
const watch = (player: MediaPlayer) => {
    player.on("trackChanged", show);
    player.on("playbackChanged", show);
};

media.players.forEach(watch);
media.on("playerAdded", watch);
media.on("activeChanged", show);
show();
```

```python
from gnoblin import gnoblin
from gnoblin.services.media import Media, PlaybackState

media = Media.get()


def label():
    """The text of the active player, or an empty text while nothing plays."""
    player = media.active
    if player is None or player.playback == PlaybackState.STOPPED:
        return ""
    artists = ", ".join(player.artist)
    return f"{artists}: {player.title}" if artists else player.title


def show(*_):
    gnoblin.log(f"now playing: {label()}")


def watch(player):
    player.on("track_changed", show)
    player.on("playback_changed", show)


for player in media.players:
    watch(player)
media.on("player_added", watch)
media.on("active_changed", show)
show()
```

```rust
use gnoblin::services::media::{Media, MediaPlayer, PlaybackState};
use gnoblin::services::prelude::*;

/// The text of the active player, or an empty text while nothing plays.
fn label(g: &Gnoblin) -> gnoblin::Result<String> {
    let Some(player) = Media::get(&g.objects()?.services()?)?.active()? else {
        return Ok(String::new());
    };
    if player.playback()? == PlaybackState::Stopped {
        return Ok(String::new());
    }
    let artists = player.artist()?.join(", ");
    let title = player.title()?;
    Ok(if artists.is_empty() { title } else { format!("{artists}: {title}") })
}

fn show(g: &Gnoblin) {
    g.log(&format!("now playing: {}", label(g).unwrap_or_default()));
}

fn watch(player: &MediaPlayer) -> gnoblin::Result<()> {
    player.on_track_changed(show)?.keep();
    player.on_playback_changed(|g, _| show(g))?.keep();
    Ok(())
}

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let media = Media::get(&g.objects()?.services()?)?;
    for player in media.players()? {
        watch(&player)?;
    }
    media
        .on_player_added(|_, player| {
            let _ = watch(&player);
        })?
        .keep();
    media.on_active_changed(|g, _| show(g))?.keep();
    show(g);
    Ok(())
}
```

:::

The same player is the same object for as long as your shell runs, so a shell can keep its own state for a player.
When a player leaves the bus, it tells `removed` and the service tells `player_removed`; the object keeps reading
its last values.

### Which player is active

`active` is the player that last started playing. MPRIS does not say this: it is a convention a now-playing label wants,
and a shell that wants another rule reads `players` and chooses.

- A player that pauses stays active.
- When the active player leaves, the player that started playing before it is active, or none when no other has played.
- `active` is absent until a player has played, so a player that is paused when your shell starts is not active.

## Seek and show a progress bar

`position` is the number of seconds into the track, and `length` is the track's length, 0 for a live stream.

The library does not poll the player. It keeps a clock that starts at the last position the player gave and runs at the
player's rate while it plays. It starts again where the player says it seeked. A read gives the position at that moment.

`position_changed` tells when the clock was set again, not as time goes by. A shell that draws a progress bar redraws it
from its own timer and reads `position` then.

`seek` moves the position by a number of seconds, forward or back, and `set_position` moves it to a number of seconds
from the start of the track. Both need `can_seek`:

::: tabs

```typescript
import { Media } from "gnoblin/services/media";

const media = Media.get();
const player = media.active;
if (player && player.canSeek) {
    const fraction = player.length ? player.position / player.length : 0;
    console.log(`${player.identity} is ${Math.round(fraction * 100)}% through ${player.title}`);
    const operation = player.seek(10);
    operation.catch((error, code) => console.log(`not seeked: ${code}: ${error}`));
}
```

```python
from gnoblin import gnoblin
from gnoblin.services.media import Media

media = Media.get()
player = media.active
if player is not None and player.can_seek:
    fraction = player.position / player.length if player.length else 0
    gnoblin.log(f"{player.identity} is {fraction:.0%} through {player.title}")
    operation = player.seek(10)
    operation.catch(lambda error, code: gnoblin.log(f"not seeked: {code}: {error}"))
```

```rust
use gnoblin::services::media::Media;
use gnoblin::services::prelude::*;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let media = Media::get(&g.objects()?.services()?)?;
    if let Some(player) = media.active()?
        && player.can_seek()?
    {
        let position = player.position()?;
        let length = player.length()?;
        let fraction = if length > 0.0 { position / length } else { 0.0 };
        g.log(&format!(
            "{} is {:.0}% through {}",
            player.identity()?,
            fraction * 100.0,
            player.title()?
        ));
        player.seek(10.0)?.catch(|g, error, code| {
            g.log(&format!("not seeked: {code}: {error}"));
            Ok(())
        })?;
    }
    Ok(())
}
```

:::

## When a control fails

Each control returns an `operation` that settles once, when the player's own method has returned. It succeeds when the
player took the call. That does not say yet what the player did: the changes arrive as the change events of the
properties. It fails with one of these codes:

| Outcome                       | When                                                                                         |
| ----------------------------- | -------------------------------------------------------------------------------------------- |
| fails with `unsupported`      | The player says it cannot: the `can_` property of the control is `false`.                    |
| fails with `not_found`        | The player left the bus.                                                                     |
| fails with `invalid_argument` | A seek or position that is not a finite number of seconds, or before the start of the track. |
| fails with `invalid_state`    | `set_position` while the player names no track.                                              |
| fails with `timed_out`        | The player did not answer within three seconds.                                              |
| fails with `denied`           | The player refused the call.                                                                 |
| fails with `unavailable`      | The library is not connected to the session bus, or the call failed. The text gives why.     |
| fails with `cancelled`        | Your shell cancelled it, or reloaded before it settled.                                      |

The words of a failure name the player and give its own error.

## What the service reads

| Property    | Value                                                                                       |
| ----------- | ------------------------------------------------------------------------------------------- |
| `available` | `true` while the library is connected to the session bus, with or without a player running. |
| `reason`    | Why `available` is `false`; empty while it is `true`.                                       |
| `players`   | The players on the bus, in the order they appeared.                                         |
| `active`    | The player that last started playing, or none.                                              |

The service tells `player_added` and `player_removed` when a player comes or goes. A player that restarts is a new
player: it is added at the end, and the old one stays a removed object.

While `available` is `false`, `players` is empty and `reason` says why:

| Reason        | Meaning                                                                                         |
| ------------- | ----------------------------------------------------------------------------------------------- |
| `starting`    | The library has not connected yet. It is the first value after the first `Media.get()`.         |
| `no-bus: ...` | The session bus cannot be reached, or closed the connection. The text after the colon says why. |
| `unsupported` | The library was built without D-Bus, so it never reads.                                         |

### What a player reads

| Property                                      | Value                                                                          |
| --------------------------------------------- | ------------------------------------------------------------------------------ |
| `bus_name`                                    | The player's bus name, such as `org.mpris.MediaPlayer2.vlc`.                   |
| `identity`                                    | The name to show, such as `VLC media player`.                                  |
| `desktop_entry`                               | The name of the player's desktop file without `.desktop`, or empty.            |
| `playback`                                    | `playing`, `paused` or `stopped`.                                              |
| `title`, `artist`, `album`                    | What the track says. `artist` is a list of texts. Empty when not given.        |
| `art_url`                                     | Where the cover art is. The library reads the address and does not fetch it.   |
| `length`                                      | The track's length in seconds, or 0 when the player gave none.                 |
| `position`                                    | Seconds into the track, as described above. Read only.                         |
| `can_play`, `can_pause`, `can_seek`           | What the player can do. All `false` for a player that takes no control.        |
| `can_go_next`, `can_go_previous`, `can_raise` | The same for skipping and for `raise`.                                         |
| `volume`                                      | The player's own volume, 0 for silence and 1 for full. Not the sound device's. |
| `loop_state`                                  | `none`, `track` or `playlist`.                                                 |
| `shuffle`                                     | Whether the player plays in random order.                                      |

In TypeScript the names are `busName`, `desktopEntry`, `artUrl`, `canPlay`, `canPause`, `canSeek`, `canGoNext`,
`canGoPrevious`, `canRaise` and `loopState`.

A player that sends nothing for a property reads as an empty text, an empty list, none, `false`, 0 or `none`.

`volume`, `loop_state` and `shuffle` can be written, and the write reads back at once. A write to a player that has no
such control fails with `unsupported`. A player that refuses the write reads the value it has again.

### Album art

`art_url` is an address, usually `file://` or `https://`. The library does not fetch or decode the picture, and std has
no operation that paints an image yet, so this guide shows the title, the artists and the controls and no art. Drawing the
art waits for that operation.

## Reloads

The services library connects to the session bus once for the whole process, the first time a shell gets the service.
A reload of your shell keeps that connection: the reloaded shell reads the players at once, with no `starting`, and is
told the next change.

Every property, event and type is in the [Media reference](/reference/services/media).
