"""Example 42 in Python: media keys and a now-playing line, from the services library (libgnoblin-services).

    gnoblin ./shell.py

Binds ``Super+p`` to play or pause the active player and ``Super+Right`` to seek it forward 10 seconds, and logs what the media service
reads when the shell starts and what it is told after: players that come and go, the active player, and each player's track, playback
and position. Every line starts with ``media``, as the Rust and TypeScript shells of the same example spell it.
"""

from gnoblin import Gnoblin, gnoblin
from gnoblin.services.media import Media

media = Media.get()


def flag(value):
    return str(value).lower()


def describe(player):
    return f"{player.identity}:{player.playback.name.lower()}:{player.title}:{'+'.join(player.artist)}"


def length_text(player):
    """`identity=seconds`, or `identity=none` while the player gave no length."""
    length = player.length
    return f"{player.identity}={'none' if length is None else format(length, 'g')}"


def show_media(why):
    active = media.active
    gnoblin.log(
        f"media {why}: available={flag(media.available)} reason={media.reason}"
        f" players={','.join(describe(player) for player in media.players)}"
        f" lengths={','.join(length_text(player) for player in media.players)}"
        f" active={active.identity if active else 'none'}"
    )


def control(name, player, operation):
    """Logs how a control settled."""
    operation.then(lambda: gnoblin.log(f"media {name}: {player.identity} ok"))
    operation.catch(lambda error, code: gnoblin.log(f"media {name}: {player.identity} {code}"))


def watch(player):
    name = player.identity
    player.on("track_changed", lambda: gnoblin.log(f"media track: {name} {player.title} by {'+'.join(player.artist)}"))
    player.on("playback_changed", lambda playback: gnoblin.log(f"media playback: {name} {playback.name.lower()}"))
    player.on("position_changed", lambda position: gnoblin.log(f"media position: {name} {position:.0f}"))
    player.on("removed", lambda: gnoblin.log(f"media left: {name}"))


def toggle(event):
    player = media.active
    if player is not None:
        control("toggle", player, player.toggle())
    return True


def seek_forward(event):
    player = media.active
    if player is not None:
        control("seek", player, player.seek(10))
    return True


def added(player):
    watch(player)
    gnoblin.log(f"media added: {player.identity}")


def active_changed(*_):
    active = media.active
    gnoblin.log(f"media active: {active.identity if active else 'none'}")


context = Gnoblin.get().input.primary
context.bind("Super+p", toggle)
context.bind("Super+Right", seek_forward)

media.on("available_changed", lambda available: show_media("changed"))
media.on("player_added", added)
media.on("player_removed", lambda player: gnoblin.log(f"media removed: {player.identity}"))
media.on("active_changed", active_changed)
for player in media.players:
    watch(player)
show_media("read")
