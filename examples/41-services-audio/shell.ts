// Example 41 in TypeScript: volume keys and the indicators of a bar, from the services library (libgnoblin-services).
//
//     gnoblin ./shell.ts
//
// Binds `Super+Up` and `Super+Down` to the default output's volume, `Super+m` to its mute and `Super+n` to the next output device as the
// default, and logs what the audio and privacy services read when the shell starts and when they change. Every line starts with `audio`
// or `privacy`, as the Rust and Python shells of the same example spell it.
import { gnoblin } from "gnoblin";
import { Audio } from "gnoblin/services/audio";
import { Privacy } from "gnoblin/services/privacy";

// How far one press moves the volume, on the cubic scale the service reads (1 is full volume).
const STEP = 0.05;

const audio = Audio.get();
const privacy = Privacy.get();

const showAudio = (why: string) => {
    const devices = audio.devices.map((device) => `${device.name}:${device.volume}:${device.muted}`).join(",");
    console.log(
        `audio ${why}: available=${audio.available} reason=${audio.reason} devices=${devices} default=${audio.defaultOutput?.name ?? "none"}`,
    );
};

const showPrivacy = (why: string) => {
    console.log(
        `privacy ${why}: available=${privacy.available} reason=${privacy.reason} microphone=${privacy.microphoneInUse} camera=${privacy.cameraInUse}`,
    );
};

const nudge = (step: number) => {
    const output = audio.defaultOutput;
    if (!output) {
        return;
    }
    output.volume = Math.min(Math.max(output.volume + step, 0), 1);
    console.log(`audio volume: ${output.name} ${output.volume}`);
};

gnoblin.input.primary.bind("Super+Up", () => nudge(STEP));
gnoblin.input.primary.bind("Super+Down", () => nudge(-STEP));
gnoblin.input.primary.bind("Super+m", () => {
    const output = audio.defaultOutput;
    if (output) {
        output.muted = !output.muted;
        console.log(`audio muted: ${output.name} ${output.muted}`);
    }
});
gnoblin.input.primary.bind("Super+n", () => {
    const outputs = audio.devices.filter((device) => device.direction === "output");
    if (outputs.length === 0) {
        return;
    }
    const current = outputs.findIndex((device) => device.id === audio.defaultOutput?.id);
    const operation = audio.setDefault(outputs[(current + 1) % outputs.length]);
    operation.then(() => console.log("audio default set: ok"));
    operation.catch((_error, code) => console.log(`audio default set: ${code}`));
});

audio.on("availableChanged", () => showAudio("changed"));
audio.on("defaultChanged", (direction) => {
    console.log(`audio default_changed: ${direction} ${audio.defaultOutput?.name ?? "none"}`);
});
privacy.on("changed", () => showPrivacy("changed"));
showAudio("read");
showPrivacy("read");
