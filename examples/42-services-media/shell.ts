// Example 42 in TypeScript: media keys and a now-playing line, from the services library (libgnoblin-services).
//
//     gnoblin ./shell.ts
//
// Binds `Super+p` to play or pause the active player and `Super+Right` to seek it forward 10 seconds, and logs what the media service
// reads when the shell starts and what it is told after: players that come and go, the active player, and each player's track, playback
// and position. Every line starts with `media`, as the Rust and Python shells of the same example spell it.
import { gnoblin } from "gnoblin";
import { Media, MediaPlayer } from "gnoblin/services/media";

const media = Media.get();

const describe = (player: MediaPlayer) =>
    `${player.identity}:${player.playback}:${player.title}:${player.artist.join("+")}`;

const showMedia = (why: string) => {
    console.log(
        `media ${why}: available=${media.available} reason=${media.reason} players=${media.players.map(describe).join(",")} lengths=${media.players.map((player) => `${player.identity}=${player.length ?? "none"}`).join(",")} active=${media.active?.identity ?? "none"}`,
    );
};

const watch = (player: MediaPlayer) => {
    const name = player.identity;
    player.on("trackChanged", () => console.log(`media track: ${name} ${player.title} by ${player.artist.join("+")}`));
    player.on("playbackChanged", (playback) => console.log(`media playback: ${name} ${playback}`));
    player.on("positionChanged", (position) => console.log(`media position: ${name} ${Math.round(position)}`));
    player.on("removed", () => console.log(`media left: ${name}`));
};

gnoblin.input.primary.bind("Super+p", () => {
    const player = media.active;
    if (player) {
        const operation = player.toggle();
        operation.then(() => console.log(`media toggle: ${player.identity} ok`));
        operation.catch((_error, code) => console.log(`media toggle: ${player.identity} ${code}`));
    }
});
gnoblin.input.primary.bind("Super+Right", () => {
    const player = media.active;
    if (player) {
        const operation = player.seek(10);
        operation.then(() => console.log(`media seek: ${player.identity} ok`));
        operation.catch((_error, code) => console.log(`media seek: ${player.identity} ${code}`));
    }
});

media.on("availableChanged", () => showMedia("changed"));
media.on("playerAdded", (player) => {
    watch(player);
    console.log(`media added: ${player.identity}`);
});
media.on("playerRemoved", (player) => console.log(`media removed: ${player.identity}`));
media.on("activeChanged", () => console.log(`media active: ${media.active?.identity ?? "none"}`));
media.players.forEach(watch);
showMedia("read");
