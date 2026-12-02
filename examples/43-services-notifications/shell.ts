// Example 43 in TypeScript: the shell side of the notification daemon, from the services library (libgnoblin-services).
//
//     gnoblin ./shell.ts
//
// Serves notifications, so Gnoblin owns org.freedesktop.Notifications for the session, and logs what the library reads when the shell
// starts and what it is told after: notifications that arrive, are sent again under their id, or close. Binds `Super+s` to serve again,
// `Super+Return` to choose the first action of the newest notification, `Super+d` to dismiss it and `Super+r` to reply to it. Every line
// starts with `notifications`, as the Rust and Python shells of the same example spell it.
import { gnoblin, type Operation } from "gnoblin";
import { Notification, Notifications } from "gnoblin/services/notifications";

const notifications = Notifications.get();

const describe = (notification: Notification) =>
    `${notification.appName}:${notification.summary}:${notification.actions.map((action) => action.key).join("+")}`;

const showNotifications = (why: string) => {
    console.log(
        `notifications ${why}: available=${notifications.available} reason=${notifications.reason} serving=${notifications.serving} owner=${notifications.owner} open=${notifications.open.map(describe).join(",")}`,
    );
};

/** Logs how an operation settled. */
const settled = (name: string, operation: Operation<unknown>) => {
    operation.then(() => console.log(`notifications ${name}: ok`));
    operation.catch((error, code) => console.log(`notifications ${name}: ${code} ${error}`));
};

/** The notification that arrived last. */
const newest = () => {
    const open = notifications.open;
    return open.length > 0 ? open[open.length - 1] : undefined;
};

const serve = () => settled("serve", notifications.serve({ actions: true, inlineReply: true }));

const watch = (notification: Notification) => {
    notification.on("summaryChanged", (summary) => console.log(`notifications summary: ${summary}`));
};

gnoblin.input.primary.bind("Super+s", () => serve());
gnoblin.input.primary.bind("Super+Return", () => {
    const notification = newest();
    const action = notification?.actions[0];
    if (notification && action) {
        settled(`invoke ${notification.summary} ${action.key}`, notification.invoke(action.key));
    }
});
gnoblin.input.primary.bind("Super+d", () => {
    const notification = newest();
    if (notification) {
        settled(`dismiss ${notification.summary}`, notification.dismiss());
    }
});
gnoblin.input.primary.bind("Super+r", () => {
    const notification = newest();
    if (notification) {
        settled(`reply ${notification.summary}`, notification.reply("ok"));
    }
});

for (const name of ["availableChanged", "servingChanged", "ownerChanged"] as const) {
    notifications.on(name, () => showNotifications("changed"));
}
// The services role may start after the shell: serve again when the agent appears.
notifications.on("availableChanged", () => {
    if (notifications.available && !notifications.serving) {
        serve();
    }
});
notifications.on("added", (notification) => {
    watch(notification);
    console.log(`notifications added: ${describe(notification)}`);
});
notifications.on("replaced", (notification) => console.log(`notifications replaced: ${describe(notification)}`));
notifications.on("closed", (notification, reason) =>
    console.log(`notifications closed: ${notification.summary} ${reason}`),
);
notifications.open.forEach(watch);
showNotifications("read");
serve();
