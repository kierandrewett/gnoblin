"""Example 41 in Python: volume keys and the indicators of a bar, from the services library (libgnoblin-services).

    gnoblin ./shell.py

Binds ``Super+Up`` and ``Super+Down`` to the default output's volume, ``Super+m`` to its mute and ``Super+n`` to the next output device
as the default, and logs what the audio and privacy services read when the shell starts and when they change. Every line starts with
``audio`` or ``privacy``, as the Rust and TypeScript shells of the same example spell it.
"""

from gnoblin import Gnoblin, gnoblin
from gnoblin.services.audio import Audio, AudioDirection
from gnoblin.services.privacy import Privacy

# How far one press moves the volume, on the cubic scale the service reads (1 is full volume).
STEP = 0.05

audio = Audio.get()
privacy = Privacy.get()


def flag(value):
    return str(value).lower()


def show_audio(why):
    devices = ",".join(f"{device.name}:{device.volume:g}:{flag(device.muted)}" for device in audio.devices)
    output = audio.default_output
    gnoblin.log(
        f"audio {why}: available={flag(audio.available)} reason={audio.reason} devices={devices}"
        f" default={output.name if output else 'none'}"
    )


def show_privacy(why):
    gnoblin.log(
        f"privacy {why}: available={flag(privacy.available)} reason={privacy.reason}"
        f" microphone={flag(privacy.microphone_in_use)} camera={flag(privacy.camera_in_use)}"
    )


def nudge(step):
    output = audio.default_output
    if output is None:
        return True
    output.volume = min(max(output.volume + step, 0.0), 1.0)
    gnoblin.log(f"audio volume: {output.name} {output.volume:g}")
    return True


def toggle_mute(event):
    output = audio.default_output
    if output is not None:
        output.muted = not output.muted
        gnoblin.log(f"audio muted: {output.name} {flag(output.muted)}")
    return True


def next_default(event):
    outputs = [device for device in audio.devices if device.direction == AudioDirection.OUTPUT]
    if not outputs:
        return True
    current = audio.default_output
    ids = [device.id for device in outputs]
    index = ids.index(current.id) if current is not None and current.id in ids else -1
    operation = audio.set_default(outputs[(index + 1) % len(outputs)])
    operation.then(lambda: gnoblin.log("audio default set: ok"))
    operation.catch(lambda error, code: gnoblin.log(f"audio default set: {code}"))
    return True


def default_changed(direction):
    output = audio.default_output
    gnoblin.log(f"audio default_changed: {direction.name.lower()} {output.name if output else 'none'}")


context = Gnoblin.get().input.primary
context.bind("Super+Up", lambda event: nudge(STEP))
context.bind("Super+Down", lambda event: nudge(-STEP))
context.bind("Super+m", toggle_mute)
context.bind("Super+n", next_default)

audio.on("available_changed", lambda available: show_audio("changed"))
audio.on("default_changed", default_changed)
privacy.on("changed", lambda: show_privacy("changed"))
show_audio("read")
show_privacy("read")
