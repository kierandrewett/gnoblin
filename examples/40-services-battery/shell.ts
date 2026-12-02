// Example 40 in TypeScript: the battery, from the services library (libgnoblin-services), through the classes generated from its catalog.
//
//     gnoblin ./shell.ts
//
// Logs what the battery reads when the shell starts and again each time it changes. Every line starts with `battery`, as the Rust and
// Python shells of the same example spell it.
import { Power } from "gnoblin/services/power";

const power = Power.get();
const show = (why: string) => {
    console.log(
        `battery ${why}: available=${power.available} reason=${power.reason} on_battery=${power.onBattery} percentage=${power.percentage} state=${power.state} time_left=${power.timeLeft}`,
    );
};
show("read");
power.on("changed", () => show("changed"));
