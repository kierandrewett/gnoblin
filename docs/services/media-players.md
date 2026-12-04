# Media players

The `Media` service controls the media players of the session through
[MPRIS](https://specifications.freedesktop.org/mpris-spec/latest/), the interface that players serve on the session
bus. A player is a bus name that starts with `org.mpris.MediaPlayer2.`: a music player, or a browser tab playing video.
A [shell module](/starting-gnoblin#run-your-own-shell-module) lists the players that run, reads what each one plays, and
plays, pauses, skips and seeks.

Setup, the `available` and `reason` states and reloads are the same for every service; see the
[services library](/services/overview). With no player running, `players` is empty, and a player that starts later is
read from the moment it appears.

## Bind a play and pause key

`Media::get` gives the service, and `active` is the player that last started playing. A key that plays or pauses "the
player" acts on that one. This module binds `Super+p` to play or pause it and `Super+Right` to skip to the next track:

```rust
use gnoblin::services::media::Media;
use gnoblin::services::prelude::*;

fn toggle(g: &Gnoblin) -> gnoblin::Result<()> {
    // `active` is empty until a player has played, so there may be nothing to toggle.
    if let Some(player) = Media::get(&g.objects()?.services()?)?.active()? {
        let name = player.identity()?;
        // The call returns an operation; `catch` is where a player that refuses ends up.
        player.toggle()?.catch(move |g, error, code| {
            g.log(&format!("{name}: {code}: {error}"));
            Ok(())
        })?;
    }
    Ok(())
}

fn skip(g: &Gnoblin) -> gnoblin::Result<()> {
    // Ask first: a player that cannot skip fails `next` with `unsupported`.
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

`toggle` is what a play and pause media key sends. `play`, `pause`, `stop`, `next`, `previous` and `raise`, which brings
the player's window to the front, work the same way.

## Active player

`active` is the player that last started playing. MPRIS does not say this: it is a convention a now-playing label wants,
and a module that wants another rule reads `players` and chooses.

- A player that pauses stays active.
- When the active player leaves, the player that started playing before it is active, or none when no other has played.
- `active` is absent until a player has played, so a player that is paused when your module starts is not active.

## Show what is playing

A now-playing label watches the service and each player:

- `on_player_added` and `on_player_removed` tell when a player comes or goes. A player that restarts is a new player,
  added at the end.
- `on_active_changed` tells when another player becomes the active one.
- Each property of a player has its own event, and `on_track_changed` tells when the track is another. `title`, `artist`
  and `album` are empty when the player gives none, and `artist` is a list.

A module subscribes to `on_player_added` and to every player in `players`, and redraws its label from `active`. The same
player is the same object for as long as the module runs, so the module can keep its own state for one.

## Position and seeking

`position` is the number of seconds into the track, and `length` is the track's length, absent for a live stream.

The library does not poll the player. It keeps a clock that starts at the last position the player gave and runs at the
player's rate while it plays. It starts again where the player says it seeked. A read gives the position at that moment.

`on_position_changed` tells when the clock was set again, not as time goes by. A module that draws a progress bar redraws
it from its own timer and reads `position` then.

`seek(10)` moves the position by 10 seconds, and a negative number moves it back. `set_position(30)` moves it to 30
seconds from the start of the track. Both need `can_seek`. A number outside 0 to `length` is ignored by the player.

## When a control fails

- A control returns an operation that settles when the player's own method has returned. It does not say yet what the
  player did: the changes arrive as the change events of the properties.
- It fails with `unsupported` when the matching `can_` property is `false`. A player that takes no control reads `false`
  on all of them except `can_raise`.
- It fails with `invalid_argument` for a number that is not finite, and with `invalid_state` for `set_position` while
  the player names no track.
- It fails with `timed_out` when the player does not answer within three seconds.
- The words of a failure name the player and give its own error.

## What a player reads

- `volume`, `loop_state` and `shuffle` can be written, and the write reads back at once. A player that refuses the
  write reads the value it has again.
- `volume` is the player's own volume, not the sound device's. Use the [Audio](/services/audio) service for that.
- `art_url` is an address, usually `file://` or `https://`. The library reads it and does not fetch the picture.

Every property, event and type is in the [Media reference](/reference/services/media).
